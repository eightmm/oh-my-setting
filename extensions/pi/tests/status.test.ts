import assert from "node:assert/strict";
import { test } from "node:test";
import { status } from "../src/status.ts";

test("prices match exact Pi chat IDs, show tiers and never guess a free plan", async () => {
	const providers = [
		{ provider: "claude", models: [{ id: "haiku", alias_version: "9.2" }, { id: "opus" }] },
		{ provider: "codex", models: [{ id: "gpt-9-luna" }] },
		{ provider: "agy", models: [{ id: "gemini-missing" }] },
		{ provider: "pi", models: [{ id: "vllm/local", billing: "local", execution_location: "local" }, { id: "vllm/remote", billing: "local", execution_location: "remote" }] },
	];
	const call = async (method: string, args: unknown) => {
		assert.equal(method, "providers.list");
		assert.deepEqual(args, { refresh: false, local_health: false });
		return { providers };
	};
	const find = (provider: string, id: string) => {
		assert.notEqual(provider, "vllm");
		const zero = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
		return { provider, id, cost: id === "claude-haiku-9-2" ? { ...zero, input: 1, output: 3, tiers: [{ ...zero, inputTokensAbove: 500, input: 2, output: 4 }] } : zero };
	};
	const tools = status({ registerTool() {}, on() {} } as never, { core: { call } } as never);
	const said = await tools.status.execute("c", { about: "prices" }, undefined, undefined, { modelRegistry: { find } } as never);
	const text = (said.content[0] as { text: string }).text;
	assert.match(text, /anthropic\/claude-haiku-9-2 1\/3\/0\/0 >500 2\/4\/0\/0/);
	assert.match(text, /pi\/vllm\/local \(local\) \$0 marginal API spend/);
	assert.match(text, /pi\/vllm\/remote \?/);
	assert.equal(text.split("\n").filter((line) => line.endsWith(" ?")).length, 4);
});

test("a write row that differs only in cost does not repeat why", async () => {
	const why = "same vendor as the main model; 90% of weekly left";
	const row = (provider: string, ...reasons: string[]) => ({ provider, model: "m", effort: "low", outcome: "fallback", reasons });
	const many = Array.from({ length: 18 }, (_, i) => row(`p${i}`, why, "28d: no samples"));
	const routes = {
		read_only: [row("codex", why, "28d: no samples"), row("claude", why, "28d: no samples"), ...many, row("late", why, "28d: no samples")],
		write: [row("codex", why, "28d: n=1"), row("claude", "read-only here", "28d: n=1"), row("late", why, "28d: n=1")],
	};
	const call = async (method: string, params: { mode: "read_only" | "write" }) =>
		method === "route.resolve" ? { candidates: routes[params.mode] } : { providers: [], models: [] };
	const host = { core: { call }, base: () => ({}), fresh() {} } as never;
	const tools = status({ registerTool() {}, on() {} } as never, host);
	const said = await tools.status.execute("c", { about: "models" }, undefined, undefined, { cwd: "/" } as never);
	const text = (said.content[0] as { text: string }).text;
	assert.equal(
		text.slice(text.indexOf("write delegates")),
		[
			"write delegates, where they differ:",
			"  codex m fallback: as for asks, but 28d: n=1",
			"  claude m fallback: read-only here; 28d: n=1",
			// Its ask row is past the cap, so there is nothing to refer to.
			`  late m fallback: ${why}; 28d: n=1`,
		].join("\n"),
	);
});
