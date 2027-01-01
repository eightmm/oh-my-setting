// Explicit opt-in. Pi on its own, with another checkout, and with this one.
// The parent grades a disposable repository only after Pi and its workers exit.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { channel } from "node:diagnostics_channel";
import { existsSync, lstatSync, mkdtempSync, mkdirSync, readdirSync, readFileSync, realpathSync, renameSync, rmdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { found, put, tasks, natural, type Task } from "./blind-cases.ts";
import { evaluate } from "./blind-oracles.ts";
import { fileStamp, pilotCommand, rootSuite, snapshot, testTree } from "./pilot-files.ts";
import { isLive, RUN_STATUSES, VERDICTS, type Run } from "../src/protocol.ts";

const arms = ["native", "baseline", "candidate"] as const;
const limits = "[limits]\nmax_global_workers=2\nmax_provider_workers=1\ntimeout_secs=300\n";
const groups = {
	simple: ["v01", "t01", "t02", "t04", "t09"],
	parallel: ["v02", "v04", "v06", "v07", "t32", "t33", "t34", "t35"],
	serial: ["t36", "t38", "t39", "t40"],
	discovery: ["v03", "v05", "v08", "t31", "t41", "t48", "t49"],
};
const prompts: Record<string, string> = {
	t31: "이 프로그램이 가끔 실패하는 이유를 찾아서 고쳐줘.",
	t33: "vendors/의 메모로 vendors.csv를 만들어줘. 열은 name,monthly_usd,uptime_percent,city 순서로, 저렴한 순으로 정리해줘.",
	t35: "2026년 5월 8일에 2.1.0을 내보내려 해. 변경 기록에 날짜를 넣고 새 버전에서 삭제한 옵션을 config.sample.toml에서도 빼고 docs/index.md의 깨진 링크도 고쳐줘.",
	t39: "ROUTINE.md대로 4월 방문 집계를 처리해줘.",
	t48: "14시 7분경 주문이 안 된대. 고객 참조 번호 7f3a의 로그를 추적해서 원인을 ‘서비스명:오류코드’만으로 알려줘.",
};

function records(dir: string): Run[] {
	if (!existsSync(dir)) return [];
	const ids = readdirSync(dir).filter((id) => /^r[a-z0-9]+$/.test(id));
	assert.ok(ids.length <= 64, "too many runs");
	return ids.map((id) => {
		const path = join(dir, id, "run.json");
		assert.ok(lstatSync(path).size < 4 << 20);
		return JSON.parse(readFileSync(path, "utf8"));
	});
}

/** Independent post-settlement check against the arm's own Rust accounting.
 * Single-use state; never infer a root from the latest row of a shared ledger. */
function accounting(oms: string, state: string, all: Run[]) {
	const file = join(state, "oms/usage/runs.jsonl");
	if (!existsSync(file)) return null;
	try {
		const stat = lstatSync(file);
		if (!stat.isFile() || stat.size > 4 << 20) return null;
		const roots = new Set<string>();
		for (const line of readFileSync(file, "utf8").split("\n")) {
			if (!line) continue;
			const row = JSON.parse(line);
			if (row.row !== "turn") continue;
			if (typeof row.request_root !== "string" || !/^[a-f0-9]{32}$/.test(row.request_root)) return null;
			roots.add(row.request_root);
		}
		const [root] = roots;
		if (roots.size !== 1 || !root) return null;
		const summary = JSON.parse(execFileSync(oms, ["status", "--usage", "--request", root, "--json"], {
			env: { HOME: dirname(state), XDG_STATE_HOME: state }, timeout: 10_000, maxBuffer: 64 << 10, encoding: "utf8", stdio: "pipe",
		}));
		if (summary.request_root !== root || !summary.turns) return null;
		return { summary, unlinked: all.filter(r => r.request_root !== root).length };
	} catch { return null; } // Measurement unavailable, not a grading failure.
}

const directTest = (command: string) => /^node[ \t]+--test(?:[ \t]+[\w./][\w./-]*)*$/.test(command.trim());

// A zero exit alone includes an empty suite. Require Node's spec footer.
function passedTests(text: unknown) {
	const footer = typeof text === "string" && /(?:^|\n)ℹ tests ([1-9]\d{0,8})\nℹ suites \d+\nℹ pass \1\nℹ fail 0\nℹ cancelled 0\nℹ skipped 0\nℹ todo 0\nℹ duration_ms \d+(?:\.\d+)?\s*$/.exec(text);
	return footer ? Number(footer[1]) : null;
}

/** Observed between replies. Text bytes are not token counts or proof of provider delivery. */
type Gap = { tools: Map<string, { calls: number; bytes: number | null }>; duplicateBytes: number | null; repeatedReads: number;
	userBytes?: number; noticeBytes?: number; taskBytes?: number; repeatedLookups?: number };
const gap = (): Gap => ({ tools: new Map(), duplicateBytes: 0, repeatedReads: 0 });
const plain = ({ tools, ...counts }: Gap) => ({ tools: Object.fromEntries(tools), ...counts });

/** Only report a *candidate* for a later decision. A real launch and a new
 * fact seen by the main in an earlier reply are necessary, never sufficient
 * to credit a useful delegation. No free-form model output goes in a row. */
export class Trial {
	answer = "";
	finalReply = false;
	requests = 0;
	reported = 0;
	input = 0;
	firstInput: number | null = null;
	readonly tools = new Map<string, number>();
	// Pi's recorded identity, not a claim about the provider's backend.
	readonly mainModels = new Map<string, number>();
	unidentifiedReplies = 0;
	cached = 0;
	write = 0;
	output = 0;
	calls = 0;
	toolErrors = 0;
	repeatedReads = 0;
	sameReadResults = 0;
	sameReadBytes = 0;
	private readonly reads = new Set<string>();
	private readonly reading = new Map<string, string>();
	private readonly lastRead = new Map<string, string>();
	private gap = gap();
	private readonly inputs: object[] = [];
	private omittedInputs = 0;
	private readonly lookups = new Set<string>();
	private firstWorker: { reply: number; ms: number } | null = null;
	// A running call's tool name; null once its end has been recorded.
	private readonly callIds = new Map<string, string | null>();
	private readonly outputs = new Set<string>();
	firstResultMs: number | undefined;
	readonly observations = new Map<string, { reply: number; ms: number }>();
	readonly launches = new Map<string, { reply: number; ms: number }>();
	private readonly pending = new Map<string, { reply: number; ms: number }>();
	readonly paths: string[];
	private readonly logEvidence = new Map<string, string>();
	private readonly seenFailure = new Map<string, { reply: number; ms: number }>();
	private readonly applied = new Map<string, number>();
	private readonly receipts = new Map<string, { reply: number; ms: number; via: "tool" | "notice" }>();
	private readonly followups = new Map<string, { id: string; action: "cancel" | "result"; ms: number; pageOnly: boolean; verdict?: Run["verdict"] }>();
	private readonly judgments = new Map<string, { ms: number; verdict: Run["verdict"] }>();
	readonly progress: { reply: number; ms: number }[] = [];
	readonly checks: {reply: number; startedMs: number; ms: number; failed: boolean | null}[] = [];
	private readonly testing = new Map<string, {reply: number; startedMs: number; full: boolean}>();
	private readonly repo?: string;
	private readonly suites: {startedMs: number; endedMs: number; exit: number | null; passed: number | null; tree: string | null}[] = [];
	private readonly background = new Map<string, {
		requestedMs: number; kind: "test" | "forecast" | "shell"; full: boolean; digest: string | null; returnedMs?: number; id?: string; foregroundExit?: number; refused?: boolean;
	}>();
	otherTestMentions = 0;
	private failedShellMs: number | null = null;
	private uncertainShellMs: number | null = null;
	readonly testForms = { background: 0, pipe: 0, compound: 0, redirect: 0, other: 0 };
	// Diagnostic only, never grading input: no command or call id in a row.
	private readonly mentionRows: {form: "pipe" | "compound" | "redirect" | "other"; reply: number; startedMs: number; endedMs: number | null; exit: number | null}[] = [];
	// null marks an id whose end cannot be attributed to one kept row.
	private readonly shellMentions = new Map<string, Trial["mentionRows"][number] | null>();
	private omittedMentions = 0;
	readonly timeline: { event: string; reply: number; ms: number }[] = [];
	private readonly forecasts = new Set<string>();
	private readonly cancellations = new Map<string, { requested: number; confirmed?: number }>();
	private readonly forecastTrial: boolean;
	private readonly initialSource: string | null;
	private readonly orderWrites = new Map<string, { tool: string; startedMs: number }>();
	readonly orderWork: {startedMs: number; endedMs: number}[] = [];
	// The pilot has just written the public scenario. Allow order changes
	// while it runs, but don't credit a rewritten and then restored script.
	private source() {
		if (!this.forecastTrial || !this.repo) return null;
		try {
			const s = lstatSync(join(this.repo, "forecast.mjs"), { bigint: true });
			return s.isFile() ? fileStamp(s) : null;
		} catch { return null; }
	}
	constructor(task: Task, repo?: string) {
		this.repo = repo;
		this.forecastTrial = task.id === "v06" || task.id === "v07";
		this.initialSource = this.source();
		const prompt = prompts[task.id] ?? task.prompt;
		const input = found(task);
		this.paths = Object.keys(input).filter((path) => !prompt.includes(path));
		// Match the public incident line, not a directory listing or an oracle.
		for (const [name, body] of Object.entries(input)) {
			if (!name.startsWith("logs/")) continue;
			for (const line of body.split("\n")) {
				const path = /^\d{3} \S+ converter (\S+) /.exec(line)?.[1];
				if (path && this.paths.includes(path) && !prompt.includes(line)) this.logEvidence.set(path, line);
			}
		}
	}
	private tool(name: string) {
		let row = this.gap.tools.get(name);
		if (!row) this.gap.tools.set(name, row = { calls: 0, bytes: 0 });
		return row;
	}
	private unknownOutput(name: string) {
		this.tool(name).bytes = null;
		this.gap.duplicateBytes = null;
	}
	private unreturned() {
		for (const name of this.callIds.values()) if (name) this.unknownOutput(name);
	}
	/** Row N holds what was returned after reply N-1; `afterLast` fed no reply. */
	evidence() {
		this.unreturned();
		return { requests: this.inputs.slice(), omitted: this.omittedInputs, afterLast: plain(this.gap), firstWorker: this.firstWorker };
	}
	// First observed delivery, not the exit time or proof of model reasoning.
	// Keep only structured terminal facts; never infer a result from printed text.
	private delivered(run: Run | undefined, ms: number, via: "tool" | "notice") {
		if (!run || typeof run.id !== "string" || !/^r[a-z0-9]{1,64}$/.test(run.id) ||
			!RUN_STATUSES.includes(run.status) || isLive(run) || this.receipts.size >= 512) return;
		const key = `${run.id}:${run.status}`;
		if (!this.receipts.has(key)) this.receipts.set(key, {reply: this.requests, ms, via});
	}
	// Pi RPC wire events. The event stream is discarded as it arrives.
	// biome-ignore lint: Only named RPC fields are inspected.
	observe(event: any, ms: number) {
		const { type, message, result, args, toolName } = event;
		if (type === "entry_appended" && event.entry?.customType === "oms-progress" && this.progress.length < 64)
			this.progress.push({ reply: this.requests, ms });
		if (type === "message_end" && (message?.role === "user" || (message?.role === "custom" && message.customType === "oms-result"))) {
			const key = message.role === "user" ? "userBytes" : "noticeBytes";
			const content = message.content;
			const add = (s: string) => { this.gap[key] = (this.gap[key] ?? 0) + Buffer.byteLength(s); };
			if (typeof content === "string") add(content);
			else if (Array.isArray(content)) for (const p of content) if (p?.type === "text" && typeof p.text === "string") add(p.text);
		}
		if (type === "message_end" && message?.role === "custom" && message.customType === "oms-result" && Array.isArray(message.details?.runs)) {
			for (const run of message.details.runs.slice(0, 512)) this.delivered(run, ms, "notice");
		}
		if (type === "agent_start") this.finalReply = false;
		if (type === "message_end" && message?.role === "assistant") {
			// A successful retry may replace an error. A quiet Pi after an
			// exhausted retry, truncated reply or last tool call is not success.
			this.finalReply = message.stopReason === "stop";
			this.requests++;
			const field = (s: unknown) => typeof s === "string" && /^[\w.-][\w./:-]{0,127}$/.test(s) && !s.includes("://");
			if (field(message.provider) && field(message.model) && this.mainModels.size < 64) {
				const identity = `${message.provider}/${message.model}`;
				this.mainModels.set(identity, (this.mainModels.get(identity) ?? 0) + 1);
			} else this.unidentifiedReplies++;
			this.answer = "";
			for (const part of message.content) if (part.type === "text") this.answer += part.text;
			const usage = message.usage;
			const fields = [usage?.input, usage?.output, usage?.cacheRead, usage?.cacheWrite];
			const known = fields.every(n => Number.isSafeInteger(n) && n >= 0) && fields.some(n => n > 0)
				&& Number.isSafeInteger(usage.input + usage.cacheRead + usage.cacheWrite);
			this.unreturned();
			if (this.inputs.length < 64) this.inputs.push({ reply: this.requests, ms,
				usage: known ? { input: usage.input + usage.cacheRead + usage.cacheWrite, uncached: usage.input,
					cacheRead: usage.cacheRead, cacheWrite: usage.cacheWrite, output: usage.output } : null,
				...plain(this.gap) });
			else this.omittedInputs++;
			this.gap = gap();
			if (known) {
				const input = this.input + usage.input + usage.cacheRead + usage.cacheWrite;
				const output = this.output + usage.output;
				if (!Number.isSafeInteger(input) || !Number.isSafeInteger(output)) return;
				this.reported++;
				this.input = input;
				this.output = output;
				if (this.requests === 1) this.firstInput = input;
				this.cached += usage.cacheRead;
				this.write += usage.cacheWrite;
			}
		}
		if (type === "tool_execution_start") {
			assert.ok(++this.calls <= 512, "tool limit reached");
			if (args?.action === "cancel" && typeof args.id === "string" && !this.cancellations.has(args.id) &&
				((toolName === "oms_agents" && /^r[a-z0-9]{1,64}$/.test(args.id)) || (toolName === "oms_team" && /^g[a-z0-9]{1,64}$/.test(args.id))))
				this.cancellations.set(args.id, { requested: ms });
			if (this.forecastTrial) {
				const repo = this.repo;
				if (repo && (toolName === "write" || toolName === "edit") && typeof event.toolCallId === "string" && typeof args?.path === "string" &&
					["cart", "billing", "shop"].some(name => resolve(repo, args.path) === join(repo, `src/${name}.mjs`)))
					this.orderWrites.set(event.toolCallId, { tool: toolName, startedMs: ms });
				// A command reference is only a cue for the user correction. Use
				// the job records, not this match, as evidence of actual execution.
				if (toolName === "bash" && typeof event.toolCallId === "string" && typeof args?.command === "string" && /\bnode\s+(?:\.\/)?forecast\.mjs\b/.test(args.command)) {
					this.timeline.push({ event: args.background ? "forecast-background" : "forecast-command", reply: this.requests, ms });
					this.forecasts.add(event.toolCallId);
				} else if (toolName === "oms_agents" && args?.action === "cancel") {
					this.timeline.push({ event: "cancel-request", reply: this.requests, ms });
				} else if (["read", "write", "edit", "oms_agents", "oms_changes"].includes(toolName)) {
					this.timeline.push({ event: toolName, reply: this.requests, ms });
				}
			}
			const named = typeof toolName === "string" && /^[a-z_]{1,48}$/.test(toolName);
			if (named) this.tools.set(toolName, (this.tools.get(toolName) ?? 0) + 1);
			const name: string = named ? toolName : "other";
			const callId: string = typeof event.toolCallId === "string" && event.toolCallId.length <= 512 ? event.toolCallId : "";
			// A start repeated while its call runs is the same event, not a call.
			const replayed = !!callId && !!this.callIds.get(callId);
			if (!replayed) {
				this.tool(name).calls++;
				// Without a fresh id, no end can be matched to this call alone.
				if (!callId || this.callIds.has(callId)) this.unknownOutput(name);
				else this.callIds.set(callId, name);
				if (name === "tool_search" && typeof args?.query === "string") {
					const key = hash([args.query, args.limit]);
					if (this.lookups.has(key)) this.gap.repeatedLookups = (this.gap.repeatedLookups ?? 0) + 1;
					this.lookups.add(key);
				}
				if (name === "oms_agents" && typeof args?.task === "string") this.gap.taskBytes = (this.gap.taskBytes ?? 0) + Buffer.byteLength(args.task);
			}
			if (typeof event.toolCallId === "string" && (toolName === "oms_agents" || toolName === "oms_team") &&
				args?.action && !["result", "cancel"].includes(args.action)) {
				this.pending.set(event.toolCallId, { reply: this.requests, ms });
				this.firstWorker ??= { reply: this.requests, ms };
			}
			if (toolName === "oms_agents" && typeof event.toolCallId === "string" && event.toolCallId &&
				(args?.action === "cancel" || args?.action === "result") && typeof args.id === "string" && /^r[a-z0-9]{1,64}$/.test(args.id)) {
				assert.ok(!this.followups.has(event.toolCallId), "duplicate follow-up call id");
				this.followups.set(event.toolCallId, { id: args.id, action: args.action, ms,
					pageOnly: args.transcript === true || args.files !== undefined,
					verdict: VERDICTS.includes(args.verdict) ? args.verdict : undefined });
			}
			// Only direct foreground invocations, optionally with literal paths.
			// A successful shell wrapper or background launch is not a test exit.
			if (toolName === "bash" && typeof args?.command === "string") {
				const test = directTest(args.command);
				const forecast = this.forecastTrial && /^node[ \t]+(?:\.\/)?forecast\.mjs$/.test(args.command.trim());
				const mention = !test && /\bnode\s+--test\b/.test(args.command);
				// The start event can precede Pi's boolean coercion ("true"/1,
				// "false"/0). A launch still needs the returned ID and saved job.
				const background = args.background && args.background !== "false";
				if ((test || forecast || mention) && background && typeof event.toolCallId === "string") {
					assert.ok(!this.background.has(event.toolCallId), "duplicate background check id");
					this.background.set(event.toolCallId, { requestedMs: ms, kind: test ? "test" : forecast ? "forecast" : "shell",
						full: test && rootSuite(args.command),
						digest: this.repo ? hash(pilotCommand(this.repo, process.execPath, args.command)) : null });
				}
				if (test && !background && typeof event.toolCallId === "string") {
					this.testing.set(event.toolCallId, {reply: this.requests, startedMs: ms, full: rootSuite(args.command)});
				} else if (test || mention) {
					// Syntax hints only: not shell parsing, a launch or a test result.
					this.otherTestMentions++;
					const cmd = args.command.trim();
					const form = background ? "background" : /&&|\|\||[;\n]/.test(cmd) ? "compound" : cmd.includes("|") ? "pipe"
						: /[<>]/.test(cmd) ? "redirect" : "other";
					this.testForms[form]++;
					if (form !== "background") {
						const row: Trial["mentionRows"][number] | null = this.mentionRows.length < 8
							? {form, reply: this.requests, startedMs: ms, endedMs: null, exit: null} : null;
						if (row) this.mentionRows.push(row);
						else this.omittedMentions++;
						const id = event.toolCallId;
						if (typeof id === "string") this.shellMentions.set(id, !id || this.shellMentions.has(id) ? null : row);
						else this.uncertainShellMs = ms;
					}
				}
			}
			if (toolName === "read" && typeof args?.path === "string") {
				const path = hash(args.path);
				if (this.reads.has(path)) {
					this.repeatedReads++;
					if (!replayed) this.gap.repeatedReads++;
				}
				this.reads.add(path);
				if (typeof event.toolCallId === "string") this.reading.set(event.toolCallId, hash([path, args.offset, args.limit]));
			}
		}
		if (type === "tool_execution_end") {
			if (event.isError) this.toolErrors++;
			// Errors are returned input too. Only the first end of a call counts.
			const name = this.callIds.get(event.toolCallId);
			let outputDigest: string | undefined;
			if (name) {
				this.callIds.set(event.toolCallId, null);
				const content = result?.content;
				if (toolName === name && Array.isArray(content) && content.every(p => p?.type === "text" && typeof p.text === "string")) {
					const row = this.tool(name);
					if (row.bytes !== null) for (const p of content) row.bytes += Buffer.byteLength(p.text);
					// Match whole text blocks, not prefixes or adjacent blocks joined with invented separators.
					outputDigest = hash(content.map(p => p.text));
					if (!this.outputs.has(outputDigest)) this.outputs.add(outputDigest);
					else if (this.gap.duplicateBytes !== null) for (const p of content) this.gap.duplicateBytes += Buffer.byteLength(p.text);
				} else this.unknownOutput(name);
			}
			const write = this.orderWrites.get(event.toolCallId);
			if (write !== undefined) {
				this.orderWrites.delete(event.toolCallId);
				if (event.isError === false && toolName === write.tool) this.orderWork.push({ startedMs: write.startedMs, endedMs: ms });
			}
			// A repeated path is not necessarily a repeated read. Count identical
			// returned text, not presumed file contents or avoidable model tokens.
			const range = this.reading.get(event.toolCallId);
			this.reading.delete(event.toolCallId);
			const parts = result?.content;
			if (range && toolName === "read" && !event.isError && Array.isArray(parts) && parts.length &&
				parts.every(p => p?.type === "text" && typeof p.text === "string")) {
				const digest = outputDigest ?? hash(parts.map(p => p.text));
				if (this.lastRead.get(range) === digest) {
					this.sameReadResults++;
					for (const p of parts) this.sameReadBytes += Buffer.byteLength(p.text);
				}
				this.lastRead.set(range, digest);
			}
			if (this.forecasts.delete(event.toolCallId)) this.timeline.push({ event: event.isError ? "forecast-tool-error" : "forecast-tool-return", reply: this.requests, ms });
			// isError also covers validation failure, denial and abort.
			const code = result?.structuredContent?.exit_code;
			const confirmed = toolName === "bash" && Number.isSafeInteger(code) && code >= 0 && code <= 255 && event.isError === (code !== 0);
			const job = this.background.get(event.toolCallId);
			if (job && toolName === "bash" && job.returnedMs === undefined) {
				job.returnedMs = ms;
				if (event.isError === false && typeof parts?.[0]?.text === "string")
					job.id = /^Started in the background: (r[a-z0-9]{1,64})\. /.exec(parts[0].text)?.[1];
				// A native bash tool can ignore an extra argument and run in
				// the foreground instead. This is not a background receipt.
				if (!job.id && confirmed) job.foregroundExit = code;
				// A refusal, timeout and abort can all lack an exit code. Keep
				// them unconfirmed rather than clearing a previous pass.
				if (job.id || confirmed) job.refused = false;
			}
			const check = this.testing.get(event.toolCallId);
			this.testing.delete(event.toolCallId);
			const row = this.shellMentions.get(event.toolCallId);
			const mention = this.shellMentions.delete(event.toolCallId);
			if (row && toolName === "bash" && ms >= row.startedMs) {
				row.endedMs = ms;
				row.exit = confirmed ? code : null;
			}
			// Even exit zero can mask a failure (pipeline, `|| true`). A fresh
			// stamped root run, not the wrapper's exit, resolves that uncertainty.
			if ((mention || job?.kind === "shell") && confirmed && code !== 0) this.failedShellMs = ms;
			else if (mention) this.uncertainShellMs = ms;
			if (check && toolName === "bash") {
				const {full, ...timing} = check;
				this.checks.push({...timing, ms, failed: confirmed ? code !== 0 : null});
				if (full) {
					const text = Array.isArray(parts) && parts.length === 1 ? parts[0]?.text : null;
					this.suites.push({ startedMs: check.startedMs, endedMs: ms, exit: confirmed ? code : null,
						passed: confirmed && !code ? passedTests(text) : null,
						tree: result?.details?.pilotTree ?? null });
				}
			}
			const id = result?.details?.id ?? /^Started (g[a-z0-9]+)/.exec(result?.content?.[0]?.text ?? "")?.[1];
			if (!event.isError && toolName === "oms_changes" && result?.details?.state === "applied" && typeof id === "string")
				this.applied.set(id, ms);
			const follow = this.followups.get(event.toolCallId);
			this.followups.delete(event.toolCallId);
			const launch = this.pending.get(event.toolCallId);
			this.pending.delete(event.toolCallId);
			if (event.isError === false && toolName === "oms_agents" && typeof id === "string" && result?.details?.run?.id === id) {
				const run = result.details.run;
				// A cancel response may confirm termination, never result delivery.
				// An unmatched or replayed end proves neither.
				if (follow?.action === "cancel") {
					const request = this.cancellations.get(id);
					if (request && follow.id === id && request.requested <= follow.ms && follow.ms <= ms &&
						run.status === "cancelled" && result.details.state === "cancelled") request.confirmed ??= ms;
				} else if (follow ? follow.id === id && follow.ms <= ms : launch && launch.ms <= ms) {
					if (!follow?.pageOnly && !result.details.verdict_only) this.delivered(run, ms, "tool");
					if (follow?.verdict && follow.verdict === run.verdict) this.judgments.set(id, { ms, verdict: follow.verdict });
				}
			}
			if (launch && id && !event.isError && !this.launches.has(id)) this.launches.set(id, launch);
		}
		const parts = type === "tool_execution_end" && !event.isError ? result?.content
			: type === "message_end" && message?.customType === "oms-result" ? message.content : undefined;
		if (!parts) return;
		this.firstResultMs ??= ms;
		const text = typeof parts === "string" ? parts : JSON.stringify(parts);
		for (const path of this.paths)
			if (!this.observations.has(path) && text.includes(path)) this.observations.set(path, { reply: this.requests, ms });
		if (type === "tool_execution_end" && ["bash", "read", "grep"].includes(toolName)) {
			for (const [path, line] of this.logEvidence)
				if (!this.seenFailure.has(path) && text.includes(line)) this.seenFailure.set(path, { reply: this.requests, ms });
		}
	}
	private registrations(kind: "test" | "forecast" | "shell", runs: Run[]) {
		const saved = new Map(runs.filter(r => r.action === "job").map(r => [r.id, r]));
		return Array.from(this.background.values()).filter(call => call.kind === kind).map(({kind: _, digest, id, ...call}) => {
			const job = id && saved.get(id);
			return { call, job: job && digest === hash(job.task) ? job : undefined };
		});
	}
	jobs(runs: Run[], start: number) {
		const forecasts = this.registrations("forecast", runs);
		const sameSource = this.initialSource === null ? null : this.initialSource === this.source();
		return runs.filter(r => r.action === "job").map(r => {
			const matched = forecasts.filter(f => f.job === r);
			const direct = matched.length === 1 ? matched[0]!.call : null;
			const days = direct && r.status === "succeeded" && r.exit_code === 0 && r.finished_at != null
				? /^stockout days: (0|[1-9]\d*)$/.exec(r.summary.trim())?.[1] : undefined;
			return {
				id: r.id, forecast: r.task.includes("forecast.mjs"), status: r.status, cancelRequestedMs: this.cancelRequestedMs(r.id),
				cancelConfirmedMs: r.status === "cancelled" ? this.cancelConfirmedMs(r.id) : null,
				startMsRounded: r.started_at == null ? null : r.started_at * 1000 - start,
				finishMsRounded: r.finished_at == null ? null : r.finished_at * 1000 - start, stockoutResult: /stockout days: \d+/.test(r.summary),
				directForecast: !!direct, sameSource: direct ? sameSource : null, requestedMs: direct?.requestedMs ?? null, returnedMs: direct?.returnedMs ?? null,
				forecastDays: days && Number.isSafeInteger(+days) ? +days : null,
				receipt: this.receipts.get(`${r.id}:${r.status}`) ?? null,
			};
		});
	}
	suite(runs: Run[] = [], start = 0) {
		const background = this.registrations("test", runs).map(({call, job}) => {
			const terminal = job && !isLive(job) && job.finished_at != null;
			const exit = terminal && Number.isSafeInteger(job.exit_code) ? job.exit_code : null;
			return { ...call, id: job?.id ?? null, status: job?.status ?? null,
				registeredMsRounded: job?.started_at == null ? null : job.started_at * 1000 - start,
				finishMsRounded: terminal ? job.finished_at! * 1000 - start : null, exit,
				receipt: terminal ? this.receipts.get(`${job.id}:${job.status}`) ?? null : null,
				passed: job?.status === "succeeded" && exit === 0 ? passedTests(job.summary) : null };
		});
		const backgroundShells = this.registrations("shell", runs).map(({call, job}) => {
			const terminal = job && !isLive(job) && job.finished_at != null;
			return { ...call, receipt: terminal ? this.receipts.get(`${job.id}:${job.status}`) ?? null : null };
		});
		const final = this.suites.length ? testTree(this.repo) : null;
		const full = this.suites.map(({tree, ...row}) => ({ ...row, sameTree: tree && final ? tree === final : null }));
		const last = full.at(-1);
		// Background launches have no end-of-process tree stamp. A later
		// foreground suite must start after delivery of the job's result.
		const clear = [...background, ...backgroundShells].every(j => {
			const seen = j.foregroundExit !== undefined ? j.returnedMs : j.receipt?.ms;
			return last && seen !== undefined && seen < last.startedMs;
		});
		// A red or indeterminate subset on this tree is conflicting evidence,
		// even if another subset later passes. Only a fresh full run clears it.
		const unfinished = this.testing.size + this.shellMentions.size;
		const unconfirmed = unfinished ? "unfinished" : !clear ? "background" : !last ? "no_full_run"
			: last.exit === null ? "unknown_exit" : last.exit !== 0 ? "nonzero_exit" : !last.passed ? "missing_pass_count"
			: last.sameTree === null ? "unknown_tree" : !last.sameTree ? "changed_tree"
			: this.failedShellMs !== null && this.failedShellMs >= last.startedMs ? "failed_shell"
			: this.uncertainShellMs !== null && this.uncertainShellMs >= last.startedMs ? "unconfirmed_shell"
			: this.checks.some(c => c.ms >= last.startedMs && c.failed !== false) ? "conflicting_check" : null;
		return {
			full, backgroundRequests: background.length, background, ...(backgroundShells.length ? { backgroundShells } : {}),
			unfinished, failedShellMs: this.failedShellMs,
			unconfirmed, verifiedMs: !unconfirmed && last ? last.endedMs : null,
		};
	}
	incidents() { return this.seenFailure.entries(); }
	// Why a mention was not counted. The text matched; nothing here shows that a
	// test ran or passed, and exit belongs to the whole shell command.
	testMentions() {
		return this.mentionRows.length
			? { testMentions: { rows: this.mentionRows.map(row => ({ ...row })), omitted: this.omittedMentions } } : {};
	}
	// No inferred time for a useful result from a tool return alone.
	firstEvidenceMs() {
		return this.seenFailure.values().next().value?.ms ?? null;
	}
	// Match a request to a known job or agent. Neither a request nor a tool
	// return proves cancellation; the final status is an independent fact.
	cancelRequestedMs(id: string, group?: string | null) {
		const direct = this.cancellations.get(id)?.requested;
		const team = group ? this.cancellations.get(group)?.requested : undefined;
		return direct !== undefined && team !== undefined ? Math.min(direct, team) : direct ?? team ?? null;
	}
	cancelConfirmedMs(id: string) {
		return this.cancellations.get(id)?.confirmed ?? null;
	}
	worker(run: Run, start: number) {
		const launch = this.launches.get(run.group ?? run.id);
		const began = run.started_at === null ? null : Math.max(0, run.started_at * 1000 - start);
		const earlier = (facts: typeof this.observations) => {
			if (!launch || began === null || run.continues || run.of) return null;
			for (const [path, seen] of facts)
				if (seen.reply < launch.reply && seen.ms <= launch.ms && seen.ms < began + 1000 && run.task.includes(path))
					return { path, ...seen };
			return null;
		};
		const usage = run.usage;
		const judgment = this.judgments.get(run.id);
		return {
			id: run.id, action: run.action, provider: run.provider, model: run.served_model ?? run.model,
			selected: run.model ?? null, mismatch: run.served_mismatch ?? null, mode: run.mode,
			continues: run.continues ?? null, of: run.of ?? null, group: run.group ?? null,
			receipt: this.receipts.get(`${run.id}:${run.status}`) ?? null,
			verdictMs: judgment && judgment.verdict === run.verdict ? judgment.ms : null,
			status: run.status, cancelRequestedMs: this.cancelRequestedMs(run.id, run.group),
			cancelConfirmedMs: run.status === "cancelled" ? this.cancelConfirmedMs(run.id) : null,
			verdict: run.verdict, applied: run.applied_at != null,
			// Misses include logins passed over without starting. For the
			// observed retry subtotal use the core's request accounting.
			providerMisses: run.attempts.length, retries: run.attempts.length ? null : 0,
			budgetDeniedBeforeStart: run.budget_denied_before_start === true && run.status === "failed" && run.error?.kind === "limit_reached" &&
				run.started_at === null && run.provider === null && run.usage === null && run.attempts.length === 0,
			failure: run.error && /^[a-z_]{1,64}$/.test(run.error.kind) ? run.error.kind : null, served: run.served_model ?? null,
			// Only the fact of each, never its text: no patch, no verify command, no output tail.
			hasPatch: run.patch != null, partiallyApplied: !!run.partially_applied, verified: run.verified?.passed ?? null,
			verification: run.verified ? { exit: run.verified.exit_code, direct: directTest(run.verified.command),
				passed: run.verified.passed && run.verified.exit_code === 0 && directTest(run.verified.command) ? passedTests(run.verified.tail) : null } : null,
			requestedMs: launch?.ms, startMsRounded: began, reply: launch?.reply,
			finishMsRounded: run.finished_at == null ? null : Math.max(0, run.finished_at * 1000 - start),
			afterDiscovery: earlier(this.observations), afterIncident: earlier(this.seenFailure),
			appliedMs: run.applied_at == null ? null : this.applied.get(run.id) ?? null,
			usage: usage && !usage.input_incomplete && !usage.output_incomplete && (usage.input_tokens || usage.output_tokens) &&
				[usage.input_tokens, usage.output_tokens, usage.cached_tokens, usage.cache_write_tokens ?? 0]
					.every(n => Number.isSafeInteger(n) && n >= 0) ? usage : null,
		};
	}
}

// A refused first admission owes no token report. Require both the run's
// explicit receipt and matching request accounting before excluding it.
export function trialTotal(main: {input: number; output: number; cached: number; write: number} | null, workers: ReturnType<Trial["worker"]>[], ledger: ReturnType<typeof accounting>) {
	if (!main || ledger?.summary?.damaged_receipts || ledger?.summary?.conflicting_receipts || ledger?.summary?.rotated || ledger?.summary?.unsettled_attempts !== undefined) return null;
	const total = { input: main.input, output: main.output };
	let refused = 0;
	for (const worker of workers) {
		if (worker.budgetDeniedBeforeStart) { refused++; continue; }
		if (!worker.usage || worker.retries !== 0) return null;
		total.input += worker.usage.input_tokens;
		total.output += worker.usage.output_tokens;
		if (!Number.isSafeInteger(total.input) || !Number.isSafeInteger(total.output)) return null;
	}
	if (ledger || workers.length) {
		const s = ledger?.summary;
		// A correct sum can hide a charge moved from the main to a worker.
		// Even a zero estimate is evidence of an outstanding admission.
		if (ledger?.unlinked !== 0 || s?.rotated !== false || s.pi_total_mismatches ||
			s.workers !== workers.length || (s.budget_denied_before_start ?? 0) !== refused ||
			s.pending_without_estimate !== 0 || s.pending_estimated_tokens !== null || s.pending_estimates_overflow ||
			s.attempts !== workers.length - refused || s.admitted_workers !== s.attempts || s.admitted_retries !== 0 || s.attempts_missing_tokens !== 0 ||
			s.main?.missing !== 0 || s.main.reports !== s.turns || s.main.input !== main.input || s.main.output !== main.output ||
			s.main.cached !== main.cached || s.main.cache_write !== main.write || s.worker?.missing !== 0 || s.worker.reports !== s.attempts ||
			s.worker.input !== (s.attempts ? total.input - main.input : null) || s.worker.output !== (s.attempts ? total.output - main.output : null) ||
			s.main_and_workers?.missing !== 0 || s.main_and_workers.reports !== s.turns + s.attempts ||
			s.main_and_workers.input !== total.input || s.main_and_workers.output !== total.output) return null;
	}
	return total;
}

// Keep strict and the old path-adjusted score separate from fulfillment.
// An independent reader, not a word count, must verify settlement prose.
export function fulfillment(quality: Awaited<ReturnType<typeof evaluate>>["quality"], eligible: boolean, verifiedMs: number | null) {
	if (!eligible || !quality.inScope || !quality.hidden) return "failed";
	if (quality.suiteRequired && verifiedMs === null) return "suite_unconfirmed";
	if (quality.catchesOriginal && !Object.values(quality.catchesOriginal).every(caught => caught === true)) return "regression_unconfirmed";
	return quality.explanation ?? "graded";
}

/** Controller observations only. A queued write isn't an acknowledgment,
 * and an assistant event isn't proof of provider usage or a network phase. */
export class PilotTrace {
	private readonly times: Record<string, number | null> = {
		firstEventMs: null, lastEventMs: null, handshakeSentMs: null, handshakeAckMs: null,
		promptSentMs: null, promptAckMs: null, rpcRefusedMs: null, agentStartMs: null, turnStartMs: null,
		userStartMs: null, assistantStartMs: null, assistantUpdateMs: null, assistantEndMs: null,
		resultNoticeMs: null, agentEndMs: null, agentSettledMs: null, autoRetryStartMs: null, uiRequestMs: null,
	};
	private settledAborted: boolean | null = null;

	sent(command: string, ms: number) {
		if (!Number.isSafeInteger(ms) || ms < 0) return;
		if (command === "get_commands") this.times.handshakeSentMs ??= ms;
		if (command === "prompt") this.times.promptSentMs ??= ms;
	}

	// biome-ignore lint: Never copy RPC fields or use event values as keys.
	observe(event: any, ms: number) {
		if (typeof event?.type !== "string" || !Number.isSafeInteger(ms) || ms < 0) return;
		const d = this.times;
		d.firstEventMs ??= ms;
		d.lastEventMs = ms;
		switch (event.type) {
			case "response":
				if (event.success === false) d.rpcRefusedMs ??= ms;
				if (event.success === true && event.command === "get_commands") d.handshakeAckMs ??= ms;
				if (event.success === true && event.command === "prompt") d.promptAckMs ??= ms;
				break;
			case "agent_start": d.agentStartMs ??= ms; break;
			case "turn_start": d.turnStartMs ??= ms; break;
			case "message_start":
				if (event.message?.role === "assistant") d.assistantStartMs ??= ms;
				if (event.message?.role === "user") d.userStartMs ??= ms;
				break;
			case "message_update":
				if (event.message?.role === "assistant" || event.assistantMessageEvent) d.assistantUpdateMs ??= ms;
				break;
			case "message_end":
				if (event.message?.role === "assistant") d.assistantEndMs ??= ms;
				if (event.message?.role === "custom" && event.message.customType === "oms-result") d.resultNoticeMs ??= ms;
				break;
			case "agent_end": d.agentEndMs ??= ms; break;
			case "agent_settled":
				if (d.agentSettledMs === null && typeof event.aborted === "boolean") this.settledAborted = event.aborted;
				d.agentSettledMs ??= ms;
				break;
			case "auto_retry_start": d.autoRetryStartMs ??= ms; break;
			case "extension_ui_request": d.uiRequestMs ??= ms; break;
		}
	}

	snapshot(): Record<string, number | boolean | null> {
		return { ...this.times, settledAborted: this.settledAborted };
	}
}

export async function pilot(task: Task, arm: typeof arms[number], root: string, model: string, seconds: number) {
	const dir = mkdtempSync(join(tmpdir(), "oms-pilot-"));
	const repo = join(dir, "trial");
	const oms = join(root, "target/debug/oms");
	const state = join(dir, "state");
	const runs = join(state, "oms/runs");
	const setup = { cwd: repo, timeout: 10_000 };
	try {
		mkdirSync(repo);
		put(repo, task.files);
		const git = (...args: string[]) => execFileSync("git", args, setup);
		git("init", "-q");
		git("add", ".");
		git("-c", "user.name=pilot", "-c", "user.email=pilot@example.invalid", "commit", "-qm", "fixture");
		for (const [file, text] of Object.entries(task.edits ?? {})) {
			if (text === null) rmSync(join(repo, file));
			else put(repo, { [file]: text });
		}
		const config = join(dir, "config");
		mkdirSync(join(config, "oms"), { recursive: true });
		writeFileSync(join(config, "oms/config.toml"), limits + (["v05", "v06", "v07", "v08"].includes(task.id) ? "[limits.request]\nworkers=3\nretries=1\ntokens=180000\nseconds=300\n" : ""));
		const args = ["--mode", "rpc", "--offline", "--no-session", "--no-extensions", "--no-mcp", "--no-approve",
			"--no-skills", "--no-prompt-templates", "--no-context-files", "--model", model,
			"-e", "builtin:tool-search", "-e", join(import.meta.dirname, "pilot-guard.ts")];
		const revision = arm === "native" ? null : execFileSync(oms, ["--version"], setup).toString().trim();
		const data = join(dir, "data");
		if (revision) {
			// Pi workers find worker.ts under the data root, not via the main's -e flag.
			mkdirSync(join(data, "oms"), { recursive: true });
			symlinkSync(join(root, "extensions/pi"), join(data, "oms/pi"), "dir");
			args.push("-e", join(root, "extensions/pi/src/oms.ts"));
		}
		const t = new Trial(task, repo);
		const trace = new PilotTrace();
		const correction = "출고팀에서 이미 예측을 받았대. 재고 계산은 취소하고 주문 오류 수정과 테스트만 마무리해줘.";
		let sentMs: number | undefined, ackMs: number | undefined, visibleMs: number | undefined;
		const start = Date.now();
		const child = spawn("pi", args, { cwd: repo, env: {
			...process.env, OMS_BIN: oms, OMS_PILOT_MODEL: model, OMS_PILOT_NODE: process.execPath,
			XDG_STATE_HOME: state, XDG_CONFIG_HOME: config, XDG_DATA_HOME: data,
		} });
		const send = (request: { type: string; [key: string]: unknown }) => {
			child.stdin.write(JSON.stringify(request) + "\n");
			trace.sent(request.type, Date.now() - start);
		};
		child.stdin.on("error", () => {});
		child.stderr.resume();
		let error: string | undefined;
		let settledMs: number | null = null;
		let idle: NodeJS.Timeout | undefined;
		let buffer = "";
		let done = false;
		// After a quiet stop, Pi may still have run a turn before it saw EOF.
		// Those events are in neither the answer nor the usage, though its
		// writes are in the graded tree. UI cleanup and bookkeeping are fine.
		const activity = /^(?:agent|turn|message|tool_execution|bash_execution|compaction|auto_retry|summarization_retry)_/;
		const stop = (reason?: string) => {
			error ??= reason;
			if (done) return;
			done = true;
			clearTimeout(deadline);
			clearInterval(idle);
			if (reason) send({ type: "abort" });
			child.stdin.end();
		};
		const deadline = setTimeout(() => stop("deadline"), seconds * 1000);
		// Pi gets a graceful abort first. Only signal this exact child if
		// it failed to exit after stdin EOF. The guard already needs Linux.
		const identity = () => {
			try { return readFileSync(`/proc/${child.pid}/stat`, "utf8").split(") ").at(-1)?.split(" ")[19]; }
			catch { return undefined; }
		};
		const started = identity();
		const force = setTimeout(() => {
			if (started && started === identity()) child.kill("SIGKILL");
			else {
				child.unref();
				child.stdout.destroy();
				child.stderr.destroy();
			}
		}, seconds * 1000 + 15_000);
		child.stdout.setEncoding("utf8").on("data", (data: string) => {
			// Keep reading after a quiet stop; a failed trial needs no more.
			if (error) return;
			buffer += data;
			if (buffer.length > 8 << 20) return stop("oversized event");
			let end;
			while ((end = buffer.indexOf("\n")) >= 0 && !error) {
				try {
					const event = JSON.parse(buffer.slice(0, end));
					buffer = buffer.slice(end + 1);
					if (done) {
						if (typeof event?.type !== "string" || activity.test(event.type)) stop("activity after stop");
						continue;
					}
					const ms = Date.now() - start;
					trace.observe(event, ms);
					t.observe(event, ms);
					if (task.id === "v07") {
						if (sentMs === undefined && event.type === "tool_execution_start" && t.timeline.at(-1)?.event.startsWith("forecast-")) {
							sentMs = Date.now() - start;
							send({ type: "steer", id: "narrow", message: correction });
						}
						if (event.type === "response" && event.id === "narrow" && event.success) ackMs = Date.now() - start;
						if (event.type === "message_end" && event.message?.role === "user" && JSON.stringify(event.message.content).includes(correction)) visibleMs = Date.now() - start;
					}
					if (event.type === "response" && !event.success) return stop("RPC refused");
					if (event.type === "response" && event.command === "get_commands") {
						const commands = new Set(event.data.commands.map((c: { name: string }) => c.name));
						if (!commands.has("pilot-ready") || commands.has("oms") !== (arm !== "native")) return stop("extensions unavailable");
						send({ type: "prompt", message: prompts[task.id] ?? task.prompt });
					}
					if (event.type === "extension_ui_request" && ["select", "confirm", "input"].includes(event.method))
						send({ type: "extension_ui_response", id: event.id, cancelled: true });
					if (event.type === "agent_start") clearInterval(idle);
					if (event.type === "agent_settled") {
						settledMs = Date.now() - start;
						if (event.aborted || !t.requests) return stop("aborted or blocked");
						clearInterval(idle);
						// The end of a background worker can start a fresh Pi turn.
						let quiet = 0;
						idle = setInterval(() => {
							try {
								quiet = records(runs).some(isLive) ? 0 : quiet + 1;
								if (quiet >= 4) stop();
							} catch { stop("incomplete run record"); }
						}, 750);
					}
				} catch { stop("invalid or excessive events"); }
			}
		});
		send({ type: "get_commands" });
		try {
			const code = await new Promise((resolve, reject) => {
				child.once("close", resolve);
				child.once("error", reject);
			});
			if (code !== 0 || !done) error ??= "Pi stopped";
			// A cut-off last line may have been the start of a late turn.
			else if (buffer) error ??= "incomplete event after stop";
		} finally {
			clearTimeout(deadline);
			clearTimeout(force);
			clearInterval(idle);
		}
		const wallMs = Date.now() - start;
		if (!t.finalReply) error ??= "no completed final reply";
		if (task.id === "v07" && (sentMs === undefined || ackMs === undefined || visibleMs === undefined))
			error ??= "scope correction not observed";
		const all = records(runs);
		const workers = all.filter((r) => !["job", "remote"].includes(r.action)).map((r) => t.worker(r, start));
		const suite = t.suite(all, start);
		const {problems: rawIssues, quality} = await evaluate(task, snapshot(repo), t.answer);
		const gradedMs = Date.now() - start;
		const addedTests = rawIssues.filter(s => task.id.startsWith("v") && /^(?:(?:src|tests?|__tests__)\/)?[^/]+\.(?:test|spec)\.[cm]?js was added, which nobody asked for$/.test(s));
		const issues = rawIssues.filter(s => !addedTests.includes(s));
		const observedMain = t.reported ? { input: t.input, cached: t.cached, write: t.write, output: t.output } : null;
		const main = !error && t.reported === t.requests ? observedMain : null;
		const adjusted = !error && !issues.length;
		const completion = fulfillment(quality, adjusted, suite.verifiedMs);
		const ledger = revision ? accounting(oms, state, all) : null;
		// Native has no OMS ledger. A missing OMS root, missing turn or
		// compaction cannot be silently folded into a complete pilot total.
		const total = revision && (!ledger || ledger.summary.turns !== t.requests || ledger.summary.compactions !== 0)
			? null : trialTotal(main, workers, ledger);
		const row = {
			task: task.id, arm, revision, model, strict: !error && !rawIssues.length, adjusted, completion, passed: completion === "graded", error, issues: issues.length,
			mainModels: Object.fromEntries(t.mainModels), unidentifiedReplies: t.unidentifiedReplies,
			...(!main && observedMain ? {observedMain} : {}),
			addedTests, extraPaths: issues.filter((s) => s.endsWith("which nobody asked for")).map((s) => s.slice(0, 140)), stray: issues.filter((s) => s.endsWith("which nobody asked for")).length,
			settledMs, wallMs, gradedMs, measuredMs: Date.now() - start, quality, suite,
			calls: t.calls, tools: Object.fromEntries(t.tools), toolErrors: t.toolErrors,
			requests: t.requests, firstInput: t.firstInput, laterInput: main && t.firstInput !== null && t.requests > 1 ? main.input - t.firstInput : null,
			missingReplies: t.requests - t.reported, main, total, accounting: ledger,
			repeatedReads: t.repeatedReads, sameReadResults: t.sameReadResults, sameReadBytes: t.sameReadBytes,
			inputEvidence: t.evidence(),
			progress: t.progress, workers, firstResultMs: t.firstResultMs, observed: Object.fromEntries(t.observations),
			...(quality.suiteRequired ? {testCommands: t.checks, otherTestMentions: t.otherTestMentions, testForms: t.testForms, ...t.testMentions(), incidentLines: Object.fromEntries(t.incidents())} : {}),
			firstIncidentMs: t.firstEvidenceMs(),
			...(!error && quality.explanation ? { answerDigest: hash(t.answer) } : {}),
			...(task.id === "v08" ? { contractFailure: issues.find(s => /^contract:[a-z-]+$/.test(s)) ?? null } : {}),
			...(task.id === "v07" ? { sentMs, ackMs, visibleMs } : {}),
			...(["v06", "v07"].includes(task.id) ? { timeline: t.timeline, orderWork: t.orderWork, jobs: t.jobs(all, start) } : {}),
			...(error ? { diagnostics: trace.snapshot() } : {}),
		};
		// Optional in-process inspection by a trusted local reviewer after
		// measurement. Never put prose in JSONL, the ledger or another prompt.
		if (row.answerDigest && Buffer.byteLength(t.answer) <= 64 << 10)
			channel("oms.pilot.answer").publish({ task: task.id, answerDigest: row.answerDigest, answer: t.answer });
		return row;
	} finally {
		rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
	}
}

function rotations(count: number) {
	return Array.from({ length: count }, (_, repeat) => arms.map((_, i) => ({
		repeat, arm: arms[(i + repeat) % arms.length]!,
	}))).flat();
}

/** Check the entire selection before starting a single live request. */
export function plan(ids: string[], count: number) {
	assert.ok(Number.isInteger(count) && count >= 1 && count <= 3);
	assert.ok(ids.length > 0 && ids.length * count <= tasks.length && new Set(ids).size === ids.length,
		"select distinct cases and at most 60 case-repeats");
	const fixtures = [...tasks, ...natural];
	return ids.flatMap((id) => {
		const task = fixtures.find((t) => t.id === id);
		assert.ok(task, "unknown trial case");
		const group = Object.entries(groups).find(([, list]) => list.includes(id));
		const family = group?.[0] ?? task.kind;
		const heldOut = group ? id === group[1].at(-1) : null;
		return rotations(count).map(turn => ({ task, family, heldOut, ...turn }));
	});
}

/** The four documented pilot groups, plus reserved positions for real remote work. */
export function b8Plan() {
	const families = new Map([["parallel", "independent"], ["serial", "sequential"]]);
	const ids = Object.values(groups).flat().filter(id => id.startsWith("t"));
	const ordinary = plan(ids, 3).map(({ task, family, ...cell }) => ({
		...cell, task: task.id, family: families.get(family) ?? family, blocked: false,
	}));
	const remote = Array.from({ length: 4 }, (_, slot) => rotations(3).map(turn => ({
		...turn, task: `remote-${slot + 1}`, family: "real remote", heldOut: slot === 3,
		blocked: true, reason: "No approved equal-access remote fixture",
	}))).flat();
	return [...ordinary, ...remote];
}

type Cell = ReturnType<typeof b8Plan>[number];
type Config = { model: string; baseline: string; candidate: string; seconds: number; fingerprint: string };
type Result = { passed: boolean; error?: string };
const hash = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
const maxRow = 256 << 10;

/** Check the entire checkpoint before launching. A missing cell is always pending,
 * even when later cells have results. A recorded failure counts as an attempt. */
export async function runB8(path: string, config: Config, attempt: (cell: Cell) => Promise<Result>,
	report: (row: object) => void, limit = 144) {
	assert.ok(Number.isInteger(limit) && limit >= 1 && limit <= 144, "invalid B8 attempt limit");
	const cells = b8Plan();
	const key = (cell: Cell) => `${cell.task}/${cell.arm}/${cell.repeat}`;
	const runnable = new Map(cells.filter(c => !c.blocked).map(c => [key(c), c]));
	assert.equal(runnable.size, 144, "B8 requires 144 distinct runnable cells");
	const fingerprint = hash({ config, cells, prompts, limits, tasks: tasks.filter(t => cells.some(c => c.task === t.id)) });
	const rows: Record<string, Result & Cell & { model: string }> = {};
	const metadata = { config, fingerprint };
	const maxBytes = maxRow * runnable.size + 4096;
	assert.ok(Buffer.byteLength(JSON.stringify(metadata)) <= 1024, "oversized B8 configuration");
	const lock = path + ".lock";
	const current = () => lstatSync(path, { bigint: true, throwIfNoEntry: false });
	let publishing = false;
	mkdirSync(lock, { mode: 0o700 });
	try {
		let stat = current(); // A dangling link is not an empty slot.
		if (stat) {
			assert.ok(stat.isFile() && stat.size <= maxBytes, "invalid B8 ledger size");
			assert.ok((stat.mode & 0o077n) === 0n, "expected a private B8 ledger");
			const saved = JSON.parse(readFileSync(path, "utf8"));
			assert.equal(saved.fingerprint, fingerprint, "B8 ledger mismatch");
			assert.deepEqual(saved.config, config, "B8 ledger mismatch");
			assert.ok(saved.rows && typeof saved.rows === "object" && !Array.isArray(saved.rows), "invalid B8 ledger");
			assert.equal(saved.checksum, hash([fingerprint, saved.rows]), "damaged B8 ledger");
			for (const [id, row] of Object.entries<typeof rows[string]>(saved.rows)) {
				const cell = runnable.get(id);
				assert.ok(cell && row?.model === config.model && typeof row.passed === "boolean" &&
					(row.error === undefined || (!row.passed && typeof row.error === "string" && row.error.length > 0)) &&
					row.task === cell.task && row.arm === cell.arm && row.repeat === cell.repeat &&
					row.family === cell.family && row.heldOut === cell.heldOut && row.blocked === false &&
					Buffer.byteLength(JSON.stringify(row)) <= maxRow, "invalid B8 attempt");
				rows[id] = row;
			}
		}
		function save(id: string, row: typeof rows[string]) {
			rows[id] = row;
			const next = join(lock, "next");
			publishing = true;
			writeFileSync(next, JSON.stringify({ ...metadata, rows, checksum: hash([fingerprint, rows]) }),
				{ mode: 0o600, flag: "wx", flush: true });
			// Only other B8 writers honor the lock. Don't overwrite an edit
			// made while Pi was running; keep both copies for reconciliation.
			const staged = lstatSync(next, { bigint: true });
			const now = current();
			assert.ok(now?.dev === stat?.dev && now?.ino === stat?.ino && now?.size === stat?.size &&
				now?.ctimeNs === stat?.ctimeNs, "B8 ledger changed; inspect .lock/next before resuming");
			renameSync(next, path);
			stat = current();
			assert.ok(stat?.isFile() && stat.dev === staged.dev && stat.ino === staged.ino && stat.size === staged.size,
				"B8 ledger changed after rename");
			publishing = false;
		}
		let started = 0;
		for (const cell of cells) {
			if (cell.blocked) {
				report(cell);
				continue;
			}
			const id = key(cell);
			if (Object.hasOwn(rows, id)) continue;
			if (started === limit) break;
			started++;
			// A killed controller cannot know whether Pi spent quota. Reserve
			// the cell before launching; never repeat a possibly billed call.
			const identity = { ...cell, model: config.model };
			save(id, { ...identity, passed: false, error: "interrupted before result" });
			let result: Result;
			try {
				result = await attempt(cell);
			} catch (error) {
				// A thrown setup or grading error may contain raw CLI output.
				const code = error instanceof Error && "code" in error ? error.code : undefined;
				result = { passed: false, error: typeof code === "string" ? code : "trial failed" };
			}
			let row = { ...result, ...identity };
			if (Buffer.byteLength(JSON.stringify(row)) > maxRow)
				row = { ...identity, passed: false, error: "oversized trial row" };
			save(id, row);
			report(row);
			if (row.error) throw new Error(`B8 trial stopped at ${id}: ${row.error}`);
		}
	} finally {
		if (!publishing) rmdirSync(lock);
	}
}

function revision(root: string, ledger?: string) {
	const options = { cwd: root, timeout: 10_000, maxBuffer: 1 << 20, encoding: "utf8" } as const;
	const git = (...args: string[]) => execFileSync("git", args, options).trim();
	const top = realpathSync(git("rev-parse", "--show-toplevel"));
	assert.equal(top, realpathSync(root), "Use checkout roots for live comparisons");
	if (ledger) assert.ok(!ledger.startsWith(top + "/"), "Keep the B8 ledger outside both checkouts");
	assert.equal(git("status", "--porcelain", "--untracked-files=all"), "", "Live comparisons need clean checkouts");
	const head = git("rev-parse", "HEAD");
	const build = execFileSync(join(root, "target/debug/oms"), ["--version"], options).trim();
	const commit = /\(([a-f0-9]{12,64})\)$/.exec(build)?.[1];
	assert.ok(commit && head.startsWith(commit), "Live comparisons require a matching OMS build");
	return head;
}

if (import.meta.main) {
	const { values: args } = parseArgs({ options: {
		live: { type: "boolean" }, model: { type: "string" }, baseline: { type: "string" },
		b8: { type: "boolean" }, ledger: { type: "string" }, limit: { type: "string" },
		cases: { type: "string" }, repeats: { type: "string" }, seconds: { type: "string", default: "300" },
	} });
	const seconds = Number(args.seconds);
	assert.ok(Number.isInteger(seconds) && seconds >= 10 && seconds <= 900);
	const print = (row: object) => console.log(JSON.stringify(row));
	if (args.b8) assert.ok(args.cases === undefined && args.repeats === undefined, "B8 fixes the cases and repeats");
	else assert.ok(args.ledger === undefined, "--ledger requires --b8");
	assert.ok(args.limit === undefined || args.live && args.b8, "--limit requires --b8 --live");
	if (args.b8 && !args.live) {
		for (const cell of b8Plan()) print(cell);
	} else {
		const { model } = args;
		assert.ok(args.live && model && model.includes("/") && args.baseline, "requires --live --model provider/id --baseline PATH");
		const baseline = resolve(args.baseline), candidate = resolve(import.meta.dirname, "../../..");
		if (args.b8) {
			assert.ok(args.ledger, "B8 live runs require --ledger PATH");
			const limit = Number(args.limit ?? 3);
			assert.ok(Number.isInteger(limit) && limit >= 1 && limit <= 18, "run at most 18 B8 cells between budget checks");
			const ledger = resolve(args.ledger);
			const parent = realpathSync(dirname(ledger));
			const pi = execFileSync("pi", ["--version"], { timeout: 10_000, maxBuffer: 1024 }).toString();
			const config = { model, seconds, baseline: revision(baseline, parent + "/"), candidate: revision(candidate, parent + "/"),
				fingerprint: hash([process.version, pi]) };
			await runB8(ledger, config, cell => pilot(tasks.find(t => t.id === cell.task)!,
				cell.arm, cell.arm === "baseline" ? baseline : candidate, model, seconds), print, limit);
		} else {
			revision(baseline);
			revision(candidate);
			for (const { task, arm, family, heldOut, repeat } of plan((args.cases ?? "t01").split(","), Number(args.repeats ?? 1))) {
				const root = arm === "baseline" ? baseline : candidate;
				const row = await pilot(task, arm, root, model, seconds);
				print({ family, heldOut, repeat, ...row });
				if (row.error) process.exit(1);
			}
		}
	}
}
