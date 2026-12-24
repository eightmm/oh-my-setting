import assert from "node:assert/strict";
import { test } from "node:test";
import { waits } from "../src/notify.ts";
import type { Run } from "../src/protocol.ts";

const run: Run = {
	id: "r1", action: "delegate", mode: "write", task: "t", cwd: "/w", session: "s",
	provider: "codex", model: "gpt-9-sol", served_model: null, effort: "high", status: "succeeded",
	created_at: 100, started_at: 100, finished_at: 160, activity: null, summary: "Done: the parser\nmore",
	findings: [], evidence: [], tools: 1, changed_files: [], patch: null, root: null, left_out: [], kept: null, error: null, usage: null,
	route: [], attempts: [], provider_session: null, verdict: null, name: null, exit_code: null, log: null, instructions: [],
};

test("a login and a waiting patch are told in Pi once, and nothing else is", () => {
	const told = new Set<string>();
	const said: string[] = [];
	const shown = new Set<string>();
	const tell = (more: Partial<Run>) => waits({ ...run, ...more }, { told, notify: (text, level) => void said.push(`${level}: ${text}`), watching: (id) => shown.has(id) });
	const patch = { patch: "/p", changed_files: ["a.ts"] };
	const login = { status: "failed", error: { kind: "auth_required", message: "Not logged in" } } as const;
	tell(patch);
	tell({ ...login, id: "r2" });
	// The next session hears of the same ends again.
	tell(patch);
	tell({ ...login, id: "r2" });
	const patched = "info: codex gpt-9-sol high changed 1 file; its patch waits for your decision in /oms agents.";
	assert.deepEqual(said, [patched, "warning: codex gpt-9-sol high needs a login: Not logged in"]);
	// Any other end, a cancelled run and a decided patch wait for nobody.
	tell({ id: "r3" });
	tell({ id: "r4", status: "failed", error: { kind: "command_failed", message: "exit 101" } });
	tell({ ...login, id: "r5", status: "cancelled" });
	tell({ ...patch, id: "r6", verdict: "accepted" });
	// The Hub shows this one, also once it is closed.
	shown.add("r7");
	tell({ ...patch, id: "r7" });
	shown.clear();
	tell({ ...patch, id: "r7" });
	assert.equal(said.length, 2);
	for (let n = 0; n < 1000; n++) tell({ ...patch, id: `m${n}` });
	assert.deepEqual([said.length, told.size], [1002, 500]);
});
