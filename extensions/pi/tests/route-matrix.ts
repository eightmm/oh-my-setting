// Manual, model-free wiring control. The main is scripted, including exact edits.
// No correctness or autonomous-delegation scores can be inferred from this run.
// node tests/route-matrix.ts /path/to/baseline-checkout [first-position] [end]
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";
import { cases } from "./autonomy-cases.ts";
import { binary, type Call, launch, model, rig } from "./rig.ts";

const baseline = resolve(process.argv[2] ?? "");
const first = Number(process.argv[3] ?? 0), end = Number(process.argv[4] ?? 360);
assert(process.argv[2] && Number.isInteger(first) && Number.isInteger(end) && first >= 0 && first < end && end <= 360);
const command = promisify(execFile);

async function cell(position: number) {
	const index = Math.floor(position / 6) % cases.length, block = Math.floor(position / (6 * cases.length));
	const arm = "ABCDEF"[(index + block + (block % 2 ? 5 - position % 6 : position % 6)) % 6]!;
	const task = cases[index]!;
	const root = arm === "B" ? baseline : resolve(import.meta.dirname, "../../..");
	const bin = arm === "B" ? join(root, "target/debug/oms") : binary;
	const r = rig({ bin });
	const server = createServer((req, reply) => reply.end(req.url === "/metrics" ? "vllm:num_requests_waiting 0\n" : JSON.stringify({ data: [{ id: "fixture" }] })));
	try {
		await new Promise<void>((ok, fail) => server.once("error", fail).listen(0, "127.0.0.1", ok));
		const addr = server.address();
		assert(addr && typeof addr === "object");
		const put = (path: string, text: string) => {
			mkdirSync(dirname(path), { recursive: true });
			writeFileSync(path, text);
		};
		rmSync(join(r.repo, "a.txt"));
		for (const [name, text] of Object.entries(task.files)) put(join(r.repo, name), text);
		const git = (...args: string[]) => command("git", args, { cwd: r.repo, timeout: 5000 });
		await git("add", "-A");
		await git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "--allow-empty", "-qm", "fixture");
		if (arm === "C" || arm === "D") put(join(r.home, ".config/oms/config.toml"), `[routing]\npreference = "${arm === "C" ? "subscription-only" : "local-only"}"\n`);
		if (!["A", "C"].includes(arm)) {
			const worker = join(r.home, ".local/share/oms/pi/src/worker.ts");
			mkdirSync(dirname(worker), { recursive: true });
			copyFileSync(join(root, "extensions/pi/src/worker.ts"), worker);
			const local = { provider: "loop", id: "fixture", baseUrl: `http://127.0.0.1:${addr.port}/v1`, contextWindow: 65536 };
			put(join(r.home, "pi.models"), JSON.stringify({ id: "1", data: { models: [local] } }));
			await command(bin, ["run", "--provider", "pi", "--model", "loop/fixture", "fixture readiness"], { cwd: r.repo, timeout: 12000 });
		}
		const before = r.calls().length;
		const script: Call[][] = [Object.keys(task.files).map(path => ["read", { path }])];
		if (arm !== "A") script.push([["oms_agents", { action: "ask", task: task.prompt, ...(arm === "F" ? { provider: "codex" } : {}) }]]);
		if (task.change) script.push(Object.entries(task.change).map(([path, content]) => ["write", { path, content }]));
		const { close, requests } = await model(r.home, turn => script[turn - 1] ?? "script ended");
		const args = ["--model", "local/local", "-e", "builtin:tool-search"];
		if (arm !== "A") args.push("-e", join(root, "extensions/pi/src/oms.ts"));
		const session = launch(r.repo, args, { oms: false });
		try {
			const start = performance.now();
			session.send({ id: "case", type: "prompt", message: task.prompt });
			await session.until(/"type":"agent_settled"/);
			const ms = Math.round(performance.now() - start);
			const calls = r.calls().slice(before).map(line => line.split(" ")[0]);
			assert.equal(requests.length, script.length + 1);
			assert.equal(calls.length, arm === "A" ? 0 : 1);
			if (arm === "D") assert.deepEqual(calls, ["pi"]);
			if (arm === "C" || arm === "F") assert.deepEqual(calls, ["codex"]);
			for (const [path, text] of Object.entries({ ...task.files, ...task.change })) assert.equal(readFileSync(join(r.repo, path), "utf8"), text);
			return { arm, block, name: task.name, ms, calls, requests: requests.length,
				requestBytes: requests.reduce((n, x) => n + Buffer.byteLength(JSON.stringify(x)), 0) };
		} finally {
			await session.stop();
			close();
		}
	} finally {
		server.close();
		await r.close();
	}
}

for (let position = first; position < end; position++) {
	try {
		console.log(JSON.stringify({ position, scripted: true, ...await cell(position) }));
	} catch (error) {
		console.log(JSON.stringify({ position, scripted: true, failed: true }));
		throw error;
	}
}
