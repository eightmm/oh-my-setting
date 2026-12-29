// The frame around the views: address, login, navigation, live updates, keys and theme.
import { clean, h, icon, morph, span } from "./dom.js";
import { LONG, begin, forget, get, last, listen, net, post, refresh, refreshShown, settle, use } from "./api.js";
import { listenLive, stream, want } from "./live.js";
import { machine } from "./machine.js";
import { formulas } from "./math.js";
import { change } from "./project.js";
import { mark, note, sidebar, title } from "./parts.js";
import * as box from "./box.js";
import * as notices from "./notices.js";
import { inbox, jobs, machines, overview, project, projects, usage } from "./views.js";
import { runView } from "./run.js";
import { talk } from "./talk.js";

const root = document.getElementById("app");
const keys = document.getElementById("keys");
const said = document.getElementById("said");

const LINKS = [["#/", "Overview", "o"], ["#/inbox", "Inbox", "i"], ["#/projects", "Projects", "p"],
  ["#/machines", "Machines", "m"], ["#/jobs", "Jobs", "j"], ["#/usage", "Usage", "u"]];
/// What is on screen is asked for again this often, as goals and sessions send no event.
const EVERY = 60_000;

let view = null;
let here = null; // the address the view was made for
let session = "unknown"; // or "in" or "out"
let trouble = null; // why a login failed

// ---- Address

const parts = () => location.hash.replace(/^#\/?/, "").split("/").map((p) => { try { return decodeURIComponent(p); } catch { return p; } });

function make([name, id, tab]) {
  if (name === "change" && tab) return change(id, tab, draw);
  if (name === "run" && id) return runView(id, tab, draw);
  if (name === "session" && id) return talk(id, draw);
  if (name === "machine" && id) return machine(id, draw);
  if (name === "project" && id) return project(id, draw);
  const simple = { "": overview, inbox, projects, machines, jobs, usage }[name];
  return simple ? simple(draw) : { title: () => "Not found", render: () => [title("There is no such page"), h("a", { href: "#/" }, "Go to the overview")] };
}

function route() {
  const code = /^#login=(.+)$/.exec(location.hash);
  if (code) {
    // Out of the address and the history before anything else.
    history.replaceState(null, "", "#/");
    login(decodeURIComponent(code[1]));
    return;
  }
  document.querySelector("#switcher:popover-open")?.hidePopover();
  const next = parts();
  const same = here && next[0] === "run" && here[0] === "run" && next[1] === here[1];
  const from = here && `#/${here.map(encodeURIComponent).join("/")}`;
  if (!same) view?.close?.();
  view = same ? view : make(next);
  if (same) view.tab(next[2]);
  here = next;
  const y = history.state?.y ?? 0;
  draw(true);
  if (same) {
    // Another part of the run begins at its beginning, below the tabs that stay in view.
    const main = document.querySelector("#main .main");
    if (main && main.getBoundingClientRect().top < 0) main.scrollIntoView();
    view.placed();
    return;
  }
  scrollTo(0, y);
  // Back in a list, the row that was opened has the focus again; else the heading.
  const row = from && [...document.querySelectorAll("a.row")].find((a) => from.startsWith(a.getAttribute("href")));
  (row || document.querySelector("#main h1"))?.focus({ preventScroll: true });
  row?.scrollIntoView({ block: "nearest" });
}

let noted = 0;
addEventListener("scroll", () => {
  clearTimeout(noted);
  noted = setTimeout(() => history.replaceState({ y: scrollY }, ""), 200);
}, { passive: true });
history.scrollRestoration = "manual";
addEventListener("hashchange", () => { clearTimeout(noted); route(); });

// ---- Login

async function login(code) {
  session = "asking";
  trouble = null;
  draw();
  try {
    const [chosen, level, put, nav] = [theme(), notices.level(), notices.seen(), { ...side }];
    // The browser may empty its cache before it hands over the answer. Given up, the code is used and no login there.
    await post("/login", { code: code.trim() }, {}, LONG);
    // The login clears what the browser kept.
    setTheme(chosen);
    notices.keep(level);
    notices.putBack(put);
    box.putBack();
    side = nav;
    saveSide();
    session = "in";
    applySide();
  } catch (e) {
    trouble = e.message;
    // A used link in a browser that is logged in already does no harm.
    session = "unknown";
    try { await get("/overview"); session = "in"; } catch (f) { if (f.status !== 401) trouble = f.message; session = "out"; }
  }
  forget();
  if (session === "in") route();
  else draw();
}

async function logout() {
  try { await post("/logout", {}); } catch (e) {
    if (e.status !== 401) { said.textContent = `Could not log out: ${e.message}.`; return; }
  }
  box.drop();
  leave();
}

function leave() {
  stopDrag(false);
  if (session === "out") return;
  session = "out";
  applySide();
  want(null);
  view?.close?.();
  view = null;
  here = null;
  forget();
  draw();
}

const door = () => h("main.door", { id: "main" },
  h("h1", { tabindex: "-1" }, "OMS"),
  h("p.quiet", null, "Your projects, agents and machines."),
  session === "asking" ? h("p.note.quiet", { role: "status" }, "Logging in\u2026") : [
    h("form", { onsubmit: (e) => { e.preventDefault(); login(e.target.elements.code.value); } },
      h("label", { for: "code" }, "Login code"),
      h("input", { id: "code", name: "code", required: true, maxlength: 40, autocomplete: "one-time-code", autocapitalize: "characters", spellcheck: "false" }),
      h("button.main", { type: "submit" }, "Log in")),
    trouble && note("bad", "Could not log in: ", trouble, "."),
    h("p.quiet", null, "Run ", h("code", null, "oms web link"), " on the computer that runs OMS. It prints a code that works once, for 10 minutes."),
  ]);

// ---- Drawing

function connection() {
  if (net.lost) return mark("cross", "Connection lost");
  if (stream.state === "open") return mark("disc", "Live");
  if (stream.state === "closed") return mark("ring", "No live updates");
  return mark("ring", "Connecting");
}

const theme = () => { try { return localStorage.getItem("oms-theme") || "system"; } catch { return "system"; } };
function setTheme(name) {
  try { localStorage.setItem("oms-theme", name); } catch { /* it then lasts until the page is closed */ }
  document.documentElement.dataset.theme = name;
}

/// The project that the page is about, also where it shows a conversation of it.
const inside = () => (["project", "change"].includes(here[0]) ? here[1] : view.project?.());

const compact = matchMedia("(max-width: 1000px)");

// ---- Desktop navigation collapse and resize

const SIDE_KEY = "oms-side";
const SIDE_MIN = 200;
const SIDE_MAX = 400;
const SIDE_RATIO = 0.32;
const SIDE_DEFAULT = 260;
const SIDE_STEP = 16;
const SIDE_STEP_BIG = 48;

function loadSide() {
  try {
    const raw = JSON.parse(localStorage.getItem(SIDE_KEY) || "null");
    if (!raw || typeof raw !== "object") return { width: null, collapsed: false };
    const width = typeof raw.width === "number" && Number.isFinite(raw.width) && raw.width > 0
      ? Math.min(SIDE_MAX, Math.max(SIDE_MIN, Math.round(raw.width)))
      : null;
    return { width, collapsed: raw.collapsed === true };
  } catch {
    return { width: null, collapsed: false };
  }
}

let side = loadSide();
let drag = null;

function saveSide() {
  try {
    localStorage.setItem(SIDE_KEY, JSON.stringify({ width: side.width, collapsed: side.collapsed }));
  } catch { /* it then lasts until the page is closed */ }
}

function sideBounds() {
  const max = Math.max(SIDE_MIN, Math.min(SIDE_MAX, Math.floor(window.innerWidth * SIDE_RATIO)));
  return [SIDE_MIN, max];
}

function clampSide(w) {
  const [min, max] = sideBounds();
  return Math.min(max, Math.max(min, Math.round(w)));
}

function currentSideWidth() {
  if (side.width !== null) return clampSide(side.width);
  const measured = document.getElementById("side-nav")?.getBoundingClientRect().width;
  return clampSide(measured && measured > 0 ? measured : SIDE_DEFAULT);
}

function applySide() {
  const style = document.documentElement.style;
  const active = session !== "out" && session !== "asking" && !compact.matches && !side.collapsed;
  if (active && side.width !== null) style.setProperty("--side-w", `${clampSide(side.width)}px`);
  else style.removeProperty("--side-w");
  const handle = root.querySelector(".side-resize");
  if (handle) {
    const [min, max] = sideBounds();
    handle.setAttribute("aria-valuemin", String(min));
    handle.setAttribute("aria-valuemax", String(max));
    handle.setAttribute("aria-valuenow", String(currentSideWidth()));
  }
}

function stopDrag(restore = false) {
  if (!drag) return;
  const d = drag;
  drag = null;
  removeEventListener("pointermove", d.move);
  removeEventListener("pointerup", d.up);
  removeEventListener("pointercancel", d.cancel);
  removeEventListener("blur", d.blur);
  removeEventListener("keydown", d.key, true);
  try {
    if (d.target.hasPointerCapture?.(d.id)) d.target.releasePointerCapture(d.id);
  } catch { /* element may be gone */ }
  delete document.documentElement.dataset.sideResizing;
  if (restore) {
    side.width = d.prevW;
    applySide();
  } else if (side.width !== d.prevW) {
    saveSide();
  }
}

function toggleSide() {
  if (compact.matches) return;
  stopDrag(false);
  side.collapsed = !side.collapsed;
  saveSide();
  applySide();
  draw(true);
}

function onResizeKey(e) {
  if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing || compact.matches || side.collapsed) return;
  const [min, max] = sideBounds();
  const cur = currentSideWidth();
  const by = e.shiftKey ? SIDE_STEP_BIG : SIDE_STEP;
  let next = null;
  if (e.key === "ArrowLeft") next = clampSide(cur - by);
  else if (e.key === "ArrowRight") next = clampSide(cur + by);
  else if (e.key === "Home") next = min;
  else if (e.key === "End") next = max;
  if (next === null) return;
  e.preventDefault();
  side.width = next;
  applySide();
  saveSide();
}

root.addEventListener("pointerdown", (e) => {
  const handle = e.target.closest?.(".side-resize");
  if (!handle || session === "out" || session === "asking" || compact.matches || side.collapsed) return;
  if (e.isPrimary === false || (e.pointerType === "mouse" && e.button !== 0)) return;
  stopDrag(false);
  e.preventDefault();
  const startW = currentSideWidth();
  const prevW = side.width;
  const startX = e.clientX;
  const id = e.pointerId;
  const move = (ev) => {
    if (!drag || ev.pointerId !== id) return;
    side.width = clampSide(startW + (ev.clientX - startX));
    applySide();
  };
  const up = (ev) => { if (ev.pointerId === id) stopDrag(false); };
  const cancel = (ev) => { if (ev.pointerId === id) stopDrag(false); };
  const blur = () => stopDrag(false);
  const key = (ev) => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      stopDrag(true);
    }
  };
  drag = { id, target: handle, prevW, move, up, cancel, blur, key };
  document.documentElement.dataset.sideResizing = "true";
  try { handle.setPointerCapture?.(id); } catch { /* synthetic event or unsupported */ }
  addEventListener("pointermove", move);
  addEventListener("pointerup", up);
  addEventListener("pointercancel", cancel);
  addEventListener("blur", blur);
  addEventListener("keydown", key, true);
});

root.addEventListener("dblclick", (e) => {
  if (!e.target.closest?.(".side-resize") || session === "out" || session === "asking" || compact.matches || side.collapsed) return;
  stopDrag(false);
  side.width = null;
  applySide();
  saveSide();
  said.textContent = "Navigation width reset.";
});

compact.addEventListener("change", () => {
  stopDrag(false);
  applySide();
  draw(true);
});
addEventListener("resize", () => {
  stopDrag(false);
  applySide();
});

function frame() {
  const over = use("/overview").data;
  const projects = sidebar(over?.projects, inside(), here[0] === "session", here[0] === "session" ? here[1] : null);
  projects.id = "switcher";
  if (compact.matches) projects.setAttribute("popover", "auto");
  const on = `#/${here.slice(0, 1).join("")}`;
  const collapsed = !compact.matches && side.collapsed;
  const [minW, maxW] = sideBounds();
  return [
    h("div.side", { id: "side-nav" },
      h("div.head", null,
        h("button.switcher", { type: "button", popovertarget: "switcher", "aria-label": "Projects and sessions" }, icon("sessions")),
        h("a.brand", { href: "#/" }, "OMS"),
        h("button.side-toggle", {
          type: "button",
          "data-key": "side-toggle",
          hidden: compact.matches,
          "aria-expanded": String(!side.collapsed),
          "aria-controls": "side-nav",
          "aria-label": side.collapsed ? "Expand navigation" : "Collapse navigation",
          title: side.collapsed ? "Expand navigation" : "Collapse navigation",
          onclick: toggleSide,
        }, icon(side.collapsed ? "panelOpen" : "panelClose")),
        h("div.link", null, connection(), !net.lost && stream.state === "closed" && h("span.quiet", null, "asked for once a minute"))),
      h("nav.links", { "aria-label": "Main" }, LINKS.map(([href, text]) =>
        h("a", {
          href,
          "aria-current": href === on || href === `${on}s` ? "page" : null,
          title: collapsed ? text : null,
          "aria-label": collapsed ? (text === "Inbox" && over?.inbox_total ? `${text}, ${over.inbox_total} waiting` : text) : null,
        }, icon(text === "Overview" ? "home" : text.toLowerCase()), h("span", null, text),
          text === "Inbox" && over?.inbox_total ? h("span.badge.num", { "aria-label": `${over.inbox_total} waiting` }, over.inbox_total) : null))),
      projects,
      h("details.menu", null, h("summary", { "aria-label": "Settings", title: collapsed ? "Settings" : null }, icon("more"), h("span", null, "Settings")),
        h("div.tail", null,
          h("label", null, h("span", null, "Theme"), h("select", { "aria-label": "Theme", onchange: (e) => setTheme(e.target.value) },
            [["system", "As the device"], ["light", "Light"], ["dark", "Dark"]].map(([t, word]) => h("option", { value: t, selected: t === theme() }, word)))),
          h("button.help", { type: "button", onclick: help }, "Keys"),
          h("button", { type: "button", onclick: logout }, "Log out"))),
      h("div.side-resize", {
        "data-key": "side-resize",
        role: "separator",
        "aria-orientation": "vertical",
        "aria-label": "Resize navigation",
        "aria-controls": "side-nav",
        "aria-valuemin": String(minW),
        "aria-valuemax": String(maxW),
        "aria-valuenow": String(currentSideWidth()),
        tabindex: "0",
        title: "Drag to resize, double-click to reset",
        hidden: compact.matches || side.collapsed,
        onkeydown: onResizeKey,
      })),
    // Its place stays, or what follows would be drawn anew and a field in it lose the focus.
    h("main", { id: "main" }, h("div", { "data-key": "lost" }, net.lost && note("bad", `No connection for ${span(Date.now() / 1000 - net.lost)}. What you see is from before; it is refreshed when the server answers.`)),
      view.render()),
  ];
}

let due = 0;
/// Many changes in a row are one draw. `at once` is for a new page.
function draw(at) {
  if (at !== true) {
    due ||= setTimeout(() => draw(true), 16);
    return;
  }
  clearTimeout(due);
  due = 0;
  if (session === "asking" || session === "out") {
    stopDrag(false);
    applySide();
    morph(root, h("div", { id: "app" }, door()));
    document.title = "OMS login";
    return;
  }
  if (!view) return;
  const focus = document.activeElement;
  const listed = focus?.closest?.(".projs div[data-key]")?.dataset.key;
  begin();
  // The address says what is there: a view may not draw over another one.
  morph(root, h("div.in", { id: "app", "data-page": here.slice(0, 2).join(" "), "data-side": !compact.matches && side.collapsed ? "collapsed" : null }, frame()));
  const main = document.getElementById("main");
  formulas(main, draw, view.eye?.());
  view.drawn?.(main);
  // A project of the sidebar that was put away, or taken out again, is another node now.
  const again = listed && focus !== document.activeElement && [...root.querySelectorAll(".projs div[data-key]")].find((row) => row.dataset.key === listed)?.querySelector("a");
  if (again) {
    const fold = again.closest("details");
    if (fold) fold.open = true;
    again.focus({ preventScroll: true });
  }
  if (focus !== document.activeElement && document.activeElement === document.body)
    // What had it may be gone, such as the button of what was done. A view may also have given it to a field.
    (focus?.isConnected ? focus : document.querySelector("#main h1"))?.focus({ preventScroll: true });
  const waits = use("/overview").data?.inbox_total;
  if (notices.on()) use("/inbox"); // for as long as it is asked for, events refresh it
  settle();
  watch(); // what a view watches can depend on what it has read
  document.title = `${waits ? `(${waits}) ` : ""}${clean(view.title())} - OMS`;
  say();
}

let spoken = "";
/// Said aloud only when it changes, without the seconds.
function say() {
  const text = net.lost ? "Connection lost. The page keeps what it had." : stream.state === "open" ? "Live updates are on." : stream.state === "closed" ? "No live updates." : "";
  if (!text || text === spoken) return;
  if (spoken || net.lost) said.textContent = text;
  spoken = text;
}

// ---- Live

const seen = () => document.visibilityState === "visible";
/// The stream is open only for somebody who is logged in, and looks at the page or wants notices.
function watch() {
  want(session !== "in" || !(seen() || notices.on()) ? null : (seen() && view?.watches?.()) || "");
}

const SNAPSHOT = /^\/(overview|inbox|sessions$|projects(\?|$))/;
let later = null;
listenLive((name, e) => {
  if (name === "reset") {
    refreshShown();
    view?.reset?.();
  } else if (name === "broken") refresh("/overview"); // tells a lost server from a lost login
  else if (name === "run" || name === "gone") {
    if (name === "run") notices.heard(e);
    const about = [e.id, e.project_id].filter(Boolean).map(encodeURIComponent);
    refreshShown((path) => SNAPSHOT.test(path) || path === "/jobs" || path.startsWith("/machines/") || (!/\/(patch|benchmarks|checkout|changes)$/.test(path) && path.split(/[/?]/).some((p) => about.includes(p))));
    view?.event?.(name, e);
    // Its project is new, and the server looks for it a few seconds later.
    if (name === "run" && !e.project_id) later ??= setTimeout(() => { later = null; if (seen()) refreshShown((path) => SNAPSHOT.test(path)); }, 5000);
  } else {
    if (name === "sessions") refresh("/sessions");
    if (name !== "state") view?.event?.(name, e);
  }
  draw();
});
document.addEventListener("visibilitychange", () => {
  // What sends no event may have changed while the stream was open for notices alone.
  if (seen() && stream.state === "open") refreshShown();
  watch();
});
/// The menu closes when something else is touched, or something in it was done.
document.addEventListener("click", (e) => {
  const menu = document.querySelector(".menu[open]");
  if (menu && (!menu.contains(e.target) || e.target.closest("button"))) menu.open = false;
});
addEventListener("pagehide", () => { stopDrag(false); want(null); });
addEventListener("pageshow", (e) => { if (e.persisted) watch(); });
const looked = () => seen() && session === "in";
setInterval(() => {
  if (!looked()) {
    if (session === "in" && notices.on()) refresh("/inbox");
    return;
  }
  refreshShown((path) => !path.endsWith("/patch"));
  // What else a view holds is read on by events, if there are any.
  if (stream.state !== "open") view?.reset?.();
}, EVERY);
// Ages move on; while the connection is lost, its seconds do.
setInterval(() => {
  if (!looked()) return;
  // What a session does sends no event to those who do not watch it.
  refreshShown((path) => path === "/sessions");
  draw();
}, 5000);

// ---- Keys

const KEYS = [["/", "search"], ...LINKS.map(([, text, k]) => [`g ${k}`, text]), ["j / k", "next, previous row"], ["Enter", "open the row"], ["Ctrl+Enter", "send to Pi"],
  ["Esc", "leave the search, close this, or go up"], ["?", "this list"]];

function help() {
  if (keys.open) return;
  keys.replaceChildren(h("h2", { id: "keys-title" }, "Keys"), h("dl.keys", null, KEYS.map(([k, text]) =>
    h("div", null, h("dt", null, h("kbd", null, k)), h("dd", null, text)))), h("button", { type: "button", onclick: () => keys.close() }, "Close"));
  keys.showModal();
}

function step(by) {
  const rows = [...document.querySelectorAll("#main :is(.row, .top, .session):is(a, button)")].filter((row) => row.checkVisibility());
  if (!rows.length) return;
  const at = rows.indexOf(document.activeElement);
  const next = rows[at < 0 ? (by > 0 ? 0 : rows.length - 1) : Math.min(rows.length - 1, Math.max(0, at + by))];
  next.focus();
  next.scrollIntoView({ block: "nearest" });
}

let went = 0; // when g was pressed
addEventListener("keydown", (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing || document.querySelector("dialog[open], :popover-open") || !view || session === "out") return;
  const field = e.target.closest?.("input, select, textarea");
  if (e.key === "Escape") {
    if (field) {
      if (field.type === "search" && field.value) { field.value = ""; field.oninput({ target: field }); }
      field.blur();
    } else if (!view.dismiss?.() && view.up) location.hash = view.up();
    return;
  }
  if (field) return;
  if (went && performance.now() - went < 1500) {
    went = 0;
    const link = LINKS.find(([, , k]) => k === e.key);
    if (link) { location.hash = link[0]; e.preventDefault(); }
    return;
  }
  went = 0;
  if (e.key === "g") went = performance.now();
  else if (e.key === "j") step(1);
  else if (e.key === "k") step(-1);
  else if (e.key === "?") help();
  else if (e.key === "/") {
    const search = document.querySelector("#main input[type=search]");
    if (search) search.focus();
    else location.hash = "#/projects";
    e.preventDefault();
  }
});

// ---- Start

listen(() => {
  if (session === "unknown" && net.ok) session = "in";
  // Not with the draw, which a hidden page may put off for a minute.
  notices.look(last("/inbox"), (id) => last("/overview")?.projects.find((p) => p.id === id)?.name);
  draw();
}, leave);
setTheme(theme());
applySide();
route();
