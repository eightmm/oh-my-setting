// Loaded with -e only by OMS for a Pi worker that may write, never by the Pi you
// use. Pi has no sandbox of its own; the core names the copy, the boundary and
// the credential folders, and this keeps the tools in them. The writing tools'
// names are not Pi's own, so a Pi that failed to load this file has none.
import { spawn } from "node:child_process";
import { constants, realpathSync } from "node:fs";
import { access, readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { basename, dirname, join, resolve, sep } from "node:path";
import {
	createBashToolDefinition,
	createEditToolDefinition,
	createFindToolDefinition,
	createGrepToolDefinition,
	createLsToolDefinition,
	createReadToolDefinition,
	createWriteToolDefinition,
	type ExtensionAPI,
	type ToolDefinition,
} from "@earendil-works/pi-coding-agent";

/** Where `path` really is: symbolic links resolved, for a new file through its nearest existing parent. */
export function real(path: string): string {
	const whole = resolve(path);
	try {
		return realpathSync(whole);
	} catch {
		const parent = dirname(whole);
		return parent === whole ? whole : join(real(parent), basename(whole));
	}
}

const within = (path: string, dir: string) => path === dir || path.startsWith(dir + sep);

/** Whether a write to `path` stays in the copy and out of its link to the repository. */
export function inside(copy: string, path: string): boolean {
	let root: string;
	try {
		root = realpathSync(copy);
	} catch {
		return false;
	}
	const at = real(path);
	return within(at, root) && !within(at, join(root, ".git"));
}

/** Runs `argv` inside the boundary with `input` on its stdin, failing with its error output. */
export function sandboxed(wrap: string[], argv: string[], input = ""): Promise<void> {
	return new Promise((done, fail) => {
		const [program = "", ...args] = wrap;
		const child = spawn(program, [...args, ...argv], { stdio: ["pipe", "ignore", "pipe"] });
		let err = "";
		child.stderr.on("data", (chunk) => (err += chunk));
		child.once("error", fail);
		child.once("close", (code) => (code === 0 ? done() : fail(new Error(err.trim() || `exited with ${code}`))));
		child.stdin.on("error", () => {});
		child.stdin.end(input);
	});
}

const quote = (word: string) => `'${word.replaceAll("'", "'\\''")}'`;
const strings = (text: string | undefined): string[] | undefined => {
	try {
		const value = JSON.parse(text ?? "");
		if (Array.isArray(value) && value.every((v) => typeof v === "string")) return value;
	} catch {}
};

export default function worker(pi: ExtensionAPI): void {
	const copy = process.env.OMS_V2_COPY;
	const wrap = strings(process.env.OMS_V2_SANDBOX);
	const hidden = strings(process.env.OMS_V2_HIDDEN);
	// Without all three, nothing may write.
	if (!copy || !wrap?.length || !hidden) return;
	const cwd = process.cwd();
	const checked = (path: string): string => {
		if (!inside(copy, path)) throw new Error(`${path} is outside your copy or in its .git; change files only under ${copy}`);
		return real(path);
	};
	// The check gives the reason; the write itself happens in the boundary, so
	// a link swapped in since then reaches only a read-only view.
	const put = async (path: string, content: string) => sandboxed(wrap, ["/bin/sh", "-c", 'cat >"$1"', "sh", checked(path)], content);
	const edit = createEditToolDefinition(cwd, {
		operations: { readFile: (path) => readFile(checked(path)), access: (path) => access(path, constants.R_OK | constants.W_OK), writeFile: put },
	});
	const write = createWriteToolDefinition(cwd, {
		operations: { writeFile: put, mkdir: (dir) => sandboxed(wrap, ["mkdir", "-p", "--", checked(dir)]) },
	});
	const prefix = wrap.map(quote).join(" ");
	const shell = createBashToolDefinition(cwd, {
		spawnHook: (spawn) => ({ ...spawn, command: `exec ${prefix} bash -c ${quote(spawn.command)}` }),
	});
	// The reading tools run in Pi itself: they refuse the credential folders the
	// boundary hides from commands, and a search that would walk into one.
	const secret = hidden.map(real);
	const guarded = <T extends ToolDefinition<any, any>>(tool: T, walks: boolean): T => ({
		...tool,
		execute: async (id, params, signal, update, ctx) => {
			const asked = (params as { path?: string }).path || ".";
			const at = real(resolve(ctx?.cwd || cwd, asked.replace(/^@/, "").replace(/^~(?=\/|$)/, homedir())));
			const dir = secret.find((dir) => within(at, dir) || (walks && within(dir, at)));
			if (dir) throw new Error(`${asked} reaches ${dir}, which holds credentials workers may not read${walks ? "; search a narrower path" : ""}`);
			return tool.execute(id, params, signal, update, ctx);
		},
	});
	for (const [tool, walks] of [
		[createReadToolDefinition(cwd), false],
		[createLsToolDefinition(cwd), false],
		[createGrepToolDefinition(cwd), true],
		[createFindToolDefinition(cwd), true],
	] as const) {
		pi.registerTool(guarded(tool as ToolDefinition<any, any>, walks));
	}
	const named = (lines: string[] | undefined, from: string, to: string) => lines?.map((line) => line.replace(`Use ${from} `, `Use ${to} `));
	pi.registerTool({ ...edit, name: "edit_file", label: "edit_file", promptGuidelines: named(edit.promptGuidelines, "edit", "edit_file") });
	pi.registerTool({ ...write, name: "write_file", label: "write_file", promptGuidelines: named(write.promptGuidelines, "write", "write_file") });
	pi.registerTool({
		...shell,
		name: "shell",
		label: "shell",
		promptSnippet: "Execute bash commands in your copy",
		promptGuidelines: ["Commands have no network; only your copy and a private /tmp are writable."],
	});
}
