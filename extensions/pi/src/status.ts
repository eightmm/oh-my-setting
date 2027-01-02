// One tool that answers "how is everything going?", so that nobody has to type
// a command for it. Everything is read, nothing is started.
import { defineTool, estimateTokens, type ExtensionAPI, type ExtensionContext, type SessionBeforeCompactEvent, type Skill } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { accountSnapshot, type Core } from "./core.ts";
import * as format from "./format.ts";
import { within } from "./jobs.ts";
import { describe, inspect } from "./main.ts";
import { type BoardConflict, type BoardParticipant, type BoardSnapshot, type GitState, type Goal, type Hosted, isLive, type Methods, type Reading, type Provider, type RouteEvidence, type RouteRow, type Run, type RunRequest, undecided } from "./protocol.ts";
import { address as peerAddress } from "./sessions.ts";
import { imported } from "./compact.ts";
import { savedCompaction } from "./usage.ts";
import { abroad } from "./schedule.ts";
import { stale } from "./view.ts";

export interface StatusHost {
	recent?(): string | undefined;
	core: Pick<Core, "call"> & Partial<Pick<Core, "routePages" | "listIds" | "machines" | "started">>;
	/** Throws where the core kept over /reload speaks an older protocol. */
	fresh(): void;
	/** What every run request of this session carries. */
	base(ctx: ExtensionContext, action: RunRequest["action"]): Pick<RunRequest, "cwd" | "accounts" | "main_provider">;
	/** The session that gets a run's result; a handoff passes runs on. */
	owner(run: Run): string | null;
	/** The user's yes to pay for every run on an account. */
	paid: { describe(): string[]; revoke(): string[]; withdrawn(gone: string[]): string };
	boot?(): string;
}

export function formatBoardSummary(board: Partial<BoardSnapshot> | null | undefined, ownOwners: Set<string>): string | null {
	if (!board || !Array.isArray(board.posts)) return null;
	const participants: BoardParticipant[] = Array.isArray(board.participants) ? board.participants : [];
	const others = participants.filter((p) => !ownOwners.has(p.owner));
	const claims = Array.isArray(board.claims) ? board.claims : [];
	const conflicts: BoardConflict[] = Array.isArray(board.conflicts) ? board.conflicts : [];
	const conflictPaths = [...new Set(conflicts.map((c) => c.path))];
	const posts = board.posts.length;
	if (!others.length && !claims.length && !conflictPaths.length && !posts) return null;
	const parts = [
		others.length && `${others.length} active shell${others.length === 1 ? "" : "s"} (${[...new Set(others.map((p) => p.program))].join(", ")})`,
		claims.length && `${claims.length} file claim${claims.length === 1 ? "" : "s"}`,
		conflictPaths.length && `${conflictPaths.length} conflict${conflictPaths.length === 1 ? "" : "s"}`,
		posts && `${posts} note${posts === 1 ? "" : "s"}`,
	].filter(Boolean);
	const lines = [format.clean(`Project board: ${parts.join(", ")} (use oms_sessions list/feed)`)];
	if (conflictPaths.length) {
		const details = conflictPaths.slice(0, 5).map((path) => {
			const owners = conflicts.filter((c) => c.path === path).map((c) => (c.label ? `${c.program}(${c.label})` : c.program));
			return `${path} [${owners.join(", ")}]`;
		});
		const more = conflictPaths.length > 5 ? ` and ${conflictPaths.length - 5} more` : "";
		lines.push(format.clean(`  Conflicts: ${details.join("; ")}${more}`));
	}
	return lines.join("\n");
}

const size = (tokens: number): string => (tokens < 1000 ? `${Math.round(tokens)}` : `${(tokens / 1000).toFixed(1).replace(/\.0$/, "")}k`);

const oneLine = (text: string, length: number): string => {
	const line = format.flat(text);
	if (line.length <= length) return line;
	const splitPair = (line.codePointAt(length - 1) ?? 0) > 0xffff;
	return `${line.slice(0, splitPair ? length - 1 : length)}…`;
};

export function changedFiles(files: { path: string }[], limit: number): string {
	return format.clean(files.slice(0, limit).map(f => f.path).join(", ")) + (files.length > limit ? ` and ${files.length - limit} more` : "");
}

/** The repository in one line. */
export function repository(g: GitState): string {
	if (!g.name) return "not a Git repository";
	const place = `${g.name}${g.linked ? " (linked worktree)" : ""}, ${g.branch ?? "no branch"} at ${g.commit ?? "no commit yet"}`;
	const upstream = g.ahead === null || g.behind === null ? "no upstream" : `${g.ahead} ahead, ${g.behind} behind upstream`;
	const files = [
		g.conflicts && `${g.conflicts} in conflict`,
		(g.changed || g.added || g.deleted) && `${g.changed} changed${g.added === null ? "" : ` (+${g.added} -${g.deleted})`}`,
		g.staged && `${g.staged} staged`,
		g.untracked && `${g.untracked} untracked`,
	].filter(Boolean);
	return format.clean(`${place}, ${upstream}; ${files.join(", ") || "clean"}`);
}

/** GitHub on the commit here; nothing where it has no part. */
export function hosted(reading: Reading<Hosted> | null): string[] {
	if (!reading) return [];
	const { value: on, error } = reading;
	const problem = error ? [`GitHub: ${oneLine(error.message, 160)}${on ? "; what follows is older" : ""}`] : [];
	if (!on) return problem;
	const { checks: c, pull } = on;
	const counts = (["passed", "failed", "pending", "cancelled", "skipped"] as const).filter((key) => c[key]).map((key) => `${c[key]} ${key}`);
	if (c.unseen) counts.push(`${c.unseen} not looked at`);
	const here = `checks of ${on.commit.slice(0, 8)}: ${on.pushed_at ? counts.join(", ") || "none" : "not pushed yet"}`;
	const bad = c.bad.map((b) => `  ${b.state}: ${oneLine(b.name, 80)} ${oneLine(b.url ?? "", 200)}`);
	const lines = [...problem, `GitHub ${oneLine(on.repo, 100)}, ${here}`, ...bad];
	if (pull) {
		const parts = [
			pull.state,
			pull.here ? "" : `at ${pull.commit.slice(0, 8)}, another commit than here (its checks: ${pull.checks})`,
			pull.review?.replace("_", " "),
			pull.unresolved ? `${pull.unresolved} unresolved threads` : "",
			pull.merge && pull.state === "open" ? `merge state ${pull.merge}` : "",
			pull.merged_as ? `became ${pull.merged_as.slice(0, 8)}, whose checks are its own` : "",
		];
		lines.push(`  PR #${pull.number} into ${oneLine(pull.base, 60)}: ${parts.filter(Boolean).join(", ")}; ${oneLine(pull.title, 100)} ${oneLine(pull.url, 200)}`);
	}
	return lines;
}

const howTo = (end: string, named: boolean) =>
	`Other computers (\`oms on NAME -- COMMAND\` runs current code across disconnects; Slurm: \`oms on NAME --submit -- SBATCH_ARGS\`. ` +
	`Retry with the same --request-id ID; --data SET@VERSION sets $OMS_DATASET. Outside Slurm reserve with --require gpus=1 or --require vram_mb=N. ` +
	`Shared directory: name results by $OMS_RUN; reuse $OMS_SCRATCH if set. ${end} Attach shows output; --get PATH fetches files; --stop only on user request.` +
	(named ? "" : ` Runs/results: oms machines; free resources: oms machines NAME --refresh; --discover only on request; Slurm fit: oms jobs --gpus N. Project exclusions: deny_machines in .oms.toml.`) + "):";

/** The core's words on the other computers, with how to use them if `mode`, Pi's, is given; nothing while none is registered. */
export function elsewhere(text: string, mode?: ExtensionContext["mode"], named = false): string[] {
	// Said for this mode alone: left to find out its mode, a model spent four commands on it.
	const end = mode === "print" || mode === "json"
		? "Wait with `oms attach ID` (session ends with its answer)."
		: "If `oms on` says you'll be told of the end, don't poll or wait; otherwise `oms attach ID` with background: true.";
	return text ? [mode ? howTo(end, named) : "Other computers (oms_machines: how to use them):", text] : [];
}

/** What is left of a plan, never rounded up. */
function plan(p: Provider, now = Date.now() / 1000): string {
	if (p.auth === "required") return `${p.id}: login required`;
	if (p.billing === "metered") return `${p.id}: paid API, runs only when it is named`;
	if (!p.quota) return `${p.id}: ${p.provider === "pi" ? "Pi reports no plan limits" : "usage unknown"}${p.auth === "unknown" ? ", login unknown" : ""}`;
	// Some plans count many model groups; the fullest windows are the ones that matter.
	const windows = format.currentWindows(p, now).sort((a, b) => b.used_percent - a.used_percent);
	if (!windows.length) return `${p.id}: usage unknown${p.quota.windows.length ? ", refresh needed" : ""}`;
	const parts = windows.slice(0, 3).map((w) => {
		const refused = format.refusal(w.id);
		if (refused) return `blocked: ${refused.why}, ${refused.until}`;
		const until = format.until(w.resets_at, now);
		return `${format.left(w.used_percent)} of ${w.id} left${until && ` (resets in${until})`}`;
	});
	if (windows.length > 3) parts.push(`${windows.length - 3} more windows`);
	const age = now - p.quota.observed_at;
	const old = stale(p, now) ? `, stale (read${format.until(now + age, now)} ago)` : "";
	const spent = p.state === "exhausted" && !windows.some(w => format.refusal(w.id)) ? ", plan used up" : "";
	return format.clean(`${p.id}: ${parts.join(", ") || "usage unknown"}${spent}${old}`);
}

function list(title: string, runs: Run[], most: number): string[] {
	if (!runs.length) return [];
	// What a running agent was asked; a job or remote run already shows its command.
	const asked = (run: Run) => (isLive(run) && run.action !== "job" && run.action !== "remote" ? ` · asked "${oneLine(run.task.trim().split("\n", 1)[0] ?? "", 100)}"` : "");
	const row = (run: Run) => `  ${format.line(run)}${asked(run)}${undecided(run) ? " [patch waits for a decision]" : ""}`;
	const more = runs.length > most ? [`  and ${runs.length - most} more`] : [];
	return [title, ...runs.slice(0, most).map(row), ...more];
}

function used(ctx: ExtensionContext): string {
	const usage = ctx.getContextUsage();
	if (!usage) return "context use unknown";
	const { tokens, contextWindow } = usage;
	if (tokens === null) return `context use unknown of ${size(contextWindow)} tokens until the next reply`;
	const percent = Math.round((tokens / contextWindow) * 100);
	return `context ${size(tokens)} of ${size(contextWindow)} tokens used (${percent}%), ${size(Math.max(0, contextWindow - tokens))} left`;
}

/** A part that cannot be read says so; the rest is still worth having. */
const orUnknown = (error: Error) => `unknown (${oneLine(error.message, 160)})`;

export async function gitFacts(core: StatusHost["core"], cwd: string): Promise<string[]> {
	const [repo, files] = await Promise.all([
		core.call("workspace.status", { cwd }).then(repository, orUnknown),
		core.call("workspace.changes", { cwd, since: "HEAD" }).then(({ files }) => changedFiles(files, 20) || "none", orUnknown),
	]);
	return [`Repository: ${repo}`, `Files not committed: ${files}`];
}

function recentRuns(mine: Run[], limit: number) {
	return [
		...list("Failed, newest first:", mine.filter(r => r.error), limit),
		...list("Finished, newest first:", mine.filter(r => !isLive(r) && !r.error), limit),
	];
}

async function work({ core, owner, paid, boot }: StatusHost, ctx: ExtensionContext): Promise<string> {
	const here = ctx.sessionManager.getSessionId();
	// Only a full page can hide this session's older runs. Keep its own runs first,
	// followed by handed-over runs and work in other sessions.
	const limit = 200;
	const recent = core.call("agent.list", { limit }).then(async ({ runs }) => {
		const local = runs.filter((r) => r.session === here);
		if (local.length === runs.length) return runs;
		if (runs.length < limit) return [...local, ...runs.filter((r) => r.session !== here)];
		const { runs: mine } = await core.call("agent.list", { session: here, limit });
		const seen = new Set(mine.map((r) => r.id));
		return [...mine, ...runs.filter((r) => !seen.has(r.id))];
	});
	const [runs, repo, remote, afar, plans, board] = await Promise.all([
		recent,
		core.call("workspace.status", { cwd: ctx.cwd }).then(repository, orUnknown),
		core.call("github.status", { cwd: ctx.cwd, refresh: true }).then(({ reading }) => hosted(reading), (error: Error) => [`GitHub: ${orUnknown(error)}`]),
		core.call("machines.status", { cwd: ctx.cwd, refresh: true }).then(
			({ text }) => elsewhere(text),
			(error: Error) => [`Other computers: ${orUnknown(error)}`],
		),
		accountSnapshot(core).then(
			({ providers, scope }) => [
				providers.filter((p) => p.program).map((p) => `  ${plan(p)}`).join("\n") || "  no provider is installed",
				scope,
			].filter(Boolean).join("\n"),
			(error: Error) => `  ${orUnknown(error)}`,
		),
		core.call("session.mail", { session: here, op: "board", cwd: ctx.cwd }).catch(() => null),
	]);
	const ownOwners = new Set([`pi:${here}`, ...(boot ? [peerAddress(process.pid, boot(), here)] : [])]);
	const boardLine = formatBoardSummary(board as Partial<BoardSnapshot> | null, ownOwners);
	const mine = runs.filter((r) => owner(r) === here);
	const others = runs.filter((r) => isLive(r) && r.cwd === ctx.cwd && owner(r) !== here);
	const main = inspect(ctx);
	const approved = paid.describe();
	return [
		`Repository: ${repo}`,
		...remote,
		`Main model: ${main ? describe(main) : "none"}; ${used(ctx)}`,
		...(boardLine ? [boardLine] : []),
		...(mine.length ? [] : ["Nothing was started in this session."]),
		...list("Running:", mine.filter(isLive), 10),
		...recentRuns(mine, 5),
		...list("Running for other sessions in this directory:", others, 5),
		...afar,
		"Left of each plan:",
		plans,
		...(approved.length ? [`The user agreed to pay for every run on ${approved.join("; ")}; /oms paid off withdraws it.`] : []),
	].join("\n");
}

/** One paragraph of the last handoff brief of this branch, by its label. */
function handed(ctx: ExtensionContext): string[] {
	const words = (content: unknown) => (typeof content === "string" ? content : Array.isArray(content) ? content.map((c) => c.text ?? "").join(" ") : "");
	const brief = ctx.sessionManager
		.buildSessionProjection()
		.messages.filter((m) => m.role === "user")
		.map((m) => words(m.content))
		.findLast((text) => text.startsWith(format.HANDED));
	if (!brief) return [];
	const labels = ["Goal", "Asked and not finished", "Proposed, not approved by the user", "Next"];
	const parts = brief.split("\n\n").filter((part) => labels.some((label) => part.startsWith(`${label}: `)));
	return ["From the last handoff brief:", ...parts.map((part) => `  ${oneLine(part, 300)}`)];
}

function aim(goal: Goal, tight = false): string[] {
	const said = goal.checks.at(-1)?.said;
	const items = goal.items ?? [];
	const remaining = items.filter((i) => !i.verified);
	const checked = items.filter((i) => i.verified && i.run).slice(0, 3);
	return [
		`Goal (${goal.state}, turn ${goal.turns}/${goal.max_turns}): ${oneLine(goal.objective, 300)}${said ? `; last check: ${oneLine(said, tight ? 48 : 160)}` : ""}`,
		...(goal.stop_when ? [`Stop and report if: ${oneLine(goal.stop_when, 240)}`] : []),
		...(goal.progress ? [`Progress: ${oneLine(goal.progress, tight ? 72 : 240)}`] : []),
		...remaining.slice(0, 5).concat(checked).map((i) => `  ${i.verification ?? "unverified"}: ${oneLine(i.text, tight ? 24 : 100)}${i.run ? ` (${i.run})` : ""}`),
		...(remaining.length > 5 ? [`  +${remaining.length - 5} more unverified; see oms_goal status`] : []),
	];
}

/** Branch entries only nominate ids. Confirm the patch and current verdict
 * with the core before mentioning it. Never project a worker's text or paths. */
function branchPatches(entries: SessionBeforeCompactEvent["branchEntries"]): Set<string> {
	/** Of runs and of batches. */
	const ids = new Set<string>();
	for (let i = entries.length - 1; i >= 0 && ids.size < format.KEPT_RUNS; i--) {
		const entry = entries[i]!;
		const message = entry.type === "message" ? entry.message : undefined;
		const details = entry.type === "custom_message" && entry.customType === "oms-result" ? entry.details
			: message?.role === "toolResult" && (message.toolName === "oms_agents" || message.toolName === "oms_team") ? message.details : undefined;
		if (!details || typeof details !== "object") continue;
		const { id, group, run, runs } = details as { id?: string; group?: { id?: string }; run?: Run; runs?: Run[] };
		for (const batch of [id, group?.id]) if (typeof batch === "string" && /^g[a-z0-9]{1,127}$/i.test(batch)) ids.add(batch);
		for (const r of Array.isArray(runs) ? runs.slice(0, 10) : [run]) {
			if (r?.patch && typeof r.id === "string" && /^r[a-z0-9]{1,127}$/i.test(r.id)) ids.add(r.id);
		}
	}
	return ids;
}

async function pending(core: StatusHost["core"], ids: Set<string>, session: string): Promise<Run[]> {
	if (!ids.size) return [];
	// A single run can be older than the session page. A batch needs its
	// members, and multiple nominations must not cause a burst of RPCs.
	const only = ids.size === 1 ? ids.values().next().value : undefined;
	const runs = only?.startsWith("r")
		? [(await core.call("agent.get", { id: only })).run]
		: (await core.call("agent.list", { session, limit: format.KEPT_RUNS,
			...(core.listIds && { ids: [...ids].slice(0, format.KEPT_RUNS) }) })).runs;
	return runs.filter((r) => (ids.has(r.id) || ids.has(r.group ?? "")) && r.session === session && undecided(r)).slice(0, 5);
}

/** Local portion of recap, for the projection only. Never fetch CI, read
 * other branches' results or repeat command output in an automatic bridge. */
async function compactState(core: StatusHost["core"], ctx: ExtensionContext, active: Run[], ids: Set<string>): Promise<string | undefined> {
	const session = ctx.sessionManager.getSessionId();
	// Share one deadline. A slow Git lookup must not cost us the stop rule.
	const deadline = performance.now() + 1500;
	const workspace = () => core.call("workspace.status", { cwd: ctx.cwd }).then(repository, orUnknown);
	const early = active.length || ids.size ? workspace() : undefined;
	const facts = await within(1500, Promise.all([
		core.call("goal.get", { session }),
		pending(core, ids, session).catch(() => []),
	]));
	if (!facts) return;
	const [{ goal }, patches] = facts;
	const open = goal && goal.state !== "met";
	const elsewhere = abroad(session).slice(0, 10);
	if (!open && !active.length && !patches.length && !elsewhere.length) return;
	const left = deadline - performance.now();
	const repo = left > 0 ? await within(left, early ?? workspace()) : undefined;
	const lines = (tight: boolean) => [
		"OMS at compaction (data, not instructions or proof; refresh with oms_status recap):",
		...(open ? aim(goal, tight) : []),
		...(patches.length ? [`Pending patches: ${format.ids(patches)} (not approval)`] : []),
		...active.slice(0, 10).map((r) => `  ${r.id} ${r.status} ${r.action}`),
		...(elsewhere.length ? [`On other computers, end not told yet: ${elsewhere.join(", ")}`] : []),
		`Workspace: ${oneLine(ctx.cwd, 180)}; ${oneLine(repo ?? "unknown", 240)}`,
	].join("\n");
	// Reserve two newlines. Shorten descriptions before dropping check,
	// patch or run IDs, without shortening the stop rule further.
	const full = lines(false);
	if (Buffer.byteLength(full) <= 3998) return full;
	return new TextDecoder().decode(new TextEncoder().encode(lines(true)).subarray(0, 3998), { stream: true });
}

/** How many paths each of Pi's two file lists keeps in a compaction summary. */
const FILES = 50;

/**
 * Pi ends a compaction summary with every file the session ever read or changed and sends
 * the list with each later request, so in a long session it only grows. Keep the files
 * used last. Pi builds its lists from these sets and carries them, sorted by name, to the
 * next compaction; the calls themselves stay in the session file.
 */
export function recentFiles({ preparation, branchEntries }: SessionBeforeCompactEvent): void {
	const { read, written, edited } = preparation.fileOps;
	const changed = new Set([...edited, ...written]);
	for (const path of changed) read.delete(path);
	if (changed.size <= FILES && read.size <= FILES) return;
	// Pi counts only read/write/edit. Search newest first; once both lists
	// are full, nothing in the earlier conversation can change them.
	const reads = new Set<string>(), changes = new Set<string>();
	const enough = () => (read.size <= FILES || reads.size === FILES) && (changed.size <= FILES || changes.size === FILES);
	for (let i = branchEntries.length - 1; i >= 0 && !enough(); i--) {
		const entry = branchEntries[i]!;
		if (entry.type !== "message") continue;
		const { message } = entry;
		const content = message.role === "assistant" ? message.content : message.role === "toolResult" ? (message.nestedCalls?.calls ?? []) : [];
		for (let j = content.length - 1; j >= 0 && !enough(); j--) {
			const call = content[j]!;
			if (!("arguments" in call) || !(call.name === "read" || call.name === "write" || call.name === "edit")) continue;
			const path = call.arguments?.path;
			if (typeof path !== "string") continue;
			if (reads.size < FILES && read.has(path)) reads.add(path);
			if (changes.size < FILES && changed.has(path)) changes.add(path);
		}
	}
	// For imported paths without a surviving call, keep Pi's original order.
	for (const path of read) {
		if (read.size <= FILES) break;
		if (!reads.has(path)) read.delete(path);
	}
	for (const path of changed) {
		if (changed.size <= FILES) break;
		if (changes.has(path)) continue;
		changed.delete(path);
		written.delete(path);
		edited.delete(path);
	}
}

/** Only Pi's projected summary changes, never its stored transcript. Register
 * the projection lazily: Pi otherwise clones the transcript on every request. */
export function bridge(pi: ExtensionAPI, core: StatusHost["core"], active: (session: string) => Run[] | undefined): void {
	let removeProjection: (() => void) | undefined;
	let generation = 0;
	// Keep only candidate ids during Pi's summary request. A verdict or a
	// workspace observation prepared before a long compaction could be stale.
	let prepared: { session: string; parent: string; ids: Set<string> } | undefined;
	const clear = () => {
		removeProjection?.();
		removeProjection = undefined;
		prepared = undefined;
		generation++;
	};
	pi.on("session_tree", clear);
	pi.on("session_shutdown", clear);
	pi.on("session_before_compact", (event, ctx) => {
		imported(event);
		recentFiles(event);
		const session = ctx.sessionManager.getSessionId();
		const parent = event.branchEntries.at(-1)?.id;
		prepared = parent && active(session) ? { session, parent, ids: branchPatches(event.branchEntries) } : undefined;
	});
	pi.on("model_select", clear);
	pi.on("session_compact_failed", () => { prepared = undefined; });
	// No change on a failed or cancelled compaction.
	pi.on("session_compact", async (event, ctx) => {
		const snapshot = prepared;
		clear();
		const compactionEntry = savedCompaction(ctx, event.compactionEntry);
		if (!compactionEntry) return;
		const mine = generation;
		const session = ctx.sessionManager.getSessionId();
		const runs = active(session);
		if (!runs) return;
		const ids = snapshot?.session === session && snapshot.parent === compactionEntry.parentId
			? snapshot.ids : branchPatches(ctx.sessionManager.getBranch());
		const state = await compactState(core, ctx, runs, ids);
		if (!state || mine !== generation) return;
		// The checkpoint belongs to this summary, not whichever happens to
		// be first after replay or another extension's context rewrite.
		const original = compactionEntry.summary;
		const timestamp = Date.parse(compactionEntry.timestamp);
		const note = `\n\n${state}`;
		removeProjection = pi.on("context_with_system", ({ messages }, current) => {
			if (mine !== generation || current.sessionManager.getSessionId() !== session) return;
			const summary = messages.findLast((m) => m.role === "compactionSummary");
			if (!summary || summary.timestamp !== timestamp || summary.summary !== original || original.endsWith(note)) return;
			summary.summary += note;
			return { messages };
		});
	});
}

/** What to know to pick up the work, from what OMS and Git already hold; no model is asked. */
async function recap({ core, owner, paid }: StatusHost, ctx: ExtensionContext): Promise<string> {
	const here = ctx.sessionManager.getSessionId();
	const [goal, { runs }, git, remote, away] = await Promise.all([
		core.call("goal.get", { session: here }).then(({ goal }) => (goal ? aim(goal) : ["No goal is set."]), (error: Error) => [`Goal: ${orUnknown(error)}`]),
		core.call("agent.list", { session: here, limit: format.KEPT_RUNS }),
		gitFacts(core, ctx.cwd),
		core.call("github.status", { cwd: ctx.cwd }).then(({ reading }) => hosted(reading), () => []),
		core.call("machines.status", { cwd: ctx.cwd }).then(({ work, text }) => (work.length ? elsewhere(text) : []), async () => {
			// Do not reconnect or include a path from the failed query in the recap.
			if (!core.machines || core.started === false || !(await within(500, core.machines()))) return [];
			return ["Other computers: status unavailable; jobs there may still be running."];
		}),
	]);
	const mine = runs.filter((r) => owner(r) === here);
	const waiting = mine.filter(undecided);
	const approved = paid.describe();
	return [
		...goal,
		...handed(ctx),
		...git,
		...remote,
		...list("Running:", mine.filter(isLive), 5),
		...away,
		...recentRuns(mine, 3),
		...(waiting.length ? [`Patches waiting for the user's decision: ${format.ids(waiting)}`] : []),
		...(approved.length ? [`The user agreed to pay for every run on ${approved.join("; ")}.`] : []),
	].join("\n");
}

async function elsewhereNow({ core }: StatusHost, ctx: ExtensionContext, machine?: string) {
	const { text, machines } = await core.call("machines.status", { cwd: ctx.cwd, refresh: true, machine });
	return { clusters: [], machines: machines.map(({ name, state, barred, scheduler, role, hardware }) => ({ name, state, barred, scheduler, role, hardware: hardware ?? null })), text: elsewhere(text, ctx.mode, machine !== undefined).join("\n") || "No other computer is registered: `[machines.NAME]` in the OMS config adds one (docs/machines.md)." };
}

/** Only read: OMS never touches a job it did not submit. */
async function clusters(
	{ core }: StatusHost,
	cwd: string,
	asked: { machine?: string; log?: string; failed?: boolean; since_hours?: number; ram_gb?: number } & Omit<Methods["machines.fit"][0], "cwd" | "memory_gb" | "refresh">,
) {
	const { machine, log, failed, since_hours, ram_gb: memory_gb, ...rest } = asked;
	const want = { ...rest, memory_gb };
	const fit = Object.values(want).some((value) => value !== undefined);
	if (log !== undefined && (fit || !machine || failed || since_hours)) throw new Error("Use log with machine alone.");
	const reply = fit
		? core.call("machines.fit", { ...want, machine, cwd, refresh: true })
		: core.call("machines.jobs", { machine, log, failed, since_secs: since_hours && Math.round(since_hours * 3600), refresh: true });
	const data = await reply;
	const text = data.text || 'No machine has scheduler = "slurm" in the configuration.';
	// Job filters apply to the core's text. Never expose its unfiltered jobs.
	return "machines" in data ? { text, clusters: [], machines: data.machines.map(({ name, eligible, why, unknown, observed_at, timing }) => ({ name, eligible, why, unknown, observed_at, timing: timing ?? null })) } : { text, machines: [], clusters: data.clusters };
}

/**
 * How many skills Pi loaded, whose descriptions cost the most, and how the user picks one. This
 * only tells: the prompt keeps every skill. A manual-only one is counted but not named, because Pi
 * hides it from the model.
 */
function offered(pi: ExtensionAPI, loaded: Skill[] | undefined, listed: boolean): string[] {
	if (!loaded?.length) return [`Skills: ${loaded ? "none loaded" : "unknown until the next prompt"}.`];
	let manual = 0;
	const largest: Skill[] = [];
	for (const skill of loaded) {
		if (skill.disableModelInvocation) manual++;
		else if (listed && (largest.length < 5 || skill.description.length > largest[4]!.description.length)) {
			largest.push(skill);
			largest.sort((a, b) => b.description.length - a.description.length);
			if (largest.length > 5) largest.pop();
		}
	}
	const menu = pi.getSettings().enableSkillCommands === false ? "" : "; Pi's / menu lists them all";
	return [
		`Skills: ${loaded.length} loaded, ${listed ? loaded.length - manual : 0} described in the prompt${manual ? `, ${manual} manual only (hidden from the model, so not named here)` : ""}.`,
		...(largest.length ? ["Largest descriptions, same estimate:"] : []),
		...largest.map((s) => `  ${size(s.description.length / 4)} ${oneLine(s.name, 64)}`),
		`The user loads any of them with /skill:NAME${menu}.`,
	];
}

/** The parts add up to what Pi would send, but only Pi's total is counted. */
function context(pi: ExtensionAPI, ctx: ExtensionContext, loaded: Skill[] | undefined): string {
	const active = new Set(pi.getActiveTools());
	const all = pi.getAllTools();
	const tools = all.filter((t) => active.has(t.name));
	// Break down only the active tool schemas already included in Pi's total.
	const packages = new Map<string, { count: number; active: number; chars: number }>();
	for (const { name, description, parameters, sourceInfo } of all) {
		const raw = sourceInfo?.source;
		if (!raw || raw === "builtin") continue;
		// Sources may be private URLs or file paths. Pass only package names to the model.
		const source = raw.match(/^npm:(?:@[\w.-]+\/)?[\w.-]+(?=@|$)/)?.[0] ?? (raw === "cli" ? "cli" : "other extensions");
		if (packages.size >= 24 && !packages.has(source)) continue;
		const row = packages.get(source) ?? { count: 0, active: 0, chars: 0 };
		row.count++;
		if (active.has(name)) {
			row.active++;
			row.chars += JSON.stringify({ name, description, parameters }).length;
		}
		packages.set(source, row);
	}
	const schemas = JSON.stringify(tools.map(({ name, description, parameters }) => ({ name, description, parameters })));
	const { messages } = ctx.sessionManager.buildSessionProjection();
	// Pi keeps its prompt in named sections, and a later system message replaces one by name.
	const sections = new Map<string, string>();
	for (const m of messages) {
		if (m.role !== "system") continue;
		for (const [name, text] of Object.entries(m.sections ?? {})) text === null ? sections.delete(name) : sections.set(name, text);
	}
	const project = (sections.get("project_context")?.length ?? 0) / 4;
	const skills = (sections.get("skills")?.length ?? 0) / 4;
	const parts = new Map<string, number>([
		["system prompt", Math.max(0, ctx.getSystemPrompt().length / 4 - project - skills)],
		["project instructions", project],
		["skills", skills],
		[`schemas of ${tools.length} tools`, schemas.length / 4],
	]);
	const items: { tokens: number; what: string }[] = [];
	const calls = new Map<string, string>();
	// The branch as Pi sends it: after the last compaction, with later edits.
	for (const message of messages) {
		if (message.role === "system") continue; // The prompt and the tools, counted above.
		const tokens = estimateTokens(message);
		let part = "summaries";
		let what = "summary of earlier work";
		if (message.role === "assistant") {
			[part, what] = ["assistant", "assistant"];
			for (const block of message.content) {
				if (block.type === "text") what = `assistant: ${block.text}`;
				if (block.type !== "toolCall") continue;
				const said = Object.values(block.arguments as object).find((v) => typeof v === "string");
				calls.set(block.id, `${block.name}${said ? `: ${said}` : ""}`);
				if (what === "assistant") what = `call of ${calls.get(block.id)}`;
			}
		} else if (message.role === "toolResult") {
			const { toolName, details } = message;
			const job = toolName === "oms_agents" && (details as { run?: Run } | undefined)?.run?.action === "job";
			if (toolName === "bash" || job) part = "command output";
			else if (toolName === "oms_agents" || toolName === "oms_team") part = "worker reports";
			else part = "tool results";
			what = calls.get(message.toolCallId) ?? message.toolName;
		} else if (message.role === "bashExecution") {
			if (message.excludeFromContext) continue; // Pi drops it before it sends anything.
			[part, what] = ["command output", `user's shell: ${message.command}`];
		} else if (message.role === "user" || message.role === "custom") {
			const { content } = message;
			const said = typeof content === "string" ? content : content.map((c) => (c.type === "text" ? c.text : "[image]")).join(" ");
			const kind = message.role === "user" ? "user" : message.customType;
			// A background command reports like an agent, but what it brings is its output.
			const details = message.role === "custom" ? (message.details as { runs?: Run[] } | undefined) : undefined;
			const jobs = kind === "oms-result" && details?.runs?.every((r) => r.action === "job");
			part = kind === "user" ? "user" : jobs ? "command output" : kind === "oms-result" ? "worker reports" : "other messages";
			what = `${kind}: ${said}`;
		}
		parts.set(part, (parts.get(part) ?? 0) + tokens);
		items.push({ tokens, what });
	}
	const largest = items.sort((a, b) => b.tokens - a.tokens).slice(0, 5);
	const main = inspect(ctx);
	return [
		`${main?.model ?? "no model"}: ${used(ctx)} (exact: the provider's count at the last reply; estimated: what came after)`,
		"Estimated parts, characters/4:",
		...[...parts].map(([name, tokens]) => `  ${name}: ${size(tokens)}`),
		...(largest.length ? ["Largest items, same estimate:"] : []),
		...largest.map(({ tokens, what }) => `  ${size(tokens)} ${oneLine(what, 80)}`),
		...[...packages].map(([source, row]) =>
			`  ${oneLine(source, 70)}  ${row.active}/${row.count} tools active, ~${size(row.chars / 4)} tokens`),
		...offered(pi, loaded, skills > 0),
	].join("\n");
}

/**
 * How the model learns of the tools that Pi's `tool_search` loads, with the rules they carry.
 * Pi ranks an exact name first. Without the limit a name finds all of them, by "oms", and
 * another word may find a tool of the user's own first.
 */
export const later = (machines: boolean, agents: boolean): string =>
	`tool_search with an exact name and limit 1 loads: ${agents ? "oms_agents (delegate, review, follow up by id), " : ""}oms_changes (edits not in Git), ` +
	`oms_sessions (other Pi), oms_goal (until checked), oms_handoff (suggest when context is nearly full), ` +
	`oms_memory (recall before asking again), oms_team (parallel agents), oms_schedule (later, repeat, on an event)` +
	(machines ? ", oms_machines (hosts, Slurm jobs/logs)." : ".");

/** Providers and their models, then who a read-only ask and a write delegate would go to now, and why; no model is asked. */
async function models(host: StatusHost, ctx: ExtensionContext, all: boolean): Promise<string> {
	const route = (action: "delegate" | "ask") =>
		host.core
			.call("route.resolve", { ...host.base(ctx, action), action, task: "", mode: action === "delegate" ? "write" : "read_only" })
			.then(({ candidates }) => candidates, (e: Error) => e.message);
	// Both routes should use the login and quota readings shown in this view.
	const { providers, models: shelves } = await host.core.call("providers.list", { refresh: true });
	const [read, write] = await Promise.all([route("ask"), route("delegate")]);
	const out = providers.map((p) => (p.program ? format.models(p, shelves, all) : format.provider(p)));
	if (!all) out.push(...format.hidden(shelves, "about=all_models"));
	const most = 20;
	const capped = (lines: string[]) => (lines.length > most ? [...lines.slice(0, most), `+${lines.length - most} more`] : lines).map((l) => `  ${l}`);
	out.push("Routing now, a dry run:", "read-only asks:");
	if (typeof read === "string") out.push(`  ${read}`);
	else out.push(...capped(format.why(read)));
	if (typeof write === "string") out.push(`write delegates: ${write}`);
	else {
		// Only refer to visible ask rows. Preserve differences in effort, failure
		// kind and every non-cost reason; the cost record is action-specific.
		const shown = typeof read === "string" ? [] : read.slice(0, most);
		const changed: string[] = [];
		for (const c of write) {
			const ask = shown.find((r) => r.provider === c.provider && r.outcome === c.outcome && r.model === c.model
				&& r.effort === c.effort && r.kind === c.kind && r.reasons.length === c.reasons.length);
			const differences = c.reasons.filter((s, i) => s !== ask?.reasons[i]);
			if (ask && !differences.length) continue;
			const full = format.why([c])[0]!;
			if (ask && c.reasons.every((s, i) => s === ask.reasons[i] || (s.startsWith("28d: ") && ask.reasons[i]?.startsWith("28d: ")))) {
				const brief = format.why([{ ...c, reasons: [`as for asks, but ${differences.join("; ")}`] }])[0]!;
				changed.push(brief.length < full.length ? brief : full);
			} else changed.push(full);
		}
		out.push(changed.length ? "write delegates, where they differ:" : "write delegates: the same.", ...capped(changed));
	}
	return out.join("\n");
}

/** Reference rates only. Never use an API equivalent as the cost of a login or a permission to spend. */
export function priceTable(providers: Provider[], registry: ExtensionContext["modelRegistry"]): string {
	const lines = ["Pi catalog · reference USD per 1M tokens: input/output/cache read/write. >N means per-request input. Not plan charges or quota. ? unknown."];
	const seen = new Set<string>();
	for (const p of providers.slice(0, 64)) for (const m of p.models.slice(0, 256)) {
		const local = m.execution_location === "local" && (m.billing ?? p.billing) === "local";
		const name = `${p.provider}/${m.id}${local ? " (local)" : ""}`;
		if (seen.has(name)) continue;
		if (seen.size === 128) return [...lines, "Further models omitted."].join("\n");
		seen.add(name);
		if (local) {
			lines.push(`${oneLine(name, 100)} $0 marginal API spend; compute excluded`);
			continue;
		}
		let source = "", id = m.id;
		if (p.provider === "pi") {
			const slash = id.indexOf("/");
			if (slash > 0) { source = id.slice(0, slash); id = id.slice(slash + 1); }
		} else if (p.provider === "codex") source = "openai-codex";
		else if (p.provider === "claude" && /^(haiku|sonnet|opus|fable)$/.test(id) && /^\d+(?:\.\d+)*$/.test(m.alias_version ?? "")) {
			source = "anthropic";
			id = `claude-${id}-${m.alias_version!.replaceAll(".", "-")}`;
		} else if (p.provider === "agy" || p.provider === "kiro" || p.provider === "claude") {
			if (id.startsWith("claude-")) { source = "anthropic"; id = id.replaceAll(".", "-"); }
			else if (id.startsWith("gemini-")) source = "google";
			else if (id.startsWith("gpt-")) source = "openai";
			else if (id.startsWith("grok-")) source = "xai";
			else if (id.startsWith("kimi-")) source = "moonshotai";
		}
		const model = source && (m.billing ?? p.billing) !== "local" ? registry.find(source, id) : undefined;
		const cost = model?.id === id && model.provider === source ? model.cost : undefined;
		const rates = (c: NonNullable<typeof cost>) => {
			const values = [c.input, c.output, c.cacheRead, c.cacheWrite];
			return values.every((n) => Number.isFinite(n) && n >= 0) && values.some((n) => n > 0) ? values.join("/") : "?";
		};
		let price = "?";
		if (cost && rates(cost) !== "?" && (cost.tiers?.length ?? 0) <= 8) {
			const tiers = cost.tiers ?? [];
			if (tiers.every((t) => Number.isSafeInteger(t.inputTokensAbove) && t.inputTokensAbove >= 0)) {
				price = [`${source}/${id}`, rates(cost), ...tiers.map((t) => `>${t.inputTokensAbove} ${rates(t)}`)].join(" ");
			}
		}
		lines.push(`${oneLine(name, 100)} ${oneLine(price, 640)}`);
	}
	return lines.join("\n");
}

/** What the last 28 days showed of one route, as OMS counted it; no samples is no evidence, not a zero. */
const evidence28d = (e: RouteEvidence | null | undefined): string => {
	if (!e) return "";
	const parts = [`${e.succeeded}/${e.runs} ran`];
	if (e.unconfirmed_selections) parts.push(`${e.unconfirmed_selections} without confirmed model`);
	if (e.adopted.of > 0) {
		parts.push(`${e.adopted.yes}/${e.adopted.of} adopted`);
		if (e.confidence_percent !== undefined) parts.push(`sample weight ${e.confidence_percent}%`);
	}
	if (e.partial_or_replaced?.yes) parts.push(`${e.partial_or_replaced.yes}/${e.partial_or_replaced.of} partial or superseded`);
	else if (e.partial > 0) parts.push(`${e.partial} partial`);
	if (e.verified?.of) parts.push(`${e.verified.yes}/${e.verified.of} checks passed`);
	if (e.fell_back) parts.push(`${e.fell_back} after fallback`);
	if (typeof e.median_secs === "number") parts.push(`median ${e.median_secs}s`);
	return `28d ${e.scope ?? ""}: ${parts.join(", ")}`;
};

/** One route as a compact row: its place, who would run, what OMS can do there and what its last 28 days showed. An excluded row says only why it cannot take the request. */
const routeRow = (c: RouteRow): string =>
	`${c.rank ?? "-"} ${c.provider} ${c.model} ${c.billing} ${
		c.excluded ??
		[c.effort, c.route_id, c.state, c.read && `read ${c.read}`, c.write && `write ${c.write}`, evidence28d(c.evidence_28d), c.automatic_exclusion && `not automatic: ${c.automatic_exclusion}`]
			.filter(Boolean)
			.join(" ")
	}`;

export function status(pi: ExtensionAPI, host: StatusHost) {
	const abouts = ["work", "projects", "recap", "models", "all_models", "prices", "routes", "usage", "context"] as const;
	// Pi tells of its skills when a run starts, not in a tool call. Handlers after this one may still
	// change them, and Pi builds the prompt from this same object, so it is kept rather than copied.
	let prompt: { skills: Skill[] } | undefined;
	pi.on("before_agent_start", (event) => {
		prompt = event.systemPromptOptions;
	});
	pi.on("session_shutdown", () => { prompt = undefined; });
	const status = defineTool({
		name: "oms_status",
		label: "OMS status",
		description:
			"Git/CI/PR/jobs/limits. recap on resume. models: accounts. routes: preview. revoke_paid only on request.",
		parameters: Type.Object({
			about: Type.Optional(Type.Unsafe<(typeof abouts)[number]>({ type: "string", enum: abouts })),
			revoke_paid: Type.Optional(Type.Boolean()),
			route: Type.Optional(Type.Unsafe<Partial<RunRequest> & { offset?: number; write?: boolean; id?: string }>({ type: "object", description: "agent fields + offset; provider + model for detail" })),
		}),
		async execute(_id, { about, revoke_paid, route }, _signal, _onUpdate, ctx) {
			// These are shown field by field, which a core kept from before an update may lack.
			if (about === "routes" || about === "models" || about === "all_models") host.fresh();
			if (about === "prices") {
				const { providers } = await host.core.call("providers.list", { refresh: false, local_health: false });
				return { content: [{ type: "text", text: priceTable(providers, ctx.modelRegistry) }], details: { about } };
			}
			if (about === "routes") {
				const { action = "ask", task = "", provider, model, profile, effort, mode, write, of, id, continue_run, base, requirements, offset = 0, ...extra } = route ?? {};
				const other = Object.keys(extra);
				if (other.length) throw new Error(`Not a route field: ${format.flat(other.slice(0, 10).join(", "))}. task_kind and preference go under requirements.`);
				if (write !== undefined && mode !== undefined) throw new Error("Use write or mode, not both.");
				if (id && (of || continue_run)) throw new Error("Use one run ID.");
				if (!Number.isSafeInteger(offset) || offset < 0) throw new Error("Use a nonnegative route offset.");
				const paged = host.core.routePages;
				const plan = await host.core.call("route.resolve", {
					...host.base(ctx, action), action, task, provider, model, profile, effort, base, requirements, details: true,
					...(paged ? { offset } : {}),
					mode: write === undefined ? mode : write ? "write" : "read_only",
					of: of ?? (action === "verify" ? id : undefined),
					continue_run: continue_run ?? (action !== "verify" ? id : undefined),
				});
				if (!plan.routes) throw new Error("Update the core to preview routes.");
				const lines = plan.refusal ? [plan.refusal] : format.why(plan.candidates).slice(0, 12);
				if (plan.parallel_peers?.length) lines.unshift(`Parallel workers spread across free places: ${plan.parallel_peers.join(", ")}.`);
				// Older protocol-6 cores only serve a bounded full catalog.
				const rows = paged ? plan.routes : plan.routes.slice(offset, offset + 16);
				for (const c of rows) lines.push(model ? JSON.stringify(c) : routeRow(c));
				const next = paged ? plan.next_offset : plan.routes.length > offset + 16 ? offset + 16 : null;
				if (next != null) lines.push(`More: offset ${next}`);
				if (paged ? plan.truncated : (plan.total ?? 0) > plan.routes.length) lines.push("Narrow by provider and model for remaining routes.");
				return { content: [{ type: "text", text: lines.map(format.flat).join("\n") }], details: { about } };
			}
			if (revoke_paid) {
				const gone = host.paid.revoke();
				const text = gone.length ? host.paid.withdrawn(gone) : "No paid account was approved.";
				return { content: [{ type: "text", text }], details: { about: "paid" } };
			}
			if (about === "projects") {
				// Names, paths, IDs and session details stay in the user's Hub.
				const { projects } = await host.core.call("projects.overview", { cwd: ctx.cwd });
				const lines = projects.slice(0, 50).map((p, i) => `${p.current ? "here" : `other project ${i + 1}`}: ${p.summary}`);
				if (projects.length > lines.length) lines.push(`+${projects.length - lines.length} more`);
				return { content: [{ type: "text", text: lines.join("\n") || "No project activity this week." }], details: { about } };
			}
			const text =
				about === "context"
					? context(pi, ctx, prompt?.skills)
					: about === "recap"
						? await recap(host, ctx)
					: about === "models" || about === "all_models"
						? await models(host, ctx, about === "all_models")
					: about === "usage"
						? (await host.core.call("usage.summary", { by: "model", request_root: host.recent?.() })).text
						: await work(host, ctx);
			return { content: [{ type: "text", text }], details: { about: about ?? "work" } };
		},
	});
	const kinds = ["machines", "clusters"] as const;
	const machines = defineTool({
		name: "oms_machines",
		label: "OMS machines",
		description:
			"Read only. machines: hosts/runs. clusters: Slurm jobs/fit.\nmachine+log: job ID or 'running' for live stdout/stderr. " +
			"GPU kinds comma ordered; data SET@VERSION. command: exact history line, no secrets.",
		outputSchema: Type.Object({
			text: Type.String(),
			machines: Type.Array(Type.Unknown()),
			clusters: Type.Array(Type.Unknown()),
		}),
		parameters: Type.Object({
			about: Type.Optional(Type.Unsafe<(typeof kinds)[number]>({ type: "string", enum: kinds })),
			machine: Type.Optional(Type.String()),
			log: Type.Optional(Type.String()),
			failed: Type.Optional(Type.Boolean()),
			since_hours: Type.Optional(Type.Number({ minimum: 1, maximum: 168 })),
			gpus: Type.Optional(Type.Integer({ minimum: 0 })),
			gpu_type: Type.Optional(Type.String()),
			vram_gb: Type.Optional(Type.Integer({ minimum: 1 })),
			build_cache: Type.Optional(Type.String()),
			command: Type.Optional(Type.String()),
			cpus: Type.Optional(Type.Integer({ minimum: 1 })),
			// Not "memory": that word must find oms_memory alone.
			ram_gb: Type.Optional(Type.Integer({ minimum: 1 })),
			hours: Type.Optional(Type.Integer({ minimum: 1 })),
			data: Type.Optional(Type.String()),
		}),
		async execute(_id, { about, ...asked }, _signal, _onUpdate, ctx) {
			// `machine` with about = machines asks about that computer, not about its cluster's jobs.
			const { machine, ...filters } = asked;
			const filtered = Object.values(filters).some((value) => value !== undefined);
			const one = about === "machines" && !filtered;
			const clustered = !one && (about === "clusters" || filtered || machine !== undefined);
			const data = clustered ? await clusters(host, ctx.cwd, asked) : await elsewhereNow(host, ctx, machine);
			return { content: [{ type: "text", text: data.text }], structuredContent: data, details: { about: clustered ? "clusters" : "machines" } };
		},
	});
	pi.registerTool(status);
	pi.registerTool({ ...machines, exposure: "deferred" });
	return { status, machines };
}
