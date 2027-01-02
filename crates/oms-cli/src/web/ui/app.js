// The frame around the views: address, login, navigation, live updates, keys and theme.
import { clean, h, icon, morph, restoreSize, span, textSize, whenGone } from "./dom.js";
import { LONG, begin, forget, get, last, listen, net, post, refresh, refreshShown, settle, use, waiting } from "./api.js";
import { listenLive, stream, want } from "./live.js";
import { machine } from "./machine.js";
import { formulas } from "./math.js";
import { change } from "./project.js";
import { Opening } from "./act.js";
import { broke, canName, choice, cliNames, keepCollapsedProjects, mark, note, quickSwitch, sameSession, sessionItem, sessionState, sidebar, title, to } from "./parts.js";
import * as box from "./box.js";
import { appearance, clearIndex, forgetShelf, keepShelf, pinned, preferences, readingLimit, remember, saveIndex, settingsFrom, sheet, tool, tr } from "./desk.js";
import { archive, clearBoardPosts, nativeMenu, clearSplits, detachSaved, detachTarget, joinSessions, mobilePush, savedGroups, splitLayouts } from "./workspace.js";
import { appPage, apps, chatDetails, clearReading, editChat, endApp, isReference, keepPanel, nativeSession, resources, savedChatTools } from "./console.js";
import * as notices from "./notices.js";
import { inbox, jobs, machines, overview, project, projects, remaining, usage } from "./views.js";
import { checkDue, clearChecks, clusters } from "./computers.js";
import { MOVES, runView } from "./run.js";
import { talk } from "./talk.js";

const root = document.getElementById("app");
// Mobile keyboards shrink the visual viewport without changing media queries or dvh.
const viewport = window.visualViewport;
function fitKeyboard(event) {
  const page = document.documentElement;
  const height = viewport.scale === 1 ? viewport.height : innerHeight;
  const top = viewport.scale === 1 ? viewport.offsetTop : 0;
  page.style.setProperty("--view-height", `${height}px`);
  page.style.setProperty("--view-top", `${top}px`);
  page.style.setProperty("--keyboard", `${Math.max(0, innerHeight - height - top)}px`);
  page.toggleAttribute("data-short-view", height < 480);
  page.toggleAttribute("data-tiny-view", height < 300);
  page.toggleAttribute("data-split-tabs", height <= 630 || innerWidth <= 760);
  const field = document.activeElement;
  if (event?.type === 'resize' && (field?.matches('#desk .split-roster input, #desk .peer-feed ~ textarea') || (height < 480 && field?.matches('.split-tool.chosen input'))))
    field.scrollIntoView({ block: 'nearest', inline: 'nearest' });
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
const leaving = new Set(); // those that go down, with what they hold
document.addEventListener("beforetoggle", ({ target, newState }) => { if (newState === "closed" && PANELS.includes(target.id)) leaving.add(target.id); }, true);

let view = null;
let here = null; // the address the view was made for
let recent = []; // Session IDs visited in this tab, not server activity or message text.
const listFilters = new Map(); // Only an opaque visit key goes into browser history.
let session = "unknown"; // or "in" or "out"
let trouble = null; // why a login failed
let creation = new Opening("sidebar", draw);

function addSession(p) {
  document.querySelector("#switcher:popover-open")?.hidePopover();
  const page = here;
  const pi = () => creation.fresh(p, (s) => { if (here === page) location.hash = to.session(s.id); });
  if (use('/overview').data?.terminal) nativeMenu(p.id, pi); else pi();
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
  // Over a narrow box for writing a menu would lie on the words it is about.
  const field = menu.matches('.delivery-options') && compact.matches && trigger.closest('.write')?.getBoundingClientRect().top;
  const writes = field - y - 6 >= menu.scrollHeight, top0 = writes ? field : rect.top;
  const above = top0 - y - 6, below = bottom - rect.bottom - 6;
  const up = menu.matches('.about') ? above > below : writes ? true : !beside && (trigger.closest('.write') ? above >= menu.scrollHeight || above > below : below < menu.scrollHeight + 2 && above > below);
  set('height', beside ? bottom - y : Math.max(64, up ? above : below));
  const left = beside ? rect.right + 6 : side || trigger.closest('.write, .programs') ? rect.right - menu.offsetWidth : rect.left;
  const top = beside ? rect.top - 8 : up ? top0 - menu.offsetHeight - 6 : rect.bottom + 6;
  set('x', Math.max(x, Math.min(left, right - menu.offsetWidth)));
  set('y', Math.max(y, Math.min(top, bottom - menu.offsetHeight)));
}
function sidebarRow(key) {
  return key && [...root.querySelectorAll('#switcher li[data-key]')].find(row => row.dataset.key === key);
}
function positionMenus() {
  if (actions?.menu.open && actions.menu.querySelector('.session-options')) {
    if (!actions.trigger.isConnected) {
      const next = sidebarRow(actions.member)?.querySelector('.session-more');
      if (next && (actions.cli || last('/sessions')?.sessions.some(s => s.id === menuFor && s.boot === actions.boot && !s.twice))) actions.trigger = next;
    }
    placeMenu(actions);
  }
  if (floating?.menu.matches(':popover-open')) placeMenu(floating);
}
const menuSize = new ResizeObserver(positionMenus);
for (const target of [window, viewport]) {
  target?.addEventListener('resize', positionMenus);
  target?.addEventListener('scroll', (event) => {
    if (!(event.target instanceof Node) || !(actions?.menu.contains(event.target) || floating?.menu.contains(event.target))) positionMenus();
  }, true);
}
function sessionMenu(s, label, trigger, cli = null, app = null) {
  const member = trigger.closest('li')?.dataset.key;
  const switcher = document.querySelector("#switcher:popover-open");
  const drawerRect = switcher && trigger.getBoundingClientRect();
  const idle = !cli && sessionState(s) === "idle";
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
  const pin = !cli && !pinned(s.id);
  const host = app && hostFor(app);
  const web = app && !app.terminal;
  const identity = web && h('small.session-identity');
  const command = (glyph, text, action) => tool([icon(glyph), tr(text)], () => {
    dialog.close(); switcher?.hidePopover(); action(); draw(true);
  });
  const close = web && command('power', 'Close session', () => cli(false));
  const remove = web && command('trash', 'Delete chat', () => cli(true));
  const dialog = cli ? sheet('Session actions', h('p.session-label', null, label), identity,
    h('div.session-options', null,
      !web && tool([icon('sessions'), tr('Open session', '세션 열기')], () => {
        dialog.close(); switcher?.hidePopover();
        sidebarRow(member)?.querySelector('a.proj-session')?.click();
      }),
      host && !trigger.closest('.split-group') && tool([icon('sessions'), tr('Open side by side', '나란히 열기')], () => {
        dialog.close(); switcher?.hidePopover(); attachApp(host, app);
      }),
      web && command('pin', app.pin ? 'Unpin session' : 'Pin session', () => editChat(app,false)),
      web && command('rename', 'Rename session', () => editChat(app,true)), close, remove,
      !web && tool([icon('power'), tr('End…', '끝내기…')], () => { dialog.close(); switcher?.hidePopover(); cli(); })),
    web && h('p.quiet.session-hint',null,tr('Close or delete after the turn ends.', '작업이 끝난 뒤에 닫거나 삭제할 수 있습니다.')))
    : sheet("Session actions", h("p.session-label", null, label),
    h('small.session-identity', null, [s.pid && `PID ${s.pid}`, s.model].filter(Boolean).join(' · ')),
    h("div.session-options", null,
      here[0] === "session" && here[1] !== s.id && !view.companion?.(s.id) && s.boot && view.splitChat && tool([icon("sessions"), tr("Open side by side", "나란히 열기")], () => {
        dialog.close(); switcher?.hidePopover(); view.splitChat(s);
      }),
      tool([icon('pin'), tr(pin ? 'Pin session' : 'Unpin session')], () => {
        if (!sameSession(s, last('/sessions')?.sessions)) return alert(tr('Session changed. Open the menu again.', '세션이 바뀌었습니다. 메뉴를 다시 여세요.'));
        if (!remember(s.id, { pin })) return alert(readingLimit(s.id));
        dialog.close();
        if (switcher?.isConnected && compact.matches && !switcher.matches(':popover-open')) switcher.showPopover();
        trigger.focus({ preventScroll: true });
        draw(true);
        sidebarRow(member)?.querySelector('.session-more')?.scrollIntoView({ block: 'nearest' });
      }),
      option("Rename session", "rename"), option("Close session", "close"), option("Delete chat", "delete")),
    !idle ? note("quiet", canName(s) ? tr("Close or delete after the turn ends.", "작업이 끝난 뒤에 닫거나 삭제할 수 있습니다.") : tr("You can edit the name now and save when Pi is ready.", "이름은 지금 입력할 수 있고, 저장은 Pi가 준비된 뒤에 할 수 있습니다.")) : !terminal && note("quiet", tr("Closing or deleting requires terminal access.")));
  if (web) chatDetails(app,identity,[close,remove]);
  menuFor = cli ? member : s.id;
  trigger.setAttribute("aria-expanded", "true");
  dialog.addEventListener("close", () => {
    menuFor = null;
    if (actions?.menu === dialog) { menuSize.unobserve(dialog); actions = null; }
    const target = trigger.isConnected ? trigger : sidebarRow(member)?.querySelector('.session-more');
    target?.setAttribute("aria-expanded", "false");
    if (!switcher && target !== trigger && document.activeElement === document.body) target?.focus({ preventScroll: true });
    if (switcher && !switcher.matches(":popover-open") && document.activeElement === document.body) document.querySelector(".switcher")?.focus();
  }, { once: true });
  dialog.setAttribute("closedby", "any");
  actions = { menu: dialog, trigger, side: true, drawerRect, member, cli:!!cli, boot: s?.boot };
  menuSize.observe(dialog);
  placeMenu(actions);
}

let journalVisit;
function rememberList(visit, filter) {
  listFilters.delete(visit);
  if (filter) listFilters.set(visit, filter);
  if (listFilters.size > 32) listFilters.delete(listFilters.keys().next().value);
}

// A run's tabs have separate Back entries. Carry only the opaque visit key along
// that chain. Returning via Project or Escape starts an independent copy.
function followJournal([name, id], sameRun) {
  const detail = name === 'run' || name === 'change';
  const saved = listFilters.get(journalVisit);
  if (!history.state && saved?.journal) {
    if (detail && (sameRun || (here?.[0] === 'project' && saved.href === location.hash))) {
      history.replaceState({ journal: journalVisit }, '');
    } else if (name === 'project' && saved.project === id && ['run', 'change'].includes(here?.[0])) {
      const list = crypto.randomUUID();
      rememberList(list, saved);
      history.replaceState({ list, y: saved.pageY }, '');
    }
  }
  journalVisit = detail ? history.state?.journal : undefined;
}

function make([name, id, tab, owner], intent) {
  if (name === 'cli' && /^p[0-9a-f]{8}$/.test(id) && (tab === 'shell' || cliNames.has(tab)) && isReference(owner)) return nativeSession(id, tab, draw, owner);
  if (name === 'chat' && /^p[0-9a-f]{8}$/.test(id) && cliNames.has(tab)) return appPage(id, tab, owner === 'new' || isReference(owner) ? owner : null);
  if (name === "change" && tab) return change(id, tab, draw, visitSession);
  if (name === "run" && id) return runView(id, tab, draw, undefined, visitSession);
  if (name === "session" && id) return talk(id, draw, intent?.id === id ? intent : null, visitSession);
  if (name === "machine" && id) return machine(id, draw);
  if (["", "inbox", "projects", "jobs"].includes(name) || (name === "project" && id)) {
    const visit = history.state?.list ?? crypto.randomUUID();
    const list = name === "project" ? project.bind(null, id) : { "": overview, inbox, projects, jobs }[name];
    const initial = listFilters.get(visit) ?? (name === "jobs" && id ? { machine: id } : name === "inbox" ? id : undefined);
    return list(draw, initial, filter => {
      if (here[1] && (name === "inbox" || (name === "jobs" && filter.machine !== here[1]))) {
        // A manual choice supersedes the card link. Never put directory names in history.
        history.replaceState({ ...history.state, list: visit }, "", `#/${name}`);
        here = parts();
      } else if (history.state?.list !== visit) history.replaceState({ ...history.state, list: visit }, "");
      if (name === 'project' && filter?.journal) {
        journalVisit = visit;
        filter = { ...filter, project: id, pageY: scrollY };
      }
      rememberList(visit, filter);
    }, visitSession);
  }
  const simple = { machines, usage }[name];
  return simple ? simple(draw) : { title: () => tr("Not found", "페이지 없음"), render: () => [title("There is no such page"), h("a", { href: "#/" }, tr("Go to the overview", "개요로 이동"))] };
}

let kept = false; // text that outlived a login stays through the next one
function route() {
  const intent = requested;
  requested = null;
  if (location.hash === "#/pushed") {
    const from = notices.pushed();
    return void location.replace(from ? to.session(from.id) : "#/");
  }
  quick.close();
  keys.close();
  const code = /^#login=(.+)$/.exec(location.hash);
  kept = Boolean((code || kept) && desk.open && desk.unsaved?.());
  if (!kept) desk.close();
  else if (!code) kept = false;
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
  keepRoom();
  const from = here && `#/${here.map(encodeURIComponent).join("/")}`;
  followJournal(next, same);
  if (!same) view?.close?.();
  view = same ? view : make(next, intent);
  here = next;
  const y = history.state?.y;
  if (view.tab) {
    if (!same) scrollTo(0, 0);
    view.tab(next[2], y);
  }
  draw(true);
  if (same) return;
  // A conversation restores its own entry and offset, not a page pixel in history.
  if (here[0] !== "session" && !view.tab) { scrollTo(0, y ?? 0); back = y > 0 && waiting() ? y : 0; }
  // Back in a list, the row that was opened has the focus again; else the heading.
  const row = from && (view.returnRow?.(from) ?? [...document.querySelectorAll("#main a.row[href]")].find(a => {
    const href = a.getAttribute("href");
    return (from === href || from.startsWith(`${href}/`)) && a.getClientRects().length;
  }));
  (row || document.querySelector("#main h1"))?.focus({ preventScroll: true });
  row?.scrollIntoView({ block: "nearest" });
}

// The parts of a page come one by one. Each has the height of the last time until then, so that nothing below it moves.
const room = () => here?.length === 1 && here[0] !== "session" && `oms-room ${here[0]}`;
function keepRoom() {
  if (!room() || waiting()) return;
  const high = { wide: innerWidth };
  for (const part of document.querySelectorAll("#main section[data-key]")) high[part.dataset.key] = part.offsetHeight;
  try { localStorage.setItem(room(), JSON.stringify(high)); } catch { /* then it moves */ }
}
function giveRoom(main) {
  const empty = room() && main.querySelectorAll("section[data-key]:has(> .loading)");
  if (!empty?.length) return;
  try {
    const high = JSON.parse(localStorage.getItem(room()));
    if (high?.wide === innerWidth) for (const part of empty) part.style.minHeight = `${Number(high[part.dataset.key]) || 0}px`;
  } catch { /* unavailable */ }
}
let noted = 0, delayed = false;
function notePlace() {
  clearTimeout(noted);
  noted = 0;
  history.replaceState({ ...history.state, y: scrollY }, "");
}
// After a reload the page is short until its data is here. Until then, or until somebody moves, it waits.
let back = 0;
function settleBack() {
  if (!back) return;
  scrollTo(0, back);
  if (!waiting()) back = 0;
}
for (const kind of MOVES) addEventListener(kind, () => { back = 0; }, { capture: true, passive: true });
const desk = document.getElementById("desk");
const hold = hash => here && desk.open && !hash.startsWith("#login=") && !desk.dispatchEvent(new Event("cancel", { cancelable: true }));
// Cancel before the browser moves the history pointer. Rebuilding the old hash would erase Forward.
window.navigation?.addEventListener("navigate", e => {
  if (!e.cancelable || !e.hashChange || !desk.open || !desk.oncancel) return;
  const hash = new URL(e.destination.url).hash;
  if (hash.startsWith("#login=")) return;
  if (hold(hash)) { requested = null; e.preventDefault(); }
  else desk.close();
});
// What was opened from the drawer of a phone goes back to the button of the drawer, which has closed.
for (const dialog of [desk, document.getElementById("keys")]) dialog.addEventListener("close", () => {
  if (compact.matches && (document.activeElement === document.body || dialog.contains(document.activeElement)) && !document.querySelector("dialog[open], :popover-open")) document.querySelector(".switcher")?.focus({ preventScroll: true });
});
// Older browsers have already moved. Keep the editor and render the latest hash on close.
desk.addEventListener("close", () => {
  if (!delayed || desk.open) return;
  delayed = false;
  if (here && session === "in") route();
});
addEventListener("scroll", () => {
  clearTimeout(noted);
  noted = delayed || back || here?.[0] === "session" ? 0 : setTimeout(notePlace, 200);
}, { passive: true });
// A row that is opened at once leaves no time for that.
addEventListener("click", () => { if (noted) notePlace(); }, true);
history.scrollRestoration = "manual";
// A press on a push finds this page open, perhaps at that conversation.
navigator.serviceWorker?.addEventListener("message", ({ data }) => {
  const from = data === "pushed" && session === "in" && here && notices.pushed();
  if (from && from.id !== currentSession()) visitSession(from.id);
});
document.addEventListener("visibilitychange", notices.readPushes);
notices.readPushes();
addEventListener("hashchange", () => {
  clearTimeout(noted);
  noted = back = 0;
  delayed = hold(location.hash);
  if (!delayed) route();
});

// ---- Login

// A login empties the storage of every tab, so each holds what is its own until it is done.
const tabs = globalThis.BroadcastChannel && new BroadcastChannel("oms-login");
let held = null;
if (tabs) tabs.onmessage = ({ data: begins }) => {
  if (begins) { held = keepShelf(); return; }
  held?.();
  held = null;
  box.putBack();
  saveIndex();
};

async function login(code) {
  clearBoardPosts();
  clearChecks();
  creation.close();
  creation = new Opening("sidebar", draw);
  session = "asking";
  trouble = null;
  draw();
  try {
    const [chosen, level, put, shelve] = [theme(), notices.level(), notices.seen(), keepShelf()];
    tabs?.postMessage(true);
    if (tabs) await new Promise((done) => setTimeout(done, 50)); // they hear it before the server does
    // The browser may empty its cache before it hands over the answer. Given up, the code is used and no login there.
    await post("/login", { code: code.trim() }, {}, LONG);
    // The login clears what the browser kept.
    setTheme(chosen);
    notices.keep(level);
    notices.putBack(put);
    keepCollapsedProjects();
    box.putBack();
    shelve();
    saveIndex();
    tabs?.postMessage(false);
    appearance();
    saveSide();
    keepPanel();
    session = "in";
    applySide();
  } catch (e) {
    trouble = e.kind === "wrong_code" ? tr("the code is wrong, used or too old", "코드가 틀렸거나 이미 썼거나 만료되었습니다") : e.message;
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
    if (e.status !== 401) { said.textContent = tr(`Could not log out: ${e.message}.`, `로그아웃하지 못했습니다: ${e.message}`); return; }
  }
  box.drop();
  leave();
  clearIndex();
  forgetShelf();
  notices.pushed(null);
  clearSplits();
  navigator.serviceWorker?.getRegistration("/").then(async (r) => (await r?.pushManager?.getSubscription())?.unsubscribe()).catch(() => alert(tr("Could not turn off browser push. Check site permissions.")));
}

/// `ended`: the login ran out. Text that is not saved stays in sight then, so that it can be copied.
function leave(ended) {
  clearBoardPosts();
  delayed = false;
  quick.close();
  keys.close();
  const stays = ended && desk.open && desk.unsaved?.();
  if (!stays) desk.close();
  stopDrag(false);
  if (session === "out") return;
  if (stays) desk.querySelector(".desk-title").after(note("warn", tr("The login ended. Copy your text before you close this.", "로그인이 만료되었습니다. 닫기 전에 내용을 복사하세요.")));
  session = "out";
  clearChecks();
  creation.close();
  applySide();
  want(null);
  view?.close?.();
  recent = [];
  journalVisit = undefined;
  listFilters.clear();
  clearReading(); // Closing a conversation may have saved a reading position.
  view = null;
  here = null;
  forget();
  draw();
}

const door = () => h("main.door", { id: "main" },
  h("h1", { tabindex: "-1" }, "OMS"),
  h("p.quiet", null, tr("Your projects, agents and machines.", "프로젝트, 에이전트, 머신을 한곳에서 봅니다.")),
  session === "asking" ? h("p.note.quiet", { role: "status" }, tr("Logging in\u2026", "로그인 중\u2026")) : [
    h("form", { onsubmit: (e) => { e.preventDefault(); login(e.target.elements.code.value); } },
      h("label", { for: "code" }, tr("Login code", "로그인 코드")),
      h("input", { id: "code", name: "code", required: true, maxlength: 40, autocomplete: "one-time-code", autocapitalize: "characters", spellcheck: "false" }),
      h("button.main", { type: "submit" }, tr("Log in", "로그인"))),
    trouble && note("bad", tr("Could not log in: ", "로그인하지 못했습니다: "), trouble, "."),
    h("p.quiet", null, tr("Run ", "OMS를 실행하는 컴퓨터에서 "), h("code", null, "oms web link"), tr(" on the computer that runs OMS. It prints a code that works once, for 10 minutes.", "를 실행하세요. 10분 동안 한 번만 쓸 수 있는 코드가 나옵니다.")),
  ]);

// ---- Drawing

function connection() {
  if (net.lost) return mark("cross", tr("Connection lost", "연결 끊김"));
  if (stream.state === "open") return mark("disc", tr("Live", "실시간"));
  if (stream.state === "closed") return mark("ring", tr("No live updates", "실시간 갱신 안 됨"));
  return mark("ring", tr("Connecting", "연결 중"));
}

const bars = [...document.querySelectorAll("meta[name=theme-color]")].map((bar) => [bar, bar.media.includes("dark") ? "dark" : "light", bar.content]);
const theme = () => { try { return localStorage.getItem("oms-theme") || "system"; } catch { return "system"; } };
function setTheme(name) {
  try { localStorage.setItem("oms-theme", name); } catch { /* it then lasts until the page is closed */ }
  document.documentElement.dataset.theme = name;
  // The bar of the phone above the page follows the device, unless a theme was chosen here.
  for (const [bar, own] of bars) bar.content = bars.find(([, kind]) => kind === (name === "system" ? own : name))[2];
}

// Sizes of words, kept in this browser. Who draws the terminal hears the event and fits it anew.
/// A conversation with Pi or with an app has the window for itself.
const talks = () => here[0] === "session" || (here[0] === "chat" && cliNames.has(here[2]));
const SIZES = [["chat", "Chat text"], ["panel", "Panel text"], ["terminal", "Terminal text"]];
for (const [key] of SIZES) restoreSize(key);
// What stands in the settings beside the choices for reading.
settingsFrom((again) => {
  const away = (label, glyph, run) => h("button", { type: "button", onclick: () => { document.getElementById("desk").close(); run(); } }, icon(glyph), h("span", null, label));
  const quiet = notices.none();
  // The one it is on for leads, then the last that were read here.
  const push = notices.pushed(), on = (s) => s.id === push?.id && s.boot === push.boot, mark = h("small.quiet", null, tr("On", "켜짐"));
  const turn = (s) => on(s) ? -1 : (recent.indexOf(s.id) + 1 || 99);
  const phone = quiet && notices.canPush() && use("/overview").data?.terminal === true
    && (use("/sessions").data?.sessions ?? []).filter((s) => s.boot && !s.twice).sort((a, b) => turn(a) - turn(b));
  if (phone && phone.some(on)) notices.checkPushed(() => mark.remove());
  return {
    look: h("div", { "data-pref": "theme" }, h("span", null, tr("Theme")), choice(tr("Theme"), [["system", tr("Auto")], ["light", tr("Light")], ["dark", tr("Dark")]], theme(), (t) => { setTheme(t); again('[data-pref=theme] [aria-pressed=true]'); })),
    sizes: SIZES.map(([key, text]) => h("label", null, h("span", null, tr(text)), textSize(key, tr(text), draw))),
    notices: phone?.length ? [h("p.quiet.no-notices", { tabindex: "-1" }, tr("Tell this phone when Pi finishes or asks. One conversation at a time.", "Pi가 끝나거나 물으면 이 휴대폰에 알립니다. 한 번에 대화 하나만 켤 수 있습니다."),
        phone.length > 5 && tr(" Others have it in their Conversation tools.", " 여기 없는 대화는 그 대화의 도구에서 켭니다.")),
      ...phone.slice(0, 5).map((s) => h("button", { type: "button", onclick: () => mobilePush(s) }, icon("bell"), h("span", null, s.name || `PID ${s.pid}`), on(s) && mark))]
      : quiet ? h("p.quiet.no-notices", { tabindex: "-1" }, quiet) : notices.setting(() => { draw(); again('.notice-level'); }),
    more: [away(tr("Saved conversations"), "file", archive), away(tr("Keys"), "terminal", help)],
    leave: away(tr("Log out"), "power", logout),
  };
});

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

/// A sheet on a phone goes with the finger that draws its head down. What it holds unsaved is asked about, as at its button.
const rises = matchMedia("(max-width: 700px) and (min-height: 481px)");
addEventListener("pointerdown", (e) => {
  const sheet = rises.matches && e.isPrimary && e.button === 0 && !e.target.closest?.("button, input, select, a") && e.target.closest?.(":is(#desk, #keys) > .desk-title")?.parentElement;
  if (!sheet || sheet.querySelector(":scope > .session-options")) return;
  const over = new AbortController(), { clientY: from, timeStamp: since, pointerId } = e;
  let by = 0;
  const on = (kind, act) => addEventListener(kind, (e) => { if (e.pointerId === pointerId) act(e); }, { signal: over.signal });
  on("pointermove", (e) => {
    by = Math.max(0, e.clientY - from);
    sheet.style.transition = "none";
    sheet.style.translate = `0 ${by}px`;
  });
  const end = (e) => {
    over.abort();
    sheet.style.transition = sheet.style.translate = "";
    if (e.type === "pointerup" && (by > 120 || (by > 30 && by / (e.timeStamp - since) > .5))
      && sheet.dispatchEvent(new Event("cancel", { cancelable: true }))) sheet.close();
  };
  on("pointerup", end);
  on("pointercancel", end);
});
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
  said.textContent = tr("Navigation width reset.", "메뉴 너비를 초기화했습니다.");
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
  h("button.side-computer", { type: "button", popovertarget: id, "aria-current": current ? "page" : null, title: tr(about) }, icon(drawing), h("span", null, tr(name))),
  h("div.computer", { id, popover: "auto", role: "dialog", "aria-label": tr(about), "data-key": id },
    h("button.sheet-close", { type: "button", "aria-label": tr("Close"), onclick: (e) => e.currentTarget.parentElement.hidePopover() }, icon("close")), (leaving.has(id) || document.querySelector(`#${id}:popover-open`)) && content()),
];

const hasDraft = (id) => last("/overview")?.read_only === false && box.hasDraft(id);

function currentSession() {
  return here[0] === "session" ? view.splitSelection?.()?.id ?? here[1] : null;
}

function rememberSession(active) {
  if (active && active !== recent[0]) recent = [active, ...recent.filter(id => id !== active)].slice(0, 20);
}

let dragging, joining;
/// The conversation of Pi that an app can stand beside: the one that is read, or else the last one of its project.
function hostFor(app) {
  if (app.terminal || app.shell || !app.reference) return;
  const rows = (last('/sessions')?.sessions ?? []).filter(s => s.project_id === app.project && s.boot && !s.twice);
  return [currentSession(), ...recent].map(id => rows.find(s => s.id === id)).find(Boolean) ?? rows[0];
}
// The conversation may not be on the page yet; each draw tries again for a while.
function attachApp(s, app) {
  if (!canJoin(s, app)) return alert(tr('Sessions changed. Try again.', '세션이 변경되었습니다. 다시 시도하세요.'));
  joining = { s, app, until: Date.now() + 15000 };
  if (here[0] === "session" && (here[1] === s.id || view.companion?.(s.id))) draw(true);
  else visitSession(s.id);
}
function clearSessionDrag() {
  dragging?.target?.removeAttribute('data-join');
  dragging?.clear?.();
  dragging = null;
}
// Only a drag begun in this sidebar can change a layout. Don't expose a URL,
// session title or draft to an editor or a different browser window.
function canJoin(s, app) {
  return !net.lost && !use('/sessions').error && use('/overview').data?.terminal && s?.boot &&
    s.project_id === app.project && sameSession(s, last('/sessions')?.sessions) && apps().includes(app);
}
const splitType = 'application/x-oms-split';
function hoverJoin(e, target) {
  e.preventDefault(); e.dataTransfer.dropEffect = 'move';
  if (dragging.target !== target) dragging.target?.removeAttribute('data-join');
  dragging.target = target;
  target.setAttribute('data-join', '');
}
function sessionDrag(s, app) {
  const kind = splitType;
  const accepts = e => dragging && e.dataTransfer?.types.includes(kind) && (app ? dragging.source?.project_id === app.project
    : dragging.app ? dragging.app.project === s.project_id : dragging.source.id !== s.id);
  return {
    draggable: 'true',
    ondragstart(e) {
      clearSessionDrag();
      const sessions = last('/sessions')?.sessions;
      if (app ? !apps().includes(app) : !sameSession(s, sessions)) return e.preventDefault();
      dragging = app ? {app, sessions} : { source: s, sessions, clear: detachTarget(s, kind, () => {
        if (dragging?.source !== s) return;
        clearSessionDrag();
        if (!sameSession(s, last('/sessions')?.sessions) || net.lost || use('/sessions').error) return;
        if (!view.detachChat?.(s)) { detachSaved(s); draw(true); }
      }) };
      e.dataTransfer.clearData(); e.dataTransfer.setData(kind, 'join'); e.dataTransfer.effectAllowed = 'move';
    },
    ondragover(e) {
      if (!accepts(e)) return;
      hoverJoin(e, e.currentTarget);
    },
    ondragleave(e) { if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.removeAttribute('data-join'); },
    ondragend: clearSessionDrag,
    ondrop(e) {
      if (!accepts(e)) return;
      e.preventDefault(); e.stopPropagation();
      const { source, sessions, app: dragged } = dragging;
      clearSessionDrag();
      if (app) return attachApp(source, app);
      if (dragged) return attachApp(sameSession(s, sessions), dragged);
      const latest = last('/sessions')?.sessions ?? [];
      const from = sameSession(source, latest), toRow = sameSession(s, latest);
      if (!from || !toRow || !sameSession(s, sessions) || net.lost || use('/sessions').error)
        return alert(tr('Sessions changed. Try again.', '세션이 변경되었습니다. 다시 시도하세요.'));
      const route = joinSessions(from, toRow, latest, currentSession(), view.splitChat);
      if (route) location.hash = to.session(route);
    },
  };
}

// A sidebar app can also land directly on the Pi pane, including its editor.
for (const type of ['dragover', 'drop']) document.addEventListener(type, e => {
  if (!dragging?.app || here[0] !== 'session' || !e.dataTransfer?.types.includes(splitType)) return;
  const target = e.target.closest?.('#main .talk');
  if (!target) { dragging.target?.removeAttribute('data-join'); return; }
  const key = target.closest('.split-pane')?.dataset.session ?? here[1];
  const s = dragging.sessions?.find(row => row.id === key);
  if (!canJoin(s, dragging.app)) return;
  e.stopPropagation();
  hoverJoin(e, target);
  if (type === 'drop') {
    const {app} = dragging;
    clearSessionDrag();
    attachApp(s, app);
  }
}, true);

function visitSession(id) {
  // Two quick switches can finish before the next sidebar frame.
  rememberSession(currentSession());
  if (view.jumpToPeer?.(id)) return;
  const sessions = last("/sessions")?.sessions ?? [];
  for (const group of splitLayouts(sessions)) {
    const target = group.rows.find(s => s?.id === id);
    const primary = target && group.select(target);
    if (!primary) continue;
    if (here[0] === "session" && here[1] === primary.id) view.resumeSplit();
    else location.hash = to.session(primary.id);
    return;
  }
  location.hash = to.session(id);
}

function jump() {
  if (session !== "in" || quick.open) return;
  document.querySelector("#switcher:popover-open")?.hidePopover();
  const resource = use("/sessions");
  const sessions = resource.data?.sessions;
  const commands = (view?.activeChat?.() ?? view)?.quickCommands?.() ?? [];
  const counts = last("/overview")?.counts;
  const unseen = notices.seen();
  const failure = item => item.run && broke(item) && !unseen.has(notices.aside(item));
  if (counts?.failed || counts?.commands_failed || last("/inbox")?.items.some(failure) || last("/overview")?.inbox_total) commands.push(["inbox", tr("Next failure", "다음 실패"), async () => {
    const origin = view;
    try {
      const { items } = await get("/inbox");
      if (session !== "in" || view !== origin) return;
      const runs = [...new Set(items.filter(failure).map(item => item.run))];
      location.hash = runs.length ? to.run(runs[(runs.indexOf(here[1]) + 1) % runs.length]) : "#/inbox";
    } catch { if (view === origin && session === "in") location.hash = "#/inbox"; }
  }, tr("Inbox · latest failures", "받은 편지함 · 최근 실패")]);
  const drafts = last('/overview')?.read_only === false && box.draftShelf(sessions);
  quickSwitch(quick, LINKS, last("/overview")?.projects, sessions, hasDraft, {
    shelf: drafts.count && { extra: drafts.extra, detail: tr(`Saved in this tab · ${drafts.count}`, `이 탭에 보관 중 · ${drafts.count}건`),
      run: () => {
        if (last('/overview')?.read_only === false) box.manageDrafts(draw, tr('Drafts and receipts in this tab.', '이 탭에 보관된 초안과 전송 기록입니다.'), visitSession);
      } },
    recent, current: currentSession(), visitSession, latest: () => last('/sessions')?.sessions, available: !!sessions, stale: !!resource.error || !!net.lost,
    commands,
  });
}

function frame() {
  const over = use("/overview").data;
  const selected = view.splitSelection?.();
  const active = currentSession();
  rememberSession(active);
  const menu = over?.read_only === false ? { open: sessionMenu, id: menuFor, split: !compact.matches && view.splitChat, drag: !compact.matches && sessionDrag } : null;
  const sessions = use("/sessions").data?.sessions ?? [];
  const taken = new Set(), panes = new Set(), sharedIds = new Set(), nested = new Map(), shared = [];
  const activeRows = [], groupedApps = new Set();
  function appMenu(app, trigger, label) {
    sessionMenu(null, label, trigger, remove => endApp(app, () => {
      if (location.hash === to.chat(app.project, app.program, app.reference)) location.hash = to.project(app.project);
      draw(true);
    }, remove), app);
  }
  appMenu.id = menuFor;
  appMenu.drag = !compact.matches && (app => sessionDrag(null, app));
  const group = view.splitGroup?.(over?.projects, (s, active, pane) => {
    taken.add(s.id);
    activeRows.push(s);
    const live = sessions.find((r) => !r.twice && r.id === s.id && r.boot === s.boot && r.project_id === s.project_id && r.directory === s.directory);
    if (live) panes.add(live);
    return sessionItem(live ?? s, null, active, false, pane.draft || (!view.companion(s.id) && hasDraft(s.id)), live && menu, pane);
  }, app => groupedApps.add(app.reference), appMenu);
  const place = (box, owners, rows) => {
    const id = owners[0];
    if (id && owners.every(owner => owner === id) && over?.projects?.some((p) => p.id === id)) {
      if (!nested.has(id)) nested.set(id, []);
      nested.get(id).push(box);
    } else {
      shared.push(box);
      for (const row of rows) if (row) sharedIds.add(row.id);
    }
  };
  if (group) place(group, activeRows.map(s => s.project_id), activeRows);
  const resume = (primary) => {
    if (here[0] === "session" && here[1] === primary.id) view.resumeSplit();
    else location.hash = to.session(primary.id);
  };
  const savedItem = (s, pane) => sessionItem(s, null, here[0] === "session" && here[1] === s.id, false, hasDraft(s.id), menu, pane);
  const include = app => {
    if (groupedApps.has(app.reference)) return false;
    groupedApps.add(app.reference); return true;
  };
  for (const { box, rows, owners } of savedGroups(sessions, over?.projects, taken, resume, draw, savedItem, savedChatTools, include, appMenu)) {
    for (const s of rows) if (s) panes.add(s);
    place(box, owners, rows);
  }
  const projects = sidebar(over?.projects, selected ? selected.project_id : inside(), ['session', 'chat', 'cli'].includes(here[0]), selected?.id ?? (here[0] === "session" ? here[1] : null),
    { start: addSession, programs: apps().filter(a => !groupedApps.has(a.reference)), appMenu, busy: creation.busy, hasDraft, sessionMenu: menu, nested, panes, sharedIds, jump, redraw: () => draw(true) });
  projects.id = "switcher";
  projects.prepend(...shared);
  if (compact.matches) {
    projects.setAttribute("popover", "auto");
    projects.setAttribute("role", "dialog");
    projects.setAttribute("aria-label", tr("Projects and sessions", "프로젝트와 세션"));
  }
  const on = `#/${here.slice(0, 1).join("")}`;
  const collapsed = !compact.matches && side.collapsed;
  const liveDot = !net.lost && stream.state === "open" && !(compact.matches && talks());
  const [minW, maxW] = sideBounds();
  // Machines and Usage live in the resource popovers, but remain jump and key targets. Beside a
  // conversation a phone has no room for these, so the drawer has them.
  const whole = compact.matches && talks();
  const links = (what, attrs) => h(what, attrs, LINKS.filter(([href]) => href !== "#/machines" && href !== "#/usage").map(([href, text]) =>
    h("a", {
      href,
      "aria-current": href === on ? 'page' : href === `${on}s` ? 'location' : null,
      title: collapsed ? tr(text) : null,
      "aria-label": collapsed ? (text === "Inbox" && over?.inbox_total ? `${tr(text)}, ${over.inbox_total}` : tr(text)) : null,
    }, icon(text === "Overview" ? "home" : text.toLowerCase()), h("span", null, tr(text)),
      text === "Inbox" && over?.inbox_total ? h("span.badge.num", { "aria-label": tr(`${over.inbox_total} waiting`, `결정 필요 ${over.inbox_total}건`) }, over.inbox_total) : null)));
  // How full this computer, the clusters and the plans are: each by its name, as a symbol alone says none of it.
  // Their popovers stand outside the drawer of a phone, which hides all that is in it once it closes.
  const status = [
    panel("computer", "Computer", "Computer resources", "machines", () => resources(inside())),
    panel("clusters", "Clusters", "Clusters", "clusters", () => clusters(draw), ["machine", "machines"].includes(here[0])),
    panel("plans", "Plans", "Plans", "plans", remaining, here[0] === "usage")];
  const gauges = h("div.gauges", { "data-key": "gauges", role: "group", "aria-label": tr("Status", "상태") }, status.map(([button]) => button));
  const settings = h("button.settings", { type: "button", "data-key": "settings", "aria-haspopup": "dialog", "aria-keyshortcuts": "Control+, Meta+,", title: `${tr("Settings")} · Ctrl/⌘ ,`,
    "aria-label": tr("Settings"), onclick: () => preferences(draw) }, icon("adjust"), h("span", null, tr("Settings")));
  if (compact.matches) { projects.prepend(gauges); projects.append(settings); }
  if (whole) projects.prepend(links("div.pages"));
  // A phone has no list of projects beside the page, and its browser may have no buttons either.
  const up = compact.matches && !whole && session === "in" && (view.up?.() ?? (["machines", "usage"].includes(here[0]) ? "#/" : null));
  const upper = up && (up.startsWith("#/project/") ? over?.projects?.find((p) => to.project(p.id) === up)?.name ?? tr("Project", "프로젝트")
    : tr(LINKS.find(([href]) => href === up)?.[1] ?? "Overview"));
  const find = h("button.quick-open", { type: "button", onclick: jump, title: `${tr("Quick switch")} · Ctrl/⌘ K`, "aria-label": tr("Quick switch"), "aria-keyshortcuts": "Control+k Meta+k" },
    icon("search"), !collapsed && h("span", null, tr("Quick switch")), !collapsed && !compact.matches && h("kbd", null, /^Mac/.test(navigator.platform) ? "⌘K" : "Ctrl K"));
  if (compact.matches) projects.prepend(find);
  return [
    h("div.side", { id: "side-nav" },
      h("div.head", null,
        h("button.switcher", { type: "button", popovertarget: "switcher", "aria-label": tr("Projects and sessions", "프로젝트와 세션") }, icon("sessions")),
        up ? h("a.back", { href: up, "data-key": "up" }, icon("down"), h("span", null, upper)) : h("a.brand", { href: "#/", "data-key": "brand" }, "OMS", liveDot && h("i.shape.disc.good", { title: tr("Live", "실시간"), "aria-hidden": "true" })),
        compact.matches && !whole && h("button.mobile-switch", { type: "button", onclick: jump, title: tr("Quick switch"), "aria-label": tr("Quick switch") }, icon("search")),
        h("button.side-toggle", {
          type: "button",
          "data-key": "side-toggle",
          hidden: compact.matches,
          "aria-expanded": String(!side.collapsed),
          "aria-controls": "side-nav",
          "aria-label": side.collapsed ? tr("Expand navigation", "메뉴 펼치기") : tr("Collapse navigation", "메뉴 접기"),
          title: side.collapsed ? tr("Expand navigation", "메뉴 펼치기") : tr("Collapse navigation", "메뉴 접기"),
          onclick: toggleSide,
        }, icon(side.collapsed ? "panelOpen" : "panelClose")),
        (net.lost || stream.state !== "open") && h("div.link", null, connection(), !net.lost && stream.state === "closed" && h("span.quiet", null, tr("asked for once a minute", "1분마다 확인")))),
      !compact.matches && find,
      links("nav.links", { "aria-label": tr("Main", "주 메뉴") }),
      !compact.matches && [gauges, projects, settings],
      compact.matches && projects,
      status.map(([, popover]) => popover),
      h("div.side-resize", {
        "data-key": "side-resize",
        role: "separator",
        "aria-orientation": "vertical",
        "aria-label": tr("Resize navigation", "메뉴 너비 조절"),
        "aria-controls": "side-nav",
        "aria-valuemin": String(minW),
        "aria-valuemax": String(maxW),
        "aria-valuenow": String(currentSideWidth()),
        tabindex: "0",
        title: tr("Drag to resize, double-click to reset", "드래그로 조절 · 더블클릭으로 초기화"),
        hidden: compact.matches || side.collapsed,
        onkeydown: onResizeKey,
      })),
    // Its place stays, or what follows would be drawn anew and a field in it lose the focus.
    // Its seconds go on, so it is no alert: `say` tells it aloud, once.
    h("main", { id: "main" }, h("div", { "data-key": "lost", class: net.lost && here[0] === "session" && !selected ? "told" : null }, net.lost && h("p.note.bad", null,
      h("span", null, tr(`No connection for ${span(Date.now() / 1000 - net.lost)}. Showing saved data.`, `연결 끊김 ${span(Date.now() / 1000 - net.lost)} · 이전 정보입니다.`)),
      tool(tr("Refresh status", "상태 확인"), () => refresh("/overview")))),
      h("div.side-open", { "data-key": "side-open" }, (creation.busy || creation.said) && [creation.told({}, "open"),
        creation.said && h("button", { type: "button", onclick: () => { creation.said = null; draw(); } }, tr("Dismiss"))]),
      view.render()),
  ];
}

// Move only the navigation scroller, once per selection or explicit open. A user may
// be looking for a different chat while the current session continues to stream.
let revealed = null;
function revealSelection() {
  const nav = document.getElementById("switcher");
  const id = currentSession();
  if (!id || !nav || (compact.matches ? !nav.matches(":popover-open") : side.collapsed)) {
    revealed = null;
    return;
  }
  if (id === revealed) return;
  const row = nav.querySelector('.proj-session[aria-current="page"]') ?? nav.querySelector('.here.is-collapsed > .proj-link');
  if (!row) return;
  const box = nav.getBoundingClientRect();
  if (!box.height) return;
  revealed = id;
  const header = nav.querySelector(".projs-head");
  const inset = compact.matches ? parseFloat(getComputedStyle(nav).scrollPaddingTop) :
    header && (header.compareDocumentPosition(row) & Node.DOCUMENT_POSITION_FOLLOWING) ? header.offsetHeight : 0;
  const bounds = row.getBoundingClientRect();
  const top = box.top + inset + 4, bottom = box.bottom - 8;
  if (bounds.top < top) nav.scrollTop += bounds.top - top;
  else if (bounds.bottom > bottom) nav.scrollTop += bounds.bottom - bottom;
}

let due = 0;
// What is under a mouse or finger stays there until it is let go, or the press would miss it.
let still = 0;
for (const [name, wait] of [["pointerdown", 800], ["pointerup", 40], ["pointercancel", 0], ["click", 0], ["dragstart", 0], ["change", 0]])
  // A field that was typed in changes as the press takes the focus from it: that ends no press.
  document.addEventListener(name, (e) => { if (name !== "change" || e.target.matches("select")) still = Date.now() + wait; }, true);
function whenStill() {
  if (Date.now() < still) due = setTimeout(whenStill, 20);
  else draw(true);
}
/// Many changes in a row are one draw. `at once` is for a new page.
function draw(at, resize) {
  if (at !== true) {
    due ||= setTimeout(whenStill, 16);
    return;
  }
  clearTimeout(due);
  due = 0;
  if (session === "asking" || session === "out") {
    stopDrag(false);
    applySide();
    revealed = null;
    const had = document.getElementById("code");
    morph(root, h("div", { id: "app" }, door()));
    if (!had) document.getElementById("code")?.focus();
    document.title = tr("OMS login", "OMS 로그인");
    return;
  }
  if (!view) return;
  const focus = document.activeElement;
  const chat = focus?.closest?.('.with-splits .talk');
  const member = focus?.closest?.('#switcher li[data-key]')?.dataset.key;
  const listed = focus?.closest?.(".projs div[data-key]")?.dataset.key;
  begin();
  // The address says what is there: a view may not draw over another one.
  const next = h('div.in', { id: 'app', 'data-page': [talks() ? 'session' : here[0], here[1]].join(' ').trim(), 'data-side': !compact.matches && side.collapsed ? 'collapsed' : null }, frame());
  // Each conversation has captured its reading position. Reflow before restoring it.
  resize?.();
  morph(root, next);
  const main = document.getElementById("main");
  giveRoom(main);
  formulas(main, draw, view.eye?.());
  view.drawn?.(main, focus);
  revealSelection();
  if (joining) queueMicrotask(() => {
    if (!joining) return;
    const pending = joining, {s, app, until} = pending;
    joining = null;
    if (Date.now() < until && canJoin(s, app) && !view.openApp?.(s.id, app)) joining = pending;
  });
  positionMenus();
  // A project of the sidebar that was put away, or taken out again, is another node now.
  const detached = !focus.isConnected && document.activeElement === document.body;
  const row = detached && sidebarRow(member);
  const control = row && row.querySelector(focus.matches('.session-more') ? '.session-more' : focus.matches('.session-split') ? '.session-split' : '.proj-session');
  const again = control || (row && row.querySelector('.proj-session')) || listed && detached && [...root.querySelectorAll(".projs div[data-key]")].find((row) => row.dataset.key === listed)?.querySelector(
    focus.matches(".proj-add") ? ".proj-add" : focus.matches(".proj-toggle") ? ".proj-toggle" : "a");
  // The card of an agent is another node once its run is in another stage.
  const card = detached && focus.closest('li[data-key^="card "]')?.dataset.key;
  if (card) [...(chat?.isConnected ? chat : root).querySelectorAll(".swarm li")].find((li) => li.dataset.key === card)
    ?.querySelector(focus.matches("button") ? "button" : "a")?.focus({ preventScroll: true });
  if (again) {
    for (let fold = again.closest('details'); fold; fold = fold.parentElement.closest('details')) fold.open = true;
    const target = row && !again.offsetWidth ? row.querySelector('.proj-session') : again;
    target?.focus({ preventScroll: true });
  }
  // A pending send can disable its button one frame before removing it. Browsers
  // may defer the blur until after this draw, losing the pane that owned focus.
  if (chat?.isConnected && focus.disabled && (document.activeElement === focus || document.activeElement === document.body))
    chat.querySelector('h1')?.focus({ preventScroll: true });
  else if (focus !== document.activeElement && document.activeElement === document.body)
    (focus.isConnected ? focus : chat?.isConnected ? chat.querySelector('h1') : document.querySelector("#main h1"))?.focus({ preventScroll: true });
  const waits = use("/overview").data?.inbox_total;
  if (notices.on()) use("/inbox"); // for as long as it is asked for, events refresh it
  settle();
  settleBack();
  watch(); // what a view watches can depend on what it has read
  document.title = `${waits ? `(${waits}) ` : ""}${clean(view.title())} - OMS`;
  say();
}

let spoken = "";
/// Said aloud only when it changes, without the seconds.
function say() {
  const text = net.lost ? tr("Connection lost. The page keeps what it had.", "연결이 끊겼습니다. 화면 내용은 그대로 둡니다.") : stream.state === "open" ? tr("Live updates are on.", "실시간 갱신 중입니다.") : stream.state === "closed" ? tr("No live updates.", "실시간 갱신이 꺼졌습니다.") : "";
  if (!text || text === spoken) return;
  if (spoken || net.lost) said.textContent = text;
  spoken = text;
}

// Native light dismissal and Escape leave the terminal and its selection alone.
document.addEventListener("toggle", (e) => {
  if (PANELS.includes(e.target.id)) {
    if (e.newState === "closed") whenGone(e.target, () => { leaving.delete(e.target.id); draw(); }); else draw();
    // The browser gives the focus back only after the first of the popovers that lie over each other.
    if (e.newState === "closed" && (document.activeElement === document.body || e.target.contains(document.activeElement))) document.querySelector(`#switcher:popover-open [popovertarget=${e.target.id}]`)?.focus();
  }
  const menu = e.target;
  if (menu.matches('.about-info[open]') && menu.closest(':popover-open')) {
    menu.closest('.about').scrollTop = Math.max(0, menu.offsetTop - 6);
  }
  if (menu.matches('.about[popover], .model-picker, .delivery-options, .shell-menu, #computer, #clusters, #plans')) {
    if (e.newState === 'open' || floating?.menu === menu) {
      if (floating) menuSize.unobserve(floating.menu);
      floating = null;
    }
    if (e.newState === 'open' && menu.matches(':popover-open')) {
      const chat = menu.closest('.talk');
      let trigger = e.source ?? (chat ? chat.querySelector(menu.matches('.model-picker') ? '.model-pick' : `[popovertarget="${CSS.escape(menu.id)}"]`) : document.querySelector(`[popovertarget="${menu.id}"]`));
      if (!chat && !trigger?.offsetWidth) trigger = document.querySelector('.switcher');
      if (trigger) {
        floating = { menu, trigger };
        const info = menu.querySelector('.about-info');
        menuSize.observe(menu);
        placeMenu(floating);
        if (info) {
          menu.scrollTop = info.open ? Math.max(0, info.offsetTop - 6) : 0;
          // Slash commands have no popover invoker. CTX opens directly at the disclosure.
          if (!menu.contains(document.activeElement) && (info.open || !e.source))
            menu.querySelector(info.open ? '.about-info > summary' : 'a[href], button:enabled')?.focus({ preventScroll: true });
        }
      }
    }
  }
  if (e.target.id === "switcher" && e.newState === "open" && e.target.matches(":popover-open")) {
    if (!e.target.contains(document.activeElement)) e.target.querySelector(".quick-open")?.focus({ preventScroll: true });
    revealed = null;
    revealSelection();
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
    if (name === "apps") return void refresh("/overview");
    if (name !== "state") view?.event?.(name, e);
  }
  draw();
});
document.addEventListener("visibilitychange", () => {
  // What sends no event may have changed while the stream was open for notices alone.
  if (seen() && stream.state === "open") refreshShown();
  watch();
});
// A number drawn beside its text is copied as a line of its own. The browser copies; only the drawing is another meanwhile.
document.addEventListener("copy", () => {
  const lists = [...document.querySelectorAll(".items")].filter((list) => getSelection().containsNode(list, true));
  const spaces = lists.flatMap((list) => [...list.querySelectorAll(":scope > .item > .dot")].map((dot) => dot.appendChild(document.createTextNode(" "))));
  for (const list of lists) list.classList.add("copied");
  setTimeout(() => {
    for (const list of lists) list.classList.remove("copied");
    for (const space of spaces) space.remove();
  });
}, true);
let tabbed = false;
for (const kind of ["keydown", "pointerdown"]) addEventListener(kind, (e) => { tabbed = e.key === "Tab"; }, true);
document.addEventListener("focusin", (e) => {
  // None that lies over the page hide what Tab went on to. A press beside it closes it anyway.
  const from = e.relatedTarget, left = from?.closest?.("[popover]:popover-open") ?? from?.popoverTargetElement;
  const inner = e.target.closest("[popover]:popover-open")?.id; // hiding the drawer hides what was opened from it too
  if (left?.matches(":popover-open") && !left.contains(e.target) && e.target.matches(":focus-visible") && !(inner && left.querySelector(`[popovertarget="${CSS.escape(inner)}"]`))) left.hidePopover();
  // A long draft and the jump buttons floating above it can cover a focused entry.
  const box = e.target.matches(".entries :focus-visible") && e.target.closest(".talk")?.querySelector(".box");
  if (box && e.target.getBoundingClientRect().bottom > (box.querySelector(".reading-jumps:not(:empty)") ?? box).getBoundingClientRect().top) e.target.scrollIntoView({ block: "start" });
  // Firefox leaves what Tab reaches where it is when a part of it shows.
  if (tabbed && e.target.matches("a, button, summary, select, input")) requestAnimationFrame(() => { if (document.activeElement === e.target) e.target.scrollIntoView({ block: "nearest" }); });
  tabbed = false; // a later focus, as after a redraw, must not pull the page back
});
// A button of a window goes off while it works, or is drawn anew, and drops the focus. Who pressed it by
// keys finds it there again. Not in a list: the next press would be for another row.
let refind;
document.addEventListener("click", ({ target }) => {
  const button = target.closest?.("dialog button"), dialog = button?.closest("dialog");
  refind?.disconnect();
  if (!button?.matches(":focus-visible")) return;
  refind = new MutationObserver(() => {
    if (!dialog.open || ![button, document.body].includes(document.activeElement)) return refind.disconnect();
    if (document.activeElement === button) return;
    const same = button.isConnected ? [button] : [...dialog.querySelectorAll("button")].filter((b) => b.textContent === button.textContent && b.ariaLabel === button.ariaLabel);
    if (same.length === 1) same[0].focus({ preventScroll: true });
  });
  refind.observe(dialog, { subtree: true, childList: true, attributeFilter: ["disabled"] });
}, true);
// Held down, the key would press it again each time.
document.addEventListener("keydown", (e) => { if (e.repeat && e.key === "Enter" && e.target.closest?.("button")) e.preventDefault(); });
// Split links may change the hash in their own handler. Remember the departing visit first.
document.addEventListener("click", e => {
  if (!view?.depart || e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
  const link = e.target.closest("#main a[href]");
  if (link) view.depart(link);
}, true);
document.addEventListener("click", (e) => {
  const link = e.target.closest("a[href]");
  if (link && link.hash === location.hash && !e.defaultPrevented && !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey)
    link.closest("#switcher:popover-open, .computer:popover-open")?.hidePopover();
});
addEventListener("pagehide", () => { keepRoom(); stopDrag(false); want(null); });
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
  // The 5s clock below already refreshes sessions. A second tick queues a replay.
  refreshShown((path) => path !== '/sessions' && !path.endsWith('/patch'));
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

function help() {
  if (keys.open) return;
  const group = (title, rows) => [h("h3", null, title), h("dl.keys", null, rows.map(([key, label, ko]) =>
    h("div", null, h("dt", null, h("kbd", null, key)), h("dd", null, tr(label, ko)))))];
  const worker = group(tr("Message a worker", "워커에게 메시지"), [
    ["Ctrl/⌘ Enter", "Send to worker", "워커에게 전송"], ["Enter", "New line", "줄바꿈"],
  ]);
  const chat = group(tr("Conversation", "대화"), [
    ["Enter", "Send to Pi", "Pi에 전송"], ["Shift+Enter / Ctrl+Enter", "New line", "줄바꿈"],
    ["↑ / ↓", "Recall a prompt in an empty box", "빈 입력창에서 이전 요청 찾기"],
    ["Alt + 1–9", "Insert a saved prompt", "저장한 프롬프트 삽입"],
    ["Ctrl/⌘ Z", "Undo an insertion before editing", "편집 전 삽입 취소"],
    ["Ctrl/⌘ Shift F", "Find a message", "대화 내용 검색"], ["Ctrl/⌘ /", "Find tools and bookmarks", "도구와 북마크 찾기"],
    ["Ctrl + `", "Toggle terminal", "터미널 열기·닫기"],
  ]);
  keys.replaceChildren(h("div.desk-title", null, h("h2", { id: "keys-title" }, tr("Keys")), h("button.sheet-close", { type: "button", "aria-label": tr("Close"), onclick: () => keys.close() }, icon("close"))),
    ...(here[0] === "run" ? worker : chat),
    ...group(tr("Navigation", "이동"), [["Ctrl/⌘ K", "Quick switch"], ["g b", "Previous conversation", "이전 대화"],
      ['g 1–6', 'Select split chat', '분할 대화 선택'], ...LINKS.map(([, text, k]) => [`g ${k}`, text]), ["/", "Search here (chat, files, output or list)", "현재 대화·파일·출력·목록 검색"], ["j / k", "Next / previous row", "다음 / 이전 행"],
      ["Enter", "Open selected row", "선택한 행 열기"], ["Esc", "Dismiss or go back", "닫기 또는 돌아가기"], ["Ctrl/⌘ ,", "Settings"], ["?", "Keys"]]),
    ...(here[0] === "run" ? chat : worker));
  keys.showModal();
  keys.scrollTop = 0;
}

// Stay in the project list. Tab still visits actions; arrows only visit destinations and folds.
function sidebarKey(e, nav, letter) {
  if (e.ctrlKey || e.metaKey || e.shiftKey || e.target.closest('input, select, textarea, [contenteditable]')) return false;
  const target = e.target.closest('a, button, summary');
  if (!target) return false;
  const row = target.closest('li')?.querySelector('.proj-session')
    ?? (target.matches('.proj-toggle, .proj-add') ? target.parentElement.querySelector('.proj-link') : target);
  const fold = row.matches('.proj-link') ? row.parentElement.querySelector(':scope > .proj-toggle') : null;
  if (fold && ['ArrowLeft', 'ArrowRight'].includes(e.key)) {
    if ((fold.getAttribute('aria-expanded') === 'true') !== (e.key === 'ArrowRight')) fold.click();
    return true;
  }
  const by = ['ArrowDown', 'j'].includes(letter) ? 1 : ['ArrowUp', 'k'].includes(letter) ? -1 : 0;
  if (!by) return false;
  const rows = [...nav.querySelectorAll('a[href], summary, .quick-open, button.proj-sessions-all')].filter(el => {
    const parent = el.matches('summary') ? el.parentElement.parentElement : el;
    return !parent.closest('details:not([open])') && el.checkVisibility();
  });
  const at = rows.indexOf(row);
  const next = at >= 0 ? rows[at + by] : by > 0
    ? rows.find(el => row.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING)
    : rows.findLast(el => row.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING);
  next?.focus({ preventScroll: true });
  next?.scrollIntoView({ block: 'nearest' });
  return true;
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
      || document.querySelector("dialog[open], :popover-open")) return;
  e.preventDefault();
  e.stopPropagation();
  if (!e.repeat) (view.activeChat?.() ?? view).toggleTerminal();
}, true);

let went = 0; // when g was pressed
addEventListener("keydown", (e) => {
  if (e.key === "Escape" && e.repeat) return;
  if (drag && e.key === "Escape") { e.preventDefault(); stopDrag(true); return; }
  if (e.defaultPrevented || e.altKey || e.isComposing || e.keyCode === 229 || !view || session !== "in") return;
  // Some Korean layouts report a jamo even outside a text field. Keep other layouts literal.
  const letter = /^[ㄱ-ㅎㅏ-ㅣ]$/.test(e.key) && /^Key[A-Z]$/.test(e.code) && !e.shiftKey ? e.code.slice(3).toLowerCase() : e.key;
  const nav = e.target.closest?.('#switcher');
  const chord = went && performance.now() - went < 1500;
  // Plain j moves down a row. After g it belongs to the Jobs shortcut.
  if (nav && !(chord && letter === 'j') && !document.querySelector('dialog[open], :popover-open:not(#switcher)') && sidebarKey(e, nav, letter)) {
    went = 0;
    e.preventDefault();
    return;
  }
  const switchKey = (e.ctrlKey || e.metaKey) && !e.shiftKey && (e.key === "k" || e.code === "KeyK");
  if (switchKey && quick.open) {
    e.preventDefault();
    if (!e.repeat) quick.querySelector(".quick-head button")?.click();
    return;
  }
  if (document.querySelector("dialog[open], :popover-open")) return;
  // In a narrow tool only the split navigation chord can leave the panel.
  const overlay = e.key !== 'Escape' && document.querySelector(compact.matches ? 'main > .with-console .console, .split-tool.chosen .console' : '.console.expanded');
  const field = e.target.closest?.('input, select, textarea');
  if (e.key === '/' && !e.ctrlKey && !e.metaKey && !e.shiftKey && (!field || field.matches('.files input[type=checkbox]'))
      && !e.target.isContentEditable && !e.target.closest?.('.shell-panel, .xterm')) {
    went = 0;
    const scope = overlay || (view.findText ? e.target.closest?.('.console') : document.getElementById('main'));
    const visible = el => el.getClientRects().length && getComputedStyle(el).visibility === 'visible';
    const search = (!overlay && e.target.closest?.('.journal')?.querySelector('details[open] input[type=search]'))
      || [...(scope?.querySelectorAll('input[type=search]') ?? [])].find(visible);
    const find = [...(scope?.querySelectorAll('button.find-output, button.find-file') ?? [])].find(visible);
    if (search) search.focus();
    else if (find) find.click();
    else if (overlay) return;
    else if (view.findText) (view.activeChat?.() ?? view).findText();
    else location.hash = '#/projects';
    e.preventDefault();
    return;
  }
  if (overlay && (!overlay.closest('.split-tool') || e.ctrlKey || e.metaKey || e.shiftKey || !/^(KeyG|Digit[1-6])$/.test(e.code))) return;
  if (e.ctrlKey || e.metaKey) {
    if (e.target.closest?.(".shell-panel, .xterm")) return;
    if (!e.shiftKey && e.key === ",") {
      e.preventDefault();
      if (!e.repeat) preferences(draw);
    } else if (!e.shiftKey && view.workspace && (e.key === "/" || e.code === "Slash")) {
      e.preventDefault();
      if (!e.repeat) (view.activeChat?.() ?? view).workspace();
    } else if (e.shiftKey && view.findText && (e.key === "F" || e.code === "KeyF")) {
      e.preventDefault();
      (view.activeChat?.() ?? view).findText();
    } else if (switchKey) {
      e.preventDefault();
      if (!e.repeat) jump();
    }
    return;
  }
  if (e.key === "Escape") {
    if (field) {
      if (field.type === "search" && field.value) { field.value = ""; field.oninput({ target: field }); }
      field.blur();
    } else if (!view.activeChat?.()?.dismiss() && !view.dismiss?.() && view.up) location.hash = view.up();
    return;
  }
  if (field || e.target.isContentEditable || e.target.closest?.('.shell-panel, .xterm')) return;
  if (chord) {
    went = 0;
    if (/^[1-6]$/.test(letter) && view.jumpToPane?.(Number(letter))) { e.preventDefault(); return; }
    if (letter === "b") {
      const sessions = last("/sessions")?.sessions;
      const current = currentSession();
      const back = recent.find((id) => id !== current && sessions?.some((s) => s.id === id && !s.twice));
      if (back) visitSession(back);
      else jump();
      e.preventDefault();
      return;
    }
    const link = LINKS.find(([, , k]) => k === letter);
    if (link) { location.hash = link[0]; e.preventDefault(); }
    return;
  }
  went = 0;
  if (letter === "g") went = performance.now();
  else if (overlay) return;
  else if (letter === "j") step(1);
  else if (letter === "k") step(-1);
  else if (e.key === "?") help();
});

// ---- Start

listen(() => {
  if (session === "unknown" && net.ok) session = "in";
  // Not with the draw, which a hidden page may put off for a minute.
  notices.look(last("/inbox"), (id) => last("/overview")?.projects.find((p) => p.id === id)?.name);
  draw();
}, () => leave(true));
setTheme(theme());
applySide();
route();
