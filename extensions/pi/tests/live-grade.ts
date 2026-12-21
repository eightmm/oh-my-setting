// Deterministic grader for the C03 version fix pilot. Pure data only: the parent
// executes model code in a separate sandbox and returns the actual outputs here;
// nothing in this module imports or runs anything it is given. Unknown stays
// unknown: any shape other than the exact array of numeric outputs fails.

/** One hidden case: two versions and the comparison result they must produce. */
export type HiddenCase = readonly [a: string, b: string, expected: number];

/** Hidden numeric comparison cases: the three original pilot cases plus
 * multi-digit major, minor and patch, reverse and omitted components. */
export function hiddenCases(): readonly HiddenCase[] {
	return [
		["1.2.0", "1.10.0", -1],
		["2.0.0", "1.9.9", 1],
		["1.4.0", "1.4.0", 0],
		["10.0.0", "9.0.0", 1],
		["4.1.10", "4.1.2", 1],
		["1.10.0", "1.2.0", 1],
		["1.2", "1.2.0", 0],
	];
}

/** Accepts ONLY an array of actual numeric outputs of exact length. Malformed
 * entries (strings such as "-1" or "1", null, NaN, supplied code) and missing
 * entries are rejected outright; nothing is coerced or executed. */
export function grade(actual: unknown): boolean {
	const cases = hiddenCases();
	if (!Array.isArray(actual) || actual.length !== cases.length) return false;
	return cases.every(([, , expected], i) => {
		const got: unknown = actual[i];
		return typeof got === "number" && Number.isFinite(got) && got === expected;
	});
}
