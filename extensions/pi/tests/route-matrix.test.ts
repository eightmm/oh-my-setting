// What the matrix makes of its own evidence, on synthetic events and rows. Needs no Pi and no core.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { check, observe, plan, type Row } from "./route-matrix.ts";

/** A call of the main: the tool, its arguments and how Pi ended it, if it did. */
type Call = [tool: string, args: object, end?: object];
const ended = (details: object = {}) => ({ isError: false, result: { content: [{ type: "text", text: "a report" }], details } });
const refused = (text: string) => ({ isError: true, result: { content: [{ type: "text", text }], details: {} } });
const run = (change: object = {}) => ended({ run: { id: "r1", status: "succeeded", provider: "codex", attempts: [], error: null, ...change } });
const ran = { state: "succeeded", provider: "codex", attempts: [], error: null };
const read: Call = ["read", { path: "a.txt" }, ended()];
const ask = (end?: object): Call => ["oms_agents", { action: "ask", task: "look" }, end];

/** What Pi writes during these calls; one without an end is where Pi was stopped, inside a line. */
function events(...calls: Call[]): string {
	const lines: object[] = [];
	for (const [n, [toolName, args, end]] of calls.entries()) {
		const call = { toolCallId: `c${n}`, toolName };
		lines.push({ type: "tool_execution_start", ...call, args }, { type: "tool_execution_update", ...call, partialResult: run({ status: "running" }).result });
		if (end) lines.push({ type: "tool_execution_end", ...call, ...end });
	}
	const cut = calls.every(([, , end]) => end) ? "" : '{"type":"tool_execution_end","toolCallId":"c0","resu';
	return lines.map((line) => `${JSON.stringify(line)}\n`).join("") + cut;
}

/** Every row of a run in which all went well. */
const matrix = (scripted = true): Row[] =>
	Array.from({ length: 360 }, (_, position) => {
		const { arm, block, task } = plan(position);
		const provider = arm === "D" ? "pi" : "codex";
		return { position, scripted, arm, block, name: task.name, calls: arm === "A" ? [] : [provider],
			workers: observe(arm === "A" ? events(read) : events(read, ask(run({ provider })))) };
	});

test("a whole scripted matrix: each arm once for each task and block, with its one worker", () => {
	const rows = matrix();
	assert.equal(new Set(rows.map(({ arm, block, name }) => `${arm} ${block} ${name}`)).size, 360);
	assert.deepEqual(rows[4], { position: 4, scripted: true, arm: "E", block: 0, name: "simple-query", calls: ["codex"], workers: [ran] });
	assert.deepEqual(check(rows), { groups: { planned: 60, comparable: 60 }, unusable: [], workers: { script: { requested: 300, succeeded: 300 } } });
});

// One CLI can have started in the first three as well, and by the CLIs started they were good cells.
const limit = { kind: "quota_exhausted", message: "You have hit your usage limit." };
const attempts = [{ provider: "codex", model: "gpt-9-sol", error: limit }];
const blocked = "billing_blocked: codex would be paid per use";
const others: [counted: string, what: string, end: object | undefined, seen: object][] = [
	["failed", "failed", run({ status: "failed", error: limit }), { ...ran, state: "failed", error: limit }],
	["queued", "still had to start when the main went on", run({ status: "queued", provider: null }), { ...ran, state: "queued", provider: null }],
	["fallback", "stood in for a first choice that failed", run({ provider: "claude", attempts }), { ...ran, provider: "claude", attempts }],
	["error", "was refused", refused(blocked), { state: "error", error: blocked }],
	["unknown", "never came back", undefined, { state: "unknown" }],
	["unknown", "came back without a run", ended(), { state: "unknown" }],
];
for (const [counted, what, end, seen] of others) {
	test(`a worker that ${what} is no success, and what was seen of it is kept`, () => {
		const rows = matrix();
		const workers = observe(events(read, ask(end)));
		assert.deepEqual(workers, [seen]);
		rows[4] = { ...rows[4]!, workers };
		assert.deepEqual(check(rows), {
			groups: { planned: 60, comparable: 59 },
			unusable: [{ first: 4, end: 5, why: `workers: ${counted}` }],
			workers: { script: { requested: 300, succeeded: 299, [counted]: 1 } },
		});
	});
}

test("a worker counts once, however often the main comes back to it", () => {
	const to = (action: string, end: object): Call => ["oms_agents", { action, id: "r1" }, end];
	const team = (action: string): Call => ["oms_team", { action }, ended({ id: "g1", state: "done", next_actions: [] })];
	const working = run({ status: "running" });
	const seen: [what: string, calls: Call[], workers: object[]][] = [
		["its result read later", [ask(working), to("result", run())], [ran]],
		["told more while it worked", [ask(working), to("ask", working)], [{ ...ran, state: "running" }]],
		["cancelled", [ask(working), to("cancel", run({ status: "cancelled" }))], [{ ...ran, state: "cancelled" }]],
		["a verdict that was refused", [ask(run()), to("result", refused("no such run"))], [ran]],
		["a run it did not ask for", [to("result", run())], []],
		["two workers", [ask(run()), ask(run({ id: "r2", provider: "claude" }))], [ran, { ...ran, provider: "claude" }]],
		["a team, whose end does not say how its runs ended", [team("independent"), team("result")], [{ state: "unknown" }]],
	];
	for (const [what, calls, workers] of seen) assert.deepEqual(observe(events(...calls)), workers, what);
});

test("rows that are not the whole matrix say which cells are missing or no result, and why", () => {
	const rows = matrix();
	const missing = (first: number) => ({ first, end: 360, why: "missing" });
	const swap = (at: number, change: object) => rows.with(at, { ...rows[at]!, ...change });
	const parts: [what: string, rows: Row[], unusable: object[], comparable: number][] = [
		["nothing", [], [missing(0)], 0],
		["a range that ends inside a group", rows.slice(0, 62), [missing(62)], 10],
		["a run that stopped at a failure", [...rows.slice(0, 6), { ...rows[6]!, failed: true, error: "timed out" }], [{ first: 6, end: 7, why: "timed out" }, missing(7)], 1],
		["a failure as it was saved before", swap(5, { arm: undefined, workers: undefined, failed: true }), [{ first: 5, end: 6, why: "failed, and the row does not say why" }], 59],
		["a failed cell run again", [...swap(5, { failed: true }), rows[5]!], [{ first: 5, end: 6, why: "2 rows" }], 59],
		["CLIs started, and no word on their runs", rows.map((row) => ({ ...row, calls: ["codex"], workers: undefined })), [{ first: 0, end: 360, why: "the row does not say what became of its workers" }], 0],
		["a row of another plan", swap(3, { arm: "E" }), [{ first: 3, end: 4, why: "the row is of E simple-query, block 0" }], 59],
		["wrong local worker", swap(3, { workers: [ran], calls: ["codex"] }), [{ first: 3, end: 4, why: "local arm did not use Pi" }], 59],
		["no matching CLI", swap(4, { calls: ["pi"] }), [{ first: 4, end: 5, why: "worker and CLI disagree" }], 59],
		["no record of calls", swap(4, { calls: undefined }), [{ first: 4, end: 5, why: "missing or unexpected CLI calls" }], 59],
		["a worker beside Pi alone", swap(0, { workers: [ran] }), [{ first: 0, end: 1, why: "workers: succeeded" }], 59],
	];
	for (const [what, saved, unusable, comparable] of parts) {
		const found = check(saved);
		assert.deepEqual([found.unusable, found.groups.comparable], [unusable, comparable], what);
	}
	assert.throws(() => check([{ ...rows[0]!, position: 360 }]), /360 is no position of the matrix/);
});

test("a worker the script or the prompt asked for is no decision of the model", () => {
	assert.ok(!("main" in check(matrix()).workers), "not even a count of zero");
	const live = matrix(false);
	assert.deepEqual(check(live).workers, { main: { requested: 240, succeeded: 240 }, prompt: { requested: 60, succeeded: 60 } });

	// A model that asks for nobody, or for one that fails, has decided as well: nothing makes it delegate.
	const failed = observe(events(ask(run({ status: "failed", error: limit }))));
	const alone = live.map((row) => (row.arm === "F" ? row : { ...row, workers: row.position === 4 ? failed : [] }));
	assert.deepEqual(check(alone), {
		groups: { planned: 60, comparable: 60 },
		unusable: [],
		workers: { main: { requested: 1, failed: 1 }, prompt: { requested: 60, succeeded: 60 } },
	});

	assert.throws(() => check([...matrix().slice(0, 6), ...live.slice(6)]), /are not one run/);
	assert.throws(() => check([{ ...live[0]!, scripted: undefined } as never]), /do not say which/);
});

test("the command checks saved rows with nothing but reading them, and still refuses a run it cannot place", () => {
	const dir = mkdtempSync(join(tmpdir(), "oms-v2-matrix-"));
	try {
		const save = (name: string, rows: Row[]) => {
			writeFileSync(join(dir, name), rows.map((row) => `${JSON.stringify(row)}\n`).join(""));
			return join(dir, name);
		};
		// Node lets it read files, but not write one, connect anywhere or start a process.
		const node = (...args: string[]) =>
			spawnSync(process.execPath, ["--permission", "--allow-fs-read=*", join(import.meta.dirname, "route-matrix.ts"), ...args], { encoding: "utf8", timeout: 5000 });
		const rows = matrix();
		const [early, late] = [save("early.jsonl", rows.slice(0, 100)), save("late.jsonl", rows.slice(100))];
		const whole = node("--check", early, late);
		assert.equal(whole.status, 0, whole.stderr);
		assert.deepEqual(JSON.parse(whole.stdout), check(rows));
		const part = node("--check", early);
		assert.equal(part.status, 1, part.stderr);
		assert.deepEqual(JSON.parse(part.stdout).unusable, [{ first: 100, end: 360, why: "missing" }]);
		for (const args of [[], ["/baseline", "6", "6"], ["/baseline", "0", "361"]]) {
			const { status, stdout, stderr } = node(...args);
			assert.deepEqual([status, stdout], [1, ""], args.join(" "));
			assert.match(stderr, /AssertionError/);
		}
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});
