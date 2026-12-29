// Pieces that several views share.
import { age, apart, clean, h, known, now, short, some, span, stamp, when } from "./dom.js";
import { refresh, use } from "./api.js";

/// Addresses in the page. Only these build one, so an id can never be more than an id.
export const to = {
  change: (project, id) => `#/change/${encodeURIComponent(project)}/${encodeURIComponent(id)}`,
  machine: (name) => `#/machine/${encodeURIComponent(name)}`,
  project: (id) => `#/project/${encodeURIComponent(id)}`,
  session: (id) => `#/session/${encodeURIComponent(id)}`,
  run: (id, tab) => `#/run/${encodeURIComponent(id)}${tab ? `/${tab}` : ""}`,
};

// A state is a word and a shape; its colour only repeats that.
const STATES = {
  queued: ["queued", "ring"], waiting: ["waiting", "ring"], starting: ["starting", "half"],
  running: ["running", "half"], succeeded: ["succeeded", "disc"], failed: ["failed", "cross"],
  timed_out: ["timed out", "cross"], cancelled: ["cancelled", "dash"], interrupted: ["interrupted", "bang"],
  orphaned: ["owner gone", "bang"], unknown: ["unknown", "query"],
  // Machines.
  available: ["available", "disc"], registered: ["never connected", "ring"], offline: ["offline", "dash"],
  unreachable: ["unreachable", "cross"], login_required: ["login required", "bang"], disabled: ["disabled", "dash"],
  expired: ["expired", "dash"], archived: ["not configured any more", "dash"],
  // Goals.
  active: ["active", "half"], paused: ["paused", "diamond"], met: ["met", "disc"], stopped: ["stopped", "dash"],
  // Sessions of Pi.
  idle: ["idle", "ring"], working: ["working", "half"], asking: ["asks in its terminal", "diamond"], busy: ["busy", "bang"],
  // What waits.
  verification_failed: ["check failed", "cross"], patch_review: ["patch to review", "diamond"],
  agent_failed: ["agent failed", "cross"], command_failed: ["command failed", "cross"],
  usage_reset: ["waits for usage reset", "ring"], goal_paused: ["goal paused", "diamond"],
  question: ["asks you", "diamond"], connection_lost: ["connection lost", "bang"], collection_partial: ["files missing", "bang"],
};
const TONES = { half: "live", ring: "still", disc: "good", cross: "bad", bang: "warn", diamond: "warn", dash: "still", query: "still" };

export function mark(shape, text, tone = TONES[shape]) {
  return h("span", { class: `state ${tone}` }, h("i", { class: `shape ${shape}`, "aria-hidden": "true" }), h("span", null, text));
}
export function state(name) {
  // A state this page does not know yet is shown as it came.
  const [word, shape] = STATES[name] || [name ? String(name).replaceAll("_", " ") : "unknown", "query"];
  return mark(shape, word);
}

/// A disabled machine is only listed: OMS does not try it, so it is not called offline.
export const omsState = (name) => (name === "disabled" ? h("span.quiet", null, "Inventory only") : state(name));

// What Tailscale listed of a device. That is not whether OMS can run something there.
const TAILSCALE = {
  online: ["online", "disc", "good"], offline: ["offline", "dash"], unknown: ["unknown", "query"],
  replaced: ["device replaced", "bang"], unavailable: ["unavailable", "query"], local: ["this computer", "disc"],
};
/// The stored word on a device and its age; a stale one loses its colour.
export function tailscale(t) {
  const [word, shape, tone] = TAILSCALE[t.state] || TAILSCALE.unknown;
  if (typeof t.at !== "number") return mark("query", t.state === "unavailable" ? "unavailable" : "not checked");
  return h("span.net", null, mark(shape, word, t.stale ? "still" : tone), t.stale && [" ", h("span.tag.warn", null, "stale")],
    " ", h("span.quiet", null, "as of ", when(t.at)));
}

export const networkNote = () => note("quiet", "Tailscale shows a saved status, not an SSH check. Update it on the OMS host with ", h("code", null, "oms machines --discover"), ".");

export const live = (run) => ["queued", "waiting", "starting", "running", "orphaned"].includes(run.status);

/// Whether this login may only look. As long as nobody has said, it is neither yes nor no.
export const reads = () => use("/overview").data?.read_only;

/// Says it to who hears the page, without a change to what is seen.
export const tell = (text) => { document.getElementById("said").textContent = text; };

/// What is known of a project; the overview leaves out archived ones.
export function project(id) {
  const at = (path) => use(path).data?.projects?.find((p) => p.id === id);
  return id && (at("/overview") ?? at("/projects?all=1"));
}

export const note = (tone, ...text) => h("p", { class: `note ${tone}`, role: tone === "bad" ? "alert" : null }, text);

/// Loading, failed, stale and there are four different things to see.
export function part(r, draw) {
  if (!r.data && !r.error) return h("p.note.quiet", { role: "status" }, "Loading\u2026");
  const again = () => h("button", { type: "button", onclick: () => refresh(r.path) }, "Try again");
  if (!r.data) return h("div.failed", null, note("bad", "Could not load this: ", r.error.message, "."), again());
  // A lost connection is told once, for the whole page.
  if (!r.error || r.error.kind === "network") return draw(r.data);
  const old = typeof r.data.now === "number" ? `This is from ${age(r.data.now)}.` : "";
  return [h("div.failed", null, note("warn", "Could not refresh: ", r.error.message, ". ", old), again()), draw(r.data)];
}

/// Whether the server says that it has no such thing: the core calls an unknown id a bad request.
export const unheard = (r) => !r.data && (r.error?.status === 404 || r.error?.status === 400);

/// How old a snapshot is. The server makes one within seconds of a change, and the page asks
/// once a minute: older than two minutes means that something is stuck.
const OLD = 120;
export function taken(data) {
  if (!data) return null;
  if (typeof data.snapshot_at !== "number") return h("span.quiet", null, "age unknown");
  const old = now() - data.snapshot_at > OLD;
  const text = `${old ? "Old: " : ""}as of ${age(data.snapshot_at)}`;
  return old ? mark("bang", text) : h("span.quiet", { title: stamp(data.snapshot_at) }, text);
}

export const title = (text, ...more) => h("div.title", null, h("h1", { tabindex: "-1" }, text), more);
export const section = (text, more, ...body) =>
  h("section", null, h("div.title", null, h("h2", null, text), more), body);
export const empty = (...text) => h("p.note.quiet", null, text);

/// Pairs of a name and a value; a null value leaves the pair out.
export const facts = (rows, cls) =>
  h("dl.facts", { class: cls }, rows.filter(([, v]) => v !== null && v !== undefined && v !== false).map(([name, value]) =>
    h("div", { "data-key": name }, h("dt", null, name), h("dd", null, value))));

/// A row of buttons of which one is chosen.
export const choice = (label, options, chosen, pick) =>
  h("div.choice", { role: "group", "aria-label": label }, options.map(([value, text]) =>
    h("button", { type: "button", "aria-pressed": String(value === chosen), onclick: () => pick(value) }, text)));

/// A table that becomes a list of named values on a narrow screen.
export const table = (label, heads, rows) =>
  h("table.sheet", { "aria-label": label },
    h("thead", null, h("tr", null, heads.map(([head, cls]) => h("th", { class: cls, scope: "col" }, head)))),
    h("tbody", null, rows.map(({ key, cells }) => h("tr", { "data-key": key }, cells.map((cell, i) =>
      h(i ? "td" : "th", { class: heads[i][1], scope: i ? null : "row", "data-head": heads[i][0] }, h("div", null, cell)))))));

/// Two letters for a project: of its first two words, or of its only one.
function letters(name) {
  const words = clean(name ?? "").split(/[^\p{L}\p{N}]+/u).filter(Boolean).flatMap((w) => w.split(/(?<=\p{Ll})(?=\p{Lu})/u));
  const two = words.length > 1 ? words.slice(0, 2).map((w) => [...w][0]) : [...(words[0] ?? "?")].slice(0, 2);
  return two.join("").toUpperCase();
}
const HUES = 10;
/// The mark of a project, which is the same wherever it is named. Its colour goes by when OMS first
/// saw it, so that a new project changes no other's.
export function tile(id, name) {
  const all = (use("/overview").data?.projects ?? []).toSorted((a, b) => (a.first_at ?? 0) - (b.first_at ?? 0) || (a.id < b.id ? -1 : 1));
  const at = all.findIndex((p) => p.id === id);
  return h("span.tile", { class: at < 0 ? "" : `h${at % HUES}`, "aria-hidden": "true" }, letters(name ?? all[at]?.name));
}

/// What the Pi of a project does, as the way into its conversation, and how many runs are at work.
function doing(p, all = []) {
  const runs = p.now?.counts.running;
  if (!all.length && !runs) return null;
  const of = ["asking", "working", "busy", "idle"].map((name) => all.filter((s) => s.state === name)).find((some) => some.length) ?? all;
  return h("p", null,
    all.length > 0 && h("a", { href: of.length === 1 ? to.session(of[0].id) : to.project(p.id), "aria-label": `${p.name}: Pi, ${known(of[0].state)}` },
      of[0].state === "asking" ? mark("diamond", "asks you") : state(of[0].state), of.length > 1 && ` ${of.length}`),
    runs > 0 && h("span.quiet", null, all.length ? some(runs, "run") : mark("half", some(runs, "run"))));
}

/// The projects in the sidebar; `current` is the one that the page is about.
export function sidebar(projects = [], current = null, session = false) {
  const open = new Map();
  if (projects.length) for (const s of use("/sessions").data?.sessions ?? []) {
    if (!open.has(s.project_id)) open.set(s.project_id, []);
    open.get(s.project_id).push(s);
  }
  const link = (p) => h("div", { "data-key": p.id, class: p.id === current ? "here" : null },
    h("a", { href: to.project(p.id), title: p.root, "aria-current": p.id !== current ? null : session ? "true" : "page" },
      tile(p.id, p.name), h("span", null, p.name ?? "unknown", [apart(p, projects)].filter(Boolean).map((above) => h("small", null, ` ${above}`))),
      p.waiting ? h("span.badge.num", { "aria-label": `${p.waiting} waiting` }, p.waiting) : null),
    doing(p, open.get(p.id)));
  const away = new Set(projects.filter((p) => p.id !== current && p.idle_temporary === true && !open.has(p.id)));
  return h("nav.projs", { "aria-label": "Projects" }, projects.filter((p) => !away.has(p)).map(link),
    away.size > 0 && h("details", { "data-key": "temporary" }, h("summary", null, `Temporary (${away.size})`), [...away].map(link)));
}

/// One thing in a list: a mark, what it is, less important facts below, and how it stands at the right.
export function line(what, attrs, { lead, text, meta, side }) {
  return h(what, attrs, lead, h("span.body", null, h("span.what", null, text),
    h("span.meta", null, [meta].flat(2).filter(Boolean).map((m) => (m instanceof Node ? m : h("span", null, m))))), h("span.side", null, side));
}

/// The name that a job was given, or else what it runs without the options before it.
const jobName = (j) => /(?:^|\s)(?:--job-name[= ]|-J ?)([^\s-]\S*)/.exec(j.task ?? "")?.[1]
  || (first(j.task) || "").replace(/^(?:-\S+\s+)+/, "").replace(/^[-\u2026]\S*$/, "") || (j.job ? `Job ${j.job}` : j.id);
/// What OMS started on other machines, as it last heard.
export const jobRow = (j) => line("a.row.job", { href: to.run(j.id), "data-key": j.id, title: j.line }, {
  lead: tile(j.project_id), text: h("b", null, jobName(j)),
  meta: [h("span.name", null, j.machine), j.job && `job ${j.job}`, h("span", null, "started ", when(j.started_at)), h("span.seen", null, "seen ", when(j.seen_at))],
  side: state(j.phase),
});
export const jobTable = (jobs) => h("div.rows", null, jobs.map(jobRow));

/// The beginning of a text without its marks, on one line.
const gist = (text) => clean(text).replace(/\[([^\]\n]{1,200})\]\([^)\s]{1,500}\)/g, "$1").replace(/[*`#>|]+/g, "").replace(/\s+/g, " ").trim().slice(0, 220);
/// What was last said, by whom.
export const lastly = (s) => s.last && [s.last.kind === "user" && h("span.quiet", null, "You: "), gist(s.last.text)];
export const model = (s) => h("span", { title: known(s.model) }, String(known(s.model)).split("/").at(-1));

/// An open conversation of Pi, with the name of its project where the page does not say it.
export const sessionRow = (s, where) => line("a.row.session", { class: where ? "" : "alone", href: to.session(s.id), "data-key": `${s.id} ${s.pid}`, title: s.directory }, {
  lead: where && tile(s.project_id, where),
  text: [h("b", null, s.name || where || "Conversation"), (s.name || !where) && where && h("span.quiet", null, ` ${where}`)],
  meta: [s.last && h("span.last", null, lastly(s)), model(s), s.terminal && `terminal ${s.terminal}`],
  side: [state(s.state), s.last?.at > 0 && h("span.age", null, when(s.last.at))],
});
/// Whether Pi can be started in the directory of a project.
export const opens = (p) => p?.presence === "here" && !p.replaced;
/// A session of OMS in tmux that does not answer to the web.
export const unreached = (o) => h("p.note.quiet", { "data-key": o.terminal }, h("b", null, o.terminal), " is not reachable from here: type /reload in it, or open it with ", h("code", null, `oms --session ${o.terminal}`), ".");

/// Where to talk to Pi itself, for a project in which it is open.
export const mobile = (project) => (project?.now?.sessions.length ? phone() : null);
export function phone() {
  const said = (...text) => h("p.note.quiet", null, text);
  return part(use("/pi"), (pi) => {
    if (!pi.installed) return said("To talk to Pi from here, add pi-mobile: ", h("code", null, "scripts/install.sh --with mobile"), ", then /remote in Pi.");
    if (!pi.answers) return said("No Pi session shares itself now. Type /remote in Pi.");
    if (!pi.url) return said("/remote in Pi shows its address. OMS did not find it when oms web started.");
    return [h("a", { href: pi.url, target: "_blank", rel: "noopener noreferrer" }, "Pi on the phone and in the browser (lists all sessions)"),
      said("A browser must be paired there once: /remote pair. One session can be left out of the list.")];
  });
}

const first = (text) => clean(text || "").trim().split("\n", 1)[0].slice(0, 300);

export function took(run) {
  if (typeof run.started_at !== "number") return null;
  if (typeof run.finished_at === "number") return span(run.finished_at - run.started_at);
  return live(run) ? span(now() - run.started_at) : "unknown";
}

/// What became of the patch of a run, or null without one.
export function decision(run) {
  const said = run.verdict?.replaceAll("_", " ");
  // Of a selection the core keeps no time of applying: the rest is still open.
  if (run.partially_applied) return said ? `${said}, partly applied` : "partly applied";
  if (run.applied_at) return "applied";
  if (said) return said;
  return !run.patch ? null : run.status === "succeeded" ? "patch not decided" : "partial patch";
}

/// A run that ended well while its check did not is no success to look at.
export const outcome = (run) => state(run.status === "succeeded" && run.verified && !run.verified.passed ? "verification_failed" : run.status);

/// Not an agent, but a command here or on another machine.
export const command = (run) => run.action === "job" || run.action === "remote";

export function runRow(run) {
  const who = command(run) ? (run.remote ? `on ${run.remote.machine}` : "on this computer") : `${known(run.model || run.served_model)}`;
  const said = decision(run);
  return line("a.row.run", { href: to.run(run.id), "data-key": run.id }, {
    text: [run.name ? h("b", null, `${first(run.name)}: `) : "", first(run.task) || "no task text"],
    meta: [known(run.action), who, took(run) ?? "not started", said && h("span.did", null, said)],
    side: [outcome(run), h("span.age", null, when(run.finished_at ?? run.created_at))],
  });
}

/// A run that is at work now, by what it does at this moment.
export const liveRow = (r, name) => line("a.row.at", { href: to.run(r.id), "data-key": r.id }, {
  lead: tile(r.project_id, name), text: command(r) ? h("code", null, first(r.task) || r.id) : first(r.task) || "no task text",
  // The last line that a command printed says little without the others.
  meta: command(r) ? known(name) : [h("span", null, known(r.model || r.provider)), h("span.last", null, first(r.activity) || known(r.status))],
  side: h("span.age", null, span(now() - r.at)),
});

/// Whether it waits for a yes or no. That cannot be put aside as seen.
export const decides = (item) => ["patch_review", "verification_failed", "goal_paused", "question"].includes(item.kind);

export function waitingRow(item, named = true) {
  const where = item.run ? to.run(item.run) : item.project_id ? to.project(item.project_id) : null;
  const why = item.why && item.why !== item.kind && item.why !== "unknown" && ` (${item.why.replaceAll("_", " ")})`;
  return line(where ? "a.row.wait" : "div.row.wait", { class: named ? "" : "alone", href: where, "data-key": `${item.kind} ${item.run || item.project_id || item.project}` }, {
    lead: named && tile(item.project_id, item.project),
    // What to do says itself beside a task: a patch is there to be reviewed.
    text: item.task ? first(item.task) : [item.next, why],
    meta: [named && h("span.name", null, known(item.project)), item.task && why && h("span", null, why.slice(2, -1))],
    side: [state(item.kind), h("span.age", null, when(item.at))],
  });
}

const PRESENCE = { gone: "directory gone", unreachable: "unreachable", unknown: "place unknown" };

/// The conversations of Pi that are open in a project and, with a state, those that are in it.
export const openIn = (p, state) => use("/sessions").data?.sessions.filter((s) => s.project_id === p.id && (!state || s.state === state)) ?? [];

function standing(p) {
  const c = p.now?.counts;
  if (p.waiting) return mark("diamond", some(p.waiting, "decision"));
  if (openIn(p, "asking").length) return mark("diamond", "Pi asks");
  if (c?.running) return mark("half", `${c.running} running`);
  if (c?.waiting) return mark("ring", `${c.waiting} waiting`);
  if (openIn(p, "working").length) return mark("half", "Pi works");
  if (c && c.failed + c.commands_failed) return mark("cross", `${c.failed + c.commands_failed} failed`);
  // Until its Pi was asked, or where that failed, nobody knows.
  return use("/sessions").data ? mark("dash", "quiet") : state("unknown");
}

/// Presence is told only where it is not the plain case.
export const flags = (p) => [
  p.pinned && h("span.tag", null, "pinned"),
  p.archived && h("span.tag", null, "archived"),
  p.presence !== "here" && h("span.tag.warn", null, PRESENCE[p.presence] || known(p.presence)),
  p.replaced && h("span.tag.warn", null, "replaced by another repository"),
];

/// The server joins the parts of a summary with dots.
export const summary = (p) => (p.now?.summary || "nothing within a week").split(" \u00b7 ");

export function projectRow(p) {
  return line("a.row.project", { href: to.project(p.id), "data-key": p.id }, {
    lead: tile(p.id, p.name), text: [h("b", null, known(p.name)), flags(p)],
    meta: [h("span.root", { title: p.root }, h("bdi", null, p.root || "known only from remote work")),
      [...new Map(openIn(p).map((s) => [s.model, model(s)])).values()], summary(p)],
    side: [standing(p), h("span.age", null, p.used_at ? when(p.used_at) : "unknown")],
  });
}

/// How much of a plan is left, as its provider last said it.
export function plan(q) {
  const valid = Number.isFinite(q.last_used) && q.last_used >= 0 && !(q.valid_until <= now());
  const left = valid ? Math.max(0, 100 - q.last_used) : null;
  const reset = typeof q.resets_at === "number" ? q.resets_at : null;
  // What was said before the window began anew says nothing of this one.
  const over = reset !== null && reset <= now();
  const percent = left > 0 && left < 1 ? "<1" : Math.floor(left);
  return h("div.plan", { "data-key": `${q.login} ${q.window}` },
    h("span.name", null, h("b", null, q.login), ` ${q.window}`), h("span.num", null, over ? "reset · unknown" : left === null ? "unknown" : `${percent}% left`),
    !over && left !== null && h("progress", { max: 100, value: left, class: left < 15 ? "bad" : left < 35 ? "warn" : "", "aria-label": `${q.login} ${q.window}, left` }),
    h("span.meta", null,
      h("span", null, reset === null ? "no reset known" : `${over ? "reset" : "resets"} ${age(reset)} \u00b7 ${stamp(reset).slice(0, 16)}`),
      h("span", null, "read ", when(q.last_at)), q.kept && h("span.tag", null, "old reading")));
}

export function tokens(u) {
  if (!u) return null;
  const least = (n, open) => `${open ? "at least " : ""}${short(n)}`;
  return `${least(u.input_tokens, u.input_incomplete)} in, ${least(u.output_tokens, u.output_incomplete)} out`;
}
