// Pi owns the boundaries of a request, the core owns the ledger. Never send
// messages or a price inferred from Pi's catalog to the accounting method.
import { createHash, randomUUID } from "node:crypto";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import type { Core } from "./core.ts";
import type { Group, Run } from "./protocol.ts";
import { within } from "./jobs.ts";

export function meter(pi: ExtensionAPI, core: Core) {
	let current: string | undefined;
	let previous: string | undefined;
	let started: number | undefined;
	let fromResult = false;
	let compact: number | undefined;
	let warned = false;
	let budget: string | undefined;
	const root = () => core.requestUsage ? current : undefined;
	pi.on("session_tree", () => { current = previous = undefined; });
	pi.on("before_agent_start", (event) => {
		budget = undefined;
		fromResult = false;
		if (event.messageType === "user" || event.message.customType === "oms-schedule") {
			previous = current;
			current = randomUUID().replaceAll("-", "");
		} else if (event.message.customType === "oms-result") {
			fromResult = true;
			// A group can finish after a different prompt, and a retry can
			// reuse members of another request. Never infer its owner from them.
			const { runs, group } = (event.message.details ?? {}) as { runs?: Run[]; group?: Group };
			if (group || !Array.isArray(runs)) current = group?.request_root;
			else {
				const first = runs[0]?.request_root;
				current = runs.every((r) => r.request_root === first) ? first : undefined;
			}
		}
	});
	async function send(ctx: ExtensionContext, entry: string, from: number | undefined, compaction: boolean,
		model: string, usage?: { input: number; output: number; cacheRead: number; cacheWrite: number; totalTokens?: number }) {
		const request_root = root();
		if (!request_root || !entry) return;
		const id = createHash("sha256").update(ctx.sessionManager.getSessionId()).update(":").update(entry).digest("hex").slice(0, 32);
		const finished_ms = Date.now();
		const saved = await within(750, core.call("usage.turn", {
			request_root, id, model, compaction, started_ms: from ?? finished_ms, finished_ms,
			from_result: core.turnOrigin && !compaction ? fromResult : undefined,
			usage: usage && { input: usage.input, output: usage.output, cacheRead: usage.cacheRead, cacheWrite: usage.cacheWrite, totalTokens: usage.totalTokens },
		}));
		if (root() === request_root) budget = saved?.budget;
		if (!saved?.recorded && !warned) {
			warned = true;
			ctx.ui.notify("OMS could not confirm the request's usage record. Totals may be incomplete.", "warning");
		}
	}
	pi.on("turn_start", ({ timestamp }) => { started = timestamp; });
	pi.on("turn_end", ({ messageEntryId, message }, ctx) => {
		if (message.role === "assistant") return send(ctx, messageEntryId, started, false, `${message.provider}/${message.model}`, message.usage);
	});
	pi.on("session_before_compact", () => { compact = Date.now(); });
	pi.on("session_compact", ({ compactionEntry }, ctx) => {
		if (compactionEntry) return send(ctx, compactionEntry.id, compact, true, "", compactionEntry.usage);
	});
	return {
		root,
		budget: () => budget,
		recent: () => core.requestUsage ? previous ?? current : undefined,
		inherit: (id: string) => { current = id; },
	};
}
