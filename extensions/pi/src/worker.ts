// Loaded with -e only by OMS for a Pi worker that may write, never by the Pi you
// use. Pi has no sandbox of its own; the core names the copy and the boundary
// for commands, and this keeps the tools in them. Their names are not Pi's own,
// so a Pi that failed to load this file has no tool that writes.
import { constants } from "node:fs";
import { access, mkdir, readFile, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { basename, dirname, join, resolve, sep } from "node:path";
import { createBashToolDefinition, createEditToolDefinition, createWriteToolDefinition, type ExtensionAPI } from "@earendil-works/pi-coding-agent";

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

/** Whether a write to `path` stays in the copy and out of its link to the repository. */
export function inside(copy: string, path: string): boolean {
	let root: string;
	try {
		root = realpathSync(copy);
	} catch {
		return false;
	}
	const at = real(path);
	const under = (dir: string) => at === dir || at.startsWith(dir + sep);
	return under(root) && !under(join(root, ".git"));
}

const quote = (word: string) => `'${word.replaceAll("'", "'\\''")}'`;
/** The last part must not be a link: one made since the check could point anywhere. */
const FLAGS = constants.O_WRONLY | constants.O_CREAT | constants.O_TRUNC | constants.O_NOFOLLOW;

export default function worker(pi: ExtensionAPI): void {
	const copy = process.env.OMS_V2_COPY;
	let wrap: unknown;
	try {
		wrap = JSON.parse(process.env.OMS_V2_SANDBOX ?? "");
	} catch {}
	// Without both, nothing may write.
	if (!copy || !Array.isArray(wrap) || !wrap.length || !wrap.every((w) => typeof w === "string")) return;
	const cwd = process.cwd();
	const checked = (path: string): string => {
		if (!inside(copy, path)) throw new Error(`${path} is outside your copy or in its .git; change files only under ${copy}`);
		return real(path);
	};
	const put = async (path: string, content: string) => writeFile(checked(path), content, { flag: FLAGS });
	const edit = createEditToolDefinition(cwd, {
		operations: { readFile: (path) => readFile(path), access: (path) => access(path, constants.R_OK | constants.W_OK), writeFile: put },
	});
	const write = createWriteToolDefinition(cwd, {
		operations: { writeFile: put, mkdir: async (dir) => void (await mkdir(checked(dir), { recursive: true })) },
	});
	const prefix = (wrap as string[]).map(quote).join(" ");
	const shell = createBashToolDefinition(cwd, {
		spawnHook: (spawn) => ({ ...spawn, command: `exec ${prefix} bash -c ${quote(spawn.command)}` }),
	});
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
