// Notes the user asked to keep across sessions. The model decides what to keep
// and when to look; the core stores them and refuses what may not be kept.
import { statSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Core } from "./core.ts";
import * as format from "./format.ts";
import { KINDS, type Note, SCOPES, SOURCES } from "./protocol.ts";

const ACTIONS = ["remember", "recall", "forget", "update"] as const;
const OFFER = "oms-memory";
/** Milliseconds the first request waits for the notes. */
const WAIT = 1500;
const one = <T extends string>(values: readonly T[]) => Type.Optional(Type.Unsafe<T>({ type: "string", enum: values }));

/** Whether any note was ever kept: the core's file, found as the core finds its state. Without one nothing is asked. */
function kept(): boolean {
	const xdg = process.env.XDG_STATE_HOME;
	const state = xdg && isAbsolute(xdg) ? xdg : join(homedir(), ".local/state");
	return (statSync(join(state, "oms-v2/memory/entries.jsonl"), { throwIfNoEntry: false })?.size ?? 0) > 1;
}

const said = (n: Note) => `"${format.clean(n.content)}" (${n.scope} ${n.kind.replace("_", " ")}, ${n.id})`;

export function memory(pi: ExtensionAPI, core: Pick<Core, "call">) {
	const text = (text: string) => ({ content: [{ type: "text" as const, text }], details: {} });
	const tool = defineTool({
		name: "oms_memory",
		label: "OMS memory",
		description:
			"Notes kept across sessions for the user, this computer or project (default). remember only what the user asked or agreed to keep, " +
			"never your guesses; recall (text: words) before asking again. update id with text corrects it; update id alone marks it obsolete, when code or user now say otherwise (they win). forget deletes. key: topic, e.g. package-manager.",
		parameters: Type.Object({
			action: Type.Unsafe<(typeof ACTIONS)[number]>({ type: "string", enum: ACTIONS }),
			text: Type.Optional(Type.String()),
			id: Type.Optional(Type.String()),
			scope: one(SCOPES),
			kind: one(KINDS),
			source: one(SOURCES),
			key: Type.Optional(Type.String()),
		}),
		async execute(_id, { action, text: words, id, scope: given, kind, source, key }, _signal, _onUpdate, ctx) {
			const scope = given ?? (action === "remember" && !id ? "project" : undefined);
			const { cwd } = ctx;
			if (action === "recall") {
				const { text: notes } = await core.call("memory.recall", { cwd, ...(words ? { query: words } : {}), limit: 30 });
				return text(notes ? `Notes; the code, config and the user's words win over them:\n${notes}` : "No note fits.");
			}
			if (action === "update" && !id) throw new Error("update needs the id of a note.");
			if (action === "remember" || (action === "update" && words)) {
				if (!words || (action === "remember" && (!kind || !source))) throw new Error("remember needs text, kind and source.");
				// A correction keeps the scope, kind, source and key it does not change.
				const keep = { ...(scope ? { scope } : {}), ...(kind ? { kind } : {}), ...(source ? { source } : {}), ...(key ? { key } : {}) };
				const { entry, known } = await core.call("memory.save", { cwd, ...keep, content: words, ...(id ? { replace: id } : {}) });
				// The user sees every note that is kept, and how to take it back.
				if (!known) ctx.ui.notify(`OMS will remember ${said(entry)}. Ask to forget it, or remove it under memory in /oms.`, "info");
				return text(known ? `Already kept as ${entry.id}.` : `Kept as ${entry.id}${id ? `; ${id} is obsolete` : ""}.`);
			}
			if (!id) throw new Error(`${action} needs the id of a note.`);
			const { entry } = await core.call("memory.forget", { cwd, id, delete: action === "forget" });
			ctx.ui.notify(`OMS ${action === "forget" ? "forgot" : "marked as obsolete"} ${said(entry)}.`, "info");
			return text(`${action === "forget" ? "Forgotten" : "Obsolete"}: ${entry.id}.`);
		},
	});
	// Found through Pi's tool_search; oms.ts declares it outright when that is missing.
	pi.registerTool({ ...tool, exposure: "deferred" });

	// Once per session, before its first request: the closest notes, so that nobody has to repeat them.
	const offered = new Set<string>();
	const tries = new Map<string, number>();
	pi.on("before_agent_start", async (event, ctx: ExtensionContext) => {
		// Only where a core may be started, and not for a turn of OMS's own messages.
		if (event.messageType === "custom" || (ctx.mode !== "tui" && ctx.mode !== "rpc")) return;
		const session = ctx.sessionManager.getSessionId();
		if (offered.has(session)) return;
		// A resumed or reloaded session has them already.
		if (ctx.sessionManager.getBranch().some((e) => e.type === "custom_message" && e.customType === OFFER)) return;
		if (!kept()) return void offered.add(session);
		// A core that is slow to start costs this offer, never the turn.
		let timer: ReturnType<typeof setTimeout> | undefined;
		const late = new Promise<undefined>((done) => {
			timer = setTimeout(() => done(undefined), WAIT);
		});
		const found = await Promise.race([core.call("memory.recall", { cwd: ctx.cwd, limit: 20 }).catch(() => null), late]);
		clearTimeout(timer);
		// A core that was too slow gets two more chances with the next requests.
		const tried = (tries.get(session) ?? 0) + 1;
		tries.set(session, tried);
		if (found !== undefined || tried >= 3) offered.add(session);
		if (!found?.entries.length) return;
		const head = "Notes the user asked OMS to keep, from earlier sessions. The code, config and the user's words now win; oms_memory recalls more or corrects one.";
		return { message: { customType: OFFER, content: `${head}\n${found.text}`, display: false } };
	});
	return { tool };
}
