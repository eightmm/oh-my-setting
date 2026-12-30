// The frame around the views: address, login, navigation, live updates, keys and theme.
import { clean, h, icon, morph, restoreSize, span, textSize } from "./dom.js";
import { LONG, begin, forget, get, last, listen, net, post, refresh, refreshShown, settle, use } from "./api.js";
import { listenLive, stream, want } from "./live.js";
import { machine } from "./machine.js";
import { formulas } from "./math.js";
import { change } from "./project.js";
import { Opening } from "./act.js";
import { keepCollapsedProjects, mark, note, sidebar, title, to } from "./parts.js";
import * as box from "./box.js";
import { keepPanel, resources } from "./console.js";
import * as notices from "./notices.js";
import { inbox, jobs, machines, overview, project, projects, remaining, usage } from "./views.js";
import { clusters } from "./computers.js";
import { runView } from "./run.js";
import { talk } from "./talk.js";

const root = document.getElementById("app");
const keys = document.getElementById("keys");
const said = document.getElementById("said");

const LINKS = [["#/", "Overview", "o"], ["#/inbox", "Inbox", "i"], ["#/projects", "Projects", "p"],
  ["#/machines", "Machines", "m"], ["#/jobs", "Jobs", "j"], ["#/usage", "Usage", "u"]];
/// What is on screen is asked for again this often, as goals and sessions send no event.
const EVERY = 60_000;
/// The popovers beside the brand.
const PANELS = ["computer", "clusters", "plans"];

let view = null;
let here = null; // the address the view was made for
let session = "unknown"; // or "in" or "out"
let trouble = null; // why a login failed
let creation = new Opening("sidebar", draw);

function addSession(p) {
  document.querySelector("#switcher:popover-open")?.hidePopover();
  const page = here;
  creation.fresh(p, (s) => { if (here === page) location.hash = to.session(s.id); });
}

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
  for (const id of PANELS) document.querySelector(`#${id}:popover-open`)?.hidePopover();
  creation.said = null;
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
  creation.close();
  creation = new Opening("sidebar", draw);
  session = "asking";
  trouble = null;
  draw();
  try {
    const [chosen, level, put] = [theme(), notices.level(), notices.seen()];
    // The browser may empty its cache before it hands over the answer. Given up, the code is used and no login there.
    await post("/login", { code: code.trim() }, {}, LONG);
    // The login clears what the browser kept.
    setTheme(chosen);
    notices.keep(level);
    notices.putBack(put);
    keepCollapsedProjects();
    box.putBack();
    saveSide();
    keepPanel();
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
  creation.close();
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

// Sizes of words, kept in this browser. Who draws the terminal hears the event and fits it anew.
const SIZES = [["chat", "Chat text"], ["panel", "Panel text"], ["terminal", "Terminal text"]];
for (const [key] of SIZES) restoreSize(key);

/// The project that the page is about, also where it shows a conversation of it.
const inside = () => (["project", "change"].includes(here[0]) ? here[1] : view.project?.());

const compact = matchMedia("(max-width: 1000px)");

// ---- Desktop navigation collapse and resize

const SIDE_KEY = "oms-side";
const side = { width: null, collapsed: false };
try {
  const saved = JSON.parse(localStorage.getItem(SIDE_KEY));
  if (Number.isInteger(saved?.width) && saved.width >= 200 && saved.width <= 400) side.width = saved.width;
  side.collapsed = saved?.collapsed === true;
} catch { /* not stored */ }
let drag = null;

function saveSide() {
  try { localStorage.setItem(SIDE_KEY, JSON.stringify(side)); } catch { /* until the page is closed */ }
}

const sideBounds = () => [200, Math.max(200, Math.min(400, Math.floor(innerWidth * .32)))];
function clampSide(width) {
  const [min, max] = sideBounds();
  return Math.min(max, Math.max(min, Math.round(width)));
}
// No forced layout on live updates, even with many projects in the list.
const currentSideWidth = () => clampSide(side.width ?? Math.max(232, Math.min(284, innerWidth * .19)));

function applySide() {
  const style = document.documentElement.style;
  const active = session !== "out" && session !== "asking" && !compact.matches && !side.collapsed;
  if (active) style.setProperty("--side-w", `${currentSideWidth()}px`);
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
  const { target, id, previous, controller } = drag;
  drag = null;
  controller.abort();
  if (target.hasPointerCapture(id)) target.releasePointerCapture(id);
  delete document.documentElement.dataset.sideResizing;
  if (restore) { side.width = previous; applySide(); }
  else if (side.width !== previous) saveSide();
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
  const by = e.shiftKey ? 48 : 16;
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
  const id = e.pointerId;
  const offset = currentSideWidth() - e.clientX;
  const controller = new AbortController();
  const { signal } = controller;
  handle.setPointerCapture(id);
  drag = { id, target: handle, previous: side.width, controller };
  document.documentElement.dataset.sideResizing = "true";
  handle.addEventListener("pointermove", (ev) => {
    if (ev.pointerId !== id) return;
    side.width = clampSide(offset + ev.clientX);
    applySide();
  }, { signal });
  for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) handle.addEventListener(name, (ev) => {
    if (ev.pointerId === id) stopDrag(name === "pointercancel");
  }, { signal });
  addEventListener("blur", () => stopDrag(), { signal });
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

/// A button and its popover, which is filled, and asks for anything, only while it is open.
const panel = (id, name, about, drawing, content) => [
  h("button.side-computer", { type: "button", popovertarget: id, "aria-label": name, title: name }, icon(drawing)),
  h("div.computer", { id, popover: "auto", "aria-label": about, "data-key": id }, document.querySelector(`#${id}:popover-open`) && content()),
];

function frame() {
  const over = use("/overview").data;
  const projects = sidebar(over?.projects, inside(), here[0] === "session", here[0] === "session" ? here[1] : null,
    { start: addSession, busy: creation.busy, redraw: () => draw(true) });
  projects.id = "switcher";
  if (compact.matches) projects.setAttribute("popover", "auto");
  const on = `#/${here.slice(0, 1).join("")}`;
  const collapsed = !compact.matches && side.collapsed;
  const [minW, maxW] = sideBounds();
  const links = (what, attrs) => h(what, attrs, LINKS.map(([href, text]) =>
    h("a", {
      href,
      "aria-current": href === on || href === `${on}s` ? "page" : null,
      title: collapsed ? text : null,
      "aria-label": collapsed ? (text === "Inbox" && over?.inbox_total ? `${text}, ${over.inbox_total} waiting` : text) : null,
    }, icon(text === "Overview" ? "home" : text.toLowerCase()), h("span", null, text),
      text === "Inbox" && over?.inbox_total ? h("span.badge.num", { "aria-label": `${over.inbox_total} waiting` }, over.inbox_total) : null)));
  if (compact.matches && here[0] === "session") projects.prepend(links("div.pages"));
  return [
    h("div.side", { id: "side-nav" },
      h("div.head", null,
        h("button.switcher", { type: "button", popovertarget: "switcher", "aria-label": "Projects and sessions" }, icon("sessions")),
        h("a.brand", { href: "#/" }, "OMS"),
        panel("computer", "Computer", "Computer resources", "machines", () => [
          h("div.more-readings", null, [["clusters", "Clusters"], ["plans", "Plans"]].map(([id, name]) =>
            h("button", { type: "button", onclick: () => {
              document.getElementById("computer").hidePopover();
              document.getElementById(id).showPopover();
            } }, name))),
          resources(inside()),
        ]),
        panel("clusters", "Clusters", "Clusters", "clusters", () => clusters(draw)),
        panel("plans", "Plans", "Plans", "plans", remaining),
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
      links("nav.links", { "aria-label": "Main" }),
      projects,
      h("details.menu", null, h("summary", { "aria-label": "Settings", title: collapsed ? "Settings" : null }, icon("more"), h("span", null, "Settings")),
        h("div.tail", null,
          h("label", null, h("span", null, "Theme"), h("select", { "aria-label": "Theme", onchange: (e) => setTheme(e.target.value) },
            [["system", "As the device"], ["light", "Light"], ["dark", "Dark"]].map(([t, word]) => h("option", { value: t, selected: t === theme() }, word)))),
          SIZES.map(([key, text]) => h("label", null, h("span", null, text), textSize(key, text, draw))),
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
      h("div.side-open", { "data-key": "side-open" }, (creation.busy || creation.said) && [creation.told({}, "open"),
        creation.said && h("button", { type: "button", onclick: () => { creation.said = null; draw(); } }, "Dismiss")]),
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
  const again = listed && focus !== document.activeElement && [...root.querySelectorAll(".projs div[data-key]")].find((row) => row.dataset.key === listed)?.querySelector(
    focus.matches(".proj-add") ? ".proj-add" : focus.matches(".proj-toggle") ? ".proj-toggle" : "a");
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

// Native light dismissal and Escape leave the terminal and its selection alone.
document.addEventListener("toggle", (e) => {
  if (PANELS.includes(e.target.id)) draw();
}, true);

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
  if (document.querySelector("#computer:popover-open")) refreshShown((path) => path === "/gpu" || path.startsWith("/resources"));
  draw();
}, 5000);

// ---- Keys

const KEYS = [["/", "search"], ...LINKS.map(([, text, k]) => [`g ${k}`, text]), ["j / k", "next, previous row"], ["Enter", "send in chat or open a row"], ["Ctrl+Enter / Shift+Enter", "new line in chat"],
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
  if (drag && e.key === "Escape") { e.preventDefault(); stopDrag(true); return; }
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
