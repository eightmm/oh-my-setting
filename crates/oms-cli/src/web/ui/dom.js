// Building and updating the page. Server strings pass `clean` here and become text nodes
// or plain attributes. Even static reports are rebuilt, never inserted as HTML into this page.

const ANSI = /\x1b\[[0-?]*[ -/]*[@-~]|\x9b[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[PX^_][^\x1b]*\x1b\\|\x1b[ -/]*[0-~]/g;
// What `scrub::visible` in the core drops, shown here instead: it could hide words or turn them round.
const UNSEEN = /[\0-\x08\x0b-\x1f\x7f-\x9f\u00ad\u034f\u061c\u115f\u1160\u180b-\u180f\u200b-\u200f\u2028-\u202e\u2060-\u206f\u3164\ufeff\uffa0\ufff9-\ufffb]|[\u{1d173}-\u{1d17a}\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]/gu;

export function clean(text) {
  return String(text)
    .replace(ANSI, "")
    .replace(/\r\n?/g, "\n")
    .replace(UNSEEN, (c) => `<U+${c.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}>`);
}

const ON = ["onclick", "oninput", "onchange", "onsubmit", "onkeydown", "ondragstart", "ondragend", "ondragover", "ondragleave", "ondrop", "onbeforetoggle", "ontoggle"];

// Move focus within a button group. Only Enter/Space or a click changes selection.
export function tabKeys(e) {
  if (e.isComposing || e.keyCode === 229 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || !["ArrowRight", "ArrowLeft", "Home", "End"].includes(e.key)) return;
  const items = [...e.currentTarget.querySelectorAll("button[aria-pressed]")].filter(b => b.offsetWidth && !b.disabled);
  if (!items.includes(e.target)) return;
  e.preventDefault(); e.stopPropagation();
  const step = e.key === "ArrowLeft" ? -1 : 1;
  const next = items[e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : (items.indexOf(e.target) + step + items.length) % items.length];
  next.focus({ preventScroll: true });
  next.scrollIntoView({ block: 'nearest', inline: 'nearest' });
}

/// Calls once what was closed is out of sight: a sheet of a phone takes a moment to go down.
export function whenGone(el, then) {
  const going = el.getAnimations?.() ?? [];
  if (going.length) Promise.allSettled(going.map((a) => a.finished)).then(then); else then();
}

/// h("a.row", {href}, "text", node, null): null and false are left out.
export function h(what, attrs, ...children) {
  const [tag, ...classes] = what.split(".");
  const node = document.createElement(tag || "div");
  if (classes.length) node.className = classes.join(" ");
  for (const [name, value] of Object.entries(attrs || {})) {
    if (value === null || value === undefined || value === false) continue;
    if (ON.includes(name)) node[name] = value;
    else if (name === "class") node.className = `${node.className} ${value}`.trim();
    else if (name === "value") node.value = value;
    else node.setAttribute(name, value === true ? "" : clean(value));
  }
  put(node, children);
  return node;
}

function put(node, children) {
  for (const child of children) {
    if (Array.isArray(child)) put(node, child);
    else if (child instanceof Node) node.append(child);
    else if (child !== null && child !== undefined && child !== false) node.append(clean(child));
  }
}

const ICONS = {
  home: "M4 11l8-7 8 7v9h-5v-6H9v6H4z",
  search: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0zM15 15l6 6",
  copy: "M8 8h12v13H8zM15 5V3H3v13h2",
  quote: "M4 6h6v6H4zM10 12q0 5-5 6M14 6h6v6h-6zM20 12q0 5-5 6",
  check: "M4 12l5 5L20 6",
  scout: "M17 5a8 8 0 1 0 3 6M3 16C-2 22 22 13 22 8M18 2v5m-2.5-2.5h5M12 11v2m-1-1h2",
  pin: "M8 3h8M9 3v6l-4 5v1h14v-1l-4-5V3M12 15v6",
  alert: "M12 3L2 20h20L12 3zM12 9v4m0 3v.2",
  branch: "M6 4v12m0 0a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5M6 16q0-5 6-5t6-4m0 0a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5",
  handoff: "M3 12h17m-6-6 6 6-6 6",
  bell: "M5 15l1-2V9a6 6 0 0 1 12 0v4l2 4H4zM10 20q2 2 4 0",
  reuse: "M10 5l-6 6 6 6M4 11h9q7 0 7 8",
  inbox: "M4 13l3-8h10l3 8v6H4zM4 13h5l1 3h4l1-3h5",
  projects: "M3 6h6l2 2h10v11H3z",
  spinWork: "M12 3a9 9 0 1 1-9 9M4 8l1-2",
  compressCtx: "M4 3l5 5H4m5 0V3m11 0-5 5h5m-5 0V3M4 21l5-5H4m5 0v5m11 0-5-5h5m-5 0v5M4 12h16",
  busyWait: "M5 3h14M5 21h14M7 3v4l5 5 5-5V3M7 21v-4l5-5 5 5v4",
  file: "M5 3h9l5 5v13H5zM14 3v6h5M9 13h6M9 17h5",
  machines: "M4 4h16v7H4zM4 13h16v7H4zM7.5 7.5h.01M7.5 16.5h.01",
  clusters: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
  plans: "M11 4a8.5 8.5 0 1 0 9 9h-9zM15 2a7 7 0 0 1 7 7h-7z",
  jobs: "M4 6h16M4 12h9M4 18h7M16 11l5 3.5-5 3.5z",
  usage: "M5 20V11M12 20V4M19 20v-6",
  down: "M7 10l5 5 5-5",
  download: "M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5",
  reset: "M4 4v6h6M4 10a8 8 0 1 1 1 7",
  contrast: "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18v18M15 5v14m3-11v8",
  terminal: "M3 4h18v16H3zM7 9l3 3-3 3M13 15h4",
  close: "M6 6l12 12M6 18L18 6",
  plus: "M5 12h14M12 5v14",
  attach: "M20 11 11 20a5.65 5.65 0 0 1-8-8l9-9a4 4 0 0 1 5.66 5.66L9 17.32a2.35 2.35 0 0 1-3.32-3.32L14 5.68",
  send: "M12 20V4M5 11l7-7 7 7",
  expand: "M9 4H4v5M15 4h5v5M4 15v5h5M20 15v5h-5",
  foldAll: "M7 4l5 5 5-5M7 20l5-5 5 5",
  unfoldAll: "M7 9l5-5 5 5M7 15l5 5 5-5",
  current: "M12 2v4m0 12v4M2 12h4m12 0h4M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0M14 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  restore: "M4 9h5V4M20 9h-5V4M9 20v-5H4M15 20v-5h5",
  more: "M5 12h.01M12 12h.01M19 12h.01",
  adjust: "M3 7h4m4 0h10M3 17h10m4 0h4M11 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0M17 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  pause: "M8 5v14M16 5v14",
  rename: "M4 16L16 4l4 4L8 20H4zM13 7l4 4M12 20h8",
  power: "M12 3v9M7 5a9 9 0 1 0 10 0",
  trash: "M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7",
  sessions: "M3 5h18v14H3zM9 5v14",
  dockRight: "M3 4h18v16H3zM14 4v16M17.5 8v8",
  dockBottom: "M3 4h18v16H3zM3 13h18M7 16.5h10",
  panelClose: "M3 5h18v14H3zM9 5v14M16 9l-3 3 3 3",
  paste: "M9 5H5v16h14V5h-4M9 3h6v4H9zM9 12h6M9 16h4",
  panelOpen: "M3 5h18v14H3zM9 5v14M14 9l3 3-3 3",
  agents: "M9 3h6v6H9zM12 9v3M5 15v-3h14v3M2 15h6v6H2zM16 15h6v6h-6z",
  thought: "M9 17c0-3-3-4-3-8a6 6 0 0 1 12 0c0 4-3 5-3 8zM9.5 20.5h5",
  tool: "M14 6a4.5 4.5 0 0 1 6-2l-3 3 2 2 3-3a4.5 4.5 0 0 1-6 5.5L8 20.5a2 2 0 0 1-3.5-3.5L14 9z",
  mic: "M12 3a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11a7 7 0 0 0 14 0M12 18v3M8 21h8",
};
export function svg(tag, attrs, ...children) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attrs)) if (value !== null) node.setAttribute(name, value);
  node.append(...children);
  return node;
}

/// A drawing of our own beside a word that says the same.
export function icon(name) {
  return svg("svg", { class: "icon", viewBox: "0 0 24 24", "aria-hidden": "true" }, svg("path", { d: ICONS[name] }));
}

const key = (node) => node.dataset?.key;
/// A formula is another one if its source is.
const alike = (a, b) => a.nodeName === b.nodeName && key(a) === key(b) && a.dataset?.tex === b.dataset?.tex;

/// Makes `have` look like `want` with as few changes as it can, so that focus, selection,
/// typed text and opened details survive a refresh. What is in a `data-slot` is left alone.
export function morph(have, want) {
  if (have.nodeType === Node.TEXT_NODE) {
    if (have.data !== want.data) have.data = want.data;
    return;
  }
  // data-keep names what somebody else sets on this node.
  const keep = want.getAttribute("data-keep")?.split(" ") ?? [];
  for (const { name } of [...have.attributes])
    if (!want.hasAttribute(name) && name !== "open" && !keep.includes(name)) have.removeAttribute(name);
  for (const { name, value } of want.attributes)
    if (have.getAttribute(name) !== value && name !== "open") have.setAttribute(name, value);
  for (const name of ON) have[name] = want[name];
  if ("slot" in have.dataset) return;
  const kept = new Map();
  for (const child of have.children) if (key(child)) kept.set(key(child), child);
  // What is gone goes first. Else every row after it is moved, and the browser loses the place that is read.
  const stay = new Set([...want.children].map(key));
  for (const [name, child] of kept) if (!stay.has(name)) child.remove();
  let at = have.firstChild;
  for (const next of [...want.childNodes]) {
    const same = key(next) ? kept.get(key(next)) : at;
    if (!same || !alike(same, next)) {
      have.insertBefore(next, at);
      continue;
    }
    if (same === at) at = at.nextSibling;
    else have.insertBefore(same, at);
    morph(same, next);
  }
  while (at) {
    const rest = at.nextSibling;
    at.remove();
    at = rest;
  }
}

// Settings and the shell toolbar edit the same browser preference, even in full screen.
const STEPS = [0.85, 0.95, 1, 1.1, 1.25, 1.4];
const sizes = {};
function applySize(key) {
  document.documentElement.style.setProperty(`--${key}-scale`, String(sizes[key]));
}
export function restoreSize(key) {
  let kept;
  try { kept = Number(localStorage.getItem(`oms-text-${key}`)); } catch { /* the usual size */ }
  sizes[key] = STEPS.includes(kept) ? kept : 1;
  applySize(key);
}
export function textSize(key, label, draw) {
  const change = (event) => {
    const size = Number(event.target.value);
    if (!STEPS.includes(size)) return;
    try { localStorage.setItem(`oms-text-${key}`, String(size)); } catch { /* for this page only */ }
    sizes[key] = size;
    if (key !== 'terminal') return draw(true, () => applySize(key));
    applySize(key);
    for (const picker of document.querySelectorAll('select[data-size="terminal"]')) picker.value = String(size);
    dispatchEvent(new Event("oms-text-size"));
  };
  return h("select", { "data-size": key, "aria-label": label, title: label, onchange: change },
    STEPS.map((size) => h("option", { value: String(size), selected: size === (sizes[key] ?? 1) }, `${Math.round(size * 100)}%`)));
}

// Ages are by the server's clock: this device's may differ.
let ahead = 0;
export const clock = (server) => { ahead = server - Date.now() / 1000; };
export const now = () => Date.now() / 1000 + ahead;

const unsaid = () => (document.documentElement.lang === "ko" ? "미확인" : "unknown");
export const known = (value) => (value === null || value === undefined || value === "" ? unsaid() : value);
export const count = (n) => (typeof n === "number" ? n.toLocaleString("en-US") : unsaid());
export const some = (n, one, many = `${one}s`) => `${count(n)} ${n === 1 ? one : many}`;

export function short(n) {
  if (typeof n !== "number") return unsaid();
  if (n < 10_000) return count(n);
  if (n < 999_500) return `${Math.round(n / 1000)}k`;
  if (n < 999_500_000) return `${(n / 1e6).toFixed(n < 99_500_000 ? 1 : 0)}M`;
  return `${(n / 1e9).toFixed(1)}B`;
}

export function span(secs) {
  if (typeof secs !== "number") return unsaid();
  const s = Math.max(0, Math.round(secs));
  const [sec, min, hour, day] = document.documentElement.lang === "ko" ? ["초", "분", "시간", "일"] : ["s", "m", "h", "d"];
  if (s < 60) return `${s}${sec}`;
  if (s < 3600) return `${Math.floor(s / 60)}${min} ${s % 60}${sec}`;
  if (s < 86_400) return `${Math.floor(s / 3600)}${hour} ${Math.floor((s % 3600) / 60)}${min}`;
  return `${Math.floor(s / 86_400)}${day} ${Math.floor((s % 86_400) / 3600)}${hour}`;
}

/// Elapsed work omits the past suffix, but never turns a future date into a duration.
export function age(at, elapsed = false) {
  const ko = document.documentElement.lang === "ko";
  if (!Number.isFinite(at)) return unsaid();
  const s = Math.round(now() - at);
  const size = Math.abs(s);
  const [by, unit] = size < 60 ? [1, ko ? "초" : "s"] : size < 3600 ? [60, ko ? "분" : "m"]
    : size < 172_800 ? [3600, ko ? "시간" : "h"] : [86_400, ko ? "일" : "d"];
  const text = `${Math.floor(size / by)}${unit}`;
  if (s < 0) return ko ? `${text} 후` : `in ${text}`;
  return elapsed ? text : text + (ko ? " 전" : " ago");
}

/// As much of the directories above as tells projects of one name apart, and null without any.
export function apart(p, all) {
  const above = (o, n) => String(o.root ?? "").split("/").slice(0, -1).slice(-n).join("/");
  const twins = all.filter((o) => o.name === p.name && o !== p);
  if (!p.root || !twins.length) return null;
  let n = 1;
  while (n < 6 && twins.some((o) => above(o, n) === above(p, n))) n++;
  return above(p, n);
}

export function stamp(at) {
  if (typeof at !== "number") return unsaid();
  const d = new Date(at * 1000);
  const two = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
}

export const when = (at) => h("time", { title: typeof at === "number" ? stamp(at) : null }, age(at));
