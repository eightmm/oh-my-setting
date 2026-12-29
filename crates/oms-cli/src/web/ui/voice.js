// Speech recognition belongs to the browser. Only final words go into the draft,
// together at the end, so Cancel can still discard the whole dictation.
import { h, icon } from "./dom.js";
import { button } from "./act.js";
import { note } from "./parts.js";

const recognition = () => globalThis.isSecureContext && (globalThis.SpeechRecognition || globalThis.webkitSpeechRecognition);
const languages = [["ko-KR", "한국어"], ["en-US", "English"]];
const errors = {
  "not-allowed": "Microphone access denied. Check the browser's permissions.",
  "service-not-allowed": "Speech recognition is not allowed here.",
  "audio-capture": "The microphone is unavailable.",
  "no-speech": "No speech detected. Try again.",
  network: "The speech service could not be reached.",
  "language-not-supported": "The browser does not support this language.",
};

export class Voice {
  constructor(draw, append, limit) {
    Object.assign(this, { draw, append, limit });
  }
  lang = "ko-KR";
  hide = () => { this.close(); this.draw(); };
  visibility = () => { if (document.visibilityState !== "visible") this.hide(); };

  close() {
    const r = this.rec;
    this.rec = null;
    this.open = this.stopping = false;
    this.words = this.interim = this.notice = "";
    clearTimeout(this.timer);
    if (!r) return;
    document.removeEventListener?.("visibilitychange", this.visibility);
    globalThis.removeEventListener("pagehide", this.hide);
    globalThis.removeEventListener("hashchange", this.hide);
    r.onresult = r.onerror = r.onend = null;
    try { r.abort(); } catch { /* already stopped */ }
  }

  fail(text) {
    this.close();
    this.open = true;
    this.notice = text;
    this.draw();
  }

  start() {
    const Speech = recognition();
    if (!Speech || this.rec || !this.open || document.visibilityState !== "visible") return;
    this.notice = this.words = this.interim = "";
    try {
      const r = this.rec = new Speech();
      r.lang = this.lang;
      r.continuous = true;
      r.interimResults = true;
      // The browser repeats earlier results. Finals form a stable prefix.
      let next = 0;
      r.onresult = ({ results }) => {
        if (this.rec !== r) return;
        if (results.length > 512) return this.fail("Too many phrases. Try a shorter message.");
        let pending = "";
        for (let i = next; i < results.length; i++) {
          const text = results[i][0].transcript;
          if (this.words.length + pending.length + text.length > this.limit) return this.fail("Dictation too long. Try a shorter message.");
          if (results[i].isFinal) {
            this.words = `${this.words} ${text.trim()}`.trim();
            next = i + 1;
          } else pending += text;
        }
        this.interim = pending;
        this.draw();
      };
      r.onerror = ({ error }) => {
        if (this.rec === r) this.fail(Object.hasOwn(errors, error) ? errors[error] : "Voice input stopped. Try keyboard dictation instead.");
      };
      r.onend = () => {
        if (this.rec !== r) return;
        const words = this.words;
        if (!words) return this.fail(errors["no-speech"]);
        this.close();
        this.append(words);
        this.draw();
      };
      document.addEventListener?.("visibilitychange", this.visibility);
      globalThis.addEventListener("pagehide", this.hide);
      globalThis.addEventListener("hashchange", this.hide);
      this.timer = setTimeout(() => { if (this.rec === r) this.stop(); }, 60_000);
      r.start();
      this.draw();
    } catch { this.fail("Voice input could not start. Check microphone permissions."); }
  }

  stop() {
    if (!this.rec || this.stopping) return;
    this.stopping = true;
    clearTimeout(this.timer);
    const r = this.rec;
    this.timer = setTimeout(() => { if (this.rec === r) this.fail("The speech service did not finish."); }, 5000);
    try { this.rec.stop(); } catch { this.fail("Voice input stopped."); }
    this.draw();
  }

  /// Taken away while a message goes, it would take the focus of the button beside it along.
  trigger(off) {
    return h("button.mic", { type: "button", class: this.rec ? "listening" : null, title: "Voice input",
      "aria-label": "Voice input", "aria-expanded": String(!!this.open), "aria-disabled": off ? "true" : null,
      onclick: () => { if (off) return; if (this.open) this.close(); else this.open = true; this.draw(); } }, icon("mic"));
  }

  panel() {
    if (!this.open) return null;
    return h("div.voice", { "data-key": "voice", role: "region", "aria-label": "Dictation" },
      recognition() ? [
        h("p.quiet", null, "Your browser may send audio to a speech service. Review the draft before sending."),
        h("div.tools", null, h("select", { "aria-label": "Voice language", disabled: !!this.rec, onchange: (e) => { this.lang = e.target.value; } },
          languages.map(([value, label]) => h("option", { value, selected: value === this.lang }, label))),
          button("Start", () => this.start(), !!this.rec), button("Stop", () => this.stop(), !this.rec || this.stopping), button("Cancel", this.hide)),
        this.rec && h("p", { role: "status" }, this.stopping ? "Finishing…" : "Listening… ", this.words, " ", h("span.quiet", null, this.interim)),
        this.notice && note("warn", this.notice),
      ] : [note("quiet", "Voice input is not available here. Use HTTPS or localhost and a supported browser, or use your keyboard's dictation."), button("Close", this.hide)]);
  }
}
