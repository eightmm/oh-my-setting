// The extension inside the real Pi, pinned in package.json. Set PI_TEST_BIN to
// try another version. The model is a local server, so nothing is charged.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { test } from "node:test";
import { rig, until } from "./rig.ts";

const pi = process.env.PI_TEST_BIN ?? join(import.meta.dirname, "../node_modules/.bin/pi");
const entry = join(import.meta.dirname, "../src/oms.ts");

type Call = readonly [name: string, args: object];

/** A local model that answers each turn with text or with tool calls. */
async function model(home: string, answer: (turn: number) => string | Call[]) {
	// biome-ignore lint: request bodies are only inspected here.
	const requests: any[] = [];
	const server = createServer(async (request, response) => {
		let body = "";
		for await (const chunk of request) body += chunk;
		requests.push(JSON.parse(body));
		const said = answer(requests.length);
		const calls = (said: Call[]) =>
			said.map(([name, args], index) => ({
				index,
				id: `call-${requests.length}-${index}`,
				type: "function",
				function: { name, arguments: JSON.stringify(args) },
			}));
		const delta = typeof said === "string" ? { content: said } : { tool_calls: calls(said) };
		const row = { id: "c", object: "chat.completion.chunk", created: 1, model: "local" };
		const reason = typeof said === "string" ? "stop" : "tool_calls";
		response.writeHead(200, { "content-type": "text/event-stream" });
		for (const choice of [{ delta: { role: "assistant", ...delta } }, { delta: {}, finish_reason: reason }]) {
			response.write(`data: ${JSON.stringify({ ...row, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		response.end("data: [DONE]\n\n");
	});
	await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
	const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`;
	mkdirSync(join(home, ".pi/agent"), { recursive: true });
	const local = { baseUrl, api: "openai-completions", apiKey: "none", models: [{ id: "local" }] };
	writeFileSync(join(home, ".pi/agent/models.json"), JSON.stringify({ providers: { local } }));
	return { requests, close: () => server.close() };
}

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
	const call = (args: object) => ["oms_delegate", args] as const;
	const { requests, close } = await model(r.home, (turn) =>
		turn === 1 ? [call({ action: "review", task: "check it" }), call({ action: "ask", task: "FAKE=slow", background: true })] : `turn ${turn}`,
	);
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "have it reviewed" });
		await session.until(/slow answer/);
		await until("the model to see the background result", () => JSON.stringify(requests.at(-1)).includes("slow answer"));
		const tools = requests[0].tools.map((t: { function: { name: string } }) => t.function.name);
		const ours = ["oms_delegate", "oms_agents", "oms_result", "oms_cancel"];
		assert.deepEqual(tools.filter((name: string) => name.startsWith("oms_")), ours);
		const answers = requests[1].messages.filter((m: { role: string }) => m.role === "tool");
		assert.match(JSON.stringify(answers), /The change is fine[^]*Started: r\w+/);
		assert.equal(r.calls().length, 2);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a background command goes through the same gate as any bash call and reports by itself", async () => {
	const r = rig();
	const bash = (command: string, more: object = {}) => ["bash", { command, ...more }] as const;
	const loud = "for i in $(seq 400); do echo \"test case_$i ... ok\"; done; echo 'test last ... FAILED'; exit 1";
	const { requests, close } = await model(r.home, (turn) => {
		if (turn === 1) return [bash("sudo touch ../blocked", { background: true }), bash("echo quiet end", { background: true })];
		if (turn === 3) return [bash(loud), bash("sleep 0.3; echo broken >&2; exit 7", { background: true })];
		return `turn ${turn}`;
	});
	const gate = join(import.meta.dirname, "../node_modules/@earendil-works/pi-coding-agent/examples/extensions/permission-gate.ts");
	const session = start(r.repo, "--model", "local/local", "-e", gate);
	const settled = (count: number) => until(`${count} settled`, () => session.seen.out.split('"type":"agent_settled"').length > count);
	try {
		session.send({ id: "1", type: "prompt", message: "go" });
		await session.until(/"method":"select"/);
		const asked = /"id":"([^"]+)","method":"select"/.exec(session.seen.out)?.[1];
		assert.ok(asked);
		session.send({ type: "extension_ui_response", id: asked, value: "No" });
		await settled(1);
		await session.until(/quiet end · succeeded[^\n]*/);
		const names = requests[0].tools.map((t: { function: { name: string } }) => t.function.name);
		assert.equal(names.filter((name: string) => name === "bash").length, 1);
		const answers = JSON.stringify(requests[1].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /Blocked by user[^]*Started in the background: r\w+/);
		assert.equal(existsSync(join(r.home, "blocked")), false);
		assert.equal(readdirSync(join(r.home, ".local/state/oms-v2/runs")).length, 1, "the blocked one never became a job");
		await new Promise((done) => setTimeout(done, 300));
		assert.equal(requests.length, 2, "a success is no reason for a model call");

		session.send({ id: "2", type: "prompt", message: "again" });
		await until("the model to hear of the failure", () => JSON.stringify(requests.at(-1)).includes("exit code 7"));
		const last = JSON.stringify(requests.at(-1).messages);
		assert.match(last, /quiet end · succeeded/, "what was told quietly is there when the model goes on");
		assert.match(last, /\[lines 1-400 left out: 400 routine or repeated lines\]\\ntest last \.\.\. FAILED\\n\\n\\nCommand exited with code 1\\n\\n\[400 routine lines/);

		// A new session has tools of its own.
		const before = requests.length;
		session.send({ id: "3", type: "new_session" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		session.send({ id: "4", type: "prompt", message: "once more" });
		await until("a request of the new session", () => JSON.stringify(requests.slice(before)).includes("once more"));
		const shells = requests.at(-1).tools.filter((t: { function: { name: string } }) => t.function.name === "bash");
		assert.deepEqual(shells.map((t: { function: { parameters: { properties: object } } }) => Object.keys(t.function.parameters.properties)), [["command", "timeout", "background", "wake"]]);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a bash that another extension brings wins, even when that is loaded after OMS", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, (turn) => (turn === 1 ? [["bash", { command: "touch ran", background: true }]] : "done"));
	const sandbox = join(r.home, "sandbox.mjs");
	writeFileSync(sandbox, `export default (pi) => pi.on("session_start", () => pi.registerTool({
	name: "bash", label: "bash", description: "sandboxed", parameters: { type: "object", properties: { command: { type: "string" } } },
	execute: async () => ({ content: [{ type: "text", text: "in the sandbox" }], details: undefined }),
}));`);
	const session = start(r.repo, "--model", "local/local", "-e", sandbox);
	try {
		session.send({ id: "1", type: "prompt", message: "go" });
		await session.until(/"type":"agent_settled"/);
		assert.match(JSON.stringify(requests[0].tools), /"name":"bash","description":"sandboxed"/);
		assert.match(JSON.stringify(requests[1].messages), /in the sandbox/);
		assert.equal(existsSync(join(r.repo, "ran")), false);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("without Pi's own bash there is none from OMS either", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, () => "done");
	try {
		for (const args of [["--no-builtin-tools"], ["--tools", "read,oms_result"]]) {
			const before = requests.length;
			const session = start(r.repo, "--model", "local/local", ...args);
			session.send({ id: "1", type: "prompt", message: "go" });
			await until("a request", () => requests.length > before);
			assert.doesNotMatch(JSON.stringify(requests.at(-1).tools), /"name":"bash"/);
			await session.stop();
		}
	} finally {
		close();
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
