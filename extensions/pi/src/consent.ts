// Asks the user before a run that costs money. The core decides which runs need
// that and refuses them until a request carries the answer, which is kept here.
import type { ExtensionContext } from "@earendil-works/pi-coding-agent";
import { clean } from "./format.ts";
import type { Paid, RunRequest } from "./protocol.ts";

/** A yes to every run on an account, for one session and, if the config says so, some minutes. */
export interface Approval {
	session: string;
	/** Seconds since the epoch. */
	until?: number;
}

export interface ConsentHost {
	session(): string | undefined;
	/** How long an approval holds; 0 is the whole session. */
	minutes(): Promise<number>;
}

export class Consent {
	/** Kept over /reload, which goes on in the same session; a new session drops them. */
	private readonly granted: Map<string, Approval>;
	/** Accounts the user refused. A model cannot ask again before the user says something. */
	private readonly refused = new Set<string>();
	private last: Promise<unknown> = Promise.resolve();
	private readonly host: ConsentHost;
	now = (): number => Date.now() / 1000;

	constructor(granted: Map<string, Approval>, host: ConsentHost) {
		this.granted = granted;
		this.host = host;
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
		const gone = [...this.granted].filter(([, { session }]) => session !== here).map(([account]) => account);
		for (const account of gone) this.granted.delete(account);
		return gone;
	}

	/** Withdraws the approval of one account, or of all; returns the accounts. */
	revoke(account?: string): string[] {
		const gone = this.active().map(([name]) => name).filter((name) => !account || name === account);
		for (const name of gone) this.granted.delete(name);
		return gone;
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
		try {
			return await start(request);
		} catch (error) {
			// Not `instanceof`: a core kept over a reload throws the class of the old modules.
			const paid = (error as { paid?: Paid } | null)?.paid;
			if (!paid) throw error;
			if (!ctx.hasUI) throw new Error(`${(error as Error).message}. No question can be shown here, which counts as no; the user can agree in Pi's terminal.`);
			// One dialog at a time: the answer to the first can settle the others.
			const answer = this.last.then(() => this.ask(ctx, paid, request.task, signal));
			this.last = answer.catch(() => {});
			const said = await answer;
			if (said === "no") throw new Error(`The user declined to pay for ${paid.account}, so nothing was started. Do not ask for it again; go on without it.`);
			if (said !== "yes") {
				throw new Error(
					`Nobody answered whether to pay for ${paid.account}, which counts as no, so nothing was started. ` +
						"The question may have been closed, or not shown where the user is; they can answer it in Pi's terminal. Do not ask again on your own.",
				);
			}
			return start({ ...request, paid: paid.account });
		}
	}

	private async ask(ctx: Pick<ExtensionContext, "ui">, paid: Paid, task: string, signal?: AbortSignal): Promise<"yes" | "no" | "none"> {
		signal?.throwIfAborted();
		const { account, provider, model, cost } = paid;
		if (this.active().some(([name]) => name === account)) return "yes";
		if (this.refused.has(account)) return "no";
		const minutes = await this.host.minutes();
		// Each yes names the action: a voice client such as pi-mobile then wants "yes, pay" said, not a bare yes.
		const once = "Yes, pay for this run";
		const always = `Yes, pay for every run on ${account} ${minutes ? `for ${minutes} minutes` : "in this session"}`;
		// The model writes the task, and can write the name of a model: OMS's own
		// words come first, theirs are short and on one line.
		const short = (text: string) => clean(text).replace(/\s+/g, " ").trim().slice(0, 160);
		const title = `Pay for an agent on ${account}?\nIt is ${cost}. ${provider}, model ${short(model)}\nTask: ${short(task)}`;
		// The first option is preselected: a stray Enter must not spend money.
		const picked = await ctx.ui.select(title, ["No", once, always], { blockedKind: "permission", ...(signal ? { signal } : {}) });
		signal?.throwIfAborted();
		const session = this.host.session();
		if (picked === always && session) this.granted.set(account, { session, ...(minutes ? { until: this.now() + minutes * 60 } : {}) });
		if (picked === always || picked === once) return "yes";
		// Only an answer of the user's own is what they want; anything else is no for now.
		this.refused.add(account);
		return picked === "No" ? "no" : "none";
	}
}
