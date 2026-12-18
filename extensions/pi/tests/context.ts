// What OMS adds to each request of Pi's main model: the real Pi, pinned in
// package.json, sends its first request ("hi") to a local stand-in model, once
// without the extension and once with it and the core. Pi's built-in tool_search
// is loaded both times, as in a Pi started without -ne. Run: node tests/context.ts
//
// Tokens are characters/4, an estimate: each vendor counts its own way, and no
// tokenizer is a dependency here. Characters are those of the system prompt,
// the user message and the tool declarations as sent (JSON).
import { type Request, launch, model, rig } from "./rig.ts";

interface Tool {
	function: { name: string; description: string; parameters: object };
}

async function first(oms: boolean): Promise<Request> {
	const r = rig();
	const { requests, close } = await model(r.home, () => "ok");
	const session = launch(r.repo, ["--model", "local/local", "-e", "builtin:tool-search"], { oms });
	try {
		session.send({ id: "1", type: "prompt", message: "hi" });
		await session.until(/"type":"agent_end"/);
		return requests[0];
	} finally {
		await session.stop();
		close();
		await r.close();
	}
}

const tokens = (chars: number) => Math.round(chars / 4);
const system = (request: Request): string => request.messages[0].content;
const tools = (request: Request): Tool[] => request.tools ?? [];
const size = (request: Request) => JSON.stringify(request.messages).length + JSON.stringify(tools(request)).length;

const alone = await first(false);
const both = await first(true);
const before = new Map(tools(alone).map((t) => [t.function.name, JSON.stringify(t).length]));
const rows: [string, number][] = [
	["system prompt", system(both).length - system(alone).length],
	...tools(both).flatMap((t): [string, number][] => {
		const added = JSON.stringify(t).length - (before.get(t.function.name) ?? 0);
		return added ? [[before.has(t.function.name) ? `${t.function.name} (its additions)` : t.function.name, added]] : [];
	}),
];
const line = (name: string, chars: number) => `${name.padEnd(28)} ${String(chars).padStart(7)} ${String(tokens(chars)).padStart(7)}`;
console.log(`${"".padEnd(28)} ${"chars".padStart(7)} ${"tokens".padStart(7)} (chars/4)`);
console.log(line("Pi alone", size(alone)));
console.log(line("Pi and OMS", size(both)));
console.log(line("added by OMS", size(both) - size(alone)));
for (const [name, chars] of rows) console.log(line(`  ${name}`, chars));
console.log(`declared tools: ${tools(both).map((t) => t.function.name).join(", ")}`);
