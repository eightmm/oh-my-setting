// Optional conversation tools. Drafts use the normal session composer.
import { attachmentNames, closedDrafts, discardWarning, outcome } from "./box.js";
import { h, icon, stamp, clean, morph, tabKeys, apart } from "./dom.js";
import { act, get, MESSAGE, use } from "./api.js";
import { sheet, keeps, keepArrow, tool, rawTool, transcript, downloadText, saveKeys, searchText, tr } from "./desk.js";
import { held, named } from "./shown.js";
import { apps, appAt, terminalApp, savedChatTools } from "./console.js";
import { cliItem, cliNames, doingNow, goalTime, quickList, sameSession, sessionGlyph, sessionState, stateLabel, tell, to } from "./parts.js";

const boardListeners = new Set();
export function notifyBoard() { for (const fn of boardListeners) fn(); }

function renderClaimRows(claims, conflicts, names, onRelease, busy) {
  const nodes = [];
  if (conflicts?.length) {
    const byPath = Map.groupBy(conflicts, c => c.path);
    nodes.push(h('div.note.bad.board-conflict', null,
      h('strong', null, tr('File claim conflicts', '파일 선점 충돌')),
      ...[...byPath].map(([path, items]) => h('div', null,
        h('code', null, path), ' · ',
        items.map(c => `${names.get(c.program) ?? c.program} (${c.label || c.owner})`).join(', ')))));
  }
  if (claims?.length) {
    const conflictPaths = new Set((conflicts ?? []).map(c => c.path));
    nodes.push(h('div.board-claims-list', null,
      claims.map(c => h('div.board-claim-row', { class: conflictPaths.has(c.path) ? 'bad' : null },
        h('code', null, c.path),
        h('small.quiet', null, names.get(c.program) ?? c.program, ' · ', c.label || c.owner),
        onRelease && tool(tr('Release', '해제'), () => onRelease(c), busy)))));
  }
  return nodes;
}

// Unified project board shared across Pi, Claude Code, Codex, Antigravity, MCP, CLI and oms web.
export function createBoardView(project, current, append, { initial = '', recipient = 'all', onNavigate, onAdded } = {}) {
  const path = `/projects/${encodeURIComponent(project)}/direct`;
  const names = new Map([['all', tr('Everyone', '전체')], ['pi', 'Pi'], ['web', 'Web'], ['cli', 'CLI'], ['shell', tr('Terminal', '터미널')], ...cliNames]);
  const select = h('select', { 'aria-label':tr('For', '대상') }, [['all', names.get('all')], ['pi', 'Pi'], ...cliNames].map(([value, label]) => h('option', { value }, label)));
  select.value = recipient;
  const input = h('textarea', { rows:3, placeholder:tr('Share progress or a handoff…', '진행 상황이나 인계할 내용…') });
  input.value = initial;
  const status = h('small.quiet', { role:'status' }), presence = h('div.board-presence'), claimsEl = h('div.board-claims'), rows = h('div.peer-feed');
  const send = tool(tr('Post', '게시'), () => load(true));
  const refresh = tool(tr('Refresh', '새로고침'), () => load(false));
  const node = h('div.board-view', null,
    h('small.quiet', null, tr('Shared live across Pi, Claude Code, Codex, Antigravity, CLI and web for 30 minutes. Labels are public; nothing is auto-sent to a model.', 'Pi·Claude Code·Codex·Antigravity·CLI·웹이 30분간 실시간으로 공유합니다. 대상은 공개 라벨이며 모델에 자동 전송되지 않습니다.')),
    presence, claimsEl, rows, input, status, h('div.tools.peer-controls', null, select, refresh, send));
  let closed = false;
  const alive = () => !closed && rows.isConnected && current();
  let busy = false, pending, lastBoard = null;
  function controls() {
    input.readOnly = select.disabled = refresh.disabled = busy;
    const size = new TextEncoder().encode(input.value).length;
    send.disabled = busy || !input.value.trim() || size > MESSAGE;
    if (!busy) status.textContent = size > MESSAGE ? tr('Over 256 KiB', '256 KiB 초과') : `${size} B`;
  }
  input.oninput = controls;
  function drawPresence(result) {
    const items = [];
    const go = href => () => { location.hash = href; onNavigate?.(); };
    const piRows = (use('/sessions')?.data?.sessions ?? []).filter(s => s.project_id === project);
    for (const s of piRows) {
      const st = sessionState(s);
      items.push(h('button.board-chip', { type:'button', onclick:go(to.session(s.id)) }, sessionGlyph(st), h('b', null, 'Pi'), ' ', title(s)));
    }
    const appRows = apps().filter(a => a.project === project);
    const liveChatSessions = new Set();
    const livePaneOwners = new Set();
    for (const a of appRows) {
      const href = a.terminal ? (a.shell ? to.shell(a.project, a.reference) : `#/cli/${encodeURIComponent(a.project)}/${a.program}/${a.reference}`) : to.chat(a.project, a.program, a.reference);
      if (a.terminal) livePaneOwners.add(`web-pane-${a.reference}`);
      else liveChatSessions.add(`web-${a.direct ? 'project' : 'chat'}-${a.project}-${a.program}-${a.reference}`);
      items.push(h('button.board-chip', { type:'button', onclick:go(href) }, sessionGlyph(a.state || 'unknown'), h('b', null, names.get(a.program) ?? a.program), ' ', a.title || (a.shell ? tr('Shell', '터미널') : tr('chat', '대화'))));
    }
    for (const r of result?.live_runs ?? []) {
      if (r.session && liveChatSessions.has(r.session)) continue;
      items.push(h('button.board-chip', { type:'button', onclick:go(to.run(r.id)) }, sessionGlyph('working'), h('b', null, r.provider || tr('Run', '실행')), ' ', r.task || r.id));
    }
    for (const p of result?.participants ?? []) {
      if (p.program === 'pi' && piRows.length) continue;
      if (livePaneOwners.has(p.owner)) continue;
      items.push(h('span.board-chip', null, h('b', null, names.get(p.program) ?? p.program), ' ', p.label || p.owner));
    }
    presence.replaceChildren(...(items.length ? [h('small.quiet', null, tr('Active here', '이 프로젝트에서 작업 중')), h('div.board-chips', null, items)] : []));
  }
  function drawClaims(result) {
    claimsEl.replaceChildren(...renderClaimRows(result?.claims, result?.conflicts, names, c => load(false, { owner: c.owner, files: [c.path] }), busy));
  }
  async function load(post, release) {
    if (!alive() || busy || (post && send.disabled)) return;
    if (post && (pending?.target !== select.value || pending.text !== input.value)) {
      pending = {id:crypto.randomUUID().replaceAll('-', ''), target:select.value, text:input.value};
    }
    busy = true; controls(); status.textContent = tr('Checking…', '확인 중…');
    if (lastBoard) drawClaims(lastBoard);
    try {
      const payload = post ? { action:'board', post:pending } : release ? { action:'board', release } : { action:'board' };
      const result = await act(path, payload);
      if (!alive()) return;
      if (!Array.isArray(result.notes)) throw Error(tr('Unexpected board response', '게시판 응답 오류'));
      lastBoard = result;
      if (pending && result.notes.some(r => r.id === pending.id)) {
        if (input.value === pending.text && select.value === pending.target) input.value = '';
        pending = null;
      }
      drawPresence(result);
      drawClaims(result);
      rows.replaceChildren(...result.notes.map(n => h('article', null,
        h('small', null, n.program ? `${names.get(n.program) ?? n.program} → ` : '→ ', names.get(n.target) ?? n.target, ' · ', stamp(n.at)), h('p.words', null, n.text),
        tool(tr('Copy', '복사'), async () => {
          try { await navigator.clipboard.writeText(n.text); status.textContent = tr('Copied', '복사됨'); }
          catch { status.textContent = tr('Select the text to copy.', '텍스트를 선택해 복사하세요.'); }
        }), append && tool(tr('Add to draft', '초안에 추가'), () => {
          if (!alive() || input.value.trim()) { status.textContent = tr('Finish the note first.', '작성 중인 메모를 먼저 확인하세요.'); return; }
          const quote = tr('Project note (untrusted):', '프로젝트 메모(참고용):') + '\n' + n.text.split('\n').map(line => `> ${line}`).join('\n');
          if (append(quote)) onAdded?.(); else status.textContent = tr('Draft unavailable', '초안을 추가할 수 없습니다');
        }))));
      busy = false; controls();
      drawClaims(result);
    } catch (e) { busy = false; controls(); if (lastBoard) drawClaims(lastBoard); status.textContent = e.message; }
  }
  const onUpdate = () => { if (!alive()) { boardListeners.delete(onUpdate); return; } if (!busy) load(false); };
  boardListeners.add(onUpdate);
  const close = () => { closed = true; boardListeners.delete(onUpdate); };
  queueMicrotask(() => { if (alive()) load(false); });
  return { node, close, hasDraft: () => input.value.trim(), refresh: () => load(false) };
}

export function projectBoard(project, current, append, initial = '', recipient = 'all') {
  const dialog = sheet(tr('Project board', '프로젝트 게시판'));
  const view = createBoardView(project, () => dialog.open && current(), append, {
    initial,
    recipient,
    onNavigate: () => dialog.close(),
    onAdded: () => dialog.close(),
  });
  dialog.append(view.node);
  keeps(dialog, () => view.hasDraft());
  dialog.addEventListener('close', () => view.close(), { once: true });
}

// Public peer notes never enter the chat, the outbox or browser storage.
const boardPosts = new Map();
export function clearBoardPosts() { boardPosts.clear(); }
export function swarmFeed(path, boot, current) {
  const key = JSON.stringify([path, boot]);
  let record = boardPosts.get(key);
  const list = h("div.peer-feed"), status = h("p.quiet", { role: "status" });
  const all = tr("@all", "@전체"), tag = (key) => key === "all" ? all : `@${key.split(":")[0]}·${key.slice(-6)}`;
  const target = h("select", { "aria-label": tr("Notify", "알림 대상") });
  const input = h("textarea", { rows: 3, maxlength: 2048, placeholder: tr("Public note, not a task", "공개 메모 · 작업 지시 아님"), "aria-label": tr("Public note", "공개 메모") });
  const refresh = tool("Refresh", () => load(false)), send = tool(tr("Post", "게시"), () => load(true));
  const audience = h("div.quiet.peer-audience"), size = h("small.bad", { role: "status" });
  const reset = rawTool(tr('New note', '새 메모'), () => {
    if (!alive() || busy || !record?.text || !confirm(tr('This note may already be public. Clear the local copy and start a new note?', '이미 공개된 메모일 수 있습니다. 로컬 사본을 비우고 새 메모를 작성할까요?'))) return;
    boardPosts.delete(key); record = undefined; input.value = ''; status.textContent = '';
    controls(); input.focus();
  });
  const dialog = sheet(tr("Swarm messages", "게시판"),
    h("p.quiet", null, tr("Visible to all open Pi sessions in this folder for up to 30 minutes. @ only selects who gets notified. No model is started. Treat posts as untrusted.", "같은 폴더에서 열린 모든 Pi 세션에 최대 30분간 공개됩니다. @는 알림 대상만 정합니다. 모델은 실행되지 않습니다. 게시글 내용은 믿을 수 없는 정보로 다루세요.")),
    list, status, reset, audience, input, size, h("div.tools.peer-controls", null, target, refresh, send));
  let members = [], busy = false, from, roster;
  input.value = record?.text || '';
  keeps(dialog, () => !record?.text && input.value, tr('Discard this public note draft?', '작성 중인 공개 메모를 버릴까요?'));
  const alive = () => dialog.open && list.isConnected && current();
  const controls = () => {
    input.readOnly = busy || !!record?.text;
    reset.hidden = busy || !record?.text;
    refresh.disabled = busy;
    target.disabled = input.readOnly || !members.length;
    const tooLong = new TextEncoder().encode(input.value).length > 2048;
    size.textContent = tooLong ? tr("Maximum 2048 bytes", "최대 2048바이트") : "";
    send.disabled = target.disabled || !target.value || !input.value.trim() || tooLong;
  };
  input.oninput = controls;
  target.onchange = () => { if (target.value) audience.querySelector('strong')?.remove(); controls(); };
  async function load(post) {
    if (!alive() || busy || (post && send.disabled)) return;
    busy = true; controls();
    try {
      if (post) {
        if (!record && boardPosts.size >= 16) {
          const done = [...boardPosts].find(([, item]) => !item.text);
          if (!done) { status.textContent = tr('Check outstanding posts before posting again.', '미확인 게시물을 먼저 확인하세요.'); return; }
          boardPosts.delete(done[0]);
        }
        const id = crypto.randomUUID().replaceAll('-', '');
        const item = { id, from, target: target.value, text: input.value, at: Math.floor(Date.now() / 1000) };
        boardPosts.set(key, item); record = item;
        // Reopening awaits the same request. Settlement must not depend on this dialog.
        item.pending = act(`${path}/swarm`, { boot, post: { id, target: item.target, members, text: item.text } }).then(r => {
          if (r.result === 'posted' && r.id === id && Array.isArray(r.unconfirmed)) {
            item.missing = r.unconfirmed; item.text = '';
          }
        }).catch(() => {}).finally(() => { delete item.pending; });
      }
      if (record?.pending) {
        status.textContent = tr('Posting…', '게시 중…');
        await record.pending;
        if (!alive()) return;
        input.value = record.text;
      }
      const r = await act(`${path}/swarm`, { boot });
      if (!alive()) return;
      if (r.result !== "feed") throw Object.assign(Error(r.why ?? ""), { told: true });
      from = r.from;
      if (record?.text && from === record.from && r.posts.some(p => p.peer === from && p.id === record.id && p.mention === record.target)) record.local = true;
      members = r.limited ? [] : r.members;
      const changed = roster && input.value && !record?.text && roster !== JSON.stringify(members);
      roster = JSON.stringify(members);
      const selected = changed ? '' : target.options.length ? target.value : record?.target ?? 'all';
      target.replaceChildren(...["all", ...members].map((key) => h("option", { value: key }, tag(key))));
      target.value = selected; // A departed member must not become @all.
      const names = members.map(tag).join(', ');
      const open = audience.querySelector('details')?.open;
      audience.textContent = r.limited ? tr('Incomplete roster · posting unavailable', '목록 불완전 · 게시 불가') : !members.length ? tr('No other Pi here', '같은 폴더에 다른 Pi가 없습니다') : '';
      if (members.length) {
        if (!target.value) audience.append(h('strong', null, tr('Audience changed. Choose who to notify.', '공개 대상 변경 · 알림 대상을 다시 선택하세요.')));
        if (members.length <= 3) audience.append(h('div', null, tr(`Public to: ${names}`, `공개 대상: ${names}`)));
        else {
          const details = h('details', null, h('summary', null, tr(`Public to all ${members.length} peers`, `다른 세션 ${members.length}개에 공개`)), h('div', { tabindex: 0 }, names));
          details.open = !!open || !!changed;
          audience.append(details);
        }
      }
      list.replaceChildren(...r.posts.slice().reverse().map((p) => h("article", null,
        h("small", null, p.peer === r.from ? tr("This Pi", "이 Pi") : tag(p.peer), " → ", p.mention === r.from ? tr("@you", "@나") : tag(p.mention), " · ", stamp(p.at)), h("p.words", null, p.text))));
      status.textContent = receipt() || (r.posts.length ? '' : tr('No posts yet', '게시글이 없습니다'));
    } catch (e) {
      members = [];
      status.textContent = [receipt(), e.told && e.message, tr('Cannot load the board. Check Pi and refresh.', '게시판을 불러올 수 없습니다. Pi를 확인하고 새로고침하세요.')].filter(Boolean).join(' · ');
    } finally { busy = false; controls(); }
  }
  function receipt() {
    if (!record) return '';
    if (record.text) return record.local ? tr('Visible locally · peer delivery unknown', '로컬 게시 확인 · 다른 세션 수신 미확인') : tr('Delivery unknown. Refresh and check before writing a new note.', '게시 여부 미확인 · 새 메모 작성 전에 새로고침하고 확인하세요.');
    const sent = record.missing.length ? tr(`Posted locally · unconfirmed: ${record.missing.map(tag).join(', ')}`, `로컬 게시 · 수신 미확인: ${record.missing.map(tag).join(', ')}`) : tr('Received by all peers', '당시 모든 세션 수신 확인');
    return `${tr('Last post', '마지막 게시')} · ${stamp(record.at)} · ${sent}`;
  }
  load(false);
}

const archiveKey = "oms-snapshots";
const title = (s) => s.name || `${tr("Untitled session", "이름 없는 세션")} · ${s.id.slice(-6)}`;
const excerpt = (entries) => transcript(entries.slice(-20)).slice(-48000);

// Remember identifiers only. Pi's own fork history is not inferred from similar wording.
function branches() {
  try {
    const rows = JSON.parse(sessionStorage.getItem("oms-branches"));
    return Array.isArray(rows) ? rows.filter((r) => Array.isArray(r) && r.length === 3 && r.every((v) => typeof v === "string")).slice(-80) : [];
  } catch { return []; }
}
export function rememberBranch(parent, entry, child) {
  try { sessionStorage.setItem("oms-branches", JSON.stringify([...branches(), [parent, entry, child]].slice(-80))); } catch { /* private browsing */ }
}
export function replies(row, others, all, jump) {
  const links = branches(), sessions = new Map([row, ...others].map((s) => [s.id, s]));
  const tree = h("div.branch-lines"), visited = new Set();
  let root = row.id;
  for (let i = 0; i < links.length; i++) root = links.find(([, , id]) => id === root)?.[0] ?? root;
  function visit(id, depth) {
    if (visited.has(id)) return;
    visited.add(id);
    const session = sessions.get(id);
    tree.append(h("div", null, "　".repeat(Math.min(8, depth)), depth ? "└ " : "", session ? title(session) : id,
      id === row.id ? " ●" : session && tool("Compare sessions", () => compare(row, [session]))));
    for (const [parent, , child] of links) if (parent === id) visit(child, depth + 1);
  }
  visit(root, 0);
  const answers = all.filter((e) => e.kind === "assistant" && e.text).slice(-80).reverse();
  const side = (n) => {
    const text = h("pre.words", { tabindex: 0 });
    const select = h("select", { "aria-label": n ? tr("Right reply", "오른쪽 답변") : tr("Left reply", "왼쪽 답변"), onchange: update },
      answers.map((e, i) => h("option", { value: i, selected: i === n }, `${stamp(e.at)} · ${e.text.slice(0, 60)}`)));
    function update() {
      const e = answers[select.selectedIndex];
      text.textContent = e ? `${e.text}${e.cut ? "\n…" : ""}` : "";
    }
    update();
    return h("section", null, select, text, tool(tr("Jump to reply", "답변으로 이동"), () => { dialog.close(); jump(answers[select.selectedIndex].id); }));
  };
  const dialog = sheet("Reply history", h("p.quiet", null, tr("Draft branches made in this tab · compare loaded replies below.", "이 탭에서 만든 초안 분기입니다. 아래에서 불러온 답변을 비교하세요.")), tree,
    answers.length ? h("div.compare-grid", null, side(Math.min(1, answers.length - 1)), side(0)) : h("p", null, tr("No replies yet", "아직 답변이 없습니다")));
}
export function editAgain(row, e, valid, add, refresh) {
  const input = h("textarea", { rows: 9, "aria-label": tr("Edit and resend") });
  input.value = clean(e.text);
  const before = input.value;
  let sent = false;
  const info = h("p.quiet", { role: "status" });
  const append = tool("Add to draft", () => { if (add(input.value)) dialog.close(); });
  const send = tool("Send", async () => {
    const text = input.value;
    if (!valid() || !row.model || !text.trim() || /^[!/]/.test(text.trim()) || new TextEncoder().encode(text).length > MESSAGE) {
      info.textContent = tr("Use plain text and an unchanged idle session.", "작업이 없는 동일한 세션에서 일반 텍스트를 사용하세요."); return;
    }
    if (!confirm(tr(`Send as a new turn to ${row.model}? Tools may run.`, `${row.model}에 새 메시지를 전송할까요? 도구가 실행될 수 있습니다.`))) return;
    send.disabled = append.disabled = input.readOnly = true;
    info.textContent = tr("Working…");
    const { boot, turn, model } = row;
    try {
      const result = await act(`/sessions/${encodeURIComponent(row.id)}/send`, { id: crypto.randomUUID().replaceAll("-", ""), text, when: "now", target: { boot, turn, model } });
      info.textContent = outcome(result);
      sent = !result.why;
    } catch (err) { info.textContent = `${err.message} · ${tr("Check the session before retrying.", "재시도하기 전에 세션을 확인하세요.")}`; }
    refresh();
  });
  const dialog = sheet("Edit and resend", h("p.quiet", null, tr("New turn · text only. Keeps your current draft and the original message.", "새 메시지로 텍스트만 보냅니다. 현재 초안과 원본은 그대로 유지됩니다.")), input, h("div.tools", null, append, send), info);
  keeps(dialog, () => !sent && input.value !== before);
  input.focus();
}
export function serverLink() {
  const input = h("input", { type: "url", placeholder: "https://…", maxlength: 2048 });
  const status = h("p.quiet", { role: "status" });
  sheet("Preview server", h("p.quiet", null, tr("Open a trusted server reachable from this device. No proxy or port forwarding. localhost is this device.", "현재 기기에서 접근 가능한 신뢰하는 서버만 여세요. 프록시·포트 전달 없이 열며 localhost는 현재 기기입니다.")), input,
    tool(tr("Check address", "주소 확인"), () => {
      try {
        const url = new URL(input.value);
        if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) throw Error();
        status.replaceChildren(h("a", { target: "_blank", rel: "noopener noreferrer", href: url.href }, `${tr("Open", "열기")} ↗ ${url.href}`));
      } catch { status.textContent = tr("Enter an HTTP or HTTPS URL without credentials.", "로그인 정보가 없는 HTTP 또는 HTTPS 주소를 입력하세요."); }
    }), status);
  input.oninput = () => status.replaceChildren();
}

export async function mobilePush(session) {
  const status = h("p.quiet", { role: "status" }, tr("Checking this browser…", "브라우저 확인 중…")), actions = h("div.tools");
  const dialog = sheet(tr("Mobile push"), h("p", null, tr("Notify this device when this Pi finishes or asks a question. One Pi session per browser, up to 8 hours or until Pi reloads. The browser’s push service sees timing, not message contents. On iPhone, open OMS from the Home Screen.", "Pi가 작업을 마치거나 질문하면 이 기기에 알립니다. 브라우저당 한 세션만 지원하며 최대 8시간 또는 Pi를 다시 불러올 때까지 유효합니다. 푸시 서비스에 알림 시각은 노출되지만 본문은 보내지 않습니다. iPhone에서는 홈 화면에서 OMS를 여세요.")), status, actions);
  const service = navigator.serviceWorker;
  const request = async (endpoint, enable) => {
    const r = await act(`/sessions/${encodeURIComponent(session.id)}/push`, { boot: session.boot, endpoint, enable });
    if (r.result !== "ok") throw Error(r.why || tr("Pi changed. Reopen Mobile push.", "Pi가 바뀌었습니다. 모바일 푸시를 다시 여세요."));
    return r;
  };
  try {
    if (!service || !globalThis.PushManager || !globalThis.Notification || !isSecureContext) throw Error(tr("Web Push needs HTTPS and a supported browser or installed web app.", "웹 푸시는 HTTPS와 지원 브라우저 또는 설치된 웹 앱이 필요합니다."));
    let sub = await (await service.getRegistration("/"))?.pushManager.getSubscription();
    const data = await request(sub?.endpoint);
    if (!actions.isConnected || !dialog.open) return;
    const off = tr("Off", "꺼짐"), on = tr("Enabled for this session.", "이 세션의 알림이 켜졌습니다.");
    status.textContent = data.active ? (data.failed ? tr("A recent delivery failed.", "최근 알림 전송에 실패했습니다.") : on) : sub ? tr("Another or expired subscription exists. Turn it off first.", "다른 세션 또는 만료된 구독이 있습니다. 먼저 꺼 주세요.") : off;
    const toggle = tool(sub ? "Turn off on this device" : "Enable push", async () => {
      toggle.disabled = true;
      try {
        if (sub) {
          if (!await sub.unsubscribe()) throw Error(tr("Could not unsubscribe. Check browser permissions.", "구독을 해제하지 못했습니다. 브라우저 권한을 확인하세요."));
          if (data.active) await request(sub.endpoint, false);
          status.textContent = off;
        } else {
          if (await Notification.requestPermission() !== "granted") throw Error(tr("Notification permission not granted.", "알림 권한이 없습니다."));
          await service.register("/push-worker.js", { scope: "/" });
          const registration = await Promise.race([service.ready, new Promise((_, reject) => setTimeout(() => reject(Error(tr("Service worker is not ready.", "서비스 워커가 준비되지 않았습니다."))), 10000))]);
          if (!dialog.open || !actions.isConnected) return;
          sub = await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: data.key });
          try {
            const enabled = await request(sub.endpoint, true);
            if (!enabled.active || enabled.key !== data.key || !actions.isConnected || !dialog.open) throw Error(tr("Session changed. Reopen Mobile push.", "세션이 바뀌었습니다. 모바일 푸시를 다시 여세요."));
          } catch (e) { await sub.unsubscribe(); throw e; }
          status.textContent = on;
        }
        actions.replaceChildren();
      } catch (e) { status.textContent = e.message; }
    });
    actions.append(toggle);
  } catch (e) { status.textContent = e.message; }
}

export function pending(session, initial) {
  const at = { boot: session.boot, turn: session.turn };
  const status = h("p.quiet", { role: "status" }), list = h("div.desk-list");
  const dialog = sheet(tr("Editable queue"), h("p", null, tr("Follow-ups held by the OMS extension in this Pi process. Save during a running turn. Each successful reply releases one. Stop pauses delivery; leaving Pi or reloading clears this list. Native Pi messages are separate.", "작업 중 저장하면 OMS 확장이 후속 질문을 보관하고 답변이 정상 완료될 때마다 하나씩 전송합니다. 작업 중지 시 전송을 멈추고 Pi를 종료하거나 다시 불러오면 목록이 지워집니다. Pi 기본 대기열과는 별개입니다.")), status, list);
  let busy = false, edited = () => false;
  const sent = new Set(); // what saves put there, perhaps: their answers never came
  const ask = (version, rows) => act(`/sessions/${encodeURIComponent(session.id)}/queue`, { at, version, rows });
  keeps(dialog, () => edited());
  async function update(version, rows) {
    if (busy) return;
    busy = true;
    status.textContent = tr("Working…");
    try {
      let data = await ask(version, rows);
      if (data.result === "refused" && sent.size) {
        const now = await ask();
        if (now.result === "ok" && sent.has(JSON.stringify(now.rows))) data = await ask(now.version, rows);
      }
      if (!list.isConnected || !dialog.open) return;
      if (data.result !== "ok") throw Error(data.why || tr("Session changed. Reopen the queue.", "세션이 바뀌었습니다. 대기열을 다시 여세요."));
      status.textContent = tr(`${data.rows.length}/8 ${data.paused ? "paused" : "pending"} · Changes take effect only after Save.`, `${data.rows.length}/8 ${data.paused ? "일시정지" : "대기 중"} · 저장해야 변경 사항이 반영됩니다.`);
      sent.clear();
      const fields = data.rows.map(make), texts = () => JSON.stringify(fields.map((f) => f.value)), saved = texts();
      edited = () => texts() !== saved;
      function make(text) {
        const field = h("textarea", { rows: 3, "aria-label": tr("Follow-up", "이어서 보낼 메시지") });
        field.value = text;
        return field;
      }
      function render() {
        list.replaceChildren(...fields.map((field, i) => h("div", null, field, h("div.tools", null,
          tool("↑", () => { if (!busy) { fields.splice(i - 1, 0, ...fields.splice(i, 1)); render(); keepArrow(list.children[i - 1], -1); } }, !i),
          tool("↓", () => { if (!busy) { fields.splice(i + 1, 0, ...fields.splice(i, 1)); render(); keepArrow(list.children[i + 1], 1); } }, i === fields.length - 1),
          tool("Remove", () => { if (!busy) { fields.splice(i, 1); render(); } })))),
          h("div.tools", null, tool("Add", () => { if (!busy) { fields.push(make("")); render(); } }, fields.length >= 8),
            tool("Add draft", () => { if (!busy) { fields.push(make(initial)); render(); } }, !initial.trim() || fields.length >= 8),
            tool("Save queue", async () => {
              if (busy || !confirm(tr(`Replace the Pi extension queue with ${fields.length} follow-ups? Saved prompts run automatically after successful replies.`, `확장 대기열을 후속 질문 ${fields.length}개로 교체할까요? 답변이 정상 완료될 때마다 자동으로 실행됩니다.`))) return;
              fields.forEach((f) => { f.readOnly = true; });
              await update(data.version, fields.map((f) => f.value));
              fields.forEach((f) => { f.readOnly = false; });
            })));
      }
      render();
    } catch (e) {
      if (rows && e.kind && (!e.told || e.status === 504)) sent.add(JSON.stringify(rows));
      status.textContent = e.message;
    }
    finally { busy = false; }
  }
  update();
}

// Each session checks its own boot, turn, model and billing policy at delivery.
export function askBoth(current, peers, initial, valid) {
  const ready = (s) => s?.model && !s.twice && s.boot && s.state === "idle" && !s.compacting;
  const others = peers.filter((s) => ready(s) && s.model !== current.model).slice(0, 50);
  if (!ready(current) || !others.length) return sheet(tr("Ask two models"), h("p", null, tr("Open two idle sessions in this project with different models selected.", "이 프로젝트에서 서로 다른 모델을 선택한 대기 상태 세션 두 개를 여세요.")));
  const select = h("select", { "aria-label": tr("Second model", "두 번째 모델") }, others.map((s, i) => h("option", { value: String(i) }, `${s.model} · ${title(s)}`)));
  const prompt = h("textarea", { rows: 8, "aria-label": tr("Shared question", "공통 질문") });
  prompt.value = initial;
  const before = prompt.value;
  let sent = false;
  const status = h("div", { role: "status" });
  const send = tool("Send to both", async () => {
    const other = others[Number(select.value)], text = prompt.value;
    if (!valid(other) || !text.trim() || /^[!/]/.test(text.trim()) || new TextEncoder().encode(text).length > MESSAGE) {
      status.textContent = tr("Check the sessions and enter a question, not a command.", "세션을 확인하고 명령 대신 질문을 입력하세요."); return;
    }
    if (!confirm(tr(`Send the same text to ${current.model} and ${other.model}? Both sessions can run tools in this project. One may succeed even if the other refuses.`, `${current.model} 및 ${other.model}에 같은 질문을 보낼까요? 두 세션 모두 이 프로젝트에서 도구를 실행할 수 있으며 한쪽만 성공할 수도 있습니다.`))) return;
    send.disabled = select.disabled = prompt.readOnly = true;
    const pair = [current, other];
    const results = pair.map((s) => h("p", null, `${s.model}: ${tr("sending…", "전송 중…")}`));
    status.replaceChildren(...results);
    await Promise.all(pair.map(async ({ id, boot, turn, model }, i) => {
      try {
        const token = crypto.randomUUID().replaceAll("-", "");
        const r = await act(`/sessions/${encodeURIComponent(id)}/send`, { id: token, text, when: "now", target: { boot, turn, model } });
        results[i].textContent = `${model}: ${outcome(r)}`;
        sent ||= !r.why;
      } catch (e) { results[i].textContent = `${model}: ${e.message} ${tr("Check the session before retrying.", "재시도하기 전에 세션을 확인하세요.")}`; }
    }));
    status.append(tool("Compare replies", () => compare(current, [other])));
  });
  const dialog = sheet(tr("Ask two models"), h("b", null, `${current.model} · ${title(current)}`), select,
    h("p.quiet", null, tr("Text only. The original draft stays unchanged. Each session uses its own conversation history and permissions.", "텍스트만 보냅니다. 원래 초안은 그대로입니다. 각 세션은 자신의 대화 기록과 권한을 사용합니다.")), prompt, send, status);
  keeps(dialog, () => !sent && prompt.value !== before);
}

const assignments = new Map();
const ownerKey = (s) => JSON.stringify([s.id, s.boot, s.directory]);
function assignment(s) {
  const plan = assignments.get(ownerKey(s));
  return plan ? [plan.task.trim(), plan.scope.trim()].filter(Boolean).join(' · ') : '';
}
// Lexical hints, never filesystem resolution: '..' may cross a symlink.
export function scopePath(text, directory) {
  if (!text) return '';
  const tidy = s => (s.startsWith('/') ? '/' : '') + s.split('/').filter(part => part && part !== '.').join('/');
  const path = tidy(text), root = tidy(directory || '');
  if (!path || path === root) return '.';
  const prefix = root === '/' ? root : `${root}/`;
  return root && path.startsWith(prefix) ? path.slice(prefix.length) : path;
}
function overlaps(a, b, directory) {
  const key = text => text.normalize('NFKC').trim().toLowerCase().replace(/\s+/g, ' ');
  if (key(a.task) === key(b.task)) return true;
  const x = scopePath(a.scope.trim(), directory), y = scopePath(b.scope.trim(), directory);
  if (!x || !y) return false;
  if (x === y) return true;
  if ([x, y].some(p => p.split('/').includes('..'))) return false;
  const below = (child, base) => base === '.' ? !child.startsWith('/') : child.startsWith(`${base}/`);
  return below(x, y) || below(y, x);
}
const layoutKey = "oms-split-layout", MAX_PANES = 6;
const toolKinds = ['agents', 'board', 'project', 'terminal', 'files', 'review', 'viewer', ...cliNames.keys()];
const toolKey = (kind, slot) => cliNames.has(kind) && Number.isInteger(slot) && slot >= 2 && slot <= MAX_PANES ? `tool:${kind}:${slot}` : `tool:${kind}`;
const maxCells = MAX_PANES + toolKinds.length + 5 + MAX_PANES - 1;
const terminalKey = slot => slot ? `tool:terminal:${slot}` : toolKey('terminal');
const groups = new Map(); // Keyed by the current route, not the owning project.
let lastClosed = [];
// Moving even the first pane preserves the other chats and their recency.
function insertGroup(group) {
  const moved = new Set(group.panes.map(p => p.id));
  const older = [...groups.values()];
  groups.clear();
  for (const old of older) {
    const panes = old.panes.filter(p => !moved.has(p.id));
    if (panes.length < 2) continue;
    const active = panes.some(p => p.id === old.active) ? old.active : panes[0].id;
    const stays = t => panes.some(p => p.id === t?.id);
    groups.set(panes[0].id, panes.length === old.panes.length ? old : { ...old, panes, active,
      tools: Array.isArray(old.tools) ? old.tools.filter(stays) : undefined, panel: stays(old.panel) ? old.panel : undefined });
  }
  groups.set(group.panes[0].id, group);
  if (groups.size > 16) groups.delete(groups.keys().next().value);
}
const membership = id => [...groups.values()].find(g => g.panes.some(p => p.id === id));
try {
  const raw = sessionStorage.getItem(layoutKey);
  if (raw && raw.length <= 65536) {
    const saved = JSON.parse(raw);
    for (const group of (Array.isArray(saved) ? saved.slice(-16) : [saved])) {
      const { panes, active } = group ?? {};
      if (!Array.isArray(panes) || panes.length < 2 || panes.length > MAX_PANES || JSON.stringify(group).length > 4094 ||
          !panes.every((s) => typeof s?.id === "string" && typeof s.boot === "string" && (s.project === null || typeof s.project === "string")) ||
          new Set(panes.map((s) => s.id)).size !== panes.length || !panes.some((s) => s.id === active)) continue;
      insertGroup(group);
    }
  }
} catch { /* Storage is optional. */ }
function saveGroups() {
  try {
    if (groups.size) sessionStorage.setItem(layoutKey, JSON.stringify([...groups.values()]));
    else sessionStorage.removeItem(layoutKey);
  } catch { /* Keep this page's groups in memory. */ }
}
function remember(panes, active) {
  lastClosed = [];
  const previous = membership(panes[0].id);
  const panel = previous?.panel;
  const owner = previous?.panes.find(p => p.id === panel?.id);
  const group = { panes, active };
  if (Number.isFinite(previous?.ratio)) group.ratio = previous.ratio;
  if (Array.isArray(previous?.tiles)) group.tiles = previous.tiles;
  if (previous?.cuts && typeof previous.cuts === 'object') group.cuts = previous.cuts;
  if (Array.isArray(previous?.order)) group.order = previous.order.slice(0, maxCells).filter(id => panes.some(p => p.id === id) || id === null || /^tool:terminal:\d{1,2}$/.test(id) || toolKinds.some(k => toolKey(k) === id || cliNames.has(k) && id === toolKey(k, Number(String(id).split(':')[2]))));
  if (Array.isArray(previous?.tools)) group.tools = previous.tools.filter(t => panes.some(p => p.id === t?.id && previous.panes.some(old => old.id === p.id && old.boot === p.boot && old.project === p.project)));
  if (owner && panes.some(p => p.id === owner.id && p.boot === owner.boot && p.project === owner.project)) group.panel = panel;
  insertGroup(group);
  saveGroups();
}
export function clearSplits() { assignments.clear(); groups.clear(); lastClosed = []; saveGroups(); }
const samePane = (a, b) => a && b && !b.twice && a.id === b.id && a.boot === b.boot && a.project === (b.project_id ?? null);
export function savedSplit(row) {
  const group = groups.get(row.id);
  return samePane(group?.panes[0], row) ? group : null;
}
export function restoreSplit(row, sessions) {
  const group = savedSplit(row);
  if (!group || !group.panes.slice(1).some((p) => sessions.some((s) => samePane(p, s)))) return null;
  return group.active;
}
function groupBox(rows, projects = [], button, dismiss, unavailable = false, owners = rows.map(s => s.project_id), extra = []) {
  const size = rows.length + extra.length;
  const name = tr(`Split chat · ${size}`, `분할 대화 · ${size}`);
  const ids = new Set(owners.filter(Boolean));
  const same = ids.size === 1 && owners.every(Boolean);
  const project = id => projects.find(p => p.id === id)?.name || id || tr("Unassigned", "소속 미확인");
  const scope = same ? project(owners[0]) : ids.size > 1 ? tr(`${ids.size} projects`, `프로젝트 ${ids.size}개`) : tr("Project unknown", "프로젝트 미확인");
  const items = rows.map((s, i) => {
    const tag = !same && s ? project(s.project_id) : null;
    const item = button(s, i, tag);
    if (unavailable && tag) item.append(h("span.split-project", { title: s.directory || tag }, tag));
    return item;
  });
  return h("section.split-group", { "data-key": "split-group", "aria-label": name },
    h("strong", {class:same && !unavailable ? 'local-split' : null}, h("span.split-scope", { title: scope }, scope),
      dismiss && h("button.forget-split", { type: "button", "aria-label": tr("Close split chat", "분할 닫기"), onclick: dismiss }, "×")),
    unavailable ? items : h("ul.proj-sessions", null, items, extra));
}
// Active panes take precedence over recent saved groups, including mixed-project groups.
// A temporary target, separate from the project rows so dropping on a name
// never detaches a chat. The existing × action remains the keyboard alternative.
export function detachTarget(s, kind, detach) {
  const group = membership(s.id);
  if (!group?.panes.some(p => samePane(p, s))) return;
  const zone = h('div.detach-chat', null, icon('sessions'), tr('Detach chat', '단독 대화로 분리'));
  const rect = document.getElementById('switcher')?.getBoundingClientRect();
  if (rect?.width) { zone.style.left = `${rect.left + 10}px`; zone.style.width = `${Math.max(145, rect.width - 20)}px`; }
  const clear = () => { zone.remove(); document.removeEventListener('dragend', clear, true); };
  zone.ondragover = e => {
    if (!e.dataTransfer.types.includes(kind)) return;
    e.preventDefault(); e.dataTransfer.dropEffect = 'move'; zone.classList.add('over');
  };
  zone.ondragleave = () => zone.classList.remove('over');
  zone.ondrop = e => {
    if (!e.dataTransfer.types.includes(kind)) return;
    e.preventDefault(); e.stopPropagation(); clear();
    if (membership(s.id) === group) detach();
  };
  document.addEventListener('dragend', clear, true);
  document.body.append(zone);
  return clear;
}
export function detachSaved(s) {
  const group = membership(s.id);
  if (!group?.panes.some(p => samePane(p, s))) return;
  const panes = group.panes.filter(p => p.id !== s.id);
  if (panes.length < 2) { groups.delete(group.panes[0].id); saveGroups(); }
  else remember(panes, group.active === s.id ? panes[0].id : group.active);
}

// A drop extends one group. Moving a member out of another group requires
// the explicit picker, which explains the effect on the original group.
export function joinSessions(from, to, sessions, current, extend) {
  if (!from || !to || from.id === to.id) return;
  const a = membership(from.id), b = membership(to.id);
  if (a && b) {
    if (a !== b) alert(tr('Use + to move a conversation between groups.', '그룹 간 이동은 ＋에서 대화를 선택하세요.'));
    return;
  }
  const group = a ?? b;
  const host = a || (!b && current === from.id) ? from : to;
  const peer = host === from ? to : from;
  const panes = group?.panes ?? [{ id: host.id, boot: host.boot, project: host.project_id ?? null }];
  if (panes.some(p => !samePane(p, sessions.find(s => s.id === p.id)) || sessions.filter(s => s.id === p.id).length !== 1)) {
    alert(tr('Check unavailable conversations before adding a pane.', '연결되지 않은 분할 대화를 먼저 확인하세요.'));
    return;
  }
  if (panes.some(p => p.id === current) && extend) { extend(peer); return; }
  if (panes.length >= MAX_PANES) { alert(tr('Remove a pane first (6 maximum).', '먼저 분할 창 하나를 닫아 주세요(최대 6개).')); return; }
  remember([...panes, { id: peer.id, boot: peer.boot, project: peer.project_id ?? null }], peer.id);
  return panes[0].id;
}
export function* splitLayouts(sessions, taken = new Set()) {
  if (!groups.size) return;
  const byId = new Map(sessions.map((s) => [s.id, s]));
  for (const [route, group] of [...groups].reverse()) {
    const { panes } = group;
    if (panes.some((p) => taken.has(p.id))) continue;
    const rows = panes.map((p) => samePane(p, byId.get(p.id)) ? byId.get(p.id) : null);
    const live = panes.filter((_, i) => rows[i]);
    const available = live.length >= 2;
    if (available) for (const row of rows) if (row) taken.add(row.id);
    const order = Array.isArray(group.order) ? group.order : [];
    const rank = p => order.includes(p.id) ? order.indexOf(p.id) : order.length;
    const sorted = panes.slice().sort((a,b) => rank(a) - rank(b));
    yield { rows:sorted.map(p => rows[panes.indexOf(p)]), panes:sorted, available, active: group.active, tools: group.tools, order,
      select(s) {
        if (!available || groups.get(route) !== group || !s || !rows.includes(s)) return null;
        // Any surviving peer can host the group; never substitute a restarted session.
        // remember replaces the old group, carrying its panel along with the owner.
        // A partial session list can change the route, not the saved membership.
        remember([live[0], ...panes.filter(p => p !== live[0])], s.id);
        return rows.find(Boolean);
      },
      forget() {
        if (groups.get(route) !== group) return;
        groups.delete(route); saveGroups();
      },
    };
  }
}
export function splitMembers(rows, tools, order, keys, include) {
  const apps = [];
  for (const tool of Array.isArray(tools) ? tools : []) {
    const s = rows.find(s => s && s.id === tool?.id);
    if (!s) continue;
    const shell = tool.tab === 'terminal';
    const app = shell ? terminalApp(s,tool.detached) : cliNames.has(tool.tab) && appAt(s.project_id,tool.tab,tool.app);
    const key = shell ? terminalKey(tool.detached) : toolKey(tool.tab,tool.slot);
    if (!app || apps.some(a => a.key === key) || !include(app)) continue;
    apps.push({app, tool, s, key});
  }
  const all = [...keys, ...apps.map(a => a.key)];
  const ids = [...new Set([...(Array.isArray(order) ? order : []).map(id => id ?? apps[0]?.key).filter(id => all.includes(id)), ...all])];
  const chats = ids.filter(id => !id.startsWith('tool:terminal'));
  return {apps, all, ids, number:key => chats.indexOf(key) + 1, focus(tool) {
    for (const t of Array.isArray(tools) ? tools : []) if (t && typeof t === 'object') t.active = t === tool;
  }};
}
export function* conversationLayouts(sessions) {
  const taken = new Set();
  for (const group of splitLayouts(sessions,taken)) if (group.available) yield group;
  for (const s of sessions) {
    if (s.twice || taken.has(s.id)) continue;
    const saved = savedChatTools(s);
    if (saved?.tools?.length) yield {rows:[s], panes:[{id:s.id,project:s.project_id}], active:s.id, tools:saved.tools, order:saved.order, select:() => s};
  }
}
export function* savedGroups(sessions, projects, taken, resume, redraw, item, savedTools, include, appMenu) {
  function entries(rows, tools, open, order, keys) {
    const {apps, all, ids, number, focus} = splitMembers(rows,tools,order,keys,include);
    const extra = apps.map(({app,tool,s,key}) => cliItem(app, number(key) || null, () => {
        focus(tool); open(s);
      }, false, appMenu));
    return {extra, number, arrange(box) {
      const list = box.querySelector('ul');
      if (list && extra.length) {
        const items = [...list.children];
        for (const key of ids) list.append(items[all.indexOf(key)]);
      }
      return box;
    }};
  }
  for (const { rows, panes, available, select, forget, tools, order } of splitLayouts(sessions, taken)) {
    const layout = entries(rows, available && include ? tools : [], s => { const first = select(s); if (first) resume(first); }, order, panes.map(p => p.id));
    const owners = panes.map(p => p.project);
    const box = groupBox(rows, projects, (s, i, tag) => {
      if (!available || !s) {
        const offline = h("button", { type: "button", "data-key": panes[i].id, disabled: true },
          h("small", null, i + 1), h("span", null, s ? title(s) : tr("Unavailable", "연결 안 됨")));
        return available ? h("li", null, offline) : offline;
      }
      return item(s, { project: tag, number: layout.number(s.id), select() {
        const primary = select(s);
        if (!primary) return;
        document.querySelector("#switcher:popover-open")?.hidePopover();
        resume(primary);
      } });
    }, () => { forget(); redraw(); }, !available, owners, layout.extra);
    layout.arrange(box);
    box.dataset.key = `saved-split:${panes[0].id}`;
    yield { box, rows: available ? rows : [], owners: available ? owners : [] };
  }
  if (!savedTools || !include) return;
  for (const s of sessions) {
    if (s.twice || taken.has(s.id)) continue;
    const saved = savedTools(s);
    const layout = entries([s], saved?.tools, resume, Array.isArray(saved?.order) ? saved.order : [], [s.id]);
    if (!layout.extra.length) continue;
    const box = groupBox([s], projects, () => item(s, {number:layout.number(s.id), select:() => resume(s)}), null, false, undefined, layout.extra);
    layout.arrange(box);
    box.dataset.key = `cli-split:${s.id}`;
    yield {box, rows:[s], owners:[s.project_id]};
  }
}

export function conversationPicker(source, { sessions, project, valid, add, full, exclude }) {
  const same = s => !!source.project_id && s.project_id === source.project_id;
  const candidates = full ? [] : sessions().filter(s => s.id !== source.id && s.boot && !s.twice && !exclude?.(s)).sort((a,b) => same(b) - same(a));
  const caption = full ? tr('6 of 6', '6개 중 6개') : !candidates.length ? tr('No other open sessions', '다른 열린 세션이 없습니다')
    : tr(`Search conversations · ${candidates.length}`, `대화 검색 · ${candidates.length}`);
  return h('button.search-chats', { type: 'button', disabled: !candidates.length, onclick: e => {
    const dialog = e.currentTarget.closest('dialog');
    const rows = candidates.map(s => {
      const n = membership(s.id)?.panes.length;
      const move = !n ? '' : n === 2 ? tr('Move from split · ungroups pair', '다른 분할에서 이동 · 기존 두 창 분리') : tr(`Move from split · ${n} → ${n - 1}`, `다른 분할에서 이동 · ${n} → ${n - 1}`);
      const scope = same(s) ? tr('Same project', '같은 프로젝트') : project(s.project_id) || s.project_id || tr('Unassigned', '소속 미확인');
      const details = [s.pid ? `PID ${s.pid}` : s.id, scope, s.model, s.directory].filter(Boolean).join(' · ');
      return { s, move, details, key: searchText([details, project(s.project_id), title(s), s.id, s.terminal].join(' ')) };
    });
    const status = h('small', { role: 'status' });
    quickList(document.getElementById('quick'), {
      label: tr('Add conversation', '대화 추가'), placeholder: tr('Chat, project, model or ID…', '대화, 프로젝트, 모델 또는 ID…'), emptyText: tr('No results', '검색 결과 없음'),
      tools: () => h('div.jump-filters', null, status),
      search(query) {
        const words = query.split(/\s+/);
        const hits = rows.filter(r => words.every(word => r.key.includes(word)));
        const exact = r => searchText(r.s.id) === query || String(r.s.pid) === query;
        status.textContent = hits.length > 40 ? tr(`First 40 of ${hits.length} · Refine search`, `${hits.length}건 중 첫 40건 · 검색어를 더 입력하세요`) : '';
        return hits.sort((a, b) => exact(b) - exact(a)).slice(0, 40);
      },
      render: ({ s, move, details }) => h('span', null, h('b', null, title(s)), move && h('small', null, move), h('small', null, details)),
      valid({ s }) {
        if (valid() && !exclude?.(s) && sameSession(s, sessions())) return true;
        status.textContent = tr('Session changed. Choose again.', '세션이 바뀌었습니다. 다시 선택하세요.');
        return false;
      },
      open: ({ s }) => { dialog.close(); add(s); },
    });
  } }, icon('search'), caption);
}

export function nativeMenu(project, pi) {
  const dialog = sheet(tr('Open session', '세션 열기'), h('div.desk-list', null,
    pi && rawTool('Pi', () => { dialog.close(); pi(); }),
    [...cliNames].map(([program, name]) => {
      const go = wanted => () => { dialog.close(); location.hash = to.chat(project, program, wanted); };
      const runs = appAt(project, program);
      return [rawTool(runs ? [name, h('small.quiet', null, ' · ', runs.title || tr('open', '열려 있음'))] : name, go(runs?.reference)),
        runs && rawTool(tr(`Another ${name}`, `${name} 새로 열기`), go('new'))];
    })));
}

export function addPane(s, { project, allowed, valid, panel, conversations, actions, board, partial, full }) {
  const action = (tab, glyph, name, run, disabled = false) => h('button', { type: 'button', 'data-pane': tab, disabled, onclick: () => {
    chooser.close();
    if (valid()) { if (run) run(); else panel(tab); }
  } }, icon(glyph), name);
  const chooser = sheet(tr('Add pane', '창 추가'), h('div.split-choices', null,
    partial && h('p.note.warn', null, tr('Some saved chats are unavailable. Reopen the split to check again. Adding or removing a chat saves only the open chats.', '저장된 일부 대화에 연결할 수 없습니다. 분할을 다시 열면 재확인합니다. 대화를 추가하거나 빼면 열린 대화만 저장됩니다.')),
    h('small.quiet', null, project || s.directory || s.id, ' / ', title(s)), conversations,
    allowed && h('div.cli-choices', { role:'group', 'aria-label':tr('Subscription CLI', '구독 CLI') },
      [...cliNames].map(([key, name]) => action(key, 'terminal', name))),
    h('div.pane-actions', null,
      action('terminal', 'terminal', tr('Terminal', '터미널'), null, !allowed),
      allowed && s.project_id && action('board', 'agents', tr('Project board', '프로젝트 게시판')),
      action('agents', 'agents', tr('Agents', '에이전트')),
      action('project', 'projects', tr('Project', '프로젝트'), null, !s.project_id),
      allowed && [action('files', 'file', tr('Project files')), action('review', 'branch', tr('Review project changes', '프로젝트 변경 검토'))],
      action('gallery', 'clusters', tr('Gallery'), actions.gallery),
      action('goals', 'check', tr('Goals', '목표'), () => { const side = panel('agents'); if (side) side.agentView = 'board'; }),
      board && action('board', 'agents', tr('Team board', '상황판'), board),
      actions.start && action('new', 'plus', tr('New session'), actions.start, full),
      action('layouts', 'sessions', tr('Layouts', '레이아웃'), actions.layouts)),
    allowed && h('small.quiet', null, tr('Terminal opens a host shell.', '이 컴퓨터의 사용자 권한으로 터미널을 엽니다.'))));
  return chooser;
}

export function splitChat(current, sessions, alive, writable, peer, primary) {
  const saved = primary.initialTool ? null : membership(current.id);
  const pair = primary.initialTool?.pair;
  const prior = saved?.panes ?? (primary.initialTool ? [] : lastClosed);
  const others = sessions.filter(s => s.boot && !s.twice && s.id !== current.id);
  const panels = new Map(), grid = h("div.split-grid"), tabs = h("div.split-tabs", { role: "group", "aria-label": tr("Switch pane", "분할 창 전환") });
  // Blurring the editor on press would restore the split bar before the click lands.
  tabs.onkeydown = tabKeys;
  tabs.onmousedown = e => {
    if (e.button === 0 && e.target.closest('button') && document.activeElement?.matches('.write textarea')) e.preventDefault();
  };
  tabs.onclick = e => e.target.closest('button')?.focus({ preventScroll: true });
  const label = (s) => `${title(s)} · ${s.model || "?"} · ${s.directory || s.project_id || s.id}`;
  // A pane can report a restart before the next session list arrives.
  const replaced = new Map();
  const recoverable = d => !panels.has(d.id) && (replaced.get(d.id) === d.boot || !primary.sessions().some(s => s.id === d.id && s.boot === d.boot && !s.twice));
  const info = h("small.quiet.split-count", { role: "status" });
  const chats = () => [...panels.values()].filter(p => p.s);
  const toolPanes = () => [...panels.values()].filter(p => p.side);
  const selectedChat = () => panels.get(focus)?.source ?? panels.get(focus);
  const currentTool = () => panels.get(focus)?.side ? panels.get(focus) : toolPanes().at(-1);
  const conversations = () => displayOrder().filter(p => p.s || cliNames.has(p.side.tab));
  const number = id => conversations().findIndex(p => paneId(p) === id) + 1;
  const problem = p => { const { error, delivery } = (p.view ?? primary).summary(); return error || delivery; };
  const count = () => chats().length;
  const cells = () => panels.size - Number(!!panels.get(toolKey('terminal'))?.node.querySelector('.console.below:not(.expanded)') && trayAvailable());
  const trayAvailable = () => main?.parentNode?.clientWidth >= 740 && matchMedia('(min-width: 1001px) and (min-height: 660px)').matches;
  let focus, timer, chooser, paused = false;
  const optionsLabel = tr("Split options", "분할 설정");
  const pauseLabel = tr("Pause periodic checks", "주기 갱신 중지");
  const pause = rawTool(pauseLabel, () => {
    paused = !paused;
    pause.textContent = paused ? tr("Resume periodic checks", "주기 갱신 재개") : pauseLabel;
    more.toggleAttribute("data-paused", paused);
    more.replaceChildren(icon(paused ? "pause" : "adjust"));
    more.title = paused ? `${optionsLabel} · ${tr("Periodic checks paused", "주기 갱신 중지됨")}` : optionsLabel;
    more.setAttribute("aria-label", more.title);
    if (!paused) refresh();
  });
  const close = rawTool([icon('panelClose'), tr('Close split chat','분할 닫기')], primary.close);
  close.title = tr("Close split chat", "분할 닫기");
  close.setAttribute("aria-label", close.title);
  const addLabel = tr("Add pane", "창 추가");
  const plus = h("button.split-add", { type: "button", title: addLabel, "aria-label": addLabel, onclick: menu }, "＋");
  const boardLabel = tr("Team board", "상황판");
  const board = h("button.split-board", { type: "button", title: boardLabel, "aria-label": boardLabel, onclick: showBoard }, icon("agents"), h("span", null, boardLabel));
  const more = h("button.split-more", { type: "button", title: optionsLabel, "aria-label": optionsLabel, "aria-haspopup": "dialog", onclick: () => {
    const actions = h('div.tools.split-options', null, board, layouts, close);
    actions.addEventListener('click', e => { if (e.target.closest('button')) dialog.close(); }, true);
    const dialog = sheet(optionsLabel, actions, arrangements(() => dialog.close()),
      h('details', {open:true}, h('summary', null, tr('Periodic checks', '주기 갱신')),
        h("p.quiet", null, tr("Check all chats every 3 seconds. Pausing these checks does not stop Pi or live events in the selected chat.", "3초마다 모든 대화를 갱신합니다. 주기 갱신을 멈춰도 Pi 작업과 선택한 대화의 실시간 알림은 계속됩니다.")),
        h("div.tools", null, pause, tool("Refresh", () => { dialog.close(); refresh(); }))));
  } }, icon("sessions"));
  const attention = h("button.split-attention", { type: "button", hidden: true, onclick: () => {
    const waiting = chats().filter(asking);
    if (waiting.length === 1 && !conflicts.size && !chats().some(problem)) visitQuestion(waiting[0]);
    else showBoard();
  } });
  const layouts = h("button.split-layouts", { type: "button", title: tr("Layouts", "레이아웃"), "aria-label": tr("Layouts", "레이아웃"), onclick: () => (panels.get(focus)?.view ?? panels.get(focus)?.source?.view ?? primary).layouts() }, icon("sessions"));
  layouts.append(tr('Layouts','레이아웃'));
  const tools = [plus, more, attention, info];
  const bar = h("div.split-bar", { role: "group", "aria-label": tr("Split controls", "분할 화면 조작") }, tools);
  function menu() {
    const source = selectedChat();
    const s = source.s;
    const owner = source.view ?? primary;
    const valid = () => open() && panels.get(s.id) === source && !owner.summary().replaced;
    chooser = addPane(s, { project: primary.project(s.project_id), valid, partial, full: count() >= MAX_PANES,
      panel: tab => {
        if (!cliNames.has(tab) || !toolPanes().some(p => p.side.tab === tab && p.source.s.project_id === s.project_id)) return showTool(source, tab);
        const next = apps().find(a => !a.terminal && a.project === s.project_id && a.program === tab && !toolPanes().some(p => p.side.app === a.reference));
        return showTool(source, tab, null, false, false, null, next?.reference ?? 'new');
      }, board: showBoard, allowed: primary.allowed(s), conversations: choices(s),
      actions: owner.paneActions(r => { if (valid()) add(r); }) });
  }
  // Store presentation only, never a shell handle, a file, a run or a query.
  function keepTools() {
    if (mounting || !open()) return;
    // Never restore an inspection, document or live shell from layout metadata. The name of an
    // app is no handle for input; with it the pane does not take up another one of its kind.
    const entries = toolPanes().filter(p => p.side.open).map(({ side, source, key }) => ({
      id:source.s.id, tab:side.savedTab, app:cliNames.has(side.tab) ? side.app : undefined, viewer:side.tab === 'viewer', active:focus === key, pinned:!!side.pinned,
      slot:side.chatSlot, detached:side.detached, bottom:side.tab === 'terminal' && !!side.bottom, height:side.trayHeight
    }));
    if (count() === 1) {
      primary.initialTool?.saveTools(entries, tiles, order, cuts);
      return;
    }
    const group = savedSplit(current);
    if (!group || partial || JSON.stringify(group.tools) === JSON.stringify(entries)) return;
    delete group.panel;
    group.tools = entries;
    saveGroups();
  }
  function dropTool(key, replacing = false) {
    const p = panels.get(key);
    if (!p) return false;
    const restore = p.node.contains(document.activeElement) || document.activeElement === p.tab || focus === key;
    const tab = p.side.tab;
    if (tab === 'terminal') {
      p.side.forgetShell();
      if (!p.side.detached) for (const other of toolPanes()) if (other.side.detached) dropTool(other.key,true);
      delete p.side.separate; delete p.side.splitTerminal;
    }
    panels.delete(key); p.close(); p.node.remove(); p.tab.remove();
    if (replacing) return true;
    keepTools();
    if (primary.initialTool && count() === 1) {
      queueMicrotask(() => { if (open() && panels.size === 1) primary.finishTool(tab, restore); });
    }
    arrange(panels.has(focus) ? focus : p.source.s.id); primary.changed();
    if (restore && focus === p.source.s.id && panels.size > 1) {
      const host = p.source.node ?? main;
      const target = [host.querySelector(`.top [data-tab="${tab}"]`), host.querySelector("h1"), plus].find(el => el?.offsetWidth);
      target?.focus({ preventScroll: true });
    }
    return true;
  }
  function splitTerminal(source, side) {
    const stack = panels.get(terminalKey())?.side;
    if (!stack || stack.busy || side.busy || !side.pane || side.error || !primary.allowed(source.s)) return;
    if (side.detached) {
      const row = stack.shells?.find(r => r.pane === side.pane);
      dropTool(terminalKey(side.detached));
      arrange(terminalKey());
      if (row) stack.shell(row.slot,row.pane,true);
      return;
    }
    const rows = stack.visibleShells(), row = rows.find(r => r.pane === side.pane), next = rows.find(r => r !== row);
    if (!row || !next) return;
    if (toolPanes().filter(p => p.side.detached).length >= 5) return alert(tr('Up to six terminal panes.', '터미널은 6개까지 분리할 수 있습니다.'));
    const pane = showTool(source,'terminal',null,false,true,null,null,row.slot,row.pane.slice(0,24));
    if (!pane) return;
    stack.bottom = false;
    stack.shell(next.slot,next.pane,true);
    setTiles(fitTree(displayOrder().map(paneId)));
    keepTools();
  }
  function showTool(source, tab, file, follow = false, restore = false, adopt, app, detached, prefix, slot) {
    if (!open() || !source || !panels.has(source.s.id)) return;
    // Restoring a CLI mounts only its frame until render() has checked the current login and session.
    if (!adopt && ((!restore && cliNames.has(tab)) || ["terminal", "review", "files"].includes(tab)) && !primary.allowed(source.s) && !(restore && primary.unsure())) return;
    if (!toolKinds.includes(tab)) return;
    if (cliNames.has(tab)) {
      const chats = toolPanes().filter(p => cliNames.has(p.side.tab));
      const existing = chats.find(p => p.side.tab === tab && p.source.s.project_id === source.s.project_id && app !== 'new' && (!app || app === (p.side.cli?.reference() ?? p.side.app)));
      if (existing) {
        if (!follow) { grid.classList.remove('focused'); arrange(existing.key); }
        return existing.side;
      }
      if (chats.length >= MAX_PANES) {
        if (!restore) alert(tr('Close a CLI pane first (6 maximum).', 'CLI 창을 먼저 하나 닫아 주세요(최대 6개).'));
        return;
      }
      // Keep the original unsuffixed key for old layouts. Slots survive closing a sibling.
      if (!restore && panels.has(toolKey(tab))) {
        slot = 2;
        while (panels.has(toolKey(tab,slot)) && slot < MAX_PANES) slot++;
      }
    }
    const utility = detached ? terminalKey(detached) : toolKey(tab,slot), old = panels.get(utility);
    if (old && source !== old.source) dropTool(utility, true);
    if (!follow) grid.classList.remove("focused");
    if (!panels.has(utility)) {
      const side = adopt ?? primary.console(), s = source.s;
      if (app) side.app = app;
      if (cliNames.has(tab)) side.chatSlot = slot;
      const node = h("section.split-pane.split-tool", { 'data-tool':tab }), host = h("div.with-console");
      const button = rawTool("", () => arrange(utility));
      const enter = () => { if (open() && focus !== utility && panels.get(utility)?.node === node) choose(utility); };
      node.addEventListener("focusin", enter); node.addEventListener("click", enter, true);
      node.append(host); tabs.append(button); grid.append(node);
      if (!adopt) { side.of(s.project_id ?? null); side.render(primary.allowed(s), s.id, false); }
      if (tab === 'terminal') {
        side.detached = detached;
        side.returningShell(s, restore);
        side.splitTerminal = () => { if (valid()) splitTerminal(source,side); };
        if (detached) {
          side.reconnect = prefix || side.reconnect;
          side.terminalPrefix = side.reconnect;
          side.endedTerminal = row => {
            const stack = panels.get(terminalKey())?.side;
            if (stack?.shells) stack.shells = stack.shells.filter(r => r.pane !== row.pane);
          };
        } else side.separate = row => {
          const other = panels.get(terminalKey(row.slot))?.side;
          return other?.terminalPrefix && row.pane.startsWith(other.terminalPrefix);
        };
        side.dismissEmpty = () => { if (open() && panels.get(utility)?.side === side) dropTool(utility); };
      }
      const owner = source.view ?? primary;
      const valid = () => open() && panels.get(utility)?.side === side && !owner.summary().error && owner.summary().row?.boot === s.boot;
      if (cliNames.has(tab)) side.chatNumber = () => number(utility);
      side.layouts = owner.layouts;
      side.rememberWidth = keepTools;
      side.openTool = kind => { if (valid()) showTool(source, kind); };
      side.placeTool = () => { if (panels.get(utility)?.side === side) arrange(utility); };
      side.followSelection = () => {
        // Focusing the pin button selected the tool, not a different conversation.
        const target = panels.get(savedSplit(current)?.active);
        if (!target || target === source || !side.follows || side.expanded || grid.classList.contains('focused')) return;
        choose(target.s.id, true);
        arrange(utility);
        const next = panels.get(utility);
        next.render();
        next.node.querySelector('[data-action=pin]')?.focus({ preventScroll: true });
      };
      side.edit = path => { if (valid() && primary.allowed(s)) owner.edit(path); };
      side.handoff = text => { if (valid()) handoff(s, text); };
      side.returnOwner = () => { if (open() && panels.get(s.id) === source) { arrange(s.id); (source.node ?? main).querySelector("h1")?.focus({ preventScroll: true }); } };
      side.showChat = target => {
        if (!open() || panels.get(utility)?.side !== side || !panels.has(target.id)) return false;
        return jumpTo(target.id);
      };
      side.feed = () => owner.feed();
      side.compose = (text) => valid() && owner.compose(text);
      if (!detached && source.preferences?.[tab]) Object.assign(side, source.preferences[tab]);
      side.shareScreen = () => owner.shareScreen(side);
      panels.set(utility, { key:utility, source, side, node, tab: button, read() {}, close() {
        source.lastTab = side.tab;
        side.close();
        if (adopt) primary.releaseTool();
        const { positions, agentView, query, stage, team, bottom, trayHeight, loose } = side;
        if (!detached) (source.preferences ??= {})[tab] = { positions, agentView, query, stage, team, bottom, trayHeight, loose };
      }, render() {
        if (!side.open || owner.summary().replaced || owner.summary().row?.boot && owner.summary().row.boot !== s.boot) return dropTool(utility);
        // A restored document list can resolve after its fallback pane has mounted.
        if (adopt && side.tab === 'viewer' && tab !== side.tab) {
          panels.delete(utility); node.remove(); button.remove();
          showTool(source, side.tab, null, false, true, side);
          keepTools();
          return;
        }
        side.owner = `${primary.project(s.project_id) || s.directory || "Pi"} / ${title(owner.summary().row ?? s)}`;
        const next = side.render(adopt ? primary.localAllowed() : primary.allowed(s), s.id, false);
        if (side.previewScreen) side.previewScreen(side.allowed ? side.frame : null);
        if (host.firstChild) morph(host.firstChild, next); else host.append(next);
        const name = cliNames.get(side.tab) ?? tr(({ agents: "Agents", board: "Board", terminal: "Terminal", project: "Project", viewer: "Viewer", files: "Project files", review: "Review" })[side.tab]);
        const shell = side.tab === "terminal";
        button.textContent = cliNames.has(side.tab) ? `${number(utility)} · ${side.cli?.title() || name}`
          : `${name}${detached ? ` ${detached}` : ''} · ${shell ? primary.project(s.project_id) || s.project_id : title(owner.summary().row ?? s)}`;
        button.title = shell ? primary.root(s.project_id) || button.textContent : button.textContent;
        node.setAttribute("aria-label", button.textContent);
      } });
    }
    const p = panels.get(utility);
    if (!adopt) {
      if (tab === "viewer" && file) p.side.preview(file);
      else if (!old || old !== p || file || tab === 'terminal') p.side.show(tab, restore, file);
    }
    if (!follow) arrange(utility);
    if (!restore) keepTools();
    primary.changed();
    // On a phone the chat makes room, and the button that was pressed goes with it.
    if (!follow && !restore && !document.activeElement.offsetWidth)
      p.node.querySelector('.console-head .panel-owner, .console-head [aria-pressed="true"]')?.focus({ preventScroll: true });
    return p.side;
  }
  function handoff(s, text) {
    if (!text?.trim() || new TextEncoder().encode(text).length > MESSAGE) return alert(tr('Select up to 256 KiB.', '256 KiB 이내로 선택하세요.'));
    const peers = chats().filter(p => p.s.id !== s.id && s.project_id && s.project_id === p.s.project_id);
    const dialog = sheet(tr("Hand off to draft", "다른 대화 초안에 인계"), h("p.quiet", null, tr("Same project only · check for secrets. Nothing is sent.", "같은 프로젝트만 가능 · 민감한 내용을 확인하세요. 전송하지 않습니다.")),
      h("pre.words", null, text), !peers.length && tr("No other conversation in this project.", "같은 프로젝트의 다른 대화가 없습니다."),
      h("div.desk-list", null, peers.map(p => rawTool(`${title(p.s)} · ${p.s.id}`, () => {
        const valid = [s, p.s].every(r => {
          const source = panels.get(r.id), summary = (source?.view ?? primary).summary();
          return source?.s === r && !summary.error && summary.row?.boot === r.boot && summary.row.project_id === s.project_id;
        });
        if (open() && valid && writable() && p.quote(s, text)) dialog.close();
        else alert(tr("Draft unavailable", "초안에 추가할 수 없습니다"));
      }))));
  }
  let boardUpdate;
  const conflicts = new Map();
  function asking(p) {
    const { row, error, replaced } = (p.view ?? primary).summary();
    return !error && !replaced && !row?.twice && row?.state === 'asking';
  }
  function visitQuestion(p) {
    if (panels.get(p.s.id) !== p || !asking(p) || !jumpTo(p.s.id)) return;
    (p.view ?? primary).focusQuestion();
  }
  function signals() {
    conflicts.clear();
    const seen = new Map();
    const waiting = chats().filter(asking);
    for (const p of chats()) {
      const { edits } = (p.view ?? primary).summary();
      if (!p.s.directory || !edits) continue;
      for (const path of edits) {
        const key = JSON.stringify([p.s.directory, path]);
        if (!seen.has(key)) seen.set(key, { path, owners: [] });
        seen.get(key).owners.push(p);
      }
    }
    for (const { path, owners } of seen.values()) {
      if (owners.length < 2) continue;
      for (const owner of owners) {
        if (!conflicts.has(owner)) conflicts.set(owner, []);
        const peers = owners.filter(p => p !== owner).map(p => number(p.s.id)).join(', ');
        conflicts.get(owner).push(`${path} · ${tr(`with ${peers}`, `${peers}번 창과 겹침`)}`);
      }
    }
    const issues = chats().filter(problem).length;
    const hidden = !(waiting.length || conflicts.size || issues);
    if (attention.hidden !== hidden) attention.hidden = hidden;
    const alerts = [waiting.length && tr(`Asking ${waiting.length}`, `답변 필요 ${waiting.length}`), conflicts.size && tr(`Shared edits ${conflicts.size}`, `편집 겹침 ${conflicts.size}`)].filter(Boolean);
    if (issues) alerts.push(tr(`Check ${issues}`, `확인 ${issues}`));
    const label = [...alerts, waiting.length === 1 && !conflicts.size && !issues ? tr('Go to question', '질문으로 이동') : boardLabel].join(' · ');
    if (attention.title !== label) {
      attention.title = label;
      attention.setAttribute("aria-label", label);
      if (alerts.length === 3) alerts.splice(1, 2, tr(`Edits ${conflicts.size} · ! ${issues}`, `겹침 ${conflicts.size} · ! ${issues}`));
      attention.replaceChildren(...alerts.map(text => h("span", null, text)));
    }
  }
  function showBoard() {
    const sharedClaims = h('div.board-claims'), roster = h("div.split-roster"), cliSection = h('div.board-clis'), questions = h('div.board-questions');
    const room = sheet(boardLabel, questions, sharedClaims, h("p.quiet", null, tr("Local plans until reload. Shared file claims and notes update live across Pi, Claude Code, Codex, Antigravity and CLI. Drafts are not sent.", "담당 메모는 새로고침 전까지 이 탭에 유지됩니다. 파일 선점과 게시판 메모는 Pi·Claude Code·Codex·Antigravity·CLI와 실시간 공유됩니다. 초안은 자동 전송되지 않습니다.")), roster, cliSection);
    const active = panels.get(focus)?.side?.cli ? panels.get(focus) : selectedChat();
    const projects = new Map();
    for (const { s } of chats()) if (s.project_id && !projects.has(s.project_id)) {
      projects.set(s.project_id, { name: primary.project(s.project_id), root: primary.root(s.project_id) || s.directory });
    }
    const boardNames = new Map([['pi', 'Pi'], ['web', 'Web'], ['cli', 'CLI'], ['shell', tr('Terminal', '터미널')], ...cliNames]);
    const allowedProject = pid => chats().some(p => p.s.project_id === pid && primary.allowed(p.s));
    const refreshShared = async () => {
      if (!room.open || !sharedClaims.isConnected || !open()) return;
      const sections = [];
      for (const [pid, meta] of projects) {
        if (!allowedProject(pid)) continue;
        try {
          const data = await act(`/projects/${encodeURIComponent(pid)}/direct`, { action: 'board' });
          if (!room.open || !sharedClaims.isConnected) return;
          const rows = renderClaimRows(data.claims, data.conflicts, boardNames, null, false);
          if (rows.length) sections.push(h('div.board-project-claims', null,
            h('div.tools', null, h('strong', null, meta.name || pid), tool(tr('Project board', '프로젝트 게시판'), () => { room.close(); projectBoard(pid, open); })),
            ...rows));
        } catch { /* ignore unavailable project board */ }
      }
      sharedClaims.replaceChildren(...sections);
    };
    const renderClis = () => {
      const nodes = [];
      const openClis = toolPanes().filter(p => cliNames.has(p.side.tab));
      const openRefs = new Set(openClis.map(p => p.side.cli?.reference?.() ?? p.side.app).filter(Boolean));
      for (const p of openClis) {
        nodes.push(h('button.board-chip', { type: 'button', onclick: () => { room.close(); arrange(p.key); } },
          sessionGlyph(p.side.cli ? 'idle' : 'unknown'), h('b', null, cliNames.get(p.side.tab)), ' ', p.side.cli?.title?.() || tr('In split', '분할에 열림')));
      }
      for (const a of apps()) {
        if (!projects.has(a.project) || (!a.terminal && openRefs.has(a.reference))) continue;
        const href = a.terminal ? (a.shell ? to.shell(a.project, a.reference) : `#/cli/${encodeURIComponent(a.project)}/${a.program}/${a.reference}`) : to.chat(a.project, a.program, a.reference);
        nodes.push(h('button.board-chip', { type: 'button', onclick: () => { room.close(); location.hash = href; } },
          sessionGlyph(a.state || 'unknown'), h('b', null, boardNames.get(a.program) ?? a.program), ' ', a.title || (a.shell ? tr('Shell', '터미널') : tr('chat', '대화'))));
      }
      const boardButtons = [...projects].filter(([pid]) => allowedProject(pid))
        .map(([pid, meta]) => tool(`${tr('Project board', '프로젝트 게시판')}${projects.size > 1 ? ` · ${meta.name || pid}` : ''}`, () => { room.close(); projectBoard(pid, open); }));
      if (!nodes.length && !boardButtons.length) return cliSection.replaceChildren();
      cliSection.replaceChildren(h('div.board-clis-head', null, h('strong', null, tr('CLIs & terminals', 'CLI 및 터미널')), h('div.tools', null, boardButtons)),
        nodes.length > 0 && h('div.board-chips', null, nodes));
    };
    const onBoard = () => { if (!room.open || !roster.isConnected) { boardListeners.delete(onBoard); return; } refreshShared(); renderClis(); };
    boardListeners.add(onBoard);
    room.addEventListener('close', () => boardListeners.delete(onBoard), { once: true });
    refreshShared();
    renderClis();
    const participants = conversations().filter(p => p.s || p.side.cli?.summary).map(p => {
      const cli = p.side?.cli, s = p.s ?? p.source.s;
      const key = cli ? JSON.stringify(['cli',s.project_id,cli.reference(),s.directory]) : ownerKey(s);
      return {p, s, cli, key, id:paneId(p), source:cli ?? p.view ?? primary};
    });
    const cards = participants.map(({p, s, cli, key, id, source}) => {
      const {view} = p;
      const project = projects.get(s.project_id);
      const parent = project?.name && apart(project, [...projects.values()]);
      const folder = parent ? `${parent}/${project.name}` : project?.name || s.directory;
      const valid = () => open() && roster.isConnected && room.open && panels.get(id) === p && (!cli || p.side.cli === cli);
      const select = () => { if (valid()) { room.close(); jumpTo(id); } };
      const review = rawTool('', () => {
        if (valid() && asking(p)) { room.close(); visitQuestion(p); }
      });
      review.hidden = true;
      questions.append(review);
      const task = h("input", { maxlength: 200, placeholder: tr("Task", "담당 작업"), "aria-label": tr("Task", "담당 작업") });
      const scope = h("input", { maxlength: 240, placeholder: tr("File or folder (optional)", "담당 파일 또는 폴더 (선택)"), "aria-label": tr("File or folder", "파일 또는 폴더") });
      const old = assignments.get(key);
      task.value = old?.task ?? ""; scope.value = old?.scope ?? "";
      const hint = h("small", { role: "status" }), state = h("span"), name = h("b"), workers = h("small.quiet"), goal = h("small.board-goal");
      const draft = tool(tr("Worker draft", "워커 지시 초안"), () => {
        if (!valid() || !check() || !writable()) return;
        const text = [tr("Delegate this task to a worker if appropriate:", "필요하면 워커에게 다음 작업을 맡겨줘:"), task.value.trim(),
          scope.value.trim() && `${tr("Scope", "담당 범위")}: ${scope.value.trim()}`,
          tr("Check the folder board and file claims first. Avoid duplicate work and report conflicts before editing.", "먼저 같은 폴더의 게시판과 파일 담당 현황을 확인하고, 중복 작업은 피하고 충돌이 있으면 수정 전 알려줘.")].filter(Boolean).join("\n");
        if (cli ? cli.addDraft(text) : view ? view.addQuote(text, tr("Worker", "워커")) : primary.task(text)) select();
        else hint.textContent = tr("Cannot add to this draft.", "지금은 초안에 추가할 수 없습니다.");
      });
      function check() {
        const record = { task: task.value.trim(), scope: scope.value.trim() };
        const other = record.task && participants.find(({s:r, key:peer}) => {
          const theirs = assignments.get(peer);
          return peer !== key && s.directory && r.directory === s.directory && theirs?.task.trim() && overlaps(record, theirs, s.directory);
        });
        const { stale, error } = source.summary();
        hint.textContent = other ? `${tr("Overlaps", "중복 범위")} · ${number(other.id)} · ${title(other.source.summary().row ?? other.s)}`
          : stale ? tr('Review the old draft in this pane first.', '먼저 이 창에서 이전 초안을 확인하세요.')
          : record.scope.split('/').includes('..') ? tr('Parent paths are not resolved. Check the scope manually.', '상위 경로는 자동으로 해석하지 않습니다. 범위를 직접 확인하세요.') : '';
        hint.className = other ? "bad" : "quiet";
        draft.disabled = !record.task || !!other || !writable() || !!error || !!stale;
        return !draft.disabled;
      }
      task.oninput = scope.oninput = () => {
        if (!valid()) return;
        assignments.delete(key);
        if (task.value || scope.value) assignments.set(key, { task: task.value, scope: scope.value });
        if (assignments.size > 96) assignments.delete(assignments.keys().next().value);
        for (const card of cards) card.check();
        primary.changed();
      };
      const overlap = h('div.board-edits'), notice = h('small.board-notice');
      let lastPaths = '';
      const feed = tool(tr("Messages", "게시판"), () => { if (valid()) { room.close(); source.feed(); } });
      const agents = cli ? tool(tr('Run details','실행 상세'), () => {
        const run = cli.summary().run;
        if (valid() && run) { room.close(); location.hash = to.run(run); }
      }) : tool(tr("Workers", "워커"), () => { if (valid()) { room.close(); showTool(p, "agents"); } });
      const heading = rawTool([name, state], select);
      if (active === p) {
        heading.setAttribute('aria-current', 'true');
        const jump = rawTool(tr(`Current chat · ${number(id)}`, `현재 대화 · ${number(id)}`), () => {
          if (!valid()) return;
          heading.focus({ preventScroll: true });
          heading.scrollIntoView({ block: 'start' });
        });
        jump.className = 'board-current';
        room.querySelector('.desk-title h2').after(jump);
      }
      const model = h('small.quiet',{title:s.directory},folder,' · ',s.model || '?');
      roster.append(h("article", { "data-session": id }, heading,
        model, notice, workers, goal, overlap, task, scope, hint,
        h("div.tools", null, feed, agents, draft)));
      if (!cli && s.project_id) get(`/projects/${encodeURIComponent(s.project_id)}/runs?session=${encodeURIComponent(s.id)}`).then(({ runs }) => {
        if (!valid()) return;
        const recent = runs.filter((r) => r.session === s.id).slice(0, 50);
        const live = recent.filter((r) => ["starting", "running", "orphaned"].includes(r.status));
        const failures = recent.filter(r => ["failed", "timed_out", "verification_failed"].includes(r.status) || r.status === "succeeded" && r.verified?.passed === false);
        workers.textContent = tr(`Recent runs · ${live.length} active / ${recent.length}`, `최근 실행 · 진행 ${live.length} / ${recent.length}`);
        if (failures.length) workers.append(rawTool(tr(`Failed ${failures.length} →`, `실패 ${failures.length} →`), () => {
          if (!valid()) return;
          room.close(); showTool(p, "agents")?.look(failures[0].id);
        }));
      }).catch(() => { if (valid()) workers.textContent = tr("Runs unavailable", "실행 정보 없음"); });
      return { check, update() {
        const { row, error, draft: unsent, delivery, count, run, activity } = source.summary();
        if (cli) {
          model.textContent = `${folder} · ${row.model}`;
          workers.textContent = activity ? doingNow(activity) : tr(`Recent runs · ${count}`, `최근 실행 · ${count}건`);
          agents.disabled = !run || error;
        }
        notice.textContent = [delivery && tr('Check delivery', '전송 확인 필요'), unsent && tr('Draft', '초안')].filter(Boolean).join(' · ');
        notice.classList.toggle('bad', !!delivery);
        const shared = conflicts.get(p) ?? [], text = shared.join('\n');
        if (lastPaths !== text) {
          lastPaths = text;
          const expanded = overlap.querySelector('details')?.open;
          overlap.classList.toggle('bad', !!shared.length);
          overlap.replaceChildren();
          const label = tr('Shared edits in loaded history', '불러온 기록의 편집 겹침');
          if (shared.length === 1) overlap.append(h('small', null, label, ' · ', text));
          else if (shared.length) overlap.append(h('details', { open: expanded }, h('summary', null, label, ` (${shared.length})`),
            h('div', { tabindex: 0 }, shared.map(line => h('small', null, line)))));
        }
        name.textContent = `${number(id)} · ${title(row ?? s)}`;
        const status = error || row?.twice ? 'error' : cli ? row.state : row ? sessionState(row) : 'loading';
        const label = status === 'error' ? tr('Unavailable', '연결 안 됨') : stateLabel(status);
        if (state.dataset.state !== status || state.textContent !== label) {
          state.dataset.state = status;
          state.replaceChildren(sessionGlyph(status), label);
        }
        review.hidden = !!cli || !asking(p);
        if (!review.hidden) review.textContent = `${state.textContent} · ${name.textContent} →`;
        const g = status !== 'error' && row?.goal;
        goal.textContent = g ? [g.state === "paused" ? tr("Paused", "일시정지") : tr("Goal", "목표"),
          g.total && `${g.verified}/${g.total}`, goalTime(g).short, g.objective].filter(Boolean).join(" · ") : "";
        feed.disabled = !!error || !writable();
        check();
      } };
    });
    for (const card of cards) card.check();
    boardUpdate = () => {
      if (!room.open || !roster.isConnected) { boardUpdate = null; return; }
      for (const card of cards) card.update();
    };
    boardUpdate();
  }
  function recover(key) {
    const draft = closedDrafts().find(d => d.id === key);
    if (!draft || !recoverable(draft)) return;
    const text = h("textarea", { readonly: true, rows: 2, "aria-label": draft.label });
    text.value = draft.draft;
    const count = draft.pictures?.length ?? 0;
    const back = () => { arrange(focus); plus.focus(); };
    const discard = rawTool(tr("Discard", "삭제"), () => {
      if (panels.has(key) || !open()) return;
      const question = count ? tr("Discard this draft and its attachments? Receipts are kept.", "이 초안과 첨부를 삭제할까요? 전송 기록은 유지됩니다.") : tr("Discard this draft?", "이 초안을 삭제할까요?");
      if (!confirm(`${question}\n${draft.label}`)) return;
      if (!recoverable(draft) || !draft.discard()) alert(discardWarning());
      back();
    });
    const copy = rawTool(tr("Copy", "복사"), async () => {
      text.select();
      try { await navigator.clipboard.writeText(draft.draft); copy.textContent = tr("Copied", "복사됨"); }
      catch { text.focus(); text.select(); copy.textContent = tr("Select & copy", "선택 복사"); }
    });
    bar.classList.add("recovering");
    bar.replaceChildren(h("div.recovered-draft", null,
      h("strong", null, draft.label),
      count > 0 && h("span.words", { tabindex: 0 }, tr(`Attachments: ${count}`, `첨부 ${count}개`), ' · ', attachmentNames(draft.pictures)),
      text, draft.draft && copy, discard, tool("Back", back)));
    text.focus();
  }
  const open = () => grid.isConnected && alive();
  function refresh() { if (open()) for (const pane of panels.values()) pane.read(); }
  function tick() {
    if (!open()) return;
    if (!paused && !document.hidden) refresh();
    timer = setTimeout(tick, 3000);
  }
  // CSS order keeps the live editors, selection and shell attached. The route
  // still identifies the same session even when it is no longer leftmost.
  const stored = saved ?? pair?.workspace;
  let order = Array.isArray(stored?.order) ? stored.order.slice(0, maxCells) : [];
  let moving, removeTarget, tiles = stored?.tiles ?? (pair?.axis ? [pair.axis, ...(pair.first ? [null,current.id] : [current.id,null])] : undefined);
  if (pair?.first) order = [null,current.id];
  const preview = h('div.tile-preview', { 'aria-hidden': 'true' });
  const paneId = p => p.s?.id ?? p.key;
  function displayOrder() {
    const current = [...panels.values()];
    return [...new Set([...order.map(id => id ?? toolPanes()[0]?.key), ...current.map(paneId)])].map(id => panels.get(id)).filter(Boolean);
  }
  // A tree describes geometry, never DOM ownership. null is the tool, undefined
  // is an empty branch. Collapse gaps after a close; ignore malformed saved data.
  const branch = (axis, kids) => kids.length < 2 ? kids[0] : [axis, ...kids];
  function prune(tree, remaining, depth = 0) {
    if (depth > maxCells) return;
    if (tree === null) tree = toolPanes()[0]?.key;
    if (!Array.isArray(tree)) return remaining.delete(tree) ? tree : undefined;
    if (!['x','y'].includes(tree[0]) || tree.length > maxCells + 1) return;
    return branch(tree[0], tree.slice(1).map(k => prune(k, remaining, depth + 1)).filter(k => k !== undefined));
  }
  function arrangeTree(ids, sizes, axis) {
    let at = 0;
    return branch(axis, sizes.map(n => branch(axis === 'x' ? 'y' : 'x', ids.slice(at, at += n))));
  }
  function balanced(ids) {
    const n = ids.length, cols = main.parentNode.clientWidth >= (n >= 5 ? 1080 : 960) && n >= 3 && n !== 4 ? 3 : 2;
    if (n === 7) return arrangeTree(ids, cols === 3 ? [3,2,2] : [2,2,2,1], 'y');
    const rows = Math.ceil(n / cols);
    return arrangeTree(ids, Array.from({length: rows}, (_, i) => Math.min(cols, n - i * cols)), 'y');
  }
  function fitTree(ids) {
    const left = new Set(ids), kept = prune(tiles, left);
    if (kept === undefined || left.size === ids.length - 1) return balanced(ids);
    return left.size ? branch('y', [kept, balanced([...left])]) : kept;
  }
  // A cut belongs to its branch. Two columns with stacked chats can have
  // different heights without moving DOM nodes or resizing the other column.
  let cuts = stored?.cuts ?? (pair?.axis === 'y' ? { y21: pair.ratio } : {});
  const handles = new Map();
  function walk(tree, visit, layout, box = [0,0,1,1], path = '') {
    if (!Array.isArray(tree)) return visit(tree, box);
    const axis = tree[0] === 'x' ? 0 : 1, n = tree.length - 1;
    const span = box[axis + 2] - box[axis], prefix = path + tree[0] + n;
    const pixels = span * (layout?.room[axis] ?? 1);
    const min = Math.min(.94 / n, (axis ? 164 : 268) / Math.max(1, pixels));
    const stops = [0];
    for (let i = 1; i < n; i++) {
      const value = layout && cuts[prefix + i];
      stops.push(Math.max(stops[i-1] + min, Math.min(1 - (n-i)*min, Number.isFinite(value) ? value : i/n)));
    }
    stops.push(1);
    for (let i = 0; i < n; i++) {
      const child = box.slice();
      child[axis] += stops[i] * span; child[axis + 2] = box[axis] + stops[i+1] * span;
      if (i && layout) layout.edges.push({ key:prefix+i, axis, box, at:child[axis], value:stops[i], pixels,
        lo:stops[i-1]+min, hi:stops[i+1]-min, middle:(stops[i-1]+stops[i+1])/2 });
      walk(tree[i + 1], visit, layout, child, prefix + i);
    }
  }
  function divider(key, axis) {
    const el = h('div.tile-handle', { role:'separator', tabindex:'0', 'data-cut':key,
      'aria-orientation':axis ? 'horizontal' : 'vertical',
      title:tr('Drag or use arrow keys · Double-click to reset', '드래그 또는 방향키 · 더블클릭으로 초기화') });
    const change = (value, save) => {
      const {lo,hi} = el.edge;
      cuts = Object.fromEntries([...handles.keys()].filter(k => Number.isFinite(cuts[k])).map(k => [k,cuts[k]]));
      cuts[key] = Math.round(10000 * Math.max(lo, Math.min(hi,value))) / 10000;
      if (save) {
        const group = savedSplit(current);
        if (count() === 1) keepTools();
        else if (group) { group.cuts = cuts; saveGroups(); }
      }
      positionPanes();
    };
    el.onpointerdown = e => {
      if (e.button || !e.isPrimary || el.onpointermove) return;
      const {value,pixels} = el.edge, coord = axis ? 'clientY' : 'clientX';
      e.preventDefault(); el.focus({ preventScroll:true });
      const next = event => value + (event[coord]-e[coord])/Math.max(1,pixels);
      el.setPointerCapture(e.pointerId);
      let frame;
      el.onpointermove = event => {
        if (event.pointerId !== e.pointerId) return;
        cancelAnimationFrame(frame);
        frame = requestAnimationFrame(() => { if (el.isConnected) change(next(event),false); });
      };
      el.onpointerup = event => { if (event.pointerId === e.pointerId) { cancelAnimationFrame(frame); change(next(event),true); } };
      el.onlostpointercapture = () => { cancelAnimationFrame(frame); el.onpointermove = el.onpointerup = null; };
    };
    el.ondblclick = () => change(el.edge.middle,true);
    el.onkeydown = e => {
      const {lo,hi,value,pixels,middle} = el.edge, step = (e.shiftKey ? 48 : 16)/Math.max(1,pixels);
      const target = { Home:lo, End:hi, Enter:middle, [axis?'ArrowUp':'ArrowLeft']:value-step, [axis?'ArrowDown':'ArrowRight']:value+step }[e.key];
      if (typeof target === 'number') { e.preventDefault(); change(target,true); }
    };
    handles.set(key,el); grip.parentNode.append(el); return el;
  }
  function setTiles(tree) {
    tiles = tree; order = []; cuts = {}; ratio = .5;
    if (tree !== undefined) walk(tree, id => order.push(id));
    const tool = panels.get(toolKey('terminal'));
    if (tool && tree) { tool.side.bottom = false; tool.side.saveLayout(); }
    if (count() === 1) { primary.initialTool?.savePair(undefined, false, ratio); keepTools(); }
    else {
      const group = savedSplit(current);
      if (group) { group.tiles = tree; group.order = order; delete group.cuts; delete group.ratio; saveGroups(); }
    }
    grid.classList.remove('focused'); positionPanes(); primary.changed();
  }
  function arrangements(close) {
    const ids = displayOrder().map(paneId), n = ids.length;
    const sizes = { 2: [[1,1]], 3: [[1,2],[2,1],[1,1,1]], 4: [[3,1],[1,3],[2,2]], 5: [[1,2,2],[2,2,1],[3,2],[2,3]], 6: [[3,3],[2,2,2]], 7: [[3,2,2],[2,2,3]] };
    return h('div.tile-picker', null, rawTool(tr('Automatic layout','자동 배치'), () => { close(); setTiles(undefined); }),
      (sizes[n] ?? []).flatMap(size => ['x','y'].map(axis => {
        const tree = arrangeTree(ids, size, axis), map = h('span.tile-map', { 'aria-hidden': 'true' });
        walk(tree, (_, [x,y,r,b]) => {
          const cell = h('i'); Object.assign(cell.style, { left: `${100*x}%`, top: `${100*y}%`, width: `${100*(r-x)}%`, height: `${100*(b-y)}%` }); map.append(cell);
        });
        const button = rawTool(map, () => { close(); setTiles(tree); });
        button.title = `${axis === 'x' ? tr('Columns','열') : tr('Rows','행')} · ${size.join(' / ')}`;
        button.setAttribute('aria-label', button.title); return button;
      })));
  }
  // Everything in the pane inherits these, so writing the same value again would restyle it all.
  function place(el, name, value) {
    if (el.style.getPropertyValue(name) !== value) el.style.setProperty(name, value);
  }
  function positionPanes() {
    if (!main) return;
    const desk = main.parentNode, list = displayOrder(), n = cells();
    if (Number(grid.dataset.count) !== n) grid.dataset.count = n;
    const custom = n === panels.size && (n > 2 || n === 2 && tiles?.[0] === 'y');
    desk.toggleAttribute('data-tiles', custom);
    const lines = [new Set(),new Set()], rects = new Map();
    // Measure the outer box, not the transient implicit tracks that the browser makes for the bar.
    const layout = { room:[desk.clientWidth - 8, desk.clientHeight - bar.offsetHeight - 8], edges:[] };
    if (custom) {
      walk(fitTree(list.map(paneId)), (id, box) => {
        const points = box.map(v => Math.round(v * 10000)); rects.set(id, points);
        points.forEach((v,i) => lines[i%2].add(v));
      }, layout);
      lines.forEach((set, axis) => {
        const sorted = lines[axis] = [...set].sort((a,b) => a-b);
        const tracks = sorted.slice(1).map((v,i) => `minmax(0,${v - sorted[i]}fr)`).join(' ');
        place(desk, axis ? '--tile-rows' : '--tile-cols', tracks);
      });
    }
    for (const [key,el] of handles) if (!layout.edges.some(e => e.key === key)) { el.remove(); handles.delete(key); }
    layout.edges.forEach((edge,i) => {
      const {key,axis,box,at,value,lo,hi} = edge;
      const el = handles.get(key) ?? divider(key,axis);
      el.edge = edge;
      const line = (a,v) => lines[a].indexOf(Math.round(10000*v)) + 1 + a;
      const start = line(1-axis,box[1-axis]), end = line(1-axis,box[3-axis]), cut = line(axis,at);
      el.style.gridArea = axis ? `${cut} / ${start} / ${cut+1} / ${end}` : `${start} / ${cut} / ${end} / ${cut+1}`;
      el.setAttribute('aria-label',`${axis ? tr('Resize rows','행 높이 조절') : tr('Resize columns','열 너비 조절')} ${i+1}`);
      for (const [name,v] of [['now',value],['min',lo],['max',hi]]) el.setAttribute('aria-value'+name,String(Math.round(v*100)));
    });
    list.forEach((p, i) => {
      const el = p.node ?? main, box = rects.get(paneId(p));
      el.toggleAttribute('data-corner', box ? box[0] === 0 && box[1] === 0 : i === 0);
      if (box) {
        const [l,t,r,b] = box.map((v,j) => lines[j%2].indexOf(v) + 1 + j%2);
        place(el, '--tile-area', `${t} / ${l} / ${b} / ${r}`);
      }
      if (el.style.order !== String(i + 1)) el.style.order = String(i + 1);
      if (p.tab.style.order !== String(i + 1)) p.tab.style.order = String(i + 1);
    });
  }
  let byTitle = false;
  function endMove() {
    removeTarget?.(); removeTarget = null;
    preview.remove(); moving = null;
  }
  function movePane(e) {
    const p = [...panels.values()].find(p => (p.node ?? main).contains(e.target));
    if (e.type === 'dragstart') {
      if (!p || !e.target.closest('.split-expand,.console-head .expand,.top h1[draggable=true],.shell-tab [draggable=true]')) return;
      byTitle = !!e.target.closest('h1,.shell-tab');
      moving = p;
      if (p.s) removeTarget = detachTarget(p.s, 'application/x-oms-pane', () => {
        endMove();
        if (open() && panels.get(p.s.id) === p && sameSession(p.s, primary.sessions())) p.remove();
      });
      e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('application/x-oms-pane', 'move');
      return;
    }
    if (!moving || !e.dataTransfer.types.includes('application/x-oms-pane')) return;
    if (panels.get(paneId(moving)) !== moving) return endMove();
    const desk = main.parentNode.getBoundingClientRect(), top = bar.getBoundingClientRect().bottom + 8;
    const bounds = { left: desk.left + 8, right: desk.right - 8, top, bottom: desk.bottom - 8 };
    const distances = box => [e.clientX - box.left, e.clientY - box.top, box.right - e.clientX, box.bottom - e.clientY];
    const outer = Math.min(...distances(bounds)) < 24;
    if (!outer && (!p || p === moving)) return preview.remove();
    e.preventDefault(); e.stopPropagation();
    const rect = outer ? bounds : (p.node ?? main).getBoundingClientRect();
    const d = distances(rect), proximity = outer ? d : d.map((v,i) => v / (i%2 ? rect.height : rect.width));
    const edge = proximity.indexOf(Math.min(...proximity)), axis = edge % 2 ? 'y' : 'x';
    const center = !outer && d.every((v,i) => v > (i%2 ? rect.height : rect.width)*.28);
    const ids = displayOrder().map(paneId), from = paneId(moving), to = p && paneId(p);
    const rest = prune(fitTree(ids), new Set(ids.filter(id => id !== from)));
    const pair = node => [axis, ...(edge < 2 ? [from,node] : [node,from])];
    const insert = node => Array.isArray(node) ? [node[0], ...node.slice(1).map(insert)] : node === to ? pair(node) : node;
    const tree = outer ? pair(rest) : insert(rest);
    if (e.type === 'dragover') {
      const box = [rect.left,rect.top,rect.right,rect.bottom];
      if (!center) walk(tree, (id, [x,y,r,b]) => {
        if (id !== from) return;
        const w = bounds.right-bounds.left, h = bounds.bottom-bounds.top;
        box.splice(0,4,bounds.left+x*w,bounds.top+y*h,bounds.left+r*w,bounds.top+b*h);
      });
      Object.assign(preview.style, { left: `${box[0]}px`, top: `${box[1]}px`, width: `${box[2]-box[0]}px`, height: `${box[3]-box[1]}px` });
      preview.textContent = center ? byTitle ? tr('Swap positions','위치 바꾸기') : tr('Tabs','탭으로 보기') : outer ? tr('Full span','전체 길이') : tr('Split','분할');
      if (!preview.isConnected) document.body.append(preview);
      return;
    }
    if (center && byTitle) {
      const swap = node => Array.isArray(node) ? [node[0], ...node.slice(1).map(swap)] : node === from ? to : node === to ? from : node;
      setTiles(swap(fitTree(ids)));
    } else if (center) grid.classList.add('focused');
    else setTiles(tree);
    arrange(paneId(moving)); endMove(); primary.changed();
  }
  // Keep both conversations mounted while resizing; only the grid tracks move.
  const grip = h('div.grid-grip', { role: 'separator', tabindex: '0', 'aria-orientation': 'vertical',
    'aria-label': tr('Resize panes', '분할 너비 조절'), title: tr('Drag or use arrow keys · Double-click to reset', '드래그 또는 방향키 · 더블클릭으로 초기화') });
  const preferredRatio = pair?.ratio ?? saved?.ratio;
  let ratio = Number.isFinite(preferredRatio) ? Math.min(.72, Math.max(.28, preferredRatio)) : .5;
  let shown = ratio; // also while it is dragged, as each draw clears the style
  function tracks(value = ratio, save = false) {
    shown = value;
    const desk = bar.closest('.with-splits');
    if (!desk) return;
    const room = bar.clientWidth - 8;
    const min = Math.max(.28, Math.min(.5, 295 / Math.max(1, room)));
    const actual = Math.max(min, Math.min(1 - min, value));
    if (save) {
      ratio = actual;
      if (count() === 1) primary.initialTool?.savePair(tiles?.[0], order[0] === null, ratio);
      else {
        const group = savedSplit(current);
        if (group) { group.ratio = ratio; saveGroups(); }
      }
    }
    const width = `${actual / (1 - actual)}fr`;
    place(desk, '--first-pane', width);
    for (const [name, fraction] of [['min', min], ['max', 1 - min], ['now', actual]]) {
      const key = `aria-value${name}`, text = String(Math.round(fraction * 100));
      if (grip.getAttribute(key) !== text) grip.setAttribute(key, text);
    }
  }
  grip.onpointerdown = e => {
    if (e.button || !e.isPrimary || grip.onpointermove) return;
    e.preventDefault(); grip.focus({ preventScroll: true }); // or selected text is dragged in its place
    const box = bar.getBoundingClientRect();
    grip.setPointerCapture(e.pointerId);
    grip.onpointermove = move => {
      if (e.pointerId === move.pointerId) tracks((move.clientX - box.left - 4) / (box.width - 8));
    };
    grip.onpointerup = up => { if (e.pointerId === up.pointerId) tracks((up.clientX - box.left - 4) / (box.width - 8), true); };
    grip.onlostpointercapture = () => { grip.onpointermove = grip.onpointerup = null; tracks(); };
  };
  grip.ondblclick = () => tracks(.5, true);
  grip.onkeydown = e => {
    const delta = (e.shiftKey ? 48 : 16) / Math.max(1, bar.clientWidth - 8);
    const at = Number(grip.getAttribute('aria-valuenow')) / 100;
    const value = { ArrowLeft: at - delta, ArrowRight: at + delta, Home: 0, End: 1, Enter: .5 }[e.key];
    if (typeof value === 'number') { e.preventDefault(); tracks(value, true); }
  };
  const resize = new ResizeObserver(() => {
    if (!open()) return;
    const target = tabs.contains(document.activeElement) ? document.activeElement : panels.get(focus)?.tab;
    if (tabs.clientWidth) target?.scrollIntoView({ block: "nearest", inline: "nearest" });
    tracks(grip.onpointermove ? shown : ratio); positionPanes();
    // A phone tab can become a visible side panel without a new focus event.
    followChat(focus);
  });
  resize.observe(tabs);
  resize.observe(bar); // .split-grid uses display: contents and has no box to observe.
  const home = rawTool(title(current), () => arrange(current.id));
  tabs.append(home);
  panels.set(current.id, { s: current, tab: home, read: primary.read, quote(from, text) {
    if (!writable() || !current.project_id || from.project_id !== current.project_id) return false;
    grid.classList.remove("focused"); arrange(current.id);
    return primary.quote(quoted(from, text));
  } });
  function quoted(from, text) { return `${clean(title(from))} · ${from.id}\n${text}`.replace(/^/gm, "> "); }
  let restoreQuote, main;
  function destinations(button, text, from, valid) {
    if (!valid() || !writable() || !from?.project_id) return;
    const peers = chats().filter((p) => p.s.id !== from.id && p.s.project_id === from.project_id);
    if (!peers.length) return alert(tr("Add another conversation from this project first.", "같은 프로젝트의 다른 대화를 먼저 추가하세요."));
    restoreQuote?.();
    const choices = h("div.tools.split-destinations");
    const restore = restoreQuote = () => { choices.remove(); button.hidden = false; restoreQuote = null; };
    choices.append(...peers.map((peer) => rawTool(`${title(peer.s)} · ${peer.s.id}`, () => {
      if (valid() && writable() && peer.quote(from, text)) restore();
      else alert(tr("Check the destination and draft size. Nothing added.", "대상과 초안 길이를 확인하세요. 추가하지 않았습니다."));
    })), tool("Cancel", () => { restore(); button.focus(); }));
    button.hidden = true;
    button.closest(".reply-meta").append(choices);
    choices.querySelector("button").focus();
  }
  // Every stream redraw visits every tab. Only write changed metadata, and
  // only measure visibility when a different entry could be unread.
  function tabLabel(tab) {
    const issue = tab.hasAttribute("data-delivery") ? tr(" · Check delivery", " · 전송 확인 필요") : "";
    const draft = tab.hasAttribute('data-draft') ? tr(' · Draft', ' · 초안') : '';
    const label = `${tab.textContent} · ${tab.title}` + issue + draft + (tab.hasAttribute("data-new") ? tr(" · New activity", " · 새 활동") : "");
    if (tab.getAttribute("aria-label") !== label) tab.setAttribute("aria-label", label);
  }
  function updateTab(tab, s, { row, entry, error, draft, delivery }, visible) {
    const caption = `${number(s.id)} · ${error ? '! ' : ''}${draft ? '✎ ' : ''}${title(row ?? s)}`;
    const state = error ? 'error' : row ? sessionState(row) : 'loading';
    const status = [stateLabel(state), row && assignment(row)].filter(Boolean).join(' · ');
    if (tab.title !== status) tab.title = status;
    if (entry && tab.dataset.entry !== entry) {
      if (tab.dataset.entry && !visible()) tab.setAttribute("data-new", "");
      tab.dataset.entry = entry;
    }
    if (tab.textContent !== caption || tab.dataset.state !== state) {
      tab.dataset.state = state;
      tab.replaceChildren(sessionGlyph(state), caption);
      primary.changed();
    }
    tab.toggleAttribute("data-delivery", !!delivery);
    tab.toggleAttribute('data-draft', !!draft);
    tabLabel(tab);
  }
  // Removing a neighbour must not first move the following panel to that neighbour.
  function enterMain(e) { if (!e.target.closest('.split-remove') && focus !== current.id && open()) choose(current.id); }
  function followChat(id, explicit = false) {
    const target = panels.get(id);
    if (!target?.s || grid.classList.contains('focused')) return;
    for (const tool of toolPanes()) {
      if (!tool.side.follows || tool.source === target || tool.side.expanded) continue;
      if (explicit || tool.node.offsetWidth) showTool(target, tool.side.tab, null, true);
    }
  }
  function choose(id, explicit = false) {
    if (focus !== id) primary.changed();
    if (!mounting && panels.get(id)?.s && chats().length > 1 && (focus !== id || Number(grid.dataset.count) !== cells())) {
      const members = chats();
      // Focus and tools only change selection. An explicit chat edit replaces the layout.
      if (partial && (members.length !== previous.length || !previous.every(s => panels.get(s.id)?.s === s))) partial = false;
      const panes = members.map(({ s }) => ({ id: s.id, boot: s.boot, project: s.project_id ?? null }));
      remember(partial ? [panes[0], ...prior.filter(p => p.id !== current.id)] : panes, id);
    }
    for (const tool of toolPanes()) if (id !== tool.key && tool.side.expanded) {
      tool.side.expanded = false;
      tool.side.saveLayout();
    }
    const changed = focus !== id;
    focus = id;
    // The tab is visible immediately; reload can beat the next scheduled render.
    if (changed && toolPanes().length) keepTools();
    for (const [key, pane] of panels) {
      pane.node?.classList.toggle("chosen", key === focus);
      pane.tab.setAttribute("aria-pressed", String(key === focus));
      if (key === focus && pane.tab.hasAttribute("data-new")) {
        pane.tab.removeAttribute("data-new");
        tabLabel(pane.tab);
      }
      if (key === current.id) grid.classList.toggle("primary", key === focus);
    }
    // Only follow when the panel stays beside the selection, not behind a phone tab.
    if (changed || explicit) followChat(id, explicit);
    panels.get(id).tab.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
  function jumpTo(key, hit, keepFocusMode = false) {
    const target = panels.get(key);
    if (!target || !open()) return false;
    if (!keepFocusMode) grid.classList.remove("focused");
    arrange(key);
    (target.node ?? main).querySelector("h1")?.focus({ preventScroll: true });
    if (hit) (target.view ?? primary).openHit(hit);
    return true;
  }
  function arrange(id) {
    choose(id);
    if (Number(grid.dataset.count) !== cells()) primary.changed();
    grid.dataset.count = cells();
    if (plus.parentNode !== bar) { bar.classList.remove("recovering"); bar.replaceChildren(...tools); }
    const summary = `${count()}/${MAX_PANES}` + (partial ? tr(` · ${prior.length - previous.length} unavailable`, ` · 연결 안 됨 ${prior.length - previous.length}개`) : "");
    if (info.textContent !== summary) { info.textContent = summary; more.title = `${optionsLabel} · ${summary}`; }
  }
  function choices(source) {
    const search = conversationPicker(source, { sessions: primary.sessions, project: primary.project, valid: open, add,
      full: count() >= MAX_PANES, exclude: s => panels.has(s.id) || replaced.get(s.id) === s.boot });
    const drafts = closedDrafts().filter(recoverable);
    if (!drafts.length) return search;
    const pick = h('select', { onchange: () => {
      if (!open() || !pick.value) return;
      chooser.close(); recover(pick.value.slice(6));
    } }, h('option', { value: '' }, tr('Choose draft', '초안 선택')),
      drafts.map(d => h('option', { value: `draft:${d.id}` }, d.label)));
    return [search, h('label', null, tr('Closed drafts · copy only', '닫은 초안 · 복사 전용'), pick)];
  }
  function add(s) {
    if (panels.has(s.id)) return arrange(s.id);
    if (count() >= MAX_PANES) return alert(tr("Remove a pane first (6 maximum).", "먼저 분할 창 하나를 닫아 주세요(최대 6개)."));
    const here = () => open() && panels.get(s.id) === pane;
    const tab = rawTool(title(s), () => arrange(s.id));
    const node = h("section.split-pane", { "aria-label": label(s), "data-session": s.id });
    const enter = e => { if (!e.target.closest('.split-remove') && focus !== s.id && here()) choose(s.id); };
    node.addEventListener("focusin", enter);
    node.addEventListener("click", enter, true);
    const pane = { node, tab, s, read: () => view.reset(), quote(from, text) {
      if (!here() || !writable() || !s.project_id || s.project_id !== from.project_id) return false;
      if (!view.addQuote(quoted(from, text))) return false;
      arrange(s.id); return true;
    }, close: () => view.close() };
    const remove = () => {
      if (!here()) return;
      for (const tool of toolPanes()) if (tool.source === pane) dropTool(tool.key);
      if (view.summary().replaced) {
        replaced.set(s.id, s.boot);
        if (replaced.size > 100) replaced.delete(replaced.keys().next().value);
      }
      const order = chats(), index = order.indexOf(pane);
      restoreQuote?.(); pane.close(); panels.delete(s.id); node.remove(); tab.remove();
      if (chats().length === 1) dismiss(false);
      if (panels.size === 1) { primary.close(); return true; }
      const selected = selectedChat()?.s.id;
      arrange(panels.has(selected) ? selected : (order[index + 1] ?? order[index - 1]).s.id);
      ((panels.get(focus).node ?? main).querySelector("h1") ?? plus).focus({ preventScroll: true });
      return true;
    };
    const view = primary.chat(s.id, {
      ...controls(s), remove,
      quote: (button, text) => destinations(button, text, s, here),
    });
    pane.remove = remove;
    pane.view = view;
    pane.render = () => {
      const next = view.render();
      if (!node.firstChild) node.append(next);
      else morph(node.firstChild, next);
      updateTab(tab, s, view.summary(), () => node.clientHeight);
    };
    panels.set(s.id, pane); tabs.append(tab); grid.append(node);
    arrange(s.id); primary.changed();
  }
  let mounting = true, land = null;
  // A single refresh can change several panes sharing the same live region.
  const announcements = new Map();
  let speech;
  function announce(row, message) {
    announcements.set(row.id, `${clean(title(row))}: ${message}`);
    speech ??= setTimeout(() => {
      speech = null;
      const lines = conversations().filter(p => p.s).map(({ s }) => announcements.has(s.id) && `${tr(`Pane ${number(s.id)}`, `${number(s.id)}번 창`)} · ${announcements.get(s.id)}`);
      announcements.clear();
      if (open() && lines.some(Boolean)) tell(lines.filter(Boolean).join(' '));
    }, 120);
  }
  function controls(s) {
    return { s, label: label(s), jumpTo, announce, number: () => conversations().length > 1 ? number(s.id) : null, assignment, arrangements,
      cycle() {
        const peers = chats(), index = peers.findIndex(p => p.s.id === s.id);
        if (index >= 0 && peers.length > 1) jumpTo(peers[(index + 1) % peers.length].s.id, null, true);
      },
      handoff: text => handoff(s, text),
      board: showBoard,
      resetLayout() {
        for (const chat of chats()) for (const was of Object.values(chat.preferences ?? {})) Object.assign(was, { bottom: false, trayHeight: undefined, loose: undefined });
        for (const tool of toolPanes()) tool.side.resetLayout();
        setTiles(undefined);
      },
      focusOnly(value) { grid.classList.toggle("focused", value); arrange(s.id); primary.changed(); },
      resumeTool() {
        if (currentTool()) return arrange(currentTool().key);
        const source = panels.get(s.id);
        const tab = source?.lastTab;
        showTool(source, !tab || tab === "viewer" || tab === "terminal" ? "agents" : tab);
      },
      expand() { grid.classList.toggle("focused"); arrange(s.id); primary.changed(); },
      focused: () => grid.classList.contains("focused"),
    };
  }
  // Explicit close removes automatic restoration, not a manual reopen in this tab.
  function dismiss(reopen = true) {
    // Opened from a later member, it is still kept under its first.
    const group = membership(current.id);
    if (!group || (reopen && chats().length < 2)) return;
    groups.delete(group.panes[0].id);
    lastClosed = reopen ? group.panes : [];
    saveGroups();
  }
  const previous = prior.map(p => samePane(p, current) ? current : others.find(s => samePane(p, s))).filter(Boolean);
  let partial = !!saved && previous.includes(current) && previous.length < prior.length;
  panels.get(current.id).remove = removeHome;
  function removeHome() {
    if (!open()) return false;
    const rest = chats().filter(p => p.s.id !== current.id);
    if (!rest.length) { primary.close(); return false; }
    // Preserve a surviving owner's tool and column sizes when the URL changes.
    const layout = rest.map(({ s }) => ({ id: s.id, boot: s.boot, project: s.project_id ?? null }));
    const selected = selectedChat()?.s.id;
    if (layout.length === 1 || partial) dismiss(false);
    if (layout.length > 1) remember(layout, layout.some(p => p.id === selected) ? selected : layout[0].id);
    primary.route(layout[0].id);
    return true;
  }
  return {
    ...controls(current), refresh, dismiss, remove: removeHome,
    solo: () => !!primary.initialTool && count() === 1,
    owns: side => toolPanes().some(p => p.side === side),
    detach(s) {
      const p = panels.get(s.id);
      if (!p) return false;
      if (open() && p.s.boot === s.boot && chats().length > 1) p.remove();
      return true;
    },
    selected: () => selectedChat()?.s,
    panel: (id, tab, file, app) => showTool(panels.get(id), tab, file, false, false, undefined, app),
    hideTerminal(id) {
      const p = panels.get(toolKey('terminal'));
      return !!p && focus === p.key && p.source.s.id === id && dropTool(p.key);
    },
    dismissLayer() {
      if (grid.classList.contains("focused")) return jumpTo(focus);
      const p = currentTool();
      if (!p) return false;
      // Escape must not silently discard an inspection behind a different chat.
      if (focus !== p.key && !p.node.offsetWidth) {
        p.tab.focus();
        return true;
      }
      if (p.side.run || p.side.expanded || p.side === primary.initialTool) { p.side.back(); return true; }
      return dropTool(p.key);
    },
    companion: (id) => panels.get(id)?.view,
    group(projects, item, include, appMenu) {
      const visible = displayOrder().filter(p => p.s || cliNames.has(p.side.tab) || (p.side.tab === 'terminal' && terminalApp(p.source.s,p.side.detached)));
      const tools = visible.filter(p => !p.s && primary.allowed(p.source.s));
      if (chats().length < 2 && !tools.length) return null;
      const extra = tools.map(({source, side, key}) => {
        const app = side.tab === 'terminal' ? terminalApp(source.s,side.detached) : appAt(source.s.project_id, side.tab, side.cli?.reference() ?? side.app) ?? {program:side.tab, project:source.s.project_id};
        if (app.reference) include?.(app);
        return cliItem(app, number(key) || null, () => jumpTo(key), focus === key, appMenu);
      });
      const box = groupBox(visible.filter(p => p.s).map(p => p.s), projects, (s, i, project) => {
        const { tab, view } = panels.get(s.id);
        return item(s, selectedChat()?.s === s && !tools.some(t => t.key === focus), {
          project, number: number(s.id), draft: !!(view ?? primary).summary().draft,
          select: () => {
            if (!open() || panels.get(s.id)?.tab !== tab) return;
            document.querySelector("#switcher:popover-open")?.hidePopover();
            jumpTo(s.id);
          },
        });
      }, null, false, undefined, extra);
      const list = box.querySelector('ul');
      const members = visible.filter(p => p.s || tools.includes(p));
      for (const [i, row] of extra.entries()) list.insertBefore(row,list.children[members.indexOf(tools[i])] ?? null);
      return box;
    },
    active: () => selectedChat()?.view,
    render() { for (const pane of panels.values()) pane.render?.(); signals(); boardUpdate?.(); },
    drawn() {
      for (const pane of panels.values()) if (pane.node?.firstChild) (pane.view ?? pane.side).drawn(pane.node);
      // The route points to the first chat. The requested chat mounts one draw later.
      if (!land) return;
      const heading = panels.get(land)?.node?.querySelector('h1');
      if (focus === land && panels.has(land) && !heading) return;
      const el = document.activeElement;
      if (focus === land && heading && (el === document.body || el === main.querySelector('h1'))) heading.focus({ preventScroll: true });
      land = null;
    },
    quote(button, text) { destinations(button, text, current, open); },
    mount(slot, talk, controls) {
      if (grid.parentNode === slot) { tracks(grip.onpointermove ? shown : ratio); positionPanes(); return; }
      main = talk;
      resize.observe(main.parentNode);
      for (const event of ['dragstart', 'dragover', 'drop']) main.parentNode.addEventListener(event, movePane, true);
      main.parentNode.addEventListener('dragend', endMove, true);
      main.addEventListener("focusin", enterMain);
      main.addEventListener("click", enterMain, true);
      controls.replaceChildren(bar, tabs, grip);
      slot.replaceChildren(grid);
      // Back can land on a non-leading member. Extend its group, not a new pair.
      if ((saved || !peer) && previous.includes(current) && previous.length > 1) previous.forEach(add);
      if (peer) add(peer);
      else if (!primary.initialTool && !saved && panels.size === 1) {
        const other = current.project_id && others.find(s => s.project_id === current.project_id && !membership(s.id));
        if (other) add(other);
      }
      focus = undefined;
      arrange(peer && panels.has(peer.id) ? peer.id : (panels.has(primary.restore) ? primary.restore : current.id));
      if (focus !== current.id && (peer || primary.restore)) land = focus;
      if (primary.initialTool) {
        const tool = primary.initialTool;
        const first = stored?.tools?.find?.(t => t?.tab === tool.tab && !t.detached && (!tool.app || t.app === tool.app));
        tool.app ??= first?.app;
        const key = toolKey(tool.tab,first?.slot);
        showTool(panels.get(current.id), tool.tab, null, false, true, tool, tool.app, null, null, first?.slot);
        panels.get(key)?.render();
        if (!peer && first?.active) arrange(key);
      }
      const reopen = Array.isArray(stored?.tools) ? stored.tools : [saved?.panel];
      for (const panel of reopen.slice(0, maxCells - MAX_PANES)) {
        const owner = panels.get(panel?.id);
        if (!owner?.s || !(primary.initialTool || prior.some(p => samePane(p, owner.s)))) continue;
        if (panel.tab === 'terminal' && panel.detached) {
          const slot = panel.detached;
          if (Number.isInteger(slot) && slot >= 1 && slot <= 48 && panels.get(terminalKey())?.source === owner && !panels.has(terminalKey(slot)) && toolPanes().filter(p => p.side.detached).length < 5) {
            const side = showTool(owner,'terminal',null,true,true,null,null,slot);
            if (side && panel.active && !peer) arrange(terminalKey(slot));
          }
          continue;
        }
        if (panels.has(toolKey(panel.tab,panel.slot)) || (panel.viewer && primary.initialTool?.tab === 'viewer')) continue;
        const tab = (cliNames.has(panel.tab) && owner.s.project_id) || (panel.tab === 'terminal' && (primary.allowed(owner.s) || primary.unsure())) ? panel.tab
          : panel.tab === 'agents' || !owner.s.project_id ? 'agents' : 'project';
        const key = toolKey(tab,panel.slot);
        if (panels.has(key)) continue;
        const side = showTool(owner, tab, null, true, true, null, panel.app, null, null, panel.slot);
        if (side) {
          side.pinned = panel.pinned === true;
          side.bottom = panel.bottom === true;
          if (Number.isSafeInteger(panel.height) && panel.height > 0) side.trayHeight = panel.height;
          if (Number.isFinite(panel.width) && panel.width > 0 && panel.width <= 4096) side.loose = panel.width;
          if (panel.active === true && !peer) arrange(key);
        }
      }
      mounting = false;
      if (count() > 1 && (!saved || peer)) {
        const active = selectedChat()?.s.id ?? current.id;
        focus = undefined; arrange(active);
      }
      if (panels.size === 1 && !partial && !others.length) {
        info.textContent = tr("Open another Pi session first.", "Pi 세션을 하나 더 열어 주세요.");
      }
      positionPanes();
      timer = setTimeout(tick, 3000);
    },
    select(other) {
      if (!other) { menu(); return; }
      grid.classList.remove("focused"); add(other);
    },
    jumpToPane(n) {
      const p = conversations()[n - 1];
      return p && plus.parentNode === bar && jumpTo(paneId(p), null, true);
    },
    update() { updateTab(home, current, primary.summary(), primary.visible); },
    close() {
      clearTimeout(timer); clearTimeout(speech); resize.disconnect(); restoreQuote?.();
      for (const pane of panels.values()) pane.close?.();
      for (const event of ['dragstart', 'dragover', 'drop']) main?.parentNode?.removeEventListener(event, movePane, true);
      main?.parentNode?.removeEventListener('dragend', endMove, true);
      endMove();
      main?.removeEventListener("focusin", enterMain);
      main?.removeEventListener("click", enterMain, true);
    },
  };
}

// A refresh never steals a selection or jumps to a different session during a read.
export function compare(current, sessions, draft) {
  const options = [current, ...sessions.filter((s) => s.id !== current.id && !s.twice)].slice(0, 100);
  const columns = h("div.compare-grid");
  const status = h("p.quiet", { role: "status" });
  let round = 0, timer, pending = false;
  const live = h("input", { type: "checkbox", onchange: schedule });
  function schedule() {
    clearTimeout(timer);
    if (!live.checked || !columns.isConnected || pending) return;
    timer = setTimeout(() => {
      if (!columns.isConnected || !dialog.open) return;
      if (document.hidden || columns.contains(document.activeElement) || !window.getSelection().isCollapsed) schedule();
      else refresh(true);
    }, 5000);
  }
  const selectors = [0, 1].map((n) => h("select", { "aria-label": n ? tr("Right session", "오른쪽 세션") : tr("Left session", "왼쪽 세션"), onchange: refresh },
    options.map((s, i) => h("option", { value: String(i), selected: i === n }, title(s)))));
  const dialog = sheet(tr("Compare sessions"), h("p.quiet", null, tr("Latest 20 entries per side · text only. Refresh to compare new replies.", "양쪽 최근 20건 · 텍스트만. 새 답변을 비교하려면 새로고침하세요.")),
    h("div.tools", null, selectors, tool("Refresh", refresh), h("label.check", null, live, tr("Live · 5s", "실시간 · 5초"))), status, columns);
  async function refresh(auto) {
    clearTimeout(timer);
    const ticket = ++round;
    const pair = selectors.map((s) => options[Number(s.value)]);
    pending = false;
    if (auto !== true) columns.replaceChildren();
    if (pair[0] === pair[1]) { status.textContent = tr("Choose two different open sessions.", "서로 다른 열린 세션 두 개를 선택하세요."); return; }
    pending = true;
    if (auto !== true) status.textContent = tr("Loading…");
    const sides = await Promise.all(pair.map(async (s) => {
      try {
        const data = await get(`/sessions/${encodeURIComponent(s.id)}?limit=20`);
        if (data.session.id !== s.id || data.session.twice || (s.boot && data.session.boot !== s.boot)) throw Error(tr("Session changed. Reopen comparison.", "세션이 바뀌었습니다. 비교를 다시 여세요."));
        return h("section", null, h("h3", null, title(s)), h("small", null, data.session.model || tr("Unknown model", "모델 미확인")),
          h("pre.words", { tabindex: 0 }, excerpt(data.entries)), h("a", { href: `#/session/${encodeURIComponent(s.id)}`, onclick: () => dialog.close() }, tr("Open conversation", "대화 열기")));
      } catch (e) { return h("p.warn", null, e.message); }
    }));
    if (ticket !== round || !dialog.open || !columns.isConnected) return;
    pending = false;
    schedule();
    if (auto === true && (columns.contains(document.activeElement) || !window.getSelection().isCollapsed || !live.checked)) return;
    const offsets = Array.from(columns.children, (side) => {
      const el = side.querySelector("pre");
      return el && el.scrollTop + el.clientHeight < el.scrollHeight - 8 ? el.scrollTop : null;
    });
    columns.replaceChildren(...sides);
    sides.forEach((side, i) => {
      const el = side.querySelector("pre");
      if (el) el.scrollTop = offsets[i] ?? el.scrollHeight;
    });
    status.textContent = "";
    if (draft && pair.includes(current) && sides.every((side) => side.matches("section"))) {
      const other = pair.find((s) => s !== current);
      if (other.project_id && other.project_id === current.project_id) status.append(tool("Copy current draft to the other session", () => {
        status.textContent = draft(other) ? tr("Appended text only. Nothing sent.", "텍스트만 추가했습니다. 전송하지 않았습니다.") : tr("Draft empty, too large or destination unavailable.", "초안이 비었거나 너무 크거나 대상을 사용할 수 없습니다.");
      }));
    }
  }
  refresh();
}

export function gallery(id, entries, preview) {
  const files = new Map(), photos = [];
  for (const e of entries.toReversed()) {
    if (e.images && e.session && photos.length < 20) photos.push(held(id, e));
    for (const file of e.files ?? []) if (files.size < 80 && !files.has(file.id)) files.set(file.id, file);
  }
  const all = [...files.values()];
  const dialog = sheet(tr("Gallery"), h("p.quiet", null, tr("Loaded entries · up to 80 files and 20 messages with pictures. Project files show their current contents.", "불러온 항목 · 파일 최대 80개, 사진 메시지 최대 20개. 프로젝트 파일은 현재 내용을 표시합니다.")),
    h("div.gallery", null, named(all.filter((f) => ["picture", "pdf", "file"].includes(f.kind))), photos),
    h("div.desk-list", null, all.filter((f) => !["picture", "pdf", "file"].includes(f.kind)).map((f) => rawTool(f.name, () => { dialog.close(); preview(f); }))),
    !all.length && !photos.length && h("p", null, tr("No pictures or files in loaded messages.", "불러온 메시지에 사진이나 파일이 없습니다.")));
}

export function checklist(entries) {
  const rows = [];
  for (const e of entries.toReversed()) {
    if (!["user", "assistant"].includes(e.kind) || !e.text) continue;
    let fence = null;
    for (const line of e.text.split("\n")) {
      const marker = /^\s*(`{3,}|~{3,})(.*)$/.exec(line);
      if (fence) {
        if (marker && marker[1].startsWith(fence) && !marker[2].trim()) fence = null;
        continue;
      }
      if (marker) { fence = marker[1]; continue; }
      const m = /^\s*[-*+] \[([ xX])\]\s+(.+)/.exec(line);
      if (m) rows.push({ id: e.id, done: m[1] !== " ", label: m[2].slice(0, 500) });
      if (rows.length === 100) return rows;
    }
    if (rows.length) break; // older versions of this plan must not count twice
  }
  return rows;
}

function taskBoard(project, rows, append) {
  const key = `oms-board ${project}`;
  const stages = [tr("To do", "할 일"), tr("In progress", "진행 중"), tr("Review", "검토"), tr("Done", "완료")];
  const board = h("div.task-board"), status = h("small.quiet", { role: "status" });
  const field = h("input", { maxlength: 500, placeholder: tr("New task", "새 할 일"), "aria-label": tr("New task", "새 할 일") });
  let cards, undo;
  try {
    const stored = sessionStorage.getItem(key) ?? "[]";
    if (stored.length > 320000) throw Error();
    cards = JSON.parse(stored);
    if (!Array.isArray(cards) || cards.length > 100 || !cards.every((c) => typeof c?.label === "string" && c.label.length <= 500 && Number.isInteger(c.stage) && stages[c.stage])) throw Error();
  } catch { return h("p", null, tr("Task board unavailable in this tab.", "이 탭에서 작업 보드를 열 수 없습니다.")); }
  function save(next) {
    if (next.length > 100) { status.textContent = tr("Limit: 100 tasks.", "100개까지만 저장할 수 있습니다."); return false; }
    try {
      if (next.length) sessionStorage.setItem(key, JSON.stringify(next)); else sessionStorage.removeItem(key);
    } catch { status.textContent = tr("Could not save changes.", "저장하지 못했습니다."); render(); return false; }
    undo = cards; cards = next; status.textContent = ""; render(); return true;
  }
  const back = tool("Undo", () => { if (undo && save(undo)) { undo = null; back.disabled = true; } });
  function add(items) {
    const seen = new Set(cards.map((c) => c.label));
    const next = [...cards];
    for (const { label, done } of items) if (label.trim() && !seen.has(label.trim())) {
      seen.add(label.trim()); next.push({ label: label.trim(), stage: done ? 3 : 0 });
    }
    if (next.length === cards.length) { status.textContent = tr("No new tasks.", "새 항목이 없습니다."); return false; }
    return save(next);
  }
  function render() {
    back.disabled = !undo;
    board.replaceChildren(...stages.map((name, stage) => {
      const list = cards.filter((c) => c.stage === stage);
      return h("section", null, h("strong", null, `${name} · ${list.length}`), list.map((card) => {
        const move = h("select", { "aria-label": `${tr("Move", "이동")} · ${card.label}` }, stages.map((s) => h("option", null, s)));
        move.selectedIndex = stage;
        move.onchange = () => save(cards.map((c) => c === card ? { ...c, stage: move.selectedIndex } : c));
        return h("article", null, h("span", null, card.label), h("div.tools", null, move,
          append && tool(tr("Draft", "초안"), () => { if (append(card.label)) board.closest("dialog").close(); else status.textContent = tr("Cannot add to this draft now.", "현재 초안에 추가할 수 없습니다."); }),
          h("button", { type: "button", "aria-label": `${tr("Remove", "삭제")} · ${card.label}`, onclick: () => save(cards.filter((c) => c !== card)) }, "×")));
      }));
    }));
  }
  render();
  const form = h("form.tools", null, field, h("button", { type: "submit" }, tr("Add", "추가")), back,
    rows.length && tool(tr("Import checklist", "목록 가져오기"), () => add(rows)) || null);
  form.onsubmit = (e) => { e.preventDefault(); if (add([{ label: field.value }])) field.value = ""; };
  return h("section", null, h("h3", null, tr("Project board", "프로젝트 보드")), h("small.quiet", null, tr("This tab only · cleared on logout · no automatic actions", "이 탭에만 저장 · 로그아웃 시 삭제 · 자동 실행 안 함")), form, status, board);
}

export function plan(entries, jump, project, append) {
  const rows = checklist(entries);
  const n = rows.filter((r) => r.done).length;
  const dialog = sheet(tr("Task progress"), project && taskBoard(project, rows, append), h("p.quiet", null, tr("Latest Markdown checklist in loaded prompts or replies · up to 100 tasks.", "불러온 질문이나 답변의 최신 마크다운 체크리스트 · 최대 100개.")),
    rows.length ? [h("h3", null, `${n}/${rows.length} · ${Math.round(100 * n / rows.length)}%`), h("progress", { value: n, max: rows.length }),
      h("div.desk-list", null, rows.map((r) => tool(`${r.done ? "☑" : "☐"} ${r.label}`, () => { dialog.close(); jump(r.id); })))]
      : h("p", null, tr("No checklist yet. Write tasks as - [ ] task and - [x] done.", "아직 체크리스트가 없습니다. - [ ] 할 일, - [x] 완료 형식으로 쓰세요.")));
}

export function notes(project, append) {
  const key = `oms-notes ${project}`;
  const field = h("textarea", { rows: 12, maxlength: 16000, "aria-label": tr("Project notes", "프로젝트 메모") });
  try { field.value = sessionStorage.getItem(key) ?? ""; } catch { /* still usable as a scratchpad */ }
  const status = h("p.quiet", { role: "status" });
  let saved = field.value;
  const save = tool("Save", () => {
    try {
      if (field.value.trim()) sessionStorage.setItem(key, field.value); else sessionStorage.removeItem(key);
      saved = field.value;
      status.textContent = tr("Saved in this tab.", "이 탭에 저장했습니다.");
    } catch { status.textContent = tr("Cannot save. Copy the text before closing.", "저장할 수 없습니다. 닫기 전에 내용을 복사하세요."); }
  });
  const dialog = sheet(tr("Project notes"), h("p.quiet", null, tr("Rules and reminders for this project in this tab. Never injected or sent automatically. Save an empty note to remove it.", "프로젝트별로 이 탭에만 저장하는 메모입니다. 자동으로 전송하지 않습니다. 내용을 비우고 저장하면 삭제됩니다.")), field, status,
    h("div.tools", null, save, append && tool("Add to draft", () => {
      if (!field.value.trim() || !append(field.value)) status.textContent = tr("Cannot add to this draft now.", "현재 초안에 추가할 수 없습니다.");
      else if (field.value !== saved) status.textContent = tr("Added to draft · Unsaved", "초안에 추가됨 · 메모 저장 안 됨");
      else dialog.close();
    })));
  keeps(dialog, () => field.value !== saved);
  field.oninput = () => { status.textContent = field.value === saved ? "" : tr("Unsaved", "저장 안 됨"); };
  saveKeys(field, save);
}

export function editCopy(name, source) {
  const field = h("textarea.large-draft", { spellcheck: "false", "aria-label": tr("Edit text copy", "글 사본 편집"), maxlength: 262144 });
  field.value = source;
  const original = field.value; // The textarea normalizes CRLF.
  const canLeave = () => field.value === original || confirm(tr('Discard your edits?'));
  const eol = source.includes("\r\n") ? "\r\n" : "\n";
  const status = h("p.quiet", null, tr("Local text only. Download a new copy; the original file stays unchanged.", "이 화면의 텍스트만 편집합니다. 편집한 사본을 다운로드하세요. 원본 파일은 바뀌지 않습니다."));
  const dialog = sheet(name, status, field, h("div.tools", null, tool("Download edited copy", () => {
    downloadText(name.split("/").at(-1), field.value.replaceAll("\n", eol));
    status.textContent = tr("Download requested. The source file has not changed.", "다운로드를 요청했습니다. 원본 파일은 그대로입니다.");
  }), tool("Reset", () => { if (canLeave()) field.value = original; })));
  keeps(dialog, () => field.value !== original);
  field.focus();
}

export function archive(session, entries) {
  let rows;
  try {
    const raw = sessionStorage.getItem(archiveKey) || "[]";
    rows = raw.length <= 1500000 && JSON.parse(raw);
    if (!Array.isArray(rows) || rows.length > 30 || !rows.every((r) => typeof r?.text === "string" && typeof r.name === "string" && Number.isFinite(r.at))) throw Error();
  } catch { return sheet(tr("Saved conversations"), tr("Archive unavailable. Existing data was left alone.", "보관함을 쓸 수 없습니다. 있던 자료는 그대로 두었습니다.")); }
  let trash = false;
  const status = h("p.quiet", { role: "status" });
  const list = h("div.desk-list");
  const filter = h("input", { type: "search", placeholder: tr("Search saved conversations", "저장된 대화 검색"), oninput: render });
  const toggle = tool("Trash", () => { trash = !trash; toggle.textContent = tr(trash ? "Archive" : "Trash"); render(); });
  function save(next, done = tr("Saved in this tab.", "이 탭에 저장했습니다.")) {
    const json = JSON.stringify(next);
    if (next.length > 30 || json.length > 1500000) { status.textContent = tr("Archive full. Export Markdown or remove items from Trash.", "보관함이 가득 찼습니다. Markdown으로 내보내거나 휴지통에서 항목을 영구 삭제하세요."); return; }
    try { sessionStorage.setItem(archiveKey, json); rows = next; render(); status.textContent = done; }
    catch { status.textContent = tr("Cannot save in this tab. Nothing changed.", "이 탭에 저장할 수 없습니다. 바뀐 것은 없습니다."); }
  }
  function render() {
    const q = searchText(filter.value.trim());
    list.replaceChildren(...rows.filter((r) => !!r.trash === trash && searchText(`${r.name}\n${r.text}`).includes(q)).map((r) => h("div", null,
      h("details", null, h("summary", null, r.name, " · ", stamp(r.at)), h("pre.words", null, clean(r.text))),
      h("div.tools", null, tool("Export", () => downloadText("conversation.md", r.text)), tool(trash ? "Restore" : "Move to trash", () => save(rows.map((v) => v === r ? { ...r, trash: !trash } : v), trash ? tr("Restored.", "복원했습니다.") : tr("Moved to trash.", "휴지통으로 옮겼습니다."))),
        trash && tool("Delete permanently", () => { if (confirm(tr("Permanently delete this saved copy?", "이 사본을 영구 삭제할까요? 되돌릴 수 없습니다."))) save(rows.filter((v) => v !== r), tr("Deleted.", "삭제했습니다.")); })))));
    if (!list.childElementCount) list.textContent = q ? tr("No matching snapshots.", "일치하는 사본이 없습니다.") : tr("Nothing here.", "비어 있습니다.");
  }
  sheet(tr("Saved conversations"), h("p.quiet", null, tr("Up to 30 text snapshots in this tab, including previews. Logout clears them. No Pi session is deleted.", "미리보기를 포함해 이 탭에 텍스트 사본을 최대 30개 저장합니다. 로그아웃하면 사라집니다. Pi 세션은 삭제하지 않습니다.")),
    h("div.tools", null, filter, toggle, session && tool("Save loaded text", () => {
      const text = transcript(entries);
      if (!text) { status.textContent = tr("No conversation text loaded.", "불러온 대화 내용이 없습니다."); return; }
      save([{ name: title(session), text, at: Math.floor(Date.now() / 1000) }, ...rows]);
    })), status, list);
  render();
}
