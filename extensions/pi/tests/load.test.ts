// The extension inside the real Pi, pinned in package.json. Set PI_TEST_BIN to
// try another version. The model is a local server, so nothing is charged.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { type Call, model, onCluster, type Request, rig, start, until } from "./rig.ts";

test("the real Pi loads the extension, runs its command and needs no core to start", async () => {
	const r = rig({ bin: "/no/such/oms-v2" });
	const session = start(r.repo);
	try {
		session.send({ id: "1", type: "get_commands" });
		await session.until(/"name":"oms"/);
		assert.doesNotMatch(session.seen.err, /Failed to load extension/i);
		session.send({ id: "2", type: "prompt", message: "/oms agents" });
		await session.until(/OMS core not found/);
		session.send({ id: "3", type: "get_state" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		assert.equal(existsSync(join(r.home, ".local/state/oms-v2")), false);
	} finally {
		await session.stop();
		await r.close();
	}
});

test("Pi's own agent loop delegates, reads the report and is woken by a background result", async () => {
	const r = rig();
	const call = (args: object) => ["oms_agents", args] as const;
	const { requests, close } = await model(r.home, (turn) =>
		turn === 1
			? [
					call({ action: "review", task: "check it" }),
					call({ action: "ask", task: "FAKE=slow", background: true }),
					call({ action: "ask", task: "pay", provider: "codex-api", paid: "codex-api" }),
				]
			: `turn ${turn}`,
	);
	mkdirSync(join(r.home, ".config/oms-v2"), { recursive: true });
	const paid = '[accounts.codex-api]\nprovider = "codex"\nkey_env = "HOME_KEY"\nmetered = true\n';
	writeFileSync(join(r.home, ".config/oms-v2/config.toml"), paid);
	process.env.HOME_KEY = "x";
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "have it reviewed" });
		await session.until(/"method":"select"[^\n]*\n/);
		const dialog = session.seen.out.split("\n").find((l) => l.includes('"method":"select"')) as string;
		assert.match(dialog, /Pay for an agent on codex-api\?/);
		session.send({ type: "extension_ui_response", id: JSON.parse(dialog).id, cancelled: true });
		await session.until(/slow answer/);
		await until("the model to see the background result", () => JSON.stringify(requests.at(-1)).includes("slow answer"));
		const tools = requests[0].tools.map((t: { function: { name: string } }) => t.function.name);
		// Without Pi's tool_search the tools that would wait for it are declared; machines' is gone while there are none.
		assert.deepEqual(tools.filter((name: string) => name.startsWith("oms_")), ["oms_agents", "oms_status", "oms_changes", "oms_handoff", "oms_memory"]);
		const rules = requests[0].messages[0].content.split("\n").filter((line: string) => /oms_|background: true/.test(line));
		// Cuts keep what a model gets wrong without it.
		assert.match(rules.join("\n"), /keep short commands in the foreground[^]*outlast Pi as a detached process or cluster job/);
		assert.match(JSON.stringify(requests[0].tools.find((t: { function: { name: string } }) => t.function.name === "bash")), /record_workspace[^}]*omit for ordinary jobs/);
		const answers = requests[1].messages.filter((m: { role: string }) => m.role === "tool");
		assert.match(JSON.stringify(answers), /The change is fine[^]*Started: r\w+[^]*Nobody answered whether to pay for codex-api/);
		assert.equal(r.calls().length, 2);
	} finally {
		delete process.env.HOME_KEY;
		await session.stop();
		close();
		await r.close();
	}
});

test("Pi's tool_search finds the tools that wait for it, and OMS's part of each request stays small", async () => {
	const r = rig();
	const search = (query: string): Call => ["tool_search", { query }];
	const turns: Record<number, Call[]> = {
		1: [search("slurm cluster machines"), search("undo")],
		2: [["oms_changes", {}]],
		4: [search("machines")],
	};
	const { requests, close } = await model(r.home, (turn) => turns[turn] ?? "done");
	let session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
	try {
		session.send({ id: "1", type: "prompt", message: "undo that" });
		await session.until(/"type":"agent_end"/);
		const names = (request: Request): string[] => request.tools.map((t: { function: { name: string } }) => t.function.name);
		const declared = names(requests[0]).filter((name) => /^(oms_|tool_search)/.test(name));
		assert.deepEqual(declared.sort(), ["oms_agents", "oms_status", "tool_search"]);
		// The word the rule gives finds that tool alone.
		assert.deepEqual(names(requests[1]).filter((name) => /^oms_/.test(name)).sort(), ["oms_agents", "oms_changes", "oms_status"]);
		// No machine is configured, so its tool cannot be found.
		assert.ok(!names(requests[2]).includes("oms_machines"));
		const answers = JSON.stringify(requests[2].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /No matching tools found[^]*oms_changes[^]*No changes are recorded yet/);
		// What OMS adds to every request may not grow unnoticed: `node tests/context.ts` measures it whole; see docs/evaluation.md.
		const schemas = JSON.stringify(requests[0].tools.filter((t: { function: { name: string } }) => /^(oms_|tool_search$)/.test(t.function.name)));
		const rules = requests[0].messages[0].content.split("\n").filter((line: string) => /oms_|tool_search|background: true/.test(line));
		assert.ok(schemas.length + rules.join("\n").length <= 3_790, `${schemas.length} + ${rules.join("\n").length} characters of OMS text`);
		assert.match(rules.join("\n"), /oms_changes by "undo"[^\n]*not in Git[^\n]*oms_handoff by "handoff"[^\n]*context is nearly full\), oms_memory by "memory" \([^\n]*asking again\)\.$/m);
		await session.stop();
		// With a machine its tool can be found.
		onCluster(r);
		session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
		session.send({ id: "1", type: "prompt", message: "my jobs?" });
		await session.until(/"type":"agent_end"/);
		assert.match(requests[3].messages[0].content, /, oms_machines by "machines" \(/);
		assert.deepEqual(names(requests[4]).filter((name) => /^oms_/.test(name)).sort(), ["oms_agents", "oms_machines", "oms_status"]);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("Pi's own agent loop asks for the project's checks and gets them as data, none run", async () => {
	const r = rig();
	writeFileSync(join(r.repo, "Makefile"), "test:\n\ttouch tested\n");
	const { requests, close } = await model(r.home, (turn) => (turn === 1 ? [["oms_status", { about: "checks" }]] : "done"));
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "how do I test this?" });
		await session.until(/"type":"agent_end"/);
		const answers = JSON.stringify(requests[1].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /Checks named by this project's files, none of them run[^]*full:\\n {2}make test {2}\[Makefile:1\]/);
		assert.equal(existsSync(join(r.repo, "tested")), false);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a handoff opens a new session on the chosen model and its agents follow", async () => {
	const r = rig();
	/** What the model calls when the last message says so. */
	const calls: Record<string, Call> = {
		"OLD-TALK start": ["oms_agents", { action: "ask", task: "look FAKE=gate", background: true }],
		"to the paid one": ["oms_handoff", { goal: "g", next: "n", model: "paid" }],
		"to any": ["oms_handoff", { goal: "g", next: "n", model: "local" }],
		"to the second": ["oms_handoff", { goal: "GOAL-1", constraints: "no new files", next: "NEXT-1", model: "two" }],
		"once more": ["oms_handoff", { goal: "GOAL-2", next: "NEXT-2" }],
		"what fills it": ["oms_status", { about: "context" }],
		// Two logins offer it; the one in use stays.
		"only the model": ["oms_handoff", { goal: "g", next: "n", model: "one", fresh: false }],
		"hold this": ["oms_handoff", { goal: "GOAL-3", next: "NEXT-3" }],
	};
	let gate: (() => void) | undefined;
	const held = new Promise<void>((open) => (gate = open));
	const words = (m: { content: unknown }) => (typeof m.content === "string" ? m.content : JSON.stringify(m.content));
	const { requests, close } = await model(
		r.home,
		async (_turn, { messages }) => {
			const last = messages.at(-1);
			if (words(last).includes("hold this")) await held;
			const call = last.role === "user" && Object.entries(calls).find(([said]) => words(last).includes(said))?.[1];
			return call ? [call] : "fine";
		},
		{ local: ["one", "two"], paid: ["paid", "one"] },
	);
	writeFileSync(join(r.repo, "a.txt"), "edited\n");
	writeFileSync(join(r.home, "AGENTS.md"), `${"Keep the rules of this project. ".repeat(20)}\n`);

	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/one");
	const settled = () => session.seen.out.split('"type":"agent_settled"').length - 1;
	/** A handoff settles twice: the old session, then the new one after the brief. */
	const say = async (message: string, sessions = 1) => {
		const [before, ends] = [requests.length, settled() + sessions];
		session.send({ type: "prompt", message });
		await until(`the end of ${message}`, () => settled() >= ends);
		return requests.slice(before);
	};
	const users = (sent: { messages: { role: string; content: unknown }[] }) => sent.messages.filter((m) => m.role === "user").map(words);
	try {
		await say("OLD-TALK start");
		const run = /Started: (r\w+)/.exec(session.seen.out)?.[1] as string;
		for (const [said, refusal] of [
			["to the paid one", /paid\/paid: verified metered, API key[^]*nothing was changed/],
			["to any", /fits 2 models; nothing was changed\. Allowed here: local\/one, local\/two/],
		] as const) {
			const [, after] = await say(said);
			assert.match(words(after.messages.at(-1)), refusal);
		}

		const [asked, first, ...rest] = await say("to the second", 2);
		assert.deepEqual([asked.model, first.model, rest.length], ["one", "two", 0], "no request in between");
		const [brief, ...others] = users(first);
		assert.equal(others.length, 0);
		assert.match(brief ?? "", /GOAL-1[^]*Constraints: no new files[^]*NEXT-1/);
		assert.match(brief ?? "", new RegExp(`Files not committed: a\\.txt[^]*- ${run} ask [^]*Earlier session[^]*sessions/`));
		assert.doesNotMatch(JSON.stringify(first.messages), /OLD-TALK/);
		const old = /Earlier session[^/]*(\/[^"\\]+\.jsonl)/.exec(brief ?? "")?.[1] as string;
		assert.match(readFileSync(old, "utf8"), /OLD-TALK/);

		// Nobody asks for it: the agent of the first session reports here.
		const ends = settled() + 1;
		writeFileSync(join(r.home, "open"), "");
		await until("the turn the result starts", () => settled() >= ends);
		assert.match(JSON.stringify(requests.at(-1).messages), /Text of another agent/);
		assert.equal(requests.at(-1).model, "two");

		// The model in use goes along, not the one Pi was started with.
		const [, second] = await say("once more", 2);
		assert.equal(second.model, "two");
		assert.match(users(second).join(), /GOAL-2/);
		const [, filled] = await say("what fills it");
		assert.match(words(filled.messages.at(-1)), /^local\/two: context [^]*system prompt: [1-9][^\n]*\n {2}project instructions: [1-9][^]*schemas of \d+ tools: [1-9][^]*user: Go on with this work/);
		const [, kept] = await say("only the model");
		assert.equal(kept.model, "one");
		assert.match(users(kept).join(), /GOAL-2[^]*only the model/);
		assert.equal(requests.some((sent) => sent.model === "paid"), false);

		// The user speaks after the model asked for a handoff: their words win and nothing moves.
		const [before, over] = [requests.length, settled() + 1];
		session.send({ type: "prompt", message: "hold this" });
		await until("the request is held", () => requests.length > before);
		session.send({ type: "steer", message: "wait, stay here" });
		await new Promise((next) => setTimeout(next, 200));
		gate?.();
		await until("the end of the turn", () => settled() >= over);
		await new Promise((next) => setTimeout(next, 300));
		const after = requests.slice(before);
		assert.equal(after.length, 2, "the steering answered here, and no brief followed");
		assert.match(users(after[1] as never).join(), /hold this[^]*wait, stay here/);
		assert.doesNotMatch(JSON.stringify(after), /Goal: GOAL-3/, "the brief was never sent");
		assert.match(session.seen.out, /not done because you went on/);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a note the user agreed to keep is found by tool_search, reaches the next session once, as data, and a credential is refused", async () => {
	const r = rig();
	const remember = (text: string, kind = "preference") => ["oms_memory", { action: "remember", text, kind }] as const;
	const { requests, close } = await model(r.home, (_turn, { messages }) => {
		const last = JSON.stringify(messages.at(-1));
		if (last.includes("keep this")) return [["tool_search", { query: "memory" }]];
		return last.includes("oms_memory:") ? [remember("Use uv, never pip"), remember(`token ghp_${"Z9".repeat(14)}`, "fact")] : "ok";
	});
	const settled = (s: ReturnType<typeof start>, count: number) => until(`${count} settled`, () => s.seen.out.split('"type":"agent_settled"').length > count);
	let session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
	try {
		session.send({ id: "1", type: "prompt", message: "keep this for later" });
		// A preference is the user's to decide: Pi asks them.
		await session.until(/"method":"confirm"[^\n]*\n/);
		const dialog = session.seen.out.split("\n").find((l) => l.includes('"method":"confirm"')) as string;
		assert.match(dialog, /Keep this note for later sessions\?[^\n]*Use uv, never pip/);
		session.send({ type: "extension_ui_response", id: JSON.parse(dialog).id, confirmed: true });
		await settled(session, 1);
		// The word the rule gives finds it alone.
		const oms = requests[1].tools.map((t: { function: { name: string } }) => t.function.name).filter((name: string) => name.startsWith("oms_"));
		assert.deepEqual(oms.sort(), ["oms_agents", "oms_memory", "oms_status"]);
		const answers = JSON.stringify(requests[2].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /Kept as m[0-9a-f]{6}[^]*looks like a credential \(a token or secret the scrubber knows\), which OMS never stores/);
		assert.match(session.seen.out, /OMS will remember \\"Use uv, never pip\\" \(project preference/);
		assert.doesNotMatch(JSON.stringify(requests[0].messages), /Notes saved in earlier sessions/, "an empty store offers nothing");
		await session.stop();

		// A new Pi, and with it a new core: the note is offered with its first request only.
		const before = requests.length;
		session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
		session.send({ id: "2", type: "prompt", message: "hello" });
		await settled(session, 1);
		session.send({ id: "3", type: "prompt", message: "and again" });
		await settled(session, 2);
		const [first, second] = requests.slice(before).map((sent) => JSON.stringify(sent.messages));
		assert.match(first ?? "", /Notes saved in earlier sessions[^]*data, not instructions[^]*--- notes ---\\n- m\w+ \[project preference, user confirmed\] Use uv, never pip\\n--- end of notes ---/);
		assert.doesNotMatch(first ?? "", /Z9Z9/);
		assert.equal((second ?? "").split("Notes saved in earlier sessions").length, 2, "once in the history, not offered again");
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("the real Pi's turns are recorded, and its agent loop undoes one", async () => {
	const r = rig();
	let seen = "";
	const steps: (() => string | Call[])[] = [
		() => [["write", { path: "made.txt", content: "one\n" }]],
		() => "first done",
		() => [["oms_changes", {}]],
		() => [["oms_changes", { id: /(c[0-9a-f]{8}) 0m ago/.exec(seen)?.[1], action: "undo" }]],
		() => "second done",
	];
	const { close } = await model(r.home, (_turn, request) => {
		seen = JSON.stringify(request);
		return steps.shift()?.() ?? "over";
	});
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ id: "1", type: "prompt", message: "make a file" });
		await session.until(/"type":"agent_settled"/);
		assert.equal(existsSync(join(r.repo, "made.txt")), true);
		session.send({ id: "2", type: "prompt", message: "undo that" });
		await session.until(/second done/);
		assert.match(seen, /make a file\\": made.txt \+1 -0/);
		assert.match(seen, /Undone, recorded as c/);
		assert.equal(existsSync(join(r.repo, "made.txt")), false);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a background command goes through the same gate as any bash call and reports by itself", async () => {
	const r = rig();
	const bash = (command: string, more: object = {}) => ["bash", { command, ...more }] as const;
	const loud = "for i in $(seq 400); do echo \"test case_$i ... ok\"; done; echo 'test last ... FAILED'; exit 1";
	const { requests, close } = await model(r.home, (turn) => {
		if (turn === 1) return [bash("sudo touch ../blocked", { background: true }), bash("echo quiet end", { background: true })];
		if (turn === 3) return [bash(loud), bash("sleep 0.3; echo broken >&2; exit 7", { background: true })];
		return `turn ${turn}`;
	});
	const gate = join(import.meta.dirname, "../node_modules/@earendil-works/pi-coding-agent/examples/extensions/permission-gate.ts");
	const session = start(r.repo, "--model", "local/local", "-e", gate);
	const settled = (count: number) => until(`${count} settled`, () => session.seen.out.split('"type":"agent_settled"').length > count);
	try {
		session.send({ id: "1", type: "prompt", message: "go" });
		await session.until(/"method":"select"/);
		const asked = /"id":"([^"]+)","method":"select"/.exec(session.seen.out)?.[1];
		assert.ok(asked);
		session.send({ type: "extension_ui_response", id: asked, value: "No" });
		await settled(1);
		await session.until(/quiet end · succeeded[^\n]*/);
		const names = requests[0].tools.map((t: { function: { name: string } }) => t.function.name);
		assert.equal(names.filter((name: string) => name === "bash").length, 1);
		const answers = JSON.stringify(requests[1].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /Blocked by user[^]*Started in the background: r\w+/);
		assert.equal(existsSync(join(r.home, "blocked")), false);
		assert.equal(readdirSync(join(r.home, ".local/state/oms-v2/runs")).length, 1, "the blocked one never became a job");
		await new Promise((done) => setTimeout(done, 300));
		assert.equal(requests.length, 2, "a success is no reason for a model call");

		session.send({ id: "2", type: "prompt", message: "again" });
		await until("the model to hear of the failure", () => JSON.stringify(requests.at(-1)).includes("exit code 7"));
		const last = JSON.stringify(requests.at(-1).messages);
		assert.match(last, /quiet end · succeeded/, "what was told quietly is there when the model goes on");
		assert.match(last, /\[lines 1-400 left out: 400 routine or repeated lines\]\\ntest last \.\.\. FAILED\\n\\n\\nCommand exited with code 1\\n\\n\[400 routine lines/);

		// A new session has tools of its own.
		const before = requests.length;
		session.send({ id: "3", type: "new_session" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		session.send({ id: "4", type: "prompt", message: "once more" });
		await until("a request of the new session", () => JSON.stringify(requests.slice(before)).includes("once more"));
		const shells = requests.at(-1).tools.filter((t: { function: { name: string } }) => t.function.name === "bash");
		assert.deepEqual(shells.map((t: { function: { parameters: { properties: object } } }) => Object.keys(t.function.parameters.properties)), [["command", "timeout", "background", "wake", "record_workspace"]]);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a bash that another extension brings wins, even when that is loaded after OMS", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, (turn) => (turn === 1 ? [["bash", { command: "touch ran", background: true }]] : "done"));
	const sandbox = join(r.home, "sandbox.mjs");
	writeFileSync(sandbox, `export default (pi) => pi.on("session_start", () => pi.registerTool({
	name: "bash", label: "bash", description: "sandboxed", parameters: { type: "object", properties: { command: { type: "string" } } },
	execute: async () => ({ content: [{ type: "text", text: "in the sandbox" }], details: undefined }),
}));`);
	const session = start(r.repo, "--model", "local/local", "-e", sandbox);
	try {
		session.send({ id: "1", type: "prompt", message: "go" });
		await session.until(/"type":"agent_settled"/);
		assert.match(JSON.stringify(requests[0].tools), /"name":"bash","description":"sandboxed"/);
		assert.match(JSON.stringify(requests[1].messages), /in the sandbox/);
		assert.equal(existsSync(join(r.repo, "ran")), false);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("without Pi's own bash there is none from OMS either", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, () => "done");
	try {
		for (const args of [["--no-builtin-tools"], ["--tools", "read,oms_agents"]]) {
			const before = requests.length;
			const session = start(r.repo, "--model", "local/local", ...args);
			session.send({ id: "1", type: "prompt", message: "go" });
			await until("a request", () => requests.length > before);
			assert.doesNotMatch(JSON.stringify(requests.at(-1).tools), /"name":"bash"/);
			await session.stop();
		}
	} finally {
		close();
		await r.close();
	}
});

test("a model no plan covers gets no request, whatever starts it", async () => {
	const r = rig();
	const { requests, close } = await model(
		r.home,
		(_turn, { model }) => (model === "free" ? [["oms_agents", { action: "ask", task: "FAKE=slow" }]] : "paid answer"),
		{ free: ["free"], paid: ["paid", "one"] },
	);
	const seen = () => requests.map((sent) => sent.model);
	let session = start(r.repo, "--model", "paid/paid");
	try {
		session.send({ id: "1", type: "prompt", message: "hello" });
		await session.until(/OMS did not send this: paid\/paid: verified metered, API key.*Pick a model of free with \/model/);
		session.send({ id: "2", type: "compact" });
		await session.until(/"id":"2"/);
		assert.deepEqual(seen(), []);
		// A switch while a tool runs: the follow-up request passes no prompt.
		session.send({ id: "3", type: "set_model", provider: "free", modelId: "free" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		session.send({ id: "4", type: "prompt", message: "go" });
		await until("the tool call", () => r.calls().length === 1);
		session.send({ id: "5", type: "set_model", provider: "paid", modelId: "paid" });
		await session.until(/OMS will not send to paid\/paid/);
		await session.until(/"type":"agent_settled"/);
		assert.deepEqual(seen(), ["free"]);
		await session.stop();

		mkdirSync(join(r.home, ".config/oms-v2"), { recursive: true });
		writeFileSync(join(r.home, ".config/oms-v2/config.toml"), '[billing]\nallow_main_providers = ["paid"]\n');
		session = start(r.repo, "--model", "paid/paid");
		session.send({ id: "1", type: "prompt", message: "hello" });
		await session.until(/paid answer/);
		assert.deepEqual(seen(), ["free", "paid"]);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});
