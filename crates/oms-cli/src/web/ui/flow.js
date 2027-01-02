// "What runs where" on the main page: each project with what it does, joined by a line to the
// place where that runs. All of it is from records that the page reads anyway.
import { age, h, known, some, svg, when } from "./dom.js";
import { searchText, tr } from "./desk.js";
import { last } from "./api.js";
import { CLOSED, cliHref, cliNames, doingNow, first, jobName, jobWhy, line, mark, model, quickList, sameSession, sessionState, state, stateLabel, tile, to, tone } from "./parts.js";

/// Projects on the one side and places on the other, and the rows of one project.
const MOST = 8;
const ROWS = 4;
/// How long a job that failed is work that stopped, and not the past.
const DAY = 86_400;
/// More of one kind than this, for one project, in one state and at one place, are one row.
const ALONE = { conversation: 3, agent: 3, command: 1, job: 1 };
const KINDS_KO = { conversation: '대화', command: '명령', agent: '에이전트', job: '작업' };
const RANK = ["bad", "warn", "live", "still"];
/// The places from top to bottom, whatever runs there, so that each is found where it was.
const PLACES = ["pi", "commands", "login", "machine"];
const DOWN = ["unreachable", "offline", "login_required", ...CLOSED];
const out = (m) => !CLOSED.includes(m.state) && (m.off?.length > 0 || DOWN.includes(m.state));

/// One entry for each thing that goes on: whose it is, where it runs and how it stands.
function works({ live, sessions, apps, jobs, machines, seen, at }) {
  const all = [];
  for (const s of sessions) if (s.state !== "idle" || s.compacting)
    all.push({ kind: "conversation", session: s, id: `${s.id} ${s.pid}`, project: s.project_id, directory: s.directory, place: "pi", state: sessionState(s), text: s.name || tr("Conversation", "이름 없는 세션"), more: model(s), href: to.session(s.id) });
  // A terminal process has its own identity. A web chat is already a run, not a second process.
  for (const a of apps) {
    if (!a.terminal || !cliNames.has(a.program) || !a.reference || a.state === 'idle') continue;
    const name = cliNames.get(a.program);
    all.push({kind:'conversation', id:`terminal ${a.project} ${a.reference}`, project:a.project,
      place:`login ${name}`, state:a.state || 'unknown', text:a.title || name, more:name, href:cliHref(a)});
  }
  for (const w of live) {
    // What runs on another machine is told by the jobs.
    if (w.action === "remote") continue;
    const agent = w.action !== "job";
    const chat = agent && /^web-(chat|project)-(p[0-9a-f]{8})-([a-z]+)-([0-9a-f]{24})$/.exec(w.session);
    if (chat && chat[2] === w.project_id && cliNames.has(chat[3]) && (!w.provider || w.provider === chat[3])) {
      const app = apps.find(a => !a.terminal && a.project === w.project_id && a.program === chat[3] && a.reference === chat[4] && !!a.direct === (chat[1] === 'project') && a.ids.includes(w.id));
      const name = cliNames.get(chat[3]);
      all.push({kind:'conversation', id:w.id, project:w.project_id, place:`login ${name}`, state:w.status, at:w.at,
        text:app?.title || first(w.task) || name, more:[name,w.model].filter(Boolean).join(' · '), href:app ? cliHref(app) : to.run(w.id)});
      continue;
    }
    all.push({ kind: agent ? "agent" : "command", id: w.id, project: w.project_id, place: agent ? `login ${known(w.provider)}` : "commands", state: w.status, at: w.at,
      detail: first(w.task), text: agent ? first(w.task) || tr("no task text", "작업 설명 없음") : tr("1 command", "명령 1개"), more: agent && doingNow(w.activity), href: to.run(w.id) });
  }
  // One that failed counts until the project sends the next one there, or somebody has seen it.
  const newest = new Map();
  for (const j of jobs) {
    const key = `${j.project_id} ${j.machine}`;
    if (!(newest.get(key)?.started_at >= j.started_at)) newest.set(key, j);
  }
  const stopped = (j) => ["failed", "unknown"].includes(j.phase) && newest.get(`${j.project_id} ${j.machine}`) === j && at - j.seen_at < DAY && !seen.has(j.id);
  for (const j of jobs) if (j.live || stopped(j))
    all.push({ kind: "job", id: j.id, job: j.job, observed: j.seen_at, project: j.project_id, place: `machine ${j.machine}`, state: j.phase === "unknown" ? "lost" : j.phase, at: j.live ? j.started_at : j.seen_at, text: jobName(j), more: j.why && jobWhy(first(j.why)), href: to.run(j.id) });
  const down = new Set(machines.filter((m) => DOWN.includes(m.state)).map((m) => `machine ${m.name}`));
  // What runs where nobody can look may run no more.
  for (const w of all) w.tone = w.state === "lost" || (w.kind === "job" && w.state !== "failed" && down.has(w.place)) ? "warn" : tone(w.state);
  return all;
}

/// The rows of one project, what stopped first.
function rows(mine, owner) {
  const alike = Map.groupBy(mine, (w) => `${w.kind} ${w.place} ${w.state}`);
  return [...alike].flatMap(([key, all]) => {
    if (all.length <= ALONE[all[0].kind]) return all.map((w) => ({ ...w, n: 1 }));
    const [{ kind, project, place, state, tone }] = all;
    return [{ kind, project, place, state, tone, members: all, n: all.length, id: `${owner} ${key}`, at: kind === "conversation" ? undefined : Math.min(...all.map((w) => w.at)), text: some(all.length, kind),
      more: kind === 'conversation' ? `${all.slice(0, 2).map(w => w.session ? sessionName(w.session) : w.text).join(', ')} +${all.length - 2}`
        : kind === "job" && [...new Set(all.map((w) => w.text))].slice(0, ROWS).join(", "), href: project ? to.project(project) : kind === "job" ? "#/jobs" : all[0].href }];
  }).sort((a, b) => RANK.indexOf(a.tone) - RANK.indexOf(b.tone));
}

function sessionName(s) {
  return s.name || (s.pid ? `PID ${s.pid}` : s.id);
}

function place(key, machines) {
  if (key === "pi") return { key, name: "Pi", href: "#/projects", here: true };
  if (key === "commands") return { key, name: tr("Commands"), href: "#/projects", here: true };
  const name = key.slice(key.indexOf(" ") + 1);
  if (key.startsWith("login ")) return { key, name, href: "#/usage", here: true };
  const m = machines.find((o) => o.name === name);
  return { key, name, href: m ? to.machine(name) : to.jobs(name), here: false, known: m?.state === "available", scheduler: m?.scheduler, down: DOWN.includes(m?.state) ? m.state : null, partly: m?.off?.length > 0 };
}

/// Who works, where, and what joins them: {projects, places, rows, hidden}. What stopped or asks comes first,
/// and else all goes by its name: what ends moves nothing else. `seen` are the runs that somebody has put aside.
export function gather({ projects = [], live = [], sessions = [], apps = [], jobs = [], machines = [], seen = new Set(), at = 0 }, expanded = null) {
  const by = Map.groupBy(works({ live, sessions, apps, jobs, machines, seen, at }), (w) => w.project ?? w.directory ?? "");
  const worst = (p) => Math.min(RANK.indexOf(p.rows[0].tone), RANK.indexOf("live"));
  const omitted = [];
  const all = [...by].map(([key, mine]) => {
    const p = projects.find((p) => p.id === key);
    const made = rows(mine, key);
    const open = made.length > ROWS && expanded === key;
    const shown = made.length > ROWS ? made.slice(0, open ? MOST : ROWS - 1) : made;
    const name = p?.name ?? (mine[0].project ? tr("Unlisted project", "목록에 없는 프로젝트") : key.split("/").at(-1) || tr("No known project", "프로젝트 미확인"));
    const rest = made.slice(shown.length);
    return { key, name, href: mine[0].project ? to.project(key) : shown[0].href,
      rows: shown, open, more: rest.reduce((n, r) => n + r.n, 0),
      omitted: open ? rest.flatMap(r => r.members ?? [r]) : [] };
  }).sort((a, b) => worst(a) - worst(b) || a.name.localeCompare(b.name) || (a.key < b.key ? -1 : 1));
  // A basename alone cannot distinguish two folders in a native phone picker.
  for (const group of Map.groupBy(all, p => p.name).values()) if (group.length > 1) {
    for (const p of group) {
      const path = projects.find(item => item.id === p.key)?.root || p.key;
      if (path) p.name = path.endsWith(`/${p.name}`) ? path : `${p.name} · ${path}`;
    }
  }
  const shown = all.slice(0, MOST);
  const left = all.slice(MOST);
  for (const p of left) for (const w of by.get(p.key)) omitted.push({ ...w, owner: p.name });
  const of = tone => omitted.filter(w => w.tone === tone).length;
  const lines = shown.flatMap((p) => p.rows);
  const rank = (key) => PLACES.indexOf(key.split(" ", 1)[0]);
  let places = [...new Set([...lines.map((r) => r.place), ...machines.filter(out).map((m) => `machine ${m.name}`)])]
    .sort((a, b) => rank(a) - rank(b) || a.localeCompare(b)).map((key) => place(key, machines));
  for (const r of lines) r.on = places.find((p) => p.key === r.place);
  const tools = places.filter(p => p.here);
  const local = { key: "local", name: tr("This computer", "이 컴퓨터"), href: "#/machines", here: true };
  const remote = { key: "remote", name: tr("Remote jobs", "원격 작업"), href: "#/jobs" };
  places = places.filter(p => !p.here);
  if (tools.length) places.unshift(local);
  if (lines.some(r => !r.on.here)) tools.push(remote);
  for (const r of lines) {
    r.tool = r.on.here ? r.on.key : remote.key;
    r.host = r.on.here ? local.key : r.on.key;
  }
  function axis(items, field, href) {
    for (const p of items) p.n = lines.filter(r => r[field] === p.key).reduce((n, r) => n + r.n, 0);
    if (items.length > MOST) {
      const ill = p => p.down || p.partly || lines.some(r => r[field] === p.key && ["bad", "warn"].includes(r.tone));
      const kept = [...items.filter(ill), ...items.filter(p => !ill(p))].slice(0, MOST - 1);
      const rest = items.filter(p => !kept.includes(p));
      const key = `rest-${field}`;
      items = [...items.filter(p => kept.includes(p)), { key, name: tr(`${rest.length} more`, `외 ${rest.length}개`), href, n: rest.reduce((n, p) => n + p.n, 0), partly: rest.some(p => p.down || p.partly) }];
      for (const r of lines) if (rest.some(p => p.key === r[field])) r[field] = key;
    }
    return items;
  }
  // Keep the real endpoints: membership of an overflow card can change on each refresh.
  const hosts = axis(places, "host", "#/machines"), sources = axis(tools, "tool", "#/projects");
  // Trace the loaded work, not just the capped drawing. Keep card counts (n)
  // separate so choosing a hidden route never displaces an urgent project.
  const routes = [tools, places].map(items => items.filter(p => p.n).map(({ key, name, n }) => ({ key, name, n, members: [] })));
  const endpoints = new Map(routes.flat().map(p => [p.key, p]));
  function add(key, w, axis) {
    if (!endpoints.has(key)) {
      const name = key === local.key ? local.name : key === remote.key ? remote.name : place(key, []).name;
      const route = { key, name, n: 0, members: [] };
      endpoints.set(key, route);
      routes[axis].push(route);
    }
    endpoints.get(key).members.push(w);
  }
  routes.push(all.map(p => {
    const members = by.get(p.key);
    for (const w of members) {
      w.owner = p.name;
      const job = w.kind === 'job';
      add(job ? remote.key : w.place, w, 0);
      add(job ? w.place : local.key, w, 1);
    }
    return { key: `project ${p.key}`, name: p.name, members, n: shown.includes(p) ? members.length - p.more : 0 };
  }));
  return { projects: shown, routes, places: hosts, tools: sources, rows: lines, omitted, hidden: { projects: left.length, bad: of("bad"), warn: of("warn") } };
}

// ---- The drawing. Heights are the same here and in app.css, so nothing has to be measured: the lines
// are drawn in a box as high as both sides, and stretched to its width.

const HEAD = 42;
const ROW = 48;
const REST = 44;
const GAP = 14;
const PLACE = 68;

/// The lines as {row, d, width}, and how high all of it is.
export function wires({ projects, places, tools, rows }) {
  const high = projects.map((p) => HEAD + p.rows.length * ROW + (p.more || p.open ? REST : 0));
  const left = high.reduce((a, b) => a + b, 0) + (projects.length - 1) * GAP;
  const height = Math.max(left, places.length * PLACE, tools.length * PLACE);
  let top = (height - left) / 2;
  const from = new Map();
  projects.forEach((p, i) => {
    p.rows.forEach((r, j) => from.set(r, top + HEAD + (j + 0.5) * ROW));
    top += high[i] + GAP;
  });
  const path = (a, b) => `M0 ${a.toFixed(1)}C50 ${a.toFixed(1)} 50 ${b.toFixed(1)} 100 ${b.toFixed(1)}`;
  return { height, lines: rows.map((row) => {
    const end = (items, field) => {
      const mates = rows.filter(r => r[field] === row[field]);
      return (items.findIndex(p => p.key === row[field]) + 0.5) * height / items.length + (mates.indexOf(row) - (mates.length - 1) / 2) * Math.min(8, 28 / mates.length);
    };
    const y = from.get(row);
    return { row, width: Math.min(6, 2 + Math.log2(row.n)).toFixed(1), d: path(y, end(places, "host")), input: path(end(tools, "tool"), y) };
  }) };
}

const WORDS = { asking: () => mark("diamond", tr("asks you")), lost: () => mark("query", tr("result unknown", "결과 미확인"), "warn"), login_required: () => mark("bang", tr("needs login", "로그인 필요")) };
const said = (name) => (WORDS[name] ?? (() => state(name)))();

// The jobs endpoint serves OMS records, not a fresh scheduler query.
const lastState = r => tr(`Last: ${stateLabel(r.state)}`, `마지막: ${stateLabel(r.state)}`);
function reported(r, stale) {
  if (r.kind !== 'job') return [said(r.state), r.at && h('span.age', null, r.tone === 'bad' ? when(r.at) : age(r.at, true))];
  const items = r.members ?? [r];
  const oldest = items.every(j => Number.isFinite(j.observed) && j.observed > 0) ? Math.min(...items.map(j => j.observed)) : null;
  const status = ['failed', 'lost'].includes(r.state) ? said(r.state)
    : stale || !r.on.known || !oldest ? mark('bang', lastState(r), 'warn') : state(r.state, lastState(r));
  return [status, h('span.age', { title: r.members ? tr('Oldest OMS record in this group', '묶음에서 가장 오래된 OMS 기록') : null },
    oldest ? when(oldest) : tr('Time unknown', '시각 미확인'))];
}

function chooseWork(group, open, origin) {
  const dialog = document.getElementById("quick");
  const label = group.label ?? tr("Choose work", "작업 선택");
  const total = h("small.jump-total");
  const notice = h("small.jump-notice", { role: "status" });
  const button = origin.closest("button") ?? [...origin.closest(".flow").querySelectorAll("button.work")].find(el => el.dataset.key === group.id);
  const parent = button?.closest("article")?.querySelector(".top") ?? button?.closest('.where')?.querySelector('select.trace');
  dialog.addEventListener("close", () => {
    if (document.activeElement === document.body) (button?.isConnected ? button : parent)?.focus();
  }, { once: true });
  const choices = group.members.map(w => {
    const s = w.session;
    const name = s ? sessionName(s) : w.detail || w.text;
    const job = w.kind === 'job';
    const extra = group.label ? [w.owner, job ? lastState(w) : stateLabel(w.state)] : [];
    const detail = [...extra, job && (w.observed > 0 ? age(w.observed) : tr('Time unknown', '시각 미확인')),
      job && w.job && `Slurm ${w.job}`, job && 'OMS ' + w.id, (job || group.label) && w.place, !job && (s?.id ?? w.id),
      s?.model ?? (w.more || (!job && !group.label && w.place)), s?.name && s.pid && `PID ${s.pid}`].filter(Boolean).join(' · ');
    const kind = KINDS_KO[w.kind];
    const ids = [s?.id ?? w.id, w.job, s?.pid].filter(Boolean).map(id => searchText(String(id)));
    return { w, name, detail, ids, find: searchText(`${name} ${detail} ${w.kind} ${kind}`) };
  });
  quickList(dialog, {
    label, placeholder: tr("Name, model or ID…", "이름, 모델 또는 ID…"), emptyText: tr("No results", "검색 결과 없음"),
    tools: () => h("div.jump-filters", null, h("b", null, label), group.state && (group.kind === 'job' ? lastState(group) : said(group.state)), total,
      group.kind === 'job' && h('small', null, tr('OMS snapshot · map shows oldest record', '열 때의 OMS 기록 · 지도는 가장 오래된 시각')),
      group.label && h('small', null, tr('Snapshot · loaded items only', '열 때 불러온 항목만 표시')), notice),
    search(query) {
      const words = query.split(/\s+/).slice(0, 12);
      const found = choices.filter(c => words.every(word => c.find.includes(word)));
      // Enter opens the first result: job 12 should beat 120 even beyond the first page.
      const exact = c => c.ids.some(id => words.includes(id));
      if (query) found.sort((a, b) => exact(b) - exact(a));
      total.textContent = `${Math.min(40, found.length)} / ${found.length}`;
      notice.textContent = found.length > 40 ? tr("First 40 · Refine search", "첫 40건 · 검색어를 더 입력하세요") : "";
      return found.slice(0, 40);
    },
    render: c => h("span", null, h("b", null, c.name), h("small", null, c.detail)),
    valid({ w: { session: s } }) {
      if (!s || sameSession(s, last('/sessions')?.sessions)) return true;
      notice.textContent = tr("Session changed or ambiguous. Reopen from the map.", "세션이 바뀌었거나 구분할 수 없습니다. 실행 현황에서 다시 여세요.");
      return false;
    },
    open: c => open(c.w),
  });
}

export class Flow {
  constructor(draw, saved, remember, visitSession) {
    this.draw = draw;
    this.visitSession = visitSession;
    this.remember = remember;
    this.pinned = saved?.pinned ?? null;
    this.expanded = saved?.expanded ?? null;
    this.origin = saved?.origin;
    this.lit = this.el = null;
  }

  keep(origin) {
    this.remember?.({ expanded: this.expanded, pinned: this.pinned, origin });
  }

  returnRow(from) {
    const origin = this.origin;
    if (!origin || !(from === origin.href || from.startsWith(`${origin.href}/`))) return;
    if (origin.omitted) return [...(this.el?.closest('.where')?.querySelectorAll('[data-omitted]') ?? [])].find(el => el.dataset.omitted === origin.key);
    return [...(this.el?.querySelectorAll(".work") ?? [])].find(el => el.dataset.key === origin.key && el.getClientRects().length);
  }

  pin(key) {
    this.pinned = key;
    this.keep();
    this.light(null);
    this.draw();
  }

  picker() {
    if (!this.shown?.length) return null;
    const label = tr('Trace loaded work · shown / loaded', '연결 강조 · 표시 / 불러온 항목');
    const labels = [tr('Tools', '기능'), tr('Machines', '머신 · 클러스터'), tr('Projects', '프로젝트')];
    return h("select.trace", { "aria-label": label, title: label, onchange: e => this.pin(e.target.value || null) },
      h("option", { value: "", "data-key": "all" }, tr("Trace routes", "연결 강조")),
      this.routes.map((routes, i) => h('optgroup', { label: labels[i] },
        routes.map(p => h('option', { value: p.key, 'data-key': p.key, selected: this.pinned === p.key }, `${p.name} · ${p.n}${p.n < p.members.length ? `/${p.members.length}` : ''}`)))));
  }

  /// `whole` tells whether all that it is made of could be read.
  render(data, whole) {
    const all = gather(data, this.expanded);
    // A lone link can become a group button (or split back into links) on a live refresh.
    const focus = this.where?.ownerDocument.activeElement;
    if (this.where?.contains(focus)) {
      const active = focus.matches('.work') && this.shown.find(r => r.id === focus.dataset.key);
      const ids = active && new Set((active.members ?? [active]).map(w => w.id));
      const match = active && all.rows.find(r => r.kind === active.kind && (r.members ?? [r]).some(w => ids.has(w.id)));
      this.restore = { focus, key: match?.id, owner: focus.closest('article')?.dataset.key };
    }
    this.shown = all.rows;
    if (!all.projects.some(p => p.open)) this.expanded = null;
    this.routes = all.routes;
    const route = this.pinned && all.routes.flat().find(p => p.key === this.pinned);
    if (!route) this.pinned = null;
    const pick = r => e => {
      if (e.button || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
      e.preventDefault();
      const open = w => {
        // Remember the current visit before changing hash; a split can route to a different primary.
        const origin = { key: r.id, omitted: !!r.label };
        this.keep(origin);
        if (w.session) this.visitSession(w.session.id);
        else location.hash = w.href;
        origin.href = location.hash;
      };
      if (r.members) chooseWork(r, open, e.currentTarget);
      else open(r);
    };
    const row = (r) => {
      const text = r.members ? tr(r.text, `${KINDS_KO[r.kind]} ${r.n}개`) : r.text;
      return line(r.members ? "button.row.work" : "a.row.work", { class: r.tone, onclick: pick(r),
      ...(r.members ? { type: "button", "aria-haspopup": "dialog" } : { href: r.href }), title: text, "data-key": r.id, "data-lit": r.id, "data-tool": r.tool, "data-host": r.host, "data-place": r.on.key, "data-local": r.on.here }, {
      text, side: r.members && h("small", null, tr("Choose", "선택")), meta: [...reported(r, data.stale),
        // Where the lines have no room this stands for them.
        h("span.spot", null, r.on.here ? [r.on.name, " · ", tr("Local", "로컬")] : [tr("Remote", "원격"), " · ", r.on.name]), r.more && h("span.last", null, r.more)] });
    };
    const counts = new Map(all.routes.slice(0, 2).flat().map(r => [r.key, r.members.length]));
    const spot = (p) => {
      const total = counts.get(p.key);
      const count = total > p.n ? `${p.n}/${total}` : p.n;
      const entries = total > p.n ? tr(`${p.n} shown of ${total} loaded`, `불러온 ${total}개 중 ${p.n}개 표시`)
        : tr(`${p.n} displayed items, including queued or stopped work`, `표시된 항목 ${p.n}개 · 대기 및 중단 포함`);
      const source = all.tools.includes(p) && p.key !== "rest-tool";
      const hint = source ? tr(" · Toggle route highlight", " · 연결 강조 고정/해제") : "";
      const action = source ? { type: "button", "aria-pressed": String(this.pinned === p.key), onclick: () => {
        this.pin(this.pinned === p.key ? null : p.key);
      } } : { href: p.href };
      return h("div", { "data-key": p.key }, h("div", null,
      h(source ? "button.place" : "a.place", { title: (p.n ? `${p.name} · ${entries}` : p.name) + hint, class: [(p.down || p.partly) && "ill", (p.down || p.partly || p.scheduler) && "noted"].filter(Boolean).join(" ") || null, ...action, "data-lit": p.key },
        h("b", null, p.name), (p.n > 1 || total > p.n) && h("span.num.quiet", { "aria-label": entries }, count),
        p.down ? said(p.down) : p.partly ? mark("bang", tr("partly down", "일부 중단")) : p.scheduler && h("small.quiet", null, p.scheduler))));
    };
    if (!all.rows.length) return [whole && h("p.note.quiet", null, tr("Nothing runs now.", "실행 중인 작업이 없습니다.")), all.places.length > 0 && h("div.to.only", { role: "group", "aria-label": tr("Machines out of service", "중단된 머신") }, all.places.map(spot))];
    const { height, lines } = wires(all);
    const { projects: more, bad, warn } = all.hidden;
    const find = (members, id, label) => h('button.omitted', { type: 'button', 'data-omitted': id, 'aria-label': label,
      'aria-haspopup': 'dialog', onclick: pick({ members, id, label }) }, tr(`Find ${members.length} more`, `나머지 ${members.length}개 찾기`));
    const links = field => h(`div.wires.${field === "input" ? "input" : "output"}`, { "aria-hidden": "true" }, svg("svg", { viewBox: `0 0 100 ${height}`, preserveAspectRatio: "none" }, ...lines.map(({ row: r, [field]: d, width }) =>
      Object.assign(svg("a", { class: r.tone, href: r.href, tabindex: "-1", "data-key": r.id, "data-lit": r.id },
        svg("path", { class: "reach", d }), svg("path", { class: "wire", d, "stroke-width": width }), ...(r.tone === "live" ? [svg("path", { class: "pulse", d, "stroke-width": width })] : [])), { onclick: pick(r) }))));
    const total = route?.members.length;
    const project = route && data.projects?.find(p => `project ${p.id}` === route.key);
    const href = project ? to.project(project.id) : route?.key.startsWith('machine ') ? place(route.key, data.machines ?? []).href : null;
    const destination = href && {
      href, 'data-omitted': `open:${route.key}`,
      onclick: e => {
        if (!e.button && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey)
          this.keep({ key: `open:${route.key}`, omitted: true, href });
      },
    };
    // Keep the wrapper across unpinning so morph never detaches the focused map.
    const summary = h('div.route-summary', { 'data-key': 'route-summary', onkeydown: e => {
      if (e.key === 'Escape' && !e.isComposing) { e.preventDefault(); this.pin(null); }
    } }, route && [h(href ? 'a' : 'span', destination || null, h('b', null, route.name), ' · ', tr(`${route.n} on map`, `지도에 ${route.n}개`)),
      h('button', { type: 'button', 'data-omitted': `trace:${route.key}`, 'aria-haspopup': 'dialog',
        onclick: pick({ members: route.members, id: `trace:${route.key}`, label: tr(`All loaded · ${route.name}`, `불러온 전체 작업 · ${route.name}`) }) },
      tr(`Find all ${total}`, `전체 ${total}개 찾기`))]);
    return [summary, h("div.flow-labels", { "aria-hidden": "true" }, h("span", null, tr("Tools", "도구")), h("span", null, tr("Projects & sessions", "프로젝트 · 세션")), h("span", null, tr("Machines", "머신 · 클러스터"))),
      h("div.flow", { onkeydown: e => {
        if (e.key !== "Escape" || e.isComposing || this.pinned === null) return;
        e.preventDefault(); this.pin(null);
      } },
      h("div.to.sources", { role: "group", "aria-label": tr("Tools", "도구") }, all.tools.map(spot)), links("input"),
      h("div.from", null, all.projects.map((p) => h("article", { "data-key": p.key },
        h("a.top", { href: p.href, "data-lit": p.key }, tile(p.key, p.name), h("b", null, p.name)), p.rows.map(row),
        (p.open || p.more > 0) && h('div.map-rest', { 'data-key': 'expand' }, h("button.rest", { type: "button", "aria-expanded": String(p.open), onclick: () => {
          this.expanded = p.open ? null : p.key; this.keep(); this.draw();
        } }, p.open ? tr("Show less", "접기") : tr(`and ${p.more} more`, `외 ${p.more}개 더 보기`)),
        p.omitted.length > 0 && find(p.omitted, `project:${p.key}`, tr(`${p.name} · Find ${p.more} more`, `${p.name} · 나머지 ${p.more}개 찾기`)))))),
      links("d"),
      h("div.to", { role: "group", "aria-label": tr("Machines", "머신 · 클러스터") }, all.places.map(spot))),
    more > 0 && h('div.map-overflow', null, h('a', { href: '#/projects' }, tr(some(more, 'more project'), `외 프로젝트 ${more}개`)),
      bad > 0 && mark('bang', tr(`${bad} failed items`, `실패 항목 ${bad}개`), 'bad'), warn > 0 && mark('bang', tr(`${warn} items to check`, `확인할 항목 ${warn}개`), 'warn'),
      find(all.omitted, 'projects', tr('Find work in other projects', '다른 프로젝트의 작업 찾기')))];
  }

  // Pointer travel over many crossing lines must not redraw the entire overview.
  light(key) {
    this.lit = key;
    const lit = this.pinned ?? key, matches = new Set(), ends = new Set();
    for (const row of this.el.querySelectorAll(".work")) {
      const { lit: id, host, tool, place, local } = row.dataset;
      const owner = row.closest('article').dataset.key;
      const on = this.pinned ? lit === `project ${owner}` || lit === place || lit === (local !== undefined ? 'local' : 'remote')
        : lit !== null && [id, host, tool, owner].includes(lit);
      row.classList.toggle("on", on);
      if (on) { matches.add(id); ends.add(host); ends.add(tool); }
    }
    const select = this.el.closest(".where")?.querySelector("select.trace");
    if (select && select.value !== (this.pinned ?? "")) select.value = this.pinned ?? "";
    this.el.classList.toggle("lit", matches.size > 0);
    for (const wire of this.el.querySelectorAll(".wires a")) wire.classList.toggle("on", matches.has(wire.dataset.lit));
    for (const place of this.el.querySelectorAll(".place")) {
      place.classList.toggle("on", ends.has(place.dataset.lit));
      if (place.matches("button")) place.setAttribute("aria-pressed", String(place.dataset.lit === this.pinned));
    }
  }

  drawn(main) {
    const el = main.querySelector(".flow"), restore = this.restore;
    this.restore = null;
    const same = el === this.el;
    this.el = el;
    this.where = main.querySelector('.where');
    if (restore && !restore.focus.isConnected && document.activeElement === document.body && this.where) {
      const row = [...this.where.querySelectorAll('.work')].find(r => r.dataset.key === restore.key);
      const owner = [...this.where.querySelectorAll('article')].find(a => a.dataset.key === restore.owner);
      const target = row ?? owner?.querySelector('.top') ?? this.where.querySelector('select.trace') ?? this.where.querySelector('h2');
      target?.focus({ preventScroll: true });
      if (target?.matches(':focus-visible')) target.scrollIntoView({ block: 'nearest' });
    }
    if (!el) return;
    this.light(this.lit);
    if (same) return;
    const light = (key) => { if (key !== this.lit && this.pinned === null) this.light(key); };
    const at = (e) => light(e.target.closest("[data-lit]")?.dataset.lit ?? null);
    el.addEventListener("pointerover", (e) => { if (e.pointerType === "mouse") at(e); });
    el.addEventListener("focusin", (e) => { if (e.target.matches(":focus-visible")) at(e); });
    for (const name of ["pointerleave", "focusout"]) el.addEventListener(name, () => light(null));
  }
}
