// Compare what OMS adds to a request in two builds, from saved output of
// `node tests/context.ts`. It only reads files: no Pi, core, tokenizer or model.
//   node tests/context-compare.ts --baseline A1 A2 A3 --candidate B1 B2 B3
// Exits 0 if no median grew by more than 5%, 1 if one did, 2 if not comparable.
import assert from "node:assert/strict";
import { closeSync, constants, fstatSync, openSync, readSync } from "node:fs";

interface Stable {
	tools: boolean;
	messages: boolean;
}
interface Cost {
	standalone: number;
	oms: number;
	overhead: number;
	added: Record<string, number>;
}
/** What `context.ts` prints; the type check keeps the two files in step. */
export interface Report {
	unit: "JSON UTF-16 units, not tokens" | "chat template tokens";
	model?: string;
	fixture: Record<"standalone" | "oms", { firstMs: number; settledMs: number }>;
	stableAfterRead: { standalone: Stable; oms: Stable };
	declared: string[];
	first: Cost;
	afterRead: Cost;
}

const THRESHOLD = 5;
const REQUESTS = ["first", "afterRead"] as const;
const show = (value: unknown) => JSON.stringify(value);

/** What must match in every report, or the sizes are of different things. */
const identity = (report: Report) => ({
	unit: report.unit,
	model: report.model,
	// In the order sent, which is part of the prefix.
	declared: report.declared,
	// With its core missing or slow OMS leaves `bash` alone: the same names, less text.
	"first.added": Object.keys(report.first.added),
	"afterRead.added": Object.keys(report.afterRead.added),
});

/** Nothing is assumed of a saved file: a missing or impossible value refuses it. */
function read(path: string): Report & { path: string } {
	try {
		const fd = openSync(path, constants.O_RDONLY | constants.O_NONBLOCK);
		let report: Report;
		try {
			const info = fstatSync(fd);
			assert.ok(info.isFile() && info.size <= 64 * 1024, "expected a regular report of at most 64 KiB");
			const bytes = Buffer.alloc(info.size);
			assert.equal(readSync(fd, bytes), info.size, "short read");
			report = JSON.parse(bytes.toString());
		} finally {
			closeSync(fd);
		}
		const { unit, model, stableAfterRead: stable, declared } = report;
		const tokens = unit === "chat template tokens";
		assert.ok(tokens || unit === "JSON UTF-16 units, not tokens", `unit is ${show(unit)}`);
		// A chat template belongs to a model; lengths of JSON belong to none.
		assert.ok(tokens ? typeof model === "string" && model !== "" : model === undefined, `model is ${show(model)}, but the unit is ${show(unit)}`);
		assert.ok([report.fixture?.standalone, report.fixture?.oms].every((t) =>
			Number.isFinite(t?.firstMs) && t.firstMs >= 0 && Number.isFinite(t.settledMs) && t.settledMs >= t.firstMs),
			"the timings, which tell one run from another, are missing or invalid");
		assert.ok([stable?.standalone, stable?.oms].every((arm) => arm?.tools === true && arm.messages === true), `stableAfterRead is ${show(stable)}`);
		assert.ok(Array.isArray(declared) && declared.length > 0 && new Set(declared).size === declared.length && declared.every((name) => typeof name === "string" && name.trim()), `declared is ${show(declared)}`);
		for (const name of REQUESTS) {
			const { standalone, oms, overhead, added } = report[name] ?? {};
			assert.ok(added && !Array.isArray(added) && Object.values(added).every(Number.isSafeInteger), `the sizes in ${name} do not add up`);
			const sum = Object.values(added).reduce((a, b) => a + b, 0);
			assert.ok([standalone, oms, overhead].every(Number.isSafeInteger) && standalone > 0 && oms - standalone === overhead && sum === overhead, `the sizes in ${name} do not add up`);
			assert.ok(overhead > 0, `OMS adds ${overhead} in ${name}, which leaves no percentage to compare`);
		}
		return { ...report, path };
	} catch (error) {
		throw new Error(`${path}: ${(error as Error).message}`);
	}
}

/**
 * The median. Values further apart than the threshold are refused: they could not show a change
 * of that size. They need not be equal: a random directory in the prompt moves a few tokens.
 */
function steady(values: number[], what: string): number {
	const sorted = values.toSorted((a, b) => a - b);
	const median = (sorted[Math.ceil(sorted.length / 2) - 1]! + sorted[Math.floor(sorted.length / 2)]!) / 2;
	assert.ok(100 * (sorted.at(-1)! - sorted[0]!) <= THRESHOLD * median, `${what} varies by more than ${THRESHOLD}%: ${values.join(", ")}`);
	return median;
}

try {
	const [, , flag, ...paths] = process.argv;
	const split = paths.indexOf("--candidate");
	assert.ok(flag === "--baseline" && split >= 3 && paths.length - split > 3, "give three or more saved reports of each build: --baseline FILE... --candidate FILE...");
	assert.ok(split <= 64 && paths.length - split <= 65, "at most 64 reports per build");
	const arms = { baseline: paths.slice(0, split).map(read), candidate: paths.slice(split + 1).map(read) };
	const all = [...arms.baseline, ...arms.candidate];
	const control = all[0]!;
	// Matching timings cannot establish independent runs. Refuse even a possible coincidence.
	const stamp = ({ fixture: { standalone, oms } }: Report) => show([standalone.firstMs, standalone.settledMs, oms.firstMs, oms.settledMs]);
	assert.ok(new Set(all.map(stamp)).size === all.length, "a run is given more than once or timings coincide");
	const expected: Record<string, unknown> = identity(control);
	for (const report of all) {
		for (const [what, value] of Object.entries(identity(report))) {
			assert.ok(show(value) === show(expected[what]), `${what} is ${show(value)} in ${report.path}, but ${show(expected[what])} in ${control.path}`);
		}
	}
	const medianOverhead = Object.fromEntries(REQUESTS.map((name) => {
		steady(all.map((report) => report[name].standalone), `${name}.standalone`);
		const baseline = steady(arms.baseline.map((report) => report[name].overhead), `baseline ${name}.overhead`);
		const candidate = steady(arms.candidate.map((report) => report[name].overhead), `candidate ${name}.overhead`);
		// Multiplied before it is divided, so that exactly 5% is exactly 5.
		const deltaPercent = (100 * (candidate - baseline)) / baseline;
		return [name, { baseline, candidate, delta: candidate - baseline, deltaPercent, regression: deltaPercent > THRESHOLD }];
	}));
	console.log(JSON.stringify({
		unit: control.unit, model: control.model,
		repeats: { baseline: arms.baseline.length, candidate: arms.candidate.length },
		thresholdPercent: THRESHOLD,
		medianOverhead,
		scope: "Sizes of two synthetic requests. Not billed usage, cache hits or speed, and no evidence of a saving in real work or on any model.",
	}, null, 2));
	process.exitCode = Object.values(medianOverhead).some(({ regression }) => regression) ? 1 : 0;
} catch (error) {
	console.error(`Not compared: ${(error as Error).message}`);
	process.exitCode = 2;
}
