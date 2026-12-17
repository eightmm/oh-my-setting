// The Agent Hub: recent runs from every session, provider limits and models.
import { basename } from "node:path";
import type { Theme } from "@earendil-works/pi-coding-agent";
import { type Component, matchesKey, truncateToWidth, wrapTextWithAnsi } from "@earendil-works/pi-tui";
import type { Core } from "./core.ts";
import * as format from "./format.ts";
import { isLive, type Run } from "./protocol.ts";

export const TABS = ["agents", "providers", "models"] as const;
export type Tab = (typeof TABS)[number];

export interface HubHost {
	core: Pick<Core, "call">;
	cwd: string;
	/** Pi's own model and who pays for it. */
	main(): Promise<string | undefined>;
	theme: Pick<Theme, "fg" | "bold">;
	rows(): number;
	redraw(): void;
	done(): void;
}

const ICONS: Record<Run["status"], [string, "accent" | "success" | "error" | "warning" | "muted"]> = {
	queued: ["○", "muted"],
	running: ["●", "accent"],
	succeeded: ["✓", "success"],
	failed: ["✗", "error"],
	timed_out: ["⏱", "warning"],
	cancelled: ["■", "warning"],
	interrupted: ["!", "warning"],
};

export class Hub implements Component {
	private readonly host: HubHost;
	private tab: Tab;
	private runs: Run[] = [];
	private selected: string | undefined;
	private pages: Partial<Record<Tab, string>> = {};
	private message = "Loading…";
	/** The last error, shown until the next key. */
	private problem: string | undefined;
	/** An opened report or transcript; `offset` is set while it follows a run. */
	private reader: { run: string; title: string; text: string; offset?: number } | undefined;
	private top = 0;
	private follow = true;
	private timer: NodeJS.Timeout | undefined;
	private busy = false;
	private again = false;
	private closed = false;

	constructor(host: HubHost, tab: Tab = "agents") {
		this.host = host;
		this.tab = tab;
		void this.load();
	}

	/** Runs started elsewhere send no notification here, so an open list is polled. */
	async load(): Promise<void> {
		if (this.busy) this.again = true;
		if (this.busy || this.closed) return;
		this.busy = true;
		try {
			if (this.reader) await this.read();
			if (this.tab === "agents") {
				this.runs = (await this.host.core.call("agent.list", { limit: 50 })).runs;
				this.message = "No agents yet.";
				// Pinned, so a run that starts later does not move the selection.
				this.selected ??= this.runs[0]?.id;
			} else if (!this.pages[this.tab]) {
				const { providers } = await this.host.core.call("providers.list", {});
				const main = await this.host.main();
				this.pages.providers = [...(main ? [main] : []), ...providers.map((p) => format.provider(p, true))].join("\n");
				this.pages.models = providers.filter((p) => p.program).map(format.models).join("\n");
			}
		} catch (error) {
			this.message = this.problem = (error as Error).message;
		} finally {
			this.busy = false;
		}
		// It may have been closed while the core answered.
		if (this.closed) return;
		if (this.again) {
			this.again = false;
			return this.load();
		}
		clearTimeout(this.timer);
		if (this.tab === "agents") this.timer = setTimeout(() => void this.load(), 1000).unref();
		this.host.redraw();
	}

	dispose(): void {
		this.closed = true;
		clearTimeout(this.timer);
	}

	invalidate(): void {}

	private get current(): Run | undefined {
		return this.runs.find((r) => r.id === this.selected) ?? this.runs[0];
	}

	private async open(kind: "report" | "transcript"): Promise<void> {
		const run = this.current;
		if (!run) return;
		this.selected = run.id;
		this.top = 0;
		this.follow = kind === "transcript";
		this.reader = { run: run.id, title: `${kind} · ${format.who(run)}`, text: "" };
		if (kind === "transcript") this.reader.offset = -1;
		else {
			const { run: full, text } = await this.host.core.call("agent.result", { id: run.id });
			const head = format.facts(full);
			this.reader.text = `${head}\n${format.clean(full.route.join("; "))}\n\n${format.clean(text || full.summary)}`;
		}
		await this.load();
	}

	private async read(): Promise<void> {
		const reader = this.reader;
		if (reader?.offset === undefined) return;
		const from = reader.offset < 0 ? {} : { offset: reader.offset };
		const { text, next } = await this.host.core.call("agent.output", { id: reader.run, ...from });
		reader.offset = next;
		// Long transcripts keep their end; the core stores the rest.
		reader.text = (reader.text + format.clean(text)).slice(-200_000);
	}

	private act(work: Promise<unknown>): void {
		work.then(
			() => this.load(),
			(error: Error) => {
				this.problem = error.message;
				this.host.redraw();
			},
		);
	}

	handleInput(data: string): void {
		this.problem = undefined;
		const key = (...ids: Parameters<typeof matchesKey>[1][]) => ids.some((id) => matchesKey(data, id));
		const step = key("up", "k") ? -1 : key("down", "j") ? 1 : key("pageUp") ? -this.page : key("pageDown") ? this.page : 0;
		if (key("escape", "q", "ctrl+c")) {
			if (!this.reader) return this.host.done();
			this.reader = undefined;
			this.top = 0;
		} else if (step && (this.reader || this.tab !== "agents")) {
			this.top += step;
			this.follow = false;
		} else if (step) {
			const at = this.runs.findIndex((r) => r.id === this.current?.id);
			this.selected = this.runs[Math.min(this.runs.length - 1, Math.max(0, at + step))]?.id;
		} else if (key("end", "shift+g")) {
			this.follow = true;
		} else if (key("tab") && !this.reader) {
			this.tab = TABS[(TABS.indexOf(this.tab) + 1) % TABS.length] ?? "agents";
			this.top = 0;
			this.follow = false;
			void this.load();
		} else if (key("enter") && this.tab === "agents") {
			this.act(this.open("report"));
		} else if (key("t") && this.tab === "agents") {
			this.act(this.open("transcript"));
		} else if (key("x") && this.tab === "agents") {
			const id = this.reader?.run ?? this.current?.id;
			if (id) this.act(this.host.core.call("agent.cancel", { id }));
		}
		this.host.redraw();
	}

	private get page(): number {
		return Math.max(3, Math.floor(this.host.rows() * 0.8) - 4);
	}

	render(width: number): string[] {
		const { theme } = this.host;
		const rule = theme.fg("borderMuted", "─".repeat(width));
		const tabs = TABS.map((t) => (t === this.tab ? theme.bold(theme.fg("accent", t)) : theme.fg("dim", t)));
		const title = this.reader ? theme.fg("accent", this.reader.title) : tabs.join("  ");
		const keys = this.reader
			? "↑↓ scroll · end follow · x cancel · esc back"
			: this.tab === "agents"
				? "↑↓ · enter report · t transcript · x cancel · tab limits · esc close"
				: "↑↓ scroll · tab next · esc close";
		const body = this.reader ? this.scroll(this.reader.text || "No output yet.", width) : this.main(width);
		const foot = this.problem ? theme.fg("error", format.clean(this.problem)) : theme.fg("dim", keys);
		return [rule, ` OMS  ${title}`, "", ...body, "", ` ${foot}`, rule].map((l) =>
			truncateToWidth(l, width),
		);
	}

	private main(width: number): string[] {
		if (this.tab !== "agents") return this.scroll(this.pages[this.tab] ?? this.message, width);
		if (!this.runs.length) return [` ${this.host.theme.fg("dim", this.message)}`];
		const { theme } = this.host;
		const current = this.current as Run;
		// The list keeps the selection in view; details take what is left.
		const size = Math.max(1, Math.min(this.runs.length, Math.ceil(this.page / 2)));
		const at = this.runs.indexOf(current);
		const start = Math.min(Math.max(0, at - size + 1), this.runs.length - size);
		const rows = this.runs.slice(start, start + size).map((run) => {
			const [icon, color] = ICONS[run.status];
			const mark = run === current ? theme.fg("accent", "›") : " ";
			const place = run.cwd === this.host.cwd ? "" : `${theme.fg("dim", `[${format.clean(basename(run.cwd))}]`)} `;
			// A job without a name already shows its command.
			const task = run.action === "job" && !run.name ? "" : theme.fg("muted", format.clean(run.task).split("\n", 1)[0] ?? "");
			const code = run.exit_code ? theme.fg("error", ` exit ${run.exit_code}`) : "";
			return ` ${mark} ${theme.fg(color, icon)} ${run.action.padEnd(8)} ${format.who(run)} ${format.seconds(run)}s${code}  ${place}${task}`;
		});
		const note = isLive(current) ? (current.activity ?? current.status) : `${format.facts(current)}\n${current.summary}`;
		const detail = format.clean(note).split("\n").flatMap((l) => wrapTextWithAnsi(l, Math.max(10, width - 4)));
		return [...rows, "", ...detail.slice(0, Math.max(1, this.page - size - 1)).map((l) => `   ${l}`)];
	}

	private scroll(text: string, width: number): string[] {
		const lines = text.trimEnd().split("\n").flatMap((l) => wrapTextWithAnsi(l, Math.max(10, width - 2)));
		const last = Math.max(0, lines.length - this.page);
		this.top = this.follow ? last : Math.min(last, Math.max(0, this.top));
		if (this.reader?.offset !== undefined && this.top === last) this.follow = true;
		return lines.slice(this.top, this.top + this.page).map((l) => ` ${l}`);
	}
}
