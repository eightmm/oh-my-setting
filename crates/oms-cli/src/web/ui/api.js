// Requests, and the resources a view looks at: each keeps its last good data, so a failure
// never empties the page.
import { clock } from "./dom.js";
import { reason } from "./desk.js"; // which imports this file: only for use in a call

const BASE = "/api/v1";
/// UTF-8 bytes of a message to Pi or one terminal paste.
export const MESSAGE = 256 * 1024;
const WAIT = 20_000;
/// An action that asks another machine is answered after 150 s at the latest.
export const LONG = 180_000;
/// A resource is asked for at most this often, however many events name it.
export const APART = 1000;
/// Kept for going back to a view; those on screen are always kept.
const MOST = 40;

const tr = (en, ko) => (globalThis.document?.documentElement?.lang === "ko" ? ko : en);

class Fault extends Error {
  constructor(kind, message, status, told = false) {
    super(message);
    this.kind = kind;
    this.status = status;
    this.told = told; // whether OMS said so: else nobody knows what became of the request
  }
}

/// When the server last answered at all, and when it began not to.
export const net = { ok: null, lost: null };
let changed = () => {};
let denied = () => {};
export const listen = (onchange, ondenied) => { changed = onchange; denied = ondenied; };

const gone = () => tr("the server cannot be reached", "서버에 연결할 수 없습니다");

function requestSignal(wait, cancel) {
  const timeout = AbortSignal.timeout(wait);
  if (!cancel) return timeout;
  if (cancel.aborted) return cancel;
  if (AbortSignal.any) return AbortSignal.any([timeout, cancel]);
  const combined = new AbortController();
  for (const signal of [timeout, cancel]) {
    signal.addEventListener('abort', () => combined.abort(signal.reason), { signal: combined.signal });
  }
  return combined.signal;
}

async function ask(path, init, wait = WAIT, download = false) {
  let reply;
  let body;
  try {
    const signal = requestSignal(wait, init?.signal);
    reply = await fetch(BASE + path, { ...init, cache: "no-store", credentials: "same-origin", signal });
    body = download && reply.ok && reply.headers.get("content-type") === "application/octet-stream" ? await reply.blob() : await reply.text();
  } catch (e) {
    if (init?.signal?.aborted) throw e; // Cancelling a search says nothing about connectivity.
    const slow = e.name === "TimeoutError";
    net.lost ??= Date.now() / 1000;
    throw new Fault("network", slow ? tr(`the server did not answer within ${wait / 1000} s`, `서버가 ${wait / 1000}초 안에 응답하지 않았습니다`) : gone(), 0);
  }
  let value = null;
  try { value = JSON.parse(body); } catch { /* told below */ }
  // What stands before OMS, such as Tailscale, answers for it while it is away.
  if ([502, 503, 504].includes(reply.status) && !value?.error) {
    net.lost ??= Date.now() / 1000;
    throw new Fault("network", gone(), reply.status);
  }
  net.ok = Date.now() / 1000;
  if (net.lost) { net.lost = null; globalThis.dispatchEvent?.(new Event("oms-back")); }
  if (download && reply.ok) {
    if (body instanceof Blob) return body;
    throw new Fault("unknown", tr("expected a download", "파일이 아닌 응답이 왔습니다"), reply.status);
  }
  if (typeof value?.now === "number") clock(value.now);
  if (value?.result && typeof value.why === "string") value.why = reason(value.why);
  if (reply.ok && (value || !body)) return value;
  // An action that changed nothing, and says why.
  if (reply.status === 409 && value?.result) return value;
  const said = value?.error;
  const fault = new Fault(said?.kind || "unknown", (said?.message && reason(said.message)) || (reply.ok ? tr("the answer of the server cannot be read", "서버 응답을 읽을 수 없습니다") : tr(`the server answered ${reply.status} without a reason`, `서버가 이유 없이 ${reply.status} 응답을 보냈습니다`)), reply.status, Boolean(said));
  if (reply.status === 401 && path !== "/login") denied();
  throw fault;
}

export const get = (path, signal) => ask(path, { signal });
export const download = (id) => ask("/report", { method: "POST", headers: { "Content-Type": "application/json", "X-OMS-Act": "1" },
  body: JSON.stringify({ id, download: true }) }, 70_000, true);
export const post = (path, value, more, wait) =>
  ask(path, { method: "POST", headers: { "Content-Type": "application/json", ...more }, body: JSON.stringify(value) }, wait);
/// Bytes as they are, which on a phone may take long.
export const send = (path, blob) => ask(path, { method: "POST", headers: { "Content-Type": blob.type, "X-OMS-Act": "1" }, body: blob }, 70_000);
/// Something done to a run. It is never sent again by itself, whatever came of it.
export const act = (path, value) => post(path, value, { "X-OMS-Act": "1" }, LONG);

const kept = new Map();
let watched = new Set();
let wanted = new Set();

/// The resource at `path`, for as long as the view that is drawn asks for it.
export function use(path) {
  let r = kept.get(path);
  if (r && wanted.has(path)) return r;
  wanted.add(path);
  if (!r) {
    r = { path, data: null, error: null, busy: false, again: false, timer: 0, begun: -APART };
    kept.set(path, r);
    load(r);
  } else if (!watched.has(path)) refresh(path);
  return r;
}

/// What was read last at `path`, without asking for it.
export const last = (path) => kept.get(path)?.data;

/// Called around a draw: what it used is what events may refresh.
export const begin = () => { wanted = new Set(); };
export function settle() {
  watched = wanted;
  for (const [path, r] of kept) {
    if (kept.size <= MOST) break;
    if (!watched.has(path) && !r.busy) kept.delete(path);
  }
}

export function refresh(path) {
  const r = kept.get(path);
  if (!r || r.timer) return;
  if (r.busy) { r.again = true; return; }
  const wait = r.begun + APART - performance.now();
  if (wait <= 0) load(r);
  else r.timer = setTimeout(() => { r.timer = 0; load(r); }, wait);
}

/// Whether something on screen has not come for the first time yet.
export const waiting = () => [...watched].some((path) => { const r = kept.get(path); return r && !r.data && !r.error; });

/// Refreshes what is on screen and passes `test`.
export const refreshShown = (test = () => true) => [...watched].filter(test).forEach(refresh);

async function load(r) {
  r.busy = true;
  r.begun = performance.now();
  try {
    r.data = await get(r.path);
    r.error = null;
  } catch (e) {
    r.error = e;
  }
  r.busy = false;
  // Logged out meanwhile: what came back is nobody's.
  if (kept.get(r.path) !== r) return;
  if (r.again) { r.again = false; refresh(r.path); }
  changed();
}

export function forget() {
  for (const r of kept.values()) clearTimeout(r.timer);
  kept.clear();
  watched = new Set();
}
