// The one event stream. Events are hints: they say what to fetch again, never what it is.

/// Before a stream that was closed for good is opened again.
const AGAIN = 5000;
/// The server beats every 15 s. A connection can also end without a word, as when the server lost
/// its power or the network changed on the way; the browser then holds it for open.
const SILENT = 40_000;

export const stream = { state: "off" };
let source = null;
let timer = 0;
let silence = 0;
let beats = false; // an older server does not say so
let wanted = null; // what is watched, `run=ID` or `session=ID`, "" for nothing; null while no stream may be open
let opened = null;
let main = () => {};
const chats = new Set(); // one listener per mounted CLI pane, not one connection
export const listenLive = (handler) => { main = handler; };
export function listenChat(handler) {
  chats.add(handler);
  return () => chats.delete(handler);
}
function told(name, data) {
  main(name, data);
  if (name === 'run' || name === 'output' || name === 'gone' || name === 'reset')
    for (const chat of chats) chat(name, data);
}

function set(state) {
  if (stream.state === state) return;
  stream.state = state;
  told("state", {});
}

function close() {
  clearTimeout(timer);
  clearTimeout(silence);
  timer = 0;
  source?.close();
  source = null;
  opened = null;
}

function open() {
  close();
  opened = wanted;
  set("connecting");
  const mine = new EventSource(`/api/v1/stream${wanted ? `?${wanted}` : ""}`);
  source = mine;
  const heard = () => {
    clearTimeout(silence);
    if (beats) silence = setTimeout(open, SILENT);
  };
  heard(); // also one that is never opened
  mine.addEventListener("beat", () => {
    if (source !== mine) return;
    beats = true;
    heard();
  });
  mine.onopen = () => {
    if (source !== mine) return;
    set("open");
    heard();
    // Something may have changed while there was no stream.
    told("reset", {});
  };
  mine.onerror = () => {
    if (source !== mine) return;
    heard();
    set("connecting");
    told("broken", {});
    // The browser itself tries again unless it closed the stream, as after an error status.
    if (mine.readyState === EventSource.CLOSED) {
      set("closed");
      timer = setTimeout(open, AGAIN);
    }
  };
  for (const name of ["run", "output", "gone", "talk", "sessions", "apps", "board", "reset"])
    mine.addEventListener(name, (e) => {
      if (source !== mine) return;
      heard();
      let data = {};
      try { data = JSON.parse(e.data) || {}; } catch { /* a hint that cannot be read is none */ }
      told(name, data);
    });
}

/// `what` is the run whose output, or the session whose conversation is watched. Null closes the stream: logged out or hidden.
export function want(what) {
  wanted = what;
  if (wanted === null) {
    close();
    set("off");
  } else if (opened !== wanted) open();
}
