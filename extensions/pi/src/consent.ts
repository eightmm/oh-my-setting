// Asks the user before a run that costs money. The core decides which runs need
// that and refuses them until a request carries the answer, which is kept here.
import type { ExtensionContext } from "@earendil-works/pi-coding-agent";
import { clean, flat } from "./format.ts";
import type { Paid, RunRequest } from "./protocol.ts";

/** Capture a tool call's owner; recheck after a wait, before using an answer. */
export type SessionGuard = (session: string, signal?: AbortSignal) => () => void;

/** Milliseconds a question that costs nothing waits, so that a user who is away does not stop the work. */
export const PATIENCE = 120_000;

/** What the model reads when it could not have the user's yes. */
export const denied = (said: "no" | "unanswered", outcome: string): string =>
	said === "no" ? `The user said no; ${outcome}.` : `Nobody answered within ${PATIENCE / 60_000} minutes; ${outcome}. Go on, do not ask again on your own, and say in your final reply what still needs the user's yes.`;

/** A yes to every run on an account, for one session and, if the config says so, some minutes. */
export interface Approval {
	session: string;
	/** Seconds since the epoch. */
	until?: number;
	/** When the user gave it, in milliseconds since the epoch. */
	given?: number;
}

export interface ConsentHost {
	session(): string | undefined;
	/** How long an approval holds; 0 is the whole session. */
	minutes(): Promise<number>;
	/** Tells the core that a session's yes to every run on an account ended: its runs that wait then do not start. */
	withdraw(session: string, account: string): void;
	/** The question is about to be asked; telling the user so answers nothing. What it returns is called once the question waits no more. */
	asking?(account: string): () => void;
}

export class Consent {
	/** Kept over /reload, which goes on in the same session; a new session drops them. */
	private readonly granted: Map<string, Approval>;
	/** Accounts the user refused, or was asked about and did not answer. A model cannot ask again before the user says something. */
	private readonly refused = new Map<string, "no" | "none">();
	private readonly host: ConsentHost;
	private last: Promise<unknown> = Promise.resolve();
	now = (): number => Date.now() / 1000;

	constructor(granted: Map<string, Approval>, host: ConsentHost) {
		this.granted = granted;
		this.host = host;
	}

	/** One question at a time: Pi would hide the first behind the next, and its countdown would run unseen. */
	private inTurn<T>(ask: () => Promise<T>): Promise<T> {
		const answer = this.last.then(ask);
		this.last = answer.catch(() => {});
		return answer;
	}

	/** Asks before OMS keeps or schedules something. No answer in time counts as no, but the model is told which it was. */
	confirmed(ctx: Pick<ExtensionContext, "ui">, current: () => void, title: string, message: string, signal?: AbortSignal): Promise<"yes" | "no" | "unanswered"> {
		return this.inTurn(async () => {
			current();
			// Like Pi's countdown, which runs in whole seconds, this clock stands still while the computer sleeps.
			const asked = performance.now();
			if (await ctx.ui.confirm(title, message, { timeout: PATIENCE, ...(signal ? { signal } : {}) })) return "yes";
			// Pi says no for both.
			return performance.now() - asked >= PATIENCE - 1000 ? "unanswered" : "no";
		});
	}

	/** The user spoke, so a new request may be what they want now. */
	heard(): void {
		this.refused.clear();
	}

	/** Approvals of this session that still hold, by account. Those of another session wait for `arrive`, which tells the user. */
	active(): [string, Approval][] {
		for (const [account, { until }] of this.granted) if (until !== undefined && until <= this.now()) this.granted.delete(account);
		const here = this.host.session();
		return [...this.granted].filter(([, { session }]) => here !== undefined && session === here);
	}

	/** In a new session: the accounts whose approval stayed behind. */
	arrive(): string[] {
		const here = this.host.session();
		const gone = [...this.granted].filter(([, { session }]) => session !== here);
		for (const [account, { session }] of gone) this.end(account, session);
		return gone.map(([account]) => account);
	}

	/** What a withdrawal of these accounts means for the runs on them. */
	withdrawn(gone: string[]): string {
		return `Withdrawn: ${gone.join(", ")}. OMS asks again before a paid run; runs still waiting do not start, runs already started go on.`;
	}

	/** Withdraws the approval of one account, or of all; returns the accounts. */
	revoke(account?: string): string[] {
		const gone = this.active().filter(([name]) => !account || name === account);
		for (const [name, { session }] of gone) this.end(name, session);
		return gone.map(([name]) => name);
	}

	private end(account: string, session: string): void {
		this.granted.delete(account);
		this.host.withdraw(session, account);
	}

	/** What holds, one part per account, such as `codex-api for 25m`. */
	describe(): string[] {
		return this.active().map(([account, { until }]) =>
			clean(`${account} ${until === undefined ? "in this session" : `for ${Math.max(1, Math.ceil((until - this.now()) / 60))}m`}`),
		);
	}

	/** Starts a run, and once more with the user's consent if that is all it lacks. */
	async start<T>(
		ctx: Pick<ExtensionContext, "hasUI" | "ui">,
		request: Omit<RunRequest, "paid">,
		start: (request: RunRequest) => Promise<T>,
		signal?: AbortSignal,
	): Promise<T> {
		const session = request.session ?? this.host.session();
		try {
			return await start(request);
		} catch (error) {
			// Not `instanceof`: a core kept over a reload throws the class of the old modules.
			const paid = (error as { paid?: Paid } | null)?.paid;
			if (!paid) throw error;
			if (!ctx.hasUI) throw new Error(`${(error as Error).message}. No question can be shown here, which counts as no; the user can agree in Pi's terminal.`);
			// The answer to the first can settle the others.
			const said = await this.inTurn(() => this.ask(ctx, paid, request.task, session, signal));
			this.checkSession(session, signal);
			const { account } = paid;
			if (said === "no") throw new Error(`The user declined to pay for ${account}, so nothing was started. Do not ask for it again; go on without it.`);
			if (said === "none") throw new Error(`Nobody answered whether to pay for ${account}, which counts as no, so nothing was started. Do not ask again on your own.`);
			if (said === "unanswered") {
				throw new Error(`Whether to pay for ${account} was asked and not answered, which counts as no until the user writes again, so nothing was started. Do not ask again on your own.`);
			}
			// A run on the yes to every run is marked, so that the core does not start it once that yes has ended.
			// The core stops it if the yes is withdrawn before the run starts, even before the core has it.
			const grant = said === "every" ? this.active().find(([name]) => name === account)?.[1] : undefined;
			if (said === "every" && !grant) throw new Error("Approval ended; no paid run started.");
			const standing = grant && {
				...(grant.until === undefined ? {} : { until: Math.floor(grant.until) }),
				...(grant.given === undefined ? {} : { given_ms: Math.floor(grant.given) }),
			};
			return start({ ...request, paid: account, ...(standing ? { standing } : {}) });
		}
	}

	// A request may wait for the core, another dialog, or the user's answer.
	private checkSession(session: string | undefined, signal?: AbortSignal): asserts session is string {
		signal?.throwIfAborted();
		if (!session || this.host.session() !== session) throw new Error("Session changed; no paid run started.");
	}

	private async ask(ctx: Pick<ExtensionContext, "ui">, paid: Paid, task: string, session: string | undefined, signal?: AbortSignal): Promise<"every" | "once" | "no" | "none" | "unanswered"> {
		this.checkSession(session, signal);
		const { account, provider, model, cost } = paid;
		if (this.active().some(([name]) => name === account)) return "every";
		const before = this.refused.get(account);
		if (before) return before === "no" ? "no" : "unanswered";
		const minutes = await this.host.minutes();
		this.checkSession(session, signal);
		// Each yes names the action: a voice client such as pi-mobile then wants "yes, pay" said, not a bare yes.
		const once = "Yes, pay for this run";
		const always = `Yes, pay for every run on ${account} ${minutes ? `for ${minutes} minutes` : "in this session"}`;
		// The model writes the task, and can write the name of a model: OMS's own
		// words come first, theirs are short and on one line.
		const short = (text: string) => flat(text).slice(0, 160);
		const title = `Pay for an agent on ${account}?\nIt is ${cost}. ${provider}, model ${short(model)}\nTask: ${short(task)}`;
		const answered = this.host.asking?.(account);
		let picked: string | undefined;
		try {
			// The first option is preselected: a stray Enter must not spend money.
			picked = await ctx.ui.select(title, ["No", once, always], { blockedKind: "permission", ...(signal ? { signal } : {}) });
		} finally {
			answered?.();
		}
		this.checkSession(session, signal);
		if (picked === always) {
			this.granted.set(account, { session, given: this.now() * 1000, ...(minutes ? { until: this.now() + minutes * 60 } : {}) });
			return "every";
		}
		if (picked === once) return "once";
		// Only an answer of the user's own is what they want; anything else is no for now.
		const said = picked === "No" ? "no" : "none";
		this.refused.set(account, said);
		return said;
	}
}
