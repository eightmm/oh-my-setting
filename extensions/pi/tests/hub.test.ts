import assert from "node:assert/strict";
import { test } from "node:test";
import { visibleWidth } from "@earendil-works/pi-tui";
import { Hub, type HubHost } from "../src/hub.ts";
import type { Run } from "../src/protocol.ts";

const base: Run = {
	id: "r1", action: "review", mode: "read_only", task: "check \u001b[31mthis", cwd: "/w", session: "s",
	provider: "codex", model: "gpt-9-sol", served_model: null, effort: "high", status: "succeeded",
	created_at: 100, started_at: 100, finished_at: 112, activity: null, summary: "All fine.",
	findings: [], evidence: [], tools: 1, changed_files: [], patch: null, root: null, left_out: [], kept: null, error: null, usage: null,
	route: ["deep profile matches `sol`"], attempts: [], provider_session: null, verdict: null,
	name: null, exit_code: null, log: null,
};

function open(runs: Run[], replies: Record<string, unknown> = {}) {
	const calls: [string, unknown][] = [];
	let rows = 40;
	let closed = false;
	const host: HubHost = {
		core: {
			call: (async (method: string, params: unknown) => {
				calls.push([method, params]);
				const reply = replies[method] ?? { runs };
				if (reply instanceof Error) throw reply;
				return reply;
			}) as HubHost["core"]["call"],
		},
		cwd: "/w",
		main: async () => "main m: local",
		theme: { fg: (_c: string, t: string) => t, bold: (t: string) => t } as HubHost["theme"],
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

test("selection, report and escape", async () => {
	const failed: Run = { ...base, id: "r2", cwd: "/x/other", status: "failed", error: { kind: "timeout", message: "no result" }, summary: "" };
	const report = { "agent.result": { run: base, text: "Full report text" } };
	const h = open([base, failed], report);
	await h.settle();
	assert.match(h.text(), /› ✓ review {3}codex gpt-9-sol high 12s {2}check this/);
	await h.press(DOWN as string);
	assert.match(h.text(), /› ✗ .*\[other\] check this[^]*Error: timeout: no result/);
	await h.press(UP as string, ENTER as string);
	assert.match(h.text(), /deep profile matches[^]*Full report text/);
	await h.press(ESC as string);
	assert.equal(h.closed(), false);
	await h.press(ESC as string);
	assert.equal(h.closed(), true);
	h.hub.dispose();
});

test("a command shows itself and its exit code", async () => {
	const job: Run = {
		...base, action: "job", mode: "write", task: "make all\nmake check", provider: null, model: null, effort: null,
		status: "failed", error: { kind: "command_failed", message: "exit code 2" }, exit_code: 2, log: "/s/transcript.txt", summary: "a.c:3: error", tools: 0, route: [],
	};
	const h = open([job, { ...job, id: "r2", name: "the build", status: "succeeded", error: null, exit_code: 0 }]);
	await h.settle();
	assert.match(h.text(), /› ✗ job {6}make all 12s exit 2 *\n[^]*✓ job {6}the build 12s {2}make all/);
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
	const h = open([live], { "agent.output": { text: `${text}\n`, next: 10 }, "agent.cancel": { run: live } });
	await h.settle();
	assert.match(h.text(), /→ Read a\.txt/);
	await h.press("t");
	assert.match(h.text(), /line 499/);
	await h.press(UP as string);
	const top = h.text();
	assert.doesNotMatch(top, /line 499/);
	await h.hub.load();
	assert.doesNotMatch(h.text(), /line 499/, "reading back is not interrupted by new output");
	assert.deepEqual(h.calls.findLast(([m]) => m === "agent.output")?.[1], { id: "r1", offset: 10 });
	await h.press(END as string);
	assert.match(h.text(), /line 499/);
	await h.press("x");
	assert.deepEqual(h.calls.find(([m]) => m === "agent.cancel")?.[1], { id: "r1" });
	h.hub.dispose();
});

test("x stops the run on screen, not a newer one, and a refusal is shown", async () => {
	const run = (id: string): Run => ({ ...base, id, status: "running", finished_at: null });
	const replies: Record<string, unknown> = { "agent.list": { runs: [run("a")] }, "agent.output": { text: "of a", next: 1 } };
	const h = open([], replies);
	await h.settle();
	await h.press("t");
	replies["agent.list"] = { runs: [run("b"), run("a")] };
	await h.hub.load();
	await h.press("x");
	replies["agent.cancel"] = new Error("agent.cancel failed");
	await h.press(ESC as string, "x");
	assert.deepEqual(h.calls.filter(([m]) => m === "agent.cancel").map(([, p]) => p), [{ id: "a" }, { id: "a" }]);
	assert.match(h.text(), /agent\.cancel failed/);
	h.hub.dispose();
});

test("limits and models are fetched once, on demand", async () => {
	const provider = {
		id: "kiro", provider: "kiro", vendor: "multiple", transport: "official_cli", program: "/bin/kiro-cli", version: "3", auth: "ok",
		auth_method: "BuilderId", plan: "kiro pro", account: "0a1b2c3d", state: "exhausted", billing: "subscription", models_source: "x", notes: ["a note"],
		models: [{ id: "m1", efforts: ["low"], default_effort: null, quota_group: null, context_window: 272000 }], checked_at: 1,
		quota: { windows: [{ id: "monthly", group: null, used_percent: 3.9, resets_at: null }], overage: "unknown", observed_at: 1, source: "x" },
		supports: { streaming: true, resume: true, read_only: true, write: false },
	};
	const h = open([], { "agent.list": { runs: [] }, "providers.list": { providers: [provider] } });
	await h.settle();
	assert.match(h.text(), /No agents yet/);
	await h.press(TAB as string);
	assert.match(h.text(), /kiro: logged in, subscription \(kiro pro\), used monthly 3%, credits unknown, plan used up[^]*#0a1b2c3d[^]*a note/);
	await h.press(TAB as string);
	assert.match(h.text(), /\[low\] 272k: m1/);
	assert.equal(h.calls.filter(([m]) => m === "providers.list").length, 1);
	h.hub.dispose();
});
