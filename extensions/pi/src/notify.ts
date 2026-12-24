// Tells the user, also away from Pi, that long work ended or waits for them.
// A notice only informs: nothing in it approves, answers or starts anything.
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { delimiter, join } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import * as format from "./format.ts";
import { inTmux, tmux } from "./pane.ts";
import { type Run, undecided } from "./protocol.ts";

export interface Deferred {
	session: string;
	leaf: string | null;
	message: Parameters<ExtensionAPI["sendMessage"]>[0];
}

/** Pi's nextTurn queue follows tree navigation. Hand a result to it only when
 * the prompt starts on the owning branch, before Pi consumes that queue. */
export function nextPrompt(pi: ExtensionAPI, pending: Deferred[]) {
	pi.on("session_shutdown", ({ reason }) => {
		if (reason !== "reload") pending.length = 0;
	});
	pi.on("before_agent_start", (event, ctx) => {
		if (!pending.length || event.messageType !== "user") return;
		const session = ctx.sessionManager.getSessionId();
		const path = new Set(ctx.sessionManager.getBranch().map((e) => e.id));
		for (const { session: owner, leaf, message } of pending.splice(0)) {
			if (owner === session && (!leaf || path.has(leaf))) pi.sendMessage(message, { deliverAs: "nextTurn" });
			else ctx.ui.notify("A deferred result belongs to another branch. It remains available in OMS.", "info");
		}
	});
	return (ctx: ExtensionContext | undefined, message: Deferred["message"]) => {
		if (!ctx) return;
		pending.push({ session: ctx.sessionManager.getSessionId(), leaf: ctx.sessionManager.getLeafId?.() ?? null, message });
		if (pending.length > 50) {
			pending.shift();
			ctx.ui.notify("The oldest deferred result is now available only in OMS.", "warning");
		}
	};
}

/** As `[notify]` in the config says. */
export interface NotifySettings {
	desktop: boolean;
	via: "auto" | "terminal" | "notify-send";
}

/**
 * One thing the user may want to know; `key` tells it once within one Pi process, also
 * after /new or /reload. `title` and `text` leave Pi, to a lock screen or a notice history:
 * they say only what happened, never a task, command, summary or error.
 */
export interface Event {
	key: string;
	title: string;
	text: string;
	/** The run it is about: one the Hub shows is not told again. */
	run?: string;
	/** The whole of it, told in Pi too, for what Pi does not show by itself. */
	pi?: { text: string; level: "info" | "warning" };
}

export interface NotifyHost {
	settings(): Promise<NotifySettings>;
	pi(text: string, level: "info" | "warning"): void;
	/** Whether the Hub shows this run now. */
	watching(id: string): boolean;
	/** Whether the session ends: nobody can answer a question of it any more. */
	departing(): boolean;
	/** True only when it is known that the user looks at Pi. */
	focused(): Promise<boolean>;
	/** The terminal Pi draws on; absent outside its interactive mode. */
	write: ((text: string) => void) | undefined;
	/** Starts a program and forgets it. */
	run(program: string, args: string[]): void;
}

/** A notice on its way out; only a question has `open`, true while it waits. */
interface Due extends Event {
	open?: boolean;
}

/** Work this short is waited for in Pi; its end needs no notice away from it. */
export const LONG_SECONDS = 30;
/** Notices this close together are one: a batch ends once. */
export const TOGETHER_MS = 1500;
/** How long tmux lets a notice of Pi's pane through: it reads Pi's output well within this. */
export const PASSING_MS = 200;
const KEEP = 500;

export class Notifier {
	private readonly host: NotifyHost;
	private readonly told: Set<string>;
	private queued: Due[] = [];
	private timer: NodeJS.Timeout | undefined;
	/** One notice at a time: tmux lets each through on its own. */
	private sending: Promise<void> = Promise.resolve();
	private closed = false;

	constructor(host: NotifyHost, told: Set<string>) {
		this.host = host;
		this.told = told;
	}

	notify(event: Event): void {
		if (this.closed || this.told.has(event.key)) return;
		this.told.add(event.key);
		// The oldest go first; a key is needed only while its event can come again.
		for (const old of this.told) {
			if (this.told.size <= KEEP) break;
			this.told.delete(old);
		}
		if (event.run && this.host.watching(event.run)) return;
		if (event.pi) this.host.pi(event.pi.text, event.pi.level);
		this.queued.push(event);
		this.timer ??= setTimeout(() => void this.flush(), TOGETHER_MS);
		this.timer.unref();
	}

	/** Call the returned function when the approval dialog closes. */
	asks(event: Event): () => void {
		const question: Due = { ...event, open: true };
		this.notify(question);
		return () => {
			question.open = false;
			this.queued = this.queued.filter((e) => e !== question);
			if (this.queued.length) return;
			// The next question gets the whole time, not what this one left of it.
			clearTimeout(this.timer);
			this.timer = undefined;
		};
	}

	/** What a run's end means for the user, if anything. */
	ended(run: Run): void {
		if (run.status === "cancelled") return;
		const who = format.who(run);
		// Away from Pi a run is its kind and its agent, never what it was asked or said.
		const agent = run.action === "job" ? "background command" : run.action === "remote" ? `remote job on ${run.remote?.machine ?? "another computer"}` : [run.provider ?? "unassigned", run.model].filter(Boolean).join(" ");
		if (run.error?.kind === "auth_required") {
			const text = `${who} needs a login: ${format.clean(run.error.message)}`;
			const pi = { text, level: "warning" as const };
			return this.notify({ key: `${run.id}:login`, title: "OMS: a login is needed", text: `${agent} needs a login; see Pi (run ${run.id}).`, run: run.id, pi });
		}
		if (run.status === "succeeded" && undecided(run)) {
			const files = `${run.changed_files.length} file${run.changed_files.length === 1 ? "" : "s"}`;
			const pi = { text: `${who} changed ${files}; its patch waits for your decision in /oms agents.`, level: "info" as const };
			const text = `${agent} changed ${files} (run ${run.id}); decide in /oms agents.`;
			return this.notify({ key: `${run.id}:patch`, title: "OMS: a patch waits for you", text, run: run.id, pi });
		}
		const secs = format.seconds(run);
		if (secs < LONG_SECONDS) return;
		const what = run.action === "job" || run.action === "remote" ? agent : `${run.action} by ${agent}`;
		const took = secs < 120 ? `${secs}s` : format.rough(secs);
		// Gone there without an exit code.
		const how = run.action === "remote" && run.status === "orphaned" ? "ended, result unknown" : run.status.replace("_", " ");
		this.notify({ key: `${run.id}:end`, title: `OMS: ${what} ${how}`, text: `after ${took} (run ${run.id})`, run: run.id });
	}

	/** Sends what waits now, while the session that sends it is still there. */
	flush(): Promise<void> {
		clearTimeout(this.timer);
		this.timer = undefined;
		const all = this.queued.splice(0);
		this.sending = this.sending.then(() => this.send(all)).catch(() => {});
		return this.sending;
	}

	/** The session ends: nothing more is told, and nothing waits to be. */
	close(): void {
		this.closed = true;
		clearTimeout(this.timer);
		this.timer = undefined;
		this.queued = [];
	}

	private async send(batch: Due[]): Promise<void> {
		// An approval or the session can end during any await, including tmux setup.
		const current = (e: Due) => e.open === undefined || (e.open && !this.host.departing());
		const notice = () => {
			const all = this.closed ? [] : batch.filter(current);
			if (all.length < 2) return all[0];
			return { title: `OMS: ${all.length} updates`, text: all.map((e) => e.title.replace(/^OMS: /, "")).join("; ") };
		};
		if (this.closed || !batch.some(current)) return;
		const settings = await this.host.settings();
		if (!settings.desktop || this.closed || !batch.some(current) || (await this.host.focused())) return;
		const said = notice();
		if (!said) return;
		const via = settings.via === "auto" ? (local() && which("notify-send") ? "notify-send" : "terminal") : settings.via;
		// The body of a notice may be markup to the notice daemon.
		const markup = (text: string) => text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
		if (via === "notify-send") return this.host.run("notify-send", ["--app-name=OMS", "--", plain(said.title, 80), markup(plain(said.text, 300))]);
		const write = this.host.write;
		if (!write) return;
		const where = inTmux();
		if (where !== "ours") return write(osc(said.title, said.text, where !== undefined));
		await passing(process.env.TMUX_PANE ?? "", () => {
			const now = notice();
			if (now) write(osc(now.title, now.text, true));
		});
	}
}

/**
 * Inside tmux an escape reaches the terminal only wrapped, and where the pane lets it
 * through. On OMS's own server a pane that does not is let through for this notice only:
 * while it is, whatever runs in the pane could reach the terminal too, so it is turned back
 * off after `PASSING_MS`. One the user let through stays as it was. Nothing is written
 * when tmux does not answer.
 */
export async function passing(pane: string, write: () => void, ask = tmux, ms = PASSING_MS): Promise<void> {
	const now = await ask("display", "-p", "-t", pane, "#{allow-passthrough}").catch(() => undefined);
	if (now === undefined) return;
	if (now !== "off") return write();
	try {
		await ask("set-option", "-p", "-t", pane, "allow-passthrough", "on");
	} catch {
		return;
	}
	try {
		write();
		await new Promise((resolve) => setTimeout(resolve, ms));
	} finally {
		await ask("set-option", "-pu", "-t", pane, "allow-passthrough").catch(() => {});
	}
}

/** Untrusted text as one short line with nothing a terminal would act on. */
function plain(text: string, most: number): string {
	return format.flat(text).replace(/[\u0000-\u001f\u007f-\u009f]/g, " ").slice(0, most);
}

/**
 * The notice as a terminal escape: OSC 777 where the terminal is known to take it,
 * OSC 9 otherwise; wrapped for tmux.
 */
export function osc(title: string, text: string, tmuxed: boolean, env = process.env): string {
	const term = env.TERM ?? "";
	// `;` ends a field of the escape.
	const field = (text: string, most: number) => plain(text, most).replaceAll(";", ",");
	const seq =
		/^(foot|rxvt)/.test(term) || env.VTE_VERSION
			? `\x1b]777;notify;${field(title, 80)};${field(text, 300)}\x07`
			: `\x1b]9;${field(title, 80)}: ${field(text, 300)}\x07`;
	return tmuxed ? `\x1bPtmux;${seq.replaceAll("\x1b", "\x1b\x1b")}\x1b\\` : seq;
}

/** A display of this computer's own, not one reached over SSH. */
function local(env = process.env): boolean {
	return !!(env.DISPLAY || env.WAYLAND_DISPLAY) && !env.SSH_CONNECTION && !env.SSH_TTY;
}

function which(program: string): boolean {
	return (process.env.PATH ?? "").split(delimiter).some((dir) => dir && existsSync(join(dir, program)));
}

/**
 * Whether the user looks at Pi, as far as tmux knows: Pi's pane is the one shown, and a
 * client on its session has the terminal's focus. Only with `focus-events` on does tmux
 * learn that; otherwise nobody knows, and a notice goes out.
 */
export async function focused(ask = tmux): Promise<boolean> {
	const pane = process.env.TMUX_PANE;
	if (!process.env.TMUX || !pane) return false;
	try {
		const [events, here] = await Promise.all([
			ask("show-options", "-gv", "focus-events"),
			ask("display", "-p", "-t", pane, "#{session_id} #{pane_active}#{window_active}"),
		]);
		const [session = "", shown] = here.split(" ");
		if (events !== "on" || shown !== "11") return false;
		const clients = await ask("list-clients", "-t", session, "-F", "#{client_flags}");
		return clients.split("\n").some((flags) => flags.split(",").includes("focused"));
	} catch {
		return false;
	}
}

/** Starts a program, never waits for it, and ignores how it ends. */
export function detached(program: string, args: string[]): void {
	try {
		execFile(program, args, { timeout: 5000 }, () => {}).unref();
	} catch {}
}
