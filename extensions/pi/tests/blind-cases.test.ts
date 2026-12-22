import assert from "node:assert/strict";
import { test } from "node:test";
import { found, tasks } from "./blind-cases.ts";
import { applied, grade, oracles } from "./blind-oracles.ts";

test("blind fixtures keep the public inputs separate from the expected outcomes", () => {
	assert.equal(new Set(tasks.map(t => t.id)).size, 60);
	for (const task of tasks) {
		assert.deepEqual(Object.keys(task).sort(), task.edits ? ["edits", "files", "id", "kind", "prompt"] : ["files", "id", "kind", "prompt"]);
	}
	assert.deepEqual(tasks.map(t => t.id).sort(), Object.keys(oracles).sort());
	const groups = Object.groupBy(tasks, t => t.kind);
	assert.deepEqual(Object.fromEntries(Object.entries(groups).map(([name, group]) => [name, group.length])), {
		simple: 10, exploration: 10, implementation: 10, parallel: 5, serial: 5,
		recovery: 5, log: 5, comparison: 5, policy: 5,
	});
});

// Only trusted, checked-in controls. Never run a live worker's patch in this test process.
test("each grader accepts its reference, rejects no work, unrelated changes and plausible mistakes", async () => {
	for (const task of tasks) {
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
