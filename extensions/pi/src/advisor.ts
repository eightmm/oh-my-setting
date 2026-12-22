// Decides whether another model should look at what a turn changed. It compares
// the files themselves, so shell commands, formatters, generators, Git and other
// extensions count, and changes from before the turn do not.
import { createHash } from "node:crypto";
import type { ToolResultEvent } from "@earendil-works/pi-coding-agent";
import type { Changes } from "./protocol.ts";

export const MODES = ["off", "manual", "smart", "always"] as const;
export type Mode = (typeof MODES)[number];

/** Files where a second opinion rarely pays. */
const PROSE = /\.(md|mdx|txt|rst|adoc|lock|svg|png|jpe?g|gif|pdf)$|(^|\/)(LICENSE|CHANGELOG)[^/]*$|[-.]lock\.(json|ya?ml)$/i;
const CHECK = /\b(test|tests|pytest|jest|vitest|tox|ctest|clippy|check|lint|typecheck|tsc|mypy)\b/;
// A search miss in `cd pi && rg "a|b" tests` is not a failed check.
// Only skip simple reads. Leave substitutions and ambiguous quoting to CHECK.
function readsOnly(line: string): boolean {
	if (/\\['"\n]|#/.test(line)) return false;
	const bare = line.replace(/'[^'\n]*'|"(?:\\.|[^"\\$`\n])*"/g, "arg");
	if (/['"$`(<]/.test(bare)) return false;
	return bare.split(/[|&;\n]+/).every(part => /^(?:cd|cat|head|tail|sed\s+-n|ls|rg|(?:git\s+)?grep|test)(?:\s|$)/.test(part.trim()));
}
/** A line of a failed check that says what failed, and one that only says how much. */
const FAILURE = /^\W*(?:E +)?(?:(?:\w+\.)*\w*(?:error|exception)|fail(?:ed)?|not ok)\b|^\s*[✖✕✗✘×●]|[:\d-] +(?:\w+ )?\w*(?:error|exception)\b|\bpanicked at\b|\bfailed$/i;
const TALLY = /\b\d+ (?:\w+ )?(?:error|fail|problem)|\bfail\w*[:=]? *\d/i;
/** The words of a line, but for times, positions, ids and temporary paths, and in no order: those change while the failure does not. */
const words = (line: string) => (line.replace(/\/tmp\/\S*/g, "").match(/[\p{L}\p{N}_-]+/gu) ?? []).filter((word) => !/\d|^m?s$/.test(word)).sort().join(" ");
const ASKED = /\breview|검토|(?<!(?<![가-힣])[프트])리뷰/i;
// A refusal fills its clause, so "do not skip a review" and "do not review the docs" are none.
const REFUSED = [
	/^(?:please |so )?(?:do not|don['’]?t|no need to) review(?: (?:it|this|the|my|code|changes?|PR|yet|now|again|please)){0,3}$/i,
	/^(?:please |so )?(?:no|skip|skip the)(?: code)? review(?: (?:is|needed|required|for|this|change|time|now|please)){0,4}$/i,
	/^(?:please |I |we )?(?:do not|don['’]?t) (?:run|want|need) (?:a|any)(?: code)? review(?: (?:for|this|change|time|now|please)){0,3}$/i,
	/^(?:please )?(?:fix|implement|proceed|continue|do|ship|commit)\b.{0,80} without (?:a |any )?(?:code )?review$/i,
	/^(?:(?:이번에는|이번엔|지금은|그냥|절대|따로|자동|코드) ?){0,2}(?:리뷰|검토)[는를도가]? ?(?:하지(?:는)? ?[마말]|필요 ?없[어습]|생략해|건너뛰어)[^?면]{0,6}$/,
	/^(?:코드 ?)?(?:리뷰|검토) ?없이 (?:진행해|.{0,32}고쳐)(?: ?(?:줘|주세요))?$/,
];
// Korean joins clauses by an ending such as 고: "고치고 리뷰는 하지 마".
const CLAUSE = /[.,;!—]|[-*] |\b(?:and|but)\b|(?<=고|줘|니까|지 ?마) /i;
// Elsewhere in the sentence, "if it passes" or "no merge" leaves "no review" in doubt.
const DOUBT = /\b(?:if|when|unless|until|once|no|not|cannot|dont|never)\b|n['’]t\b|면$/i;
const plain = (clause: string) => REFUSED.some((r) => r.test(clause.trim()));
const refuses = (prompt: string) => ASKED.test(prompt) && prompt.split(/(?<=[.!?])\s|\n/).some((sentence) => {
	const clauses = sentence.split(CLAUSE);
	return clauses.some(plain) && clauses.every((c) => !DOUBT.test(c) || plain(c));
});
/** Below this many lines in one or two files a change counts as small. */
const LINES = 30;
const FILES = 3;

export type Look = (since?: string) => Promise<Changes>;
export type Verdict = { base: string; why: string; run: boolean };

/** How far a failed check got. Of its output only counts and digests are kept. */
type Reach = { passed: number; failed: number; lines: Set<string> };

const digest = (text: string) => createHash("sha256").update(text).digest("hex");

function trim(kept: Set<string> | Map<string, unknown>, limit: number) {
	if (kept.size > limit) kept.delete(kept.keys().next().value!);
}

/** Unknown unless the check ran to its end: one that was stopped or not found shows only a part of what fails. */
function reach(content: ToolResultEvent["content"]): Reach | undefined {
	const last = content.at(-1);
	if (last?.type !== "text") return undefined;
	const text = last.text.slice(-65_536).replace(/\u001b\[[\d;]*m/g, "").trimEnd();
	const code = Number(/(?:^|\n)Command exited with code (\d+)$/.exec(text)?.[1]);
	if (!(code > 0 && code < 124)) return undefined;
	// "2 failed", "failures=2," and "fail 2", but not the seconds in "Failed 2.1 sec".
	const told = (word: string): number | undefined => {
		const counts = [...text.matchAll(new RegExp(`(?<![\\w.#])(\\d{1,6}) (?:tests? )?${word}|\\b${word}(?:ed|ures?)?[:=]? *(\\d{1,6})(?=[,)/]|\\.?$| of\\b)`, "gim"))];
		return counts.length ? counts.reduce((sum, [, before, after]) => sum + Number(before ?? after), 0) : undefined;
	};
	const lines = new Set<string>();
	for (const line of text.split(/[\r\n]+/)) {
		if (line.length > 2048 || !FAILURE.test(line) || TALLY.test(line)) continue;
		lines.add(digest(words(line)));
		if (lines.size >= 32) return undefined;
	}
	const failed = told("fail");
	if (failed === undefined && !lines.size) return undefined;
	// Where no test ran, any that does is further.
	return { passed: told("pass") ?? -(failed ?? Infinity), failed: failed ?? lines.size, lines };
}

/**
 * Something that failed then is gone, and no fewer tests pass. Where fewer fail, more have to pass, if any ran:
 * else those that failed may only be skipped, or no longer load.
 */
const further = (then: Reach, now: Reach) =>
	now.passed >= then.passed &&
	(now.failed < then.failed ? now.passed > then.passed || now.passed === -Infinity : [...then.lines].some((line) => !now.lines.has(line)));

export class Advisor {
	mode: Mode = "off";
	prompt = "";
	/** The last change seen, reviewed or not, for `/oms advisor now`. */
	last: string | undefined;
	private before: string | undefined;
	/** Checks whose last run failed, and whether it got further than every earlier one. */
	private readonly failed = new Map<string, { runs: Reach[]; moved: boolean }>();
	private readonly seen = new Set<string>();

	set(mode: Mode): void {
		this.mode = mode;
		this.before = undefined;
	}

	async begin(look: Look, prompt?: string): Promise<void> {
		if (prompt !== undefined) this.prompt = prompt;
		this.failed.clear();
		this.before = undefined;
		if (this.mode !== "off") this.before = (await look()).tree ?? undefined;
	}

	/** A red-to-green check is progress, and so is a red one that got further. Keep only turn-local fingerprints. */
	ran(tool: string, input: unknown, isError: boolean, content: ToolResultEvent["content"] = []): void {
		const { command, background } = (input ?? {}) as { command?: unknown; background?: unknown };
		// A background tool result reports admission, not the check's exit status.
		if (!this.before || tool !== "bash" || background || typeof command !== "string") return;
		// A comment above the command is no part of it, and often differs when it is run again.
		const line = command.replace(/^(?:[ \t\n]*#.*\n)+/, "").trim();
		if (!CHECK.test(line) || readsOnly(line)) return;
		const key = digest(line);
		if (!isError) {
			this.failed.delete(key);
			return;
		}
		const now = reach(content);
		const runs = this.failed.get(key)?.runs ?? [];
		const moved = !!now && runs.length > 0 && runs.every((then) => further(then, now));
		// One that got no further adds nothing to compare with.
		if (now && (moved || !runs.length)) runs.push(now);
		trim(this.failed.set(key, { runs: runs.slice(-8), moved }), 32);
	}

	async settle(look: Look): Promise<Verdict | undefined> {
		const { before } = this;
		this.before = undefined;
		if (!before) return undefined;
		const { tree, files } = await look(before);
		if (!tree || tree === before) return undefined;
		const base = `${before}..${tree}`;
		this.last = base;
		if (this.seen.has(base)) return undefined;
		const run = this.mode !== "manual";
		// Not marked as seen: a later turn or `/oms advisor now` can still have it reviewed.
		if (run && refuses(this.prompt)) return undefined;
		const why = this.mode === "always" ? "every change" : this.reason(files);
		if (!why) return undefined;
		if (run) trim(this.seen.add(base), 256);
		return { base, why, run };
	}

	/** What makes a change worth a review. Layout and prose alone never do. */
	private reason(files: Changes["files"]): string | undefined {
		const code = files.filter((f) => !PROSE.test(f.path));
		if (!code.length) return undefined;
		const lines = code.reduce((sum, f) => sum + (f.added ?? 0) + (f.deleted ?? 0), 0);
		if (ASKED.test(this.prompt)) return "the request mentions a review";
		if ([...this.failed.values()].some(({ moved }) => !moved)) return "a check failed without a successful rerun";
		if (code.length >= FILES) return `${code.length} code files changed`;
		return lines >= LINES ? `${lines} lines of code changed` : undefined;
	}
}
