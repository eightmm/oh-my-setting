// What Pi tells the user besides what it shows by itself: results held for the next
// prompt, and a run that needs a login or whose patch waits.
import { createHash } from "node:crypto";
import { type Core, stateRoot } from "./core.ts";
import { existsSync } from "node:fs";
import { join } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import * as format from "./format.ts";
import { isLive, type Run, undecided } from "./protocol.ts";

export interface Deferred {
	session: string;
	leaf: string | null;
	message: Parameters<ExtensionAPI["sendMessage"]>[0];
}

/** Pi's nextTurn queue follows tree navigation. Hand a result to it only when
 * the prompt starts on the owning branch, before Pi consumes that queue. */
export function nextPrompt(pi: ExtensionAPI, pending: Deferred[]) {
	pi.on("session_shutdown", ({ reason }) => {
		if (reason !== "reload") pending.length = 0;
	});
	pi.on("before_agent_start", (event, ctx) => {
		if (!pending.length || event.messageType !== "user") return;
		const session = ctx.sessionManager.getSessionId();
		const path = new Set(ctx.sessionManager.getBranch().map((e) => e.id));
		for (const { session: owner, leaf, message } of pending.splice(0)) {
			if (owner === session && (!leaf || path.has(leaf))) pi.sendMessage(message, { deliverAs: "nextTurn" });
			else ctx.ui.notify("A deferred result belongs to another branch. It remains available in OMS.", "info");
		}
	});
	return (ctx: ExtensionContext | undefined, message: Deferred["message"]) => {
		if (!ctx) return;
		pending.push({ session: ctx.sessionManager.getSessionId(), leaf: ctx.sessionManager.getLeafId?.() ?? null, message });
		if (pending.length > 50) {
			pending.shift();
			ctx.ui.notify("The oldest deferred result is now available only in OMS.", "warning");
		}
	};
}

/** Runs whose notice is remembered. */
const KEEP = 500;

/**
 * Tells in Pi that a run needs a login or that its patch waits for a decision, which Pi
 * shows nowhere else: once for each run, whose end can come again after /new or /reload.
 * `told` therefore lasts until Pi quits.
 */
export function waits(run: Run, host: { told: Set<string>; notify(text: string, level: "info" | "warning"): void; watching(id: string): boolean }): void {
	if (run.status === "cancelled") return;
	const login = run.error?.kind === "auth_required" ? run.error : undefined;
	if (!login && !(run.status === "succeeded" && undecided(run))) return;
	const { told } = host;
	const key = `${run.id}:${login ? "login" : "patch"}`;
	if (told.has(key)) return;
	told.add(key);
	const [oldest] = told;
	if (told.size > KEEP && oldest) told.delete(oldest);
	// The Hub shows it already.
	if (host.watching(run.id)) return;
	const who = format.who(run);
	if (login) return host.notify(`${who} needs a login: ${format.clean(login.message)}`, "warning");
	const files = `${run.changed_files.length} file${run.changed_files.length === 1 ? "" : "s"}`;
	host.notify(`${who} changed ${files}; its patch waits for your decision in /oms agents.`, "info");
}

/** The caller supplies the key. A model cannot select another call's receipt. */
export async function ticket(core: Core, ctx: ExtensionContext, call: string, leaf: string | null, notify: boolean) {
	if (!leaf || !call || !ctx.sessionManager.getSessionFile?.()) return {};
	if (!core.receipts) await core.policy();
	if (!core.receipts) return {};
	return { receipt: { request_id: createHash("sha256").update(call).digest("hex"), leaf, notify } };
}

/** Pi's persisted message is the acknowledgement, as for scheduled fires.
 * A resumed session reads results without starting a model turn. */
export function deliveries(pi: ExtensionAPI, core: Core, busy: (id: string) => boolean) {
	let generation = 0;
	const offered = new Set<string>();
	pi.on("session_shutdown", () => {
		generation++;
		offered.clear();
	});
	function branch({ sessionManager: session }: ExtensionContext, until?: string) {
		// Walk only the receipt window, not the entire session before slicing it.
		const leaves: string[] = [];
		const seen = new Set<string>();
		let id = session.getLeafId();
		while (id && id !== until && leaves.length < 4096) {
			const entry = session.getEntry(id);
			if (!entry) break; // As in Pi's getBranch, keep the readable suffix.
			if (entry.id !== id) return;
			leaves.push(id);
			id = entry.parentId;
			if (entry.type !== "custom_message" || entry.customType !== "oms-result") continue;
			const details = entry.details as { runs?: Run[]; group?: { id: string } } | undefined;
			if (details?.group?.id) seen.add(details.group.id);
			if (Array.isArray(details?.runs)) for (const run of details.runs.slice(0, 128)) if (run?.id) seen.add(run.id);
		}
		if (until && id !== until) return;
		return { seen, leaves: leaves.reverse() };
	}
	async function reconcile(ctx: ExtensionContext, resume: boolean) {
		if (!ctx.sessionManager.getSessionFile?.() || !ctx.sessionManager.getLeafId?.() || !existsSync(join(stateRoot(), "requests.json"))) return;
		const stamp = generation;
		if (!core.receipts) await core.policy();
		if (stamp !== generation || !core.receipts) return;
		const page = branch(ctx);
		const anchor = page?.leaves.at(-1);
		if (!page || !anchor) return;
		const params = { session: ctx.sessionManager.getSessionId(), cwd: ctx.cwd, leaves: page.leaves };
		let tail = page;
		const seen = (id: string) => page.seen.has(id) || tail.seen.has(id);
		// A result can become durable while pending/get is in flight. Never
		// redeliver it or acknowledge the old branch from a sibling.
		const current = () => {
			if (stamp !== generation || ctx.sessionManager.getSessionId() !== params.session) return false;
			if (ctx.sessionManager.getLeafId() === tail.leaves.at(-1)) return true;
			const next = branch(ctx, anchor);
			if (!next) return false;
			tail = next.leaves.length ? next : page;
			return true;
		};
		const { events } = await core.call("delivery.pending", params);
		if (!events.length || !current()) return;
		const ids = events.filter(seen);
		for (let i = 0; i < ids.length; i += 128) {
			if (!current()) return;
			await core.call("delivery.ack", { ...params, ids: ids.slice(i, i + 128) });
		}
		if (!resume) return;
		const skip = (id: string) => seen(id) || offered.has(id) || busy(id);
		for (const id of events.filter((id) => !skip(id)).slice(0, 32)) {
			if (!current()) return;
			if (skip(id)) continue;
			const group = id.startsWith("g") ? (await core.call("agent.group", { id })).group : undefined;
			const run = group ? undefined : (await core.call("agent.get", { id })).run;
			if (!current()) return;
			if (skip(id)) continue;
			if (run ? isLive(run) || run.session !== params.session : group?.status === "running" || group?.session !== params.session) continue;
			// Use short links even for a large number of old completions.
			const content = run ? format.line(run) : `Group ${id} ${group?.status}. Ask oms_team for its result.`;
			pi.sendMessage({ customType: "oms-result", display: true, content, details: run ? { runs: [run] } : { group } }, { triggerTurn: false });
			if (offered.size >= 2048) offered.delete(offered.values().next().value!);
			offered.add(id);
		}
	}
	function check(ctx: ExtensionContext, resume: boolean) {
		const stamp = generation;
		void reconcile(ctx, resume).catch((error: Error) => {
			try {
				if (stamp === generation) ctx.ui.notify(`Could not confirm delivery of OMS results. ${format.flat(error.message).slice(0, 240)}`, "warning");
			} catch {
				// A run can end in a session that Pi has left. Thrown from here, that would end Pi.
			}
		});
	}
	pi.on("agent_settled", (_event, ctx) => check(ctx, false));
	return (ctx: ExtensionContext) => check(ctx, true);
}
