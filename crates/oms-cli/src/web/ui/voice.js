// The field previews the unstable suffix. Only final phrases enter the stored draft.
import { h, icon } from "./dom.js";
import { button } from "./act.js";
import { note } from "./parts.js";
import { tr } from './desk.js';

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
    const audio = tr(AUDIO, '음성이 음성 인식 서비스에 전송될 수 있습니다.');
    const mic = tr('Voice input', '음성 입력'), options = tr('Voice settings', '음성 설정');
    return h("div.mics", { "data-key": "mics" },
      h("button.mic", { type: "button", class: this.rec ? "listening" : null, title: this.rec ? tr('Stop voice input', '음성 입력 중지') : can ? `${mic}. ${audio}` : mic,
        "aria-label": mic, "aria-pressed": String(!!this.rec), "aria-disabled": off || this.stopping ? "true" : null,
        "aria-description": can ? (this.rec ? tr('Tap again to finish dictating.', '다시 누르면 음성 입력이 끝납니다.') : audio) : null,
        onclick: () => {
          if (off) return;
          if (this.rec) this.stop();
          else if (can) this.start();
          else { this.open = !this.open; this.draw(); }
        } }, icon("mic")),
      can && [
        h("button.mic-more", { type: "button", popovertarget: settings, title: options, "aria-label": options }, icon("down")),
        h("div.voice-settings", { id: settings, popover: "auto", role: "dialog", "aria-label": options },
          h("select", { "aria-label": tr('Voice language', '음성 인식 언어'), disabled: !!this.rec, onchange: (e) => { this.lang = e.target.value; } },
            languages.map(([value, label]) => h("option", { value, selected: value === this.lang }, label))),
          h("p.quiet", null, audio)),
      ]);
  }

  panel() {
    if (!this.open) return null;
    return h("div.voice", { "data-key": "voice", role: "region", "aria-label": tr('Dictation', '받아쓰기') },
      this.notice ? note("warn", tr(this.notice), " ", button("Dismiss", this.hide)) : [note('quiet', tr("Voice input is not available here. Use HTTPS or localhost and a supported browser, or use your keyboard's dictation.", '음성 입력을 지원하는 브라우저에서 HTTPS 또는 localhost로 열거나 키보드 받아쓰기를 사용하세요.')), button("Close", this.hide)]);
  }
}
