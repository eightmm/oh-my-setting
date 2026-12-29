// Offline: hand-written events only; nothing runs.
import assert from "node:assert/strict";
import { it } from "node:test";
import { natural } from "./blind-cases.ts";
import { Trial } from "./paired.ts";

const trial = () => new Trial(natural.find(t => t.id === "v05")!);
const start = (t: Trial, toolCallId: string | undefined, command: string, ms: number, background?: boolean) =>
	t.observe({ type: "tool_execution_start", toolName: "bash", toolCallId, args: { command, background } }, ms);
const end = (t: Trial, toolCallId: string | undefined, ms: number, code?: number, toolName = "bash") =>
	t.observe({ type: "tool_execution_end", toolName, toolCallId, isError: !!code,
		result: code === undefined ? undefined : { structuredContent: { exit_code: code } } }, ms);

it("omits mention diagnostics without a foreground non-direct mention", () => {
	const t = trial();
	start(t, "direct", "node --test", 1);
	end(t, "direct", 2, 0);
	start(t, "bg", "cd private && node --test", 3, true);
	end(t, "bg", 4, 0);
	start(t, "plain", "echo hello", 5);
	end(t, "plain", 6, 0);
	assert.deepEqual(t.testMentions(), {});
});

it("times a mention without calling it a test or keeping its text", () => {
	const t = trial();
	start(t, "secret-id", "echo 'node --test' && true", 10);
	end(t, "secret-id", 20, 0);
	assert.deepEqual(t.testMentions(), { testMentions: {
		rows: [{ form: "compound", reply: 0, startedMs: 10, endedMs: 20, exit: 0 }], omitted: 0 } });
	assert.deepEqual(t.checks, []);
	assert.deepEqual(t.suite().full, []);
	assert.equal(t.suite().verifiedMs, null);
});

it("leaves a mention alone on unmatched, replayed and ambiguous ends", () => {
	const t = trial();
	const command = "node --test | tail /private";
	const rows = () => t.testMentions().testMentions!.rows.map(r => [r.endedMs, r.exit]);
	start(t, "a", command, 1);
	end(t, "stranger", 2, 0);
	end(t, "a", 3, 0, "read");
	end(t, "a", 4, 0);
	assert.deepEqual(rows(), [[null, null]]);
	start(t, "b", command, 4);
	end(t, "b", 5, 1);
	end(t, "b", 6, 0);
	start(t, "c", command, 7);
	start(t, "c", command, 8);
	end(t, "c", 9, 0);
	start(t, "d", command, 10);
	end(t, "d", 11);
	start(t, undefined, command, 12);
	end(t, undefined, 13, 0);
	start(t, "", command, 14);
	end(t, "", 15, 0);
	start(t, "e", command, 16);
	end(t, "e", 15, 0);
	assert.deepEqual(rows(), [[null, null], [5, 1], [null, null], [null, null], [11, null], [null, null], [null, null], [null, null]]);
});

it("keeps eight mentions, counts the rest and leaves direct suite grading unchanged", () => {
	const t = trial(), control = trial();
	for (let i = 0; i < 10; i++) {
		start(t, `m${i}`, "node --test > out", i);
		end(t, `m${i}`, i, 0);
	}
	for (const each of [t, control]) {
		start(each, "direct", "node --test", 20);
		end(each, "direct", 30, 0);
	}
	const { rows, omitted } = t.testMentions().testMentions!;
	assert.equal(rows.length, 8);
	assert.equal(omitted, 2);
	assert.deepEqual(t.checks, control.checks);
	assert.deepEqual(t.suite(), control.suite());
});
