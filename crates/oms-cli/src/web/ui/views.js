// Every page but the one of a run. A view is {title, render()}; `draw` draws it again.
import { age, apart, count, h, icon, known, morph, now, short, some, span, stamp, svg, when } from "./dom.js";
import { act, get, net, refresh, use } from "./api.js";
import { Actions, Opening, ask, button, direct } from "./act.js";
import { computers, here, machine, measured } from "./computers.js";
import { preferences, searchText, sheet, tr } from "./desk.js";
import { Flow } from "./flow.js";
import { changes, checkout, goals, journal, journalSearch } from "./project.js";
import { aside, putAside, seen } from "./notices.js";
import { CLOSED, broke, canOpenPi, choice, decides, empty, facts, flags, fold, ill, jobLimit, jobName, jobTable, lastly, line, liveRow, logins, mark, matchingTitles, mobile, model, note, omsState, openIn, part, planDetail, projectRow, reads, runRow, runStatus, section, sessionRow, sessionState, stands, state, stateLabel, summary, table, taken, tile, title, to, tokenAmount, troubles, unfold, unheard, unreached, waitingRow, jobWhy, limitName } from "./parts.js";
import { Today, offer } from "./today.js";
import { nativeMenu, projectBoard, conversationLayouts, splitMembers } from "./workspace.js";
import { cliNames, terminalLabel } from './parts.js';
import { apps } from './console.js';

const waitingList = (items) => h("div.rows", null, items.map((i) => waitingRow(i)));

// A directory basename can be identical to a registered project's ID.
const whose = (item) => item.project_id ?? `name:${item.project}`;
/// The projects of these items by what tells them apart, each with a name that does so too.
function owners(items, only) {
  const known = use("/overview").data?.projects ?? [];
  const names = new Map(items.map((i) => [whose(i), i.project]));
  if (only && !names.has(only)) names.set(only, known.find(p => p.id === only)?.name ?? tr("Selected project", "선택한 프로젝트"));
  const all = [...names].map(([id, name]) => ({ id, name, root: known.find((p) => p.id === id)?.root }));
  const label = (p) => (all.some((o) => o !== p && o.name === p.name) ? `${p.name} ${apart(p, all) || p.id}` : p.name);
  return all.map((p) => [p.id, label(p)]).sort(([, a], [, b]) => (a < b ? -1 : 1));
}

/// Search, filter and order of a list of projects, kept while the page is open. What `more` makes stands beside them.
function projectList(draw, more, filters) {
  let { text = "", only = "all", by = "first" } = filters;
  const change = () => { Object.assign(filters, { text, only, by }); draw(); };
  const FILTERS = {
    all: [tr("All", "전체"), () => true], waiting: [tr("Needs you"), (p) => p.waiting > 0 || openIn(p, "asking").length > 0],
    live: [tr("At work"), (p) => p.now?.counts.running > 0 || p.now?.counts.waiting > 0 || openIn(p).some(working)],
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
    const find = searchText(text.trim());
    const found = projects.filter((p) => !find || [p.name, p.root, p.id].some((s) => searchText(String(s ?? "")).includes(find)));
    const shown = found.filter(FILTERS[only][1]);
    if (ORDERS[by]) shown.sort(ORDERS[by]);
    return [
      h("div.tools", null,
        h("input", { type: "search", "aria-label": tr("Search projects", "프로젝트 검색"), placeholder: `${tr("Search projects", "프로젝트 검색")}${matchMedia("(hover: hover) and (pointer: fine)").matches ? " (/)" : ""}`, maxlength: 4096, value: text, oninput: (e) => { text = e.target.value; change(); } }),
        choice(tr("Show", "표시"), Object.entries(FILTERS).filter(([name, [, test]]) => name !== "away" || name === only || projects.some(test))
          .map(([name, [word, test]]) => [name, [word, r.data && h("span.num", null, ` ${found.filter(test).length}`)]]), only, (v) => { only = v; change(); }),
        h("label.order", null, tr("Order ", "정렬 "), h("select", { onchange: (e) => { by = e.target.value; change(); } },
          h("option", { value: "first", selected: by === "first" }, tr("Recommended", "추천순")), h("option", { value: "used", selected: by === "used" }, tr("Last used", "최근 사용순")), h("option", { value: "name", selected: by === "name" }, tr("Name", "이름순")))),
        more()),
      part(r, () => (shown.length ? h("div.rows", null, shown.map(projectRow))
        : projects.length ? empty(tr("No project fits this search and filter.", "일치하는 프로젝트가 없습니다."), " ", button(tr("Clear filters", "필터 초기화"), (e) => {
          const input = e.currentTarget.closest("main").querySelector('input[type="search"]');
          input.value = text = "";
          only = "all";
          input.focus();
          change();
        })) : none)),
    ];
  };
}

const NONE = (here) => empty(...reads() === false && use("/overview").data?.terminal === true
  ? here ? [tr("OMS knows no project yet. Add one above, or run OMS in its folder.", "아직 프로젝트가 없습니다. 위에서 추가하거나 그 폴더에서 OMS를 실행하세요.")]
  : [tr("OMS knows no project yet. ", "아직 프로젝트가 없습니다. "), h("a", { href: "#/projects" }, tr("Add one under Projects", "프로젝트 화면에서 추가")), tr(", or run OMS in its folder.", "하거나 그 폴더에서 OMS를 실행하세요.")]
  : [tr("OMS knows no project yet. One appears here after the first run in it.", "아직 프로젝트가 없습니다. 첫 실행 뒤 여기에 표시됩니다.")]);

/// What waits is shown first, and only so much of it: the inbox has all.
const TOP = 4;

/// What Pi asks is no item of the inbox: how much it is, and where the first is answered.
function asked(only) {
  const all = (use("/sessions").data?.sessions ?? []).filter(s => s.state === "asking" && (!only || s.project_id === only)), first = all.find(s => !s.twice);
  return [all.length, [tr(`${some(all.length, "question")} for you`, `질문 ${count(all.length)}건`), first && to.session(first.id)]];
}

/// How it all stands, in words.
function standing(d) {
  const talks = use("/sessions").data?.sessions ?? [];
  const [asks, question] = asked();
  const [wait, works] = [d.inbox_total, d.counts.running + talks.filter(working).length];
  if (!wait && !asks && !works) return tr("Overview");
  const parts = [wait > 0 && [tr(`${some(wait, "decision")}${asks ? " and" : " for you"}`, `결정 필요 ${count(wait)}건`)], asks > 0 && question, works > 0 && [tr(`${count(works)} at work`, `진행 중 ${count(works)}건`)]].filter(Boolean);
  // Each part stays on one line.
  return parts.map(([text, href], i) => [i > 0 && " ", h("span", null, href ? h("a", { href }, text) : text, i < parts.length - 1 && !text.endsWith(" and") && ",")]);
}

/// A project that has something to say: its conversations, and what is going on in it.
function* chatLayouts(sessions) {
  const used = new Set();
  for (const group of conversationLayouts(sessions)) {
    const layout = splitMembers(group.rows, group.tools, group.order, group.panes.map(p => p.id), app => {
      if (used.has(app.reference)) return false;
      used.add(app.reference); return true;
    });
    if (group.rows.length > 1 || layout.apps.length) yield {...group, layout};
  }
}
function splitLink(group, s, tool) {
  return (e) => {
    if (e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    group.layout.focus(tool);
    const primary = group.select(s);
    if (primary) location.hash = to.session(primary.id);
  };
}
const splitName = (n) => tr(`Split chat · ${n}`, `분할 대화 · ${n}`);
const splitChip = (label) => h("span.split-chip", null, label);
function splitSet(group, members, render) {
  const peers = group.rows.filter(Boolean);
  const {apps, ids, number} = group.layout;
  const active = apps.find(a => a.tool.active);
  const picked = active?.s ?? peers.find(s => s.id === group.active) ?? peers[0];
  const label = splitName(ids.length), missing = group.panes.length - peers.length;
  const owners = new Set(group.panes.map(p => p.project));
  const scope = owners.has(null) ? tr("Project unknown", "프로젝트 미확인") : tr(`${owners.size} projects`, `프로젝트 ${owners.size}개`);
  const projects = owners.size > 1 && (use("/overview").data?.projects ?? []);
  const names = projects && [...owners].map(id => projects.find(p => p.id === id)?.name || id || tr("Unassigned", "소속 미확인")).join(" + ");
  return h("div.rows.split-set", { "data-key": `layout:${members[0].id}`, role: "group", "aria-label": label },
    h("header", null, icon("sessions"), h("b", null, label),
      names && h("small", { title: names }, scope),
      missing > 0 && h("small", null, tr(`${missing} unavailable`, `연결 안 됨 ${missing}개`)),
      h("a", { href: to.session(picked.id), onclick: splitLink(group, picked, active?.tool) }, tr("Open split", "분할 열기"), " →")),
    names && members.length < peers.length && h("small.split-owners", { title: names }, names),
    h('div.split-members', null, ids.map(key => {
      const peer = members.find(s => s.id === key);
      if (peer) return render(peer, {onclick:splitLink(group,peer), picked:!active && peer === picked, number:number(key)});
      const pane = apps.find(a => a.key === key && members.includes(a.s));
      if (!pane) return null;
      const {app,s,tool} = pane;
      const name = app.shell ? terminalLabel(app.slot) : cliNames.get(app.program);
      return line('a.row.session.alone', {class:active === pane ? 'picked' : null, 'data-key':key, href:to.session(s.id), onclick:splitLink(group,s,tool)}, {
        text:h('b',null, number(key) ? `${number(key)} · ` : null, app.title || name),
        meta:app.title && app.title !== name && name, side:app.shell ? icon('terminal') : app.state && state(app.state),
      });
    })));
}
function projectChats(id, sessions, mine) {
  const blocks = [], included = new Set();
  const namesakes = matchingTitles(mine, s => s.name?.trim() || tr('Conversation', '이름 없는 세션'));
  for (const group of chatLayouts(sessions)) {
    if (!group.rows.some((s) => s?.project_id === id)) continue;
    const peers = group.rows.filter(Boolean);
    const projects = use("/overview").data?.projects ?? [];
    blocks.push(splitSet(group, peers, (s, link) => {
      included.add(s);
      const other = s.project_id !== id && (projects.find((p) => p.id === s.project_id)?.name || s.project_id || tr("Unassigned", "소속 미확인"));
      return sessionRow(s, null, { ...link, chip: [other && splitChip(other), link.picked && splitChip(tr("Last selected", "마지막 선택"))] }, namesakes.has(s));
    }));
  }
  const rest = mine.filter((s) => !included.has(s));
  return [blocks, rest.length > 0 && h("div.rows", null, rest.map((s) => sessionRow(s, null, null, namesakes.has(s))))];
}
// Keep mixed groups under their respective projects so a quiet peer cannot outrank a question.
function boardChats(talks, links, where) {
  const seen = new Set();
  return talks.map(s => {
    const group = links.get(s);
    if (!group) return where ? sessionRow(s, where(s)) : h("a.session", { href: to.session(s.id), "data-key": `${s.id} ${s.pid}`, title: s.directory },
      s.name && h("b", null, s.name), (s.last || !s.name) && h("span.last", null, s.last ? lastly(s) : tr("Open the conversation", "대화 열기")),
      h("span.meta", null, state(sessionState(s)), model(s)));
    if (seen.has(group)) return null;
    seen.add(group);
    const members = group.rows.filter(peer => peer && talks.includes(peer));
    return splitSet(group, members, (peer, link) => h("a.session", { href: to.session(peer.id), onclick: link.onclick,
      "data-key": peer.id, title: peer.directory, class: link.picked ? "picked" : null },
      h("b", null, `${link.number} · `, peer.name || peer.last?.text?.slice(0, 80) || peer.terminal || peer.id), state(sessionState(peer)),
      h("small", null, where && [where(peer), " · "], link.picked && [tr("Last selected", "마지막 선택"), " · "], model(peer)),
      link.picked && peer.name && peer.last?.text && h("small.latest", null, lastly(peer))));
  });
}
function card(p, talks, silent, links) {
  const c = p.now?.counts ?? {};
  const failed = (c.failed || 0) + (c.commands_failed || 0);
  return h("article.card", { "data-key": p.id },
    h("a.top", { href: to.project(p.id) }, tile(p.id, p.name), h("b", null, known(p.name)), h("span.age", null, p.used_at ? when(p.used_at) : null)),
    boardChats(talks, links),
    silent.map((o) => h("p.session.quiet", { "data-key": o.terminal }, tr(`Terminal ${o.terminal} is not reachable from here: type /reload in it.`, `터미널 ${o.terminal}에 여기서 연결할 수 없습니다. 그 터미널에서 /reload를 입력하세요.`))),
    (p.waiting > 0 || c.running > 0 || c.waiting > 0 || failed > 0 || c.done > 0) && h("div.tally", null,
      p.waiting > 0 && h("a", { href: to.inbox(p.id) }, mark("diamond", tr(some(p.waiting, "decision"), `결정 필요 ${p.waiting}건`))),
      (c.running > 0 || c.waiting > 0 || failed > 0 || c.done > 0) && h("a", { href: to.project(p.id) },
        c.waiting > 0 && mark("ring", tr(`${count(c.waiting)} queued`, `대기 ${count(c.waiting)}건`)),
        c.running > 0 && mark("half", tr(`${c.running} at work`, `진행 중 ${c.running}건`)),
        failed > 0 && mark("cross", tr(`${failed} failed`, `실패 ${failed}건`)), c.done > 0 && h("span.quiet", null, tr(`${c.done} done`, `완료 ${c.done}건`)))));
}

const working = s => ["working", "compacting", "busy"].includes(sessionState(s));

/// The projects with an open conversation, work or a decision as cards, and the others by name.
function board(projects) {
  return part(use("/sessions"), (d) => {
    const links = new Map();
    for (const group of chatLayouts(d.sessions)) {
      for (const s of group.rows) if (s) links.set(s, group);
    }
    const talks = (p) => d.sessions.filter((s) => s.project_id === p.id);
    const silent = (p) => d.others.filter((o) => o.project_id === p.id);
    const failed = (p) => p.now?.counts.failed > 0 || p.now?.counts.commands_failed > 0;
    const up = (p) => talks(p).length + silent(p).length > 0 || p.waiting > 0 || p.now?.counts.running > 0 || p.now?.counts.waiting > 0 || failed(p);
    const rank = (p) => (p.waiting > 0 || talks(p).some((s) => s.state === "asking") ? 0 : talks(p).some(working) || p.now?.counts.running ? 1 : p.now?.counts.waiting ? 2 : 3);
    const busy = projects.filter(up).sort((a, b) => rank(a) - rank(b) || (b.used_at ?? 0) - (a.used_at ?? 0));
    // One that only stands open is a line; the cards are for what goes on or waits.
    const still = (p) => rank(p) === 3 && silent(p).length === 0 && !failed(p);
    const rest = projects.filter((p) => !up(p));
    const preview = busy.length ? 0 : TOP;
    const more = rest.length > preview + TOP ? rest.slice(preview) : [];
    const names = rows => h("div.names", null, rows.map((p) =>
      h("a", { href: to.project(p.id), "data-key": p.id, title: p.root }, tile(p.id, p.name), h("span", null, known(p.name)))));
    const ids = new Set(projects.map((p) => p.id));
    const lost = d.sessions.filter((s) => !ids.has(s.project_id));
    return [
      busy.some((p) => !still(p)) && h("div.cards", null, busy.filter((p) => !still(p)).map((p) => card(p, talks(p), silent(p), links))),
      busy.some(still) && h("div.rows.open", null, busy.filter(still).flatMap(p => boardChats(talks(p), links, () => p.name))),
      lost.length > 0 && h("div.rows", null, boardChats(lost, links, s => s.directory)),
      d.others.filter((o) => !ids.has(o.project_id)).map(unreached),
      d.silent.map((s) => note("warn", tr(`A Pi process (PID ${s.pid}) does not answer.`, `Pi 프로세스(PID ${s.pid})가 응답하지 않습니다.`))),
      rest.length > 0 && h("div.calm", { "data-key": "other-projects" },
        !more.length ? names(rest) : [preview > 0 && names(rest.slice(0, preview)),
          fold("other-projects", false, tr(`Other projects (${count(more.length)})`, `다른 프로젝트 (${count(more.length)})`), names(more))]),
      !projects.length && NONE(),
      !d.sessions.length && !d.others.length && empty(tr("No Pi session is open. ", "열린 Pi 세션이 없습니다. 프로젝트 폴더에서 "), h("code", null, "oms"), tr(" in the directory of a project starts one.", "를 실행하면 시작됩니다.")),
    ];
  });
}

/// The ledger counts ended runs, not calls or the fraction of a subscription used.
function mix(groups, total) {
  const rows = groups.filter((g) => g.runs > 0).sort((a, b) => b.runs - a.runs);
  if (rows.length > 5) {
    const rest = rows.splice(4);
    rows.push({ key: tr(`Other (${rest.length})`, `기타 (${rest.length})`), runs: rest.reduce((n, g) => n + g.runs, 0) });
  }
  let offset = 0;
  const parts = rows.map(({ runs }) => {
    const bar = svg("rect", { x: offset, width: runs, height: 1 });
    offset += runs;
    return bar;
  });
  return h("a.run-mix", { href: "#/usage" },
    h("h3", null, tr("Worker runs · 7 days", "워커 실행 · 최근 7일"), h("b.run-total", null, short(total))),
    svg("svg", { class: "run-bar", viewBox: `0 0 ${total} 1`, preserveAspectRatio: "none", "aria-hidden": "true" }, ...parts),
    h("ul", { "aria-label": tr("Recorded runs that ended, by provider", "제공자별 종료된 실행 기록") }, rows.map(({ key, runs }) =>
        h("li", null, h("span", null, known(key)), h("b", null, count(runs))))));
}

/// What the runs of all providers used together. What no run reported is unknown, not none.
function spent(groups, chart) {
  const sum = (key) => groups.reduce((n, g) => n + (g[key] ?? 0), 0);
  const runs = sum("runs");
  if (!runs) return empty(tr("No completed worker runs recorded in the last 7 days.", "최근 7일간 종료된 워커 실행 기록이 없습니다."));
  const unmeasured = sum("unmeasured");
  const tokens = (key, open) => [unmeasured === runs ? null : sum(key), unmeasured > 0 || groups.some((g) => g[open])];
  const cached = groups.some((g) => typeof g.cached_tokens === "number");
  const partly = unmeasured > 0 || sum("cache_read_input") < sum("input_tokens") || groups.some((g) => g.input_incomplete);
  const input = tokens("input_tokens", "input_incomplete"), output = tokens("output_tokens", "output_incomplete");
  const cache = [sum("cached_tokens"), partly];
  // The whole number of a lower bound is in the tip and on the page of the usage.
  const metric = (label, [n, open]) => h("div", null, h("dt", null, label), h("dd", { title: tokenAmount(n, open) }, open && Number.isFinite(n) ? `≥ ${short(n)}` : tokenAmount(n)));
  const totals = h("dl", null, metric(tr("Input tokens", "입력 토큰"), input),
    cached && metric(tr("Cached input", "캐시된 입력"), cache), metric(tr("Output tokens", "출력 토큰"), output));
  if (chart && Number.isSafeInteger(runs) && groups.every((g) => Number.isSafeInteger(g.runs) && g.runs >= 0)) {
    return h("div.week-chart", null, mix(groups, runs), totals);
  }
  return h("div.spent", null, h("b", null, tr(`Last 7 days · ${some(runs, 'worker run')}`, `최근 7일 · 워커 실행 ${count(runs)}회`)), totals);
}

// Historical changes omit repeated readings and have no validity deadline.
// Only the saved allowance snapshot can answer what remains now.
const PLANS = "/usage?days=7&by=provider&plans=1";
function balances({ plans, unreported }, compact = false) {
  return [plans?.length ? logins(plans, compact) : empty(tr("No plan readings yet. Run ", "저장된 한도가 없습니다. OMS 호스트에서 "), h("code", null, "oms status"), tr(" on the OMS host to check your providers.", "로 확인하세요.")),
    unreported?.length > 0 && empty(tr(`Remaining quota unknown: ${unreported.join(", ")}.`, `남은 한도 미확인: ${unreported.join(", ")}.`))];
}

function signIns() {
  const canLogin = use('/overview').data?.terminal === true;
  const status = h('p.quiet', { role: 'status' });
  const rows = h('div.desk-list');
  const refresh = button(tr('Refresh', '새로고침'), () => update());
  const providers = [
    ['openai-codex', 'ChatGPT · Codex', tr('ChatGPT account', 'ChatGPT 계정')],
    ['google-ai-ultra', 'Google AI Ultra', tr('Separate from AGY', 'AGY와 별도 인증')],
    ['anthropic', 'Claude · Anthropic', tr('Paid per token, outside Claude plan limits', '구독 한도 외 토큰별 추가 과금')],
  ];
  let selected = 'anthropic', catalog, states, slots = {}, index, shared, expanded = false;
  function consoleRow(allowed, pending) {
    const provider = selected, keys = slots[provider];
    // Browser display preferences only. Never accept free text or persist a credential.
    const names = ['', tr('Personal', '개인'), tr('Work', '업무'), tr('Research', '연구'), tr('Testing', '테스트'), tr('Backup', '예비')];
    const pref = `oms-slot:${provider}:`;
    const read = key => { try { return Number.parseInt(localStorage.getItem(pref + key), 10); } catch { return NaN; } };
    const preferred = read('default');
    index ??= keys[preferred] === 'api_key' ? preferred : Math.max(0, keys.indexOf('api_key'));
    const save = (key, value) => {
      try { localStorage.setItem(pref + key, value); }
      catch { status.textContent = tr('Browser storage unavailable', '브라우저 저장소를 사용할 수 없습니다'); return; }
      rows.firstElementChild.replaceWith(consoleRow(allowed, pending));
    };
    const state = keys[index], profile = index ? `${provider}~${index + 1}` : provider;
    const count = list => list.filter(k => k === 'api_key').length;
    const all = Object.values(slots).flat();
    const total = `${count(all)}${all.includes(null) ? '+' : ''}`;
    const picker = h('select', { 'aria-label': tr('API provider', 'API 공급자'), disabled: pending },
      catalog.map(([id, name]) => {
        const list = slots[id] ?? [], n = count(list);
        return h('option', { value: id }, `${name}${n ? ` · ✓ ${n}` : ''}${list.includes(null) ? ' · ?' : ''}`);
      }));
    picker.value = provider;
    picker.onchange = () => { selected = picker.value; index = undefined; expanded = false; update(null, false, true); };
    const slot = h('select', { 'aria-label': tr('Key slot', '키 번호'), disabled: pending },
      keys.map((key, i) => h('option', { value: String(i) }, `${i === preferred && key === 'api_key' ? '★ ' : ''}${names[read(i)] || tr('Key', '키')} ${i + 1} · ${key === 'api_key' ? tr('✓ Saved', '✓ 등록됨') : key === 'not_ready' ? tr('Empty', '비어 있음') : tr('Unknown', '확인 불가')}`)));
    slot.value = String(index);
    slot.onchange = () => { index = Number(slot.value); rows.firstElementChild.replaceWith(consoleRow(allowed, pending)); };
    const saved = state === 'api_key';
    const tag = h('select', { 'aria-label': tr('Slot label', '키 별칭'), disabled: pending }, names.map((name, i) => h('option', { value: String(i) }, name || tr('No label', '별칭 없음'))));
    tag.value = String(names[read(index)] ? read(index) : 0);
    tag.onchange = () => save(index, tag.value);
    const project = h('select', { 'aria-label': tr('Project', '프로젝트') },
      h('option', { value: '' }, tr('Choose project', '프로젝트 선택')),
      (use('/overview').data?.projects ?? []).map(p => h('option', { value: p.id }, p.name)));
    const open = button(tr('New paid API session', '유료 API 세션 시작'), async () => {
      const id = project.value;
      if (!id || open.disabled || !rows.isConnected) return;
      refresh.disabled = true;
      const held = [...rows.querySelectorAll('button, select')].filter(control => !control.disabled);
      for (const control of held) control.disabled = true;
      try {
        await act(`/projects/${encodeURIComponent(id)}/open`, { fresh: true, confirm_paid_provider: profile });
        if (!rows.isConnected) return;
        document.getElementById('desk').close();
        location.hash = to.project(id);
      } catch (e) {
        const refused = e.told && e.status < 500;
        status.textContent = refused ? `${e.message}.` : tr('Could not confirm launch. Check sessions before retrying.', '실행을 확인하지 못했습니다. 재시도 전에 세션을 확인하세요.');
        if (refused) for (const control of held) control.disabled = false;
      } finally { refresh.disabled = false; }
    });
    open.disabled = true;
    project.onchange = () => { open.disabled = !project.value; };
    const label = shared === 'api_key' ? tr('✓ API key configured', '✓ API 키 설정됨') : shared === 'oauth' ? '✓ OAuth' : shared === 'configured' ? tr('✓ Connected', '✓ 연결됨') : shared === 'empty' ? tr('Not set', '미등록') : tr('Unknown', '확인 불가');
    const extra = h('details.key-slots', { open: expanded || count(keys) > 0 },
      h('summary', null, tr(`Separate keys · ${count(keys)} saved`, `별도 키 · ${count(keys)}개 등록`)),
      keys.length > 1 && h('div.tools', null, slot), h('div.title', null,
      h('small', null, saved ? tr('API key saved', 'API 키 등록됨') : state === 'not_ready' ? tr('No API key', '키 미등록') : tr('Unknown', '확인 불가')),
      canLogin && !pending && (saved || state === 'not_ready') && button(saved ? tr('Replace key', '키 교체') : tr('Add key', '키 등록'), () => update(`${profile}-console`))),
      saved && !pending && keys.length > 1 && h('div.tools', null, tag,
        button(index === preferred ? tr('Clear browser default', '기본 선택 해제') : tr('Default in this browser', '이 브라우저에서 기본 선택'), () => save('default', index === preferred ? -1 : index))),
      h('small', null, tr('Used only in a separate session. Balance not checked.', '별도 세션에서만 사용 · 잔액 미확인')),
      saved && !allowed && h('small', null, tr('Paid sessions disabled by host policy.', '서버 정책상 유료 세션이 꺼져 있습니다.')),
      saved && allowed && canLogin && !pending && h('div.tools', null, project, open));
    extra.ontoggle = () => { if (extra.isConnected) expanded = extra.open; };
    return h('div.key-card', null,
      h('div.key-heading', null, h('b', null, tr('API provider', 'API 공급자')), h('small', null, tr(`Separate API keys · ${total} saved`, `전체 별도 키 · ${total}개 등록`))), picker,
      h('div.title', null, h('b', null, tr('Pi default', 'Pi 공용')), h(['api_key', 'configured', 'oauth'].includes(shared) ? 'small.key-ready' : 'small', null, label),
        canLogin && !pending && shared === 'empty' && button(tr('Add to Pi', 'Pi 공용으로 등록'), () => update(`${provider}-shared`))),
      h('small', null, tr('All projects on this host · usage may be billed', '이 서버의 모든 프로젝트에서 사용 · 과금 가능')),
      extra);
  }
  const attach = 'tmux -S "${XDG_STATE_HOME:-$HOME/.local/state}/oms/pi-auth.sock" attach';
  const target = h('small');
  const help = h('details', null, h('summary', null, tr('How to reach the private terminal', '전용 입력 창 연결 방법')),
    h('p', null, tr('Connect to this host over SSH as the same user and run the copied command. Ctrl+C cancels.', '같은 계정으로 이 서버에 SSH 접속 후 복사한 명령을 실행하세요. 취소는 Ctrl+C입니다.')),
    button(tr('Copy connection command', '연결 명령 복사'), async () => {
      try { await navigator.clipboard.writeText(attach); status.textContent = tr('Copied', '복사했습니다'); }
      catch { status.textContent = tr('Clipboard unavailable', '클립보드를 사용할 수 없습니다'); }
    }));
  const next = h('div.approval', { hidden: true }, target, h('b', null, tr('Waiting for approval', 'Pi 인증 대기 중')),
    h('p', null, tr('Finish in the private Pi terminal within 5 minutes. This page updates automatically.', '5분 안에 Pi 전용 창에서 인증을 마치면 여기에 자동 반영됩니다.')), help);
  let timer, remaining = 0;
  async function update(id, watch = false, keyOnly = false) {
    if (refresh.disabled || reads() !== false || !rows.isConnected) return;
    clearTimeout(timer);
    refresh.disabled = true;
    for (const b of rows.querySelectorAll('button, select')) b.disabled = true;
    status.textContent = id ? tr('Starting Pi…', 'Pi 로그인 시작 중…') : '';
    try {
      const pending = !keyOnly && canLogin && (await act('/pi/login', { provider: id || 'pending' })).pending;
      next.hidden = !pending;
      if (!pending) { target.textContent = ''; help.open = false; }
      if (pending && id) {
        const name = providers.find(([key]) => id === key)?.[1] ?? catalog.find(([key]) => selected === key)?.[1];
        const scope = id.endsWith('-shared') ? tr('Pi default', 'Pi 공용') : id.endsWith('-console') ? tr(`Key ${index + 1}`, `키 ${index + 1}번`) : '';
        target.textContent = [name, scope].filter(Boolean).join(' · ');
      }
      if (pending && !watch) remaining = 32;
      const again = pending && remaining-- > 0;
      if (again) timer = setTimeout(() => update(null, true), 10000);
      if (pending && (watch || id)) {
        status.textContent = again ? '' : tr('No longer checking. Refresh after you sign in.', '더 확인하지 않습니다. 인증을 마친 뒤 새로고침하세요.');
        return;
      }
      status.textContent = tr('Checking Pi…', 'Pi 인증 확인 중…');
      let info;
      if (!keyOnly) {
        info = await act('/pi/sign-ins', {});
        catalog = info.key_providers ?? [['anthropic', 'Anthropic Console']];
        states = info.states;
        slots = info.key_slots ?? { anthropic: [info.console] };
      }
      if (keyOnly || selected !== 'anthropic') {
        info = await act('/pi/sign-ins', { api_provider: selected });
        if (info.api_provider !== selected) throw Error();
        slots[selected] = info.key_slots?.[selected] ?? [info.console];
      }
      shared = info.shared;
      rows.replaceChildren(consoleRow(info.console_allowed === true, pending), h('b.account-list-title', null, tr('Account sign-ins', '계정 연결')), ...providers.map(([key, name, hint]) => {
        const ready = ['oauth', 'configured'].includes(states[key]);
        const label = ready ? tr('Connected', '연결됨') : states[key] === 'not_ready' ? tr('Not connected', '미연결') : tr('Unknown', '확인 불가');
        return h('div', null, h('div.title', null, h('b', null, name), h(ready ? 'small.key-ready' : 'small', null, label),
          canLogin && !pending && !ready && button(tr('Sign in', '로그인'), () => update(key))), h('small', null, hint));
      }));
      const connected = providers.filter(([key]) => ['oauth', 'configured'].includes(states[key])).length;
      status.textContent = canLogin ? tr(`${connected} of ${providers.length} accounts connected`, `계정 ${providers.length}개 중 ${connected}개 연결됨`) : tr('Terminal permission required to sign in.', '로그인하려면 터미널 권한이 필요합니다.');
    } catch (e) {
      // The sign-in goes on in its own terminal: a lost answer does not end the wait.
      const again = watch && remaining-- > 0;
      if (again) timer = setTimeout(() => update(null, true), 10000);
      status.textContent = [e.told && `${e.message}.`, again ? tr('Could not confirm Pi status. Checking again…', 'Pi 상태를 확인하지 못했습니다. 다시 확인하는 중…')
        : tr('Could not confirm Pi status. Refresh before trying again.', 'Pi 상태를 확인하지 못했습니다. 새로고침 후 다시 시도하세요.')].filter(Boolean).join(' ');
    } finally { refresh.disabled = false; }
  }
  sheet(tr('Pi accounts', 'Pi 계정'), h('div.pi-accounts', null, h('div.tools', null, status, refresh), next, rows));
  update();
}

/// What is left of each plan and what a week used: one panel above everything else on the main page.
export function remaining(chart = false, more) {
  if (chart) return h("section.quota", { "data-key": "quota" },
    h("div.title", null, h("h2", null, tr("Usage", "사용량")), h("small.quiet", null, tr("Left in your plans", "남은 구독 한도")), more, h("a.resource-page", { href: "#/usage" }, tr("Details", "자세히"))),
    part(use(PLANS), data => h("div.usage-panel", null, balances(data, true), data.summary.groups && spent(data.summary.groups, true))));
  return h("section.quota", { "data-key": "quota" },
    h("div.title", null, h("h2", null, tr("Left in your plans", "남은 구독 한도")), h("a.resource-page", { href: "#/usage" }, tr("Usage"))),
    part(use(PLANS), data => [balances(data), h("div.week", null, data.summary.groups && spent(data.summary.groups))]));
}


const usable = (d) => d.machines.filter((m) => !CLOSED.includes(m.state));

/// What of each cluster is out of service, said at the top. The page of the machine names all of it.
const NAMED = 2;
const DOWN = () => h("i.shape.bang", { "aria-hidden": "true" });
const outages = (d) => {
  const [m, ...more] = usable(d).filter((m) => m.off?.length > 0);
  if (more.length) return h("a.off", { href: "#/machines" }, DOWN(), tr(`${count(more.length + 1)} machines partly down`, `머신 ${count(more.length + 1)}대 일부 중단`));
  return m && h("a.off", { href: to.machine(m.name), "data-key": m.name }, DOWN(), h("span", null, `${m.name}: ${m.off.slice(0, NAMED).join("; ")}`,
    m.off.length > NAMED && tr(` and ${count(m.off.length - NAMED)} more`, ` 외 ${count(m.off.length - NAMED)}건`), ", ", when(m.looked_at)));
};

const openNews = () => unfold("inbox news", true);
/// What went wrong without a failure, such as a lost connection, and was not put aside.
function odd({ items, total }) {
  const before = seen();
  const n = items.filter((i) => !decides(i) && !broke(i) && !before.has(aside(i))).length;
  return n > 0 && h("a", { href: "#/inbox", onclick: openNews }, tr(`${total > items.length ? "at least " : ""}${count(n)} more to look at`, `확인할 항목 ${total > items.length ? "최소 " : ""}${count(n)}건`));
}

/// What the picture is made of, once all of it was read or could not be.
function picture(flow, d) {
  const all = ["/sessions", "/jobs", "/machines"].map(use);
  if (all.some((r) => !r.data && !r.error)) return part({}, null);
  const [talks, work, clusters] = all.map((r) => r.data);
  const labels = [tr("Sessions", "세션"), tr("Remote jobs", "원격 작업"), tr("Machine status", "머신 상태")];
  const stale = Boolean(all[1].error || all[2].error);
  // A lost connection is told above, once for all of them.
  return [all.map((r, i) => r.error && !(net.lost && r.data) && h("div.failed", { "data-key": r.path },
    note(r.data ? "warn" : "bad", labels[i], r.data ? tr(": older reading · ", ": 이전 기록 · ") : tr(": unavailable · ", ": 불러오지 못함 · "), r.error.message),
    h("button", { type: "button", onclick: () => refresh(r.path) }, tr("Try again", "다시 시도")))),
    work && work.jobs_live > work.jobs.length && jobLimit(work),
    flow.render({ ...d, apps: d.terminal ? apps() : [], stale, sessions: talks?.sessions, jobs: work?.jobs, machines: clusters?.machines, at: now(), seen: new Set([...seen()].map((k) => k.split(" ")[1])) }, all.every((r) => !r.error))];
}

export function overview(draw, saved, remember, visitSession) {
  const flow = new Flow(draw, saved, remember, visitSession);
  const today = new Today(draw);
  return {
    title: () => tr("Overview"),
    render() {
      const r = use("/overview");
      return part(r, (d) => {
        const c = d.counts;
        const failed = (c.failed || 0) + (c.commands_failed || 0);
        const waits = use("/inbox");
        const clusters = use("/machines");
        const failures = tr(`${count(failed)} failed`, `실패 ${count(failed)}건`);
        const hasWork = d.projects.length > 0 || d.live?.length > 0 || d.programs?.some(a => cliNames.has(a.program)) || use('/sessions').data?.sessions.some(s => sessionState(s) !== 'idle');
        const map = hasWork && picture(flow, d);
        return h("div.home", null,
          h("header", null, h("h1", { tabindex: "-1" }, standing(d)),
            h("p.quiet", null, (c.done > 0 || failed > 0) && h("span", null, c.done > 0 && tr(`${count(c.done)} done`, `완료 ${count(c.done)}건`),
              c.done && failed ? tr(" and ", " · ") : "", failed > 0 && h("a", { href: "#/inbox", onclick: openNews }, failures), tr(" in 24 hours", " · 최근 24시간")),
              waits.data && odd(waits.data), taken(d)),
            clusters.data && h("div.outages", null, outages(clusters.data))),
          remaining(true, d.read_only === false && button(tr('Accounts', '계정'), signIns)),
          d.inbox_total > 0 && h("section.first", { "data-key": "first" }, h("div.title", null, h("h2", null, tr("Needs you")), h("a", { href: "#/inbox" }, tr(`All ${count(d.inbox_total)}`, `전체 ${count(d.inbox_total)}건`))),
            part(waits, i => {
              const pending = i.items.filter(decides).slice(0, TOP);
              return pending.length ? waitingList(pending) : empty(tr('No decisions in the loaded list. Check the inbox.', '현재 목록에 결정할 항목이 없습니다. 받은 편지함을 확인하세요.'));
            })),
          map && h("section.where", { "data-key": "where" }, h("div.title", null, h("h2", { tabindex: '-1' }, tr("What runs where", "실행 현황")), flow.picker()), map),
          h("div.home-rail", { "data-key": "home-rail" },
            d.projects.length > 0 && today.render(),
            h("div.beside", { "data-key": "beside" }, computers(clusters, draw))),
          h("section.board", { "data-key": "board" }, h("div.title", null, h("h2", null, tr("Projects")), h("a", { href: "#/projects" }, tr(`All ${count(d.projects.length)}`, `전체 ${count(d.projects.length)}개`))), board(d.projects)));
      });
    },
    drawn(main) {
      flow.drawn(main);
      // The sheet sits outside main. Reuse the overview's clock and allowance request.
      const panel = main.ownerDocument?.querySelector("#desk[open] [data-plan]");
      if (panel) {
        const { data, error } = use(PLANS);
        morph(panel, planDetail(panel.dataset.plan, data, error));
      }
    },
    returnRow: from => flow.returnRow(from),
    close: () => today.close(),
  };
}

export function inbox(draw, only = "", remember) {
  let focus, failed = false;
  return {
    title: () => tr("Inbox"),
    drawn(main) {
      if (!focus) return;
      if (document.activeElement === document.body) main.querySelector(`[data-key="inbox ${focus}"] > summary`)?.focus();
      focus = null;
    },
    render() {
      const r = use("/inbox");
      const tools = (...more) => h("div.tools", { "data-key": "tools" }, more,
        reads() && h("span.quiet", null, tr("This page only reads. To decide, open /oms in Pi.", "읽기 전용 페이지입니다. 결정은 Pi에서 /oms로 하세요.")));
      return [title("Inbox", taken(r.data), h("button.bell", { type: "button", "aria-haspopup": "dialog", title: tr("Notices", "알림"), "aria-label": tr("Notices", "알림"), onclick: () => preferences(draw, ".notice-level, .no-notices") }, icon("bell"))), part(r, (d) => {
        const [asks, [text, href]] = asked(only), question = asks > 0 && h("div.tools", { "data-key": "asks" }, href ? h("a", { href }, text) : text);
        if (!d.total && !only && !d.items.length) return [tools(), question || empty(tr("Nothing needs you.", "확인할 항목이 없습니다."))];
        const all = owners(d.items, only);
        const here = only ? d.items.filter((i) => whose(i) === only) : d.items;
        const cut = d.total > d.items.length;
        const choose = value => { only = value; remember?.(only); draw(); };
        const noneHere = cut ? tr("No matching decisions in the part shown.", "표시된 목록에 결정할 항목이 없습니다.")
          : only && !here.length ? tr("No items for this project.", "이 프로젝트의 항목이 없습니다.") : tr("Nothing to decide.", "결정할 항목이 없습니다.");
        const wanted = here.filter(decides);
        const before = seen();
        const [old, news] = [true, false].map((was) => here.filter((i) => !decides(i) && before.has(aside(i)) === was));
        const put = (keys, target) => {
          failed = !putAside(keys, d.items, cut);
          if (!failed) focus = target;
          draw(true);
        };
        return [
          tools((all.length > 1 || !!only) && h("label", null, tr("Project ", "프로젝트 "), h("select", { onchange: (e) => choose(e.target.value) },
              h("option", { value: "", selected: !only }, tr("all", "전체")), all.map(([id, name]) => h("option", { "data-key": id, value: id, selected: id === only }, name))))),
          question,
          section("Needs you", null, wanted.length ? waitingList(wanted) : empty(noneHere),
            only && !here.length && d.items.length > 0 && h("button.inbox-all", { type: "button", onclick: () => choose("") }, tr("Show all projects", "전체 프로젝트 보기"))),
          failed && note('warn', tr('Could not save the read status in this browser.', '이 브라우저에 읽음 상태를 저장할 수 없습니다.')),
          news.length > 0 && fold("inbox news", !wanted.length, troubles(news),
            h("div.tools", null, h("button", { type: "button", onclick: () => put(new Set([...seen(), ...news.map(aside)]), 'seen') }, tr(`Mark ${count(news.length)} as seen`, `${count(news.length)}건 읽음으로 표시`))), waitingList(news)),
          old.length > 0 && fold("inbox seen", false, tr(`${count(old.length)} seen in this browser`, `이 브라우저에서 읽은 항목 ${count(old.length)}건`),
            h("div.tools", null, h("button", { type: "button", onclick: () => put(new Set([...seen()].filter((k) => !old.some((i) => aside(i) === k))), 'news') }, tr('Show as new', '읽지 않음으로 표시'))), waitingList(old)),
          cut && empty(tr(`The first ${count(d.items.length)} of ${count(d.total)}.`, `전체 ${count(d.total)}건 중 처음 ${count(d.items.length)}건`)),
        ];
      })];
    },
  };
}

export function projects(draw, filters = {}, remember) {
  let all = filters.all ?? false, draft = "";
  const change = () => {
    filters.all = all;
    remember?.(filters);
    draw();
  };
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
  const list = projectList(change, () => h("label.check", null, h("input", { type: "checkbox", checked: all, onchange: (e) => { all = e.target.checked; change(); } }), tr(" Archived too", " 보관됨 포함")), filters);
  return {
    title: () => tr("Projects"),
    close: () => { opening.closed = true; },
    render() {
      const r = use(all ? "/projects?all=1" : "/projects");
      return [title("Projects", taken(r.data), allowed() && button(`＋ ${label()}`, add, opening.busy)), opening.told({}, "open"), list(r, NONE(true))];
    },
  };
}

const PAGE = 50;
const MOST = 200;

/// The runs of one project: the first page is refreshed, and of the older ones those that
/// events name.
function runList(id, draw, saved, remember) {
  const path = `/projects/${encodeURIComponent(id)}/runs`;
  const limit = saved?.limit ?? PAGE;
  let failuresOnly = saved?.failuresOnly ?? false;
  let runQuery = saved?.runQuery ?? '';
  let origin = saved?.journal === `runs ${id}` ? saved.row : null;
  const snapshot = () => ({ failuresOnly, runQuery, limit: Math.min(MOST, Math.max(PAGE, runs.size)) });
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
      const r = use(`${path}?limit=${limit}`);
      if (r.data && read !== r.data) {
        read = r.data;
        top(read);
      }
      return part(r, () => {
        const rows = [...runs.values()].sort((a, b) => b.created_at - a.created_at || (a.id < b.id ? 1 : -1));
        if (!rows.length) return null;
        const failed = rows.filter((run) => ["failed", "timed_out", "interrupted", "verification_failed"].includes(runStatus(run)));
        const search = journalSearch(tr('Find loaded runs', '불러온 실행 검색'), runQuery, value => { origin = null; runQuery = value; remember(snapshot()); draw(); });
        const visible = search.filter(failuresOnly ? failed : rows, r => [r.name, r.task, r.action, r.remote?.machine, runStatus(r), stateLabel(runStatus(r))]);
        const n = count(failed.length);
        if (origin && visible.some(row => row.id === origin)) origin = null;
        const olderButton = next && h('button', { type: 'button', 'aria-disabled': String(busy), onclick: () => older(PAGE, next) }, busy ? tr('Loading…', '불러오는 중…') : tr('Show older runs', '이전 실행 더 보기'));
        return journal(`runs ${id}`, "jobs", tr("Run history", "실행 기록"), `${count(rows.length)}${next ? "+" : ""}`,
          rows[0].name || rows[0].task || rows[0].id,
          failed.length ? h("span.journal-alert", null, tr(`${n} failed`, `실패 ${n}건`)) : h("span.age", null, when(rows[0].created_at)),
          h("div.tools", null, search.field, h("small.quiet", { role: 'status' }, tr(`${count(visible.length)} of ${count(rows.length)} loaded`, `불러온 ${count(rows.length)}건 중 ${count(visible.length)}건`)),
            (failed.length > 0 || failuresOnly) && h("button", { type: "button", "aria-pressed": String(failuresOnly), onclick: e => { e.currentTarget.closest('.journal').querySelector('.journal-body').scrollTop = 0; origin = null; failuresOnly = !failuresOnly; remember(snapshot()); draw(); } }, tr("Failures only", "실패만 보기"))),
          origin && h('div.journal-return', { tabindex: -1, 'data-key': 'return' },
            h('p.quiet', null, runs.has(origin) ? tr('The previous run no longer matches these filters.', '이전 실행이 현재 필터와 일치하지 않습니다.')
              : tr(`Previous run not found in ${count(rows.length)} loaded.`, `불러온 ${count(rows.length)}건에서 이전 실행을 찾지 못했습니다.`)), olderButton),
          visible.length ? h("div.rows", null, visible.map(runRow)) : !origin && empty(runQuery.trim() ? tr('No matching runs loaded.', '불러온 실행 중 일치하는 항목이 없습니다.') : tr("No failures in the loaded runs.", "불러온 기록에 실패한 실행이 없습니다.")),
          error && note("bad", tr("Could not load older runs: ", "이전 실행을 불러오지 못했습니다: "), error.message, "."),
          !origin && olderButton);
      });
    },
    event(name, e) {
      if (name === "gone") runs.delete(e.id);
      else if (name === "run" && runs.has(e.id) && !read.runs.some((r) => r.id === e.id)) reread(e.id);
    },
    snapshot,
    reset() { if (runs.size > limit) older(Math.min(MOST, runs.size)); },
  };
}

/// Why a project is not to be left out of the list now. The server looks again, and decides.
function inUse(p, talks) {
  const c = p.now?.counts;
  if (p.pinned) return ["it is pinned", "고정된 프로젝트는"];
  if (p.waiting > 0) return ["something in it waits for you", "결정 필요한 항목이 있으면"];
  if (p.now?.sessions?.length || [...(talks.sessions ?? []), ...(talks.others ?? [])].some((s) => s.project_id === p.id)) return ["a session is open in it", "세션이 열려 있으면"];
  if (c?.running > 0 || c?.waiting > 0) return ["work in it is running or queued", "실행 중이거나 대기 중인 작업이 있으면"];
  return p.now?.goals?.active > 0 ? ["a goal in it is active", "진행 중인 목표가 있으면"] : null;
}

/// Pinning a project, leaving it out of the list, and listing it again.
function listing(p, actions) {
  if (reads() !== false) return null;
  const [verb, word, yes, meanwhile] = p.archived ? ["unarchive", tr("Restore to the list\u2026", "목록으로 복원\u2026"), tr("Restore project", "프로젝트 복원"), tr("Restoring it\u2026", "복원 중\u2026")]
    : ["archive", tr("Archive\u2026", "보관\u2026"), tr("Archive project", "프로젝트 보관"), tr("Archiving it\u2026", "보관 중\u2026")];
  const talks = use("/sessions").data;
  const why = !p.archived && talks ? inUse(p, talks) : null;
  const change = async (op, action, progress) => {
    const done = { pinned: tr("Pinned to the top of the project list.", "프로젝트 목록 맨 위에 고정했습니다."), unpinned: tr("Unpinned.", "고정을 풀었습니다."), archived: tr("Archived. Nothing was deleted or stopped.", "보관했습니다. 삭제하거나 멈춘 것은 없습니다."),
      restored: tr("Restored to the list.", "목록으로 복원했습니다."), already: tr("It was so already; nothing was changed.", "이미 그 상태라 바뀐 것이 없습니다.") };
    await actions.send("list", action, progress, op, {}, ({ result }) => Object.hasOwn(done, result) ? ["good", done[result]] : ["warn", tr("Check the project list.", "프로젝트 목록을 확인하세요.")]);
    refresh("/projects");
    refresh("/projects?all=1");
  };
  const pin = () => p.pinned ? change("unpin", tr("Unpin", "고정 해제"), tr("Unpinning…", "고정 해제 중…")) : change("pin", tr("Pin", "고정"), tr("Pinning…", "고정 중…"));
  const go = () => change(verb, yes, meanwhile);
  const question = () => ask(tr(p.archived ? `Restore ${known(p.name)} to the list?` : `Archive ${known(p.name)}?`, p.archived ? `${known(p.name)}을(를) 목록으로 복원할까요?` : `${known(p.name)}을(를) 보관할까요?`), [
    h("p", null, p.archived ? tr("It is listed again.", "목록에 다시 나타납니다.") : tr("It is left out of the project list and the overview. No file or run is deleted and nothing is stopped. You can restore it from this page.", "프로젝트 목록과 개요에서 빠집니다. 파일이나 실행을 지우거나 멈추지 않으며, 이 페이지에서 복원할 수 있습니다.")),
  ], yes, go);
  const row = (glyph, ...rest) => { const b = button(...rest); b.prepend(icon(glyph)); return b; };
  return section(tr("In the project list", "프로젝트 목록에서"), null,
    h("div.settings-list", null,
      !p.archived && row("pin", p.pinned ? tr("Unpin project", "프로젝트 고정 해제") : tr("Pin project", "프로젝트 고정"), pin, actions.busy),
      row(p.archived ? "restore" : "file", tr(word, p.archived ? "목록에 복원…" : "보관…"), question, actions.busy || why || (!p.archived && !talks))),
    why && h("p.note.quiet", null, tr(`It cannot be archived while ${why[0]}.`, `${why[1]} 보관할 수 없습니다.`)),
    actions.told({}, "list"));
}

const WHERE = { here: ["on this computer", "이 컴퓨터"], gone: ["its directory is gone", "폴더 없음"], unreachable: ["its disk is unreachable now", "디스크에 연결할 수 없음"], unknown: ["unknown", "미확인"] };

export function project(id, draw, saved, remember = () => {}, visitSession) {
  let changeQuery = saved?.changeQuery ?? '';
  const save = state => remember({ ...state, changeQuery });
  const list = runList(id, draw, saved, save);
  let pending = null;
  function restore(main) {
    const row = [...main.querySelectorAll(pending.member ? 'a.session' : '.journal a[href]')].find(a =>
      pending.member ? a.dataset.key === pending.member : a.hash === pending.href && a.closest('[data-key]')?.dataset.key === pending.row
        && a.closest('.journal').dataset.key === pending.journal);
    if (!row) {
      const notice = pending.journal === `runs ${id}` && main.querySelector('.journal-return');
      if (notice) pending = null;
      return notice || undefined;
    }
    const older = row.closest('.journal-body details');
    if (older) older.open = true;
    const body = row.closest('.journal-body');
    if (body) body.scrollTop = pending.y;
    pending = null;
    return row;
  }
  const opening = new Opening(id, draw);
  const listed = new Actions(id, draw, `/projects/${encodeURIComponent(id)}`);
  let name = id;
  /// The conversations that are open in it, and ways to open one or start a new one.
  const talks = (p) => {
    const words = offer(p, opening, draw, visitSession);
    const actions = h('div.session-actions');
    const rows = part(use('/sessions'), d => sessions(p, d, words, actions));
    return section(tr('Pi sessions', 'Pi 세션'), actions, words, rows);
  };
  const sessions = (p, d, words, actions) => {
    const mine = d.sessions.filter((s) => s.project_id === id);
    const old = d.others.filter((o) => o.project_id === id);
    const known = new Set([...mine, ...old].map((s) => s.terminal));
    const rest = (p.now?.sessions ?? []).filter((s) => !known.has(s.name));
    const none = !mine.length && !old.length && !rest.length;
    const canOpen = canOpenPi(p);
    const fresh = !none || Boolean(words);
    const go = (s) => { location.hash = to.session(s.id); };
    if (canOpen) {
      const add = (glyph, label, click, off) => {
        const control = button(label, click, off);
        control.title = label;
        control.setAttribute('aria-label', label);
        control.prepend(icon(glyph));
        actions.append(control);
      };
      if (use('/overview').data?.terminal) {
        add('terminal', tr('CLI chat', 'CLI 대화'), () => nativeMenu(id));
        add('agents', tr('Project board', '프로젝트 게시판'), () => projectBoard(id, () => !opening.closed));
        add('send', tr('Direct task…', '직접 실행…'), () => direct(id, null, p.name));
      }
      add('plus', fresh ? tr('New session…', '새 세션…') : tr('Open Pi here…', '여기서 Pi 열기…'),
        () => fresh ? opening.fresh(p, go) : opening.ask(p, go), opening.busy);
    }
    return [
      mine.length > 0 && projectChats(id, d.sessions, mine),
      old.map(unreached),
      rest.length > 0 && h("ul.plain", null, rest.map((s) => h("li", null, h("b", null, s.name), tr(` ${some(s.terminals, "terminal")}, used `, ` 터미널 ${count(s.terminals)}개, 마지막 사용 `), when(s.used_at), tr(". No Pi answers there.", ". 응답하는 Pi가 없습니다.")))),
      none && empty(tr('None open.', '열린 세션이 없습니다.')),
      opening.told({}, "open"),
      mobile(p),
    ];
  };
  return {
    title: () => name,
    up: () => "#/projects",
    render() {
      const r = use(`/projects/${encodeURIComponent(id)}`);
      if (unheard(r)) return [title(tr("Project ", "프로젝트 "), h("code", null, id)), note("warn", tr("OMS knows no project with this id.", "이 ID의 프로젝트가 없습니다.")),
        h("a", { href: "#/projects" }, tr("Go to the projects", "프로젝트 목록으로"))];
      if (r.data) name = String(known(r.data.project.name));
      return [title(name, r.data && flags(r.data.project), taken(r.data), tile(id, name)), part(r, ({ project: p }) => {
        const waits = use("/inbox");
        const cut = waits.data?.total > waits.data?.items.length;
        const all = waits.data?.items.filter((i) => i.project_id === id) || [];
        const mine = all.filter(decides);
        // Many of them leave the sessions in sight.
        const first = mine.length > 7 ? 5 : mine.length;
        const waitingRows = (items) => h("div.rows", null, items.map((i) => waitingRow({ ...i, task: i.task ?? aim(i) }, false)));
        // The inbox says of a goal only since when it waits.
        const aim = (i) => {
          if (i.kind !== "goal_paused" || mine.some(j => j !== i && j.kind === i.kind && j.at === i.at)) return;
          const data = use(`/projects/${encodeURIComponent(id)}/goals`).data;
          if (!data || data.total > data.goals.length) return;
          const matches = data.goals.filter(g => g.state === "paused" && g.touched_at === i.at);
          if (matches.length === 1) return matches[0].objective;
        };
        const runs = use("/overview").data?.live?.filter((w) => w.project_id === id && w.action !== "remote") ?? [];
        const work = use("/jobs");
        const jobs = work.data?.jobs.filter((j) => j.project_id === id) || [];
        return [
          fold(`about ${id}`, false, [tr("Details ", "상세 정보 "), h("span.quiet.place-path", null, h("bdi", null, p.root))], facts([
            ...(!p.root ? [['Directory', tr('unknown: known only from remote work', '미확인 · 원격 작업으로만 확인됨'), '작업 폴더']] : []),
            ["Place", [WHERE[p.presence] ? tr(...WHERE[p.presence]) : known(p.presence), p.replaced && tr(". Another repository is there now", " · 지금은 다른 저장소가 있음")], "위치"],
            ["Checkout", checkout(p), "체크아웃"],
            ["Linked worktrees", count(p.linked), "연결된 worktree"],
            ["Last used", [p.used_at ? when(p.used_at) : tr("unknown", "미확인"),
              p.last_possible_use > (p.used_at ?? 0) && h("div.quiet", null, tr(`maybe as late as ${age(p.last_possible_use)}`, `늦으면 ${age(p.last_possible_use)}에 사용했을 수 있음`))], "마지막 사용"],
            ["First seen", typeof p.first_at === "number" ? stamp(p.first_at) : tr("unknown", "미확인"), "처음 확인"],
            ["Summary", h("div.meta", null, summary(p).map((part) => h("span", null, part))), "요약"],
          ], "wide")),
          p.waiting || mine.length ? section("Needs you", null, part(waits, () => (mine.length ? [
            waitingRows(mine.slice(0, first)),
            mine.length > first && fold(`waits ${id}`, false, tr(`${count(mine.length - first)} more that need you`, `결정 필요 ${count(mine.length - first)}개 더`), waitingRows(mine.slice(first))),
            reads() && h("p.note.quiet", null, tr("To decide, open the Agent Hub with /oms in Pi, in this project.", "결정하려면 이 프로젝트의 Pi에서 /oms로 Agent Hub를 여세요.")),
            cut && mine.length < p.waiting && note("warn", tr(`This is what the inbox lists of it, and that is cut: it holds ${count(waits.data.items.length)} of ${count(waits.data.total)}. ${some(p.waiting, "decision")} in all here.`, `받은 편지함에는 전체 ${count(waits.data.total)}건 중 ${count(waits.data.items.length)}건만 표시됩니다. 이 프로젝트에서 결정이 필요한 항목은 모두 ${count(p.waiting)}건입니다.`)),
          ] : empty(tr(`${some(p.waiting, "decision")} here, older than what the inbox lists. See them in Pi with /oms.`, `결정이 필요한 항목이 ${count(p.waiting)}건 있지만 오래되어 받은 편지함에는 표시되지 않습니다. Pi에서 /oms로 확인하세요.`))))) : null,
          talks(p),
          runs.length > 0 && section("At work", null, h("div.rows", null, runs.map((w) => liveRow(w)))),
          goals(id, p.root),
          jobs.length || work.error ? journal(`remote ${id}`, 'machines', tr('Started on other machines'), count(jobs.length),
            jobs[0]?.machine, work.error && h('span.journal-alert', null, tr('Unavailable','확인 불가')), null, part(work, data => [
            data.jobs_total > data.jobs.length && empty(tr("Only jobs in the global list are shown.", "전체 작업 목록에 포함된 기록만 표시합니다."), " ", h("a", { href: "#/jobs" }, tr("Jobs"))),
            jobTable(jobs),
          ])) : null,
          changes(id, p.root, false, journalSearch(tr('Find loaded changes', '불러온 변경 검색'), changeQuery, value => { changeQuery = value; save(list.snapshot()); draw(); })),
          list.render(),
          listing(p, listed),
        ];
      })];
    },
    depart(link) {
      const body = link.closest('.journal-body');
      if (body) save({ ...list.snapshot(), href: link.hash, y: body.scrollTop,
        journal: body.closest('.journal').dataset.key, row: link.closest('[data-key]')?.dataset.key });
      else if (link.matches('a.session')) save({ ...list.snapshot(), member: link.dataset.key });
      else save(list.snapshot());
    },
    returnRow(from) {
      const origin = saved?.href?.replace(/^(#\/run\/[^/]+)\/.*$/, '$1');
      if (!(saved?.member && from.startsWith('#/session/')) && !(origin && (from === origin || from.startsWith(`${origin}/`)))) return;
      pending = saved;
      return restore(document.getElementById('main')) ?? document.querySelector('#main h1');
    },
    drawn(main, previous) {
      // Loading another page can replace the focused recovery button with its original row.
      if (previous?.closest?.('.journal-return') && !previous.isConnected && document.activeElement === document.body) {
        const row = [...main.querySelectorAll('.journal a.run')].find(a => a.dataset.key === saved?.row);
        const next = row ?? main.querySelector('.journal-return');
        next?.focus({ preventScroll: true });
        next?.scrollIntoView({ block: 'nearest' });
      }
      if (!pending) return;
      // A second page may still be loading. Never reclaim focus after the user moves on.
      if (document.activeElement !== main.querySelector('h1')) { pending = null; return; }
      const row = restore(main);
      if (row) {
        row.focus({ preventScroll: true });
        row.scrollIntoView({ block: 'nearest' });
      } else if (!main.querySelector('.note[role=status]')) pending = null;
    },
    event: list.event,
    reset: list.reset,
    close() { listed.close(); opening.close(); },
  };
}

/// Slurm has names like nvidia_geforce_rtx_4070.
const free = (gpus) => {
  const some = gpus.filter((g) => g.free).map((g) => `${g.free}\u00a0\u00d7\u00a0${g.kind.replace(/^nvidia_|geforce_/g, "").replaceAll("_", "\u00a0")}`);
  return some.length ? tr(`Free GPUs (max per kind across partitions): ${some.join(", ")}`, `여유 GPU(종류별 파티션 최댓값): ${some.join(", ")}`)
    : tr("No free GPU reported", "여유 GPU 보고 없음");
};
/// How it last stood, what it is good for and what is wrong with it. Its own page has the rest.
const machineRow = (m) => line("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, {
  lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")), text: h("b", null, m.name),
  meta: CLOSED.includes(m.state) ? [m.tailscale?.os, m.role] : [stands(m),
    m.gpus?.length > 0 && h("span.free.stands", null, measured(m), " · ", free(m.gpus)), ill(m, !m.gpus?.length),
    h("span.what", null, m.note || m.hardware || tr("No hardware details yet.", "하드웨어 정보가 아직 없습니다."))],
  side: m.state === "expired" && omsState(m.state),
});

export function machines() {
  return {
    title: () => tr("Machines"),
    render() {
      const r = use("/machines");
      return [title("Machines", button("Reload list", () => refresh(r.path))), part(r, (d) => {
        const on = usable(d);
        const closed = d.machines.filter((m) => !on.includes(m));
        return [
          (d.local || on.length > 0) && h("div.rows", null, d.local && here(), on.map((m) => machine(m, [m.room && m.hardware && h("span.what", null, m.hardware), m.gpus?.length > 0 && h("span.free.stands", null, free(m.gpus)),
            m.note && h("span.what", null, m.note)]))),
          !d.machines.length && empty(tr("No machine is configured. Add ", "등록된 머신이 없습니다. OMS를 실행하는 컴퓨터의 "), h("code", null, tr("[machines.NAME]", "~/.config/oms/config.toml")), tr(" to ", "에 "),
            h("code", null, tr("~/.config/oms/config.toml", "[machines.이름]")), tr(" on the computer that runs OMS.", "을 추가하세요.")),
          closed.length > 0 && fold("machines closed", !on.length, tr(`${some(closed.length, "machine")} that OMS does not connect to`, `OMS가 접속하지 않는 머신 ${count(closed.length)}대`), h("div.rows", null, closed.map(machineRow))),
          h("p.note.quiet.under", null, reads() === false ? tr("Visible control pages check enabled machines via SSH every five minutes.", "이 페이지가 보이는 동안 5분마다 사용 중인 머신을 SSH로 점검합니다.") : tr("As OMS last heard of them. This page connects to no machine.", "OMS의 마지막 기록입니다. 이 페이지는 머신에 접속하지 않습니다.")),
        ];
      })];
    },
  };
}

export function jobs(draw, filters = {}, remember) {
  let { monitor = false, machine = "", text = "", only = "all" } = filters;
  const change = () => { remember?.({ monitor, machine, text, only }); draw(); };
  let focused, pending, loading;
  const returning = main => [...main.querySelectorAll(pending.details ? '.job-filters a' : 'a.row')].find(a => a.hash === pending.href);
  return {
    title: () => tr("Jobs"),
    depart(link) {
      remember?.({ monitor, machine, text, only, href: link.hash, details: !!link.closest('.job-filters') });
    },
    returnRow(from) {
      if (!filters.href || !(from === filters.href || from.startsWith(filters.href + '/'))) return;
      pending = filters;
      const row = returning(document.getElementById('main'));
      if (row || !loading) pending = null;
      return row ?? document.querySelector('#main h1');
    },
    drawn(main) {
      // Routes can share the same form DOM even when their machines differ.
      const select = main.querySelector('.job-filters select');
      if (select && select.value !== machine) select.value = machine;
      if (pending) {
        const row = returning(main);
        if (document.activeElement !== main.querySelector('h1')) pending = null;
        else if (row) { pending = null; row.focus(); }
        else if (!loading) pending = null;
      }
      const old = focused;
      focused = null;
      if (!old || old.isConnected || document.activeElement !== document.body) return;
      const row = [...main.querySelectorAll('a.job')].find(a => a.dataset.key === old.dataset.key);
      (row ?? main.querySelector('.job-filters .choice [aria-pressed=true]'))?.focus();
    },
    render() {
      // A finishing job can move between sections or leave the filtered list.
      focused = document.activeElement?.matches?.('main a.job') && document.activeElement;
      const hosts = use("/machines"), all = use('/jobs');
      loading = !all.data && !all.error;
      return [title("Jobs", button(monitor ? "Hide compute" : "Compute & GPUs", () => { monitor = !monitor; change(); })),
        monitor && computers(hosts, draw), part(all, global => {
          if (!global.jobs.length && !machine && !text && only === "all") return empty(tr("No saved remote jobs.", "저장된 원격 작업이 없습니다."));
          // A busy cluster can fill the entire global page. The machine detail has its own saved page, without SSH.
          const limited = global.jobs_total > global.jobs.length;
          const configured = hosts.data?.machines?.map(m => m.name) ?? [];
          const names = [...new Set(global.jobs.map(j => j.machine).concat(machine, limited ? configured : []).filter(Boolean))].sort();
          const scope = limited && machine && configured.includes(machine) ? use(`/machines/${encodeURIComponent(machine)}`) : null;
          const d = scope?.data ?? global;
          const projectsPage = use('/overview');
          const pendingPage = page => page && (page.busy || !!page.timer);
          loading = pendingPage(all) || pendingPage(hosts) || pendingPage(scope) || (text && pendingPage(projectsPage));
          const projects = new Map((projectsPage.data?.projects ?? []).map(p => [p.id, p.name]));
          const words = searchText(text.trim()).split(/\s+/).filter(Boolean);
          const found = d.jobs.filter(j => {
            if (machine && j.machine !== machine) return false;
            if (!words.length) return true;
            const fields = searchText([projects.get(j.project_id), jobName(j), j.task, j.machine, `OMS ${j.id}`,
              j.job ? `Slurm job 작업 ${j.job}` : '', j.phase, stateLabel(j.phase), j.why, j.why && jobWhy(j.why)].join(' '));
            return words.every(word => fields.includes(word));
          });
          const live = found.filter(j => j.live), over = found.filter(j => !j.live);
          const groups = [["all", tr("All", "전체"), found], ["live", tr("Not ended"), live], ["over", tr("Ended"), over]];
          const search = tr("Search jobs", "작업 검색");
          return [
            h("div.tools.job-filters", { "data-key": "job-filters" },
              h("input", { type: "search", "aria-label": search, placeholder: tr('Job, project, command or reason…', '작업 번호, 프로젝트, 명령, 사유…'), value: text, maxlength: 256, oninput: e => { text = e.target.value; change(); } }),
              h("select", { "aria-label": tr("Machine", "머신"), onchange: e => { machine = e.target.value; change(); } },
                h("option", { value: "", selected: !machine }, tr("All machines", "전체 머신")),
                names.map(name => h("option", { value: name, selected: name === machine, "data-key": name }, name))),
              choice(tr("Show", "표시"), groups.map(([key, label, rows]) => [key, `${label} ${rows.length}`]), only, v => { only = v; change(); }),
              machine && configured.includes(machine) && h("a", { href: to.machine(machine) }, tr("Machine details", "머신 상세"))),
            scope && part(scope, () => scope.error?.kind === 'network'
              ? note('warn', tr('Showing older jobs for this machine.', '이 머신의 이전 작업 기록을 표시합니다.'))
              : pendingPage(scope) && h('p.note.quiet', { role: 'status' }, tr('Refreshing machine history…', '머신 기록 갱신 중…'))),
            jobLimit(d),
            only !== "over" && live.length > 0 && section("Not ended", null, jobTable(live, projects)),
            only !== "live" && over.length > 0 && section("Ended", null, jobTable(over, projects)),
            !loading && !groups.some(([key, , rows]) => key === only && rows.length) && empty(tr("No matches in the loaded jobs.", "불러온 작업 중 일치하는 항목이 없습니다."), " ", button(tr("Clear filters", "필터 초기화"), e => {
              const input = e.currentTarget.closest("main").querySelector('.job-filters input');
              input.value = text = machine = "";
              only = "all";
              input.focus(); change();
            })),
            h("p.note.quiet.under", null, tr("Last reported by OMS. Filtering does not contact machines.", "OMS의 마지막 기록입니다. 필터링할 때 머신에 접속하지 않습니다.")),
          ];
        })];
    },
  };
}

const BY = [["provider", "Provider", "제공자"], ["login", "Login", "계정"], ["model", "Model", "모델"], ["route", "Login and model", "계정과 모델"], ["action", "Action", "작업 종류"]];
const DAYS = [[1, "1 day"], [7, "7 days"], [30, "30 days"], [90, "90 days"]];
const share = (s) => (s.of ? tr(`${count(s.yes)} of ${count(s.of)}`, `${count(s.yes)} / ${count(s.of)}`) : tr("none", "없음"));

export function usage(draw) {
  let days = 7;
  let by = "provider";
  let page, tall = 0, waits = false; // how high they stood before others were asked for
  const runs = () => page?.querySelector(".usage-filters")?.closest("section");
  const choose = (change) => { tall = runs()?.offsetHeight ?? 0; change(); draw(); };
  let all = false; // or the first few numbers of each
  /// What a run did not report is in no sum.
  const amount = (g, n, open) => tokenAmount(g.unmeasured === g.runs ? null : n, open || g.unmeasured > 0);
  const group = (g) => ({
    key: g.key,
    cells: [known(g.key), count(g.runs), count(g.succeeded),
      [count(g.failed), Object.keys(g.failures).length ? h("div.quiet", null, Object.entries(g.failures).map(([k, n]) => `${tr(k.replaceAll("_", " "))} ${n}`).join(", ")) : null],
      count(g.cancelled), g.median_secs === null ? tr("unknown", "미확인") : span(g.median_secs),
      amount(g, g.input_tokens, g.input_incomplete), amount(g, g.output_tokens, g.output_incomplete),
      amount(g, g.cached_tokens, g.input_incomplete || !(g.cache_read_input >= g.input_tokens)),
      count(g.unmeasured), share(g.verified), share(g.adopted)],
  });
  const n = "num";
  const more = "num more";
  return {
    title: () => tr("Usage"),
    /// What was pressed stays under the finger until the other numbers are here.
    drawn(main) {
      page = main;
      if (!waits) tall = 0;
      if (tall) runs().style.minHeight = `${tall}px`;
    },
    render() {
      const plans = use(PLANS);
      const period = days === 7 && by === "provider" ? plans : use(`/usage?days=${days}&by=${by}`);
      const s = period.data?.summary;
      waits = !period.data && !period.error;
      return [title("Usage"),
        h("section", { "data-key": "quota" }, h("div.title", null, h("h2", null, tr("Left in your plans", "남은 구독 한도"))), part(plans, data => balances(data))),
        section("Runs that ended", [s && h("span.quiet", null, tr("since ", ""), stamp(s.since).slice(0, 10), tr("", "부터")), (s ? s.groups.length > 0 : waits && tall > 0) && h("button.numbers", { type: "button", onclick: () => { all = !all; draw(); } }, all ? tr("Fewer numbers", "요약 보기") : tr("All numbers", "전체 수치"))],
          h("div.tools.usage-filters", null,
            choice(tr("Period", "기간"), DAYS.map(([n, label]) => [n, tr(label, `${n}일`)]), days, v => choose(() => { days = v; })),
            h("label", null, tr("Grouped by ", "그룹 기준 "), h("select", { onchange: e => choose(() => { by = e.target.value; }) },
              BY.map(([key, label, ko]) => h("option", { value: key, selected: key === by }, tr(label, ko)))))),
          !(plans === period && !plans.data) && part(period, () => s.groups.length ? table(tr("Runs that ended"), [[tr(...BY.find(([k]) => k === by).slice(1))], [tr("Runs", "실행"), n], [tr("Succeeded"), n], [tr("Failed"), n], [tr("Cancelled", "취소"), n], [tr("Median time", "소요 시간 중앙값"), more],
            [tr("Input tokens", "입력 토큰"), n], [tr("Output tokens", "출력 토큰"), n], [tr("Cached input", "캐시된 입력"), more], [tr("Runs without a token count", "토큰 수 미보고 실행"), more], [tr("Checks passed", "통과한 검사"), more], [tr("Patches taken", "반영한 패치"), more]], s.groups.map(group), all)
            : empty(tr("No run ended in this period.", "이 기간에 종료된 실행이 없습니다.")))),
        s?.quota?.length > 0 && fold("plan readings", false, tr("Recorded plan readings", "기간별 한도 기록"),
          empty(tr("Last recorded usage per window, not current balances. Unchanged readings may be omitted.", "각 한도의 마지막 사용률 기록입니다. 현재 잔여량이 아니며, 같은 값은 기록에서 생략될 수 있습니다.")),
          table(tr("Recorded plan readings", "기간별 한도 기록"), [[tr("Login", "계정")], [tr("Window", "한도 기간")], [tr("Last recorded", "마지막 기록")], [tr("Used", "사용률"), n]], s.quota.map(q => ({
            key: JSON.stringify([q.login, q.window]), cells: [q.login, limitName(q.window), stamp(q.last_at), [Number.isFinite(q.last_used) ? tr(`${count(q.last_used)}% used`, `${count(q.last_used)}% 사용`) : tr("unknown", "미확인"),
              q.pace && h('div.quiet', null, tr(`${q.pace.points_per_day.toFixed(1)} points/day across login`, `계정 전체 하루 ${q.pace.points_per_day.toFixed(1)}%p`)),
              q.pace?.runs_out_at_this_pace && h('strong.warn', null, tr('At this pace: limit before reset', '이 속도면 초기화 전에 한도 소진'))]],
          }))))];
    },
  };
}
