// The extension inside the real Pi, pinned in package.json. Set PI_TEST_BIN to
// try another version. The model is a local server, so nothing is charged.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { test } from "node:test";
import { rig, until } from "./rig.ts";

const pi = process.env.PI_TEST_BIN ?? join(import.meta.dirname, "../node_modules/.bin/pi");
const entry = join(import.meta.dirname, "../src/oms.ts");

function start(cwd: string, ...args: string[]) {
	const all = ["--mode", "rpc", "--no-session", "--offline", "--no-extensions", "-e", entry, ...args];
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

	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "have it reviewed" });
		await session.until(/slow answer/);
		await until("the model to see the background result", () => JSON.stringify(requests.at(-1)).includes("slow answer"));
		const tools = requests[0].tools.map((t: { function: { name: string } }) => t.function.name);
		const ours = ["oms_delegate", "oms_agents", "oms_result", "oms_cancel", "oms_changes"];
		assert.deepEqual(tools.filter((name: string) => name.startsWith("oms_")), ours);
		const answers = requests[1].messages.filter((m: { role: string }) => m.role === "tool");
		assert.match(JSON.stringify(answers), /The change is fine[^]*Started: r\w+/);
		assert.equal(r.calls().length, 2);
	} finally {
		await session.stop();
		server.close();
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
		await session.until(/OMS did not send this: paid\/paid: verified metered, API key/);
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
