// What `oms web` sees of this session, over a private socket of this process
// that only the user can open. Pi writes first: a greeting proves that it lives
// and says what it does. The web may then ask one thing. It is described in
// docs/web.md; tests/fixtures/pi-chat.json has a sample of each line.
import { randomBytes } from "node:crypto";
import { chmodSync, mkdirSync, rmSync } from "node:fs";
import { connect, createServer, type Server, type Socket } from "node:net";
import { join } from "node:path";
import type { ExtensionAPI, ExtensionContext, SessionEntry } from "@earendil-works/pi-coding-agent";
import { type Core, stateRoot } from "./core.ts";
import { inTmux } from "./pane.ts";

const KIB = 1024;
/** What a socket path may take: macOS has room for 103 bytes. */
const PATH = 100;
/** A request, and at least what a greeting may take. */
const LINE = 64 * KIB;
const CONNECTIONS = 16;
const IDLE_MS = 5000;
/** One page of the conversation: entries given, entries looked at, bytes of text. */
const GIVEN = 50;
const LOOKED = 400;
const PAGE = 512 * KIB;
/** Bytes kept of what was said, of what a tool or a command wrote, and of a call's arguments. */
const SAID = 32 * KIB;
const WROTE = 4 * KIB;
const ARGS = KIB;
/** A message of the user, and how many of them are kept, told and may wait. */
const TEXT = 16 * KIB;
const KEPT = 64;
const TOLD = 32;
const WAITING = 8;
/** Alt+Up empties the queue and ends no run, but a message is on its way through it too. */
const GONE_MS = 1000;
/** After this long in an idle Pi a message that began nothing, or that never passed, is not awaited any more. */
const BEGIN_MS = 10_000;
const PASS_MS = 60_000;

type Message = Extract<SessionEntry, { type: "message" }>["message"];
type Session = Pick<ExtensionContext["sessionManager"], "getEntry" | "getLeafId">;

interface Call {
	id: string;
	name: string;
	args: string;
}
/** One entry of the conversation; `cut` counts the bytes left out of `text`. */
interface Row {
	id: string;
	at: number;
	kind: "user" | "assistant" | "tool" | "command" | "note" | "summary";
	text: string;
	cut: number;
	images: number;
	/** The id of a message from the web. */
	web?: string;
	model?: string;
	error?: string;
	calls?: Call[];
	call?: string;
	tool?: string;
	failed?: boolean;
}

/**
 * What became of a message from the web. `returned` and `unknown` are the last word only
 * until the message comes after all. A refused one is not kept.
 */
interface Sent {
	id: string;
	session: string;
	text: string;
	state: "handed" | "delivered" | "begun" | "returned" | "lost" | "unknown";
	why: string | null;
	/** Pi put it into its queue. */
	queued: boolean;
	/** Its entry in the conversation. */
	entry: string | null;
	/** When Pi was given it, and when it had passed the input handlers up to this one. */
	at: number;
	passed?: number;
	/** Pi is about to store it. */
	seen?: boolean;
	/** Since when nothing waits in Pi's queue. */
	gone?: number;
}
/** The key that holds a message's id in the conversation, beside what Pi keeps of it. */
const OMS_ID = "omsId";
type Tagged = { [OMS_ID]?: string };

/** What outlives /new and /reload, as plain data: Pi builds the extension anew for each. */
interface Shelf {
	/** Tells this process from an earlier one with the same PID. */
	boot: string;
	/** Grows with each change a page could show. */
	rev: number;
	/** The runs begun in this process. */
	turn: number;
	sent: Sent[];
}
const CHAT = Symbol.for("oms-v2.chat");
const shelf = globalThis as { [CHAT]?: Shelf };

/** The first bytes of a text, or its last ones; never half a character. */
export function cut(text: string, most: number, end = false): { text: string; cut: number } {
	const size = Buffer.byteLength(text);
	if (size <= most) return { text, cut: 0 };
	// A character has at least one byte, so no more than this many are needed.
	const bytes = Buffer.from(end ? text.slice(-most) : text.slice(0, most));
	const inside = (at: number) => at < bytes.length && ((bytes[at] ?? 0) & 0xc0) === 0x80;
	let at = end ? bytes.length - most : most;
	while (inside(at)) at += end ? 1 : -1;
	return { text: end ? bytes.toString("utf8", at) : bytes.toString("utf8", 0, at), cut: size - (end ? bytes.length - at : at) };
}

/**
 * Arguments as a line `name: value` each. Not as JSON: that writes `\"` around a
 * password in a command, and the core would not know it for one. What a cut splits
 * goes whole, since half a key is not known for one either.
 */
export function args(value: unknown): string {
	const lines: string[] = [];
	let size = 0;
	const add = (name: string, value: unknown): void => {
		if (size > ARGS) return;
		if (value && typeof value === "object") {
			for (const [key, inner] of Object.entries(value)) add(name ? `${name}.${key}` : key, inner);
			return;
		}
		const line = name ? `${name}: ${value}` : `${value}`;
		size += line.length + 1;
		lines.push(line);
	};
	add("", value ?? "");
	const kept = cut(lines.join("\n"), ARGS);
	return kept.cut ? `${kept.text.replace(/\S*$/, "")}…` : kept.text;
}

const words = (content: unknown): string =>
	typeof content === "string" ? content : blocks(content, "text").map((b) => b.text).join("\n");
// biome-ignore lint: a block has what its type says; anything else is not looked at.
const blocks = (content: unknown, type: string): any[] => (Array.isArray(content) ? content.filter((b) => b?.type === type) : []);

/** What a page shows of an entry; nothing for thinking, system messages and what Pi or an extension only notes. */
function row(entry: SessionEntry): Row | undefined {
	const show = (kind: Row["kind"], content: unknown, most = SAID, more: Partial<Row> = {}): Row => ({
		id: entry.id,
		at: Math.floor(Date.parse(entry.timestamp) / 1000) || 0,
		kind,
		...cut(words(content), most),
		images: blocks(content, "image").length,
		...more,
	});
	if (entry.type === "compaction" || entry.type === "branch_summary") return show("summary", entry.summary);
	if (entry.type === "model_change") return show("note", `model ${entry.provider}/${entry.modelId}`);
	if (entry.type === "custom_message") return entry.display ? show("note", entry.content) : undefined;
	if (entry.type !== "message") return undefined;
	const { message } = entry;
	if (message.role === "user") {
		const web = (message as Tagged)[OMS_ID];
		return show("user", message.content, SAID, web ? { web } : {});
	}
	if (message.role === "bashExecution") return show("command", `$ ${message.command}\n${message.output}`, WROTE);
	if (message.role === "toolResult") {
		return show("tool", message.content, WROTE, { call: message.toolCallId, tool: message.toolName, failed: message.isError });
	}
	if (message.role !== "assistant") return undefined;
	const calls = blocks(message.content, "toolCall").map((c) => ({ id: c.id, name: c.name, args: args(c.arguments) }));
	const error = message.stopReason === "aborted" ? "stopped" : message.errorMessage && cut(message.errorMessage, WROTE).text;
	const said = show("assistant", message.content, SAID, {
		model: `${message.provider}/${message.model}`,
		...(error ? { error } : {}),
		...(calls.length ? { calls } : {}),
	});
	return said.text || calls.length || error ? said : undefined;
}

/**
 * One page of the open branch, oldest first: what came after an entry, what stands
 * before one, or the newest. It walks back from the leaf and never lists the branch,
 * which can hold a hundred thousand entries. `more` is the next `before`.
 */
export function page(session: Session, { before, after, limit = GIVEN }: { before?: string; after?: string; limit?: number }) {
	const from = before === undefined ? undefined : session.getEntry(before);
	const entries: Row[] = [];
	let id = from ? from.parentId : session.getLeafId();
	let more: string | null = null;
	let found = from !== undefined;
	let last: string | null = null;
	for (let looked = 0, size = 0; id; looked++) {
		if (!from && id === after) {
			found = true;
			break;
		}
		const entry = session.getEntry(id);
		if (!entry) break;
		const shown = row(entry);
		if (looked === LOOKED || (shown && (entries.length === limit || size >= PAGE))) {
			more = last;
			break;
		}
		if (shown) {
			entries.push(shown);
			size += Buffer.byteLength(shown.text) + (shown.calls ?? []).reduce((sum, c) => sum + c.args.length, 0);
		}
		last = id;
		id = entry.parentId;
	}
	return { entries: entries.reverse(), more, reset: !found && (before ?? after) !== undefined };
}

export interface ChatHost {
	/** The session that is open; none while Pi leaves it. */
	session(): string | undefined;
	/** Why OMS would stop a request to Pi's model now. */
	barred(ctx: ExtensionContext): Promise<string | undefined>;
	/** A handoff is under way. */
	busy(): boolean;
}

export function chat(pi: ExtensionAPI, core: Pick<Core, "call" | "started">, host: ChatHost): void {
	const self = (shelf[CHAT] ??= { boot: randomBytes(4).toString("hex"), rev: 0, turn: 0, sent: [] });
	let here: ExtensionContext | undefined;
	let server: Server | undefined;
	const sockets = new Set<Socket>();
	/** A run was announced and has not settled; `starting`: a prompt went in, and Pi prepares its run. */
	let running = false;
	let starting = false;
	let asks: { kind: string; title: string } | null = null;
	/** The answer that is being written, and the calls at work. */
	let live: Message | undefined;
	const tools = new Map<string, { name: string; args: unknown }>();
	let pane: string | null = null;
	let told = "";
	/** The session of this instance, also after it was left, and how it was left. */
	let session = "";
	const left = Promise.withResolvers<string>();
	const mine = () => self.sent.filter((m) => m.session === session);
	const set = (m: Sent, state: Sent["state"], why: string | null = null) => {
		m.state = state;
		m.why = why;
	};
	/** The entry of a message: written with it, so it is there after a restart too. */
	const stored = (ctx: ExtensionContext, id: string) =>
		ctx.sessionManager.getEntries().findLast((e) => e.type === "message" && (e.message as Tagged)[OMS_ID] === id)?.id;

	/** Looks what became of the messages that are not in the conversation yet. Without a page nobody asks, so no timer does. */
	function look(ctx: ExtensionContext, settled = false): void {
		// A run can go on in a session that Pi has left, and then its context only throws.
		if (!here) return;
		const now = performance.now();
		const idle = ctx.isIdle();
		for (const m of mine()) {
			if (m.state === "delivered" || m.state === "begun" || m.state === "lost") continue;
			if (m.seen) {
				m.entry = stored(ctx, m.id) ?? null;
				if (m.entry) set(m, "delivered");
				else if (settled) set(m, "lost", "Pi could not store it");
			} else if (m.state !== "handed") {
				continue;
			} else if (m.passed === undefined) {
				if (idle && now - m.at > PASS_MS) set(m, "unknown", "an extension of Pi may have taken it");
			} else if (ctx.hasPendingMessages()) {
				m.gone = undefined;
			} else if (m.queued) {
				if (settled || now - (m.gone ??= now) >= GONE_MS) set(m, "returned");
			} else if (settled || (idle && now - m.passed > BEGIN_MS)) {
				set(m, "unknown", "Pi began nothing with it");
			}
		}
	}

	function doing(ctx: ExtensionContext): { state: "idle" | "working" | "asking" | "busy"; why: string | null } {
		if (host.busy()) return { state: "busy", why: "a handoff is under way" };
		const idle = ctx.isIdle();
		// A run that could not start is never settled.
		if (idle) running = false;
		else if (!running && !starting) return { state: "busy", why: "Pi compacts or summarises" };
		return { state: asks ? "asking" : idle ? "idle" : "working", why: null };
	}

	/** Not each change has an event, so what is told is compared as well. */
	function greeting(ctx: ExtensionContext) {
		look(ctx);
		const { sessionManager, model } = ctx;
		const name = sessionManager.getSessionName();
		const now = {
			session,
			name: name ? cut(name, KIB).text : null,
			cwd: cut(ctx.cwd, 4 * KIB).text,
			pane,
			...doing(ctx),
			asks,
			turn: self.turn,
			model: model ? cut(`${model.provider}/${model.id}`, KIB).text : null,
			sent: mine().slice(-TOLD).map(({ id, state, why, queued, entry }) => ({ id, state, why, queued, entry })),
		};
		const all = JSON.stringify([now, sessionManager.getLeafId()]);
		if (all !== told) self.rev++;
		told = all;
		return { v: 1, pid: process.pid, boot: self.boot, rev: self.rev, ...now };
	}

	function talk(ctx: ExtensionContext, ask: Record<string, unknown>) {
		const at = (key: string) => (typeof ask[key] === "string" ? ask[key] : undefined);
		const limit = Number.isInteger(ask.limit) ? Math.min(GIVEN, Math.max(1, ask.limit as number)) : GIVEN;
		const said = live && words((live as { content?: unknown }).content);
		return {
			...greeting(ctx),
			...page(ctx.sessionManager, { before: at("before"), after: at("after"), limit }),
			live: said ? cut(said, SAID, true) : null,
			tools: [...tools].slice(-GIVEN).map(([id, call]) => ({ id, name: call.name, args: args(call.args) })),
		};
	}

	const error = (kind: "elsewhere" | "unsupported" | "failed", message: string) => ({ v: 1, error: { kind, message } });

	const isId = (id: unknown): id is string => typeof id === "string" && /^[0-9a-f]{32}$/.test(id);
	const isText = (text: unknown): text is string => typeof text === "string" && text !== "" && Buffer.byteLength(text) <= TEXT;

	/** Gives Pi a message of the user, once for each id. No `await` in here: what is looked at first still holds when Pi gets it. */
	function send(ctx: ExtensionContext, ask: Record<string, unknown>, barred: string | undefined) {
		const { id, text, when } = ask;
		if (!isId(id) || !isText(text) || (when !== "now" && when !== "after")) return error("failed", "not a message");
		const say = (state: Sent["state"] | "refused", why: string | null = null) => ({ v: 1, state, why });
		look(ctx);
		const known = self.sent.find((m) => m.id === id);
		if (known) return say(known.state, known.why);
		if (stored(ctx, id)) return say("delivered");
		// Another process may have this conversation too. It wrote the message after this one had
		// read the file, unless this one began later. A clock can stand still while the computer sleeps.
		const first = ask.first as { boot?: unknown; age?: unknown } | undefined;
		const runs = Math.max(performance.now(), Date.now() - performance.timeOrigin) / 1000;
		if (first && first.boot !== self.boot && !(runs < Number(first.age))) {
			return say("unknown", "another Pi process may have it");
		}
		const { state, why } = doing(ctx);
		const waiting = mine().filter((m) => m.state === "handed");
		const refused =
			state === "busy" ? why
			: !ctx.model ? "no model is chosen; use /model in the terminal"
			: !ctx.modelRegistry.hasConfiguredAuth(ctx.model) ? `${cut(ctx.model.provider, 100).text} has no login; use /login in the terminal`
			: barred ? barred
			: waiting.length >= WAITING ? `${WAITING} messages wait already`
			: waiting.some((m) => m.text === text) ? "the same words wait already"
			: undefined;
		if (refused) return say("refused", refused);
		const m: Sent = { id, session, text, state: "handed", why: null, queued: false, entry: null, at: performance.now() };
		if (self.sent.length >= KEPT) self.sent.splice(Math.max(0, self.sent.findIndex((old) => old.state !== "handed")), 1);
		self.sent.push(m);
		try {
			pi.sendUserMessage(text, { deliverAs: when === "after" ? "followUp" : "steer" });
		} catch (e) {
			self.sent.splice(self.sent.indexOf(m), 1);
			return say("refused", (e as Error).message.slice(0, KIB));
		}
		return say(m.state, m.why);
	}

	/** Ends the run the asker saw, not one that began since. */
	function stop(ctx: ExtensionContext, turn: unknown) {
		const same = turn === self.turn && running && !ctx.isIdle();
		if (same) ctx.abort();
		return { v: 1, result: same ? "asked" : "ended" };
	}

	/** An instruction for a worker of this session, as OMS's own tool gives it. The core delivers an id once and says how far it got. */
	async function tell({ run, text, id }: Record<string, unknown>) {
		if (typeof run !== "string" || !isId(id) || !isText(text)) return error("failed", "not an instruction");
		// Its workers live as long as the core of this session: one that did not start has none.
		if (!core.started) return { v: 1, result: "rejected", why: "no agent of this session works now" };
		const { delivery, why } = await core.call("agent.steer", { id: run, text, key: id, session });
		return { v: 1, result: delivery, why };
	}

	/** Nothing when the asker has left: what nobody waits for is not carried out. */
	async function answer(ask: Record<string, unknown> | null, gone: () => boolean): Promise<object | undefined> {
		if (ask?.v !== 1 || !["talk", "send", "stop", "tell"].includes(ask.op as string)) return error("unsupported", "this Pi does not know that");
		// It can start the core, so the rest is looked at after it.
		const barred = ask.op === "send" && here && ask.session === host.session() ? await host.barred(here) : undefined;
		if (gone() || !here) return undefined;
		if (ask.session !== host.session()) {
			const was = self.sent.find((m) => m.id === ask.id);
			return { ...error("elsewhere", "another conversation is open here"), ...(was ? { was: { state: was.state, why: was.why } } : {}) };
		}
		if (ask.op === "send") return send(here, ask, barred);
		if (ask.op === "tell") return tell(ask);
		return ask.op === "stop" ? stop(here, ask.turn) : talk(here, ask);
	}

	// Half of a surrogate pair is no JSON for the web.
	const line = (value: object) => `${JSON.stringify(value, (_key, v) => (typeof v === "string" ? v.toWellFormed() : v))}\n`;

	/** An error that leaves a callback of a socket would end Pi. */
	function attach(socket: Socket): void {
		let asked = false;
		let gone = false;
		const read: Buffer[] = [];
		let size = 0;
		sockets.add(socket);
		socket.on("error", () => socket.destroy());
		socket.on("close", () => {
			gone = true;
			sockets.delete(socket);
		});
		socket.on("end", () => {
			gone = true;
			socket.end();
		});
		socket.setTimeout(IDLE_MS, () => socket.destroy());
		try {
			if (!here || !host.session()) return void socket.destroy();
			socket.write(line(greeting(here)));
		} catch {
			return void socket.destroy();
		}
		const reply = async (text: string) => {
			let said: object | undefined;
			try {
				said = await answer(JSON.parse(text), () => gone);
			} catch (e) {
				said = error("failed", (e as Error).message.slice(0, KIB));
			}
			if (gone || !said) return void socket.destroy();
			socket.setTimeout(IDLE_MS);
			socket.end(line(said));
		};
		socket.on("data", (chunk) => {
			if (asked) return;
			const end = chunk.indexOf(10);
			read.push(end < 0 ? chunk : chunk.subarray(0, end));
			size += chunk.length;
			if (size > LINE) return void socket.destroy();
			if (end < 0) return;
			asked = true;
			// What it asks may take longer; the asker sets the end of that.
			socket.setTimeout(0);
			// The end of the connection may wait behind the line: Pi was stopped, and the
			// web has said long ago that nothing came. One turn of the loop does not show it.
			setImmediate(() => setImmediate(() => void reply(Buffer.concat(read).toString())));
		});
	}

	function listen(): void {
		const dir = join(stateRoot(), "pi");
		const path = join(dir, `${process.pid}.sock`);
		if (Buffer.byteLength(path) > PATH) return;
		const open = (again: boolean) => {
			const mine = (server = createServer({ allowHalfOpen: true }, attach));
			mine.maxConnections = CONNECTIONS;
			mine.unref();
			mine.on("error", (e: NodeJS.ErrnoException) => {
				if (again || e.code !== "EADDRINUSE") return;
				// Left by a process that crashed, or in use by one with this PID in another namespace.
				const probe = connect(path, () => probe.destroy());
				probe.unref();
				probe.on("error", ({ code }: NodeJS.ErrnoException) => {
					if (server !== mine || (code !== "ECONNREFUSED" && code !== "ENOENT")) return;
					try {
						rmSync(path, { force: true });
						open(true);
					} catch {
						// Without the socket Pi works as before.
					}
				});
			});
			mine.listen(path);
		};
		try {
			mkdirSync(dir, { recursive: true, mode: 0o700 });
			chmodSync(dir, 0o700);
			open(false);
		} catch {
			// As above: the web then says that this Pi is not reachable.
		}
	}

	pi.on("session_start", (_event, ctx) => {
		here = ctx;
		session = ctx.sessionManager.getSessionId();
		if (ctx.mode !== "tui" && ctx.mode !== "rpc") return;
		pane = inTmux() === "ours" ? (process.env.TMUX_PANE ?? null) : null;
		listen();
	});
	pi.on("session_shutdown", ({ reason }, ctx) => {
		// After /reload the same session goes on.
		if (here && reason !== "reload") {
			look(ctx);
			for (const m of mine()) if (m.state === "handed") set(m, "lost", "Pi went on to another conversation");
		}
		left.resolve(reason);
		here = undefined;
		server?.close();
		server = undefined;
		for (const socket of sockets) socket.destroy();
	});

	// The other handlers of OMS have let it pass; an extension loaded later can still take or change it.
	pi.on("input", async (event) => {
		const m = event.source === "extension" ? mine().findLast((m) => m.passed === undefined && m.text === event.text) : undefined;
		if (m) {
			// Pi 1.10 would begin a run in the session that it has left.
			if (host.session() !== session && (await left.promise) !== "reload") return { action: "handled" };
			m.passed = performance.now();
			m.queued = event.streamingBehavior !== undefined;
		}
		if (!event.streamingBehavior) starting = true;
		return undefined;
	});
	for (const event of ["session_before_compact", "session_before_tree"] as const) {
		pi.on(event as "session_before_compact", () => {
			starting = false;
			return undefined;
		});
	}
	// Not `agent_start`, which comes again for each retry.
	pi.on("before_agent_start", () => {
		self.turn++;
		running = true;
		starting = false;
	});
	pi.on("message_start", ({ message }, ctx) => {
		if (message.role === "assistant") {
			live = message;
			look(ctx);
			for (const m of mine()) if (m.state === "delivered") set(m, "begun");
		}
		self.rev++;
	});
	pi.on("message_update", ({ message }) => {
		live = message;
		self.rev++;
	});
	pi.on("message_end", ({ message }) => {
		if (message.role === "assistant") live = undefined;
		self.rev++;
		if (message.role !== "user") return undefined;
		const text = words(message.content);
		const same = mine().filter((m) => m.passed !== undefined && !m.seen && m.state !== "lost" && m.text === text);
		const m = same.find((m) => m.state === "handed") ?? same[0];
		if (!m) return undefined;
		m.seen = true;
		// Pi stores what this returns, in one piece.
		return { message: { ...message, [OMS_ID]: m.id } as typeof message };
	});
	// The id is for the conversation, not for a model: most of Pi's APIs send only the fields
	// they know, `pi-messages` sends a message whole. These are copies that Pi made for this
	// request. A new list would make Pi gather its system messages at the front, and with that
	// change what a provider has cached.
	pi.on("context", ({ messages }, ctx) => {
		for (const message of messages) if (OMS_ID in message) delete (message as Tagged)[OMS_ID];
		look(ctx);
	});
	pi.on("tool_execution_start", (event) => {
		tools.set(event.toolCallId, { name: event.toolName, args: event.args });
		self.rev++;
	});
	pi.on("tool_execution_end", (event) => {
		tools.delete(event.toolCallId);
		self.rev++;
	});
	pi.on("agent_settled", (_event, ctx) => {
		look(ctx, true);
		running = false;
		live = undefined;
		tools.clear();
		self.rev++;
	});
	pi.on("ui_prompt_start", (event) => {
		// The Agent Hub that the user opened asks nothing.
		if (event.kind !== "custom") asks = { kind: event.kind, title: cut(event.title ?? "", KIB).text };
	});
	pi.on("ui_prompt_end", () => {
		asks = null;
	});
}
