import assert from "node:assert/strict";
import { test } from "node:test";
import { visibleWidth } from "@earendil-works/pi-tui";
import { Hub, type HubHost } from "../src/hub.ts";
import { clock, facts, spent } from "../src/format.ts";
import type { Run } from "../src/protocol.ts";
import { visible } from "../src/review.ts";

test("worker cache shares exclude unreported inputs and keep reported zeroes", () => {
	const usage = { input_tokens: 100, output_tokens: 2, cached_tokens: 0 };
	assert.match(spent(usage), /cache reads unknown/);
	assert.match(spent({ input_tokens: 0, input_incomplete: true, output_tokens: 11 }), /^unknown tokens in, 11 out/);
	assert.match(spent({ input_tokens: 11, output_tokens: 0, output_incomplete: true }), /^11 tokens in, unknown out/);
	assert.doesNotMatch(spent({ input_tokens: 11, input_incomplete: true, output_tokens: 1, cached_tokens: 3 }), /%/);
	assert.match(spent({ ...usage, cached_tokens_known: true, cache_write_tokens: 0 }), /reads 0 \(0\.0% of input\) · reported cache writes 0/);
	assert.match(spent({ ...usage, cached_tokens: 10, cache_read_input: 40 }), /25\.0% of 40 reported input tokens/);
	assert.match(spent({ ...usage, cached_tokens: 3, cached_tokens_known: false }), /cache reads unknown/);
	assert.doesNotMatch(spent({ ...usage, input_tokens: 0, cached_tokens_known: true }), /NaN|Infinity/);
});

test("a cache write total names the input it covers unless that is all of it", () => {
	const group = { input_tokens: 1000, output_tokens: 20, cached_tokens: 10, cache_read_input: 1000 };
	for (const n of [40, 0]) {
		const writes = (cache_write_input: number) => spent({ ...group, cache_write_tokens: n, cache_write_input }).split(" · ").at(-1);
		assert.equal(writes(1000), `reported cache writes ${n}`);
		assert.equal(writes(100), `reported cache writes ${n} (partial: 100 of 1000 input covered)`);
	}
	// Calls that failed can report zeroes only, which say nothing of the others.
	const nothing = spent({ ...group, cached_tokens: 0, cache_read_input: 0, cache_write_tokens: 0, cache_write_input: 0 });
	assert.match(nothing, /reads 0 \(partial: 0 of 1000 input covered\) · reported cache writes 0 \(partial: 0 of 1000 input covered\)$/);
	assert.doesNotMatch(spent({ ...group, cache_write_tokens: null, cache_write_input: 0 }), /writes/, "unknown is not zero");
	// A single run has a count only when all of its reports did.
	assert.match(spent({ input_tokens: 100, output_tokens: 2, cached_tokens: 4, cached_tokens_known: true, cache_write_tokens: 0 }), / · reported cache writes 0$/);
});

const base: Run = {
	id: "r1", action: "review", mode: "read_only", task: "check \u001b[31mthis", cwd: "/w", session: "s",
	provider: "codex", model: "gpt-9-sol", served_model: null, effort: "high", status: "succeeded",
	created_at: 100, started_at: 100, finished_at: 112, activity: null, summary: "All fine.",
	findings: [], evidence: [], tools: 1, changed_files: [], patch: null, root: null, left_out: [], kept: null, error: null, usage: null,
	route: ["deep profile matches `sol`"], attempts: [], provider_session: null, verdict: null,
	name: null, exit_code: null, log: null, instructions: [],
};

function open(runs: Run[], replies: Record<string, unknown> = {}, tint = false, session?: string, goal?: HubHost["goal"]) {
	const calls: [string, unknown][] = [];
	let rows = 40;
	let closed = false;
	const host: HubHost = {
		core: {
			call: (async (method: string, params: unknown) => {
				calls.push([method, params]);
				const fallback =
					method === "agent.cancel"
						? { run: runs.find((run) => run.id === (params as { id: string }).id) }
						: method === "agent.events" ? { events: [], seq: 0 } : { runs };
				const reply = replies[method] ?? fallback;
				if (reply instanceof Error) throw reply;
				return reply;
			}) as HubHost["core"]["call"],
		},
		cwd: "/w",
		session,
		main: async () => "main m: local",
		model: () => "openai-codex/gpt-example",
		goal,
		theme: { fg: (c: string, t: string) => (tint ? `\u001b[3${c.length % 8}m${t}\u001b[39m` : t), bold: (t: string) => t } as HubHost["theme"],
		rows: () => rows,
		redraw: () => {},
		done: () => {
			closed = true;
		},
	};
	const hub = new Hub(host);
	const settle = () => new Promise((r) => setTimeout(r, 5));
	return {
		hub, calls, settle,
		resize: (n: number) => {
			rows = n;
		},
		closed: () => closed,
		async press(...keys: string[]) {
			for (const key of keys) {
				hub.handleInput(key);
				await settle();
			}
		},
		text: (width = 100) => hub.render(width).join("\n"),
	};
}

const [UP, DOWN, ENTER, ESC, TAB, END] = ["\u001b[A", "\u001b[B", "\r", "\u001b", "\t", "\u001b[F"];

test("idle agent lists back off, a live notification wakes them and a close stops them", async t => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const replies = { "agent.list": { runs: [] as Run[] } };
	const h = open([], replies);
	t.after(() => h.hub.dispose());
	const tick = async (ms: number) => {
		t.mock.timers.tick(ms);
		await new Promise<void>(resolve => setImmediate(resolve));
		return h.calls.filter(([name]) => name === "agent.list").length;
	};
	assert.equal(await tick(0), 1);
	for (let elapsed = 1; elapsed <= 60; elapsed++) await tick(1000);
	const idle = await tick(0);
	assert.ok(idle >= 8 && idle <= 12, `idle reads: ${idle}`);
	replies["agent.list"].runs = [{ ...base, status: "running", finished_at: null }];
	await h.hub.load();
	assert.equal(await tick(0), idle + 1);
	assert.equal(await tick(1000), idle + 2);
	replies["agent.list"].runs = [{ ...base, status: "cancelled" }];
	assert.equal(await tick(1000), idle + 3);
	assert.match(h.text(), /cancelled/);
	h.hub.dispose();
	assert.equal(await tick(10_000), idle + 3);
});

test("idle polling leaves time to read an external change inside eight seconds", async t => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const replies: Record<string, unknown> = {};
	const h = open([], replies);
	t.after(() => h.hub.dispose());
	for (const ms of [0, 1000, 2000, 4000]) {
		t.mock.timers.tick(ms);
		await new Promise<void>(resolve => setImmediate(resolve));
	}
	const changed = Promise.withResolvers<{ runs: Run[] }>();
	replies["agent.list"] = changed.promise;
	t.mock.timers.tick(7500);
	assert.equal(h.calls.length, 5);
	t.mock.timers.tick(500);
	changed.resolve({ runs: [base] });
	await new Promise<void>(resolve => setImmediate(resolve));
	assert.match(h.text(), /succeeded/);
});

test("a notice replaces a pending agents poll, but another notice still forces a fresh read", async t => {
	t.mock.timers.enable({ apis: ["setTimeout"] });
	const replies: Record<string, unknown> = {};
	const h = open([], replies);
	t.after(() => h.hub.dispose());
	const advance = async (ms: number) => {
		t.mock.timers.tick(ms);
		await new Promise<void>(resolve => setImmediate(resolve));
	};
	await advance(0);
	for (const again of [false, true]) {
		const n = h.calls.length;
		await advance(950);
		const slow = Promise.withResolvers<{runs: Run[]}>();
		replies["agent.list"] = slow.promise;
		const load = h.hub.load();
		await advance(100); // The previous timer would have fired during the RPC.
		if (again) await h.hub.load();
		replies["agent.list"] = { runs: [{ ...base, status: "cancelled" }] };
		slow.resolve({runs: [base]});
		await load;
		assert.equal(h.calls.length - n, again ? 2 : 1);
		assert.match(h.text(), again ? /cancelled/ : /succeeded/);
	}
});

test("run reports distinguish selected, reported and unknown models", () => {
	const selected = { ...base, model: "openai/gpt-9" };
	const matched = facts({ ...selected, served_model: selected.model });
	assert.equal(matched.split(selected.model).length, 2);
	assert.match(matched, /Provider confirmed the selected model\./);
	const reported = facts({ ...selected, served_model: "gpt-9-mini" });
	assert.match(reported, /Selected model: openai\/gpt-9\nProvider-reported model: gpt-9-mini/);
	assert.match(facts(selected), /Provider-reported model: not reported/);
	const other = facts({ ...selected, served_model: "claude-sonnet-5-5-low", served_mismatch: true, served_note: "asked for gpt-9 but the provider served claude-sonnet-5-5-low" });
	assert.match(other, /WARNING: asked for gpt-9 but .*does not count as a success/);
	assert.match(facts({ ...selected, served_model: "gpt-9-mini", served_note: "served gpt-9-mini instead of gpt-9" }), /Note: served gpt-9-mini instead of gpt-9\./);
	const rejected = facts({
		...selected, status: "failed", error: { kind: "unsupported_model", message: "not available on this account" },
		attempts: [
			{ provider: "codex", model: "gpt-9", error: { kind: "unsupported_model", message: "not offered" } },
			{ provider: "agy", model: null, error: { kind: "timeout", message: "not ready" } },
		],
	});
	assert.match(rejected, /Attempt 1: codex gpt-9 .*not offered[^]*Attempt 2: agy .*not ready[^]*not available on this account/);
	assert.doesNotMatch(facts({ ...selected, status: "running" }), /Provider-reported model: not reported/);
});

test("selection, report and escape", async () => {
	const failed: Run = { ...base, id: "r2", cwd: "/x/other", status: "failed", error: { kind: "timeout", message: "no result" }, summary: "" };
	const why: Run = {
		...base,
		route: ["deep profile matches `sol`", "skipped claude: claude needs a login in its own CLI", "no diff attached: nothing has changed"],
		candidates: [
			{ provider: "codex", outcome: "chosen", model: "gpt-9-sol", reasons: ["provider chosen by OMS", "deep profile matches `sol`"] },
			{ provider: "claude", outcome: "skipped", kind: "auth_required", reasons: ["claude needs a login in its own CLI"] },
		],
	};
	const events = [
		{ seq: 1, at: 100, kind: "status", to: "queued" },
		{ seq: 2, at: 100, kind: "status", from: "queued", to: "starting" },
		{ seq: 3, at: 101, kind: "activity", text: "working" },
		{ seq: 4, at: 112, kind: "recovered", facts: ["the process that ran it had ended"] },
		{ seq: 5, at: 112, kind: "status", from: "starting", to: "succeeded" },
	];
	const report = { "agent.result": { run: why, text: "Full report text" }, "agent.events": { events, seq: 5 } };
	const h = open([base, failed], report);
	await h.settle();
	assert.match(h.text(), /› ✓ review {3}codex gpt-9-sol high 12s {2}check this/);
	assert.match(h.text(44), /› ✓ codex 12s {2}check this/, "a narrow row keeps its task");
	await h.press(DOWN as string);
	assert.match(h.text(), /› ✗ .*\[other\] check this[^]*Error: timeout: no result/);
	await h.press(UP as string, ENTER as string);
	// Each candidate once, and what the route says besides.
	assert.match(h.text(), /codex gpt-9-sol chosen: deep profile matches `sol`\n.*claude skipped: claude needs a login in its own CLI\n.*no diff attached[^]*Full report text/);
	assert.equal(h.text().match(/needs a login/g)?.length, 1);
	assert.match(h.text(), /History: queued → starting → succeeded \+12s\n\s*Recovered: the process that ran it had ended\./);
	// What the Hub shows needs no notice elsewhere.
	assert.equal(h.hub.watching("r1"), true);
	assert.equal(h.hub.watching("r9"), false);
	await h.press(ESC as string);
	assert.equal(h.closed(), false);
	await h.press(ESC as string);
	assert.equal(h.closed(), true);
	h.hub.dispose();
	assert.equal(h.hub.watching("r1"), false);
});

test("Hub can scope recent runs on the core to the session that started them", async (t) => {
	const another = { ...base, id: "r2", session: "other", task: "Other session work" };
	const replies: Record<string, unknown> = { "agent.list": { runs: [another, base] } };
	const h = open([], replies, false, "s");
	t.after(() => h.hub.dispose());
	await h.settle();
	assert.match(h.text(), /All sessions/);
	assert.match(h.text(), /Other session work/);
	replies["agent.list"] = { runs: [base] };
	await h.press("s");
	assert.match(h.text(), /Started here/);
	assert.doesNotMatch(h.text(), /Other session work/);
	assert.deepEqual(h.calls.findLast(([m]) => m === "agent.list")?.[1], { limit: 50, session: "s" });
	replies["agent.list"] = { runs: [another, base] };
	await h.press("s");
	assert.match(h.text(), /All sessions/);
	assert.deepEqual(h.calls.findLast(([m]) => m === "agent.list")?.[1], { limit: 50 });
});

test("a command shows itself and its exit code", async () => {
	const job: Run = {
		...base, action: "job", mode: "write", task: "make all\nmake check", provider: null, model: null, effort: null,
		status: "failed", error: { kind: "command_failed", message: "exit code 2" }, exit_code: 2, log: "/s/transcript.txt", summary: "a.c:3: error", tools: 0, route: [],
	};
	const h = open([job, { ...job, id: "r2", name: "the build", status: "succeeded", error: null, exit_code: 0 }]);
	await h.settle();
	assert.match(h.text(), /› ✗ job {6}make all 12s exit 2 *\n[^]*✓ job {6}the build 12s *\n/);
	assert.match(h.text(), /failed · 12s · exit code 2\][^]*Full output.*transcript\.txt[^]*a\.c:3: error/);
	assert.doesNotMatch(h.text(), /unassigned|Error:|used no tool/);
	h.hub.dispose();
});

test("every line fits any size and no worker escape sequence survives", async () => {
	const wide = "한글 ".repeat(60);
	const runs = Array.from({ length: 50 }, (_, i) => ({ ...base, id: `r${i}`, task: wide, summary: `${wide}\u001b]0;x\u0007\n`.repeat(80) }));
	const h = open(runs);
	await h.settle();
	for (const rows of [8, 24, 80]) {
		for (const width of [20, 47, 200]) {
			h.resize(rows);
			const lines = h.hub.render(width);
			assert.ok(lines.length <= Math.max(11, rows * 0.9 + 1), `${lines.length} lines in ${rows} rows`);
			for (const line of lines) assert.ok(visibleWidth(line) <= width, `${visibleWidth(line)} > ${width}`);
			assert.doesNotMatch(lines.join(""), /\u0007|\]0;/);
		}
	}
	h.hub.dispose();
});

test("a transcript follows its run and cancel names the selected one", async () => {
	const live: Run = { ...base, status: "running", finished_at: null, activity: "→ Read a.txt" };
	const text = Array.from({ length: 500 }, (_, i) => `line ${i}`).join("\n");
	const output = { text: `${text}\n`, next: 10 };
	const h = open([live], { "agent.output": output, "agent.cancel": { run: live } });
	await h.settle();
	assert.match(h.text(), /→ Read a\.txt/);
	await h.press("t");
	assert.match(h.text(), /line 499/);
	await h.press(UP as string);
	const top = h.text();
	assert.doesNotMatch(top, /line 499/);
	assert.equal(h.text(), top);
	output.text = "appended " + "abcdefghij ".repeat(6) + "tail\n";
	output.next = 100;
	await h.hub.load();
	assert.doesNotMatch(h.text(), /line 499/, "reading back is not interrupted by new output");
	assert.deepEqual(h.calls.findLast(([m]) => m === "agent.output")?.[1], { id: "r1", offset: 10 });
	await h.press(END as string);
	assert.ok(h.text().includes(output.text.trim()));
	assert.match(h.text(40), /appended[^]*\n[^]*tail/);
	assert.ok(h.text().includes(output.text.trim()));
	await h.press("x");
	assert.match(h.text(), /Cancel r1\? y cancel/);
	assert.equal(h.calls.some(([m]) => m === "agent.cancel"), false, "a running agent is not stopped by one key");
	await h.press("y");
	assert.deepEqual(h.calls.find(([m]) => m === "agent.cancel")?.[1], { id: "r1" });
	h.hub.dispose();
});

test("x stops the run on screen, not a newer one, and a refusal is shown", async () => {
	const run = (id: string): Run => ({ ...base, id, status: "running", finished_at: null });
	const replies: Record<string, unknown> = { "agent.list": { runs: [run("a")] }, "agent.output": { text: "of a", next: 1 }, "agent.cancel": { run: run("a") } };
	const h = open([], replies);
	await h.settle();
	await h.press("t");
	replies["agent.list"] = { runs: [run("b"), run("a")] };
	await h.hub.load();
	await h.press("x", "y");
	replies["agent.cancel"] = new Error("agent.cancel failed");
	await h.press(ESC as string, "x", "y");
	assert.deepEqual(h.calls.filter(([m]) => m === "agent.cancel").map(([, p]) => p), [{ id: "a" }, { id: "a" }]);
	assert.match(h.text(), /agent\.cancel failed/);
	h.hub.dispose();
});

test("Hub distinguishes a cancel request from an ended run", async () => {
	const running: Run = { ...base, status: "running", finished_at: null, activity: "working" };
	const replies: Record<string, unknown> = {
		"agent.list": { runs: [running] },
		"agent.cancel": { run: running },
	};
	const h = open([], replies);
	await h.settle();
	await h.press("x", "y");
	assert.match(h.text(), /Cancel requested; waiting for the run to stop/);
	assert.doesNotMatch(h.text(), /Already ended/);
	replies["agent.list"] = { runs: [{ ...running, status: "cancelled", finished_at: 115, summary: "partial output" }] };
	await h.hub.load();
	assert.doesNotMatch(h.text(), /waiting for the run to stop/);
	assert.match(h.text(), /partial output/);
	h.hub.dispose();
});

test("limits and models are fetched once, on demand", async () => {
	const provider = {
		id: "kiro", provider: "kiro", vendor: "multiple", transport: "official_cli", program: "/bin/kiro-cli", version: "3", auth: "ok",
		auth_method: "BuilderId", plan: "kiro pro", account: "0a1b2c3d", state: "exhausted", billing: "subscription", models_source: "x", notes: ["a note"],
		models: [{ id: "m1", efforts: ["low"], default_effort: null, quota_group: null, context_window: 272000 }], checked_at: 1,
		// Stale at 30 minutes, still valid for display until the one-hour cutoff.
		quota: { windows: [{ id: "monthly", group: null, used_percent: 3.9, resets_at: null }], overage: "unknown", observed_at: Date.now() / 1000 - 2700, source: "x" },
		capabilities: { write: "unsupported" },
	};
	const replies: Record<string, unknown> = { "agent.list": { runs: [] }, "providers.list": { providers: [provider] }, "projects.overview": { projects: [] } };
	const h = open([], replies);
	await h.settle();
	assert.match(h.text(), /No agents yet/);
	await h.press(TAB as string);
	assert.match(h.text(), /Nothing went on in any project this week/);
	await h.press(TAB as string);
	assert.match(h.text(), /Kiro.*(used up|exhausted)/);
	assert.doesNotMatch(h.text(), /#0a1b2c3d|a note|\/bin\/kiro/);
	await h.press(ENTER as string);
	assert.match(h.text(), /stale/);
	assert.match(h.text(), /kiro: logged in, subscription \(kiro pro\), left monthly 96%, credits unknown, plan used up[^]*#0a1b2c3d[^]*a note/);
	await h.press(ESC as string, TAB as string);
	assert.match(h.text(), /Kiro[^]*m1/);
	await h.press(ENTER as string);
	assert.match(h.text(), /kiro: logged in[^\n]*\n {3}\[low\] 272k: m1/);
	await h.press(ESC as string);
	assert.equal(h.calls.filter(([m]) => m === "providers.list").length, 1);
	// A core that sends its view of the models: the newest, and `a` for all of them.
	const shelf = { id: "kiro", lines: ["  m2  low  default"], all: ["  m2  low  default", "  m1  low"] };
	provider.quota.observed_at = 1;
	replies["providers.list"] = { providers: [{ ...provider, models: [...provider.models, { ...provider.models[0], id: "m2" }] }], models: [shelf] };
	await h.press("r");
	assert.deepEqual(h.calls.filter(([m]) => m === "providers.list").at(-1)?.[1], { refresh: true, local_health: true });
	assert.match(h.text(), /m2/);
	assert.doesNotMatch(h.text(), /m1/);
	await h.press("a");
	assert.match(h.text(), /a compact · tab next/);
	await h.press(ENTER as string);
	assert.match(h.text(), /kiro: logged in[^\n]*\n {3}m2 {2}low {2}default\n {3}m1 {2}low\n/);
	assert.match(h.text(), /quota unknown/);
	assert.doesNotMatch(h.text(), /96%|plan used up/);
	await h.press(ESC as string, "a", ENTER as string);
	assert.match(h.text(), /kiro: logged in[^\n]*\n {3}m2 {2}low {2}default\n[^]*pressing a lists all current variants\./);
	await h.press(ESC as string);
	assert.match(h.text(), /a all models · tab next/);
	assert.equal(h.calls.filter(([m]) => m === "providers.list").length, 2, "browsing never runs another probe");
	h.hub.dispose();
});

test("a floating Claude selector shows the release reported by its login", async () => {
	const model = { id: "sonnet", alias_version: "9.10", efforts: [], default_effort: null, quota_group: null, context_window: null };
	const provider = { id: "claude", provider: "claude", program: "claude", auth: "ok", billing: "subscription", models: [model], notes: [], capabilities: {} };
	const h = open([], { "providers.list": { providers: [provider] } });
	await h.settle();
	await h.press(TAB as string, TAB as string, TAB as string);
	assert.match(h.text(), /sonnet \(9\.10\)/);
	await h.press(DOWN as string, ENTER as string);
	assert.match(h.text(), /sonnet \(9\.10\) · subscription/);
	h.hub.dispose();

	const second = { ...provider, id: "second", models: [{ ...model, alias_version: "9.8" }] };
	const mixed = open([], { "providers.list": { providers: [provider, second] } });
	await mixed.settle();
	await mixed.press(TAB as string, TAB as string, TAB as string);
	assert.match(mixed.text(), /sonnet/);
	assert.doesNotMatch(mixed.text(), /sonnet \(9\./);
	await mixed.press(DOWN as string, ENTER as string);
	assert.match(mixed.text(), /sonnet \(9\.10\)[^]*sonnet \(9\.8\)/);
	mixed.hub.dispose();
});

test("panel refresh replaces a failed reading; duplicate shelves never re-pin older models", async () => {
	const provider = { id: "codex", provider: "codex", program: "codex", auth: "ok", billing: "subscription", models: [{ id: "new" }, { id: "older-id" }], notes: [] };
	const snapshot = { providers: [provider, { ...provider, id: "second" }], models: [{ id: "codex", lines: ["  new"], all: ["  new", "  older-id"] }] };
	const replies: Record<string, unknown> = { "projects.overview": { projects: [] }, "providers.list": snapshot };
	const h = open([], replies, true);
	await h.press(TAB as string, TAB as string, TAB as string);
	assert.doesNotMatch(h.text(), /older-id/);
	await h.press("a");
	assert.match(h.text(), /older-id/);
	for (const w of [25, 34, 48, 68]) assert.ok(h.hub.render(w).every((line) => visibleWidth(line) <= w));
	replies["providers.list"] = new Error("refresh unavailable");
	await h.press("r");
	assert.match(h.text(), /refresh unavailable/);
	assert.doesNotMatch(h.text(), /older-id/);
	replies["providers.list"] = { providers: [] };
	await h.press("r", ENTER as string);
	assert.match(h.text(), /No connected/);
	assert.doesNotMatch(h.text(), /refresh unavailable/);
	assert.equal(h.calls.filter(([m]) => m === "providers.list").length, 3);
	h.hub.dispose();
});

test("AGY shows each actual vendor, but the shared allowance only once", async () => {
	const now = Math.floor(Date.now() / 1000);
	const window = (group: string, span: string, used_percent: number) => ({ group, id: `${group}-${span}`, used_percent, resets_at: now + 7200 });
	const model = (id: string, vendor: string | null, quota_group: string) => ({ id, vendor, quota_group, efforts: ["high"] });
	const agy = { id: "agy", provider: "agy", program: "agy", auth: "ok", billing: "subscription", state: "available", notes: [],
		quota: { observed_at: now, overage: "disabled", windows: [window("gemini", "weekly", 1), window("3p", "weekly", 30), window("3p", "5h", 2)] },
		models: [model("gemini-test", "google", "gemini"), model("gemini-test-variant", "google", "gemini"),
			model("claude-test", "anthropic", "3p"), model("gpt-test", "openai", "3p"), model("new-model", null, "3p")] };
	const h = open([], { "providers.list": { providers: [agy], models: [{ id: "agy", lines: ["gemini-test"], all: [] }] } });
	await h.settle();
	await h.press(TAB as string, TAB as string);
	assert.equal(h.text().match(/Claude\/GPT/g)?.length, 1);
	assert.doesNotMatch(h.text(), /[█░]/);
	assert.match(h.text(), /70% +week.*98% +5h/);
	await h.press(DOWN as string, ENTER as string);
	assert.match(h.text(), /Anthropic · claude-test[^]*OpenAI · gpt-test/);
	assert.doesNotMatch(h.text(), /gemini-weekly|gemini-test/);
	await h.press(ESC as string, TAB as string);
	assert.match(h.text(), /AGY · Google +2 models[^]*gemini-test-variant[^]*AGY · Anthropic[^]*AGY · OpenAI[^]*AGY · Unknown/);
	await h.press(DOWN as string, DOWN as string, DOWN as string, ENTER as string);
	assert.match(h.text(), /claude-test · quota: Claude\/GPT/);
	assert.doesNotMatch(h.text(), /gemini-test|gpt-test|new-model/);
	assert.equal(h.calls.filter(([m]) => m === "providers.list").length, 1);
	h.hub.dispose();
});

test("the Hub merges model names, not logins, prices, limits or local health", async () => {
	const now = Math.floor(Date.now() / 1000);
	const model = { id: "gpt-example", efforts: ["low", "high"], context_window: 128000 };
	const week = { id: "weekly", group: null, used_percent: 20, resets_at: now + 7200 };
	const quota = { windows: [week], overage: "disabled", observed_at: now };
	const own = { id: "codex", provider: "codex", program: "codex", auth: "ok", plan: "pro", billing: "subscription", state: "available", quota, models: [model], notes: [] };
	const school = { ...own, id: "second", plan: "edu", state: "exhausted", quota: { ...quota, windows: [week, { ...week, id: "spend_limit", resets_at: null }] }, models: [{ ...model, efforts: ["ultra"] }] };
	const pi = { ...own, id: "pi", provider: "pi", plan: null, quota: null, models: [
		{ ...model, id: "openai-codex/gpt-example", billing: "subscription" },
		{ ...model, id: "vllm/small", billing: "local", health: { checked_at: now, up: true } },
		{ ...model, id: "vllm/old", billing: "local", health: { checked_at: now - 2000, up: true } },
		{ ...model, id: "else/gpt-example", billing: "unknown" },
	] };
	const offline = { ...own, id: "missing", provider: "claude", auth: "required", models: [] };
	const agy = { ...own, id: "agy", provider: "agy", plan: null, quota: { ...quota, windows: [
		{ ...week, group: "gemini", id: "gemini-weekly", used_percent: 99.5 },
		{ ...week, group: "3p", id: "3p-weekly" }, { ...week, group: "3p", id: "3p-5h", used_percent: 0 },
	] } };
	const paid = { ...own, id: "paid", plan: null, billing: "metered", state: "metered", quota: null };
	const providers = [own, pi, offline, agy, school, paid];
	const group = (key: string, runs: number, succeeded: number, median_secs: number | null) => ({
		key, runs, succeeded, median_secs, verified: { yes: 0, of: 0 }, adopted: { yes: 0, of: 0 },
	});
	const usage = { summary: { by: "route", groups: [
		{ ...group("codex/gpt-example", 5, 4, 12), input_tokens: 1200, output_tokens: 90, cached_tokens: 400, verified: { yes: 1, of: 2 }, adopted: { yes: 0, of: 1 } },
		{ ...group("second/gpt-example", 3, 1, null), credits: 4.2, input_tokens: 0, output_tokens: 0 },
		{ ...group("pi/openai-codex/gpt-example", 7, 6, 20), input_tokens: 1000, output_tokens: 20, cached_tokens: 10, cache_read_input: 1000, cache_write_tokens: 0, cache_write_input: 100 },
		group("pi/gpt-example", 99, 99, 99),
	] }, text: "" };
	const delayed = Promise.withResolvers<typeof usage>();
	const replies: Record<string, unknown> = { "agent.list": { runs: [] }, "projects.overview": { projects: [] }, "providers.list": { providers }, "usage.summary": delayed.promise };
	const h = open([], replies);
	const reads = () => h.calls.filter(([m]) => m === "usage.summary");
	await h.settle();
	assert.equal(reads().length, 0);
	await h.press(TAB as string, TAB as string);
	assert.match(h.text(), /개인.*Pro.*80%.*2h/);
	assert.match(h.text(), /개인.*\n +Codex 학교.*Edu.*spend limit/);
	assert.match(h.text(), /paid.*paid API/);
	assert.match(h.text(), /Gemini.*<1%/);
	assert.match(h.text(), /Claude\/GPT.*80%/);
	assert.match(h.text(), /small.*online/);
	assert.match(h.text(34), /학교.*admin cap/);
	assert.match(h.text(34), /r refresh/);
	assert.deepEqual(h.calls.find(([m]) => m === "providers.list")?.[1], { local_health: true });
	assert.match(h.text(), /old.*not checked/);
	assert.doesNotMatch(h.text(), /missing|login required/);
	await h.press("a");
	assert.match(h.text(), /login required/);
	await h.press(TAB as string);
	assert.equal(h.text().match(/gpt-example/g)?.length, 1);
	assert.match(h.text(), /★ Main gpt-example.*mixed billing/);
	assert.doesNotMatch(h.text(), /can \(|weekly|spend limit/);
	assert.equal(reads().length, 0);
	await h.press(ENTER as string);
	assert.equal(reads().length, 0, "group details do not fetch usage");
	await h.press(ESC as string);
	await h.press(" ");
	assert.doesNotMatch(h.text(), /gpt-example/);
	await h.press(" ", DOWN as string, ENTER as string);
	assert.match(h.text(), /codex: logged in[^]*low[^]*high[^]*128k/);
	assert.match(h.text(), /second: logged in[^]*ultra/);
	assert.match(h.text(), /openai-codex\/gpt-example/);
	assert.match(h.text(), /paid: logged in, metered/);
	assert.doesNotMatch(h.text(), /else\/gpt-example/);
	assert.deepEqual(reads(), [["usage.summary", { by: "route", since_secs: 2419200 }]]);
	assert.doesNotMatch(h.text(), /28d/);
	await h.press(ESC as string, UP as string, ENTER as string);
	delayed.resolve(usage);
	await h.settle();
	assert.doesNotMatch(h.text(), /28d/, "a late response cannot replace group details");
	assert.doesNotMatch(h.text(), /else\/gpt-example|vllm\//, "the group details cannot pull in unrelated Pi models");
	await h.press(ESC as string, DOWN as string, ENTER as string);
	assert.match(h.text(), /codex: logged in[^]*28d · 5 runs · success 4\/5 · median run 12s · verified 1\/2 · applied or accepted \(incl part\) 0\/1/);
	assert.match(h.text(), /pi: logged in[^]*28d · 7 runs · success 6\/7 · median run 20s/);
	assert.match(h.text(), /second: logged in[^]*28d · 3 runs · success 1\/3 · median run unknown/);
	assert.match(h.text(), /paid: logged in[^]*28d history unknown/);
	assert.match(h.text(), /1200 tokens in, 90 out · reported cache reads 400 \(33\.3% of input\)/);
	assert.match(h.text(160), /reported cache reads 10 \(1\.0% of input\) · reported cache writes 0 \(partial: 100 of 1000 input covered\)/);
	assert.match(h.text(), /4\.2 credits/);
	assert.doesNotMatch(h.text(), /\b0 tokens in|NaN/);
	assert.doesNotMatch(h.text(), /99 runs|verified 0\/0|applied or accepted \(incl part\) 0\/0/);
	await h.press(ESC as string);
	for (const width of [25, 40, 80]) {
		assert.match(h.text(width), /models/i);
		assert.ok(h.hub.render(width).every((line) => visibleWidth(line) <= width));
	}
	assert.equal(reads().length, 1, "reopening and painting use the same snapshot");
	assert.equal(h.calls.filter(([m]) => m === "providers.list").length, 1);
	replies["usage.summary"] = new Error("unknown method");
	await h.press("r");
	assert.equal(reads().length, 1, "refresh itself does not load history");
	await h.press(DOWN as string, ENTER as string);
	assert.match(h.text(), /codex: logged in[^]*paid: logged in, metered/);
	assert.doesNotMatch(h.text(), /28d|unknown method/);
	await h.press(ESC as string, ENTER as string);
	assert.equal(reads().length, 2, "even an unsupported RPC is tried only once per snapshot");
	// A provider/model total is not the history of one of its logins.
	replies["usage.summary"] = { summary: { ...usage.summary, by: "model" }, text: "" };
	await h.press(ESC as string, "r", DOWN as string, ENTER as string);
	assert.equal(reads().length, 3);
	assert.doesNotMatch(h.text(), /28d/);
	h.hub.dispose();
});

test("the memory tab lists the notes, marks one obsolete and deletes one only after y", async () => {
	const note = (id: string, content: string, status = "active", kind = "successful_procedure") => ({
		id, scope: "project", kind, key: null, content, source: "explicit_user_instruction", status,
		created_at: 1, last_verified: 1, project: "/w/.git", machine: null, replaces: null,
	});
	const entries = [note("m1", "Use uv\u001b[2J"), { ...note("m2", "Old way", "obsolete"), superseded_by: "m1" }, { ...note("m3", "Older", "obsolete"), superseded_by: "missing" }];
	const replies: Record<string, unknown> = { "agent.list": { runs: [] }, "providers.list": { providers: [] }, "projects.overview": { projects: [] }, "memory.recall": { entries, text: "" }, "memory.forget": {} };
	const h = open([], replies);
	// An older core sends no assessments: the list stands as it was.
	await h.press(TAB as string, TAB as string, TAB as string, TAB as string);
	assert.match(h.text(), /› m1 \[project successful procedure\] Use uv\n {3}m2 [^\n]*Old way \(obsolete, see m1\)[^]*Older \(obsolete\)[^]*o obsolete · x delete/);
	assert.doesNotMatch(h.text(), /\u001b|missing/);
	// All of the selected note is below the list, however narrow the Hub.
	entries[0]!.content = `Use uv ${"for every tool of this project ".repeat(6)}and never pip`;
	await h.hub.load();
	assert.match(h.text(60).replace(/\s+/g, " "), /and never pip/);
	entries[0]!.content = "Use uv\u001b[2J";
	await h.hub.load();
	await h.press("o", DOWN as string, "x");
	assert.match(h.text(), /Delete note m2\? y delete/);
	await h.press("n", "x", "y");
	const forgets = h.calls.filter(([m]) => m === "memory.forget").map(([, p]) => p);
	assert.deepEqual(forgets, [{ cwd: "/w", id: "m1" }, { cwd: "/w", id: "m2", delete: true }]);
	assert.deepEqual(h.calls.find(([m]) => m === "memory.recall")?.[1], { cwd: "/w", obsolete: true });
	// A core that assesses: its doubt warns before the words, in our fixed text and never its numbers.
	entries.push(
		note("m4", "Python 3.11 is here", "active", "environment"),
		{ ...note("m5", "Build uses make", "active", "fact"), source: "inferred" },
		note("m6", "Ship on Friday", "active", "decision"),
	);
	replies["memory.recall"] = { entries, text: "", assessments: { m4: { confidence: "recheck", relevance: 2 }, m5: { confidence: "inferred", relevance: null }, m6: { confidence: "user_backed", relevance: 1 } } };
	await h.hub.load();
	const shown = h.text();
	assert.match(shown, / m4 \[project environment\] needs recheck Python 3\.11 is here/);
	assert.match(shown, / m5 \[project fact\] inferred Build uses make/);
	assert.match(shown, / m6 \[project decision\] Ship on Friday/);
	assert.doesNotMatch(shown, /relevance|user_backed/);
	h.hub.dispose();
});

test("the schedules tab lists them with their last fires, pauses with p and cancels only after y", async () => {
	const fire = { due: 100, at: 160, late_secs: 0, outcome: "ended", run: "r9", status: "failed", note: null, count: 1 };
	const plan = (id: string, state: string, cwd = "/w") => ({
		schema: 1, id, session: "s", cwd, when: { kind: "every", minutes: 60, from: 0 },
		do: { kind: "agent", action: "review", task: "check CI\u001b[2J\nand its logs" }, until: null, approved: true, state, why: null,
		created_at: 1, ended_at: null, next_due: 4000, fires: 1, history: [fire], pending: [100],
	});
	const starting = { ...plan("s3", "done"), when: { kind: "at", at: 100 }, history: [{ ...fire, outcome: "starting", status: null, run: null }] };
	const replies = { "agent.list": { runs: [] }, "providers.list": { providers: [] }, "memory.recall": { entries: [], text: "" },
		"schedule.list": { schedules: [plan("s1", "active"), plan("s2", "paused", "/other/place"), starting], timer: { unit: "u", armed: true, note: null } }, "schedule.set": {} };
	const h = open([], replies);
	await h.press(TAB as string, TAB as string, TAB as string, TAB as string, TAB as string);
	const shown = h.text(120);
	assert.match(shown, /› s1 active · every 60 min · next [^·]+ · review: check CI\n {3}s2 paused · every 60 min · review: check CI \[place\]/);
	assert.match(shown, /1 not told to its session yet\n {3}\d\d-\d\d \d\d:\d\d ended r9 failed\n {3}review: check CI\n {3}and its logs\n[^]*p pause\/resume · x cancel/);
	assert.doesNotMatch(shown, /\u001b/);
	await h.press("p", DOWN as string, "p", "x");
	assert.match(h.text(), /Cancel schedule s2\? y cancel/);
	await h.press("n", "x", "y", DOWN as string, "x");
	assert.match(h.text(), /Cancel schedule s3\? y cancel/);
	await h.press("y");
	const sets = h.calls.filter(([m]) => m === "schedule.set").map(([, p]) => p);
	assert.deepEqual(sets, [{ id: "s1", op: "pause", approved: true }, { id: "s2", op: "resume", approved: true }, { id: "s2", op: "cancel" }, { id: "s3", op: "cancel" }]);
	assert.deepEqual(h.calls.find(([m]) => m === "schedule.list")?.[1], {});
	h.hub.dispose();
	h.hub.handleInput("p");
	assert.equal(h.calls.filter(([m]) => m === "schedule.set").length, sets.length, "no approval from a disposed overlay");
});

test("the projects tab shows each project in counts, and enter lists that project's runs alone", async () => {
	const counts = { running: 0, waiting: 0, failed: 0, commands_failed: 0, done: 0, patches: 0 };
	const project = (name: string, extra: object) => ({
		root: `/p/${name}`, name, current: false, needs_you: false, counts, ids: { live: [], failed: [] },
		goals: { active: 0, paused: 0, until: null }, sessions: [], changed_at: null, changes: 0, summary: "quiet", ...extra,
	});
	const projects = [
		project("api", { needs_you: true, summary: "1 patch waits · 2 running", sessions: [{ name: "api\u001b[2J", directory: "/p/api", terminals: 0, used_at: 1 }] }),
		project("w", { root: "/w", current: true, summary: "1 done" }),
	];
	const h = open([{ ...base, cwd: "/p/api" }], { "projects.overview": { projects } });
	await h.settle();
	await h.press(TAB as string);
	const shown = h.text();
	assert.match(shown, /› ! api {2}1 patch waits · 2 running\n {5}\/p\/api · sessions: api \(not shown\)\n {5}w \(here\) {2}1 done\n {5}\/w\n/);
	assert.doesNotMatch(shown, /\u001b|check/, "no escape and no task of another project");
	assert.match(shown, /enter its runs/);
	await h.press(ENTER as string);
	assert.deepEqual(h.calls.filter(([m]) => m === "agent.list").at(-1)?.[1], { limit: 50, cwd: "/p/api" });
	assert.match(h.text(), /OMS {2}› agents .*  in api[^]*esc all projects/);
	assert.match(h.hub.render(32).join("\n"), /OMS  › agents  in api/);
	// Escape lists every project's runs again; a second one closes.
	await h.press(ESC as string);
	assert.deepEqual(h.calls.filter(([m]) => m === "agent.list").at(-1)?.[1], { limit: 50 });
	assert.equal(h.closed(), false);
	await h.press(ESC as string);
	assert.equal(h.closed(), true);
	h.hub.dispose();
});

const written: Run = {
	...base, id: "w1", action: "delegate", mode: "write", patch: "/s/w1/change.patch", root: "/w", usage: { input_tokens: 90, output_tokens: 7, cached_tokens: 0 },
	changed_files: ["M\ta.ts", "R090\told.ts\tnew.ts"], left_out: ["data/"], kept: "/s/copy",
};
const hunk = (...lines: string[]) => lines.join("\n");
const patch = {
	files: [{ path: "a.ts", added: 2, deleted: 2 }, { path: "new.ts", added: 0, deleted: 0 }, { path: "logo.png", added: null, deleted: null }, { path: "z.ts", added: 1, deleted: 0 }],
	text: hunk(
		"diff --git a/a.ts b/a.ts", "index 1..2 100644", "--- a/a.ts", "+++ b/a.ts", "@@ -1,3 +1,3 @@ head",
		" same", "--- gone", "-diff --git a/fake b/fake", `+++ \u001b]0;evil\u0007 x\u001b[2J\u202Eend\r`, `+${"long ".repeat(60)}`, "\\ No newline at end of file",
		"diff --git a/old.ts b/new.ts", "similarity index 90%", "rename from old.ts", "rename to new.ts",
		"diff --git a/logo.png b/logo.png", "index 1..2 100644", "GIT binary patch", "literal 9", "zcmZ3base85rubbish",
		"diff --git a/z.ts b/z.ts", "new file mode 100755", "--- /dev/null", "+++ b/z.ts", "@@ -0,0 +1 @@", "+한글 text", "",
	),
	cut: 0,
};

test("a patch is read file by file, whatever its text tries", async () => {
	const h = open([written, base], { "agent.patch": patch });
	await h.settle();
	assert.match(h.text(), /tokens in, 7 out · cache reads unknown · verdict: not judged yet\n +\+2 -2 +a\.ts\n +\+0 -0 +new\.ts\n +binary +logo\.png/);
	assert.match(h.text(), /Not in a patch as written .*data\/\. Kept in/);
	assert.doesNotMatch(h.text(), /git -C|No file was changed/);
	// Beside the pane the Hub is narrower than its keys: they go on in a second line.
	assert.match(h.text(80), /↑↓ · d diff · a apply[^]*\n [^\n]*esc close\n/);
	await h.hub.load();
	await h.press("d");
	const seen = h.text();
	assert.match(seen, /file 1\/4 · diff · codex gpt-9-sol high/);
	assert.match(seen, /a\.ts {2}\+2 -2\n @@ -1,3 \+1,3 @@ head\n {3}same\n - -- gone\n - diff --git a\/fake b\/fake\n \+ \+\+ \^\[\]0;evil\^G x\^\[\[2J<U\+202E>end\^M/);
	assert.match(seen, /logo\.png {2}binary\n binary content\n/);
	assert.doesNotMatch(seen, /rubbish|index 1/);
	await h.press("n");
	assert.match(h.text(), /file 2\/4[^\n]*\n\n new\.ts {2}\+0 -0\n similarity index 90%\n rename from old\.ts/);
	await h.press("n", "n", "n");
	assert.match(h.text(), /file 4\/4[^\n]*\n\n z\.ts {2}\+1 -0\n new file mode 100755\n @@ -0,0 \+1 @@\n \+ 한글 text/);
	await h.press("p", "p", "p");
	assert.match(h.text(), /file 1\/4/);
	assert.equal(h.calls.filter(([m]) => m === "agent.patch").length, 1, "read once");
	h.hub.dispose();

	const refused = open([base], { "agent.patch": new Error("unreachable") });
	await refused.settle();
	await refused.press("d");
	assert.match(refused.text(), /r1 has no patch/);
	refused.hub.dispose();
});

test("an evicted open run never redirects patch actions to another run", async (t) => {
	const other = { ...written, id: "w2" };
	const replies: Record<string, unknown> = {
		"agent.list": { runs: [written, other] },
		"agent.patch": patch,
	};
	const h = open([], replies);
	t.after(() => h.hub.dispose());
	await h.settle();
	await h.press("d");
	assert.match(h.text(), /diff.*codex/);
	replies["agent.list"] = { runs: [other] };
	await h.hub.load();
	await h.press("a");
	assert.match(h.text(), /w1 is no longer in the recent runs/);
	await h.press("y", "v", "n");
	assert.ok(!h.calls.some(([m]) => m === "history.undo" || m === "agent.verdict"));
});

test("a slow diff does not replace a report opened later", async (t) => {
	const delayed = Promise.withResolvers<typeof patch>();
	const h = open([written, base], {
		"agent.patch": delayed.promise,
		"agent.result": { run: base, text: "Later report" },
	});
	t.after(() => h.hub.dispose());
	await h.settle();
	await h.press("d", DOWN as string, ENTER as string);
	assert.match(h.text(), /Later report/);
	delayed.resolve(patch);
	await h.settle();
	assert.match(h.text(), /Later report/);
	assert.doesNotMatch(h.text(), /file 1\/4/);
});

test("a diff fits every size, drops no character and has only our colours", async () => {
	const h = open([written], { "agent.patch": { ...patch, cut: 5 } }, true);
	await h.settle();
	await h.press("d");
	const plain = (lines: string[]) => lines.map((l) => l.replace(/\u001b\[\d+m/g, ""));
	for (const width of [20, 60, 119, 200]) {
		h.resize(400);
		const lines = h.hub.render(width);
		for (const line of lines) assert.ok(visibleWidth(line) <= width, `${visibleWidth(line)} > ${width}`);
		const all = plain(lines);
		assert.doesNotMatch(all.join(""), /[\u0000-\u001f\u007f-\u009f\u202e]/);
		const from = all.findIndex((l) => l.startsWith(" + long"));
		const row = all.slice(from, all.findIndex((l) => l.startsWith(" \\ ")));
		assert.equal(row.map((l, n) => (n ? l.slice(3).padEnd(width - 4) : l.slice(3))).join("").trimEnd(), "long ".repeat(60).trimEnd());
		assert.ok(row.slice(1).every((l) => l.startsWith("   ")), "a wrapped line has one sign");
		assert.match(all.join(" "), /5 more bytes/);
		h.resize(12);
		assert.ok(h.hub.render(width).length <= 13);
	}
	h.hub.dispose();
});

test("a review marks what a reader would not see", () => {
	for (const c of ["\u200b", "\u202e", "\u034f", "\u115f", "\u1160", "\u3164", "\uffa0", "\u{e0041}", "\u{e0100}"])
		assert.equal(visible(`a${c}b`), `a<U+${c.codePointAt(0)?.toString(16).toUpperCase().padStart(4, "0")}>b`);
	assert.equal(visible("한글 \u2708\ufe0f"), "한글 \u2708\ufe0f");
});

test("a patch is applied after a second key only, and says when it does not fit", async () => {
	const none = { files: [], total: 0, left_out: [] };
	const h = open([written], { "agent.patch": patch, "history.undo": { ...none, entry: { id: "c1" }, conflicts: [], already: false } });
	await h.settle();
	await h.press("a", "n", "a");
	assert.match(h.text(), /Apply patch w1 to \/w\? y apply/);
	assert.equal(h.calls.some(([m]) => m === "history.undo"), false);
	await h.press("y");
	assert.deepEqual(h.calls.find(([m]) => m === "history.undo")?.[1], { cwd: "/w", id: "w1", forward: true });
	assert.match(h.text(), /Applied as c1/);
	h.hub.dispose();
	const late = open([written], { "agent.patch": patch, "history.undo": { ...none, entry: null, conflicts: ["a.ts"], already: false } });
	await late.settle();
	await late.press("a", "y");
	assert.match(late.text(), /Nothing was changed: later edits are in the way in a\.ts/);
	late.hub.dispose();
});

test("a narrow Hub shows the whole error, and the keys that confirm a schedule's end", async (t) => {
	const conflicts = ["extensions/pi/src/hub.ts"];
	const none = { files: [], total: 0, left_out: [] };
	const h = open([written], { "agent.patch": patch, "history.undo": { ...none, entry: null, conflicts, already: false } });
	t.after(() => h.hub.dispose());
	await h.settle();
	await h.press("a", "y");
	let rows = h.hub.render(72);
	assert.match(rows.join(" ").replace(/\s+/g, " "), /in the way in extensions\/pi\/src\/hub\.ts\./);
	assert.ok(rows.length <= 40 && rows.every((row) => visibleWidth(row) <= 72));

	const plan = { schema: 1, id: "s6635e5ad7272f859", session: "s", cwd: "/w", when: { kind: "every", minutes: 60, from: 0 }, do: { kind: "agent", action: "review", task: "check" },
		until: null, approved: true, state: "active", why: null, created_at: 1, ended_at: null, next_due: 4000, fires: 0, history: [], pending: [] };
	const s = open([], { "agent.list": { runs: [] }, "providers.list": { providers: [] }, "memory.recall": { entries: [], text: "" },
		"schedule.list": { schedules: [plan], timer: { unit: "u", armed: true, note: null } } });
	t.after(() => s.hub.dispose());
	await s.press(TAB as string, TAB as string, TAB as string, TAB as string, TAB as string, "x");
	for (const [width, height] of [[36, 40], [36, 12]] as const) {
		s.resize(height);
		rows = s.hub.render(width);
		assert.match(rows.join("\n"), /Cancel schedule [^]*y cancel · n no/);
		assert.ok(rows.length <= height && rows.every((row) => visibleWidth(row) <= width));
	}
});

test("the Hub warns before applying a superseded patch", async (t) => {
	const h = open([{ ...written, verdict: "superseded" }], { "agent.patch": patch });
	t.after(() => h.hub.dispose());
	await h.settle();
	assert.match(h.text(), /verdict: superseded/);
	assert.doesNotMatch(h.text(), /a apply/);
	await h.press("d");
	assert.doesNotMatch(h.text(), /a apply/);
	await h.press("a");
	assert.match(h.text(), /Superseded.*Apply patch w1/);
	await h.press("n");
	assert.ok(!h.calls.some(([m]) => m === "history.undo"));
});

test("a patch whose verify command failed is marked, not offered, and applied only after a warning", async (t) => {
	const verified = { command: "cargo test", passed: false, exit_code: 101, tail: "test a ... FAILED" };
	const failed = { ...written, verified };
	assert.match(facts(failed), /Its verify command failed with exit code 101 in its copy: cargo test\n[^]*test a \.\.\. FAILED[^]*not offered for applying/);
	assert.doesNotMatch(facts(failed), /oms_changes/);
	assert.match(facts({ ...written, verified: { ...verified, hint: "its copy lacks .venv" } }), /FAILED[^]*\nits copy lacks \.venv\n/);
	assert.match(facts({ ...written, verified: { ...verified, passed: true, exit_code: 0 } }), /Its verify command passed in its copy: cargo test\n[^]*oms_changes/);
	const h = open([failed], { "agent.patch": patch, "agent.result": { run: failed } });
	t.after(() => h.hub.dispose());
	await h.settle();
	assert.match(h.text(), /d diff · v verdict/);
	await h.press(ENTER as string);
	assert.match(h.text(), /verify command failed with exit code 101/);
	await h.press("a");
	assert.match(h.text(), /Its verify command failed\. Apply patch w1 to \/w\? y apply/);
	// A queued run that waits for its plan says until when, in the list and in its report.
	const reset = Math.round(Date.now() / 1000) + 600;
	const parked = { ...base, id: "q1", status: "queued" as const, started_at: null, finished_at: null, activity: "waiting for reset", resume_at: reset };
	const w = open([parked], { "agent.result": { run: parked, text: "" }, "agent.output": { text: "", next: 0 } });
	t.after(() => w.hub.dispose());
	await w.settle();
	assert.match(w.text(), new RegExp(`waiting for reset ${clock(reset)}`));
});

test("the goal of the session is shown above the runs, and g and e pause and end it", async (t) => {
	const did: string[] = [];
	let line: string | undefined = "active · turn 3/20 · tests pass";
	const goal = { line: () => line, toggle: async () => void did.push("toggle"), stop: async () => void did.push("stop") };
	const h = open([base], {}, false, undefined, goal);
	t.after(() => h.hub.dispose());
	await h.settle();
	assert.match(h.text(), /\n goal active · turn 3\/20 · tests pass\n\n › ✓ review[^]*\n[^\n]*g pause\/resume · e end goal · /);
	// However long the goal, a narrow Hub shows how it stands and every key.
	line = `paused until 15:49 · turn 3/20 · ${"a long objective ".repeat(8)}`;
	for (const width of [60, 72]) assert.match(h.text(width).replace(/\s+/g, " "), /goal paused until 15:49 · turn 3\/20 [^]*g pause\/resume · e end goal [^]*esc close/, `${width}`);
	await h.press("g", "e");
	assert.deepEqual(did, ["toggle"]);
	assert.match(h.text(), /Press e again to end the goal\./);
	await h.press("e");
	assert.deepEqual(did, ["toggle", "stop"]);
	line = undefined;
	await h.press("g");
	assert.doesNotMatch(h.text(), /goal/);
	assert.deepEqual(did, ["toggle", "stop"]);
});

test("a narrow confirmation keeps the action keys visible", async (t) => {
	const deep = { ...written, cwd: "/workspace/long-project-name/very-deep-checkout" };
	const h = open([deep], { "agent.patch": patch });
	t.after(() => h.hub.dispose());
	await h.settle();
	h.resize(24);
	await h.press("a");
	let rows = h.hub.render(27);
	assert.match(rows.join("\n"), /Apply patch w1[^]*y apply/);
	assert.ok(rows.length <= 24);
	assert.ok(rows.every((row) => visibleWidth(row) <= 27));
	await h.press(ESC as string, "v");
	rows = h.hub.render(24);
	assert.match(rows.join("\n"), /Verdict on w1[^]*y accept[^]*n reject/);
	assert.ok(!h.calls.some(([m]) => m === "history.undo" || m === "agent.verdict"));
});

test("a verdict takes a second key, and two patches show what they share", async () => {
	const other: Run = { ...written, id: "w2", changed_files: ["M\told.ts", "A\tb.ts"] };
	const live: Run = { ...base, id: "l1", status: "running", finished_at: null, route: ["overlap: w1 (not judged yet) has changed a.ts"] };
	const idle: Run = { ...written, id: "w3", changed_files: [], patch: null, left_out: [], kept: null };
	const h = open([written, other, live, idle], { "agent.patch": patch, "agent.verdict": { run: written } });
	await h.settle();
	await h.press("v");
	assert.match(h.text(), /Verdict on w1: y accepted · n rejected/);
	await h.press(ESC as string);
	assert.equal(h.closed(), false);
	await h.press("v", "y", "m", DOWN as string, "d", "v", "n");
	assert.deepEqual(h.calls.filter(([m]) => m === "agent.verdict").map(([, p]) => p), [{ id: "w1", verdict: "accepted" }, { id: "w2", verdict: "rejected" }]);
	await h.press(ESC as string);
	assert.match(h.text(), /Also changed by w1: old\.ts/);
	await h.press(DOWN as string, "v");
	assert.match(h.text(), /overlap: w1[^]*no result to judge yet/);
	await h.press(DOWN as string);
	assert.match(h.text(), /No file was changed, whatever the report says/);
	h.hub.dispose();
});

test("opening a completed verification report checks Git once without polling", async (t) => {
	const point = { tree: "abc123", omitted: 1 };
	const job: Run = {
		...base, action: "job", route: [], provider: null, model: null,
		exit_code: 0, workspace_observation: { before: point, after: point },
	};
	const h = open([job], { "agent.result": { run: job, text: "Tests passed", workspace_comparison: "changed_since" } });
	t.after(() => h.hub.dispose());
	await h.settle();
	assert.ok(!h.calls.some(([m]) => m === "agent.result"));
	await h.press(ENTER as string);
	assert.match(h.text(), /exit code 0/);
	assert.match(h.text(), /differs from the job snapshots/);
	assert.match(h.text(), /Tests passed/);
	await h.hub.load();
	assert.deepEqual(h.calls.filter(([m]) => m === "agent.result"), [["agent.result", { id: job.id, check_workspace: true }]]);
});

test("a command on another computer lists once, by its machine and command", async (t) => {
	const remote: Run = { ...base, action: "remote", task: "train.sh\n--resume", cwd: "elsewhere", provider: null, model: null, route: [], exit_code: 2, status: "failed" };
	const h = open([{ ...remote, remote: { machine: "lab" } as Run["remote"] }], {});
	t.after(() => h.hub.dispose());
	await h.settle();
	const row = h.text().split("\n").find((l) => l.includes("remote")) ?? "";
	assert.match(row, /remote\s+lab: train\.sh \d+s exit 2\s+\[project elsewhere\] $/);
});

test("ordinary and live reports do not check the workspace", async (t) => {
	const jobs: Run[] = [
		{ ...base, action: "job", exit_code: 0 },
		{ ...base, action: "job", status: "running", finished_at: null, workspace_observation: { before: null, after: null } },
		base,
	];
	for (const run of jobs) {
		const h = open([run], { "agent.result": { run, text: "Output" } });
		t.after(() => h.hub.dispose());
		await h.settle();
		await h.press(ENTER as string);
		assert.deepEqual(h.calls.find(([m]) => m === "agent.result"), ["agent.result", { id: run.id }]);
	}
});

test("Hub labels interrupted output without calling a nonzero exit partial", async (t) => {
	const job: Run = { ...base, action: "job", provider: null, model: null, route: [], summary: "" };
	const cases: [Run, string, RegExp, RegExp][] = [
		[{ ...job, status: "cancelled" }, "first line", /Partial output[^]*first line/, /No output/],
		[{ ...job, status: "timed_out" }, "", /No output captured/, /Partial output/],
		[{ ...job, status: "failed", exit_code: 2 }, "test failed", /exit code 2[^]*test failed/, /Partial output/],
		[{ ...job, status: "running", finished_at: null }, "line so far", /Output so far[^]*line so far/, /Partial output/],
	];
	for (const [run, body, yes, no] of cases) {
		const h = open([run], { "agent.result": { run, text: body } });
		t.after(() => h.hub.dispose());
		await h.settle();
		await h.press(ENTER as string);
		assert.match(h.text(), yes);
		assert.doesNotMatch(h.text(), no);
	}
});

/** The lines below the list, then the report that enter opens. */
async function views(run: Run, text = "", width = 130): Promise<string[]> {
	const h = open([run], { "agent.result": { run, text } });
	h.resize(200);
	await h.settle();
	const pane = h.text(width);
	await h.press(ENTER);
	const report = h.text(width);
	h.hub.dispose();
	return [pane, report];
}

test("an interrupted worker's detail and report keep what it had said", async () => {
	const [pane, report] = await views({
		...base, status: "interrupted", summary: "half a finding",
		error: { kind: "interrupted", message: "the process that ran this worker ended before it finished" },
	});
	assert.match(pane ?? "", /half a finding/);
	assert.match(report ?? "", /Partial output:\n +half a finding/);
});

/**
 * A run as the core lists it once codex failed and claude took over: who runs it and the model
 * reported are new; its text, findings and usage are of the worker that ended, until the next one ends.
 */
const retried: Run = {
	...base, action: "delegate", mode: "write", provider: "claude", model: "opus", served_model: "claude-opus-5-5", status: "running", finished_at: null,
	activity: "→ Read a.txt", summary: "PRIOR text", findings: [{ severity: "high", text: "PRIOR finding" }], usage: { input_tokens: 900, output_tokens: 20, cached_tokens: 0 },
	route: ["deep profile matches `opus`", "overlap: w1 (not judged yet) has changed a.ts"],
	attempts: [{ provider: "codex", model: "gpt-9-sol", error: { kind: "quota_exhausted", message: "You have hit your usage limit." } }],
};

test("a run tried again elsewhere says why while it works, and whose output there is", async (t) => {
	const h = open([retried], { "agent.result": { run: retried, text: "PRIOR text" } });
	t.after(() => h.hub.dispose());
	await h.settle();
	assert.match(h.text(), /\n {3}→ Read a\.txt\n {3}overlap: w1 [^\n]+\n {3}\[r1 · delegate · claude opus high · running · \d+s\]\n {3}Attempt 1: codex gpt-9-sol · quota_exhausted: You have hit your usage limit\.\n {3}Selected model: opus\n {3}Provider-reported model: claude-opus-5-5\n/);
	assert.equal(h.text().match(/overlap: /g)?.length, 1);
	assert.doesNotMatch(h.text(), /PRIOR|Findings|900 tokens/, "nothing of the worker that ended reads as this one's");
	assert.deepEqual([...new Set(h.calls.map(([m]) => m))], ["agent.list"], "the list has it all");
	await h.press(ENTER);
	assert.match(h.text(), /Attempt 1: codex [^]*\n Output of the last worker that ended:\n PRIOR text\n/);
	assert.doesNotMatch(h.text(), /Output so far|Findings/);

	const cases: [Partial<Run>, string, RegExp, RegExp, RegExp][] = [
		// Between two workers the record still names the one that failed.
		[{ provider: "codex", model: "gpt-9-sol", served_model: null, status: "waiting", activity: "waiting: all places for claude are taken" }, "PRIOR text",
			/waiting: all places for claude are taken\n[^]*codex gpt-9-sol high · waiting · [^]*Attempt 1: codex gpt-9-sol · quota_exhausted/, /last worker that ended:\n +PRIOR/, /reported model|Findings|so far/],
		// The first worker: nothing failed, and no model is claimed before its provider names one.
		[{ attempts: [], findings: [], summary: "", served_model: null, activity: null }, "", /delegate · claude opus high · running · \d+s\]\n +Selected model: opus\n/, /No output yet/, /Attempt|reported model|last worker/],
		[{ attempts: [], findings: [], summary: "" }, "its own", /Selected model: opus\n/, /Output so far:\n +its own/, /Attempt|last worker/],
		// Once it ended, text and findings are of the worker that is named.
		[{ status: "succeeded", finished_at: 130, summary: "Fixed." }, "Fixed.", /Attempt 1: codex [^]*Findings, worst first in its report: 1 high\.[^]*Fixed\./, /Findings, [^]*Fixed\./, /last worker|so far/],
	];
	for (const [change, text, inPane, inReport, never] of cases) {
		const [pane = "", report = ""] = await views({ ...retried, ...change }, text);
		assert.match(pane, inPane);
		assert.match(report, inReport);
		for (const seen of [pane, report]) assert.doesNotMatch(seen, never);
	}
	// A command has neither attempts nor a model: its status alone, as before.
	const [job = ""] = await views({ ...base, action: "job", task: "make all", provider: null, model: null, effort: null, route: [], status: "running", finished_at: null });
	assert.match(job, /\n {3}running\n/);
	assert.doesNotMatch(job, /\[r1 · job/);
});

test("why a live run was tried again is whole and harmless at every width, in Korean and English", async (t) => {
	const evil = "\u001b]0;evil\u0007\u001b[2J\u009b2J\r\nError: forged";
	const tight = (text: string) => text.replace(/\s+/g, "");
	for (const why of ["You have hit your usage limit; it resets in 3 hours.", "사용 한도에 도달했습니다. 3시간 뒤에 다시 시도하세요."]) {
		const run: Run = {
			...retried, id: "r66337f1d8ae8eee6", task: "구문 분석기를 고치고 시험을 더한다 ".repeat(9), served_model: `claude-opus-5-5${evil}`, route: [],
			attempts: [{ provider: "codex", model: "gpt-9-sol", error: { kind: "quota_exhausted", message: `${why}${evil}` } }],
		};
		const many = Array.from({ length: 10 }, (_, i) => (i ? { ...run, id: `r${i}` } : run));
		const h = open(many, { "agent.result": { run, text: `이전 작업 PRIOR text${evil}` } });
		t.after(() => h.hub.dispose());
		await h.settle();
		for (const view of ["pane", "report"]) {
			for (const width of [39, 72, 100, 140]) {
				for (const rows of [24, 60]) {
					h.resize(rows);
					// A line that is cut ends in a reset of Pi's own.
					const lines = h.hub.render(width).map((line) => line.replaceAll("\u001b[0m", ""));
					const seen = lines.join("\n");
					for (const line of lines) assert.ok(visibleWidth(line) <= width, `${visibleWidth(line)} > ${width}`);
					assert.doesNotMatch(lines.join(""), /[\u0000-\u001f\u007f-\u009f]|0;evil/);
					assert.match(seen, /quota_exhausted/, `${view} of ${rows} rows at ${width}`);
					if (rows === 60) assert.ok(tight(seen).includes(tight(`quota_exhausted: ${why}`)), `${view} at ${width} cuts the reason:\n${seen}`);
					if (rows === 60 && view === "report") assert.match(seen, /\n Output of the last worker that ended:\n 이전 작업 PRIOR text/);
					// Wide enough for a line of facts to stay one: what a provider said begins none.
					if (width === 140) assert.doesNotMatch(seen.split("Output of")[0] ?? "", /^ +Error: forged/m);
				}
			}
			await h.press(ENTER);
		}
	}
});

test("an unreadable transcript preserves captured text and does not stop Hub refresh", async (t) => {
	const live: Run = { ...base, status: "running", finished_at: null };
	const replies: Record<string, unknown> = {
		"agent.list": { runs: [live] },
		"agent.output": { text: "captured work\n", next: 14 },
	};
	const h = open([], replies);
	t.after(() => h.hub.dispose());
	await h.settle();
	await h.press("t");
	const lists = h.calls.filter(([m]) => m === "agent.list").length;
	replies["agent.output"] = new Error("transcript unreadable");
	replies["agent.list"] = { runs: [{ ...live, status: "interrupted", finished_at: 120 }] };
	await h.hub.load();
	assert.ok(h.calls.filter(([m]) => m === "agent.list").length > lists);
	assert.match(h.text(), /captured work/);
	assert.match(h.text(), /transcript unreadable/);
	const reads = h.calls.filter(([m]) => m === "agent.output").length;
	await h.hub.load();
	assert.equal(h.calls.filter(([m]) => m === "agent.output").length, reads);
	await h.press(ESC);
	assert.match(h.text(), /Interrupted/iu);
	replies["agent.output"] = { text: "available again\n", next: 16 };
	await h.press("t");
	assert.match(h.text(), /available again/);
});

test("an open report follows its run to the end and keeps the place", async (t) => {
	const live = { ...written, status: "running", finished_at: null } as Run;
	const replies: Record<string, unknown> = { "agent.list": { runs: [live] }, "agent.result": { run: live, text: "half" } };
	const h = open([live], replies);
	t.after(() => h.hub.dispose());
	await h.settle();
	await h.press("\r");
	assert.match(h.text(), /Output so far[^]*half/);
	const reads = () => h.calls.filter(([method]) => method === "agent.result").length;
	const before = reads();
	await h.hub.load();
	await h.settle();
	assert.equal(reads(), before, "a run at work is not read again");
	replies["agent.list"] = { runs: [written] };
	replies["agent.result"] = new Error("the core stopped");
	await h.hub.load();
	await h.settle();
	assert.match(h.text(), /half/, "what was read stays when the last read fails");
	replies["agent.result"] = { run: written, text: "the whole answer" };
	await h.hub.load();
	await h.settle();
	assert.match(h.text(), /the whole answer/);
	assert.doesNotMatch(h.text(), /Output so far/);
	await h.hub.load();
	await h.settle();
	assert.equal(reads(), before + 2, "and then once only");
});

test("a file selected in the diff gets a preview and a separate confirmation bound to its tree", async (t) => {
	const tree = "f".repeat(40);
	const preview = { files: [{ path: "z.ts" }], total: 1, conflicts: [], entry: { id: "c71" } };
	const h = open([written], { "agent.patch": { ...patch, tree }, "history.undo": preview });
	t.after(() => h.hub.dispose());
	await h.settle();
	await h.press("d");
	h.text();
	await h.press("n", "n", "n", "f");
	assert.match(h.text(), /Apply only z.ts from w1/);
	const selection = { cwd: "/w", id: "w1", forward: true, expected_tree: tree, files: ["z.ts"] };
	const calls = () => h.calls.filter(([method]) => method === "history.undo").map(([, params]) => params);
	assert.deepEqual(calls(), [{ ...selection, dry_run: true }]);
	await h.press("n");
	assert.equal(calls().length, 1);
	await h.press("f");
	assert.match(h.hub.render(30).join(" ").replace(/[^\w.?]+/g, " "), /Recheck separately\. y apply/, "a narrow pane keeps the caution");
	await h.press("y");
	assert.deepEqual(calls().at(-1), selection);
	assert.match(h.text(), /Applied as c71/);
});
