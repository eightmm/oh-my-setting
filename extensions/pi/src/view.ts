// What the HUD shows, as lines of text. Nothing here reads or starts anything:
// the same state gives the lines above the editor and the side pane.
import type { Theme } from "@earendil-works/pi-coding-agent";
import { sliceByColumn, truncateToWidth, visibleWidth, wrapTextWithAnsi } from "@earendil-works/pi-tui";
import { clean, left, seconds, until, who } from "./format.ts";
import { type GitState, type Hosted, isLive, type Machine, type Provider, type Run, type Work } from "./protocol.ts";

export type Paint = Pick<Theme, "fg" | "bold">;
type Window = NonNullable<Provider["quota"]>["windows"][number];

export interface View {
	cwd: string;
	/** null when Git gave no answer. */
	git?: GitState | null;
	hosted?: Hosted | null;
	model?: string;
	effort?: string;
	/** Who pays for Pi's own model. */
	billing?: { text: string; ok: boolean };
	context?: { percent: number | null; window: number };
	/** Seconds since the epoch. */
	since: number;
	/** The user's request; the HUD shows its first line. */
	objective?: string;
	/** What the main agent does now, and since when. */
	doing?: { text: string; at: number };
	/** The last tool call or run that succeeded, and when it ended. */
	done?: { text: string; at: number };
	/** Accounts the user agreed to pay every run on, with how long. */
	paid?: string[];
	providers?: Provider[];
	/** Accounts the user switched to. */
	using: string[];
	runs: Run[];
	/** What runs, or has just ended, on other computers, and those computers. */
	elsewhere?: { work: Work[]; machines: Machine[] };
	/** Things only the user can settle. */
	attention: string[];
	problem?: string;
}

const BAR = 5;
const GAP = "   ";
/** Older readings say how old they are, in seconds. */
export const OLD = 1800;
/** Below this width every line costs more than it tells. */
export const NARROW = 80;

/** Icons differ in shape too, so nothing rests on colour alone. */
export const ICONS: Record<Run["status"], [string, "accent" | "success" | "error" | "warning" | "muted"]> = {
	queued: ["○", "muted"],
	running: ["●", "accent"],
	succeeded: ["✓", "success"],
	failed: ["✗", "error"],
	timed_out: ["⏱", "warning"],
	cancelled: ["■", "warning"],
	interrupted: ["!", "warning"],
};

/** Untrusted text as a single line. */
export const flat = (text: string): string => clean(text).replace(/\s+/g, " ").trim();

/** Cuts the middle out: the ends of branch and model names tell them apart. */
export function middle(text: string, max: number): string {
	const wide = visibleWidth(text);
	if (wide <= max) return text;
	const head = Math.ceil((max - 1) / 2);
	const tail = Math.max(0, max - 1 - head);
	return `${sliceByColumn(text, 0, head, true)}…${sliceByColumn(text, wide - tail, tail, true)}`;
}

export function span(total: number): string {
	const s = Math.max(0, Math.round(total));
	if (s < 60) return `${s}s`;
	const minutes = Math.floor(s / 60);
	return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

/** All windows of a plan, or the fullest one of each model group. */
function shown(windows: Window[]): Window[] {
	const groups = new Map<string, Window>();
	for (const w of windows) {
		const key = w.group ?? w.id;
		const seen = groups.get(key);
		if (!seen || w.used_percent > seen.used_percent) groups.set(key, w);
	}
	return [...groups.values()];
}

function meter(w: Window, theme: Paint, now: number, bar: boolean): string {
	// After its reset a window says nothing until the next reading.
	if (w.resets_at && w.resets_at <= now) return theme.fg("muted", `${flat(w.id)} was reset`);
	const rest = Math.min(100, Math.max(0, 100 - w.used_percent));
	const color = rest <= 10 ? "error" : rest <= 30 ? "warning" : "success";
	const full = Math.min(BAR, Math.max(rest > 0 ? 1 : 0, Math.round((rest / 100) * BAR)));
	const blocks = bar ? `${theme.fg(color, "█".repeat(full))}${theme.fg("dim", "░".repeat(BAR - full))} ` : "";
	return `${blocks}${theme.fg(color, `${rest <= 10 ? "!" : ""}${left(w.used_percent)}`)} ${theme.fg("muted", `${flat(w.id)}${until(w.resets_at, now)}`)}`;
}

/** What is left of one account's plan, in parts that may go on lines of their own; `one` gives the tightest window. */
export function quota(p: Provider, theme: Paint, now: number, bar = true, used = false, one = false): string[] {
	const name = theme.bold(flat(p.id)) + (used ? theme.fg("accent", " in use") : "");
	const only = (color: "warning" | "muted", text: string) => [name, theme.fg(color, text)];
	if (p.auth === "required") return only("warning", "login required");
	if (p.billing === "metered") return only("warning", "paid API");
	if (!p.quota) return only("muted", p.provider === "pi" ? "reports no limits" : "limits unknown");
	const age = now - p.quota.observed_at;
	const old = age > OLD ? [theme.fg("muted", `read ${age < 5400 ? `${Math.round(age / 60)}m` : `${Math.round(age / 3600)}h`} ago`)] : [];
	let windows = shown(p.quota.windows);
	if (one) windows = windows.sort((a, b) => b.used_percent - a.used_percent).slice(0, 1);
	return [name, ...windows.map((w) => meter(w, theme, now, bar)), ...old];
}

/** Uncommitted work and the distance to the upstream; nothing when all is even. */
export function work(git: GitState | null | undefined, theme: Paint): string[] {
	const out: string[] = [];
	if (!git?.name) return out;
	if (git.conflicts) out.push(theme.fg("error", `✗ ${git.conflicts} in conflict`));
	if (git.changed) out.push(theme.fg("warning", `±${git.changed} ${git.changed === 1 ? "file" : "files"}`));
	if (git.added || git.deleted) out.push(`${theme.fg("success", `+${git.added}`)} ${theme.fg("error", `−${git.deleted}`)}`);
	if (git.untracked) out.push(theme.fg("muted", `${git.untracked} untracked`));
	if (git.staged) out.push(theme.fg("muted", `${git.staged} staged`));
	if (git.ahead) out.push(theme.fg("accent", `↑${git.ahead}`));
	if (git.behind) out.push(theme.fg("warning", `↓${git.behind}`));
	return out;
}

/** The checks of the commit here and its pull request; nothing while there is neither. */
export function hosted(on: Hosted | null | undefined, theme: Paint): string[] {
	const out: string[] = [];
	if (!on) return out;
	const { pull } = on;
	if (pull) {
		// Its state is told when it is not simply open, its green light only for this very commit.
		const state = pull.state === "open" ? (pull.here ? "" : ` at ${flat(pull.commit).slice(0, 8)}, not here`) : ` ${pull.state}`;
		out.push(theme.fg(pull.state === "merged" ? "success" : "muted", `PR #${pull.number}${state}`));
	}
	const { state, passed, failed, pending, cancelled, skipped } = on.checks;
	const all = passed + failed + pending + cancelled + skipped;
	const late = pending ? theme.fg("muted", `, ${pending} pending`) : "";
	if (state === "failed") out.push(theme.fg("error", `✗ CI ${failed} failed`) + late);
	else if (state === "pending") out.push(theme.fg("accent", `● CI ${all - pending}/${all}`));
	else if (state === "cancelled") out.push(theme.fg("warning", `■ CI ${cancelled} cancelled`));
	else if (state === "passed") out.push(theme.fg("success", `✓ CI ${all}/${all}`));
	else if (state === "skipped") out.push(theme.fg("muted", "CI skipped"));
	else if (pull && on.pushed_at) out.push(theme.fg("muted", state === "no_checks" ? "no checks" : "CI unknown"));
	if (!pull || pull.state === "merged" || pull.state === "closed") return out;
	if (pull.review === "changes_requested") out.push(theme.fg("error", "changes requested"));
	if (pull.review === "approved") out.push(theme.fg("success", "approved"));
	if (pull.unresolved) out.push(theme.fg("warning", `${pull.unresolved} open ${pull.unresolved === 1 ? "remark" : "remarks"}`));
	if (pull.merge === "dirty") out.push(theme.fg("error", `conflicts with ${middle(flat(pull.base), 20)}`));
	return out;
}

const branch = (git: GitState) => flat(git.branch ?? `detached ${git.commit ?? ""}`);

function context(view: View): string {
	if (!view.context) return "";
	const { percent, window } = view.context;
	return `ctx ${percent === null ? "?" : `${Math.round(percent)}%`} used of ${Math.round(window / 1000)}k`;
}

function agent(run: Run, theme: Paint, now: number): string {
	const [icon, color] = ICONS[run.status];
	const what = run.action === "job" ? truncateToWidth(flat(who(run)), 32, "…") : flat(run.provider ?? "…");
	const code = run.exit_code ? theme.fg("error", ` exit ${run.exit_code}`) : "";
	return `${theme.fg(color, icon)} ${run.action} ${what} ${theme.fg("muted", span(seconds(run, now)))}${code}`;
}

export const lives = ({ progress }: Work): boolean => progress.state === "running" || progress.state === "unknown";

/** A machine that does not answer says nothing about what runs there. */
export function silent(work: Work, machines: Machine[]): string {
	const state = machines.find((m) => m.name === work.machine)?.state;
	return state && !["available", "registered"].includes(state) && lives(work) ? state.replace("_", " ") : "";
}

/** One command or job on another computer; its state is the last one that was seen. */
function away(work: Work, machines: Machine[], theme: Paint, now: number): string {
	const { progress, slurm } = work;
	const quiet = silent(work, machines);
	const waits = slurm && (slurm.held || /^\d* ?(PENDING|REQUEUED|on hold)/.test(slurm.state));
	const failed = !lives(work) && !(progress.state === "ended" && progress.code === 0);
	const status = quiet ? "interrupted" : failed ? "failed" : !lives(work) ? "succeeded" : waits ? "queued" : "running";
	const [icon, color] = ICONS[status];
	const what = slurm ? `job ${flat(slurm.job ?? "?")}` : truncateToWidth(flat(work.command), 24, "…");
	const reason = slurm?.rows.find((row) => row.reason)?.reason;
	const said = slurm ? flat(`${slurm.held ? "on hold" : slurm.state.toLowerCase()}${waits && reason ? ` (${reason})` : ""}`) : failed ? (progress.state === "ended" ? `exit ${progress.code}` : progress.state) : "";
	const gpus = slurm?.rows.length === 1 && slurm.rows[0]?.gpus ? `${slurm.rows[0].gpus} GPU` : "";
	const age = quiet ? `${quiet}, seen ${span(now - work.seen_at)} ago` : span((lives(work) ? now : work.seen_at) - work.started_at);
	const tail = [said && theme.fg(failed ? "error" : "muted", truncateToWidth(said, 40, "…")), gpus, theme.fg(quiet ? "warning" : "muted", age)];
	return [theme.fg(color, icon), middle(flat(work.machine), 16), what, ...tail].filter(Boolean).join(" ");
}

/**
 * The goal in a few words: what a "Goal:" line says, as a handoff brief has
 * one, or else the first sentence of the first line, without Markdown marks.
 */
export function goal(text: string): string {
	const lines = clean(text).split("\n").map((line) => line.trim()).filter(Boolean);
	const named = lines.slice(0, 40).find((line) => /^goal:\s*\S/i.test(line));
	const first = (named?.replace(/^goal:\s*/i, "") ?? lines[0] ?? "").replace(/^(#+|>|[-*+]|\d+[.)])\s+/, "").replace(/\*\*|__|`/g, "");
	const sentence = /^.+?[.!?。](?=\s|$)/u.exec(first)?.[0] ?? first;
	return flat(sentence.length >= 12 ? sentence : first);
}

const note = (run: Run): string => clean((isLive(run) ? run.activity : run.exit_code ? "" : run.error?.kind) ?? "").split("\n", 1)[0] ?? "";

/** Puts parts side by side as long as they fit, and counts those that found no line. */
function flow(parts: string[], width: number, max = Number.POSITIVE_INFINITY): string[] {
	const lines: string[] = [];
	const all = parts.filter(Boolean);
	for (const [at, part] of all.entries()) {
		const last = lines.at(-1);
		if (last !== undefined && visibleWidth(last) + GAP.length + visibleWidth(part) <= width) {
			lines[lines.length - 1] = last + GAP + part;
		} else if (lines.length < max) lines.push(part);
		else {
			const more = ` +${all.length - at} more`;
			lines[lines.length - 1] = truncateToWidth(last ?? "", width - more.length, "…") + more;
			break;
		}
	}
	return lines;
}

/** A column of the pane above Pi needs this much. */
const NARROWEST = 38;

/** The share left of an account's tightest window; unknown sorts last. */
const tightest = (p: Provider) => 100 - Math.max(-1, ...(p.quota?.windows ?? []).map((w) => w.used_percent));

/**
 * Lines above the editor. Pi's footer below it already has path, branch, model
 * and context. Two lines at most on a narrow screen, four on any.
 */
export function compact(view: View, theme: Paint, width: number, now: number, minimal = false): string[] {
	const narrow = width < NARROW;
	const alerts = view.attention.map((text) => theme.fg("error", `! ${flat(text)}`));
	const running = view.runs.map((run) => {
		const about = !narrow && view.runs.length < 3 && note(run);
		return agent(run, theme, now) + (about ? theme.fg("dim", ` ${truncateToWidth(about, 40, "…")}`) : "");
	});
	const { work: afar = [], machines = [] } = view.elsewhere ?? {};
	running.push(...afar.map((work) => away(work, machines, theme, now)));
	// Without limits or a problem there is nothing to say here.
	const telling = (view.providers ?? []).filter((p) => p.program && (p.provider !== "pi" || p.quota || p.auth === "required"));
	const name = (p: Provider) => quota(p, theme, now, !narrow, view.using.includes(p.id), narrow).join(" ");
	const sorted = narrow ? [...telling].sort((a, b) => tightest(a) - tightest(b)) : telling;
	let limits = sorted.map(name);
	if (!view.providers) limits = [theme.fg("muted", flat(view.problem ?? "limits: loading…"))];
	else if (limits.length) limits[0] = `${theme.fg("muted", "left")} ${limits[0]}`;
	const changes = [work(view.git, theme).join(" "), hosted(view.hosted, theme).join(" ")].filter(Boolean).join(GAP);
	const paid = view.paid?.length ? theme.fg("warning", `$ ${flat(view.paid.join(", "))}`) : "";
	let lines: string[];
	if (minimal || narrow) {
		const live = view.runs.filter(isLive).length + afar.filter(lives).length;
		const busy = live > 2 || (minimal && live) ? [theme.fg("accent", `● ${live} running`)] : minimal ? [] : running;
		const first = [...alerts, paid, ...busy, changes];
		lines = minimal ? flow([...first, ...limits], width, 1) : [...flow(first, width, 1), ...flow(limits, width, 1)];
	} else {
		const most = alerts.length ? 1 : 2;
		// The goal and what happens now, one line, while there is a request.
		const aim = view.objective
			? [`${theme.fg("accent", "▸")} ${goal(view.objective)}${view.doing ? theme.fg("muted", ` · ${flat(view.doing.text)}`) : ""}`]
			: [];
		const room = 4 - most - alerts.slice(0, 1).length - aim.length;
		lines = [...alerts.slice(0, 1), ...aim, ...flow([paid, changes, ...running], width, most), ...flow(limits, width, room)];
	}
	return lines.map((line) => truncateToWidth(line, width));
}

/** The parts of the pane, by name; one with nothing to say is empty. */
function sections(view: View, theme: Paint, inner: number, now: number) {
	const all = { where: [] as string[], needs: [] as string[], now: [] as string[], remote: [] as string[], main: [] as string[], plans: [] as string[], agents: [] as string[] };
	let out = all.where;
	const title = (text: string, extra = "") => out.push(`${theme.fg("accent", theme.bold(text))}${theme.fg("muted", extra)}`);
	const wrap = (text: string, max: number) => {
		const all = wrapTextWithAnsi(text, inner);
		const some = all.slice(0, max);
		if (all.length > max) some.push(`${truncateToWidth(some.pop() ?? "", inner - 1, "")}…`);
		out.push(...some);
	};

	const { git } = view;
	out.push(theme.bold(middle(flat(git?.name ?? (view.cwd.split("/").pop() || "/")), inner)));
	if (git?.name) {
		out.push(`${theme.fg("accent", middle(branch(git), inner - 11))} ${theme.fg("muted", git.branch ? (git.commit ?? "no commit") : "")}`);
		if (git.linked) out.push(theme.fg("muted", "linked worktree"));
		out.push(...flow(work(git, theme), inner));
	} else out.push(theme.fg("muted", git ? "not a Git repository" : git === null ? "Git state unknown" : "…"));

	out = all.needs;
	// Ahead of what needs the user: a low pane cuts what comes later, and this spends money without a question.
	if (view.paid?.length) wrap(theme.fg("warning", `pays for ${flat(view.paid.join(", "))}; /oms paid off`), 2);
	if (view.attention.length) {
		title("needs you");
		for (const text of view.attention.slice(0, 3)) wrap(theme.fg("error", `! ${flat(text)}`), 3);
	}

	all.remote.push(...flow(hosted(view.hosted, theme), inner));

	out = all.main;
	title("main", ` ${span(now - view.since)}`);
	if (view.model) out.push(`${middle(flat(view.model), inner - 8)}${view.effort ? theme.fg("muted", ` ${view.effort}`) : ""}`);
	if (view.billing) wrap(theme.fg(view.billing.ok ? "muted" : "error", view.billing.text), 2);
	if (view.context) out.push(context(view));

	out = all.plans;
	title("left of each plan");
	if (!view.providers) wrap(theme.fg("muted", flat(view.problem ?? "loading…")), 2);
	for (const p of view.providers ?? []) {
		if (!p.program) continue;
		const [name = "", ...rest] = quota(p, theme, now, true, view.using.includes(p.id));
		const pad = " ".repeat(Math.max(1, 8 - visibleWidth(name)));
		// The first limit stands beside the name, further ones below it.
		rest.forEach((part, at) => {
			const beside = at === 0 && visibleWidth(name + pad + part) <= inner;
			if (at === 0 && !beside) out.push(name);
			const indent = " ".repeat(visibleWidth(part) + 8 <= inner ? 8 : 2);
			out.push(beside ? name + pad + part : indent + part);
		});
	}

	out = all.now;
	const alive = view.runs.filter(isLive);
	const queued = alive.filter((run) => run.status === "queued").length;
	const counts = [alive.length - queued && `${alive.length - queued} running`, queued && `${queued} waiting for a slot`].filter(Boolean).join(" · ");
	if (view.objective || view.doing || view.done || counts) {
		title("now", view.doing ? ` ${span(now - view.doing.at)}` : "");
		const row = (label: string, text: string, color?: "muted" | "dim") =>
			out.push(truncateToWidth(`${theme.fg("accent", label.padEnd(5))} ${color ? theme.fg(color, text) : text}`, inner, "…"));
		if (view.objective) row("goal", goal(view.objective));
		if (view.doing) row("doing", flat(view.doing.text), "muted");
		if (view.done) row("done", `${flat(view.done.text)} ${span(now - view.done.at)} ago`, "dim");
		if (counts) row("runs", counts);
	}

	out = all.agents;
	if (view.runs.length) {
		const live = view.runs.filter(isLive).length;
		title(view.runs.some((r) => r.action === "job") ? "agents and jobs" : "agents", live ? ` ${live} running` : "");
		for (const run of view.runs.slice(0, 8)) {
			out.push(agent(run, theme, now));
			const about = [run.model && who(run).split(" ").slice(1).join(" "), note(run)].filter(Boolean).join(" · ");
			if (about) out.push(theme.fg("dim", `  ${flat(about)}`));
		}
	}
	if (view.elsewhere?.work.length) {
		if (out.length) out.push("");
		title("on other computers");
		for (const work of view.elsewhere.work.slice(0, 8)) out.push(away(work, view.elsewhere.machines, theme, now));
	}
	return all;
}

/** Parts below each other, cut where the pane ends. */
function stack(parts: string[][], theme: Paint, height: number): string[] {
	const out = parts.filter((part) => part.length).flatMap((part, at) => (at ? ["", ...part] : part));
	if (out.length > height) out.splice(height - 1, Number.POSITIVE_INFINITY, theme.fg("muted", "… /oms shows the rest"));
	return out;
}

/** The pane beside Pi, most important first, because a low terminal cuts off its end. */
export function column(view: View, theme: Paint, width: number, height: number, now: number): string[] {
	const inner = width - 2;
	const all = sections(view, theme, inner, now);
	return stack(Object.values(all), theme, height).map((line) => ` ${truncateToWidth(line, inner)}`);
}

/** The pane above Pi: the same parts side by side. Each has its place, so that none jumps. */
export function band(view: View, theme: Paint, width: number, height: number, now: number): string[] {
	const count = Math.min(4, Math.floor(width / NARROWEST));
	if (count < 2) return column(view, theme, width, height, now);
	const inner = Math.floor(width / count) - 2;
	const { where, needs, remote, main, plans, now: doing, agents } = sections(view, theme, inner, now);
	const first = [where, needs, remote, main];
	const groups = count === 2 ? [[...first, doing], [agents, plans]] : count === 3 ? [first, [plans], [doing, agents]] : [first, [plans], [doing], [agents]];
	const columns = groups.map((parts) => stack(parts, theme, height));
	return Array.from({ length: Math.max(...columns.map((lines) => lines.length)) }, (_, row) =>
		columns.map((lines) => ` ${truncateToWidth(lines[row] ?? "", inner, "…", true)} `).join("").trimEnd(),
	);
}
