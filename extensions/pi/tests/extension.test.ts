import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { ACTIONS, PROTOCOL_VERSION, VERDICTS } from "../src/protocol.ts";
import { type Rig, rig, until } from "./rig.ts";

/** A zombie has ended; whoever adopted it has only not looked yet. */
const alive = (pid: string) => /^[^Z]/.test(spawnSync("ps", ["-o", "stat=", "-p", pid]).stdout.toString().trim());

const body = (result: { content: { text: string }[] }) => result.content[0]?.text ?? "";

function run(name: string, work: (r: Rig) => Promise<void>, options?: { bin?: string }): void {
	test(name, async () => {
		const r = rig(options);
		try {
			await work(r);
		} finally {
			await r.close();
		}
	});
}

test("the types agree with the shared protocol contract", () => {
	const file = join(import.meta.dirname, "../../../tests/fixtures/protocol.json");
	const contract = JSON.parse(readFileSync(file, "utf8"));
	assert.equal(contract.protocol_version, PROTOCOL_VERSION);
	assert.deepEqual(contract.actions, ACTIONS);
	assert.deepEqual(contract.verdicts, VERDICTS);
});

run("loading starts no process and says nothing", async (r) => {
	await r.emit("before_agent_start", { prompt: "hi", messageType: "user" });
	await r.emit("agent_settled");
	assert.deepEqual([r.calls(), r.notes, r.status, r.messages], [[], [], [], []]);
	assert.throws(() => readFileSync(join(r.home, "calls")), "not even a probe ran");
});

run("a missing core is a clear tool error, not a crash", async (r) => {
	await assert.rejects(r.tool("oms_agents", {}), /OMS core not found .* Pi works without it/);
	await r.command("agents");
	assert.match(r.notes[0] ?? "", /not found/);
}, { bin: "/no/such/oms-v2" });

run("a review goes to another vendor and reports progress", async (r) => {
	const seen: string[] = [];
	const result = await r.tool("oms_delegate", { action: "review", task: "look" }, undefined, (u) => seen.push(body(u)));
	assert.match(body(result), /^\[r\w+ · review · claude opus high · succeeded · \d+s\]\nThe change is fine/);
	assert.equal(result.details.run.findings[0].severity, "high");
	assert.ok(seen.length > 0);
	await until("an empty footer", () => r.status.at(-1) === undefined);
	assert.equal(r.messages.length, 0, "a foreground result is not sent twice");
});

run("parallel calls run side by side and one failure hurts only itself", async (r) => {
	const call = (provider: string, task: string) => r.tool("oms_delegate", { action: "delegate", task, provider });
	const results = await Promise.all([call("codex", "FAKE=slow"), call("claude", "FAKE=crash"), call("agy", "FAKE=slow")]);
	const [a, b, c] = results.map(body) as [string, string, string];
	assert.match(a, /succeeded.*\nslow answer/);
	assert.match(b, /failed.*\nError: provider_crashed: .*segfault[^]*Partial output:\nhalf done/);
	assert.match(c, /succeeded/);
	assert.match(body(await r.tool("oms_agents", {})), /(r\w+ .*\n?){3}/);
});

run("a background result arrives once and wakes the agent", async (r) => {
	const started = await r.tool("oms_delegate", { action: "ask", task: "FAKE=slow", background: true });
	assert.match(body(started), /Started: r\w+/);
	assert.equal(r.messages.length, 0);
	await until("message", () => r.messages.length > 0);
	await r.tool("oms_agents", {});
	assert.equal(r.messages.length, 1);
	assert.match(r.messages[0]?.message.content, /slow answer/);
	assert.deepEqual(r.messages[0]?.options, { deliverAs: "steer", triggerTurn: true });
});

run("aborting the call cancels the worker", async (r) => {
	const abort = new AbortController();
	const pending = r.tool("oms_delegate", { action: "ask", task: "FAKE=hang" }, abort.signal);
	await until("worker", () => r.calls().length > 0);
	abort.abort();
	assert.match(body(await pending), /cancelled/);
});

run("a write run returns a patch and leaves the tree alone", async (r) => {
	const result = await r.tool("oms_delegate", { action: "delegate", task: "FAKE=edit", write: true });
	assert.match(body(result), /Nothing is applied yet\. Patch: .*change\.patch/);
	assert.equal(readFileSync(join(r.repo, "a.txt"), "utf8"), "hello\n");
	const idle = await r.tool("oms_delegate", { action: "delegate", task: "claim it", write: true });
	assert.match(body(idle), /No file was changed/);
});

run("a lost core interrupts its runs once and the next call starts another", async (r) => {
	await r.tool("oms_delegate", { action: "ask", task: "FAKE=hang", background: true });
	const pid = join(r.home, "detached");
	await until("worker", () => existsSync(pid) && readFileSync(pid, "utf8").endsWith("\n"));
	execFileSync("pkill", ["-KILL", "-P", String(process.pid), "-x", "oms-v2"]);
	await until("message", () => r.messages.length > 0);
	assert.match(r.messages[0]?.message.content, /interrupted/);
	assert.match(r.notes[0] ?? "", /core stopped \(SIGKILL\)/);
	const worker = readFileSync(pid, "utf8").trim();
	await until("the orphan's end without another call", () => !alive(worker));
	assert.match(body(await r.tool("oms_delegate", { action: "ask", task: "go on" })), /succeeded/);
	assert.match(body(await r.tool("oms_agents", {})), /interrupted/);
	assert.equal(r.messages.length, 1);
});

run("a long report is paged and a verdict is recorded", async (r) => {
	const { details } = await r.tool("oms_delegate", { action: "ask", task: "FAKE=huge" });
	const first = body(await r.tool("oms_result", { id: details.run.id }));
	assert.match(first, /continue with offset 24000\]$/);
	const next = body(await r.tool("oms_result", { id: details.run.id, offset: 24_000, verdict: "accepted" }));
	assert.notEqual(next.slice(0, 5000), first.slice(0, 5000));
	const transcript = await r.tool("oms_result", { id: details.run.id, transcript: true });
	assert.match(body(transcript), /line 3999/);
});

run("commands answer without a TUI", async (r) => {
	for (const args of ["", "quota", "models", "doctor", "nonsense"]) await r.command(args);
	assert.match(r.notes[0] ?? "", /No agents/);
	assert.match(r.notes[1] ?? "", /codex: logged in, subscription \(pro\), used weekly 10%/);
	assert.match(r.notes[2] ?? "", /gpt-9-sol \[low medium high\]/);
	assert.match(r.notes[4] ?? "", /Unknown: \/oms nonsense/);
	assert.deepEqual(r.calls(), []);
});

run("the advisor is off until asked for and speaks only about real findings", async (r) => {
	const turn = async (prompt: string) => {
		await r.emit("before_agent_start", { prompt, messageType: "user" });
		await r.emit("tool_result", { toolName: "edit", isError: false });
		await r.emit("agent_settled");
	};
	await turn("change it");
	assert.deepEqual(r.calls(), []);
	await r.command("advisor on");
	await r.emit("agent_settled");
	assert.deepEqual(r.calls(), [], "no edit, no review");
	await turn("change it");
	await until("advice", () => r.messages.length > 0);
	assert.deepEqual(r.messages[0]?.options, { deliverAs: "nextTurn" });
	assert.match(readFileSync(join(r.home, "task.claude"), "utf8"), /Review the uncommitted changes[^]*change it/);
	await turn("again FAKE=slow");
	await until("second review", () => r.status.at(-1) === undefined && r.calls().length === 2);
	assert.equal(r.messages.length, 1, "nothing to say, nothing said");
});
