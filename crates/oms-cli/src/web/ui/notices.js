// What waits, told by the browser while a page is open, also behind other windows. It comes
// from the inbox that the page reads anyway; nothing is sent to anyone.
import { clean, h } from "./dom.js";
import { act } from "./api.js";
import { tr } from "./desk.js";
import { DECISIONS, live, note, stateLabel, to } from "./parts.js";

const FAILURES = ["agent_failed", "command_failed", "timed_out", "interrupted", "orphaned", "connection_lost", "usage_reset", "collection_partial"];
const LEVELS = {
  off: ["off", [], "끔"],
  decisions: ["decisions", DECISIONS, "결정 필요"],
  failed: ["failures only", FAILURES, "실패만"],
  completed: ["successful runs only", [], "성공한 실행만"],
  failures: ["decisions and failures", [...DECISIONS, ...FAILURES], "결정 필요와 실패"],
  ends: ["decisions, failures and every end", [...DECISIONS, ...FAILURES], "결정 필요, 실패, 모든 종료"],
};
/// Of runs that were heard of at work; none is there for longer than it works.
const MOST = 1000;
/// By how much the clock of a run may be behind that of an answer.
const LATE = 10;

export function level() {
  try { return LEVELS[localStorage.getItem("oms-notices")] ? localStorage.getItem("oms-notices") : "off"; } catch { return "off"; }
}
export function keep(name) {
  try { localStorage.setItem("oms-notices", name); } catch { /* then there are none */ }
}
/// What this browser was told to put aside: it is only looked at, and nothing is decided by it.
export function seen() {
  try { return new Set(JSON.parse(localStorage.getItem("oms-seen"))); } catch { return new Set(); }
}
export function putBack(keys) {
  try { localStorage.setItem("oms-seen", JSON.stringify([...keys])); return true; } catch { return false; }
}
/// Only a full inbox proves that a hidden item has gone away.
export function putAside(keys, items, cut) {
  const there = new Set(items.map(aside));
  const visible = [...keys].filter(k => there.has(k));
  if (cut && visible.length < MOST) visible.push(...[...keys].filter(k => !there.has(k)).slice(visible.length - MOST));
  return putBack(visible);
}
export const aside = (item) => `${key(item)} ${item.at}`;
export const on = () => level() !== "off" && globalThis.Notification?.permission === "granted";

let before = null; // the last inbox: its data, the keys in it, whether it was cut, and of when
let refused = null; // why there can be none
const working = new Set();
let over = new Map(); // ended since the last inbox

export const key = (item) => `${item.kind} ${item.run || item.project_id || item.project}`;

/// It can be read on a locked screen: a project and what to do, and never a task or a path.
function show(text, tag, address) {
  const shown = new Notification(clean(text), { tag, icon: "icon-192.png" });
  shown.onclick = () => {
    window.focus();
    location.hash = address;
    shown.close();
  };
}

/// A run that changed. One that is judged or applied after its end changes too, so an end is
/// news only of a run that was heard of before it.
export function heard(e) {
  if (!on()) return;
  if (live(e)) {
    working.add(e.id);
    if (working.size > MOST) working.delete(working.values().next().value);
  } else if (working.delete(e.id) && (level() === "ends" || (level() === "completed" && e.status === "succeeded"))) {
    over.set(e.id, e);
    if (over.size > MOST) over.delete(over.keys().next().value);
  }
}

/// Tells what is in this inbox and was not in the one before. The first is only remembered.
export function look(inbox, names) {
  if (!on() || !inbox || inbox === before?.inbox) return;
  const wanted = LEVELS[level()][1];
  if (before) for (const item of inbox.items) {
    // Into a list that was cut an old one can move up.
    const news = !before.keys.has(key(item)) && (!before.cut || item.at >= before.at - LATE);
    if (news && wanted.includes(item.kind)) show(`${item.project}: ${tr(item.next)}`, key(item), to.waiting(item) ?? "#/inbox");
  }
  for (const [id, e] of over)
    // Else the inbox tells of it, and better.
    if ((level() === "ends" || (level() === "completed" && e.status === "succeeded")) && !inbox.items.some((i) => i.run === id && wanted.includes(i.kind))) show(`${names(e.project_id) ?? "OMS"}: ${tr(`run ${e.status.replaceAll("_", " ")}`, `실행 ${stateLabel(e.status)}`)}`, `end ${id}`, to.run(id));
  over = new Map();
  before = { inbox, keys: new Set(inbox.items.map(key)), cut: inbox.total > inbox.items.length, at: inbox.snapshot_at };
}

async function choose(field, draw) {
  const [name, first] = [field.value, !on()];
  refused = null;
  if (name !== "off") await Notification.requestPermission();
  if (name !== "off" && Notification.permission !== "granted") refused = tr("The browser does not allow this page to show notices.", "브라우저에서 이 페이지의 알림을 허용하지 않습니다.");
  else if (name !== "off" && first) try { new Notification(tr("Notices are on.", "알림을 켰습니다."), { tag: "on", icon: "icon-192.png" }); } catch { refused = tr("This browser shows no notices of a page.", "이 브라우저는 페이지 알림을 지원하지 않습니다."); }
  keep(refused ? "off" : name);
  if (first) before = null;
  field.value = level();
  draw();
}

/// A push reaches a phone while no page is open.
export const canPush = () => !!(navigator.serviceWorker && globalThis.PushManager && globalThis.Notification && globalThis.isSecureContext);
/// The conversation that pushes come from: {id, boot}. Only this browser keeps it, for its settings and for a press on one.
export function pushed(now) {
  try {
    if (now === undefined) return JSON.parse(localStorage.getItem("oms-push"));
    if (now) localStorage.setItem("oms-push", JSON.stringify(now)); else localStorage.removeItem("oms-push");
  } catch { /* then a press opens the overview */ }
  return null;
}

/// Pi forgets this browser when it reloads or changes its conversation, and the browser can end it too.
export async function checkPushed(ended) {
  const at = pushed();
  try {
    const sub = await (await navigator.serviceWorker.getRegistration("/"))?.pushManager.getSubscription();
    if (sub && (await act(`/sessions/${encodeURIComponent(at.id)}/push`, { boot: at.boot, endpoint: sub.endpoint })).active) return;
  } catch (e) { if (!e.told || e.status === 504) return; } // nobody knows
  if (pushed()?.id !== at.id) return;
  pushed(null);
  ended();
}
/// Who looks at the page needs no notice of a push any more.
export async function readPushes() {
  if (document.visibilityState !== "visible" || !pushed()) return;
  try { for (const shown of await (await navigator.serviceWorker.getRegistration("/")).getNotifications()) shown.close(); } catch { /* it stays until it is pressed */ }
}

/// Why there is no setting. A phone stops a hidden page soon and shows no notices of one.
export const none = () => (matchMedia("(pointer: coarse)").matches && !matchMedia("(any-pointer: fine)").matches ? (!canPush() ? tr("This browser page gets no notices. On iPhone, add OMS to the Home Screen and open it there; elsewhere it needs HTTPS.", "이 브라우저 화면에서는 알림을 받을 수 없습니다. iPhone에서는 OMS를 홈 화면에 추가하고 거기서 여세요. 다른 기기에서는 HTTPS가 필요합니다.") : tr("Notices for a phone are turned on in a conversation, under Conversation tools, Mobile push (needs terminal access), or in pi-mobile.", "휴대폰 알림은 대화 안의 대화 도구 → 모바일 푸시 알림(터미널 권한 필요)이나 pi-mobile에서 켭니다."))
  : !globalThis.Notification && tr("This browser shows no notices of a page.", "이 브라우저는 페이지 알림을 지원하지 않습니다."));
export function setting(draw) {
  const now = on() ? level() : "off";
  return h("div", { "data-key": "notices" },
    h("label", null, h("span", null, tr("Tell me of", "알려 줄 일")), h("select.notice-level", { onchange: (e) => choose(e.target, draw) },
      Object.entries(LEVELS).map(([name, [text, , ko]]) => h("option", { value: name, selected: name === now }, tr(text, ko))))),
    refused ? note("warn", refused) : now !== "off" && h("span.quiet", null, tr("as long as a page of OMS is open", "OMS 페이지가 열려 있는 동안")));
}
