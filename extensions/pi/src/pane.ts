// A pane beside Pi in tmux. Pi has no layout slot for a sidebar and an overlay
// would cover the conversation. `oms-v2 pane` shows the frames sent to it over a
// private socket, so the pane reads nothing, polls nothing and ends with Pi.
import { execFile } from "node:child_process";
import { chmodSync, mkdirSync, rmSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { homedir } from "node:os";
import { basename, join } from "node:path";
import { findCore } from "./core.ts";

export const PANE = 38;

/** tmux runs here: in a session that `oms-v2` made, or in one of the user's own. */
export function inTmux(): "ours" | "theirs" | undefined {
	if (!process.env.TMUX || !process.env.TMUX_PANE) return undefined;
	return basename(process.env.TMUX.split(",")[0] ?? "") === "oms-v2" ? "ours" : "theirs";
}

const tmux = (...args: string[]): Promise<string> =>
	new Promise((resolve, reject) => {
		execFile("tmux", args, { timeout: 5000 }, (error, out) => (error ? reject(error) : resolve(out.trim())));
	});

const quoted = (word: string) => `'${word.replaceAll("'", "'\\''")}'`;

export class Pane {
	/** Draws the column for this size. */
	draw: (width: number, height: number) => string[];
	/** Told once, whether the user closed the pane or it never came up. */
	ended: (byUser: boolean) => void;
	/** Closed, by whomever; it does not open again. */
	gone = false;
	private server: Server | undefined;
	private socket: Socket | undefined;
	private id = "";
	private size: [number, number] = [PANE, 0];
	private last = "";

	constructor(draw: Pane["draw"], ended: Pane["ended"]) {
		this.draw = draw;
		this.ended = ended;
	}

	async open(): Promise<void> {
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
		const beside = ["split-window", "-d", "-h", "-l", String(PANE), "-t", process.env.TMUX_PANE ?? ""];
		this.id = await tmux(...beside, "-P", "-F", "#{pane_id}", `exec ${quoted(findCore())} pane ${quoted(path)}`);
		// Keys typed there by mistake go nowhere.
		await tmux("select-pane", "-d", "-t", this.id);
		setTimeout(() => {
			if (!this.socket) this.close(false);
		}, 5000).unref();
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
		socket.setEncoding("utf8").on("data", (text: string) => {
			const found = /(\d+) (\d+)\n$/.exec(text);
			if (!found) return;
			this.size = [Number(found[1]), Number(found[2])];
			this.last = "";
			// tmux shares a new window width out among the panes.
			if (this.size[0] !== PANE) void tmux("resize-pane", "-t", this.id, "-x", String(PANE)).catch(() => {});
			this.paint();
		});
	}

	paint(): void {
		const [width, height] = this.size;
		if (!this.socket || !height) return;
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
		this.socket?.destroy();
		this.server?.close();
		if (byUser !== undefined) this.ended(byUser);
	}
}
