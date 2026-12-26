import assert from "node:assert/strict";
import { test } from "node:test";
import { Trial } from "./paired.ts";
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
	const launch = (id: string) => ({ type: "tool_execution_end", toolName: "oms_agents", result: { details: { id } } });
	const worker = (id: string, at: number | null) => trial.worker({
		id, task: `look at ${path}`, started_at: at, action: "ask", attempts: [], usage: { input_tokens: 0, output_tokens: 0, cached_tokens: 0, credits: 7 },
	} as unknown as Run, 0);
	trial.observe(response, 100);
	trial.observe({ type: "tool_execution_end", toolName: "bash", result: { content: [{ text: path }] } }, 150);
	trial.observe(launch("r1"), 160);
	trial.observe({ type: "entry_appended", entry: { customType: "oms-progress", content: "omit this" } }, 180);
	assert.deepEqual(trial.progress, [{ reply: 1, ms: 180 }]);
	trial.observe(response, 200);
	trial.observe(launch("r2"), 220);
	assert.equal(worker("r1", 1).afterDiscovery, null, "planned in the same reply");
	assert.equal(worker("r2", null).afterDiscovery, null, "not started");
	assert.equal(worker("r2", 1).usage, null, "credits alone do not establish a token count");
	assert.deepEqual(worker("r2", 1).afterDiscovery, { path, reply: 1, ms: 150 });
	assert.equal(trial.input, 46);
});
