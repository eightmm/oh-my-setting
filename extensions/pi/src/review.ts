// What the Hub shows of a finished run's work: facts, counts and the diff.
import type { Theme } from "@earendil-works/pi-coding-agent";
import { visibleWidth } from "@earendil-works/pi-tui";
import * as format from "./format.ts";
import { type Delivery, isLive, type Patch, type Run } from "./protocol.ts";

/** A longer line is cut; generated files have lines of a megabyte. */
const MAX_LINE = 2000;

/**
 * Patch text as it is, with what a terminal would act on or hide made visible:
 * in a review nothing may disappear, unlike in `format.clean`.
 */
export const visible = (text: string): string =>
	text
		.replace(/\t/g, "  ")
		.replace(/[\u0000-\u001f\u007f]/g, (c) => `^${String.fromCharCode(c.charCodeAt(0) ^ 64)}`)
		.replace(/[\u0080-\u009f\p{Cf}\p{Zl}\p{Zp}]/gu, (c) => `<U+${c.codePointAt(0)?.toString(16).toUpperCase().padStart(4, "0")}>`);

const letters = new Intl.Segmenter();

/** Breaks anywhere and drops nothing; Pi's own wrapping drops spaces at a break. */
function pieces(text: string, width: number): string[] {
	const out: string[] = [];
	if (/^[ -~]*$/.test(text)) {
		for (let at = 0; at < text.length; at += width) out.push(text.slice(at, at + width));
		return out.length ? out : [""];
	}
	let [row, used] = ["", 0];
	for (const { segment } of letters.segment(text)) {
		const size = visibleWidth(segment);
		if (used + size > width) {
			out.push(row);
			[row, used] = ["", 0];
		}
		row += segment;
		used += size;
	}
	return [...out, row];
}

const counts = (file: Patch["files"][number]): string =>
	file.added === null || file.deleted === null ? "binary" : `+${file.added} -${file.deleted}`;

export class Diff {
	private readonly patch: Patch;
	private readonly theme: Pick<Theme, "fg" | "bold">;
	private width = 0;
	private rows: string[] = [];
	/** The row each file starts at, for the last width. */
	files: number[] = [];

	constructor(patch: Patch, theme: Pick<Theme, "fg" | "bold">) {
		this.patch = patch;
		this.theme = theme;
	}

	render(width: number): string[] {
		if (width === this.width) return this.rows;
		const { theme, patch } = this;
		this.width = width;
		this.rows = [];
		this.files = [];
		const add = (color: Parameters<Theme["fg"]>[0], text: string, sign = "") => {
			const cut = text.length > MAX_LINE ? `${text.slice(0, MAX_LINE)} [${text.length - MAX_LINE} more characters]` : text;
			const body = pieces(visible(cut), Math.max(1, width - sign.length));
			// Only the first row has the sign, so a long line cannot pose as two.
			body.forEach((row, n) => this.rows.push(theme.fg(color, (n ? " ".repeat(sign.length) : sign) + row)));
		};
		// Lines the hunk still has; inside one, `--- x` is a removed `-- x`.
		let [old, now, binary] = [0, 0, false];
		for (const line of patch.text.replace(/\n$/, "").split("\n")) {
			const sign = line[0] ?? " ";
			if (line.startsWith("diff --git ")) {
				const file = patch.files[this.files.length];
				if (this.files.length) this.rows.push("");
				this.files.push(this.rows.length);
				add("accent", file ? `${file.path}  ${counts(file)}` : line);
				[old, now, binary] = [0, 0, false];
			} else if (old > 0 || now > 0) {
				if (sign !== "+" && sign !== "\\") old--;
				if (sign !== "-" && sign !== "\\") now--;
				const color = sign === "+" ? "toolDiffAdded" : sign === "-" ? "toolDiffRemoved" : "toolDiffContext";
				add(color, line.slice(1), `${sign} `);
			} else if (line.startsWith("@@ ")) {
				const size = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/.exec(line);
				[old, now] = [Number(size?.[1] ?? 1), Number(size?.[2] ?? 1)];
				add("muted", line);
			} else if (line === "GIT binary patch") {
				binary = true;
				add("muted", "binary content");
			} else if (!binary && !/^(index |--- |\+\+\+ |$)/.test(line)) {
				add(sign === "\\" ? "toolDiffContext" : "muted", line);
			}
		}
		if (patch.cut) add("warning", `[${patch.cut} more bytes are only in the patch file]`);
		for (const file of patch.files.slice(this.files.length)) add("muted", `${file.path}  ${counts(file)}, not shown`);
		return this.rows;
	}

	/** The start of the next or previous file seen from a row. */
	jump(top: number, step: 1 | -1): number {
		const found = step > 0 ? this.files.find((row) => row > top) : this.files.findLast((row) => row < top);
		return found ?? top;
	}

	/** Such as `file 2/5`. */
	place(top: number): string {
		return `file ${Math.max(1, this.files.filter((row) => row <= top).length)}/${this.patch.files.length}`;
	}
}

/** Both sides of a rename count. */
const paths = (run: Run): string[] => run.changed_files.flatMap((row) => row.split("\t").slice(1));

/** What OMS knows of a run. An isolated child has no session or input of a CLI, so its lines say what holds instead. */
export function facts(run: Run): string {
	if (!run.backend) return format.facts(run);
	// The private child reports its identity only in its terminal receipt.
	const live = isLive(run) && run.status !== "orphaned";
	// It names itself and its model, so neither may begin a line of its own.
	const id = run.provider_session ? format.flat(run.provider_session)
		: live ? "pending receipt" : "not reported";
	const count = (delivery: Delivery) => run.instructions?.filter((t) => t.delivery === delivery).length;
	const [queued, prompted] = [count("queued"), count("in_prompt")];
	const out = format.facts({
		...run,
		// Follows the word "child" on the line of its backend.
		provider_session: `ID ${id} · OMS run ID ${run.id}`,
		served_model: run.served_model && format.flat(run.served_model),
		instructions: run.instructions?.filter((t) => t.delivery !== "queued" && t.delivery !== "in_prompt"),
	}).split("\n").map(visible);
	// Its receipt names no account.
	if (run.provider) out.push(`Selected account: ${run.provider} · backend-reported account: not reported`);
	if (queued) out.push(`Instructions queued, delivery unconfirmed: ${queued}`);
	if (prompted) out.push(`Instructions in prompt, compliance unknown: ${prompted}`);
	out.push("No resumable session: start a new run with the full task.");
	return out.join("\n");
}

/**
 * A run's own words. A child's answer comes with its ID; without one, or once interrupted,
 * recovery has put the end of the transcript here, which holds prompts and raw lines.
 */
export const said = (run: Run): string => (run.backend && (!run.provider_session || run.status === "interrupted") ? "" : run.summary);

/** Stands above a run's own words: how far they go, and that a child's are no facts of OMS. */
export function heading(run: Run): string {
	if (isLive(run)) return "Output so far:\n";
	const cut = run.status === "cancelled" || run.status === "timed_out" || run.status === "interrupted"
		|| (run.status === "failed" && !!run.error && run.exit_code === null);
	return cut ? "Partial output:\n" : run.backend ? "Child response (unverified):\n" : "";
}

/** The lines below the list for a run that ended; `other` is the marked one. */
export function detail(run: Run, patch?: Patch, other?: Run): string {
	// The Hub has keys in place of the advice on patches for the main model.
	const out = [facts(run.patch ? { ...run, patch: null, mode: "read_only" } : run)];
	const { usage } = run;
	const spent = usage && format.spent(usage);
	const verdict = run.verdict?.replace("_", " ") ?? (run.applied_at ? "none, patch applied" : run.patch ? "not judged yet" : undefined);
	const line = [spent, verdict && `verdict: ${verdict}`].filter(Boolean).join(" · ");
	if (line) out.push(line);
	if (run.patch) {
		const rows = patch?.files.map((f) => `${counts(f).padEnd(8)} ${f.path}`) ?? run.changed_files.map((f) => f.replaceAll("\t", " "));
		out.push(...rows.slice(0, 6));
		if (rows.length > 6) out.push(`and ${rows.length - 6} more files`);
	}
	if (other && other !== run) {
		const theirs = new Set(paths(other));
		const both = paths(run).filter((path) => theirs.has(path));
		out.push(both.length ? `Also changed by ${other.id}: ${both.join(", ")}` : `No file in common with ${other.id}.`);
	}
	const words = said(run);
	return [...out, run.backend && words ? heading(run) + words : words].join("\n");
}
