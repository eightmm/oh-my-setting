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

const reply = (t: Trial, ms: number, usage?: object) =>
	t.observe({ type: "message_end", message: { role: "assistant", content: [], usage } }, ms);
const call = (t: Trial, toolCallId: string | undefined, toolName: string, ms: number, args: object = {}) =>
	t.observe({ type: "tool_execution_start", toolName, toolCallId, args }, ms);
const back = (t: Trial, toolCallId: string, toolName: string, ms: number, ...texts: string[]) =>
	t.observe({ type: "tool_execution_end", toolName, toolCallId, isError: false,
		result: { content: texts.map(text => ({ type: "text", text })) } }, ms);
const none = { tools: {}, duplicateBytes: 0, repeatedReads: 0 };

it("records what reached each main request without text, paths or ids", () => {
	const t = trial();
	const usage = { input: 10, cacheRead: 3, cacheWrite: 2, output: 1 };
	t.observe({ type: "message_end", message: { role: "user", content: [{ type: "text", text: "한" }] } }, 0);
	reply(t, 1, usage);
	call(t, "secret-a", "read", 2, { path: "private/file" });
	call(t, "secret-a", "read", 2, { path: "private/file" });
	back(t, "secret-a", "read", 3, "비밀\r\n");
	back(t, "secret-a", "read", 3, "비밀\r\n");
	call(t, "secret-b", "read", 4, { path: "private/file" });
	call(t, "secret-c", "grep", 4, { pattern: "private-pattern" });
	call(t, "secret-d", "oms_agents", 5, { action: "delegate", task: "private task" });
	back(t, "secret-b", "read", 6, "비밀\r\n");
	back(t, "secret-c", "grep", 6, "a", "bc");
	back(t, "secret-d", "oms_agents", 6, "ok");
	back(t, "stranger", "bash", 6, "unmatched");
	t.observe({ type: "message_end", message: { role: "custom", customType: "oms-result", content: "secret" } }, 6);
	reply(t, 7);
	call(t, "secret-e", "find", 8);
	back(t, "secret-e", "find", 9, "ok");
	const evidence = t.evidence();
	assert.deepEqual(evidence, {
		requests: [
			{ reply: 1, ms: 1, userBytes: 3, usage: { ...usage, input: 15, uncached: 10 }, ...none },
			{ reply: 2, ms: 7, usage: null, duplicateBytes: 8, repeatedReads: 1, noticeBytes: 6, taskBytes: 12,
				tools: { read: { calls: 2, bytes: 16 }, grep: { calls: 1, bytes: 3 }, oms_agents: { calls: 1, bytes: 2 } } },
		],
		omitted: 0,
		afterLast: { tools: { find: { calls: 1, bytes: 2 } }, duplicateBytes: 2, repeatedReads: 0 },
		firstWorker: { reply: 1, ms: 5 },
	});
	assert.doesNotMatch(JSON.stringify(evidence), /private|secret|비밀|[a-f0-9]{64}/);
});

it("distinguishes repeated discovery from changing the requested limit and a second file search", () => {
	const t = trial();
	for (const [i, limit] of [undefined, 1, 1].entries()) {
		call(t, `s${i}`, "tool_search", i, { query: "private", limit });
		back(t, `s${i}`, "tool_search", i, "a", "b");
	}
	call(t, "g", "grep", 4);
	back(t, "g", "grep", 4, "a\nb");
	reply(t, 5, { input: Number.MAX_SAFE_INTEGER, cacheRead: 1, cacheWrite: 0, output: 1 });
	assert.deepEqual(t.evidence().requests, [{ reply: 1, ms: 5, usage: null, repeatedLookups: 1, repeatedReads: 0, duplicateBytes: 4,
		tools: { tool_search: { calls: 3, bytes: 6 }, grep: { calls: 1, bytes: 3 } } }]);
});

it("keeps unattributable output unknown", () => {
	const t = trial();
	call(t, "open", "bash", 1);
	call(t, undefined, "grep", 1);
	call(t, "image", "read", 1);
	t.observe({ type: "tool_execution_end", toolName: "read", toolCallId: "image", isError: false,
		result: { content: [{ type: "image" }] } }, 2);
	call(t, "reused", "ls", 2);
	back(t, "reused", "ls", 3, "x");
	call(t, "reused", "ls", 4);
	reply(t, 5, { input: 0, cacheRead: 0, cacheWrite: 0, output: 0 });
	back(t, "open", "bash", 6, "late");
	reply(t, 7);
	const [first, second] = t.evidence().requests;
	assert.deepEqual(first, { reply: 1, ms: 5, usage: null, duplicateBytes: null, repeatedReads: 0,
		tools: { bash: { calls: 1, bytes: null }, grep: { calls: 1, bytes: null }, read: { calls: 1, bytes: null }, ls: { calls: 2, bytes: null } } });
	assert.deepEqual(second, { reply: 2, ms: 7, usage: null, ...none, tools: { bash: { calls: 0, bytes: 4 } } });
});

it("bounds the request rows and counts the rest", () => {
	const t = trial();
	for (let i = 0; i < 70; i++) reply(t, i);
	const { requests, omitted, firstWorker } = t.evidence();
	assert.equal(requests.length, 64);
	assert.equal(omitted, 6);
	assert.equal(firstWorker, null);
});
