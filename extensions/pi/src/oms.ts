// Pi tools, commands and status for the OMS V2 core. Nothing runs until a tool
// or command needs it, and no policy is decided here.
import type { AgentToolResult, ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Text } from "@earendil-works/pi-tui";
import { Type } from "typebox";
import { Advisor, MODES, type Mode } from "./advisor.ts";
import { Core, type CoreOptions } from "./core.ts";
import * as format from "./format.ts";
import { Hub, TABS, type Tab } from "./hub.ts";
import { ACTIONS, isLive, type Notice, PROFILES, type Run, type RunRequest, VERDICTS } from "./protocol.ts";
import { Usage } from "./usage.ts";
import { allowed, describe, guard, inspect } from "./main.ts";
import { handoff } from "./handoff.ts";
import { status } from "./status.ts";

/** A plain JSON Schema enum, which every model provider accepts. */
const choice = <T extends string>(values: readonly T[]) => Type.Unsafe<T>({ type: "string", enum: values });

/** How often the usage panel asks for new limits; the core caches them too. */
const USAGE_MS = 5 * 60_000;

/** One page of a report or transcript for the model. */
const PAGE = 24_000;

/**
 * What a session leaves to the next one in this Pi process while agents still
 * work. Pi replaces the extension on /new, /resume, /fork and /reload.
 */
interface Kept {
	core: Core;
	live: Map<string, Run>;
	background: Map<string, "result" | "advice">;
	/** The sessions that took over runs of another one. */
	owners: Map<string, string>;
	/** What happened between the two, for the next listener. */
	missed: ((listener: CoreOptions) => void)[];
}
const KEPT = Symbol.for("oms-v2.kept");
/** What the user switched, until Pi quits. Pi builds the extension anew for each session. */
const CHOSEN = Symbol.for("oms-v2.chosen");
const shelf = globalThis as { [KEPT]?: Kept; [CHOSEN]?: { advisor: Mode; usage: boolean; accounts?: Record<string, string> } };

const ADVISOR: Record<Mode, string> = {
	off: "no reviews.",
	manual: "says when a change is worth a review; /oms advisor now asks for one.",
	smart: "another model reviews larger code changes, on its subscription.",
	always: "another model reviews every turn that changes files, on its subscription.",
};

const text = (body: string, run?: Run): AgentToolResult<{ run?: Run }> => ({
	content: [{ type: "text", text: body }],
	details: run ? { run } : {},
});

export default function oms(pi: ExtensionAPI): void {
	const kept = shelf[KEPT];
	delete shelf[KEPT];
	const live = kept?.live ?? new Map<string, Run>();
	/** Runs whose end is reported by a message, removed when that is sent. */
	const background = kept?.background ?? new Map<string, "result" | "advice">();
	const owners = kept?.owners ?? new Map<string, string>();
	const owner = (run: Run) => owners.get(run.id) ?? run.session;
	/** News that came while no session could take it. */
	const missed = kept?.missed ?? [];
	/** The latest ended runs: a quick one can end before its start is handled. */
	const ended = new Map<string, Run>();
	const progress = new Map<string, (activity: string) => void>();
	let context: ExtensionContext | undefined;
	let hub: Hub | undefined;
	let usage: Usage | undefined;
	let usageTimer: NodeJS.Timeout | undefined;
	let redraw = () => {};
	const chosen = (shelf[CHOSEN] ??= { advisor: "off", usage: true });
	/** The account to use instead of a provider's own login. */
	const accounts = (chosen.accounts ??= {});
	const advisor = new Advisor();
	advisor.set(chosen.advisor);

	const listener: CoreOptions = {
		onNotice: receive,
		onLost: lost,
		onRecovered: (count) =>
			context?.ui.notify(`${count} agent run(s) of an earlier session were interrupted; /oms agents lists them.`, "warning"),
	};
	const core = kept?.core ?? new Core(listener);

	function hold(): void {
		core.attach({
			onNotice: (notice) => missed.push((next) => next.onNotice(notice)),
			onLost: (reason) => missed.push((next) => next.onLost(reason)),
			onRecovered: () => {},
		});
	}
	function release(): void {
		// A session that has ended leaves the news to the next one.
		if (!context) return;
		core.attach(listener);
		for (const tell of missed.splice(0)) tell(listener);
	}

	guard(pi, () => core.policy());

	/** The line about Pi's own model for the Hub and the usage panel. */
	async function mainLine(ctx: ExtensionContext): Promise<{ text: string; ok: boolean } | undefined> {
		const main = inspect(ctx);
		if (!main) return undefined;
		const ok = allowed(main, await core.policy());
		return { text: `main ${describe(main)}${ok ? "" : "; OMS does not send to it"}`, ok };
	}

	function refresh(): void {
		context?.ui.setStatus("oms", format.footer([...live.values()]));
		void hub?.load();
	}

	function showUsage(ctx: ExtensionContext, on: boolean): void {
		clearInterval(usageTimer);
		usage = usageTimer = undefined;
		ctx.ui.setWidget(
			"oms-usage",
			on
				? (tui, theme) => {
						usage ??= new Usage(theme);
						redraw = () => tui.requestRender();
						return usage;
					}
				: undefined,
		);
		if (!on) return;
		usageTimer = setInterval(() => void loadUsage(), USAGE_MS);
		usageTimer.unref();
		void loadUsage();
	}

	async function loadUsage(): Promise<void> {
		if (!usageTimer) return;
		try {
			if (usage && context) usage.main = await mainLine(context);
			redraw();
			const { providers } = await core.call("providers.list", {});
			if (usage) [usage.providers, usage.using] = [providers, Object.values(accounts)];
		} catch (error) {
			if (usage) usage.problem = `usage: ${(error as Error).message}`;
		}
		redraw();
	}

	function receive(notice: Notice): void {
		if (notice.method === "agent.progress") {
			const { id, activity } = notice.params;
			const run = live.get(id);
			if (run) run.activity = activity;
			progress.get(id)?.(format.clean(activity));
			// The hub has its own clock while something runs.
			context?.ui.setStatus("oms", format.footer([...live.values()]));
			return;
		}
		const { run } = notice.params;
		if (isLive(run)) live.set(run.id, run);
		else {
			live.delete(run.id);
			ended.set(run.id, run);
			const [oldest] = ended.keys();
			if (ended.size > 50 && oldest) ended.delete(oldest);
			deliver(run);
			if (usage) void loadUsage();
		}
		refresh();
	}

	async function start(request: RunRequest): Promise<{ run: Run; duplicate: boolean }> {
		const reply = await core.call("agent.run", request);
		// Its first notice can be late, or far off while it waits for a slot.
		if (!live.has(reply.run.id) && !ended.has(reply.run.id)) live.set(reply.run.id, reply.run);
		return reply;
	}

	function announce(id: string, kind: "result" | "advice"): void {
		background.set(id, kind);
		const run = ended.get(id);
		if (run) deliver(run);
	}

	function deliver(run: Run): void {
		const kind = background.get(run.id);
		if (!kind || !background.delete(run.id)) return;
		// Asked for in a session that is not open any more.
		if (owner(run) !== context?.sessionManager.getSessionId()) {
			context?.ui.notify(`Agent ${run.id} of another session ended: ${run.status}. /oms agents shows its report.`, "info");
			return;
		}
		if (kind === "advice") {
			if (run.status !== "succeeded") {
				context?.ui.notify(`Advisor: no review, ${run.error?.kind ?? run.status}.`, "warning");
				return;
			}
			const matters = run.findings.some((f) => f.severity !== "low");
			// A report in another form may still hold something.
			if (!matters && (run.findings.length || /\bno findings\b/i.test(run.summary))) return;
			pi.sendMessage(message(run), { deliverAs: "nextTurn" });
			context?.ui.notify(`Advisor: ${format.who(run)} has remarks; they go along with your next prompt.`, "info");
		} else if (run.status !== "cancelled") {
			pi.sendMessage(message(run), { deliverAs: "steer", triggerTurn: true });
		}
	}

	const message = (run: Run) => ({
		customType: "oms-result",
		content: format.report(run),
		display: true,
		details: { run },
	});

	function lost(reason: string): void {
		context?.ui.notify(`${reason}. Its running agents are stopped; the next call starts a new core.`, "warning");
		// Workers outlive a killed core until the next one finds and stops them.
		if (live.size) core.call("agent.list", { limit: 1 }).catch(() => {});
		for (const run of live.values()) {
			const error = { kind: "interrupted", message: "the OMS core stopped" };
			deliver({ ...run, status: "interrupted", error, finished_at: Date.now() / 1000 });
		}
		live.clear();
		refresh();
	}

	const base = (ctx: ExtensionContext) => ({
		cwd: ctx.cwd,
		session: ctx.sessionManager.getSessionId(),
		accounts: Object.values(accounts),
		...(ctx.model ? { main_provider: `${ctx.model.provider}/${ctx.model.id}` } : {}),
	});

	pi.registerTool({
		name: "oms_delegate",
		label: "OMS agent",
		description:
			"Run another coding agent (codex, claude, agy, kiro, pi) on one bounded task and get its report. " +
			"ask: second opinion. delegate: subtask. review: check the uncommitted diff, or all changes since base. verify: test a claim. " +
			"It sees only the task text and the working directory. Call it several times for parallel work.",
		promptSnippet: "Get another model's review, opinion or parallel work",
		promptGuidelines: [
			"Use oms_delegate only when an independent view or parallel work is worth its cost; do small tasks yourself.",
			"Treat oms_delegate reports as claims to check. A write run returns a patch; apply it only if you agree.",
		],
		parameters: Type.Object({
			action: choice(ACTIONS),
			task: Type.String({ description: "Goal, relevant paths, constraints and what to report" }),
			provider: Type.Optional(
				Type.String({ description: "Or an account from oms_status, a metered one only if the user asks for it. Omit to let OMS choose" }),
			),
			model: Type.Optional(Type.String({ description: "Needs provider" })),
			effort: Type.Optional(Type.String()),
			profile: Type.Optional(choice(PROFILES)),
			write: Type.Optional(Type.Boolean({ description: "Edit an isolated copy and return a patch" })),
			background: Type.Optional(Type.Boolean({ description: "Return now; the result arrives as a message" })),
			continue_run: Type.Optional(Type.String({ description: "Run id to follow up on" })),
			base: Type.Optional(Type.String({ description: "review: commit or branch to compare with, or A..B" })),
			timeout_minutes: Type.Optional(Type.Number({ minimum: 1 })),
		}),
		executionMode: "parallel",
		async execute(_id, params, signal, onUpdate, ctx) {
			const { write, background: detached, timeout_minutes, ...request } = params;
			signal?.throwIfAborted();
			const { run, duplicate } = await start({
				...base(ctx),
				...request,
				...(write ? { mode: "write" as const } : {}),
				...(timeout_minutes ? { timeout_secs: Math.round(timeout_minutes * 60) } : {}),
			});
			if (detached) {
				if (!duplicate) announce(run.id, "result");
				const note = duplicate ? "An identical run is already working" : "Started";
				return text(`${note}: ${run.id}. Go on with other work; its result will arrive as a message.`, run);
			}
			const cancel = () => void core.call("agent.cancel", { id: run.id }).catch(() => {});
			signal?.addEventListener("abort", cancel, { once: true });
			if (signal?.aborted) cancel();
			progress.set(run.id, (activity) => onUpdate?.(text(activity, run)));
			try {
				const { run: done } = await core.call("agent.wait", { id: run.id });
				return text(format.report(done), done);
			} finally {
				progress.delete(run.id);
				signal?.removeEventListener("abort", cancel);
			}
		},
		renderCall: (args, theme) => {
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

	status(pi, { core, owner });

	pi.registerTool({
		name: "oms_result",
		label: "OMS result",
		description: "Read a run's full report, transcript or patch path, and optionally record what you decided about it.",
		parameters: Type.Object({
			id: Type.String(),
			transcript: Type.Optional(Type.Boolean()),
			offset: Type.Optional(Type.Number({ minimum: 0, description: "Characters of the report to skip" })),
			verdict: Type.Optional(choice(VERDICTS)),
		}),
		async execute(_id, { id, transcript, offset = 0, verdict }) {
			if (verdict) await core.call("agent.verdict", { id, verdict });
			if (transcript) return text(format.quote(format.clean((await core.call("agent.output", { id })).text).slice(-PAGE)));
			const { run, text: full } = await core.call("agent.result", { id });
			if (isLive(run)) {
				const how = background.has(id) ? "Its result will arrive as a message; do not ask again." : "Ask again later.";
				return text(`${format.line(run)}\nStill working. ${how}`, run);
			}
			const body = format.clean(full || run.summary);
			const rest = body.length - offset - PAGE;
			const more = rest > 0 ? `\n[${rest} more characters; continue with offset ${offset + PAGE}]` : "";
			return text(`${format.facts(run)}\n${format.quote(body.slice(offset, offset + PAGE))}${more}`, run);
		},
	});

	pi.registerTool({
		name: "oms_cancel",
		label: "OMS cancel",
		description: "Stop a running agent.",
		parameters: Type.Object({ id: Type.String() }),
		async execute(_id, { id }) {
			const { run } = await core.call("agent.cancel", { id });
			return text(isLive(run) ? `Cancelling ${id}.` : `${id} had already ended: ${run.status}.`);
		},
	});

	const passing = handoff(pi, { core, live, background, owner, give: (run, to) => owners.set(run, to), hold, release });

	/** Uses an account for its provider until Pi quits; the provider's name goes back. */
	async function use(ctx: ExtensionContext, id: string): Promise<void> {
		const { providers } = await core.call("providers.list", {});
		const account = providers.find((p) => p.id === id);
		if (!account) return ctx.ui.notify(`Unknown account ${id}. There are: ${providers.map((p) => p.id).join(", ")}`, "warning");
		if (account.billing === "metered") {
			return ctx.ui.notify(`${id} is paid per use, so it runs only when a request names it.`, "warning");
		}
		if (id === account.provider) delete accounts[account.provider];
		else accounts[account.provider] = id;
		const login = account.auth === "required" ? ` It needs a login first: ${account.notes.at(-1) ?? ""}` : "";
		ctx.ui.notify(`Agents on ${account.provider} now use ${id === account.provider ? "its own login" : id}.${login}`, "info");
		void loadUsage();
	}

	async function open(ctx: ExtensionContext, tab: Tab): Promise<void> {
		context = ctx;
		if (ctx.mode !== "tui") {
			const body =
				tab === "agents"
					? (await core.call("agent.list", { limit: 30 })).runs.map(format.line)
					: (await core.call("providers.list", {})).providers.map((p) =>
							tab === "models" ? format.models(p) : format.provider(p, true),
						);
			const main = tab === "providers" ? await mainLine(ctx) : undefined;
			if (main) body.unshift(main.text);
			ctx.ui.notify(body.join("\n") || "No agents yet.", "info");
			return;
		}
		await ctx.ui.custom<void>(
			(tui, theme, _keys, done) => {
				hub = new Hub(
					{
						core,
						theme,
						cwd: ctx.cwd,
						main: async () => (await mainLine(ctx))?.text,
						rows: () => tui.terminal.rows,
						redraw: () => tui.requestRender(),
						done: () => done(),
					},
					tab,
				);
				return hub;
			},
			{ overlay: true, overlayOptions: { width: "90%", maxHeight: "90%", anchor: "center" } },
		);
		hub = undefined;
	}

	pi.registerCommand("oms", {
		description: "Agent Hub: agents, quota, models, doctor, cancel <id>, use <account>, usage on|off, advisor off|manual|smart|always|now",
		getArgumentCompletions: (prefix) =>
			["agents", "quota", "models", "doctor", "cancel", "use", "usage on", "usage off", "advisor now", ...MODES.map((m) => `advisor ${m}`)]
				.filter((value) => value.startsWith(prefix))
				.map((value) => ({ value, label: value })),
		async handler(args, ctx) {
			const [verb = "agents", value] = args.trim().split(/\s+/).filter(Boolean);
			try {
				if (verb === "cancel" && value) {
					await core.call("agent.cancel", { id: value });
				} else if (verb === "use" && value) {
					await use(ctx, value);
				} else if (verb === "usage" && (value === "on" || value === "off")) {
					chosen.usage = value === "on";
					if (ctx.mode === "tui") showUsage(ctx, chosen.usage);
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
					if (TABS.includes(tab as Tab)) await open(ctx, tab as Tab);
					else ctx.ui.notify(`Unknown: /oms ${args}. Try agents, quota, models, doctor, cancel <id>, use <account>, usage on|off, advisor ${MODES.join("|")}|now`, "warning");
				}
			} catch (error) {
				ctx.ui.notify((error as Error).message, "error");
			}
		},
	});

	pi.registerShortcut("alt+a", {
		description: "Open the OMS Agent Hub",
		handler: (ctx) => open(ctx, "agents").catch((error: Error) => ctx.ui.notify(error.message, "error")),
	});

	pi.on("session_start", async (_event, ctx) => {
		context = ctx;
		if (ctx.mode === "tui") showUsage(ctx, chosen.usage);
		const handed = await passing.arrive(ctx);
		if (!kept) return;
		// After a handoff the brief comes first, then the results.
		if (!handed) release();
		refresh();
	});
	pi.on("model_select", () => {
		if (usage) void loadUsage();
	});
	const look = (ctx: ExtensionContext) => (since?: string) =>
		core.call("workspace.changes", { cwd: ctx.cwd, ...(since ? { since } : {}) });

	/** Asks for a review whose result waits for the next prompt. It starts no turn, so it cannot repeat itself. */
	async function advise(ctx: ExtensionContext, range?: string): Promise<void> {
		const what = range ? "the changes attached below, made" : "the uncommitted changes, made";
		const task = `Review ${what} for this request. Report only defects that matter; if there are none, answer NO FINDINGS.\n\n${advisor.prompt}`;
		const { run, duplicate } = await start({ ...base(ctx), action: "review", task, ...(range ? { base: range } : {}) });
		if (!duplicate) announce(run.id, "advice");
	}

	const troubled = (ctx: ExtensionContext) => (error: Error) => ctx.ui.notify(`Advisor: ${error.message}`, "warning");
	pi.on("before_agent_start", (event, ctx) =>
		advisor.begin(look(ctx), event.messageType === "custom" ? undefined : event.prompt).catch(troubled(ctx)),
	);
	pi.on("tool_result", (event) => advisor.ran(event.toolName, event.input, event.isError));
	pi.on("agent_settled", async ({ aborted }, ctx) => {
		if (usage) void loadUsage();
		try {
			const found = await advisor.settle(look(ctx));
			// Starting can take seconds of probing; Pi need not wait for it.
			if (found?.run) {
				const asked = advise(ctx, found.base).catch(troubled(ctx));
				// Only a review that has started can follow into the next session.
				if (passing.waiting) await asked;
			} else if (found) ctx.ui.notify(`Worth a review: ${found.why}. /oms advisor now asks another model.`, "info");
		} catch (error) {
			troubled(ctx)(error as Error);
		}
		passing.settled(aborted, ctx);
	});
	pi.on("session_shutdown", async (event) => {
		context = undefined;
		clearInterval(usageTimer);
		usage = usageTimer = undefined;
		if (event.reason === "quit") delete shelf[CHOSEN];
		// Without live agents a new core is as good, and it may be a newer one.
		if (event.reason === "quit" || !live.size) return core.close();
		shelf[KEPT] = { core, live, background, owners, missed };
		hold();
	});
}
