// Shell commands in the background, as one more parameter of Pi's own `bash`.
// Whatever watches or blocks the call of `bash` therefore sees these commands
// too, but not their output. Long output of any bash call is shortened by the
// core before it enters the context.
import { constants, mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync, type Stats, writeFileSync } from "node:fs";
import { lstat, open } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";
import {
	type BashOperations,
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
import { flat, middle } from "./format.ts";
import type { CheckTurn, Run } from "./protocol.ts";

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
		const what = (job: Run) => middle(flat(job.name ?? job.task), 60);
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
						// Not the user's prefix, which each would begin with. The core makes a short name of it.
						name: params.command.trim(),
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
export async function command(pi: ExtensionAPI, core: Core, ctx: ExtensionContext, line: string, expected: CheckTurn, timeout: number): Promise<Run> {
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
			goal_check: expected,
			record_workspace: true,
			timeout_secs: timeout,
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
	if (!PUSHES.test(command) || !ARRIVED.test(said) || /--dry-run|\boms(-v2)? ci\b/.test(command)) return undefined;
	const { reading } = await core.call("github.status", { cwd: ctx.cwd });
	// It may have gone somewhere else than this repository.
	const { repo, pull } = reading?.value ?? {};
	if (![repo, pull?.repo].some((name) => name && said.toLowerCase().includes(name.toLowerCase()))) return undefined;
	return "[GitHub's checks: run `oms ci` with background: true to be told if they fail, with --reviews also of new review remarks; `oms ci --now` says at once how it stands, with every open thread. Do not poll gh.]";
}

async function shorten(event: ToolResultEvent, core: Core): Promise<ToolResultEventResult | undefined> {
	if (!isBashToolResult(event) || event.input.background || READS.test(String(event.input.command))) return undefined;
	const [part] = event.content;
	if (event.content.length !== 1 || part?.type !== "text" || Buffer.byteLength(part.text) < LONG) return undefined;
	if (!(await core.bash())) return undefined;
	// Where Pi cut the output it saved the whole, and an early error may be only there.
	const { whole, end, all, saved, doubt } = await original(part.text, event);
	const { text, dropped } = await core.call("output.digest", { text: whole });
	const size = Buffer.byteLength(text);
	if (!dropped || size > DEFAULT_MAX_BYTES || size >= Buffer.byteLength(part.text)) return undefined;
	// Pi's file stays the only copy, unless it went or changed since it was read.
	const there = saved && (await lstat(saved.path).then(state, () => undefined)) === saved.state;
	const fullOutputPath = there ? saved.path : keep(whole);
	// Pi gives details only of an output it cut, also when it could not save it.
	const full = all || !event.details;
	const note = `[${dropped} routine lines are left out.${doubt ? " Pi's full output file may be gone or changed." : ""} ${full ? "Full output" : "This part"} with the same line numbers: ${fullOutputPath}]`;
	return {
		content: [{ type: "text", text: `${text.trimEnd()}${end}\n\n${note}` }],
		...(full ? { details: { fullOutputPath } } : {}),
		// Pi drops this with the old text otherwise.
		...(event.structuredContent === undefined ? {} : { structuredContent: event.structuredContent }),
	};
}

/** Another file at the same path has another state, and so has a file that was written to. */
const state = ({ dev, ino, size, ctimeMs }: Stats): string => [dev, ino, size, ctimeMs].join();

/** A plain file of at most MAX_SAVED bytes, if it stays as it is while it is read. */
async function steady(path: string): Promise<{ path: string; text: string; state: string } | undefined> {
	// A link is not followed, and a pipe not waited for.
	const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
	try {
		const before = await file.stat();
		if (!before.isFile() || before.nlink !== 1 || before.uid !== process.getuid?.() || before.size > MAX_SAVED) return undefined;
		const bytes = Buffer.alloc(before.size);
		const { bytesRead } = await file.read(bytes);
		if (bytesRead !== before.size || state(await file.stat()) !== state(before)) return undefined;
		return { path, text: new TextDecoder().decode(bytes), state: state(before) };
	} finally {
		await file.close();
	}
}

/**
 * What to shorten: `all` of the output if `text` is just what Pi showed of it, else
 * `text`, as what another extension took out would come back. `saved` is Pi's file,
 * if it holds the same; with `doubt` it is gone, replaced or not of the size Pi counted.
 */
async function original(
	text: string,
	{ details, structuredContent }: Extract<ToolResultEvent, { toolName: "bash" }>,
): Promise<{ whole: string; end: string; all?: boolean; saved?: { path: string; state: string }; doubt?: boolean }> {
	const shown = { whole: text, end: "" };
	const { fullOutputPath: path = "", truncation } = details ?? {};
	if (!truncation?.truncated || !Number.isSafeInteger(truncation.totalBytes) || truncation.totalBytes < 0 || truncation.totalBytes > MAX_SAVED) return shown;
	if (!text.startsWith(`${truncation.content}\n\n[Showing `)) return shown;
	const footer = `Full output: ${path}]`;
	const close = text.indexOf(footer, truncation.content.length);
	if (close < 0) return shown;
	// Where and as Pi names its files; no other is opened.
	const named = path === join(tmpdir(), basename(path)) && /^pi-bash-[0-9a-f]{16}\.log$/.test(basename(path));
	const file = named ? await steady(path).catch(() => undefined) : undefined;
	const intact = file && Buffer.byteLength(file.text) === truncation.totalBytes;
	// Up to 1 MiB scripts get all of it from Pi's memory, as other extensions left it.
	const { output, truncated } = (structuredContent ?? {}) as { output?: unknown; truncated?: unknown };
	const whole = truncated === false ? output : intact ? file.text : undefined;
	const same = typeof whole === "string" && Buffer.byteLength(whole) <= MAX_SAVED &&
		[truncation.content, `${truncation.content}\n`].some((tail) => whole.endsWith(tail));
	if (!same) return { ...shown, doubt: named && !intact };
	return { whole, end: text.slice(close + footer.length), all: true, saved: file?.text === whole ? file : undefined };
}
