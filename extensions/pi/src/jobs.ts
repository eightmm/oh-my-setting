// Shell commands in the background, as one more parameter of Pi's own `bash`.
// Whatever watches or blocks the call of `bash` therefore sees these commands
// too, but not their output. Long output of any bash call is shortened by the
// core before it enters the context.
import { mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { readFile, stat } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";
import {
	type BashOperations,
	type BashToolDetails,
	createBashToolDefinition,
	DEFAULT_MAX_BYTES,
	type ExtensionAPI,
	type ExtensionContext,
	getShellConfig,
	isBashToolResult,
	isToolCallEventType,
	type ToolResultEvent,
	type ToolResultEventResult,
} from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Core } from "./core.ts";
import { flat } from "./format.ts";
import type { Run } from "./protocol.ts";

/** Shorter output is not worth a second look. */
const LONG = 8_000;
/** Bytes of a saved output that are still read, below what the core takes in one message. */
const MAX_SAVED = 3_500_000;
const PATIENCE = 5_000;
/** Files with the original output; the oldest ones go first. */
const MAX_FILES = 50;

/** How an end is told: `quiet` starts a turn only when the run did not succeed. */
export type Told = "result" | "quiet" | "advice";

/** One command that only reads files. The model asked for their text, not for a report on it. */
const READS = /^\s*(cat|head|tail|sed\s+-n)\s[^|&;<>$`\n]*$/;

/** Commands after which GitHub has something new. */
const PUSHES = /\bgit(\s+-[cC]\s+\S+|\s+-\S+)*\s+push\b|\bgh\s+pr\s+(create|ready)\b/;
export const PUBLISHES = new RegExp(`${PUSHES.source}|\\bgh\\s+(pr|run|workflow)\\s`);
/** What Git and `gh` print once commits are where checks run: a ref that moved or is new, or the request's address. */
const ARRIVED = /^ (  [0-9a-f]+\.\.|\+ [0-9a-f]+\.\.\.|\* \[new branch\]).* -> |\/pull\/\d+$|#\d+ is marked as "ready/m;
/** What a line of help may cost. */
const HINT = 2_000;

const OUTPUTS = Symbol.for("oms-v2.outputs");
const shelf = globalThis as { [OUTPUTS]?: { dir: string; next: number } };

/** Saves text in a private file that lives as long as this Pi. */
function keep(text: string): string {
	const outputs = (shelf[OUTPUTS] ??= { dir: mkdtempSync(join(tmpdir(), "oms-v2-output-")), next: 1 });
	mkdirSync(outputs.dir, { recursive: true, mode: 0o700 });
	const path = join(outputs.dir, `${String(outputs.next++).padStart(6, "0")}.log`);
	writeFileSync(path, text, { mode: 0o600, flag: "wx" });
	for (const old of readdirSync(outputs.dir).sort().slice(0, -MAX_FILES)) rmSync(join(outputs.dir, old), { force: true });
	return path;
}

/** As the core names it; a file not written yet by its directory. */
function real(path: string): string {
	try {
		return realpathSync(path);
	} catch {
		const up = dirname(path);
		return up === path ? path : join(real(up), basename(path));
	}
}
const inside = (dir: string, path: string): boolean => {
	const rel = relative(dir, path);
	return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
};

/**
 * Without a core Pi's `bash` stays as it is. `started` hears of each new job, whether
 * its success should go on by itself and the files of its directory just before it
 * began; `running` lists the jobs that still run.
 */
export function jobs(
	pi: ExtensionAPI,
	core: Core | undefined,
	started: (run: Run, wake: boolean, tree: string | undefined, leaf: string | null) => void,
	running: () => Run[] = () => [],
): void {
	pi.on("session_shutdown", (event) => {
		if (event.reason !== "quit" || !shelf[OUTPUTS]) return;
		rmSync(shelf[OUTPUTS].dir, { recursive: true, force: true });
		delete shelf[OUTPUTS];
	});
	if (!core) return;

	let [builtin, ours] = [false, false];
	/** The job a call of bash started, so that it is not told of itself. */
	const own = new Map<string, string>();
	/** Jobs whose tree the model was told it changes; once each. */
	const told = new Set<string>();

	/** A test that runs while its files change tests neither version; the model did not notice that on its own. */
	function overlap(event: ToolResultEvent, ctx: ExtensionContext): string | undefined {
		if (event.isError) return undefined;
		const input = event.input as { path?: unknown; background?: unknown };
		const edits = (event.toolName === "edit" || event.toolName === "write") && typeof input.path === "string";
		if (!edits && !(event.toolName === "bash" && input.background === true)) return undefined;
		const where = real(edits ? resolve(ctx.cwd, String(input.path).replace(/^@/, "").replace(/^~(?=\/)/, homedir())) : ctx.cwd);
		const mine = own.get(event.toolCallId);
		own.delete(event.toolCallId);
		const hit = running().filter((job) => job.id !== mine && !told.has(job.id) && (inside(job.cwd, where) || (!edits && inside(where, job.cwd))));
		for (const job of hit) told.add(job.id);
		const what = (job: Run) => flat(job.name ?? job.task).slice(0, 60);
		return hit.map((job) => `[job ${job.id} (${what(job)}) is still running in this tree; its result may not reflect these edits]`).join("\n") || undefined;
	}
	const ask = () => pi.getAllTools().find((tool) => tool.name === "bash")?.sourceInfo.source === "builtin" && pi.getActiveTools().includes("bash");

	const extend = async (ctx: ExtensionContext): Promise<void> => {
		builtin = ask();
		// In these modes Pi exits after its answer, and so would the command.
		if (!builtin || ctx.mode === "print" || ctx.mode === "json" || !(await core.bash())) return;
		builtin = ask(); // One may have come meanwhile.
		if (!builtin) return;
		const { shellPath, options } = shell(pi);
		// Without renderers of its own the tool keeps Pi's.
		const { renderCall: _call, renderResult: _result, ...bash } = createBashToolDefinition(ctx.cwd, options);
		ours = true;
		pi.registerTool({
			...bash,
			promptGuidelines: [
				...(bash.promptGuidelines ?? []),
				"Use bash background: true for long builds or tests while other work remains; keep short commands in the foreground. Its end arrives as a message: never poll or sleep; with nothing else to do, end your turn. It stops when Pi quits: start what must outlast Pi as a detached process or cluster job.",
			],
			parameters: Type.Object({
				...bash.parameters.properties,
				background: Type.Optional(Type.Boolean({ description: "Return at once; a message reports the end, and a failure wakes you" })),
				wake: Type.Optional(Type.Boolean({ description: "With background: wake you on success too" })),
				record_workspace: Type.Optional(Type.Boolean({ description: "With background: record Git trees around a verification command; omit for ordinary jobs" })),
			}),
			async execute(id, { background, wake, record_workspace, ...params }, signal, onUpdate, ctx) {
				if (!background) {
					if (record_workspace) throw new Error("Recording workspace observations requires background: true");
					return bash.execute(id, params, signal, onUpdate, ctx);
				}
				signal?.throwIfAborted();
				const session = ctx.sessionManager.getSessionId();
				const leaf = ctx.sessionManager.getLeafId?.() ?? null;
				const { timeout } = params;
				if (timeout !== undefined && !(timeout > 0)) throw new Error("Invalid timeout: must be a positive number of seconds");
				let text = "";
				// Pi's own tool decides what runs, where and with which environment.
				const exec: BashOperations["exec"] = async (command, cwd, { env = process.env }) => {
					// Before it starts, so that what it writes counts too; a slow look is skipped.
					const tree = await within(
						HINT,
						core.call("workspace.changes", { cwd, job: true }).then(({ tree }) => tree ?? undefined, () => undefined),
					);
					signal?.throwIfAborted();
					if (ctx.sessionManager.getSessionId() !== session) throw new Error("Session changed; no job started.");
					const { run } = await core.call("job.start", {
						command,
						cwd,
						env,
						// Not the user's prefix, which would be the first line of each.
						name: params.command.trim().split("\n", 1)[0] ?? "",
						session,
						shell: getShellConfig(shellPath).shell,
						...(timeout ? { timeout_secs: Math.ceil(timeout) } : {}),
						...(record_workspace ? { record_workspace: true } : {}),
					});
					own.set(id, run.id);
					started(run, wake ?? false, tree, leaf);
					const then = wake ? "you go on then" : "only a failure starts a new turn";
					text = `Started in the background: ${run.id}. Do not poll; its end arrives as a message (${then}).`;
					return { exitCode: 0 };
				};
				await createBashToolDefinition(ctx.cwd, { ...options, operations: { exec } }).execute(id, params, signal, undefined, ctx);
				return { content: [{ type: "text", text }], details: undefined };
			},
		});
	};

	// Not in session_start: of two extensions that register a name the one loaded
	// first wins, so a sandbox that brings its own bash there would lose to us.
	// Pi tells nobody of one that comes later. Pi takes no prompt before this is
	// done; with a slow core the parameters come later.
	pi.on("resources_discover", (_event, ctx) => Promise.race([extend(ctx), new Promise<void>((resolve) => setTimeout(resolve, 1000).unref())]));

	pi.on("tool_call", (event) => {
		if (!ours || !event.parentToolCallId || !isToolCallEventType("bash", event)) return undefined;
		// It would get no exit code and no output where it expects both.
		const reason = "A script cannot start a background command; leave `background` out, or call bash directly";
		return (event.input as { background?: boolean }).background ? { block: true, reason } : undefined;
	});

	pi.on("tool_result", async (event, ctx) => {
		// A script that calls bash decides itself what the model sees.
		if (event.parentToolCallId) return undefined;
		const busy = overlap(event, ctx);
		const [short, hint] = builtin ? await Promise.all([within(PATIENCE, shorten(event, core)), within(HINT, ours ? checks(event, ctx, core) : undefined)]) : [];
		const notes = [hint, busy].filter((note) => note !== undefined);
		return notes.length ? { ...short, content: [...(short?.content ?? event.content), ...notes.map((text) => ({ type: "text" as const, text }))] } : short;
	});
}

/** Pi's shell settings, as its own `bash` takes them. */
function shell(pi: ExtensionAPI) {
	const { shellPath: path, shellCommandPrefix: commandPrefix } = pi.getSettings();
	const shellPath = path?.replace(/^~(?=\/|$)/, homedir());
	return { shellPath, options: { ...(shellPath ? { shellPath } : {}), ...(commandPrefix ? { commandPrefix } : {}) } };
}

/** Starts the check `line` in the background for OMS itself, its files recorded, in the OMS sandbox where it can be made unless `[goal] check_sandbox = false`, else as `bash` would: nobody is told of its end. */
export async function command(pi: ExtensionAPI, core: Core, ctx: ExtensionContext, line: string, timeout?: number): Promise<Run> {
	const sandbox = await core.sandbox();
	const { shellPath, options } = shell(pi);
	let started: Run | undefined;
	const exec: BashOperations["exec"] = async (text, cwd, { env = process.env }) => {
		const session = ctx.sessionManager.getSessionId();
		({ run: started } = await core.call("job.start", {
			command: text,
			cwd,
			env,
			name: line,
			session,
			shell: getShellConfig(shellPath).shell,
			sandbox,
			// A check: its files are recorded, so a failure's cause can be told.
			record_workspace: true,
			...(timeout ? { timeout_secs: timeout } : {}),
		}));
		return { exitCode: 0 };
	};
	const bash = createBashToolDefinition(ctx.cwd, { ...options, operations: { exec } });
	// It reads only the directory, model and session of the context, which every context has.
	await bash.execute("oms", { command: line }, undefined, undefined, ctx as Parameters<typeof bash.execute>[4]);
	if (!started) throw new Error(`${line} did not start`);
	return started;
}

/** Nothing when it fails or takes too long: without the core the output stays as it is. */
export async function within<T>(ms: number, work: Promise<T> | undefined): Promise<T | undefined> {
	let timer: NodeJS.Timeout | undefined;
	const patience = new Promise<undefined>((resolve) => {
		timer = setTimeout(resolve, ms, undefined);
	});
	try {
		return await Promise.race([work, patience]);
	} catch {
		return undefined;
	} finally {
		clearTimeout(timer);
	}
}

/** After a push the model learns how to hear of the checks; nobody pays for that line before. */
async function checks(event: ToolResultEvent, ctx: ExtensionContext, core: Core): Promise<string | undefined> {
	if (!isBashToolResult(event) || event.isError || event.input.background) return undefined;
	const command = String(event.input.command);
	const [part] = event.content;
	const said = part?.type === "text" ? part.text : "";
	if (!PUSHES.test(command) || !ARRIVED.test(said) || /--dry-run|oms-v2 ci/.test(command)) return undefined;
	const { reading } = await core.call("github.status", { cwd: ctx.cwd });
	// It may have gone somewhere else than this repository.
	const { repo, pull } = reading?.value ?? {};
	if (![repo, pull?.repo].some((name) => name && said.toLowerCase().includes(name.toLowerCase()))) return undefined;
	return "[GitHub's checks: run `oms-v2 ci` with background: true to be told if they fail, with --reviews also of new review remarks; `oms-v2 ci --now` says at once how it stands, with every open thread. Do not poll gh.]";
}

async function shorten(event: ToolResultEvent, core: Core): Promise<ToolResultEventResult | undefined> {
	if (!isBashToolResult(event) || event.input.background || READS.test(String(event.input.command))) return undefined;
	const [part] = event.content;
	if (event.content.length !== 1 || part?.type !== "text" || Buffer.byteLength(part.text) < LONG) return undefined;
	if (!(await core.bash())) return undefined;
	// Where Pi cut the output it saved the whole, and an early error may be only there.
	const { whole, end, saved } = (await original(part.text, event.details)) ?? { whole: part.text, end: "", saved: undefined };
	const { text, dropped } = await core.call("output.digest", { text: whole });
	const size = Buffer.byteLength(text);
	if (!dropped || size > DEFAULT_MAX_BYTES || size >= Buffer.byteLength(part.text)) return undefined;
	const fullOutputPath = saved ?? keep(whole);
	const what = saved || !event.details?.fullOutputPath ? "Full output" : "This part";
	const note = `[${dropped} routine lines are left out. ${what} with the same line numbers: ${fullOutputPath}]`;
	return {
		content: [{ type: "text", text: `${text.trimEnd()}${end}\n\n${note}` }],
		...(saved || !event.details ? { details: { fullOutputPath } } : {}),
		// Pi drops this with the old text otherwise.
		...(event.structuredContent === undefined ? {} : { structuredContent: event.structuredContent }),
	};
}

/**
 * The saved output behind a text that Pi cut, or nothing if the text is not just
 * as Pi made it: what another extension took out of it would come back.
 */
async function original(text: string, details: BashToolDetails | undefined) {
	const { fullOutputPath: saved, truncation } = details ?? {};
	if (!saved || !truncation?.truncated || !text.startsWith(`${truncation.content}\n\n[Showing `)) return undefined;
	const footer = `Full output: ${saved}]`;
	const close = text.indexOf(footer, truncation.content.length);
	if (close < 0 || (await stat(saved)).size > MAX_SAVED) return undefined;
	const whole = await readFile(saved, "utf8");
	const same = [truncation.content, `${truncation.content}\n`].some((shown) => whole.endsWith(shown));
	return same ? { whole, end: text.slice(close + footer.length), saved } : undefined;
}
