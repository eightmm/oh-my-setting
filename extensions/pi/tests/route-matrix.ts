// Manual, model-free wiring control. The main is scripted, including exact edits.
// No correctness or autonomous-delegation scores can be inferred from this run.
// node tests/route-matrix.ts /path/to/baseline-checkout [first-position] [end] > rows.jsonl
// node tests/route-matrix.ts --check rows.jsonl...
// The second only reads saved rows: no Pi, core or model. It exits 0 if they are the
// whole matrix with the worker each arm needs, and 1 if not.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";
import type { Run } from "../src/protocol.ts";
import { cases } from "./autonomy-cases.ts";
import type { Call } from "./rig.ts";

const CELLS = 360;
const baseline = resolve(process.argv[2] ?? "");
const first = Number(process.argv[3] ?? 0), end = Number(process.argv[4] ?? CELLS);
const command = promisify(execFile);

/** A worker the main asked for, as Pi last showed it. A started CLI does not tell: its run can fail, wait or stand in for another. */
interface Worker {
	/** The core's word for the run; `error` if the call failed without one, `unknown` if nothing says, as for a team. */
	state: Run["status"] | "error" | "unknown";
	provider?: Run["provider"];
	/** The choices that failed before this one. */
	attempts?: Run["attempts"];
	error?: Run["error"] | string;
}

export interface Row {
	position: number;
	scripted: boolean;
	arm: string;
	block: number;
	name: string;
	workers?: Worker[];
	calls?: string[];
	failed?: boolean;
	error?: string;
}

export function plan(position: number) {
	const index = Math.floor(position / 6) % cases.length, block = Math.floor(position / (6 * cases.length));
	const arm = "ABCDEF"[(index + block + (block % 2 ? 5 - position % 6 : position % 6)) % 6]!;
	return { arm, block, task: cases[index]! };
}

/** Each worker the main asked for, from what Pi tells its clients. */
export function observe(out: string): Worker[] {
	// By its call, then by its run: reading its result, telling it more or cancelling it asks for no other.
	const asked = new Map<string, Worker>();
	// Without the last line, which can be cut off when Pi did not settle.
	for (const line of out.split("\n").slice(0, -1)) {
		if (!line.includes('"type":"tool_execution_')) continue;
		const { type, toolName, toolCallId: id, args, isError, result } = JSON.parse(line);
		if (type === "tool_execution_start" && ["oms_agents", "oms_team"].includes(toolName) && !["result", "cancel"].includes(args?.action)) asked.set(id, { state: "unknown" });
		if (type !== "tool_execution_end") continue;
		const run: Run | undefined = result?.details?.run;
		if (run && (asked.delete(id) || asked.has(run.id))) asked.set(run.id, { state: run.status, provider: run.provider, attempts: run.attempts, error: run.error });
		else if (isError && asked.has(id)) asked.set(id, { state: "error", error: result?.content?.map((part: { text?: string }) => part.text ?? "").join("") });
	}
	return [...asked.values()];
}

/** A success after other choices had failed is not one of the route that was picked. */
const outcome = ({ state, attempts }: Worker) => (state === "succeeded" && attempts?.length ? "fallback" : state);

/** Why the rows of a position are no result of its cell. */
function flaw(position: number, [row, ...more]: Row[]): string | undefined {
	if (!row) return "missing";
	if (more.length) return `${more.length + 1} rows`;
	if (row.failed) return row.error || "failed, and the row does not say why";
	const { arm, block, task } = plan(position);
	if (row.arm !== arm || row.block !== block || row.name !== task.name) return `the row is of ${row.arm} ${row.name}, block ${row.block}`;
	if (!row.workers) return "the row does not say what became of its workers";
	const got = row.workers.map(outcome).join(", ") || "none";
	// A model may ask for none, or for one that fails, and that is its result; the script's one request has to work.
	if (!row.scripted) return;
	if (got !== (arm === "A" ? "none" : "succeeded")) return `workers: ${got}`;
	if (!Array.isArray(row.calls) || row.calls.length !== (arm === "A" ? 0 : 1)) return "missing or unexpected CLI calls";
	if (arm === "A") return;
	const provider = row.workers[0]?.provider;
	if (!provider || provider !== row.calls[0]) return "worker and CLI disagree";
	if (arm === "D" && provider !== "pi") return "local arm did not use Pi";
	if ((arm === "C" || arm === "F") && provider !== "codex") return "expected Codex";
}

/** Saved rows as one run: the tasks all six arms can be compared on, and the workers by who asked for them. */
export function check(rows: Row[]) {
	const workers: Record<string, Record<string, number>> = {};
	for (const { position, scripted, arm, workers: asked = [] } of rows) {
		assert(Number.isInteger(position) && position >= 0 && position < CELLS, `${position} is no position of the matrix`);
		assert(typeof scripted === "boolean" && scripted === rows[0]!.scripted, "rows of a script and of a model, or that do not say which, are not one run");
		// Only `main` holds decisions of a model: arm F's prompt tells it to ask.
		const count = (workers[scripted ? "script" : arm === "F" ? "prompt" : "main"] ??= { requested: 0 });
		for (const what of asked.flatMap((worker) => ["requested", outcome(worker)])) count[what] = (count[what] ?? 0) + 1;
	}
	const unusable: { first: number; end: number; why: string }[] = [];
	const broken = new Set<number>();
	for (let position = 0; position < CELLS; position++) {
		const why = flaw(position, rows.filter((row) => row.position === position));
		if (!why) continue;
		broken.add(Math.floor(position / 6));
		const last = unusable.at(-1);
		if (last?.end === position && last.why === why) last.end++;
		else unusable.push({ first: position, end: position + 1, why });
	}
	return { groups: { planned: CELLS / 6, comparable: CELLS / 6 - broken.size }, unusable, workers };
}

async function cell(row: Row) {
	// Not at the top: reading saved rows needs no Pi.
	const { binary, launch, model, rig } = await import("./rig.ts");
	const { arm, task } = plan(row.position);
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
			const late = await session.until(/"type":"agent_settled"/).then(() => undefined, (error: Error) => error);
			const ms = Math.round(performance.now() - start);
			const calls = r.calls().slice(before).map(line => line.split(" ")[0]);
			// Before any check, so that the row of a cell that fails has it too.
			Object.assign(row, { calls, requests: requests.length, workers: observe(session.seen.out) });
			if (late) throw late;
			assert.equal(requests.length, script.length + 1);
			const why = flaw(row.position, [row]);
			assert(!why, why);
			for (const [path, text] of Object.entries({ ...task.files, ...task.change })) assert.equal(readFileSync(join(r.repo, path), "utf8"), text);
			Object.assign(row, { ms, requestBytes: requests.reduce((n, x) => n + Buffer.byteLength(JSON.stringify(x)), 0) });
		} finally {
			await session.stop();
			close();
		}
	} finally {
		server.close();
		await r.close();
	}
}

// Before 24.2 Node does not say; to take that for an import would end well with nothing checked.
const imported = import.meta.main === false;
if (!imported && process.argv[2] === "--check") {
	const files = process.argv.slice(3);
	assert(files.length > 0 && files.length <= CELLS, `expected 1–${CELLS} files`);
	let bytes = 0;
	const rows: Row[] = [];
	for (const path of files) {
		const info = statSync(path);
		bytes += info.size;
		assert(info.isFile() && bytes <= 4 * 1024 * 1024, "expected regular files totalling at most 4 MiB");
		for (const line of readFileSync(path, "utf8").split("\n")) {
			if (!line) continue;
			assert(rows.length < 2 * CELLS, "too many rows");
			rows.push(JSON.parse(line));
		}
	}
	const found = check(rows);
	console.log(JSON.stringify(found, null, 2));
	process.exitCode = found.unusable.length ? 1 : 0;
} else if (!imported) {
	assert(process.argv[2] && Number.isInteger(first) && Number.isInteger(end) && first >= 0 && first < end && end <= CELLS);
	for (let position = first; position < end; position++) {
		const { arm, block, task } = plan(position);
		const row: Row = { position, scripted: true, arm, block, name: task.name };
		try {
			await cell(row);
			console.log(JSON.stringify(row));
		} catch (error) {
			console.log(JSON.stringify({ ...row, failed: true, error: (error as Error).message }));
			throw error;
		}
	}
}
