// Records what each turn changed and lets the model show or take back one of
// those changes. The core keeps the history; this only says when to look.
import { homedir } from "node:os";
import { resolve } from "node:path";
import { stripTerminalSequences } from "@earendil-works/pi-tui";
import { type AgentToolResult, defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Look } from "./advisor.ts";
import type { Core } from "./core.ts";
import { clean, holds, KEPT_RUNS, rough, who } from "./format.ts";
import { within } from "./jobs.ts";
import { type Change, type Changes, type Methods, type Run, undecided } from "./protocol.ts";

/** Longer than this a look may not hold up the agent. */
const PATIENCE = 1500;
/** Files named per change in a list, and in an answer about one. */
const FEW = 6;
const MANY = 40;

/** Tools that change no file of the user. Any other one may, a shell above all; of the language servers' only these. */
const HARMLESS =
	/^(read|grep|find|ls|tool_search|oms_(agents|status|changes|handoff|machines|goal)|lsp_(status|hover|signature_help|diagnostics|workspace_diagnostics|goto_[a-z_]+|find_references|(document|workspace)_symbols|(incoming|outgoing)_calls))$/;

export function changes(pi: ExtensionAPI, core: Core) {
	/** For a batch, which parts its patch holds and which it leaves out: it is never silently partial. */
	async function partial(id: string): Promise<string | undefined> {
		if (!id.startsWith("g")) return undefined;
		const { group } = await core.call("agent.group", { id });
		return group.combined?.patch ? `${holds(group)} are in this patch.` : undefined;
	}
	/** The state before the part of the turn that is not recorded yet; null when there is no repository. */
	let before: string | null | undefined;
	/** The end of the last turn, for the advisor, which asks for the same. */
	let settled: { since: string; seen: Changes } | undefined;
	let settling: Promise<void> | undefined;
	let label = "";
	let off = false;
	/** The request of a later turn than any in the list, when looking failed. */
	let missed: string | undefined;
	let told = false;
	const edited = new Set<string>();

	const applies = (ctx: ExtensionContext) => !off && (ctx.mode === "tui" || ctx.mode === "rpc");
	const ask = (ctx: ExtensionContext, since?: string): Promise<Changes> =>
		core.call("workspace.changes", { cwd: ctx.cwd, ...(since ? { since } : {}) });

	/** One failed look costs one turn; the next one tries again. */
	function skip(ctx: ExtensionContext, why: string): void {
		missed = label;
		if (!told) ctx.ui.notify(`This turn is not recorded for undo: ${why}.`, "warning");
		told = true;
	}

	function stop(ctx: ExtensionContext): void {
		if (off) return;
		off = true;
		before = undefined;
		ctx.ui.notify("Changes are not recorded for undo in this session: looking at the files takes too long here.", "warning");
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
		return (await patiently(ctx, ask(ctx)))?.tree ?? null;
	}

	/** Records what changed since `before`, if anything could have. */
	async function record(ctx: ExtensionContext): Promise<{ since: string; seen: Changes } | undefined> {
		const since = before;
		if (!since) return undefined;
		before = undefined;
		const turn = { cwd: ctx.cwd, since, label, session: ctx.sessionManager.getSessionId(), by_tool: [...edited] };
		edited.clear();
		const seen = await patiently(ctx, core.call("history.record", turn));
		if (seen?.entry) missed = undefined;
		return seen && { since, seen };
	}

	pi.on("before_agent_start", async (event, ctx) => {
		// Nothing is left here unless a turn ended without saying so.
		await settle(ctx);
		settled = undefined;
		before = undefined;
		edited.clear();
		// A message of an extension, such as a worker's result, continues the request before it.
		if (event.messageType !== "custom") label = event.prompt;
	});
	pi.on("tool_call", async (event, ctx) => {
		if (!applies(ctx) || HARMLESS.test(event.toolName)) return;
		await settling;
		if (before === undefined) before = await start(ctx);
		const path = (event.input as { path?: unknown } | undefined)?.path;
		if (before && (event.toolName === "edit" || event.toolName === "write") && typeof path === "string") {
			edited.add(resolve(ctx.cwd, path.replace(/^@/, "").replace(/^~(?=\/)/, homedir())));
		}
	});
	const settle = (ctx: ExtensionContext) => {
		settling = record(ctx).then((end) => {
			settled = end;
		});
		return settling;
	};
	pi.on("agent_settled", (_event, ctx) => settle(ctx));
	// A turn that quitting cut short has changed files too.
	pi.on("session_shutdown", (_event, ctx) => settle(ctx));

	const actions = ["undo", "apply"] as const;
	const tool = defineTool({
		name: "oms_changes",
		label: "OMS changes",
		description:
			"What earlier turns changed in files, and agents' patches; find them here, not in Git. No id: the list, newest first. id: its diff and whether undo fits. " +
			"undo takes one change out and keeps later work (undo again redoes); apply puts a change or an agent's patch (r… id, g… for a batch) in. All or nothing; commits and index stay. " +
			"Undo or apply only when the user asked; if the change meant is unclear or files may hold the user's own edits, show the diff and ask first.",
		parameters: Type.Object({
			id: Type.Optional(Type.String({ description: "From the list" })),
			files: Type.Optional(Type.Array(Type.String(), { description: "Only these files or directories" })),
			action: Type.Optional(Type.Unsafe<(typeof actions)[number]>({ type: "string", enum: actions })),
		}),
		executionMode: "sequential",
		async execute(_id, { id, files, action }, _signal, _onUpdate, ctx) {
			// What this turn did so far is a change of its own, not part of an undo.
			await record(ctx);
			const { cwd } = ctx;
			if (!id) return text(`${action ? "Nothing was changed: choose an id first.\n" : ""}${await list(ctx)}`, "listed");
			const which = { cwd, id, ...(files?.length ? { files } : {}) };
			const run = id.startsWith("r") ? (await core.call("agent.get", { id })).run : undefined;
			if (action && run?.of) throw new Error(`Nothing was changed: ${id} wrote this checking ${run.of}, a by-product of the check, not a change.`);
			if (action === "apply" && run?.verified?.passed === false) {
				throw new Error(`Nothing was changed: the verify command of ${id} failed, so it is not offered. The user can still apply it in the Agent Hub (/oms).`);
			}
			if (action) {
				const session = ctx.sessionManager.getSessionId();
				const forward = action === "apply";
				const done = await core.call("history.undo", { ...which, session, forward });
				return text([await partial(id), outcome(done, id, forward)].filter(Boolean).join("\n"), done.entry ? (forward ? "applied" : "undone") : "unchanged", id, done.entry?.id);
			}
			const forward = /^[rg]/.test(id);
			const shown = await core.call("history.show", which);
			const trial = shown.total && !run?.of ? await core.call("history.undo", { ...which, forward, dry_run: true }) : undefined;
			const note = await partial(id);
			return text([...(note ? [note] : []), ...about(shown, id), ...(trial ? [verdict(trial, forward)] : []), "", plain(shown.text)].join("\n"), "shown", id);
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
		if (off) lines.unshift("Changes of this session are not recorded.");
		else if (missed !== undefined) lines.unshift(clean(`Not recorded, and later than these: "${missed.slice(0, 80)}"`));
		if (patches.length) lines.push("Patches of agents:", ...patches.map(patch));
		return lines.join("\n") || "No changes are recorded yet.";
	}

	return {
		tool,
		/** A look for the advisor. Where the history wants the same one, both share it. */
		look: (ctx: ExtensionContext): Look => async (since) => {
			if (since && since === settled?.since) return settled.seen;
			const started = Date.now();
			const seen = await ask(ctx, since);
			if (!since && applies(ctx)) {
				before = seen.tree;
				if (Date.now() - started > PATIENCE) stop(ctx);
			}
			return seen;
		},
	};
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
		entry.gone ? "too old to undo" : "",
	].filter(Boolean);
	const files = entry.total ? names(entry.files, entry.total, FEW) : "no tracked file";
	return clean(`${entry.id} ${ago} ago ${what}"${entry.label}": ${files}${notes.length ? ` [${notes.join("; ")}]` : ""}`);
}

const patch = (run: Run) =>
	clean(`${run.id} ${who(run)} "${run.task.replace(/\s+/g, " ").slice(0, 100)}": ${run.changed_files.length} files${run.group ? ` (batch ${run.group})` : ""}`);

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
