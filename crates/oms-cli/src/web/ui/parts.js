// Pieces that several views share.
import { age, clean, h, known, now, short, some, span, stamp, when } from "./dom.js";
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
  return h("div.net", null, mark(shape, word, t.stale ? "still" : tone), t.stale && [" ", h("span.tag.warn", null, "stale")],
    h("div.quiet", null, "as of ", when(t.at)));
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
  h("table", { "aria-label": label },
    h("thead", null, h("tr", null, heads.map(([head, cls]) => h("th", { class: cls, scope: "col" }, head)))),
    h("tbody", null, rows.map(({ key, cells }) => h("tr", { "data-key": key }, cells.map((cell, i) =>
      h(i ? "td" : "th", { class: heads[i][1], scope: i ? null : "row", "data-head": heads[i][0] }, h("div", null, cell)))))));

/// What OMS started on other machines, as it last heard.
export const jobTable = (jobs) => h("div.rows", null, jobs.map((j) => h("a.row.job", { href: to.run(j.id), "data-key": j.id },
  state(j.phase), h("span.name", null, j.machine), h("span.what", null, j.line), h("span.age.num", null, when(j.started_at)),
  h("span.seen.num", null, "seen ", when(j.seen_at)))));

/// An open conversation of Pi, with the name of its project where the page does not say it.
export const sessionRow = (s, where) => h("a.row.session", { class: where ? "" : "alone", href: to.session(s.id), "data-key": `${s.id} ${s.pid}` },
  state(s.state), h("span.name", null, h("b", null, s.name || "no name")), where && h("span.where", null, where),
  h("span.who", null, known(s.model)), h("span.root", { title: s.directory }, h("bdi", null, s.terminal ? `terminal ${s.terminal}` : s.directory)));
/// Whether Pi can be started in the directory of a project.
export const opens = (p) => p?.presence === "here" && !p.replaced;
/// A session of OMS in tmux that does not answer to the web.
export const unreached = (o) => h("p.note.quiet", { "data-key": o.terminal }, h("b", null, o.terminal), " is not reachable from here: type /reload in it, or open it with ", h("code", null, `oms --session ${o.terminal}`), ".");

/// Where to talk to Pi itself, for a project in which it is open.
export function mobile(project) {
  if (!project?.now?.sessions.length) return null;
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
  return h("a.row.run", { href: to.run(run.id), "data-key": run.id },
    outcome(run),
    h("span.what", null, h("b", null, known(run.action)), " ", run.name ? `${first(run.name)}: ` : "", first(run.task) || "no task text"),
    h("span.who", null, who),
    h("span.did", null, decision(run)),
    h("span.took.num", null, took(run) ?? "not started"),
    h("span.age.num", null, when(run.finished_at ?? run.created_at)));
}

/// Whether it waits for a yes or no. That cannot be put aside as seen.
export const decides = (item) => ["patch_review", "verification_failed", "goal_paused", "question"].includes(item.kind);

export function waitingRow(item, named = true) {
  const where = item.run ? to.run(item.run) : item.project_id ? to.project(item.project_id) : null;
  return h(where ? "a.row.wait" : "div.row.wait", { class: named ? "" : "alone", href: where, "data-key": `${item.kind} ${item.run || item.project_id || item.project}` },
    state(item.kind),
    named && h("span.name", null, known(item.project)),
    h("span.what", null, item.next, item.why && item.why !== item.kind && item.why !== "unknown" && h("span.quiet", null, ` (${item.why.replaceAll("_", " ")})`)),
    h("code.id", null, item.run),
    h("span.age.num", null, when(item.at)));
}

const PRESENCE = { gone: "directory gone", unreachable: "unreachable", unknown: "place unknown" };

function standing(p) {
  const c = p.now?.counts;
  if (p.waiting) return mark("diamond", `${some(p.waiting, "decision")}`);
  if (c?.running) return mark("half", `${c.running} running`);
  if (c?.waiting) return mark("ring", `${c.waiting} waiting`);
  if (c && c.failed + c.commands_failed) return mark("cross", `${c.failed + c.commands_failed} failed`);
  return mark("dash", "quiet");
}

/// Presence is told only where it is not the plain case.
export const flags = (p) => [
  p.pinned && h("span.tag", null, "pinned"),
  p.archived && h("span.tag", null, "archived"),
  p.presence !== "here" && h("span.tag.warn", null, PRESENCE[p.presence] || known(p.presence)),
  p.replaced && h("span.tag.warn", null, "replaced by another repository"),
];

export function projectRow(p) {
  return h("a.row.project", { href: to.project(p.id), "data-key": p.id },
    h("span.name", null, h("b", null, known(p.name)), flags(p)),
    standing(p),
    h("span.root", { title: p.root }, h("bdi", null, p.root || "known only from remote work")),
    h("span.what", null, p.now?.summary || "nothing within a week"),
    h("span.age.num", null, p.used_at ? when(p.used_at) : "unknown"));
}

export function tokens(u) {
  if (!u) return null;
  const least = (n, open) => `${open ? "at least " : ""}${short(n)}`;
  return `${least(u.input_tokens, u.input_incomplete)} in, ${least(u.output_tokens, u.output_incomplete)} out`;
}
