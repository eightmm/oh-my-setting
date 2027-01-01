// The Agent Hub: recent runs from every session, every project at a glance,
// schedules, provider limits and models.
import { basename } from "node:path";
import type { Theme } from "@earendil-works/pi-coding-agent";
import { type Component, matchesKey, truncateToWidth, visibleWidth, wrapTextWithAnsi } from "@earendil-works/pi-tui";
import { Catalog } from "./catalog.ts";
import type { Core } from "./core.ts";
import * as format from "./format.ts";
import { isLive, type Note, type NoteAssessment, type Patch, type Project, type Run, type Schedule, type TerminalSession, type UsageGroup } from "./protocol.ts";
import { Diff, detail, heading, visible } from "./review.ts";
import { fireLine, line, work } from "./schedule.ts";
import { ICONS, span } from "./view.ts";

export const TABS = ["agents", "projects", "providers", "models", "memory", "schedules"] as const;
/** The projects tab reads files only, so it may look again this often. */
const PROJECTS_MS = 5000;
const READER_CHARS = 200_000;
export type Tab = (typeof TABS)[number];
type Selection = { files: [string]; expected_tree: string };
export type Revision = { id: string } & NonNullable<ReturnType<Diff["selection"]>>;

export interface HubHost {
	core: Pick<Core, "call">;
	cwd: string;
	session?: string;
	/** Pi's own model and who pays for it. */
	main(): Promise<string | undefined>;
	model?(): string | undefined;
	/** OMS's terminal sessions on this computer, for the projects tab. */
	sessions?(): Promise<TerminalSession[]>;
	/** The goal of this session, if one is set: pause or resume it, or stop it. */
	goal?: { line(): string | undefined; toggle(): Promise<void>; stop(): Promise<void> };
	theme: Pick<Theme, "fg" | "bold">;
	rows(): number;
	redraw(): void;
	done(): void;
	revise?(revision: Revision): void;
}

/**
 * The facts of a run, also while it is at work: where it was tried before and why it moved on, the
 * model chosen and the one its provider names. Findings come when a worker ends, so those of a live
 * run are of one before.
 */
const sofar = (run: Run): string =>
	format.facts(isLive(run) ? { ...run, findings: [], served_model: run.served_model && format.flat(run.served_model) } : run);

export class Hub implements Component {
	private readonly host: HubHost;
	private tab: Tab;
	private runs: Run[] = [];
	private sessionOnly = false;
	/** Requests acknowledged by the core in this Hub, not terminal outcomes. */
	private readonly cancelling = new Set<string>();
	private selected: string | undefined;
	private catalog: Catalog | undefined;
	private routeUsage: Promise<UsageGroup[] | undefined> | undefined;
	private refreshCatalog = false;
	/** Expand current variants instead of showing the compact list. */
	private all = false;
	private message = "Loading…";
	/** The first e of two that end the goal. */
	private ending = false;
	/** The last error, shown until the next key. */
	private problem: string | undefined;
	/** An opened report, transcript or diff; `offset` is set while it follows a run. */
	private reader: {
		run: string; title: string; text: string; offset?: number; diff?: Diff; live?: boolean;
		wrapped?: { text: string; size: number; lines: string[] };
	} | undefined;
	/** The patch of the selected run, read once. */
	private patch: { run: string; found?: Patch } | undefined;
	/** The run to compare the selected one with. */
	private marked: string | undefined;
	/** The run the next key decides about. */
	private asking: { run: Run; apply: boolean; selection?: Selection } | undefined;
	private projects: Project[] = [];
	private project = 0;
	/** The project whose runs the agents tab lists, chosen in the projects tab. */
	private only: Project | undefined;
	/** Notes kept for this project, this machine and the user, obsolete ones too. */
	private notes: Note[] = [];
	private note = 0;
	/** What the core makes of each note, by id; absent from an older core. */
	private assessments: Record<string, NoteAssessment> = {};
	/** Every schedule that has not ended, or has news for a session. */
	private plans: Schedule[] = [];
	private plan = 0;
	/** The destructive action the next key confirms (`y`) or cancels. */
	/** `yes` is what the y key then does. */
	private confirming: { question: string; yes: string; act: () => Promise<unknown> } | undefined;
	/** What an action did, shown until the next key. */
	private said: string | undefined;
	private top = 0;
	/** A slow preview cannot solicit confirmation for an earlier key. */
	private input = 0;
	private follow = true;
	private timer: NodeJS.Timeout | undefined;
	private pollMs = 1000;
	private busy = false;
	private again = false;
	private closed = false;

	/** `all`: the models tab starts with every model. */
	constructor(host: HubHost, tab: Tab = "agents", all = false) {
		this.host = host;
		this.tab = tab;
		this.all = all;
		void this.load();
	}

	/** Runs started elsewhere send no notification here, so an open list is polled. */
	async load(poll = false): Promise<void> {
		if (!poll) this.pollMs = 1000;
		if (this.busy) this.again = true;
		if (this.busy || this.closed) return;
		// A notice replaces the scheduled poll. A second notice during
		// this read still sets again; an old timer must not do so.
		clearTimeout(this.timer);
		this.busy = true;
		try {
			if (this.reader) await this.read();
			if (this.tab === "agents") {
				const scoped = this.sessionOnly;
				const only = this.only;
				const { runs } = await this.host.core.call("agent.list", {
					limit: 50, ...(scoped ? { session: this.host.session } : {}), ...(only ? { cwd: only.root } : {}),
				});
				if (scoped === this.sessionOnly && only === this.only) {
					// Only back off on an idle list. A notice calls load directly; it
					// never waits for this timer, even if a refresh is in flight.
					const idle = poll && !this.reader && this.runs.length === runs.length && runs.every((run, i) => {
						const last = this.runs[i];
						return !isLive(run) && last?.id === run.id && last.status === run.status && last.seq === run.seq &&
							last.verdict === run.verdict && last.applied_at === run.applied_at;
					});
					// Leave half a second of the eight-second target for the read and redraw.
					this.pollMs = idle ? Math.min(7500, 2 * this.pollMs) : 1000;
					this.runs = runs;
					for (const id of this.cancelling) {
						const shown = runs.find((run) => run.id === id);
						if (shown ? !isLive(shown) : !scoped) this.cancelling.delete(id);
					}
					this.message = scoped ? "No recent runs started in this session." : only ? `No recent runs in ${format.clean(only.name)}.` : "No agents yet.";
					// Pinned, so a run that starts later does not move the selection.
					this.selected ??= runs[0]?.id;
					// A report is read once: once more when its run has ended.
					const reader = this.reader;
					if (reader?.live && runs.some((run) => run.id === reader.run && !isLive(run))) await this.open("report", true);
					await this.look().catch(() => {}); // Counts only; opening the diff says why.
				}
			} else if (this.tab === "projects") {
				const sessions = (await this.host.sessions?.().catch(() => [])) ?? [];
				({ projects: this.projects } = await this.host.core.call("projects.overview", { cwd: this.host.cwd, sessions }));
				this.project = Math.min(this.project, Math.max(0, this.projects.length - 1));
				this.message = "Nothing went on in any project this week.";
			} else if (this.tab === "schedules") {
				({ schedules: this.plans } = await this.host.core.call("schedule.list", {}));
				this.plan = Math.min(this.plan, Math.max(0, this.plans.length - 1));
				this.message = 'Nothing is scheduled. Ask the agent, such as "check CI every morning".';
			} else if (this.tab === "memory") {
				const { entries, assessments } = await this.host.core.call("memory.recall", { cwd: this.host.cwd, obsolete: true });
				this.notes = entries;
				this.assessments = assessments ?? {};
				this.note = Math.min(this.note, Math.max(0, this.notes.length - 1));
				this.message = "No notes. Ask the agent to remember something for later sessions.";
			} else if (!this.catalog || this.refreshCatalog) {
				const refresh = this.refreshCatalog;
				this.refreshCatalog = false;
				this.message = "Loading…";
				this.catalog = undefined;
				this.routeUsage = undefined;
				this.problem = undefined;
				const data = await this.host.core.call("providers.list", { ...(refresh ? { refresh } : {}), local_health: true });
				const main = await this.host.main();
				this.catalog = new Catalog(data, main, this.host.model?.(), this.all);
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
		if (this.tab === "agents") this.timer = setTimeout(() => void this.load(true), this.pollMs).unref();
		if (this.tab === "projects") this.timer = setTimeout(() => void this.load(), PROJECTS_MS).unref();
		// Fires come from other processes too.
		if (this.tab === "schedules") this.timer = setTimeout(() => void this.load(), 5000).unref();
		this.host.redraw();
	}

	dispose(): void {
		this.closed = true;
		clearTimeout(this.timer);
	}

	invalidate(): void {}

	/** Whether this run is on the screen: its row in the list, or its report. */
	watching(id: string): boolean {
		return !this.closed && (this.reader?.run === id || (this.tab === "agents" && this.runs.some((r) => r.id === id)));
	}

	private get current(): Run | undefined {
		return this.runs.find((r) => r.id === this.selected) ?? this.runs[0];
	}

	private async look(run = this.current): Promise<Patch | undefined> {
		if (!run?.patch) return undefined;
		if (this.patch?.run !== run.id) {
			const patch: Hub["patch"] = { run: run.id };
			this.patch = patch;
			patch.found = await this.host.core.call("agent.patch", { id: run.id });
			return patch.found;
		}
		return this.patch?.found;
	}

	private async review(run: Run): Promise<void> {
		const reader = this.reader;
		const stillHere = () => !this.closed && this.tab === "agents" && this.reader === reader
			&& (reader ? this.runs.some((r) => r.id === run.id) : this.current?.id === run.id);
		if (!this.patch?.found) this.patch = undefined;
		let patch: Patch | undefined;
		try {
			patch = await this.look(run);
		} catch (error) {
			if (stillHere()) throw error;
			return;
		}
		if (!stillHere()) return;
		if (!patch) throw new Error(`${run.id} has no patch.`);
		this.selected = run.id;
		this.top = 0;
		this.follow = false;
		const cut = patch.cut ? " · incomplete" : "";
		this.reader = { run: run.id, title: `diff · ${format.who(run)}${cut}`, text: "", diff: new Diff(patch, this.host.theme) };
		this.host.redraw();
	}

	/** `again` keeps the text and the place of an open report until the new one has come. */
	private async open(kind: "report" | "transcript", again = false): Promise<void> {
		const run = this.current;
		if (!run) return;
		if (!again) {
			this.selected = run.id;
			this.top = 0;
			this.follow = kind === "transcript";
			this.reader = { run: run.id, title: `${kind} · ${format.who(run)}`, text: "" };
		}
		const reader = this.reader;
		if (!reader) return;
		if (kind === "transcript") reader.offset = -1;
		else {
			const check = run.action === "job" && !isLive(run) && run.workspace_observation != null;
			const [{ run: full, text, workspace_comparison }, events] = await Promise.all([
				this.host.core.call("agent.result", { id: run.id, ...(check ? { check_workspace: true } : {}) }),
				// Read once, when the report opens; nothing polls the log.
				this.host.core.call("agent.events", { id: run.id }).then(({ events }) => events, () => []),
			]);
			if (this.closed || this.reader !== reader) return;
			// The last lines of the facts tell the main model what it may call.
			const facts = sofar(full).split("\n").filter((line) => !/^(Inspect with oms_changes|Revise: oms_agents)/.test(line)).join("\n");
			const head = [facts, format.timeline(events)].filter(Boolean).join("\n");
			const comparison = format.workspaceComparison(workspace_comparison);
			// The candidates hold what the route says of the chosen one and the skipped.
			const chosen = new Set(full.candidates?.find((c) => c.outcome === "chosen")?.reasons);
			const notes = full.candidates?.length ? full.route.filter((r) => !chosen.has(r) && !r.startsWith("skipped ")) : full.route;
			const route = [...format.why(full.candidates ?? []), format.clean(notes.join("; "))].filter(Boolean).join("\n");
			const body = format.clean(text || full.summary);
			// The core keeps a worker's text when it ends: after a failed attempt, not that of the one at work.
			const whose = isLive(full) && full.attempts.length ? "Output of the last worker that ended:\n" : heading(full);
			const output = body.trim() ? whose + body : isLive(full) ? "No output yet." : "No output captured.";
			// Its row shows a short name.
			const [word, most] = run.action === "job" ? ["Command", 2000] : ["Task", 300];
			const task = format.clean(full.task);
			const command = task && `${word}: ${task.slice(0, most)}${task.length > most ? "…" : ""}`;
			reader.text = [head, command, comparison, route].filter(Boolean).join("\n") + "\n\n" + output;
			reader.live = isLive(full);
		}
		await this.load();
	}

	private async read(): Promise<void> {
		const reader = this.reader;
		if (reader?.offset === undefined) return;
		const from = reader.offset < 0 ? {} : { offset: reader.offset };
		try {
			const { text, next } = await this.host.core.call("agent.output", { id: reader.run, ...from });
			if (this.closed || this.reader !== reader) return;
			reader.offset = next;
			// Long transcripts keep their end; the core stores the rest.
			if (text) reader.text = (reader.text + format.clean(text)).slice(-READER_CHARS);
		} catch (error) {
			if (this.closed || this.reader !== reader) return;
			// Stop following this transcript, not the Hub's run list.
			reader.offset = undefined;
			const reason = format.clean((error as Error).message).slice(0, 500);
			reader.text = (reader.text + `\n\nCould not read more: ${reason}\nReopen the transcript to retry.`).slice(-READER_CHARS);
		}
	}

	private async openCatalog(tab: "providers" | "models"): Promise<void> {
		const catalog = this.catalog;
		const row = catalog?.select(tab);
		if (!row) return;
		const reader = this.reader = { run: "", title: row.title, text: row.info() };
		this.top = 0;
		this.follow = false;
		if (!row.model) return;
		this.routeUsage ??= this.host.core.call("usage.summary", { by: "route", since_secs: 28 * 86400 })
			.then(({ summary }) => summary?.by === "route" && Array.isArray(summary.groups) ? summary.groups : undefined)
			.catch(() => undefined);
		const usage = await this.routeUsage;
		if (this.closed || this.catalog !== catalog || this.tab !== tab || this.reader !== reader || !usage) return;
		reader.text = row.info(usage);
		this.host.redraw();
	}

	private confirmation({ question, yes }: NonNullable<Hub["confirming"]>, width: number): string[] {
		const full = `${question} y ${yes} · any other key: no`;
		return visibleWidth(full) <= width ? [full] : [question, ...wrapTextWithAnsi(`y ${yes} · n no`, Math.max(1, width))];
	}

	private question({ run, apply, selection }: NonNullable<Hub["asking"]>, width: number): string[] {
		const replaced = run.verdict === "superseded" ? `${format.SUPERSEDED} ` : "";
		const warning = format.checkWarning(run);
		const failed = warning ? `Its verify command ${warning}. ` : "";
		const target = selection ? `${replaced}${failed}Apply only ${visible(selection.files[0])} from ${run.id}? Recheck separately.` : apply ? `${replaced}${failed}Apply patch ${run.id} to ${format.clean(run.cwd)}?` : `Verdict on ${run.id}:`;
		const help = apply ? "y apply · any other key: no" : "y accepted · n rejected · any other key: none";
		const full = `${target} ${help}`;
		if (visibleWidth(full) <= width) return [full];
		// Never lose the decision keys to a long working directory or a narrow pane.
		const short = apply ? "y apply · n no" : "y accept · n reject";
		return [...wrapTextWithAnsi(target, Math.max(1, width)).slice(0, this.host.rows() < 16 ? 1 : 3), ...wrapTextWithAnsi(short, Math.max(1, width))];
	}

	private async selectFile(run: Run, diff: Diff): Promise<void> {
		const issued = this.input;
		const position = diff.selection(this.top);
		if (!position) throw new Error("Open a complete file from a patch with a recorded tree first.");
		const selection: Selection = { files: [position.path], expected_tree: position.tree };
		const preview = await this.host.core.call("history.undo", { cwd: run.cwd, id: run.id, forward: true, dry_run: true, ...selection });
		if (this.closed || issued !== this.input || this.reader?.diff !== diff || diff.selection(this.top)?.path !== position.path) return;
		if (preview.review) throw new Error(preview.review);
		if (preview.conflicts.length) throw new Error(`Later edits conflict in ${preview.conflicts.join(", ")}.`);
		if (preview.already) throw new Error("The file already has this change.");
		if (preview.total !== 1 || preview.files[0]?.path !== position.path) throw new Error("The selection changed. Open the diff again.");
		this.asking = { run, apply: true, selection };
	}

	/** The history checks again at application time and records exactly what changed. */
	private async adopt({ id, cwd }: Run, selection?: Selection): Promise<void> {
		const done = await this.host.core.call("history.undo", { cwd, id, forward: true, ...selection });
		if (done.entry) this.said = `Applied as ${done.entry.id}. To take it back, say so in the chat.`;
		else if (done.already) this.said = "The files already have this change.";
		else throw new Error(`Nothing was changed: later edits are in the way in ${done.conflicts.join(", ")}.`);
	}

	private async cancel(id: string): Promise<void> {
		const { run } = await this.host.core.call("agent.cancel", { id });
		if (isLive(run)) {
			this.cancelling.add(id);
			this.said = `Cancel requested for ${id}; the run has not stopped yet.`;
		} else {
			this.cancelling.delete(id);
			this.said = `${id} has already ended: ${run.status}.`;
		}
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
		if (this.closed) return;
		this.input++;
		this.problem = this.said = undefined;
		const ending = this.ending;
		this.ending = false;
		const key = (...ids: Parameters<typeof matchesKey>[1][]) => ids.some((id) => matchesKey(data, id));
		const note = this.notes[this.note];
		if (this.confirming) {
			const { act } = this.confirming;
			this.confirming = undefined;
			if (key("y")) this.act(act());
			return this.host.redraw();
		}
		const plan = this.plans[this.plan];
		if (this.tab === "schedules" && !this.reader && key("up", "k", "down", "j", "x", "p")) {
			const open = plan?.state === "active" || plan?.state === "paused";
			const starting = plan?.state === "done" && plan.history.at(-1)?.outcome === "starting";
			if (key("x") && plan && (open || starting)) this.confirming = { question: `Cancel schedule ${plan.id}?`, yes: "cancel", act: () => this.host.core.call("schedule.set", { id: plan.id, op: "cancel" }) };
			// The user's key is their yes to resume what it does.
			else if (key("p") && plan && open) this.act(this.host.core.call("schedule.set", { id: plan.id, op: plan.state === "active" ? "pause" : "resume", approved: true }));
			else this.plan = Math.min(Math.max(0, this.plans.length - 1), Math.max(0, this.plan + (key("up", "k") ? -1 : key("down", "j") ? 1 : 0)));
			return this.host.redraw();
		}
		if (this.tab === "memory" && !this.reader && key("up", "k", "down", "j", "x", "o")) {
			if (key("x") && note) this.confirming = { question: `Delete note ${note.id}?`, yes: "delete", act: () => this.host.core.call("memory.forget", { cwd: this.host.cwd, id: note.id, delete: true }) };
			else if (key("o") && note?.status === "active") this.act(this.host.core.call("memory.forget", { cwd: this.host.cwd, id: note.id }));
			else this.note = Math.min(Math.max(0, this.notes.length - 1), Math.max(0, this.note + (key("up", "k") ? -1 : key("down", "j") ? 1 : 0)));
			return this.host.redraw();
		}
		if (this.tab === "projects" && !this.reader && key("up", "k", "down", "j", "enter")) {
			const chosen = this.projects[this.project];
			if (key("enter") && chosen) {
				// Its runs, with those of its worktrees; escape lists all again.
				this.only = chosen;
				this.tab = "agents";
				this.runs = [];
				this.selected = undefined;
				this.message = "Loading…";
				void this.load();
			} else this.project = Math.min(Math.max(0, this.projects.length - 1), Math.max(0, this.project + (key("up", "k") ? -1 : key("down", "j") ? 1 : 0)));
			return this.host.redraw();
		}
		if (this.asking) {
			const { run, apply, selection } = this.asking;
			const { id } = run;
			this.asking = undefined;
			const verdict = key("y") ? "accepted" : key("n") ? "rejected" : undefined;
			if (apply && key("y")) this.act(this.adopt(run, selection));
			else if (!apply && verdict) this.act(this.host.core.call("agent.verdict", { id, verdict }));
			return this.host.redraw();
		}
		const step = key("up", "k") ? -1 : key("down", "j") ? 1 : key("pageUp") ? -this.page : key("pageDown") ? this.page : 0;
		if (!this.reader && (this.tab === "providers" || this.tab === "models")) {
			const tab = this.tab;
			if (key("r")) {
				this.refreshCatalog = true;
				void this.load();
			} else if (step || key("end", "shift+g", "home")) {
				this.catalog?.move(tab, step || (key("home") ? -Infinity : Infinity));
			} else if (key("a") || (tab === "models" && key("space"))) {
				if (tab === "models" && key("a")) this.all = !this.all;
				this.catalog?.toggle(tab, key("a"));
			} else if (key("enter")) {
				void this.openCatalog(tab);
			}
		}
		if (key("escape", "q", "ctrl+c")) {
			if (!this.reader && this.only && this.tab === "agents" && key("escape")) {
				this.only = undefined;
				this.runs = [];
				this.selected = undefined;
				void this.load();
			} else if (!this.reader) return this.host.done();
			this.reader = undefined;
			this.top = 0;
		} else if (step && !this.reader && (this.tab === "providers" || this.tab === "models")) {
			return this.host.redraw();
		} else if (step && (this.reader || this.tab !== "agents")) {
			this.top += step;
			this.follow = false;
		} else if (step) {
			const at = Math.max(0, this.runs.findIndex((r) => r.id === this.selected));
			const next = this.runs[Math.min(this.runs.length - 1, Math.max(0, at + step))];
			this.selected = next?.id;
			if (next?.patch) void this.load();
		} else if (key("end", "shift+g")) {
			this.follow = true;
		} else if (key("tab", "shift+tab") && !this.reader) {
			this.tab = TABS[(TABS.indexOf(this.tab) + (key("tab") ? 1 : TABS.length - 1)) % TABS.length] ?? "agents";
			this.top = 0;
			this.follow = false;
			void this.load();
		} else if (key("s") && this.tab === "agents" && !this.reader && this.host.session) {
			this.sessionOnly = !this.sessionOnly;
			this.runs = [];
			this.message = "Loading…";
			void this.load();
		} else if (key("enter") && this.tab === "agents") {
			this.act(this.open("report"));
		} else if (key("g", "e") && this.tab === "agents" && !this.reader && this.host.goal?.line()) {
			const { goal } = this.host;
			// Ending takes a second e, as applying takes a second key.
			if (key("g")) this.act(goal.toggle());
			else if (ending) this.act(goal.stop());
			else {
				this.ending = true;
				this.said = "Press e again to end the goal.";
			}
		} else if (key("t") && this.tab === "agents") {
			this.act(this.open("transcript"));
		} else if (key("x") && this.tab === "agents") {
			const id = this.reader?.run ?? this.current?.id;
			if (id && this.runs.some((r) => r.id === id && isLive(r))) this.confirming = { question: `Cancel ${id}?`, yes: "cancel", act: () => this.cancel(id) };
			else if (id) this.act(this.cancel(id));
		} else if (this.reader?.diff && this.host.revise && key("r")) {
			const run = this.runs.find((r) => r.id === this.reader?.run);
			const position = this.reader.diff.selection(this.top);
			if (!position) this.problem = "Open a complete file from a patch with a recorded tree first.";
			else if (run?.patch && !run.of && !isLive(run)) this.host.revise({ id: run.id, ...position });
		} else if (this.reader?.diff && key("f")) {
			const run = this.runs.find((r) => r.id === this.reader?.run);
			if (run?.patch && !run.of && !isLive(run)) this.act(this.selectFile(run, this.reader.diff));
		} else if (this.reader?.diff && key("n", "p")) {
			this.top = this.reader.diff.jump(this.top, key("n") ? 1 : -1);
		} else if (this.tab === "agents" && key("d", "m", "v", "a")) {
			const reader = this.reader;
			const run = reader ? this.runs.find((r) => r.id === reader.run) : this.current;
			if (!run) {
				if (reader) this.problem = `Run ${reader.run} is no longer in the recent runs. Close this reader first.`;
				return this.host.redraw();
			}
			if (key("d")) this.act(this.review(run));
			else if (key("m")) this.marked = this.marked === run.id ? undefined : run.id;
			else if (key("v") && isLive(run)) this.problem = "There is no result to judge yet.";
			else if (key("v")) this.asking = { run, apply: false };
			else if (key("a") && run.patch && !run.of && !isLive(run)) this.asking = { run, apply: true };
		}
		this.host.redraw();
	}

	/** Lines that the key help takes beyond its first. */
	private wrapped = 0;

	private get page(): number {
		const goal = this.tab === "agents" && !this.reader && this.host.goal?.line() ? 2 : 0;
		return Math.max(3, Math.floor(this.host.rows() * 0.8) - 4 - goal - this.wrapped);
	}

	render(width: number): string[] {
		const { theme } = this.host;
		const rule = theme.fg("borderMuted", "─".repeat(width));
		const label = (tab: Tab) => tab === "providers" ? "subscriptions" : tab;
		const active = theme.bold(theme.fg("accent", `› ${label(this.tab)}`));
		const tabs = TABS.map((tab) => tab === this.tab ? active : theme.fg("dim", label(tab))).join("  ");
		const run = this.current;
		// Superseded patches and failed checks get a warning on `a`. A verifier's patch cannot be applied.
		const apply = run && (run.verdict === "superseded" || format.checkWarning(run) || run.of) ? "" : "a apply · ";
		const aim = this.tab === "agents" && !this.reader ? this.host.goal?.line() : undefined;
		const scope = this.tab === "agents" ? [
			this.host.session ? (this.sessionOnly ? "Started here (s)" : "All sessions (s)") : "",
			this.only ? `in ${format.flat(this.only.name)}` : "",
		].filter(Boolean).join("  ") : "";
		const nav = visibleWidth(tabs) + 8 <= width ? tabs : active;
		const shown = nav === active || visibleWidth(tabs) + visibleWidth(scope) + 8 <= width;
		const keys = this.reader?.diff
			? `↑↓ scroll · n/p file · ${this.host.revise && !run?.of ? "r revise · " : ""}${apply ? "f apply file · " : ""}${apply}v verdict · esc back`
			: this.reader
				? `↑↓ scroll · ${this.reader.offset === undefined ? "" : "end follow · "}${this.runs.some((r) => r.id === this.reader?.run && isLive(r)) ? "x cancel · " : ""}esc back`
				: width < 70 && (this.tab === "models" || this.tab === "providers")
					? width < 34 ? "↵  a  r  tab  esc" : this.tab === "models" ? "↵ info  space  a  r refresh  tab" : "↵ info  a all  r refresh  tab"
				: this.tab === "agents"
					? `↑↓ · ${aim ? "g pause/resume · e end goal · " : ""}${run?.patch ? `d diff · ${apply}v verdict · m compare · ` : ""}enter report · t transcript · ${run && isLive(run) ? "x cancel · " : ""}${this.host.session && !shown ? `s ${this.sessionOnly ? "all sessions" : "this session"} · ` : ""}tab projects · esc ${this.only ? "all projects" : "close"}`
					: this.tab === "projects"
						? "↑↓ · enter its runs · tab next · esc close"
						: this.tab === "memory"
						? "↑↓ · o obsolete · x delete · tab next · esc close"
						: this.tab === "models"
							? `↑↓ · space fold · enter details · a ${this.all ? "compact" : "all models"} · tab next · r refresh · esc close`
						: this.tab === "schedules"
							? "↑↓ · p pause/resume · x cancel · tab next · esc close"
						: "↑↓ · enter details · a all logins · r refresh · tab next · esc close";
		const help = wrapTextWithAnsi(keys, Math.max(1, width - 1)).slice(0, this.host.rows() < 16 ? 2 : 3);
		// What is longer than the Hub is wide wraps, within the rows the key help may take.
		const wrap = (text: string) => wrapTextWithAnsi(format.clean(text), Math.max(1, width - 1)).slice(0, this.host.rows() < 16 ? 2 : 3);
		const foot = this.problem
			? wrap(this.problem).map((line) => theme.fg("error", line))
			: this.confirming
				? this.confirmation(this.confirming, width - 1).map((line) => theme.fg("accent", line))
				: this.asking
					? this.question(this.asking, width - 1).map((line) => theme.fg("accent", line))
					: this.said
						? wrap(this.said).map((line) => theme.fg("success", line))
						: help.map((line) => theme.fg("dim", line));
		this.wrapped = foot.length - 1;
		const lead = aim ? [` ${theme.fg("accent", "goal")} ${format.clean(aim)}`, ""] : [];
		const body = this.reader ? this.scroll(this.reader.text || "No output yet.", width) : [...lead, ...this.main(width, run)];
		// After the body, which knows where a diff is scrolled to.
		const place = this.reader?.diff ? `${this.reader.diff.place(this.top)} · ` : "";
		const title = this.reader ? theme.fg("accent", place + this.reader.title) : nav + (scope && shown ? `  ${theme.fg("muted", scope)}` : "");
		return [rule, ` ${theme.bold("OMS")}  ${title}`, "", ...body, "", ...foot.map((line) => ` ${line}`), rule].map((l) =>
			truncateToWidth(l, width),
		);
	}

	private main(width: number, current: Run | undefined): string[] {
		if (this.tab === "memory") return this.memory(width);
		if (this.tab === "projects") return this.overview(width);
		if (this.tab === "schedules") return this.schedules(width);
		if (this.tab !== "agents") return this.catalog?.render(this.tab, this.host.theme, width, this.page) ?? [` ${format.flat(this.message)}`];
		if (!current) return [` ${this.host.theme.fg("dim", this.message)}`];
		const { theme } = this.host;
		// The list keeps the selection in view; details take what is left.
		const size = Math.max(1, Math.min(this.runs.length, Math.ceil(this.page / 2)));
		const at = this.runs.indexOf(current);
		const start = Math.min(Math.max(0, at - size + 1), this.runs.length - size);
		const rows = this.runs.slice(start, start + size).map((run) => {
			const [icon, color] = ICONS[run.status];
			const mark = run === current ? theme.fg("accent", "›") : run.id === this.marked ? theme.fg("accent", "*") : " ";
			// A remote run names its project, not a directory here.
			const where = run.action === "remote" ? `project ${run.cwd}` : basename(run.cwd);
			const place = run.cwd === this.host.cwd ? "" : `${theme.fg("dim", `[${format.clean(where)}]`)} `;
			// who() already shows the command of a job and of a remote run.
			const command = run.action === "job" || run.action === "remote";
			const task = command ? "" : theme.fg("muted", format.clean(run.task).split("\n", 1)[0] ?? "");
			const code = run.exit_code ? theme.fg("error", ` exit ${run.exit_code}`) : "";
			const stopping = this.cancelling.has(run.id) ? theme.fg("dim", " · cancel requested") : "";
			// A narrow row keeps the task in view; the details below say the rest.
			const narrow = width < 70;
			const kind = narrow ? (command ? `${run.action} ` : "") : `${run.action.padEnd(8)} `;
			const by = format.who(narrow && !command ? { ...run, model: null, effort: null } : run);
			const named = !narrow && !command && run.model?.startsWith(`${run.provider}-`) ? by.slice(by.indexOf(" ") + 1) : by;
			return ` ${mark} ${theme.fg(color, icon)} ${kind}${named} ${span(format.seconds(run))}${code}${stopping}  ${place}${task}`;
		});
		const patch = this.patch?.run === current.id ? this.patch.found : undefined;
		const marked = this.marked ? this.runs.find((r) => r.id === this.marked) : undefined;
		const known = current.route.filter((r) => r.startsWith("overlap: "));
		// A worker's facts begin with its status and would repeat the overlaps; a command has neither attempts nor a model.
		const command = current.action === "job" || current.action === "remote";
		const worker = command || !isLive(current) ? "" : sofar({ ...current, route: current.route.filter((r) => !r.startsWith("overlap: ")) });
		const activity = this.cancelling.has(current.id) ? "Cancel requested; waiting for the run to stop." : format.activity(current) ?? (worker ? "" : current.status);
		const note = isLive(current) ? [activity, ...known, worker].filter(Boolean).join("\n") : detail(current, patch, marked);
		const below = format.clean(note).split("\n").flatMap((l) => wrapTextWithAnsi(l, Math.max(10, width - 4)));
		return [...rows, "", ...below.slice(0, Math.max(1, this.page - size - 1)).map((l) => `   ${l}`)];
	}

	/** Only the selected project expands. Never include task or worker text. */
	private overview(width: number): string[] {
		const { theme } = this.host;
		if (!this.projects.length) return [` ${theme.fg("dim", this.message)}`];
		const next = (this.projects[this.project]?.actions ?? []).slice(0, Math.max(0, Math.min(3, this.page - 2)));
		const size = Math.max(1, Math.floor((this.page - next.length) / 2));
		const start = Math.min(Math.max(0, this.project - size + 1), Math.max(0, this.projects.length - size));
		return this.projects.slice(start, start + size).flatMap((p, i) => {
			const mark = start + i === this.project ? theme.fg("accent", "›") : " ";
			const flag = p.needs_you ? theme.fg("warning", "!") : " ";
			const name = theme.bold(format.clean(p.name)) + (p.current ? theme.fg("dim", " (here)") : "");
			const sessions = p.sessions.map((s) => `${format.clean(s.name)}${s.terminals ? "" : " (not shown)"}`).join(", ");
			const below = [format.clean(p.root), sessions ? `sessions: ${sessions}` : ""].filter(Boolean).join(" · ");
			const summary = p.needs_you ? theme.fg("warning", p.summary) : theme.fg("muted", p.summary);
			return [` ${mark} ${flag} ${name}  ${summary}`, truncateToWidth(`     ${theme.fg("dim", below)}`, width),
				...(start + i === this.project ? next.map((a) => truncateToWidth(`     ${format.clean(a.line)}`, width)) : [])];
		});
	}

	private schedules(width: number): string[] {
		const { theme } = this.host;
		if (!this.plans.length) return [` ${theme.fg("dim", this.message)}`];
		const size = Math.max(1, Math.min(this.plans.length, Math.ceil(this.page / 2)));
		const start = Math.min(Math.max(0, this.plan - size + 1), this.plans.length - size);
		const rows = this.plans.slice(start, start + size).map((s, i) => {
			const mark = start + i === this.plan ? theme.fg("accent", "›") : " ";
			const place = s.cwd === this.host.cwd ? "" : theme.fg("dim", ` [${format.clean(basename(s.cwd))}]`);
			const row = ` ${mark} ${line(s)}${place}`;
			return s.state === "active" ? row : theme.fg("dim", row);
		});
		const current = this.plans[this.plan] as Schedule;
		const waiting = current.pending.length ? [`${current.pending.length} not told to its session yet`] : [];
		const fires = current.history.length ? current.history.slice(-5).map(fireLine) : ["It has not fired yet."];
		// The row shows the first words of its work; here is all of it.
		const below = [...waiting, ...fires, ...format.clean(work(current)).split("\n")].flatMap((l) => wrapTextWithAnsi(l, Math.max(10, width - 4)));
		return [...rows, "", ...below.slice(0, Math.max(1, this.page - size - 1)).map((l) => `   ${l}`)];
	}

	private memory(width: number): string[] {
		const { theme } = this.host;
		if (!this.notes.length) return [` ${theme.fg("dim", this.message)}`];
		const size = Math.max(1, Math.min(this.notes.length, Math.ceil(this.page / 2)));
		const start = Math.min(Math.max(0, this.note - size + 1), Math.max(0, this.notes.length - size));
		const rows = this.notes.slice(start, start + size).map((n, i) => {
			const mark = start + i === this.note ? theme.fg("accent", "›") : " ";
			const where = `${n.scope} ${n.kind.replace("_", " ")}${n.key ? ` · ${format.clean(n.key)}` : ""}`;
			const confidence = this.assessments[n.id]?.confidence;
			const doubt = confidence === "recheck" ? "needs recheck" : confidence === "inferred" ? "inferred" : "";
			const line = ` ${mark} ${n.id} ${theme.fg("muted", `[${where}]`)}${doubt ? ` ${theme.fg("warning", doubt)}` : ""} ${format.clean(n.content).replace(/\n/g, " ")}`;
			if (n.status !== "obsolete") return line;
			const next = n.superseded_by && this.notes.find((entry) => entry.id === n.superseded_by);
			return theme.fg("dim", `${line} (obsolete${next ? `, see ${format.clean(next.id)}` : ""})`);
		});
		// A row is cut at the width; here is all of the selected note.
		const whole = format.clean(this.notes[this.note]?.content ?? "").split("\n").flatMap((l) => wrapTextWithAnsi(l, Math.max(10, width - 4)));
		return [...rows, "", ...whole.slice(0, Math.max(1, this.page - size - 1)).map((l) => `   ${l}`)];
	}

	private scroll(text: string, width: number): string[] {
		const reader = this.reader!;
		const size = Math.max(10, width - 2);
		const { diff, wrapped } = reader;
		let lines: string[];
		if (diff) lines = diff.render(size);
		else if (wrapped?.text === text && wrapped.size === size) lines = wrapped.lines;
		else {
			lines = text.trimEnd().split("\n").flatMap((l) => wrapTextWithAnsi(l, size));
			if (text.length <= READER_CHARS) reader.wrapped = { text, size, lines };
		}
		// A short last file can still be brought to the top.
		const last = Math.max(0, lines.length - this.page, diff?.files.at(-1) ?? 0, diff?.lastHunk ?? 0);
		this.top = this.follow ? last : Math.min(last, Math.max(0, this.top));
		if (reader.offset !== undefined && this.top === last) this.follow = true;
		return lines.slice(this.top, this.top + this.page).map((l) => ` ${l}`);
	}
}
