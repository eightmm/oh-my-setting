// Pi tools, commands and status for the OMS V2 core. Nothing runs until a tool
// or command needs it, and no policy is decided here.
import type { AgentToolResult, ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Text } from "@earendil-works/pi-tui";
import { Type } from "typebox";
import { Advisor, MODES, type Mode } from "./advisor.ts";
import { Core, type CoreOptions } from "./core.ts";
import * as format from "./format.ts";
import { Hub, TABS, type Tab } from "./hub.ts";
import { jobs } from "./jobs.ts";
import { ACTIONS, isLive, type Notice, PROFILES, type Run, type RunRequest, VERDICTS } from "./protocol.ts";
import { Usage } from "./usage.ts";
import { allowed, describe, guard, inspect } from "./main.ts";

/** A plain JSON Schema enum, which every model provider accepts. */
const choice = <T extends string>(values: readonly T[]) => Type.Unsafe<T>({ type: "string", enum: values });

/** How often the usage panel asks for new limits; the core caches them too. */
const USAGE_MS = 5 * 60_000;

/** Runs that end within this time share a message, and so a model call. */
const TOGETHER_MS = 400;

/** How an end is told: `quiet` starts a turn only when the run did not succeed. */
type Told = "result" | "quiet" | "advice";

/** One page of a report or transcript for the model. */
const PAGE = 24_000;

/**
 * What a session leaves to the next one in this Pi process while agents still
 * work. Pi replaces the extension on /new, /resume, /fork and /reload.
 */
interface Kept {
	core: Core;
	live: Map<string, Run>;
	background: Map<string, Told>;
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
	const background = kept?.background ?? new Map<string, Told>();
	/** Ended runs that wait for others to share their message. */
	const ready = new Map<string, { run: Run; kind: Told }>();
	let soon: NodeJS.Timeout | undefined;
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
		track(reply.run);
		return reply;
	}

	/** The first notice of a run can be late, or far off while it waits for a slot. */
	function track(run: Run): void {
		if (!live.has(run.id) && !ended.has(run.id)) live.set(run.id, run);
	}

	jobs(pi, core, (run, wake) => {
		track(run);
		announce(run.id, wake ? "result" : "quiet");
	});

	function announce(id: string, kind: Told): void {
		background.set(id, kind);
		const run = ended.get(id);
		if (run) deliver(run);
	}

	function deliver(run: Run): void {
		const kind = background.get(run.id);
		if (!kind || !background.delete(run.id)) return;
		// Asked for in a session that is not open any more.
		if (run.session !== context?.sessionManager.getSessionId()) {
			context?.ui.notify(`${run.action === "job" ? "Job" : "Agent"} ${run.id} of another session ended: ${run.status}. /oms agents shows its report.`, "info");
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
			pi.sendMessage(message([run]), { deliverAs: "nextTurn" });
			context?.ui.notify(`Advisor: ${format.who(run)} has remarks; they go along with your next prompt.`, "info");
		} else if (run.status !== "cancelled") {
			ready.set(run.id, { run, kind });
			soon ??= setTimeout(flush, TOGETHER_MS).unref();
		}
	}

	function flush(): void {
		soon = undefined;
		const all = [...ready.values()];
		ready.clear();
		if (!all.length) return;
		const wakes = all.some(({ run, kind }) => kind === "result" || run.status !== "succeeded");
		pi.sendMessage(message(all.map(({ run }) => run)), wakes ? { deliverAs: "steer", triggerTurn: true } : { triggerTurn: false });
		if (wakes) return;
		const what = all.map(({ run }) => `${format.who(run)} succeeded in ${format.seconds(run)}s`);
		context?.ui.notify(what.join("; "), "info");
	}

	/** The model has read how this run ended, so no message needs to tell it. */
	function known(id: string): void {
		background.delete(id);
		ready.delete(id);
	}

	const message = (runs: Run[]) => ({
		customType: "oms-result",
		content: runs.map(format.report).join("\n\n"),
		display: true,
		details: { run: runs[0], runs },
	});

	function lost(reason: string): void {
		context?.ui.notify(`${reason}. Its running agents and commands are stopped; the next call starts a new core.`, "warning");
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
				Type.String({ description: "Or an account from oms_agents, a metered one only if the user asks for it. Omit to let OMS choose" }),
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

	pi.registerTool({
		name: "oms_agents",
		label: "OMS agents",
		description: "List this session's agent runs, or the available providers with models and remaining quota.",
		parameters: Type.Object({ providers: Type.Optional(Type.Boolean()) }),
		async execute(_id, params, _signal, _onUpdate, ctx) {
			if (params.providers) {
				const { providers } = await core.call("providers.list", {});
				return text(providers.map((p) => `${format.provider(p)}\n${format.models(p)}`).join("\n"));
			}
			const { runs } = await core.call("agent.list", { session: base(ctx).session, limit: 30 });
			return text(runs.map(format.line).join("\n") || "No agent runs in this session.");
		},
	});

	pi.registerTool({
		name: "oms_result",
		label: "OMS result",
		description: "Read the full report, transcript or patch path of an agent or background command, and optionally record what you decided about it.",
		parameters: Type.Object({
			id: Type.String(),
			transcript: Type.Optional(Type.Boolean({ description: "What it printed, also while it runs: the end, or a part from offset" })),
			offset: Type.Optional(Type.Number({ minimum: 0, description: "Where to go on; 0 is the beginning" })),
			verdict: Type.Optional(choice(VERDICTS)),
		}),
		async execute(_id, { id, transcript, offset, verdict }) {
			if (verdict) await core.call("agent.verdict", { id, verdict });
			const { run, text: full } = await core.call("agent.result", { id });
			if (!isLive(run)) known(id);
			if (transcript) return text(`${format.line(run)}\n${await output(run, offset)}`, run);
			if (isLive(run)) {
				const how = background.has(id) ? "Its result will arrive as a message; do not ask again." : "Ask again later.";
				return text(`${format.line(run)}\nStill working. ${how}`, run);
			}
			const from = offset ?? 0;
			const body = format.clean(full || run.summary);
			const rest = body.length - from - PAGE;
			const more = rest > 0 ? `\n[${rest} more characters; continue with offset ${from + PAGE}]` : "";
			return text(`${format.facts(run)}\n${format.quote(body.slice(from, from + PAGE), run)}${more}`, run);
		},
	});

	/** A part of a transcript; offsets are bytes, as the core counts them. */
	async function output(run: Run, offset?: number): Promise<string> {
		const { text: page, next } = await core.call("agent.output", { id: run.id, ...(offset === undefined ? {} : { offset }) });
		if (offset === undefined) return `${format.quote(page.slice(-PAGE), run)}\n[the end so far; offset 0 is the beginning]`;
		if (!page) return "[nothing after this offset]";
		const cut = page.length > PAGE ? page.lastIndexOf("\n", PAGE) + 1 || PAGE : page.length;
		const shown = page.slice(0, cut);
		const then = cut < page.length ? offset + Buffer.byteLength(shown) : next;
		return `${format.quote(shown, run)}\n[continue with offset ${then}]`;
	}

	pi.registerTool({
		name: "oms_cancel",
		label: "OMS cancel",
		description: "Stop a running agent or background command.",
		parameters: Type.Object({ id: Type.String() }),
		async execute(_id, { id }) {
			const { run } = await core.call("agent.cancel", { id });
			return text(isLive(run) ? `Cancelling ${id}.` : `${id} had already ended: ${run.status}.`);
		},
	});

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

	pi.on("session_start", (_event, ctx) => {
		context = ctx;
		if (ctx.mode === "tui") showUsage(ctx, chosen.usage);
		if (!kept) return;
		core.attach(listener);
		for (const tell of kept.missed) tell(listener);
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
	pi.on("agent_settled", async (_event, ctx) => {
		if (usage) void loadUsage();
		try {
			const found = await advisor.settle(look(ctx));
			// Starting can take seconds of probing; Pi need not wait for it.
			if (found?.run) void advise(ctx, found.base).catch(troubled(ctx));
			else if (found) ctx.ui.notify(`Worth a review: ${found.why}. /oms advisor now asks another model.`, "info");
		} catch (error) {
			troubled(ctx)(error as Error);
		}
	});
	pi.on("session_shutdown", async (event) => {
		context = undefined;
		clearInterval(usageTimer);
		usage = usageTimer = undefined;
		if (event.reason === "quit") delete shelf[CHOSEN];
		// Without live agents a new core is as good, and it may be a newer one.
		clearTimeout(soon);
		if (event.reason === "quit" || !(live.size + ready.size)) return core.close();
		// What has ended but was not told yet is told by the next session.
		const missed: Kept["missed"] = [...ready.values()].map(({ run, kind }) => {
			background.set(run.id, kind);
			return (next) => next.onNotice({ method: "agent.finished", params: { run } });
		});
		shelf[KEPT] = { core, live, background, missed };
		core.attach({
			onNotice: (notice) => missed.push((next) => next.onNotice(notice)),
			onLost: (reason) => missed.push((next) => next.onLost(reason)),
			onRecovered: () => {},
		});
	});
}
