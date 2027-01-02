// The socket of a Pi session with a stand-in for Pi's API, against the samples
// that the web's tests read too. load.test.ts does the same with the real Pi.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { args, type ChatHost, chat, cut, idleCompaction, page } from "../src/chat.ts";
import { Questions } from "../src/consent.ts";
import { stateRoot } from "../src/core.ts";
import { ask, dial, look, shortState } from "./rig.ts";

// biome-ignore lint: stand-ins and samples have only what is read here.
type Any = any;
const samples: Any = JSON.parse(readFileSync(new URL("../../../tests/fixtures/pi-chat.json", import.meta.url), "utf8"));
const SESSION = samples.greeting.working.session;
const model = { provider: "vllm", id: "qwen4", input: ["text", "image"] };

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
			{ type: "thinking", thinking: "**Look first.** With password=hunter2hunter2 it ran." },
			{ type: "thinking", thinking: "sealed", redacted: true, thinkingSignature: "x" },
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
	/** The core, whose calls end up here. */
	core: Any;
	/** What Pi was given with `sendUserMessage`. */
	given: Any[];
	/** Pi's own settings. */
	settings: Any;
	api: Any;
	emit(event: string, data?: object): Promise<Any>;
}) => Promise<void>, entries = sample(), before: (path: string) => void = () => {}): Promise<void> {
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
		sessionManager: { ...entries, getSessionId: () => SESSION, getSessionName: () => "a talk", getSessionFile: () => undefined },
		ui: { getEditorText: () => "" },
	};
	const emit = async (event: string, data = {}) => {
		let answer: Any;
		for (const handler of handlers[event] ?? []) answer = (await handler(data, ctx)) ?? answer;
		return answer;
	};
	const host = { session: () => SESSION, barred: async () => undefined as string | undefined, busy: () => false };
	const given: Any[] = [];
	const core: Any = { started: false, call: async () => assert.fail("nothing starts a core") };
	const settings: Any = {};
	const api = { getSettings: () => settings, on: (event: string, handler: Any) => void (handlers[event] ??= []).push(handler), sendUserMessage: (text: string, how: object) => given.push([text, how]), appendEntry: (customType: string, data: object) => entries.add(`o${entries.getEntries().length}`, { type: "custom", customType, data }) };
	chat(api as unknown as ExtensionAPI, core, host);
	try {
		before(path);
		await emit("session_start", { reason: "startup" });
		await work({ path, ctx, host, core, given, settings, api, emit });
	} finally {
		await emit("session_shutdown", { reason: "quit" });
		assert.equal(existsSync(path), false, "its own file goes with it");
		for (const key of Object.keys(process.env)) if (!(key in env)) delete process.env[key];
		Object.assign(process.env, env);
		// The next one is another process.
		delete (globalThis as Any)[Symbol.for("oms.chat")];
		rmSync(home, { recursive: true, force: true });
	}
}

/** What differs from process to process, and what these tests did before. */
const known = ({ pid, boot, rev, turn, ...rest }: Any) => {
	assert.ok(pid === process.pid && /^[0-9a-f]{8}$/.test(boot) && rev > 0 && turn >= 0);
	return rest;
};
const expected = ({ pid: _pid, boot: _boot, rev: _rev, turn: _turn, ...rest }: Any) => rest;

test("idle compaction waits 10 minutes at 75% or an hour at 50%, once per reply", async (t) => {
	await open(async ({ ctx, api, emit, settings, host }) => {
		t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
		const hour = 3_600_000, early = 600_000;
		let calls = 0, checks = 0, tokens: number | null = 50_000;
		ctx.model = { ...model, baseUrl: "http://localhost:8080" };
		ctx.getContextUsage = () => { checks++; return { tokens, contextWindow: 100_000 }; };
		ctx.compact = () => { calls++; };
		const reply = async (aborted = false) => {
			await emit("before_agent_start", { messageType: "user", prompt: "work" });
			await emit("message_end", assistant("finished"));
			await emit("agent_settled", { aborted });
		};
		await reply();
		t.mock.timers.tick(early - 1);
		assert.equal(checks, 0);
		t.mock.timers.tick(1);
		assert.equal(checks, 1);
		await emit("input", { source: "interactive", text: "more" });
		t.mock.timers.tick(hour);
		assert.equal(checks, 1);
		await reply();
		t.mock.timers.tick(early);
		t.mock.timers.tick(hour - early - 1);
		assert.equal(calls, 0);
		t.mock.timers.tick(1);
		t.mock.timers.tick(12 * hour);
		assert.equal(calls, 1);
		assert.equal(checks, 3);
		for (tokens of [49_999, null]) { await reply(); t.mock.timers.tick(hour); }
		tokens = 80_000;
		await reply(true); t.mock.timers.tick(hour);
		await reply(); await emit("session_before_compact", { reason: "manual" }); await emit("session_compact"); t.mock.timers.tick(hour);
		await reply(); await emit("model_select"); t.mock.timers.tick(hour);
		await reply(); ctx.sessionManager.add("other", user("new branch")); t.mock.timers.tick(hour);
		assert.equal(idleCompaction(api, ctx, false), false);
		await reply(); t.mock.timers.tick(hour);
		assert.equal(idleCompaction(api, ctx), false);
		assert.equal(idleCompaction(api, ctx, true), true);
		settings.compaction = { enabled: false };
		await reply(); t.mock.timers.tick(hour);
		settings.compaction.enabled = true;
		host.working = () => true;
		await reply(); t.mock.timers.tick(hour);
		host.working = () => false;
		ctx.hasPendingMessages = () => true;
		await reply(); t.mock.timers.tick(hour);
		ctx.hasPendingMessages = () => false;
		ctx.ui.getEditorText = () => "draft";
		await reply(); t.mock.timers.tick(hour);
		ctx.ui.getEditorText = () => "";
		await reply(); await emit("ui_prompt_start", { kind: "confirm" }); t.mock.timers.tick(hour); await emit("ui_prompt_end");
		assert.equal(calls, 1);
		tokens = 75_000;
		await reply(); t.mock.timers.tick(early - 1);
		assert.equal(calls, 1);
		t.mock.timers.tick(1);
		assert.equal(calls, 2);
		t.mock.timers.tick(hour);
		assert.equal(calls, 2);
		tokens = 74_999;
		await reply(); t.mock.timers.tick(early);
		assert.equal(calls, 2);
		host.interruptible = () => false;
		t.mock.timers.tick(hour - early);
		assert.equal(calls, 2);
	});
});

test("idle compaction refuses paid and unknown providers even if the main would be allowed", async (t) => {
	await open(async ({ ctx, emit }) => {
		t.mock.timers.enable({ apis: ["setTimeout"] });
		let calls = 0;
		ctx.getContextUsage = () => ({ tokens: 150_000, contextWindow: 200_000 });
		ctx.compact = () => { calls++; };
		Object.assign(ctx.modelRegistry, { isUsingOAuth: () => true, getRegisteredProviderConfig: () => undefined, getRegisteredNativeProvider: () => undefined });
		for (const [provider, baseUrl] of [["anthropic", "https://api.anthropic.com"], ["openai-codex", "https://unknown.example"], ["openai-codex", "https://chatgpt.com"]]) {
			ctx.model = { ...model, provider, baseUrl };
			await emit("before_agent_start", { messageType: "user", prompt: "work" });
			await emit("message_end", assistant("finished"));
			await emit("agent_settled", { aborted: false });
			t.mock.timers.tick(3_600_000);
			assert.equal(calls, baseUrl === "https://chatgpt.com" ? 1 : 0);
		}
	});
});

test("model response counts come from Pi, not a guess from the text", async () => {
	await open(async ({ path, ctx }) => {
		ctx.sessionManager.add("known", assistant("reply", { usage: { totalTokens: 842, output: 82, cost: { total: 0.0123 } } }));
		ctx.sessionManager.add("unknown", assistant("reply"));
		const { entries } = await ask(path, { op: "talk" });
		assert.equal(entries.at(-2).tokens, 842);
		assert.equal(entries.at(-2).output_tokens, 82);
		assert.equal(entries.at(-2).estimated_usd, 0.0123);
		assert.equal("estimated_usd" in entries.at(-1), false);
		assert.equal("tokens" in entries.at(-1), false);
	});
});

test("web push allows only known HTTPS endpoints, sends no payload and drops expired devices", async () => {
	const { webPush } = await import("../src/webpush.ts");
	const push = webPush();
	for (const url of ["http://fcm.googleapis.com/test", "https://localhost/test", "https://fcm.googleapis.com.invalid/test", "https://web.push.apple.com/../test"]) assert.throws(() => push.configure(url, true));
	const url = "https://web.push.apple.com/test";
	const { key } = push.configure(url, true);
	assert.equal(key.length, 87);
	const saved = globalThis.fetch;
	let sent: RequestInit | undefined;
	try {
		globalThis.fetch = async (_input, init) => { sent = init; return new Response(null, { status: 410 }); };
		await push.notify();
		assert.ok(sent);
		assert.equal(sent.body, undefined);
		assert.equal(sent.redirect, "error");
		assert.ok(new Headers(sent.headers).get("Authorization")?.endsWith(`k=${key}`));
		assert.equal(push.configure(url, undefined).active, false);
	} finally { globalThis.fetch = saved; }
});

test("editable follow-ups reject stale edits, respect ordering and pause on abort", async () => {
	await open(async ({ path, ctx, given, emit }) => {
		await emit("before_agent_start");
		ctx.isIdle = () => false;
		const { boot, turn } = await ask(path, { op: "talk" });
		const queue = (version?: string, rows?: string[]) => ask(path, { op: "queue", boot, turn, version, rows });
		const empty = await queue();
		const long = "한".repeat(80000);
		assert.ok((await queue(empty.version, [long, "가".repeat(8000)])).error);
		const first = await queue(empty.version, [long, "two", "three"]);
		assert.equal(first.rows[0], long);
		assert.ok((await queue(empty.version, [])).error);
		assert.ok((await queue(first.version, ["/login"])).error);
		const edited = await queue(first.version, ["new three", "two"]);
		assert.deepEqual(edited.rows, ["new three", "two"]);
		assert.equal(given.length, 0);
		ctx.isIdle = () => true;
		await emit("message_end", { message: { role: "assistant", stopReason: "stop" } });
		await emit("agent_settled", { aborted: true });
		assert.equal((await queue()).paused, true);
		assert.equal(given.length, 0);
		await emit("before_agent_start");
		ctx.isIdle = () => false;
		const resumed = await ask(path, { op: "queue", boot, turn: turn + 1, version: edited.version, rows: edited.rows });
		assert.equal(resumed.paused, false);
		ctx.isIdle = () => true;
		await emit("message_end", { message: { role: "assistant", stopReason: "stop" } });
		await emit("agent_settled", { aborted: false });
		await new Promise<void>((resolve) => setImmediate(resolve));
		assert.deepEqual(given, [["new three", { deliverAs: "steer" }]]);
	});
});

for (const reason of ["manual", "overflow"] as const) {
	for (const failed of [false, true]) test(`${reason} compaction ${failed ? "pauses" : "releases"} queued text`, async () => {
		await open(async ({ path, ctx, given, emit }) => {
			if (reason === "overflow") await emit("before_agent_start");
			ctx.isIdle = () => false;
			await emit("session_before_compact", { reason });
			const { boot, turn } = await ask(path, { op: "talk" });
			const queue = (version?: string, rows?: string[]) => ask(path, { op: "queue", boot, turn, version, rows });
			const saved = await queue((await queue()).version, ["follow up", "second"]);
			assert.equal(saved.paused, false);
			await emit(failed ? "session_compact_failed" : "session_compact", { aborted: failed });
			await new Promise<void>((resolve) => setImmediate(resolve));
			assert.deepEqual(given, []);
			ctx.isIdle = () => true;
			if (reason === "overflow") {
				await emit("message_end", { message: { role: "assistant", stopReason: "stop" } });
				await emit("agent_settled", { aborted: false });
			}
			await new Promise<void>((resolve) => setTimeout(resolve, 150));
			assert.deepEqual(given, failed ? [] : [["follow up", { deliverAs: "steer" }]]);
			assert.deepEqual((await queue()).rows, failed ? saved.rows : ["second"]);
			assert.equal((await queue()).paused, failed);
		});
	});
}

test("pre-prompt compaction waits for the incoming turn to finish", async () => {
	await open(async ({ path, ctx, given, emit }) => {
		await emit("input", { source: "interactive", text: "begin" });
		ctx.isIdle = () => false;
		await emit("session_before_compact", { reason: "threshold" });
		const { boot, turn } = await ask(path, { op: "talk" });
		const request = { op: "queue", boot, turn };
		const { version } = await ask(path, request);
		assert.equal((await ask(path, { ...request, version, rows: ["after"] })).paused, false);
		await emit("session_compact");
		await emit("before_agent_start");
		assert.deepEqual(given, []);
		ctx.isIdle = () => true;
		await emit("message_end", { message: { role: "assistant", stopReason: "stop" } });
		await emit("agent_settled", { aborted: false });
		await new Promise<void>((resolve) => setImmediate(resolve));
		assert.deepEqual(given, [["after", { deliverAs: "steer" }]]);
	});
});

test("targeted and during sends keep the message limit, not the short control line limit", async () => {
	for (const op of ["targeted", "during"]) await open(async ({ path, ctx, given, emit }) => {
		if (op === "during") {
			ctx.isIdle = () => false;
			await emit("before_agent_start");
		}
		const { boot, turn, model, max_text } = await look(path);
		const send = (text: string, more = {}) => ask(path, { op, boot, turn, model, id: id(33), text, when: "now", ...more });
		const text = op === "targeted" ? "한".repeat(22161) : '"'.repeat(max_text);
		assert.equal((await send(text, { turn: turn + 1 }))?.state, "refused");
		assert.equal((await send("x".repeat(max_text + 1)))?.error?.kind, "failed");
		assert.equal(given.length, 0);
		assert.equal((await send(text))?.state, "handed");
		assert.equal(given.length, 1);
		assert.ok(given[0][0] === text);
	});
});

test("targeted questions refuse a changed model, process, turn or pending queue", async () => {
	await open(async ({ path, ctx, given }) => {
		const { boot, turn, model } = await ask(path, { op: "talk" });
		const send = (more = {}) => ask(path, { op: "targeted", boot, turn, model, id: id(15), when: "now", text: "compare", ...more });
		for (const change of [{ boot: "stale" }, { model: "other" }, { turn: turn + 1 }]) assert.equal((await send(change)).state, "refused");
		ctx.hasPendingMessages = () => true;
		assert.equal((await send()).state, "refused");
		assert.equal(given.length, 0);
		ctx.hasPendingMessages = () => false;
		assert.equal((await send()).state, "handed");
		assert.equal(given.length, 1);
	});
});

test("split delivery steers or follows up only on the selected running turn", async () => {
	await open(async ({ path, ctx, given, emit }) => {
		const send = (row: Any, more = {}) => ask(path, { op: "during", boot: row.boot, turn: row.turn, model: row.model, id: id(31), text: "guide", when: "now", ...more });
		const before = await look(path);
		assert.equal((await send(before)).state, "refused");
		ctx.isIdle = () => false;
		await emit("before_agent_start");
		const row = await look(path);
		for (const change of [{ boot: "stale" }, { model: "other" }, { turn: before.turn }, { op: "targeted" }]) assert.equal((await send(row, change)).state, "refused");
		assert.equal((await send(row)).state, "handed");
		assert.equal((await send(row, { id: id(32), text: "later", when: "after" })).state, "handed");
		assert.deepEqual(given, [["guide", { deliverAs: "steer" }], ["later", { deliverAs: "followUp" }]]);
	});
});

test("web rename checks title and turn without interrupting idle or working Pi", async () => {
	await open(async ({ path, ctx, api, given, emit }) => {
		let name: string | undefined;
		ctx.sessionManager.getSessionName = () => name;
		api.setSessionName = (value: string) => { name = value; };
		const { boot, turn, renameable } = await ask(path, { op: "talk" });
		assert.equal(renameable, true);
		const rename = (more = {}) => ask(path, { op: "rename", boot, turn, name: "새 제목", from: "a talk", ...more });
		assert.equal((await look(path)).name, null);
		assert.ok((await rename({ from: "project" })).error);
		assert.equal((await rename({ from: null, name: "a talk" })).name, "a talk");
		for (const invalid of [{ name: " " }, { name: "a\nb" }, { name: "x".repeat(241) }, { boot: "stale" }, { turn: turn + 1 }, { from: "other" }]) assert.ok((await rename(invalid)).error);
		ctx.hasPendingMessages = () => true;
		assert.ok((await rename()).error);
		ctx.hasPendingMessages = () => false;
		assert.equal((await rename()).name, "새 제목");
		assert.equal((await look(path)).name, "새 제목");
		assert.ok((await rename()).error);
		ctx.isIdle = () => false;
		await emit("before_agent_start");
		const working = await look(path);
		const change = { from: name, name: "작업 중", turn: working.turn };
		assert.ok((await rename({ ...change, turn })).error);
		await emit("session_before_compact", { reason: "threshold" });
		assert.ok((await rename(change)).error);
		await emit("session_compact_failed", { aborted: true });
		assert.equal((await rename(change)).name, "작업 중");
		const after = await look(path);
		assert.deepEqual([after.name, after.state, after.turn], ["작업 중", "working", working.turn]);
		assert.ok((await rename(change)).error);
		assert.deepEqual(given, []);
	});
});

test("web reload stays on one idle interactive turn and preserves terminal drafts", async () => {
	await open(async ({ host, path, ctx, given, emit }) => {
		const { boot, turn } = await look(path);
		const reload = (more = {}) => ask(path, { op: "reload", boot, turn, ...more });
		const requests: (() => boolean)[] = [];
		host.reload = (current) => requests.push(current);
		assert.equal((await reload()).error.kind, "unsupported");
		ctx.mode = "tui";
		assert.ok((await reload({ turn: turn + 1 })).error);
		assert.ok((await reload({ boot: "old" })).error);
		ctx.ui.getEditorText = () => "draft";
		assert.ok((await reload()).error);
		ctx.ui.getEditorText = () => "";
		ctx.hasPendingMessages = () => true;
		assert.ok((await reload()).error);
		ctx.hasPendingMessages = () => false;
		host.interruptible = () => false;
		assert.ok((await reload()).error);
		host.interruptible = () => true;
		assert.equal((await reload()).accepted, "reload");
		await look(path);
		assert.equal(requests.length, 1);
		const current = requests[0];
		assert.ok(current && current());
		ctx.isIdle = () => false;
		await emit("before_agent_start");
		assert.ok(!current());
		assert.deepEqual(given, []);
	});
});

test("web shutdown is pinned to an idle turn; only delete retires the current Pi-managed file", async () => {
	for (const op of ["close", "delete"]) await open(async ({ path, ctx, host }) => {
		const dir = stateRoot(), file = join(dir, `time_${SESSION}.jsonl`);
		writeFileSync(file, "conversation");
		ctx.sessionManager.getSessionDir = () => dir;
		ctx.sessionManager.getSessionFile = () => file;
		let exits = 0;
		ctx.shutdown = () => exits++;
		const { boot, turn } = await look(path);
		const finish = (more = {}) => ask(path, { op, boot, turn, ...more });
		assert.ok((await finish({ turn: turn + 1 })).error);
		assert.ok((await finish({ boot: "stale" })).error);
		ctx.hasPendingMessages = () => true;
		assert.ok((await finish()).error);
		ctx.hasPendingMessages = () => false;
		host.working = () => true;
		assert.ok((await finish()).error);
		host.working = () => false;
		assert.equal(exits, 0);
		assert.equal((await finish()).accepted, op);
		assert.equal(exits, 1);
		assert.equal(existsSync(file), op === "close");
		assert.ok((await finish()).error);
	});
});

test("only the waiting OMS confirmation can be answered; a command needs terminal access", async () => {
	await open(async ({ path, host, ctx, emit, given }) => {
		const questions = host.questions = new Questions();
		ctx.ui.confirm = (_: string, _message: string, { signal }: { signal: AbortSignal }) =>
			new Promise<boolean>((finish) => signal.addEventListener("abort", () => finish(false), { once: true }));
		for (const command of [false, true]) {
			const result = questions.ask(ctx as never, "Approve?", "Only in this session", { current: () => {}, command });
			await emit("ui_prompt_start", { kind: "confirm", title: "Approve?" });
			const { boot, turn, confirmation } = await ask(path, { op: "talk" });
			assert.deepEqual(confirmation, questions.pending());
			assert.ok(confirmation);
			const answer = { op: "answer", id: confirmation.id, yes: true, boot, turn, terminal: command };
			for (const wrong of [{ id: "bad" }, { turn: turn + 1 }, { boot: "bad" }, { yes: "yes" }, ...(command ? [{ terminal: false }] : [])]) {
				assert.equal((await ask(path, { ...answer, ...wrong })).answered, false);
			}
			assert.equal((await ask(path, answer)).answered, true);
			assert.equal(await result, true);
			assert.equal((await ask(path, answer)).answered, false);
			await emit("ui_prompt_end");
		}
		assert.deepEqual(given, []);
	});
});

test("choose only a covered model and a level Pi offers, from the idle state the web saw", async () => {
	const local = (id: string, reasoning = false) => ({ provider: "vllm", id, input: ["text"], baseUrl: "http://127.0.0.1:8000/v1", reasoning });
	const paid = { ...local("big"), provider: "openai", baseUrl: "https://api.openai.com/v1" };
	await open(async ({ path, ctx, api, emit, host, given }) => {
		let effort = "off";
		const calls: string[] = [];
		ctx.model = local("a");
		ctx.modelRegistry = {
			hasConfiguredAuth: () => true,
			isUsingOAuth: () => false,
			getProviderAuthStatus: () => ({ configured: true, source: "environment", label: "SECRET_KEY" }),
			getAvailable: () => [paid, local("x"), local("x"), local("b", true), ...Array.from({ length: 200 }, (_, i) => local(`m${i}`)), local("a")],
		};
		assert.ok(!(await ask(path, { op: "talk" })).selectable, "Pi lacks the setters");
		Object.assign(api, {
			getThinkingLevel: () => effort,
			setThinkingLevel: (level: string) => { calls.push(level); effort = level; },
			setModel: async (m: Any) => { calls.push(m.id); ctx.model = m; return true; },
		});
		const talk = await ask(path, { op: "talk" });
		assert.deepEqual([talk.selectable, talk.effort], [true, "off"]);
		const list = await ask(path, { op: "models" });
		assert.deepEqual([list.model, list.effort, list.models.length, list.models[0]], ["vllm/a", "off", 128, { model: "vllm/a", levels: ["off"] }]);
		assert.doesNotMatch(JSON.stringify(list), /openai|SECRET|127\.0|vllm\/x/);
		let turn = talk.turn;
		const choose = (more: object) => ask(path, { op: "choose", boot: talk.boot, turn, from: "vllm/a", previous: "off", model: "vllm/a", ...more });
		for (const more of [{ boot: "x" }, { turn: 9 }, { from: "vllm/b" }, { previous: null }, { model: "openai/big" }, { effort: "high" }]) {
			assert.equal((await choose(more)).ok, false, JSON.stringify(more));
		}
		ctx.isIdle = () => false;
		assert.equal((await choose({ model: "vllm/b" })).ok, false);
		ctx.isIdle = () => true;
		await emit("input", { source: "interactive", text: "typed" });
		assert.equal((await choose({ model: "vllm/b" })).why, "Pi is not idle");
		await emit("before_agent_start");
		turn++;
		assert.equal((await choose({ session: "other" })).error.kind, "elsewhere");
		assert.deepEqual(calls, []);
		assert.deepEqual(await choose({ model: "vllm/b", effort: "high" }), { v: 1, ok: true, model: "vllm/b", effort: "high" });
		const from = { from: "vllm/b", previous: "high", model: "vllm/b" };
		assert.equal((await choose({ ...from, effort: "low" })).ok, true);
		assert.deepEqual(calls, ["b", "high", "low"]);
		from.previous = "low";
		api.setThinkingLevel = () => {};
		assert.equal((await choose({ ...from, effort: "high" })).ok, false);
		const slow = Promise.withResolvers<boolean>();
		const started = Promise.withResolvers<void>();
		api.setModel = () => { started.resolve(); return slow.promise; };
		assert.equal((await choose({ ...from, model: "vllm/a" })).ok, false, "no longer in the first 128");
		const first = choose({ ...from, model: "vllm/m0" });
		await Promise.race([started.promise, first.then((v) => assert.fail(`selection did not start: ${JSON.stringify(v)}`))]);
		try {
			assert.equal((await choose({ ...from, model: "vllm/m0" })).why, "Pi is not idle");
		} finally { slow.resolve(false); }
		assert.equal((await first).ok, false);
		host.busy = () => true;
		assert.equal((await choose(from)).ok, false);
		assert.deepEqual(given, []);
	});
});

test("only a conversation reader asks Pi for context usage, once per leaf and model", async () => {
	await open(async ({ ctx, path }) => {
		let calls = 0;
		ctx.getContextUsage = () => ({ contextWindow: 80_000, tokens: ++calls === 1 ? 6000 : null });
		const read = async () => (await ask(path, { op: "talk", context: true })).context;
		await look(path);
		assert.equal((await ask(path, { op: "talk" })).context, undefined);
		assert.equal(calls, 0);
		assert.deepEqual(await read(), { window: 80_000, used: 6000 });
		await read();
		assert.equal(calls, 1);
		const summary = "Earlier".repeat(6000);
		ctx.sessionManager.add("more", { type: "compaction", tokensBefore: 6000, summary });
		const page = await ask(path, { op: "talk", context: true });
		assert.deepEqual(page.context, { window: 80_000, used: null });
		assert.equal(page.entries.at(-1).tokens_before, 6000);
		assert.ok(page.entries.at(-1).cut > 0);
		assert.equal((await ask(path, { op: "talk", expand: "more" })).expanded.text, summary);
		ctx.model = { ...model, id: "different" };
		await read();
		assert.equal(calls, 3);
	});
});

test("automatic compaction changes the web revision without ending the turn", async () => {
	await open(async ({ path, ctx, emit }) => {
		ctx.isIdle = () => false;
		await emit("before_agent_start");
		const before = await look(path);
		await emit("session_before_compact", { reason: "overflow" });
		const during = await look(path);
		assert.deepEqual([during.state, during.compacting, during.turn], ["working", "overflow", before.turn]);
		assert.ok(during.rev > before.rev);
		await emit("session_compact_failed", { aborted: true });
		const after = await look(path);
		assert.equal(after.compacting, undefined);
		assert.ok(after.rev > during.rev);
		await emit("session_before_compact", { reason: "threshold" });
		assert.equal((await ask(path, { op: "talk" })).compacting, "threshold");
		await emit("session_compact");
		assert.equal((await look(path)).compacting, undefined);
	});
});

test("greeting and page are the samples the web reads", async () => {
	await open(async ({ path, ctx, emit }) => {
		assert.equal(statSync(join(path, "..")).mode & 0o777, 0o700);
		const first = await look(path);
		assert.equal((await look(path)).rev, first.rev, "nothing changed");
		ctx.isIdle = () => false;
		assert.deepEqual([(await look(path)).state, (await look(path)).why], ["busy", "Pi compacts or summarises"]);
		await emit("before_agent_start");
		const { sent: _sent, pane: _pane, ...working } = expected(samples.greeting.working);
		const { pane, ...now } = known(await look(path));
		// The stand-in's registry is that of an older Pi, so it cannot say how the model is logged in.
		assert.deepEqual([now, pane], [{ ...working, sent: [], auth: null, max_text: 256 * 1024 }, null]);
		assert.equal((await look(path)).turn, first.turn + 1);

		await emit("ui_prompt_start", { kind: "custom" });
		assert.equal((await look(path)).state, "working", "the user's own Hub asks nothing");
		await emit("ui_prompt_start", { kind: "confirm", title: "Run it?" });
		const asking = await look(path);
		assert.deepEqual([asking.state, asking.asks], ["asking", samples.greeting.asking.asks]);
		await emit("ui_prompt_end");

		await emit("message_update", { message: { role: "assistant", content: [{ type: "thinking", thinking: "Which file is it?" }] }, assistantMessageEvent: { type: "thinking_delta", delta: "it?" } });
		const phase = await ask(path, { op: "talk" });
		assert.deepEqual([phase.thinking, phase.thought, phase.live], [true, { text: "Which file is it?", cut: 0 }, null]);
		await emit("message_update", { message: { role: "assistant", content: [{ type: "thinking", thinking: "no".repeat(4000) }, { type: "text", text: "The tests " }] } });
		const writes = await ask(path, { op: "talk" });
		assert.deepEqual([writes.thinking, writes.thought.text.length, writes.thought.cut], [undefined, 4096, 3904], "the end of it, while it goes on");
		await emit("tool_execution_start", { toolCallId: "c2", toolName: "read", args: { path: "README.md" } });
		await emit("tool_execution_update", { toolCallId: "c2", partialResult: { content: [{ type: "text", text: `${"x".repeat(2000)}\n# OMS\n` }] } });
		const [{ tail, ...call }] = (await ask(path, { op: "talk", limit: 1 })).tools;
		assert.deepEqual([call, tail.text.slice(-7), tail.text.length, tail.cut], [samples.answer.talk.tools[0], "\n# OMS\n", 1024, 983], "the end of what it has written");
		await emit("tool_execution_update", { toolCallId: "gone", partialResult: { content: [] } });
		await emit("tool_execution_start", { toolCallId: "c2", toolName: "read", args: { path: "README.md" } });
		const { entries, more, reset, live, tools } = await ask(path, { op: "talk", limit: 7 });
		const want = samples.answer.talk;
		const plain = want.entries.map((e: Any) => (e.id === "e3" ? { ...e, cut: 0 } : e));
		assert.deepEqual({ entries, more, reset, live, tools }, { entries: plain, more: want.more, reset: want.reset, live: want.live, tools: want.tools });

		await emit("message_end", { message: { role: "assistant" } });
		await emit("agent_settled");
		ctx.isIdle = () => true;
		[ctx.model, ctx.sessionManager.getSessionName] = [undefined, () => undefined];
		assert.deepEqual(known(await look(path)), { ...expected(samples.greeting.outside), auth: null, max_text: 256 * 1024 });
		assert.deepEqual([(await ask(path, { op: "talk" })).live, (await ask(path, { op: "talk" })).tools], [null, []]);
	});
});

test("how the model is logged in is one of three words or nothing", async () => {
	await open(async ({ path, ctx }) => {
		const fails = () => assert.fail("secret-token");
		const cases: [has: unknown, oauth: unknown, want: string | null][] = [
			[() => true, () => true, "oauth"],
			[() => true, () => false, "configured"],
			[() => false, () => true, "missing"],
			[() => false, undefined, "missing"],
			[() => true, undefined, null],
			[undefined, () => true, null],
			[fails, () => true, null],
			[() => true, fails, null],
			[() => "secret-token", () => true, null],
			[() => true, () => "secret-token", null],
			[() => true, async () => true, null],
		];
		for (const [hasConfiguredAuth, isUsingOAuth, want] of cases) {
			ctx.modelRegistry = { hasConfiguredAuth, isUsingOAuth };
			const said = await look(path);
			assert.deepEqual([said.auth, said.model], [want, "vllm/qwen4"], `${hasConfiguredAuth} ${isUsingOAuth}`);
			assert.ok(!JSON.stringify(said).includes("secret-token"));
		}
		ctx.modelRegistry = { hasConfiguredAuth: () => true, isUsingOAuth: () => true };
		const { rev, auth } = await ask(path, { op: "talk" });
		assert.equal(auth, "oauth");
		ctx.modelRegistry.isUsingOAuth = () => false;
		assert.ok((await look(path)).rev > rev, "a page hears of the change");
		ctx.model = undefined;
		assert.equal((await look(path)).auth, null);
		// Native account methods are offered even before the first model is chosen.
		const login = () => assert.fail("must not start a login");
		ctx.modelRegistry = {
			getProvider(id: string) {
				if (id === "xai") throw Error("not available");
				return { auth: id === "meta" ? { apiKey: { login } } : { oauth: { login } } };
			},
			getRegisteredProviderConfig: (id: string) => id === "kimi-coding" ? {} : undefined,
			getRegisteredNativeProvider: (id: string) => id === "github-copilot" ? {} : undefined,
		};
		assert.equal((await look(path)).signins, undefined);
		assert.deepEqual((await ask(path, { op: "talk" })).signins, ["openai-codex", "google-ai-ultra", "anthropic"]);
		ctx.modelRegistry.getRegisteredNativeProvider = (id: string) => id === "anthropic" ? {} : undefined;
		assert.ok(!(await ask(path, { op: "talk" })).signins.includes("anthropic"));
	});
});

test("the pane is told only for a terminal of OMS's own server", async () => {
	const inside = (server: string) => (path: string) => {
		const dir = join(path, "../..", `tmux-${process.getuid?.() ?? 0}`);
		mkdirSync(dir, { recursive: true });
		for (const name of ["oms", "default"]) writeFileSync(join(dir, name), "");
		Object.assign(process.env, { TMUX_TMPDIR: join(dir, ".."), TMUX: `${join(dir, server)},1,0`, TMUX_PANE: "%5" });
	};
	await open(async ({ path }) => assert.equal((await look(path)).pane, samples.greeting.working.pane), undefined, inside("oms"));
	await open(async ({ path }) => assert.equal((await look(path)).pane, null), undefined, inside("default"));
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

test("only expanding one user message reads past the page preview", async () => {
	const full = "한".repeat(87_380) + "끝!";
	await open(async ({ path }) => {
		const talk = (expand?: string) => ask(path, { op: "talk", expand });
		const preview = (await talk()).entries[0];
		assert.ok(preview.cut > 0 && !preview.text.endsWith("끝!"));
		const { expanded, entries } = await talk("a");
		assert.deepEqual([expanded.id, expanded.text === full, expanded.cut, entries], ["a", true, 0, undefined]);
		assert.equal((await talk("c")).expanded.cut, 3);
		for (const id of ["b", "missing", "other"]) assert.equal((await talk(id)).error.kind, "failed");
	}, session([["other", user("old branch")], ["a", { ...user(full), parentId: null }], ["b", assistant("not mine")], ["c", user(`${full}한`)]]));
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
		assert.equal(await raw(`{"v":1,"op":"send","text":"${"x".repeat(576 * 1024)}"}\n`), undefined);
		const seventeen = Array.from({ length: 17 }, () => dial(path));
		const greeted = await Promise.all(seventeen.map((line) => line.greeting()));
		assert.equal(greeted.filter(Boolean).length, 16);
		for (const line of seventeen) line.close();
		host.session = () => undefined as unknown as string;
		assert.equal(await look(path), undefined, "a session that is being left does not greet");
	});
});

const id = (n: number) => n.toString(16).padStart(32, "0");

/** Pi's part in a message that it takes: the handlers, the entry, the request. Returns the entry's message. */
const taken = async (emit: (event: string, data?: object) => Promise<Any>, ctx: Any, text: string, entry: string, stores = true) => {
	const message = { role: "user", content: [{ type: "text", text }], timestamp: 1 };
	const kept = (await emit("message_end", { message }))?.message ?? message;
	if (stores) ctx.sessionManager.add(entry, said(kept));
	return kept;
};

test("a message is given to Pi once and its state follows what Pi does with it", async () => {
	await open(async ({ path, ctx, given, emit }) => {
		const { again: _again, send } = samples.request;
		const { session: _s, ...first } = { ...send, id: id(1) };
		const state = async (n: number) => (await look(path)).sent.find((m: Any) => m.id === id(n));
		assert.deepEqual(await ask(path, first), samples.answer.send);
		assert.deepEqual(await ask(path, first), samples.answer.send, "the same id again");
		assert.deepEqual(given, [["run the tests", { deliverAs: "steer" }]]);
		assert.deepEqual(await ask(path, { ...first, id: id(2) }), { v: 1, state: "refused", why: "the same words wait already" });
		await emit("input", { source: "interactive", text: "run the tests" });
		await emit("input", { source: "extension", text: "run the tests" });
		await emit("before_agent_start");
		ctx.isIdle = () => false;
		assert.deepEqual(await state(1), { id: id(1), state: "handed", why: null, queued: false, entry: null });
		const { rev } = await look(path);
		const kept = await taken(emit, ctx, "run the tests", "e8");
		assert.equal(kept.omsId, id(1));
		// A request gets copies of what is kept.
		const messages = [structuredClone(kept), { role: "assistant", content: [] }];
		const [same] = messages;
		assert.equal(await emit("context", { messages }), undefined);
		assert.ok(messages[0] === same && !("omsId" in same) && kept.omsId === id(1));
		assert.deepEqual(await state(1), { ...samples.greeting.working.sent[0], id: id(1), entry: "e8" });
		assert.ok((await look(path)).rev > rev);
		await emit("message_start", { message: { role: "assistant", content: [] } });
		assert.equal((await state(1)).state, "begun");
		assert.equal((await ask(path, first)).state, "begun");
		assert.deepEqual(await ask(path, { ...first, text: "other words" }), { v: 1, state: "refused", why: "other words were sent with this id" });
		assert.equal((await ask(path, { op: "talk" })).entries.at(-1).web, id(1));
		// Known from the conversation too, as after a restart; and stopped by its number only.
		assert.equal((await ask(path, { ...samples.request.again })).state, "delivered");
		let aborts = 0;
		ctx.abort = () => aborts++;
		const { turn, boot } = await look(path);
		for (const other of [{ turn: turn - 1, boot }, { turn, boot: "00000000" }, { turn }]) {
			assert.deepEqual([await ask(path, { op: "stop", ...other }), aborts], [{ v: 1, result: "ended" }, 0]);
		}
		assert.deepEqual([await ask(path, { op: "stop", turn, boot }), aborts], [samples.answer.stop, 1]);
		assert.equal(given.length, 1);

		// Queued, then the words come from the terminal: the id is that of the message, once.
		await ask(path, { ...first, id: id(3), text: "later", when: "after" });
		assert.deepEqual(given[1], ["later", { deliverAs: "followUp" }]);
		await emit("input", { source: "extension", text: "later", streamingBehavior: "followUp" });
		assert.equal((await state(3)).queued, true);
		ctx.ui.getEditorText = () => "later\n\nand a draft";
		await emit("agent_settled");
		assert.equal((await state(3)).state, "returned");
		assert.equal((await ask(path, { ...first, id: id(3), text: "later" })).state, "returned");
		assert.equal((await taken(emit, ctx, "later", "e9")).omsId, id(3));
		assert.equal((await taken(emit, ctx, "later", "e10")).omsId, undefined);
		assert.deepEqual([(await state(3)).state, (await state(3)).entry], ["delivered", "e9"]);

		// Pi announced it and could not write it.
		ctx.isIdle = () => true;
		await ask(path, { ...first, id: id(4), text: "no room" });
		await emit("input", { source: "extension", text: "no room" });
		await taken(emit, ctx, "no room", "", false);
		assert.equal((await state(4)).state, "handed");
		await emit("agent_settled");
		assert.deepEqual([(await state(4)).state, (await state(4)).why], ["lost", "Pi could not store it"]);
	});
});

test("time decides about a message only when nothing else can", async (t) => {
	await open(async ({ path, ctx, emit }) => {
		let ahead = 0;
		const now = performance.now.bind(performance);
		t.mock.method(performance, "now", () => now() + ahead);
		const send = (n: number, more = {}) => ask(path, { op: "send", id: id(n), text: `word ${n}`, when: "now", ...more });
		const states = async () => Object.fromEntries((await look(path)).sent.map((m: Any) => [Number.parseInt(m.id, 16), m.state]));
		for (const n of [11, 12, 13]) await send(n);
		await send(14, { text: " word\t14\n" });
		await emit("input", { source: "extension", text: "word 11", streamingBehavior: "steer" });
		await emit("input", { source: "extension", text: " word\t14\n", streamingBehavior: "steer" });
		await emit("input", { source: "extension", text: "word 12" });
		ctx.hasPendingMessages = () => true;
		await states();
		ahead = 9000;
		assert.deepEqual(await states(), { 11: "handed", 12: "handed", 13: "handed", 14: "handed" });
		ctx.hasPendingMessages = () => false;
		assert.equal((await states())[11], "handed", "one look can fall between two steps of Pi");
		ahead = 10_500;
		ctx.ui.getEditorText = () => "word    14";
		assert.deepEqual(await states(), { 11: "unknown", 12: "unknown", 13: "handed", 14: "returned" }, "only what is in the input line was returned");
		assert.deepEqual(notes(ctx.sessionManager), [{ id: id(11), entry: null }, { id: id(12), entry: null }]);
		ctx.isIdle = () => false;
		await emit("before_agent_start");
		ahead = 59_000;
		assert.equal((await states())[13], "handed");
		ahead = 61_000;
		assert.equal((await states())[13], "unknown", "nor does it keep its place while Pi works for long");
		assert.deepEqual(notes(ctx.sessionManager).slice(2), [{ id: id(13), entry: null }]);
		ctx.isIdle = () => true;
		// It came after all.
		await emit("input", { source: "extension", text: "word 13" });
		await taken(emit, ctx, "word 13", "late");
		assert.equal((await states())[13], "delivered");

		// Another process may have written it after this one read the file, unless this one is younger.
		const first = (age: unknown, boot = "00000000") => ({ first: { boot, age } });
		assert.deepEqual(await send(21, first(5)), { v: 1, state: "unknown", why: "another Pi process may have it" });
		assert.equal((await send(21, first("x"))).state, "unknown");
		assert.equal((await send(21, first(100_000))).state, "handed");
		assert.equal((await send(22, first(5, (await look(path)).boot))).state, "handed");
		// The file knows more than this process: the other one can write while this one lives.
		const file = join(path, "../talk.jsonl");
		ctx.sessionManager.getSessionFile = () => file;
		assert.equal((await send(24, first(100_000))).state, "handed", "no file yet");
		const wrote = `"omsId":"${id(25)}"`;
		for (const before of [0, 2 ** 20 - 20, 2 ** 20, 3 * 2 ** 20 - 1]) {
			writeFileSync(file, `${"x".repeat(before)}${wrote}}\n`);
			assert.deepEqual(await send(25, first(100_000)), { v: 1, state: "delivered", why: "another Pi process has written it" }, `${before}`);
		}
		assert.equal((await send(26, first(5))).state, "unknown");
		ctx.sessionManager.getSessionFile = () => join(path, "..");
		assert.deepEqual(await send(27, first(100_000)), { v: 1, state: "unknown", why: "another Pi process may have it" }, "it cannot be read");
		assert.equal((await send(28)).state, "handed", "a first try reads nothing");
		// The clock of the process stood still while the computer slept.
		t.mock.method(performance, "now", () => 1);
		t.mock.method(Date, "now", () => performance.timeOrigin + 60_000);
		assert.equal((await send(23, first(30))).state, "unknown");
	});
});

test("what Pi cannot take is refused with the reason, and a session that was left gets nothing", async () => {
	await open(async ({ path, ctx, host, given, emit }) => {
		const send = (n: number, more = {}) => ask(path, { op: "send", id: id(n), text: `say ${n}`, when: "now", ...more });
		const full = "가".repeat(87_381) + "!";
		for (const bad of [{ id: "x" }, { text: "" }, { text: full + "!" }, { when: "soon" }, { text: 5 }]) {
			assert.equal((await send(31, bad)).error.kind, "failed");
		}
		assert.equal((await send(30, { text: full })).state, "handed", "256 KiB");
		assert.equal((await send(30, { text: full })).state, "handed", "same id");
		assert.ok(given.length === 1 && given[0]?.[0] === full, "the complete message was sent only once");
		const refused = async (set: () => void, back: () => void, why: RegExp) => {
			set();
			const answer = await send(31);
			back();
			assert.equal(answer.state, "refused");
			assert.match(answer.why, why);
		};
		await refused(() => (host.busy = () => true), () => (host.busy = () => false), /^a handoff is under way$/);
		await refused(() => (ctx.isIdle = () => false), () => (ctx.isIdle = () => true), /^Pi compacts or summarises$/);
		await refused(() => (ctx.signal = AbortSignal.abort()), () => (ctx.signal = undefined), /^Pi is stopping its turn$/);
		await refused(() => (ctx.model = undefined), () => (ctx.model = model), new RegExp(`^${samples.answer.refused.why}$`));
		await refused(() => (ctx.modelRegistry.hasConfiguredAuth = () => false), () => (ctx.modelRegistry.hasConfiguredAuth = () => true), /^vllm has no login; use \/login in Pi's own terminal on its host, not here$/);
		await refused(() => (host.barred = async () => "OMS did not send this"), () => (host.barred = async () => undefined), /^OMS did not send this$/);
		assert.equal(given.length, 1);
		for (let n = 32; n < 39; n++) assert.equal((await send(n)).state, "handed");
		assert.deepEqual(await send(31), { v: 1, state: "refused", why: "8 messages wait already" });

		// Whoever asked leaves while OMS looks whether the model may be used.
		const looked = Promise.withResolvers<undefined>();
		host.barred = () => looked.promise;
		const line = dial(path);
		const { session: here } = await line.greeting();
		line.write({ op: "send", session: here, id: id(40), text: "too late", when: "now" });
		await new Promise((r) => setTimeout(r, 50));
		line.close();
		await new Promise((r) => setTimeout(r, 50));
		looked.resolve(undefined);
		await new Promise((r) => setTimeout(r, 50));
		assert.ok(!given.some(([text]) => text === "too late"));

		// The input handlers of another extension are slow, and Pi leaves the session meanwhile.
		host.session = () => undefined as unknown as string;
		const late = emit("input", { source: "extension", text: "say 32" });
		await emit("session_shutdown", { reason: "new" });
		assert.deepEqual(await late, { action: "handled" });
		host.session = () => "next";
		await emit("session_start", { reason: "new" });
		assert.deepEqual((await ask(path, { op: "send", session: SESSION, id: id(32), text: "say 32", when: "now" })), samples.answer.elsewhere);
	});
});

test("a run that goes on in a session Pi has left still sends no id, and no handler fails", async () => {
	await open(async ({ ctx, emit }) => {
		await emit("session_shutdown", { reason: "new" });
		ctx.isIdle = () => assert.fail("This extension ctx is stale");
		const messages = [{ role: "user", content: "hello", omsId: id(1) }];
		await emit("message_start", { message: { role: "assistant", content: [] } });
		await emit("context", { messages });
		await emit("agent_settled");
		assert.deepEqual(messages, [{ role: "user", content: "hello" }]);
	});
});

test("a message is lost only if it cannot be in the conversation", async () => {
	/** What becomes of `mine` when Pi leaves the session. */
	const left = async (work: (r: { ctx: Any; emit: Any }) => Promise<void>) => {
		let was: Any;
		await open(async ({ path, ctx, host, emit }) => {
			await ask(path, { op: "send", id: id(1), text: "mine", when: "after" });
			await work({ ctx, emit });
			ctx.hasPendingMessages = () => true;
			await emit("session_shutdown", { reason: "new" });
			host.session = () => "next";
			await emit("session_start", { reason: "new" });
			({ was } = await ask(path, { op: "send", session: SESSION, id: id(1), text: "mine", when: "after" }));
		});
		return was.state;
	};
	const input = (text: string, source = "extension") => ({ source, text, streamingBehavior: "followUp" });
	assert.equal(await left(async ({ emit }) => emit("input", input("mine"))), "lost");
	assert.equal(await left(async () => {}), "unknown", "an extension before OMS took or changed it");
	assert.equal(await left(async ({ ctx, emit }) => {
		await emit("input", input("typed", "interactive"));
		await emit("input", input("mine"));
		await taken(emit, ctx, "typed", "e8");
	}), "lost", "what the user typed is not mine");
	assert.equal(await left(async ({ ctx, emit }) => {
		await emit("input", input("mine"));
		await taken(emit, ctx, "mine, but changed", "e8");
	}), "unknown", "one after OMS changed it");
});

test("pictures go with their words to a model that sees them, and those of an entry can be read", async () => {
	await open(async ({ path, ctx, given, settings, emit }) => {
		const dir = join(stateRoot(), "web", "pictures");
		mkdirSync(dir, { recursive: true });
		const name = `${id(1)}.png`;
		writeFileSync(join(dir, name), "a picture");
		const send = (n: number, pictures: unknown) => ask(path, { op: "send", id: id(n), text: `look ${n}`, when: "now", pictures });
		assert.equal((await send(1, [name])).state, "handed");
		const image = { type: "image", data: Buffer.from("a picture").toString("base64"), mimeType: "image/png" };
		assert.deepEqual(given[0][0], [{ type: "text", text: "look 1" }, image]);
		assert.equal((await send(1, [name])).state, "handed", "the same once more");
		assert.equal(given.length, 1);
		assert.deepEqual([(await send(1, [])).state, given.length], ["refused", 1], "another message has another id");
		for (const bad of [["../x.png"], [5], "x", Array(7).fill(name)]) assert.equal((await send(2, bad)).error.kind, "failed");
		assert.match((await send(2, [`${id(9)}.png`])).why, /^a picture could not be read/);
		ctx.model = { ...model, input: ["text"] };
		assert.equal((await look(path)).pictures, false);
		assert.deepEqual(await send(3, [name]), { v: 1, state: "refused", why: "qwen4 sees no pictures" });
		ctx.model = model;
		settings.images = { blockImages: true };
		assert.equal((await look(path)).pictures, false, "Pi would send the words alone");
		assert.equal((await send(3, [name])).state, "refused");
		delete settings.images;
		assert.equal(given.length, 1);
		// Pi says in the words that it made the picture smaller.
		await emit("input", { source: "extension", text: "look 1" });
		const stored = await emit("message_end", { message: { role: "user", content: [{ type: "text", text: "look 1\n\n[Image: original 3000x3000, displayed at 2000x2000.]" }, image] } });
		assert.equal(stored.message.omsId, id(1));

		ctx.sessionManager.add("p1", said({ role: "user", content: [{ type: "text", text: "see" }, image] }));
		assert.equal((await ask(path, { op: "talk", limit: 1 })).entries[0].images, 1);
		for (const wrong of [{ entry: "p1", n: 1 }, { entry: "none", n: 0 }, { entry: "e4", n: 0 }, { entry: 5, n: 0 }, { entry: "p1", n: "length" }])
			assert.equal((await ask(path, { op: "picture", ...wrong })).error.kind, "failed");
		const line = dial(path);
		const { session: here } = await line.greeting();
		line.write({ op: "picture", session: here, entry: "p1", n: 0 });
		assert.equal(await line.rest(), '{"v":1,"size":9}\na picture');
	});
});

/** What the extension noted in the conversation, and what a new process makes of a message that was sent before. */
const notes = (entries: Any) => entries.getEntries().filter((e: Any) => e.customType === "oms-web").map((e: Any) => e.data);
const later = async (entries: Any, n: number, file?: string) => {
	let got: Any[] = [];
	await open(async ({ path, ctx, given }) => {
		ctx.sessionManager.getSessionFile = () => file;
		const { state } = await ask(path, { op: "send", id: id(n), text: `do ${n}`, when: "now", first: { boot: "00000000", age: 600 } });
		got = [state, given.length];
	}, entries);
	return got;
};

test("a message whose id another extension dropped is in the conversation all the same", async () => {
	const entries = sample();
	await open(async ({ path, ctx, emit }) => {
		const state = async (n: number) => (await look(path)).sent.find((m: Any) => m.id === id(n));
		const give = async (n: number) => {
			await ask(path, { op: "send", id: id(n), text: `do ${n}`, when: "now" });
			await emit("input", { source: "extension", text: `do ${n}` });
			await emit("message_end", { message: { role: "user", content: `do ${n}`, timestamp: 1 } });
		};
		await give(1);
		ctx.sessionManager.add("n1", { type: "custom", customType: "of another extension" });
		ctx.sessionManager.add("n2", said({ role: "user", content: "do 1" }));
		assert.deepEqual([(await state(1)).state, (await state(1)).entry], ["delivered", "n2"]);
		assert.deepEqual(notes(entries), [{ id: id(1), entry: "n2" }]);
		// Not stored, and the next message is another one.
		await give(2);
		ctx.sessionManager.add("n3", said({ role: "assistant", content: [] }));
		ctx.sessionManager.add("n4", said({ role: "user", content: "typed" }));
		await emit("agent_settled");
		assert.equal((await state(2)).state, "lost");
		await give(3);
		entries.add("n5", said({ role: "user", content: "do 3", omsId: undefined }));
		assert.equal((await state(3)).entry, "n5");
	}, entries);
	assert.deepEqual(notes(entries).slice(1), [{ id: id(3), entry: "n5" }]);
	assert.deepEqual([await later(entries, 1), await later(entries, 3)], [["delivered", 0], ["delivered", 0]], "after a restart too");
	// The first entry of all, and then the same words from the terminal.
	await open(async ({ path, ctx, emit }) => {
		await ask(path, { op: "send", id: id(1), text: "hello", when: "now" });
		await emit("input", { source: "extension", text: "hello" });
		assert.equal((await taken(emit, ctx, "hello", "e1")).omsId, id(1));
		assert.equal((await taken(emit, ctx, "hello", "e2")).omsId, undefined);
		await look(path);
		assert.deepEqual(notes(ctx.sessionManager), [], "nobody had a hand in it");
	}, session([]));
});

test("a message that another extension changed is not given to Pi again by a new process", async () => {
	const input = (n: number, more = {}) => ({ source: "extension", text: `do ${n}`, ...more });
	for (const order of ["after", "before"]) {
		const entries = sample();
		await open(async ({ path, ctx, emit }) => {
			const states = async () => (await look(path)).sent.map((m: Any) => m.state);
			for (const n of [1, 2]) await ask(path, { op: "send", id: id(n), text: `do ${n}`, when: "now" });
			await emit("input", input(1, order === "before" ? { text: "do 1, in short" } : {}));
			if (order === "before") assert.deepEqual(await states(), ["unknown", "unknown"], "it could be either");
			await taken(emit, ctx, "do 1, in short", "n1");
			await emit("input", input(2, { streamingBehavior: "followUp" }));
			// Before the model is asked, also when another one waits.
			ctx.hasPendingMessages = () => true;
			await emit("context", { messages: [] });
			assert.deepEqual(await states(), ["unknown", "handed"]);
			assert.deepEqual(notes(entries)[0], { id: id(1), entry: null });
			ctx.hasPendingMessages = () => false;
			await taken(emit, ctx, "do 2", "n2");
			assert.deepEqual(await states(), ["unknown", "delivered"]);
		}, entries);
		assert.deepEqual([await later(entries, 1), await later(entries, 2)], [["unknown", 0], ["delivered", 0]], order);
	}

	// What waited beside it and went back into the input line is known as before.
	const entries = sample();
	await open(async ({ path, ctx, emit }) => {
		for (const n of [1, 2]) {
			await ask(path, { op: "send", id: id(n), text: `do ${n}`, when: "after" });
			await emit("input", input(n, { streamingBehavior: "followUp" }));
		}
		await taken(emit, ctx, "do 1, in short", "n1");
		assert.deepEqual([(await look(path)).sent.map((m: Any) => m.state), notes(entries)], [["handed", "handed"], []], "it may be on its way");
		ctx.ui.getEditorText = () => "do 2";
		await emit("agent_settled");
		assert.deepEqual((await look(path)).sent.map((m: Any) => m.state), ["unknown", "returned"]);
	}, entries);
	assert.deepEqual(notes(entries), [{ id: id(1), entry: null }]);

	// Another Pi noted it after this one had read the file. The note may lie across two pieces of it.
	const file = join(mkdtempSync(join(tmpdir(), "oms-chat-")), "talk.jsonl");
	const line = `{"type":"custom","customType":"oms-web","data":{"id":"${id(1)}","entry":null},"id":"n2"}\n`;
	try {
		for (const before of [0, 1024 * 1024 - 80, 1024 * 1024 - 20]) {
			writeFileSync(file, `${" ".repeat(before)}${line}`);
			assert.deepEqual(await later(sample(), 1, file), ["unknown", 0], `${before} bytes before it`);
		}
		assert.deepEqual(await later(sample(), 2, file), ["handed", 1], "it tells of no other");
	} finally {
		rmSync(join(file, ".."), { recursive: true });
	}
});

test("a run in a session that Pi has left is held back only for a message from the web", async () => {
	await open(async ({ path, host, emit }) => {
		await ask(path, { op: "send", id: id(1), text: "from the web", when: "now" });
		await emit("input", { source: "extension", text: "from the web" });
		host.session = () => undefined as unknown as string;
		await emit("session_shutdown", { reason: "new" });
		const begins = (prompt: string) => Promise.race([
			emit("before_agent_start", { messageType: "user", prompt }).then(() => true),
			new Promise((r) => setTimeout(r, 50, false)),
		]);
		assert.equal(await begins("from the web"), false);
		// The terminal waits for this one, and would read no other.
		assert.equal(await begins("typed"), true);
	});
});

test("an instruction goes to the core that runs, with its id as the key", async () => {
	await open(async ({ path, core }) => {
		const { session: _s, ...tell } = samples.request.tell;
		assert.deepEqual(await ask(path, tell), { v: 1, result: "rejected", why: "no agent of this session works now" });
		const calls: Any[] = [];
		core.started = true;
		core.call = async (...call: Any[]) => {
			calls.push(call);
			return { delivery: "acknowledged", why: null, run: {}, duplicate: false };
		};
		assert.deepEqual(await ask(path, tell), samples.answer.tell);
		assert.deepEqual(calls, [["agent.steer", { id: tell.run, text: tell.text, key: tell.id, session: SESSION }]]);
		for (const bad of [{ id: "x" }, { text: "" }, { text: "가".repeat(6000) }, { run: 1 }]) assert.equal((await ask(path, { ...tell, ...bad })).error.kind, "failed");
		assert.equal(calls.length, 1);
		core.call = async () => {
			throw new Error("run r1 is not known");
		};
		assert.deepEqual(await ask(path, tell), { v: 1, error: { kind: "failed", message: "run r1 is not known" } });
	});
});

test("a socket left by a crash is replaced, one in use is not", async () => {
	const crashed = (path: string) => {
		mkdirSync(join(path, ".."), { recursive: true });
		const bind = "require('net').createServer().listen(process.argv[1], () => process.kill(process.pid, 'SIGKILL'))";
		assert.throws(() => execFileSync(process.execPath, ["-e", bind, path], { stdio: "ignore" }));
		assert.ok(existsSync(path));
	};
	await open(async ({ path }) => {
		// It is asked first whether somebody is there.
		for (let i = 0; i < 100 && !(await look(path)); i++) await new Promise((r) => setTimeout(r, 10));
		assert.equal((await look(path)).pid, process.pid);
	}, undefined, crashed);

	let theirs: ReturnType<typeof createServer> | undefined;
	await open(async ({ path }) => {
		await new Promise((r) => setTimeout(r, 100));
		assert.equal((await look(path)).theirs, true);
		await new Promise((done) => theirs?.close(done));
	}, undefined, (path) => {
		mkdirSync(join(path, ".."), { recursive: true });
		theirs = createServer((socket) => socket.on("error", () => {}).end('{"theirs":true}\n')).listen(path);
	});
});
