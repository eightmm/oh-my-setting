// Opt-in experiment, not an execution backend. Only generated inputs and a
// loopback fixture. Process separation and virtual files are not an OS sandbox.
import assert from "node:assert/strict";
import { fork, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { AgentSession } from "@earendil-works/pi-coding-agent";

const now = () => performance.now();
const cases = ["read", "summary", "log", "multi", "json", "cancel", "error", "denied"] as const;
// After the timed samples, interleave two sessions with the same filenames
// and tool call IDs but different bytes, instructions and model settings.
const isoPair = [122, 123];
const isIso = (id: number) => isoPair.includes(id);
const kind = (id: number) => isIso(id) ? "isolated" : cases[id % cases.length];
const marker = (id: number) => `case_${id}_end`;
const systemNote = (id: number) => `system_${marker(id)}`;
const modelId = (id: number) => `fixture-${id % 2}`;
const thinking = (id: number): "off" | "low" | "high" => !isIso(id) ? "off" : id % 2 === 0 ? "low" : "high";
const maxTokens = (id: number) => 512 + (id % 2) * 256;
const temperature = (id: number) => id % 2 === 0 ? 0.1 : 0.7;
const reads = (id: number) => kind(id) === "multi" || isIso(id) ? 2 : ["read", "denied"].includes(kind(id) ?? "") ? 1 : 0;
const name = "read_fixture";
const crash = 120;
const log = (row: object) => console.log(JSON.stringify(row));

type Reply = { id: number; session: string; reason?: string; rss: number };
type Request = { op: "run" | "abort"; id: number } | { op: "stop" | "crash" };

async function worker() {
	// Do not outlive a failed test driver with a pending mock HTTP request.
	process.once("disconnect", () => process.exit(0));
	const start = now();
	const { ModelRuntime, SettingsManager, SessionManager, DefaultResourceLoader, createAgentSession, createReadToolDefinition } = await import("@earendil-works/pi-coding-agent");
	const active = new Map<number, AgentSession | undefined>();
	let idle: NodeJS.Timeout | undefined;
	function retire() {
		if (!active.size) idle = setTimeout(() => process.disconnect(), 3000);
	}
	process.on("message", async (request: Request) => {
		if (request.op === "crash") process.exit(21);
		if (request.op === "stop") {
			assert.equal(active.size, 0);
			clearTimeout(idle);
			return process.disconnect();
		}
		if (request.op === "abort") {
			const session = active.get(request.id);
			assert.ok(session);
			return session.abort();
		}
		assert.equal(request.op, "run");
		const { id } = request;
		assert.ok(Number.isSafeInteger(id) && id >= 0 && !active.has(id) && active.size < 2);
		clearTimeout(idle);
		active.set(id, undefined);
		let result: Reply;
		try {
			const cwd = join(process.cwd(), String(id)), agentDir = join(cwd, "agent");
			const modelRuntime = await ModelRuntime.create({ authPath: join(agentDir, "auth.json"), modelsPath: join(agentDir, "models.json") });
			const model = modelRuntime.getModel("fixture", modelId(id));
			assert.ok(model);
			const settingsManager = SettingsManager.inMemory({ compaction: { enabled: false }, retry: { enabled: false }, defaultThinkingLevel: thinking(id) });
			const resourceLoader = new DefaultResourceLoader({
				cwd, agentDir, settingsManager, noExtensions: true, noSkills: true, noContextFiles: true, noPromptTemplates: true, noThemes: true,
				...(isIso(id) ? { appendSystemPrompt: [systemNote(id)] } : {}),
			});
			await resourceLoader.reload();
			const sessionManager = SessionManager.inMemory(cwd);
			// No built-in tools. Even a malicious path can only look up a byte
			// string in this task's private map, never a file on the host.
			const files = new Map([1, 2].map((n) => [join(cwd, `${n}.txt`), Buffer.from(`file-${n}-${marker(id)}`)]));
			const lookup = (path: string) => {
				const bytes = files.get(path);
				if (!bytes) throw new Error("outside fixture");
				return bytes;
			};
			const { label, description, parameters, execute } = createReadToolDefinition(cwd, { operations: {
				access: async (path) => { lookup(path); }, readFile: async (path) => lookup(path), detectImageMimeType: async () => null,
			} });
			const tools = reads(id) ? [name] : [];
			const { session } = await createAgentSession({ cwd, agentDir, modelRuntime, model, sessionManager, settingsManager, resourceLoader,
				tools, customTools: reads(id) ? [{ name, label, description, parameters, execute }] : [] });
			active.set(id, session);
			assert.deepEqual(session.getActiveToolNames(), tools);
			assert.equal(session.messages.length, 0);
			const size = kind(id) === "summary" ? 1024 : kind(id) === "log" ? 20480 : 12;
			await session.prompt(`${marker(id)} ${"x".repeat(size)}`);
			await session.waitForIdle();
			const last = session.messages.at(-1);
			assert.ok(last?.role === "assistant");
			const reason = last.stopReason;
			if (kind(id) === "cancel") assert.equal(reason, "aborted");
			else if (kind(id) === "error") assert.equal(reason, "error");
			else assert.deepEqual(JSON.parse(session.getLastAssistantText() ?? ""), { id });
			if (isIso(id)) {
				assert.equal(session.model?.id, modelId(id));
				assert.equal(session.thinkingLevel, thinking(id));
				for (const history of [session.messages, sessionManager.getEntries()]) {
					const tags = JSON.stringify(history).match(/case_\d+_end/g);
					assert.ok(tags?.length && tags.every((v) => v === marker(id)));
				}
				assert.equal(session.model?.maxTokens, maxTokens(id));
				assert.deepEqual(session.systemPrompt.match(/system_case_\d+_end/g), [systemNote(id)]);
				assert.deepEqual(session.messages.map((m) => m.role), ["system", "user", "assistant", "toolResult", "assistant", "toolResult", "assistant"]);
				const toolResults = session.messages.filter((m) => m.role === "toolResult");
				assert.equal(toolResults.length, 2);
				for (const [index, toolResult] of toolResults.entries()) {
					assert.equal(toolResult.toolName, name);
					assert.equal(toolResult.toolCallId, `file-${index + 1}`);
					assert.equal(toolResult.isError, false);
					assert.ok(JSON.stringify(toolResult.content).includes(`file-${index + 1}-${marker(id)}`));
				}
			}
			assert.equal(sessionManager.getSessionFile(), undefined);
			result = { id, session: sessionManager.getSessionId(), reason, rss: process.memoryUsage.rss() };
		} finally {
			active.get(id)?.dispose();
			active.delete(id);
			retire();
		}
		process.send?.(result);
	});
	process.send?.({ importMs: now() - start });
	retire();
}

async function exercise() {
	const root = mkdtempSync(join(tmpdir(), "oms-sdk-"));
	const sessions = new Set<string>();
	const pending = new Map<number, { start: number; calls: number; first?: number; cancel?: number; done: (state: string) => void }>();
	let child: ChildProcess;
	const failure = Promise.withResolvers<never>();
	const stalled = Promise.withResolvers<void>();
	// Neither session gets its reply until both are at the same turn.
	const barriers = Array.from({ length: 3 }, () => Promise.withResolvers<void>());
	const server = createServer((req, res) => void respond(req, res).catch(failure.reject));
	async function respond(req: import("node:http").IncomingMessage, res: import("node:http").ServerResponse) {
		let raw = "";
		for await (const part of req) {
			raw += part;
			assert.ok(raw.length <= 100_000);
		}
		const body = JSON.parse(raw);
		const markers = JSON.stringify(body.messages).match(/case_\d+_end/g);
		assert.ok(markers?.[0]);
		const id = Number(markers[0].split("_")[1]);
		assert.ok(markers.every((v) => v === marker(id)));
		const p = pending.get(id);
		assert.ok(p);
		assert.equal(req.headers.authorization, `Bearer synthetic-${id}`);
		assert.equal(body.model, modelId(id));
		assert.deepEqual((body.tools ?? []).map((t: { function: { name: string } }) => t.function.name), reads(id) ? [name] : []);
		if (!p.calls++) p.first = now() - p.start;
		assert.ok(p.calls <= 1 + reads(id));
		if (isIso(id)) {
			assert.equal(req.headers["x-fixture-task"], String(id));
			assert.equal(body.max_completion_tokens, maxTokens(id));
			assert.equal(body.temperature, temperature(id));
			assert.equal(body.reasoning_effort, thinking(id));
			const wireMessages = body.messages as Array<{ role?: string; content?: unknown; tool_call_id?: string }>;
			const expectedRoles = ["system", "user", ...Array.from({ length: p.calls - 1 }, () => ["assistant", "tool"]).flat()];
			assert.deepEqual(wireMessages.map((m) => m.role), expectedRoles);
			const systemText = typeof wireMessages[0]?.content === "string" ? wireMessages[0].content : JSON.stringify(wireMessages[0]?.content ?? "");
			assert.ok(systemText.includes(systemNote(id)));
			const toolMessages = wireMessages.filter((m) => m.role === "tool");
			assert.equal(toolMessages.length, p.calls - 1);
			for (const [index, toolMessage] of toolMessages.entries()) {
				assert.equal(toolMessage.tool_call_id, `file-${index + 1}`);
				assert.ok(JSON.stringify(toolMessage.content).includes(`file-${index + 1}-${marker(id)}`));
			}
			const barrier = barriers[p.calls - 1];
			assert.ok(barrier);
			if (isoPair.every((n) => pending.get(n)?.calls === p.calls)) barrier.resolve();
			await barrier.promise;
		}
		if (id === crash) return stalled.resolve();
		if (kind(id) === "cancel") {
			p.cancel = now();
			child.send({ op: "abort", id });
			return;
		}
		if (kind(id) === "error") {
			res.writeHead(400, { "content-type": "application/json" });
			res.end(JSON.stringify({ error: { message: "fixture error" } }));
			return;
		}
		if (p.calls > 1) {
			const expected = kind(id) === "denied" ? "outside fixture" : `file-${p.calls - 1}-${marker(id)}`;
			assert.ok(JSON.stringify(body.messages.at(-1)).includes(expected));
		}
		const ask = p.calls <= reads(id);
		const path = kind(id) === "denied" ? `../${id - 1}/1.txt` : `${p.calls}.txt`;
		const delta = ask ? { role: "assistant", tool_calls: [{ index: 0, type: "function", id: `file-${p.calls}`, function: { name, arguments: JSON.stringify({ path }) } }] }
			: { role: "assistant", content: JSON.stringify({ id }) };
		res.writeHead(200, { "content-type": "text/event-stream" });
		for (const choice of [{ delta }, { delta: {}, finish_reason: ask ? "tool_calls" : "stop" }]) {
			res.write(`data: ${JSON.stringify({ id: "c", object: "chat.completion.chunk", created: 1, model: body.model, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		res.end("data: [DONE]\n\n");
	}
	server.listen(0, "127.0.0.1");
	await once(server, "listening");
	const addr = server.address();
	assert.ok(addr && typeof addr === "object");
	const baseUrl = `http://127.0.0.1:${addr.port}/v1`;
	async function boot() {
		assert.equal(pending.size, 0);
		const start = now();
		child = fork(import.meta.filename, ["fixture"], { cwd: root, env: { HOME: root, PATH: "/usr/bin:/bin", PI_OFFLINE: "1" }, execArgv: ["--max-old-space-size=256"], stdio: ["ignore", "ignore", "inherit", "ipc"] });
		child.once("exit", (code) => {
			if (code !== 0 && !(code === 21 && pending.has(crash))) failure.reject(new Error(`Worker exited ${code}`));
		});
		const [ready] = await once(child, "message");
		log({ importMs: ready.importMs, bootMs: now() - start });
		child.on("message", ({ id, session, rss, reason }: Reply) => {
			const p = pending.get(id);
			assert.ok(p && p.first !== undefined && !sessions.has(session));
			assert.equal(p.calls, 1 + reads(id));
			sessions.add(session);
			pending.delete(id);
			log({ id, kind: kind(id), firstMs: p.first, wallMs: now() - p.start, cancelMs: p.cancel && now() - p.cancel, reason, rss });
			p.done("settled");
		});
	}
	function run(id: number) {
		const dir = join(root, String(id), "agent");
		mkdirSync(dir, { recursive: true });
		const model = isIso(id)
			? { id: modelId(id), reasoning: true, maxTokens: maxTokens(id), samplingParams: { temperature: temperature(id) }, headers: { "x-fixture-task": String(id) } }
			: { id: modelId(id) };
		const fixture = { baseUrl, api: "openai-completions", apiKey: `synthetic-${id}`, models: [model] };
		writeFileSync(join(dir, "models.json"), JSON.stringify({ providers: { fixture } }));
		const { promise, resolve } = Promise.withResolvers<string>();
		pending.set(id, { start: now(), calls: 0, done: resolve });
		child.send({ op: "run", id });
		return promise;
	}
	async function sequence() {
		await boot();
		for (let id = 0; id < 100; id++) await run(id);
		const exit = once(child!, "exit");
		child!.send({ op: "stop" });
		assert.equal((await exit)[0], 0);
		await boot();
		const queue = Array.from({ length: 20 }, (_, i) => 100 + i);
		const lane = async () => { while (queue.length) await run(queue.shift()!); };
		await Promise.all([lane(), lane()]);
		assert.deepEqual(await Promise.all(isoPair.map((id) => run(id))), ["settled", "settled"]);
		const broken = once(child!, "exit"), interrupted = run(crash);
		await stalled.promise;
		child!.send({ op: "crash" });
		assert.equal((await broken)[0], 21);
		assert.equal(pending.size, 1);
		assert.equal(pending.get(crash)?.calls, 1);
		pending.get(crash)?.done("interrupted");
		pending.delete(crash);
		assert.equal(await interrupted, "interrupted");
		await boot();
		await run(121);
		assert.equal((await once(child!, "exit"))[0], 0);
		assert.equal(pending.size, 0);
		assert.equal(sessions.size, 121 + isoPair.length);
		log({ settled: sessions.size, queued: 20, isolatedPair: isoPair.length, concurrency: 2, interrupted: 1, idleExit: true });
	}
	const watchdog = setTimeout(() => failure.reject(new Error("SDK fixture exceeded 90 seconds")), 90_000);
	try {
		await Promise.race([sequence(), failure.promise]);
	} finally {
		clearTimeout(watchdog);
		if (child!?.connected) child.disconnect();
		server.closeAllConnections();
		server.close();
		rmSync(root, { recursive: true, force: true });
	}
}

if (process.argv[2] === "fixture" && process.send) await worker();
else await exercise();
