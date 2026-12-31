// The box that writes to a Pi session or a worker, and what became of each message sent from it.
// A message is sent when the user says so and never again by itself. The draft and what is not
// settled stay in this tab: through a redraw, a reload and a login.
import { count, h } from "./dom.js";
import { MESSAGE, post } from "./api.js";
import { button } from "./act.js";
import { note, tell } from "./parts.js";
import { MOST as PICTURES, added, give } from "./shown.js";
import { Voice } from "./voice.js";

const memoryOnly = new WeakSet();
/// The server gives up after 10 s.
const WAIT = 20_000;
/// Boxes whose text is kept, and messages of one that are not settled.
const MOST = 40;
const OPEN = 32;

/// Never scan an entire long message just to show its first four lines.
export function previewWords(text) {
  const head = text.slice(0, 280).split(/\r\n?|\n/, 5);
  if (head.length <= 4 && text.length <= 280) return null;
  return `${head.slice(0, 4).join("\n").replace(/[\ud800-\udbff]$/, "").trimEnd()}…`;
}

// ---- What is kept: {draft, put, project, pictures, id, said, sent: [{id, text, pictures, when, boot, at, state, why, queued, doubt}]}
// Keep the existing draft key for attachments: an image has dimensions, another file has a name and size.

const PLACE = "oms-box ";
const kept = new Map();
try {
  for (const name of Object.keys(sessionStorage).filter((k) => k.startsWith(PLACE))) {
    try {
      const r = JSON.parse(sessionStorage.getItem(name));
      if (typeof r?.draft === "string" && Array.isArray(r.sent) && r.sent.every((m) => typeof m?.id === "string")
        && (r.pictures == null || Array.isArray(r.pictures))) kept.set(name.slice(PLACE.length), r);
    } catch { /* One damaged record must not hide other drafts. */ }
  }
} catch { /* session storage is unavailable */ }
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
  // Split drafts belong to a specific Pi boot and never go into sessionStorage.
  if (typeof key === "object") return;
  const r = kept.get(key);
  try {
    if (!empty(r)) sessionStorage.setItem(PLACE + key, JSON.stringify(r));
    else sessionStorage.removeItem(PLACE + key);
    memoryOnly.delete(r);
  } catch { if (r) memoryOnly.add(r); }
}

function record(key) {
  if (typeof key === "object") return key;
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

/// Navigation only needs to know whether a draft exists. Never expose its contents.
export function hasDraft(key) {
  const r = kept.get(key);
  return Boolean(r?.draft || r?.pictures?.length);
}

/// A login clears what the browser kept.
export const putBack = () => [...kept.keys()].forEach(keep);
/// Who logs out leaves no text behind.
export function drop() {
  try {
    // Include entries skipped during recovery, such as a damaged draft.
    for (const name of Object.keys(sessionStorage)) if (name.startsWith(PLACE)) sessionStorage.removeItem(name);
  } catch { /* as above */ }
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
// A handoff must not overwrite, exceed the limit, or race a pending send in the other box.
export function handoff(key, text) {
  const target = record(key);
  if (target.sent.some((m) => flying.has(m.id)) || bytes(join(target.draft, text)) > MESSAGE) return false;
  write(key, text);
  return true;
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
    this.limit = twice ? MESSAGE : 16 * 1024;
    if (twice) this.voice = new Voice(draw, (words) => this.dictated(words), this.limit);
    this.el = null; // the text field in the page
    this.rows = 1;
    this.fitted = null; // the text and the room that `rows` is of
    this.composing = false;
    this.sendClick = -Infinity;
    this.told = null; // of what it was said aloud last
    this.arrived = false;
    this.idle = false;
    this.sees = undefined; // whether pictures can be given, null where Pi is too old for it
    this.open = new WeakSet(); // pending bubbles; never part of the stored draft
  }

  discard() {
    this.closeVoice();
    Object.assign(this.r, { draft: "", pictures: [], sent: [], id: null, put: null, said: null });
    keep(this.key);
  }

  get dictating() { return Boolean(this.voice?.rec || this.pendingWords); }

  closeVoice() {
    this.voice?.close();
    this.pendingWords = null;
    clearTimeout(this.afterComposition);
  }

  dictated(words) {
    const { r } = this;
    const phrase = this.pendingWords ? `${this.pendingWords} ${words}` : words;
    const text = spoken(r.draft, phrase);
    if (bytes(text) > this.limit) return false;
    if (this.composing || this.pendingWords) { this.pendingWords = phrase; return true; }
    this.insert = this.past = null;
    Object.assign(r, { draft: text, id: null });
    keep(this.key);
    return true;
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
    return m && !m.doubt && !m.snapshot ? m.text : this.r.draft;
  }

  addPrompt(words, kind = "Prompt") {
    const { r } = this;
    if (!words) r.said = "Could not load the full prompt. Your draft is unchanged.";
    else if (r.draft.endsWith(words)) { ready = this.key; tell(`${kind} already in draft.`); }
    else if (bytes(join(r.draft, words)) > this.limit) r.said = `${kind} not added: the draft would exceed ${this.limit / 1024} KiB.`;
    else {
      const { draft, put } = r;
      this.past = r.said = null;
      write(this.key, words);
      this.insert = { draft, put, after: r.draft, kind };
      tell(`${kind} added to draft.`);
    }
    this.draw();
    return !!words && r.draft.endsWith(words);
  }

  // One local undo only. Never replace edits, a different draft, or its current attachments.
  undoInsert() {
    const { r, insert } = this;
    if (!insert || r.draft !== insert.after || this.off || this.way || this.composing || this.dictating) return;
    Object.assign(r, { draft: insert.draft, put: insert.put, id: null });
    this.insert = null;
    keep(this.key);
    ready = this.key;
    this.draw();
    tell("Draft restored.");
  }

  /// Browse only prompts already loaded in this conversation. Never keep another copy on disk.
  recall(e) {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return false;
    if (!this.history || this.way || this.dictating || this.adding || e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return false;
    const { r, el } = this;
    if (!r.draft && e.key === "ArrowUp") this.past = { words: ["", ...this.history()], at: 0 };
    const p = this.past;
    if (!p || p.words[p.at] !== r.draft || (r.draft && (el.selectionStart !== el.selectionEnd || el.selectionEnd !== r.draft.length))) return false;
    const at = p.at + (e.key === "ArrowUp" ? 1 : -1);
    if (at < 0 || at >= p.words.length) return false;
    p.at = at;
    Object.assign(r, { draft: p.words[at], put: null, id: null, said: null });
    keep(this.key);
    ready = this.key;
    this.draw();
    return true;
  }

  /// A slash shortcut never goes through the message queue, including on retry.
  shortcut(word) {
    if (this.off || this.way || this.adding || this.dictating || this.composing) return;
    const run = this.command(word);
    if (run) Object.assign(this.r, { draft: "", id: null, said: null });
    else this.r.said = "Not sent. Use /help for web commands or run this in Pi’s own terminal.";
    keep(this.key);
    run?.();
    this.draw();
  }

  /// A press of Send ends an unfinished syllable first; the IME keeps its own Enter.
  async press(when) {
    if (this.dictating) return;
    if (this.composing) {
      this.el.blur();
      await new Promise((r) => setTimeout(r));
      if (this.composing) return;
    }
    const { r } = this;
    if (this.dictating || this.way || this.adding || !r.draft.trim() || bytes(r.draft) > this.limit) return;
    if (this.off || r.busy) return;
    if (this.command && /^[!/]/.test(r.draft.trim())) return this.shortcut(r.draft.trim());
    if (this.targeted) return this.targeted();
    r.sent = r.sent.filter((m) => !TOLD.includes(m.state));
    if (r.sent.length >= OPEN) {
      r.said = `Not sent: ${OPEN} messages above are not settled. Put one aside first.`;
      keep(this.key);
      this.draw();
      return;
    }
    const m = { id: r.id ?? random(), text: r.draft, ...(r.pictures?.length && { pictures: r.pictures }), at: Date.now(), ...(this.twice && { when, boot: this.boot }) };
    r.sent.push(m);
    this.insert = this.past = null;
    Object.assign(r, { draft: "", pictures: [], id: null, said: null });
    this.goes();
    await this.send(m);
  }

  /// Only the receipt survives a reload. Neither the draft nor the retry queue holds terminal output.
  shareScreen(text, when) {
    if (this.targeted || !this.twice || this.off || this.way || this.adding || this.dictating || this.composing || this.r.sent.length >= OPEN) return false;
    if (!text || bytes(text) > this.limit) return false;
    const m = { id: random(), text: "Terminal snapshot", snapshot: true, at: Date.now(), when, boot: this.boot };
    this.r.said = null;
    this.r.sent.push(m);
    this.goes();
    void this.send(m, text);
    return true;
  }

  /// Sends it once. An `m.doubt` tells that an earlier try may have arrived.
  async send(m, snapshot) {
    if (this.way || (m.snapshot && !snapshot)) return;
    const { r } = this;
    flying.add(m.id);
    m.state = "sending";
    keep(this.key);
    this.draw();
    const first = this.twice && m.doubt && { boot: m.boot, age: Math.max(0, Math.floor((Date.now() - m.at) / 1000)) };
    let got = null;
    let failed = null;
    try {
      const body = { id: m.id, text: snapshot ?? m.text, ...(this.twice && { when: m.when }), ...(first && { first }) };
      for (const { id, name } of m.pictures ?? []) {
        if (name) (body.files ??= []).push({ id, name });
        else (body.pictures ??= []).push(id);
      }
      got = await post(this.path, body, { "X-OMS-Act": "1" }, WAIT);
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
    if (m.snapshot) {
      this.aside(m);
      this.r.said = `Terminal snapshot not sent: ${sentence(why)}.`;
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
    return pictures.length > PICTURES ? ` ${pictures.length - PICTURES} of the attachments found no room: at most ${PICTURES} go with one message.` : "";
  }

  /// Files share the picture queue and limit; the draft holds only references.
  async add(files) {
    if (!this.twice || this.off || this.way || !files.length) return;
    const { r } = this;
    const room = Math.max(0, PICTURES - (r.pictures?.length ?? 0) - this.adding);
    const now = Array.from({ length: Math.min(room, files.length) }, (_, i) => files[i]);
    r.said = now.length < files.length ? `At most ${PICTURES} attachments go with one message.` : null;
    if (now.length) adding.set(this.key, this.adding + now.length);
    this.draw();
    // One after the other: a phone has little memory.
    for (const f of now) {
      try {
        if (f.type.startsWith("image/") && !this.sees) throw Error(this.sees === null
          ? "This Pi takes no pictures yet: type /reload in its terminal" : "The model of this conversation sees no pictures");
        if ((this.key === r || kept.get(this.key) === r) && !this.off) {
          const item = await give(f);
          r.pictures = [...(r.pictures ?? []), item];
          r.id = null;
        }
      } catch (e) { r.said = `Not added: ${sentence(e.message)}.`; }
      if (this.adding <= 1) adding.delete(this.key);
      else adding.set(this.key, this.adding - 1);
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

  words(m) {
    const short = previewWords(m.text);
    if (!short) return h("p.words", { "data-key": "words" }, m.text);
    const open = this.open.has(m);
    return [
      h("p.words", { "data-key": "words", class: open ? "expanded" : null, tabindex: open ? "0" : null }, open ? m.text : short),
      h("button.words-toggle", {
        type: "button",
        "data-key": "toggle",
        "aria-expanded": String(open),
        onclick: () => {
          if (!this.open.delete(m)) this.open.add(m);
          this.draw();
        },
      }, open ? "Show less" : "Show more"),
    ];
  }

  /// The messages that are not settled, oldest first.
  messages({ idle = false, off = false } = {}) {
    const { r } = this;
    this.idle = idle;
    return r.sent.filter((m) => m !== this.way || m.doubt).map((m) => {
      const [tone, text, offer] = said(m, idle);
      const act = (go) => () => { go(); keep(this.key); this.draw(); };
      return h("div.mine", { "data-key": m.id },
        this.words(m),
        added(m.pictures),
        note(tone, m.snapshot && offer === "again" ? "Delivery uncertain. Check Pi before sharing again." : text),
        (offer || DONE.includes(m.state) || !this.twice) && m.state !== "sending" && h("div.tools", null,
          !m.snapshot && offer === "again" && button("Send again", () => this.send(m), off || this.way || this.dictating),
          !m.snapshot && offer === "back" && button("Back into the box", act(() => { r.said = this.back(m).trim() || null; }), this.way),
          button(offer ? "Put aside" : "Close", act(() => this.aside(m)))));
    });
  }

  /// Nothing can be sent while it is `off`. `when` is asked at the moment of sending.
  render({ label, hint, name = "Send", off = false, when = () => "now", sees, actions }) {
    const { r, way } = this;
    this.sees = sees;
    const pictures = way && !way.doubt && !way.snapshot ? way.pictures : r.pictures;
    const text = this.text();
    if (this.insert && r.draft !== this.insert.after) this.insert = null;
    // At most three UTF-8 bytes per code unit. Measure only near the limit.
    const left = this.limit - (text.length * 3 >= this.limit * 0.85 ? bytes(text) : 0);
    const cap = `${this.limit / 1024} KiB`;
    const long = left < 0 && `Over ${cap} by ${count(-left)} bytes. Shorten the message${this.twice ? " or attach a file" : ""}.`;
    const near = left >= 0 && left <= this.limit * 0.15 && `${count(left)} bytes left of ${cap} (≈${count(Math.floor(left / 3))} Korean characters).`;
    const none = pictures?.length > 0 && !text.trim() && "Say what Pi should do with it.";
    if (off || way) this.closeVoice();
    const voice = !off && this.voice;
    const waits = Boolean(way || this.pendingWords);
    this.off = off;
    const canAdd = this.twice && !off && !way;
    const drop = (e) => {
      if (!e.dataTransfer?.types.includes("Files")) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = canAdd ? "copy" : "none";
      e.currentTarget.classList.toggle("dropping", canAdd && e.type !== "drop");
      if (canAdd && e.type === "drop") this.add(e.dataTransfer.files);
    };
    const send = h("button.main", { type: "button", disabled: this.targeted && (off || this.sendBlocked || this.dictating || this.adding || !!long || !text.trim()), "aria-disabled": off || way || this.dictating || this.adding || long || !text.trim() ? "true" : null,
      onclick: (e) => {
        if (off) return;
        if (e?.detail) this.sendClick = performance.now();
        this.press(when());
      } }, name);
    // Fixed wrappers keep the field in place, including while the IME is active.
    return h("div.write", { "data-key": `box ${this.key.session ?? this.key}`, class: sees ? "sees" : null,
      ondragover: drop, ondrop: drop, ondragleave: (e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.classList.remove("dropping");
      } },
      h("div.held", { "data-key": "held" }, added(pictures, !way && !r.busy && ((p, e) => {
        r.pictures = r.pictures.filter((o) => o !== p);
        r.id = null;
        keep(this.key);
        this.draw();
        // The button is gone: by the keyboard one goes on in the box.
        if (!e.detail) this.el.focus();
      }))),
      h("div.bar", { "data-key": "bar" },
        h("div.lead", { "data-key": "lead" }, this.twice && h("label.add", { title: "Add files or pictures · files up to 8 MiB" }, h("span", { "aria-hidden": "true" }, "+"),
          h("input", { type: "file", multiple: true, "aria-label": "Add files or pictures", disabled: !canAdd,
            onchange: (e) => { this.add(e.target.files); e.target.value = ""; } }))),
        h("textarea", { "data-key": "say", "aria-label": label, placeholder: hint, rows: this.rows, value: text, readonly: Boolean(way || (this.targeted && off)), spellcheck: "false", enterkeyhint: this.twice ? "send" : null, "aria-keyshortcuts": this.twice ? "Enter Meta+Enter" : "Control+Enter Meta+Enter",
          "aria-description": this.twice ? "Enter sends. Ctrl+Enter or Shift+Enter adds a new line." : null,
          oninput: (e) => {
            const { r } = this;
            // Editing a visible partial phrase takes ownership of it; ignore late revisions.
            if (this.previewing) { this.voice.close(); this.previewing = false; }
            this.insert = this.past = null;
            r.draft = e.target.value;
            // Other words are another message.
            r.id = null;
            if (!r.draft) r.said = null;
            keep(this.key);
            this.draw();
          },
          onkeydown: (e) => {
            // 229: a key that the input method took, in browsers that do not say so.
            if (e.isComposing || this.composing || e.keyCode === 229) {
              // Never turn an IME acceptance into a form submission or a stray newline.
              if (this.twice && e.key === "Enter") e.preventDefault();
              return;
            }
            if (this.insert && !off && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && (e.key === "z" || e.code === "KeyZ")) {
              e.preventDefault();
              this.undoInsert();
              return;
            }
            if (!off && (this.shortcutKey?.(e) || this.recall(e))) { e.preventDefault(); return; }
            if (e.key !== "Enter" || e.altKey || e.shiftKey || (!this.twice && !e.ctrlKey && !e.metaKey)) return;
            e.preventDefault();
            if (this.twice && e.ctrlKey) {
              if (this.way) return;
              const el = e.currentTarget;
              el.setRangeText("\n", el.selectionStart, el.selectionEnd, "end");
              el.dispatchEvent(new Event("input", { bubbles: true }));
            } else if (!off && !e.repeat) this.press(when());
          } }),
        voice && voice.trigger(waits, this.key.session ? `voice-settings-${this.key.session}` : "voice-settings"),
        actions && !off ? actions(send) : send),
      voice && !waits && voice.panel(),
      h("div.word", null, way && !way.doubt ? note("quiet", "Sending\u2026") : long ? note("bad", long) : r.said ? note("warn", r.said) : this.adding ? note("quiet", "Adding attachment\u2026") : none ? note("quiet", none) : near ? note("quiet", near) : null,
        this.insert && !off && !way && !this.dictating && h("div.undo-insert", null, `${this.insert.kind} added`, button("Undo", () => this.undoInsert())),
        memoryOnly.has(r) && note("warn", "Draft kept in memory only. Copy it before reloading.")));
  }

  /// As many lines as the text takes, up to half of what is seen of the page.
  fit() {
    const { el } = this;
    const seen = globalThis.visualViewport?.height ?? innerHeight;
    const style = getComputedStyle(el);
    const fit = this.fitted;
    if (fit && fit.width === el.clientWidth && fit.seen === seen && fit.line === style.lineHeight && fit.value === el.value) return;
    this.fitted = { width: el.clientWidth, seen, line: style.lineHeight, value: el.value };
    const y = scrollY;
    el.rows = this.rows = 1;
    if (!el.value) return; // A long placeholder is not a second line of text.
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
          const words = this.pendingWords;
          this.pendingWords = null;
          if (words && !this.dictated(words)) this.voice.fail(`Dictation would exceed ${this.limit / 1024} KiB.`);
          this.draw();
        });
      });
      // Words that come with a picture of themselves, as from a table, stay words.
      if (this.twice) el.addEventListener("paste", (e) => {
        const { files } = e.clipboardData;
        if (!files.length || e.clipboardData.getData("text/plain")) return;
        e.preventDefault();
        this.add([...files].filter((f) => f.type.startsWith("image/")));
      });
    }
    this.el = el;
    if (el && !this.composing) {
      const text = this.text();
      const interim = !this.pendingWords && this.voice?.interim;
      const preview = interim ? spoken(text, interim) : text;
      this.previewing = !!interim && bytes(preview) <= this.limit;
      const value = this.previewing ? preview : text;
      if (el.value !== value) {
        el.value = value;
        if (this.dictating) el.scrollTop = el.scrollHeight;
      }
    }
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

const spoken = (text, words) => text + (text && !/\s$/.test(text) ? " " : "") + words;
const bytes = (text) => new TextEncoder().encode(text).length;
