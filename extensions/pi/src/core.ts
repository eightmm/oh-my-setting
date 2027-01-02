// One lazily started `oms serve` child. If it is missing or dies, calls fail
// with a message and the next call starts a new one; Pi itself is unaffected.
import { type ChildProcessWithoutNullStreams, execFile, spawn } from "node:child_process";
import type { Socket } from "node:net";
import { existsSync, lstatSync, readFileSync, statSync, watch } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { StringDecoder } from "node:string_decoder";
import { promisify } from "node:util";
import type { HudSettings } from "./hud.ts";
import { type MainPolicy, type Methods, type Notice, type Paid, PROTOCOL_VERSION, type TerminalSession } from "./protocol.ts";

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

/** Pi may reuse this module on /new or /resume. Only a confirmed retirement carries over. */
let retired: string | undefined;

/** Watch the old file, not the directory. install.sh removes it only after registration
 * succeeds. On rollback it moves the directory back with the same revision inode. */
export function onUpgrade(ready: () => void, marker = new URL("../revision", import.meta.url)): (() => void) | undefined {
	if (process.platform !== "linux") return;
	try {
		const old = lstatSync(marker);
		if (!old.isFile() || old.uid !== process.getuid?.() || !old.size || old.size > 128) return;
		if (retired === marker.href) {
			const notify = setImmediate(ready).unref();
			return () => clearImmediate(notify);
		}
		let retry: NodeJS.Timeout | undefined, closed = false;
		const confirm = (left: number) => {
			if (closed) return;
			let next;
			try { next = lstatSync(marker); }
			catch (error) {
				// Allow a short replacement gap, never infer success from removal.
				if (left && (error as NodeJS.ErrnoException).code === "ENOENT") {
					retry = setTimeout(() => confirm(left - 1), 100).unref();
				}
				return;
			}
			if (next.isFile() && next.uid === old.uid && next.size > 0 && next.size <= 128 && (old.dev !== next.dev || old.ino !== next.ino)) {
				retired = marker.href;
				ready();
			}
		};
		const watcher = watch(marker, { persistent: false }, (event) => {
			if (event !== "rename") return;
			watcher.close();
			confirm(10);
		});
		watcher.on("error", () => watcher.close());
		return () => { closed = true; clearTimeout(retry); watcher.close(); };
	} catch { return; } // Source checkout or no watch available.
}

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
	observation?: { key: string; reply: Promise<unknown> };
}

interface Connection {
	child: ChildProcessWithoutNullStreams;
	pending: Map<number, Pending>;
	ended: Promise<void>;
	policy: MainPolicy;
	hud: HudSettings;
	bash: boolean;
	/** Minutes a yes to every paid run on an account holds; 0 is the whole session. */
	approval: number;
	/** Whether other computers are registered; undefined while that is unknown. */
	machines: boolean | undefined;
	/** A goal's check runs in the OMS sandbox. */
	sandbox: boolean | Promise<boolean> | null;
}

/** What applies while no core has answered. */
const STRICT: MainPolicy = { subscription_only: true, metered_allowed: false, allow_main_providers: [] };
const HUD: HudSettings = { mode: "auto", height: "auto", mouse: true };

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

/**
 * Where something outlasts /reload. What an extension of the former name left there is taken
 * over, so that the first /reload after the update loses no core, pane or choice.
 */
export function lasting(name: string): symbol {
	const all = globalThis as { [key: symbol]: unknown };
	const [key, former] = [Symbol.for(`oms.${name}`), Symbol.for(`oms-v2.${name}`)];
	if (former in all) {
		all[key] ??= all[former];
		delete all[former];
	}
	return key;
}

export function findCore(): string {
	if (process.env.OMS_BIN) return process.env.OMS_BIN;
	const installed = join(homedir(), ".local", "bin", "oms");
	return existsSync(installed) ? installed : "oms";
}

/** The CLI lists local terminal sessions; the RPC core does not know about tmux. */
export async function terminals(): Promise<TerminalSession[]> {
	try {
		const { stdout } = await promisify(execFile)(findCore(), ["sessions", "--json"], { timeout: 3000 });
		return (JSON.parse(stdout) as TerminalSession[]).map(({ name, directory, terminals, used_at }) => ({ name, directory, terminals, used_at }));
	} catch { return []; }
}

/** The core's state folder. */
export function stateRoot(): string {
	const xdg = process.env.XDG_STATE_HOME;
	return join(xdg && isAbsolute(xdg) ? xdg : join(homedir(), ".local/state"), "oms");
}

/** A fresh presence check without starting the core just to ask. */
export function stateBytes(file: string): number {
	return statSync(join(stateRoot(), file), { throwIfNoEntry: false })?.size ?? 0;
}

/** A core kept across /reload can predate the smaller response. */
export function accountSnapshot(core: Pick<Core, "call"> & { accountsOnly?: boolean }, pane = false) {
	return core.call("providers.list", { ...(core.accountsOnly ? { accounts_only: true } : {}), ...(pane ? { local_health: true } : {}) });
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
	requestUsage = false;
	turnOrigin = false;
	turnPosition = false;
	listIds = false;
	meterBeforeWorkers = false;
	accountsOnly = false;
	routePages = false;
	/** The commit of the core, as it said; an older core does not. */
	revision: string | undefined;
	private skewed = false;
	receipts = false;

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
		// Adjacent UI observations can share an in-flight read, never a settled
		// result. Refresh, a notice or any other call breaks the chain.
		const key = method === "providers.list" && !(params as Methods["providers.list"][0]).refresh
			? JSON.stringify(params) : undefined;
		const id = this.next;
		const last = key && connection.pending.get(id - 1)?.observation;
		if (last && last.key === key) return await last.reply as Methods[M][1];
		const reply = this.send(connection, method, params);
		const pending = key && connection.pending.get(id);
		if (key && pending) pending.observation = { key, reply };
		return await reply as Methods[M][1];
	}

	/** Why no core answers, if that is so. */
	problem: string | undefined;
	policy = (): Promise<MainPolicy> => this.setting("policy", STRICT);
	/** How the user wants the HUD. */
	hud = (): Promise<HudSettings> => this.setting("hud", HUD);
	/** Whether Pi's `bash` may be extended. Not while that is unknown. */
	bash = (): Promise<boolean> => this.setting("bash", false);
	machines = (): Promise<boolean | undefined> => this.setting("machines", undefined);
	approval = (): Promise<number> => this.setting("approval", 0);
	async sandbox(): Promise<boolean> {
		if (this.closed) return true;
		const connection = await (this.connecting ??= this.connect());
		// Pin the first answer to this connection as before. Never downgrade
		// an advertised sandbox if a later check or RPC fails.
		return connection.sandbox ??= this.send(connection, "goal.sandbox", {}).then(reply => (reply as { sandbox: boolean }).sandbox !== false);
	}

	private async setting<K extends "policy" | "hud" | "bash" | "machines" | "approval">(key: K, unknown: Connection[K]): Promise<Connection[K]> {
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
				this.accountsOnly = this.routePages = this.listIds = false;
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
		const connection: Connection = { child, pending, ended, policy: STRICT, hud: HUD, bash: false, machines: undefined, approval: 0, sandbox: true };
		const client = { protocol_version: PROTOCOL_VERSION, client: "oms-pi" };
		const hello = this.send(connection, "initialize", { ...client, defer_goal_probe: true }).catch(error => {
			// Older protocol 6 rejects the new field before starting recovery.
			if (!(error instanceof CoreError && error.message.startsWith("unknown field `defer_goal_probe`"))) throw error;
			return this.send(connection, "initialize", client);
		});
		let timer: NodeJS.Timeout | undefined;
		try {
			const reply = await Promise.race([
				hello,
				new Promise<never>((_, reject) => {
					timer = setTimeout(() => reject(new CoreError("the OMS core did not answer", "core_lost")), HELLO_TIMEOUT);
				}),
			]);
			const { main_policy, methods, machines, recovered, hud, hud_height, hud_mouse, bash, goal_check_sandbox, protocol_version, paid_approval_minutes, revision } = reply as {
				methods?: string[];
				main_policy?: MainPolicy;
				goal_check_sandbox?: boolean | null;
				machines?: boolean;
				paid_approval_minutes?: number;
				recovered?: number;
				hud?: HudSettings["mode"];
				hud_height?: HudSettings["height"];
				hud_mouse?: boolean;
				bash?: boolean;
				protocol_version?: number;
				revision?: string;
			};
			this.receipts = (reply as { methods?: string[] }).methods?.includes("delivery.pending") ?? false;
			[this.protocol, this.revision] = [protocol_version, revision];
			this.requestUsage = methods?.includes("usage.turn") ?? false;
			this.turnOrigin = (reply as { turn_origin?: boolean }).turn_origin === true;
			this.turnPosition = (reply as { turn_position?: boolean }).turn_position === true;
			this.listIds = (reply as { list_ids?: boolean }).list_ids === true;
			this.meterBeforeWorkers = (reply as { meter_before_workers?: boolean }).meter_before_workers === true;
			const ours = this.options.revision ?? REVISION;
			if (differs(ours, revision)) {
				this.skew(`OMS: this Pi has the extension of ${ours} and a core of ${revision ?? "an earlier version"}. Type /reload to use what is installed.`);
			}
			this.accountsOnly = (reply as { accounts_only?: boolean }).accounts_only === true;
			this.routePages = (reply as { route_pages?: boolean }).route_pages === true;
			connection.policy = main_policy ?? STRICT;
			connection.hud = { mode: hud ?? HUD.mode, height: hud_height ?? HUD.height, mouse: hud_mouse ?? HUD.mouse };
			connection.bash = bash ?? false;
			connection.approval = paid_approval_minutes ?? 0;
			connection.sandbox = methods?.includes("goal.sandbox") && goal_check_sandbox === null ? null : goal_check_sandbox ?? true;
			connection.machines = machines;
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
			const last = pending.get(this.next - 1);
			if (last) delete last.observation;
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
