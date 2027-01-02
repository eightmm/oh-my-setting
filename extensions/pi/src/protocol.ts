// The wire contract of `oms serve`. tests/fixtures/protocol.json holds both
// sides to it; policy such as routing and billing lives in the core only.
export const PROTOCOL_VERSION = 6;

export const RUN_STATUSES = [
	"queued",
	"waiting",
	"starting",
	"running",
	"succeeded",
	"failed",
	"timed_out",
	"cancelled",
	"interrupted",
	"orphaned",
] as const;
export type RunStatus = (typeof RUN_STATUSES)[number];
const LIVE: readonly RunStatus[] = ["queued", "waiting", "starting", "running", "orphaned"];
/** How far an instruction to a run got; nothing claims more than the provider showed. */
export const DELIVERIES = ["queued", "in_prompt", "sent", "acknowledged", "rejected", "unsupported"] as const;
export type Delivery = (typeof DELIVERIES)[number];
export const ACTIONS = ["ask", "delegate", "review", "verify"] as const;
/** `job` is a shell command in the background, `remote` one on another computer; no agent does either. */
export const RUN_ACTIONS = [...ACTIONS, "job", "remote"] as const;
export const PROFILES = ["fast", "scoped", "balanced", "deep"] as const;
export const ROUTE_PREFERENCES = ["balanced", "prefer-local", "local-only", "quality-first", "subscription-only"] as const;
export type RoutePreference = (typeof ROUTE_PREFERENCES)[number];

export interface RouteRequirements {
	preference?: RoutePreference;
	task_kind?: string;
	route_id?: string;
}
export const VERDICTS = ["accepted", "partially_accepted", "rejected", "superseded"] as const;
export type Verdict = (typeof VERDICTS)[number];
/** What `oms_agents` does: start one of `ACTIONS`, or read or stop a run. */
export const AGENT_ACTIONS = [...ACTIONS, "result", "cancel"] as const;

/** Why a check did not pass, as its files, log and earlier jobs suggest; only `code` is fixed by editing; `unknown` when nothing said. */
export const FAILURE_CAUSES = ["code", "environment", "dependency", "network", "resources", "timeout", "flaky", "pre_existing", "unknown"] as const;
export const SCOPES = ["user", "machine", "project", "task", "experiment"] as const;
export const KINDS = ["preference", "constraint", "decision", "fact", "environment", "successful_procedure", "failure", "correction"] as const;
export const SOURCES = ["explicit_user_instruction", "user_confirmed", "inferred"] as const;

/** A note the user asked to keep across sessions. */
export interface Note {
	id: string;
	scope: (typeof SCOPES)[number];
	kind: (typeof KINDS)[number];
	key: string | null;
	content: string;
	source: (typeof SOURCES)[number];
	status: "active" | "obsolete";
	created_at: number;
	last_verified: number;
	project: string | null;
	machine: string | null;
	replaces: string | null;
	superseded_by?: string;
	related_run?: string;
}

/** What the core makes of a note now, by note id in a `memory.recall`; absent from a core built before it was added. */
export type NoteAssessment = { confidence: "user_backed" | "inferred" | "recheck" | "obsolete"; relevance: number | null };

export const SCHEDULE_STATES = ["active", "paused", "done", "cancelled", "expired", "failed"] as const;
export const SCHEDULE_OUTCOMES = ["reminded", "starting", "started", "ended", "skipped", "refused", "not_needed", "lost"] as const;
export const RUN_CONDITIONS = ["completed","succeeded","failed","cancelled","artifacts_verified"] as const;
export const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] as const;

/** When a schedule fires; times are seconds since the epoch, `daily` the local clock's `HH:MM`. */
export type When =
	| { kind: "at"; at: number }
	| { kind: "every"; minutes: number; from: number }
	| { kind: "daily"; at: string; days: (typeof DAYS)[number][] }
	| { kind: "after_run"; run: string }
	| { kind: "watch"; event: string }
	| { kind: "after_outcome"; run: string; on: (typeof RUN_CONDITIONS)[number] }
	| { kind: "ci"; on: "done" | "failed"; commit: string };

export interface Fire {
	due: number;
	at: number;
	late_secs: number;
	outcome: (typeof SCHEDULE_OUTCOMES)[number];
	run: string | null;
	status: RunStatus | null;
	note: string | null;
	/** Skips in a row are kept as one. */
	count: number;
}

/** Work the user asked for later, as the core keeps it. */
export interface Schedule {
	schema: number;
	id: string;
	session: string | null;
	cwd: string;
	when: When;
	do: { kind: "remind"; text: string } | { kind: "agent"; action: (typeof ACTIONS)[number]; task: string; provider?: string; model?: string };
	until: number | null;
	approved: boolean;
	state: (typeof SCHEDULE_STATES)[number];
	why: string | null;
	created_at: number;
	ended_at: number | null;
	next_due: number | null;
	sample?: { checked: number; positive: number | null };
	fires: number;
	history: Fire[];
	/** Fires the session has not been told of yet, by due time. */
	pending: number[];
}

/** Exactly one of the times or events, and either `remind` or `task`. */
export interface ScheduleRequest {
	session?: string;
	cwd: string;
	at?: string;
	in_minutes?: number;
	every_minutes?: number;
	daily?: string;
	days?: (typeof DAYS)[number][];
	after_run?: string;
	after_condition?: (typeof RUN_CONDITIONS)[number];
	watch?: string;
	ci?: "done" | "failed";
	until?: string | number;
	remind?: string;
	action?: (typeof ACTIONS)[number];
	task?: string;
	provider?: string;
	model?: string;
	/** The user's yes in a dialog, never a model's word, with the `digest` of what it showed. */
	approved?: boolean;
	digest?: string;
	dry_run?: boolean;
}

export interface Failure {
	kind: string;
	message: string;
	/** When the usage limit that refused the run resets, in seconds since the epoch, if the provider said so. */
	resets_at?: number;
}

/** What a refused run would cost money on; only the user's yes is missing. */
export interface Paid {
	account: string;
	provider: string;
	model: string;
	cost: string;
}

interface WorkspacePoint {
	tree: string;
	omitted: number;
	index?: string;
	branch?: string;
	head?: string;
	clean?: boolean;
}

export interface Run {
	request_root?: string;
	id: string;
	action: (typeof RUN_ACTIONS)[number];
	mode: "read_only" | "write";
	task: string;
	cwd: string;
	session: string | null;
	provider: string | null;
	model: string | null;
	served_model: string | null;
	/** The served model is of another vendor than the one asked for. */
	served_mismatch?: boolean;
	/** Why served and requested differ. */
	served_note?: string | null;
	effort: string | null;
	status: RunStatus;
	created_at: number;
	started_at: number | null;
	budget_denied_before_start?: boolean;
	finished_at: number | null;
	activity: string | null;
	summary: string;
	focus?: { text: string; folded: number };
	findings: { severity: string; text: string }[];
	evidence: string[];
	tools: number;
	changed_files: string[];
	patch: string | null;
	root: string | null;
	left_out: string[];
	kept: string | null;
	error: Failure | null;
	usage: { input_tokens: number; output_tokens: number; input_incomplete?: boolean; output_incomplete?: boolean; cached_tokens: number; cached_tokens_known?: boolean; cache_write_tokens?: number; credits?: number } | null;
	route: string[];
	/** Every login routing looked at, and why it ran, waited or did not; absent from a core built before it was added. */
	candidates?: Candidate[];
	attempts: { provider: string; model: string | null; error: Failure }[];
	provider_session: string | null;
	verdict: (typeof VERDICTS)[number] | null;
	/** When its patch was put in through OMS and not taken out since. */
	applied_at?: number;
	partially_applied?: boolean;
	/** Of a job. `log` is the file with its output once it has ended. */
	name: string | null;
	exit_code: number | null;
	log: string | null;
	workspace_observation?: {
		goal_id?: string;
		before: WorkspacePoint | null;
		after: WorkspacePoint | null;
		machine?: string;
		environment?: string[];
	};
	/** Why a job that failed or timed out did so, as its record tells. */
	failure_cause?: { cause: (typeof FAILURE_CAUSES)[number]; evidence: string | null };
	/** A queued run that waits until then for its plan to reset. */
	resume_at?: number | null;
	/** How the `verify` command of a write run ended in its copy. */
	verified?: { command: string; passed: boolean; exit_code: number | null; tail: string; hint?: string };
	/** The requested check has no result. Older cores omit this. */
	verify_pending?: boolean;
	acceptance?: string;
	submission?: string;
	handoff?: string;
	notes?: {
		reported_checks: string[];
		unresolved: string[];
		limitations: string[];
		suggested_next_steps: string[];
		question: { id: string; text: string; needs_user: boolean; answered_by: string | null } | null;
	};
	/** What the caller added while it was queued or at work, and how far each got; absent from a core built before they were added, which Pi can keep over /reload. */
	instructions?: { key: string; text: string; delivery: Delivery; at: number }[];
	/** The `seq` of the last entry of its event log; absent from a core built before the log. */
	seq?: number;
	/** Of a `remote` run: what was last learned there. */
	remote?: Omit<Work, "phase" | "line">;
	/** The group it belongs to. */
	group?: string | null;
	/** The earlier run whose work this one goes on with. */
	continues?: string;
	/** Of a verify: the run whose result it checks. */
	of?: string;
	/** The verifies that named this run with `of`. */
	checked_by?: string[];
}

/** Runs one request started: answers each alone (`independent`) or the parts of a change (`batch`). */
export interface Group {
	id: string;
	request_root?: string;
	kind: "independent" | "batch";
	retry_of?: string;
	task: string;
	session: string | null;
	status: "running" | "done" | "cancelled" | "interrupted";
	parts: {
		label: string;
		task: string;
		scope: string[];
		after: number[];
		runs: string[];
		reused_from?: string;
		state: "waiting" | "running" | "succeeded" | "failed" | "blocked" | "cancelled" | "interrupted";
		error: Failure | null;
		outside: string[];
	}[];
	/** A batch's parts put together: `patch` when those that changed files fit, naming every part left out. */
	combined: { verified?: Run["verified"] | null; patch: string | null; parts: string[]; omitted: { part: string; why: string }[]; unchanged: string[]; conflicts: string[]; notes: string[] } | null;
	notes: string[];
}

/** What sets independent answers apart, worked out from their structure; never a vote. */
export interface Comparison {
	answers: { label: string; run: string | null; model: string | null; same_model_as: string | null; same_vendor_as_caller: boolean; evidence: number; tools: number }[];
	differences: string[];
	notes: string[];
}

export interface GroupReport {
	group: Group;
	runs: Run[];
	comparison: Comparison | null;
}

export interface Part {
	task: string;
	scope?: string[];
	after?: number[];
}

/** A terminal session of OMS, as `oms sessions --json` gives it. */
export interface TerminalSession {
	name: string;
	directory: string;
	terminals: number;
	used_at: number;
}

/** What goes on in one project, its linked worktrees included. */
export interface Project {
	actions?: { id: string; at: number; priority: number; next: string; line: string }[];
	/** The main worktree; for a remote job whose project is not seen here, the key of its copies there. */
	root: string;
	name: string;
	current: boolean;
	/** A patch, or a goal paused within two days, waits for the user. */
	needs_you: boolean;
	sessions: TerminalSession[];
	summary: string;
}

/** The goal of a session, as the core keeps it. */
type Verification = "unverified" | "valid" | "stale" | "inconclusive" | "failed";

export interface CheckTurn { id: string; turn: number }

export interface RemoteCheck {
	artifacts_verified?: boolean;
	benchmark?: { report: string; metric: string; min?: number | null; max?: number | null };
}

export interface Goal {
	id?: string;
	check_run?: string;
	objective: string;
	check: string | null;
	ci: boolean;
	items: { text: string; command: string | null; worker?: string; remote?: RemoteCheck; proof?: { run: string; attempt: number | null; head: string; tree: string; value: number | null; checksum: string | null }; done: boolean; evidence: string | null; verified: boolean; run?: string | null; verification?: Verification }[];
	stop_when: string | null;
	cwd: string;
	state: "active" | "paused" | "met" | "stopped";
	reason: string | null;
	until: number | null;
	turns: number;
	max_turns: number;
	tokens: number;
	max_tokens: number | null;
	deadline: number | null;
	max_workers: number | null;
	idle: number;
	same: number;
	limits: number;
	prefix: string | null;
	check_secs: number;
	checks: { at: number; said: string; passed: boolean; run?: string | null; verification?: Verification }[];
	progress: string | null;
	started_at: number;
}

export type GoalOp =
	| {
			op: "start";
			cwd: string;
			objective: string;
			check?: string;
			ci?: boolean;
			/** A criterion with a command is verified by a run of it; without one it can only be claimed. */
			criteria?: { text: string; command?: string; worker?: string; remote?: RemoteCheck }[];
			stop_when?: string;
			turns?: number;
			tokens?: number;
			hours?: number;
			workers?: number;
			/** The user approved `check` and the commands of the criteria. */
			approved?: boolean;
			/** The user asked in this turn, so a paused or stopped goal may be replaced. */
			replace?: boolean;
			/** Pi's shell prefix, a line before each command of its bash. */
			prefix?: string;
	  }
	| { op: "pause"; goal_id?: string; turn?: number; reason: string; limit?: boolean; until?: number; main_provider?: string }
	| { op: "resume"; model?: boolean; goal_id?: string; turn?: number }
	/** `asked`: the user began this turn, so the model may end an active goal. */
	| { op: "clear"; goal_id?: string; unreadable_only?: boolean; model?: boolean; asked?: boolean }
	| { op: "stop"; goal_id?: string; reason: string }
	/** `goal_id`: seen before the handoff. A core that does not know it refuses the move. */
	| { op: "move"; to: string; goal_id: string }
	| { op: "update"; goal_id?: string; progress?: string; item?: number; evidence?: string; run?: string }
	/** `run`: the check's run, which the core verifies; CI it reads itself. */
	| { op: "settle"; goal_id?: string; turn?: number; tools: number; tokens: number; continued: boolean; run?: string; said: string; signature: string };

/** One entry of a run's event log (`agent.events`). */
export type TaskEvent = { seq: number; at: number } & (
	| { kind: "status"; from?: RunStatus; to: RunStatus; error?: Failure; exit_code?: number }
	| { kind: "activity"; text: string }
	| { kind: "instruction"; key: string; delivery: Delivery }
	| { kind: "recovered"; facts: string[] }
	| { kind: "truncated" }
);

/** `local`: an endpoint on this computer or on one the user named, which nobody bills. */
export type Billing = "subscription" | "metered" | "unknown" | "local";

/** An account's models: `lines` the newest of each family, `all` every one. */
export interface Shelf {
	id: string;
	lines: string[];
	all: string[];
}

export interface Provider {
	/** The account; for a CLI's own login this is the provider. */
	id: string;
	provider: string;
	vendor: string;
	transport: string;
	program: string | null;
	version: string | null;
	auth: "ok" | "required" | "unknown";
	auth_method: string | null;
	plan: string | null;
	account: string | null;
	state: "available" | "quota_stale" | "quota_unknown" | "exhausted" | "metered" | "unknown";
	billing: Billing;
	models: {
		id: string;
		efforts: string[];
		alias_version?: string;
		default_effort: string | null;
		quota_group: string | null;
		context_window: number | null;
		/** Who made it, the same through every route; null when unknown. */
		vendor?: string | null;
		/** Who pays for it where the account reaches models paid for in several ways, as Pi does. */
		billing?: Billing | null;
		execution_location?: "cloud" | "local" | "remote" | null;
		/** On a computer of the user's: where its server answers. */
		endpoint?: string;
		/** On a computer of the user's: whether its server listed it at the last look. */
		health?: { up: boolean; why?: string; checked_at: number };
	}[];
	models_source: string;
	quota: {
		windows: { id: string; group: string | null; used_percent: number; resets_at: number | null }[];
		overage: "disabled" | "enabled" | "unknown";
		observed_at: number;
		source: string;
		/** Kept from an earlier reading because this one failed. */
		kept?: boolean;
	} | null;
	/** What OMS can do with it, by capability: see `Support`. Absent from a core built before they were added. */
	capabilities?: Record<string, Support>;
	/** The bwrap that confines the write runs of a CLI without a sandbox of its own. */
	sandbox: string | null;
	notes: string[];
	checked_at: number;
}

/** `verified`: seen working with the installed version; `unavailable`: not here and now. */
export type Support = "supported" | "unsupported" | "experimental" | "unknown" | "unavailable" | "verified";

type Phase = "preparation" | "transfer" | "queue" | "execution" | "collection" | "phase_sum";
type TimingRange = { samples: number; range_secs: [number, number] | null; range_ms?: [number, number] };
type PlacementTiming = Record<`${Phase}_secs`, number | null> & {
	preparation_ms?: number | null;
	transfer_ms?: number | null;
	collection_ms?: number | null;
	through_collection_ms?: number | null;
	example: string | null;
	latest_failure?: { id: string; status: RunStatus; exit: number | null };
	history?: { latest_at: number; through_collection?: TimingRange } & Record<Phase, TimingRange>;
};

export interface RunRequest {
	request_root?: string;
	action: (typeof ACTIONS)[number];
	task: string;
	cwd: string;
	provider?: string;
	model?: string;
	effort?: string;
	profile?: (typeof PROFILES)[number];
	requirements?: RouteRequirements;
	mode?: Run["mode"];
	timeout_secs?: number;
	continue_run?: string;
	after_success?: boolean;
	reply_to?: string;
	/** Set by a user dialog, never a tool argument. */
	answer_confirmed?: boolean;
	base?: string;
	/** For a write run: a command run in its copy afterwards. */
	verify?: string;
	acceptance?: string;
	/** Accounts that take the place of their provider's own login. */
	accounts?: string[];
	/** The account the user agreed to pay for, from a dialog and never from a model. */
	paid?: string;
	/** Set when `paid` rests on the user's yes to every run on that account; `until` is when that yes ends, in seconds since the epoch, `given_ms` when the user gave it. */
	standing?: { until?: number; given_ms?: number };
	main_provider?: string;
	/** For a verify: the ended worker run whose result it checks. */
	of?: string;
	session?: string;
}

/** The files now, and how they differ from an earlier state. */
export interface Changes {
	tree: string | null;
	files: { path: string; added: number | null; deleted: number | null }[];
}

/** The patch of a write run to look at; `cut` bytes at its end are not in `text`. */
export interface Patch {
	tree?: string | null;
	files: Changes["files"];
	text: string;
	cut: number;
}

/** What a turn, an undo or an applied patch did to the files. */
export interface Change {
	id: string;
	at: number;
	session: string | null;
	reply?: string;
	label: string;
	kind: "turn" | "undo" | "apply";
	of: string | null;
	before: string;
	after: string;
	files: { path: string; added: number | null; deleted: number | null; by_tool: boolean }[];
	/** All files; `files` holds the first ones. */
	total: number;
	left_out: string[];
	gone: boolean;
	kept_until?: number;
}

/** What a status line shows of a repository; `name` is null outside one. */
export interface GitState {
	name: string | null;
	linked: boolean;
	branch: string | null;
	commit: string | null;
	ahead: number | null;
	behind: number | null;
	changed: number;
	staged: number;
	untracked: number;
	conflicts: number;
	/** Null where a partial clone lacks what is needed to count them. */
	added: number | null;
	deleted: number | null;
}

export interface Check {
	name: string;
	workflow: string | null;
	state: CheckState;
	url: string | null;
}
export type CheckState = "passed" | "failed" | "pending" | "cancelled" | "skipped" | "no_checks" | "unknown";

/** What GitHub says about the commit checked out here. */
export interface Hosted {
	repo: string;
	commit: string;
	/** When it was first seen on GitHub; null while it is not there. */
	pushed_at: number | null;
	checks: { state: CheckState; passed: number; failed: number; pending: number; cancelled: number; skipped: number; unseen: number; bad: Check[] };
	pull: {
		/** Work in a fork has its pull request elsewhere. */
		repo: string;
		number: number;
		title: string;
		url: string;
		state: "open" | "draft" | "closed" | "merged";
		base: string;
		/** The commit it is about; `here` when that is the one checked out. */
		commit: string;
		here: boolean;
		/** Of that commit. */
		checks: CheckState;
		review: "approved" | "changes_requested" | "review_required" | null;
		threads?: number;
		unresolved: number;
		/** When somebody else last reviewed, or a person commented. */
		remarked_at: string | null;
		merge: string | null;
		merged_as: string | null;
	} | null;
}

/** One of the user's other computers, as the configuration and the last contact show it. */
export interface Machine {
	name: string;
	state: "available" | "registered" | "offline" | "unreachable" | "login_required" | "disabled" | "expired" | "archived" | "unknown";
	role: string;
	scheduler: "slurm" | null;
	submit: { max_gpus: number; max_hours: number; max_jobs: number; partitions: string[]; account: string | null } | null;
	last: { at: number; detail: string | null } | null;
	/** That its key in Tailscale has expired or is about to. */
	key_notice?: string | null;
	until: string | null;
	notes: string | null;
	/** What this project does there. */
	uses: string[];
	/** Its processors, memory and GPUs when it was last looked at. */
	hardware?: string | null;
	looked_at?: number | null;
	/** Where its datasets are. */
	data: string | null;
	/** This project's code may not be sent there. */
	barred: boolean;
	/** It in the words of every reader. */
	line: string;
}

/** A command or Slurm job of this project on another computer. */
export interface Work {
	id: string;
	saved_only?: boolean;
	/** The approved background command that launched this run, for goal evidence. */
	launcher?: string;
	intent?: string;
	machine: string;
	command: string;
	started_at: number;
	seen_at: number;
	progress: { state: "unknown" | "running" | "lost" | "never" } | { state: "ended"; code: number };
	head: string | null;
	/** Sent snapshot, absent for an in-place run or an older record. */
	tree?: string;
	started_ms?: number;
	requested_ms?: number;
	preparation_ms?: number;
	transfer_ms?: number;
	changed: number;
	/** What its project named as results. */
	results?: string[];
	/** Files and submodules that did not go along. This and the next seven are absent from older cores. */
	left_out?: number;
	cancelled?: boolean;
	/** The same job, which had not ended when the user asked for another. */
	again_of?: string | null;
	/** Both by that machine's clock. */
	began_at?: number | null;
	ended_at?: number | null;
	/** Why it failed, where more is known than its exit code. */
	why?: string | null;
	/** The directory within the code that it ran in. */
	inside?: string | null;
	/** Git's directory of the repository here when it began. */
	repository?: string | null;
	checkout_place?: string;
	/** How it stands; `unknown` is one sent and not heard of, or gone without an exit code. */
	phase: "queued" | "running" | "succeeded" | "failed" | "unknown";
	line: string;
	slurm: {
		job: string | null;
		held: boolean;
		/** Slurm's words, such as `RUNNING` or, for an array, `2 RUNNING, 1 PENDING`. */
		state: string;
		/** When it said so, by the cluster's clock, as `began_at` is. */
		asked_at?: number | null;
		rows: { reason: string | null; gpus: number | null; gpu_type?: string | null; output: string | null }[];
	} | null;
	/** What `--data` gave it; `checked` when the dataset itself names that version. */
	dataset?: { id: string; checked: boolean };
}

/** `value` is the last good one when `error` says why there is no newer one. */
export interface Reading<T> {
	observed_at: number;
	value: T | null;
	error: { kind: string; message: string } | null;
}

export const HUDS = ["auto", "compact", "minimal", "sidebar", "off"] as const;

/** What the main model may use; workers are checked by the core itself. */
export interface MainPolicy {
	subscription_only: boolean;
	metered_allowed: boolean;
	allow_main_providers: string[];
}

/** One login routing looked at: `tried` ran before the chosen one and failed. */
export interface Candidate {
	provider: string;
	outcome: "chosen" | "fallback" | "tried" | "skipped";
	model?: string;
	effort?: string;
	kind?: string;
	reasons: string[];
}

export interface UsageGroup {
	key: string;
	input_tokens?: number;
	output_tokens?: number;
	input_incomplete?: boolean;
	output_incomplete?: boolean;
	credits?: number | null;
	/** Positive reported reads already included in input; absent on older cores. */
	cached_tokens?: number | null;
	cache_read_input?: number;
	cache_write_tokens?: number | null;
	/** Input of the runs with a known write count; less than `input_tokens` makes that a subtotal. Absent on older cores. */
	cache_write_input?: number;
	/** Runs whose provider reported no tokens. Absent on older cores. */
	unmeasured?: number;
	runs: number;
	succeeded: number;
	median_secs: number | null;
	verified: { yes: number; of: number };
	adopted: { yes: number; of: number };
}

/** Core counts for a single scope, not a sum of overlapping categories. */
export interface RouteEvidence {
	runs: number;
	unconfirmed_selections?: number;
	succeeded: number;
	adopted: { yes: number; of: number };
	partial: number;
	fell_back?: number;
	verified?: { yes: number; of: number };
	partial_or_replaced?: { yes: number; of: number };
	scope?: "exact" | "related" | "action_mode";
	confidence_percent?: number;
	median_secs: number | null;
}

/** One account model as a route preview sees it; `rank` is its place in the plan, null when the plan does not place it. */
export interface RouteRow {
	provider: string;
	model: string;
	billing: string;
	rank: number | null;
	route_id?: string;
	/** Why this route cannot take the request now; absent when it can. */
	excluded?: string;
	automatic_exclusion?: string;
	effort?: string;
	/** The state the core names for this route; absent when it names none. */
	state?: string;
	/** What OMS can do with this account on this model; `unknown` when it has not looked. */
	read?: Support;
	write?: Support;
	/** Outcome records of this exact route; null when it has no samples. */
	evidence_28d?: RouteEvidence | null;
}

type Receipt = { receipt?: { request_id: string; leaf: string; notify: boolean } };
type Branch = { session: string; cwd: string; leaves: string[] };

export interface BoardPost {
	id: string;
	author: string;
	program: string;
	target: string;
	text: string;
	at: number;
}
export interface BoardClaim {
	path: string;
	owner: string;
	program: string;
	label?: string;
	claimed_at: number;
	expires_at: number;
}
export interface BoardConflict {
	path: string;
	owner: string;
	program: string;
	label?: string;
}
export interface BoardParticipant {
	owner: string;
	program: string;
	label?: string;
	seen_at: number;
	expires_at: number;
}
export interface BoardSnapshot {
	project: string;
	posts: BoardPost[];
	claims: BoardClaim[];
	conflicts: BoardConflict[];
	participants: BoardParticipant[];
	live_runs?: { id: string; status: RunStatus; provider?: string; model?: string; session?: string; activity?: string; task: string }[];
}

export interface Methods {
	"delivery.pending": [Branch, { events: string[] }];
	"delivery.ack": [Branch & { ids: string[] }, { acknowledged: string[] }];
	/** `models`: each account's models as the core shows them; absent from a core built before it. */
	"providers.list": [{ refresh?: boolean; local_health?: boolean; accounts_only?: boolean }, { providers: Provider[]; models?: Shelf[]; scope?: string }];
	/** A dry run: who would run, and why, with no model asked. */
	"route.resolve": [RunRequest & { details?: boolean; offset?: number }, { candidates: Candidate[]; parallel_peers?: string[]; routes?: RouteRow[]; refusal?: string; total?: number; next_offset?: number | null; truncated?: boolean }];
	"agent.run": [RunRequest & Receipt, { run: Run; duplicate: boolean }];
	"agent.wait": [{ id: string; timeout_secs?: number; until?: "end" | "change" }, { run: Run; wait?: "changed" | "ended" | "timeout" }];
	"agent.get": [{ id: string }, { run: Run }];
	/** `cwd`: only runs of the project that holds it, with its worktrees. */
	"agent.list": [{ session?: string; cwd?: string; limit?: number; ids?: string[] }, { runs: Run[] }];
	/** Each project with something in the last week: counts, states and run ids, never a task. */
	"projects.overview": [{ cwd: string; with?: string[]; sessions?: TerminalSession[] }, { projects: Project[] }];
	"agent.result": [
		{ id: string; check_workspace?: boolean; files?: number },
		{
			run: Run;
			text: string;
			next_page?: number;
			workspace_comparison?: "matches_snapshot" | "changed_during" | "changed_since" | "unknown" | "not_recorded";
			/** The verifies that named it with `of`. */
			checked_by?: { id: string; provider: string | null; model: string | null; status: RunStatus; independence: string | null }[];
		},
	];
	"agent.output": [{ id: string; offset?: number }, { text: string; next: number }];
	/** Its event log after `after`, oldest first, and its `seq` now. */
	"agent.events": [{ id: string; after?: number; limit?: number }, { events: TaskEvent[]; seq: number }];
	"agent.patch": [{ id: string }, Patch];
	/** `key`: the same instruction is delivered once; `why` says why it was not. */
	"agent.steer": [
		{ id: string; text: string; key?: string; session?: string },
		{ run: Run; delivery: Delivery; why: string | null; duplicate: boolean },
	];
	"agent.cancel": [{ id: string }, { run: Run }];
	"agent.withdraw": [{ session: string; account?: string }, { runs: Run[] }];
	"job.start": [
		Receipt & { request_root?: string; command: string; cwd: string; env: NodeJS.ProcessEnv; name?: string; timeout_secs?: number; session?: string; shell?: string; record_workspace?: boolean; sandbox?: boolean; goal_check?: CheckTurn },
		{ run: Run },
	];
	/** `job`: a look before a background command, which starts no turn. */
	"workspace.changes": [{ cwd: string; since?: string; job?: boolean }, Changes];
	"workspace.status": [{ cwd: string }, GitState];
	/** `reading` is null where GitHub has no part; `again_secs` tells when something is due. */
	"github.status": [{ cwd: string; refresh?: boolean }, { reading: Reading<Hosted> | null; again_secs: number | null }];
	/**
	 * What OMS started elsewhere for this project; empty without registered machines. `text` has a
	 * line for each. `machine` asks about that one only, with all that a look at it finds.
	 */
	"machines.status": [{ cwd: string; refresh?: boolean; machine?: string }, { machines: Machine[]; work: Work[]; text: string; again_secs: number | null }];
	/** The user's own Slurm jobs on every cluster, also those OMS did not submit; only read. */
	"machines.jobs": [
		{ machine?: string; log?: string; failed?: boolean; since_secs?: number; refresh?: boolean },
		{ clusters: { name: string; status: string; detail: string | null }[]; jobs: unknown[]; text: string },
	];
	/** Where a job of `cwd` with these needs could go, as observations; `data` is SET@VERSION. */
	"machines.fit": [
		{ cwd: string; machine?: string; gpus?: number; gpu_type?: string; vram_gb?: number; build_cache?: string; command?: string; cpus?: number; memory_gb?: number; hours?: number; data?: string; refresh?: boolean },
		{ machines: { name: string; eligible: boolean | null; why: string[]; unknown: string[]; observed_at: number | null; timing?: PlacementTiming }[]; text: string },
	];
	"history.keep": [{ cwd: string; id: string; release: boolean }, { kept_until: number | null }];
	"history.list": [{ cwd: string }, { root: string | null; entries: Change[] }];
	"history.record": [
		{ cwd: string; since: string; label?: string; session?: string; reply?: string; by_tool?: string[] },
		Changes & { entry: Change | null },
	];
	"history.show": [{ cwd: string; id: string; files?: string[] }, Pick<Change, "files" | "total" | "left_out"> & { text: string }];
	"history.undo": [
		{ cwd: string; id: string; files?: string[]; expected_tree?: string; forward?: boolean; dry_run?: boolean; session?: string },
		Pick<Change, "files" | "total" | "left_out"> & { entry: Change | null; conflicts: string[]; already: boolean; review?: string; new_modes: string[] },
	];
	"agent.verdict": [{ id: string; verdict: (typeof VERDICTS)[number] }, { run: Run }];
	"agent.independent": [Receipt & { request: RunRequest; accounts: string[] }, GroupReport];
	"agent.batch": [Receipt & { request: RunRequest; tasks: Part[]; retry_of?: string }, GroupReport];
	/** `wait` until it ends; `cancel` stops what still runs. */
	"agent.group": [{ id: string; wait?: boolean; cancel?: boolean }, GroupReport];
	"session.mail": [
		{ session: string; mention?: string; op: "board" | "post" | "feed" | "leave" | "receive" | "prepare" | "sent" | "claims" | "inbox" | "cancel" | "claim" | "release"; id?: string; peer?: string; text?: string; files?: string[]; kind?: string; reply_to?: string; cwd?: string; label?: string; program?: string },
		{ project?: string; posts?: { id: string; peer?: string; author?: string; mention?: string; target?: string; program?: string; text: string; at: number }[]; claims?: Record<string, number> | BoardClaim[]; conflicts?: BoardConflict[]; participants?: BoardParticipant[]; live_runs?: BoardSnapshot["live_runs"]; board_claims?: BoardClaim[]; board_conflicts?: BoardConflict[]; board?: BoardSnapshot; notes?: unknown[]; duplicate?: boolean; id?: string; cancelled?: string },
	];
	"goal.sandbox": [Record<string, never>, { sandbox: boolean }];
	"goal.get": [{ session: string; cwd?: string }, { goal: Goal | null; elsewhere: boolean }];
	"goal.update": [{ session: string } & GoalOp, { goal: Goal | null; next: "none" | "continue" | "met" | "capped" | "stopped" }];
	/** The notes seen from `cwd`, closest first: only those `query` matches, or those `prefer` matches first. `text` has a line for each that fits; `assessments` says what the core makes of each, by id. */
	"memory.recall": [{ cwd: string; query?: string; prefer?: string; obsolete?: boolean; limit?: number }, { entries: Note[]; text: string; assessments?: Record<string, NoteAssessment> }];
	/**
	 * `known`: the same note was kept already. `similar`: up to three that share half its words, never a refusal; absent from older cores.
	 * A new note needs scope, kind and source; a correction (`replace`) keeps those it omits.
	 */
	"memory.save": [
		{ cwd: string; scope?: Note["scope"]; kind?: Note["kind"]; content: string; source?: Note["source"]; key?: string; replace?: string; related_run?: string; session?: string },
		{ entry: Note; known: boolean; similar?: Note[] },
	];
	"memory.forget": [{ cwd: string; id: string; delete?: boolean }, { entry: Note }];
	/** Runs that ended and plan readings, from OMS's ledger, which outlives the runs; `text` for a reader. */
	"usage.budget": [{ id: string }, { budget: string | null }];
	"usage.turn": [
		{ request_root: string; id: string; started_ms: number; finished_ms: number; model: string; compaction: boolean; from_result?: boolean; initial?: boolean; defer_budget?: boolean;
			usage?: { input: number; output: number; cacheRead: number; cacheWrite: number; totalTokens?: number } },
		{ recorded: boolean; budget?: string },
	];
	"usage.summary": [{ request_root?: string; since_secs?: number; by?: "provider" | "login" | "model" | "action" | "route" }, { summary: { by: string; groups: UsageGroup[] }; text: string }];
	/** A new schedule, or a change to the one named by `id`; `dry_run` shows what would be stored, and the digest a yes to it carries. */
	"schedule.set": [
		ScheduleRequest | { id: string; op: "pause" | "resume" | "cancel" | "delivered" | { take: string }; due?: number; approved?: boolean },
		{ schedule: Schedule; needs_approval: boolean; digest: string | null; note?: string },
	];
	/** With `session` and `cwd`, the core tells that session of fires from now on; with `id`, that one with all its fires. */
	"schedule.list": [
		{ session?: string; cwd?: string; all?: boolean; id?: string },
		{ schedules: Schedule[]; timer: { unit: string; armed: boolean; note: string | null; survival?: string; startup?: boolean } },
	];
}

export type Notice =
	| { method: "agent.started"; params: { run: Run } }
	| { method: "agent.progress"; params: { id: string; activity: string; status?: RunStatus; resume_at?: number | null; seq?: number } }
	| { method: "agent.finished"; params: { run: Run } }
	| { method: "agent.group_finished"; params: GroupReport }
	| { method: "schedule.fired"; params: { schedule: Schedule; fire: Fire } };

export const isLive = (run: Pick<Run, "status">): boolean => LIVE.includes(run.status);
/** It wrote something that nobody took, by a verdict or by applying it. What a check left behind is no patch for anybody. */
export const undecided = (run: Run): boolean => !!run.patch && !run.of && !isLive(run) && !run.verdict && !run.applied_at;
