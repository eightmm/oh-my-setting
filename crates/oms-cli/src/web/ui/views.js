// Every page but the one of a run. A view is {title, render()}; `draw` draws it again.
import { age, apart, count, h, icon, known, now, short, some, span, stamp, svg, when } from "./dom.js";
import { get, refresh, use } from "./api.js";
import { Actions, Opening, ask, button } from "./act.js";
import { computers } from "./computers.js";
import { sheet, tr } from "./desk.js";
import { Flow } from "./flow.js";
import { changes, checkout, goals, journal } from "./project.js";
import { aside, none, putAside, seen, setting } from "./notices.js";
import { CLOSED, broke, canOpenPi, choice, decides, empty, facts, flags, fold, ill, jobTable, lastly, line, liveRow, logins, mark, mobile, model, note, omsState, openIn, part, projectRow, reads, runRow, runStatus, section, sessionRow, sessionState, stands, state, summary, table, taken, tile, title, to, troubles, unheard, unreached, waitingRow } from "./parts.js";
import { Today, offer } from "./today.js";
import { splitLayouts } from "./workspace.js";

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
    all: [tr("All", "전체"), () => true], waiting: [tr("Needs you"), (p) => p.waiting > 0 || openIn(p, "asking").length > 0],
    live: [tr("At work"), (p) => (p.now && p.now.counts.running + p.now.counts.waiting > 0) || openIn(p, "working").length > 0],
    failed: [tr("Failed", "실패"), (p) => p.now && p.now.counts.failed + p.now.counts.commands_failed > 0],
    away: [tr("Not here", "위치 확인 필요"), (p) => p.presence !== "here" || p.replaced],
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
        h("input", { type: "search", "aria-label": tr("Search projects", "프로젝트 검색"), placeholder: `${tr("Search projects", "프로젝트 검색")}${matchMedia("(hover: hover) and (pointer: fine)").matches ? " (/)" : ""}`, value: text, oninput: (e) => { text = e.target.value; draw(); } }),
        choice(tr("Show", "표시"), Object.entries(FILTERS).filter(([name, [, test]]) => name !== "away" || name === only || projects.some(test))
          .map(([name, [word, test]]) => [name, [word, r.data && h("span.num", null, ` ${found.filter(test).length}`)]]), only, (v) => { only = v; draw(); }),
        h("label", null, tr("Order ", "정렬 "), h("select", { onchange: (e) => { by = e.target.value; draw(); } },
          h("option", { value: "first" }, tr("Needs you first", "확인 필요 우선")), h("option", { value: "used" }, tr("Last used", "최근 사용순")), h("option", { value: "name" }, tr("Name", "이름순")))),
        more()),
      part(r, () => (shown.length ? h("div.rows", null, shown.map(projectRow))
        : projects.length ? empty(tr("No project fits this search and filter.", "일치하는 프로젝트가 없습니다."), " ", button(tr("Clear filters", "필터 초기화"), (e) => {
          const input = e.currentTarget.closest("main").querySelector('input[type="search"]');
          input.value = text = "";
          only = "all";
          input.focus();
          draw();
        })) : none)),
    ];
  };
}

const NONE = () => empty("OMS knows no project yet. One appears here after the first run in it.");

/// What waits is shown first, and only so much of it: the inbox has all.
const TOP = 4;

/// How it all stands, in words.
function standing(d) {
  const talks = (state) => use("/sessions").data?.sessions.filter((s) => s.state === state).length ?? 0;
  const [wait, asks, works] = [d.inbox_total, talks("asking"), d.counts.running + talks("working")];
  if (!wait && !asks && !works) return tr("Overview");
  // What Pi asks is not in the inbox, so it is not in that number.
  const parts = [wait > 0 && tr(`${some(wait, "decision")}${asks ? " and" : " for you"}`, `결정 필요 ${count(wait)}건`), asks > 0 && tr(`${some(asks, "question")} for you`, `질문 ${count(asks)}건`), works > 0 && tr(`${count(works)} at work`, `진행 중 ${count(works)}건`)].filter(Boolean);
  // Each part stays on one line.
  return parts.map((text, i) => [i > 0 && " ", h("span", null, text, i < parts.length - 1 && !text.endsWith(" and") && ",")]);
}

/// A project that has something to say: its conversations, and what is going on in it.
function splitLink(group, s) {
  return (e) => {
    if (e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    const primary = group.select(s);
    if (primary) location.hash = to.session(primary.id);
  };
}
const splitName = (n) => tr(`Split chat · ${n}`, `분할 대화 · ${n}`);
const splitChip = (label) => h("span.split-chip", null, label);
function projectChats(id, sessions, mine) {
  const blocks = [], included = new Set();
  for (const group of splitLayouts(sessions)) {
    if (!group.available || !group.rows.some((s) => s?.project_id === id)) continue;
    const peers = group.rows.filter(Boolean);
    const picked = peers.find((s) => s.id === group.active) ?? peers[0];
    const n = new Set(peers.map((s) => s.project_id)).size;
    const projects = use("/overview").data?.projects ?? [];
    const label = splitName(peers.length);
    blocks.push(h("div.rows.split-set", { "data-key": `layout:${peers[0].id}`, role: "group", "aria-label": label },
      h("header", null, icon("sessions"), h("b", null, label),
        n > 1 && h("small", null, tr(`${n} projects`, `프로젝트 ${n}개`)),
        h("a", { href: to.session(peers[0].id), onclick: splitLink(group, picked) }, tr("Open split", "분할 열기"), " →")),
      peers.map((s) => {
        included.add(s);
        const other = s.project_id !== id && (projects.find((p) => p.id === s.project_id)?.name || s.project_id || tr("Unassigned", "소속 미확인"));
        return sessionRow(s, null, { onclick: splitLink(group, s), picked: s === picked,
          chip: [other && splitChip(other), s === picked && splitChip(tr("Last selected", "마지막 선택"))] });
      })));
  }
  const rest = mine.filter((s) => !included.has(s));
  return [blocks, rest.length > 0 && h("div.rows", null, rest.map((s) => sessionRow(s)))];
}
function card(p, talks, silent, links) {
  const c = p.now?.counts ?? {};
  const failed = (c.failed || 0) + (c.commands_failed || 0);
  return h("article.card", { "data-key": p.id },
    h("a.top", { href: to.project(p.id) }, tile(p.id, p.name), h("b", null, known(p.name)), h("span.age", null, p.used_at ? when(p.used_at) : null)),
    talks.map((s) => h("a.session", { href: to.session(s.id), onclick: links.get(s)?.onclick, "data-key": `${s.id} ${s.pid}`, title: s.directory },
      s.name && h("b", null, s.name), (s.last || !s.name) && h("span.last", null, s.last ? lastly(s) : tr("Open the conversation", "대화 열기")),
      h("span.meta", null, links.get(s)?.chip, state(sessionState(s)), model(s)))),
    silent.map((o) => h("p.session.quiet", { "data-key": o.terminal }, `Terminal ${o.terminal} is not reachable from here: type /reload in it.`)),
    (p.waiting > 0 || c.running > 0 || failed > 0 || c.done > 0) && h("div.tally", null,
      p.waiting > 0 && h("a", { href: "#/inbox" }, mark("diamond", tr(some(p.waiting, "decision"), `결정 필요 ${p.waiting}건`))),
      (c.running > 0 || failed > 0 || c.done > 0) && h("a", { href: to.project(p.id) },
        c.running > 0 && mark("half", tr(`${c.running} at work`, `진행 중 ${c.running}건`)),
        failed > 0 && mark("cross", tr(`${failed} failed`, `실패 ${failed}건`)), c.done > 0 && h("span.quiet", null, tr(`${c.done} done`, `완료 ${c.done}건`)))));
}

/// The projects with an open conversation, work or a decision as cards, and the others by name.
function board(projects) {
  return part(use("/sessions"), (d) => {
    const links = new Map();
    for (const group of splitLayouts(d.sessions)) if (group.available) {
      const peers = group.rows.filter(Boolean);
      for (const s of peers) links.set(s, { onclick: splitLink(group, s), chip: splitChip(splitName(peers.length)) });
    }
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
      busy.some((p) => !still(p)) && h("div.cards", null, busy.filter((p) => !still(p)).map((p) => card(p, talks(p), silent(p), links))),
      busy.some(still) && h("div.rows.open", null, busy.filter(still).flatMap((p) => talks(p).map((s) => sessionRow(s, p.name, links.get(s))))),
      lost.length > 0 && h("div.rows", null, lost.map((s) => sessionRow(s, s.directory, links.get(s)))),
      d.others.filter((o) => !ids.has(o.project_id)).map(unreached),
      d.silent.map((s) => note("warn", `A Pi process (PID ${s.pid}) does not answer.`)),
      rest.length > 0 && h("div.calm", { "data-key": "other-projects" }, busy.length && rest.length > TOP
        ? fold("other-projects", false, `Other projects (${count(rest.length)})`, names) : names),
      !projects.length && NONE(),
      !d.sessions.length && !d.others.length && empty("No Pi session is open. ", h("code", null, "oms"), " in the directory of a project starts one."),
    ];
  });
}

/// The ledger counts ended runs, not calls or the fraction of a subscription used.
function mix(groups, total) {
  const rows = groups.filter((g) => g.runs > 0).sort((a, b) => b.runs - a.runs);
  if (rows.length > 5) {
    const rest = rows.splice(4);
    rows.push({ key: `Other (${rest.length})`, runs: rest.reduce((n, g) => n + g.runs, 0) });
  }
  let offset = 0;
  const arcs = rows.map(({ runs }) => {
    const arc = svg("circle", { cx: 50, cy: 50, r: 43, pathLength: total,
      "stroke-dasharray": `${runs} ${total}`, "stroke-dashoffset": -offset });
    offset += runs;
    return arc;
  });
  return h("a.run-mix", { href: "#/usage" },
    h("span.run-ring", null, svg("svg", { viewBox: "0 0 100 100", "aria-hidden": "true" }, ...arcs), h("b", null, short(total))),
    h("div", null, h("h3", null, tr("Worker runs · 7 days", "워커 실행 · 최근 7일")),
      h("ul", { "aria-label": "Recorded runs that ended, by provider" }, rows.map(({ key, runs }) =>
        h("li", null, h("span", null, known(key)), h("b", null, count(runs)))))));
}

/// What the runs of all providers used together. What no run reported is unknown, not none.
function spent(groups, chart) {
  const sum = (key) => groups.reduce((n, g) => n + (g[key] ?? 0), 0);
  const runs = sum("runs");
  if (!runs) return empty("No completed worker runs recorded in the last 7 days.");
  const unmeasured = sum("unmeasured");
  const amount = (n, partly) => `${partly ? tr("at least ", "최소 ") : ""}${short(n)}`;
  const tokens = (key, open) => (unmeasured === runs ? "unknown" : amount(sum(key), unmeasured > 0 || groups.some((g) => g[open])));
  const cached = groups.some((g) => typeof g.cached_tokens === "number");
  const partly = unmeasured > 0 || sum("cache_read_input") < sum("input_tokens") || groups.some((g) => g.input_incomplete);
  const input = tokens("input_tokens", "input_incomplete"), output = tokens("output_tokens", "output_incomplete");
  const cache = cached && amount(sum("cached_tokens"), partly);
  if (chart && Number.isSafeInteger(runs) && groups.every((g) => Number.isSafeInteger(g.runs) && g.runs >= 0)) {
    const metric = (label, value) => h("div", null, h("dt", null, label), h("dd", null, value));
    return h("div.week-chart", null, mix(groups, runs), h("dl", null,
      metric(tr("Input tokens", "입력 토큰"), input), cached && metric(tr("Of input cached", "캐시된 입력 토큰"), cache), metric(tr("Output tokens", "출력 토큰"), output)));
  }
  return h("p.spent", null, "Last 7 days · ", h("b", null, some(runs, "worker run")), ": tokens in ", h("b", null, input),
    cached && [", of them from the cache ", h("b", null, cache)], ", out ", h("b", null, output));
}

/// What is left of each plan and what a week used, above everything else on the main page.
export function remaining(chart = false) {
  return h("section.quota", { "data-key": "quota" },
    h("div.title", null, h("h2", null, tr("Left in your plans", "남은 구독 한도")), h("a.resource-page", { href: "#/usage" }, tr("Usage"))),
    part(use("/usage?days=7&by=provider&plans=1"), ({ summary: s, plans, unreported }) => {
      const all = plans ?? s.quota ?? [];
      const silent = unreported ?? [];
      return [
        all.length ? logins(all, chart)
          : empty("No plan readings yet. Run ", h("code", null, "oms status"), " on the OMS host to check your providers."),
        h("div.week", null, s.groups && spent(s.groups, chart), silent.length > 0 && empty(`Remaining quota unknown: ${silent.join(", ")}.`)),
      ];
    }));
}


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

/// What the picture is made of, once all of it was read or could not be.
function picture(flow, d) {
  const all = ["/sessions", "/jobs", "/machines"].map(use);
  if (all.some((r) => !r.data && !r.error)) return part({}, null);
  const [talks, work, clusters] = all.map((r) => r.data);
  return [all.map((r) => part(r, () => null)),
    flow.render({ ...d, sessions: talks?.sessions, jobs: work?.jobs, machines: clusters?.machines, at: now(), seen: new Set([...seen()].map((k) => k.split(" ")[1])) }, all.every((r) => r.data))];
}

export function overview(draw) {
  const flow = new Flow(draw);
  const today = new Today(draw);
  return {
    title: () => "Overview",
    render() {
      const r = use("/overview");
      return part(r, (d) => {
        const c = d.counts;
        const failed = (c.failed || 0) + (c.commands_failed || 0);
        const waits = use("/inbox");
        const clusters = use("/machines");
        const failures = tr(`${count(failed)} failed`, `실패 ${count(failed)}건`);
        return h("div.home", null,
          h("header", null, h("h1", { tabindex: "-1" }, standing(d)),
            h("p.quiet", null, (c.done > 0 || failed > 0) && h("span", null, c.done > 0 && tr(`${count(c.done)} done`, `완료 ${count(c.done)}건`),
              c.done && failed ? tr(" and ", " · ") : "", failed > 0 && h("a", { href: "#/inbox" }, failures), tr(" in 24 hours", " · 최근 24시간")),
              waits.data && odd(waits.data), taken(d)),
            clusters.data && outages(clusters.data)),
          remaining(true),
          d.inbox_total > 0 && h("section.first", { "data-key": "first" }, h("div.title", null, h("h2", null, tr("Needs you")), h("a", { href: "#/inbox" }, tr(`All ${count(d.inbox_total)}`, `전체 ${count(d.inbox_total)}건`))),
            part(waits, (i) => waitingList(i.items.filter(decides).slice(0, TOP)))),
          d.projects.length > 0 && [today.render(), h("section.where", { "data-key": "where" }, h("div.title", null, h("h2", null, tr("What runs where", "실행 현황"))), picture(flow, d))],
          h("div.beside", { "data-key": "beside" },
            computers(clusters, draw)),
          h("section.board", { "data-key": "board" }, h("div.title", null, h("h2", null, tr("Projects")), h("a", { href: "#/projects" }, tr(`All ${count(d.projects.length)}`, `전체 ${count(d.projects.length)}개`))), board(d.projects)));
      });
    },
    drawn: (main) => flow.drawn(main),
    close: () => today.close(),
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
  let all = false, draft = "";
  const opening = new Opening("projects", draw);
  const allowed = () => reads() === false && use("/overview").data?.terminal === true;
  const label = () => tr("Add project", "프로젝트 추가");
  function add() {
    const input = h("input", { type: "text", value: draft, placeholder: "~/git/my-project", required: true,
      autocomplete: "off", autocapitalize: "none", spellcheck: "false", maxlength: 4096 });
    const submit = async (e) => {
      e.preventDefault();
      if (!allowed() || opening.closed || opening.busy || !input.value.trim()) return;
      draft = input.value;
      dialog.close();
      opening.path = "/projects";
      const project = await opening.send("open", label(), tr("Adding project…", "프로젝트 추가 중…"), "add", { directory: draft }, () => null);
      refresh("/projects?all=1");
      if (!project?.id || opening.closed || !allowed()) return;
      draft = "";
      await opening.go(project, (s) => { location.hash = to.session(s.id); });
    };
    const dialog = sheet(label(), h("form.add-project", { onsubmit: submit },
      h("label", null, tr("Folder on this server", "서버의 프로젝트 폴더"), input),
      h("p.quiet", null, tr("Use an existing, trusted folder. For Git, enter the repository root. Opens Pi here without sending a prompt.", "신뢰하는 기존 폴더를 입력하세요. Git은 저장소 루트를 지정하세요. 메시지를 보내지 않고 Pi를 엽니다.")),
      h("button.main", { type: "submit" }, tr("Add & open Pi", "추가하고 Pi 열기"))));
    input.focus();
  }
  const list = projectList(draw, () => h("label.check", null, h("input", { type: "checkbox", checked: all, onchange: (e) => { all = e.target.checked; draw(); } }), tr(" Archived too", " 보관된 프로젝트 포함")));
  return {
    title: () => "Projects",
    close: () => { opening.closed = true; },
    render() {
      const r = use(all ? "/projects?all=1" : "/projects");
      return [title("Projects", taken(r.data), allowed() && button(`＋ ${label()}`, add, opening.busy)), opening.told({}, "open"), list(r, NONE())];
    },
  };
}

const PAGE = 50;
const MOST = 200;

/// The runs of one project: the first page is refreshed, and of the older ones those that
/// events name.
function runList(id, draw) {
  const path = `/projects/${encodeURIComponent(id)}/runs`;
  let failuresOnly = false;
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
        if (!rows.length) return null;
        const failed = rows.filter((run) => ["failed", "timed_out", "verification_failed"].includes(runStatus(run)));
        const visible = failuresOnly ? failed : rows;
        const n = count(failed.length);
        return journal(`runs ${id}`, "jobs", tr("Run history", "실행 기록"), `${count(rows.length)}${next ? "+" : ""}`,
          rows[0].name || rows[0].task || rows[0].id,
          failed.length ? h("span.journal-alert", null, tr(`${n} failed`, `실패 ${n}건`)) : h("span.age", null, when(rows[0].created_at)),
          h("div.tools", null, h("small.quiet", null, failuresOnly ? tr(`${n} failed of ${count(rows.length)} loaded`, `불러온 ${count(rows.length)}건 중 실패 ${n}건`) : tr(`${count(rows.length)} loaded`, `${count(rows.length)}건 불러옴`)),
            (failed.length > 0 || failuresOnly) && h("button", { type: "button", "aria-pressed": String(failuresOnly), onclick: () => { failuresOnly = !failuresOnly; draw(); } }, tr("Failures only", "실패만 보기"))),
          visible.length ? h("div.rows", null, visible.map(runRow)) : empty(tr("No failures in the loaded runs.", "불러온 기록에 실패한 실행이 없습니다.")),
          error && note("bad", "Could not load older runs: ", error.message, "."),
          next && h("button", { type: "button", disabled: busy, onclick: () => older(PAGE, next) }, busy ? "Loading\u2026" : tr("Show older runs", "이전 실행 더 보기")));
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

/// Pinning a project, leaving it out of the list, and listing it again.
function listing(p, actions) {
  if (reads() !== false) return null;
  const [verb, word, yes, meanwhile] = p.archived ? ["unarchive", "Restore to the list\u2026", "Restore project", "Restoring it\u2026"]
    : ["archive", "Archive\u2026", "Archive project", "Archiving it\u2026"];
  const talks = use("/sessions").data;
  const why = !p.archived && talks ? inUse(p, talks) : null;
  const change = async (op, action, progress) => {
    const done = { pinned: "Pinned to the top of the project list.", unpinned: "Unpinned.", archived: "Archived. Nothing was deleted or stopped.",
      restored: "Restored to the list.", already: "It was so already; nothing was changed." };
    await actions.send("list", action, progress, op, {}, ({ result }) => Object.hasOwn(done, result) ? ["good", done[result]] : ["warn", "Check the project list."]);
    refresh("/projects");
    refresh("/projects?all=1");
  };
  const pin = () => p.pinned ? change("unpin", "Unpin", "Unpinning…") : change("pin", "Pin", "Pinning…");
  const go = () => change(verb, yes, meanwhile);
  const question = () => ask(p.archived ? `Restore ${known(p.name)} to the list?` : `Archive ${known(p.name)}?`, [
    h("p", null, p.archived ? "It is listed again." : "It is left out of the project list and the overview. No file or run is deleted and nothing is stopped. You can restore it from this page."),
  ], yes, go);
  return section("Project list", null,
    h("div.tools", null,
      !p.archived && button(p.pinned ? tr("Unpin project", "프로젝트 고정 해제") : tr("Pin project", "프로젝트 고정"), pin, actions.busy),
      button(tr(word, p.archived ? "목록에 복원…" : "보관…"), question, actions.busy || why || (!p.archived && !talks))),
    why && h("p.note.quiet", null, `It cannot be archived while ${why}.`),
    actions.told({}, "list"));
}

const WHERE = { here: "on this computer", gone: "its directory is gone", unreachable: "its disk is unreachable now", unknown: "unknown" };

export function project(id, draw) {
  const list = runList(id, draw);
  const opening = new Opening(id, draw);
  const listed = new Actions(id, draw, `/projects/${encodeURIComponent(id)}`);
  let name = id;
  /// The conversations that are open in it, and ways to open one or start a new one.
  const talks = (p) => section(tr("Pi sessions", "Pi 세션"), null, part(use("/sessions"), (d) => {
    const mine = d.sessions.filter((s) => s.project_id === id);
    const old = d.others.filter((o) => o.project_id === id);
    const known = new Set([...mine, ...old].map((s) => s.terminal));
    const rest = (p.now?.sessions ?? []).filter((s) => !known.has(s.name));
    const none = !mine.length && !old.length && !rest.length;
    const words = offer(p, opening, draw);
    const canOpen = canOpenPi(p);
    const fresh = !none || Boolean(words);
    const go = (s) => { location.hash = to.session(s.id); };
    return [
      words,
      mine.length > 0 && projectChats(id, d.sessions, mine),
      old.map(unreached),
      rest.length > 0 && h("ul.plain", null, rest.map((s) => h("li", null, h("b", null, s.name), ` ${some(s.terminals, "terminal")}, used `, when(s.used_at), ". No Pi answers there."))),
      none && empty(tr("None open.", "열린 세션이 없습니다.")),
      canOpen && h("div.tools", null, fresh ? button(tr("New session…", "새 세션…"), () => opening.fresh(p, go), opening.busy)
        : button(tr("Open Pi here…", "여기서 Pi 열기…"), () => opening.ask(p, go), opening.busy)),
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
          fold(`about ${id}`, false, [tr("Details ", "상세 정보 "), h("span.quiet", null, p.root)], facts([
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
          runs.length > 0 && section("At work", null, h("div.rows", null, runs.map((w) => liveRow(w)))),
          news.length > 0 && fold(`news ${id}`, false, [tr("Inbox"), " · ", cut && tr("At least ", "최소 "), troubles(news)], h("div.rows", null, news.map((i) => waitingRow(i, false)))),
          goals(id, p.root),
          jobs.length || work.error ? section("Started on other machines", null, part(work, () => jobTable(jobs))) : null,
          changes(id, p.root),
          list.render(),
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
          h("p.note.quiet", null, reads() === false ? "Visible control pages check enabled machines via SSH every five minutes." : "As OMS last heard of them. This page connects to no machine."),
          on.length > 0 && h("div.rows", null, on.map(machineRow)),
          !d.machines.length && empty("No machine is configured. Machines are added in the OMS configuration."),
          closed.length > 0 && fold("machines closed", !on.length, `${some(closed.length, "machine")} that OMS does not connect to`, h("div.rows", null, closed.map(machineRow))),
          d.local && section("This computer", d.local.looked_at && h("span.quiet", null, "as of ", when(d.local.looked_at)), h("p.note", null, known(d.local.hardware))),
        ];
      })];
    },
  };
}

export function jobs(draw) {
  let monitor = false;
  return {
    title: () => "Jobs",
    render() {
      return [title("Jobs", button(monitor ? "Hide compute" : "Compute & GPUs", () => { monitor = !monitor; draw(); })),
        monitor && computers(use("/machines"), draw), part(use("/jobs"), (d) => {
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
          section("Left in your plans", h("span.quiet", null, "as each provider last said it"), s.quota?.length ? logins(s.quota) : empty("No provider reported its plan in this period.")),
          section("Runs that ended", [h("span.quiet", null, `since ${stamp(s.since).slice(0, 10)}`), s.groups.length > 0 && h("button.narrow", { type: "button", onclick: () => { all = !all; draw(); } }, all ? "Fewer numbers" : "All numbers")],
            s.groups.length ? table("Runs that ended", [[BY.find(([k]) => k === by)[1]], ["Runs", n], ["Succeeded", more], ["Failed", n], ["Cancelled", more], ["Median time", more],
              ["Input tokens", n], ["Output tokens", n], ["Of input cached", more], ["Runs without a token count", more], ["Checks passed", more], ["Patches taken", more]], s.groups.map(group), all)
              : empty("No run ended in this period.")),
        ])];
    },
  };
}
