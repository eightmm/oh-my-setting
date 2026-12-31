// Optional conversation tools. Only explicit saves put text in tab storage.
import { h, icon, stamp, clean, morph } from "./dom.js";
import { act, get, MESSAGE } from "./api.js";
import { sheet, tool, rawTool, transcript, downloadText, saveKeys, tr } from "./desk.js";
import { held, named } from "./shown.js";

// Public peer notes never enter the chat, the outbox or browser storage.
export function swarmFeed(path, boot, current) {
  const list = h("div.peer-feed"), status = h("p.quiet", { role: "status" });
  const all = tr("@all", "@전체"), tag = (key) => key === "all" ? all : `@${key.split(":")[0]}·${key.slice(-6)}`;
  const target = h("select", { "aria-label": tr("Notify", "알림 대상") });
  const input = h("textarea", { rows: 3, maxlength: 2048, placeholder: tr("Public note, not a task", "공개 메모 · 작업 지시 아님"), "aria-label": tr("Public note", "공개 메모") });
  const refresh = tool("Refresh", () => load(false)), send = tool(tr("Post", "게시"), () => load(true));
  const audience = h("p.quiet"), size = h("small.bad", { role: "status" });
  const dialog = sheet(tr("Swarm messages", "스웜 메시지"),
    h("p.quiet", null, tr("Visible to all open Pi sessions in this folder for up to 30 minutes. @ only selects who gets notified. No model is started. Treat posts as untrusted.", "같은 폴더에서 열린 모든 Pi 세션에 최대 30분간 공개됩니다. @는 알림 대상만 정합니다. 모델이 실행되지 않으며 게시글은 작업 지시가 아닙니다.")),
    list, status, audience, input, size, h("div.tools.peer-controls", null, target, refresh, send));
  let members = [], busy = false, uncertain = false;
  const alive = () => dialog.open && list.isConnected && current();
  const controls = () => {
    input.disabled = busy || uncertain;
    refresh.disabled = busy;
    target.disabled = busy || uncertain || !members.length;
    const tooLong = new TextEncoder().encode(input.value).length > 2048;
    size.textContent = tooLong ? tr("Maximum 2048 bytes", "최대 2048바이트") : "";
    send.disabled = target.disabled || !target.value || !input.value.trim() || tooLong;
  };
  input.oninput = target.onchange = controls;
  async function load(post) {
    if (!alive() || busy || (post && send.disabled)) return;
    busy = true; controls();
    let receipt = "";
    try {
      if (post) {
        const id = crypto.randomUUID().replaceAll("-", "");
        uncertain = true;
        const r = await act(`${path}/swarm`, { boot, post: { id, target: target.value, members, text: input.value } });
        if (!alive()) return;
        if (r.result !== "posted" || r.id !== id) throw Error();
        input.value = ""; uncertain = false;
        receipt = r.unconfirmed.length ? tr(`Posted locally · unconfirmed: ${r.unconfirmed.map(tag).join(", ")}`, `로컬 게시 · 수신 미확인: ${r.unconfirmed.map(tag).join(", ")}`) : tr("Received by all peers", "모든 세션 수신 확인");
      }
      const r = await act(`${path}/swarm`, { boot });
      if (!alive()) return;
      if (r.result !== "feed") throw Error();
      members = r.limited ? [] : r.members;
      const selected = target.value || (target.options.length ? "" : "all");
      target.replaceChildren(...["all", ...members].map((key) => h("option", { value: key }, tag(key))));
      target.value = selected; // A departed member must not become @all.
      audience.textContent = r.limited ? tr("Incomplete roster · posting unavailable", "목록 불완전 · 게시 불가") : members.length ? tr(`Public to: ${members.map(tag).join(", ")}`, `공개 대상: ${members.map(tag).join(", ")}`) : tr("No other Pi here", "같은 폴더에 다른 Pi가 없습니다");
      list.replaceChildren(...r.posts.slice().reverse().map((p) => h("article", null,
        h("small", null, p.peer === r.from ? tr("This Pi", "이 Pi") : tag(p.peer), " → ", p.mention === r.from ? tr("@you", "@나") : tag(p.mention), " · ", stamp(p.at)), h("p.words", null, p.text))));
      status.textContent = receipt || (uncertain ? tr("Delivery unknown. Check the feed before posting again.", "수신 미확인 · 다시 게시하기 전에 확인하세요.") : r.posts.length ? "" : tr("No posts yet", "게시글이 없습니다"));
    } catch {
      members = [];
      status.textContent = receipt || (uncertain ? tr("Delivery unknown. Refresh before posting again.", "수신 미확인 · 먼저 새로고침하세요.") : tr("Cannot load the board. Check Pi and refresh.", "게시판을 불러올 수 없습니다. Pi를 확인하고 새로고침하세요."));
    } finally { busy = false; controls(); }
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
      info.textContent = `${result.result} ${result.why ?? ""}`;
    } catch (err) { info.textContent = `${err.message} · ${tr("Check the session before retrying.", "재시도하기 전에 대화를 확인하세요.")}`; }
    refresh();
  });
  const dialog = sheet("Edit and resend", h("p.quiet", null, tr("New turn · text only. Keeps your current draft and the original message.", "새 메시지로 텍스트만 보냅니다. 현재 초안과 원본은 그대로 유지됩니다.")), input, h("div.tools", null, append, send), info);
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
    if (r.result !== "ok") throw Error(r.why || "Pi changed. Reopen Mobile push.");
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
          if (!await sub.unsubscribe()) throw Error("Could not unsubscribe. Check browser permissions.");
          if (data.active) await request(sub.endpoint, false);
          status.textContent = off;
        } else {
          if (await Notification.requestPermission() !== "granted") throw Error(tr("Notification permission not granted.", "알림 권한이 없습니다."));
          await service.register("/push-worker.js", { scope: "/" });
          const registration = await Promise.race([service.ready, new Promise((_, reject) => setTimeout(() => reject(Error("Service worker is not ready.")), 10000))]);
          if (!dialog.open || !actions.isConnected) return;
          sub = await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: data.key });
          try {
            const enabled = await request(sub.endpoint, true);
            if (!enabled.active || enabled.key !== data.key || !actions.isConnected || !dialog.open) throw Error("Session changed. Reopen Mobile push.");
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
  let busy = false;
  async function update(version, rows) {
    if (busy) return;
    busy = true;
    status.textContent = tr("Working…");
    try {
      const data = await act(`/sessions/${encodeURIComponent(session.id)}/queue`, { at, version, rows });
      if (!list.isConnected || !dialog.open) return;
      if (data.result !== "ok") throw Error(data.why || "Session changed. Reopen the queue.");
      status.textContent = tr(`${data.rows.length}/8 ${data.paused ? "paused" : "pending"} · Changes take effect only after Save.`, `${data.rows.length}/8 ${data.paused ? "일시 정지" : "대기 중"} · 저장해야 변경 사항이 반영됩니다.`);
      const fields = data.rows.map(make);
      function make(text) {
        const field = h("textarea", { rows: 3, maxlength: 4096, "aria-label": "Follow-up" });
        field.value = text;
        return field;
      }
      function render() {
        list.replaceChildren(...fields.map((field, i) => h("div", null, field, h("div.tools", null,
          tool("↑", () => { if (!busy) { fields.splice(i - 1, 0, ...fields.splice(i, 1)); render(); } }, !i),
          tool("↓", () => { if (!busy) { fields.splice(i + 1, 0, ...fields.splice(i, 1)); render(); } }, i === fields.length - 1),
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
    } catch (e) { status.textContent = e.message; }
    finally { busy = false; }
  }
  update();
}

// Each session checks its own boot, turn, model and billing policy at delivery.
export function askBoth(current, peers, initial, valid) {
  const ready = (s) => s?.model && !s.twice && s.boot && s.state === "idle" && !s.compacting;
  const others = peers.filter((s) => ready(s) && s.model !== current.model).slice(0, 50);
  if (!ready(current) || !others.length) return sheet(tr("Ask two models"), h("p", null, tr("Open two idle sessions in this project with different models selected.", "이 프로젝트에서 서로 다른 모델을 선택한 대기 상태 세션 두 개를 여세요.")));
  const select = h("select", { "aria-label": "Second model" }, others.map((s, i) => h("option", { value: String(i) }, `${s.model} · ${title(s)}`)));
  const prompt = h("textarea", { rows: 8, "aria-label": "Shared question" });
  prompt.value = initial;
  const status = h("div", { role: "status" });
  const send = tool("Send to both", async () => {
    const other = others[Number(select.value)], text = prompt.value;
    if (!valid(other) || !text.trim() || /^[!/]/.test(text.trim()) || new TextEncoder().encode(text).length > MESSAGE) {
      status.textContent = tr("Check the sessions and enter a question, not a command.", "세션을 확인하고 명령 대신 질문을 입력하세요."); return;
    }
    if (!confirm(tr(`Send the same text to ${current.model} and ${other.model}? Both sessions can run tools in this project. One may succeed even if the other refuses.`, `${current.model} 및 ${other.model}에 같은 질문을 보낼까요? 두 세션 모두 이 프로젝트에서 도구를 실행할 수 있으며 한쪽만 성공할 수도 있습니다.`))) return;
    send.disabled = select.disabled = prompt.readOnly = true;
    const pair = [current, other];
    const results = pair.map((s) => h("p", null, `${s.model}: sending…`));
    status.replaceChildren(...results);
    await Promise.all(pair.map(async ({ id, boot, turn, model }, i) => {
      try {
        const token = crypto.randomUUID().replaceAll("-", "");
        const r = await act(`/sessions/${encodeURIComponent(id)}/send`, { id: token, text, when: "now", target: { boot, turn, model } });
        results[i].textContent = `${model}: ${r.result} ${r.why || ""}`;
      } catch (e) { results[i].textContent = `${model}: ${e.message} Check the session before retrying.`; }
    }));
    status.append(tool("Compare replies", () => compare(current, [other])));
  });
  sheet(tr("Ask two models"), h("b", null, `${current.model} · ${title(current)}`), select,
    h("p.quiet", null, "Text only. The original draft stays unchanged. Each session uses its own conversation history and permissions."), prompt, send, status);
}

// Keep split drafts apart from the main composer, including across a Pi restart.
const splits = new Map(), assignments = new Map();
const ownerKey = (s) => JSON.stringify([s.id, s.boot, s.directory]);
// These are local planning notes, not leases. Compare paths only inside the same folder.
function overlaps(a, b) {
  const key = (text) => text.normalize("NFKC").trim().toLowerCase().replace(/\s+/g, " ");
  const path = (s) => s.trim().replace(/^\.\//, "").replace(/\/+$/, "");
  const x = path(a.scope), y = path(b.scope);
  return key(a.task) === key(b.task) || (x && y && (x === y || x.startsWith(`${y}/`) || y.startsWith(`${x}/`)));
}
const layoutKey = "oms-split-layout", MAX_PANES = 6;
const groups = new Map(); // One group per primary project, most recent last.
let layout = [];
try {
  const raw = sessionStorage.getItem(layoutKey);
  if (raw && raw.length <= 65536) {
    const saved = JSON.parse(raw);
    for (const group of (Array.isArray(saved) ? saved.slice(-16) : [saved])) {
      const { panes, active } = group ?? {};
      if (!Array.isArray(panes) || panes.length < 2 || panes.length > MAX_PANES || JSON.stringify(group).length > 4094 ||
          !panes.every((s) => typeof s?.id === "string" && typeof s.boot === "string" && (s.project === null || typeof s.project === "string")) ||
          new Set(panes.map((s) => s.id)).size !== panes.length || !panes.some((s) => s.id === active)) continue;
      groups.set(panes[0].project, group);
      layout = panes;
    }
  }
} catch { /* Storage is optional. */ }
function saveGroups() {
  try {
    if (groups.size) sessionStorage.setItem(layoutKey, JSON.stringify([...groups.values()]));
    else sessionStorage.removeItem(layoutKey);
  } catch { /* Keep this page's groups in memory. */ }
}
function remember(active) {
  const project = layout[0]?.project;
  groups.delete(project);
  if (active) {
    groups.set(project, { panes: layout, active });
    if (groups.size > 16) groups.delete(groups.keys().next().value);
  }
  saveGroups();
}
export function dismissSplit() { remember(null); }
export function clearSplits() { assignments.clear(); splits.clear(); groups.clear(); layout = []; dismissSplit(); }
const samePane = (a, b) => a && b && !b.twice && a.id === b.id && a.boot === b.boot && a.project === (b.project_id ?? null);
export function restoreSplit(row, sessions) {
  const group = groups.get(row.project_id ?? null);
  if (!group || !samePane(group.panes[0], row) || !group.panes.slice(1).some((p) => sessions.some((s) => samePane(p, s)))) return null;
  layout = group.panes;
  return group.active;
}
function groupBox(rows, projects = [], button, dismiss, unavailable = false) {
  const name = tr(`Split chat · ${rows.length}`, `분할 대화 · ${rows.length}`);
  const ids = new Set(rows.map((s) => s?.project_id).filter(Boolean));
  const same = ids.size === 1 && rows.every((s) => s?.project_id);
  const project = (s) => projects.find((p) => p.id === s?.project_id)?.name || s?.project_id || tr("Unassigned", "소속 미확인");
  const scope = same ? project(rows[0]) : ids.size > 1 ? tr(`${ids.size} projects`, `프로젝트 ${ids.size}개`) : tr("Project unknown", "프로젝트 미확인");
  const items = rows.map((s, i) => {
    const tag = !same && s ? project(s) : null;
    const item = button(s, i, tag);
    if (unavailable && tag) item.append(h("span.split-project", { title: s.directory || tag }, tag));
    return item;
  });
  return h("section.split-group", { "data-key": "split-group", "aria-label": name },
    h("strong", null, icon("sessions"), name, h("span.split-scope", { title: scope }, scope),
      dismiss && h("button.forget-split", { type: "button", "aria-label": tr("Close split chat", "분할 닫기"), onclick: dismiss }, "×")),
    unavailable ? items : h("ul.proj-sessions", null, items));
}
// Active panes take precedence over recent saved groups, including mixed-project groups.
export function* splitLayouts(sessions, taken = new Set()) {
  if (!groups.size) return;
  const byId = new Map(sessions.map((s) => [s.id, s]));
  for (const [project, group] of [...groups].reverse()) {
    const { panes } = group;
    if (panes.some((p) => taken.has(p.id))) continue;
    const rows = panes.map((p) => samePane(p, byId.get(p.id)) ? byId.get(p.id) : null);
    const available = Boolean(rows[0] && rows.slice(1).some(Boolean));
    if (available) for (const row of rows) if (row) taken.add(row.id);
    yield { rows, panes, available, active: group.active,
      select(s) {
        if (!available || groups.get(project) !== group || !rows.includes(s) || !s) return null;
        layout = panes; remember(s.id);
        return rows[0];
      },
      forget() {
        if (groups.get(project) !== group) return;
        groups.delete(project); saveGroups();
      },
    };
  }
}
export function* savedGroups(sessions, projects, taken, resume, redraw, item) {
  for (const { rows, panes, available, select, forget } of splitLayouts(sessions, taken)) {
    const box = groupBox(rows, projects, (s, i, tag) => {
      if (!available || !s) {
        const offline = h("button", { type: "button", "data-key": panes[i].id, disabled: true },
          h("small", null, i + 1), h("span", null, s ? title(s) : tr("Unavailable", "연결 안 됨")));
        return available ? h("li", null, offline) : offline;
      }
      return item(s, { project: tag, select() {
        const primary = select(s);
        if (!primary) return;
        document.querySelector("#switcher:popover-open")?.hidePopover();
        resume(primary);
      } });
    }, () => { forget(); redraw(); }, !available);
    box.dataset.key = `saved-split:${panes[0].id}`;
    yield { box, rows: available ? rows : [] };
  }
}

export function splitChat(current, sessions, alive, writable, peer, primary) {
  const others = sessions.filter((s) => s.boot && !s.twice && s.id !== current.id && s.id !== peer?.id);
  const retained = new Set(layout.map((p) => p.id));
  const rank = (s) => retained.has(s.id) ? 0 : current.project_id && current.project_id === s.project_id ? 1 : 2;
  const options = [current, ...(peer ? [peer] : []), ...others.toSorted((a, b) => rank(a) - rank(b))].slice(0, 100);
  const panels = new Map(), grid = h("div.split-grid"), tabs = h("div.split-tabs");
  const label = (s) => `${title(s)} · ${s.model || "?"} · ${s.directory || s.project_id || s.id}`;
  const scope = (s) => s.project_id && s.project_id === current.project_id ? tr("Same project", "같은 프로젝트") : primary.project(s.project_id) || s.project_id || tr("Unassigned", "소속 미확인");
  const pick = h("select", { "aria-label": tr("Add conversation", "대화 추가"), onchange: () => {
    if (!open() || !pick.value) return;
    chooser?.close();
    if (pick.value.startsWith("draft:")) return recover(pick.value.slice(6));
    const s = options[Number(pick.value)];
    if (s && pick.value) add(s);
  } });
  const info = h("small.quiet", { role: "status" });
  const utility = Symbol("utility"), chats = () => [...panels.values()].filter((p) => p.s);
  const count = () => panels.size - Number(!!panels.get(utility)?.docked);
  let focus, timer, chooser, paused = false;
  const pause = rawTool(tr("Pause live", "갱신 중지"), () => {
    paused = !paused;
    pause.textContent = paused ? tr("Resume live", "갱신 재개") : tr("Pause live", "갱신 중지");
    if (!paused) refresh();
  });
  const close = rawTool("×", primary.close);
  close.setAttribute("aria-label", tr("Close split chat", "분할 닫기"));
  const addLabel = tr("Add pane", "창 추가");
  const plus = h("button.split-add", { type: "button", title: addLabel, "aria-label": addLabel, onclick: menu }, "＋");
  const boardLabel = tr("Team board", "상황판");
  const board = h("button.split-board", { type: "button", title: boardLabel, "aria-label": boardLabel, onclick: showBoard }, icon("agents"), boardLabel);
  const more = h("button", { type: "button", "aria-label": tr("Split options", "분할 설정"), onclick: () => {
    const dialog = sheet(tr("Split options", "분할 설정"), h("p.quiet", null, tr("Side drafts last until reload. Tools do not reopen automatically.", "보조 초안은 새로고침 전까지 유지됩니다. 도구 창은 자동으로 열리지 않습니다.")),
      h("div.tools", null, pause, tool("Refresh", () => { dialog.close(); refresh(); })));
  } }, icon("more"));
  const tools = [plus, board, info, more, close];
  const bar = h("div.split-bar", null, tools);
  function menu() {
    const source = focus === utility ? panels.get(utility).source : panels.get(focus);
    const s = source.s;
    const action = (tab, glyph, name, disabled = false) => rawTool([icon(glyph), name], () => {
      chooser.close();
      if (open() && panels.get(s.id) === source) showTool(source, tab);
    }, disabled);
    pick.value = "";
    chooser = sheet(addLabel, h("div.split-choices", null,
      h("label", null, tr("Conversation", "대화"), pick),
      h("small.quiet", null, primary.project(s.project_id) || s.project_id || title(s), " · ", title(s)),
      action("terminal", "terminal", tr("Terminal", "터미널"), !primary.allowed(s)),
      action("agents", "agents", tr("Agents", "에이전트")), action("project", "projects", tr("Project", "프로젝트"), !s.project_id),
      h("small.quiet", null, tr("Tools share one pane. Terminal opens a host shell.", "도구는 한 칸에서 전환합니다. 터미널은 호스트 셸을 엽니다."))));
  }
  function dropTool() {
    const p = panels.get(utility);
    if (!p) return false;
    panels.delete(utility); p.close(); p.node.remove(); p.tab.remove();
    arrange(panels.has(focus) ? focus : p.source.s.id); primary.changed();
    return true;
  }
  function showTool(source, tab, docked = false) {
    if (!open() || !source || !panels.has(source.s.id)) return;
    if (tab === "terminal" && !primary.allowed(source.s)) return;
    docked ||= chats().length >= MAX_PANES;
    const old = panels.get(utility);
    if (old && source !== old.source) dropTool();
    grid.classList.remove("focused");
    if (!panels.has(utility)) {
      const side = primary.console(), s = source.s;
      const node = h("section.split-pane.split-tool"), host = h("div.with-console");
      const button = rawTool("", () => arrange(utility));
      const enter = () => { if (open() && focus !== utility && panels.get(utility)?.node === node) choose(utility); };
      node.addEventListener("focusin", enter); node.addEventListener("click", enter, true);
      node.append(host); tabs.append(button); grid.append(node);
      side.of(s.project_id ?? null); side.render(primary.allowed(s), s.id, false);
      const owner = source.view ?? primary;
      side.feed = () => owner.feed();
      side.compose = (text) => panels.get(utility)?.side === side && !owner.summary().error && owner.compose(text);
      side.shareScreen = () => owner.shareScreen(side);
      panels.set(utility, { source, side, node, tab: button, read() {}, close: () => side.close(), render() {
        if (!side.open) return dropTool();
        const next = side.render(primary.allowed(s), s.id, false);
        if (host.firstChild) morph(host.firstChild, next); else host.append(next);
        const name = tr(({ agents: "Agents", terminal: "Terminal", project: "Project", viewer: "Viewer" })[side.tab]);
        const shell = side.tab === "terminal";
        button.textContent = `${name} · ${shell ? primary.project(s.project_id) || s.project_id : title(owner.summary().row ?? s)}`;
        button.title = shell ? primary.root(s.project_id) || button.textContent : button.textContent;
        node.setAttribute("aria-label", button.textContent);
      } });
    }
    const p = panels.get(utility);
    p.docked = docked;
    p.node.classList.toggle("docked", docked);
    p.side.show(tab); arrange(utility); primary.changed();
  }
  let boardUpdate;
  function showBoard() {
    const roster = h("div.split-roster");
    const room = sheet(boardLabel, h("p.quiet", null, tr("Local plans until reload. Check the folder board before editing. Drafts are not sent.", "담당 메모는 이 탭에서 새로고침 전까지 유지됩니다. 편집 전 폴더 게시판을 확인하세요. 초안은 자동 전송되지 않습니다.")), roster);
    const cards = chats().map((p) => {
      const { s, view } = p, source = view ?? primary, key = ownerKey(s);
      const valid = () => open() && roster.isConnected && room.open && panels.get(s.id) === p;
      const select = () => { if (valid()) { room.close(); grid.classList.remove("focused"); arrange(s.id); } };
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
        if (view ? view.addQuote(text, tr("Worker", "워커")) : primary.task(text)) select();
        else hint.textContent = tr("Cannot add to this draft.", "지금은 초안에 추가할 수 없습니다.");
      });
      function check() {
        const record = { task: task.value.trim(), scope: scope.value.trim() };
        const other = record.task && chats().find(({ s: r }) => {
          const theirs = assignments.get(ownerKey(r));
          return r !== s && s.directory && r.directory === s.directory && theirs?.task && overlaps(record, theirs);
        });
        hint.textContent = other ? `${tr("Overlaps", "중복 범위")} · ${title(other.s)}` : "";
        hint.className = other ? "bad" : "quiet";
        draft.disabled = !record.task || !!other || !writable() || !!source.summary().error;
        return !draft.disabled;
      }
      task.oninput = scope.oninput = () => {
        if (!valid()) return;
        assignments.delete(key);
        if (task.value || scope.value) assignments.set(key, { task: task.value, scope: scope.value });
        if (assignments.size > 96) assignments.delete(assignments.keys().next().value);
        for (const card of cards) card.check();
      };
      const feed = tool(tr("Messages", "게시판"), () => { if (valid()) { room.close(); source.feed(); } });
      const agents = tool(tr("Workers", "워커"), () => { if (valid()) { room.close(); showTool(p, "agents", true); } });
      roster.append(h("article", { "data-session": s.id }, rawTool([name, state], select),
        h("small.quiet", { title: s.directory }, primary.project(s.project_id) || s.directory, " · ", s.model || "?"), workers, goal, task, scope, hint,
        h("div.tools", null, feed, agents, draft)));
      if (s.project_id) get(`/projects/${encodeURIComponent(s.project_id)}/runs?session=${encodeURIComponent(s.id)}`).then(({ runs }) => {
        if (!valid()) return;
        const recent = runs.filter((r) => r.session === s.id).slice(0, 50);
        const live = recent.filter((r) => ["starting", "running", "orphaned"].includes(r.status));
        workers.textContent = tr(`Recent runs · ${live.length} active / ${recent.length}`, `최근 실행 · 진행 ${live.length} / ${recent.length}`);
      }).catch(() => { if (valid()) workers.textContent = tr("Runs unavailable", "실행 정보 없음"); });
      return { check, update() {
        const { row, error } = source.summary();
        name.textContent = title(row ?? s);
        state.textContent = error ? tr("Unavailable", "연결 안 됨") : tr(row?.compacting ? "compacting" : row?.state ?? "loading");
        const g = row?.goal;
        goal.textContent = g ? `${g.state === "paused" ? tr("Paused", "일시정지") : tr("Goal", "목표")} ${g.total ? `${g.verified}/${g.total}` : ""} · ${g.objective}` : "";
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
  // Only drafts without an open companion. Reading one never targets a new Pi boot.
  function recover(key) {
    const draft = splits.get(key);
    pick.value = "";
    if (!draft || draft.busy) return;
    const text = h("textarea", { readonly: true, rows: 2, "aria-label": draft.label });
    text.value = draft.draft;
    if (draft.pictures?.length) text.placeholder = tr("Reopen this chat to access attachments.", "첨부 파일은 해당 대화를 다시 열어 확인하세요.");
    const back = () => { arrange(focus); plus.focus(); };
    const discard = rawTool(tr("Discard", "삭제"), () => {
      if (splits.get(key) !== draft || draft.busy || !open()) return;
      if (!confirm(`${tr("Discard this draft?", "이 초안을 삭제할까요?")}\n${draft.label}`)) return;
      splits.delete(key); back();
    });
    const copy = rawTool(tr("Copy", "복사"), async () => {
      text.select();
      try { await navigator.clipboard.writeText(draft.draft); copy.textContent = tr("Copied", "복사됨"); }
      catch { text.focus(); text.select(); copy.textContent = tr("Select & copy", "선택 복사"); }
    });
    bar.replaceChildren(h("div.recovered-draft", null,
      h("strong", null, draft.uncertain && tr("Check delivery first · ", "전송 여부 확인 필요 · "), draft.label),
      text, copy, discard, tool("Back", back)));
    text.focus();
  }
  const open = () => grid.isConnected && alive();
  function refresh() { if (open()) for (const pane of panels.values()) pane.read(); }
  function tick() {
    if (!open()) return;
    if (!paused && !document.hidden) refresh();
    timer = setTimeout(tick, 3000);
  }
  const resize = new ResizeObserver(() => {
    if (!open()) return;
    if (tabs.clientWidth) panels.get(focus)?.tab.scrollIntoView({ block: "nearest", inline: "nearest" });
  });
  resize.observe(tabs);
  const home = rawTool(title(current), () => { grid.classList.remove("focused"); arrange(current.id); });
  tabs.append(home);
  panels.set(current.id, { s: current, tab: home, read: () => {}, quote(from, text) {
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
    const restore = restoreQuote = () => { choices.replaceWith(button); restoreQuote = null; };
    choices.append(...peers.map((peer) => rawTool(`${title(peer.s)} · ${peer.s.id}`, () => {
      if (valid() && writable() && peer.quote(from, text)) restore();
      else alert(tr("Check the destination and draft size. Nothing added.", "대상과 초안 길이를 확인하세요. 추가하지 않았습니다."));
    })), tool("Cancel", () => { restore(); button.focus(); }));
    button.replaceWith(choices);
    choices.querySelector("button").focus();
  }
  function enterMain() { if (focus !== current.id && open()) choose(current.id); }
  function choose(id) {
    if (focus !== id) primary.changed();
    if (!mounting && id !== utility && chats().length > 1 && (focus !== id || Number(grid.dataset.count) !== count())) {
      layout = chats().map(({ s }) => ({ id: s.id, boot: s.boot, project: s.project_id ?? null }));
      remember(id);
    }
    focus = id;
    for (const [key, pane] of panels) {
      pane.node?.classList.toggle("chosen", key === focus);
      pane.tab.setAttribute("aria-pressed", String(key === focus));
      if (key === focus && pane.tab.hasAttribute("data-new")) {
        pane.tab.removeAttribute("data-new");
        pane.tab.setAttribute("aria-label", pane.tab.textContent);
      }
      if (key === current.id) grid.classList.toggle("primary", key === focus);
    }
    panels.get(id).tab.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
  function arrange(id) {
    choose(id);
    if (Number(grid.dataset.count) !== count()) primary.changed();
    grid.dataset.count = count();
    if (plus.parentNode !== bar) bar.replaceChildren(...tools);
    const drafts = [...splits].filter(([key, d]) => !d.busy && ![...panels.values()].some((p) => p.key === key));
    pick.replaceChildren(h("option", { value: "" }, count() >= MAX_PANES ? tr("6 of 6", "6개 중 6개") : tr("Choose conversation", "대화 선택")),
      ...(count() >= MAX_PANES ? [] : options.flatMap((s, i) => panels.has(s.id) ? [] : [h("option", { value: String(i) }, `${scope(s)} · ${label(s)}`)])));
    if (drafts.length) pick.append(h("optgroup", { label: tr("Closed drafts · copy only", "닫은 초안 · 복사 전용") },
      drafts.map(([key, d]) => h("option", { value: `draft:${key}` }, d.label))));
    pick.disabled = pick.options.length === 1;
    const summary = `${count()}/${MAX_PANES}`;
    if (info.textContent !== summary) info.textContent = summary;
  }
  function add(s) {
    if (panels.has(s.id)) return arrange(s.id);
    if (count() >= MAX_PANES) return alert(tr("Remove a pane first (6 maximum).", "먼저 분할 창 하나를 닫아 주세요(최대 6개)."));
    const key = JSON.stringify([s.id, s.boot]);
    if (!splits.has(key) && splits.size >= 20) return alert(tr("Clear a split draft first (20 maximum).", "분할 초안을 먼저 비우세요(최대 20개)."));
    const draft = splits.get(key) ?? { session: s.id, draft: "", sent: [], label: `${label(s)} · ${s.id} · ${s.boot.slice(-8)}` };
    splits.set(key, draft);
    const here = () => open() && panels.get(s.id) === pane;
    const tab = rawTool(title(s), () => arrange(s.id));
    const node = h("section.split-pane", { "aria-label": label(s), "data-session": s.id });
    const enter = () => { if (focus !== s.id && here()) choose(s.id); };
    node.addEventListener("focusin", enter);
    node.addEventListener("click", enter, true);
    const pane = { key, node, tab, s, read: () => view.reset(), quote(from, text) {
      if (!here() || !writable() || !s.project_id || s.project_id !== from.project_id) return false;
      if (!view.addQuote(quoted(from, text))) return false;
      arrange(s.id); return true;
    }, close() {
      view.close();
      if (!draft.busy && !draft.draft && !draft.pictures?.length && !draft.uncertain) splits.delete(key);
    } };
    const remove = () => {
      if (!here()) return;
      if (panels.get(utility)?.source === pane) dropTool();
      restoreQuote?.(); pane.close(); panels.delete(s.id); node.remove(); tab.remove();
      if (panels.size === 1) { primary.close(); layout = []; return; }
      if (chats().length === 1) { dismissSplit(); layout = []; }
      arrange(focus !== utility && panels.has(focus) ? focus : current.id);
      (panels.get(focus).node?.querySelector("h1") ?? plus).focus({ preventScroll: true });
    };
    const view = primary.chat(s.id, {
      s, draft, here, remove, label: label(s),
      expand() { grid.classList.toggle("focused"); arrange(s.id); primary.changed(); },
      focused: () => grid.classList.contains("focused"),
      quote: (button, text) => destinations(button, text, s, here),
    });
    pane.view = view;
    pane.render = () => {
      const next = view.render();
      if (!node.firstChild) node.append(next);
      else morph(node.firstChild, next);
      const { row, entry, error } = view.summary();
      if (tab.dataset.entry && entry && tab.dataset.entry !== entry && !node.clientHeight) tab.setAttribute("data-new", "");
      if (entry) tab.dataset.entry = entry;
      const caption = `${title(row ?? s)}${draft.draft || draft.pictures?.length ? " ✎" : ""}${error ? " · !" : ""}`;
      if (tab.textContent !== caption) { tab.textContent = caption; primary.changed(); }
      tab.setAttribute("aria-label", caption + (tab.hasAttribute("data-new") ? tr(" · New activity", " · 새 활동") : ""));
      tab.dataset.state = row?.state || "loading";
    };
    panels.set(s.id, pane); tabs.append(tab); grid.append(node);
    arrange(s.id); primary.changed();
  }
  let mounting = true;
  // Explicit close removes automatic restoration, not a manual reopen in this tab.
  const prior = groups.get(current.project_id ?? null)?.panes ?? layout;
  const previous = prior.map((p) => options.find((s) => samePane(p, s))).filter(Boolean);
  return {
    selected: () => panels.get(focus)?.s ?? panels.get(utility)?.source.s,
    panel: (id, tab) => showTool(panels.get(id), tab, true),
    hideTerminal(id) {
      const p = panels.get(utility);
      return focus === utility && p?.source.s.id === id && p.side.tab === "terminal" && dropTool();
    },
    dismissTool: () => (focus === utility || panels.get(utility)?.docked) && dropTool(),
    companion: (id) => panels.get(id)?.view,
    group(projects, item) {
      if (chats().length < 2) return null;
      return groupBox(chats().map((p) => p.s), projects, (s, i, project) => {
        const { tab, node, view } = panels.get(s.id);
        return item(s, focus === s.id || (focus === utility && panels.get(utility)?.source.s === s), {
          project, draft: !!view?.summary().draft,
          select: () => {
            if (!open() || panels.get(s.id)?.tab !== tab) return;
            document.querySelector("#switcher:popover-open")?.hidePopover();
            arrange(s.id);
            (node?.querySelector("h1") ?? main.querySelector("h1"))?.focus({ preventScroll: true });
          },
        });
      });
    },
    active: () => focus === utility ? panels.get(utility)?.source.view : panels.get(focus)?.view,
    render() { for (const pane of panels.values()) pane.render?.(); boardUpdate?.(); },
    drawn() { for (const pane of panels.values()) if (pane.node?.firstChild) (pane.view ?? pane.side).drawn(pane.node); },
    quote(button, text) { destinations(button, text, current, open); },
    mount(slot, talk) {
      if (grid.parentNode === slot) return;
      main = talk;
      main.addEventListener("focusin", enterMain);
      main.addEventListener("click", enterMain, true);
      slot.replaceChildren(bar, tabs, grid);
      if (peer) add(peer);
      else if (previous.includes(current) && previous.length > 1) previous.forEach(add);
      else {
        const other = options.find((s) => s.id !== current.id && current.project_id && s.project_id === current.project_id);
        if (other) add(other);
      }
      mounting = false;
      focus = undefined;
      arrange(peer?.id ?? (panels.has(primary.restore) ? primary.restore : current.id));
      if (panels.size === 1 && pick.disabled && options.length === 1) {
        pick.options[0].textContent = tr("No other open sessions", "다른 열린 세션이 없습니다");
        info.textContent = tr("Open another Pi session first.", "Pi 세션을 하나 더 열어 주세요.");
      }
      timer = setTimeout(tick, 3000);
    },
    select(other) {
      if (!other) { menu(); return; }
      grid.classList.remove("focused"); add(other);
    },
    update(row, entry) {
      if (home.dataset.entry && entry && home.dataset.entry !== entry && !primary.visible()) home.setAttribute("data-new", "");
      if (entry) home.dataset.entry = entry;
      const name = title(row);
      if (home.textContent !== name) { home.textContent = name; primary.changed(); }
      home.dataset.state = row.state;
      home.setAttribute("aria-label", name + (home.hasAttribute("data-new") ? tr(" · New activity", " · 새 활동") : ""));
    },
    close() {
      clearTimeout(timer); resize.disconnect(); restoreQuote?.();
      for (const pane of panels.values()) pane.close?.();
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
  const selectors = [0, 1].map((n) => h("select", { "aria-label": n ? "Right session" : "Left session", onchange: refresh },
    options.map((s, i) => h("option", { value: String(i), selected: i === n }, title(s)))));
  const dialog = sheet(tr("Compare sessions"), h("p.quiet", null, "Latest 20 entries per side · text only. Refresh to compare new replies."),
    h("div.tools", null, selectors, tool("Refresh", refresh), h("label", null, live, " Live · 5s")), status, columns);
  async function refresh(auto) {
    clearTimeout(timer);
    const ticket = ++round;
    const pair = selectors.map((s) => options[Number(s.value)]);
    pending = false;
    if (auto !== true) columns.replaceChildren();
    if (pair[0] === pair[1]) { status.textContent = "Choose two different open sessions."; return; }
    pending = true;
    if (auto !== true) status.textContent = "Loading…";
    const sides = await Promise.all(pair.map(async (s) => {
      try {
        const data = await get(`/sessions/${encodeURIComponent(s.id)}?limit=20`);
        if (data.session.id !== s.id || data.session.twice || (s.boot && data.session.boot !== s.boot)) throw Error("Session changed. Reopen comparison.");
        return h("section", null, h("h3", null, title(s)), h("small", null, data.session.model || "Unknown model"),
          h("pre.words", { tabindex: 0 }, excerpt(data.entries)), h("a", { href: `#/session/${encodeURIComponent(s.id)}`, onclick: () => dialog.close() }, "Open conversation"));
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
        status.textContent = draft(other) ? "Appended text only. Nothing sent." : "Draft empty, too large or destination unavailable.";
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
  const dialog = sheet(tr("Gallery"), h("p.quiet", null, "Loaded entries · up to 80 files and 20 messages with pictures. Project files show their current contents."),
    h("div.gallery", null, named(all.filter((f) => ["picture", "pdf", "file"].includes(f.kind))), photos),
    h("div.desk-list", null, all.filter((f) => !["picture", "pdf", "file"].includes(f.kind)).map((f) => rawTool(f.name, () => { dialog.close(); preview(f); }))),
    !all.length && !photos.length && h("p", null, "No pictures or files in loaded messages."));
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
  const dialog = sheet(tr("Task progress"), project && taskBoard(project, rows, append), h("p.quiet", null, "Latest Markdown checklist in loaded prompts or replies · up to 100 tasks."),
    rows.length ? [h("h3", null, `${n}/${rows.length} · ${Math.round(100 * n / rows.length)}%`), h("progress", { value: n, max: rows.length }),
      h("div.desk-list", null, rows.map((r) => tool(`${r.done ? "☑" : "☐"} ${r.label}`, () => { dialog.close(); jump(r.id); })))]
      : h("p", null, "No checklist yet. Write tasks as - [ ] task and - [x] done."));
}

export function notes(project, append) {
  const key = `oms-notes ${project}`;
  const field = h("textarea", { rows: 12, maxlength: 16000, "aria-label": "Project notes" });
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
      if (field.value.trim() && append(field.value)) dialog.close(); else status.textContent = tr("Cannot add to this draft now.", "현재 초안에 추가할 수 없습니다.");
    })));
  dialog.oncancel = (e) => { if (field.value !== saved && !confirm(tr("Discard your edits?"))) e.preventDefault(); };
  field.oninput = () => { status.textContent = field.value === saved ? "" : tr("Unsaved", "저장 안 됨"); };
  saveKeys(field, save);
}

export function editCopy(name, source) {
  const field = h("textarea.large-draft", { spellcheck: "false", "aria-label": "Edit text copy", maxlength: 262144 });
  field.value = source;
  const eol = source.includes("\r\n") ? "\r\n" : "\n";
  const status = h("p.quiet", null, "Local text only. Download a new copy; the original file stays unchanged.");
  sheet(name, status, field, h("div.tools", null, tool("Download edited copy", () => {
    downloadText(name.split("/").at(-1), field.value.replaceAll("\n", eol));
    status.textContent = "Download requested. The source file has not changed.";
  }), tool("Reset", () => { if (confirm("Discard edits to this copy?")) field.value = source; })));
  field.focus();
}

export function archive(session, entries) {
  let rows;
  try {
    const raw = sessionStorage.getItem(archiveKey) || "[]";
    rows = raw.length <= 1500000 && JSON.parse(raw);
    if (!Array.isArray(rows) || rows.length > 30 || !rows.every((r) => typeof r?.text === "string" && typeof r.name === "string" && Number.isFinite(r.at))) throw Error();
  } catch { return sheet(tr("Saved conversations"), "Archive unavailable. Existing data was left alone."); }
  let trash = false;
  const status = h("p.quiet", { role: "status" });
  const list = h("div.desk-list");
  const filter = h("input", { type: "search", placeholder: "Search saved conversations", oninput: render });
  const toggle = tool("Trash", () => { trash = !trash; toggle.textContent = tr(trash ? "Archive" : "Trash"); render(); });
  function save(next) {
    const json = JSON.stringify(next);
    if (next.length > 30 || json.length > 1500000) { status.textContent = "Archive full. Export Markdown or remove items from Trash."; return; }
    try { sessionStorage.setItem(archiveKey, json); rows = next; render(); status.textContent = "Saved in this tab."; }
    catch { status.textContent = "Cannot save in this tab. Nothing changed."; }
  }
  function render() {
    const q = filter.value.trim().toLowerCase();
    list.replaceChildren(...rows.filter((r) => !!r.trash === trash && `${r.name}\n${r.text}`.toLowerCase().includes(q)).map((r) => h("div", null,
      h("details", null, h("summary", null, r.name, " · ", stamp(r.at)), h("pre.words", null, clean(r.text))),
      h("div.tools", null, tool("Export", () => downloadText("conversation.md", r.text)), tool(trash ? "Restore" : "Move to trash", () => save(rows.map((v) => v === r ? { ...r, trash: !trash } : v))),
        trash && tool("Delete permanently", () => { if (confirm("Permanently delete this saved copy?")) save(rows.filter((v) => v !== r)); })))));
    if (!list.childElementCount) list.textContent = "No matching snapshots.";
  }
  sheet(tr("Saved conversations"), h("p.quiet", null, "Explicit text snapshots only, including previews. Up to 30 in this tab until logout. No Pi session is deleted."),
    h("div.tools", null, filter, toggle, session && tool("Save loaded text", () => {
      const text = transcript(entries);
      if (!text) { status.textContent = "No conversation text loaded."; return; }
      save([{ name: title(session), text, at: Math.floor(Date.now() / 1000) }, ...rows]);
    })), status, list);
  render();
}
