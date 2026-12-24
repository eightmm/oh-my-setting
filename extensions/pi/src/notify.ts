// What Pi tells the user besides what it shows by itself: results held for the next
// prompt, and a run that needs a login or whose patch waits.
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import * as format from "./format.ts";
import { type Run, undecided } from "./protocol.ts";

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
