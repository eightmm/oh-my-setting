// Shared by the pilot's tool guard and the independent grader. The guard
// must not import the hidden checks or read the contents of an active tree.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { type BigIntStats, lstatSync, opendirSync, readFileSync } from "node:fs";
import { join } from "node:path";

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

export function testTree(repo?: string) {
	if (!repo) return null;
	try {
		const stamps: string[] = [];
		walk(repo, (name, s) => stamps.push(JSON.stringify([name, `${s.dev}:${s.ino}:${s.ctimeNs}:${s.size}:${s.mode}`])));
		return createHash("sha256").update(JSON.stringify(stamps.sort())).digest("hex");
	} catch { return null; }
}
