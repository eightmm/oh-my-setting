// Who pays for Pi's own model. Workers are checked in the core, but only Pi
// knows its model and login, and it offers no way to refuse a model switch. A
// request that is not covered is therefore stopped just before it is sent.
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { clean } from "./format.ts";
import type { Core } from "./core.ts";
import type { MainPolicy } from "./protocol.ts";

export interface Main {
	model: string;
	provider: string;
	billing: "verified_subscription" | "verified_metered" | "unknown_billing" | "local";
	why: string;
}

/** Pi sign-ins that draw on a plan, with the endpoint each belongs to; a test holds the core's list to the same. */
export const PLANS: Record<string, string> = {
	"openai-codex": "chatgpt.com",
	"google-ai-ultra": "generativelanguage.googleapis.com",
	"github-copilot": "githubcopilot.com",
	"kimi-coding": "api.kimi.com",
	meta: "api.meta.ai",
	xai: "api.x.ai",
};
/** Their keys can belong to a prepaid plan, which Pi cannot tell. */
const KEY_PLANS = /^(zai|opencode-go|kimi-coding|qwen-token-plan|xiaomi-token-plan)/;

/** Reads the kind of login only, never a credential. */
export function inspect(ctx: Pick<ExtensionContext, "model" | "modelRegistry">): Main | undefined {
	const { model, modelRegistry: registry } = ctx;
	if (!model) return undefined;
	const { provider } = model;
	const as = (billing: Main["billing"], why: string): Main => ({
		model: clean(`${provider}/${model.id}`), provider, billing, why: clean(why),
	});
	if ((model.api as string) === "pi-virtual") return as("unknown_billing", "a virtual model can use any provider");
	// URL normalizes ambiguous spellings, including backslashes, short IPs
	// and default ports. Compare the original authority before trusting it.
	let host = "";
	const raw = /^(https?):\/\/([^/?#]+)/i.exec(model.baseUrl);
	if (raw && !/[\\\s\p{Cc}]/u.test(model.baseUrl)) {
		const url = URL.parse(model.baseUrl);
		const authority = raw[2]!;
		// A bracketed IPv6 literal can spell ::1 in long form. Do not
		// accept shortened or non-decimal IPv4 via URL normalization.
		if (url && /^(?:localhost|127\.0\.0\.1|\[[0-9a-f:.]+\])(?::\d*)?$/i.test(authority) &&
			["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) return as("local", "loopback endpoint");
		if (raw[1] === "https" && authority === url?.hostname && authority.length <= 253 &&
			authority.split(".").every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label))) host = authority;
	}
	if (registry.isUsingOAuth(model)) {
		if (provider === "anthropic") return as("verified_metered", "Anthropic bills a Claude login in Pi per token");
		if (provider === "openai")
			return as("unknown_billing", "a sign-in at api.openai.com can be billed per token to an API organization, which OMS cannot tell");
		const own = registry.getRegisteredProviderConfig(provider) ?? registry.getRegisteredNativeProvider(provider);
		const home = PLANS[provider];
		return home && !own && (host === home || host.endsWith(`.${home}`))
			? as("verified_subscription", "plan login")
			: as("unknown_billing", "a login that is not a known plan");
	}
	const auth = registry.getProviderAuthStatus(provider);
	if (!auth.configured) return as("unknown_billing", "no login");
	if (KEY_PLANS.test(provider)) return as("unknown_billing", "the key may belong to a plan or not");
	return as("verified_metered", auth.source === "environment" && auth.label ? `API key from ${auth.label}` : "API key");
}

export function allowed(main: Main, policy: MainPolicy): boolean {
	if (main.billing === "verified_subscription" || main.billing === "local") return true;
	if (policy.allow_main_providers.includes(main.provider)) return true;
	return main.billing === "verified_metered" ? policy.metered_allowed : !policy.subscription_only;
}

export const describe = (main: Main): string => `${main.model}: ${main.billing.replace("_", " ")}, ${main.why}`;

/** The logins that would pass, so that nobody has to try them one by one. */
function covered(ctx: ExtensionContext): string {
	const { modelRegistry } = ctx;
	const fits = (model: NonNullable<ExtensionContext["model"]>) =>
		/^(verified_subscription|local)$/.test(inspect({ model, modelRegistry })?.billing ?? "");
	const names = [...new Set(modelRegistry.getAvailable().filter(fits).map((m) => clean(m.provider)))];
	return names.length ? `a model of ${names.slice(0, 5).join(", ")}` : "another model";
}

/**
 * Stops every request Pi announces to an extension. Asking for the policy starts the core.
 * Returns why a request would be stopped now, for whoever wants to know before sending.
 */
export function guard(pi: ExtensionAPI, core: Pick<Core, "policy" | "problem">): (ctx: ExtensionContext) => Promise<string | undefined> {
	const stopped = async (ctx: ExtensionContext): Promise<Main | undefined> => {
		const main = inspect(ctx);
		if (!main || main.billing === "verified_subscription" || main.billing === "local") return undefined;
		return allowed(main, await core.policy()) ? undefined : main;
	};
	const why = (ctx: ExtensionContext, main: Main) =>
		core.problem
			? `OMS did not send this: ${describe(main)}. It cannot read whether you allow that: ${core.problem}`
			: `OMS did not send this: ${describe(main)}. OMS is set to subscriptions only. Pick ${covered(ctx)} with /model, ` +
				`or add "${main.provider}" to allow_main_providers under [billing] in ~/.config/oms/config.toml.`;
	const explain = (ctx: ExtensionContext, main: Main) => ctx.ui.notify(why(ctx, main), "error");

	pi.on("input", async (event, ctx) => {
		const main = await stopped(ctx);
		if (!main) return undefined;
		explain(ctx, main);
		if (event.source === "interactive") ctx.ui.setEditorText(event.text);
		return { action: "handled" };
	});
	// Follow-ups, retries and messages of extensions do not pass `input`. An
	// abort here comes before Pi resolves the login; later hooks are too late.
	pi.on("context", async (_event, ctx) => {
		const main = await stopped(ctx);
		if (!main) return undefined;
		explain(ctx, main);
		ctx.abort();
		return undefined;
	});
	for (const event of ["session_before_compact", "session_before_tree"] as const) {
		pi.on(event as "session_before_compact", async (_event, ctx) => ((await stopped(ctx)) ? { cancel: true } : undefined));
	}
	pi.on("cache_warming_decision", async (_event, ctx) => ((await stopped(ctx)) ? { action: "stop" } : undefined));
	pi.on("model_select", async (_event, ctx) => {
		const main = await stopped(ctx);
		if (main) ctx.ui.notify(`OMS will not send to ${describe(main)}.`, "warning");
	});
	return async (ctx) => {
		const main = await stopped(ctx);
		return main && why(ctx, main);
	};
}
