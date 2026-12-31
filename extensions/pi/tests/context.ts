// Capture two requests from the pinned Pi, not the tool definitions before Pi
// prepares them. Only synthetic fixtures. Run `node tests/context.ts` for sizes,
// or append `--tokenize http://127.0.0.1:8000/tokenize MODEL` for template counts.
// `tests/context-compare.ts` compares saved reports of two builds.
import assert from "node:assert/strict";
import type { Report } from "./context-compare.ts";
import { type Request, launch, model, rig } from "./rig.ts";

interface Tool {
	function: { name: string; description: string; parameters: object };
}

const [, , option, address, id] = process.argv;
const endpoint = address ? new URL(address) : undefined;
if (option !== undefined) {
	assert.equal(option, "--tokenize");
	assert.ok(id && endpoint && endpoint.protocol === "http:" && ["127.0.0.1", "[::1]"].includes(endpoint.hostname));
	assert.ok(!endpoint.username && !endpoint.password && endpoint.pathname === "/tokenize" && !endpoint.search && !endpoint.hash);
}

async function measure(oms: boolean) {
	const r = rig();
	let ready = 0;
	const { requests, close } = await model(r.home, (turn) => {
		if (turn !== 1) return "ok";
		ready = performance.now() - start;
		return [["read", { path: "a.txt" }]];
	});
	const start = performance.now();
	const session = launch(r.repo, ["--model", "local/local", "-e", "builtin:tool-search"], { oms });
	try {
		session.send({ id: "1", type: "prompt", message: "hi" });
		await session.until(/"type":"agent_settled"/);
		assert.equal(requests.length, 2);
		assert.equal(r.calls().length, 0);
		assert.ok(JSON.stringify(requests[1].messages.at(-1)).includes("hello"));
		const settled = performance.now() - start;
		// Compare the serialized order seen by the fixture, not merely sets
		// of names. A stable prefix is not evidence of a provider cache hit.
		const [first, next] = requests;
		const stableAfterRead = {
			tools: JSON.stringify(first.tools) === JSON.stringify(next.tools),
			messages: JSON.stringify(first.messages) === JSON.stringify(next.messages.slice(0, first.messages.length)),
		};
		return { requests, ready, settled, stableAfterRead };
	} finally {
		await session.stop();
		close();
		await r.close();
	}
}

// The local server applies its own chat template. This is neither billing nor
// a cache-hit measurement. Do not follow a redirect or save a request body.
async function size({ messages, tools }: Request): Promise<number> {
	if (!endpoint) return JSON.stringify(messages).length + JSON.stringify(tools).length;
	const response = await fetch(endpoint, {
		method: "POST", redirect: "error", signal: AbortSignal.timeout(5000),
		headers: { "content-type": "application/json" }, body: JSON.stringify({ model: id, messages, tools }),
	});
	assert.ok(response.ok, `tokenizer returned ${response.status}`);
	const result = (await response.json()) as { count: number };
	assert.ok(Number.isSafeInteger(result.count) && result.count > 0);
	return result.count;
}

// Both captures come from the same empty fixture: no project rules, skills,
// worker, memory, history or active goal. Count the framing with the user.
async function standalone({ messages, tools }: Request) {
	assert.equal(messages[0].role, "system");
	assert.equal(messages[1].role, "user");
	const user = await size({ messages: [messages[1]], tools: [] });
	const pair = await size({ messages: messages.slice(0, 2), tools: [] });
	const dialog = await size({ messages, tools: [] });
	return { userAndFraming: user, system: pair - user, afterUser: dialog - pair, tools: (await size({ messages, tools })) - dialog };
}

// Split only the *new* descriptions out of the declaration, including those
// on individual fields. Leave Pi's original bash text and fields in place.
function withoutNewDescriptions(tool: Tool, previous?: Tool): Tool {
	const copy = structuredClone(tool);
	function visit(value: unknown, old: unknown) {
		if (!value || typeof value !== "object") return;
		for (const [key, child] of Object.entries(value)) {
			const prior = old && typeof old === "object" ? Reflect.get(old, key) : undefined;
			if (key === "description" && typeof child === "string" && prior === undefined) Reflect.deleteProperty(value, key);
			else visit(child, prior);
		}
	}
	visit(copy, previous);
	return copy;
}

// Marginal costs depend on the replacement order and tokenizer boundaries.
// Reconcile with the actual second arm, including any reordered declarations.
async function compare(alone: Request, both: Request) {
	const request = { messages: alone.messages, tools: [...alone.tools] as Tool[] };
	const before = await size(request);
	let last = before;
	const added: Record<string, number> = {};
	const descriptions: Record<string, number> = {};
	const nameAndFraming: Record<string, number> = {};
	const parameterSchema: Record<string, number> = {};
	async function delta(name: string) {
		const next = await size(request);
		added[name] = next - last;
		last = next;
	}
	request.messages = [alone.messages[0], ...both.messages.slice(1)];
	await delta("conversation");
	const [system, ...rest] = both.messages;
	const lines: string[] = system.content.split("\n");
	// Include the checkout and GPU instructions too. In this empty fixture,
	// compare added bullets, not substrings that can also occur in Pi's text.
	const native = new Set<string>(alone.messages[0].content.split("\n"));
	const guidelines = (line: string) => line.startsWith("- ") && !native.has(line);
	request.messages = [{ ...system, content: lines.filter((line) => !guidelines(line)).join("\n") }, ...rest];
	const withoutRules = await size(request);
	request.messages = both.messages;
	await delta("system");
	const guidelinesWithinSystem = last - withoutRules;
	for (const tool of both.tools as Tool[]) {
		const name = tool.function.name;
		const index = request.tools.findIndex((t) => t.function.name === name);
		if (index >= 0 && JSON.stringify(request.tools[index]) === JSON.stringify(tool)) continue;
		const at = index < 0 ? request.tools.length : index;
		const previous = request.tools[at];
		const plain = withoutNewDescriptions(tool, previous);
		// A counterfactual sent only to the size function. Keep the name and
		// framing, and keep Pi's existing schema when measuring the bash delta.
		request.tools[at] = { ...plain, function: { ...plain.function,
			parameters: previous?.function.parameters ?? { type: "object", properties: {} } } };
		const frame = await size(request);
		request.tools[at] = plain;
		const bare = await size(request);
		nameAndFraming[name] = frame - last;
		parameterSchema[name] = bare - frame;
		request.tools[at] = tool;
		await delta(name);
		descriptions[name] = last - bare;
		assert.equal(nameAndFraming[name] + parameterSchema[name] + descriptions[name], added[name]);
	}
	request.tools = both.tools;
	await delta("order_or_removed");
	const base = await standalone(alone);
	assert.equal(Object.values(base).reduce((a, b) => a + b), before);
	assert.equal(Object.values(added).reduce((a, b) => a + b), last - before);
	return { standalone: before, oms: last, overhead: last - before, base, added, includedInAdded: { guidelinesWithinSystem, descriptions, nameAndFraming, parameterSchema } };
}

const alone = await measure(false);
const both = await measure(true);
const timings = ({ ready, settled }: typeof alone) => ({ firstMs: ready, settledMs: settled });
console.log(JSON.stringify({
	unit: endpoint ? "chat template tokens" : "JSON UTF-16 units, not tokens", model: id,
	fixture: { standalone: timings(alone), oms: timings(both) },
	stableAfterRead: { standalone: alone.stableAfterRead, oms: both.stableAfterRead },
	declared: both.requests[0].tools.map((t: Tool) => t.function.name),
	first: await compare(alone.requests[0], both.requests[0]),
	afterRead: await compare(alone.requests[1], both.requests[1]),
} satisfies Report, null, 2));
