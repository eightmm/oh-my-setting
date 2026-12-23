import assert from "node:assert/strict";
import { test } from "node:test";
import { status } from "../src/status.ts";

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
