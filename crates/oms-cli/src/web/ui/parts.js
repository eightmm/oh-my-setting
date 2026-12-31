// Pieces that several views share.
import { age, apart, clean, count, h, icon, known, now, short, some, span, stamp, when } from "./dom.js";
import { refresh, use } from "./api.js";
import { pinned, projectStyle, sheet, tr, unread } from "./desk.js";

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
  compacting: ["compacting", "half"],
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
  return mark(shape, tr(word));
}

/// The colour of a state, as the class that gives it.
export const tone = (name) => TONES[STATES[name]?.[1] ?? "query"];

/// OMS connects to none of these.
export const CLOSED = ["disabled", "expired"];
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
  if (typeof data.snapshot_at !== "number") return h("span.quiet", null, tr("age unknown", "갱신 시각 미상"));
  const old = now() - data.snapshot_at > OLD;
  const text = tr(`${old ? "Old: " : ""}as of ${age(data.snapshot_at)}`, `${old ? "오래된 정보 · " : ""}${age(data.snapshot_at)} 기준`);
  return old ? mark("bang", text) : h("span.quiet", { title: stamp(data.snapshot_at) }, text);
}

export const title = (text, ...more) => h("div.title", null, h("h1", { tabindex: "-1" }, typeof text === "string" ? tr(text) : text), more);
export const section = (text, more, ...body) =>
  h("section", null, h("div.title", null, h("h2", null, typeof text === "string" ? tr(text) : text), more), body);
export const empty = (...text) => h("p.note.quiet", null, text);

const unfolded = new Map();
const MAX_FOLDS = 200;
function remember(key, open) {
  if (unfolded.size >= MAX_FOLDS && !unfolded.has(key)) unfolded.delete(unfolded.keys().next().value);
  unfolded.set(key, open);
}
/// A group below its heading, `open` until somebody folds or unfolds it. That holds until the page
/// is loaded anew, so who comes back from a row of it finds that row.
export const fold = (key, open, head, ...body) =>
  h("details.group", { "data-key": key, open: unfolded.get(key) ?? open },
    h("summary", { onclick: (e) => remember(key, !e.currentTarget.parentNode.open) }, h("h2", null, head)), body);

/// Pairs of a name and a value; a null value leaves the pair out.
export const facts = (rows, cls) =>
  h("dl.facts", { class: cls }, rows.filter(([, v]) => v !== null && v !== undefined && v !== false).map(([name, value]) =>
    h("div", { "data-key": name }, h("dt", null, name), h("dd", null, value))));

/// A row of buttons of which one is chosen.
export const choice = (label, options, chosen, pick) =>
  h("div.choice", { role: "group", "aria-label": label }, options.map(([value, text]) =>
    h("button", { type: "button", "aria-pressed": String(value === chosen), onclick: () => pick(value) }, text)));

/// A table that becomes a list of named values on a narrow screen. Where `all` is false a phone
/// leaves out the columns of the class `more`.
export const table = (label, heads, rows, all) =>
  h("table.sheet", { class: all === false ? "lean" : "", "aria-label": label },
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
const tiles = new WeakMap(); // One colour order per overview, not per project on every draw.
export function tile(id, name) {
  const projects = use("/overview").data?.projects;
  if (projects && !tiles.has(projects)) {
    const order = projects.toSorted((a, b) => (a.first_at ?? 0) - (b.first_at ?? 0) || (a.id < b.id ? -1 : 1));
    tiles.set(projects, new Map(order.map((p, i) => [p.id, { hue: `h${i % HUES}`, name: p.name }])));
  }
  const item = tiles.get(projects)?.get(id);
  const { hue, glyph } = projectStyle(id);
  return !item && !name ? h("span.tile.plain", { "aria-hidden": "true" }, icon("projects"))
    : h("span.tile", { class: /^h\d$/.test(hue) ? hue : item?.hue, "aria-hidden": "true" }, ["projects", "terminal", "branch", "agents", "jobs", "file"].includes(glyph) ? icon(glyph) : letters(name ?? item.name));
}

// A display label only: a turn can still take a queued message during auto-compaction.
export const sessionState = (s) => s.compacting && s.state !== "asking" ? "compacting" : s.state;
export const canName = (s) => !s.twice && ["idle", "working"].includes(sessionState(s));
const SESSION_RANK = { asking: 0, working: 1, compacting: 1, busy: 2, idle: 3 };
const MAX_SESSIONS_PER_PROJECT = 12;

export function sessionItem(s, p, current, duplicate, draft, sessionMenu, pane = null) {
  const status = sessionState(s);
  const [word, shape] = STATES[status] ?? [known(status), "query"];
  const title = s.name?.trim() || gist(s.last?.text ?? "") || (pane ? tr("Untitled session", "이름 없는 세션") : s.terminal !== p.name && s.terminal) || "Conversation";
  const label = title.length > 80 ? `${title.slice(0, 79)}…` : title;
  const extra = duplicate && `PID ${s.pid}`;
  const pin = pinned(s.id), fresh = !current && unread(s);
  const aria = [label, extra, word, draft && "Draft", pin && "Pinned", fresh && "Unread"].filter(Boolean).join(", ");
  return h("li", { "data-key": `session:${s.id}:${s.pid}` },
    h("a.proj-session", { href: to.session(s.id), "data-state": known(status), title: aria,
      onclick: pane ? (e) => {
        if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button) return;
        e.preventDefault(); pane.select();
      } : null,
      "aria-current": current && !duplicate ? "page" : null, "aria-label": aria },
      h("i", { class: `proj-session-dot shape ${shape} ${TONES[shape]}`, "aria-hidden": "true" }),
      h("span.proj-session-title", null, pin && "★ ", draft && h("small", null, "Draft · "), fresh ? h("b", null, "● ", label) : label),
      status === "asking" && h("span.badge", null, "asks you"),
      status === "compacting" && h("span.proj-session-meta", null, word),
      extra && h("span.proj-session-meta.quiet", null, extra),
      pane?.project && h("span.split-project", { title: s.directory || pane.project }, pane.project)),
    !duplicate && !s.twice && sessionMenu && h("button.session-more", {
      type: "button", title: tr("Session actions"), "aria-label": `${tr("Session actions")}: ${label}`, "aria-haspopup": "dialog",
      "aria-expanded": String(sessionMenu.id === s.id), onclick: (event) => sessionMenu.open(s, label, event.currentTarget) }, icon("more")),
    !pane && !current && !duplicate && !s.twice && s.boot && sessionMenu?.split && h("button.session-split", {
      type: "button", title: tr("Open side by side", "나란히 열기"), "aria-label": `${tr("Open side by side", "나란히 열기")}: ${label}`,
      onclick: () => sessionMenu.split(s) }, "＋"));
}

/// Nested session links under a project: open for the active project or active sessions,
/// and folded compactly when there are multiple inactive ones.
function projectSessions(p, all = [], { activeProject, currentSessionId, hasDraft, sessionMenu }) {
  if (!all.length) return null;

  const current = (s) => activeProject && s.id === currentSessionId;
  const rank = (s) => pinned(s.id) ? -1 : unread(s) && s.state === "idle" ? 2 : SESSION_RANK[sessionState(s)] ?? 2;
  const sorted = all.toSorted((a, b) => rank(a) - rank(b) || (b.last?.at ?? 0) - (a.last?.at ?? 0));
  const shown = sorted.slice(0, MAX_SESSIONS_PER_PROJECT);
  const here = sorted.find(current);
  if (here && !shown.includes(here)) shown[shown.length - 1] = here;
  const active = (s) => current(s) || pinned(s.id) || unread(s) || sessionState(s) !== "idle" || hasDraft?.(s.id);
  const idle = shown.filter((s) => !active(s));
  const direct = shown.filter(active);
  const n = activeProject ? 3 : 0;
  direct.push(...idle.splice(0, idle.length <= n + 1 ? idle.length : n));
  const hidden = all.length - shown.length;
  const key = `sessions-${direct.length ? "more" : "fold"}:${p.id}`;
  const list = (rows) => h("ul.proj-sessions", { "aria-label": `Sessions in ${p.name}` }, rows.map((s) =>
    sessionItem(s, p, current(s), all.some((other) => other !== s && other.id === s.id), hasDraft?.(s.id), sessionMenu)));
  return [direct.length > 0 && list(direct),
    idle.length > 0 && h("details", { class: direct.length ? "proj-sessions-more" : "proj-sessions-fold", "data-key": key, open: unfolded.get(key) },
      h("summary", { onclick: (e) => remember(key, !e.currentTarget.parentNode.open) },
        direct.length ? `More sessions (${count(idle.length)})` : some(idle.length, "idle session")), list(idle)),
    hidden > 0 && h("a.proj-sessions-all", { href: to.project(p.id) }, `${count(hidden)} more on project page`)];
}

const FOLDS = "oms-projs-collapsed";
const collapsed = new Set();
try {
  const raw = localStorage.getItem(FOLDS);
  const ids = raw && raw.length <= 24000 && JSON.parse(raw);
  if (Array.isArray(ids)) for (const id of ids.slice(-100)) if (typeof id === "string" && id && id.length <= 200) collapsed.add(id);
} catch { /* private browsing or a broken value */ }
export function keepCollapsedProjects() {
  try { localStorage.setItem(FOLDS, JSON.stringify([...collapsed].slice(-100))); } catch { /* in memory only */ }
}

function activity(p, list) {
  const runs = p.now?.counts?.running || 0;
  const by = Map.groupBy(list, sessionState);
  const labels = [...by].map(([state, items]) => `${items.length} ${known(state)}`);
  if (runs) labels.push(some(runs, "run"));
  const shape = by.has("asking") ? "diamond" : by.has("busy") ? "bang" : runs || by.has("working") || by.has("compacting") ? "half" : "ring";
  const label = labels.join(", ");
  return h("span.proj-status", { title: label, "aria-label": label }, h("i", { class: `shape ${shape} ${TONES[shape]}`, "aria-hidden": "true" }), list.length);
}

/// The projects in the sidebar; `current` is the one that the page is about.
export function sidebar(projects = [], current = null, session = false, currentSessionId = null, add = null) {
  const open = new Map();
  if (projects.length) for (const s of use("/sessions").data?.sessions ?? []) {
    if (!s?.id || (add?.panes?.has(s) && !add.nested.has(s.project_id))) continue;
    if (!open.has(s.project_id)) open.set(s.project_id, []);
    open.get(s.project_id).push(s);
  }
  const groups = Map.groupBy(projects, (p) => p.pinned ? "Pinned" : p.id !== current && p.idle_temporary === true && !open.has(p.id) ? "Temporary" : "Other");
  const byName = Map.groupBy(projects, (p) => p.name);
  const ids = projects.filter((p) => open.has(p.id)).map((p) => p.id);
  const fold = (keys, close) => {
    for (const id of keys) {
      collapsed.delete(id);
      if (close(id)) collapsed.add(id);
    }
    while (collapsed.size > 1000) collapsed.delete(collapsed.values().next().value);
    keepCollapsedProjects();
    add?.redraw?.();
  };
  const expand = ids.every((id) => collapsed.has(id));
  const header = (ids.length > 0 || add?.panes?.size) && h("header.projs-head", { "data-key": "projs-head" }, h("span.projs-title", null, tr("Projects")),
    ids.length > 0 && h("button.projs-act", { type: "button", onclick: () => fold(ids, () => !expand) }, expand ? tr("Expand all", "모두 펼치기") : tr("Collapse all", "모두 접기")),
    ids.length > 1 && ids.includes(current) && h("button.projs-act", { type: "button", title: "Expand only the current project", onclick: () => fold(ids, (id) => id !== current) }, tr("Current only", "현재만")));
  const onSession = Boolean(session || currentSessionId);
  const link = (p) => {
    const list = open.get(p.id) ?? [];
    const activeProject = p.id === current;
    const group = add?.nested?.get(p.id);
    const rest = group ? list.filter((s) => !add.panes.has(s)) : list;
    const shut = list.length > 0 && collapsed.has(p.id);
    const cls = [activeProject && "here", list.length > 0 && "has-sessions", shut && "is-collapsed"].filter(Boolean).join(" ") || null;
    const above = apart(p, byName.get(p.name));
    const runs = p.now?.counts?.running;
    const running = runs > 0 && tr(`${some(runs, "run")} in this project · agents and local or remote jobs starting, running or no longer tracked. Excludes queued work and Pi sessions.`,
      `프로젝트 작업 ${count(runs)}개 · 시작 중, 실행 중 또는 추적이 끊긴 에이전트와 로컬·원격 작업입니다. 대기 작업과 Pi 세션은 제외합니다.`);
    return h("div", { "data-key": p.id, class: cls },
      h("a.proj-link", { href: to.project(p.id), title: p.root, "aria-current": !activeProject ? null : onSession ? "true" : "page" },
        tile(p.id, p.name), h("span", null, p.name ?? "unknown", above && h("small", null, ` ${above}`)),
        running && h("span.proj-runs.num", { title: running, "aria-label": running }, icon("jobs"), count(runs)),
        shut && activity(p, list), p.waiting ? h("span.badge.num", { "aria-label": `${p.waiting} waiting` }, p.waiting) : null),
      list.length > 0 && h("button.proj-toggle", { type: "button", "data-key": "toggle", "aria-expanded": String(!shut),
        "aria-label": `${shut ? "Expand" : "Collapse"} sessions for ${known(p.name)}`, onclick: () => fold([p.id], () => !shut) }, icon("down")),
      add?.start && canOpenPi(p) && h("button.proj-add", { type: "button", "data-key": "add", title: "New session",
        "aria-label": `New session in ${known(p.name)}`, "aria-disabled": add.busy ? "true" : null,
        onclick: add.busy ? null : () => add.start(p) }, "+"),
      !shut && group,
      !shut && projectSessions(p, rest, { activeProject, currentSessionId, hasDraft: add?.hasDraft, sessionMenu: add?.sessionMenu }));
  };
  const away = groups.get("Temporary");
  return h("nav.projs", { "aria-label": "Projects" }, header,
    ["Pinned", "Other"].map((name) => groups.has(name) && [groups.has("Pinned") && h("span.projs-group", { "data-key": `group:${name}` }, tr(name, name === "Pinned" ? "고정" : "기타")), groups.get(name).map(link)]),
    away && h("details", { "data-key": "temporary" }, h("summary", null, `Temporary (${away.length})`), away.map(link)));
}

/// Search a snapshot: live updates must not move the selection underneath Enter.
export function quickSwitch(dialog, links, projects = [], sessions = [], hasDraft, { recent = [], current, commands = [], available = true, stale = false } = {}) {
  const names = new Map(projects.map((p) => [p.id, p.name]));
  let scope = "all";
  const attention = h("small"), total = h("small.jump-total", { role: "status" });
  const filters = [["all", tr("All", "전체")], ["recent", tr("Recent", "최근")], ["attention", tr("Unread or asking", "안 읽음·질문")],
    ["busy", tr("Active", "진행 중")], ["draft", tr("Drafts", "초안")], ["pin", tr("Pinned", "고정")]];
  if (commands.length) filters.push(["command", tr("Tools", "도구")]);
  const choices = [
    ...sessions.toSorted((a, b) => pinned(b.id) - pinned(a.id) || (b.last?.at ?? 0) - (a.last?.at ?? 0)).map((s) => ({
      href: to.session(s.id), name: s.name?.trim() || gist(s.last?.text ?? "") || s.terminal || "Conversation",
      detail: [pinned(s.id) && tr("Pinned", "고정"), unread(s) && tr("Unread", "읽지 않음"), hasDraft?.(s.id) && tr("Draft"), names.get(s.project_id) || s.directory, s.twice && `PID ${s.pid}`].filter(Boolean).join(" · "),
      id: s.id, recent: recent.includes(s.id), attention: s.state === "asking" || unread(s),
      busy: ["working", "compacting", "busy"].includes(sessionState(s)), draft: hasDraft?.(s.id), pin: pinned(s.id),
      status: sessionState(s), image: "sessions", other: `session ${s.model ?? ""} ${s.id} ${s.terminal ?? ""} ${s.last?.text ?? ""}`,
    })),
    ...commands.map(([image, name, run, detail]) => ({ image, name: tr(name), other: name, command: true, run, detail })),
    ...links.map(([href, name, key]) => ({ href, name: tr(name), other: name, detail: tr("Page", "페이지"), key, image: name === "Overview" ? "home" : name.toLowerCase() })),
    ...projects.map((p) => ({ href: to.project(p.id), name: known(p.name), detail: p.root || "Project", image: "projects", other: "project" })),
  ];
  for (const c of choices) {
    if (c.id && c.id === current) c.detail = [tr("Current", "현재"), c.detail].filter(Boolean).join(" · ");
    c.search = clean([c.name, c.detail, c.status, c.other].join(" ")).toLowerCase();
  }
  quickList(dialog, {
    label: tr("Quick switch"), placeholder: tr("Search OMS…", "OMS 검색…"), emptyText: tr("No matches. Change the filter or search.", "결과가 없습니다. 필터나 검색어를 바꿔보세요."),
    tools(refresh) {
      const name = tr("Filter results", "결과 필터");
      const choose = (key) => {
        scope = key;
        compact.value = key;
        buttons.forEach((button, i) => button.setAttribute("aria-pressed", String(filters[i][0] === scope)));
        refresh();
      };
      const compact = h("select", { "aria-label": name, onchange: () => choose(compact.value) },
        filters.map(([value, label]) => h("option", { value }, label)));
      const buttons = filters.map(([key, label]) => h("button", { type: "button", "data-scope": key,
        "aria-pressed": String(scope === key), onclick: () => choose(key) }, label, key === "attention" && attention));
      return h("div.jump-filters", { role: "group", "aria-label": name }, buttons, compact, total,
        (!available || stale) && h("small.jump-notice", { role: "status" }, !available
          ? tr("Session list unavailable. Reopen after connecting.", "세션 목록을 불러오지 못했습니다. 연결 후 다시 여세요.")
          : tr("Showing saved session status. Reopen after reconnecting.", "마지막 세션 상태입니다. 다시 연결한 뒤 열어 주세요.")));
    },
    search(query) {
      const words = query.split(/\s+/).slice(0, 12);
      const rank = (c) => c.name.toLowerCase() === query ? 0 : c.name.toLowerCase().startsWith(query) ? 1 : 2;
      const order = (c) => c.id === current ? recent.length : recent.indexOf(c.id);
      const hits = choices.filter((c) => words.every((w) => c.search.includes(w)));
      const waiting = hits.filter((c) => c.attention).length;
      attention.hidden = !waiting;
      attention.textContent = waiting ? count(waiting) : "";
      const matches = scope === "all" ? hits : hits.filter((c) => c[scope]);
      const n = count(matches.length);
      total.className = matches.length <= 40 && (matches.length || !hits.length) ? "jump-total brief" : "jump-total";
      total.textContent = matches.length > 40 ? tr(`First 40 of ${n} · Refine search`, `${n}건 중 첫 40건 · 검색어를 더 입력하세요`)
        : !matches.length && hits.length ? tr(`${count(hits.length)} in All`, `전체에서 ${count(hits.length)}건`) : tr(`${n} results`, `결과 ${n}건`);
      return matches.sort((a, b) => rank(a) - rank(b) || (scope === "recent" ? order(a) - order(b) : 0)).slice(0, 40);
    },
    render: (c) => [icon(c.image), h("span", null, h("b", null, c.name), h("small", null, c.detail)), c.status ? state(c.status) : c.key && h("kbd", null, `g ${c.key}`)],
    open: (c) => { if (c.command) c.run(); else location.hash = c.href; },
  });
}

/// The keyboard and focus rules are the same for switching pages and finding messages.
export function quickList(dialog, { label, placeholder, emptyText, search, render, open, tools }) {
  dialog.setAttribute("aria-label", label);
  let at = 0, matches = [];
  const list = h("div.quick-list", { id: "destinations", role: "listbox", "aria-label": label });
  // Native dialog dismissal restores focus, but not always the caret of a multiline draft.
  const field = document.activeElement?.closest?.(".write textarea");
  const caret = field && [field.selectionStart, field.selectionEnd, field.selectionDirection];
  const close = () => {
    dialog.close();
    if (field && document.activeElement === field) field.setSelectionRange(...caret);
  };
  const go = (c) => { close(); open(c, input.value.trim().toLowerCase()); };
  const select = (index) => {
    list.children[at]?.setAttribute("aria-selected", "false");
    at = index;
    const option = list.children[at];
    if (!option) return input.removeAttribute("aria-activedescendant");
    input.setAttribute("aria-activedescendant", option.id);
    option.setAttribute("aria-selected", "true");
    option.scrollIntoView?.({ block: "nearest" });
  };
  const empty = h("p.quiet", { role: "status" }, emptyText);
  const filter = () => {
    const query = input.value.trim().toLowerCase();
    matches = search(query);
    list.replaceChildren(...matches.map((c, i) => h("div.destination", { id: `dest-${i}`, role: "option", onclick: () => go(c) }, render(c, query))));
    empty.hidden = !!matches.length;
    list.hidden = !matches.length;
    input.setAttribute("aria-expanded", String(!list.hidden));
    select(0);
  };
  const input = h("input", { type: "search", role: "combobox", value: "", maxlength: 200, autocomplete: "off", spellcheck: "false",
    "aria-label": label, placeholder, "aria-controls": list.id, "aria-autocomplete": "list",
    oninput: filter, onkeydown: (e) => {
      if (e.isComposing || e.keyCode === 229 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      // A native search field consumes Escape to clear the query instead of closing the dialog.
      if (e.key === "Escape") { e.preventDefault(); close(); return; }
      if (!matches.length) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") select((at + (e.key === "ArrowDown" ? 1 : -1) + matches.length) % matches.length);
      else if (e.key === "Enter" && !e.repeat) go(matches[at]);
      else return;
      e.preventDefault();
    } });
  dialog.replaceChildren(h("div.quick-head", null, icon("search"), input,
    h("button", { type: "button", "aria-label": tr("Close"), onclick: close }, icon("close"))),
    tools?.(() => { filter(); input.focus(); }), list, empty,
    h("div.quick-hint", null, tr("↑ ↓ Navigate · Enter Open · Esc Close", "↑ ↓ 이동 · Enter 열기 · Esc 닫기")));
  filter();
  dialog.showModal();
  input.focus();
}

/// One thing in a list: a mark, what it is, less important facts below, and how it stands at the right.
export function line(what, attrs, { lead, text, meta, side }) {
  return h(what, attrs, lead, h("span.body", null, h("span.what", null, text),
    h("span.meta", null, [meta].flat(2).filter(Boolean).map((m) => (m instanceof Node ? m : h("span", null, m))))), h("span.side", null, side));
}

/// The name that a job was given, or else what it runs without the options before it.
export const jobName = (j) => /(?:^|\s)(?:--job-name[= ]|-J ?)([^\s-]\S*)/.exec(j.task ?? "")?.[1]
  || (first(j.task) || "").replace(/^(?:-\S+\s+)+/, "").replace(/^[-\u2026]\S*$/, "") || (j.job ? `Job ${j.job}` : j.id);
const sentence = (text) => clean(text).replace(/^./u, (c) => c.toUpperCase());
/// What OMS started on other machines, as it last heard, with the reason where one waits or failed.
const jobRow = (j) => line("a.row.job", { href: to.run(j.id), "data-key": j.id }, {
  lead: tile(j.project_id), text: h("b", null, jobName(j)),
  meta: [h("span.name", null, j.machine), j.job && !j.why?.includes(`job ${j.job}`) && `job ${j.job}`, h("span", null, "sent ", when(j.started_at)),
    j.live && h("span.seen", null, "seen ", when(j.seen_at)), j.why && h("span.why", null, sentence(j.why))],
  side: state(j.phase),
});
export const jobTable = (jobs) => h("div.rows", null, jobs.toSorted((a, b) => Boolean(b.live) - Boolean(a.live)).map(jobRow));

/// How a machine stood when OMS last heard of it. An answer from then says nothing of now, and
/// Tailscale is named only where it came later and speaks against it.
export function stands({ state: name, last, tailscale: t }) {
  const at = typeof last?.at === "number" && when(last.at);
  const against = { offline: "offline on Tailscale ", replaced: "another device has its Tailscale name " }[t?.state];
  return h("span.stands", null, last?.state === "available" ? mark("ring", ["answered ", at]) : [state(name), at && [" ", at]],
    against && !(t.at <= last?.at) && [", ", against, typeof t.at === "number" && when(t.at)]);
}

/// The nodes and partitions of a cluster that take no job, as of the last look.
export const ill = (m, dated = true) => m.off?.length > 0 && h("span.off", null, m.off.join("; "), dated && [", ", when(m.looked_at)]);

/// The beginning of a text without its marks, on one line.
const gist = (text) => clean(text).replace(/\[([^\]\n]{1,200})\]\([^)\s]{1,500}\)/g, "$1").replace(/[*`#>|]+/g, "").replace(/\s+/g, " ").trim().slice(0, 220);
/// What was last said, by whom.
export const lastly = (s) => s.last && [s.last.kind === "user" && h("span.quiet", null, "You: "), gist(s.last.text)];
export const model = (s) => h("span", { title: known(s.model) }, String(known(s.model)).split("/").at(-1));

/// An open conversation of Pi, with the name of its project where the page does not say it.
export const sessionRow = (s, where, split) => line("a.row.session", { class: `${where ? "" : "alone"}${split?.picked ? " picked" : ""}`, href: to.session(s.id), onclick: split?.onclick, "data-key": `${s.id} ${s.pid}`, title: s.directory }, {
  lead: where && tile(s.project_id, where),
  text: [h("b", null, s.name || where || tr("Conversation", "이름 없는 세션")), (s.name || !where) && where && h("span.quiet", null, ` ${where}`)],
  meta: [split?.chip, s.last && h("span.last", null, lastly(s)), model(s), !split && s.terminal && `terminal ${s.terminal}`],
  side: [state(sessionState(s)), s.last?.at > 0 && h("span.age", null, when(s.last.at))],
});
/// Whether Pi can be started in the directory of a project.
export const opens = (p) => p?.presence === "here" && !p.replaced;
export const canOpenPi = (p) => opens(p) && !p.archived && reads() === false;
/// A session of OMS in tmux that does not answer to the web.
export const unreached = (o) => h("p.note.quiet", { "data-key": o.terminal }, h("b", null, o.terminal), " is not reachable from here: type /reload in it, or open it with ", h("code", null, `oms --session ${o.terminal}`), ".");

/// The way to pi-mobile, for a project in which Pi is open and where there is one.
export function mobile(project) {
  const pi = project?.now?.sessions.length ? use("/pi").data : null;
  return pi?.answers && pi.url ? phone() : null;
}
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

export const first = (text) => clean(text || "").trim().split("\n", 1)[0].slice(0, 300);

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
export const runStatus = (run) => run.status === "succeeded" && run.verified && !run.verified.passed ? "verification_failed" : run.status;
export const outcome = (run) => state(runStatus(run));

/// Not an agent, but a command here or on another machine.
export const command = (run) => run.action === "job" || run.action === "remote";

export function agentModel(run) {
  const { provider, served_model: served, model } = run;
  const source = served ? "reported" : model ? "selected" : null;
  return h("span.agent-model", null,
    h("b.agent-provider", null, known(provider)), " · ", known(served || model),
    source && h("span.quiet", null, ` (${source})`),
    served && model && model !== served && h("span.agent-selected.quiet", null, `Selected: ${model}`));
}

export function runRow(run) {
  const isCommand = command(run);
  const said = run.undecided ? "patch to review" : decision(run);
  const machine = run.remote?.machine;
  const who = isCommand ? (machine ? `on ${machine}` : "on this computer") : [
    agentModel(run), run.served_mismatch && h("span.tag.warn", null, "vendor mismatch"),
    machine ? `on ${machine}` : run.local_endpoint && "local endpoint",
    run.effort && `effort ${run.effort}`,
  ];
  return line("a.row.run", { href: to.run(run.id), "data-key": run.id }, {
    text: [run.name ? h("b", null, `${first(run.name)}: `) : "", first(run.task) || "no task text"],
    meta: [who, known(run.action), took(run) ?? "not started", said && h("span.did", null, said),
      !isCommand && run.activity && runStatus(run) !== "succeeded" && h("span.last", null, live(run) ? "" : "Last: ", first(run.activity))],
    side: [outcome(run), h("span.age", null, when(run.finished_at ?? run.created_at))],
  });
}

/// A run that is at work now, by what it does at this moment.
export const liveRow = (r) => line("a.row.at.alone", { href: to.run(r.id), "data-key": r.id }, {
  text: command(r) ? h("code", null, first(r.task) || r.id) : first(r.task) || "no task text",
  // The last line that a command printed says little without the others.
  meta: !command(r) && [h("span", null, known(r.model || r.provider)), h("span.last", null, first(r.activity) || known(r.status))],
  side: h("span.age", null, span(now() - r.at)),
});

/// What waits for a yes or no, as the server counts it. That cannot be put aside as seen.
export const DECISIONS = ["patch_review", "verification_failed", "goal_paused", "question"];
export const decides = (item) => DECISIONS.includes(item.kind);
export const broke = (item) => STATES[item.kind]?.[1] === "cross";
/// What only tells that something went wrong, by its number.
export function troubles(items) {
  const failed = items.filter(broke).length;
  return [failed && `${count(failed)} failed`, items.length > failed && `${count(items.length - failed)} to look at`].filter(Boolean).join(", ");
}

export function waitingRow(item, named = true) {
  // What is no run waits in its project, whose own page needs no way there.
  const where = item.run ? to.run(item.run) : named && item.project_id ? to.project(item.project_id) : null;
  const why = item.why && ![item.kind, "unknown", item.kind === "timed_out" && "timeout"].includes(item.why) && ` (${item.why.replaceAll("_", " ")})`;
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

const PI = { asking: ["diamond", "Pi asks"], compacting: ["half", "Pi is compacting context"], working: ["half", "Pi works"], busy: ["bang", "Pi is busy"], idle: ["ring", "Pi is idle"] };
/// What goes on in a project: its Pi, what is at work or waits for a place, and what failed.
export function doing(p) {
  const c = p.now?.counts;
  const sessions = openIn(p).map(sessionState);
  const pi = Object.keys(PI).find((s) => sessions.includes(s));
  const failed = (c?.failed || 0) + (c?.commands_failed || 0);
  const all = [
    // Until its Pi was asked, or where that failed, nobody knows.
    pi ? mark(...PI[pi]) : !use("/sessions").data && mark("query", "Pi unknown"),
    c?.running > 0 && mark("half", some(c.running, "run")), c?.waiting > 0 && mark("ring", `${count(c.waiting)} queued`),
    failed > 0 && mark("cross", `${count(failed)} failed in 24h`),
  ].filter(Boolean);
  return all.length ? all : h("span", null, "quiet");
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
    meta: [doing(p), h("span.root", { title: p.root }, h("bdi", null, p.root || "known only from remote work"))],
    side: [p.waiting > 0 && mark("diamond", some(p.waiting, "decision")), h("span.age", null, "used ", when(p.used_at))],
  });
}

/// What is left of a plan, as its provider last said it: nothing where that is not known.
function remains(q) {
  const valid = Number.isFinite(q.last_used) && q.last_used >= 0 && !(q.valid_until <= now());
  const left = valid ? Math.max(0, 100 - q.last_used) : null;
  const reset = typeof q.resets_at === "number" ? q.resets_at : null;
  // What was said before the window began anew says nothing of this one.
  const over = reset !== null && reset <= now();
  return { over, reset, left: over ? null : left, words: over || left === null ? "unknown" : `${left > 0 && left < 1 ? "<1" : Math.floor(left)}%` };
}
const gauge = (q, left) => left !== null && h("progress", { max: 100, value: left, class: left < 15 ? "bad" : left < 35 ? "warn" : "", "aria-label": `${q.login} ${q.window}, left` });

/// A reading as old as this says when it was made.
const STALE = 1800;
/// The plans of one login, a line each. The one with the least left comes first.
function login(name, plans, compact = false) {
  const all = plans.map((q) => ({ q, ...remains(q) })).sort((a, b) => (a.left ?? 101) - (b.left ?? 101));
  const oldest = Math.min(...plans.map((q) => q.last_at));
  let rows = all;
  if (compact) {
    // Show actual buckets, not an average of unrelated model groups.
    const weekly = (r) => /\b(?:weekly|7d)\b/i.test(r.q.window);
    const week = all.find(weekly);
    const other = all.find((r) => !weekly(r));
    rows = week && other ? [week, other] : all.slice(0, 2);
  }
  const hidden = compact ? all.filter((r) => !rows.includes(r)) : [];
  const label = tr(`Show all ${all.length} limits for ${name}`, `${name} 한도 ${all.length}개 모두 보기`);
  return h("article.login", { "data-key": name }, h("h3", null, name, now() - oldest > STALE && h("span.age", null, "read ", when(oldest)),
    hidden.length > 0 && h("button.more-limits", { type: "button", title: label, "aria-label": label, "data-low": hidden.some((r) => r.left !== null && r.left < 15),
      onclick: () => sheet(tr("All plan limits", "전체 구독 한도"), login(name, plans)) }, `+${hidden.length}`)),
    rows.map(({ q, over, reset, left, words }) => h("div.window", { "data-key": q.window, title: reset === null ? "no reset known" : `${over ? "reset" : "resets"} ${stamp(reset).slice(0, 16)}` },
      h("span.name", { title: q.window }, q.window), gauge(q, left) || h("span"), h("span.num", null, left === null ? tr("unknown", "미확인") : words), h("span.age", null, reset !== null && (over ? tr("reset", "초기화") : age(reset))))));
}

export const logins = (all, compact = false) => h("div.logins", null, [...new Set(all.map((q) => q.login))].map((name) => login(name, all.filter((q) => q.login === name), compact)));

export function tokens(u) {
  if (!u) return null;
  const least = (n, open) => `${open ? "at least " : ""}${short(n)}`;
  return `${least(u.input_tokens, u.input_incomplete)} in, ${least(u.output_tokens, u.output_incomplete)} out`;
}
