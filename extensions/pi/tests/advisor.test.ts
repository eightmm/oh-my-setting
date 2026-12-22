import assert from "node:assert/strict";
import { test } from "node:test";
import { Advisor, type Mode } from "../src/advisor.ts";
import type { Changes } from "../src/protocol.ts";

const file = (path = "a.ts", added = 1): Changes["files"] => [{ path, added, deleted: 0 }];
const look = (tree: string, files = file()) => async (): Promise<Changes> => ({ tree, files });
type Run = [command: string, isError: boolean, tool?: string, background?: boolean];
const FAIL: Run = ["npm test", true];
const PASS: Run = ["npm test", false];

function advisor(mode: Mode = "smart") {
	const a = new Advisor();
	a.set(mode);
	return a;
}

async function turn(a: Advisor, runs: Run[] = [], { from = "a", to = "b", files = file(), prompt = "fix it" } = {}) {
	await a.begin(look(from), prompt);
	for (const [command, isError, tool = "bash", background] of runs) a.ran(tool, { command, background }, isError);
	return a.settle(look(to, files));
}

const failed = { base: "a..b", why: "a check failed without a successful rerun", run: true };

test("the same check passing clears its failure, compared without the space around it and a comment above", async () => {
	const cases: Run[][] = [[FAIL, PASS], [["  npm test\n", true], PASS], [FAIL, [" npm test ", false]], [FAIL, FAIL, PASS],
		[["# run the tests\nnpm test", true], ["# 고친 뒤 다시\n\n# once more\nnpm test", false]]];
	for (const runs of cases) assert.equal(await turn(advisor(), runs), undefined, JSON.stringify(runs));
});

test("anything but a later pass of the same bash check keeps the failure", async () => {
	const others: Run[][] = [[FAIL], [PASS, FAIL], [FAIL, PASS, FAIL], [FAIL, ["npm run lint", false]], [FAIL, ["# npm test\nnpm run lint", false]],
		[FAIL, ["npm  test", false]], [FAIL, ["npm test -- one", false]], [FAIL, ["npm test", false, "read"]]];
	for (const runs of others) assert.deepEqual(await turn(advisor(), runs), failed, JSON.stringify(runs));
});

test("a failed rerun can make progress, but timing noise, skips, interruption and cycling do not", async () => {
	const check = async (...outputs: string[]) => {
		const a = advisor();
		await a.begin(look("a"), "fix it");
		for (const output of outputs) {
			const text = output.includes("Command exited") ? output : `${output}\n\nCommand exited with code 1`;
			a.ran("bash", { command: "npm test" }, true, [{ type: "text", text }]);
		}
		return a.settle(look("b"));
	};
	const first = "2 failed, 7 passed in 1.2s", better = "1 failed, 8 passed in 2.4s";
	assert.equal(await check(first, better), undefined);
	assert.equal(await check("error: missing module", "error: invalid syntax"), undefined);
	assert.deepEqual(await check(first, "2 failed, 7 passed in 3.7s"), failed);
	assert.deepEqual(await check(first, "1 failed, 7 passed, 1 skipped"), failed);
	assert.deepEqual(await check(first, better, better), failed);
	assert.deepEqual(await check(first, better, first, better), failed);
	assert.deepEqual(await check(first, `${better}\nCommand exited with code 1\nCommand exited with code 124`), failed);
});

test("a background start is neither a passed nor a failed check", async () => {
	const started: Run = ["npm test", false, "bash", true];
	assert.deepEqual(await turn(advisor(), [FAIL, started]), failed);
	assert.equal(await turn(advisor(), [FAIL, started, PASS]), undefined);
	assert.equal(await turn(advisor(), [["npm test", true, "bash", true]]), undefined);
});

test("a line that only reads is not a failed check, however quoted and joined; with any other command it can be", async () => {
	for (const cmd of ["rg calc tests", "git grep x -- tests", "ls tests", "head test.log", "test -f .env", "ls my\\ tests",
		'rg "expect|assert" tests', 'grep -rn "실패\\|오류" tests', "rg '^done;$' tests", "cd pi && rg 계산 tests", "ls tests 2>/dev/null | grep 검토",
		"# check whether it is there\nls app.json", "# 설정 check\ncat app.json"]) {
		assert.equal(await turn(advisor(), [[cmd, true]]), undefined, cmd);
	}
	for (const cmd of ["ls tests && npm test", "cat list | xargs npm test", "git diff --check", "ls\nnpm test", "cat tests/1.in | node solve.ts",
		'npm test -- -t "expect|assert"', 'npm test -- -t "실패|오류"', 'rg "실패|오류" tests; npm test', 'bash -lc "cd pi && npm test"',
		"ls # it's\nnpm test # that's", 'ls # "a\nnpm test # b"', "rg don\\'t tests; npm test; rg won\\'t tests",
		'test -z "$(npm run lint)"', 'grep "`npm test`" log', "grep ok <(npm test)", "! rg TODO tests"]) {
		assert.deepEqual(await turn(advisor(), [[cmd, true]]), failed, cmd);
	}
});

test("Korean preview and tree view are not review requests", async () => {
	for (const prompt of ["프리뷰 창 고쳐줘", "트리뷰를 접어줘"]) assert.equal(await turn(advisor(), [], { prompt }), undefined);
	assert.equal((await turn(advisor(), [], { prompt: "프리뷰 수정 후 코드리뷰 해줘" }))?.run, true);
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

test("a plain refusal stops automatic reviews until the next prompt; anything less plain changes nothing", async () => {
	const big = file("a.ts", 99);
	for (const prompt of ["Do not review this.", "Fix the review page, no code review needed", "I don’t want a review",
		"Skip the review and commit", "Fix it without a review", "파서만 고치고 리뷰는 하지 마", "검토 없이 진행해 주세요",
		"리뷰 없이 고쳐줘", "리뷰하지는 마", "검토가 필요 없어"]) {
		for (const mode of ["smart", "always"] as const) assert.equal(await turn(advisor(mode), [FAIL], { prompt, files: big }), undefined, prompt);
		assert.equal((await turn(advisor("manual"), [FAIL], { prompt, files: big }))?.run, false, prompt);
	}
	// Conditions, double negatives and narrower instructions are not blanket refusals.
	for (const prompt of ["do not skip a review", "no merge without a review", "No review, no merge.", "no please review it",
		"If it passes, skip the review", "Do not review the docs", "리뷰 없이 머지하지 마", "리뷰를 건너뛰지 마", "대충 리뷰하지 마",
		"Never ship without a review", "리뷰만 하지 말고 고쳐줘", "No tests, no review"]) {
		assert.deepEqual(await turn(advisor(), [], { prompt }), { ...failed, why: "the request mentions a review" }, prompt);
		assert.equal(await turn(advisor(), [], { prompt, files: file("README.md", 99) }), undefined, prompt);
	}
	const a = advisor();
	assert.equal(await turn(a, [FAIL], { prompt: "no review" }), undefined);
	assert.equal(a.last, "a..b", "still there for /oms advisor now");
	await a.begin(look("b"));
	assert.equal(await a.settle(look("c", big)), undefined, "a continuation has no prompt of its own");
	assert.deepEqual(await turn(a, [FAIL]), failed, "the next prompt ends it, and the change was never marked as seen");
	assert.equal(await turn(a, [FAIL]), undefined, "then it is reviewed once");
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
