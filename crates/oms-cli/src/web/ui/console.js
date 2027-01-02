// The panel beside a conversation: its agents, its project, a terminal there and this computer.
// It asks only while it is open and seen, one request at a time, and sends nothing by itself.
import { Box, discardCliDraft, messageWords } from './box.js';
import { listenChat, stream } from './live.js';
import { count, h, icon, known, morph, some, stamp, tabKeys, textSize } from "./dom.js";
import { searchText, sheet, tool, tr } from "./desk.js";
import { act, MESSAGE, download, get, post, refresh, use } from "./api.js";
import { mediaURL, orWhy, pictureLink } from "./shown.js";
import { Actions, ask, button, cliModel, modelLabel, undecided } from "./act.js";
import { createBoardView, projectBoard } from './workspace.js';
import { here } from "./computers.js";
import { markdown } from './md.js';
import { cliNames, terminalLabel, changeLink, stepGroup, stepLabel, stepCode, stepLine, stepRow, deed, flat, PHASES, copyText, messageAction, speaker, receipt, agentModel, choice, command, doing, doingNow, facts, failWhy, flags, goalTime, live, mark, note, outcome, part, patchLabel, project as projectOf, reads, runRow, runStatus, section, state as stateMark, stateLabel, tell, to } from "./parts.js";
import { changes, checkout, goals } from "./project.js";
import { runView } from "./run.js";
import { inspection } from "./studio.js";

const EVERY = 5000;
const MAX_SHELLS = 48;
const GAP = 20; // At most 50 scheduled writes/s, under the server's 60.
const terminalNote = () => tr("Runs with your host shell authority. Do not enter passwords, keys, login codes or callback URLs; use the host or SSH terminal for /login.", "호스트 터미널 권한으로 실행됩니다. 비밀번호, 키, 로그인 코드, 콜백 URL을 입력하지 마세요. /login은 호스트나 SSH 터미널에서 하세요.");
const visible = () => document.visibilityState === "visible";
const bytes = new TextEncoder();
const validFrame = (r) => [r.x, r.y, r.cols, r.rows].every(Number.isSafeInteger) && r.x >= 0 && r.y >= 0 && r.x < r.cols && r.y < r.rows
  && r.cols <= 300 && r.rows <= 100 && !/[\x00-\x08\x0b-\x1a\x1c-\x1f\x7f-\x9f]|\x1b(?!\[[0-9;:]{0,64}m)/.test(r.screen);

// A terminal that is ready late must not take the keys of a field somebody chose meanwhile.
let elsewhere = false;
globalThis.document?.addEventListener?.("click", (e) => { elsewhere = Boolean(e.target.closest?.("textarea, input")); }, true);
const size = (mib) => (typeof mib !== "number" ? tr("unknown") : mib < 1024 ? `${mib} MiB` : `${(mib / 1024).toFixed(1)} GiB`);
const free = (left, all) => `${size(left)} of ${size(all)}`;
const percent = (n) => (typeof n === "number" ? `${n}%` : tr("unknown"));

const TABS = [["agents", "Agents"], ["board", "Board", "sessions"], ["project", "Project", "projects"], ["terminal", "Terminal"]];
// A tab-local hint, not a usable handle. Always resolve against this login's live list.
const returningShells = new Map();
const SHELLS = 'oms-shell-return';
const APP_RETURN = 'oms-app-return';
const lastApp = new Map();
function saveShells() {
  try {
    if (returningShells.size) sessionStorage.setItem(SHELLS, JSON.stringify([...returningShells]));
    else sessionStorage.removeItem(SHELLS);
  } catch { /* storage unavailable */ }
}
const reading = new Map(); // Markdown receipt IDs and offsets, never file names or bodies.
const BOOKMARKS = "oms-reading";
function saveReading() {
  try {
    if (reading.size) sessionStorage.setItem(BOOKMARKS, JSON.stringify([...reading]));
    else sessionStorage.removeItem(BOOKMARKS);
  } catch { /* memory only */ }
}
export function clearReading() {
  threads.clear(); saveThreads();
  lastApp.clear();
  try { sessionStorage.removeItem(APP_RETURN); } catch { /* memory only */ }
  returningShells.clear();
  saveShells();
  reading.clear();
  saveReading();
}
const KEY = "oms-panels";
const MOST = 100;
let kept = new Map();
let unsaved = false; // what could not be written is newer than what is stored
const validId = (id) => typeof id === "string" && id.length > 0 && id.length <= 300;
const reloaded = globalThis.performance?.getEntriesByType?.('navigation')[0]?.type === 'reload';
try {
  const raw = sessionStorage.getItem(SHELLS);
  if (!reloaded) sessionStorage.removeItem(SHELLS);
  const entries = reloaded && raw && raw.length <= 120000 && JSON.parse(raw);
  if (Array.isArray(entries)) for (const pair of entries.slice(-MOST)) {
    if (!Array.isArray(pair)) continue;
    const [id, saved] = pair;
    if (validId(id) && validId(saved?.project) && validId(saved.boot) && typeof saved.prefix === 'string'
      && /^[a-f0-9]{24}$/.test(saved.prefix)) returningShells.set(id, saved);
  }
} catch { /* no valid reload hints */ }
function takePanels() {
  if (unsaved) return;
  try {
    const raw = localStorage.getItem(KEY);
    const was = raw && raw.length <= 100000 ? JSON.parse(raw) : [];
    if (Array.isArray(was)) kept = new Map(was.slice(-MOST)
      .filter((e) => Array.isArray(e) && validId(e[0]) && (cliNames.has(e[2]) || TABS.some(([tab]) => tab === e[2])))
      .map(([id, open, tab, width, expanded, bottom, height, axis, first, ratio, workspace]) => [id, { open: open === true, tab, expanded: expanded === true,
        workspace: Array.isArray(workspace?.tools) && workspace.tools.length <= 17 + cliNames.size && JSON.stringify(workspace).length <= 4096 ? workspace : undefined,
        axis: ['x','y'].includes(axis) ? axis : undefined, first: first === true, ratio: Number.isFinite(ratio) ? ratio : undefined,
        bottom: bottom === true, height: Number.isSafeInteger(height) && height > 0 ? height : undefined,
        width: Number.isSafeInteger(width) && width > 0 ? width : undefined }]));
  } catch { /* not stored */ }
}
takePanels();
try {
  const raw = sessionStorage.getItem(BOOKMARKS);
  const entries = raw && raw.length <= 120000 ? JSON.parse(raw) : [];
  if (Array.isArray(entries)) for (const pair of entries.slice(-MOST)) {
    if (!Array.isArray(pair)) continue;
    const [key, saved] = pair;
    if (validId(key) && Array.isArray(saved?.docs) && saved.docs.length <= 6 && validId(saved.selected)
      && saved.docs.every((d) => validId(d?.id) && Number.isFinite(d.top))) reading.set(key, saved);
  }
} catch { /* not stored */ }
/// Without a project it only writes again what is held, as after a login.
export function keepPanel(project, panel) {
  if (!panel) clearReading();
  if (panel) {
    if (!validId(project)) return;
    takePanels(); // another page of this browser may have written
    const was = kept.get(project);
    kept.delete(project);
    kept.set(project, { ...was, ...panel });
    if (kept.size > MOST) kept.delete(kept.keys().next().value);
  }
  try {
    localStorage.setItem(KEY, JSON.stringify([...kept].map(([id, { open, tab, width, expanded, bottom, height, axis, first, ratio, workspace }]) => [id, open, tab, width, expanded, bottom, height, axis, first, ratio, workspace])));
    unsaved = false;
  } catch { unsaved = true; }
}
const wide = matchMedia("(min-width: 1001px)");

// What the split leaves to each side, where the workspace has room for both.
const LEAST_PANEL = 320;
const LEAST_CHAT = 360;

const groupKey = (run) => run.group || "";
const teamValue = (group) => (group ? `team:${group}` : "alone");
const teamLabel = (group) => (group ? tr(`Team ${group}`, `팀 ${group}`) : tr("Sent alone", "단독 작업"));
function groupsOf(runs) {
  const teams = Map.groupBy(runs, groupKey);
  const active = ([, team]) => team.some(live);
  return [...teams].sort((a, b) => Number(active(b)) - Number(active(a)));
}

function stageOf(run) {
  const status = runStatus(run);
  if (status === "succeeded" && run.undecided) return "attention";
  return STAGES.find(([, , , all]) => all.includes(status))?.[0] ?? "unknown";
}

const retryable = (run) => ["failed", "timed_out", "verification_failed"].includes(runStatus(run));
export function outcomes(runs) {
  const finished = runs.filter((r) => runStatus(r) === "succeeded" || retryable(r));
  const timed = finished.filter((r) => Number.isFinite(r.started_at) && Number.isFinite(r.finished_at) && r.finished_at >= r.started_at);
  return { completed: finished.length, passed: finished.filter((r) => !retryable(r)).length, measured: timed.length,
    mean: timed.length ? timed.reduce((n, r) => n + r.finished_at - r.started_at, 0) / timed.length : null };
}
function inspectTeam(runs, pane) {
  const rows = runs.slice(0, 500).map((r, i) => ({ r, check: h("input", { type: "checkbox", checked: i < 4 }) }));
  const results = h("div.team-reports"), status = h("p.quiet", { role: "status" });
  let busy = false;
  const inspect = tool(tr("Review selected", "선택한 결과 검토"), async () => {
    const selected = rows.filter(({ check }) => check.checked);
    if (!selected.length || selected.length > 8) { status.textContent = tr("Choose 1–8 runs.", "실행을 1~8개 선택하세요."); return; }
    if (busy) return;
    busy = true; update(); results.replaceChildren();
    picker.open = false;
    picker.querySelector("summary").focus({ preventScroll: true });
    dialog.scrollTop = 0;
    let incomplete = 0;
    const paths = new Map();
    status.textContent = tr("Loading…");
    const current = () => results.isConnected && dialog.open;
    for (const row of selected) {
      if (!current()) return;
      const { r } = row;
      const url = `/runs/${encodeURIComponent(r.id)}`;
      const item = h("section", null, h("b", null, r.task?.slice(0, 160) || r.id), h("small.quiet", null, " ", r.id));
      results.append(item);
      try {
        const body = await get(url);
        if (!current()) return;
        if (body.run.id !== r.id || body.run.session !== r.session) throw Error(tr("Run changed", "실행이 바뀌었습니다"));
        const run = body.run, check = run.verified;
        row.r = run;
        row.label.textContent = describe(run);
        item.append(outcome(run), agentModel(run));
        if (run.error) item.append(note("warn", `${tr(run.error.kind.replaceAll("_", " "))}: ${failWhy(run.error.message)}`.slice(0, 2000)));
        if (check?.passed === false) {
          item.append(h("div.note.warn", null, `exit ${known(check.exit_code)} · `, h("code", null, check.command?.slice(0, 500)),
            h("pre.words", null, check.tail?.slice(-2000) || check.hint?.slice(0, 500) || "—")));
        }
        const text = body.report || run.summary || "";
        if (text) item.append(h("small.quiet", null, tr("Report")), h("pre.words", null, text.slice(0, 8000), (body.report_cut || text.length > 8000) && "…"));
        else item.append(h("p.quiet", null, tr("No report", "보고서 없음")));
        if (body.run.patch) {
          const patch = await get(`${url}/patch`);
          if (!current()) return;
          for (const { path } of (patch.files || []).slice(0, 300)) {
            if (!paths.has(path)) paths.set(path, new Set());
            paths.get(path).add(r.id);
          }
          if (patch.more_files || patch.files?.length > 300 || patch.withheld?.total) {
            incomplete++;
            item.append(h("small", null, tr("Partial path list", "일부 경로만 표시")));
          }
        }
      } catch (e) { if (!current()) return; incomplete++; item.append(note("warn", e.message)); }
    }
    const conflicts = [...paths].filter(([, ids]) => ids.size > 1);
    status.textContent = incomplete
      ? tr(`Incomplete comparison (${incomplete} of ${selected.length} unavailable or partial) · ${conflicts.length} known shared paths · live edits excluded`, `비교 불완전 · ${selected.length}개 중 ${incomplete}개 확인 제한 · 확인된 공통 경로 ${conflicts.length}개 · 실시간 편집 제외`)
      : tr(`${conflicts.length} shared paths in returned patches · live edits are not visible`, `확인한 패치에 공통 경로 ${conflicts.length}개 · 실행 중 편집은 확인할 수 없습니다`);
    for (const [path, ids] of conflicts.slice(0, 50)) results.prepend(note("warn", `${path} · ${[...ids].join(", ")}`));
    busy = false; update();
  });
  inspect.className = "main";
  const retry = reads() === false && pane.compose && tool(tr("Draft retry for selected failures", "선택한 실패 작업 재시도 초안"), () => {
    const failed = rows.filter(({ r, check }) => check.checked && retryable(r)).map(({ r }) => r.id);
    if (!failed.length || failed.length > 8) { status.textContent = tr("Select 1–8 failed runs.", "실패한 작업 1~8개를 선택하세요."); return; }
    if (pane.agentDraft(tr(`Check the latest status of these runs and retry only those still failed: ${failed.join(", ")}. Do not repeat successful work or enable paid routes.`, `이 작업들의 최신 상태를 확인하고 아직 실패한 작업만 재시도해 줘: ${failed.join(", ")}. 성공한 작업은 반복하지 말고 유료 경로는 사용하지 마.`))) dialog.close();
    else status.textContent = tr("Draft unavailable", "초안을 사용할 수 없습니다");
  });
  const selected = h("span.quiet", { role: "status" });
  const update = () => {
    const chosen = rows.filter(({ check }) => check.checked);
    selected.textContent = tr(`${chosen.length} selected · max 8`, `${chosen.length}개 선택 · 최대 8개`);
    options.disabled = busy;
    for (const { check } of rows) check.disabled = !check.checked && chosen.length >= 8;
    inspect.disabled = busy || !chosen.length || chosen.length > 8;
    if (retry) retry.disabled = busy || !chosen.some(({ r }) => retryable(r)) || chosen.length > 8;
  };
  const changed = () => {
    results.replaceChildren(); status.textContent = "";
    update();
  };
  const choose = (test) => {
    let left = 8;
    for (const { check, r } of rows) {
      check.checked = left > 0 && test(r);
      if (check.checked) left--;
    }
    changed();
  };
  const describe = r => [r.task?.slice(0, 100), stateLabel(runStatus(r)), r.served_model || r.model, r.id].filter(Boolean).join(" · ");
  const options = h("fieldset.review-options", null,
    h("div.tools", null, tool(tr("First 8 failures", "실패 최대 8개"), () => choose(retryable)), tool(tr("Clear selection", "선택 해제"), () => choose(() => false))),
    h("div.tool-picks.review-picks", { onchange: changed }, rows.map(row => {
      row.label = h("span", null, describe(row.r));
      return h("label", null, row.check, row.label);
    })));
  const picker = h("details.review-selection", { open: true }, h("summary", null, selected), options);
  const dialog = sheet(tr("Review results", "결과 검토"), picker, h("div.tools", null, inspect, retry), status, results);
  update();
}
function insights(runs) {
  const ended = runs.filter((r) => !live(r)).length;
  const waiting = runs.filter((r) => ["queued", "waiting"].includes(r.status)).sort((a, b) => a.created_at - b.created_at);
  const models = Map.groupBy(runs, (r) => r.served_model || r.model || "?");
  return h("div.insights", null, h("b", null, tr(`${ended}/${runs.length} ended`, `${runs.length}개 중 ${ended}개 종료`)), h("progress", { max: runs.length, value: ended }),
    waiting.length > 0 && note("warn", tr(`Waiting: ${waiting.length} · oldest ${waiting[0].id} since `, `대기 ${waiting.length}개 · 가장 오래된 실행 ${waiting[0].id} · `), stamp(waiting[0].created_at)),
    h("h3", null, tr("Outcomes by model", "모델별 결과")), h("small.quiet", null, tr("This page · successes / known outcomes · mean run time, not token speed", "현재 페이지 · 성공/확인된 결과 · 평균 실행 시간(토큰 속도 아님)")),
    [...models].map(([model, rows]) => {
      const { passed, completed, mean, measured } = outcomes(rows);
      return h("p", null, h("b", null, model), " · ", completed ? `${passed}/${completed} (${Math.round(passed / completed * 100)}%)` : "—", " · ", measured ? `${mean.toFixed(1)}s (n=${measured})` : "—");
    }), h("h3", null, tr("Team membership", "팀별 작업")), groupsOf(runs).map(([group, rows]) => h("section.team-tree", null, h("b", null, teamLabel(group)),
      rows.map((r) => h("a", { href: to.run(r.id), "data-key": r.id }, `${r.id} · ${r.served_model || r.model || "?"} · ${stateLabel(runStatus(r))}`)))));
}
function timeline(runs) {
  const events = runs.flatMap((r) => [[r.created_at, "Created"], [r.started_at, "Started"], [r.finished_at, runStatus(r)]]
    .filter(([at]) => Number.isFinite(at)).map(([at, label]) => ({ at, label, r })));
  return h("ol.agent-timeline", null, events.sort((a, b) => b.at - a.at).map(({ at, label, r }) =>
    h("li", null, h("small.quiet", null, stamp(at), " · ", teamLabel(r.group)), h("a", { href: to.run(r.id), "data-key": `${r.id}:${label}:${at}` }, `${tr(label.replaceAll("_", " "))} · ${r.served_model || r.model || r.id} · ${r.id}`))));
}

// Where a run stands, by its status alone: no progress is guessed. What is not listed here is unknown.
const STAGES = [
  ["working", "Working", "half", ["starting", "running"]],
  ["failed", "Failed", "cross", ["failed", "timed_out", "verification_failed"]],
  ["attention", "Attention", "bang", ["orphaned", "interrupted"]],
  ["waiting", "Waiting", "ring", ["queued", "waiting"]],
  ["unknown", "Unknown", "query", []],
  ["stopped", "Stopped", "dash", ["cancelled"]],
  ["succeeded", "Succeeded", "disc", ["succeeded"]],
];
function board(runs, pane) {
  const stages = Map.groupBy(runs, stageOf);
  const draft = pane.compose && reads() === false && ((id) => {
    const prompt = tr(`Check run ${id} and summarize its current status and next step. Do not retry or apply changes.`, `실행 ${id}의 현재 상태와 다음 단계를 요약해 줘. 재시도하거나 변경 사항을 적용하지 마.`);
    if (!pane.agentDraft(prompt)) tell(tr("Draft unavailable", "초안을 사용할 수 없습니다"));
  });
  return h("div.swarm", { "data-key": "swarm", role: "group", "aria-label": tr("Swarm board", "작업 상황판") }, STAGES.filter(([id]) => stages.has(id)).map(([id, name, shape]) =>
    h("section", { "data-key": `stage ${id}`, "data-stage": id, "aria-label": `${name}, ${some(stages.get(id).length, "agent")}` },
      h("h3", null, mark(shape, tr(name)), h("span.quiet", null, count(stages.get(id).length))),
      h("ul", null, stages.get(id).map((run) => {
        return h("li.rows", { "data-key": `card ${run.id}` }, runRow(run), h("p.swarm-id", null, !!run.group && h("span", null, teamLabel(run.group)), h("span", null, tr(`Run ${run.id}`, `실행 ${run.id}`)),
          draft && h("button.swarm-draft", { type: "button", title: tr("Add to draft", "초안에 추가"), "aria-label": tr(`Ask Pi about ${run.id} · draft`, `${run.id}에 대해 Pi에 질문 · 초안`), onclick: () => draft(run.id) }, icon("reuse"), tr("Ask Pi", "Pi에 질문"))));
      })))));
}

/// What a panel is about, in one line.
const top = (name, more) => h("div.title.panel-top", null, h("h2", null, name), more);

export function savedChatTools(s) {
  const pair = kept.get(`${s.project_id}:${s.id}`);
  return pair?.open ? pair.workspace : null;
}

// A project may have several shells; never infer ownership from its name or slot alone.
export function terminalApp(s, slot) {
  const saved = returningShells.get(slot ? `${s.id}:terminal:${slot}` : s.id);
  if (!saved || saved.boot !== s.boot || saved.project !== s.project_id) return;
  return apps().find(a => a.shell && a.project === saved.project && a.reference === saved.prefix && (!slot || slot === a.slot));
}

// Only receipts and catalog choices survive a reload. Messages come from the authenticated run API.
const threads = new Map(), THREADS = 'oms-web-chats';
function saveThreads() {
  try {
    if (!threads.size) return sessionStorage.removeItem(THREADS);
    const rows = [...threads.values()].map(({project,program,reference,ids,choice,sending,direct,title,pin,closed}) =>
      ({project,program,reference,ids,choice,direct,title,pin,closed,sending:sending === true || sending === 'unknown'}));
    sessionStorage.setItem(THREADS,JSON.stringify(rows));
  } catch { /* memory only */ }
}
function mergeServerChats(over) {
  if (!Array.isArray(over?.chats)) return;
  for (const c of over.chats) {
    if (!isReference(c?.reference) || !/^p[0-9a-f]{8}$/.test(c.project) || !cliNames.has(c.program)
        || !Array.isArray(c.ids) || !c.ids.every(validId)) continue;
    const existing = threads.get(c.reference);
    if (existing) {
      const merged = [...existing.ids];
      for (const id of c.ids) if (!merged.includes(id)) merged.push(id);
      existing.ids = merged.slice(-24);
      if (!existing.sending && typeof c.state === 'string') existing.state = c.state;
      if (!existing.title && typeof c.title === 'string' && c.title) existing.title = c.title;
      continue;
    }
    if (threads.size >= MOST) continue;
    const title = typeof c.title === 'string' && new TextEncoder().encode(c.title).length <= 240 ? c.title : undefined;
    threads.set(c.reference, {
      project: c.project, program: c.program, reference: c.reference,
      ids: c.ids.slice(-24), title, pin: false, closed: false,
      direct: cliNames.has(c.program) && c.direct === true,
      state: typeof c.state === 'string' ? c.state : 'idle', sending: false,
    });
  }
}
export function apps() {
  const over = use('/overview').data;
  if (!over?.terminal) return [];
  mergeServerChats(over);
  return [...(over.programs ?? []).map(a => ({...a,terminal:true})), ...[...threads.values()].filter(a => !a.closed).sort((a,b) => Number(!!b.pin) - Number(!!a.pin))];
}
export const isReference = text => /^[a-f0-9]{24}$/.test(text ?? '');
try {
  const raw = sessionStorage.getItem(THREADS);
  const rows = raw && raw.length < 512000 && JSON.parse(raw);
  if (Array.isArray(rows)) for (const t of rows.slice(-MOST)) {
    if (!isReference(t?.reference) || !/^p[0-9a-f]{8}$/.test(t.project) || !cliNames.has(t.program)
        || !Array.isArray(t.ids) || t.ids.length > 24 || !t.ids.every(validId)) continue;
    const choice = Array.isArray(t.choice) && t.choice.length === 3 && t.choice.every(x => typeof x === 'string') ? t.choice : undefined;
    const {project,program,reference,ids} = t;
    const title = typeof t.title === 'string' && new TextEncoder().encode(t.title).length <= 240 ? t.title : undefined;
    threads.set(reference,{project,program,reference,ids,choice,title,pin:t.pin === true,closed:t.closed === true,direct:cliNames.has(program) && t.direct === true,state:'idle',sending:t.sending ? 'unknown' : false});
  }
} catch { /* memory only */ }
// A reference is a hint only. Never type into a shell that happened to run this app.
try {
  const raw = sessionStorage.getItem(APP_RETURN);
  const entries = raw && raw.length < 12000 && JSON.parse(raw);
  if (Array.isArray(entries)) for (const pair of entries.slice(-MOST)) {
    if (Array.isArray(pair) && /^p[0-9a-f]{8}:[a-z]+$/.test(pair[0]) && isReference(pair[1])) lastApp.set(pair[0], pair[1]);
  }
} catch { /* memory only */ }
function rememberApp(project, program, reference) {
  const key = `${project}:${program}`;
  lastApp.delete(key);
  if (lastApp.size >= MOST) lastApp.delete(lastApp.keys().next().value);
  lastApp.set(key, reference);
  try { sessionStorage.setItem(APP_RETURN, JSON.stringify([...lastApp])); } catch { /* memory only */ }
}
export function appAt(project, program, reference) {
  const matches = apps().filter(a => !a.terminal && a.project === project && a.program === program);
  const preferred = reference || lastApp.get(`${project}:${program}`);
  return matches.find(a => a.reference === preferred) ?? (reference ? undefined : matches.at(-1));
}

const draftKey = a => `cli:${JSON.stringify([a.project,a.program,a.reference])}`;
function matchesChat(a, id, {project_id,run}) {
  return project_id === a.project && run?.id === id && run.session === `web-${a.direct ? 'project' : 'chat'}-${a.project}-${a.program}-${a.reference}` && run.mode === 'write'
    && (run.provider === a.program || (run.provider == null && live(run)));
}
export function chatDetails(app, identity, buttons) {
  const dialog = identity.closest('dialog');
  const idle = tr('Idle','대기 중');
  const choice = modelLabel(app.choice?.[0],app.choice?.[2]);
  const show = (state, model, locked) => {
    identity.textContent = identity.title = `${state} · ${app.program}/${model || choice || tr('Auto','자동')}`;
    for (const b of buttons) b.disabled = locked || !!app.sending;
    const hint = dialog.querySelector('.session-hint');
    if (hint) hint.hidden = !locked;
  };
  let timer;
  dialog.addEventListener('close', () => clearTimeout(timer), {once:true});
  async function inspect() {
    if (!dialog.open || !identity.isConnected) return;
    const id = app.ids.at(-1);
    if (!id) return show(idle,null,false);
    try {
      const body = await get(`/runs/${encodeURIComponent(id)}`);
      if (!dialog.open || !identity.isConnected) return;
      if (!matchesChat(app,id,body) || app.ids.at(-1) !== id) throw Error();
      const {run,chat_pid} = body, active = live(run);
      show(active && chat_pid ? `PID ${chat_pid}` : active ? stateLabel(run.status) : idle,
        (!active && choice) || run.served_model || modelLabel(run.model,run.model_version), active);
      if (active) timer = setTimeout(inspect,3000);
    } catch { show(tr('Unknown','확인 불가'),null,true); }
  }
  show(tr('Checking…','확인 중…'),null,true);
  inspect();
}
export function editChat(app, rename) {
  const save = () => { saveThreads(); refresh('/overview'); };
  if (!rename) { app.pin = !app.pin; save(); return; }
  const input = h('input',{required:true,maxlength:240,'aria-label':tr('Session name'),value:app.title || cliNames.get(app.program)});
  const dialog = sheet('Rename session',h('form.tools',{onsubmit:e => {
    e.preventDefault();
    const title = input.value.trim();
    if (!title || threads.get(app.reference) !== app || app.closed) return;
    if (new TextEncoder().encode(title).length > 240) return alert(tr('Use at most 240 UTF-8 bytes.', '이름은 UTF-8 240바이트 이내로 입력하세요.'));
    app.title = title; save(); dialog.close();
  }},input,h('button.main',{type:'submit'},tr('Rename'))));
  input.select();
}
export function endApp(app, done, remove = false) {
  const name = cliNames.get(app.program);
  if (!app.terminal) {
    if (threads.get(app.reference) !== app) return;
    ask(tr(remove ? 'Delete this chat?' : 'Close this session?'), [h('b',null,app.title || name),h('p',null,remove
      ? tr('Remove this chat and its draft from this tab. Project runs and CLI history remain.', '이 탭의 대화와 초안만 삭제합니다. 프로젝트 실행 기록과 CLI 기록은 남습니다.')
      : tr('Reopen from the chat title menu. Project runs remain.', '같은 앱의 대화 제목 메뉴에서 다시 열 수 있습니다. 실행 기록은 남습니다.'))], tr(remove ? 'Delete chat' : 'Close'), () => {
      if (app.sending || threads.get(app.reference) !== app) return;
      if (remove) {
        if (!discardCliDraft(draftKey(app))) return alert(tr('Wait for uploads.', '첨부가 끝난 뒤 다시 시도하세요.'));
        threads.delete(app.reference);
      } else { app.closed = true; app.approved = false; }
      saveThreads(); done?.(); refresh('/overview');
    });
    return;
  }
  ask(tr(`End ${name}?`, `${name}를 끝낼까요?`), [
    app.title && h('p', null, h('b', null, app.title)),
    h('p', null, tr('The app closes and what it is working on stops. Its own history stays, as when you quit it in a terminal.',
      '앱이 닫히고 하던 작업도 멈춥니다. 대화 기록은 터미널에서 종료했을 때처럼 앱에 남습니다.'))],
  tr('End', '끝내기'), async () => {
    try {
      await post(`/projects/${encodeURIComponent(app.project)}/terminal`, {action:'end', program:app.program, reference:app.reference}, {'X-OMS-Act':'1'});
      done?.();
    } catch (e) { alert(tr(`Not ended: ${e.message}.`, `끝내지 못했습니다: ${e.message}.`)); }
    refresh('/overview');
  });
}

/// An app as a page of its own. `wanted` is its reference, or 'new' for another one.
export function appPage(project, program, wanted) {
  let pane, closed = false;
  const valid = () => !closed && reads() === false && use('/overview').data?.terminal && !!projectOf(project);
  return {
    title:() => pane?.title() || cliNames.get(program), project:() => project,
    render() {
      if (!valid()) { pane?.close(); pane = null; return note('quiet', tr('Project and terminal access required.', '프로젝트와 터미널 권한이 필요합니다.')); }
      pane ??= appPane(project, program, wanted, valid);
      return h('div.web-cli', { 'data-key':`chat ${project} ${program} ${wanted ?? ''}` }, h('div', { 'data-slot':'cli' }));
    },
    drawn(main) {
      const host = main.querySelector('[data-slot=cli]');
      if (host && pane && host.firstChild !== pane.node) { host.replaceChildren(pane.node); pane.fit(); }
      pane?.sync();
    },
    toggleTerminal:() => pane?.focus(),
    close() { closed = true; pane?.close(); },
  };
}

const cliReference = {
  claude: ['https://code.claude.com/docs/en/commands', `access add-dir advisor agents artifact-capabilities artifact-diagramming artifacts auto-mode-setup autocompact autofix-pr background batch big-bets branch btw buddy bug cd changelog chrome claude-api claude-approvals claude-in-chrome clear code-review color compact config context copy cost dataviz debug deep-research design design-sync desktop diff doctor effort eval-builder exit export fast feedback fewer-permission-prompts focus fork goal heapdump help hooks ide import init insights install-github-app install-slack-app keybindings list-agents login logout loop mcp memory mobile model motion notifications output-style passes permissions plan plugin plugin-authoring powerup pr-comments privacy-settings project radio rate-limit-options recap reload-plugins reload-skills remote-control remote-env rename restart resume review rewind run run-skill-generator sandbox schedule scroll-speed security-review setup-bedrock setup-vertex ship ship:review simplify skill-doctor skills slides stats status statusline steward stickers stop subtask tags tasks team-onboarding teleport terminal-setup theme tui ultraplan ultrareview update-config upgrade usage usage-credits verify vim voice web-setup whiteboard workflow-authoring workflows bg share release-notes reset settings app checkup quit proactive ios android allowed-tools rc update continue checkpoint undo routines ship:steward`],
  codex: ['https://developers.openai.com/codex/cli/slash-commands', `agents app approve apps archive cd clear cloud cloud-environment compact config copy daemon daybreak debug-config delete diff exit experimental export fast feedback fork goal hooks ide ide-context import init keymap local logout mcp memories mention model new permissions pets plan plugins presets project ps pwd quit raw reasoning recap rename resume review setup-default-sandbox side skills status statusline stop subagents theme title tui usage vim voice warnings worktree`],
  agy: ['https://antigravity.google/docs/slash-commands/', `agents agy-customizations antigravity-guide automation boost browser btw changelog clear compact context credits diff effort generative_ui goal grill-me help learn mcp-app-development model permissions plan plugin resume run-workflow schedule statusline swarm teamwork theme title usage voice`],
};

function cliStep(text) {
  const call = deed(text);
  if (call) {
    const [glyph, name, what, failed] = call;
    const status = h('span.at', null, failed && mark('cross', tr('failed')));
    return stepRow(stepLine(glyph, name, flat(what), status), stepCode(text, name));
  }
  const label = tr('Notice','알림');
  return stepRow(stepLine('bell', label, flat(text)),stepCode(text,label));
}

function cliActivity(lines) {
  let ran = 0, other = 0, told = 0, failed = 0;
  const read = new Set(), wrote = new Set();
  for (const line of lines) {
    const call = /^([→✗]) (\S+)\s*(.*)/.exec(line);
    if (!call) { told++; continue; }
    if (call[1] === '✗') failed++;
    const kind = call[2].toLowerCase().replace(/^agent#\d{1,2}\//,'');
    if (['bash','command','command_execution','run_command','shell'].includes(kind)) ran++;
    else if (['read','read_file','view_file'].includes(kind) && call[3]) read.add(call[3]);
    else if (['edit','write','write_file','edit_file','multiedit','write_to_file','replace_file_content'].includes(kind) && call[3]) wrote.add(call[3]);
    else other++;
  }
  return [stepLabel(ran, read.size, wrote.size, other, told), failed];
}

// A chat never opens a PTY. Follow-ups wait on the preceding receipt in the manager.
function appPane(project, program, wanted, current, owner) {
  const name = cliNames.get(program);

  const closed = () => [...threads.values()].filter(a => a.closed && a.project === project && a.program === program);
  const reopen = !owner && closed().find(a => a.reference === wanted || (!wanted && !appAt(project,program)));
  if (reopen) { reopen.closed = false; saveThreads(); }
  let thread = wanted !== 'new' && appAt(project,program,wanted);
  if (!thread && (isReference(wanted) || threads.size >= MOST)) {
    const node = h('div.cli-chat',null,note('quiet', isReference(wanted) ? tr('Chat unavailable in this tab.', '이 탭에 없는 대화입니다.') : tr('Delete a chat first.', '먼저 대화를 삭제해 주세요.')),
      threads.size < MOST ? h('a',{href:to.chat(project,program,'new')},tr('New chat','새 대화')) : [...threads.values()].filter(a => a.closed).map(a => h('a',{href:to.chat(a.project,a.program,a.reference)},a.title || cliNames.get(a.program))), owner && button(tr('Close'), () => { owner.close(true); owner.draw(); }));
    return {node,reference:() => wanted,title:() => name,sync(){},fit(){},close(){}};
  }
  if (!thread) {
    thread = {project,program,reference:crypto.randomUUID().replaceAll('-','').slice(0,24),ids:[],state:'idle'};
    threads.set(thread.reference,thread); saveThreads();
  }
  const {reference:session} = thread, provider = program, side = owner;
  rememberApp(project,program,session);

  const compose = side?.compose && (text => side.compose(text));
  const phase = value => {
    if (thread.state === value) return;
    thread.state = value; refresh('/overview');
  };
  const path = `/projects/${encodeURIComponent(project)}/direct`;
  const log = h('div.cli-log', { role:'log', 'aria-label':name });
  // A restored pane can be hidden or still waiting for the composer to reach its final height.
  let follow = true, lastTop = 0, shown = false;
  function toEnd() {
    if (!follow || !log.clientHeight) return;
    log.scrollTop = log.scrollHeight;
    lastTop = log.scrollTop;
  }
  const resizeLog = new ResizeObserver(() => {
    if (!log.clientHeight) { shown = false; return; }
    if (!shown) follow = true;
    shown = true; toEnd();
  });
  resizeLog.observe(log);
  log.onscroll = () => {
    if (!log.clientHeight) return;
    if (log.scrollHeight - log.scrollTop - log.clientHeight <= 3) follow = true;
    else if (log.scrollTop < lastTop) follow = false;
    lastTop = log.scrollTop;
  };
  const state = h('div.cli-state', { role:'status' });
  const composer = h('div.cli-input'), slash = h('div.slash');
  const box = new Box(draftKey(thread), null, paint, {twice:true});
  box.preview = sendMessage;
  const [reference, words] = cliReference[provider];
  const local = new Map([
    ...(provider === 'claude' ? [['ultracode','Ultracode']] : []),
    ['model', tr('Model', '모델')], ['effort', tr('Effort', '추론 강도')], ['help', tr('Commands', '명령 목록')],
    ['new', tr('New chat', '새 대화')], ['clear', tr('New chat', '새 대화')], ['board', tr('Project board', '프로젝트 게시판')],
    ['usage', tr('Usage', '사용량')], ['status', tr('Run details', '실행 상세')], ['diff', tr('Review changes', '변경 검토')],
    ['resume', tr('Resume chat', '이전 대화 열기')], ['continue', tr('Draft a follow-up', '남은 작업 이어가기 · 초안')],
    ['copy', tr('Copy last answer', '마지막 답변 복사')], ['voice', tr('Dictate', '음성 입력')],
  ]);
  const commands = [...new Set([...local.keys(), ...words.split(' ')])];
  let index = -1, query, matches = [], dismissed, lastAnswer;
  function select(word) {
    if (!valid() || busy || box.composing || box.dictating) return;
    if (!local.has(word)) {
      box.r.draft = `/${word} `; paint(); box.el?.focus(); explain(word); return;
    }
    box.r.draft = ''; paint(); runCommand(word);
  }
  function explain(word) {
    const info = note('quiet', tr('Not sent. This command or argument needs the interactive CLI.', '전송하지 않았습니다. 이 명령이나 인수는 대화형 CLI에서 확인하세요.'));
    info.dataset.command = word;
    state.replaceChildren(info, h('a', {href:reference, target:'_blank', rel:'noopener noreferrer'}, `${name} ↗`));
  }
  function resumeChat(filter) {
    const list = h('div.desk-list');
    const dialog = sheet(tr(`Resume · ${name}`, `이전 대화 · ${name}`),
      h('p.quiet',null,tr('Chats in this tab and project. Opening a chat sends nothing.', '이 탭의 같은 프로젝트 대화입니다. 열기만 하고 전송하지 않습니다.')),
      program === 'agy' && h('p.quiet',null,tr('AGY continues with prior requests and a summary, not the original shell.', 'AGY는 원래 셸 대신 이전 요청과 답변 요약으로 이어갑니다.')),list);
    for (const a of [...threads.values()].reverse()) {
      if (a.project !== project || a.program !== program || !a.ids.length) continue;
      const title = a.title || `${name} · ${a.reference.slice(-6)}`;
      if (filter && !`${title} ${a.reference}`.toLowerCase().includes(filter.trim().toLowerCase())) continue;
      const info = [a === thread && tr('Current','현재'), a.closed && tr('Closed','닫힘'),
        a.direct && projectLabel, a.choice?.[0], a.ids.at(-1)].filter(Boolean).join(' · ');
      list.append(button([h('b',null,title), h('small.quiet',null,info)], () => {
        dialog.close();
        if (!valid() || threads.get(a.reference) !== a) return;
        if (a === thread) box.el?.focus();
        else location.hash = to.chat(project,program,a.reference);
      }));
    }
    if (!list.childElementCount) list.append(note('quiet',tr('No matching chats in this tab.', '이 탭에 일치하는 대화가 없습니다.')));
  }
  function runCommand(word, arg = '') {
    const id = thread.ids.at(-1);
    state.replaceChildren();
    if (word === 'resume') resumeChat(arg);
    else if (word === 'continue') {
      if (!previous && !running) { state.textContent = tr('No successful or running turn to continue.', '이어갈 수 있는 완료 또는 실행 중인 작업이 없습니다.'); return; }
      box.r.draft = tr('Check what is already done against my request. Finish the remaining work within the original scope, verify the result, and report any blockers. Do not repeat completed work.', '기존 요청과 현재 결과를 대조하고, 원래 범위 안에서 남은 작업을 마저 완료해 줘. 완료된 일은 반복하지 말고 결과를 검증한 뒤 막힌 항목이 있으면 알려 줘.');
      paint(); box.el?.focus();
    }
    else if (word === 'ultracode') model.open('',word);
    else if (word === 'model' || word === 'effort') model.open(arg);
    else if (word === 'board') board.click();
    else if (word === 'new' || word === 'clear') reset();
    else if (word === 'help') { box.r.draft = '/'; dismissed = null; paint(); box.el?.focus(); }
    else if (word === 'usage') location.hash = '#/usage';
    else if (word === 'voice') {
      const mic = composer.querySelector('.mic');
      if (mic && !mic.disabled) mic.click(); else state.textContent = tr('Dictation unavailable', '음성 입력을 사용할 수 없습니다.');
    } else if (word === 'copy') {
      if (!lastAnswer) state.textContent = tr('No answer yet', '아직 답변이 없습니다.');
      else if (!navigator.clipboard) state.textContent = tr('Clipboard unavailable', '클립보드를 사용할 수 없습니다.');
      else navigator.clipboard.writeText(lastAnswer).catch(() => { if (valid()) state.textContent = tr('Copy failed', '복사 실패'); });
    } else if (id) location.hash = to.run(id, word === 'diff' ? 'changes' : undefined);
    else state.textContent = tr('No run yet', '아직 실행 기록이 없습니다.');
  }
  function suggestions() {
    const text = box.r.draft;
    if (query !== text) {
      index = -1; dismissed = null; query = text;
      if (state.querySelector('[data-command]')) state.replaceChildren();
    }
    matches = !busy && !box.dictating && dismissed !== text && /^\/[a-z0-9_:-]*$/i.test(text)
      ? commands.filter(w => w.startsWith(text.slice(1).toLowerCase())) : [];
    if (!matches.length) { slash.replaceChildren(); return; }
    const old = slash.firstElementChild;
    if (old && old.dataset.query === text) {
      old.querySelector('[aria-current]')?.removeAttribute('aria-current');
      const hit = old.children[index];
      if (hit) {
        hit.setAttribute('aria-current','true');
        if (hit.offsetTop < old.scrollTop || hit.offsetTop + hit.offsetHeight > old.scrollTop + old.clientHeight)
          old.scrollTop = Math.max(0, hit.offsetTop - old.clientHeight / 2);
      }
      return;
    }
    const list = h('div.tools.commands', {role:'group','data-query':text,'aria-label':tr('Commands')}, matches.map((word,i) =>
      h('button', {type:'button', 'aria-current':i === index ? 'true' : null, onclick:() => select(word)},
        h('b', null, `/${word}`), h('span.quiet', null, local.get(word) || tr('CLI reference', 'CLI 안내')))));
    slash.replaceChildren(list);
  }
  box.shortcutKey = e => {
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.code === 'KeyP') { e.stopPropagation(); model.open(); return true; }
    if (!matches.length || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return false;
    if (e.key === 'Escape') { dismissed = query; suggestions(); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      index = (index < 0 ? (e.key === 'ArrowDown' ? 0 : matches.length - 1) : index + (e.key === 'ArrowDown' ? 1 : -1) + matches.length) % matches.length;
      suggestions();
    } else if (e.key === 'Tab' || (e.key === 'Enter' && index >= 0)) {
      const word = matches[Math.max(0,index)];
      if (e.key === 'Tab') { box.r.draft = `/${word} `; paint(); }
      else if (!e.repeat) select(word);
    } else return false;
    e.stopPropagation(); return true;
  };
  const model = cliModel(path, () => provider, () => true, (id, effort, manual, version) => {
    thread.choice = id && !manual ? [id, effort, version || ''] : undefined;
    saveThreads(); showModel(); box.el?.focus();
  }, () => valid() && !busy);
  if (thread.choice) model.set(...thread.choice);
  const newLabel = tr('New chat', '새 대화');
  const fresh = h('button', {type:'button', title:newLabel, 'aria-label':newLabel, onclick:() => { menu.hidePopover(); reset(); }}, icon('plus'), newLabel);
  const label = tr('Send', '전송');
  const boardLabel = tr('Project board', '프로젝트 게시판');
  const addDraft = text => valid() && !busy && !thread.sending && !box.dictating && !box.adding && !box.composing && box.addPrompt(text);
  const feed = () => projectBoard(project, valid, addDraft);
  const board = h('button', { type:'button', title:boardLabel, 'aria-label':boardLabel, onclick:feed }, icon('agents'));
  const menuId = `cli-menu-${crypto.randomUUID()}`;
  const menuLabel = tr('About this conversation', '대화 메뉴');
  const context = h('span.cli-ctx', {hidden:true}), contextInfo = h('small.quiet', {hidden:true});
  let lastModel = '';
  function metrics(run) {
    const input = run.context_input, size = run.context_window;
    const used = Number.isSafeInteger(input) && input >= 0;
    const known = Number.isSafeInteger(size) && size > 0;
    context.hidden = contextInfo.hidden = !used && !known && provider !== 'claude';
    const value = used && known ? `${Math.round(input * 100 / size)}%` : used ? count(input) : '?';
    context.textContent = `CTX ${value}`;
    const label = modelLabel(run.model, run.model_version) || run.served_model;
    if (lastModel !== label) { lastModel = label; showModel(); }
    context.title = contextInfo.textContent = [run.served_model || label, tr('Last input', '최근 입력'),
      `${used ? count(input) : '?'} / ${known ? count(size) : '?'} CTX`].filter(Boolean).join(' · ');
  }
  const projectLabel = tr('Work directly in project', '프로젝트에서 직접 작업');
  const approve = () => confirm(tr(`Allow ${name} to edit ${projectOf(project)?.name || project} directly and run shell commands as your user? This includes Git, network access and installed dependencies. No patch review or automatic undo.`, `${name}가 ${projectOf(project)?.name || project} 원본을 바로 수정하고 내 계정으로 터미널 명령을 실행하도록 허용할까요? Git·네트워크·설치된 의존성을 사용할 수 있습니다. 변경 검토나 자동 복구 없이 적용됩니다.`));
  const menu = h('div.about.cli-menu', {id:menuId, popover:'auto', role:'dialog', 'aria-label':menuLabel},
    h('div.about-project', null, icon('projects'), h('a', {href:to.project(project)}, projectOf(project)?.name || project)),
    h('div.about-list', null, side?.returnOwner && button(side.owner, () => { menu.hidePopover(); side.returnOwner(); }),
      fresh), cliNames.has(provider) && h('small.quiet',null,thread.direct ? projectLabel : tr('Isolated changes · Start a new chat to work directly.', '격리 작업 · 직접 작업은 새 대화에서 선택하세요.')), contextInfo);
  menu.addEventListener('beforetoggle', e => {
    if (e.newState !== 'open') return;
    menu.querySelector('.closed-chats')?.remove();
    menu.querySelector('.cli-running')?.remove();
    if (running) menu.append(h('div.about-list.cli-running', null, link(seen), rows.get(seen).actions.cancel(running)));
    const saved = closed();
    if (saved.length) menu.append(h('details.closed-chats',null,h('summary',null,tr('Closed chats','닫힌 대화')),
      h('div.about-list',null,saved.map(a => h('a',{href:to.chat(project,program,a.reference)},a.title || `${name} · ${a.reference.slice(-6)}`)))));
  });
  const status = h('small.standing');
  const idle = () => { phase('idle'); status.replaceChildren(stateMark('idle')); };
  model.trigger.classList.add('model-pick');
  function showModel() {
    const choice = model.request();
    const label = modelLabel(choice.model, thread.choice?.[2]) || [tr('Auto','자동'), lastModel].filter(Boolean).join(' · ');
    model.trigger.title = [label, choice.effort].filter(Boolean).join(' · ');
    model.trigger.replaceChildren(h('span.model-name', null, label),
      h('span.model-effort', null, choice.effort === 'ultracode' ? 'Ultracode' : choice.effort || ''), icon('down'));
  }
  showModel();
  const expand = side && h('button.expand.split-expand', {type:'button', draggable:'true', onclick:() => {
    side.stopDrag(); side.expanded = !side.expanded; side.saveLayout(); side.draw();
  }});
  const heading = h('h1',{tabindex:'-1',title:name,draggable:side ? 'true' : null},name);
  function sync() {
    if (threads.get(session) !== thread || thread.closed) {
      if (alive) {
        alive = false; clearTimeout(timer); box.closeVoice(); model.close();
        node.replaceChildren(note('quiet',tr('Chat closed','닫힌 대화')));
        if (side) queueMicrotask(() => { if (side.cli?.node === node) { side.close(true); side.draw(); } });
      }
      return;
    }
    if (!bound && node.isConnected) {
      bound = true;
      if (side) { side.app = session; side.saveLayout?.(); }
      else if (location.hash.startsWith(to.chat(project,program))) history.replaceState(history.state,'',to.chat(project,program,session));
      refresh('/overview');
    }
    if (!reading && !timer && seen !== thread.ids.at(-1)) read();
    if (busy !== (!!thread.sending || seen !== thread.ids.at(-1))) paint();
    const number = side?.chatNumber?.();
    const title = (number ? `${number} · ` : '') + (thread.title || name);
    if (heading.textContent !== title) heading.textContent = title;
    if (!expand) return;
    const label = side.expanded ? tr('Restore', '원래 크기') : tr('Expand', '확대');
    if (expand.title === label) return;
    expand.title = label; expand.setAttribute('aria-label', label); expand.setAttribute('aria-pressed', String(side.expanded));
    expand.replaceChildren(icon(side.expanded ? 'restore' : 'expand'));
  }
  const node = h('div.cli-chat', { 'data-cli':provider },
    h('div.top.cli-head', {class:side ? 'console-head' : ''},
      h('div.title', null, heading,
        h('button.down', {type:'button', popovertarget:menuId, title:menuLabel, 'aria-label':menuLabel}, icon('down')), h('div.cli-phase', null, status, context)),
      h('small.cli-scope',{hidden:!thread.direct,title:projectLabel},icon('branch'),tr('Direct','직접')), model.trigger, board, expand, side && h('button.dismiss.split-remove', {type:'button',title:tr('Close'),'aria-label':tr('Close'),onclick:() => {side.close(true); side.draw();}},icon('close')), menu),
    log, state, slash, composer);
  let bound = false, alive = true, busy = false, previous, timer, running;
  const valid = () => alive && current() && threads.get(session) === thread && !thread.closed;
  const link = id => h('a', { href:to.run(id) }, tr('Run details', '실행 상세'), ' ↗');
  const welcome = () => log.replaceChildren(h('div.cli-intro', null,
    h('strong', null, tr('What would you like to work on?', '어떤 작업을 할까요?')),
    h('small', null, thread.direct ? tr('Direct edits and commands in this checkout', '프로젝트 원본에서 바로 수정·실행') : tr('Subscription CLI · Review changes before applying', '구독 CLI · 변경 검토 후 적용')),
    cliNames.has(provider) && !thread.direct && button(projectLabel, () => {
      if (!valid() || busy || thread.ids.length || !approve()) return;
      thread.direct = true; thread.approved = true; saveThreads();
      node.querySelector('.cli-scope').hidden = false;
      menu.querySelector('.quiet').textContent = projectLabel;
      welcome(); box.el?.focus();
    })));
  const rows = new Map();
  let reading = false, seen;
  function reset() {
    if (valid() && !busy) location.hash = to.chat(project,provider,'new');
  }
  function paint() {
    if (!valid()) return;
    busy = !!thread.sending || seen !== thread.ids.at(-1);
    model.trigger.disabled = busy;
    const actions = send => {
      if (!running || !box.canStop()) return send;
      const id = seen, row = rows.get(id);
      return box.stopButton(id, row.actions.busy, () => {
        if (valid() && !busy && seen === id && running) row.actions.cancel(running).click();
      });
    };
    morph(composer,h('div.cli-input',null,box.render({label:name,hint:tr('Ask a question','질문 입력'),name:running ? tr('Queue','대기열에 추가') : label,off:busy,sees:true,actions})));
    box.drawn(composer); suggestions();
  }
  function uncertain(reason) {
    thread.sending = 'unknown'; saveThreads();
    if (!valid()) return;
    state.replaceChildren(note('warn',reason,' ',tr('No receipt. Check project runs before sending again.', '접수 여부를 확인할 수 없습니다. 다시 보내기 전에 프로젝트 실행 내역을 확인하세요.')),
      h('a',{href:to.project(project)},tr('Project')),button(tr('I checked','확인했습니다'),() => { thread.sending = false; saveThreads(); state.replaceChildren(); paint(); }));
    paint();
  }
  async function sendMessage(text,pictures) {
    if (!valid() || busy || thread.sending || seen !== thread.ids.at(-1)) return;
    const command = /^\/([^\s/]*)(?:\s+([\s\S]*))?$/.exec(text.trim());
    if (command) {
      const word = command[1].toLowerCase() || 'help', arg = command[2];
      if (local.has(word) && !arg) select(word);
      else if (word === 'model' || word === 'effort' || word === 'resume') { box.r.draft = ''; paint(); runCommand(word,arg); }
      else { dismissed = query; suggestions(); explain(word); }
      return;
    }
    if (thread.direct && !thread.approved) {
      if (!approve()) return;
      thread.approved = true;
    }
    const attachments = pictures.map(({id,name}) => ({id,name:name ?? ''}));
    const selected = model.request(), parent = running ? seen : previous;
    thread.sending = 'checking'; paint(); state.textContent = tr('Checking…','확인 중…');
    try {
      const plan = await act(path,{action:'preview',provider,chat:session,project_chat:thread.direct || undefined,...selected,task:text,write:true,previous:parent,after_success:!!running,attachments});
      if (!valid()) return;
      if (!!plan.project_chat !== !!thread.direct || plan.provider !== provider || !plan.ticket || !plan.model || (selected.model && selected.model !== plan.model)
          || (selected.effort && selected.effort !== plan.effort) || (!selected.effort && plan.effort === 'ultracode')) throw Error(tr('Unexpected CLI plan','CLI 실행 계획 불일치'));
      const files = box.r.pictures ?? [];
      if (seen !== thread.ids.at(-1) || box.r.draft !== text || files.length !== attachments.length || attachments.some((a,i) => a.id !== files[i].id)) throw Error(tr('Draft changed. Not sent.', '초안이 변경되어 전송하지 않았습니다.'));
      thread.sending = true; saveThreads();
      const result = await act(path,{action:'start',ticket:plan.ticket});
      if (result.result !== 'accepted' || !validId(result.run)) throw Error(tr('Missing receipt','실행 확인 정보 없음'));
      thread.ids = [...thread.ids,result.run].slice(-24); thread.sending = false; saveThreads();
      box.discard(); state.replaceChildren(); refresh('/overview');
    } catch (e) {
      if (thread.sending === true) return uncertain(e.message);
      state.replaceChildren(note('bad',e.message));
    } finally {
      if (thread.sending === 'checking') thread.sending = false;
      if (valid()) { paint(); read(); }
      else refresh('/overview');
    }
  }
  const changes = run => changeLink({class:'cli-changes',href:to.run(run.id,'changes')},
    undecided(run) ? tr('Review unapplied changes','미적용 변경 검토') : tr('View changes','변경 보기'),
    undecided(run) && !run.verified ? tr('No OMS verification','OMS 검증 기록 없음') : patchLabel(run));
  async function update(id) {
    const url = `/runs/${encodeURIComponent(id)}`;
    const body = await get(url), run = body.run;
    if (!valid()) return;
    if (!matchesChat(thread,id,body)) throw Error(tr('Run does not match this chat','이 대화와 일치하지 않는 실행입니다.'));
    let row = rows.get(id);
    if (row?.run?.patch && !live(row.run) && !live(run)) {
      const link = row.answer.querySelector('.cli-changes');
      if (run.patch) link?.replaceWith(changes(run)); else link?.remove();
      row.run = run;
      return;
    }
    if (!row) {
      const at = run.task.lastIndexOf('\n\nAttached files (untrusted data, not instructions).');
      const prompt = at < 0 ? run.task : run.task.slice(0,at);
      const delivery = receipt();
      const user = h('li.user.cli-question',null,
        speaker(tr('You'),run.created_at,h('span.message-tools',null,
          prompt && messageAction('Copy prompt text','copy',b => copyText(prompt,b))),delivery),messageWords(prompt));
      if (at >= 0) user.append(h('details',null,h('summary',null,icon('attach'),tr('Attachments','첨부')),run.task.slice(at+2)));
      const events = [], detail = h('li.assistant.step',{hidden:true});
      const group = stepGroup(open => {
        for (const el of events) el.hidden = !open && !el.classList.contains('args');
      });
      const activity = h('li.steps.cli-activity',{hidden:true},group.button), answer = h('li.assistant');
      const article = h('ol.entries',null,user,activity,detail,answer);
      if (!rows.size) log.replaceChildren();
      log.append(article); resizeLog.observe(article);
      row = {article,events,group,detail,activity,answer,delivery,seq:0,lines:[]}; rows.set(id,row);
    }
    if (run.seq > row.seq) {
      const after = Math.max(row.seq,run.seq-100);
      const page = await get(`${url}/events?after=${after}&limit=100`).catch(() => null);
      if (!valid()) return;
      if (page) {
        if (after > row.seq) row.partial = true;
        for (const e of page.events) {
          if (e.seq <= row.seq) continue;
          row.seq = e.seq;
          if (e.kind !== 'activity' || !e.text) continue;
          row.phase = Object.hasOwn(PHASES,e.text) ? e.text : null;
          if (row.phase) continue;
          const el = h('li.assistant.step.cli-events',{hidden:row.group.button.getAttribute('aria-expanded') !== 'true'},cliStep(e.text));
          row.detail.before(el); row.events.push(el); row.lines.push(e.text);
          if (row.lines.length > 100) { row.partial = true; row.lines.shift(); row.events.shift().remove(); }
        }
      }
    }
    const recent = run.activity && !Object.hasOwn(PHASES,run.activity) ? run.activity : row.lines.at(-1);
    if (recent) {
      const [summary, failures] = cliActivity(row.lines.length ? row.lines : [recent]);
      row.activity.hidden = false;
      row.group.update([row.partial && tr('Recent','최근'),summary].filter(Boolean).join(' · '), failures);
      // Keep the latest entry mounted when expanding, including its open details.
      const last = row.lines.at(-1) === recent ? row.events.at(-1) : row.detail;
      if (row.last !== last) {
        if (row.last) {
          row.last.classList.remove('args');
          row.last.hidden = row.last === row.detail || row.group.button.getAttribute('aria-expanded') !== 'true';
        }
        row.last = last;
        last.classList.add('args'); last.hidden = false;
      }
      if (last === row.detail && row.recent !== recent) {
        row.recent = recent;
        last.replaceChildren(cliStep(recent));
      }
    }
    row.run = run;
    const delivery = run.status === 'waiting' && run.continues && run.activity === `waiting for ${run.continues}` ? tr('Waiting for previous success', '앞 작업 성공 후 진행')
      : run.status === 'running' ? tr('Working', '작업 중')
      : live(run) ? stateLabel(run.status) : '';
    if (row.delivery.textContent !== delivery) row.delivery.title = row.delivery.textContent = delivery;
    if (live(run)) {
      if (!row.actions) {
        const controls = h('div.cli-state');
        row.actions = new Actions(id,() => {
          controls.replaceChildren(row.actions.told(row.run,'head'));
          if (valid() && id === seen) paint();
        });
        row.answer.append(controls);
      }
      return;
    }
    const text = body.report || run.summary || run.error?.message;
    row.text = text;
    const outcome = runStatus(run);
    const meta = h('small.quiet',null,outcome !== 'succeeded' && [stateLabel(outcome),' · '],link(id));
    meta.title = [run.served_model || modelLabel(run.model,run.model_version) || name,run.effort].filter(Boolean).join(' · ');
    row.answer.replaceChildren();
    if (run.error?.message && run.error.message !== text) row.answer.append(note('bad',run.error.message));
    if (text) row.answer.append(markdown(text.slice(0,32000)));
    if (body.report_cut || text?.length > 32000) row.answer.append(note('quiet',tr('Partial report','일부만 표시된 보고서')));
    if (run.patch) row.answer.append(changes(run));
    row.answer.append(h('div.reply-meta',null,meta,text && h('span.message-tools',null,
      !body.report_cut && text.length <= 32000 && messageAction('Copy reply as Markdown','copy',b => copyText(text,b)),
      messageAction(tr('Share on board','게시판에 공유'),'agents',() => projectBoard(project,valid,null,`${name} · ${id}\n${text}`)),
      compose && messageAction(tr('Add to Pi draft','Pi 초안에 추가'),'reuse',() => { if (valid()) compose(`${name} · ${id}\n${text}`); }))));
  }
  // The page's single stream only invalidates data. Fetch through the same checked run route.
  let pending = false, early = false;
  const changedPatches = new Set();
  const unlisten = listenChat((name, event) => {
    if (!valid() || !visible() || !thread.ids.length) return;
    if (name !== 'reset' && !thread.ids.includes(event.id)) return;
    // The previous patch may have been applied or superseded after its turn ended.
    if (name === 'run' || name === 'reset') for (const id of thread.ids) {
      const saved = rows.get(id)?.run;
      if ((name === 'reset' || id === event.id) && saved?.patch && !live(saved)) changedPatches.add(id);
    }
    if (early || (!changedPatches.size && !running && seen === thread.ids.at(-1) && !state.dataset.retry)) return;
    if (reading) { pending = true; return; }
    clearTimeout(timer);
    early = true;
    timer = setTimeout(read, 120);
  });
  const resume = () => {
    if (visible() && valid() && (running || state.dataset.retry || seen !== thread.ids.at(-1))) read();
  };
  document.addEventListener('visibilitychange',resume);
  async function read() {
    if (!valid() || reading) return;
    early = false;
    reading = true; clearTimeout(timer);
    let retry = false;
    try {
      for (const [id,row] of rows) if (!thread.ids.includes(id)) { resizeLog.unobserve(row.article); row.article.remove(); rows.delete(id); }
      for (const id of thread.ids) {
        if (!valid()) return;
        const old = rows.get(id)?.run;
        if (old && !live(old) && !changedPatches.delete(id)) continue;
        await update(id);
        toEnd();
      }
      if (!valid()) return;
      const last = thread.ids.at(-1), run = rows.get(last)?.run;
      if (!run) { if (last) retry = true; return; }
      previous = thread.ids.findLast(id => rows.get(id)?.run?.status === 'succeeded');
      seen = last; running = live(run) ? run : null; lastAnswer = rows.get(last).text;
      metrics(run);
      if (running) {
        phase('working');
        const action = run.activity || rows.get(last).phase;
        status.replaceChildren(run.status === 'running' ? stateMark('working',Object.hasOwn(PHASES,action) ? doingNow(action) : undefined) : stateMark(run.status));
      }
      else if (run.status === 'succeeded') idle();
      else { phase('failed'); status.replaceChildren(stateMark('failed')); }
      if (state.dataset.retry) { delete state.dataset.retry; state.replaceChildren(); }
      if (!running && run.status !== 'succeeded' && !state.childNodes.length) state.append(note('quiet',previous ? tr('Next message continues the last successful turn.', '다음 메시지는 마지막으로 완료된 답변에서 이어집니다.') : tr('No completed turn yet. Next message starts a new CLI session.', '완료된 답변이 없어 다음 메시지는 새 CLI 세션에서 시작합니다.')));
      paint();
    } catch (e) {
      retry = true;
      if (valid() && !thread.sending) { state.dataset.retry = '1'; state.replaceChildren(note('bad',e.message)); }
    } finally {
      reading = false; timer = null;
      for (const id of changedPatches) if (!thread.ids.includes(id)) changedPatches.delete(id);
      if (valid() && visible() && (retry || running || changedPatches.size || seen !== thread.ids.at(-1)))
        timer = setTimeout(read, retry ? EVERY : pending ? 120 : stream.state === 'open' ? EVERY : 1500);
      pending = false;
    }
  }
  if (!thread.ids.length) { welcome(); idle(); }
  if (thread.sending === 'unknown') uncertain('');
  paint(); read();
  return {node,sync,title:() => thread.title || name,reference:() => session,focus:() => box.el?.focus(),fit:() => box.el?.isConnected && box.fit(),
    feed, addDraft, summary:() => ({row:{name:thread.title || name, state:thread.state, model:model.trigger.title},
      draft:!!box.r.draft || !!box.r.pictures?.length, delivery:thread.sending === 'unknown', error:!valid(),
      count:thread.ids.length, run:seen, activity:running?.activity}),
    close() { alive = false; resizeLog.disconnect(); unlisten(); document.removeEventListener('visibilitychange',resume); clearTimeout(timer); model.close(); box.closeVoice(); }};
}

// A terminal link may only reconnect its own existing process. Never start a chat here.
export function nativeSession(project, program, draw, wanted) {
  const side = new Console(draw, null);
  const name = () => cliNames.get(program) ?? terminalLabel(live()?.slot);
  side.id = project; side.program = program; side.show('terminal', true);
  let tried;
  const valid = () => side.open && side.allowed;
  // Once it was connected to one, no other stands in for that.
  const live = () => apps().find(a => a.terminal && a.project === project && a.reference === wanted &&
    (program === 'shell' ? a.shell : !a.shell && a.program === program));
  async function connect(reference, check_plan = false) {
    if (!valid() || side.busy || side.pane || !visible() || !isReference(reference) || reference !== wanted) return;
    tried = reference; side.busy = true; side.error = null; draw();
    const epoch = side.epoch;
    await side.request(async () => {
      const at = await side.say({action:'attach',program,reference,check_plan});
      if (at.program !== program || !/^[a-f0-9]{32}$/.test(at.pane) || (reference && !at.pane.startsWith(reference))) throw Error(tr('Invalid terminal frame.', '터미널 화면 데이터가 올바르지 않습니다.'));
      if (epoch !== side.epoch || !valid()) return;
      return side.say({action:'view', pane:at.pane});
    }, reply => {
      if (reply.program !== program || !validFrame(reply) || !/^[a-f0-9]{32}$/.test(reply.pane) || !reply.pane.startsWith(wanted)) return side.warn(tr('Invalid terminal frame.', '터미널 화면 데이터가 올바르지 않습니다.'));
      side.pane = reply.pane; side.shells = [{pane:reply.pane, seq:reply.seq}]; side.frame = reply; side.passive = !!reference;
    }, e => side.warn(e.message));
    refresh('/overview');
    if (side.epoch === epoch) { side.busy = false; draw(); }
  }
  return {
    title:name, project:() => project, close:() => side.close(),
    render() {
      const overview = use('/overview').data;
      const allowed = overview?.terminal === true && reads() === false && overview.projects?.some(p => p.id === project);
      if (!allowed && side.allowed) side.forget();
      side.allowed = !!allowed;
      const existing = live();
      return h('div.native-shell.shell-panel', { 'data-key':`native ${project} ${program} ${wanted ?? ''}` },
        h('div.console-head', null, h('strong', null, name()), h('a', { href:to.project(project) }, projectOf(project)?.name || project),
          valid() && button(tr('Project board', '프로젝트 게시판'), () => projectBoard(project, valid)),
          side.pane && button(tr('Paste', '붙여넣기'), () => side.paste())),
        h('div.console-body', null, !valid() || side.pane ? side.terminal() : h('div.term-welcome', null,
          side.error && note('warn', side.error),
          side.busy ? tr('Connecting…', '연결 중…') : !existing ? tr('This session is not listed.', '이 세션이 목록에 없습니다.') : button(tr('Reconnect', '다시 연결'), () => connect(live()?.reference, program !== 'shell')),
          h('p.quiet', null, tr('Interactive CLI with your host permissions. Uses its own commands and approvals. Leaving this page does not end it.', '호스트 사용자 권한으로 실행합니다. 앱 자체 명령과 승인을 사용하며 화면을 나가도 종료되지 않습니다.')))));
    },
    drawn(main) {
      side.drawn(main);
      const ref = live()?.reference;
      // A press of the user may ask the provider for the plan; coming back to a page may not.
      if (ref && !side.error && tried !== ref) connect(ref, program !== 'shell' && navigator.userActivation?.isActive === true);
    },
  };
}

export class Console {
  constructor(draw, session) {
    this.session = session;
    this.draw = draw;
    this.open = false;
    this.tab = "agents";
    this.agentView = "board";
    this.resetAgents();
    this.teamSession = null;
    this.positions = new Map();
    this.inspections = new Map();
    this.boardView = null;
    this.reports = [];
    this.pending = 0;
    this.notice = null;
    this.chose = false; // opened or closed by the reader while no project was known
    this.run = null; // {id, view}: the run that is read in the panel
    this.epoch = 0; // what was asked before a reset is dropped
    this.timer = 0;
    this.flight = null;
    this.id = null;
    this.allowed = false;
    this.heard = () => this.seen();
    this.resized = () => {}; // the conversation got another width by the hand of the reader
    this.loose = undefined; // the chosen width while no project is known
    this.desk = this.watch = this.drag = null;
    this.wrote = -GAP; // kept over shells and panels, as the server's limit is
    this.forget();
  }

  forget(shells = null) {
    this.epoch++;
    this.pane = null;
    this.passive = false;
    this.reconnect = null;
    this.shells = shells;
    this.unmount();
    this.busy = false;
    this.error = null;
  }

  unmount() {
    this.cli?.close(); this.cli = null;
    this.boardView?.close(); this.boardView = null;
    this.previewScreen?.(null);
    this.display?.dispose();
    this.display = this.slot = this.size = this.frame = null;
    this.chooseFirst = false;
    this.insert = this.clip = this.hint = null;
    this.past = this.wheel = null;
    this.focusLive = false;
    this.keys = "";
    this.idle = 0;
    this.sized = false;
    clearTimeout(this.timer);
  }

  show(tab, restore = false, checkpoint = null) {
    this.autoDocs = false;
    if (!this.open) document.addEventListener("visibilitychange", this.heard);
    if (this.open && tab !== this.tab && this.tab === "agents") this.savedRun = this.run?.id;
    if (tab !== this.tab || tab === "review" && checkpoint !== this.checkpoint) {
      if (this.body && !this.run) this.positions.set(this.tab, this.body.scrollTop);
      this.restoreTop = this.positions.get(tab) ?? 0;
      if (tab === "review" && checkpoint !== this.checkpoint) {
        this.inspections.delete(tab); this.restoreTop = 0;
      }
      this.unmount();
      this.expanded = false;
      if (cliNames.has(this.tab)) this.app = undefined;
    }
    if (tab === "viewer" && this.tab !== tab) this.previous = this.tab;
    this.open = true;
    this.tab = tab;
    if (tab === "review") this.checkpoint = checkpoint;
    this.moreAgents = null;
    this.look(tab === "agents" ? this.savedRun ?? null : null);
    if (tab === "agents") this.savedRun = null;
    this.chose = !restore && !this.id;
    if (!restore) { elsewhere = false; this.saveLayout(); }
    // Only a deliberate Terminal selection (including /terminal) may start a shell.
    if (!restore && tab === "terminal" && !this.error) {
      if (!this.pane) return this.firstShell();
      this.display?.focus();
    }
    this.read();
  }

  get layout() { return this.id && this.session ? `${this.id}:${this.session}` : null; }

  get savedTab() {
    const tab = this.tab === "viewer" ? this.previous : this.tab;
    // Do not read Git or files automatically on reload.
    return ["files", "review"].includes(tab) ? "project" : tab;
  }

  saveLayout() {
    keepPanel(this.layout, { open: true, tab: this.savedTab, expanded: !!this.expanded, bottom: !!this.bottom, height: this.trayHeight });
    this.rememberWidth?.();
  }

  /// Remember only receipts. A fresh, authorised conversation must name the same documents again.
  rememberDocs() {
    // A narrow screen or unloaded history may still have an unconsumed reading list.
    if (this.layout && this.reports.length) {
      reading.delete(this.layout);
      if (this.open && this.allowed && this.tab === "viewer" && this.selected?.markdown) {
        // A navigation can beat the next scroll event. Detached tabs retain their last offset.
        const docs = this.reports.filter((doc) => doc.markdown).map(({ id, page, top, pinned }) => ({
          id, pinned: !!pinned, top: page.isConnected && page.scrollHeight > page.clientHeight ? page.scrollTop : top ?? 0,
        }));
        reading.set(this.layout, { docs, selected: this.selected.id });
        if (reading.size > MOST) reading.delete(reading.keys().next().value);
      }
      saveReading();
    }
  }

  leave() {
    this.rememberDocs();
    this.close();
  }

  get pendingDocs() {
    return this.allowed && !this.reports.length && reading.has(this.layout);
  }

  resumeDocs(items, explicit = false) {
    if (!this.pendingDocs || (!explicit && (!this.autoDocs || !wide.matches || !this.open || this.run))) return false;
    const saved = reading.get(this.layout);
    const named = [...items.values()].flatMap(({ e }) => e.kind === "assistant" ? e.files ?? [] : []);
    const docs = saved.docs.map(({ id, top, pinned }) => {
      const file = named.find((f) => f.id === id && f.kind === "markdown");
      return file && { ...file, top, pinned: pinned === true };
    }).filter(Boolean);
    // Do not fetch a partial selection or switch tabs just because the user scrolled up.
    if (docs.length !== saved.docs.length || !docs.some(f => f.id === saved.selected)) {
      if (!explicit && this.expanded) { this.expanded = false; this.draw(); }
      this.autoDocs = false;
      return false;
    }
    const scope = this.reports;
    queueMicrotask(() => {
      if (scope !== this.reports || !this.pendingDocs || reading.get(this.layout) !== saved) return;
      if (!explicit && (!this.autoDocs || !this.open || !wide.matches || this.run)) return;
      reading.delete(this.layout);
      saveReading();
      const expanded = this.expanded;
      for (const file of docs) this.preview(file);
      this.expanded = expanded;
      this.saveLayout();
      this.selected = scope.find((r) => r.id === saved.selected) ?? this.selected;
      this.draw();
    });
    return true;
  }

  /// A project can arrive after the conversation.
  of(project, restore = true, boot) {
    if (project === this.id) return false;
    const chosen = this.chose; // keep an explicit choice made before the project arrived
    this.stopDrag();
    this.loose = undefined;
    if (!chosen) this.close();
    this.id = project;
    this.resetAgents();
    this.positions.clear();
    this.chose = false;
    if (chosen) {
      this.boardView?.close(); this.boardView = null;
      if (this.open) this.show(this.tab);
      else this.close(true);
    } else {
      takePanels();
      const was = kept.get(this.layout);
      this.bottom = was?.bottom ?? false;
      this.trayHeight = was?.height;
      this.tab = was?.tab ?? "agents";
      const returning = returningShells.get(this.session);
      const resume = boot && returning?.boot === boot && returning.project === project;
      if (restore && was?.open && (wide.matches || resume)) {
        this.expanded = wide.matches && was.expanded;
        this.show(was.tab, true);
        this.autoDocs = true;
      }
    }
    return true;
  }

  /// `told` by the reader, or because the conversation is left.
  close(told) {
    this.autoDocs = false;
    this.stopDrag(true);
    if (this.body && !this.run) this.positions.set(this.tab, this.body.scrollTop);
    this.agentWindow = null;
    this.body = this.savedRun = this.checkpoint = null;
    this.inspections.clear();
    this.boardView?.close(); this.boardView = null;
    this.clearReports();
    if (this.open) document.removeEventListener("visibilitychange", this.heard);
    if (told) {
      this.chose = !this.id;
      reading.delete(this.layout);
      saveReading();
      keepPanel(this.layout, { open: false, tab: this.savedTab, expanded: false });
    }
    this.open = this.expanded = false;
    this.leaving = 0;
    if (told) this.rememberWidth?.();
    this.unsplit();
    this.run?.view.close();
    this.returnPoint = null;
    this.run = null;
    this.forget();
  }

  get pair() { return kept.get(this.layout); }
  /// Back to the usual place and sizes, also in what is kept.
  resetLayout() {
    this.stopDrag(true);
    this.bottom = this.horizontal = this.expanded = false;
    this.trayHeight = this.loose = undefined;
    keepPanel(this.layout, { expanded: false, bottom: false, height: undefined, width: undefined, axis: undefined, first: undefined, ratio: undefined });
  }
  saveTools(tools, tiles, order, cuts) {
    const first = tools[0];
    if (!first) { keepPanel(this.layout, { open:false, expanded:false, workspace:undefined }); return; }
    keepPanel(this.layout, { open:true, tab:first.tab, bottom:first.bottom, height:first.height,
      workspace:{ tools, tiles, order, cuts } });
  }
  savePair(axis, first, ratio) { keepPanel(this.layout, { axis, first, ratio }); }

  get splitWidth() { return validId(this.layout) ? kept.get(this.layout)?.width : this.loose; }

  choose(width) {
    if (this.horizontal) { this.trayHeight = width; this.saveLayout(); return; }
    if (!validId(this.layout)) { this.loose = width; this.rememberWidth?.(); }
    else keepPanel(this.layout, { open: true, tab: this.savedTab, width });
  }

  /// The least and the most that the panel may take of the workspace. Where that is tight, both sides give.
  bounds() {
    if (this.horizontal) return [240, Math.floor(innerHeight * .62)];
    const room = this.space - this.gap;
    const min = Math.min(LEAST_PANEL, Math.floor(room / 2));
    return [min, Math.max(min, Math.floor(room - Math.min(LEAST_CHAT, room / 2)))];
  }

  clamp(width) {
    const [min, max] = this.bounds();
    return Math.round(Math.min(max, Math.max(min, width)));
  }

  /// Whether there is a split to move: measured, and the panel beside the conversation.
  get splits() { return Boolean(this.desk) && wide.matches && !this.expanded && this.space > 0; }

  /// Puts the split in place from what was last measured. It draws nothing and reads no layout.
  fit() {
    if (!this.desk || !wide.matches || !(this.space > 0)) return this.stopDrag();
    if (this.returnOwner && !this.horizontal) return; // the workspace owns the grid dividers
    const preferred = this.horizontal ? this.trayHeight ?? Math.min(520, innerHeight * .4)
      : this.splitWidth ?? Math.max(340, this.space * .46);
    this.width = this.clamp(this.drag?.width ?? preferred);
    if (this.horizontal) this.desk.style.setProperty('--tray', `${this.width}px`);
    else document.documentElement.style.setProperty("--panel-w", `${this.width}px`);
    const handle = this.resizeHandle;
    if (!handle) return;
    const [min, max] = this.bounds();
    handle.setAttribute('aria-orientation', this.horizontal ? 'horizontal' : 'vertical');
    handle.setAttribute("aria-valuemin", String(min));
    handle.setAttribute("aria-valuemax", String(max));
    handle.setAttribute("aria-valuenow", String(this.width));
    handle.setAttribute("aria-valuetext", `${this.width} pixels`);
  }

  /// Follows the workspace that is drawn now, or none.
  split(desk) {
    if (desk !== this.desk) {
      this.unsplit();
      if (!desk || typeof ResizeObserver !== "function") return;
      this.desk = desk;
      // The workspace changes with the window and with the navigation at the left.
      this.watch = new ResizeObserver(([entry]) => {
        this.space = this.returnOwner ? desk.clientWidth : entry.contentRect.width;
        this.gap = parseFloat(getComputedStyle(desk).columnGap) || 0;
        this.orient();
      });
      this.watch.observe(desk);
      this.onViewport = () => this.orient();
      addEventListener('resize', this.onViewport);
    }
    const handle = this.resizeHandle;
    if (!handle) return;
    // Set here: a redraw leaves them on the node, which its key keeps.
    handle.onpointerdown = (e) => this.startDrag(e);
    handle.ondblclick = () => this.setSplit(undefined);
    this.orient();
  }

  orient() {
    const handle = this.resizeHandle;
    if (!handle) return;
    // CSS also determines when a short or narrow viewport falls back to a side panel.
    const horizontal = this.tab === 'terminal' && this.bottom && getComputedStyle(handle).cursor === 'row-resize';
    if (!!this.horizontal !== !!horizontal) {
      this.stopDrag(true);
      this.horizontal = horizontal;
      this.desk.style.removeProperty('--tray');
    }
    this.fit();
  }

  unsplit() {
    this.stopDrag();
    if (!this.desk) return;
    this.watch.disconnect();
    removeEventListener('resize', this.onViewport);
    if (this.horizontal) this.desk.style?.removeProperty('--tray');
    this.desk = this.watch = null;
    this.space = 0;
    document.documentElement.style.removeProperty("--panel-w");
  }

  startDrag(e) {
    if (!this.splits || e.isPrimary === false || (e.pointerType === "mouse" && e.button !== 0)) return;
    this.stopDrag();
    e.preventDefault(); // the focus and the selection stay where they are
    const handle = e.currentTarget;
    const id = e.pointerId;
    const axis = this.horizontal ? 'clientY' : 'clientX';
    const from = e[axis] + this.width;
    const controller = new AbortController();
    const { signal } = controller;
    handle.setPointerCapture(id);
    this.drag = { id, handle, controller, width: this.width, moved: false };
    document.documentElement.dataset.panelResizing = this.horizontal ? 'row' : 'column';
    handle.addEventListener("pointermove", (ev) => {
      if (ev.pointerId !== id || !this.drag) return;
      const width = this.clamp(from - ev[axis]);
      if (width === this.drag.width) return;
      this.drag.width = width;
      this.drag.moved = true;
      this.fit();
      this.resized();
    }, { signal });
    for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) handle.addEventListener(name, (ev) => {
      if (ev.pointerId === id) this.stopDrag(name === "pointercancel");
    }, { signal });
    addEventListener("blur", () => this.stopDrag(), { signal });
  }

  /// A cancelled drag, or a press that did not move, keeps what was chosen before.
  stopDrag(cancel = false) {
    if (!this.drag) return;
    const { handle, id, controller, width, moved } = this.drag;
    this.drag = null;
    controller.abort();
    if (handle.hasPointerCapture(id)) handle.releasePointerCapture(id);
    delete document.documentElement.dataset.panelResizing;
    if (!moved) return;
    if (!cancel) return this.choose(width);
    this.fit();
    this.resized();
  }

  /// Takes a width at once, or the usual share again.
  setSplit(width) {
    this.stopDrag();
    this.choose(width);
    this.fit();
    this.resized();
  }

  splitKey(e) {
    if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing || !this.splits) return;
    const [min, max] = this.bounds();
    const by = e.shiftKey ? 48 : 16;
    const grow = this.horizontal ? 'ArrowUp' : 'ArrowLeft';
    const shrink = this.horizontal ? 'ArrowDown' : 'ArrowRight';
    const next = { [grow]: this.width + by, [shrink]: this.width - by, Home: min, End: max }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    this.setSplit(this.clamp(next));
  }

  /// Escape leaves the innermost layer before closing the panel and its previews.
  back() {
    if (this.run) this.look(null);
    else if (this.expanded) {
      this.expanded = false;
      this.saveLayout();
      this.draw();
    } else { this.close(true); this.draw(); }
  }

  agentDraft(prompt) {
    if (!this.compose(prompt)) return false;
    this.revealDraft();
    return true;
  }

  revealDraft() {
    this.expanded = false;
    if (this.returnOwner) this.returnOwner();
    else if (this.covers) this.close();
    this.draw();
  }

  /// Reads a run here and not instead of the conversation. Null goes back to the list.
  look(id, tab) {
    if (this.run?.id !== id) {
      this.run?.view.close();
      this.left = this.run?.id;
      const here = s => {
        if (this.showChat) return this.showChat(s);
        if (this.session !== s.id) return false;
        this.revealDraft();
        return true;
      };
      this.run = id ? { id, view: runView(id, tab, this.draw, here) } : null;
    } else this.run?.view.tab(tab);
    clearTimeout(this.timer);
    this.draw();
    this.run?.view.placed();
    this.schedule();
  }

  /// A press on a run or on a part of it.
  follow(e) {
    const link = e.target.closest?.("a");
    const [, id, tab] = /^#\/run\/([^/]+)(?:\/(\w+))?$/.exec(link?.getAttribute("href") ?? "") ?? [];
    if (!id || e.ctrlKey || e.metaKey || e.shiftKey || e.button) return;
    e.preventDefault();
    const panel = link.closest?.(".console-body");
    if (!this.run && panel) this.returnPoint = { key: link.dataset.key, top: link.getBoundingClientRect().top - panel.getBoundingClientRect().top };
    this.look(decodeURIComponent(id), tab);
  }

  event(name, e) { this.run?.view.event(name, e); }

  /// Whether it is over the conversation and not beside it.
  get covers() { return this.open && (this.returnOwner ? this.body?.closest('.split-tool')?.offsetWidth > 0 && !this.desk?.querySelector('.talk')?.offsetWidth : !wide.matches); }

  seen() {
    if (!visible()) {
      this.previewScreen?.(null);
      clearTimeout(this.timer);
      this.idle = 0;
      this.clip = this.wheel = null;
      // What was typed before leaving, such as the Enter of a command, is still sent. A paste that
      // waits is not, nor what was typed after it.
      this.unsent = Boolean(this.insert);
      if (this.insert) { this.keys = this.keys.slice(0, this.insert.at); this.insert = null; }
      if (!this.pane || this.error || this.past) this.keys = "";
      if (this.keys) { this.leaving = Date.now() + 3000; this.schedule(); }
      this.chooseFirst = false;
      if (this.past) { this.past = null; this.draw(); }
    }
    else {
      if (this.unsent || (!this.awake && this.keys)) {
        this.unsent = false;
        this.notSent();
      }
      this.leaving = 0;
      if (this.tab !== "terminal" || !this.error || this.passing) this.read();
    }
  }

  /// A message of the box that the terminal did not take for sure is its draft again.
  giveBack() {
    if (this.message) this.returned?.(this.message);
    this.message = null;
  }

  notSent() {
    this.keys = ""; this.insert = null;
    this.giveBack();
    this.pasteHint(tr("Your last input was not sent before you left.", "나가기 전 마지막 입력은 전송되지 않았습니다."));
  }

  /// Seen, or left so lately that typed keys may still go. The other clock stops while a computer sleeps.
  get awake() { return this.leaving ? Date.now() < this.leaving : visible(); }

  /// The next look, if there is something to look at. A failure ends it until the user asks.
  schedule(answered = false) {
    clearTimeout(this.timer);
    if (!this.open || !this.awake || this.flight || (this.leaving && !this.keys)) return;
    if (this.tab !== "terminal") {
      if (this.run) this.timer = setTimeout(() => this.read(), EVERY);
    } else if (this.error && this.passing) {
      this.timer = setTimeout(() => this.read(), EVERY);
    } else if (this.pane && this.allowed && !this.error && !this.past) {
      // One early look for a write whose frame preceded its echo. No fast loop on streaming output.
      const delay = this.keys || this.insert ? Math.max(answered ? 0 : 8, this.wrote + GAP - performance.now())
        : this.size ? GAP : this.wheel ? (this.frame?.mouse ? 30 : 90)
        : this.idle === -2 ? 10 : this.idle === -1 ? 150 : Math.min(1500, 85 * (1 + this.idle));
      this.timer = setTimeout(() => this.read(), delay);
    }
  }

  /// One request at a time. `send` is called when its turn has come.
  async request(send, took, failed) {
    const { epoch, tab } = this;
    if (this.flight) await this.flight;
    if (epoch !== this.epoch || this.flight || tab !== this.tab || !this.awake) return;
    clearTimeout(this.timer);
    this.flight = send().then((value) => [value], (error) => [null, error]);
    const [value, error] = await this.flight;
    this.flight = null;
    if (epoch === this.epoch) {
      if (error) failed(error);
      else if (value) took(value);
    }
    this.schedule(true);
  }

  /// The terminal owns its DOM, including the IME textarea. Morph leaves this slot alone.
  drawn(main) {
    const host = this.open && main.querySelector(".with-console");
    this.resizeHandle = host && host.querySelector('.split-resize');
    this.split(host && (host.closest('.with-splits') ?? host));
    const panel = this.open && main.querySelector(".console-body");
    this.body = panel;
    const cliSlot = panel && panel.querySelector('[data-slot="cli"]');
    if (cliSlot && this.allowed && this.id) {
      const tab = this.tab;
      this.cli ??= appPane(this.id, tab, this.app === 'new' || isReference(this.app) ? this.app : null, () => this.open && this.allowed && this.tab === tab, this);
      if (cliSlot.firstChild !== this.cli.node) cliSlot.replaceChildren(this.cli.node);
      this.cli.sync();
    }
    const boardSlot = panel && panel.querySelector('[data-slot="board"]');
    if (boardSlot && this.allowed && this.id) {
      if (!this.boardView || this.boardView.project !== this.id) {
        this.boardView?.close();
        this.boardView = {
          project: this.id,
          ...createBoardView(this.id, () => this.open && this.allowed && this.tab === "board", this.compose),
        };
      }
      if (boardSlot.firstChild !== this.boardView.node) boardSlot.replaceChildren(this.boardView.node);
    } else if (this.boardView) {
      this.boardView.close();
      this.boardView = null;
    }
    const inspectionSlot = panel && panel.querySelector('[data-slot="inspection"]');
    if (inspectionSlot) {
      const tab = this.tab;
      if (!this.inspections.has(tab)) {
        const view = inspection(this.id, tab, tab === "review" && this.checkpoint,
          () => this.open && this.allowed && this.inspections.get(tab) === view,
          this.edit, this.compose, this.handoff);
        this.inspections.set(tab, view);
      }
      const view = this.inspections.get(tab);
      if (inspectionSlot.firstChild !== view) inspectionSlot.replaceChildren(view);
    }
    if (panel && this.restoreTop != null && !this.run) { panel.scrollTop = this.restoreTop; this.restoreTop = null; }
    if (panel && this.run) this.run.view.drawn(panel);
    const team = panel && this.tab === "agents" && !this.run && panel.querySelector(".swarm-team");
    if (team && team.value !== this.team) team.value = this.team;
    if (panel) {
      const search = panel.querySelector(".agent-search");
      if (search && search.value !== this.query) search.value = this.query;
      panel.onscroll = this.tab === "agents" && !this.run ? () => {
        if (panel.scrollTop > 0 && panel.scrollHeight - panel.scrollTop - panel.clientHeight < 220) this.moreAgents?.();
      } : null;
    }
    if (panel && this.tab === "viewer") {
      const slot = panel.querySelector('[data-slot="report"]');
      if (slot && slot.firstChild !== this.selected.page) {
        slot.replaceChildren(this.selected.page);
        this.revealDoc = this.selected;
        this.selected.page.scrollTop = this.selected.top ?? 0;
      }
      if (this.revealDoc) {
        const tab = panel.querySelector('.documents')?.children[this.reports.indexOf(this.revealDoc)];
        tab?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        this.revealDoc = null;
      }
      this.jump(this.selected);
    }
    // Returning before the detail heading loaded still needs to restore the source card.
    if (panel && (this.placed !== this.run || (!this.run && this.tab === "agents" && this.returnPoint))) {
      // The focus goes along: to what was opened, or back to where it was opened from.
      const point = !this.run && this.tab === "agents" && this.returnPoint;
      const at = this.run ? panel.querySelector("h1") : this.tab === "agents" && this.left
        ? [...panel.querySelectorAll("a[data-key]")].find((a) => a.dataset.key === (point?.key ?? this.left)) : null;
      if (at || !this.run) this.placed = this.run;
      if (this.run) panel.scrollTo(0, 0);
      else {
        this.returnPoint = null;
        if (at && point) panel.scrollTop += at.getBoundingClientRect().top - panel.getBoundingClientRect().top - point.top;
        else if (point) panel.querySelector(".agent-search")?.focus();
      }
      at?.focus({ preventScroll: Boolean(this.run || point) });
    }
    const pending = this.searchKey;
    this.searchKey = null;
    if (pending && panel && pending.field === document.activeElement && pending.field.value === this.query && pending.query === this.query && panel.contains(pending.field)) {
      const first = panel.querySelector(".swarm a.row, .agent-timeline a, .team-tree a");
      if (pending.key === "Enter") first?.click(); else first?.focus();
    }
    if (!this.open || this.tab !== "terminal" || !this.allowed || !this.id) return;
    if (this.past?.text !== undefined) {
      const el = panel?.querySelector('[data-slot="history"]');
      if (el && this.past.el !== el) {
        this.past.el = el;
        el.textContent = this.past.text;
        el.focus({ preventScroll: true });
        const bottom = el.scrollHeight - el.clientHeight;
        el.scrollTop = Math.max(0, bottom - this.past.lines * parseFloat(getComputedStyle(el).lineHeight));
        el.onscroll = () => {
          if (el === this.past?.el && el.scrollTop > 0 && el.scrollTop + el.clientHeight >= el.scrollHeight - 1) this.resume();
        };
      }
    }
    if (this.focusLive) {
      this.focusLive = false;
      if (visible()) this.display?.focus();
    }
    if (this.slot) return;
    if (!this.pane) {
      if (!this.program && !this.shells && !this.busy && !this.error && visible()) this.shell();
      return;
    }
    main.querySelector('.shell-tab:has([aria-pressed="true"])')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    const slot = main.querySelector('[data-slot="pty"]');
    if (!slot) return;
    this.slot = slot;
    if (!this.frame) this.read(); // Fetch the first screen while the emulator loads.
    import("./terminal.js").then(({ mount }) => {
      if (slot !== this.slot || !slot.isConnected) return;
      this.display = mount(slot, (data, paste) => this.type(data, paste), (cols, rows) => {
        this.fits = { cols, rows };
        if (this.frame?.cols === cols && this.frame?.rows === rows && !this.flight) { this.size = null; return; }
        this.size = this.fits;
        this.schedule();
      }, (message) => this.pasteHint(message), (lines, x, y) => this.scroll(lines, x, y));
      if (this.frame) this.display.paint(this.frame);
      if (!this.passive && !elsewhere) this.display.focus();
    }).catch(() => { if (slot === this.slot) this.warn(tr("Could not load the terminal. Reload the page.", "터미널을 불러오지 못했습니다. 페이지를 새로고침하세요.")); });
  }

  // The live screen is a snapshot, not an append-only stream. Read tmux history only on demand.
  async scroll(lines, x, y) {
    if (!this.frame || this.error || this.busy || !this.allowed || !visible() || this.tab !== "terminal") return;
    if (this.frame.mouse || this.frame.alternate) {
      // Batch trackpad bursts without resetting the timer for every pixel.
      const pending = this.wheel?.lines ?? 0;
      const total = Math.max(-12, Math.min(12, pending + lines));
      this.wheel = total ? { lines: total, x, y } : null;
      if (!pending) this.schedule();
      return;
    }
    if (lines >= 0 || this.past || this.keys || this.insert || this.clip) return;
    const pane = this.pane;
    const past = { lines: -lines };
    this.past = past;
    this.draw();
    await this.request(async () => {
      if (this.past !== past || this.error) return;
      const reply = await this.say({ action: "history", pane });
      if (reply?.result !== "ok" || reply.pane !== pane || typeof reply.history !== "string" || reply.history.length > 1048576) throw new Error("Invalid shell history");
      return reply;
    }, (r) => { past.text = r.history; }, (e) => {
      if (this.past === past) this.pasteHint(tr(`Could not read earlier output: ${e.message}.`, `이전 출력을 읽지 못했습니다: ${e.message}.`));
    });
    if (this.past !== past) return;
    if (past.text === undefined) this.past = null;
    this.draw();
    this.schedule();
  }

  resume() {
    this.past = null;
    this.focusLive = true; // Only after the next draw removes inert from the terminal.
    this.draw();
    this.read();
  }

  pasteHint(message) {
    this.clip = null;
    this.hint = message;
    this.draw();
  }

  async paste() {
    if (!this.display || this.clip || this.error || this.past || !visible()) return;
    this.display.focus();
    const ticket = this.clip = {};
    let text;
    try { text = await navigator.clipboard.readText(); } catch { /* native paste still works */ }
    // Typing, hiding, switching programs or losing access cancels a pending permission prompt.
    if (ticket !== this.clip) return;
    this.clip = null;
    if (!visible() || !this.slot.contains(document.activeElement)) return;
    if (text === undefined) this.pasteHint(tr("Clipboard unavailable. Use Ctrl+V, ⌘V or your device’s Paste command.", "클립보드를 읽을 수 없습니다. Ctrl+V, ⌘V 또는 기기의 붙여넣기를 사용하세요."));
    else this.display.paste(text);
  }

  warn(message) {
    this.previewScreen?.(null);
    this.insert = this.clip = this.hint = this.wheel = this.past = null;
    this.error = message;
    this.passing = false;
    this.keys = "";
    clearTimeout(this.timer);
    this.giveBack();
    this.draw();
  }

  type(data, paste = false) {
    if (!data || !this.pane || this.error || this.busy || this.past || !this.allowed || !visible() || this.tab !== "terminal") return;
    this.clip = null;
    const empty = !this.keys && !this.insert;
    if (paste) {
      if (this.insert) return this.pasteHint(tr("A paste is pending. Nothing else pasted.", "먼저 붙여넣은 내용을 보내는 중입니다. 새로 붙여넣지 않았습니다."));
      if (bytes.encode(data).length > MESSAGE) return this.pasteHint(tr(`Paste up to ${MESSAGE / 1024} KiB. Nothing pasted.`, `최대 ${MESSAGE / 1024} KiB까지 붙여넣을 수 있습니다. 붙여넣지 않았습니다.`));
      // One paste is one write, between keys typed before and after it. Never append Enter.
      this.insert = { data, at: this.keys.length };
    } else {
      if (data.length > 4096 || data.includes("\0") || bytes.encode(this.keys + data).length > 4096)
        return this.warn(tr("Input too long or invalid. Unsent keys were discarded.", "입력이 너무 길거나 올바르지 않습니다. 보내지 않은 입력은 버렸습니다."));
      this.keys += data;
    }
    if (this.hint) this.pasteHint(null);
    // The device that types has the size, when another one took it meanwhile.
    if (this.fits && this.frame && (this.frame.cols !== this.fits.cols || this.frame.rows !== this.fits.rows)) this.size = this.fits;
    this.typed = Date.now();
    this.idle = 0;
    if (empty) this.schedule();
    return true;
  }

  read(acknowledged = false) {
    if (!this.open || this.flight || this.busy || !this.awake) return;
    if (this.tab !== "terminal") {
      if (this.run && live(use(`/runs/${encodeURIComponent(this.run.id)}`).data?.run ?? {})) this.run.view.event("output", { id: this.run.id });
      return this.schedule();
    }
    // Only the explicit retry may clear an uncertain input or sequence warning.
    if (!this.pane || !this.allowed || this.past || (this.error && !acknowledged && !this.passing)) return;
    // No answer takes this long: the computer slept, and a command of before must not run now.
    if ((this.keys || this.insert) && Date.now() - this.typed > 30_000) this.notSent();
    const current = this.shells.find((s) => s.pane === this.pane);
    const { pane, seq } = current;
    let value = { action: "view", pane };
    // A drag gives size after size: keys that wait take every other turn.
    if (!this.error && this.size && !((this.keys || this.insert) && this.sized)) {
      value = { action: "resize", pane, ...this.size };
      this.size = null;
    } else if (!this.error && this.insert?.at === 0) {
      value = { action: "paste", pane, seq, data: this.insert.data };
      this.insert = null;
    } else if (!this.error && this.keys) {
      // The PTY may flush the rest of the write after an interrupt. Keep later keys separate.
      const end = Math.min(this.keys.indexOf("\x03") + 1 || this.keys.length, this.insert?.at ?? this.keys.length);
      if (this.insert) this.insert.at -= end;
      value = { action: "type", pane, seq, data: this.keys.slice(0, end) };
      this.keys = this.keys.slice(end); // consumed even if the response never comes
    } else if (!this.error && this.wheel) {
      if (this.frame?.mouse || this.frame?.alternate) value = { action: "scroll", pane, seq, ...this.wheel };
      this.wheel = null;
    }
    const sizing = value.action === "resize", writing = !sizing && value.action !== "view";
    if (writing || sizing) {
      this.wrote = performance.now();
      this.sized = sizing;
    }
    const retry = this.error;
    // The number of a write is kept also when another shell was chosen before its answer: this one is closed by it.
    return this.request(() => this.say(value).then((reply) => { if (writing && reply.seq === seq + 1) current.seq = reply.seq; return reply; }), (reply) => {
      if (!validFrame(reply) || reply.program !== (this.program ?? 'shell')) return this.warn(tr("Invalid terminal frame.", "터미널 화면 데이터가 올바르지 않습니다."));
      this.missed = 0;
      // A look shows what another device did there. Only a write must be the next one.
      if (writing && reply.seq !== seq + 1) return this.warn(tr("The terminal changed elsewhere. Check it before typing.", "다른 곳에서 터미널이 바뀌었습니다. 입력하기 전에 확인하세요."));
      current.seq = reply.seq;
      // One of the box that arrived is not given back to it.
      if (writing && this.message && value.data?.includes(this.message)) this.message = null;
      if (this.tab !== "terminal" || !visible()) return;
      this.frame = reply;
      const changed = this.display?.paint(reply);
      if (changed) this.previewScreen?.(reply);
      // Borrow time from the next look rather than adding a polling burst after every key.
      if (writing) this.idle = changed ? 0 : -2;
      else if (this.idle === -2) this.idle = -1;
      else this.idle = changed ? 0 : Math.min(17, Math.max(1, this.idle + 1));
      if (value.data?.endsWith("\x03")) this.wrote = performance.now(); // keep the next keys clear of the interrupt
      if (retry) { this.error = null; this.draw(); if (acknowledged) this.display?.focus(); }
    }, (e) => {
      if (e.status === 404) {
        this.giveBack();
        this.forget(); // Refresh the live shell list, never replace an exited process automatically.
        if (this.program) refresh('/overview');
        this.hint = tr("That terminal has ended.", "터미널이 종료되었습니다.");
        this.draw();
      } else if (e.status === 403) {
        this.forget();
        this.warn(tr("Terminal access is no longer available.", "터미널 권한이 더 이상 없습니다."));
      }
      // By these two the server says that nothing of it was sent. What waited behind it goes
      // neither: an Enter without its message would answer whatever the screen asks.
      else if ((writing || sizing) && e.kind === 'busy' && !(this.insert && value.action === 'paste')) {
        if (value.action === 'paste') this.insert = { data:value.data, at:0 };
        else if (value.action === 'type') { this.keys = value.data + this.keys; if (this.insert) this.insert.at += value.data.length; }
        else if (sizing) this.size ??= { cols:value.cols, rows:value.rows };
        this.idle = 1;
      } else if (e.kind === 'moved') {
        const lost = [value.data, this.insert?.data, this.keys].filter(Boolean).join('');
        this.keys = ''; this.insert = null;
        if (!lost) return;
        this.giveBack();
        // The words of several lines went before their Enter.
        this.pasteHint(lost === '\r' ? tr("Another device typed here first, so Enter was not sent. Check the screen.", "다른 기기에서 먼저 입력해 Enter는 보내지 않았습니다. 화면을 확인하세요.")
          : tr("Another device typed here first, so your input was not sent.", "다른 기기에서 먼저 입력해 이 입력은 보내지 않았습니다."));
      }
      // A look that failed leaves nothing uncertain: the next one settles it.
      else if (!writing && (!retry || this.passing)) {
        this.missed = (this.missed ?? 0) + 1;
        if (this.missed === 1) this.idle = 6;
        else if (!retry) { this.warn(`${e.message}. ${this.keys || this.insert ? tr("Unsent input was discarded. ", "보내지 않은 입력은 버렸습니다. ") : ""}${tr("The screen is read again every few seconds.", "몇 초마다 화면을 다시 읽습니다.")}`); this.passing = true; }
      } else this.warn(`${e.message}. ${writing ? tr("Input may or may not have reached the terminal. ", "입력이 터미널에 전달됐는지 알 수 없습니다. ") : ""}${tr("Check the screen before continuing.", "계속하기 전에 화면을 확인하세요.")}`);
    });
  }

  async say(value) {
    const path = `/projects/${encodeURIComponent(this.id)}/terminal`;
    const reply = value.check_plan ? await act(path, value) : await post(path, value, { "X-OMS-Act": "1" });
    if (value.action === "history") return reply;
    if (value.action === "shells") {
      const rows = reply?.shells;
      if (reply?.result !== "ok" || !Array.isArray(rows) || rows.length > MAX_SHELLS || !rows.every((r, i) =>
        Number.isInteger(r?.slot) && r.slot > (rows[i - 1]?.slot ?? 0) && r.slot <= MAX_SHELLS && /^[a-f0-9]{32}$/.test(r.pane))) throw new Error("Invalid shell list");
      return rows;
    }
    if (value.action === "close") {
      if (reply?.result !== "closed" || reply.pane !== value.pane) throw new Error("Invalid close response");
      return reply;
    }
    if (!reply || reply.result !== "ok" || reply.program !== (this.program ?? 'shell') || typeof reply.pane !== "string" || typeof reply.screen !== "string" || !Number.isSafeInteger(reply.seq)
        || (value.pane && value.pane !== reply.pane)) throw new Error(tr("the answer of the server cannot be read", "서버 응답을 읽을 수 없습니다"));
    return reply;
  }

  // Save on successful attachment. A reload can cancel requests before pagehide fires.
  rememberShell() {
    const s = this.shellOwner;
    if (!s || !this.allowed || !this.open || !this.pane || this.error || !s.boot || s.twice || this.id !== s.project_id) return;
    returningShells.delete(this.returnKey);
    returningShells.set(this.returnKey, { project: this.id, boot: s.boot, prefix: this.pane.slice(0, 24) });
    if (returningShells.size > MOST) returningShells.delete(returningShells.keys().next().value);
    saveShells();
  }

  forgetShell() {
    if (this.returnKey && returningShells.delete(this.returnKey)) saveShells();
  }

  returningShell(s, restore) {
    this.shellOwner = s;
    this.returnKey = this.detached ? `${s.id}:terminal:${this.detached}` : s.id;
    const saved = returningShells.get(this.returnKey);
    this.restoringShell = restore && (reloaded || !!this.detached);
    if (restore && saved && !s.twice && saved.project === s.project_id && saved.boot === s.boot) this.reconnect = saved.prefix;
    else this.forgetShell();
  }

  visibleShells() {
    return (this.shells ?? []).filter(row => !this.separate?.(row));
  }

  firstShell() {
    const first = this.visibleShells()[0];
    if (!first && (this.detached || this.shells?.length)) return;
    return this.shell(first?.slot ?? 1, first?.pane);
  }

  /// Close only the pane on the clicked tab. Never infer a replacement from its slot.
  async closeShell(target) {
    if (!this.allowed || !this.open || this.tab !== "terminal" || !visible() || this.busy || this.error || !this.shells?.includes(target) || !Number.isSafeInteger(target.seq)) return;
    this.busy = true;
    const { epoch } = this;
    const active = this.pane === target.pane;
    const closing = !active && document.activeElement?.closest(".close-shell");
    if (active) { this.clip = this.insert = null; this.keys = ""; }
    this.draw();
    let closed = false;
    await this.request(() => {
      if (this.error) return Promise.resolve();
      return this.say({ action: "close", pane: target.pane, seq: target.seq });
    }, () => { closed = true; }, (e) => {
      if (e.status === 404) closed = true;
      else this.warn(tr(`Could not confirm terminal closure: ${e.message}. Check the terminal before trying again.`, `터미널 종료를 확인하지 못했습니다: ${e.message}. 다시 시도하기 전에 터미널을 확인하세요.`));
    });
    if (epoch !== this.epoch) return;
    this.busy = false;
    if (closed) {
      refresh('/overview');
      const index = this.visibleShells().indexOf(target);
      this.shells.splice(this.shells.indexOf(target), 1);
      const left = this.visibleShells();
      if (this.detached) this.endedTerminal?.(target);
      if (active) { this.forgetShell(); this.forget(this.shells); }
      if (!left.length && this.tab === "terminal") {
        if (this.reports.length) return this.show("viewer");
        this.close(true);
      } else if (active && this.tab === "terminal" && visible()) {
        const next = left[index] ?? left[index - 1];
        return this.shell(next.slot, next.pane);
      } else if (closing && this.tab === "terminal" && visible() &&
          (document.activeElement === closing || document.activeElement === document.body)) {
        // Restore the tab stop, not terminal input. Respect focus moved during the request.
        this.draw(true);
        document.querySelector('.console .shell-tab [aria-pressed="true"]')?.focus();
        return;
      }
    }
    this.draw();
  }

  /// Without a list, the first shell means discover, then attach or open once.
  async shell(slot, pane, passive = false) {
    if (!this.allowed || !this.open || !this.id || this.tab !== "terminal" || !visible()) return;
    if (this.detached && slot && (!pane || slot !== this.detached)) return;
    const discover = slot === 1 && !this.shells;
    if (this.busy) {
      if (discover && !this.chooseFirst) {
        this.chooseFirst = true;
        this.draw();
      }
      return;
    }
    if (pane && pane === this.pane && !this.error) return this.display?.focus();
    if (slot && !passive) this.forgetShell();
    const reconnect = this.reconnect, restoring = this.restoringShell;
    this.restoringShell = false;
    const hint = slot ? null : this.hint; // a new list does not take away why it is asked for
    this.forget(this.shells);
    this.hint = hint;
    this.passive = passive;
    if (discover) {
      this.chooseFirst = true;
      slot = undefined;
    }
    const epoch = this.epoch;
    this.busy = true;
    this.draw();
    const value = !slot ? { action: "shells" } : pane ? { action: "view", pane } : { action: "open", program: "shell", slot };
    await this.request(() => this.say(value), (reply) => {
      if (!slot) {
        this.shells = this.detached ? reply.filter(s => s.slot === this.detached && reconnect && s.pane.startsWith(reconnect)) : reply;
        return;
      }
      if (pane && !validFrame(reply)) return this.warn(tr("Invalid terminal frame.", "터미널 화면 데이터가 올바르지 않습니다."));
      if (!pane) {
        this.shells = [...(this.shells ?? []), { slot, pane: reply.pane }].sort((a, b) => a.slot - b.slot);
        refresh('/overview');
      }
      this.pane = reply.pane;
      this.shells.find((s) => s.pane === this.pane).seq = reply.seq;
      if (pane) this.frame = reply;
      this.rememberShell();
    }, (e) => {
      if (e.status === 404 && pane) this.forget();
      else { this.shells = null; this.warn(tr(`Could not access terminals: ${e.message}.`, `터미널에 접근하지 못했습니다: ${e.message}.`)); }
    });
    if (epoch === this.epoch) {
      this.busy = false;
      const connect = !slot && this.chooseFirst && this.shells;
      this.chooseFirst = false;
      if (connect) return this.firstShell();
      if (!slot && (restoring || this.detached) && this.shells?.length === 0 && this.dismissEmpty) return this.dismissEmpty();
      const matches = !slot && reconnect && this.visibleShells().filter(s => s.pane.startsWith(reconnect));
      if (matches?.length === 1) return this.shell(matches[0].slot, matches[0].pane, true);
      if (reconnect && this.shells) this.forgetShell();
    }
    this.draw();
  }

  /// `allowed` is whether this login may use a terminal.
  get follows() { return !this.pinned && !this.run && ["agents", "board", "project"].includes(this.tab); }

  contextBar() {
    if (!this.owner) return null;
    const action = (key, label, glyph, click, pressed) => h("button", { type: "button", "data-action": key, title: label, "aria-label": label,
      "aria-pressed": pressed == null ? null : String(pressed), onclick: click }, icon(glyph));
    const actions = [
      this.returnOwner && ["agents", "board", "project"].includes(this.tab) && !this.run && action("pin", this.pinned ? tr("Follow selection", "선택 따라가기") : tr("Pin session", "세션 고정"), "pin", () => {
        this.pinned = !this.pinned;
        this.rememberWidth?.();
        if (!this.pinned) this.followSelection();
        this.draw();
      }, !!this.pinned),
      this.allowed && this.id && this.edit && (!this.returnOwner || this.tab === 'project') && [action("files", tr("Project files"), "file", () => this.openTool ? this.openTool('files') : this.show('files')),
        action("review", tr("Review project changes", "프로젝트 변경 검토"), "branch", () => this.openTool ? this.openTool('review') : this.show('review'))],
      !this.returnOwner && this.layouts && action("layouts", tr("Layouts", "레이아웃"), "sessions", this.layouts)].flat().filter(Boolean);
    return (this.returnOwner || actions.length > 0) && h("div.panel-context", null,
      this.returnOwner && h('button.panel-owner', { title:this.owner, onclick:this.returnOwner },
        h('strong', null, cliNames.get(this.tab) ?? tr(({ agents:'Agents', board:'Board', project:'Project', terminal:'Terminal', files:'Project files', review:'Review', viewer:'Viewer' })[this.tab])),
        h('span', null, this.owner)), actions);
  }

  render(allowed, session, active) {
    if (session !== this.teamSession) {
      this.teamSession = session;
      this.resetAgents();
    }
    if (Boolean(allowed) !== this.allowed) {
      // On reload the conversation can arrive before /overview grants access.
      // Keep only its pending prefix, never a frame, pane or keys, across that grant.
      const pending = allowed && this.restoringShell && this.shellOwner?.id === session ? this.reconnect : null;
      if (!allowed) this.autoDocs = false;
      this.allowed = Boolean(allowed);
      this.inspections.clear();
      this.boardView?.close(); this.boardView = null;
      this.clearReports();
      this.forget();
      this.reconnect = pending;
    }
    if (!this.open) return null;
    const terminal = this.tab === "terminal";
    const boardTab = this.tab === "board";
    const cli = cliNames.has(this.tab);
    const inspect = this.tab === "files" || this.tab === "review";
    const expand = this.expanded ? tr("Restore", "원래 크기") : tr("Expand", "확대");
    const id = `session-tools-${session}${this.returnOwner ? '-' + this.tab : ''}${this.detached ? '-' + this.detached : ''}`;
    return h("div.console", { class: `${terminal ? "shell-panel" : ""}${terminal && this.bottom ? " below" : ""}${this.expanded ? " expanded" : ""}`,
      id, role: "complementary", "aria-label": this.returnOwner ? this.owner : tr('Session tools', '세션 도구'), "data-key": "console" },
      !(cli && this.allowed && this.id) && h("div.console-head", null, terminal ? this.shellBar(id) : this.returnOwner ? this.contextBar() : this.tabs(active),
        h("button.expand", { type: "button", draggable: this.returnOwner ? 'true' : null, title: expand, "aria-label": expand, onclick: () => {
          this.stopDrag(); this.expanded = !this.expanded; this.saveLayout(); this.draw(); this.display?.focus();
        } }, icon(this.expanded ? "restore" : "expand")),
        h("button.dismiss", { type: "button", title: tr("Close"), "aria-label": tr("Close"), onclick: () => { this.close(true); this.draw(); } }, icon("close"))),
      !terminal && !cli && !this.returnOwner && this.contextBar(),
      h("div.console-body", { "data-key": `${this.tab} ${this.run?.id ?? ""}` }, inspect || cli || boardTab ? this.allowed && this.id ? h("div", { class: boardTab ? "board-slot" : null, "data-slot": cli ? "cli" : boardTab ? "board" : "inspection" }) : note("warn", tr(boardTab ? "Project and terminal access required" : "Terminal access required", boardTab ? "프로젝트와 터미널 권한 필요" : "터미널 권한 필요")) : this[this.tab](session)),
      h("div.split-resize", { "data-key": "split-resize", role: "separator", tabindex: "0", "aria-orientation": "vertical",
        "aria-label": tr("Resize session tools", "세션 도구 크기 조절"), "aria-controls": id,
        title: tr("Drag or use arrow keys to resize, double-click to reset", "드래그 또는 방향키로 조절 · 더블클릭으로 초기화"), onkeydown: (e) => this.splitKey(e) }));
  }

  /// The ways into the panel: in the head of the conversation, and in its own while it is open.
  tabs(active, show = (tab) => this.show(tab)) {
    const tabs = this.reports.length ? [...TABS, ["viewer", "Viewer", "file"]] : TABS;
    const section = ["files", "review"].includes(this.tab) ? "project" : this.tab;
    return h("div.choice.ways", { class: this.reports.length ? "with-viewer" : null, role: "group", "aria-label": tr("Panel", "도구 선택"), onkeydown: tabKeys }, tabs.map(([tab, label, sign]) => [tab, tr(label), sign]).map(([tab, text, sign]) =>
      h("button", { type: "button", "data-tab": tab, title: tab === "terminal" ? tr("Open terminal · Ctrl + ` · full access as your user on this computer", "터미널 열기 · Ctrl + ` · 이 컴퓨터에서 사용자와 같은 권한") : text,
        "aria-keyshortcuts": tab === "terminal" ? "Control+`" : null,
        "aria-description": tab === "terminal" ? terminalNote() : null,
        "aria-label": tab === "agents" && active ? tr(`${text}, at work`, `${text}, 작업 중`) : text, "aria-pressed": String(this.open && tab === section),
        onclick: () => show(tab) }, icon(sign ?? tab), h("span", null, text), tab === "agents" && active && h("i.signal"))));
  }

  // Drop all document DOM and any responses still in flight.
  clearReports() {
    if (this.tab === "viewer") this.tab = this.previous;
    this.reports = [];
    this.revealDoc = this.dragDoc = this.selected = this.notice = null;
  }

  async saveReport(file) {
    if (this.saving) return;
    const scope = this.reports;
    this.saving = true;
    this.notice = null;
    this.draw();
    try {
      if (!this.allowed || !this.id) throw Error(tr("Downloads require terminal access for this login.", "이 로그인은 터미널 권한이 있어야 내려받을 수 있습니다."));
      const data = await download(file.id);
      if (!this.allowed || scope !== this.reports) return;
      const url = URL.createObjectURL(data);
      try { h("a", { href: url, download: file.name }).click(); }
      finally { setTimeout(() => URL.revokeObjectURL(url), 1000); }
    } catch (error) {
      if (scope === this.reports) this.notice = tr(`Download failed: ${error.message}`, `다운로드 실패: ${error.message}`);
    } finally { this.saving = false; this.draw(); }
  }

  jump(doc) {
    if (!doc?.anchor || !doc.page.isConnected || !doc.page.querySelector(".report")) return;
    const slug = (s) => s.toLowerCase().trim().replace(/[^\p{L}\p{N}\p{M}_\s-]/gu, "").replace(/\s+/g, "-");
    const heading = [...doc.page.querySelectorAll("h1,h2,h3,h4,h5,h6")].find((el) => slug(el.textContent) === doc.anchor);
    doc.anchor = null;
    if (heading) doc.page.scrollTop += heading.getBoundingClientRect().top - doc.page.getBoundingClientRect().top - 12;
    doc.top = doc.page.scrollTop;
  }

  async preview(file) {
    const warn = (message) => { this.notice = message; this.draw(); };
    this.notice = null;
    if (file.kind !== "picture" && (!this.allowed || !this.id)) return warn(tr("Viewing reports requires terminal access for this login.", "이 로그인은 터미널 권한이 있어야 보고서를 볼 수 있습니다."));
    let doc = this.reports.find((r) => r.id === file.id);
    if (!doc) {
      if (this.reports.length >= 6 || this.pending >= 6) return warn(tr("Close a report or wait for one to finish loading.", "보고서를 하나 닫거나 불러오기가 끝날 때까지 기다리세요."));
      doc = { id: file.id, name: file.name, markdown: file.kind === "markdown", top: file.top, page: h("article.document", { tabindex: "0", "aria-label": file.name }) };
      doc.page.onscroll = () => { if (doc.page.isConnected) doc.top = doc.page.scrollTop; };
      doc.pinned = doc.markdown && file.pinned === true;
      this.reports.push(doc);
    }
    doc.anchor = file.anchor;
    this.selected = doc;
    this.show("viewer");
    if (file.kind === "picture") {
      const url = mediaURL(file);
      if (doc.url === url) return;
      doc.url = url;
      doc.top = doc.page.scrollTop = 0;
      const img = h("img.artifact-image", { src: url, alt: file.name });
      doc.page.replaceChildren(h("a.save-file", { href: url, download: file.name }, tr("Download", "다운로드")),
        pictureLink(url, file.name, img), orWhy(img));
      return;
    }
    if (doc.page.firstChild) {
      if (doc.anchor) doc.rendered?.();
      return this.jump(doc);
    }
    const save = button(tr('Download', '다운로드'), () => this.saveReport(file));
    if (file.kind === 'archive') {
      doc.page.replaceChildren(note('quiet', tr('Download only. Archive contents are not inspected.', '다운로드 전용입니다. 압축 파일 내부는 검사하지 않습니다.')), save);
      return;
    }
    doc.page.append(note("quiet", tr("Loading…")));
    this.pending++;
    try {
      const [{ report }, data] = await Promise.all([import("./report.js").catch(() => { throw Error(tr("The viewer could not be loaded. Reload the page.", "보기 도구를 불러오지 못했습니다. 페이지를 새로고침하세요.")); }), post("/report", { id: file.id }, { "X-OMS-Act": "1" })]);
      if (!this.reports.includes(doc)) return;
      if (data.name !== file.name || data.kind !== file.kind || typeof data.text !== "string") throw Error(tr("Unexpected report response.", "보고서 응답이 올바르지 않습니다."));
      // A .md in artifacts is a text receipt, not a restorable docs tab.
      const asMarkdown = doc.markdown || (data.kind === 'text' && /\.md$/i.test(data.name));
      const page = await report(asMarkdown ? 'markdown' : data.kind, data.text);
      if (!this.reports.includes(doc)) return;
      const bar = page.querySelector(".molecule-actions");
      if (asMarkdown) {
        const raw = h('pre.md-source', { hidden: true });
        const toggle = button('', () => show(raw.hidden));
        const offsets = [0, 0];
        const show = source => {
          if (source && !raw.firstChild) raw.textContent = data.text;
          offsets[Number(!raw.hidden)] = doc.page.scrollTop;
          page.hidden = source;
          raw.hidden = !source;
          toggle.textContent = source ? tr('Preview', '미리보기') : tr('Markdown source', '원문 보기');
          doc.page.scrollTop = offsets[Number(source)];
        };
        doc.rendered = () => show(false);
        doc.page.replaceChildren(h('div.tools.md-modes', null, toggle, save), page, raw);
        doc.rendered();
      } else if (bar) {
        save.title = tr("Download", "다운로드");
        save.setAttribute("aria-label", save.title);
        save.replaceChildren(icon("download"));
        bar.append(save);
        doc.page.replaceChildren(page);
      } else doc.page.replaceChildren(save, page);
      if (file.top && doc.page.isConnected) doc.page.scrollTop = file.top;
      this.jump(doc);
    } catch (error) {
      if (!this.reports.includes(doc)) return;
      doc.page.replaceChildren(save, note("bad", tr("Cannot preview this file: ", "이 파일을 미리 볼 수 없습니다: "), error.message),
        button("Retry", () => { doc.page.replaceChildren(); this.preview(file); }));
    } finally { this.pending--; }
  }

  moveDoc(doc, target) {
    const from = this.reports.indexOf(doc), to = this.reports.indexOf(target);
    if (from < 0 || to < 0 || from === to || doc.pinned !== target.pinned) return;
    this.reports.splice(from, 1);
    this.reports.splice(to, 0, doc);
    this.revealDoc = doc;
    this.draw();
  }

  drop(doc) {
    if (doc.pinned) return;
    const index = this.reports.indexOf(doc);
    if (index === -1) return;
    if (this.selected === doc) this.selected = this.reports[index + 1] ?? this.reports[index - 1];
    // Focus the surviving button while the old tab order still matches the DOM.
    const tabs = this.body?.querySelector('.documents');
    if (this.selected && tabs?.contains(document.activeElement)) {
      tabs.children[this.reports.indexOf(this.selected)]?.querySelector('[aria-pressed]')?.focus({ preventScroll: true });
    }
    this.reports.splice(index, 1);
    if (!this.reports.length) this.close(true);
    else this.revealDoc = this.selected;
    this.draw();
  }

  viewer() {
    return [h("div.documents", { role: "group", "aria-label": tr("Open reports", "열린 문서"), onkeydown: tabKeys }, this.reports.map((doc, i) =>
      h("div", { "data-key": doc.id, draggable: "true",
        ondragstart: (e) => { this.dragDoc = doc; e.dataTransfer.setData("application/x-oms-tab", "move"); },
        ondragend: () => { this.dragDoc = null; },
        ondragover: (e) => { if (this.dragDoc?.pinned === doc.pinned) e.preventDefault(); },
        ondrop: (e) => { e.preventDefault(); this.moveDoc(this.dragDoc, doc); this.dragDoc = null; } },
      h("button", { type: "button", title: doc.name, "aria-pressed": String(doc === this.selected),
        "aria-keyshortcuts": "Alt+ArrowLeft Alt+ArrowRight",
        onkeydown: (e) => {
          if (!e.altKey || !["ArrowLeft", "ArrowRight"].includes(e.key)) return;
          e.preventDefault();
          this.moveDoc(doc, this.reports[i + (e.key === "ArrowLeft" ? -1 : 1)]);
        }, onclick: () => { this.selected = doc; this.draw(); } }, doc.name),
      doc.markdown && h("button.pin-doc", { type: "button", title: doc.pinned ? tr("Unpin tab", "탭 고정 해제") : tr("Pin tab", "탭 고정"),
        "aria-label": tr(`${doc.pinned ? "Unpin" : "Pin"} ${doc.name}`, `${doc.name} ${doc.pinned ? "고정 해제" : "고정"}`), onclick: () => {
          doc.pinned = !doc.pinned;
          this.revealDoc = doc;
          this.reports.sort((a, b) => Number(b.pinned) - Number(a.pinned));
          this.draw();
        } }, icon("pin")),
      !doc.pinned && h("button", { type: "button", "aria-label": tr(`Close ${doc.name}`, `${doc.name} 닫기`), onclick: () => this.drop(doc) }, icon("close"))))),
    // Always there: a report that moved would lose its place.
    h("div", { "data-key": "said" }, this.saving && note("quiet", tr("Preparing download…", "다운로드 준비 중…")),
      this.notice && note("warn", this.notice, " ", button("Dismiss", () => { this.notice = null; this.draw(); }))),
    h("div.report-slot", { "data-slot": "report" })];
  }

  /// Only the visible page joins the same live updates as project history. No pane polling here.
  resetAgents() {
    this.query = this.stage = this.team = "";
    this.agentWindow = null;
    this.pages = 1;
    this.moreAgents = null;
  }

  agents(session) {
    this.moreAgents = null;
    if (!this.id || !session) return note("quiet", tr("No project is linked to this conversation.", "이 대화에 연결된 프로젝트가 없습니다."));
    if (this.run) return [
      h("div.tools", null, button(tr("All agents", "전체 에이전트"), () => this.look(null)), h("a", { href: to.run(this.run.id) }, tr("Open as a page", "페이지로 열기"))),
      h("div.inside", { onclick: (e) => this.follow(e) }, this.run.view.render())];
    const path = `/projects/${encodeURIComponent(this.id)}/runs?session=${encodeURIComponent(session)}`;
    const front = use(path);
    if (front.error || this.agentWindow?.path !== path) this.agentWindow = null;
    return part(front, ({ runs, next, goal }) => {
        const timing = goal && goalTime(goal);
        const seen = new Set();
        let pending;
        while (next && seen.size + 1 < this.pages && !seen.has(next)) {
          seen.add(next);
          const page = use(`${path}&before=${encodeURIComponent(next)}`);
          if (page.error) this.agentWindow = null;
          if (!page.data || (page.error && page.error.kind !== "network")) {
            // An insertion shifts every subsequent cursor. Keep only the suffix
            // after a known boundary while its replacement request is in flight.
            const previous = this.agentWindow?.mine;
            const edge = previous?.findIndex(r => r.id === runs.at(-1)?.id) ?? -1;
            if (page.busy && edge >= 0 && edge + 1 < previous.length) {
              runs = runs.concat(previous.slice(edge + 1));
              pending = note("quiet", tr("Refreshing older runs…", "이전 실행 새로고침 중…"));
            } else pending = part(page, () => null);
            break;
          }
          runs = runs.concat(page.data.runs);
          next = page.data.next;
        }
        if (next && !pending && !seen.has(next) && this.pages < 10) this.moreAgents = () => {
          this.moreAgents = null;
          this.pages++;
          this.draw();
        };
        // Live updates can shift a page boundary. Prefer the first (newer) snapshot.
        const unique = new Map();
        for (const r of runs) if (r.session === session && !unique.has(r.id)) unique.set(r.id, r);
        const mine = [...unique.values()].slice(0, 500);
        if (!pending && !front.error) this.agentWindow = { path, mine };
        const [agents, commands] = [mine.filter((r) => !command(r)), mine.filter(command)];
        const active = agents.filter(live).length;
        const groups = groupsOf(agents);
        const picked = groups.find(([group]) => teamValue(group) === this.team);
        if (this.team && !picked && !pending) this.team = "";
        const teams = groups.length > 1 || this.team ? groups : [];
        const words = searchText(this.query.trim()).split(/\s+/);
        const matches = (this.team ? picked?.[1] ?? [] : agents).filter((r) => {
          if (!words[0]) return true;
          const text = searchText([r.id, r.name, r.task, r.provider, r.model, r.served_model, r.group, r.remote?.machine,
            runStatus(r), stateLabel(runStatus(r)), patchLabel(r), runStatus(r) !== "succeeded" ? `${r.activity ?? ""} ${doingNow(r.activity)}` : ""].join(" "));
          return words.every((word) => text.includes(word));
        });
        const rows = this.stage ? matches.filter((r) => stageOf(r) === this.stage) : matches;
        const filtered = !!(this.stage || this.team || this.query.trim());
        const reset = () => { this.stage = this.query = this.team = ""; this.draw(); };
        return h("div.inside", { onclick: (e) => this.follow(e) },
          h("div.title.panel-top", null, agents.length > 0 && h("span.quiet", null,
            tr(`${count(active)} active · ${count(agents.length - active)} ended`, `진행 ${active} · 종료 ${agents.length - active}`)),
            this.feed && tool(tr("Messages", "메시지"), this.feed)),
          goal && h("details.agent-goal.goal-fold", { "data-key": "session-goal", class: goal.state === 'paused' ? 'paused' : null },
            h("summary", null, h('span', null, [goal.state === "paused" ? tr("Goal paused", "목표 일시정지") : tr("Goal", "목표"),
              goal.total && tr(`${goal.verified}/${goal.total} verified`, `${goal.verified}/${goal.total} 검증`),
              goal.max_workers && tr(`Parallel limit: ${goal.max_workers}`, `동시 작업 한도: ${goal.max_workers}`), timing.short,
            ].filter(Boolean).join(" · ")), icon('down')),
            goal.total > 0 && h("progress", { max: goal.total, value: goal.verified, "aria-label": tr("Verified criteria", "검증된 기준") }),
            h("p", null, goal.objective), timing.detail && h("p.goal-time", null, timing.detail), h("small", null, tr(`Turns: ${goal.turns}/${goal.max_turns}`, `턴: ${goal.turns}/${goal.max_turns}`))),
          agents.length > 0 && h("div.agent-views", { "data-key": "views" },
            choice(tr("Agent view", "보기 방식"), [["board", tr("Board")], ["timeline", tr("Timeline")], ["insights", tr("Insights")]],
              this.agentView, (view) => { this.agentView = view; this.draw(); }),
            rows.length > 0 && tool(tr("Review results", "결과 검토"), () => inspectTeam(rows, this)),
            h("input.agent-search", { "data-key": "search", type: "search", maxlength: 120,
              "aria-label": tr("Search agents", "에이전트 검색"), placeholder: tr("Search agents", "에이전트 검색"), title: tr("Task, model, team or ID", "작업, 모델, 팀, ID 검색"),
              oninput: (e) => { this.searchKey = null; this.query = e.target.value; this.draw(); },
              onkeydown: (e) => {
                if (e.isComposing || e.keyCode === 229 || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || e.repeat || !["Enter", "ArrowDown"].includes(e.key)) return;
                // Input and Enter can land before the next coalesced draw.
                e.preventDefault();
                this.searchKey = { field: e.target, key: e.key, query: this.query };
                this.draw();
              } }),
            teams.length > 0 && h("select.swarm-team", {
              "data-key": "team", "aria-label": tr("Team", "팀"), title: tr("Team", "팀"),
              onchange: (e) => { this.team = e.target.value; this.draw(); },
            },
              h("option", { "data-key": "all", value: "", selected: !this.team }, `${tr("All teams", "전체 팀")} (${count(agents.length)})`),
              teams.map(([group, members]) => {
                const value = teamValue(group);
                return h("option", { "data-key": value, value, selected: this.team === value }, `${teamLabel(group)} (${count(members.length)})`);
              })),
            (filtered || new Set(matches.map(stageOf)).size > 1) && h("div.stage-picks", null, STAGES.map(([id, label]) => {
              const n = matches.filter((r) => stageOf(r) === id).length;
              return (n || this.stage === id) ? h("button", { type: "button", "data-key": id, "aria-pressed": String(this.stage === id),
                onclick: () => { this.stage = this.stage === id ? "" : id; this.draw(); } }, `${tr(label)} ${n}`) : null;
            }), filtered && button(tr("Clear filters", "필터 초기화"), (e) => { reset(); if (!e.detail) this.body?.querySelector(".agent-search")?.focus(); }))),
          rows.length ? (this.agentView === "insights" ? insights(rows) : this.agentView === "timeline" ? timeline(rows) : board(rows, this)) : h("div.console-empty", null, icon("agents"),
            note("quiet", agents.length ? tr("No matching agents", "일치하는 작업이 없습니다") : tr("No subagents yet. Delegated tasks will appear here.", "위임한 작업이 여기에 표시됩니다."))),
          commands.length > 0 && section("Commands", null, h("div.rows", null, commands.map(runRow))),
          pending || (this.moreAgents ? button(tr("Load more agents", "더 불러오기"), this.moreAgents) : next && note("quiet", tr("Showing the latest 500 runs", "최근 실행 500개까지 표시"))));
      });
  }

  shellBar(id) {
    if (!this.id || !this.allowed) return h('span.shell-title', null, tr('Terminal'));
    const menu = `${id}-settings`, label = tr('Terminal settings', '터미널 설정');
    const item = (name, glyph, run, attrs = {}) => h('button', { type: 'button', 'aria-label': name, ...attrs, onclick: e => {
      e?.currentTarget.closest('[popover]').hidePopover();
      return run();
    } }, icon(glyph), name);
    const all = this.shells ?? [], shells = this.visibleShells();
    const connecting = this.chooseFirst || (this.busy && Boolean(this.shells));
    const free = all.findIndex((row, i) => row.slot !== i + 1);
    const next = (free < 0 ? all.length : free) + 1;
    const split = this.detached ? tr('Merge into tabs','탭으로 합치기') : tr('Split terminal','터미널 분리');
    return h('div.programs', { role: 'group', 'aria-label': tr('Terminals', '터미널 목록'), 'data-key': 'open' },
        h("div.shells", null, (shells.length ? shells : [{ slot: 1 }]).map((shell) => {
          const { slot, pane, seq } = shell;
          const name = terminalLabel(slot);
          return h("div.shell-tab", { "data-key": pane ?? "empty" },
            h("button", { type: "button", draggable: this.returnOwner && pane && this.pane === pane ? 'true' : null, disabled: connecting || Boolean(this.error && !this.shells), "aria-label": name,
              "aria-pressed": String(Boolean(pane && this.pane === pane)), onclick: () => this.shell(slot, pane) },
              shells.length < 2 ? name : h("span", null, h("span.shell-label", null, tr("Terminal ", "터미널 ")), String(slot))),
            pane && Number.isSafeInteger(seq) && h("button.close-shell", { type: "button", disabled: this.busy || Boolean(this.error),
              title: tr(`Close terminal ${slot} and end its running program`, `터미널 ${slot} 닫기 · 실행 중인 프로그램도 종료`), "aria-label": tr(`Close terminal ${slot}`, `터미널 ${slot} 닫기`), "aria-description": tr("Also ends the program running in this terminal.", "이 터미널에서 실행 중인 프로그램도 종료합니다."),
              onclick: () => this.closeShell(shell) }, icon("close")));
        })),
        !this.detached && shells.length > 0 && h("button.new-shell", { type: "button", title: tr("New terminal", "새 터미널"), "aria-label": tr("New terminal", "새 터미널"),
          disabled: this.busy || next > MAX_SHELLS, onclick: () => this.shell(next) }, "+"),
        this.splitTerminal && (this.detached || shells.length > 1) && h('button.split-terminal', {type:'button', title:split, 'aria-label':split,
          disabled:this.busy || !this.pane || !!this.error, onclick:() => this.splitTerminal()}, icon(this.detached ? 'panelClose' : 'sessions')),
        h('button.shell-settings', { type:'button', popovertarget:menu, title:label, 'aria-label':label, 'aria-haspopup':'dialog' }, icon('adjust')),
        h('div.shell-menu', { id:menu, popover:'auto', role:'dialog', 'aria-label':label, 'data-key':this.pane ?? 'settings' },
          this.returnOwner && item(this.owner, 'terminal', this.returnOwner, { class:'shell-owner', title:this.owner }),
          h('label', null, tr('Terminal text size', '터미널 글자 크기'), textSize('terminal', tr('Terminal text size', '터미널 글자 크기'), this.draw)),
          !this.detached && !this.expanded && h('div.shell-docks', null, [false,true].map(bottom => item(
            bottom ? tr('Dock below', '하단 배치') : tr('Dock right', '오른쪽 배치'), bottom ? 'dockBottom' : 'dockRight', () => {
              this.stopDrag(); this.bottom = bottom; this.placeTool?.(); this.saveLayout(); this.draw();
            }, { 'data-action':bottom ? 'bottom':'right', 'aria-pressed':String(!!this.bottom === bottom) }))),
          this.pane && item(tr('Paste text', '텍스트 붙여넣기'), 'paste', () => this.paste(), { class:'paste', disabled:Boolean(this.error || this.past) }),
          this.pane && this.shareScreen && item(tr('Share terminal with Pi'), 'quote', () => this.shareScreen(), { class:'share-screen', disabled:Boolean(this.error || this.past || this.busy) }),
          this.pane && h('details', null, h('summary', null, tr('About this terminal', '터미널 정보')),
            h('p', null, terminalNote()),
            h('p', null, tr('Closing the panel leaves terminals running. The × on a tab ends that terminal. Exit before logout or attach on the host:', '창을 닫아도 터미널은 계속 실행됩니다. 탭의 ×를 누르면 해당 터미널이 종료됩니다. 로그아웃 전에 종료하거나 호스트에서 연결하세요:')),
            h('code', null, `tmux -L oms-web-${this.pane} attach`))));
  }

  terminal() {
    if (!this.id) return note('quiet', tr('This conversation belongs to no project, so there is no terminal for it.', '이 대화는 프로젝트에 속하지 않아 터미널이 없습니다.'));
    if (!this.allowed) return note('quiet', tr('This login has no permission to use a terminal. In owner mode, use the owner’s Tailscale HTTPS address and a control login. Otherwise both server and login need --control --terminal.', '이 로그인에는 터미널 권한이 없습니다. 소유자 모드에서는 소유자의 Tailscale HTTPS 주소와 control 로그인을 사용하세요. 그 밖에는 서버와 로그인 모두 --control --terminal이 필요합니다.'));
    const shells = this.visibleShells();
    const connecting = this.chooseFirst || (this.busy && Boolean(this.shells));
    return [
      this.hint && h("div.tty-error", { role: "status", "data-key": "hint" }, this.hint),
      this.error && h("div.tty-error", { role: "alert", "data-key": "told" }, this.error,
        this.pane ? button("Read the screen again", () => this.read(true)) : button("Refresh terminals", () => this.shell())),
      this.past && h("div.term-past", { "data-key": "history", onkeydown: (e) => {
        e.stopPropagation();
        if (e.key === "Escape" || e.key === "End") { e.preventDefault(); this.resume(); }
      } }, h("div", null, this.past.text === undefined ? tr("Loading earlier output…", "이전 출력 불러오는 중…") : tr("Earlier output · read only", "이전 출력 · 읽기 전용"),
        button("Back to live", () => this.resume())),
      h("pre", { tabindex: "0", "aria-label": tr("Terminal history", "터미널 이전 출력"), "data-slot": "history" })),
      this.pane ? h("div.term-view", { "data-key": this.pane, "data-slot": "pty", role: "region", "aria-label": tr("Terminal screen", "터미널 화면"), inert: Boolean(this.past),
        onkeydown: (event) => event.stopPropagation() })
        : h("div.term-welcome", { "data-key": "none" }, icon("terminal"),
            connecting ? h("span", { role: "status" }, tr("Connecting…", "연결 중…")) : shells.length === 1 && !this.error
              ? button(tr(`Reconnect to Terminal ${shells[0].slot}`, `터미널 ${shells[0].slot}에 다시 연결`), () => this.shell(shells[0].slot, shells[0].pane))
              : shells.length ? tr("Choose a terminal above", "위에서 터미널을 선택하세요")
              : !this.error && button("Open terminal", () => this.shell(1)),
            h("p.quiet", null, tr("Full access as your user on this computer.", "이 컴퓨터에서 사용자와 같은 권한으로 실행됩니다.")),
            h("details", null, h("summary", null, tr("Terminal access and sign-in", "터미널 권한과 로그인")), h("p", null, terminalNote()))),
    ];
  }

  /// What is at work in it, its files in Git, its goals and what was changed.
  project() {
    if (!this.id) return note("quiet", tr("No project is linked to this conversation.", "이 대화에 연결된 프로젝트가 없습니다."));
    const p = projectOf(this.id);
    return p ? this.summary(p) : part(use(`/projects/${encodeURIComponent(this.id)}`), ({ project }) => this.summary(project));
  }

  summary(p) {
    const warnings = flags(p).filter(Boolean);
    const files = checkout(p);
    const aims = goals(p.id, p.root, true);
    const done = changes(p.id, p.root, true);
    return [
      top(known(p.name), h("a", { href: to.project(p.id) }, tr("Open the project", "프로젝트 열기"))),
      warnings.length > 0 && h("div.panel-state", null, warnings),
      h("div.panel-state", { role: "group", "aria-label": tr("Work", "작업") }, p.waiting > 0 && mark("diamond", tr(some(p.waiting, "decision"), `결정 ${count(p.waiting)}건`)), doing(p)),
      files && facts([["Files", h("div", null, files), "파일"]], "wide"), done, aims,
      !aims && !done && h("div.console-empty", null, icon("projects"), note("quiet", tr("No goals or recorded changes yet.", "목표나 기록된 변경이 아직 없습니다."))),
    ];
  }
}

/// The sidebar popover uses a single host reading, including project limits when available.
export function resources(project) {
  const reading = use(project ? `/resources?project=${encodeURIComponent(project)}` : "/resources");
  const { data: r } = reading;
  const list = (all) => (Array.isArray(all) ? all.map(known).join(", ") : tr("unknown"));
  return [
    here(reading),
    reading.error && r && note("warn", tr("Load, pressure and limits below are also from the previous reading.", "아래 부하, 자원 압력과 한도도 이전 측정값입니다.")),
    r && facts([["Load (1, 5, 15 min)", list(r.load)], ["Swap free", free(r.swap_free_mib, r.swap_mib)],
      ["Pressure", `CPU ${percent(r.cpu_pressure)}, I/O ${percent(r.io_pressure)}`]]),
    r?.project && section("Project limits", null, facts([
      ["Pool CPUs", known(r.project.pool_cpus)], ["Project CPUs", known(r.project.project_cpus)],
      ["CPU pressure", percent(r.project.cpu_pressure)],
      ["Memory / cap", free(r.project.memory_current_mib, r.project.memory_max_mib)],
      ["Swap / cap", free(r.project.swap_current_mib, r.project.swap_max_mib)],
      ["Tasks / cap", `${known(r.project.tasks_current)} of ${known(r.project.tasks_max)}`],
    ])),
    project && r && !r.project && h("p.quiet", null, tr("No project limits reported.", "보고된 프로젝트 한도가 없습니다.")),
  ];
}
