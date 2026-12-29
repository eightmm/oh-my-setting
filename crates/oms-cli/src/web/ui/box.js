// The box that writes to a Pi session or a worker, and what became of each message sent from it.
// A message is sent when the user says so and never again by itself. The draft and what is not
// settled stay in this tab: through a redraw, a reload and a login.
import { count, h } from "./dom.js";
import { post } from "./api.js";
import { button } from "./act.js";
import { note, tell } from "./parts.js";
import { MOST as PICTURES, added, give } from "./shown.js";
import { Voice } from "./voice.js";

/// The most that the server takes at once.
const LONGEST = 16 * 1024;
/// The server gives up after 10 s.
const WAIT = 20_000;
/// Boxes whose text is kept, and messages of one that are not settled.
const MOST = 40;
const OPEN = 32;

// ---- What is kept: {draft, put, project, pictures, id, said, sent: [{id, text, pictures, when, boot, at, state, why, queued, doubt}]}

const PLACE = "oms-box ";
const kept = new Map();
try {
  for (const name of Object.keys(sessionStorage).filter((k) => k.startsWith(PLACE)))
    kept.set(name.slice(PLACE.length), JSON.parse(sessionStorage.getItem(name)));
} catch { /* then nothing was kept */ }
/// Messages on their way now. One that was so before a reload may have arrived.
const flying = new Set();
for (const { sent } of kept.values()) for (const m of sent) {
  m.after = 0;
  if (m.state === "sending") Object.assign(m, { state: "unsure", doubt: true });
}
/// Pictures on their way to a box, also while its conversation is not on the page.
const adding = new Map();
/// Looks at what is known of messages, numbered as they begin.
let looks = 0;

const empty = (r) => !r.draft && !r.pictures?.length && !r.sent.length;
function keep(key) {
  const r = kept.get(key);
  try {
    if (!empty(r)) sessionStorage.setItem(PLACE + key, JSON.stringify(r));
    else sessionStorage.removeItem(PLACE + key);
  } catch { /* it then lasts until the page is closed */ }
}

function record(key) {
  // The one used last stands last.
  const r = kept.get(key) ?? { draft: "", id: null, said: null, sent: [] };
  kept.delete(key);
  kept.set(key, r);
  if (kept.size > MOST) {
    const all = [...kept].slice(0, -1);
    const [old] = all.find(([, o]) => empty(o)) ?? all.find(([, o]) => !o.sent.some((m) => flying.has(m.id))) ?? [];
    kept.delete(old);
    try { sessionStorage.removeItem(PLACE + old); } catch { /* as above */ }
  }
  return r;
}

/// A login clears what the browser kept.
export const putBack = () => [...kept.keys()].forEach(keep);
/// Who logs out leaves no text behind.
export function drop() {
  for (const key of kept.keys()) try { sessionStorage.removeItem(PLACE + key); } catch { /* as above */ }
  kept.clear();
}

let ready = null; // the box to write in next
/// Puts words into a box, after what stands there. The user sends them. Those that were only proposed,
/// for a `project`, make room for the next proposal as long as nobody changed them.
export function write(key, words, project) {
  const r = record(key);
  const before = r.draft;
  const rest = project && r.put && before.endsWith(r.put) ? before.slice(0, -r.put.length).trimEnd() : before;
  r.draft = (project ? rest.includes(words) : rest.endsWith(words)) ? rest : join(rest, words);
  if (r.draft !== before) r.id = null;
  r.put = project && r.draft !== rest ? words : null;
  if (project) r.project = project;
  keep(key);
  ready = key;
}
/// Takes what stands in one box to another.
export function move(from, to, project) {
  const r = record(from);
  const { draft, put } = r;
  Object.assign(r, { draft: "", id: null, said: null });
  keep(from);
  write(to, draft, put === draft ? project : null);
}
const join = (a, b) => (a.trim() ? `${a}\n\n${b}` : b);

// ---- What is said of a message

const sentence = (why) => String(why ?? "for no reason that was told").replace(/[.\s]+$/, "");
const AGAIN = "If you send it once more, it may arrive twice.";

/// Its tone and words, and what can be done: `again` sends the same one, `back` makes a new one of it.
function said(m, idle) {
  switch (m.state) {
    case "sending": return ["quiet", "Sending\u2026"];
    case "handed": return ["quiet", !m.queued ? "Pi has it." : idle ? "Pi keeps it and reads it with the next message."
      : `Pi has it and reads it ${m.when === "after" ? "when it is done" : "after its current step"}.`];
    case "delivered": return ["quiet", "In the conversation."];
    case "begun": return ["quiet", "Pi answers."];
    case "returned": return ["warn", `Taken back into the terminal's input line; it may have been sent from there. ${AGAIN}`, "back"];
    case "lost": return ["bad", `Not delivered: ${sentence(m.why)}.`, "back"];
    case "unknown": return ["warn", `Not known whether it arrived${m.why ? `: ${sentence(m.why)}` : ""}. ${AGAIN}`, "back"];
    case "unsure": return m.looked ? ["warn", `Not known whether it arrived. ${m.why ? `The last try was not sent: ${sentence(m.why)}. ` : ""}\u201cSend again\u201d sends the same one, not a second.`, "again"]
      : ["quiet", "No answer came. Looking whether it arrived\u2026"];
    // Of a worker.
    case "queued": return ["quiet", "Kept for its prompt, which has not been sent yet."];
    case "in_prompt": return ["good", "It is in the worker's prompt."];
    case "sent": return ["quiet", "Given to the worker. It has not shown that it read it."];
    case "acknowledged": return ["good", "The worker took it in."];
    default: return ["warn", `Its state is \u201c${m.state}\u201d, which this page does not know.`, "back"];
  }
}
/// Nothing more comes of these.
const DONE = ["delivered", "begun"];
/// Nor of these: they are shown until the worker is told something else.
const TOLD = ["in_prompt", "acknowledged"];
/// What was not taken: the text goes back into the box.
const NOT = ["refused", "rejected", "unsupported"];

const random = () => [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
/// Only OMS itself can say that nothing was sent: before that it answers 503, and 504 after it.
const surely = (e) => e.told && (e.status === 503 || (e.status >= 400 && e.status < 500));

export class Box {
  /// `twice` is for a session: it takes `when`, and with `first` finds out whether another Pi may
  /// have had the message. `look` is called when it is worth asking what is known now, and `goes`
  /// when the user sends what stands in the box.
  constructor(key, path, draw, { twice = false, look = () => {}, goes = () => {} } = {}) {
    Object.assign(this, { key, path, draw, twice, look, goes, boot: null });
    if (twice) this.voice = new Voice(draw, (words) => this.dictated(words), LONGEST);
    this.el = null; // the text field in the page
    this.rows = 1;
    this.fitted = null; // the text and the room that `rows` is of
    this.composing = false;
    this.told = null; // of what it was said aloud last
    this.arrived = false;
    this.idle = false;
    this.sees = undefined; // whether pictures can be given, null where Pi is too old for it
  }

  get dictating() { return Boolean(this.voice?.rec || this.pendingWords); }

  closeVoice() {
    this.voice?.close();
    this.pendingWords = null;
    clearTimeout(this.afterComposition);
  }

  dictated(words) {
    if (this.composing) { this.pendingWords = words; return; }
    this.pendingWords = null;
    const { r } = this;
    const text = r.draft + (r.draft && !/\s$/.test(r.draft) ? " " : "") + words;
    if (bytes(text) > LONGEST) {
      r.said = "Dictation not added: the draft would exceed 16 KiB.";
      return;
    }
    Object.assign(r, { draft: text, id: null });
    keep(this.key);
  }

  /// The project of its conversation, which nobody can ask for once that is closed.
  of(project) {
    const { r } = this;
    if (!project || r.project === project) return;
    r.project = project;
    keep(this.key);
  }

  get adding() { return adding.get(this.key) ?? 0; }

  get r() { return record(this.key); }
  get way() { return this.r.sent.find((m) => flying.has(m.id)); }

  /// What stands in the box: while it is sent for the first time, the message itself.
  text() {
    const m = this.way;
    return m && !m.doubt ? m.text : this.r.draft;
  }

  /// A press of the button, or Ctrl+Enter. A syllable that is still composed is ended first.
  async press(when) {
    if (this.dictating) return;
    if (this.composing) {
      this.el.blur();
      await new Promise((r) => setTimeout(r));
      if (this.composing) return;
    }
    const { r } = this;
    if (this.dictating || this.way || this.adding || !r.draft.trim() || bytes(r.draft) > LONGEST) return;
    if (this.command && /^[!/]/.test(r.draft.trim())) {
      const word = r.draft.trim();
      const run = this.command(word);
      if (run) Object.assign(r, { draft: "", id: null, said: null });
      else r.said = "Not sent. Use /help for web commands or run this in a terminal.";
      keep(this.key);
      run?.();
      this.draw();
      return;
    }
    r.sent = r.sent.filter((m) => !TOLD.includes(m.state));
    if (r.sent.length >= OPEN) {
      r.said = `Not sent: ${OPEN} messages above are not settled. Put one aside first.`;
      keep(this.key);
      this.draw();
      return;
    }
    const m = { id: r.id ?? random(), text: r.draft, ...(r.pictures?.length && { pictures: r.pictures }), at: Date.now(), ...(this.twice && { when, boot: this.boot }) };
    r.sent.push(m);
    Object.assign(r, { draft: "", pictures: [], id: null, said: null });
    this.goes();
    await this.send(m);
  }

  /// Sends it once. An `m.doubt` tells that an earlier try may have arrived.
  async send(m) {
    if (this.way) return;
    const { r } = this;
    flying.add(m.id);
    m.state = "sending";
    keep(this.key);
    this.draw();
    const first = this.twice && m.doubt && { boot: m.boot, age: Math.max(0, Math.floor((Date.now() - m.at) / 1000)) };
    let got = null;
    let failed = null;
    try {
      got = await post(this.path, { id: m.id, text: m.text, ...(this.twice && { when: m.when }), ...(first && { first }), ...(m.pictures && { pictures: m.pictures.map((p) => p.id) }) }, { "X-OMS-Act": "1" }, WAIT);
    } catch (e) { failed = e; }
    flying.delete(m.id);
    m.after = looks;
    // Logged out, or found in the conversation meanwhile.
    if (kept.get(this.key) !== r || !r.sent.includes(m)) return;
    if (failed && surely(failed)) this.not(m, failed.message, m.doubt);
    else if (!got?.result) Object.assign(m, { state: "unsure", doubt: true, looked: false, why: null });
    else if (got.result !== "elsewhere") this.take(m, got.result, got);
    else if (got.was) this.take(m, got.was.state, got.was);
    else this.not(m, "another conversation is open there now", m.doubt);
    keep(this.key);
    this.draw();
    this.look();
  }

  take(m, state, { why = null, queued = m.queued } = {}) {
    if (NOT.includes(state)) this.not(m, why, false, state !== "refused");
    else Object.assign(m, { state, why, queued, doubt: false });
  }

  /// This try was not sent. What an earlier one did is still not known, if there was one.
  not(m, why, doubt, fresh) {
    if (doubt) {
      Object.assign(m, { state: "unsure", looked: true, why });
      return;
    }
    const room = this.back(m);
    const same = this.r.draft === m.text && (this.r.pictures?.length ?? 0) === (m.pictures?.length ?? 0);
    Object.assign(this.r, { id: fresh || !same ? null : m.id, said: `Not sent: ${sentence(why)}.${room}` });
  }

  /// Its text goes back into the box, as a new message. Gives a sentence on what found no room.
  back(m) {
    const { r } = this;
    this.aside(m);
    r.draft = r.draft.trim() ? join(m.text, r.draft) : m.text;
    const pictures = [...(m.pictures ?? []), ...(r.pictures ?? [])];
    r.pictures = pictures.slice(0, PICTURES);
    r.id = null;
    return pictures.length > PICTURES ? ` ${pictures.length - PICTURES} of the pictures found no room: at most ${PICTURES} go with one message.` : "";
  }

  /// Takes pictures that were pasted, chosen or taken with the camera.
  async add(files) {
    const { r } = this;
    const all = [...files].filter((f) => f.type.startsWith("image/"));
    if (!all.length || this.way) return;
    const say = (why) => { r.said = why; keep(this.key); this.draw(); };
    if (!this.sees) return say(this.sees === null ? "This Pi takes no pictures yet: type /reload in its terminal." : "The model of this conversation sees no pictures.");
    const room = PICTURES - (r.pictures?.length ?? 0) - this.adding;
    const now = all.slice(0, Math.max(0, room));
    r.said = now.length < all.length ? `At most ${PICTURES} pictures go with one message.` : null;
    adding.set(this.key, this.adding + now.length);
    this.draw();
    // One after the other: a phone has little memory.
    for (const f of now) {
      try {
        const { id, width, height } = await give(f);
        r.pictures = [...(r.pictures ?? []), { id, width, height }];
        r.id = null;
      } catch (e) { r.said = `The picture was not added: ${sentence(e.message)}.`; }
      adding.set(this.key, this.adding - 1);
      if (kept.get(this.key) === r) keep(this.key);
      this.draw();
    }
  }
  aside(m) { this.r.sent = this.r.sent.filter((o) => o !== m); }

  /// Called when a look begins; what it gives is passed to `learn` with this number.
  begin() { return ++looks; }

  /// What a look says: `sent` are the messages that are known there, and `has` tells whether one
  /// is in the conversation. Only a look that began after the last try can show that one is missing;
  /// without an answer `sent` is null.
  learn(look, sent, has = () => false) {
    const { r } = this;
    const before = JSON.stringify(r.sent);
    for (const m of [...r.sent]) {
      const known = sent?.find((s) => s.id === m.id);
      if (has(m.id) || DONE.includes(known?.state)) {
        this.aside(m);
        this.arrived = true;
      }
      else if (known) Object.assign(m, { state: known.state, why: known.why ?? null, queued: known.queued, doubt: false });
      else if (!flying.has(m.id) && look > (m.after ?? 0) && (m.state === "unsure" || (sent && m.state === "handed")))
        Object.assign(m, { state: "unsure", doubt: true, looked: true });
    }
    if (JSON.stringify(r.sent) !== before) keep(this.key);
  }

  /// The messages that are not settled, oldest first.
  messages({ idle = false, off = false } = {}) {
    const { r } = this;
    this.idle = idle;
    return r.sent.filter((m) => m !== this.way || m.doubt).map((m) => {
      const [tone, text, offer] = said(m, idle);
      const act = (go) => () => { go(); keep(this.key); this.draw(); };
      return h("div.mine", { "data-key": m.id },
        h("p.words", null, m.text),
        added(m.pictures),
        note(tone, text),
        (offer || DONE.includes(m.state) || !this.twice) && m.state !== "sending" && h("div.tools", null,
          offer === "again" && button("Send again", () => this.send(m), off || this.way || this.dictating),
          offer === "back" && button("Back into the box", act(() => { r.said = this.back(m).trim() || null; }), this.way),
          button(offer ? "Put aside" : "Close", act(() => this.aside(m)))));
    });
  }

  /// Nothing can be sent while it is `off`. `when` is asked at the moment of sending.
  render({ label, hint, name = "Send", off = false, when = () => "now", sees, foot }) {
    const { r, way } = this;
    this.sees = sees;
    const pictures = way && !way.doubt ? way.pictures : r.pictures;
    const text = this.text();
    const size = bytes(text);
    const long = size > LONGEST && `This is ${count(size)} bytes. At most ${count(LONGEST)} go at once.`;
    const none = pictures?.length > 0 && !text.trim() && "Say what Pi should do with it.";
    if (off || way) this.closeVoice();
    const voice = !off && this.voice;
    const waits = Boolean(way || this.pendingWords);
    return h("div.write", { "data-key": `box ${this.key}`, class: sees ? "sees" : null },
      added(pictures, !way && ((p, e) => {
        r.pictures = r.pictures.filter((o) => o !== p);
        r.id = null;
        keep(this.key);
        this.draw();
        // The button is gone: by the keyboard one goes on in the box.
        if (!e.detail) this.el.focus();
      })),
      h("textarea", { "aria-label": label, placeholder: hint, rows: this.rows, value: text, readonly: Boolean(way), spellcheck: "false", "aria-keyshortcuts": "Control+Enter Meta+Enter",
        oninput: (e) => {
          const { r } = this;
          r.draft = e.target.value;
          // Other words are another message.
          r.id = null;
          if (!r.draft) r.said = null;
          keep(this.key);
          this.draw();
        },
        onkeydown: (e) => {
          // 229: a key that the input method took, in browsers that do not say so.
          if (e.key !== "Enter" || !(e.ctrlKey || e.metaKey) || e.isComposing || e.keyCode === 229) return;
          e.preventDefault();
          if (!off) this.press(when());
        } }),
      h("div.bar", null,
        sees && h("label.add", { title: "Add pictures" }, h("span", { "aria-hidden": "true" }, "+"),
          h("input", { type: "file", accept: "image/*", multiple: true, "aria-label": "Add pictures", disabled: Boolean(way),
            onchange: (e) => { const all = [...e.target.files]; e.target.value = ""; this.add(all); } })),
        foot || h("span.standing"),
        voice && voice.trigger(waits),
        h("button.main", { type: "button", "aria-disabled": off || way || this.dictating || this.adding || long || !text.trim() ? "true" : null, onclick: () => { if (!off) this.press(when()); } }, name)),
      voice && !waits && voice.panel(),
      h("div.word", null, way && !way.doubt ? note("quiet", "Sending\u2026") : long ? note("bad", long) : r.said ? note("warn", r.said) : this.adding ? note("quiet", "Adding the picture\u2026") : none ? note("quiet", none) : null));
  }

  /// As many lines as the text takes, up to half of what is seen of the page.
  fit() {
    const { el } = this;
    const seen = globalThis.visualViewport?.height ?? innerHeight;
    const now = [el.clientWidth, seen, el.value].join(" ");
    if (now === this.fitted) return;
    this.fitted = now;
    const y = scrollY;
    el.rows = 1;
    const style = getComputedStyle(el);
    const [line, above, below] = [style.lineHeight, style.paddingTop, style.paddingBottom].map(parseFloat);
    const lines = (high) => (high - above - below) / line;
    el.rows = this.rows = Math.max(1, Math.min(Math.round(lines(el.scrollHeight)), Math.floor(lines(seen / 2))));
    // The page was shorter for a moment.
    if (scrollY !== y) scrollTo(0, y);
  }

  /// Brings the field in the page up to date: a redraw leaves alone what was typed in it.
  drawn(main) {
    const el = main.querySelector(".write textarea");
    if (el && el !== this.el) {
      this.composing = false;
      el.addEventListener("compositionstart", () => { this.composing = true; });
      el.addEventListener("compositionend", () => {
        this.composing = false;
        // The IME's last input event may come after compositionend.
        if (this.pendingWords) this.afterComposition = setTimeout(() => {
          if (this.pendingWords) { this.dictated(this.pendingWords); this.draw(); }
        });
      });
      // Words that come with a picture of themselves, as from a table, stay words.
      if (this.twice) el.addEventListener("paste", (e) => {
        const { files } = e.clipboardData;
        if (!files.length || e.clipboardData.getData("text/plain")) return;
        e.preventDefault();
        this.add(files);
      });
    }
    this.el = el;
    if (el && !this.composing && el.value !== this.text()) el.value = this.text();
    if (el) this.fit();
    if (el && ready === this.key) {
      ready = null;
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
      // What was proposed is read before it is sent, and what one begins oneself is written on.
      el.scrollTop = this.r.put && this.r.put === this.r.draft ? 0 : el.scrollHeight;
    }
    this.aloud();
  }

  /// Says it when a message has come further.
  aloud() {
    const all = this.r.sent.map((m) => `${m.id} ${m.state}`).join() + (this.r.said ?? "");
    if (this.told !== null && all !== this.told) {
      const last = this.r.sent.at(-1);
      const words = this.r.said ?? (this.arrived ? "In the conversation." : last && said(last, this.idle)[1]);
      if (words) tell(words);
    }
    this.told = all;
    this.arrived = false;
  }
}

const bytes = (text) => new TextEncoder().encode(text).length;
