import assert from "node:assert/strict";
import { test } from "node:test";
import { visibleWidth } from "@earendil-works/pi-tui";
import type { GitState, Hosted, Machine, Provider, Run, Work } from "../src/protocol.ts";
import { clock, middle, provider as describe, who } from "../src/format.ts";
import { goesOn, Hud, type HudHost } from "../src/hud.ts";
import { above } from "../src/pane.ts";
import { elsewhere, repository } from "../src/status.ts";
import { activity, band, column, command, compact, goal, hosted, label, NARROW, needed, type Paint, quota, span, type View, work } from "../src/view.ts";

const now = 1_800_000_000;
const theme: Paint = { fg: (_c, t) => t, bold: (t) => t };
const WIDTHS = [39, 40, 60, 72, 80, 100, 120, 140, 160, 200];

type Row = [id: string, group: string | null, used: number, resets: number | null];

const provider = (id: string, rows?: Row[], extra: Partial<Provider> = {}, at = now): Provider => ({
	id, provider: id, vendor: id, transport: "cli", program: `/bin/${id}`, version: "1", auth: "ok", auth_method: null, plan: null, account: null, state: "available",
	billing: "subscription", models: [], models_source: "", sandbox: null, notes: [], checked_at: now,
	quota: rows
		? { windows: rows.map(([w, group, used_percent, resets_at]) => ({ id: w, group, used_percent, resets_at })), overage: "disabled", observed_at: at, source: "test" }
		: null,
	capabilities: {},
	...extra,
});

const git = (extra: Partial<GitState> = {}): GitState => ({
	name: "oh-my-setting", linked: false, branch: "main", commit: "abc1234", ahead: 0, behind: 0, changed: 0, staged: 0, untracked: 0, conflicts: 0, added: 0, deleted: 0, ...extra,
});

const github = (checks: Partial<Hosted["checks"]> = {}, pull?: Partial<NonNullable<Hosted["pull"]>>): Hosted => ({
	repo: "someone/thing", commit: "abc1234def", pushed_at: now,
	checks: { state: "passed", passed: 12, failed: 0, pending: 0, cancelled: 0, skipped: 0, unseen: 0, bad: [], ...checks },
	pull: pull ? { repo: "someone/thing", number: 142, title: "t", url: "u", state: "open", base: "main", commit: "abc1234def", here: true, checks: "passed", review: null, unresolved: 0, remarked_at: null, merge: "clean", merged_as: null, ...pull } : null,
});

const run = (n: number, extra: Partial<Run> = {}): Run =>
	({
		id: `r${n}`, action: "delegate", task: "조사 한글 작업 🚀 그리고 더 긴 설명", status: "running", provider: `agent${n}`, model: "모델/긴이름", served_model: null, effort: "high", created_at: now - 100, started_at: now - 90, finished_at: null,
		activity: "파일을 읽는 중 🚀 src/한글경로/아주긴이름의파일.ts", error: null, summary: "", route: [], ...extra,
	}) as Run;

// Korean and emoji are two columns wide; long names must still fit.
const heavy = (): View => ({
	cwd: "/home/u/프로젝트",
	git: git({ name: "아주긴저장소이름-🚀-repository", branch: "feature/한글-브랜치-🚀-아주아주아주긴이름", changed: 3, untracked: 2, added: 40, deleted: 7, staged: 1, ahead: 2, behind: 3, conflicts: 1 }),
	hosted: github({ state: "failed", failed: 3, pending: 4 }, { review: "changes_requested", unresolved: 12, merge: "dirty", base: "release/한글-브랜치-🚀-아주아주긴이름" }),
	objective: "한글로 된 아주 긴 목표를 여러 줄에 걸쳐 설명하는 문장입니다 🚀 ".repeat(6),
	doing: { text: "bash 한글 명령어 --아주긴옵션 🚀 ".repeat(8), at: now - 12 },
	providers: ["a", "b", "c", "d", "e"].map((id, i) =>
		provider(`계정-${id}`, [["5h", null, 10 * i, now + 3600 * (i + 1)], ["weekly", null, 90 - i, now + 86400 * 3], ["g-5h", "g", 5, null], ["g-weekly", "g", 99, now + 7200]]),
	),
	using: ["계정-b"],
	runs: Array.from({ length: 8 }, (_, i) => run(i, i % 2 ? { status: "failed", finished_at: now - 5, error: { kind: "실패-종류", message: "m" } } : {})),
	elsewhere: { work: [job("한글-상태 ".repeat(9), { machine: "아주긴이름의-클러스터-🚀" }), job("RUNNING")], machines: [machine()] },
	attention: ["첫째 질문이 기다립니다 🚀 ".repeat(5), "둘째", "셋째"],
	problem: undefined,
});

test("a job shows its command, and its exit code when it failed", () => {
	const job = (n: number, extra: Partial<Run>) => run(n, { action: "job", provider: null, model: null, effort: null, started_at: now - 12, activity: "", name: "npm test", ...extra });
	const failed = { status: "failed", finished_at: now, exit_code: 2, error: { kind: "command_failed", message: "exit code 2" } } as const;
	const view: View = { cwd: "/w", using: [], attention: [], providers: [], runs: [job(1, {}), job(2, failed), job(3, { name: "한글 명령어 ".repeat(20) })] };
	// Above the editor they are counted; the pane lists them.
	assert.equal(compact(view, theme, 120, now).join("\n"), "✗ 1 failed   ● commands 2 running");
	const side = column(view, theme, 40, 50, now);
	assert.match(side.join("\n"), /^ now\n main · idle\n commands · 2 running · 1 failed\n ● job npm test · 12s\n ✗ job npm test · 12s exit 2\n ● job 한글 [^\n]*…[^\n]* · 12s\n/);
	assert.ok(side.every((line) => visibleWidth(line) <= 40));
	// Commands are not counted as agents; a narrow pane gives each its line.
	const mixed = { ...view, runs: [run(9, {}), ...view.runs] };
	assert.match(compact(mixed, theme, 120, now).join("\n"), /✗ 1 failed {3}● agents 1 running {3}● commands 2 running/);
	assert.match(column(mixed, theme, 80, 50, now).join("\n"), /\n agents · 1 running +commands · 2 running · 1 failed\n/);
	assert.match(column(mixed, theme, 38, 6, now).join("\n"), /\n agents · 1 running\n commands · 2 running · 1 failed\n ● agent9 [^\n]*\n … \d+ lines hidden$/);
	for (const width of [38, 80, 120]) for (const height of [4, 5, 6, 9]) {
		const rows = band(mixed, theme, width, height, now);
		assert.ok(rows.length <= height && rows.every((row) => visibleWidth(row) <= width), `${width}x${height}`);
	}
	// The end tells two commands apart, so it is not cut a second time.
	const long = { ...view, runs: [job(4, { name: "set -e; cd ~/git/somewhere/extensions/pi; npm run typecheck; cargo test --test it" })] };
	assert.match(column(long, theme, 60, 50, now).join("\n"), /● job set -e;[^\n…]*…[^\n…]*--test it · 12s\n?/);
});

test("no line is wider than the width, whatever the text and the mode", () => {
	for (const width of WIDTHS) {
		for (const minimal of [false, true]) {
			for (const line of compact(heavy(), theme, width, now, minimal)) {
				assert.ok(visibleWidth(line) <= width, `compact${minimal ? " minimal" : ""} ${width}: ${visibleWidth(line)} in ${JSON.stringify(line)}`);
			}
		}
	}
	for (const width of [12, 20, 38, 60]) {
		for (const line of column(heavy(), theme, width, 60, now)) assert.ok(visibleWidth(line) <= width, `column ${width}: ${JSON.stringify(line)}`);
	}
});

test("compact keeps to its line budget and minimal to one line", () => {
	for (const width of WIDTHS) {
		const view = heavy();
		const lines = compact(view, theme, width, now);
		assert.ok(lines.length >= 1);
		assert.ok(lines.length <= (width < NARROW ? 2 : 4), `${width}: ${lines.length} lines`);
		assert.ok(lines.filter((l) => l.startsWith("! ")).length <= 1, "at most one alert line");
		assert.match(lines.join("\n"), /\+\d+/, "what found no room is counted");
		assert.equal(compact(view, theme, width, now, true).length, 1, `minimal ${width}`);
		// What must not be missed comes first.
		assert.match(compact(view, theme, width, now, true)[0] ?? "", /^!/);
	}
	const waits = { ...heavy(), attention: ["another project waits for you: /oms projects", "type /reload to use the version of OMS that was installed since this Pi began"] };
	assert.match(compact(waits, theme, 80, now)[0] ?? "", /another project waits.*\+1/, "a second notice is counted");
	assert.deepEqual(compact({ ...heavy(), attention: [], runs: [], providers: [], git: undefined, hosted: undefined, elsewhere: undefined }, theme, 80, now, true), []);
});

test("usage never hides what the agents did, in any layout or width", () => {
	const view: View = {
		cwd: "/w", using: [], attention: ["a question waits"],
		providers: Array.from({ length: 8 }, (_, i) => provider(`acct-${i}`, [["5h", null, 50, now + 3600], ["weekly", null, 70, now + 86400]])),
		runs: [run(0), run(1), run(2), run(3, { status: "succeeded", finished_at: now - 5 }), run(4, { status: "succeeded", finished_at: now - 5 }), run(5, { status: "failed", finished_at: now - 5, error: { kind: "x", message: "m" } })],
	};
	for (const width of WIDTHS) {
		for (const minimal of [false, true]) {
			const text = compact(view, theme, width, now, minimal).join("\n");
			if (/% left|limits/.test(text)) assert.match(text, /✗ ?1\b|1 failed/, `${minimal ? "minimal" : "compact"} ${width}: limits shown, the failure not: ${text}`);
		}
	}
	// Beside changes, a PR and a command that runs, a line has room for the failure only if it comes first.
	const git = { root: "/w", branch: "b", linked: false, staged: 0, changed: 3, added: 40, removed: 7, untracked: 0, conflicts: 0, ahead: 1, behind: 0 } as unknown as View["git"];
	const busy = { ...view, git, runs: [...view.runs, run(6, { action: "job", name: "npm test" })] };
	for (const width of [80, 90, 100, 110, 140]) assert.match(compact(busy, theme, width, now).join("\n"), /1 failed/, `${width}`);
	for (const width of [40, 60]) {
		const side = column(view, theme, width, 14, now).join("\n");
		if (/subscriptions/.test(side)) assert.match(side, /1 failed/, `column ${width}: ${side}`);
	}
	// So the test is never empty: what the agents did and the limits both stand.
	const wide = compact(view, theme, 120, now).join("\n");
	assert.match(wide, /1 failed/);
	assert.match(wide, /% left/);
});

test("a plan shows what is left, rounded down and never made up", () => {
	const text = (p: Provider, at = now) => quota(p, theme, at);
	const one = (used: number) => text(provider("codex", [["weekly", null, used, now + 3 * 86400]]));
	for (const [used, said] of [
		[0, / 100% left · week · 3d$/],
		[0.4, / 99% left · week/],
		[86.9, / 13% left · week/],
		[89, / 11% left · week/],
		[90, / 10% left · low · week/],
		[99.5, / <1% left · low · week/],
		[99.99, / <1% left · low · week/],
		[100, / used up · week · 3d$/],
		[130, / used up · week/],
		[-20, / 100% left · week/],
	] as [number, RegExp][]) assert.match(one(used), said, `used ${used}`);
	for (const used of [0, 99.5, 100]) assert.doesNotMatch(one(used), /[█░]/);
	assert.match(one(100), /0% used up/);
	// The core calls a plan used up a little before 100% where going on may bill credits.
	assert.equal(text(provider("codex", [["weekly", null, 98.5, now + 3 * 86400]], { state: "exhausted" })), "codex used up · week · 3d");
	assert.match(quota(provider("codex", [["weekly", null, 8, null]]), { ...theme, bold: (s) => `[${s}]` }, now), /\[92%\] left/);
	// Colour for state only: green, yellow from a quarter left, red from a tenth.
	const marked: Paint = { fg: (c, t) => `<${c}>${t}`, bold: (t) => t };
	const share = (used: number) => /<(\w+)>\d+%/.exec(quota(provider("codex", [["weekly", null, used, null]]), marked, now))?.[1];
	assert.deepEqual([74, 75, 89, 90].map(share), ["success", "warning", "warning", "error"]);
	assert.doesNotMatch(one(50), /!/);

	// After its reset a window says nothing until the next reading, and binds nothing.
	const past = text(provider("claude", [["5h", null, 40, now - 1]]));
	assert.match(past, /5h was reset/);
	assert.doesNotMatch(past, /%/);
	assert.match(text(provider("claude", [["5h", null, 95, now - 1], ["weekly", null, 20, now + 86400]])), / 80% left · week/);
	// Old readings say how old they are; fresh ones do not.
	assert.match(text(provider("claude", [["5h", null, 40, now + 60]], {}, now - 2400)), /read 40m ago/);
	assert.match(text(provider("claude", [["5h", null, 40, now + 60]], {}, now - 7200)), /read 2h ago/);
	assert.doesNotMatch(text(provider("claude", [["5h", null, 40, now + 60]], {}, now - 60)), /read/);
	// One row an account; where each limit covers a group of models, a part for each group,
	// the tightest first: agy's real reading, and its short form.
	const agy = provider("agy", [["gemini-weekly", "gemini", 99.73, now + 49 * 3600], ["gemini-5h", "gemini", 0, now + 3 * 3600], ["3p-weekly", "3p", 8.94, now + 5 * 86400], ["3p-5h", "3p", 0, now + 3 * 3600]]);
	assert.equal(text(agy), "agy Gemini <1% left · low · 2d | Claude/GPT 91% left · 5d");
	assert.equal(quota(agy, theme, now, false), "agy G <1% · C 91%");
	// Limits of one model beside the plan's own stay one row: the binding one.
	assert.equal(text(provider("claude", [["weekly", null, 85.8, now + 37 * 3600], ["fable-weekly", "fable", 2.5, now + 37 * 3600]])), "claude 14% left · week · 37h");
	// A reading that stands in for one that failed says how old it is, however recent.
	const kept = provider("codex", [["weekly", null, 92, now + 3 * 86400]], {}, now - 240);
	assert.equal(text(kept), "codex 8% left · low · week · 3d");
	kept.quota!.kept = true;
	assert.equal(text(kept), "codex 8% left · low · week · 3d · read 4m ago");
	// A refusal beside the limits names its cause and borrows no reset of theirs, now or hours later.
	const edu = provider("codex-work", [["5h", null, 0, now + 3600], ["weekly", null, 20, now + 5 * 86400], ["spend_limit", null, 100, null]]);
	const spent = "codex-work spend limit reached · admin's setting; may bill credits · reset unknown";
	assert.equal(text(edu), spent);
	assert.equal(text(edu, now + 7200), `${spent} · read 2h ago`);
	assert.match(text(provider("codex", [["weekly", null, 100, now + 86400], ["ordinary_usage_off", null, 100, null]])), /codex plan usage off · only credits would run · reset unknown$/);
	assert.doesNotMatch(describe({ ...edu, state: "exhausted" }), /used up/);
	const unread = provider("claude", [["window_unread", null, 100, null]], { state: "exhausted" });
	assert.match(text(unread), /limit unread · remaining allowance unknown/);
	assert.match(describe(unread), /unknown: a plan limit/);
	assert.doesNotMatch(describe(unread), /0%|used up|none:/);
	// Refusals in the provider's own words, as the core names them.
	assert.match(text(provider("codex", [["weekly", null, 20, now + 86400], ["reached:workspace_member_credits_depleted", null, 100, null]])), /codex limit reached · Codex: workspace member credits depleted · reset unknown$/);
	assert.match(text(provider("claude", [["weekly", null, 20, now + 86400], ["locked:payment_failed", null, 100, null]])), /claude plan locked · Claude: payment failed · reset unknown$/);
	assert.match(describe(edu), /left 5h 100% [^,]*, weekly 80% [^,]*, none: Codex reports the workspace spend limit reached, the admin's setting; whether a run would use the plan or credits is unknown, reset unknown, credits/);
	// Plain words for the names of limits; a model's own name stays as it is.
	const named = (id: string, group: string | null = null) => label({ id, group, used_percent: 0, resets_at: null });
	assert.deepEqual(
		[named("weekly"), named("monthly"), named("5h"), named("plan"), named("fable-weekly", "fable"), named("3p-weekly", "3p"), named("gemini-5h", "gemini"), named("gpt-6-codex-weekly", "gpt-6-codex")],
		["week", "month", "5h", "plan", "Fable · week", "Claude/GPT · week", "Gemini · 5h", "gpt-6-codex · week"],
	);
});

test("what is not known is said and no number stands in for it", () => {
	for (const [p, said] of [
		[provider("claude"), /limits unknown/],
		[provider("pi-work", undefined, { provider: "pi" }), /^pi-work Pi reports no limits$/],
		[provider("kiro", undefined, { auth: "required" }), /login required/],
		[provider("kiro", [["m", null, 5, null]], { auth: "required" }), /login required/],
		[provider("claude-api", undefined, { billing: "metered" }), /paid API/],
		[provider("claude-api", [["m", null, 5, null]], { billing: "metered" }), /paid API/],
	] as [Provider, RegExp][]) {
		const out = quota(p, theme, now);
		assert.match(out, said);
		assert.doesNotMatch(out, /\d|%/, out);
	}
	assert.match(quota(provider("codex-work"), theme, now, true, true), /^codex-work limits unknown · in use$/);
	// Pi: a row for each provider in it, by how it is paid; no limits, since Pi reads none.
	const model = (id: string, billing: Provider["billing"], execution_location: "cloud" | "local" | "remote" = "cloud") => ({
		id, efforts: [], default_effort: null, quota_group: id.split("/")[0] ?? null, context_window: null, billing, execution_location,
	});
	const pi = provider("pi", undefined, {
		models: [
			model("github-copilot/claude-sonnet-9", "subscription"),
			model("github-copilot/gpt-9", "subscription"),
			model("minimax/m-9", "unknown"),
			model("deepinfra/any", "metered"),
			model("ollama/qwen-9-coder-32b-instruct-q4", "local", "local"),
			model("lab/qwen-9-big", "local", "remote"),
		],
	});
	const rows = column({ ...heavy(), attention: [], providers: [pi] }, theme, 60, 200, now).join("\n");
	assert.match(rows, /\n subscriptions\n github-copilot +no quota data\n minimax +billing unknown\n deepinfra +paid API/);
	assert.match(rows, /\n local\n [^\n]*qwen-9[^\n]*not checked\n remote\n [^\n]*qwen-9-big +not checked$/);
	const loading = compact({ ...heavy(), providers: undefined, attention: [] }, theme, 80, now).join("\n");
	assert.match(loading, /limits: loading/);
	assert.match(compact({ ...heavy(), providers: undefined, problem: "limits: core stopped", attention: [] }, theme, 80, now).join("\n"), /core stopped/);
	assert.doesNotMatch(compact({ ...heavy(), providers: [provider("agy", [["w", null, 5, null]], { program: null })], attention: [] }, theme, 200, now).join("\n"), /agy/);
	// Who pays for Pi's own model is said only when it is news, and then in the limits.
	const billed = { ...heavy(), attention: [], billing: { text: "Pi's model: billing unknown", ok: true } };
	assert.match(column(billed, theme, 60, 200, now).join("\n"), /\n subscriptions\n Pi's model: billing unknown\n/);
	assert.match(compact(billed, theme, 200, now).join("\n"), /Pi's model: billing unknown/);
	assert.doesNotMatch(column(heavy(), theme, 60, 200, now).join("\n"), /billing|subscription\b/);
});

test("a repository is shown as it is", () => {
	const side = (g: GitState | undefined, width = 38) => column({ ...heavy(), git: g, attention: [] }, theme, width, 60, now).join("\n");
	assert.match(side(git({ branch: null, commit: "abc1234" })), /detached abc1234/);
	assert.doesNotMatch(side(git({ branch: null, commit: null })), /undefined|null/);
	assert.match(side(git({ linked: true })), /linked worktree/);
	assert.doesNotMatch(side(git()), /linked worktree/);
	assert.match(side(git({ name: null, branch: null, commit: null })), /not a Git repository/);
	assert.match(side(undefined), /…/);
	assert.match(side(git({ conflicts: 2 })), /✗ 2 in conflict/);
	assert.match(side(git({ ahead: 2, behind: 3 })), /↑2[^]*↓3/);
	assert.match(side(git({ ahead: null, behind: null })), /main/);
	// A repository that is even with its upstream and clean says nothing of work.
	assert.deepEqual(work(git(), theme), []);
	assert.deepEqual(work(undefined, theme), []);
	assert.deepEqual(work(git({ name: null }), theme), []);
	assert.deepEqual(work(git({ changed: 1 }), theme), ["1 file"]);
	assert.equal(work(git({ changed: 2, untracked: 1, staged: 2, ahead: 1, behind: 4, added: 5, deleted: 6, conflicts: 1 }), theme).join(" · "), "✗ 1 in conflict · 2 files +5 −6 · 1 new · 2 staged · ↑1 ↓4");
	// A partial clone may lack what is needed to count its lines.
	const unknown = git({ changed: 2, added: null, deleted: null });
	assert.equal(work(unknown, theme).join(" · "), "2 files");
	assert.match(repository(unknown), /; 2 changed$/);
	assert.match(repository(git({ changed: 2, added: 5 })), /; 2 changed \(\+5 -0\)$/);
	assert.match(side(git({ changed: 16, added: 519, deleted: 40, untracked: 54, commit: "9309547a" })), /^ oh-my-setting · main 9309547a\n 16 files \+519 −40 · 54 new$/m);
	assert.match(compact({ ...heavy(), attention: [] }, theme, 120, now).join("\n"), /✗ 1 in conflict/);
});

test("a green light is shown for the commit here only, and nothing without checks", () => {
	const line = (on?: Hosted | null) => hosted(on, theme).join(" ");
	for (const [on, said] of [
		[undefined, ""],
		[null, ""],
		[github({ state: "no_checks", passed: 0 }), ""],
		[{ ...github({ state: "unknown", passed: 0 }), pushed_at: null }, ""],
		[github(), "✓ CI 12/12"],
		[github({ state: "pending", passed: 3, pending: 9 }, {}), "PR #142 ● CI 9 of 12 running"],
		[github({ state: "failed", failed: 1, pending: 2 }), "✗ CI 1 of 15 failed, 2 running"],
		[github({ state: "cancelled", cancelled: 1 }), "■ CI 1 cancelled"],
		[github({ state: "no_checks", passed: 0 }, {}), "PR #142 no checks"],
		[{ ...github({ state: "unknown", passed: 0 }, { here: false, commit: "999888777666" }), pushed_at: null }, "PR #142 at 99988877, not here"],
		[github({}, { review: "approved", unresolved: 1 }), "PR #142 ✓ CI 12/12 approved 1 open remark"],
		[github({}, { state: "merged", unresolved: 3, merge: "dirty" }), "PR #142 merged ✓ CI 12/12"],
		[github({}, { state: "draft", review: "changes_requested", merge: "dirty" }), "PR #142 draft ✓ CI 12/12 changes requested conflicts with main"],
	] as [Hosted | null | undefined, string][]) assert.equal(line(on), said);
	assert.match(column({ ...heavy(), hosted: github({}, {}) }, theme, 38, 60, now).join("\n"), /PR #142 · ✓ CI 12\/12/);
});

test("text of workers and the model cannot reach the terminal as a sequence", () => {
	const dirty = "\x1b[31mred\x1b]0;title\x07\x1b[2J line\x07\r\u009b1m end";
	const view: View = {
		...heavy(),
		objective: dirty,
		doing: { text: dirty, at: now },
		attention: [dirty],
		problem: dirty,
		providers: undefined,
		runs: [
			run(1, { activity: dirty, provider: dirty, task: dirty, served_model: dirty }),
			run(2, { status: "failed", finished_at: now - 1, error: { kind: dirty, message: dirty } }),
		],
	};
	const out = [...compact(view, theme, 200, now), ...compact(view, theme, 80, now, true), ...column(view, theme, 60, 60, now)].join("\n");
	// Only the reset that follows a cut is ours.
	assert.doesNotMatch(out.replaceAll("\x1b[0m", ""), /[\u001b\u0007\r\u0080-\u009f]/);
	assert.match(out, /red/);
});

test("a line holds no line break, however many lines the text has", () => {
	const many = "first\nsecond\r\nthird";
	const fields: [string, Partial<View>][] = [
		["attention", { attention: [many] }],
		["problem", { providers: undefined, problem: many }],
		["activity", { runs: [run(1, { activity: many })] }],
		["error", { runs: [run(1, { status: "failed", finished_at: now - 1, error: { kind: many, message: many } })] }],
		["provider", { runs: [run(1, { provider: many })] }],
		["task and model", { runs: [run(1, { task: many, model: many }), run(2, { status: "succeeded", finished_at: now - 1, served_model: many })] }],
		["objective", { objective: many }],
		["doing", { doing: { text: many, at: now } }],
	];
	for (const [name, change] of fields) {
		const view = { ...heavy(), ...change };
		for (const line of [...compact(view, theme, 200, now), ...compact(view, theme, 60, now, true), ...column(view, theme, 38, 60, now)]) {
			assert.doesNotMatch(line, /[\r\n]/, `${name}: ${JSON.stringify(line)}`);
		}
	}
});

test("no name carries an escape sequence to the terminal", () => {
	const evil = "app\x1b]52;c;aGk=\x07\x1b[2J";
	const view = { ...heavy(), git: git({ name: evil, branch: evil }), doing: { text: `bash ${evil}`, at: now }, providers: [provider(evil, [[evil, null, 5, null]])], cwd: `/x/${evil}` };
	for (const seen of [view, { ...view, git: undefined }]) {
		for (const line of [...compact(seen, theme, 200, now), ...column(seen, theme, 60, 60, now)]) {
			// Pi's own cut ends with a colour reset.
			assert.doesNotMatch(line.replaceAll("\x1b[0m", ""), /[\x1b\x07]/);
		}
	}
});

test("the column never exceeds its height or width and keeps the urgent part", () => {
	const view = heavy();
	for (const height of [1, 2, 3, 6, 10, 24, 60, 200]) {
		for (const width of [10, 38, 50]) {
			const lines = column(view, theme, width, height, now);
			assert.ok(lines.length <= height, `${width}x${height}: ${lines.length}`);
			assert.ok(lines.length >= 1);
			for (const line of lines) assert.ok(visibleWidth(line) <= width, `${width}x${height}: ${JSON.stringify(line)}`);
		}
	}
	const low = column(view, theme, 38, 8, now);
	assert.equal(low.length, 8);
	assert.match(low.at(-1) ?? "", /… \d+ lines hidden/);
	assert.match(low.join("\n"), /needs you/, "what needs the user comes before the plans");
	const tall = column(view, theme, 38, 200, now).join("\n");
	assert.doesNotMatch(tall, /lines? hidden/);
	assert.match(tall, /^ now\n needs you · [^]*\n main · 한글 · 명령어 · 12s\n goal [^]*\n agents · 4 running · 4 failed\n commands · 2 running\n ● agent0 [^\n]* · 1m\n [^]*\n work\n [^]*\n subscriptions\n /);
	// As many agents as there are rows for, the rest counted with where to see them; without a request or runs "now" says only that nothing runs.
	const many = { ...view, elsewhere: undefined, runs: Array.from({ length: 12 }, (_, i) => run(i)) };
	const twelve = column(many, theme, 38, 200, now).join("\n");
	assert.equal(twelve.match(/● /g)?.length, 12);
	assert.doesNotMatch(twelve, /more/);
	const cut = column(many, theme, 38, 16, now).join("\n");
	assert.ok((cut.match(/● /g)?.length ?? 0) < 12);
	assert.match(cut, /(\/oms agents|lines? hidden)$/m, "what is cut is counted");
	const now12 = band(many, theme, 140, 16, now).join("\n");
	assert.match(now12, /\+\d+ more · \/oms agents/);
	// Pi's own agent leads, without its model, which Pi's footer shows; an agent shows the model that answered, else the one chosen.
	const runs = [
		run(1, { provider: "claude", model: "opus", served_model: "claude-opus-5-5", action: "review" }),
		run(2, { provider: "pi", model: "openai-codex/gpt-6-luna", task: "조사 그리고 정리" }),
		run(3, { status: "succeeded", finished_at: now - 30, provider: "codex", model: "gpt-6", action: "ask" }),
	];
	const named = { ...view, attention: [], elsewhere: undefined, doing: { text: "thinking", at: now - 2 }, runs };
	assert.match(
		column(named, theme, 60, 200, now).join("\n"),
		/^ now\n main · thinking · 2s\n goal [^\n]*\n agents · 2 running · 1 done\n ● claude-opus-5-5 · review · 1m\n ● pi openai-codex\/gpt-6-luna · 조사 그리고 정리 · 1m\n ✓ codex gpt-6 · ask · 1m\n \n/,
	);
	// However narrow, a row keeps its time and exit code; a dim row is dim to its end.
	for (const width of [24, 30, 40]) {
		const rows = column({ ...named, runs: [...runs, run(4, { status: "failed", exit_code: 3, finished_at: now })] }, theme, width, 200, now);
		assert.equal(rows.filter((row) => / · (53s|1m)( exit 3)?$/.test(row)).length, 4, rows.join("\n"));
	}
	// On a narrow terminal the head goes first, then the icon; the time and the long exit code stay.
	const narrow = (width: number) => column({ ...named, runs: [run(4, { status: "failed", exit_code: 12345, finished_at: now })] }, theme, width, 200, now);
	assert.ok(narrow(20).some((row) => /✗ · 1m exit 12345$/.test(row)), narrow(20).join("\n"));
	assert.ok(narrow(18).some((row) => /· 1m exit 12345$/.test(row)), narrow(18).join("\n"));
	assert.ok(narrow(14).some((row) => row.endsWith("1m exit 12345")), narrow(14).join("\n"));
	for (const width of [20, 18, 14]) {
		const rows = narrow(width);
		assert.ok(rows.some((row) => row.endsWith("exit 12345")), rows.join("\n"));
		for (const row of rows) assert.ok(visibleWidth(row) <= width, `${width}: ${JSON.stringify(row)}`);
	}
	const marked: Paint = { fg: (color, text) => `<${color}>${text}</>`, bold: (text) => text };
	assert.match(column(named, marked, 60, 200, now).join("\n"), /\n <success>✓<\/> <dim>codex gpt-6 · ask<\/> · <muted>1m<\/>\n/);
	// A low pane above Pi keeps Pi's own line and counts the agents it has no row for.
	const crowded = band({ ...named, runs: Array.from({ length: 8 }, (_, i) => run(i)) }, theme, 140, 6, now).join("\n");
	assert.match(crowded, /main · thinking[^]*agents · 8 running[^]*● agent0[^]*\+\d+ more · \/oms agents$/);
	assert.doesNotMatch(crowded, /lines? hidden\s*$/);
	const calm = column({ ...view, elsewhere: undefined, attention: [], runs: [], objective: undefined, doing: undefined, settled: now - 1320 }, theme, 38, 200, now).join("\n");
	assert.match(calm, /^ now\n main · idle · 22m\n \n work\n/);
	assert.doesNotMatch(calm.split("\n \n")[0] ?? "", /[●○✓✗]/);
});

test("short bands count hidden jobs; long Slurm reasons never displace the last observation", () => {
	const view: View = { cwd: "/w", using: [], attention: [], providers: [], runs: Array.from({ length: 5 }, (_, i) => run(i)) };
	const low = band(view, theme, 140, 4, now).join("\n");
	assert.match(low, /\+4 more[^]*● agent0/, low);
	const name = "연구실-클러스터-테스트";
	view.runs = [];
	view.elsewhere = { work: [job("PENDING", { machine: name }, { reason: "Resources".repeat(12) })], machines: [machine({ name, state: "offline" })] };
	const last = band(view, theme, 76, 12, now).at(-1)!;
	assert.match(last, /job 101 pending.*offline, seen 1m ago$/, last);
	assert.ok(visibleWidth(last) <= 76);
});

test("above Pi the parts stand side by side, each in its place and within the size", () => {
	const view = heavy();
	for (const width of [10, 39, 60, 72, 80, 100, 114, 140, 200]) {
		for (const height of [1, 6, 9, 20]) {
			const lines = band(view, theme, width, height, now);
			assert.ok(lines.length >= 1 && lines.length <= height, `${width}x${height}: ${lines.length}`);
			for (const line of lines) assert.ok(visibleWidth(line) <= width, `${width}x${height}: ${JSON.stringify(line)}`);
		}
	}
	const at = (v: View, width: number, title: string) => visibleWidth((band(v, theme, width, 20, now)[0] ?? "").split(` ${title}`)[0] ?? "");
	assert.equal(at(view, 140, "subscriptions"), 39);
	assert.equal(at({ ...view, runs: [], objective: undefined, doing: undefined, attention: [], git: undefined, hosted: undefined }, 140, "subscriptions"), 39, "nothing jumps when work ends");
	assert.match(band(view, theme, 140, 20, now)[0] ?? "", /^ work +subscriptions +now$/);
	assert.match(band(view, theme, 80, 9, now)[0] ?? "", /^ now +subscriptions$/);
	// One row an account, names in a column.
	const lowBand = band({ ...view, attention: [] }, theme, 140, 12, now).join("\n");
	assert.match(lowBand, /more · \/oms quota[^]*\n agents · [^]*more · \/oms agents/);
	const rows = band({ ...view, attention: [] }, theme, 140, 24, now).map((line) => / (계정-\S+) +<?\d+%/.exec(line)?.[1]).filter(Boolean);
	assert.deepEqual(rows, ["계정-a", "계정-b", "계정-c", "계정-d", "계정-e"]);
	// Where the pane is low, accounts with nothing to tell share a row; the others keep theirs.
	const plans = [["codex", 88], ["claude", 79], ["agy", 50], ["kiro", 0], ["zed", 0]].map(([id, used]) => provider(id as string, [["weekly", null, used as number, null]]));
	const many = { ...view, attention: [], runs: [], elsewhere: undefined, using: ["zed"], providers: [...plans, provider("pi")] };
	const low = band(many, theme, 140, 6, now).join("\n");
	assert.match(low, /\n.* {2}Kiro 100% left · Pi no limits reported/);
	assert.doesNotMatch(low, /more/);
	assert.match(low, / Zed +100% +week.*in use/, "one in use is told");
	assert.doesNotMatch(band(many, theme, 140, 20, now).join("\n"), /· Pi no limits reported/);
	assert.deepEqual(band(view, theme, 60, 20, now), column(view, theme, 60, 20, now));
});

test("the fixed pane separates logins, binding groups and recently listed local models", () => {
	const personal = provider("codex", [["weekly", null, 3, now + 7 * 86400]], { plan: "pro" });
	const school = provider("work", [["weekly", null, 20, now + 86400], ["spend_limit", null, 100, null]], { provider: "codex", plan: "edu", state: "exhausted" });
	const agy = provider("agy", [["gemini-weekly", "gemini", 99.5, now + 7200], ["3p-5h", "3p", 0, null], ["3p-weekly", "3p", 32, now + 3 * 86400]]);
	const model = { efforts: [], default_effort: null, context_window: 262144 };
	const pi = provider("pi", undefined, { models: [
		{ ...model, id: "openai-codex/gpt", quota_group: "openai-codex", billing: "subscription" },
		{ ...model, id: "vllm/qwen4", quota_group: "vllm", billing: "local", execution_location: "local", health: { up: true, checked_at: now } },
		{ ...model, id: "vllm/other", quota_group: "vllm", billing: "local", execution_location: "local", health: { up: false, checked_at: now } },
	] });
	const view: View = { cwd: "/w", runs: [], attention: [], using: [], providers: [personal, agy, pi, school, provider("unconnected", undefined, { auth: "required" })] };
	const text = (at = now, width = 140) => band(view, theme, width, 16, at).join("\n");
	assert.doesNotMatch(text(), /[█░]/);
	assert.match(text(), /Codex 개인 · Pro +97% +week \(7d\).*\n +Codex 학교 · Edu +spend limit reached/);
	assert.match(text(), /AGY · Gemini .*<1%.*2h\)\n +AGY · Claude\/GPT .*68%.*3d\)/);
	assert.match(text(), /\n +local\n +qwen4 +● online · 256K\n +other +○ offline/);
	assert.doesNotMatch(text(), /unconnected|openai-codex|80%|Pi reports/);
	for (const at of [now - 1, now + 1200]) assert.match(text(at), /qwen4 +not checked/);
	view.problem = "limits: connection lost";
	assert.match(text(), /connection lost[^]*개인.*stale[^]*학교.*spend limit reached[^]*qwen4 +not checked/);
	assert.doesNotMatch(text(), /online|97%/);
	view.problem = undefined;
	view.providers = [provider("claude", [["weekly", null, 20, now + 86400], ["fable-weekly", "fable", 98, now + 3600]])];
	assert.match(text(), /Claude +80%.*week \(24h\).*\n +Claude · Fable +2%.*week \(1h\)/);
	view.providers = [pi];
	assert.match(text(), /openai-codex +no quota data/);
	personal.quota!.kept = true;
	view.providers = [personal, school];
	assert.match(text(now, 108), /개인.*stale.*\n.*학교.*admin cap/);
});

test("a long request shows as a short goal, with what happens now, and nothing made up", () => {
	const spec = "You implement one part of the hardening round. Read the code first.\n\n## Tasks\n1. Measure the context.\n".repeat(20);
	assert.equal(goal(spec), "You implement one part of the hardening round.");
	assert.equal(goal("# 컨텍스트 줄이기\n\n긴 설명…"), "컨텍스트 줄이기");
	assert.equal(goal("Go on with this work. An earlier session handed it over.\n\nGoal: ship the HUD\n\nNext: test"), "ship the HUD");
	assert.equal(goal("- **fix** the `parser` in src/a.ts"), "fix the parser in src/a.ts");
	const korean = "현재 전체 프로젝트 상태를 정리하고 테스트를 모두 통과시키는 것이 목표입니다. 자세한 내용은 아래와 같습니다.\n".repeat(30);
	const view: View = {
		...heavy(),
		objective: korean,
		doing: { text: "bash cargo test --workspace", at: now - 4 },
		runs: [run(1), run(2, { status: "queued", started_at: null })],
	};
	for (const width of [60, 80, 120, 200]) {
		const side = column(view, theme, width, 200, now);
		for (const line of [...side, ...compact(view, theme, width, now), ...band(view, theme, width, 30, now)]) {
			assert.ok(visibleWidth(line) <= width, `${width}: ${JSON.stringify(line)}`);
		}
		const text = side.join("\n");
		assert.match(text, /\n main · cargo · test · 4s\n goal 현재 전체 프로젝트[^\n]*\n agents · 2 running {3}commands · 2 running\n ● agent1 모델\/긴이름 · 조사 한글 작업 · 1m\n ○ agent2 모델\/긴이름 · 조사 한글 작업 · 1m\n/);
		assert.doesNotMatch(text, /자세한 내용은/, "only the first sentence");
		assert.doesNotMatch(text, /%[^ ]* done|progress/i);
	}
	const paid = { ...view, paid: ["codex-api for 25m"] };
	assert.match(compact(paid, theme, 120, now).join("\n"), /\$ codex-api for 25m/);
	assert.match(column(paid, theme, 60, 200, now).join("\n"), /pays for codex-api for 25m; \/oms paid off/);
	// A low pane keeps it, ahead of what needs the user, also at the height the pane above takes for it.
	const short = { ...paid, attention: ["CI failed on main"] };
	for (const width of [60, 80, 120, 160]) {
		for (const height of [above(needed(short, theme, width, now), 130), 5, 6, 8, 12]) {
			const text = band(short, theme, width, height, now).join("\n");
			assert.match(text, /pays for codex-api[^]*needs you/, `${width}x${height}: ${text}`);
		}
	}
	// The rows it needs show it all.
	const all = needed(short, theme, 140, now);
	assert.deepEqual(band(short, theme, 140, all, now), band(short, theme, 140, 99, now));
	assert.doesNotMatch(band(short, theme, 140, all, now).join("\n"), /lines? hidden/);
	// Above the editor on a wide screen: the goal and what happens now on one line.
	assert.match(compact(view, theme, 120, now).join("\n"), /▸ 현재 전체 프로젝트[^\n]* · cargo · test/);
	assert.ok(compact(view, theme, 120, now).length <= 4);
	// A goal set with /oms goal takes the request's place; a run that waits for its plan says until when.
	const reset = now + 3000;
	const set = { ...view, goal: "active · turn 4/20 · tests pass", runs: [run(1, { resume_at: reset, activity: "waiting for reset" })] };
	const side = column(set, theme, 80, 200, now).join("\n");
	assert.match(side, new RegExp(`\\n goal · active · turn 4/20 · tests pass\\n[^]*● agent1 모델/긴이름 · waiting for reset ${clock(reset, now)} · 1m\\n`));
	assert.doesNotMatch(side, /현재 전체 프로젝트/);
	assert.match(compact(set, theme, 120, now).join("\n"), /▸ goal · active · turn 4\/20 · tests pass · cargo · test/);
	assert.equal(clock(now + 30 * 3600, now).length, 9, "a day ahead names the day");
});

test("what happens now is a program and its target, never a raw command", () => {
	for (const [line, said] of [
		["ssh -o BatchMode=yes -o ConnectTimeout=5 lab 'squeue -u me; nvidia-smi'", "ssh · lab"],
		["cd crates/x && cargo test --workspace --locked", "cargo · test"],
		["set -euo pipefail; FOO=1 /usr/bin/python3 -u scripts/train.py --lr 3", "python3 · train.py"],
		["sudo -n systemctl restart thing", "systemctl · restart"],
		["git push -u origin x", "git · push"],
		["ls", "ls"],
		["cd /tmp", ""],
	] as [string, string][]) assert.equal(command(line), said, line);
	assert.equal(activity("bash npm test"), "npm · test");
	assert.equal(activity("edit /home/u/project/src/view.ts"), "edit · view.ts");
	assert.equal(activity("oms_agents review the parser change and say what breaks"), "agents · review the parser change");
	assert.equal(activity("thinking"), "thinking");
	assert.equal(activity("bash cd /tmp"), "bash");
	assert.ok(visibleWidth(activity(`bash ${"아주긴명령어".repeat(20)} x`)) <= 40);
});

test("a failed look at other computers keeps the last jobs as saved, and the next answer replaces them", async () => {
	let fail = false;
	let late: Promise<void> | undefined;
	const call = async () => {
		if (late) await late;
		if (fail) throw new Error("/secret/config: invalid");
		return { work: [job("RUNNING")], machines: [machine()], again_secs: null };
	};
	const hud = new Hud({ core: { call } } as unknown as HudHost, "compact");
	const inner = hud as unknown as { ctx: unknown; elsewhere(): Promise<void>; afar: { work: object[]; timer?: NodeJS.Timeout } };
	inner.ctx = { cwd: "/w", ui: { setWidget() {} } };
	const saved = () => inner.afar.work.map((w) => "saved_only" in w);
	await inner.elsewhere();
	assert.deepEqual(saved(), [false]);
	fail = true;
	await inner.elsewhere();
	assert.deepEqual(saved(), [true]);
	assert.ok(inner.afar.timer, "tried again later");
	const pending = Promise.withResolvers<void>();
	late = pending.promise;
	const slow = inner.elsewhere();
	late = undefined;
	fail = false;
	await inner.elsewhere();
	assert.deepEqual(saved(), [false]);
	pending.reject(new Error("old reply"));
	await slow;
	assert.deepEqual(saved(), [false]);
	assert.equal(inner.afar.timer, undefined);
	hud.stop(true);
});

test("only a reply that says to go on keeps the goal, and deciding that is quick", () => {
	for (const reply of ["계속", "응", "go on.", "OK", "네 계속해줘", "yes, go ahead", "  진행해 주세요!  "]) assert.ok(goesOn(reply), reply);
	for (const request of ["fix the tests", "배포해줘", "계속진행", "go on and delete it", "yes ".repeat(11)]) assert.ok(!goesOn(request), request);
	for (const text of ["계속진행".repeat(24) + "?x", "계속 ".repeat(13) + "x", "계속해 ".repeat(9) + "?x", "yes".repeat(13) + "x"]) {
		// The quickest of a few tries, so that a busy CPU taking the test away once does not count.
		const took = Math.min(
			...[1, 2, 3, 4, 5].map(() => {
				const start = performance.now();
				goesOn(text);
				return performance.now() - start;
			}),
		);
		assert.ok(took < 5, `${text}: ${took} ms`);
	}
});

test("a command keeps both ends in a list, where its first words are often the same", () => {
	const job = (task: string) => who(run(1, { action: "job", task }), 24);
	assert.equal(job("set -e; cd ~/.cache/x; cargo test"), "set -e; cd ~… cargo test");
	assert.equal(job("npm test\nmore"), "npm test");
});

test("middle cuts the middle and keeps both ends within the width", () => {
	assert.equal(middle("abc", 3), "abc");
	assert.equal(middle("abcdef", 5), "ab…ef");
	assert.equal(middle("abcdef", 6), "abcdef");
	assert.equal(middle("abcdefg", 2), "a…");
	assert.equal(middle("feature/very-long-name-ending", 11), "featu…nding");
	for (const text of ["", "a", "한글한글한글한글", "🚀🚀🚀🚀🚀🚀", "abc🚀한글def", "\x1b[31mcolored text that is long\x1b[0m"]) {
		for (const max of [1, 2, 3, 4, 5, 8, 20]) {
			const out = middle(text, max);
			assert.ok(visibleWidth(out) <= max, `${JSON.stringify(text)} in ${max}: ${JSON.stringify(out)} is ${visibleWidth(out)}`);
			if (visibleWidth(text) <= max) assert.equal(out, text);
		}
	}
});

test("span says seconds, minutes, then hours", () => {
	for (const [total, said] of [
		[0, "0s"], [0.4, "0s"], [59, "59s"], [59.6, "1m"], [60, "1m"], [3599, "59m"], [3600, "1h 0m"], [3661, "1h 1m"], [100 * 3600 + 59 * 60, "100h 59m"], [-5, "0s"],
	] as [number, string][]) assert.equal(span(total), said, String(total));
});

const machine = (extra: Partial<Machine> = {}): Machine => ({
	name: "lab", state: "available", role: "slurm-login", scheduler: "slurm", submit: { max_gpus: 2, max_hours: 4, max_jobs: 4, partitions: [], account: null },
	last: { at: now - 60, detail: null }, until: null, notes: null, uses: [], data: null, barred: false, line: "", ...extra,
});
const job = (state: string, extra: Partial<Work> = {}, row: Partial<NonNullable<Work["slurm"]>["rows"][number]> = {}): Work => ({
	id: "m1", machine: "lab", command: "job.sh", started_at: now - 600, seen_at: now - 60, progress: { state: "running" }, head: "abc1234def", changed: 2, phase: "running", line: "",
	slurm: { job: "101", held: false, state, rows: [{ reason: null, gpus: 2, output: null, ...row }] }, ...extra,
});

test("work on another computer shows its last known state, and never a guess", () => {
	const cases: [Work, Machine, string][] = [
		[job("RUNNING"), machine(), "● lab job 101 running 2 GPU 10m"],
		// The time in the queue is no part of it, once it runs; the clock there may be another.
		[job("RUNNING", { began_at: now + 5000, slurm: { job: "101", held: false, state: "RUNNING", asked_at: now + 5060, rows: [] } }), machine(), "● lab job 101 running 2m"],
		[job("COMPLETED", { phase: "succeeded", progress: { state: "ended", code: 0 }, began_at: now - 300, ended_at: now - 180 }), machine(), "✓ lab job 101 completed 2 GPU 2m"],
		[job("PENDING", { phase: "queued" }, { reason: "Resources" }), machine(), "○ lab job 101 pending (Resources) 2 GPU 10m"],
		[job("2 RUNNING, 1 PENDING"), machine(), "● lab job 101 2 running, 1 pending 2 GPU 10m"],
		[job("FAILED", { phase: "failed", progress: { state: "ended", code: 3 } }), machine(), "✗ lab job 101 failed 2 GPU 9m"],
		[job("COMPLETED", { phase: "succeeded", progress: { state: "ended", code: 0 } }), machine(), "✓ lab job 101 completed 2 GPU 9m"],
		// Cancelled for a limit: it still says "on hold", and never began.
		[{ ...job("", { phase: "failed", progress: { state: "never" } }), slurm: { job: "101", held: true, state: "", rows: [] } }, machine(), "✗ lab job 101 never started 9m"],
		// Slurm never gave it a number.
		[{ ...job("", { phase: "failed", progress: { state: "never" } }), slurm: { job: null, held: false, state: "", rows: [] } }, machine(), "✗ lab job.sh never started 9m"],
		// Out of reach is no failure.
		[job("RUNNING"), machine({ state: "offline" }), "! lab job 101 running 2 GPU offline, seen 1m ago"],
		[job("RUNNING", { saved_only: true }), machine(), "! lab job 101 running 2 GPU saved only, seen 1m ago"],
		[job("", { slurm: null, command: "python train.py" }), machine(), "● lab python train.py 10m"],
		[job("", { slurm: null, command: "make", phase: "unknown", progress: { state: "lost" } }), machine(), "? lab make result unknown 9m"],
	];
	for (const [work, at, want] of cases) {
		const view = { ...heavy(), objective: undefined, runs: [], attention: [], git: null, hosted: null, providers: [], elsewhere: { work: [work], machines: [at] } };
		assert.equal(compact(view, theme, 100, now).join("\n"), want);
		assert.match(column(view, theme, 70, 60, now).join("\n"), new RegExp(`\n ${want.replace(/[()?]/g, "\\$&")}\n`));
	}
	// The title counts the work itself, whatever the machine is now.
	const all = [job("RUNNING"), job("FAILED", { phase: "failed", progress: { state: "ended", code: 3 } }), job("", { slurm: null, phase: "unknown", progress: { state: "lost" } })];
	const away = { ...heavy(), runs: [], elsewhere: { work: all, machines: [machine({ state: "offline" })] } };
	assert.match(column(away, theme, 70, 60, now).join("\n"), /\n commands · 1 running · 1 failed\n/);
	// The words are the core's; the how-to is added where it is asked for.
	assert.deepEqual(elsewhere("  lab: offline"), ["Other computers (oms_machines: how to use them):", "  lab: offline"]);
	const how = elsewhere("  lab: offline", "rpc")[0] ?? "";
	for (const part of ["oms machines NAME", "--refresh", "--discover", "oms jobs", "--request-id", "--get", "$OMS_RUN", "$OMS_SCRATCH", "told of the end", "background: true"]) assert.ok(how.includes(part), part);
	assert.ok(how.length < 800, `${how.length}`);
	const named = elsewhere("  lab: offline", "rpc", true)[0]!;
	assert.ok(named.length < 600, `${named.length}`);
	assert.doesNotMatch(named, /--discover/);
	for (const part of ["--request-id", "--require", "$OMS_RUN", "don't poll", "oms attach ID", "--stop only on user request"]) assert.ok(named.includes(part), part);
	// Each mode reads only what holds in it.
	const print = elsewhere("  lab: offline", "print")[0] ?? "";
	assert.ok(!how.includes("ends with its answer") && !how.includes("pi -p"));
	assert.ok(print.includes("ends with its answer") && !print.includes("told of the end"));
	assert.deepEqual(elsewhere(""), []);
});

// The wide tmux layout: the columns above, every agent and job across the whole width below.
const roomy = (runs: Run[]): View => ({ ...heavy(), git: git(), hosted: undefined, attention: [], doing: undefined, objective: "ship it", providers: heavy().providers?.slice(0, 2), elsewhere: undefined, runs });
const lower = (lines: string[]) => {
	const at = lines.findIndex((line) => line.startsWith(" agents"));
	assert.ok(at > 0, lines.join("\n"));
	return { head: lines.slice(0, at).join("\n"), rows: lines.slice(at + 1) };
};

test("a wide, tall pane lists agents and jobs across its width below every column", () => {
	const view = roomy([
		run(1, { provider: "claude", model: "opus", task: "refactor the login token refresh flow safely" }),
		run(2, { provider: "codex", model: "gpt", task: "로그인 토큰 갱신 흐름을 안전하게 다시 정리" }),
		run(3, { provider: "agy", model: "pro", action: "ask", task: "why does the cache miss after resume" }),
		run(4, { action: "job", provider: null, model: null, name: "npm run test:integration --shard 2", status: "failed", started_at: now - 12, finished_at: now, exit_code: 2 }),
	]);
	view.elsewhere = { work: [job("RUNNING")], machines: [machine()] };
	for (const width of [76, 107, 108, 140, 200]) {
		const lines = band(view, theme, width, 24, now);
		assert.ok(lines.length <= 24 && lines.every((line) => visibleWidth(line) <= width), `${width}:\n${lines.join("\n")}`);
		const { head, rows } = lower(lines);
		for (const part of [/\bnow\b/, /\bwork\b/, /\bsubscriptions\b/, /goal ship it/, /계정-b/]) assert.match(head, part, `${width}`);
		assert.doesNotMatch(head, /[●✗] (claude|codex|agy|job|lab)\b/, `${width}`);
		const text = rows.join("\n");
		assert.match(text, /^ ● claude opus · refactor the login token refresh flow safely · 1m$/m, `${width}`);
		assert.match(text, /^ ● codex gpt · 로그인 토큰 갱신 흐름을 안전하게 다시 정리 · 1m$/m, `${width}`);
		assert.match(text, /^ ● agy pro · ask · why does the cache miss after resume · 1m$/m, `${width}`);
		assert.match(text, /^ ✗ job npm run test:integration --shard 2 · 12s exit 2$/m, `${width}`);
		assert.match(text, /^ ● lab job 101 running /m, `${width}`);
	}
	const long = roomy([run(1, { task: "아주 긴 한글 작업 설명 🚀 ".repeat(20), status: "failed", finished_at: now, exit_code: 3 })]);
	const cut = lower(band(long, theme, 76, 20, now)).rows[0] ?? "";
	assert.match(cut, /^ ✗ agent1 .*….* · 1m exit 3$/);
	assert.ok(visibleWidth(cut) <= 76, cut);
	assert.deepEqual(band(view, theme, 75, 24, now), column(view, theme, 75, 24, now), "narrow falls back to one column");
});

test("the full-width list counts the runs it has no row for", () => {
	const view = roomy(Array.from({ length: 25 }, (_, i) => run(i)));
	for (const width of [76, 140]) {
		const lines = band(view, theme, width, 20, now);
		assert.ok(lines.length <= 20, lines.join("\n"));
		const { rows } = lower(lines);
		const shown = rows.filter((row) => row.startsWith(" ● agent")).length;
		const hidden = Number(/^ \+(\d+) more · \/oms agents$/.exec(rows.at(-1) ?? "")?.[1]);
		assert.ok(shown > 0, lines.join("\n"));
		assert.equal(shown + hidden, 25, lines.join("\n"));
	}
});
