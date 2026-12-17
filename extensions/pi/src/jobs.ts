// Shell commands in the background, as one more parameter of Pi's own `bash`.
// Whatever watches or blocks `bash` therefore sees these commands too. Long
// output of any bash call is shortened by the core before it enters the context.
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import {
	createBashToolDefinition,
	DEFAULT_MAX_BYTES,
	type ExtensionAPI,
	getShellConfig,
	isBashToolResult,
	type ToolResultEvent,
	type ToolResultEventResult,
} from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Core } from "./core.ts";
import type { Run } from "./protocol.ts";

/** Shorter output is not worth a second look. */
const LONG = 8_000;
/** Well below what the core takes in one message. */
const MAX_REQUEST = 3_500_000;
const PATIENCE = 5_000;
/** Files with the original output; the oldest ones go first. */
const MAX_FILES = 50;

/** How an end is told: `quiet` starts a turn only when the run did not succeed. */
export type Told = "result" | "quiet" | "advice";

/** One command that only reads files. The model asked for their text, not for a report on it. */
const READS = /^\s*(cat|head|tail|sed\s+-n)\s[^|&;<>$`\n]*$/;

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

/**
 * `fresh` throws if the core is too old for new work; `started` hears of each
 * new job and whether its success should go on by itself.
 */
export function jobs(pi: ExtensionAPI, core: Core, fresh: () => void, started: (run: Run, wake: boolean) => void): void {
	let ours = false;

	// Not in session_start: of two extensions that register a name the one loaded
	// first wins, so a sandbox that brings its own bash there would lose to us.
	pi.on("resources_discover", (_event, ctx) => {
		const current = pi.getAllTools().find((tool) => tool.name === "bash");
		if (current?.sourceInfo.source !== "builtin" || !pi.getActiveTools().includes("bash")) return;
		const { shellPath: path, shellCommandPrefix: commandPrefix } = pi.getSettings();
		const shellPath = path?.replace(/^~(?=\/|$)/, homedir());
		// Without renderers of its own the tool keeps Pi's.
		const { renderCall: _call, renderResult: _result, ...bash } = createBashToolDefinition(ctx.cwd, {
			...(shellPath ? { shellPath } : {}),
			...(commandPrefix ? { commandPrefix } : {}),
		});
		ours = true;
		pi.registerTool({
			...bash,
			promptGuidelines: [
				...(bash.promptGuidelines ?? []),
				"Use bash with background: true for long builds, tests or training while other useful work remains; keep short commands in the foreground.",
				"Do not poll or sleep for a background command: its end arrives as a message. With nothing else to do, end your turn.",
			],
			parameters: Type.Object({
				...bash.parameters.properties,
				background: Type.Optional(Type.Boolean({ description: "Return at once; a message reports the end and lets you continue if it failed" })),
				wake: Type.Optional(Type.Boolean({ description: "With background: let you continue also when it succeeds, for work that depends on it" })),
			}),
			async execute(id, { background, wake, ...params }, signal, onUpdate, ctx) {
				if (!background || ctx.mode === "print" || ctx.mode === "json") {
					const result = await bash.execute(id, params, signal, onUpdate, ctx);
					if (background) result.content.push({ type: "text", text: "[Ran in the foreground: Pi exits after this answer.]" });
					return result;
				}
				signal?.throwIfAborted();
				const { command, timeout } = params;
				if (timeout !== undefined && !(timeout > 0)) throw new Error("Invalid timeout: must be a positive number of seconds");
				fresh();
				const { run } = await core.call("job.start", {
					command: commandPrefix ? `${commandPrefix}\n${command}` : command,
					// Not the user's prefix, which would be the first line of each.
					name: command.trim().split("\n", 1)[0] ?? "",
					cwd: ctx.cwd,
					session: ctx.sessionManager.getSessionId(),
					shell: getShellConfig(shellPath).shell,
					...(timeout ? { timeout_secs: Math.ceil(timeout) } : {}),
				});
				started(run, wake ?? false);
				const then = wake ? "you go on then" : "only a failure starts a new turn";
				const text = `Started in the background: ${run.id}. Do not poll; its end arrives as a message (${then}).`;
				return { content: [{ type: "text", text }], details: undefined };
			},
		});
	});

	pi.on("tool_result", async (event) => {
		// A script that calls bash decides itself what the model sees.
		if (!ours || event.parentToolCallId) return undefined;
		let timer: NodeJS.Timeout | undefined;
		const patience = new Promise<undefined>((resolve) => {
			timer = setTimeout(resolve, PATIENCE, undefined);
		});
		try {
			return await Promise.race([shorten(event, core), patience]);
		} catch {
			return undefined; // Without the core the output stays as it is.
		} finally {
			clearTimeout(timer);
		}
	});

	pi.on("session_shutdown", (event) => {
		if (event.reason !== "quit" || !shelf[OUTPUTS]) return;
		rmSync(shelf[OUTPUTS].dir, { recursive: true, force: true });
		delete shelf[OUTPUTS];
	});
}

async function shorten(event: ToolResultEvent, core: Core): Promise<ToolResultEventResult | undefined> {
	if (!isBashToolResult(event) || event.input.background || READS.test(String(event.input.command))) return undefined;
	const [part] = event.content;
	if (event.content.length !== 1 || part?.type !== "text" || Buffer.byteLength(part.text) < LONG) return undefined;
	// Where Pi cut the output it saved the whole, and an early error may be only there.
	const cut = part.text.lastIndexOf("\n\n[Showing ");
	const saved = event.details?.fullOutputPath;
	let [whole, end] = [part.text, ""];
	if (cut >= 0) {
		const close = saved ? part.text.indexOf(`${saved}]`, cut) : -1;
		if (!saved || close < 0) return undefined;
		whole = await readFile(saved, "utf8");
		end = part.text.slice(close + saved.length + 1);
	}
	if (JSON.stringify(whole).length > MAX_REQUEST) return undefined;
	const { text, dropped } = await core.call("output.digest", { text: whole });
	const size = Buffer.byteLength(text);
	if (!dropped || size > DEFAULT_MAX_BYTES || size >= Buffer.byteLength(part.text)) return undefined;
	const fullOutputPath = saved ?? keep(whole);
	const note = `[${dropped} routine lines are left out. Full output with the same line numbers: ${fullOutputPath}]`;
	return {
		content: [{ type: "text", text: `${text.trimEnd()}${end}\n\n${note}` }],
		details: { fullOutputPath },
		// Pi drops this with the old text otherwise.
		...(event.structuredContent === undefined ? {} : { structuredContent: event.structuredContent }),
	};
}
