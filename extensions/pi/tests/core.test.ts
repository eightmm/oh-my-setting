import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { Core, onUpgrade } from "../src/core.ts";

test("only retiring the old installation signals an upgrade, even at the same dirty revision", { skip: process.platform !== "linux", timeout: 3000 }, async (t) => {
	const root = mkdtempSync(join(tmpdir(), "oms-upgrade-"));
	const dir = join(root, "pi"), old = join(root, "old");
	const install = () => { mkdirSync(dir); writeFileSync(join(dir, "revision"), "abc+dirty\n"); };
	install();
	let calls = 0;
	const ready = Promise.withResolvers<void>();
	const stop = onUpgrade(() => { calls++; ready.resolve(); }, pathToFileURL(join(dir, "revision")));
	t.after(() => { stop?.(); rmSync(root, { recursive: true, force: true }); });
	assert.ok(stop);
	renameSync(dir, old);
	install();
	rmSync(dir, { recursive: true });
	renameSync(old, dir); // registration rolled back
	await new Promise((resolve) => setImmediate(resolve));
	assert.equal(calls, 0);
	renameSync(dir, old);
	install();
	assert.equal(calls, 0);
	rmSync(old, { recursive: true });
	const timer = setTimeout(() => ready.reject(new Error("upgrade missed")), 2000);
	try { await ready.promise; } finally { clearTimeout(timer); }
	assert.equal(calls, 1);
	// A new session can reuse the old module before the deferred reload runs.
	stop();
	const marker = pathToFileURL(join(dir, "revision"));
	onUpgrade(() => calls++, marker)?.(); // another immediate switch cancels the callback
	const close = onUpgrade(() => calls++, marker);
	assert.equal(calls, 1);
	await new Promise((resolve) => setImmediate(resolve));
	close?.();
	assert.equal(calls, 2);
});

test("a brief gap after marker retirement neither loses nor duplicates an upgrade", { skip: process.platform !== "linux", timeout: 3000 }, async (t) => {
	const root = mkdtempSync(join(tmpdir(), "oms-marker-"));
	const file = join(root, "revision"), marker = pathToFileURL(file);
	writeFileSync(file, "old\n");
	let calls = 0;
	const signal = Promise.withResolvers<void>();
	const stop = onUpgrade(() => { calls++; signal.resolve(); }, marker);
	const cancelled = onUpgrade(() => assert.fail("cancelled upgrade"), marker);
	t.after(() => { stop?.(); cancelled?.(); rmSync(root, { recursive: true, force: true }); });
	assert.ok(stop && cancelled);
	renameSync(file, join(root, "retired"));
	await new Promise(resolve => setTimeout(resolve, 50));
	assert.equal(calls, 0);
	cancelled();
	writeFileSync(file, "new\n");
	const deadline = setTimeout(() => signal.reject(new Error("upgrade missed")), 2000);
	try { await signal.promise; } finally { clearTimeout(deadline); }
	await new Promise(resolve => setTimeout(resolve, 120));
	assert.equal(calls, 1);
});

test("only overlapping matching provider reads share an RPC; no snapshot survives notice, failure or refresh", async () => {
	const core = new Core({ onNotice() {}, onRecovered() {}, onLost() {} });
	const pending = new Map();
	const calls: number[] = [];
	const write = (line: string) => calls.push(JSON.parse(line).id);
	Reflect.set(core, "connecting", Promise.resolve({ pending, child: { stdin: { write } } }));
	const reply = (row: object) => Reflect.get(core, "receive").call(core, JSON.stringify(row), pending);
	const read = (p = {}) => core.call("providers.list", p);
	const first = Promise.all(Array.from({ length: 10 }, () => read()));
	await Promise.resolve();
	assert.deepEqual(calls, [1]);
	reply({ method: "agent.finished" });
	const next = Promise.allSettled([read(), read(), read({ local_health: true }), read({ refresh: true }), read({ refresh: true }), read()]);
	await Promise.resolve();
	assert.deepEqual(calls, [1, 2, 3, 4, 5, 6]);
	reply({ id: 2, error: { message: "offline" } });
	for (const id of [1, 3, 4, 5, 6]) reply({ id, result: { providers: [] } });
	assert.equal((await first).length, 10);
	assert.deepEqual((await next).map(r => r.status), ["rejected", "rejected", ...Array(4).fill("fulfilled")]);
	const retry = read();
	await Promise.resolve();
	assert.deepEqual([...pending.keys()], [7]);
	reply({ id: 7, result: { providers: [] } });
	await retry;
});

test("an RPC write failure rejects and removes the pending request", { timeout: 1000 }, async () => {
	const core = new Core({ onNotice() {}, onRecovered() {}, onLost() {} });
	const pending = new Map();
	const connection = {
		pending,
		child: {
			stdin: {
				write(_line: string, callback?: (error: Error) => void) {
					queueMicrotask(() => callback?.(new Error("stdin closed")));
					return false;
				},
			},
		},
	};
	const send = Reflect.get(core, "send");
	await assert.rejects(send.call(core, connection, "providers.list", {}), {
		kind: "core_lost",
	});
	assert.equal(pending.size, 0);
});
