// Work the user asks for later. The model turns their words into a schedule; the
// core keeps it, fires it and holds it to its rules. What starts agents or repeats
// is stored only after the user's yes in a dialog, to exactly what it shows.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { type Consent, denied, type SessionGuard } from "./consent.ts";
import { type Core, stateBytes, stateRoot } from "./core.ts";
import * as format from "./format.ts";
import { inspect } from "./main.ts";
import { ACTIONS, DAYS, RUN_CONDITIONS, type Fire, type Schedule, type ScheduleRequest } from "./protocol.ts";

const WHAT = ["survival", "add", "list", "pause", "resume", "cancel"] as const;
/** What the model may say of a new schedule; where and whose come from Pi alone. */
const ASKED = ["at", "in_minutes", "every_minutes", "daily", "days", "after_run", "after_condition", "watch", "ci", "until", "remind", "task", "provider", "model"] as const;
const SHOWN = "oms-schedule";
/** Runs that end within this time share a message, and so a model call. */
export const TOGETHER_MS = 400;
const one = <T extends string>(values: readonly T[]) => Type.Optional(Type.Unsafe<T>({ type: "string", enum: values }));

/** A moment as the local clock shows it. */
export const clock = (t: number): string => {
	const d = new Date(t * 1000);
	const two = (n: number) => String(n).padStart(2, "0");
	return `${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
};

export function when(s: Schedule): string {
	const w = s.when;
	switch (w.kind) {
		case "at":
			return `once at ${clock(w.at)}`;
		case "every":
			return `every ${w.minutes} min`;
		case "daily":
			return `daily ${w.at}${w.days.length ? ` on ${w.days.join(", ")}` : ""}`;
		case "after_outcome":
			return `when ${w.run} has status ${w.on.replaceAll("_", " ")}`;
		case "after_run":
			return `when ${w.run} ends`;
		case "watch":
			return `when ${w.event}`;
		case "ci":
			return `when CI of ${w.commit.slice(0, 8)} ${w.on === "failed" ? "fails" : "ends"}`;
	}
}

export const work = (s: Schedule) =>
	s.do.kind === "remind" ? `remind: ${s.do.text}` : `${s.do.action}${s.do.provider ? ` on ${s.do.provider}` : ""}${s.do.model ? `, ${s.do.model}` : ""}: ${s.do.task}`;
/** Each line starts with "| ", so none can pass for OMS's own. */
const quote = (words: string) => format.clean(words).split("\n").map((l) => `| ${l}`).join("\n");

export function line(s: Schedule): string {
	const next = s.state === "active" ? s.next_due : null;
	const end = s.until ? ` · until ${clock(s.until)}` : "";
	const why = s.state !== "active" && s.why ? ` (${s.why})` : "";
	// A one-shot is done firing, not necessarily done running.
	const last = s.state === "done" && s.do.kind === "agent" ? s.history.at(-1) : undefined;
	const state = last ? `${last.outcome}${last.run ? ` ${last.run}` : ""}${last.status ? ` ${last.status}` : ""}` : s.state + why;
	return format.clean(`${s.id} ${state} · ${when(s)}${next ? ` · next ${clock(next)}` : ""}${end} · ${work(s).split("\n", 1)[0]}`);
}

export function fireLine(f: Fire): string {
	const late = f.late_secs ? `, ${Math.round(f.late_secs / 60)} min late` : "";
	const run = f.run ? ` ${f.run}${f.status ? ` ${f.status}` : ""}` : "";
	return format.clean(`${clock(f.at)} ${f.outcome.replace("_", " ")}${run}${late}${f.note ? `: ${f.note}` : ""}`);
}

/** Runs on other computers whose end the core still has to tell this session. */
export function abroad(session: string): string[] {
	const dir = join(stateRoot(), "remote");
	const own = (name: string) => {
		try {
			return name.endsWith(".tell") && readFileSync(join(dir, name), "utf8").split("\n", 1)[0] === session;
		} catch {
			return false; // It was told just now.
		}
	};
	try {
		return readdirSync(dir).filter(own).map((name) => name.slice(0, -".tell".length));
	} catch {
		return [];
	}
}
/** The end of such a run, which comes as a fire of no schedule. */
const remote = (s: Schedule): boolean => s.when.kind === "after_run" && s.when.run === s.id;

/** What the model reads of a fire, or of the last of several. Its words, and what a run or check said, come quoted as data. */
function told(s: Schedule, f: Fire, times: number): string {
	const again = times > 1 ? `; came due ${times} times, last ${clock(f.due)}` : "";
	const head = format.clean(`[OMS schedule ${s.id}, ${when(s)}, set ${clock(s.created_at)}${again}${f.late_secs ? `; ${Math.round(f.late_secs / 60)} min late` : ""}]`);
	const note = f.note ? `\nIts note, as data:\n${quote(f.note)}` : "";
	if (remote(s) && s.do.kind === "remind")
		return `[OMS run ${s.id} on another computer, started ${clock(s.created_at)}] It ended: ${f.status}. \`oms attach ${s.id}\` shows its output.\nIts machine and command, as data:\n${quote(s.do.text)}${note}`;
	if (f.outcome === "reminded" && s.do.kind === "remind")
		return `${head}\nReminder set earlier in this session:\n${quote(s.do.text)}`;
	if (f.outcome === "ended" && f.run)
		return `${head} The run it started, ${f.run}, ended: ${f.status}. \`oms_agents\` action result with id ${f.run} reads its report.${note}`;
	return `${head} ${f.outcome.replace("_", " ")}.${note}`;
}

/** The dialog for what repeats: the work, when, and until when. */
function question(s: Schedule): [string, string] {
	const title = `${s.do.kind === "agent" ? "Run this agent" : "Remind"} ${when(s)}?`;
	const first = s.next_due ? `\nFirst: ${clock(s.next_due)}` : "";
	const end = s.until ? `\nUntil: ${clock(s.until)}, unless cancelled earlier` : "\nUntil cancelled";
	const who = s.do.kind === "agent" ? `\n${s.do.action} in ${s.cwd}, on your subscriptions only; it waits rather than pays.` : "";
	return [title, format.clean(`${work(s)}\nWhen: ${when(s)}${first}${end}${who}`)];
}

export function schedules(pi: ExtensionAPI, core: Pick<Core, "call" | "started">, stale: () => boolean, limited: () => boolean, leaving: () => boolean, sessionGuard: SessionGuard, consent: Pick<Consent, "confirmed">) {
	const text = (body: string) => ({ content: [{ type: "text" as const, text: body }], details: {} });
	const tool = defineTool({
		name: "oms_schedule",
		label: "OMS schedule",
		description:
			"Schedule work for later, again and again, or when something happens: a reminder to this session, or an agent (ask, review, verify, " +
			"delegate) on the user's subscriptions, never paid. For: later, tomorrow at 9, in two hours, every N minutes, each morning, daily, " +
			"when a run, background command or remote job ends (after_run with its id, optional after_condition for a specific outcome or verified required results), when CI ends or fails (ci). Reminders can watch " +
			"online:NAME, gpu:NAME:KIND or quota:LOGIN for up to 7 days. " +
			"add takes exactly one of at (YYYY-MM-DDTHH:MM, local time), in_minutes, every_minutes (5 or more), daily (HH:MM, days optional), " +
			"after_run, watch or ci, and remind (its words) or task. until ends it. OMS asks the user only before repeats. " +
			"survival explains shutdown and reconnect. To outlive Pi, use in_minutes:0. list with id shows fires; pause, resume and cancel take schedule id. Stop a running worker with oms_agents cancel by run id.",
		parameters: Type.Object({
			action: Type.Unsafe<(typeof WHAT)[number]>({ type: "string", enum: WHAT }),
			id: Type.Optional(Type.String()),
			at: Type.Optional(Type.String()),
			in_minutes: Type.Optional(Type.Integer()),
			every_minutes: Type.Optional(Type.Integer()),
			daily: Type.Optional(Type.String()),
			days: Type.Optional(Type.Array(Type.Unsafe<(typeof DAYS)[number]>({ type: "string", enum: DAYS }))),
			after_run: Type.Optional(Type.String()),
			after_condition: one(RUN_CONDITIONS),
			watch: Type.Optional(Type.String()),
			ci: one(["done", "failed"] as const),
			until: Type.Optional(Type.String()),
			remind: Type.Optional(Type.String()),
			task: Type.Optional(Type.String()),
			agent: one(ACTIONS),
			provider: Type.Optional(Type.String()),
			model: Type.Optional(Type.String()),
		}),
		async execute(_id, params, signal, _onUpdate, ctx) {
			if (stale()) throw new Error("OMS was updated: type /reload, then schedule it.");
			const { action, id, agent } = params;
			const session = ctx.sessionManager.getSessionId();
			const current = sessionGuard(session, signal);
			const { cwd } = ctx;
			// The dialog is where the user's yes comes from; without one nothing that needs it is stored.
			const yes = async ([title, message]: [string, string]) => {
				if (!ctx.hasUI) throw new Error("This needs the user's yes, which OMS can ask only in Pi's interactive or RPC mode; nothing was scheduled. What happens once needs none.");
				return consent.confirmed(ctx, current, title, message, signal);
			};
			if (action === "survival") {
				const { timer } = await core.call("schedule.list", { session, cwd });
				if (!timer.survival) return text("Update OMS for execution lifetimes.");
				return text(`${timer.survival}\nUser startup: ${timer.startup ? "installed" : "not installed"}. Timer: ${timer.armed ? "active" : "inactive"}.`);
			}
			if (action === "list" && id) {
				const [s] = (await core.call("schedule.list", { id })).schedules;
				return text(s?.history.length ? s.history.map(fireLine).join("\n") : "It has not fired yet.");
			}
			if (action === "list") {
				const { schedules, timer } = await core.call("schedule.list", { session, cwd });
				if (!schedules.length) return text("Nothing is scheduled.");
				const agents = schedules.some((s) => s.do.kind === "agent" && s.state === "active");
				const note = agents && timer && !timer.armed && timer.note ? `\n${format.clean(timer.note)}` : "";
				return text(schedules.map(line).join("\n") + note);
			}
			if (action !== "add") {
				if (!id) throw new Error(`${action} needs the id of a schedule.`);
				// Only resuming can need the user's yes, to what is stored. The core refuses an unknown id itself.
				const s = action === "resume" ? (await core.call("schedule.list", { id })).schedules[0] : undefined;
				if (action === "resume" && !s) throw new Error(`no schedule \`${id}\``);
				const ask = s?.when.kind === "every" || s?.when.kind === "daily";
				const answer = ask ? await yes(question(s)) : "yes";
				if (answer !== "yes") return text(denied(answer, "it stays paused"));
				current();
				const { schedule } = await core.call("schedule.set", { id, op: action, ...(ask ? { approved: true } : {}) });
				return text(line(schedule));
			}
			// Stored as given: words that cleaning would change are refused, not altered.
			for (const words of [params.remind, params.task]) {
				if (words !== undefined && format.clean(words) !== words) throw new Error("Its words hold control characters; say it without them.");
			}
			const request: ScheduleRequest = { session, cwd, ...(agent ? { action: agent } : {}) };
			for (const key of ASKED) if (params[key] !== undefined) Object.assign(request, { [key]: params[key] });
			const { schedule: shown, needs_approval, digest } = await core.call("schedule.set", { ...request, dry_run: true });
			const immediate = request.in_minutes === 0;
			const answer = needs_approval ? await yes(question(shown)) : "yes";
			if (answer !== "yes") return text(denied(answer, "nothing was scheduled"));
			current();
			const { schedule, note } = await core.call("schedule.set", { ...request, ...(needs_approval ? { approved: true, digest: digest ?? undefined, until: shown.until ?? undefined } : {}) });
			const saved = text(`Scheduled: ${line(schedule)}${note ? `\n${format.clean(note)}` : ""}`);
			// It is already saved. A late reply must not move a shared core's
			// inbox back to the outgoing session or invite a second submission.
			try { current(); } catch { return saved; }
			// The first schedule did not exist when session_start checked the book.
			arrive(ctx);
			if (note) ctx.ui.notify(`${schedule.id}: ${format.clean(note)}`, "warning");
			else if (immediate) ctx.ui.notify(`Scheduled ${schedule.id} now. See its run ID in /oms → schedules; stop the worker in agents.`, "info");
			else ctx.ui.notify(`Scheduled ${schedule.id}: ${when(schedule)}. The Agent Hub (/oms) lists, pauses and cancels it.`, "info");
			return saved;
		},
	});

	type Fired = { schedule: Schedule; fire: Fire };
	/** What a message keeps of each fire that it tells. */
	type Receipt = { schedule?: Partial<Schedule>; fire?: Partial<Fire> };
	// Pi queues a follow-up before appending it. Its own session entry is the
	// receipt, also after a crash between that append and the core's ack.
	const waiting = new Map<string, { id: string; due: number }>();
	function reconcile(ctx: ExtensionContext): void {
		if (!waiting.size) return;
		const session = ctx.sessionManager.getSessionId();
		const current = sessionGuard(session);
		for (const entry of ctx.sessionManager.getBranch()) {
			if (entry.type !== "custom_message" || entry.customType !== SHOWN) continue;
			const { more = [], ...first } = (entry.details ?? {}) as Receipt & { more?: Receipt[] };
			for (const seen of [first, ...more]) {
				if (seen.schedule?.session !== session) continue;
				const key = `${seen.schedule.id}:${seen.fire?.due}`;
				const receipt = waiting.get(key);
				if (!receipt) continue;
				waiting.delete(key);
				void core.call("schedule.set", { ...receipt, op: "delivered" }).catch(() => {
					// A turn that then attached the run has taken that notice already.
					if (receipt.id.startsWith("m")) return;
					// A late failure must not use a context whose session has left. The
					// book keeps the fire, so reopening that session can still confirm it.
					try { current(); } catch { return; }
					ctx.ui.notify(`Could not confirm delivery of ${receipt.id}. The schedule remains in the Agent Hub.`, "warning");
				});
			}
		}
	}
	pi.on("agent_settled", ({ aborted }, ctx) => {
		reconcile(ctx);
		// The user stopped this turn, so OMS starts none right after it.
		if (!leaving()) flush(ctx, aborted);
		// The turn may have started the first one, and a new core does not know the session yet.
		if (abroad(ctx.sessionManager.getSessionId()).length) arrive(ctx);
	});

	let opened = Date.now() / 1000;
	/** What fired and waits for an idle moment. */
	const ends: Fired[] = [];
	const read = new Set<string>(); // ends that the model has read itself
	let soon: NodeJS.Timeout | undefined;
	pi.on("session_shutdown", ({ reason }, ctx) => {
		clearTimeout(soon);
		// A session that a handoff goes on with is told instead.
		if (leaving()) return;
		// The book tells a schedule's fire again, with its turn, but not to a core that a reload keeps.
		if (reason !== "reload") ends.splice(0, ends.length, ...ends.filter(({ schedule }) => remote(schedule)));
		flush(ctx, true);
	});
	/** What an attach has shown since is no news any more. */
	function flush(ctx: ExtensionContext, quiet = false): void {
		const left = ends.length ? abroad(ctx.sessionManager.getSessionId()) : [];
		const news = ends.splice(0).filter(({ schedule }) => !remote(schedule) || left.includes(schedule.id));
		if (news.length) send(news, ctx, quiet);
	}

	function fired(one: Fired, ctx: ExtensionContext | undefined): void {
		const { schedule, fire } = one;
		if (!ctx || schedule.session !== ctx.sessionManager.getSessionId()) return;
		const key = `${schedule.id}:${fire.due}`;
		if (waiting.has(key)) return;
		// Keep only IDs, never another copy of the schedule history. If Pi never
		// appends a receipt, the book still holds the fire for a later session load.
		if (waiting.size >= 4096) waiting.delete(waiting.keys().next().value!);
		waiting.set(key, { id: schedule.id, due: fire.due });
		reconcile(ctx);
		if (!waiting.has(key)) return;
		ends.push(one);
		const due = () => {
			// Not queued in Pi while the model works: Escape empties that queue.
			if (leaving() || !ctx.isIdle()) soon = setTimeout(due, TOGETHER_MS).unref();
			else {
				soon = undefined;
				flush(ctx);
			}
		};
		// One look often sees several fires, after days all that came due, and each message would be a turn of its own.
		soon ??= setTimeout(due, TOGETHER_MS).unref();
	}

	function send(all: Fired[], ctx: ExtensionContext, quiet = false): void {
		const [first, ...more] = all.map(({ schedule: { id, session }, fire: { due } }) => ({ schedule: { id, session }, fire: { due } }));
		const details = { ...first, ...(more.length ? { more } : {}) };
		// A reminder that came due again and again unheard says the same each time.
		const last = new Map<string, { one: Fired; times: number }>();
		for (const one of all) {
			const key = one.schedule.id + (one.fire.outcome === "reminded" ? "" : `:${one.fire.due}`);
			last.set(key, { one, times: (last.get(key)?.times ?? 0) + 1 });
		}
		const content = [...last.values()].map(({ one, times }) => told(one.schedule, one.fire, times)).join("\n\n");
		const message = { customType: SHOWN, content, display: true, details };
		// Consent to schedule work is not consent to spend on a model turn.
		const free = /^(verified_subscription|local)$/.test(inspect(ctx)?.billing ?? "");
		// Nor is opening a session, for what ended elsewhere before that.
		const calm = all.every(({ schedule, fire }) => fire.status === "cancelled" || (remote(schedule) && (fire.at < opened || read.delete(schedule.id))));
		if (quiet || limited() || !free || calm) {
			pi.sendMessage(message, { triggerTurn: false });
			reconcile(ctx);
		} else {
			pi.sendMessage(message, { deliverAs: "followUp", triggerTurn: true });
		}
	}

	/** After a handoff the ends of these runs are told here. */
	async function take(runs: string[], ctx: ExtensionContext): Promise<void> {
		const session = ctx.sessionManager.getSessionId();
		const current = sessionGuard(session);
		opened = 0; // What ended during the handoff is news here.
		const failed: Error[] = [];
		// One after the other: the core refuses more than 64 calls at once, and a sweep can be larger.
		for (const id of runs) await core.call("schedule.set", { id, op: { take: session } }).catch((error: Error) => failed.push(error));
		try { current(); } catch { return; }
		if (failed[0]) ctx.ui.notify(`The end of a run on another computer may be told only to the earlier session: ${format.clean(failed[0].message)}`, "warning");
		arrive(ctx);
	}

	/** At a session's start the core learns where it is and tells what fired meanwhile. None is started where nothing can be. */
	function arrive(ctx: ExtensionContext): void {
		const session = ctx.sessionManager.getSessionId();
		if (stale() || (ctx.mode !== "tui" && ctx.mode !== "rpc")) return;
		if (!core.started && !stateBytes("schedules/book.json") && !abroad(session).length) return;
		void core.call("schedule.list", { session, cwd: ctx.cwd }).catch(() => {});
	}

	return { tool, fired, arrive, take, known: (id: string) => void (read.size < 4096 && read.add(id)) };
}
