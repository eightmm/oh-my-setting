// Keeps the HUD up to date. It listens to what happens anyway; limits come from
// the core's cache and Git is read after something may have changed a file.
import type { ExtensionAPI, ExtensionContext, Theme } from "@earendil-works/pi-coding-agent";
import type { Component } from "@earendil-works/pi-tui";
import { type Core, panelSnapshot } from "./core.ts";
import { allowed, describe, inspect, type Main } from "./main.ts";
import { PUBLISHES } from "./jobs.ts";
import { above, area, inTmux, type Look, mouseBack, mouseOn, Pane, place, tmuxColour } from "./pane.ts";
import { HUDS, isLive, type Machine, type Run, type Work } from "./protocol.ts";
import { band, compact, lives, needed, type View } from "./view.ts";

export type HudMode = (typeof HUDS)[number];
/** The height of the pane above Pi: its content's, or as many rows. */
export type HudHeight = "auto" | number;

/** What the user set under `[hud]`. */
export interface HudSettings {
	mode: HudMode;
	height: HudHeight;
	mouse: boolean;
}

/** How often limits are asked for; the core caches them too. */
const LIMITS_MS = 5 * 60_000;
/** When a look at GitHub or other computers that the core did not answer is tried again. */
const RETRY_SECS = 60;
/** Edits often come in groups. */
const SETTLE_MS = 400;
/** Work on another computer that ended well stays visible this many seconds, a failure until the next prompt. */
const RECENT = 60;
/** How the HUD's line about other projects ends; it is replaced as a whole. */
const OTHERS = ": /oms projects";
/** How the line about a newer install ends. */
const RENEW = ": type /reload";
/** The same for an agent; a few minutes, so that the pane still lists it. */
const ENDED = 300;
/** Commands after which there is something new on another computer. */
const AFAR = /\boms(-v2)?\s+(on|attach)\s/;
/** New sizes often come in rows. */
const RESIZE_MS = 100;
/** Words that only say to go on. A separator must stand between two of them, so a long run of words cannot be split in many ways. */
const WORD = "(계속(해|하자|해줘|해 ?주세요)?|응|어|네|예|그래|좋아|ㅇㅇ|ㄱㄱ|진행(해|해줘|하자|해 ?주세요)?|ok(ay)?|yes|yep|yeah|sure|go( on| ahead)?|continue|proceed|carry on|keep going|do it|please do)";
const GO_ON = new RegExp(`^${WORD}([\\s.,!?~]+${WORD})*[\\s.,!?~]*$`, "i");

/** Whether a prompt only says to go on, which keeps the goal before it; any other request is the goal. */
export function goesOn(prompt: string): boolean {
	const text = prompt.trim();
	return text.length <= 40 && GO_ON.test(text);
}

/** How Pi's own model is paid, where that is worth a line. */
const BILLING: Partial<Record<Main["billing"], string>> = { verified_metered: "paid per use", unknown_billing: "billing unknown" };

/** The pane outlives /new and /reload, for which Pi builds the extension anew. */
const PANES = Symbol.for("oms-v2.pane");
const shelf = globalThis as { [PANES]?: Pane };

export interface HudHost {
	core: Core;
	/** This session's runs, newest last. */
	runs(): Run[];
	accounts(): string[];
	/** Paid accounts the user agreed to, with how long. */
	approvals(): string[];
	/** The goal of the session (`oms_goal`) in a few words, if one is set. */
	goal?(): string | undefined;
	/** Says so when an install has replaced this extension. */
	replaced?(): string | undefined;
	/** A job or command on another computer ended while the HUD watched it. */
	ended(work: Work): void;
}

export class Hud {
	mode: HudMode;
	height: HudHeight = "auto";
	mouse = true;
	private readonly host: HudHost;
	private ctx: ExtensionContext | undefined;
	private theme: Theme | undefined;
	private redraw = () => {};
	private pane: Pane | undefined;
	/** The user closed the pane, so it does not come back by itself. */
	private shut = false;
	private readonly view: View;
	private timers: NodeJS.Timeout[] = [];
	private reading = 0;
	private tick: NodeJS.Timeout | undefined;
	private git: { timer?: NodeJS.Timeout; busy: boolean; again: boolean; next: number } = { busy: false, again: false, next: 0 };
	/** What GitHub was asked about last, and how often. */
	private hosted: { at?: string; ahead?: number | null; turn: number; asking?: boolean; timer?: NodeJS.Timeout } = { turn: 0 };
	private afar: { cwd?: string; work: Work[]; machines: Machine[]; timer?: NodeJS.Timeout } = { work: [], machines: [] };
	/** Failures from before this time were there when the user last spoke. */
	private asked = 0;
	private resizing: NodeJS.Timeout | undefined;
	/** Counts calls of `fit`; only the latest one acts. */
	private turn = 0;
	private placed: Promise<void> | undefined;
	private readonly resized = () => {
		clearTimeout(this.resizing);
		this.resizing = setTimeout(() => void this.fit(true), RESIZE_MS).unref();
	};

	constructor(host: HudHost, mode: HudMode) {
		this.host = host;
		this.mode = mode;
		this.view = { cwd: "", using: [], runs: [], attention: [] };
	}

	get shown(): boolean {
		return this.ctx !== undefined && this.mode !== "off";
	}

	start(ctx: ExtensionContext): void {
		if (ctx.mode !== "tui") return;
		this.stop(true);
		this.ctx = ctx;
		this.theme = ctx.ui.theme;
		this.view.cwd = ctx.cwd;
		if (this.mode === "off") return;
		ctx.ui.setStatus("oms", undefined);
		const line: Component = { render: (width) => this.lines(width), invalidate: () => {} };
		ctx.ui.setWidget("oms-hud", (tui, theme) => {
			this.theme = theme;
			this.redraw = () => tui.requestRender();
			return line;
		});
		process.stdout.on("resize", this.resized);
		const every = (ms: number, work: () => void) => this.timers.push(setInterval(work, ms).unref());
		every(LIMITS_MS, () => void this.limits());
		// Countdowns move by the minute, and files can change outside Pi.
		every(60_000, () => {
			this.touched();
			this.renewed();
			void this.others();
		});
		this.placed = this.fit();
		void this.main();
		void this.limits();
		void this.elsewhere();
		void this.others();
		this.touched();
	}

	/** `keep` leaves the pane to the next session in this Pi. */
	stop(keep: boolean): void {
		// Switching modes reuses this HUD. Keep its last snapshot, not late replies.
		this.reading++;
		for (const timer of this.timers.splice(0)) clearInterval(timer);
		clearInterval(this.tick);
		clearTimeout(this.git.timer);
		clearTimeout(this.resizing);
		clearTimeout(this.hosted.timer);
		clearTimeout(this.afar.timer);
		this.hosted = { turn: 0 };
		this.tick = this.git.timer = undefined;
		process.stdout.off("resize", this.resized);
		this.ctx?.ui.setWidget("oms-hud", undefined);
		this.ctx = undefined;
		if (!keep) {
			this.pane?.close();
			void mouseBack();
		} else if (this.pane) shelf[PANES] = this.pane;
		this.pane = undefined;
	}

	/** Also gives a pane above Pi the height of its content, or `height`, again after the user dragged it. */
	async set(ctx: ExtensionContext, mode: HudMode, height = this.height): Promise<string | undefined> {
		this.mode = mode;
		this.height = height;
		this.shut = false;
		if (mode !== "auto" && mode !== "sidebar") this.drop();
		this.start(ctx);
		this.pointer();
		await this.placed;
		if (this.pane) this.pane.fixed = this.fixed;
		await this.pane?.unpin();
		if (mode !== "sidebar") return undefined;
		if (!inTmux()) return "A pane needs tmux: start Pi with oms. Until then the lines above the input stay.";
		return this.pane ? undefined : "This window is too small for a pane; it opens when there is room.";
	}

	/**
	 * Mouse mode as `[hud] mouse` says while the HUD is shown, once the core has said it;
	 * otherwise, and with `mouse = false`, the session's own setting from before.
	 */
	pointer(): void {
		void (this.mouse && this.mode !== "off" ? mouseOn() : mouseBack());
	}

	private get fixed(): number | undefined {
		return this.height === "auto" ? undefined : this.height;
	}

	/** Opens, moves or closes the pane for the size and shape of the room it has. */
	private async fit(resized = false): Promise<void> {
		if (!this.ctx) return;
		this.pane ??= shelf[PANES];
		delete shelf[PANES];
		// Closed while no session looked after it.
		if (this.pane?.gone) {
			this.pane = undefined;
			this.shut = true;
		}
		// One of a much older version, kept over /reload.
		if (this.pane && !this.pane.moveTo) this.drop();
		if (this.pane) {
			this.pane = Pane.adopt(this.pane);
			this.pane.draw = this.side;
			this.pane.need = this.need;
			this.pane.fixed = this.fixed;
			this.pane.ended = this.closed;
			// One from an older version gets this version's look.
			this.pane.look = this.colours();
			void this.pane.mark();
		}
		this.paint();
		const turn = ++this.turn;
		const asked = this.mode === "sidebar";
		if (this.shut || !(asked ? inTmux() : this.mode === "auto" && inTmux() === "ours")) {
			this.drop();
			return this.paint();
		}
		// While it opens it has no name yet; `fit` follows.
		if (this.pane && !this.pane.id) return;
		const found = await area(this.pane?.id).catch(() => undefined);
		if (!found || turn !== this.turn || !this.ctx || this.shut) return;
		const to = place(found.width, found.height, asked, this.need(found.width), this.fixed);
		const now = `${found.width} ${found.height}`;
		const { pane } = this;
		pane?.claim(found);
		if (!to) this.drop();
		else if (!pane) {
			const opening = new Pane(this.side, this.closed);
			opening.need = this.need;
			opening.fixed = this.fixed;
			opening.look = this.colours();
			opening.area = now;
			opening.window = found.height;
			this.pane = opening;
			opening.open(to).then(this.resized, () => opening.close(false));
			// Startup already requests a snapshot after placement. A compact-to-pane
			// resize needs one too: the compact widget never probes local models.
			if (resized) void this.limits();
		} else if (pane.area !== now && found.at) {
			// In the same area another size or side is the user's choice. A height the user
			// dragged it to stays in another window, as far as Pi keeps its lines.
			pane.area = now;
			pane.window = found.height;
			const kept = to.at === "above" && found.at === "above" && pane.pinned ? { at: to.at, size: above(0, found.height, pane.pinned) } : to;
			await pane.moveTo(found.at, kept).catch(() => {});
		}
		this.paint();
	}

	/** The pane's border in the colour Pi gives borders, its background in that of a pending tool. */
	private colours(): Look {
		const theme = this.theme;
		return { border: tmuxColour(theme?.getFgAnsi?.("borderAccent")), tint: tmuxColour(theme?.getBgAnsi?.("toolPendingBg")) };
	}

	private drop(): void {
		this.pane?.close();
		this.pane = undefined;
	}

	private readonly closed = (byUser: boolean): void => {
		this.pane = undefined;
		this.shut = true;
		if (!byUser) this.ctx?.ui.notify("The pane did not open; the lines above the input take its place.", "warning");
		this.paint();
	};

	private readonly side = (width: number, height: number): string[] =>
		this.theme ? band(this.now(), this.theme, width, height, Date.now() / 1000) : [];

	private readonly need = (width: number): number => (this.theme ? needed(this.now(), this.theme, width, Date.now() / 1000) : 8);

	private lines(width: number): string[] {
		if (!this.theme) return [];
		const view = this.now();
		// The pane has it all, except what must not be missed.
		const shown = this.pane
			? { ...view, providers: [], runs: [], git: undefined, hosted: undefined, elsewhere: undefined, objective: undefined, goal: undefined, doing: undefined, paid: [], billing: undefined }
			: view;
		const minimal = this.mode === "minimal" || (this.mode !== "compact" && (width < 50 || (process.stdout.rows ?? 24) < 16));
		return compact(shown, this.theme, width, Date.now() / 1000, minimal);
	}

	private now(): View {
		const now = Date.now() / 1000;
		const fresh = (run: Run) =>
			// A failed agent stays until the user's next prompt. The model is told of a failed command at once, and tries many.
			isLive(run) || (run.finished_at ?? 0) > (run.status === "succeeded" || run.status === "cancelled" || run.action === "job" ? now - ENDED : this.asked);
		const runs = this.host.runs().filter(fresh);
		this.view.runs = [...runs.filter(isLive), ...runs.filter((r) => !isLive(r)).reverse()];
		const told = (work: Work) =>
			lives(work) || work.seen_at > (work.progress.state === "ended" && work.progress.code === 0 ? now - RECENT : this.asked);
		this.view.elsewhere = { work: this.afar.work.filter(told), machines: this.afar.machines };
		this.view.using = this.host.accounts();
		this.view.paid = this.host.approvals();
		this.view.goal = this.host.goal?.();
		return this.view;
	}

	/** Draws what is known already. */
	paint(): void {
		if (!this.ctx) return;
		this.redraw();
		this.pane?.paint();
		const busy = this.view.runs.some(isLive) || (this.pane && this.view.doing);
		if (busy) this.tick ??= setInterval(() => this.paint(), 1000).unref();
		else {
			clearInterval(this.tick);
			this.tick = undefined;
		}
	}

	private async main(): Promise<void> {
		const { ctx } = this;
		if (!ctx) return;
		const main = inspect(ctx);
		const ok = !main || allowed(main, await this.host.core.policy());
		// Pi's footer has the model; who pays for it is news only when that is not a known plan.
		const said = main && BILLING[main.billing];
		this.view.billing = said ? { text: `Pi's model: ${said}`, ok } : undefined;
		const blocked = `OMS does not send to ${main && describe(main)}`;
		this.view.attention = [...this.view.attention.filter((t) => !t.startsWith("OMS does")), ...(ok ? [] : [blocked])];
		this.paint();
	}

	async limits(): Promise<void> {
		if (!this.shown) return;
		const reading = ++this.reading;
		try {
			// Only the pane shows local models. Never ask a server on a paint tick.
			await this.placed;
			if (reading !== this.reading) return;
			const core = this.host.core;
			const data = await (this.pane ? panelSnapshot(core) : core.call("providers.list", {}));
			if (reading !== this.reading) return;
			this.view.providers = data.providers;
			this.view.problem = undefined;
		} catch (error) {
			if (reading !== this.reading) return;
			// Retain the account names, but never present a failed refresh as current.
			this.view.problem = `limits: ${(error as Error).message}`;
		}
		this.paint();
	}

	/** Pi keeps running what it loaded: an install shows only after /reload. */
	private renewed(): void {
		const said = this.host.replaced?.();
		this.view.attention = [...this.view.attention.filter((t) => !t.endsWith(RENEW)), ...(said ? [said + RENEW] : [])];
	}

	/** Whether a patch or a paused goal waits in another project: the core reads only files for it. */
	async others(): Promise<void> {
		const { ctx } = this;
		if (!this.shown || !ctx) return;
		const reply = await this.host.core.call("projects.overview", { cwd: ctx.cwd }).catch(() => undefined);
		if (!reply || this.ctx !== ctx) return;
		const waiting = reply.projects.filter((p) => p.needs_you && !p.current).length;
		const said = waiting === 1 ? "another project waits for you" : `${waiting} other projects wait for you`;
		this.view.attention = [...this.view.attention.filter((t) => !t.endsWith(OTHERS)), ...(waiting ? [said + OTHERS] : [])];
		this.paint();
	}

	/** Something may have changed a file or a ref. */
	touched(): void {
		if (!this.shown || this.git.timer) return;
		if (this.git.busy) {
			this.git.again = true;
			return;
		}
		const wait = Math.max(SETTLE_MS, this.git.next - Date.now());
		this.git.timer = setTimeout(() => {
			this.git.timer = undefined;
			void this.look();
		}, wait).unref();
	}

	private async look(): Promise<void> {
		const { ctx } = this;
		if (!ctx) return;
		this.git.busy = true;
		this.git.again = false;
		const began = Date.now();
		try {
			this.view.git = await this.host.core.call("workspace.status", { cwd: ctx.cwd });
		} catch {
			this.view.git = null;
		}
		this.git.busy = false;
		const { commit, branch, ahead } = this.view.git ?? {};
		const at = commit && JSON.stringify([commit, branch]);
		if (at !== this.hosted.at) {
			// The light of one commit says nothing about another.
			clearTimeout(this.hosted.timer);
			this.hosted = { turn: 0, ...(at ? { at } : {}) };
			this.view.hosted = undefined;
		}
		// New here, or a push from wherever.
		if (at && (!this.hosted.turn || ahead !== this.hosted.ahead)) void this.remote(true);
		this.hosted.ahead = ahead;
		// Where this is slow it takes a tenth of the time at most.
		this.git.next = Date.now() + 10 * (Date.now() - began);
		if (this.git.again) this.touched();
		this.paint();
	}

	/** Asks GitHub; it asks again by itself only while checks are due. */
	private async remote(refresh: boolean): Promise<void> {
		const { ctx, hosted } = this;
		// A question for news gives a better answer than the one kept, if a later one.
		if (!ctx || (hosted.asking && !refresh)) return;
		const turn = ++hosted.turn;
		hosted.asking = true;
		const reply = await this.host.core.call("github.status", { cwd: ctx.cwd, refresh }).catch(() => undefined);
		// It answers for a commit that is not here any more, or a newer question is under way.
		if (hosted.turn !== turn) return;
		hosted.asking = false;
		if (this.hosted !== hosted) return;
		if (reply) this.view.hosted = reply.reading?.value;
		clearTimeout(hosted.timer);
		const again = reply ? reply.again_secs : RETRY_SECS;
		if (again) hosted.timer = setTimeout(() => void this.remote(false), again * 1000).unref();
		if (reply) this.paint();
	}

	/** What runs on other computers. The core asks them seldom, and only while something lives there. */
	private async elsewhere(): Promise<void> {
		const { ctx } = this;
		if (!ctx) return;
		clearTimeout(this.afar.timer);
		// A failed look keeps the last one.
		const reply = await this.host.core.call("machines.status", { cwd: ctx.cwd }).catch(() => undefined);
		if (this.ctx !== ctx) return;
		clearTimeout(this.afar.timer);
		if (reply) {
			// What this directory saw live and has ended since is news.
			const before = this.afar.cwd === ctx.cwd ? this.afar.work.filter(lives) : [];
			for (const work of reply.work) if (!lives(work) && before.some((was) => was.id === work.id)) this.host.ended(work);
			this.afar = { cwd: ctx.cwd, work: reply.work, machines: reply.machines };
		}
		const again = reply ? reply.again_secs : RETRY_SECS;
		if (again) this.afar.timer = setTimeout(() => void this.elsewhere(), again * 1000).unref();
		if (reply) this.paint();
	}

	listen(pi: ExtensionAPI): void {
		const doing = (text?: string) => {
			this.view.doing = text ? { text, at: Date.now() / 1000 } : undefined;
			this.paint();
		};
		const tools = new Map<string, string>();
		const published = new Set<string>();
		const sent = new Set<string>();
		pi.on("before_agent_start", (event) => {
			if (event.messageType !== "custom") {
				if (!goesOn(event.prompt) || !this.view.objective) this.view.objective = event.prompt;
				this.asked = Date.now() / 1000;
			}
			doing("thinking");
		});
		pi.on("tool_execution_start", (event) => {
			const args = event.args as { command?: unknown; path?: unknown; task?: unknown } | undefined;
			const about = [args?.command, args?.path, args?.task].find((a) => typeof a === "string") ?? "";
			if (event.toolName === "bash" && PUBLISHES.test(about)) published.add(event.toolCallId);
			if (event.toolName === "bash" && AFAR.test(about)) sent.add(event.toolCallId);
			tools.set(event.toolCallId, `${event.toolName} ${about}`.slice(0, 300));
			doing(tools.get(event.toolCallId));
		});
		pi.on("tool_execution_end", (event) => {
			tools.delete(event.toolCallId);
			doing([...tools.values()].at(-1) ?? "thinking");
			if (!["read", "grep", "find", "ls"].includes(event.toolName)) this.touched();
			if (published.delete(event.toolCallId)) void this.remote(true);
			if (sent.delete(event.toolCallId)) void this.elsewhere();
		});
		pi.on("agent_settled", () => {
			this.view.settled = Date.now() / 1000;
			tools.clear();
			doing();
			void this.limits();
			this.touched();
			// The core answers from what it has, unless that is old.
			if (this.hosted.at) void this.remote(false);
		});
		pi.on("user_bash", () => {
			setTimeout(() => this.touched(), 2000).unref();
			return undefined;
		});
		const waiting = "a question waits for your answer";
		pi.on("ui_prompt_start", (event) => {
			if (event.kind !== "custom" && !this.view.attention.includes(waiting)) this.view.attention.push(waiting);
			this.paint();
		});
		pi.on("ui_prompt_end", () => {
			this.view.attention = this.view.attention.filter((text) => text !== waiting);
			this.paint();
		});
		const expired = "Pi's login for ";
		const login = (provider?: string) => {
			this.view.attention = this.view.attention.filter((text) => !text.startsWith(expired));
			if (provider) this.view.attention.push(`${expired}${provider} has expired: /login ${provider}, or /model for another`);
		};
		pi.on("message_end", ({ message }) => {
			if (message.role !== "assistant") return;
			login(/^OAuth refresh failed for ([\w-]+)/.exec(message.errorMessage ?? "")?.[1]);
			this.paint();
		});
		pi.on("model_select", () => {
			login();
			void this.main();
		});
	}
}
