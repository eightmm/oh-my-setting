// A conversation that is open in Pi: what was said, what Pi writes now, and the box to write to it.
import { clean, count, h, icon, known, morph, some, stamp } from "./dom.js";
import { act, get, use } from "./api.js";
import { Opening, ask, button } from "./act.js";
import { stream } from "./live.js";
import { markdown } from "./md.js";
import { canOpenPi, command, facts, mark, note, part, phone, project, reads, sessionRow, state, tell, to } from "./parts.js";
import { Box, previewWords } from "./box.js";
import { Console } from "./console.js";
import { chips, held, mediaURL, named } from "./shown.js";
import { bring } from "./today.js";

const PAGE = 50;
/// Pages that are asked for in a row without another scroll up.
const FAR = 4;
/// Entries held at once: those at the other end go, and are asked for again.
const HELD = 500;
/// Without a stream, or while Pi does not answer, it is looked at this often.
const EVERY = 5000;
/// The dialogs of Pi that pi-mobile shows too: those of an extension's own making stay in the terminal.
const MIRRORED = ["select", "confirm", "input"];
const SAFE_TERMINAL = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}(?:\+[1-9][0-9]?)?$/;
const AUTH_SUMMARY = { oauth: "OAuth", configured: "configured", missing: "missing" };

const clock = (at) => {
  const all = stamp(at);
  return h("time", { title: all }, all.slice(0, 10) === stamp(Date.now() / 1000).slice(0, 10) ? all.slice(11, 16) : all.slice(0, 16));
};
const pictures = (e) => e.images > 0 && (e.session ? held(e.session, e) : h("p.quiet", null, `${some(e.images, "picture")}, not shown here.`));
const more = (e) => [e.cut > 0 && h("p.quiet", null, `${count(e.cut)} bytes more are not shown here.`), pictures(e)];
const code = (text, label) => h("pre", { tabindex: "0", role: "region", "aria-label": label }, text);

/// Keep the small preview when Pi has gone away. A larger copy lives only in the open bubble.
function userWords(e, expand) {
  const short = previewWords(e.text);
  if (!short && !e.cut) return e.text && h("p.words", null, e.text);
  const body = h("p.words", null, short ?? `${e.text}…`);
  const preview = body.textContent;
  const status = e.cut && h("p.quiet", { role: "status" });
  let open = false, loading = false;
  const toggle = h("button.words-toggle", { type: "button", "aria-expanded": "false", onclick: async () => {
    open = !open;
    body.className = open ? "words expanded" : "words";
    if (open) body.setAttribute("tabindex", "0");
    else body.removeAttribute("tabindex");
    body.textContent = open ? clean(e.text) : preview;
    body.scrollTop = 0;
    toggle.setAttribute("aria-expanded", String(open));
    toggle.textContent = open ? "Show less" : "Show more";
    if (!status) return;
    status.textContent = open ? "Loading the rest…" : "";
    if (!open || loading) return;
    loading = true;
    try {
      const { text, cut } = await expand(e);
      if (!open) return;
      body.textContent = clean(text);
      status.textContent = cut ? `${count(cut)} bytes more are not shown here.` : "";
    } catch {
      if (open) status.textContent = "Only a preview is available. Reopen to retry, or use /reload in Pi when idle.";
    } finally { loading = false; }
  } }, "Show more");
  return [body, toggle, status || null];
}

/// One call of a tool, to which its result comes later.
class Call {
  constructor({ id, name, args }) {
    const path = ["read", "edit", "write"].includes(name) && /^path: (.+)$/m.exec(clean(args))?.[1];
    Object.assign(this, { id, name, path, now: false, failed: false });
    this.at = h("span.at", null, mark("dash", "no result"));
    this.out = h("div");
    this.el = h("details.call", null, h("summary", null, this.at, " ", h("b", null, name)),
      args && code(args, `What ${name} was called with`), this.out);
  }
  works(now) {
    if (this.now === now) return false;
    this.now = now;
    this.at.replaceChildren(now ? mark("half", "running") : mark("dash", "no result"));
    return true;
  }
  fill(e) {
    Object.assign(this, { now: false, failed: Boolean(e.failed), files: e.files });
    this.at.replaceChildren(mark(...(e.failed ? ["cross", "failed"] : ["disc", "done"])));
    this.out.replaceChildren(...result(e));
  }
}
const result = (e) => [e.text ? code(e.text, `What ${e.tool} answered`) : h("p.quiet", null, "It answered nothing."), ...more(e).filter(Boolean)];
const folded = (e, what, ...body) => h("details.call", null, h("summary", null, what), body);

/// What some steps did, in words: `Ran 3 commands, read 2 files`.
function tally(steps) {
  const [ran, read, wrote] = [[], new Set(), new Set()];
  let [other, told] = [0, 0];
  for (const { e, calls } of steps) {
    for (const c of calls) {
      if (c.name === "bash") ran.push(c);
      else if (c.name === "read") read.add(c.path || c.id);
      else if (["edit", "write"].includes(c.name)) wrote.add(c.path || c.id);
      else other++;
    }
    if (e.kind === "command") ran.push(e);
    else if (e.kind === "tool") other++;
    else if (!calls.length) told++;
  }
  const named = [ran.length && `ran ${some(ran.length, "command")}`, read.size && `read ${some(read.size, "file")}`, wrote.size && `edited ${some(wrote.size, "file")}`].filter(Boolean);
  const all = [...named, other && some(other, named.length ? "other call" : "tool call")].filter(Boolean).join(", ") || some(told, "notice");
  return all.charAt(0).toUpperCase() + all.slice(1);
}

/// The one line of the steps between two things that were said. They stay in the list and are hidden
/// until it is opened, so that nothing in them is made twice.
class Steps {
  constructor() {
    this.open = false;
    this.did = h("span.did");
    this.args = h("span.args");
    this.at = h("span.at");
    this.button = h("button", { type: "button", onclick: () => {
      this.open = !this.open;
      this.show();
      // One step needs no second click.
      if (this.open && this.steps.length === 1) for (const d of this.steps[0].el.querySelectorAll("details")) d.open = true;
    } }, this.did, this.args, this.at);
    this.files = h("div");
    this.el = h("li.steps", null, this.button, this.files);
  }
  take(steps) {
    this.steps = steps;
    const calls = steps.flatMap((s) => s.calls);
    const works = calls.findLast((c) => c.now);
    const failed = calls.filter((c) => c.failed).length + steps.filter((s) => s.e.kind === "tool" && s.e.failed).length;
    this.did.textContent = tally(steps);
    this.args.textContent = works ? works.name : "";
    const status = [
      failed && mark("cross", failed > 1 ? `${count(failed)} failed` : "failed"),
      works && mark("half", "running"),
    ].filter(Boolean);
    this.at.replaceChildren(...status);
    const files = new Map(steps.flatMap((s) => [...(s.files ?? []), ...s.calls.flatMap((c) => c.files ?? [])]).map((f) => [f.id, f]));
    const ids = [...files.keys()].join();
    if (ids !== this.ids) {
      this.ids = ids;
      this.files.replaceChildren(...(ids ? [chips([...files.values()])] : []));
    }
    this.show();
  }
  show() {
    this.button.setAttribute("aria-expanded", String(this.open));
    for (const s of this.steps) s.el.hidden = !this.open;
  }
}

/// The entries of a conversation, oldest first. Each is made once: what the reader opened stays open.
class Entries {
  constructor(preview, onExpand) {
    this.preview = preview;
    this.onExpand = onExpand;
    this.heads = new Set(); // the lines of steps
    this.session = null; // the conversation that is asked for its pictures, where Pi can give them
    this.el = h("ol.entries");
    this.clear();
  }
  clear() {
    // By id: {e, parts, calls, said}. A result that stands with its call has no part.
    this.items = new Map();
    this.changed = true;
    this.calls = new Map(); // that have no result yet
    this.sent = new Set(); // ids of the messages from the web
    this.el.replaceChildren();
  }
  get size() { return this.items.size; }
  get first() { return this.items.keys().next().value; }
  /// Whether anything in it was said, by either.
  get words() { return [...this.items.values()].some((i) => i.parts.some((p) => !p.step)); }
  get last() { return [...this.items.keys()].at(-1); }

  make(e, calls) {
    e.session = this.session;
    if (e.kind === "user" && e.cut) e.boot = this.boot;
    const item = { e, parts: [], calls: [], said: null };
    if (e.kind === "tool") {
      const call = calls.get(e.call);
      if (call) {
        call.fill(e);
        calls.delete(e.call);
        return item;
      }
    }
    item.calls = (e.calls || []).map((c) => new Call(c));
    for (const c of item.calls) calls.set(c.id, c);
    item.said = h("p.quiet");
    if (e.web) this.sent.add(e.web);
    const told = e.kind === "assistant" && e.text;
    const part = (step, ...body) => item.parts.push({ e, step, files: told ? [] : e.files, calls: step ? item.calls : [], head: null,
      el: h("li", { class: step ? `${e.kind} step` : e.kind, "data-key": [e.id, item.parts.length || null].filter(Boolean).join(" ") }, body) });
    const who = (name) => h("p.who", null, h("b", null, name), " ", clock(e.at));
    const long = e.text.trim().includes("\n") || e.text.length > 160;
    const kinds = {
      user: () => part(false, who("You"), userWords(e, this.onExpand), pictures(e), named(e.files), item.said),
      assistant: () => {
        const report = (f) => ["html", "csv", "xyz", "mol", "sdf", "pdb", "cif", "js", "text", "archive"].includes(f.kind);
        const linked = new Set();
        const button = (file, label) => {
          const save = { title: `Download ${file.name}`, "aria-label": `Download ${file.name}` };
          const preview = h("button.preview", { type: "button", title: file.name, onclick: () => this.preview(file) },
            label, h("span", null, file.name.split(".").at(-1).toUpperCase()));
          if (file.kind === "archive") return h("button.preview", { type: "button", ...save, onclick: () => this.preview(file, true) }, label, " ↓");
          return h("span.artifact", null, file.kind === "pdf" || file.kind === "file"
            ? h("a.preview", { href: mediaURL(file), target: "_blank", rel: "noopener" }, label) : preview,
          report(file) ? h("button.save-file", { type: "button", ...save, onclick: () => this.preview(file, true) }, "↓")
            : h("a.save-file", { ...save, href: mediaURL(file), download: file.name }, "↓"));
        };
        const link = (href, label) => {
          const file = e.files?.find((f) => (report(f) || f.artifact) && href === `artifacts/${f.name}`);
          if (!file) return;
          linked.add(file);
          return button(file, label);
        };
        if (e.text || e.images) {
          const body = e.text && markdown(e.text, link);
          const rest = told && e.files?.filter((f) => !linked.has(f));
          part(false, who("Pi"), body, more(e), rest && rest.filter(report).map((f) => button(f, f.name)),
            rest && named(rest.filter((f) => !report(f)), this.preview));
        }
        if (item.calls.length) part(true, item.calls.map((c) => c.el));
        if (e.error) part(false, h("p.note", { class: e.error === "stopped" ? "warn" : "bad" }, e.error === "stopped" ? "Stopped." : e.error));
      },
      tool: () => part(true, folded(e, [h("b", null, e.tool), h("span.at", null, mark(...(e.failed ? ["cross", "failed"] : ["disc", "done"])))], result(e))),
      command: () => part(true, folded(e, "In the terminal", code(e.text, "Command and output"), more(e))),
      summary: () => part(false, folded(e, "Summary of what was said before", markdown(e.text), more(e))),
      // What an extension tells the model can be long.
      note: () => part(true, long ? folded(e, "Notice", markdown(e.text), more(e)) : [h("p.quiet", null, e.text), more(e)]),
    };
    // A kind that this page does not know yet is shown like a note.
    (kinds[e.kind] ?? kinds.note)();
    return item;
  }

  /// The newest page: what is held already stays the same node.
  set(entries) {
    const had = this.items;
    this.clear();
    for (const e of entries) {
      const item = had.get(e.id);
      // A result whose call is not on this page stands by itself.
      if (!item || (!item.parts.length && !this.calls.has(e.call))) continue;
      this.items.set(e.id, item);
      for (const c of item.calls) this.calls.set(c.id, c);
      if (e.web) this.sent.add(e.web);
      if (!item.parts.length) this.calls.delete(e.call);
    }
    const kept = this.items;
    this.items = new Map();
    for (const e of entries) this.put(kept.get(e.id) ?? this.make(e, this.calls));
  }
  put(item) {
    this.items.set(item.e.id, item);
    this.el.append(...item.parts.map((p) => p.el));
    this.changed = true;
  }
  add(entries) {
    const fresh = entries.filter((e) => !this.items.has(e.id));
    for (const e of fresh) this.put(this.make(e, this.calls));
    return fresh.length;
  }
  before(entries) {
    const calls = new Map();
    const items = entries.filter((e) => !this.items.has(e.id)).map((e) => this.make(e, calls));
    // Results whose call was on the page before.
    for (const item of this.items.values()) {
      if (item.e.kind !== "tool") break;
      const [own] = item.parts;
      const call = own && calls.get(item.e.call);
      if (!call) continue;
      call.fill(item.e);
      call.el.open = own.el.querySelector("details").open;
      own.el.remove();
      item.parts = [];
    }
    this.items = new Map([...items.map((i) => [i.e.id, i]), ...this.items]);
    this.el.prepend(...items.flatMap((i) => i.parts.map((p) => p.el)));
    this.changed = true;
  }
  /// Takes entries away at the start or at the end until HELD are left.
  trim(start) {
    const all = [...this.items.values()];
    let n = all.length - HELD;
    if (n <= 0) return false;
    // Not a call without its results, which would be held and not seen.
    while (start && n < all.length && !all[n].parts.length) n++;
    for (const item of start ? all.slice(0, n) : all.slice(-n)) {
      this.items.delete(item.e.id);
      this.sent.delete(item.e.web);
      for (const p of item.parts) p.el.remove();
      for (const c of item.calls) this.calls.delete(c.id);
    }
    this.changed = true;
    return true;
  }
  /// Which calls run now, by their ids. Steps that follow each other then get their one line.
  works(ids) {
    for (const c of this.calls.values()) if (c.works(ids.has(c.id))) this.changed = true;
    if (!this.changed) return;
    this.changed = false;
    const heads = new Set();
    let steps = [];
    const end = () => {
      if (!steps.length) return;
      // The line that is there already stays, also when earlier steps come before it.
      const head = steps.findLast((s) => s.head && !heads.has(s.head))?.head ?? new Steps();
      heads.add(head);
      for (const s of steps) s.head = head;
      if (head.el.nextSibling !== steps[0].el) this.el.insertBefore(head.el, steps[0].el);
      head.take(steps);
      steps = [];
    };
    for (const p of [...this.items.values()].flatMap((i) => i.parts)) {
      if (p.step) steps.push(p);
      else end();
    }
    end();
    for (const head of this.heads) if (!heads.has(head)) head.el.remove();
    this.heads = heads;
  }
  /// What became of the last message from the web, at its entry.
  tell(sent, working) {
    const last = sent.findLast((s) => s.entry && this.items.get(s.entry)?.said);
    for (const { e, said } of this.items.values()) {
      if (!e.web || !said) continue;
      const text = last?.entry !== e.id ? "" : last.state === "delivered" ? "In the conversation." : last.state === "begun" && working ? "Pi answers." : "";
      if (said.textContent !== text) said.textContent = text;
    }
  }
}

/// Where the reader is on the page, in every browser alike: at the end, which is followed, or above
/// it, where nothing may move.
class Place {
  constructor(list, changed, earlier) {
    this.list = list;
    this.follow = true;
    this.y = scrollY;
    this.look = () => {
      const gap = document.documentElement.scrollHeight - innerHeight - scrollY;
      const was = this.follow;
      if (scrollY < this.y - 1 && gap > 4) this.follow = false;
      else if (gap < 40) this.follow = true;
      this.y = scrollY;
      return was !== this.follow;
    };
    const scrolled = () => {
      const up = scrollY < this.y;
      if (this.look()) changed();
      if (up) earlier(true);
    };
    // The keyboard of a phone takes its room from the page.
    const sized = () => { if (this.follow) this.end(); };
    addEventListener("scroll", scrolled, { passive: true });
    addEventListener("resize", sized);
    this.close = () => { removeEventListener("scroll", scrolled); removeEventListener("resize", sized); };
  }
  end() {
    this.follow = true;
    scrollTo(0, document.documentElement.scrollHeight);
    this.y = scrollY;
  }
  /// Before the page changes: gives what holds the place after it.
  hold() {
    this.look();
    if (this.follow) return () => {};
    // A leading tool result can move into its call when we prepend a page.
    const rows = [...this.list.children];
    const visible = (c) => c.getBoundingClientRect().bottom > 60;
    const seen = rows.find((c) => !/(^| )(step|steps|tool)( |$)/.test(c.className) && visible(c)) ?? rows.find(visible);
    const top = seen?.getBoundingClientRect().top;
    return () => {
      const by = seen?.isConnected ? seen.getBoundingClientRect().top - top : 0;
      if (by) scrollBy(0, by);
      this.y = scrollY;
    };
  }
}

export function talk(id, draw) {
  const path = `/sessions/${encodeURIComponent(id)}`;
  const side = new Console(draw);
  const list = new Entries((file, save) => save ? side.saveReport(file) : side.preview(file), async (e) => {
    const boot = e.boot;
    const current = () => !closed && boot && row?.boot === boot && !row.twice && list.items.get(e.id)?.e === e;
    if (!current()) throw new Error();
    const got = await get(`${path}?expand=${encodeURIComponent(e.id)}&boot=${encodeURIComponent(boot)}`);
    if (!current() || typeof got.text !== "string" || !Number.isSafeInteger(got.cut)) throw new Error();
    return got;
  });
  const now = h("div.now"); // what is written and done at this moment
  const slot = h("div", null, list.el, now);
  const place = new Place(list.el, draw, older);
  let row = null; // the session as it was last
  let last = null; // the last look
  let coming = []; // looks and earlier pages that the next draw takes in
  let earlier = null; // the next `before`
  let apart = false; // whether the end that is held is not that of the conversation
  let fresh = 0; // entries that came while the reader was above
  let error = null;
  let busy = false;
  let again = false;
  let paging = false;
  let back = 0;
  let due = null;
  let paged = null; // why an earlier page did not come
  let closed = false;
  let when = "now";
  let stopping = null; // {turn, tone, text}
  let held = null;
  const box = new Box(id, `${path}/send`, draw, { twice: true, look: () => look(), goes: () => newest() });
  side.resized = () => { if (place.follow) place.end(); };
  let inPanel = false;
  const opening = new Opening(id, draw);
  let help = false;
  let resume = false;
  let hidden = null;
  let signIn = null;
  const closeSignIn = () => { signIn = null; };
  const openSignIn = () => { help = resume = false; box.closeVoice(); signIn = { id: "" }; draw(); };
  const panel = (tab) => { help = resume = false; closeSignIn(); side.show(tab); };
  const canStart = (p) => canOpenPi(p) && !opening.busy && !row?.twice && !error;
  function start() {
    const p = project(row.project_id);
    if (!canStart(p)) { tell("A new session cannot be opened here now."); return; }
    box.closeVoice();
    opening.fresh(p, (s) => { location.hash = to.session(s.id); });
  }
  async function copyLast() {
    const message = [...list.items.values()].findLast(({ e }) => e.kind === "assistant" && e.text)?.e;
    if (apart || !message || message.cut) { tell("No complete recent reply to copy. Go to the newest messages."); return; }
    try { await navigator.clipboard.writeText(message.text); tell("Copied Pi’s last reply."); }
    catch { tell("Clipboard unavailable. Select the reply to copy it."); }
  }
  const about = () => document.getElementById("about")?.showPopover();
  let picker, switching, switchNote, answer;
  const modelMenu = () => document.getElementById("model-picker");
  const currentModel = (p) => !closed && !error && !box.way && reads() === false && !row.twice && row.selectable && row.state === "idle"
    && row.boot === p.boot && row.turn === p.turn && row.model === p.from && (row.effort ?? null) === p.previous;
  async function openModel() {
    if (!row?.selectable) return about();
    const menu = modelMenu();
    if (menu.matches(":popover-open")) return menu.hidePopover();
    const p = picker = { boot: row.boot, turn: row.turn, from: row.model, previous: row.effort ?? null, model: row.model, effort: row.effort ?? "" };
    menu.showPopover();
    draw();
    if (switching || !currentModel(p)) { p.error = "Reopen to select a model when Pi is idle."; return; }
    try {
      const result = await act(`${path}/models`, {});
      if (result.result !== "models") p.error = result.why || "Pi did not return its models.";
      else if (result.model !== p.from || result.effort !== p.previous) { p.error = "Session changed. Reopen to choose."; if (!closed) look(); }
      else p.models = result.models;
    } catch (e) { p.error = e.message; }
    if (!closed && picker === p) draw();
  }
  async function choose(p) {
    if (switching || p.error || picker !== p || !currentModel(p) || !modelMenu().matches(":popover-open")) return;
    const { boot, turn, from, previous, model, effort } = p;
    const entry = p.models?.find((m) => m.model === model);
    if (!entry || (effort && !entry.levels.includes(effort)) || (model === from && (!effort || effort === previous))) return;
    switching = "applying";
    switchNote = null;
    draw(true);
    try {
      const result = await act(`${path}/choose`, { boot, turn, from, previous, model, ...(effort ? { effort } : {}) });
      if (result.result !== "changed") switchNote = result.why || "Pi did not confirm the change.";
    } catch { switchNote = "No confirmation. Check the current model before sending."; }
    if (closed) return;
    switching = "refreshing";
    modelMenu()?.hidePopover();
    look(); // Only a read begun after the answer can unlock sending.
    draw();
  }
  const commands = new Map([
    ["/agents", () => panel("agents")], ["/project", () => panel("project")], ["/terminal", () => panel("terminal")], ["/resources", () => { help = false; closeSignIn(); document.getElementById("computer")?.showPopover(); }],
    ["/login", openSignIn], ["/clusters", () => document.getElementById("clusters")?.showPopover()],
    ["/plans", () => document.getElementById("plans")?.showPopover()], ["/new", start], ["/session", about], ["/model", openModel], ["/copy", copyLast],
    ["/resume", () => { closeSignIn(); resume = true; }], ["/hotkeys", () => document.querySelector("button.help")?.click()],
    ["/status", () => { location.hash = "#/"; }],
    ...["usage", "jobs", "machines", "projects"].map((name) => [`/${name}`, () => { location.hash = `#/${name}`; }]),
  ]);
  const available = (word) => word !== "/new" || canStart(project(row?.project_id));
  box.command = (word) => {
    if (word === "/help") return () => { help = true; };
    const run = available(word) && commands.get(word);
    return run && (() => { help = resume = false; run(); });
  };
  const matches = () => {
    const text = box.text();
    if (box.way || box.dictating || hidden === text || !/^\/[a-z-]*$/.test(text)) return [];
    return [...commands.keys(), "/help"].filter((word) => word.startsWith(text) && available(word));
  };
  const listed = () => help && !box.text() && !box.dictating && !box.way ? [...commands.keys()].filter(available) : matches();
  let chosen = null; // {text, word}: what the arrows stand on, for these words only
  let reveal = false;
  const picked = (words) => (chosen?.text === box.text() && words.includes(chosen.word) ? chosen.word : null);
  function pick(word) {
    chosen = null;
    // An old button may still be on screen for a frame after editing the field.
    if (!listed().includes(word)) return;
    if (box.text()) box.shortcut(word);
    else { help = false; box.command(word)?.(); draw(); }
  }
  function hide() {
    help = false;
    chosen = null;
    hidden = box.text();
    draw();
  }
  box.shortcutKey = (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return false;
    if (["ArrowUp", "ArrowDown", "Enter", "Escape"].includes(e.key)) {
      const words = listed();
      if (!words.length) return false;
      const at = picked(words);
      if (e.key === "Enter") {
        if (!at) return false;
        if (!e.repeat) pick(at);
      } else if (e.key === "Escape") {
        e.stopPropagation?.(); // or the page takes the focus from the field
        hide();
      } else {
        const by = e.key === "ArrowDown" ? 1 : -1;
        const i = at ? words.indexOf(at) + by : by > 0 ? 0 : -1;
        chosen = { text: box.text(), word: words[(i + words.length) % words.length] };
        reveal = true;
        tell(chosen.word);
        draw();
      }
      return true;
    }
    if (e.key !== "Tab") return false;
    const words = matches();
    if (words.length === 1 && words[0] !== box.text()) {
      box.el.value = words[0];
      box.el.dispatchEvent(new Event("input"));
      return true;
    }
    return false;
  };

  function suggestions() {
    if (hidden !== box.text()) hidden = null;
    if (chosen && chosen.text !== box.text()) chosen = null;
    if (box.text()) help = false;
    const list = listed();
    if (!list.length) return null;
    const at = picked(list);
    return h("div.tools.commands", { "data-key": "commands", role: "group", "aria-label": "Commands" },
      h("span.quiet", null, "Web only · not sent to Pi", list.length === 1 && list[0] !== box.text() ? " · Tab to complete" : ""),
      list.map((word) => {
        const b = button(word, () => pick(word));
        if (word === at) b.setAttribute("aria-current", "true");
        return b;
      }));
  }

  function sessions() {
    return h("div.login-panel", { "data-key": "resume", role: "region", "aria-label": "Open sessions" },
      h("div.login-head", null, h("b", null, "Open sessions in this project"), button("Close", () => { resume = false; draw(); })),
      part(use("/sessions"), ({ sessions }) => {
        const others = sessions.filter((s) => row.project_id && s.project_id === row.project_id && s.id !== id);
        return others.length ? h("div.rows", null, others.map((s) => sessionRow(s))) : note("quiet", "No other open session in this project.");
      }), canStart(project(row.project_id)) && button("New session", start));
  }

  async function copyLogin(command) {
    const request = signIn = { id: signIn.id };
    let ok = false;
    try { await navigator.clipboard.writeText(command); ok = true; } catch { /* Show the command for manual entry. */ }
    if (closed || signIn !== request) return;
    request.copied = ok;
    tell(ok ? `Copied ${command}.` : `Clipboard unavailable. Type ${command} in Pi’s terminal.`);
    draw();
  }

  const gone = () => error?.status === 404;
  const silent = () => error?.status === 503 && error.told;

  /// Asks for what is new. One at a time: what is told meanwhile is looked at once more.
  async function look(newest) {
    if (closed) return;
    if (busy) { again = true; return; }
    busy = true;
    const from = newest ? undefined : list.last;
    const n = box.begin();
    const checking = switching === "refreshing";
    try {
      const got = await get(`${path}?limit=${apart && !newest ? 1 : PAGE}${from && !apart ? `&after=${encodeURIComponent(from)}` : ""}`);
      if (!closed) {
        const before = row?.state;
        if (row?.turn !== got.session.turn || row?.boot !== got.session.boot || got.session.state !== "working") {
          when = "now";
          stopping = null;
        }
        error = null;
        row = got.session;
        if (checking) switching = null;
        if (picker && !currentModel(picker)) picker.error = "Session changed. Reopen to choose.";
        if (answer && answer.id !== row.confirmation?.id) answer = null;
        list.session = typeof row.pictures === "boolean" ? id : null;
        list.boot = row.boot;
        last = got;
        if (box.boot !== row.boot || row.twice) box.closeVoice();
        box.boot = row.boot;
        if (side.of(row.project_id ?? null)) inPanel = side.open;
        box.of(row.project_id);
        coming.push({ got, from, newest });
        box.learn(n, got.sent, (m) => list.sent.has(m) || got.entries.some((e) => e.web === m));
        if (before && before !== row.state) tell({ idle: "Pi is done.", working: "Pi works.", asking: row.confirmation ? "Pi waits for your answer above the draft." : "Pi waits for an answer in its terminal." }[row.state] ?? `Pi is ${row.state}.`);
      }
    } catch (e) {
      error = e;
      // What had been handed over is not known any more.
      box.learn(n, gone() ? [] : null);
      if (gone()) {
        if (last) last = { ...last, live: null, tools: [] };
      }
    }
    busy = false;
    if (closed) return;
    draw();
    if (again) { again = false; look(); }
  }

  // A scroll that cannot move any further may still be a request for more.
  function older(moved = false) {
    if (moved) back = 0;
    if (closed || !earlier || paging || paged || due || back >= FAR) return;
    due = setTimeout(() => {
      due = null;
      if (closed || !earlier || paging || paged || coming.length || document.visibilityState !== "visible"
        || side.covers || side.expanded || document.querySelector?.("dialog[open], :popover-open")) return;
      const short = innerHeight > 0 && document.documentElement.scrollHeight <= innerHeight + 40;
      const near = !place.follow && scrollY < Math.max(400, innerHeight);
      if (list.words && !short && !near) return;
      back++;
      page();
    });
  }
  let finger = null;
  const listeners = {
    wheel: (e) => { if (e.deltaY < 0) older(true); },
    touchstart: (e) => { finger = e.touches[0]?.clientY ?? null; },
    touchmove: (e) => { if (finger !== null && e.touches[0]?.clientY > finger + 10) older(true); },
    keydown: (e) => {
      if (e.target?.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(e.target?.nodeName)) return;
      if (["ArrowUp", "PageUp", "Home"].includes(e.key) || (e.key === " " && e.shiftKey)) older(true);
    },
    visibilitychange: () => older(),
  };
  for (const [name, hear] of Object.entries(listeners)) addEventListener(name, hear, { passive: true });

  async function page() {
    if (closed || !earlier || paging) return;
    const from = earlier;
    paging = true;
    paged = null;
    draw();
    try {
      const got = await get(`${path}?limit=${PAGE}&before=${encodeURIComponent(from)}`);
      if (from === earlier) coming.push(got.reset ? { got, newest: true } : { got, before: true });
    } catch (e) { if (from === earlier) paged = e; }
    paging = false;
    if (!closed) draw();
  }

  /// Takes what came into the list.
  function take({ got, from, before, newest }) {
    if (before) {
      list.before(got.entries);
      earlier = got.more;
      apart = list.trim(false) || apart;
    } else if (newest || !from || (got.reset && place.follow)) {
      list.set(got.entries);
      earlier = got.more;
      apart = false;
      fresh = 0;
      place.follow = true;
    } else if (!apart && got.reset) apart = true; // too much came at once, or it goes on from an earlier place
    else if (!apart) {
      const n = list.add(got.entries);
      if (place.follow) {
        if (list.trim(true)) earlier = list.first;
      } else {
        fresh += n;
        apart = list.trim(false);
      }
    }
  }

  function current() {
    list.works(new Set(last.tools.map((t) => t.id)));
    list.tell(last.sent, row.state === "working");
    const others = last.tools.filter((t) => !list.calls.has(t.id));
    morph(now, h("div.now", null,
      last.live && h("div.assistant", { "data-key": "live" }, h("p.who", null, h("b", null, "Pi"), " ", h("span.quiet", null, "writes")),
        last.live.cut > 0 && h("p.quiet", null, `The first ${count(last.live.cut)} bytes are not shown until it is done.`), markdown(last.live.text, true)),
      others.map((t) => t.args
        ? h("details.call", { "data-key": t.id }, h("summary", null, h("span.at", null, mark("half", "running")), " ", h("b", null, t.name)),
            code(t.args, `What ${t.name} was called with`))
        : h("p.call", { "data-key": t.id }, mark("half", "running"), " ", h("b", null, t.name)))));
  }

  async function stop({ turn, boot }) {
    if (closed || stopping || row.state !== "working" || row.turn !== turn || row.boot !== boot || row.twice || gone() || reads() !== false) return;
    const request = { turn, tone: "quiet", text: "Asking Pi to stop\u2026" };
    stopping = request;
    draw();
    try {
      const { result, why } = await act(`${path}/stop`, { turn, boot });
      if (closed || stopping !== request) return;
      stopping = result === "asked" ? { turn, tone: "quiet", text: "Pi was asked to stop." }
        : result === "ended" ? { turn, tone: "quiet", text: "That turn had ended already." }
        : { turn, tone: "warn", text: `It was not stopped: ${why ?? "another conversation is open there now"}.` };
    } catch (e) {
      if (closed || stopping !== request) return;
      stopping = { turn, tone: "warn", text: e.told && e.status !== 504 ? `It was not stopped: ${e.message}.` : "No answer came. Pi may have been asked to stop." };
    }
    draw();
    look();
  }

  /// Goes to the end, where a message that is sent and what becomes of it stand.
  function newest() {
    fresh = back = 0;
    if (apart) look(true);
    else { place.end(); draw(); }
  }

  function elsewhere() {
    const now = row && use("/sessions").data?.sessions.find((s) => s.pid === row.pid && s.id !== id);
    return now && [" Pi went on to ", h("a", { href: to.session(now.id) }, now.name || "another conversation"), "."];
  }

  function standing() {
    const item = gone() ? mark("dash", "not open") : silent() ? mark("bang", "no answer") : state(row.confirmation ? "question" : row.state);
    return h("div.standing", { "data-key": "standing", title: item.textContent }, item);
  }

  function modelButton() {
    const model = known(row.model), effort = known(row.effort);
    return h("button.model-pick", { type: "button", "data-key": "model-pick", onclick: openModel, "aria-haspopup": "dialog",
      title: `${model} · effort ${effort}`, "aria-label": `Model ${model}, effort ${effort}` },
      h("span.model-name", null, model.slice(model.indexOf("/") + 1)), h("span.model-effort", null, effort));
  }

  function choices(p) {
    if (!p) return null;
    if (switching) return note("quiet", "Applying…");
    if (!currentModel(p)) return note("quiet", "Choose a model when Pi is idle. Reopen if the session changed.");
    if (p.error) return note("warn", p.error);
    if (!p.models) return note("quiet", "Loading models…");
    if (!p.models.length) return note("quiet", "No subscription or local models available.");
    const levels = p.models.find((m) => m.model === p.model)?.levels;
    const select = (key, label, items) => h("label", null, label, h("select", { "data-field": key, "aria-label": label, disabled: !items?.length,
      onchange: (e) => {
        p[key] = e.target.value;
        if (key === "model") p.effort = p.model === p.from ? p.previous ?? "" : "";
        draw();
      } }, !items?.includes(p[key]) && p[key] && h("option", { value: p[key], selected: true, disabled: true }, `${p[key]} (current)`),
      key === "effort" && h("option", { value: "", selected: !p.effort, disabled: p.model === p.from }, "Let Pi choose"),
      items?.map((v) => h("option", { "data-key": v, value: v, selected: v === p[key] }, v))));
    return [select("model", "Model", p.models.map((m) => m.model)), select("effort", "Effort", levels),
      h("div.tools.model-picker-actions", null, button("Cancel", () => modelMenu().hidePopover()),
        h("button.main", { type: "button", disabled: !levels || (p.model === p.from && (!p.effort || p.effort === p.previous)), onclick: () => choose(p) }, "Apply"))];
  }

  function question() {
    const { boot, turn, confirmation: q, asks } = row;
    if (gone() || row.state !== "asking" || !asks) return null;
    if (!q || reads() !== false || row.twice || error) return [note("warn", "Pi waits for an answer in its terminal: ", h("b", null, asks.title || asks.kind)),
      MIRRORED.includes(asks.kind) && [note("quiet", "It may be answered in pi-mobile too."), phone()]];
    const reply = async (yes) => {
      if (closed || answer || row.boot !== boot || row.turn !== turn || row.confirmation?.id !== q.id || row.twice || reads() !== false || error) return;
      const pending = answer = { id: q.id, text: "Answering…" };
      draw();
      try {
        const res = await act(`${path}/answer`, { boot, turn, id: q.id, yes });
        pending.text = res.result === "answered" ? "Answered." : "This question is no longer available. Check Pi.";
      } catch { pending.text = "Answer not confirmed. Check Pi before continuing."; }
      if (!closed) { look(); draw(); }
    };
    return h("div.question", { "data-key": `question:${q.id}` }, h("b", null, q.title), h("p.words", null, q.message),
      answer ? note("quiet", answer.text) : h("div.tools", null, button("No", () => reply(false)),
        button(q.command ? "Review commands…" : "Yes", () => q.command ? ask(q.title, [h("p.words", null, q.message)], "Approve commands", () => reply(true)) : reply(true))));
  }

  // Stop is a deliberate button press, never the meaning of Enter in the text field.
  function actions(send) {
    if (row.state !== "working") return send;
    const current = row;
    const empty = () => !box.text().trim() && !box.r.pictures?.length && !box.way && !box.adding && !box.dictating && !box.composing;
    const primary = empty();
    const end = h(primary ? "button.main.stop" : "button.stop", {
      type: "button", "data-key": `stop ${row.boot} ${row.turn}`, "aria-disabled": stopping ? "true" : null,
      title: "Stop the current response and keep the draft", onclick: (event) => {
        // The second click of a double-click on Send must not stop the reply it just requested.
        if (primary && (!empty() || event?.detail > 1 || (event?.detail && performance.now() - box.sendClick < 500))) return;
        event?.currentTarget?.closest("[popover]")?.hidePopover();
        stop(current);
      },
    }, primary ? "Stop" : "Stop current response");
    const after = when === "after";
    return h("div.delivery", { "data-key": "delivery", class: after ? "later" : null }, primary ? end : send,
      h("button.delivery-more", { type: "button", popovertarget: "delivery-options", "aria-label": "Message options",
        title: after ? "Send after this response" : "Message options" }, icon("down")),
      h("div.delivery-options", { id: "delivery-options", popover: "auto", role: "dialog", "aria-label": "Message timing" },
        h("label", null, "When to send", h("select", { "aria-label": "When Pi reads it", onchange: (e) => { when = e.target.value; draw(); } },
          h("option", { value: "now", selected: !after }, "After this step"),
          h("option", { value: "after", selected: after }, "After this response"))),
        h("p.quiet", null, after ? "Queue a follow-up without changing the current response." : "Guide the current response after Pi finishes this step."),
        !primary && end));
  }

  function loginPanel() {
    const live = !error && !row.twice;
    const provider = live && /^([^/]+)\/.+/.exec(row.model)?.[1];
    const auth = provider && Object.hasOwn(AUTH_SUMMARY, row.auth) && AUTH_SUMMARY[row.auth];
    const terminal = live && typeof row.terminal === "string" && SAFE_TERMINAL.test(row.terminal) && row.terminal;
    const ids = live && Array.isArray(row.signins) ? row.signins.filter((id) => typeof id === "string" && /^[a-z][a-z0-9-]{0,63}$/.test(id)) : [];
    if (signIn.id && !ids.includes(signIn.id)) signIn = { id: "" };
    const command = signIn.id ? `/login ${signIn.id}` : "/login";
    return h("div.login-panel", { "data-key": "login-panel", role: "region", "aria-label": "Sign in to Pi" },
      h("div.login-head", null,
        h("b", null, "Sign in to Pi"),
        h("span.quiet", null, "From Pi · not verified online"),
        h("button.dismiss", { type: "button", title: "Close", "aria-label": "Close", onclick: () => { closeSignIn(); draw(); } }, icon("close"))),
      h("div.login-summary", null,
        h("span", null, h("span.quiet", null, "Provider: "), h("b", null, provider || "unknown")),
        h("span", null, h("span.quiet", null, "Auth: "), h("b", null, auth || "unknown"))),
      h("ol.login-steps", null,
        h("li", null, "Open Pi’s own original host or SSH terminal (not the web Terminal)",
          terminal ? [", e.g. ", h("code", null, `oms --session ${terminal}`)] : null, "."),
        h("li", null, "Run ", h("code", null, command), ", choose ", h("b", null, "Sign in with an account"), " if asked, then ", h("code", null, "/model"), ".")),
      h("div.tools", null,
        ids.length > 0 && h("select", { "aria-label": "OAuth provider", onchange: (e) => { signIn = { id: e.target.value }; draw(); } },
          h("option", { value: "", selected: !signIn.id }, "Choose in Pi"),
          ids.map((id) => h("option", { "data-key": id, value: id, selected: id === signIn.id }, id === "anthropic" ? "Claude · metered" : id))),
        h("button", { type: "button", onclick: () => copyLogin(command) }, `${signIn.copied ? "Copied" : "Copy"} ${command}`),
        signIn.copied === false && h("span.quiet", { role: "status" }, `Clipboard unavailable. Type ${command} in Pi’s terminal.`)),
      (signIn.id === "anthropic" || (!signIn.id && provider === "anthropic" && ids.includes(provider))) && note("warn", "Claude in Pi bills extra usage per token, not your plan. Signing in does not enable paid requests. For plan use, delegate to Claude Code."),
      h("p.quiet.login-note", null, "Do not paste login codes, tokens, or callback URLs here. Complete the browser or device sign-in directly with Pi."));
  }

  function writing() {
    const read = reads();
    if (read !== false || gone()) box.closeVoice();
    return h("div.box", { "data-key": `at ${id}` },
      (apart || !place.follow) && h("button.newest", { type: "button", "data-key": "newest", onclick: newest }, fresh ? `Newest (${count(fresh)} more)` : "Newest", icon("down")),
      switchNote && note("warn", switchNote, " ", button("Dismiss", () => { switchNote = null; draw(); })),
      switching === "refreshing" && error && note("warn", "Checking the active model… ", button("Refresh", () => look())),
      resume && sessions(),
      (opening.busy || opening.said) && opening.told({}, "open"),
      side.saving && note("quiet", "Preparing download…"),
      side.notice && note("warn", side.notice, " ", button("Dismiss", () => { side.notice = null; draw(); })),
      signIn && loginPanel(),
      h("div", { "data-key": "why" },
        question(),
        !gone() && row.state === "busy" && note("quiet", `Pi takes no message now: ${known(row.why)}.`),
        stopping && note(stopping.tone, stopping.text),
        !gone() && row.twice && note("warn", "Open in two Pi processes; close one to write from here."),
        read && note("quiet", "This login only reads. ", h("code", null, "oms web link --control"), " prints one that may write.")),
      // No height of its own: the list lies over what stands above the field.
      read === false && h("div.slash", { "data-key": "slash" }, !gone() && !row.twice && !switching && suggestions()),
      read === false && box.render({ label: "Message to Pi", hint: "Ask", off: gone() || row.twice || !!switching, when: () => (row.state === "working" ? when : "now"), actions, name: row.state === "working" && when === "after" ? "Queue" : "Send", sees: row.pictures ?? null, foot: modelButton() }),
      read === false && row.selectable && h("div.model-picker", { id: "model-picker", "data-key": "model-picker", popover: "auto", role: "dialog", "aria-label": "Model and effort",
        onbeforetoggle: (e) => { if (e.newState === "closed") { picker = null; if (!closed) draw(); } } },
        h("b", null, "Model & effort"), h("p.quiet.model-picker-now", null, `Current: ${known(row.model)} · ${known(row.effort)}`), choices(picker)));
  }

  /// Overview is capped: presence, never a purported total. No history reads until opened.
  const active = () => row?.project_id && use("/overview").data?.live?.some((r) => r.project_id === row.project_id && r.session === id && !command(r));

  /// Its name, and what else is known of it: beside the conversation where there is room, else for a press of the name.
  function head() {
    const p = project(row?.project_id);
    const title = row?.name?.trim();
    const name = title && title !== p?.name ? title : null;
    return h("div.top", { "data-key": "top" },
      h("div.title", null, h("h1", { tabindex: "-1", title: name, "aria-label": name ? null : "Conversation" }, name),
        row && h("button.down", { type: "button", popovertarget: "about", title: "About this conversation", "aria-label": "About this conversation" }, icon(name ? "down" : "more")),
        row && standing()),
      row && !side.open && side.tabs(active()),
      row && h("div.about", { id: "about", popover: "auto" }, facts([
        ["Project", row.project_id ? h("a", { href: to.project(row.project_id) }, p?.name ?? row.project_id) : h("code", null, row.directory)],
        ["Session", canStart(p) && h("button", { type: "button", popovertarget: "about", popovertargetaction: "hide", onclick: start }, "New session")],
        ["Model", [known(row.model), h("div.quiet", null, row.selectable ? `Effort: ${known(row.effort)}` : "Change with /model in Pi’s terminal.")]],
        ["In a terminal", row.terminal && SAFE_TERMINAL.test(row.terminal) ? h("code", null, `oms --session ${row.terminal}`) : "not one that OMS opened"],
        ["Account", h("button", { type: "button", popovertarget: "about", popovertargetaction: "hide", onclick: openSignIn }, "Sign in to Pi")]])));
  }

  const timer = setInterval(() => {
    if (document.visibilityState === "visible" && (stream.state !== "open" || silent())) look();
  }, EVERY);
  look();

  return {
    title: () => row?.name || project(row?.project_id)?.name || "Pi",
    project: () => row?.project_id,
    up: () => (row?.project_id ? to.project(row.project_id) : "#/"),
    dismiss() {
      if (help || matches().length) { hide(); return true; }
      if (resume) { resume = false; draw(); return true; }
      if (signIn) { closeSignIn(); draw(); return true; }
      if (!side.open) return false;
      side.back();
      return true;
    },
    watches: () => `session=${encodeURIComponent(id)}`,
    render() {
      // The place of the reader is taken now and set right once all of it is drawn.
      held = place.hold();
      const came = coming;
      coming = [];
      came.forEach(take);
      if (last) current();
      const failed = error && h("div.failed", null, gone() ? note("warn", "This conversation is not open in any Pi now.", elsewhere())
        : silent() ? note("warn", "No answer now: ", error.message, ". It is asked again every few seconds.")
        : (error.kind !== "network" || !row) && note("bad", row ? "Could not refresh: " : "Could not load this: ", error.message, "."),
      !gone() && !silent() && (error.kind !== "network" || !row) && button("Try again", () => look()));
      const left = gone() && box.r.draft.trim() && box.r.project;
      // The parts below stay the same ones whatever comes and goes, or the box would lose the focus.
      const allowed = reads() === false && use("/overview").data?.terminal === true && !gone() && !row?.twice;
      if (side.covers) box.closeVoice();
      const aside = side.render(allowed, id, active());
      return h("div", { class: side.open ? "with-console" : null, "data-key": `desk ${id}` },
        h("div.talk", { "data-key": `talk ${id}` },
        head(),
        h("div", { "data-key": "early" }, row && earlier && (paged
          ? [note("bad", "Could not load what was before: ", paged.message, "."), button("Retry earlier messages", page)]
          : paging && h("p.quiet", { role: "status" }, "Loading\u2026"))),
        h("div", { "data-key": "list", "data-slot": "talk", role: "region", "aria-label": "Conversation" }),
        h("div.mines", { "data-key": "mine" }, (row || gone()) && box.messages({ idle: row?.state === "idle", off: gone() || row.twice || !!switching })),
        h("div", { "data-key": "failed" }, failed || (!row && h("p.note.quiet", { role: "status" }, "Loading\u2026")),
          !row && gone() && box.text() && [note("quiet", "What you had written here:"), h("p.words", null, box.text())],
          left && h("div.tools", null, button("Take your words to the project", () => bring(id, left))),
          row && !list.size && !error && note("quiet", "Nothing has been said yet.")),
        row && writing()), aside);
    },
    /// At the end, where that is followed.
    eye: () => (place.follow ? document.documentElement.scrollHeight : undefined),
    drawn(main) {
      const at = main.querySelector('[data-slot="talk"]');
      if (at && slot.parentNode !== at) at.replaceChildren(slot);
      if (row) box.drawn(main);
      if (picker) for (const field of main.querySelectorAll("#model-picker select")) field.value = picker[field.dataset.field];
      if (reveal) {
        reveal = false;
        const on = main.querySelector(".commands [aria-current]");
        const list = on?.parentNode;
        if (list) list.scrollTop = Math.min(on.offsetTop, Math.max(list.scrollTop, on.offsetTop + on.offsetHeight - list.clientHeight));
      }
      side.drawn(main);
      if (inPanel !== side.open) {
        inPanel = side.open;
        // Words that were put into the box have the focus there.
        if (inPanel || document.activeElement !== box.el) main.querySelector(inPanel ? '.console-head [aria-pressed="true"]' : `.top [data-tab="${side.tab}"]`)?.focus?.({ preventScroll: true });
      }
      if (place.follow) place.end();
      else held();
      older();
    },
    event(name, e) {
      side.event(name, e);
      // A Pi that came or went may have had this conversation open too.
      if (name === "talk" ? e.id === id : name === "sessions") look();
    },
    reset() { look(); },
    close() {
      closed = true;
      clearInterval(timer);
      clearTimeout(due);
      for (const [name, hear] of Object.entries(listeners)) removeEventListener(name, hear);
      opening.close();
      closeSignIn();
      box.closeVoice();
      side.close();
      place.close();
    },
  };
}
