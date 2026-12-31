// The field previews the unstable suffix. Only final phrases enter the stored draft.
import { h, icon } from "./dom.js";
import { button } from "./act.js";
import { note } from "./parts.js";

const recognition = () => globalThis.isSecureContext && (globalThis.SpeechRecognition || globalThis.webkitSpeechRecognition);
const languages = [["ko-KR", "한국어"], ["en-US", "English"]];
const AUDIO = "Audio may go to a speech service.";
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
    this.interim = this.notice = "";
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
    if (!Speech || this.rec || document.visibilityState !== "visible") return;
    this.open = false;
    this.notice = this.interim = "";
    try {
      const r = this.rec = new Speech();
      r.lang = this.lang;
      r.continuous = true;
      r.interimResults = true;
      // The browser repeats earlier results. Finals form a stable prefix.
      let next = 0, heard = false;
      r.onresult = ({ results }) => {
        if (this.rec !== r) return;
        if (results.length > 512) return this.fail("Too many phrases. Try a shorter message.");
        let pending = "";
        for (let i = next; i < results.length; i++) {
          const text = results[i][0].transcript;
          if (pending.length + text.length > this.limit) return this.fail("Dictation too long. Try a shorter message.");
          if (results[i].isFinal) {
            next = i + 1;
            if (!text.trim()) continue;
            heard = true;
            if (!this.append(text.trim())) return this.fail(`Dictation would exceed ${this.limit / 1024} KiB.`);
          } else pending = `${pending} ${text.trim()}`.trim();
        }
        this.interim = pending;
        this.draw();
      };
      r.onerror = ({ error }) => {
        if (this.rec === r) this.fail(Object.hasOwn(errors, error) ? errors[error] : "Voice input stopped. Try keyboard dictation instead.");
      };
      r.onend = () => {
        if (this.rec !== r) return;
        if (!heard) return this.fail(errors["no-speech"]);
        this.close();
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
    this.timer = setTimeout(() => { if (this.rec === r) this.fail("The speech service did not finish. Check the last phrase."); }, 5000);
    try { this.rec.stop(); } catch { this.fail("Voice input stopped."); }
    this.draw();
  }

  /// One tap listens, the next one stops. Recognition starts within the tap itself, as browsers ask.
  /// Taken away while a message goes, it would take the focus of the button beside it along.
  /// The arrow beside it opens what is set before a tap: the language, and where the audio goes.
  trigger(off, settings = "voice-settings") {
    const can = recognition();
    return h("div.mics", { "data-key": "mics" },
      h("button.mic", { type: "button", class: this.rec ? "listening" : null, title: this.rec ? "Stop voice input" : can ? `Voice input. ${AUDIO}` : "Voice input",
        "aria-label": "Voice input", "aria-pressed": String(!!this.rec), "aria-disabled": off || this.stopping ? "true" : null,
        "aria-description": can ? (this.rec ? "Tap again to finish dictating." : AUDIO) : null,
        onclick: () => {
          if (off) return;
          if (this.rec) this.stop();
          else if (can) this.start();
          else { this.open = !this.open; this.draw(); }
        } }, icon("mic")),
      can && [
        h("button.mic-more", { type: "button", popovertarget: settings, title: "Voice settings", "aria-label": "Voice settings" }, icon("down")),
        h("div.voice-settings", { id: settings, popover: "auto", role: "dialog", "aria-label": "Voice settings" },
          h("select", { "aria-label": "Voice language", disabled: !!this.rec, onchange: (e) => { this.lang = e.target.value; } },
            languages.map(([value, label]) => h("option", { value, selected: value === this.lang }, label))),
          h("p.quiet", null, AUDIO)),
      ]);
  }

  panel() {
    if (!this.open) return null;
    return h("div.voice", { "data-key": "voice", role: "region", "aria-label": "Dictation" },
      this.notice ? note("warn", this.notice, " ", button("Dismiss", this.hide)) : [note("quiet", "Voice input is not available here. Use HTTPS or localhost and a supported browser, or use your keyboard's dictation."), button("Close", this.hide)]);
  }
}
