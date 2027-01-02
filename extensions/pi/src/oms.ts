// Pi tools, commands and status for the OMS core. Nothing runs until a tool
// or command needs it, and no policy is decided here.
import { createHash } from "node:crypto";
import { type AgentToolResult, defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Text } from "@earendil-works/pi-tui";
import { Type } from "typebox";
import { changes } from "./changes.ts";
import { chat, chatBoot, idleCompaction } from "./chat.ts";
import { address as peerAddress, sessions } from "./sessions.ts";
import { update } from "./compact.ts";
import { type Approval, Consent, denied, Questions, type SessionGuard } from "./consent.ts";
import { accountSnapshot, Core, type CoreOptions, kept as keptNotice, lasting, onUpgrade, replaced, terminals } from "./core.ts";
import * as format from "./format.ts";
import type { Hub, Revision, Tab } from "./hub.ts";
import { goals } from "./goal.ts";
import { command, jobs, within } from "./jobs.ts";
import { AGENT_ACTIONS, type GroupReport, HUDS, isLive, type Notice, PROFILES, PROTOCOL_VERSION, ROUTE_PREFERENCES, type RouteRequirements, type Run, type RunRequest, undecided, VERDICTS, type Verdict } from "./protocol.ts";
import { Hud, type HudHeight, type HudMode } from "./hud.ts";
import { installFooter } from "./footer.ts";
import { allowed, describe, guard, inspect } from "./main.ts";
import { handoff } from "./handoff.ts";
import { meter, showsProgress } from "./usage.ts";
import { memory } from "./memory.ts";
import { type Deferred, deliveries, nextPrompt, ticket, waits } from "./notify.ts";
import { schedules, TOGETHER_MS } from "./schedule.ts";
import { bridge, changedFiles, later, priceTable, status } from "./status.ts";

/** A plain JSON Schema enum, which every model provider accepts. */
const choice = <T extends string>(values: readonly T[]) => Type.Unsafe<T>({ type: "string", enum: values });

// These tools are deferred. Show the actual wire fields when discovered;
// the core still validates combinations, route identity and admission.
const requirementsSchema = Type.Optional(Type.Object({
	preference: Type.Optional(choice(ROUTE_PREFERENCES)),
	task_kind: Type.Optional(Type.String({ description: "Omit unless matching history. Category [A-Za-z][A-Za-z0-9_-]{0,31}; never task text." })),
	route_id: Type.Optional(Type.String({ description: "Only from a route preview" })),
}, { additionalProperties: false }));

/** One page of a report or transcript for the model. */
const PAGE = 24_000;

/** Maximum parent entries inspected to prove recent anchors without scanning the whole branch. */
const ANCHOR_SUFFIX = 512;

/**
 * What a session leaves to the next one in this Pi process while agents still
 * work. Pi replaces the extension on /new, /resume, /fork and /reload.
 */
interface Kept {
	core: Core;
	/** What the core spoke when it started; a core of an older extension never says. */
	protocol: number | undefined;
	live: Map<string, Run>;
	/** Shared, as a late start reply can reach the session that left. An older version has a map. */
	background: Set<string> | Map<string, unknown>;
	/** Groups whose end is reported by a message. */
	groups: Set<string>;
	/** The sessions that took over runs of another one. */
	owners: Map<string, string>;
	/** Pi entry at which pending work was requested. */
	anchors?: Map<string, string>;
	/** What happened between the two, for the next listener. */
	missed: ((listener: CoreOptions) => void)[];
}
/** The height in `/oms hud height auto|N`, if it is one: the same as `[hud] height` takes. */
function heightIn(args: string): HudHeight | undefined {
	const word = args.trim().split(/\s+/)[2] ?? "";
	if (word === "auto") return "auto";
	const rows = /^\d+$/.test(word) ? Number(word) : 0;
	return rows >= 2 && rows <= 60 ? rows : undefined;
}

/** Characters of one message about ended runs. Only many at once, after a time without a listener, come near it. */
const TOLD = 40_000;

const KEPT: unique symbol = lasting("kept") as never;
/** What the user switched, until Pi quits. Pi builds the extension anew for each session. */
const CHOSEN: unique symbol = lasting("chosen") as never;
const shelf = globalThis as {
	[KEPT]?: Kept;
	[CHOSEN]?: { deferred?: Deferred[]; limited?: boolean; footer?: boolean; hud?: HudMode; height?: HudHeight; accounts?: Record<string, string>; approvals?: Map<string, Approval>; told?: Set<string> };
};

/** A call that can follow a result: the tool and its arguments. */
interface Next {
	tool: string;
	args: Record<string, unknown>;
	why: string;
}

/** A call that waits for a run: what it does with news of it, and with its end. */
interface Waiter {
	heard(activity: string, resumeAt: number | null): void;
	resolve(run: Run): void;
	reject(error: Error): void;
}

/** The text is what the model reads; `details` stay with Pi's session and its clients. */
const text = (body: string, run?: Run, next: Next[] = []): AgentToolResult<{ id?: string; state?: string; next_actions?: Next[]; run?: Run }> => ({
	content: [{ type: "text", text: body }],
	details: run ? { id: run.id, state: run.status, next_actions: next, run } : next.length ? { next_actions: next } : {},
});

export default function oms(pi: ExtensionAPI): void {
	const kept = shelf[KEPT];
	// A reload must never abandon a live worker or its pending delivery.
	const connectedOnly = !kept && process.env.OMS_PI_CONNECTED === "1";
	let context: ExtensionContext | undefined;
	let skew: string | undefined;
	const warn = (text: string) => (context ? context.ui.notify(text, "warning") : (skew = text));
	const listener: CoreOptions = {
		onNotice: connectedOnly ? () => {} : receive,
		onLost: connectedOnly ? warn : lost,
		onSkew: warn,
		onRecovered: (count) => warn(`${count} agent run(s) of an earlier session were interrupted; ${connectedOnly ? "check OMS runs" : "/oms agents lists them"}.`),
	};
	const core = kept?.core ?? new Core(listener);
	const usage = meter(pi, core);
	if (connectedOnly) {
		pi.on("session_start", (_, ctx) => { context = ctx; });
		pi.on("session_shutdown", () => { context = undefined; return core.close(); });
		chat(pi, core, { session: () => context?.sessionManager.getSessionId(), barred: guard(pi, core), busy: () => false, connectedOnly });
		return;
	}
	delete shelf[KEPT];
	const live = kept?.live ?? new Map<string, Run>();
	/** Runs whose end is reported by a message, removed when that is sent. */
	const background = kept?.background instanceof Set ? kept.background : new Set(kept?.background.keys());
	const groups = kept?.groups ?? new Set<string>();
	/** Ended runs that wait for others to share their message. */
	const ready = new Map<string, Run>();
	let soon: NodeJS.Timeout | undefined;
	/** Ended groups that wait for the end of a step, as `ready` runs do. */
	const reports: ReturnType<typeof groupMessage>[] = [];
	/** Whether a turn goes on. Not `isIdle`, which also says no while a compaction runs and no turn's end follows. */
	let working = false;
	/** When the user stopped the last turn, in seconds, until the next one. */
	let halted = 0;
	const owners = kept?.owners ?? new Map<string, string>();
	const owner = (run: Run) => owners.get(run.id) ?? run.session;
	const anchors = kept?.anchors ?? new Map<string, string>();
	const away = new Set<string>();
	// A start reply can arrive after a tree switch. Bind it to the entry at
	// invocation, and catch up if the switch happened before we knew the id.
	// What another branch began is told where it was asked for last.
	function anchor(id: string, leaf: string | null): void {
		if (!leaf || (anchors.has(id) && !away.has(id))) return;
		away.delete(id);
		anchors.set(id, leaf);
		if (context && context.sessionManager.getLeafId?.() !== leaf) branch(context);
	}
	function anchorsInSuffix(ctx: ExtensionContext): boolean {
		const session = ctx.sessionManager;
		const head = session.getLeafEntry?.();
		if (!head || !session.getEntry || head.id !== session.getLeafId?.() || anchors.size > ANCHOR_SUFFIX) return false;
		const needed = new Set(anchors.values());
		let entry: typeof head | undefined = head;
		for (let i = 0; entry; i++) {
			needed.delete(entry.id);
			if (!needed.size) return true;
			if (i + 1 >= ANCHOR_SUFFIX || !entry.parentId) return false;
			const parent = session.getEntry(entry.parentId);
			if (parent?.id !== entry.parentId) return false;
			entry = parent;
		}
		return false;
	}
	function branch(ctx: ExtensionContext): void {
		away.clear();
		if (!anchors.size || anchorsInSuffix(ctx)) return;
		// A partial suffix is not proof. Check the original anchors against Pi's branch.
		const missing = new Set(anchors.values());
		const path = ctx.sessionManager.getBranch();
		for (let i = path.length - 1; i >= 0; i--) {
			const entry = path[i];
			if (entry) missing.delete(entry.id);
			if (!missing.size) return;
		}
		for (const [id, leaf] of anchors) if (missing.has(leaf)) away.add(id);
	}
	function offBranch(id: string): boolean {
		anchors.delete(id);
		if (!away.delete(id)) return false;
		context?.ui.notify(`Result ${id} belongs to another branch. It remains available in OMS.`, "info");
		return true;
	}
	/** News that came while no session could take it. */
	const missed = kept?.missed ?? [];
	/** The latest ended runs: a quick one can end before its start is handled. */
	const ended = new Map<string, Run>();
	const stoppingJobs = new Map<string, (run: Run) => void>();
	// A queued run can park before its start reply, without ever starting a provider.
	const earlyReset = new Map<string, Required<Pick<Run, "activity" | "resume_at" | "status" | "seq">>>();
	/** The calls that wait now, for each run whose end the core was asked for. Several can wait for one run, and leave apart. */
	const waiters = new Map<string, Set<Waiter>>();
	// Retire the dialog before any shutdown hook can wait.
	let hub: Hub | undefined;
	let departing = false;
	let generation = 0;
	const questions = new Questions();
	pi.on("session_shutdown", () => {
		departing = true;
		generation++;
		questions.clear();
		hub?.dispose();
	});
	const activeSession = () => departing ? undefined : context?.sessionManager.getSessionId();
	const sessionGuard: SessionGuard = (session, signal) => {
		const mine = generation;
		return () => {
			signal?.throwIfAborted();
			if (!session || mine !== generation || session !== activeSession()) throw new Error("Session changed; the request was stopped.");
		};
	};
	const chosen = (shelf[CHOSEN] ??= {});
	/** The account to use instead of a provider's own login. */
	const accounts = (chosen.accounts ??= {});
	const defer = nextPrompt(pi, (chosen.deferred ??= []));

	const inbox = deliveries(pi, core, (id) => background.has(id) || groups.has(id) || ready.has(id) || reports.some((r) => r.details.group.id === id));
	let told = false;
	// A core of another protocol, kept over /reload, only finishes what it has.
	const stale = !!kept && kept.protocol !== PROTOCOL_VERSION;
	const consent = new Consent((chosen.approvals ??= new Map()), {
		session: activeSession,
		minutes: () => core.approval(),
		withdraw: (session, account) => void core.call("agent.withdraw", { session, account }).catch(() => {}),
	}, questions);
	pi.on("input", (event) => {
		if (event.source !== "extension") consent.heard();
	});
	const older = kept && !stale ? keptNotice(kept.core.revision) : undefined;
	if (older) warn(older);

	function hold(): void {
		// What has ended but was not told yet is news for the next one too.
		clearTimeout(soon);
		soon = undefined;
		for (const run of ready.values()) {
			ended.delete(run.id);
			live.set(run.id, run);
			background.add(run.id);
			missed.push((next) => next.onNotice({ method: "agent.finished", params: { run } }));
		}
		ready.clear();
		notes.clear();
		looks.clear();
		core.attach({
			onNotice: (notice) => missed.push((next) => next.onNotice(notice)),
			onLost: (reason) => missed.push((next) => next.onLost(reason)),
			onSkew: (text) => missed.push((next) => next.onSkew?.(text)),
			onRecovered: () => {},
		});
	}
	function release(): void {
		// A session that has ended leaves the news to the next one.
		if (!context) return;
		core.attach(listener);
		for (const tell of missed.splice(0)) tell(listener);
	}

	const barred = guard(pi, core);
	const hud = new Hud(
		{
			core,
			runs: () => [...ended.values(), ...live.values()].filter(ours),
			accounts: () => Object.values(accounts),
			approvals: () => consent.describe(),
			goal: () => goal.line(),
			replaced: () => replaced(),
		},
		chosen.hud ?? "auto",
	);
	hud.listen(pi);

	/** Runs of this session; others can be live after /new. */
	function ours(run: Run): boolean {
		return isLive(run) || owner(run) === context?.sessionManager.getSessionId();
	}

	/** The line about Pi's own model for the Hub. */
	async function mainLine(ctx: ExtensionContext): Promise<{ text: string; ok: boolean } | undefined> {
		const main = inspect(ctx);
		if (!main) return undefined;
		const ok = allowed(main, await core.policy());
		return { text: `main ${describe(main)}${ok ? "" : "; OMS does not send to it"}`, ok };
	}

	function refresh(): void {
		// One place is enough.
		if (!hud.shown) context?.ui.setStatus("oms", format.footer([...live.values()]));
		hud.paint();
		void hub?.load();
	}

	function receive(notice: Notice): void {
		if (notice.method === "schedule.fired") return scheduling.fired(notice.params, context);
		if (notice.method === "agent.progress") {
			const { id, activity, status, seq, resume_at = null } = notice.params;
			// A terminal reply can overtake progress while agent.wait is still pending.
			if (ended.has(id)) return;
			const run = live.get(id);
			const current = run ?? earlyReset.get(id);
			if (seq !== undefined && current) {
				if (seq < (current.seq ?? 0)) return;
				if (seq === current.seq && current.resume_at && !resume_at && status === "waiting") return;
			}
			if (run) Object.assign(run, { activity, resume_at }, status && { status }, seq && { seq });
			else if (resume_at && status && seq !== undefined) {
				earlyReset.set(id, { activity, resume_at, status, seq });
				const oldest = earlyReset.keys().next().value;
				if (earlyReset.size > 64 && oldest) earlyReset.delete(oldest);
			} else earlyReset.delete(id);
			for (const waiter of waiters.get(id) ?? []) waiter.heard(format.clean(activity), resume_at);
			// The hub has its own clock while something runs.
			if (hud.shown) hud.paint();
			else context?.ui.setStatus("oms", format.footer([...live.values()]));
			return;
		}
		if (notice.method === "agent.group_finished") return gone(notice.params);
		const { run } = notice.params;
		if (isLive(run)) track(run, true);
		else {
			rememberEnd(run);
			if (context && !away.has(run.id) && owner(run) === context.sessionManager.getSessionId()) {
				const { ui } = context;
				waits(run, { told: (chosen.told ??= new Set()), notify: (text, level) => ui.notify(text, level), watching: (id) => hub?.watching(id) ?? false });
			}
			deliver(run);
			void hud.limits();
			hud.touched();
		}
		refresh();
	}

	/** A group whose end a message reports, once. */
	function gone(report: GroupReport): void {
		const { group } = report;
		if (!groups.delete(group.id) || offBranch(group.id) || group.status === "cancelled") return;
		if (group.session !== context?.sessionManager.getSessionId()) {
			context?.ui.notify(`Group ${group.id} of another session ended. oms_team result shows it.`, "info");
			return;
		}
		const result = groupMessage(report);
		if (goal.limited()) {
			defer(context, result);
			context.ui.notify(`Group ${group.id} ended. Model limit: result held for the next turn.`, "warning");
			return;
		}
		if (working) reports.push(result);
		else pi.sendMessage(result, { deliverAs: "steer", triggerTurn: true });
	}
	const groupMessage = (report: GroupReport) => ({ customType: "oms-result", content: format.group(report), display: true, details: { group: report.group } });

	function fresh(): void {
		if (!stale) return;
		const why = "OMS was updated. Agents and background commands that still run finish on the old version; type /reload once they have finished, then start new ones.";
		if (!told) context?.ui.notify(why, "warning");
		told = true;
		throw new Error(why);
	}

	async function start(request: RunRequest): Promise<{ run: Run; duplicate: boolean }> {
		fresh();
		const reply = await core.call("agent.run", request);
		track(reply.run);
		return reply;
	}

	function rememberEnd(run: Run): void {
		earlyReset.delete(run.id);
		live.delete(run.id);
		ended.set(run.id, run);
		stoppingJobs.get(run.id)?.(run);
		const [oldest] = ended.keys();
		if (ended.size > 50 && oldest) ended.delete(oldest);
	}

	/** Start notices and replies race. A terminal snapshot can precede its final journal entry. */
	function track(run: Run, started = false): void {
		if (ended.has(run.id)) return;
		if (!isLive(run)) {
			rememberEnd(run);
			refresh();
			return;
		}
		const current = live.get(run.id);
		if (current) {
			const delta = (run.seq ?? 0) - (current.seq ?? 0);
			// Parking while waiting and starting another attempt can both reuse a sequence.
			// At a tie keep a reset; otherwise accept a new start but not a late reply.
			if (delta < 0 || (delta === 0 && (current.resume_at || (!started && !run.resume_at)))) return;
		}
		const reset = earlyReset.get(run.id);
		earlyReset.delete(run.id);
		if (reset && reset.seq >= (run.seq ?? 0)) Object.assign(run, reset);
		live.set(run.id, run);
		// A duplicate snapshot can reveal a reset before its older progress notice.
		if (run.resume_at) {
			for (const waiter of waiters.get(run.id) ?? []) waiter.heard(format.clean(run.activity ?? ""), run.resume_at);
		}
		if (current?.resume_at || run.resume_at) refresh();
	}

	/** Keep one non-cancellable wait RPC per run. A shared Promise.race would retain a reaction for every aborted join until the run ends. */
	function waitingFor(id: string): Set<Waiter> {
		const shared = waiters.get(id);
		if (shared) return shared;
		const calls = new Set<Waiter>();
		waiters.set(id, calls);
		const tell = (end: (waiter: Waiter) => void) => {
			waiters.delete(id);
			calls.forEach(end);
		};
		core.call("agent.wait", { id }).then(
			({ run }) => tell((waiter) => waiter.resolve(run)),
			(error: Error) => tell((waiter) => waiter.reject(error)),
		);
		return calls;
	}

	/** Tells who aborted a call, or stopped a goal's check, what the cancel could not do. The run's own end does not say it: one that stops here can start again. */
	function unconfirmed(ctx: ExtensionContext, leaf = ctx.sessionManager.getLeafId?.() ?? null): (id: string, error: Error) => void {
		const current = sessionGuard(ctx.sessionManager.getSessionId());
		return (id, error) => {
			// A late reply is no news for another session or branch, and the context of a session that left must not be used.
			try { current(); } catch { return; }
			if (leaf && !ctx.sessionManager.getBranch().some((entry) => entry.id === leaf)) return;
			// Cut by length: characters without a width pass any limit in columns. What to do is at the end.
			const said = format.flat(error.message.replace(/\p{Default_Ignorable_Code_Point}/gu, ""));
			const why = said.length > 600 ? `${said.slice(0, 300)}…${said.slice(-299)}`.toWellFormed() : said;
			ctx.ui.notify(`Could not confirm the cancel of ${id}: ${why}. /oms agents shows what still runs.`, "warning");
		};
	}

	/** The files of a job's repository when it began, to say at its end what changed meanwhile. */
	const trees = new Map<string, string>();
	/** What OMS adds to a result, by run, and the looks that may add it. */
	const notes = new Map<string, string>();
	const looks = new Map<string, Promise<void>>();
	jobs(
		pi,
		stale ? undefined : core,
		(run, tree, leaf) => {
			if (tree) trees.set(run.id, tree);
			track(run);
			announce(run.id, leaf);
		},
		() => [...live.values()].filter((run) => run.action === "job" && isLive(run)),
		usage.root,
	);

	/** Files of a job's repository that changed while it ran, by it or by other work. */
	async function during(run: Run, since: string): Promise<string | undefined> {
		const { files } = await core.call("workspace.changes", { cwd: run.cwd, since });
		if (!files.length) return undefined;
		return `[While it ran, files of its repository changed, by it or by other work: ${changedFiles(files, 8)}. Its result may not reflect them.]`;
	}

	/** A live instruction can fall back to a follow-up if unsupported, not if refused. */
	async function tell(
		{ continue_run: id, action, task, mode, provider, model, effort, profile, requirements, base, verify, acceptance, timeout_secs, session }: RunRequest,
		call: string,
	): Promise<string | undefined> {
		const target = live.get(id ?? "");
		// Steering carries text only. A review needs a fresh diff, even when the first run was a review too.
		if (stale || !target || action !== target.action || action === "review" || (mode && mode !== target.mode)) return undefined;
		if ([provider, model, effort, profile, requirements, base, verify, acceptance, timeout_secs].some((value) => value !== undefined)) return undefined;
		// Pi's id of a call can be longer than a key may be, and two can differ in their last characters only.
		const key = createHash("sha256").update(call).digest("hex");
		const { run, delivery, why } = await core.call("agent.steer", { id: target.id, text: task, key, session });
		if (delivery === "unsupported") return undefined;
		const receipt = {
			queued: `Queued for ${run.id}, which has not started: its prompt will carry it.`,
			in_prompt: `${run.id} has it in its prompt, written when it started.`,
			sent: `Sent to ${run.id}, which has not confirmed reading it yet. It reads it after its current step; whether it did shows in its result.`,
			acknowledged: `${run.id} acknowledged it: its CLI took it in for a turn. Whether the work used it shows in its result.`,
			rejected: undefined,
		}[delivery];
		if (!receipt) throw new Error(why ?? `No delivery confirmed for ${run.id}; no follow-up started.`);
		return receipt;
	}

	function announce(id: string, leaf: string | null): void {
		anchor(id, leaf);
		background.add(id);
		const run = ended.get(id);
		if (run) deliver(run);
	}

	function deliver(run: Run): void {
		const tree = trees.get(run.id);
		trees.delete(run.id);
		if (!background.delete(run.id)) return;
		// Asked for in a session that is not open any more.
		if (owner(run) !== context?.sessionManager.getSessionId()) {
			forget(run.id);
			context?.ui.notify(`${run.action === "job" ? "Job" : "Agent"} ${run.id} of another session ended: ${run.status}. /oms agents shows its report.`, "info");
			return;
		}
		if (run.status === "cancelled") return void offBranch(run.id);
		ready.set(run.id, run);
		if (tree) {
			// A slow look must not hold the result back for long.
			const late = new Promise<void>((done) => setTimeout(done, 2000).unref());
			const { before, after } = run.workspace_observation ?? {};
			const same = tree === before?.tree && tree === after?.tree;
			const look = (same ? Promise.resolve(undefined) : during(run, tree)).then((note) => void (note && ready.has(run.id) && notes.set(run.id, note)), () => {});
			looks.set(run.id, Promise.race([look, late]));
		}
		soon ??= setTimeout(due, TOGETHER_MS).unref();
	}

	/** The regular end of a wait for company: with what the looks found, unless the session went first. */
	function due(): void {
		const timer = soon;
		void Promise.all(looks.values()).then(() => {
			if (soon !== timer) return;
			soon = undefined;
			if (!working) flush();
		});
	}

	/**
	 * The end of a step of the model, where Pi waits for this before it reads its queue. Pi takes one
	 * message a step from it, so OMS adds one at most: what the user typed is never behind a row of results.
	 */
	pi.on("turn_end", ({ message }, ctx) => {
		// After an error or an abort Pi reads no queue, and Escape empties it.
		if (ctx.signal?.aborted) return;
		if (message.role === "assistant" && (message.stopReason === "error" || message.stopReason === "aborted")) return;
		if (ready.size && !soon) return flush();
		const report = reports.shift();
		if (report) pi.sendMessage(report, { deliverAs: "steer", triggerTurn: true });
	});
	pi.on("agent_start", () => {
		working = true;
		halted = 0;
	});

	/** What no end of a step took: a turn that failed is followed by one that reads it, one the user stopped is not. */
	function rest(stopped: boolean): void {
		for (const report of reports.splice(0)) {
			if (stopped || goal.limited()) defer(context, report);
			else pi.sendMessage(report, { deliverAs: "steer", triggerTurn: true });
		}
		halted = stopped ? Date.now() / 1000 : 0;
		if (ready.size && !soon) flush();
	}

	/** A session that is being left gets them without a turn. */
	function flush(leaving = false): void {
		clearTimeout(soon);
		soon = undefined;
		const all = [...ready.values()].filter((run) => {
			if (!offBranch(run.id)) return true;
			forget(run.id);
			return false;
		});
		ready.clear();
		if (!all.length) return;
		// Also of one that OMS heard of, or was still looking at, only after the turn it ended in.
		const stopped = all.every((run) => (run.finished_at ?? Infinity) <= halted);
		const result = message(all);
		for (const run of all) forget(run.id);
		if (!leaving && (stopped || goal.limited())) {
			defer(context, result);
			context?.ui.notify(`${stopped ? "You stopped the turn" : "Model limit"}: ${all.map((run) => `${run.id} ${run.status}`).join(", ")}. Held for the next turn.`, "warning");
			return;
		}
		pi.sendMessage(result, leaving ? { triggerTurn: false } : { deliverAs: "steer", triggerTurn: true });
	}

	/** The model has read how this run ended, so no message needs to tell it. A session that takes over has not. */
	function known(run: Run): void {
		if (isLive(run) || passing.waiting) return;
		if (run.remote && !run.remote.results?.length) scheduling.known(run.id);
		// A terminal wait or result can arrive before the end notice. A new
		// instruction after that reply is an explicit continuation, not queued.
		if (live.has(run.id)) rememberEnd(run);
		background.delete(run.id);
		ready.delete(run.id);
		forget(run.id);
	}
	function forget(id: string): void {
		anchors.delete(id);
		away.delete(id);
		notes.delete(id);
		looks.delete(id);
	}

	const message = (runs: Run[]) => {
		const told = new Map(runs.map((run) => [run, [format.report(run), notes.get(run.id)].filter(Boolean).join("\n")]));
		// Reserve every header. An oversized result costs only its header, not
		// the space that could save another result lookup and model turn.
		const header = (full: string) => full.split("\n", 1)[0]!;
		let room = TOLD;
		for (const full of told.values()) room -= header(full).length + 2;
		let short = 0;
		// Failures have the first claim on the room. The first line of the others says which run it was and how it ended.
		for (const run of [...runs].sort((a, b) => Number(a.status === "succeeded") - Number(b.status === "succeeded"))) {
			const full = told.get(run)!;
			const first = header(full);
			const extra = full.length - first.length;
			if (extra <= room) room -= extra;
			else {
				short++;
				told.set(run, first);
			}
		}
		const more = short ? [`${short} of these ${runs.length} only by their first line; oms_agents result with the id reads one.`] : [];
		return { customType: "oms-result", content: [...more, ...told.values()].join("\n\n"), display: true, details: { runs } };
	};

	function lost(reason: string): void {
		context?.ui.notify(`${reason}. Its running agents and commands are stopped; the next call starts a new core.`, "warning");
		// Reconnect now to stop orphaned workers. Initialization already
		// scans the store; read a setting from its reply, not another list.
		if (live.size) void core.policy();
		if (groups.size) context?.ui.notify(`Groups ${[...groups].join(", ")} end without a message; oms_team result shows what they did.`, "warning");
		groups.clear();
		for (const run of live.values()) {
			const error = { kind: "interrupted", message: "the OMS core stopped" };
			deliver({ ...run, status: "interrupted", error, finished_at: Date.now() / 1000 });
		}
		live.clear();
		earlyReset.clear();
		refresh();
	}

	// Delegate uses this hint for plan affinity. Review and verify use it for
	// vendor diversity, independent of who pays for the main model.
	const base = (ctx: ExtensionContext, action: RunRequest["action"]) => ({
		request_root: usage.root(),
		cwd: ctx.cwd,
		session: ctx.sessionManager.getSessionId(),
		accounts: Object.values(accounts),
		...(ctx.model && (action !== "delegate" || inspect(ctx)?.billing === "verified_subscription")
			? { main_provider: `${ctx.model.provider}/${ctx.model.id}` } : {}),
	});

	/** What to call next about a run, for clients that read `details`; the model reads the same in the text. */
	function next(run: Run): Next[] {
		if (isLive(run)) return [{ tool: "oms_agents", args: { action: "cancel", id: run.id }, why: "stop it" }];
		const steps: Next[] = [];
		if (undecided(run) && run.root) steps.push({ tool: "oms_changes", args: { id: run.id }, why: "inspect its patch" });
		if (run.action !== "job" && !run.verdict) steps.push({ tool: "oms_agents", args: { action: "result", id: run.id }, why: "record your verdict" });
		return steps;
	}
	const reply = (body: string, run?: Run, steps = run ? next(run) : []) => text(body, run, steps);

	const effortSchema = Type.Optional(Type.String({
		description: "Choose per task, not model tier: low for mechanical checks, high for ambiguous or risky reasoning. Reassess after findings. Omit if unsure.",
	}));
	const agentsTool = defineTool({
		name: "oms_agents",
		label: "OMS agents",
		description:
			"Delegate a whole change.\nTask = goal, paths and limits; write + acceptance + verify. Inspect handoff and diff; reuse id + only the correction. Action verify is independent. fast: lookup; deep: risky work. Review: uncommitted. Remote result: timeout_minutes waits for change.",
		promptGuidelines: ["Check results. Omit provider unless named."],
		parameters: Type.Object({
			action: choice(AGENT_ACTIONS),
			task: Type.Optional(Type.String()),
			id: Type.Optional(Type.String()),
			reply_to: Type.Optional(Type.String()),
			provider: Type.Optional(
				Type.String({ description: "Paid only on request" }),
			),
			model: Type.Optional(Type.String({ description: "Needs provider" })),
			effort: effortSchema,
			profile: Type.Optional(choice(PROFILES)),
			requirements: requirementsSchema,
			write: Type.Optional(Type.Boolean({ description: "Return a patch" })),
			acceptance: Type.Optional(Type.String({ description: "Testable completion criteria; delegate with write and verify. Corrections inherit both." })),
			verify: Type.Optional(Type.String({ description: "Offline check of the patch" })),
			background: Type.Optional(Type.Boolean()),
			base: Type.Optional(Type.String({ description: "review: commit, branch, A..B, A...B" })),
			timeout_minutes: Type.Optional(Type.Number({ minimum: 1 })),
			files: Type.Optional(Type.Integer({ minimum: 1, description: "result only: review file page, not a count" })),
			transcript: Type.Optional(Type.Boolean()),
			offset: Type.Optional(Type.Number({ minimum: 0 })),
			verdict: Type.Optional(choice(VERDICTS)),
		}),
		executionMode: "parallel",
		async execute(call, params, signal, onUpdate, ctx) {
			// Field by field: Pi lets arguments pass that the schema does not offer.
			const { action, task, id, provider, model, effort, profile, requirements, base: since } = params;
			const { write, verify, acceptance, background: detached, timeout_minutes } = params;
			if (acceptance !== undefined && action !== "delegate") throw new Error("Give acceptance with delegate.");
			signal?.throwIfAborted();
			if (params.files !== undefined && (action !== "result" || params.transcript || params.offset !== undefined || params.verdict)) throw new Error("Omit files unless paging a review: action=result, id, files=page.");
			if (action === "result" || action === "cancel") {
				if (!id) throw new Error(`${action} needs id, the run's id from an earlier call or from oms_status.`);
				if (action === "cancel") return cancel(id);
				if (id.startsWith("m") && timeout_minutes !== undefined) {
					const waiting = core.call("agent.wait", { id, until: "change", timeout_secs: Math.round(timeout_minutes * 60) });
					// Stopping this tool never asks the remote device to stop work.
					const { promise, reject } = Promise.withResolvers<never>();
					const stop = () => reject(signal?.reason);
					signal?.addEventListener("abort", stop, { once: true });
					try {
						const { run, wait } = await Promise.race([waiting, promise]);
						if (!wait) throw new Error("Update OMS for remote waits.");
						if (wait !== "ended") return reply(`Remote wait ${wait}. ${format.line(run)}`, run);
					} finally {
						signal?.removeEventListener("abort", stop);
					}
				}
				return result(id, params);
			}
			if (!task) throw new Error(`${action} needs task: the goal, paths, constraints and what to report.`);
			const request: RunRequest = {
				...base(ctx, action),
				action,
				task,
				provider,
				model,
				effort,
				profile,
				...(requirements !== undefined ? { requirements } : {}),
				...(action === "verify" ? { of: id } : { continue_run: id, after_success: id && live.has(id) ? true : undefined }),
				base: since,
				mode: write === undefined ? undefined : write ? "write" : "read_only",
				...(verify !== undefined ? { verify } : {}),
				...(acceptance !== undefined ? { acceptance } : {}),
				...(timeout_minutes ? { timeout_secs: Math.round(timeout_minutes * 60) } : {}),
			};
			const leaf = ctx.sessionManager.getLeafId?.() ?? null;
			const failed = unconfirmed(ctx, leaf);
			if (params.reply_to !== undefined) {
				if (!id || !request.continue_run) throw new Error("An answer needs the worker's run id.");
				const current = sessionGuard(ctx.sessionManager.getSessionId(), signal);
				const { run } = await core.call("agent.get", { id });
				const q = run.notes?.question;
				if (!q || q.id !== params.reply_to) throw new Error("No such question from this worker.");
				request.reply_to = q.id;
				if (q.needs_user && !q.answered_by) {
					const message = `${format.quote(q.text, run)}\nProposed answer\n${format.clean(task)}`;
					const said = await consent.confirmed(ctx, current, `Send this answer to worker ${run.id}?`, message, signal);
					if (said !== "yes") throw new Error(denied(said, "the answer was not sent"));
					request.answer_confirmed = true;
				}
				current();
			}
			const told = request.reply_to ? undefined : await tell(request, call);
			if (told) return reply(told, live.get(id as string));
			request.request_root = await usage.beforeWorker(ctx, call, request.request_root);
			signal?.throwIfAborted();
			const receipt = await ticket(core, ctx, call, leaf, !!detached);
			const { run: started, duplicate } = await consent.start(ctx, request, (req) => start({ ...req, ...receipt }), signal);
			const run = ended.get(started.id) ?? live.get(started.id) ?? started;
			if (!isLive(run) && (!detached || duplicate)) {
				known(run);
				return reply(format.report(run), run);
			}
			// What it says when it has to wait for the run it follows up.
			const after = run.status === "waiting" && !run.resume_at && id ? ` It is queued: it goes on with that work once ${id} has succeeded, and does not start if ${id} fails. ${id}'s own result does not cover it.` : "";
			if (detached) {
				if (!duplicate || away.has(run.id)) announce(run.id, leaf);
				const note = duplicate ? "An identical run is already working" : "Started";
				const wait = run.activity ? `, ${run.activity}` : "";
				return reply(`${note}: ${run.id}${wait}.${after} Go on with other work; its result will arrive as a message.`, run);
			}
			const { promise, resolve, reject } = Promise.withResolvers<Run | number | undefined>();
			// An abort stops a run that this call started. One that it joined goes on for the call that did,
			// and this one returns at once: Pi waits for it, also after Escape.
			const stop = duplicate ? () => resolve(undefined) : () => void core.call("agent.cancel", { id: run.id }).catch((error: Error) => failed(run.id, error));
			signal?.addEventListener("abort", stop, { once: true });
			if (signal?.aborted) stop();
			const waiter: Waiter = {
				heard(activity, resumeAt) {
					onUpdate?.(text(activity, run));
					// One that waits for its plan to reset goes on in the background.
					if (resumeAt && !signal?.aborted) resolve(resumeAt);
				},
				resolve,
				reject,
			};
			const reset = !signal?.aborted && run.resume_at;
			const calls = reset || (duplicate && signal?.aborted) ? undefined : waitingFor(run.id).add(waiter);
			try {
				const done = reset || await promise;
				if (!done) return reply(`Stopped waiting for ${run.id} without cancelling it: an earlier call started it, and its result arrives as that call said.`, live.get(run.id) ?? run);
				if (typeof done === "number") {
					announce(run.id, leaf);
					return reply(`${run.id} waits for its plan to reset at ${format.clock(done)}; its result will arrive as a message. Go on with other work.`, live.get(run.id) ?? run);
				}
				// It may have joined one that an earlier call started in the background.
				known(done);
				return reply(format.report(done), done);
			} finally {
				calls?.delete(waiter);
				signal?.removeEventListener("abort", stop);
			}
		},
		renderCall: (args, theme) => {
			if (args.action === "result" || args.action === "cancel") return new Text(`${theme.bold(`oms ${args.action}`)} ${args.id ?? ""}`, 0, 0);
			const target = [args.provider, args.model, args.effort].filter(Boolean).join(" ") || "auto";
			const task = format.clean(args.task ?? "").split("\n", 1)[0] ?? "";
			return new Text(`${theme.bold(`oms ${args.action ?? ""}`)} ${target} ${theme.fg("muted", task)}`, 0, 0);
		},
		renderResult: (result, { expanded }) => {
			const [part] = result.content;
			const lines = (part?.type === "text" ? part.text : "").split("\n");
			const shown = expanded ? lines : lines.slice(0, 6);
			return new Text(shown.join("\n") + (lines.length > shown.length ? "\n…" : ""), 0, 0);
		},
	});

	pi.registerTool({ ...agentsTool, exposure: "deferred" });

	const teamActions = ["independent", "batch", "result", "cancel"] as const;
	const teamTool = defineTool({
		name: "oms_team",
		label: "OMS team",
		description:
			"Several agents for independent review or parallel work.\nPrefer one oms_agents run. " +
			"independent: the same question to each alone; omit accounts to auto-select two distinct providers, or name 2-5 (review: their review of the diff). " +
			"The result labels each answer by account and model, says which answers share a model, and lists where their findings differ by place; it never votes. " +
			"batch: a large change split into parts that write in parallel, each in its own copy; how many run at once follows free places and limits. " +
			"A part that fails for a reason outside its task runs once more. Patches that fit together become one patch for oms_changes, naming any part left out; conflicts are named and nothing is applied. " +
			"result, cancel: a group by its g… id. With background the result arrives as one message; never poll.",
		parameters: Type.Object({
			action: choice(teamActions),
			task: Type.Optional(Type.String({ description: "independent: the question. batch: the whole change, which every part sees" })),
			accounts: Type.Optional(Type.Array(Type.String(), { description: "independent: omit to auto-select two distinct providers, or name 2-5 accounts" })),
			review: Type.Optional(Type.Boolean({ description: "independent: review the uncommitted diff, or changes since base" })),
			base: Type.Optional(Type.String({ description: "review: commit, branch or A..B" })),
			parts: Type.Optional(
				Type.Array(
					Type.Object({
						task: Type.String({ description: "Goal, paths, constraints, what to report" }),
						scope: Type.Optional(Type.Array(Type.String(), { description: "Paths it may change; files changed outside keep it out of the combined patch" })),
						after: Type.Optional(Type.Array(Type.Number(), { description: "Numbers, from 1, of parts whose changes it builds on: it starts from them once they succeed" })),
					}),
					{ description: "batch: 2-12 independent parts" },
				),
			),
			provider: Type.Optional(Type.String({ description: "batch: one account for all parts; omit to let OMS choose" })),
			verify: Type.Optional(Type.String({ description: "batch: sandboxed check on each part and again on the combined patch" })),
			profile: Type.Optional(choice(PROFILES)),
			effort: effortSchema,
			requirements: requirementsSchema,
			timeout_minutes: Type.Optional(Type.Number({ minimum: 1 })),
			background: Type.Optional(Type.Boolean({ description: "Return now" })),
			id: Type.Optional(Type.String({ description: "Group. batch: retry it with the same request and parts, revising only corrections. Reuses unaffected successes." })),
		}),
		executionMode: "parallel",
		async execute(_call, params, signal, _onUpdate, ctx) {
			const { action, id } = params;
			if (action === "independent" || action === "batch") return together(ctx, _call, { ...params, action }, signal);
			if (!id?.startsWith("g")) throw new Error(`${action} needs id, a group's g… id; single runs go through oms_agents.`);
			return gathered(id, action === "cancel" ? { cancel: true } : {});
		},
	});

	/** Several runs from one call: independent answers, or the parts of a batch. */
	async function together(
		ctx: ExtensionContext,
		call: string,
		{ action, id: retry_of, task, accounts: named, review, parts, provider, verify, profile, effort, requirements, base: since, timeout_minutes, background: detached }: { action: "independent" | "batch"; id?: string; verify?: string; task?: string; accounts?: string[]; review?: boolean; parts?: { task: string; scope?: string[]; after?: number[] }[]; provider?: string; profile?: RunRequest["profile"]; effort?: string; requirements?: RouteRequirements; base?: string; timeout_minutes?: number; background?: boolean },
		signal?: AbortSignal,
	) {
		fresh();
		const request = {
			...base(ctx, action === "batch" ? "delegate" : "ask"),
			task: task ?? "",
			effort,
			profile,
			...(requirements !== undefined ? { requirements } : {}),
			...(timeout_minutes ? { timeout_secs: Math.round(timeout_minutes * 60) } : {}),
		};
		if (action === "independent" && !task && !review) throw new Error("independent needs task: the question each account answers.");
		const given = { id: retry_of, accounts: named, review, base: since, parts, provider, verify };
		const other = action === "independent" ? ["parts", "provider", "verify", "id"] : ["accounts", "review", "base"];
		const stray = other.filter((key) => {
			const value = given[key as keyof typeof given];
			return value !== undefined && value !== false && !(Array.isArray(value) && !value.length);
		});
		if (stray.length) throw new Error(`${action} takes no ${stray.join(", ")}.`);
		const leaf = ctx.sessionManager.getLeafId?.() ?? null;
		const failed = unconfirmed(ctx, leaf);
		request.request_root = await usage.beforeWorker(ctx, call, request.request_root);
		signal?.throwIfAborted();
		const receipt = await ticket(core, ctx, call, leaf, !!detached);
		const started =
			action === "independent"
				? await core.call("agent.independent", { ...receipt, request: { ...request, action: review ? "review" : "ask", base: since }, accounts: named ?? [] })
				: await core.call("agent.batch", { ...receipt, request: { ...request, action: "delegate", mode: "write", provider, verify }, tasks: parts ?? [], ...(retry_of !== undefined ? { retry_of } : {}) });
		const { id } = started.group;
		for (const run of started.runs) if (run.group === id) track(run);
		if (detached) {
			anchor(id, leaf);
			groups.add(id);
			// All of it may have been refused at once, before its end could be heard.
			if (started.group.status !== "running") gone(await core.call("agent.group", { id }));
			return text(`Started ${id} with ${started.group.parts.length} ${retry_of ? "parts including retained results" : "runs"}. Go on with other work; all their results arrive as one message.`);
		}
		const stop = () => void core.call("agent.group", { id, cancel: true }).catch((error: Error) => failed(id, error));
		signal?.addEventListener("abort", stop, { once: true });
		if (signal?.aborted) stop();
		try {
			return await gathered(id, { wait: true });
		} finally {
			signal?.removeEventListener("abort", stop);
		}
	}

	async function gathered(id: string, how: { wait?: boolean; cancel?: boolean }) {
		const report: GroupReport = await core.call("agent.group", { id, ...how });
		const content = format.group(report);
		if (report.group.status !== "running" && !passing.waiting) {
			if (groups.delete(id)) forget(id);
			// The end notice may already have moved this group to the turn queue.
			const pending = reports.findIndex(r => r.details.group.id === id);
			if (pending >= 0) reports.splice(pending, 1);
		}
		const batch = report.group.combined;
		const steps = batch?.patch ? [{ tool: "oms_changes", args: { id }, why: "inspect the combined patch" }] : [];
		return { ...text(content), details: { id, state: report.group.status, next_actions: steps } };
	}

	const { status: statusTool, machines: machinesTool } = status(pi, { core, owner, paid: consent, base, fresh, recent: usage.recent, boot: chatBoot });

	async function result(id: string, { files, transcript, offset, verdict }: { files?: number; transcript?: boolean; offset?: number; verdict?: Verdict }) {
		if (files !== undefined) {
			const { run, text: page, next_page: more } = await core.call("agent.result", { id, files });
			return reply(`${format.line(run)}\n${format.quote(page, run)}`, run, more === undefined ? [] : [{ tool: "oms_agents", args: { action: "result", id, files: more }, why: "next file page" }]);
		}
		const judged = verdict && await core.call("agent.verdict", { id, verdict });
		if (transcript) {
			// A log page neither fetches nor acknowledges the final report and its checks.
			const { run } = judged ?? await core.call("agent.get", { id });
			const { page, more } = await output(run, offset);
			return reply(`${format.line(run)}\n${page}`, run, more === undefined ? next(run) : [{ tool: "oms_agents", args: { action: "result", id, transcript: true, offset: more }, why: "the next part" }]);
		}
		if (judged && offset === undefined && judged.run.action !== "job" && judged.run.status === "succeeded" && !judged.run.error) {
			// A verdict receipt is not a read. Don't cancel a pending delivery or
			// replay up to PAGE characters of worker text to record a decision.
			const { run } = judged;
			const saved = reply(`${format.facts(run, "verdict")}\nVerdict: ${run.verdict}. Report and checks: oms_agents result id ${id}, offset 0.`, run);
			return { ...saved, details: { ...saved.details, verdict_only: true } };
		}
		const { run, text: full, workspace_comparison, checked_by } = await core.call("agent.result", { id, check_workspace: true });
		known(run);
		if (isLive(run)) {
			// Another session or branch than the one that is told has to ask.
			const comes = background.has(id) && !away.has(id) && owner(run) === activeSession();
			const how = comes ? "Its result will arrive as a message; do not ask again." : "Ask again later.";
			return reply(`${format.line(run)}\nStill working. ${how}`, run);
		}
		const from = offset ?? 0;
		const body = format.clean(full || run.summary);
		const rest = body.length - from - PAGE;
		const more = rest > 0 ? `\n[${rest} more characters; continue with offset ${from + PAGE}]` : "";
		const checks = (checked_by ?? []).map((c) => `${c.id} (${[c.provider, c.model].filter(Boolean).join(" ")}, ${c.status}${c.independence ? `; ${c.independence}` : ""})`);
		const comparison = [format.workspaceComparison(workspace_comparison), checks.length ? `Checked by ${checks.join(", ")}.` : ""].filter(Boolean).join("\n");
		const steps = rest > 0 ? [{ tool: "oms_agents", args: { action: "result", id, offset: from + PAGE }, why: "the next page" }, ...next(run)] : next(run);
		// Keep failures, job freshness and model mismatches visible on every page.
		const continuation = from > 0 && run.mode === "read_only" && run.action !== "job" && run.status === "succeeded"
			&& !run.error && !run.served_mismatch && !run.verified && !run.verify_pending && !run.patch && !run.kept;
		// format.line also includes the worker's summary. Keep worker text inside quote().
		const header = continuation ? `[${run.id} · ${run.action} · ${format.who(run)} · ${run.status}] · details: offset 0` : format.facts(run);
		const receipt = judged ? `\nVerdict: ${run.verdict}.` : "";
		return reply(`${header}${receipt}${comparison ? `\n${comparison}` : ""}\n${format.quote(body.slice(from, from + PAGE), run)}${more}`, run, steps);
	}

	/** A part of a transcript; offsets are bytes, as the core counts them. */
	async function output(run: Run, offset?: number): Promise<{ page: string; more?: number }> {
		const { text: page, next: after } = await core.call("agent.output", { id: run.id, ...(offset === undefined ? {} : { offset }) });
		if (offset === undefined) return { page: `${format.quote(page.slice(-PAGE), run)}\n[the end so far; offset 0 is the beginning]` };
		if (!page) return { page: "[nothing after this offset]" };
		return { page: `${format.quote(page, run)}\n[continue with offset ${after}]`, more: after };
	}

	async function cancel(id: string) {
		const { run } = await core.call("agent.cancel", { id });
		if (!isLive(run)) return reply(`${id} had already ended: ${run.status}.`, run, []);
		// Cancelled jobs produce no result message. Give the existing end
		// notice a short chance to confirm the stop, without another RPC.
		if (run.action === "job") {
			let final = ended.get(id);
			if (!final && background.has(id) && !stoppingJobs.has(id) && stoppingJobs.size < 32) {
				const { promise, resolve } = Promise.withResolvers<Run>();
				stoppingJobs.set(id, resolve);
				final = await within(500, promise);
				stoppingJobs.delete(id);
			}
			if (final?.status === "cancelled") return reply(`Cancelled ${id}.`, final, []);
			if (final) return reply(`${id} ended: ${final.status}.`, final, []);
		}
		return reply(`Cancelling ${id}.`, run, []);
	}

	function onBranch(session: string): Run[] {
		return [...live.values()].filter((r) => owner(r) === session && !away.has(r.id));
	}

	// On an already necessary next turn, show what can be reconsidered. Never
	// request a turn, include worker text or ask for another status poll here.
	let progressRoot: string | undefined;
	let lastUpdate: string | undefined;
	let updates = 0;
	function reset() {
		progressRoot = usage.root();
		lastUpdate = undefined;
		updates = 0;
	}
	pi.on("session_tree", reset);
	pi.on("before_agent_start", ({ messageType }) => {
		if (messageType === "user") reset();
	});
	pi.on("turn_end", (event, ctx) => {
		if (!showsProgress(event) || ctx.signal?.aborted) return;
		if (progressRoot !== usage.root()) reset(); // queued follow-up
		if (updates >= 6) return;
		const running = onBranch(ctx.sessionManager.getSessionId());
		const budget = usage.budget();
		if (!budget && !running.length) return;
		const names = running.slice(0, 6).map((r) => `${r.id} ${r.action} ${r.status}`);
		const active = names.length ? ` Running here: ${names.join(", ")}${running.length > names.length ? "…" : ""}.` : "";
		const content = `Agent update.${active}${budget ? " " + budget : ""}`;
		if (lastUpdate === content) return;
		lastUpdate = content;
		updates++;
		return {
			entries: [...event.entries, {
				type: "custom_message", customType: "oms-progress", display: false,
				content,
			}],
		};
	});

	// At session_start Pi has not written the brief yet. Bind incoming work
	// to that user entry once it exists, before tree navigation resumes.
	const incoming: string[] = [];
	pi.on("agent_end", (_event, ctx) => {
		if (!incoming.length) return;
		const brief = ctx.sessionManager.getBranch().find((e) => e.type === "message" && e.message.role === "user");
		for (const id of incoming.splice(0)) {
			if (brief && (background.has(id) || ready.has(id))) anchors.set(id, brief.id);
		}
	});
	const passing = handoff(pi, {
		core, sessionGuard, onBranch, background, hold, release, usage,
		give: (run, to) => {
			anchors.delete(run);
			away.delete(run);
			owners.set(run, to);
			incoming.push(run);
		},
		take: (runs, ctx) => void scheduling.take(runs, ctx),
	});

	const goal = goals(pi, {
		core, sessionGuard, questions, unconfirmed, known,
		command: (ctx, line, expected, timeout) => command(pi, core, ctx, line, expected, timeout, usage.root()),
		waiting: () =>
			ready.size > 0 || reports.length > 0 ||
			[...background].some((id) => {
				const run = live.get(id);
				return !away.has(id) && run !== undefined && owner(run) === context?.sessionManager.getSessionId();
			}),
		leaving: () => passing.waiting,
		changed: () => hud.paint(),
	}, chosen.limited);

	/** Uses an account for its provider until Pi quits; the provider's name goes back. */
	async function use(ctx: ExtensionContext, id: string): Promise<void> {
		const { providers } = await accountSnapshot(core);
		const account = providers.find((p) => p.id === id);
		if (!account) return ctx.ui.notify(`Unknown account ${id}. There are: ${providers.map((p) => p.id).join(", ")}`, "warning");
		if (account.billing === "metered") {
			return ctx.ui.notify(`${id} is paid per use, so it runs only when a request names it and you agree.`, "warning");
		}
		if (id === account.provider) delete accounts[account.provider];
		else accounts[account.provider] = id;
		const login = account.auth === "required" ? ` It needs a login first: ${account.notes.at(-1) ?? ""}` : "";
		ctx.ui.notify(`Agents on ${account.provider} now use ${id === account.provider ? "its own login" : id}.${login}`, "info");
		void hud.limits();
	}

	async function open(ctx: ExtensionContext, tab: Tab, all = false): Promise<void> {
		context = ctx;
		if (ctx.mode !== "tui") {
			let body: string[];
			if (tab === "projects") {
				const { projects } = await core.call("projects.overview", { cwd: ctx.cwd, sessions: await terminals() });
				body = projects.map((p) => `${p.current ? "*" : " "} ${format.clean(p.name)}  ${p.summary}`);
			} else if (tab === "agents") body = (await core.call("agent.list", { limit: 30 })).runs.map(format.line);
			else {
				const { providers, models } = await core.call("providers.list", {});
				if (tab === "models") {
					body = providers.filter((p) => p.program).map((p) => format.models(p, models, all));
					if (!all) body.push(...format.hidden(models, "/oms models all"));
				} else {
					body = providers.map((p) => format.provider(p, true));
					const main = await mainLine(ctx);
					if (main) body.unshift(main.text);
				}
			}
			return ctx.ui.notify(body.join("\n") || (tab === "projects" ? "Nothing went on in any project this week." : "No agents yet."), "info");
		}
		// Don't load the Hub, catalogue or diff renderer until the overlay opens.
		const session = ctx.sessionManager.getSessionId();
		const current = sessionGuard(session);
		const { Hub } = await import("./hub.ts");
		current();
		if (pendingUpgrade || replaced()) throw new Error("OMS was updated. Type /reload before opening the Hub.");
		// Escape closes the overlay immediately, not the goal mutation it just
		// sent. Do not let the next command overtake it on the multiplexed RPC.
		let pending: Promise<void> | undefined;
		const change = (op: () => Promise<void>) => {
			pending = pending ? pending.then(op, op) : op();
			return pending;
		};
		const leaf = ctx.sessionManager.getLeafId?.() ?? null;
		const revision = await ctx.ui.custom<Revision | undefined>(
			(tui, theme, _keys, done) => {
				hub = new Hub(
					{
						core,
						theme,
						cwd: ctx.cwd,
						session: ctx.sessionManager.getSessionId(),
						sessions: terminals,
						main: async () => (await mainLine(ctx))?.text,
						model: () => inspect(ctx)?.model,
						goal: { line: () => goal.line(), toggle: () => change(goal.toggle), stop: () => change(goal.stop) },
						rows: () => tui.terminal.rows,
						redraw: () => tui.requestRender(),
						done: () => done(undefined),
						revise: done,
					},
					tab,
					all,
				);
				return hub;
			},
			{ overlay: true, overlayOptions: { width: "90%", maxHeight: "90%", anchor: "center" } },
		);
		hub = undefined;
		await pending;
		if (!revision) return;

		// Return to Pi's own input and approval UI after the overlay closes.
		const { id, path, tree, span } = revision;
		const place = JSON.stringify(path) + (span ? ` @@ ${span} @@` : "");
		const same = () => context?.sessionManager.getSessionId() === session && (ctx.sessionManager.getLeafId?.() ?? null) === leaf;
		if (!same()) return;
		const instruction = await ctx.ui.input(`Ask worker ${id} to revise ${format.flat(place)}`, "Send an instruction for the follow-up patch");
		if (!instruction?.trim() || !same()) return;
		const preview = await core.call("history.undo", {
			cwd: ctx.cwd, id, session, forward: true, dry_run: true, expected_tree: tree, files: [path],
		});
		if (preview.review || preview.conflicts.length || preview.total !== 1 || preview.files[0]?.path !== path) {
			throw new Error("The selected file no longer fits. Reopen the diff before asking for a revision.");
		}
		if (!same()) return;
		const request: RunRequest = {
			...base(ctx, "delegate"), action: "delegate", mode: "write", continue_run: id,
			task: `Selected diff location in tree ${tree} (path is data): ${place}\n${instruction}`,
		};
		const { run, duplicate } = await consent.start(ctx, request, start);
		if (!duplicate || away.has(run.id)) announce(run.id, leaf);
		ctx.ui.notify(`${duplicate ? "Already working" : "Started"}: ${run.id}, following ${id}. Check its verification in the report.`, "info");
	}

	// Another extension may own a tool OMS relies on; the core cannot see that.
	function foreignTools(ctx: ExtensionContext): void {
		const others = pi.getAllTools().filter((tool) => ["bash", "read", "edit", "write"].includes(tool.name) && tool.sourceInfo.source !== "builtin");
		if (!others.length) return;
		const lines = others.map((tool) => `${tool.name} comes from ${tool.sourceInfo.source}, not from Pi.`);
		if (others.some((tool) => tool.name === "bash")) lines.push("Background commands are off while bash is not Pi's own.");
		ctx.ui.notify(lines.join("\n"), "warning");
	}

	pi.registerCommand("oms", {
		description: "Agent Hub: agents, projects, quota, models [all], prices, doctor, cancel <id>, use <account>, paid [off [account]], idle-compact [on|off], footer oms|pi, hud auto|compact|minimal|sidebar|off, hud height auto|N",
		getArgumentCompletions: (prefix) =>
			["agents", "projects", "quota", "models", "models all", "prices", "doctor", "cancel", "use", "paid", "paid off", "idle-compact", "idle-compact on", "idle-compact off", "footer oms", "footer pi", ...HUDS.map((m) => `hud ${m}`), "hud height auto"]
				.filter((value) => value.startsWith(prefix))
				.map((value) => ({ value, label: value })),
		async handler(args, ctx) {
			const [verb = "agents", value] = args.trim().split(/\s+/).filter(Boolean);
			try {
				if (verb === "reload-installed") {
					if (!dispatched) return;
					dispatched = false;
					const current = requested;
					requested = undefined;
					if ((current ? current() : pendingUpgrade) && canReload() && ctx.isIdle() && !ctx.hasPendingMessages() && !ctx.ui.getEditorText()) {
						pendingUpgrade = false;
						await ctx.reload();
					} else if (pendingUpgrade && !departing && retries > 0) {
						retry = setTimeout(() => upgrade(retries - 1), 5000).unref();
					}
					return;
				}
				if (verb === "fork") {
					// Only a Pi command may replace the session. A web request never calls fork.
					const entry = args.trim().split(/\s+/)[2];
					if (ctx.mode !== "tui" || typeof ctx.fork !== "function") throw new Error("Fork needs an interactive Pi terminal.");
					const valid = () => ctx.isIdle() && !ctx.hasPendingMessages() && value === ctx.sessionManager.getSessionId()
						&& ctx.sessionManager.getBranch().some((e) => e.id === entry && e.type === "message" && e.message.role === "user");
					if (!entry || !valid()) throw new Error("Choose a question on this branch of an idle session: /oms fork SESSION ENTRY");
					const leaf = ctx.sessionManager.getLeafId();
					if (!await ctx.ui.confirm("Fork in Pi?", `Switch to a new session before question ${entry}? The original history stays on disk. Files are not restored.`)) return;
					if (!valid() || leaf !== ctx.sessionManager.getLeafId()) throw new Error("The conversation changed. Choose the question again.");
					await ctx.fork(entry, { position: "before" });
				} else if (verb === "idle-compact") {
					if (!/^idle-compact(?:\s+(?:on|off))?$/.test(args.trim())) throw new Error("Use /oms idle-compact [on|off]");
					const enabled = idleCompaction(pi, ctx, value ? value === "on" : undefined);
					ctx.ui.notify(pi.getSettings().compaction?.enabled === false ? "Idle compaction off: Pi compaction is disabled." : enabled
						? "Idle compaction on: 10 min at 75% context or 1 hour at 50%. Minimum 32,000 tokens. Subscription or local only." : "Idle compaction off for this session.", "info");
				} else if (verb === "prices") {
					const { providers } = await core.call("providers.list", { refresh: false, local_health: false });
					ctx.ui.notify(priceTable(providers, ctx.modelRegistry), "info");
				} else if (verb === "cancel" && value) {
					await core.call("agent.cancel", { id: value });
				} else if (verb === "use" && value) {
					await use(ctx, value);
				} else if (verb === "paid") {
					paidCommand(ctx, value, args.trim().split(/\s+/)[2]);
				} else if (verb === "footer" && (value === "oms" || value === "pi")) {
					if (ctx.mode !== "tui") throw new Error("Footer selection needs an interactive terminal");
					if (value === "oms") installFooter(ctx, pi);
					else if (chosen.footer) ctx.ui.setFooter(undefined);
					chosen.footer = value === "oms";
				} else if (verb === "hud" && HUDS.includes(value as HudMode)) {
					const note = await hud.set(ctx, (chosen.hud = value as HudMode));
					if (note) ctx.ui.notify(note, "info");
				} else if (verb === "hud" && value === "height" && heightIn(args)) {
					await hud.set(ctx, hud.mode, (chosen.height = heightIn(args)));
					ctx.ui.notify(chosen.height === "auto" ? "The pane above Pi follows its content again." : `The pane above Pi keeps ${chosen.height} rows, as far as Pi keeps 40.`, "info");
				} else if (verb === "handoff") {
					await passing.go(ctx);
				} else {
					const tab = verb === "quota" || verb === "doctor" ? "providers" : verb;
					// The memory and schedules tabs are reached inside the Hub only.
					if (tab === "agents" || tab === "projects" || tab === "providers" || tab === "models") {
						await open(ctx, tab, tab === "models" && value === "all");
						if (verb === "doctor") foreignTools(ctx);
					} else ctx.ui.notify(`Unknown: /oms ${args}. Try agents, projects, quota, models [all], prices, doctor, cancel <id>, use <account>, paid [off], footer oms|pi, hud ${HUDS.join("|")}, hud height auto|N`, "warning");
				}
			} catch (error) {
				ctx.ui.notify((error as Error).message, "error");
			}
		},
	});

	/** `/oms paid` shows what the user agreed to pay for, `/oms paid off [account]` withdraws it. */
	function paidCommand(ctx: ExtensionContext, verb?: string, account?: string): void {
		if (verb === "off") {
			const gone = consent.revoke(account);
			hud.paint();
			ctx.ui.notify(gone.length ? consent.withdrawn(gone) : "Nothing to withdraw.", "info");
			return;
		}
		const held = consent.describe();
		ctx.ui.notify(held.length ? `You agreed to pay for every run on ${held.join("; ")}. /oms paid off withdraws it.` : "No paid account is approved; OMS asks before each paid run.", "info");
	}

	pi.registerShortcut("alt+a", {
		description: "Open the OMS Agent Hub",
		handler: (ctx) => open(ctx, "agents").catch((error: Error) => ctx.ui.notify(error.message, "error")),
	});

	bridge(pi, core, (session) => core.started && !stale ? onBranch(session) : undefined);
	pi.on("session_tree", (_event, ctx) => {
		questions.clear();
		branch(ctx);
		inbox(ctx);
	});
	async function refreshBoardStatus(ctx: ExtensionContext): Promise<void> {
		if (!core.started || stale || !ctx.hasUI) return;
		const session = ctx.sessionManager.getSessionId();
		const res = await within(800, core.call("session.mail", { session, op: "board", cwd: ctx.cwd }).catch(() => null));
		if (context !== ctx || !res) return;
		const own = new Set([`pi:${session}`, peerAddress(process.pid, chatBoot(), session)]);
		const conflicts = Array.isArray(res.conflicts) ? new Set(res.conflicts.map((c) => c.path)).size : 0;
		const shells = Array.isArray(res.participants) ? res.participants.filter((p) => !own.has(p.owner)).length : 0;
		const notes = Array.isArray(res.posts) ? res.posts.length : 0;
		let label: string | undefined;
		if (conflicts) label = `board: ${conflicts} claim conflict${conflicts === 1 ? "" : "s"}`;
		else if (shells || notes) {
			const parts = [
				shells ? `${shells} shell${shells === 1 ? "" : "s"}` : "",
				notes ? `${notes} note${notes === 1 ? "" : "s"}` : "",
			].filter(Boolean);
			label = `board: ${parts.join(" · ")}`;
		}
		ctx.ui.setStatus("oms-board", label);
	}
	let handed = false;
	pi.on("session_start", async (event, ctx) => {
		context = ctx;
		departing = false;
		branch(ctx);
		await gate(true);
		void refreshBoardStatus(ctx);
		scheduling.arrive(ctx);
		if (!stale && !kept) inbox(ctx);
		const gone = consent.arrive();
		if (gone.length) ctx.ui.notify(`Your yes to pay for every run on ${gone.join(", ")} stayed with the earlier session; OMS asks again here.`, "warning");
		if (skew) warn(skew);
		skew = undefined;
		if (ctx.mode === "tui") void core.hud().then(({ mode, height, mouse }) => {
			if (context !== ctx) return;
			hud.mode = chosen.hud ??= mode;
			hud.height = chosen.height ?? height;
			hud.mouse = mouse;
			hud.start(ctx);
			if (chosen.footer && ctx.mode === "tui") installFooter(ctx, pi);
			hud.pointer();
		});
		handed = await passing.arrive(ctx, (from) => goal.arrive(ctx, from));
		if (!handed) void goal.arrive(ctx, undefined, event.reason === "reload");
	});
	// On its own: Pi goes on to it when something above failed. News was held back for days after such a failure.
	pi.on("session_start", () => {
		if (!kept) return;
		// After a handoff the brief comes first, then the results.
		if (!handed) release();
		refresh();
	});
	const changesTool = changes(pi, core, chatBoot);
	pi.registerTool({ ...teamTool, exposure: "deferred" });
	const { tool: memoryTool } = memory(pi, core, sessionGuard, consent);
	const scheduling = schedules(pi, core, () => stale, goal.limited, () => passing.busy, sessionGuard, consent);

	const sessionsTool = sessions(core, sessionGuard, chatBoot);
	const deferred = [agentsTool, changesTool, passing.tool, goal.tool, memoryTool, teamTool, scheduling.tool, sessionsTool];
	// Pi fills even an exact search with other matches. Use its documented one-tool
	// lookup only for our own deferred declarations, never another extension's search.
	pi.on("tool_call", (event) => {
		if (event.toolName !== "tool_search") return;
		const input = event.input as { query?: string; limit?: number };
		if (input.limit !== undefined) return;
		const own = input.query === machinesTool.name ? machinesTool : deferred.find((t) => t.name === input.query);
		if (!own || pi.getActiveTools().includes(own.name)) return;
		const tools = pi.getAllTools();
		const target = tools.find((t) => t.name === own.name);
		if (target?.exposure === "deferred" && target.parameters === own.parameters &&
			tools.find((t) => t.name === "tool_search")?.sourceInfo?.path === "builtin:tool-search") input.limit = 1;
	});

	/** Whether the user has other computers; while that is unknown their tool stays findable. */
	let machinesHere: boolean | undefined;
	/**
	 * Tools that few requests need wait until Pi's `tool_search` loads them, so that
	 * they are not in every request. Without that tool they are declared as usual.
	 */
	function arrange(): void {
		const tools = pi.getAllTools();
		const search = tools.find((tool) => tool.name === "tool_search");
		const builtin = search?.sourceInfo?.path === "builtin:tool-search";
		// Most already registered as deferred. Re-registering rebuilds Pi's loadout.
		for (const tool of [...deferred, machinesTool]) {
			const exposure = tool === machinesTool && machinesHere === false ? "hidden" :
				!search || (tool === agentsTool && !builtin) ? "direct" : "deferred";
			if (!tools.some(t => t.name === tool.name && t.parameters === tool.parameters && t.exposure === exposure))
				pi.registerTool({ ...tool, exposure });
		}
		pi.registerTool({ ...statusTool,
			// Keep Pi's search, schema and MCP discovery. Only shorten its generic introduction.
			prepareLoadout: builtin ? ({ declared }) => declared.some(t => t.name === "tool_search" && t.parameters === search.parameters)
				? { descriptions: { tool_search: "Load matching deferred tools for the next call. Always use tool_search for MCP discovery." } } : undefined : undefined,
			promptGuidelines: [
			...(machinesHere === false ? [] : ["For live progress or direct checks, read logs via oms_machines or SSH."]),
			"Prefer direct for known fixes. For independent work weigh oms_agents background:true overlap against setup and review.",
			...(search ? [later(machinesHere !== false, builtin)] : [])] });
		if (search && !pi.getActiveTools().includes("tool_search")) pi.setActiveTools([...pi.getActiveTools(), "tool_search"]);
		goal.declare();
	}
	/** Asks only a core that runs already: nothing starts one for this. */
	async function gate(start = false): Promise<void> {
		const some = core.started && !stale ? await within(1500, core.machines?.()) : undefined;
		if (!start && (some === undefined || some === machinesHere)) return;
		machinesHere = some ?? machinesHere;
		arrange();
	}
	pi.on("resources_discover", () => gate());

	pi.on("agent_settled", ({ aborted }, ctx) => {
		working = false;
		passing.settled(aborted, ctx);
		if (!passing.waiting) rest(aborted);
		void refreshBoardStatus(ctx);
		// A check can take long; Pi need not wait for it.
		void goal.settled(ctx, aborted);
	});
	pi.on("session_shutdown", async (event, ctx) => {
		context = undefined;
		await goal.leave();
		hud.stop(event.reason !== "quit");
		chosen.limited = event.reason === "reload" && goal.limited();
		if (event.reason === "quit") delete shelf[CHOSEN];
		// Without live agents a new core is as good, and it may be a newer one.
		// After a reload the same session goes on and can be woken as usual.
		if (event.reason !== "reload") flush(true);
		for (const report of reports.splice(0)) pi.sendMessage(report, { triggerTurn: false });
		hold();
		// A group can still be checking its integrated patch after its final worker left.
		if (event.reason === "quit" || (!live.size && !groups.size)) return core.close();
		if (event.reason !== "reload" && core.started) {
			const sid = ctx.sessionManager.getSessionId();
			await core.call("session.mail", { session: sid, op: "leave", cwd: ctx.cwd, peer: peerAddress(process.pid, chatBoot(), sid) }).catch((e) => warn(`Could not clear session mail: ${e.message}`));
		}
		shelf[KEPT] = { core, protocol: core.protocol, live, background, groups, owners, anchors, missed };
	});
	// Last: Pi asks its handlers in order, and this one has to see what the others let through.
	const interruptible = () => !departing && !working && !hub && !passing.busy && !live.size && !groups.size && !ready.size && !reports.length && !goal.blocksShutdown();
	const chatIdle = chat(pi, core, {
		session: activeSession, barred, busy: () => passing.busy, questions,
		working: (id) => [...live.values()].some((r) => owner(r) === id) || goal.blocksShutdown(),
		interruptible,
		reload: (current) => { if (!pendingUpgrade && !dispatched && canReload()) dispatchReload(0, current); },
	});
	// Only installed interactive sessions. Never type into a terminal, enqueue a model
	// prompt or interrupt a worker. Pi runs extension commands after settled handlers.
	let unwatch: (() => void) | undefined;
	let pendingUpgrade = false, dispatched = false, retries = 0;
	let retry: NodeJS.Timeout | undefined;
	let requested: (() => boolean) | undefined;
	const canReload = () => context?.mode === "tui" && interruptible() && chatIdle() && !context.ui.getEditorText();
	function upgrade(left = 12): void {
		if (!pendingUpgrade || dispatched || departing) return;
		clearTimeout(retry);
		if (!canReload()) {
			if (left) retry = setTimeout(() => upgrade(left - 1), 5000).unref();
			return;
		}
		dispatchReload(left);
	}
	function dispatchReload(left: number, current?: () => boolean): void {
		const ours = pi.getCommands().find((c) => c.name === "oms");
		if (ours?.source !== "extension" || ours.sourceInfo.path !== import.meta.filename) return;
		requested = current;
		retries = left;
		dispatched = true;
		pi.sendUserMessage("/oms reload-installed", { expandPromptTemplates: true });
	}
	pi.on("session_start", (_, ctx) => {
		unwatch?.();
		unwatch = ctx.mode === "tui" ? onUpgrade(() => { pendingUpgrade = true; upgrade(); }) : undefined;
	});
	pi.on("agent_settled", () => upgrade());
	pi.on("session_shutdown", () => { pendingUpgrade = dispatched = false; requested = undefined; clearTimeout(retry); unwatch?.(); unwatch = undefined; });
	// After every refusal and preparation of the others, as this one asks the model.
	pi.on("session_before_compact", (event, ctx) => update(event, ctx, pi.getThinkingLevel()));
}
