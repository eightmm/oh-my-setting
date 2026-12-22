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
// A search miss in tests/ is not a failed check. Leave compound commands alone.
const READS = /^(?:cat|head|tail|sed\s+-n|ls|rg|(?:git\s+)?grep|test)\s[^|&;<>$`\n]*$/;
const ASKED = /\breview|검토|(?<!(?<![가-힣])[프트])리뷰/i;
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
		if (!this.before || tool !== "bash" || background || typeof command !== "string" || !CHECK.test(command)) return;
		const line = command.trim();
		if (READS.test(line)) return;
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
		const why = this.mode === "always" ? "every change" : this.reason(files);
		if (!why) return undefined;
		const run = this.mode !== "manual";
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
