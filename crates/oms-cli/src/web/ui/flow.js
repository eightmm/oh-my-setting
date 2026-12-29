// "What runs where" on the main page: each project with what it does, joined by a line to the
// place where that runs. All of it is from records that the page reads anyway.
import { age, h, known, some, when } from "./dom.js";
import { CLOSED, first, jobName, line, mark, model, state, tile, to, tone } from "./parts.js";

/// Projects on the one side and places on the other, and the rows of one project.
const MOST = 8;
const ROWS = 4;
/// How long a job that failed is work that stopped, and not the past.
const DAY = 86_400;
/// More of one kind than this, for one project, in one state and at one place, are one row.
const ALONE = { conversation: 3, agent: 3, command: 1, job: 1 };
const RANK = ["bad", "warn", "live", "still"];
const DOWN = ["unreachable", "offline", "login_required", ...CLOSED];

/// One entry for each thing that goes on: whose it is, where it runs and how it stands.
function works({ live, sessions, jobs, seen, at }) {
  const all = [];
  for (const s of sessions) if (s.state !== "idle")
    all.push({ kind: "conversation", id: `${s.id} ${s.pid}`, project: s.project_id, directory: s.directory, place: "pi", state: s.state, text: s.name || "Conversation", more: model(s), href: to.session(s.id) });
  for (const w of live) {
    // What runs on another machine is told by the jobs.
    if (w.action === "remote") continue;
    const agent = w.action !== "job";
    all.push({ kind: agent ? "agent" : "command", id: w.id, project: w.project_id, place: agent ? `login ${known(w.provider)}` : "commands", state: w.status, at: w.at,
      text: agent ? first(w.task) || "no task text" : "1 command", more: agent && first(w.activity), href: to.run(w.id) });
  }
  // One that failed counts until the project sends the next one there, or somebody has seen it.
  const newest = new Map();
  for (const j of jobs) {
    const key = `${j.project_id} ${j.machine}`;
    if (!(newest.get(key)?.started_at >= j.started_at)) newest.set(key, j);
  }
  const stopped = (j) => ["failed", "unknown"].includes(j.phase) && newest.get(`${j.project_id} ${j.machine}`) === j && at - j.seen_at < DAY && !seen.has(j.id);
  for (const j of jobs) if (j.live || stopped(j))
    all.push({ kind: "job", id: j.id, project: j.project_id, place: `machine ${j.machine}`, state: j.phase === "unknown" ? "lost" : j.phase, at: j.live ? j.started_at : j.seen_at, text: jobName(j), more: first(j.why), href: to.run(j.id) });
  for (const w of all) w.tone = w.state === "lost" ? "warn" : tone(w.state);
  return all;
}

/// The rows of one project, what stopped first.
function rows(mine) {
  const alike = Map.groupBy(mine, (w) => `${w.kind} ${w.place} ${w.state}`);
  return [...alike].flatMap(([key, all]) => {
    if (all.length <= ALONE[all[0].kind]) return all.map((w) => ({ ...w, n: 1 }));
    const [{ kind, project, place, state, tone }] = all;
    return [{ kind, project, place, state, tone, n: all.length, id: `${project} ${key}`, at: Math.min(...all.map((w) => w.at)), text: some(all.length, kind),
      more: kind === "job" && [...new Set(all.map((w) => w.text))].slice(0, ROWS).join(", "), href: project ? to.project(project) : kind === "job" ? "#/jobs" : all[0].href }];
  }).sort((a, b) => RANK.indexOf(a.tone) - RANK.indexOf(b.tone));
}

function place(key, machines) {
  if (key === "pi") return { key, name: "Pi", href: "#/projects", here: true };
  if (key === "commands") return { key, name: "Commands", href: "#/projects", here: true };
  const name = key.slice(key.indexOf(" ") + 1);
  if (key.startsWith("login ")) return { key, name, href: "#/usage", here: true };
  const m = machines.find((o) => o.name === name);
  return { key, name, href: to.machine(name), here: false, down: DOWN.includes(m?.state) ? m.state : null, partly: m?.off?.length > 0 };
}

/// Who works, where, and what joins them: {projects, places, rows, hidden}. `projects` are in the order
/// that the server gives them, and `seen` are the runs that somebody has put aside.
export function gather({ projects = [], live = [], sessions = [], jobs = [], machines = [], seen = new Set(), at = 0 }) {
  const by = Map.groupBy(works({ live, sessions, jobs, seen, at }), (w) => w.project ?? w.directory ?? "");
  const order = new Map(projects.map((p, i) => [p.id, i]));
  const all = [...by].sort(([a], [b]) => (order.get(a) ?? order.size) - (order.get(b) ?? order.size)).map(([key, mine]) => {
    const p = projects.find((p) => p.id === key);
    const made = rows(mine);
    const shown = made.length > ROWS ? made.slice(0, ROWS - 1) : made;
    return { key, name: p?.name ?? (mine[0].project ? "Unlisted project" : key.split("/").at(-1) || "No known project"), href: mine[0].project ? to.project(key) : shown[0].href,
      rows: shown, more: made.slice(shown.length).reduce((n, r) => n + r.n, 0) };
  });
  const shown = all.slice(0, MOST);
  const lines = shown.flatMap((p) => p.rows);
  // Those of this computer stand together, each near to what leads to it.
  const middle = (key) => { const at = lines.flatMap((r, i) => (r.place === key ? [i] : [])); return at.reduce((a, b) => a + b, 0) / at.length; };
  const used = [...new Set(lines.map((r) => r.place))].sort((a, b) => middle(a) - middle(b)).map((key) => place(key, machines));
  const idle = machines.filter((m) => m.off?.length && !CLOSED.includes(m.state)).map((m) => `machine ${m.name}`).filter((key) => !used.some((p) => p.key === key));
  let places = lines.length ? [...used.filter((p) => p.here), ...used.filter((p) => !p.here), ...idle.map((key) => place(key, machines))] : [];
  if (places.length > MOST) {
    const rest = places.slice(MOST - 1);
    places = [...places.slice(0, MOST - 1), { key: "rest", name: `${rest.length} more`, href: "#/machines", here: rest[0].here, partly: rest.some((p) => p.partly || p.down) }];
    for (const r of lines) if (rest.some((p) => p.key === r.place)) r.place = "rest";
  }
  for (const p of places) p.n = lines.filter((r) => r.place === p.key && r.tone !== "bad" && r.state !== "lost").reduce((n, r) => n + r.n, 0);
  // What runs where nobody can look may run no more.
  for (const r of lines) if (r.tone === "live" && places.find((p) => p.key === r.place).down) r.tone = "warn";
  return { projects: shown, places, rows: lines, hidden: all.length - shown.length };
}

// ---- The drawing. Heights are the same here and in app.css, so nothing has to be measured: the lines
// are drawn in a box as high as both sides, and stretched to its width.

const HEAD = 42;
const ROW = 48;
const REST = 40;
const GAP = 14;
const PLACE = 68;

/// The lines as {row, d, width}, and how high all of it is.
export function wires({ projects, places, rows }) {
  const high = projects.map((p) => HEAD + p.rows.length * ROW + (p.more ? REST : 0));
  const left = high.reduce((a, b) => a + b, 0) + (projects.length - 1) * GAP;
  const height = Math.max(left, places.length * PLACE);
  let top = (height - left) / 2;
  const from = new Map();
  projects.forEach((p, i) => {
    p.rows.forEach((r, j) => from.set(r, top + HEAD + (j + 0.5) * ROW));
    top += high[i] + GAP;
  });
  const cell = height / places.length;
  return { height, lines: rows.map((row) => {
    const mates = rows.filter((r) => r.place === row.place);
    const y = from.get(row);
    // They end beside each other, not in one point.
    const end = (places.findIndex((p) => p.key === row.place) + 0.5) * cell + (mates.indexOf(row) - (mates.length - 1) / 2) * Math.min(8, 28 / mates.length);
    return { row, width: Math.min(6, 2 + Math.log2(row.n)).toFixed(1), d: `M0 ${y.toFixed(1)}C50 ${y.toFixed(1)} 50 ${end.toFixed(1)} 100 ${end.toFixed(1)}` };
  }) };
}

function svg(tag, attrs, ...children) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attrs)) if (value !== null) node.setAttribute(name, value);
  node.append(...children);
  return node;
}

const WORDS = { asking: () => mark("diamond", "asks you"), lost: () => mark("query", "result unknown", "warn"), login_required: () => mark("bang", "needs login") };
const said = (name) => (WORDS[name] ?? (() => state(name)))();

export class Flow {
  constructor(draw) {
    this.draw = draw;
    this.lit = null; // the key of what is pointed at, whose lines stand out
    this.el = null;
  }

  render(data) {
    const all = gather(data);
    if (!all.rows.length) return h("p.note.quiet", null, "Nothing runs now.");
    const { height, lines } = wires(all);
    // What was pointed at may have ended.
    const lit = [...all.rows.map((r) => r.id), ...all.projects.map((p) => p.key), ...all.places.map((p) => p.key)].includes(this.lit) ? this.lit : null;
    const own = (r) => r.project ?? r.directory ?? "";
    const on = (r) => (lit !== null && [r.id, r.place, own(r)].includes(lit) ? "on" : "");
    const named = (key) => all.places.find((p) => p.key === key);
    const row = (r) => line("a.row.work", { class: `${r.tone} ${on(r)}`, href: r.href, "data-key": r.id, "data-lit": r.id }, {
      text: r.text, meta: [said(r.state), r.at && h("span.age", null, r.tone === "bad" || r.state === "lost" ? when(r.at) : age(r.at).replace(" ago", "")), r.more && h("span.last", null, r.more),
        h("span.unseen", null, ` on ${named(r.place).name}${named(r.place).here ? ", this computer" : ""}`)] });
    const spot = (p, i) => h("div", { "data-key": p.key }, h("div", null,
      i === all.places.findIndex((o) => o.here === p.here) && h("span.whose", null, p.here ? "This computer" : "Other machines"),
      h("a.place", { title: p.name, class: `${p.down || p.partly ? "ill" : ""} ${lit === p.key || all.rows.some((r) => r.place === p.key && on(r)) ? "on" : ""}`, href: p.href, "data-lit": p.key },
        h("b", null, p.name), p.n > 1 && h("span.num.quiet", { "aria-label": `${p.n} at work` }, p.n),
        p.down ? said(p.down) : p.partly && mark("bang", "partly down"))));
    return [h("div.flow", { class: lit === null ? "" : "lit" },
      h("div.from", null, all.projects.map((p) => h("article", { "data-key": p.key },
        h("a.top", { href: p.href, "data-lit": p.key }, tile(p.key, p.name), h("b", null, p.name)), p.rows.map(row),
        p.more > 0 && h("a.rest", { href: p.href }, `and ${p.more} more`)))),
      // The rows are the same links, with words.
      h("div.wires", { "aria-hidden": "true" }, svg("svg", { viewBox: `0 0 100 ${height}`, preserveAspectRatio: "none" }, ...lines.map(({ row: r, d, width }) =>
        svg("a", { class: `${r.tone} ${on(r)}`, href: r.href, tabindex: "-1", "data-key": r.id, "data-lit": r.id },
          svg("path", { class: "reach", d }), svg("path", { class: "wire", d, "stroke-width": width }), ...(r.tone === "live" ? [svg("path", { class: "pulse", d, "stroke-width": width })] : []))))),
      h("div.to", { role: "group", "aria-label": "Places" }, all.places.map(spot))),
    all.hidden > 0 && h("p.note.quiet", null, h("a", { href: "#/projects" }, `and ${some(all.hidden, "more project")}`))];
  }

  /// Follows the pointer and the focus over the picture.
  drawn(main) {
    const el = main.querySelector(".flow");
    if (!el || el === this.el) return;
    this.el = el;
    const light = (key) => { if (key !== this.lit) { this.lit = key; this.draw(); } };
    const at = (e) => light(e.target.closest("[data-lit]")?.dataset.lit ?? null);
    for (const name of ["pointerover", "focusin"]) el.addEventListener(name, at);
    for (const name of ["pointerleave", "focusout"]) el.addEventListener(name, () => light(null));
  }
}
