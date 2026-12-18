// The goal the user sets with `/oms goal`. The core keeps it and applies its rules;
// this side checks it when a turn has settled and goes on with a message the user
// sees. Only the user sets, resumes or clears one; the model may tick and report.
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { Core } from "./core.ts";
import * as format from "./format.ts";
import type { Goal, GoalOp, Methods, Run } from "./protocol.ts";

export interface GoalHost {
	core: Pick<Core, "call" | "started">;
	/** Starts a command as `bash` with background would; nobody is told of its end. */
	command(ctx: ExtensionContext, line: string): Promise<Run>;
	/** Work of this session whose end starts a turn or is told anyway. */
	waiting(): boolean;
	/** A handoff takes over when this turn has ended. */
	leaving(): boolean;
	/** The goal or what it does changed. */
	changed(): void;
}

/** What Pi's model says when its plan, not the request, is the trouble. */
const LIMIT = /usage limit|rate.?limit|quota|too many requests|allowance|(?<![0-9])429(?![0-9])/i;
const AGAIN = /try again in ~?(\d+) ?min/i;
const WORDS = /"([^"]*)"|'([^']*)'|(\S+)/g;
const HELP = '/oms goal <condition> [--check "command" | --ci] [--turns N] [--tokens N]; /oms goal pause|resume|clear';

/** The goal in a few words for the HUD: what it is, how far, how it stands. */
export function describe(goal: Goal, note?: string): string {
	const what = goal.condition.replace(/\s+/g, " ");
	const state =
		goal.state === "paused" && goal.until ? `paused until ${format.clock(goal.until)}` : goal.state === "active" && note ? note : goal.state;
	return `${what.length > 60 ? `${what.slice(0, 59)}…` : what} · turn ${goal.turns}/${goal.max_turns} · ${state}`;
}

/** All of it, for `/oms goal` and the model. */
function report(goal: Goal): string {
	const how = goal.check ? `check: ${goal.check} exits 0` : goal.ci ? "check: the checks of the commit here pass on GitHub" : "checklist:";
	const items = goal.items.map((item, at) => {
		const mark = item.done ? (item.verified ? "[x]" : "[~]") : "[ ]";
		const by = item.evidence ? ` (${item.verified ? "verified" : "claimed"}: ${item.evidence})` : "";
		return `  ${mark} ${at + 1}. ${item.text}${by}`;
	});
	const tokens = goal.max_tokens ? ` · ${goal.tokens} of ${goal.max_tokens} tokens` : "";
	const why = goal.reason ? ` (${goal.reason})` : "";
	const until = goal.until ? ` until ${format.clock(goal.until)}` : "";
	const lines = [`goal: ${goal.condition}`, how, ...items, `${goal.state}${until}${why} · turn ${goal.turns}/${goal.max_turns}${tokens}`];
	if (goal.last) lines.push(`last check: ${goal.last}`);
	return format.clean(lines.join("\n"));
}

export function goals(pi: ExtensionAPI, host: GoalHost) {
	const { core } = host;
	let goal: Goal | undefined;
	let context: ExtensionContext | undefined;
	/** Counts turns: a check that ends after another turn began says nothing. */
	let turn = 0;
	let turnTools = 0;
	let turnTokens = 0;
	let failure: string | undefined;
	let continued = false;
	/** What it does between turns, such as waiting for CI. */
	let note: string | undefined;
	let timer: NodeJS.Timeout | undefined;
	let checking: number | undefined;
	let queued: number | undefined;

	const session = () => context?.sessionManager.getSessionId() ?? "";
	const show = (next: Goal | null | undefined, doing?: string) => {
		goal = next ?? undefined;
		note = doing;
		// Its schema costs every request, so the model sees the tool only while there is something to tick.
		const wanted = goal !== undefined && goal.state !== "met";
		const tools = pi.getActiveTools();
		if (tools.includes("oms_goal") !== wanted) pi.setActiveTools(wanted ? [...tools, "oms_goal"] : tools.filter((name) => name !== "oms_goal"));
		host.changed();
	};
	async function update(op: GoalOp): Promise<Methods["goal.update"][1]> {
		try {
			const reply = await core.call("goal.update", { session: session(), ...op });
			show(reply.goal);
			return reply;
		} catch (error) {
			if (/unknown method/.test((error as Error).message)) throw new Error("This OMS core is older than its extension; /reload once its agents have ended.");
			throw error;
		}
	}
	const say = (content: string, turn: boolean) =>
		pi.sendMessage({ customType: "oms-goal", content: format.clean(content), display: true, details: { goal } }, { triggerTurn: turn });
	const toward = (g: Goal) => `continue toward: ${g.condition}. Turn ${g.turns + 1} of at most ${g.max_turns}.`;

	/** A paused goal goes on at the reset of its plan, while this session is open. */
	function arm(): void {
		clearTimeout(timer);
		timer = undefined;
		const at = goal?.state === "paused" ? goal.until : null;
		if (!at || !context) return;
		timer = setTimeout(() => void wake().catch((error: Error) => context?.ui.notify(`goal: ${error.message}`, "warning")), Math.max(0, at * 1000 - Date.now()));
		timer.unref();
	}
	async function wake(): Promise<void> {
		if (goal?.state !== "paused" || !goal.until) return;
		const { goal: g } = await update({ op: "resume" });
		if (g && context?.isIdle() && !context.hasPendingMessages()) say(`goal: its plan has reset; ${toward(g)}`, true);
	}

	async function pause(reason: string, limit = false): Promise<void> {
		const minutes = Number(AGAIN.exec(failure ?? "")?.[1]);
		const until = limit && minutes >= 0 ? Math.round(Date.now() / 1000 + minutes * 60) : undefined;
		const main = context?.model ? `${context.model.provider}/${context.model.id}` : undefined;
		const { goal: g } = await update({ op: "pause", reason, ...(limit ? { limit, ...(until ? { until } : {}), ...(main ? { main_provider: main } : {}) } : {}) });
		arm();
		if (g) context?.ui.notify(`goal paused: ${g.reason}${g.until ? `; it goes on at ${format.clock(g.until)}` : ""}. /oms goal resume goes on now.`, "warning");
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
		if (!g) return;
		let met = false;
		let said = "";
		let checked: Run | undefined;
		if (g.check) {
			show(g, "checking");
			const started = await host.command(ctx, g.check);
			const { run } = await core.call("agent.wait", { id: started.id });
			met = run.status === "succeeded";
			said = `${g.check}: ${run.exit_code === null ? run.status : `exit ${run.exit_code}`}`;
			if (!met && run.summary) checked = run;
		} else if (g.ci) {
			const { reading, again_secs } = await core.call("github.status", { cwd: ctx.cwd, refresh: true });
			const hosted = reading?.value;
			const state = hosted?.checks.state;
			if (state === "pending" && hosted?.pushed_at) {
				// GitHub's checks take their time; no model turn is spent on waiting.
				show(g, "waiting for CI");
				clearTimeout(timer);
				timer = setTimeout(() => turn === mine && void judge(ctx, mine).catch(() => show(goal)), (again_secs ?? 30) * 1000);
				timer.unref();
				return;
			}
			met = state === "passed";
			const bad = hosted?.checks.bad.map((check) => check.name).slice(0, 5).join(", ");
			said = !hosted ? (reading?.error?.message ?? "no GitHub repository here") : !hosted.pushed_at ? "this commit is not on GitHub yet" : `CI ${state}${bad ? `: ${bad}` : ""}`;
		}
		// Another turn, or the user changed the goal, while it was checked.
		if (turn !== mine || goal?.started_at !== g.started_at || goal.state !== "active" || !ctx.isIdle()) return show(goal);
		const { goal: next, next: what } = await update({ op: "settle", tools: turnTools, tokens: turnTokens, continued, met, said });
		if (!next) return;
		if (what === "continue") {
			const tick = next.items.length ? " Tick each item with oms_goal and its evidence." : "";
			const tail = checked ? `\n${format.quote(checked.summary, checked)}` : "";
			say(`goal: not met yet (${next.last}); ${toward(next)}${tick}${tail}`, true);
		} else if (what === "met") {
			say(`goal met: ${next.condition} (${next.last})`, false);
			context?.ui.notify(`Goal met: ${next.condition}`, "info");
		} else if (what === "capped") {
			say(`goal stopped after ${next.reason}, not met (${next.last}). Say in a few lines what is left of it, then stop.`, true);
		} else if (what === "stopped") {
			context?.ui.notify(`Goal stopped: ${next.reason}. /oms goal resume goes on.`, "warning");
		}
	}

	pi.on("before_agent_start", (event) => {
		turn++;
		turnTools = turnTokens = 0;
		failure = undefined;
		continued = event.messageType === "custom" && event.message.customType === "oms-goal";
		if (note === "waiting for CI") {
			clearTimeout(timer);
			note = undefined;
		}
		// A goal that was met stays in view until the user asks for something else.
		if (event.messageType !== "custom" && goal?.state === "met") void update({ op: "clear" }).catch(() => show(undefined));
	});
	pi.on("tool_execution_start", () => {
		turnTools++;
	});
	pi.on("message_end", ({ message }) => {
		if (message.role !== "assistant") return;
		turnTokens += (message.usage?.input ?? 0) + (message.usage?.output ?? 0);
		// Pi retries some errors itself; only how the last reply ended counts.
		failure = message.stopReason === "error" ? (message.errorMessage ?? "an error") : undefined;
	});

	pi.registerTool({
		name: "oms_goal",
		label: "OMS goal",
		defaultActive: false,
		description:
			"The goal the user set with /oms goal: its state, or tick checklist item `item` with evidence. " +
			"A run id of a job or agent that succeeded makes a tick verified; words alone count as claimed. You cannot set, change or end a goal.",
		parameters: Type.Object({
			item: Type.Optional(Type.Number({ minimum: 1 })),
			evidence: Type.Optional(Type.String({ description: "What shows that it is done" })),
			run: Type.Optional(Type.String({ description: "Id of a run that shows it" })),
		}),
		async execute(_id, { item, evidence, run }, _signal, _onUpdate, ctx) {
			context ??= ctx;
			if (item !== undefined) {
				if (!evidence) throw new Error("Give the evidence: what shows that it is done.");
				await update({ op: "tick", item, evidence, ...(run ? { run } : {}) });
			} else show((await core.call("goal.get", { session: session() })).goal, note);
			if (!goal) throw new Error("No goal is set. Only the user sets one, with /oms goal.");
			return { content: [{ type: "text", text: report(goal) }], details: {} };
		},
	});

	return {
		line: (): string | undefined => goal && describe(goal, note),

		/** Loads this session's goal, taking it over from the session a handoff came from. */
		async arrive(ctx: ExtensionContext, from: string | undefined): Promise<void> {
			context = ctx;
			// Loading starts no core; in Pi's own screen it runs already.
			if (ctx.mode !== "tui" && !core.started && !from) return;
			try {
				if (from) await core.call("goal.update", { session: from, op: "move", to: session() }).catch(() => undefined);
				show((await core.call("goal.get", { session: session() })).goal);
			} catch {
				return;
			}
			if (goal?.state === "paused" && goal.until && goal.until * 1000 <= Date.now()) {
				ctx.ui.notify(`The plan behind the paused goal has reset; /oms goal resume goes on.`, "info");
			} else arm();
		},

		leave(): void {
			clearTimeout(timer);
			context = undefined;
		},

		/** The agent has settled: go on toward the goal, if it is safe to. */
		async settled(ctx: ExtensionContext, aborted: boolean): Promise<void> {
			context = ctx;
			if (goal?.state !== "active") return;
			const mine = turn;
			try {
				if (aborted) return await pause("the turn was stopped");
				if (failure) return await pause(format.clean(failure).replace(/\s+/g, " ").slice(0, 200), LIMIT.test(failure));
				if (ctx.hasPendingMessages() || host.waiting() || host.leaving()) return;
				await judge(ctx, mine);
			} catch (error) {
				show(goal);
				ctx.ui.notify(`goal: ${(error as Error).message}`, "warning");
			}
		},

		/** Background work ended without a turn: the goal can be checked now. */
		idle(): void {
			const ctx = context;
			if (goal?.state !== "active" || !ctx?.isIdle() || ctx.hasPendingMessages() || host.waiting()) return;
			void judge(ctx, turn).catch((error: Error) => ctx.ui.notify(`goal: ${error.message}`, "warning"));
		},

		async command(ctx: ExtensionContext, args: string): Promise<void> {
			context = ctx;
			const words = [...args.matchAll(WORDS)].map((m) => m[1] ?? m[2] ?? m[3] ?? "");
			const [verb] = words;
			if (!verb) {
				show((await core.call("goal.get", { session: session() })).goal, note);
				return ctx.ui.notify(goal ? report(goal) : `No goal is set. ${HELP}`, "info");
			}
			if (words.length === 1 && (verb === "pause" || verb === "resume" || verb === "clear")) {
				if (verb === "pause") await pause("paused by you");
				else await update({ op: verb });
				arm();
				if (verb === "clear") return ctx.ui.notify("Goal cleared.", "info");
				if (verb === "resume" && goal && ctx.isIdle()) say(`goal: resumed; ${toward(goal)}`, true);
				return;
			}
			const flags: { check?: string; ci?: boolean; turns?: number; tokens?: number } = {};
			const rest: string[] = [];
			for (let at = 0; at < words.length; at++) {
				const word = words[at] ?? "";
				const value = () => words[++at] ?? "";
				if (word === "--check") flags.check = value();
				else if (word === "--ci") flags.ci = true;
				else if (word === "--turns" || word === "--tokens") flags[word === "--turns" ? "turns" : "tokens"] = Number(value());
				else rest.push(word);
			}
			const numbers = [flags.turns, flags.tokens].filter((n) => n !== undefined);
			if (numbers.some((n) => !Number.isInteger(n) || (n as number) < 1) || (flags.check !== undefined && !flags.check.trim()) || (flags.check && flags.ci)) {
				return ctx.ui.notify(`Not set. ${HELP}`, "warning");
			}
			const condition = rest.join(" ") || flags.check || (flags.ci ? "the checks of this commit pass" : "");
			const { goal: g } = await update({ op: "set", cwd: ctx.cwd, condition, ...flags });
			arm();
			if (!g) return;
			const how = g.check ? `OMS runs ${g.check} to check it` : g.ci ? "OMS reads GitHub's checks of the commit here" : "Tick each item with oms_goal and its evidence";
			const start = `goal: ${g.condition}. Work toward it. ${how}; after each turn OMS goes on until it holds, for at most ${g.max_turns} turns.`;
			if (ctx.isIdle()) say(start, true);
			else ctx.ui.notify(`Goal set; it is checked when this turn has ended. ${how}.`, "info");
		},
	};
}
