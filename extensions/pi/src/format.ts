// Plain text for the model, the footer and non-TUI modes.
import { stripTerminalSequences } from "@earendil-works/pi-tui";
import { isLive, type Provider, type Run } from "./protocol.ts";

/** Worker text is untrusted: no escape sequence of it may reach the terminal. */
export const clean = (text: string): string =>
	stripTerminalSequences(text)
		.replace(/\t/g, "  ")
		.replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/g, "");

export function seconds(run: Run, now = Date.now() / 1000): number {
	return Math.max(0, Math.round((run.finished_at ?? now) - (run.started_at ?? run.created_at)));
}

export const who = (run: Run): string =>
	[run.provider ?? "unassigned", run.model, run.effort].filter(Boolean).join(" ");

export function line(run: Run): string {
	const note = run.error ? `${run.error.kind}: ${run.error.message}` : isLive(run) ? run.activity : run.summary;
	const first = clean(note ?? "").split("\n", 1)[0] ?? "";
	return `${run.id} ${run.status} ${run.action} ${who(run)} ${seconds(run)}s ${first.slice(0, 160)}`.trimEnd();
}

/** What the main model sees of a finished run. The full report stays in the core. */
export function report(run: Run): string {
	const out = [`[${run.id} · ${run.action} · ${who(run)} · ${run.status} · ${seconds(run)}s]`];
	for (const attempt of run.attempts) {
		out.push(`Tried ${attempt.provider} first: ${attempt.error.kind}: ${attempt.error.message}`);
	}
	if (run.error) out.push(`Error: ${run.error.kind}: ${run.error.message}`);
	if (run.summary) out.push(run.error ? `Partial output:\n${run.summary}` : run.summary);
	if (run.patch) {
		out.push(
			`Changed in an isolated copy: ${run.changed_files.join(", ").replaceAll("\t", " ")}`,
			`Nothing is applied yet. Patch: ${run.patch}`,
		);
		if (run.root) {
			out.push(
				`To adopt it: git -C '${run.root}' apply '${run.patch}'`,
				"If that fails, nothing was changed; merge by hand from the patch.",
			);
		}
	}
	if (run.kept) {
		out.push(`Not in a patch (Git ignores these or they are repositories): ${run.left_out.join(", ")}. Kept in ${run.kept}`);
	} else if (!run.patch && run.action === "delegate" && run.mode === "write" && run.status === "succeeded") {
		// Small models sometimes report an edit they never made.
		out.push("No file was changed, whatever the report says.");
	}
	return clean(out.join("\n"));
}

export function provider(p: Provider, notes = false): string {
	if (!p.program) return `${p.id}: not installed`;
	const login = { ok: "logged in", required: "login required", unknown: "login unknown" }[p.auth];
	const plan = p.plan ? ` (${p.plan})` : "";
	const quota = p.quota
		? `used ${p.quota.windows.map((w) => `${w.id} ${Math.floor(w.used_percent)}%${reset(w.resets_at)}`).join(", ")}`
		: "quota unknown";
	const credits = p.quota ? { disabled: ", credits off", enabled: ", account has credits", unknown: ", credits unknown" }[p.quota.overage] : "";
	const state = { exhausted: ", plan used up", quota_stale: ", reading is old" }[p.state as string] ?? "";
	const text = `${p.id}: ${login}, ${p.billing}${plan}, ${quota}${credits}${state}`;
	return clean(notes ? [text, `  ${p.program} ${p.version ?? ""}${p.account ? ` account #${p.account}` : ""}`, ...p.notes.map((n) => `  ${n}`)].join("\n") : text);
}

function reset(at: number | null): string {
	const left = until(at, Date.now() / 1000);
	return left && ` (resets in${left})`;
}

/** The time left until `at` with a leading space, or nothing when unknown. */
export function until(at: number | null, now: number): string {
	if (!at) return "";
	const minutes = Math.max(0, Math.round((at - now) / 60));
	if (minutes < 60) return ` ${minutes}m`;
	return minutes > 48 * 60 ? ` ${Math.round(minutes / 1440)}d` : ` ${Math.round(minutes / 60)}h`;
}

export const models = (p: Provider): string =>
	[`${p.id}:`, ...p.models.map((m) => `  ${m.id}${m.efforts.length ? ` [${m.efforts.join(" ")}]` : ""}`)].join("\n");

export function footer(live: Run[]): string | undefined {
	const [run] = live;
	if (!run) return undefined;
	const activity = clean(run.activity ?? run.status).slice(0, 48);
	return live.length === 1 ? `oms ${run.provider ?? "…"}: ${activity}` : `oms ${live.length} agents`;
}
