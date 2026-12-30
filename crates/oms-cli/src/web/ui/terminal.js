// The tmux PTY owns the screen. xterm supplies the keyboard, IME, selection and cell layout.
// Load it only for an authorised, open pane. No clipboard, link or title control from the PTY.
import { Terminal } from "./xterm/xterm.mjs";

const styles = new Promise((resolve, reject) => {
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = new URL("./xterm/xterm.css", import.meta.url).href;
  link.onload = resolve;
  link.onerror = reject;
  document.head.append(link);
});
await styles;

export function mount(host, send, resize, warn) {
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
    theme: { background: "#111317", foreground: "#e4e7ed", cursor: "#8cddcc", selectionBackground: "#384e62" },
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
    if (!value) return warn("No plain text to paste.");
    if (value.length > 8192) return warn("Paste up to 4,096 bytes. Nothing pasted.");
    const text = value.replace(/\r\n?/g, "\n").replace(/\n+$/, "");
    if (!text || /[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(text)) return warn("Empty text or control characters. Nothing pasted.");
    // Use the latest frame, not xterm's asynchronously painted mode. tmux checks again at delivery.
    if (last?.bracketed === true) send(`\x1b[200~${text}\x1b[201~`, true);
    else if (/[\t\n]/.test(text)) {
      // Older tmux cannot report paste mode. Never send Enter or request tab completion.
      if (send(text.replace(/[\t\n]/g, " "), true)) warn("Line breaks and tabs became spaces. Review before pressing Enter.");
    } else send(text, true);
  };
  const pasted = (e) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    paste(e.clipboardData?.getData("text/plain"));
  };
  host.addEventListener("paste", pasted, true);
  // Leave paste shortcuts to the browser: xterm would send Ctrl+V and cancel the paste event.
  term.attachCustomKeyEventHandler((e) => e.altKey || !(
    ((e.code === "KeyV" || e.key === "v" || e.key === "V") && (e.ctrlKey || e.metaKey))
    || (e.key === "Insert" && e.shiftKey && !e.ctrlKey && !e.metaKey)));
  term.onData(send);
  term.focus();
  return {
    paste,
    paint(frame) {
      const { cols, rows, screen, x, y, cursor, application, bracketed } = frame;
      if (last && last.screen === screen && last.cols === cols && last.rows === rows && last.x === x && last.y === y
          && last.cursor === cursor && last.application === application && last.bracketed === bracketed) return false;
      last = frame;
      if (term.cols !== cols || term.rows !== rows) term.resize(cols, rows);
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
      host.removeEventListener("paste", pasted, true);
      term.dispose();
      host.replaceChildren();
    },
  };
}
