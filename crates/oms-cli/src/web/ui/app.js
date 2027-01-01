// The frame around the views: address, login, navigation, live updates, keys and theme.
import { clean, h, icon, morph, restoreSize, span, textSize } from "./dom.js";
import { LONG, begin, forget, get, last, listen, net, post, refresh, refreshShown, settle, use } from "./api.js";
import { listenLive, stream, want } from "./live.js";
import { machine } from "./machine.js";
import { formulas } from "./math.js";
import { change } from "./project.js";
import { Opening } from "./act.js";
import { canName, keepCollapsedProjects, mark, note, quickSwitch, sessionItem, sessionState, sidebar, title, to } from "./parts.js";
import * as box from "./box.js";
import { appearance, clearIndex, forgetShelf, preferences, saveIndex, sheet, tool, tr } from "./desk.js";
import { archive, clearSplits, savedGroups } from "./workspace.js";
import { clearReading, keepPanel, resources } from "./console.js";
import * as notices from "./notices.js";
import { inbox, jobs, machines, overview, project, projects, remaining, usage } from "./views.js";
import { checkDue, clearChecks, clusters } from "./computers.js";
import { runView } from "./run.js";
import { talk } from "./talk.js";

const root = document.getElementById("app");
// Mobile keyboards shrink the visual viewport without changing media queries or dvh.
const viewport = window.visualViewport;
function fitKeyboard() {
  const page = document.documentElement;
  const height = viewport.scale === 1 ? viewport.height : innerHeight;
  const top = viewport.scale === 1 ? viewport.offsetTop : 0;
  page.style.setProperty("--view-height", `${height}px`);
  page.style.setProperty("--view-top", `${top}px`);
  page.style.setProperty("--keyboard", `${Math.max(0, innerHeight - height - top)}px`);
  page.toggleAttribute("data-short-view", height < 480);
  page.toggleAttribute("data-split-tabs", height <= 630 || innerWidth <= 760);
}
if (viewport) {
  fitKeyboard();
  viewport.addEventListener("resize", fitKeyboard);
  viewport.addEventListener("scroll", fitKeyboard);
}
const keys = document.getElementById("keys");
appearance();
const quick = document.getElementById("quick");
quick.onclose = () => { if (!quick.open) quick.replaceChildren(); };
const said = document.getElementById("said");

const LINKS = [["#/", "Overview", "o"], ["#/inbox", "Inbox", "i"], ["#/projects", "Projects", "p"],
  ["#/machines", "Machines", "m"], ["#/jobs", "Jobs", "j"], ["#/usage", "Usage", "u"]];
/// What is on screen is asked for again this often, as goals and sessions send no event.
const EVERY = 60_000;
/// The popovers beside the brand.
const PANELS = ["computer", "clusters", "plans"];

let view = null;
let here = null; // the address the view was made for
let recent = []; // Session IDs visited in this tab, not server activity or message text.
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

// Keep this intent out of the URL: a link or Back must never open a destructive prompt.
let requested, menuFor;
// A refresh can move a row even when the viewport has not changed. Measure after
// drawing, and also when scrolling or the on-screen keyboard changes the view.
let floating, actions;
function placeMenu({ menu, trigger, side, drawerRect }) {
  // showModal dismisses a mobile popover drawer before the dialog can be measured.
  const rect = trigger.offsetWidth || !drawerRect ? trigger.getBoundingClientRect() : drawerRect;
  const x = (viewport?.offsetLeft ?? 0) + 8, y = (viewport?.offsetTop ?? 0) + 8;
  const right = x + (viewport?.width ?? document.documentElement.clientWidth) - 16;
  const bottom = y + (viewport?.height ?? innerHeight) - 16;
  if (!trigger.isConnected || !rect.width || rect.bottom < y || rect.top > bottom || rect.left > right || rect.right < x) {
    if (side) menu.close(); else menu.hidePopover();
    return;
  }
  const style = side ? menu.style : document.documentElement.style;
  const set = (key, value) => style.setProperty(`--menu-${key}`, `${Math.round(value)}px`);
  set('width', right - x);
  const beside = side && rect.right + 6 + menu.offsetWidth <= right;
  const above = rect.top - y - 6, below = bottom - rect.bottom - 6;
  const up = !beside && (trigger.closest('.write') ? above >= menu.scrollHeight || above > below : below < menu.scrollHeight + 2 && above > below);
  set('height', beside ? bottom - y : Math.max(64, up ? above : below));
  const left = beside ? rect.right + 6 : side || trigger.closest('.write') ? rect.right - menu.offsetWidth : rect.left;
  const top = beside ? rect.top - 8 : up ? rect.top - menu.offsetHeight - 6 : rect.bottom + 6;
  set('x', Math.max(x, Math.min(left, right - menu.offsetWidth)));
  set('y', Math.max(y, Math.min(top, bottom - menu.offsetHeight)));
}
function positionMenus() {
  if (actions?.menu.open && actions.menu.querySelector('.session-options')) placeMenu(actions);
  if (floating?.menu.matches(':popover-open')) placeMenu(floating);
}
const menuSize = new ResizeObserver(positionMenus);
for (const target of [window, viewport]) {
  target?.addEventListener('resize', positionMenus);
  target?.addEventListener('scroll', (event) => {
    if (!(event.target instanceof Node) || !(actions?.menu.contains(event.target) || floating?.menu.contains(event.target))) positionMenus();
  }, true);
}
function sessionMenu(s, label, trigger) {
  const switcher = document.querySelector("#switcher:popover-open");
  const drawerRect = switcher && trigger.getBoundingClientRect();
  const idle = sessionState(s) === "idle";
  const terminal = last("/overview")?.terminal === true;
  const option = (name, action) => tool([icon({ delete: "trash", close: "power", rename: "rename" }[action]), tr(name)], () => {
    dialog.close();
    switcher?.hidePopover();
    const intent = { id: s.id, boot: s.boot, turn: s.turn, action };
    const peer = view.companion?.(s.id);
    if (peer) peer.sessionAction(intent);
    else if (here[0] === "session" && here[1] === s.id) view.sessionAction(intent);
    else {
      requested = intent;
      location.hash = to.session(s.id);
    }
  }, action === "rename" ? !s.boot || s.twice : !idle || !terminal);
  const dialog = sheet("Session actions", h("p.session-label", null, label),
    h("div.session-options", null,
      here[0] === "session" && here[1] !== s.id && !view.companion?.(s.id) && s.boot && view.splitChat && tool([icon("sessions"), tr("Open side by side", "나란히 열기")], () => {
        dialog.close(); switcher?.hidePopover(); view.splitChat(s);
      }),
      option("Rename session", "rename"), option("Close session", "close"), option("Delete chat", "delete")),
    !idle ? note("quiet", canName(s) ? tr("Close or delete after the turn ends.", "작업이 끝난 뒤에 닫거나 삭제할 수 있습니다.") : tr("You can edit the name now and save when Pi is ready.", "지금 이름을 입력하고 대기 또는 작업 중에 저장할 수 있습니다.")) : !terminal && note("quiet", tr("Closing or deleting requires terminal access.")));
  menuFor = s.id;
  trigger.setAttribute("aria-expanded", "true");
  dialog.addEventListener("close", () => {
    menuFor = null;
    if (actions?.trigger === trigger) { menuSize.unobserve(dialog); actions = null; }
    trigger.setAttribute("aria-expanded", "false");
    if (switcher && !switcher.matches(":popover-open") && document.activeElement === document.body) document.querySelector(".switcher")?.focus();
  }, { once: true });
  dialog.setAttribute("closedby", "any");
  actions = { menu: dialog, trigger, side: true, drawerRect };
  menuSize.observe(dialog);
  placeMenu(actions);
}

function make([name, id, tab], intent) {
  if (name === "change" && tab) return change(id, tab, draw);
  if (name === "run" && id) return runView(id, tab, draw);
  if (name === "session" && id) return talk(id, draw, intent?.id === id ? intent : null, jump);
  if (name === "machine" && id) return machine(id, draw);
  if (name === "project" && id) return project(id, draw);
  const simple = { "": overview, inbox, projects, machines, jobs, usage }[name];
  return simple ? simple(draw) : { title: () => "Not found", render: () => [title("There is no such page"), h("a", { href: "#/" }, "Go to the overview")] };
}

function route() {
  const intent = requested;
  requested = null;
  quick.close();
  document.getElementById("desk").close();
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
  view = same ? view : make(next, intent);
  here = next;
  if (here[0] === "session" && here[1]) recent = [here[1], ...recent.filter((id) => id !== here[1])].slice(0, 20);
  const y = history.state?.y;
  if (view.tab) {
    if (!same) scrollTo(0, 0);
    view.tab(next[2], y);
  }
  draw(true);
  if (same) return;
  // A conversation restores its own entry and offset, not a page pixel in history.
  if (here[0] !== "session" && !view.tab) scrollTo(0, y ?? 0);
  // Back in a list, the row that was opened has the focus again; else the heading.
  const row = from && [...document.querySelectorAll("a.row")].find((a) => from.startsWith(a.getAttribute("href")));
  (row || document.querySelector("#main h1"))?.focus({ preventScroll: true });
  row?.scrollIntoView({ block: "nearest" });
}

let noted = 0;
addEventListener("scroll", () => {
  clearTimeout(noted);
  if (here?.[0] === "session") return;
  noted = setTimeout(() => history.replaceState({ y: scrollY }, ""), 200);
}, { passive: true });
history.scrollRestoration = "manual";
addEventListener("hashchange", () => { clearTimeout(noted); route(); });

// ---- Login

async function login(code) {
  clearChecks();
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
    saveIndex();
    appearance();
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
  clearIndex();
  forgetShelf();
  clearSplits();
  navigator.serviceWorker?.getRegistration("/").then(async (r) => (await r?.pushManager?.getSubscription())?.unsubscribe()).catch(() => alert(tr("Could not turn off browser push. Check site permissions.")));
}

function leave() {
  quick.close();
  document.getElementById("desk").close();
  stopDrag(false);
  if (session === "out") return;
  session = "out";
  clearChecks();
  creation.close();
  applySide();
  want(null);
  view?.close?.();
  recent = [];
  clearReading(); // Closing a conversation may have saved a reading position.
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
const panel = (id, name, about, drawing, content, current = false) => [
  h("button.side-computer", { type: "button", popovertarget: id, "aria-current": current ? "page" : null, "aria-label": tr(name), title: tr(name) }, icon(drawing)),
  h("div.computer", { id, popover: "auto", role: "dialog", "aria-label": tr(about), "data-key": id }, document.querySelector(`#${id}:popover-open`) && content()),
];

const hasDraft = (id) => last("/overview")?.read_only === false && box.hasDraft(id);

function jump() {
  if (session !== "in" || quick.open) return;
  document.querySelector("#switcher:popover-open")?.hidePopover();
  const resource = use("/sessions");
  const sessions = resource.data?.sessions;
  quickSwitch(quick, LINKS, last("/overview")?.projects, sessions, hasDraft, {
    recent, current: here[0] === "session" ? here[1] : null, available: !!sessions, stale: !!resource.error || !!net.lost,
    commands: (view?.activeChat?.() ?? view)?.quickCommands?.() ?? [],
  });
}

function frame() {
  const over = use("/overview").data;
  const selected = view.splitSelection?.();
  const menu = over?.read_only === false ? { open: sessionMenu, id: menuFor, split: !compact.matches && view.splitChat } : null;
  const sessions = use("/sessions").data?.sessions ?? [];
  const taken = new Set(), panes = new Set(), nested = new Map(), shared = [];
  const activeRows = [];
  const group = view.splitGroup?.(over?.projects, (s, active, pane) => {
    taken.add(s.id);
    activeRows.push(s);
    const live = sessions.find((r) => !r.twice && r.id === s.id && r.boot === s.boot && r.project_id === s.project_id && r.directory === s.directory);
    if (live) panes.add(live);
    return sessionItem(live ?? s, null, active, false, pane.draft || (!view.companion(s.id) && hasDraft(s.id)), live && menu, pane);
  });
  const place = (box, rows) => {
    const id = rows[0]?.project_id;
    if (id && rows.every((s) => s?.project_id === id) && over?.projects?.some((p) => p.id === id)) nested.set(id, box);
    else shared.push(box);
  };
  if (group) place(group, activeRows);
  const resume = (primary) => {
    if (here[0] === "session" && here[1] === primary.id) view.resumeSplit();
    else location.hash = to.session(primary.id);
  };
  const savedItem = (s, pane) => sessionItem(s, null, here[0] === "session" && here[1] === s.id, false, hasDraft(s.id), menu, pane);
  for (const { box, rows } of savedGroups(sessions, over?.projects, taken, resume, draw, savedItem)) {
    for (const s of rows) if (s) panes.add(s);
    place(box, rows);
  }
  const projects = sidebar(over?.projects, selected ? selected.project_id : inside(), here[0] === "session", selected?.id ?? (here[0] === "session" ? here[1] : null),
    { start: addSession, busy: creation.busy, hasDraft, sessionMenu: menu, nested, panes, redraw: () => draw(true) });
  projects.id = "switcher";
  projects.prepend(...shared);
  if (compact.matches) {
    projects.setAttribute("popover", "auto");
    projects.setAttribute("role", "dialog");
    projects.setAttribute("aria-label", tr("Projects and sessions", "프로젝트와 세션"));
  }
  const on = `#/${here.slice(0, 1).join("")}`;
  const collapsed = !compact.matches && side.collapsed;
  const liveDot = !net.lost && stream.state === "open" && !(compact.matches && here[0] === "session");
  const [minW, maxW] = sideBounds();
  // Machines and Usage live in the resource popovers, but remain jump and key targets.
  const links = (what, attrs) => h(what, attrs, LINKS.filter(([href]) => href !== "#/machines" && href !== "#/usage").map(([href, text]) =>
    h("a", {
      href,
      "aria-current": href === on || href === `${on}s` ? "page" : null,
      title: collapsed ? tr(text) : null,
      "aria-label": collapsed ? (text === "Inbox" && over?.inbox_total ? `${tr(text)}, ${over.inbox_total}` : tr(text)) : null,
    }, icon(text === "Overview" ? "home" : text.toLowerCase()), h("span", null, tr(text)),
      text === "Inbox" && over?.inbox_total ? h("span.badge.num", { "aria-label": `${over.inbox_total} waiting` }, over.inbox_total) : null)));
  if (compact.matches && here[0] === "session") projects.prepend(links("div.pages"));
  const find = h("button.quick-open", { type: "button", onclick: jump, title: `${tr("Quick switch")} · Ctrl/⌘ K`, "aria-label": tr("Quick switch"), "aria-keyshortcuts": "Control+k Meta+k" },
    icon("search"), !collapsed && h("span", null, tr("Quick switch")), !collapsed && !compact.matches && h("kbd", null, "Ctrl / ⌘ K"));
  if (compact.matches) projects.prepend(find);
  return [
    h("div.side", { id: "side-nav" },
      h("div.head", null,
        h("button.switcher", { type: "button", popovertarget: "switcher", "aria-label": tr("Projects and sessions", "프로젝트와 세션") }, icon("sessions")),
        h("a.brand", { href: "#/" }, "OMS", liveDot && h("i.shape.disc.good", { title: "Live", "aria-hidden": "true" })),
        compact.matches && here[0] !== "session" && h("button.mobile-switch", { type: "button", onclick: jump, "aria-label": tr("Quick switch") }, icon("search")),
        panel("computer", "Computer", "Computer resources", "machines", () => [
          h("div.more-readings", null, [["clusters", "Clusters"], ["plans", "Plans"]].map(([id, name]) =>
            h("button", { type: "button", onclick: () => {
              document.getElementById("computer").hidePopover();
              document.getElementById(id).showPopover();
            } }, tr(name)))),
          resources(inside()),
        ]),
        panel("clusters", "Clusters", "Clusters", "clusters", () => clusters(draw), ["machine", "machines"].includes(here[0])),
        panel("plans", "Plans", "Plans", "plans", remaining, here[0] === "usage"),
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
        !liveDot && h("div.link", null, connection(), !net.lost && stream.state === "closed" && h("span.quiet", null, "asked for once a minute"))),
      !compact.matches && find,
      links("nav.links", { "aria-label": "Main" }),
      projects,
      h("details.menu", null, h("summary", { "aria-label": tr("Settings"), title: collapsed ? tr("Settings") : null }, icon("more"), h("span", null, tr("Settings"))),
        h("div.tail", null,
          h("label", null, h("span", null, tr("Theme")), h("select", { "aria-label": tr("Theme"), onchange: (e) => setTheme(e.target.value) },
            [["system", "As the device"], ["light", "Light"], ["dark", "Dark"]].map(([t, word]) => h("option", { value: t, selected: t === theme() }, tr(word))))),
          SIZES.map(([key, text]) => h("label", null, h("span", null, tr(text)), textSize(key, tr(text), draw))),
          h("button", { type: "button", onclick: () => preferences(draw) }, tr("Reading preferences")),
          h("button", { type: "button", onclick: () => archive() }, tr("Saved conversations")),
          h("button.help", { type: "button", onclick: help }, tr("Keys")),
          h("button", { type: "button", onclick: logout }, tr("Log out")))),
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
  positionMenus();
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
  const menu = e.target;
  if (menu.matches('.about[popover], .model-picker, .voice-settings, .delivery-options, #computer, #clusters, #plans')) {
    if (e.newState === 'open' || floating?.menu === menu) {
      if (floating) menuSize.unobserve(floating.menu);
      floating = null;
    }
    if (e.newState === 'open' && menu.matches(':popover-open')) {
      const chat = menu.closest('.talk');
      let trigger = e.source ?? (chat ? chat.querySelector(menu.matches('.model-picker') ? '.model-pick' : `[popovertarget="${CSS.escape(menu.id)}"]`) : document.querySelector(`[popovertarget="${menu.id}"]`));
      if (!chat && !trigger?.offsetWidth) trigger = document.querySelector('[popovertarget="computer"]');
      if (trigger) {
        floating = { menu, trigger };
        menuSize.observe(menu);
        placeMenu(floating);
      }
    }
  }
  if (e.target.id === "switcher" && e.newState === "open" && e.target.matches(":popover-open") && !e.target.contains(document.activeElement)) {
    e.target.querySelector(".quick-open")?.focus({ preventScroll: true });
  }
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
    refreshShown((path) => SNAPSHOT.test(path) || path === "/jobs" || path.startsWith("/machines/") || (!/\/(patch|checkout|changes)$/.test(path) && path.split(/[/?]/).some((p) => about.includes(p))));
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
// Tab can leave the settings menu without a click. Do not keep blocking page shortcuts.
document.addEventListener("focusin", (e) => {
  const menu = document.querySelector(".menu[open]");
  if (menu && !menu.contains(e.target)) menu.open = false;
});
/// The menu closes when something else is touched, or something in it was done.
document.addEventListener("click", (e) => {
  const menu = document.querySelector(".menu[open]");
  if (menu && (!menu.contains(e.target) || e.target.closest("button"))) menu.open = false;
  const link = e.target.closest("a[href]");
  if (link && link.hash === location.hash && !e.defaultPrevented && !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey)
    link.closest("#switcher:popover-open, .computer:popover-open")?.hidePopover();
});
addEventListener("pagehide", () => { stopDrag(false); want(null); });
// Rebuild even an apparently open stream after a radio switch or bfcache restore.
// Only reads are repeated by the stream's reset handler, never a pending write.
function reconnect() {
  if (session !== "in") return;
  want(null);
  watch();
}
addEventListener("online", reconnect);
addEventListener("pageshow", (e) => { if (e.persisted) reconnect(); });
const looked = () => seen() && session === "in";
setInterval(() => {
  if (!looked()) {
    if (session === "in" && notices.on()) refresh("/inbox");
    return;
  }
  // The five-second timer below already refreshes sessions, including on the minute.
  refreshShown((path) => path !== "/sessions" && !path.endsWith("/patch"));
  // What else a view holds is read on by events, if there are any.
  if (stream.state !== "open") view?.reset?.();
}, EVERY);
// Ages move on; while the connection is lost, its seconds do.
setInterval(() => {
  if (!looked()) return;
  void checkDue(draw);
  // What a session does sends no event to those who do not watch it.
  refreshShown((path) => path === "/sessions");
  if (document.querySelector("#computer:popover-open")) refreshShown((path) => path === "/gpu" || path.startsWith("/resources"));
  draw();
}, 5000);

// ---- Keys

const KEYS = [["Ctrl / ⌘ K", "switch sessions, filter work or open tools"], ["g b", "previous open conversation"], ["Ctrl + `", "open or hide the terminal in a conversation"], ["Ctrl / ⌘ Shift F", "find a message in the open conversation"], ["Ctrl / ⌘ + /", "search conversation tools, bookmarks and headings"], ["↑ / ↓", "recall prompts from an empty chat box"], ["Ctrl / ⌘ Z", "undo adding a prompt or quote before editing"], ["/", "search"], ...LINKS.map(([, text, k]) => [`g ${k}`, text]), ["j / k", "next, previous row"], ["Enter", "send in chat or open a row"], ["Ctrl+Enter / Shift+Enter", "new line in chat"],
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

// This one chord belongs to the panel even when xterm has focus.
addEventListener("keydown", (e) => {
  if (!e.ctrlKey || e.shiftKey || e.altKey || e.metaKey || (e.code !== "Backquote" && e.key !== "`")) return;
  if (!view?.toggleTerminal || session !== "in" || e.defaultPrevented || e.isComposing || e.keyCode === 229
      || document.querySelector("dialog[open], :popover-open, .menu[open]")) return;
  e.preventDefault();
  e.stopPropagation();
  if (!e.repeat) (view.activeChat?.() ?? view).toggleTerminal();
}, true);

let went = 0; // when g was pressed
addEventListener("keydown", (e) => {
  if (drag && e.key === "Escape") { e.preventDefault(); stopDrag(true); return; }
  if (e.defaultPrevented || e.altKey || e.isComposing || e.keyCode === 229 || document.querySelector("dialog[open], :popover-open") || !view || session !== "in") return;
  const menu = document.querySelector(".menu[open]");
  if (menu) {
    if (e.key === "Escape") {
      e.preventDefault();
      menu.open = false;
      menu.querySelector("summary").focus();
    }
    return;
  }
  if (e.key !== "Escape" && document.querySelector(compact.matches ? ".console" : ".console.expanded")) return;
  if (e.ctrlKey || e.metaKey) {
    if (e.target.closest?.(".shell-panel, .xterm")) return;
    if (!e.shiftKey && view.workspace && (e.key === "/" || e.code === "Slash")) {
      e.preventDefault();
      if (!e.repeat) (view.activeChat?.() ?? view).workspace();
    } else if (e.shiftKey && view.findText && (e.key === "F" || e.code === "KeyF")) {
      e.preventDefault();
      (view.activeChat?.() ?? view).findText();
    } else if (!e.shiftKey && (e.key === "k" || e.code === "KeyK")) {
      e.preventDefault();
      jump();
    }
    return;
  }
  const field = e.target.closest?.("input, select, textarea");
  if (e.key === "Escape") {
    if (field) {
      if (field.type === "search" && field.value) { field.value = ""; field.oninput({ target: field }); }
      field.blur();
    } else if (!view.activeChat?.()?.dismiss() && !view.dismiss?.() && view.up) location.hash = view.up();
    return;
  }
  if (field) return;
  if (went && performance.now() - went < 1500) {
    went = 0;
    if (e.key === "b") {
      const sessions = last("/sessions")?.sessions;
      const back = recent.find((id) => !(here[0] === "session" && here[1] === id) && sessions?.some((s) => s.id === id && !s.twice));
      if (back) location.hash = to.session(back);
      else jump();
      e.preventDefault();
      return;
    }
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
    else if (view.findText) (view.activeChat?.() ?? view).findText();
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
