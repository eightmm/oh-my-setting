import assert from "node:assert/strict";
import { test } from "node:test";
import { visibleWidth } from "@earendil-works/pi-tui";
import type { Provider } from "../src/protocol.ts";
import { cell, Usage } from "../src/usage.ts";
import { rig, until } from "./rig.ts";

const now = Math.floor(Date.now() / 1000);
const theme = { fg: (_c: string, t: string) => t, bold: (t: string) => t } as ConstructorParameters<typeof Usage>[0];
type Row = [id: string, group: string | null, used: number, resets: number | null];

const provider = (id: string, rows?: Row[], extra: Partial<Provider> = {}, at = now): Provider => ({
	id, provider: id, vendor: id, transport: "cli", program: `/bin/${id}`, version: "1", auth: "ok", auth_method: null, plan: null, account: null, state: "available",
	billing: "subscription", models: [], models_source: "", notes: [], checked_at: now,
	quota: rows
		? {
				windows: rows.map(([w, group, used_percent, resets_at]) => ({ id: w, group, used_percent, resets_at })),
				overage: "disabled", observed_at: at, source: "test",
			}
		: null,
	supports: { streaming: true, resume: true, read_only: true, write: true },
	...extra,
});

test("a cell shows each plan window, or the fullest of each model group", () => {
	const at = (p: Provider) => cell(p, theme, now);
	assert.equal(at(provider("codex", [["weekly", null, 86.9, now + 3 * 86400]])), "codex ████░ 86% weekly 3d");
	assert.equal(
		at(provider("agy", [["g-5h", "g", 0, now + 60], ["g-weekly", "g", 99, now + 7200], ["3p-5h", "3p", 10, null]])),
		"agy █████ 99% g-weekly 2h  █░░░░ 10% 3p-5h",
	);
	assert.equal(at(provider("claude", [["5h", null, 40, now - 1]], {}, now - 7200)), "claude 5h was reset · read 2h ago");
});

test("what is not known is said, not guessed", () => {
	assert.match(cell(provider("claude"), theme), /usage unknown$/);
	assert.match(cell(provider("kiro", undefined, { auth: "required" }), theme), /login required$/);
	assert.match(cell(provider("pi-work", undefined, { provider: "pi" }), theme), /reports no usage$/);
	assert.match(cell(provider("claude-api", undefined, { billing: "metered" }), theme), /paid API$/);
	assert.match(cell(provider("codex-work"), theme, now, true), /^codex-work in use /);
});

test("cells share lines, fit any width and skip what is not installed", () => {
	const panel = new Usage(theme);
	assert.match(panel.render(80)[0] ?? "", /loading/);
	panel.providers = [
		provider("codex", [["weekly", null, 5, null]]), provider("claude"),
		provider("agy", undefined, { program: null }), provider("kiro", [["monthly", null, 100, null]]),
	];
	assert.equal(panel.render(200).length, 1);
	assert.equal(panel.render(30).length, 3);
	assert.doesNotMatch(panel.render(200).join(), /agy/);
	for (const width of [1, 7, 20, 40]) for (const line of panel.render(width)) assert.ok(visibleWidth(line) <= width);
});

test("the panel is up from the start, can be turned off and calls no model", async () => {
	const r = rig();
	try {
		let widget: { render(width: number): string[] } | undefined;
		r.ctx.mode = "tui";
		r.ctx.ui.setWidget = (_key: string, make?: (tui: object, theme: object) => typeof widget) => {
			widget = make?.({ requestRender() {} }, theme);
		};
		await r.emit("session_start");
		await until("limits", () => /codex .*%/.test(widget?.render(200).join() ?? ""));
		await r.command("usage off");
		assert.equal(widget, undefined);
		assert.deepEqual(r.calls(), []);
	} finally {
		await r.close();
	}
});
