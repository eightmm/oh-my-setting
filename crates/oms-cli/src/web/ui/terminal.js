// The tmux PTY owns the screen. xterm supplies the keyboard, IME, selection and cell layout.
// Load it only for an authorised, open pane. No clipboard, link or title integration.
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
  const term = new Terminal({
    fontSize: matchMedia("(max-width: 700px)").matches ? 13 : 14,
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
  // Never run pasted lines as separate commands. Enter is a separate, deliberate key.
  const paste = (e) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    const text = e.clipboardData?.getData("text/plain") ?? "";
    if (/[\x00-\x1f\x7f-\x9f]/.test(text)) warn("Paste a single line without control characters. Nothing pasted.");
    else if (text) term.paste(text);
  };
  host.addEventListener("paste", paste, true);
  term.onData(send);
  term.focus();
  let last;
  return {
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
      observer.disconnect();
      host.removeEventListener("paste", paste, true);
      term.dispose();
      host.replaceChildren();
    },
  };
}
