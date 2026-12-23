// One lazily started `oms serve` child. If it is missing or dies, calls fail
// with a message and the next call starts a new one; Pi itself is unaffected.
import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import type { Socket } from "node:net";
import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { StringDecoder } from "node:string_decoder";
import type { HudSettings } from "./hud.ts";
import type { NotifySettings } from "./notify.ts";
import { type MainPolicy, type Methods, type Notice, type Paid, PROTOCOL_VERSION } from "./protocol.ts";

const MAX_BUFFER = 32 * 1024 * 1024;
const HELLO_TIMEOUT = 15_000;
/** The core drops a longer line, and cannot say whose it was. */
const MAX_LINE = 4 * 1024 * 1024;

/** The commit `scripts/install.sh` last installed. */
function installed(): string {
	try {
		return readFileSync(new URL("../revision", import.meta.url), "utf8").trim() || "unknown";
	} catch {
		return "unknown";
	}
}

/** The commit this was installed from, read now: an install replaces the files under a running Pi. */
export const REVISION = installed();

/** Says so when an install has replaced the files this Pi still runs the old ones of. */
export function replaced(ours = REVISION, now = installed()): string | undefined {
	return differs(ours, now) ? `OMS ${now} is installed, this Pi runs ${ours}` : undefined;
}

export class CoreError extends Error {
	readonly kind: string;
	readonly paid: Paid | undefined;
	constructor(message: string, kind: string, paid?: Paid) {
		super(message);
		this.kind = kind;
		this.paid = paid;
	}
}

interface Pending {
	resolve(value: unknown): void;
	reject(error: Error): void;
}

interface Connection {
	child: ChildProcessWithoutNullStreams;
	pending: Map<number, Pending>;
	ended: Promise<void>;
	policy: MainPolicy;
	hud: HudSettings;
	notify: NotifySettings;
	bash: boolean;
	/** Minutes a yes to every paid run on an account holds; 0 is the whole session. */
	approval: number;
	/** Older cores only verified the individual patches. */
	batchVerify: boolean;
	/** A goal's check runs in the OMS sandbox. */
	sandbox: boolean;
}

/** What applies while no core has answered. */
const STRICT: MainPolicy = { subscription_only: true, metered_allowed: false, allow_main_providers: [] };
const HUD: HudSettings = { mode: "auto", height: "auto", mouse: true };
/** A core that does not say: no notice leaves Pi. */
const NOTIFY: NotifySettings = { desktop: false, via: "auto" };

export interface CoreOptions {
	command?: string;
	onNotice(notice: Notice): void;
	/** Runs of a core that died were settled when this one started. */
	onRecovered(count: number): void;
	/** The child ended although nobody closed it. */
	onLost(reason: string): void;
	/** The core is of another version than this extension; told once per core. */
	onSkew?(text: string): void;
	/** Of this extension, if not `REVISION`. */
	revision?: string;
}

export function findCore(): string {
	const chosen = process.env.OMS_BIN || process.env.OMS_V2_BIN;
	if (chosen) return chosen;
	const installed = ["oms", "oms-v2"].map((name) => join(homedir(), ".local", "bin", name));
	return installed.find((path) => existsSync(path)) ?? "oms";
}

/** The core's state folder; an earlier install's `oms-v2` while there is no `oms`. */
export function stateRoot(): string {
	const xdg = process.env.XDG_STATE_HOME;
	const state = xdg && isAbsolute(xdg) ? xdg : join(homedir(), ".local/state");
	const root = join(state, "oms");
	const legacy = join(state, "oms-v2");
	return !existsSync(root) && existsSync(legacy) ? legacy : root;
}

/** The Hub and the tmux pane may ask for keyless loopback model listings. */
export async function panelSnapshot(core: Pick<Core, "call">, refresh = false) {
	const params = refresh ? { refresh } : {};
	try {
		return await core.call("providers.list", { ...params, local_health: true });
	} catch (error) {
		// Earlier protocol-5 cores reject new parameters before doing work.
		if (!(error instanceof Error) || !error.message.includes("unknown field `local_health`")) throw error;
		return core.call("providers.list", params);
	}
}

export class Core {
	private options: CoreOptions;
	private connecting: Promise<Connection> | undefined;
	private child: ChildProcessWithoutNullStreams | undefined;
	private ended: Promise<void> | undefined;
	private answered = false;
	private next = 1;
	private closed = false;
	/** The protocol the core answered with; unknown before it has. */
	protocol: number | undefined;
	/** The commit of the core, as it said; an older core does not. */
	revision: string | undefined;
	private skewed = false;

	constructor(options: CoreOptions) {
		this.options = options;
	}

	/** Hands a running core to another listener. */
	attach(options: CoreOptions): void {
		this.options = options;
	}

	get started(): boolean {
		return this.connecting !== undefined;
	}

	async call<M extends keyof Methods>(method: M, params: Methods[M][0]): Promise<Methods[M][1]> {
		if (this.closed) throw new CoreError("the session is closing", "cancelled");
		this.connecting ??= this.connect();
		const connection = await this.connecting;
		return (await this.send(connection, method, params)) as Methods[M][1];
	}

	/** Why no core answers, if that is so. */
	problem: string | undefined;
	policy = (): Promise<MainPolicy> => this.setting("policy", STRICT);
	/** How the user wants the HUD. */
	hud = (): Promise<HudSettings> => this.setting("hud", HUD);
	/** Where long work that ended, or waits for the user, is told besides Pi. */
	notify = (): Promise<NotifySettings> => this.setting("notify", NOTIFY);
	/** Whether Pi's `bash` may be extended. Not while that is unknown. */
	bash = (): Promise<boolean> => this.setting("bash", false);
	approval = (): Promise<number> => this.setting("approval", 0);
	sandbox = (): Promise<boolean> => this.setting("sandbox", true);

	batchVerify = (): Promise<boolean> => this.setting("batchVerify", false);

	private async setting<K extends "policy" | "hud" | "notify" | "bash" | "approval" | "sandbox" | "batchVerify">(key: K, unknown: Connection[K]): Promise<Connection[K]> {
		// A setting is no reason to start a core again once the session closed it.
		if (this.closed) return unknown;
		try {
			this.connecting ??= this.connect();
			return (await this.connecting)[key];
		} catch {
			return unknown;
		}
	}

	/** Ends the child, which cancels its workers. It finishes that on its own. */
	async close(): Promise<void> {
		this.closed = true;
		if (!this.connecting || !this.child) return;
		this.child.stdin.end();
		// One that hangs at its start may not read that.
		if (!this.answered) this.child.kill();
		await Promise.race([this.ended, new Promise<void>((resolve) => setTimeout(resolve, 1500).unref())]);
		// Not earlier: with nothing else to wait for Node would end right here.
		for (const part of [this.child, this.child.stdout as Socket, this.child.stderr as Socket]) part.unref();
	}

	private send(connection: Connection, method: string, params: unknown): Promise<unknown> {
		const id = this.next++;
		// Half of a surrogate pair is no JSON for the core, which could not say whose it was.
		const whole = (_key: string, value: unknown) => (typeof value === "string" ? value.toWellFormed() : value);
		const line = `${JSON.stringify({ jsonrpc: "2.0", id, method, params }, whole)}\n`;
		if (Buffer.byteLength(line) > MAX_LINE) return Promise.reject(new CoreError("too long for the OMS core", "invalid_request"));
		return new Promise((resolve, reject) => {
			connection.pending.set(id, { resolve, reject });
			connection.child.stdin.write(line, (error) => {
				if (error && connection.pending.delete(id)) {
					reject(new CoreError("could not write to the OMS core: " + error.message, "core_lost"));
				}
			});
		});
	}

	private async connect(): Promise<Connection> {
		const command = this.options.command ?? findCore();
		// In a session of its own, as Pi starts commands: without a terminal what
		// asks for a password fails at once, with one it would stop and wait.
		const child = spawn(command, ["serve"], { stdio: ["pipe", "pipe", "pipe"], detached: true });
		[this.child, this.answered] = [child, false];
		const pending = new Map<number, Pending>();
		let stderr = "";
		let ready = false;
		child.stderr.setEncoding("utf8").on("data", (text: string) => {
			stderr = (stderr + text).slice(-2000);
		});
		child.stdin.on("error", () => {}); // `close` reports the reason.
		let end = (_reason: string) => {};
		const ended = (this.ended = new Promise<void>((resolve) => {
			end = (reason) => {
				end = () => {}; // `error` and `close` can both fire, the first one counts.
				resolve();
				this.connecting = undefined;
				const detail = stderr.trim() ? `${reason}: ${stderr.trim()}` : reason;
				for (const waiter of pending.values()) waiter.reject(new CoreError(detail, "core_lost"));
				pending.clear();
				if (ready && !this.closed) this.options.onLost(detail);
			};
		}));
		child.on("error", (error: NodeJS.ErrnoException) =>
			end(
				error.code === "ENOENT"
					? `OMS core not found (${command}). Install oms or set OMS_BIN; Pi works without it`
					: error.message,
			),
		);
		child.on("close", (code, signal) => end(`the OMS core stopped (${signal ?? `exit ${code}`})`));
		readLines(child, (line) => this.receive(line, pending));
		const connection: Connection = { child, pending, ended, policy: STRICT, hud: HUD, notify: NOTIFY, bash: false, approval: 0, sandbox: true, batchVerify: false };
		const hello = this.send(connection, "initialize", {
			protocol_version: PROTOCOL_VERSION,
			client: "oms-pi",
		});
		let timer: NodeJS.Timeout | undefined;
		try {
			const reply = await Promise.race([
				hello,
				new Promise<never>((_, reject) => {
					timer = setTimeout(() => reject(new CoreError("the OMS core did not answer", "core_lost")), HELLO_TIMEOUT);
				}),
			]);
			const { main_policy, recovered, hud, hud_height, hud_mouse, notify, bash, goal_check_sandbox, batch_verify, protocol_version, paid_approval_minutes, revision } = reply as {
				batch_verify?: boolean;
				main_policy?: MainPolicy;
				goal_check_sandbox?: boolean;
				paid_approval_minutes?: number;
				recovered?: number;
				hud?: HudSettings["mode"];
				hud_height?: HudSettings["height"];
				hud_mouse?: boolean;
				notify?: NotifySettings;
				bash?: boolean;
				protocol_version?: number;
				revision?: string;
			};
			[this.protocol, this.revision] = [protocol_version, revision];
			const ours = this.options.revision ?? REVISION;
			if (differs(ours, revision)) {
				this.skew(`OMS: this Pi has the extension of ${ours} and a core of ${revision ?? "an earlier version"}. Type /reload to use what is installed.`);
			}
			connection.policy = main_policy ?? STRICT;
			connection.hud = { mode: hud ?? HUD.mode, height: hud_height ?? HUD.height, mouse: hud_mouse ?? HUD.mouse };
			connection.notify = { ...NOTIFY, ...notify };
			connection.bash = bash ?? false;
			connection.approval = paid_approval_minutes ?? 0;
			connection.sandbox = goal_check_sandbox ?? true;
			connection.batchVerify = batch_verify === true;
			this.problem = undefined;
			if (recovered) this.options.onRecovered(recovered);
		} catch (error) {
			this.problem = (error as Error).message;
			if (/protocol \d+ is not supported/.test(this.problem)) this.skew(this.problem);
			end("the OMS core was not usable");
			child.kill();
			throw error;
		} finally {
			clearTimeout(timer);
		}
		ready = this.answered = true;
		return connection;
	}

	private skew(text: string): void {
		if (this.skewed) return;
		this.skewed = true;
		this.options.onSkew?.(text);
	}

	private receive(line: string, pending: Map<number, Pending>): void {
		let row: { id?: number; method?: string; result?: unknown; error?: { message: string; data?: { kind?: string; paid?: Paid } } };
		try {
			row = JSON.parse(line);
		} catch {
			return; // Not protocol; a later reply still resolves.
		}
		if (row.method) {
			this.options.onNotice(row as Notice);
			return;
		}
		const waiter = pending.get(row.id ?? -1);
		if (!waiter) return;
		pending.delete(row.id as number);
		if (row.error) waiter.reject(new CoreError(row.error.message, row.error.data?.kind ?? "protocol", row.error.data?.paid));
		else waiter.resolve(row.result);
	}
}

function readLines(child: ChildProcessWithoutNullStreams, onLine: (line: string) => void): void {
	const decoder = new StringDecoder("utf8");
	let buffer = "";
	child.stdout.on("data", (chunk: Buffer) => {
		buffer += decoder.write(chunk);
		// `readline` would also split on Unicode separators inside JSON strings.
		for (let end = buffer.indexOf("\n"); end >= 0; end = buffer.indexOf("\n")) {
			const line = buffer.slice(0, end);
			buffer = buffer.slice(end + 1);
			if (line) onLine(line);
		}
		if (buffer.length > MAX_BUFFER) child.kill();
	});
}

/** What to tell when a core kept over /reload is not of this extension's commit. */
export function kept(theirs: string | undefined, ours = REVISION): string | undefined {
	if (!differs(ours, theirs)) return undefined;
	return `OMS: agents still run on the core of ${theirs ?? "an earlier version"}. Type /reload once they have finished to use ${ours}.`;
}

/** Whether a core is of another commit than this extension. One that does not say is older; "unknown" is no news. */
export const differs = (ours: string | undefined, theirs: string | undefined): boolean =>
	!!ours && ours !== "unknown" && theirs !== "unknown" && ours !== theirs;
