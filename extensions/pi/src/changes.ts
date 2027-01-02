// Records what each turn changed and lets the model show or take back one of
// those changes. The core keeps the history; this only says when to look.
import { homedir } from "node:os";
import { resolve } from "node:path";
import { stripTerminalSequences } from "@earendil-works/pi-tui";
import { type AgentToolResult, defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Core } from "./core.ts";
import { checkWarning, clean, holds, KEPT_RUNS, rough, SUPERSEDED, who } from "./format.ts";
import { within } from "./jobs.ts";
import { type Change, type Methods, type Run, undecided } from "./protocol.ts";
import { address as peerAddress } from "./sessions.ts";

/** Longer than this a look may not hold up the agent. */
const PATIENCE = 1500;
/** Files named per change in a list, and in an answer about one. */
const FEW = 6;
const MANY = 40;

/** These tools don't edit the checkout. Notes and schedules live in OMS
 * state; team writers return patches from copies. Applying one is separate. */
export const HARMLESS =
	/^(read|grep|find|ls|tool_search|oms_(agents|status|handoff|machines|goal|memory|schedule|team|sessions)|lsp_(status|hover|signature_help|diagnostics|workspace_diagnostics|goto_[a-z_]+|find_references|(document|workspace)_symbols|(incoming|outgoing)_calls))$/;

export function changes(pi: ExtensionAPI, core: Core, boot?: () => string) {
	async function foreignClaimWarnings(cwd: string, session: string, paths: string[]): Promise<string | null> {
		if (!paths.length) return null;
		const board = await core.call("session.mail", { session, op: "board", cwd }).catch(() => null);
		if (!board || !Array.isArray(board.claims) || !board.claims.length) return null;
		const own = new Set([`pi:${session}`, ...(boot ? [peerAddress(process.pid, boot(), session)] : [])]);
		const wanted = new Set(paths);
		const hits = board.claims.filter((c) => !own.has(c.owner) && wanted.has(c.path));
		if (!hits.length) return null;
		const byPath = new Map<string, string[]>();
		for (const c of hits) {
			const list = byPath.get(c.path) ?? [];
			list.push(c.label ? `${c.program}(${c.label})` : c.program);
			byPath.set(c.path, list);
		}
		const shown = [...byPath.entries()].slice(0, 10).map(([p, owners]) => `${p} [${owners.join(", ")}]`);
		const more = byPath.size > 10 ? ` and ${byPath.size - 10} more` : "";
		return clean(`Advisory board claim conflict: ${shown.join("; ")}${more}`);
	}
	/** For a batch, which parts its patch holds and which it leaves out: it is never silently partial. */
	async function partial(id: string): Promise<string | undefined> {
		if (!id.startsWith("g")) return undefined;
		const { group } = await core.call("agent.group", { id });
		return group.combined?.patch ? `${holds(group)} are in this patch.` : undefined;
	}
	/** The state before the part of the turn that is not recorded yet; null when there is no repository. */
	let before: string | null | undefined;
	let settling: Promise<void> | undefined;
	let label = "";
	let retryAt = 0;
	/** The request of a later turn than any in the list, when looking failed. */
	let missed: string | undefined;
	let told = false;
	const edited = new Set<string>();

	const applies = (ctx: ExtensionContext) => !retryAt && (ctx.mode === "tui" || ctx.mode === "rpc");

	/** One failed look costs one turn; the next one tries again. */
	function skip(ctx: ExtensionContext, why: string): void {
		missed = label;
		if (!told) ctx.ui.notify(`This turn is not recorded for undo: ${why}.`, "warning");
		told = true;
	}

	function stop(ctx: ExtensionContext): void {
		if (retryAt) return;
		retryAt = Date.now() + 60_000;
		before = undefined;
		ctx.ui.notify("Changes are not recorded for undo. Will retry in a minute. Looking at the files takes too long here.", "warning");
	}

	/** Gives up after a moment; `late` then says so. Never throws: that would block the tool. */
	async function patiently<T>(ctx: ExtensionContext, work: Promise<T>, late = () => stop(ctx)): Promise<T | undefined> {
		const done = await within(PATIENCE, work.then((value) => ({ value }), (error: Error) => ({ error })));
		if (!done) late();
		else if ("error" in done) skip(ctx, done.error.message);
		else return done.value;
		return undefined;
	}

	/** The state before the first change of a turn; null if there is none to compare with. */
	async function start(ctx: ExtensionContext): Promise<string | null> {
		// A core that has yet to start says nothing about this repository.
		const late = () => skip(ctx, "the OMS core is still starting");
		if (!(await patiently(ctx, core.policy(), late))) return null;
		return (await patiently(ctx, core.call("workspace.changes", { cwd: ctx.cwd })))?.tree ?? null;
	}

	/** Records what changed since `before`, if anything could have. */
	async function record(ctx: ExtensionContext, ended: boolean): Promise<void> {
		const since = before;
		if (!since) return;
		before = undefined;
		const leaf = ended && ctx.sessionManager.getLeafId();
		const last = leaf && ctx.sessionManager.getEntry(leaf);
		const reply = last && last.type === "message" && last.message.role === "assistant" ? last.id : undefined;
		const turn = { cwd: ctx.cwd, since, label, session: ctx.sessionManager.getSessionId(), reply, by_tool: [...edited] };
		edited.clear();
		const seen = await patiently(ctx, core.call("history.record", turn));
		if (seen?.entry) missed = undefined;
	}

	pi.on("before_agent_start", async (event, ctx) => {
		// Nothing is left here unless a turn ended without saying so.
		await settle(ctx);
		if (Date.now() >= retryAt) retryAt = 0;
		before = undefined;
		edited.clear();
		// A message of an extension, such as a worker's result, continues the request before it.
		if (event.messageType !== "custom") label = event.prompt;
	});
	pi.on("tool_call", async (event, ctx) => {
		// Apply/undo can change files, but the core records them itself.
		if (!applies(ctx) || event.toolName === "oms_changes" || HARMLESS.test(event.toolName)) return;
		await settling;
		if (before === undefined) before = await start(ctx);
		const path = (event.input as { path?: unknown } | undefined)?.path;
		if (before && (event.toolName === "edit" || event.toolName === "write") && typeof path === "string") {
			edited.add(resolve(ctx.cwd, path.replace(/^@/, "").replace(/^~(?=\/)/, homedir())));
		}
	});
	const settle = (ctx: ExtensionContext, ended = false) => {
		settling = record(ctx, ended);
		return settling;
	};
	pi.on("agent_settled", (_event, ctx) => settle(ctx, true));
	// A turn that quitting cut short has changed files too.
	pi.on("session_shutdown", (_event, ctx) => settle(ctx));

	const actions = ["undo", "apply", "keep", "release", "resume"] as const;
	const tool = defineTool({
		name: "oms_changes",
		label: "OMS changes",
		description:
			"Earlier changes and agent patches.\nNo id lists them, id shows diff and conflicts. undo reverses, apply restores or takes a patch. " +
			"keep pins a change in Git for 30 days, release unpins, resume retries recording. Only act when asked. If unclear or edits may be the user's, show the diff and ask.",
		parameters: Type.Object({
			id: Type.Optional(Type.String({ description: "From the list" })),
			files: Type.Optional(Type.Array(Type.String(), { description: "Only these files or directories" })),
			action: Type.Optional(Type.Unsafe<(typeof actions)[number]>({ type: "string", enum: actions })),
		}),
		executionMode: "sequential",
		async execute(_id, { id, files, action }, _signal, _onUpdate, ctx) {
			// What this turn did so far is a change of its own, not part of an undo.
			await record(ctx, false);
			const { cwd } = ctx;
			if (action === "resume") {
				retryAt = 0;
				return text("Will try to record the next edit. Earlier missed changes cannot be recovered.", "resumed");
			}
			if (!id) return text(`${action ? "Nothing was changed: choose an id first.\n" : ""}${await list(ctx)}`, "listed");
			if (action === "keep" || action === "release") {
				if (files?.length) throw new Error("Only a whole change can be kept.");
				const { kept_until } = await core.call("history.keep", { cwd, id, release: action === "release" });
				return text(kept_until ? `Kept ${id} until ${new Date(kept_until * 1000).toISOString()}.` : `Released ${id}.`, action, id);
			}
			const which = { cwd, id, ...(files?.length ? { files } : {}) };
			const run = id.startsWith("r") ? (await core.call("agent.get", { id })).run : undefined;
			if (action && run?.of) throw new Error(`Nothing was changed: ${id} wrote this checking ${run.of}, a by-product of the check, not a change.`);
			const warning = run && checkWarning(run);
			if (action === "apply" && warning) {
				throw new Error(`The verify command of ${id} ${warning}. Nothing was changed. The user can still apply it in the Agent Hub (/oms).`);
			}
			if (action) {
				const session = ctx.sessionManager.getSessionId();
				const forward = action === "apply";
				const done = await core.call("history.undo", { ...which, session, forward });
				const report = [await partial(id), outcome(done, id, forward)];
				if (forward) {
					const touched = (done.entry?.files ?? done.files).map((f) => f.path);
					const claimWarning = await foreignClaimWarnings(cwd, session, touched);
					if (claimWarning) {
						report.push(claimWarning);
						if (done.entry) ctx.ui.notify(claimWarning, "warning");
					}
				}
				if (forward && done.entry && /^[rg]/.test(id)) {
					report.push(`${files?.length ? "Selected paths only. " : ""}Apply did not test the resulting tree. Check it before reporting success.`);
				}
				return text(report.filter(Boolean).join("\n"), done.entry ? (forward ? "applied" : "undone") : "unchanged", id, done.entry?.id);
			}
			const forward = /^[rg]/.test(id);
			const shown = await core.call("history.show", which);
			const trial = shown.total && !run?.of ? await core.call("history.undo", { ...which, forward, dry_run: true }) : undefined;
			const claimWarning = await foreignClaimWarnings(cwd, ctx.sessionManager.getSessionId(), shown.files.map((f) => f.path));
			const note = run?.verdict === "superseded" ? SUPERSEDED : await partial(id);
			return text([...(note ? [note] : []), ...(claimWarning ? [claimWarning] : []), ...about(shown, id), ...(trial ? [verdict(trial, forward)] : []), "", plain(shown.text)].join("\n"), "shown", id);
		},
	});
	pi.registerTool({ ...tool, exposure: "deferred" });

	async function list(ctx: ExtensionContext): Promise<string> {
		const { root, entries } = await core.call("history.list", { cwd: ctx.cwd });
		if (!root) return "Changes are kept only inside a Git repository.";
		const { runs } = await core.call("agent.list", { cwd: ctx.cwd, limit: KEPT_RUNS });
		// Those that wait for a decision first: the cut must not take one for decided ones.
		const patches = runs.filter((run) => run.patch && !run.of && run.root === root).sort((a, b) => Number(undecided(b)) - Number(undecided(a))).slice(0, 10);
		const here = ctx.sessionManager.getSessionId();
		const lines = entries.map((entry) => line(entry, here));
		if (retryAt) lines.unshift("Recording paused after a timeout. Use resume or wait a minute.");
		else if (missed !== undefined) lines.unshift(clean(`Not recorded, and later than these: "${missed.slice(0, 80)}"`));
		if (patches.length) lines.push("Patches of agents:", ...patches.map(patch));
		return lines.join("\n") || "No changes are recorded yet.";
	}

	return tool;
}

/** `entry` is the change an undo or apply recorded, which undoes it in turn. */
const text = (body: string, state: string, id?: string, entry?: string): AgentToolResult<{ state: string; id?: string; entry?: string }> => ({
	content: [{ type: "text", text: body }],
	details: { state, ...(id ? { id } : {}), ...(entry ? { entry } : {}) },
});

/** A diff keeps its tabs, but nothing in it may reach the terminal as a command. */
const plain = (body: string) =>
	stripTerminalSequences(body).replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/g, "");

const count = (file: Change["files"][number]) =>
	clean(`${file.path} ${file.added === null ? "binary" : `+${file.added} -${file.deleted}`}`);

function names(files: Change["files"], total: number, most: number): string {
	const rest = total - Math.min(files.length, most);
	return files.slice(0, most).map(count).join(", ") + (rest > 0 ? `, and ${rest} more` : "");
}

function line(entry: Change, session: string): string {
	const ago = rough(Date.now() / 1000 - entry.at);
	const what = { turn: "", undo: `undo of ${entry.of} `, apply: `apply of ${entry.of} ` }[entry.kind];
	const others = entry.files.filter((file) => !file.by_tool);
	const notes = [
		entry.session === session ? "" : "another session",
		others.length ? `changed by a command, or by the user meanwhile: ${names(others, others.length, FEW)}` : "",
		entry.left_out.length ? `cannot be undone, or not in full: ${entry.left_out.slice(0, FEW).join(", ")}` : "",
		entry.gone ? "too old to undo" : entry.kept_until ? `kept until ${new Date(entry.kept_until * 1000).toISOString()}` : "",
	].filter(Boolean);
	const files = entry.total ? names(entry.files, entry.total, FEW) : "no tracked file";
	return clean(`${entry.id} ${ago} ago ${what}"${entry.label}": ${files}${notes.length ? ` [${notes.join("; ")}]` : ""}`);
}

function patch(run: Run): string {
	const files = run.changed_files.length;
	const batch = run.group ? ` (batch ${run.group})` : "";
	const replaced = run.verdict === "superseded" ? " (superseded)" : "";
	return clean(`${run.id} ${who(run)} "${run.task.replace(/\s+/g, " ").slice(0, 100)}": ${files} file${files === 1 ? "" : "s"}${batch}${replaced}`);
}

function about(of: Pick<Methods["history.show"][1], "files" | "total" | "left_out">, id: string): string[] {
	const others = /^[rg]/.test(id) ? [] : of.files.filter((file) => !file.by_tool);
	return [
		`Files of ${id}: ${of.total ? names(of.files, of.total, MANY) : "none"}`,
		...(others.length ? [`Changed by a command, or by the user meanwhile: ${names(others, others.length, MANY)}`] : []),
		...(of.left_out.length ? [`Not covered, or not in full, because Git ignores them or converts what is written: ${clean(of.left_out.join(", "))}`] : []),
	];
}

function verdict(trial: Methods["history.undo"][1], forward: boolean): string {
	const what = forward ? "apply" : "undo";
	if (trial.already) return forward ? "The files already have this change." : "The files do not have this change any more.";
	if (trial.conflicts.length) return `${what} would conflict with later edits in: ${clean(trial.conflicts.join(", "))}`;
	if (trial.review) return `Cannot apply: ${clean(trial.review)}.`;
	return `${what} would fit the files as they are now.`;
}

function outcome(done: Methods["history.undo"][1], id: string, forward: boolean): string {
	if (done.entry) {
		const past = forward ? "Applied" : "Undone";
		const reset = done.new_modes.length
			? [`Now with the permissions of a new file, as are their directories: ${clean(done.new_modes.join(", "))}. Tell the user if one may have been private.`]
			: [];
		return [`${past}, recorded as ${done.entry.id}; undo that to go back.`, ...about({ ...done, files: done.entry.files }, id), ...reset].join("\n");
	}
	if (done.already) return `Nothing was changed. ${verdict(done, forward)}`;
	return (
		`Nothing was changed: later edits, or content Git filters out, are in the way in ${clean(done.conflicts.join(", "))}. ` +
		`The other files can go alone with \`files\`; merge these by hand from the diff of ${id}, without losing the later edits.`
	);
}
