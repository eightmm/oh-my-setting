// Every page but the one of a run. A view is {title, render()}; `draw` draws it again.
import { age, apart, count, h, icon, known, short, some, span, stamp, when } from "./dom.js";
import { get, refresh, use } from "./api.js";
import { Actions, Opening, ask, button } from "./act.js";
import { experiments } from "./bench.js";
import { changes, checkout, goals } from "./project.js";
import { aside, putAside, seen, setting } from "./notices.js";
import { choice, decides, empty, facts, flags, jobRow, jobTable, lastly, line, liveRow, mark, mobile, model, networkNote, note, omsState, openIn, opens, part, plan, projectRow, reads, runRow, section, sessionRow, state, summary, table, tailscale, taken, tile, title, to, unheard, unreached, waitingRow } from "./parts.js";

/// What was not put aside. What wants a decision always counts.
const fresh = (items, before = seen()) => items.filter((i) => decides(i) || !before.has(aside(i)));
const waitingList = (items) => h("div.rows", null, items.map((i) => waitingRow(i)));

const whose = (item) => item.project_id ?? item.project;
/// The projects of these items by what tells them apart, each with a name that does so too.
function owners(items) {
  const known = use("/overview").data?.projects ?? [];
  const all = [...new Map(items.map((i) => [whose(i), i.project]))].map(([id, name]) => ({ id, name, root: known.find((p) => p.id === id)?.root }));
  const label = (p) => (all.some((o) => o !== p && o.name === p.name) ? `${p.name} ${apart(p, all) || p.id}` : p.name);
  return all.map((p) => [p.id, label(p)]).sort(([, a], [, b]) => (a < b ? -1 : 1));
}

/// Search, filter and order of a list of projects, kept while the page is open.
function projectList(draw) {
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
  return (projects, none) => {
    const find = text.trim().toLowerCase();
    const found = projects.filter((p) => !find || [p.name, p.root, p.id].some((s) => String(s ?? "").toLowerCase().includes(find)));
    const shown = found.filter(FILTERS[only][1]);
    if (ORDERS[by]) shown.sort(ORDERS[by]);
    return [
      h("div.tools", null,
        h("input", { type: "search", "aria-label": "Search projects", placeholder: "Search projects (/)", value: text, oninput: (e) => { text = e.target.value; draw(); } }),
        choice("Show", Object.entries(FILTERS).map(([name, [word, test]]) => [name, [word, " ", h("span.num", null, found.filter(test).length)]]), only, (v) => { only = v; draw(); }),
        h("label", null, "Order ", h("select", { onchange: (e) => { by = e.target.value; draw(); } },
          h("option", { value: "first" }, "What needs you first"), h("option", { value: "used" }, "Last used"), h("option", { value: "name" }, "Name")))),
      shown.length ? h("div.rows", null, shown.map(projectRow))
        : projects.length ? empty("No project fits this search and filter.") : none,
    ];
  };
}

const NONE = () => empty("OMS knows no project yet. One appears here after the first run in it.");

/// What waits or fails is shown first, and only so much of it: the inbox has all.
const TOP = 4;
/// Runs at work that the overview names.
const AT_WORK = 6;

/// How it all stands, in words.
function standing(d) {
  const wait = d.projects.reduce((sum, p) => sum + (p.waiting || 0), 0);
  const c = d.counts;
  return [h("span", null, c.running ? `${count(c.running)} at work,` : "Nothing at work,"), " ",
    h("span", null, wait ? `${some(wait, "decision")} for you` : "nothing to decide")];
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
    h("a.tally", { href: p.waiting ? "#/inbox" : to.project(p.id) },
      p.waiting > 0 && mark("diamond", some(p.waiting, "decision")), c.running > 0 && mark("half", `${c.running} at work`),
      failed > 0 && mark("cross", `${failed} failed`), c.done > 0 && h("span.quiet", null, `${c.done} done`),
      !p.waiting && !c.running && !failed && !c.done && h("span.quiet", null, "Nothing today")));
}

/// The projects with an open conversation, work or a decision as cards, and the others by name.
function board(projects) {
  return part(use("/sessions"), (d) => {
    const talks = (p) => d.sessions.filter((s) => s.project_id === p.id);
    const silent = (p) => d.others.filter((o) => o.project_id === p.id);
    const up = (p) => talks(p).length + silent(p).length > 0 || p.waiting > 0 || p.now?.counts.running > 0;
    const rank = (p) => (p.waiting > 0 || talks(p).some((s) => s.state === "asking") ? 0 : talks(p).some((s) => s.state === "working") || p.now?.counts.running ? 1 : 2);
    const busy = projects.filter(up).sort((a, b) => rank(a) - rank(b) || (b.used_at ?? 0) - (a.used_at ?? 0));
    const rest = projects.filter((p) => !up(p));
    const ids = new Set(projects.map((p) => p.id));
    const lost = d.sessions.filter((s) => !ids.has(s.project_id));
    return [
      busy.length > 0 && h("div.cards", null, busy.map((p) => card(p, talks(p), silent(p)))),
      lost.length > 0 && h("div.rows", null, lost.map((s) => sessionRow(s, s.directory))),
      d.others.filter((o) => !ids.has(o.project_id)).map(unreached),
      d.silent.map((s) => note("warn", `A Pi process (PID ${s.pid}) does not answer.`)),
      rest.length > 0 && h("div.calm", null, h("h3", null, busy.length ? "Quiet now" : "All quiet"), h("div.names", null, rest.map((p) =>
        h("a", { href: to.project(p.id), "data-key": p.id, title: p.root }, tile(p.id, p.name), h("span", null, known(p.name)))))),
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
  const unmeasured = sum("unmeasured");
  const amount = (n, partly) => Number.isSafeInteger(n) ? `${partly ? "at least " : ""}${count(n)}` : "unknown";
  const tokens = (key, open) => (runs && unmeasured === runs ? "unknown" : amount(sum(key), unmeasured > 0 || groups.some((g) => g[open])));
  const reported = groups.some((g) => typeof g.cached_tokens === "number");
  const partly = unmeasured > 0 || sum("cache_read_input") < sum("input_tokens") || groups.some((g) => g.input_incomplete);
  const cached = reported ? amount(sum("cached_tokens"), partly) : runs ? "unknown" : "0";
  return facts([["Worker runs, 7 days", count(runs)], ["Input tokens", tokens("input_tokens", "input_incomplete")],
    ["Output tokens", tokens("output_tokens", "output_incomplete")], ["Cache reads, part of input", cached]], "spent");
}

/// What is left of each plan and what a week used, above everything else on the main page.
function remaining() {
  return h("section.quota", { "data-key": "quota" },
    h("div.title", null, h("h2", null, "Plan limits and usage"), h("a", { href: "#/usage" }, "Usage")),
    part(use("/usage?days=7&by=provider&plans=1"), ({ summary: s, plans, unreported }) => {
      const all = plans ?? s.quota ?? [];
      const silent = unreported ?? [];
      return [
        all.length ? h("div.plans", null, all.map(plan))
          : empty("No plan readings yet. Run ", h("code", null, "oms status"), " on the OMS host to check your providers."),
        silent.length > 0 && empty(`Remaining quota unknown: ${silent.join(", ")}.`),
        s.groups && spent(s.groups),
      ];
    }));
}

/// OMS connects to none of these.
const CLOSED = ["disabled", "expired"];
export function overview() {
  return {
    title: () => "Overview",
    render() {
      const r = use("/overview");
      return part(r, (d) => {
        const name = (id) => d.projects.find((p) => p.id === id)?.name;
        // Agents first; what runs on another machine has a place of its own.
        const work = (d.live ?? []).filter((w) => w.action !== "remote").sort((a, b) => Boolean(b.provider) - Boolean(a.provider));
        const c = d.counts;
        const failed = (c.failed || 0) + (c.commands_failed || 0);
        return h("div.home", null,
          h("header", null, h("h1", { tabindex: "-1" }, standing(d)),
            h("p.quiet", null, h("span", null, `${count(c.done)} done and ${count(failed)} failed in 24 hours`), taken(d))),
          remaining(),
          d.inbox_total > 0 && h("section.first", { "data-key": "first" }, h("div.title", null, h("h2", null, "Waits for you"), h("a", { href: "#/inbox" }, `All ${count(d.inbox_total)}`)),
            part(use("/inbox"), (i) => (fresh(i.items).length ? waitingList(fresh(i.items).slice(0, TOP)) : empty("You have seen all of it.")))),
          h("section.board", { "data-key": "board" }, h("div.title", null, h("h2", null, "Projects"), h("a", { href: "#/projects" }, `All ${count(d.projects.length)}`)), board(d.projects)),
          h("div.beside", { "data-key": "beside" },
            section("At work", null, work.length ? h("div.rows", null, work.slice(0, AT_WORK).map((w) => liveRow(w, name(w.project_id)))) : empty("No agent and no command runs."),
              work.length > AT_WORK && empty(`and ${count(work.length - AT_WORK)} more, in their projects.`)),
            gpus(),
            part(use("/jobs"), (j) => {
              const on = j.jobs.filter((x) => x.live);
              return on.length ? section("On other machines", h("a", { href: "#/jobs" }, "All jobs"), h("div.rows", null, on.slice(0, AT_WORK).map(jobRow))) : null;
            }),
            part(use("/machines"), (m) => {
              const on = m.machines.filter((x) => !CLOSED.includes(x.state));
              const off = m.machines.length - on.length;
              return m.machines.length ? section("Machines", h("a", { href: "#/machines" }, `All ${count(m.machines.length)}`),
                h("div.rows", null, on.map(machineBrief)), off > 0 && empty(`${some(off, "machine")} not in use.`)) : null;
            })));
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
      return [title("Inbox", taken(r.data)), setting(draw), part(r, (d) => {
        if (!d.items.length) return empty("Nothing waits for you.");
        const all = owners(d.items);
        const one = all.some(([id]) => id === only);
        const here = one ? d.items.filter((i) => whose(i) === only) : d.items;
        const now = fresh(here);
        const old = here.filter((i) => !now.includes(i));
        const news = now.filter((i) => !decides(i));
        const put = (keys) => { putAside(keys, d.items); draw(); };
        return [
          reads() && h("p.note.quiet", null, "This page is read-only. Decide on a patch or answer a run in Pi: /oms opens the Agent Hub."),
          h("div.tools", null,
            all.length > 1 && h("label", null, "Project ", h("select", { onchange: (e) => { only = e.target.value; draw(); } },
              h("option", { value: "", selected: !one }, "all"), all.map(([id, name]) => h("option", { value: id, selected: id === only }, name)))),
            news.length > 0 && h("button", { type: "button", onclick: () => put(new Set([...seen(), ...news.map(aside)])) }, `Mark ${count(news.length)} as seen`)),
          now.length ? waitingList(now) : empty("Nothing new here."),
          old.length > 0 && section("Seen in this browser", h("button", { type: "button", onclick: () => put(new Set([...seen()].filter((k) => !old.some((i) => aside(i) === k)))) }, "Show as new"), waitingList(old)),
          d.total > d.items.length && empty(`The first ${count(d.items.length)} of ${count(d.total)}.`),
        ];
      })];
    },
  };
}

export function projects(draw) {
  const list = projectList(draw);
  let all = false;
  return {
    title: () => "Projects",
    render() {
      const r = use(all ? "/projects?all=1" : "/projects");
      return [title("Projects", taken(r.data)),
        h("label.check", null, h("input", { type: "checkbox", onchange: (e) => { all = e.target.checked; draw(); } }), " Show archived projects too"),
        part(r, (d) => list(d.projects, NONE()))];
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
        const mine = waits.data?.items.filter((i) => i.project_id === id) || [];
        const work = use("/jobs");
        const jobs = work.data?.jobs.filter((j) => j.project_id === id) || [];
        return [
          facts([
            ["Directory", h("code", null, p.root || "unknown: known only from remote work")],
            ["Place", [WHERE[p.presence] || known(p.presence), p.replaced && ". Another repository is there now"]],
            ["Checkout", checkout(p)],
            ["Linked worktrees", count(p.linked)],
            ["Last used", [p.used_at ? when(p.used_at) : "unknown",
              p.last_possible_use > (p.used_at ?? 0) && h("div.quiet", null, `maybe as late as ${age(p.last_possible_use)}`)]],
            ["First seen", typeof p.first_at === "number" ? stamp(p.first_at) : "unknown"],
            ["Summary", h("div.meta", null, summary(p).map((part) => h("span", null, part)))],
          ], "wide"),
          p.waiting || mine.length ? section("Needs you", null, part(waits, () => (mine.length ? [
            h("div.rows", null, mine.map((i) => waitingRow(i, false))),
            reads() && h("p.note.quiet", null, "To decide, open the Agent Hub with /oms in Pi, in this project."),
            cut && note("warn", `This is what the inbox lists of it, and that is cut: it holds ${count(waits.data.items.length)} of ${count(waits.data.total)}. ${some(p.waiting, "decision")} in all here.`),
          ] : empty(`${some(p.waiting, "decision")} here, older than what the inbox lists. See them in Pi with /oms.`)))) : null,
          talks(p),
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

/// The nodes and partitions of a cluster that take no job, as of the last look.
const ill = (m) => m.off?.length > 0 && h("span.off", null, m.off.join("; "), ", ", when(m.looked_at));
/// On the main page: what it is good for, when it last answered and what is wrong with it.
const machineBrief = (m) => line("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, {
  lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")), text: h("b", null, m.name),
  meta: [ill(m), h("span.what", null, m.note || m.hardware)],
  side: [!["available", "unknown"].includes(m.state) && omsState(m.state), typeof m.last?.at === "number" && h("span.age", null, "seen ", when(m.last.at))],
});
const machineRow = (m) => line("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, {
  lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")), text: [h("b", null, m.name), m.tailscale?.os && h("span.quiet", null, ` ${m.tailscale.os}`)],
  meta: [ill(m), m.tailscale && h("span.net", null, "Tailscale: ", tailscale(m.tailscale)), m.hardware, m.scheduler, m.role, m.note, m.last?.detail],
  side: [omsState(m.state), typeof m.last?.at === "number" && h("span.age", null, "seen ", when(m.last.at))],
});

export function machines() {
  return {
    title: () => "Machines",
    render() {
      const r = use("/machines");
      return [title("Machines", button("Reload list", () => refresh(r.path))), part(r, (d) => {
        const net = d.machines.filter((m) => m.tailscale).length;
        const off = d.machines.filter((m) => m.state === "disabled").length;
        return [
          h("p.note.quiet", null, `${count(d.machines.length)} registered`, net > 0 && `, ${count(net)} on Tailscale`, off > 0 && `, ${count(off)} inventory only (OMS does not connect to them)`, "."),
          net > 0 ? networkNote() : note("quiet", "As OMS last saw them. This page connects to no machine, so a state can be older than it looks."),
          d.local && facts([["This computer", known(d.local.hardware)], ["Looked at", d.local.looked_at ? [when(d.local.looked_at)] : "never"]], "wide"),
          d.machines.length ? h("div.rows", null, d.machines.map(machineRow))
            : empty("No machine is configured. Machines are added in the OMS configuration."),
        ];
      })];
    },
  };
}

export function jobs() {
  return {
    title: () => "Jobs",
    render() {
      return [title("Jobs on other machines"), part(use("/jobs"), (d) => [
        h("p.note.quiet", null, "What OMS started there, as it last heard. This page asks no machine and no scheduler."),
        d.jobs.length ? jobTable(d.jobs) : empty("OMS has started nothing on another machine."),
      ])];
    },
  };
}

const BY = [["provider", "Provider"], ["login", "Login"], ["model", "Model"], ["route", "Login and model"], ["action", "Action"]];
const DAYS = [[1, "1 day"], [7, "7 days"], [30, "30 days"], [90, "90 days"]];
const share = (s) => (s.of ? `${count(s.yes)} of ${count(s.of)}` : "none");

export function usage(draw) {
  let days = 7;
  let by = "provider";
  const group = (g) => ({
    key: g.key,
    cells: [known(g.key), count(g.runs), count(g.succeeded),
      [count(g.failed), Object.keys(g.failures).length ? h("div.quiet", null, Object.entries(g.failures).map(([k, n]) => `${k.replaceAll("_", " ")} ${n}`).join(", ")) : null],
      count(g.cancelled), g.median_secs === null ? "unknown" : span(g.median_secs),
      [g.input_incomplete && "at least ", short(g.input_tokens)], [g.output_incomplete && "at least ", short(g.output_tokens)], short(g.cached_tokens),
      count(g.unmeasured), share(g.verified), share(g.adopted)],
  });
  const n = "num";
  return {
    title: () => "Usage",
    render() {
      return [title("Usage"),
        h("div.tools", null, choice("Period", DAYS, days, (v) => { days = v; draw(); }), choice("Grouped by", BY, by, (v) => { by = v; draw(); })),
        part(use(`/usage?days=${days}&by=${by}`), ({ summary: s }) => [
          section("Runs that ended", h("span.quiet", null, `since ${stamp(s.since)}`),
            s.groups.length ? table("Runs that ended", [[BY.find(([k]) => k === by)[1]], ["Runs", n], ["Succeeded", n], ["Failed", n], ["Cancelled", n], ["Median time", n],
              ["Input tokens", n], ["Output tokens", n], ["Of input cached", n], ["Runs without a token count", n], ["Checks passed", n], ["Patches taken", n]], s.groups.map(group))
              : empty("No run ended in this period.")),
          section("Plans", null, s.quota.length ? [h("div.plans", null, s.quota.map(plan)),
            h("p.note.quiet", null, "As each provider last reported it.")]
            : empty("No provider reported its plan in this period.")),
        ])];
    },
  };
}
