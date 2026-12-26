import assert from "node:assert/strict";
import { test } from "node:test";
import { plan, Trial } from "./paired.ts";
import type { Run } from "../src/protocol.ts";
import { found, tasks, natural } from "./blind-cases.ts";
import { applied, grade, oracles } from "./blind-oracles.ts";

test("blind fixtures keep the public inputs separate from the expected outcomes", () => {
	assert.equal(new Set(tasks.map(t => t.id)).size, 60);
	for (const task of [...tasks, ...natural]) {
		assert.deepEqual(Object.keys(task).sort(), task.edits ? ["edits", "files", "id", "kind", "prompt"] : ["files", "id", "kind", "prompt"]);
	}
	assert.deepEqual([...tasks, ...natural].map(t => t.id).sort(), Object.keys(oracles).sort());
	const groups = Object.groupBy(tasks, t => t.kind);
	assert.deepEqual(Object.fromEntries(Object.entries(groups).map(([name, group]) => [name, group.length])), {
		simple: 10, exploration: 10, implementation: 10, parallel: 5, serial: 5,
		recovery: 5, log: 5, comparison: 5, policy: 5,
	});
});

test("all 60 fixtures have three distinct arms without inventing holdouts or launching a model", () => {
	const ids = tasks.map(t => t.id);
	const rows = plan(ids, 1);
	assert.equal(rows.length, 180);
	assert.equal(new Set(rows.map(r => r.task.id + ":" + r.arm)).size, 180);
	assert.deepEqual(rows.filter(r => r.heldOut && r.arm === "native").map(r => r.task.id), ["t09", "t35", "t40", "t49"]);
	assert.equal(rows.find(r => r.task.id === "t60")!.heldOut, null);
	const natural = plan(["v03"], 3);
	assert.equal(natural[0]!.family, "discovery");
	assert.deepEqual(natural.filter((_, i) => i % 3 === 0).map(r => r.arm), ["native", "baseline", "candidate"]);
	for (const bad of [[], ["t01", "t01"], ["t01", "t61"]]) assert.throws(() => plan(bad, 1));
	assert.throws(() => plan(ids, 2));
	assert.throws(() => plan(["t01"], 4));
});

// Only trusted, checked-in controls. Never run a live worker's patch in this test process.
test("each grader accepts its reference, rejects no work, unrelated changes and plausible mistakes", async () => {
	for (const task of [...tasks, ...natural]) {
		const { right, wrong } = oracles[task.id]!;
		const before = found(task), after = applied(before, right.files);
		assert.deepEqual(await grade(task, after, right.answer ?? ""), [], task.id);
		assert.ok((await grade(task, before, "")).length, `${task.id}: no work`);
		assert.ok((await grade(task, { ...after, "unrelated.txt": "extra" }, right.answer ?? "")).length, `${task.id}: stray file`);
		assert.ok(Object.keys(wrong).length, task.id);
		for (const [name, attempt] of Object.entries(wrong)) {
			const issues = await grade(task, applied(before, attempt.files), attempt.answer ?? "");
			assert.ok(issues.length, `${task.id}: ${name}`);
		}
	}
});

test("a trial separates a later discovery from an initial split and a queued request", () => {
	const trial = new Trial(tasks.find((t) => t.id === "t31")!);
	const response = { type: "message_end", message: { role: "assistant", content: [], usage: { input: 8, cacheRead: 12, cacheWrite: 3, output: 4 } } };
	const path = "packages/bytes/index.mjs";
	const start = (id: string, action = "ask") => ({ type: "tool_execution_start", toolCallId: `call-${id}`, toolName: "oms_agents", args: { action } });
	const launch = (id: string) => ({ type: "tool_execution_end", toolCallId: `call-${id}`, toolName: "oms_agents", result: { details: { id } } });
	const worker = (id: string, at: number | null) => trial.worker({
		id, task: `look at ${path}`, started_at: at, action: "ask", attempts: [], usage: { input_tokens: 0, output_tokens: 0, cached_tokens: 0, credits: 7 },
	} as unknown as Run, 0);
	trial.observe(response, 100);
	trial.observe({ type: "tool_execution_end", toolName: "bash", result: { content: [{ text: path }] } }, 150);
	trial.observe(start("r1"), 160);
	trial.observe({ type: "entry_appended", entry: { customType: "oms-progress", content: "omit this" } }, 180);
	assert.deepEqual(trial.progress, [{ reply: 1, ms: 180 }]);
	trial.observe(response, 200);
	trial.observe(launch("r1"), 205); // A late result does not turn an early split into a new decision.
	trial.observe(start("r2"), 210);
	trial.observe(launch("r2"), 220);
	trial.observe(start("r3", "result"), 230);
	trial.observe(launch("r3"), 240);
	assert.equal(worker("r3", 1).afterDiscovery, null, "looking up an earlier result is not a launch");
	assert.equal(worker("r2", 1).requestedMs, 210);
	assert.equal(worker("r1", 1).afterDiscovery, null, "planned in the same reply");
	assert.equal(worker("r2", null).afterDiscovery, null, "not started");
	assert.equal(worker("r2", 1).usage, null, "credits alone do not establish a token count");
	assert.deepEqual(worker("r2", 1).afterDiscovery, { path, reply: 1, ms: 150 });
	assert.equal(trial.input, 46);
	assert.equal(trial.firstInput, 23);
	assert.deepEqual(Object.fromEntries(trial.tools), { oms_agents: 3 });
});

test("listing a path is not observing the incident; a later application is not the worker finish", () => {
	const task = natural.find(t => t.id === "v03")!;
	const trial = new Trial(task);
	const path = "packages/slug/index.mjs";
	const reply = { type: "message_end", message: { role: "assistant", content: [] } };
	const result = (text: string) => ({ type: "tool_execution_end", toolName: "bash", result: { content: [{ text }] } });
	const worker = (id: string, at: number) => trial.worker({ id, task: `look at ${path}`, started_at: at, finished_at: at + 1,
		attempts: [], applied_at: 8 } as unknown as Run, 0);
	const request = (id: string, ms: number) => {
		trial.observe({ type: "tool_execution_start", toolCallId: id, toolName: "oms_agents", args: { action: "delegate" } }, ms);
		trial.observe({ type: "tool_execution_end", toolCallId: id, toolName: "oms_agents", result: { details: { id } } }, ms + 1);
	};
	trial.observe(reply, 100);
	trial.observe(result(path), 110);
	trial.observe(reply, 200);
	request("r1", 210);
	trial.observe(result(task.files["logs/daily/part-01"]!), 250);
	trial.observe(reply, 300);
	request("r2", 310);
	trial.observe({ type: "tool_execution_end", toolName: "oms_changes", result: { details: { state: "applied", id: "r2" } } }, 8001);
	assert.ok(worker("r1", 1).afterDiscovery);
	assert.equal(worker("r1", 1).afterIncident, null);
	assert.deepEqual(worker("r2", 2).afterIncident, { path, reply: 2, ms: 250 });
	assert.equal(worker("r2", 2).appliedMs, 8001);
	assert.equal(worker("r2", 2).finishMsRounded, 3000);
});

test("a worker row reports patch presence, partial application and verification as plain facts, never their texts", () => {
	const trial = new Trial(tasks.find((t) => t.id === "t31")!);
	const worker = (more: Partial<Run>) => trial.worker({
		id: "r1", task: "look at packages/bytes/index.mjs", started_at: null, action: "ask", verdict: null,
		attempts: [], usage: null, ...more,
	} as unknown as Run, 0);
	const bare = worker({});
	assert.equal(bare.hasPatch, false, "no patch");
	assert.equal(bare.partiallyApplied, false, "an absent field stays false");
	assert.equal(bare.verified, null, "nothing was verified");
	assert.equal(bare.applied, false, "applied keeps its meaning");
	assert.equal(bare.verdict, null, "verdict keeps its meaning");
	const drafted = worker({ patch: "diff --git a/packages/slug/index.mjs b/packages/slug/index.mjs", verdict: "partially_accepted", partially_applied: false });
	assert.equal(drafted.hasPatch, true, "a patch is present");
	assert.equal(drafted.partiallyApplied, false, "a verdict never infers partial application");
	assert.equal(drafted.applied, false, "a patch alone is not adoption");
	const partial = worker({ patch: "diff", partially_applied: true });
	assert.equal(partial.partiallyApplied, true);
	assert.equal(partial.applied, false);
	assert.equal(partial.verdict, null);
	assert.equal(drafted.verdict, "partially_accepted");
	assert.equal(worker({ applied_at: 5 }).applied, true);
	const failed = worker({ verified: { command: "SECRET-CHECK", passed: false, exit_code: 3, tail: "SECRET-OUTPUT" } });
	assert.equal(failed.verified, false, "a failed check");
	assert.equal(worker({ verified: { command: "c", passed: true, exit_code: 0, tail: "" } }).verified, true, "a passed check");
	const said = JSON.stringify([bare, drafted, partial, failed]);
	for (const secret of ["SECRET-CHECK", "SECRET-OUTPUT", "packages/slug/index.mjs"])
		assert.ok(!said.includes(secret), `the row leaked ${secret}`);
});
