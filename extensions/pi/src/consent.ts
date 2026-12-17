// Asks the user before a run that costs money. The core decides which runs need
// that and refuses them until a request carries the answer, which is kept here.
import type { ExtensionContext } from "@earendil-works/pi-coding-agent";
import { clean } from "./format.ts";
import type { Paid, RunRequest } from "./protocol.ts";

export class Consent {
	/** Accounts the user agreed to until Pi quits. */
	private readonly granted: Set<string>;
	/** Accounts the user refused. A model cannot ask again before the user says something. */
	private readonly refused = new Set<string>();
	private last: Promise<unknown> = Promise.resolve();

	constructor(granted: Set<string>) {
		this.granted = granted;
	}

	/** The user spoke, so a new request may be what they want now. */
	heard(): void {
		this.refused.clear();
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
			if (!paid || !ctx.hasUI) throw error;
			// One dialog at a time: the answer to the first can settle the others.
			const answer = this.last.then(() => this.ask(ctx, paid, request.task, signal));
			this.last = answer.catch(() => {});
			if (!(await answer)) {
				throw new Error(`The user declined to pay for ${paid.account}, so nothing was started. Do not ask for it again; go on without it.`);
			}
			return start({ ...request, paid: paid.account });
		}
	}

	private async ask(ctx: Pick<ExtensionContext, "ui">, paid: Paid, task: string, signal?: AbortSignal): Promise<boolean> {
		signal?.throwIfAborted();
		const { account, provider, model, cost } = paid;
		if (this.granted.has(account)) return true;
		if (this.refused.has(account)) return false;
		const once = "Yes, this run";
		const always = `Yes, every run on ${account} until Pi quits`;
		// The model writes the task, and can write the name of a model: OMS's own
		// words come first, theirs are short and on one line.
		const short = (text: string) => clean(text).replace(/\s+/g, " ").trim().slice(0, 160);
		const title = `Pay for an agent on ${account}?\nIt is ${cost}. ${provider}, model ${short(model)}\nTask: ${short(task)}`;
		// The first option is preselected: a stray Enter must not spend money.
		const picked = await ctx.ui.select(title, ["No", once, always], { blockedKind: "permission", ...(signal ? { signal } : {}) });
		signal?.throwIfAborted();
		if (picked === always) this.granted.add(account);
		if (picked === always || picked === once) return true;
		this.refused.add(account);
		return false;
	}
}
