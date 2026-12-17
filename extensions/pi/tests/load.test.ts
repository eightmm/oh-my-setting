import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

/** The pinned Pi by default; set PI_TEST_BIN to try another version. */
const pi = process.env.PI_TEST_BIN ?? join(import.meta.dirname, "../node_modules/.bin/pi");

test("the real Pi loads the extension, runs its command and needs no core to start", async () => {
	const home = mkdtempSync(join(tmpdir(), "oms-v2-load-"));
	const entry = join(import.meta.dirname, "../src/index.ts");
	const child = spawn(pi, ["--mode", "rpc", "--no-session", "--offline", "--no-extensions", "-e", entry], {
		cwd: home,
		env: { PATH: process.env.PATH, HOME: home, OMS_V2_BIN: join(home, "missing") },
	});
	let out = "";
	let err = "";
	child.stdout.on("data", (chunk) => {
		out += chunk;
	});
	child.stderr.on("data", (chunk) => {
		err += chunk;
	});
	const until = async (what: RegExp) => {
		for (let i = 0; i < 1000 && !what.test(out); i++) await new Promise((r) => setTimeout(r, 20));
		assert.match(out, what, err);
	};
	try {
		child.stdin.write('{"id":"1","type":"get_commands"}\n');
		await until(/"name":"oms"/);
		assert.doesNotMatch(err, /Failed to load extension/i);
		child.stdin.write('{"id":"2","type":"prompt","message":"/oms agents"}\n');
		await until(/OMS core not found/);
		child.stdin.write('{"id":"3","type":"get_state"}\n');
		await until(/"id":"3"[^\n]*"success":true/);
		assert.equal(existsSync(join(home, ".local/state/oms-v2")), false);
	} finally {
		const gone = new Promise((r) => child.once("close", r));
		child.kill();
		await gone;
		rmSync(home, { recursive: true, force: true });
	}
});
