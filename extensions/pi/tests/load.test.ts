// The extension inside the real Pi, pinned in package.json. Set PI_TEST_BIN to
// try another version. The model is a local server, so nothing is charged.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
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
		const ours = ["oms_delegate", "oms_agents", "oms_result", "oms_cancel"];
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
