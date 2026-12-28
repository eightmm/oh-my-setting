// Shared by the pilot's tool guard and the independent grader. The guard
// must not import the hidden checks or read the contents of an active tree.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { type BigIntStats, lstatSync, opendirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";

// The grader can compare a saved job with the exact guarded command, not
// a display name, a shell fragment or text printed by a different command.
export function pilotCommand(cwd: string, node: string, command: string) {
	const quote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
	// A tool-cache install need not have a mount point in read-only /usr.
	const system = lstatSync("/usr/bin/node", { throwIfNoEntry: false })?.isFile();
	const args = ["bwrap", "--die-with-parent", "--unshare-all", "--clearenv", "--setenv", "PATH", system ? "/usr/bin:/bin" : "/runtime:/usr/bin:/bin",
		"--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
		"--symlink", "usr/lib64", "/lib64", "--ro-bind", node, system ? "/usr/bin/node" : "/runtime/node",
		"--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--bind", cwd, "/work",
		"--ro-bind", resolve(cwd, ".git"), "/work/.git",
		// Pi reports the host cwd. Alias it inside the private tmpfs only,
		// pointing at the same mount (including its read-only .git).
		...(cwd.startsWith("/tmp/") && resolve(cwd) === cwd ? ["--symlink", "/work", cwd] : []),
		"--chdir", "/work",
		"bash", "-c", command];
	return `exec ${args.map(quote).join(" ")}`;
}

function walk(dir: string, visit: (name: string, stat: BigIntStats) => void) {
	let entries = 200, bytes = 4 << 20;
	function scan(prefix: string) {
		const stream = opendirSync(join(dir, prefix));
		try {
			for (let entry; (entry = stream.readSync());) {
				if (!prefix && entry.name === ".git") continue;
				const name = prefix + entry.name;
				assert.ok(--entries >= 0 && name.length <= 1024, "oversized project");
				const stat = lstatSync(join(dir, name), { bigint: true });
				assert.ok(stat.isDirectory() || (stat.isFile() && (bytes -= Number(stat.size)) >= 0), "unsafe or oversized output");
				visit(name, stat);
				if (stat.isDirectory()) scan(name + "/");
			}
		} finally { stream.closeSync(); }
	}
	scan("");
}

export function snapshot(dir: string) {
	const files: [string, string][] = [];
	walk(dir, (name, stat) => {
		if (stat.isFile()) files.push([name, readFileSync(join(dir, name), "utf8")]);
	});
	return Object.fromEntries(files);
}

export const rootSuite = (command: string) => /^node[ \t]+--test$/.test(command.trim());

export const fileStamp = (s: BigIntStats) => `${s.dev}:${s.ino}:${s.ctimeNs}:${s.size}:${s.mode}`;

export function testTree(repo?: string) {
	if (!repo) return null;
	try {
		const stamps: string[] = [];
		walk(repo, (name, s) => stamps.push(JSON.stringify([name, fileStamp(s)])));
		return createHash("sha256").update(JSON.stringify(stamps.sort())).digest("hex");
	} catch { return null; }
}
