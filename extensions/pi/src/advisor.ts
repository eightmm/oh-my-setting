// Decides whether another model should look at what a turn changed. It compares
// the files themselves, so shell commands, formatters, generators, Git and other
// extensions count, and changes from before the turn do not.
import { createHash } from "node:crypto";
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

function remember(keys: Set<string>, key: string, limit: number) {
	keys.add(key);
	if (keys.size > limit) keys.delete(keys.values().next().value!);
}

export class Advisor {
	mode: Mode = "off";
	prompt = "";
	/** The last change seen, reviewed or not, for `/oms advisor now`. */
	last: string | undefined;
	private before: string | undefined;
	private readonly failed = new Set<string>();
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

	/** A red-to-green check is progress. Keep only turn-local fingerprints. */
	ran(tool: string, input: unknown, isError: boolean): void {
		const { command, background } = (input ?? {}) as { command?: unknown; background?: unknown };
		// A background tool result reports admission, not the check's exit status.
		if (!this.before || tool !== "bash" || background || typeof command !== "string") return;
		// A comment above the command is no part of it, and often differs when it is run again.
		const line = command.replace(/^(?:[ \t\n]*#.*\n)+/, "").trim();
		if (!CHECK.test(line) || readsOnly(line)) return;
		const key = createHash("sha256").update(line).digest("hex");
		if (isError) remember(this.failed, key, 32);
		else this.failed.delete(key);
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
		if (run) remember(this.seen, base, 256);
		return { base, why, run };
	}

	/** What makes a change worth a review. Layout and prose alone never do. */
	private reason(files: Changes["files"]): string | undefined {
		const code = files.filter((f) => !PROSE.test(f.path));
		if (!code.length) return undefined;
		const lines = code.reduce((sum, f) => sum + (f.added ?? 0) + (f.deleted ?? 0), 0);
		if (ASKED.test(this.prompt)) return "the request mentions a review";
		if (this.failed.size) return "a check failed without a successful rerun";
		if (code.length >= FILES) return `${code.length} code files changed`;
		return lines >= LINES ? `${lines} lines of code changed` : undefined;
	}
}
