// The extension inside the real Pi, pinned in package.json. Set PI_TEST_BIN to
// try another version. The model is a local server, so nothing is charged.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { test } from "node:test";
import { rig, until } from "./rig.ts";

const pi = process.env.PI_TEST_BIN ?? join(import.meta.dirname, "../node_modules/.bin/pi");
const entry = join(import.meta.dirname, "../src/oms.ts");

function start(cwd: string, ...args: string[]) {
	const keep = args.includes("--session-dir") ? [] : ["--no-session"];
	const all = ["--mode", "rpc", ...keep, "--offline", "--no-extensions", "-e", entry, ...args];
	const child = spawn(process.execPath, [pi, ...all], { cwd });
	const closed = new Promise((r) => child.once("close", r));
	const seen = { out: "", err: "" };
	child.stdout.on("data", (chunk) => {
		seen.out += chunk;
	});
	child.stderr.on("data", (chunk) => {
		seen.err += chunk;
	});
	return {
		seen,
		send: (message: object) => child.stdin.write(`${JSON.stringify(message)}\n`),
		until: (what: RegExp) =>
			until(`${what}`, () => what.test(seen.out)).catch((error) => {
				throw new Error(`${error.message}\n${seen.err}\n${seen.out.slice(-3000)}`);
			}),
		async stop() {
			child.kill();
			await closed;
		},
	};
}

test("the real Pi loads the extension, runs its command and needs no core to start", async () => {
	const r = rig({ bin: "/no/such/oms-v2" });
	const session = start(r.repo);
	try {
		session.send({ id: "1", type: "get_commands" });
		await session.until(/"name":"oms"/);
		assert.doesNotMatch(session.seen.err, /Failed to load extension/i);
		session.send({ id: "2", type: "prompt", message: "/oms agents" });
		await session.until(/OMS core not found/);
		session.send({ id: "3", type: "get_state" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		assert.equal(existsSync(join(r.home, ".local/state/oms-v2")), false);
	} finally {
		await session.stop();
		await r.close();
	}
});

test("Pi's own agent loop delegates, reads the report and is woken by a background result", async () => {
	const r = rig();
	// biome-ignore lint: request bodies are only inspected here.
	const requests: any[] = [];
	const delegate = (index: number, args: object) => ({
		index,
		id: `call-${index}`,
		type: "function",
		function: { name: "oms_delegate", arguments: JSON.stringify(args) },
	});
	const server = createServer(async (request, response) => {
		let body = "";
		for await (const chunk of request) body += chunk;
		requests.push(JSON.parse(body));
		const delta =
			requests.length === 1
				? {
						tool_calls: [
							delegate(0, { action: "review", task: "check it" }),
							delegate(1, { action: "ask", task: "FAKE=slow", background: true }),
							delegate(2, { action: "ask", task: "pay", provider: "codex-api", paid: "codex-api" }),
						],
					}
				: { content: `turn ${requests.length}` };
		const row = { id: "c", object: "chat.completion.chunk", created: 1, model: "local" };
		const reason = requests.length === 1 ? "tool_calls" : "stop";
		response.writeHead(200, { "content-type": "text/event-stream" });
		for (const choice of [{ delta: { role: "assistant", ...delta } }, { delta: {}, finish_reason: reason }]) {
			response.write(`data: ${JSON.stringify({ ...row, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		response.end("data: [DONE]\n\n");
	});
	await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
	const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`;
	mkdirSync(join(r.home, ".pi/agent"), { recursive: true });
	const local = { baseUrl, api: "openai-completions", apiKey: "none", models: [{ id: "local" }] };
	writeFileSync(join(r.home, ".pi/agent/models.json"), JSON.stringify({ providers: { local } }));

	mkdirSync(join(r.home, ".config/oms-v2"), { recursive: true });
	const paid = '[accounts.codex-api]\nprovider = "codex"\nkey_env = "HOME_KEY"\nmetered = true\n';
	writeFileSync(join(r.home, ".config/oms-v2/config.toml"), paid);
	process.env.HOME_KEY = "x";

	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "have it reviewed" });
		await session.until(/"method":"select"[^\n]*\n/);
		const dialog = session.seen.out.split("\n").find((l) => l.includes('"method":"select"')) as string;
		assert.match(dialog, /Pay for an agent on codex-api\?/);
		session.send({ type: "extension_ui_response", id: JSON.parse(dialog).id, cancelled: true });
		await session.until(/slow answer/);
		await until("the model to see the background result", () => JSON.stringify(requests.at(-1)).includes("slow answer"));
		const tools = requests[0].tools.map((t: { function: { name: string } }) => t.function.name);
		const ours = ["oms_delegate", "oms_status", "oms_result", "oms_cancel", "oms_handoff", "oms_changes"];
		assert.deepEqual(tools.filter((name: string) => name.startsWith("oms_")), ours);
		const answers = requests[1].messages.filter((m: { role: string }) => m.role === "tool");
		assert.match(JSON.stringify(answers), /The change is fine[^]*Started: r\w+[^]*user declined to pay for codex-api/);
		assert.equal(r.calls().length, 2);
	} finally {
		delete process.env.HOME_KEY;
		await session.stop();
		server.close();
		await r.close();
	}
});

test("a handoff opens a new session on the chosen model and its agents follow", async () => {
	const r = rig();
	// biome-ignore lint: request bodies are only inspected here.
	const requests: any[] = [];
	/** What the model calls when the last message says so. */
	const calls: Record<string, [string, object]> = {
		"OLD-TALK start": ["oms_delegate", { action: "ask", task: "look FAKE=gate", background: true }],
		"to the paid one": ["oms_handoff", { goal: "g", next: "n", model: "paid" }],
		"to any": ["oms_handoff", { goal: "g", next: "n", model: "local" }],
		"to the second": ["oms_handoff", { goal: "GOAL-1", constraints: "no new files", next: "NEXT-1", model: "two" }],
		"once more": ["oms_handoff", { goal: "GOAL-2", next: "NEXT-2" }],
		"what fills it": ["oms_status", { about: "context" }],
		"only the model": ["oms_handoff", { goal: "g", next: "n", model: "local/one", fresh: false }],
		"hold this": ["oms_handoff", { goal: "GOAL-3", next: "NEXT-3" }],
	};
	let gate: (() => void) | undefined;
	const held = new Promise<void>((open) => (gate = open));
	const words = (m: { content: unknown }) => (typeof m.content === "string" ? m.content : JSON.stringify(m.content));
	const answer = async (request: IncomingMessage, response: ServerResponse) => {
		let body = "";
		for await (const chunk of request) body += chunk;
		const sent = JSON.parse(body);
		requests.push(sent);
		const last = sent.messages.at(-1);
		if (words(last).includes("hold this")) await held;
		const [, call] = (last.role === "user" && Object.entries(calls).find(([said]) => words(last).includes(said))) || [];
		const fn = call && { name: call[0], arguments: JSON.stringify(call[1]) };
		const delta = fn ? { tool_calls: [{ index: 0, id: `c${requests.length}`, type: "function", function: fn }] } : { content: "fine" };
		const row = { id: "c", object: "chat.completion.chunk", created: 1, model: sent.model };
		response.writeHead(200, { "content-type": "text/event-stream" });
		for (const choice of [{ delta: { role: "assistant", ...delta } }, { delta: {}, finish_reason: fn ? "tool_calls" : "stop" }]) {
			response.write(`data: ${JSON.stringify({ ...row, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		response.end("data: [DONE]\n\n");
	};
	const servers = ["127.0.0.1", "127.0.0.2"].map((host) => ({ host, server: createServer(answer) }));
	const [local, paid] = await Promise.all(
		servers.map(async ({ host, server }, i) => {
			await new Promise<void>((done) => server.listen(0, host, done));
			const baseUrl = `http://${host}:${(server.address() as AddressInfo).port}/v1`;
			return { baseUrl, api: "openai-completions", apiKey: "none", models: (i ? ["paid"] : ["one", "two"]).map((id) => ({ id })) };
		}),
	);
	mkdirSync(join(r.home, ".pi/agent"), { recursive: true });
	writeFileSync(join(r.home, ".pi/agent/models.json"), JSON.stringify({ providers: { local, paid } }));
	writeFileSync(join(r.repo, "a.txt"), "edited\n");

	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/one");
	const settled = () => session.seen.out.split('"type":"agent_settled"').length - 1;
	/** A handoff settles twice: the old session, then the new one after the brief. */
	const say = async (message: string, sessions = 1) => {
		const [before, ends] = [requests.length, settled() + sessions];
		session.send({ type: "prompt", message });
		await until(`the end of ${message}`, () => settled() >= ends);
		return requests.slice(before);
	};
	const users = (sent: { messages: { role: string; content: unknown }[] }) => sent.messages.filter((m) => m.role === "user").map(words);
	try {
		await say("OLD-TALK start");
		const run = /Started: (r\w+)/.exec(session.seen.out)?.[1] as string;
		for (const [said, refusal] of [
			["to the paid one", /paid\/paid: verified metered, API key[^]*nothing was changed/],
			["to any", /fits 2 models; nothing was changed\. Allowed here: local\/one, local\/two/],
		] as const) {
			const [, after] = await say(said);
			assert.match(words(after.messages.at(-1)), refusal);
		}

		const [asked, first, ...rest] = await say("to the second", 2);
		assert.deepEqual([asked.model, first.model, rest.length], ["one", "two", 0], "no request in between");
		const [brief, ...others] = users(first);
		assert.equal(others.length, 0);
		assert.match(brief ?? "", /GOAL-1[^]*Constraints: no new files[^]*NEXT-1/);
		assert.match(brief ?? "", new RegExp(`Files not committed: a\\.txt[^]*- ${run} ask [^]*Earlier session[^]*sessions/`));
		assert.doesNotMatch(JSON.stringify(first.messages), /OLD-TALK/);
		const old = /Earlier session[^/]*(\/[^"\\]+\.jsonl)/.exec(brief ?? "")?.[1] as string;
		assert.match(readFileSync(old, "utf8"), /OLD-TALK/);

		// Nobody asks for it: the agent of the first session reports here.
		const ends = settled() + 1;
		writeFileSync(join(r.home, "open"), "");
		await until("the turn the result starts", () => settled() >= ends);
		assert.match(JSON.stringify(requests.at(-1).messages), /Text of another agent/);
		assert.equal(requests.at(-1).model, "two");

		// The model in use goes along, not the one Pi was started with.
		const [, second] = await say("once more", 2);
		assert.equal(second.model, "two");
		assert.match(users(second).join(), /GOAL-2/);
		const [, filled] = await say("what fills it");
		assert.match(words(filled.messages.at(-1)), /^local\/two: context [^]*system prompt: [1-9][^]*schemas of \d+ tools: [1-9][^]*user: Go on with this work/);
		const [, kept] = await say("only the model");
		assert.equal(kept.model, "one");
		assert.match(users(kept).join(), /GOAL-2[^]*only the model/);
		assert.equal(requests.some((sent) => sent.model === "paid"), false);

		// The user speaks after the model asked for a handoff: their words win and nothing moves.
		const [before, over] = [requests.length, settled() + 1];
		session.send({ type: "prompt", message: "hold this" });
		await until("the request is held", () => requests.length > before);
		session.send({ type: "steer", message: "wait, stay here" });
		await new Promise((next) => setTimeout(next, 200));
		gate?.();
		await until("the end of the turn", () => settled() >= over);
		await new Promise((next) => setTimeout(next, 300));
		const after = requests.slice(before);
		assert.equal(after.length, 2, "the steering answered here, and no brief followed");
		assert.match(users(after[1] as never).join(), /hold this[^]*wait, stay here/);
		assert.doesNotMatch(JSON.stringify(after), /Goal: GOAL-3/, "the brief was never sent");
		assert.match(session.seen.out, /not done because you went on/);
	} finally {
		await session.stop();
		for (const { server } of servers) server.close();
		await r.close();
	}
});

test("the real Pi's turns are recorded, and its agent loop undoes one", async () => {
	const r = rig();
	const call = (name: string, args: object) => ({
		tool_calls: [{ index: 0, id: `c${Math.random()}`, type: "function", function: { name, arguments: JSON.stringify(args) } }],
	});
	let seen = "";
	const steps = [
		() => call("write", { path: "made.txt", content: "one\n" }),
		() => ({ content: "first done" }),
		() => call("oms_changes", {}),
		() => call("oms_changes", { id: /(c[0-9a-f]{8}) 0m ago/.exec(seen)?.[1], undo: true }),
		() => ({ content: "second done" }),
	];
	const server = createServer(async (request, response) => {
		seen = "";
		for await (const chunk of request) seen += chunk;
		const delta = steps.shift()?.() ?? { content: "over" };
		response.writeHead(200, { "content-type": "text/event-stream" });
		const reason = "tool_calls" in delta ? "tool_calls" : "stop";
		const row = { id: "c", object: "chat.completion.chunk", created: 1, model: "local" };
		for (const choice of [{ delta: { role: "assistant", ...delta } }, { delta: {}, finish_reason: reason }]) {
			response.write(`data: ${JSON.stringify({ ...row, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		response.end("data: [DONE]\n\n");
	});
	await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
	const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`;
	mkdirSync(join(r.home, ".pi/agent"), { recursive: true });
	const local = { baseUrl, api: "openai-completions", apiKey: "none", models: [{ id: "local" }] };
	writeFileSync(join(r.home, ".pi/agent/models.json"), JSON.stringify({ providers: { local } }));
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "make a file" });
		await session.until(/"type":"agent_settled"/);
		assert.equal(existsSync(join(r.repo, "made.txt")), true);
		session.send({ id: "2", type: "prompt", message: "undo that" });
		await session.until(/second done/);
		assert.match(seen, /make a file\\": made.txt \+1 -0/);
		assert.match(seen, /Undone, recorded as c/);
		assert.equal(existsSync(join(r.repo, "made.txt")), false);
	} finally {
		await session.stop();
		server.close();
		await r.close();
	}
});

test("a model no plan covers gets no request, whatever starts it", async () => {
	const r = rig();
	const seen: string[] = [];
	const answer = async (request: IncomingMessage, response: ServerResponse) => {
		let body = "";
		for await (const chunk of request) body += chunk;
		const { model } = JSON.parse(body);
		seen.push(model);
		const call = { name: "oms_delegate", arguments: JSON.stringify({ action: "ask", task: "FAKE=slow" }) };
		const delta = model === "free" ? { tool_calls: [{ index: 0, id: "c1", type: "function", function: call }] } : { content: "paid answer" };
		const row = { id: "c", object: "chat.completion.chunk", created: 1, model };
		response.writeHead(200, { "content-type": "text/event-stream" });
		const reason = model === "free" ? "tool_calls" : "stop";
		for (const choice of [{ delta: { role: "assistant", ...delta } }, { delta: {}, finish_reason: reason }]) {
			response.write(`data: ${JSON.stringify({ ...row, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		response.end("data: [DONE]\n\n");
	};
	// Any address but the usual local ones counts as a remote endpoint.
	const servers = ["127.0.0.1", "127.0.0.2"].map((host) => ({ host, server: createServer(answer) }));
	const [free, paid] = await Promise.all(
		servers.map(async ({ host, server }, i) => {
			await new Promise<void>((done) => server.listen(0, host, done));
			const baseUrl = `http://${host}:${(server.address() as AddressInfo).port}/v1`;
			return { baseUrl, api: "openai-completions", apiKey: "none", models: [{ id: i ? "paid" : "free" }] };
		}),
	);
	mkdirSync(join(r.home, ".pi/agent"), { recursive: true });
	writeFileSync(join(r.home, ".pi/agent/models.json"), JSON.stringify({ providers: { free, paid } }));
	let session = start(r.repo, "--model", "paid/paid");
	try {
		session.send({ id: "1", type: "prompt", message: "hello" });
		await session.until(/OMS did not send this: paid\/paid: verified metered, API key.*Pick a model of free with \/model/);
		session.send({ id: "2", type: "compact" });
		await session.until(/"id":"2"/);
		assert.deepEqual(seen, []);
		// A switch while a tool runs: the follow-up request passes no prompt.
		session.send({ id: "3", type: "set_model", provider: "free", modelId: "free" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		session.send({ id: "4", type: "prompt", message: "go" });
		await until("the tool call", () => r.calls().length === 1);
		session.send({ id: "5", type: "set_model", provider: "paid", modelId: "paid" });
		await session.until(/OMS will not send to paid\/paid/);
		await session.until(/"type":"agent_settled"/);
		assert.deepEqual(seen, ["free"]);
		await session.stop();

		mkdirSync(join(r.home, ".config/oms-v2"), { recursive: true });
		writeFileSync(join(r.home, ".config/oms-v2/config.toml"), '[billing]\nallow_main_providers = ["paid"]\n');
		session = start(r.repo, "--model", "paid/paid");
		session.send({ id: "1", type: "prompt", message: "hello" });
		await session.until(/paid answer/);
		assert.deepEqual(seen, ["free", "paid"]);
	} finally {
		await session.stop();
		for (const { server } of servers) server.close();
		await r.close();
	}
});
