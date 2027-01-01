// What waits, told by the browser while a page is open, also behind other windows. It comes
// from the inbox that the page reads anyway; nothing is sent to anyone.
import { clean, h } from "./dom.js";
import { DECISIONS, live, note, to } from "./parts.js";

const FAILURES = ["agent_failed", "command_failed", "timed_out", "interrupted", "orphaned", "connection_lost", "usage_reset", "collection_partial"];
const LEVELS = {
  off: ["off", []],
  decisions: ["decisions", DECISIONS],
  failed: ["failures only", FAILURES],
  completed: ["successful runs only", []],
  failures: ["decisions and failures", [...DECISIONS, ...FAILURES]],
  ends: ["decisions, failures and every end", [...DECISIONS, ...FAILURES]],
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
    if (news && wanted.includes(item.kind)) show(`${item.project}: ${item.next}`, key(item), to.waiting(item) ?? "#/inbox");
  }
  for (const [id, e] of over)
    // Else the inbox tells of it, and better.
    if ((level() === "ends" || (level() === "completed" && e.status === "succeeded")) && !inbox.items.some((i) => i.run === id && wanted.includes(i.kind))) show(`${names(e.project_id) ?? "OMS"}: run ${e.status.replaceAll("_", " ")}`, `end ${id}`, to.run(id));
  over = new Map();
  before = { inbox, keys: new Set(inbox.items.map(key)), cut: inbox.total > inbox.items.length, at: inbox.snapshot_at };
}

async function choose(field, draw) {
  const [name, first] = [field.value, !on()];
  refused = null;
  if (name !== "off") await Notification.requestPermission();
  if (name !== "off" && Notification.permission !== "granted") refused = "The browser does not allow this page to show notices.";
  else if (name !== "off" && first) try { new Notification("Notices are on.", { tag: "on", icon: "icon-192.png" }); } catch { refused = "This browser shows no notices of a page."; }
  keep(refused ? "off" : name);
  if (first) before = null;
  field.value = level();
  draw();
}

/// Why there is no setting. A phone stops a hidden page soon and shows no notices of one.
export const none = () => (matchMedia("(pointer: coarse)").matches && !matchMedia("(any-pointer: fine)").matches ? "Notices on this phone come from pi-mobile."
  : !globalThis.Notification && "This browser shows no notices of a page.");
export function setting(draw) {
  const now = on() ? level() : "off";
  return h("div.tools", null,
    h("label", null, "Notices ", h("select", { onchange: (e) => choose(e.target, draw) },
      Object.entries(LEVELS).map(([name, [text]]) => h("option", { value: name, selected: name === now }, text)))),
    refused ? note("warn", refused) : now !== "off" && h("span.quiet", null, "as long as a page of OMS is open"));
}
