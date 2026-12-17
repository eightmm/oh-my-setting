import assert from "node:assert/strict";
import { test } from "node:test";
import { Core } from "../src/core.ts";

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
