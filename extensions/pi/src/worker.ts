// OMS loads this with -e for a Pi worker; the Pi you use takes only its path
// helpers. Pi has no sandbox of its own; the core names what the worker may read
// and, for a write run, its copy and the boundary of its commands, and this keeps
// the tools in them. Their names are not Pi's own, so a Pi that failed to load
// this file has no tool at all.
import { execFile, spawn } from "node:child_process";
import { constants, createReadStream, mkdtempSync, readdirSync, realpathSync, rmSync, statSync } from "node:fs";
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

export const within = (path: string, dir: string) => path === dir || path.startsWith(dir.endsWith(sep) ? dir : dir + sep);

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

/** Files under `from` that match `pattern`, as Pi's own search finds them: hidden
 * ones too, not what Git ignores, links not followed. */
async function files(rg: string | undefined, pattern: string, from: string, ignore: string[], limit: number, shown: (path: string) => boolean): Promise<string[]> {
	// Pi requests one extra visible result to distinguish a full page from
	// a truncated one. Don't resolve the rest of the tree once we have it.
	const found: string[] = [];
	const add = (path: string) => {
		if (shown(path)) found.push(path);
		return found.length >= limit;
	};
	// The core found ripgrep; a bare name could find a program in the copy.
	if (rg) {
		const args = ["--no-config", "--files", "--null", "--hidden", `--glob=${pattern}`, ...ignore.map((g) => `--glob=!${g}`)];
		const listed = await new Promise<string>((done, fail) =>
			// ripgrep exits 1 when nothing matches, and 2 when a folder could not be read.
			execFile(rg, args, { cwd: from, maxBuffer: 1 << 28 }, (error, stdout) => (typeof error?.code === "number" || !error ? done(stdout) : fail(error))),
		);
		for (const [path] of listed.matchAll(/[^\0]+/g)) if (add(path)) break;
	} else {
		// Node's glob skips hidden files and reads no .gitignore.
		for await (const path of glob(pattern.includes("/") ? pattern : `**/${pattern}`, { cwd: from, exclude: ignore })) {
			if (add(path)) break;
		}
	}
	return found;
}

const git = (path: string) => path.split(sep).includes(".git");

/** A search of a folder that leaves out Git's files, which ripgrep would read too. */
function unGit(grep: ToolDefinition<any, any, any>): ToolDefinition<any, any, any> {
	const search = grep.execute;
	return {
		...grep,
		execute: async (id, params: { glob?: string }, ...rest) => {
			const result = await search(id, params.glob ? params : { ...params, glob: "!.git" }, ...rest);
			// A search the caller gave a pattern of files to: its lines from Git's files go.
			for (const part of result.content) {
				if (part.type !== "text") continue;
				const lines = part.text.split("\n");
				part.text = lines.filter((line: string) => !git(/^(.*?)(?::\d+: |-\d+- )/.exec(line)?.[1]?.replaceAll("/", sep) ?? "")).join("\n").trim() || "No matches found";
			}
			return result;
		},
	};
}

const alive = (pid: number) => {
	try {
		return process.kill(pid, 0);
	} catch (error) {
		return (error as NodeJS.ErrnoException).code === "EPERM";
	}
};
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
	// A --no-session worker has no next session turn. Background refreshes
	// are not assistant receipts; normal requests still use the provider cache.
	pi.on("cache_warming_decision", () => ({ action: "stop" }));
	// Tells OMS's probe that this file loads, without a model.
	pi.registerCommand("oms-worker", { description: "OMS's worker tools are loaded", handler: async () => {} });
	const { OMS_READ, OMS_HIDE, OMS_COPY: copy, OMS_SANDBOX, OMS_RG } = process.env;
	const read = strings(OMS_READ);
	// Without what it may read, the worker gets no tool.
	if (!read) return;
	const cwd = process.cwd();
	// Pi keeps the whole output of a long command in a file and names it. A
	// worker that was killed left its folder; the next one removes it.
	for (const name of readdirSync(tmpdir())) {
		const pid = Number(/^oms-pi-(\d+)-/.exec(name)?.[1]);
		try {
			if (pid && !alive(pid)) rmSync(join(tmpdir(), name), { recursive: true, force: true });
		} catch {}
	}
	const scratch = mkdtempSync(join(tmpdir(), `oms-pi-${process.pid}-`));
	process.env.TMPDIR = scratch;
	process.once("exit", () => rmSync(scratch, { recursive: true, force: true }));
	const roots = [...read, scratch].map(real);
	const hide = (strings(OMS_HIDE) ?? []).map(real);
	// Every path arrives as Pi itself resolved it; links are followed here once,
	// and the tools then use the real path. No command runs meanwhile: `shell`
	// runs alone, and what it starts ends with it.
	// Git's own files can hold keys, such as a remote's address, and so can the
	// files the core hides. A pipe or a device would hold a tool forever.
	const seen = (path: string): string => {
		const at = real(path);
		let kind: ReturnType<typeof statSync> | undefined;
		try {
			kind = statSync(at);
		} catch {}
		const special = kind && !kind.isFile() && !kind.isDirectory();
		if (!roots.some((root) => within(at, root)) || git(at) || hide.includes(at) || special)
			throw new Error(`${path} is outside what this worker may read: ${read[0]} without Git's files, the system and toolchains`);
		return at;
	};
	const exists = (path: string) => access(seen(path)).then(
		() => true,
		() => false,
	);
	const readFileTool = createReadToolDefinition(cwd, {
		operations: {
			readFile: (path) => readFile(seen(path)),
			createReadStream: (path, options) => createReadStream(seen(path), options),
			access: (path) => access(seen(path), constants.R_OK),
			detectImageMimeType: (path) => detectSupportedImageMimeTypeFromFile(seen(path)),
		},
	});
	// Pi still handles explicit ranges, images, byte limits and the continuation offset.
	const page = 400;
	const readRange = readFileTool.execute;
	readFileTool.description = `Read text (${page} lines by default) or an image.`;
	readFileTool.promptGuidelines = [...(readFileTool.promptGuidelines ?? []),
		"Reuse current evidence. Read known paths directly; for large files grep_files then read_file with offset and limit."];
	readFileTool.execute = (id, params, ...rest) => readRange(id, { ...params, limit: params.limit ?? page }, ...rest);
	const tools: ToolDefinition<any, any, any>[] = [
		readFileTool,
		createLsToolDefinition(cwd, { operations: { exists, stat: (path) => stat(seen(path)), readdir: (path) => readdir(seen(path)) } }),
		unGit(
			createGrepToolDefinition(cwd, {
				operations: { isDirectory: async (path) => (await stat(seen(path))).isDirectory(), readFile: (path) => readFile(seen(path), "utf8") },
			}),
		),
		createFindToolDefinition(cwd, {
			operations: {
				exists,
				glob: async (pattern, dir, { ignore, limit }) => {
					const from = seen(dir);
					// A pattern can climb out with `..` or be absolute, and a match can be a link.
					const shown = (path: string) => {
						const at = real(resolve(from, path));
						return roots.some((root) => within(at, root)) && !git(at) && !hide.includes(at);
					};
					return files(OMS_RG, pattern, from, ignore, limit, shown);
				},
			},
		}),
	];
	const wrap = strings(OMS_SANDBOX);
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
