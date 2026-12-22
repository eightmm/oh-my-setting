// The comparison run as a command, on synthetic reports. Needs no Pi and no core.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import type { Report } from "./context-compare.ts";

const dir = mkdtempSync(join(tmpdir(), "oms-v2-context-"));
after(() => rmSync(dir, { recursive: true, force: true }));

const cost = (standalone: number, overhead: number) => ({
	standalone,
	oms: standalone + overhead,
	overhead,
	added: { conversation: 0, system: 200, bash: 80, oms_agents: overhead - 280, order_or_removed: 0 },
});
const stable = { tools: true, messages: true };
const declared = ["read", "bash", "edit", "write", "oms_agents", "oms_status", "tool_search"];

let runs = 0;
/** What `context.ts` prints if OMS adds this much. A field set to undefined is left out. */
function report(overhead = 1000, change: object = {}): Report {
	const ms = ++runs;
	return {
		unit: "chat template tokens",
		model: "qwen4",
		fixture: { standalone: { firstMs: ms, settledMs: ms + 20 }, oms: { firstMs: ms + 50, settledMs: ms + 120 } },
		stableAfterRead: { standalone: stable, oms: stable },
		declared,
		first: cost(1527, overhead),
		afterRead: cost(1566, overhead),
		...change,
	};
}
const three = (overhead?: number, change?: object) => [1, 2, 3].map(() => report(overhead, change));

type Saved = Report | string;
let files = 0;
function save(content: Saved): string {
	const path = join(dir, `${++files}.json`);
	writeFileSync(path, typeof content === "string" ? content : JSON.stringify(content, null, 2));
	return path;
}
/** Node lets it read files, but not write one, connect anywhere or start a process. */
function run(...args: string[]) {
	const command = join(import.meta.dirname, "context-compare.ts");
	return spawnSync(process.execPath, ["--permission", "--allow-fs-read=*", command, ...args], { encoding: "utf8", timeout: 5000 });
}
const compare = (baseline: Saved[], candidate: Saved[]) => run("--baseline", ...baseline.map(save), "--candidate", ...candidate.map(save));
function refuse({ status, stdout, stderr }: ReturnType<typeof run>, reason: RegExp) {
	assert.match(stderr, /^Not compared: [^\n]+\n$/);
	assert.match(stderr, reason);
	assert.deepEqual([status, stdout], [2, ""]);
}

const utf16 = { unit: "JSON UTF-16 units, not tokens", model: undefined };

test("the median overhead of each build and their difference are reported in the unit of the runs", () => {
	const { status, stdout, stderr } = compare([1001, 999, 1000].map((n) => report(n)), [942, 938, 941, 940].map((n) => report(n)));
	assert.equal(status, 0, stderr);
	const { scope, ...measured } = JSON.parse(stdout);
	const change = { baseline: 1000, candidate: 940.5, delta: -59.5, deltaPercent: -5.95, regression: false };
	assert.deepEqual(measured, {
		unit: "chat template tokens",
		model: "qwen4",
		repeats: { baseline: 3, candidate: 4 },
		thresholdPercent: 5,
		medianOverhead: { first: change, afterRead: change },
	});
	// A smaller request in this fixture is not presented as more than that.
	assert.match(scope, /^Sizes of two synthetic requests\. Not billed usage, cache hits or speed, and no evidence of a saving/);

	const lengths = compare(three(4255, utf16), three(4255, utf16));
	assert.equal(lengths.status, 0, lengths.stderr);
	assert.equal(JSON.parse(lengths.stdout).unit, utf16.unit);
	assert.ok(!("model" in JSON.parse(lengths.stdout)));
});

test("5% more passes and one unit beyond it fails, on the request after a read too", () => {
	const verdict = (candidate: Report[]) => {
		const { status, stdout, stderr } = compare(three(1000), candidate);
		assert.equal(stderr, "");
		const { first, afterRead } = JSON.parse(stdout).medianOverhead;
		return [status, first.deltaPercent, first.regression, afterRead.deltaPercent, afterRead.regression];
	};
	assert.deepEqual(verdict(three(1050)), [0, 5, false, 5, false]);
	assert.deepEqual(verdict(three(1051)), [1, 5.1, true, 5.1, true]);
	assert.deepEqual(verdict(three(1000, { afterRead: cost(1566, 1051) })), [1, 0, false, 5.1, true]);
});

const once = report();
const noBash = (standalone: number) => ({ standalone, oms: standalone + 920, overhead: 920, added: { conversation: 0, system: 200, oms_agents: 720, order_or_removed: 0 } });
/** The same in every report, so that only the value itself can be refused. */
const everywhere = (change: object, overhead = 1000): [Saved[], Saved[]] => [three(overhead, change), three(overhead, change)];
// Going by the median overhead alone each of these would pass.
const cases: [what: string, reason: RegExp, candidate: Saved[], baseline?: Saved[]][] = [
	["another unit", /unit is "JSON UTF-16 units, not tokens" in \S+, but "chat template tokens" in/, three(1000, utf16)],
	["one run in another unit", /unit is "JSON UTF-16/, [report(), report(), report(1000, utf16)]],
	["an unknown unit", /unit is "bytes"/, ...everywhere({ unit: "bytes", model: undefined })],
	["another model", /model is "qwen4-next" in \S+, but "qwen4" in/, three(1000, { model: "qwen4-next" })],
	["tokens of no named model", /model is undefined, but the unit is "chat/, ...everywhere({ model: undefined })],
	["JSON lengths of a model", /model is "qwen4", but the unit is "JSON/, ...everywhere({ unit: utf16.unit })],
	["a missing tool", /declared is \["read","bash","edit","write","oms_status","tool_search"\] in/, three(560, { declared: declared.filter((name) => name !== "oms_agents") })],
	["tools in another order", /declared is \["tool_search"/, three(1000, { declared: declared.toReversed() })],
	["no list of tools", /declared is undefined/, ...everywhere({ declared: undefined })],
	["an empty list of tools", /declared is \[\]/, ...everywhere({ declared: [] })],
	["tools without names", /declared is \[null\]/, ...everywhere({ declared: [null] })],
	["a core that left bash as it was", /first\.added is \["conversation","system","oms_agents"/, three(920, { first: noBash(1527), afterRead: noBash(1566) })],
	["the same after the read only", /afterRead\.added is \["conversation","system","oms_agents"/, three(1000, { afterRead: noBash(1566) })],
	["no overhead to divide by", /OMS adds 0 in first/, ...everywhere({}, 0)],
	["no request to add to", /the sizes in first do not add up/, ...everywhere({ first: cost(0, 1000) })],
	["sizes that contradict each other", /the sizes in first do not add up/, three(1000, { first: { ...cost(1527, 1000), oms: 2500 } })],
	["parts that are not the overhead", /the sizes in first do not add up/, three(1000, { first: { ...cost(1527, 1000), added: { ...cost(1527, 1000).added, bash: 8 } } })],
	["sizes that are not numbers", /the sizes in first do not add up/, three(1000, { first: { ...cost(1527, 1000), standalone: "1527" } })],
	["a missing request", /the sizes in afterRead do not add up/, three(1000, { afterRead: undefined })],
	["tools that changed after the read", /stableAfterRead is .*"oms":\{"tools":false/, [report(), report(), report(1000, { stableAfterRead: { standalone: stable, oms: { tools: false, messages: true } } })]],
	["messages that changed after the read", /stableAfterRead is .*"messages":false/, three(), three(1000, { stableAfterRead: { standalone: { tools: true, messages: false }, oms: stable } })],
	["no word on the prefix", /stableAfterRead is undefined/, ...everywhere({ stableAfterRead: undefined })],
	["candidate runs that disagree", /candidate first\.overhead varies by more than 5%: 1000, 1000, 1051/, [1000, 1000, 1051].map((n) => report(n))],
	["baseline runs that disagree", /baseline first\.overhead varies by more than 5%: 949, 1000, 1000/, three(), [949, 1000, 1000].map((n) => report(n))],
	["another request without OMS", /first\.standalone varies by more than 5%/, three(1000, { first: cost(1650, 1000) })],
	["two candidate runs", /three or more saved reports/, three().slice(1)],
	["two baseline runs", /three or more saved reports/, three(), three().slice(1)],
	["one run given again", /a run is given more than once/, [report(), report(), once], [once, report(), report()]],
	["a run without its timings", /the timings, which tell one run from another, are missing/, [report(), report(), report(1000, { fixture: undefined })]],
	["empty timings", /missing or invalid/, three(1000, { fixture: {} })],
	["oversized report", /64 KiB/, [report(), report(), " ".repeat(65537)]],
	["duplicate tools", /declared is/, three(1000, { declared: [...declared, "read"] })],
	["a file that was cut off", /\d+\.json: .*JSON/, [report(), report(), JSON.stringify(report()).slice(0, 300)]],
];
for (const [what, reason, candidate, baseline = three()] of cases) {
	test(`refused, not compared: ${what}`, () => refuse(compare(baseline, candidate), reason));
}

test("refused, not compared: a missing file, and builds that are not named", () => {
	const [baseline, candidate] = [three().map(save), three().map(save)];
	refuse(run("--baseline", ...baseline, "--candidate", ...candidate, join(dir, "none.json")), /none\.json: ENOENT/);
	const usage = /give three or more saved reports of each build: --baseline/;
	refuse(run(), usage);
	refuse(run("--baseline", ...baseline, ...candidate), usage);
	refuse(run("--candidate", ...candidate, "--baseline", ...baseline), usage);
	// Read as a flag, the first report would be left out without a word.
	refuse(run(save(report()), ...baseline, "--candidate", ...candidate), usage);
});
