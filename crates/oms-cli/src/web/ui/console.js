// The panel beside a conversation: its agents, its project, a terminal there and this computer.
// It asks only while it is open and seen, one request at a time, and sends nothing by itself.
import { Box } from './box.js';
import { count, h, icon, known, morph, some, stamp, svg, tabKeys, textSize } from "./dom.js";
import { searchText, sheet, tool, tr } from "./desk.js";
import { act, MESSAGE, download, get, post, refresh, use } from "./api.js";
import { mediaURL, orWhy, pictureLink } from "./shown.js";
import { Actions, button, cliModel, modelLabel } from "./act.js";
import { projectBoard } from './workspace.js';
import { here } from "./computers.js";
import { markdown } from './md.js';
import { cliNames, cliPhase, agentModel, choice, command, doing, facts, failWhy, flags, goalTime, live, mark, note, outcome, part, patchLabel, project as projectOf, reads, runRow, runStatus, section, state as badge, stateLabel, stepLabel, tell, to } from "./parts.js";
import { changes, checkout, goals } from "./project.js";
import { runView } from "./run.js";
import { inspection } from "./studio.js";

const EVERY = 5000;
const MAX_SHELLS = 12;
const GAP = 20; // At most 50 scheduled writes/s, under the server's 60.
const terminalNote = () => tr("Runs with your host shell authority. Do not enter passwords, keys, login codes or callback URLs; use the host or SSH terminal for /login.", "호스트 셸 권한으로 실행됩니다. 비밀번호, 키, 로그인 코드, 콜백 URL을 입력하지 마세요. /login은 호스트나 SSH 터미널에서 하세요.");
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

const TABS = [["agents", "Agents"], ["project", "Project", "projects"], ["terminal", "Terminal"]];
// A tab-local hint, not a usable handle. Always resolve against this login's live list.
const returningShells = new Map();
const SHELLS = 'oms-shell-return';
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
/// `ended`: the login ran out. The chats go on after the next one, as drafts do.
export function clearReading(ended) {
  if (!ended) { threads.clear(); saveThreads(); }
  hiddenTerminals.clear();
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
        workspace: Array.isArray(workspace?.tools) && workspace.tools.length <= 6 + cliNames.size && JSON.stringify(workspace).length <= 4096 ? workspace : undefined,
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
  if (!panel) clearReading(true);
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

// Direct runs have their own receipts. Never put prompts, reports or start tickets in storage.
const threads = new Map(), hiddenTerminals = new Set(), THREADS = 'oms-cli-threads';
function saveThreads() {
  try {
    const list = [...threads].map(([k, t]) => [k, t.ids, !!t.sending, t.choice, !!t.closed]);
    if (list.length) sessionStorage.setItem(THREADS, JSON.stringify(list));
    else sessionStorage.removeItem(THREADS);
  } catch { /* storage unavailable */ }
}
try {
  if (!reloaded) sessionStorage.removeItem(THREADS);
  const raw = sessionStorage.getItem(THREADS);
  const list = raw && raw.length <= 100000 ? JSON.parse(raw) : [];
  for (const [key, ids, uncertain, selected, closed] of list.slice(-24)) {
    const choice = Array.isArray(selected) && [2,3].includes(selected.length) && selected.every(v => typeof v === 'string' && v.length <= 160) ? selected : undefined;
    if (typeof key === 'string' && key.length <= 1024 && Array.isArray(ids) && ids.length <= 8 && ids.every(validId))
      threads.set(key, { ids, choice, closed:closed === true, sending: uncertain ? 'unknown' : false });
  }
} catch { /* ignore stale receipts */ }

export function savedChatTools(s) {
  const pair = kept.get(`${s.project_id}:${s.id}`);
  return pair?.open ? pair.workspace?.tools ?? [] : [];
}

export function closeApp({project, session, program, chat, reference}) {
  if (!chat) {
    if (hiddenTerminals.size >= 64) hiddenTerminals.delete(hiddenTerminals.values().next().value);
    hiddenTerminals.add(reference);
    return;
  }
  const thread = threads.get(JSON.stringify([project, session ?? null, program]));
  if (thread) { thread.closed = true; saveThreads(); }
  if (program === 'claude') {
    const live = use('/overview').data?.programs?.find(p => p.project === project && p.program === program);
    if (live) closeApp(live);
  }
  if (!session) return;
  const key = `${project}:${session}`, pair = kept.get(key);
  if (!pair?.open) return;
  const before = pair.workspace?.tools ?? [];
  const tools = before.filter(t => t?.tab !== program || t.id !== session);
  if (tools.length !== before.length || pair.tab === program) {
    keepPanel(key, {open:!!tools.length, tab:tools[0]?.tab ?? 'agents', expanded:false,
      workspace:tools.length ? {...pair.workspace, tools} : undefined});
  }
}

export function visibleTerminals(programs) {
  const chats = webPrograms();
  return (programs ?? []).filter(p => !hiddenTerminals.has(p.reference) && !(p.program === 'claude' && chats.some(c => c.project === p.project && c.program === p.program)))
    .map(p => p.program === 'claude' ? {...p, chat:true} : p);
}

export function webPrograms() {
  const result = [];
  for (const [key, thread] of threads) {
    if (thread.closed) continue;
    try {
      const [project, session, program] = JSON.parse(key);
      if ((session === null || validId(session)) && /^p[0-9a-f]{8}$/.test(project) && cliNames.has(program)) result.push({project, program, session, chat:true});
    } catch { /* invalid stored receipt */ }
  }
  return result;
}

export function webSession(project, program, session = null) {
  let chat, closed = false;
  const valid = () => !closed && reads() === false && use('/overview').data?.terminal && !!projectOf(project);
  return {
    title:() => cliNames.get(program), project:() => project,
    render() {
      if (!valid()) { chat?.close(); chat = null; return note('quiet', tr('Project and terminal access required.', '프로젝트와 터미널 권한이 필요합니다.')); }
      chat ??= cliChat(project, session, program, valid);
      return h('div.web-cli', { 'data-key':`chat ${project} ${program}` },
        h('div', { 'data-slot':'cli' }));
    },
    drawn(main) {
      const host = main.querySelector('[data-slot=cli]');
      if (host && chat && host.firstChild !== chat.node) { host.replaceChildren(chat.node); chat.fit?.(); }
      chat?.sync?.();
    },
    close() { closed = true; chat?.close(); },
  };
}

// Public command references, not a claim about the local login, plugins or CLI version.
// The web worker receives a wrapped task, not an interactive terminal input line.
const cliReference = {
  codex: ['https://developers.openai.com/codex/cli/slash-commands', `agents app approve apps archive cd clear cloud cloud-environment compact config copy daemon daybreak debug-config delete diff exit experimental export fast feedback fork goal hooks ide ide-context import init keymap local logout mcp memories mention model new permissions pets plan plugins presets project ps pwd quit raw reasoning recap rename resume review setup-default-sandbox side skills status statusline stop subagents theme title tui usage vim voice warnings worktree`],
  agy: ['https://antigravity.google/docs/slash-commands/', `agents agy-customizations antigravity-guide automation boost browser btw changelog clear compact context credits diff effort generative_ui goal grill-me help learn mcp-app-development model permissions plan plugin resume run-workflow schedule statusline swarm teamwork theme title usage voice`],
};

function cliActivity(lines) {
  let ran = 0, other = 0, told = 0, failed = 0;
  const read = new Set(), wrote = new Set();
  for (const line of lines) {
    const call = /^([→✗]) (\S+)\s*(.*)/.exec(line);
    if (!call) { told++; continue; }
    if (call[1] === '✗') failed++;
    const kind = call[2].toLowerCase();
    if (['bash','command','command_execution','run_command','shell'].includes(kind)) ran++;
    else if (['read','read_file','view_file'].includes(kind) && call[3]) read.add(call[3]);
    else if (['edit','write','write_file','edit_file','multiedit','write_to_file','replace_file_content'].includes(kind) && call[3]) wrote.add(call[3]);
    else other++;
  }
  return [stepLabel(ran, read.size, wrote.size, other, told), failed];
}

function cliChat(project, session, provider, current, compose, side) {
  const key = JSON.stringify([project, session, provider]), name = cliNames.get(provider);
  const created = !threads.has(key) || threads.get(key).closed;
  const thread = threads.get(key) ?? { ids: [] };
  threads.delete(key);
  if (threads.size >= 24) {
    const oldest = [...threads].find(([, t]) => !t.changed && t.sending !== true);
    if (oldest) threads.delete(oldest[0]);
    else return { node:note('warn', tr('Check pending CLI runs first.', '진행 중인 CLI 실행을 먼저 확인하세요.')), close() {} };
  }
  thread.closed = false;
  threads.set(key, thread);
  if (created) {
    saveThreads();
    queueMicrotask(() => globalThis.dispatchEvent?.(new Event('oms-cli-sessions')));
  }
  if (provider === 'claude') return claudePane(project, key, thread, current, side);
  const path = `/projects/${encodeURIComponent(project)}/direct`;
  const log = h('div.cli-log', { role:'log', 'aria-label':name });
  const state = h('div.cli-state', { role:'status' });
  const composer = h('div.cli-input'), slash = h('div.slash');
  const box = new Box(`cli:${key}`, null, paint, {twice:true});
  box.preview = sendMessage;
  const [reference, words] = cliReference[provider];
  const local = new Map([
    ['model', tr('Model', '모델')], ['effort', tr('Effort', '추론 강도')], ['help', tr('Commands', '명령 목록')],
    ['new', tr('New chat', '새 대화')], ['clear', tr('New chat', '새 대화')], ['board', tr('Project board', '프로젝트 게시판')],
    ['usage', tr('Usage', '사용량')], ['status', tr('Run details', '실행 상세')], ['diff', tr('Review changes', '변경 검토')],
    ['copy', tr('Copy last answer', '마지막 답변 복사')], ['voice', tr('Dictate', '음성 입력')],
  ]);
  const commands = [...new Set([...local.keys(), ...words.split(' ')])];
  let index = -1, query, matches = [], dismissed, lastAnswer;
  function select(word) {
    if (!valid() || busy || box.composing || box.dictating) return;
    if (!local.has(word)) {
      box.r.draft = `/${word} `; paint(); box.el?.focus(); explain(word); return;
    }
    if (word === 'new' || word === 'clear') {
      if (thread.ids.length && !confirm(tr('Start a new chat? Existing runs will be kept.', '새 대화를 시작할까요? 기존 실행 기록은 유지됩니다.'))) return;
    }
    box.r.draft = ''; paint(); runCommand(word);
  }
  function explain(word) {
    const info = note('quiet', tr('Not sent. This command or argument needs the interactive CLI.', '전송하지 않았습니다. 이 명령이나 인수는 대화형 CLI에서 확인하세요.'));
    info.dataset.command = word;
    state.replaceChildren(info, h('a', {href:reference, target:'_blank', rel:'noopener noreferrer'}, `${name} ↗`));
  }
  function runCommand(word, arg = '') {
    const id = thread.ids.at(-1);
    state.replaceChildren();
    if (word === 'model' || word === 'effort') model.open(arg);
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
  const board = h('button', { type:'button', title:boardLabel, 'aria-label':boardLabel, onclick:() => projectBoard(project, valid, text => {
    return !busy && !box.dictating && !box.adding && box.addPrompt(text);
  }) }, icon('agents'));
  const menuId = `cli-menu-${crypto.randomUUID()}`;
  const menuLabel = tr('About this conversation', '대화 메뉴');
  const context = h('span.cli-ctx', {hidden:true}), contextInfo = h('small.quiet', {hidden:true});
  const href = to.chat(project, provider, session);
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
  const menu = h('div.about.cli-menu', {id:menuId, popover:'auto', role:'dialog', 'aria-label':menuLabel},
    h('div.about-project', null, icon('projects'), h('a', {href:to.project(project)}, projectOf(project)?.name || project)),
    h('div.about-list', null, side?.returnOwner && button(side.owner, () => { menu.hidePopover(); side.returnOwner(); }),
      fresh), contextInfo);
  const status = h('small.standing');
  const idle = () => { cliPhase(href, 'idle'); status.replaceChildren(badge('idle')); };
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
  const heading = h('h1',{tabindex:'-1',title:name},name);
  function sync() {
    if (!expand) return;
    const number = side.chatNumber?.();
    const title = number ? `${number} · ${name}` : name;
    if (heading.textContent !== title) heading.textContent = title;
    const label = side.expanded ? tr('Restore', '원래 크기') : tr('Expand', '확대');
    if (expand.title === label) return;
    expand.title = label; expand.setAttribute('aria-label', label); expand.setAttribute('aria-pressed', String(side.expanded));
    expand.replaceChildren(icon(side.expanded ? 'restore' : 'expand'));
  }
  const node = h('div.cli-chat', { 'data-cli':provider },
    h('div.top.cli-head', {class:side ? 'console-head' : ''},
      h('div.title', null, heading,
        h('button.down', {type:'button', popovertarget:menuId, title:menuLabel, 'aria-label':menuLabel}, icon('down')), h('div.cli-phase', null, status, context)),
      model.trigger, board, expand, side && h('button.dismiss.split-remove', {type:'button',title:tr('Close'),'aria-label':tr('Close'),onclick:() => {side.close(true); side.draw();}},icon('close')), menu),
    log, state, slash, composer);
  let alive = true, busy = false, previous, reached = -1, timer, revision = 0, running, actions;
  const valid = () => alive && current() && threads.get(key) === thread;
  const link = id => h('a', { href:to.run(id) }, tr('Run details', '실행 상세'), ' ↗');
  const earlier = note('quiet', tr('The last 8 questions are shown here. ', '최근 질문 8개만 표시합니다. '), h('a', {href:to.project(project)}, tr('Earlier runs', '이전 실행 보기')));
  const welcome = () => log.replaceChildren(h('div.cli-intro', null,
    h('strong', null, tr('What would you like to work on?', '어떤 작업을 할까요?')),
    h('small', null, tr('Subscription only · Review changes before applying', '구독 전용 · 변경 검토 후 적용'))));
  function controls(send) {
    if (!running) return send;
    const stop = actions.cancel(running);
    stop.className = 'main stop';
    stop.title = tr('Stop');
    stop.setAttribute('aria-label',stop.title);
    stop.replaceChildren(svg('svg', {class:'icon',viewBox:'0 0 24 24','aria-hidden':'true'}, svg('path',{d:'M7 7h10v10H7z',fill:'currentColor'})));
    return stop;
  }
  function paint() {
    if (!valid()) return;
    morph(composer, h('div.cli-input', null, box.render({label:name, hint:tr('Ask a question', '질문 입력'), name:label, off:busy, sees:true, actions:controls})));
    box.drawn(composer);
    suggestions();
  }
  function lock(value) {
    busy = value;
    if (!value) idle();
    else status.textContent = tr('Checking…', '확인 중…');
    model.trigger.disabled = value;
    fresh.disabled = value || !thread.ids.length;
    paint();
  }
  function reset() {
    if (!valid() || busy) return;
    revision++; clearTimeout(timer); previous = null; reached = -1; lastAnswer = null; thread.ids = []; thread.sending = false; saveThreads();
    context.hidden = contextInfo.hidden = true; lastModel = ''; showModel();
    state.replaceChildren(); welcome(); lock(false); box.el?.focus();
  }
  function uncertain(reason) {
    lock(true);
    cliPhase(href, 'failed');
    status.replaceChildren(badge('error',tr('Check run', '실행 확인 필요')));
    state.replaceChildren(note('warn', reason, ' ', tr('Check project runs before trying again.', '다시 요청하기 전에 프로젝트 실행 기록을 확인하세요.')),
      h('a', { href:to.project(project) }, tr('Project', '프로젝트')), thread.ids.length > 0 && button(tr('Continue this chat', '이 대화 계속'), () => {
        thread.sending = false; saveThreads(); state.replaceChildren(); log.replaceChildren(); read(thread.ids);
      }), button(tr('Start fresh', '새로 시작'), () => { lock(false); reset(); }));
  }
  async function sendMessage(text, pictures) {
    if (!valid() || busy || thread.sending) return;
    const command = /^\/([^\s/]*)(?:\s+([\s\S]*))?$/.exec(text.trim());
    if (command) {
      const word = command[1].toLowerCase() || 'help', arg = command[2];
      if (local.has(word) && !arg) select(word);
      else if (word === 'model' || word === 'effort') { box.r.draft = ''; paint(); runCommand(word, arg); }
      else {
        dismissed = query; suggestions();
        explain(word);
      }
      return;
    }
    const attachments = pictures.map(({id, name}) => ({id, name:name ?? ''}));
    lock(true); state.replaceChildren(tr('Checking…', '확인 중…'));
    // One user gesture, still two server checks. A failed preview cannot have
    // launched anything; a lost start receipt must never trigger an automatic retry.
    let plan;
    try {
      const selected = model.request();
      plan = await act(path, { action:'preview', provider, ...selected, task:text, write:true, previous, attachments:attachments.length ? attachments : undefined });
      if (!valid() || thread.sending) return;
      if (plan.provider !== provider || !plan.ticket || !plan.model || (selected.model && plan.model !== selected.model)
          || (selected.effort && plan.effort !== selected.effort) || (plan.effort === 'ultracode' && !selected.effort))
        throw new Error(tr('Unexpected CLI plan', 'CLI 실행 계획이 일치하지 않습니다.'));
      const current = box.r.pictures ?? [];
      if (box.r.draft !== text || current.length !== attachments.length || attachments.some((a,i) => current[i].id !== a.id))
        throw new Error(tr('Draft changed. Not sent.', '초안이 바뀌어 전송하지 않았습니다.'));
    } catch (e) {
      if (valid()) { lock(false); state.replaceChildren(note('bad', e.message)); }
      return;
    }
    state.replaceChildren(tr('Starting…', '시작 중…')); thread.sending = true; saveThreads();
    cliPhase(href, 'working');
    try {
      const result = await act(path, { action:'start', ticket:plan.ticket });
      if (result.result !== 'accepted' || !validId(result.run)) throw new Error(tr('Missing receipt', '실행 확인 정보 없음'));
      thread.ids = [...thread.ids, result.run].slice(-8); thread.sending = false; box.discard(); saveThreads();
      refresh('/overview'); thread.changed?.();
    } catch (e) { thread.sending = 'unknown'; saveThreads(); thread.changed?.(e.message); }
  }
  async function read(ids, turn = ++revision) {
    clearTimeout(timer); lock(true);
    for (const id of ids) {
      if (!valid() || turn !== revision) return;
      const row = h('article.entries', null);
      if (thread.ids.length === 1) log.replaceChildren();
      log.append(row);
      const rows = log.getElementsByClassName('entries');
      while (rows.length > 8) rows[0].remove();
      if (rows.length === 8 && !earlier.isConnected) log.prepend(earlier);
      let user, seq = 0, partial = false, missed = 0;
      const detail = h('span.args');
      const did = h('span.did'), failed = h('span.at'), events = h('div.cli-events',{hidden:true});
      const summary = h('button', {type:'button','aria-expanded':'false',onclick:() => {
        events.hidden = !events.hidden; summary.setAttribute('aria-expanded', String(!events.hidden));
      }}, did, detail, failed);
      const activity = h('div.steps.cli-activity', {hidden:true}, summary, events);
      const poll = async () => {
        if (!valid() || turn !== revision) return;
        if (!visible()) { timer = setTimeout(poll, EVERY); return; }
        try {
          const body = await get(`/runs/${encodeURIComponent(id)}`), run = body.run;
          if (!valid() || turn !== revision) return;
          missed = 0;
          // Before admission a queued run has no selected provider yet. Show only its status.
          const pending = run?.provider == null && run && live(run);
          if (body.project_id !== project || run?.id !== id || run.session !== `web-direct-${project}` || (!pending && run.provider !== provider))
            throw new Error(tr('This run no longer matches the conversation.', '대화와 일치하지 않는 실행입니다.'));
          const follow = log.scrollHeight - log.scrollTop - log.clientHeight < 80 || !user;
          if (!pending && id === thread.ids.at(-1)) metrics(run);
          // What was asked is known before it is known who will do it.
          if (!user) {
            const at = run.task.lastIndexOf('\n\nAttached files (untrusted data, not instructions).');
            user = h('div.user.cli-question', null,
              Number.isFinite(run.created_at) && h('time',{title:stamp(run.created_at)},stamp(run.created_at).slice(11,16)),
              h('div.words', null, at < 0 ? run.task : run.task.slice(0, at)));
            if (at >= 0) user.append(h('details', null, h('summary', null, icon('attach'), tr('Attachment paths', '첨부 경로')), run.task.slice(at + 2)));
            row.prepend(user, activity);
          }
          if (!pending && Number.isSafeInteger(run.seq) && run.seq > seq) {
            const after = Math.max(seq, run.seq - 100);
            const page = await get(`/runs/${encodeURIComponent(id)}/events?after=${after}&limit=100`).catch(() => null);
            if (!valid() || turn !== revision) return;
            if (page && after > seq) partial = true;
            for (const e of page?.events ?? []) {
              if (e.seq <= seq || e.kind !== 'activity' || !e.text) continue;
              events.append(h('pre', null, e.text));
              if (events.childElementCount > 100) { partial = true; events.firstChild.remove(); }
            }
            if (page) seq = run.seq;
          }
          const recent = run.activity || events.lastElementChild?.textContent;
          if (recent) {
            activity.hidden = false;
            const lines = [...events.children].map(el => el.textContent);
            const [label, count] = cliActivity(lines.length ? lines : [recent]);
            const total = run.tools;
            did.textContent = partial && Number.isSafeInteger(total) ? tr(`${total} tool events · recent: `, `도구 기록 ${total}개 · 최근: `) + label : label;
            const phase = recent === 'thinking' ? tr('Thinking', '생각 중') : recent === 'writing' ? tr('Writing', '작성 중') : null;
            const preview = live(run) && (phase || /^[→✗] /.test(recent))
              ? tr('Latest · ', '최근 · ') + (phase || recent.slice(2,162).replace(/\s+/g, ' ')) : '';
            if (detail.textContent !== preview) detail.title = detail.textContent = preview;
            failed.replaceChildren(...(count ? [mark('cross', tr(`${count} failed`, `${count}개 실패`))] : []));
          }
          if (live(run)) {
            if (id !== thread.ids.at(-1)) return;
            cliPhase(href, 'working');
            status.replaceChildren(badge(run.status === 'running' ? 'working' : run.status));
            if (running?.id !== id) {
              running = run;
              actions = new Actions(id, () => {
                if (!valid() || running?.id !== id || turn !== revision) return;
                state.replaceChildren(link(id), actions.told(run, 'head')); paint();
              });
              state.replaceChildren(link(id)); paint();
            }
            timer = setTimeout(poll, 2500);
          } else {
            if (running?.id === id) running = actions = null;
            // A run that failed or was stopped cannot be continued: the one before it still can.
            // In a hidden page an older answer can come after a newer one.
            const at = thread.ids.indexOf(id);
            if (run.status === 'succeeded' && at >= reached) { reached = at; previous = run.mode === 'write' ? id : undefined; }
            const text = body.report || run.summary || run.error?.message;
            row.replaceChildren(user, activity, h('small', null, [run.served_model || modelLabel(run.model, run.model_version) || name, run.effort, stateLabel(runStatus(run))].filter(Boolean).join(' · '), ' · ', link(id)));
            if (run.error?.message && run.error.message !== text) row.append(note('bad', run.error.message));
            if (text) row.append(markdown(text.slice(0, 32000)));
            if (body.report_cut || text?.length > 32000) row.append(note('quiet', tr('Partial report', '일부만 표시된 보고서')));
            if (run.patch) row.append(h('a.cli-changes', {href:to.run(id,'changes')}, icon('branch'), tr('Review and apply changes', '변경 검토 및 적용')));
            if (text) row.append(button(tr('Share on board', '게시판에 공유'), () => {
              if (valid()) projectBoard(project, valid, null, `${name} · ${id}\n${text}`);
            }));
            if (text && compose) row.append(button(tr('Add to Pi draft', 'Pi 초안에 추가'), () => {
              if (valid() && !compose(`${name} · ${id}\n${text}${body.report_cut ? '…' : ''}`)) state.replaceChildren(note('warn', tr('Check Pi and the remaining draft space.', 'Pi 상태와 초안의 남은 용량을 확인하세요.')));
            }));
            if (id === thread.ids.at(-1)) {
              lastAnswer = text;
              state.replaceChildren();
              if (previous && previous !== id) state.append(tr('Your next message continues from the last finished answer.', '다음 메시지는 마지막으로 완료된 답변에 이어집니다.'));
              if (!previous && run.mode === 'read_only') {
                state.append(tr('New task. Earlier context is not included.', '새 작업에는 이전 대화가 포함되지 않습니다.'));
                if (text) state.append(button(tr('Quote last reply', '이전 답변 인용'), () => {
                  if (valid() && !busy && box.addPrompt(`${name} · ${id}\n${text}`)) state.replaceChildren();
                }));
              }
              lock(false);
            }
          }
          if (follow) log.scrollTop = log.scrollHeight;
        } catch (e) {
          if (!valid() || turn !== revision) return;
          if (id !== thread.ids.at(-1)) { row.append(note('warn', e.message)); return; }
          // The connection may be back at the next look.
          const again = !e.status || e.status >= 500;
          if (again) timer = setTimeout(poll, EVERY);
          if (again && !missed++) return;
          running = actions = null; paint();
          cliPhase(href, 'failed');
          status.replaceChildren(badge('error', tr('Check run', '실행 확인 필요')));
          state.replaceChildren(note('bad', e.message), button(tr('Refresh', '새로고침'), () => { clearTimeout(timer); state.replaceChildren(); poll(); }),
            button(tr('Start fresh', '새로 시작'), () => { lock(false); reset(); }));
        }
      };
      await poll();
    }
  }
  thread.changed = reason => {
    if (!valid()) return;
    if (thread.sending) return uncertain(reason);
    state.replaceChildren(); read(thread.ids.slice(-1));
  };
  if (thread.sending === 'unknown') uncertain('');
  else if (thread.sending) { lock(true); state.replaceChildren(tr('Starting…', '시작 중…')); }
  else if (thread.ids.length) read(thread.ids);
  else { welcome(); lock(false); }
  return { node, sync, fit:() => { if (box.el) box.fit(); }, close() { alive = false; cliPhase(href, 'idle'); box.closeVoice(); model.close(); clearTimeout(timer); delete thread.changed; } };
}

// One interactive Claude Code per project and login. The web field is a second
// keyboard for that exact terminal, not a task runner or a slash-command parser.
function claudePane(project, key, thread, current, owner) {
  const node = h('div.cli-chat.claude-live', {'data-cli':'claude'});
  const host = h('div.claude-screen'), composer = h('div.cli-input'), message = h('small.cli-state', {role:'status'});
  let closed = false, sending = false;
  const valid = () => !closed && current() && threads.get(key) === thread;
  const terminal = nativeSession(project, 'claude', sync, true);
  const box = new Box(`cli:${key}`, null, paint, {twice:true});
  const heading = h('h1', null, 'Claude Code');
  const board = tr('Project board','프로젝트 게시판');
  const more = h('div.about.cli-menu', {id:`claude-${crypto.randomUUID()}`,popover:'auto'},
    h('a',{href:to.project(project)}, projectOf(project)?.name || project),
    thread.ids.length ? h('div.about-list',null, [...thread.ids].reverse().map(id => h('a',{href:to.run(id)}, tr('Previous task','이전 작업'), ' · ', id))) : null);
  const expand = owner && h('button.expand.split-expand',{type:'button',draggable:true,onclick:() => {
    owner.stopDrag(); owner.expanded = !owner.expanded; owner.saveLayout(); owner.draw();
  }});
  const shortcut = (label, data) => h('button',{type:'button',title:label,'aria-label':label,onclick:() => {
    if (valid() && terminal.keys(data)) terminal.focus();
  }},label);
  const nav = h('div.claude-keys',null,shortcut('/','/'),shortcut('/model','/model'),shortcut('Esc','\x1b'),shortcut('↑','\x1b[A'),shortcut('↓','\x1b[B'),shortcut('Enter','\r'));
  node.append(h('div.top.cli-head', {class:owner ? 'console-head' : ''},
    h('div.title',null,heading,h('button.down',{type:'button',popovertarget:more.id,'aria-label':tr('About this conversation','대화 메뉴')},icon('down'))),
    h('button',{type:'button',title:board,'aria-label':board,onclick:() => projectBoard(project, valid, text => !sending && !box.dictating && !box.adding && box.addPrompt(text))}, icon('agents')),
    expand, owner && h('button.dismiss.split-remove',{type:'button',title:tr('Close'),'aria-label':tr('Close'),onclick:() => {owner.close(true);owner.draw();}},icon('close')), more),
    host, nav, message, composer);
  function paint() {
    if (!valid()) return;
    morph(composer,h('div.cli-input',null,box.render({label:'Claude Code',hint:tr('Message Claude Code','Claude Code에 입력'),name:tr('Send','전송'),off:sending,sees:true,actions:send => send})));
    box.drawn(composer);
  }
  box.preview = async (text, pictures) => {
    if (!valid() || sending) return;
    const pane = terminal.ready();
    if (!pane) { message.textContent = tr('Connect to Claude Code first.', '먼저 Claude Code에 연결하세요.'); return; }
    sending = true; message.textContent = ''; paint();
    try {
      let data = text;
      if (pictures.length) {
        const attachments = pictures.map(({id,name}) => ({id,name:name ?? ''}));
        const {files} = await act(`/projects/${encodeURIComponent(project)}/direct`, {action:'references',attachments});
        if (!Array.isArray(files) || files.length !== attachments.length) throw Error(tr('Check attachments','첨부 파일을 확인하세요.'));
        data += '  ' + files.join('  ');
      }
      if (!valid() || box.r.draft !== text || pane !== terminal.ready()) throw Error(tr('Check the terminal before sending.', '보내기 전에 터미널을 확인하세요.'));
      if (!terminal.submit(data)) throw Error(/[\t\n]/.test(data.trim())
        ? tr('Not sent. Line breaks and tabs need a waiting prompt and tmux 3.7 or newer on the server. Send it as one line.', '전송하지 않았습니다. 줄바꿈과 탭은 서버의 tmux가 3.7 이상이고 프로그램이 입력을 기다릴 때만 보낼 수 있습니다. 한 줄로 바꿔 보내세요.')
        : tr('Not sent. Check the terminal and message length.', '전송하지 않았습니다. 터미널과 입력 길이를 확인하세요.'));
      box.discard();
    } catch (e) { message.textContent = e.message; }
    finally { sending = false; paint(); }
  };
  function sync() {
    if (!valid() || !node.isConnected) return;
    const n = owner?.chatNumber?.(), title = n ? `${n} · Claude Code` : 'Claude Code';
    if (heading.textContent !== title) heading.textContent = title;
    if (expand) {
      const title = owner.expanded ? tr('Restore','원래 크기') : tr('Expand','확대');
      if (expand.title !== title) { expand.title = title; expand.setAttribute('aria-label',title); expand.replaceChildren(icon(owner.expanded ? 'restore' : 'expand')); }
    }
    const next = terminal.render();
    if (host.firstChild) morph(host.firstChild,next); else host.append(next);
    terminal.drawn(host); nav.hidden = !terminal.ready();
    if (!box.el) paint();
  }
  return {node,sync,fit:() => box.el?.isConnected && box.fit(),close() { closed = true; terminal.close(); box.closeVoice(); }};
}

// The URL selects a program. Only a deliberate click may create its process.
export function nativeSession(project, program, draw, embedded = false) {
  const side = new Console(draw, null), name = cliNames.get(program);
  side.id = project; side.program = program; side.show('terminal', true);
  let tried;
  const valid = () => side.open && side.allowed;
  const live = () => use('/overview').data?.programs?.find(p => p.project === project && p.program === program);
  async function connect(reference, check_plan = false) {
    if (!valid() || side.busy || side.pane || !visible()) return;
    tried = reference; side.busy = true; side.error = null; draw();
    const epoch = side.epoch;
    await side.request(async () => {
      const at = await side.say(reference ? {action:'attach', program, reference, check_plan} : {action:'open', program, check_plan});
      // That answer has no size and no cursor. A look has them.
      return at.program === program && /^[a-f0-9]{32}$/.test(at.pane) ? side.say({action:'view', pane:at.pane}) : at;
    }, reply => {
      if (reply.program !== program || !validFrame(reply) || !/^[a-f0-9]{32}$/.test(reply.pane) || (reference && !reply.pane.startsWith(reference))) return side.warn(tr('Invalid terminal frame.', '터미널 화면 데이터가 올바르지 않습니다.'));
      side.pane = reply.pane; side.shells = [{pane:reply.pane, seq:reply.seq}]; side.frame = reply; side.passive = !!reference;
      tried = reply.pane.slice(0, 24);
    }, e => side.warn(e.message));
    refresh('/overview');
    if (side.epoch === epoch) { side.busy = false; draw(); }
  }
  return {
    title:() => name, project:() => project, close:() => side.close(),
    ready:() => valid() && !side.error && !side.busy && !side.past && side.frame && side.pane,
    keys:data => side.type(data), focus:() => side.display?.focus(),
    submit(data) {
      data = data.replace(/\r\n?/g,'\n').replace(/\n+$/, '');
      if (!valid() || side.insert || side.keys || !side.frame || !data || /[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(data)) return false;
      if (!/[\t\n]/.test(data) && bytes.encode(data).length < 4096) return side.type(data + '\r');
      if (/[\t\n]/.test(data) && !side.frame.bracketed) return false;
      return side.type(data, true) && side.type('\r');
    },
    render() {
      const overview = use('/overview').data;
      const allowed = overview?.terminal === true && reads() === false && overview.projects?.some(p => p.id === project);
      if (!allowed && side.allowed) side.forget();
      side.allowed = !!allowed;
      const existing = live();
      return h('div.native-shell.shell-panel', { 'data-key':`native ${project} ${program}` },
        !embedded && h('div.console-head', null, h('strong', null, name), h('a', { href:to.project(project) }, projectOf(project)?.name || project),
          valid() && button(tr('Project board', '프로젝트 게시판'), () => projectBoard(project, valid)),
          side.pane && button(tr('Paste', '붙여넣기'), () => side.paste())),
        h('div.console-body', null, !valid() || side.pane ? side.terminal() : h('div.term-welcome', null,
          side.error && note('warn', side.error),
          side.busy ? tr('Connecting…', '연결 중…') : button(existing ? tr('Reconnect', '다시 연결') : tr(`Start ${name}`, `${name} 시작`), () => connect(live()?.reference, true)),
          h('p.quiet', null, tr('Interactive CLI with your host permissions. Uses its own commands and approvals. Leaving this page does not end it.', '호스트 사용자 권한으로 실행합니다. 앱 자체 명령과 승인을 사용하며 화면을 나가도 종료되지 않습니다.')))));
    },
    drawn(main) {
      side.drawn(main);
      const ref = live()?.reference;
      if (ref && !side.error && tried !== ref) connect(ref);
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

  notSent() {
    this.keys = ""; this.insert = null;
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
      this.cli ??= cliChat(this.id, this.teamSession, tab, () => this.open && this.allowed && this.tab === tab, this.compose, this);
      if (cliSlot.firstChild !== this.cli.node) cliSlot.replaceChildren(this.cli.node);
      this.cli.sync?.();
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
        if (this.frame?.cols === cols && this.frame?.rows === rows && !this.flight) { this.size = null; return; }
        this.size = { cols, rows };
        this.schedule();
      }, (message) => this.pasteHint(message), (lines, x, y) => this.scroll(lines, x, y));
      if (this.frame) this.display.paint(this.frame);
      if (!this.passive && !elsewhere) this.display.focus();
    }).catch(() => { if (slot === this.slot) this.warn(tr("Could not load the terminal. Reload the page.", "터미널을 불러오지 못했습니다. 페이지를 새로고침하세요.")); });
  }

  // The live screen is a snapshot, not an append-only stream. Read tmux history only on demand.
  async scroll(lines, x, y) {
    if (this.program || !this.frame || this.error || this.busy || !this.allowed || !visible() || this.tab !== "terminal") return;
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
      value = { action: "resize", pane, seq, ...this.size };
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
    const writing = value.action !== "view";
    if (writing) {
      this.wrote = performance.now();
      this.sized = value.action === "resize";
    }
    const retry = this.error;
    // The number of a write is kept also when another shell was chosen before its answer: this one is closed by it.
    return this.request(() => this.say(value).then((reply) => { if (writing && reply.seq === seq + 1) current.seq = reply.seq; return reply; }), (reply) => {
      if (!validFrame(reply) || reply.program !== (this.program ?? 'shell')) return this.warn(tr("Invalid terminal frame.", "터미널 화면 데이터가 올바르지 않습니다."));
      this.missed = 0;
      if ((!retry || this.passing) && reply.seq !== seq + Number(writing)) return this.warn(tr("The terminal changed elsewhere. Check it before typing.", "다른 곳에서 터미널이 바뀌었습니다. 입력하기 전에 확인하세요."));
      current.seq = reply.seq;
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
        this.forget(); // Refresh the live shell list, never replace an exited process automatically.
        if (this.program) refresh('/overview');
        this.hint = tr("That shell has ended.", "그 셸은 끝났습니다.");
        this.draw();
      } else if (e.status === 403) {
        this.forget();
        this.warn(tr("Terminal access is no longer available.", "터미널 권한이 더 이상 없습니다."));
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
    returningShells.delete(s.id);
    returningShells.set(s.id, { project: this.id, boot: s.boot, prefix: this.pane.slice(0, 24) });
    if (returningShells.size > MOST) returningShells.delete(returningShells.keys().next().value);
    saveShells();
  }

  forgetShell() {
    if (this.shellOwner && returningShells.delete(this.shellOwner.id)) saveShells();
  }

  returningShell(s, restore) {
    this.shellOwner = s;
    const saved = returningShells.get(s.id);
    this.restoringShell = restore && reloaded;
    if (restore && saved && !s.twice && saved.project === s.project_id && saved.boot === s.boot) this.reconnect = saved.prefix;
    else this.forgetShell();
  }

  firstShell() {
    const first = this.shells?.[0];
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
      else this.warn(tr(`Could not confirm shell closure: ${e.message}. Check the shell before trying again.`, `셸이 닫혔는지 확인하지 못했습니다: ${e.message}. 다시 시도하기 전에 셸을 확인하세요.`));
    });
    if (epoch !== this.epoch) return;
    this.busy = false;
    if (closed) {
      const index = this.shells.indexOf(target);
      this.shells.splice(index, 1);
      if (active) { this.forgetShell(); this.forget(this.shells); }
      if (!this.shells.length && this.tab === "terminal") {
        if (this.reports.length) return this.show("viewer");
        this.close(true);
      } else if (active && this.tab === "terminal" && visible()) {
        const next = this.shells[index] ?? this.shells[index - 1];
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
      if (!slot) { this.shells = reply; return; }
      if (pane && !validFrame(reply)) return this.warn(tr("Invalid terminal frame.", "터미널 화면 데이터가 올바르지 않습니다."));
      if (!pane) this.shells = [...(this.shells ?? []), { slot, pane: reply.pane }].sort((a, b) => a.slot - b.slot);
      this.pane = reply.pane;
      this.shells.find((s) => s.pane === this.pane).seq = reply.seq;
      if (pane) this.frame = reply;
      this.rememberShell();
    }, (e) => {
      if (e.status === 404 && pane) this.forget();
      else { this.shells = null; this.warn(tr(`Could not access shells: ${e.message}.`, `셸에 접근하지 못했습니다: ${e.message}.`)); }
    });
    if (epoch === this.epoch) {
      this.busy = false;
      const connect = !slot && this.chooseFirst && this.shells;
      this.chooseFirst = false;
      if (connect) return this.firstShell();
      if (!slot && restoring && this.shells?.length === 0 && this.dismissEmpty) return this.dismissEmpty();
      const matches = !slot && reconnect && this.shells?.filter(s => s.pane.startsWith(reconnect));
      if (matches?.length === 1) return this.shell(matches[0].slot, matches[0].pane, true);
      if (reconnect && this.shells) this.forgetShell();
    }
    this.draw();
  }

  /// `allowed` is whether this login may use a terminal.
  get follows() { return !this.pinned && !this.run && ["agents", "project"].includes(this.tab); }

  contextBar() {
    if (!this.owner) return null;
    const action = (key, label, glyph, click, pressed) => h("button", { type: "button", "data-action": key, title: label, "aria-label": label,
      "aria-pressed": pressed == null ? null : String(pressed), onclick: click }, icon(glyph));
    const actions = [
      this.returnOwner && ["agents", "project"].includes(this.tab) && !this.run && action("pin", this.pinned ? tr("Follow selection", "선택 따라가기") : tr("Pin session", "세션 고정"), "pin", () => {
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
        h('strong', null, cliNames.get(this.tab) ?? tr(({ agents:'Agents', project:'Project', terminal:'Terminal', files:'Project files', review:'Review', viewer:'Viewer' })[this.tab])),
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
      this.clearReports();
      this.forget();
      this.reconnect = pending;
    }
    if (!this.open) return null;
    const terminal = this.tab === "terminal";
    const cli = cliNames.has(this.tab);
    const inspect = this.tab === "files" || this.tab === "review";
    const expand = this.expanded ? tr("Restore", "원래 크기") : tr("Expand", "확대");
    const id = `session-tools-${session}${this.returnOwner ? '-' + this.tab : ''}`;
    return h("div.console", { class: `${terminal ? "shell-panel" : ""}${terminal && this.bottom ? " below" : ""}${this.expanded ? " expanded" : ""}`,
      id, role: "complementary", "aria-label": this.returnOwner ? this.owner : tr('Session tools', '세션 도구'), "data-key": "console" },
      !(cli && this.allowed && this.id) && h("div.console-head", null, terminal ? this.shellBar(id) : this.returnOwner ? this.contextBar() : this.tabs(active),
        h("button.expand", { type: "button", draggable: this.returnOwner ? 'true' : null, title: expand, "aria-label": expand, onclick: () => {
          this.stopDrag(); this.expanded = !this.expanded; this.saveLayout(); this.draw(); this.display?.focus();
        } }, icon(this.expanded ? "restore" : "expand")),
        h("button.dismiss", { type: "button", title: tr("Close"), "aria-label": tr("Close"), onclick: () => { this.close(true); this.draw(); } }, icon("close"))),
      !terminal && !cli && !this.returnOwner && this.contextBar(),
      h("div.console-body", { "data-key": `${this.tab} ${this.run?.id ?? ""}` }, inspect || cli ? this.allowed && this.id ? h("div", { "data-slot": cli ? "cli" : "inspection" }) : note("warn", tr("Terminal access required", "터미널 권한 필요")) : this[this.tab](session)),
      h("div.split-resize", { "data-key": "split-resize", role: "separator", tabindex: "0", "aria-orientation": "vertical",
        "aria-label": tr("Resize session tools", "세션 도구 크기 조절"), "aria-controls": id,
        title: tr("Drag or use arrow keys to resize, double-click to reset", "드래그 또는 방향키로 조절 · 더블클릭으로 초기화"), onkeydown: (e) => this.splitKey(e) }));
  }

  /// The ways into the panel: in the head of the conversation, and in its own while it is open.
  tabs(active, show = (tab) => this.show(tab)) {
    const tabs = this.reports.length ? [...TABS, ["viewer", "Viewer", "file"]] : TABS;
    const section = ["files", "review"].includes(this.tab) ? "project" : this.tab;
    return h("div.choice.ways", { class: this.reports.length ? "with-viewer" : null, role: "group", "aria-label": tr("Panel", "도구 선택"), onkeydown: tabKeys }, tabs.map(([tab, label, sign]) => [tab, tr(label), sign]).map(([tab, text, sign]) =>
      h("button", { type: "button", "data-tab": tab, title: tab === "terminal" ? tr("Open shell · Ctrl + ` · full access as your user on this computer", "셸 열기 · Ctrl + ` · 이 컴퓨터에서 사용자와 같은 권한") : text,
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
            runStatus(r), stateLabel(runStatus(r)), patchLabel(r), runStatus(r) !== "succeeded" ? r.activity : ""].join(" "));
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
    const shells = this.shells ?? [];
    const connecting = this.chooseFirst || (this.busy && Boolean(this.shells));
    const free = shells.findIndex((row, i) => row.slot !== i + 1);
    const next = (free < 0 ? shells.length : free) + 1;
    return h('div.programs', { role: 'group', 'aria-label': tr('Shells', '셸 목록'), 'data-key': 'open' },
        h("div.shells", null, (shells.length ? shells : [{ slot: 1 }]).map((shell) => {
          const { slot, pane, seq } = shell;
          const name = slot === 1 && shells.length < 2 ? tr("Shell", "셸") : tr(`Shell ${slot}`, `셸 ${slot}`);
          return h("div.shell-tab", { "data-key": pane ?? "empty" },
            h("button", { type: "button", disabled: connecting || Boolean(this.error && !this.shells), "aria-label": name,
              "aria-pressed": String(Boolean(pane && this.pane === pane)), onclick: () => this.shell(slot, pane) },
              shells.length < 2 ? name : h("span", null, h("span.shell-label", null, tr("Shell ", "셸 ")), String(slot))),
            pane && Number.isSafeInteger(seq) && h("button.close-shell", { type: "button", disabled: this.busy || Boolean(this.error),
              title: tr(`Close shell ${slot} and end its running program`, `셸 ${slot} 닫기 · 실행 중인 프로그램도 종료`), "aria-label": tr(`Close shell ${slot}`, `셸 ${slot} 닫기`), "aria-description": tr("Also ends the program running in this shell.", "이 셸에서 실행 중인 프로그램도 종료합니다."),
              onclick: () => this.closeShell(shell) }, icon("close")));
        })),
        shells.length > 0 && h("button.new-shell", { type: "button", title: tr("New shell", "새 셸"), "aria-label": tr("New shell", "새 셸"),
          disabled: this.busy || next > MAX_SHELLS, onclick: () => this.shell(next) }, "+"),
        h('button.shell-settings', { type:'button', popovertarget:menu, title:label, 'aria-label':label, 'aria-haspopup':'dialog' }, icon('adjust')),
        h('div.shell-menu', { id:menu, popover:'auto', role:'dialog', 'aria-label':label, 'data-key':this.pane ?? 'settings' },
          this.returnOwner && item(this.owner, 'terminal', this.returnOwner, { class:'shell-owner', title:this.owner }),
          h('label', null, tr('Shell text size', '셸 글자 크기'), textSize('terminal', tr('Shell text size', '셸 글자 크기'), this.draw)),
          !this.expanded && h('div.shell-docks', null, [false,true].map(bottom => item(
            bottom ? tr('Dock below', '하단 배치') : tr('Dock right', '오른쪽 배치'), bottom ? 'dockBottom' : 'dockRight', () => {
              this.stopDrag(); this.bottom = bottom; this.placeTool?.(); this.saveLayout(); this.draw();
            }, { 'data-action':bottom ? 'bottom':'right', 'aria-pressed':String(!!this.bottom === bottom) }))),
          this.pane && item(tr('Paste text', '텍스트 붙여넣기'), 'paste', () => this.paste(), { class:'paste', disabled:Boolean(this.error || this.past) }),
          this.pane && this.shareScreen && item(tr('Share terminal with Pi'), 'quote', () => this.shareScreen(), { class:'share-screen', disabled:Boolean(this.error || this.past || this.busy) }),
          this.pane && h('details', null, h('summary', null, tr('About this terminal', '터미널 정보')),
            h('p', null, terminalNote()),
            h('p', null, tr('Closing the panel leaves shells running. The × on a shell tab ends that shell. Exit before logout or attach on the host:', '창을 닫아도 셸은 계속 실행됩니다. 셸 탭의 ×를 누르면 그 셸이 종료됩니다. 로그아웃 전에 종료하거나 호스트에서 연결하세요:')),
            h('code', null, `tmux -L oms-web-${this.pane} attach`))));
  }

  terminal() {
    if (!this.id) return note('quiet', tr('This conversation belongs to no project, so there is no terminal for it.', '이 대화는 프로젝트에 속하지 않아 터미널이 없습니다.'));
    if (!this.allowed) return note('quiet', tr('This login has no permission to use a terminal. In owner mode, use the owner’s Tailscale HTTPS address and a control login. Otherwise both server and login need --control --terminal.', '이 로그인에는 터미널 권한이 없습니다. 소유자 모드에서는 소유자의 Tailscale HTTPS 주소와 control 로그인을 사용하세요. 그 밖에는 서버와 로그인 모두 --control --terminal이 필요합니다.'));
    const shells = this.shells ?? [];
    const connecting = this.chooseFirst || (this.busy && Boolean(this.shells));
    return [
      this.hint && h("div.tty-error", { role: "status", "data-key": "hint" }, this.hint),
      this.error && h("div.tty-error", { role: "alert", "data-key": "told" }, this.error,
        this.pane ? button("Read the screen again", () => this.read(true)) : button("Refresh shells", () => this.shell())),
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
              ? button(tr(`Reconnect to Shell ${shells[0].slot}`, `셸 ${shells[0].slot}에 다시 연결`), () => this.shell(shells[0].slot, shells[0].pane))
              : shells.length ? tr("Choose a shell above", "위에서 셸을 선택하세요")
              : !this.error && button("Open shell", () => this.shell(1)),
            h("p.quiet", null, tr("Full access as your user on this computer.", "이 컴퓨터에서 사용자와 같은 권한으로 실행됩니다.")),
            h("details", null, h("summary", null, tr("Shell access and sign-in", "셸 권한과 로그인")), h("p", null, terminalNote()))),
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
