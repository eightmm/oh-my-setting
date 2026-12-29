// The socket of a Pi session with a stand-in for Pi's API, against the samples
// that the web's tests read too. load.test.ts does the same with the real Pi.
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { args, type ChatHost, chat, cut, page } from "../src/chat.ts";
import { ask, dial, look, shortState } from "./rig.ts";

// biome-ignore lint: stand-ins and samples have only what is read here.
type Any = any;
const samples: Any = JSON.parse(readFileSync(new URL("../../../tests/fixtures/pi-chat.json", import.meta.url), "utf8"));
const SESSION = samples.greeting.working.session;
const model = { provider: "vllm", id: "qwen4" };

/** Entries as Pi's session has them, each the child of the one before it. */
function session(entries: [id: string, rest: object][]) {
	const all = new Map<string, Any>();
	let leaf: string | null = null;
	const add = (id: string, rest: object) => {
		all.set(id, { id, parentId: leaf, timestamp: new Date((1798509000 + all.size - 2) * 1000).toISOString(), ...rest });
		leaf = id;
	};
	for (const [id, rest] of entries) add(id, rest);
	return { add, getEntry: (id: string) => all.get(id), getLeafId: () => leaf, getEntries: () => [...all.values()] };
}
const said = (message: object) => ({ type: "message", message });
const user = (text: string, more = {}) => said({ role: "user", content: [{ type: "text", text }], ...more });
const assistant = (text: string, more = {}) => said({ role: "assistant", ...{ provider: "vllm", model: "qwen4", stopReason: "stop" }, content: text ? [{ type: "text", text }] : [], ...more });

/** The entries behind the sample answer. */
const sample = () =>
	session([
		["e-1", user("before")],
		["e0", { type: "thinking_level_change", thinkingLevel: "off" }],
		["e1", user("run the tests", { omsId: samples.request.send.id })],
		["e2", assistant("I run them.", { content: [
			{ type: "thinking", thinking: "hidden" },
			{ type: "text", text: "I run them." },
			{ type: "toolCall", id: "c1", name: "bash", arguments: { command: 'curl -d {"password":"hunter2hunter2"} localhost', timeout: 5 } },
		] })],
		["e3", said({ role: "toolResult", toolCallId: "c1", toolName: "bash", isError: true, content: [{ type: "text", text: "no such host" }] })],
		["e4", { type: "model_change", provider: "vllm", modelId: "qwen4" }],
		["e5", said({ role: "bashExecution", command: "ls", output: "README.md" })],
		["e6", { type: "compaction", summary: "Earlier: tests were run." }],
		["e7", assistant("", { stopReason: "error", errorMessage: "usage limit reached" })],
	]);

/** `chat` on a socket of its own, and Pi's side of it. */
async function open(work: (r: {
	path: string;
	ctx: Any;
	host: { -readonly [K in keyof ChatHost]: ChatHost[K] };
	emit(event: string, data?: object): Promise<Any>;
}) => Promise<void>, entries = sample()): Promise<void> {
	const home = mkdtempSync(join(tmpdir(), "oms-chat-"));
	const env = { ...process.env };
	for (const key of Object.keys(process.env)) if (key.startsWith("TMUX")) delete process.env[key];
	const path = join(shortState(home), `${process.pid}.sock`);
	const handlers: Record<string, Any[]> = {};
	const ctx: Any = {
		mode: "rpc",
		cwd: "/work/repo",
		model,
		isIdle: () => true,
		hasPendingMessages: () => false,
		modelRegistry: { hasConfiguredAuth: () => true },
		sessionManager: { ...entries, getSessionId: () => SESSION, getSessionName: () => "a talk" },
	};
	const emit = async (event: string, data = {}) => {
		let answer: Any;
		for (const handler of handlers[event] ?? []) answer = (await handler(data, ctx)) ?? answer;
		return answer;
	};
	const host = { session: () => SESSION };
	chat({ on: (event: string, handler: Any) => void (handlers[event] ??= []).push(handler) } as unknown as ExtensionAPI, host);
	try {
		await emit("session_start", { reason: "startup" });
		await work({ path, ctx, host, emit });
	} finally {
		await emit("session_shutdown", { reason: "quit" });
		assert.equal(existsSync(path), false, "its own file goes with it");
		for (const key of Object.keys(process.env)) if (!(key in env)) delete process.env[key];
		Object.assign(process.env, env);
		rmSync(home, { recursive: true, force: true });
	}
}

/** What differs from process to process, and what these tests did before. */
const known = ({ pid, boot, rev, turn, ...rest }: Any) => {
	assert.ok(pid === process.pid && /^[0-9a-f]{8}$/.test(boot) && rev > 0 && turn >= 0);
	return rest;
};
const expected = ({ pid: _pid, boot: _boot, rev: _rev, turn: _turn, ...rest }: Any) => rest;

test("greeting and page are the samples the web reads", async () => {
	await open(async ({ path, ctx, emit }) => {
		assert.equal(statSync(join(path, "..")).mode & 0o777, 0o700);
		const first = await look(path);
		assert.equal((await look(path)).rev, first.rev, "nothing changed");
		ctx.isIdle = () => false;
		assert.deepEqual([(await look(path)).state, (await look(path)).why], ["busy", "Pi compacts or summarises"]);
		await emit("before_agent_start");
		const { sent: _sent, pane: _pane, ...working } = expected(samples.greeting.working);
		const { sent: _none, pane, ...now } = known(await look(path));
		assert.deepEqual([now, pane], [working, null]);
		assert.equal((await look(path)).turn, first.turn + 1);

		await emit("ui_prompt_start", { kind: "custom" });
		assert.equal((await look(path)).state, "working", "the user's own Hub asks nothing");
		await emit("ui_prompt_start", { kind: "confirm", title: "Run it?" });
		const asking = await look(path);
		assert.deepEqual([asking.state, asking.asks], ["asking", samples.greeting.asking.asks]);
		await emit("ui_prompt_end");

		await emit("message_update", { message: { role: "assistant", content: [{ type: "thinking", thinking: "no" }, { type: "text", text: "The tests " }] } });
		await emit("tool_execution_start", { toolCallId: "c2", toolName: "read", args: { path: "README.md" } });
		const { entries, more, reset, live, tools } = await ask(path, { op: "talk", limit: 7 });
		const want = samples.answer.talk;
		const plain = want.entries.map(({ web: _web, ...e }: Any) => (e.id === "e3" ? { ...e, cut: 0 } : e));
		assert.deepEqual({ entries, more, reset, live, tools }, { entries: plain, more: want.more, reset: want.reset, live: want.live, tools: want.tools });

		await emit("message_end", { message: { role: "assistant" } });
		await emit("agent_settled");
		ctx.isIdle = () => true;
		[ctx.model, ctx.sessionManager.getSessionName] = [undefined, () => undefined];
		const { sent: _out, ...outside } = expected(samples.greeting.outside);
		const { sent: _here, ...left } = known(await look(path));
		assert.deepEqual(left, outside);
		assert.deepEqual([(await ask(path, { op: "talk" })).live, (await ask(path, { op: "talk" })).tools], [null, []]);
	});
});

test("pages follow the branch from an entry in both directions and say when one is not there", () => {
	const talk = session([["m", { type: "model_change", provider: "a", modelId: "b" }]]);
	for (let i = 0; i < 120; i++) talk.add(`u${i}`, user(`word ${i}`));
	const ids = (ask: object) => {
		const { entries, more, reset } = page(talk as Any, ask);
		return [entries[0]?.id, entries.at(-1)?.id, entries.length, more, reset];
	};
	assert.deepEqual(ids({}), ["u70", "u119", 50, "u70", false]);
	assert.deepEqual(ids({ before: "u70" }), ["u20", "u69", 50, "u20", false]);
	assert.deepEqual(ids({ before: "u20" }), ["m", "u19", 21, null, false]);
	assert.deepEqual(ids({ after: "u116" }), ["u117", "u119", 3, null, false]);
	assert.deepEqual(ids({ after: "u119" }), [undefined, undefined, 0, null, false]);
	// More came than one page holds, or the branch was left: the newest page takes the place of what is shown.
	assert.deepEqual(ids({ after: "u69" }), ["u70", "u119", 50, null, false]);
	assert.deepEqual(ids({ after: "u68" }), ["u70", "u119", 50, "u70", true]);
	assert.deepEqual(ids({ after: "gone" }), ["u70", "u119", 50, "u70", true]);
	assert.deepEqual(ids({ before: "gone", limit: 1 }), ["u119", "u119", 1, "u119", true]);

	// What is not shown is looked at for 400 entries, and only what can be shown is announced.
	const quiet = session([["old", user("old")]]);
	for (let i = 0; i < 500; i++) quiet.add(`q${i}`, { type: "custom", customType: "x" });
	assert.deepEqual([page(quiet as Any, {}).entries.length, page(quiet as Any, {}).more], [0, "q100"]);
	assert.deepEqual(page(quiet as Any, { before: "q100" }).entries.map((e) => e.id), ["old"]);
	const start = session([["t", { type: "thinking_level_change" }], ["a", user("a")]]);
	assert.equal(page(start as Any, { limit: 1 }).more, null);

	const long = session([]);
	for (let i = 0; i < 40; i++) long.add(`l${i}`, assistant("가".repeat(20_000)));
	const { entries, more } = page(long as Any, {});
	assert.deepEqual([entries.length, more], [17, "l23"], "512 KiB of text end a page");
	assert.equal(Buffer.byteLength(entries[0]?.text ?? "") + (entries[0]?.cut ?? 0), 60_000);
});

test("a cut splits no character and arguments stay lines a key is found in", () => {
	assert.deepEqual(cut("ab가나", 6), { text: "ab가", cut: 3 });
	assert.deepEqual(cut("ab가나", 4, true), { text: "나", cut: 5 });
	assert.deepEqual(cut("aa😀", 3), { text: "aa", cut: 4 });
	assert.deepEqual(cut("😀aa", 3, true), { text: "aa", cut: 4 });
	assert.deepEqual(cut("abc", 3), { text: "abc", cut: 0 });
	assert.equal(args({ edits: [{ oldText: "a\nb", newText: "" }], deep: { on: true, no: null } }), "edits.0.oldText: a\nb\nedits.0.newText: \ndeep.on: true\ndeep.no: null");
	assert.equal(args("raw"), "raw");
	assert.equal(args(undefined), "");
	const half = args({ command: `${"x ".repeat(505)}password=hunter2hunter2` });
	assert.match(half, /x …$/, "half a key is left out, as nobody would know it for one");
	assert.ok(args({ text: "y".repeat(100_000) }).length < 1100);
});

test("a line that is no request harms nobody: unknown, long, broken, late or in pieces", async () => {
	await open(async ({ path, host }) => {
		assert.deepEqual(await ask(path, { op: "dance" }), samples.answer.unsupported);
		assert.deepEqual(await ask(path, { op: "talk", v: 2 }), samples.answer.unsupported);
		assert.equal((await ask(path, { op: "talk", session: "other" })).error.kind, "elsewhere");
		const raw = async (...parts: string[]) => {
			const line = dial(path);
			await line.greeting();
			for (const part of parts) {
				line.socket.write(part);
				await new Promise((r) => setTimeout(r, 5));
			}
			const answer = await line.answer();
			line.close();
			return answer;
		};
		assert.equal((await raw("{nonsense}\n")).error.kind, "failed");
		assert.deepEqual(await raw("null\n"), samples.answer.unsupported);
		assert.equal((await raw('{"v":1,"op":"talk","ses', `sion":"${SESSION}"}\n{"v":1}\n`)).entries.length, 8);
		assert.equal(await raw(`{"v":1,"op":"${"x".repeat(70_000)}"}\n`), undefined);
		const seventeen = Array.from({ length: 17 }, () => dial(path));
		const greeted = await Promise.all(seventeen.map((line) => line.greeting()));
		assert.equal(greeted.filter(Boolean).length, 16);
		for (const line of seventeen) line.close();
		host.session = () => undefined as unknown as string;
		assert.equal(await look(path), undefined, "a session that is being left does not greet");
	});
});
