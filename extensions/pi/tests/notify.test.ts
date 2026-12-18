import assert from "node:assert/strict";
import { test } from "node:test";
import { Consent } from "../src/consent.ts";
import { focused, type NotifyHost, type NotifySettings, Notifier, osc, passing } from "../src/notify.ts";
import type { Run } from "../src/protocol.ts";
import { until } from "./rig.ts";

const run: Run = {
	id: "r1", action: "delegate", mode: "write", task: "t", cwd: "/w", session: "s",
	provider: "codex", model: "gpt-9-sol", served_model: null, effort: "high", status: "succeeded",
	created_at: 100, started_at: 100, finished_at: 160, activity: null, summary: "Done: the parser\nmore",
	findings: [], evidence: [], tools: 1, changed_files: [], patch: null, root: null, left_out: [], kept: null, error: null, usage: null,
	route: [], attempts: [], provider_session: null, verdict: null, name: null, exit_code: null, log: null, instructions: [],
};

function rig(settings: Partial<NotifySettings> = {}, told = new Set<string>()) {
	const said = { pi: [] as string[], ran: [] as string[][], wrote: [] as string[] };
	const state = { watching: new Set<string>(), focused: false };
	const host: NotifyHost = {
		settings: async () => ({ desktop: false, via: "notify-send", ...settings }),
		pi: (text, level) => said.pi.push(`${level}: ${text}`),
		watching: (id) => state.watching.has(id),
		focused: async () => state.focused,
		write: (text) => said.wrote.push(text),
		run: (program, args) => said.ran.push([program, ...args]),
	};
	return { notifier: new Notifier(host, told), said, state, told };
}
const settled = () => new Promise((resolve) => setTimeout(resolve, 1700));

test("desktop notices are off by default; what Pi does not show is still told in Pi", async () => {
	const { notifier, said } = rig();
	notifier.ended({ ...run, patch: "/p", changed_files: ["a.ts"] });
	notifier.ended({ ...run, id: "r2", status: "failed", error: { kind: "auth_required", message: "Not logged in" } });
	await settled();
	assert.deepEqual(said.pi, [
		"info: codex gpt-9-sol high changed 1 file; its patch waits for your decision in /oms agents.",
		"warning: codex gpt-9-sol high needs a login: Not logged in",
	]);
	assert.deepEqual([said.ran, said.wrote], [[], []]);
});

test("a long run's end is told once, a batch together, and never while the user looks", async () => {
	const told = new Set<string>();
	const { notifier, said, state } = rig({ desktop: true }, told);
	notifier.ended(run);
	notifier.ended(run);
	await until("one notice", () => said.ran.length === 1);
	// Away from Pi it says what ended and how long it took, never what it was asked or said.
	assert.deepEqual(said.ran[0], ["notify-send", "--app-name=OMS", "--", "OMS: delegate by codex gpt-9-sol succeeded", "after 60s (run r1)"]);
	// The next session gets the same end again; it was told already.
	rig({ desktop: true }, told).notifier.ended(run);
	notifier.ended({ ...run, id: "r2", status: "timed_out", error: { kind: "timeout", message: "no answer" } });
	notifier.ended({ ...run, id: "r3", action: "job", name: "cargo test", status: "failed", error: { kind: "command_failed", message: "exit 101" } });
	await until("the batch", () => said.ran.length === 2);
	assert.equal(said.ran[1]?.[3], "OMS: 2 updates");
	assert.equal(said.ran[1]?.[4], "delegate by codex gpt-9-sol timed out; background command failed");
	// Short work, a cancel, a run the Hub shows, and a user looking at Pi tell nothing.
	notifier.ended({ ...run, id: "r4", finished_at: 110 });
	notifier.ended({ ...run, id: "r5", status: "cancelled" });
	state.watching.add("r6");
	notifier.ended({ ...run, id: "r6", patch: "/p" });
	state.focused = true;
	notifier.ended({ ...run, id: "r7" });
	await settled();
	assert.equal(said.ran.length, 2);
	assert.deepEqual(said.pi, []);
	// A session that ends sends what is due at once, while it still can.
	state.focused = false;
	notifier.ended({ ...run, id: "r8" });
	await notifier.flush();
	assert.equal(said.ran.length, 3);
	await settled();
	assert.equal(said.ran.length, 3);
	// Once it is closed nothing waits and nothing more is told.
	notifier.ended({ ...run, id: "r9" });
	notifier.close();
	notifier.ended({ ...run, id: "r10" });
	await settled();
	assert.equal(said.ran.length, 3);
	// A login and a patch keep their whole text for Pi; the desktop gets neither the error nor the files.
	const other = rig({ desktop: true });
	other.notifier.ended({ ...run, id: "r<1>&", status: "failed", error: { kind: "auth_required", message: "token for me@example.invalid expired" } });
	await until("the login", () => other.said.ran.length === 1);
	assert.deepEqual(other.said.pi, ["warning: codex gpt-9-sol high needs a login: token for me@example.invalid expired"]);
	assert.deepEqual(other.said.ran[0]?.slice(3), ["OMS: a login is needed", "codex gpt-9-sol needs a login; see Pi (run r&lt;1&gt;&amp;)."]);
});

test("in the terminal a notice is an escape with nothing of the worker's that a terminal would act on", async () => {
	delete process.env.TMUX;
	const { notifier, said } = rig({ desktop: true, via: "terminal" });
	notifier.ended(run);
	await until("written", () => said.wrote.length === 1);
	assert.equal(said.wrote[0], "\x1b]9;OMS: delegate by codex gpt-9-sol succeeded: after 60s (run r1)\x07");
	const evil = "ok\x1b]52;c;evil\x07; and \x9b more";
	const seq = osc(evil, evil, false, {});
	assert.equal(seq.slice(1, -1).includes("\x1b"), false);
	assert.equal([...seq.slice(4, -1)].filter((c) => c === ";").length, 0);
	// Wrapped for tmux: the escape's own ESC doubled, nothing of the text's, no C1 CSI.
	const wrapped = osc(evil, evil, true, {});
	assert.equal(wrapped.includes("\x9b"), false);
	assert.equal([...wrapped].filter((c) => c === "\x1b").length, 4);
	assert.equal(osc("T", "x", true, {}), "\x1bPtmux;\x1b\x1b]9;T: x\x07\x1b\\");
	assert.equal(osc("T", "x", false, { TERM: "foot" }), "\x1b]777;notify;T;x\x07");
});

test("a notice of a paid question answers nothing: the question still waits for the user", async () => {
	const { notifier, said } = rig({ desktop: true });
	let answer: (picked: string) => void = () => {};
	const ctx = { hasUI: true, ui: { select: () => new Promise<string>((resolve) => (answer = resolve)) } };
	const consent = new Consent(new Map(), {
		session: () => "s",
		minutes: async () => 0,
		withdraw: () => {},
		asking: () => notifier.notify({ key: "paid:1", title: "OMS: a paid run waits for your answer", text: "Answer in Pi; this notice answers nothing." }),
	});
	const paid = { account: "codex-api", provider: "codex", model: "m", cost: "paid per use" };
	let started = 0;
	const going = consent.start(ctx as never, { action: "ask", task: "x", cwd: "/" }, async (request) => {
		if (!request.paid) throw Object.assign(new Error("paid"), { paid });
		return ++started;
	});
	await until("the notice", () => said.ran.length === 1);
	assert.equal(started, 0);
	answer("No");
	await assert.rejects(going, /declined/);
	assert.equal(started, 0);
});

test("tmux lets a notice through only while it is written, and only where it did not already", async () => {
	const calls: string[] = [];
	let value = "off";
	const ask = async (...args: string[]) => {
		calls.push(args.join(" "));
		if (args[0] === "display") return value;
		return "";
	};
	const write = () => calls.push("write");
	await passing("%3", write, ask, 1);
	assert.deepEqual(calls, ["display -p -t %3 #{allow-passthrough}", "set-option -p -t %3 allow-passthrough on", "write", "set-option -pu -t %3 allow-passthrough"]);
	calls.length = 0;
	value = "all";
	await passing("%3", write, ask, 1);
	assert.deepEqual(calls, ["display -p -t %3 #{allow-passthrough}", "write"], "the user's setting stays");
	// No answer from tmux, or no way to let it through: nothing is written, nothing is left on.
	calls.length = 0;
	await passing("%3", write, async () => Promise.reject(new Error("gone")), 1);
	await passing("%3", write, async (...args) => (args[0] === "display" ? "off" : Promise.reject(new Error("no"))), 1);
	assert.deepEqual(calls, []);
});

test("Pi counts as looked at only when tmux says its pane is shown and its client has the focus", async () => {
	const answers = (events: string, shown: string, clients: string) => async (...args: string[]) =>
		args[0] === "show-options" ? events : args[0] === "display" ? `$1 ${shown}` : clients;
	const saved = { ...process.env };
	try {
		Object.assign(process.env, { TMUX: "/sock,1,0", TMUX_PANE: "%1" });
		assert.equal(await focused(answers("on", "11", "attached,focused,UTF-8")), true);
		assert.equal(await focused(answers("off", "11", "focused")), false, "without focus-events tmux does not know");
		assert.equal(await focused(answers("on", "10", "focused")), false, "another window is shown");
		assert.equal(await focused(answers("on", "11", "attached,UTF-8\nattached")), false, "no client has the focus");
		assert.equal(await focused(async () => Promise.reject(new Error("gone"))), false);
		delete process.env.TMUX;
		assert.equal(await focused(answers("on", "11", "focused")), false, "outside tmux nobody knows");
	} finally {
		process.env = saved;
	}
});
