// What the HUD shows, as lines of text. Nothing here reads or starts anything:
// the same state gives the lines above the editor and the side pane.
import type { Theme } from "@earendil-works/pi-coding-agent";
import { truncateToWidth, visibleWidth, wrapTextWithAnsi } from "@earendil-works/pi-tui";
import { clean, clock, flat, left, middle, refusal, seconds, until, who } from "./format.ts";
import { type GitState, type Hosted, isLive, type Machine, type Provider, type Run, type Work } from "./protocol.ts";

export type Paint = Pick<Theme, "fg" | "bold">;
type Window = NonNullable<Provider["quota"]>["windows"][number];

export interface View {
	cwd: string;
	/** null when Git gave no answer. */
	git?: GitState | null;
	hosted?: Hosted | null;
	/** Who pays for Pi's own model, only when that is news: not a known plan or a local model. */
	billing?: { text: string; ok: boolean };
	/** When the main agent last ended a turn, in seconds since the epoch. */
	settled?: number;
	/** The user's request; the HUD shows its first line. */
	objective?: string;
	/** The goal of the session (`oms_goal`), in a few words; it takes the request's place. */
	goal?: string;
	/** What the main agent does now (a tool and its first argument), and since when. */
	doing?: { text: string; at: number };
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

const GAP = "   ";
const SEP = " · ";
/** Older readings say how old they are, in seconds. */
export const OLD = 1800;
/** Below this width every line costs more than it tells. */
export const NARROW = 80;

/** Icons differ in shape too, so nothing rests on colour alone. */
export const ICONS: Record<Run["status"], [string, "accent" | "success" | "error" | "warning" | "muted"]> = {
	queued: ["○", "muted"],
	waiting: ["◌", "muted"],
	starting: ["◔", "accent"],
	running: ["●", "accent"],
	succeeded: ["✓", "success"],
	failed: ["✗", "error"],
	timed_out: ["⏱", "warning"],
	cancelled: ["■", "warning"],
	interrupted: ["!", "warning"],
	orphaned: ["?", "warning"],
};

export function span(total: number): string {
	const s = Math.max(0, Math.round(total));
	if (s < 60) return `${s}s`;
	const minutes = Math.floor(s / 60);
	return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

type Level = "success" | "warning" | "error";
/** Green while plenty is left, yellow at a quarter, red at a tenth: colour only for state. */
export const level = (rest: number): Level => (rest <= 10 ? "error" : rest <= 25 ? "warning" : "success");

const SPANS: Record<string, string> = { weekly: "week", monthly: "month", daily: "day" };
const GROUPS: Record<string, string> = { "3p": "Claude/GPT", gemini: "Gemini" };

/** A group of models in plain words: a one-word family reads as a name; a model slug stays as it is. */
export const named = (group: string): string => GROUPS[group.toLowerCase()] ?? (/^[a-z]+$/.test(group) ? group[0]?.toUpperCase() + group.slice(1) : group);

/** A limit's name in plain words: `fable-weekly` is "Fable · week", `3p-weekly` "Claude/GPT · week". */
export function label(w: Window): string {
	const id = flat(w.id);
	const group = w.group && id.startsWith(`${flat(w.group)}-`) ? flat(w.group) : null;
	const span = group ? id.slice(group.length + 1) : id;
	const said = SPANS[span] ?? span;
	return group ? `${named(group)} · ${said}` : said;
}

/** What is left of one window: the share, coloured, and a word for whoever does not see colour. */
function share(w: Window, theme: Paint, short = false): string {
	const rest = Math.max(0, 100 - w.used_percent);
	const amount = theme.bold(theme.fg(level(rest), left(w.used_percent)));
	if (short) return amount;
	if (!rest) return `${amount} ${theme.fg("error", "used up")}`;
	return `${amount} left${rest <= 10 ? SEP + theme.fg("error", "low") : ""}`;
}

const fullest = (all: Window[]) => all.reduce<Window | undefined>((a, b) => (a && a.used_percent >= b.used_percent ? a : b), undefined);

export const connected = (p: Provider) => !!p.program && p.auth === "ok";
export const brand = (id: string) => id === "agy" ? "Antigravity" : named(flat(id));
export const stale = (p: Provider, now = Date.now() / 1000) => p.state === "quota_stale" || !!p.quota && (p.quota.kept || now - p.quota.observed_at > OLD);

function account(p: Provider): string {
	const tier = flat(p.plan ?? "").toLowerCase().replace(`${p.provider} `, "");
	if (p.provider === "codex" && tier === "edu") return "Codex 학교 · Edu";
	if (p.id === "codex" && (tier === "pro" || tier === "plus")) return `Codex 개인 · ${named(tier)}`;
	const name = p.id === p.provider ? brand(p.provider) : flat(p.id);
	return tier && tier !== "tier not reported" ? `${name} · ${named(tier)}` : name;
}

/** Keep logins of the same CLI together, without making their labels into IDs. */
export function accounts(providers: Provider[]) {
	const groups = new Map<string, { p: Provider; title: string }[]>();
	const seen = new Set<string>();
	const repeated = new Set<string>();
	for (const p of providers) {
		const title = account(p);
		if (seen.has(title)) repeated.add(title);
		seen.add(title);
		const group = groups.get(p.provider) ?? [];
		group.push({ p, title });
		groups.set(p.provider, group);
	}
	const rows = [...groups.values()].flat();
	for (const row of rows) if (repeated.has(row.title)) row.title = `${flat(row.p.id)} · ${row.title}`;
	return rows;
}

/** The pane and the Hub use the same active window and refusal rules. */
export function balance(p: Provider, group: string, theme: Paint, room: number, now: number): string {
	if (!p.program) return theme.fg("dim", "not installed");
	if (p.auth !== "ok") return theme.fg("warning", p.auth === "required" ? "login required" : "login unknown");
	if (p.billing === "metered") return theme.fg("warning", "paid API");
	if (p.billing === "unknown") return theme.fg("dim", "billing unknown");
	const q = p.quota;
	const open = (q?.windows ?? []).filter((w) => !w.resets_at || w.resets_at > now);
	const windows = open.filter((w) => (w.group ?? "") === group);
	const refused = open.filter((w) => !w.group || w.group === group).map((w) => refusal(w.id)).find(Boolean);
	const w = fullest(windows.filter((w) => !refusal(w.id)));
	const spend = open.some((w) => w.id === "spend_limit");
	const block = spend ? "spend limit reached" : refused?.short ?? (p.state === "exhausted" ? "used up" : "");
	if (stale(p, now)) return theme.fg("warning", `stale${block ? ` · ${block}` : ""}`);
	if (spend) return theme.fg("error", room >= 19 ? block : "admin cap");
	if (block && (!w || w.used_percent < 100)) return theme.fg("error", block);
	if (!w) return theme.fg("dim", q?.windows.length ? "reset · refresh" : p.provider === "pi" ? "no limits reported" : "limits unknown");
	const dim = p.state === "unknown" || p.state === "quota_unknown";
	// AGY's weekly and short windows are separate constraints on the same pool.
	// Align the remaining percentage first. Narrow panes show the binding limit.
	const amount = (v: Window) => theme.bold(theme.fg(dim ? "dim" : level(100 - v.used_percent), left(v.used_percent).padStart(4)));
	const period = (v: Window) => group ? label({ ...v, group: null, id: v.id.replace(`${group}-`, "") }) : label(v);
	if (p.provider === "agy" && windows.length > 1 && !refused) {
		for (const resets of [true, false]) {
			const text = windows.map((v) => `${amount(v)}  ${theme.fg("muted", period(v) + (resets ? until(v.resets_at, now) : ""))}`).join(SEP);
			if (visibleWidth(text) <= room) return text;
		}
	}
	const reset = until(w.resets_at, now);
	const when = period(w) + reset;
	return `${amount(w)}  ${theme.fg("muted", room >= visibleWidth(when) + 6 ? when : reset.trim())}`;
}

/** One account in one row: the limit that binds first, or why there is none. */
interface Limit {
	name: string;
	/** After the name. */
	text: string;
	/** Shorter, for a row of several accounts with nothing to tell. */
	quiet?: string;
}

/** The compact widget and text status keep their single-line diagnostics. */
function limit(p: Provider, theme: Paint, now: number, detailed: boolean, used: boolean): Limit {
	const name = middle(flat(p.id), 16);
	const mark = used ? theme.fg("accent", " · in use") : "";
	const only = (color: "warning" | "muted", text: string): Limit => ({ name, text: theme.fg(color, text) + mark });
	if (p.auth === "required") return only("warning", "login required");
	if (p.billing === "metered") return only("warning", "paid API");
	if (!p.quota?.windows.length) return p.provider === "pi" ? only("muted", "Pi reports no limits") : only("muted", "limits unknown");
	const age = now - p.quota.observed_at;
	// Also a recent reading that stands in for one that failed says how old it is.
	const old = age > OLD || p.quota.kept ? theme.fg("muted", ` · read ${age < 5400 ? `${Math.max(1, Math.round(age / 60))}m` : `${Math.round(age / 3600)}h`} ago`) : "";
	// After its reset a window says nothing until the next reading.
	const open = p.quota.windows.filter((w) => !(w.resets_at && w.resets_at <= now));
	const refused = open.map((r) => refusal(r.id)).find(Boolean);
	if (refused) {
		return { name, text: theme.fg("error", refused.short) + theme.fg("muted", `${SEP}${refused.note}${SEP}${refused.until}`) + old + mark };
	}
	const w = fullest(open);
	if (!w) return { name, text: theme.fg("muted", `${label(p.quota.windows[0] as Window)} was reset`) + old + mark };
	// Limits that each cover a group of models, as agy's: one part a group, the tightest first.
	const groups = open.every((x) => x.group) ? [...new Set(open.map((x) => x.group as string))] : [];
	if (groups.length > 1) {
		const parts = groups
			.map((g) => fullest(open.filter((x) => x.group === g)) as Window)
			.sort((a, b) => b.used_percent - a.used_percent)
			.map((x) => {
				const group = named(x.group as string);
				if (!detailed) return `${group[0]} ${share(x, theme, true)}`;
				const text = share(x, theme);
				return `${group} ${text}${theme.fg("muted", until(x.resets_at, now) && `${SEP}${until(x.resets_at, now).trim()}`)}`;
			});
		return { name, text: parts.join(detailed ? theme.fg("muted", " | ") : SEP) + old + mark };
	}
	const amount = share(w, theme);
	const tail = theme.fg("muted", `${SEP}${[label(w), until(w.resets_at, now).trim()].filter(Boolean).join(SEP)}`);
	return { name, text: amount + tail + old + mark };
}

/**
 * Pi reaches models through plan logins, other logins, API keys and endpoints of the
 * user's own: a row for each provider in it, by how it is paid. Pi reads no plan limits.
 */
function routes(p: Provider, theme: Paint, used: boolean, now: number): Limit[] {
	const first = new Map<string, Provider["models"][number]>();
	for (const m of p.models) if (!first.has(m.quota_group ?? "")) first.set(m.quota_group ?? "", m);
	return [...first].map(([group, m], at) => {
		const row = (color: "muted" | "warning" | "success", text: string): Limit => ({
			name: middle(flat(group || p.id), 16),
			text: theme.fg(color, text) + (used && !at ? theme.fg("accent", " · in use") : ""),
		});
		const model = middle(flat(m.id.slice(group.length + 1) || m.id), 20);
		if (m.billing === "subscription") return row("success", "available · Pi reports no limits");
		if (m.billing === "metered") return row("warning", "paid API");
		const fresh = recentHealth(m, now);
		const answered = fresh ? (fresh.up ? "up" : "down") : "not checked";
		if (m.billing === "local") return row("muted", `${m.execution_location === "remote" ? "remote" : "local"} · ${model} · ${answered}`);
		return row("muted", "billing unknown · only by name");
	});
}

export function recentHealth(m: Provider["models"][number], now = Date.now() / 1000) {
	return m.health && now >= m.health.checked_at && now - m.health.checked_at < 600 ? m.health : undefined;
}

const routed = (p: Provider) => p.provider === "pi" && p.auth === "ok" && p.models.some((m) => m.billing);

/** One account's limits as a line of text, as `oms_status` and the tests read it. */
export function quota(p: Provider, theme: Paint, now: number, detailed = true, used = false): string {
	const rows = routed(p) ? routes(p, theme, used, now) : [limit(p, theme, now, detailed, used)];
	return rows.map(({ name, text }) => `${theme.bold(name)} ${text}`).join(SEP);
}

/** Rows of the limits part: one per account, names in a column, in at most `room` rows. */
function limitRows(view: View, theme: Paint, inner: number, now: number, room: number): string[] {
	if (!view.providers) return [theme.fg("muted", truncateToWidth(flat(view.problem ?? "loading…"), inner, "…"))];
	const billing = view.billing ? [theme.fg(view.billing.ok ? "warning" : "error", flat(view.billing.text))] : [];
	if (view.problem) billing.push(theme.fg("warning", flat(view.problem)));
	const providers = view.providers.filter((p) => connected(p) || view.using.includes(p.id));
	const hasCodex = providers.some((p) => p.provider === "codex" && connected(p) && p.billing === "subscription");
	const pad = Math.max(6, Math.min(18, Math.floor(inner / 2)));
	let all: Limit[] = [];
	const extra: Limit[] = [];
	const local: Limit[] = [];
	const remote: Limit[] = [];
	for (const { p, title } of accounts(providers)) {
		const used = view.using.includes(p.id);
		const mark = used ? theme.fg("accent", " · in use") : "";
		if (routed(p)) {
			const seen = new Set<string>();
			for (const m of p.models) {
				const route = flat(m.quota_group || m.id.split("/")[0] || p.id);
				if (m.billing === "local") {
					const state = view.problem ? undefined : recentHealth(m, now);
					const status = !state ? theme.fg("muted", "not checked") : state.up ? theme.fg("success", "● online") : theme.fg("error", "○ offline");
					const ctx = m.context_window;
					const size = ctx ? ` · ${ctx % 1024 ? ctx : `${ctx / 1024}K`}` : "";
					const name = flat(m.id.slice(m.id.indexOf("/") + 1));
					const rows = m.execution_location === "remote" ? remote : local;
					rows.push({ name, text: status + theme.fg("muted", size) + mark });
					continue;
				}
				// A second account's allowance must never be inferred from a Pi login.
				if (hasCodex && !used && m.billing === "subscription" && route === "openai-codex") continue;
				const key = `${route}:${m.billing}`;
				if (seen.has(key)) continue;
				seen.add(key);
				const plan = m.billing === "subscription";
				const label = plan ? "no quota data" : m.billing === "metered" ? "paid API" : "billing unknown";
				extra.push({ name: route, text: theme.fg(plan ? "muted" : "warning", label) + mark });
			}
			continue;
		}
		const windows = p.quota?.windows ?? [];
		const groups = new Set(windows.map((w) => w.group ?? ""));
		if (!groups.size) groups.add("");
		const reading = view.problem ? { ...p, state: "quota_stale" as const } : p;
		for (const g of groups) {
			const name = g ? `${p.id === "agy" ? "AGY" : title} · ${named(flat(g))}` : title;
			const text = balance(reading, g, theme, inner - pad - 1 - visibleWidth(mark), now) + mark;
			let quiet: string | undefined;
			if (!used && connected(p) && p.billing === "subscription" && !stale(reading, now)) {
				if (!windows.length && p.provider === "pi") quiet = "no limits reported";
				else if (p.provider !== "agy" && windows.length && p.state === "available" && windows.every((w) => w.used_percent === 0 && !refusal(w.id) && (!w.resets_at || w.resets_at > now))) quiet = "100% left";
			}
			all.push({ name, text, quiet });
		}
	}
	all.push(...extra);
	const row = (a: Limit) => {
		const name = middle(a.name, pad);
		return `${name}${" ".repeat(Math.max(1, pad + 1 - visibleWidth(name)))}${a.text}`;
	};
	const space = Math.max(1, room - billing.length);
	let calm = "";
	if (all.length > space) {
		// Accounts with nothing to tell share one row.
		const quiet = all.filter((a) => a.quiet);
		if (quiet.length > 1) {
			all = all.filter((a) => !a.quiet);
			calm = theme.fg("muted", quiet.map((a) => `${a.name} ${a.quiet}`).join(" · "));
		}
	}
	const rows = [...billing, ...all.map(row), ...(calm ? [calm] : [])];
	const deviceRows = (rows: Limit[]) => rows.length ? rows.length + 1 : 0;
	if (rows.length + deviceRows(local) + deviceRows(remote) <= room) {
		rows.push(...titled("local", local.map(row), theme), ...titled("remote", remote.map(row), theme));
	} else {
		rows.push(...local.map((r) => row({ ...r, name: `local · ${r.name}` })), ...remote.map((r) => row({ ...r, name: `remote · ${r.name}` })));
	}
	if (rows.length > room) rows.splice(room - 1, Number.POSITIVE_INFINITY, theme.fg("muted", `+${rows.length - room + 1} more · /oms quota`));
	return rows;
}

/** Uncommitted work and the distance to the upstream; nothing when all is even. */
export function work(git: GitState | null | undefined, theme: Paint): string[] {
	if (!git?.name) return [];
	const files = git.changed ? `${git.changed} ${git.changed === 1 ? "file" : "files"}${git.added || git.deleted ? ` +${git.added} −${git.deleted}` : ""}` : "";
	const parts = [
		git.conflicts ? theme.fg("error", `✗ ${git.conflicts} in conflict`) : "",
		files,
		git.untracked ? `${git.untracked} new` : "",
		git.staged ? `${git.staged} staged` : "",
		[git.ahead ? `↑${git.ahead}` : "", git.behind ? theme.fg("warning", `↓${git.behind}`) : ""].filter(Boolean).join(" "),
	];
	return parts.filter(Boolean);
}

/** The checks of the commit here and its pull request; nothing while there is neither. */
export function hosted(on: Hosted | null | undefined, theme: Paint): string[] {
	const out: string[] = [];
	if (!on) return out;
	const { pull } = on;
	if (pull) {
		// Its state is told when it is not simply open, its green light only for this very commit.
		const state = pull.state === "open" ? (pull.here ? "" : ` at ${flat(pull.commit).slice(0, 8)}, not here`) : ` ${pull.state}`;
		out.push(`PR #${pull.number}${theme.fg(pull.state === "merged" ? "success" : "muted", state)}`);
	}
	const { state, passed, failed, pending, cancelled, skipped } = on.checks;
	const all = passed + failed + pending + cancelled + skipped;
	const late = pending ? theme.fg("muted", `, ${pending} running`) : "";
	if (state === "failed") out.push(theme.fg("error", `✗ CI ${failed} of ${all} failed`) + late);
	else if (state === "pending") out.push(theme.fg("accent", `● CI ${pending} of ${all} running`));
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

/** Rows of the work part: where, what changed, what the checks say. */
function workRows(view: View, theme: Paint, inner: number): string[] {
	const { git } = view;
	if (!git?.name) return [theme.fg("muted", git ? "not a Git repository" : git === null ? "Git state unknown" : "…")];
	const where = git.branch ? `${flat(git.branch)} ${theme.fg("muted", flat(git.commit ?? "no commit"))}` : `detached ${flat(git.commit ?? "")}`.trim();
	const name = middle(flat(git.name), Math.max(8, Math.floor(inner / 2)));
	const head = `${theme.bold(name)}${theme.fg("muted", SEP)}${where}`;
	return [truncateToWidth(head, inner, "…"), ...(git.linked ? [theme.fg("muted", "linked worktree")] : []), ...flow(work(git, theme), inner, Number.POSITIVE_INFINITY, SEP), ...flow(hosted(view.hosted, theme), inner, Number.POSITIVE_INFINITY, SEP)];
}

/** Steps before the command itself, and words in front of a program. */
const SETUP = new Set(["cd", "set", "export", "source", ".", "true", "pushd", "popd", "ulimit", "umask"]);
const BEFORE = new Set(["env", "sudo", "time", "nohup", "command", "exec", "nice", "timeout"]);

/** A shell command as program and target, from its words alone: `ssh -o X=1 lab …` is "ssh · lab". */
export function command(line: string): string {
	for (const part of line.split(/&&|\|\||[;|&\n]/)) {
		const words = part.trim().split(/\s+/).filter(Boolean);
		// Its options too, as `sudo -n`.
		let before = false;
		while (words[0] && (/^\w+=/.test(words[0]) || BEFORE.has(words[0]) || /^\d+$/.test(words[0]) || (before && words[0].startsWith("-")))) {
			before ||= BEFORE.has(words[0]);
			words.shift();
		}
		const head = words[0];
		if (!head || SETUP.has(head)) continue;
		const program = head.split("/").pop() || head;
		const target = words.slice(1).find((w) => !w.startsWith("-") && !/^[\w.-]+=/.test(w) && !/^[<>]/.test(w));
		const plain = target?.replace(/^['"(]+/, "").split(/['"\s)]/)[0]?.split("/").filter(Boolean).pop();
		return truncateToWidth(plain ? `${program}${SEP}${plain}` : program, 40, "…");
	}
	return "";
}

/** What the main agent does in a few words, never its whole call. */
export function activity(text: string): string {
	const [tool = "", ...rest] = flat(text).split(" ");
	const about = rest.join(" ");
	if (tool === "bash") return command(about) || "bash";
	const name = tool.replace(/^oms_/, "");
	if (!about) return name;
	// A path by its file name; other text by its first words.
	const what = /^[^\s]*[/.][^\s]*$/.test(about) ? (about.split("/").filter(Boolean).pop() ?? about) : about.split(" ").slice(0, 4).join(" ");
	return truncateToWidth(`${name}${SEP}${what}`, 40, "…");
}

/**
 * One run: who does it with which model (the one that answered, else the one chosen),
 * what kind of work, and for how long. The time and an exit code always stay; the
 * rest is cut to `width`. Ended ones that went well are dim.
 */
function agent(run: Run, theme: Paint, now: number, width: number, wide: boolean): string {
	const [icon, color] = ICONS[run.status];
	const time = span(seconds(run, now));
	const exit = run.exit_code ? ` exit ${run.exit_code}` : "";
	const done = theme.fg("muted", time) + (exit ? theme.fg("error", exit) : "");
	const room = width - visibleWidth(`${icon} ${SEP}${time}${exit}`);
	// Keep the exit code even when the pane has no room for a task name.
	if (room < 1) {
		if (room >= -1) return `${theme.fg(color, icon)}${SEP}${done}`;
		if (visibleWidth(`${SEP}${time}${exit}`) <= width) return `${SEP}${done}`;
		return visibleWidth(time + exit) <= width ? done : theme.fg(color, exit.trim() || time);
	}
	const head = (text: string) => truncateToWidth(text, room, "…");
	if (run.action === "job" || run.action === "remote") return `${theme.fg(color, icon)} ${head(`${run.action} ${flat(who(run, Math.max(1, room - run.action.length - 1)))}`)}${SEP}${done}`;
	const model = run.served_model ?? run.model;
	const task = flat(run.task);
	const words = wide ? task : task.split(" ").slice(0, 3).join(" ");
	const parked = run.resume_at && isLive(run) ? `waiting for reset ${clock(run.resume_at, now)}` : "";
	const kind = parked || (run.action === "delegate" && words ? (wide ? words : truncateToWidth(words, 24, "…"))
		: wide && task ? `${run.action}${SEP}${task}` : run.action);
	const by = flat(run.provider ?? "…");
	// A model of another vendor than asked for shows as such, and is never calm.
	const short = model ? `${run.served_mismatch ? "≠" : ""}${middle(flat(model), 24)}` : "";
	// One colour per piece: a colour inside another ends both.
	const calm = !isLive(run) && (run.status === "succeeded" || run.status === "cancelled") && !run.served_mismatch;
	const row = calm
		? theme.fg("dim", head([by, short].filter(Boolean).join(" ") + SEP + kind))
		: head(`${by}${short ? ` ${theme.fg("dim", short)}` : ""}${SEP}${kind}`);
	return `${theme.fg(color, icon)} ${row}${SEP}${done}`;
}

export const lives = ({ progress }: Work): boolean => progress.state === "running" || progress.state === "unknown";

/** A machine that does not answer says nothing about what runs there. */
export function silent(work: Work, machines: Machine[]): string {
	const state = machines.find((m) => m.name === work.machine)?.state;
	return state && !["available", "registered"].includes(state) && lives(work) ? state.replace("_", " ") : "";
}

/** What a run on another computer amounts to, in the words of a run. */
function fate(work: Work, machines: Machine[]): Run["status"] {
	const waits = work.slurm && (work.slurm.held || /^\d* ?(PENDING|REQUEUED|on hold)/.test(work.slurm.state));
	if (silent(work, machines)) return "interrupted";
	if (!lives(work)) return work.progress.state === "ended" && work.progress.code === 0 ? "succeeded" : "failed";
	return waits ? "queued" : "running";
}

/** One command or job on another computer; its state is the last one that was seen. */
function away(work: Work, machines: Machine[], theme: Paint, now: number, width?: number): string {
	const { progress, slurm } = work;
	const quiet = silent(work, machines);
	const waits = slurm && (slurm.held || /^\d* ?(PENDING|REQUEUED|on hold)/.test(slurm.state));
	const failed = !lives(work) && !(progress.state === "ended" && progress.code === 0);
	const [icon, color] = ICONS[fate(work, machines)];
	const reason = slurm?.rows.find((row) => row.reason)?.reason;
	const said = slurm ? flat(`${slurm.held ? "on hold" : slurm.state.toLowerCase()}${waits && reason ? ` (${reason})` : ""}`) : failed ? (progress.state === "ended" ? `exit ${progress.code}` : progress.state) : "";
	const gpus = slurm?.rows.length === 1 && slurm.rows[0]?.gpus ? `${slurm.rows[0].gpus} GPU` : "";
	const age = quiet ? `${quiet}, seen ${span(now - work.seen_at)} ago` : span((lives(work) ? now : work.seen_at) - work.started_at);
	const prefix = `${theme.fg(color, icon)} ${middle(flat(work.machine), 16)}`;
	const tail = [gpus, theme.fg(quiet ? "warning" : "muted", age)].filter(Boolean).join(" ");
	const job = slurm ? `job ${flat(slurm.job ?? "?")}` : "";
	// Shorten the reason before the job ID, never the last observation.
	const room = width ? width - visibleWidth(prefix + tail) - 2 : Infinity;
	const stateWidth = Math.min(40, Math.max(10, room - visibleWidth(job) - 1));
	const state = said && theme.fg(failed ? "error" : "muted", truncateToWidth(said, stateWidth, "…"));
	const suffix = [state, tail].filter(Boolean).join(" ");
	const available = Math.max(1, room - (state ? visibleWidth(state) + 1 : 0));
	const what = truncateToWidth(job || flat(work.command), width ? available : job ? visibleWidth(job) : 24, "…");
	return `${prefix} ${what} ${suffix}`;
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

/** Puts parts side by side as long as they fit, and counts those that found no line. */
function flow(parts: string[], width: number, max = Number.POSITIVE_INFINITY, gap = GAP): string[] {
	const lines: string[] = [];
	const all = parts.filter(Boolean);
	for (const [at, part] of all.entries()) {
		const last = lines.at(-1);
		if (last !== undefined && visibleWidth(last) + visibleWidth(gap) + visibleWidth(part) <= width) {
			lines[lines.length - 1] = last + gap + part;
		} else if (lines.length < max) lines.push(part);
		else {
			const more = ` +${all.length - at} more`;
			lines[lines.length - 1] = truncateToWidth(last ?? "", width - more.length, "…") + more;
			break;
		}
	}
	return lines;
}

/** What spends money or waits for the user: first wherever "now" goes. */
function urgent(view: View, theme: Paint, inner: number): string[] {
	const out: string[] = [];
	const wrap = (text: string, max: number) => {
		const all = wrapTextWithAnsi(text, inner);
		const some = all.slice(0, max);
		if (all.length > max) some.push(`${truncateToWidth(some.pop() ?? "", inner - 1, "")}…`);
		out.push(...some);
	};
	// Ahead of what needs the user: a low pane cuts what comes later, and this spends money without a question.
	if (view.paid?.length) wrap(theme.fg("warning", `$ pays for ${flat(view.paid.join(", "))}; /oms paid off`), 2);
	for (const text of view.attention.slice(0, 3)) wrap(theme.fg("error", `needs you${SEP}${flat(text)}`), 2);
	return out;
}

/** Pi's own agent: what it does now and for how long, or how long it has been idle. Pi's footer shows its model. */
function mainRow(view: View, theme: Paint, now: number): string {
	const doing = view.doing
		? `${activity(view.doing.text)}${theme.fg("muted", `${SEP}${span(now - view.doing.at)}`)}`
		: theme.fg("muted", `idle${view.settled ? `${SEP}${span(now - view.settled)}` : ""}`);
	return `${theme.fg("dim", "main")}${SEP}${doing}`;
}

/** By how they stand: running, done, failed. */
function tally(all: Run["status"][]): [number, number, number] {
	const live = all.filter((status) => isLive({ status })).length;
	const done = all.filter((s) => s === "succeeded" || s === "cancelled").length;
	return [live, done, all.length - live - done];
}

/** A shell command, here or on another computer, is no agent. */
const commands = (run: Run): boolean => run.action === "job" || run.action === "remote";

/** What the list holds: agents, then commands with those on other computers. One line, or two where it is narrow. */
function runsTitle(view: View, theme: Paint, inner: number): string[] {
	const { work: afar = [], machines = [] } = view.elsewhere ?? {};
	const part = (name: string, all: Run["status"][]) => {
		const [live, done, failed] = tally(all);
		return all.length ? theme.fg("dim", [name, live && `${live} running`, failed && `${failed} failed`, done && `${done} done`].filter(Boolean).join(SEP)) : "";
	};
	const status = (of: boolean) => view.runs.filter((run) => commands(run) === of).map((run) => run.status);
	return flow([part("agents", status(false)), part("commands", [...status(true), ...afar.map((work) => fate(work, machines))])], inner, 2);
}

/** Warnings, then Pi's own agent and its goal. */
function nowRows(view: View, theme: Paint, inner: number, now: number): string[] {
	const out = urgent(view, theme, inner);
	const fit = (text: string) => truncateToWidth(text, inner, "…");
	out.push(fit(mainRow(view, theme, now)));
	if (view.goal) out.push(fit(`${theme.fg("dim", "goal")}${SEP}${flat(view.goal)}`));
	else if (view.objective) out.push(fit(`${theme.fg("dim", "goal")} ${goal(view.objective)}`));
	return out;
}

function runRows(view: View, theme: Paint, inner: number, now: number, room: number, wide = false): string[] {
	const { work: afar = [], machines = [] } = view.elsewhere ?? {};
	const total = view.runs.length + afar.length;
	if (!total || room < 1) return [];
	const out = runsTitle(view, theme, inner).slice(0, room);
	const titles = out.length;
	const space = Math.min(100, room - titles);
	const count = total > space && space > 1 ? space - 1 : space;
	for (const run of view.runs.slice(0, count)) out.push(agent(run, theme, now, inner, wide));
	for (const work of afar.slice(0, count + titles - out.length)) out.push(away(work, machines, theme, now, wide ? inner : undefined));
	const hidden = total + titles - out.length;
	if (hidden && out.length < room) out.push(theme.fg("muted", `+${hidden} more · /oms agents`));
	else if (hidden) out[titles - 1] += theme.fg("muted", `${SEP}+${hidden} more`);
	return out;
}

/** The share left of an account's tightest window; unknown sorts last. */
const tightest = (p: Provider) => 100 - Math.max(-1, ...(p.quota?.windows ?? []).map((w) => w.used_percent));

/**
 * Lines above the editor. Pi's footer below it already has path, branch, model
 * and context. Two lines at most on a narrow screen, four on any.
 */
export function compact(view: View, theme: Paint, width: number, now: number, minimal = false): string[] {
	const narrow = width < NARROW;
	const alerts = view.attention.map((text) => theme.fg("error", `! ${flat(text)}`));
	const { work: afar = [], machines = [] } = view.elsewhere ?? {};
	// The pane lists the agents; here they are counted.
	const [agents] = tally(view.runs.filter((run) => !commands(run)).map((run) => run.status));
	const [here, done, failed] = tally(view.runs.map((run) => run.status));
	// A failure first: what comes later may find no room.
	const running = [
		failed ? theme.fg("error", `✗ ${failed} failed`) : "",
		agents ? theme.fg("accent", `● agents ${agents} running`) : "",
		here > agents ? theme.fg("accent", `● commands ${here - agents} running`) : "",
		done ? theme.fg("success", `✓ ${done} done`) : "",
		...afar.map((work) => away(work, machines, theme, now)),
	];
	// Without limits or a problem there is nothing to say here.
	const telling = (view.providers ?? []).filter((p) => p.program && (p.provider !== "pi" || p.quota || p.auth === "required"));
	const sorted = narrow ? [...telling].sort((a, b) => tightest(a) - tightest(b)) : telling;
	let shares = sorted.map((p) => quota(p, theme, now, !narrow, view.using.includes(p.id)));
	if (!view.providers || view.problem) shares = [theme.fg("muted", flat(view.problem ?? "limits: loading…"))];
	else if (shares.length) shares[0] = `${theme.fg("dim", "limits")} ${shares[0]}`;
	if (view.billing) shares.unshift(theme.fg(view.billing.ok ? "warning" : "error", flat(view.billing.text)));
	const changes = [...work(view.git, theme), ...hosted(view.hosted, theme)].join(SEP);
	const paid = view.paid?.length ? theme.fg("warning", `$ ${flat(view.paid.join(", "))}`) : "";
	let lines: string[];
	if (minimal || narrow) {
		const live = here + afar.filter(lives).length;
		const busy = minimal || live > 2 || failed
			? [failed ? theme.fg("error", `✗ ${failed}`) : "", live ? theme.fg("accent", `● ${live} running`) : "", done ? theme.fg("success", `✓ ${done}`) : ""]
			: running;
		const first = [...alerts, paid, ...busy, changes];
		lines = minimal ? flow([...first, ...shares], width, 1) : [...flow(first, width, 1), ...flow(shares, width, 1)];
	} else {
		const most = alerts.length ? 1 : 2;
		// The goal and what happens now, one line, while there is a request.
		const aim = view.goal || view.objective
			? [`${theme.fg("accent", "▸")} ${view.goal ? `goal${SEP}${flat(view.goal)}` : goal(view.objective ?? "")}${view.doing ? theme.fg("muted", `${SEP}${activity(view.doing.text)}`) : ""}`]
			: [];
		const room = 4 - most - alerts.slice(0, 1).length - aim.length;
		lines = [...alerts.slice(0, 1), ...aim, ...flow([paid, changes, ...running], width, most), ...flow(shares, width, room)];
	}
	return lines.map((line) => truncateToWidth(line, width));
}

/** A part under its dim one-word name; a part with nothing to say has none. */
const titled = (name: string, rows: string[], theme: Paint): string[] => (rows.length ? [theme.fg("dim", name), ...rows] : []);

/** Parts below each other, cut where the pane ends. */
function stack(groups: string[][], theme: Paint, height: number): string[] {
	const out = groups.filter((part) => part.length).flatMap((part, at) => (at ? ["", ...part] : part));
	if (out.length > height) out.splice(height - 1, Number.POSITIVE_INFINITY, theme.fg("muted", "… /oms shows the rest"));
	return out;
}

/** The pane beside Pi: what happens first, because a low terminal cuts off its end. */
export function column(view: View, theme: Paint, width: number, height: number, now: number): string[] {
	// Only the left margin is mandatory on a very narrow sidebar.
	const inner = width - (width < 18 ? 1 : 2);
	const work = titled("work", workRows(view, theme, inner), theme);
	const limits = titled("subscriptions", limitRows(view, theme, inner, now, Math.max(1, height - 1)), theme);
	const doing = titled("now", nowRows(view, theme, inner, now), theme);
	doing.push(...runRows(view, theme, inner, now, height - doing.length));
	return stack([doing, work, limits], theme, height).map((line) => ` ${truncateToWidth(line, inner)}`);
}

/** A share of the width for each column, so that none jumps when another grows or empties. */
const SHARES: Record<2 | 3, number[]> = { 2: [0.5, 0.5], 3: [0.28, 0.36, 0.36] };

/** Keep status columns stable; tasks use the whole band below them. */
export function band(view: View, theme: Paint, width: number, height: number, now: number): string[] {
	const count = width >= 108 ? 3 : width >= 76 ? 2 : 1;
	if (count === 1) return column(view, theme, width, height, now);
	const widths = SHARES[count].map((share, at, all) => (at === all.length - 1 ? width - all.slice(0, -1).reduce((sum, s) => sum + Math.floor(width * s), 0) : Math.floor(width * share)));
	const work = titled("work", workRows(view, theme, widths[0]! - 2), theme);
	const doing = titled("now", nowRows(view, theme, widths[count === 3 ? 2 : 0]! - 2, now), theme);
	const runs = view.runs.length + (view.elsewhere?.work.length ?? 0);
	const reserve = runs ? Math.min(runs + runsTitle(view, theme, width - 2).length, Math.max(3, Math.ceil(height / 2))) : 0;
	const top = Math.min(height, Math.max(doing.length, height - reserve));
	const limits = titled("subscriptions", limitRows(view, theme, widths[1]! - 2, now, Math.max(1, top - 1)), theme);
	const groups = count === 3 ? [[work], [limits], [doing]] : [[doing, work], [limits]];
	const columns = groups.map((group) => stack(group, theme, top));
	const lines = Array.from({ length: Math.max(...columns.map((lines) => lines.length)) }, (_, row) =>
		columns.map((lines, at) => ` ${truncateToWidth(lines[row] ?? "", (widths[at] ?? 2) - 2, "…", true)} `).join("").trimEnd(),
	);
	for (const row of runRows(view, theme, width - 2, now, height - lines.length, true)) lines.push(` ${truncateToWidth(row, width - 2)}`);
	return lines;
}

/** The rows the pane above Pi needs to show it all at this width. */
export const needed = (view: View, theme: Paint, width: number, now: number): number => band(view, theme, width, Number.MAX_SAFE_INTEGER, now).length;
