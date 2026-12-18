// Tells the user, also away from Pi, that long work ended or waits for them.
// A notice only informs: nothing in it approves, answers or starts anything.
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { delimiter, join } from "node:path";
import * as format from "./format.ts";
import { inTmux, tmux } from "./pane.ts";
import type { Run } from "./protocol.ts";

/** As `[notify]` in the config says. */
export interface NotifySettings {
	desktop: boolean;
	via: "auto" | "terminal" | "notify-send";
}

/** One thing the user may want to know; `key` tells it once, also after /new or /reload. */
export interface Event {
	key: string;
	title: string;
	text: string;
	/** The run it is about: one the Hub shows is not told again. */
	run?: string;
	/** Also told in Pi, for what Pi does not show by itself. */
	inPi?: "info" | "warning";
}

export interface NotifyHost {
	settings(): Promise<NotifySettings>;
	pi(text: string, level: "info" | "warning"): void;
	/** Whether the Hub shows this run now. */
	watching(id: string): boolean;
	/** True only when it is known that the user looks at Pi. */
	focused(): Promise<boolean>;
	/** The terminal Pi draws on; absent outside its interactive mode. */
	write: ((text: string) => void) | undefined;
	/** Starts a program and forgets it. */
	run(program: string, args: string[]): void;
}

/** Work this short is waited for in Pi; its end needs no notice away from it. */
export const LONG_SECONDS = 30;
/** Notices this close together are one: a batch ends once. */
export const TOGETHER_MS = 1500;
const KEEP = 500;

export class Notifier {
	private readonly host: NotifyHost;
	private readonly told: Set<string>;
	private queued: Event[] = [];
	private timer: NodeJS.Timeout | undefined;
	private passing = false;

	constructor(host: NotifyHost, told: Set<string>) {
		this.host = host;
		this.told = told;
	}

	notify(event: Event): void {
		if (this.told.has(event.key)) return;
		this.told.add(event.key);
		// The oldest go first; a key is needed only while its event can come again.
		for (const old of this.told) {
			if (this.told.size <= KEEP) break;
			this.told.delete(old);
		}
		if (event.run && this.host.watching(event.run)) return;
		if (event.inPi) this.host.pi(event.text, event.inPi);
		this.queued.push(event);
		this.timer ??= setTimeout(() => void this.send(), TOGETHER_MS);
		this.timer.unref();
	}

	/** What a run's end means for the user, if anything. */
	ended(run: Run): void {
		if (run.status === "cancelled") return;
		const who = format.who(run);
		if (run.error?.kind === "auth_required") {
			const text = `${who} needs a login: ${format.clean(run.error.message)}`;
			return this.notify({ key: `${run.id}:login`, title: "OMS: a login is needed", text, run: run.id, inPi: "warning" });
		}
		if (run.status === "succeeded" && run.patch && !run.verdict) {
			const files = run.changed_files.length;
			const text = `${who} changed ${files} file${files === 1 ? "" : "s"}; its patch waits for your decision in /oms agents.`;
			return this.notify({ key: `${run.id}:patch`, title: "OMS: a patch waits for you", text, run: run.id, inPi: "info" });
		}
		if (format.seconds(run) < LONG_SECONDS) return;
		const what = run.action === "job" ? "Command" : `${run.action} by`;
		const said = run.error ? `${run.error.kind}: ${run.error.message}` : run.summary;
		const first = format.clean(said).split("\n", 1)[0] ?? "";
		this.notify({ key: `${run.id}:end`, title: `OMS: ${what} ${who} ${run.status.replace("_", " ")}`, text: first, run: run.id });
	}

	/** Sends what waits now, while the session that sends it is still there. */
	flush(): Promise<void> {
		clearTimeout(this.timer);
		return this.send();
	}

	private async send(): Promise<void> {
		this.timer = undefined;
		const all = this.queued.splice(0);
		if (!all.length) return;
		const settings = await this.host.settings();
		if (!settings.desktop || (await this.host.focused())) return;
		const [one] = all;
		const title = all.length === 1 && one ? one.title : `OMS: ${all.length} updates`;
		const text = all.length === 1 && one ? one.text : all.map((e) => e.title.replace(/^OMS: /, "")).join("; ");
		const via = settings.via === "auto" ? (local() && which("notify-send") ? "notify-send" : "terminal") : settings.via;
		if (via === "notify-send") return this.host.run("notify-send", ["--app-name=OMS", "--", plain(title, 80), plain(text, 300)]);
		if (!this.host.write) return;
		// Inside tmux an escape reaches the terminal only wrapped, and where the pane lets it through.
		const where = inTmux();
		if (where === "ours" && !this.passing) {
			this.passing = true;
			await tmux("set-option", "-p", "-t", process.env.TMUX_PANE ?? "", "allow-passthrough", "on").catch(() => {});
		}
		this.host.write(osc(title, text, where !== undefined));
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
export async function focused(): Promise<boolean> {
	const pane = process.env.TMUX_PANE;
	if (!process.env.TMUX || !pane) return false;
	try {
		const [events, here] = await Promise.all([
			tmux("show-options", "-gv", "focus-events"),
			tmux("display", "-p", "-t", pane, "#{session_id} #{pane_active}#{window_active}"),
		]);
		const [session = "", shown] = here.split(" ");
		if (events !== "on" || shown !== "11") return false;
		const clients = await tmux("list-clients", "-t", session, "-F", "#{client_flags}");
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
