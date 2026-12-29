// Every page but the one of a run. A view is {title, render()}; `draw` draws it again.
import { age, apart, count, h, known, short, some, span, stamp, when } from "./dom.js";
import { get, refresh, use } from "./api.js";
import { Opening, button } from "./act.js";
import { experiments } from "./bench.js";
import { changes, checkout, goals } from "./project.js";
import { aside, putAside, seen, setting } from "./notices.js";
import { choice, decides, empty, facts, flags, jobTable, mobile, networkNote, note, omsState, opens, part, projectRow, reads, runRow, section, sessionRow, table, tailscale, taken, title, to, unheard, unreached, waitingRow } from "./parts.js";

const COUNTS = [["running", "running"], ["waiting", "waiting"], ["patches", "patches to decide", "patch to decide"],
  ["failed", "agents failed in 24 h", "agent failed in 24 h"], ["commands_failed", "commands failed in 24 h", "command failed in 24 h"],
  ["done", "done in 24 h"], ["projects", "projects", "project"]];

const TOP = 8;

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
    all: ["All", () => true], waiting: ["Needs you", (p) => p.waiting > 0],
    live: ["At work", (p) => p.now && p.now.counts.running + p.now.counts.waiting > 0],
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

/// The conversations that are open in Pi, and those that cannot be shown.
function sessions(projects) {
  const where = (s) => projects.find((p) => p.id === s.project_id)?.name ?? s.directory;
  return section("Pi sessions", null, part(use("/sessions"), (d) => [
    d.sessions.length ? h("div.rows", null, d.sessions.map((s) => sessionRow(s, where(s)))) : empty("No Pi session can be shown here now."),
    d.silent.map((s) => note("warn", `A Pi process (PID ${s.pid}) does not answer.`)),
    d.others.map(unreached),
  ]));
}

export function overview(draw) {
  const list = projectList(draw);
  return {
    title: () => "Overview",
    render() {
      const r = use("/overview");
      return [title("Overview", taken(r.data)), part(r, (d) => [
        h("dl.counts", null, COUNTS.map(([name, many, one]) => h("div", { class: d.counts[name] ? "" : "none" },
          h("dt", null, d.counts[name] === 1 && one ? one : many), h("dd", null, count(d.counts[name]))))),
        d.inbox_total ? section("Needs you first", h("a", { href: "#/inbox" }, `All ${count(d.inbox_total)}`),
          part(use("/inbox"), (i) => (fresh(i.items).length ? waitingList(fresh(i.items).slice(0, TOP)) : empty("You have seen all of it.")))) : section("Needs you first", null, empty("Nothing waits for you.")),
        sessions(d.projects),
        section("Projects", null, list(d.projects, NONE())),
      ])];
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

const WHERE = { here: "on this computer", gone: "its directory is gone", unreachable: "its disk is unreachable now", unknown: "unknown" };

export function project(id, draw) {
  const list = runList(id, draw);
  const bench = experiments(id, draw);
  const opening = new Opening(id, draw);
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
      return [title(name, r.data && flags(r.data.project), taken(r.data)), part(r, ({ project: p }) => {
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
            ["Summary", p.now?.summary || "nothing within a week"],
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
        ];
      })];
    },
    event: list.event,
    reset: list.reset,
    close() { opening.close(); },
  };
}

const machineRow = (net) => (m) => ({
  key: m.name,
  cells: [[h("a.go", { href: to.machine(m.name) }, m.name), m.tailscale?.os && h("div.quiet", null, m.tailscale.os)],
    ...(net ? [m.tailscale ? tailscale(m.tailscale) : ""] : []),
    [omsState(m.state), typeof m.last?.at === "number" && h("div.quiet", null, "last connection ", when(m.last.at)),
      m.last?.detail && h("div.quiet", null, m.last.detail)],
    [known(m.role), m.scheduler && h("div.quiet", null, "scheduler: ", m.scheduler)],
    [m.hardware, m.looked_at && h("div.quiet", null, "looked at ", when(m.looked_at))],
    m.note || ""],
});

export function machines() {
  return {
    title: () => "Machines",
    render() {
      const r = use("/machines");
      return [title("Machines", button("Reload list", () => refresh(r.path))), part(r, (d) => {
        const net = d.machines.filter((m) => m.tailscale).length;
        const off = d.machines.filter((m) => m.state === "disabled").length;
        const heads = [["Machine"], ...(net ? [["Tailscale"]] : []), ["OMS"], ["Role"], ["Hardware"], ["Note"]];
        return [
          h("p.note", null, `${count(d.machines.length)} registered · ${count(net)} on Tailscale · ${count(off)} inventory only`,
            off > 0 && h("span.quiet", null, " (OMS connections disabled)")),
          net > 0 ? networkNote() : note("quiet", "As OMS last saw them. This page connects to no machine."),
          d.local && facts([["This computer", known(d.local.hardware)], ["Looked at", d.local.looked_at ? [when(d.local.looked_at)] : "never"]], "wide"),
          d.machines.length ? table("Machines", heads, d.machines.map(machineRow(net)))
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
const percent = (n) => (typeof n === "number" ? `${Math.round(n)}%` : "unknown");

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
          section("Plan windows", null, s.quota.length ? [
            table("Plan windows", [["Login"], ["Window"], ["Used at first", n], ["Used at last", n], ["Last read", n], ["Resets", n]], s.quota.map((q) => ({
              key: `${q.login} ${q.window}`,
              cells: [q.login, q.window, percent(q.first_used), percent(q.last_used), when(q.last_at), q.resets_at ? age(q.resets_at) : "unknown"],
            }))), h("p.note.quiet", null, "As each provider reported it. A window may have been reset between the two readings.")]
            : empty("No provider reported its plan in this period.")),
        ])];
    },
  };
}
