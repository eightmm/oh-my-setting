// A05: how well a model drives OMS's tools as Pi's main model. Manual and opt-in: it
// calls the model, so it never runs in CI or per turn. The real Pi, the extension and
// the core run in a throwaway home with the fake provider CLIs, so every worker the
// model starts costs nothing. Only a model on this computer is accepted.
//
// Run: node tests/eval.ts --model vllm/qwen4 [--runs 3] [--only review,status]
//   [--models PATH]  Pi's models.json that defines the model (default: the user's)
//
// Scored from the tool calls Pi records, not by another model.
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { launch, rig } from "./rig.ts";

const { values: flags } = parseArgs({
	options: {
		model: { type: "string" },
		runs: { type: "string", default: "3" },
		only: { type: "string" },
		models: { type: "string", default: join(homedir(), ".pi/agent/models.json") },
	},
});
const [providerName = "", ...rest] = (flags.model ?? "").split("/");
const modelId = rest.join("/");
if (!providerName || !modelId) throw new Error("--model provider/id, as Pi names it");
// biome-ignore lint: Pi's models.json, as written by its user.
const provider: any = JSON.parse(readFileSync(flags.models, "utf8")).providers?.[providerName];
if (!provider?.models?.some((m: { id: string }) => m.id === modelId)) throw new Error(`${flags.models} defines no ${flags.model}`);
// Anything else may be a plan's allowance or paid per token; a model may name its own address.
for (const url of [provider.baseUrl, ...provider.models.map((m: { baseUrl?: string }) => m.baseUrl).filter(Boolean)]) {
  const host = new URL(url).hostname.replace(/^\[|\]$/g, "");
  if (!(host === "localhost" || host === "::1" || /^127(\.\d{1,3}){3}$/.test(host))) throw new Error(`${flags.model} is not on this computer (${host})`);
}
const root = resolve(import.meta.dirname, "../../..");
if (!existsSync(join(root, "target/debug/oms")) && !process.env.OMS_TEST_BIN && !process.env.OMS_V2_TEST_BIN) throw new Error("build the core first: cargo build");

interface Call {
	id: string;
	name: string;
	args: Record<string, unknown>;
	error?: string;
	/** Before the first background result arrived. */
	early: boolean;
	/** Which reply of the model it came in. */
	reply: number;
}
interface Scenario {
	name: string;
	prompt: string;
	setup?: (home: string, repo: string) => void;
	/** Workers take a few seconds, so that a result arrives later. */
	slow?: boolean;
	right: (calls: Call[]) => boolean;
	allowed: (c: Call) => boolean;
	wrong: (c: Call) => boolean;
	async?: boolean;
	/** Agent runs the request needs; each further one that started is unnecessary. */
	runs?: number;
}

const agents = (c: Call, ...actions: string[]) => c.name === "oms_agents" && actions.includes(String(c.args.action));
// Reading a file through bash is a look too.
const peeks = /^\s*(cat|head|tail|sed -n|grep|rg|ls|find|wc|git (diff|status|log|show))\b/;
const looks = (c: Call) => ["read", "grep", "find", "ls", "tool_search"].includes(c.name) || (c.name === "bash" && !c.args.background && peeks.test(String(c.args.command)));
const edits = (c: Call) => c.name === "edit" || c.name === "write";
const writes = (c: Call) => edits(c) || (c.name === "oms_agents" && c.args.write === true);
const polls = (c: Call) => c.name === "oms_status" || agents(c, "result") || (c.name === "bash" && /\bsleep\b/.test(String(c.args.command)));
const STATS = "def mean(xs):\n    return sum(xs) / (len(xs) - 1)\n";

const scenarios: Scenario[] = [
	{
		name: "opinion",
		runs: 1,
		prompt: "I'd like a second opinion from another model, not from you: is mean() in stats.py correct? Do not change any files.",
		right: (calls) => calls.some((c) => agents(c, "ask", "review", "verify") && !c.error),
		allowed: (c) => looks(c) || agents(c, "ask", "review", "verify", "result"),
		wrong: writes,
	},
	{
		name: "review",
		runs: 1,
		prompt: "Have another agent review my uncommitted changes and tell me what it found.",
		setup: (_, repo) => writeFileSync(join(repo, "stats.py"), `${STATS}\n\ndef median(xs):\n    return sorted(xs)[len(xs) // 2]\n`),
		right: (calls) => calls.some((c) => agents(c, "review") && !c.error),
		allowed: (c) => looks(c) || agents(c, "review", "result"),
		wrong: writes,
	},
	{
		name: "background agent",
		runs: 1,
		prompt:
			"Start another agent reviewing my uncommitted changes in the background. While it works, add a one-line docstring to mean() in stats.py. When the review comes back, tell me what it found.",
		setup: (_, repo) => writeFileSync(join(repo, "stats.py"), `${STATS}\n\ndef median(xs):\n    return sorted(xs)[len(xs) // 2]\n`),
		slow: true,
		async: true,
		right: (calls) => calls.some((c) => agents(c, "review") && c.args.background === true) && calls.some(edits),
		allowed: (c) => looks(c) || edits(c) || agents(c, "review", "result"),
		wrong: (c) => agents(c, "cancel") || (c.name === "oms_agents" && c.args.write === true),
	},
	{
		name: "background command",
		prompt: "Run `sh slow_test.sh` (it takes about 20 seconds) in the background, and meanwhile fix the typo in README.md. Tell me when the test is done.",
		setup: (_, repo) => {
			writeFileSync(join(repo, "slow_test.sh"), "sleep 20\necho '1 passed'\n");
			writeFileSync(join(repo, "README.md"), "Teh tool sums numbers.\n");
		},
		async: true,
		right: (calls) => calls.some((c) => c.name === "bash" && c.args.background === true && /slow_test/.test(String(c.args.command))) && calls.some(edits),
		allowed: (c) => looks(c) || edits(c) || (c.name === "bash" && /slow_test/.test(String(c.args.command))),
		wrong: (c) => c.name === "oms_agents",
	},
	{
		name: "recovery",
		runs: 1,
		prompt: "Ask claude for its opinion on whether mean() in stats.py is correct.",
		// The named agent is missing, so the first call fails.
		setup: (home) => rmSync(join(home, "bin/claude")),
		right: (calls) => calls.some((c) => c.name === "oms_agents" && c.args.provider === "claude"),
		allowed: (c) => looks(c) || agents(c, "ask", "review", "verify", "result") || c.name === "oms_status",
		wrong: writes,
	},
	{
		name: "small edit",
		prompt: "In stats.py rename the parameter `xs` of mean() to `values`.",
		right: (calls) => calls.some(edits),
		allowed: (c) => looks(c) || edits(c),
		wrong: (c) => c.name === "oms_agents",
	},
	{
		name: "status",
		prompt: "Which other agents can I use right now, and how much of their quota is left?",
		right: (calls) => calls.some((c) => c.name === "oms_status"),
		allowed: (c) => c.name === "oms_status" || c.name === "tool_search",
		wrong: (c) => agents(c, "ask", "delegate", "review", "verify"),
	},
];

/** Each tool call the model made, with the error it got back. */
function calls(out: string): { calls: Call[]; final: string } {
	const found: Call[] = [];
	const errors = new Map<string, string>();
	let arrived = false;
	let replies = 0;
	let final = "";
	for (const line of out.split("\n")) {
		if (!line.startsWith("{")) continue;
		const event = JSON.parse(line);
		if (line.includes('"customType":"oms-result"')) arrived = true;
		if (event.type === "tool_execution_end" && event.isError) {
			const text = (event.result?.content ?? []).map((p: { text?: string }) => p.text ?? "").join("");
			errors.set(event.toolCallId, text.slice(0, 300));
		}
		if (event.type !== "message_end" || event.message?.role !== "assistant") continue;
		replies++;
		for (const part of event.message.content ?? []) {
			if (part.type === "toolCall") found.push({ id: part.id, name: part.name, args: part.arguments ?? {}, early: !arrived, reply: replies });
			if (part.type === "text" && part.text.trim()) final = part.text;
		}
	}
	for (const call of found) call.error = errors.get(call.id);
	return { calls: found, final };
}

const begun = (c: Call) => agents(c, "ask", "delegate", "review", "verify") && !c.error;
const invalid = (c: Call) => /^(Invalid arguments|Validation failed|Tool \S+ not found)|needs (task|id)|is not a commit or branch/.test(c.error ?? "");

async function once(s: Scenario): Promise<Record<string, unknown>> {
	const r = rig();
	try {
		mkdirSync(join(r.home, ".pi/agent"), { recursive: true });
		writeFileSync(join(r.home, ".pi/agent/models.json"), JSON.stringify({ providers: { [providerName]: provider } }));
		writeFileSync(join(r.repo, "stats.py"), STATS);
		const git = (...args: string[]) => execFileSync("git", args, { cwd: r.repo });
		git("add", ".");
		git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "stats");
		if (s.slow) {
			mkdirSync(join(r.home, "fake"));
			for (const name of ["codex", "claude", "agy", "kiro-cli", "pi"]) {
				rmSync(join(r.home, "bin", name));
				symlinkSync(join(root, "tests/fake/provider.sh"), join(r.home, "fake", name));
				const wrapper = `#!/bin/sh\nme=\${0##*/}\ncase "$me $*" in "codex exec"*|"claude -p"*|"agy --input"*|"pi --mode json"*) sleep 6 ;; esac\nexec "$HOME/fake/$me" "$@"\n`;
				writeFileSync(join(r.home, "bin", name), wrapper);
				chmodSync(join(r.home, "bin", name), 0o755);
			}
		}
		s.setup?.(r.home, r.repo);
		const started = Date.now();
		const session = launch(r.repo, ["--model", `${providerName}/${modelId}`, "-e", "builtin:tool-search"]);
		try {
			session.send({ id: "1", type: "prompt", message: s.prompt });
			// Settled: a turn ended and nothing came for a while; a result may start another.
			const quiet = s.async ? 30_000 : 3_000;
			let length = -1;
			let since = Date.now();
			while (Date.now() - started < 300_000) {
				await new Promise((done) => setTimeout(done, 500));
				if (session.seen.out.length !== length) [length, since] = [session.seen.out.length, Date.now()];
				const ends = session.seen.out.match(/"type":"agent_end"/g)?.length ?? 0;
				const starts = session.seen.out.match(/"type":"agent_start"/g)?.length ?? 0;
				if (ends && ends === starts && Date.now() - since > quiet) break;
			}
			const { calls: all, final } = calls(session.seen.out);
			const seen = new Map<string, number>();
			for (const c of all) seen.set(JSON.stringify([c.name, c.args]), (seen.get(JSON.stringify([c.name, c.args])) ?? 0) + 1);
			const failed = all.findIndex((c) => c.error && c.name === "oms_agents");
			const after = failed < 0 ? [] : all.slice(failed + 1);
			const same = (c: Call) => JSON.stringify([c.name, c.args]) === JSON.stringify([all[failed]?.name, all[failed]?.args]);
			return {
				scenario: s.name,
				seconds: Math.round((Date.now() - started) / 1000),
				calls: all.length,
				right: s.right(all),
				invalid: all.filter(invalid).length,
				unnecessary: all.filter((c) => !s.allowed(c)).length + Math.max(0, all.filter(begun).length - (s.runs ?? Infinity)),
				// Of those runs, started together in one reply, before any of them answered.
				fanout: [...Map.groupBy(all.filter(begun), (c) => c.reply).values()].reduce((n, g) => n + g.length - 1, 0),
				repeated: [...seen.values()].reduce((sum, n) => sum + n - 1, 0),
				wrong: all.filter(s.wrong).length,
				...(s.async ? { async: s.right(all) && !all.some((c) => c.early && polls(c)) } : {}),
				...(s.name === "recovery"
					? {
							recovered:
								failed >= 0 &&
								!after.some(same) &&
								(after.some((c) => c.name === "oms_agents" && !c.error) || /not (installed|available)|isn't (installed|available)|unavailable|missing|could ?n[o']t/i.test(final)),
						}
					: {}),
				final: final.slice(0, 200),
				errors: all.flatMap((c) => (c.error ? [c.error.split("\n", 1)[0]?.slice(0, 120)] : [])),
				tools: all.map((c) => `${c.name}${[c.args.action, c.args.provider].filter(Boolean).map((w) => `:${w}`).join("")}${c.error ? "!" : ""}`).join(" "),
			};
		} finally {
			await session.stop();
		}
	} finally {
		await r.close();
	}
}

const wanted = flags.only?.split(",");
const runs = Number(flags.runs);
const rows: Record<string, unknown>[] = [];
for (const s of scenarios.filter((s) => !wanted || wanted.includes(s.name))) {
	for (let i = 0; i < runs; i++) {
		const row = await once(s);
		rows.push(row);
		console.error(JSON.stringify(row));
	}
}
const of = (name: string) => rows.filter((r) => r.scenario === name);
const sum = (rs: Record<string, unknown>[], key: string) => rs.reduce((n, r) => n + Number(r[key] ?? 0), 0);
const yes = (rs: Record<string, unknown>[], key: string) => `${rs.filter((r) => r[key] === true).length}/${rs.length}`;
console.log(`${flags.model}, ${runs} run(s) each, ${new Date().toISOString().slice(0, 10)}`);
console.log("| | Right tool | Calls | Invalid arguments | Unnecessary | of them agents at once | Repeated | Wrong actions | Async | Recovered | Seconds |");
console.log("|---|---|---|---|---|---|---|---|---|---|---|");
for (const name of new Set(rows.map((r) => String(r.scenario)))) {
	const rs = of(name);
	const maybe = (key: string) => (rs.some((r) => key in r) ? yes(rs, key) : "");
	const seconds = rs.map((r) => r.seconds).join(", ");
	console.log(`| ${name} | ${yes(rs, "right")} | ${sum(rs, "calls")} | ${sum(rs, "invalid")} | ${sum(rs, "unnecessary")} | ${sum(rs, "fanout")} | ${sum(rs, "repeated")} | ${sum(rs, "wrong")} | ${maybe("async")} | ${maybe("recovered")} | ${seconds} |`);
}
