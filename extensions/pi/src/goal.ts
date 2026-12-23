// A goal of the session: work that goes on across turns until it is met. The main
// model sets it with `oms_goal` when the user asks for such work; the core keeps it
// and applies the limits. When a turn has settled this side checks it and goes on with
// a message the user sees. The user pauses, resumes or ends it in the Agent Hub, and
// Escape pauses it; the model clears an active one when the user says so, and sets a
// new one over a paused or stopped one only in a turn the user began.
import { defineTool, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { SessionGuard } from "./consent.ts";
import type { Core } from "./core.ts";
import * as format from "./format.ts";
import type { Event } from "./notify.ts";
import { type CheckTurn, type Goal, type GoalOp, isLive, type Methods, type Run } from "./protocol.ts";

export interface GoalHost {
	sessionGuard: SessionGuard;
	core: Pick<Core, "call" | "started" | "sandbox">;
	/** Starts a command as `bash` with background would; nobody is told of its end. */
	command(ctx: ExtensionContext, line: string, expected: CheckTurn, timeout: number): Promise<Run>;
	/** Returns what tells the user that a cancel failed. It says nothing once the session or branch that is open now was left. */
	unconfirmed(ctx: ExtensionContext): (id: string, error: Error) => void;
	/** Work of this session whose end starts a turn or is told anyway. */
	waiting(): boolean;
	/** A handoff takes over when this turn has ended. */
	leaving(): boolean;
	/** The goal or what it does changed. */
	changed(): void;
	/** Tells the user, also away from Pi, that the goal ended or waits for them. */
	tell(event: Event): void;
	/** The same of a question, while it waits: what it returns is called once it does not. */
	asks(event: Event): () => void;
}

/** What Pi's model says when a limit that resets, not the request, is the trouble. */
const LIMIT = /usage limit|rate.?limit|too many requests|(?<![0-9])429(?![0-9])/i;
/** A plan or bill that waiting does not mend. */
const HARD = /insufficient_quota|billing hard limit|billing details|exceeded your current quota|payment required/i;
const AGAIN = /try again in ~?(\d+) ?min/i;
const NAME = "oms_goal";
const ACTIONS = ["set", "update", "tick", "clear", "status"] as const;

/** The goal in a few words for the HUD: how it stands and how far, which no narrow line may cut off, then what it is. */
export function describe(goal: Goal, note?: string): string {
	const what = goal.objective.replace(/\s+/g, " ");
	const state =
		goal.state === "paused" && goal.until ? `paused until ${format.clock(goal.until)}` : goal.state === "active" && note ? note : goal.state;
	return `${state} · turn ${goal.turns}/${goal.max_turns} · ${what.length > 60 ? `${what.slice(0, 59)}…` : what}`;
}

/** All of it, for the model and the user. */
export function report(goal: Goal): string {
	const how = goal.check ? `check: ${goal.check} exits 0` : goal.ci ? "check: the checks of the commit here pass on GitHub" : "";
	const items = goal.items.map((item, at) => {
		const mark = item.done ? (item.verified ? "[x]" : "[~]") : "[ ]";
		const label = item.verified ? "verified" : item.run ? (item.verification ?? "unverified") : "claimed";
		const by = item.evidence ? ` (${label}: ${item.evidence})` : "";
		return `  ${mark} ${at + 1}. ${item.text}${item.command ? ` (run: ${item.command})` : ""}${item.worker ? ` (worker: ${item.worker})` : ""}${by}`;
	});
	const limits = [
		`turn ${goal.turns}/${goal.max_turns}`,
		goal.max_tokens ? `${goal.tokens} of ${goal.max_tokens} tokens` : "",
		goal.deadline ? `until ${format.clock(goal.deadline)}` : "",
		goal.max_workers ? `${goal.max_workers} agents at once` : "",
	];
	const why = goal.reason ? ` (${goal.reason})` : "";
	const until = goal.until ? ` until ${format.clock(goal.until)}` : "";
	const last = goal.checks.at(-1);
	const lines = [
		`goal: ${goal.objective}`,
		how,
		...(items.length ? ["criteria:", ...items] : []),
		goal.stop_when ? `stop and report if: ${goal.stop_when}` : "",
		`${goal.state}${until}${why} · ${limits.filter(Boolean).join(" · ")}`,
		goal.check_run ? `check reserved: ${goal.check_run} (not yet settled)` : "",
		last ? `last check: ${last.said}` : "",
		goal.progress ? `progress: ${goal.progress}` : "",
	];
	return format.clean(lines.filter(Boolean).join("\n"));
}

export function goals(pi: ExtensionAPI, host: GoalHost, limited = false) {
	const { core } = host;
	let goal: Goal | undefined;
	let context: ExtensionContext | undefined;
	/** Counts turns: a check that ends after another turn began says nothing. */
	let turn = 0;
	let turnTools = 0;
	let turnTokens = 0;
	let failure: string | undefined;
	let continued = false;
	/** The turn in which the model stopped the goal: it stays for the user past that turn's end. */
	let ended: number | undefined;
	/** What it does between turns, such as waiting for CI. */
	let note: string | undefined;
	let timer: NodeJS.Timeout | undefined;
	let checking: number | undefined;
	let queued: number | undefined;
	/** The turn whose result was settled: idle() and settled() can both ask for it. */
	let judged: number | undefined;
	/** The check command running now. */
	let job: { id: string; owner: { session: string; goal_id: string; turn: number }; failed: ReturnType<GoalHost["unconfirmed"]> } | undefined;
	/** The user spoke in this turn, so the model may set a goal over a paused or stopped one. */
	let unlocked = false;
	/** The user spoke in this turn, so the model may end an active goal. */
	let theirs = false;
	/** The next turn is a handoff's brief, which only seems to be the user's. */
	let handed = false;
	/** Why the goal of this session cannot be read: the Agent Hub shows it, and ends it. */
	let unreadable: string | undefined;

	const session = () => context?.sessionManager.getSessionId() ?? "";
	/** Where `tool_search` finds it, it is declared only while a goal runs: its schema costs every request. */
	const declare = () => {
		if (!pi.getAllTools().some((tool) => tool.name === "tool_search")) return;
		const tools = pi.getActiveTools();
		const wanted = goal?.state === "active" || goal?.state === "paused";
		if (tools.includes(NAME) !== wanted) pi.setActiveTools(wanted ? [...tools, NAME] : tools.filter((name) => name !== NAME));
	};
	const show = (next: Goal | null | undefined, doing?: string) => {
		goal = next ?? undefined;
		note = doing;
		declare();
		host.changed();
	};
	async function update(op: GoalOp): Promise<Methods["goal.update"][1]> {
		const owner = session();
		const current = host.sessionGuard(owner);
		current();
		const reply = await core.call("goal.update", { session: owner, ...op });
		current();
		show(reply.goal);
		return reply;
	}
	/** An end or a pause the user did not ask for: Pi shows it, but the user may not look. */
	const tell = (g: Goal | null | undefined) => {
		if (!g || g.state === "active") return;
		// Away from Pi: how it stands, not what it is about or what failed.
		const text = `after ${g.turns} turn${g.turns === 1 ? "" : "s"}${g.until ? `; it goes on at ${format.clock(g.until)}` : ""}`;
		host.tell({ key: `goal:${session()}:${g.started_at}:${g.state}:${g.turns}:${g.reason}`, title: `OMS: goal ${g.state}`, text });
	};
	let questions = 0;
	const say = (content: string, turn: boolean) =>
		pi.sendMessage({ customType: "oms-goal", content: format.clean(content), display: true, details: { goal } }, { triggerTurn: turn });
	const toward = (g: Goal) => {
		// One without a command can only be claimed.
		const left = g.items.filter((item) => item.command && !item.verified).map((item) => `${item.text} (${item.command})`);
		const parts = [
			`continue toward: ${g.objective}. Turn ${g.turns + 1} of at most ${g.max_turns}.`,
			left.length ? `Criteria not verified: ${left.join("; ")}; run each command in the background and tick it with oms_goal and the run's id.` : "",
			g.stop_when ? `If ${g.stop_when}: tell the user what was done and what is left, and clear it with oms_goal, which stops it for the user to end or resume.` : "",
			g.idle > 0 ? `${g.idle} continuation${g.idle > 1 ? "s" : ""} in a row called no tool; at 3 the goal stops.` : "",
			g.same > 0 ? `The check failed the same way ${g.same + 1} times in a row: try another approach; at 6 the goal stops.` : "",
		];
		return parts.filter(Boolean).join(" ");
	};

	/** Stops a check that runs, whose result nobody waits for any more. If that fails it may go on beside the next turn. */
	const halt = () => {
		const check = job;
		job = undefined;
		if (check) void core.call("agent.cancel", { id: check.id }).catch((error: Error) => check.failed(`goal check ${check.id}`, error));
	};
	/** A paused goal goes on at the reset of its plan, while this session is open. */
	function arm(): void {
		clearTimeout(timer);
		timer = undefined;
		const paused = goal;
		if (paused?.state !== "paused" || !paused.until || !context) return;
		const owner = session();
		timer = setTimeout(() => {
			if (session() !== owner || goal?.id !== paused.id || goal?.turns !== paused.turns || goal?.until !== paused.until) return;
			void wake(paused).catch((error: Error) => {
				if (session() === owner) context?.ui.notify(`goal: ${error.message}`, "warning");
			});
		}, Math.max(0, paused.until * 1000 - Date.now()));
		timer.unref();
	}
	// Timers and model requests have the same authority. Only an explicit
	// Hub action may grant a stopped goal a fresh budget.
	function resumeAfterReset(paused: Goal) {
		if (!paused.id) throw new Error("Cannot identify the paused goal. Reload OMS and check the Agent Hub.");
		return update({ op: "resume", model: true, goal_id: paused.id, turn: paused.turns });
	}
	async function wake(paused: Goal): Promise<void> {
		if (goal?.state !== "paused") return;
		const { goal: g } = await resumeAfterReset(paused);
		if (g?.state === "active" && context?.isIdle() && !context.hasPendingMessages()) say(`goal: its plan has reset; ${toward(g)}`, true);
	}

	async function pause(reason: string, limit = false): Promise<Goal | null> {
		const minutes = Number(AGAIN.exec(failure ?? "")?.[1]);
		const until = limit && minutes >= 0 ? Math.round(Date.now() / 1000 + minutes * 60) : undefined;
		const main = context?.model ? `${context.model.provider}/${context.model.id}` : undefined;
		const { goal: g } = await update({ op: "pause", ...(goal?.id ? { goal_id: goal.id, turn: goal.turns } : {}), reason, ...(limit ? { limit, ...(until ? { until } : {}), ...(main ? { main_provider: main } : {}) } : {}) });
		halt();
		arm();
		if (g?.state === "paused") context?.ui.notify(`goal paused: ${g.reason}${g.until ? `; it goes on at ${format.clock(g.until)}` : ""}.`, "warning");
		else if (g) context?.ui.notify(`Goal stopped: ${g.reason}.`, "warning");
		return g;
	}

	/** Runs the check of the goal and applies the rules, unless a turn began meanwhile. */
	async function judge(ctx: ExtensionContext, mine: number): Promise<void> {
		// One check at a time; one asked for a later turn runs after it.
		if (checking !== undefined) {
			if (mine !== checking) queued = mine;
			return;
		}
		checking = mine;
		try {
			await check(ctx, mine);
		} finally {
			checking = undefined;
		}
		const next = queued;
		queued = undefined;
		if (next === turn) await judge(ctx, next);
	}
	async function check(ctx: ExtensionContext, mine: number): Promise<void> {
		const g = goal;
		if (g?.state !== "active" || judged === mine) return;
		/** The goal was settled, changed or replaced while it was checked. */
		const moved = () => judged === mine || goal?.started_at !== g.started_at || goal.id !== g.id || goal.turns !== g.turns || goal.state !== "active";
		let said = "";
		let checked: Run | undefined;
		let proof: string | undefined;
		let why = "";
		if (g.check) {
			show(g, "checking");
			// A check that hangs ends by its limit, or with the goal's time.
			const left = g.deadline === null ? Number.POSITIVE_INFINITY : g.deadline - Date.now() / 1000;
			if (!g.id) throw new Error("Cannot identify this goal. Reload OMS before running its check.");
			if ((pi.getSettings().shellCommandPrefix || null) !== (g.prefix || null)) {
				return tell(await pause("the approved check changed (shell prefix); restore the setting before resuming or set a new goal"));
			}
			const owner = session();
			const current = host.sessionGuard(owner);
			const failed = host.unconfirmed(ctx);
			const started = await host.command(ctx, g.check, { id: g.id, turn: g.turns }, Math.max(1, Math.ceil(Math.min(g.check_secs || 1800, left))));
			current();
			// job.start returns the initial running snapshot for new checks.
			// A terminal receipt belongs to an earlier client or turn.
			if (!isLive(started)) {
				if (goal?.id === g.id && goal.turns === g.turns && goal.state === "active") tell(await pause(`check ${started.id} belongs to an earlier turn; inspect it before resuming`));
				return;
			}
			job = { id: started.id, owner: { session: owner, goal_id: g.id, turn: g.turns }, failed };
			if (turn !== mine) halt();
			const { run } = await core.call("agent.wait", { id: started.id }).finally(() => {
				if (job?.id === started.id) job = undefined;
			});
			current();
			// The core decides from the run itself; this only picks what the model is shown.
			proof = run.id;
			const met = run.status === "succeeded" && run.exit_code === 0;
			said = `${g.check}: ${run.exit_code === null ? run.status : `exit ${run.exit_code}`}`;
			if (!met && run.summary) checked = run;
			why = likely(run);
		} else if (g.ci && g.head !== null) {
			const current = host.sessionGuard(session());
			const { reading, again_secs } = await core.call("github.status", { cwd: ctx.cwd, refresh: true });
			current();
			const hosted = reading?.error ? undefined : reading?.value;
			const state = hosted?.checks.state;
			// Past its deadline it is settled as it stands, which ends it.
			const late = g.deadline !== null && g.deadline * 1000 <= Date.now();
			if (state === "pending" && hosted?.pushed_at && !late) {
				// A later turn checks for itself, and the timer of a paused goal is its plan's reset.
				if (turn !== mine || moved()) return show(goal);
				// GitHub's checks take their time; no model turn is spent on waiting.
				show(goal, "waiting for CI");
				clearTimeout(timer);
				// Pi can have left during that look; its tools are not to be used then.
				timer = setTimeout(() => turn === mine && void judge(ctx, mine).catch(() => context && show(goal)), (again_secs ?? 30) * 1000);
				timer.unref();
				return;
			}
			const bad = hosted?.checks.bad.map((check) => check.name).slice(0, 5).join(", ");
			said = !hosted ? (reading?.error?.message ?? "no GitHub repository here") : !hosted.pushed_at ? "this commit is not on GitHub yet" : `CI ${state}${bad ? `: ${bad}` : ""}`;
		}
		// Another turn, or a change to the goal, while it was checked.
		if (moved()) return show(goal);
		if (turn !== mine || !ctx.isIdle() || ctx.hasPendingMessages()) {
			if (proof) return tell(await pause(`check ${proof} interrupted by another turn; inspect it before resuming`));
			return show(goal);
		}
		judged = mine;
		// The same failure twice is the same result and the same end of the output, timings aside.
		const signature = `${said}\n${checked?.summary.slice(-500) ?? ""}`.replace(/\d+/g, "#");
		const { goal: next, next: what } = await update({ op: "settle", goal_id: g.id, turn: g.turns, tools: turnTools, tokens: turnTokens, continued, ...(proof ? { run: proof } : {}), said, signature });
		if (!next) return;
		if (next.state === "paused") return ctx.ui.notify(`Goal paused: ${next.reason}.`, "warning");
		if (what === "none") return;
		if (what !== "continue") tell(next);
		const last = next.checks.at(-1)?.said;
		if (what === "continue") {
			const tail = checked ? `\n${format.quote(checked.summary, checked)}` : "";
			say(`goal: ${last ? `not met yet (${last})` : "not met yet"}; ${toward(next)}${why}${tail}`, true);
		} else if (what === "met") {
			say(`goal met: ${next.objective}${last ? ` (${last})` : ""}. Tell the user what was done and how it was verified.`, true);
		} else if (what === "capped") {
			const claimed = next.items.filter((item) => item.done && !item.verified).map((item) => item.text);
			const only = claimed.length ? ` Only claimed, not verified: ${claimed.join("; ")}.` : "";
			say(`goal stopped after ${next.reason}, not met${last ? ` (${last})` : ""}.${only} Tell the user in a few lines what was done and what is left, then stop.`, true);
		} else if (what === "stopped") {
			say(`goal stopped: ${next.reason}.${why} Tell the user what was tried and what is left, then stop.`, true);
		}
	}

	// What the user types while the model works starts no turn of its own: it counts
	// as their message from where the model reads it, not from where it was queued.
	let typed = 0;
	pi.on("input", (event) => {
		if (event.source !== "extension" && event.streamingBehavior) typed++;
	});
	pi.on("message_start", ({ message }) => {
		if (!typed || message.role !== "user") return;
		typed--;
		unlocked = theirs = true;
	});
	pi.on("before_agent_start", (event) => {
		// A brief is a user message too; what they typed can be queued already when OMS begins a run.
		if (event.messageType === "user") typed = 0;
		if (job) halt();
		turn++;
		turnTools = turnTokens = 0;
		if (event.messageType === "user") limited = false;
		failure = undefined;
		continued = event.messageType === "custom" && event.message.customType === "oms-goal";
		unlocked = theirs = event.messageType === "user" && !handed;
		handed = false;
		if (note === "waiting for CI") {
			clearTimeout(timer);
			note = undefined;
		}
	});
	pi.on("tool_execution_start", () => {
		turnTools++;
	});
	pi.on("message_end", ({ message }) => {
		if (message.role !== "assistant") return;
		turnTokens += (message.usage?.input ?? 0) + (message.usage?.output ?? 0);
		// Pi retries some errors itself; only how the last reply ended counts.
		failure = message.stopReason === "error" ? (message.errorMessage ?? "an error") : undefined;
		limited = !!failure && (LIMIT.test(failure) || HARD.test(failure));
	});

	const tool = defineTool({
		name: NAME,
		label: "OMS goal",
		description:
			"A persistent goal: OMS keeps you working on it across turns, checking it after each, until it is met or a limit stops it. " +
			'Set one only when the user asks for many-turn work with a checkable end ("fix until the tests pass", "go on after the usage limit resets"), ' +
			"never for an ordinary request. Met needs a passing check, or each criterion ticked with run: a background bash run of its command that exited 0; else it is only claimed. " +
			"update: progress, or go on after its plan has reset. clear: when the user drops it. The user pauses or ends it in the Agent Hub.",
		parameters: Type.Object({
			action: Type.Unsafe<(typeof ACTIONS)[number]>({ type: "string", enum: ACTIONS }),
			objective: Type.Optional(Type.String()),
			check: Type.Optional(Type.String({ description: "Command that exits 0 when done, or ci" })),
			criteria: Type.Optional(Type.Array(Type.Object({
				text: Type.String(),
				command: Type.Optional(Type.String()),
				worker: Type.Optional(Type.String({ description: "Required existing worker id: run the command after it succeeds and its patch is integrated" })),
			}), { description: "Parts to tick" })),
			stop_when: Type.Optional(Type.String()),
			turns: Type.Optional(Type.Number()),
			hours: Type.Optional(Type.Number()),
			tokens: Type.Optional(Type.Number()),
			workers: Type.Optional(Type.Number()),
			item: Type.Optional(Type.Number()),
			evidence: Type.Optional(Type.String()),
			run: Type.Optional(Type.String({ description: "Id of a run of its command; omit it for a criterion without one" })),
			note: Type.Optional(Type.String({ description: "Progress" })),
		}),
		async execute(_id, params, signal, _onUpdate, ctx) {
			const current = host.sessionGuard(ctx.sessionManager.getSessionId(), signal);
			current();
			context = ctx;
			const { action, objective, check, criteria, stop_when, turns, hours, tokens, workers, item, evidence, run, note: words } = params;
			// Capture before waiting: another Pi may replace this session's goal.
			const target = goal?.id;
			if (action !== "set" && action !== "status" && !target) throw new Error(unreadable ?? "Check the current goal with oms_goal status before changing it.");
			if (action === "set") {
				if (!objective) throw new Error("Give the objective.");
				// It runs after every turn as a background command would, so only where those run.
				const bash = pi.getAllTools().find((tool) => tool.name === "bash");
				const background = (bash?.parameters as { properties?: Record<string, unknown> } | undefined)?.properties?.background;
				const ci = check?.trim().toLowerCase() === "ci";
				// The user approves each command as it will run.
				// An empty command is none.
				const items = criteria?.map((c) => (c.command || c.worker ? c : { text: c.text }));
				const commands = [...(check && !ci ? [`after every turn: ${check}`] : []), ...(items ?? []).flatMap((c) => (c.command ? [`for "${c.text}"${c.worker ? ` after worker ${c.worker}` : ""}: ${c.command}`] : []))];
				if (commands.length && !(background && pi.getActiveTools().includes("bash"))) {
					throw new Error("A goal's commands need OMS's background bash, which is off here (another extension provides bash, or bash = false); check ci, or give criteria without commands.");
				}
				const checked = ci ? { ci: true } : check ? { check } : {};
				const limits = { ...(turns ? { turns } : {}), ...(hours ? { hours } : {}), ...(tokens ? { tokens } : {}), ...(workers ? { workers } : {}) };
				const asked = { ...(items?.length ? { criteria: items } : {}), ...(stop_when ? { stop_when } : {}), ...(unlocked ? { replace: true } : {}) };
				// Pi's bash runs each command behind it.
				const prefix = pi.getSettings().shellCommandPrefix;
				const start = (approved: boolean) =>
					update({ op: "start", cwd: ctx.cwd, objective, ...checked, ...asked, ...limits, ...(prefix ? { prefix } : {}), ...(approved ? { approved } : {}) });
				// The core says first whether it would take this goal; a check command then waits for the user,
				// since it runs after every turn outside the guards of a tool call.
				const { goal: g } = await start(false).catch(async (error: Error) => {
					if (!commands.length || !/once the user approved it/.test(error.message)) throw error;
					const nobody = "nothing was set; check ci, or give criteria without commands";
					if (!ctx.hasUI) throw new Error(`A goal's commands need the user's approval, and no question can be shown here: ${nobody}.`);
					// Why an install or a download in it fails.
					const boxed = check && !ci && (await core.sandbox()) ? ["The check runs in the OMS sandbox with /bin/sh: no network, empty home."] : [];
					current();
					const before = check && !ci && prefix ? [`shell prefix: ${prefix}`] : [];
					const shown = [...before, ...commands, ...boxed].join("\n");
					if (format.clean(shown) !== shown) throw new Error(`A command has tabs or control characters, which cannot be shown as they are: ${nobody}, or write it without them.`);
					const answered = host.asks({
						key: `goal:${session()}:ask:${Date.now()}:${++questions}`,
						title: "OMS: a goal waits for your approval",
						text: "Answer in Pi; this notice answers nothing.",
					});
					let yes = false;
					try {
						yes = await ctx.ui.confirm("Run these commands for the goal?", shown, { signal });
					} finally {
						answered();
					}
					if (!yes) throw new Error(`The user did not approve the goal's commands: ${nobody}. Do not ask for them again on your own.`);
					current();
					return start(true);
				});
				// A goal set in this turn is not the model's to drop in it.
				unlocked = theirs = false;
				if (g) ctx.ui.notify(`Goal set: ${describe(g)}. Escape pauses it; the Agent Hub (/oms) pauses, resumes or ends it.`, "info");
			} else if (action === "update") {
				if (goal?.state !== "paused" && !words) throw new Error("Give note: the progress.");
				if (goal?.state === "paused") {
					await resumeAfterReset(goal);
					arm();
				}
				if (words) {
					current();
					await update({ op: "update", goal_id: target, progress: words });
				}
			} else if (action === "tick") {
				if (item === undefined || !evidence) throw new Error("Give item and the evidence: what shows that it is done.");
				// A command that still runs is waited for; Escape ends the wait.
				if (run) {
					signal?.throwIfAborted();
					const ended = core.call("agent.wait", { id: run }).catch(() => undefined);
					await new Promise<void>((done, fail) => {
						void ended.then(() => done());
						signal?.addEventListener("abort", () => fail(new Error("The wait was stopped; nothing was ticked.")), { once: true });
					});
				}
				current();
				await update({ op: "update", goal_id: target, item, evidence, ...(run ? { run } : {}), ...(words ? { progress: words } : {}) });
			} else if (action === "clear") {
				const { goal: left } = await update({ op: "clear", goal_id: target, model: true, ...(theirs ? { asked: true } : {}) });
				halt();
				tell(left);
				if (left) ended = turn;
				const text = left ? `The goal is stopped: ${left.reason}. The user ends or resumes it in the Agent Hub (/oms). Report and stop.` : "The goal is cleared.";
				return { content: [{ type: "text", text }], details: {} };
			} else {
				const reply = await core.call("goal.get", { session: session() });
				current();
				show(reply.goal, note);
			}
			if (!goal) throw new Error("This session has no goal.");
			const next =
				goal.state === "active"
					? "OMS checks it when this turn has ended and continues if it is not met."
					: goal.state === "paused"
						? "It waits: for its plan's reset, or for the user in the Agent Hub."
						: "It has ended.";
			return { content: [{ type: "text", text: `${report(goal)}\n${next}` }], details: {} };
		},
	});
	pi.registerTool({ ...tool, exposure: "deferred" });

	return {
		tool,
		declare,
		limited: () => limited,
		line: (): string | undefined => (goal ? describe(goal, note) : unreadable),

		/** For the Agent Hub: pause or resume, and stop. */
		async toggle(): Promise<void> {
			if (goal?.state === "active") await pause("paused in the Agent Hub");
			else if (goal) {
				const { goal: g } = await update({ op: "resume", goal_id: goal.id });
				arm();
				if (g && context?.isIdle()) say(`goal: resumed; ${toward(g)}`, true);
			}
		},
		async stop(): Promise<void> {
			halt();
			if (goal) await update({ op: "stop", goal_id: goal.id, reason: "stopped in the Agent Hub" });
			else if (unreadable) {
				await update({ op: "clear", unreadable_only: true });
				unreadable = undefined;
				host.changed();
			}
			arm();
		},

		/** Loads this session's goal, taking it over from the session a handoff came from. */
		async arrive(ctx: ExtensionContext, from: { session: string; goal?: string } | undefined, reload = false): Promise<void> {
			context = ctx;
			handed = from !== undefined;
			unreadable = undefined;
			declare();
			// Loading starts no core; in Pi's own screen it runs already.
			if (ctx.mode !== "tui" && !core.started && !from) return;
			try {
				// A paused or stopped goal stays where it is, the user's to resume or end.
				if (from?.goal) {
					await core.call("goal.update", { session: from.session, op: "move", to: session(), goal_id: from.goal }).catch((error: Error) => {
						// Don't replay a move on an ambiguous reply, or retry without the
						// goal ID against an older core. Read the destination below.
						if (/stays until the user/.test(error.message)) {
							return ctx.ui.notify("The paused goal stays in the earlier session; /resume goes back to it, where the Agent Hub resumes or ends it.", "info");
						}
						if (!/this session has no goal/.test(error.message)) {
							ctx.ui.notify(`Goal handoff: ${format.clean(error.message)}. Use /resume to go back.`, "warning");
						}
					});
				}
				// Without a handoff the goal stays where it was set; the user hears where it is.
				const { goal: here, elsewhere } = await core.call("goal.get", { session: session(), ...(from || reload ? {} : { cwd: ctx.cwd }) });
				show(here);
				if (elsewhere && !here) ctx.ui.notify("An active goal is in another session: /resume to go back.", "info");
			} catch (error) {
				const why = (error as Error).message;
				if (!/cannot be read/.test(why)) return;
				unreadable = format.clean(why).replace(/\s+/g, " ").slice(0, 200);
				host.changed();
				return ctx.ui.notify(`goal: ${unreadable}. End it in the Agent Hub (/oms) to start again.`, "warning");
			}
			if (goal?.state === "paused" && goal.until && goal.until * 1000 <= Date.now()) {
				ctx.ui.notify("The plan behind the paused goal has reset; ask to resume it, or resume it in the Agent Hub (/oms).", "info");
			} else arm();
		},

		async leave(): Promise<void> {
			clearTimeout(timer);
			const check = job;
			halt();
			context = undefined;
			if (check) {
				// The UI has retired. Only this session's original reservation
				// can be paused; never update the incoming UI or start a turn.
				const { id, owner } = check;
				await core.call("goal.update", { ...owner, op: "pause", reason: `check ${id} interrupted when Pi left; inspect it before resuming` }).catch(() => {});
			}
		},

		/** The agent has settled: go on toward the goal, if it is safe to. */
		async settled(ctx: ExtensionContext, aborted: boolean): Promise<void> {
			context = ctx;
			typed = 0;
			// An ended goal stays until the user's next request has ended, so the Hub can still resume it.
			if ((goal?.state === "met" || goal?.state === "stopped") && !continued && ended !== turn && goal.id) return void (await update({ op: "clear", goal_id: goal.id }).catch(() => show(undefined)));
			if (goal?.state !== "active") return;
			const mine = turn;
			try {
				if (aborted) return void (await pause("the turn was stopped"));
				const why = failure && format.clean(failure).replace(/\s+/g, " ").slice(0, 200);
				// What says when to try again is a limit, whatever else it names.
				if (why && HARD.test(why) && !AGAIN.test(why)) {
					tell((await update({ op: "stop", goal_id: goal.id, reason: why })).goal);
					return ctx.ui.notify(`Goal stopped: ${why}.`, "warning");
				}
				if (why) return tell(await pause(why, LIMIT.test(why)));
				if (ctx.hasPendingMessages() || host.waiting() || host.leaving()) return;
				await judge(ctx, mine);
			} catch (error) {
				// Pi left while it was checked: neither its tools nor this context may be used now.
				if (!context) return;
				show(goal);
				ctx.ui.notify(`goal: ${(error as Error).message}`, "warning");
			}
		},

		/** Background work ended without a turn: the goal can be checked now. */
		idle(): void {
			const ctx = context;
			if (goal?.state !== "active" || !ctx?.isIdle() || ctx.hasPendingMessages() || host.waiting()) return;
			void judge(ctx, turn).catch((error: Error) => context?.ui.notify(`goal: ${error.message}`, "warning"));
		},
	};
}

/** What to do about a failed check, by its cause; the code's own failures need no word. */
const ADVICE: Record<string, string> = {
	flaky: "Rerun the check before changing code.",
	pre_existing: "Compare with that run's log before changing code for it.",
	environment: "Fix the machine or tell the user.",
	dependency: "Fix the machine or tell the user.",
	network: "Fix the machine or tell the user.",
	resources: "Fix the machine or tell the user.",
};

/** The cause the core recorded for a failed check job, said as a hint; nothing when it is unknown. */
export function likely(run: Run): string {
	const found = run.failure_cause;
	if (!found || found.cause === "unknown") return "";
	const advice = ADVICE[found.cause];
	return ` Likely ${found.cause.replace("_", "-")}${found.evidence ? `: ${found.evidence}` : ""}.${advice ? ` ${advice}` : ""}`;
}
