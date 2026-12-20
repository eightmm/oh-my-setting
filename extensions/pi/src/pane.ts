// A pane beside or above Pi in tmux. Pi has no layout slot for a sidebar and an overlay
// would cover the conversation. `oms-v2 pane` shows the frames sent to it over a
// private socket, so the pane reads nothing, polls nothing and ends with Pi.
import { execFile } from "node:child_process";
import { chmodSync, mkdirSync, realpathSync, rmSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";
import { findCore } from "./core.ts";

/** Where the pane goes, and its width there or its height. */
export interface Place {
	at: "beside" | "above";
	size: number;
}

/**
 * The height above Pi in a window `window` rows high: as many rows as its content needs,
 * from 4 to 16 and no more than 40% of the window, or the `fixed` height the user set.
 * Either way Pi keeps 40 lines.
 */
export function above(rows: number, window: number, fixed?: number): number {
	const room = window - 41;
	return fixed ? Math.max(2, Math.min(fixed, room)) : Math.max(4, Math.min(rows, 16, Math.floor(window * 0.4), room));
}
/** A pane above shrinks only after its content has needed fewer rows this long, so it does not flap. */
export const SHRINK_MS = 10_000;
/** A height the pane does not have where OMS put it, still so after this pause, is the user's. */
const SETTLE_MS = 1000;

/**
 * When a pane above of `has` rows should take `want`: at once to grow, to shrink once
 * it has needed fewer since `smaller`. Nothing is due at the height it has.
 */
export function due(has: number, want: number, smaller: number | undefined, now: number, shrink = SHRINK_MS): { at?: number; smaller?: number } {
	if (want > has) return { at: now };
	if (want === has) return {};
	const since = smaller ?? now;
	return { at: since + shrink, smaller: since };
}
const part = (total: number, least: number, most: number) => Math.min(most, Math.max(least, Math.floor(total)));

/**
 * The place in an area of this size. A wide window has
 * columns to spare, a tall one lines. Pi keeps at least 100 columns or 40 lines;
 * `asked` is for a user who wants the pane rather than that. Above, not below: the
 * input stays at the end of the window, and the pane is as high as its `rows`.
 */
export function place(width: number, height: number, asked = false, rows = 8, fixed?: number): Place | undefined {
	const beside: Place = { at: "beside", size: part(width / 5, 38, 60) };
	const roomy = width >= (asked ? 100 : 140) && height >= 20;
	// A cell is about twice as high as it is wide.
	if (roomy && width >= 1.4 * height) return beside;
	if (width >= 80 && height >= 50) return { at: "above", size: above(rows, height, fixed) };
	return roomy ? beside : undefined;
}

/**
 * tmux runs here: in a session that `oms-v2` made, or in one of the user's own. Ours is the
 * socket `tmux -L oms-v2` reaches, as `is_ours` in `session.rs` says; a user's own server at
 * another path named `oms-v2` is theirs.
 */
export function inTmux(): "ours" | "theirs" | undefined {
	if (!process.env.TMUX || !process.env.TMUX_PANE) return undefined;
	const real = (path: string) => {
		try {
			return realpathSync(path);
		} catch {
			return undefined;
		}
	};
	const dir = join(process.env.TMUX_TMPDIR || "/tmp", `tmux-${process.getuid?.() ?? 0}`);
	const ours = real(join(dir, "oms-v2"));
	return ours !== undefined && real(process.env.TMUX.split(",")[0] ?? "") === ours ? "ours" : "theirs";
}

export const tmux = (...args: string[]): Promise<string> =>
	new Promise((resolve, reject) => {
		execFile("tmux", args, { timeout: 5000 }, (error, out) => (error ? reject(error) : resolve(out.trim())));
	});

/** The session's own mouse setting before OMS turned it on, `default` for none; kept in the session over /reload. */
const MOUSE_WAS = "@oms-mouse-was";

/**
 * Turns on mouse mode for Pi's session, on OMS's own tmux server only: then the pane's
 * border can be dragged, and Pi gets the clicks and the wheel it asks for.
 */
export async function mouseOn(): Promise<void> {
	if (inTmux() !== "ours") return;
	const pi = process.env.TMUX_PANE ?? "";
	const get = (name: string) => tmux("show-options", "-qv", "-t", pi, name).catch(() => "");
	if (!(await get(MOUSE_WAS))) await tmux("set-option", "-t", pi, MOUSE_WAS, (await get("mouse")) || "default").catch(() => "");
	await tmux("set-option", "-t", pi, "mouse", "on").catch(() => "");
}

/** Gives the session back the mouse setting it had before `mouseOn`, if that ran. */
export async function mouseBack(): Promise<void> {
	if (inTmux() !== "ours") return;
	const pi = process.env.TMUX_PANE ?? "";
	const was = await tmux("show-options", "-qv", "-t", pi, MOUSE_WAS).catch(() => "");
	if (!was) return;
	await tmux("set-option", ...(was === "default" ? ["-u", "-t", pi, "mouse"] : ["-t", pi, "mouse", was])).catch(() => "");
	await tmux("set-option", "-u", "-t", pi, MOUSE_WAS).catch(() => "");
}

/**
 * Selecting a pane marked as OMS's gives the keyboard back to the pane selected before, Pi's.
 * One hook of the session serves every such pane: tmux 3.4 keeps a hook set on a pane in its
 * session, so a hook per pane would replace another window's. `select-pane -l` needs no id.
 */
const BACK = 'if -F "#{@oms-hud}" "select-pane -l"';

const SPLIT = { beside: ["-h"], above: ["-v", "-b"] };
/**
 * The area Pi and the pane `id` share, or Pi's own without one, and where that
 * pane is. Nothing while a pane is zoomed or the user keeps ours elsewhere.
 */
export async function area(id?: string): Promise<{ width: number; height: number; at?: Place["at"]; size?: number } | undefined> {
	const main = process.env.TMUX_PANE ?? "";
	const list = await tmux("list-panes", "-t", main, "-F", "#{pane_id} #{window_zoomed_flag} #{pane_left} #{pane_top} #{pane_width} #{pane_height}");
	const rows = list.split("\n").map((line) => line.split(" "));
	const find = (id: string) => {
		const [, zoomed, left = 0, top = 0, width = 0, height = 0] = rows.find(([name]) => name === id)?.map(Number) ?? [];
		return zoomed === 0 ? { left, top, width, height } : undefined;
	};
	const pi = find(main);
	if (!pi || !id) return pi;
	const ours = find(id);
	if (ours?.top === pi.top && ours.left === pi.left + pi.width + 1) {
		return { at: "beside", width: pi.width + 1 + ours.width, height: Math.max(pi.height, ours.height), size: ours.width };
	}
	if (ours?.left === pi.left && pi.top === ours.top + ours.height + 1) {
		return { at: "above", width: Math.max(pi.width, ours.width), height: pi.height + 1 + ours.height, size: ours.height };
	}
	return undefined;
}

/** How the pane stands apart from Pi: tmux colours for its border line and its background. */
export interface Look {
	border?: string;
	tint?: string;
}

/** A colour of Pi's theme as tmux names it, from its escape sequence; nothing for one tmux has no name for. */
export function tmuxColour(ansi: string | undefined): string | undefined {
	const rgb = /^\x1b\[[34]8;2;(\d+);(\d+);(\d+)m/.exec(ansi ?? "");
	if (rgb) return `#${rgb.slice(1).map((n) => Number(n).toString(16).padStart(2, "0")).join("")}`;
	const indexed = /^\x1b\[[34]8;5;(\d+)m/.exec(ansi ?? "")?.[1];
	if (indexed) return `colour${indexed}`;
	const basic = /^\x1b\[(3|4|9|10)([0-7])m/.exec(ansi ?? "");
	return basic ? `colour${Number(basic[2]) + (basic[1] === "9" || basic[1] === "10" ? 8 : 0)}` : undefined;
}

/**
 * The pane asks for the mouse and does nothing with it: the wheel over it would otherwise
 * put tmux in copy mode there, which stops the pane until the user leaves it.
 */
const MOUSE = "\x1b[?1000h\x1b[?1006h";

const quoted = (word: string) => `'${word.replaceAll("'", "'\\''")}'`;

export class Pane {
	/** Draws the pane for this size. */
	draw: (width: number, height: number) => string[];
	/** The rows its content needs at this width; above Pi the pane follows it. */
	need: ((width: number) => number) | undefined;
	/** The area it was last placed in. */
	area = "";
	/** The height of that area, a window's above Pi. */
	window = 0;
	/** The height the user set, if any; otherwise above Pi it follows its content. */
	fixed: number | undefined;
	/** The height the user dragged it to above Pi, which it keeps when the window changes. */
	pinned: number | undefined;
	/** How long its content needs fewer rows before it shrinks. */
	shrink = SHRINK_MS;
	id = "";
	/** Told once, whether the user closed the pane or it never came up. */
	ended: (byUser: boolean) => void;
	/** Closed, by whomever; it does not open again. */
	gone = false;
	private server: Server | undefined;
	private socket: Socket | undefined;
	private size: [number, number] = [0, 0];
	private last = "";
	/** Where it was put last; a height the pane does not have there is the user's. */
	private placed: Place | undefined;
	private following: NodeJS.Timeout | undefined;
	/** When the timer of `following` fires. */
	private due = 0;
	/** tmux has not answered a change yet. */
	private busy = false;
	/** Since when its content needs fewer rows than it has. */
	private smaller: number | undefined;
	private checking: NodeJS.Timeout | undefined;
	/** The height last looked at for the user's. */
	private checked = 0;
	/** When OMS last changed its size or place. */
	private moved = 0;
	/** Its colours, from Pi's theme. */
	look: Look = {};

	constructor(draw: Pane["draw"], ended: Pane["ended"]) {
		this.draw = draw;
		this.ended = ended;
	}

	/** A pane kept over /reload, which may come from an older version: from now on it runs this version's code. */
	static adopt(kept: Pane): Pane {
		if (!(kept instanceof Pane)) Object.setPrototypeOf(kept, Pane.prototype);
		kept.window ??= 0;
		kept.due ??= 0;
		kept.checked ??= 0;
		kept.busy ??= false;
		kept.moved ??= 0;
		kept.shrink ??= SHRINK_MS;
		return kept;
	}

	/**
	 * Where it is, for a pane whose place an older version did not keep: a size that
	 * some version of OMS gives it there was not the user's, so it follows its content.
	 */
	claim({ at, width, size }: NonNullable<Awaited<ReturnType<typeof area>>>): void {
		if (this.placed || !at || size === undefined) return;
		// Above, earlier versions gave 9 to 12 rows.
		const ours = at === "beside" ? size === part(width / 5, 38, 60) : size >= 4 && size <= 12;
		if (ours) this.placed = { at, size };
	}

	async open({ at, size }: Place): Promise<void> {
		const dir = join(process.env.XDG_RUNTIME_DIR ?? join(homedir(), ".local/state"), "oms-v2");
		mkdirSync(dir, { recursive: true, mode: 0o700 });
		// It can be older than this, and whoever may connect sees the frames.
		chmodSync(dir, 0o700);
		const path = join(dir, `pane-${process.pid}.sock`);
		rmSync(path, { force: true });
		const server = createServer((socket) => this.attach(socket));
		this.server = server;
		server.unref();
		// Closed before it listens, it only says `close`.
		await new Promise<void>((resolve, reject) => server.once("error", reject).once("close", resolve).listen(path, resolve));
		if (this.gone) return;
		const split = ["split-window", "-d", ...SPLIT[at], "-l", String(size), "-t", process.env.TMUX_PANE ?? ""];
		// Before tmux answers: the program in the pane may tell its size sooner.
		this.placed = { at, size };
		this.id = await tmux(...split, "-P", "-F", "#{pane_id}", `exec ${quoted(findCore())} pane ${quoted(path)}`);
		await this.given(at);
		// Keys typed there by mistake go nowhere.
		await tmux("select-pane", "-d", "-t", this.id);
		await this.mark();
		setTimeout(() => {
			if (!this.socket) this.close(false);
		}, 5000).unref();
	}

	/**
	 * Sets the pane apart from Pi, on OMS's own tmux server only: a heavy line in the
	 * theme's border colour between the panes of its window and a tinted background. tmux
	 * before 3.2 keeps a thin line, before 3.1 the background: there only `select-pane`
	 * sets it, which takes the keyboard from Pi. A title on the border would cost Pi a row.
	 * A click into the pane, or keys that select it, give the keyboard back to Pi, which the
	 * pane would otherwise keep without doing anything with it. tmux 3.4 sets a hook of a
	 * pane on its session, so the hook of Pi's session looks at which pane was selected.
	 */
	async mark(): Promise<void> {
		if (inTmux() !== "ours" || !this.id) return;
		const { border, tint } = this.look;
		const set = (...args: string[]) => tmux(...args).catch(() => "");
		const option = (scope: string, name: string, value: string) => set("set-option", scope, "-t", this.id, name, value);
		const pi = process.env.TMUX_PANE ?? "";
		// Also for a pane kept over /reload from a version that did not ask.
		this.socket?.write(MOUSE);
		await Promise.all([
			option("-p", "@oms-hud", "1"),
			pi && set("set-hook", "-t", pi, "after-select-pane", BACK),
			option("-w", "pane-border-lines", "heavy"),
			border && option("-w", "pane-border-style", `fg=${border}`),
			border && option("-w", "pane-active-border-style", `fg=${border}`),
			tint && option("-p", "window-style", `bg=${tint}`),
			tint && option("-p", "window-active-style", `bg=${tint}`),
		]);
	}

	private attach(socket: Socket): void {
		this.socket?.destroy();
		this.socket = socket;
		this.last = "";
		socket.unref();
		socket.on("error", () => {}); // `close` follows.
		socket.on("close", () => {
			if (this.socket === socket) this.close(true);
		});
		socket.write(MOUSE);
		let text = "";
		socket.setEncoding("utf8").on("data", (piece: string) => {
			text = (text + piece).slice(-64);
			const found = /(\d+) (\d+)\n$/.exec(text);
			if (!found) return;
			this.size = [Number(found[1]), Number(found[2])];
			this.last = "";
			this.paint();
		});
	}

	/** Moves the running pane, or gives it another size where it is. */
	async moveTo(from: Place["at"], { at, size }: Place): Promise<void> {
		const was = this.placed;
		this.placed = { at, size };
		this.moved = Date.now();
		try {
			if (at === from) await tmux("resize-pane", "-t", this.id, at === "beside" ? "-x" : "-y", String(size));
			else await tmux("move-pane", "-d", ...SPLIT[at], "-l", String(size), "-s", this.id, "-t", process.env.TMUX_PANE ?? "");
		} catch (error) {
			this.placed = was;
			throw error;
		}
		if (at !== "above") this.pinned = undefined;
		await this.given(at);
	}

	/** tmux can give a size other than the one asked for; that one is OMS's, not the user's. */
	private async given(at: Place["at"]): Promise<void> {
		const size = Number(await tmux("display", "-p", "-t", this.id, at === "beside" ? "#{pane_width}" : "#{pane_height}").catch(() => ""));
		if (size && this.placed?.at === at) this.placed = { at, size };
	}

	/** Back to following its content, or to the `fixed` height, after the user gave it one. */
	async unpin(): Promise<void> {
		this.pinned = undefined;
		this.smaller = undefined;
		this.checked = 0;
		const { placed, need, size } = this;
		if (this.gone || !this.id || !need || placed?.at !== "above" || !this.window) return;
		await this.moveTo("above", { at: "above", size: above(need(size[0]), this.window, this.fixed) }).catch(() => {});
	}

	/** Above Pi the pane grows with its content at once and shrinks when it has needed less for a while, but not once the user gave it a height. */
	private follow(): void {
		const { placed, need, size } = this;
		if (!need || placed?.at !== "above") return;
		if (size[1] !== placed.size) return this.check();
		if (this.pinned || this.busy) return;
		const now = Date.now();
		// One kept over /reload from an older version learns its window there first.
		if (!this.window) return this.following ? undefined : this.wake(now);
		const { at, smaller } = due(placed.size, above(need(size[0]), this.window, this.fixed), this.smaller, now, this.shrink);
		this.smaller = smaller;
		if (at === undefined) {
			clearTimeout(this.following);
			this.following = undefined;
			return;
		}
		// One that is due sooner looks again then.
		if (this.following && this.due <= at) return;
		this.wake(at);
	}

	private wake(at: number): void {
		clearTimeout(this.following);
		this.due = at;
		this.following = setTimeout(() => void this.grow(), Math.max(0, at - Date.now())).unref();
	}

	private async grow(): Promise<void> {
		// Still above Pi, at the height it was given: the user moved or dragged neither.
		const found = await area(this.id).catch(() => undefined);
		const { placed, need, size } = this;
		this.following = undefined;
		if (this.gone || this.pinned || !need || found?.at !== "above" || placed?.at !== "above" || size[1] !== placed.size) return;
		this.window = found.height;
		const rows = above(need(size[0]), found.height, this.fixed);
		const { at, smaller } = due(placed.size, rows, this.smaller, Date.now(), this.shrink);
		this.smaller = smaller;
		if (at === undefined) return;
		if (at > Date.now()) return this.wake(at);
		this.smaller = undefined;
		this.busy = true;
		await this.moveTo("above", { at: "above", size: rows }).catch(() => {});
		this.busy = false;
		// Content that changed while tmux answered was passed over; its size may not come again.
		this.follow();
	}

	/**
	 * A height the pane above Pi does not have where OMS put it, still so a moment later
	 * in the same area, is the user's: after a new window size OMS has placed it again.
	 */
	private check(): void {
		const height = this.size[1];
		if (this.checking || height === this.checked) return;
		const asked = Date.now();
		this.checking = setTimeout(() => {
			void area(this.id)
				.catch(() => undefined)
				.then((found) => {
					this.checking = undefined;
					const { placed } = this;
					if (this.gone || found?.at !== "above" || placed?.at !== "above" || found.size === placed.size) return;
					// The height it told was one on the way to where OMS was putting it: look again.
					if (this.busy || this.moved >= asked || found.size !== height) return this.check();
					if (`${found.width} ${found.height}` !== this.area) return;
					this.checked = height;
					this.pinned = found.size;
				});
		}, SETTLE_MS).unref();
	}

	paint(): void {
		const [width, height] = this.size;
		if (!this.socket || !height) return;
		this.follow();
		const lines = this.draw(width, height).map((line) => `${line}\x1b[0m\x1b[K`);
		const frame = `\x1b[H${lines.join("\r\n")}\x1b[J`;
		if (frame === this.last) return;
		this.last = frame;
		// Shown at once where the terminal knows how, so it never flickers.
		this.socket.write(`\x1b[?2026h${frame}\x1b[?2026l`);
	}

	/** The program in the pane ends with its socket, and the pane with it. */
	close(byUser?: boolean): void {
		if (this.gone) return;
		this.gone = true;
		clearTimeout(this.following);
		clearTimeout(this.checking);
		this.socket?.destroy();
		this.server?.close();
		void this.unhook();
		if (byUser !== undefined) this.ended(byUser);
	}

	/** Removes the hook of `mark` when it is still OMS's and no other pane of the session needs it. */
	private async unhook(): Promise<void> {
		const pi = process.env.TMUX_PANE ?? "";
		if (inTmux() !== "ours" || !this.id || !pi) return;
		const marked = await tmux("list-panes", "-s", "-t", pi, "-F", "#{pane_id} #{@oms-hud}").catch(() => "");
		if (marked.split("\n").some((line) => line.endsWith(" 1") && !line.startsWith(`${this.id} `))) return;
		const hooks = await tmux("show-hooks", "-t", pi, "after-select-pane").catch(() => "");
		if (hooks.includes("#{@oms-hud}") && hooks.trim().split("\n").length === 1) await tmux("set-hook", "-u", "-t", pi, "after-select-pane").catch(() => "");
	}
}
