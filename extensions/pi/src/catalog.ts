// Two views of one providers.list snapshot. Only presentation is shared across
// logins: limits, billing and model capabilities always belong to a route.
import { visibleWidth } from "@earendil-works/pi-tui";
import * as fmt from "./format.ts";
import type { Methods, Provider } from "./protocol.ts";
import { fullest, label, level, middle, named, OLD, type Paint, recentHealth } from "./view.ts";

type Snapshot = Methods["providers.list"][1];
type Model = Provider["models"][number];
type Route = { p: Provider; m: Model };
type Tab = "providers" | "models";
type Row = { title: string; group?: string; info(): string; paint(theme: Paint, width: number): string };
const connected = (p: Provider) => !!p.program && p.auth === "ok";
const brand = (id: string) => id === "agy" ? "Antigravity" : named(fmt.flat(id));
const pad = (s: string, width: number) => middle(s, width) + " ".repeat(Math.max(0, width - visibleWidth(s)));

const stale = (p: Provider, now = Date.now() / 1000) => p.state === "quota_stale" || !!p.quota && (p.quota.kept || now - p.quota.observed_at > OLD);
const column = (width: number) => Math.max(8, Math.min(25, Math.floor(width * 0.52)));
const warning = (p: Provider) => stale(p) ? "Last reading is stale.\n" : "";

function account(p: Provider): string {
	const name = brand(p.provider);
	const plan = fmt.flat(p.plan ?? "").toLowerCase();
	const tier = plan.replace(`${p.provider} `, "");
	if (p.provider === "codex" && tier === "edu") return `${name} 학교 · Edu`;
	if (p.id === "codex" && (tier === "pro" || tier === "plus")) return `${name} 개인 · ${named(tier)}`;
	return [p.id === p.provider ? name : fmt.flat(p.id), tier && tier !== "tier not reported" ? named(tier) : ""].filter(Boolean).join(" · ");
}

function health(m: Model, theme: Paint): string {
	const seen = recentHealth(m);
	return seen ? theme.fg(seen.up ? "success" : "error", seen.up ? "online" : "offline") : theme.fg("dim", "not checked");
}

/** One binding window per quota group. A refusal beats a positive balance. */
function balance(p: Provider, group: string, theme: Paint, room: number): string {
	const now = Date.now() / 1000;
	if (!p.program) return theme.fg("dim", "not installed");
	if (p.auth !== "ok") return theme.fg("warning", p.auth === "required" ? "login required" : "login unknown");
	if (p.billing === "metered") return theme.fg("warning", "paid API");
	if (p.billing === "unknown") return theme.fg("dim", "billing unknown");
	const q = p.quota;
	const open = (q?.windows ?? []).filter((w) => !w.resets_at || w.resets_at > now);
	const windows = open.filter((w) => (w.group ?? "") === group);
	const refused = open.filter((w) => !w.group || w.group === group).map((w) => fmt.refusal(w.id)).find(Boolean);
	const w = fullest(windows.filter((w) => !fmt.refusal(w.id)));
	const spend = open.some((w) => w.id === "spend_limit");
	const block = spend ? "spend limit reached" : refused?.short ?? (p.state === "exhausted" ? "used up" : "");
	if (stale(p, now)) return theme.fg("warning", `stale${block ? ` · ${block}` : ""}`);
	if (spend) return theme.fg("error", room >= 19 ? block : "admin cap");
	if (block && (!w || w.used_percent < 100)) return theme.fg("error", block);
	if (!w) return theme.fg("dim", q?.windows.length ? "reset · refresh" : "limits unknown");
	const rest = Math.min(100, Math.max(0, 100 - w.used_percent));
	const color = p.state === "unknown" || p.state === "quota_unknown" ? "dim" : level(rest);
	const n = Math.max(rest > 0 ? 1 : 0, Math.round(rest / 10));
	const bar = room >= 34 ? `${theme.fg(color, "█".repeat(n))}${theme.fg("dim", "░".repeat(10 - n))}  ` : "";
	const period = label({ ...w, group: null, id: group ? w.id.replace(`${group}-`, "") : w.id });
	const reset = fmt.until(w.resets_at, now);
	const when = room >= 6 + visibleWidth(period + reset) ? period + reset : reset.trim();
	return `${bar}${theme.fg(color, fmt.left(w.used_percent).padStart(4))}  ${theme.fg("muted", when)}`;
}

function subscriptions(providers: Provider[]): Row[] {
	const rows: Row[] = [];
	const order = [...new Set(providers.map((p) => p.provider))];
	const names = providers.map(account);
	for (const p of [...providers].sort((a, b) => order.indexOf(a.provider) - order.indexOf(b.provider))) {
		const add = (title: string, value: (theme: Paint, room: number) => string, m?: Model) => {
			rows.push({ title, info: () => m ? details({ p, m }) : warning(p) + fmt.provider(p, true), paint(theme, width) {
				const size = column(width);
				const short = width < 50 ? title.replace("Antigravity · ", "AGY · ") : title;
				return `${pad(short, size)}  ${value(theme, width - size - 2)}`;
			} });
		};
		if (connected(p) && p.provider === "pi" && p.models.some((m) => m.billing)) {
			const seen = new Set<string>();
			for (const m of p.models) {
				const route = m.quota_group ?? m.id.split("/")[0] ?? p.id;
				if (m.billing === "local") {
					add(`${m.execution_location === "remote" ? "Remote" : "Local"} · ${fmt.flat(m.id.split("/").at(-1) ?? m.id)}`, (theme) => health(m, theme), m);
				} else if (!seen.has(`${route}:${m.billing}`)) {
					seen.add(`${route}:${m.billing}`);
					add(`${brand(p.id)} · ${fmt.flat(route)}`, (t, room) => m.billing === "subscription"
						? t.fg("muted", room < 24 ? "no quota data" : "plan · no quota data")
						: t.fg("warning", m.billing === "metered" ? "paid API" : room < 15 ? "cost unknown" : "billing unknown"));
				}
			}
			continue;
		}
		const groups = new Set(p.quota?.windows.map((w) => w.group ?? ""));
		if (!groups.size) groups.add("");
		const name = account(p);
		const title = names.indexOf(name) === names.lastIndexOf(name) ? name : `${fmt.flat(p.id)} · ${name}`;
		for (const g of groups) add(title + (g ? ` · ${named(fmt.flat(g))}` : ""), (t, room) => balance(p, g, t, room));
	}
	return rows;
}

function details({ p, m }: Route): string {
	const billing = m.billing ?? p.billing;
	const context = m.context_window ? ` · ${Math.round(m.context_window / 1000)}k context` : "";
	const effort = m.efforts.join(" ") || "no effort setting";
	const seen = recentHealth(m);
	const state = billing === "local" ? [seen ? seen.up ? "online" : `offline: ${seen.why ?? "no answer"}` : "not checked"] : [];
	return fmt.clean([warning(p) + fmt.provider(p), `${m.id} · ${billing}`, ...state, `${effort}${context}`, ...fmt.capabilities(p), ...p.notes].join("\n"));
}

interface Group {
	providers: Set<Provider>;
	models: Map<string, { routes: Route[]; pinned: boolean; main: boolean }>;
}

/** Pi's Codex route and the Codex CLI can offer the same model. Do not
 * merge other namespaces, versions or billing routes by a fuzzy match. */
function families({ providers, models }: Snapshot, current?: string) {
	const groups = new Map<string, Group>();
	for (const p of providers.filter(connected)) {
		const shelf = models?.find((s) => s.id === p.id);
		// The first column of a core shelf is the exact ID. A second login
		// can omit identical rows. Older cores expose only the full list.
		const shown = shelf && new Set(shelf.lines.map((l) => l.trim().split(/\s+/, 1)[0]));
		for (const m of p.models) {
			const pi = p.provider === "pi";
			const local = m.billing === "local";
			const codex = pi && m.billing === "subscription" && m.id.startsWith("openai-codex/");
			const id = codex ? m.id.slice("openai-codex/".length) : m.id;
			const name = local ? (m.execution_location === "remote" ? "Remote" : "Local") : codex ? "Codex" : pi ? `Pi · ${fmt.flat(m.quota_group ?? m.id.split("/")[0] ?? p.id)}` : brand(p.provider);
			const group: Group = groups.get(name) ?? { providers: new Set(), models: new Map() };
			groups.set(name, group);
			group.providers.add(p);
			const model = group.models.get(id) ?? { routes: [], pinned: false, main: false };
			model.routes.push({ p, m });
			model.main ||= pi && m.id === current;
			model.pinned ||= model.main || local || !models?.length || !!shown?.has(m.id);
			group.models.set(id, model);
		}
	}
	return groups;
}

export class Catalog {
	private groups: Map<string, Group>;
	private expanded = new Set<string>();
	private index = { providers: 0, models: 0 };
	private rows: Record<Tab, Row[]>;
	private disconnected = false;
	private data: Snapshot;
	private main: string | undefined;
	private all: boolean;
	constructor(data: Snapshot, main: string | undefined, current: string | undefined, all: boolean) {
		this.data = data;
		this.main = main;
		this.all = all;
		this.groups = families(data, current);
		const first = [...this.groups].find(([, g]) => [...g.models.values()].some((m) => m.main))?.[0] ?? this.groups.keys().next().value;
		if (first) this.expanded.add(first);
		this.rows = { providers: subscriptions(data.providers.filter(connected)), models: this.models() };
	}

	private models(): Row[] {
		const rows: Row[] = [];
		for (const [name, group] of this.groups) {
			const open = this.expanded.has(name);
			const entries = [...group.models].filter(([, m]) => this.all || m.pinned);
			if (!entries.length) entries.push(...group.models);
			const count = group.models.size;
			const numbers = entries.length === count ? count : `${entries.length}/${count}`;
			const own = [...group.providers].filter((p) => p.provider !== "pi");
			const accounts = own.length > 1 ? ` · ${own.length} accounts` : "";
			const title = `${name}  ${numbers} model${count === 1 ? "" : "s"}${accounts}`;
			const info = () => {
				const shelves = this.data.models?.filter((s) => own.some((p) => p.id === s.id));
				const lines = own.map((p) => warning(p) + fmt.models(p, shelves, this.all));
				// The Pi login can span unrelated endpoints: list only this group's routes.
				for (const p of group.providers) {
					if (p.provider !== "pi") continue;
					lines.push(fmt.provider(p));
					for (const [, model] of entries) for (const r of model.routes) {
						if (r.p === p) lines.push(`  ${r.m.id} · ${r.m.billing ?? p.billing}`);
					}
				}
				return fmt.clean([...lines, ...(this.all ? [] : fmt.hidden(shelves, "pressing a"))].join("\n"));
			};
			rows.push({ title, group: name, paint: (t) => `${open ? "▾" : "▸"} ${t.bold(title)}`, info });
			if (!open) continue;
			for (const [id, model] of entries) {
				const title = fmt.flat(id);
				const bills = new Set(model.routes.map(({ p, m }) => m.billing ?? p.billing));
				const cost = bills.size > 1 ? " · mixed billing" : bills.has("metered") ? " · paid API" : bills.has("unknown") ? " · billing unknown" : "";
				rows.push({ title, group: name, info: () => model.routes.map(details).join("\n\n"), paint: (t) =>
					`  ${model.main ? t.fg("accent", "★ Main ") : ""}${title}${cost ? t.fg("warning", cost) : ""}` });
			}
		}
		return rows;
	}

	move(tab: Tab, step: number) {
		this.index[tab] = Math.max(0, Math.min(this.rows[tab].length - 1, this.index[tab] + step));
	}

	select(tab: Tab) {
		const row = this.rows[tab][this.index[tab]];
		return row && { title: row.title, text: row.info() };
	}

	toggle(tab: Tab, all: boolean) {
		if (tab === "providers") {
			this.disconnected = !this.disconnected;
			this.rows.providers = subscriptions(this.data.providers.filter((p) => this.disconnected || connected(p)));
			this.index.providers = 0;
			return;
		}
		const name = this.rows.models[this.index.models]?.group;
		if (all) this.all = !this.all;
		else if (name) this.expanded.has(name) ? this.expanded.delete(name) : this.expanded.add(name);
		this.rows.models = this.models();
		this.index.models = Math.max(0, this.rows.models.findIndex((row) => row.group === name));
	}

	render(tab: Tab, theme: Paint, width: number, page: number): string[] {
		const rows = this.rows[tab];
		const head: string[] = [];
		if (tab === "providers") {
			if (this.main) head.push(` ${middle(fmt.flat(this.main), Math.max(8, width - 2))}`);
			const heading = width < 45 ? "Left" : "Remaining · Reset";
			head.push(theme.fg("dim", `   ${pad("Account", column(width - 3))}  ${heading}`));
		}
		const room = Math.max(1, page - head.length);
		const at = this.index[tab];
		const start = Math.max(0, Math.min(rows.length - room, at - Math.floor(room / 2)));
		if (!rows.length) return [...head, " No connected accounts · r refresh"];
		return [...head, ...rows.slice(start, start + room).map((row, i) => ` ${start + i === at ? theme.fg("accent", "›") : " "} ${row.paint(theme, width - 3)}`)];
	}
}
