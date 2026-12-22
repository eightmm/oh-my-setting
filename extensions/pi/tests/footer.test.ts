import assert from "node:assert/strict";
import { test } from "node:test";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { visibleWidth } from "@earendil-works/pi-tui";
import { installFooter } from "../src/footer.ts";

type FooterFactory = NonNullable<Parameters<ExtensionContext["ui"]["setFooter"]>[0]>;

const WIDTHS = Array.from({ length: 200 }, (_, i) => i + 1);
const theme = { fg: (_c: string, t: string) => t, bg: (_c: string, t: string) => t, bold: (t: string) => t, dim: (t: string) => t };
const usage = (input: number, output: number, cacheRead: number, cacheWrite: number, total = 0.01) =>
	({ input, output, cacheRead, cacheWrite, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total } });

function setup(opts: { cwd?: string; branch?: string | null; statuses?: [string, string][] } = {}) {
	let factory: FooterFactory | undefined;
	let leaf: string | null = "leaf-1";
	let scans = 0, renders = 0, subscribed = 0, unsubscribed = 0;
	let onBranch: (() => void) | undefined;
	const entries = [
		{ type: "message", id: "m1", message: { role: "user", usage: usage(900, 900, 900, 900, 9) } },
		{ type: "message", id: "m2", message: { role: "toolResult", usage: usage(1, 2, 3, 4) } },
		{ type: "compaction", id: "c1", usage: usage(2, 3, 4, 5) },
		{ type: "branch_summary", id: "b1", usage: usage(3, 4, 5, 6) },
		{ type: "usage", id: "u1", usage: usage(10, 20, 30, 40, 0.01) },
		{ type: "message", id: "m3", message: { role: "assistant", usage: usage(45, 15, 50, 5, 0.02) } },
	];
	const ctx = {
		cwd: opts.cwd ?? "/home/u/프로젝트-🚀-work",
		model: { id: "demo", provider: "fixture", reasoning: true, contextWindow: 10_000 },
		modelRegistry: { isUsingOAuth: () => true },
		getContextUsage: () => ({ tokens: 2500, contextWindow: 10_000, percent: 25 }),
		sessionManager: { getSessionName: () => undefined, getLeafId: () => leaf, getEntries: () => (scans++, entries) },
		ui: { setFooter: (f?: FooterFactory) => { factory = f; } },
	};
	const pi: Pick<ExtensionAPI, "getThinkingLevel"> = { getThinkingLevel: () => "high" };
	installFooter(ctx as unknown as ExtensionContext, pi);
	assert.ok(factory, "installFooter must register a footer factory");
	const footerData = {
		getGitBranch: () => (opts.branch === undefined ? "main" : opts.branch),
		getExtensionStatuses: () => new Map(opts.statuses ?? [["oms", "ready"]]),
		getAvailableProviderCount: () => 2,
		onBranchChange: (cb: () => void) => {
			subscribed++;
			onBranch = cb;
			return () => { unsubscribed++; onBranch = undefined; };
		},
	};
	const comp = factory({ requestRender: () => { renders++; } } as never, theme as never, footerData as never);
	return { comp, entries, setLeaf: (id: string | null) => { leaf = id; }, triggerBranch: () => onBranch?.(), stats: () => ({ scans, renders, subscribed, unsubscribed }) };
}

test("footer stays within width bounds for Korean path and emoji, and counts usage once", () => {
	const { comp } = setup();
	for (const width of WIDTHS) {
		const lines = comp.render(width);
		assert.ok(lines.length > 0, `width ${width}: empty`);
		const metrics = lines[1] ?? "";
		if (metrics.includes("↑")) assert.match(metrics, /↑61\b/);
		if (metrics.includes("↓")) assert.match(metrics, /↓44\b/);
		assert.doesNotMatch(metrics, /…/);
		for (const line of lines) assert.ok(visibleWidth(line) <= width, `width ${width}: ${visibleWidth(line)} in ${JSON.stringify(line)}`);
	}
	const wide = comp.render(200).join("\n");
	for (const pattern of [/프로젝트-🚀-work/, /↑61\b/, /↓44\b/, /R92\b/, /W60\b/, /est \$0\.060/]) assert.match(wide, pattern, wide);
	assert.ok(wide.includes("CH 50.0%"), wide);
	assert.ok(wide.includes("CTX 25.0%"), wide);
	comp.dispose?.();
});

test("the latest response can have zero cache reads even when the session used cache", () => {
	const { comp, entries, setLeaf } = setup();
	comp.render(200);
	entries.push({ type: "message", id: "m4", message: { role: "assistant", usage: usage(100, 1, 0, 0) } });
	setLeaf("m4");
	assert.match(comp.render(200).join("\n"), /CH 0\.0%.*R92/);
	comp.dispose?.();
});

test("a wider terminal never loses a usage field", () => {
	const { comp, entries } = setup();
	entries.push({ type: "message", id: "m4", message: { role: "assistant", usage: usage(123_400, 45_600, 12_300_000, 845_600, 12.3) } });
	let before: string[] = [];
	// The size of the context window joins at 55 columns; from there on only the room grows.
	for (const width of WIDTHS.slice(54)) {
		const metrics = comp.render(width)[1] ?? "";
		const fields: string[] = metrics.match(/[↑↓]|CH|\b[RW](?=\d)|est|CTX/g) ?? [];
		assert.deepEqual(before.filter((field) => !fields.includes(field)), [], `lost at width ${width}: ${metrics}`);
		before = fields;
	}
	assert.equal(before.length, 7, "every field has room in the end");
	comp.dispose?.();
});

test("a missing or impossible count is unknown and leaves the other figures alone", () => {
	const { comp, entries, setLeaf } = setup();
	const after = (role: string, reported: unknown) => {
		const id = `e${entries.length}`;
		entries.push({ type: "message", id, message: { role, usage: reported as never } });
		setLeaf(id);
		return comp.render(200)[1] ?? "";
	};
	assert.match(after("toolResult", { input: 4 }), /partial ↑65  ↓44 .* CH 50\.0% .* R92  W60 .* est \$0\.060/);
	// CH is of the latest response: neither an earlier share nor a made-up one stands in for it.
	for (const reported of [undefined, { output: 1 }, { ...usage(1, 1, 0, 0), cacheRead: null }, usage(-50, 1, 100, 0)]) {
		const metrics = after("assistant", reported);
		assert.doesNotMatch(metrics, /CH|NaN|-/, metrics);
		assert.match(metrics, /R\d+  W60/, metrics);
	}
	assert.match(after("assistant", usage(50, 1, 50, 0)), /CH 50\.0%/);
	comp.dispose?.();
});

test("tiny positive estimates do not look free", () => {
	const { comp, entries } = setup();
	entries.splice(0, entries.length, { type: "message", id: "a", message: { role: "assistant", usage: usage(2, 1, 0, 0, 0.0001) } });
	assert.match(comp.render(200)[1] ?? "", /est <\$0\.001/);
	comp.dispose?.();
});

test("footer sanitizes terminal controls in branch and extension status", () => {
	const { comp } = setup({
		branch: "feat/\x1b[31mred\x1b[0m\r\n\x07\x1b]0;pwn\x07main",
		statuses: [["oms", "ok\x1b[2J\r\n\x07\x1b]52;c;abc\x07ready"]],
	});
	const lines = comp.render(200);
	for (const line of lines) assert.doesNotMatch(line, /[\x00-\x1f\x7f-\x9f]/, `control char in ${JSON.stringify(line)}`);
	const text = lines.join("\n");
	assert.ok(text.includes("main") && text.includes("ready"), text);
	comp.dispose?.();
});

test("footer caches getEntries for the same leaf and unsubscribes on dispose", () => {
	const { comp, setLeaf, triggerBranch, stats } = setup();
	for (const width of WIDTHS) comp.render(width);
	comp.render(140);
	assert.equal(stats().scans, 1, "same leaf must not rescan getEntries");
	setLeaf("leaf-2");
	comp.render(140);
	comp.render(140);
	assert.equal(stats().scans, 2, "new leaf rescans getEntries once");
	assert.equal(stats().subscribed, 1);
	triggerBranch();
	assert.ok(stats().renders >= 1);
	comp.dispose?.();
	assert.equal(stats().unsubscribed, 1);
});
