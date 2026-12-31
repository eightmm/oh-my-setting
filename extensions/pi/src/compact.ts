// At each compaction Pi has the model write the whole summary again and preserve all of
// the last one: in a long session it only grows, and writing it takes ten minutes. Here
// the model writes what changed, as edits of numbered lines. What no edit names stays as
// it was, word for word. A first summary, and any that fails here, is Pi's own.
import { setTimeout } from "node:timers/promises";
import { convertToLlm, serializeConversation } from "@earendil-works/pi-coding-agent";
import type { ExtensionContext, SessionBeforeCompactEvent, SessionBeforeCompactResult } from "@earendil-works/pi-coding-agent";

/** Characters a summary should have at most: every later request carries it. */
const SUMMARY = 40_000;
/** Characters the model may write for one update: it is what the user waits for. */
const NEW = 8_000;
const PAUSE = 3000;
/** So many characters of the user's words of a turn that is cut. */
const REQUEST = 4_000;

type Lists = { readFiles: string[]; modifiedFiles: string[] };

/** The file lists at the end of a summary, as Pi writes them. */
const files = ({ readFiles, modifiedFiles }: Lists) =>
	([["read", readFiles], ["modified", modifiedFiles]] as const)
		.map(([tag, list]) => (list.length ? `\n\n<${tag}-files>\n${list.join("\n")}\n</${tag}-files>` : ""))
		.join("");

const paths = (list: unknown): list is string[] =>
	Array.isArray(list) && list.length <= 8192 && list.every((path) => typeof path === "string") && list.join("").length <= 1 << 20;

/**
 * Takes the file lists out of the earlier summary: they are written again after the update
 * and are no text for the model. Pi has them in `fileOps` already, but not those of a
 * summary that an extension gave. Only the exact lists of this branch's last entry count.
 */
export function imported({ preparation, branchEntries }: SessionBeforeCompactEvent): void {
	const { previousSummary: previous, fileOps: { read, edited } } = preparation;
	const entry = branchEntries.findLast((e) => e.type === "compaction");
	if (!previous || entry?.summary !== previous) return;
	const { readFiles, modifiedFiles } = (entry.details ?? {}) as Partial<Lists>;
	if (!paths(readFiles) || !paths(modifiedFiles)) return;
	const suffix = files({ readFiles, modifiedFiles });
	const body = previous.slice(0, -suffix.length);
	// A part that matches, for example details without the read list, does not show where the text ends.
	if (!suffix || !body || !previous.endsWith(suffix) || /<\/(read|modified)-files>$/.test(body)) return;
	if (entry.fromHook) {
		for (const path of readFiles) read.add(path);
		for (const path of modifiedFiles) edited.add(path);
	}
	if (readFiles.every((path) => read.has(path)) && modifiedFiles.every((path) => edited.has(path))) preparation.previousSummary = body;
}

const ORDER = `The numbered lines above are the summary so far of a conversation between a user and an AI assistant. The conversation above them is what came after it. Another model goes on with the work from the summary alone. Bring the summary up to date.

Answer ONLY with edits of its lines. Each edit is a line of its own, followed by the new lines:
@@ 14-32
these lines take the place of lines 14 to 32; none after the edit deletes them
@@ +33
these lines are put in after line 33

Lines that no edit names stay as they are. Do not number new lines. Edits may not overlap.
The user waits while you write: all new lines together have at most ${NEW} characters. So name only the lines that change, many small edits instead of one range with old text in it, and shorten by deleting lines, never by writing them again in other words.

- Keep the sections and their order. Move what is finished from "In Progress" to "Done" as one short line, bring "Blocked" and "Next Steps" up to date.
- Add what the next model needs from the conversation: requests and constraints of the user in their own words, decisions with the reason, exact paths, names, numbers and error messages.
- Correct or delete what the conversation has made untrue, superseded or useless.
- "Goal" and "Constraints & Preferences" hold the user's own words: replace a line there only if the user changed or ended it. A deletion there is not carried out.
- The last section is "## Current Request": the user's last request that is not finished, in full, and what has been done for it. Replace what stands there or in an older section "Turn Context".
- Do NOT go on with the conversation, answer its questions or call a tool.`;

/** The head of an edit, also as models vary it. A hunk of a quoted diff is text: it begins with a minus. */
const HEAD = /^\s*@@\s*(?:(\d+)(?:\s*[-\u2013]\s*(\d+))?|\+\s*(\d+))\s*(?:@@)?\s*$/;

/** What an edit puts in: without the numbers of the lines, a fence that only closes, and blank lines at its end. */
function added(text: string[]): string[] {
	const bare = (line: string) => !line.trim();
	const cut = () => { while (text.length && bare(text.at(-1)!)) text.pop(); };
	cut();
	if (/^\s*```\s*$/.test(text.at(-1) ?? "") && text.filter((line) => /^\s*```/.test(line)).length % 2) text.pop();
	cut();
	return text.every((line) => bare(line) || /^\d+\t/.test(line)) ? text.map((line) => line.replace(/^\d+\t/, "")) : text;
}

/** The summary after these edits, or why it cannot be had from them. */
function edit(lines: string[], answer: string): string {
	const edits: { from: number; to: number; text: string[] }[] = [];
	for (const line of answer.split(/\r?\n/)) {
		const at = HEAD.exec(line);
		// What is put in after a line replaces the empty range behind it.
		if (at) edits.push(at[3] ? { from: +at[3] + 1, to: +at[3], text: [] } : { from: +at[1]!, to: +(at[2] ?? at[1]!), text: [] });
		else if (/^\s*@@\s*[+\d]/.test(line)) throw new Error(`\`${line.trim().slice(0, 40)}\` names no lines`);
		else edits.at(-1)?.text.push(line);
	}
	if (!edits.length) throw new Error("the answer is not a list of edits");
	edits.sort((a, b) => a.from - b.from || a.to - b.to);
	let head = "";
	const part = lines.map((line) => (head = line.startsWith("## ") ? line : head));
	const out: string[] = [];
	let done = 0;
	for (const { from, to, text } of edits) {
		if (from <= done || to < from - 1 || to > lines.length) throw new Error(`lines ${from}-${to} of ${lines.length} cannot be edited`);
		const fresh = added(text), old = lines.slice(from - 1, to), of = part.slice(from - 1, to);
		out.push(...lines.slice(done, from - 1));
		// The user's own words go only for words in their place, not with a range that is deleted, or runs on into another section.
		if (!fresh.length || new Set(of).size > 1) out.push(...old.filter((line, i) => /^## (Goal|Constraints)/.test(of[i]!) && !fresh.includes(line)));
		out.push(...fresh);
		done = to;
	}
	return [...out, ...lines.slice(done)].join("\n").trim();
}

/** With what the user said last in the turn that is cut here, where the answer left that out: nothing else of the context has it.
 * What stands there stays, as "go on" is no new request. */
function asked(summary: string, turn: SessionBeforeCompactEvent["preparation"]["turnPrefixMessages"]): string {
	const user = serializeConversation(convertToLlm(turn.filter((m) => m.role === "user")));
	if (!user) return summary;
	const at = summary.search(/^## Current Request[ \t]*$/m);
	// An edit to the progress notes is not a copy of the request. Match whole lines,
	// not e.g. "publish" inside "do not publish". Keep late corrections within the cap.
	const gap = "\n[…]\n";
	const words = user.length <= REQUEST ? user : (user.slice(0, REQUEST / 2 - gap.length) + gap + user.slice(-REQUEST / 2)).toWellFormed();
	if (at < 0) return `${summary}\n\n## Current Request\n${words}`;
	// The copy must start in this section, but may itself contain Markdown headings.
	const tail = summary.slice(at) + "\n";
	const end = tail.indexOf("\n## ");
	const size = tail.slice(0, end < 0 ? -1 : end).trimEnd().length;
	const contains = (copy: string) => {
		const start = tail.indexOf(`\n${copy}\n`);
		return start >= 0 && start < size;
	};
	if (contains(words)) return summary;
	const body = user.replace(/^\[User\]: /, "");
	if (body.length <= tail.length && (contains(body) || contains(`- ${body}`) || (user !== words && contains(user)))) return summary;
	return `${summary.slice(0, at + size)}\n${words}${summary.slice(at + size)}`;
}

export async function update(event: SessionBeforeCompactEvent, ctx: ExtensionContext, thinking: string): Promise<SessionBeforeCompactResult | undefined> {
	const { signal, customInstructions, preparation } = event;
	const { previousSummary, messagesToSummarize, turnPrefixMessages, fileOps: { read, written, edited }, firstKeptEntryId, tokensBefore } = preparation;
	const { model } = ctx;
	if (!previousSummary || !model) return undefined;
	const lines = previousSummary.split("\n"), over = previousSummary.length - SUMMARY;
	const text = `<conversation>\n${serializeConversation(convertToLlm([...messagesToSummarize, ...turnPrefixMessages]))}\n</conversation>

<summary>\n${lines.map((line, i) => `${i + 1}\t${line}`).join("\n")}\n</summary>\n\n${ORDER}${
		over > 0 ? `\n- The summary is too long: delete about ${over} characters of lines, first finished work, superseded results, earlier attempts, checksums and what a named file holds.` : ""}${
		customInstructions ? `\n- The user asks for this summary: ${customInstructions}` : ""}`;
	const late = AbortSignal.timeout(300_000), stop = AbortSignal.any([signal, late]);
	try {
		// The model, its login and its thinking are those Pi would use.
		const ask = () => ctx.modelRegistry.streamSimple(model, { messages: [{ role: "user", content: [{ type: "text", text }], timestamp: Date.now() }] }, {
			signal: stop, cacheRetention: "none", sessionId: crypto.randomUUID(),
			...(model.reasoning && thinking !== "off" && { reasoning: thinking as "low" }),
		}).result();
		let answer = await ask();
		// Once more after a passing trouble of the provider: the whole summary takes far longer.
		if (answer.stopReason === "error") {
			await setTimeout(PAUSE, undefined, { signal: stop });
			answer = await ask();
		}
		if (answer.stopReason !== "stop") throw new Error(answer.errorMessage ?? `the answer ended with ${answer.stopReason}`);
		const summary = asked(edit(lines, answer.content.flatMap((c) => (c.type === "text" ? [c.text] : [])).join("\n")), turnPrefixMessages);
		const changed = new Set([...edited, ...written]);
		const details = { readFiles: [...read].filter((path) => !changed.has(path)).sort(), modifiedFiles: [...changed].sort() };
		return { compaction: { summary: summary + files(details), firstKeptEntryId, tokensBefore, usage: answer.usage, details } };
	} catch (error) {
		if (!signal.aborted) ctx.ui.notify(`OMS could not update the summary, so Pi writes it anew: ${late.aborted ? "no answer in five minutes" : (error as Error).message}`, "warning");
		return undefined;
	}
}
