// Continues the work in a new session, on another model, or both. The model
// writes the brief itself, OMS adds the facts it knows, and Pi keeps both
// sessions. Pi lets only commands replace a session, so the tool stores the
// brief and the `/oms handoff` command takes it when the agent has settled.
import { defineTool, type ExtensionAPI, type ExtensionCommandContext, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import type { SessionGuard } from "./consent.ts";
import { type Core, lasting } from "./core.ts";
import * as format from "./format.ts";
import { allowed, describe, inspect } from "./main.ts";
import type { MainPolicy, Run } from "./protocol.ts";
import { abroad } from "./schedule.ts";
import { repository, uncommitted } from "./status.ts";
import type { meter } from "./usage.ts";

type Model = NonNullable<ExtensionContext["model"]>;

/** Characters of one part of a brief. */
const PART = 2000;
const PARTS = ["goal", "constraints", "done", "verified", "remaining", "proposed", "decisions", "rejected", "files", "next"] as const;
/** What the user asked for and what was only suggested stay apart: a new session took a suggestion for a request. */
const LABELS: Partial<Record<(typeof PARTS)[number], string>> = { remaining: "Asked and not finished", proposed: "Proposed, not approved by the user" };

export interface HandoffHost {
	usage: Pick<ReturnType<typeof meter>, "handoff" | "inherit">;
	core: Pick<Core, "call" | "policy">;
	sessionGuard: SessionGuard;
	onBranch(session: string): Run[];
	background: Set<string>;
	/** Makes the results of a run arrive in another session. */
	give(run: string, session: string): void;
	/** The same for the ends of runs on other computers. */
	take(runs: string[], ctx: ExtensionContext): void;
	/** Keeps news of the agents back until `release`, which may come twice. */
	hold(): void;
	release(): void;
}

/** What the old session leaves to the new one. Pi builds the extension anew for it. */
interface Handed {
	usage: ReturnType<HandoffHost["usage"]["handoff"]>;
	model: Pick<Model, "provider" | "id">;
	thinking: ExtensionContext["thinkingLevel"];
	runs: string[];
	/** Runs on other computers whose end the old session was still to be told. */
	abroad: string[];
	/** The session it came from, and the goal that session had when the handoff began. */
	from: { session: string; goal?: string };
	expected?: string;
	finish?: () => Promise<void>;
}
const HANDED: unique symbol = lasting("handed") as never;
const shelf = globalThis as { [HANDED]?: Handed };

const name = (m: Pick<Model, "provider" | "id">): string => `${m.provider}/${m.id}`;

/** The one model that is meant and allowed. Nothing has changed when this throws. */
function pick({ model: current, modelRegistry }: ExtensionContext, wanted: string, policy: MainPolicy): Model {
	const models = modelRegistry.getAvailable();
	const want = wanted.trim().toLowerCase();
	const meant = [
		(m: Model) => name(m).toLowerCase() === want,
		(m: Model) => m.id.toLowerCase() === want,
		(m: Model) => name(m).toLowerCase().includes(want),
	];
	let found = meant.map((test) => models.filter(test)).find((some) => some.length) ?? [];
	// One model behind several logins: stay with the login in use.
	if (new Set(found.map((m) => m.id)).size === 1) {
		const here = found.filter((m) => m.provider === current?.provider);
		if (here.length) found = here;
	}
	const payer = (model: Model) => {
		const main = inspect({ model, modelRegistry });
		return { ok: main !== undefined && allowed(main, policy), text: main ? describe(main) : name(model) };
	};
	const [model] = found;
	if (model && found.length === 1) {
		const { ok, text } = payer(model);
		if (!ok) throw new Error(`${text}. OMS is set to subscriptions only, so nothing was changed.`);
		return model;
	}
	const usable = (found.length ? found : models).map((m) => ({ model: m, ...payer(m) })).filter((m) => m.ok);
	const names = usable.slice(0, 15).map((m) => format.clean(name(m.model)));
	if (usable.length > names.length) names.push(`${usable.length - names.length} more`);
	throw new Error(
		`${found.length ? `"${wanted}" fits ${found.length} models` : `No model with a login fits "${wanted}"`}; nothing was changed. ` +
			`Allowed here: ${names.join(", ") || "none"}.`,
	);
}

export function handoff(pi: ExtensionAPI, host: HandoffHost) {
	const { core, background } = host;
	let pending: { brief: string; model: Model; here: string; leaf: string | null; goal?: string } | undefined;
	let receive: ((prompt?: string, model?: Model) => Promise<void>) | undefined;
	let landing = false;
	/** The command works; the session can be replaced at any moment. */
	let going = false;
	/** The turn has ended, so the command may take the brief. */
	let settledOnce = false;
	/** The user spoke in this session after the tool was called. */
	let spoke = false;

	/** Facts come from Git and the core, not from the model's memory. */
	async function facts(ctx: ExtensionContext): Promise<string[]> {
		const unknown = (error: Error) => `unknown (${error.message.slice(0, 200)})`;
		const [repo, files] = await Promise.all([
			core.call("workspace.status", { cwd: ctx.cwd }).then(repository, unknown),
			core.call("workspace.changes", { cwd: ctx.cwd, since: "HEAD" }).then(uncommitted, unknown),
		]);
		return [`Directory: ${ctx.cwd}`, `Repository: ${repo}`, `Files not committed: ${files}`].map(format.clean);
	}

	const tool = defineTool({
		name: "oms_handoff",
		label: "OMS handoff",
		description:
			"Go on in a new session from your brief, on this or another model; fresh=false only switches the model of this session. " +
			"Only when the user asked or agreed; propose it when the context is nearly full. " +
			"The brief must stand alone; OMS adds Git state and running agents. Call it last and alone.",
		parameters: Type.Object({
			goal: Type.String(),
			constraints: Type.Optional(Type.String({ description: "What the user asked to keep or avoid" })),
			done: Type.Optional(Type.String()),
			verified: Type.Optional(Type.String({ description: "Checked how, what failed" })),
			remaining: Type.Optional(Type.String({ description: "Asked, not done" })),
			proposed: Type.Optional(Type.String({ description: "Suggested, not approved" })),
			decisions: Type.Optional(Type.String()),
			rejected: Type.Optional(Type.String({ description: "Approaches not to retry, and why" })),
			files: Type.Optional(Type.String()),
			next: Type.String({ description: "Next step of what was asked" }),
			model: Type.Optional(Type.String({ description: "provider/id or a unique part" })),
			fresh: Type.Optional(Type.Boolean()),
		}),
		async execute(_id, params, signal, _onUpdate, ctx) {
			if (ctx.mode !== "tui" && ctx.mode !== "rpc") {
				throw new Error(`A handoff needs a running Pi session; this one ends after its answer (${ctx.mode} mode).`);
			}
			const long = PARTS.filter((part) => (params[part]?.length ?? 0) > PART);
			if (long.length) throw new Error(`Too long: ${long.join(", ")}. Keep each part below ${PART} characters.`);
			const here = ctx.sessionManager.getSessionId();
			const leaf = ctx.sessionManager.getLeafId?.() ?? null;
			const current = host.sessionGuard(here, signal);
			// Capture the source before waiting on model policy or the session switch.
			let goal: string | undefined;
			if (params.fresh !== false) {
				try {
					goal = (await core.call("goal.get", { session: here })).goal?.id;
				} catch (error) {
					current();
					ctx.ui.notify(`The goal cannot be read, so it stays in this session: ${format.clean((error as Error).message)}`, "warning");
				}
				current();
			}
			const wanted = params.model?.trim();
			const model = wanted ? pick(ctx, wanted, await core.policy()) : ctx.model;
			current();
			if (!model) throw new Error("No model is selected.");
			if (params.fresh === false) {
				if (!wanted) throw new Error("Name a model, or leave out fresh=false for a new session.");
				const tokens = ctx.getContextUsage()?.tokens;
				if (tokens == null || !Number.isSafeInteger(tokens) || tokens < 0 || !Number.isSafeInteger(model.contextWindow) || model.contextWindow <= 0) {
					throw new Error("Context size or target window is unknown. Retry after Pi reports usage or request a new session.");
				}
				if (tokens >= model.contextWindow) {
					throw new Error(`This conversation (about ${tokens} tokens) leaves no reply space on ${name(model)} (${model.contextWindow}). Use a new session.`);
				}
				if (!(await pi.setModel(model))) throw new Error(`${name(model)} has no login.`);
				ctx.ui.notify(`This session goes on with ${name(model)}. About ${tokens} context tokens; cache reuse is unknown.`, "info");
				return { content: [{ type: "text", text: `${name(model)} goes on from here. Next: ${params.next}` }], details: { state: "switched", model: name(model) } };
			}
			const brief = [
				`${format.HANDED}; its conversation is not here. Do what the user asked; a proposal needs their yes first.`,
				...PARTS.flatMap((part) => {
					// The model may have read hostile text; the brief reaches the next session as the user's words.
					const text = format.clean(params[part] ?? "").trim();
					return text ? [`${LABELS[part] ?? `${part[0]?.toUpperCase()}${part.slice(1)}`}: ${text}`] : [];
				}),
			].join("\n\n");
			// From here on results wait for the new session; the old one would lose them.
			host.hold();
			pending = { brief, model, here, leaf, goal };
			settledOnce = spoke = false;
			return {
				content: [{ type: "text", text: `The new session with ${name(model)} starts when this turn ends. Stop here.` }],
				details: { state: "waiting for the turn to end", model: name(model) },
				terminate: true,
			};
		},
	});
	pi.registerTool({ ...tool, exposure: "deferred" });

	// Pi starts queued steering and follow-ups in this session after the tool ended the turn.
	pi.on("message_start", ({ message }) => {
		if (pending && message.role === "user") spoke = true;
	});

	// Pi input hooks may consume or rewrite sendUserMessage. Only the actual
	// prompt, after those hooks and before goal handling, can take ownership.
	pi.on("before_agent_start", async (event, ctx) => {
		if (receive) await receive(event.messageType === "user" && !event.images?.length ? event.prompt : undefined, ctx.model);
	});

	pi.on("agent_start", () => {
		if (!landing) return;
		landing = false;
		host.release();
	});

	return {
		tool,
		get waiting(): boolean {
			return pending !== undefined;
		},
		/** From the tool's call until the brief has arrived: a message in between would end up nowhere, or in its place. */
		get busy(): boolean {
			return pending !== undefined || going || receive !== undefined || landing;
		},

		/** The agent has ended its turn: time to go, unless the user stopped it. */
		settled(aborted: boolean, ctx: ExtensionContext): void {
			if (!pending) return;
			// Pi runs it as a command once every listener of this event is done.
			if (!aborted && !spoke) {
				settledOnce = true;
				return pi.sendUserMessage("/oms handoff", { expandPromptTemplates: true });
			}
			pending = undefined;
			host.release();
			ctx.ui.notify(
				aborted ? "The handoff was stopped; this session goes on." : "The handoff was not done because you went on in this session.",
				"info",
			);
		},

		/** The `/oms handoff` command. After the switch only plain data and `next` are valid. */
		async go(ctx: ExtensionCommandContext): Promise<void> {
			if (!pending) return ctx.ui.notify("Ask for it in your own words, such as: continue this in a new session.", "info");
			if (!settledOnce) return ctx.ui.notify("The handoff starts when this turn has ended.", "info");
			const { brief, model, here, leaf, goal } = pending;
			pending = undefined;
			const current = host.sessionGuard(here);
			going = true;
			try {
				current();
				// Read when the command actually switches, after the old turn settles.
				const known = await facts(ctx);
				current();
				if (leaf && !ctx.sessionManager.getBranch().some((entry) => entry.id === leaf)) {
					return ctx.ui.notify("The branch changed; the handoff was stopped.", "warning");
				}
				const file = ctx.sessionManager.getSessionFile();
				const runs = host.onBranch(here).filter((r) => background.has(r.id));
				// Only words of OMS and of the main model: a worker's text must not pass for the user's.
				const rows = runs.map((r) => `- ${r.id} ${r.action} ${format.who(r)}${r.action === "job" ? "" : `: ${r.task.split("\n", 1)[0]?.slice(0, 120)}`}`);
				const away = abroad(here);
				const more = away.length > 20 ? ` and ${away.length - 20} more` : "";
				const message = [
					brief,
					"",
					["Known to OMS at the handover:", ...known].join("\n"),
					...(rows.length ? ["Still working; their results will arrive here as messages:", ...rows.map(format.clean)] : []),
					...(away.length ? [`Runs on other computers: ${away.slice(0, 20).join(", ")}${more}. When one ends, a message says so here; \`oms attach ID\` shows its output.`] : []),
					file ? `Earlier session, only if something is missing: ${file}` : "The earlier session was not saved.",
				].join("\n");
				const same = ctx.model && name(ctx.model) === name(model);
				const handed: Handed = { usage: host.usage.handoff(), model, thinking: same ? ctx.thinkingLevel : undefined, runs: runs.map((r) => r.id), abroad: away, from: { session: here, goal } };
				shelf[HANDED] = handed;
				const { cancelled } = await ctx.newSession({
					...(file ? { parentSession: file } : {}),
					// An error that leaves this callback would end Pi.
					withSession: async (next) => {
						try {
							const matched = !!next.model && name(next.model) === name(model);
							if (!matched) {
								next.ui.setEditorText(message);
								return next.ui.notify(`Pi could not switch to ${name(model)}, so nothing was sent. The brief is in the editor.`, "error");
							}
							const back = file ? "The earlier session is kept; /resume goes back to it." : "The earlier session was not saved.";
							next.ui.notify(`New session with ${name(model)}. ${back}`, "info");
							handed.expected = message;
							await next.sendUserMessage(message);
						} catch (error) {
							try {
								next.ui.notify(`Handoff: ${(error as Error).message}`, "error");
							} catch {
								// This session was replaced too.
							}
						} finally {
							// The destination may already have been replaced too.
							await handed.finish?.().catch(() => {});
						}
					},
				});
				if (cancelled) ctx.ui.notify("Another extension refused the new session; this one goes on.", "warning");
			} finally {
				going = false;
				delete shelf[HANDED];
				host.release();
			}
		},

		/** Pi confirms the actual destination model in withSession, after session_start. */
		async arrive(ctx: ExtensionContext, loadGoal: (from?: Handed["from"]) => Promise<void>): Promise<boolean> {
			const handed = shelf[HANDED];
			delete shelf[HANDED];
			if (!handed) return false;
			const here = ctx.sessionManager.getSessionId();
			const current = host.sessionGuard(here);
			receive = async (prompt, model) => {
				receive = undefined;
				current();
				const matched = prompt !== undefined && prompt === handed.expected && model && name(model) === name(handed.model);
				// A rewritten prompt can run for an entire turn. Its work is not
				// ours to hold notices behind, even while the goal is loading.
				if (!matched) host.release();
				await loadGoal(matched ? handed.from : undefined);
				current();
				if (!matched) {
					if (handed.expected) ctx.ui.notify("The brief did not arrive unchanged on the chosen model. The earlier session keeps its goal and agents.", "warning");
					return;
				}
				if (handed.usage) host.usage.inherit(handed.usage);
				for (const run of handed.runs) host.give(run, here);
				if (handed.abroad.length) host.take(handed.abroad, ctx);
				landing = true;
			};
			handed.finish = async () => {
				try {
					// No prompt at all: initialise the destination as an ordinary session.
					await receive?.();
				} finally {
					host.release();
				}
			};
			const model = ctx.modelRegistry.find(handed.model.provider, handed.model.id);
			try {
				// A new session starts with the default model, whatever the last one used.
				if (model && (!ctx.model || name(ctx.model) !== name(model))) await pi.setModel(model);
				if (handed.thinking) pi.setThinkingLevel(handed.thinking);
			} catch (error) {
				ctx.ui.notify((error as Error).message, "error");
			}
			return true;
		},
	};
}
