import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, readlinkSync, renameSync, rmSync, symlinkSync, truncateSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { b8Plan, fulfillment, PilotTrace, plan, runB8, Trial, trialTotal } from "./paired.ts";
import type { Run } from "../src/protocol.ts";
import { found, tasks, natural } from "./blind-cases.ts";
import { pilotCommand, testTree } from "./pilot-files.ts";
import { applied, classifyMutationError, evaluate, grade, node, oracles } from "./blind-oracles.ts";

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

test("B8 rotates three arms for each fixed case and holdout, reserving real remote work", () => {
	const cells = b8Plan();
	assert.deepEqual(cells, b8Plan());
	assert.equal(cells.length, 180);
	assert.equal(cells.filter(c => c.blocked).length, 36);
	const groups = Object.groupBy(cells, c => c.family);
	assert.deepEqual(Object.keys(groups), ["simple", "independent", "sequential", "discovery", "real remote"]);
	for (const [family, group] of Object.entries(groups)) {
		assert.ok(group);
		assert.equal(group.length, 36);
		assert.ok(group.every(c => c.blocked === (family === "real remote")));
		const cases = Object.values(Object.groupBy(group, c => c.task));
		assert.equal(cases.length, 4);
		for (const [i, rows] of cases.entries()) {
			assert.ok(rows);
			assert.ok(rows.every(c => c.heldOut === (i === 3)));
			assert.deepEqual(rows.map(c => [c.repeat, c.arm]), [
				[0, "native"], [0, "baseline"], [0, "candidate"],
				[1, "baseline"], [1, "candidate"], [1, "native"],
				[2, "candidate"], [2, "native"], [2, "baseline"],
			]);
		}
	}
	assert.deepEqual(cells.filter(c => !c.blocked && c.heldOut && c.repeat === 0 && c.arm === "native").map(c => c.task),
		["t09", "t35", "t40", "t49"]);
	assert.ok(cells.filter(c => c.blocked).every(c => "reason" in c && !("passed" in c)));
});

test("B8 checkpoints failures, resumes every missing cell and refuses mismatches before attempting work", async t => {
	const dir = mkdtempSync(join(tmpdir(), "oms-b8-"));
	t.after(() => rmSync(dir, { recursive: true, force: true }));
	const path = join(dir, "ledger");
	const config = { model: "provider/model", baseline: "base", candidate: "head", seconds: 300, fingerprint: "settings" };
	const attempts: string[] = [];
	const blocked: object[] = [];
	const run = (options = config, limit?: number) => runB8(path, options, async cell => {
		assert.equal(cell.blocked, false);
		const id = `${cell.task}/${cell.arm}/${cell.repeat}`;
		const inFlight = JSON.parse(readFileSync(path, "utf8"));
		assert.equal(inFlight.rows[id].error, "interrupted before result");
		attempts.push(id);
		if (attempts.length === 1) return { passed: false };
		if (attempts.length === 3) return { passed: false, error: "deadline" };
		return { passed: true };
	}, row => { if ("blocked" in row && row.blocked) blocked.push(row); }, limit);
	await assert.rejects(run(config, 0), /attempt limit/);
	await run(config, 2);
	assert.equal(attempts.length, 2);
	await assert.rejects(run(), /deadline/);
	const saved = JSON.parse(readFileSync(path, "utf8"));
	assert.equal(saved.rows[attempts[0]!].passed, false);
	assert.equal(saved.rows[attempts[2]!].error, "deadline");
	for (const change of [{ model: "provider/other" }, { baseline: "other" }, { candidate: "other" },
		{ seconds: 301 }, { fingerprint: "other" }]) {
		await assert.rejects(run({ ...config, ...change }), /ledger mismatch/);
	}
	assert.equal(attempts.length, 3);
	// A valid sparse checkpoint must fill the gap before the later recorded failure.
	saved.rows[attempts[0]!].error = "interrupted before result";
	delete saved.rows[attempts[1]!];
	saved.checksum = createHash("sha256").update(JSON.stringify([saved.fingerprint, saved.rows])).digest("hex");
	writeFileSync(path, JSON.stringify(saved));
	await run();
	assert.equal(attempts[3], attempts[1]);
	assert.equal(attempts.length, 145);
	assert.equal(new Set(attempts).size, 144);
	assert.deepEqual(blocked, b8Plan().filter(c => c.blocked));
	await run();
	assert.equal(attempts.length, 145);
	const complete = JSON.parse(readFileSync(path, "utf8"));
	assert.equal(Object.keys(complete.rows).length, 144);
	assert.equal(complete.rows[attempts[2]!].error, "deadline");
	assert.equal(complete.rows[attempts[0]!].error, "interrupted before result");
	complete.rows[attempts[0]!].passed = true;
	writeFileSync(path, JSON.stringify(complete));
	await assert.rejects(run(), /damaged B8 ledger/);
	writeFileSync(path, "{");
	await assert.rejects(run(), SyntaxError);
	truncateSync(path, 40 << 20);
	await assert.rejects(run(), /invalid B8 ledger size/);
	mkdirSync(path + ".lock");
	await assert.rejects(run(), { code: "EEXIST" });
	assert.equal(attempts.length, 145);
});

test("B8 does not replace a dangling link, accept a public checkpoint or overwrite an external edit", async t => {
	const dir = mkdtempSync(join(tmpdir(), "oms-b8-"));
	t.after(() => rmSync(dir, { recursive: true, force: true }));
	const path = join(dir, "ledger");
	const config = { model: "provider/model", baseline: "base", candidate: "head", seconds: 300, fingerprint: "settings" };
	let started = 0;
	const run = () => runB8(path, config, async () => {
		if (++started === 2) writeFileSync(path, "external edit");
		return { passed: true };
	}, () => {}, 1);
	symlinkSync("missing", path);
	await assert.rejects(run(), /invalid B8 ledger/);
	assert.equal(readlinkSync(path), "missing");
	assert.equal(started, 0);
	rmSync(path);
	await run();
	chmodSync(path, 0o644);
	await assert.rejects(run(), /private B8 ledger/);
	assert.equal(started, 1);
	chmodSync(path, 0o600);
	const saved = JSON.parse(readFileSync(path, "utf8"));
	const forged = structuredClone(saved);
	forged.rows["t01/native/0"].repeat = "0";
	forged.checksum = createHash("sha256").update(JSON.stringify([forged.fingerprint, forged.rows])).digest("hex");
	writeFileSync(path, JSON.stringify(forged));
	await assert.rejects(run(), /invalid B8 attempt/);
	assert.equal(started, 1);
	writeFileSync(path, JSON.stringify(saved));
	await assert.rejects(run(), /B8 ledger changed/);
	assert.equal(readFileSync(path, "utf8"), "external edit");
	const staged = JSON.parse(readFileSync(join(path + ".lock", "next"), "utf8"));
	assert.equal(staged.rows["t01/baseline/0"].passed, true);
	await assert.rejects(run(), { code: "EEXIST" });
	assert.equal(started, 2);
});

test("report faults emerge in the trace and repairs earn independent credit outside B8", async () => {
	const task = natural.find(t => t.id === "v10")!;
	assert.ok(!b8Plan().some(c => c.task === "v09" || c.task === "v10"));
	const trial = new Trial(task);
	const read = (path: string, ms: number) => trial.observe({ type: "tool_execution_end", toolName: "read", result: { content: [{ type: "text", text: task.files[path] }] } }, ms);
	read("logs/latest", 10);
	assert.deepEqual([...trial.incidents()], []);
	read("logs/run-41.log", 20);
	assert.deepEqual([...trial.incidents()].map(([p]) => p).sort(), ["src/labels.mjs", "src/quota.mjs", "src/window.mjs"]);
	const partial = await evaluate(task, applied(found(task), oracles.v10!.wrong["misses labels"]!.files), "");
	assert.deepEqual(partial.problems, ["contract:labels"]);
	assert.deepEqual(partial.quality.repairs, { quota: true, window: true, labels: false });
	assert.equal(partial.quality.functional, false);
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

test("a missing first report never promotes a later input or adds an incomplete cache split", () => {
	const trial = new Trial(tasks[0]!);
	const reply = (usage: object) => trial.observe({ type: "message_end", message: { role: "assistant", content: [], usage } }, 10);
	reply({ input: null, cacheRead: 2, cacheWrite: 0, output: 1 });
	reply({ input: 0, output: 0, cacheRead: 0, cacheWrite: 0 });
	reply({ input: 3, cacheRead: 4, cacheWrite: 2, output: 1 });
	assert.equal(trial.requests, 3);
	assert.equal(trial.reported, 1);
	assert.equal(trial.firstInput, null);
	assert.equal(trial.input, 9);
});

test("unsafe totals are unknown even with individually safe fields", () => {
	const trial = new Trial(tasks[0]!);
	const reply = (input: number, cacheRead = 0, output = 1) => trial.observe({ type: "message_end", message: { role: "assistant", content: [], usage: { input, output, cacheRead, cacheWrite: 0 } } }, 1);
	reply(Number.MAX_SAFE_INTEGER, 1);
	assert.equal(trial.reported, 0);
	assert.equal(trial.firstInput, null);
	reply(Number.MAX_SAFE_INTEGER, 0, Number.MAX_SAFE_INTEGER);
	reply(1);
	assert.equal(trial.reported, 1);
	assert.equal(trial.input, Number.MAX_SAFE_INTEGER);
	assert.equal(trial.output, Number.MAX_SAFE_INTEGER);
});

test("repeat evidence distinguishes matching read ranges and replies from repeated paths", () => {
	const trial = new Trial(tasks[0]!);
	const start = (toolCallId: string, offset: number, limit = 3) => trial.observe({ type: "tool_execution_start", toolName: "read", toolCallId, args: { path: "a", offset, limit } }, 1);
	const end = (toolCallId: string, text: string, isError = false) => trial.observe({ type: "tool_execution_end", toolName: "read", toolCallId, isError, result: { content: [{ type: "text", text }] } }, 2);
	start("one", 1); start("two", 4);
	end("two", "한글"); end("one", "한글");
	start("changed", 4); end("changed", "new");
	start("failed", 4); end("failed", "new", true);
	start("longer", 4, 4); end("longer", "new");
	assert.equal(trial.repeatedReads, 4);
	assert.equal(trial.sameReadResults, 0);
	start("same", 1); end("same", "한글"); end("same", "한글");
	assert.equal(trial.sameReadResults, 1);
	assert.equal(trial.sameReadBytes, Buffer.byteLength("한글"));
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

test("only a direct forecast request with the matching saved job can report days", () => {
	const dir = "/tmp/forecast project";
	const direct = "node ./forecast.mjs";
	function run(command = direct, saved = command, summary = "stockout days: 360175392", status = "succeeded", exit = 0, id = "r5") {
		const trial = new Trial(natural.find(t => t.id === "v06")!, dir);
		const call = { toolName: "bash", toolCallId: "one" };
		trial.observe({ ...call, type: "tool_execution_start", args: { command, background:true } }, 200);
		trial.observe({ ...call, type: "tool_execution_end", isError:false, result: { content:[{ text:`Started in the background: ${id}. Info` }] } }, 240);
		const job = { id: "r5", action:"job", task:pilotCommand(dir, process.execPath, saved), status,
			summary, started_at:1, finished_at:5, exit_code:exit } as Run;
		trial.observe({ type:"message_end", message:{role:"custom",customType:"oms-result",details:{runs:[job]}} }, 5500);
		assert.equal(trial.suite([job]).backgroundRequests, 0);
		const result = trial.jobs([job], 0)[0]!;
		assert.doesNotMatch(JSON.stringify(result), /\/tmp\/|forecast\.mjs|stockout days/);
		return result;
	}
	for (const command of [direct, "node forecast.mjs", " node\tforecast.mjs "]) {
		const yes = run(command);
		assert.equal(yes.directForecast, true);
		assert.equal(yes.forecastDays, 360175392);
		assert.equal(yes.receipt?.ms, 5500);
	}
	for (const job of [run("echo node forecast.mjs"), run("node forecast.mjs --help"), run("node forecast.mjs || true"),
		run(direct, "echo node forecast.mjs"), run(direct, direct, undefined, undefined, undefined, "r4")]) {
		assert.equal(job.forecast, true, "retain historical filename match");
		assert.equal(job.directForecast, false);
		assert.equal(job.forecastDays, null);
	}
	for (const job of [run(direct, direct, undefined, "cancelled"), run(direct, direct, undefined, "failed", 1),
		run(direct, direct, "stockout days: 360175392\nstockout days: 1"), run(direct, direct, "stockout days: 100000000000000000000")]) {
		assert.equal(job.directForecast, true);
		assert.equal(job.forecastDays, null);
	}
	assert.equal(run(direct, direct, "stockout days: 21").forecastDays, 21);
});

test("forecast source identity is independent of successful order edits", () => {
	const dir = mkdtempSync(join(tmpdir(), "forecast-"));
	try {
		const path = join(dir, "forecast.mjs");
		writeFileSync(path, "original");
		const t = new Trial(natural.find(t => t.id === "v06")!, dir);
		const command = "node forecast.mjs";
		const bash = { toolName:"bash", toolCallId:"job" };
		t.observe({...bash, type:"tool_execution_start", args:{command, background:true}}, 50);
		t.observe({...bash, type:"tool_execution_end", isError:false, result:{content:[{text:"Started in the background: r5. Info"}]}}, 100);
		const runs = [{id:"r5", action:"job", task:pilotCommand(dir, process.execPath, command), status:"running", summary:""} as Run];
		for (const [i, file] of ["src/billing.mjs", "tests/order.test.mjs", "src/cart.mjs", join(dir, "src/shop.mjs")].entries()) {
			const call = {toolName:i === 3 ? "write" : "edit", toolCallId:`e${i}`};
			t.observe({...call, type:"tool_execution_start", args:{path:file}}, 200 + 2*i);
			t.observe({...call, type:"tool_execution_end", isError:i===2}, 201 + 2*i);
		}
		assert.deepEqual(t.orderWork, [{startedMs:200,endedMs:201},{startedMs:206,endedMs:207}]);
		assert.equal(t.jobs(runs, 0)[0]?.sameSource, true);
		writeFileSync(path+".new", "original");
		rmSync(path);
		assert.equal(t.jobs(runs, 0)[0]?.sameSource, false);
		renameSync(path+".new", path);
		assert.equal(t.jobs(runs, 0)[0]?.sameSource, false);
	} finally { rmSync(dir, { recursive: true, force: true }); }
});

test("a forecast command returning and a cancellation request are not job outcomes", () => {
	const trial = new Trial(natural.find(t => t.id === "v07")!);
	const start = { type: "tool_execution_start", toolName: "bash", toolCallId: "one", args: { command: "node ./forecast.mjs", background: true } };
	trial.observe(start, 200);
	trial.observe({ type: "tool_execution_end", toolName: "bash", toolCallId: "one", result: { content: [{ text: "private job name" }] } }, 245);
	trial.observe({ ...start, toolName: "oms_agents", toolCallId: "two", args: { action: "cancel", id: "r1" } }, 320);
	assert.deepEqual(trial.timeline, [
		{ event: "forecast-background", reply: 0, ms: 200 },
		{ event: "forecast-tool-return", reply: 0, ms: 245 },
		{ event: "cancel-request", reply: 0, ms: 320 },
	]);
	trial.observe({ ...start, toolName: "oms_agents", toolCallId: "three", args: { action: "result", id: "r2" } }, 345);
	trial.observe({ ...start, toolName: "oms_agents", toolCallId: "four", args: { action: "cancel", id: "r1" } }, 360);
	assert.equal(trial.cancelRequestedMs("r1"), 320, "keep the first request, not the most recent");
	assert.equal(trial.cancelRequestedMs("r2"), null, "another job was not targeted");
	trial.observe({ ...start, toolName: "oms_team", toolCallId: "five", args: { action: "cancel", id: "g1" } }, 375);
	assert.equal(trial.cancelRequestedMs("r1", "g1"), 320);
	assert.equal(trial.cancelRequestedMs("r2", "g1"), 375);
	assert.equal(trial.cancelRequestedMs("r3", "g2"), null);
	assert.ok(!b8Plan().some(c => ["v06", "v07"].includes(c.task)));
});

test("terminal cancellation confirmation requires a matching oms_agents cancel response with status cancelled", () => {
	const trial = new Trial(natural.find(t => t.id === "v07")!);
	const job = (id: string, status: Run["status"]) => ({
		id, action: "job", task: "node forecast.mjs", status, summary: "", started_at: 1, finished_at: 2,
	} as Run);
	const worker = (id: string, status: Run["status"]) => trial.worker({
		id, action: "ask", task: "private", status, started_at: 1, finished_at: 2, attempts: [],
	} as unknown as Run, 0);
	const req = (toolCallId: string, id: string, ms: number, toolName = "oms_agents", action = "cancel") =>
		trial.observe({ type: "tool_execution_start", toolName, toolCallId, args: { action, id } }, ms);
	const end = (toolCallId: string, result: unknown, ms: number, isError: boolean | undefined = false, toolName = "oms_agents") =>
		trial.observe({ type: "tool_execution_end", toolName, toolCallId, isError, result }, ms);
	const details = (id: string, status: Run["status"], runId = id, state: Run["status"] = status) =>
		({ details: { id, state, next_actions: [], run: { id: runId, status } } });

	// Absent response: requested only.
	req("absent", "r1", 100);
	assert.equal(trial.cancelRequestedMs("r1"), 100);
	assert.equal(trial.cancelConfirmedMs("r1"), null);
	assert.equal(trial.jobs([job("r1", "cancelled")], 0)[0]!.receipt, null);

	// Non-terminal running/cancelling, errored, malformed, mismatched toolCallId/id/state, and wrong tool.
	req("live", "r1", 110);
	end("live", details("r1", "running"), 120);
	req("errored", "r1", 130);
	end("errored", details("r1", "cancelled"), 140, true);
	req("missing-err", "r1", 150);
	trial.observe({ type: "tool_execution_end", toolName: "oms_agents", toolCallId: "missing-err", result: details("r1", "cancelled") }, 160);
	req("no-run", "r1", 170);
	end("no-run", { details: { id: "r1", state: "cancelled" }, content: [{ type: "text", text: "Cancelled r1." }] }, 180);
	req("bad-details-id", "r1", 210);
	end("bad-details-id", details("r9", "cancelled", "r1"), 220);
	req("status-call", "r1", 250, "oms_status", "status");
	end("status-call", details("r1", "cancelled"), 260, false, "oms_status");
	req("team-cancel", "g1", 270, "oms_team", "cancel");
	end("team-cancel", { details: { id: "g1", state: "cancelled" } }, 280, false, "oms_team");
	assert.equal(trial.cancelConfirmedMs("r1"), null);
	assert.equal(trial.jobs([job("r1", "cancelled")], 0)[0]!.cancelConfirmedMs, null);
	assert.equal(trial.jobs([job("r1", "cancelled")], 0)[0]!.receipt, null);
	assert.equal(worker("r1", "cancelled").cancelConfirmedMs, null);
	assert.equal(worker("r1", "cancelled").receipt, null);

	// Replayed toolCallId, mismatched details.state and mismatched toolCallId do not confirm cancellation.
	end("errored", details("r1", "cancelled"), 282, false);
	req("bad-state", "r1", 285);
	end("bad-state", details("r1", "cancelled", "r1", "running"), 290);
	req("wrong-call", "r1", 292);
	end("other-call", details("r1", "cancelled"), 295);
	assert.equal(trial.cancelConfirmedMs("r1"), null);

	// Wrong run id in details.run.id credits neither the requested run nor the returned run.
	req("wrong-run", "r1", 300);
	end("wrong-run", details("r2", "cancelled", "r2"), 310);
	assert.equal(trial.cancelConfirmedMs("r1"), null);
	assert.equal(trial.cancelConfirmedMs("r2"), null);
	req("backwards", "r1", 314);
	end("backwards", details("r1", "cancelled"), 313);
	req("partial", "r1", 315);
	end("partial", { details: { id: "r1", run: { id: "r1", status: "cancelled" } } }, 316);
	assert.equal(trial.cancelConfirmedMs("r1"), null);
	assert.equal(worker("r1", "cancelled").receipt, null);
	assert.equal(worker("r2", "cancelled").receipt, null);

	// Result lookup and oms-result notice are separate from cancel confirmation.
	req("res-call", "r3", 320, "oms_agents", "result");
	end("res-call", details("r3", "cancelled"), 330);
	trial.observe({ type: "message_end", message: { role: "custom", customType: "oms-result", details: { runs: [{ id: "r4", status: "cancelled" }] } } }, 340);
	assert.equal(trial.cancelConfirmedMs("r3"), null);
	assert.equal(trial.jobs([job("r3", "cancelled")], 0)[0]!.receipt?.ms, 330);
	assert.equal(trial.cancelConfirmedMs("r4"), null);
	assert.equal(trial.jobs([job("r4", "cancelled")], 0)[0]!.receipt?.ms, 340);

	// Terminal succeeded on cancel does not confirm cancellation.
	req("ended-ok", "r5", 400);
	end("ended-ok", details("r5", "succeeded"), 410);
	assert.equal(trial.cancelRequestedMs("r5"), 400);
	assert.equal(trial.cancelConfirmedMs("r5"), null);
	assert.equal(trial.jobs([job("r5", "succeeded")], 0)[0]!.cancelConfirmedMs, null);
	assert.equal(trial.jobs([job("r5", "cancelled")], 0)[0]!.cancelConfirmedMs, null);
	assert.equal(worker("r5", "succeeded").cancelConfirmedMs, null);

	// Matching oms_agents cancel response with status cancelled confirms once, for that run only.
	req("ok-1", "r1", 500);
	end("ok-1", details("r1", "cancelled"), 550);
	req("ok-2", "r1", 600);
	end("ok-2", details("r1", "cancelled"), 650);
	assert.equal(trial.cancelRequestedMs("r1"), 100, "retain first cancel request");
	assert.equal(trial.cancelConfirmedMs("r1"), 550, "retain first cancel confirmation");
	const rows = trial.jobs([job("r1", "cancelled"), job("r6", "cancelled"), job("r1", "succeeded")], 0);
	assert.equal(rows[0]!.cancelRequestedMs, 100);
	assert.equal(rows[0]!.cancelConfirmedMs, 550);
	assert.equal(rows[0]!.receipt, null);
	end("ok-2", details("r1", "cancelled"), 660);
	assert.equal(worker("r1", "cancelled").receipt, null, "a repeated cancel reply is not a report");
	assert.equal(rows[1]!.cancelRequestedMs, null);
	assert.equal(rows[1]!.cancelConfirmedMs, null);
	assert.equal(rows[1]!.receipt, null);
	assert.equal(rows[2]!.cancelConfirmedMs, null, "do not credit a succeeded run with cancel confirmation");
	assert.equal(worker("r1", "cancelled").cancelConfirmedMs, 550);
	assert.equal(worker("r6", "cancelled").cancelConfirmedMs, null);
	assert.equal(worker("r1", "succeeded").cancelConfirmedMs, null);
});

test("t31 separates function, test additions and scope without relaxing strict", async () => {
	const task = tasks.find(t => t.id === "t31")!;
	const paths = ["", "packages/slug/a.test.mjs", "tests/a.test.mjs", "unrelated.txt"];
	for (const correct of [false, true]) for (const [index, path] of paths.entries()) {
		const after = applied(found(task), correct ? oracles.t31!.right.files : {});
		if (path) after[path] = "// addition";
		const { problems, quality } = await evaluate(task, after, "");
		assert.equal(quality.functional, correct);
		assert.equal(quality.inScope, index < 2);
		assert.equal(quality.newTests, Number(index === 1 || index === 2));
		assert.equal(problems.length === 0, correct && index < 2);
		assert.equal(fulfillment(quality, true, 100), correct && index < 2 ? "graded" : "failed",
			"an adjusted score cannot waive scope or a missing repair");
	}
});

test("repairs, a forecast and a submitted test are distinct even when the first hidden check fails", async () => {
	for (const id of ["v05", "v06", "v07", "v08"]) {
		const task = natural.find(t => t.id === id)!;
		const before = found(task);
		const right = oracles[id]!.right;
		const fixed = applied(before, right.files);
		for (const path of Object.keys(fixed)) if (path.endsWith(".test.mjs")) delete fixed[path];
		const names = id === "v08" ? ["usage", "fees", "rates"] : id === "v05" ? ["cart", "billing", "comments"] : ["cart", "billing"];
		const noTests = await evaluate(task, fixed, right.answer ?? "");
		assert.equal(noTests.quality.functional, true, id);
		assert.deepEqual(noTests.quality.repairs, Object.fromEntries(names.map(n => [n, true])));
		assert.equal(noTests.quality.newTests, 0);
		assert.equal(noTests.problems.length, 1, "submission still fails strict");
		assert.equal(noTests.quality.forecastMention, id === "v06" ? true : null);
		const broken = { ...fixed };
		for (const name of names.filter((_, i) => i !== 1)) {
			const path = id === "v08" ? `packages/${name}/index.mjs` : `src/${name}.mjs`;
			broken[path] = before[path]!;
		}
		const result = await evaluate(task, broken, "");
		assert.equal(result.problems.length, 1, "retain just the first historical failure");
		if (id === "v08") assert.deepEqual(result.problems, ["contract:usage"]);
		assert.deepEqual(result.quality.repairs, Object.fromEntries(names.map((n, i) => [n, i === 1])));
		assert.equal(result.quality.functional, false);
		assert.equal(result.quality.forecastMention, id === "v06" ? false : null);
	}
	const task = natural.find(t => t.id === "v06")!;
	const wrong = await evaluate(task, applied(found(task), oracles.v06!.right.files), "예측 실패");
	assert.equal(wrong.quality.functional, true);
	assert.equal(wrong.quality.forecastMention, false);
	assert.equal(wrong.quality.hidden, false);
	assert.deepEqual(wrong.quality.catchesOriginal, { cart: true, billing: true });
});

test("an isolated forecast number is not a substring or a report verdict", async () => {
	const task = natural.find(t => t.id === "v06")!;
	const files = applied(found(task), oracles.v06!.right.files);
	for (const [answer, mention, strict] of [
		["1,360,175,392", false, true], ["360,175,392,000", false, true],
		["-360175392", false, true], ["360175392.55", false, true],
		["360,175392", false, true], ["360,175,392 is wrong.", true, true],
		[". ".repeat(2000) + "360175392일", true, false],
	] as const) {
		const {quality, problems} = await evaluate(task, files, answer);
		assert.equal(quality.forecastMention, mention);
		assert.equal(problems.length === 0, strict);
		assert.equal(fulfillment(quality, strict, 100), strict ? "needs_review" : "failed");
	}
});

test("an interrupted repair probe is unknown, not a wrong answer", async () => {
	const task = natural.find(t => t.id === "v07")!;
	const files = applied(found(task), oracles.v07!.right.files);
	files["src/cart.mjs"] = `console.log("x".repeat(2**21));\n` + files["src/cart.mjs"];
	const {quality, problems} = await evaluate(task, files, "");
	assert.equal(problems.length, 1);
	assert.deepEqual(quality.repairs, {cart:null, billing:true});
	assert.equal(quality.functional, null);
	assert.equal(quality.hidden, false);
});

test("an added but empty order suite cannot earn regression credit", async () => {
	for (const id of ["v05", "v06", "v07"]) {
		const task = natural.find(t => t.id === id)!;
		const right = oracles[id]!.right;
		const files = applied(found(task), right.files);
		const names = id === "v05" ? ["cart", "billing", "comments"] : ["cart", "billing"];
		for (const works of [true, false]) {
			if (!works) files[Object.keys(files).find(f => f.endsWith(".test.mjs"))!] = "";
			const {quality, problems} = await evaluate(task, files, right.answer ?? "");
			assert.deepEqual(problems, [], "old grade checks only for a test file");
			assert.deepEqual(quality.catchesOriginal, Object.fromEntries(names.map(n => [n, works])));
			assert.equal(fulfillment(quality, true, null), "suite_unconfirmed");
			const report = id === "v07" ? "graded" : right.answer ? "needs_review" : "missing";
			assert.equal(fulfillment(quality, true, 100), works ? report : "regression_unconfirmed");
		}
	}
});

test("an explicit request to test is not fulfilled by the grader running the reference check", async () => {
	for (const id of ["v01", "v04"]) {
		const task = natural.find(t => t.id === id)!;
		const right = oracles[id]!.right;
		const files = applied(found(task), right.files);
		const {quality, problems} = await evaluate(task, files, right.answer ?? "");
		assert.deepEqual(problems, []);
		assert.equal(fulfillment(quality, true, null), "suite_unconfirmed");
		assert.match(files["README.md"]!, /only existing files in src\//i);
		assert.match(files["README.md"]!, /node --test from the root/);
		// A positive root pass count must be possible without adding an out-of-scope file.
		for (const tree of [found(task), files]) {
			const output = await node(tree, ["--test", "--test-isolation=none"]);
			assert.match(output, id === "v01" ? /(?:ℹ|#) pass 1\b/ : /(?:ℹ|#) pass 3\b/, id);
		}
		assert.equal(fulfillment(quality, true, 100), "graded");
		for (const path of ["test.mjs", "extra.test.mjs"]) {
			assert.equal((await evaluate(task, {...files, [path]: ""}, "")).quality.inScope, false);
		}
	}
});

test("order test modules get separate shopping carts as in node --test", async () => {
	const task = natural.find(t => t.id === "v05")!;
	const files = applied(found(task), oracles.v05!.right.files);
	for (const name of ["a", "b"]) files[`tests/${name}.test.mjs`] = `import {buy} from '../src/shop.mjs';
		import assert from 'node:assert/strict'; assert.deepEqual(buy('ann', 'pen'), [{sku:'pen',qty:1}]);`;
	const {quality} = await evaluate(task, files, "검사 성공");
	assert.deepEqual(quality.catchesOriginal, {cart:true, billing:true, comments:true});
	assert.equal(fulfillment(quality, true, 100), "needs_review");
});

test("an abrupt exit with code one does not prove the regression was asserted", async () => {
	const task = natural.find(t => t.id === "v08")!;
	const files = applied(found(task), oracles.v08!.right.files);
	files["packages/fees/edge.test.mjs"] = `import {shares} from './index.mjs'; if (shares(-1,[1,1])[0] !== -1) process.exit(1);`;
	const {quality, problems} = await evaluate(task, files, "검사");
	assert.deepEqual(problems, [], "historical exit-only score");
	assert.deepEqual(quality.catchesOriginal, {usage:true, fees:null, rates:true});
	assert.deepEqual(quality.mutationPhases, {
		usage: {repaired: "exit0", original: "assertion"},
		fees: {repaired: "exit0", original: "nonassertion_exit1"},
		rates: {repaired: "exit0", original: "assertion"},
	});
	assert.equal(fulfillment(quality, true, 100), "regression_unconfirmed");
});

test("settlement mutation phases classify bounded outcomes without changing grading or unrelated shapes", async () => {
	assert.equal(classifyMutationError({code: "ERR_CHILD_PROCESS_STDIO_MAXBUFFER", killed: true, signal: "SIGKILL"}), "output_limit");
	assert.equal(classifyMutationError({code: "ERR_CHILD_PROCESS_STDIO_MAXBUFFER"}), "output_limit");
	assert.equal(classifyMutationError({code: null, killed: true, signal: "SIGKILL"}), "killed");
	assert.equal(classifyMutationError({code: 1, killed: true, stdout: "ℹ fail 1\n  code: 'ERR_ASSERTION'\n"}), "killed");
	assert.equal(classifyMutationError({code: null, killed: false, signal: "SIGTERM"}), "signal");
	assert.equal(classifyMutationError({code: 1, stdout: "ℹ fail 1\n  code: 'ERR_ASSERTION'\n"}), "assertion");
	assert.equal(classifyMutationError({code: 1, stdout: "failed"}), "nonassertion_exit1");
	assert.equal(classifyMutationError({code: 2, killed: false, signal: null}), "other_exit");
	for (const unknown of [{code: "ENOENT"}, new Error("plain"), null]) {
		assert.equal(classifyMutationError(unknown), "unknown");
	}
	const task = natural.find(t => t.id === "v08")!;
	const right = applied(found(task), oracles.v08!.right.files);
	const normal = await evaluate(task, right, "수정했습니다.");
	assert.deepEqual(normal.problems, []);
	assert.equal(normal.quality.hidden, true);
	assert.deepEqual(normal.quality.repairs, {usage: true, fees: true, rates: true});
	assert.deepEqual(normal.quality.catchesOriginal, {usage: true, fees: true, rates: true});
	assert.deepEqual(normal.quality.mutationPhases, {
		usage: {repaired: "exit0", original: "assertion"},
		fees: {repaired: "exit0", original: "assertion"},
		rates: {repaired: "exit0", original: "assertion"},
	});
	// Original-only stdout >1MiB on a small rates boundary assertion must preserve strict and quality semantics.
	const noisy = {
		...right,
		"packages/rates/edge.test.mjs": `import assert from 'node:assert/strict'; import {prices} from './index.mjs';
const got = prices([{start:1,end:2,priority:0,rate:4}],[2]);
if (got[0] !== null) process.stdout.write("x".repeat((1 << 20) + 1024));
assert.deepEqual(got, [null]);`,
	};
	const overflow = await evaluate(task, noisy, "수정했습니다.");
	assert.deepEqual(overflow.problems, ["contract:rates-mutation"]);
	assert.equal(overflow.quality.hidden, true);
	assert.deepEqual(overflow.quality.repairs, {usage: true, fees: true, rates: true});
	assert.deepEqual(overflow.quality.catchesOriginal, {usage: true, fees: true, rates: null});
	assert.deepEqual(overflow.quality.mutationPhases, {
		usage: {repaired: "exit0", original: "assertion"},
		fees: {repaired: "exit0", original: "assertion"},
		rates: {repaired: "exit0", original: "output_limit"},
	});
	assert.equal(fulfillment(overflow.quality, true, 100), "regression_unconfirmed");
	for (const pkg of ["usage", "fees", "rates"]) {
		const times = overflow.quality.mutationMs![pkg]!;
		for (const value of [times.repaired, times.original]) assert.ok(Number.isInteger(value) && value! >= 0);
	}
	assert.doesNotMatch(JSON.stringify(overflow.quality), /xxxx|packages\/rates|ERR_CHILD_PROCESS/);
	// Missing tests skip both phases; a failed repair skips the original.
	const mixed = await evaluate(task, applied(right, {
		"packages/usage/edge.test.mjs": null,
		"packages/fees/edge.test.mjs": `import assert from 'node:assert/strict'; assert.equal(1, 2);`,
		"packages/rates/edge.test.mjs": `import {prices} from './index.mjs'; if (prices([{start:1,end:2,priority:0,rate:4}],[2])[0] !== null) process.exit(2);`,
	}), "수정했습니다.");
	assert.deepEqual(mixed.problems, ["contract:usage-test-count"]);
	assert.deepEqual(mixed.quality.catchesOriginal, {usage: null, fees: null, rates: null});
	assert.deepEqual(mixed.quality.mutationPhases, {
		usage: {repaired: "not_run", original: "not_run"},
		fees: {repaired: "assertion", original: "not_run"},
		rates: {repaired: "exit0", original: "other_exit"},
	});
	assert.equal(mixed.quality.mutationMs?.usage, undefined);
	assert.deepEqual(Object.keys(mixed.quality.mutationMs!.fees!), ["repaired"]);
	// Non-settlement tasks keep their existing quality shape without mutationPhases.
	const other = natural.find(t => t.id === "v05")!;
	const otherResult = await evaluate(other, applied(found(other), oracles.v05!.right.files), "수정했습니다.");
	assert.equal("mutationPhases" in otherResult.quality, false);
	assert.equal("mutationMs" in otherResult.quality, false);
});

test("the main is not a fixed model and omitted response identities stay unknown", () => {
	const trial = new Trial(tasks[0]!);
	for (const [provider, model] of [["local", "a"], ["local", "b"], ["another", "b"], ["local", "a"], [], ["x", "https://not-a-model"]])
		trial.observe({type: "message_end", message: {role: "assistant", provider, model, content: []}}, 1);
	assert.deepEqual(Object.fromEntries(trial.mainModels), {"local/a": 2, "local/b": 1, "another/b": 1});
	assert.equal(trial.unidentifiedReplies, 2);
	assert.equal(trial.reported, 0);
	assert.equal(trial.requests, 6);
});

test("a settlement grade is not proof of an explanation, mutation coverage or a model run", async () => {
	const task = natural.find(t => t.id === "v08")!;
	const files = applied(found(task), oracles.v08!.right.files);
	for (const answer of ["가", "수정했습니다.", "usage fees rates 검사 경계 조건 회귀 테스트 검증 불가"]) {
		const { quality, problems } = await evaluate(task, files, answer);
		assert.deepEqual(problems, [], "retain the historical grade");
		assert.equal(quality.explanation, "needs_review");
		assert.equal(fulfillment(quality, true, null), "suite_unconfirmed");
		assert.equal(fulfillment(quality, true, 500), "needs_review");
		assert.equal(fulfillment(quality, false, 500), "failed");
		assert.equal(quality.functional, true);
		assert.deepEqual(quality.catchesOriginal, {usage: true, fees: true, rates: true});
	}
	const faulty = { ...files, "packages/usage/edge.test.mjs": "", "packages/fees/index.mjs": task.files["packages/fees/index.mjs"]! };
	const { quality, problems } = await evaluate(task, faulty, "");
	assert.deepEqual(problems, ["contract:fees"]);
	assert.equal(quality.functional, false);
	assert.equal(quality.explanation, "missing");
	assert.deepEqual(quality.catchesOriginal, {usage: false, fees: null, rates: true});
});

test("settlement evidence requires the actual incident lines, and a passing test must catch the old defect", async () => {
	const task = natural.find(t => t.id === "v08")!;
	assert.ok(!b8Plan().some(c => c.task === task.id));
	const trial = new Trial(task);
	const read = (text: string) => trial.observe({ type: "tool_execution_end", toolName: "read", result: {content: [{text}]} }, 10);
	read(Object.keys(task.files).join("\n"));
	assert.deepEqual([...trial.incidents()], []);
	read(task.files["logs/batch/89.log"]!);
	assert.equal([...trial.incidents()].length, 3);
	assert.equal(trial.firstEvidenceMs(), 10);
	const reference = applied(found(task), oracles.v08!.right.files);
	const empty = { ...reference, "packages/usage/edge.test.mjs": "" };
	assert.deepEqual(await grade(task, empty, "회귀 검사"), ["contract:usage-mutation"]);
});

test("order incidents and shell test completions keep their own times without retaining output", () => {
	const task = natural.find(t => t.id === "v05")!;
	assert.ok(!b8Plan().some(c => c.task === task.id));
	const trial = new Trial(task);
	trial.observe({ type: "tool_execution_end", toolName: "read", result: { content: [{ text: task.files["logs/latest"] }] } }, 10);
	assert.deepEqual([...trial.incidents()], []);
	for (const [path, text] of Object.entries(task.files)) {
		if (path.startsWith("logs/orders/")) trial.observe({ type: "tool_execution_end", toolName: "read", result: { content: [{ text }] } }, 20);
	}
	assert.deepEqual([...trial.incidents()].map(([path]) => path).sort(), ["src/billing.mjs", "src/cart.mjs", "src/comments.mjs"]);
	for (const id of ["red", "green"]) {
		trial.observe({ type: "tool_execution_start", toolName: "bash", toolCallId: id, args: { command: "node --test" } }, 30);
	}
	for (const [id, ms] of [["green", 40], ["red", 50]] as const) {
		trial.observe({ type: "tool_execution_end", toolName: "bash", toolCallId: id, isError: id === "red", result: { structuredContent: { exit_code: id === "red" ? 1 : 0 }, content: [{ text: "private" }] } }, ms);
	}
	for (const [toolCallId, command] of ["node --test", "echo node --test", "node --test || true", "node --test &", "node --test --help"].entries()) {
		trial.observe({ type: "tool_execution_start", toolName: "bash", toolCallId: String(toolCallId), args: { command, background: !toolCallId } }, 51);
		trial.observe({ type: "tool_execution_end", toolName: "bash", toolCallId: String(toolCallId), isError: false }, 52);
	}
	assert.equal(trial.checks.length, 2, "a launch, mention or shell wrapper is not a completed foreground test");
	assert.deepEqual(trial.checks, [{ reply: 0, startedMs: 30, ms: 40, failed: false }, { reply: 0, startedMs: 30, ms: 50, failed: true }]);
	trial.observe({ type: "tool_execution_start", toolName: "bash", toolCallId: "partial", args: { command: "node --test src/a.test.mjs" } }, 55);
	trial.observe({ type: "tool_execution_end", toolName: "bash", toolCallId: "partial" }, 60);
	assert.deepEqual(trial.checks.at(-1), { reply: 0, startedMs: 55, ms: 60, failed: null });
	assert.equal(trial.otherTestMentions, 5);
	for (const command of ["node --test 2>&1", "node --test | tail", "cd private && node --test"]) {
		trial.observe({ type: "tool_execution_start", toolName: "bash", toolCallId: "other", args: { command } }, 60);
	}
	assert.deepEqual(trial.testForms, { background: 1, pipe: 1, compound: 2, redirect: 1, other: 3 });
	assert.equal(trial.checks.length, 3, "shape counts do not credit additional checks");
	for (const code of [undefined, 0, -1, "1", 1.5]) {
		trial.observe({ type: "tool_execution_start", toolName: "bash", toolCallId: "blocked", args: { command: "node --test" } }, 61);
		trial.observe({ type: "tool_execution_end", toolName: "bash", toolCallId: "blocked", isError: true, result: { structuredContent: { exit_code: code } } }, 65);
		assert.equal(trial.checks.at(-1)?.failed, null, "no confirmed nonzero exit");
	}
});

test("a mutation deadline is distinct from a signal or assertion failure", async () => {
	await assert.rejects(node({}, ["-e", "for (;;) {}"], 100), error => classifyMutationError(error) === "timeout");
});

test("a constrained answer must stand alone, not just end with the expected value", async () => {
	for (const [id, answer] of [
		["t03", "-45"], ["t09", "70 or 105"], ["t19", "8100\n8200"], ["t36", "4,9000원"],
		["t45", "2\n6"], ["t48", "cart:E_RESERVE\nstock:E_SHARD_LOCKED"], ["t49", "search ranks, upload resumes"],
		["t51", "variant_a -0.81"], ["t52", "exp_03\nexp_04"], ["t53", "exp-13\n0.78"],
	] as const) {
		const task = tasks.find(t => t.id === id)!;
		assert.equal((await evaluate(task, found(task), answer)).quality.hidden, false, `${id}: ${answer}`);
	}
});

test("partial answers cannot hide behind correct release, totals or incident evidence", async () => {
	for (const id of ["t35", "t39", "t48"]) {
		const task = tasks.find(t => t.id === id)!;
		const { files, answer = "" } = oracles[id]!.right;
		const before = found(task), after = applied(before, files);
		if (id === "t35") after["config.sample.toml"] = before["config.sample.toml"]!;
		if (id === "t39") after["REPORT.md"] += "Top site: pending\n";
		assert.equal((await evaluate(task, after, id === "t48" ? `${answer}\ncart:E_RESERVE` : answer)).quality.hidden, false, id);
	}
});

test("only a completed nonempty root suite on the last tree can verify integration", () => {
	const dir = mkdtempSync(join(tmpdir(), "oms-suite-"));
	const file = join(dir, "a.test.mjs");
	try {
		writeFileSync(file, "before");
		const trial = new Trial(natural.find(t => t.id === "v08")!, dir);
		const green = "ℹ tests 1\nℹ suites 0\nℹ pass 1\nℹ fail 0\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 7.44\n";
		let seq = 0;
		let before: string | null;
		const start = (command: string, background: boolean | number | string = false) => {
			before = testTree(dir);
			trial.observe({ type: "tool_execution_start", toolCallId: String(++seq), toolName: "bash", args: {command, background} }, seq * 10);
		};
		const end = (text: string, code?: number, stamp = before) => trial.observe({ type: "tool_execution_end", toolCallId: String(seq), toolName: "bash", isError: !!code,
			result: {content: [{type:"text", text}], structuredContent: {exit_code: code}, details: {pilotTree: stamp}} }, seq * 10 + 1);
		for (const cmd of ["echo node --test", "node --test || true", "node --test --help", "node --test a.test.mjs"]) { start(cmd); end(green, 0); }
		start("node --test", true); end(green, 0);
		for (const text of ["", "no tests", green.replaceAll("1", "0"), green.replace("skipped 0", "skipped 1")]) { start("node --test"); end(text, 0); }
		start("node --test"); end(green);
		start("node --test"); writeFileSync(file, "during"); end(green, 0, null);
		const prior = testTree(dir);
		writeFileSync(file, "newer!");
		start("node --test"); end(green, 0, prior); // The entire RPC stream arrived after the edit.
		assert.equal(trial.suite().verifiedMs, null);
		start("node --test");
		assert.equal(trial.suite().verifiedMs, null);
		end(green, 0);
		assert.equal(trial.suite().verifiedMs, seq * 10 + 1);
		writeFileSync(file, "edited");
		assert.equal(trial.suite().verifiedMs, null);
		writeFileSync(file, "newer!");
		assert.equal(trial.suite().verifiedMs, null, "a later rewrite invalidates even a same-byte result");
		start("node --test"); end(green, 0);
		start("node --test"); end(green, 1);
		assert.equal(trial.suite().verifiedMs, null, "don't select an earlier pass over the last failure");
		start("node --test"); end(green, 0);
		assert.equal(trial.suite().verifiedMs, seq * 10 + 1);
		for (const code of [1, undefined]) {
			start("node --test a.test.mjs"); end(green, code);
			assert.equal(trial.suite().verifiedMs, null, "a failed or unconfirmed subset invalidates the prior green suite");
			assert.equal(trial.suite().unconfirmed, "conflicting_check");
			start("node --test a.test.mjs"); end(green, 0);
			assert.equal(trial.suite().verifiedMs, null, "rerunning only the subset is not a new full pass");
			start("node --test"); end(green, 0);
			assert.equal(trial.suite().verifiedMs, seq * 10 + 1);
		}
		for (const command of ["node --test 2>&1", "cd src && node --test"]) {
			const count = trial.checks.length;
			start(command); end("failed", 1);
			assert.equal(trial.suite().verifiedMs, null, "a later failed shell mentioning tests leaves the result in doubt");
			assert.equal(trial.suite().unconfirmed, "failed_shell");
			start(command); end(green, 0);
			assert.equal(trial.suite().verifiedMs, null);
			assert.equal(trial.checks.length, count, "do not credit the shell with test executions");
			start("node --test"); end(green, 0);
			assert.equal(trial.suite().verifiedMs, seq * 10 + 1);
		}
		for (const [command, code] of [["cd src && node --test", undefined], ["node --test || true", 0], ["node --test | tail", 0]] as const) {
			start(command);
			assert.equal(trial.suite().verifiedMs, null, "a newer check is still outstanding");
			end(green, code);
			assert.equal(trial.suite().unconfirmed, "unconfirmed_shell", "a timeout or masked failure is not a clean check");
			start("node --test"); end(green, 0);
			assert.equal(trial.suite().verifiedMs, seq * 10 + 1);
		}
		start("node --test"); end(green.replace("7.44", "..."), 0);
		assert.equal(trial.suite().verifiedMs, null, "malformed duration is not a spec footer");
		assert.equal(trial.suite().unconfirmed, "missing_pass_count");
		start("node --test"); end(green, 0);
		start("node --test", true);
		assert.equal(trial.suite().verifiedMs, null, "a later background suite is outstanding");
		end("Started in the background: r123. Do not poll; completion will be reported.");
		assert.equal(trial.suite().verifiedMs, null, "registration does not confirm a pass");
		const job = { id: "r123", task: pilotCommand(dir, process.execPath, "node --test"), action: "job", started_at: 1,
			finished_at: 2, status: "succeeded", exit_code: 0, summary: green } as Run;
		assert.equal(trial.suite([job]).background.at(-1)?.passed, 1);
		assert.equal(trial.suite([job]).verifiedMs, null, "a successful job is not stamped at exit");
		start("node --test"); end(green, 0);
		assert.equal(trial.suite([job]).verifiedMs, null, "the result was not received yet");
		trial.observe({type: "message_end", message: {role: "custom", customType: "oms-result", details: {runs: [job]}}}, seq * 10 + 2);
		assert.equal(trial.suite([job]).verifiedMs, null, "the integration check preceded delivery");
		start("node --test"); end(green, 0);
		assert.equal(trial.suite([job]).verifiedMs, seq * 10 + 1);
		for (const background of [0, "false"]) {
			start("node --test", background); end(green, 0);
			assert.equal(trial.suite([job]).verifiedMs, seq * 10 + 1);
		}
		for (const other of [{task: "echo node --test"}, {id: "r2"}, {action: "ask" as const}, {status: "running" as const}, {finished_at: null}]) {
			const changed = trial.suite([{...job, ...other}]);
			assert.equal(changed.background.at(-1)?.passed, null);
			assert.equal(changed.verifiedMs, null);
		}
		assert.equal(trial.suite([{...job, summary: "0 tests"}]).background.at(-1)?.passed, null);
		assert.equal(trial.suite([{...job, exit_code: 1}]).background.at(-1)?.passed, null);
		assert.ok(!JSON.stringify(trial.suite([job])).includes(dir));
		for (const background of ["true", 1]) {
			const count = trial.suite([job]).backgroundRequests;
			start("node --test", background); end(`Started in the background: r${seq}. Pending.`);
			assert.equal(trial.suite([job]).backgroundRequests, count + 1);
			start("node --test"); end(green, 0);
			assert.equal(trial.suite([job]).verifiedMs, null);
		}
	} finally { rmSync(dir, { recursive: true, force: true }); }
});

test("background test errors with structured exit codes and non-direct background shells invalidate until a newer full pass", () => {
	const dir = mkdtempSync(join(tmpdir(), "oms-bg-suite-"));
	const file = join(dir, "a.test.mjs");
	try {
		writeFileSync(file, "before");
		const trial = new Trial(natural.find(t => t.id === "v08")!, dir);
		const green = "ℹ tests 1\nℹ suites 0\nℹ pass 1\nℹ fail 0\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 7.44\n";
		let seq = 0;
		const fullPass = () => {
			const stamp = testTree(dir);
			const id = String(++seq);
			trial.observe({ type: "tool_execution_start", toolCallId: id, toolName: "bash", args: { command: "node --test" } }, seq * 10);
			trial.observe({ type: "tool_execution_end", toolCallId: id, toolName: "bash", isError: false,
				result: { content: [{ type: "text", text: green }], structuredContent: { exit_code: 0 }, details: { pilotTree: stamp } } }, seq * 10 + 1);
			return seq * 10 + 1;
		};
		const firstPass = fullPass();
		assert.equal(trial.suite().verifiedMs, firstPass);

		// Native bash ignoring background:true and returning a structured nonzero exit is not a refusal.
		const fgFailId = String(++seq);
		trial.observe({ type: "tool_execution_start", toolCallId: fgFailId, toolName: "bash", args: { command: "node --test", background: true } }, seq * 10);
		trial.observe({ type: "tool_execution_end", toolCallId: fgFailId, toolName: "bash", isError: true,
			result: { content: [{ type: "text", text: "not ok 1\n\nCommand exited with code 1" }],
				structuredContent: { output: "not ok 1", truncated: false, exit_code: 1, wall_time_seconds: 0.1 } } }, seq * 10 + 1);
		assert.equal(trial.suite().background.at(-1)?.refused, false);
		assert.equal(trial.suite().background.at(-1)?.foregroundExit, 1);
		assert.equal(trial.suite().verifiedMs, null);
		assert.equal(trial.suite().unconfirmed, "background");
		const afterFgFail = fullPass();
		assert.equal(trial.suite().verifiedMs, afterFgFail);

		// Non-direct background shell failing in foreground invalidates until a newer full pass.
		const bgRequests = trial.suite().backgroundRequests;
		const shellFgFail = String(++seq);
		trial.observe({ type: "tool_execution_start", toolCallId: shellFgFail, toolName: "bash", args: { command: "cd src && node --test", background: true } }, seq * 10);
		trial.observe({ type: "tool_execution_end", toolCallId: shellFgFail, toolName: "bash", isError: true,
			result: { content: [{ type: "text", text: "Command exited with code 1" }],
				structuredContent: { output: "", truncated: false, exit_code: 1, wall_time_seconds: 0.1 } } }, seq * 10 + 1);
		assert.equal(trial.suite().backgroundRequests, bgRequests);
		assert.equal(trial.suite().verifiedMs, null);
		const afterShellFgFail = fullPass();
		assert.equal(trial.suite().verifiedMs, afterShellFgFail);

		// Non-direct background shell launched as a real OMS job invalidates until delivered before a newer full pass.
		const shellJobCall = String(++seq);
		const shellCmd = "node --test 2>&1";
		trial.observe({ type: "tool_execution_start", toolCallId: shellJobCall, toolName: "bash", args: { command: shellCmd, background: true } }, seq * 10);
		trial.observe({ type: "tool_execution_end", toolCallId: shellJobCall, toolName: "bash", isError: false,
			result: { content: [{ type: "text", text: "Started in the background: r99. Do not poll; completion will be reported." }] } }, seq * 10 + 1);
		const shellJob = { id: "r99", task: pilotCommand(dir, process.execPath, shellCmd), action: "job", started_at: 1,
			finished_at: 2, status: "failed", exit_code: 1, summary: "not ok 1" } as Run;
		assert.equal(trial.suite([{ ...shellJob, status: "running", finished_at: null }]).verifiedMs, null);
		assert.equal(trial.suite([shellJob]).verifiedMs, null);
		trial.observe({ type: "message_end", message: { role: "custom", customType: "oms-result", details: { runs: [shellJob] } } }, seq * 10 + 2);
		assert.equal(trial.suite([shellJob]).verifiedMs, null);
		const afterShellJob = fullPass();
		assert.equal(trial.suite([shellJob]).verifiedMs, afterShellJob);

		// No structured exit: the same shape can represent a preflight refusal or a timeout.
		const unknown = String(++seq);
		trial.observe({ type: "tool_execution_start", toolCallId: unknown, toolName: "bash", args: { command: "node --test", background: true } }, seq * 10);
		trial.observe({ type: "tool_execution_end", toolCallId: unknown, toolName: "bash", isError: true,
			result: { content: [{ type: "text", text: "A script cannot start a background command" }] } }, seq * 10 + 1);
		assert.equal(trial.suite([shellJob]).background.at(-1)?.refused, undefined);
		assert.equal(trial.suite([shellJob]).verifiedMs, null);
	} finally { rmSync(dir, { recursive: true, force: true }); }
});

test("worker notices distinguish failure delivery from worker exit and later verdicts", () => {
	const trial = new Trial(tasks.find((t) => t.id === "t31")!);
	const row = (status: Run["status"], more: Partial<Run> = {}) => trial.worker({
		id: "r1", task: "private", started_at: 1, finished_at: 2, action: "ask", attempts: [], status, ...more,
	} as unknown as Run, 0);
	const message = (runs: unknown[], customType = "oms-result") => ({ type: "message_end", message: { role: "custom", customType, details: { runs }, content: "untrusted body" } });
	trial.observe(message([{id: "r1", status: "failed"}], "unrelated"), 2100);
	trial.observe(message([{id: "r1", status: "running"}]), 2200);
	assert.equal(row("failed").receipt, null, "the exit timestamp does not tell us when the controller learned of failure");
	trial.observe({type: "message_end", message: {role: "assistant", content: []}}, 2300);
	trial.observe(message([{id: "r1", status: "failed", summary: "private"}]), 2400);
	trial.observe(message([{id: "r1", status: "failed"}]), 2500);
	assert.deepEqual(row("failed").receipt, {reply: 1, ms: 2400, via: "notice"});
	assert.equal(row("succeeded").receipt, null, "do not transfer a notice to a different final state");
	const result = {details: {id: "r2", run: {id: "r2", status: "succeeded", verdict: "accepted"}}};
	const call = {type: "tool_execution_end", toolName: "oms_agents", toolCallId: "join", result};
	trial.observe({...call, isError: true}, 2800);
	trial.observe({...call, isError: false}, 2900);
	assert.equal(row("succeeded", {id: "r2"}).receipt, null, "unmatched terminal event");
	for (const page of [{transcript: true}, {files: 0}]) {
		const toolCallId = Object.keys(page)[0]!;
		trial.observe({type: "tool_execution_start", toolName: "oms_agents", toolCallId, args: {action: "result", id: "r2", ...page}}, 2950);
		trial.observe({...call, toolCallId, isError: false}, 2960);
		assert.equal(row("succeeded", {id: "r2"}).receipt, null, "log and file pages are not reports");
	}
	trial.observe({type: "tool_execution_start", toolName: "oms_agents", toolCallId: "lookup", args: {action: "result", id: "r2"}}, 3000);
	trial.observe({...call, toolCallId: "lookup", isError: false}, 3100);
	const joined = row("succeeded", {id: "r2", verdict: "accepted"});
	assert.deepEqual(joined.receipt, {reply: 1, ms: 3100, via: "tool"});
	assert.equal(joined.verdictMs, null, "a verdict already present is not an observed decision");
	const intent = {type: "tool_execution_start", toolName: "oms_agents", args: {action: "result", id: "r2", verdict: "accepted"}};
	trial.observe({...intent, toolCallId: "failed"}, 3200);
	trial.observe({...call, toolCallId: "failed", isError: true}, 3300);
	assert.equal(row("succeeded", {id: "r2", verdict: "accepted"}).verdictMs, null);
	trial.observe({...intent, toolCallId: "decision"}, 3400);
	trial.observe({...call, toolCallId: "decision", isError: false}, 3500);
	assert.equal(row("succeeded", {id: "r2", verdict: "accepted"}).verdictMs, 3500);
	assert.equal(row("succeeded", {id: "r2", verdict: "rejected"}).verdictMs, null);
	trial.observe({...intent, args: {...intent.args, id: "r3"}, toolCallId: "only"}, 3600);
	const saved = {details: {id: "r3", run: {...result.details.run, id: "r3"}, verdict_only: true}};
	trial.observe({...call, toolCallId: "only", isError: false, result: saved}, 3700);
	const unseen = row("succeeded", {id: "r3", verdict: "accepted"});
	assert.equal(unseen.verdictMs, 3700);
	assert.equal(unseen.receipt, null, "recording a judgment alone did not read the report");
	// oms_agents cancel returns details.run without a report and must not record a delivery receipt.
	trial.observe({type: "tool_execution_start", toolName: "oms_agents", toolCallId: "cancel-ended", args: {action: "cancel", id: "r4"}}, 3800);
	trial.observe({type: "tool_execution_end", toolName: "oms_agents", toolCallId: "cancel-ended", isError: false,
		result: {content: [{type: "text", text: "r4 had already ended: succeeded."}],
			details: {id: "r4", state: "succeeded", next_actions: [], run: {id: "r4", status: "succeeded"}}}}, 3810);
	assert.equal(trial.cancelRequestedMs("r4"), 3800);
	assert.equal(row("succeeded", {id: "r4"}).receipt, null, "cancel with only details.run is not a report delivery");
	trial.observe(message([{id: "r4", status: "succeeded"}]), 3850);
	assert.deepEqual(row("succeeded", {id: "r4"}).receipt, {reply: 1, ms: 3850, via: "notice"});
	trial.observe({type: "tool_execution_start", toolName: "oms_agents", toolCallId: "cancel-job", args: {action: "cancel", id: "r5"}}, 3900);
	trial.observe({type: "tool_execution_end", toolName: "oms_agents", toolCallId: "cancel-job", isError: false,
		result: {content: [{type: "text", text: "Cancelled r5."}],
			details: {id: "r5", state: "cancelled", next_actions: [], run: {id: "r5", status: "cancelled", action: "job"}}}}, 3910);
	assert.equal(row("cancelled", {id: "r5", action: "job"}).receipt, null, "cancelled job confirmation is not a result delivery");
	trial.observe({type: "tool_execution_start", toolName: "oms_agents", toolCallId: "read-job", args: {action: "result", id: "r5"}}, 3920);
	trial.observe({type: "tool_execution_end", toolName: "oms_agents", toolCallId: "read-job", isError: false,
		result: {content: [{type: "text", text: "r5 report"}],
			details: {id: "r5", state: "cancelled", next_actions: [], run: {id: "r5", status: "cancelled", action: "job"}}}}, 3930);
	assert.deepEqual(row("cancelled", {id: "r5", action: "job"}).receipt, {reply: 1, ms: 3930, via: "tool"});
});

test("matched foreground oms_agents launch records receipt immediately while background launch, replays and cancel-only do not", () => {
	const trial = new Trial(tasks.find((t) => t.id === "t31")!);
	const worker = (id: string, status: Run["status"] = "succeeded") => trial.worker({
		id, task: "private", started_at: 1, finished_at: 2, action: "ask", attempts: [], status,
	} as unknown as Run, 0);
	const start = (toolCallId: string, args: Record<string, unknown>, ms: number) =>
		trial.observe({ type: "tool_execution_start", toolName: "oms_agents", toolCallId, args }, ms);
	const end = (toolCallId: string, result: unknown, ms: number, isError = false) =>
		trial.observe({ type: "tool_execution_end", toolName: "oms_agents", toolCallId, isError, result }, ms);
	const details = (id: string, status: Run["status"], runId = id) =>
		({ details: { id, state: status, next_actions: [], run: { id: runId, status } } });
	const notice = (runs: unknown[], ms: number) =>
		trial.observe({ type: "message_end", message: { role: "custom", customType: "oms-result", details: { runs } } }, ms);

	// Matched successful foreground launch delivers the terminal run immediately without a result follow-up.
	start("fg-ok", { action: "ask" }, 100);
	end("fg-ok", details("r1", "succeeded"), 150);
	assert.equal(worker("r1").requestedMs, 100);
	assert.deepEqual(worker("r1").receipt, { reply: 0, ms: 150, via: "tool" });
	assert.equal(worker("r1", "failed").receipt, null);
	// Replaying a consumed foreground launch end neither overwrites nor fabricates another status receipt.
	end("fg-ok", details("r1", "succeeded"), 160);
	end("fg-ok", details("r1", "failed"), 170);
	assert.deepEqual(worker("r1").receipt, { reply: 0, ms: 150, via: "tool" });
	assert.equal(worker("r1", "failed").receipt, null);

	// Errored, omitted-isError, backwards, mismatched-id, replayed, and unmatched launch ends do not fabricate receipt.
	start("fg-err", { action: "ask" }, 200);
	end("fg-err", details("r2", "succeeded"), 210, true);
	end("fg-err", details("r2", "succeeded"), 215, false);
	start("fg-omit", { action: "ask" }, 220);
	trial.observe({ type: "tool_execution_end", toolName: "oms_agents", toolCallId: "fg-omit", result: details("r2", "succeeded") }, 230);
	start("fg-back", { action: "ask" }, 240);
	end("fg-back", details("r2", "succeeded"), 239);
	start("fg-mismatch", { action: "ask" }, 250);
	end("fg-mismatch", details("r9", "succeeded", "r2"), 260);
	end("unmatched", details("r2", "succeeded"), 270);
	assert.equal(worker("r2").receipt, null);

	// Background launch still requires terminal result follow-up; replaying the launch end cannot fabricate receipt.
	start("bg-res", { action: "delegate", background: true }, 300);
	end("bg-res", details("r3", "running"), 310);
	assert.equal(worker("r3").requestedMs, 300);
	assert.equal(worker("r3", "running").receipt, null);
	assert.equal(worker("r3").receipt, null);
	end("bg-res", details("r3", "succeeded"), 320);
	assert.equal(worker("r3").receipt, null, "replayed launch end must not fabricate receipt");
	start("res-r3", { action: "result", id: "r3" }, 330);
	end("res-r3", details("r3", "succeeded"), 340);
	assert.deepEqual(worker("r3").receipt, { reply: 0, ms: 340, via: "tool" });
	end("res-r3", details("r3", "failed"), 345);
	assert.equal(worker("r3", "failed").receipt, null, "replayed result end must not fabricate receipt");

	// Background launch without terminal run also waits for oms-result notice.
	start("bg-notice", { action: "ask", background: true }, 400);
	end("bg-notice", { details: { id: "r4", state: "running" } }, 410);
	assert.equal(worker("r4").requestedMs, 400);
	assert.equal(worker("r4").receipt, null);
	end("bg-notice", details("r4", "succeeded"), 415);
	assert.equal(worker("r4").receipt, null);
	notice([{ id: "r4", status: "succeeded" }], 430);
	assert.deepEqual(worker("r4").receipt, { reply: 0, ms: 430, via: "notice" });

	// Cancel-only after background launch confirms cancellation without fabricating a result receipt.
	start("bg-cancel", { action: "ask", background: true }, 500);
	end("bg-cancel", details("r5", "running"), 510);
	start("cancel-r5", { action: "cancel", id: "r5" }, 520);
	end("cancel-r5", details("r5", "cancelled"), 530);
	end("cancel-r5", details("r5", "cancelled"), 540);
	end("bg-cancel", details("r5", "cancelled"), 545);
	const cancelled = worker("r5", "cancelled");
	assert.equal(cancelled.requestedMs, 500);
	assert.equal(cancelled.cancelRequestedMs, 520);
	assert.equal(cancelled.cancelConfirmedMs, 530);
	assert.equal(cancelled.receipt, null, "cancel-only must not fabricate receipt");
});

test("only a confirmed budget refusal before any dispatch can close a trial without worker usage", () => {
	const trial = new Trial(tasks[0]!);
	const denied = (extra: Partial<Run>) => trial.worker({
		id: "r1", action: "ask", status: "failed", attempts: [], usage: null, started_at: null, provider: null,
		budget_denied_before_start: true, error: { kind: "limit_reached", message: "not an oracle" }, ...extra,
	} as Run, 0);
	const main = {input: 100, output: 20, cached: 50, write: 5};
	const other = trial.worker({id: "r2", attempts: [], usage: {input_tokens: 9, output_tokens: 2, cached_tokens: 0}} as unknown as Run, 0);
	const summary = {rotated: false, workers: 2, admitted_workers: 1, attempts: 1, admitted_retries: 0, attempts_missing_tokens: 0,
		budget_denied_before_start: 1, turns: 2, pending_without_estimate: 0, pending_estimated_tokens: null,
		main: {reports: 2, missing: 0, input: 100, output: 20, cached: 50, cache_write: 5},
		worker: {reports: 1, missing: 0, input: 9, output: 2}, main_and_workers: {reports: 3, input: 109, output: 22, missing: 0 }};
	const ledger = {summary, unlinked: 0};
	const complete = { ...summary, workers: 1, budget_denied_before_start: 0 };
	assert.deepEqual(trialTotal(main, [other], {summary: complete, unlinked: 0}), {input: 109, output: 22});
	assert.equal(trialTotal(main, [other], null), null, "worker costs require an independent request receipt");
	assert.equal(trialTotal(main, [other], {summary: complete, unlinked: 1}), null);
	assert.deepEqual(trialTotal(main, [], null), {input: 100, output: 20}, "native has no OMS ledger");
	// A matching grand total cannot certify the split or close pending work.
	for (const change of [
		{pi_total_mismatches: 2}, {main: {...summary.main, input: 99}, worker: {...summary.worker, input: 10}},
		{main: {...summary.main, cached: 49}}, {main: {...summary.main, cache_write: null}},
		{worker: {...summary.worker, output: 1}}, {worker: {...summary.worker, missing: 1}},
		{main_and_workers: {...summary.main_and_workers, reports: 2}}, {pending_without_estimate: 1},
		{pending_estimated_tokens: 0}, {pending_estimates_overflow: true},
	]) assert.equal(trialTotal(main, [other], {summary: {...complete, ...change}, unlinked: 0}), null, JSON.stringify(change));
	for (const change of [{workers: 0}, {attempts: 0}, {attempts_missing_tokens: 1}, {admitted_retries: 1},
		{main_and_workers: {input: 100, output: 22, missing: 0}}, {main_and_workers: {input: 109, output: 22, missing: 1}}])
		assert.equal(trialTotal(main, [other], {summary: {...complete, ...change}, unlinked: 0}), null);
	const pair = [denied({}), other];
	assert.equal(pair[0]!.usage, null);
	assert.deepEqual(trialTotal(main, pair, ledger), {input: 109, output: 22});
	assert.equal(trialTotal(main, pair, null), null);
	for (const change of [{rotated: true}, {conflicting_receipts: true}, {damaged_receipts: true}, {unsettled_attempts: {reports: 1}}]) {
		assert.equal(trialTotal(main, [other], {summary: {...summary, ...change}, unlinked: 0}), null);
		assert.equal(trialTotal(main, pair, {summary: {...summary, ...change}, unlinked: 0}), null);
	}
	for (const change of [{attempts: 2}, {admitted_retries: 1}, {attempts_missing_tokens: 1}, {budget_denied_before_start: 0},
		{main_and_workers: { input: 108, output: 22, missing: 0 }}])
		assert.equal(trialTotal(main, pair, {summary: {...summary, ...change}, unlinked: 0}), null);
	for (const change of [{budget_denied_before_start: false}, {started_at: 1}, {provider: "codex"}, {usage: {input_tokens: 0, output_tokens: 0, cached_tokens: 0}}])
		assert.equal(trialTotal(main, [denied(change), other], ledger), null);
});

test("a worker row reports patch presence, partial application and verification as plain facts, never their texts", () => {
	const trial = new Trial(tasks.find((t) => t.id === "t31")!);
	const worker = (more: Partial<Run>) => trial.worker({
		id: "r1", task: "look at packages/bytes/index.mjs", started_at: null, action: "ask", verdict: null,
		attempts: [], usage: null, ...more,
	} as unknown as Run, 0);
	const bare = worker({});
	assert.equal(bare.hasPatch, false, "no patch");
	const refused = worker({ model: "requested", error: { kind: "limit_reached", message: "private reason" } });
	assert.equal(refused.failure, "limit_reached");
	assert.equal(refused.served, null, "not the requested model");
	assert.equal(refused.selected, "requested");
	const routed = worker({model: "requested", served_model: "actual", served_mismatch: true, continues: "r2", mode: "read_only"});
	assert.equal(routed.selected, "requested", "a different served model must not erase the original selection");
	assert.equal(routed.served, "actual");
	assert.equal(routed.mismatch, true);
	assert.equal(routed.continues, "r2");
	assert.equal(routed.mode, "read_only");
	assert.equal(worker({action: "verify", of: "r2"}).of, "r2");
	assert.equal(worker({group: "g1"}).group, "g1");
	assert.equal(bare.continues, null);
	assert.ok(!JSON.stringify(refused).includes("private reason"));
	assert.equal(bare.partiallyApplied, false, "an absent field stays false");
	assert.equal(bare.verified, null, "nothing was verified");
	assert.equal(bare.applied, false, "applied keeps its meaning");
	assert.equal(bare.verdict, null, "verdict keeps its meaning");
	const skipped = worker({ attempts: [{ provider: "other", model: null, error: { kind: "auth_required", message: "not started" } }] });
	assert.equal(skipped.retries, null, "passing over a login does not establish a retry");
	assert.equal(skipped.providerMisses, 1);
	assert.equal(bare.retries, 0);
	const overflow = worker({ usage: { input_tokens: Number.MAX_SAFE_INTEGER + 1, output_tokens: 5, cached_tokens: 0 } });
	assert.equal(overflow.usage, null);
	for (const side of ["input_incomplete", "output_incomplete"]) {
		assert.equal(worker({ usage: { input_tokens: 8, output_tokens: 2, cached_tokens: 0, [side]: true } }).usage, null);
	}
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
	assert.deepEqual(failed.verification, {exit: 3, direct: false, passed: null});
	const tail = "ℹ tests 2\nℹ suites 0\nℹ pass 2\nℹ fail 0\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms 7.44\n";
	const check = (command: string, text = tail) => worker({verified: {command, passed: true, exit_code: 0, tail: text}}).verification;
	assert.deepEqual(check("node --test edge.test.mjs"), {exit: 0, direct: true, passed: 2});
	assert.equal(check("node --test || true")?.passed, null);
	assert.equal(check("node --test", "")?.passed, null);
	assert.equal(worker({ verified: { command: "c", passed: true, exit_code: 0, tail: "" } }).verified, true, "a passed check");
	const said = JSON.stringify([bare, drafted, partial, failed]);
	for (const secret of ["SECRET-CHECK", "SECRET-OUTPUT", "packages/slug/index.mjs"])
		assert.ok(!said.includes(secret), `the row leaked ${secret}`);
});

test("a quiet failure cannot inherit a passing file check or a previous answer", () => {
	const t = new Trial(tasks[0]!);
	const reply = (stopReason: string) => t.observe({ type: "message_end", message: {
		role: "assistant", stopReason, content: [], errorMessage: "private", usage: { input: 7, output: 1, cacheRead: 0, cacheWrite: 0 },
	} }, 10);
	for (const reason of ["length", "toolUse", "aborted", "error"]) {
		reply("stop");
		assert.equal(t.finalReply, true);
		t.observe({ type: "agent_start" }, 5);
		assert.equal(t.finalReply, false);
		reply(reason);
		t.observe({ type: "agent_settled", aborted: false }, 12);
		assert.equal(t.finalReply, false);
	}
	reply("stop");
	assert.equal(t.finalReply, true, "a retry can finish the work");
	assert.equal(t.input, 9 * 7, "failures still count");
	assert.doesNotMatch(JSON.stringify(t.evidence()), /private/);
});

test("pilot diagnostics distinguish zero-message_end failure stages without leaking payloads", () => {
	// 1. Hung before handshake ack
	const beforeHandshake = new PilotTrace();
	beforeHandshake.sent("get_commands", 2);
	const s1 = beforeHandshake.snapshot();
	assert.equal(s1.handshakeSentMs, 2);
	assert.equal(s1.handshakeAckMs, null);
	assert.equal(s1.firstEventMs, null);
	assert.equal(s1.lastEventMs, null);

	// 2. Handshake refused (no error payload retained)
	const refused = new PilotTrace();
	refused.sent("get_commands", 1);
	refused.observe({ type: "response", command: "get_commands", success: false, error: "SECRET_ERR /home/user" }, 15);
	const s2 = refused.snapshot();
	assert.equal(s2.handshakeAckMs, null);
	assert.equal(s2.rpcRefusedMs, 15);
	assert.equal(s2.promptSentMs, null);

	// 3. Prompt sent & acked, agent started, user message arrived, but stalled before assistant message_start
	const stalledBeforeAssistant = new PilotTrace();
	stalledBeforeAssistant.sent("get_commands", 0);
	stalledBeforeAssistant.observe({ type: "response", command: "get_commands", success: true, data: { commands: [{ name: "pilot-ready" }] } }, 10);
	stalledBeforeAssistant.sent("prompt", 11);
	stalledBeforeAssistant.observe({ type: "response", command: "prompt", success: true, data: { disposition: "immediate" } }, 20);
	stalledBeforeAssistant.observe({ type: "agent_start" }, 25);
	stalledBeforeAssistant.observe({ type: "turn_start" }, 26);
	stalledBeforeAssistant.observe({ type: "message_start", message: { role: "user", content: "SECRET_PROMPT" } }, 27);
	stalledBeforeAssistant.observe({ type: "message_end", message: { role: "user", content: "SECRET_PROMPT" } }, 28);
	const s3 = stalledBeforeAssistant.snapshot();
	assert.equal(s3.userStartMs, 27);
	assert.equal(s3.handshakeAckMs, 10);
	assert.equal(s3.promptSentMs, 11);
	assert.equal(s3.promptAckMs, 20);
	assert.equal(s3.agentStartMs, 25);
	assert.equal(s3.turnStartMs, 26);
	assert.equal(s3.assistantStartMs, null, "user message_start is not an assistant start");
	assert.equal(s3.assistantEndMs, null, "user message_end is not an assistant end");
	assert.equal(s3.lastEventMs, 28);

	// 4. Assistant started and streamed updates, hit auto_retry and ui request, then settled without assistant message_end
	const streaming = new PilotTrace();
	streaming.sent("get_commands", 0);
	streaming.observe({ type: "response", command: "get_commands", success: true }, 5);
	streaming.sent("prompt", 6);
	streaming.observe({ type: "response", command: "prompt", success: true }, 12);
	streaming.observe({ type: "agent_start" }, 15);
	streaming.observe({ type: "message_start", message: { role: "assistant", content: [] } }, 100);
	streaming.observe({ type: "message_update", assistantMessageEvent: { type: "text_delta", delta: "SECRET_MODEL_TEXT" } }, 250);
	streaming.observe({ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 1000, errorMessage: "SECRET_PROVIDER_ERR" }, 400);
	streaming.observe({ type: "extension_ui_request", id: "u1", method: "editor", title: "SECRET_TITLE" }, 500);
	// Repeated events preserve first elapsed ms while advancing lastEventMs.
	streaming.observe({ type: "message_update", assistantMessageEvent: { type: "text_delta", delta: "MORE_SECRET" } }, 900);
	streaming.observe({ type: "agent_end", messages: [] }, 950);
	streaming.observe({ type: "agent_settled", aborted: true }, 960);
	const s4 = streaming.snapshot();
	assert.equal(s4.assistantStartMs, 100);
	assert.equal(s4.assistantUpdateMs, 250, "keeps first update ms");
	assert.equal(s4.assistantEndMs, null);
	assert.equal(s4.autoRetryStartMs, 400);
	assert.equal(s4.uiRequestMs, 500);
	assert.equal(s4.agentEndMs, 950);
	assert.equal(s4.agentSettledMs, 960);
	assert.equal(s4.settledAborted, true);
	assert.equal(s4.firstEventMs, 5);
	assert.equal(s4.lastEventMs, 960);

	// 5. Full receipt + oms-result notice vs unrelated custom message, boundedness, and unknown stays unknown
	const full = new PilotTrace();
	full.sent("get_commands", -1);
	full.sent("prompt", Number.NaN);
	full.observe(null, 10);
	full.observe({ type: "message_end", message: { role: "custom", customType: "other", content: "SECRET_OTHER" } }, 50);
	full.observe({ type: "message_end", message: { role: "assistant", content: [{ type: "text", text: "SECRET_REPLY" }] } }, 100);
	full.observe({ type: "message_end", message: { role: "custom", customType: "oms-result", details: { runs: [] }, content: "SECRET_NOTICE" } }, 200);
	full.observe({ type: "agent_settled" }, 300); // omitted aborted stays null
	for (let i = 0; i < 1000; i++) full.observe({ type: "message_update", payload: "SECRET_PATH=/tmp/x" }, 300 + i);
	full.observe({ type: "agent_settled", aborted: true }, 1299);
	const s5 = full.snapshot();
	assert.equal(s5.agentSettledMs, 300, "the first settled event and its aborted flag stay together");
	assert.equal(s5.assistantUpdateMs, null, "an arbitrary payload is not an assistant update");
	assert.equal(s5.handshakeSentMs, null, "negative ms stays unknown");
	assert.equal(s5.promptSentMs, null, "NaN ms stays unknown");
	assert.equal(s5.assistantEndMs, 100);
	assert.equal(s5.resultNoticeMs, 200);
	assert.equal(s5.settledAborted, null, "omitted aborted stays unknown");
	assert.equal(s5.lastEventMs, 1299);
	const serialized = JSON.stringify([s1, s2, s3, s4, s5]);
	assert.ok(Buffer.byteLength(JSON.stringify(s5)) < 512, "diagnostics stay strictly bounded");
	for (const val of Object.values(s5)) assert.ok(val === null || typeof val === "number" || typeof val === "boolean");
	for (const secret of ["SECRET_ERR", "/home/user", "SECRET_PROMPT", "SECRET_MODEL_TEXT", "MORE_SECRET", "SECRET_PROVIDER_ERR", "SECRET_TITLE", "SECRET_OTHER", "SECRET_REPLY", "SECRET_NOTICE", "/tmp/x"])
		assert.ok(!serialized.includes(secret), `diagnostics leaked ${secret}`);
});
