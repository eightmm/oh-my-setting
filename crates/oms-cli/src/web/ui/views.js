// Every page but the one of a run. A view is {title, render()}; `draw` draws it again.
import { age, apart, count, h, icon, known, now, short, some, span, stamp, when } from "./dom.js";
import { get, refresh, use } from "./api.js";
import { Actions, Opening, ask, button } from "./act.js";
import { experiments } from "./bench.js";
import { changes, checkout, goals } from "./project.js";
import { aside, none, putAside, seen, setting } from "./notices.js";
import { broke, choice, decides, empty, facts, flags, fold, ill, jobRow, jobTable, lastly, line, liveRow, logins, mark, mobile, model, note, omsState, openIn, opens, part, projectRow, reads, runRow, section, sessionRow, stands, state, summary, table, taken, tile, title, to, troubles, unheard, unreached, waitingRow } from "./parts.js";

const waitingList = (items) => h("div.rows", null, items.map((i) => waitingRow(i)));

const whose = (item) => item.project_id ?? item.project;
/// The projects of these items by what tells them apart, each with a name that does so too.
function owners(items) {
  const known = use("/overview").data?.projects ?? [];
  const all = [...new Map(items.map((i) => [whose(i), i.project]))].map(([id, name]) => ({ id, name, root: known.find((p) => p.id === id)?.root }));
  const label = (p) => (all.some((o) => o !== p && o.name === p.name) ? `${p.name} ${apart(p, all) || p.id}` : p.name);
  return all.map((p) => [p.id, label(p)]).sort(([, a], [, b]) => (a < b ? -1 : 1));
}

/// Search, filter and order of a list of projects, kept while the page is open. What `more` makes stands beside them.
function projectList(draw, more) {
  let text = "";
  let only = "all";
  let by = "first";
  const FILTERS = {
    all: ["All", () => true], waiting: ["Needs you", (p) => p.waiting > 0 || openIn(p, "asking").length > 0],
    live: ["At work", (p) => (p.now && p.now.counts.running + p.now.counts.waiting > 0) || openIn(p, "working").length > 0],
    failed: ["Failed", (p) => p.now && p.now.counts.failed + p.now.counts.commands_failed > 0],
    away: ["Not here", (p) => p.presence !== "here" || p.replaced],
  };
  const used = (p) => p.used_at ?? 0;
  const ORDERS = {
    first: null, // as the server ranks them
    name: (a, b) => String(a.name).localeCompare(String(b.name)) || String(a.root).localeCompare(String(b.root)),
    used: (a, b) => used(b) - used(a),
  };
  return (r, none) => {
    const projects = r.data?.projects ?? [];
    const find = text.trim().toLowerCase();
    const found = projects.filter((p) => !find || [p.name, p.root, p.id].some((s) => String(s ?? "").toLowerCase().includes(find)));
    const shown = found.filter(FILTERS[only][1]);
    if (ORDERS[by]) shown.sort(ORDERS[by]);
    return [
      h("div.tools", null,
        h("input", { type: "search", "aria-label": "Search projects", placeholder: `Search projects${matchMedia("(hover: hover) and (pointer: fine)").matches ? " (/)" : ""}`, value: text, oninput: (e) => { text = e.target.value; draw(); } }),
        choice("Show", Object.entries(FILTERS).filter(([name, [, test]]) => name !== "away" || name === only || projects.some(test))
          .map(([name, [word, test]]) => [name, [word, r.data && h("span.num", null, ` ${found.filter(test).length}`)]]), only, (v) => { only = v; draw(); }),
        h("label", null, "Order ", h("select", { onchange: (e) => { by = e.target.value; draw(); } },
          h("option", { value: "first" }, "Needs you first"), h("option", { value: "used" }, "Last used"), h("option", { value: "name" }, "Name"))),
        more()),
      part(r, () => (shown.length ? h("div.rows", null, shown.map(projectRow))
        : projects.length ? empty("No project fits this search and filter.") : none)),
    ];
  };
}

const NONE = () => empty("OMS knows no project yet. One appears here after the first run in it.");

/// What waits is shown first, and only so much of it: the inbox has all.
const TOP = 4;
/// Runs at work that the overview names.
const AT_WORK = 6;

/// How it all stands, in words.
function standing(d) {
  const wait = d.inbox_total;
  const c = d.counts;
  if (!wait && !c.running) return "Overview";
  return [wait > 0 && h("span", null, `${some(wait, "decision")} for you`), wait && c.running ? ", " : "",
    c.running > 0 && h("span", null, `${count(c.running)} at work`)];
}

/// A project that has something to say: its conversations, and what is going on in it.
function card(p, talks, silent) {
  const c = p.now?.counts ?? {};
  const failed = (c.failed || 0) + (c.commands_failed || 0);
  return h("article.card", { "data-key": p.id },
    h("a.top", { href: to.project(p.id) }, tile(p.id, p.name), h("b", null, known(p.name)), h("span.age", null, p.used_at ? when(p.used_at) : null)),
    talks.map((s) => h("a.session", { href: to.session(s.id), "data-key": `${s.id} ${s.pid}`, title: s.directory },
      s.name && h("b", null, s.name), (s.last || !s.name) && h("span.last", null, s.last ? lastly(s) : "Open the conversation"),
      h("span.meta", null, state(s.state), model(s)))),
    silent.map((o) => h("p.session.quiet", { "data-key": o.terminal }, `Terminal ${o.terminal} is not reachable from here: type /reload in it.`)),
    (p.waiting > 0 || c.running > 0 || failed > 0 || c.done > 0) && h("a.tally", { href: p.waiting ? "#/inbox" : to.project(p.id) },
      p.waiting > 0 && mark("diamond", some(p.waiting, "decision")), c.running > 0 && mark("half", `${c.running} at work`),
      failed > 0 && mark("cross", `${failed} failed`), c.done > 0 && h("span.quiet", null, `${c.done} done`)));
}

/// The projects with an open conversation, work or a decision as cards, and the others by name.
function board(projects) {
  return part(use("/sessions"), (d) => {
    const talks = (p) => d.sessions.filter((s) => s.project_id === p.id);
    const silent = (p) => d.others.filter((o) => o.project_id === p.id);
    const failed = (p) => p.now?.counts.failed > 0 || p.now?.counts.commands_failed > 0;
    const up = (p) => talks(p).length + silent(p).length > 0 || p.waiting > 0 || p.now?.counts.running > 0 || failed(p);
    const rank = (p) => (p.waiting > 0 || talks(p).some((s) => s.state === "asking") ? 0 : talks(p).some((s) => s.state === "working") || p.now?.counts.running ? 1 : 2);
    const busy = projects.filter(up).sort((a, b) => rank(a) - rank(b) || (b.used_at ?? 0) - (a.used_at ?? 0));
    // One that only stands open is a line; the cards are for what goes on or waits.
    const still = (p) => rank(p) === 2 && silent(p).length === 0 && !failed(p);
    const rest = projects.filter((p) => !up(p));
    const names = h("div.names", null, rest.map((p) =>
      h("a", { href: to.project(p.id), "data-key": p.id, title: p.root }, tile(p.id, p.name), h("span", null, known(p.name)))));
    const ids = new Set(projects.map((p) => p.id));
    const lost = d.sessions.filter((s) => !ids.has(s.project_id));
    return [
      busy.some((p) => !still(p)) && h("div.cards", null, busy.filter((p) => !still(p)).map((p) => card(p, talks(p), silent(p)))),
      busy.some(still) && h("div.rows.open", null, busy.filter(still).flatMap((p) => talks(p).map((s) => sessionRow(s, p.name)))),
      lost.length > 0 && h("div.rows", null, lost.map((s) => sessionRow(s, s.directory))),
      d.others.filter((o) => !ids.has(o.project_id)).map(unreached),
      d.silent.map((s) => note("warn", `A Pi process (PID ${s.pid}) does not answer.`)),
      rest.length > 0 && h("div.calm", { "data-key": "other-projects" }, busy.length && rest.length > TOP
        ? fold("other-projects", false, `Other projects (${count(rest.length)})`, names) : names),
      !projects.length && NONE(),
      !d.sessions.length && !d.others.length && empty("No Pi session is open. ", h("code", null, "oms"), " in the directory of a project starts one."),
    ];
  });
}

/// Why there is no use to show, where there may be a card.
const NO_USE = { no_tool: "There is an NVIDIA GPU, but no nvidia-smi", fails: "Unknown, nvidia-smi fails" };
/// The cards of this computer as they are used now. Until that is known nothing holds a place for it.
function gpus() {
  const { data: d, error } = use("/gpu");
  if (!d) return error && error.kind !== "network" && section("GPUs here", null, empty(`Unknown: ${error.message}.`));
  if (d.state === "none") return null;
  const row = (c, i) => line("div.row", { "data-key": i }, { lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")), text: h("b", null, c.name), meta: c.usage.split(", ") });
  return section("GPUs here", d.looked_at && h("span.quiet", null, "as of ", when(d.looked_at)), d.state === "works"
    ? [h("div.rows", null, d.cards.map(row)), d.why && empty(`Not read again: ${d.why}.`)]
    : empty([NO_USE[d.state] ?? "Unknown", d.why].filter(Boolean).join(": "), "."));
}

/// What the runs of all providers used together. What no run reported is unknown, not none.
function spent(groups) {
  const sum = (key) => groups.reduce((n, g) => n + (g[key] ?? 0), 0);
  const runs = sum("runs");
  if (!runs) return empty("No worker ran this week.");
  const unmeasured = sum("unmeasured");
  const amount = (n, partly) => `${partly ? "at least " : ""}${short(n)}`;
  const tokens = (key, open) => (unmeasured === runs ? "unknown" : amount(sum(key), unmeasured > 0 || groups.some((g) => g[open])));
  const cached = groups.some((g) => typeof g.cached_tokens === "number");
  const partly = unmeasured > 0 || sum("cache_read_input") < sum("input_tokens") || groups.some((g) => g.input_incomplete);
  return h("p.spent", null, "This week ", h("b", null, some(runs, "worker run")), ": tokens in ", h("b", null, tokens("input_tokens", "input_incomplete")),
    cached && [", of them from the cache ", h("b", null, amount(sum("cached_tokens"), partly))], ", out ", h("b", null, tokens("output_tokens", "output_incomplete")));
}

/// What is left of each plan and what a week used, above everything else on the main page.
function remaining() {
  return h("section.quota", { "data-key": "quota" },
    h("div.title", null, h("h2", null, "Left in your plans"), h("a", { href: "#/usage" }, "Usage")),
    part(use("/usage?days=7&by=provider&plans=1"), ({ summary: s, plans, unreported }) => {
      const all = plans ?? s.quota ?? [];
      const silent = unreported ?? [];
      return [
        all.length ? logins(all)
          : empty("No plan readings yet. Run ", h("code", null, "oms status"), " on the OMS host to check your providers."),
        h("div.week", null, s.groups && spent(s.groups), silent.length > 0 && empty(`Remaining quota unknown: ${silent.join(", ")}.`)),
      ];
    }));
}

/// Agents by what they do. Commands say little by their text: how many of a project, and for how long.
function atWork(work, name) {
  const [agents, commands] = [work.filter((w) => w.provider), work.filter((w) => !w.provider)];
  const rows = [...agents.map((w) => liveRow(w, name(w.project_id))), ...[...new Set(commands.map((w) => w.project_id))].map((id) => {
    const all = commands.filter((w) => w.project_id === id);
    const longest = span(now() - Math.min(...all.map((w) => w.at)));
    return line("a.row.at", { href: to.project(id), "data-key": `commands ${id}` }, { lead: tile(id, name(id)), text: known(name(id)), meta: some(all.length, "command"), side: h("span.age", null, longest) });
  })];
  return rows.length > 0 && section("At work", null, h("div.rows", null, rows.slice(0, AT_WORK)),
    rows.length > AT_WORK && empty(`and ${count(rows.length - AT_WORK)} more, in their projects.`));
}

/// OMS connects to none of these.
const CLOSED = ["disabled", "expired"];
const usable = (d) => d.machines.filter((m) => !CLOSED.includes(m.state));

/// What of each cluster is out of service, said at the top. The page of the machine names all of it.
const NAMED = 2;
const outages = (d) => usable(d).filter((m) => m.off?.length > 0).map((m) =>
  h("a.off", { href: to.machine(m.name), "data-key": m.name }, `${m.name}: ${m.off.slice(0, NAMED).join("; ")}`,
    m.off.length > NAMED && ` and ${count(m.off.length - NAMED)} more`, ", ", when(m.looked_at)));

/// What went wrong without a failure, such as a lost connection, and was not put aside.
function odd({ items, total }) {
  const before = seen();
  const n = items.filter((i) => !decides(i) && !broke(i) && !before.has(aside(i))).length;
  return n > 0 && h("a", { href: "#/inbox" }, `${total > items.length ? "at least " : ""}${count(n)} more to look at`);
}

export function overview() {
  return {
    title: () => "Overview",
    render() {
      const r = use("/overview");
      return part(r, (d) => {
        const name = (id) => d.projects.find((p) => p.id === id)?.name;
        // What runs on another machine has a place of its own.
        const work = (d.live ?? []).filter((w) => w.action !== "remote");
        const c = d.counts;
        const failed = (c.failed || 0) + (c.commands_failed || 0);
        const waits = use("/inbox");
        const clusters = use("/machines");
        const failures = `${count(failed)} failed`;
        return h("div.home", null,
          h("header", null, h("h1", { tabindex: "-1" }, standing(d)),
            h("p.quiet", null, (c.done > 0 || failed > 0) && h("span", null, c.done > 0 && `${count(c.done)} done`,
              c.done && failed ? " and " : "", failed > 0 && h("a", { href: "#/inbox" }, failures), " in 24 hours"),
              waits.data && odd(waits.data), taken(d)),
            clusters.data && outages(clusters.data)),
          remaining(),
          d.inbox_total > 0 && h("section.first", { "data-key": "first" }, h("div.title", null, h("h2", null, "Needs you"), h("a", { href: "#/inbox" }, `All ${count(d.inbox_total)}`)),
            part(waits, (i) => waitingList(i.items.filter(decides).slice(0, TOP)))),
          h("div.beside", { "data-key": "beside" },
            atWork(work, name),
            gpus(),
            part(use("/jobs"), (j) => {
              const on = j.jobs.filter((x) => x.live);
              return on.length ? section("On other machines", h("a", { href: "#/jobs" }, "All jobs"), h("div.rows", null, on.slice(0, AT_WORK).map(jobRow))) : null;
            }),
            part(clusters, (m) => {
              const on = usable(m);
              const off = m.machines.length - on.length;
              return m.machines.length ? section("Machines", h("a", { href: "#/machines" }, `All ${count(m.machines.length)}`),
                h("div.rows", null, on.map(roomRow)), off > 0 && empty(`${some(off, "machine")} not in use.`)) : null;
            })),
          h("section.board", { "data-key": "board" }, h("div.title", null, h("h2", null, "Projects"), h("a", { href: "#/projects" }, `All ${count(d.projects.length)}`)), board(d.projects)));
      });
    },
  };
}

export function inbox(draw) {
  let only = "";
  return {
    title: () => "Inbox",
    render() {
      const r = use("/inbox");
      const tools = (...more) => h("div.tools", { "data-key": "tools" }, more, !none() && setting(draw),
        reads() && h("span.quiet", null, "This page only reads. To decide, open /oms in Pi."));
      return [title("Inbox", taken(r.data)), part(r, (d) => {
        if (!d.items.length) return [tools(), empty("Nothing needs you.")];
        const all = owners(d.items);
        const one = all.some(([id]) => id === only);
        const here = one ? d.items.filter((i) => whose(i) === only) : d.items;
        const wanted = here.filter(decides);
        const before = seen();
        const [old, news] = [true, false].map((was) => here.filter((i) => !decides(i) && before.has(aside(i)) === was));
        const put = (keys) => { putAside(keys, d.items); draw(); };
        return [
          tools(all.length > 1 && h("label", null, "Project ", h("select", { onchange: (e) => { only = e.target.value; draw(); } },
              h("option", { value: "", selected: !one }, "all"), all.map(([id, name]) => h("option", { value: id, selected: id === only }, name))))),
          section("Needs you", null, wanted.length ? waitingList(wanted) : empty("Nothing to decide.")),
          news.length > 0 && fold("inbox news", !wanted.length, troubles(news),
            h("div.tools", null, h("button", { type: "button", onclick: () => put(new Set([...seen(), ...news.map(aside)])) }, `Mark ${count(news.length)} as seen`)), waitingList(news)),
          old.length > 0 && fold("inbox seen", false, `${count(old.length)} seen in this browser`,
            h("div.tools", null, h("button", { type: "button", onclick: () => put(new Set([...seen()].filter((k) => !old.some((i) => aside(i) === k)))) }, "Show as new")), waitingList(old)),
          d.total > d.items.length && empty(`The first ${count(d.items.length)} of ${count(d.total)}.`),
        ];
      }), none() && empty(none())];
    },
  };
}

export function projects(draw) {
  let all = false;
  const list = projectList(draw, () => h("label.check", null, h("input", { type: "checkbox", checked: all, onchange: (e) => { all = e.target.checked; draw(); } }), " Archived too"));
  return {
    title: () => "Projects",
    render() {
      const r = use(all ? "/projects?all=1" : "/projects");
      return [title("Projects", taken(r.data)), list(r, NONE())];
    },
  };
}

const PAGE = 50;
const MOST = 200;

/// The runs of one project: the first page is refreshed, and of the older ones those that
/// events name.
function runList(id, draw) {
  const path = `/projects/${encodeURIComponent(id)}/runs`;
  const runs = new Map();
  const late = new Map(); // read by themselves now, and whether they changed again since
  let read = null; // the first page that was last taken in
  let next = null; // where older ones begin
  let busy = false;
  let error = null;
  const take = (page) => page.runs.forEach((r) => runs.set(r.id, r));
  /// `page` begins with the newest run. What is held stays only if it goes on after it: between
  /// two pages that do not meet there are runs that nobody would ask for.
  function top(page) {
    const ids = new Set(page.runs.map((r) => r.id));
    const held = [...runs.keys()];
    if (!page.next || !held.some((id) => ids.has(id)) || held.every((id) => ids.has(id))) {
      runs.clear();
      next = page.next;
    }
    take(page);
  }
  async function older(limit, before) {
    if (busy) return;
    busy = true;
    error = null;
    draw();
    try {
      const page = await get(`${path}?limit=${limit}${before ? `&before=${encodeURIComponent(before)}` : ""}`);
      if (!before) top(page);
      else if (before === next) {
        take(page);
        next = page.next;
      }
    } catch (e) { error = e; }
    busy = false;
    draw();
  }
  /// One below the first page has changed.
  async function reread(id) {
    if (late.has(id)) { late.set(id, true); return; }
    try {
      do {
        late.set(id, false);
        const { run } = await get(`/runs/${encodeURIComponent(id)}`);
        if (runs.has(id)) runs.set(id, run);
      } while (late.get(id));
    } catch { /* it stays as it was read last, until the list is read again */ }
    late.delete(id);
    draw();
  }
  return {
    render() {
      const r = use(`${path}?limit=${PAGE}`);
      if (r.data && read !== r.data) {
        read = r.data;
        top(read);
      }
      return part(r, () => {
        const rows = [...runs.values()].sort((a, b) => b.created_at - a.created_at || (a.id < b.id ? 1 : -1));
        if (!rows.length) return empty("OMS keeps no run of this project.");
        return [h("div.rows", null, rows.map(runRow)),
          error && note("bad", "Could not load older runs: ", error.message, "."),
          next ? h("button", { type: "button", disabled: busy, onclick: () => older(PAGE, next) }, busy ? "Loading\u2026" : "Show older runs")
            : empty(`${some(rows.length, "run")}, all that OMS keeps.`)];
      });
    },
    event(name, e) {
      if (name === "gone") runs.delete(e.id);
      else if (name === "run" && runs.has(e.id) && !read.runs.some((r) => r.id === e.id)) reread(e.id);
    },
    reset() { if (runs.size > PAGE) older(Math.min(MOST, runs.size)); },
  };
}

/// Why a project is not to be left out of the list now. The server looks again, and decides.
function inUse(p, talks) {
  const c = p.now?.counts;
  if (p.pinned) return "it is pinned";
  if (p.waiting > 0) return "something in it waits for you";
  if (p.now?.sessions?.length || [...(talks.sessions ?? []), ...(talks.others ?? [])].some((s) => s.project_id === p.id)) return "a session is open in it";
  if (c?.running > 0 || c?.waiting > 0) return "work in it is running or queued";
  return p.now?.goals?.active > 0 ? "a goal in it is active" : null;
}

/// Leaving a project out of the list, and listing it again: each only after a question.
function listing(p, actions) {
  if (reads() !== false) return null;
  const [verb, word, yes, meanwhile] = p.archived ? ["unarchive", "Restore to the list\u2026", "Restore project", "Restoring it\u2026"]
    : ["archive", "Archive\u2026", "Archive project", "Archiving it\u2026"];
  const talks = use("/sessions").data;
  const why = !p.archived && talks ? inUse(p, talks) : null;
  const go = async () => {
    await actions.send("list", p.archived ? "Restoring" : "Archiving", meanwhile, verb, {}, ({ result }) =>
      ["good", result === "archived" ? "Archived. Nothing was deleted or stopped." : result === "restored" ? "Restored to the list." : "It was so already; nothing was changed."]);
    refresh("/projects");
    refresh("/projects?all=1");
  };
  const question = () => ask(p.archived ? `Restore ${known(p.name)} to the list?` : `Archive ${known(p.name)}?`, [
    h("p", null, p.archived ? "It is listed again." : "It is left out of the project list and the overview. No file or run is deleted and nothing is stopped. You can restore it from this page."),
  ], yes, go);
  return section("Project list", null,
    h("div.tools", null, button(word, question, actions.busy || why || (!p.archived && !talks))),
    why && h("p.note.quiet", null, `It cannot be archived while ${why}.`),
    actions.told({}, "list"));
}

const WHERE = { here: "on this computer", gone: "its directory is gone", unreachable: "its disk is unreachable now", unknown: "unknown" };

export function project(id, draw) {
  const list = runList(id, draw);
  const bench = experiments(id, draw);
  const opening = new Opening(id, draw);
  const listed = new Actions(id, draw, `/projects/${encodeURIComponent(id)}`);
  let name = id;
  /// The conversations that are open in it, and a way to open one where there is none.
  const talks = (p) => section("Pi sessions", null, part(use("/sessions"), (d) => {
    const mine = d.sessions.filter((s) => s.project_id === id);
    const old = d.others.filter((o) => o.project_id === id);
    const known = new Set([...mine, ...old].map((s) => s.terminal));
    const rest = (p.now?.sessions ?? []).filter((s) => !known.has(s.name));
    const none = !mine.length && !old.length && !rest.length;
    return [
      mine.length > 0 && h("div.rows", null, mine.map((s) => sessionRow(s))),
      old.map(unreached),
      rest.length > 0 && h("ul.plain", null, rest.map((s) => h("li", null, h("b", null, s.name), ` ${some(s.terminals, "terminal")}, used `, when(s.used_at), ". No Pi answers there."))),
      none && empty("None open."),
      none && opens(p) && reads() === false && h("div.tools", null, button("Open Pi here\u2026", () => opening.ask(p, (s) => { location.hash = to.session(s.id); }), opening.busy)),
      opening.told({}, "open"),
      mobile(p),
    ];
  }));
  return {
    title: () => name,
    up: () => "#/projects",
    render() {
      const r = use(`/projects/${encodeURIComponent(id)}`);
      if (unheard(r)) return [title("Project ", h("code", null, id)), note("warn", "OMS knows no project with this id."),
        h("a", { href: "#/projects" }, "Go to the projects")];
      if (r.data) name = String(known(r.data.project.name));
      return [title(name, r.data && flags(r.data.project), taken(r.data), tile(id, name)), part(r, ({ project: p }) => {
        const waits = use("/inbox");
        const cut = waits.data?.total > waits.data?.items.length;
        const all = waits.data?.items.filter((i) => i.project_id === id) || [];
        const mine = all.filter(decides);
        // The inbox says of a goal only since when it waits.
        const aim = (i) => i.kind === "goal_paused" && use(`/projects/${encodeURIComponent(id)}/goals`).data?.goals.find((g) => g.state === "paused" && g.touched_at === i.at)?.objective;
        const news = all.filter((i) => !decides(i));
        const runs = use("/overview").data?.live?.filter((w) => w.project_id === id && w.action !== "remote") ?? [];
        const work = use("/jobs");
        const jobs = work.data?.jobs.filter((j) => j.project_id === id) || [];
        return [
          fold(`about ${id}`, false, ["Details ", h("span.quiet", null, p.root)], facts([
            ["Directory", h("code", null, p.root || "unknown: known only from remote work")],
            ["Place", [WHERE[p.presence] || known(p.presence), p.replaced && ". Another repository is there now"]],
            ["Checkout", checkout(p)],
            ["Linked worktrees", count(p.linked)],
            ["Last used", [p.used_at ? when(p.used_at) : "unknown",
              p.last_possible_use > (p.used_at ?? 0) && h("div.quiet", null, `maybe as late as ${age(p.last_possible_use)}`)]],
            ["First seen", typeof p.first_at === "number" ? stamp(p.first_at) : "unknown"],
            ["Summary", h("div.meta", null, summary(p).map((part) => h("span", null, part)))],
          ], "wide")),
          p.waiting || mine.length ? section("Needs you", null, part(waits, () => (mine.length ? [
            h("div.rows", null, mine.map((i) => waitingRow({ ...i, task: i.task ?? aim(i) }, false))),
            reads() && h("p.note.quiet", null, "To decide, open the Agent Hub with /oms in Pi, in this project."),
            cut && mine.length < p.waiting && note("warn", `This is what the inbox lists of it, and that is cut: it holds ${count(waits.data.items.length)} of ${count(waits.data.total)}. ${some(p.waiting, "decision")} in all here.`),
          ] : empty(`${some(p.waiting, "decision")} here, older than what the inbox lists. See them in Pi with /oms.`)))) : null,
          talks(p),
          runs.length > 0 && section("At work", null, h("div.rows", null, runs.map((w) => liveRow(w, null, false)))),
          news.length > 0 && fold(`news ${id}`, false, [cut && "At least ", troubles(news)], h("div.rows", null, news.map((i) => waitingRow(i, false)))),
          goals(id, p.root),
          jobs.length || work.error ? section("Started on other machines", null, part(work, () => jobTable(jobs))) : null,
          bench.render(),
          changes(id, p.root),
          section("Runs", null, list.render()),
          listing(p, listed),
        ];
      })];
    },
    event: list.event,
    reset: list.reset,
    close() { listed.close(); opening.close(); },
  };
}

/// Slurm has names like nvidia_geforce_rtx_4070.
const free = (gpus) => {
  const some = gpus.filter((g) => g.free).map((g) => `${g.free} \u00d7 ${g.kind.replace(/^nvidia_|geforce_/g, "").replaceAll("_", " ")}`);
  return some.length ? `GPUs free: ${some.join(", ")}` : "No GPU free";
};
/// For the main page: what is free there and what is wrong. What it is good for stands on its page.
const roomRow = (m) => line("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, {
  lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")), text: h("b", null, m.name),
  meta: [h("span.what", null, m.gpus?.length ? free(m.gpus) : m.hardware || "OMS has not looked at it yet."), ill(m, false), stands(m)],
});
/// How it last stood, what it is good for and what is wrong with it. Its own page has the rest.
const machineRow = (m) => line("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, {
  lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")), text: h("b", null, m.name),
  meta: CLOSED.includes(m.state) ? [m.tailscale?.os, m.role] : [stands(m), ill(m), m.gpus?.length > 0 && h("span.free", null, free(m.gpus)), h("span.what", null, m.note || m.hardware || "OMS has not looked at it yet.")],
  side: m.state === "expired" && omsState(m.state),
});

export function machines() {
  return {
    title: () => "Machines",
    render() {
      const r = use("/machines");
      return [title("Machines", button("Reload list", () => refresh(r.path))), part(r, (d) => {
        const on = usable(d);
        const closed = d.machines.filter((m) => !on.includes(m));
        return [
          h("p.note.quiet", null, "As OMS last heard of them. This page connects to no machine."),
          on.length > 0 && h("div.rows", null, on.map(machineRow)),
          !d.machines.length && empty("No machine is configured. Machines are added in the OMS configuration."),
          closed.length > 0 && fold("machines closed", !on.length, `${some(closed.length, "machine")} that OMS does not connect to`, h("div.rows", null, closed.map(machineRow))),
          d.local && section("This computer", d.local.looked_at && h("span.quiet", null, "as of ", when(d.local.looked_at)), h("p.note", null, known(d.local.hardware))),
        ];
      })];
    },
  };
}

export function jobs() {
  return {
    title: () => "Jobs",
    render() {
      return [title("Jobs"), part(use("/jobs"), (d) => {
        const [live, over] = [true, false].map((is) => d.jobs.filter((j) => Boolean(j.live) === is));
        return [
          h("p.note.quiet", null, "What OMS started on other machines, as it last heard. This page asks none of them."),
          live.length > 0 && section("Not ended", null, jobTable(live)),
          over.length > 0 && section("Ended", null, jobTable(over)),
          !d.jobs.length && empty("OMS has started nothing on another machine."),
        ];
      })];
    },
  };
}

const BY = [["provider", "Provider"], ["login", "Login"], ["model", "Model"], ["route", "Login and model"], ["action", "Action"]];
const DAYS = [[1, "1 day"], [7, "7 days"], [30, "30 days"], [90, "90 days"]];
const share = (s) => (s.of ? `${count(s.yes)} of ${count(s.of)}` : "none");

export function usage(draw) {
  let days = 7;
  let by = "provider";
  let all = false; // on a phone, which else shows the first few numbers of each
  /// What a run did not report is in no sum.
  const amount = (g, n, open) => (g.unmeasured && g.unmeasured === g.runs ? "unknown" : [(open || g.unmeasured > 0) && "at least ", short(n)]);
  const group = (g) => ({
    key: g.key,
    cells: [known(g.key), count(g.runs), count(g.succeeded),
      [count(g.failed), Object.keys(g.failures).length ? h("div.quiet", null, Object.entries(g.failures).map(([k, n]) => `${k.replaceAll("_", " ")} ${n}`).join(", ")) : null],
      count(g.cancelled), g.median_secs === null ? "unknown" : span(g.median_secs),
      amount(g, g.input_tokens, g.input_incomplete), amount(g, g.output_tokens, g.output_incomplete), short(g.cached_tokens),
      count(g.unmeasured), share(g.verified), share(g.adopted)],
  });
  const n = "num";
  const more = "num more";
  return {
    title: () => "Usage",
    render() {
      return [title("Usage"),
        h("div.tools", null, choice("Period", DAYS, days, (v) => { days = v; draw(); }), choice("Grouped by", BY, by, (v) => { by = v; draw(); })),
        part(use(`/usage?days=${days}&by=${by}`), ({ summary: s }) => [
          section("Left in your plans", h("span.quiet", null, "as each provider last said it"), s.quota.length ? logins(s.quota) : empty("No provider reported its plan in this period.")),
          section("Runs that ended", [h("span.quiet", null, `since ${stamp(s.since).slice(0, 10)}`), s.groups.length > 0 && h("button.narrow", { type: "button", onclick: () => { all = !all; draw(); } }, all ? "Fewer numbers" : "All numbers")],
            s.groups.length ? table("Runs that ended", [[BY.find(([k]) => k === by)[1]], ["Runs", n], ["Succeeded", more], ["Failed", n], ["Cancelled", more], ["Median time", more],
              ["Input tokens", n], ["Output tokens", n], ["Of input cached", more], ["Runs without a token count", more], ["Checks passed", more], ["Patches taken", more]], s.groups.map(group), all)
              : empty("No run ended in this period.")),
        ])];
    },
  };
}
