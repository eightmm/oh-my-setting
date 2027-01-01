// Offline: a synthetic `pi` on PATH speaks just enough RPC to reach the quiet
// stop, then writes its late output when it sees stdin EOF.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { tasks } from "./blind-cases.ts";
import { pilot } from "./paired.ts";

const fake = `#!${process.execPath}
const out = (event) => process.stdout.write(JSON.stringify(event) + "\\n");
const reply = (text, n) => out({ type: "message_end", message: { role: "assistant",
	stopReason: process.env.FAKE_LATE === "missing" ? undefined : "stop",
	content: [{ type: "text", text }], usage: { input: n, output: n, cacheRead: 0, cacheWrite: 0 } } });
let buffer = "";
process.stdin.setEncoding("utf8").on("data", (data) => {
	const lines = (buffer += data).split("\\n");
	buffer = lines.pop();
	for (const line of lines) {
		const { type } = JSON.parse(line);
		if (type === "get_commands") out({ type: "response", command: type, success: true, data: { commands: [{ name: "pilot-ready" }] } });
		if (type === "prompt") { out({ type: "agent_start" }); reply("done", 10); out({ type: "agent_settled" }); }
	}
}).on("end", () => {
	const late = process.env.FAKE_LATE;
	if (late === "cleanup") {
		out({ type: "extension_ui_request", id: "1", method: "setStatus", statusKey: "oms" });
		out({ type: "entry_appended", entry: { type: "custom", customType: "oms-progress" } });
		out({ type: "queue_update", steering: [], followUp: [] });
	}
	if (late === "turn") { out({ type: "agent_start" }); reply("late", 7); out({ type: "agent_settled" }); }
	if (late === "start") out({ type: "agent_start" });
	if (late === "write") out({ type: "tool_execution_start", toolName: "write", toolCallId: "w", args: {} });
	if (late === "garbage") process.stdout.write("not json\\n");
	if (late === "cut") process.stdout.write('{"type":"agent_st');
});
`;

describe("the pilot's quiet stop", () => {
	const bin = mkdtempSync(join(tmpdir(), "oms-fake-pi-"));
	const { PATH, FAKE_LATE } = process.env;
	before(() => {
		// No fallback to the user's Pi if the fake can't execute.
		const git = execFileSync("git", ["--exec-path"], { encoding: "utf8", timeout: 5000 }).trim();
		symlinkSync(join(git, "git"), join(bin, "git"));
		writeFileSync(join(bin, "pi"), fake, { mode: 0o700 });
		process.env.PATH = bin;
	});
	after(() => {
		process.env.PATH = PATH;
		if (FAKE_LATE === undefined) delete process.env.FAKE_LATE;
		else process.env.FAKE_LATE = FAKE_LATE;
		rmSync(bin, { recursive: true, force: true });
	});
	for (const [late, error] of [
		["none", undefined], ["cleanup", undefined], ["missing", "no completed final reply"],
		["turn", "activity after stop"], ["start", "activity after stop"], ["write", "activity after stop"],
		["garbage", "invalid or excessive events"], ["cut", "incomplete event after stop"],
	] as const) {
		it(late, { timeout: 30_000 }, async () => {
			process.env.FAKE_LATE = late;
			const row = await pilot(tasks.find(t => t.id === "t01")!, "native",
				resolve(import.meta.dirname, "../../.."), "fake/model", 20);
			assert.equal(row.error, error);
			assert.equal(row.requests, 1);
			assert.equal(row.inputEvidence.requests.length, 1);
			assert.equal(Object.hasOwn(row, "diagnostics"), !!error);
			if (error) {
				assert.equal(typeof row.diagnostics?.promptSentMs, "number");
				assert.equal(typeof row.diagnostics?.assistantEndMs, "number");
				assert.equal(row.main, null);
				assert.equal(row.total, null);
				assert.equal(row.observedMain?.input, 10);
				assert.equal(row.passed, false);
			} else assert.equal(row.main?.input, 10);
		});
	}
});
