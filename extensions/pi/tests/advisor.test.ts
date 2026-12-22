import assert from "node:assert/strict";
import { test } from "node:test";
import { Advisor, type Mode } from "../src/advisor.ts";
import type { Changes } from "../src/protocol.ts";

const file = (path = "a.ts", added = 1): Changes["files"] => [{ path, added, deleted: 0 }];
const look = (tree: string, files = file()) => async (): Promise<Changes> => ({ tree, files });
type Run = [command: string, isError: boolean, tool?: string];
const FAIL: Run = ["npm test", true];
const PASS: Run = ["npm test", false];

function advisor(mode: Mode = "smart") {
	const a = new Advisor();
	a.set(mode);
	return a;
}

async function turn(a: Advisor, runs: Run[] = [], { from = "a", to = "b", files = file(), prompt = "fix it" } = {}) {
	await a.begin(look(from), prompt);
	for (const [command, isError, tool = "bash"] of runs) a.ran(tool, { command }, isError);
	return a.settle(look(to, files));
}

const failed = { base: "a..b", why: "a check failed without a successful rerun", run: true };

test("the same check passing clears its failure, compared after trimming", async () => {
	const cases: Run[][] = [[FAIL, PASS], [["  npm test\n", true], PASS], [FAIL, [" npm test ", false]], [FAIL, FAIL, PASS]];
	for (const runs of cases) assert.equal(await turn(advisor(), runs), undefined, JSON.stringify(runs));
});

test("anything but a later pass of the same bash check keeps the failure", async () => {
	const others: Run[][] = [[FAIL], [PASS, FAIL], [FAIL, PASS, FAIL], [FAIL, ["npm run lint", false]],
		[FAIL, ["npm  test", false]], [FAIL, ["npm test -- one", false]], [FAIL, ["npm test", false, "read"]]];
	for (const runs of others) assert.deepEqual(await turn(advisor(), runs), failed, JSON.stringify(runs));
});

test("independent check failures each need their own pass", async () => {
	const both: Run[] = [FAIL, ["tsc", true]];
	assert.deepEqual(await turn(advisor(), [...both, PASS]), failed);
	assert.deepEqual(await turn(advisor(), [...both, ["tsc", false]]), failed);
	assert.equal(await turn(advisor(), [...both, ["tsc", false], PASS]), undefined);
});

test("recovery leaves every other reason and silence as they were", async () => {
	const recovered = [FAIL, PASS];
	assert.equal(await turn(advisor(), recovered, { to: "a" }), undefined);
	assert.equal(await turn(advisor(), recovered, { files: file("README.md", 99) }), undefined);
	assert.equal((await turn(advisor(), recovered, { files: file("a.ts", 30) }))?.why, "30 lines of code changed");
	assert.equal((await turn(advisor(), recovered, { prompt: "review this" }))?.why, "the request mentions a review");
});

test("manual, always and off modes", async () => {
	assert.deepEqual(await turn(advisor("manual"), [FAIL]), { ...failed, run: false });
	assert.equal(await turn(advisor("manual"), [FAIL, PASS]), undefined);
	assert.deepEqual(await turn(advisor("always"), [FAIL, PASS]), { ...failed, why: "every change" });
	assert.equal(await turn(advisor("off"), [FAIL]), undefined);
});

test("a failure does not carry into the next turn, nor does a pass", async () => {
	const a = advisor();
	await turn(a, [FAIL]);
	assert.equal(await turn(a, [], { from: "b", to: "c" }), undefined);
	await turn(a, [PASS], { from: "c", to: "d" });
	assert.equal((await turn(a, [FAIL], { from: "d", to: "e" }))?.why, failed.why);
});

test("a recently reviewed change is not reviewed twice; manual does not mark it", async () => {
	const a = advisor("always");
	assert.ok(await turn(a));
	for (let i = 0; i < 255; i++) assert.ok(await turn(a, [], { from: `c${i}`, to: `d${i}` }));
	assert.equal(await turn(a), undefined);
	assert.equal(a.last, "a..b");
	assert.ok(await turn(a, [], { to: "new" }));
	assert.ok(await turn(a), "the oldest entry leaves the 256-change window");
	const manual = advisor("manual");
	await turn(manual, [FAIL]);
	assert.equal((await turn(manual, [FAIL]))?.run, false);
});
