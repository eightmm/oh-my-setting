import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { loadavg } from "node:os";
import { join } from "node:path";
import { mock, test } from "node:test";
import { queryObjects } from "node:v8";
import { Core } from "../src/core.ts";
import { savedCompaction } from "../src/usage.ts";
import { Hud } from "../src/hud.ts";
import { clock } from "../src/format.ts";
import type { Hub, Revision } from "../src/hub.ts";
import type { Methods } from "../src/protocol.ts";
import { binary, body, inHub, onCluster, onGitHub, type Rig, rig, run, until } from "./rig.ts";

run("a review folds repeated and minor details only in the first report", async (r) => {
	const first = await r.tool("oms_agents", { action: "review", task: "FAKE=findings", provider: "codex" });
	const { id, findings, summary, focus } = first.details.run;
	assert.equal(findings.length, 8);
	assert.equal(focus.folded, 3);
	assert.equal(body(first).match(/duplicate claim/g)?.length, 1);
	assert.match(body(first), /odd input[^]*another issue[^]*critical[^]*must fix[^]*Limit: no GPU[^]*3 details folded/);
	assert.doesNotMatch(body(first), /last detail/);
	assert.match(summary, /last detail/);
	const full = await r.tool("oms_agents", { action: "result", id });
	assert.match(body(full), /last detail/);
	assert.equal(body(full).match(/duplicate claim/g)?.length, 2);
});

run("a review can cover commits and says when there is nothing to see", async (r) => {
	const git = (...args: string[]) =>
		execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { cwd: r.repo });
	git("switch", "-qc", "work");
	writeFileSync(join(r.repo, "a.txt"), "committed change\n");
	git("commit", "-qam", "c");
	const main = execFileSync("git", ["branch", "--format=%(refname:short)"], { cwd: r.repo }).toString().split("\n")[0] as string;
	const blind = await r.tool("oms_agents", { action: "review", task: "look", provider: "claude" });
	assert.match(body(blind), /\nno diff attached: nothing has changed\n/);
	const seen = () => readFileSync(join(r.home, "task.claude"), "utf8");
	assert.match(seen(), /No diff is attached: there are no uncommitted changes/);
	await r.tool("oms_agents", { action: "review", task: "look", provider: "claude", base: main });
	assert.match(seen(), /committed or not, under review, as Git showed them[^]*\+committed change/);
	writeFileSync(join(r.repo, "a.txt"), "after the commit\n");
	const checked = await r.tool("oms_agents", { action: "review", task: "FAKE=look", provider: "codex", base: "HEAD~1...HEAD" });
	assert.match(body(checked), /review scope: base [a-f0-9]+, target [a-f0-9]+, merge-base [a-f0-9]+/);
	assert.match(body(checked), /a.txt: committed change/);
	const id = checked.details.id;
	assert.match(body(await r.tool("oms_agents", { action: "result", id, files: 1 })), /diff\s+M\s+a.txt/);
	await assert.rejects(r.tool("oms_agents", { action: "result", id, files: 2 }), /no such page/);
	await assert.rejects(r.tool("oms_agents", { action: "review", task: "x", base: "--output=/tmp/x" }), /not a commit or branch/);
	await assert.rejects(r.tool("oms_agents", { action: "ask", task: "x", base: main }), /belongs to a review/);
});

run("a development handoff separates worker success from a reviewable patch", async (r) => {
	const acceptance = "src and regression must both exist";
	const first = await r.tool("oms_agents", { action: "delegate", provider: "claude", write: true, task: "FAKE=put PUT=src", acceptance, verify: "test -f src && test -f regression" });
	assert.equal(first.details.run.status, "succeeded");
	assert.match(body(first), /Patch handoff: (check_failed|not_checked)\. Not complete/);
	const next = await r.tool("oms_agents", { action: "delegate", id: first.details.id, task: "FAKE=put PUT=regression" });
	assert.equal(next.details.run.acceptance, acceptance);
	assert.match(body(next), first.details.run.verified ? /Patch handoff: reviewable\. Review the diff/ : /Patch handoff: not_checked/);
	assert.equal(existsSync(join(r.repo, "src")), false);
});

run("a user decision is confirmed in Pi before a worker gets an answer", async (r) => {
	const result = await r.tool("oms_agents", { action: "delegate", write: true, provider: "codex", task: "FAKE=userquestion" });
	const { id, notes } = result.details.run;
	assert.ok(body(result).includes(`reply_to ${notes.question.id}`));
	let asks = 0;
	r.ctx.ui.confirm = async (_title: string, message: string) => {
		assert.match(message, /use A or B\?[^]*choose A/);
		return ++asks === 2;
	};
	const answer = () => r.tool("oms_agents", { action: "delegate", id, task: "choose A", reply_to: notes.question.id, answer_confirmed: true });
	await assert.rejects(answer(), /answer was not sent/);
	const accepted = await answer();
	assert.equal(accepted.details.run.continues, id);
	assert.equal((await answer()).details.id, accepted.details.id);
	assert.equal(asks, 2);
});

run("a second review of a live review sees the new diff when it starts", async (r) => {
	const review = { action: "review", background: true };
	const { id } = (await r.tool("oms_agents", { ...review, task: "FAKE=gate", provider: "claude" })).details;
	await until("the first review starts", () => existsSync(join(r.home, "task.claude")));
	const next = await r.tool("oms_agents", { ...review, id, task: "look again" });
	assert.deepEqual([next.details.run.status, next.details.run.continues], ["waiting", id]);
	writeFileSync(join(r.repo, "a.txt"), "changed meanwhile\n");
	writeFileSync(join(r.home, "open"), "");
	await until("the second review ends", () => r.messages.some(({ message }) => message.content.includes(next.details.id)));
	assert.match(readFileSync(join(r.home, "task.claude"), "utf8"), /Re-review the current change[^]*\+changed meanwhile/);
});

run("a follow-up reaches a working claude at once and waits for another one", async (r) => {
	const ask = { action: "ask", background: true };
	const start = async (task: string, provider: string) => {
		const begun = await r.tool("oms_agents", { ...ask, task, provider });
		await until(`${provider} works`, () => r.status.some((s) => s?.includes(provider)) && existsSync(join(r.home, `task.${provider}`)));
		return begun.details.run.id as string;
	};
	const claude = await start("FAKE=steer", "claude");
	await until("it reads", () => r.status.some((s) => s?.includes("at work")));
	await assert.rejects(r.tool("oms_agents", { ...ask, task: "private", id: claude, requirements: { preference: "local-only" } }), /local-only/);
	const told = await r.tool("oms_agents", { ...ask, task: "and b.txt", id: claude });
	assert.match(body(told), new RegExp(`^${claude} acknowledged it: its CLI took it in`));
	await until("one result", () => r.messages.length === 1);
	assert.match(r.messages[0]?.message.content, /heard it/);
	assert.match(readFileSync(join(r.home, "more.claude"), "utf8"), /and b\.txt/);

	const codex = await start("FAKE=gate", "codex");
	await assert.rejects(r.tool("oms_agents", { ...ask, task: "private", id: codex, requirements: { preference: "local-only" } }), /local-only/);
	const queued = await r.tool("oms_agents", { ...ask, task: "and why?", id: codex });
	assert.match(body(queued), new RegExp(`^Started: r\\w+, waiting for ${codex}\\. It is queued: it goes on with that work once ${codex} has succeeded`));
	assert.match(body(await r.tool("oms_status", {})), new RegExp(`waiting ask .*waiting for ${codex}`));
	writeFileSync(join(r.home, "open"), "");
	await until("both results", () => r.messages.flatMap((m) => m.message.details.runs).length === 3);
	assert.equal(r.calls().length, 3);

	// One whose plan is used up when its turn comes waits for the reset, and the call returns.
	rmSync(join(r.home, "open"));
	const calls = r.calls().length;
	const busy = await start("FAKE=gate again", "codex");
	await until("it works", () => r.calls().length > calls);
	// The core can send the reset notice before the start reply. Hold only the reply,
	// not the real progress notification.
	const call = Core.prototype.call;
	const delayed = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] !== "agent.run") return call.apply(this, args);
		const options = this["options"];
		const notice = mock.method(options, "onNotice");
		try {
			const reply = await call.apply(this, args) as Methods["agent.run"][1];
			// Release the parent only after the unsupported steer and admission.
			// An already-ended run must reject steering instead (tested below).
			assert.equal(reply.run.continues, busy);
			writeFileSync(join(r.home, "open"), "");
			await until("the reset notice", () => notice.mock.calls.some(({ arguments: [event] }) =>
				event.method === "agent.progress" && event.params.id === reply.run.id && !!event.params.resume_at));
			return reply;
		} finally {
			notice.mock.restore();
		}
	});
	const later = r.tool("oms_agents", { action: "ask", task: "and then?", id: busy });
	const reset = Math.round(Date.now() / 1000) + 3600;
	const limits = { rateLimits: { primary: { usedPercent: 100, windowDurationMins: 300, resetsAt: reset }, credits: { hasCredits: false } } };
	writeFileSync(join(r.home, "codex.limits"), JSON.stringify({ id: 3, result: limits }));
	const got = body(await later.finally(() => delayed.mock.restore()));
	assert.match(got, new RegExp(`^r\\w+ waits for its plan to reset at ${clock(reset)}; its result will arrive as a message\\.`));
	assert.ok(!delayed.mock.calls.some(({ arguments: [method] }) => method === "agent.wait"), "an already parked run needs no wait slot");
});

run("a parent finishing just before steering rejects the instruction without a new worker", async (r) => {
	const { id } = (await r.tool("oms_agents", { action: "ask", task: "FAKE=gate", provider: "codex", background: true })).details;
	await until("parent working", () => existsSync(join(r.home, "task.codex")));
	const call = Core.prototype.call;
	const raced = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "agent.steer") {
			writeFileSync(join(r.home, "open"), "");
			assert.equal((await this.call("agent.wait", { id })).run.status, "succeeded");
		}
		return call.apply(this, args);
	});
	try {
		await assert.rejects(r.tool("oms_agents", { action: "ask", id, task: "too late", background: true }), /has ended/);
		assert.ok(!raced.mock.calls.some(({arguments: [method]}) => method === "agent.run"));
		assert.equal(r.calls().length, 1);
	} finally { raced.mock.restore(); }
});

run("a cancellation between steering and fallback never resumes the cancelled writer", async (r) => {
	const write = { action: "delegate", write: true, background: true };
	const { id } = (await r.tool("oms_agents", { ...write, task: "FAKE=gate", provider: "codex" })).details;
	await until("writer works", () => existsSync(join(r.home, "task.codex")));
	const call = Core.prototype.call;
	let stopped = false;
	const race = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
		const reply = await call.apply(this, args);
		if (args[0] === "agent.steer") {
			await this.call("agent.cancel", { id });
			const { run } = await this.call("agent.wait", { id });
			assert.equal(run.status, "cancelled");
			stopped = true;
		}
		return reply;
	});
	try {
		await assert.rejects(r.tool("oms_agents", { ...write, task: "follow while live", id }), /ended without a result/);
		assert.ok(stopped);
		assert.equal(r.calls().length, 1);
	} finally { race.mock.restore(); }
	// An explicit decision after the cancellation is a different request.
	const ended = await r.tool("oms_agents", { action: "result", id });
	assert.equal(ended.details.run.status, "cancelled");
	const next = await r.tool("oms_agents", { ...write, task: "explicitly continue", id });
	assert.equal(next.details.run.continues, id);
	await until("second result", () => r.calls().length === 2);
});

run("a follow-up to a write run that still works is told to it, or refused with the reason", async (r) => {
	const write = { action: "delegate", write: true, background: true };
	const start = async (provider: string, task: string) => {
		const { details } = await r.tool("oms_agents", { ...write, task, provider });
		await until(`${provider} works`, () => existsSync(join(r.home, `task.${provider}`)) && r.status.some((s) => s?.includes(provider)));
		return details.run.id as string;
	};
	const claude = await start("claude", "FAKE=steer");
	await until("it reads", () => r.status.some((s) => s?.includes("at work")));
	await assert.rejects(r.tool("oms_agents", { action: "review", task: "look", id: claude }), /start a verify of it/);
	await assert.rejects(r.tool("oms_agents", { ...write, task: "look", id: claude, base: "" }), /belongs to a review/);
	// An explicit read-only request cannot go to a worker that can still write.
	await assert.rejects(r.tool("oms_agents", { ...write, write: false, task: "inspect only", id: claude }), /its follow-up writes too/);
	assert.ok(!existsSync(join(r.home, "more.claude")), "the read-only instruction did not reach the writer");
	const told = await r.tool("oms_agents", { ...write, task: "and b.txt", id: claude });
	assert.match(body(told), new RegExp(`^${claude} acknowledged it: its CLI took it in`));
	assert.match(readFileSync(join(r.home, "more.claude"), "utf8"), /and b\.txt/);
	await until("one result", () => r.messages.length === 1);

	// One that reads nothing during its turn: a run of its own goes on with its files.
	const codex = await start("codex", "FAKE=gate");
	const next = await r.tool("oms_agents", { action: "delegate", task: "and c.txt", id: codex, background: true });
	assert.deepEqual([next.details.run.status, next.details.run.continues], ["waiting", codex]);
	writeFileSync(join(r.home, "open"), "");
	await until("both results", () => r.calls().length === 3);
	assert.match(r.calls()[2] ?? "", /resume s-codex/);
	await until("they came", () => r.messages.map(({ message }) => message.content).join().includes(next.details.run.id));
});

run("a live verifier cannot take a delegate's task as an instruction", async (r) => {
	const { id } = (await r.tool("oms_agents", { action: "verify", task: "FAKE=steer", provider: "claude", background: true })).details;
	await until("it reads", () => r.status.some((s) => s?.includes("at work")));
	await assert.rejects(r.tool("oms_agents", { action: "delegate", id, task: "implement it" }), /start a new verify/);
	assert.ok(!existsSync(join(r.home, "more.claude")));
});

run("a follow-up arrives under any id Pi gives a call, once for each", async (r) => {
	const { id } = (await r.tool("oms_agents", { action: "ask", task: "FAKE=listen", provider: "claude", background: true })).details.run;
	await until("it reads", () => r.status.some((s) => s?.includes("listening")));
	// Of OpenAI's Responses Pi joins the ids of the call and the item, which can have over 400 characters. Two can share all but the end.
	const tell = (end: string, task: string, background = false) =>
		r.tools.oms_agents.execute(`call_${"c".repeat(24)}|${"i".repeat(420)}${end}`, { action: "ask", task, id, background }, undefined, undefined, r.ctx);
	for (const [end, task] of [["1", "and b.txt"], ["2", "and c.txt"], ["2", "and c.txt"]] as const) {
		assert.match(body(await tell(end, task)), new RegExp(`^${id} acknowledged it: its CLI took it in`));
	}
	// A different instruction under an acknowledged key is a refusal,
	// not permission to open another worker when the first one ends.
	await assert.rejects(tell("2", "replace the earlier instruction", true), /another instruction with the key/);
	const { details } = await r.tool("oms_agents", { action: "result", id });
	assert.deepEqual(details.run.instructions.map(({ text }: { text: string }) => text), ["and b.txt", "and c.txt"]);
	assert.equal(r.calls().length, 1);
});

run("a call that waits for a run already at work in the background hears of its end once, and a follow-up resumes it", async (r) => {
	const ask = { action: "ask", task: "look FAKE=gate", provider: "claude" };
	const { details } = await r.tool("oms_agents", { ...ask, background: true });
	const waiting = r.tool("oms_agents", ask);
	await until("it works", () => r.calls().length === 1);
	writeFileSync(join(r.home, "open"), "");
	const got = await waiting;
	assert.equal(got.details.run.id, details.run.id);
	assert.match(body(got), /let through/);
	await new Promise((done) => setTimeout(done, 700));
	assert.deepEqual(r.messages.map(({ message }) => message.content), [], "the same report again would cost another turn");
	assert.equal(r.calls().length, 1);
	const more = await r.tool("oms_agents", { action: "ask", task: "and why?", id: details.run.id });
	assert.notEqual(more.details.run.id, details.run.id);
	assert.equal(r.calls().length, 2);
	assert.match(r.calls()[1] ?? "", /--resume s-claude/);
});

/** A call that has joined a run at work and waits for its end. */
async function joined(r: Rig, ask: object, signal?: AbortSignal, onUpdate?: Parameters<Rig["tool"]>[3]) {
	const calls = mock.method(Core.prototype, "call");
	const asked = () => calls.mock.calls.find((call) => call.arguments[0] === "agent.run");
	const next = () => new Promise((go) => setImmediate(go));
	const done = r.tool("oms_agents", ask, signal, onUpdate);
	try {
		await next();
		await until("it asked", () => asked() !== undefined);
		assert.equal(((await asked()?.result) as { duplicate: boolean }).duplicate, true);
	} finally {
		// `mock` would keep what each call returned.
		calls.mock.resetCalls();
		calls.mock.restore();
	}
	await next();
	return { done };
}

run("a newer duplicate reply clears a reset, and abort wins over a reset in flight", async (r) => {
	const ask = { action: "ask", task: "FAKE=gate", provider: "codex" };
	await r.tool("oms_agents", { ...ask, background: true });
	await until("the provider starts", () => r.calls().length === 1);
	const abort = new AbortController();
	const call = Core.prototype.call;
	let waits = 0, joins = 0;
	const mockCore = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "agent.wait") waits++;
		const answer = call.apply(this, args);
		if (args[0] !== "agent.run") return answer;
		return answer.then((result) => {
			const { run, duplicate } = result as Methods["agent.run"][1];
			// Two duplicate snapshots of the same run: first parked, then awake.
			if (duplicate) {
				joins++;
				run.seq = 1000 + joins; // Above all real startup notices from the gated worker.
				if (joins === 1) Object.assign(run, { status: "waiting", resume_at: 4102444800 });
			} else {
				setImmediate(() => {
					abort.abort();
					this["options"].onNotice({ method: "agent.progress", params: { id: run.id, status: "waiting", activity: "waiting for reset", resume_at: 4102444800 } });
				});
			}
			return result;
		});
	});
	try {
		assert.match(body(await r.tool("oms_agents", ask)), /waits for its plan/);
		assert.equal(waits, 0);
		const joined = r.tool("oms_agents", ask);
		await until("the join waits for the resumed worker", () => waits === 1);
		writeFileSync(join(r.home, "open"), "");
		assert.match(body(await joined), /let through/);
		assert.equal(joins, 2);
		const cancelled = await r.tool("oms_agents", { ...ask, task: "FAKE=hang" }, abort.signal);
		assert.match(body(cancelled), /cancelled/);
	} finally {
		mockCore.mock.restore();
	}
});

run("a local endpoint with a plan provider name does not spend the plan", async (r) => {
	const plan = r.ctx.model;
	for (const model of [plan, { ...plan, baseUrl: "http://localhost:8080" }, plan]) {
		r.ctx.model = model;
		const expected = model === plan ? "claude" : "codex";
		const preview = await r.tool("oms_status", { about: "routes", route: { action: "delegate", write: true } });
		const result = await r.tool("oms_agents", { action: "delegate", write: true, task: "FAKE=edit" });
		assert.equal(result.details.run.provider, expected);
		assert.match(body(preview), new RegExp(expected));
	}
});

run("the footer follows a fallback even if both attempts start at the same sequence", async (r) => {
	try {
		await r.tool("oms_agents", { action: "delegate", write: true, task: "FAKE=auth@claude FAKE=gate@agy", background: true });
		await until("the replacement is working", () => r.calls().length === 2 && !!r.status.at(-1)?.includes("working"));
		assert.deepEqual(r.calls().map(line => line.split(" ")[0]), ["claude", "agy"]);
		assert.match(r.status.at(-1) ?? "", /^oms agy:/);
	} finally {
		writeFileSync(join(r.home, "open"), "");
	}
});

run("a late start cannot clear a parked snapshot and an equal-sequence end beats it", async (r) => {
	const ask = { action: "ask", task: "FAKE=gate", provider: "codex" };
	await r.tool("oms_agents", { ...ask, background: true });
	await until("the gated worker", () => r.calls().length === 1);
	const call = Core.prototype.call;
	let joins = 0;
	const core = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "agent.wait") throw new Error("a stale start cleared the reset");
		const result = await call.apply(this, args);
		if (args[0] !== "agent.run") return result;
		const { run, duplicate } = result as Methods["agent.run"][1];
		assert.ok(duplicate);
		if (++joins === 1) Object.assign(run, { seq: 1000, status: "waiting", resume_at: 4102444800 });
		else if (joins === 2) {
			this["options"].onNotice({ method: "agent.started", params: { run } });
			this["options"].onNotice({ method: "agent.progress", params: { id: run.id, seq: 1000, status: "waiting", activity: "waiting for a slot" } });
		}
		else Object.assign(run, { seq: 1000, status: "cancelled", resume_at: null });
		return result;
	});
	try {
		assert.match(body(await r.tool("oms_agents", ask)), /waits for its plan/);
		assert.match(body(await r.tool("oms_agents", ask)), /waits for its plan/);
		assert.equal((await r.tool("oms_agents", ask)).details.state, "cancelled");
	} finally {
		core.mock.restore();
		writeFileSync(join(r.home, "open"), "");
	}
});

run("a reset behind a terminal duplicate cannot wake an earlier waiter", async (r) => {
	const ask = { action: "ask", task: "FAKE=gate", provider: "codex" };
	const call = Core.prototype.call;
	let waiting = false;
	let sendReset: (() => void) | undefined;
	const core = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "agent.wait") waiting = true;
		const result = await call.apply(this, args);
		if (args[0] === "agent.run") {
			const { run, duplicate } = result as Methods["agent.run"][1];
			if (duplicate) {
				Object.assign(run, { status: "succeeded", seq: 1001 });
				sendReset = () => this["options"].onNotice({ method: "agent.progress", params: { id: run.id, seq: 1000, status: "waiting", activity: "reset", resume_at: 4102444800 } });
			}
		}
		return result;
	});
	try {
		const first = r.tool("oms_agents", ask);
		await until("the first caller waits", () => waiting && r.calls().length === 1);
		assert.equal((await r.tool("oms_agents", ask)).details.state, "succeeded");
		assert.ok(sendReset);
		sendReset();
		writeFileSync(join(r.home, "open"), "");
		assert.match(body(await first), /let through/);
	} finally {
		core.mock.restore();
	}
});

run("a duplicate can first reveal a reset, but its late reply cannot revive an ended run", async (r) => {
	const ask = { action: "ask", task: "FAKE=gate", provider: "codex" };
	const call = Core.prototype.call;
	let waiting = false, joins = 0;
	const core = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "agent.wait") waiting = true;
		const result = await call.apply(this, args);
		if (args[0] !== "agent.run") return result;
		const { run, duplicate } = result as Methods["agent.run"][1];
		if (duplicate) {
			Object.assign(run, { seq: 1001, status: "waiting", resume_at: 4102444800 });
			if (++joins === 2) {
				const options = this["options"];
				const notice = options.onNotice;
				let ended = false;
				const spy = mock.method(options, "onNotice", (event: Parameters<typeof notice>[0]) => {
					notice(event);
					if (event.method === "agent.finished" && event.params.run.id === run.id) ended = true;
				});
				try {
					writeFileSync(join(r.home, "open"), "");
					await until("the real result before the stale reply", () => ended);
				} finally {
					spy.mock.restore();
				}
			}
		}
		return result;
	});
	try {
		const first = r.tool("oms_agents", ask);
		await until("the caller is waiting", () => waiting && r.calls().length === 1);
		assert.match(body(await r.tool("oms_agents", ask)), /waits for its plan/);
		const late = await r.tool("oms_agents", ask);
		assert.match(body(late), /let through/);
		const parked = await first;
		assert.match(body(parked), /waits for its plan/);
		assert.equal(parked.details.state, "waiting");
		assert.equal(parked.details.run.resume_at, 4102444800);
		assert.equal(r.calls().length, 1);
	} finally {
		core.mock.restore();
	}
});

run("aborting a call that joined a background run leaves the run and its one report alone", async (r) => {
	const ask = { action: "ask", task: "look FAKE=gate", provider: "claude" };
	const { id } = (await r.tool("oms_agents", { ...ask, background: true })).details.run;
	await until("it works", () => r.calls().length === 1);
	const left = new RegExp(`^Stopped waiting for ${id} without cancelling it`);
	// Before it can know that it joined one.
	const early = new AbortController();
	const pending = r.tool("oms_agents", ask, early.signal);
	await new Promise((go) => setImmediate(go));
	early.abort();
	assert.match(body(await pending), left);
	// Later, and more often than the core takes requests at once. Each returns while the run works,
	// which can take hours, and leaves nothing in memory until then.
	const promises = () => Number(queryObjects(Promise));
	const before = promises();
	for (let time = 0; time < 70; time++) {
		const abort = new AbortController();
		const { done } = await joined(r, ask, abort.signal);
		abort.abort();
		assert.match(body(await done), left);
	}
	const held = promises() - before;
	assert.ok(held < 35, `${held} promises are left of 70 calls`);
	assert.match(body(await r.tool("oms_agents", { action: "result", id })), /Still working\. Its result will arrive as a message; do not ask again\.$/);
	assert.equal(r.messages.length, 0);
	writeFileSync(join(r.home, "open"), "");
	await until("its result", () => r.messages.length > 0);
	await new Promise((done) => setTimeout(done, 700));
	assert.equal(r.messages.length, 1);
	assert.match(r.messages[0]?.message.content, /succeeded[^]*let through/);
	assert.deepEqual(r.messages[0]?.options, { deliverAs: "steer", triggerTurn: true });
	assert.equal(r.calls().length, 1);
});

run("one request for a run's end serves the calls that still wait, and one that fails is no trouble once they left", async (r) => {
	const ask = { action: "ask", task: "look FAKE=gate", provider: "claude" };
	const { id } = (await r.tool("oms_agents", { ...ask, background: true })).details.run;
	await until("it works", () => r.calls().length === 1);
	// The core answers when the run ends. Until then a request can fail, as when too many are open.
	const call = Core.prototype.call;
	const requests: PromiseWithResolvers<never>[] = [];
	const core = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		const answer = call.apply(this, args);
		if (args[0] !== "agent.wait") return answer;
		const failure = Promise.withResolvers<never>();
		requests.push(failure);
		return Promise.race([answer, failure.promise]);
	});
	const fail = async (why: string) => {
		requests.at(-1)?.reject(new Error(why));
		await new Promise((go) => setImmediate(go));
	};
	const unhandled: unknown[] = [];
	const hear = (reason: unknown) => void unhandled.push(reason);
	process.on("unhandledRejection", hear);
	/** Joins, and returns what makes it leave. */
	const visit = async () => {
		const abort = new AbortController();
		const { done } = await joined(r, ask, abort.signal);
		return async () => {
			abort.abort();
			assert.match(body(await done), new RegExp(`^Stopped waiting for ${id} without cancelling it`));
		};
	};
	try {
		// The call that asked has left; the one that stayed hears why there is no answer.
		const leave = await visit();
		const refused = assert.rejects((await joined(r, ask)).done, /^Error: 64 requests are already open$/);
		await leave();
		await fail("64 requests are already open");
		await refused;
		// The next one asks anew, and is gone when that fails too.
		await (await visit())();
		await fail("nobody waits for this");
		assert.deepEqual(unhandled, []);
		// The end reaches all that are there, whoever asked and left.
		const go = await visit();
		const stay = [await joined(r, ask), await joined(r, ask)];
		await go();
		assert.equal(requests.length, 3);
		writeFileSync(join(r.home, "open"), "");
		for (const { done } of stay) assert.match(body(await done), /succeeded[^]*let through/);
	} finally {
		process.off("unhandledRejection", hear);
		core.mock.restore();
	}
	await new Promise((done) => setTimeout(done, 700));
	assert.deepEqual([r.messages.length, r.calls().length], [0, 1], "they have read it, so no message starts a turn");
});

run("only the call that started a run, or a cancel by its id, ends it for the calls that joined", async (r) => {
	const ask = { action: "ask", task: "look FAKE=gate", provider: "claude" };
	const open = join(r.home, "open");
	// A script gives each of its calls a signal of its own.
	const other = new AbortController();
	const seen: string[] = [];
	const gone: string[] = [];
	const owner = r.tool("oms_agents", ask, undefined, (u) => seen.push(body(u)));
	await until("it works", () => r.calls().length === 1);
	const leaves = await joined(r, ask, other.signal, (u) => gone.push(body(u)));
	other.abort();
	assert.match(body(await leaves.done), /^Stopped waiting for r\w+ without cancelling it/);
	const before = { seen: seen.length, gone: gone.length };
	// The core leaves out news that follows the last within 250 ms.
	await new Promise((done) => setTimeout(done, 300));
	writeFileSync(open, "");
	assert.match(body(await owner), /succeeded[^]*let through/);
	assert.ok(seen.length > before.seen, "the call that stayed still hears of the progress");
	assert.equal(gone.length, before.gone, "the one that left does not");

	rmSync(open);
	const own = new AbortController();
	const stopped = r.tool("oms_agents", ask, own.signal);
	await until("it works again", () => r.calls().length === 2);
	const stays = await joined(r, ask);
	own.abort();
	for (const call of [stopped, stays.done]) assert.match(body(await call), /cancelled/);

	const { id } = (await r.tool("oms_agents", { ...ask, background: true })).details.run;
	await until("it works in the background", () => r.calls().length === 3);
	const waits = await joined(r, ask);
	assert.match(body(await r.tool("oms_agents", { action: "cancel", id })), new RegExp(`^Cancelling ${id}`));
	assert.match(body(await waits.done), /cancelled/);
	await new Promise((done) => setTimeout(done, 700));
	assert.equal(r.messages.length, 0);
});

run("stopping a local job returns its observed cancellation without polling or another turn", async (r) => {
	r.ctx.mode = "rpc";
	await r.emit("resources_discover", {});
	const began = performance.now();
	const result = await r.tool("bash", { command: "touch ready; exec sleep 45", background: true });
	const id = /Started in the background: (r\w+)/.exec(body(result))?.[1];
	assert.ok(id);
	await until("the job is running", () => existsSync(join(r.repo, "ready")));
	const rpc = mock.method(Core.prototype, "call");
	const asked = performance.now();
	try {
		const cancelled = await r.tool("oms_agents", { action: "cancel", id });
		assert.equal(cancelled.details.run.id, id);
		const replied = performance.now();
		if (cancelled.details.run.status !== "cancelled") {
			// Whether the end was a little late or never came are two different faults.
			const live = async () => (await r.tool("oms_agents", { action: "result", id })).details.run.status;
			while ((await live()) === "running" && performance.now() - asked < 10_000) await new Promise((done) => setTimeout(done, 20));
			const ms = [asked - began, replied - asked, performance.now() - asked].map(Math.round);
			assert.fail(`started in ${ms[0]} ms, cancel answered after ${ms[1]} ms, ${await live()} after ${ms[2]} ms; load ${loadavg()[0]}`);
		}
		assert.ok(cancelled.details.run.finished_at);
		assert.equal(body(cancelled), `Cancelled ${id}.`);
		assert.deepEqual(rpc.mock.calls.map(c => c.arguments[0]).filter(m => m.startsWith("agent.")), ["agent.cancel"]);
		assert.equal(r.messages.length, 0);
	} finally { rpc.mock.restore(); }
});

run("a cancel request without an end notice never claims the job stopped", async (r) => {
	r.ctx.mode = "rpc";
	await r.emit("resources_discover", {});
	const result = await r.tool("bash", { command: "exec sleep 45", background: true });
	const id = /Started in the background: (r\w+)/.exec(body(result))?.[1];
	assert.ok(id);
	const call = Core.prototype.call;
	let restore: (() => void) | undefined;
	const rpc = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "agent.cancel") {
			const notice = mock.method(this["options"], "onNotice", () => {});
			restore = () => notice.mock.restore();
		}
		return call.apply(this, args);
	});
	try {
		const pending = await r.tool("oms_agents", { action: "cancel", id });
		assert.equal(body(pending), `Cancelling ${id}.`);
		assert.notEqual(pending.details.run.status, "cancelled");
	} finally { restore?.(); rpc.mock.restore(); }
});

run("a run that an aborted call had joined goes along in a handoff and reports there once", async (r) => {
	r.ctx.mode = "rpc";
	const ask = { action: "ask", task: "look FAKE=gate", provider: "claude" };
	const { id } = (await r.tool("oms_agents", { ...ask, background: true })).details.run;
	await until("it works", () => r.calls().length === 1);
	const abort = new AbortController();
	const { done } = await joined(r, ask, abort.signal);
	await r.tool("oms_handoff", { goal: "GOAL", next: "NEXT" });
	abort.abort();
	assert.match(body(await done), new RegExp(`^Stopped waiting for ${id} without cancelling it`));
	await r.emit("agent_settled", { aborted: false });
	let brief = "";
	r.ctx.newSession = async ({ withSession }: { withSession(next: object): Promise<void> }) => {
		await r.replace("new", "session-2");
		const sendUserMessage = async (prompt: string) => {
			brief = prompt;
			await r.emit("before_agent_start", { prompt, messageType: "user" });
			await r.emit("agent_start");
		};
		await withSession({ model: r.ctx.model, ui: r.ctx.ui, sendUserMessage });
		return { cancelled: false };
	};
	await r.command("handoff");
	assert.match(brief, new RegExp(`Pending delivery; results will arrive here as messages:\\n- ${id} ask`));
	writeFileSync(join(r.home, "open"), "");
	await until("its end", () => r.status.at(-1) === undefined);
	await new Promise((done) => setTimeout(done, 700));
	assert.equal(r.messages.length, 0, "the brief's turn is at a step");
	await r.emit("turn_end", { message: { role: "assistant", stopReason: "stop" } });
	assert.deepEqual(r.messages.map(({ message }) => message.details.runs[0].id), [id]);
	assert.equal(r.calls().length, 1);
});

run("a run asked for again on another branch reports there, and none is promised where it does not", async (r) => {
	let leaf = "first";
	r.ctx.sessionManager.getLeafId = () => leaf;
	r.ctx.sessionManager.getBranch = () => [{ id: "root" }, { id: leaf }];
	const ask = { action: "ask", task: "look FAKE=gate", provider: "claude", background: true };
	const { id } = (await r.tool("oms_agents", ask)).details.run;
	leaf = "other";
	await r.emit("session_tree", { oldLeafId: "first", newLeafId: leaf });
	const look = async () => body(await r.tool("oms_agents", { action: "result", id }));
	assert.match(await look(), /Still working\. Ask again later\.$/);
	assert.match(body(await r.tool("oms_agents", ask)), new RegExp(`^An identical run is already working: ${id}.* its result will arrive as a message`));
	assert.match(await look(), /Still working\. Its result will arrive as a message; do not ask again\.$/);
	writeFileSync(join(r.home, "open"), "");
	await until("its end", () => r.messages.length > 0 || r.notes.some((note) => note.includes(id)));
	assert.equal(r.messages[0]?.message.details.runs[0].id, id);
	assert.equal(r.calls().length, 1);
});

run("recent anchors skip getBranch via parent links, while old, stale sibling and missing-parent anchors fall back", async (r) => {
	const DEPTH = 100_000;
	let leaf = `e${DEPTH - 5}`;
	let missing: string | undefined;
	let wrongParent = false;
	let scans = 0;
	let visited = 0;
	const entry = (id: string): { id: string; parentId: string | null } | undefined => {
		if (id === missing) return undefined;
		if (id === "sib") return { id: "sib", parentId: `e${DEPTH - 10}` };
		const match = /^e(\d+)$/.exec(id);
		if (!match) return undefined;
		const n = Number(match[1]);
		return { id, parentId: n > 0 ? `e${n - 1}` : null };
	};
	const manager = () => ({
		getLeafId: () => leaf,
		getLeafEntry: () => entry(leaf),
		getEntry: (id: string) => {
			visited++;
			return entry(wrongParent ? `e${DEPTH - 5}` : id);
		},
		getBranch: () => {
			scans++;
			const path: { id: string; parentId: string | null }[] = [];
			let cur = entry(leaf);
			while (cur) {
				path.push(cur);
				cur = cur.parentId ? entry(cur.parentId) : undefined;
			}
			return path.reverse();
		},
	});
	Object.assign(r.ctx.sessionManager, manager());
	const ask = (label: string) => r.tool("oms_agents", { action: "ask", task: `${label} FAKE=gate`, provider: "claude", background: true });
	const status = async (id: string) => body(await r.tool("oms_agents", { action: "result", id }));

	// A single recent anchor in a 100k branch is proven without calling getBranch().
	const recent = (await ask("recent")).details.run.id;
	leaf = `e${DEPTH}`;
	visited = 0;
	await r.emit("session_tree", { oldLeafId: `e${DEPTH - 5}`, newLeafId: leaf });
	assert.equal(scans, 0, "recent anchor skips full branch scan");
	assert.equal(visited, 5, "walks only the 5 parent hops to the anchor");
	assert.match(await status(recent), /Still working\. Its result will arrive as a message; do not ask again\.$/);

	// Reload keeps the anchor and still uses the bounded suffix fast path.
	let currentManager = r.ctx.sessionManager;
	Object.defineProperty(r.ctx, "sessionManager", {
		configurable: true,
		get: () => currentManager,
		set: (next) => { currentManager = { ...next, ...manager() }; },
	});
	visited = 0;
	await r.replace("reload", "session-1");
	assert.equal(scans, 0, "reload with recent anchor skips full branch scan");
	assert.equal(visited, 5, "reload walks only the 5 parent hops to the kept anchor");
	assert.match(await status(recent), /Still working\. Its result will arrive as a message; do not ask again\.$/);

	// A missing parent stops the suffix walk and falls back to authoritative getBranch().
	missing = `e${DEPTH - 2}`;
	visited = 0;
	await r.emit("session_tree", { oldLeafId: leaf, newLeafId: leaf });
	assert.equal(scans, 1, "missing parent falls back to getBranch");
	assert.equal(visited, 2, "stops as soon as parent lookup returns undefined");
	assert.match(await status(recent), /Still working\. Ask again later\.$/);
	// A lookup returning the anchor instead of the requested parent is not proof.
	wrongParent = true;
	await r.emit("session_tree", { oldLeafId: leaf, newLeafId: leaf });
	assert.equal(scans, 2);
	assert.match(await status(recent), /Still working\. Ask again later\.$/);
	wrongParent = false;
	missing = undefined;

	// An anchor at the exact 512-entry boundary (511 hops) still hits the fast path.
	leaf = `e${DEPTH - 511}`;
	const boundary = (await ask("boundary")).details.run.id;
	leaf = `e${DEPTH}`;
	scans = 0;
	visited = 0;
	await r.emit("session_tree", { oldLeafId: `e${DEPTH - 511}`, newLeafId: leaf });
	assert.equal(scans, 0, "512th entry in suffix proves both recent and boundary anchors");
	assert.equal(visited, 511);
	assert.match(await status(boundary), /Still working\. Its result will arrive as a message; do not ask again\.$/);

	// An old anchor beyond the suffix bound falls back to getBranch() and stays on-branch.
	leaf = `e${DEPTH - 600}`;
	const old = (await ask("old")).details.run.id;
	leaf = `e${DEPTH}`;
	scans = 0;
	visited = 0;
	await r.emit("session_tree", { oldLeafId: `e${DEPTH - 600}`, newLeafId: leaf });
	assert.equal(scans, 1, "old anchor beyond suffix falls back to getBranch");
	assert.equal(visited, 511, "suffix walk stays bounded before fallback");
	assert.match(await status(old), /Still working\. Its result will arrive as a message; do not ask again\.$/);
	assert.match(await status(recent), /Still working\. Its result will arrive as a message; do not ask again\.$/);

	// A stale sibling anchor alongside recent/old on-branch anchors falls back and is marked away.
	leaf = "sib";
	const stale = (await ask("stale")).details.run.id;
	leaf = `e${DEPTH}`;
	scans = 0;
	await r.emit("session_tree", { oldLeafId: "sib", newLeafId: leaf });
	assert.equal(scans, 1, "stale sibling anchor cannot be proven in suffix and falls back");
	assert.match(await status(stale), /Still working\. Ask again later\.$/);
	assert.match(await status(recent), /Still working\. Its result will arrive as a message; do not ask again\.$/);
	assert.match(await status(old), /Still working\. Its result will arrive as a message; do not ask again\.$/);

	writeFileSync(join(r.home, "open"), "");
	await until("on-branch runs deliver and stale sibling is suppressed", () =>
		r.messages.flatMap(({ message }) => message.details.runs.map((run: { id: string }) => run.id)).length === 3 &&
		r.notes.some((note) => note.includes(stale) && note.includes("another branch")),
	);
	const delivered = r.messages.flatMap(({ message }) => message.details.runs.map((run: { id: string }) => run.id)).sort();
	assert.deepEqual(delivered, [boundary, old, recent].sort());
});

/** What Pi gives a TUI: a widget slot, a theme and the context share. */
function tui(r: Rig) {
	const theme = { fg: (_color: string, text: string) => text, bold: (text: string) => text };
	const seen: { widget?: { render(width: number): string[] }; keys: string[] } = { keys: [] };
	r.ctx.mode = "tui";
	r.ctx.ui.theme = theme;
	r.ctx.thinkingLevel = "high";
	r.ctx.getContextUsage = () => ({ percent: 12, contextWindow: 200_000 });
	r.ctx.ui.setWidget = (key: string, make?: (tui: object, theme: object) => typeof seen.widget) => {
		seen.keys.push(key);
		seen.widget = make?.({ requestRender() {} }, theme);
	};
	const render = (width = 200) => seen.widget?.render(width) ?? [];
	return { seen, render, text: (width = 200) => render(width).join("\n"), up: () => seen.widget !== undefined };
}

run("a [hud] table in the settings reaches Pi as written", async (r) => {
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), '[hud]\nmode = "minimal"\nheight = 12\nmouse = false\n');
	const core = new Core({ onNotice() {}, onRecovered() {}, onLost() {}, onSkew() {}, command: binary });
	assert.deepEqual(await core.hud(), { mode: "minimal", height: 12, mouse: false });
	await core.close();
});

run("the HUD is up from the start, can be switched and asks no model", async (r) => {
	const { seen, render, text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	await until("limits", () => /codex.*90%/.test(text()));
	assert.match(text(), /limits /);

	await r.command("hud off");
	assert.equal(up(), false);
	await r.command("hud compact");
	assert.equal(up(), true);
	assert.match(text(), /codex.*90%/, "what was known stays");
	await r.command("hud minimal");
	assert.equal(render().length, 1);

	await r.command("hud sidebar");
	assert.match(r.notes.at(-1) ?? "", /needs tmux/, "without tmux the lines stay");
	assert.equal(up(), true);
	for (const bad of ["hud nonsense", "hud"]) {
		await r.command(bad);
		assert.match(r.notes.at(-1) ?? "", new RegExp(`Unknown: /oms ${bad}\\..*hud auto\\|compact\\|minimal\\|sidebar\\|off`));
	}
	await r.command("hud height 12");
	assert.match(r.notes.at(-1) ?? "", /keeps 12 rows/);
	await r.command("hud height 1");
	assert.match(r.notes.at(-1) ?? "", /Unknown: \/oms hud height 1\./);
	await r.command("hud height auto");
	assert.match(r.notes.at(-1) ?? "", /follows its content again/);
	assert.deepEqual([...new Set(seen.keys)], ["oms-hud"]);
	assert.deepEqual(r.calls(), []);
	assert.deepEqual(r.messages, []);
});

run("the HUD says when another project waits for the user, and the projects command lists it", async (r) => {
	// A goal paused in another project, as its session keeps it.
	const cache = join(r.home, ".local/state/oms/cache");
	mkdirSync(cache, { recursive: true });
	const elsewhere = join(r.home, "elsewhere");
	mkdirSync(elsewhere);
	execFileSync("git", ["init", "-q"], { cwd: elsewhere });
	execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "work"], { cwd: elsewhere });
	writeFileSync(join(cache, "goal-1"), JSON.stringify({ cwd: elsewhere, state: "paused", until: null, objective: "SECRET",
		id: "g", ci: false, items: [], turns: 0, max_turns: 9, tokens: 0, idle: 0, same: 0, check_secs: 1, checks: [], started_at: 1 }));
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	await until("the cue", () => text().includes("another project waits for you: /oms projects"));
	r.ctx.mode = "rpc";
	await r.command("projects");
	assert.match(r.notes.at(-1) ?? "", /^ {2}elsewhere {2}1 goal paused$/m);
	assert.doesNotMatch(r.notes.at(-1) ?? "", /SECRET/);
	const overview = body(await r.tool("oms_status", { about: "projects" }));
	assert.match(overview, /other project \d+: 1 goal paused/);
	assert.doesNotMatch(overview, /SECRET|elsewhere|goal-1|\.local/);
	assert.deepEqual(r.calls(), [], "no model and no provider");
});

run("the HUD shows a live run, keeps a failure until the next prompt and never speaks to the model", async (r) => {
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);

	await r.tool("oms_agents", { action: "ask", task: "x FAKE=gate", provider: "claude", background: true });
	await until("the run on screen", () => /● agents 1 running/.test(text()));
	writeFileSync(join(r.home, "open"), "");
	await until("its end", () => r.messages.length === 1);
	await until("the run gone from the live part", () => !text().includes("● agents"));
	assert.match(text(), /✓ 1 done/, "a finished run stays for a while");

	const before = r.messages.length;
	await r.tool("oms_agents", { action: "ask", task: "FAKE=crash", provider: "claude" });
	await until("the failure", () => /✗ 1 failed/.test(text()));
	// Every event the HUD listens to, in the order of a turn.
	const asked = mock.method(Core.prototype, "call");
	await r.emit("before_agent_start", { prompt: "한글로 된 목표 🚀", messageType: "user" });
	assert.doesNotMatch(text(), /✗ 1 failed/, "a failure is seen until the user speaks again");
	await until("the limits to be read again", () => asked.mock.calls.some((c) => c.arguments[0] === "providers.list"));
	assert.deepEqual(asked.mock.calls.find(c => c.arguments[0] === "providers.list")?.arguments[1], { accounts_only: true });
	asked.mock.restore();
	await r.emit("tool_execution_start", { toolCallId: "t1", toolName: "bash", args: { command: "npm test" } });
	await r.emit("tool_execution_end", { toolCallId: "t1", toolName: "bash" });
	await r.emit("ui_prompt_start", { kind: "confirm" });
	await r.emit("ui_prompt_end", {});
	await r.emit("model_select", {});
	await r.emit("thinking_level_select", {});
	await r.emit("agent_settled", {});
	await r.emit("user_bash", {});
	assert.match(text(), /▸ 한글로 된 목표 🚀/);
	await r.emit("before_agent_start", { prompt: `# 상태 정리\n\n${"긴 명세입니다. ".repeat(200)}`, messageType: "user" });
	for (const reply of ["계속", "응", "go on.", "OK", "네 계속해줘", "yes, go ahead"]) {
		await r.emit("before_agent_start", { prompt: reply, messageType: "user" });
		assert.match(text(), /▸ 상태 정리 · thinking/, `${reply} keeps the goal`);
	}
	assert.doesNotMatch(text(), /긴 명세/);
	// A short request is a new goal all the same.
	for (const request of ["fix the tests", "배포해줘"]) {
		await r.emit("before_agent_start", { prompt: request, messageType: "user" });
		assert.match(text(), new RegExp(`▸ ${request} · thinking`));
	}
	assert.equal(r.messages.length, before, "no HUD event sends a message or a prompt");
	assert.ok(!r.notes.some((note) => note.startsWith("sent ")));
	assert.deepEqual(r.calls().filter((c) => !c.startsWith("claude")), [], "and asks no model of its own");
});

run("the HUD waits for a question and says so", async (r) => {
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	await r.emit("ui_prompt_start", { kind: "confirm" });
	assert.match(text(), /^! a question waits for your answer/m);
	await r.emit("ui_prompt_end", {});
	assert.doesNotMatch(text(), /a question waits/);
});

run("an expired login of Pi is shown with what to do, until an answer arrives", async (r) => {
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	const answer = (errorMessage?: string) => r.emit("message_end", { message: { role: "assistant", errorMessage } });
	await answer('OAuth refresh failed for openai: OpenAI OAuth token request failed (400): { "error": "invalid_grant" }');
	assert.match(text(), /^! Pi's login for openai has expired: \/login openai, or \/model for another/m);
	await answer();
	assert.doesNotMatch(text(), /has expired/);
});

run("Git counts go on after a change of mode while a reading was due", async (r) => {
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	await r.emit("tool_execution_end", { toolCallId: "t", toolName: "bash" });
	await r.command("hud compact");
	writeFileSync(join(r.repo, "a.txt"), "changed\n");
	await r.emit("tool_execution_end", { toolCallId: "t", toolName: "bash" });
	await until("the change", () => /\b1 file\b/.test(text()));
});

run("a job on a cluster is seen without asking, and oms_status says how to send one", async (r) => {
	const told = async () => body(await r.tool("oms_status", {}));
	assert.doesNotMatch(await told(), /Other computers/, "nothing is said where nothing is registered");
	onCluster(r);
	await r.replace("reload", "session-1");
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	const command = "oms on lab --submit -- --gpus=1 --time=1:00:00 job.sh";
	await r.emit("tool_execution_start", { toolCallId: "a", toolName: "bash", args: { command } });
	const said = execFileSync(binary, command.split(" ").slice(1), { cwd: r.repo, stdio: "pipe" }).toString();
	assert.match(said, /^submitted to lab as job 101;/);
	await r.emit("tool_execution_end", { toolCallId: "a", toolName: "bash" });
	await until("the job", () => /○ lab job 101 pending 1 GPU \d+s/.test(text()));
	const state = await told();
	assert.match(state, /\nOther computers \(oms_machines: how to use them\):\n {2}lab: worked (?:now|\d+ s ago); development; Slurm, OMS may submit jobs of ≤ 2 GPUs, ≤ 4 h, ≤ 4 at once\nStarted there, what lives first:\n {2}m\w+ on lab: job 101, PENDING(?: \([^)]*\))?; seen (?:now|\d+ s ago); commit \w{8}: --gpus=1 --time=1:00:00 job\.sh\nLeft of each plan:/);
	assert.doesNotMatch(state, /oms on NAME/, "how to use them is asked for separately");
	assert.match(body(await r.tool("oms_machines", { about: "machines" })), /^Other computers \(`oms on NAME -- COMMAND`[^]*\n {2}lab: worked [^\n]*\nStarted there, what lives first:\n {2}m\w+ on lab: job 101/);
	// One machine by name is that computer, not its cluster's jobs; a repeat keeps the reading.
	const one = async () => body(await r.tool("oms_machines", { about: "machines", machine: "lab" }));
	assert.match(await one(), /\n {2}lab: [^\n]*\n {4}looked at now:\n {4}/);
	const connections = () => readFileSync(join(r.home, "ssh-calls"), "utf8").split("\n").length;
	const connected = connections();
	await one();
	assert.equal(connections(), connected);
	const looks = () => readFileSync(join(r.home, "far/slurm/calls"), "utf8").split("squeue").length - 1;
	const before = looks();
	await r.emit("agent_settled", {});
	await told();
	assert.equal(looks(), before, "a look is shared for a while");
	// All the user's jobs there, and where 2 GPUs could go: read, and short.
	const clusters = body(await r.tool("oms_machines", { about: "clusters" }));
	assert.match(clusters, /^lab: ok, 1 waiting \(ended: last 24 h\)\n {2}lab 101 a job PENDING \(Priority\), gpu, 1 a100 GPU, OMS m\w+, log \S+slurm-101\.out$/);
	const fit = body(await r.tool("oms_machines", { about: "clusters", gpus: 2, gpu_type: "a100" }));
	assert.match(fit, /^No computer looked at fits a job of 2 a100 GPUs, [^\n]*\n {2}\(local\): [^\n]*\n {2}lab: not eligible: OMS jobs there hold 1 GPUs, and max_gpus = 2$/);
	// Any need asks where; only the machine named, and by the project's own rules.
	assert.match(body(await r.tool("oms_machines", { cpus: 8, machine: "lab" })), /^Where a job of 8 CPUs could go\. [^\n]*\n {2}lab: eligible; partition cpu: 16 of 16 CPUs idle/);
	await assert.rejects(r.tool("oms_machines", { gpus: 1, machine: "labb" }), /no machine `labb`/);
	writeFileSync(join(r.repo, ".oms.toml"), 'deny_machines = ["lab"]');
	assert.match(body(await r.tool("oms_machines", { ram_gb: 8, hours: 1 })), /8 GB memory[^]*\n {2}lab: not eligible: this project's machine policy/);
	const calls = readFileSync(join(r.home, "far/slurm/calls"), "utf8");
	assert.doesNotMatch(calls.split("release 101")[1] ?? "", /scancel|scontrol (?!show )|sbatch/);
	// An end that the HUD sees is drawn, and adds no message and no call of a model.
	const job = join(r.home, "far/slurm/101");
	writeFileSync(join(r.home, "far/slurm/clean.queue"), "");
	const logs = () => r.tool("oms_machines", { machine: "lab", log: "101" });
	await assert.rejects(logs(), /PENDING/);
	const pending = readFileSync(job, "utf8");
	writeFileSync(job, pending.replace(/^.*/, "RUNNING"));
	const logDir = pending.split("\n")[5]!;
	writeFileSync(`${job}.errors`, `${logDir}/train.err\n`);
	writeFileSync(join(logDir, "train.err"), "step=163500/200000\n");
	assert.match(body(await logs()), /101 RUNNING[^]*stdout[^]*missing[^]*stderr[^]*step=163500\/200000/);
	writeFileSync(job, pending.replace(/^.*/, "COMPLETED"));
	const sent = [r.messages.length, r.calls().length];
	const attach = `oms attach ${/(m\w+) on lab/.exec(state)?.[1]}`;
	await r.emit("tool_execution_start", { toolCallId: "c", toolName: "bash", args: { command: attach } });
	execFileSync(binary, attach.split(" ").slice(1), { cwd: r.repo, stdio: "pipe", timeout: 30_000 });
	await r.emit("tool_execution_end", { toolCallId: "c", toolName: "bash" });
	await until("the end", () => /✓ lab job 101 completed/.test(text()));
	const id = attach.split(" ")[2];
	const finished = await r.tool("oms_agents", { action: "result", id, timeout_minutes: 1 });
	assert.match(body(finished), /succeeded|COMPLETED/);
	await assert.rejects(r.tool("oms_agents", { action: "result", id, timeout_minutes: 6 }), /300 seconds/);
	// The same fit, including historical phases, is visible to Pi and the model.
	rmSync(join(r.repo, ".oms.toml"));
	// Replay a measured split: submission to start is 29s, not part of the 9s run.
	const file = join(r.home, ".local/state/oms/runs", id!, "run.json");
	const saved = JSON.parse(readFileSync(file, "utf8"));
	const row = saved.remote.slurm.rows[0];
	row.submitted_at = 100;
	row.started_at = saved.remote.began_at = 129;
	row.ended_at = saved.remote.ended_at = 138;
	saved.remote.preparation_ms = 453;
	saved.remote.transfer_ms = 2222;
	writeFileSync(file, JSON.stringify(saved));
	const compare = () => r.tool("oms_machines", { about: "clusters", cpus: 1, machine: "lab" });
	const compared = await compare();
	const timing = compared.structuredContent.machines[0].timing;
	assert.equal(timing.example, id);
	assert.deepEqual([timing.queue_secs, timing.execution_secs], [29, 9]);
	assert.deepEqual([timing.preparation_ms, timing.transfer_ms, timing.collection_ms], [453, 2222, null]);
	assert.match(body(compared), /prepare 453ms \(n=1\), transfer 2s \(n=1\)/);
	assert.match(body(compared), /queue 29s \(n=1\), execute 9s \(n=1\)/);
	const jobs = JSON.parse(execFileSync(binary, ["jobs", "--cpus", "1", "--json"], { cwd: r.repo, encoding: "utf8" }));
	assert.deepEqual(jobs.machines.find((m: { name: string }) => m.name === "lab")?.timing, timing);
	assert.equal(timing.phase_sum_secs, null, "no result receipt to include");
	assert.deepEqual(timing.history.phase_sum, { samples: 0, range_secs: null });
	assert.match(body(compared), /phase sum unknown \(n=0\)/);
	assert.equal(timing.through_collection_ms, null);
	assert.match(body(compared), /request to collection unknown \(n=0\)/);
	assert.equal(timing.history.transfer.samples, 1);
	assert.equal(timing.history.transfer.range_secs, null);
	assert.match(body(compared), new RegExp(`${id}, history as of ${timing.history.latest_at} .*transfer ${timing.transfer_secs}s \\(n=1\\)`));
	const reads = connections();
	assert.deepEqual((await compare()).structuredContent.machines[0].timing, timing);
	assert.equal(connections(), reads, "formatting the history adds no SSH");
	const preview = (command: string, gpus = 1) => r.tool("oms_machines", { machine: "lab", command, gpus });
	const match = await preview(saved.remote.command);
	assert.match(body(match), /History filtered by command and snapshot/);
	assert.deepEqual(match.structuredContent.machines[0].timing, timing);
	assert.equal((await preview(saved.remote.command, 0)).structuredContent.machines[0].timing, null);
	assert.equal((await preview("echo not-run")).structuredContent.machines[0].timing, null);
	assert.equal(connections(), reads, "looking up commands reuses the same cluster observation");
	for (const change of [
		{ optional_steps: [1] }, { parent: { run: "m123", attempt: null, condition: "verified" } },
		{ rows: [{...row, partition: "absent"}] }, { rows: [{...row, limit: 5 * 3600}] },
	]) {
		writeFileSync(file, JSON.stringify({...saved, remote: {...saved.remote, slurm: {...saved.remote.slurm, ...change}}}));
		assert.equal((await preview(saved.remote.command)).structuredContent.machines[0].timing, null, JSON.stringify(Object.keys(change)));
	}
	// Replay separate controller endpoints for that exact Slurm attempt.
	const remote = saved.remote;
	const ended = Date.now() - 1000;
	remote.requested_ms = ended - 60_123;
	remote.started_ms = remote.requested_ms + 500;
	remote.started_at = Math.floor(remote.started_ms / 1000);
	remote.results = ["result.csv"];
	writeFileSync(file, JSON.stringify(saved));
	const dir = join(r.home, ".local/state/oms/remote/files");
	mkdirSync(dir, {recursive: true});
	writeFileSync(join(dir, `${id}-100.json`), JSON.stringify({schema: 2, run: id, machine: "lab", project: remote.place,
		tree: remote.tree, attempt: 100, collected: "complete", collection_ms: 365, completed_ms: ended, later_runs: [], files: []}));
	const collected = await compare();
	const observed = collected.structuredContent.machines[0].timing;
	assert.equal(observed.through_collection_ms, 60_123);
	assert.equal(observed.phase_sum_secs, 41);
	assert.match(body(collected), /request to collection 60s \(n=1\)/);
	assert.equal(connections(), reads, "observing the receipt adds no SSH");
	const cli = JSON.parse(execFileSync(binary, ["jobs", "--cpus", "1", "--json"], { cwd: r.repo, encoding: "utf8" }));
	assert.deepEqual(cli.machines.find((m: { name: string }) => m.name === "lab")?.timing, observed);
	assert.deepEqual([r.messages.length, r.calls().length], sent);
});

run("the HUD follows the checks of the commit here, and hears of a push", async (r) => {
	const answer = onGitHub(r);
	answer(null, {});
	const { text, up } = tui(r);
	await r.emit("session_start");
	await until("the widget", up);
	await until("the checks", () => /PR #5 · ● CI 1 of 1 running/.test(text()));
	const asked = () => readFileSync(join(r.home, "gh-calls"), "utf8").split("\n").length - 1;
	assert.equal(asked(), 1);
	// What has nothing to do with GitHub asks nothing, and the core still has its answer.
	await r.emit("tool_execution_start", { toolCallId: "a", toolName: "bash", args: { command: "echo push" } });
	await r.emit("tool_execution_end", { toolCallId: "a", toolName: "bash" });
	await r.emit("agent_settled", {});
	answer("FAILURE", { reviewDecision: "CHANGES_REQUESTED" });
	await new Promise((resolve) => setTimeout(resolve, 600));
	assert.equal(asked(), 1);
	await r.emit("tool_execution_start", { toolCallId: "b", toolName: "bash", args: { command: "git push -u origin x" } });
	// The turn ends while GitHub still answers: what the core has kept must not win.
	const waiting = join(r.home, `gh.hold-${execFileSync("git", ["rev-parse", "HEAD"], { cwd: r.repo }).toString().trim()}`);
	writeFileSync(waiting, "");
	await r.emit("tool_execution_end", { toolCallId: "b", toolName: "bash" });
	await r.emit("agent_settled", {});
	await until("the question", () => asked() === 2);
	rmSync(waiting);
	await until("the failure", () => /PR #5 · ✗ CI 1 of 1 failed · changes requested/.test(text()));
	assert.equal(asked(), 2);
	const said = body(await r.tool("oms_status", {}));
	assert.match(said, /\nGitHub someone\/thing, checks of \w{8}: 1 failed\n {2}failed: test https:\S+\n {2}PR #5 into main: open, changes requested; A change https:\S+\n/);
	// Another commit: its checks are not those of the old one, also while nobody knows its own.
	const git = (...args: string[]) => execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { cwd: r.repo }).toString().trim();
	const commit = async () => {
		git("commit", "-qm", "n", "--allow-empty");
		const held = join(r.home, `gh.hold-${git("rev-parse", "HEAD")}`);
		writeFileSync(held, "");
		const before = asked();
		await r.emit("tool_execution_end", { toolCallId: "c", toolName: "bash" });
		await until("the question", () => asked() > before);
		return held;
	};
	answer("SUCCESS");
	const slow = await commit();
	assert.doesNotMatch(text(), /CI|PR #5/);
	answer(null);
	const last = await commit();
	rmSync(last);
	await until("the newest commit", () => /● CI 1 of 1 running/.test(text()));
	// The answer about the one before comes now, and green.
	rmSync(slow);
	await new Promise((resolve) => setTimeout(resolve, 500));
	assert.match(text(), /● CI 1 of 1 running/);
});

for (const mode of ["print", "json"]) {
	run(`in ${mode} mode the HUD registers no widget and starts no core`, async (r) => {
		const widgets: string[] = [];
		r.ctx.mode = mode;
		r.ctx.ui.setWidget = (key: string) => widgets.push(key);
		const marker = join(r.home, "core-started");
		// The core is the program the extension runs; a wrapper that leaves a mark shows any start.
		writeFileSync(join(r.home, "wrapper"), `#!/bin/sh\n: >'${marker}'\nexec '${process.env.OMS_BIN}' "$@"\n`, { mode: 0o755 });
		process.env.OMS_BIN = join(r.home, "wrapper");
		await r.emit("session_start");
		await r.emit("before_agent_start", { prompt: "go", messageType: "user" });
		await r.emit("tool_execution_start", { toolCallId: "t", toolName: "bash", args: { command: "ls" } });
		await r.emit("agent_settled", {});
		await r.command("hud compact");
		await new Promise((resolve) => setTimeout(resolve, 600));
		assert.deepEqual(widgets, [], "a widget slot is touched only in a TUI");
		assert.equal(existsSync(marker), false, "the HUD alone starts no core");
		assert.deepEqual(r.messages, []);
	});
}

/** A turn the goal started: its tool calls, its tokens, how it ended. */
async function goalTurn(r: Rig, tools: number, end: object = {}, retried = false): Promise<void> {
	await r.emit("before_agent_start", { messageType: "custom", message: { customType: "oms-goal" } });
	for (let n = 0; n < tools; n++) await r.emit("tool_execution_start", { toolCallId: `g${n}`, toolName: "bash", args: {} });
	// Pi retried an error itself, and the retry worked.
	if (retried) await r.emit("message_end", { message: { role: "assistant", stopReason: "error", errorMessage: "429 Too Many Requests" } });
	await r.emit("message_end", { message: { role: "assistant", usage: { input: 100, output: 20 }, stopReason: "stop", ...end } });
	await r.emit("agent_settled", { aborted: false });
}

/** A turn of the user's in which the model calls `oms_goal`; returns what the tool said. */
async function userTurn(r: Rig, prompt: string, goal: object, end: object = {}): Promise<string> {
	r.ctx.isIdle = () => false;
	await r.emit("before_agent_start", { prompt, messageType: "user" });
	await r.emit("tool_execution_start", { toolCallId: "u", toolName: "oms_goal", args: goal });
	const said = body(await r.tool("oms_goal", goal));
	await r.emit("message_end", { message: { role: "assistant", usage: { input: 100, output: 20 }, stopReason: "stop", ...end } });
	r.ctx.isIdle = () => true;
	await r.emit("agent_settled", { aborted: false });
	return said;
}

run("a stalled repository cannot erase the goal and stop rule at compaction", async (r) => {
	await r.tool("oms_goal", { action: "set", objective: "finish checks", criteria: [{ text: "review" }], stop_when: "never upload" });
	const call = Core.prototype.call;
	const slow = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "workspace.status") return new Promise<never>(() => {});
		return call.apply(this, args);
	});
	try {
		await r.emit("session_compact", { compactionEntry: { id: "slow", summary: "Pi summary", timestamp: new Date(42).toISOString() } });
		const messages = [{ role: "compactionSummary", summary: "Pi summary", timestamp: 42 }];
		const next = await r.emit("context_with_system", { messages });
		assert.match(next?.messages[0].summary ?? "", /finish checks[^]*never upload[^]*Workspace: .*unknown/);
	} finally { slow.mock.restore(); }
});

run("limited requests record every turn but only read balances for progress", async (r) => {
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\ntokens = 500\n");
	const call = Core.prototype.call;
	const deferred: boolean[] = [];
	const writes = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "usage.turn") deferred.push((args[1] as Methods["usage.turn"][0]).defer_budget === true);
		return call.apply(this, args);
	});
	try {
		await r.emit("before_agent_start", { prompt: "check", messageType: "user" });
		const usage = { input: 12, output: 5, cacheRead: 3, cacheWrite: 0 };
		for (const [i, toolName] of ["read", "bash", "bash", "oms_agents", "oms_team", ""].entries()) {
			await r.emit("turn_start", { timestamp: Date.now() });
			const result = await r.emit("turn_end", { messageEntryId: `entry${i}`, outcome: "completed", entries: [],
				message: { role: "assistant", provider: "test", model: "small", usage, stopReason: toolName ? "toolUse" : "stop" },
				toolResults: toolName ? [{ toolName, isError: i === 2 }] : [] });
			if (i >= 2 && i <= 4) assert.match(JSON.stringify(result), new RegExp(`${500 - 20 * (i + 1)} tokens`));
		}
		assert.deepEqual(deferred, [true, true, false, false, false, true]);
	} finally { writes.mock.restore(); }
});

run("a failed turn write cannot show the previous turn's remaining budget", async (r) => {
	const call = Core.prototype.call;
	let n = 0;
	const writes = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] === "usage.turn") return ++n === 1 ? Promise.resolve({ recorded: true, budget: "previous balance" }) : Promise.reject(new Error("disk full"));
		return call.apply(this, args);
	});
	try {
		await r.emit("before_agent_start", { prompt: "check", messageType: "user" });
		for (const toolName of ["read", "bash"]) {
			await r.emit("turn_start", { timestamp: Date.now() });
			const result = await r.emit("turn_end", { messageEntryId: toolName, message: { role: "assistant" },
				outcome: "completed", entries: [], toolResults: [{ toolName, isError: toolName === "bash" }] });
			assert.doesNotMatch(JSON.stringify(result ?? {}), /previous balance/);
		}
		assert.equal(n, 2);
	} finally { writes.mock.restore(); }
});

run("one request keeps the original turn, five cuts and the actual model across 31 replies", async (r) => {
	await r.emit("before_agent_start", { prompt: "check", messageType: "user" });
	await r.emit("agent_start");
	const usage = { input: 12, output: 5, cacheRead: 3, cacheWrite: 1 };
	const models = [...Array(5).fill("small"), ...Array(6).fill("large"), ...Array(20).fill("small")];
	for (const [i, model] of models.entries()) {
		if (i && model !== models[i - 1]) await r.emit("model_select", { source: "set", model: { provider: "test", id: model } });
		await r.emit("turn_start", { timestamp: Date.now() });
		await r.emit("turn_end", { messageEntryId: `reply${i}`, outcome: "completed", entries: [],
			message: { role: "assistant", provider: "test", model, usage, stopReason: i < 30 ? "toolUse" : "stop" },
			toolResults: i < 30 ? [{ toolName: "read", isError: i === 11 }] : [] });
		if (i >= 10 || i % 2 === 0) continue;
		await r.emit("session_before_compact", { reason: "threshold", branchEntries: [],
			preparation: { fileOps: { read: new Set(), written: new Set(), edited: new Set() } } });
		const compactionEntry = { id: `cut${i}`, summary: "same", timestamp: new Date().toISOString(), usage };
		await r.emit("session_compact", { compactionEntry });
		await r.emit("session_compact", { compactionEntry });
	}
	await r.emit("agent_settled", { aborted: false });
	const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
	const turns = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn");
	assert.equal(turns.length, 36);
	assert.equal(new Set(turns.map(t => t.id)).size, 36);
	assert.equal(new Set(turns.map(t => t.request_root)).size, 1);
	assert.equal(turns.filter(t => t.initial === true).length, 1);
	assert.equal(turns[0].initial, true);
	assert.deepEqual(turns.filter(t => !t.compaction).map(t => t.model), models.map(model => `test/${model}`));
	assert.equal(turns.filter(t => t.compaction && t.model == null).length, 5);
	for (const { usage: u } of turns) assert.deepEqual([u.input_tokens, u.output_tokens, u.cached_tokens, u.cache_write_tokens], [16, 5, 3, 1]);
});

run("only a saved manual compaction can start accounting without a prompt", async (r) => {
	const start = (reason: string) => r.emit("session_before_compact", { reason, branchEntries: [],
		preparation: { fileOps: { read: new Set(), written: new Set(), edited: new Set() } } });
	const saved = (id: string) => r.emit("session_compact", { compactionEntry: {
		id, timestamp: new Date().toISOString(), summary: "cut", usage: { input: 12, output: 5, cacheRead: 3, cacheWrite: 0 },
	} });
	await start("manual");
	await r.emit("session_compact_failed", { aborted: true });
	await saved("late");
	await start("manual");
	await r.emit("session_tree", { oldLeafId: "other" });
	await saved("moved");
	await start("overflow");
	await saved("retry");
	await start("manual");
	await saved("ok");
	await saved("repeated");
	const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
	const turns = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn");
	assert.equal(turns.length, 1);
	assert.equal(turns[0].compaction, true);
	assert.equal(turns[0].usage.input_tokens, 15);
	assert.equal(r.calls().length, 0);
});

run("a saved cut never searches the whole branch or crosses a substantive entry", async (r) => {
	const first = { type: "compaction", id: "first", summary: "same", timestamp: new Date().toISOString(),
		firstKeptEntryId: "prompt", tokensBefore: 99, parentId: "prompt" } as const;
	const latest = {...first, id:"last"};
	let scans = 0;
	r.ctx.sessionManager.getBranch = () => { scans++; return [first, latest]; };
	for (const n of [1, 512, 513]) {
		let visited = 0;
		r.ctx.sessionManager.getLeafEntry = () => ({ type:"custom", id:String(n), parentId:String(n - 1) });
		r.ctx.sessionManager.getEntry = (id: string) => {
			visited++;
			return id === "0" ? latest : { type:"label", id, parentId:String(Number(id) - 1) };
		};
		assert.equal(savedCompaction(r.ctx, first), n > 512 ? undefined : latest);
		assert.equal(visited, Math.min(n, 512));
	}
	for (const type of ["message", "model_change", "context_edit"]) {
		r.ctx.sessionManager.getLeafEntry = () => ({ type, id:"other", parentId:"0" });
		assert.equal(savedCompaction(r.ctx, first), undefined);
	}
	assert.equal(scans, 0);
});

run("only the same saved threshold cut can be carried into a starting prompt", async (r) => {
	let leaf = { type: "compaction", summary: "cut", timestamp: new Date().toISOString(), id: "first",
		usage: { input: 24, output: 2, cacheRead: 0, cacheWrite: 0 } };
	let extra: string | undefined;
	r.ctx.sessionManager.getLeafEntry = () => extra ? { id: "meta", type: extra, parentId: leaf.id } : leaf;
	r.ctx.sessionManager.getEntry = (id: string) => id === leaf.id ? leaf : undefined;
	const expected = ["steer", "followUp", "none", "busy", "custom", "thinking_level_change"];
	for (const change of ["session_tree", "model_select", "agent_settled", "input", "leaf", "message", "context_edit", ...expected]) {
		extra = undefined;
		await r.emit("session_before_compact", { reason: "threshold", willRetry: false, branchEntries: [],
			preparation: { fileOps: { read: new Set(), written: new Set(), edited: new Set() } } });
		leaf = { ...leaf, id: change };
		await r.emit("session_compact", { compactionEntry: leaf });
		if (change === "leaf") leaf = { ...leaf, id: "other" };
		else if (["custom", "thinking_level_change", "message", "context_edit"].includes(change)) extra = change;
		else if (change === "busy") {
			r.ctx.isIdle = () => false;
			await r.emit("input", { source: "rpc", text: "not queued" });
			r.ctx.isIdle = () => true;
		} else if (change === "steer" || change === "followUp") await r.emit("input", { source: "interactive", text: "queued", streamingBehavior: change });
		else if (change !== "none") await r.emit(change, { source: "rpc", text: "new", aborted: true });
		await r.emit("before_agent_start", { prompt: "check", messageType: "user" });
		await r.emit("agent_settled", { aborted: false });
	}
	const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
	const turns = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn");
	assert.deepEqual(turns.map(row => row.compaction), expected.map(() => true));
	assert.equal(new Set(turns.map(row => row.request_root)).size, expected.length);
});

run("an empty compaction checkpoint does not inspect the workspace", async (r) => {
	await r.command("quota"); // The core is already running but no work needs a bridge.
	const calls = mock.method(Core.prototype, "call");
	try {
		await r.emit("session_compact", { compactionEntry: { id: "quiet", summary: "Pi summary", timestamp: new Date(42).toISOString() } });
		const methods = calls.mock.calls.map(c => c.arguments[0]);
		assert.ok(methods.includes("goal.get"));
		assert.ok(!methods.includes("workspace.status"), "no repository summary to project");
		assert.ok(!methods.includes("agent.list"));
	} finally { calls.mock.restore(); }
});

run("only Pi file operations refresh a path during compaction, including nested calls", async (r) => {
	const names = (dir: string) => Array.from({ length: 54 }, (_, i) => `${dir}/${i}`);
	const read = new Set([...names("src"), "out/3"]), written = new Set(names("out").slice(0, 30)), edited = new Set(names("out").slice(25));
	const op = (name: string, path: string) => ({ type: "toolCall", name, arguments: { path } });
	const branchEntries = [
		{ type: "message", message: { role: "assistant", content: [op("read", "src/1"), op("write", "out/1")] } },
		{ type: "message", message: { role: "toolResult", nestedCalls: { calls: [op("read", "src/2"), op("edit", "out/2"), op("read", "out/3")] } } },
		{ type: "message", message: { role: "assistant", content: [op("grep", "src/0"), op("ls", "out/25")] } },
	];
	await r.emit("session_before_compact", { preparation: { fileOps: { read, written, edited } }, branchEntries });
	assert.equal(read.size, 50);
	assert.equal(new Set([...written, ...edited]).size, 50);
	assert.ok(read.has("src/1") && read.has("src/2") && !read.has("out/3"));
	assert.ok(written.has("out/1") && written.has("out/2") && written.has("out/3"));
	assert.ok(!read.has("src/0"), "grep must not revive an older read");
	assert.ok(!written.has("out/25") && !edited.has("out/25"), "a directory listing is not a file operation");
});

run("only a successful Pi compaction bridges local goal state, once per projected summary", async (r) => {
	await r.tool("oms_goal", { action: "set", objective: "keep the Korean notes", criteria: [{ text: "review" }], stop_when: "never upload" });
	const messages = [{ role: "system", content: "unchanged" }, { role: "compactionSummary", summary: "Pi summary", timestamp: 42 }];
	const projected = async () => (await r.emit("context_with_system", { messages: structuredClone(messages) }))?.messages ?? messages;
	await r.emit("session_compact_failed", { aborted: true });
	assert.deepEqual(await projected(), messages);
	for (let i = 0; i < 10; i++) {
		await r.emit("session_compact", { compactionEntry: { id: `c${i}`, summary: "Pi summary", timestamp: new Date(42).toISOString() } });
		const next = await projected();
		assert.deepEqual(next[0], messages[0]);
		assert.match(next[1].summary, /^Pi summary[^]*keep the Korean notes[^]*never upload[^]*Workspace:/);
		assert.equal(next[1].summary.split("keep the Korean notes").length, 2);
		assert.ok(Buffer.byteLength(next[1].summary) <= 4100);
		await r.emit("session_compact_failed", { aborted: false });
		assert.deepEqual(await projected(), next);
	}
	for (const [timestamp, summary] of [[42, "different history"], [41, "Pi summary"]]) {
		const changed = [{ role: "compactionSummary", summary, timestamp }];
		const old = await r.emit("context_with_system", { messages: structuredClone(changed) });
		assert.deepEqual(old?.messages ?? changed, changed, "an unrelated summary never inherits this checkpoint");
	}
	await r.emit("model_select", {});
	assert.deepEqual(await projected(), messages, "a model switch invalidates the projected checkpoint");
	const pending = r.emit("session_compact", { compactionEntry: { id: "late", summary: "Pi summary", timestamp: new Date(42).toISOString() } });
	await r.emit("session_tree", { oldLeafId: "a", newLeafId: "b" });
	await pending;
	assert.deepEqual(await projected(), messages);
	assert.equal(r.messages.length, 0, "no wake or durable conversation copy");
	assert.equal(r.calls().length, 0);
});

run("the model writes only what changed in a summary, and Pi the whole one where that fails", async (r) => {
	const kept = ["## Goal", "- 노트를 유지한다", "## Constraints & Preferences", "- 외부 전송 금지"];
	const text = [...kept, "## Progress", "### Done", "- [x] old", "- [x] older", "### In Progress", "- [ ] review"].join("\n");
	const lists = "\n\n<read-files>\na.txt\n</read-files>\n\n<modified-files>\nb.txt\n</modified-files>";
	const details = { readFiles: ["a.txt"], modifiedFiles: ["b.txt"] };
	const asked: any[] = [];
	let answer: any;
	const model = (r.ctx.model = { ...r.ctx.model, reasoning: true });
	r.ctx.modelRegistry.streamSimple = (model: any, context: any, options: any) => {
		asked.push({ model, options, text: context.messages[0].content[0].text });
		return { result: async () => ({ stopReason: "stop", usage: { output: 7 }, content: [{ type: "text", text: answer }], ...(typeof answer === "object" && answer) }) };
	};
	const stop = new AbortController();
	const compact = async (says: any, entry: object = {}, previousSummary: string | undefined = text + lists, turn = [{ role: "user", content: "지금 요청", timestamp: 2 }]) => {
		answer = says;
		const preparation = { messagesToSummarize: [{ role: "user", content: "앞 부분", timestamp: 1 }], turnPrefixMessages: turn,
			firstKeptEntryId: "k", tokensBefore: 9, previousSummary, fileOps: { read: new Set(["c.txt"]), written: new Set(), edited: new Set() } };
		const result = await r.emit("session_before_compact", { preparation, signal: stop.signal,
			branchEntries: [{ type: "compaction", id: "e", summary: previousSummary, details, fromHook: true, ...entry }] });
		return { result, preparation };
	};
	const edits = "@@ 7-8\n- [x] both\n@@ +10\n## Current Request\n- 지금 요청\n@@ 1-4";
	const { result: { compaction } } = await compact(edits);
	assert.equal(compaction.summary, [...kept, "## Progress", "### Done", "- [x] both", "### In Progress", "- [ ] review", "## Current Request", "- 지금 요청"].join("\n")
		+ lists.replace("a.txt", "a.txt\nc.txt"), "the user's own words stay, and so do the files of the summary before");
	assert.deepEqual(compaction.details, { readFiles: ["a.txt", "c.txt"], modifiedFiles: ["b.txt"] });
	assert.deepEqual([compaction.firstKeptEntryId, compaction.tokensBefore, compaction.usage], ["k", 9, { output: 7 }]);
	assert.match(asked[0].text, /앞 부분[^]*지금 요청[^]*\n4\t- 외부 전송 금지\n[^]*\n10\t- \[ \] review\n<\/summary>/);
	assert.ok(!asked[0].text.includes("a.txt") && !asked[0].text.includes("too long"));
	assert.deepEqual([asked[0].model, asked[0].options.reasoning], [model, "high"]);
	await compact("@@ 1-1\n## Goal", {}, text + "\n" + "s".repeat(40_000));
	assert.match(asked[1].text, /delete about 1\d\d characters/);
	// Pi gets what it needs to go on alone: the text without the lists, and the lists as its own.
	r.notes.length = 0;
	for (const bad of ["Here is the summary", "@@ 7-8\n@@ 8-9", "@@ 11\nx", "@@ 9-7", "@@ 7\nx\n@@ 9,2\ny", { stopReason: "length" }, { stopReason: "error", errorMessage: "overloaded" }]) {
		const { result, preparation } = await compact(bad);
		assert.equal(result, undefined);
		assert.equal(preparation.previousSummary, text);
		assert.deepEqual([[...preparation.fileOps.read].sort(), [...preparation.fileOps.edited]], [["a.txt", "c.txt"], ["b.txt"]]);
	}
	assert.equal(r.notes.length, 7);
	assert.match(r.notes[6]!, /Pi writes it anew: overloaded/);
	// As models vary the form. None of it may stay in the text, where it would be for good.
	const lines = text.split("\n");
	for (const [says, from, count, ...fresh] of [
		["Sure:\n```\n@@ 7 - 8 @@\n7\t- [x] both\n\n@@+10\n- more\n```", 6, 2, "- [x] both"],
		["@@ 7\u20138\r\n- [x] both\r\n\r\n  @@ + 10\r\n- more\r\n", 6, 2, "- [x] both"],
		[{ content: [{ type: "text", text: "@@ 7-8\n- [x] both" }, { type: "text", text: "@@ +10\n- more" }] }, 6, 2, "- [x] both"],
		["@@ 8\n```\n@@ -1 +1 @@\n```\n@@ +10\n- more", 7, 1, "```", "@@ -1 +1 @@", "```"],
	] as const) assert.equal((await compact(says, {}, text, [])).result.compaction.summary.split("\n\n<")[0], [...lines.toSpliced(from, count, ...fresh), "- more"].join("\n"));
	// Neither a heading within the constraints nor a range that runs on takes them away.
	const own = ["## Constraints & Preferences", "### Git", "- never push", "```", "# note", "```", "- no network"];
	for (const says of ["@@ 2-7", "@@ 1-9\n## Progress\n- [x] merged"]) {
		const { result } = await compact(says, {}, [...own, "## Progress", "- [ ] merge"].join("\n"), []);
		assert.equal(result.compaction.summary.split("\n\n<")[0], [...own, "## Progress", says.length > 9 ? "- [x] merged" : "- [ ] merge"].join("\n"));
	}
	assert.equal((await compact("@@ 7\n- network for tests only", {}, own.join("\n"), [])).result.compaction.summary.split("\n\n<")[0], [...own.slice(0, 6), "- network for tests only"].join("\n"));
	// What the user asked in the turn that is cut stands there, also where the model does not write it.
	const last = async (says: string, before: string) => (await compact(says, {}, before)).result.compaction.summary.split("\n\n<")[0].split("## Current Request\n").slice(1);
	assert.deepEqual(await last("@@ 7-8\n- [x] both", text), ["[User]: 지금 요청"]);
	assert.deepEqual(await last("@@ 1\n## Goal", `${text}\n## Current Request\n- 옛 요청\n- half of it`), ["- 옛 요청\n- half of it\n[User]: 지금 요청"], "which is no reason to drop the one before");
	assert.deepEqual(await last("@@ 1\n## Goal", `${text}\n## Current Request\n[User]: 지금 요청\n- half of it`), ["[User]: 지금 요청\n- half of it"]);
	// A status edit is not evidence that the user's correction survived the cut.
	const changed = `${text}\n## Current Request\n- 옛 요청`;
	assert.deepEqual(await last("@@ 12\n- tests pending", changed), ["- tests pending\n[User]: 지금 요청"]);
	assert.deepEqual(await last("@@ 12\n- 지금 요청 아님", changed), ["- 지금 요청 아님\n[User]: 지금 요청"]);
	const split = ["x".repeat(3991) + "🔬" + "y".repeat(4000), "작업 B만 취소"].map((content) => ({ role: "user", content, timestamp: 2 }));
	const carried = (await compact("@@ 12\n- tests pending", {}, changed, split)).result.compaction.summary.split("- tests pending\n")[1].split("\n\n<")[0];
	assert.match(carried, /^\[User\]: x+[^]*\[User\]: 작업 B만 취소$/);
	assert.ok(carried.isWellFormed() && carried.length <= 4000);
	const headed = [{ role: "user", content: `${"가".repeat(4200)}\n## 수정 사항\n작업 B만 취소`, timestamp: 2 }];
	const repeat = async (before: string) => (await compact("@@ 1\n## Goal", {}, before, headed)).result.compaction.summary.split("\n\n<")[0];
	const first = await repeat(changed);
	assert.ok(first.endsWith("\n## 수정 사항\n작업 B만 취소"));
	assert.equal(await repeat(first), first, "a heading in the request must not split a saved correction");
	const empty = `${text}\n- keep ## Current Request short\n## Current Request`;
	assert.equal((await compact("@@ 1\n## Goal", {}, empty)).result.compaction.summary.split("\n\n<")[0], `${empty}\n[User]: 지금 요청`);
	assert.deepEqual(await last("@@ 1\n## Goal", `${changed}\n## Progress\n- 지금 요청`), ["- 옛 요청\n[User]: 지금 요청\n## Progress\n- 지금 요청"]);
	// One failure that passes is asked again.
	r.notes.length = 0;
	const real = r.ctx.modelRegistry.streamSimple;
	let failed = 0;
	r.ctx.modelRegistry.streamSimple = (...all: any[]) => (failed++ ? real(...all) : { result: async () => ({ stopReason: "error", errorMessage: "429", content: [] }) });
	assert.ok((await compact(edits)).result.compaction);
	assert.deepEqual(r.notes, []);
	r.ctx.modelRegistry.streamSimple = real;
	// Lists that are not exactly those of this branch's last entry stay in the text.
	for (const other of [{ summary: "other branch" }, { details: { ...details, readFiles: [] } }, { details: undefined }, { fromHook: undefined }])
		assert.equal((await compact("no", other)).preparation.previousSummary, text + lists);
	const calls = asked.length;
	assert.equal((await compact(edits, {}, "")).result, undefined, "a first summary is Pi's own");
	assert.equal(asked.length, calls);
	r.ctx.model = { provider: "paid", id: "paid", baseUrl: "https://paid.example" };
	r.ctx.modelRegistry.isUsingOAuth = () => false;
	assert.deepEqual((await compact(edits)).result, { cancel: true });
	assert.equal(asked.length, calls, "a model that OMS refuses is not asked for a summary either");
	r.ctx.model = model;
	r.ctx.modelRegistry.isUsingOAuth = () => true;
	stop.abort();
	r.notes.length = 0;
	await compact({ stopReason: "aborted" });
	assert.deepEqual(r.notes, [], "who stops it needs no word about it");
});

run("a goal check cannot be approved for another session or after cancellation", async (r) => {
	r.ctx.mode = "rpc";
	r.ctx.hasUI = true;
	const start = { action: "set", objective: "original goal", check: "true" };
	r.ctx.ui.confirm = async () => {
		r.ctx.sessionManager.getSessionId = () => "session-2";
		return true;
	};
	await assert.rejects(r.tool("oms_goal", start), /Session changed/);
	await assert.rejects(r.tool("oms_goal", { action: "status" }), /no goal/);
	const cancel = new AbortController();
	r.ctx.ui.confirm = async () => { cancel.abort(); return true; };
	await assert.rejects(r.tool("oms_goal", start, cancel.signal), /abort/i);
	await assert.rejects(r.tool("oms_goal", { action: "status" }), /no goal/);
});

for (const interruption of ["next turn", "reload", "earlier receipt"]) {
	run(`a check overtaken by ${interruption} cannot settle a later turn`, async (r) => {
		r.ctx.mode = "rpc";
		r.ctx.isIdle = () => true;
		r.ctx.hasPendingMessages = () => false;
		r.ctx.hasUI = true;
		r.ctx.ui.confirm = async () => true;
		const check = "echo once >> attempts; while [ ! -f released ]; do sleep 0.02; done; exit 1";
		const session = r.ctx.sessionManager.getSessionId();
		const peer = new Core({ onNotice() {}, onLost() {}, onRecovered() {} });
		try {
			await r.tool("oms_goal", { action: "set", objective: "test interruption", check });
			const { goal } = await peer.call("goal.get", { session });
			assert.ok(goal?.id);
			if (interruption === "earlier receipt") {
				writeFileSync(join(r.repo, "released"), "");
				const { run } = await peer.call("job.start", { command: check, cwd: r.repo, session, env: {}, goal_check: { id: goal.id, turn: 0 } });
				assert.equal((await peer.call("agent.wait", { id: run.id })).run.status, "failed");
			} else {
				await goalTurn(r, 1);
				await until("the check", () => existsSync(join(r.repo, "attempts")));
				if (interruption === "reload") {
					await r.replace("reload", session);
					await r.tool("oms_goal", { action: "status" });
				}
				writeFileSync(join(r.repo, "released"), "");
			}
			writeFileSync(join(r.repo, "a.txt"), "new work");
			await goalTurn(r, 1);
			const read = async () => (await peer.call("goal.get", { session })).goal;
			let latest = await read();
			for (let i = 0; i < 100 && latest?.state === "active" && !latest.turns; i++) {
				await new Promise((done) => setTimeout(done, 20));
				latest = await read();
			}
			assert.equal(latest?.state, "paused");
			assert.equal(latest.turns, 1);
			assert.deepEqual(latest.checks, []);
			assert.match(latest.reason ?? "", /interrupted|earlier turn/);
			assert.equal(readFileSync(join(r.repo, "attempts"), "utf8"), "once\n");
			assert.equal(r.messages.length, 0);
		} finally {
			await peer.close();
		}
	});
}

/** With how many notes follow it: that the goal is paused, and that the cancel failed. */
for (const [when, count] of [["in the next turn", 2], ["in a turn that began as it started", 2], ["on another branch", 1], ["after a reload", 0]] as const) {
	run(`a goal check whose cancel failed is ${count === 2 ? "told to the user once" : "no news"} ${when}`, async (r) => {
		Object.assign(r.ctx, { mode: "rpc", isIdle: () => true, hasPendingMessages: () => false, hasUI: true });
		r.ctx.ui.confirm = async () => true;
		let path = ["root", "asked"];
		const entries = { getLeafId: () => path.at(-1), getBranch: () => path.map((id) => ({ id })) };
		Object.assign(r.ctx.sessionManager, entries);
		const next = async () => {
			path.push("prompt");
			await r.emit("before_agent_start", { messageType: "user", prompt: "and this" });
		};
		// The core stops the check all the same. What it says of that comes when the test wants it.
		const call = Core.prototype.call;
		const reply = Promise.withResolvers<never>();
		const core = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
			const answer = call.apply(this, args);
			if (args[0] === "job.start" && when === "in a turn that began as it started") return answer.then((started) => next().then(() => started));
			return args[0] === "agent.cancel" ? Promise.all([answer, reply.promise]) : answer;
		});
		const asked = () => core.mock.calls.map(({ arguments: [method] }) => method).filter((method) => /^(job\.start|agent\.(wait|cancel))$/.test(method));
		try {
			await r.tool("oms_goal", { action: "set", objective: "test a failed cancel", check: "sleep 30" });
			await goalTurn(r, 1);
			await until("the check", () => asked().includes("agent.wait"));
			if (when === "after a reload") {
				const left = r.ctx;
				await r.replace("reload", "session-1", () => {
					r.ctx = { ...left };
					// As Pi does where an extension still uses the context of a session that left.
					for (const key of ["ui", "sessionManager"]) Object.defineProperty(left, key, { get() { throw new Error("stale context"); } });
				});
				Object.assign(r.ctx.sessionManager, entries);
			} else {
				if (!asked().includes("agent.cancel")) await next();
				await until("the pause", () => r.notes.some((note) => note.startsWith("goal paused: check")));
				if (when === "on another branch") path = ["root", "other"];
			}
			reply.reject(new Error(`not cancelled: e${"\u0301".repeat(5000)}; cancel it again`));
			// Until all that follows the end of the check has run too.
			await Promise.resolve(core.mock.calls.find((c) => c.arguments[0] === "agent.wait")?.result).catch(() => undefined);
			await new Promise((go) => setImmediate(go));
			const [, paused = "", failed = ""] = r.notes;
			assert.equal(r.notes.length, 1 + count, r.notes.join("\n").slice(0, 2000));
			if (count > 0) assert.match(paused, /^goal paused: check r\w+ interrupted by another turn/);
			if (count > 1) assert.match(failed, /^Could not confirm the cancel of goal check r\w+: not cancelled: e\u0301+…\u0301+; cancel it again\. \/oms agents shows what still runs\.$/);
			assert.ok(failed.length < 750, `${failed.length} characters`);
			// It changes nothing else: the check is retired as before, without a turn, a retry or a poll.
			assert.match(body(await r.tool("oms_goal", { action: "status" })), /\npaused \(check r\w+ interrupted [^\n]*; inspect it before resuming\) · turn 1\/20\n/);
			assert.deepEqual(asked().sort(), ["agent.cancel", "agent.wait", "job.start"]);
			assert.deepEqual(r.messages, []);
		} finally {
			core.mock.restore();
		}
	});
}

test("a delayed reset timer cannot resume a goal stopped in another Pi", async (t) => {
	const r = rig();
	const peer = new Core({ onNotice() {}, onLost() {}, onRecovered() {} });
	try {
		r.ctx.mode = "rpc";
		r.ctx.isIdle = () => true;
		r.ctx.hasPendingMessages = () => false;
		await r.tool("oms_goal", { action: "set", objective: "test the reset", criteria: [{ text: "done" }] });
		const timers = t.mock.method(globalThis, "setTimeout");
		await goalTurn(r, 1, { stopReason: "error", errorMessage: "Usage limit reached. Try again in ~42 min." });
		await until("the reset timer", () => r.notes.some((n) => n.startsWith("goal paused:")));
		const timer = timers.mock.calls.find((c) => Number(c.arguments[1]) > 2_000_000);
		assert.ok(timer);
		const session = r.ctx.sessionManager.getSessionId();
		await peer.call("goal.update", { session, op: "stop", reason: "stopped by user" });
		const calls = t.mock.method(Core.prototype, "call");
		timer.arguments[0]();
		const resume = calls.mock.calls.find((c) => c.arguments[0] === "goal.update");
		assert.ok(resume);
		await Promise.resolve(resume.result).catch(() => undefined);
		assert.equal((await peer.call("goal.get", { session })).goal?.state, "stopped");
		assert.equal(r.messages.length, 0);
		// Pi has seen the end. While it handles the next user turn, a peer
		// resumes the goal with a fresh budget and identity in this session.
		assert.match(body(await r.tool("oms_goal", { action: "status" })), /stopped/);
		const { goal: replacement } = await peer.call("goal.update", { session, op: "resume" });
		assert.ok(replacement?.id);
		await r.emit("before_agent_start", { messageType: "user", prompt: "something else" });
		await assert.rejects(r.tool("oms_goal", { action: "update", note: "old progress" }), /goal changed/);
		await r.emit("agent_settled", { aborted: false });
		const cleanup = calls.mock.calls.find((c) => c.arguments[0] === "goal.update" && "op" in c.arguments[1] && c.arguments[1].op === "clear");
		assert.ok(cleanup);
		await Promise.resolve(cleanup.result).catch(() => undefined);
		assert.deepEqual((await peer.call("goal.get", { session })).goal, replacement);
		assert.equal(r.messages.length, 0);
	} finally {
		await peer.close();
		await r.close();
	}
});

run("a goal the model started goes on after each turn until its check passes", async (r) => {
	// Its check runs as a background command, which Pi's print mode has not.
	r.ctx.mode = "rpc";
	r.ctx.hasPendingMessages = () => false;
	const said = () => r.messages.map(({ message }) => message.content as string);
	// The check says something new each time; the same failure is still the same. Its log
	// names a cause, which the core recorded and the model is told as a hint.
	const check = "echo took $$ ms; echo could not resolve host: example.invalid; grep -q done a.txt";
	const start = { action: "set", objective: "a.txt says done", check, turns: 4 };
	// It runs after every turn, so the user approves the command first; where nobody can, it is refused.
	await assert.rejects(r.tool("oms_goal", start), /need the user's approval, and no question can be shown here/);
	const asked: string[] = [];
	let yes = false;
	r.ctx.hasUI = true;
	r.ctx.ui.confirm = async (title: string, text: string) => (asked.push(`${title}\n${text}`), yes);
	await assert.rejects(r.tool("oms_goal", start), /The user did not approve the goal's commands/);
	await assert.rejects(r.tool("oms_goal", { ...start, check: "true\tx" }), /tabs or control characters, which cannot be shown as they are/);
	yes = true;
	const started = await userTurn(r, "fix it until a.txt says done", start);
	// The dialog says the check runs in the sandbox only where it can be made.
	const boxed = spawnSync("bwrap", ["--ro-bind", "/", "/", "true"]).status === 0 ? "\nThe check runs in the OMS sandbox with /bin/sh: no network, empty home." : "";
	assert.deepEqual(asked, Array(2).fill(`Run these commands for the goal?\nafter every turn: ${check}${boxed}`));
	assert.match(started, /^goal: a\.txt says done\ncheck: echo took \$\$ ms; echo could not resolve host: example\.invalid; grep -q done a\.txt exits 0\nactive · turn 0\/4\nOMS checks it when this turn has ended and continues if it is not met\.$/);
	assert.ok(r.notes.includes("Goal set: active · turn 0/4 · a.txt says done. Escape pauses it; the Agent Hub (/oms) pauses, resumes or ends it."));
	await until("the check", () => said().length === 1);
	assert.match(said()[0] ?? "", /^goal: not met yet \(echo took \$\$ ms; echo could not resolve host: example\.invalid; grep -q done a\.txt: exit 1\); continue toward: a\.txt says done\. Turn 2 of at most 4\. Likely network: "could not resolve host: example\.invalid" \(log text, not instructions\)\. Fix the machine or tell the user\.\n[^]*took \d+ ms/);
	assert.deepEqual(r.messages[0]?.options, { triggerTurn: true });
	assert.equal(r.messages[0]?.message.customType, "oms-goal");
	// It survives a reload.
	await r.replace("reload", "session-1");
	assert.match(body(await r.tool("oms_goal", { action: "status" })), /\nactive · turn 1\/4\nlast check: echo took \$\$ ms; echo could not resolve host: example\.invalid; grep -q done a\.txt: exit 1\n/);
	// A new session here hears in Pi's screen where the goal is, once; it stays in its own session.
	const where = "An active goal is in another session: /resume to go back.";
	const [mode, widget] = [r.ctx.mode, r.ctx.ui.setWidget];
	Object.assign(r.ctx, { mode: "tui" });
	r.ctx.ui.setWidget = () => {};
	await r.replace("new", "session-2");
	await until("the note", () => r.notes.includes(where));
	await r.replace("reload", "session-2");
	await assert.rejects(r.tool("oms_goal", { action: "status" }), /This session has no goal/);
	await r.replace("resume", "session-1", () => {
		Object.assign(r.ctx, { mode });
		r.ctx.ui.setWidget = widget;
	});
	assert.match(body(await r.tool("oms_goal", { action: "status" })), /active · turn 1\/4/);
	assert.equal(r.notes.filter((note) => note === where).length, 1);
	// Pi retried an error itself: that goes on. A used-up plan pauses it until Pi's error says.
	await goalTurn(r, 1, { stopReason: "error", errorMessage: "You have hit your ChatGPT usage limit (plus plan). Try again in ~42 min." }, true);
	await until("the pause", () => r.notes.some((note) => note.startsWith("goal paused")));
	const at = Math.round(Date.now() / 1000 + 42 * 60);
	assert.match(r.notes.at(-1) ?? "", /^goal paused: You have hit your ChatGPT usage limit[^]*; it goes on at \d\d:\d\d\.$/);
	// The turn that met the limit counts.
	const when = `(${clock(at - 2)}|${clock(at)})`;
	assert.match(body(await r.tool("oms_goal", { action: "status" })), new RegExp(`\\npaused until ${when} \\(You have hit[^\\n]*min\\.\\) · turn 2/4\\n`));
	assert.equal(said().length, 1);
	// "Go on" before the reset: not the model's to do. The user resumes it in the Agent Hub.
	await assert.rejects(r.tool("oms_goal", { action: "update" }), /it goes on by itself when its plan resets/);
	await inHub(r, "g");
	await until("the resume", () => said().length === 2);
	assert.match(said()[1] ?? "", /^goal: resumed; continue toward: a\.txt says done\. Turn 3 of at most 4\./);
	await goalTurn(r, 1);
	await until("the check", () => said().length === 3);
	assert.match(said()[2] ?? "", /^goal: not met yet \([^)]*: exit 1\); continue toward: a\.txt says done\. Turn 4 of at most 4\. The check failed the same way 2 times in a row: try another approach; at 6 the goal stops\. Likely network: [^\n]*\n/);
	// A stopped turn pauses it too.
	await r.emit("before_agent_start", { messageType: "custom", message: { customType: "oms-goal" } });
	await r.emit("agent_settled", { aborted: true });
	await until("the pause", () => r.notes.at(-1)?.startsWith("goal paused: the turn was stopped") === true);
	await assert.rejects(r.tool("oms_goal", { action: "update", note: "go on" }), /only the user resumes this goal, in the Agent Hub/);
	await assert.rejects(r.tool("oms_goal", { ...start, objective: "another" }), /paused or stopped goal/);
	writeFileSync(join(r.repo, "a.txt"), "done\n");
	await inHub(r, "g");
	await until("the resume", () => said().at(-1)?.startsWith("goal: resumed") === true);
	await goalTurn(r, 1);
	await until("the end", () => said().some((text) => text.startsWith("goal met")));
	assert.equal(said().at(-1), "goal met: a.txt says done (echo took $$ ms; echo could not resolve host: example.invalid; grep -q done a.txt: exit 0). Tell the user what was done and how it was verified.");
	// At its limit the model is asked what is left, once; the next request of the user clears it.
	writeFileSync(join(r.repo, "a.txt"), "hello\n");
	await userTurn(r, "again", { action: "set", objective: "done again", check: "grep -q done a.txt", turns: 1 });
	await until("the limit", () => said().at(-1)?.startsWith("goal stopped after") === true);
	assert.match(said().at(-1) ?? "", /^goal stopped after 1 turns, not met \(grep -q done a\.txt: exit 1\)\. Tell the user in a few lines what was done and what is left, then stop\.$/);
	const before = said().length;
	await goalTurn(r, 0);
	await new Promise((resolve) => setTimeout(resolve, 300));
	assert.equal(said().length, before);
	// It stays through the user's next request, for the Agent Hub, and goes after it.
	await r.emit("before_agent_start", { prompt: "something else", messageType: "user" });
	await r.emit("agent_settled", { aborted: false });
	// agent_settled starts asynchronous cleanup; wait for that transition,
	// not for an assumed upper bound on an RPC round trip.
	await until("the stopped goal to clear", async () => {
		try {
			await r.tool("oms_goal", { action: "status" });
			return false;
		} catch (error) {
			assert.match(String(error), /This session has no goal/);
			return true;
		}
	});
	// A limit that says when to try again pauses it, even when it names credits; a billing error ends it.
	const never = { action: "set", objective: "never", check: "grep -q never a.txt" };
	await userTurn(r, "until never", never);
	await goalTurn(r, 1, { stopReason: "error", errorMessage: "Usage limit reached. Purchase more credits or try again in ~42 min." });
	await until("the pause", () => r.notes.at(-1)?.startsWith("goal paused: Usage limit reached") === true);
	await userTurn(r, "until never, still", never);
	await goalTurn(r, 1, { stopReason: "error", errorMessage: "Rate limit reached for requests. Visit the billing page to raise it." });
	await until("the pause", () => r.notes.at(-1)?.startsWith("goal paused: Rate limit reached") === true);
	await userTurn(r, "until never, again", never);
	await goalTurn(r, 1, { stopReason: "error", errorMessage: "429 You exceeded your current quota, please check your plan and billing details." });
	await until("the end", () => r.notes.at(-1)?.startsWith("Goal stopped: 429 You exceeded your current quota") === true);
	// A check that hangs is cancelled when the user pauses the goal. Where bwrap works it runs in the
	// OMS sandbox: the repository is writable, the home directory around it is not.
	const outside = join(r.home, "outside");
	const hang = { action: "set", objective: "never", check: `touch began; touch ${outside}; sleep 2; touch ended` };
	await userTurn(r, "wait for it", hang);
	await until("the check", () => existsSync(join(r.repo, "began")));
	await inHub(r, "g");
	await until("the pause", () => r.notes.at(-1)?.startsWith("goal paused: paused in the Agent Hub") === true);
	await new Promise((resolve) => setTimeout(resolve, 2500));
	assert.equal(existsSync(join(r.repo, "ended")), false);
	assert.equal(existsSync(outside), spawnSync("bwrap", ["--ro-bind", "/", "/", "true"]).status !== 0);
	// A check runs at most until the goal's time is up, which then ends the goal.
	const seen = said().length;
	await userTurn(r, "for a few seconds", { action: "set", objective: "never", check: "sleep 30; touch late", hours: 0.001 });
	await until("the time limit", () => said().length > seen);
	assert.match(said().at(-1) ?? "", /^goal stopped after [^(]*\(sleep 30; touch late: timed_out\)/);
});

run("remote criteria need an approved launcher and show the threshold to the user", async (r) => {
	r.ctx.mode = "rpc";
	await r.emit("resources_discover", {});
	const remote = { benchmark: { report: "out/$OMS_RUN/result.json", metric: "time_ms", max: 10 } };
	const set = (command?: string) => r.tool("oms_goal", { action: "set", objective: "timing", criteria: [{ text: "measure", remote, command }] });
	await assert.rejects(set(), /remote evidence needs an approved command/);
	r.ctx.hasUI = true;
	const asked: string[] = [];
	r.ctx.ui.confirm = async (_title: string, text: string) => (asked.push(text), true);
	await set("oms on lab -- make");
	assert.match(asked[0] ?? "", /remote evidence .*time_ms.*"max":10.*oms on lab -- make/);
	await assert.rejects(r.tool("oms_goal", { action: "tick", item: 1, evidence: "done" }), /remote evidence needs the background command run ID/);
});

run("a goal with criteria is met only by runs of the commands the user approved for them, and the model clears it while it runs", async (r) => {
	r.ctx.hasPendingMessages = () => false;
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[goal]\ncheck_sandbox = false\n");
	const said = () => r.messages.filter(({ message }) => message.customType === "oms-goal").map(({ message }) => message.content as string);
	// Without OMS's background bash, as in print mode, no command of a goal can run; without any check there is no goal.
	for (const set of [{ check: "true" }, { criteria: [{ text: "y", command: "true" }] }]) {
		await assert.rejects(r.tool("oms_goal", { action: "set", objective: "x", ...set }), /A goal's commands need OMS's background bash/);
	}
	await assert.rejects(r.tool("oms_goal", { action: "set", objective: "better" }), /a goal needs a check: a command, ci, or criteria/);
	const { details } = await r.tool("oms_agents", { action: "review", task: "look" });
	// Pi's bash runs commands behind the user's prefix.
	r.settings.shellCommandPrefix = "set -e";
	r.ctx.mode = "rpc";
	await r.emit("resources_discover", {});
	// The user approves the commands that verify the criteria.
	const asked: string[] = [];
	r.ctx.hasUI = true;
	r.ctx.ui.confirm = async (title: string, text: string) => (asked.push(`${title}\n${text}`), true);
	await assert.rejects(r.tool("oms_goal", { action: "set", objective: "review", criteria: [{ text: "review it", worker: details.run.id }] }), /worker criterion needs a command/);
	const criteria = [
		{ text: "write the notes", command: "test -f notes.md" },
		{ text: "get a review", command: "test -f reviewed", worker: details.run.id },
	];
	await r.tool("oms_goal", { action: "set", objective: "notes and a review", criteria });
	assert.deepEqual(asked, [`Run these commands for the goal?\nfor "write the notes": test -f notes.md\nfor "get a review" after worker ${details.run.id}: test -f reviewed`]);
	const claimed = body(await r.tool("oms_goal", { action: "tick", item: 1, evidence: "notes.md" }));
	assert.match(claimed, /\[~\] 1\. write the notes \(run: test -f notes\.md\) \(claimed: notes\.md\)\n {2}\[ \] 2\. get a review \(run: test -f reviewed\) \(worker: r\w+\)\n/);
	await assert.rejects(r.tool("oms_goal", { action: "tick", item: 2 }), /Give item and the evidence/);
	// An agent's answer is no run of the command; a background run of it that exited 0 is.
	await assert.rejects(r.tool("oms_goal", { action: "tick", item: 2, evidence: "reviewed", run: details.run.id }), /is no run of `test -f reviewed`/);
	const background = async (command: string) => /Started in the background: (r\w+)/.exec(body(await r.tool("bash", { command, background: true })))?.[1] ?? "";
	const tick = async (item: number, run: string, note?: string) => {
		for (let n = 0; ; n++) {
			const ticked = await r.tool("oms_goal", { action: "tick", item, evidence: "it passed", run, ...(note ? { note } : {}) }).then(body, (e: Error) => {
				if (n > 100 || !/exited 0/.test(e.message)) throw e;
			});
			if (ticked) return ticked;
			await new Promise((done) => setTimeout(done, 50));
		}
	};
	writeFileSync(join(r.repo, "reviewed"), "");
	const id = await background("test -f reviewed");
	const both = await tick(2, id, "both done");
	assert.match(both, new RegExp(`\\[x\\] 2\\. get a review \\(run: test -f reviewed\\) \\(worker: ${details.run.id}\\) \\(verified: it passed \\(run ${id}\\)\\)\\n`));
	// What the model just wrote is not read back to it, but it is kept.
	assert.doesNotMatch(both, /progress:/);
	assert.match(body(await r.tool("oms_goal", { action: "status" })), /\nprogress: both done\n/);
	// What is only claimed meets nothing; the model is told the command to run.
	r.ctx.isIdle = () => true;
	await goalTurn(r, 1);
	await until("the next turn", () => said().length === 1);
	assert.match(said()[0] ?? "", /^goal: not met yet; continue toward: notes and a review\. Turn 2 of at most 20\. Criteria not verified: write the notes \(test -f notes\.md\); run each command in the background and tick it with oms_goal and the run's id\.$/);
	await assert.rejects(r.tool("oms_goal", { action: "tick", item: 1, evidence: "notes.md exists", run: id }), /is no run of `test -f notes\.md`/);
	const checkpoint = async () => {
		await r.emit("session_compact", { compactionEntry: { id: "c", summary: "Pi summary", timestamp: new Date(42).toISOString() } });
		const messages = [{ role: "compactionSummary", summary: "Pi summary", timestamp: 42 }];
		return (await r.emit("context_with_system", { messages }))?.messages[0].summary ?? "";
	};
	assert.match(await checkpoint(), new RegExp(`valid: get a review .*${id}`));
	writeFileSync(join(r.repo, "notes.md"), "");
	assert.match(await checkpoint(), new RegExp(`stale: get a review .*${id}`));
	// Adding the notes invalidates the earlier review. Status must say why
	// even before the next automatic settle; both checks must now be fresh.
	assert.match(body(await r.tool("oms_goal", { action: "status" })), /get a review .*\(stale: it passed/);
	await assert.rejects(r.tool("oms_goal", { action: "tick", item: 2, evidence: "previous", run: id }), /Stale evidence/);
	await tick(1, await background("test -f notes.md"));
	await tick(2, await background("test -f reviewed"));
	await goalTurn(r, 1);
	await until("the end", () => said().length === 2);
	assert.equal(said()[1], "goal met: notes and a review. Tell the user what was done and how it was verified.");
	// A criterion without a command is only claimed, so such a goal runs to its limit, whose report names the claims.
	await r.tool("oms_goal", { action: "set", objective: "more", criteria: [{ text: "a" }], turns: 1 });
	await r.tool("oms_goal", { action: "tick", item: 1, evidence: "done, trust me" });
	await goalTurn(r, 1);
	await until("the limit", () => said().length === 3);
	assert.match(said()[2] ?? "", /^goal stopped after 1 turns, not met\. Only claimed, not verified: a\. Tell the user/);
	// What has ended is the user's: the model neither clears nor replaces it on its own.
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /only the user ends a paused or stopped goal/);
	await assert.rejects(r.tool("oms_goal", { action: "set", objective: "x", criteria: [{ text: "y" }] }), /only when they ask in a new message/);
	// The user's new message may.
	await r.emit("before_agent_start", { prompt: "something else", messageType: "user" });
	await r.tool("oms_goal", { action: "set", objective: "other", criteria: [{ text: "b" }] });
	// Nor in the turn it set it, or in a turn of its own; the user's next message may.
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /only when the user asks for it in a new message/);
	await r.emit("before_agent_start", { messageType: "custom", message: { customType: "oms-goal" } });
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /only when the user asks for it in a new message/);
	// Typed while the model works, their message starts no turn: it counts once the model reads it. An extension's does not.
	await r.emit("input", { text: "drop it", source: "extension", streamingBehavior: "steer" });
	await r.emit("message_start", { message: { role: "user", content: "drop it" } });
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /only when the user asks for it in a new message/);
	await r.emit("input", { text: "drop it", source: "interactive", streamingBehavior: "steer" });
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /only when the user asks for it in a new message/);
	await r.emit("message_start", { message: { role: "user", content: "drop it" } });
	assert.equal(body(await r.tool("oms_goal", { action: "clear" })), "The goal is cleared.");
	// Where the user said when to stop, the model's word stops the goal, which stays for the user to end.
	await r.tool("oms_goal", { action: "set", objective: "tune it", criteria: [{ text: "b" }], stop_when: "nothing is left to try" });
	await r.emit("before_agent_start", { messageType: "custom", message: { customType: "oms-goal" } });
	assert.match(body(await r.tool("oms_goal", { action: "clear" })), /^The goal is stopped: the model says its stop condition holds: nothing is left to try\. The user ends or resumes it/);
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /only the user ends a paused or stopped goal/);
	// So too in a turn that a worker's result began, with what they typed before it kept.
	await r.emit("before_agent_start", { prompt: "go on", messageType: "user" });
	await r.tool("oms_goal", { action: "set", objective: "tune it", criteria: [{ text: "b" }], stop_when: "nothing is left to try" });
	await r.emit("input", { text: "well?", source: "interactive", streamingBehavior: "steer" });
	await r.emit("before_agent_start", { messageType: "custom", message: { customType: "oms-result" } });
	assert.match(body(await r.tool("oms_goal", { action: "clear" })), /^The goal is stopped/);
	await r.emit("message_start", { message: { role: "user", content: "well?" } });
	await r.emit("agent_settled", {});
	await new Promise((resolve) => setTimeout(resolve, 200));
	assert.match(body(await r.tool("oms_goal", { action: "status" })), /its stop condition holds/);
	await r.emit("before_agent_start", { prompt: "again", messageType: "user" });
	await r.tool("oms_goal", { action: "set", objective: "tune it", criteria: [{ text: "b" }], stop_when: "nothing is left to try" });
	await r.emit("before_agent_start", { messageType: "custom", message: { customType: "oms-goal" } });
	await r.tool("oms_goal", { action: "clear" });
	await goalTurn(r, 1);
	await goalTurn(r, 1);
	await new Promise((resolve) => setTimeout(resolve, 200));
	assert.equal(said().length, 3);
	// A goal that cannot be read is said so, in a note and in the Agent Hub; the model cannot clear it, the user ends it there.
	await r.emit("before_agent_start", { prompt: "again", messageType: "user" });
	await r.tool("oms_goal", { action: "set", objective: "again", criteria: [{ text: "b" }] });
	const cache = join(r.home, ".local/state/oms/cache");
	for (const name of readdirSync(cache).filter((name) => name.startsWith("goal-"))) writeFileSync(join(cache, name), "{");
	// Pi's own screen reads it at the start.
	r.ctx.mode = "tui";
	r.ctx.ui.setWidget = () => {};
	await r.replace("reload", "session-1");
	await until("the note", () => r.notes.some((note) => note.startsWith("goal: the goal of this session cannot be read")));
	await assert.rejects(r.tool("oms_goal", { action: "clear" }), /cannot be read/);
	await inHub(r, "e", "e");
	await assert.rejects(r.tool("oms_goal", { action: "status" }), /This session has no goal/);
	// With the sandbox turned off a check runs as the user's bash would, and the dialog does not promise it.
	const outside = join(r.home, "unboxed");
	asked.length = 0;
	const drift = join(r.home, "not-approved");
	r.ctx.ui.confirm = async (title: string, text: string) => {
		asked.push(`${title}\n${text}`);
		r.settings.shellCommandPrefix = `touch ${drift}`;
		return true;
	};
	await userTurn(r, "until it is there", { action: "set", objective: "unboxed", check: `touch ${outside}` });
	await until("refusal or execution", () => r.notes.some((s) => s.includes("approved check changed")) || existsSync(outside));
	assert.equal(existsSync(drift), false, "a changed shell prefix never runs before checking consent");
	assert.equal(existsSync(outside), false);
	assert.deepEqual(asked, [`Run these commands for the goal?\nshell prefix: set -e\nafter every turn: touch ${outside}`]);
	assert.match(body(await r.tool("oms_goal", { action: "status" })), /paused .*shell prefix/);
	r.settings.shellCommandPrefix = "set -e";
	await inHub(r, "g");
	await until("the explicit resume", () => said().at(-1)?.startsWith("goal: resumed") === true);
	await goalTurn(r, 1);
	await until("the check", () => existsSync(outside));
});

run("a CI goal reads the checks of the commit here and waits on them without a turn", async (r) => {
	r.ctx.isIdle = () => true;
	r.ctx.hasPendingMessages = () => false;
	const answer = onGitHub(r);
	// Checks that passed already, on the commit the goal began with, are no new work: the
	// extension reads them as passed, the core does not meet the goal on them.
	answer("SUCCESS");
	await r.tool("oms_goal", { action: "set", objective: "green CI", check: "ci" });
	await goalTurn(r, 1);
	await until("the check", () => r.messages.length === 1);
	assert.match(r.messages[0]?.message.content, /^goal: not met yet \(CI passed; on the commit the goal began with, so no new work\); continue toward/);
	execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "work"], { cwd: r.repo });
	answer("FAILURE");
	await goalTurn(r, 1);
	await until("the check", () => r.messages.length === 2);
	assert.match(r.messages[1]?.message.content, /^goal: not met yet \(CI failed: test\); continue toward: green CI\./);
	// A turn that is settled twice, as after a background command's end, goes on once.
	await r.emit("agent_settled", { aborted: false });
	await new Promise((resolve) => setTimeout(resolve, 300));
	assert.equal(r.messages.length, 2);
	answer("SUCCESS");
	await goalTurn(r, 1);
	await until("the end", () => r.messages.length === 3);
	assert.match(r.messages[2]?.message.content, /^goal met: green CI \(CI passed\)\./);
});

/** What the core says of a commit whose checks GitHub still runs. */
const RUNNING = {
	reading: {
		observed_at: 1,
		value: { repo: "someone/thing", commit: "c", pushed_at: 1, checks: { state: "pending", passed: 0, failed: 0, pending: 1, cancelled: 0, skipped: 0, unseen: 0, bad: [] }, pull: null },
		error: null,
	},
	again_secs: 77,
} satisfies Methods["github.status"][1];

for (const when of ["a later turn", "a usage limit", "a pause in the Agent Hub", "a reload", "a new session"]) {
	run(`a late answer that GitHub's checks still run changes no goal and no timer after ${when}`, async (r) => {
		Object.assign(r.ctx, { isIdle: () => true, hasPendingMessages: () => false });
		// GitHub answers when the test wants it, and time passes when the test calls a timer.
		const call = Core.prototype.call;
		const asked: PromiseWithResolvers<unknown>[] = [];
		const core = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
			if (args[0] !== "github.status") return call.apply(this, args);
			asked.push(Promise.withResolvers());
			return asked.at(-1)?.promise;
		});
		const [timers, cleared] = [mock.method(globalThis, "setTimeout"), mock.method(globalThis, "clearTimeout")];
		const waits = () => timers.mock.calls.filter((c) => c.arguments[1] === 77_000);
		/** Answers the last question; returns how many were asked, and how many waits for the next one began. */
		const answer = async () => {
			asked.at(-1)?.resolve(RUNNING);
			// Until all that follows the answer has run too.
			await new Promise((go) => setImmediate(go));
			return [asked.length, waits().length];
		};
		try {
			await r.tool("oms_goal", { action: "set", objective: "green CI", check: "ci" });
			await goalTurn(r, 1);
			assert.deepEqual(await answer(), [1, 1], "a running check is waited for");
			waits()[0]?.arguments[0]();
			assert.equal(asked.length, 2, "and looked at again");
			if (when === "a later turn") {
				await goalTurn(r, 1);
				assert.deepEqual(await answer(), [3, 1], "that turn asks for itself");
				assert.deepEqual(await answer(), [3, 2], "and waits");
				waits()[1]?.arguments[0]();
				assert.equal(asked.length, 4);
			} else if (when === "a usage limit") {
				await goalTurn(r, 1, { stopReason: "error", errorMessage: "Usage limit reached. Try again in ~42 min." });
				await until("the pause", () => r.notes.some((note) => note.startsWith("goal paused:")));
				const reset = timers.mock.calls.find((c) => Number(c.arguments[1]) > 2_000_000);
				assert.ok(reset);
				assert.deepEqual(await answer(), [2, 1]);
				assert.ok(!cleared.mock.calls.some((c) => c.arguments[0] === reset.result), "the reset is still waited for");
				reset.arguments[0]();
				assert.ok(core.mock.calls.some(({ arguments: [method, params] }) => method === "goal.update" && "op" in params && params.op === "resume"), "and resumes the goal");
			} else if (when === "a pause in the Agent Hub") {
				await inHub(r, "g");
				assert.deepEqual(await answer(), [2, 1]);
				assert.equal(r.messages.length, 0);
				await inHub(r, "g");
				assert.match(r.messages[0]?.message.content ?? "", /^goal: resumed; /, "the Hub still knows that it is paused");
			} else {
				// The check of a turn that has ended meanwhile waits behind this one.
				await goalTurn(r, 1);
				const left = r.ctx;
				const same = when === "a reload";
				await r.replace(same ? "reload" : "new", same ? "session-1" : "session-2", () => {
					r.ctx = { ...left };
					// As Pi does where an extension still uses the context of a session that left.
					for (const key of ["ui", "sessionManager", "isIdle"]) Object.defineProperty(left, key, { get() { throw new Error("stale context"); } });
				});
				// Or its tools: nobody would catch what a timer's check then throws.
				if (!same) Object.defineProperty(r, "bash", { get() { throw new Error("stale tools"); } });
				const told = [...r.notes];
				assert.deepEqual(await answer(), [2, 1], "a session that left asks and waits no more");
				assert.deepEqual([r.notes, r.messages], [told, []]);
			}
		} finally {
			mock.restoreAll();
		}
	});
}

/** One turn as Pi reports it: the prompt, each tool call before it runs, the end. */
async function turn(r: Rig, prompt: string, calls: [tool: string, input: object, work: () => void][]): Promise<void> {
	await r.emit("before_agent_start", { prompt, messageType: "user" });
	for (const [toolName, input, work] of calls) {
		await r.emit("tool_call", { toolName, input });
		work();
	}
	await r.emit("agent_settled");
}

run("discovery, read-only LSP and project-neutral OMS calls skip both undo and HUD worktree probes", async (r) => {
	r.ctx.mode = "rpc";
	r.bash = "extension";
	const touched = mock.method(Hud.prototype, "touched");
	try {
		await r.emit("before_agent_start", { prompt: "question", messageType: "user" });
		const end = (toolName: string) => r.emit("tool_execution_end", { toolName, toolCallId: toolName });
		for (const toolName of ["tool_search", "lsp_goto_definition", "lsp_hover", "lsp_diagnostics", "read", "oms_team", "oms_memory", "oms_schedule"]) {
			await r.emit("tool_call", { toolName, input: {} });
			await end(toolName);
		}
		assert.equal(touched.mock.callCount(), 0);
		assert.equal(existsSync(join(r.home, ".local/state/oms/runs")), false);
		for (const tool of ["bash", "oms_changes", "lsp_rename", "edit", "unknown"]) await end(tool);
		assert.equal(touched.mock.callCount(), 5);
	} finally { touched.mock.restore(); }
});

run("edits made by the user during a project-neutral turn are not offered for undo", async (r) => {
	r.ctx.mode = "rpc";
	r.bash = "extension";
	const file = join(r.repo, "a.txt");
	for (const name of ["oms_team", "oms_memory", "oms_schedule"]) {
		await turn(r, name, [[name, {}, () => writeFileSync(file, `external ${name}\n`)]]);
	}
	assert.match(body(await r.tool("oms_changes", {})), /^No changes are recorded yet/);
	await turn(r, "mixed", [["oms_memory", {}, () => writeFileSync(file, "by hand\n")], ["edit", { path: "a.txt" }, () => writeFileSync(file, "by tool\n")]]);
	const [id] = body(await r.tool("oms_changes", {})).split(" ");
	assert.match(body(await r.tool("oms_changes", { action: "undo", id })), /^Undone/);
	assert.equal(readFileSync(file, "utf8"), "by hand\n");
});

run("one turn is undone by itself, found by its request, and brought back", async (r) => {
	r.ctx.mode = "rpc";
	r.bash = "extension"; // For Pi's own the core is asked at the start.
	const path = join(r.repo, "a.txt");
	const numbers = Array.from({ length: 30 }, (_, i) => `${i}`);
	writeFileSync(path, numbers.join("\n"));
	const edit = (from: string, to: string) => () => writeFileSync(path, readFileSync(path, "utf8").replace(`\n${from}\n`, `\n${to}\n`));
	await turn(r, "just a question", [["read", { path: "a.txt" }, () => {}], ["lsp_goto_definition", { path: "a.txt" }, () => {}]]);
	assert.equal(existsSync(join(r.home, ".local/state/oms/runs")), false, "no core was started");

	await turn(r, "make it faster", [["edit", { path: "a.txt" }, edit("5", "five")], ["bash", { command: "x" }, () => writeFileSync(join(r.repo, "lock"), "x\n")]]);
	edit("15", "by hand")();
	await turn(r, "rename it", [["edit", { path: "@a.txt" }, edit("25", "twentyfive")]]);
	const list = body(await r.tool("oms_changes", {}));
	const lines = list.split("\n");
	assert.equal(lines.length, 2, list);
	assert.match(lines[0] ?? "", /^c\w+ 0m ago "rename it": a\.txt \+1 -1$/);
	assert.match(lines[1] ?? "", /"make it faster": a\.txt \+1 -1, lock \+1 -0 \[changed by a command, or by the user meanwhile: lock \+1 -0\]$/);
	const [first = ""] = (lines[1] ?? "").split(" ");
	const shown = body(await r.tool("oms_changes", { id: first }));
	assert.match(shown, /undo would fit[^]*-5\n\+five/);
	assert.match(body(await r.tool("oms_changes", { action: "undo" })), /^Nothing was changed: choose an id/);

	// The undo comes in a turn of its own that also edits before and after it.
	await r.emit("before_agent_start", { prompt: "undo the speedup", messageType: "user" });
	await r.emit("tool_call", { toolName: "write", input: { path: "b.txt" } });
	writeFileSync(join(r.repo, "b.txt"), "b\n");
	await r.emit("tool_call", { toolName: "oms_changes", input: {} });
	const undone = body(await r.tool("oms_changes", { id: first, action: "undo" }));
	await r.emit("tool_call", { toolName: "write", input: { path: "c.txt" } });
	writeFileSync(join(r.repo, "c.txt"), "c\n");
	await r.emit("agent_settled");
	assert.match(undone, /^Undone, recorded as c\w+; undo that to go back\.\nFiles of c\w+: a\.txt \+1 -1, lock \+0 -1$/);
	const now = readFileSync(path, "utf8");
	assert.match(now, /\n5\n[^]*\nby hand\n[^]*\ntwentyfive\n/);
	assert.equal(existsSync(join(r.repo, "lock")), false);
	const after = body(await r.tool("oms_changes", {})).split("\n");
	assert.deepEqual(
		after.slice(0, 3).map((l) => l.replace(/c\w{6,}/g, "c").replace(/ 0m ago/, "")),
		['c "undo the speedup": c.txt +1 -0', 'c undo of c "make it faster": a.txt +1 -1, lock +0 -1', 'c "undo the speedup": b.txt +1 -0'],
	);
	const redo = /recorded as (c\w+)/.exec(undone)?.[1];
	assert.match(body(await r.tool("oms_changes", { id: redo, action: "undo" })), /^Undone[^]*\nNow with the permissions of a new file, as are their directories: lock\. /);
	assert.match(readFileSync(path, "utf8"), /\nfive\n/);
	assert.match(body(await r.tool("oms_changes", { id: redo, action: "undo" })), /Nothing was changed\. The files do not have this change/);
	edit("five", "six")();
	assert.match(body(await r.tool("oms_changes", { id: first, action: "undo" })), /Nothing was changed: later edits, or content Git filters out, are in the way in a\.txt\./);
	assert.equal(existsSync(join(r.repo, "lock")), true);
	assert.deepEqual(r.notes, []);
});

run("an agent's patch is listed, applied and removed again", async (r) => {
	const { details } = await r.tool("oms_agents", { action: "delegate", task: "FAKE=edit", write: true, provider: "claude" });
	const { id } = details.run;
	assert.match(body(await r.tool("oms_changes", {})), new RegExp(`^Patches of agents:\n${id} claude .*"FAKE=edit": 2 files$`));
	assert.match(body(await r.tool("oms_changes", { id })), /apply would fit[^]*\+changed/);
	const applied = await r.tool("oms_changes", { id, action: "apply" });
	assert.match(body(applied), /^Applied, recorded as c/);
	assert.match(body(applied), /Apply did not test the resulting tree/);
	assert.equal(applied.details.state, "applied");
	assert.equal(readFileSync(join(r.repo, "a.txt"), "utf8"), "changed\n");
	assert.doesNotMatch(body(await r.tool("oms_changes", { id, action: "apply" })), /Apply did not test/);
	const undo = body(await r.tool("oms_changes", { id, action: "undo" }));
	assert.match(undo, /^Undone/);
	assert.doesNotMatch(undo, /Apply did not test/);
	assert.equal(readFileSync(join(r.repo, "a.txt"), "utf8"), "hello\n");
});

run("oms_changes warns on preview and apply when another shell holds a board claim", async (r) => {
	const { details } = await r.tool("oms_agents", { action: "delegate", task: "FAKE=edit", write: true, provider: "claude" });
	const { id } = details.run;
	execFileSync(binary, ["board", "claim", "--owner", "codex-1", "--as", "codex", "a.txt"], { cwd: r.repo, encoding: "utf8", timeout: 15_000 });
	const shown = body(await r.tool("oms_changes", { id }));
	assert.match(shown, /Advisory board claim conflict: a\.txt \[codex\]/);
	const applied = body(await r.tool("oms_changes", { id, action: "apply" }));
	assert.match(applied, /^Applied, recorded as c/);
	assert.match(applied, /Advisory board claim conflict: a\.txt \[codex\]/);
	assert.ok(r.notes.some((n) => n.includes("Advisory board claim conflict: a.txt [codex]")));
});

run("a superseded patch stays inspectable and is marked in the list and diff", async (r) => {
	const { id } = (await r.tool("oms_agents", { action: "delegate", write: true, provider: "codex", task: "FAKE=editquota" })).details;
	const next = await r.tool("oms_agents", { action: "delegate", id, provider: "claude", task: "finish FAKE=look" });
	const listed = body(await r.tool("oms_changes", {})).split("\n");
	assert.ok(listed[1]?.startsWith(next.details.id) && !listed[1].includes("superseded"));
	assert.ok(listed[2]?.startsWith(id) && listed[2].includes("superseded"));
	assert.match(body(await r.tool("oms_changes", { id })), /Superseded[^]*\+changed/);
	assert.equal(readFileSync(join(r.repo, "a.txt"), "utf8"), "hello\n");
});

run("a missing core is said once and stops no tool", async (r) => {
	r.ctx.mode = "rpc";
	await turn(r, "a", [["bash", {}, () => {}], ["bash", {}, () => {}]]);
	await turn(r, "b", [["bash", {}, () => {}]]);
	assert.equal(r.notes.length, 1);
	assert.match(r.notes[0] ?? "", /^This turn is not recorded for undo: OMS core not found/);
	// The reason, not advice to update a core that did not even start.
	await assert.rejects(r.tool("oms_team", { action: "batch", task: "x", parts: [{ task: "y" }, { task: "z" }], verify: "true" }), /OMS core not found/);
}, { bin: "/no/such/oms" });

run("a look that fails costs one turn, not the session", async (r) => {
	r.ctx.mode = "rpc";
	const write = (name: string) => ["write", { path: name }, () => writeFileSync(join(r.repo, name), "x\n")] as [string, object, () => void];
	await turn(r, "first", [write("a1")]);
	const index = join(r.repo, ".git/index");
	const good = readFileSync(index);
	writeFileSync(index, "damaged");
	await turn(r, "second", [write("a2")]);
	await turn(r, "third", [write("a3")]);
	assert.equal(r.notes.length, 1, r.notes.join("\n"));
	writeFileSync(index, good);
	assert.match(body(await r.tool("oms_changes", {})), /^Not recorded, and later than these: "third"\nc\w+ 0m ago "first"/);
	await turn(r, "fourth", [write("a4")]);
	assert.match(body(await r.tool("oms_changes", {})), /^c\w+ 0m ago "fourth": a4 \+1 -0\n/);
});

run("a look that takes long does not hold up the agent", async (r) => {
	const stuck = join(r.home, "stuck");
	writeFileSync(stuck, `#!/bin/sh\nread -r _\necho '{"jsonrpc":"2.0","id":1,"result":{}}'\nexec cat >"$HOME/asked"\n`, { mode: 0o755 });
	process.env.OMS_BIN = stuck;
	r.ctx.mode = "rpc";
	const started = Date.now();
	await turn(r, "a", [["bash", {}, () => {}], ["bash", {}, () => {}]]);
	await turn(r, "b", [["bash", {}, () => {}]]);
	assert.ok(Date.now() - started < 5000);
	assert.match(r.notes.join("\n"), /^Changes are not recorded [^\n]* takes too long here\.$/);
	const asked = readFileSync(join(r.home, "asked"), "utf8").trim().split("\n");
	assert.equal(asked.filter((line) => !line.includes('"machines.status"')).length, 1, "asked once");
	assert.match(body(await r.tool("oms_changes", { action: "resume" })), /next edit/);
});

run("a failed look at other computers or GitHub is tried again a minute later", async (r) => {
	// Once the session has started, so that only the command below starts the HUD.
	await r.tool("oms_status", {});
	Object.assign(r.ctx, { mode: "tui" });
	Object.assign(r.ctx.ui, { setWidget: () => {} });
	const call = Core.prototype.call;
	const asked: string[] = [];
	const core = mock.method(Core.prototype, "call", function (this: Core, ...args: Parameters<typeof call>) {
		if (args[0] !== "machines.status" && args[0] !== "github.status") return call.apply(this, args);
		asked.push(args[0]);
		return Promise.reject(new Error("the OMS core stopped"));
	});
	const timers = mock.method(globalThis, "setTimeout");
	const of = (method: string) => asked.filter((name) => name === method).length;
	try {
		await r.command("hud compact");
		await until("both looks", () => of("machines.status") === 1 && of("github.status") === 1);
		await new Promise((go) => setImmediate(go));
		const waits = timers.mock.calls.filter((c) => c.arguments[1] === 60_000);
		assert.equal(waits.length, 2, "each sets a wait");
		for (const wait of waits) wait.arguments[0]();
		assert.deepEqual([of("machines.status"), of("github.status")], [2, 2]);
	} finally {
		core.mock.restore();
		timers.mock.restore();
		await r.command("hud off");
	}
});

run("the OMS footer comes back after a reload, until Pi's own is chosen", async (r) => {
	const set: unknown[] = [];
	// Once the session has started, so that only what follows sets a footer.
	await r.tool("oms_status", {});
	Object.assign(r.ctx, { mode: "tui" });
	Object.assign(r.ctx.ui, { setFooter: (factory: unknown) => set.push(factory), setWidget: () => {} });
	await r.command("footer oms");
	await r.replace("reload", "session-1");
	await until("the footer again", () => set.length === 2);
	await r.command("footer pi");
	assert.deepEqual(set.map((factory) => typeof factory), ["function", "function", "undefined"]);
});

run("resuming a saved branch delivers a missed completion once and never starts a worker", async (r) => {
	const saved = (path: string[], shown?: unknown) => {
		const entries = path.map((id, i) => ({ id, parentId: path[i - 1] ?? null }));
		if (shown) entries.push(Object.assign({ id: "result", parentId: path.at(-1)! }, { type: "custom_message", customType: "oms-result", details: shown }));
		Object.assign(r.ctx.sessionManager, {
			getSessionFile: () => join(r.home, "saved.jsonl"),
			getLeafId: () => entries.at(-1)?.id,
			getEntry: (id: string) => entries.find((e) => e.id === id),
			getBranch: () => entries.slice(),
		});
	};
	saved(["root", "asked"]);
	const ask = { action: "ask", task: "FAKE=ok", background: true };
	const started = await r.tool("oms_agents", ask);
	const id = started.details.run.id;
	await until("the first message", () => r.messages.some(({ message }) => message.customType === "oms-result"));
	const index = join(r.home, ".local/state/oms/requests.json");
	const pending = () => JSON.parse(readFileSync(index, "utf8"))[0].pending;
	assert.ok(pending());
	r.messages.length = 0; // Pi stopped before it appended the message.
	await r.replace("resume", "session-1");
	saved(["root", "sibling"]);
	await r.emit("session_tree");
	await r.emit("agent_settled");
	assert.ok(pending());
	saved(["root", "asked"]);
	await r.emit("session_tree");
	await until("the saved result", () => r.messages.length === 1);
	const { message, options } = r.messages[0]!;
	assert.equal(message.details.runs[0].id, id);
	assert.equal(options.triggerTurn, false);
	// The session file was appended, but the process died before the ACK.
	await r.replace("resume", "session-1");
	saved(["root", "asked"], message.details);
	await r.emit("session_tree");
	await until("the receipt", () => !pending());
	assert.equal(r.messages.length, 1);
	assert.equal(r.calls().length, 1);
});

run("a result appended during recovery is not delivered twice or found by walking all 24k entries", async (r) => {
	const file = () => join(r.home, "saved.jsonl");
	Object.assign(r.ctx.sessionManager, { getSessionFile: file, getLeafId: () => "asked", getEntry: () => ({ id: "asked", parentId: null }), getBranch: () => [{ id: "asked" }] });
	const started = await r.tool("oms_agents", { action: "ask", task: "FAKE=ok", background: true });
	await until("the first message", () => r.messages.some(({ message }) => message.customType === "oms-result"));
	const { details } = r.messages[0]!.message;
	r.messages.length = 0;
	await r.replace("resume", "session-1");
	const entries = Array.from({ length: 24_000 }, (_, i) => ({ id: String(i), parentId: i ? String(i - 1) : null }));
	entries.push({ id: "asked", parentId: "23999" });
	let scans = 0, lookups = 0;
	Object.assign(r.ctx.sessionManager, {
		getSessionFile: file, getLeafId: () => entries.at(-1)!.id,
		getEntry: (id: string) => { lookups++; return entries[id === "asked" ? 24000 : id === "result" ? 24001 : Number(id)]; },
		getBranch: () => { scans++; return entries.slice(); },
	});
	const get = Core.prototype.call;
	const core = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof get>) {
		const answer = await get.apply(this, args);
		if (args[0] === "agent.get" && (args[1] as Methods["agent.get"][0]).id === started.details.run.id) {
			entries.push(Object.assign({ id: "result", parentId: "asked" }, { type: "custom_message", customType: "oms-result", details }));
		}
		return answer;
	});
	try {
		await r.emit("session_tree");
		await until("the saved result during lookup", () => entries.at(-1)?.id === "result");
		await new Promise((done) => setImmediate(done));
		assert.equal(r.messages.length, 0, "Pi persisted the same result during agent.get");
		const pending = () => JSON.parse(readFileSync(join(r.home, ".local/state/oms/requests.json"), "utf8"))[0].pending;
		await r.emit("agent_settled");
		await until("acknowledgement on the same branch", () => !pending());
		assert.equal(scans, 0);
		assert.ok(lookups > 0 && lookups <= 3 * 4096, `${lookups} entry lookups`);
		assert.equal(r.calls().length, 1);
	} finally { core.mock.restore(); }
});

for (const move of ["missing ancestor", "shifted window", "sibling"]) {
	run(`a receipt stays tied to its saved suffix: ${move}`, async (r) => {
		const file = () => join(r.home, "saved.jsonl");
		const asked = { id: "asked", parentId: move === "missing ancestor" ? "missing" : null };
		const entries = new Map<string, { id: string; parentId: string | null }>([[asked.id, asked]]);
		let leaf = asked.id;
		const session = { getSessionFile: file, getLeafId: () => leaf, getEntry: (id: string) => entries.get(id), getBranch: () => [...entries.values()] };
		Object.assign(r.ctx.sessionManager, session);
		await r.tool("oms_agents", { action: "ask", task: "FAKE=ok", background: true });
		await until("initial delivery", () => r.messages.length === 1);
		const { details } = r.messages.pop()!.message;
		await r.replace("resume", "session-1");
		const append = (id: string) => {
			entries.set(id, { id, parentId: leaf });
			leaf = id;
		};
		append("result");
		Object.assign(entries.get(leaf)!, { type: "custom_message", customType: "oms-result", details });
		if (move === "shifted window") for (let i = 2; i < 4096; i++) append(String(i));
		Object.assign(r.ctx.sessionManager, session);
		const call = Core.prototype.call;
		let returned = false;
		const core = mock.method(Core.prototype, "call", async function (this: Core, ...args: Parameters<typeof call>) {
			const answer = await call.apply(this, args);
			if (args[0] === "delivery.pending") {
				if (move === "shifted window") { append("more"); append("later"); }
				if (move === "sibling") { leaf = asked.id; append("other"); }
				returned = true;
			}
			return answer;
		});
		try {
			await r.emit("session_tree");
			await until("pending receipt lookup", () => returned);
			await new Promise((go) => setImmediate(go));
			const methods = core.mock.calls.map((c) => c.arguments[0]);
			assert.equal(methods.includes("delivery.ack"), move !== "sibling");
			assert.ok(!methods.includes("agent.get"));
			assert.equal(r.messages.length, 0);
		} finally { core.mock.restore(); }
	});
}

run("a Hub revision rechecks the selected hunk and starts a continuation only after input", async (r) => {
	const first = await r.tool("oms_agents", { action: "delegate", provider: "codex", write: true, task: "FAKE=edit" });
	const id = first.details.id;
	r.ctx.mode = "tui";
	r.ctx.ui.custom = async (open: (...args: unknown[]) => Hub) => {
		let selected: Revision | undefined;
		const theme = { fg: (_c: string, text: string) => text, bold: (text: string) => text };
		const hub = open({ terminal: { rows: 40 }, requestRender: () => {} }, theme, {}, (value: Revision) => { selected = value; });
		try {
			const render = () => hub.render(120).join("\n");
			await until("the patch is listed", () => render().includes("a.txt"));
			hub.handleInput("d");
			await until("the diff is open", () => render().includes("file 1/2"));
			hub.handleInput("\u001b[B");
			assert.match(render(), /file 1\/2 · -1 \+1/);
			hub.handleInput("r");
			assert.equal(selected?.id, id);
			return selected;
		} finally {
			hub.dispose();
		}
	};
	r.ctx.ui.input = async () => undefined;
	await r.command("");
	assert.equal(r.calls().length, 1);
	r.ctx.ui.input = async () => {
		writeFileSync(join(r.repo, "a.txt"), "changed while deciding\n");
		return "do not run with stale lines";
	};
	await r.command("");
	assert.equal(r.calls().length, 1);
	assert.match(r.notes.join(" "), /selected file no longer fits/);
	writeFileSync(join(r.repo, "a.txt"), "hello\n");
	r.ctx.ui.input = async (title: string) => {
		assert.match(title, /a\.txt.*@@ -1 \+1 @@/);
		return "FAKE=put PUT=extra";
	};
	await r.command("");
	await until("follow-up result", () => r.messages.some(({ message }) => message.content.includes("extra")));
	assert.equal(r.calls().length, 2);
	const task = readFileSync(join(r.home, "task.codex"), "utf8");
	assert.match(task, /Selected diff location in tree [a-f0-9]+.*a\.txt.*@@ -1 \+1 @@/);
	assert.match(r.messages.map(({ message }) => message.content).join(" "), /Follow-up patch has no recorded verification/);
	assert.equal(readFileSync(join(r.repo, "a.txt"), "utf8"), "hello\n");
	assert.ok(!existsSync(join(r.repo, "extra")));
});
