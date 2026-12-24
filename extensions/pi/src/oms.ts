// Pi tools, commands and status for the OMS core. Nothing runs until a tool
// or command needs it, and no policy is decided here.
import { createHash } from "node:crypto";
import { type AgentToolResult, defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Text } from "@earendil-works/pi-tui";
import { Type } from "typebox";
import { Advisor, MODES, type Mode } from "./advisor.ts";
import { changes } from "./changes.ts";
import { type Approval, Consent, type SessionGuard } from "./consent.ts";
import { Core, type CoreOptions, kept as keptNotice, replaced } from "./core.ts";
import * as format from "./format.ts";
import { Hub, TABS, type Tab, terminals } from "./hub.ts";
import { goals } from "./goal.ts";
import { command, jobs, type Told, within } from "./jobs.ts";
import { AGENT_ACTIONS, type GroupReport, HUDS, isLive, type Notice, PROFILES, PROTOCOL_VERSION, ROUTE_PREFERENCES, type RouteRequirements, type Run, type RunRequest, undecided, VERDICTS, type Verdict } from "./protocol.ts";
import { Hud, type HudHeight, type HudMode } from "./hud.ts";
import { installFooter } from "./footer.ts";
import { allowed, describe, guard, inspect } from "./main.ts";
import { handoff } from "./handoff.ts";
import { memory } from "./memory.ts";
import { type Deferred, detached, focused, LONG_SECONDS, nextPrompt, Notifier } from "./notify.ts";
import { schedules } from "./schedule.ts";
import { bridge, later, status } from "./status.ts";

/** A plain JSON Schema enum, which every model provider accepts. */
const choice = <T extends string>(values: readonly T[]) => Type.Unsafe<T>({ type: "string", enum: values });

// The Core validates the complete object, including unknown keys. Keep the
// field list visible without repeating a nested schema on every model turn.
const requirementsSchema = Type.Optional(Type.Unsafe<RouteRequirements>({
	type: "object",
	description: `preference: ${ROUTE_PREFERENCES.join("|")}`,
}));

/** Runs that end within this time share a message, and so a model call. */
const TOGETHER_MS = 400;

/** One page of a report or transcript for the model. */
const PAGE = 24_000;

/**
 * What a session leaves to the next one in this Pi process while agents still
 * work. Pi replaces the extension on /new, /resume, /fork and /reload.
 */
interface Kept {
	core: Core;
	/** What the core spoke when it started; a core of an older extension never says. */
	protocol: number | undefined;
	live: Map<string, Run>;
	background: Map<string, Told>;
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

const KEPT = Symbol.for("oms-v2.kept");
/** What the user switched, until Pi quits. Pi builds the extension anew for each session. */
const CHOSEN = Symbol.for("oms-v2.chosen");
const shelf = globalThis as {
	[KEPT]?: Kept;
	[CHOSEN]?: { advisor: Mode; deferred?: Deferred[]; limited?: boolean; footer?: boolean; hud?: HudMode; height?: HudHeight; accounts?: Record<string, string>; approvals?: Map<string, Approval>; told?: Set<string> };
};

const ADVISOR: Record<Mode, string> = {
	off: "no reviews.",
	manual: "says when a change is worth a review; /oms advisor now asks for one.",
	smart: "another model reviews larger code changes, on its subscription.",
	always: "another model reviews each change on its subscription unless you decline. Use /oms advisor off to disable automatic reviews.",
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
	delete shelf[KEPT];
	const live = kept?.live ?? new Map<string, Run>();
	/** Runs whose end is reported by a message, removed when that is sent. */
	const background = kept?.background ?? new Map<string, Told>();
	const groups = kept?.groups ?? new Set<string>();
	/** Ended runs that wait for others to share their message. */
	const ready = new Map<string, Run>();
	let soon: NodeJS.Timeout | undefined;
	/** Ended groups that wait for the end of a step, as `ready` runs do. */
	const reports: ReturnType<typeof groupMessage>[] = [];
	/** Whether a turn goes on. Not `isIdle`, which also says no while a compaction runs and no turn's end follows. */
	let working = false;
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
	function branch(ctx: ExtensionContext): void {
		away.clear();
		if (!anchors.size) return;
		const path = new Set(ctx.sessionManager.getBranch().map((e) => e.id));
		for (const [id, leaf] of anchors) if (!path.has(leaf)) away.add(id);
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
	// A queued run can park before its start reply, without ever starting a provider.
	const earlyReset = new Map<string, Required<Pick<Run, "activity" | "resume_at" | "status" | "seq">>>();
	/** The calls that wait now, for each run whose end the core was asked for. Several can wait for one run, and leave apart. */
	const waiters = new Map<string, Set<Waiter>>();
	let context: ExtensionContext | undefined;
	// Retire the dialog before any shutdown hook can await a flush. The
	// outgoing context itself still serves notifications during the flush.
	let hub: Hub | undefined;
	let departing = false;
	let generation = 0;
	pi.on("session_shutdown", () => {
		departing = true;
		generation++;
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
	const chosen = (shelf[CHOSEN] ??= { advisor: "off" });
	/** The account to use instead of a provider's own login. */
	const accounts = (chosen.accounts ??= {});
	const defer = nextPrompt(pi, (chosen.deferred ??= []));
	const advisor = new Advisor();
	advisor.set(chosen.advisor);

	/** What could not be told while no session was there. */
	let skew: string | undefined;
	const warn = (text: string) => (context ? context.ui.notify(text, "warning") : (skew = text));
	const listener: CoreOptions = {
		onNotice: receive,
		onLost: lost,
		onSkew: warn,
		onRecovered: (count) =>
			context?.ui.notify(`${count} agent run(s) of an earlier session were interrupted; /oms agents lists them.`, "warning"),
	};
	const core = kept?.core ?? new Core(listener);
	let told = false;
	// A core of another protocol, kept over /reload, only finishes what it has.
	const stale = !!kept && kept.protocol !== PROTOCOL_VERSION;
	const notifier = new Notifier(
		{
			settings: () => core.notify(),
			pi: (text, level) => context?.ui.notify(text, level),
			watching: (id) => hub?.watching(id) ?? false,
			departing: () => departing,
			focused,
			get write() {
				return context?.mode === "tui" && process.stdout.isTTY ? (text: string) => void process.stdout.write(text) : undefined;
			},
			run: detached,
		},
		// Kept until Pi quits: a run's end can be told again to the next session.
		(chosen.told ??= new Set()),
	);
	let asked = 0;
	/** Checks of the goal that run now: the goal's end is told, not each check's. */
	const checks = new Set<string>();
	const consent = new Consent((chosen.approvals ??= new Map()), {
		session: activeSession,
		minutes: () => core.approval(),
		withdraw: (session, account) => void core.call("agent.withdraw", { session, account }).catch(() => {}),
		asking: () =>
			notifier.asks({
				key: `paid:${process.pid}:${++asked}`,
				title: "OMS: a paid run waits for your answer",
				text: "Answer in Pi; this notice answers nothing.",
			}),
	});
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
			background.set(run.id, "result");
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

	guard(pi, core);
	const hud = new Hud(
		{
			core,
			runs: () => [...ended.values(), ...live.values()].filter(ours),
			accounts: () => Object.values(accounts),
			approvals: () => consent.describe(),
			goal: () => goal.line(),
			replaced: () => replaced(),
			ended: (work) => {
				// A background `oms attach` of it ends with it, and is told as that command.
				const attach = new RegExp(`\\battach\\s+(?:--every[ =]\\d+\\s+)?${work.id}\\b(?![^;&|\\n]*--(?:get|stop|forget))`);
				const told = (run: Run) =>
					run.action === "job" && run.status !== "cancelled" && attach.test(run.task) && format.seconds(run) >= LONG_SECONDS && (isLive(run) || (run.finished_at ?? 0) >= work.seen_at);
				if ([...ended.values(), ...live.values()].filter(ours).some(told)) return;
				// The same for a background `oms on` that began it and follows it.
				const on = new RegExp(`\\bon\\s(?:[^;&|\\n]*\\s)?${work.machine.replace(/\W/g, "\\$&")}\\s(?![^;&|\\n]*--submit)`);
				const began = (run: Run) =>
					run.action === "job" && on.test(run.task) && Math.abs(work.started_at - run.created_at) <= 30 && (isLive(run) || (run.finished_at ?? 0) >= work.seen_at);
				if (!work.slurm && [...ended.values(), ...live.values()].filter(ours).some(began)) return;
				// By that machine's clock where both ends were read there.
				const there = !work.slurm && work.began_at && work.ended_at;
				notifier.ended({
					id: work.id,
					action: "remote",
					status: work.phase === "succeeded" || work.phase === "failed" ? work.phase : "orphaned",
					created_at: work.started_at,
					started_at: there ? work.began_at : work.started_at,
					finished_at: there ? work.ended_at : work.seen_at,
					task: work.command,
					remote: work,
					changed_files: [],
				} as unknown as Run);
			},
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
			// The advisor's reviews are no work the user waits for.
			const checked = checks.delete(run.id);
			if (!checked && !away.has(run.id) && owner(run) === context?.sessionManager.getSessionId() && background.get(run.id) !== "advice") notifier.ended(run);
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
			announce(run.id, "result", leaf);
		},
		() => [...live.values()].filter((run) => run.action === "job" && isLive(run)),
	);

	/** Files of a job's repository that changed while it ran, by it or by other work. */
	async function during(run: Run, since: string): Promise<string | undefined> {
		const { files } = await core.call("workspace.changes", { cwd: run.cwd, since });
		if (!files.length) return undefined;
		const named = files.slice(0, 8).map((f) => f.path).join(", ");
		const more = files.length > 8 ? ` and ${files.length - 8} more` : "";
		return `[While it ran, files of its repository changed, by it or by other work: ${format.clean(named)}${more}. Its result may not reflect them.]`;
	}

	/** Hands a follow-up to its run if that still works and takes instructions; otherwise it starts as a run of its own, except after a write run. */
	async function tell(
		{ continue_run: id, task, mode, provider, model, effort, profile, requirements, base, verify, timeout_secs, session }: Partial<RunRequest>,
		call: string,
	): Promise<string | undefined> {
		const target = live.get(id ?? "");
		// A core of an older protocol does not know these fields; the run starts as a follow-up, or is refused.
		if (stale || !target || target.action === "job" || !task || (mode && mode !== target.mode) || provider || model || effort || profile || requirements !== undefined || base || verify !== undefined || timeout_secs !== undefined) return undefined;
		// Pi's id of a call can be longer than a key may be, and two can differ in their last characters only.
		const key = createHash("sha256").update(call).digest("hex");
		const { run, delivery, why } = await core.call("agent.steer", { id: target.id, text: task, key, session });
		// No follow-up waits for a write run. That refusal says to start a new run, which is wrong while this one works.
		if (why && run.mode === "write" && isLive(run)) throw new Error(why);
		return {
			queued: `Queued for ${run.id}, which has not started: its prompt will carry it.`,
			in_prompt: `${run.id} has it in its prompt, written when it started.`,
			sent: `Sent to ${run.id}, which has not confirmed reading it yet. It reads it after its current step; whether it did shows in its result.`,
			acknowledged: `${run.id} acknowledged it: its CLI took it in for a turn. Whether the work used it shows in its result.`,
		}[delivery as string];
	}

	function announce(id: string, kind: Told, leaf: string | null): void {
		anchor(id, leaf);
		background.set(id, kind);
		const run = ended.get(id);
		if (run) deliver(run);
	}

	function deliver(run: Run): void {
		const tree = trees.get(run.id);
		trees.delete(run.id);
		const kind = background.get(run.id);
		if (!kind || !background.delete(run.id)) return;
		// Asked for in a session that is not open any more.
		if (owner(run) !== context?.sessionManager.getSessionId()) {
			forget(run.id);
			context?.ui.notify(`${run.action === "job" ? "Job" : "Agent"} ${run.id} of another session ended: ${run.status}. /oms agents shows its report.`, "info");
			return;
		}
		if (kind === "advice" || run.status === "cancelled") {
			if (offBranch(run.id) || run.status === "cancelled") return;
			if (run.status !== "succeeded") {
				context?.ui.notify(`Advisor: no review, ${run.error?.kind ?? run.status}.`, "warning");
				return;
			}
			const matters = run.findings.some((f) => f.severity !== "low");
			// A report in another form may still hold something.
			if (!matters && (run.findings.length || /\bno findings\b/i.test(run.summary))) return;
			defer(context, message([run]));
			context?.ui.notify(`Advisor: ${format.who(run)} has remarks; they go along with your next prompt.`, "info");
		} else {
			ready.set(run.id, run);
			if (tree) {
				// A slow look must not hold the result back for long.
				const late = new Promise<void>((done) => setTimeout(done, 2000).unref());
				const look = during(run, tree).then((note) => void (note && ready.has(run.id) && notes.set(run.id, note)), () => {});
				looks.set(run.id, Promise.race([look, late]));
			}
			soon ??= setTimeout(due, TOGETHER_MS).unref();
		}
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
	pi.on("agent_start", () => void (working = true));

	/** What no end of a step took: a turn that failed is followed by one that reads it, one the user stopped is not. */
	function rest(stopped: boolean): void {
		for (const report of reports.splice(0)) {
			if (stopped || goal.limited()) defer(context, report);
			else pi.sendMessage(report, { deliverAs: "steer", triggerTurn: true });
		}
		if (ready.size && !soon) flush(false, stopped);
	}

	/** A session that is being left gets them without a turn. */
	function flush(leaving = false, stopped = false): void {
		clearTimeout(soon);
		soon = undefined;
		const all = [...ready.values()].filter((run) => {
			if (!offBranch(run.id)) return true;
			forget(run.id);
			return false;
		});
		ready.clear();
		if (!all.length) return;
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

	const message = (runs: Run[]) => ({
		customType: "oms-result",
		content: runs.map((run) => [format.report(run), notes.get(run.id)].filter(Boolean).join("\n")).join("\n\n"),
		display: true,
		details: { runs },
	});

	function lost(reason: string): void {
		context?.ui.notify(`${reason}. Its running agents and commands are stopped; the next call starts a new core.`, "warning");
		// Workers outlive a killed core until the next one finds and stops them.
		if (live.size) core.call("agent.list", { limit: 1 }).catch(() => {});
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

	const base = (ctx: ExtensionContext) => ({
		cwd: ctx.cwd,
		session: ctx.sessionManager.getSessionId(),
		accounts: Object.values(accounts),
		...(ctx.model ? { main_provider: `${ctx.model.provider}/${ctx.model.id}` } : {}),
	});

	/** What to call next about a run, for clients that read `details`; the model reads the same in the text. */
	function next(run: Run): Next[] {
		if (isLive(run)) return [{ tool: "oms_agents", args: { action: "cancel", id: run.id }, why: "stop it" }];
		const steps: Next[] = [];
		if (undecided(run) && run.root && !run.of) steps.push({ tool: "oms_changes", args: { id: run.id }, why: "inspect its patch" });
		if (run.action !== "job" && !run.verdict) steps.push({ tool: "oms_agents", args: { action: "result", id: run.id }, why: "record your verdict" });
		return steps;
	}
	const reply = (body: string, run?: Run, steps = run ? next(run) : []) => text(body, run, steps);

	pi.registerTool({
		name: "oms_agents",
		label: "OMS agents",
		description:
			"Other agents. They see only task: give goal, paths, constraints; check their claims. review: changes since base or uncommitted. " +
			"background: a message brings the result. cancel also stops jobs.",
		promptGuidelines: [
			"Do small or sequential work yourself. In a larger task, also unasked, give parts that stand alone (exploring, another module, a second review) to oms_agents in the background and work on the rest meanwhile. Omit provider unless the user names one.",
		],
		parameters: Type.Object({
			action: choice(AGENT_ACTIONS),
			task: Type.Optional(Type.String()),
			id: Type.Optional(Type.String({ description: "An earlier run" })),
			provider: Type.Optional(
				Type.String({ description: "Account or omit for auto. Paid only on request" }),
			),
			model: Type.Optional(Type.String({ description: "Needs provider" })),
			effort: Type.Optional(Type.String()),
			profile: Type.Optional(choice(PROFILES)),
			requirements: requirementsSchema,
			write: Type.Optional(Type.Boolean({ description: "To change files, as a patch" })),
			verify: Type.Optional(Type.String({ description: "write: offline test command for its copy" })),
			background: Type.Optional(Type.Boolean()),
			base: Type.Optional(Type.String({ description: "review: commit, branch, A..B, A...B" })),
			timeout_minutes: Type.Optional(Type.Number({ minimum: 1 })),
			transcript: Type.Optional(Type.Boolean()),
			query: Type.Optional(Type.String({ description: "result: search its transcript" })),
			offset: Type.Optional(Type.Number({ minimum: 0 })),
			verdict: Type.Optional(choice(VERDICTS)),
		}),
		executionMode: "parallel",
		async execute(call, params, signal, onUpdate, ctx) {
			// Field by field: Pi lets arguments pass that the schema does not offer.
			const { action, task, id, provider, model, effort, profile, requirements, base: since } = params;
			const { write, verify, background: detached, timeout_minutes } = params;
			signal?.throwIfAborted();
			if (params.query !== undefined) {
				if (action !== "result" || !id || params.verdict || params.transcript) throw new Error("query needs result and id, without a verdict or transcript flag");
				const { query, offset } = params;
				const page = await core.call("agent.search", { id, cwd: ctx.cwd, query, ...(offset === undefined ? {} : { offset }) });
				const lines = [`${id} · transcript byte offsets`];
				for (const gap of page.gaps) lines.push(`Not retained: bytes ${gap.from}–${gap.to - 1}`);
				const excerpts = page.matches.map(m => `${m.offset}: ${m.text}`).join("\n");
				lines.push(excerpts ? format.quote(excerpts, "transcript") : "No match in the scanned bytes.");
				if (page.next !== null) lines.push(`[continue searching with offset ${page.next}]`);
				return reply(lines.join("\n"), undefined, page.next === null ? [] : [{ tool: "oms_agents", args: { action, id, query, offset: page.next }, why: "continue searching" }]);
			}
			if (action === "result" || action === "cancel") {
				if (!id) throw new Error(`${action} needs id, the run's id from an earlier call or from oms_status.`);
				if (action === "cancel") return cancel(id);
				return result(id, params);
			}
			if (!task) throw new Error(`${action} needs task: the goal, paths, constraints and what to report.`);
			const request: RunRequest = {
				...base(ctx),
				action,
				task,
				provider,
				model,
				effort,
				profile,
				...(requirements !== undefined ? { requirements } : {}),
				...(action === "verify" ? { of: id } : { continue_run: id }),
				base: since,
				mode: write === undefined ? undefined : write ? "write" : "read_only",
				...(verify !== undefined ? { verify } : {}),
				...(timeout_minutes ? { timeout_secs: Math.round(timeout_minutes * 60) } : {}),
			};
			const leaf = ctx.sessionManager.getLeafId?.() ?? null;
			const failed = unconfirmed(ctx, leaf);
			const told = await tell(request, call);
			if (told) return reply(told, live.get(id as string));
			const { run: started, duplicate } = await consent.start(ctx, request, start, signal);
			const run = ended.get(started.id) ?? live.get(started.id) ?? started;
			if (!isLive(run) && (!detached || duplicate)) {
				known(run);
				return reply(format.report(run), run);
			}
			// What it says when it has to wait for the run it follows up.
			const after = run.status === "waiting" && !run.resume_at && id ? ` It is queued: it starts on that session when ${id} has ended, and ${id}'s own result does not cover it.` : "";
			if (detached) {
				if (!duplicate || away.has(run.id)) announce(run.id, "result", leaf);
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
					announce(run.id, "result", leaf);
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

	const teamActions = ["independent", "batch", "result", "cancel"] as const;
	const teamTool = defineTool({
		name: "oms_team",
		label: "OMS team",
		description:
			"Several agents at once, for the occasional hard case; one oms_agents run is the default. " +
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
			effort: Type.Optional(Type.String()),
			requirements: requirementsSchema,
			timeout_minutes: Type.Optional(Type.Number({ minimum: 1 })),
			background: Type.Optional(Type.Boolean({ description: "Return now" })),
			id: Type.Optional(Type.String({ description: "result, cancel: the group" })),
		}),
		executionMode: "parallel",
		async execute(_call, params, signal, _onUpdate, ctx) {
			const { action, id } = params;
			if (action === "independent" || action === "batch") return together(ctx, { ...params, action }, signal);
			if (!id?.startsWith("g")) throw new Error(`${action} needs id, a group's g… id; single runs go through oms_agents.`);
			return gathered(id, action === "cancel" ? { cancel: true } : {});
		},
	});

	/** Several runs from one call: independent answers, or the parts of a batch. */
	async function together(
		ctx: ExtensionContext,
		{ action, task, accounts: named, review, parts, provider, verify, profile, effort, requirements, base: since, timeout_minutes, background: detached }: { action: "independent" | "batch"; verify?: string; task?: string; accounts?: string[]; review?: boolean; parts?: { task: string; scope?: string[]; after?: number[] }[]; provider?: string; profile?: RunRequest["profile"]; effort?: string; requirements?: RouteRequirements; base?: string; timeout_minutes?: number; background?: boolean },
		signal?: AbortSignal,
	) {
		fresh();
		const request = {
			...base(ctx),
			task: task ?? "",
			effort,
			profile,
			...(requirements !== undefined ? { requirements } : {}),
			...(timeout_minutes ? { timeout_secs: Math.round(timeout_minutes * 60) } : {}),
		};
		if (action === "independent" && !task && !review) throw new Error("independent needs task: the question each account answers.");
		const given = { accounts: named, review, base: since, parts, provider, verify };
		const other = action === "independent" ? ["parts", "provider", "verify"] : ["accounts", "review", "base"];
		const stray = other.filter((key) => {
			const value = given[key as keyof typeof given];
			return value !== undefined && value !== false && !(Array.isArray(value) && !value.length);
		});
		if (stray.length) throw new Error(`${action} takes no ${stray.join(", ")}.`);
		const leaf = ctx.sessionManager.getLeafId?.() ?? null;
		const failed = unconfirmed(ctx, leaf);
		if (verify !== undefined && !(await core.batchVerify?.())) throw new Error(core.problem ?? "The core cannot verify combined patches. Update OMS and reload before starting this batch.");
		const started =
			action === "independent"
				? await core.call("agent.independent", { request: { ...request, action: review ? "review" : "ask", base: since }, accounts: named ?? [] })
				: await core.call("agent.batch", { request: { ...request, action: "delegate", mode: "write", provider, verify }, tasks: parts ?? [] });
		const { id } = started.group;
		for (const run of started.runs) track(run);
		if (detached) {
			anchor(id, leaf);
			groups.add(id);
			// All of it may have been refused at once, before its end could be heard.
			if (started.group.status !== "running") gone(await core.call("agent.group", { id }));
			return text(`Started ${id} with ${started.group.parts.length} runs. Go on with other work; all their results arrive as one message.`);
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
		if (report.group.status !== "running" && groups.delete(id)) forget(id);
		const batch = report.group.combined;
		const steps = batch?.patch ? [{ tool: "oms_changes", args: { id }, why: "inspect the combined patch" }] : [];
		return { ...text(format.group(report)), details: { id, state: report.group.status, next_actions: steps } };
	}

	const { status: statusTool, machines: machinesTool } = status(pi, { core, owner, paid: consent, base, fresh });

	async function result(id: string, { transcript, offset, verdict }: { transcript?: boolean; offset?: number; verdict?: Verdict }) {
		if (verdict) await core.call("agent.verdict", { id, verdict });
		const { run, text: full, workspace_comparison, checked_by } = await core.call("agent.result", { id, check_workspace: !transcript });
		known(run);
		if (transcript) {
			const { page, more } = await output(run, offset);
			return reply(`${format.line(run)}\n${page}`, run, more === undefined ? next(run) : [{ tool: "oms_agents", args: { action: "result", id, transcript: true, offset: more }, why: "the next part" }]);
		}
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
		return reply(`${format.facts(run)}${comparison ? `\n${comparison}` : ""}\n${format.quote(body.slice(from, from + PAGE), run)}${more}`, run, steps);
	}

	/** A part of a transcript; offsets are bytes, as the core counts them. */
	async function output(run: Run, offset?: number): Promise<{ page: string; more?: number }> {
		const { text: raw, next: after } = await core.call("agent.output", { id: run.id, ...(offset === undefined ? {} : { offset }) });
		// The end of a command's output without passed tests and progress lines; a read by offset stays word for word.
		const short = run.action === "job" && offset === undefined && raw ? await core.call("output.digest", { text: raw }).catch(() => undefined) : undefined;
		const page = short?.dropped ? `${short.text.trimEnd()}\n[${short.dropped} routine lines are left out; offset 0 reads all]` : raw;
		if (offset === undefined) return { page: `${format.quote(page.slice(-PAGE), run)}\n[the end so far; offset 0 is the beginning]` };
		if (!page) return { page: "[nothing after this offset]" };
		return { page: `${format.quote(page, run)}\n[continue with offset ${after}]`, more: after };
	}

	async function cancel(id: string) {
		const { run } = await core.call("agent.cancel", { id });
		return reply(isLive(run) ? `Cancelling ${id}.` : `${id} had already ended: ${run.status}.`, run, []);
	}

	function onBranch(session: string): Run[] {
		return [...live.values()].filter((r) => owner(r) === session && !away.has(r.id));
	}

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
		core, sessionGuard, onBranch, background, hold, release,
		give: (run, to) => {
			anchors.delete(run);
			away.delete(run);
			owners.set(run, to);
			incoming.push(run);
		},
	});

	const goal = goals(pi, {
		core, sessionGuard, unconfirmed, known,
		command: async (ctx, line, expected, timeout) => {
			const run = await command(pi, core, ctx, line, expected, timeout);
			checks.add(run.id);
			return run;
		},
		waiting: () =>
			ready.size > 0 || reports.length > 0 ||
			[...background].some(([id, kind]) => {
				const run = live.get(id);
				return kind !== "advice" && !away.has(id) && run !== undefined && owner(run) === context?.sessionManager.getSessionId();
			}),
		leaving: () => passing.waiting,
		changed: () => hud.paint(),
		tell: (event) => notifier.notify(event),
		asks: (event) => notifier.asks(event),
	}, chosen.limited);

	/** Uses an account for its provider until Pi quits; the provider's name goes back. */
	async function use(ctx: ExtensionContext, id: string): Promise<void> {
		const { providers } = await core.call("providers.list", {});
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
			const listed = async () => {
				const { providers, models } = await core.call("providers.list", {});
				if (tab !== "models") return providers.map((p) => format.provider(p, true));
				const shown = providers.filter((p) => p.program).map((p) => format.models(p, models, all));
				return [...shown, ...(all ? [] : format.hidden(models, "/oms models all"))];
			};
			const body =
				tab === "agents"
					? (await core.call("agent.list", { limit: 30 })).runs.map(format.line)
					: tab === "projects"
						? (await core.call("projects.overview", { cwd: ctx.cwd, sessions: await terminals() })).projects.map(
								(p) => `${p.current ? "*" : " "} ${format.clean(p.name)}  ${p.summary}`,
							)
						: tab === "memory"
						? [(await core.call("memory.recall", { cwd: ctx.cwd, obsolete: true })).text || "No notes."]
						: await listed();
			const main = tab === "providers" ? await mainLine(ctx) : undefined;
			if (main) body.unshift(main.text);
			ctx.ui.notify(body.join("\n") || (tab === "projects" ? "Nothing went on in any project this week." : "No agents yet."), "info");
			return;
		}
		// Escape closes the overlay immediately, not the goal mutation it just
		// sent. Do not let the next command overtake it on the multiplexed RPC.
		let pending: Promise<void> | undefined;
		const change = (op: () => Promise<void>) => {
			pending = pending ? pending.then(op, op) : op();
			return pending;
		};
		await ctx.ui.custom<void>(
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
						done: () => done(),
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
	}

	// Another extension may own a tool OMS relies on; the core cannot see that.
	function foreignTools(ctx: ExtensionContext): void {
		const others = pi.getAllTools().filter((tool) => ["bash", "read", "edit", "write"].includes(tool.name) && tool.sourceInfo.source !== "builtin");
		if (!others.length) return;
		const lines = others.map((tool) => `${tool.name} comes from ${tool.sourceInfo.source}, not from Pi.`);
		if (others.some((tool) => tool.name === "bash")) lines.push("Background commands and shortened command output are off while bash is not Pi's own.");
		ctx.ui.notify(lines.join("\n"), "warning");
	}

	pi.registerCommand("oms", {
		description: "Agent Hub: agents, projects, quota, models [all], doctor, cancel <id>, use <account>, paid [off [account]], footer oms|pi, hud auto|compact|minimal|sidebar|off, hud height auto|N, advisor off|manual|smart|always|now",
		getArgumentCompletions: (prefix) =>
			["agents", "projects", "quota", "models", "models all", "doctor", "cancel", "use", "paid", "paid off", "footer oms", "footer pi", "advisor now", ...HUDS.map((m) => `hud ${m}`), "hud height auto", ...MODES.map((m) => `advisor ${m}`)]
				.filter((value) => value.startsWith(prefix))
				.map((value) => ({ value, label: value })),
		async handler(args, ctx) {
			const [verb = "agents", value] = args.trim().split(/\s+/).filter(Boolean);
			try {
				if (verb === "cancel" && value) {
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
				} else if (verb === "advisor" && value === "now") {
					context = ctx;
					await advise(ctx, advisor.last);
				} else if (verb === "advisor" && MODES.includes(value as Mode)) {
					advisor.set((chosen.advisor = value as Mode));
					ctx.ui.notify(`Advisor ${value}: ${ADVISOR[value as Mode]}`, "info");
				} else {
					const tab = verb === "quota" || verb === "doctor" ? "providers" : verb;
					// The memory and schedules tabs are reached inside the Hub; they are no commands of their own.
					if (TABS.includes(tab as Tab) && tab !== "memory" && tab !== "schedules") {
						await open(ctx, tab as Tab, tab === "models" && value === "all");
						if (verb === "doctor") foreignTools(ctx);
					} else ctx.ui.notify(`Unknown: /oms ${args}. Try agents, projects, quota, models [all], doctor, cancel <id>, use <account>, paid [off], footer oms|pi, hud ${HUDS.join("|")}, hud height auto|N, advisor ${MODES.join("|")}|now`, "warning");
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
	pi.on("session_tree", (_event, ctx) => branch(ctx));
	pi.on("session_start", async (event, ctx) => {
		context = ctx;
		departing = false;
		branch(ctx);
		arrange();
		await gate(ctx);
		scheduling.arrive(ctx);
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
		const handed = await passing.arrive(ctx, (from) => goal.arrive(ctx, from));
		if (!handed) void goal.arrive(ctx, undefined, event.reason === "reload");
		if (!kept) return;
		// After a handoff the brief comes first, then the results.
		if (!handed) release();
		refresh();
	});
	// Its hooks come before the advisor's below, which then shares its looks.
	const { look, tool: changesTool } = changes(pi, core);
	pi.registerTool({ ...teamTool, exposure: "deferred" });
	const { tool: memoryTool } = memory(pi, core, sessionGuard, consent);
	const scheduling = schedules(pi, core, () => stale, goal.limited, sessionGuard, consent);

	/** Whether the user has other computers; while that is unknown their tool stays findable. */
	let machinesHere: boolean | undefined;
	/**
	 * Tools that few requests need wait until Pi's `tool_search` loads them, so that
	 * they are not in every request. Without that tool they are declared as usual.
	 */
	function arrange(): void {
		const search = pi.getAllTools().some((tool) => tool.name === "tool_search");
		const exposure = search ? "deferred" : "direct";
		pi.registerTool({ ...changesTool, exposure });
		pi.registerTool({ ...passing.tool, exposure });
		pi.registerTool({ ...goal.tool, exposure });
		pi.registerTool({ ...memoryTool, exposure });
		pi.registerTool({ ...teamTool, exposure });
		pi.registerTool({ ...scheduling.tool, exposure });
		pi.registerTool({ ...machinesTool, exposure: machinesHere === false ? "hidden" : exposure });
		pi.registerTool({ ...statusTool, promptGuidelines: [...(statusTool.promptGuidelines ?? []), ...(search ? [later(machinesHere === true)] : [])] });
		if (search && !pi.getActiveTools().includes("tool_search")) pi.setActiveTools([...pi.getActiveTools(), "tool_search"]);
		goal.declare();
	}
	/** Asks only a core that runs already: nothing starts one for this. */
	async function gate(ctx: ExtensionContext): Promise<void> {
		if (!core.started || stale) return;
		const reply = await within(1500, core.call("machines.status", { cwd: ctx.cwd }).catch(() => undefined));
		if (!reply || reply.machines.length > 0 === machinesHere) return;
		machinesHere = reply.machines.length > 0;
		arrange();
	}
	pi.on("resources_discover", (_event, ctx) => gate(ctx));

	/** Asks for a review whose result waits for the next prompt. It starts no turn, so it cannot repeat itself. */
	async function advise(ctx: ExtensionContext, range?: string, leaf = ctx.sessionManager.getLeafId?.() ?? null): Promise<void> {
		const what = range ? "the changes attached below, made" : "the uncommitted changes, made";
		const task = `Review ${what} for this request. Report only defects that matter; if there are none, answer NO FINDINGS.\n\n${advisor.prompt}`;
		const { run, duplicate } = await start({ ...base(ctx), action: "review", task, ...(range ? { base: range } : {}) });
		if (!duplicate) announce(run.id, "advice", leaf);
	}

	const troubled = (ctx: ExtensionContext) => (error: Error) => ctx.ui.notify(`Advisor: ${error.message}`, "warning");
	pi.on("before_agent_start", (event, ctx) => {
		return advisor.begin(look(ctx), event.messageType === "custom" ? undefined : event.prompt).catch(troubled(ctx));
	});
	pi.on("tool_result", (event) => advisor.ran(event.toolName, event.input, event.isError, event.content));
	pi.on("agent_settled", async ({ aborted }, ctx) => {
		working = false;
		try {
			const leaf = ctx.sessionManager.getLeafId?.() ?? null;
			const found = await advisor.settle(look(ctx));
			// Starting can take seconds of probing; Pi need not wait for it.
			if (found?.run) {
				const asked = advise(ctx, found.base, leaf).catch(troubled(ctx));
				// Only a review that has started can follow into the next session.
				if (passing.waiting) await asked;
			} else if (found) ctx.ui.notify(`Worth a review: ${found.why}. /oms advisor now asks another model.`, "info");
		} catch (error) {
			troubled(ctx)(error as Error);
		}
		passing.settled(aborted, ctx);
		if (!passing.waiting) rest(aborted);
		// A check can take long; Pi need not wait for it.
		void goal.settled(ctx, aborted);
	});
	pi.on("session_shutdown", async (event) => {
		// Who quits is at Pi; after /new or /reload a notice still due goes out now.
		if (event.reason !== "quit") await notifier.flush();
		notifier.close();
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
		shelf[KEPT] = { core, protocol: core.protocol, live, background, groups, owners, anchors, missed };
	});
}
