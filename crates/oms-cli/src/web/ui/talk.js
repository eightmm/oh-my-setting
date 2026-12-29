// A conversation that is open in Pi: what was said, what Pi writes now, and the box to write to it.
import { clean, count, h, known, morph, some, stamp } from "./dom.js";
import { act, get, use } from "./api.js";
import { button } from "./act.js";
import { stream } from "./live.js";
import { markdown } from "./md.js";
import { choice, mark, note, project, reads, state, tell, title, to } from "./parts.js";
import { Box } from "./box.js";

const PAGE = 50;
/// Entries held at once: those at the other end go, and are asked for again.
const HELD = 500;
/// Without a stream, or while Pi does not answer, it is looked at this often.
const EVERY = 5000;

const clock = (at) => {
  const all = stamp(at);
  return h("time", { title: all }, all.slice(0, 10) === stamp(Date.now() / 1000).slice(0, 10) ? all.slice(11, 16) : all.slice(0, 16));
};
const first = (text) => clean(text).trim().split("\n", 1)[0].slice(0, 200);
const more = (e) => [
  e.cut > 0 && h("p.quiet", null, `${count(e.cut)} bytes more are not shown here.`),
  e.images > 0 && h("p.quiet", null, `${some(e.images, "picture")}, not shown here.`)];
const code = (text, label) => h("pre", { tabindex: "0", role: "region", "aria-label": label }, text);

/// One call of a tool, to which its result comes later.
class Call {
  constructor({ id, name, args }) {
    this.id = id;
    this.at = h("span.at", null, mark("dash", "no result"));
    this.out = h("div");
    this.el = h("details.call", null, h("summary", null, this.at, " ", h("b", null, name), " ", h("span.args", null, first(args))),
      args && code(args, `What ${name} was called with`), this.out);
  }
  works(now) {
    if (this.now === now) return;
    this.now = now;
    this.at.replaceChildren(now ? mark("half", "running") : mark("dash", "no result"));
  }
  fill(e) {
    this.at.replaceChildren(mark(...(e.failed ? ["cross", "failed"] : ["disc", "done"])));
    this.out.replaceChildren(...result(e));
  }
}
const result = (e) => [e.text ? code(e.text, `What ${e.tool} answered`) : h("p.quiet", null, "It answered nothing."), ...more(e).filter(Boolean)];
const folded = (e, what, ...body) => h("details.call", null, h("summary", null, what), body);

const WHO = { user: "You", assistant: "Pi" };

/// The entries of a conversation, oldest first. Each is made once: what the reader opened stays open.
class Entries {
  constructor() {
    this.el = h("ol.entries");
    this.clear();
  }
  clear() {
    this.items = new Map(); // by id: {e, el, calls, said}; `el` is null for a result that stands with its call
    this.calls = new Map(); // that have no result yet
    this.sent = new Set(); // ids of the messages from the web
    this.el.replaceChildren();
  }
  get size() { return this.items.size; }
  get first() { return this.items.keys().next().value; }
  get last() { return [...this.items.keys()].at(-1); }

  make(e, calls) {
    const item = { e, el: null, calls: [], said: null };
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
    const body = {
      user: () => [e.text && h("p.words", null, e.text), more(e), item.said],
      assistant: () => [e.text && markdown(e.text, true), more(e), item.calls.map((c) => c.el),
        e.error && h("p.note", { class: e.error === "stopped" ? "warn" : "bad" }, e.error === "stopped" ? "Stopped." : e.error)],
      tool: () => folded(e, [mark(...(e.failed ? ["cross", "failed"] : ["disc", "done"])), " ", h("b", null, e.tool)], result(e)),
      command: () => folded(e, ["In the terminal: ", h("code", null, first(e.text))], code(e.text, "Command and output"), more(e)),
      summary: () => folded(e, "Summary of what was said before", markdown(e.text), more(e)),
    }[e.kind];
    item.el = h("li", { class: e.kind, "data-key": e.id },
      WHO[e.kind] && h("p.who", null, h("b", null, WHO[e.kind]), " ", clock(e.at)),
      // Notes, and kinds that this page does not know yet.
      body ? body() : [h("p.quiet", null, e.text), more(e)]);
    return item;
  }

  /// The newest page: what is held already stays the same node.
  set(entries) {
    const had = this.items;
    this.clear();
    for (const e of entries) {
      const item = had.get(e.id);
      // A result whose call is not on this page stands by itself.
      if (!item || (!item.el && !this.calls.has(e.call))) continue;
      this.items.set(e.id, item);
      for (const c of item.calls) this.calls.set(c.id, c);
      if (e.web) this.sent.add(e.web);
      if (!item.el) this.calls.delete(e.call);
    }
    const kept = this.items;
    this.items = new Map();
    for (const e of entries) this.put(kept.get(e.id) ?? this.make(e, this.calls));
  }
  put(item) {
    this.items.set(item.e.id, item);
    if (item.el) this.el.append(item.el);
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
      const call = item.el && calls.get(item.e.call);
      if (!call) continue;
      call.fill(item.e);
      call.el.open = item.el.querySelector("details").open;
      item.el.remove();
      item.el = null;
    }
    this.items = new Map([...items.map((i) => [i.e.id, i]), ...this.items]);
    this.el.prepend(...items.map((i) => i.el).filter(Boolean));
  }
  /// Takes entries away at the start or at the end until HELD are left.
  trim(start) {
    const all = [...this.items.values()];
    let n = all.length - HELD;
    if (n <= 0) return false;
    // Not a call without its results, which would be held and not seen.
    while (start && n < all.length && !all[n].el) n++;
    for (const item of start ? all.slice(0, n) : all.slice(-n)) {
      this.items.delete(item.e.id);
      this.sent.delete(item.e.web);
      item.el?.remove();
      for (const c of item.calls) this.calls.delete(c.id);
    }
    return true;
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
  constructor(list, changed) {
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
    const scrolled = () => { if (this.look()) changed(); };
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
    const seen = [...this.list.children].find((c) => c.getBoundingClientRect().bottom > 60);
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
  const list = new Entries();
  const now = h("div.now"); // what is written and done at this moment
  const slot = h("div", null, list.el, now);
  const place = new Place(list.el, draw);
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
  let paged = null; // why an earlier page did not come
  let closed = false;
  let when = "now";
  let stopping = null; // {turn, tone, text}
  let held = null;
  const box = new Box(id, `${path}/send`, draw, { twice: true, look: () => look(), goes: () => newest() });

  const gone = () => error?.status === 404;
  const silent = () => error?.status === 503 && error.told;

  /// Asks for what is new. One at a time: what is told meanwhile is looked at once more.
  async function look(newest) {
    if (closed) return;
    if (busy) { again = true; return; }
    busy = true;
    const from = newest ? undefined : list.last;
    const n = box.begin();
    try {
      const got = await get(`${path}?limit=${apart && !newest ? 1 : PAGE}${from && !apart ? `&after=${encodeURIComponent(from)}` : ""}`);
      if (!closed) {
        const before = row?.state;
        error = null;
        row = got.session;
        last = got;
        box.boot = row.boot;
        coming.push({ got, from, newest });
        box.learn(n, got.sent, (m) => list.sent.has(m) || got.entries.some((e) => e.web === m));
        if (stopping && row.turn !== stopping.turn || row.state !== "working") stopping = null;
        if (before && before !== row.state) tell({ idle: "Pi is done.", working: "Pi works.", asking: "Pi waits for an answer in its terminal." }[row.state] ?? `Pi is ${row.state}.`);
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

  async function page() {
    const from = earlier;
    paging = true;
    paged = null;
    draw();
    try {
      const got = await get(`${path}?limit=${PAGE}&before=${encodeURIComponent(from)}`);
      if (from === earlier) coming.push(got.reset ? { got, newest: true } : { got, before: true });
    } catch (e) { paged = e; }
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
    const busy = new Set(last.tools.map((t) => t.id));
    for (const c of list.calls.values()) c.works(busy.has(c.id));
    list.tell(last.sent, row.state === "working");
    const others = last.tools.filter((t) => !list.calls.has(t.id));
    morph(now, h("div.now", null,
      last.live && h("div.assistant", { "data-key": "live" }, h("p.who", null, h("b", null, "Pi"), " ", h("span.quiet", null, "writes")),
        last.live.cut > 0 && h("p.quiet", null, `The first ${count(last.live.cut)} bytes are not shown until it is done.`), markdown(last.live.text, true)),
      others.map((t) => h("p.call", { "data-key": t.id }, mark("half", "running"), " ", h("b", null, t.name), " ", h("span.args", null, first(t.args))))));
  }

  async function stop() {
    const { turn, boot } = row;
    stopping = { turn, tone: "quiet", text: "Asking Pi to stop\u2026" };
    draw();
    try {
      const { result, why } = await act(`${path}/stop`, { turn, boot });
      stopping = result === "asked" ? { turn, tone: "quiet", text: "Pi was asked to stop." }
        : result === "ended" ? { turn, tone: "quiet", text: "That turn had ended already." }
        : { turn, tone: "warn", text: `It was not stopped: ${why ?? "another conversation is open there now"}.` };
    } catch (e) {
      stopping = { turn, tone: "warn", text: e.told && e.status !== 504 ? `It was not stopped: ${e.message}.` : "No answer came. Pi may have been asked to stop." };
    }
    draw();
    look();
  }

  /// Goes to the end, where a message that is sent and what becomes of it stand.
  function newest() {
    fresh = 0;
    if (apart) look(true);
    else { place.end(); draw(); }
  }

  function elsewhere() {
    const now = row && use("/sessions").data?.sessions.find((s) => s.pid === row.pid && s.id !== id);
    return now && [" Pi went on to ", h("a", { href: to.session(now.id) }, now.name || "another conversation"), "."];
  }

  /// What stands above the box, so that it is in view wherever the reader is.
  function standing() {
    const works = row.state === "working";
    const may = reads() === false && !gone() && !row.twice;
    return h("div.tools", { "data-key": "standing" },
      gone() ? mark("dash", "not open") : silent() ? mark("bang", "no answer") : state(row.state),
      works && may && choice("When Pi reads it", [["now", "Now"], ["after", "When it is done"]], when, (v) => { when = v; draw(); }),
      works && may && button("Stop", stop, stopping),
      (apart || !place.follow) && button(fresh ? `Newest (${count(fresh)} more)` : "Newest", newest));
  }

  function writing() {
    const read = reads();
    return h("div.box", { "data-key": `at ${id}` },
      standing(),
      h("div", { "data-key": "why" },
        !gone() && row.asks && row.state === "asking" && note("warn", "Pi waits for an answer in its terminal: ", h("b", null, row.asks.title || row.asks.kind)),
        !gone() && row.state === "busy" && note("quiet", `Pi takes no message now: ${known(row.why)}.`),
        stopping && note(stopping.tone, stopping.text),
        !gone() && row.twice && note("warn", "Open in two Pi processes; close one to write from here."),
        read && note("quiet", "This login only reads. ", h("code", null, "oms web link --control"), " prints one that may write.")),
      read === false && box.render({ label: "Message to Pi", hint: "Write to Pi", off: gone() || row.twice, when: () => (row.state === "working" ? when : "now") }));
  }

  function head() {
    const p = project(row.project_id);
    return h("p.about", { "data-key": "head" },
      row.project_id ? h("a", { href: to.project(row.project_id) }, p?.name ?? row.project_id) : h("code", null, row.directory),
      h("span", null, "model ", known(row.model)),
      row.terminal ? h("span", null, "in the terminal: ", h("code", null, `oms --session ${row.terminal}`)) : h("span", null, "in a terminal that OMS did not open"));
  }

  const timer = setInterval(() => {
    if (document.visibilityState === "visible" && (stream.state !== "open" || silent())) look();
  }, EVERY);
  look();

  return {
    title: () => row?.name || project(row?.project_id)?.name || "Pi",
    up: () => (row?.project_id ? to.project(row.project_id) : "#/"),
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
      const name = title(row?.name || "Conversation without a name");
      // The parts below stay the same ones whatever comes and goes, or the box would lose the focus.
      return h("div.talk", { "data-key": `talk ${id}` },
        h("div", { "data-key": "top" }, name, row && head()),
        h("div", { "data-key": "early" }, row && (earlier
          ? button(paging ? "Loading\u2026" : "Show earlier", page, paging) : list.size > 0 && h("p.quiet", null, "This is where it begins.")),
          paged && note("bad", "Could not load what was before: ", paged.message, ".")),
        h("div", { "data-key": "list", "data-slot": "talk", role: "region", "aria-label": "Conversation" }),
        h("div.mines", { "data-key": "mine" }, (row || gone()) && box.messages({ idle: row?.state === "idle", off: gone() || row.twice })),
        h("div", { "data-key": "failed" }, failed || (!row && h("p.note.quiet", { role: "status" }, "Loading\u2026")),
          !row && gone() && box.text() && [note("quiet", "What you had written here:"), h("p.words", null, box.text())],
          row && !list.size && !error && note("quiet", "Nothing has been said yet.")),
        row && writing());
    },
    drawn(main) {
      const at = main.querySelector('[data-slot="talk"]');
      if (at && slot.parentNode !== at) at.replaceChildren(slot);
      if (row) box.drawn(main);
      if (place.follow) place.end();
      else held();
    },
    event(name, e) {
      // A Pi that came or went may have had this conversation open too.
      if (name === "talk" ? e.id === id : name === "sessions") look();
    },
    reset() { look(); },
    close() {
      closed = true;
      clearInterval(timer);
      place.close();
    },
  };
}
