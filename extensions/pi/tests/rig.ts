// The real core binary with the fake provider CLIs, and a stand-in for Pi's API.
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import oms from "../src/oms.ts";

const root = resolve(import.meta.dirname, "../../..");
export const binary = process.env.OMS_V2_TEST_BIN ?? join(root, "target/debug/oms-v2");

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
		const node = { number: 5, title: "A change", url: "https://github.com/someone/thing/pull/5", state: "OPEN", repository: { nameWithOwner: "someone/thing" }, baseRefName: "main", headRefOid: "@HERE@", ...pull };
		const object = { ...checks, associatedPullRequests: { nodes: pull ? [node] : [] } };
		const repository = { nameWithOwner: "someone/thing", ref: null, object };
		writeFileSync(join(r.home, "gh.json.new"), JSON.stringify({ data: { viewer: { login: "me" }, repository } }));
		renameSync(join(r.home, "gh.json.new"), join(r.home, "gh.json"));
	};
}

/** Registers a Slurm cluster: a directory behind stand-ins for `ssh` and for Slurm's programs. */
export function onCluster(r: Rig): void {
	symlinkSync(join(root, "tests/fake/ssh.sh"), join(r.home, "bin/ssh"));
	for (const directory of ["far/bin", "far/slurm", ".config/oms-v2"]) mkdirSync(join(r.home, directory), { recursive: true });
	for (const name of ["sbatch", "squeue", "sacct", "scancel", "scontrol", "sinfo"]) symlinkSync(join(root, "tests/fake/slurm.sh"), join(r.home, "far/bin", name));
	const text = '[machines.lab]\nscheduler = "slurm"\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n';
	writeFileSync(join(r.home, ".config/oms-v2/config.toml"), text);
}

export function rig(options: { bin?: string } = {}): Rig {
	const home = realpathSync(mkdtempSync(join(tmpdir(), "oms-v2-pi-")));
	const repo = join(home, "repo");
	mkdirSync(join(home, "bin"));
	mkdirSync(repo);
	for (const name of ["codex", "claude", "agy", "kiro-cli", "pi"]) {
		symlinkSync(join(root, "tests/fake/provider.sh"), join(home, "bin", name));
	}
	writeFileSync(join(repo, "a.txt"), "hello\n");
	const git = (...args: string[]) => execFileSync("git", args, { cwd: repo });
	git("init", "-q");
	git("add", ".");
	git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "i");

	const env = { ...process.env };
	for (const key of Object.keys(env)) if (key.startsWith("XDG_") || key.startsWith("OMS_V2") || key.startsWith("TMUX")) delete process.env[key];
	process.env.HOME = home;
	process.env.PATH = `${join(home, "bin")}:/usr/bin:/bin`;
	process.env.OMS_V2_BIN = options.bin ?? binary;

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
			sessionManager: { getSessionId: () => "session-1", getSessionFile: () => undefined, buildSessionProjection: () => ({ messages: [] }) },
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
				return lines.filter((l) => /^(codex exec|claude -p|agy --input|kiro-cli chat --v3|pi --mode json)/.test(l));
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
			for (const handler of handlers[event] ?? []) answer = (await handler(data, self.ctx)) ?? answer;
			return answer;
		},
		async replace(reason, session, between) {
			await self.emit("session_shutdown", { reason });
			between?.();
			for (const event of Object.keys(handlers)) delete handlers[event];
			self.ctx.sessionManager = { getSessionId: () => session, getSessionFile: () => undefined };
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
			if (tool.defaultActive ?? !["deferred", "codemode", "hidden"].includes(tool.exposure)) active.add(tool.name);
		},
		registerCommand: (name: string, command: Any) => {
			commands[name] = command;
		},
		registerShortcut: () => {},
		on: (event: string, handler: Any) => {
			(handlers[event] ??= []).push(handler);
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
	} as unknown as ExtensionAPI;
	oms(api);
	void self.emit("session_start");
	// Pi waits for it. Later, so that a test can write its settings first.
	const ready = new Promise((r) => setImmediate(r)).then(() => self.emit("resources_discover"));
	return self;
}

export async function until(what: string, test: () => boolean): Promise<void> {
	const end = Date.now() + 15_000;
	while (!test()) {
		if (Date.now() > end) throw new Error(`timed out: ${what}`);
		await new Promise((r) => setTimeout(r, 20));
	}
}
