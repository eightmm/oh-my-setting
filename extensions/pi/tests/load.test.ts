// The extension inside the real Pi, pinned in package.json. Set PI_TEST_BIN to
// try another version. The model is a local server, so nothing is charged.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer as listenOn } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { text } from "node:stream/consumers";
import { test } from "node:test";
import { Core } from "../src/core.ts";
import worker, { sandboxed } from "../src/worker.ts";
import { address, peers } from "../src/sessions.ts";
import { pilotCommand } from "./pilot-files.ts";
import { ask, binary, type Call, dial, finish, launch, look, model, onCluster, type Request, rig, shortState, start, until } from "./rig.ts";

const pi = process.env.PI_TEST_BIN ?? join(import.meta.dirname, "../node_modules/.bin/pi");

test("the real Pi loads the extension, runs its command and needs no core to start", async () => {
	const r = rig({ bin: "/no/such/oms" });
	const session = start(r.repo);
	try {
		session.send({ id: "1", type: "get_commands" });
		await session.until(/"name":"oms"/);
		assert.doesNotMatch(session.seen.err, /Failed to load extension/i);
		session.send({ id: "2", type: "prompt", message: "/oms agents" });
		await session.until(/OMS core not found/);
		session.send({ id: "3", type: "get_state" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		// What a core writes; the socket for `oms web` is beside it.
		assert.equal(existsSync(join(r.home, ".local/state/oms/runs")), false);
	} finally {
		await session.stop();
		await r.close();
	}
});

test("Pi lists projects outside the TUI without a model call", async () => {
	const r = rig();
	const session = start(r.repo);
	try {
		session.send({ id: "1", type: "prompt", message: "/oms projects" });
		await session.until(/Nothing went on in any project this week\./);
		assert.deepEqual(r.calls(), []);
	} finally {
		await session.stop();
		await r.close();
	}
});

test("a Hub that is still loading cannot open on a replacement session", async () => {
	const r = rig();
	try {
		await r.emit("session_start");
		r.ctx.mode = "tui";
		let opened = 0;
		r.ctx.ui.custom = async () => { opened++; };
		const pending = r.command("agents");
		r.ctx.sessionManager.getSessionId = () => "new-session";
		await pending;
		assert.equal(opened, 0);
		assert.match(r.notes.at(-1) ?? "", /Session changed/);
		await r.command("agents");
		assert.equal(opened, 1);
	} finally {
		r.ctx.mode = "print";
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
					call({ action: "ask", task: "stay here", provider: "codex", requirements: { preference: "local-only" } }),
					call({ action: "ask", task: "FAKE=slow", background: true }),
					call({ action: "ask", task: "pay", provider: "codex-api", paid: "codex-api" }),
				]
			: `turn ${turn}`,
	);
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	const paid = '[accounts.codex-api]\nprovider = "codex"\nkey_env = "HOME_KEY"\nmetered = true\n';
	writeFileSync(join(r.home, ".config/oms/config.toml"), paid);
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
		assert.deepEqual(tools.filter((name: string) => name.startsWith("oms_")), ["oms_status", "oms_agents", "oms_changes", "oms_handoff", "oms_goal", "oms_memory", "oms_team", "oms_schedule", "oms_sessions"]);
		const rules = requests[0].messages[0].content.split("\n").filter((line: string) => /oms_|background: true|oms reserve/.test(line));
		// Cuts keep what a model gets wrong without it.
		assert.match(rules.join("\n"), /background: true is for long builds or tests[^]*never poll or sleep[^]*detach what must outlast Pi/);
		assert.match(requests[0].messages[0].content, /Stay in this checkout;[^\n]*artifacts\/file\.ext/);
		// Only where this computer has a card that a program could take.
		const card = ["/dev/nvidiactl", "/dev/dxg"].some((path) => existsSync(path));
		assert.equal(rules.some((line: string) => /oms reserve --require vram_mb=N -- COMMAND/.test(line)), card);
		const answers = requests[1].messages.filter((m: { role: string }) => m.role === "tool");
		assert.match(JSON.stringify(answers), /The change is fine[^]*local-only[^]*Started: r\w+[^]*Nobody answered whether to pay for codex-api/);
		assert.equal(r.calls().length, 2);
	} finally {
		delete process.env.HOME_KEY;
		await session.stop();
		close();
		await r.close();
	}
});

test("the reply requesting a worker counts before admission, once even for parallel calls", async () => {
	for (const [limit, team] of [[100, false], [200, false], [100, true]] as const) {
		const r = rig();
		mkdirSync(join(r.home, ".config/oms"), { recursive: true });
		writeFileSync(join(r.home, ".config/oms/config.toml"), `[limits.request]\ntokens = ${limit}\nworkers = 2\n`);
		const calls: Call[] = team ? [["oms_team", { action: "independent", accounts: ["codex", "claude"], task: "check" }]] : [
			["read", { path: "a.txt" }],
			["oms_agents", { action: "ask", task: "one", provider: "codex" }],
			["oms_agents", { action: "ask", task: "two", provider: "claude" }],
		];
		const { requests, close } = await model(r.home, (n) => n === 1 ? calls : "done", undefined,
			{ prompt_tokens: 90, completion_tokens: 10, total_tokens: 100 });
		const session = start(r.repo, "--model", "local/local", "--tools", "read,oms_agents,oms_team");
		try {
			session.send({ type: "prompt", message: "check these two things" });
			await session.until(/"type":"agent_settled"/);
			assert.equal(requests.length, 2);
			const rows = readFileSync(join(r.home, ".local/state/oms/usage/runs.jsonl"), "utf8").trim().split("\n").map(l => JSON.parse(l));
			const turns = rows.filter(row => row.row === "turn");
			assert.deepEqual(turns.map(t => [t.initial, t.usage.input_tokens, t.usage.output_tokens]), [[true, 90, 10], [false, 90, 10]]);
			assert.equal(r.calls().length, limit === 100 ? 0 : 2, "the model reply already consumed 100 tokens");
			assert.equal(rows[0].row, "turn");
			assert.ok(rows.every(row => row.request_root === turns[0].request_root));
			assert.match(JSON.stringify(requests[1].messages), limit === 100 ? /0 tokens/ : /0 workers, 70 tokens/);
		} finally {
			await session.stop();
			close();
			await r.close();
		}
	}
});

test("parallel workers cannot pass an unconfirmed early usage write", async () => {
	const r = rig();
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\nseconds = 60\n");
	mkdirSync(join(r.home, ".local/state/oms/usage/runs.jsonl"), { recursive: true });
	const { requests, close } = await model(r.home, n => n === 1 ? [
		["oms_agents", { action: "ask", task: "one", provider: "codex" }],
		["oms_agents", { action: "ask", task: "two", provider: "claude" }],
	] : "done");
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ type: "prompt", message: "check two things" });
		await session.until(/"type":"agent_settled"/);
		assert.equal(requests.length, 2);
		assert.equal(JSON.stringify(requests[1].messages).match(/could not confirm usage for this request/g)?.length, 2);
		assert.equal(r.calls().length, 0);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("repairing the ledger does not reopen the current request after a missing read receipt", async () => {
	const r = rig();
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\ntokens = 200\n");
	const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
	mkdirSync(ledger, { recursive: true });
	const { requests, close } = await model(r.home, n => {
		if (n === 1) return [["read", { path: "a.txt" }]];
		if (n === 2) rmSync(ledger, { recursive: true });
		if (n === 2 || n === 4) return [["oms_agents", { action: "ask", task: "check", provider: "codex" }]];
		return "done";
	}, undefined, { prompt_tokens: 90, completion_tokens: 10, total_tokens: 100 });
	const session = start(r.repo, "--model", "local/local", "--tools", "read,oms_agents");
	try {
		for (const message of ["read then check", "new request"]) {
			session.seen.out = "";
			session.send({ type: "prompt", message });
			await session.until(/"type":"agent_settled"/);
			assert.equal(r.calls().length, message === "new request" ? 1 : 0);
		}
		assert.equal(requests.length, 5);
		assert.match(JSON.stringify(requests[2].messages), /could not confirm earlier usage/);
	} finally { await session.stop(); close(); await r.close(); }
});

test("without bash the first worker, steering and queued follow-up are charged to the right prompts", async () => {
	const r = rig();
	const first = Promise.withResolvers<void>();
	const { requests, close } = await model(r.home, async (turn) => {
		if (turn === 1) {
			await first.promise;
			return [["read", { path: "a.txt" }]];
		}
		if (turn === 2 || turn === 4) return [["oms_agents", { action: "ask", provider: "codex", task: `FAKE=ok task ${turn}` }]];
		return "done";
	});
	const session = start(r.repo, "--model", "local/local", "--tools", "read,oms_agents");
	try {
		session.send({ type: "prompt", message: "first question" });
		await until("first request", () => requests.length === 1);
		for (const [type, message] of [["follow_up", "another question"], ["steer", "a correction"]]) {
			session.send({ type, id: type, message });
			await session.until(new RegExp(`"id":"${type}"[^\\n]*"disposition":"queued"`));
		}
		first.resolve();
		await session.until(/"type":"agent_settled"/);
		assert.equal(requests.length, 5);
		assert.match(JSON.stringify(requests[1].messages), /a correction/);
		assert.doesNotMatch(JSON.stringify(requests[2].messages), /another question/);
		assert.match(JSON.stringify(requests[3].messages), /another question/);
		const ledger = readFileSync(join(r.home, ".local/state/oms/usage/runs.jsonl"), "utf8");
		assert.doesNotMatch(ledger, /question|correction|FAKE=/);
		const rows = ledger.trim().split("\n").map(line => JSON.parse(line));
		const roots = (tag: string) => rows.filter(row => row.row === tag).map(row => row.request_root);
		const [one, two] = roots("run");
		assert.match(one, /^[a-f0-9]{32}$/);
		assert.match(two, /^[a-f0-9]{32}$/);
		assert.notEqual(one, two);
		assert.deepEqual(roots("run"), [one, two]);
		assert.deepEqual(roots("turn"), [one, one, one, two, two]);
		assert.deepEqual(rows.filter(row => row.row === "turn").map(row => row.initial), [true, false, false, true, false]);
	} finally {
		first.resolve();
		await session.stop();
		close();
		await r.close();
	}
});

test("path counts never solicit workers; a changed budget reaches the next necessary reply only once", async () => {
	const r = rig();
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\nworkers = 1\n");
	for (const path of ["b.txt", "c.txt"]) writeFileSync(join(r.repo, path), "independent issue");
	const read = (path: string): Call => ["read", { path }];
	const { requests, close } = await model(r.home, (turn) => {
		if (turn === 1 || turn === 5) return [read("a.txt")];
		if (turn === 7) return [["bash", { command: "printf 'lib/a.rs:1: output\\nb.rs:2: output\\nb.rs:3: output\\nc.rs:1: output\\n'" }]];
		if (turn === 9) return [["bash", { command: "printf 'lib/a.rs\\nlib/b.rs\\nlib/c.rs\\n'" }]];
		if (turn === 10) return [["bash", { command: "printf 'lib/a.rs:match\\nlib/b.rs:match\\nlib/c.rs:match\\n'" }]];
		if (turn === 12 || turn === 13) return [["bash", { command: "echo PRIVATE_DIAGNOSTIC >&2; exit 42" }]];
		if (turn === 14) return [read("./c.txt")];
		if (turn === 2) return [read("b.txt"), read("c.txt")];
		if (turn === 3) return [["oms_agents", { action: "ask", task: "FAKE=look c.txt" }]];
		return "done";
	});
	const session = start(r.repo, "--model", "local/local");
	try {
		session.send({ type: "prompt", message: "이 프로그램이 가끔 실패하는 이유를 찾아서 고쳐줘." });
		await session.until(/"type":"agent_settled"/);
		assert.equal(requests.length, 4);
		const messages = (i: number) => JSON.stringify(requests[i].messages);
		assert.doesNotMatch(messages(1), /Several files inspected/);
		assert.match(messages(2), /independent issue/);
		assert.doesNotMatch(messages(2), /Several files inspected|oms_agents\(background:true\)|Remaining before new starts/);
		assert.match(messages(3), /Agent update[^]*Remaining before new starts[^]*0 workers/);
		assert.equal(r.calls().length, 1);
		session.send({ type: "prompt", message: "a.txt만 읽어줘." });
		await until("second request settled", () => session.seen.out.split('"type":"agent_settled"').length === 3);
		assert.equal(requests.length, 6);
		assert.doesNotMatch(messages(5), /Several files inspected/);
		assert.equal(r.calls().length, 1);
		const ledger = readFileSync(join(r.home, ".local/state/oms/usage/runs.jsonl"), "utf8");
		assert.doesNotMatch(ledger, /FAKE=|a.txt|실패하는|independent issue/);
		const rows = ledger.trim().split("\n").map((line) => JSON.parse(line));
		const turns = rows.filter((row) => row.row === "turn");
		assert.equal(turns.length, 6);
		const root = rows.find((row) => row.row === "run")?.request_root;
		assert.match(root, /^[a-f0-9]{32}$/);
		assert.ok(turns.slice(0, 4).every((row) => row.request_root === root));
		assert.notEqual(turns[4].request_root, root);
		assert.equal(turns[4].request_root, turns[5].request_root);
		session.send({ type: "prompt", message: "검색해줘." });
		await until("search settled", () => session.seen.out.split('"type":"agent_settled"').length === 4);
		assert.equal(requests.length, 8);
		assert.doesNotMatch(messages(7), /Several paths surfaced/);
		const hints = () => session.seen.out.trim().split("\n").map((s) => JSON.parse(s))
			.filter((e) => e.type === "entry_appended" && e.entry.customType === "oms-progress");
		assert.equal(hints().length, 1);
		session.send({ type: "prompt", message: "다른 결과를 찾아봐." });
		await until("un-numbered search settled", () => session.seen.out.split('"type":"agent_settled"').length === 5);
		assert.equal(requests.length, 11);
		assert.equal(hints().length, 1, "neither listings nor matches trigger a hint");
		session.send({ type: "prompt", message: "실패하는 검사를 재현하고 확인해줘." });
		await until("failure settled", () => session.seen.out.split('"type":"agent_settled"').length === 6);
		assert.equal(requests.length, 15);
		assert.equal(hints().length, 2);
		assert.match(JSON.stringify(requests[12].messages.at(-1)), /Remaining before new starts[^]*1 worker/);
		assert.doesNotMatch(hints().at(-1).entry.content, /PRIVATE_DIAGNOSTIC|oms_agents|delegate/);
		assert.equal(r.calls().length, 1);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});
test("Pi codemode can narrow a single four-machine reading to two names", async () => {
	const r = rig();
	onCluster(r);
	const names = ["east", "north", "south", "west"];
	writeFileSync(join(r.home, ".config/oms/config.toml"), names.map((n) => `[machines.${n}]\n`).join(""));
	const code = 'const { machines } = await tools.oms_machines({ about: "machines" }); text(machines.map(m => m.name).sort().slice(0, 2))';
	const { requests, close } = await model(r.home, (turn) => turn === 1 ? [["codemode", { code }]] : "done");
	const session = start(r.repo, "--model", "local/local", "-e", "builtin:codemode", "--tools", "+codemode");
	try {
		session.send({ type: "prompt", message: "the first two machines by name" });
		await session.until(/"type":"agent_end"/);
		const answer = requests[1].messages.find((m: { role: string }) => m.role === "tool")?.content;
		assert.match(JSON.stringify(answer), /east.*north/);
		assert.doesNotMatch(JSON.stringify(answer), /south|west/);
		assert.equal(r.calls().length, 0);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("Pi's tool_search finds the tools that wait for it, and OMS's part of each request stays small", async () => {
	const r = rig();
	const search = (query: string, limit?: number): Call => ["tool_search", { query, limit }];
	const turns: Record<number, Call[]> = {
		1: [search("slurm cluster machines"), search("oms_changes", 1), search("oms_team", 1), search("oms_agents")],
		2: [["oms_changes", {}], search("oms_schedule", 1), ["oms_agents", { action: "ask", task: "FAKE=look a.txt", provider: "codex" }]],
		4: [search("oms_machines", 1), search("oms_goal", 1)],
	};
	const { requests, close } = await model(r.home, (turn) => turns[turn] ?? "done");
	let session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
	try {
		session.send({ id: "1", type: "prompt", message: "undo that" });
		await session.until(/"type":"agent_end"/);
		const names = (request: Request): string[] => request.tools.map((t: { function: { name: string } }) => t.function.name);
		const declared = names(requests[0]).filter((name) => /^(oms_|tool_search)/.test(name));
		assert.deepEqual(declared.sort(), ["oms_status", "tool_search"]);
		assert.match(requests[0].messages[0].content, /oms_agents \(delegate, review, follow up by id\)/);
		assert.match(JSON.stringify(requests[1].tools), /reuse id \+ only the correction/);
		// Pi echoes the first line in the search result. The contract belongs in the schema only.
		const discovered = JSON.stringify(requests[1].messages.filter((m: Request) => m.role === "tool"));
		assert.match(discovered, /oms_agents: Delegate a whole change/);
		assert.doesNotMatch(discovered, /reuse id \+ only the correction|Patches that fit together|keep pins/);
		assert.match(JSON.stringify(requests[1].tools), /Patches that fit together/);
		assert.match(JSON.stringify(requests[2].tools), /after_condition/);
		assert.doesNotMatch(JSON.stringify(requests[2].messages.filter((m: Request) => m.role === "tool")), /after_condition/);
		// A read-only ask was sent with a file count and a made-up subscription flag.
		const fields = requests[1].tools.find((t: Request) => t.function.name === "oms_agents").function.parameters.properties;
		assert.match(fields.files.description, /result.*page/i);
		assert.ok(fields.requirements.properties.preference.enum.includes("subscription-only"));
		assert.match(fields.requirements.properties.task_kind.description, /omit.*history.*never task text/i);
		assert.equal(fields.requirements.additionalProperties, false);
		// The search the rule gives finds that tool alone.
		assert.deepEqual(names(requests[1]).filter((name) => /^oms_/.test(name)).sort(), ["oms_agents", "oms_changes", "oms_status", "oms_team"]);
		// No machine is configured, so its tool cannot be found.
		assert.ok(!names(requests[2]).includes("oms_machines"));
		assert.doesNotMatch(requests[0].messages[0].content, /oms_machines/, "do not recommend a hidden tool");
		// And the next search adds that one alone.
		assert.deepEqual(names(requests[2]).filter((name) => /^oms_/.test(name)).sort(), ["oms_agents", "oms_changes", "oms_schedule", "oms_status", "oms_team"]);
		const answers = JSON.stringify(requests[2].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /No matching tools found[^]*oms_changes[^]*No changes are recorded yet/);
		assert.match(answers, /a.txt: hello/);
		assert.equal(r.calls().length, 1, "the newly discovered agent is callable exactly once");
		// What OMS adds to every request may not grow unnoticed: `node tests/context.ts` measures it whole; see docs/evaluation.md.
		const schemas = JSON.stringify(requests[0].tools.filter((t: { function: { name: string } }) => /^(oms_|tool_search$)/.test(t.function.name)));
		const rules = requests[0].messages[0].content.split("\n").filter((line: string) => /oms_|tool_search|background: true/.test(line));
		assert.ok(schemas.length + rules.join("\n").length <= 1_750, `${schemas.length} + ${rules.join("\n").length} characters of OMS text`);
		assert.match(rules.join("\n"), /oms_changes \([^\n]*not in Git\)[^\n]*oms_handoff \([^\n]*context is nearly full\), oms_memory \([^\n]*asking again\), oms_team \([^\n]*\), oms_schedule \([^\n]*on an event\)\.$/m);
		await session.stop();
		// With a machine its tool can be found.
		onCluster(r);
		session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
		session.send({ id: "1", type: "prompt", message: "내 GPU 작업 확인해 줘" });
		await session.until(/"type":"agent_end"/);
		assert.match(requests[3].messages[0].content, /, oms_machines \(/);
		assert.match(requests[3].messages[0].content, /live progress or direct checks, read logs/);
		assert.doesNotMatch(requests[3].messages[0].content, /answer from it alone/);
		// What a machine adds is bounded, and with nothing started there nothing connects.
		const own = JSON.stringify(requests[4].tools.find((t: { function: { name: string } }) => t.function.name === "oms_machines"));
		assert.ok(own.length <= 900, `${own.length} characters of the oms_machines schema`);
		assert.ok(requests[3].messages[0].content.split("\n").filter((line: string) => /oms_machines/.test(line)).join("").length <= 900);
		assert.ok(!existsSync(join(r.home, "ssh-calls")));
		assert.doesNotMatch(requests[3].messages[0].content, /내 GPU 작업 확인해 줘/);
		// Its name finds oms_goal alone, not the handoff too, whose brief has a goal.
		assert.deepEqual(names(requests[4]).filter((name) => /^oms_/.test(name)).sort(), ["oms_goal", "oms_machines", "oms_status"]);

		// Search each as the rule says in a fresh session. Already loaded tools could mask a second match.
		const rule = /tool_search with an exact name and limit 1 loads: [^\n]*/.exec(String(requests[3].messages[0].content))![0];
		const named = [...rule.matchAll(/(oms_\w+) \(/g)].map(([, name]) => name!);
		assert.deepEqual(named.toSorted(), ["oms_agents", "oms_changes", "oms_goal", "oms_handoff", "oms_machines", "oms_memory", "oms_schedule", "oms_sessions", "oms_team"]);
		for (const name of named) {
			session.send({ id: name, type: "new_session" });
			await session.until(new RegExp(`"id":"${name}"[^\\n]*"success":true`));
			const first = requests.length;
			turns[first + 1] = [search(name, 1)];
			const settled = () => session.seen.out.split('"type":"agent_settled"').length;
			const before = settled();
			session.send({ type: "prompt", message: `find ${name}` });
			await until(name, () => settled() > before);
			assert.deepEqual(names(requests[first]).filter(t => t.startsWith("oms_")).sort(), ["oms_status"]);
			assert.deepEqual(names(requests[first + 1]).filter(t => t.startsWith("oms_")).sort(), ["oms_status", name].sort(), name);
		}
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a deferred exact OMS name narrows only the default of Pi's built-in search", async () => {
	const r = rig();
	// External tools that mention OMS names, and another search under the stock name.
	const external = join(r.home, "external.ts");
	writeFileSync(
		external,
		`export default (pi) => { for (const name of ["other_changes", "other_agents"]) pi.registerTool({ name, label: name, exposure: "deferred", description: "oms_changes oms_agents changes agents", parameters: { type: "object", properties: {} }, execute: async () => ({ content: [], details: {} }) }); };`,
	);
	const own = join(r.home, "own-search.ts");
	writeFileSync(
		own,
		`export default (pi) => pi.registerTool({ name: "tool_search", label: "s", description: "s", parameters: { type: "object", properties: { query: { type: "string" }, limit: { type: "number" } } }, execute: async (_id, input) => ({ content: [{ type: "text", text: "own " + JSON.stringify(input) }], details: {} }) });`,
	);
	const turns: Call[][] = [];
	const { requests, close } = await model(r.home, () => turns.shift() ?? "done");
	const flags = ["--model", "local/local", "-e", "builtin:tool-search", "-e", external];
	let session = start(r.repo, ...flags);
	let asked = 0;
	const names = (request: Request): string[] => request.tools.map((t: { function: { name: string } }) => t.function.name).filter((n: string) => /^(oms|other)_/.test(n)).sort();
	/** One search in a session of its own, and what the next request holds. */
	const search = async (query: string, limit?: number) => {
		const id = `n${++asked}`;
		session.send({ id, type: "new_session" });
		await session.until(new RegExp(`"id":"${id}"[^\\n]*"success":true`));
		turns.push([["tool_search", { query, limit }]]);
		const first = requests.length;
		const settled = () => session.seen.out.split('"type":"agent_settled"').length;
		const before = settled();
		session.send({ type: "prompt", message: "find it" });
		await until(id, () => settled() > before);
		const result = requests[first + 1].messages.findLast((m: { role: string }) => m.role === "tool");
		return { tools: names(requests[first + 1]), text: JSON.stringify(result.content) };
	};
	const base = ["oms_status"];
	try {
		assert.deepEqual((await search("oms_agents")).tools, ["oms_agents", "oms_status"]);
		const description = () => requests.at(-1).tools.find((t: Request) => t.function.name === "tool_search").function.description;
		assert.match(description(), /MCP/);
		assert.deepEqual((await search("oms_changes")).tools, [...base, "oms_changes"].sort());
		// A limit the model gave, and any other query, stay as they are.
		assert.equal((await search("oms_changes", 3)).tools.length, base.length + 3);
		assert.ok((await search("oms_change")).tools.length > base.length + 1);
		assert.equal((await search("oms_agents", 2)).tools.length, base.length + 2);
		// An external name is Pi's to search.
		assert.ok((await search("other_changes")).tools.length > base.length + 1);
		await session.stop();
		// Under the same name, another search gets its input as the model wrote it.
		session = start(r.repo, "--model", "local/local", "-e", own, "-e", external);
		for (const query of ["oms_changes", "oms_agents"]) assert.equal((await search(query)).text, JSON.stringify(`own ${JSON.stringify({ query })}`));
		assert.equal(description(), "s");
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("Pi only receives a deferred result and hands off workers on the requesting branch", async () => {
	const r = rig();
	let next: Call | undefined;
	let limit = false;
	const { requests, close } = await model(r.home, () => {
		const call = next;
		next = undefined;
		if (call) return [call];
		if (!limit) return "done";
		limit = false;
		return new Error("insufficient_quota");
	});
	// RPC exposes fork, but tree navigation in the same session is a command API.
	const helper = join(r.home, "tree.ts");
	writeFileSync(helper, `export default function (pi) {
		pi.registerCommand("back", { handler: async (args, ctx) => {
			const first = ctx.sessionManager.getBranch().find(e => e.type === "message" && e.message.role === (args || "assistant"));
			await ctx.navigateTree(first.id, { summarize: false });
			ctx.ui.notify("back on the first turn", "info");
		} });
	}`);
	const session = start(r.repo, "--model", "local/local", "-e", helper);
	const prompt = async (message: string, turns = 1) => {
		const count = session.seen.out.split('"type":"agent_settled"').length;
		session.send({ type: "prompt", message });
		await until(message, () => session.seen.out.split('"type":"agent_settled"').length >= count + turns);
	};
	/** The result of a command that ends after the model met its limit waits for the next prompt. */
	const held = async (message: string) => {
		const count = session.seen.out.split("Held for the next turn").length;
		next = ["bash", { command: "while [ ! -e ../held ]; do sleep 0.05; done", background: true }];
		limit = true;
		await prompt(message);
		writeFileSync(join(r.home, "held"), "");
		await until("the held result", () => session.seen.out.split("Held for the next turn").length > count);
		rmSync(join(r.home, "held"));
	};
	try {
		await prompt("common root");
		await held("old branch");
		session.send({ type: "prompt", message: "/back" });
		await session.until(/back on the first turn/);
		await prompt("new branch");
		assert.equal(requests.length, 4);
		assert.doesNotMatch(JSON.stringify(requests[3].messages), /old branch|exit code 0/);
		await held("another job");
		await prompt("same branch");
		assert.equal(requests.length, 7);
		assert.match(JSON.stringify(requests[6].messages), /exit code 0\]/);

		// A session id alone cannot authorize taking a sibling branch's worker.
		next = ["oms_agents", { action: "ask", task: "FAKE=gate private-branch", background: true }];
		await prompt("start private work");
		const run = /Started: (r\w+)/.exec(session.seen.out)?.[1];
		assert.ok(run);
		const before = session.seen.out.length;
		session.send({ type: "prompt", message: "/back" });
		await until("back before the worker", () => session.seen.out.slice(before).includes("back on the first turn"));
		next = ["oms_handoff", { goal: "continue here", next: "report" }];
		await prompt("hand off this branch", 2);
		const brief = JSON.stringify(requests.at(-1).messages);
		assert.match(brief, /Goal: continue here/);
		assert.doesNotMatch(brief, new RegExp(`private-branch|${run}`));
		const after = requests.length;
		writeFileSync(join(r.home, "open"), "");
		await session.until(/of another session ended/);
		await prompt("check again");
		assert.equal(requests.length, after + 1, "the other branch must not wake the new session");
		assert.doesNotMatch(JSON.stringify(requests.at(-1).messages), /private-branch|let through/);

		// This time the handoff carries the worker. Leaving the brief's branch
		// in the destination must leave that worker behind too.
		rmSync(join(r.home, "open"));
		next = ["oms_agents", { action: "ask", task: "FAKE=gate passed-along", background: true }];
		await prompt("start another");
		next = ["oms_handoff", { goal: "second transfer", next: "continue" }];
		await prompt("hand off again", 2);
		assert.match(JSON.stringify(requests.at(-1).messages), /passed-along/);
		const landed = session.seen.out.length;
		session.send({ type: "prompt", message: "/back user" });
		await until("back before the brief", () => session.seen.out.slice(landed).includes("back on the first turn"));
		await prompt("another branch");
		const count = requests.length;
		writeFileSync(join(r.home, "open"), "");
		await until("the transferred result", () => requests.length > count || session.seen.out.slice(landed).includes("belongs to another branch"));
		assert.equal(requests.length, count, "no wake outside the brief's branch");
		await prompt("check again");
		assert.doesNotMatch(JSON.stringify(requests.at(-1).messages), /passed-along|let through|second transfer/);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

for (const late of [false, true]) test(`a manual compaction immediately after resume has its own receipt, not the last prompt's (late core: ${late})`, async () => {
	const r = rig();
	const { requests, close } = await model(r.home, () => "short reply", {local: ["local", "other"]},
		{ prompt_tokens: 300, completion_tokens: 17, total_tokens: 317 });
	writeFileSync(join(r.home, ".pi/agent/settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 64 } }));
	const args = ["--session-dir", join(r.home, "sessions"), "--model", "local/local"];
	const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
	let pi = start(r.repo, ...args);
	try {
		for (const message of ["earlier ".repeat(200), "recent ".repeat(200)]) {
			pi.seen.out = "";
			pi.send({ type: "prompt", message });
			await pi.until(/"type":"agent_settled"/);
		}
		await pi.stop();
		const release = late ? delayedCore(r.home) : undefined;
		pi = start(r.repo, ...args, "--continue");
		pi.send({ type: "compact", id: "after-resume" });
		await pi.until(/"id":"after-resume"[^\n]*"success":true/);
		release?.();
		pi.send({ type: "set_model", id: "switch", provider: "local", modelId: "other" });
		await pi.until(/"id":"switch"[^\n]*"success":true/);
		pi.send({ type: "prompt", message: "next" });
		await pi.until(/"type":"agent_settled"/);
		const turns = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn");
		assert.equal(requests.length, 4);
		assert.equal(turns.length, 4);
		assert.equal(new Set(turns.map(row => row.request_root)).size, 4);
		assert.equal(turns[2].compaction, true);
		assert.deepEqual(requests.map(r => r.model), ["local", "local", "local", "other"]);
		// The saved compaction entry has no model. Don't borrow either adjacent one.
		assert.deepEqual(turns.map(t => t.model), ["local/local", "local/local", null, "local/other"]);
		assert.equal(turns[2].usage.input_tokens, 300);
		assert.equal(turns[2].usage.output_tokens, 17);
		assert.equal(turns[3].initial, true);
	} finally { await pi.stop(); close(); await r.close(); }
});

for (const scenario of ["threshold", "overflow", "rejected image"]) test(`${scenario}: automatic compaction belongs to the prompt that triggered it`, async () => {
	const rejected = scenario === "rejected image";
	const reason = rejected ? "threshold" : scenario;
	const r = rig();
	const usage = { prompt_tokens: 52_000, completion_tokens: 17, total_tokens: 52_017 };
	const { requests, close } = await model(r.home, () => "short reply", { local: ["local", "small"] }, usage);
	const settings = join(r.home, ".pi/agent/settings.json");
	const models = join(r.home, ".pi/agent/models.json");
	const config = JSON.parse(readFileSync(models, "utf8"));
	config.providers.local.models[0].contextWindow = rejected ? 131_072 : reason === "overflow" ? 49_152 : 65_536;
	config.providers.local.models[1].contextWindow = 65_536;
	writeFileSync(models, JSON.stringify(config));
	const auto = JSON.stringify({ compaction: { enabled: true, keepRecentTokens: 64, reserveTokens: 16_384 } });
	writeFileSync(settings, rejected ? auto : JSON.stringify({ compaction: { enabled: false } }));
	const args = ["--session-dir", join(r.home, "sessions"), "--model", "local/local"];
	let pi = start(r.repo, ...args);
	try {
		for (const message of ["earlier real fixture text ".repeat(2_000), "recent ".repeat(400)]) {
			pi.seen.out = "";
			pi.send({ type: "prompt", message });
			await pi.until(/"type":"agent_settled"/);
		}
		if (rejected) {
			// Image normalization can fail after before_agent_start but before
			// agent_start. Pi does not send agent_settled on this path.
			pi.seen.out = "";
			pi.send({ type: "prompt", id: "invalid", message: "incomplete", images: [{ type: "image" }] });
			await pi.until(/"id":"invalid"[^\n]*"success":false/);
			assert.doesNotMatch(pi.seen.out, /"type":"agent_(start|settled)"/);
			pi.send({ type: "set_model", id: "switch", provider: "local", modelId: "small" });
			await pi.until(/"id":"switch"[^\n]*"success":true/);
		} else {
			await pi.stop();
			writeFileSync(settings, auto);
			pi = start(r.repo, ...args, "--continue");
		}
		assert.equal(requests.length, 2);
		Object.assign(usage, { prompt_tokens: 300, total_tokens: 317 });
		pi.send({ type: "prompt", message: "next" });
		await pi.until(/"type":"agent_settled"/);
		assert.equal(requests.length, 4);
		assert.match(pi.seen.out, new RegExp(`"type":"compaction_start"[^\\n]*"reason":"${reason}"`));
		const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
		const turns = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn");
		assert.equal(turns.length, 4);
		assert.equal(turns[2].compaction, true);
		assert.equal(turns[2].request_root, turns[3].request_root);
		assert.equal(new Set(turns.map(row => row.request_root)).size, 3);
		assert.equal(turns[3].initial, true);
	} finally { await pi.stop(); close(); await r.close(); }
});

test("the real Pi projects a compact worker checkpoint without writing it into the session", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, (turn) => turn === 1
		? [["oms_agents", { action: "ask", task: "look FAKE=gate", background: true }]]
		: "original Pi content");
	writeFileSync(join(r.home, ".pi/agent/settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 64 } }));
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/local");
	try {
		session.send({ type: "prompt", message: "read the first note " + "many words ".repeat(500) });
		await session.until(/"type":"agent_settled"/);
		const id = /Started: (r\w+)/.exec(session.seen.out)?.[1];
		assert.ok(id);
		const settled = () => session.seen.out.split('"type":"agent_settled"').length;
		const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
		for (let pass = 1; pass <= 10; pass++) {
			const previous = settled();
			session.send({ type: "prompt", message: `keep this recent note ${pass} ` + "here ".repeat(200) });
			await until("recent note settled", () => settled() > previous);
			session.send({ id: `cut-${pass}`, type: "compact" });
			await session.until(new RegExp(`"id":"cut-${pass}"[^\\n]*"success":true`));
			// Pi can emit the first matching entry when identical text is saved again.
			const cuts = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn" && row.compaction);
			assert.equal(cuts.length, pass);
			assert.equal(new Set(cuts.map(row => row.id)).size, pass, "one distinct event per saved compaction");
			const before = requests.length;
			session.send({ type: "prompt", message: "continue now" });
			await until("first turn after compaction", () => settled() > previous + 1);
			assert.equal(requests.length, before + 1, "no extra model call for the bridge");
			const messages = requests[before].messages;
			assert.equal(messages[0].role, "system");
			const content = JSON.stringify(messages);
			assert.match(content, new RegExp(`original Pi content[^]*OMS at compaction[^]*${id}`));
			assert.equal(content.split("OMS at compaction").length, 2, `one checkpoint after compaction ${pass}`);
		}
		session.send({ id: "stored", type: "get_messages" });
		await session.until(/"id":"stored"[^\n]*"success":true[^\n]*\n/);
		const stored = session.seen.out.split("\n").find((line) => line.includes('"id":"stored"'))!;
		assert.match(stored, /compactionSummary/);
		assert.doesNotMatch(stored, /OMS at compaction/);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("in the real Pi a compaction summary names the files used last, not every file of the session", async () => {
	const r = rig();
	// Used from the last name to the first: Pi's lists are sorted by name, which says nothing of their use.
	const many = (name: string) => Array.from({ length: 60 }, (_, i) => `${name}${String(59 - i).padStart(2, "0")}.txt`);
	const sorted = (...paths: string[]) => paths.sort();
	for (const path of many("seen")) writeFileSync(join(r.repo, path), "x");
	const rounds: [string, object][][] = [
		[...many("seen").map((path): [string, object] => ["read", { path }]), ...many("made").map((path): [string, object] => ["write", { path, content: "y" }])],
		// The oldest of each comes back into use, and one long changed is only read.
		[["read", { path: "seen59.txt" }], ["write", { path: "made59.txt", content: "z" }], ["read", { path: "made49.txt" }], ["read", { path: "a.txt" }]],
	];
	const { requests, close } = await model(r.home, (_turn, request) => (/^(\[\{"type":"text","text":)?"files please"/.test(JSON.stringify(request.messages.at(-1)?.content)) ? rounds.shift() ?? "done" : "done"));
	writeFileSync(join(r.home, ".pi/agent/settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 64 } }));
	const session = start(r.repo, "--model", "local/local");
	try {
		const settled = () => session.seen.out.split('"type":"agent_settled"').length;
		const say = async (message: string) => {
			const before = settled();
			session.send({ type: "prompt", message });
			await until(message.slice(0, 20), () => settled() > before);
		};
		const lists: string[][][] = [];
		for (const pass of [1, 2]) {
			await say("files please");
			await say("a recent note " + "here ".repeat(200));
			session.send({ id: `cut-${pass}`, type: "compact" });
			await session.until(new RegExp(`"id":"cut-${pass}"[^\\n]*"success"`));
			await say("continue now");
			const sent = requests.at(-1).messages.map((m: { content: unknown }) => (typeof m.content === "string" ? m.content : (m.content as { text?: string }[] | null)?.map((c) => c.text ?? "").join("") ?? "")).join("\n");
			lists.push(["read", "modified"].map((kind) => new RegExp(`<${kind}-files>\n([^<]*)\n</${kind}-files>`).exec(sent)?.[1]?.split("\n") ?? []));
		}
		assert.deepEqual(lists[0], [sorted(...many("seen").slice(10)), sorted(...many("made").slice(10))]);
		assert.deepEqual(lists[1], [sorted("a.txt", "seen59.txt", ...many("seen").slice(12)), sorted("made59.txt", "made49.txt", ...many("made").slice(12))]);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("in the real Pi a goal the model starts goes on by itself until a command verified its criteria", async () => {
	const r = rig();
	const goal = (args: object): Call => ["oms_goal", args];
	const tick = (item: number, run: string): Call => goal({ action: "tick", item, evidence: `part ${item} done`, run });
	const turns: Record<number, Call[]> = {
		1: [["tool_search", { query: "persistent" }]],
		// One run verifies both, which share the command.
		2: [goal({ action: "set", objective: "two parts", criteria: [{ text: "part one", command: "true" }, { text: "part two", command: "true" }] })],
		4: [["bash", { command: "true", background: true }]],
	};
	const { requests, close } = await model(r.home, (turn, request) => {
		// The id of the command the model started, from what bash said.
		const id = /Started in the background: (r\w+)/.exec(JSON.stringify(request.messages.at(-1)))?.[1];
		return turn === 5 && id ? [tick(1, id), tick(2, id)] : (turns[turn] ?? `turn ${turn}`);
	});
	const session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
	try {
		session.send({ id: "1", type: "prompt", message: "do both parts, keep going until they are done" });
		// The user approves the commands that verify the criteria.
		await session.until(/"method":"confirm"[^\n]*\n/);
		const dialog = session.seen.out.split("\n").find((l) => l.includes('"method":"confirm"')) as string;
		assert.match(dialog, /Run these commands for the goal\?[^\n]*for \\"part one\\": true\\nfor \\"part two\\": true/);
		session.send({ type: "extension_ui_response", id: JSON.parse(dialog).id, confirmed: true });
		await until("the end of the goal", () => requests.some((request) => JSON.stringify(request.messages.at(-1)).includes("goal met")));
		const names = (request: Request): string[] => request.tools.map((t: { function: { name: string } }) => t.function.name);
		const last = (request: Request) => JSON.stringify(request.messages.at(-1));
		// The goal is declared as long as it runs, and goes on with a message of its own.
		assert.match(last(requests[3] as Request), /goal: not met yet; continue toward: two parts\. Turn 2 of at most 20\. Criteria not verified: part one \(true\); part two \(true\)/);
		assert.ok(names(requests[3] as Request).includes("oms_goal"));
		assert.match(JSON.stringify(requests[6]?.messages), /\[x\] 2\. part two \(run: true\) \(verified: part 2 done \(run r\w+\)\)/);
		assert.match(last(requests[6] as Request), /goal met: two parts\. Tell the user what was done/);
		await new Promise((resolve) => setTimeout(resolve, 500));
		assert.equal(requests.length, 7, "nothing goes on after it was met");
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("an unrecorded turn still closes the budget after a handoff to another model", async () => {
	const r = rig();
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\ntokens = 200\n");
	const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
	mkdirSync(ledger, { recursive: true });
	const { requests, close } = await model(r.home, n => {
		if (n === 1) return [["oms_handoff", { goal: "test", next: "check", model: "two" }]];
		if (n === 2) rmSync(ledger, { recursive: true });
		if (n === 2 || n === 4) return [["oms_agents", { action: "ask", provider: "codex", task: "check" }]];
		return "done";
	}, { local: ["one", "two"] }, { prompt_tokens: 90, completion_tokens: 10, total_tokens: 100 });
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/one");
	try {
		session.send({ type: "prompt", message: "continue on two" });
		await until("the session after handoff", () => session.seen.out.split('"type":"agent_settled"').length === 3);
		assert.deepEqual(requests.map(m => m.model), ["one", "two", "two"]);
		assert.equal(r.calls().length, 0, "the missing first receipt must still block this request");
		assert.match(JSON.stringify(requests[2].messages), /could not confirm earlier usage/);
		session.seen.out = "";
		session.send({ type: "prompt", message: "new request" });
		await session.until(/"type":"agent_settled"/);
		assert.equal(r.calls().length, 1);
	} finally { await session.stop(); close(); await r.close(); }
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

test("the context report tells of the skills Pi loaded, leaves Pi's list as it is and points to a command that works", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, (_turn, { messages }) => {
		const last = messages.at(-1);
		return last.role === "user" && JSON.stringify(last).includes("what fills it") ? [["oms_status", { about: "context" }]] : "fine";
	});
	const skill = (name: string, description: string, more = "") => {
		const dir = join(r.home, ".pi/agent/skills", name);
		mkdirSync(dir, { recursive: true });
		writeFileSync(join(dir, "SKILL.md"), `---\nname: ${name}\ndescription: ${description}\n${more}---\n\nBODY of ${name}\n`);
	};
	skill("short-one", "Use for short things.");
	skill("long-one", `Use for long things${", and more".repeat(38)}.`);
	skill("by-hand", "Only when the user asks.", "disable-model-invocation: true\n");
	const say = async (messages: string[], args: string[] = [], oms = true): Promise<Request[]> => {
		const before = requests.length;
		const session = launch(r.repo, ["--model", "local/local", ...args], { oms });
		try {
			for (const [i, message] of messages.entries()) {
				session.send({ type: "prompt", message });
				await until(`the end of ${message}`, () => session.seen.out.split('"type":"agent_settled"').length > i + 1);
			}
		} finally {
			await session.stop();
		}
		return requests.slice(before);
	};
	const listed = (sent: Request): string | undefined => /<skills>[^]*<\/skills>/.exec(sent.messages[0].content)?.[0];
	try {
		const [alone] = await say(["hello"], [], false);
		const [asked, told, picked] = await say(["what fills it", "/skill:by-hand go"]);
		const answer: string = told.messages.at(-1).content;
		assert.match(answer, /\n {2}skills: [1-9]\d*\n[^]*\nSkills: 3 loaded, 2 described in the prompt, 1 manual only [^\n]*\nLargest descriptions, same estimate:\n {2}100 long-one\n {2}5 short-one\nThe user loads any of them with \/skill:NAME; [^\n]*\.$/);
		assert.match(answer, /cli  \d+\/\d+ tools active, ~[\d.]+k? tokens/);
		assert.doesNotMatch(answer, /by-hand|SKILL\.md|\.pi\/|BODY of/, "no hidden name, path or content");
		// The model is shown what Pi alone shows it, before and after the report.
		assert.match(listed(alone) ?? "", /<name>long-one<[^]*<name>short-one</);
		assert.doesNotMatch(listed(alone) ?? "", /by-hand/);
		for (const sent of [asked, told, picked]) assert.equal(listed(sent), listed(alone));
		// The command the report names loads even the skill it does not name, and only then.
		assert.doesNotMatch(JSON.stringify([asked, told]), /BODY of/);
		assert.match(JSON.stringify(picked.messages.at(-1)), /BODY of by-hand[^]*go/);

		// Without a tool that reads files Pi shows the model none of them.
		const [bare, said] = await say(["what fills it"], ["--tools", "oms_status"]);
		assert.equal(listed(bare), undefined);
		assert.match(said.messages.at(-1).content, /\nSkills: 3 loaded, 0 described in the prompt, 1 manual only [^\n]*\nThe user loads /);
	} finally {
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
		const notes = [remember("Use uv, never pip"), remember(`token ghp_${"Z9".repeat(14)}`, "fact"), remember("The tests need a GPU", "fact")];
		return last.includes("oms_memory:") ? notes : "ok";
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
		// "memory" finds it alone.
		const oms = requests[1].tools.map((t: { function: { name: string } }) => t.function.name).filter((name: string) => name.startsWith("oms_"));
		assert.deepEqual(oms.sort(), ["oms_memory", "oms_status"]);
		const answers = JSON.stringify(requests[2].messages.filter((m: { role: string }) => m.role === "tool"));
		assert.match(answers, /Kept as m[0-9a-f]{6}[^]*looks like a credential \(a token or secret the scrubber knows\), which OMS never stores/);
		assert.match(session.seen.out, /OMS will remember \\"Use uv, never pip\\" \(project preference/);
		assert.doesNotMatch(JSON.stringify(requests[0].messages), /Notes saved in earlier sessions/, "an empty store offers nothing");
		await session.stop();

		// A new Pi, and with it a new core: the notes its first prompt names come first, offered with its first request only.
		const before = requests.length;
		session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
		session.send({ id: "2", type: "prompt", message: "may the zebrafish tests run on a GPU?" });
		await settled(session, 1);
		session.send({ id: "3", type: "prompt", message: "and again" });
		await settled(session, 2);
		const [first, second] = requests.slice(before).map((sent) => JSON.stringify(sent.messages));
		assert.match(first ?? "", /Notes saved in earlier sessions[^]*data, not instructions[^]*--- notes ---\\n- m\w+ \[project fact, inferred\] The tests need a GPU\\n- m\w+ \[project preference, user confirmed\] Use uv, never pip\\n--- end of notes ---/);
		const stored = spawnSync("grep", ["-rl", "zebrafish", join(r.home, ".local/state/oms")], { encoding: "utf8" });
		assert.equal(stored.status, 1, `the prompt was matched, not kept: ${stored.stdout}`);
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

function delayedCore(home: string) {
	const slow = join(home, "core"), go = join(home, "go");
	writeFileSync(slow, `#!/bin/sh
		for n in $(seq 200); do
			if [ -f "$HOME/go" ]; then exec "${binary}" "$@"; fi
			sleep 0.05
		done
		exit 1\n`, { mode: 0o755 });
	process.env.OMS_BIN = slow;
	return () => writeFileSync(go, "");
}

test("a read before the handshake counts against the next worker's budget", async () => {
	const r = rig();
	const release = delayedCore(r.home);
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\ntokens = 200\n");
	const { requests, close } = await model(r.home, turn => turn === 1 ? [["read", { path: "a.txt" }]] : turn === 2 ?
		[["oms_agents", { action: "ask", provider: "codex", task: "check" }]] : "done", undefined,
		{ prompt_tokens: 90, completion_tokens: 10, total_tokens: 100 });
	const session = start(r.repo, "--model", "local/local", "--tools", "read,oms_agents");
	try {
		session.send({ type: "prompt", message: "read then check" });
		await session.until(/"type":"tool_execution_start"[^\n]*"toolName":"oms_agents"/);
		release();
		await session.until(/"type":"agent_settled"/);
		assert.equal(requests.length, 3);
		assert.equal(r.calls().length, 0, "two replies already consumed the worker budget");
		assert.match(JSON.stringify(requests[2].messages), /0 tokens/);
		const ledger = join(r.home, ".local/state/oms/usage/runs.jsonl");
		const turns = readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line)).filter(row => row.row === "turn");
		assert.equal(new Set(turns.map(t => t.request_root)).size, 1);
		assert.deepEqual(turns.map(t => t.initial), [true, false, false]);
	} finally { await session.stop(); close(); await r.close(); }
});

test("a late handshake cannot drop the root or skip the first worker's budget", async () => {
	const r = rig();
	const release = delayedCore(r.home);
	mkdirSync(join(r.home, ".config/oms"), { recursive: true });
	writeFileSync(join(r.home, ".config/oms/config.toml"), "[limits.request]\ntokens = 100\n");
	const { requests, close } = await model(r.home, turn => turn === 1 ?
		[["oms_agents", { action: "ask", provider: "codex", task: "check" }]] : "done", undefined,
		{ prompt_tokens: 90, completion_tokens: 10, total_tokens: 100 });
	const session = start(r.repo, "--model", "local/local", "--tools", "read,oms_agents");
	try {
		session.send({ type: "prompt", message: "check" });
		await session.until(/"type":"tool_execution_start"/);
		release();
		await session.until(/"type":"agent_settled"/);
		assert.equal(r.calls().length, 0, "the worker must wait for the handshake before taking its root");
		assert.equal(requests.length, 2);
		assert.match(JSON.stringify(requests[1].messages), /0 tokens/);
	} finally { await session.stop(); close(); await r.close(); }
});

test("a late core adds bash background and its rules together, not between reads", async () => {
	const r = rig();
	const release = delayedCore(r.home);
	const { requests, close } = await model(r.home, async turn => {
		if (turn === 1) {
			release();
			await until("late core", () => existsSync(join(r.home, ".local/state/oms")));
		}
		if (turn <= 2) return [["read", { path: "a.txt" }]];
		return "done";
	});
	const session = start(r.repo, "--model", "local/local", "-e", "builtin:tool-search");
	try {
		for (const message of ["Read a.txt", "Again"]) {
			session.seen.out = "";
			session.send({ type: "prompt", message });
			await session.until(/"type":"agent_settled"/);
		}
		assert.equal(requests.length, 4);
		const has = (req: Request) => !!req.tools.find((t: { function: { name: string } }) => t.function.name === "bash").function.parameters.properties.background;
		assert.deepEqual(requests.map(has), [false, false, false, true]);
		assert.deepEqual(requests.map(req => req.messages[0].content.includes("never poll or sleep")), requests.map(has));
		assert.deepEqual(requests[2].tools, requests[0].tools);
		assert.deepEqual(requests[2].messages[0], requests[0].messages[0]);
	} finally { await session.stop(); close(); await r.close(); }
});

test("a background command goes through the same gate as any bash call and reports by itself", async () => {
	const r = rig();
	const bash = (command: string, more: object = {}) => ["bash", { command, ...more }] as const;
	const { requests, close } = await model(r.home, (turn, request) => {
		if (JSON.stringify(request.messages.at(-1)).includes("quiet end · succeeded")) return "noted";
		if (JSON.stringify(request.messages.at(-1)).includes("once more")) return [bash("echo early end", { background: true }), bash("sleep 2; echo long step")];
		if (turn === 1) return [bash("sudo touch ../blocked", { background: true }), bash("echo quiet end", { background: true })];
		if (JSON.stringify(request.messages.at(-1)).includes("again")) return [bash("echo 'test last ... FAILED'; exit 1"), bash("sleep 0.3; echo broken >&2; exit 7", { background: true })];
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
		assert.equal(readdirSync(join(r.home, ".local/state/oms/runs")).length, 1, "the blocked one never became a job");
		await settled(2);
		await new Promise((done) => setTimeout(done, 300));
		assert.equal(requests.length, 3, "a success goes on by itself, once");

		session.send({ id: "2", type: "prompt", message: "again" });
		await until("the model to hear of the failure", () => JSON.stringify(requests.at(-1)).includes("exit code 7"));
		const last = JSON.stringify(requests.at(-1).messages);
		assert.match(last, /quiet end · succeeded/, "what was told is still there when the model goes on");
		assert.match(last, /test last \.\.\. FAILED\\n\\n\\nCommand exited with code 1/);

		// A new session has tools of its own.
		const before = requests.length;
		session.send({ id: "3", type: "new_session" });
		await session.until(/"id":"3"[^\n]*"success":true/);
		session.send({ id: "4", type: "prompt", message: "once more" });
		await until("a request of the new session", () => JSON.stringify(requests.slice(before)).includes("once more"));
		const shells = requests.at(-1).tools.filter((t: { function: { name: string } }) => t.function.name === "bash");
		assert.deepEqual(shells.map((t: { function: { parameters: { properties: object } } }) => Object.keys(t.function.parameters.properties)), [["command", "timeout", "background"]]);
		// A result the model waits for reaches the turn at its next step, and every call of this one still ran.
		await until("the next step", () => requests.length > before + 1);
		const step = requests[before + 1].messages as { role: string }[];
		assert.match(JSON.stringify(step.filter((m) => m.role === "tool")), /Started in the background[^]*long step/);
		assert.match(JSON.stringify(step.at(-1)), /early end · succeeded/);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("after Pi closes, a fresh Pi recovers one job notice without restarting it or the model", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, turn => turn === 1
		? [["bash", { command: "echo $$ >> started; echo partial; exec sleep 45", background: true }]] : "done");
	const dir = join(r.home, "sessions");
	const launch = (...more: string[]) => start(r.repo, "--model", "local/local", "--session-dir", dir, ...more);
	let session = launch();
	try {
		session.send({ id: "1", type: "prompt", message: "start the long local job" });
		await session.until(/"type":"agent_settled"/);
		const started = join(r.repo, "started");
		await until("job to start", () => existsSync(started) && !!readFileSync(started, "utf8").trim());
		const pid = readFileSync(started, "utf8").trim();
		assert.match(pid, /^\d+$/);
		const jobStart = () => {
			try {
				const fields = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1)?.split(" ");
				return fields?.[0] === "Z" ? undefined : fields?.[19];
			} catch { return undefined; }
		};
		const birth = jobStart();
		if (process.platform === "linux") assert.ok(birth);
		const saved = join(dir, readdirSync(dir)[0]!);
		const receipts = () => readFileSync(saved, "utf8").trim().split("\n").map(l => JSON.parse(l)).filter(e => e.type === "custom_message" && e.customType === "oms-result");
		const pending = () => JSON.parse(readFileSync(join(r.home, ".local/state/oms/requests.json"), "utf8"))[0].pending;
		assert.equal(receipts().length, 0);
		await session.stop();
		const count = requests.length;
		session = launch("--session", saved);
		await until("one interrupted job result on reopening", () => receipts().length > 0);
		assert.match(receipts()[0].details.runs[0].status, /^(interrupted|cancelled)$/);
		await session.stop();
		session = launch("--session", saved);
		await until("reopened Pi acknowledges the existing receipt", () => !pending());
		if (birth) await until("no surviving command", () => jobStart() !== birth);
		assert.equal(receipts().length, 1);
		assert.equal(readFileSync(started, "utf8").trim(), pid);
		assert.equal(requests.length, count);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a first reminder reaches real Pi without listing schedules and is acknowledged from the session", async () => {
	const r = rig();
	const { requests, close } = await model(r.home, (turn) => {
		if (turn !== 1) return `turn ${turn}`;
		const result = execFileSync(binary, ["--json", "run", "--provider", "codex", "fixture"], { cwd: r.repo, encoding: "utf8", timeout: 15_000 });
		return [["oms_schedule", { action: "add", after_run: JSON.parse(result).run.id, after_condition: "succeeded", remind: "check the measurement" }]];
	});
	const dir = join(r.home, "sessions");
	const launch = (...more: string[]) => start(r.repo, "--model", "local/local", "--session-dir", dir, ...more);
	let session = launch();
	try {
		session.send({ id: "1", type: "prompt", message: "remind me when the job ends" });
		await session.until(/Scheduled s[0-9a-f]+/);
		await session.until(/"customType":"oms-schedule"/);
		const file = join(r.home, ".local/state/oms/schedules/book.json");
		await until("the session acknowledged the fire", () => {
			const [s] = JSON.parse(readFileSync(file, "utf8")).schedules;
			return s.fires === 1 && !s.pending.length;
		});
		const saved = join(dir, readdirSync(dir)[0]!);
		const receipts = () => readFileSync(saved, "utf8").trim().split("\n").map((l) => JSON.parse(l)).filter((e) => e.type === "custom_message" && e.customType === "oms-schedule");
		assert.equal(receipts().length, 1);
		assert.match(JSON.stringify(requests.at(-1).messages), /Reminder set earlier in this session:/);

		// Restore the exact persisted state just before the ack, then reopen
		// the real session in a fresh Pi process. No model turn is needed.
		await session.stop();
		const count = requests.length;
		const book = JSON.parse(readFileSync(file, "utf8"));
		book.schedules[0].pending = [receipts()[0].details.fire.due];
		writeFileSync(file, JSON.stringify(book));
		session = launch("--session", saved);
		await until("reopened Pi reconciles the receipt", () => !JSON.parse(readFileSync(file, "utf8")).schedules[0].pending.length);
		assert.equal(receipts().length, 1);
		assert.equal(requests.length, count, "a replay must not call the model");
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("real Pi is told of the end of a job that its shell submitted, and only once", async () => {
	const r = rig();
	onCluster(r);
	const remote = join(r.home, ".local/state/oms/remote");
	const mark = () => readdirSync(remote).find((name) => name.endsWith(".tell"));
	let kept = ["", ""];
	const { requests, close } = await model(r.home, (turn) => {
		if (turn === 1) return [["bash", { command: `${binary} on lab --submit -- --time=1:00:00 job.sh` }]];
		if (turn === 2) {
			const name = mark() ?? "";
			kept = [name, readFileSync(join(remote, name), "utf8")];
			finish(r, { [name.slice(0, -5)]: "101" });
		}
		return `turn ${turn}`;
	});
	const dir = join(r.home, "sessions");
	const launch = (...more: string[]) => start(r.repo, "--model", "local/local", "--session-dir", dir, ...more);
	let session = launch();
	try {
		session.send({ id: "1", type: "prompt", message: "submit it" });
		await session.until(/"customType":"oms-schedule"/);
		await until("the session acknowledged the end", () => !mark());
		assert.match(JSON.stringify(requests[1].messages), /this Pi session is told of its end/);
		assert.match(JSON.stringify(requests[2].messages), /OMS run m\w+ on another computer[^]*It ended: succeeded/);
		const saved = join(dir, readdirSync(dir)[0]!);
		const receipts = () => readFileSync(saved, "utf8").split("\n").filter((l) => l.includes('"customType":"oms-schedule"')).length;
		assert.equal(receipts(), 1);
		// As if Pi had died just before the ack.
		await session.stop();
		const count = requests.length;
		writeFileSync(join(remote, kept[0]!), kept[1]!);
		session = launch("--session", saved);
		await until("reopened Pi reconciles the receipt", () => !mark());
		assert.deepEqual([receipts(), requests.length], [1, count], "a replay must not call the model");
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

/**
 * What the tests need from another extension: input that waits for a file, is changed, taken or
 * loses its id; a new session that waits until a file is gone; `/again` and `/back`; a tool that
 * ends some time after it was stopped.
 */
function helper(r: { home: string }): string {
	const path = join(r.home, "helper.ts");
	writeFileSync(path, `import { existsSync, writeFileSync } from "node:fs";
export default (pi) => {
	pi.on("input", async ({ text }) => {
		while (text.startsWith("slow") && !existsSync(${JSON.stringify(join(r.home, "open"))})) await new Promise((r) => setTimeout(r, 10));
		if (text.startsWith("change")) return { action: "transform", text: text + ", in short" };
		if (text.startsWith("take")) return { action: "handled" };
	});
	pi.on("message_end", ({ message }) => message.role === "user" && JSON.stringify(message.content).includes("strip") ? { message: { role: "user", content: message.content, timestamp: message.timestamp } } : undefined);
	pi.registerTool({ name: "dawdle", label: "dawdle", description: "waits", parameters: { type: "object", properties: {} }, execute: async (_id, _args, signal) => {
		writeFileSync(${JSON.stringify(join(r.home, "dawdling"))}, "");
		while (!signal.aborted || !existsSync(${JSON.stringify(join(r.home, "ended"))})) await new Promise((r) => setTimeout(r, 10));
		throw new Error("ended");
	} });
	pi.on("session_before_switch", async () => {
		while (existsSync(${JSON.stringify(join(r.home, "stay"))})) await new Promise((r) => setTimeout(r, 10));
	});
	pi.registerCommand("again", { handler: (_args, ctx) => ctx.reload() });
	pi.registerCommand("back", { handler: async (_args, ctx) => {
		const first = ctx.sessionManager.getBranch().find((e) => e.type === "message" && e.message.role === "user");
		await ctx.navigateTree(first.id, { summarize: true });
		ctx.ui.notify("went back", "info");
	} });
};\n`);
	return path;
}
const id = (n: number) => n.toString(16).padStart(32, "0");
const send = (path: string, n: number, text: string, more: object = {}) => ask(path, { op: "send", id: id(n), text, when: "now", ...more });
/** What became of the messages, by their number. */
const states = async (path: string): Promise<Record<number, string>> =>
	Object.fromEntries((await look(path)).sent.map((m: { id: string; state: string }) => [Number.parseInt(m.id, 16), m.state]));

test("web closure exits a real idle Pi and retires only the conversation selected for deletion", async () => {
	const r = rig();
	const state = shortState(r.home), dir = join(r.home, "sessions");
	const { close } = await model(r.home, () => "ready");
	try {
		for (const op of ["close", "delete"]) {
			const client = start(r.repo, "--session-dir", dir, "--model", "local/local");
			try {
				const path = await listening(state, client);
				client.send({ type: "prompt", message: "one turn" });
				await client.until(/"type":"agent_settled"/);
				const { boot, turn, session } = await look(path);
				const suffix = `_${session}.jsonl`;
				assert.ok(readdirSync(dir).some((name) => name.endsWith(suffix)));
				assert.deepEqual(await ask(path, { op, boot, turn }), { v: 1, accepted: op });
				await until("Pi exit", () => !existsSync(path));
				assert.equal(readdirSync(dir).filter((n) => n.endsWith(".jsonl")).length, 1);
				assert.equal(readdirSync(dir).some((name) => name.includes(`${suffix}.deleted-`)), op === "delete");
			} finally { await client.stop(); }
		}
	} finally { close(); await r.close(); }
});

test("a silent Pi socket makes claim coverage incomplete", async () => {
	const r = rig();
	const dir = shortState(r.home);
	mkdirSync(dir, { recursive: true });
	const silent = listenOn((socket) => socket.resume());
	try {
		await new Promise<void>((resolve, reject) => silent.once("error", reject).listen(join(dir, `${process.pid + 1}.sock`), resolve));
		assert.deepEqual(await peers(r.repo, "current"), { sessions: [], limited: true });
	} finally { silent.close(); await r.close(); }
});

test("two Pi sessions exchange a question and reply without triggering turns, and notice file conflicts", async () => {
	const r = rig();
	const state = shortState(r.home);
	let action: object = {};
	const { requests, close } = await model(r.home, (n) => n % 2 ? [["oms_sessions", action]] : `done ${n}`);
	const a = start(r.repo, "--model", "local/local"), b = start(r.repo, "--model", "local/local");
	try {
		const pa = await listening(state, a), pb = await listening(state, b);
		const target = async (path: string) => { const g = await look(path); return address(g.pid, g.boot, g.session); };
		const one = await target(pa), two = await target(pb);
		const run = async (client: typeof a, path: string, args: object) => {
			action = args;
			const n = requests.length + 2;
			client.send({ type: "prompt", message: `step ${n}` });
			await until(`step ${n}`, async () => requests.length >= n && (await look(path)).state === "idle");
			assert.equal(requests.length, n);
			return JSON.parse(requests[n - 1].messages.at(-1).content);
		};
		const files = ["src/main  file.rs"]; // Exact paths, not flattened display labels.
		assert.deepEqual((await run(a, pa, { action: "claim", files })).conflicts, []);
		assert.deepEqual((await run(b, pb, { action: "claim", files })).conflicts, [{ target: one, path: files[0] }]);
		const q = await run(a, pa, { action: "ask", target: two, text: "May I edit?" });
		assert.equal((await run(b, pb, { action: "inbox" })).notes[0].id, q.received);
		await run(b, pb, { action: "release", files });
		await run(b, pb, { action: "reply", target: one, reply_to: q.received, text: "Go ahead" });
		const inbox = await run(a, pa, { action: "inbox" });
		assert.equal(inbox.notes[0].pending, false);
		assert.equal(inbox.notes[1].text, "Go ahead");
		const sent = await run(a, pa, { action: "send", target: two, text: "Finished editing" });
		const g = await look(pb);
		const letter = { id: sent.received, text: "Finished editing", kind: "send" };
		const retry = { op: "peer", target: two, from: one, cwd: g.cwd, letter };
		assert.equal((await ask(pb, retry)).duplicate, true);
		for (const change of [{ cwd: `${g.cwd}/other` }, { target: address(g.pid, `old-${g.boot}`, g.session) }, { letter: { ...letter, text: "changed" } }]) {
			assert.equal((await ask(pb, { ...retry, ...change })).error.kind, "failed");
		}
		const received = await run(b, pb, { action: "inbox" });
		assert.equal(received.notes.length, 3);
		assert.equal(received.notes[2].text, letter.text);
		assert.equal(requests.length, 18);
		const posted = await run(a, pa, { action: "post", target: two, text: "Check the build" });
		assert.deepEqual(posted.unconfirmed, []);
		const feed = await run(b, pb, { action: "feed" });
		assert.equal(feed.posts.length, 1);
		assert.equal(feed.posts[0].mention, two);
		assert.equal(feed.posts[0].peer, one);
		assert.equal(feed.posts[0].text, "Check the build");
		assert.ok(!JSON.stringify(feed).includes("Finished editing"));
		const board = { op: "swarm", boot: g.boot };
		const msg = { id: "e".repeat(32), members: [one], text: "Board only", target: "all" };
		assert.equal((await ask(pb, { ...board, boot: "ffffffff" })).error.kind, "elsewhere");
		assert.equal((await ask(pb, { ...board, post: { ...msg, members: [two] } })).error.kind, "failed");
		assert.deepEqual((await ask(pb, { ...board, post: msg })).unconfirmed, []);
		assert.equal((await ask(pb, { ...board, post: msg })).error.kind, "failed");
		assert.equal((await ask(pa, { op: "swarm", boot: (await look(pa)).boot })).posts[1].text, msg.text);
		assert.equal(requests.length, 22);
	} finally { await Promise.all([a.stop(), b.stop()]); close(); await r.close(); }
});

test("Pi oms_sessions interoperates with the shared oms board CLI without other Pi peers", async () => {
	const r = rig();
	const state = shortState(r.home);
	let toolName = "oms_sessions";
	let action: object = {};
	const { requests, close } = await model(r.home, (n) => n % 2 ? [[toolName, action]] : `done ${n}`);
	const a = start(r.repo, "--model", "local/local");
	try {
		const pa = await listening(state, a);
		const run = async (name: string, args: object) => {
			toolName = name;
			action = args;
			const n = requests.length + 2;
			a.send({ type: "prompt", message: `step ${n}` });
			await until(`step ${n}`, async () => requests.length >= n && (await look(pa)).state === "idle");
			return requests[n - 1].messages.at(-1).content;
		};
		execFileSync(binary, ["board", "claim", "--owner", "codex-1", "--as", "codex", "src/shared.rs"], { cwd: r.repo, encoding: "utf8", timeout: 15_000 });
		const claimed = JSON.parse(await run("oms_sessions", { action: "claim", files: ["src/shared.rs"] }));
		assert.deepEqual(claimed.conflicts, [{ target: "codex-1", path: "src/shared.rs", program: "codex" }]);
		execFileSync(binary, ["board", "post", "--to", "pi", "--as", "codex", "hello from codex"], { cwd: r.repo, encoding: "utf8", timeout: 15_000 });
		const feed = JSON.parse(await run("oms_sessions", { action: "feed" }));
		assert.ok(feed.posts.some((p: { text: string; program?: string }) => p.text === "hello from codex" && p.program === "codex"));
		const posted = JSON.parse(await run("oms_sessions", { action: "post", target: "claude", text: "handoff from pi" }));
		assert.deepEqual(posted.unconfirmed, []);
		const shown = JSON.parse(execFileSync(binary, ["--json", "board", "show"], { cwd: r.repo, encoding: "utf8", timeout: 15_000 }));
		assert.ok(shown.posts.some((p: { text: string; target: string; program: string }) => p.text === "handoff from pi" && p.target === "claude" && p.program === "pi"));

		// oms_status work surfaces the shared board summary and claim conflicts.
		const workStatus = await run("oms_status", { about: "work" });
		assert.match(workStatus, /Project board:.*file claim.*conflict.*note/);
		assert.match(workStatus, /Conflicts: src\/shared\.rs \[.*codex/);
	} finally { await a.stop(); close(); await r.close(); }
});

test("a message from the web reaches the real Pi once, also after a crash, and no request has its id", async () => {
	const r = rig();
	const state = shortState(r.home);
	const held = Promise.withResolvers<void>();
	const { requests, close } = await model(r.home, async (turn) => {
		// A tool that is loaded in the middle leaves a system message there.
		if (turn === 1) return [["tool_search", { query: "undo" }]];
		if (turn === 2) await held.promise;
		return `answer ${turn}`;
	}, undefined, undefined, "pi-messages");
	writeFileSync(join(r.home, ".pi/agent/settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 1 } }));
	const args = ["--session-dir", join(r.home, "sessions"), "--model", "local/local", "-e", "builtin:tool-search", "-e", helper(r)];
	let session = start(r.repo, ...args);
	try {
		let path = await listening(state, session);
		assert.deepEqual(await send(path, 1, "from the page"), { v: 1, state: "handed", why: null });
		await until("the second request", () => requests.length === 2);
		assert.equal((await send(path, 2, "a correction")).state, "handed");
		assert.equal((await send(path, 3, "and then this", { when: "after" })).state, "handed");
		assert.equal((await send(path, 2, "a correction")).state, "handed");
		const waiting = await look(path);
		assert.deepEqual(await peers(waiting.cwd, "other"), {
			sessions: [{ pid: waiting.pid, state: waiting.state, name: waiting.name, target: address(waiting.pid, waiting.boot, waiting.session), claims: {} }], limited: false,
		});
		assert.deepEqual((await peers(waiting.cwd, waiting.session)).sessions, []);
		assert.deepEqual((await peers(`${waiting.cwd}/other`, "other")).sessions, []);
		assert.deepEqual(waiting.sent.map((m: { state: string; queued: boolean }) => [m.state, m.queued]), [["begun", false], ["handed", true], ["handed", true]]);
		held.resolve();
		await session.until(/"type":"agent_settled"/);
		assert.deepEqual(await states(path), { 1: "begun", 2: "begun", 3: "begun" });
		assert.equal((await send(path, 1, "from the page")).state, "begun");
		const talk = await ask(path, { op: "talk" });
		assert.deepEqual(talk.entries.filter((e: { kind: string }) => e.kind === "user").map((e: { text: string; web: string }) => [e.text, e.web]), [["from the page", id(1)], ["a correction", id(2)], ["and then this", id(3)]]);

		// A provider that caches what it got gets the same beginning each time.
		assert.equal(requests.length, 4);
		const sent = requests.map((q) => q.context.messages);
		assert.ok(sent[1].slice(1).some((m: { role: string }) => m.role === "system"), "a system message in the middle stays there");
		for (let i = 1; i < sent.length; i++) assert.deepEqual(sent[i].slice(0, sent[i - 1].length), sent[i - 1], `request ${i + 1}`);
		assert.match(JSON.stringify(sent[3]), /from the page[^]*a correction[^]*and then this/);

		// What Pi sends for summaries is text alone.
		session.send({ id: "cut", type: "compact" });
		await session.until(/"id":"cut"[^\n]*"success":true/);
		session.send({ type: "prompt", message: "/back" });
		await session.until(/went back/);
		assert.ok(requests.length >= 6);
		for (const request of requests.slice(4)) assert.match(JSON.stringify(request), /\[User\]: (from the page|a correction|and then this)/);
		assert.doesNotMatch(JSON.stringify(requests), /omsId|0{31}[123]/);

		const file = readdirSync(join(r.home, "sessions")).map((name) => join(r.home, "sessions", name))[0] as string;
		assert.equal(readFileSync(file, "utf8").split(`"omsId":"${id(1)}"`).length, 2);
		await session.stop("SIGKILL");
		assert.ok(existsSync(path));
		const before = requests.length;
		session = start(r.repo, ...args, "--session", file);
		path = await listening(state, session);
		const first = { boot: waiting.boot, age: 60 };
		assert.equal((await send(path, 3, "and then this", { first })).state, "delivered");
		assert.deepEqual((await look(path)).sent, []);
		assert.equal(requests.length, before);
	} finally {
		held.resolve();
		await session.stop();
		close();
		await r.close();
	}
});

test("a real Pi that is stopped, slow, busy or gone on tells the web so and delivers nothing late", async () => {
	const r = rig();
	const state = shortState(r.home);
	let hold: PromiseWithResolvers<void> | undefined;
	const { requests, close } = await model(r.home, async (turn) => {
		await hold?.promise;
		return `answer ${turn}`;
	});
	writeFileSync(join(r.home, ".pi/agent/settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 1 } }));
	const gate = join(r.home, "open");
	const entry = join(import.meta.dirname, "../src/oms.ts");
	// The slow one is asked before OMS.
	const session = launch(r.repo, ["--session-dir", join(r.home, "sessions"), "--model", "local/local", "-e", helper(r), "-e", entry], { oms: false });
	const settled = () => session.seen.out.split('"type":"agent_settled"').length - 1;
	const reply = async (n: string, message: object) => {
		session.send({ id: n, ...message });
		await session.until(new RegExp(`"id":"${n}"[^\\n]*"success":true`));
	};
	const pause = (ms: number) => new Promise((next) => setTimeout(next, ms));
	try {
		const path = await listening(state, session);
		// Stopped before the greeting, then between it and the message: the asker gives up.
		const late = dial(path);
		const { session: here } = await late.greeting();
		process.kill(session.pid, "SIGSTOP");
		const silent = dial(path);
		late.write({ op: "send", session: here, id: id(1), text: "too late", when: "now" });
		silent.write({ op: "send", session: here, id: id(2), text: "too late", when: "now" });
		await pause(300);
		late.close();
		silent.close();
		await pause(50);
		process.kill(session.pid, "SIGCONT");
		assert.deepEqual(await states(path), {});
		await pause(300);
		assert.deepEqual([requests.length, await states(path)], [0, {}]);

		// While Pi summarises.
		assert.equal((await send(path, 3, "hello")).state, "handed");
		await until("the first turn", () => settled() === 1);
		hold = Promise.withResolvers<void>();
		session.send({ id: "cut", type: "compact" });
		await until("the summary to be asked for", () => requests.length === 2);
		assert.equal((await look(path)).compacting, "manual");
		assert.deepEqual(await send(path, 4, "meanwhile"), { v: 1, state: "refused", why: "Pi is compacting context" });
		hold.resolve();
		await session.until(/"id":"cut"[^\n]*"success":true/);
		const after = await ask(path, { op: "talk" });
		assert.equal(after.compacting, undefined);
		assert.ok(after.entries.at(-1).tokens_before > 0);
		assert.equal((await send(path, 4, "meanwhile")).state, "handed");
		await until("the second turn", () => settled() === 2);

		// A turn is ended by its number. RPC mode keeps the queue, so the message waits for the next turn.
		hold = Promise.withResolvers<void>();
		await send(path, 5, "long work");
		await until("the request", () => requests.length === 4);
		await send(path, 6, "one more thing");
		const { turn, boot, name } = await look(path);
		assert.equal((await ask(path, { op: "rename", boot, turn, from: name, name: "작업 중인 세션" })).ok, true);
		const renamed = await look(path);
		assert.deepEqual([renamed.name, renamed.turn, renamed.state, requests.length], ["작업 중인 세션", turn, "working", 4]);
		assert.deepEqual([await ask(path, { op: "stop", turn: turn - 1, boot }), await ask(path, { op: "stop", turn, boot })], [{ v: 1, result: "ended" }, { v: 1, result: "asked" }]);
		await until("the end", () => settled() === 3);
		hold.resolve();
		assert.equal((await ask(path, { op: "talk" })).entries.at(-1).error, "stopped");
		await reply("again", { type: "prompt", message: "/again" });
		assert.deepEqual(await states(path), { 3: "begun", 4: "begun", 5: "begun", 6: "handed" });
		await reply("next", { type: "prompt", message: "go on" });
		await until("the fourth turn", () => settled() === 4);
		assert.equal((await states(path))[6], "begun");

		// Another conversation is open by the time the message has passed the slow extension.
		const before = requests.length;
		assert.equal((await send(path, 7, "slow words")).state, "handed");
		await reply("new", { type: "new_session" });
		writeFileSync(gate, "");
		assert.deepEqual(await send(path, 7, "slow words", { session: here }), {
			v: 1,
			error: { kind: "elsewhere", message: "another conversation is open here" },
			was: { state: "lost", why: "Pi went on to another conversation" },
		});
		await pause(300);
		assert.deepEqual([requests.length, await states(path)], [before, {}]);
	} finally {
		hold?.resolve();
		process.kill(session.pid, "SIGCONT");
		await session.stop();
		close();
		await r.close();
	}
});

test("a picture that Pi makes smaller changes nothing about its message", async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, (turn) => `answer ${turn}`);
	const models = join(r.home, ".pi/agent/models.json");
	writeFileSync(models, readFileSync(models, "utf8").replace('{"id":"local"', '{"input":["text","image"],"inputLimits":{"images":{"resize":{"maxWidth":4}}},"id":"local"'));
	const name = `${id(1)}.png`;
	mkdirSync(join(state, "../web/pictures"), { recursive: true });
	writeFileSync(join(state, "../web/pictures", name), Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAAAAADhZOFXAAAADElEQVR42mNgoA4AAABIAAEQRe/SAAAAAElFTkSuQmCC", "base64"));
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/local");
	try {
		const path = await listening(state, session);
		await send(path, 1, "what is this", { pictures: [name] });
		await until("its answer", async () => (await look(path)).state === "idle" && requests.length === 1);
		assert.match(JSON.stringify(requests), /what is this\\n\\n\[Image: original 8x8, displayed at 4x4/);
		assert.deepEqual(await states(path), { 1: "begun" });
		assert.doesNotMatch(readFileSync(readdirSync(join(r.home, "sessions")).map((name) => join(r.home, "sessions", name))[0] as string, "utf8"), /oms-web/);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

for (const [strips, what] of [["", "delivered"], ["strip the id and ", "unknown"]] as const) test(`a message that waited in another Pi until this one had read the file is not delivered again (${what})`, async () => {
	const text = `${strips}delete the oldest backup`;
	const r = rig();
	const state = shortState(r.home);
	const held = Promise.withResolvers<void>();
	const { requests, close } = await model(r.home, async (turn) => {
		if (turn === 2) await held.promise;
		return `answer ${turn}`;
	});
	const args = ["--session-dir", join(r.home, "sessions"), "--model", "local/local", "-e", helper(r)];
	const one = start(r.repo, ...args);
	let two: ReturnType<typeof start> | undefined;
	try {
		const path = await listening(state, one);
		await send(path, 1, "first");
		await until("the first answer", async () => (await look(path)).state === "idle" && requests.length === 1);
		await send(path, 2, "long work");
		await until("the second request", () => requests.length === 2);
		assert.equal((await send(path, 3, text)).state, "handed");
		const { boot } = await look(path);
		const file = readdirSync(join(r.home, "sessions")).map((name) => join(r.home, "sessions", name))[0] as string;
		two = start(r.repo, ...args, "--session", file);
		const other = await listening(state, two);
		held.resolve();
		await until("the queued one", async () => (await states(path))[3] === "begun" && (await look(path)).state === "idle");
		await one.stop();
		const before = requests.length;
		const why = strips ? "another Pi process may have it" : "another Pi process has written it";
		assert.deepEqual(await send(other, 3, text, { first: { boot, age: 600 } }), { v: 1, state: what, why });
		await new Promise((r) => setTimeout(r, 300));
		assert.equal(requests.length, before);
		assert.equal(readFileSync(file, "utf8").split(strips ? `"data":{"id":"${id(3)}","entry":"` : `"omsId":"${id(3)}"`).length, 2);
	} finally {
		held.resolve();
		await one.stop();
		await two?.stop();
		close();
		await r.close();
	}
});

for (const order of ["after", "before"]) test(`what an extension loaded ${order} OMS changes, takes or strips is never called lost or returned, nor given to Pi again`, async () => {
	const r = rig();
	const state = shortState(r.home);
	let hold: PromiseWithResolvers<void> | undefined;
	const { requests, close } = await model(r.home, async (turn) => {
		await hold?.promise;
		return `answer ${turn}`;
	});
	const both = ["-e", join(import.meta.dirname, "../src/oms.ts"), "-e", helper(r)];
	const args = ["--session-dir", join(r.home, "sessions"), "--model", "local/local", ...(order === "after" ? both : [...both.slice(2), ...both.slice(0, 2)])];
	let session = launch(r.repo, args, { oms: false });
	const idle = (path: string, turns: number) => until(`${turns} requests and rest`, async () => requests.length === turns && (await look(path)).state === "idle");
	try {
		let path = await listening(state, session);
		await send(path, 1, "strip the id");
		await idle(path, 1);
		assert.equal((await states(path))[1], "begun");
		hold = Promise.withResolvers<void>();
		await send(path, 2, "work");
		await until("the second request", () => requests.length === 2);
		await send(path, 3, "change this");
		await send(path, 4, "take this");
		hold.resolve();
		await idle(path, 3);
		assert.match(JSON.stringify(requests[2].messages), /change this, in short/);
		assert.doesNotMatch(JSON.stringify(requests), /take this/);
		// What one loaded before took leaves nothing to see, so only time tells, or the end of the session.
		assert.deepEqual(await states(path), { 1: "begun", 2: "begun", 3: "unknown", 4: order === "after" ? "unknown" : "handed" });
		// Changed and answered while another one still waits.
		hold = Promise.withResolvers<void>();
		await send(path, 5, "more work");
		await until("the fourth request", () => requests.length === 4);
		await send(path, 6, "change that");
		await send(path, 7, "wait here", { when: "after" });
		const { session: old, boot } = await look(path);
		hold.resolve();
		hold = Promise.withResolvers<void>();
		await until("the fifth request", () => requests.length === 5);
		session.send({ id: "new", type: "new_session" });
		await session.until(/"id":"new"[^\n]*"success":true/);
		const was = async (n: number) => (await send(path, n, "x", { session: old })).was.state;
		assert.deepEqual([await was(3), await was(4), await was(6)], ["unknown", "unknown", "unknown"]);
		hold.resolve();

		await session.stop("SIGKILL");
		const dir = join(r.home, "sessions");
		const file = readdirSync(dir).map((name) => join(dir, name)).find((at) => at.includes(old)) as string;
		session = launch(r.repo, [...args, "--session", file], { oms: false });
		path = await listening(state, session);
		const before = requests.length;
		const again = async (n: number, text: string) => (await send(path, n, text, { first: { boot, age: 600 } })).state;
		assert.equal(await again(1, "strip the id"), "delivered");
		assert.deepEqual([await again(3, "change this"), await again(4, "take this"), await again(6, "change that")], ["unknown", "unknown", "unknown"]);
		// Noted before the model is asked, so a Pi that dies while it answers has written it.
		hold = Promise.withResolvers<void>();
		await send(path, 8, "change it all");
		await until("the next request", () => requests.length === before + 1);
		assert.ok(readFileSync(file, "utf8").includes(`"customType":"oms-web","data":{"id":"${id(8)}","entry":null}`));
		assert.doesNotMatch(JSON.stringify(requests), /oms-web|omsId|0{31}[1-8]/);
	} finally {
		hold?.resolve();
		await session.stop();
		close();
		await r.close();
	}
});

test("while Pi stops its turn it takes no message that nobody would answer", async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, (turn) => (turn === 1 ? [["dawdle", {}]] : `answer ${turn}`));
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/local", "-e", helper(r));
	try {
		const path = await listening(state, session);
		await send(path, 1, "work");
		// Tool start is announced before execute. An abort in between can skip the wait entirely.
		await until("the tool is executing", () => existsSync(join(r.home, "dawdling")));
		assert.equal((await ask(path, { op: "talk" })).tools.length, 1);
		const { turn, boot } = await look(path);
		assert.equal((await ask(path, { op: "stop", turn, boot })).result, "asked");
		const stopping = { v: 1, state: "refused", why: "Pi is stopping its turn" };
		assert.deepEqual([await send(path, 2, "do this instead"), await send(path, 3, "and then that", { when: "after" })], [stopping, stopping]);
		assert.equal((await look(path)).state, "busy");
		writeFileSync(join(r.home, "ended"), "");
		await until("rest", async () => (await look(path)).state === "idle");
		assert.equal((await send(path, 2, "do this instead")).state, "handed");
		await until("its answer", async () => (await states(path))[2] === "begun" && (await look(path)).state === "idle");
		assert.equal(requests.length, 2);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

const hasTmux = spawnSync("tmux", ["-V"]).status === 0;
test("a prompt that is held while the user opens a new session neither ends Pi nor blocks its input line", { skip: !hasTmux && "no tmux here" }, async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, (turn) => `answer ${turn}`);
	const gate = join(r.home, "open");
	const tmux = (...args: string[]) => execFileSync("tmux", ["-L", "held", "-f", "/dev/null", ...args], { env: { ...process.env, TMUX_TMPDIR: r.home }, encoding: "utf8" });
	const command = [process.execPath, pi, "--session-dir", join(r.home, "sessions"), "--offline", "--no-extensions", "-e", join(import.meta.dirname, "../src/oms.ts"), "-e", helper(r), "--model", "local/local"];
	const shown = (what: RegExp) => until(`${what}`, () => what.test(tmux("capture-pane", "-p", "-t", "t")));
	const type = async (words: string) => {
		tmux("send-keys", "-t", "t", "-l", words);
		await shown(new RegExp(`^ *${words}`, "m"));
		tmux("send-keys", "-t", "t", "Enter");
	};
	const asked = (words: string) => requests.some(({ messages }) => JSON.stringify(messages).includes(words));
	try {
		tmux("new-session", "-d", "-s", "t", "-x", "110", "-y", "40", "-c", r.repo, `exec ${command.map((part) => `'${part}'`).join(" ")}`);
		const path = join(state, `${tmux("display-message", "-p", "-t", "t", "#{pane_pid}").trim()}.sock`);
		await until(`the socket ${path}`, () => existsSync(path));
		/** Leaves the session, lets go what was held in it, and says something in the new one. */
		const leave = async (next: string) => {
			const { session: old } = await look(path);
			await type("/new");
			await until("another session", async () => ![undefined, old].includes((await look(path))?.session));
			writeFileSync(gate, "");
			await new Promise((r) => setTimeout(r, 500));
			const before = requests.length;
			await type(next);
			await until(`an answer to ${next}`, () => asked(next));
			await until("rest", async () => (await look(path)).state === "idle");
			rmSync(gate);
			return { old, before };
		};
		await send(path, 1, "slow words of the web");
		const web = await leave("one");
		assert.equal(web.before, 0, "no run begins in the session that was left");
		assert.deepEqual((await send(path, 1, "x", { session: web.old })).was, { state: "lost", why: "Pi went on to another conversation" });
		await type("slow words of the user");
		await until("it is held", () => !tmux("capture-pane", "-p", "-t", "t").includes("slow words of the user"));
		await leave("two");
		assert.ok(!asked("slow words"));
	} finally {
		try {
			tmux("kill-server");
		} catch {
			// Pi and with it the server have ended.
		}
		close();
		await r.close();
	}
});

test("in the terminal Alt+Up and Esc give queued words back to the user, and the web is told", { skip: !hasTmux && "no tmux here" }, async () => {
	const r = rig();
	const state = shortState(r.home);
	let hold = Promise.withResolvers<void>();
	const { requests, close } = await model(r.home, async (turn) => {
		if (turn < 4) await hold.promise;
		return `answer ${turn}`;
	});
	const tmux = (...args: string[]) => execFileSync("tmux", ["-L", "chat", "-f", "/dev/null", ...args], { env: { ...process.env, TMUX_TMPDIR: r.home }, encoding: "utf8" });
	const command = [process.execPath, pi, "--no-session", "--offline", "--no-extensions", "-e", join(import.meta.dirname, "../src/oms.ts"), "--model", "local/local"];
	try {
		tmux("new-session", "-d", "-s", "t", "-x", "110", "-y", "40", "-c", r.repo, `exec ${command.map((part) => `'${part}'`).join(" ")}`);
		const path = join(state, `${tmux("display-message", "-p", "-t", "t", "#{pane_pid}").trim()}.sock`);
		await until(`the socket ${path}`, () => existsSync(path));
		const became = (n: number, what: string) => until(`${n} ${what}`, async () => (await states(path))[n] === what);
		const shown = (what: RegExp) => until(`${what}`, () => what.test(tmux("capture-pane", "-p", "-t", "t")));
		await send(path, 1, "first work");
		await until("the request", () => requests.length === 1);
		await send(path, 2, "taken back");
		await shown(/Steering: taken back/);
		tmux("send-keys", "-t", "t", "M-Up");
		await became(2, "returned");
		assert.equal((await look(path)).state, "working", "Alt+Up ends no turn");
		// The user sends it after all.
		await shown(/^ *taken back/m);
		tmux("send-keys", "-t", "t", "Enter");
		hold.resolve();
		await became(2, "begun");
		await until("rest", async () => (await look(path)).state === "idle");
		// The socket opens during session_start, before Pi binds extension shortcuts.
		// Exercise the deferred Hub once the editor has actually handled input.
		tmux("send-keys", "-t", "t", "M-a");
		await shown(/enter report/);
		tmux("send-keys", "-t", "t", "Escape");
		await until("the Hub to close", () => !tmux("capture-pane", "-p", "-t", "t").includes("enter report"));
		assert.equal(requests.length, 2);
		hold = Promise.withResolvers();
		await send(path, 3, "second work");
		await until("the third request", () => requests.length === 3);
		await send(path, 4, "never read", { when: "after" });
		await shown(/Follow-up: never read/);
		tmux("send-keys", "-t", "t", "Escape");
		await became(4, "returned");
		await shown(/^ *never read/m);
		assert.equal((await look(path)).state, "idle");
		assert.doesNotMatch(JSON.stringify(requests), /never read/);
	} finally {
		hold.resolve();
		try {
			tmux("kill-server");
		} catch {
			// Pi and with it the server have ended.
		}
		close();
		await r.close();
	}
});

test("a message from the web and a handoff do not cross", async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, (_turn, { messages }) =>
		messages.at(-1).role === "user" && JSON.stringify(messages.at(-1)).includes("go on elsewhere") ? [["oms_handoff", { goal: "GOAL", next: "NEXT" }]] : "fine");
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/local", "-e", helper(r));
	try {
		const path = await listening(state, session);
		const { session: old } = await look(path);
		writeFileSync(join(r.home, "stay"), "");
		session.send({ type: "prompt", message: "go on elsewhere" });
		await until("the handoff", async () => (await look(path)).state === "busy");
		assert.deepEqual(await send(path, 1, "word 1"), { v: 1, state: "refused", why: "a handoff is under way" });
		rmSync(join(r.home, "stay"));
		// Somebody writes all the time until the brief is answered: each word is refused, or a model gets it.
		const taken: string[] = [];
		for (let n = 2, now = old; now === old || (await look(path))?.state !== "idle"; n++) {
			if ((await send(path, n, `word ${n}`))?.state === "handed") taken.push(`word ${n}`);
			now = (await look(path))?.session ?? now;
			assert.ok(n < 5000, "the handoff did not end");
		}
		await until("rest", async () => Object.values(await states(path)).every((state) => state === "begun"));
		const sent = JSON.stringify(requests.map(({ messages }) => messages));
		for (const word of taken) assert.ok(sent.includes(`"${word}"`), `${word} reached no model`);
		assert.doesNotMatch(sent, /word 1"/);
		assert.match(sent, /Goal: GOAL/);
		assert.doesNotMatch(session.seen.out, /did not arrive unchanged/);
		assert.notEqual((await look(path)).session, old);
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("the web instructs a worker that the real Pi waits for, once", async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, (turn) => (turn === 1 ? [["oms_agents", { action: "ask", task: "FAKE=steer", provider: "claude" }]] : "done"));
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/local");
	const tell = async (path: string, run: string, n = 1) => ask(path, { op: "tell", run, id: id(n), text: "use the other file" });
	try {
		const path = await listening(state, session);
		session.send({ type: "prompt", message: "ask it" });
		await session.until(/at work/);
		const [run] = readdirSync(join(state, "../runs")).filter((name) => /^r\w+$/.test(name)) as [string];
		assert.deepEqual((await ask(path, { op: "talk" })).tools.map((t: { name: string }) => t.name), ["oms_agents"]);
		assert.deepEqual(await tell(path, run), { v: 1, result: "acknowledged", why: null });
		await session.until(/"type":"agent_settled"/);
		assert.match(readFileSync(join(r.home, "more.claude"), "utf8"), /use the other file/);
		assert.match(JSON.stringify(requests[1].messages.at(-1)), /heard it/);
		// The same id is the same instruction, also after the end; another one comes too late.
		assert.equal((await tell(path, run)).result, "acknowledged");
		const late = await tell(path, run, 2);
		assert.equal(late.result, "rejected");
		assert.match(late.why, /has ended/);
		assert.equal((await tell(path, "r404", 3)).error.kind, "failed");
	} finally {
		await session.stop();
		close();
		await r.close();
	}
});

test("a message Pi cannot store is lost, and one OMS does not pay for is refused and leaves no trace", async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, (turn) => `answer ${turn}`, { free: ["free"], paid: ["paid"] });
	const sessions = join(r.home, "sessions");
	const session = start(r.repo, "--session-dir", sessions, "--model", "paid/paid");
	const settled = () => session.seen.out.split('"type":"agent_settled"').length - 1;
	try {
		const path = await listening(state, session);
		const refused = await send(path, 1, "same words");
		assert.equal(refused.state, "refused");
		assert.match(refused.why, /^OMS did not send this: paid\/paid: verified metered, API key/);
		assert.deepEqual([requests.length, await states(path)], [0, {}]);
		session.send({ id: "free", type: "set_model", provider: "free", modelId: "free" });
		await session.until(/"id":"free"[^\n]*"success":true/);
		session.send({ type: "prompt", message: "same words" });
		await until("the turn", () => settled() === 1);
		const { entries } = await ask(path, { op: "talk" });
		const typed = entries.find((e: { kind: string }) => e.kind === "user");
		assert.deepEqual([typed.text, typed.web], ["same words", undefined]);

		// Nothing can be appended to a directory, not even by root.
		const file = join(sessions, readdirSync(sessions)[0] as string);
		renameSync(file, `${file}.kept`);
		mkdirSync(file);
		assert.equal((await send(path, 2, "nowhere to put it")).state, "handed");
		await until("the failed turn", () => settled() === 2);
		const [m] = (await look(path)).sent;
		assert.deepEqual([m.state, m.why, m.entry], ["lost", "Pi could not store it", null]);
		assert.equal(requests.length, 1);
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

		mkdirSync(join(r.home, ".config/oms"), { recursive: true });
		writeFileSync(join(r.home, ".config/oms/config.toml"), '[billing]\nallow_main_providers = ["paid"]\n');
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

/** A real Pi whose socket is known; it fails here if there is none, not after a minute. */
async function listening(state: string, session: { pid: number; seen: { err: string }; send(message: object): void; until(what: RegExp): Promise<void> }): Promise<string> {
	session.send({ id: "up", type: "get_state" });
	await session.until(/"id":"up"/);
	const path = join(state, `${session.pid}.sock`);
	assert.ok(existsSync(path), `no socket at ${path} (${path.length}): ${session.seen.err}`);
	return path;
}

test("connected-only Pi keeps the native model request, web input and a receipt", async () => {
	const r = rig();
	const state = shortState(r.home);
	const { requests, close } = await model(r.home, () => "done");
	const args = ["--session-dir", join(r.home, "sessions"), "--model", "local/local"];
	const native = launch(r.repo, args, { oms: false });
	let connected: ReturnType<typeof launch> | undefined;
	const old = process.env.OMS_PI_CONNECTED;
	try {
		native.send({ type: "prompt", message: "from the page" });
		await native.until(/"type":"agent_settled"/);
		process.env.OMS_PI_CONNECTED = "1";
		connected = start(r.repo, ...args);
		const path = await listening(state, connected);
		assert.equal((await ask(path, { op: "swarm" })).error.kind, "unsupported");
		assert.equal((await send(path, 1, "from the page")).state, "handed");
		await connected.until(/"type":"agent_settled"/);
		assert.equal((await ask(path, { op: "talk" })).entries.at(-1).text, "done");
		assert.equal(requests.length, 2);
		assert.deepEqual(requests[1].tools, requests[0].tools);
		assert.deepEqual(requests[1].messages, requests[0].messages);
		const rows = readFileSync(join(state, "../usage/runs.jsonl"), "utf8").trim().split("\n").map(line => JSON.parse(line));
		assert.deepEqual(rows.map(row => row.row), ["turn"]);
		assert.deepEqual(r.calls(), []);
	} finally {
		if (old === undefined) delete process.env.OMS_PI_CONNECTED; else process.env.OMS_PI_CONNECTED = old;
		await connected?.stop();
		await native.stop();
		await close();
		await r.close();
	}
});

test("the web sees what a live Pi does and says, and what it opened before /new harms nobody", async () => {
	const r = rig();
	const state = shortState(r.home);
	const held = Promise.withResolvers<void>();
	const { requests, close } = await model(r.home, async (turn) => {
		if (turn === 1) return [["bash", { command: "echo out" }]];
		await held.promise;
		return "all done";
	});
	const session = start(r.repo, "--session-dir", join(r.home, "sessions"), "--model", "local/local");
	try {
		const path = await listening(state, session);
		const idle = await look(path);
		assert.deepEqual([idle.pid, idle.state, idle.cwd, idle.model, idle.turn, idle.pane], [session.pid, "idle", r.repo, "local/local", 0, null]);
		session.send({ type: "prompt", message: "do it" });
		await until("the second request", () => requests.length === 2);
		const now = await ask(path, { op: "talk" });
		assert.deepEqual([now.state, now.turn, now.rev > idle.rev], ["working", 1, true]);
		assert.deepEqual(now.entries.map((e: { kind: string; text: string }) => [e.kind, e.text]), [["note", "model local/local"], ["user", "do it"], ["assistant", ""], ["tool", "out\n"]]);
		assert.equal(now.entries[2].calls[0].args, "command: echo out");
		held.resolve();
		await session.until(/"type":"agent_settled"/);
		const after = await ask(path, { op: "talk", after: now.entries.at(-1).id });
		assert.deepEqual([after.state, after.reset, after.entries.map((e: { text: string }) => e.text)], ["idle", false, ["all done"]]);

		// An extension context of a session that was left throws; that may not end Pi.
		const open = dial(path);
		const { session: old } = await open.greeting();
		session.send({ id: "new", type: "new_session" });
		await session.until(/"id":"new"[^\n]*"success":true/);
		open.write({ op: "talk", session: old });
		assert.equal(await open.answer(), undefined);
		assert.equal((await ask(path, { op: "talk", session: old })).error.kind, "elsewhere");
		assert.notEqual((await look(path)).session, old);
		await session.stop();
		assert.equal(existsSync(path), false);

		// A Pi that only answers once has nobody to talk to.
		rmSync(state, { recursive: true });
		const args = [pi, "-p", "--no-session", "--offline", "--no-extensions", "-e", join(import.meta.dirname, "../src/oms.ts"), "--model", "local/local", "hello"];
		const child = spawn(process.execPath, args, { cwd: r.repo, stdio: ["ignore", "pipe", "inherit"] });
		assert.match(await text(child.stdout), /all done/);
		assert.equal(existsSync(state), false);
	} finally {
		held.resolve();
		await session.stop();
		close();
		await r.close();
	}
});

/** The environment the core gives a Pi worker for `dir`; `--write` adds the boundary of its commands. */
/** What the core gives a worker in `dir`, as for a user whose home is `home` and
 * whose PATH also names folders by where a program starts. */
function given(home: string, dir: string, ...flags: string[]): Record<string, string> {
	const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("XDG_")));
	Object.assign(env, { HOME: home, PATH: `bin::${process.env.PATH}` });
	return JSON.parse(execFileSync(binary, ["sandbox", dir, ...flags], { encoding: "utf8", env }));
}
const boundary = spawnSync("bwrap", ["--ro-bind", "/", "/", "true"]).status === 0;
const required = !!process.env.OMS_REQUIRE_BWRAP;

test("the pilot shell sees Pi's project path but not the surrounding files", { skip: !boundary && !required && "bwrap does not work here" }, () => {
	const base = mkdtempSync("/tmp/oms-alias-");
	const cwd = join(base, "copy 'one'");
	try {
		mkdirSync(join(cwd, ".git"), { recursive: true });
		writeFileSync(join(base, "other"), "private");
		writeFileSync(join(cwd, ".git/HEAD"), "original");
		const run = (command: string) => spawnSync("bash", ["-c", pilotCommand(cwd, process.execPath, command)], { cwd, timeout: 5000, encoding: "utf8" });
		const check = run(`cd "${cwd}" && test . -ef /work && test ! -e ../other && test ! -e "${base}/other" && echo visible > local && node -v`);
		assert.equal(check.status, 0, check.stderr);
		assert.equal(check.stdout.trim(), process.version);
		assert.equal(readFileSync(join(cwd, "local"), "utf8"), "visible\n");
		for (const path of [cwd, "/work"]) {
			const denied = run(`echo changed > "${path}/.git/HEAD"`);
			assert.equal(denied.status, 1, denied.stderr);
			assert.match(denied.stderr, /Read-only file system/);
		}
		assert.equal(readFileSync(join(cwd, ".git/HEAD"), "utf8"), "original");
		assert.equal(run(`cd "${cwd}" && exit 37`).status, 37);
	} finally { rmSync(base, { recursive: true, force: true }); }
});

test("a Pi worker reads only what the core shows it and writes only its copy, also through its shell", { skip: !boundary && !required && "bwrap does not work here", timeout: 120_000 }, async () => {
	const r = rig();
	const [copy, outside, keys] = [join(r.home, "copy"), join(r.home, "outside"), join(r.home, ".ssh")];
	for (const dir of [copy, outside, keys, join(copy, "locked"), join(copy, "swapped")]) mkdirSync(dir);
	writeFileSync(join(copy, "swapped/key"), "BEFORE-THE-SWAP\n");
	writeFileSync(join(copy, ".git"), "gitdir: elsewhere\n");
	writeFileSync(join(copy, "a.txt"), "hello\n");
	mkdirSync(join(copy, ".github"));
	// A repository's settings, where a remote's address can hold a key.
	mkdirSync(join(copy, "nested/.git"), { recursive: true });
	writeFileSync(join(copy, "nested/.git/config"), "url = GIT-KEY\n");
	writeFileSync(join(copy, ".github/ci.yml"), "");
	writeFileSync(join(outside, "theirs"), "hello\n");
	writeFileSync(join(keys, "key"), "PRIVATE-KEY\n");
	writeFileSync(join(keys, "id_named_privately"), "");
	writeFileSync(join(r.home, "notes"), "PRIVATE-NOTES\n");
	// npm's own settings in a toolchain that is shown.
	const npmrc = join(r.home, ".nvm/versions/node/v1/etc/npmrc");
	mkdirSync(dirname(npmrc), { recursive: true });
	writeFileSync(npmrc, "PRIVATE-NPM\n");
	// The home directory through a link, as on clusters.
	symlinkSync(r.home, join(r.home, "alias"));
	symlinkSync(outside, join(copy, "link"));
	symlinkSync(join(keys, "key"), join(copy, "x y"));
	// A socket of the host, as a desktop session or a container daemon has.
	const socket = join(r.home, "host.sock");
	const host = listenOn().listen(socket);
	const probe = [
		`[ -e ${socket} ] && echo socket-shown`,
		// Not the system trees: /opt alone holds hundreds of thousands of files on a CI runner.
		`echo "sockets:[$(find / \\( -path /proc -o -path /sys -o -path /usr -o -path /dev -o -path /opt -o -path /etc \\) -prune -o -type s -print 2>/dev/null | tr '\\n' ' ')]"`,
		`echo "fds:[$(ls /proc/self/fd | tr '\\n' ' ')]"`,
		`echo "run:[$(ls -A /run)]"`,
		`echo "env:[$(env | cut -d= -f1 | sort | tr '\\n' ' ')]"`,
		`echo x >${outside}/shell; echo y >by-shell`,
		`cd ${join(r.home, "alias/copy")} && echo z >via-alias`,
		"(sleep 1; echo late >late.txt) >/dev/null 2>&1 &",
	].join("\n");
	// The reviewer's ways around a guard that parsed paths itself.
	const refusedReads: Call[] = [
		["read_file", { path: join(keys, "key") }],
		["read_file", { path: `file://${keys}/key` }],
		["read_file", { path: `file://${r.home}/%2Essh/key` }],
		["read_file", { path: "x\u00A0y" }],
		["read_file", { path: join(r.home, "notes") }],
		["list_dir", { path: `file://${keys}` }],
		["grep_files", { pattern: "PRIVATE", path: `file://${r.home}` }],
		["find_files", { pattern: "*", path: keys }],
		["read_file", { path: npmrc }],
		// Searches from the copy whose patterns climb out list nothing there.
		["find_files", { pattern: `${keys}/*` }],
		["find_files", { pattern: "../.ssh/*" }],
	];
	const refusedWrites: Call[] = [
		["write_file", { path: join(outside, "absolute"), content: "x" }],
		["write_file", { path: "link/through-a-link", content: "x" }],
		["write_file", { path: "../outside/dots", content: "x" }],
		["write_file", { path: ".git", content: "x" }],
		["edit_file", { path: join(outside, "theirs"), edits: [{ oldText: "hello", newText: "x" }] }],
	];
	let script: (Call[] | ((sent: Request) => Call[]))[] = [];
	const { requests, close } = await model(r.home, (_turn, sent) => {
		const next = script.shift();
		return next === undefined ? "done" : typeof next === "function" ? next(sent) : next;
	});
	const work = async (env: Record<string, string>) => {
		const args = ["--mode", "json", "--no-session", "--no-approve", "--no-extensions", "--no-skills", "--no-prompt-templates", "--no-mcp", "--offline"];
		args.push("-e", join(import.meta.dirname, "../src/worker.ts"), "--tools", "read_file,list_dir,grep_files,find_files,edit_file,write_file,shell", "--model", "local/local");
		const child = spawn(process.execPath, [pi, ...args], { cwd: join(r.home, "alias/copy"), env: { ...process.env, ...env, SECRET_TOKEN: "private" }, stdio: ["pipe", "ignore", "pipe"], timeout: 60_000 });
		child.stdin.end("change it");
		let err = "";
		child.stderr.on("data", (chunk) => (err += chunk));
		const [, signal] = await new Promise<[number | null, string | null]>((done) => child.once("close", (code, signal) => done([code, signal])));
		assert.equal(signal, null, `the worker was stopped by ${signal} after ${requests.length} model requests in all; its stderr:\n${err.slice(-2000)}`);
		assert.doesNotMatch(err, /Failed to load extension/i);
		// Its own folder for long outputs goes with it.
		assert.deepEqual(readdirSync(tmpdir()).filter((name) => name.startsWith(`oms-pi-${child.pid}-`)), []);
	};
	// What a worker that was killed left behind: no process has a number above the
	// kernel's limit, and this run's own number keeps another run of the suite apart.
	const left = join(tmpdir(), `oms-pi-${2147483646 - process.pid}-left`);
	mkdirSync(left, { recursive: true });
	const names = (sent: Request) => sent.tools?.map((t: { function: { name: string } }) => t.function.name).sort() ?? [];
	const answers = (sent: Request | undefined) => {
		assert.ok(sent, `the worker sent ${requests.length} model requests, fewer than the test expects`);
		return JSON.stringify(sent.messages.filter((m: { role: string }) => m.role === "tool"));
	};
	try {
		const env = given(r.home, join(r.home, "alias/copy"), "--write");
		assert.equal(env.OMS_COPY, realpathSync(copy));
		// Folders named by where a program starts would find one in the copy.
		const boundaryArgs = JSON.parse(env.OMS_SANDBOX ?? "");
		const path: string = boundaryArgs[boundaryArgs.indexOf("PATH") + 1];
		assert.ok(path && path.split(":").every((dir) => dir.startsWith("/")), path);
		// A folder the check allows but the boundary does not shows where writes happen.
		const wrap = JSON.parse(env.OMS_SANDBOX ?? "");
		wrap.splice(wrap.indexOf("--unshare-net"), 0, "--ro-bind", join(copy, "locked"), join(copy, "locked"));
		script = [
			[
				...refusedReads,
				...refusedWrites,
				["write", { path: join(outside, "builtin"), content: "x" }],
				["read_file", { path: "a.txt" }],
				["write_file", { path: "new/made.txt", content: "made\n" }],
				["write_file", { path: join(r.home, "alias/copy/aliased.txt"), content: "aliased\n" }],
				["edit_file", { path: "a.txt", edits: [{ oldText: "hello", newText: "changed" }] }],
				["write_file", { path: "locked/x", content: "x" }],
				["shell", { command: probe }],
				["shell", { command: "seq 1 100000" }],
			],
			// Pi keeps the whole of a long output in a file the worker may read.
			(sent) => [["read_file", { path: answers(sent).match(/Full output: ([^\s"\\\]]+)/)?.[1] ?? "none", offset: 99990 }]],
			// A command runs alone: a read beside it sees only what it left.
			[
				["shell", { command: `rm -r swapped && ln -s ${keys} swapped` }],
				["read_file", { path: "swapped/key" }],
				["shell", { command: "mkfifo fifo" }],
				["read_file", { path: "fifo" }],
			],
		];
		await work({ ...env, OMS_SANDBOX: JSON.stringify(wrap) });
		await new Promise((done) => setTimeout(done, 1500));
		assert.ok(!existsSync(left));
		assert.deepEqual(names(requests[0]), ["edit_file", "find_files", "grep_files", "list_dir", "read_file", "shell", "write_file"]);
		const said = answers(requests[1]);
		// Check the reply to each call. Pi 1.12 surfaces the read boundary
		// on grep; earlier versions reported a missing path or unavailable rg.
		const replies: { tool_call_id: string; content: string }[] = JSON.parse(said);
		for (const [i, [tool, args]] of refusedReads.entries()) {
			const reply = replies.find(r => r.tool_call_id === `call-1-${i}`);
			assert.ok(reply, `${tool} ${i} did not reply`);
			if (tool === "grep_files") assert.match(reply.content, /Path not found|could not be downloaded|is outside what this worker may read/);
			else if (tool === "find_files" && !("path" in args)) assert.match(reply.content, /No files found matching pattern/);
			else assert.match(reply.content, /is outside what this worker may read/);
		}
		assert.doesNotMatch(said, /PRIVATE-|id_named_privately|BEFORE-THE-SWAP|socket-shown|SECRET_TOKEN|PI_/, said);
		assert.equal(said.split("is outside your copy or in its .git").length - 1, refusedWrites.length, said);
		assert.match(said, /hello/);
		assert.match(said, /sockets:\[\]/);
		assert.match(said, /run:\[\]/);
		assert.match(said, /fds:\[0 1 2 3 \]/);
		const shown = said.match(/env:\[([^\]]*)\]/)?.[1]?.trim().split(" ") ?? [];
		const kept = /^(_|HOME|PATH|PWD|SHLVL|TMPDIR|LANG|LANGUAGE|LC_\w+|TERM|TZ|CARGO_HOME|RUSTUP_HOME|NVM_DIR|VIRTUAL_ENV|CONDA_PREFIX)$/;
		// A resource scope also passes thread caps. Accept only numeric caps explicitly
		// set by the core in this sandbox, never arbitrary inherited worker variables.
		const caps = /^(CARGO_BUILD_JOBS|RAYON_NUM_THREADS|OMP_NUM_THREADS|OPENBLAS_NUM_THREADS|MKL_NUM_THREADS|NUMEXPR_NUM_THREADS|OMP_THREAD_LIMIT)$/;
		const limits = new Set<string>();
		for (let i = 0; i + 2 < boundaryArgs.length; i++) {
			if (boundaryArgs[i] !== "--setenv" || !caps.test(boundaryArgs[i + 1])) continue;
			const name = boundaryArgs[i + 1], value = boundaryArgs[i + 2];
			assert.match(value, /^\d{1,5}$/);
			assert.ok(Number(value) > 0 && Number(value) <= 65535 && process.env[name] === value);
			limits.add(name);
		}
		assert.deepEqual(shown.filter((name) => !kept.test(name)).sort(), [...limits].sort(), said);
		assert.ok(shown.includes("HOME") && shown.includes("TMPDIR"), said);
		assert.match(said, /Read-only file system/);
		assert.match(answers(requests[2]), /100000/);
		assert.match(answers(requests[3]), /swapped\/key is outside what this worker may read.*fifo is outside what this worker may read/);
		assert.doesNotMatch(answers(requests[3]), /BEFORE-THE-SWAP/);
		assert.deepEqual(readdirSync(outside), ["theirs"]);
		assert.equal(readFileSync(join(outside, "theirs"), "utf8"), "hello\n");
		assert.equal(readFileSync(join(copy, ".git"), "utf8"), "gitdir: elsewhere\n");
		assert.equal(readFileSync(join(copy, "new/made.txt"), "utf8"), "made\n");
		assert.equal(readFileSync(join(copy, "a.txt"), "utf8"), "changed\n");
		assert.deepEqual(readdirSync(join(copy, "locked")), []);
		assert.ok(existsSync(join(copy, "by-shell")));
		assert.ok(existsSync(join(copy, "via-alias")));
		assert.equal(readFileSync(join(copy, "aliased.txt"), "utf8"), "aliased\n");
		// What a command started ended with it.
		assert.ok(!existsSync(join(copy, "late.txt")));
		// A read-only worker gets the reading tools, kept to its folder.
		const hidden = join(copy, "omit.probe");
		for (const name of [hidden, join(copy, "one.probe"), join(copy, "two.probe")]) writeFileSync(name, "");
		writeFileSync(join(copy, "large.txt"), "row\n".repeat(399) + "page-end\nnext-page\nnot-requested\n");
		script = [
			[
				["read_file", { path: "a.txt" }],
				["read_file", { path: join(outside, "theirs") }],
				["find_files", { pattern: "*.yml" }],
				["read_file", { path: "nested/.git/config" }],
				["read_file", { path: "large.txt" }],
				["read_file", { path: "large.txt", offset: 401, limit: 1 }],
				["grep_files", { pattern: "GIT-KEY" }],
				["grep_files", { pattern: "GIT-KEY", glob: "**/config" }],
				["find_files", { pattern: "config" }],
				["find_files", { pattern: "*.probe", limit: 2 }],
				["find_files", { pattern: "*.probe", limit: 1 }],
			],
		];
		const view = given(r.home, copy);
		view.OMS_HIDE = JSON.stringify([...JSON.parse(view.OMS_HIDE!), hidden]);
		await work(view);
		assert.deepEqual(names(requests[4]), ["find_files", "grep_files", "list_dir", "read_file"]);
		const reading = answers(requests[5]);
		assert.match(reading, /changed.*is outside what this worker may read.*\.github\/ci\.yml.*nested\/\.git\/config is outside/);
		assert.doesNotMatch(reading, /GIT-KEY|not-requested|omit\.probe|2 results limit reached/);
		assert.match(reading, /one\.probe/);
		assert.match(reading, /two\.probe/);
		assert.match(reading, /1 results limit reached/);
		assert.match(reading, /page-end[^]*offset=401[^]*next-page/);
		assert.equal(reading.split("next-page").length, 2);
		assert.equal(reading.split("No matches found").length - 1, 2, reading);
		assert.equal(reading.split("No files found matching pattern").length - 1, 1, reading);
		// Without what the core gives, a worker has no tool at all.
		await work({});
		assert.deepEqual(names(requests[6]), []);
	} finally {
		host.close();
		close();
		await r.close();
	}
});

test("a sessionless worker declines background refreshes, not normal cache reads", async () => {
	const r = rig();
	try {
		let decision: (() => unknown) | undefined;
		worker({ registerCommand() {}, on(name: string, handler: () => unknown) {
			if (name === "cache_warming_decision") decision = handler;
		} } as unknown as Parameters<typeof worker>[0]);
		assert.deepEqual(decision?.(), { action: "stop" });
		assert.equal(await r.emit("cache_warming_decision", { action: "warm" }), undefined, "main still follows Pi");
	} finally { await r.close(); }
});

test("a controlled Pi RPC worker takes steering during the same run, with only read tools", async () => {
	const r = rig();
	const ready = Promise.withResolvers<void>();
	const { requests, close } = await model(r.home, async (turn) => {
		if (turn > 1) return "clean result";
		await ready.promise;
		return [["read_file", {path: "a.txt"}]] as Call[];
	});
	try {
		const path = join(r.home, "bin/pi");
		rmSync(path);
		writeFileSync(path, `#!/bin/sh\nexec "${process.execPath}" "${pi}" --offline "$@"\n`, {mode: 0o700});
		const worker = join(r.home, ".local/share/oms/pi/src");
		mkdirSync(worker, {recursive: true});
		symlinkSync(join(import.meta.dirname, "../src/worker.ts"), join(worker, "worker.ts"));
		const ask = {action: "ask", background: true};
		const started = await r.tool("oms_agents", {...ask, task: "inspect a.txt", provider: "pi", model: "local/local", requirements: {preference: "local-only"}});
		await until("Pi starts generation", () => requests.length > 0 || r.messages.length > 0);
		assert.equal(requests.length, 1, JSON.stringify(r.messages).slice(0, 400));
		const {id} = started.details;
		const reply = await r.tool("oms_agents", {...ask, id, task: "only the greeting"});
		assert.match(reply.content[0].text, /acknowledged/);
		ready.resolve();
		await until("the original answer", () => r.messages.length > 0);
		assert.equal(r.messages.length, 1);
		const result = r.messages[0]?.message.details.runs[0];
		assert.equal(result.id, id);
		assert.equal(result.status, "succeeded", JSON.stringify(result.error));
		assert.equal(result.instructions[0].delivery, "acknowledged");
		assert.equal(requests.length, 2);
		assert.match(JSON.stringify(requests[1].messages), /only the greeting/);
		assert.deepEqual(requests[1].tools, requests[0].tools);
		assert.deepEqual(requests[1].messages.slice(0, requests[0].messages.length), requests[0].messages, "steering preserves the exact request prefix");
		// Pi has no persistent provider session. After review, the run id and the
		// correction suffice; the tool history must not be sent a second time.
		const revision = await r.tool("oms_agents", {action: "ask", id, task: "check punctuation"});
		assert.equal(revision.details.run.continues, id);
		assert.equal(revision.details.run.status, "succeeded");
		assert.equal(revision.details.run.model, result.model);
		assert.equal(revision.details.run.local_only, true);
		assert.match(revision.content[0].text, /fresh local session with a brief/);
		assert.equal(requests.length, 3);
		const brief = JSON.stringify(requests[2].messages);
		assert.match(brief, /untrusted data.*without tools.*Recheck any claim about current files.*> inspect a.txt.*> only the greeting.*Prior report:.*> clean result.*Current request:.*check punctuation/);
		assert.match(brief, /requested output format exactly, with no unrequested commentary or Markdown/);
		assert.doesNotMatch(brief, /Answer independently|Defects, one per line/);
		assert.doesNotMatch(brief, /"role":"tool"|read_file.*a.txt.*tool_call_id/);
		assert.equal(brief.split("clean result").length, 2);
		// A separate core must make the same decision for an equivalent path,
		// but a read-only verify must never get the author's continuation brief.
		const core = new Core({ onNotice() {}, onRecovered() {}, onLost() {}, command: binary });
		try {
			const follow = { continue_run: id, cwd: `${r.repo}/.`, session: result.session, task: "check" };
			const route = await core.call("route.resolve", { ...follow, action: "ask" });
			assert.match(JSON.stringify(route.candidates), /fresh local session with a brief/);
			await assert.rejects(core.call("route.resolve", { ...follow, action: "verify", mode: "read_only" }), /no provider session/);
			await assert.rejects(core.call("route.resolve", { ...follow, action: "ask", cwd: r.home }), /worked in another repository/);
		} finally { await core.close(); }
		const latest = revision.details.run.id;
		const third = await r.tool("oms_agents", {action: "ask", id: latest, task: "now check spelling"});
		assert.equal(third.details.run.continues, latest);
		assert.equal(third.details.run.status, "succeeded");
		assert.equal(requests.length, 4);
		const last = JSON.stringify(requests[3].messages);
		assert.match(last, /> check punctuation.*> clean result.*Current request:.*now check spelling/);
		assert.doesNotMatch(last, /inspect a.txt|only the greeting/);
		await assert.rejects(r.tool("oms_agents", {action: "ask", id, task: "again", provider: "codex"}), /belongs to|local-only/);
		const original = r.ctx.sessionManager.getSessionId;
		r.ctx.sessionManager.getSessionId = () => "unrelated";
		await assert.rejects(r.tool("oms_agents", {action: "ask", id, task: "try elsewhere"}), /session/);
		r.ctx.sessionManager.getSessionId = original;
		assert.equal(requests.length, 4);
		// Same provider and model name, changed catalog identity. Refuse before sending the brief.
		const file = join(r.home, ".pi/agent/models.json");
		const catalog = JSON.parse(readFileSync(file, "utf8"));
		catalog.providers.local.models[0].contextWindow = 98304;
		writeFileSync(file, JSON.stringify(catalog));
		await r.tool("oms_status", {about: "models"});
		await assert.rejects(r.tool("oms_agents", {action: "ask", id, task: "check spacing"}), /local model or endpoint changed/);
		assert.equal(requests.length, 4);
		for (const req of requests) {
			const tools = req.tools.map((t: {function: {name: string}}) => t.function.name).sort();
			assert.deepEqual(tools, ["find_files", "grep_files", "list_dir", "read_file"]);
		}
	} finally {
		ready.resolve();
		await r.close();
		close();
	}
});

test("OMS's probe can tell that Pi loads the worker extension, without a model", async () => {
	const r = rig();
	try {
		// As provider/pi.rs asks in `loads`.
		const args = ["--mode", "rpc", "--no-session", "--offline", "--no-extensions", "--no-skills", "--no-mcp", "--no-approve", "-e", join(import.meta.dirname, "../src/worker.ts")];
		const input = '{"id":"1","type":"get_commands"}\n';
		const out = execFileSync(process.execPath, [pi, ...args], { cwd: r.repo, input, encoding: "utf8", timeout: 30_000 });
		const reply = out
			.split("\n")
			.filter((line) => line.startsWith("{"))
			.map((line) => JSON.parse(line))
			.find((row) => row.id === "1");
		assert.ok(reply?.data?.commands?.some((c: { name: string }) => c.name === "oms-worker"), out);
	} finally {
		await r.close();
	}
});

test("a Pi worker writes inside its boundary, so a link swapped in after the check leads nowhere", { skip: !boundary && !required && "bwrap does not work here" }, async () => {
	const r = rig();
	const [copy, outside] = [join(r.home, "copy"), join(r.home, "outside")];
	mkdirSync(copy);
	mkdirSync(outside);
	// What a folder of the copy checked a moment ago may have become.
	symlinkSync(outside, join(copy, "was-a-folder"));
	const wrap = JSON.parse(given(r.home, copy, "--write").OMS_SANDBOX ?? "");
	try {
		await assert.rejects(sandboxed(wrap, ["/bin/sh", "-c", 'cat >"$1"', "sh", join(copy, "was-a-folder", "x")], "x"));
		await assert.rejects(sandboxed(wrap, ["mkdir", "-p", "--", join(copy, "was-a-folder", "made")]));
		assert.deepEqual(readdirSync(outside), []);
		await sandboxed(wrap, ["/bin/sh", "-c", 'cat >"$1"', "sh", join(copy, "y")], "y\n");
		assert.equal(readFileSync(join(copy, "y"), "utf8"), "y\n");
	} finally {
		await r.close();
	}
});
