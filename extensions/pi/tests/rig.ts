// The real core binary with the fake provider CLIs, and a stand-in for Pi's API.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { type AddressInfo, connect } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import oms from "../src/oms.ts";

const root = resolve(import.meta.dirname, "../../..");
export const binary = process.env.OMS_TEST_BIN ?? join(root, "target/debug/oms");

// biome-ignore lint: the stand-in mirrors only what the extension touches.
type Any = any;

export interface Rig {
	home: string;
	repo: string;
	tools: Record<string, Any>;
	messages: { message: Any; options: Any }[];
	notes: string[];
	status: (string | undefined)[];
	/** Pi's own settings, and where its `bash` comes from. */
	settings: Record<string, string>;
	bash: string;
	ctx: Any;
	calls(): string[];
	tool(name: string, params: object, signal?: AbortSignal, onUpdate?: (r: Any) => void): Promise<Any>;
	command(args: string): Promise<void>;
	/** Returns what the last handler that answered said. */
	emit(event: string, data?: object): Promise<Any>;
	/** What Pi does on /new, /resume, /fork and /reload. */
	replace(reason: string, session: string, between?: () => void): Promise<void>;
	close(): Promise<void>;
}

/** Puts the repository on GitHub, as far as a stand-in for `gh` can tell; returns what sets its answer. */
export function onGitHub(r: Rig): (conclusion: string | null, pull?: object) => void {
	symlinkSync(join(root, "tests/fake/gh.sh"), join(r.home, "bin/gh"));
	execFileSync("git", ["remote", "add", "origin", "https://github.com/someone/thing.git"], { cwd: r.repo });
	return (conclusion, pull) => {
		const url = "https://github.com/someone/thing/actions/runs/7/job/70";
		const check = { name: "test", status: conclusion ? "COMPLETED" : "IN_PROGRESS", conclusion, startedAt: "2026-01-01T00:00:00Z", detailsUrl: url };
		const checks = { statusCheckRollup: { contexts: { totalCount: 1, nodes: [check] } } };
		const node = { number: 5, title: "A change", url: "https://github.com/someone/thing/pull/5", state: "OPEN", repository: { nameWithOwner: "someone/thing" }, baseRefName: "main", headRefOid: "@HERE@", reviewThreads: { totalCount: 0, nodes: [], pageInfo: { hasNextPage: false } }, ...pull };
		const object = { ...checks, associatedPullRequests: { nodes: pull ? [node] : [] } };
		const repository = { nameWithOwner: "someone/thing", ref: null, object };
		writeFileSync(join(r.home, "gh.json.new"), JSON.stringify({ data: { viewer: { login: "me" }, repository } }));
		renameSync(join(r.home, "gh.json.new"), join(r.home, "gh.json"));
	};
}

/** Registers a Slurm cluster: a directory behind stand-ins for `ssh` and for Slurm's programs. */
export function onCluster(r: Rig): void {
	symlinkSync(join(root, "tests/fake/ssh.sh"), join(r.home, "bin/ssh"));
	for (const directory of ["far/bin", "far/slurm", ".config/oms"]) mkdirSync(join(r.home, directory), { recursive: true });
	for (const name of ["sbatch", "squeue", "sacct", "scancel", "scontrol", "sinfo"]) symlinkSync(join(root, "tests/fake/slurm.sh"), join(r.home, "far/bin", name));
	const text = '[machines.lab]\nscheduler = "slurm"\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n';
	writeFileSync(join(r.home, ".config/oms/config.toml"), text);
}

/** Submits a job there as a command of that Pi session would; returns its run ID. */
export function submit(r: Rig, session: string): string {
	const args = ["on", "lab", "--submit", "--again", "--", "--time=1:00:00", "job.sh"];
	const env = { ...process.env, PI_SESSION_ID: session, PI_SESSION_FILE: "x" };
	return /`oms attach (m\w+)`/.exec(execFileSync(binary, args, { cwd: r.repo, env, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }))?.[1] ?? "";
}
/** Ends these jobs as Slurm does, and lets the timer's look see it. */
export function finish(r: Rig, jobs: Record<string, string>, state = "COMPLETED"): void {
	const status = (id: string) => JSON.parse(readFileSync(join(r.home, `.local/state/oms/runs/${id}/run.json`), "utf8")).status;
	for (const job of Object.values(jobs)) {
		const file = join(r.home, "far/slurm", job);
		writeFileSync(file, readFileSync(file, "utf8").replace(/^.*/, state));
	}
	// A look in the second of the last one learns nothing new.
	for (let n = 0; Object.keys(jobs).some((id) => status(id) === "running"); n++) {
		if (n === 20) throw new Error("no look saw the end");
		if (n) execFileSync("sleep", ["0.3"]);
		rmSync(join(r.home, ".local/state/oms/cache"), { recursive: true, force: true });
		execFileSync(binary, ["schedule", "tick"], { cwd: r.repo, stdio: "ignore" });
	}
}

export function crashCore() {
	// OMS_TEST_BIN may be a renamed release. Never signal by process name.
	const children = readFileSync(`/proc/self/task/${process.pid}/children`, "utf8").trim().split(/\s+/);
	const exe = realpathSync(binary);
	const cores = children.filter(id => {
		try { return realpathSync(`/proc/${id}/exe`) === exe; } catch { return false; }
	});
	assert.equal(cores.length, 1);
	const core = Number(cores[0]);
	const start = () => {
		const stat = readFileSync(`/proc/${core}/stat`, "utf8");
		const fields = stat.slice(stat.lastIndexOf(") ") + 2).split(" ");
		assert.equal(Number(fields[1]), process.pid);
		assert.ok(fields[19]);
		return fields[19];
	};
	const ticks = start();
	assert.equal(realpathSync(`/proc/${core}/exe`), exe);
	assert.equal(start(), ticks);
	process.kill(core, "SIGKILL");
}

export function rig(options: { bin?: string } = {}): Rig {
	const home = realpathSync(mkdtempSync(join(tmpdir(), "oms-pi-")));
	const repo = join(home, "repo");
	mkdirSync(join(home, "bin"));
	mkdirSync(repo);
	for (const name of ["codex", "claude", "agy", "kiro-cli", "pi"]) {
		symlinkSync(join(root, "tests/fake/provider.sh"), join(home, "bin", name));
	}
	// No test may arm a real timer.
	for (const name of ["systemd-run", "systemctl"]) symlinkSync(join(root, "tests/fake/systemd.sh"), join(home, "bin", name));
	writeFileSync(join(repo, "a.txt"), "hello\n");
	const git = (...args: string[]) => execFileSync("git", args, { cwd: repo });
	git("init", "-q");
	git("add", ".");
	git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "i");

	const env = { ...process.env };
	for (const key of Object.keys(env)) if (key.startsWith("XDG_") || /^OMS_(V2_|(BIN|RUN|PART_OF|DEPTH|PROBE_SECS|READ|HIDE|COPY|SANDBOX|RG)$)/.test(key) || key.startsWith("TMUX")) delete process.env[key];
	process.env.HOME = home;
	process.env.PATH = `${join(home, "bin")}:/usr/bin:/bin`;
	process.env.OMS_BIN = options.bin ?? binary;

	const handlers: Record<string, Any[]> = {};
	const commands: Record<string, Any> = {};
	const self: Rig = {
		home,
		repo,
		tools: {},
		messages: [],
		notes: [],
		status: [],
		settings: {},
		bash: "builtin",
		ctx: {
			mode: "print",
			isIdle: () => true,
			cwd: repo,
			model: { provider: "openai-codex", id: "gpt-9-sol", baseUrl: "https://chatgpt.com/backend-api" },
			modelRegistry: {
				isUsingOAuth: () => true,
				getRegisteredProviderConfig: () => undefined,
				getRegisteredNativeProvider: () => undefined,
				getProviderAuthStatus: () => ({ configured: true, source: "stored" }),
				getAvailable: () => [],
				find: () => undefined,
			},
			sessionManager: { getSessionId: () => "session-1", getSessionFile: () => undefined, getLeafId: () => null, buildSessionProjection: () => ({ messages: [] }), getBranch: () => [] },
			getContextUsage: () => ({ tokens: 45_000, contextWindow: 400_000, percent: 11.25 }),
			getSystemPrompt: () => "p".repeat(400),
			ui: {
				setStatus: (_key: string, value?: string) => self.status.push(value),
				notify: (note: string) => self.notes.push(note),
			},
		},
		calls() {
			try {
				const lines = readFileSync(join(home, "calls"), "utf8").split("\n");
				return lines.filter((l) => /^(codex exec|claude -p|agy --input|kiro-cli chat --v3|pi --mode rpc --no-approve --no-session)/.test(l));
			} catch {
				return [];
			}
		},
		tool: async (name, params, signal, onUpdate) => {
			await ready;
			return self.tools[name].execute("call", params, signal, onUpdate, self.ctx);
		},
		command: (args) => commands.oms.handler(args, self.ctx),
		emit: async (event, data = {}) => {
			if (event !== "session_start" && event !== "resources_discover") await ready;
			let answer: Any;
			const failed: unknown[] = [];
			for (const handler of handlers[event] ?? []) {
				// As Pi does: one that fails does not keep the next from its turn.
				try {
					if ((answer = (await handler(data, self.ctx)) ?? answer)?.cancel) break;
				} catch (error) {
					failed.push(error);
				}
			}
			if (failed.length) throw failed[0];
			return answer;
		},
		async replace(reason, session, between) {
			await self.emit("session_shutdown", { reason });
			between?.();
			for (const event of Object.keys(handlers)) delete handlers[event];
			self.ctx.sessionManager = { getSessionId: () => session, getSessionFile: () => undefined, getLeafId: () => null, getBranch: () => [] };
			oms(api);
			await self.emit("session_start", { reason });
			await self.emit("resources_discover");
		},
		async close() {
			await self.emit("session_shutdown", { reason: "quit" });
			// In place: homedir() does not see an object put there instead.
			for (const key of Object.keys(process.env)) delete process.env[key];
			Object.assign(process.env, env);
			rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
		},
	};
	const active = new Set(["bash"]);
	const api = {
		registerTool: (tool: Any) => {
			self.tools[tool.name] = tool;
			// Like Pi's loadout, a hidden declaration also removes an active tool.
			if (tool.exposure === "hidden") active.delete(tool.name);
			else if (tool.defaultActive ?? !["deferred", "codemode"].includes(tool.exposure)) active.add(tool.name);
		},
		registerCommand: (name: string, command: Any) => {
			commands[name] = command;
		},
		registerShortcut: () => {},
		getThinkingLevel: () => "high",
		on: (event: string, handler: Any) => {
			const list = handlers[event] ??= [];
			list.push(handler);
			return () => {
				const i = list.indexOf(handler);
				if (i !== -1) list.splice(i, 1);
			};
		},
		getActiveTools: () => [...active],
		setActiveTools: (names: string[]) => {
			active.clear();
			for (const name of names) active.add(name);
		},
		getAllTools: () => Object.values({ bash: { name: "bash" }, ...self.tools }).map((t) => ({ ...t, sourceInfo: { source: self.bash } })),
		getSettings: () => self.settings,
		sendMessage: (message: Any, options: Any) => self.messages.push({ message, options }),
		sendUserMessage: (text: string) => self.notes.push(`sent ${text}`),
		setModel: async (model: Any) => {
			self.ctx.model = model;
			return true;
		},
	} as unknown as ExtensionAPI;
	oms(api);
	void self.emit("session_start");
	// Pi waits for it. Later, so that a test can write its settings first.
	const ready = new Promise((r) => setImmediate(r)).then(() => self.emit("resources_discover"));
	return self;
}

/** The deadline only ends a wait that failed, so it leaves room for a busy two-CPU CI runner. */
export async function until(what: string, test: () => boolean | Promise<boolean>): Promise<void> {
	const end = Date.now() + 60_000;
	while (!(await test())) {
		if (Date.now() > end) throw new Error(`timed out: ${what}`);
		await new Promise((r) => setTimeout(r, 20));
	}
}

/** A short state directory: a socket's path has little room, and a runner's temporary directory can be long. */
export function shortState(home: string): string {
	process.env.XDG_STATE_HOME = join(home, "s");
	return join(home, "s/oms/pi");
}

/** A connection as `oms web` makes it: Pi greets, then one request can be asked. */
export function dial(path: string) {
	const socket = connect(path);
	let read = "";
	const lines: Any[] = [];
	let all = "";
	const wait = { closed: false };
	socket.setEncoding("utf8").on("data", (chunk: string) => {
		read += chunk;
		all += chunk;
		for (let end = read.indexOf("\n"); end >= 0; end = read.indexOf("\n")) {
			lines.push(JSON.parse(read.slice(0, end)));
			read = read.slice(end + 1);
		}
	});
	socket.on("error", () => {}).on("close", () => {
		wait.closed = true;
	});
	const line = async (n: number, what: string): Promise<Any> => {
		await until(`${what} on ${path}`, () => lines.length > n || wait.closed);
		return lines[n];
	};
	return {
		socket,
		/** Nothing if Pi closed without one. */
		greeting: () => line(0, "the greeting"),
		answer: () => line(1, "the answer"),
		/** All that came after the greeting, once Pi has closed. */
		rest: async () => {
			await until(`the end on ${path}`, () => wait.closed);
			return all.slice(all.indexOf("\n") + 1);
		},
		write: (ask: object) => socket.write(`${JSON.stringify({ v: 1, ...ask })}\n`),
		close: () => socket.destroy(),
	};
}
/** What one look at a Pi says, and what it answers to one request. */
export async function look(path: string): Promise<Any> {
	const line = dial(path);
	const greeting = await line.greeting();
	line.close();
	return greeting;
}
export async function ask(path: string, request: object): Promise<Any> {
	const line = dial(path);
	const { session } = (await line.greeting()) ?? {};
	line.write({ session, ...request });
	const answer = await line.answer();
	line.close();
	return answer;
}

const pi = process.env.PI_TEST_BIN ?? join(import.meta.dirname, "../node_modules/.bin/pi");
const entry = join(import.meta.dirname, "../src/oms.ts");

export type Call = readonly [name: string, args: object];
// biome-ignore lint: request bodies are only inspected here.
export type Request = any;

/**
 * Local models that answer each request with text, with tool calls or with an error. Each
 * provider has an address of its own: any but the first counts as remote. With the API
 * `pi-messages` a request is Pi's own messages as they are.
 */
export async function model(home: string, answer: (turn: number, request: Request) => string | Call[] | Error | Promise<string | Call[] | Error>, ids: Record<string, string[]> = { local: ["local"] }, usage?: { prompt_tokens: number; completion_tokens: number; total_tokens: number }, api = "openai-completions") {
	const requests: Request[] = [];
	const listen = async (request: IncomingMessage, response: ServerResponse) => {
		if (request.method === "GET") {
			response.writeHead(200, {"content-type": "application/json"});
			return void response.end(request.url === "/v1/models" ? JSON.stringify({data: Object.values(ids).flat().map((id) => ({id}))}) : "");
		}
		let body = "";
		for await (const chunk of request) body += chunk;
		const sent = JSON.parse(body);
		requests.push(sent);
		const said = await answer(requests.length, sent);
		if (said instanceof Error) {
			response.writeHead(429, { "content-type": "application/json" });
			return void response.end(JSON.stringify({ error: { message: said.message } }));
		}
		if (request.url === "/v1/messages") {
			const none = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 };
			const usage = { ...none, totalTokens: 0, cost: none };
			const events = typeof said === "string"
				? [{ type: "text_start", contentIndex: 0 }, { type: "text_delta", contentIndex: 0, delta: said }, { type: "text_end", contentIndex: 0, content: said }]
				: said.flatMap(([name, args], contentIndex) => {
					const id = `call-${requests.length}-${contentIndex}`;
					return [{ type: "toolcall_start", contentIndex, id, toolName: name }, { type: "toolcall_end", contentIndex, toolCall: { type: "toolCall", id, name, arguments: args } }];
				});
			response.writeHead(200, { "content-type": "text/event-stream" });
			for (const event of [{ type: "start" }, ...events, { type: "done", reason: typeof said === "string" ? "stop" : "toolUse", usage }]) response.write(`data: ${JSON.stringify(event)}\n\n`);
			return void response.end();
		}
		const calls = (said: Call[]) =>
			said.map(([name, args], index) => ({
				index,
				id: `call-${requests.length}-${index}`,
				type: "function",
				function: { name, arguments: JSON.stringify(args) },
			}));
		const delta = typeof said === "string" ? { content: said } : { tool_calls: calls(said) };
		const row = { id: "c", object: "chat.completion.chunk", created: 1, model: sent.model };
		const reason = typeof said === "string" ? "stop" : "tool_calls";
		response.writeHead(200, { "content-type": "text/event-stream" });
		for (const choice of [{ delta: { role: "assistant", ...delta } }, { delta: {}, finish_reason: reason }]) {
			response.write(`data: ${JSON.stringify({ ...row, choices: [{ index: 0, ...choice }] })}\n\n`);
		}
		if (usage) response.write(`data: ${JSON.stringify({ ...row, choices: [], usage })}\n\n`);
		response.end("data: [DONE]\n\n");
	};
	const servers = Object.entries(ids).map(([name, models], i) => ({ name, models, host: `127.0.0.${i + 1}`, server: createServer(listen) }));
	const providers = await Promise.all(
		servers.map(async ({ name, models, host, server }) => {
			await new Promise<void>((done) => server.listen(0, host, done));
			const baseUrl = `http://${host}:${(server.address() as AddressInfo).port}/v1`;
			return [name, { baseUrl, api, apiKey: "none", models: models.map((id) => ({ id })) }];
		}),
	);
	mkdirSync(join(home, ".pi/agent"), { recursive: true });
	writeFileSync(join(home, ".pi/agent/models.json"), JSON.stringify({ providers: Object.fromEntries(providers) }));
	const close = () => {
		for (const { server } of servers) server.close();
	};
	return { requests, close };
}

/** The real Pi in RPC mode with the extension, or without it if `oms` is false. */
export function start(cwd: string, ...args: string[]) {
	return launch(cwd, args);
}

export function launch(cwd: string, args: string[], { oms = true } = {}) {
	const keep = args.includes("--session-dir") ? [] : ["--no-session"];
	const all = ["--mode", "rpc", ...keep, "--offline", "--no-extensions", ...(oms ? ["-e", entry] : []), ...args];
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
		pid: child.pid as number,
		send: (message: object) => child.stdin.write(`${JSON.stringify(message)}\n`),
		until: (what: RegExp) =>
			until(`${what}`, () => what.test(seen.out)).catch((error) => {
				throw new Error(`${error.message}\n${seen.err}\n${seen.out.slice(-3000)}`);
			}),
		async stop(signal?: NodeJS.Signals) {
			child.kill(signal);
			await closed;
		},
	};
}

export const body = (result: { content: { text: string }[] }) => result.content[0]?.text ?? "";

/** A test with a rig of its own. */
export function run(name: string, work: (r: Rig) => Promise<void>, options?: { bin?: string }): void {
	test(name, async () => {
		const r = rig(options);
		try {
			await work(r);
		} finally {
			await r.close();
		}
	});
}

/** The user presses keys in the Agent Hub (/oms), then closes it. */
export async function inHub(r: Rig, ...keys: string[]): Promise<void> {
	const [mode, custom] = [r.ctx.mode, r.ctx.ui.custom];
	r.ctx.mode = "tui";
	r.ctx.ui.custom = (open: (...args: unknown[]) => { handleInput(key: string): void }) =>
		new Promise<void>((done) => {
			const theme = { fg: (_c: string, text: string) => text, bold: (text: string) => text };
			const hub = open({ terminal: { rows: 40 }, requestRender: () => {} }, theme, {}, done);
			for (const key of [...keys, "\u001b"]) hub.handleInput(key);
		});
	try {
		await r.command("");
	} finally {
		[r.ctx.mode, r.ctx.ui.custom] = [mode, custom];
	}
}
