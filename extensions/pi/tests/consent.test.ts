import assert from "node:assert/strict";
import { test } from "node:test";
import { Consent, Questions } from "../src/consent.ts";

type Options = { signal?: AbortSignal; timeout?: number };

/** Pi's dialog: it resolves false when its signal aborts. */
function native() {
	const dialogs: { options: Options; say(yes: boolean): void }[] = [];
	const confirm = (_title: string, _message: string, options: Options) =>
		new Promise<boolean>((say) => {
			options.signal?.addEventListener("abort", () => say(false), { once: true });
			dialogs.push({ options, say });
		});
	return { ctx: { ui: { confirm } } as never, dialogs };
}
const here = { current: () => {} };

test("the first answer wins, once, and a web answer closes only its dialog", async () => {
	const questions = new Questions();
	const { ctx, dialogs } = native();
	const turn = new AbortController();
	for (const yes of [true, false]) {
		const said = questions.ask(ctx, "Keep?", "a note", { ...here, command: yes, signal: turn.signal });
		const q = questions.pending();
		assert.ok(q);
		assert.match(q.id, /^[0-9a-f]{32}$/);
		assert.deepEqual([q.title, q.message, q.command], ["Keep?", "a note", yes]);
		assert.equal(questions.answer("0".repeat(32), yes), false);
		assert.equal(questions.answer(q.id, yes), true);
		assert.equal(questions.answer(q.id, !yes), false);
		assert.equal(await said, yes);
		assert.equal(dialogs.at(-1)?.options.signal?.aborted, true);
		assert.equal(turn.signal.aborted, false);
	}
	// The terminal first: the web answer that follows is late.
	const said = questions.ask(ctx, "Keep?", "a note", here);
	const id = questions.pending()?.id as string;
	dialogs.at(-1)?.say(true);
	assert.equal(await said, true);
	assert.equal(questions.answer(id, false), false);
});

test("cancel, a changed session, the deadline and clear end the offer", async (t) => {
	const questions = new Questions();
	const { ctx, dialogs } = native();
	const turn = new AbortController();
	let gone = false;
	let now = 0;
	t.mock.method(performance, "now", () => now);
	const ends = [
		() => turn.abort(),
		() => void (gone = true),
		() => void (now += 1000),
		() => questions.clear(),
	];
	for (const [at, end] of ends.entries()) {
		gone = false;
		const current = () => {
			if (gone) throw new Error("Session changed");
		};
		const said = questions.ask(ctx, "Keep?", "a note", { current, timeout: 1000, ...(at ? {} : { signal: turn.signal }) });
		const id = questions.pending()?.id as string;
		assert.ok(id);
		end();
		assert.equal(questions.answer(id, true), false);
		assert.equal(questions.pending(), undefined);
		dialogs.at(-1)?.say(false);
		assert.equal(await said, false);
	}
});

test("two open dialogs, or words that cannot be shown whole, are the terminal's alone", async () => {
	const questions = new Questions();
	const { ctx, dialogs } = native();
	const first = questions.ask(ctx, "One?", "a", here);
	const second = questions.ask(ctx, "Two?", "b", here);
	assert.equal(questions.pending(), undefined);
	dialogs[1]?.say(false);
	await second;
	assert.equal(questions.pending(), undefined);
	dialogs[0]?.say(true);
	assert.equal(await first, true);
	for (const message of ["a\tb", "a\u202eb", "x".repeat(5000)]) {
		const said = questions.ask(ctx, "Keep?", message, here);
		assert.equal(questions.pending(), undefined);
		dialogs.at(-1)?.say(true);
		assert.equal(await said, true);
	}
});

test("a confirmed question takes a web answer; without Questions the dialog is as before", async () => {
	const host = { session: () => "s", minutes: async () => 0, withdraw: () => {} };
	const questions = new Questions();
	const { ctx, dialogs } = native();
	for (const [yes, outcome] of [[true, "yes"], [false, "no"]] as const) {
		const said = new Consent(new Map(), host, questions).confirmed(ctx, here.current, "Keep?", "a note");
		await new Promise(setImmediate);
		const q = questions.pending();
		assert.equal(q?.command, false);
		assert.equal(questions.answer(q?.id as string, yes), true);
		assert.equal(await said, outcome);
	}
	const turn = new AbortController();
	const said = new Consent(new Map(), host).confirmed(ctx, here.current, "Keep?", "a note", turn.signal);
	await new Promise(setImmediate);
	assert.equal(dialogs.at(-1)?.options.signal, turn.signal);
	assert.equal(questions.pending(), undefined);
	dialogs.at(-1)?.say(true);
	assert.equal(await said, "yes");
});
