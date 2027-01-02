// The tmux PTY owns the screen. xterm supplies the keyboard, IME, selection and cell layout.
// Load it only for an authorised, open pane. No clipboard, link or title control from the PTY.
import { Terminal } from "./xterm/xterm.mjs";
import { tr } from "./desk.js";

const styles = new Promise((resolve, reject) => {
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = new URL("./xterm/xterm.css", import.meta.url).href;
  link.onload = resolve;
  link.onerror = reject;
  document.head.append(link);
});
await styles;

export function mount(host, send, resize, warn, scroll) {
  const narrow = matchMedia("(max-width: 700px)");
  const size = () => {
    const scale = Number(getComputedStyle(document.documentElement).getPropertyValue("--terminal-scale")) || 1;
    return Math.round((narrow.matches ? 13 : 14) * scale);
  };
  const term = new Terminal({
    fontSize: size(),
    fontFamily: '"SFMono-Regular", Consolas, "Liberation Mono", monospace',
    lineHeight: 1.12, convertEol: true, cursorBlink: true, scrollback: 0,
    allowTransparency: false, disableStdin: false, allowProposedApi: false,
    theme: { background: "#111317", foreground: "#e4e7ed", cursor: "#62b0ff", selectionBackground: "#2c4a6e" },
  });
  term.open(host);
  const screen = host.querySelector(".xterm-screen");
  const fit = () => {
    if (!host.isConnected || !screen.offsetWidth || !host.clientWidth || !host.clientHeight) return;
    const cols = Math.floor(host.clientWidth * term.cols / screen.offsetWidth);
    const rows = Math.floor(host.clientHeight * term.rows / screen.offsetHeight);
    resize(Math.max(20, Math.min(300, cols)), Math.max(4, Math.min(100, rows)));
  };
  const observer = new ResizeObserver(fit);
  observer.observe(host);
  // A font change alters the cell dimensions even if the panel has not moved.
  let refit;
  const resizeText = () => {
    const next = size();
    if (next === term.options.fontSize) return;
    term.options.fontSize = next;
    cancelAnimationFrame(refit);
    refit = requestAnimationFrame(fit);
  };
  addEventListener("oms-text-size", resizeText);
  narrow.addEventListener("change", resizeText);
  let last, disposed = false;
  // One guard for native paste and the caller's Paste button. Refused text is never cut or partly sent.
  // Trailing line breaks are dropped: Enter is a separate, deliberate key.
  const paste = (value) => {
    if (disposed) return;
    if (!value) return warn(tr("No plain text to paste.", "붙여넣을 텍스트가 없습니다."));
    if (value.length > 512 * 1024) return warn(tr("Paste up to 256 KiB. Nothing pasted.", "최대 256 KiB까지 붙여넣을 수 있습니다. 붙여넣지 않았습니다."));
    let end = value.length;
    while (end && (value[end - 1] === "\n" || value[end - 1] === "\r")) end--;
    const text = value.slice(0, end).replace(/\r\n?/g, "\n");
    if (!text || /[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(text)) return warn(tr("Empty text or control characters. Nothing pasted.", "빈 텍스트이거나 제어 문자가 있습니다. 붙여넣지 않았습니다."));
    // Never turn code, TSV or a multi-line prompt into a different one-liner.
    // The server also checks the foreground application's mode at delivery.
    if (!last?.bracketed && /[\t\n]/.test(text)) {
      return warn(tr("Nothing pasted. Line breaks and tabs need bracketed paste. Wait for the prompt or use a shell with tmux 3.7 or newer.", "붙여넣지 않았습니다. 줄바꿈과 탭에는 bracketed paste가 필요합니다. 프롬프트를 기다리거나 tmux 3.7 이상의 터미널을 사용하세요."));
    }
    send(text, true);
  };
  const pasted = (e) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    paste(e.clipboardData?.getData("text/plain"));
  };
  const events = new AbortController();
  const { signal } = events;
  host.addEventListener("paste", pasted, { capture: true, signal });
  const linePx = () => Math.max(12, screen.offsetHeight / term.rows);
  const cell = (clientX, clientY) => {
    const { cols, rows } = term;
    const rect = screen.getBoundingClientRect();
    if (clientX === undefined || !rect.width || !rect.height) {
      return [Math.floor((cols - 1) / 2), Math.floor((rows - 1) / 2)];
    }
    return [
      Math.max(0, Math.min(cols - 1, Math.floor((clientX - rect.left) * cols / rect.width))),
      Math.max(0, Math.min(rows - 1, Math.floor((clientY - rect.top) * rows / rect.height))),
    ];
  };
  const emitScroll = (lines, clientX, clientY) => {
    if (disposed || !last) return;
    const n = Math.max(-12, Math.min(12, Math.trunc(lines)));
    if (!n) return;
    const [x, y] = cell(clientX, clientY);
    scroll(n, x, y);
  };
  // Intercept vertical wheel/touch on host before xterm so it never sends keys or scrolls the page.
  let touch = null;
  {
    let remainder = 0, at = 0;
    host.addEventListener("wheel", (e) => {
      if (disposed || e.ctrlKey || e.metaKey || !e.deltaY || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      const delta = e.deltaMode === 1 ? e.deltaY : e.deltaMode === 2 ? e.deltaY * term.rows : e.deltaY / (linePx() * 1.5);
      if (e.timeStamp - at > 180 || delta * remainder < 0) remainder = 0;
      at = e.timeStamp;
      remainder += delta;
      emitScroll(remainder, e.clientX, e.clientY);
      remainder %= 1;
    }, { capture: true, passive: false, signal });
    host.addEventListener("touchstart", (e) => {
      if (disposed || e.touches.length !== 1) { touch = null; return; }
      const t = e.touches[0];
      touch = { id: t.identifier, x: t.clientX, y: t.clientY, lastY: t.clientY, locked: null };
    }, { capture: true, passive: true, signal });
    host.addEventListener("touchmove", (e) => {
      if (disposed || !touch || e.touches.length !== 1) { touch = null; return; }
      const t = e.touches[0];
      if (t.identifier !== touch.id) { touch = null; return; }
      if (!touch.locked) {
        const dx = t.clientX - touch.x, dy = t.clientY - touch.y;
        if (Math.abs(dx) < 10 && Math.abs(dy) < 10) return;
        touch.locked = Math.abs(dx) >= Math.abs(dy) ? "x" : "y";
      }
      if (touch.locked !== "y") return;
      e.preventDefault();
      e.stopImmediatePropagation();
      const row = linePx();
      const lines = Math.trunc((touch.lastY - t.clientY) / row);
      touch.lastY -= lines * row;
      emitScroll(lines, t.clientX, t.clientY);
    }, { capture: true, passive: false, signal });
    const endTouch = () => { touch = null; };
    host.addEventListener("touchend", endTouch, { capture: true, passive: true, signal });
    host.addEventListener("touchcancel", endTouch, { capture: true, passive: true, signal });
  }
  // Leave paste shortcuts to the browser: xterm would send Ctrl+V and cancel the paste event.
  term.attachCustomKeyEventHandler((e) => {
    if (!e.isComposing && e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey
        && (e.key === "PageUp" || e.key === "PageDown")) {
      if (e.type === "keydown") {
        e.preventDefault();
        const step = term.rows - 1;
        emitScroll(e.key === "PageUp" ? -step : step);
      }
      return false;
    }
    // The copy key of a terminal, next to Ctrl+Shift+V. Without a selection the browser keeps it.
    if (e.type === "keydown" && e.code === "KeyC" && e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && term.hasSelection()) {
      e.preventDefault();
      document.execCommand("copy");
      return false;
    }
    return e.altKey || !(
      ((e.code === "KeyV" || e.key === "v" || e.key === "V") && (e.ctrlKey || e.metaKey))
      || (e.key === "Insert" && e.shiftKey && !e.ctrlKey && !e.metaKey));
  });
  term.onData(send);
  return {
    paste,
    selection: () => term.getSelection(),
    paint(frame) {
      const { cols, rows, screen, x, y, cursor, application, bracketed } = frame;
      if (last && last.screen === screen && last.cols === cols && last.rows === rows && last.x === x && last.y === y
          && last.cursor === cursor && last.application === application && last.bracketed === bracketed) return false;
      last = frame;
      // Narrowed with its old lines in it, xterm wraps them and stays a line too high.
      if (term.cols !== cols || term.rows !== rows) { term.reset(); term.resize(cols, rows); }
      // A snapshot cannot ask xterm to send anything back. Modes and cursor are local controls.
      const mode = (n, on) => `\x1b[?${n}${on ? "h" : "l"}`;
      term.write(`\x1b[?25l\x1b[0m\x1b[H\x1b[2J${screen}\x1b[0m\x1b[${y + 1};${x + 1}H` +
        mode(1, application) + mode(2004, bracketed) + mode(25, cursor));
      return true;
    },
    focus: () => term.focus(),
    dispose() {
      disposed = true;
      observer.disconnect();
      cancelAnimationFrame(refit);
      removeEventListener("oms-text-size", resizeText);
      narrow.removeEventListener("change", resizeText);
      events.abort();
      term.dispose();
      host.replaceChildren();
    },
  };
}
