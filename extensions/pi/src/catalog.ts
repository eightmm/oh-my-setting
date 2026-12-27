// Two views of one providers.list snapshot. Only presentation is shared across
// logins: limits, billing and model capabilities always belong to a route.
import { visibleWidth } from "@earendil-works/pi-tui";
import * as fmt from "./format.ts";
import { middle } from "./format.ts";
import type { Methods, Provider, UsageGroup } from "./protocol.ts";
import { accounts, balance, brand, connected, named, type Paint, recentHealth, stale } from "./view.ts";

type Snapshot = Methods["providers.list"][1];
type Model = Provider["models"][number];
type Route = { p: Provider; m: Model };
type Tab = "providers" | "models";
type Row = { title: string; group?: string; model?: boolean; info(usage?: UsageGroup[]): string; paint(theme: Paint, width: number): string };
const pad = (s: string, width: number) => middle(s, width) + " ".repeat(Math.max(0, width - visibleWidth(s)));

const column = (width: number) => Math.max(8, Math.min(25, Math.floor(width * 0.52)));
const warning = (p: Provider) => stale(p) ? "Last reading is stale.\n" : "";

function health(m: Model, theme: Paint): string {
	const seen = recentHealth(m);
	return seen ? theme.fg(seen.up ? "success" : "error", seen.up ? "online" : "offline") : theme.fg("dim", "not checked");
}

/** Vendors can share an AGY allowance. Never turn a pool into a model list. */
function agyVendor(m: Model): string {
	return m.vendor === "openai" ? "OpenAI" : named(fmt.flat(m.vendor || "unknown"));
}

function pool(p: Provider, group: string): Provider {
	if (p.provider !== "agy" || !p.quota) return p;
	const windows = p.quota.windows.filter((w) => !w.group || w.group === group);
	return { ...p, quota: windows.length ? { ...p.quota, windows } : null };
}

function subscriptions(providers: Provider[]): Row[] {
	const rows: Row[] = [];
	for (const { p, title } of accounts(providers)) {
		const add = (title: string, value: (theme: Paint, room: number) => string, m?: Model, group?: string) => {
			rows.push({ title, model: !!m, info: (usage) => {
				if (m) return details({ p, m }, usage);
				if (p.provider !== "agy" || !group) return warning(p) + fmt.provider(p, true);
				const models = p.models.filter((m) => m.quota_group === group);
				return fmt.clean([warning(p) + fmt.provider(pool(p, group), true), `${named(fmt.flat(group))} · AGY quota`,
					...models.map((m) => `  ${agyVendor(m)} · ${m.id}`)].join("\n"));
			}, paint(theme, width) {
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
		for (const g of groups) add(title + (g ? ` · ${named(fmt.flat(g))}` : ""), (t, room) => balance(p, g, t, room, Date.now() / 1000), undefined, g);
	}
	return rows;
}

function history({ p, m }: Route, usage?: UsageGroup[]): string[] {
	if (!usage) return [];
	const row = usage.find((g) => g.key === `${p.id}/${m.id}`);
	if (!row?.runs) return ["28d history unknown"];
	const median = row.median_secs === null ? "unknown" : `${row.median_secs}s`;
	return [[`28d · ${row.runs} run${row.runs === 1 ? "" : "s"} · success ${row.succeeded}/${row.runs} · median run ${median}`,
		...(row.verified.of ? [`verified ${row.verified.yes}/${row.verified.of}`] : []),
		...(row.adopted.of ? [`applied or accepted (incl part) ${row.adopted.yes}/${row.adopted.of}`] : []),
	].join(" · "), fmt.spent(row)].filter(Boolean);
}

function details({ p, m }: Route, usage?: UsageGroup[]): string {
	const billing = m.billing ?? p.billing;
	const context = m.context_window ? ` · ${Math.round(m.context_window / 1000)}k context` : "";
	const effort = m.efforts.join(" ") || "no effort setting";
	const seen = recentHealth(m);
	const state = billing === "local" ? [seen ? seen.up ? "online" : `offline: ${seen.why ?? "no answer"}` : "not checked"] : [];
	const route = p.provider === "agy" ? [`AGY · ${agyVendor(m)} · quota: ${named(fmt.flat(m.quota_group || "unknown"))}`] : [];
	return fmt.clean([warning(p) + fmt.provider(pool(p, m.quota_group ?? "")), ...route, `${m.id}${m.alias_version ? ` (${m.alias_version})` : ""} · ${billing}`, ...state, `${effort}${context}`, ...history({ p, m }, usage), ...fmt.capabilities(p), ...p.notes].join("\n"));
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
			const name = p.provider === "agy" ? `AGY · ${agyVendor(m)}`
				: local ? (m.execution_location === "remote" ? "Remote" : "Local") : codex ? "Codex" : pi ? `Pi · ${fmt.flat(m.quota_group ?? m.id.split("/")[0] ?? p.id)}` : brand(p.provider);
			const group: Group = groups.get(name) ?? { providers: new Set(), models: new Map() };
			groups.set(name, group);
			group.providers.add(p);
			const model = group.models.get(id) ?? { routes: [], pinned: false, main: false };
			model.routes.push({ p, m });
			model.main ||= pi && m.id === current;
			model.pinned ||= model.main || local || p.provider === "agy" || !models?.length || !!shown?.has(m.id);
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
				if (own[0]?.provider === "agy") {
					const lines = [name];
					for (const [, model] of entries) for (const { p, m } of model.routes) {
						lines.push(`${p.id} · ${m.id} · quota: ${named(fmt.flat(m.quota_group || "unknown"))}`);
					}
					return fmt.clean(lines.join("\n"));
				}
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
				const versions = new Set(model.routes.map(({ m }) => m.alias_version));
				const version = versions.size === 1 && model.routes[0]?.m.alias_version;
				const title = fmt.flat(id) + (version ? ` (${version})` : "");
				const bills = new Set(model.routes.map(({ p, m }) => m.billing ?? p.billing));
				const cost = bills.size > 1 ? " · mixed billing" : bills.has("metered") ? " · paid API" : bills.has("unknown") ? " · billing unknown" : "";
				rows.push({ title, group: name, model: true, info: (usage) => model.routes.map((route) => details(route, usage)).join("\n\n"), paint: (t) =>
					`  ${model.main ? t.fg("accent", "★ Main ") : ""}${title}${cost ? t.fg("warning", cost) : ""}` });
			}
		}
		return rows;
	}

	move(tab: Tab, step: number) {
		this.index[tab] = Math.max(0, Math.min(this.rows[tab].length - 1, this.index[tab] + step));
	}

	select(tab: Tab) {
		return this.rows[tab][this.index[tab]];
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
