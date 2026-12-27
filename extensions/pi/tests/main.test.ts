import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { allowed, inspect } from "../src/main.ts";
import type { MainPolicy } from "../src/protocol.ts";

interface Case {
	oauth?: boolean;
	own?: boolean;
	api?: string;
	auth?: { configured: boolean; source?: string; label?: string };
}
const look = (provider: string, baseUrl: string, { oauth = false, own = false, api = "x", auth = { configured: true } }: Case = {}) =>
	inspect({
		model: { provider, id: "m", baseUrl, api },
		modelRegistry: {
			isUsingOAuth: () => oauth,
			getRegisteredProviderConfig: () => (own ? {} : undefined),
			getRegisteredNativeProvider: () => undefined,
			getProviderAuthStatus: () => auth,
		},
	} as unknown as Parameters<typeof inspect>[0]);

const codex = "https://chatgpt.com/backend-api";
const strict: MainPolicy = { subscription_only: true, metered_allowed: false, allow_main_providers: [] };

test("only a documented plan login at its own endpoint is a subscription", () => {
	const billing = (...args: Parameters<typeof look>) => look(...args)?.billing;
	const cases = JSON.parse(readFileSync(new URL("../../../tests/fixtures/pi-plan.json", import.meta.url), "utf8"));
	for (const [url, expected] of cases) {
		const account = look("openai-codex", url, { oauth: true })!;
		assert.equal(account.billing, expected ? "verified_subscription" : "unknown_billing", url);
		assert.equal(allowed(account, strict), expected, url);
	}
	const local = JSON.parse(readFileSync(new URL("../../../tests/fixtures/pi-loopback.json", import.meta.url), "utf8"));
	for (const [url, expected] of local) {
		const account = look("local", url)!;
		assert.equal(account.billing === "local", expected, url);
		assert.equal(allowed(account, strict), expected, url);
	}
	assert.equal(billing("github-copilot", "https://api.business.githubcopilot.com", { oauth: true }), "verified_subscription");
	assert.equal(billing("openai-codex", "https://chatgpt.com.example.net/x", { oauth: true }), "unknown_billing");
	assert.equal(billing("openai-codex", codex, { oauth: true, own: true }), "unknown_billing");
	assert.equal(billing("openrouter", "https://openrouter.ai/api/v1", { oauth: true }), "unknown_billing");
	assert.equal(billing("anthropic", "https://api.anthropic.com", { oauth: true }), "verified_metered");
	assert.equal(billing("openai", "https://api.openai.com/v1"), "verified_metered");
	const openai = look("openai", "https://api.openai.com/v1", { oauth: true });
	assert.equal(openai?.billing, "unknown_billing");
	assert.match(openai?.why ?? "", /billed per token/);
	assert.ok(openai && !allowed(openai, strict) && allowed(openai, { ...strict, allow_main_providers: ["openai"] }));
	assert.equal(billing("zai", "https://api.z.ai/v1"), "unknown_billing");
	assert.equal(billing("any", codex, { oauth: true, api: "pi-virtual" }), "unknown_billing");
	assert.equal(billing("openai", "https://api.openai.com/v1", { auth: { configured: false } }), "unknown_billing");
	assert.equal(billing("ollama", "http://localhost:11434/v1"), "local");
	const env = look("google", "https://x.example", { auth: { configured: true, source: "environment", label: "GEMINI_API_KEY" } });
	assert.equal(env?.why, "API key from GEMINI_API_KEY");
});

test("the worker rules hold for the main model, with named exceptions", () => {
	const paid = look("exa", "https://api.example/v1");
	const unknown = look("zai", "https://api.z.ai/v1");
	assert.ok(paid && unknown);
	assert.equal(allowed(paid, strict), false);
	assert.equal(allowed(unknown, strict), false);
	assert.equal(allowed(paid, { ...strict, allow_main_providers: ["exa"] }), true);
	assert.equal(allowed(unknown, { ...strict, subscription_only: false }), true);
	assert.equal(allowed(paid, { ...strict, subscription_only: false }), false);
	assert.equal(allowed(paid, { subscription_only: false, metered_allowed: true, allow_main_providers: [] }), true);
});
