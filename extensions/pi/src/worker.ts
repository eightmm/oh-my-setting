// Loaded with -e only by OMS for a Pi worker, never by the Pi you use. Pi has
// no sandbox of its own; the core names what the worker may read and, for a
// write run, its copy and the boundary of its commands, and this keeps the tools
// in them. Their names are not Pi's own, so a Pi that failed to load this file
// has no tool at all.
import { spawn } from "node:child_process";
import { constants, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { access, glob, readdir, readFile, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve, sep } from "node:path";
import {
	createBashToolDefinition,
	createEditToolDefinition,
	createFindToolDefinition,
	createGrepToolDefinition,
	createLsToolDefinition,
	createReadToolDefinition,
	createWriteToolDefinition,
	detectSupportedImageMimeTypeFromFile,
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

const within = (path: string, dir: string) => path === dir || path.startsWith(dir.endsWith(sep) ? dir : dir + sep);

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
		const child = spawn(program, [...args, ...argv], { stdio: ["pipe", "ignore", "pipe"], env: {} });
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
		if (Array.isArray(value) && value.length && value.every((v) => typeof v === "string" && v)) return value;
	} catch {}
};
/** Pi's tools under the names this file gives them. */
const NAMES: Record<string, string> = { read: "read_file", ls: "list_dir", grep: "grep_files", find: "find_files", edit: "edit_file", write: "write_file", bash: "shell" };

export default function worker(pi: ExtensionAPI): void {
	// Tells OMS's probe that this file loads, without a model.
	pi.registerCommand("oms-worker", { description: "OMS's worker tools are loaded", handler: async () => {} });
	const read = strings(process.env.OMS_V2_READ);
	// Without what it may read, the worker gets no tool.
	if (!read) return;
	const cwd = process.cwd();
	// Pi keeps the whole output of a long command in a file and names it.
	const scratch = mkdtempSync(join(tmpdir(), "oms-pi-"));
	process.env.TMPDIR = scratch;
	process.once("exit", () => rmSync(scratch, { recursive: true, force: true }));
	const roots = [...read, scratch].map(real);
	// Every path arrives as Pi itself resolved it; links are followed here once,
	// and the tools then use the real path. No command runs meanwhile: `shell`
	// runs alone, and what it starts ends with it.
	const seen = (path: string): string => {
		const at = real(path);
		if (!roots.some((root) => within(at, root))) throw new Error(`${path} is outside what this worker may read: ${read[0]}, the system and toolchains`);
		return at;
	};
	const exists = (path: string) => access(seen(path)).then(
		() => true,
		() => false,
	);
	const tools: ToolDefinition<any, any, any>[] = [
		createReadToolDefinition(cwd, {
			operations: {
				readFile: (path) => readFile(seen(path)),
				access: (path) => access(seen(path), constants.R_OK),
				detectImageMimeType: (path) => detectSupportedImageMimeTypeFromFile(seen(path)),
			},
		}),
		createLsToolDefinition(cwd, { operations: { exists, stat: (path) => stat(seen(path)), readdir: (path) => readdir(seen(path)) } }),
		createGrepToolDefinition(cwd, {
			operations: { isDirectory: async (path) => (await stat(seen(path))).isDirectory(), readFile: (path) => readFile(seen(path), "utf8") },
		}),
		createFindToolDefinition(cwd, {
			operations: {
				exists,
				glob: async (pattern, dir, { ignore, limit }) => {
					const found: string[] = [];
					// As with Pi's own search, a name without a folder matches at any depth.
					const anywhere = pattern.includes("/") ? pattern : `**/${pattern}`;
					for await (const path of glob(anywhere, { cwd: seen(dir), exclude: ignore })) {
						if (roots.some((root) => within(real(join(dir, path)), root))) found.push(path);
						if (found.length >= limit) break;
					}
					return found;
				},
			},
		}),
	];
	const copy = process.env.OMS_V2_COPY;
	const wrap = strings(process.env.OMS_V2_SANDBOX);
	if (copy && wrap) {
		const checked = (path: string): string => {
			if (!inside(copy, path)) throw new Error(`${path} is outside your copy or in its .git; change files only under ${copy}`);
			return real(path);
		};
		// The check gives the reason; the write itself happens in the boundary, so
		// a link swapped in since then reaches only a read-only view.
		const put = async (path: string, content: string) => sandboxed(wrap, ["/bin/sh", "-c", 'cat >"$1"', "sh", checked(path)], content);
		const prefix = wrap.map(quote).join(" ");
		tools.push(
			createEditToolDefinition(cwd, {
				operations: { readFile: (path) => readFile(checked(path)), access: (path) => access(checked(path), constants.R_OK | constants.W_OK), writeFile: put },
			}),
			createWriteToolDefinition(cwd, { operations: { writeFile: put, mkdir: (dir) => sandboxed(wrap, ["mkdir", "-p", "--", checked(dir)]) } }),
			{
				...createBashToolDefinition(cwd, { spawnHook: (spawn) => ({ ...spawn, command: `exec ${prefix} bash -c ${quote(spawn.command)}` }) }),
				promptSnippet: "Execute bash commands in your copy",
				promptGuidelines: ["Commands have no network and see only your copy, the system and toolchains; only your copy and a private /tmp are writable."],
				executionMode: "sequential",
			} as ToolDefinition<any, any, any>,
		);
	}
	const renamed = (line: string) => line.replace(/^Use (\w+) /, (all, name) => (NAMES[name] ? `Use ${NAMES[name]} ` : all));
	for (const tool of tools) {
		const name = NAMES[tool.name] ?? tool.name;
		pi.registerTool({ ...tool, name, label: name, promptGuidelines: tool.promptGuidelines?.map(renamed) });
	}
}
