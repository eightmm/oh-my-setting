// Shell commands in the background, as one more parameter of Pi's own `bash`.
// Whatever watches or blocks the call of `bash` therefore sees these commands
// too, but not their output.
import { ticket } from "./notify.ts";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { resolve } from "node:path";
import {
	type BashOperations,
	createBashToolDefinition,
	type ExtensionAPI,
	type ExtensionContext,
	getShellConfig,
	isBashToolResult,
	isToolCallEventType,
	type ToolResultEvent,
} from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Core } from "./core.ts";
import { flat, middle } from "./format.ts";
import type { CheckTurn, Run } from "./protocol.ts";
import { real, within as below } from "./worker.ts";

/** Commands after which GitHub has something new. */
const PUSHES = /\bgit(\s+-[cC]\s+\S+|\s+-\S+)*\s+push\b|\bgh\s+pr\s+(create|ready)\b/;
export const PUBLISHES = new RegExp(`${PUSHES.source}|\\bgh\\s+(pr|run|workflow)\\s`);
/** What Git and `gh` print once commits are where checks run: a ref that moved or is new, or the request's address. */
const ARRIVED = /^ (  [0-9a-f]+\.\.|\+ [0-9a-f]+\.\.\.|\* \[new branch\]).* -> |\/pull\/\d+$|#\d+ is marked as "ready/m;
/** Where a program of this computer finds an NVIDIA card; the second is WSL's. */
const NVIDIA = ["/dev/nvidiactl", "/dev/dxg"];
const RESERVE = "Run GPU programs as `oms reserve --require vram_mb=N -- COMMAND` (gpus=1 instead: all that is left of a card), so that no other session gets that memory.";
/** What a line of help may cost. */
const HINT = 2_000;

/**
 * Without a core Pi's `bash` stays as it is. `started` hears of each new job and the
 * files of its directory just before it began; `running` lists the jobs that still run.
 */
export function jobs(
	pi: ExtensionAPI,
	core: Core | undefined,
	started: (run: Run, tree: string | undefined, leaf: string | null) => void,
	running: () => Run[] = () => [],
	root: () => string | undefined = () => undefined,
): void {
	if (!core) return;

	let ours = false;
	/** Jobs whose tree the model was told it changes; once each. */
	const told = new Set<string>();

	/** A test that runs while its files change tests neither version; the model did not notice that on its own. */
	function overlap(event: ToolResultEvent, ctx: ExtensionContext): string | undefined {
		if (event.isError) return undefined;
		const { path } = event.input as { path?: unknown };
		if ((event.toolName !== "edit" && event.toolName !== "write") || typeof path !== "string") return undefined;
		const where = real(resolve(ctx.cwd, path.replace(/^@/, "").replace(/^~(?=\/)/, homedir())));
		const hit = running().filter((job) => !told.has(job.id) && below(where, job.cwd));
		for (const job of hit) told.add(job.id);
		const what = (job: Run) => middle(flat(job.name ?? job.task), 60);
		return hit.map((job) => `[job ${job.id} (${what(job)}) is still running in this tree; its result may not reflect these edits]`).join("\n") || undefined;
	}
	const ask = () => pi.getAllTools().find((tool) => tool.name === "bash")?.sourceInfo.source === "builtin" && pi.getActiveTools().includes("bash");

	const extend = (ctx: ExtensionContext): void => {
		if (!ask()) return; // Another extension may have taken bash meanwhile.
		const { shellPath, options } = shell(pi);
		// Without renderers of its own the tool keeps Pi's.
		const { renderCall: _call, renderResult: _result, ...bash } = createBashToolDefinition(ctx.cwd, options);
		ours = true;
		pi.registerTool({
			...bash,
			promptGuidelines: [
				...(bash.promptGuidelines ?? []),
				"bash background: true is for long builds or tests. Continue or yield; notified on exit, never poll or sleep. Jobs end with Pi; detach what must outlast Pi.",
				"Stay in this checkout; no copies or home/tmp outputs. Link [name](artifacts/file.ext).",
				...(NVIDIA.some((path) => existsSync(path)) ? [RESERVE] : []),
			],
			parameters: Type.Object({
				...bash.parameters.properties,
				background: Type.Optional(Type.Boolean({ description: "Return at once" })),
			}),
			async execute(id, { background, ...params }, signal, onUpdate, ctx) {
				if (!background) return bash.execute(id, params, signal, onUpdate, ctx);
				signal?.throwIfAborted();
				const session = ctx.sessionManager.getSessionId();
				const leaf = ctx.sessionManager.getLeafId?.() ?? null;
				const { timeout } = params;
				if (timeout !== undefined && !(timeout > 0)) throw new Error("Invalid timeout: must be a positive number of seconds");
				let text = "";
				// Pi's own tool decides what runs, where and with which environment.
				const exec: BashOperations["exec"] = async (command, cwd, { env = process.env }) => {
					// Before it starts, so that what it writes counts too; a slow look is skipped.
					const look = await within(HINT, core.call("workspace.changes", { cwd, job: true }).catch(() => undefined));
					signal?.throwIfAborted();
					if (ctx.sessionManager.getSessionId() !== session) throw new Error("Session changed; no job started.");
					const { run } = await core.call("job.start", {
						request_root: root(),
						...await ticket(core, ctx, id, leaf, true),
						command,
						cwd,
						env,
						// Not the user's prefix, which each would begin with. The core makes a short name of it.
						name: params.command.trim(),
						session,
						shell: getShellConfig(shellPath).shell,
						...(timeout ? { timeout_secs: Math.ceil(timeout) } : {}),
						// What a test's result is worth depends on the files it saw. Where that look was slow, the command does not wait for another.
						record_workspace: look !== undefined,
					});
					started(run, look?.tree ?? undefined, leaf);
					text = `Started in the background: ${run.id}. Its end will be reported; oms_agents cancel stops it.`;
					return { exitCode: 0 };
				};
				await createBashToolDefinition(ctx.cwd, { ...options, operations: { exec } }).execute(id, params, signal, undefined, ctx);
				return { content: [{ type: "text", text }], details: undefined };
			},
		});
	};

	// Not in session_start: of two extensions that register a name the one loaded
	// first wins, so a sandbox that brings its own bash there would lose to us.
	// Once Pi has begun a prompt its guidelines are fixed. If discovery timed
	// out, add the parameter and its rules together at the next idle boundary.
	let generation = 0, pending = false;
	pi.on("resources_discover", async (_event, ctx) => {
		const current = ++generation;
		pending = false;
		// In these modes Pi exits after its answer, and so would the command.
		if (!ask() || ctx.mode === "print" || ctx.mode === "json") return;
		const ready = core.bash().then(enabled => {
			if (!enabled || generation !== current) return;
			if (ctx.isIdle()) extend(ctx);
			else pending = true;
		});
		await Promise.race([ready, new Promise<void>((resolve) => setTimeout(resolve, 1000).unref())]);
	});
	pi.on("agent_settled", (_event, ctx) => {
		if (!pending) return;
		pending = false;
		extend(ctx);
	});
	pi.on("session_shutdown", () => { generation++; pending = false; });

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
		const hint = ours ? await within(HINT, checks(event, ctx, core)) : undefined;
		const notes = [hint, busy].filter((note) => note !== undefined);
		return notes.length ? { content: [...event.content, ...notes.map((text) => ({ type: "text" as const, text }))] } : undefined;
	});
}

/** Pi's shell settings, as its own `bash` takes them. */
function shell(pi: ExtensionAPI) {
	const { shellPath: path, shellCommandPrefix: commandPrefix } = pi.getSettings();
	const shellPath = path?.replace(/^~(?=\/|$)/, homedir());
	return { shellPath, options: { ...(shellPath ? { shellPath } : {}), ...(commandPrefix ? { commandPrefix } : {}) } };
}

/** Starts the check `line` in the background for OMS itself, its files recorded, in the OMS sandbox where it can be made unless `[goal] check_sandbox = false`, else as `bash` would: nobody is told of its end. */
export async function command(pi: ExtensionAPI, core: Core, ctx: ExtensionContext, line: string, expected: CheckTurn, timeout: number, request_root?: string): Promise<Run> {
	const sandbox = await core.sandbox();
	const { shellPath, options } = shell(pi);
	let started: Run | undefined;
	const exec: BashOperations["exec"] = async (text, cwd, { env = process.env }) => {
		const session = ctx.sessionManager.getSessionId();
		({ run: started } = await core.call("job.start", {
			request_root,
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

/** Nothing when it fails or takes too long. */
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
	if (!PUSHES.test(command) || !ARRIVED.test(said) || /--dry-run|\boms ci\b/.test(command)) return undefined;
	const { reading } = await core.call("github.status", { cwd: ctx.cwd });
	// It may have gone somewhere else than this repository.
	const { repo, pull } = reading?.value ?? {};
	if (![repo, pull?.repo].some((name) => name && said.toLowerCase().includes(name.toLowerCase()))) return undefined;
	return "[GitHub's checks: run `oms ci` with background: true to be told if they fail, with --reviews also of new review remarks; `oms ci --now` says at once how it stands, including open threads. Use --pr N --follow for successive heads, adding --reviewer for revisions only. Do not poll gh.]";
}
