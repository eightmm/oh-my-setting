// A pane beside or above Pi in tmux. Pi has no layout slot for a sidebar and an overlay
// would cover the conversation. `oms-v2 pane` shows the frames sent to it over a
// private socket, so the pane reads nothing, polls nothing and ends with Pi.
import { execFile } from "node:child_process";
import { chmodSync, mkdirSync, rmSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { homedir } from "node:os";
import { basename, join } from "node:path";
import { findCore } from "./core.ts";

/** Where the pane goes, and its width there or its height. */
export interface Place {
	at: "beside" | "above";
	size: number;
}

/** The height above Pi for content of `rows` rows: no more than it needs, and never a tall strip. */
export const above = (rows: number): number => Math.min(8, Math.max(4, rows));
/** A pane above follows its content at most this often, and after this pause. */
const FOLLOW_MS = 3000;
const SETTLE_MS = 1000;
const part = (total: number, least: number, most: number) => Math.min(most, Math.max(least, Math.floor(total)));

/**
 * The place in an area of this size. A wide window has
 * columns to spare, a tall one lines. Pi keeps at least 100 columns or 40 lines;
 * `asked` is for a user who wants the pane rather than that. Above, not below: the
 * input stays at the end of the window, and the pane is as high as its `rows`.
 */
export function place(width: number, height: number, asked = false, rows = 8): Place | undefined {
	const beside: Place = { at: "beside", size: part(width / 5, 38, 60) };
	const roomy = width >= (asked ? 100 : 140) && height >= 20;
	// A cell is about twice as high as it is wide.
	if (roomy && width >= 1.4 * height) return beside;
	if (width >= 80 && height >= 50) return { at: "above", size: above(rows) };
	return roomy ? beside : undefined;
}

/** tmux runs here: in a session that `oms-v2` made, or in one of the user's own. */
export function inTmux(): "ours" | "theirs" | undefined {
	if (!process.env.TMUX || !process.env.TMUX_PANE) return undefined;
	return basename(process.env.TMUX.split(",")[0] ?? "") === "oms-v2" ? "ours" : "theirs";
}

const tmux = (...args: string[]): Promise<string> =>
	new Promise((resolve, reject) => {
		execFile("tmux", args, { timeout: 5000 }, (error, out) => (error ? reject(error) : resolve(out.trim())));
	});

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

const quoted = (word: string) => `'${word.replaceAll("'", "'\\''")}'`;

export class Pane {
	/** Draws the pane for this size. */
	draw: (width: number, height: number) => string[];
	/** The rows its content needs at this width; above Pi the pane follows it. */
	need: ((width: number) => number) | undefined;
	/** The area it was last placed in. */
	area = "";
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
	private followed = 0;
	/** Its colours, from Pi's theme. */
	look: Look = {};

	constructor(draw: Pane["draw"], ended: Pane["ended"]) {
		this.draw = draw;
		this.ended = ended;
	}

	/** A pane kept over /reload, which may come from an older version: from now on it runs this version's code. */
	static adopt(kept: Pane): Pane {
		if (!(kept instanceof Pane)) Object.setPrototypeOf(kept, Pane.prototype);
		kept.followed ??= 0;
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
	 */
	async mark(): Promise<void> {
		if (inTmux() !== "ours" || !this.id) return;
		const { border, tint } = this.look;
		const set = (...args: string[]) => tmux(...args).catch(() => "");
		const option = (scope: string, name: string, value: string) => set("set-option", scope, "-t", this.id, name, value);
		await Promise.all([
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
		try {
			if (at === from) await tmux("resize-pane", "-t", this.id, at === "beside" ? "-x" : "-y", String(size));
			else await tmux("move-pane", "-d", ...SPLIT[at], "-l", String(size), "-s", this.id, "-t", process.env.TMUX_PANE ?? "");
		} catch (error) {
			this.placed = was;
			throw error;
		}
	}

	/** Above Pi the pane grows and shrinks with its content, but not once the user gave it a height. */
	private follow(): void {
		const { placed, need, size } = this;
		if (!need || this.following || placed?.at !== "above" || size[1] !== placed.size || above(need(size[0])) === placed.size) return;
		const wait = Math.max(SETTLE_MS, this.followed + FOLLOW_MS - Date.now());
		this.following = setTimeout(() => void this.grow(), wait).unref();
	}

	private async grow(): Promise<void> {
		this.following = undefined;
		// Still above Pi, at the height it was given: the user moved or dragged neither.
		const found = await area(this.id).catch(() => undefined);
		const { placed, need, size } = this;
		if (this.gone || !need || found?.at !== "above" || placed?.at !== "above" || size[1] !== placed.size) return;
		const rows = above(need(size[0]));
		if (rows === placed.size) return;
		this.followed = Date.now();
		await this.moveTo("above", { at: "above", size: rows }).catch(() => {});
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
		this.socket?.destroy();
		this.server?.close();
		if (byUser !== undefined) this.ended(byUser);
	}
}
