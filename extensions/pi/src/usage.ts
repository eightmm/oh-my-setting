// Pi owns the boundaries of a request, the core owns the ledger. Never send
// messages or a price inferred from Pi's catalog to the accounting method.
import { createHash, randomUUID } from "node:crypto";
import type { CompactionEntry, ExtensionAPI, ExtensionContext, TurnEndEvent } from "@earendil-works/pi-coding-agent";
import type { Core } from "./core.ts";
import type { Group, Run } from "./protocol.ts";
import { within } from "./jobs.ts";

/** Pi can report the first saved entry with this summary, even on another
 * branch. Use the latest matching save here for both its usage and its note. */
export function savedCompaction(ctx: ExtensionContext, reported: CompactionEntry) {
	if (!ctx.sessionManager.getLeafEntry) return reported;
	const saved = latestEntry(ctx, false);
	return saved?.type === "compaction" && saved.summary === reported.summary ? saved : undefined;
}

// Session metadata may have been saved by a later hook. A tool result is
// transparent only when looking up the assistant whose tools are running.
function latestEntry({ sessionManager: session }: ExtensionContext, tools: boolean) {
	let entry = session.getLeafEntry?.();
	for (let i = 0; i < 512 && entry?.parentId; i++) {
		if (!["custom", "thinking_level_change", "label", "session_info", "usage"].includes(entry.type) &&
			!(tools && entry.type === "message" && entry.message.role === "toolResult")) break;
		entry = session.getEntry(entry.parentId);
	}
	return entry;
}

// Only an already necessary next turn can use a balance. Admission always checks its own.
export const showsProgress = ({ outcome, message, toolResults }: TurnEndEvent) => outcome === "completed" && message.role === "assistant" &&
	toolResults?.some(r => r.toolName === "oms_agents" || r.toolName === "oms_team" || (r.toolName === "bash" && r.isError));

export function meter(pi: ExtensionAPI, core: Core) {
	let current: string | undefined;
	let previous: string | undefined;
	let started: number | undefined;
	let fromResult = false;
	let active = false;
	let compact: { started: number; session: string; owner?: string; manual: boolean; beforePrompt: boolean } | undefined;
	let setup: { session: string; entry: string; usage: CompactionEntry["usage"]; start: number; end: number } | { session: string } | undefined;
	let early: { root: string; entry: string; recorded: Promise<boolean> } | undefined;
	// The turn hook can time out while initialize or the ledger write is
	// still in flight. A budgeted worker must not overtake that receipt.
	const pending = new Map<Promise<boolean>, string>();
	// Results can return to an older request after a new prompt. Never evict
	// a known gap to admit another worker; stop on sustained storage failure.
	const failed = new Set<string>();
	const maxFailures = 256;
	let warned = false;
	let budget: string | undefined;
	let latest: string | undefined;
	let answered = false;
	let initial: boolean | undefined;
	const root = () => core.requestUsage ? current : undefined;
	const incomplete = () => !!current && (failed.size >= maxFailures || failed.has(current) || [...pending.values()].includes(current));
	function gap(id: string) {
		if (failed.size < maxFailures) failed.add(id);
	}
	function begin() {
		budget = undefined;
		fromResult = answered = false;
		initial = true;
		previous = current;
		current = randomUUID().replaceAll("-", "");
	}
	function clear() {
		active = false;
		compact = setup = undefined;
	}
	// Preparation can still fail after before_agent_start (e.g. invalid
	// images), without a matching agent_settled. Only a real run owns cuts.
	pi.on("agent_start", () => { active = true; });
	pi.on("agent_settled", clear);
	// The TUI can flush queued input between compaction and prompt startup.
	// A concurrent RPC prompt also emits input before Pi rejects it as busy.
	pi.on("input", ({ streamingBehavior }, ctx) => { if (setup && !streamingBehavior && ctx.isIdle()) setup = undefined; });
	pi.on("model_select", () => { if (setup) setup = { session: setup.session }; });
	pi.on("session_shutdown", clear);
	pi.on("session_tree", () => {
		clear();
		current = previous = budget = undefined;
		initial = undefined;
		fromResult = answered = false;
	});
	// Pi delivers queued prompts without another before_agent_start. A correction
	// between tool calls stays on the original budget. Messages delivered together
	// after a final answer start one request, not one per message.
	pi.on("message_start", ({ message }) => {
		if (answered && (message.role === "user" || (message.role === "custom" && message.customType === "oms-schedule"))) begin();
	});
	pi.on("before_agent_start", async (event, ctx) => {
		const cut = setup;
		setup = undefined;
		budget = undefined;
		fromResult = answered = false;
		if (event.messageType === "user" || event.message.customType === "oms-schedule") begin();
		else if (event.message.customType === "oms-result") {
			fromResult = true;
			initial = false;
			// A group can finish after a different prompt, and a retry can
			// reuse members of another request. Never infer its owner from them.
			const { runs, group } = (event.message.details ?? {}) as { runs?: Run[]; group?: Group };
			if (group || !Array.isArray(runs)) current = group?.request_root;
			else {
				const first = runs[0]?.request_root;
				current = runs.every((r) => r.request_root === first) ? first : undefined;
			}
		}
		if (cut && cut.session === ctx.sessionManager.getSessionId()) {
			if ("entry" in cut && cut.entry === latestEntry(ctx, false)?.id) await send(ctx, cut.entry, cut.start, true, "", cut.usage, true, cut.end);
			else if (current) gap(current);
		}
	});
	async function send(ctx: ExtensionContext, entry: string, from: number | undefined, compaction: boolean,
		model: string, usage?: { input: number; output: number; cacheRead: number; cacheWrite: number; totalTokens?: number }, deferBudget = true, finished_ms = Date.now()) {
		// Capture ownership, position and timing before waiting for initialize.
		// A later prompt, tree switch or model change cannot own this receipt.
		const request_root = current;
		const position = initial, result = fromResult;
		if (!compaction) initial = false;
		budget = undefined;
		if (!request_root || (core.started && core.protocol !== undefined && !core.requestUsage)) return false;
		if (!entry) {
			gap(request_root);
			return false;
		}
		const id = createHash("sha256").update(ctx.sessionManager.getSessionId()).update(":").update(entry).digest("hex").slice(0, 32);
		latest = id;
		const receipt = { request_root, id, model, compaction, started_ms: from ?? finished_ms, finished_ms,
			usage: usage && { input: usage.input, output: usage.output, cacheRead: usage.cacheRead, cacheWrite: usage.cacheWrite, totalTokens: usage.totalTokens } };
		const record = async () => {
			if (!core.started && core.protocol === undefined) return false;
			if (!core.started || core.protocol === undefined) await core.policy();
			if (!core.started || !core.requestUsage) return false;
			const saved = await core.call("usage.turn", {
				...receipt, defer_budget: core.meterBeforeWorkers && deferBudget || undefined,
				from_result: core.turnOrigin && !compaction ? result : undefined,
				initial: core.turnPosition && !compaction ? position : undefined,
			});
			if (root() === request_root && latest === id) budget = saved.budget;
			return saved.recorded;
		};
		const write = pending.size < 16 ? record().catch(() => false) : Promise.resolve(false);
		pending.set(write, request_root);
		void write.then(ok => {
			pending.delete(write);
			if (!ok) gap(request_root);
		});
		const saved = await within(750, write);
		if (!saved && !warned && (core.requestUsage || (core.started && core.protocol === undefined))) {
			warned = true;
			ctx.ui.notify("OMS could not confirm the request's usage record. Totals may be incomplete.", "warning");
		}
		return saved === true;
	}
	// Pi persists the assistant before tools execute, but turn_end follows
	// *all* the tools. Share one write across parallel worker requests.
	async function beforeWorker(ctx: ExtensionContext, call: string, original: string | undefined) {
		// turn_start bounds its wait so ordinary replies can proceed. A start
		// already needs the connection: finish negotiating before taking its ID.
		const request = original ?? current;
		if (request) {
			await core.policy();
			if (!core.started) throw new Error(core.problem ?? "No worker started: OMS is unavailable.");
		}
		const owner = root();
		if (request !== current || (original && original !== owner)) throw new Error("No worker started: the request changed.");
		if (!core.meterBeforeWorkers || !owner) return owner;
		if (!early) {
			const prior = [...pending].filter(([, id]) => id === owner).map(([write]) => write);
			if (failed.size >= maxFailures) throw new Error("No worker started: repeated usage failures. Check storage and restart Pi.");
			if ((prior.length && !(await within(750, Promise.all(prior)))?.every(Boolean)) || failed.has(owner) || root() !== owner)
				throw new Error("No worker started: could not confirm earlier usage for this request.");
		}
		// Parallel tools can reach this point together after the same wait.
		if (!early) {
			const entry = latestEntry(ctx, true);
			const m = entry?.type === "message" ? entry.message : undefined;
			// Nested calls use their parent's id followed by / and a number.
			if (!entry || m?.role !== "assistant" || !m.content.some(p => p.type === "toolCall" && (p.id === call || call.startsWith(`${p.id}/`))))
				throw new Error("No worker started: cannot identify the requesting reply for its budget.");
			early = { root: owner, entry: entry.id, recorded: send(ctx, entry.id, started, false, `${m.provider}/${m.model}`, m.usage) };
		}
		if (early.root !== owner || !await early.recorded || root() !== owner)
			throw new Error("No worker started: could not confirm usage for this request.");
		return owner;
	}
	async function negotiate() {
		if (!core.started || core.protocol === undefined) await within(750, core.policy());
	}
	pi.on("turn_start", async ({ timestamp }) => {
		early = undefined;
		started = timestamp;
		// Print mode and sessions without bash may not have negotiated usage.turn
		// yet. Do it before even the first tool can spend this request's budget.
		if (current) await negotiate();
	});
	pi.on("turn_end", async (event, ctx) => {
		const { messageEntryId, message } = event;
		answered = event.outcome === "completed" && !event.toolResults.length && message.role === "assistant" && message.stopReason === "stop";
		const sent = early;
		early = undefined;
		if (sent && sent.entry === messageEntryId) {
			if (!showsProgress(event) || sent.root !== root() || !await sent.recorded) return;
			const left = await within(750, core.call("usage.budget", { id: sent.root }));
			if (sent.root === root()) budget = left?.budget ?? undefined;
		} else if (message.role === "assistant") await send(ctx, messageEntryId, started, false, `${message.provider}/${message.model}`, message.usage, !showsProgress(event));
	});
	pi.on("session_before_compact", async ({ reason }, ctx) => {
		setup = undefined;
		compact = { started: Date.now(), session: ctx.sessionManager.getSessionId(), owner: current, manual: reason === "manual",
			beforePrompt: !active && (reason === "threshold" || reason === "overflow") };
		if (current || compact.manual || compact.beforePrompt) await negotiate();
	});
	pi.on("session_compact_failed", () => { compact = undefined; });
	pi.on("session_compact", async ({ compactionEntry }, ctx) => {
		const pending = compact;
		compact = undefined;
		if (!pending || pending.session !== ctx.sessionManager.getSessionId() || pending.owner !== current) return;
		const saved = savedCompaction(ctx, compactionEntry);
		if (!saved) {
			// Pi reported a completed cut. Missing its receipt cannot free
			// the next prompt's allowance or the active owner's budget.
			if (pending.beforePrompt) setup = { session: pending.session };
			else if (current) gap(current);
			return;
		}
		// Pi may compact during prompt preparation, before the new owner
		// is known. Hold only this saved receipt until before_agent_start.
		if (pending.beforePrompt) {
			setup = { session: pending.session, entry: saved.id, usage: saved.usage, start: pending.started, end: Date.now() };
			return;
		}
		// Don't guess which earlier prompt owned this branch, or start a new
		// request on a failed cut or an unattributed automatic retry.
		if (!current && pending.manual) begin();
		await send(ctx, saved.id, pending.started, true, "", saved.usage);
	});
	return {
		root, beforeWorker,
		budget: () => current && !incomplete() ? budget : undefined,
		recent: () => core.requestUsage ? previous ?? current : undefined,
		// A new session cannot wait on the old controller's outstanding writes.
		handoff: () => current && { id: current, incomplete: incomplete() },
		inherit: ({ id, incomplete }: { id: string; incomplete: boolean }) => {
			current = id;
			initial = false;
			if (incomplete) gap(id);
		},
	};
}
