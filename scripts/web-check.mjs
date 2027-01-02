#!/usr/bin/env node
// The page of `oms web` in a real browser: every view at seven sizes, light and dark, and the
// conversation with a Pi of this script. Outside scripts/check.sh, as it needs a browser.
//
//   cargo build -p oms-cli --features web
//   node scripts/web-check.mjs --playwright DIR [--oms target/debug/oms] [--browser chromium]
//        [--out DIR] [--socket] [PART...]
//
// DIR holds playwright-core (`npm i playwright-core` in a directory of your own). Of the server
// everything is real, in a private HOME with fake providers and without tmux, ssh or Tailscale.
// The fake Pi answers over HTTP in front of it, or with --socket on its own socket in the state
// directory, through the server. Without a PART all of them run side by side.
import { execFileSync, spawn } from "node:child_process";
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import net from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const REPO = resolve(fileURLToPath(import.meta.url), "../..");
const { values: opt, positionals: asked } = parseArgs({ allowPositionals: true, options: {
  playwright: { type: "string" }, oms: { type: "string", default: join(REPO, "target/debug/oms") },
  browser: { type: "string", default: "chromium" }, out: { type: "string" }, socket: { type: "boolean", default: false } } });
const OMS = resolve(opt.oms);
const SIZES = [[1920, 1080], [1440, 900], [1024, 768], [768, 1024], [390, 844], [360, 800], [800, 360]];
const FIXTURE = JSON.parse(readFileSync(join(REPO, "tests/fixtures/pi-chat.json")));
const LONG = "a-project-with-a-name-that-goes-on-and-on-and-has-no-place-to-break-anywhere-in-it";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- A private OMS

const homes = [];
class Home {
  constructor({ terminal = false } = {}) {
    homes.push(this);
    // The names are short: the path of a socket may have 107 bytes.
    this.dir = mkdtempSync(join(tmpdir(), "oms-web-"));
    const bin = join(this.dir, "bin");
    mkdirSync(bin);
    // Nothing else is on its PATH: no real provider, tmux, ssh or Tailscale can be reached.
    for (const tool of ["git", "sh", "bash", "env", "cat", "grep", "head", "sed", "sleep", "true", "false", "mkdir", "dirname", "chmod", "ls", "tr", "cut", "awk", "cp", "rm", "mv", "seq", "sort"]) {
      const at = ["/usr/bin", "/bin"].map((d) => join(d, tool)).find(existsSync);
      if (at) symlinkSync(at, join(bin, tool));
    }
    if (terminal) {
      for (const at of ["/usr/bin/tmux", ["/usr/bin/stty", "/bin/stty"].find(existsSync)]) {
        if (at && existsSync(at)) symlinkSync(at, join(bin, at.split("/").at(-1)));
      }
    }
    for (const provider of ["codex", "claude", "agy", "kiro-cli", "pi"]) symlinkSync(join(REPO, "tests/fake/provider.sh"), join(bin, provider));
    this.env = { HOME: this.dir, PATH: bin, LANG: "C", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null", GIT_TERMINAL_PROMPT: "0", TMUX_TMPDIR: this.dir };
    if (terminal) {
      this.env.SHELL = ["/bin/bash", "/usr/bin/bash"].find(existsSync) ?? join(bin, "bash");
      this.env.TERM = "xterm-256color";
      this.env.LANG = "C.UTF-8";
    }
    for (const [name, at] of Object.entries({ XDG_CONFIG_HOME: ".config", XDG_STATE_HOME: "state", XDG_DATA_HOME: ".local/share", XDG_CACHE_HOME: ".cache", XDG_RUNTIME_DIR: "runtime", TMPDIR: "tmp" })) {
      this.env[name] = join(this.dir, at);
      mkdirSync(this.env[name], { recursive: true, mode: 0o700 });
    }
    this.state = join(this.env.XDG_STATE_HOME, "oms");
    mkdirSync(join(this.env.XDG_CONFIG_HOME, "oms"), { recursive: true });
    writeFileSync(join(this.env.XDG_CONFIG_HOME, "oms/config.toml"), "[limits]\nmax_fallbacks = 0\ntimeout_secs = 20\n");
  }
  repo(name) {
    const at = join(this.dir, "work", name);
    mkdirSync(at, { recursive: true });
    writeFileSync(join(at, "a.txt"), "hello\nthere\n");
    const git = (...a) => execFileSync(join(this.env.PATH, "git"), ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...a], { cwd: at, env: this.env, stdio: "ignore" });
    git("init", "-q"); git("add", "a.txt"); git("commit", "-qm", "first");
    return at;
  }
  oms(cwd, ...args) {
    try { return execFileSync(OMS, args, { cwd, env: this.env, stdio: ["ignore", "pipe", "pipe"] }).toString(); } catch (e) { return `${e.stdout}`; }
  }
  record(id) { return JSON.parse(readFileSync(join(this.state, "runs", id, "run.json"))); }
  /// A run like `from`, but as `more` says.
  copy(from, id, more) {
    const at = join(this.state, "runs", id);
    cpSync(join(this.state, "runs", from), at, { recursive: true });
    writeFileSync(join(at, "run.json"), JSON.stringify({ ...this.record(from), id, ...more }));
  }
  async up(...more) {
    this.server = spawn(OMS, ["--json", "web", "--port", "0", "--control", ...more], { cwd: this.dir, env: this.env, stdio: ["ignore", "pipe", "inherit"] });
    const line = await new Promise((ok, no) => { this.server.stdout.once("data", ok); this.server.once("exit", () => no(new Error("oms web ended at once"))); });
    const said = JSON.parse(line);
    this.port = Number(new URL(said.url).port);
    return said.code;
  }
  async down() {
    if (this.server?.exitCode !== null) return;
    const over = new Promise((r) => this.server.once("exit", r));
    this.server.kill("SIGTERM");
    await over;
  }
  code(...more) { return JSON.parse(this.oms(this.dir, "--json", "web", "link", ...more)).code; }
}

/// Runs of every kind in two projects, one with a very long name.
function seeded() {
  const home = new Home();
  const [one, two] = [home.repo("shop"), home.repo(LONG)];
  home.oms(one, "run", "Review the parser", "--provider", "codex");
  home.oms(one, "run", "Change the greeting FAKE=edit", "--write", "--action", "delegate", "--provider", "claude");
  home.oms(one, "run", "Look for the reason FAKE=crash", "--provider", "codex");
  home.oms(two, "run", `Read ${"every-single-one-of-the-files-".repeat(12)}`, "--provider", "codex");
  const ids = {};
  for (const id of readdirSync(join(home.state, "runs"))) {
    const run = home.record(id);
    ids[run.patch ? "patch" : run.status === "failed" ? "failed" : run.cwd === two ? "long" : "asked"] = id;
  }
  ids.unchecked = "rcheck1";
  home.copy(ids.patch, ids.unchecked, { task: "This check must pass", verified: { passed: false, exit_code: 2, command: "make test", tail: "1 of 9 failed" } });
  // At work, and owned by this script, which lives.
  const mine = readFileSync(`/proc/${process.pid}/stat`, "utf8").split(") ").at(-1).split(" ")[19];
  ids.live = "rlive1";
  home.copy(ids.asked, ids.live, { status: "running", action: "delegate", provider: "claude", model: "test-writer", served_model: null, task: "Write the tests", session: "s-open", finished_at: null, created_at: Math.floor(Date.now() / 1000), started_at: Math.floor(Date.now() / 1000), activity: "→ run_command make a.txt", summary: "", owner: { pid: process.pid, started: mine } });
  return { home, one, two, ids };
}

// ---- A Pi, as docs/web.md tells of its socket

const COLD = { state: "idle", why: null, asks: null };
export class Pi {
  constructor(more) {
    // Its shape is that of the fixture, so a field that goes from there goes here.
    this.row = { ...FIXTURE.http.session.session, ...COLD, turn: 0, twice: false, ...more };
    this.entries = [];
    this.sent = [];
    this.live = null;
    this.tools = [];
    this.next = []; // what the next requests to send meet: "refuse", "lose", "drop", "elsewhere"; else they are taken
    this.got = []; // the bodies of all of them
    this.silent = this.closed = false;
    this.rev = 1;
    this.changed = () => {};
  }
  say(kind, text, more) {
    const id = `e${this.entries.length + 1}`;
    this.entries.push({ id, at: Math.floor(Date.now() / 1000), kind, text, cut: 0, images: 0, ...more });
    this.touch();
    return id;
  }
  touch() { this.rev += 1; this.changed(this); }
  put(more) { Object.assign(this.row, more); this.touch(); }
  talk({ after, before, limit = 50, expand }) {
    if (expand) return { expanded: this.expanded };
    const to = before ? this.entries.findIndex((e) => e.id === before) : this.entries.length;
    const from = after ? this.entries.findIndex((e) => e.id === after) + 1 : 0;
    const lost = to < 0 || (after && (!from || to - from > limit));
    const end = to < 0 ? this.entries.length : to;
    const begin = Math.max(lost ? 0 : from, end - limit);
    return { entries: this.entries.slice(begin, end), more: begin > 0 && (lost || !after) ? this.entries[begin].id : null, reset: Boolean(lost), live: this.live, thought: this.thought ?? null, thinking: Boolean(this.thinking), tools: this.tools, sent: this.sent.slice(-32) };
  }
  send(ask) {
    this.got.push(ask);
    const how = this.next.shift();
    if (how === "drop") return null;
    if (how === "elsewhere") return { error: { kind: "elsewhere", message: "another conversation is open here" } };
    const had = this.sent.find((s) => s.id === ask.id);
    if (had) return { state: had.state, why: had.why, queued: had.queued };
    if (how === "refuse") return { state: "refused", why: FIXTURE.http.refused.why };
    this.sent.push({ id: ask.id, state: "handed", why: null, queued: this.row.state !== "idle", entry: null, text: ask.text });
    this.touch();
    return how === "lose" ? null : { state: "handed", why: null };
  }
  /// What became of the message sent last.
  now(state, why = null) {
    const s = this.sent.at(-1);
    if (state === "delivered") s.entry = this.say("user", s.text, { web: s.id });
    Object.assign(s, { state, why });
    this.touch();
  }
  rename(ask) {
    if (ask.from !== this.row.name || ask.boot !== this.row.boot || ask.turn !== this.row.turn) return { ok: false };
    this.put({ name: ask.name });
    return { ok: true, name: ask.name, result: "renamed" };
  }
  stop({ turn }) { return { result: turn === this.row.turn && this.row.state === "working" ? "asked" : "ended" }; }
  tell(ask) { this.got.push(ask); return this.next.shift() === "drop" ? null : { result: "acknowledged", why: null }; }
}

/// The routes of the conversation as docs/web.md and the fixture have them.
const OURS = /^\/api\/v1\/(sessions(\/|$)|projects\/[^/]+\/open$|runs\/[^/]+\/tell$)/;
function overHttp(pis, url, body, opened) {
  const path = url.pathname.replace("/api/v1", "");
  const error = (status, kind, message) => [status, { error: { kind, message } }];
  const found = pis.filter((p) => !p.closed);
  if (path === "/sessions") return [200, { sessions: found.filter((p) => !p.silent).map((p) => p.row), silent: found.filter((p) => p.silent).map((p) => ({ pid: p.row.pid })), others: pis.others ?? [] }];
  const [, kind, id, verb] = /^\/(sessions|projects|runs)\/([^/]+)(?:\/(send|stop|open|tell|models|choose|answer|rename|swarm))?$/.exec(path) ?? [];
  if (kind === "projects" && verb === "open") return [200, opened(decodeURIComponent(id))];
  if (kind === "runs" && verb === "tell") {
    const done = found[0].tell(body);
    return done ? [200, done] : error(504, "timeout", "Pi gave no answer");
  }
  const pi = found.find((p) => p.row.id === decodeURIComponent(id));
  if (!pi) return error(404, "not_open", "this conversation is not open in any Pi");
  if (pi.silent) return error(503, "silent", "Pi does not answer");
  if (!verb && url.searchParams.has("expand")) return [200, pi.expanded];
  if (!verb) return [200, { session: pi.row, ...pi.talk({ ...Object.fromEntries(url.searchParams), limit: Number(url.searchParams.get("limit") ?? 50) }) }];
  if (verb === "rename") return [200, pi.rename({ ...body, ...body.at })];
  if (verb === "stop") return [200, pi.stop(body)];
  if (["models", "choose", "answer", "swarm"].includes(verb)) return [200, pi.control({ ...body, op: verb })];
  const { state, why, error: said } = pi.send(body) ?? {};
  if (said) return [409, { result: "elsewhere", was: null }];
  // The connection stays: a browser sends anew by itself what a broken one did not answer.
  return state ? [state === "refused" ? 409 : 200, { result: state, why }] : error(504, "timeout", "Pi gave no answer");
}

/// The same Pi on a socket, for a server that knows of it.
function overSocket(pi, dir) {
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  chmodSync(dir, 0o700);
  const at = join(dir, `${pi.row.pid}.sock`);
  const { id, pid, boot, directory, terminal } = pi.row;
  const greeting = () => ({ v: 1, pid, boot, session: id, name: pi.row.name, cwd: directory, pane: terminal && null, max_text: 256 * 1024, rev: pi.rev, state: pi.row.state, compacting: pi.row.compacting, why: pi.row.why, asks: pi.row.asks, turn: pi.row.turn, model: pi.row.model, selectable: pi.row.selectable, effort: pi.row.effort, auth: pi.row.auth, pictures: pi.row.pictures, sent: pi.sent.slice(-32).map(({ text, ...s }) => s) });
  const server = net.createServer((socket) => {
    socket.on("error", () => {});
    if (pi.silent) return;
    socket.write(`${JSON.stringify(greeting())}\n`);
    let read = "";
    socket.setEncoding("utf8").on("data", (more) => {
      read += more;
      if (!read.includes("\n")) return;
      const ask = JSON.parse(read.split("\n", 1)[0]);
      if (ask.op === "picture") { socket.write(`${JSON.stringify({ v: 1, size: pi.picture.length })}\n`); return socket.end(pi.picture); }
      const said = ask.op === "talk" ? { ...greeting(), ...pi.talk(ask), context: ask.context && pi.row.context, confirmation: pi.row.confirmation, signins: pi.row.signins, renameable: pi.row.renameable, sent: greeting().sent }
        : ask.op === "rename" ? pi.rename(ask) : ["models", "choose", "answer", "swarm"].includes(ask.op) ? pi.control(ask) : ["send", "targeted", "during"].includes(ask.op) ? pi.send(ask) : ask.op === "stop" ? pi.stop(ask) : pi.tell(ask);
      if (said) socket.end(`${JSON.stringify({ v: 1, ...said })}\n`);
      else socket.destroy();
    });
  });
  const listen = () => { rmSync(at, { force: true }); server.listen(at); };
  listen();
  pi.leave = () => server.close(); // takes its name away too
  return pi.leave;
}

/// The words in `control`, and the colours `names`, stay readable on the ground it has under the mouse.
async function wordsUnderMouse(t, what, control, names = []) {
  const { page } = t;
  for (const colorScheme of ['dark', 'light']) {
    await page.emulateMedia({ colorScheme });
    await control.hover();
    await t.until(`coloured words stay readable under the mouse: ${what} (${colorScheme})`, () => control.evaluate((el, names) => {
      const g = document.createElement('canvas').getContext('2d'), probe = document.createElement('i');
      const light = (...layers) => {
        for (const color of layers) { g.fillStyle = color; g.fillRect(0, 0, 1, 1); }
        const [r, gr, b] = [...g.getImageData(0, 0, 1, 1).data].map(v => (v /= 255) <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4);
        return .2126 * r + .7152 * gr + .0722 * b + .05;
      };
      const reads = (e, color = getComputedStyle(e).color) => {
        const grounds = []; for (let p = e; p !== el.parentElement; p = p.parentElement) grounds.unshift(getComputedStyle(p).backgroundColor);
        const ground = light(...grounds), word = light(...grounds, color);
        return Math.max(word, ground) / Math.min(word, ground) >= 4.5;
      };
      const own = [el, ...el.querySelectorAll('*')].filter(e => e.checkVisibility() && [...e.childNodes].some(n => n.nodeType === 3 && n.data.trim()));
      el.append(probe);
      const named = names.every(name => { probe.style.color = `var(${name})`; return reads(el, getComputedStyle(probe).color); });
      probe.remove();
      return el.matches(':hover') && own.length > 0 && named && own.every(e => reads(e));
    }, names));
  }
  await page.emulateMedia({ colorScheme: null });
  await page.mouse.move(0, 0);
}

/// Stands before the server: passes on what is asked, and answers for the Pis unless they have sockets.
async function front(home, pis, opened = () => ({ result: "opened", terminal: "shop" })) {
  const streams = new Set();
  const way = { off: false };
  const told = [];
  const tell = (event, data, to) => { for (const s of streams) if (!to || s.session === to) s.res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`); };
  const ends = [];
  const joined = (pi) => {
    if (opt.socket) ends.push(overSocket(pi, join(home.state, "pi")));
    else pi.changed = () => tell("talk", { id: pi.row.id }, pi.row.id);
  };
  const server = http.createServer(async (req, res) => {
    if (way.off) return res.destroy();
    const url = new URL(req.url, "http://127.0.0.1");
    const parts = [];
    for await (const p of req) parts.push(p);
    const body = Buffer.concat(parts);
    if (!opt.socket && OURS.test(url.pathname)) {
      // Who may ask is the server's to say.
      const who = await fetch(`http://127.0.0.1:${home.port}/api/v1/overview`, { headers: { cookie: req.headers.cookie ?? "" } }).catch(() => null);
      if (!who) return res.destroy();
      if (!who.ok) { res.writeHead(who.status, { "content-type": "application/json" }); return res.end(await who.text()); }
      const said = overHttp(pis, url, body.length ? JSON.parse(body) : null, opened);
      res.writeHead(said[0], { "content-type": "application/json" });
      return res.end(JSON.stringify(said[1]));
    }
    const session = url.searchParams.get("session");
    // Only the simulated event stream owns this parameter. Agent lists need the real session projection.
    if (!opt.socket && url.pathname === "/api/v1/stream") url.searchParams.delete("session");
    const headers = { ...req.headers, host: `127.0.0.1:${home.port}` };
    if (headers.origin) headers.origin = `http://127.0.0.1:${home.port}`;
    const up = http.request({ host: "127.0.0.1", port: home.port, method: req.method, path: url.pathname + url.search, headers }, (r) => {
      told.push([r.statusCode, url.pathname]);
      res.writeHead(r.statusCode, r.headers);
      if (url.pathname === "/api/v1/stream" && r.statusCode === 200) {
        const s = { res, session };
        streams.add(s);
        res.on("close", () => streams.delete(s));
      }
      r.on("error", () => res.destroy());
      r.pipe(res);
    });
    up.on("error", () => res.destroy());
    res.on("close", () => up.destroy());
    up.end(body);
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { base: `http://127.0.0.1:${server.address().port}`, told, tell, join: joined, cut(off) { way.off = off; if (off) server.closeAllConnections(); }, close() { ends.forEach((e) => e()); server.closeAllConnections(); server.close(); } };
}

// ---- A page and what is looked at in it

const bad = [];
const tabs = [];
let good = 0;
const ok = (what, right, more = "") => {
  if (right) good += 1;
  else { bad.push(what); console.log(`FAIL ${what}\n     ${String(more).replaceAll("\n", "\n     ").slice(-900)}`); }
};

class Tab {
  static async open(browser, base, code, more = {}) {
    const t = new Tab();
    tabs.push(t);
    t.context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce", ...more });
    t.page = await t.context.newPage();
    t.base = base;
    t.quiet = true; // an error in the console is what is asked for
    t.page.on("pageerror", (e) => ok("no script fails", false, e.stack));
    // WebKit names a key of the viewport that it does not know, and refuses the style that
    // Playwright itself adds for a picture.
    const known = (text) => opt.browser === "webkit" && (/"interactive-widget" not recognized/.test(text) || (opt.out && /^Refused to apply a stylesheet/.test(text)));
    t.page.on("console", (m) => {
      if (t.offline && m.location().url.includes('/api/v1/') && /ERR_INTERNET_DISCONNECTED/.test(m.text())) return;
      if (t.exiting && m.location().url.endsWith("/terminal") && /\b404\b/.test(m.text())) return; // view after exit
      if (t.closedSession && m.location().url.split("?")[0].endsWith(`/api/v1/sessions/${t.closedSession}`) && /\b404\b/.test(m.text())) return;
      if (m.type() === "error" && !t.quiet && !known(m.text())) ok("nothing in the console", false, `${m.text()} ${m.location().url}`);
    });
    if (code) await t.login(code);
    return t;
  }
  async login(code) {
    this.quiet = true;
    // On a change of login the previous page can already say Overview.
    const [login] = await Promise.all([
      this.page.waitForResponse((r) => r.url().endsWith("/api/v1/login") && r.request().method() === "POST"),
      this.page.goto(`${this.base}/#login=${code}`),
    ]);
    if (!login.ok() || await login.finished()) throw Error("The test login did not complete");
    await this.until("logged in", async () => (await this.text()).includes("Overview"));
    this.quiet = false;
  }
  text(what = "#app") { return this.page.locator(what).innerText(); }
  main() { return this.text("#main"); }
  async until(what, test, ms = 12_000) {
    for (const end = Date.now() + ms; Date.now() < end; await sleep(40)) if (await test().catch(() => false)) { ok(what, true); return true; }
    ok(what, false, (await this.text().catch(() => "no page")).slice(-500));
    return false;
  }
  says(words, what = `it says ${words}`) { return this.until(what, async () => (words instanceof RegExp ? words.test(await this.main()) : (await this.main()).includes(words))); }
  async go(hash) {
    await this.page.evaluate((h) => { location.hash = h; }, hash);
    await sleep(60);
    await this.until(`${hash} is loaded`, async () => !(await this.main()).includes("Loading\u2026"));
  }
  gap() { return this.page.evaluate(() => document.documentElement.scrollHeight - innerHeight - scrollY); }
  /// Turns the wheel until the page has left its end. WebKit drops a turn that meets a new entry.
  async leaves(what) {
    let turns = 0;
    await this.until(what, async () => {
      if (await this.gap() > 300) return true;
      await this.page.mouse.wheel(0, -900);
      turns++;
      await sleep(200);
      return false;
    });
    if (turns > 1) console.log(`     ${what}: ${turns} turns of the wheel`);
  }
  /// At every size, light and dark: nothing is too wide, cut off or too small to touch.
  async look(name, before, sizes = SIZES) {
    for (const [width, height] of sizes) {
      await this.page.setViewportSize({ width, height });
      if (before) await before();
      for (const colorScheme of ["light", "dark"]) {
        await this.page.emulateMedia({ colorScheme });
        await sleep(40);
        const seen = await this.page.evaluate(() => {
          const wide = document.documentElement.clientWidth;
          const at = (e) => e.getBoundingClientRect();
          const told = (all) => all.slice(0, 3).map((e) => e.outerHTML.slice(0, 160)).join(" | ");
          // What a closed fold hides has a place too in Firefox, outside of the page.
          const all = (what) => [...document.querySelectorAll(what)].filter((e) => at(e).width > 1 && e.checkVisibility());
          const scrolled = (e) => { for (let p = e.parentElement; p; p = p.parentElement) if (["auto", "scroll"].includes(getComputedStyle(p).overflowX)) return true; return false; };
          return {
            "scrolls sideways": document.documentElement.scrollWidth > wide ? `${document.documentElement.scrollWidth} of ${wide}` : "",
            "goes over the edge": told(all("button, a, select, input, textarea, h1, h2, h3, p, dd, td, summary, .state").filter((e) => (at(e).right > wide + 1 || at(e).left < -1) && !scrolled(e))),
            "is cut": told(all("button:not(.row, .fold), nav.links a, .state, .tag, h1, h2").filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).display !== "contents" && getComputedStyle(e).display !== "inline")),
            "is squeezed out": told([...document.querySelectorAll(".row .state, .row b")].filter((e) => e.offsetParent && e.textContent.trim() && at(e.parentElement).width * at(e).width < 400)),
            "is too small to touch": wide < 1000 ? told(all("button, select, textarea, input:not([type=checkbox]), nav a, a.row, summary, .head a").filter((e) => at(e).height < 40 && !e.closest(".chunk") && !(e.closest(".message-tools") && matchMedia("(hover: hover) and (pointer: fine)").matches))) : "",
            "holds a word of the program": (document.body.innerText.match(/\b(undefined|NaN|null|\[object [A-Z]\w+\])/g) || []).join(),
          };
        });
        for (const [what, found] of Object.entries(seen)) ok(`${name} at ${width} ${colorScheme}: ${what}`, !found, found);
        if (opt.out) await this.page.screenshot({ path: join(opt.out, `${name}-${width}-${colorScheme}.png`) });
      }
    }
    await this.page.emulateMedia({ colorScheme: "light" });
    await this.page.setViewportSize({ width: 1440, height: 900 });
  }
  api(path) { return this.page.evaluate(async (p) => (await fetch(`/api/v1${p}`)).json(), path); }
}

/// Two conversations, one at work, and one Pi that says nothing.
function talks(home, one, project) {
  const pi = new Pi({ id: "s-open", pid: 4242, boot: "a1b2c3d4", name: "fix the greeting", project_id: project, directory: one, terminal: "shop" });
  const e = FIXTURE.http.session.entries;
  for (const { id, at, ...more } of e) pi.say(more.kind, more.text, { ...more, web: undefined });
  pi.say("user", "Which file is it?\n\u314e\u314e and what does <b>bold</b> do?");
  pi.say("assistant", "It is `a.txt`. See https://example.invalid/a?b=1, or [this](javascript:alert(1)).\n\n- one\n- two\n\n```\nconst a = '<script>';\n```\n");
  const other = new Pi({ id: "s-other", pid: 4243, boot: "0a0a0a0a", name: null, project_id: null, directory: `/somewhere/${LONG}`, terminal: null, state: "working", turn: 4, model: "a-provider/with-a-model-that-has-a-long-name-32b" });
  other.say("user", "go on");
  const mute = new Pi({ id: "s-mute", pid: 4343 });
  mute.silent = true;
  return { pi, other, mute };
}

const WORDS = { succeeded: "succeeded", failed: "failed", running: "running", queued: "queued", cancelled: "cancelled", timed_out: "timed out" };

function teamChats(pis, f) {
  const names = ['채팅 레이아웃', '배포 검토', '접근성 확인', '모바일 테스트', '도구 패널', '문서 정리'];
  for (let i = 0; i < names.length; i++) {
    if (!pis[i]) {
      const peer = new Pi({ ...pis[0].row, id: `s-team-${i}`, pid: 4550 + i, boot: `aaaaaaa${i}` });
      peer.say('assistant', `진행 사항 ${i}`); pis.push(peer); f.join(peer);
    }
    pis[i].put({ name: names[i], state: i % 2 ? 'working' : 'idle' });
  }
  return names;
}

const PARTS = {
  async direct(browser) {
    const home = new Home();
    const sandbox = !!process.env.OMS_REQUIRE_BWRAP;
    if (sandbox) {
      // Keep the private PATH. Only this fixture's tools are visible to the sandbox probe.
      symlinkSync('/usr/bin/bwrap', join(home.env.PATH, 'bwrap'));
      const config = join(home.env.XDG_CONFIG_HOME, 'oms/config.toml');
      writeFileSync(config, `sandbox_read = ["~/bin"]\n${readFileSync(config, 'utf8')}`);
    }
    const at = home.repo('direct');
    home.oms(at, 'run', 'seed', '--provider', 'claude');
    const code = await home.up('--terminal');
    const t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code);
    const page = t.page;
    const project = (await t.api('/projects')).projects.find(p => p.root === at).id;
    const go = name => page.getByRole('button', { name, exact: true }).click({ timeout: 5000 });
    const runs = () => readdirSync(join(home.state, 'runs')).filter(id => /^r/.test(id));
    const criteria = `include the new file${' and leave the price rules alone'.repeat(40)}`;
    for (const [index, login, task] of [[0, 'claude', 'look'], [1, 'claude', 'correct one thing'], [2, 'agy', 'FAKE=edit']]) {
      if (index === 2) await page.setViewportSize({ width: 360, height: 800 });
      if (index !== 1) await t.go(`#/project/${project}`);
      const previous = page.url();
      await go(index === 1 ? 'Continue task…' : 'Direct task…');
      const dialog = page.locator('#ask');
      const title = await dialog.locator('h2').innerText();
      ok('the project is called by its name', title === 'Direct task · direct', title);
      const gaps = await dialog.locator('fieldset > p').evaluateAll(all => all.slice(1).map((p, n) => p.getBoundingClientRect().top - all[n].getBoundingClientRect().bottom));
      ok('the fields stand apart', gaps.length > 3 && gaps.every(gap => gap >= 8), gaps.join());
      if (index !== 1) await dialog.locator('select').selectOption(login);
      await dialog.locator('textarea').fill(index === 2 ? `Add a regression test for the first eligible day without changing the price rules. ${task}` : task);
      if (index === 2) {
        await dialog.getByRole('checkbox').check();
        const written = await dialog.locator('textarea').inputValue();
        await dialog.locator('textarea').fill(''); await dialog.getByLabel('Acceptance criteria').fill(criteria);
        let asked = 0; const no = d => { asked++; return d.dismiss(); };
        page.on('dialog', no); await page.keyboard.press('Escape'); await sleep(200); page.off('dialog', no);
        ok('Escape asks before written criteria are dropped', asked === 1 && await dialog.isVisible(), String(asked));
        if (!await dialog.isVisible()) return [home];
        await dialog.locator('textarea').fill(written);
        await go('Preview');
        await t.until('acceptance requires a check', () => dialog.getByText('Enter the offline check for this patch.').isVisible());
        await dialog.getByPlaceholder('optional check in the copy').fill('test -f made-by-agy');
      }
      if (index === 0) {
        let asked = 0; const no = d => { asked++; return d.dismiss(); };
        page.on('dialog', no);
        const kept = async () => await dialog.isVisible() && await dialog.locator('textarea').inputValue() === task;
        await page.keyboard.press('Escape'); await sleep(200);
        ok('Escape asks before the written task is dropped', asked === 1 && await kept(), String(asked));
        if (await dialog.isVisible()) await go('Go back');
        await sleep(200);
        ok('and so does Go back', asked === 2 && await kept(), String(asked));
        page.off('dialog', no);
        if (!await dialog.isVisible()) {
          await go('Direct task…'); await dialog.locator('select').selectOption(login); await dialog.locator('textarea').fill(task);
        }
      }
      await go('Preview');
      await t.until('the account is previewed', async () => (await dialog.locator('strong').innerText()).startsWith(login));
      const seen = name => dialog.getByRole('button', { name, exact: true }).evaluate(b => { const a = b.getBoundingClientRect(), d = b.closest('dialog').getBoundingClientRect(); return a.top >= d.top && a.bottom <= d.bottom + 1; });
      const focused = () => page.evaluate(() => document.activeElement.textContent);
      ok('Start is in sight, and the focus is beside it', await seen('Start task') && await focused() === 'Edit', await focused());
      ok('preview wraps inside the dialog', await dialog.evaluate(d => d.scrollWidth <= d.clientWidth + 1));
      ok('no model before confirmation', runs().length === 1 + index);
      if (index === 0) {
        const path = '**/direct';
        await page.route(path, r => r.request().postDataJSON().action !== 'start' ? r.fallback()
          : r.fulfill({ status: 409, json: { error: { kind: 'preview_required', message: 'preview expired' } } }));
        t.quiet = true;
        await go('Start task');
        await t.until('a refused start is told', async () => (await dialog.innerText()).includes('preview expired'));
        ok('the focus is on Edit again', await focused() === 'Edit', await focused());
        await page.unroute(path); t.quiet = false;
        await page.keyboard.press('Enter');
        const field = dialog.locator('textarea');
        ok('the written task can be used again', await field.isEnabled() && await field.inputValue() === task);
        await go('Preview');
        await t.until('and is previewed again', async () => (await dialog.locator('strong').innerText()).startsWith(login));
      }
      await go('Start task');
      await t.until('the run opens', async () => page.url() !== previous && /#\/run\//.test(page.url()));
      const id = page.url().split('#/run/')[1].split('/')[0];
      await t.until('the CLI finishes', async () => home.record(id).status === 'succeeded');
      const row = home.record(id);
      ok('only one addressed run', runs().length === 2 + index && row.provider === login && !!row.continues === (index === 1));
      if (index === 2) {
        ok('the change awaits review', !!row.patch && !existsSync(join(at, 'made-by-agy')));
        ok('the approved criteria reached the core', row.acceptance === criteria);
        const state = sandbox ? /Patch ready for review/ : /Not complete: its check did not run/;
        await t.until('reviewable is separate from worker exit', () => page.getByText(state).isVisible());
        ok('long criteria can be read to their end', await page.locator('header > .task').filter({ hasText: 'Acceptance criteria' }).evaluate((e) => e.scrollHeight <= e.clientHeight + 1 || getComputedStyle(e).overflowY === 'auto'));
        // The server takes no other check for these criteria, so the preview names it, also one that did not run.
        await go('Continue task…');
        await dialog.locator('textarea').fill('FAKE=edit again');
        await go('Preview');
        await t.until('a correction keeps its check', async () => (await dialog.locator('strong').count()) === 1 && (await dialog.innerText()).includes('test -f made-by-agy'));
      }
    }
    return [home];
  },
  /// Every view, and that its words are those of the data.
  async views(browser) {
    const { home, one, two, ids } = seeded();
    // A card at work, with a program that holds no reservation.
    writeFileSync(join(home.dir, "bin/nvidia-smi"), `#!/bin/sh
case $* in
*query-gpu=uuid,name*) echo 'G1, NVIDIA RTX 6000 Ada Generation, 49140, 40960, 87, 550.1, 8000' ;;
*query-compute-apps*) echo 'G1, 1, 40960' ;;
esac
`, { mode: 0o755 });
    const code = await home.up();
    const pis = [];
    const f = await front(home, pis);
    const t = await Tab.open(browser, f.base, code);
    const all = (await t.api("/projects")).projects;
    const project = all.find((p) => p.root === one).id;
    const { pi, other, mute } = talks(home, one, project);
    pis.push(pi, other, mute);
    pis.others = [{ terminal: "old", project_id: null }];
    pis.forEach(f.join);
    await t.until("the sessions", async () => (await t.page.locator("a.session").count()) === 2);
    const views = { overview: "#/", inbox: "#/inbox", projects: "#/projects", machines: "#/machines", jobs: "#/jobs", usage: "#/usage",
      project: `#/project/${project}`, "project-long": `#/project/${all.find((p) => p.id !== project).id}`, report: `#/run/${ids.asked}/report`, activity: `#/run/${ids.asked}/activity`, output: `#/run/${ids.asked}/output`,
      changes: `#/run/${ids.patch}/changes`, "check-failed": `#/run/${ids.unchecked}`, failed: `#/run/${ids.failed}`, live: `#/run/${ids.live}`, "long-task": `#/run/${ids.long}`, nowhere: "#/nowhere" };
    await t.page.route(`**/api/v1/projects/${project}/changes`, (r) => r.fulfill({ json: { total: 12, changes: Array.from({ length: 12 }, (_, i) => ({
      id: `change-${i}`, at: Math.floor(Date.now() / 1000) - 300 - i, label: i ? `Update ${i}` : "Group related settings and improve navigation", kind: "turn", files: ["src/app.js", "src/app.css"], total: 2, directory: one, gone: false,
    })) } }));
    for (const [name, hash] of Object.entries(views)) {
      await t.go(hash);
      ok(`${name} shows no failure`, !/Could not/.test(await t.main()), await t.main());
      await t.look(name);
      if (name === 'overview') {
        await t.page.setViewportSize({ width: 1440, height: 900 });
        const filter = t.page.locator('#switcher .projs-filter');
        const projects = t.page.locator('#switcher .proj-link');
        const total = await projects.count();
        await filter.click();
        await t.until('Active hides inactive projects without leaving overview', async () => await projects.count() < total && await projects.count() > 0 && await t.page.locator('.home').isVisible());
        await filter.click();
        await t.until('filter restores projects', async () => await projects.count() === total);
        ok('overview stacks decisions and work beside today and computers', await t.page.locator('.home').evaluate(el => {
          const rect = sel => el.querySelector(sel).getBoundingClientRect();
          return rect('.first').right < rect('.today').left && rect('.where').top - rect('.first').bottom < 32 && rect('.beside').left === rect('.today').left;
        }));
      }
    }
    await t.page.setViewportSize({ width: 800, height: 360 });
    for (const hash of [views.output, views.activity, views.output]) {
      await t.go(hash);
      await t.until(`landscape shows the selected part: ${hash}`, async () => t.page.evaluate(() => {
        const top = document.querySelector(".tab")?.getBoundingClientRect().top;
        return top > 0 && top + 40 <= document.querySelector(".links").getBoundingClientRect().top;
      }));
    }
    if (opt.out) await t.page.screenshot({ path: join(opt.out, "output-selected-800.png") });
    await t.page.evaluate(() => scrollTo(0, 55));
    await t.until("the run remembers its scroll position", () => t.page.evaluate(() => history.state?.y === 55));
    await t.go(views.activity);
    await t.page.goBack();
    await t.until("Back restores Output instead of jumping to the end", () => t.page.evaluate(() => location.hash.endsWith("/output") && scrollY === 55 && !!document.querySelector('[data-slot="output"]')));
    const bareRun = `#/run/${ids.asked}`;
    await t.go(bareRun);
    await t.page.evaluate(() => history.replaceState(null, "")); // No saved scroll on first visit.
    await t.go(views.output);
    await t.until("output has moved past the run heading", () => t.page.evaluate(() => scrollY > 0));
    await t.page.goBack();
    await t.until("Back to a run without a saved position shows its heading", () => t.page.evaluate((hash) => location.hash === hash && scrollY === 0 && !!document.querySelector('.tabs a[aria-current][href$="/report"]'), bareRun));
    await t.page.setViewportSize({ width: 320, height: 568 });
    await t.go(views.usage);
    if (opt.out) await t.page.screenshot({ path: join(opt.out, "usage-compact-320.png") });
    ok("a short plan period fits on one line", await t.page.locator(".login .window .name").first().evaluate((e) => e.offsetHeight < 30));
    // The rail still has its count; the widest navigation leaves the run tabs usable.
    await t.go(views.activity);
    await t.page.setViewportSize({ width: 1001, height: 720 });
    await t.page.locator(".side-resize").press("End");
    ok("run tabs fit beside wide navigation", await t.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth
      && document.querySelector(".tabs a:last-child").getBoundingClientRect().right <= innerWidth));
    await t.page.locator(".side-toggle").click();
    ok("the inbox count fits in the rail", await t.page.locator('.links .badge').evaluate((e) => e.getBoundingClientRect().right <= e.parentElement.getBoundingClientRect().right));
    await t.page.locator(".side-toggle").click();
    await t.page.locator(".side-resize").dblclick();
    await t.page.setViewportSize({ width: 1440, height: 900 });
    t.quiet = true; // 404 is the answer
    await t.go("#/run/r0"); await t.look("run-unknown"); await t.go("#/project/p0"); await t.look("project-unknown");
    t.quiet = false;
    await t.go(views.project);
    const history = t.page.locator('.journal[data-key^="runs "]'), changes = t.page.locator('.journal[data-key^="changes "]');
    await t.until("both histories collapsed", async () => await t.page.locator(".journal details.group:not([open])").count() === 2 && await history.locator(".journal-alert").count() === 1);
    ok("project history fits in two summary lines", (await history.boundingBox()).height + (await changes.boundingBox()).height < 130);
    if (opt.out) { await history.scrollIntoViewIfNeeded(); await t.page.screenshot({ path: join(opt.out, "project-summary.png") }); }
    await changes.locator(".group > summary").click();
    ok("change text and original links are still available", await changes.locator(".changes a").first().isVisible());
    await changes.locator(".group > summary").click();
    await history.locator("summary").click();
    const failedOnly = history.getByRole("button", { name: "Failures only" });
    await failedOnly.click();
    await t.until("failed checks and runs can be isolated", async () => await history.locator("a.run").count() > 0 && (await history.locator("a.run").allInnerTexts()).every((s) => /failed|timed out/.test(s)));
    await failedOnly.click();
    for (const run of (await t.api(`/projects/${project}/runs`)).runs) {
      await t.go(`#/project/${project}`);
      const word = run.verified?.passed === false && run.status === "succeeded" ? "check failed" : WORDS[run.status];
      const row = await t.text(`a.run[data-key="${run.id}"]`);
      ok(`the row of ${run.id} says ${word}`, row.includes(word), row);
      await t.go(`#/run/${run.id}`);
      const top = await t.text(".one > header .title");
      ok(`its page says ${word}`, top.includes(word) && (word !== "check failed" || !top.includes("succeeded")), top);
    }
    await t.go("#/");
    const rows = await t.page.locator("a.session").allInnerTexts();
    ok("the sessions with their states", rows.length === 2 && rows.some((r) => /^fix the greeting\s[^]*idle/.test(r)) && rows.some((r) => /working/.test(r)), rows);
    ok("those that cannot be shown", /PID 4343\) does not answer/.test(await t.main()), await t.main());
    // The server learns of these from tmux, which it does not have here.
    if (!opt.socket) ok("and those without the extension", /old is not reachable from here/.test(await t.main()), await t.main());
    await t.says(/This computer\s+CPU\s+\d+%[^]*Memory\s+\d+%[^]*GPU\s+87%\s+busy\s+VRAM\s+83%\s+40 of 48 GB/, "how the GPU is used");
    const asks = new Pi({ id: "s-asks", pid: 4244, name: "a question", project_id: all.find((p) => p.root === two).id, directory: two, state: "asking", asks: { kind: "confirm", title: "Run it?" } });
    pis.push(asks);
    f.join(asks);
    await t.go("#/projects");
    await t.until("the row of a project says that its Pi asks", async () => /Pi asks/.test(await t.text(`a.project[data-key="${asks.row.project_id}"]`)));
    await t.look("projects-asking");
    // Between the sizes too: how much stands beside the filters goes by the width and their counts.
    const filters = (await t.text(".choice")).replace(/\s+/g, " ").trim();
    ok("every filter counts some", /^All [1-9]\d* Needs you [1-9]\d* At work [1-9]\d* Failed [1-9]/.test(filters), filters);
    const projectSearch = t.page.getByRole('searchbox', { name: 'Search projects' });
    await projectSearch.fill('this-project-does-not-exist');
    await t.page.getByRole('button', { name: 'Clear filters' }).click();
    await t.until('project filter reset restores list and clears input', async () => !(await projectSearch.inputValue()) && await t.page.locator('a.project').count() > 0);
    await t.page.setViewportSize({ width: 320, height: 700 });
    await t.page.locator('.mobile-switch').click();
    await t.page.locator('#quick input').waitFor();
    await t.page.keyboard.press('Escape');
    ok('mobile search returns to the header', await t.page.locator('.mobile-switch').evaluate((el) => document.activeElement === el));
    const tight = [];
    for (let width = 320; width <= 700; width += 10) {
      await t.page.setViewportSize({ width, height: 844 });
      const [over, order] = await t.page.evaluate(() => [document.documentElement.scrollWidth - document.documentElement.clientWidth, document.querySelector(".tools select").getBoundingClientRect().width]);
      if (over > 0 || order < 100) tight.push(`${width}: ${over} too wide, the order ${Math.round(order)}`);
    }
    await t.page.setViewportSize({ width: 1440, height: 900 });
    ok("the list of projects fits every phone", !tight.length, tight.join("\n"));
    ok("a keyboard is told of its key for the search", (await t.page.getAttribute("input[type=search]", "placeholder")).endsWith("(/)"));
    // The list is another one with those, and the choice stays where it is meanwhile.
    await t.page.route("**/api/v1/projects?all=1", async (r) => { await sleep(500); await r.continue(); });
    const chosen = () => t.page.evaluate(() => document.activeElement.matches(".check input:checked"));
    await t.page.focus(".check input");
    await t.page.evaluate(() => { window.left = 0; document.activeElement.onblur = () => { window.left += 1; }; });
    await t.page.keyboard.press("Space");
    await t.says("Loading\u2026", "the archived ones are loaded");
    ok("the choice of them has the focus meanwhile", await chosen());
    await t.until("they are there", async () => (await t.page.locator("a.project").count()) > 1);
    ok("and has it still, without a break", await chosen() && (await t.page.evaluate(() => window.left)) === 0);
    // Beside every page: what each Pi does, as the way to it.
    const side = async (id) => t.text(`.projs [data-key="${id}"]`);
    await t.until("the list at the side says that a Pi asks", async () => /asks you/.test(await side(asks.row.project_id)));
    ok("and that another one is idle, with a run at work", await t.page.locator(`.projs [data-key="${project}"] .proj-link .proj-runs[aria-label^="1 run in this project"]`).isVisible() && (await t.page.locator(`.projs [data-key="${project}"] .proj-session[data-state="idle"]`).count()) === 1, await side(project));
    if (await t.page.locator(".projs").isVisible()) {
      await t.page.click(`.projs [data-key="${asks.row.project_id}"] a.proj-session[data-state="asking"]`);
      await t.until("a press of it opens the conversation", async () => /#\/session\/s-asks$/.test(t.page.url()));
      await t.until("its project is marked there", async () => (await t.page.locator('.projs .here [aria-current="true"]').count()) === 1);
      await t.go("#/projects");
    }
    await t.go("#/");
    await t.look("overview-asking");
    // What only failed is folded below the decisions, which alone are counted.
    await t.go("#/inbox");
    const counted = await t.text('nav.links [href="#/inbox"] .badge');
    ok("the number at the inbox is that of the decisions", counted === "2" && (await t.page.locator(".wait:visible").count()) === 2, counted);
    await t.page.evaluate(() => document.activeElement.blur());
    await t.page.keyboard.press("k");
    ok("k begins at the last row that is not folded", await t.page.evaluate(() => document.activeElement === [...document.querySelectorAll(".wait")].filter((e) => e.checkVisibility()).at(-1)));
    await t.page.click('.group > summary:has-text("1 failed")');
    await t.look("inbox-failed");
    await t.page.click('.group .wait');
    await t.until("one that failed is opened", async () => (await t.page.locator(".one").count()) === 1);
    await t.page.goBack();
    await t.until("back from it the group is still open, and its row has the focus", async () => t.page.evaluate(() => Boolean(document.activeElement.closest(".group[open] .wait"))));
    await t.go(`#/project/${project}`);
    await t.page.click('.group > summary:has-text("Details")');
    await t.until("the facts of a project are a press away", async () => /First seen/.test(await t.main()));
    await t.look("project-details");
    // Similar names and a long results list expose clipping and lost focus on phones.
    const paths = Array.from({ length: 18 }, (_, i) => `src/components/client/settings-page/preferences-${i}/editor.ts`);
    const patch = { change: { kind: "turn", at: 1, label: "Layout", left_out: [] }, files: paths.map((path) => ({ path, added: 1, deleted: 0 })),
      text: paths.map((path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -0,0 +1 @@\n+line\n`).join(""), cut: 0 };
    await t.page.route("**/api/v1/projects/example/changes/layout/patch", (r) => r.fulfill({ json: patch }));
    await t.page.setViewportSize({ width: 320, height: 568 });
    await t.go("#/change/example/layout");
    ok("similar file names are legible and counts stay together", await t.page.locator(".files .jump").evaluateAll((links) => links.length === 18 && links.every((link) => {
      const name = link.querySelector(".name");
      return name.scrollWidth <= name.clientWidth && link.querySelector(".added").offsetTop === link.querySelector(".deleted").offsetTop;
    })));
    const remote = "**/api/v1/runs/demo";
    await t.page.route(remote, (r) => r.fulfill({ json: { run: { id: "demo", action: "remote", status: "succeeded", task: "Collect files", remote: { machine: "lab" } }, project_id: project } }));
    await t.page.route(`${remote}/files`, (r) => r.fulfill({ json: { directory: "work", machine: "lab", collected: "complete", later_runs: [],
      files: paths.map((from) => ({ from, level: "checksum", collected_at: 1, size: 890 })) } }));
    await t.page.route(`${remote}/preview?*`, (r) => r.fulfill({ json: { text: "File contents" } }));
    await t.go("#/run/demo/files");
    for (const width of [320, 360, 1440]) {
      await t.page.setViewportSize({ width, height: width === 1440 ? 900 : 568 });
      const preview = t.page.locator(".came button").nth(2);
      ok(`download fits its row at ${width}`, await t.page.locator(".came a").first().evaluate((e) => e.getBoundingClientRect().right <= e.closest("tr").getBoundingClientRect().right + 1 && document.documentElement.scrollWidth <= innerWidth));
      await preview.press("Enter");
      await t.says("File contents");
      await t.page.locator(".came ~ section button").click();
      await t.until(`focus returns to the file at ${width}`, () => preview.evaluate((e) => e === document.activeElement && e.getAttribute("aria-expanded") === "false" && e.getBoundingClientRect().top > 90 && e.getBoundingClientRect().bottom < innerHeight - 60));
    }
    // Machines and jobs of every kind, which this OMS has none of.
    const now = Math.floor(Date.now() / 1000);
    const lab = (name, more) => ({ name, state: "unknown", last: { at: now - 900, state: "available" }, tailscale: { state: "online", os: "linux", at: now - 60, stale: true }, note: "Best for GPU work: 16 cards of 48 GB. A job takes one node and up to 8 of them. The rest of it is long and stands on its own page.", hardware: "24 cores", role: "slurm-login", off: [], looked_at: now - 900, ...more });
    const job = (id, phase, more) => ({ id, phase, machine: "a-cluster", project_id: project, job: "153832", live: false, task: `--job-name=${id} run.sh`, why: null, started_at: now - 9000, seen_at: now - 60, ...more });
    const never = "never started: sbatch: error: CPU-only jobs take memory from the partition default (DefMemPerCPU) for each CPU they get: ask for more CPUs (-c, -n) for more memory. Remove --mem, --mem-per-cpu and --mem-per-gpu and submit again.";
    for (const [path, body] of [["machines", { local: { hardware: "8 cores, 32 GB memory", looked_at: now }, machines: [lab("a-cluster", { off: ["partition old is closed", "n4 is down (gpu, 2 GPUs)"], tailscale: { state: "offline", at: now - 60 } }), lab("shut", { state: "unreachable", last: { at: now - 60, state: "unreachable" } }), lab(LONG), lab("laptop", { state: "disabled", role: "development" })] }],
      ["jobs", { jobs: [job("fold", "failed", { job: null, why: never }), job("done", "succeeded", { project_id: null }), job("wait", "queued", { live: true, why: "waits: QOSMaxGRESPerUser" }), job("work", "running", { live: true }), job("lost", "unknown", { why: "ended, result unknown" })] }]]) {
      await t.page.route(`**/api/v1/${path}`, (r) => r.fulfill({ json: body }));
      await t.go(`#/${path}`);
      await t.until(`${path} are listed`, async () => (await t.main()).includes("a-cluster"));
      await t.look(`${path}-all`);
    }
    const listed = await t.main();
    ok("a job that waits or failed says why", /Not ended[^]*Waits: QOSMaxGRESPerUser[^]*Ended[^]*Never started: sbatch/.test(listed), listed);
    // With many plans, and a cluster that is not whole, the main page still leads to what waits.
    const plan = (login, window, more) => ({ login, window, last_used: 40, last_at: now - 60, resets_at: now + 9000, ...more });
    const plans = [plan("codex", "weekly"), plan("codex", "5h", { resets_at: now - 5 }), plan("claude-subscription", "weekly (all models)", { last_used: 90, kept: true }), plan("agy", "5h", { resets_at: null }), plan("agy", "weekly"), plan("pi", "monthly")];
    plans.push(plan("agy", "gemini-weekly", { last_used: 81 }), plan("agy", "gemini-5h", { last_used: 49 }),
      plan("agy", "3p-weekly", { last_used: 57 }), plan("agy", "3p-5h", { last_used: 95 }),
      plan("agy", "extended-model-group-weekly", { last_used: 99, resets_at: now - 20 }), plan("agy", "extended-model-group-5h"));
    const groups = [{ key: "codex", runs: 18, unmeasured: 1, input_tokens: 1250, output_tokens: 50, cached_tokens: 250, cache_read_input: 1250 },
      { key: "claude", runs: 12, unmeasured: 12 }, { key: "agy", runs: 6, unmeasured: 6 }].map(g => ({
        succeeded: g.runs, failed: 0, failures: {}, cancelled: 0, median_secs: null, verified: { yes: 0, of: 0 }, adopted: { yes: 0, of: 0 },
        input_tokens: 0, output_tokens: 0, cached_tokens: null, cache_read_input: 0, ...g,
      }));
    await t.page.route("**/api/v1/usage*plans=1", (r) => r.fulfill({ json: { plans, unreported: [], summary: { groups, since: now - 604800, quota: [] } } }));
    await t.go("#/");
    await t.says(/a-cluster: partition old is closed; n4 is down/, "what of a cluster is out of service");
    await t.until("weekly chart shows recorded runs, not tokens", async () => (await t.page.locator(".run-total").textContent()) === "36");
    ok("three provider segments", await t.page.locator(".run-bar rect").count() === 3);
    const cards = t.page.locator(".home .logins .login");
    const agyCard = cards.filter({ hasText: "agy" });
    ok("overview caps each plan without manufacturing weekly usage", await cards.evaluateAll((els) => els.length === 4 && els.every((e) => e.querySelectorAll('.window').length <= 2)) && await cards.filter({ hasText: "monthly" }).count() === 1);
    ok("overview uses the tightest live weekly and short windows", (await agyCard.locator(".name").allTextContents()).join() === "gemini-weekly,3p-5h" && (await agyCard.locator(".num").allTextContents()).join() === "19%,5%");
    await t.look("overview-full");
    if (opt.out) await t.page.locator(".home .quota").screenshot({ path: join(opt.out, "plan-overview.png") });
    await agyCard.getByRole("button", { name: "Show all 8 limits for agy" }).click();
    ok("all windows available including reset ones", await t.page.locator("#desk .window").count() === 8 && (await t.page.locator("#desk").innerText()).includes("unknown"));
    await t.page.keyboard.press("Escape");
    for (const [width, height] of [[390, 844], [800, 360]]) {
      await t.page.setViewportSize({ width, height });
      await t.until(`on a phone of ${width} the first decision is on the first screen`, () => t.page.evaluate(() => {
        const first = document.querySelector('.first .wait')?.getBoundingClientRect();
        const foot = document.querySelector('.links')?.getBoundingClientRect();
        return first?.height > 0 && first.top >= 0 && foot?.height > 0 && first.bottom < foot.top;
      }));
      if (width === 390) {
        await agyCard.locator(".more-limits").click();
        ok("all limits fit phone", await t.page.locator("#desk").evaluate((el) => el.scrollWidth <= el.clientWidth));
        if (opt.out) await t.page.screenshot({ path: join(opt.out, "plan-detail-phone.png") });
        await t.page.keyboard.press("Escape");
      }
    }
    await t.page.setViewportSize({ width: 1440, height: 900 });
    // A page on the way.
    await t.page.route("**/api/v1/usage*", async (r) => { await sleep(3000); await r.continue().catch(() => {}); });
    await t.page.evaluate(() => { location.hash = "#/usage"; });
    await t.page.click('button:text-is("30 days")');
    await t.says("Loading\u2026", "a page that is loaded says so");
    return [home, f];
  },

  /// The main page: what to do today, and the picture of what runs where. The records are of this
  /// script, as this OMS has no machine and asks no model.
  async signins(browser) {
    const { home } = seeded(), code = await home.up('--terminal');
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    let checks = 0;
    await page.route('**/api/v1/pi/sign-ins', r => {
      const selected = r.request().postDataJSON().api_provider;
      if (selected) {
        ok('check only selected key profile', ['openai', 'anthropic'].includes(selected) && Object.keys(r.request().postDataJSON()).length === 1);
        if (selected === 'anthropic') return r.fulfill({ json: { api_provider: selected, shared: 'oauth', console_allowed: false, key_slots: { anthropic: ['api_key','not_ready','not_ready','not_ready'] } } });
        return r.fulfill({ json: { api_provider: selected, shared: starts.includes('openai-shared') ? 'api_key' : 'empty', console: 'api_key', console_allowed: true, key_slots: { openai: ['api_key','api_key','not_ready',null] } } });
      }
      checks++;
      ok('fixed sign-in check with no user input', r.request().method() === 'POST' && r.request().postData() === '{}');
      return r.fulfill({ json: { shared: 'oauth', key_providers: [['anthropic', 'Anthropic Console'], ['openai', 'OpenAI']], console: checks >= 3 ? 'api_key' : 'not_ready', console_allowed: checks >= 4, states: { anthropic: 'oauth', 'google-ai-ultra': checks === 1 ? 'not_ready' : 'oauth', 'openai-codex': 'unexpected@example.org' } } });
    });
    const starts = [];
    await page.route('**/api/v1/pi/login', r => {
      const id = r.request().postDataJSON().provider;
      if (id !== 'pending') starts.push(id);
      return r.fulfill({ json: { pending: id !== 'pending' } });
    });
    await page.locator('.home .quota').getByRole('button', { name: 'Accounts' }).click();
    const dialog = page.locator('#desk:modal');
    await t.until('status only', async () => (await dialog.innerText()).includes('Not connected') && !(await dialog.innerText()).includes('example.org'));
    ok('no automatic login', starts.length === 0 && checks === 1 && (await dialog.innerText()).includes('Paid per token'));
    ok('no code collection or command list', !await dialog.locator('input, textarea, a, code').count());
    await page.setViewportSize({ width: 320, height: 690 });
    await dialog.locator('.desk-list > div').filter({hasText:'Google AI Ultra'}).getByRole('button',{name:'Sign in'}).click();
    await dialog.getByText('Waiting for approval').waitFor();
    ok('one explicit login', starts.join() === 'google-ai-ultra');
    ok('no shell instructions in the main flow', !/ssh|tmux/i.test(await dialog.innerText()) && !await dialog.getByRole('button', { name: 'Copy connection command' }).count());
    await dialog.getByText('How to reach the private terminal').click();
    ok('optional connection help', await dialog.getByRole('button', { name: 'Copy connection command' }).isVisible());
    await dialog.getByRole('button', { name: 'Refresh' }).click();
    await t.until('status refreshed', async () => await dialog.getByText('Connected', { exact: true }).count() === 2);
    ok('existing OAuth protected and extra keys collapsed', !await dialog.getByRole('button', { name: 'Add to Pi' }).count() && !await dialog.getByRole('button', { name: 'Add key' }).count());
    await dialog.getByText('Separate keys · 0 saved').click();
    await dialog.getByRole('button', { name: 'Add key' }).click();
    await dialog.getByText('Waiting for approval').waitFor();
    ok('key registration is separate, no web secret input', starts[1] === 'anthropic-console' && !await dialog.locator('input,textarea').count());
    await dialog.getByRole('button', { name: 'Refresh' }).click();
    await dialog.getByText('API key saved').waitFor();
    ok('registration never enables spending', !await dialog.getByRole('button', { name: 'New paid API session' }).count());
    await dialog.getByRole('combobox', { name: 'API provider' }).selectOption('openai');
    const paid = dialog.getByRole('button', { name: 'New paid API session' });
    await paid.waitFor();
    ok('paid project selection is explicit', await paid.isDisabled());
    await dialog.getByRole('button', { name: 'Add to Pi' }).click();
    await dialog.getByText('Waiting for approval').waitFor();
    ok('only requested shared provider', starts[2] === 'openai-shared');
    ok('pending login shows scope, not commands', await dialog.getByText('OpenAI · Pi default').isVisible() && !/ssh|tmux/i.test(await dialog.innerText()));
    await dialog.getByRole('button', { name: 'Refresh' }).click();
    await dialog.getByText('✓ API key configured').waitFor();
    ok('no shared overwrite', !await dialog.getByRole('button', { name: 'Add to Pi' }).count());
    ok('saved counts and unknown are distinct', await dialog.getByText('API keys · 3+ saved').isVisible() && (await dialog.getByRole('combobox', { name: 'API provider' }).locator('option:checked').innerText()).includes('✓ 2'));
    const slot = dialog.getByRole('combobox', { name: 'Key slot' });
    await slot.selectOption('2');
    ok('empty slot can add but cannot launch', await dialog.getByRole('button', { name: 'Add key' }).isVisible() && !await paid.count());
    await slot.selectOption('1');
    await dialog.getByRole('combobox', { name: 'Slot label' }).selectOption('3');
    await dialog.getByRole('button', { name: 'Default in this browser' }).click();
    ok('named default is display only', (await slot.locator('option:checked').innerText()).includes('★ Research 2') && await paid.isDisabled());
    const api = dialog.getByRole('combobox', { name: 'API provider' });
    await api.selectOption('anthropic');
    await api.selectOption('openai');
    await t.until('restore verified slot only', async () => await slot.inputValue() === '1' && await paid.isDisabled());
    ok('narrow sign-in panel fits', await dialog.evaluate(e => e.scrollWidth <= e.clientWidth + 1));
    let launches = 0;
    await page.route('**/api/v1/projects/*/open', r => {
      const req = r.request().postDataJSON();
      ok('paid session must be new and confirmed', req.fresh === true && req.confirm_paid_provider === 'openai~2' && checks === 4);
      launches++;
      return r.fulfill({ json: { result: 'opened' } });
    });
    await dialog.getByRole('combobox', { name: 'Project' }).selectOption({ index: 1 });
    await paid.click();
    await t.until('one paid session requested', async () => launches === 1 && !await dialog.count());
    return [home, f];
  },
  async main(browser) {
    const { home, one, two } = seeded();
    const third = home.repo("notes");
    home.oms(third, "run", "Tidy the notes", "--provider", "codex");
    const code = await home.up();
    const pis = [];
    const f = await front(home, pis);
    const t = await Tab.open(browser, f.base, code);
    const { page } = t;
    const known = (await t.api("/projects")).projects;
    const id = (root) => known.find((p) => p.root === root).id;
    const { pi } = talks(home, one, id(one));
    pis.push(pi, new Pi({ id: "s-asks", pid: 4244, name: "a question", project_id: id(two), directory: two, state: "asking" }), new Pi({ id: "s-works", pid: 4245, name: "the notes", project_id: id(third), directory: third, state: "working", turn: 2 }));
    pi.row.state = "working";
    pis.forEach(f.join);
    const now = Math.floor(Date.now() / 1000);
    const run = (name, project_id, more) => ({ id: name, project_id, action: "delegate", status: "running", provider: "claude", model: "a-model", task: `Do what ${name} is there for, and then ${"more of it ".repeat(6)}`, activity: "Reads src/parser.rs and all of its tests", at: now - 400, ...more });
    const job = (name, phase, more) => ({ id: name, phase, machine: "a-cluster", project_id: id(two), job: "153832", live: true, task: `--job-name=${name} run.sh`, why: null, started_at: now - 9000, seen_at: now - 60, ...more });
    const lab = (name, more) => ({ name, state: "available", last: { at: now - 900, state: "available" }, hardware: "24 cores", role: "slurm-login", off: [], looked_at: now - 900, gpus: [{ kind: "a100", free: 2 }], room: { cpus: [62, 128], memory_mb: [307_200, 512_000], gpus: [2, 24] }, ...more });
    const command = { action: "job", provider: null, task: "make" };
    let live = [run("tests", id(one)), run("review", id(one), { provider: "codex" }), run("docs", id(one), { provider: "agy" }), run("make1", id(third), command), run("make2", id(third), command), run("left", id(third), { provider: "a-second-account-of-agy", status: "orphaned" })];
    let jobs = [job("fold", "running"), job("wait1", "queued", { job: '120', why: "waits: QOSMaxGRESPerUser" }), job("wait2", "queued", { job: '12' }), job("sweep", "running", { machine: "far-away", project_id: id(third) }), job("train", "failed", { live: false, project_id: id(one), why: "exit 1: out of memory" })];
    const item = (project_id, name, what) => ({ project_id, name, what, why: "It waits since this morning, and two other things wait for it.", words: `${what}. Look first at what is there.` });
    const items = [item(id(two), LONG, "Answer the question"), item(id(one), "shop", "Find out why the training ran out of memory, and send it again"), { ...item(id(third), "notes", "Tidy the rest"), words: `Tidy the rest. ${"Look first at what is there. ".repeat(30)}Then go on.` }];
    const none = { state: "none", run: null, asked_at: null, at: null, model: null, items: [], message: null, left_out: [] };
    const good = { ...none, state: "ready", run: "r1", asked_at: now - 400, at: now - 380, model: "claude/sonnet", items };
    let today = none;
    const asked = [];
    // What the server itself says, before this script answers for it.
    const first = await t.api("/today");
    ok("the server has asked nobody, in the shape that is used here", first.state === "none" && Object.keys(none).every((k) => k in first), JSON.stringify(first));
    await page.route("**/api/v1/today", (r) => {
      if (r.request().method() !== "POST") return r.fulfill({ json: today });
      asked.push([r.request().headers()["x-oms-act"], r.request().postData()]);
      today = { ...today, state: "working" };
      return r.fulfill({ json: { result: "started" } });
    });
    await page.route("**/api/v1/overview", async (r) => { const body = await (await r.fetch()).json(); await r.fulfill({ json: { ...body, live } }); });
    await page.route("**/api/v1/jobs", (r) => r.fulfill({ json: { jobs } }));
    await page.route("**/api/v1/machines", (r) => r.fulfill({ json: { local: null, machines: [lab("a-cluster", { off: ["n4 is down (gpu, 2 GPUs)"] }), lab("far-away", { state: "unreachable" }), lab("spare", { off: ["partition old is closed"] })] } }));
    const sizes = [...SIZES, [320, 700]];
    /// Every line begins at its row and ends at its place, at each size that has room for lines. On a phone
    /// each row names its place instead, and of the places those are there where something is wrong.
    const joined = async (what) => {
      for (const [width, height] of sizes) {
        await page.setViewportSize({ width, height });
        if (width <= 700) {
          const bad = await page.evaluate(() => {
            const whole = (e) => e.checkVisibility() && e.clientHeight > 9 && e.getBoundingClientRect().right <= e.closest(".row").getBoundingClientRect().right;
            return [...[...document.querySelectorAll(".flow .work")].filter((r) => !whole(r.querySelector(".spot")) || (r.matches(".bad") && r.querySelector(".last") && !whole(r.querySelector(".last")))).map((r) => r.textContent),
              ...[...document.querySelectorAll(".place")].filter((p) => p.checkVisibility() !== p.matches(".ill")).map((p) => p.textContent),
              document.querySelector(".wires").checkVisibility() && "lines"].filter(Boolean);
          });
          ok(`${what} at ${width}: each row says where, and only what is down stands above`, !bad.length, bad);
          continue;
        }
        const off = await page.evaluate(() => {
          const at = (e) => e.getBoundingClientRect();
          const rows = [...document.querySelectorAll('.flow .work')];
          const wires = [...document.querySelectorAll('.wires a')];
          return !rows.length || 2 * rows.length !== wires.length ? ["a line is missing"] : wires.flatMap((a, i) => {
            const input = !!a.closest('.input');
            const places = [...document.querySelectorAll(input ? '.sources .place' : '.to:not(.sources) .place')].map(at);
            i %= rows.length;
            const wire = a.querySelector(".wire");
            const m = wire.getScreenCTM();
            const [from, to] = (input ? [wire.getTotalLength(), 0] : [0, wire.getTotalLength()]).map((n) => { const p = wire.getPointAtLength(n); return [p.x * m.a + m.e, p.y * m.d + m.f]; });
            const row = at(rows[i]);
            return a.dataset.key === rows[i].dataset.key && Math.abs(from[0] - (input ? row.left : row.right)) < 2 && Math.abs(from[1] - (row.top + row.bottom) / 2) < 2
              && places.some((p) => Math.abs(to[0] - (input ? p.right : p.left)) < 2 && to[1] > p.top && to[1] < p.bottom) ? [] : [`${a.dataset.key}: ${from} to ${to}`];
          });
        });
        ok(`${what} at ${width}: each line joins its row and its place`, !off.length, off);
      }
      await page.setViewportSize({ width: 1440, height: 1600 });
    };
    const card = () => t.text(".today");
    // The page is read anew, as after an event.
    const shows = async (state, words) => { today = state; await page.reload(); await t.until(`today says ${words}`, async () => words.test(await card())); };

    await shows(none, /Suggest what to do/);
    await t.until("the picture", async () => (await page.locator(".flow .work").count()) === 10);
    await t.look("main-none", null, sizes);
    ok("nothing is asked without a press", !asked.length);
    await page.focus('button:text-is("Suggest what to do")');
    await page.keyboard.press("Enter");
    await t.until("a press asks", async () => /Reading your projects/.test(await card()));
    ok("once, as an action", JSON.stringify(asked) === '[["1","{}"]]', JSON.stringify(asked));
    await t.look("main-working", null, sizes);
    today = good;
    await t.until("the answer comes by itself", async () => (await page.locator(".today .row").count()) === 3);
    ok("the button that was pressed has the focus still", await page.evaluate(() => document.activeElement.matches(".today button")), await page.evaluate(() => document.activeElement.outerHTML.slice(0, 200)));
    await t.look("main-ready", null, sizes);
    await shows({ ...good, state: "failed", message: "claude: the usage limit is reached", left_out: ["shop", LONG] }, /No new suggestions: claude: the usage limit is reached\.[^]*Suggest again/);
    ok("with the list from before", (await page.locator(".today .row").count()) === 3 && /From \dm ago/.test(await card()), await card());
    await t.look("main-failed", null, sizes);

    await joined("the picture");
    const words = await t.text(".flow");
    ok("what stopped is said in words", /train\s+failed/.test(words) && /owner gone/.test(words) && /far-away\s+unreachable/.test(words) && /spare\s+partly down/.test(words), words);
    ok("two commands and two waiting jobs are one row each, and the rest of a project is a number", /2 commands/.test(words) && /2 jobs\s+Last: queued/.test(words) && /and 2 more/.test(words), words);
    await page.locator('.flow button.work').filter({ hasText: '2 jobs' }).click();
    await t.until('queued jobs have individual destinations', async () => await page.locator('#quick:modal [role=option]').count() === 2);
    for (const query of ['12', 'Slurm 12', '작업 12', 'a-cluster 12']) {
      await page.locator('#quick input').fill(query);
      ok(`exact job number first: ${query}`, (await page.locator('#quick [aria-selected=true] b').allTextContents())[0] === 'wait2');
    }
    await page.keyboard.press('Escape');
    const lit = () => page.evaluate(() => [...document.querySelectorAll(".flow.lit .work.on")].map((e) => e.dataset.key));
    await page.hover('.sources .place:has-text("Pi")');
    await t.until('Pi connects all three sessions to one computer', async () => (await lit()).length === 3 && await page.locator('.to:not(.sources) .place.on').innerText().then(text => text.includes('This computer')) && await page.locator('.wires a.on').count() === 6);
    const piSource = page.locator('.sources .place:has-text("Pi")');
    const trace = page.locator('.where select.trace');
    const shop = `project ${id(one)}`, allShop = page.locator('.route-summary button');
    await trace.selectOption(shop);
    await allShop.click();
    ok('project search includes two collapsed workers', await page.locator('#quick [role=option]').count() === 5);
    await page.locator('#quick input').fill(pi.row.id);
    await page.keyboard.press('Enter');
    await t.until('project search opens the selected conversation', async () => await page.locator('.talk .write textarea').isVisible());
    await page.goBack();
    await t.until('Back restores project selection and the route search button', async () => await trace.inputValue() === shop && await allShop.evaluate(el => el === document.activeElement) && (await lit()).length === 3);
    await trace.selectOption('machine a-cluster');
    await piSource.hover();
    ok('machine picker counts the four jobs on its card, not just three rows', await trace.locator('option:checked').innerText() === 'a-cluster · 4');
    ok('machine pin holds three displayed routes and retains direct link', (await lit()).length === 3 && await page.locator('a.place.on[href="#/machine/a-cluster"]').count() === 1);
    await page.setViewportSize({width:320,height:740});
    ok('phone picker fits beside heading', await trace.evaluate(e => e.offsetHeight >= 44 && e.getBoundingClientRect().right <= innerWidth && e.parentElement.offsetHeight === e.offsetHeight));
    await trace.selectOption('machine far-away');
    await page.emulateMedia({ forcedColors: 'active' });
    ok('high contrast phone highlights only the chosen destination', (await lit()).join() === 'sweep' && await page.locator('.flow .work.on').evaluate(e => getComputedStyle(e).outlineStyle !== 'none'));
    await page.emulateMedia({ forcedColors: 'none' });
    if (opt.out) {
      await page.setViewportSize({width:320,height:1350});
      await page.locator('.where').evaluate(e => e.scrollIntoView({block:'center'}));
      await page.locator('.where').screenshot({path:join(opt.out,'trace-host-phone.png'),animations:'disabled'});
      await page.setViewportSize({width:1440,height:1100});
      await trace.selectOption('machine a-cluster');
      await page.locator('.where').screenshot({path:join(opt.out,'trace-host-wide.png'),animations:'disabled'});
    }
    await trace.selectOption('');
    await page.setViewportSize({width:1440,height:1600});
    ok('tool highlights are selectable, not links to unfiltered projects', await piSource.evaluate(e => e.matches('button[aria-pressed]')));
    if (await piSource.evaluate(e => e.tagName === 'BUTTON')) {
      await piSource.click(); await page.mouse.move(2, 2);
      await t.until('a selected source keeps its three routes lit', async () => await piSource.getAttribute('aria-pressed') === 'true' && (await lit()).length === 3);
      if (opt.out) await page.locator('.where').screenshot({ path: join(opt.out, 'trace-pi.png'), animations: 'disabled' });
      await piSource.press('Escape'); await piSource.blur();
      await t.until('Escape clears a pinned route without navigating away', async () => await piSource.getAttribute('aria-pressed') === 'false' && !(await lit()).length);
    }
    const moreWork = page.locator('.flow .rest').first();
    ok('project work expands in place', await moreWork.evaluate(e => e.matches('button[aria-expanded]')));
    if (await moreWork.evaluate(e => e.tagName === 'BUTTON')) {
      await moreWork.press('Enter');
      await t.until('hidden providers connect to the extra rows', async () => await page.locator('.flow .work').count() === 12 && await page.locator('.sources .place:has-text("codex")').count() === 1);
      await joined('expanded map');
      await piSource.click();
      t.quiet = true; // The fixture has no real run for this row.
      await page.locator('.flow .work[data-key="review"]').click();
      await t.until('open a previously hidden worker', async () => /#\/run\/review$/.test(page.url()) && /keeps no record/.test(await t.main()));
      await page.goBack(); t.quiet = false;
      await t.until('Back restores expansion, pinned tool and focus', async () => await moreWork.getAttribute('aria-expanded') === 'true' && await piSource.getAttribute('aria-pressed') === 'true' && await page.locator('.flow .work[data-key="review"]:focus').count() === 1);
      ok('browser history contains no work details', await page.evaluate(() => Object.keys(history.state).every(k => ['list', 'y'].includes(k)) && /^[0-9a-f-]{36}$/.test(history.state.list)));
      await piSource.press('Escape');
      await moreWork.press('Enter');
      await t.until('compact map restored with the same toggle in focus', async () => await page.locator('.flow .work').count() === 10 && await moreWork.evaluate(e => document.activeElement === e && e.getAttribute('aria-expanded') === 'false'));
    }
    await page.hover('.place:has-text("a-cluster")');
    await t.until("what leads to a place stands out", async () => (await lit()).length === 3);
    ok("and nothing else fades but lines", await page.evaluate(() => [...document.querySelectorAll(".flow :is(.row, .place)")].every((e) => getComputedStyle(e).opacity === "1")));
    await page.focus('.work[data-key="tests"]');
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Tab");
    await t.until("and what the keyboard is at", async () => (await lit()).join() === "tests");
    // A line that is there stays the same one while the page is drawn again.
    await page.evaluate(() => { window.kept = document.querySelector('.wires [data-key="tests"] .wire'); });
    live = live.filter((w) => w.id !== "left");
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await t.until("one that ended is gone", async () => (await page.locator(".flow .work").count()) === 9);
    ok("the others were not made anew, and the focus stays", await page.evaluate(() => window.kept.isConnected && document.activeElement.dataset.key === "tests"));
    await page.evaluate(() => document.activeElement.blur());
    await page.mouse.move(2, 2);
    const wire = await page.evaluate(() => { const e = document.querySelector('.wires [data-key="sweep"] .wire'); const p = e.getPointAtLength(e.getTotalLength() / 9); const m = e.getScreenCTM(); return [p.x * m.a + m.e, p.y * m.d + m.f]; });
    t.quiet = true; // 404: this OMS has no such run
    await page.mouse.click(...wire);
    await t.until("a line leads to its page", async () => /#\/run\/sweep$/.test(page.url()) && /keeps no record/.test(await t.main()));
    t.quiet = false;

    // Back from there its row has the focus, and without a keyboard nothing stands out for that.
    await page.mouse.move(2, 2);
    await page.goBack();
    await t.until("the row has the focus again", async () => page.evaluate(() => document.activeElement.dataset.key === "sweep"));
    ok("and nothing is lit", !(await page.locator(".flow.lit").count()));

    // A job can turn into a group between keystrokes. Keep the same work in focus.
    const sweep = page.locator('.flow .work[data-key="sweep"]');
    await trace.selectOption('machine far-away');
    const repaint = path => page.evaluate(async path => (await import('/api.js')).refresh(path), path);
    const originalJobs = jobs;
    const oldSweep = jobs.find(j => j.id === 'sweep');
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await sweep.focus();
      ok(`unreachable machine shows observation not elapsed runtime at ${width}`, (await sweep.innerText()).includes('Last: running') && await sweep.locator('time').count() === 1 && !/2h/.test(await sweep.innerText()));
      jobs = [...originalJobs, { ...oldSweep, id: 'sweep2', job: '123321', seen_at: now - 7200 }];
      await repaint('/jobs');
      const group = page.locator('.flow button.work:focus');
      await t.until(`group follows focused job at ${width}`, async () => await group.count() === 1 && (await group.innerText()).includes('Last: running'));
      await page.keyboard.press('Enter');
      await t.until('focused group lists the original job', async () => (await page.locator('#quick').innerText()).includes('sweep2'));
      const snapshot = await page.locator('#quick').innerText();
      ok('snapshot keeps last status, individual times and Slurm numbers', ['Last: running', '2h ago', 'Slurm 123321', 'Slurm 153832', 'OMS sweep2'].every(label => snapshot.includes(label)) && /\dm ago/.test(snapshot), snapshot);
      await page.locator('#quick input').fill('123321');
      const only = page.locator('#quick [role=option]');
      ok('search by scheduler number finds the corresponding OMS run', await only.count() === 1 && (await only.innerText()).includes('OMS sweep2'));
      await page.keyboard.press('Escape');
      jobs = jobs.map(j => j.machine === 'far-away' ? { ...j, phase: 'queued' } : j);
      await repaint('/jobs');
      await t.until('queue change retains focus and last observation', async () => await group.count() === 1 && (await group.innerText()).includes('Last: queued'));
      jobs = originalJobs; await repaint('/jobs');
      await t.until('focus follows surviving job', async () => await sweep.count() === 1 && await sweep.evaluate(e => document.activeElement === e));
    }
    jobs = jobs.filter(j => j !== oldSweep); await repaint('/jobs');
    await t.until('focus falls back to the original project', async () => await page.locator('.flow .top:focus').count() === 1 && (await page.locator('.flow .top:focus').innerText()).includes('notes'));
    ok('removed host clears the route selection', await trace.inputValue() === '');
    jobs = originalJobs.map(j => j.id === 'fold' ? { ...j, started_at: now - 4 * 86400, seen_at: now - 3 * 86400 } : j);
    await repaint('/jobs'); await sweep.waitFor();
    await t.until('available machine does not imply a current job reading', async () => {
      const text = await page.locator('.flow .work[data-key="fold"]').innerText();
      return text.includes('Last: running') && text.includes('3d ago') && !text.includes('4d');
    });
    jobs = originalJobs; await repaint('/jobs');
    const savedLive = live;
    await page.setViewportSize({ width: 850, height: 640 });
    const source = page.locator('.flow button.place[data-lit="commands"]');
    await source.focus();
    live = live.filter(w => w.action !== 'job'); await repaint('/overview');
    await t.until('vanished tool leaves focus in the map', async () => !await source.count() && await trace.evaluate(el => el === document.activeElement));
    live = savedLive; await repaint('/overview'); await source.waitFor();
    await page.setViewportSize({ width: 390, height: 900 });
    const unavailable = r => r.fulfill({status: 500, json: {error: {kind: 'internal', message: 'probe failed'}}});
    t.quiet = true;
    await page.route('**/api/v1/machines', unavailable);
    await repaint('/machines');
    const map = page.locator('.where');
    await t.until('map identifies stale machines without losing rows', async () => (await map.innerText()).includes('Machine status: older reading') && (await map.locator('[data-key="fold"].work').innerText()).includes('Last: running'));
    const gone = r => r.abort();
    await page.route('**/api/v1/**', gone); await repaint('/machines');
    await t.until('a lost connection is told once, not for each of them', async () => (await t.main()).includes('No connection') && !await map.locator('.failed').count(), 5000);
    await page.unroute('**/api/v1/**', gone); await repaint('/overview'); await repaint('/machines');
    await page.route('**/api/v1/jobs', unavailable);
    await page.reload();
    await t.until('missing jobs and machines leave Pi rows visible', async () => (await map.innerText()).includes('Remote jobs: unavailable') && (await map.innerText()).includes('Machine status: unavailable') && await map.locator('.work[data-tool=pi]').count() > 0);
    for (const key of ['jobs', 'machines']) { await page.unroute('**/api/v1/' + key, unavailable); await repaint('/' + key); }
    await t.until('recovery clears warnings without hiding failed jobs', async () => !await map.locator('.failed').count() && await map.locator('.work.bad').count() > 0 && !await map.locator('[data-key="fold"].work .warn').count());
    t.quiet = false;
    await page.setViewportSize({width:1440,height:1600});

    // The words of a proposal wait in the box of its Pi, for the user to send.
    ok("the first line counts what Pi asks and does", /1 question for you,\s*\d+ at work/.test(await t.text(".home h1")), await t.text(".home h1"));
    await page.click('.today .row:has-text("Tidy the rest")');
    const box = page.locator(".write textarea");
    await t.until("its conversation opens with the words", async () => /#\/session\/s-works$/.test(page.url()) && (await box.inputValue()) === items[2].words);
    for (const [width, height] of sizes) {
      await page.setViewportSize({ width, height });
      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      await t.until(`they are read from their beginning at ${width}, in up to half of the page`, () => box.evaluate((e) => e.scrollTop === 0 && e.clientHeight <= innerHeight / 2 && (e.clientHeight > innerHeight / 2 - 40 || e.scrollHeight <= e.clientHeight + 1)));
    }
    await t.look("main-words", null, sizes);
    await page.setInputFiles('.write input[type=file]', { name: 'review.md', mimeType: 'text/markdown', buffer: Buffer.from('fixture') });
    await t.until('attachment is part of the draft before close', async () => page.evaluate(() => JSON.parse(sessionStorage.getItem('oms-box s-works')).pictures?.length === 1));
    // That Pi is closed before they are sent.
    t.closedSession = "s-works"; // Its in-flight reads can also fail during navigation.
    pis.splice(2, 1)[0].leave?.();
    await page.reload();
    await t.until("the words outlive its conversation", async () => (await t.main()).includes("not open in any Pi") && (await t.main()).includes("Then go on."));
    await t.look("main-left", null, sizes);
    await page.setViewportSize({width:320,height:672});
    ok('closed session explains what stays behind', (await t.main()).includes('Attachments: 1 · The original draft stays here.'));
    await page.click('button:text-is("Copy text only to project")');
    await t.until("and wait in its project", async () => (await t.text(".offer")).includes("Then go on."));
    ok('original and attachment survive together', await page.evaluate(words => {
      const r = JSON.parse(sessionStorage.getItem('oms-box s-works'));
      return r.draft === words && r.pictures?.[0]?.name === 'review.md';
    }, items[2].words));
    ok('recovery actions follow a bounded scrollable preview', await page.locator('.offer .recovery').evaluate(e => e.scrollHeight > e.clientHeight && e.clientHeight <= innerHeight * .31));
    t.closedSession = null;
    pis.splice(0, 1)[0].leave?.();
    await t.go("#/");
    await t.until("another Pi is gone", async () => (await page.locator('.today .row[href*="/project/"]').count()) === 2);
    await page.click('.today .row:has-text("training")');
    await t.until("without a Pi they are on the page of the project", async () => (await t.text(".offer")).includes("send it again. Look first"));
    await t.look("main-offer", null, sizes);
    await page.reload();
    await t.until("also after a reload", async () => (await page.locator(".offer").count()) === 1);
    ok("nothing was sent by itself", pis.every((p) => !p.got.length) && !pi.got.length && asked.length === 1);

    // Few rows, and higher places than those: a long name with a state below it.
    live = [run("asks", id(one), { provider: null })];
    jobs = ["a-cluster", "far-away", LONG].map((machine, i) => job(`one${i}`, "running", { machine, project_id: id(one) }));
    await page.unroute("**/api/v1/machines");
    await page.route("**/api/v1/machines", (r) => r.fulfill({ json: { local: null, machines: [lab(LONG, { state: "login_required" }), lab(`b-${LONG}`, { off: ["n1 is down"] }), lab(`c-${LONG}`, { off: ["n1 is down"] }), lab(`d-${LONG}`, { off: ["n1 is down"] })] } }));
    await t.go("#/");
    await t.until("long names", async () => (await page.locator(".to:not(.sources) .place").count()) === 7 && await page.locator('.sources .place').count() >= 2);
    await joined("long names");
    await t.look("main-long", null, sizes);

    // A tall machine column must not stretch wires away from one project row.
    for (const remaining of pis.splice(0)) remaining.leave?.();
    jobs = [];
    await page.reload();
    await t.until('one local row and four unavailable machines', async () => await page.locator('.flow .work').count() === 1 && await page.locator('.flow .place.ill').count() === 4);
    await joined('one local row');
    // Nothing at work is one line. Who only reads is offered no question.
    live = [];
    await page.reload();
    await t.says("Nothing runs now.");
    ok("and no picture, but the machines that are down", !(await page.locator(".flow").count()) && (await page.locator(".to.only .place.ill").count()) === 4);
    await t.look("main-quiet", null, sizes);
    t.quiet = true;
    await t.login(home.code());
    t.quiet = false;
    today = good;
    await page.reload();
    await t.until("a login that only reads sees the list", async () => (await page.locator(".today .row").count()) === 3);
    ok("and no button", !(await page.locator(".today button").count()));
    today = none;
    await page.reload();
    await t.says("What runs where");
    // The overview and the separately fetched suggestion card can finish in either order.
    await t.until("nor an empty card", async () => !(await page.locator(".today").count()));
    return [home, f];
  },

  /// An OMS that has done nothing yet, and the login.
  async empty(browser) {
    const home = new Home();
    const code = await home.up();
    const f = await front(home, []);
    const t = await Tab.open(browser, f.base);
    await t.page.goto(f.base);
    await t.until("the login", async () => (await t.text()).includes("Login code"));
    await t.look("login");
    await t.page.fill("#code", "WRONGCODE1");
    await t.page.keyboard.press("Enter");
    await t.until("a wrong code says why", async () => (await t.text()).includes("Could not log in"));
    await t.look("login-wrong");
    await t.login(code);
    for (const [name, hash] of Object.entries({ overview: "#/", inbox: "#/inbox", projects: "#/projects", machines: "#/machines", jobs: "#/jobs", usage: "#/usage" })) {
      await t.go(hash);
      await t.look(`empty-${name}`);
    }
    await t.go("#/");
    ok("an empty OMS says so", /OMS knows no project yet/.test(await t.main()) && /No Pi session is open/.test(await t.main()), await t.main());
    return [home, f];
  },

  /// The first project, by somebody who has none: the way to it, and why a folder is refused.
  async firstProject(browser) {
    const home = new Home({ terminal: true }), one = home.repo("shop"), code = await home.up("--terminal");
    mkdirSync(join(one, "src"));
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    await page.evaluate(() => localStorage.setItem("oms-appearance", JSON.stringify({ lang: "ko" }))); await page.reload();
    await t.says("아직 프로젝트가 없습니다");
    ok("the overview leads to adding one", await page.locator('#main .empty a[href="#/projects"], #main a[href="#/projects"]').filter({ hasText: "추가" }).count() === 1);
    await t.go("#/machines");
    ok("a machine is added in a file, and not in the settings of this page", /~\/\.config\/oms\/config\.toml에 \[machines\.이름\]을 추가/.test(await t.main()), await t.main());
    await t.go("#/projects");
    ok("and there the words name the button above", (await t.main()).includes("위에서 추가") && !await page.locator('#main a[href="#/projects"]').count());
    t.quiet = true; // refused with 409
    for (const [folder, why] of [["work/shop", "전체 경로"], ["~/work/none", "폴더가 없거나"], ["~/work/shop/src", "실제 프로젝트 루트"]]) {
      await page.locator("#main button").filter({ hasText: "프로젝트 추가" }).click();
      await page.locator("#desk input").fill(folder); await page.locator("#desk input").press("Enter");
      await t.until(`${folder} is refused in the language of the page`, async () => (await t.main()).includes("프로젝트 추가 실패") && (await t.main()).includes(why), 5000);
    }
    await page.locator("#main button").filter({ hasText: "프로젝트 추가" }).click();
    await page.locator("#desk input").fill("~/work/shop"); await page.locator("#desk input").press("Enter");
    await page.locator('#main a[href^="#/project/"]').first().click();
    await page.route("**/open", (r) => r.fulfill({ status: 409, json: { error: { kind: "refused", message: "`pi` is not in the PATH that `oms web` was started with" } } }));
    await page.getByRole("button", { name: "여기서 Pi 열기…", exact: true }).click();
    await page.locator("#ask").getByRole("button", { name: "Pi 열기", exact: true }).click();
    await t.until("and so is a Pi that cannot be opened", async () => (await t.main()).includes("PATH에 `pi`가 없습니다"), 5000);
    return [home, f];
  },

  /// The conversation: how it grows, who reads above, what is typed.
  async agents(browser) {
    const { home, one, ids } = seeded();
    const group = "gtest";
    home.copy(ids.failed, "rfailed", { session: "s-open", task: "Check imports 보고서", group, provider: "codex", model: "review-fast", served_model: null });
    home.copy(ids.unchecked, "rverify", { session: "s-open", task: "Check build", group, provider: "agy", model: "build-auto", served_model: "build-model-extended-context", effort: "medium" });
    home.copy(ids.patch, "rdocs", { session: "s-open", group: "gdocs", task: "Update docs" });
    home.copy(ids.asked, "rhidden", { session: "s-other", group, task: "A different session" });
    const code = await home.up();
    const pis = [];
    const f = await front(home, pis);
    const t = await Tab.open(browser, f.base, code);
    const project = (await t.api("/projects")).projects.find((p) => p.root === one).id;
    const { pi } = talks(home, one, project);
    pis.push(pi, new Pi({ ...pi.row, id: "s-next", name: "Plan the release", pid: 4243 }));
    pis.forEach(f.join);
    const { page } = t;
    const reads = [];
    page.on("request", (req) => { if (req.url().includes("/runs?session=")) reads.push(req.url()); });
    await page.route(/\/runs\?session=s-open$/, async (route) => {
      const response = await route.fetch();
      const goal = { state: "active", total: 4, verified: 2, max_workers: 3, turns: 5, max_turns: 20, objective: "Check the release on desktop and mobile." };
      await route.fulfill({ response, json: { ...await response.json(), goal } });
    });
    await t.go("#/session/s-open");
    await t.says("Which file is it?");
    await page.locator(".top .ways .signal").waitFor();
    const draft = page.locator(".write textarea");
    const picker = page.locator(".commands");
    const before = await draft.boundingBox();
    await draft.fill("/");
    await t.until("command list floats above the unmoved field and scrolls", async () => {
      const rect = await picker.boundingBox();
      const now = await draft.boundingBox();
      return rect && rect.y >= 0 && rect.y + rect.height <= now.y && Math.abs(before.y - now.y) < 1
        && rect.width <= 340 && rect.height <= 204 && picker.evaluate((el) => el.scrollHeight > el.clientHeight);
    });
    await draft.press("ArrowUp");
    await t.until("the last match scrolls into view without moving focus", async () => picker.evaluate((el) => {
      const last = el.querySelector("[aria-current]");
      return last && last.textContent === "/help" && last.getBoundingClientRect().bottom <= el.getBoundingClientRect().bottom + 1 && document.activeElement.matches("textarea");
    }));
    await draft.press("Escape");
    await t.until("Escape dismisses only the picker", async () => !(await picker.count()) && await draft.inputValue() === "/" && await draft.evaluate((e) => e === document.activeElement));
    await draft.fill("/mo");
    await draft.press("ArrowDown");
    await draft.press("Enter");
    await page.locator("#about:popover-open").waitFor();
    await page.keyboard.press("Escape");
    await t.until("a selected command runs locally", async () => await draft.inputValue() === "" && !pi.got.length);
    await draft.fill("/ne");
    await page.locator('.commands button:text-is("/new")').waitFor();
    await draft.press("Tab");
    ok("a single shortcut completes without starting anything", await draft.inputValue() === "/new" && !pi.got.length && !(await page.locator("#ask[open]").count()));
    await draft.press("Enter");
    await page.locator('#ask[open] button:text-is("Start new session")').waitFor();
    await page.locator('#ask button:text-is("Go back")').click();
    ok("cancelling /new stays in the original conversation", page.url().endsWith("/s-open") && !pi.got.length && await draft.inputValue() === "");
    await draft.fill("/resu");
    await page.locator('.commands button:text-is("/resume")').click();
    await page.locator('[data-key="resume"] a[href="#/session/s-next"]').waitFor();
    ok("resume lists other open sessions in the same project", !(await page.locator('[data-key="resume"] a[href="#/session/s-open"]').count()));
    await page.keyboard.press("Escape");
    await draft.fill("/model");
    await draft.press("Enter");
    await page.locator("#about:popover-open").waitFor();
    ok("the session menu shows model and New session", (await t.text("#about")).includes("New session") && !pi.got.length);
    await page.keyboard.press("Escape");
    await draft.fill("Do not send");
    ok("no agent history read before opening", !reads.length);
    await page.locator('.top [data-tab="agents"]').click();
    await t.until("only this session's four subagents", async () => (await page.locator(".swarm a.row").count()) === 4);
    const panel = await t.text(".console");
    ok("group, activity and failures", ["Team", "Check imports", "failed", "Check build", "check failed", "Write the tests", "Run make a.txt", "running"].every((s) => panel.includes(s)) && !panel.includes("A different session"), panel);
    const agent = (id) => page.locator(`.swarm a.row[data-key="${id}"]`);
    const reported = await agent("rverify").innerText();
    ok("the same row identifies provider and both models", ["agy", "build-auto", "build-model-extended-context"].every((v) => reported.includes(v)), reported);
    const selected = await agent("rfailed").innerText();
    ok("the selected model stays with its own provider", selected.includes("codex") && selected.includes("review-fast (selected)") && !selected.includes("build-model"), selected);
    ok("the reported model is clearly distinguished", reported.includes("build-model-extended-context (reported)") && reported.includes("Selected: build-auto"), reported);
    const goal = page.locator("details.agent-goal");
    await goal.locator("summary").click();
    ok("goal progress counts criteria, not finished runs", await goal.locator("progress").evaluate((e) => e.value === 2 && e.max === 4));
    await t.look("agents");
    await goal.locator("summary").click();
    await page.getByRole("button", { name: "Ask Pi about rfailed · draft" }).click();
    await t.until("a card only appends a reference to the local draft", async () => (await draft.inputValue()).startsWith("Do not send") && (await draft.inputValue()).includes("rfailed") && !pi.got.length);
    const views = page.getByRole("group", { name: "Agent view", exact: true });
    await views.getByText("Timeline").click();
    await draft.fill("/swarm board");
    await draft.press("Enter");
    await t.until("swarm board is local, even from Timeline", async () => (await page.locator(".swarm a.row").count()) === 4 && !pi.got.length && !(await draft.inputValue()));
    await draft.fill("Do not send");
    const member = `4243:${"b".repeat(32)}`, from = `4242:${"a".repeat(32)}`, posts = [];
    const audience = [member];
    pi.control = ({ post }) => {
      const roster = { from, members: audience, limited: false };
      if (!post) return { result: "feed", ...roster, posts };
      posts.push({ id: post.id, peer: from, mention: post.target, at: Math.floor(Date.now() / 1000), text: post.text });
      return { result: "posted", ...roster, id: post.id, unconfirmed: [member] };
    };
    await page.locator(".panel-top").getByText("Messages", { exact: true }).click();
    const feed = page.locator("#desk");
    await feed.locator("select").selectOption(member);
    await feed.locator("textarea").fill("한".repeat(700));
    const publish = feed.getByRole("button", { name: "Post", exact: true });
    ok("the public board counts bytes", await publish.isDisabled());
    await feed.locator("textarea").fill("<b>board only</b>");
    await publish.click();
    await t.until("public posts are text; a missed receipt stays visible", async () => (await feed.innerText()).includes("unconfirmed") && (await feed.innerText()).includes("<b>board only</b>"));
    await page.keyboard.press("Escape");
    ok("mentions do not send chat or worker instructions", posts.length === 1 && posts[0].mention === member && !pi.got.length && await draft.inputValue() === "Do not send");
    const openBoard = () => page.locator('.panel-top').getByText('Messages', { exact: true }).click();
    const note = feed.locator('textarea'), refreshBoard = feed.getByRole('button', { name: 'Refresh' });
    await openBoard(); await feed.locator('select').selectOption(member);
    await note.fill('Late receipt'); page.once('dialog', d => d.dismiss()); await page.keyboard.press('Escape');
    ok('discard cancelled', await feed.isVisible() && await note.inputValue() === 'Late receipt');
    let unblock, lastPost, sends = 0;
    const waitPost = new Promise(done => { unblock = done; });
    await page.route('**/sessions/s-open/swarm', async route => {
      const { post } = route.request().postDataJSON();
      if (!post) return route.continue();
      lastPost = post;
      if (++sends === 1) {
        await waitPost;
        return route.fulfill({ json: { result: 'posted', id: post.id, unconfirmed: [member] } });
      }
      return route.fulfill({ json: { result: 'unknown' } });
    });
    await publish.click(); await t.until('one pending post', async () => sends === 1);
    await page.keyboard.press('Escape'); await openBoard();
    ok('pending is copyable', await note.inputValue() === 'Late receipt' && await note.isEnabled() && !await note.isEditable());
    unblock(); await t.until('receipt returns after reopen', async () => await note.isEditable() && !await note.inputValue() && (await feed.innerText()).includes('unconfirmed'));
    await note.fill('Check unknown'); await publish.click(); await t.until('unconfirmed', async () => (await feed.innerText()).includes('Delivery unknown'));
    await page.keyboard.press('Escape'); await openBoard(); await t.until('unknown stays locked', async () => await refreshBoard.isEnabled() && !await note.isEditable() && await note.isEnabled() && await note.inputValue() === 'Check unknown' && await publish.isDisabled());
    const entry = { peer: member, mention: lastPost.target, id: lastPost.id, text: lastPost.text, at: Math.floor(Date.now()/1000) };
    posts.push(entry); await refreshBoard.click(); await t.until('another author cannot resolve it', async () => await refreshBoard.isEnabled() && (await feed.innerText()).includes('Delivery unknown'));
    entry.peer = from; await refreshBoard.click(); await t.until('local copy not a receipt', async () => (await feed.innerText()).includes('Visible locally') && await publish.isDisabled());
    const clear = feed.getByRole('button', { name: 'New note' });
    page.once('dialog', d => d.dismiss()); await clear.click(); ok('no implicit reset', await note.inputValue() === 'Check unknown');
    page.once('dialog', d => d.accept()); await clear.click(); ok('fresh empty editor only', await note.isEditable() && !await note.inputValue() && sends === 2 && !pi.got.length);
    await note.fill('Review audience');
    audience.push(...Array.from({ length: 30 }, (_, i) => `${4101000 + i}:${'c'.repeat(32)}`));
    await refreshBoard.click();
    const people = feed.locator('.peer-audience details');
    await t.until('new readers require a fresh choice even if the mention remains', async () => await people.locator('div').isVisible() && await publish.isDisabled() && !await feed.locator('select').inputValue());
    await feed.locator('select').selectOption(member);
    await people.locator('summary').click();
    const wide = page.viewportSize();
    await page.setViewportSize({ width: 320, height: 680 }); await note.focus();
    await page.setViewportSize({ width: 320, height: 232 });
    await t.until('note and public post controls fit above the keyboard', () => feed.evaluate(d => {
      const rect = selector => d.querySelector(selector).getBoundingClientRect();
      const top = rect('.desk-title'), field = rect('textarea'), post = rect('.peer-controls button:last-child');
      return d.scrollWidth <= d.clientWidth && top.top >= 0 && field.top >= top.bottom && post.bottom <= innerHeight && post.right <= innerWidth;
    }));
    ok('review alone never posts', sends === 2 && await publish.isEnabled() && await note.inputValue() === 'Review audience');
    page.once('dialog', d => d.accept()); await page.keyboard.press('Escape'); await page.setViewportSize(wide);
    await views.getByText("Insights").click();
    const insights = page.locator(".insights");
    await insights.waitFor();
    ok("outcomes and membership are scoped to this session", await insights.locator(".team-tree a").count() === 4 && (await insights.innerText()).includes("3/4 ended"));
    if (opt.out) await page.screenshot({ path: join(opt.out, "agent-insights.png") });
    await page.locator(".agent-views").getByText("Review results").click();
    await page.getByText("Clear selection", { exact: true }).click();
    ok("review requires a selection", await page.getByText("Review selected", { exact: true }).isDisabled());
    await page.getByText("First 8 failures", { exact: true }).click();
    ok("only failures and failed checks are selected", await page.locator(".review-picks input:checked").count() === 2);
    if (opt.out) await page.screenshot({ path: join(opt.out, "agent-selection.png") });
    const review = page.getByText("Review selected", { exact: true }), reports = page.locator(".team-reports");
    let releaseReview;
    const blocked = new Promise(done => { releaseReview = done; });
    await page.route("**/api/v1/runs/rverify", async route => { await blocked; await route.continue(); }, { times: 1 });
    try {
      await review.click();
      ok("a pending comparison locks its selection", await review.isDisabled() && !await page.locator(".review-picks input:enabled").count() && await page.getByText("Clear selection", { exact: true }).isDisabled());
    } finally { releaseReview(); }
    await t.until("two results arrive", async () => await reports.locator("section").count() === 2 && await review.isEnabled());
    const reportText = await reports.innerText();
    ok("comparison shows both failure causes and the actual model", [home.record("rfailed").error.message, "check failed", "make test", "exit 2", "1 of 9 failed", "build-model-extended-context"].every(s => reportText.includes(s)));
    if (opt.out) await page.screenshot({ path: join(opt.out, "agent-results.png") });
    await page.setViewportSize({ width: 320, height: 680 });
    ok("first result visible without scrolling the entire picker", await reports.evaluate(el => el.getBoundingClientRect().top < innerHeight - 150 && el.closest("dialog").scrollWidth <= el.closest("dialog").clientWidth + 1));
    if (opt.out) await page.screenshot({ path: join(opt.out, "agent-results-phone.png") });
    await page.locator(".review-selection summary").click();
    await page.getByText("Clear selection", { exact: true }).click();
    ok("new selection clears old reports", !await reports.locator("section").count() && await review.isDisabled());
    await page.getByText("First 8 failures", { exact: true }).click();
    await page.route("**/api/v1/runs/rverify/patch", route => route.fulfill({ json: { files: [], more_files: 1 } }), { times: 1 });
    await review.click();
    await t.until("a partial list cannot claim no overlap", async () => (await feed.innerText()).includes("Incomplete comparison"));
    await page.getByText("Draft retry for selected failures").click();
    await t.until("retry draft excludes active and successful runs", async () => {
      const text = await draft.inputValue();
      return text.includes("rfailed") && text.includes("rverify") && !text.includes("rdocs") && text.startsWith("Do not send");
    });
    await t.until("mobile retry reveals the existing draft", async () => await draft.isVisible() && await draft.evaluate(el => el === document.activeElement) && !pi.got.length);
    await draft.fill("Do not send");
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator('.top [data-tab="agents"]').click();
    await views.getByText("Timeline").click();
    await t.until("timeline links to session agents", async () => await page.locator(".agent-timeline a").count() >= 4);
    const event = page.locator(".agent-timeline a").first();
    const eventKey = await event.getAttribute("data-key");
    await event.click();
    await page.getByRole("button", { name: "All agents" }).click();
    await t.until("timeline restores the same event", () => page.evaluate((key) => document.activeElement.dataset.key === key, eventKey));
    await views.getByText("Board").click();
    const board = page.locator(".swarm");
    await board.waitFor();
    ok("board separates failed checks and running agents on this page only", await board.locator('[data-stage="failed"] a.row').count() === 2
      && await board.locator('[data-stage="working"] a.row').count() === 1 && await board.locator("a.row").count() === 4
      && !(await board.innerText()).includes("A different session"));
    const cards = await board.innerText();
    ok("board identifies the team, run and models", ["gtest", "build-model-extended-context", "rverify", "review-fast"].every((s) => cards.includes(s)), cards);
    if (opt.out) await page.screenshot({ path: join(opt.out, "swarm.png") });
    await page.setViewportSize({ width: 320, height: 740 });
    ok("board fits the narrow panel", await board.evaluate((el) => el.scrollWidth <= el.clientWidth + 1));
    const team = page.locator("select.swarm-team");
    const only = async (...wanted) => JSON.stringify(await board.locator("a.row").evaluateAll((rows) => rows.map((e) => e.dataset.key).sort())) === JSON.stringify(wanted);
    await team.selectOption("team:gdocs");
    await t.until("only the documentation team remains with its pending patch", async () => await only("rdocs")
      && (await board.locator('[data-stage="attention"]').innerText()).includes("patch to review"));
    await team.selectOption("team:gtest");
    await t.until("stages and counts reflect only this session's selected team", async () => await only("rfailed", "rverify")
      && await board.locator("section").count() === 1 && await board.locator('[data-stage="failed"] h3 .quiet').innerText() === "2");
    await board.locator('a.row[data-key="rfailed"]').click();
    await page.getByRole("button", { name: "All agents" }).click();
    await board.waitFor();
    await t.until("back from a card restores team and keyboard focus", async () => await only("rfailed", "rverify")
      && page.evaluate(() => document.activeElement.matches('a.row[data-key="rfailed"]')));
    await team.selectOption("alone");
    await t.until("independent work stays accessible", () => only("rlive1"));
    await team.selectOption("");
    await t.until("all teams restores the original session", () => only("rdocs", "rfailed", "rlive1", "rverify"));
    let ended = false;
    await page.route(/\/runs\?session=s-open$/, async (route) => {
      const response = await route.fetch(), json = await response.json();
      await route.fulfill({ response, json: { ...json, runs: json.runs.map((r) => ended && r.id === "rlive1" ? { ...r, status: "succeeded", finished_at: r.created_at + 60 } : r) } });
    });
    const going = board.locator('li[data-key="card rlive1"]');
    for (const [what, stage] of [["a.row", "succeeded"], ["button", "working"]]) {
      await going.locator(what).focus();
      ended = !ended; await page.evaluate(async (path) => (await import("/api.js")).refresh(path), `/projects/${project}/runs?session=s-open`);
      await board.locator(`[data-stage=${stage}] li[data-key="card rlive1"]`).waitFor();
      ok(`the focus goes along when its run is ${stage}`, await going.locator(what).evaluate((e) => e === document.activeElement), await page.evaluate(() => document.activeElement.textContent));
    }
    ok("board replaces the duplicate list", !await views.getByText("List").count());
    const search = page.locator(".agent-search");
    for (const [term, ...ids] of [["보고서".normalize("NFD"), "rfailed"], ["Run make a.txt", "rlive1"], ["patch to review", "rdocs", "rverify"]]) {
      await search.fill(term);
      await t.until(`search includes ${term}`, () => only(...ids));
    }
    const immediate = (value, key) => search.evaluate((el, input) => {
      el.focus(); el.value = input.value; el.dispatchEvent(new Event("input", { bubbles: true }));
      el.dispatchEvent(new KeyboardEvent("keydown", { key: input.key, bubbles: true, cancelable: true }));
    }, { value, key });
    await immediate("no such agent 90909", "Enter");
    await t.until("immediate Enter cannot open the previous result", async () => await page.locator(".console-empty").count() === 1 && await search.evaluate(el => el === document.activeElement));
    await immediate("agy build", "ArrowDown");
    await t.until("immediate Down follows the new provider and task search", async () => await only("rverify") && await agent("rverify").evaluate(el => el === document.activeElement));
    await page.locator(".agent-search").press("Enter");
    await page.getByRole("button", { name: "All agents" }).click();
    await t.until("keyboard result restores search and focus", async () => await only("rverify") && await agent("rverify").evaluate((a) => a === document.activeElement));
    await page.locator(".agent-search").fill("");
    await page.locator('.stage-picks [data-key="failed"]').click();
    await t.until("one tap isolates failed checks", () => only("rfailed", "rverify"));
    await page.getByText("Clear filters", { exact: true }).focus(); await page.keyboard.press("Enter");
    await t.until("and the search has the focus, by keys", () => page.evaluate(() => document.activeElement.matches(".agent-search")), 2000);
    await t.until("clear restores all stages", () => only("rdocs", "rfailed", "rlive1", "rverify"));
    await agent("rverify").waitFor();
    for (const width of [320, 1040, 1440]) {
      await page.setViewportSize({ width, height: 740 });
      const visible = await page.locator(".console-head").evaluate((head) => {
        const title = head.querySelector('.panel-owner strong');
        return !head.querySelector('[data-tab]') && title?.innerText === 'Agents' && title.offsetWidth > 0
          && title.getBoundingClientRect().right <= head.querySelector('.dismiss').getBoundingClientRect().left
          && head.scrollWidth <= head.clientWidth && head.offsetHeight <= 52;
      });
      ok(`one compact title row without a tab strip at ${width}`, visible);
      ok(`model names fit the panel at ${width}`, await agent("rverify").locator(".agent-model").evaluate((el) => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth + 1));
    }
    const addTool = async kind => {
      await page.locator('.split-add').click(); await page.locator(`.split-choices [data-pane=${kind}]`).click();
    };
    await addTool('project');
    const projectPane = page.locator('[data-tool=project]');
    await t.until('Project opens independently beside Agents', async () => (await projectPane.innerText()).includes('nothing changed')
      && await agent('rverify').isVisible() && await projectPane.locator(`a[href="#/project/${project}"]`).count() === 1);
    await projectPane.locator('.dismiss').click();
    await page.locator('[data-tool=agents] .dismiss').focus();
    await page.keyboard.press("Escape");
    await t.until("Escape returns to Agents", async () => !await page.locator(".console").count() && await page.locator('.top [data-tab="agents"]').evaluate((e) => document.activeElement === e));
    ok("the draft survived the panel", await draft.inputValue() === "Do not send" && !pi.got.length);
    await page.setViewportSize({ width: 360, height: 720 });
    await page.locator(".switcher").click();
    await page.locator('.projs a[href="#/session/s-next"]').click();
    await t.until("phone switches sessions without sending the draft", async () => page.url().endsWith("/s-next") && (await t.text(".talk h1")) === "Plan the release" && await draft.inputValue() === "" && !pi.got.length);
    await page.locator(".switcher").click();
    await page.locator('.projs a[href="#/session/s-open"]').click();
    await t.until("the draft belongs to its own conversation", async () => await draft.inputValue() === "Do not send");
    await page.locator('.top [data-tab="agents"]').click();
    await addTool('project');
    await projectPane.locator('.dismiss').click();
    await page.locator('.split-tabs button').last().click();
    await page.keyboard.press("g");
    await page.keyboard.press("o");
    await page.keyboard.press("Escape");
    await t.until("phone panel keeps shortcuts local and returns to visible trigger", async () => page.url().endsWith("/s-open")
      && await page.locator('.top [data-tab="agents"]').evaluate((el) => document.activeElement === el));
    await page.locator('.top [data-tab="agents"]').click();
    await agent("rfailed").click();
    await t.until("the run is read beside the conversation", async () => page.url().endsWith("/s-open") && (await t.text(".console")).includes("Open as a page"));
    // The link is available before the run detail and its heading have loaded.
    await t.until("the focus goes along to the run", () => page.evaluate(() => document.activeElement.matches(".console h1")));
    await t.look("agent-in-panel");
    // Where the panel fills the window it makes room for the box when words for Pi are put there.
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator(".console .expand").click();
    await page.locator('.console button:text-is("Follow up in Pi")').click();
    await t.until("a follow-up from the wide panel is seen", async () => await draft.isVisible() && (await draft.inputValue()).includes("Follow up on run rfailed"), 1000);
    await draft.fill("Do not send");
    // A phone keeps the run in its own tab while the owner has the draft.
    await page.setViewportSize({ width: 360, height: 720 });
    await page.locator('.split-tabs button').last().click();
    await page.locator('.console button:text-is("Follow up in Pi")').click();
    await t.until("a follow-up is seen in the box at once", async () => !await page.locator(".console").isVisible() && await draft.isVisible() && /Do not send[^]*Follow up on run rfailed/.test(await draft.inputValue()), 1000);
    await page.locator('.top [data-tab="agents"]').click();
    await t.until('returning to Agents keeps the inspected run mounted', async () => await page.locator('.console button:text-is("All agents")').isVisible());
    await t.until('the focus goes along, as its button makes room', () => page.evaluate(() => Boolean(document.activeElement.closest('.console-head'))), 2000);
    await page.locator('.console button:text-is("All agents")').click();
    await t.until("the focus goes back to its row", () => page.evaluate(() => document.activeElement.dataset.key === "rfailed"));
    ok("a phone shows how each ended", /check failed/.test(await t.text(".console")));
    await page.getByRole("button", { name: "Ask Pi about rfailed · draft" }).click();
    await t.until("mobile Ask Pi reveals the unsent draft", async () => await draft.isVisible() && await draft.evaluate(el => el === document.activeElement) && (await draft.inputValue()).includes("Check run rfailed") && !pi.got.length);
    await page.locator('.top [data-tab="agents"]').click();
    await agent("rfailed").click();
    await page.locator('.console a:text-is("Open as a page")').click();
    await t.until("a worker opens its run", async () => page.url().includes("#/run/rfailed"));

    // Never start a real Pi here. The socket fixture has no tmux, so supply its terminal name too.
    await page.setViewportSize({ width: 1440, height: 900 });
    await t.go("#/session/s-open");
    await t.says("Which file is it?");
    await page.locator(".console-head .dismiss").click();
    await draft.fill("Keep this draft");
    const opened = [];
    const fresh = new Pi({ ...pi.row, id: "s-fresh", pid: 4244, boot: "f0f0f0f0", name: "Fresh session", terminal: "shop-2" });
    await page.route("**/api/v1/projects/*/open", async (route) => {
      const req = route.request();
      opened.push([req.method(), new URL(req.url()).pathname, req.headers()["x-oms-act"], req.postDataJSON()]);
      if (!pis.includes(fresh)) { pis.push(fresh); f.join(fresh); }
      await route.fulfill({ json: { result: "opened", terminal: fresh.row.terminal } });
    });
    await page.route("**/api/v1/sessions", async (route) => {
      const response = await route.fetch();
      const data = await response.json();
      for (const s of data.sessions) if (s.id === fresh.row.id) s.terminal = fresh.row.terminal;
      await route.fulfill({ response, json: data });
    });
    const row = page.locator(`.projs [data-key="${project}"]`);
    const link = row.locator(".proj-link");
    const add = row.getByRole("button", { name: "New session in shop", exact: true });
    const shown = () => add.evaluate((el) => Number(getComputedStyle(el).opacity) > 0.9 && getComputedStyle(el).pointerEvents !== "none");
    await page.mouse.move(700, 400);
    ok("the sidebar stays quiet without hover", !await shown());
    await link.hover();
    await t.until("hover reveals New session", shown);
    await add.click();
    await page.locator('#ask[open] button:text-is("Go back")').click();
    await page.mouse.move(700, 400);
    await link.focus();
    await page.keyboard.press("Tab");
    const toggle = row.locator(".proj-toggle");
    ok("Tab from the project link reaches its fold button", await toggle.evaluate((e) => e === document.activeElement));
    await page.keyboard.press("Enter");
    await t.until("collapse preserves the current project, focus and draft", async () => (await toggle.getAttribute("aria-expanded")) === "false"
      && await toggle.evaluate((e) => e === document.activeElement) && !await row.locator(".proj-session").count() && await draft.inputValue() === "Keep this draft");
    await page.keyboard.press("Enter");
    await t.until("expand restores session links", async () => await row.locator(".proj-session").count() > 0);
    await page.keyboard.press("Tab");
    ok("next Tab reaches the same New session button", await add.evaluate((el) => el === document.activeElement) && await shown());
    await page.keyboard.press("Enter");
    await page.locator("#ask[open]").waitFor();
    await page.keyboard.press("Escape");
    ok("cancelling by mouse or keyboard keeps the draft without posting", !opened.length && !pi.got.length && await draft.inputValue() === "Keep this draft");
    await page.setViewportSize({ width: 360, height: 720 });
    await page.locator(".switcher").click();
    await t.until("phone drawer needs no hover", shown);
    await toggle.click();
    await t.until("phone can fold without closing its drawer", async () => await add.isVisible() && !await row.locator(".proj-session").count());
    await toggle.click();
    await t.until("phone can reopen sessions", async () => await row.locator(".proj-session").count() > 0);
    await add.click();
    await page.locator('#ask[open] button:text-is("Start new session")').click();
    await t.until("the new session opens with its own draft", async () => page.url().endsWith("/s-fresh") && (await t.text(".talk h1")) === fresh.row.name && await draft.inputValue() === "");
    ok("one fresh request in the selected project", JSON.stringify(opened) === JSON.stringify([["POST", `/api/v1/projects/${project}/open`, "1", { fresh: true }]]) && !pi.got.length && !fresh.got.length);
    const sample = (await t.api(`/projects/${project}/runs?session=s-open`)).runs[0];
    const older = [];
    let shifted = false, releaseOlder;
    const boundary = new Promise(done => { releaseOlder = done; });
    await page.route("**/runs?session=s-fresh*", async (route) => {
      const before = new URL(route.request().url()).searchParams.get("before");
      if (before) older.push(before);
      const card = (i) => ({ ...sample, id: `r${i}`, task: `Task ${i}`, session: "s-fresh" });
      if (shifted && !before) return route.fulfill({ json: { runs: [card(99), ...Array.from({ length: 11 }, (_, i) => card(i))], next: "new.cursor" } });
      if (before === "new.cursor") {
        await boundary;
        return route.fulfill({ json: { runs: [card(11), card(12), card(13)], next: null } });
      }
      return route.fulfill({ json: before ? { runs: [card(11), card(12)], next: null } : { runs: Array.from({ length: 12 }, (_, i) => card(i)), next: "a.b" } });
    });
    await page.locator('.top [data-tab="agents"]').click();
    await t.until("first board page", async () => await board.locator("a.row").count() === 12);
    await page.locator(".console-body").evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await t.until("scroll appends older cards without replacing or repeating a run", async () => await board.locator("a.row").count() === 13 && await agent("r0").count() && await agent("r12").count());
    ok("one older cursor read", older.join() === "a.b");
    await agent("r12").focus();
    shifted = true;
    try {
      await page.evaluate(async id => (await import("/api.js")).refresh(`/projects/${id}/runs?session=s-fresh`), project);
      await t.until("page boundary moves after insertion", async () => older.includes("new.cursor") && await agent("r99").count() === 1);
      ok("focused older run survives a pending cursor", await agent("r12").count() === 1 && await agent("r12").evaluate(el => el === document.activeElement));
    } finally { releaseOlder(); }
    await t.until("displaced row retained once after replacement", async () => await agent("r13").count() === 1 && await agent("r11").count() === 1 && await board.locator("a.row").count() === 15 && await agent("r12").evaluate(el => el === document.activeElement));
    const run = { ...sample, id: "r0", session: "s-fresh", seq: 220, status: "succeeded" };
    await page.route("**/api/v1/runs/r0", (route) => route.fulfill({ json: { run, project_id: project } }));
    await page.route("**/api/v1/runs/r0/events?*", (route) => {
      const after = Number(new URL(route.request().url()).searchParams.get("after"));
      const events = Array.from({ length: Math.min(200, 220 - after) }, (_, i) => ({ seq: after + i + 1, at: 1000, kind: "activity", text: i ? `→ run_command step ${after + i + 1}` : "✗ command_execution step one" }));
      return route.fulfill({ json: { events } });
    });
    await agent("r0").click();
    await page.locator('.console a[href$="/activity"]').click();
    await t.until("latest activity page", async () => await page.locator(".console .log li").count() === 200);
    ok("each step of a worker is a line as in a conversation", await page.locator(".console .log li").evaluateAll((all) => all.at(-1).innerText.includes("failed")
      && all.slice(0, -1).every((li) => li.querySelector(".does > svg") && /Run\s+step \d+$/.test(li.innerText.trim()) && li.getBoundingClientRect().height < 50)));
    const body = page.locator(".console-body");
    await body.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await t.until("scrolling through activity appends older events", async () => await page.locator(".console .log li").count() === 220);
    const start = "Older output\n".repeat(40), end = "Latest output\n".repeat(120);
    await page.route("**/api/v1/runs/r0/output?*", (route) => route.fulfill({ json: { next: start.length + end.length, text: route.request().url().includes("tail=") ? end : start + end } }));
    await page.locator('.console a[href$="/output"]').click();
    await t.until("last output first", async () => (await t.text(".console .lines")).includes("Latest output"));
    await body.evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await body.evaluate((el) => { el.scrollTop += el.querySelector(".lines").getBoundingClientRect().top - el.getBoundingClientRect().top + 60; });
    await t.until("scrolling toward the top loads earlier run output", async () => await page.locator(".console .lines > div").count() === 2);
    return [home, f];
  },

  async compactqueue(browser) {
    const { t, pi, home, f } = await talking(browser);
    const page = t.page, box = page.locator('.write textarea');
    const rows = ['first'];
    let paused = false, wait = 0;
    await page.route('**/api/v1/sessions/*/queue', async (r) => {
      await sleep(wait);
      const req = r.request().postDataJSON();
      if (req.rows) {
        ok('queue update is versioned and scoped', req.version === '1'.repeat(32) && req.at.boot && Number.isInteger(req.at.turn));
        rows.splice(0, rows.length, ...req.rows);
      }
      return r.fulfill({ json: { result: 'ok', rows, version: '1'.repeat(32), paused } });
    });
    for (const [state, compacting] of [['busy', 'manual'], ['working', 'threshold']]) {
      pi.put({ state, compacting });
      await t.until('header reports current compaction', async () => (await page.locator('.talk .standing').getAttribute('title'))?.includes(compacting === 'manual' ? 'Manual request' : 'Near the context limit'));
      await box.fill(compacting);
      await box.press('Enter');
      await t.until('queued, not sent directly', async () => rows.at(-1) === compacting && await box.inputValue() === '');
      const chip = page.locator('.write .queue-receipt');
      await chip.waitFor();
      ok('success stays inline without a warning', (await chip.innerText()).includes(`${rows.length}/8`) && !await page.locator('.write .word .warn').count());
      if (state === 'working') {
        for (const width of [320, 390, 650]) {
          await page.setViewportSize({ width, height: 780 });
          ok('queue fits one row at ' + width, await page.locator('.write').evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.offsetHeight < 65 && el.querySelector('textarea').clientWidth >= 60));
          if (opt.out) await page.locator('.box').screenshot({ path: join(opt.out, `queue-${width}.png`) });
        }
        await chip.click();
        await t.until('receipt opens editable queue', async () => await page.locator('#desk:modal textarea').count() === rows.length);
        await page.keyboard.press('Escape');
      }
    }
    const long = '한'.repeat(80000);
    await box.fill(long); await box.press('Enter');
    await t.until('large follow-up is queued intact', async () => rows.at(-1) === long && !await box.inputValue());
    const extra = '가'.repeat(8000);
    await box.fill(extra); await box.press('Enter');
    await t.says('Queue total exceeds', 'combined limit checked');
    ok('over-budget text stays in the composer', await box.inputValue() === extra && rows.pop() === long);
    // Somebody types on while it is queued.
    wait = 150;
    await box.fill('once'); await box.press('Enter'); await page.keyboard.type(' more', { delay: 30 });
    await t.until('queued words leave the field', async () => await box.inputValue() === '' && !await box.evaluate((el) => el.readOnly));
    await box.press('Enter'); await sleep(400);
    ok('and are not queued again with what was typed after them', rows.join() === 'first,manual,threshold,once', rows.join());
    rows.pop(); wait = 0; paused = true;
    await box.fill('keep draft');
    await box.press('Enter');
    await t.says('Check the editable queue', 'paused list is not rearmed');
    ok('keeps prior order and unsent draft', rows.join() === 'first,manual,threshold' && !pi.got.length && await box.inputValue() === 'keep draft' && !await box.evaluate((el) => el.readOnly));
    paused = false; rows.length = 0;
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    await page.reload();
    await box.fill('다음 질문'); await box.press('Enter');
    await page.getByRole('button', { name: '대기열에 추가됨 1/8 · 대기열 편집' }).waitFor();
    if (opt.out) await page.locator('.box').screenshot({ path: join(opt.out, 'queue-ko.png') });
    await box.fill('새 초안');
    await t.until('new draft clears the receipt', async () => !await page.locator('.queue-receipt').count());
    return [home, f];
  },
  async chat(browser) {
    const { home, f, t, pi } = await talking(browser);
    pi.put({ state: "working", compacting: "threshold", context: { used: 90000, window: 100000 } });
    await t.page.locator('.talk .standing .compressCtx').waitFor();
    ok('one compaction indicator, no queue banner', await t.page.locator('.talk .compressCtx').count() === 1 && !/Edit queue|Compacting context…/.test(await t.main()));
    const compression = t.page.locator('.talk .standing .compressCtx svg');
    await t.page.emulateMedia({ reducedMotion: 'no-preference' });
    ok('context compression has a folding glyph instead of the work spinner', await compression.evaluate(el => getComputedStyle(el).animationName === 'context-fold'));
    await t.page.emulateMedia({ reducedMotion: 'reduce' });
    ok('reduced motion keeps the compression glyph still', await compression.evaluate(el => getComputedStyle(el).animationName === 'none'));
    await t.page.emulateMedia({ reducedMotion: null });
    await t.look("session", null, [...SIZES, [320, 740], [338, 740], [374, 740], [375, 740]]);
    // Its head is one line; the rest is a press away.
    ok("the session title stays concise beside Agents", (await t.text(".talk > .top h1")).trim() === "fix the greeting" && (await t.text('.top [data-tab="agents"]')).trim() === "Agents" && !await t.page.locator(".talk .title .tile").count(), await t.text(".talk > .top"));
    await t.page.click(".talk .down");
    const info = t.page.locator('#about .about-info summary');
    ok('session actions are full rows and session information starts folded', await info.evaluate(el => {
      const buttons = [...el.closest('.about').querySelectorAll('.about-list > button')];
      return !el.parentElement.open && buttons.length >= 4 && buttons.every((b, i) => b.offsetWidth > 200 && (!i || b.offsetTop >= buttons[i - 1].offsetTop + buttons[i - 1].offsetHeight));
    }));
    await info.click();
    ok("and in which terminal it is, once pressed", /Model[^]*In a terminal/.test(await t.page.locator("#about:popover-open").innerText()));
    await t.page.keyboard.press("Escape");
    ok("Escape closes that, and the conversation stays", (await t.page.locator("#about:popover-open").count()) === 0 && /#\/session\//.test(t.page.url()), t.page.url());
    for (const [menu, opener] of [["#about", ".talk .down"], ["#plans", "[popovertarget=plans]"]]) {
      const open = t.page.locator(`${menu}:popover-open`), by = t.page.locator(opener).first();
      await by.press("Enter"); await open.waitFor();
      await t.until(`${menu} has something to press`, async () => await open.locator("button:enabled, a[href], summary, select:enabled").count() > 0);
      await by.focus();
      const inside = () => open.evaluate((e) => e.contains(document.activeElement));
      let steps = 0; await t.page.keyboard.press("Tab");
      while (steps++ < 40 && await open.count() && await inside()) await t.page.keyboard.press("Tab");
      await t.until(`${menu} does not stay over the page when Tab has left it`, async () => !await open.count(), 2000);
      await t.page.evaluate((m) => document.querySelector(m).matches(":popover-open") && document.querySelector(m).hidePopover(), menu);
      await by.click(); await open.waitFor(); await by.click();
      await t.until(`${menu} closes by its button`, async () => !await open.count(), 2000);
    }
    const y = () => t.page.evaluate(() => scrollY);
    const { page } = t;
    await page.locator(".talk .context").click();
    await t.until('context opens on the disclosure', () => info.evaluate(el => el === document.activeElement));
    ok("context has a known balance", /90,000 of 100,000 tokens used · 10,000 left/.test(await page.locator("#about:popover-open").innerText()));
    await page.keyboard.press("Escape");
    pi.say("summary", "Earlier work", { tokens_before: 90000 });
    pi.put({ state: "idle", compacting: undefined, context: { used: null, window: 100000 } });
    await t.says("Context compacted · 90,000 tokens before");
    await t.says("CTX ?");
    const draft = page.locator(".write textarea");
    await draft.press("ArrowUp");
    await t.until("recall loads the last prompt", async () => (await draft.inputValue()).startsWith("Which file is it?"));
    await draft.press("Control+k");
    const search = page.locator("#quick input");
    await search.fill("jobs");
    ok("quick switch matches a page", (await page.locator('#quick [aria-selected="true"]').innerText()).includes("Jobs"));
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-quick.png") });
    await page.keyboard.press("Escape");
    ok("quick switch leaves the draft and focus in place", await draft.evaluate((e) => document.activeElement === e && e.value.startsWith("Which file is it?")) && !pi.got.length);
    ok("the caret is still at the end of the recalled prompt", await draft.evaluate((e) => e.selectionStart === e.value.length && e.selectionEnd === e.value.length));
    await page.keyboard.press("ArrowDown");
    await t.until("return from recall", async () => !(await draft.inputValue()));
    await page.setViewportSize({ width: 360, height: 800 });
    await page.locator("button.switcher").click();
    await page.locator("#switcher .quick-open").click();
    await search.fill("greeting");
    ok("a phone can find the session by name", (await page.locator('#quick [aria-selected="true"]').innerText()).includes("fix the greeting"));
    await page.locator('#quick [aria-selected="true"]').click();
    ok("choosing a conversation sends nothing", !await search.isVisible() && !pi.got.length);
    await page.setViewportSize({ width: 1440, height: 900 });
    ok("what comes from Pi is text", await page.evaluate(() => !document.querySelector(".talk b b, .talk script, .talk .words b") && [...document.querySelectorAll(".entries a")].every((a) => /^https?:/.test(a.getAttribute("href")) && a.rel.includes("noopener") && a.textContent === a.getAttribute("href"))), await t.main());
    ok("an address can be opened", (await page.locator('.entries a[href="https://example.invalid/a?b=1"]').count()) === 1);
    const failedGroup = page.locator('.entries .steps > button').filter({hasText:'1 failed'}).first();
    ok('a folded command still signals its failure', await failedGroup.isVisible());
    const foldedFailure = await failedGroup.getAttribute('aria-expanded') === 'false';
    if (foldedFailure) await failedGroup.evaluate(el => el.click());
    const lines = await page.locator(".does:visible").evaluateAll((all) => all.map((d) => { const s = d.querySelector("summary") ?? d; return [s.innerText.replace(/\s+/g, " ").trim(), s.offsetHeight]; }));
    ok("each step is one line with what it works on, and says that it failed", lines.some(([text]) => /^Run curl -d .* failed$/.test(text)) && lines.every(([, high]) => high < 52), JSON.stringify(lines));

    if (foldedFailure) await failedGroup.evaluate(el => el.click());
    await page.evaluate(() => window.scrollTo(0,document.documentElement.scrollHeight));
    await t.until('back at the bottom after inspecting the failure',async () => (await t.gap()) < 5);
    for (let i = 0; i < 40; i++) pi.say("assistant", `Line ${i} of a long talk.\n\nWith two parts.`);
    await t.says("Line 39 of");
    ok("the end is followed", (await t.gap()) < 5, await t.gap());
    // A trackpad starts with small deltas. A redraw must not reclaim the bottom
    // between events or each step starts from the same position.
    await page.mouse.move(600, 400);
    await page.mouse.wheel(0, -1);
    await t.until('one wheel pixel leaves the bottom', async () => Math.abs(await t.gap() - 1) < .5);
    const readingY = await page.evaluate(() => scrollY);
    pi.say('assistant', 'An update at the live edge');
    await t.says('An update at the live edge');
    await sleep(350);
    ok('a single pixel up holds through a new reply', await page.evaluate(() => scrollY) === readingY && await page.locator('button.newest').isVisible());
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await t.until('back at the live edge', async () => await t.gap() < .5 && !await page.locator('button.newest').count());
    const smallSteps = [];
    for (let i = 0; i < 5; i++) {
      await page.mouse.wheel(0, -7);
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => done())))));
      smallSteps.push(await t.gap());
    }
    ok("small upward wheel steps accumulate without snapping back", smallSteps.every((gap, i) => Math.abs(gap - 7 * (i + 1)) < 2), smallSteps.join(", "));
    await t.until('scrolling back to the live edge cleared the previous unread count', async () => await page.locator('button.newest[aria-label="Newest"]').isVisible());
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await t.until("returning to the bottom resumes following", async () => !await page.locator('button.newest').count());
    // Beside a long talk at its end, the panel stands whole in the window.
    await page.locator('.top [data-tab="project"]').click();
    const shut = await page.locator(".console .dismiss").boundingBox();
    ok("the panel can be closed from there", shut.y >= 0 && (await t.gap()) < 5, JSON.stringify(shut));
    await page.locator(".console .dismiss").click();
    // Somebody reads above, with something opened.
    await page.locator(".call summary").first().click();
    await page.mouse.move(600, 400);
    await t.leaves("it can be left");
    await sleep(300);
    const mark = await page.evaluate(() => { const e = [...document.querySelectorAll(".entries li")].find((l) => l.getBoundingClientRect().top > 100); return [e.dataset.key, e.getBoundingClientRect().top]; });
    const top = () => page.evaluate((k) => document.querySelector(`[data-key="${k}"]`).getBoundingClientRect().top, mark[0]);
    pi.live = { text: "I write ", cut: 0 };
    pi.put({ state: "working", turn: 3 });
    for (let i = 0; i < 6; i++) { pi.live = { text: `I write ${"more and more words ".repeat(i * 20)}`, cut: 0 }; pi.touch(); pi.say("assistant", `New ${i}`); await sleep(120); }
    await t.says("New 5");
    ok("nothing moves for who reads above", Math.abs((await top()) - mark[1]) < 1.5, `${await top()} ${mark[1]}`);
    ok("what was opened stays open", await page.evaluate(() => document.querySelector(".call").open));
    ok("it tells that there is more", /Newest \(6 more\)/.test(await t.main()), (await t.main()).slice(-300));
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-above.png") });
    await page.click("text=Newest");
    await t.until("back at the end", async () => (await t.gap()) < 5);
    pi.live = null; pi.put({ state: "idle" });
    // More than one page comes at once: what is read stays, and is not mixed with it.
    await t.leaves("it can be left again");
    await sleep(300);
    const before = await top();
    const { changed } = pi;
    pi.changed = () => {};
    for (let i = 0; i < 70; i++) pi.say("assistant", `Burst ${i}`);
    pi.changed = changed;
    pi.touch();
    await page.locator('button.newest[data-gap]').waitFor({ timeout: 8000 });
    ok("the end is offered", (await page.locator('button:text-is("Newest")').count()) === 1);
    ok("nothing moves for it", Math.abs((await top()) - before) < 1.5, `${await top()} ${before}`);
    ok("nor is there a gap in what is shown", !(await t.main()).includes("Burst"));
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await t.says("Burst 0");
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await t.says("Burst 69");
    ok("scrolling across pages leaves no gap", (await t.main()).includes("Burst 49") && (await t.main()).includes("Burst 50"));

    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await t.until("scrolling to the real end resumes following", async () => !(await page.locator("button.newest").count()));

    // A draft, while everything around it changes.
    const box = page.locator(".write textarea");
    await box.click();
    await box.fill("one two");
    await box.evaluate((el) => el.setSelectionRange(3, 4));
    await page.keyboard.press("Control+Enter");
    ok("Ctrl+Enter replaces the selection with a line break", await box.inputValue() === "one\ntwo" && !pi.got.length);
    await box.fill("look at a.txt");
    await page.keyboard.press("Shift+Enter");
    await page.keyboard.type("and b.txt");
    for (let i = 0; i < 3; i++) { pi.say("assistant", `Meanwhile ${i}`); await page.keyboard.type("!"); await sleep(60); }
    ok("Shift+Enter is a new line, and nothing is sent by it", (await box.inputValue()) === "look at a.txt\nand b.txt!!!" && !pi.got.length, await box.inputValue());
    ok("the field keeps the focus", await box.evaluate((e) => e === document.activeElement));
    await page.reload();
    await t.until("a draft survives a reload", async () => (await box.inputValue()) === "look at a.txt\nand b.txt!!!");
    ok("at the end again", (await t.gap()) < 5, await t.gap());
    t.quiet = true;
    const MADE = ["oms-notes p", "oms-board p", "oms-outbox p", "oms-snapshots", "oms-templates", "oms-favorites"];
    await page.evaluate((made) => { for (const k of ["probe", ...made]) sessionStorage.setItem(k, "[]"); localStorage.setItem("oms-text-chat", "1.1"); }, MADE);
    await t.context.clearCookies();
    pi.touch();
    await t.until("logged out", async () => (await t.text()).includes("Login code"));
    await t.login(home.code("--control"));
    await t.go("#/session/s-open");
    await t.until("and a login", async () => (await box.inputValue()) === "look at a.txt\nand b.txt!!!");
    ok("the storage was cleared by the login, or this proves nothing", await page.evaluate(() => !sessionStorage.getItem("probe")));
    ok("but not notes, boards, saved chats and text sizes", await page.evaluate((made) => made.every((k) => sessionStorage.getItem(k) === "[]") && localStorage.getItem("oms-text-chat") === "1.1", MADE));
    await page.reload();
    await t.until("and a reload after it", async () => (await box.inputValue()) === "look at a.txt\nand b.txt!!!");
    await page.evaluate(() => sessionStorage.setItem("oms-box broken", "{"));
    t.quiet = true;
    await openSettings(page);
    await page.click("text=Log out");
    await t.until("logged out", async () => (await t.text()).includes("Login code"));
    ok("a logout leaves no text", await page.evaluate(() => sessionStorage.length === 0));
    await t.login(home.code("--control"));
    await t.go("#/session/s-open");
    await t.until("nor does the page know it", async () => (await box.inputValue()) === "");
    pi.put({ auth: "missing", signins: ["openai-codex", "google-ai-ultra", "anthropic"] });
    await box.fill("a draft");
    await page.click('[aria-label="About this conversation"]');
    await info.click();
    await page.click('#about button:text-is("Sign in to Pi")');
    ok("the account panel replaces the menu", await page.locator("#about:popover-open").count() === 0);
    const login = page.locator(".login-panel");
    await t.until("Pi reports a missing login", async () => (await login.textContent()).includes("Auth: missing"));
    await login.locator("select").selectOption("anthropic");
    await t.until("Claude sign-in warns about metered use without sending", async () => (await login.textContent()).includes("Copy /login anthropic")
      && (await login.textContent()).includes("extra usage per token") && !pi.got.length);
    await login.locator("select").selectOption("google-ai-ultra");
    await t.until("the Claude warning follows the selected provider", async () => !(await login.textContent()).includes("extra usage per token"));
    pi.put({ auth: "oauth" });
    await t.until("the method changes without touching the draft", async () => (await login.textContent()).includes("Auth: OAuth"));
    ok("the chosen OAuth command stays local", (await login.textContent()).includes("Copy /login google-ai-ultra") && !pi.got.length && (await box.inputValue()) === "a draft");
    if (opt.out) await page.screenshot({ path: join(opt.out, "pi-login.png") });
    await login.locator("select").focus();
    await page.keyboard.press("Escape");
    ok("Escape first releases the chooser", await login.evaluate((e) => !e.contains(document.activeElement)));
    await page.keyboard.press("Escape");
    await t.until("Escape closes only the sign-in panel", async () => await login.count() === 0 && (await box.inputValue()) === "a draft");
    const head = page.locator('.talk > .top'), find = head.locator('.find-chat');
    pi.put({ context: null }); await t.until('a chat whose context is unknown', async () => !await head.locator('.context').count());
    await find.focus(); pi.put({ context: { used: 34000, window: 100000 } }); await head.locator('.context').waitFor({ timeout: 4500 });
    ok('the focus stays on the search when the context comes', await find.evaluate((e) => e === document.activeElement), await page.evaluate(() => document.activeElement.getAttribute('aria-label')));
    return [home, f];
  },

  async peers(browser) {
    const { home, f, t, pi, pis, project } = await talking(browser, { together: true });
    const { page } = t;
    await page.setViewportSize({ width: 1800, height: 960 });
    const last = new Pi({ ...pi.row, id: 's-third', pid: 4644, boot: 'cafecafe', name: 'Third' });
    for (let i = 0; i < 37; i++) last.say('assistant', `Older ${i} : ${'read this text about resizing a second window. '.repeat(6)}`);
    last.say('assistant', 'Third answer'); pis.push(last); f.join(last);
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate((panes) => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), panes);
    await page.reload();
    const chats = page.locator('.with-splits .talk');
    const input = (n) => chats.nth(n).locator('.write textarea');
    await t.until('three peers', async () => await chats.count() === 3 && await chats.locator('.write textarea').count() === 3);
    ok('any session can expand or leave', await chats.locator('.split-remove:visible').count() === 3 && await chats.locator('.split-expand:visible').count() === 3);
    const heads = await chats.locator('h1').allTextContents();
    ok('a chat without a name is headed by its number alone', heads[1] === '2' && heads[2] === '3 · Third', heads.join(' | '));
    const line = chats.last().locator('.entries > li').filter({ hasText: 'Older 21' }).first();
    await input(2).focus(); await input(2).blur();
    await line.evaluate(el => {
      const p = el.closest('.talk');
      p.scrollTop += el.getBoundingClientRect().top - p.getBoundingClientRect().top - 60;
    });
    const held = async label => {
      await page.evaluate(async () => { for (let i = 0; i < 10; i++) await new Promise(requestAnimationFrame); });
      ok(`same line after ${label}`, await line.evaluate(el => Math.abs(el.getBoundingClientRect().top - el.closest('.talk').getBoundingClientRect().top - 60) < 2));
    };
    await held('reading older history');
    const titleMenu = chats.last().locator('.down');
    await titleMenu.press('Enter');
    await chats.last().locator('.about:popover-open').waitFor();
    for (const key of ['ArrowDown', 'End', 'Home']) {
      await page.keyboard.press(key);
      ok(`${key} moves inside the third title list`, await chats.last().evaluate(el => {
        const list = el.querySelector('.about'), row = document.activeElement;
        const bounds = list.getBoundingClientRect(), r = row.getBoundingClientRect();
        return list.contains(row) && r.top >= bounds.top && r.bottom <= bounds.bottom;
      }));
    }
    await page.keyboard.press('Escape');
    await held('navigating the title list by keyboard');
    await page.setViewportSize({ width: 390, height: 700 }); await held('moving to tabs');
    const swipe = async (chat, dy = 0) => chat.locator('.entries > li').last().evaluate((el, dy) => {
      const point = (clientX, clientY) => new Touch({ target: el, identifier: 1, clientX, clientY });
      el.dispatchEvent(new TouchEvent('touchstart', { bubbles: true, touches: [point(104, 220)] }));
      el.dispatchEvent(new TouchEvent('touchend', { bubbles: true, changedTouches: [point(278, 220 + dy)] }));
    }, dy);
    const address = page.url();
    await swipe(chats.last(), 80);
    ok('a diagonal gesture stays on the same chat', await chats.last().isVisible() && page.url() === address);
    for (let i = 0; i < 3; i++) {
      await swipe(chats.nth((i + 2) % 3));
      await t.until(`swipe selects chat ${i + 1} in display order`, async () => await chats.nth(i).isVisible() && await chats.count() === 3 && page.url() === address);
    }
    await held('cycling mobile tabs');
    await page.setViewportSize({ width: 1800, height: 960 }); await held('returning to columns');
    await chats.last().locator('.split-expand').click(); await held('expanding the third pane');
    await chats.last().locator('.split-expand').click(); await held('restoring all three');
    const sent = [];
    await page.route('**/sessions/*/send', route => {
      sent.push(route.request().postDataJSON());
      return route.fulfill({ json: { result: 'handed', queued: true } });
    });
    for (let i = 0; i < 3; i++) {
      await input(i).fill('prompt ' + i); await input(i).press('Enter');
      await t.until('send ' + i, async () => sent.length === i + 1 && !await input(i).inputValue());
      await input(i).fill('draft ' + i);
    }
    ok('all have turn guards', sent.every(({ target }, i) => target?.boot === pis[i].row.boot && target.turn === pis[i].row.turn && target.model === pis[i].row.model && target.working === (pis[i].row.state === 'working')));
    ok('all show receipts', await chats.locator('.mine').count() === 3);
    await page.reload();
    await t.until('every session keeps its draft after reload', async () => await chats.locator('.write textarea').evaluateAll(els => els.map(el => el.value).join('|') === 'draft 0|draft 1|draft 2'));
    await chats.first().locator('.split-expand').click();
    ok('first can focus without leaving', await page.locator('.with-splits .talk:visible').count() === 1);
    await chats.first().locator('.split-expand').click();
    await chats.first().locator('.split-remove').click();
    await t.until('leaving first restores remaining sessions and drafts', async () => await chats.count() === 2 && await input(0).inputValue() === 'draft 1' && await input(1).inputValue() === 'draft 2');
    await chats.first().locator('.split-remove').click();
    await t.until('last chat stays open in normal view', async () => !await chats.count() && await page.locator('.talk .write textarea').inputValue() === 'draft 2');
    ok('layout changes send nothing', sent.length === 3 && pis.every(p => !p.got.length));
    return [home, f];
  },

  async triage(browser) {
    const { home, one, two, ids } = seeded();
    const code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const projects = (await t.api('/projects')).projects;
    const shop = projects.find(p => p.root === one), other = projects.find(p => p.root === two);
    const d = await t.api('/inbox');
    const foreign = { ...d.items[0], project_id: other.id, project: other.name, run: ids.long, task: 'Different project' };
    await page.route('**/api/v1/inbox', r => r.fulfill({ json: { ...d, items: [foreign, ...d.items], total: d.total + 1 } }));
    await page.setViewportSize({ width: 390, height: 844 });
    await page.reload(); await t.go('#/inbox');
    const filter = page.locator('main select').filter({ has: page.locator(`option[value="${shop.id}"]`) });
    await filter.selectOption(shop.id, { timeout: 4000 });
    const link = page.locator(`.wait[href="#/run/${ids.unchecked}"]`);
    await t.until('selection limits inbox to one project', async () => await link.isVisible() && !await page.getByText('Different project').count());
    if (opt.out) await page.screenshot({ path: join(opt.out, 'inbox-phone.png') });
    await link.click(); await t.until('details open', async () => await page.locator('.one').isVisible());
    await page.goBack();
    await t.until('back keeps project and row', async () => await filter.inputValue() === shop.id && await link.evaluate(e => e === document.activeElement));
    await t.go('#/projects'); await t.go('#/inbox');
    await t.until('fresh visit shows all projects', async () => await filter.inputValue() === '' && await page.getByText('Different project').count() === 1);
    await page.setViewportSize({ width: 320, height: 568 });
    let read; const slow = new Promise((r) => { read = r; });
    await page.route(`**/runs/${ids.unchecked}/patch`, async (r) => { await slow; await r.fallback(); });
    await page.evaluate((id) => { location.hash = `#/run/${id}/changes`; }, ids.unchecked);
    for (const label of ['Accept', 'Apply']) {
      await page.getByRole('button', { name: label + '…', exact: true }).click({ timeout: 4500 });
      const modal = page.locator('#ask[open]');
      await modal.waitFor({ timeout: 4500 });
      ok(label + ' shows the warning before files and focuses Go back', await modal.evaluate(e => {
        const warn = [...e.querySelectorAll('*')].find(n => n.textContent === 'Its check failed.')?.getBoundingClientRect();
        return warn && warn.top >= 0 && warn.bottom < innerHeight && warn.bottom <= (e.querySelector('.files')?.getBoundingClientRect().top ?? innerHeight)
          && e.scrollWidth <= e.clientWidth && document.activeElement.textContent === 'Go back';
      }), await modal.innerText());
      if (label === 'Accept') ok('and that it cannot be applied here afterwards', (await modal.innerText()).includes('only Pi can apply it'));
      read(); // also before the patch was read
      if (opt.out) await page.screenshot({ path: join(opt.out, `warning-${label}.png`) });
      await page.keyboard.press('Enter');
      await modal.waitFor({ state: 'hidden', timeout: 4500 });
    }
    let late; const held = new Promise((r) => { late = r; });
    await page.route(`**/runs/${ids.unchecked}/patch`, async (r) => { await held; await r.fallback(); });
    await page.reload();
    const reject = page.getByRole('button', { name: 'Reject…', exact: true });
    await reject.focus({ timeout: 4500 }); late();
    await page.getByRole('button', { name: 'Apply…', exact: true }).waitFor({ timeout: 4500 });
    ok('the focus stays on Reject when Apply comes', await reject.evaluate((e) => e === document.activeElement), await page.evaluate(() => document.activeElement.textContent));
    return [home, f];
  },

  async splitNeighbour(browser) {
    const { home, f, t, pis, project } = await talking(browser, { terminal: true, together: true });
    teamChats(pis, f);
    for (const p of pis) p.put({ name: 'Identical names across the whole project', state: 'idle' });
    const { page } = t;
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.setViewportSize({ width: 1860, height: 1050 });
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), panes);
    await page.reload();
    const grid = page.locator('.with-splits'), chats = grid.locator('.talk'), tool = grid.locator('.split-tool');
    const owner = grid.locator('[data-session=s-team-2]'), selected = () => page.evaluate(() => JSON.parse(sessionStorage.getItem('oms-split-layout'))[0].active);
    await chats.first().locator('.top [data-tab=agents]').click();
    await owner.locator('textarea').fill('Keep this draft');
    await owner.locator('textarea').press('g'); await page.keyboard.press('6');
    ok('typing g6 in the draft never switches panes', await owner.locator('textarea').inputValue() === 'Keep this draftg6');
    await owner.locator('textarea').fill('Keep this draft');
    await t.until('agents follow the third chat', async () => await tool.isVisible() && await selected() === 's-team-2');
    const close = chats.nth(4).locator('.split-remove');
    await close.focus();
    ok('focus on remove leaves the panel owner alone', await selected() === 's-team-2');
    await page.keyboard.press('Control+Shift+f');
    await t.until('chat search names the selected pane, not the focused remove button', async () => await page.locator('#quick .find-tools b').textContent() === 'Chat 3' && (await page.locator('#quick .quick-list').innerText()).includes('진행 사항 2'));
    await page.keyboard.press('Escape');
    await close.press('Control+/');
    await t.until('conversation tools identify the same owner', async () => (await page.locator('#desk-title').textContent()).includes('Chat 3'));
    await page.keyboard.press('Escape');
    await close.press('Enter');
    await t.until('keyboard removal keeps panel and owner', async () => await tool.isVisible() && await chats.count() === 5 && await owner.locator('h1:focus').count() === 1);
    await chats.last().locator('.split-remove').click();
    ok('pointer removal keeps the panel', await tool.isVisible() && await selected() === 's-team-2');
    await page.keyboard.press('Escape'); await page.keyboard.press('Escape');
    ok('Escape closes the panel but keeps the split', !await tool.count() && await chats.count() === 4);
    await chats.first().locator('.split-remove').click();
    await t.until('address change keeps the selected peer', async () => await chats.count() === 3 && await owner.locator('h1:focus').count() === 1);
    await page.keyboard.press('g'); await page.keyboard.press('1');
    await t.until('renumbered first chat gets focus', () => chats.first().locator('h1').evaluate(el => el === document.activeElement && el.textContent.startsWith('1 · ')));
    await page.keyboard.press('g'); await page.keyboard.press('2');
    await t.until('renumbered second chat is the original owner', () => owner.locator('h1').evaluate(el => el === document.activeElement && el.textContent.startsWith('2 · ')));
    await page.reload();
    await t.until('three chats and unsent text survive reload', async () => await chats.count() === 3 && await owner.locator('textarea').inputValue() === 'Keep this draft' && !pis.some(p => p.got.length));
    await page.setViewportSize({ width: 390, height: 810 });
    const tabs = grid.locator('.split-tabs button');
    await t.until('identical chat names have unique labels and a leading draft mark', () => tabs.evaluateAll(items => items.length === 3 && new Set(items.map(e => e.getAttribute('aria-label'))).size === 3 && items[1].textContent.startsWith('2 · ✎ ') && items[1].getAttribute('aria-label').includes('Draft')));
    await splitAction(page);
    const cards = page.locator('.split-roster article');
    await t.until('board identifies the unsent draft without exposing its contents', async () => await cards.nth(1).evaluate(el => el.querySelector('b').textContent.startsWith('2 · ') && el.innerText.includes('Draft') && !el.innerText.includes('Keep this draft')));
    await page.keyboard.press('Escape');
    await owner.locator('.split-remove').click();
    await t.until('closing the active mobile tab selects the next chat', async () => await selected() === 's-team-3' && await grid.locator('[data-session=s-team-3] h1:focus').count() === 1);
    await page.setViewportSize({ width: 1860, height: 1050 });
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes.at(-1).id }])), panes);
    await t.go('#/session/s-open'); await page.reload();
    await t.until('last pane ready', async () => await chats.count() === 6 && await chats.last().locator('textarea').isVisible());
    await chats.last().locator('textarea').focus();
    await chats.last().locator('.split-remove').click();
    await t.until('closing the last chat selects its previous neighbour', async () => await selected() === 's-team-4' && await grid.locator('[data-session=s-team-4] h1:focus').count() === 1);
    return [home, f];
  },

  async splitOffline(browser) {
    const { home, f, t, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), panes);
    await page.reload();
    const grid = page.locator('.with-splits'), box = grid.locator(':scope > .talk .write textarea');
    await box.fill('Keep offline draft');
    await grid.locator(':scope > .talk .top [data-tab=agents]').click();
    await t.until('agents available before going offline', () => grid.locator('.console').isVisible());
    await page.emulateMedia({ forcedColors: 'active' });
    ok('the colours of the system still tell which pane is shown', await grid.locator('.split-tabs').evaluate(el => {
      const looks = on => getComputedStyle(el.querySelector(`button[aria-pressed=${on}]`)).backgroundColor;
      return looks(true) !== looks(false);
    }));
    await page.emulateMedia({ forcedColors: 'none' });
    const notice = page.locator('main > [data-key=lost] .note');
    t.offline = true;
    await page.context().setOffline(true);
    try {
      await t.until('offline notice shown', () => notice.isVisible());
      const probe = notice.getByRole('button', { name: 'Refresh status' });
      const check = page.waitForRequest(req => req.url().endsWith('/api/v1/overview') && req.method() === 'GET', { timeout: 5000 });
      await Promise.all([check, probe.click({ timeout: 4000 })]);
      ok('connection probe does not submit either draft', pis.every(p => !p.got.length));
      ok('offline tool stays inside phone viewport', await grid.locator('.console').evaluate(el => el.getBoundingClientRect().bottom <= innerHeight + 1));
      await grid.locator('.split-tabs button').first().click();
      ok('offline composer stays inside phone viewport', await box.evaluate(el => el.getBoundingClientRect().bottom <= innerHeight + 1 && el.getBoundingClientRect().top > 0));
      if (opt.out) await page.screenshot({ path: join(opt.out, 'offline-phone.png') });
      for (const [width, height] of [[390, 410], [1440, 900]]) {
        await page.setViewportSize({ width, height });
        await box.focus();
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
        ok(`connection alert and draft fit ${width}×${height}`, await box.evaluate(el => {
          const alert = document.querySelector('main > [data-key=lost] .note').getBoundingClientRect();
          const field = el.getBoundingClientRect();
          const top = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--bar'));
          return alert.top >= top - 1 && field.top >= alert.bottom && field.bottom <= innerHeight + 1 && field.height > 0;
        }));
        if (opt.out) await page.screenshot({ path: join(opt.out, `offline-${width}-${height}.png`) });
      }
    } finally { await page.context().setOffline(false); }
    await t.until('offline notice clears', async () => !await notice.count());
    t.offline = false;
    ok('reconnecting preserves draft without sending', await box.inputValue() === 'Keep offline draft' && pis.every(p => !p.got.length));
    await t.go('#/'); await page.setViewportSize({ width: 320, height: 700 });
    t.offline = true; await page.context().setOffline(true);
    try {
      await t.until('offline overview keeps the status notice', () => notice.isVisible());
      ok('connection text cannot cover settings', await page.locator('.head .link').evaluate(el => el.scrollWidth <= el.clientWidth && document.querySelector('.head .switcher').clientWidth >= 40));
      await openSettings(page);
      ok('settings can still be opened', await page.locator('#desk[open] .settings-sheet').count() === 1);
    } finally { await page.context().setOffline(false); }
    return [home, f];
  },

  async quickPanes(browser) {
    const { home, f, t, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    pis[1].put({ name: 'Second pane' });
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), panes);
    await page.reload();
    await t.until('two panes', async () => await page.locator('.talk').count() === 2);
    const box = page.locator('.with-splits > .talk .write textarea');
    await box.fill('Preserve this draft');
    await box.evaluate(e => { window.firstBox = e; e.setSelectionRange(1, 5, 'backward'); });
    const query = page.locator('#quick input');
    await page.keyboard.press('Control+k'); await query.fill('Second'); await page.keyboard.press('Control+k');
    ok('Ctrl+K again dismisses with selection intact', await box.evaluate(e => document.activeElement === e && e.selectionStart === 1 && e.selectionEnd === 5 && e.selectionDirection === 'backward'));
    if (await query.isVisible()) await page.keyboard.press('Escape');
    const choose = async name => { await page.keyboard.press('Control+k'); await query.fill(name); await page.keyboard.press('Enter'); };
    const peer = page.locator('.split-pane.chosen[data-session=s-other]');
    // Dispatch in one task: drawing a sidebar frame between visits must not be necessary.
    await page.evaluate(() => {
      const press = (key, ctrlKey = false) => document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey, bubbles: true, cancelable: true }));
      for (const name of ['Second pane', 'fix the greeting']) {
        press('k', true);
        const input = document.querySelector('#quick input');
        input.value = name; input.dispatchEvent(new Event('input', { bubbles: true })); press('Enter');
      }
      press('g'); press('b');
    });
    ok('previous pane is available before the next redraw', await peer.count() === 1 && !await query.isVisible());
    await choose('fix the greeting');
    await choose('Second pane');
    await t.until('switch in place without leaving focus in the wrong composer', async () => page.url().endsWith('/s-open') && await peer.evaluate(e => e.contains(document.activeElement), null, { timeout: 2000 }));
    await page.keyboard.press('Control+k'); await query.fill('Second pane');
    ok('current refers to chosen pane', (await page.locator('#quick [aria-selected=true]').innerText()).includes('Current'));
    await page.keyboard.press('Escape'); await choose('fix the greeting');
    await t.until('primary pane chosen without reload', async () => !await peer.count() && await box.evaluate(e => e === window.firstBox && e.value === 'Preserve this draft'));
    await page.keyboard.press('g'); await page.keyboard.press('b');
    await t.until('previous conversation returns to the other pane', async () => await peer.count() === 1);
    await t.go('#/projects');
    await choose('Second pane');
    await t.until('quick switch reopens a saved split from another page', async () => page.url().endsWith('/s-open') && await peer.count() === 1 && await box.inputValue() === 'Preserve this draft');
    await page.setViewportSize({ width: 390, height: 810 });
    const peerField = peer.locator('.write textarea');
    await peerField.fill('/search'); await peerField.press('Enter');
    const search = page.locator('#desk input[type=search]');
    await page.route('**/sessions/s-open?limit=50', async route => {
      const response = await route.fetch(), data = await response.json();
      data.session.boot = 'replacement-boot';
      data.entries = data.entries.map(e => e.kind === 'user' ? { ...e, text: 'Replacement content' } : e);
      await route.fulfill({ response, json: data });
    }, { times: 1 });
    await search.fill('Replacement content'); await search.press('Enter');
    await t.until('a restarted session is unavailable rather than labeled with its old name', async () => await search.isEnabled()
      && (await page.locator('#desk').innerText()).includes('1 unavailable') && !await page.locator('#desk mark').count());
    await search.fill('Which file is it?'); await search.press('Enter');
    await page.locator('#desk .desk-list button').filter({ hasText: 'fix the greeting' }).first().click();
    await t.until('message search selects the URL pane, preserving its draft', async () => !await peer.count() && await box.isVisible() && await box.inputValue() === 'Preserve this draft' && await page.locator('.entries :focus').filter({ hasText: 'Which file is it?' }).count() === 1);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'search-peer.png') });
    await box.press('Control+/');
    await page.locator('#desk').getByRole('button', { name: 'Search open sessions' }).click();
    await search.fill('go on'); await search.press('Enter');
    await page.locator('#desk .desk-list button').filter({ hasText: 'Second pane' }).first().click();
    await t.until('reverse search keeps group and focuses the matched message', async () => page.url().endsWith('/s-open') && await peer.locator('.entries :focus').count() === 1 && await box.inputValue() === 'Preserve this draft');
    await page.setViewportSize({ width: 1440, height: 900 });
    await choose('fix the greeting');
    await box.focus();
    await page.keyboard.press('Control+k'); await query.fill('Second pane');
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json();
      Object.assign(json.sessions.find(s => s.id === 's-other'), { boot: 'e'.repeat(32), name: 'Replacement session' });
      await route.fulfill({ response, json });
    });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('newer session list behind the same quick results', async () => (await page.locator('#switcher').textContent()).includes('Replacement session') && (await page.locator('#quick [aria-selected=true]').innerText()).includes('Second pane'));
    await page.setViewportSize({ width: 320, height: 265 });
    await query.press('Enter');
    ok('restarted Pi does not take focus or close the switcher', await query.isVisible() && !await peer.count() && (await page.locator('#quick .jump-notice').innerText()).includes('Session changed'));
    await page.keyboard.press('Escape');
    ok('Escape returns to the original draft', await box.evaluate(el => document.activeElement === el && el.value === 'Preserve this draft'));
    ok('switching never sends', pis.every(p => !p.got.length));
    return [home, f];
  },

  async patchNav(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    await page.setViewportSize({ width: 320, height: 680 }); await t.go('#/inbox');
    const pending = page.locator(`.wait[data-key="patch_review ${ids.patch}"]`);
    await pending.click();
    await t.until('review from inbox opens the patch directly', async () => page.url().endsWith(`#/run/${ids.patch}/changes`) && await page.locator('.files').count() === 1);
    await page.goBack();
    await t.until('back from review restores the inbox row', () => pending.evaluate(el => el === document.activeElement));
    const paths = Array.from({ length: 28 }, (_, i) => `src/features/settings/choices-${i}/settings.ts`);
    const files = paths.map(path => ({ path, added: 75, deleted: 0 }));
    const text = paths.map(p => `diff --git a/${p} b/${p}\n--- a/${p}\n+++ b/${p}\n@@ -0,0 +1,75 @@\n` + '+new line\n'.repeat(75)).join('');
    await page.route(`**/api/v1/runs/${ids.patch}/patch`, async r => {
      const response = await r.fetch();
      await r.fulfill({ response, json: { ...await response.json(), files, text, cut: 0 } });
    });
    await t.go(`#/run/${ids.patch}/changes`);
    const chosen = page.locator('.files .pick input').nth(17);
    await chosen.check({ timeout: 4500 });
    await chosen.press('/');
    await page.locator('#quick input').fill('choices-23 settings.ts');
    await page.setViewportSize({ width: 320, height: 240 });
    const hit = page.locator('#quick [role=option]');
    ok('searches loaded file paths by multiple words', await hit.count() === 1 && await hit.innerText() === paths[23]);
    await page.keyboard.press('Enter');
    await t.until('jumping to a search result preserves an unrelated checkbox', async () => await chosen.isChecked() &&
      await page.locator('section.file .fold').nth(23).evaluate(e => e === document.activeElement));
    for (const width of [1440, 800, 390, 320]) {
      await page.setViewportSize({ width, height: width < 500 ? 568 : 900 });
      const row = page.locator('.files .jump').nth(17);
      await row.click();
      const fold = page.locator('section.file .fold').nth(17);
      await t.until('target file heading clears run tabs and has focus at ' + width, async () => fold.evaluate(e => e === document.activeElement
        && e.getBoundingClientRect().top >= document.querySelector('.tabs').getBoundingClientRect().bottom - 0.5 && document.documentElement.scrollWidth <= innerWidth));
      if (width < 500) ok('file checkbox touch area at ' + width, await chosen.evaluate(e => e.closest('.pick').getBoundingClientRect().width >= 44));
      await t.until('jumped file body has rendered', async () => (await page.locator('section.file .lines').nth(17).textContent()).includes('new line'));
      if (opt.out) await page.screenshot({ path: join(opt.out, `file-${width}.png`) });
      await page.locator('section.file .lines').nth(17).evaluate(e => {
        e.focus({ preventScroll: true }); scrollBy(0, e.getBoundingClientRect().top + 600);
      });
      await fold.click();
      await t.until('folding from a sticky heading keeps the file in view at ' + width, () => fold.evaluate(e =>
        e.getAttribute('aria-expanded') === 'false' && e.getBoundingClientRect().top >= document.querySelector('.tabs').getBoundingClientRect().bottom - 0.5 && e.getBoundingClientRect().bottom <= innerHeight));
      await fold.click();
      await page.locator('section.file .file-back').nth(17).click();
      await t.until('returns to same visible file row without dropping selection', async () => await chosen.isChecked() && await row.evaluate(e => e === document.activeElement
        && e.getBoundingClientRect().top >= document.querySelector('.tabs').getBoundingClientRect().bottom && e.getBoundingClientRect().bottom <= innerHeight));
    }
    // Safari tells late of a piece that is gone: the others in the same notice are still drawn.
    await page.addInitScript(() => { const Seen = IntersectionObserver; globalThis.IntersectionObserver = class extends Seen { constructor(f, o) { super(f, o); if (o?.rootMargin === "1000px 0px") globalThis.near = f; } }; });
    await page.reload();
    const rest = await page.evaluate(async () => {
      const [{ el }] = (await import("/lines.js")).windowed(["one"], (row) => row.length, (row) => document.createTextNode(row));
      near([{ target: document.createElement("div"), isIntersecting: false }, { target: el, isIntersecting: true }]);
      return el.textContent;
    }).catch((e) => e.message);
    ok("a piece of a text that is gone does not keep the others empty", rest === "one", rest);
    return [home, f];
  },

  async computerReadings(browser) {
    const { home } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const now = Math.floor(Date.now() / 1000);
    const cluster = { name: 'gpu-cluster', scheduler: 'slurm', state: 'available', last: { state: 'available', at: now - 60 },
      looked_at: now - 3 * 86400, gpus: [{ kind: 'nvidia_a100', free: 2 }], room: { gpus: [2, 8] }, hardware: '24 cores' };
    await page.route('**/api/v1/machines', r => r.fulfill({ json: { machines: [cluster] } }));
    const broken = new Set();
    const host = { load: [1024.5, 2, 2], threads: 2048, memory_mib: 1047552, available_mib: 4096 };
    const gpu = { state: 'works', cards: [{ name: 'Test GPU', usage: 'in use', busy_percent: 40, used_mb: 100, memory_mb: 1000 }] };
    for (const [key, data] of Object.entries({ resources: host, gpu })) {
      await page.route(`**/api/v1/${key}`, r => r.fulfill(broken.has(key)
        ? { status: 500, json: { error: { kind: 'internal', message: `${key} probe failed` } } } : { json: data }));
    }
    await page.setViewportSize({ width: 320, height: 720 });
    await page.reload(); await t.go('#/');
    const here = page.locator('main .machine[data-key=here]');
    const refresh = (...keys) => page.evaluate(async keys => {
      const api = await import('/api.js');
      for (const key of keys) api.refresh('/' + key);
    }, keys);
    await t.until('both local readings are visible', async () => (await here.innerText()).includes('40%') && (await here.innerText()).includes('1019 of 1023 GB'));
    ok('phone capacity units stay inside the meters', await here.locator('.of').evaluateAll(values => values.length === 4 && values.every(n =>
      n.scrollWidth <= n.clientWidth + 1 && n.getBoundingClientRect().right <= n.closest('.meters').getBoundingClientRect().right + 1)));
    t.quiet = true;
    broken.add('resources'); broken.add('gpu'); await refresh('resources', 'gpu');
    await t.until('older readings name both failed probes', async () => {
      const text = await here.innerText();
      return text.includes('40%') && text.includes('1024.5 of 2048') && text.includes('older reading: resources probe failed') && text.includes('older reading: gpu probe failed');
    });
    if (opt.out) await here.screenshot({ path: join(opt.out, 'older-readings.png') });
    broken.delete('resources'); await refresh('resources');
    await t.until('host recovery cannot clear a GPU failure', async () => !await here.getByText(/resources probe failed/).count() && await here.getByText(/gpu probe failed/).count() === 1);
    broken.clear(); gpu.cards[0].busy_percent = 17; await refresh('gpu');
    await t.until('fresh GPU replaces old result and warning', async () => !await here.locator('.off').count() && (await here.innerText()).includes('17%'));
    t.quiet = false;
    const card = page.locator('main .machine[data-key="gpu-cluster"]');
    ok('cluster capacity includes unavailable resources at the observation time', /Measured 3d ago · Allocated or unavailable.*75%.*6 of 8/s.test(await card.innerText()));
    await t.go('#/machines');
    await t.until('the free count is dated independently of the connection', async () => /Measured 3d ago.*Free GPUs.*2\s×\sa100.*answered 1m ago/s.test(await card.innerText()));
    ok('the whole capacity label fits at 320px', await card.locator('.free').evaluate(n => n.scrollWidth <= n.clientWidth + 1 && n.scrollHeight <= n.clientHeight + 1));
    if (opt.out) await card.screenshot({ path: join(opt.out, 'measured.png') });
    return [home, f];
  },

  async usagePlans(browser) {
    const { home } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    await page.setViewportSize({ width: 390, height: 844 });
    const links = page.locator('.home .title > a');
    await links.first().waitFor();
    ok('links beside the headings of the overview fit a finger', (await links.evaluateAll(all => all.map(a => a.offsetHeight))).every(h => h >= 42) && await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.setViewportSize({ width: 1280, height: 720 });
    const at = Math.floor(Date.now() / 1000);
    const plans = [{ login: 'lab', window: 'weekly', last_at: at - 30, last_used: 35, valid_until: at + 3200, kept: true }];
    const quota = [{ login: 'former', window: 'long-weekly-model-window', last_at: at - 7200, last_used: 20, first_at: at - 9000, first_used: 10, readings: 2 }];
    const group = { key: 'worker', runs: 8, succeeded: 4, failed: 1, cancelled: 3, failures: {}, unmeasured: 2,
      median_secs: 30, input_tokens: 4000, output_tokens: 80, cached_tokens: 250, cache_read_input: 4000, verified: { of: 0 }, adopted: { of: 0 } };
    await page.route('**/api/v1/usage?*', r => {
      const url = new URL(r.request().url());
      const days = Number(url.searchParams.get('days'));
      const summary = { quota, since: at - 86400 * days, groups: [{ ...group, key: days === 7 ? 'worker' : 'monthly' }] };
      return r.fulfill({ json: url.searchParams.has('plans') ? { plans, unreported: ['former'], summary } : { summary } });
    });
    await page.setViewportSize({ width: 320, height: 800 });
    plans.push(...['5h', 'daily'].map(window => ({ ...plans[0], window, last_used: 60 })));
    await page.reload(); await t.go('#/');
    await page.locator('.home .more-limits').click({ timeout: 5000 });
    const detail = page.locator('#desk [data-plan=lab]');
    ok('weekly allowance is initially available', (await detail.innerText()).includes('65%'));
    const refresh = () => page.evaluate(async () => (await import('/api.js')).refresh('/usage?days=7&by=provider&plans=1'));
    plans[0].valid_until = at - 1; await refresh();
    await t.until('open details lose an expired reading together with the card', async () => (await page.locator('.home .login').innerText()).includes('unknown') && (await detail.innerText()).includes('unknown') && !await detail.getByText('65%').count());
    const first = plans[0]; plans.length = 0; await refresh();
    await t.until('removed login leaves no orphaned gauges', async () => (await detail.innerText()).includes('Remaining quota unknown: lab') && !await detail.locator('progress').count());
    plans.push({ ...first, valid_until: at + 3200 }); await refresh();
    await t.until('details recover without reopening', async () => (await detail.innerText()).includes('65%'));
    await page.keyboard.press('Escape'); await t.go('#/usage');
    const login = page.locator('main .login');
    await t.until('one plan visible', async () => await login.count() === 1);
    ok('historic window cannot appear as live remaining quota', (await login.innerText()).includes('65%') && !(await t.main()).includes('80%'));
    ok('account without a current reading is named', (await t.main()).includes('Remaining quota unknown: former'));
    const cells = page.locator('main tr[data-key=worker]');
    await t.until('run group loaded', async () => await cells.count() === 1);
    ok('cancelled runs are visible in the compact table', await cells.locator('[data-head=Cancelled]').isVisible());
    const periods = page.getByRole('group', { name: 'Period', exact: true });
    ok('all four periods fit a single phone row', await periods.evaluate(el => new Set([...el.children].map(b => b.offsetTop)).size === 1));
    await page.getByRole('button', { name: '30 days', exact: true }).click();
    await t.until('period switches without changing current allowance', async () => await page.locator('main tr[data-key=monthly]').count() === 1 && (await login.innerText()).includes('65%') && await page.locator('main details.group').count() === 1);
    {
      const switched = page.waitForResponse(r => r.url().endsWith('usage?days=30&by=model'), { timeout: 4000 });
      await page.getByRole('combobox', { name: 'Grouped by' }).selectOption('model', { timeout: 4000 });
      await switched;
      await t.until('grouping changes only the table, not allowances', async () => (await login.innerText()).includes('65%') && (await page.locator('main .lean thead').textContent()).includes('Model'));
      if (opt.out) await page.screenshot({ path: join(opt.out, 'usage-summary.png') });
      await page.locator('main details.group summary').click();
      ok('recorded percentage is labelled used', (await t.main()).includes('20% used'));
      ok('usage fits at 320px', await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      if (opt.out) await page.screenshot({ path: join(opt.out, 'usage-phone.png'), fullPage: true });
    }
    const long = 'extended-model-group-weekly-with-a-long-name';
    Object.assign(plans[0], { window: long, resets_at: at + 44 * 3600 + 600, last_at: at - 3 * 86400 });
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    await page.reload(); await t.go('#/');
    const summary = page.locator('.home .login');
    await t.until('Korean separates saved time and upcoming reset', async () => /저장 3일 전.*44시간 후/s.test(await summary.innerText()));
    await summary.locator('.more-limits').click();
    ok('even one long window can be read in full by touch', await detail.locator('.window .name').evaluate((n, full) => n.textContent === full && n.scrollHeight <= n.clientHeight + 1, long));
    await page.keyboard.press('Escape');
    for (const width of [320, 1440]) {
      await page.setViewportSize({ width, height: 800 });
      await page.locator('#plans').evaluate(el => el.showPopover());
      const pop = page.locator('#plans .window');
      await t.until(`Korean reset time fits the Plans popover at ${width}`, async () => await pop.count() === 1 && await pop.evaluate(n => {
        const time = n.querySelector('.age');
        return n.title.startsWith('초기화 예정') && time.innerText === '44시간 후' && time.scrollWidth <= time.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth;
      }));
      ok(`weekly summary keeps all three lower bounds together at ${width}`, await page.locator('#plans .spent dd').evaluateAll(cells =>
        cells.length === 3 && cells.every(n => n.innerText.startsWith('≥ ') && n.title.startsWith('최소 ') && n.scrollWidth <= n.clientWidth + 1 && n.offsetHeight <= parseFloat(getComputedStyle(n).lineHeight) + 1)));
      if (opt.out && width === 320) await page.locator('#plans').screenshot({ path: join(opt.out, 'plans-ko.png') });
      await page.keyboard.press('Escape');
    }
    // Another period: the button stays where it was pressed, until and when the numbers come.
    await page.unroute('**/api/v1/usage?*');
    await page.route('**/api/v1/usage?*', async r => {
      const days = new URL(r.request().url()).searchParams.get('days');
      if (days !== '7') await sleep(500);
      await r.fulfill({ json: { plans, summary: { quota, since: at, groups: Array.from({ length: days === '1' ? 1 : 12 }, (_, n) => ({ ...group, key: `worker ${days} ${n}` })) } } }).catch(() => {});
    });
    await page.setViewportSize({ width: 390, height: 600 });
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'en' })));
    await page.reload(); await t.go('#/usage');
    await t.until('the runs of a week', async () => (await t.main()).includes('worker 7 11'));
    const pick = name => page.locator('.usage-filters .choice').getByRole('button', { name, exact: true });
    await pick('90 days').evaluate(e => scrollBy(0, e.getBoundingClientRect().top - 120));
    await sleep(150);
    const top = () => pick('90 days').evaluate(e => Math.round(e.getBoundingClientRect().top));
    const stood = await top();
    await pick('90 days').click();
    await t.until('other numbers are on their way', async () => (await t.main()).includes('Loading'));
    ok('the chosen period stays under the finger', Math.abs(await top() - stood) < 3, `${stood} ${await top()}`);
    await t.until('the runs of 90 days', async () => (await t.main()).includes('worker 90 11'));
    ok('and when they are here', Math.abs(await top() - stood) < 3, `${stood} ${await top()}`);
    await pick('1 day').click();
    await t.until('one run of a day', async () => (await t.main()).includes('worker 1 0'));
    ok('no empty room is left below', await page.locator('.usage-filters').evaluate(e => !e.closest('section').style.minHeight));
    return [home, f];
  },

  async jobFilters(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const now = Math.floor(Date.now() / 1000);
    const jobs = Array.from({ length: 100 }, (_, n) => ({
      id: n ? `m${n}` : ids.long, phase: n === 0 ? 'queued' : n === 1 ? 'running' : n === 2 ? 'unknown' : 'succeeded',
      job: String(5000 + n), machine: n % 2 ? LONG : 'lab', live: n < 2, started_at: now - 5400, seen_at: now - 30,
      task: `--job-name=fold-${n} train.sh`, why: n === 0 ? 'waits: Resources' : null,
    }));
    const machines = ['lab', 'other-lab'].map(name => ({ name, state: 'unknown', facts: [] }));
    await page.route('**/api/v1/machines', r => r.fulfill({ json: { machines } }));
    const held = Promise.withResolvers();
    const local = { ...jobs[0], id: 'm-held', job: '8050', machine: 'other-lab', task: 'needle-task' };
    let looks = 0;
    await page.route('**/api/v1/machines/*/look', r => { looks++; return r.abort(); });
    await page.route('**/api/v1/machines/*', async r => {
      const name = r.request().url().split('/').at(-1);
      const rows = name === 'lab' ? jobs.filter(j => j.machine === name) : [local];
      if (name === 'other-lab') await held.promise;
      await r.fulfill({ json: { ...machines.find(m => m.name === name), jobs: rows, jobs_total: rows.length, jobs_live: rows.filter(j => j.live).length } });
    });
    const shop = (await t.api('/projects')).projects.find(p => p.name === 'shop');
    Object.assign(jobs[0], { task: 'train.sh', project_id: shop.id });
    await page.route('**/api/v1/jobs', r => r.fulfill({ json: { jobs, jobs_total: 117, jobs_live: 2 } }));
    await page.reload(); await t.go(`#/project/${shop.id}`);
    const remote = page.locator('.journal[data-key^="remote "]');
    await t.until('remote jobs start folded on the project page',async () => await remote.locator('details:not([open]) a.job').count()===1 && !await remote.locator('a.job').isVisible());
    await remote.locator('summary').click({timeout:3500});
    ok('the saved remote job can be inspected', await remote.locator('a.job').isVisible());
    await t.go('#/jobs');
    await t.until('remote history announces its limit', async () => (await t.main()).includes('100 of 117'), 2200);
    const input = page.getByRole('searchbox', { name: 'Search jobs' });
    const machine = page.locator('main select').filter({ has: page.locator('option[value=lab]') });
    if (!await input.count()) { ok('can filter remote jobs', false); return [home, f]; }
    await machine.selectOption('lab');
    const shown = page.locator('main a.job:visible');
    for (const query of ['Slurm 5000', 'job 5000', 'OMS ' + ids.long, 'shop Resources', '작업 5000']) {
      await input.fill(query);
      await t.until('displayed project and job labels match ' + query.split(' ')[0], async () => await shown.count() === 1 && (await shown.innerText()).includes('shop'));
    }
    await input.fill('5000 Resources');
    await t.until('job number, reason and machine can be combined', async () => await shown.count() === 1 && await shown.getAttribute('href') === '#/run/' + ids.long);
    await shown.first().click({ timeout: 4000 });
    await t.until('open filtered job', async () => page.url().endsWith('/' + ids.long) && !await input.count() && (await t.main()).includes('Report'));
    await page.goBack();
    await t.until('Back restores one job', async () => await shown.count() === 1);
    ok('Back restores job query', await input.inputValue() === '5000 Resources', await input.inputValue());
    ok('Back restores machine', await machine.inputValue() === 'lab', await machine.inputValue());
    ok('Back restores job focus', await page.locator('a.job:focus').count() === 1, await page.evaluate(() => document.activeElement.outerHTML.slice(0, 180)));
    ok('job search stays out of history', !await page.evaluate(() => (location.href + JSON.stringify(history.state)).includes('Resources')));
    await input.fill('');
    await page.setViewportSize({ width: 320, height: 720 });
    await machine.selectOption(LONG);
    await t.until('the removed machine has no dead link', async () => await shown.count() === 50 && !await page.locator('main a[href^="#/machine/"]').count());
    ok('a long machine name fits the phone', await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth) && (await machine.boundingBox()).width > 135);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'jobs-phone.png') });
    await machine.selectOption('lab');
    await page.setViewportSize({ width: 1440, height: 900 });
    await t.until('selected cluster has its own link', async () => await page.locator('main a[href="#/machine/lab"]').isVisible());
    if (opt.out) await page.screenshot({ path: join(opt.out, 'jobs-wide.png') });
    await page.setViewportSize({ width: 390, height: 780 });
    await machine.selectOption('');
    const finish = async n => {
      const item = page.locator(`main a.job[data-key="${jobs[n].id}"]`);
      await item.focus();
      Object.assign(jobs[n], { live: false, phase: 'succeeded' });
      await page.evaluate(async () => (await import('/api.js')).refresh('/jobs'));
    };
    await finish(1);
    await t.until('focused job follows its transition to Ended', async () => (await page.locator('main a.job[data-key=m1]:focus').textContent({ timeout: 1200 }))?.includes('succeeded'));
    const unfinished = page.locator('.job-filters .choice button').nth(1);
    await unfinished.click();
    await finish(0);
    await t.until('finishing under Not ended returns focus to the active filter', async () => await unfinished.evaluate(el => el === document.activeElement && el.getAttribute('aria-pressed') === 'true'));
    await machine.selectOption('other-lab');
    await input.fill('8050');
    await t.until('wait for machine history instead of claiming no matches', async () => (await t.main()).includes('Loading…') && !(await t.main()).includes('No matches'));
    held.resolve();
    await t.until('machine history reaches jobs beyond the global limit', async () => await shown.count() === 1 && (await shown.innerText()).includes('needle-task'));
    await input.fill('missing');
    await page.getByText('Clear filters').click();
    await t.until('clear resets machine and job scope', async () => !await machine.inputValue() && await shown.count() === 100);
    await t.go('#/jobs/lab');
    await input.fill('Resources');
    await t.until('a deep-linked machine survives typing', async () => page.url().endsWith('#/jobs/lab') && await machine.inputValue() === 'lab' && await shown.count() === 1);
    const details = page.locator('.job-filters a');
    await details.click();
    await t.until('machine details open', async () => page.url().endsWith('#/machine/lab') && (await t.main()).includes('What it has'));
    await page.goBack();
    await t.until('Back returns to the machine details link', async () => await details.evaluate(e => document.activeElement === e) && await input.inputValue() === 'Resources');
    await page.reload();
    await t.until('reload keeps only the explicit machine scope', async () => await machine.inputValue() === 'lab' && !await input.inputValue() && await shown.count() === 50);
    await machine.selectOption('');
    await t.until('changing the machine retires the deep link', async () => page.url().endsWith('#/jobs') && await shown.count() === 100);
    ok('browsing saved jobs never initiates a machine check', looks === 0);
    await t.go('#/jobs');
    ok('a job tells the whole name of its machine', await page.locator('main a.job .name').evaluateAll((all, long) => all.some(e => e.title === long), LONG));
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    Object.assign(jobs[0], { live: true, phase: 'queued' });
    for (const m of machines) m.off = ['n4 is down'];
    await page.reload();
    const word = page.locator('.job-filters .choice button').nth(1);
    await t.until('a filter and its section have one name in Korean', async () => (await word.innerText()).startsWith('미종료') && await page.getByRole('heading', { name: '미종료' }).count() === 1, 3000);
    await t.go('#/');
    const link = page.locator('.outages a');
    await link.waitFor();
    ok('the link to stopped machines has room for a finger', (await link.boundingBox()).height >= 24, String((await link.boundingBox()).height));
    return [home, f];
  },

  async inboxProject(browser) {
    const { home, one, two, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const projects = (await t.api('/projects')).projects;
    const shop = projects.find(p => p.root === one), other = projects.find(p => p.root === two);
    const d = await t.api('/inbox');
    const foreign = { ...d.items[0], project_id: other.id, project: other.name, run: ids.long, task: 'Other project decision' };
    let items = [foreign, ...d.items], total = items.length;
    await page.route('**/api/v1/inbox', r => r.fulfill({ json: { ...d, items, total } }));
    await page.reload(); await t.go('#/');
    const link = page.locator(`.card[data-key="${shop.id}"] .tally a`).first();
    await link.click({ timeout: 4000 });
    const filter = page.locator('main select').filter({ has: page.locator(`option[value="${shop.id}"]`) });
    await t.until('card decision opens only its project', async () => page.url().endsWith('#/inbox/' + shop.id) && await filter.inputValue() === shop.id && !await page.getByText(foreign.task).count());
    items = [foreign];
    const update = () => page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await update();
    await t.until('a truncated page is not an all-clear', async () => (await t.main()).includes('No matching decisions in the part shown') && !await page.locator('.wait').count());
    total = 1; await update();
    await t.until('resolution never switches project', async () => (await t.main()).includes('No items for this project') && !await page.locator('.wait').count() && await filter.inputValue() === shop.id);
    await page.setViewportSize({ width: 320, height: 640 });
    if (opt.out) await page.screenshot({ path: join(opt.out, 'inbox-resolved.png') });
    await t.until('empty project fits a narrow phone', () => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.getByRole('button', { name: 'Show all projects', exact: true }).click({ timeout: 4000 });
    await page.locator('.wait').click({ timeout: 4000 });
    await t.until('other project run opens', async () => page.url().endsWith('/' + ids.long));
    await page.goBack();
    await t.until('Back respects explicit all', async () => page.url().endsWith('#/inbox') && await page.getByText(foreign.task).count() === 1);
    return [home, f];
  },

  async inboxUpdates(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const items = ['abc', 'shop', 'xyz'].map((project, i) => ({ project, project_id: project, run: [ids.asked, ids.failed, ids.long][i],
      kind: 'agent_failed', next: 'inspect failure', at: 12, task: project + ' task' }));
    let visible = items;
    await page.route('**/api/v1/inbox', r => r.fulfill({ json: { items: visible, total: visible.length + 50 } }));
    await page.route('**/api/v1/overview', async r => {
      const response = await r.fetch(), json = await response.json();
      json.inbox_total = 0; json.counts.failed = 1;
      await r.fulfill({ response, json });
    });
    await page.reload(); await t.go('#/inbox');
    const filter = page.locator('main select').filter({ has: page.locator('option[value=shop]') });
    await filter.selectOption('shop', { timeout: 4000 });
    await t.until('only shop selected', async () => await page.locator('.wait').count() === 1);
    visible = items.slice(1);
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('earlier item gone', async () => !await page.locator('main option[value=abc]').count());
    ok('filter still matches rows', await filter.inputValue() === 'shop' && await page.locator('.wait').count() === 1);
    await page.setViewportSize({ width: 320, height: 700 });
    await page.evaluate(() => localStorage.setItem('oms-seen', JSON.stringify(['agent_failed another 9'])));
    const mark = page.getByRole('button', { name: 'Mark 1 as seen' });
    await mark.press('Enter');
    await t.until('seen group receives focus', async () => !!await page.locator('[data-key="inbox seen"] summary:focus').count());
    ok('a partial inbox cannot clear off-page read markers', await page.evaluate(() => JSON.parse(localStorage.getItem('oms-seen')).includes('agent_failed another 9')));
    await page.keyboard.press('Enter');
    await page.getByRole('button', { name: 'Show as new' }).press('Enter');
    await t.until('unread group receives focus', async () => !!await page.locator('[data-key="inbox news"] summary:focus').count());
    await page.evaluate(() => {
      const set = Storage.prototype.setItem;
      Storage.prototype.setItem = function (key, value) {
        if (key === 'oms-seen') throw new DOMException('full', 'QuotaExceededError');
        return set.call(this, key, value);
      };
    });
    await mark.click();
    ok('unavailable storage leaves the filtered item unread with a warning', await mark.isVisible() && await filter.inputValue() === 'shop' && (await t.main()).includes('Could not save the read status'));
    await page.keyboard.press('Control+k');
    await page.locator('#quick input').fill('Next failure');
    await page.locator('#quick .destination').filter({ hasText: 'Next failure' }).click({ timeout: 4000 });
    await t.until('failure shortcut works without decisions', async () => page.url().endsWith('#/run/' + ids.failed));
    return [home, f];
  },

  async selectLog(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    let log = Array.from({ length: 300 }, (_, i) => `line ${i}\n`).join('') + 'partial';
    await page.route(`**/api/v1/runs/${ids.live}/output?*`, r => {
      const offset = Number(new URL(r.request().url()).searchParams.get('offset'));
      return r.fulfill({ json: { text: log.slice(offset), next: log.length } });
    });
    await t.go(`#/run/${ids.live}/output`);
    const out = page.locator('main .lines');
    await t.until('tail loaded', async () => (await out.textContent()).endsWith('partial'));
    const select = async (from, to) => out.evaluate((e, [from, to]) => {
      const nodes = Array.from(e.querySelectorAll('.chunk')).flatMap(c => [...c.childNodes]);
      const a = nodes.find(n => n.data.startsWith(from)), b = nodes.find(n => n.data.startsWith(to));
      if (!a || !b) return '';
      getSelection().setBaseAndExtent(b, to.length, a, 0);
      return getSelection().toString();
    }, [from, to]);
    const append = async text => {
      log += text;
      f.tell('output', { id: ids.live, end: log.length });
      await t.until('new output visible', async () => (await out.textContent()).endsWith(text));
    };
    const part = await select('partial', 'partial');
    await append(' done\n');
    ok('a selected incomplete line survives completion', part === 'partial' && await page.evaluate(() => getSelection().toString()) === part);
    await out.evaluate(e => e.querySelectorAll('.chunk')[2].scrollIntoView({ block: 'center' }));
    const lines = await select('line 219', 'line 221');
    const y = await page.evaluate(() => scrollY);
    await append('more output\n');
    ok('backward selection survives subsequent events without jumping', lines === 'line 219\nline 220\nline 221'
      && await page.evaluate(() => getSelection().toString()) === lines && Math.abs(await page.evaluate(() => scrollY) - y) < 2, JSON.stringify(lines));
    await page.evaluate(() => scrollTo(0, 0));
    await t.until('offscreen unselected tail is windowed', async () => await out.evaluate(e => !e.querySelector('.chunk:last-child').childNodes.length));
    ok('scrolling preserves the selected rows', await page.evaluate(() => getSelection().toString()) === lines);
    await page.evaluate(() => { getSelection().removeAllRanges(); scrollTo(0, document.documentElement.scrollHeight); });
    await t.until('the joined tail returns on scroll', async () => (await out.textContent()).endsWith('partial done\nmore output\n'));
    await page.setViewportSize({ width: 320, height: 568 });
    await sleep(500); // for so long a turned page is held at its end, and what scrolls then is no reader
    await out.press('/');
    await t.until('slash searches output without leaving the run', async () => await page.locator('#quick').isVisible() && page.url().endsWith('/output'));
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Find in output' }).click();
    await t.until('the tail is no longer mounted at the search button', async () => !(await out.textContent()).includes('line 287'));
    const quick = page.locator('#quick');
    await quick.locator('input').fill('LINE');
    ok('search is capped and newest first', await quick.locator('[role=option]').count() === 40 && (await quick.locator('[role=option]').first().textContent()).includes('line 299'));
    await quick.locator('input').fill('LINE 287');
    await page.keyboard.press('Enter');
    await t.until('find reveals and selects a previously unmounted line', () => out.evaluate(el => {
      const s = getSelection();
      if (s.toString() !== 'line 287' || document.activeElement !== el) return false;
      const r = s.getRangeAt(0).getBoundingClientRect();
      return r.top > document.querySelector('.tabs').getBoundingClientRect().bottom && r.bottom < innerHeight;
    }));
    // Exceed the retained page limit with native scroll anchoring on and off.
    // Use the real output renderer and a deterministic page source, not 96 network requests.
    await page.setViewportSize({ width: 1440, height: 900 });
    const positions = await page.evaluate(async () => {
      const { Output } = await import('/lines.js');
      const frame = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
      const text = ('x'.repeat(63) + '\n').repeat(1024);
      const block = i => ({ text, start: i * text.length, next: (i + 1) * text.length });
      const results = [];
      for (const anchor of ['auto', 'none']) for (const move of [0, 400]) {
        const root = document.createElement('div');
        root.className = 'console-body';
        root.style.cssText = `position:fixed;inset:0;overflow-anchor:${anchor}`;
        document.body.append(root);
        const o = new Output('fixture', () => {});
        root.append(o.el);
        o.loaded = o.atEnd = true;
        for (let i = 0; i < 24; i++) o.put(block(i), false);
        root.scrollTop = root.scrollHeight;
        await frame();
        root.scrollTop = root.scrollHeight;
        const last = o.pages.at(-1).el, before = last.getBoundingClientRect().top;
        o.page = async () => { root.scrollTop -= move; return block(24); };
        await o.poke(25 * text.length);
        await frame();
        results.push({ anchor, move, delta: last.getBoundingClientRect().top - before, gap: root.scrollHeight - root.clientHeight - root.scrollTop });
        o.clear(); o.close(); root.remove();
      }
      return results;
    });
    for (const { anchor, move, delta, gap } of positions) ok(`log rollover anchoring ${anchor}, user movement ${move}`,
      move ? Math.abs(delta - move) <= 1 : gap <= 1, JSON.stringify({ delta, gap }));
    // Turned, the page lays the lines out anew: who was at the end still is, and hears of more.
    await page.evaluate(() => getSelection().removeAllRanges());
    const below = () => page.evaluate(() => Math.round(document.documentElement.scrollHeight - innerHeight - scrollY)), ends = [];
    const rest = async (ms) => { await sleep(ms); for (let i = 0; i < 20 && await below() > 2; i++) await sleep(100); return below(); }; // a busy computer lays out late
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight)); await sleep(300);
    log += `${'of what it writes here '.repeat(12)}\n`.repeat(80); await append('so far\n'); await sleep(300);
    for (const [width, height] of [[820, 1180], [1180, 820], [390, 780], [780, 390], [390, 780]]) { await page.setViewportSize({ width, height }); ends.push(await rest(500)); }
    await append('after that\n'); ends.push(await rest(300));
    ok('an output that is turned stays at its end', ends.every(by => by <= 2), ends.join());
    await page.evaluate(() => scrollBy(0, -400)); await sleep(500); log += 'and more\n'; f.tell('output', { id: ids.live, end: log.length }); await sleep(1500);
    ok('and leaves who goes up after that', await below() > 300, await below());
    return [home, f];
  },

  async journals(browser) {
    const { home, one, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const project = (await t.api('/projects')).projects.find(p => p.root === one).id;
    const path = `/projects/${project}`;
    const sample = (await t.api(`${path}/runs`)).runs.find(r => r.id === ids.failed);
    const rows = Array.from({ length: 58 }, (_, i) => ({ ...sample, created_at: sample.created_at - i,
      id: i === 56 ? ids.failed : `rfixture${i}`, task: `Review job ${i}`, status: i % 2 ? 'succeeded' : 'failed' }));
    await page.route(`**/api/v1${path}/runs?*`, route => {
      const params = new URL(route.request().url()).searchParams;
      const start = Number(params.get('before')), end = start + Number(params.get('limit'));
      return route.fulfill({ json: { runs: rows.slice(start, end), next: end < rows.length ? String(end) : null } });
    });
    const change = { id: 'layout', kind: 'turn', label: 'Review the layout of the project and its links', at: 1, left_out: [], gone: false, directory: one, total: 0 };
    const changes = Array.from({ length: 12 }, (_, i) => ({ ...change, id: i === 10 ? change.id : `cfixture${i}` }));
    changes[8].of = changes[9].of = ids.failed;
    Object.assign(changes[10], { files: ['src/배치.css'], total: 1 });
    await page.route(`**/api/v1${path}/changes`, r => r.fulfill({ json: { total: changes.length, changes } }));
    await page.route(`**/api/v1${path}/changes/layout/patch`, r => r.fulfill({ json: { change, files: [], text: '', cut: 0 } }));
    await page.setViewportSize({ width: 320, height: 672 });
    await t.go(`#/project/${project}`);
    const runs = page.locator('.journal[data-key^="runs "]'), edits = page.locator('.journal[data-key^="changes "]');
    await runs.waitFor(); await edits.waitFor();
    ok('both compact summaries show the latest title at 320px', await page.locator('.journal').evaluateAll(items => items.length === 2 && items.every(e => {
      const title = e.querySelector('h2'), recent = e.querySelector('.journal-recent');
      return e.offsetHeight < 100 && title.scrollWidth <= title.clientWidth + 1 && recent.offsetWidth > 160 && getComputedStyle(recent).visibility === 'visible';
    })));
    async function roundTrip(link, route, deep = true) {
      await link.focus(); await link.scrollIntoViewIfNeeded();
      const top = () => link.evaluate(el => el.closest('.journal-body').scrollTop);
      const before = await top();
      await link.click();
      await t.until(`opened ${route}`, async () => page.url().includes(`#/${route}/`) && !await runs.count());
      await page.goBack();
      await t.until(`focus restored to ${route}`, async () => await link.isVisible() && await link.evaluate(el => document.activeElement === el));
      ok(`${route} scroll restored`, (!deep || before > 100) && Math.abs(await top() - before) <= 2);
    }
    await runs.locator('summary').click();
    const runSearch = runs.getByRole('searchbox'), changeSearch = edits.getByRole('searchbox');
    await page.keyboard.press('/');
    ok('slash skips the collapsed change search', await runSearch.evaluate(e => e === document.activeElement));
    await runSearch.fill(ids.failed);
    await t.until('search is limited to loaded runs', async () => !await runs.locator('a.run').count() && await runSearch.evaluate(el => el === document.activeElement));
    await runs.getByText('Show older runs').click();
    await t.until('older results join the same search', async () => await runs.locator('a.run').count() === 1 && await runSearch.inputValue() === ids.failed);
    await runSearch.fill('');
    const failed = runs.getByRole('button', { name: 'Failures only' });
    await t.until('both pages available', async () => await runs.locator('a.run').count() === 58);
    await runs.locator('.journal-body').evaluate(el => el.scrollTop = el.scrollHeight);
    await failed.click();
    await t.until('failures start with the newest matching run', async () => await runs.locator('a.run').count() === 29 && await runs.locator('.journal-body').evaluate(el => el.scrollTop === 0));
    await roundTrip(runs.locator(`a.run[data-key="${ids.failed}"]`), 'run');
    ok('second page and failure filter retained', await failed.getAttribute('aria-pressed') === 'true' && await runs.locator('a.run').count() === 29);
    ok('a matching run link in Changes stays folded', !await edits.locator('details[open]').count());
    if (opt.out) await runs.screenshot({ path: join(opt.out, 'returned-runs.png') });
    for (let i = 0; i < 4; i++) {
      await page.keyboard.press('Shift+Tab'); await sleep(60);
      ok('reverse tab stays below search controls', await runs.evaluate(j => j.querySelector('a:focus')?.getBoundingClientRect().top >= j.querySelector('.tools').getBoundingClientRect().bottom - 1));
    }
    await runSearch.fill(ids.failed);
    await t.until('filter and exact ID combine', async () => await runs.locator('a.run').count() === 1);
    await roundTrip(runs.locator('a.run'), 'run', false);
    ok('search preserved on Back', await runSearch.inputValue() === ids.failed && await failed.getAttribute('aria-pressed') === 'true');
    for (const via of ['Escape', 'Project']) {
      await runs.locator('a.run').click();
      await page.locator('.tabs a[href$="/activity"]').click();
      await page.locator('.tabs a[href$="/output"]').click();
      await page.goBack();
      await page.locator('.tabs a[href$="/activity"][aria-current=page]').waitFor();
      ok('run history contains no search text or path ' + via, await page.evaluate(id => !JSON.stringify(history.state).includes(id), ids.failed));
      if (via === 'Escape') await page.keyboard.press('Escape');
      else {
        const link = page.locator('#main aside a[href^="#/project/"]');
        if (!await link.isVisible()) await page.locator('button.unfold').click();
        await link.click();
      }
      await t.until(via + ' from another tab retains journal page, filters and focus', async () => await runs.locator('a.run:focus').count() === 1 &&
        await runSearch.inputValue() === ids.failed && await failed.getAttribute('aria-pressed') === 'true' && await runs.locator('a.run').count() === 1);
    }
    await edits.locator('.group > summary').click();
    const older = edits.locator('.journal-body details');
    await changeSearch.fill('review');
    await t.until('all twelve search matches appear without another disclosure', async () => !await older.count() && await edits.locator('li').count() === 12);
    await changeSearch.fill('');
    await t.until('clearing the query restores a compact list', async () => await older.count() === 1 && await older.locator('li').count() === 7);
    ok('older changes have a touch target', await older.locator('summary').evaluate(e => e.offsetHeight >= 44));
    await older.locator('summary').click();
    await roundTrip(older.locator('a[href$="/layout"]'), 'change');
    await roundTrip(older.locator(`a[href$="/${ids.failed}"]`).nth(1), 'run');
    await changeSearch.fill('배치.css'.normalize('NFD'));
    await t.until('older filename can be found without unfolding', async () => await edits.locator('li').count() === 1 && !await older.count());
    await roundTrip(edits.locator('a[href$="/layout"]'), 'change', false);
    ok('both searches preserved privately', await changeSearch.inputValue() === '배치.css'.normalize('NFD') && await runSearch.inputValue() === ids.failed);
    ok('history holds no journal text or run ids', await page.evaluate(id => !JSON.stringify(history.state).includes(id) && !JSON.stringify(history.state).includes('.css'), ids.failed));
    await t.go('#/'); await t.go(`#/project/${project}`);
    await t.until('new visit starts on first page without filtering', async () => await failed.getAttribute('aria-pressed') === 'false' && await runs.locator('a.run').count() === 50);
    rows.splice(50, 0, ...Array.from({ length: 200 }, (_, i) => ({ ...sample, id: `extra-${i}` })));
    await runSearch.fill(ids.failed);
    const more = runs.getByText('Show older runs');
    for (const amount of [100, 150, 200, 250, 258]) {
      await more.click();
      await t.until(`extended search to ${amount}`, async () => (await runs.locator('.tools small').innerText()).includes(`${amount} loaded`));
    }
    await runs.locator('a.run').click(); await t.until('open a run beyond the restore cap', async () => !await runs.count());
    await page.goBack();
    await t.until('Back explains the limited range and offers manual paging', async () => await runs.locator('.journal-return:focus').count() === 1 && (await runs.innerText()).includes('200 loaded') && await more.isVisible());
    await more.press('Enter');
    await t.until('manual page keeps the search and keyboard focus', async () => (await runs.innerText()).includes('250 loaded') && await more.evaluate(e => e === document.activeElement));
    await more.press('Enter');
    await t.until('recover the precise old run without a second navigation', async () => await runs.locator('a.run:focus').count() === 1 && await runSearch.inputValue() === ids.failed && !await runs.locator('.journal-return').count());
    const now = Math.floor(Date.now() / 1000);
    const goal = { id: 'one', objective: '작업 중인 대화를 유지합니다. '.repeat(14), progress: '검증 중 '.repeat(80), state: 'paused',
      turns: 3, max_turns: 10, deadline: now - 60, started_at: now - 120, touched_at: now, directory: one, reason: '한도 대기',
      last: { at: now, passed: false, run: ids.failed, said: 'exit 2' },
      criteria: Array.from({ length: 12 }, (_, i) => ({ text: `검사 ${i}`, done: i < 7, verified: i < 4, why: 'no matching completed check' })) };
    await page.route(`**/api/v1${path}/goals`, r => r.fulfill({ json: { total: 2, goals: [goal, { ...goal, id: 'two', state: 'met' }] } }));
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    await page.reload();
    const card = page.locator('details.goal[data-key="one"]'), head = card.locator(':scope > summary');
    await head.waitFor();
    ok('compact goals surface blockers and distinguish unverified claims at 320px', await card.evaluate(el => !el.open && el.offsetHeight < 210 && ['한도 대기', '검증 4/12', '미검증 3', '마감 지남', '최근 검사 실패'].every(s => el.innerText.includes(s))));
    await head.press('Enter');
    ok('open goal reveals its whole objective, criteria and recorded failure', await card.evaluate(el => {
      const text = el.querySelector('.task');
      return text.scrollHeight <= text.clientHeight + 1 && el.scrollWidth <= el.clientWidth && el.querySelectorAll('li').length === 12 && el.innerText.includes('exit 2') && el.innerText.includes('일치하는 검사 완료 기록 없음');
    }));
    await head.press('Space');
    await page.locator('.ended-goals > summary').click();
    ok('ended goals also start folded', await page.locator('.ended-goals .goal:not([open])').isVisible());
    return [home, f];
  },

  async projectReturn(browser) {
    const { home, one } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const shop = (await t.api('/projects')).projects.find(p => p.root === one);
    await page.setViewportSize({ width: 390, height: 844 });
    await t.go('#/projects');
    const search = page.getByRole('searchbox', { name: 'Search projects' }), sort = page.locator('main .tools select');
    const row = page.locator(`a.project[href="#/project/${shop.id}"]`);
    const needs = page.locator('main .choice button').filter({ hasText: 'Needs you' });
    await search.fill('shop');
    await sort.selectOption('name');
    await needs.click();
    await t.until('filtered down to shop', async () => await row.isVisible() && await page.locator('a.project').count() === 1 && await needs.getAttribute('aria-pressed') === 'true');
    await row.click();
    await t.until('project opened', async () => page.url().endsWith('#/project/' + shop.id) && !await search.count());
    await page.goBack();
    await row.waitFor({ timeout: 4000 });
    ok('history contains no project query', await page.evaluate(() => !JSON.stringify(history.state).includes('shop')));
    ok('project filter and ordering restored', await search.inputValue() === 'shop' && await sort.inputValue() === 'name' && await needs.getAttribute('aria-pressed') === 'true');
    ok('focus returned to project', await row.evaluate(e => document.activeElement === e));
    await t.go('#/'); await t.go('#/projects');
    await t.until('new visit unfiltered', async () => !(await search.inputValue()) && await sort.inputValue() === 'first');
    return [home, f];
  },

  async shellSidebar(browser) {
    const {home,f,t,project} = await talking(browser,{terminal:true});
    const {page} = t;
    await page.setViewportSize({width:1480,height:920});
    const panes = ['a'.repeat(32),'b'.repeat(32)];
    const actions = [];
    let nested = false;
    await page.route('**/api/v1/overview',async route => {
      const response = await route.fetch(), json = await response.json();
      json.programs = panes.map((pane,i) => ({project,shell:true,program:nested && i ? 'claude':'shell',slot:i+1,reference:pane.slice(0,24),title:nested && i ? 'Review':'',state:'unknown'})).reverse();
      await route.fulfill({response,json});
    });
    await page.route('**/projects/*/terminal',route => {
      const req = route.request().postDataJSON(); actions.push(req);
      const pane = req.pane ?? panes.find(p => p.startsWith(req.reference));
      return route.fulfill({json:{result:'ok',pane,seq:0,screen:'demo $',program:'shell',x:6,y:0,cols:req.cols || 80,rows:req.rows || 24}});
    });
    await page.reload();
    const links = page.locator(`#switcher a[href^="#/cli/${project}/shell/"]`);
    await t.until('each shell is listed once, in slot order',async () => (await links.allTextContents()).join('|')==='Terminal 1|Terminal 2');
    await links.nth(1).click({timeout:4000});
    await t.until('second terminal reconnects to the original shell',async () => await page.locator('.native-shell .xterm').isVisible() && await links.nth(1).getAttribute('aria-current')==='page');
    nested = true;
    await page.reload();
    await t.until('one terminal row even when it runs Claude',async () => await links.count()===2 && (await links.nth(1).innerText()).includes('Review') && await page.locator('.native-shell .xterm').isVisible());
    ok('reconnect and reload never open, type or switch panes',actions.some(a => a.action==='attach') && actions.every(a => a.action==='attach' ? a.program==='shell' && a.reference===panes[1].slice(0,24) : ['view','resize'].includes(a.action) && a.pane===panes[1]));
    return [home,f];
  },

  async tray(browser) {
    const { home, f, t, pi, project } = await talking(browser, { terminal: true });
    const { page } = t;
    await page.setViewportSize({ width: 1480, height: 920 });
    await page.route('**/api/v1/overview',async route => {
      const response = await route.fetch(), json = await response.json();
      json.programs = ['d','e'].map((c,i) => ({project, shell:true, program:'shell', slot:i+1, reference:c.repeat(24), title:'', state:'unknown'}));
      await route.fulfill({response,json});
    });
    const paths = ['a.txt', 'b.txt', 'c.txt'];
    const change = { id: 'first', session: pi.row.id, reply: pi.say('assistant', 'A verified checkpoint.'), gone: false, files: paths, total: paths.length, added: 225, deleted: 3 };
    await page.route('**/projects/*/changes', r => r.fulfill({ json: { changes: [change], total: 1 } }));
    const files = paths.map(path => ({ path, added: 75, deleted: 1 }));
    const text = paths.map(p => `diff --git a/${p} b/${p}\n--- a/${p}\n+++ b/${p}\n@@ -1 +1,75 @@\n-before\n` + '+after\n'.repeat(75)).join('');
    await page.route('**/changes/first/patch', r => r.fulfill({ json: { change, tree: 'known', files, text, cut: 0 } }));
    const actions = [];
    let cols = 80, rows = 24, seq = 0, second = 'e'.repeat(32);
    await page.route('**/projects/*/terminal', r => {
      const { action, ...size } = r.request().postDataJSON(); actions.push(action);
      const pane = size.pane ?? 'd'.repeat(32);
      if (action === 'resize') { cols = size.cols; rows = size.rows; }
      return r.fulfill({ json: action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq }, { slot: 2, pane:second, seq }] } :
        { result: 'ok', pane, seq, screen: 'demo $', program: 'shell', x: 6, y: 0, cols, rows } });
    });
    await page.reload();
    await page.locator('.reply-changes a.change-link').first().click({ timeout: 4000 });
    let panel = page.locator('[data-tool=review] .console');
    await t.until('recorded changes open in the same conversation', async () => (await panel.innerText()).includes('This reply') && (await panel.innerText()).includes('after'));
    for (const width of [1480, 390, 320]) {
      await page.setViewportSize({ width, height: 740 });
      await panel.locator('.files button.jump').nth(1).click();
      await t.until(`panel heading does not cover the first deletion at ${width}`, () => panel.locator('section.file').nth(1).evaluate(el => {
        const box = el.querySelector('.file-head').getBoundingClientRect();
        return el.querySelector('.fold') === document.activeElement && box.bottom <= el.querySelector('.lines').getBoundingClientRect().top + 1
          && Math.abs(box.top - el.closest('.console-body').getBoundingClientRect().top) <= 1;
      }));
      await panel.locator('.file-back').nth(1).click();
    }
    await page.setViewportSize({ width: 1480, height: 920 });
    const addTool = async kind => { await page.locator('.split-add').click(); await page.locator(`.split-choices [data-pane=${kind}]`).click(); };
    await addTool('agents'); await addTool('project');
    ok('non-terminal tools never open a shell', !actions.length && await panel.isVisible());
    await addTool('terminal');
    panel = page.locator('[data-tool=terminal] .console');
    await t.until('four independent tools, no grouped tabs', async () => await page.locator('.split-tool:visible').count() === 4 && !(await page.locator('.console-head .ways').count()));
    if (opt.out) await page.screenshot({path:join(opt.out,'independent-tools.png')});
    for (const kind of ['review','agents','project']) await page.locator(`[data-tool=${kind}] .dismiss`).click();
    const settings = panel.locator('.shell-settings');
    ok('one compact shell row above the terminal', await panel.evaluate(el => {
      const head = el.querySelector('.console-head'), body = el.querySelector('.console-body');
      return head.offsetHeight <= 42 && head.contains(el.querySelector('.programs')) && !head.innerText.includes('shop') && !body.querySelector('.programs');
    }));
    await page.setViewportSize({ width:320, height:420 });
    if (!await panel.isVisible()) await page.locator('.split-tabs button').last().click();
    await settings.click();
    const menu = panel.locator('.shell-menu:popover-open');
    await menu.locator('summary').click();
    await t.until('shell settings fit a short phone screen', async () => menu.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight && el.scrollWidth <= el.clientWidth;
    }));
    await menu.locator('summary').click();
    await page.keyboard.press('Escape');
    ok('Escape leaves the shell mounted', !await menu.count() && await panel.locator('.term-view').isVisible());
    await page.setViewportSize({ width:1480, height:920 });
    await settings.click();
    await panel.locator('.share-screen:enabled').waitFor({ timeout: 4000 });
    if (opt.out) await page.screenshot({path:join(opt.out,'terminal-settings.png')});
    await panel.locator('[data-action=bottom]').click();
    await t.until('normal bottom terminal leaves a usable composer', async () => {
      const a = await panel.boundingBox(), b = await page.locator('.box .write').boundingBox();
      return a.width > 900 && b.y > 0 && b.y + b.height <= a.y + 1 && a.y + a.height <= 921;
    });
    const grip = panel.locator('.split-resize');
    const size = await panel.boundingBox();
    await grip.press('ArrowUp');
    await t.until('up grows bottom terminal', async () => await grip.getAttribute('aria-orientation') === 'horizontal' && (await panel.boundingBox()).height > size.height + 10);
    const gripBox = await grip.boundingBox();
    await page.mouse.move(gripBox.x + gripBox.width / 2, gripBox.y + 4); await page.mouse.down();
    await page.mouse.move(gripBox.x + gripBox.width / 2, gripBox.y - 44, { steps: 5 }); await page.mouse.up();
    await t.until('drag increases tray height independently', async () => (await panel.boundingBox()).height >= size.height + 60);
    const chosenHeight = (await panel.boundingBox()).height;
    if (opt.out) await page.screenshot({ path: join(opt.out, 'chat-tray.png') });
    await settings.click();
    await panel.locator('.share-screen').click();
    await page.getByRole('button', { name: 'Freeze and edit' }).click();
    const excerpt = page.locator('#desk .shell-excerpt'), why = page.getByLabel('Question for Pi');
    await excerpt.fill('demo $ trimmed'); await why.fill('Why does it wait?');
    const look = (state) => page.evaluate((to) => { Object.defineProperty(document, 'visibilityState', { value: to, configurable: true }); document.dispatchEvent(new Event('visibilitychange')); }, state);
    await look('hidden'); await sleep(300); await look('visible'); await sleep(300);
    ok('a look at another window keeps the edited excerpt and its question', await why.count() === 1 && await why.inputValue() === 'Why does it wait?' && await excerpt.inputValue() === 'demo $ trimmed');
    page.once('dialog', d => d.dismiss()); await why.press('Escape'); await sleep(100);
    ok('Escape asks before they are dropped', await why.count() === 1 && await why.inputValue() === 'Why does it wait?');
    await page.locator('#desk').getByRole('button', { name: 'Add to draft', exact: true }).click();
    await t.until('frozen terminal text can be drafted without sending', async () => (await page.locator('.write textarea').inputValue()).includes('demo $') && !pi.got.length);
    await settings.click();
    await panel.locator('[data-action=right]').click();
    await t.until('restored right dock', async () => (await panel.boundingBox()).width < 850 && await grip.getAttribute('aria-orientation') === 'vertical');
    await settings.click();
    await panel.locator('[data-action=bottom]').click();
    await t.until('return to last height', async () => (await panel.boundingBox()).height === chosenHeight);
    await grip.dblclick();
    await t.until('double-click restores default height', async () => (await panel.boundingBox()).height === size.height);
    await page.locator('.split-bar [aria-label="Split options"]').click();
    await page.locator('.split-layouts:visible').click();
    await page.getByRole('button', { name: 'Reset layout', exact: true }).click();
    await t.until('reset puts the terminal back beside the chat', async () => (await panel.boundingBox()).width < 850 && await panel.locator('[data-action=right][aria-pressed=true]').count() === 1);
    const secondTab = panel.getByRole('button', { name:'Terminal 2', exact:true });
    await secondTab.click();
    await t.until('second shell is live', async () => await secondTab.getAttribute('aria-pressed') === 'true' && await panel.locator('.xterm').isVisible());
    actions.length = 0;
    await panel.locator('.split-terminal').click({timeout:4000});
    const both = async () => await panel.locator('.xterm:visible').count()===2 && await panel.locator('.shell-tab').count()===2;
    await t.until('two terminals side by side without duplicate tabs',both);
    await page.reload();
    await t.until('both existing terminals restore after reload',both);
    await t.until('both terminals grouped exactly once',async () => await page.locator('#switcher .split-group [href*="/shell/"]').count()===2 && await page.locator('#switcher [href*="/shell/"]').count()===2);
    await t.go(`#/project/${project}`);
    const shells = page.locator('.split-set [data-key^="tool:terminal"]');
    await t.until('project remembers detached terminal beside the first',async () => await shells.count()===2);
    await shells.last().click({timeout:3000});
    await t.until('project reopens the two terminal panes',both);
    await page.getByRole('button',{name:'Merge into tabs'}).click({timeout:4000});
    await t.until('merged terminal is selected in original panel',async () => await panel.count()===1 && await secondTab.getAttribute('aria-pressed')==='true' && await panel.locator('.shell-tab').count()===2);
    ok('split and merge do not send commands or create or close shells',actions.every(a => ['view','resize','shells'].includes(a)));
    const away = async () => {
      await t.go('#/session/s-other'); await t.says('go on');
      actions.length = 0;
      await t.go('#/session/s-open');
    };
    await away();
    await t.until('return selects the same shell, not the first slot', async () => await secondTab.getAttribute('aria-pressed') === 'true' && await panel.locator('.xterm').isVisible());
    ok('return only lists, views and fits without stealing keyboard input', actions[0] === 'shells' && actions.includes('view') && actions.every(a => ['shells','view','resize'].includes(a)) && !await panel.locator('.xterm :focus').count());
    await page.setViewportSize({ width:390, height:760 });
    await panel.locator('.shell-settings').waitFor();
    await away();
    await t.until('phone returns to the same shell without launching one', async () => await panel.locator('.xterm').isVisible() && await secondTab.getAttribute('aria-pressed') === 'true' && !actions.includes('open'));
    await page.setViewportSize({ width:1480, height:920 });
    actions.length = 0;
    // Exercise the order where terminal permission arrives after the saved layout.
    await page.route('**/api/v1/overview', async route => { await sleep(700); await route.fallback(); }, {times:1});
    await page.reload();
    await t.until('same-tab reload reconnects to the exact live second shell', async () => await panel.locator('.xterm').isVisible() && await secondTab.getAttribute('aria-pressed') === 'true' && actions.includes('view') && !actions.includes('open'));
    second = 'f'.repeat(32);
    await away();
    await t.until('replacement in the same slot is never attached', async () => await secondTab.isVisible() && await panel.locator('.term-welcome').isVisible() && actions.join() === 'shells');
    Object.assign(change, { kind: 'turn', label: 'Message checkpoint', at: 1, left_out: [] });
    await page.setViewportSize({ width: 320, height: 680 });
    await t.go(`#/change/${pi.row.project_id}/first`);
    const source = page.locator('#main a.recording');
    await t.until('checkpoint links its recording session', async () => await source.count() === 1 && await source.getAttribute('href') === '#/session/s-open');
    await source.press('Enter');
    await page.locator('.talk textarea').first().waitFor();
    await page.goBack();
    await t.until('Back restores recording link focus', () => source.evaluate(el => el === document.activeElement));
    for (const key of ['different', 'duplicate', 'closed', 'undo']) {
      if (key === 'undo') change.kind = 'undo';
      await page.route('**/api/v1/sessions', async r => {
        const response = await r.fetch(), json = await response.json(), row = json.sessions.find(s => s.id === pi.row.id);
        if (key === 'different') row.project_id = 'unrelated';
        if (key === 'duplicate') row.twice = true;
        if (key === 'closed') json.sessions = [];
        await r.fulfill({ response, json });
      });
      await page.reload();
      await page.locator('.files button.jump').first().waitFor();
      ok('no recording link for ' + key, !await source.count());
      await page.unroute('**/api/v1/sessions');
    }
    return [home, f];
  },

  async splitFollow(browser) {
    const { home, f, t, pis, project } = await talking(browser, { together: true });
    const { page } = t;
    const [run] = readdirSync(join(home.state, 'runs'));
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[1].id }])), panes);
    await page.setViewportSize({ width: 390, height: 800 });
    await page.route('**/runs?session=s-other', route => route.fulfill({ json: { next: null, runs: [
      { id: run, session: 's-other', status: 'succeeded', task: 'Review task', model: 'mock', provider: 'codex', created_at: 1234, started_at: 1234, finished_at: 1235 },
    ] } }));
    let target;
    await page.route(`**/api/v1/runs/${run}`, async route => {
      const response = await route.fetch(), json = await response.json();
      json.run.session = target;
      await route.fulfill({ response, json });
    });
    const chats = page.locator('.talk'), panel = page.locator('.split-tool');
    target = 's-closed';
    await page.route(`**/runs/${run}/output?*`, r => r.fulfill({ json: { text: 'log row\n'.repeat(300), next: 2400 } }));
    await page.reload();
    await page.locator('.split-tabs button').nth(1).click();
    await chats.nth(1).locator('.top [data-tab=agents]').click();
    await panel.locator(`a[href="#/run/${run}"]`).first().click();
    await panel.locator('.tabs a[href$="/output"]').click();
    const out = panel.locator('.lines');
    await t.until('run output in split panel', async () => (await out.textContent()).includes('log row'));
    for (const width of [390, 320, 1440]) {
      await page.setViewportSize({ width, height: 740 });
      await out.evaluate(el => {
        const root = el.closest('.console-body');
        root.scrollTop += root.querySelector('[data-slot=tools]').getBoundingClientRect().top - root.getBoundingClientRect().top - 5;
        el.focus({ preventScroll: true });
      });
      await page.keyboard.press('Shift+Tab');
      await t.until(`output control clears sticky tabs and receives clicks at ${width}`, () => panel.evaluate(p => {
        const el = document.activeElement, b = el.getBoundingClientRect();
        return el.matches('button.find-output') && b.top >= p.querySelector('.tabs').getBoundingClientRect().bottom &&
          document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2) === el;
      }));
      await page.keyboard.press('/');
      await t.until(`slash targets the active run panel at ${width}`, async () => await page.locator('#quick[open]').getAttribute('aria-label') === 'Find in output');
      await page.keyboard.press('Escape');
    }
    await page.setViewportSize({ width: 390, height: 800 });
    await panel.getByRole('button', { name: 'Follow up in Pi' }).click();
    const chooser = page.locator('#quick');
    await t.until('missing origin offers both chats without choosing either', async () => await chooser.locator('[role=option]').count() === 2 &&
      await chats.locator('.write textarea').evaluateAll(fields => fields.every(e => !e.value)));
    await chooser.locator('input').fill(panes[0].id);
    await page.keyboard.press('Enter');
    await t.until('selected replacement receives only a draft', async () => await chats.nth(0).locator('.write textarea').evaluate(e => e === document.activeElement && e.value.startsWith('Follow up on run ')) &&
      !await chats.nth(1).locator('.write textarea').inputValue());
    await chats.nth(0).locator('.write textarea').fill('');
    for (const index of [0, 1]) {
      target = panes[index].id;
      await page.reload();
      await page.locator('.split-tabs button').nth(1).click();
      await chats.nth(1).locator('.top [data-tab=agents]').click();
      await panel.locator(`a[href="#/run/${run}"]`).first().click();
      await panel.getByRole('button', { name: 'Follow up in Pi' }).click();
      await t.until('run follow-up reveals the actual destination ' + target, async () => page.url().endsWith('/s-open') && await chats.count() === 2 &&
        await chats.nth(index).locator('.write textarea').evaluate(e => e === document.activeElement && e.value.startsWith('Follow up on run ')));
    }
    ok('neither session received a message', pis.every(p => !p.got.length));
    return [home, f];
  },

  async inspector(browser) {
    const { home, f, t, one, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    await page.setViewportSize({ width: 1740, height: 1000 });
    writeFileSync(join(one, 'a.txt'), 'Inspector preview\n');
    pis[0].put({ name: 'Owner A' }); pis[1].put({ name: 'Owner B' });
    for (const p of pis) {
      p.say('assistant', '', { calls: [{ id: 'a-edit', name: 'edit', args: 'path: a.txt' }] });
      p.say('tool', 'edited', { tool: 'edit', call: 'a-edit' });
    }
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), panes);
    const standalone = JSON.stringify(panes.map(({ id }) => [`${project}:${id}`, true, 'agents', 420, true]));
    await page.evaluate(value => localStorage.setItem('oms-panels', value), standalone);
    const [peerRun] = readdirSync(join(home.state, 'runs'));
    await page.route('**/runs?session=s-other', route => route.fulfill({ json: { next: null, runs: [
      { id: peerRun, session: 's-other', status: 'succeeded', task: 'Peer task', model: 'peer', provider: 'codex', created_at: 1234, started_at: 1234, finished_at: 1235 },
    ] } }));
    const requests = [];
    await page.route('**/projects/*/terminal', route => { requests.push('shell'); return route.abort(); });
    await page.reload();
    let panel = page.locator('[data-tool=agents]'), owner = panel.locator('.panel-owner');
    const chats = page.locator('.talk');
    const field = n => chats.nth(n).locator('.write textarea');
    const action = key => panel.locator(`[data-action=${key}]`);
    await t.until('saved split wins over expanded standalone panels', async () => await chats.count() === 2 && await field(1).isVisible() && !await page.locator('.console').count());
    ok('standalone choices are not deleted', await page.evaluate(() => localStorage.getItem('oms-panels')) === standalone);
    await chats.first().locator('.top [data-tab=agents]').click({ timeout: 5000 });
    await t.until('panel shows its owner', async () => (await owner.innerText()).includes('Owner A'));
    await t.until('shared successful writes are flagged', async () => (await page.locator('.split-attention').textContent()).includes('Shared edits 2'));
    await panel.locator('.expand').click();
    await panel.locator('.console.expanded').waitFor({ timeout: 3000 });
    await page.keyboard.press('Shift+Tab');
    ok('expanded inspector excludes covered chats from keyboard navigation', !await field(1).isVisible() && !await chats.locator(':focus').count() && await owner.isVisible());
    await page.keyboard.press('Escape');
    await t.until('Escape restores a split inspector before closing it', async () => await panel.locator('.console:not(.expanded)').isVisible() && await field(0).isVisible());
    await panel.locator('.expand').click();
    await panel.locator('.console.expanded').waitFor({ timeout: 3000 });
    await page.setViewportSize({ width: 390, height: 810 });
    await t.until('restore remains reachable after resizing an expanded panel', () => panel.locator('.expand').isVisible());
    await page.keyboard.press('Escape');
    await t.until('Escape after rotation restores instead of dropping the panel', async () => await panel.locator('.console:not(.expanded)').count() === 1 && await owner.isVisible());
    await page.setViewportSize({ width: 1740, height: 980 });
    await panel.locator('.expand').click(); await panel.locator('.console.expanded').waitFor({ timeout: 3000 });
    await page.setViewportSize({ width: 390, height: 810 });
    await owner.click({ timeout: 3000 });
    await t.until('returning from expanded inspector reveals the owner on mobile', async () => !await page.locator('.console.expanded').count() && await field(0).isVisible() && await chats.first().locator('h1:focus').count() === 1);
    await page.locator('.split-tabs button').nth(1).click();
    await t.until('a hidden phone panel keeps its source', async () => await field(1).isVisible() && !await owner.isVisible() && (await owner.textContent()).includes('Owner A'));
    await page.setViewportSize({ width: 960, height: 770 });
    await t.until('tablet tiles the tool alongside both chats', async () => await field(0).isVisible() && await field(1).isVisible() && await owner.isVisible());
    await field(0).click(); await field(1).click();
    await page.setViewportSize({ width: 1740, height: 980 });
    await t.until('visible unpinned agents follow the selected conversation after rotation', async () => await owner.isVisible() && (await owner.innerText()).includes('Owner B'));
    await action('pin').click(); await field(0).click();
    ok('pin keeps other owner', (await owner.innerText()).includes('Owner B'));
    await action('pin').press('Enter');
    await t.until('unpin follows the last chat immediately and keeps keyboard focus', async () => (await owner.innerText()).includes('Owner A') && await action('pin').evaluate(e => e === document.activeElement && e.ariaPressed === 'false'));
    await field(1).click(); await action('pin').click(); await field(0).click();
    await t.until('pin is back on B', async () => (await owner.innerText()).includes('Owner B'));
    await panel.locator(`a[href="#/run/${peerRun}"]`).first().click({ timeout: 3000 });
    await t.until('pinned run details stay inside the split', async () => page.url().endsWith('/s-open') && await panel.getByText('Open as a page').isVisible());
    await panel.getByRole('button', { name: 'All agents' }).click();
    await panel.locator('.agent-search').waitFor({ timeout: 3000 });
    await chats.first().locator('h1').press('/');
    await t.until('slash searches the focused chat, not the pinned agent board', async () => await page.locator('#quick[open] .find-tools').count() === 1);
    await page.keyboard.press('Escape');
    await panel.locator('.agent-search').press('/');
    ok('slash inside the board still focuses its search', await panel.locator('.agent-search:focus').count() === 1);
    const handle = page.locator('.tile-handle[aria-orientation=vertical]').last();
    const before = await panel.boundingBox(); await handle.press('ArrowLeft');
    await t.until('split dock grows using keyboard', async () => (await panel.boundingBox()).width > before.width + 10);
    const dockWidth = (await panel.boundingBox()).width;
    await field(0).click();
    await page.evaluate(() => { location.hash = '#/projects'; });
    await panel.waitFor({ state: 'detached' });
    await page.goBack();
    await t.until('returning to a split preserves the pinned owner and dock width', async () => await panel.isVisible() && (await owner.innerText()).includes('Owner B') && await action('pin').getAttribute('aria-pressed') === 'true' && Math.abs((await panel.boundingBox()).width - dockWidth) < 2);
    await page.reload();
    await t.until('reload restores the board beside the selected chat', async () => await panel.locator('.agent-search').isVisible() && await field(0).isVisible());
    await page.setViewportSize({ width: 390, height: 800 });
    await page.locator('.split-tabs button').last().click();
    await panel.locator('.agent-search').waitFor();
    await page.reload();
    await t.until('phone returns to the open pinned panel tab', async () => await panel.locator('.agent-search').isVisible() && (await owner.getAttribute('title')).includes('Owner B'));
    await page.setViewportSize({ width: 1740, height: 1000 });
    const addTool = async kind => { await page.locator('.split-add').click(); await page.locator(`.split-choices [data-pane=${kind}]`).click(); };
    await addTool('review');
    panel = page.locator('[data-tool=review]'); owner = panel.locator('.panel-owner');
    let inspect = panel.locator('.panel-inspection');
    await t.until('review in place', async () => (await inspect.innerText()).includes('Inspector preview'));
    ok('review is independent of Agents and unknown effort stays in the accessible name only', await page.locator('[data-tool=agents]').isVisible() && await panel.isVisible() && await chats.first().locator('.model-pick').evaluate(button => !button.querySelector('.model-effort') && button.getAttribute('aria-label').includes('effort unknown')));
    await inspect.getByRole('button', { name: 'Next unreviewed' }).click();
    await inspect.getByRole('button', { name: 'Reviewed', exact: true }).click();
    const refreshReview = () => inspect.getByRole('button', { name: 'Refresh', exact: true }).click();
    await refreshReview();
    await t.until('matching preview keeps the selected review mark', async () => (await inspect.innerText()).includes('Preview unchanged') && (await inspect.locator('option:checked').textContent()).startsWith('✓ '));
    t.quiet = true;
    await page.route('**/studio', r => r.fulfill({ status: 503, json: { error: { kind: 'busy', message: 'busy retry later' } } }), { times: 1 });
    await refreshReview();
    await t.until('busy review retains clearly labeled earlier snapshot', async () => (await inspect.innerText()).includes('Showing earlier preview · busy retry later') && await inspect.locator('.review-nav [aria-pressed=true]').count() === 1);
    t.quiet = false;
    await refreshReview();
    await t.until('refresh clears the earlier snapshot notice', async () => (await inspect.innerText()).includes('Preview unchanged'));
    await field(0).click();
    await inspect.getByRole('button', { name: 'Quote change in draft' }).click();
    await t.until('diff goes only to panel owner draft', async () => (await field(1).inputValue()).includes('Inspector preview') && !await field(0).inputValue());
    if (opt.out) await page.screenshot({ path: join(opt.out, 'review-dock.png') });
    const folder = '한글'.repeat(26), deep = `${folder}/${folder}/deep.txt`;
    mkdirSync(join(one, folder, folder), { recursive: true });
    writeFileSync(join(one, deep), 'Specific long file');
    await panel.locator('.panel-owner').focus();
    await addTool('files');
    inspect = page.locator('[data-tool=files] .panel-inspection');
    await inspect.getByRole('button', { name: deep, exact: true }).click({ timeout: 4000 });
    await t.until('panel opens an exact path longer than the filter limit', async () => await page.locator('#desk textarea').count() === 1 && await page.locator('#desk textarea').inputValue() === 'Specific long file');
    await page.locator('#desk').getByRole('button', { name: 'Back' }).click();
    ok('Back from an inspected file restores the full panel tree and selection', !await page.locator('#desk').isVisible() && await inspect.getByRole('button', { name: deep, exact: true }).evaluate(el => el === document.activeElement));
    t.quiet = true;
    const filterPaths = inspect.locator('form input');
    const folders = inspect.locator('.file-tree details[open]');
    await filterPaths.fill('한'.repeat(90)); await filterPaths.press('Enter');
    await t.until('long UTF-8 filter keeps the expanded tree', async () => (await inspect.innerText()).includes('270/256') && await folders.count() === 2);
    await page.route('**/studio', r => r.fulfill({ status: 503, json: { error: { kind: 'busy', message: 'retry filter' } } }), { times: 1 });
    await filterPaths.fill('a.txt'); await filterPaths.press('Enter');
    await t.until('a busy server leaves the earlier tree labeled and usable', async () => (await inspect.innerText()).includes('Showing earlier file list · retry filter') && await folders.count() === 2);
    await page.route('**/studio', r => r.fulfill({ status: 503, json: { error: { kind: 'busy', message: 'retry from the list' } } }), { times: 1 });
    await inspect.getByRole('button', { name: deep, exact: true }).click();
    const editor = page.locator('#desk');
    await t.until('failed panel read offers a fresh filter', async () => (await editor.innerText()).includes('retry from the list'));
    t.quiet = false;
    const retry = editor.getByPlaceholder('Filter project paths');
    await retry.fill('a.txt'); await retry.press('Enter');
    await editor.getByRole('button', { name: 'a.txt', exact: true }).click({ timeout: 4000 });
    await editor.getByRole('button', { name: 'Back', exact: true }).click({ timeout: 4000 });
    ok('Back after a new search stays in its own tree', await editor.locator('button[title="a.txt"]:focus').count() === 1 && await retry.inputValue() === 'a.txt');
    await page.keyboard.press('Escape');
    await inspect.getByRole('button', { name: 'a.txt', exact: true }).click({ timeout: 4000 });
    await t.until('tree opens editor for requested path', async () => (await page.locator('#desk textarea').count()) === 1 && await page.locator('#desk textarea').inputValue() === 'Inspector preview\n');
    await page.locator('#desk textarea').selectText();
    await page.getByRole('button', { name: 'Hand off code' }).click();
    await page.locator('#desk .desk-list button').first().click();
    await t.until('file handoff writes only the selected peer draft', async () => (await field(0).inputValue()).includes('a.txt') && (await field(1).inputValue()).includes('Working tree'));
    await page.locator('[data-tool=files] .dismiss').click();
    inspect = panel.locator('.panel-inspection');
    await t.until('closing Files preserves independent review marks', async () => await inspect.locator('.review-nav [aria-pressed=true]').count() === 1);
    await page.setViewportSize({ width: 1240, height: 860 });
    await field(0).click();
    await t.until('review remains tiled on a tablet without covering either chat', async () => await panel.isVisible() && (await owner.innerText()).includes('Owner B') && await panel.evaluate(el => {
      const r = el.getBoundingClientRect();
      return [...document.querySelectorAll('.talk')].every(chat => { const b = chat.getBoundingClientRect(); return b.right <= r.left || b.bottom <= r.top; });
    }));
    await page.setViewportSize({width:390,height:800});
    await field(0).press('Escape'); await page.keyboard.press('Escape');
    ok('Escape offers a way back without discarding the hidden review', await panel.count() === 1 && await page.locator('.split-tabs button:focus').count() === 1 && await chats.count() === 2);
    await page.locator('.split-tabs button').last().click({ timeout: 3000 });
    await t.until('return restores the same inspection, not a fresh panel', async () => await panel.isVisible() && await inspect.locator('.review-nav [aria-pressed=true]').count() === 1);
    await page.setViewportSize({ width: 1740, height: 1000 });
    await splitAction(page, '.split-layouts'); await page.locator('.layout-presets').getByText('Focus mode').click();
    await t.until('focus keeps only owner visible', async () => await chats.filter({ visible: true }).count() === 1 && await field(1).isVisible());
    await chats.last().locator('.split-expand').click();
    pis[1].put({ state: 'asking' });
    await page.setViewportSize({ width: 320, height: 700 });
    await page.reload();
    await t.until('both mobile alerts fit without hiding the close button', async () => page.locator('.split-attention').evaluate(el => el.children.length === 2 && el.scrollWidth <= el.clientWidth && el.parentElement.lastElementChild.getBoundingClientRect().right <= innerWidth));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'alerts-phone.png') });
    ok('a dismissed split panel stays closed on reload', await panel.count() === 0);
    ok('no shell or message from layouts or review', !requests.length && pis.every(p => !p.got.length));
    return [home, f];
  },

  async cliMap(browser) {
    const { home, f, t, project } = await talking(browser);
    const { page } = t, reference = 'a'.repeat(24);
    await page.route('**/api/v1/overview', async route => {
      const response = await route.fetch(), json = await response.json();
      json.terminal = true;
      json.programs = [{project,reference,program:'agy',shell:true,state:'working'}];
      json.live = ['claude','codex'].map((provider,i) => ({id:`rcli${i}`,project_id:project,provider,
        session:`web-${i ? 'chat' : 'project'}-${project}-${provider}-${reference}`,action:'delegate',status:'running',task:`Task ${i}`,at:1700000000}));
      await route.fulfill({response,json});
    });
    await t.go('#/'); await page.reload();
    for (const width of [1280,320]) {
      await page.setViewportSize({width,height:800});
      const rows = page.locator('.flow .work[data-place^="login "]');
      await t.until('three CLI activities',async()=>await rows.count()===3);
      ok(`one row per CLI at ${width}`, (await rows.evaluateAll(els=>els.map(el=>el.dataset.place).sort().join(',')))==='login Antigravity,login Claude Code,login Codex');
      ok(`no map overflow at ${width}`,await page.locator('.where').evaluate(el=>el.scrollWidth<=el.clientWidth));
      ok('terminal activity links to its actual shell',await rows.first().evaluateAll((_,href)=>!!document.querySelector(`.flow a[href="${href}"]`),`#/cli/${project}/shell/${reference}`));
    }
    return [home,f];
  },

  async overflowMap(browser) {
    const { home, f, t, project, pi } = await talking(browser);
    const { page } = t;
    await page.setViewportSize({ width: 320, height: 760 }); await t.go('#/');
    let grouped = false;
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json(), base = json.sessions[0];
      json.sessions = Array.from({ length: 11 }, (_, i) => ({ ...base, project_id: null, directory: `/work/standalone${i}`, id: `temp${i}`,
        pid: 333 + i, boot: `ff11caa${i}`, name: `Library ${i}`, state: 'working', twice: i === 9 }));
      if (grouped) {
        for (const s of json.sessions.slice(0, 6)) s.directory = '/work/aaa';
        Object.assign(json.sessions[0], { name: '', last: { text: 'Private prompt contents' } });
      }
      await route.fulfill({ response, json });
    });
    let standalone = false;
    await page.route('**/api/v1/overview', async route => {
      const response = await route.fetch(), json = await response.json();
      if (standalone) json.projects = [];
      json.live = Array.from({ length: standalone ? 0 : 14 }, (_, i) => ({ id: `fixture${i}`, project_id: project, provider: `lab${Math.min(9, i)}`,
        action: 'ask', status: 'running', task: `Review ${i}`, at: Math.floor(Date.now() / 1000) }));
      await route.fulfill({ response, json });
    });
    await page.reload(); await page.locator('.flow .rest').first().click();
    await t.until('map stays bounded', async () => await page.locator('.flow article').count() === 8 && await page.locator('.flow .work').count() === 15);
    const rest = page.locator('.map-rest .omitted'), other = page.locator('.map-overflow .omitted'), quick = page.locator('#quick');
    ok('actions fit a phone and count items, not groups', (await rest.innerText()).includes('6') && (await other.innerText()).includes('4') && await page.locator('.where').evaluate(el => el.scrollWidth <= el.clientWidth));
    if (opt.out) await page.locator('.map-rest').screenshot({ path: join(opt.out, 'map-overflow.png') });
    await rest.press('Enter');
    ok('one individual and five grouped members', await quick.locator('[role=option]').count() === 6);
    await quick.locator('input').fill('lab9 fixture12');
    ok('filter by provider and ID', await quick.locator('[role=option]').count() === 1 && (await quick.innerText()).includes('Review 12'));
    await page.keyboard.press('Escape');
    ok('focus returns to omitted work', await rest.evaluate(el => el === document.activeElement));
    await other.click(); await quick.locator('input').fill('standalone9'); await page.keyboard.press('Enter');
    ok('a duplicate session cannot be opened from hidden projects', await quick.isVisible() && (await quick.innerText()).includes('ambiguous') && !pi.got.length);
    await page.keyboard.press('Escape');
    const trace = page.locator('.where select.trace'), find = page.locator('.route-summary button');
    const order = () => page.locator('.flow article').evaluateAll(rows => rows.map(r => r.dataset.key).join('|'));
    const before = await order();
    for (const [key, shown, total] of [[`project ${project}`, 8, 14], ['login lab9', 0, 5], ['pi', 7, 11], ['project /work/standalone9', 0, 1]]) {
      await trace.selectOption(key);
      await t.until(`trace ${key} includes work outside the drawing`, async () => (await trace.locator('option:checked').innerText()).endsWith(`${shown}/${total}`) && (await find.innerText()).includes(`Find all ${total}`) && await page.locator('.work.on').count() === shown);
      await find.click();
      ok(`search ${key} without moving the map`, await quick.locator('[role=option]').count() === total && before === await order());
      await page.keyboard.press('Escape');
      ok(`return to ${key} results button`, await find.evaluate(el => el === document.activeElement));
    }
    await find.press('Escape');
    await t.until('reset route without losing keyboard focus', async () => !await find.count() && await trace.evaluate(el => el === document.activeElement && !el.value));
    await trace.selectOption(`project ${project}`);
    const link = page.locator('.route-summary a');
    await t.until('registered project link', async () => await link.getAttribute('href') === `#/project/${project}`);
    standalone = true;
    await page.reload();
    await t.until('working in unregistered folders also shows the map', async () => await page.locator('.flow article').count() === 8 && await trace.locator('option[value=pi]').innerText() === 'Pi · 8/11');
    ok('Pi card distinguishes drawn and loaded counts', await page.locator('.sources .place .num').textContent() === '8/11');
    grouped = true; standalone = false;
    const now = Math.floor(Date.now()/1000), host = 'gpu-node-long-123456';
    const machine = { name: host, state: 'available', hardware: '32 cores', role: 'slurm-login', off: [], looked_at: now };
    await page.route(`**/api/v1/machines/${host}`, r => r.fulfill({ json: { ...machine, facts: [], jobs: [] } }));
    await page.route('**/api/v1/jobs', r => r.fulfill({ json: { jobs: [{ id: 'train', task: 'train.sh', job: '343', project_id: project, phase: 'running', machine: host, live: true, started_at: now-160, seen_at: now }] } }));
    await page.route('**/api/v1/machines', r => r.fulfill({ json: { local: null, machines: [machine] } }));
    await page.reload(); await trace.selectOption(`machine ${host}`);
    await t.until('machine link even with no visible route', async () => (await link.innerText()).includes('0 on map') && await link.evaluate(e => e.offsetHeight >= 44 && e.getBoundingClientRect().right <= innerWidth));
    await link.press('Enter'); await page.waitForURL(`**/#/machine/${host}`);
    await page.locator('.where').waitFor({ state: 'detached' }); await page.goBack();
    await t.until('Back returns to machine link', async () => await link.evaluate(e => e === document.activeElement));
    const team = page.locator('.flow button.work[data-place=pi]');
    ok('group previews two names or PIDs on phones', (await team.innerText()).includes('PID 333, Library 1 +4'));
    await team.click();
    ok('no prompt preview for unnamed members', !(await quick.innerText()).includes('Private prompt contents'));
    await quick.locator('input').fill('PID 338');
    ok('find a named conversation by PID', await quick.locator('[role=option]').count() === 1 && (await quick.innerText()).includes('Library 5'));
    await page.keyboard.press('Escape');
    return [home, f];
  },

  async cliMenu(browser) {
    const {home,f,t,project} = await talking(browser,{terminal:true,together:true});
    const {page} = t;
    await t.go(`#/chat/${project}/claude/new`);
    const input = page.locator('.web-cli .cli-chat textarea');
    await input.fill('unsent');
    const href = new URL(page.url()).hash;
    const row = page.locator(`#switcher a[href="${href}"]`);
    const menu = page.locator('#desk[open]');
    async function pick(text) {
      await page.locator(`#switcher a[href="${href}"] + .session-more`).click({timeout:4000});
      await menu.getByRole('button',{name:text,exact:true}).click({timeout:4000});
    }
    await pick('Rename session');
    await menu.locator('input').fill('Review CLI'); await menu.locator('input').press('Enter');
    await pick('Pin session');
    await t.until('star and custom title on both views',async () => (await row.innerText()).includes('★ Review CLI') && await page.locator('.web-cli h1').innerText()==='Review CLI');
    await pick('Close session'); await page.locator('#ask button.main').click();
    await t.until('close hides chat from sidebar',async () => !await row.count());
    await t.go(`#/chat/${project}/claude/new`);
    await page.locator('.web-cli .cli-head .down').click({timeout:4000});
    await page.locator('.closed-chats summary').click({timeout:4000});
    await page.locator(`.closed-chats a[href="${href}"]`).click({timeout:4000});
    await t.until('reopen preserves draft and pin',async () => await input.inputValue()==='unsent' && (await row.innerText()).includes('★ Review CLI'));
    await page.reload();
    await pick('Unpin session');
    await page.locator(`#switcher a[href="${href}"] + .session-more`).click();
    ok('same management actions and honest identity without idle PID', (await menu.locator('.session-identity').innerText()).includes('claude/Auto') && !(await menu.innerText()).includes('PID') && (await menu.locator('.session-options button').allTextContents()).slice(-4).join('|')==='Pin session|Rename session|Close session|Delete chat');
    await menu.getByText('Delete chat',{exact:true}).click(); await page.locator('#ask button.main').click();
    await t.until('delete removes the reference',async () => !await row.count());
    await t.go(href);
    await t.until('deleted reference cannot reopen',async () => (await page.locator('main').innerText()).includes('Chat unavailable'));
    return [home,f];
  },

  async multiClaude(browser) {
    const {home,f,t,pis,project} = await talking(browser,{terminal:true,together:true});
    const {page} = t;
    await page.setViewportSize({width:1720,height:900});
    const pi = page.locator(`#switcher .proj-session[href="#/session/${pis[0].row.id}"]`);
    const cli = page.locator('.split-pane [data-cli=claude]');
    const starts = [];
    page.on('request', r => { if (r.url().endsWith('/direct') && r.postDataJSON().action==='start') starts.push(r); });
    const create = async text => {
      await t.go(`#/chat/${project}/claude/new`);
      await page.locator('.web-cli .cli-chat textarea').fill(text,{timeout:5000});
      const hash = new URL(page.url()).hash;
      return page.locator(`#switcher .proj-session[href="${hash}"]`);
    };
    const one = await create('first unsent');
    await t.go(`#/project/${project}`);
    const two = await create('second unsent');
    const drafts = () => cli.locator('textarea').evaluateAll(xs => xs.map(x=>x.value).sort().join('|'));
    const both = async () => await drafts()==='first unsent|second unsent';
    await one.dragTo(pi,{timeout:5000});
    await t.until('the first Claude is mounted',async () => await drafts()==='first unsent');
    await two.dragTo(pi,{timeout:5000});
    await t.until('a second Claude joins without replacing the first',both);
    await t.until('both are grouped in the sidebar',async () => await page.locator('#switcher .split-group a[href*="/claude/"]').count()===2);
    await t.go(`#/project/${project}`);
    const members = page.locator('.split-set [data-key^="tool:claude"]');
    await t.until('both are in the same project group',async () => await members.count()===2);
    await members.last().click({timeout:3500});
    await t.until('project returns to both Claude chats',both);
    await page.locator('.split-add').click({timeout:3500});
    await page.locator('.split-choices [data-pane=claude]').click({timeout:3500});
    await t.until('plus creates an independent third chat',async () => await drafts()==='|first unsent|second unsent');
    await cli.first().locator('.split-remove').click({timeout:3500});
    await t.until('closing the original keeps both sibling slots',async () => await drafts()==='|second unsent');
    // CLI drafts are memory-only. Check session identities, not draft text, across reload.
    const refs = () => page.locator('#switcher .split-group a[href*="/claude/"]').evaluateAll(as => as.map(a=>a.hash).sort().join('|'));
    const before = await refs();
    await page.reload();
    await t.until('reload restores the same two remaining Claude sessions',async () => await cli.count()===2 && await refs()===before && before.split('|').length===2);
    ok('opening and restoring never submits a prompt',!starts.length);
    return [home,f];
  },

  async dragApp(browser) {
    const { home, f, t, pis, project } = await talking(browser,{terminal:true,together:true});
    const {page} = t;
    await page.setViewportSize({width:1700,height:900});
    const pi = i => page.locator(`#switcher .proj-session[href="#/session/${pis[i].row.id}"]`);
    const starts = [];
    page.on('request', r => { if (r.url().endsWith('/direct') && r.postDataJSON().action==='start') starts.push(r); });
    await t.go(`#/chat/${project}/claude/new`);
    const input = page.locator('.web-cli .cli-chat textarea');
    await input.fill('keep this unsent');
    const url = new URL(page.url()).hash;
    const app = page.locator(`#switcher .proj-session[href="${url}"]`);
    await app.dragTo(pi(0),{timeout:5000});
    const cli = page.locator('.split-pane [data-cli=claude]');
    await t.until('drag from the standalone app opens a split without starting a new chat',async () => await cli.count()===1 && await cli.locator('textarea').inputValue()==='keep this unsent');
    await t.go(`#/project/${project}`);
    const member = page.locator('.split-set [data-key="tool:claude"]');
    await t.until('project groups a single Pi and Claude',async () => await member.count()===1 && await app.count()===1 && await app.evaluate(a => !!a.closest('.split-group') && !a.closest('.split-group').innerText.includes('Split chat')));
    await member.click({timeout:3000});
    await t.until('project reopens the saved chat with draft intact',async () => await cli.count()===1 && await cli.locator('textarea').inputValue()==='keep this unsent');
    await cli.locator('.split-remove').click({timeout:4000});
    await t.until('the Pi chat can stand on its own again',async () => !await cli.count() && !await page.locator('.with-splits').count());
    await pi(1).dragTo(pi(0),{timeout:4000});
    const chats = page.locator('#main .with-splits .talk');
    await t.until('two Pi panes ready',async () => await chats.count()===2);
    await page.setViewportSize({width:1200,height:800});
    ok('compact single-line composer keeps text and icons aligned',await chats.last().locator('.write').evaluate(el => {
      const input = el.querySelector('textarea'), main = el.querySelector('.main');
      return el.offsetHeight <= 39 && main.offsetHeight===32 && input.offsetHeight===32 && input.scrollHeight <= input.clientHeight + 1;
    }));
    ok('split model can use the title whitespace',await chats.last().locator('.model-name').evaluate(el => {
      const old=el.textContent; el.textContent='example-model-large'; const fits=el.scrollWidth<=el.clientWidth+1; el.textContent=old; return fits;
    }));
    await page.setViewportSize({width:1700,height:900});
    await app.dragTo(chats.last().locator('textarea').first(),{timeout:5000});
    await t.until('dragging an existing Claude onto a split pane keeps its draft', async () => await cli.count()===1 && await cli.locator('textarea').inputValue()==='keep this unsent');
    ok('same Claude appears inside the sidebar group',await app.evaluate(a => !!a.closest('.split-group')) && await chats.count()===2 && !starts.length);
    await cli.locator('.split-remove').click();
    await t.until('closing the pane returns the app row to its project', async () => !await cli.count() && await app.evaluate(a => !a.closest('.split-group') && !!a.ondragstart));
    await app.dragTo(pi(0),{timeout:5000});
    await t.until('dropping on the sidebar also restores that conversation',async () => await cli.count()===1 && await cli.locator('textarea').inputValue()==='keep this unsent');
    ok('no run or duplicate sidebar row',!starts.length && await app.count()===1);
    await page.locator('.split-add').click(); await page.locator('.split-choices [data-pane=agy]').click();
    await t.until('second CLI pane ready', async () => await page.locator('.split-pane [data-cli=agy] textarea').count()===1);
    await splitAction(page);
    const cards = page.locator('.split-roster article');
    const cc = page.locator('.split-roster article[data-session="tool:claude"]');
    ok('board includes both CLI conversations once',await cards.count()===4 && await cc.count()===1 && await cards.filter({hasText:'Antigravity'}).count()===1);
    await cards.first().locator('input').first().fill('same job');
    await cc.locator('input').first().fill('same job');
    const draft = cc.getByText('Worker draft');
    ok('CLI and Pi share assignment conflict checks',await draft.isDisabled());
    await cc.locator('input').first().fill('different job'); await draft.click({timeout:3000});
    await t.until('CLI worker draft is appended without sending',async () => !starts.length && /keep this unsent[\s\S]*different job/.test(await cli.locator('textarea').inputValue()));
    await t.go(`#/project/${project}`);
    await t.until('project preserves both CLI panes alongside the Pi pair',async () => await page.locator('.split-set .session').count()===4 && await member.count()===1);
    await t.go(`#/chat/${project}/claude/new`);
    await input.fill('another Claude draft',{timeout:4000});
    const another = page.locator(`#switcher .proj-session[href="${new URL(page.url()).hash}"]`);
    await another.dragTo(pi(1),{timeout:5000});
    await t.until('a second Claude joins two Pi panes and agy', async () => await chats.count()===2 && await cli.count()===2 && await cli.locator('textarea').evaluateAll(xs => xs.some(x=>x.value.includes('different job')) && xs.some(x=>x.value==='another Claude draft')));
    await splitAction(page);
    ok('both Claude sessions have independent board cards',await cards.count()===5 && await cards.filter({hasText:'Claude Code'}).count()===2 && !starts.length);
    return [home,f];
  },

  async dragGroup(browser) {
    const { home, f, t, pis } = await talking(browser, { together: true });
    const { page } = t;
    teamChats(pis, f);
    await page.setViewportSize({ width: 1760, height: 960 });
    await page.reload();
    const row = i => page.locator(`#switcher .proj-session[href="#/session/${pis[i].row.id}"]`);
    const drag = (i, j) => row(i).dragTo(row(j), { timeout: 4000 });
    const chats = page.locator('.with-splits .talk'), panel = page.locator('.split-tool');
    await page.locator('.talk .write textarea').first().fill('Keep this draft');
    await page.locator('.open-split').click();
    const launcher = page.locator('.split-choices');
    await launcher.locator('[data-pane=agents]').click();
    await t.until('one chat and one tool share the grid', async () => await panel.isVisible() && await chats.count() === 1 && await page.locator('.split-grid[data-count="2"]').count() === 1);
    await page.locator('.console .dismiss').click();
    await drag(1, 0);
    await t.until('drop on active session makes a pair', async () => await chats.count() === 2 && await chats.first().locator('textarea').inputValue() === 'Keep this draft');
    const grip = page.locator('.grid-grip');
    const width = async () => (await chats.first().boundingBox()).width;
    const original = await width();
    await grip.press('ArrowRight');
    await t.until('keyboard grows first column', async () => await width() > original + 8);
    const bounds = await grip.boundingBox();
    await page.mouse.move(bounds.x + 4, bounds.y + 40); await page.mouse.down();
    await page.mouse.move(bounds.x + 84, bounds.y + 40, { steps: 8 });
    const held = await width(); let moved = 0;
    for (let i = 0; i < 6; i++) { pis[0].put({ name: `채팅 레이아웃 ${i}` }); await sleep(80); moved = Math.max(moved, Math.abs(await width() - held)); }
    ok('a redraw while dragging keeps the column', held > original + 60 && moved < 3, `${original} ${held} ${moved}`);
    await page.mouse.up();
    await t.until('drag grows first column', async () => await width() > original + 60);
    await page.evaluate(() => getSelection().selectAllChildren(document.querySelector('.with-splits')));
    const wide = await width(), at = await grip.boundingBox();
    await page.mouse.move(at.x + 4, at.y + 40); await page.mouse.down();
    await page.mouse.move(at.x - 16, at.y + 40, { steps: 8 }); await page.mouse.up();
    await t.until('selected text is not dragged in place of the divider', async () => Math.abs(await width() - wide + 20) < 3, 2000);
    await page.evaluate(() => getSelection().removeAllRanges());
    const chosen = await width(); await page.reload();
    await t.until('restores split size', async () => await chats.count() === 2 && Math.abs(await width() - chosen) < 3);
    await grip.dblclick();
    await t.until('double click resets split', async () => Math.abs(await width() - original) < 2);
    const move = async edge => {
      const host = chats.first(), box = await host.boundingBox();
      await chats.nth(1).locator('.split-expand').dragTo(host, { targetPosition: { x: box.width * edge, y: box.height / 2 }, timeout: 4000 });
    };
    await move(.12);
    await t.until('edge drop reorders without replacing draft', async () => (await chats.first().boundingBox()).x > (await chats.nth(1).boundingBox()).x && await chats.first().locator('textarea').inputValue() === 'Keep this draft');
    await page.reload();
    await t.until('visual order restored', async () => await chats.count() === 2 && (await chats.first().boundingBox()).x > (await chats.nth(1).boundingBox()).x);
    const title = i => chats.nth(i).locator('.top h1').first();
    await t.until('pane numbers follow layout',async () => (await title(1).innerText()).startsWith('1 ·') && (await row(0).innerText()).includes('2 ·'));
    await title(0).focus();
    await page.keyboard.press('g'); await page.keyboard.press('1');
    await t.until('pane shortcut follows new order',async () => title(1).evaluate(el => document.activeElement === el));
    await title(1).dragTo(chats.first(),{timeout:4000});
    await t.until('title drag swaps positions and renumbers',async () => (await chats.first().boundingBox()).x < (await chats.nth(1).boundingBox()).x && (await title(0).innerText()).startsWith('1 ·') && (await row(1).innerText()).includes('2 ·'));
    await move(.5);
    await t.until('center drop switches to tabs', async () => await page.locator('.split-tabs').isVisible() && await chats.filter({ visible: true }).count() === 1);
    await page.keyboard.press('Escape');
    await t.until('Escape restores the columns', async () => await chats.filter({ visible: true }).count() === 2);
    await drag(2, 1);
    await t.until('drop on grouped peer extends split', async () => await chats.count() === 3 && await row(2).getAttribute('aria-current') === 'page');
    await chats.nth(1).locator('.top [data-tab=agents]').click();
    await panel.locator('[data-action=pin]').click();
    await t.go('#/');
    await drag(4, 3);
    await t.until('drop from overview opens a separate pair', async () => await chats.count() === 2 && await page.locator('#switcher .split-group').count() === 2);
    await row(0).click();
    await t.until('saved group retains pinned tools on sidebar selection', async () => await chats.count() === 3 && await panel.locator('[data-action=pin][aria-pressed=true]').isVisible());
    page.once('dialog', d => d.dismiss());
    await drag(3, 0);
    ok('drag never merges two groups or sends a message', await chats.count() === 3 && await page.locator('#switcher .split-group').count() === 2 && !pis.some(p => p.got.length));
    const detach = async source => {
      const b = await source.boundingBox();
      await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2); await page.mouse.down();
      await page.mouse.move(b.x + b.width / 2 + 23, b.y + b.height / 2, { steps: 5 });
      const zone = page.locator('.detach-chat'); await zone.waitFor({ timeout: 2000 });
      const dest = await zone.boundingBox();
      await page.mouse.move(dest.x + 30, dest.y + 24, { steps: 10 }); await page.mouse.up();
      await zone.waitFor({ state: 'detached', timeout: 2000 });
    };
    await detach(row(2));
    await t.until('detach from three via sidebar keeps two', async () => await chats.count() === 2 && await row(2).isVisible());
    await detach(chats.first().locator('.split-expand'));
    await t.until('dragging first pane out dissolves pair without closing any Pi', async () => !await chats.count() && await row(0).count() === 1 && await row(1).count() === 1);
    await t.go('#/'); await detach(row(3));
    await t.until('detach inactive saved pair too', async () => !await page.locator('#switcher .split-group').count());
    await row(0).click();
    await t.until('detached draft remains', async () => await page.locator('.talk textarea').first().inputValue() === 'Keep this draft');
    const geometry = () => chats.evaluateAll(nodes => nodes.map(el => {
      const {x,y,width,height} = el.getBoundingClientRect(); return [x,y,width,height].map(Math.round);
    }));
    const preset = async title => {
      await page.locator('.split-bar [aria-label="Split options"]').click({timeout:3000});
      await page.locator(`.tile-picker button[title="${title}"]`).click({timeout:3000});
    };
    for (let i=1; i<=3; i++) {
      await drag(i,i-1);
      await t.until(`custom grid has ${i+1} sessions`, async () => await chats.count() === i+1);
    }
    await preset('Rows · 3 / 1');
    const [a,b,c,d] = await geometry();
    ok('three across above a full row', a[1] === b[1] && b[1] === c[1] && d[1] > a[1]+a[3] && d[2] > a[2]*3);
    const upper = page.locator('.tile-handle[aria-orientation=vertical]').first();
    await upper.press('ArrowRight');
    const wider = await geometry();
    ok('upper divider changes two neighbours only', wider[0][2] > a[2]+12 && wider[1][2] < b[2]-12 && wider[2][2] === c[2] && wider[3][2] === d[2]);
    await page.locator('.tile-handle[aria-orientation=horizontal]').press('ArrowUp');
    ok('full row has independent height', (await geometry())[3][3] > d[3]+12);
    await drag(4,3);
    await t.until('fifth chat joins', async () => await chats.count() === 5);
    await preset('Columns · 1 / 2 / 2');
    const [one,two,three,four,five] = await geometry();
    ok('one tall and two stacked pairs', one[3] > two[3]*2 && two[0] === three[0] && four[0] === five[0] && two[1] === four[1] && three[1] === five[1]);
    const resize = async (handle,x,y) => {
      const r = await handle.boundingBox(), left = r.x+r.width/2, top = r.y+r.height/2;
      await page.mouse.move(left,top); await page.mouse.down(); await page.mouse.move(left+x,top+y,{steps:6}); await page.mouse.up();
    };
    const rows = page.locator('.tile-handle[aria-orientation=horizontal]');
    await resize(rows.first(),0,66);
    const resized = await geometry();
    ok('drag changes the middle stack only', Math.abs(resized[1][3]-two[3]-66) <= 2 && resized[2][3] < three[3]-60 && resized[3][3] === four[3] && resized[0][3] === one[3]);
    await rows.last().press('ArrowUp');
    const chosenTiles = await geometry();
    ok('right stack has its own keyboard divider', chosenTiles[3][3] < four[3]-10 && chosenTiles[1][3] === resized[1][3]);
    await page.reload();
    await t.until('layout survives reload', async () => String(await geometry()) === String(chosenTiles));
    await rows.first().dblclick();
    await t.until('reset one divider without affecting the other', async () => { const g=await geometry(); return g[1][3] === two[3] && g[3][3] === chosenTiles[3][3]; });
    const host = chats.first(), box = await host.boundingBox();
    await chats.last().locator('.split-expand').dragTo(host, {targetPosition:{x:box.width/2,y:box.height-6},timeout:3000});
    await t.until('outer edge drop spans workspace', async () => (await geometry())[4][2] > box.width * 3);
    await chats.nth(3).locator('.split-expand').dragTo(host, {targetPosition:{x:box.width/2,y:65},timeout:3000});
    const after = await geometry();
    ok('top drop splits just one pane and keeps bottom row', after[3][0] === after[0][0] && after[3][1] < after[0][1] && after[4][2] > box.width * 3 && !pis.some(p => p.got.length));
    return [home, f];
  },

  async moveGroup(browser) {
    const { home, f, t, project, pis } = await talking(browser, { together: true });
    const { page } = t;
    await t.go('#/'); teamChats(pis, f);
    const [a, b, c, d, e, g] = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    const save = async groups => {
      await page.evaluate(groups => sessionStorage.setItem('oms-split-layout', JSON.stringify(groups.map(panes => ({ panes, active: panes[0].id })))), groups);
      await page.reload();
    };
    const rows = page.locator('#switcher .split-group .proj-session');
    const groupIds = () => page.evaluate(() => JSON.parse(sessionStorage.getItem('oms-split-layout'))?.map(x => x.panes.map(p => p.id).join(',')));
    await page.evaluate(groups => sessionStorage.setItem('oms-split-layout', JSON.stringify(groups)), [
      { panes: [a, b, c], active: a.id, ratio: .6, tools: [{ id: a.id, tab: 'project' }, { id: c.id, tab: 'agents' }] }, { panes: [d, e], active: d.id }]);
    await page.reload(); await t.go('#/'); await page.locator(`#switcher .split-group a[href="#/session/${d.id}"]`).click();
    await page.locator('.split-add').click(); await page.locator('.split-choices .search-chats').click();
    await page.locator('#quick input').fill(c.id); await page.locator('#quick input').press('Enter');
    await t.until('a group that lost a chat keeps its width and the tools of the others', () => page.evaluate(id => {
      const group = JSON.parse(sessionStorage.getItem('oms-split-layout')).find(x => x.panes[0].id === id);
      return group.panes.length === 2 && group.ratio === .6 && group.tools.map(x => x.id).join() === id;
    }, a.id));
    await t.go('#/');
    await save([[a, b, c]]);
    await t.go(`#/session/${b.id}`);
    await page.locator('.talk textarea').first().fill('Back draft');
    await t.go(`#/session/${a.id}`);
    await t.until('original group mounted', async () => await page.locator('.talk').count() === 3);
    await page.goBack();
    await t.until('Back lands on the peer and its own draft', async () => page.url().endsWith(b.id) && await page.locator('.talk textarea').first().inputValue() === 'Back draft');
    const beside = `#switcher a[href="#/session/${d.id}"]`;
    await page.locator(beside).hover();
    await page.locator(`${beside} ~ .session-split`).click();
    await t.until('sidebar plus extends the saved group after Back', async () => (await groupIds()).join('|') === [b.id, a.id, c.id, d.id].join(',') && await page.locator('.talk').count() === 4);
    await page.reload();
    await t.until('draft and selection survive the new route', async () => await page.locator('.talk textarea').first().inputValue() === 'Back draft' && await page.locator('.split-pane.chosen').getAttribute('data-session') === d.id);
    await page.locator('.talk textarea').first().fill('');
    await t.go('#/');
    await save([[a, b], [c, b]]);
    await t.until('only last pair available', async () => await rows.count() === 2);
    await page.locator('.home .board a.session[href="#/session/s-open"]').click();
    await t.until('standalone opens without taking a peer back', async () => await page.locator('.talk .open-split').count() > 0 && !await page.locator('.with-splits').count());
    await t.go('#/'); await save([[a, b, c], [d, e]]);
    await t.until('two saved groups', async () => await rows.count() === 5);
    await t.go(`#/session/${g.id}`);
    const open = async () => {
      await page.locator('.top button.down').first().click();
      await page.locator('.about:popover-open [data-key=sessions]').click();
    };
    await open();
    ok('no implicit move of grouped peers', await page.locator('.with-splits .talk').count() === 1);
    await splitAction(page, '[aria-label="Close split chat"]');
    ok('closing a solo leaves both saved groups', (await groupIds())?.length === 2);
    await open();
    const plus = page.locator('.split-add'), picker = page.locator('.split-choices'), search = picker.locator('.search-chats');
    const field = page.locator('#quick input'), results = page.locator('#quick .destination');
    const crowd = async route => {
      const response = await route.fetch(), json = await response.json();
      json.sessions.unshift(...Array.from({ length: 103 }, (_, i) => ({ ...json.sessions[0], name: 'Interface design', id: `s-equal-${i}`, boot: `many${i}`, pid: 8100 + i })));
      await route.fulfill({ response, json });
    };
    await page.route('**/api/v1/sessions', crowd);
    await page.evaluate(async () => (await import('/api.js')).refresh('/sessions'));
    await t.until('many loaded', async () => !!await page.locator('#switcher .proj-sessions-all').count());
    await page.setViewportSize({ width: 320, height: 280 });
    await plus.click(); await search.click(); await field.fill('interface');
    ok('namesakes have distinct PIDs and bounded results', await results.count() === 40 && (await results.first().innerText()).includes('PID 8100') && (await results.nth(1).innerText()).includes('PID 8101'));
    const before = await groupIds();
    await field.press('ArrowDown'); await field.press('Escape');
    await t.until('browsing leaves group intact and returns to add pane', async () => await search.evaluate(el => el === document.activeElement) && (await groupIds()).join('|') === before.join('|'));
    await search.click(); await field.fill('s-equal-102');
    await page.unroute('**/api/v1/sessions', crowd);
    await page.evaluate(async () => (await import('/api.js')).refresh('/sessions'));
    await t.until('extra chats gone', async () => !await page.locator('#switcher .proj-sessions-all').count());
    await field.press('Enter');
    await t.until('stale selection cannot move a chat', async () => (await page.locator('#quick').innerText()).includes('Session changed') && (await groupIds()).join('|') === before.join('|'));
    await field.fill(a.id);
    ok('past 100 results the move shows the remaining group size', (await results.first().innerText()).includes('Move from split · 3 → 2'));
    await field.press('Enter');
    await page.setViewportSize({ width: 1440, height: 900 });
    await t.until('moved route retains other two and unrelated pair', async () => (await groupIds())?.join('|') === [b.id + ',' + c.id, d.id + ',' + e.id, g.id + ',' + a.id].join('|'));
    await page.reload();
    await t.until('each session appears once after reload', async () => await rows.count() === 6 && await page.locator('.with-splits .talk').count() === 2);
    await plus.click(); await search.click();
    const release = results.filter({ hasText: '배포 검토' });
    ok('moving out of a pair explains that the pair dissolves', (await release.innerText()).includes('ungroups pair'));
    await release.click();
    const peer = page.locator('.split-pane[data-session=s-other]');
    await peer.locator('textarea').fill('keep this'); await peer.locator('.split-remove').click();
    await plus.click();
    ok('a live peer is not offered for discard under closed drafts', !await picker.locator('[value="draft:s-other"]').count());
    await search.click(); await release.click();
    await t.until('draft returns unchanged', async () => await peer.locator('textarea').inputValue() === 'keep this');
    ok('no sends moving between groups', pis.every(p => !p.got.length));
    await page.setViewportSize({ width: 390, height: 844 });
    await save([]); await t.go(`#/session/${a.id}`); await page.locator('.open-split').click(); await picker.getByRole('button', { name: 'Agents' }).click();
    await page.locator('.split-tabs button').nth(1).waitFor({ timeout: 5000 }); await sleep(300);
    await plus.click(); await search.click(); await results.nth(1).click();
    await t.until('a chat that joins on a phone has its tab in sight', () => page.evaluate(() => {
      const bar = document.querySelector('.split-tabs').getBoundingClientRect(), tab = document.querySelector('.split-tabs [aria-pressed=true]'), at = tab.getBoundingClientRect();
      return tab.style.order === '3' && at.left >= bar.left - 1 && at.right <= bar.right + 1; // it is put in its place last
    }));
    return [home, f];
  },

  async partialGroup(browser) {
    const { home, f, t, project, pis } = await talking(browser, { together: true });
    const { page } = t;
    await t.go('#/'); teamChats(pis, f);
    const panes = pis.slice(0, 3).map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    let missing;
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json();
      json.sessions = json.sessions.filter(s => s.id !== missing);
      await route.fulfill({ response, json });
    });
    const stored = () => page.evaluate(() => JSON.parse(sessionStorage.getItem('oms-split-layout'))?.[0]?.panes);
    for (const direct of [false, true]) {
      missing = panes[direct ? 1 : 0].id;
      await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[2].id }])), panes);
      await page.reload();
      const nav = page.locator('#switcher .split-group');
      await t.until('one unavailable member', async () => await nav.locator('.proj-session').count() === 2 && await nav.locator('button:disabled').count() === 1);
      if (direct) await t.go('#/session/s-open');
      else await nav.locator('a[href="#/session/s-team-2"]').click();
      const frames = page.locator('.with-splits .talk .write textarea');
      await t.until('two matching chats', async () => await frames.count() === 2);
      await frames.first().focus();
      ok('focus keeps the unavailable member', (await stored()).some(p => p.id === missing) && (await page.locator('.split-bar').textContent()).includes('1 unavailable'));
      await page.locator('.split-bar .split-add').click();
      ok('adding a chat explains how the group changes', (await page.locator('#desk').innerText()).includes('only the open chats'));
      await page.keyboard.press('Escape');
      missing = null; await page.reload();
      await t.until('same member returns when available', async () => await frames.count() === 3);
      await t.go('#/');
    }
    ok('no message sent while restoring', pis.every(p => !p.got.length));
    return [home, f];
  },

  async homeGroups(browser) {
    const { home, f, t, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    teamChats(pis, f);
    const panes = pis.slice(0, 5).map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    const restore = async panes => {
      await page.evaluate(panes => {
        localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' }));
        sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[1].id }]));
      }, panes);
      await page.reload();
    };
    await t.go('#/'); await restore(panes);
    const board = page.locator('.home .board'), group = board.locator('.split-set');
    await t.until('one split for five and a standalone', async () => await group.count() === 1 && await group.locator('.session').count() === 5 && await board.locator('.session').count() === 6);
    for (const width of [1440, 320]) {
      await page.setViewportSize({ width, height: 850 });
      ok(`overview group fits at ${width}`, await board.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && [...el.querySelectorAll('.session')].every(n => n.offsetHeight >= 44 && n.scrollWidth <= n.clientWidth + 1)));
      if (opt.out) await board.screenshot({ path: join(opt.out, `groups-${width}.png`) });
    }
    await group.locator('.session').nth(2).press('Enter');
    await t.until('overview selects the requested pane', async () => await page.locator('.split-pane.chosen[data-session=s-team-2]').count() === 1);
    await t.go('#/');
    await restore([{ ...panes[0], boot: '4444aaaa' }, ...panes.slice(1, 3)]);
    await t.until('one restarted Pi does not move the remaining group to shared projects', async () => await page.locator('#switcher > div:has(> .proj-link) > .split-group button:disabled').count() === 1 && await group.locator('.session').count() === 2 && await board.locator('.session').count() === 6);
    await t.go(`#/project/${project}`);
    await t.until('project shows unavailable count without attaching restarted Pi', async () => (await page.locator('main .split-set header').innerText()).includes('연결 안 됨 1개') && !await page.locator('main .split-set [href="#/session/s-open"]').count());
    await t.go('#/');
    for (const p of pis) p.put({ state: 'working' });
    await restore(panes);
    const route = page.locator('.flow button.work'), pick = page.locator('#quick:modal');
    await t.until('six chats share one route', async () => await route.count() === 1 && (await route.innerText()).includes('6'));
    if (opt.out) await page.locator('.where').screenshot({ path: join(opt.out, 'six-route.png') });
    await route.press('Enter');
    ok('choose from six working sessions', await pick.locator('[role=option]').count() === 6);
    await pick.locator('input').fill('접근성'.normalize('NFD'));
    ok('one Korean match', await pick.locator('[role=option]').count() === 1);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'six-pick.png') });
    await pick.locator('input').press('Escape');
    ok('focus returns to the route', await route.evaluate(el => document.activeElement === el));
    await route.click(); await pick.locator('input').fill('접근성'); await pick.locator('input').press('Enter');
    await t.until('the map selects a member of the saved split', async () => await page.locator('.split-pane.chosen[data-session=s-team-2]').count() === 1);
    await page.goBack();
    await t.until('Back focuses the grouped row, not an unrelated session link', async () => await route.evaluate(el => document.activeElement === el));
    await route.click();
    await pick.locator('input').fill('접근성');
    // The socket fixture's boot is fixed for its entire lifetime. Simulate a replacement in the next list.
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json();
      json.sessions.find(s => s.id === pis[2].row.id).boot = 'bbbbbbbb';
      await route.fulfill({ response, json });
    });
    for (const p of pis.slice(3)) p.put({ state: 'idle' });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('group shrinks under the open picker', async () => await page.locator('.flow a.work').count() === 3 && !await route.count());
    await pick.locator('input').press('Enter');
    await t.until('no redirect to restarted session', async () => await pick.locator('.jump-notice').filter({ hasText: '세션이 바뀌' }).count() === 1);
    await pick.locator('input').press('Escape');
    await t.until('unmounted trigger returns focus to its project', async () => await page.locator('.flow .top:focus').count() === 1);
    ok('no message from opening groups', pis.every(p => !p.got.length));
    return [home, f];
  },

  async splitReading(browser) {
    const { home, f, t, pis, project } = await talking(browser, { terminal: true, together: true, touch: true });
    const { page } = t;
    teamChats(pis, f);
    for (let i = 0; i < 20; i++) {
      pis[2].say('user', `Check ${i}`);
      pis[2].say('assistant', `Line ${i} ${'A long answer to read in another pane. '.repeat(8)}`);
    }
    await page.setViewportSize({ width: 1440, height: 820 });
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[1].id }])),
      pis.map(({ row }) => ({ id: row.id, boot: row.boot, project })));
    await page.reload();
    const grid = page.locator('.with-splits'), reader = grid.locator('[data-session=s-team-2] .talk');
    const active = grid.locator('.split-pane.chosen'), field = active.locator('.write textarea');
    await t.until('six composers and long history loaded', async () => await grid.locator('.write textarea').count() === 6 && await reader.evaluate(el => el.scrollHeight > 3 * el.clientHeight));
    const stop = active.locator('button.stop');
    await stop.focus();
    pis[1].put({ state: 'idle' });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('finishing a turn keeps focus and selection in the companion', async () => await active.locator('h1:focus').count() === 1 && !await stop.count());
    pis[1].put({ state: 'working' });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('working controls return in the same pane', async () => await stop.count() === 1);
    const draft = '검토할 문장입니다.\n'.repeat(45);
    await field.fill(draft);
    await t.until('three columns with a long draft at laptop width', async () => await field.evaluate(el => el.clientHeight > 60 && el.closest('.talk').clientHeight > 300));
    const start = await reader.evaluate(async el => {
      el.scrollTop = Math.floor(el.scrollHeight / 2);
      await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
      return el.scrollTop;
    });
    for (let i = 1; i <= 3; i++) {
      const marker = `Stream phase ${i}`;
      pis[1].live = { text: marker + ' more words'.repeat(i * 45), cut: 0 }; pis[1].touch();
      await t.until(marker, async () => (await active.innerText()).includes(marker));
      ok('streaming leaves the other reader in place', start > 0 && Math.abs(await reader.evaluate(el => el.scrollTop) - start) <= 1);
    }
    for (const [width, height] of [[1440, 820], [1280, 720], [960, 640]]) {
      await page.setViewportSize({ width, height });
      await t.until(`long draft leaves reading space at ${width}`, async () => await field.evaluate(el => {
        const chat = el.closest('.talk'), r = el.getBoundingClientRect();
        return r.top - chat.querySelector('.top').getBoundingClientRect().bottom >= 68 && r.bottom <= chat.getBoundingClientRect().bottom && chat.scrollWidth <= chat.clientWidth + 1;
      }));
      if (opt.out) await active.screenshot({ path: join(opt.out, `compose-${width}.png`) });
    }
    ok('focus and unsent text stay with the author', await field.evaluate(el => el === document.activeElement) && await field.inputValue() === draft && pis.every(p => !p.got.length));
    await page.setViewportSize({ width: 390, height: 844 });
    await keyboardView(page, 405);
    const tabs = grid.locator('.split-tabs button');
    await tabs.first().tap();
    ok('one tap switches tabs above the keyboard', await tabs.first().getAttribute('aria-pressed') === 'true' && !await grid.locator('textarea:focus').count());
    await keyboardView(page);
    await tabs.nth(1).tap();
    ok('original unsent draft is still there', await field.inputValue() === draft && pis.every(p => !p.got.length));
    // WebKit puts a pane that was hidden back to its top.
    const old = reader.locator('.entries > li').filter({ hasText: 'Check 12' }).first();
    const under = () => old.evaluate(el => Math.round(el.getBoundingClientRect().top - el.closest('.talk').getBoundingClientRect().top));
    const away = async () => { await tabs.first().tap(); await t.until('the other chat is away', async () => !await reader.isVisible()); await tabs.nth(2).tap(); await sleep(300); };
    await tabs.nth(2).tap(); await sleep(300); // The place it was read at comes back first.
    await reader.evaluate(el => { el.scrollTop = el.scrollHeight; }); await sleep(300);
    await away();
    ok('a chat that was followed is at its end after another tab', await reader.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop) <= 1);
    await old.evaluate(el => { el.closest('.talk').scrollTop += el.getBoundingClientRect().top - el.closest('.talk').getBoundingClientRect().top - 60; }); await sleep(300);
    const before = await under();
    await away();
    ok('a chat that was read is at its line after another tab', Math.abs(before - 60) < 3 && Math.abs(await under() - before) < 3, `${before} ${await under()}`);
    await tabs.nth(1).tap();
    await tabs.nth(1).press('End');
    await t.until('End reveals the last tab without switching sessions', async () => await tabs.last().evaluate(el => el === document.activeElement && el.getBoundingClientRect().right <= innerWidth) && await active.count() === 1 && await tabs.nth(1).getAttribute('aria-pressed') === 'true');
    await page.keyboard.press('ArrowRight');
    ok('tab focus wraps without selecting', await tabs.first().evaluate(el => el === document.activeElement && el.ariaPressed === 'false'));
    await field.focus();
    pis[3].put({ state: 'asking' });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('a hidden question names its pane and leaves the draft focused', async () => (await t.text('#said')).includes('Pane 4 · 모바일 테스트: Pi waits') && (await tabs.nth(3).getAttribute('aria-label')).includes('asks you') && await field.evaluate(el => el === document.activeElement));
    // Keep the request pending through a draw: a disabled button can blur before removal.
    const delaySend = async route => {
      if (route.request().method() !== 'POST') return route.continue();
      const response = await route.fetch();
      await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
      await route.fulfill({ response });
    };
    await page.route('**/api/v1/sessions/**', delaySend);
    await field.fill('A working turn');
    await active.locator('.delivery button.main:not(.stop)').press('Enter');
    await t.until('Send does not morph into timing options or change pane', async () => pis[1].got.length === 1 && await active.locator('h1:focus').count() === 1 && await active.locator('.delivery button.main.stop').count() === 1);
    await page.unroute('**/api/v1/sessions/**', delaySend);
    let answers = 0;
    page.on('request', req => { if (req.url().endsWith('/answer')) answers++; });
    const alert = grid.locator('.split-attention');
    const q = { id: 'b'.repeat(32), title: 'Keep this note?', message: 'Read all these words. '.repeat(100), command: false };
    pis[5].put({ state: 'asking', asks: { kind: 'confirm', title: q.title }, confirmation: q });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('two questions', async () => (await alert.textContent()).includes('Asking 2'));
    await alert.click();
    const review = page.locator('#desk .board-questions button:visible');
    await t.until('both questions above assignments', async () => await review.count() === 2 && (await review.last().boundingBox()).y < 260);
    await review.last().click();
    await t.until('question receives focus instead of a decision', async () => await active.locator('.question:focus').count() === 1);
    pis[3].put({ state: 'idle' });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('one remaining question', async () => (await alert.textContent()).includes('Asking 1'));
    await tabs.first().click();
    await page.setViewportSize({ width: 390, height: 320 });
    await alert.press('Enter');
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
    await t.until('one press shows the beginning of a long question below the header', async () => active.locator('.question:focus').evaluate(el => {
      const talk = el.closest('.talk'), title = el.querySelector('b').getBoundingClientRect();
      return title.top >= talk.querySelector('.top').getBoundingClientRect().bottom && title.bottom <= talk.getBoundingClientRect().bottom;
    }, undefined, { timeout: 800 }));
    await page.keyboard.press('Enter');
    ok('navigating does not answer', !answers && !await page.locator('#desk[open]').count());
    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate(() => sessionStorage.removeItem('oms-split-layout'));
    await page.reload();
    const single = page.locator('.write textarea');
    await single.fill('One tap');
    await keyboardView(page, 405);
    await page.locator('.write .bar button.main').tap();
    await t.until('one tap sends once above the keyboard', async () => pis[0].got.length === 1 && !await single.inputValue());
    return [home, f];
  },

  async teamProjects(browser) {
    const home = new Home();
    const roots = ['east/shop', 'west/shop'].map(name => home.repo(name));
    for (const root of roots) home.oms(root, 'run', 'Review the parser', '--provider', 'codex');
    const code = await home.up(), pis = [], f = await front(home, pis);
    const t = await Tab.open(browser, f.base, code), { page } = t;
    const projects = (await t.api('/projects')).projects;
    for (let i = 0; i < 6; i++) {
      const directory = roots[Number(i >= 3)], project_id = projects.find(p => p.root === directory).id;
      const pi = new Pi({ id: `s-twin-${i}`, name: 'Review', pid: 4350 + i, boot: `abcdeff${i}`, directory, project_id });
      pi.say('assistant', 'Ready');
      if (!i) for (let j = 0; j < 15; j++) pi.say('assistant', '', { calls: Array.from({ length: 20 }, (_, k) =>
        ({ id: `read-${j}-${k}`, name: 'read', args: `path: src/${j}-${k}.txt` })) });
      for (const [path, owners] of [['both.js', [0, 1]], ['src/app.js', [0, 1, 2, 3]], ['failed.js', [3, 4]]]) {
        if (!owners.includes(i)) continue;
        const arg = i === 1 ? `${directory}/./${path.replace('/', '//')}` : path;
        pi.say('assistant', '', { calls: [{ id: path, name: 'write', args: `path: ${arg}` }] });
        pi.say('tool', 'result', { call: path, tool: 'write', failed: i === 4 });
      }
      pis.push(pi); f.join(pi);
    }
    t.pis = pis;
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project: row.project_id }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), panes);
    await page.setViewportSize({ width: 1440, height: 940 }); await t.go('#/session/s-twin-0'); await page.reload();
    const grid = page.locator('.with-splits'), board = { click: () => splitAction(page) }, cards = page.locator('.split-roster article');
    await board.click();
    await t.until('same project names have visible distinguishing parents', () => cards.evaluateAll(els => els.length === 6 && els.every((el, i) => el.innerText.includes(i < 3 ? 'east/shop' : 'west/shop'))));
    await t.until('same-folder successful edits only, even after 300 reads', async () => await cards.locator('.board-edits.bad').count() === 3);
    const edits = cards.first().locator('.board-edits');
    await edits.locator('summary').click();
    ok('each path lists only the panes that edited it', (await edits.innerText()).includes('src/app.js · with 2, 3') && await edits.locator('small').first().innerText() === 'both.js · with 2');
    const task = i => cards.nth(i).locator('input').first();
    const scope = i => cards.nth(i).locator('input').last();
    for (const i of [0, 1, 3]) await task(i).fill('Style');
    ok('conflict identifies the other pane, not the other project', (await cards.first().innerText()).includes('Overlaps · 2 · Review') && !(await cards.nth(3).innerText()).includes('Overlaps'));
    await task(1).fill('Tests');
    for (const [a, b, clash] of [['src', `${roots[0]}/src/app.js`, true], ['src/./app', 'src//app/file', true], ['./', 'file', true], ['src', 'src-two', false], ['src', 'Src', false], ['src', 'vendor/../src', false]]) {
      await scope(0).fill(a); await scope(1).fill(b);
      ok(`folder comparison for ${a} and ${b.split('/').at(-1)}`, await cards.nth(1).locator('.tools button').last().isDisabled() === clash);
    }
    ok('unresolved parent segments are explained', (await cards.nth(1).innerText()).includes('Check the scope manually'));
    await task(1).fill(''); await scope(1).fill(''); await scope(0).fill('web/ui/app.css');
    await page.keyboard.press('Escape');
    const plans = grid.locator('.pane-plan');
    await t.until('only assigned chats show plans', async () => await plans.count() === 2 && (await plans.first().innerText()).includes('web/ui/app.css') && await plans.last().innerText() === 'Style');
    await page.setViewportSize({ width: 320, height: 720 });
    await t.until('assigned phone tab and header fit', async () => (await grid.locator('.split-tabs button').first().getAttribute('aria-label')).includes('web/ui/app.css') && await plans.first().evaluate(el => el.clientWidth > 40 && el.closest('.talk').scrollWidth <= el.closest('.talk').clientWidth));
    await grid.locator('.talk:visible .down').click();
    ok('full plan available on touch', (await page.locator('.about:popover-open').innerText()).includes('web/ui/app.css'));
    await page.keyboard.press('Escape');
    await page.evaluate(async () => {
      const { Box, write } = await import('/box.js');
      write('s-twin-1', 'original draft');
      new Box('s-twin-1', null, () => {}).bindDraft('previous-boot', 'old', true);
    });
    await page.reload();
    await t.until('local plans end at reload', async () => await grid.locator('.talk').count() === 6 && !await plans.count());
    await board.click(); await task(1).fill('Review CSS');
    await t.until('worker action waits for draft review', async () => await cards.nth(1).locator('.tools button').last().isDisabled() && (await cards.nth(1).innerText()).includes('Review the old draft'));
    await cards.nth(1).locator(':scope > button').click();
    const peer = grid.locator('[data-session=s-twin-1]');
    const useOld = peer.getByRole('button', { name: 'Use draft' });
    await useOld.waitFor();
    const stopRequests = [];
    await page.route('**/sessions/s-twin-1/stop', r => {
      stopRequests.push(r.request().postDataJSON()); return r.fulfill({ json: { result: 'asked' } });
    });
    pis[1].put({ state: 'working' });
    await peer.getByRole('button', { name: 'Stop current response' }).click({ timeout: 4000 });
    await t.until('the live turn can stop without accepting an older draft', async () => stopRequests.length === 1 && stopRequests[0].boot === pis[1].row.boot && stopRequests[0].turn === pis[1].row.turn && await useOld.isVisible() && await peer.locator('textarea').inputValue() === 'original draft' && await peer.locator('.write .main').isDisabled());
    pis[1].put({ state: 'idle' });
    await t.until('old Stop disappears when work ends', async () => !await peer.getByRole('button', { name: 'Stop current response' }).count());
    await useOld.click();
    await board.click(); await cards.nth(1).locator('.tools button').last().click();
    await t.until('only explicit adoption enables adding to the previous draft', async () => {
      const text = await peer.locator('.write textarea').inputValue();
      return text.startsWith('original draft') && text.includes('Review CSS');
    });
    await grid.locator('.split-tabs button').nth(5).click(); await board.click();
    const jump = page.locator('#desk .board-current');
    await jump.click();
    await t.until('current chat points to the sixth card without opening a keyboard', () => cards.last().evaluate(el => {
      const focus = el.querySelector('button[aria-current]');
      return focus === document.activeElement && focus.getBoundingClientRect().bottom <= innerHeight;
    }));
    await scope(5).fill('docs/web.md'); await page.setViewportSize({ width: 320, height: 232 });
    await t.until('short viewport keeps the actual field and close control visible', () => scope(5).evaluate(field => {
      const room = field.closest('dialog'), title = room.querySelector('.desk-title').getBoundingClientRect();
      const box = field.getBoundingClientRect();
      return field === document.activeElement && box.top >= title.bottom && box.bottom <= innerHeight && title.top >= 0 && room.scrollWidth <= room.clientWidth;
    }));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'board-keyboard.png') });
    await page.keyboard.press('Escape');
    await t.until('closing board keeps the same active conversation', async () => !await jump.count() && await grid.locator('[data-session=s-twin-5] .talk').isVisible());
    ok('planning does not send', pis.every(pi => !pi.got.length));
    return [home, f];
  },

  /// What is known of a fetched file goes on in the next line, in both languages and for a long machine name.
  async cameNarrow(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const real = await t.api(`/runs/${ids.long}`);
    let machine = "gpu-cluster-1";
    await page.route(`**/api/v1/runs/${ids.long}`, (r) => r.fulfill({ json: { ...real, run: { ...real.run, action: "remote", remote: { machine } } } }));
    await page.route(`**/api/v1/runs/${ids.long}/files`, (r) => r.fulfill({ json: { machine, collected: "partial", directory: "/kept", later_runs: [],
      files: ["checksum", "size", "remote_only", "failed"].map((level, n) => ({ from: `out_${n}.csv`, size: 1000, level, collected_at: null, provisional: n > 1 })) } }));
    for (const lang of ["en", "ko"]) for (const name of ["gpu-cluster-1", LONG]) {
      machine = name;
      await page.evaluate((to) => localStorage.setItem("oms-appearance", JSON.stringify({ lang: to })), lang);
      await page.reload(); await t.go(`#/run/${ids.long}/files`);
      for (const width of [320, 390, 768]) {
        await page.setViewportSize({ width, height: 700 });
        await t.until(`the files fit ${width} in ${lang}, ${name.slice(0, 9)}`, async () => await page.locator(".came tbody tr").count() === 4 && await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll(".came .state")].every((e) => e.getBoundingClientRect().right <= innerWidth)), 2500);
        ok(`five tabs stand in one line at ${width} in ${lang}`, await page.locator(".tabs a").evaluateAll((all) => all.length === 5 && new Set(all.map((e) => e.offsetTop)).size === 1 && all.every((e) => e.offsetHeight < 50)));
      }
    }
    return [home, f];
  },

  /// One more event of a run draws one more row: the others are left alone. Each run shows its own.
  async sameActivity(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const runs = [ids.long, ids.patch], seq = { [ids.long]: 150, [ids.patch]: 150 };
    let asked = 0;
    for (const id of runs) {
      const real = await t.api(`/runs/${id}`);
      await page.route(`**/api/v1/runs/${id}`, (r) => r.fulfill({ json: { ...real, now: real.now + ++asked, run: { ...real.run, status: "running", finished_at: null, seq: seq[id] } } }));
      await page.route(`**/api/v1/runs/${id}/events?*`, (r) => {
        const after = Number(new URL(r.request().url()).searchParams.get("after"));
        return r.fulfill({ json: { events: Array.from({ length: Math.max(0, seq[id] - after) }, (_, n) => ({ seq: after + n + 1, at: real.now - 9000 + after + n, kind: "activity", text: `step ${after + n + 1} of ${id}` })) } });
      });
    }
    const rows = page.locator("#main .log li");
    const own = async (id, n) => await rows.count() === n && (await rows.allInnerTexts()).every((text, k) => text.endsWith(`step ${n - k} of ${id}`));
    await t.go(`#/run/${runs[0]}/activity`);
    await t.until("the events of a run", () => own(runs[0], 150));
    await page.evaluate(() => {
      const create = document.createElement.bind(document);
      window.made = 0;
      document.createElement = (...a) => { if (a[0] === "time") window.made++; return create(...a); };
    });
    for (let n = 151; n < 154; n++) {
      seq[runs[0]] = n;
      await page.evaluate(async (id) => (await import("/api.js")).refresh(`/runs/${id}`), runs[0]);
      await t.until(`event ${n} stands above the others`, () => own(runs[0], n));
    }
    await sleep(300);
    const made = await page.evaluate(() => { delete document.createElement; return window.made; });
    ok("three events do not draw the others again", made < 60, `${made}`);
    for (const [id, n] of [[runs[1], 150], [runs[0], 153], [runs[1], 150]]) {
      await t.go(`#/run/${id}/activity`);
      await t.until(`another run shows its own events, ${n}`, () => own(id, n));
    }
    await page.goBack();
    await t.until("and Back those of the one before", () => own(runs[0], 153));
    await t.go(`#/run/${runs[0]}`); await t.go(`#/run/${runs[0]}/activity`);
    await t.until("they are back after another tab", () => own(runs[0], 153), 3000);
    return [home, f];
  },
  /// A report that did not change is not built again with each event; one that did is.
  async sameReport(browser) {
    const { home, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const real = await t.api(`/runs/${ids.long}`);
    let asked = 0, text = Array.from({ length: 200 }, (_, n) => `## Part ${n}\n\nSome **words** and \`code\`.\n`).join("\n");
    await page.route(`**/api/v1/runs/${ids.long}`, (r) => r.fulfill({ json: { ...real, now: real.now + ++asked, report: text, run: { ...real.run, name: text.length > 9000 ? "First" : "Second" } } }));
    await t.go("#/projects"); await t.go(`#/run/${ids.long}`);
    const report = page.locator("#main .one .report").first();
    await t.until("the report is there", async () => (await report.innerText()).includes("Part 199"));
    const made = async () => {
      const now = asked;
      await page.evaluate(async (path) => {
        const create = document.createElement.bind(document);
        window.made = 0;
        document.createElement = (...a) => { if (a[0] === "code") window.made++; return create(...a); };
        (await import("/api.js")).refresh(path);
      }, `/runs/${ids.long}`);
      await t.until("the run was read again", async () => asked > now);
      await sleep(400);
      return page.evaluate(() => { delete document.createElement; return window.made; });
    };
    const look = () => report.evaluate((e) => [e.className, e.querySelectorAll("h2, h3, h4, h5").length, e.querySelectorAll("code").length].join(" "));
    const before = await look(), n = await made();
    ok("a refresh does not build the same report again", n < 100, `${n}`);
    ok("and leaves it as it was", await look() === before && before.startsWith("report 200"), `${before} / ${await look()}`);
    await t.go(`#/run/${ids.long}/output`); await t.go(`#/run/${ids.long}`);
    await t.until("it is back after another tab", async () => (await report.innerText()).includes("Part 199") && await look() === before);
    text = "## Another\n\nIt was written again.";
    await made();
    const other = ids.asked, its = await t.api(`/runs/${other}`);
    await page.route(`**/api/v1/runs/${other}`, (r) => r.fulfill({ json: { ...its, report: "Of another run." } }));
    await t.go(`#/run/${other}`);
    await t.until("another run shows its own", async () => (await report.innerText()).includes("Of another run."));
    await page.goBack();
    await t.until("a new report takes its place", async () => (await report.innerText()).includes("written again") && !(await report.innerText()).includes("Part 1") && await page.locator("#main .one .report").count() === 1);
    return [home, f];
  },

  async cliinput(browser) {
    const {home, f, t, pi, project} = await talking(browser, { terminal:true });
    const {page} = t;
    await page.setViewportSize({width:1440,height:880});
    await page.evaluate(() => { window.SpeechRecognition = class {
      start() { window.testMic = this; }
      say(transcript, isFinal) { this.onresult({results:[Object.assign([{ transcript }], {isFinal})]}); }
      stop() { this.onend(); } abort() {}
    }; });
    const requests = [];
    page.on('request', r => { if (r.url().endsWith('/direct')) requests.push(r.postDataJSON().action); });
    await page.locator('.projs .here .proj-link').first().hover();
    await page.locator('.projs .here .proj-add').first().click({ timeout:5000 });
    const tty = [], pane = 'b'.repeat(32); let seq = 0;
    await page.route('**/projects/*/terminal', route => {
      const data = route.request().postDataJSON(); tty.push(data);
      if (['type','paste'].includes(data.action)) seq++;
      return route.fulfill({json:{result:'ok',program:'claude',pane,seq,screen:'Claude Code · Working',cols:80,rows:24,x:1,y:1,cursor:true}});
    });
    await page.locator('dialog[open]').getByText('Claude Code',{exact:true}).click();
    const card = page.locator('.web-cli [data-cli=claude]'), input = card.locator('.write textarea');
    await input.fill('Review');
    const mic = card.locator('.mic'); await mic.click();
    await page.evaluate(() => testMic.say('my',false));
    ok('voice interim stays local', await input.inputValue()==='Review my' && !requests.length);
    await page.evaluate(() => testMic.say('my attachments',true)); await mic.click();
    ok('one final in the shared composer', await input.inputValue()==='Review my attachments');
    await input.evaluate(el => {
      const dt = new DataTransfer(); dt.items.add(new File(['review data'],'review.md',{type:'text/markdown'}));
      el.dispatchEvent(new ClipboardEvent('paste',{clipboardData:dt, bubbles:true,cancelable:true}));
    });
    await card.locator('.added figcaption').waitFor();
    const png = await page.screenshot({clip:{x:0,y:0,width:32,height:32}});
    await card.locator('input[type=file]').setInputFiles({name:'sample.png',mimeType:'image/png',buffer:png});
    await card.locator('.added img').waitFor();
    ok('attachments do not start a model', !requests.length && !pi.got.length);
    await page.locator(`.projs a[href="#/project/${project}"]`).first().click(); await t.go(`#/chat/${project}/claude`);
    await card.locator('.added img').waitFor();
    ok('voice and two references survive navigation', await input.inputValue()==='Review my attachments' && await card.locator('figure').count()===2);
    if (opt.out) await page.screenshot({path:join(opt.out, 'cli-web.png')});
    ok('navigation never opens Claude or sends a draft', !tty.length);
    await card.locator('.cli-input .main').click();
    await t.until('one submission launches a checked CLI run',async () => requests.includes('start'));
    await card.locator('.cli-question').waitFor({timeout:6000});
    ok('the message and both attachments belong to the web chat', (await card.locator('.cli-question').innerText()).includes('Review my attachments') && (await card.locator('.cli-question details').textContent()).includes('review.md'));
    ok('only the subscription path was used',requests.join(',')==='preview,start' && !tty.length && !pi.got.length);
    await page.setViewportSize({width:390,height:800});
    for (const provider of ['codex','agy','claude']) {
      await t.go(`#/chat/${project}/${provider}`);
      const chat = page.locator(`.web-cli [data-cli=${provider}]`);
      await chat.locator('.write textarea').waitFor({timeout:5000}); await chat.locator('.mic').waitFor({timeout:5000});
      ok(`${provider} has a phone composer instead of a terminal`, !await chat.locator('.xterm,.app-keys').count() && !tty.length && await chat.locator('.mic').count()===1 && await chat.evaluate(el => el.querySelector('.cli-head').scrollWidth <= el.querySelector('.cli-head').clientWidth+1));
    }
    return [home,f];
  },
  async sessionBar(browser) {
    const { home, f, t, project } = await talking(browser, {terminal:true});
    const {page} = t;
    await t.go(`#/project/${project}`);
    const bar = page.locator('.title:has(> .session-actions)');
    for (const lang of ['en','ko']) {
      if (lang === 'ko') {
        await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({lang:'ko'})));
        await page.reload();
      }
      await bar.locator('button').nth(3).waitFor({timeout:5000});
      for (const width of [1280, 720, 390, 320]) {
        await page.setViewportSize({width,height:800});
        ok(`session actions stay beside the heading at ${width} (${lang})`, await bar.evaluate(el => {
          const title = el.querySelector('h2').getBoundingClientRect();
          return el.scrollWidth <= el.clientWidth + 1 && [...el.querySelectorAll('button')].every(b => {
            const r = b.getBoundingClientRect();
            return b.title && b.getAttribute('aria-label') === b.title && r.left > title.right && r.top < title.bottom && r.bottom > title.top && r.right <= innerWidth;
          });
        }));
        if (opt.out && lang === 'ko') await bar.locator('..').screenshot({path:join(opt.out,`session-${width}.png`)});
      }
    }
    return [home, f];
  },
  async clidesk(browser) {
    const { home, f, t, pi, project } = await talking(browser, {terminal:true});
    const {page} = t;
    const draft = page.locator('.talk .write textarea').first(); await draft.fill('Keep my text');
    await page.locator('.open-split:visible').first().click();
    await page.locator('[data-pane=project-board]').click();
    const board = page.locator('dialog[open]');
    await board.locator('textarea').fill('parser ready'); await board.locator('select').selectOption('codex');
    await board.getByRole('button',{name:'Post',exact:true}).click();
    await board.locator('.peer-feed article').waitFor(); await page.keyboard.press('Escape');
    await page.locator('.open-split:visible').first().click(); await page.locator('[data-pane=codex]').click();
    const card = page.locator('[data-cli=codex]'), task = card.locator('textarea');
    await task.fill('Review this'); await card.locator('[aria-label="Project board"]').click();
    await board.getByText('Add to draft',{exact:true}).click();
    ok('project handoff appends without sending', (await task.inputValue()).includes('Review this\n\nProject note') && (await task.inputValue()).endsWith('parser ready') && await draft.inputValue() === 'Keep my text' && !pi.got.length);
    const large = '한'.repeat(80000); await task.fill(large);
    ok('a pasted prompt is not truncated at the old character limit', await task.inputValue() === large);
    await task.fill('Keep the split draft');
    const leaves = () => page.evaluate(() => dispatchEvent(new Event('beforeunload', { cancelable: true })));
    await page.locator(`.projs a[href="#/project/${project}"]`).first().click(); await t.go('#/session/s-open'); await card.waitFor();
    ok('a draft is there after another page, and the browser asks before it goes with the page', await task.inputValue() === 'Keep the split draft' && !await leaves() && !pi.got.length);
    await task.fill(''); ok('with nothing written it does not ask', await leaves());
    return [home, f];
  },
  async clicards(browser) {
    const { home, f, t, pi, project } = await talking(browser, { terminal: true });
    const { page } = t, calls = [];
    await page.setViewportSize({width:1536,height:900});
    await page.route('**/projects/*/direct', route => {
      const body = route.request().postDataJSON();
      if (body.action === 'models') return route.fulfill({json:{provider:body.provider,models:[{id:'test-model',version:'9.7',efforts:body.provider === 'claude' ? ['high','xhigh','ultracode'] : ['high'],context:32000}]}});
      calls.push(body);
      return route.fulfill({ json:body.action === 'preview' ? {provider:body.provider,model:body.previous ? 'unexpected-model' : 'test-model',effort:'high',ticket:'single-use',reasons:[]}
        : {result:'accepted',run:'rcli1'} });
    });
    let finished = false, applied = false, longReply = false;
    await page.route('**/runs/rcli1/events?*', route => route.fulfill({json:{events:['working','thinking','Reviewing parser','→ agent#1/Agent Explore','→ agent#1/Read src/lib.rs','→ command npm test '+ 'long-argument '.repeat(28),'thinking'].map((text,i) => ({kind:'activity',seq:i+1,text}))}}));
    let waitingFor = '';
    await page.route('**/runs/rcli1', route => route.fulfill({json:{project_id:project, report:'A **clear** recommendation.' + (longReply ? '\n\nLong reply.'.repeat(180) : ''),
      run:{id:'rcli1', created_at:1700000000, seq:7, continues:'rparent', activity:waitingFor || 'thinking', session:`web-chat-${project}-codex-${calls[0].chat}`, provider:'codex', mode:'write', patch:true, applied_at:applied ? 500 : null, model:'test-model', task:'Review the parser', status:finished ? 'succeeded' : waitingFor ? 'waiting' : 'running'}}}));
    const add = async name => {
      await page.locator('.open-split:visible, .split-add:visible').first().click(); await page.locator(`.split-choices [data-pane=${name}]`).click();
      const card = page.locator(`[data-cli=${name}]`); await card.waitFor(); return card;
    };
    const draft = page.locator('.talk .write textarea').first(); await draft.fill('Keep this Pi draft');
    const codex = await add('codex'), task = codex.locator('textarea');
    await task.fill('/');
    ok('Codex command reference is not the Claude list', await codex.locator('.commands b:text-is("/worktree")').count()===1 && !await codex.locator('.commands b:text-is("/claude-api")').count());
    await task.fill('/mod'); await task.press('ArrowDown'); await task.press('Enter');
    await page.locator('.cli-picker').waitFor({timeout:3000}); await page.keyboard.press('Escape');
    await task.fill('Review the parser'); await codex.locator('.cli-model').click();
    await page.locator('.cli-picker [data-model="test-model"]').click();
    await page.locator('.cli-efforts button:text-is("high")').click();
    await page.locator('.cli-picker .tools button').last().click();
    ok('the model release stays in the header', await codex.locator('.model-name').textContent()==='test-model 9.7');
    ok('selecting a model preserves text without a preview', await task.inputValue() === 'Review the parser' && !calls.length);
    await task.press('Enter');
    await t.until('Enter starts the checked request', async () => calls.length >= 2);
    ok('preview includes explicit model and effort', calls[0].model === 'test-model' && calls[0].effort === 'high');
    ok('Enter sends once without a second button or a stray boolean', calls.length === 2 && calls[0].action === 'preview' && calls[0].write && calls[0].provider === 'codex' && calls[1].action==='start' && !pi.got.length && !await codex.locator('.cli-state button.main').count() && !(await codex.innerText()).includes('false'));
    await codex.locator('.cli-activity button').waitFor({timeout:5000});
    ok('the current command and count are visible together', (await codex.locator('.args').innerText()).includes('npm test') && (await codex.locator('.did').innerText()).startsWith('Ran 1 command, read 1 file'));
    ok('phase appears only in the live header', (await codex.locator('.cli-phase').innerText()).includes('thinking') && !(await codex.locator('.cli-log').innerText()).includes('thinking'));
    await codex.locator('.write .main.stop').waitFor({ timeout:3000 });
    ok('CLI receipt is on the time row',await codex.locator('.cli-question .who').evaluate(el => {
      const time = el.querySelector('time').getBoundingClientRect(), status = el.querySelector('.delivery-status');
      const r = status.getBoundingClientRect();
      return status.textContent === 'Working' && r.left >= time.right && r.top < time.bottom && r.bottom > time.top;
    }));
    ok('active CLI uses the same single stop and command layout', await codex.evaluate(card => {
      const summary = card.querySelector('.cli-activity button'), line = card.querySelector('.args .does');
      return line && line.getBoundingClientRect().top >= summary.getBoundingClientRect().bottom - 1 &&
        card.querySelector('.model-name').clientWidth > 30 && !card.querySelector('.assistant button:not(.call-text > .message-action)') &&
        !card.querySelector('.assistant details[open], .assistant > button') &&
        card.querySelector('.write textarea').placeholder === 'Ask a question';
    }));
    if (opt.out) await codex.screenshot({path:join(opt.out,'active-card.png')});
    await task.fill('Check again'); await task.press('Enter'); await codex.locator('.cli-state .bad').waitFor({timeout:5000});
    ok('working follow-up is bound to the receipt; model mismatch preserves text', calls.length===3 && calls[2].previous==='rcli1' && calls[2].after_success && await task.inputValue()==='Check again');
    ok('a follow-up replaces Stop with Queue', !await codex.locator('.main.stop').count());
    const receipt = codex.locator('.cli-question .delivery-status');
    for (waitingFor of ['waiting for rparent','waiting: all places for codex are taken']) {
      f.tell('run', {id:'rcli1',project_id:project});
      await t.until('receipt distinguishes dependency from account capacity',async()=>await receipt.textContent() === (waitingFor.startsWith('waiting for') ? 'Waiting for previous success' : 'waiting'));
    }
    waitingFor = '';
    finished = true;
    f.tell('run', {id:'rcli1',project_id:project});
    await codex.locator('.report strong').waitFor({timeout:3000});
    await codex.locator('.cli-activity button').click();
    const steps = codex.locator('.entries > .step:visible');
    ok('expanded CLI steps share Pi markup and show the newest command once',await steps.count()===4 && await steps.locator('.call.does > summary .icon, p.call.does > .icon').count()===4 && await steps.locator('b').allTextContents().then(names => names.join('|')==='Notice|Subagent 1|Subagent 1 · Read|Run'));
    ok('no success or stale phase labels after the answer', !await receipt.textContent() && !/working|thinking|succeeded/.test(await codex.locator('.cli-log').innerText()) && await codex.locator('.change-link > span').innerText()==='Review unapplied changes' && await codex.locator('.change-link small').innerText()==='No OMS verification');
    const command = steps.last().locator('summary');
    ok('one-line command with a full disclosure',await command.locator('.what').evaluate(e => getComputedStyle(e).whiteSpace==='nowrap' && e.scrollWidth > e.clientWidth));
    await command.click();
    ok('structured tool rows, Markdown and review link', (await steps.last().locator('.call-text pre').innerText()).includes('npm test '+ 'long-argument '.repeat(26)) && await codex.locator('.cli-changes').getAttribute('href')==='#/run/rcli1/changes');
    await codex.locator('.cli-activity button').click();
    ok('folding keeps the same latest disclosure and places metadata below the reply',await steps.count()===1 && await steps.locator('details[open]').count()===1 && await codex.locator('.report ~ .reply-meta a').count()===1);
    applied = true;
    f.tell('run',{id:'rcli1',project_id:project});
    await codex.locator('.change-link > span:text-is("View changes")').waitFor({timeout:3000});
    ok('applying changes updates the receipt without losing the open command',await steps.locator('details[open]').count()===1 && calls.length===3);
    await command.click();
    await codex.locator('.cli-activity button').click();
    if (opt.out) await codex.screenshot({path:join(opt.out,'expanded-card.png')});
    const claude = await add('claude'); await claude.locator('textarea').fill('Another draft');
    ok('independent composers', await task.inputValue()==='Check again' && await draft.inputValue()==='Keep this Pi draft' && !pi.got.length);
    if (opt.out) await page.screenshot({path:join(opt.out,'cli-cards.png')});
    longReply = true;
    await page.reload(); await codex.locator('.report strong').waitFor({timeout:6000});
    const log = codex.locator('.cli-log');
    const atEnd = () => log.evaluate(el => el.scrollHeight > el.clientHeight + 500 && el.scrollHeight - el.scrollTop - el.clientHeight < 3);
    await t.until('restored CLI lands at the end of a long answer',atEnd);
    await log.evaluate(el => el.scrollTop = 75);
    await page.waitForFunction(() => document.querySelector('[data-cli=codex] .cli-log')?.scrollTop === 75, null,{timeout:2500});
    await page.setViewportSize({width:1530,height:800});
    ok('reading older content is not pulled to the end on resize',!await atEnd());
    ok('reload only reads receipts',calls.length===3 && !await page.locator('.xterm').count());
    return [home,f];
  },
  async reloadPlace(browser) {
    const { home, one, ids } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const project = (await t.api("/projects")).projects.find((p) => p.root === one).id;
    await page.setViewportSize({ width: 390, height: 600 });
    const most = () => page.evaluate(() => document.documentElement.scrollHeight - innerHeight), y = () => page.evaluate(() => scrollY);
    for (const [name, hash] of [["overview", "#/"], ["project", `#/project/${project}`], ["patch", `#/run/${ids.patch}/changes`]]) {
      await t.go(hash);
      await t.until(`${name} is long`, async () => await most() > 150);
      await sleep(300);
      const want = Math.min(300, await most() - 40);
      await page.evaluate((to) => scrollTo(0, to), want);
      await t.until(`${name}: the place is noted`, async () => page.evaluate((to) => history.state?.y === to, want));
      // The data comes late, and not all at once.
      let n = 0;
      await page.route("**/api/v1/**", async (r) => { if (r.request().method() === "GET" && !r.request().url().includes("/stream")) await sleep(120 + 90 * (n++ % 4)); await r.fallback().catch(() => {}); });
      await page.reload();
      await t.until(`${name} is back where it was read`, async () => Math.abs(await y() - want) < 3, 6000);
      await sleep(900);
      ok(`${name} stays there`, Math.abs(await y() - want) < 3, `${want} ${await y()}`);
      await page.reload(); await page.waitForSelector("#main h1");
      await page.mouse.move(200, 300); await page.mouse.wheel(0, 20); await sleep(1500);
      ok(`${name}: who moves is not pulled back`, Math.abs(await y() - want) > 3, `${want} ${await y()}`);
      await page.unroute("**/api/v1/**");
    }
    // The output of a run opens at its end, but not for somebody who came back to a place in it.
    const long = Array.from({ length: 400 }, (_, i) => `line ${i}`).join("\n");
    await page.route("**/runs/*/output*", async (r) => { await sleep(700); await r.fulfill({ json: { next: long.length, text: long } }).catch(() => {}); });
    await t.go(`#/run/${ids.patch}/output`);
    await t.until("the output is long", async () => await most() > 800);
    await page.evaluate(() => scrollTo(0, 300)); await t.until("its place is noted", async () => page.evaluate(() => history.state?.y === 300));
    await page.reload(); await page.waitForSelector("#main h1"); await page.keyboard.press("Shift");
    await t.until("the output is there again", async () => await most() > 800); await sleep(300);
    ok("who moves while it loads is not taken to its end", await y() < 400, `${await y()} of ${await most()}`);
    return [home, f];
  },

  async lostLine(browser) {
    const { home, f, t } = await talking(browser); const { page } = t;
    const box = page.locator(".write textarea").first();
    await box.fill("half a thought"); t.quiet = true;
    await page.context().setOffline(true);
    await t.until("a lost connection is told in a chat", async () => (await t.main()).includes("No connection for"), 20_000);
    // What of the line, the header and the field is under something else, or cut.
    for (const [width, height, big] of [[1280, 740], [1000, 740], [390, 740], [320, 600], [390, 740, true]]) {
      await page.setViewportSize({ width, height }); await page.evaluate((big) => { document.documentElement.style.fontSize = big ? "140%" : ""; }, big); await sleep(200);
      const got = await page.evaluate(() => { scrollTo(0, 1e6); const line = document.querySelector("main > [data-key=lost]");
        const under = [...document.querySelectorAll("main > [data-key=lost] button, main > [data-key=lost] span, .talk > .top button, .write textarea")].filter((e) => { const r = e.getBoundingClientRect(); return e.offsetWidth && !e.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)); }).map((e) => e.ariaLabel || e.textContent);
        if (line.scrollHeight > line.clientHeight + 1) under.push(`cut ${line.scrollHeight} of ${line.clientHeight}`);
        return under.join() || (scrollY > 0 && document.documentElement.scrollWidth <= innerWidth ? "nothing" : "no place"); });
      ok(`it is in sight and hides nothing at ${width}${big ? " with large text" : ""}`, got === "nothing", got);
      if (opt.out) await page.screenshot({ path: join(opt.out, `lost-${width}${big ? "-big" : ""}.png`) });
    }
    await page.context().setOffline(false);
    await t.until("and it goes by itself", async () => !(await t.main()).includes("No connection for"), 40_000);
    t.quiet = false;
    return [home, f];
  },
  /// The login can run out while a file is edited. The text that is not saved stays, to be copied.
  async endedEdit(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true, together: true });
    const { page } = t, dialog = page.locator('#desk'), area = dialog.locator('textarea');
    const choose = (name) => dialog.getByRole('button', { name, exact: true }).first().click();
    const open = async () => {
      await page.locator('.talk .down').click();
      await page.locator('#about').getByRole('button', { name: 'Conversation tools', exact: true }).click();
      await choose('Project files');
      await choose('a.txt');
      await area.waitFor();
    };
    for (const edited of [true, false]) {
      await open();
      if (edited) await area.fill('my edit');
      const cookies = await t.context.cookies();
      t.quiet = true; // the browser writes each 401 down
      await t.context.clearCookies();
      pi.touch();
      await t.until('the login is over', async () => await page.locator('#code').count() === 1);
      if (edited) {
        ok('the edit stays when the login ends', await dialog.isVisible() && await area.inputValue() === 'my edit');
        ok('and it is said why', (await dialog.innerText()).includes('The login ended.'));
        await page.evaluate((code) => { location.hash = `login=${code}`; }, home.code('--control', '--terminal'));
        await t.until('a login link in the same tab works', async () => await page.locator('#code').count() === 0 && page.url().endsWith('#/') && (await t.text()).includes('Overview'));
        ok('and leaves the edit too', await dialog.isVisible() && await area.inputValue() === 'my edit');
        page.once('dialog', (d) => d.accept());
        await choose('Close');
      }
      ok('the page is free', !await dialog.isVisible() && (edited || await page.locator('#code').isVisible()));
      if (!edited) await t.context.addCookies(cookies);
      await t.go('#/session/s-open'); await page.reload();
      await page.locator('.talk .down').waitFor();
      t.quiet = false;
    }
    return [home, f];
  },

  /// Somebody reads a long list, and what stands above is dealt with elsewhere: the row in sight stays in its place.
  async goneAbove(browser) {
    const { home } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    const box = await t.api("/inbox");
    let gone = 0;
    await page.route((u) => u.pathname === "/api/v1/inbox", (r) => r.fulfill({ json: { ...box, total: 60, items: Array.from({ length: 60 }, (_, k) =>
      ({ ...box.items[0], kind: "patch_review", run: `many${k}`, task: `Task ${k}` })).slice(gone) } }));
    await t.go("#/inbox");
    await page.reload();
    const row = page.locator('#main a.row[href*="many30"]');
    await row.waitFor();
    await page.evaluate(() => {
      scrollTo(0, 1200);
      window.moved = 0;
      new MutationObserver((all) => { for (const m of all) window.moved += [...m.addedNodes].filter((n) => n.matches?.("a.row")).length; }).observe(document.getElementById("main"), { childList: true, subtree: true });
    });
    await sleep(300);
    const top = () => row.evaluate((e) => Math.round(e.getBoundingClientRect().top)), before = await top();
    gone = 3;
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await t.until("the three are gone", async () => await page.locator("#main a.row").count() === 57);
    await sleep(200);
    ok("no row that stays is moved in the page", await page.evaluate(() => window.moved) === 0, await page.evaluate(() => window.moved));
    // Safari does not hold the place by itself.
    if (opt.browser !== "webkit") ok("the row in sight is where it was", Math.abs(await top() - before) < 3, `${before} ${await top()}`);
    return [home, f];
  },

  /// The parts of a page come one after the other: what is there already does not move then.
  async steady(browser) {
    const { home } = seeded(), code = await home.up();
    const f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t;
    await page.setViewportSize({ width: 390, height: 780 });
    await page.addInitScript(() => {
      window.moved = 0;
      new PerformanceObserver((l) => { for (const e of l.getEntries()) if (!e.hadRecentInput) window.moved += e.value; }).observe({ type: "layout-shift", buffered: true });
    });
    await page.route("**/api/v1/**", async (r) => { if (r.request().method() === "GET" && !r.request().url().includes("/stream")) await sleep(60); await r.fallback().catch(() => {}); });
    for (const hash of ["#/", "#/usage"]) {
      await t.go(hash);
      await sleep(900);
      await page.reload();
      await page.waitForSelector("#main h1");
      await sleep(1500);
      const moved = await page.evaluate(() => window.moved);
      ok(`${hash} stands still while it loads again`, moved < 0.1, moved.toFixed(3));
      ok(`${hash} holds no room when all is there`, await page.evaluate(() => !document.querySelector("#main section[style]")));
    }
    return [home, f];
  },

  /// On a phone the pinned code stands below the chat: it is seen when it is pinned, and stays while an answer grows.
  async pinnedCode(browser) {
    const { home, f, one, t, pi } = await talking(browser, { terminal: true, together: true });
    const { page } = t, dialog = page.locator("#desk");
    const choose = (name) => dialog.getByRole("button", { name, exact: true }).first().click();
    writeFileSync(join(one, "a.txt"), "one line of code\n".repeat(200));
    for (let i = 0; i < 12; i++) pi.say("assistant", `Answer ${i}. ${"Some words of an answer. ".repeat(12)}`);
    await t.says("Answer 11.");
    await page.setViewportSize({ width: 390, height: 780 });
    await page.evaluate(() => scrollTo(0, 400));
    await sleep(300);
    await page.locator(".talk .down").click();
    await page.locator("#about").getByRole("button", { name: "Conversation tools", exact: true }).click();
    await choose("Project files");
    await choose("a.txt");
    await choose("Pin beside chat");
    const dock = page.locator(".code-dock"), top = () => dock.evaluate((e) => Math.round(e.getBoundingClientRect().top));
    await dock.waitFor();
    await sleep(300);
    ok("the code is in sight when it is pinned", await top() < 780, await top());
    await page.evaluate(() => { scrollTo(0, document.documentElement.scrollHeight - innerHeight - 40); });
    await sleep(300);
    const before = await top();
    ok("the code is read above the end of the page", before > 60 && before < 300 && await page.evaluate(() => document.documentElement.scrollHeight - innerHeight - scrollY) > 20, before);
    pi.say("assistant", `One more answer. ${"Words. ".repeat(60)}`);
    await t.says("One more answer.");
    await sleep(300);
    ok("and stays where it is read when an answer comes", Math.abs(await top() - before) < 3, `${before} ${await top()}`);
    const ends = () => page.evaluate(() => { const box = document.querySelector(".write").getBoundingClientRect(), code = document.querySelector(".code-dock").getBoundingClientRect(); return [box.top > 300 && box.bottom <= innerHeight, Math.round(code.top - innerHeight)].join(); });
    await page.locator(".newest").click();
    await t.until("the newest of the chat is above the code, with the draft", async () => /^true,-?[01]$/.test(await ends()), 3000);
    pi.say("assistant", `A followed answer. ${"Words. ".repeat(60)}`);
    await t.says("A followed answer.");
    await sleep(600);
    const [seen, past] = (await ends()).split(","); // up to 60 px of the code may be in sight
    ok("and a chat that is followed stays there", seen === "true" && past > -60 && past < 2, `${seen} ${past}`);
    await page.evaluate(() => {
      document.documentElement.style.overflowAnchor = "none"; // as in WebKit
      for (const _ of "ab") { const e = document.createElement("div"); e.className = "filler"; e.style.height = "45px"; document.querySelector(".entries").after(e); }
    });
    for (const _ of "abc") { await page.evaluate(() => dispatchEvent(new Event("resize"))); await sleep(150); await page.evaluate(() => document.querySelector(".filler")?.remove()); }
    await page.evaluate(() => dispatchEvent(new Event("resize")));
    await sleep(300);
    ok("nor does a chat that gets shorter twice stop being followed", await page.locator(".newest").count() === 0 && /^true,-?[01]$/.test(await ends()), await ends());
    await page.evaluate(() => { document.documentElement.style.overflowAnchor = ""; });
    await page.setViewportSize({ width: 1440, height: 900 });
    await sleep(400); // what moves the page at once after that is the browser
    await page.evaluate(() => scrollTo(0, 400));
    await sleep(300);
    const row = () => page.evaluate(() => { const e = [...document.querySelectorAll(".talk [data-entry], .talk article, .talk .said")].find((n) => n.getBoundingClientRect().bottom > 120); return e && Math.round(e.getBoundingClientRect().top); });
    const was = [await page.evaluate(() => scrollY), await row()];
    pi.say("assistant", "The last answer.");
    await t.says("The last answer.");
    await sleep(300);
    ok("beside a chat it does not move the chat", [await page.evaluate(() => scrollY), await row()].join() === was.join(), was.join());
    return [home, f];
  },

  /// A table of measurements is often longer than what a page can draw at once.
  async bigCsv(browser) {
    opt.socket = true; // the server looks for the file
    const { home, f, one, t, pi } = await talking(browser, { terminal: true });
    const { page } = t;
    mkdirSync(join(one, "artifacts"), { mode: 0o700 });
    writeFileSync(join(one, "artifacts", "runs.csv"), `step,loss,a,b,c,d\n${Array.from({ length: 5000 }, (_, i) => `${i},${5000 - i},1,2,3,4`).join("\n")}\n`, { mode: 0o600 });
    pi.say("assistant", "**artifacts/runs.csv**에 저장했습니다. artifacts/runs.csv를 여세요.");
    await t.until("a file named in Korean words, without a link, is offered once", async () => await page.locator(".entries button.preview").count() === 1, 3000);
    pi.say("assistant", "[Runs](artifacts/runs.csv)");
    await t.until("and a link to it", async () => await page.locator(".entries button.preview").count() === 2, 3000);
    await page.locator(".entries button.preview").last().click();
    const table = page.locator(".report-content.csv"), rows = table.locator("tbody tr"), says = () => table.locator("output").innerText();
    await rows.first().waitFor({ timeout: 5000 });
    ok("a long table opens with its first rows, and says how many there are", await rows.count() === 500 && (await says()).startsWith("5000/5000 rows"), `${await rows.count()} ${await says()}`);
    const more = table.getByRole("button", { name: /^Show more rows/ });
    await more.click();
    ok("more are drawn when asked for", await rows.count() === 1000 && (await more.innerText()).includes("4000 left"));
    await table.getByLabel("Filter rows").fill("4999");
    ok("the filter looks at every row", await rows.count() === 2 && (await says()).startsWith("2/5000") && !await more.isVisible());
    await table.getByLabel("Filter rows").fill("");
    await table.locator("th button").nth(1).click();
    ok("and so does the order", (await rows.first().innerText()).startsWith("4999"));
    await table.getByLabel("Plot column").selectOption({ index: 2 });
    ok("the numbers are of all rows, and the plot says what it leaves out", (await says()).includes("min 1 · mean 2500.5 · max 5000 · the plot has 1 of 2 rows") && await table.locator("circle").count() === 2500, await says());
    const first = await page.evaluate(async () => (await import("/report.js")).report("csv", `A title\n${"1,2,3,4,5,6\n".repeat(4000)}`).querySelectorAll("tbody tr").length);
    ok("a title above the table does not draw more at once", first === 500, String(first));
    return [home, f];
  },

  /// A picture that could not be loaded says so, and comes when the connection is back.
  async pictureBack(browser) {
    opt.socket = true; // the server looks for the file
    const { home, f, one, t, pi } = await talking(browser);
    const { page } = t;
    writeFileSync(join(one, "one.png"), Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64"));
    await page.setViewportSize({ width: 390, height: 780 });
    t.quiet = true; // the browser writes each failed request down
    const cut = { pictures: true, all: false };
    await page.route("**/api/v1/**", (r) => cut.all || (cut.pictures && r.request().url().includes("/shown/")) ? r.abort() : r.fallback());
    pi.say("assistant", "Here is `one.png`.");
    const small = page.locator(".entries a[data-picture] img"), big = page.locator("#desk .viewer");
    const seen = (img) => img.evaluate((i) => i.complete && i.naturalWidth > 0);
    await t.until("the picture failed", async () => await small.count() === 1 && await small.evaluate((i) => i.complete && !i.naturalWidth));
    await page.locator(".entries a[data-picture]").click();
    await t.until("the viewer says why there is no picture", async () => (await big.innerText()).includes("Could not load this picture."), 4000);
    cut.all = true;
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await t.until("the page knows that it has no connection", async () => (await page.locator("#app").innerText()).includes("No connection"), 8000);
    cut.all = false;
    await t.until("the connection is back", async () => !(await page.locator("#app").innerText()).includes("No connection"), 40_000);
    await sleep(500); cut.pictures = false; // for the pictures a little later
    await t.until("the picture comes when the connection is back", async () => await seen(big.locator("img")) && await seen(small), 12000);
    ok("and the words go", !(await big.innerText()).includes("Could not load") && await big.locator("img").isVisible());
    return [home, f];
  },

  async wayBox(browser) {
    const { home, f, t } = await talking(browser); const { page } = t;
    let refuse = false, wait = 600; const sent = [];
    await page.route('**/sessions/*/send', async (route) => { sent.push(route.request().postDataJSON().text); await sleep(wait); await route.fulfill({ json: refuse ? { result: 'refused', why: 'busy now' } : { result: 'handed' } }); });
    const box = page.locator('.write textarea').first(), value = () => box.inputValue();
    // All in one task: no draw can come between Enter and the next key.
    const gap = (key) => box.evaluate((el, key) => { el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); document.execCommand('insertText', false, key); }, key);
    for (const [key, name] of [['t', 'a letter'], ['ㅎ', 'a Korean letter']]) {
      sent.length = 0; await box.fill('one'); await gap(key); await sleep(150);
      ok(`${name} right after Enter does not join the message on its way`, await value() === 'one' && sent.join() === 'one', `${await value()} ${sent}`);
      await t.until(`and the box is empty once it arrived (${name})`, async () => await value() === '', 2500);
      await page.keyboard.press('Enter'); await sleep(200);
      ok(`nothing is sent twice after ${name}`, sent.join() === 'one', sent.join());
      await box.fill('');
    }
    refuse = true; sent.length = 0; await box.fill('two'); await gap('x'); await sleep(900);
    await t.until('a refused message is back once', async () => await value() === 'two' && !await box.evaluate((el) => el.readOnly));
    refuse = false; sent.length = 0;
    await page.locator('.write button.main').first().dblclick(); await sleep(900);
    ok('a double click sends once', sent.join() === 'two' && await value() === '', `${sent} ${await value()}`);
    // A busy phone draws late: the answer, or a Korean syllable, is there first.
    await page.evaluate(() => { const later = setTimeout; let held = null; window.setTimeout = (run, ms, ...rest) => (held && ms === 16 ? held.push(run) : later(run, ms, ...rest)); window.hold = (on) => { const all = held; held = on ? [] : null; all?.forEach((run) => later(run)); }; });
    const hold = (on) => page.evaluate((on) => window.hold(on), on);
    wait = 0; sent.length = 0; await box.fill('one'); await sleep(100); await box.focus(); await hold(true);
    await page.keyboard.press('Enter'); await sleep(200); await page.keyboard.type('t'); await hold(false);
    await t.until('an answer before the next draw leaves nothing either', async () => await value() === '' && !await box.evaluate((el) => el.readOnly));
    await page.keyboard.press('Enter'); await sleep(200);
    ok('and nothing is sent again', sent.join() === 'one', sent.join());
    if (opt.browser === 'chromium') {
      const cdp = await t.context.newCDPSession(page), compose = (text) => cdp.send('Input.imeSetComposition', { text, selectionStart: 1, selectionEnd: 1 });
      wait = 400; sent.length = 0; await box.fill('둘'); await sleep(100); await box.focus(); await hold(true); await page.keyboard.press('Enter');
      await compose('ㅎ'); await compose('하'); await hold(false); await sleep(100); await cdp.send('Input.insertText', { text: '한' }); await sleep(700);
      await cdp.send('Input.insertText', { text: '글' }); await sleep(100); await page.keyboard.press('Enter'); await sleep(700);
      ok('a syllable begun too early does not hold the field', sent.join() === '둘,글' && await value() === '', `${sent} ${await value()}`);
    }
    return [home, f];
  },
  async lateShell(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true });
    const { page } = t;
    let hold = 700;
    const terminal = []; let seq = 0, cols = 80, rows = 24;
    await page.route('**/projects/*/terminal', (route) => {
      const body = route.request().postDataJSON(); terminal.push(body.action);
      const pane = 'b'.repeat(32);
      if (body.action === 'resize') { cols = body.cols; rows = body.rows; }
      return route.fulfill({ json: body.action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq }] } :
        { result: 'ok', pane, seq, screen: 'demo $', program: 'shell', x: 6, y: 0, cols, rows } });
    });    await page.route('**/terminal.js*', async (route) => { await sleep(hold); await route.fallback().catch(() => {}); });
    const box = page.locator('.write textarea').first(), at = () => page.evaluate(() => document.activeElement.className || document.activeElement.tagName);
    await box.click(); await page.keyboard.press('Control+Backquote');
    await page.locator('.console').first().waitFor(); await sleep(200);
    await box.click(); await page.keyboard.type('hello ');
    await t.until('the terminal is ready', async () => await page.locator('.xterm-helper-textarea').count() === 1);
    await sleep(300); await page.keyboard.type('there');
    ok('a terminal that is ready late leaves the keys in the message', await box.inputValue() === 'hello there', `${await box.inputValue()} · ${await at()}`);
    await box.fill(''); await page.reload(); await box.waitFor(); await sleep(400);
    if (await page.locator('.console').count()) { await box.click(); await page.keyboard.press('Control+Backquote'); await sleep(300); }
    await box.click(); await page.keyboard.press('Control+Backquote');
    await t.until('and takes them when nothing else was chosen', async () => (await at()).includes('xterm'));
    const copied = () => page.evaluate(() => { const key = new KeyboardEvent('keydown', { key: 'C', code: 'KeyC', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true });
      let text = null; document.addEventListener('copy', (e) => { text = e.clipboardData.getData('text/plain'); }, { once: true });
      document.activeElement.dispatchEvent(key); return [key.defaultPrevented, text]; });
    ok('Ctrl+Shift+C without a selection stays with the browser', !(await copied())[0]);
    const screen = await page.locator('.xterm-screen').boundingBox();
    await page.mouse.dblclick(screen.x + 10, screen.y + 8);
    const [kept, text] = await copied(); ok('and copies what is selected in the terminal', kept && text === 'demo', `${kept} ${text}`);
    return [home, f];
  },
  /// One read that fails while the live updates go on: nobody has to press anything.
  async oneFailure(browser) {
    const { home, f, t, pis, project } = await talking(browser, { together: true }); const { page } = t;
    let fail = true, asked = 0; t.quiet = true;
    await page.route('**/api/v1/sessions/s-open?*', (r) => { asked++; return fail ? r.abort() : r.fallback(); });
    const again = page.getByRole('button', { name: 'Try again' }).first();
    await page.reload(); await again.waitFor(); await sleep(1500); fail = false;
    await t.until('a chat whose first read failed comes by itself', async () => (await page.locator('main').innerText()).includes('Which file is it?'));
    asked = 0; await sleep(6000); ok('a healthy one is not asked again and again', asked <= 1, String(asked));
    await page.evaluate((panes) => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), pis.map(({ row }) => ({ id: row.id, boot: row.boot, project })));
    fail = true; await page.reload(); await again.waitFor(); await sleep(1500); fail = false;
    await t.until('and so does a saved split', async () => await page.locator('.with-splits').count() === 1);
    return [home, f];
  },
  /// An answer or a stop that got lost on its way to Pi can be given again.
  async lostAnswer(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }); const { page } = t;
    const given = [], q = { id: 'b'.repeat(32), title: 'Keep this note?', message: 'Read it.', command: false };
    t.quiet = true;
    await page.route('**/sessions/*/answer', async (r) => {
      given.push(r.request().postDataJSON().yes);
      if (given.length === 1) return r.abort();
      pi.put({ state: 'idle', asks: undefined, confirmation: undefined });
      return r.fulfill({ json: { result: 'answered' } });
    });
    pi.put({ state: 'asking', asks: { kind: 'confirm', title: q.title }, confirmation: q });
    const question = page.locator('.question'), yes = question.getByRole('button', { name: 'Yes', exact: true });
    await yes.click();
    await t.until('a lost answer is told and can be given again', async () => (await question.innerText()).includes('Answer not confirmed') && await yes.count() === 1);
    await yes.click();
    await t.until('the second one closes the question', async () => !await question.count());
    ok('one answer for each press', given.join() === 'true,true', given.join());
    let stops = 0;
    await page.route('**/sessions/*/stop', (r) => ++stops === 1 ? r.abort() : r.fulfill({ json: { result: 'asked' } }));
    pi.put({ state: 'working' });
    const stop = page.locator('.write button.main.stop');
    await stop.click();
    await t.until('a lost stop is told', async () => (await page.locator('main').innerText()).includes('No answer came.'));
    await stop.click();
    await t.until('and can be asked for again, once', async () => stops === 2 && await stop.getAttribute('aria-disabled') === 'true');
    return [home, f];
  },
  /// Looks at a terminal that fail leave nothing uncertain; a key that got lost does.
  async lostLook(browser) {
    const { home, f, t } = await talking(browser, { terminal: true }); const { page } = t;
    let seq = 0, cols = 80, rows = 24, line = '', lose = '', lost = 0; const pane = 'b'.repeat(32);
    t.quiet = true;
    await page.route('**/projects/*/terminal', (route) => {
      const body = route.request().postDataJSON();
      if (body.action === lose) { lost++; return route.abort(); }
      if (body.action === 'resize') { cols = body.cols; rows = body.rows; }
      if (body.action === 'type') { seq++; line += body.data; }
      return route.fulfill({ json: body.action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq }] } :
        { result: 'ok', pane, seq, screen: `$ ${line}`, program: 'shell', x: 2 + line.length, y: 0, cols, rows } });
    });
    const box = page.locator('.write textarea').first(), alert = page.locator('.tty-error[role=alert]');
    await box.click(); await page.keyboard.press('Control+Backquote');
    await t.until('the terminal is ready', async () => await page.locator('.xterm-helper-textarea').count() === 1);
    await page.keyboard.type('a'); await t.until('it takes keys', async () => line === 'a'); await sleep(600);
    lose = 'view'; await t.until('one look fails', async () => lost === 1); lose = '';
    await page.keyboard.type('b'); await t.until('the next key still arrives', async () => line === 'ab');
    ok('without a word', !await alert.count());
    lose = 'view'; await t.until('a longer loss is told', async () => (await alert.count()) === 1); lose = '';
    await box.click();
    await t.until('and ends by itself', async () => !await alert.count());
    ok('the message keeps the focus', await box.evaluate((el) => el === document.activeElement));
    await page.locator('.xterm').click(); lose = 'type'; await page.keyboard.type('c');
    await t.until('a lost key is told', async () => (await alert.innerText().catch(() => '')).includes('may not have reached')); lose = '';
    await sleep(6000); ok('and waits for somebody to look', await alert.count() === 1 && line === 'ab');
    await alert.getByRole('button').click(); await t.until('who can go on', async () => !await alert.count());
    return [home, f];
  },
  /// The panels somebody left come back, also when the access and the sessions are known late.
  async lateAccess(browser) {
    const { home, f, t } = await talking(browser, { terminal: true, together: true }); const { page } = t;
    let late = '';
    await page.route('**/projects/*/terminal', (route) => route.fulfill({ json: { result: 'ok', shells: [{ slot: 1, pane: 'b'.repeat(32), seq: 0 }] } }));
    await page.route(/\/api\/v1\/(overview|sessions)$/, async (route) => { if (route.request().url().endsWith(late)) await sleep(700); await route.fallback().catch(() => {}); });
    const tools = () => page.locator('.split-tool').evaluateAll((all) => all.map((el) => el.dataset.tool).sort().join());
    await page.locator('.top [data-tab=agents]').click();
    await t.until('a tool is open', async () => await tools() === 'agents');
    for (const saved of ['terminal', 'agents,terminal']) for (late of ['/overview', '/sessions']) {
      await page.evaluate((tabs) => {
        const [[key]] = JSON.parse(localStorage.getItem('oms-panels')), id = key.split(':')[1];
        localStorage.setItem('oms-panels', JSON.stringify([[key, true, tabs[0], null, false, false, null, null, false, null,
          { tools: tabs.map((tab, i) => ({ id, tab, viewer: false, active: !i, pinned: false, bottom: false })), order: [], cuts: {} }]]));
      }, saved.split(','));
      await page.reload(); await t.says('Which file is it?'); await sleep(1200);
      ok(`${saved} came back, ${late.slice(1)} late`, await tools() === saved, await tools());
      ok('and the terminal offers its shell', await page.locator('.split-tool .term-welcome').getByRole('button').first().isVisible());
    }
    return [home, f];
  },
  /// Somebody types a command and leaves at once; and a shell that ends while nobody looks.
  async leaveShell(browser) {
    const { home, f, t } = await talking(browser, { terminal: true }); const { page } = t;
    let seq = 0, cols = 80, rows = 24, line = '', held = null, waits = 0, fail = 0, ended = false; const pane = 'b'.repeat(32);
    t.quiet = true;
    await page.route('**/projects/*/terminal', async (route) => {
      const body = route.request().postDataJSON();
      if (held && body.action === 'view') { waits++; await held.promise; } else await sleep(200); // a hint that goes sends a resize
      if (fail && body.action === 'view') { fail--; return route.abort().catch(() => {}); }
      if (body.action === 'shells') return route.fulfill({ json: { result: 'ok', shells: ended ? [] : [{ slot: 1, pane, seq }] } }).catch(() => {});
      if (ended) return route.fulfill({ status: 404, json: { error: { kind: 'not_found', message: 'gone' } } }).catch(() => {});
      if (body.action === 'resize') { cols = body.cols; rows = body.rows; }
      if (body.action === 'type') { seq++; line += body.data; }
      return route.fulfill({ json: { result: 'ok', pane, seq, screen: '$ ', program: 'shell', x: 2, y: 0, cols, rows } }).catch(() => {});
    });
    const look = (state) => page.evaluate((value) => {
      Object.defineProperty(document, 'visibilityState', { value, configurable: true });
      document.dispatchEvent(new Event('visibilitychange'));
    }, state);
    const enter = async () => { await page.locator('.xterm').click(); line = ''; await page.keyboard.type('make test'); await page.keyboard.press('Enter'); await look('hidden'); };
    await page.locator('.write textarea').first().click(); await page.keyboard.press('Control+Backquote');
    await t.until('the terminal is ready', async () => await page.locator('.xterm-helper-textarea').count() === 1); await sleep(700);
    await enter();
    await t.until('a command typed before leaving arrives whole', async () => line === 'make test\r');
    await look('visible'); await sleep(600);
    held = Promise.withResolvers(); await t.until('an answer is on its way', async () => waits === 1);
    await enter(); await sleep(3200); await look('visible'); held.resolve(); held = null;
    await t.until('what could not be sent is told, and not sent later', async () => (await page.locator('.tty-error').innerText().catch(() => '')).includes('not sent'));
    await sleep(1500); ok('no late Enter', !line.includes('\r'), JSON.stringify(line));
    waits = 0; held = Promise.withResolvers(); await t.until('another answer is on its way', async () => waits === 1);
    // The computer sleeps: its steady clock stands still, and the other one goes on.
    await page.evaluate(() => { const now = performance.now(), date = Date.now; performance.now = () => now; Date.now = () => date() + 60_000; });
    await enter(); await page.evaluate(() => { const date = Date.now; Date.now = () => date() + 60_000; });
    held.resolve(); held = null; await sleep(600); await page.evaluate(() => { delete performance.now; }); await look('visible'); await sleep(1500);
    ok('nor after a computer slept', !line.includes('\r'), JSON.stringify(line));
    const word = async () => (await page.locator('.tty-error').allInnerTexts()).join(), hold = async () => { waits = 0; held = Promise.withResolvers(); await t.until('a look is on its way', async () => waits === 1); };
    const keys = async () => { await page.locator('.xterm').click(); line = ''; await page.keyboard.type('make'); await page.keyboard.press('Enter'); };
    await hold(); await keys(); fail = 1;
    await page.evaluate(() => { const date = Date.now; Date.now = () => date() + 3600_000; }); // a sleep that hid no page
    held.resolve(); held = null; await t.until('a sleep in sight is told too', async () => (await word()).includes('not sent'));
    await sleep(600); ok('and sends nothing', !line, JSON.stringify(line));
    await hold(); fail = 1; held.resolve(); held = null; await hold(); await keys(); fail = 1; held.resolve(); held = null;
    await t.until('keys that go with a second failed look are told', async () => (await word()).includes('Unsent input was discarded'));
    await t.until('and the screen comes back by itself', async () => !await word(), 9000); ok('without them', !line, JSON.stringify(line));
    await look('hidden'); ended = true; await look('visible');
    await t.until('a shell that ended says so', async () => (await page.locator('.console').innerText()).includes('That terminal has ended.'));
    return [home, f];
  },
  /// A save whose answer got lost is known again as one's own; what somebody else wrote is not replaced.
  async lostSave(browser) {
    const { home, f, one, t } = await talking(browser, { terminal: true, together: true }); const { page } = t;
    const dialog = page.locator('#desk'), area = dialog.locator('textarea'), file = join(one, 'a.txt');
    const choose = (name) => dialog.getByRole('button', { name, exact: true }).first().click({ timeout: 4000 });
    const told = (words) => async () => (await dialog.locator('[role=status]').first().innerText()).includes(words);
    let lose = false, away = 0;
    t.quiet = true; page.on('dialog', (d) => d.accept());
    await page.route('**/studio', async (route) => {
      if (away) { away++; return route.abort(); }
      if (!lose) return route.fallback();
      lose = false; await route.fetch(); return route.abort();
    });
    writeFileSync(file, 'line\n'.repeat(400));
    await page.locator('.talk .down').click();
    await page.locator('#about').getByRole('button', { name: 'Conversation tools', exact: true }).click();
    await choose('Project files'); await choose('a.txt'); await area.waitFor();
    ok('a long file opens at its start', await area.evaluate(async (e) => { await new Promise(requestAnimationFrame); return e === document.activeElement && e.scrollTop === 0 && e.scrollHeight > 2 * e.clientHeight; }));
    await area.fill('one\n'); lose = true; await choose('Save to project');
    await t.until('a lost answer is told', told('cannot be reached'));
    away = 1; await area.fill('not sent\n'); await choose('Save to project');
    await t.until('a second save finds no connection', async () => away === 2 && await area.isEditable());
    away = 0; await area.fill('two\n'); await choose('Save to project');
    await t.until('the next save goes through', told('Saved a.txt'));
    await area.fill('by keys\n'); await area.press('Tab'); await page.keyboard.press('Enter'); await t.until('a save by keys', async () => readFileSync(file, 'utf8') === 'by keys\n');
    await t.until('leaves the focus in the text', async () => await area.isEditable() && await area.evaluate((e) => e === document.activeElement), 3000);
    await area.fill('two\n'); await choose('Save to project'); await t.until('saved again', async () => readFileSync(file, 'utf8') === 'two\n');
    ok('with the newest text', readFileSync(file, 'utf8') === 'two\n');
    writeFileSync(file, 'of somebody else\n'); await area.fill('three\n'); await choose('Save to project');
    await t.until('a file changed elsewhere is told, with a way to keep the text', told('Copy your text'));
    ok('and neither text is lost', readFileSync(file, 'utf8') === 'of somebody else\n' && await area.inputValue() === 'three\n');
    await dialog.press('Escape'); await dialog.waitFor({ state: 'hidden' });
    await page.locator('.top [data-tab=project]').click(); await page.locator('.console [data-action=review]').click();
    const review = page.locator('.panel-inspection');
    await t.until('the changes are shown', async () => (await review.innerText()).includes('a.txt'));
    await page.route('**/studio', (route) => route.abort());
    await review.getByRole('button', { name: 'Refresh', exact: true }).click();
    await t.until('without a connection they stay', async () => { const all = await review.innerText(); return all.includes('Showing earlier preview') && all.includes('a.txt'); });
    return [home, f];
  },
  /// A page from before an update cannot use a part from after it: only loading the page again helps.
  async newerPart(browser) {
    const { home, f, t, pi, one } = await talking(browser, { terminal: true }); const { page } = t;
    const pane = 'b'.repeat(32);
    const molecule = '1\n\nO 0 0 0';
    let seq = 1, cols = 80, rows = 24;
    t.quiet = true;
    await page.route('**/projects/*/terminal', (route) => {
      const body = route.request().postDataJSON();
      if (body.action === 'resize') { cols = body.cols; rows = body.rows; }
      return route.fulfill({ json: body.action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq }] }
        : { result: 'ok', pane, seq, screen: '$ ', program: 'shell', x: 2, y: 0, cols, rows } });
    });
    await page.route('**/api/v1/report', (route) => route.fulfill({ json: { name: 'a.xyz', kind: 'xyz', text: molecule } }));
    for (const part of ['terminal', 'structure']) await page.route(`**/${part}.js`, (route) => route.fulfill({ contentType: 'text/javascript',
      body: `import { ofTheNextVersion } from "./dom.js"; export const mount = ofTheNextVersion, structure = mount;` }));
    if (opt.socket) {
      mkdirSync(join(one, 'artifacts'), { recursive: true });
      writeFileSync(join(one, 'artifacts/a.xyz'), molecule, { mode: 0o600 });
      pi.say('assistant', 'A molecule. [View](artifacts/a.xyz)');
    } else pi.say('assistant', 'A molecule.', { files: [{ id: 'f'.repeat(32), name: 'a.xyz', kind: 'xyz', size: Buffer.byteLength(molecule), artifact: true }] });
    await t.says('A molecule.');
    await page.locator('.write textarea').first().click(); await page.keyboard.press('Control+Backquote');
    await t.until('the terminal says to reload', async () => (await page.locator('.console').innerText()).includes('Could not load the terminal. Reload the page.'));
    await page.locator('.entries button.preview').first().click();
    await t.until('and so does a preview', async () => (await page.locator('.report-slot').innerText()).includes('could not be loaded. Reload the page.'));
    await page.unroute('**/terminal.js'); await page.unroute('**/structure.js'); await page.reload();
    await t.until('a reload brings the terminal', async () => { if (!await page.locator('.xterm').count()) await page.keyboard.press('Control+Backquote'); await sleep(300); return await page.locator('.xterm').count() === 1; });
    return [home, f];
  },
  /// Many decisions in a project leave its sessions in sight.
  async manyWaits(browser) {
    const { home, one, ids } = seeded();
    for (let i = 0; i < 18; i++) home.copy(ids.patch, `r${(0x100000 + i).toString(16)}${'0'.repeat(30)}`.slice(0, ids.patch.length), { task: `Waits ${i}` });
    const code = await home.up(), pis = [], f = await front(home, pis);
    const t = await Tab.open(browser, f.base, code), { page } = t;
    const project = (await t.api('/projects')).projects.find((p) => p.root === one).id;
    const { pi } = talks(home, one, project); pis.push(pi); f.join(pi);
    const session = page.locator('#main a.session'), rest = page.locator(`#main [data-key="waits ${project}"]`);
    for (const [width, height] of [[1440, 900], [390, 844]]) {
      await page.setViewportSize({ width, height });
      await t.go('#/'); await t.go(`#/project/${project}`); await session.waitFor();
      await t.until(`its session is on the first screen at ${width}`, async () => await session.evaluate((e) => e.getBoundingClientRect().bottom <= innerHeight), 3000);
    }
    await rest.locator('summary').click();
    const last = rest.locator('.rows a').last(), address = await last.getAttribute('href');
    ok('the others unfold', await last.isVisible() && /^\d+ more that need you$/.test(await rest.locator('summary').innerText()));
    await last.click(); await t.until('one of them opens', async () => page.url().includes(address));
    await page.goBack(); await last.waitFor();
    ok('and are still there on the way back', await last.isVisible());
    return [home, f];
  },
  /// A queue or a name whose answer got lost is known again as one's own.
  async lostQueue(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true, together: true }); const { page } = t;
    pi.put({ renameable: true, state: 'idle' });
    const dialog = page.locator('#desk'), press = (name) => dialog.getByRole('button', { name, exact: true }).last().click({ timeout: 4000 });
    const status = async () => (await dialog.locator('[role=status]').first().innerText());
    let rows = ['review'], version = 1, lose = false, away = 0; const saves = [];
    t.quiet = true; page.on('dialog', (d) => d.accept());
    await page.route('**/api/v1/sessions/*/queue', (route) => {
      const ask = route.request().postDataJSON();
      if (away) { away++; return route.abort(); }
      if (ask.rows) {
        if (ask.version !== `v${version}`) return route.fulfill({ status: 409, json: { result: 'refused', why: 'Queue changed or invalid. Reopen it.' } });
        rows = ask.rows; version++; saves.push(rows.join());
      }
      if (ask.rows && lose) { lose = false; return route.abort(); }
      return route.fulfill({ json: { result: 'ok', rows, version: `v${version}`, paused: false } });
    });
    await page.route('**/rename', async (route) => { if (!lose) return route.fallback(); lose = false; await route.fetch(); return route.abort(); });
    const tools = async (name) => { await page.locator('.talk .down').click(); await page.locator('#about').getByRole('button', { name: 'Conversation tools', exact: true }).click(); await press(name); };
    await tools('Editable queue');
    const field = dialog.locator('textarea').first();
    await field.fill('one'); lose = true; await press('Save queue');
    await t.until('a lost answer is told', async () => (await status()).includes('cannot be reached'));
    away = 1; await field.fill('not sent'); await press('Save queue');
    await t.until('a second save finds no connection', async () => away === 2 && await field.isEditable());
    away = 0; await field.fill('two'); await press('Save queue');
    await t.until('the next save goes through', async () => saves.join('|') === 'one|two', 3000);
    await field.focus(); for (let i = 0; i < 9 && await page.evaluate(() => document.activeElement.textContent !== 'Save queue'); i++) await page.keyboard.press('Tab');
    await page.keyboard.press('Enter');
    await t.until('a save by keys', async () => saves.length === 3); await sleep(700);
    ok('keeps the focus on its button', await page.evaluate(() => document.activeElement.textContent === 'Save queue'), await page.evaluate(() => document.activeElement.outerHTML.slice(0, 80)));
    const before = saves.length; for (let n = 0; n < 30; n++) { await page.keyboard.down('Enter'); await sleep(n ? 40 : 500); } await page.keyboard.up('Enter'); await sleep(300);
    ok('a held key saves once', saves.length === before + 1, String(saves.length - before)); saves.length = before;
    saves.pop(); await field.fill('three'); lose = true; await press('Save queue'); await t.until('lost again', async () => saves.length === 3);
    rows = []; version++; // Pi took it meanwhile
    await sleep(200); await field.fill('four'); await press('Save queue');
    await t.until('a queue that moved on is not replaced', async () => (await status()).includes('Queue changed'));
    ok('and the written text stays', !rows.length && await field.inputValue() === 'four');
    await dialog.press('Escape'); await dialog.waitFor({ state: 'hidden' });
    await page.locator('.talk .down').click(); await page.locator('.about:popover-open').getByText('Rename session', { exact: true }).click();
    const name = dialog.locator('input').first(); await name.fill('A better name'); lose = true; await name.press('Enter');
    await t.until('a lost answer of a new name is told', async () => (await dialog.innerText()).includes('cannot be reached'));
    await name.press('Enter');
    await t.until('once more closes it: the name is there', async () => !await dialog.isVisible() && pi.row.name === 'A better name', 3000);
    return [home, f];
  },
  /// Commands stand open for approval while another device answers the question.
  async lateApproval(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }); const { page } = t;
    const q = { id: 'b'.repeat(32), title: 'Run these?', message: 'rm -r build', command: true };
    let answers = 0; await page.route('**/answer', (route) => { answers++; return route.fulfill({ json: { result: 'answered' } }); });
    pi.put({ state: 'asking', asks: { kind: 'confirm', title: q.title }, confirmation: q });
    await page.getByRole('button', { name: 'Review commands…' }).click();
    const dialog = page.locator('#ask'); await dialog.getByText('rm -r build').waitFor();
    pi.put({ asks: { kind: 'confirm', title: 'Another?' }, confirmation: { ...q, id: 'c'.repeat(32), title: 'Another?', message: 'make deploy' } });
    await t.until('the next question is behind it', async () => (await page.locator('.question').innerText()).includes('Another?'));
    await dialog.getByRole('button', { name: 'Approve commands' }).click();
    await t.until('the late approval is told', async () => (await t.main()).includes('This question is no longer available.'), 3000);
    ok('and approves nothing', !answers && await page.getByRole('button', { name: 'Review commands…' }).isEnabled());
    const review = async () => { await page.getByRole('button', { name: 'Review commands…' }).click(); await dialog.getByText('make deploy').waitFor(); };
    await review(); let down = true; t.quiet = true;
    await page.route(/\/api\/v1\/sessions\/[^/?]+\?/, (route) => down ? route.abort() : route.continue());
    pi.say('assistant', 'A word meanwhile.'); await t.until('the connection is lost', async () => (await t.main()).includes('Connection lost'), 9000);
    await dialog.getByRole('button', { name: 'Approve commands' }).click();
    await t.until('a question that is still asked is not called gone', async () => { const text = await t.main(); return text.includes('Your answer was not sent') && !text.includes('no longer available'); }, 3000);
    down = false; await t.says('A word meanwhile.', 20000); ok('nothing was approved by itself', !answers);
    await review(); await dialog.getByRole('button', { name: 'Approve commands' }).click();
    await t.until('and the next answer takes the note away', async () => answers === 1 && !(await t.main()).includes('Your answer was not sent'), 3000);
    return [home, f];
  },
  /// What a typed command could not do, or did out of sight, is said by the draft.
  async commandSaid(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }); const { page } = t;
    const box = page.locator('.write textarea').first(), run = async (word) => { await box.fill(word); await box.press('Enter'); };
    const seen = (words) => page.getByText(words).locator('visible=true').and(page.locator('.box .note')).isVisible();
    await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text) => { globalThis.copied = text; } }, configurable: true }));
    pi.say('assistant', 'The reply to copy.'); await t.says('The reply to copy.');
    await run('/copy'); await t.until('that it was copied is seen', () => seen('Copied to clipboard.'), 2000);
    ok('and it was', await page.evaluate(() => globalThis.copied) === 'The reply to copy.');
    await box.fill('on with it'); await t.until('the note goes when the draft goes on', async () => !await seen('Copied to clipboard.'), 2000);
    await page.evaluate(() => { navigator.clipboard.writeText = async () => { throw Error('denied'); }; });
    await run('/copy'); await t.until('that it was not is seen too', () => seen('Clipboard unavailable.'), 2000);
    t.quiet = true; // the browser writes each 409 down
    let reply = { status: 409, json: { result: 'refused', why: 'Wait for Pi, queued messages, agents and goals to finish first.' } };
    await page.route('**/sessions/*/reload', (route) => route.fulfill(reply));
    await run('/reload'); await t.until('why Pi does not reload is seen', () => seen('Wait for Pi, queued messages, agents'), 2000);
    reply = { json: { result: 'requested' } };
    await run('/reload'); await t.until('that Pi was asked to is seen', () => seen('Reload requested.'), 2000);
    ok('nothing was sent to Pi', !pi.got.length);
    return [home, f];
  },
  /// A refusal that gives its reason is not told as an unknown end; a copy that failed is seen on its button.
  async reasonKept(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }); const { page } = t, why = 'this conversation is open in two Pi processes'; t.quiet = true;
    pi.control = () => ({ result: 'models', ok: true, model: 'local/first', effort: 'low', models: [{ model: 'local/first', levels: ['low', 'high'] }] });
    pi.put({ model: 'local/first', effort: 'low', selectable: true }); pi.say('assistant', 'A reply to copy.'); await t.says('A reply to copy.');
    let refuse = true; for (const path of ['choose', 'swarm']) await page.route(`**/${path}`, (r) => refuse ? r.fulfill({ status: 409, json: { error: { kind: 'refused', message: why } } }) : r.abort());
    const choose = async () => { await page.locator('.talk > .top .model-pick').click(); const picker = page.locator('#model-picker:popover-open'); await picker.locator('[data-field="effort"]').selectOption('high'); await picker.getByText('Apply', { exact: true }).click(); };
    await choose(); await t.until('a refused model says why', async () => { const text = await t.main(); return text.includes(why) && !text.includes('No confirmation'); }, 3000);
    await page.getByRole('button', { name: 'Dismiss' }).click(); refuse = false; await sleep(300);
    await choose(); await t.until('a lost one is still not called sure', async () => (await t.main()).includes('No confirmation'), 3000);
    refuse = true; await page.locator('.write textarea').first().fill('/swarm messages'); await page.keyboard.press('Enter');
    await t.until('the board says why it cannot be loaded', async () => { const text = await page.locator('#desk').innerText(); return text.includes(why) && text.includes('Cannot load the board'); }, 3000);
    await page.locator('#desk').getByRole('button', { name: 'Close' }).first().click();
    await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: async () => { throw Error('denied'); } }, configurable: true }));
    const copy = page.getByRole('button', { name: 'Copy reply as Markdown' }).last(), drawn = () => copy.locator('svg').innerHTML(), before = await drawn();
    await copy.evaluate((e) => e.click()); await sleep(200); const failed = await drawn(); await sleep(1700);
    ok('a failed copy is seen on its button, for a moment', failed !== before && await drawn() === before);
    return [home, f];
  },
  /// What became of the last button of a phone's page is not behind the bar at its foot.
  async outcomeSeen(browser) {
    const { home, one } = seeded(), code = await home.up('--terminal'), f = await front(home, []);
    const t = await Tab.open(browser, f.base, code, { viewport: { width: 390, height: 780 } }), { page } = t; t.quiet = true;
    const project = (await t.api('/projects')).projects.find((p) => p.root === one).id;
    let answer; await page.route('**/pin', async (r) => { await answer?.promise; return r.fulfill({ status: 409, json: { error: { kind: 'refused', message: 'the list is being written' } } }); });
    await t.go(`#/project/${project}`); const pin = page.getByRole('button', { name: 'Pin project' });
    const press = async () => { await pin.waitFor(); await page.evaluate(() => scrollTo(0, 1e6)); await sleep(200); await pin.evaluate((e) => e.click()); };
    const seen = () => page.evaluate(() => { const e = document.querySelector('[data-key="told list"] .note'), r = e?.getBoundingClientRect(); return Boolean(r && e.contains(document.elementFromPoint(r.x + 20, r.y + 4)) && e.contains(document.elementFromPoint(r.x + 20, r.bottom - 4))); });
    await press(); await t.until('why it was not pinned is in sight', async () => (await t.main()).includes('the list is being written') && await seen(), 3000);
    answer = Promise.withResolvers(); await press(); await sleep(200); await page.evaluate(() => scrollTo(0, 0)); await sleep(200); answer.resolve(); await sleep(500);
    ok('who scrolled on meanwhile is left there', await page.evaluate(() => scrollY) === 0, await page.evaluate(() => scrollY));
    return [home, f];
  },
  /// A Pi that takes its time to close or to reload is waited for in sight.
  async slowPi(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }); const { page } = t; t.quiet = true; pi.put({ renameable: true });
    for (const path of ['close', 'reload']) await page.route(`**/${path}`, async (r) => { await sleep(1500); return r.fulfill({ status: 409, json: { result: 'refused', why: 'PROBE refusal' } }); });
    const box = page.locator('.write textarea').first(), seen = (words) => page.locator('.write').evaluate((e, w) => e.innerText.includes(w), words);
    await box.fill('/reload'); await page.keyboard.press('Enter'); await sleep(400);
    ok('a reload that is awaited is told', await seen('Asking Pi to reload'));
    await t.until('and then how it ended, alone', async () => await seen('PROBE refusal') && !await seen('Asking Pi'), 3000);
    await page.locator('.talk .down').first().click(); await page.locator('#about').getByRole('button', { name: 'Close session…' }).click();
    await page.locator('#ask[open]').getByRole('button', { name: 'Close session', exact: true }).click(); await sleep(400);
    ok('a shutdown that is awaited is told', await seen('Closing Pi'));
    await t.until('and then that it is not confirmed', async () => await seen('Shutdown not confirmed') && !await seen('Closing Pi'), 3000);
    for (const ask of [async () => { await box.fill('/reload'); await page.keyboard.press('Enter'); }, async () => {
      await page.locator('.talk .down').first().click(); await page.locator('#about').getByRole('button', { name: 'Close session…' }).click();
      await page.locator('#ask[open]').getByRole('button', { name: 'Close session', exact: true }).click();
    }]) {
      await box.fill('x'); await box.fill(''); await ask(); await sleep(300); await t.go('#/projects'); await sleep(1800); await t.go('#/session/s-open'); await box.waitFor();
      await t.until('who went away meanwhile reads how it ended', async () => await seen('PROBE refusal') && !await seen('Asking Pi') && !await seen('Closing Pi'), 3000);
    }
    await page.unroute('**/close'); await page.route('**/close', (r) => r.fulfill({ json: { result: 'closing' } }));
    await page.locator('.talk .down').first().click(); await page.locator('#about').getByRole('button', { name: 'Close session…' }).click();
    await page.locator('#ask[open]').getByRole('button', { name: 'Close session', exact: true }).click();
    await t.until('a closed chat is left', async () => !await page.evaluate(() => location.hash.includes('/session/')), 3000);
    await t.go('#/session/s-open'); await box.waitFor(); ok('and nothing of it is told when it comes back', !await seen('Closing Pi'));
    return [home, f];
  },

  /// What is chosen in a reply comes out as it was read: a number beside its text, no buttons.
  async copiedList(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }); const { page } = t;
    const engine = browser.browserType().name();
    if (engine === 'chromium') await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    for (let i = 0; i < 12; i++) pi.say('assistant', `Earlier ${i}. ${'Some words. '.repeat(40)}`);
    pi.say('assistant', 'First **bold**.\n\n1. one\n2. two\n   - inner\n\n     more\n\nLast words.'); await t.says('Last words.'); await sleep(300);
    const place = () => page.evaluate(() => [scrollY, [...document.querySelectorAll('.item')].map((e) => e.getBoundingClientRect().height).join()].join(' ')), before = await place();
    const got = await page.evaluate(async (read) => {
      const reply = [...document.querySelectorAll('.entries > li')].at(-1); getSelection().selectAllChildren(reply);
      let text; addEventListener('copy', () => { text = String(getSelection()); }, { once: true });
      document.execCommand('copy'); await new Promise((done) => setTimeout(done, 100));
      if (!read) return { text };
      const [item] = await navigator.clipboard.read(); return { text: await navigator.clipboard.readText(), html: await (await item.getType('text/html')).text() };
    }, engine === 'chromium');
    // Firefox makes the text of the elements, however they are drawn.
    if (engine !== 'firefox') ok('a number stays beside its text', /1\. one\n+2\. two\n+\u2022 inner\n+more\n+Last words\./.test(got.text), JSON.stringify(got.text));
    ok('no button is copied with it', !/[\u2606\u2605]/.test(got.text));
    if (got.html) ok('the form of the text is copied too', /<(strong|b)[ >]/.test(got.html));
    ok('the page stands as before', await place() === before && !await page.locator('.copied').count(), `${before} ${await place()}`);
    if (engine === 'chromium') {
      pi.say('assistant', '1. first\n2. so $E = mc^2$ holds\n\nThe end.'); await t.says('The end.'); await page.locator('.entries .math .katex').first().waitFor();
      const both = await page.evaluate(async () => { getSelection().selectAllChildren([...document.querySelectorAll('.entries > li')].at(-1)); document.execCommand('copy'); await new Promise((done) => setTimeout(done, 100)); return navigator.clipboard.readText(); });
      ok('a list with a formula too', /1\. first\n+2\. so \S*E = mc\^2\S* holds\n+The end\./.test(both), JSON.stringify(both));
    }
    return [home, f];
  },

  /// Words that the server sends are read in Korean too, and a number keeps its unit beside it.
  async serverKo(browser) {
    const { home, ids } = seeded(), code = await home.up(), f = await front(home, []), t = await Tab.open(browser, f.base, code), { page } = t, at = Math.floor(Date.now() / 1000);
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    const why = ['waits: Resources', 'never started: no such partition', 'exit 3', 'Slurm: TIMEOUT, exit 1', 'last heard: PENDING', 'on hold, not checked', 'ended, result unknown'];
    const jobs = why.map((w, n) => ({ id: `k${n}`, phase: n ? 'failed' : 'queued', job: String(700 + n), machine: 'lab', live: !n, started_at: at - 60, seen_at: at - 5, task: `--job-name=w${n} a.sh`, why: w }));
    await page.route('**/api/v1/jobs', (r) => r.fulfill({ json: { jobs, jobs_total: jobs.length, jobs_live: 1 } }));
    await page.route('**/api/v1/machines', (r) => r.fulfill({ json: { machines: [{ name: 'lab', scheduler: 'slurm', state: 'available', last: { state: 'available', at }, looked_at: at, gpus: [{ kind: 'nvidia_geforce_rtx_4070', free: 2 }], facts: [] }] } }));
    await page.reload(); await t.go('#/jobs'); await page.locator('main .why').first().waitFor();
    ok('why a job waits or failed', (await page.locator('main .why').allInnerTexts()).join('|') === '대기 사유: Resources|시작하지 못함: no such partition|종료 코드 3|Slurm: TIMEOUT, 종료 코드 1|마지막 상태: PENDING|보류 중 · 확인하지 않음|종료됨 · 결과 미확인', (await page.locator('main .why').allInnerTexts()).join('|'));
    await page.getByRole('searchbox').first().fill('대기 사유'); await t.until('and it is found by those words', async () => await page.locator('main a.job:visible').count() === 1, 2000);
    await t.go('#/machines'); await page.locator('main .free').waitFor(); ok('a number of GPUs is not parted from their kind', (await page.locator('main .free').textContent()).includes('2\u00a0×\u00a0rtx\u00a04070'));
    await t.go(`#/run/${ids.failed}`); await t.until('why a run failed', async () => (await t.main()).includes('제공자 비정상 종료: segfault'), 3000);
    for (const [message, said] of [['exit code 2', '명령 실패: 종료 코드 2'], ['FAILED with exit code 1', '명령 실패: FAILED, 종료 코드 1'], ['no exit code 3 here', '명령 실패: no exit code 3 here']]) {
      home.copy(ids.failed, 'rended1', { error: { kind: 'command_failed', message } }); await t.go('#/'); await t.go('#/run/rended1');
      await t.until(`how a command ended: ${message}`, async () => (await t.main()).includes(said), 3000);
    }
    await t.go('#/'); await t.until('the name of a limit', async () => (await page.locator('main .login .window .name').allInnerTexts()).join() === '주간,주간', 3000);
    ok('the name of every panel', await page.evaluate(async () => { const { tr } = await import('/desk.js'); return ['Agents', 'Project', 'Terminal', 'Project files', 'Review', 'Viewer'].map((name) => tr(name)).join(); }) === '에이전트,프로젝트,터미널,프로젝트 파일,검토,뷰어');
    ok('a longer name keeps its words', (await page.evaluate(async () => { const { limitName } = await import('/parts.js'); return ['5h', 'gemini-weekly', 'weekly (all models)', 'a-weekly-plan'].map(limitName).join(); })) === '5시간,gemini 주간,주간 (all models),a-weekly-plan');
    return [home, f];
  },

  /// Why Pi takes nothing now, and why a message came back, in the language of the page.
  async reasonKo(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }), { page } = t; t.quiet = true;
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' }))); await page.reload();
    const box = page.locator('.write textarea').first(); await box.waitFor();
    pi.put({ state: 'busy', why: 'Pi compacts or summarises' });
    await t.until('why Pi takes no message', async () => (await t.main()).includes('메시지를 보낼 수 없습니다: Pi가 컨텍스트를 압축하거나 요약하는 중입니다.'), 3000);
    pi.put({ state: 'idle', why: null });
    await page.route('**/send', (r) => r.fulfill({ status: 409, json: { result: 'refused', why: 'Pi is closing' } })); await box.fill('run it'); await page.keyboard.press('Enter');
    await t.until('why a message was not sent', async () => (await t.main()).includes('전송되지 않았습니다: Pi가 종료되는 중입니다.'), 3000);
    await page.unroute('**/send'); await page.route('**/send', (r) => r.fulfill({ json: { result: 'lost', why: 'Pi could not store it' } })); await page.keyboard.press('Enter');
    await t.until('why a message was lost', async () => (await t.main()).includes('전달되지 않았습니다: Pi가 저장하지 못했습니다.'), 3000);
    return [home, f];
  },

  /// A theme chosen here also colours the bar of a phone above the page.
  async barColour(browser) {
    const { home, f } = await talking(browser, { terminal: true });
    for (const device of ['light', 'dark']) {
      const t = await Tab.open(browser, f.base, home.code('--control'), { viewport: { width: 390, height: 780 }, colorScheme: device }), { page } = t;
      const bar = () => page.evaluate(() => [...document.querySelectorAll('meta[name=theme-color]')].find((m) => matchMedia(m.media).matches).content), own = { light: '#f5f5f7', dark: '#121214' };
      await openSettings(page);
      for (const [chosen, name] of [['dark', 'Dark'], ['light', 'Light'], ['system', 'Auto']]) { await page.locator('#desk [data-pref=theme]').getByRole('button', { name, exact: true }).click(); const now = await bar(); ok(`on a ${device} device, ${chosen}`, now === own[chosen === 'system' ? device : chosen], now); }
      await page.evaluate(() => localStorage.setItem('oms-theme', 'dark')); await page.reload(); await page.locator('main').waitFor(); ok('and after a reload', await bar() === own.dark);
    }
    return [home, f];
  },

  /// A browser set to Korean starts in Korean, from the login on, until a language is chosen.
  async firstLanguage(browser) {
    const { home, f, t } = await talking(browser, { terminal: true });
    ok('another browser starts in English', await t.page.evaluate(() => document.documentElement.lang) === 'en');
    const ko = await browser.newContext({ locale: 'ko-KR' }), page = await ko.newPage(), lang = () => page.evaluate(() => document.documentElement.lang);
    await page.goto(f.base); await page.locator('#code').waitFor();
    ok('the login is in Korean', await lang() === 'ko' && (await page.locator('#app').innerText()).includes('로그인 코드'), await page.locator('#app').innerText());
    await page.goto(`${f.base}/#login=${home.code('--control')}`); await page.locator('.settings').waitFor(); ok('and the page', await lang() === 'ko');
    await openSettings(page);
    ok('the setting shows it', await page.locator('[data-pref=lang]').inputValue() === 'ko');
    await page.locator('[data-pref=lang]').selectOption('en'); await page.reload(); await page.locator('.settings').waitFor();
    ok('a choice made here goes first', await lang() === 'en'); await ko.close();
    return [home, f];
  },

  /// Korean breaks between words, on a narrow phone too, and nothing gets wider by it.
  async wholeWords(browser) {
    const { home, one } = seeded(); home.oms(one, 'run', '인사말과 설정 파일을 고쳐 주고 시험도 함께 추가해 줘', '--provider', 'codex');
    const id = readdirSync(join(home.state, 'runs')).find((id) => home.record(id).task.startsWith('인사말')), code = await home.up('--terminal');
    const t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code, { viewport: { width: 320, height: 720 } }), { page } = t;
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' }))); await page.reload(); await page.locator('main').waitFor();
    let breaks = 0;
    for (const at of ['#/', `#/run/${id}`, '#/machines']) {
      await t.go(at); await page.evaluate(() => document.fonts.ready); await sleep(400);
      const seen = await page.evaluate(() => {
        const main = document.querySelector('main'), walk = document.createTreeWalker(main, NodeFilter.SHOW_TEXT), range = document.createRange(), inside = []; let breaks = 0;
        for (let n; (n = walk.nextNode());) {
          if (!/[가-힣]/.test(n.data) || !n.parentElement.checkVisibility()) continue;
          for (let i = 1, last; i < n.data.length; i++) {
            range.setStart(n, i); range.setEnd(n, i + 1); const box = range.getClientRects()[0]; if (!box?.width) continue;
            if (last !== undefined && box.top > last + 6) { breaks++; if (/[가-힣]/.test(n.data[i]) && /\S/.test(n.data[i - 1])) inside.push(`${n.data.slice(0, i)}|${n.data.slice(i)}`); }
            last = box.top;
          }
        }
        return { inside, breaks, wide: document.documentElement.scrollWidth - innerWidth };
      });
      breaks += seen.breaks;
      ok(`no word is broken at ${at.slice(0, 6)}`, !seen.inside.length && seen.wide <= 0, JSON.stringify(seen));
    }
    ok('there were lines to break', breaks > 1, String(breaks));
    return [home];
  },

  /// Who opens the inbox while Pi asks is not told that nothing is wanted.
  async inboxAsks(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true }), { page } = t, asks = page.locator('[data-key=asks]');
    await t.go('#/inbox'); await t.says('Nothing needs you.'); ok('no line without a question', !await asks.count());
    const q = { id: 'b'.repeat(32), title: 'Keep the note?', message: 'notes.txt', command: false };
    pi.put({ state: 'asking', asks: { kind: 'confirm', title: q.title }, confirmation: q });
    await t.until('the question is told', async () => await asks.count() && await asks.innerText() === '1 question for you' && !(await t.main()).includes('Nothing needs you'));
    ok('a finger can hit it', (await asks.locator('a').boundingBox()).height >= 32, JSON.stringify(await asks.locator('a').boundingBox()));
    await t.go('#/'); await t.until('every list has the same word for it', async () => { const all = await t.main(); return all.includes('asks you') && !all.includes('terminal'); });
    await t.go('#/inbox'); await asks.locator('a').click();
    await t.until('it leads to the question', async () => (await page.locator('.question').innerText()).includes('Keep the note?'));
    pi.put({ state: 'idle', asks: null, confirmation: undefined });
    await t.go('#/inbox'); await t.until('and goes with it', async () => !await asks.count() && (await t.main()).includes('Nothing needs you.'));
    return [home, f];
  },

  /// A row that goes down a long list by its arrow stays in sight.
  async movedRow(browser) {
    const { home, f, t } = await talking(browser, { terminal: true }), { page } = t; await page.setViewportSize({ width: 1280, height: 760 });
    await page.evaluate(() => sessionStorage.setItem('oms-templates', JSON.stringify(Array.from({ length: 20 }, (_, i) => `Prompt ${i} ${'with some words in it '.repeat(8)}`)))); await page.reload();
    await page.locator('.write textarea').first().waitFor(); await page.keyboard.press('Control+/'); await page.locator('#desk button').filter({ hasText: /^Templates/ }).first().click();
    await page.locator('#desk .desk-list > div').first().getByRole('button', { name: '\u2193', exact: true }).focus();
    for (let k = 0; k < 12; k++) { await page.keyboard.press('Enter'); await sleep(40); }
    const at = await page.evaluate(() => { const e = document.activeElement, r = e.getBoundingClientRect(), d = e.closest('dialog')?.getBoundingClientRect(); return { on: e.textContent, row: e.closest('.desk-list > div')?.querySelector('p').textContent.slice(0, 9), seen: Boolean(d && r.top >= d.top && r.bottom <= d.bottom) }; });
    ok('the row and its arrow are in sight after twelve steps', at.on === '\u2193' && at.row === 'Prompt 0 ' && at.seen, JSON.stringify(at));
    return [home, f];
  },

  /// A key held down presses a button once, and a finger on a wide screen hits what it aims at.
  async oncePressed(browser) {
    const { home, one } = seeded(), code = await home.up('--terminal');
    const t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code, { viewport: { width: 1180, height: 820 }, hasTouch: true }), { page } = t;
    const project = (await t.api('/projects')).projects.find((p) => p.root === one).id; let pins = 0;
    await page.route(/\/(un)?pin$/, (r) => { pins++; return r.continue(); });
    await t.go(`#/project/${project}`); await page.getByRole('button', { name: 'Pin project' }).focus();
    for (let n = 0; n < 12; n++) { await page.keyboard.down('Enter'); await sleep(n ? 60 : 500); } await page.keyboard.up('Enter');
    await t.until('the project is pinned', async () => await page.getByRole('button', { name: 'Unpin project' }).count() === 1); ok('by one request', pins === 1, String(pins));
    await page.keyboard.press('Enter'); await t.until('the next press is one again', async () => pins === 2);
    await t.go('#/'); const links = page.locator('.home section > .title > a, .home .title > .resource-page'); await links.first().waitFor();
    const low = await links.evaluateAll((all) => all.map((a) => [a.textContent, a.getBoundingClientRect().height]).filter(([, h]) => h < 40));
    ok('links beside the headings are high enough', await links.count() > 0 && !low.length, JSON.stringify(low));
    return [home];
  },

  /// With the colours of the system a bar is still a bar, and what is chosen still stands out.
  async systemColours(browser) {
    const { home } = seeded(), code = await home.up();
    const t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code), { page } = t; await page.emulateMedia({ forcedColors: 'active' });
    // The colours along the middle of something, from left to right.
    const along = async (what) => {
      return page.evaluate(async (bytes) => {
        const image = await createImageBitmap(new Blob([new Uint8Array(bytes)], { type: 'image/png' }));
        const canvas = Object.assign(document.createElement('canvas'), { width: image.width, height: image.height }), c = canvas.getContext('2d'); c.drawImage(image, 0, 0);
        return [.1, .97].map((x) => [...c.getImageData(Math.floor(image.width * x), Math.floor(image.height / 2), 1, 1).data].join());
      }, [...await what.screenshot()]);
    };
    const bar = page.locator('progress').first(); await bar.waitFor(); await bar.evaluate((e) => { e.value = 50; });
    const [full, rest] = await along(bar); ok('a bar shows how much', full !== rest, `${full} ${rest}`);
    await bar.evaluate((e) => { e.className = 'bad'; }); const [short] = await along(bar); ok('and little of it is no colour of our own', short === full, `${short} ${full}`);
    const back = (what) => page.locator(what).first().evaluate((e) => getComputedStyle(e).backgroundColor);
    ok('the page one is on stands out', await back('.links a[aria-current]') !== await back('.links a:not([aria-current])'));
    const icon = await page.locator('.links a[aria-current] > .icon').evaluate((e) => [getComputedStyle(e).color, getComputedStyle(e.parentElement).color]); ok('with its sign', icon[0] === icon[1], icon.join(' '));
    // On the page of a project another rule takes that colour away.
    await t.go(`#/project/${(await t.api('/projects')).projects[0].id}`); await page.locator('.proj-link[aria-current=page]').first().waitFor();
    const ground = await back('.links a[aria-current]'); ok('also where a project is open', !/, 0\)$/.test(ground), ground);
    await t.go('#/projects'); await page.locator('.choice button').first().waitFor();
    ok('so does the chosen filter', await back('.choice [aria-pressed=true]') !== await back('.choice [aria-pressed=false]'));
    return [home];
  },

  /// A job that waits on a cluster is said to wait on its page too, and a stop that takes its time is told in the
  /// language of the page, once.
  async stoppedFar(browser) {
    const { home, one, ids } = seeded(), now = Math.floor(Date.now() / 1000), slurm = { job: "101", held: false, state: "PENDING", rows: [], unsure: 0 };
    const job = (more) => home.copy(ids.failed, "mwaits1", { action: "remote", status: "running", error: null, finished_at: null, task: "python train.py", remote: { id: "mwaits1", machine: "lab", project: "shop", repository: join(one, ".git"), place: "shop-0", command: "python train.py", started_at: now, seen_at: now, progress: { state: "running" }, head: null, changed: 0, commit: null, changed_there: 0, directory: null, computer: null, slurm: { ...slurm, ...more } } });
    job(); const code = await home.up();
    for (const [lang, waits, stop, yes, said, twice] of [["en", "queued", "Stop on lab…", "Stop it", "Cancel requested; Slurm still shows PENDING.", "cancel requested"], ["ko", "대기열", "lab에서 중지…", "중지", "취소 요청됨 · Slurm 상태 PENDING.", "취소 요청됨"]]) {
      job(); const t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, lang === "en" ? code : home.code("--control"), { viewport: { width: 390, height: 780 } }), { page } = t;
      await page.evaluate((lang) => localStorage.setItem("oms-appearance", JSON.stringify({ lang })), lang); await page.reload();
      await t.go("#/jobs"); const row = page.locator("main .row.job .state"); await row.waitFor();
      await t.go("#/run/mwaits1"); const head = page.locator("main .title .state").first(); await head.waitFor();
      ok(`${lang}: the page of a job says that it waits, as the list does`, await head.innerText() === waits, await head.innerText());
      const state = "cancel requested; Slurm still shows PENDING";
      await page.route("**/runs/mwaits1/stop", (r) => { job({ stopping: true, state }); return r.fulfill({ json: { result: "requested", state } }); });
      await page.getByRole("button", { name: stop, exact: true }).click(); await page.locator("dialog[open]").getByRole("button", { name: yes, exact: true }).click();
      await t.says(said);
      await page.reload(); await page.locator("main .unfold").click();
      const facts = await page.locator("main dl").first().innerText();
      ok(`${lang}: and its details tell it once`, facts.split(twice).length === 2 && (lang === "en" || !facts.includes("cancel requested")), facts);
    }
    return [home];
  },

  /// A run that was cut off counts as failed on the overview, so the failures of a project show it too. A worker
  /// that has said nothing yet is told in the language of the page.
  async cutOff(browser) {
    const { home, one, ids } = seeded();
    home.copy(ids.failed, "rcut1", { task: "Cut off half way", status: "interrupted", error: { kind: "interrupted", message: "the owner ended" } });
    home.copy(ids.live, "rlive2", { task: "Says nothing yet", activity: null });
    const code = await home.up(), t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code), { page } = t;
    await page.evaluate(() => localStorage.setItem("oms-appearance", JSON.stringify({ lang: "ko" }))); await page.reload();
    await t.go(`#/project/${(await t.api("/projects")).projects.find((p) => p.root === one).id}`);
    const row = page.locator("main .row.at", { hasText: "Says nothing yet" }); await row.waitFor();
    ok("a worker without a word is told in Korean", (await row.innerText()).includes("실행 중") && !(await row.innerText()).includes("running"), await row.innerText());
    const history = page.locator(".journal", { hasText: "실행 기록" }); await history.locator("summary").first().click();
    await history.getByRole("button", { name: "실패만 보기" }).click();
    await t.until("the others are gone", async () => await history.locator(".row", { hasText: "Review the parser" }).count() === 0, 3000);
    ok("the failures of a project show a run that was cut off", await history.locator(".row", { hasText: "Cut off half way" }).count() === 1, await history.innerText());
    return [home];
  },

  /// A project keeps its colour when another is archived, and when it is archived itself.
  async steadyColours(browser) {
    const home = new Home(); for (const name of ["alpha", "bravo", "charlie", "delta"]) home.oms(home.repo(name), "run", "Look at it", "--provider", "codex");
    const code = await home.up(), t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code), { page } = t;
    const colours = async () => { await t.go("#/projects"); const all = page.locator('main input[type="checkbox"]'); await all.waitFor(); if (!await all.isChecked()) await all.click(); await t.until("all projects are listed", async () => await page.locator("main .row .tile").count() === 4); return page.evaluate(() => Object.fromEntries([...document.querySelectorAll("main .row")].map((r) => [r.hash, r.querySelector(".tile").className]))); };
    const before = await colours(), id = Object.keys(before).find((at) => before[at] === "tile h1").split("/").at(-1);
    await t.go(`#/project/${id}`); await page.getByRole("button", { name: "Archive…" }).click(); await page.locator("dialog[open]").getByRole("button", { name: "Archive project" }).click();
    await t.until("one is archived", async () => await page.getByRole("button", { name: "Archive…" }).count() === 0);
    const after = await colours();
    ok("every project keeps its colour when one is archived", JSON.stringify(Object.entries(after).sort()) === JSON.stringify(Object.entries(before).sort()), JSON.stringify([before, after]));
    return [home];
  },

  /// The icon chosen for a project looks chosen, and what came since the last visit is told without the marks of its text.
  async projectLook(browser) {
    const { home, f, pi, t } = await talking(browser, { terminal: true, together: true }), { page } = t, desk = page.locator("#desk");
    pi.say("assistant", "Done.\n\n## What changed\n\n- `auth.js`"); await t.says("What changed");
    const tool = async (name) => { await page.keyboard.press("Control+/"); await desk.locator(`[data-tool="${name}"]`).click(); await desk.getByRole("heading", { name }).waitFor(); };
    await tool("Since last visit"); const last = await desk.locator(".desk-list button").last().innerText();
    ok("a reply is told without its marks", last.endsWith("Done. What changed - auth.js"), last);
    await page.keyboard.press("Escape"); await tool("Project style"); await desk.getByRole("button", { name: "agents" }).click();
    const looks = (on) => desk.locator(`.tools button[aria-pressed=${on}]`).first().evaluate((e) => { const s = getComputedStyle(e); return `${s.color} ${s.borderColor}`; });
    ok("the chosen icon of a project looks chosen", await looks(true) !== await looks(false), await looks(true));
    return [home, f];
  },

  /// On a phone a field keeps room for its words next to the buttons of its line.
  async fieldRoom(browser) {
    const { home, f, t } = await talking(browser, { terminal: true, together: true }), { page } = t, desk = page.locator("#desk");
    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 780 });
      for (const [name, field] of [["Compare sessions", "select"], ["Saved conversations", "input"], ["Git & PRs", "input"]]) {
        await page.keyboard.press("Control+/"); await desk.locator(`[data-tool="${name}"]`).click(); await desk.locator(`.tools > ${field}`).first().waitFor();
        const wide = await desk.locator(`.tools > ${field}`).evaluateAll((all) => all.map((e) => Math.round(e.getBoundingClientRect().width)));
        ok(`${name} at ${width}`, wide.length && Math.min(...wide) >= 140, wide.join());
        await page.keyboard.press("Escape");
      }
      await page.keyboard.press("Control+/"); await desk.locator('[data-tool="Task progress"]').click();
      if (width === 390) { await desk.locator("form input").first().fill("Mend the login"); await page.keyboard.press("Enter"); }
      const card = desk.locator(".task-board article").first(); await card.waitFor();
      const [tall, narrow] = await card.evaluate((e) => [e.offsetHeight, Math.min(...[...e.querySelectorAll("button")].map((b) => b.offsetWidth))]);
      ok(`a card of the board at ${width} keeps to one line, with buttons a finger can hit`, tall < 110 && narrow >= 40, `${tall} ${narrow}`);
      await page.keyboard.press("Escape");
    }
    return [home, f];
  },

  /// What is taken out of the templates can be put back, and the saved conversations say what was done to them.
  async takenOut(browser) {
    const { home, f, t } = await talking(browser, { terminal: true, together: true }), { page } = t, desk = page.locator("#desk"); page.on("dialog", (d) => d.accept());
    const tool = async (name) => { await page.keyboard.press("Control+/"); await desk.locator(`[data-tool="${name}"]`).click(); }, press = (name) => desk.getByRole("button", { name, exact: true }).first().click();
    const said = (words) => t.until(words, async () => (await desk.getByRole("status").innerText()).startsWith(words), 2000);
    await tool("Templates"); for (const words of ["first one", "second one"]) { await desk.locator("textarea").fill(words); await press("Save"); }
    await press("Remove"); await said("Removed."); await press("Undo");
    ok("a template that was removed comes back to its place", (await desk.locator(".desk-list p").allInnerTexts()).join() === "first one,second one", await desk.locator(".desk-list").innerText());
    await page.keyboard.press("Escape"); await tool("Saved conversations"); await desk.getByText("Nothing here.").waitFor();
    for (const [name, words] of [["Save loaded text", "Saved in this tab."], ["Move to trash", "Moved to trash."], ["Trash", "Moved to trash."], ["Restore", "Restored."], ["Archive", "Restored."], ["Move to trash", "Moved to trash."], ["Trash", "Moved to trash."], ["Delete permanently", "Deleted."]]) { await press(name); await said(words); }
    return [home, f];
  },

  /// Git names a file that is not English as people wrote it, and it can be staged like any other.
  async namedFiles(browser) {
    const { home, f, t } = await talking(browser, { terminal: true }), { page } = t, desk = page.locator("#desk"); page.on("dialog", (d) => d.accept());
    const root = (await t.api("/projects")).projects.find((p) => p.name === "shop").root; writeFileSync(join(root, "새 글.md"), "하나\n"); writeFileSync(join(root, "메모.md"), "둘\n"); mkdirSync(join(root, "새 폴더")); writeFileSync(join(root, "새 폴더/a.md"), "셋\n");
    await page.keyboard.press("Control+/"); await desk.locator('[data-tool="Git & PRs"]').click(); await desk.getByText("Select file to stage").click();
    const names = await desk.locator("details[open] .desk-list button").allInnerTexts();
    ok("every new file can be picked by its name", names.join() === "메모.md,새 글.md", names.join());
    await desk.getByRole("button", { name: "새 글.md" }).click(); await desk.getByRole("button", { name: "Stage this file" }).click(); await desk.getByText("Staged 새 글.md").waitFor();
    await desk.getByRole("button", { name: "Refresh Git" }).click(); await t.until("its change is told by its name", async () => (await desk.textContent()).includes("새 글.md : +1"), 3000);
    return [home, f];
  },

  /// A change that later edits keep from being undone, and the pages of what is gone, in Korean.
  async undoKo(browser) {
    const { home, one, ids } = seeded(); home.copy(ids.asked, ids.live, {}); const code = await home.up();
    const t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code), { page } = t; t.quiet = true;
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' }))); await page.reload();
    const project = (await t.api('/projects')).projects.find((p) => p.name === 'shop').id, { tree } = await t.api(`/runs/${ids.patch}/patch`);
    await page.evaluate(async ([id, body]) => (await import('/api.js')).act(`/runs/${id}/apply`, body), [ids.patch, { project, tree, dry_run: false }]);
    writeFileSync(join(one, 'a.txt'), 'quite other words\n');
    await t.go(`#/change/${project}/${(await t.api(`/projects/${project}/changes`)).changes[0].id}`); await page.locator('main button', { hasText: '되돌리기 검토' }).click();
    await t.until('why a change cannot be undone', async () => (await t.main()).includes('그 뒤에 같은 위치가 수정되어 되돌릴 수 없습니다: a.txt'), 5000);
    for (const [path, name] of [['run', '실행'], ['project', '프로젝트'], ['machine', '머신']]) {
      await t.go(`#/${path}/gone1`); await t.until(`the title of a ${path} that is gone`, async () => (await page.locator('main .title').first().innerText()).split(/\s+/).join(' ') === `${name} gone1`, 5000);
    }
    return [home];
  },

  /// A row that is opened right after the list was moved: Back finds the same place.
  async listPlace(browser) {
    const { home, ids } = seeded(); for (let i = 0; i < 21; i++) home.copy(ids.patch, `rplace${i}`, { task: `Change number ${i}` });
    const code = await home.up(), t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code, { viewport: { width: 390, height: 780 } }), { page } = t;
    await t.go('#/inbox'); await page.locator('main a.row').nth(20).waitFor();
    for (const y of [700, 300]) {
      const href = await page.evaluate(async (y) => {
        scrollTo(0, y); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        const row = [...document.querySelectorAll('main a.row')].find((a) => a.getBoundingClientRect().top > 200); row.click(); return row.hash;
      }, y);
      await t.until(`the row at ${y} opens`, () => page.evaluate((href) => location.hash === href && !document.querySelector('main a.row'), href));
      await page.goBack(); await t.until(`Back finds ${y}`, () => page.evaluate((y) => location.hash === '#/inbox' && Math.abs(scrollY - y) < 2, y), 3000);
    }
    return [home];
  },

  /// Lines as wide as the terminal stay in their rows when it gets narrower.
  async narrowTerm(browser) {
    const { home, f, t } = await talking(browser, { terminal: true, together: true }), { page } = t, pane = 'a'.repeat(32); let cols = 80, rows = 24;
    await page.route('**/projects/*/terminal', (r) => {
      const d = r.request().postDataJSON(); if (d.action === 'resize') ({ cols, rows } = d);
      return r.fulfill({ json: d.action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq: 0 }] } : { result: 'ok', program: 'shell', pane, seq: 0, screen: Array.from({ length: rows }, (_, i) => `${i + 1} `.padEnd(cols, 'x')).join('\n'), cols, rows, x: 1, y: 1, cursor: true, bracketed: true } });
    });
    await page.setViewportSize({ width: 1280, height: 800 }); await t.go('#/session/s-open'); await page.locator('.top').getByRole('button', { name: 'Terminal', exact: true }).first().click();
    const last = () => page.evaluate(() => parseInt([...document.querySelectorAll('.xterm-rows > div')].at(-1)?.textContent));
    await t.until('the last line is there', async () => await last() === rows); const wide = cols;
    await page.setViewportSize({ width: 360, height: 800 }); await t.until('also when it is narrower', async () => cols < wide && await last() === rows);
    return [home, f];
  },

  /// Real server, fake official CLIs. No tmux or terminal protocol in a chat.
  async apps(browser) {
    const home = new Home({terminal:true}), root = home.repo('shop');
    home.oms(root,'run','hello','--provider','codex'); home.oms(root,'status','--json');
    const code = await home.up('--terminal'), t = await Tab.open(browser, `http://127.0.0.1:${home.port}`,code), {page} = t;
    const id = (await t.api('/projects')).projects[0].id;
    const tty = [], calls = [];
    page.on('request',r => {
      if (r.url().endsWith('/terminal')) tty.push(r.postDataJSON().action);
      if (r.url().endsWith('/direct')) calls.push(r.postDataJSON());
    });
    for (const program of ['claude','agy','codex']) {
      await t.go(`#/chat/${id}/${program}`);
      const chat = page.locator(`.web-cli [data-cli=${program}]`), input = chat.locator('textarea');
      await input.fill(`Review the ${program} change`); await input.press('Enter');
      await chat.locator('.assistant .report').waitFor({timeout:10000});
      const url = page.url();
      if (program === 'claude') await page.route(/\/api\/v1\/runs\/[^/?]+$/, async route => {
        const response = await route.fetch(), json = await response.json();
        json.chat_pid = 73521; json.run.status = 'running';
        await route.fulfill({response,json});
      },{times:1});
      await page.locator(`#switcher a[href="${new URL(url).hash}"] + .session-more`).click({timeout:4000});
      const identity = page.locator('#desk[open] .session-identity');
      if (program === 'claude') await t.until('active PID and model; rename remains enabled',async () => {
        const desk = page.locator('#desk[open]');
        return (await identity.innerText()).startsWith('PID 73521 · claude/') && await desk.getByText('Rename session',{exact:true}).isEnabled() && await desk.getByText('Close session',{exact:true}).isDisabled() && await desk.getByText('Delete chat',{exact:true}).isDisabled();
      });
      await t.until(`${program} sidebar shows the last model without an expired process ID`, async () => {
        const text = await identity.innerText();
        return text.startsWith(`Idle · ${program}/`) && !text.endsWith('/Auto') && await page.locator('#desk[open]').getByText('Close session',{exact:true}).isEnabled();
      });
      await page.keyboard.press('Escape');
      ok(`${program} uses its own writing CLI`,calls.at(-2)?.provider===program && calls.at(-2)?.write && !tty.length);
      const raw = readFileSync(join(home.dir,`task.${program}`),'utf8').trimEnd();
      const content = program === 'codex' ? raw : JSON.parse(raw).message.content;
      ok(`${program} gets only the original message`,content===`Review the ${program} change`);
      await t.go(`#/project/${id}`); await t.go(`#/chat/${id}/${program}`);
      await chat.locator('.assistant .report').waitFor({timeout:5000});
      ok(`${program} reopens the same chat`,page.url()===url && /[a-f0-9]{24}$/.test(url));
      const prior = calls.at(-2), beforeResume = calls.length;
      await input.fill('/new'); await input.press('Enter');
      await chat.locator('.cli-intro').waitFor({timeout:4000});
      await input.fill('/resume'); await input.press('Enter');
      const resume = page.locator('#desk[open] .desk-list button');
      await resume.first().waitFor({timeout:3000});
      ok(`${program} lists only matching chats`,await resume.count() === 1 && (await resume.innerText()).includes(prior.chat.slice(-6)));
      await resume.first().click();
      await chat.locator('.assistant .report').waitFor({timeout:5000});
      await input.fill('/continue'); await input.press('Enter');
      ok(`${program} resumes without sending, continuation is an editable draft`, page.url()===url && (await input.inputValue()).includes('verify the result') && calls.length===beforeResume && !tty.length);
      await input.fill('Continue with the same CLI'); await input.press('Enter');
      await t.until(`${program} returns the second reply`,async () => (await chat.locator('.assistant .report').count()) === 2,10000);
      const next = calls.at(-2);
      ok(`${program} continues its own session`,next.chat===prior.chat && next.provider===program && !!next.previous && !next.after_success);
      const sent = readFileSync(join(home.dir,`task.${program}`),'utf8').trimEnd();
      const follow = program === 'codex' ? sent : JSON.parse(sent).message.content;
      ok(`${program} passes the follow-up with history only for a fresh agy shell`,program === 'agy'
        ? follow.includes('Review the agy change') && follow.endsWith('Continue with the same CLI')
        : follow === 'Continue with the same CLI');
    }
    ok('only explicit sends start runs',calls.filter(c => c.action==='start').length===6 && !tty.length);
    await t.go(`#/chat/${id}/claude/new`);
    const direct = page.getByRole('button',{name:'Work directly in project'});
    page.once('dialog', d => d.dismiss()); await direct.click();
    ok('declining leaves the original workspace untouched',await direct.isVisible() && !existsSync(join(root,'made-by-claude')));
    page.once('dialog', d => d.accept()); await direct.click();
    const box = page.locator('.web-cli [data-cli=claude] textarea');
    await box.fill('FAKE=edit'); await box.press('Enter');
    await t.until('direct Claude changes the registered project',async () => existsSync(join(root,'made-by-claude')) && await page.locator('.web-cli .assistant .report').count() === 1);
    ok('direct chat is labelled and not a patch or terminal',await page.locator('.cli-scope').isVisible() && !await page.locator('.cli-changes').count() && calls.at(-2).project_chat && !tty.length);
    await page.reload(); await page.locator('.web-cli .assistant .report').waitFor({timeout:5000});
    page.once('dialog', d => d.dismiss()); await box.fill('stay in draft'); await box.press('Enter');
    ok('restoring the chat does not restore permission', await box.inputValue()==='stay in draft' && calls.filter(c => c.action==='start').length===7);
    return [home];
  },
  async openSteps(browser) {
    const { home, t, pi } = await talking(browser), { page } = t;
    for (let i = 0; i < 12; i++) { pi.say("user", `question ${i}`); pi.say("assistant", `answer ${i} ${"with some words ".repeat(60)}`); }
    pi.say("user", "do the long work"); pi.put({ state: "working" }); await t.until("the work is asked for", async () => (await page.locator("main").innerText()).includes("do the long work"));
    for (let i = 0; i < 30; i++) { pi.say("assistant", "", { calls: [{ id: `c${i}`, name: "bash", args: `command: make ${i}` }] }); pi.say("tool", "ok", { call: `c${i}`, tool: "bash" }); pi.touch(); await sleep(60); }
    const line = page.locator("main li.steps:not([hidden]) > button").last(), top = () => line.evaluate((e) => Math.round(e.getBoundingClientRect().top));
    for (const [width, height] of [[1280, 800], [390, 844]]) {
      await page.setViewportSize({ width, height }); await sleep(500); await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight)); await sleep(500);
      const box = await line.boundingBox(), was = await top(); await page.mouse.click(box.x + 20, box.y + box.height / 2); await sleep(400);
      ok(`${width}: the earlier steps open below the line that was pressed`, await line.getAttribute("aria-expanded") === "true" && Math.abs(await top() - was) < 3, `${was} ${await top()}`);
      await line.press("Enter"); await sleep(300);
    }
    return [home];
  },

  /// A sign-in outlives one answer that is lost.
  async lostLogin(browser) {
    const home = new Home({ terminal: true }), root = home.repo("shop"); home.oms(root, "status", "--json"); home.oms(root, "run", "hello", "--provider", "codex");
    const code = await home.up("--terminal"), t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code), { page } = t, id = (await t.api("/projects")).projects[0].id; t.quiet = true;
    let looks = 0, lose = false, pending = true;
    await page.route("**/api/v1/pi/login", (r) => { const { provider } = r.request().postDataJSON(); if (provider === "pending") looks++; return lose && looks === 2 ? r.abort() : r.fulfill({ json: { pending: provider === "pending" ? pending && lose : true } }); });
    await page.route("**/api/v1/pi/sign-ins", (r) => r.fulfill({ json: { api_provider: "anthropic", shared: "empty", key_providers: [["anthropic", "Anthropic Console"]], console: "not_ready", key_slots: { anthropic: ["api_key"] }, console_allowed: true, states: { anthropic: "not_ready", "openai-codex": lose ? "oauth" : "not_ready", "google-ai-ultra": "not_ready" } } }));
    await page.route("**/api/v1/projects/*/open", (r) => r.fulfill({ status: 409, json: { error: { kind: "conflict", message: "paid use is not allowed here" } } }));
    await t.go("#/"); await page.locator(".home .quota").getByRole("button", { name: "Accounts" }).click();
    const dialog = page.locator("#desk:modal"), paid = dialog.getByRole("button", { name: "New paid API session" });
    await dialog.getByRole("combobox", { name: "Project" }).selectOption({ index: 1 }); await paid.click();
    await t.until("a refused paid session says why", async () => (await dialog.innerText()).includes("paid use is not allowed here"));
    ok("… and the choice can be changed at once", await paid.isEnabled());
    await page.clock.install(); lose = true; await dialog.locator(".desk-list > div").filter({ hasText: "ChatGPT" }).getByRole("button", { name: "Sign in" }).click(); await dialog.getByText("Waiting for approval").waitFor();
    await page.clock.runFor(10_100); await t.until("a look is lost", async () => (await dialog.innerText()).includes("Checking again"));
    pending = false; await page.clock.runFor(10_100); await t.until("the sign-in is seen after a lost look", async () => (await dialog.innerText()).includes("1 of 3 accounts connected"));
    pending = true; await dialog.locator(".desk-list > div").filter({ hasText: "Google" }).getByRole("button", { name: "Sign in" }).click(); await dialog.getByText("Waiting for approval").waitFor();
    for (let i = 0; i < 34; i++) { await page.clock.runFor(10_100); await sleep(30); }
    ok("when it no longer looks, it says so", (await dialog.innerText()).includes("No longer checking"), await dialog.innerText());
    return [home];
  },

  /// What Tab reaches is in view as a whole. Firefox by itself leaves a row where a part of it shows.
  async tabbedRows(browser) {
    const { home, ids } = seeded(); for (let i = 0; i < 16; i++) home.copy(ids.patch, `rtab${i}`, { task: `Change number ${i}` });
    const code = await home.up(), t = await Tab.open(browser, `http://127.0.0.1:${home.port}`, code, { viewport: { width: 1280, height: 620 } }), { page } = t;
    await t.go('#/inbox'); await page.locator('main a.row').nth(15).waitFor();
    const cut = () => page.evaluate(() => { const r = document.activeElement.getBoundingClientRect(); return document.activeElement.matches('main a.row') ? Math.round(Math.max(0, -r.top, r.bottom - innerHeight)) : null; });
    for (const key of ['Tab', 'Shift+Tab']) {
      const cuts = []; for (let i = 0; i < 60 && cuts.length < 14; i++) { await page.keyboard.press(key); await sleep(60); const by = await cut(); if (by !== null) cuts.push(by); }
      ok(`${key} brings every row into view`, cuts.length > 9 && cuts.every((by) => by < 3), cuts.join());
    }
    // Put back without a scroll after the wheel, as a redraw does, the focus does not pull the page to it.
    await page.keyboard.press('Tab'); await sleep(60); await page.evaluate(() => { const e = document.activeElement; scrollTo(0, scrollY > 300 ? 0 : 600); e.blur(); e.focus({ preventScroll: true }); });
    const went = await page.evaluate(() => scrollY); await sleep(100); ok('a focus that is put back does not scroll', await page.evaluate(() => scrollY) === went, `${went} ${await page.evaluate(() => scrollY)}`);
    const row = page.locator('main a.row').nth(6), top = () => row.evaluate((e) => Math.round(e.getBoundingClientRect().top));
    await row.evaluate((e) => scrollBy(0, e.getBoundingClientRect().bottom - innerHeight - 20)); await sleep(300); const from = await top(); const { x } = await row.boundingBox();
    await page.mouse.move(x + 40, from + 8); await page.mouse.down(); await sleep(150); ok('and a press moves nothing', await top() === from, `${from} ${await top()}`); await page.mouse.move(2, 2); await page.mouse.up();
    return [home];
  },


  /// Small things that only a look at the windows showed.
  async windowLines(browser) {
    const { home, f, t } = await talking(browser, { terminal: true, together: true }), { page } = t;
    await page.setViewportSize({ width: 800, height: 640 });
    const open = async (name) => { await t.go('#/projects'); await t.go('#/session/s-open'); await page.locator('.talk .down').first().click(); await page.locator('#about').getByRole('button', { name: 'Conversation tools' }).click(); await page.locator('#desk').getByRole('button', { name, exact: true }).click(); };
    await open('Compare sessions');
    const off = await page.locator('#desk label', { hasText: 'Live' }).evaluate((label) => { const r = document.createRange(); r.selectNodeContents(label.lastChild); const a = r.getBoundingClientRect(), b = label.querySelector('input').getBoundingClientRect(); return Math.abs(a.top + a.height / 2 - b.top - b.height / 2); });
    ok('a box stands at the height of its words', off < 3, off); await page.keyboard.press('Escape');
    await open('Task progress'); const tops = await page.locator('#desk .task-board > section').evaluateAll((all) => all.map((e) => Math.round(e.getBoundingClientRect().top)));
    ok('the four states of the board stand in one row', tops.length === 4 && new Set(tops).size === 1, tops.join()); await page.keyboard.press('Escape');
    await open('Git & PRs'); const empty = page.locator('#desk').getByText('Nothing staged', { exact: true }); await empty.waitFor();
    ok('that nothing is staged is said in words, not in code', await empty.evaluate((e) => getComputedStyle(e).fontFamily === getComputedStyle(document.body).fontFamily));
    return [home, f];
  },

  /// A login clears the storage of the whole address. What was written in any tab stays.
  async twoTabs(browser) {
    const { home, f, t, pis, project } = await talking(browser, { together: true }); const { page } = t;
    const box = page.locator(".write textarea").first(), value = () => box.inputValue();
    const enter = (tab) => { const code = home.code("--control"); return Promise.all([tab.waitForResponse((r) => r.url().endsWith("/api/v1/login")), tab.goto(`${f.base}/#login=${code}`)]); };
    await box.fill("a long thought");
    await page.evaluate((p) => { sessionStorage.setItem(`oms-notes ${p}`, '"a note"'); sessionStorage.setItem(`oms-outbox ${p}`, '["later"]'); }, project);
    const mine = () => page.evaluate((p) => [sessionStorage.getItem(`oms-notes ${p}`), sessionStorage.getItem(`oms-outbox ${p}`)].join(" "), project);
    const other = await t.context.newPage(); await enter(other);
    await sleep(600); ok("the login of another tab leaves the notes here", await mine() === '"a note" ["later"]', await mine());
    await page.reload(); await box.waitFor();
    await t.until("and the draft, over a reload", async () => await value() === "a long thought", 3000);
    ok("nothing was sent", pis.every((p) => !p.got.length)); await other.close();
    return [home, f];
  },
  async teamdesk(browser) {
    const { home, f, t, pi, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    const names = teamChats(pis, f);
    pis[4].put({ state: 'asking' });
    for (const p of pis.slice(3, 5)) {
      p.say('assistant', '', { calls: [{ id: 'editing', name: 'edit', args: 'path: a.txt' }] });
      p.say('tool', 'edited', { tool: 'edit', call: 'editing' });
    }
    await page.route('**/runs?session=s-open', route => route.fulfill({ json: { next: null, runs: [
      { id: 'rdesk', session: 's-open', status: 'succeeded', task: 'Review mobile layout', model: 'mock', provider: 'codex', created_at: 1234, started_at: 1234, finished_at: 1235 },
    ] } }));
    const terminal = [];
    let seq = 0, cols = 80, rows = 24;
    await page.route('**/projects/*/terminal', (route) => {
      const body = route.request().postDataJSON(); terminal.push(body.action);
      const pane = 'b'.repeat(32);
      if (body.action === 'resize') { cols = body.cols; rows = body.rows; }
      return route.fulfill({ json: body.action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq }] } :
        { result: 'ok', pane, seq, screen: 'demo $', program: 'shell', x: 6, y: 0, cols, rows } });
    });
    let goalState = 'active';
    await page.route('**/sessions/s-open?limit=50*', async (route) => {
      const response = await route.fetch(), json = await response.json();
      json.session.goal = { state: goalState, deadline: Math.floor(Date.now() / 1000) + 3600, objective: '분할 화면에서 모든 세션의 작업 상태 확인', verified: 2, total: 5, turns: 7, max_turns: 30, max_workers: 3 };
      await route.fulfill({ response, json });
    });
    await page.setViewportSize({ width: 1860, height: 1050 });
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate((panes) => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id, tools: [{ id: panes[0].id, tab: 'terminal' }] }])), panes.slice(0, 2));
    const late = async route => { await sleep(1200); await route.continue(); };
    await page.route('**/api/v1/overview*', late);
    await page.reload(); await page.locator('.split-tool').waitFor();
    ok('a late overview does not put Project in place of the saved terminal', await page.locator('.split-tool').evaluateAll(all => all.map(el => el.dataset.tool).join()) === 'terminal');
    await page.unroute('**/api/v1/overview*', late); terminal.length = 0;
    await page.evaluate((panes) => {
      localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' }));
      sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }]));
    }, panes);
    await page.reload();
    const grid = page.locator('.with-splits'), chats = grid.locator('.talk');
    let tool = grid.locator('[data-tool=agents]');
    await t.until('six real chats restored in a 3 by 2 grid', async () => await chats.evaluateAll((els) => els.length === 6 && new Set(els.map((el) => Math.round(el.getBoundingClientRect().x))).size === 3 && new Set(els.map((el) => Math.round(el.getBoundingClientRect().y))).size === 2 && els.every((el) => el.clientHeight > 300 && el.scrollWidth <= el.clientWidth + 1)));
    await t.until('goal is visible without opening agents', async () => (await grid.locator('.chat-goal').innerText()).includes('2/5'));
    await grid.locator('.split-add').click();
    ok('six is the chat cap and no terminal opens automatically', await page.locator('.split-choices .search-chats').isDisabled() && !terminal.length);
    await page.keyboard.press('Escape');
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-six.png') });
    await page.setViewportSize({ width: 1120, height: 660 });
    await sleep(300); // Pressed while the size still changes, Playwright scrolls the chat itself and it is not followed.
    await grid.locator('.chat-goal summary').click();
    await t.until('goal can be read, folded and opened in Agents without covering the short split composer', () => grid.locator('.chat-goal').evaluate(el => {
      const pane = el.closest('.talk');
      return el.open && [el.querySelector('summary'), el.querySelector('button'), pane.querySelector('.write textarea')].every(node => {
        const r = node.getBoundingClientRect();
        return node.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      });
    }));
    await page.setViewportSize({ width: 1860, height: 1050 });
    await grid.locator('.chat-goal button').click();
    await t.until('agents pane keeps six chats mounted', async () => await tool.locator('.agent-search').isVisible() && await chats.count() === 6);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-dock.png') });
    const wide = page.viewportSize();
    await page.setViewportSize({ width: 390, height: 790 });
    const agentSearch = tool.locator('.agent-search');
    await agentSearch.fill('mobile');
    await page.setViewportSize({ width: 390, height: 265 });
    await t.until('agent search stays above the keyboard', () => agentSearch.evaluate(e => e === document.activeElement && e.getBoundingClientRect().bottom <= innerHeight && e.getBoundingClientRect().top >= e.closest('.console-body').getBoundingClientRect().top));
    await page.setViewportSize({ width: 390, height: 790 });
    await tool.locator('.dismiss').focus(); await page.keyboard.press('g'); await page.keyboard.press('6');
    await t.until('number chord skips the phone tool and selects chat six', async () => await chats.last().locator('h1:focus').count() === 1 && await chats.last().isVisible());
    await grid.locator('.split-tabs button').nth(1).click();
    await grid.locator('.split-tabs button').last().click();
    await t.until('hidden phone tool keeps its owner and filter', async () => (await tool.getAttribute('aria-label')).includes(names[0]) && await agentSearch.inputValue() === 'mobile');
    await grid.locator('.split-tabs button').nth(1).click();
    const activeChat = chats.filter({ visible: true });
    await activeChat.locator('textarea').press('Escape'); await page.keyboard.press('Escape');
    ok('Escape on a phone focuses the hidden tool tab without closing it', await tool.count() === 1 && !await tool.isVisible() && await chats.count() === 6 && await grid.locator('.split-tabs button').last().evaluate(el => el === document.activeElement));
    await page.setViewportSize(wide);
    await tool.locator('.dismiss').click(); await grid.locator('.chat-goal summary').click();
    await chats.nth(1).locator('.split-expand').click();
    await t.until('one conversation expanded', async () => await activeChat.count() === 1);
    await page.keyboard.press('g'); await page.keyboard.press('4');
    await t.until('number chord preserves focus mode', async () => await activeChat.count() === 1 && await chats.nth(3).locator('h1:focus').count() === 1);
    await page.keyboard.press('g'); await page.keyboard.press('2');
    await page.keyboard.press('Escape');
    await t.until('Escape restores grid and focus without ungrouping', async () => await activeChat.count() === 6 && await chats.nth(1).locator('h1:focus').count() === 1);
    await splitAction(page);
    const cards = page.locator('.split-roster article');
    await t.until('one board card per session, no tool duplicate', async () => await cards.count() === 6 && (await cards.first().innerText()).includes('2/5'));
    ok('the team board includes the deadline for the right session only', await cards.locator('.board-goal').filter({ hasText: '마감' }).count() === 1);
    ok('split controls precede all chats in keyboard order', await grid.evaluate(el => !!(el.querySelector('.split-bar').compareDocumentPosition(el.querySelector('.talk')) & Node.DOCUMENT_POSITION_FOLLOWING)));
    await cards.nth(1).locator(':scope > button').press('Enter');
    ok('keyboard selection on board lands on chosen heading with a focus ring', await grid.locator('[data-session=s-other] h1').evaluate(el => document.activeElement === el && getComputedStyle(el).outlineStyle !== 'none'));
    await splitAction(page);
    for (let i = 0; i < 2; i++) {
      await cards.nth(i).locator('input').first().fill(names[i]);
      await cards.nth(i).locator('input').last().fill(i ? 'web/ui/app.css' : 'web/ui');
    }
    const draft = cards.nth(1).locator('.tools button').last();
    ok('overlapping folder warns and blocks duplicate draft', await draft.isDisabled() && await cards.nth(0).locator('.bad').count() === 1 && await cards.nth(1).locator('.bad').count() === 1);
    ok('shared edits warn on the two other cards', await cards.nth(3).locator('.bad').count() === 1 && await cards.nth(4).locator('.bad').count() === 1);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-board.png') });
    await cards.nth(1).locator('input').last().fill('docs/web.md'); await draft.click();
    const peer = grid.locator('[data-session=s-other]');
    await t.until('worker request goes only to the chosen draft', async () => (await peer.locator('.write textarea').inputValue()).includes('docs/web.md') && !pis.some((p) => p.got.length));
    await peer.locator('.top [data-tab=agents]').click();
    await t.until('companion also opens its own side panel', async () => await tool.locator('.console').isVisible() && (await tool.getAttribute('aria-label')).includes(names[1]));
    const boardPane = tool, pin = tool.locator('[data-action=pin]');
    tool = grid.locator('[data-tool=terminal]');
    await pin.click(); await chats.first().locator('.write textarea').click();
    await page.keyboard.press('Control+Backquote');
    await t.until('temporary terminal belongs to the selected chat', async () => await tool.locator('.xterm').isVisible() && await tool.locator('.share-screen:enabled').count() === 1 && (await tool.locator('.shell-owner').textContent()).includes(names[0]));
    await chats.first().locator('.write textarea').click();
    await page.keyboard.press('Control+Backquote');
    await t.until('returning to the same temporary terminal keeps it open', async () => await tool.locator('.term-view').isVisible() && await tool.evaluate(el => el.classList.contains('chosen')));
    for (const [width, height] of [[390, 265], [640, 220], [812, 255]]) {
      await page.setViewportSize({ width, height });
      await t.until('terminal, warnings and tabs fit above a short keyboard at ' + width, async () => (await tool.locator('.term-view').boundingBox())?.height >= 60 && await tool.locator('.dismiss').isVisible() && await grid.locator('.split-tabs').isVisible() && await grid.locator('.split-attention').evaluate(e => e.clientWidth && e.children.length === 2 && e.scrollWidth <= e.clientWidth));
      if (opt.out && width === 640) await page.screenshot({ path: join(opt.out, 'terminal-short.png') });
    }
    await page.setViewportSize(wide);
    await page.keyboard.press('Control+Backquote');
    await t.until('terminal toggle preserves the pinned board, not its composer', async () => await pin.getAttribute('aria-pressed') === 'true' && (await boardPane.getAttribute('aria-label')).includes(names[1]) && await chats.first().locator('textarea:focus').count() === 1);
    await pin.click(); await peer.locator('.top [data-tab=agents]').click();
    await page.keyboard.press('Control+Backquote');
    await t.until('shortcut opens the companion project terminal', async () => await tool.locator('.share-screen:enabled').count() === 1 && (await tool.getAttribute('aria-label')).includes('shop'));
    await tool.locator('.shell-settings').click();
    await tool.locator('[data-action=bottom]').click();
    await t.until('terminal can use the bottom of a split workspace', async () => (await tool.boundingBox()).width > (await grid.boundingBox()).width * .9 && (await tool.boundingBox()).y > 400);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'bottom-terminal.png') });
    const trayHeight = (await tool.boundingBox()).height;
    await tool.locator('.split-resize').press('ArrowDown');
    await t.until('down shrinks the shared terminal in six chats', async () => (await tool.boundingBox()).height <= trayHeight - 15);
    await tool.locator('.shell-settings').click();
    await tool.locator('[data-action=right]').click();
    await tool.locator('.shell-settings').click();
    await t.until('return to the side without leaving the shell', async () => (await tool.boundingBox()).width < 860 && await tool.locator('.share-screen:enabled').isVisible());
    await tool.locator('.share-screen').click();
    await page.locator('#desk .shell-excerpt').waitFor({ timeout: 3000 });
    await page.locator('#desk .tools button').first().click();
    await page.locator('#desk .tools button').last().click();
    await t.until('shared terminal text targets companion without its draft', async () => pis[1].got.some((r) => r.text?.includes('demo $') && !r.text.includes('docs/web.md')) && !pi.got.length && (await peer.locator('.write textarea').inputValue()).includes('docs/web.md'));
    await page.keyboard.press('Control+Backquote');
    await t.until('same shortcut closes the terminal', async () => !await tool.count());
    await grid.locator('.split-pane[data-session=s-team-5] .split-remove').click();
    await grid.locator('.split-add').click();
    await page.locator('.split-choices [data-pane=terminal]').click();
    await t.until('terminal opens beside five chats only by request', async () => await tool.locator('.term-view').isVisible() && await chats.count() === 5 && terminal.includes('view'));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-terminal.png') });
    const returnTo = page.url().slice(page.url().indexOf('#'));
    await t.go(`#/project/${project}`);
    await page.locator('main .split-set header a').waitFor();
    terminal.length = 0;
    await t.go(returnTo);
    await t.until('split restores the existing terminal with five chats, never launching a shell', async () =>
      await tool.locator('.xterm').isVisible() && await chats.count() === 5 && terminal[0] === 'shells' && terminal.includes('view') && !terminal.includes('open'));
    terminal.length = 0;
    await page.reload();
    await t.until('five-chat reload resumes the shell without a launch', async () => await tool.locator('.xterm').isVisible() && terminal.includes('view') && !terminal.includes('open'));
    await page.route('**/projects/*/terminal', r => r.fulfill({ json:{ result:'ok', shells:[] } }));
    await page.reload();
    await t.until('after a server restart no empty terminal takes up a tile', async () => await chats.count() === 5 && await boardPane.isVisible() && !await tool.count());
    await boardPane.locator('.dismiss').click();
    await boardPane.waitFor({state:'detached'});
    await t.go(`#/project/${project}`);
    await t.until('five chats in project group and one outside', async () => await page.locator('main .split-set a.session').count() === 5 && await page.locator('main a.session').count() === 6);
    await page.setViewportSize({ width: 390, height: 844 });
    if (opt.out) await page.screenshot({ path: join(opt.out, 'project-phone.png') });
    goalState = 'paused';
    await page.locator('main .split-set header a').click();
    await t.until('phone reopens only conversations, never a shell', async () => await chats.count() === 5 && !await tool.count() && await chats.filter({ visible: true }).count() === 1);
    await t.until('paused goal keeps verified progress on a phone', async () => (await grid.locator('.chat-goal.paused summary').textContent()).includes('일시정지') && await grid.locator('.chat-goal progress').evaluate((el) => el.value === 2 && el.max === 5));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'goal-phone.png') });
    const settings = grid.getByRole('button', { name: /분할 설정/ });
    await settings.click();
    await page.locator('#desk').getByRole('button', { name: '주기 갱신 중지' }).click();
    await page.keyboard.press('Escape');
    await page.setViewportSize({ width: 320, height: 640 });
    ok('periodic pause visible outside options', await settings.evaluate(el => el.hasAttribute('data-paused') && el.getAttribute('aria-label').includes('중지') && el.getBoundingClientRect().right <= innerWidth));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'paused-split.png') });
    await settings.click();
    await page.locator('#desk').getByRole('button', { name: '주기 갱신 재개' }).click();
    await page.keyboard.press('Escape');
    ok('resume clears paused indication', !await settings.evaluate(el => el.hasAttribute('data-paused')));
    const field = grid.locator('.talk:visible .write textarea');
    await field.focus();
    for (const [width, height] of [[640, 220], [812, 255]]) {
      await page.setViewportSize({ width, height });
      await t.until(`room above the focused composer at ${width}x${height}`, () => field.evaluate(el => {
        const talk = el.closest('.talk'), top = talk.querySelector('.top');
        const edge = top.clientHeight ? top.getBoundingClientRect().bottom : talk.getBoundingClientRect().top;
        return document.activeElement === el && el.getBoundingClientRect().bottom <= innerHeight && el.getBoundingClientRect().top - edge >= 40 && document.querySelector('.split-tabs [aria-pressed=true]').clientWidth > 0;
      }));
      if (opt.out) await page.screenshot({ path: join(opt.out, `short-${width}.png`) });
    }
    await field.blur();
    await page.setViewportSize({ width: 390, height: 844 });
    await grid.locator('.talk:visible .top [data-tab=agents]').click();
    tool = grid.locator('[data-tool=agents]');
    await t.until('phone panel leaves session tabs usable', async () => await tool.isVisible() && await tool.evaluate((el) => el.getBoundingClientRect().top >= document.querySelector('.split-tabs').getBoundingClientRect().bottom));
    for (const width of [780, 980, 1240]) {
      await page.setViewportSize({ width, height: 800 });
      await t.until(`tiled tool clears split navigation at ${width}`, () => tool.evaluate(el => {
        const nav = [...document.querySelectorAll('.split-bar,.split-tabs')].filter(n => n.clientWidth);
        const rect = el.getBoundingClientRect();
        return rect.height > 165 && nav.every(n => { const r = n.getBoundingClientRect(); return r.bottom <= rect.top || r.right <= rect.left; });
      }));
    }
    await page.setViewportSize({ width: 390, height: 844 });
    await grid.locator('.split-tabs button').first().click();
    ok('switching back from mobile panel preserves all sessions', await chats.count() === 5 && !await tool.isVisible());
    await splitAction(page);
    await page.route('**/sessions/s-open?limit=50*', async route => {
      const response = await route.fetch(), json = await response.json();
      json.session.boot = 'different'; await route.fulfill({ response, json });
    });
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await t.until('replaced session no longer presents its old goal as current', async () => (await cards.first().innerText()).includes('연결 안 됨') && !await grid.locator('.chat-goal').count() && !await cards.locator('.board-goal').filter({ hasText: '2/5' }).count());
    return [home, f];
  },

  async split(browser) {
    const { home, f, t, pi, pis } = await talking(browser, { together: true });
    const { page } = t;
    const other = pis[1];
    other.put({ name: "Release notes", state: "idle", model: "second/model" });
    other.say("assistant", "", { calls: [{ name: "read", id: "read-change", args: "path: CHANGELOG.md" }] });
    other.say("tool", "private fixture output shown only on expand", { call: "read-change", tool: "read" });
    other.say("assistant", "## Notes\n\nReview the changelog, then check the release branch.");
    for (let i = 0; i < 2; i++) {
      const extra = new Pi({ ...pi.row, id: `s-extra-${i}`, boot: `f0f0f0f${i}`, name: i ? "Review" : "Tests", pid: 4250 + i, state: "working" });
      extra.say("assistant", `Task ${i + 1} in progress`); pis.push(extra); f.join(extra);
    }
    pi.entries.unshift({ ...pi.entries.at(-1), id: 'e0', text: 'Earlier answer.\n\n'.repeat(130) + 'Before slash split' });
    await page.reload(); await t.says("Which file is it?");
    const dialog = page.locator(".with-splits"), main = page.locator(".talk .write textarea").first();
    await main.evaluate((el) => { window.originalComposer = el; });
    const open = async () => {
      await page.locator(".talk .down").click();
      await page.locator("#about").getByRole("button", { name: "Split chat" }).click();
    };
    const close = () => splitAction(page, '[aria-label="Close split chat"]');
    await t.says("Before slash split");
    await t.until('start at the end of a long thread', () => page.evaluate(() => scrollY > innerHeight));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-header.png') });
    await main.fill("/split"); await main.press("Enter");
    await dialog.waitFor({ timeout: 3500 });
    const group = page.locator('#switcher .split-group');
    const grouped = group.locator('.proj-session');
    await t.until('both split sessions appear together inside their project with normal actions', async () => await grouped.count() === 2 && await group.locator('.session-more').count() === 2 && await page.locator('#switcher > div:has(> .proj-link) > .split-group').count() === 1);
    await grouped.last().click();
    await t.until('group focuses the companion without navigating', async () => await grouped.last().getAttribute('aria-current') === 'page' && await dialog.locator('.split-pane h1:focus').count() === 1);
    const selected = page.locator('.projs .proj-session[aria-current="page"]');
    const peerHref = '#/session/' + await dialog.locator('.split-pane').getAttribute('data-session');
    await dialog.locator(':scope > .talk .entries .assistant').last().locator('.report').first().click();
    await t.until('a message click selects the main session once', async () => await selected.getAttribute('href') === '#/session/s-open' && await page.locator('.projs a[href="#/session/s-open"]').count() === 1);
    await dialog.locator('.split-pane .talk').click({ position: { x: 6, y: 115 } });
    await t.until('clicking companion whitespace selects the companion once', async () => await page.locator(`.projs a[href="${peerHref}"]`).count() === 1 && await selected.getAttribute('href') === peerHref && await group.locator('.split-scope').innerText() === 'shop' && !await group.locator('.split-project').count());
    if (opt.out) await page.screenshot({ path: join(opt.out, "split-typed.png") });
    const visible = await dialog.evaluate((el) => [el, el.querySelector('.talk'), el.querySelector('.split-pane'), el.querySelector('.write textarea')].map((n) => { const r = n?.getBoundingClientRect(); return r && [r.y, r.bottom, innerHeight, scrollY]; }));
    ok('typing /split keeps the panes and composer on screen', visible.every((r) => r && r[1] > 0 && r[0] < r[2]), JSON.stringify(visible));
    await dialog.locator('.split-pane textarea').fill('Keep companion');
    await t.go('#/projects');
    await t.until('saved group stays under its project without duplicate sessions', async () => !await dialog.count() && await grouped.count() === 2 && await group.locator('.session-more').count() === 2 && await page.locator('#switcher > div:has(> .proj-link) > .split-group').count() === 1 && await page.locator(`#switcher a[href="${peerHref}"], #switcher a[href="#/session/s-open"]`).count() === 2);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-away.png') });
    const projectToggle = page.locator('#switcher .proj-toggle').first();
    await projectToggle.click();
    await t.until('project collapses the whole group', async () => !await group.count() && !await page.locator('#switcher .proj-session').count());
    await projectToggle.click();
    await t.until('expanding the project brings the group back once', async () => await group.count() === 1 && await grouped.count() === 2);
    await t.go(`#/project/${pi.row.project_id}`);
    const set = page.locator('main .split-set');
    await t.until('project groups the same two sessions without duplicate rows', async () => await set.locator('.session').count() === 2 && await page.locator('main .session').count() === 4 && await set.locator(`.picked[href="${peerHref}"]`).count() === 1);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-project.png') });
    await set.locator(`a.session[href="${peerHref}"]`).click();
    await t.until('resume keeps the target, pane order and unsent draft', async () => await dialog.locator('.split-pane.chosen textarea').inputValue() === 'Keep companion' && await selected.getAttribute('href') === peerHref);
    const chosenHeading = dialog.locator('.split-pane.chosen h1:focus');
    await t.until('keyboard lands in chosen pane', async () => await chosenHeading.count() === 1);
    await page.keyboard.press('Tab');
    ok('next control is in chosen pane', await dialog.locator('.split-pane.chosen :focus').count() === 1);
    await page.goBack();
    await t.until('project remembers the chosen member, not the route host', async () => await set.locator(`a.session:focus[href="${peerHref}"]`).count() === 1);
    await page.setViewportSize({ width: 390, height: 812 });
    await set.locator(`a.session[href="${peerHref}"]`).click();
    await t.until('phone resume focuses selected heading', async () => await chosenHeading.count() === 1);
    await page.reload();
    await t.until('phone reload focuses selected heading', async () => await chosenHeading.count() === 1);
    await page.setViewportSize({ width: 1440, height: 900 });
    await t.says('Which file is it?');
    await t.until('reload restores layout and the selected session draft', async () => await dialog.locator('.split-pane.chosen textarea').inputValue() === 'Keep companion' && await selected.getAttribute('href') === peerHref);
    await dialog.locator('.split-pane.chosen textarea').fill('');
    await main.evaluate((el) => { window.originalComposer = el; });
    await close();
    await t.until('closing split restores both individual sessions', async () => !await group.count() && await page.locator(`#switcher a[href="${peerHref}"], #switcher a[href="#/session/s-open"]`).count() === 2);
    await page.setViewportSize({ width: 390, height: 400 });
    ok('phone has the same add pane launcher', await page.locator('.top .open-split').isVisible());
    ok('a connection that stands needs no mark beside a conversation', !await page.locator('.head .link, .head .disc').count());
    t.offline = true;
    await page.context().setOffline(true);
    for (const width of [360, 390, 430]) {
      await page.setViewportSize({ width, height: 400 });
      await page.locator('.head .link').waitFor({ state: 'attached' });
      ok(`the mark of a lost connection covers no button beside the title at ${width}`, await page.evaluate(() => {
        const dot = document.querySelector('.head .link').getBoundingClientRect();
        return dot.width > 0 && [...document.querySelectorAll('.talk .top :is(h1, button)')].every(e => { const r = e.getBoundingClientRect(); return !r.width || r.left >= dot.right || r.right <= dot.left || r.top >= dot.bottom || r.bottom <= dot.top; });
      }));
    }
    await page.context().setOffline(false);
    t.offline = false;
    await t.until('the mark goes with the connection back', async () => !await page.locator('.head .link').count());
    await page.setViewportSize({ width: 390, height: 400 });
    await open();
    await t.until('split with phone keyboard shows the main chat', async () => await dialog.locator(':scope > .talk').evaluate((el) => el.clientHeight > 110 && el.getBoundingClientRect().bottom <= innerHeight + 1));
    await page.setViewportSize({ width: 390, height: 812 });
    await page.locator('button.switcher').click();
    await grouped.last().click();
    await t.until('phone group switches panes and dismisses the drawer', async () => !await group.isVisible() && await dialog.locator('.split-pane.chosen').isVisible());
    await close();
    await page.setViewportSize({ width: 1440, height: 900 });
    await main.fill("Keep main"); await open();
    const pick = page.locator('.split-choices .search-chats'), panels = dialog.locator(":scope > .talk, .split-pane");
    const result = page.locator('#quick .destination'), drafts = page.locator('.split-choices select');
    const addPane = () => dialog.locator('.split-add').click();
    const refreshSplit = async () => {
      await dialog.getByRole('button', { name: 'Split options' }).click();
      await page.locator('#desk').getByRole('button', { name: 'Refresh', exact: true }).click();
    };
    await t.until("split shows two conversations", async () => await panels.count() === 2 && (await dialog.innerText()).includes("Which file is it?"));
    const left = dialog.locator(':scope > .talk'), right = dialog.locator('.split-pane').filter({ hasText: "Release notes" });
    const layout = () => panels.evaluateAll((els) => {
      const rects = els.map((el) => el.getBoundingClientRect());
      return `${new Set(rects.map((r) => Math.round(r.x))).size}x${new Set(rects.map((r) => Math.round(r.y))).size}`;
    });
    ok('two inline columns keep the real chat and navigation', !await page.locator('dialog[open]').count() && await page.locator('.projs').first().isVisible() && await main.evaluate((el) => el === window.originalComposer) && await layout() === '2x1');
    await page.setViewportSize({ width: 1680, height: 900 });
    const extra = await dialog.locator('a[href="#/session/s-extra-0"]').count() ? 's-extra-1' : 's-extra-0';
    const extraLink = `.projs a[href="#/session/${extra}"]`;
    await page.locator(extraLink).hover();
    await page.locator(`${extraLink} ~ .session-split`).click();
    ok('three wide columns', await layout() === '3x1', await layout());
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-three.png') });
    await page.setViewportSize({ width: 1280, height: 900 });
    await t.until('three narrower panes have equal space and controls', () => panels.evaluateAll(els => els.length === 3 && els.every(el => el.querySelector('.split-remove') && el.querySelector('.split-expand') && Math.abs(el.clientHeight - els[0].clientHeight) < 4 && Math.abs(el.clientWidth - els[0].clientWidth) < 4)));
    await page.setViewportSize({ width: 1440, height: 900 });
    await addPane(); await pick.click(); await result.first().click();
    await t.until('sidebar follows pane additions without duplicates', async () => await grouped.count() === 4 && await page.locator('#switcher .proj-session').count() === 4 && await group.locator('.session-more').count() === 4);
    ok('four panes share the chat area evenly', await layout() === '2x2' && (await left.boundingBox()).height < 450);
    await t.until("four live panes with Markdown", async () => await panels.count() === 4 && await right.locator(".report").count() > 0);
    const working = panels.filter({ hasText: 'Task 1 in progress' }).first();
    ok('working session controls', await working.locator('.write .stop').first().isVisible());
    const control = () => working.locator('.write button.main').evaluate(el => {
      const r = el.getBoundingClientRect();
      return [r.width, r.height, getComputedStyle(el).borderRadius, Math.round(el.closest('.write').getBoundingClientRect().right - r.right)];
    });
    const stopShape = await control();
    const steering = [];
    await page.route('**/api/v1/sessions/s-extra-0/send', (r) => { steering.push(r.request().postDataJSON()); return r.fulfill({ json: { result: 'handed' } }); });
    await working.locator('textarea').fill('Guide the running turn'); await working.locator('textarea').press('Enter');
    await t.until('working companion can steer', async () => steering[0]?.target.working && steering[0].when === 'now' && !await working.locator('textarea').inputValue());
    const followup = working.locator('textarea');
    await followup.fill('Then check output');
    await t.until('working send stays round in the same position as stop', async () => stopShape[0] === stopShape[1] && stopShape[2] === '50%' && await working.locator('.delivery-more').isVisible() && String(await control()) === String(stopShape));
    await working.locator('.delivery-more').click(); await working.locator('.delivery-options select').selectOption('after'); await page.keyboard.press('Escape');
    const running = pis[2], confirmation = { id: 'b'.repeat(32), title: 'Check this?', message: 'Confirm the note', command: false };
    running.put({ state: 'asking', asks: { kind: 'confirm', title: confirmation.title }, confirmation });
    await t.until('confirmation interrupts the same turn', () => working.locator('.question').isVisible());
    running.put({ state: 'working', asks: null, confirmation: undefined });
    await t.until('queue choice resumes after the question', async () => await working.locator('.delivery.later').count() === 1 && await followup.inputValue() === 'Then check output');
    await page.setViewportSize({ width: 320, height: 650 });
    await t.until('a narrow running pane leaves room to type beside Queue', () => followup.evaluate(e => e.clientWidth >= 90 && e.closest('.talk').scrollWidth <= e.closest('.talk').clientWidth));
    for (const [width, height] of [[320, 220], [640, 212]]) {
      await page.setViewportSize({ width, height });
      await t.until(`pane header cannot intercept composer taps at ${width}`, () => working.evaluate(p => {
        const chat = p.querySelector('.talk'); chat.scrollTop = chat.scrollHeight;
        return [...chat.querySelectorAll('.write textarea,.delivery .main,.delivery-more')].every(el => {
          const r = el.getBoundingClientRect();
          return [.2, .5, .8].every(y => el.contains(document.elementFromPoint(r.left + r.width / 2, r.top + y * r.height)));
        });
      }));
    }
    await page.setViewportSize({ width: 640, height: 235 });
    await working.locator('.delivery-more').click();
    await t.until('short view fits delivery choice and Stop', () => working.locator('.delivery-options').evaluate(el => el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth));
    await page.keyboard.press('Escape');
    await page.setViewportSize({ width: 1440, height: 900 });
    await followup.press('Enter');
    await t.until('working companion can queue', async () => steering.length === 2 && steering[1].when === 'after' && steering[1].target.boot === pis[2].row.boot);
    await addPane(); await page.locator('.split-choices button').filter({ hasText: 'Project' }).click();
    await t.until('project tool in its own fifth pane', async () => await panels.count() === 5 && await dialog.locator('.split-tool .console').isVisible());
    await dialog.locator('.split-tool .dismiss').click();
    await t.until('closing tool preserves chats', async () => await panels.count() === 4 && await grouped.count() === 4);
    await t.until('every pane uses the full chat header, transcript and composer', () => dialog.locator('.talk').evaluateAll((all) => all.length === 4 && all.every((c) => ['.top .find-chat', '.entries .assistant', '.box .write .add', '.box .write textarea'].every((s) => c.querySelector(s)))));
    ok('original draft remains in place', await main.inputValue() === 'Keep main');
    ok('popover targets stay in their own pane', await dialog.locator('.talk').evaluateAll((chats) => chats.every((chat) => [...chat.querySelectorAll('[popovertarget]')].every((button) => chat.contains(button.popoverTargetElement)))));
    await group.locator('a[href="#/session/s-other"] + .session-more').click();
    await t.until('split menu opens beside its own row', () => group.locator('a[href="#/session/s-other"] + .session-more').evaluate((el) => {
      const a = el.getBoundingClientRect(), b = document.querySelector('#desk').getBoundingClientRect();
      return Math.abs(b.left - a.right - 6) < 2 && a.top >= b.top && a.bottom <= b.bottom;
    }));
    await t.until('split session menu acts on the named companion', async () => await page.locator('dialog[open] .session-label').innerText() === 'Release notes' && !await page.locator('dialog[open]').getByText('Open side by side').count());
    await page.keyboard.press('Escape');
    await main.fill("Draft for greeting");
    await left.locator('.entries > li').filter({ has: page.locator('.split-quote') }).last().hover();
    await left.locator('.split-quote').last().click();
    await left.locator('.split-destinations button').filter({ hasText: 's-other' }).click();
    await t.until('a primary answer can be quoted into a companion', async () => (await right.locator('textarea').inputValue()).includes('> It is '));
    ok('tool output is folded in the companion too', await right.locator('.entries details:not([open])').count() > 0 && !(await right.innerText()).includes('private fixture output'));
    await right.locator('.down').click();
    await t.until('companion title popup follows the right column', () => right.locator('.down').evaluate((el) => {
      const a = el.getBoundingClientRect(), b = el.popoverTargetElement.getBoundingClientRect();
      return b.right <= innerWidth && b.left <= a.right && b.right >= a.left && Math.min(Math.abs(a.bottom + 6 - b.top), Math.abs(a.top - 6 - b.bottom)) < 2;
    }));
    ok('companion title opens its own menu', await right.locator('.about:popover-open').count() === 1 && !await left.locator('.about:popover-open').count());
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-about.png') });
    await page.keyboard.press('Escape');
    await right.locator("textarea").fill("/new");
    const send = right.locator(".write button.main");
    ok('slash commands have the normal local suggestions', await right.locator('.slash').count() === 1);
    await right.locator("textarea").fill("Check release notes");
    const sent = [];
    await page.route("**/api/v1/sessions/*/send", (route) => {
      sent.push([route.request().url(), route.request().postDataJSON()]);
      return route.fulfill({ json: { result: sent.length === 1 ? "handed" : "unknown" } });
    });
    let prompts = 0;
    const unexpected = (d) => { prompts++; return d.dismiss(); };
    page.on('dialog', unexpected);
    await send.click();
    ok('ordinary companion send opens no confirmation', !prompts);
    await t.until("only the selected draft clears", async () => await right.locator("textarea").inputValue() === "" && await left.locator("textarea").inputValue() === "Draft for greeting");
    ok("selected Pi only, checked turn and boot", sent.length === 1 && sent[0][0].endsWith("/s-other/send") && sent[0][1].text === "Check release notes" && sent[0][1].target.boot === other.row.boot && sent[0][1].target.turn === 4 && sent[0][1].target.model === other.row.model);
    await right.locator(".split-quote").first().focus();
    other.say("assistant", "Release notes look good.");
    await t.until("new turn arrives without refreshing", async () => (await right.innerText()).includes("look good"));
    ok("new replies retain focus on the original quote action", await right.locator(".split-quote").first().evaluate((el) => el === document.activeElement));
    ok("all split logs are named and have reading room", await dialog.locator('.split-pane .talk[role="region"][aria-label]').evaluateAll((logs) => logs.length === 3 && logs.every((el) => el.clientHeight >= 200)));
    await t.until("adding panes keeps the latest message visible", async () => left.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop < 4));
    if (opt.out) await page.screenshot({ path: join(opt.out, "split-four.png") });
    const nudge = await left.evaluate(async (el) => {
      const start = el.scrollTop;
      for (let i = 0; i < 6; i++) {
        el.scrollBy(0, -2);
        await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
      }
      const moved = start - el.scrollTop;
      el.scrollTop = el.scrollHeight;
      return moved;
    });
    ok('small scrolls stay independent in a four-pane chat', Math.abs(nudge - 12) < 1, String(nudge));
    await right.locator(".entries > li").filter({ has: page.locator(".split-quote") }).last().hover();
    await right.locator(".split-quote").last().click();
    await right.locator(".split-destinations button").filter({ hasText: "s-open" }).click();
    await t.until("quote preserves the destination text without sending", async () => (await main.inputValue()).startsWith("Draft for greeting\n\n> Release notes · s-other\n> Release notes look good.") && sent.length === 1);
    await left.locator("textarea").fill("Draft for greeting");
    await right.locator(".split-expand").click();
    ok("focus a single pane", await right.isVisible() && !(await left.isVisible()));
    await right.locator(".split-expand").click();
    ok("restore all panes", await left.isVisible());
    await right.locator('textarea').fill('Peer only');
    ok('original pane still owns its draft', await main.inputValue() === 'Draft for greeting', await main.inputValue());
    await close(); await open();
    ok("layout and independent drafts survive closing", await panels.count() === 4 && await main.inputValue() === "Draft for greeting" && await right.locator('textarea').inputValue() === 'Peer only');
    await right.locator("textarea").focus();
    await page.setViewportSize({ width: 1024, height: 768 });
    await page.evaluate(() => {
      Object.defineProperty(visualViewport, 'height', { configurable: true, value: 405 });
      visualViewport.dispatchEvent(new Event('resize'));
    });
    ok("tablet keyboard keeps the focused conversation above it", await right.locator('textarea').evaluate((el) => el === document.activeElement && el.getBoundingClientRect().bottom <= 405 && el.clientHeight > 0));
    await page.evaluate(() => { delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); });
    await page.setViewportSize({ width: 1280, height: 430 });
    await t.until("a short viewport keeps the chosen composer", async () => !await left.isVisible() && await right.locator('textarea').evaluate((el) => el === document.activeElement && el.clientHeight > 0));
    await page.setViewportSize({ width: 360, height: 350 });
    await t.until("phone keyboard leaves room to read", async () => await right.locator('.talk').evaluate((el) => el.clientHeight >= 120));
    await t.until('selected tab stays in view when the keyboard opens', () => dialog.locator('.split-tabs button[aria-pressed=true]').evaluate((el) => el.getBoundingClientRect().right <= el.parentElement.getBoundingClientRect().right + 1));
    if (opt.out) await page.screenshot({ path: join(opt.out, "split-keyboard.png") });
    await page.setViewportSize({ width: 360, height: 780 });
    await dialog.locator(".split-tabs button").filter({ hasText: "Release notes" }).click();
    ok("phone switches to a single conversation", await right.isVisible() && !(await left.isVisible()) && await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth));
    if (opt.out) await page.screenshot({ path: join(opt.out, "split-phone.png") });
    pi.say("assistant", "A reply while looking elsewhere");
    await refreshSplit();
    await t.until("background tab marks a new reply", async () => await dialog.locator(".split-tabs button[data-new]").count() === 1);
    await right.locator("textarea").fill("Do not retry");
    await right.locator('textarea').press('Enter');
    page.off('dialog', unexpected);
    ok('Enter also sends without confirmation', !prompts);
    const receipt = right.locator('.mine').filter({ hasText: 'Do not retry' });
    await t.until('uncertain sends have receipts, never a blind retry', async () => (await receipt.innerText()).includes('Not known whether') && !await receipt.getByText('Send again').count() && !await right.locator('textarea').inputValue());
    const deliveryTab = dialog.locator('.split-tabs button[data-delivery]').filter({ hasText: 'Release notes' });
    await dialog.locator('.split-tabs button').first().click();
    await t.until('hidden companion keeps an accessible delivery warning', async () => !await right.isVisible() && (await deliveryTab.getAttribute('aria-label')).includes('Check delivery'));
    await dialog.locator('.split-attention').click();
    const issue = page.locator('.split-roster article[data-session="s-other"]');
    await t.until('team board identifies the uncertain delivery', async () => (await issue.innerText()).includes('Check delivery'));
    await issue.locator(':scope > button').click();
    await right.locator('textarea').fill('Unsent text');
    await right.locator('.write input[type=file]').setInputFiles({ name: 'draft.md', mimeType: 'text/markdown', buffer: Buffer.from('draft only') });
    await t.until('unsent attachment ready', async () => await right.locator('.write .attached').count() === 1);
    await page.route("**/api/v1/sessions/s-other?limit=50*", (r) => r.fulfill({ json: { session: { ...other.row, boot: "bbbbbbbb" }, entries: [] } }));
    await refreshSplit();
    await t.until("restart freezes the old pane", async () => (await right.innerText()).includes("Session changed") && await right.locator("textarea").evaluate((el) => el.readOnly));
    ok("no repeat after reconnect", sent.length === 2);
    ok('frozen drafts do not consume an uncertain receipt', await receipt.getByText('Back into the box').isDisabled());
    await right.locator('button[aria-label*="Remove"]').click();
    const recovered = dialog.locator('.recovered-draft');
    const beforeRecovery = page.viewportSize();
    await page.setViewportSize({ width: 390, height: 410 });
    await addPane(); await drafts.selectOption({ index: 1 });
    ok('closed stale draft can only be read, not resent', await recovered.locator('textarea').inputValue() === 'Unsent text' && await recovered.locator('textarea').evaluate((el) => el.readOnly) && !await recovered.getByText('Send').count());
    ok('in a short viewport the recovered draft keeps focus', await recovered.locator('textarea').evaluate(el => el === document.activeElement && el.clientHeight > 0));
    await page.setViewportSize(beforeRecovery);
    let warning;
    page.once('dialog', (d) => { warning = d.message(); return d.dismiss(); }); await recovered.getByText('Discard').click();
    ok('cancel retains draft and names attachment loss', await recovered.isVisible() && (await recovered.innerText()).includes('Attachments: 1') && warning.includes('attachments'));
    page.once('dialog', (d) => d.accept()); await recovered.getByText('Discard').click();
    await addPane();
    ok('discard releases closed draft and never sends', !await drafts.count() && sent.length === 2);
    await page.keyboard.press('Escape');
    await close();
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator('.projs a[href="#/session/s-other"] + .session-more').click();
    await page.locator('#desk').getByRole("button", { name: "Open side by side" }).click();
    await t.until("sidebar opens just the chosen pair", async () => await panels.count() === 2 && await right.count() === 1 && await left.locator("textarea").inputValue() === "Draft for greeting");
    await right.locator('button[aria-label*="Remove"]').click();
    await t.until('removing the last companion restores the original chat', async () => !await dialog.count() && await main.evaluate((el) => el === window.originalComposer));
    await main.fill('');
    await page.unroute("**/api/v1/sessions/s-other?limit=50*");
    pi.put({ name: "채팅 화면 개선" }); other.put({ name: "릴리스 검토" });
    pi.say("user", "모바일에서 다른 대화의 진행 상황도 확인하고 싶어.");
    pi.say("assistant", "상단 탭에 상태를 표시했습니다. 새 답변은 **●**으로 구분하고, 승인 요청은 **확인 필요**로 표시합니다.");
    other.say("user", "배포 전 확인 항목을 정리해 줘.");
    other.say("assistant", "### 남은 확인 항목\n\n- 작은 화면의 키보드와 입력창\n- 전송 대상과 초안 분리\n- 연결이 끊겼을 때의 복구 안내");
    await page.evaluate(() => localStorage.setItem("oms-appearance", JSON.stringify({ lang: "ko" })));
    await page.reload(); await t.says("모바일에서 다른 대화");
    await page.keyboard.press("Control+k"); await page.locator("#quick input").fill("/split"); await page.keyboard.press("Enter");
    await t.until("Korean split command opens fresh drafts", async () => await panels.count() === 2 && (await left.innerText()).includes("상단 탭에") && !await left.locator("textarea").inputValue());
    if (!await dialog.locator('.split-pane[data-session="s-other"]').count()) {
      await addPane(); await pick.click(); await result.filter({ hasText: '릴리스 검토' }).click();
      await panels.nth(1).locator('button[aria-label*="빼기"]').click();
    }
    await t.until("Korean pair ready", async () => (await dialog.innerText()).includes("남은 확인 항목") && await grouped.count() === 2 && (await group.innerText()).includes('릴리스 검토'));
    ok('Korean uncertain receipt warns about duplicate delivery without offering blind retry', (await dialog.innerText()).includes('다시 보내면 중복될 수 있습니다') && !await dialog.locator('.mine').getByText('다시 전송', { exact: true }).count());
    if (opt.out) {
      await page.screenshot({ path: join(opt.out, "split-pair-ko.png") });
      await page.setViewportSize({ width: 1750, height: 850 });
      await addPane(); await pick.click(); await result.first().click();
      await t.until('third pane has its own composer', async () => await dialog.locator('.talk .write textarea').count() === 3);
      await page.screenshot({ path: join(opt.out, "split-three-ko.png") });
      await panels.last().locator('.split-remove').click();
      await page.setViewportSize({ width: 1440, height: 900 });
    }
    await splitAction(page, 'button:last-child');
    let only = false;
    await page.route('**/api/v1/projects/release/changes', (route) => route.fulfill({ json: { changes: [] } }));
    await page.route('**/api/v1/sessions/s-other?limit=50*', async (route) => {
      const response = await route.fetch(), json = await response.json();
      Object.assign(json.session, { project_id: 'release', directory: '/work/release' });
      await route.fulfill({ response, json });
    });
    await page.route('**/api/v1/sessions', async (route) => {
      const response = await route.fetch();
      const json = await response.json();
      json.sessions = json.sessions.filter((s) => s.id === pi.row.id || (!only && s.id === other.row.id));
      for (const s of json.sessions) if (s.id === other.row.id) Object.assign(s, { project_id: 'release', directory: '/work/release' });
      await route.fulfill({ response, json });
    });
    for (only of [false, true]) {
      await page.reload(); await t.says('모바일에서 다른 대화');
      if (only) {
        await t.until('missing companion never silently switches to another session', async () => !await dialog.count() && await group.locator(':scope > button:disabled').count() === 2);
        await group.locator('.forget-split').click();
        await t.until('dismiss the unavailable group', async () => !await group.count());
      }
      await main.fill('/split'); await main.press('Enter');
      await dialog.waitFor({ timeout: 3500 });
      await addPane();
      ok('no automatic cross-project pane; show the chat and available choices', await left.isVisible() && !await group.count() && await pick.isDisabled() === only);
      if (only) { ok('no peer is explained', (await pick.innerText()).includes('다른 열린 세션이 없습니다')); await page.keyboard.press('Escape'); }
      else {
        await pick.click();
        ok('project is visible before opening a companion', await result.count() === 1 && (await result.innerText()).includes('release · '));
        await result.click();
        await t.until('cross-project group appears once above the projects with labels', async () => await page.locator('#switcher > .split-group').count() === 1 && await group.locator('.split-project').count() === 2 && (await group.innerText()).includes('프로젝트 2개') && (await dialog.innerText()).includes('남은 확인 항목'));
        await page.reload(); await t.says('모바일에서 다른 대화');
        await t.until('cross-project group survives reload', async () => await group.locator('.split-project').count() === 2 && (await dialog.innerText()).includes('남은 확인 항목'));
        if (opt.out) await page.screenshot({ path: join(opt.out, 'split-cross-ko.png') });
      }
    }
    await t.go('#/projects');
    await page.unroute('**/api/v1/sessions');
    await page.route('**/api/v1/sessions', async (route) => {
      const response = await route.fetch(), json = await response.json();
      const rows = json.sessions;
      const release = rows.find((s) => s.id === other.row.id);
      Object.assign(release, { project_id: 'release', directory: '/work/release' });
      await route.fulfill({ response, json });
    });
    const member = (pi, project = pi.row.project_id) => ({ id: pi.row.id, boot: pi.row.boot, project });
    const stored = [[member(pi), member(pis[2])], [member(other, 'release'), member(pis[3])]].map((panes) => ({ panes, active: panes[0].id }));
    await page.evaluate((data) => sessionStorage.setItem('oms-split-layout', JSON.stringify(data)), stored);
    await page.reload();
    await t.until('two saved groups coexist without duplicate rows', async () => await group.count() === 2 && await grouped.count() === 4 && await page.locator('#switcher .proj-session').count() === 4);
    await t.go('#/');
    await t.until('overview labels mixed ownership without repeating sessions', async () => await page.locator('.board .split-owners').filter({ hasText: 'release' }).count() === 2 && await page.locator('.board a.session').evaluateAll(rows => rows.length === 4 && new Set(rows.map(a => a.href)).size === 4));
    await page.locator('#switcher > .split-group .forget-split').click();
    await t.until('dismissing one group leaves the other intact', async () => await group.count() === 1 && await grouped.count() === 2 && await group.locator('a[href="#/session/s-open"]').count() === 1);
    return [home, f];
  },

  async searchKo(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const word = '보고서'.normalize('NFD');
    pi.say('assistant', `İ : ${word}.md`); pi.put({ state: 'idle' });
    await t.says('.md');
    await page.keyboard.press('Control+Shift+f');
    const query = page.locator('#quick input'), marked = page.locator('#quick .hit mark');
    await query.fill('.md');
    ok('case expansion does not displace the mark', await marked.first().textContent() === '.md');
    await query.fill('보고서');
    ok('a Korean match preserves decomposed source characters', await marked.count() === 1 && await marked.textContent() === word);
    await query.press('Enter');
    ok('highlight covers the original characters', await page.evaluate(word => !CSS.highlights || [...CSS.highlights.get('oms-match') ?? []].some(range => range.toString() === word), word));
    await page.setViewportSize({ width: 360, height: 695 });
    pi.say('assistant', '```js\nconst data = ' + 'x'.repeat(90) + 'needleValue;\n```');
    await t.says('needleValue');
    const code = page.locator('.listing').filter({ hasText: 'needleValue' });
    await code.locator('.bar [aria-expanded]').click();
    await page.keyboard.press('Control+Shift+f'); await query.fill('needleValue'); await query.press('Enter');
    await t.until('find unfolds and reveals the end of a wide code line', async () => code.locator('pre').evaluate(pre => {
      const hit = [...CSS.highlights.get('oms-match') ?? []][0]?.getBoundingClientRect(), rect = pre.getBoundingClientRect();
      return !pre.hidden && hit && hit.left >= rect.left && hit.right <= rect.right;
    }));
    await page.keyboard.press('Control+Shift+f'); await query.fill('const data'); await query.press('Enter');
    await t.until('a matching phrase across syntax colours returns to the line start', async () => code.locator('pre').evaluate(pre =>
      pre.scrollLeft === 0 && [...CSS.highlights.get('oms-match') ?? []][0]?.toString() === 'const data'));
    ok('find never sends', !pi.got.length);
    return [home, f];
  },

  async matchSteps(browser) {
    const { home, f, t, pis, project } = await talking(browser, { together: true });
    const { page } = t;
    for (const pi of pis) {
      for (let i = 0; i < 24; i++) pi.say('assistant', `${i >= 18 && i <= 20 ? 'matchstep' : 'unrelated'} ${i}\n\n${'Long paragraph. '.repeat(30)}`);
      pi.put({ state: 'idle' });
    }
    for (const split of [false, true]) {
      await page.setViewportSize({ width: split ? 1440 : 320, height: 700 });
      if (split) {
        const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
        await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[1].id }])), panes);
        await page.reload();
      }
      const chat = page.locator(split ? '.split-pane .talk' : '.talk');
      const start = chat.locator('.entries .assistant').filter({ hasText: 'unrelated 9' });
      await sleep(400); // what moves the page at once after a new size is the browser
      await start.evaluate(el => el.scrollIntoView({ block: 'start' }));
      await t.until('reader left the live end', async () => chat.locator('.newest').isVisible());
      const top = () => start.evaluate(el => el.getBoundingClientRect().top);
      const before = await top();
      await chat.locator('.write textarea').evaluate(el => el.focus({ preventScroll: true }));
      await page.keyboard.press('Control+Shift+f');
      const query = page.locator('#quick input');
      await query.fill('matchstep'); await query.press('Enter');
      const steps = chat.locator('.match-steps');
      await t.until('only searched pane has the result controls', async () => await steps.count() === 1 && await page.locator('.match-steps').count() === 1);
      const next = steps.getByRole('button', { name: 'Next matching message' });
      await next.click();
      for (const [at, id] of [[2, 19], [3, 18], [1, 20]]) {
        if (at !== 2) await next.press('Enter');
        await t.until(`result ${at} in the original snapshot`, async () => await steps.locator('small').innerText() === `${at}/3` && await next.evaluate((el, id) => {
          const range = [...CSS.highlights.get('oms-match') ?? []][0];
          return document.activeElement === el && range?.startContainer.textContent.includes(`matchstep ${id}`);
        }, id));
      }
      await steps.getByRole('button', { name: 'Previous matching message' }).click();
      await t.until('reverse wraps to oldest', async () => await steps.locator('small').innerText() === '3/3');
      ok('all result actions stay in the pane', await chat.evaluate(el => {
        const box = el.getBoundingClientRect();
        return [...el.querySelectorAll('.reading-jumps button')].every(b => b.getBoundingClientRect().left >= box.left && b.getBoundingClientRect().right <= box.right);
      }));
      await chat.getByRole('button', { name: 'Back to reading' }).click();
      await t.until('Back returns to the original reading position', async () => !await steps.count() && Math.abs(await top() - before) < 3);
    }
    const lower = page.locator('[data-session=s-match-1] .talk');
    for (let i = 0; i < 2; i++) {
      const extra = new Pi({ ...pis[0].row, id: `s-match-${i}`, boot: `a0f0f0f${i}`, pid: 4290 + i });
      for (let j = 0; j < 12; j++) {
        extra.say('user', `Lower topic ${j}`);
        extra.say('assistant', 'Explanation. '.repeat(80));
      }
      pis.push(extra); f.join(extra);
    }
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[3].id }])), panes);
    await page.setViewportSize({ width: 1440, height: 940 }); await page.reload();
    for (const i of [8, 3]) {
      await lower.locator('.entries .user').nth(i).evaluate(el => el.scrollIntoView({ block: 'start' }));
      await lower.locator('.down').click(); await lower.getByRole('button', { name: 'Jump to question' }).click();
      await t.until(`question ${i} follows the lower pane, not the page`, async () => (await page.locator('.question-list [aria-current]').innerText()).includes(`Lower topic ${i}`));
      await page.keyboard.press('Escape');
    }
    ok('no search messages sent', pis.every(pi => !pi.got.length));
    return [home, f];
  },

  /// Names from a Mac hold Hangul in pieces, and a Hangul keyboard sends its own letter with Ctrl.
  async hangul(browser) {
    const { home, f, t, pi, project } = await talking(browser, { terminal: true }); const { page } = t;
    const mac = '한글'.normalize('NFD'), id = 'f'.repeat(32);
    home.oms(home.repo(mac), 'run', 'seed', '--provider', 'claude');
    await page.route('**/api/v1/report', (r) => r.fulfill({ json: { name: 'a.csv', kind: 'csv', text: `name,n\n${mac},1\nother,2` } }));
    pi.say('assistant', 'A table.', { files: [{ id, name: 'a.csv', kind: 'csv', size: 9, artifact: true }] });
    pi.say('assistant', '', { calls: [{ id: 'c1', name: 'read', args: `path: src/${mac}.txt` }] });
    await page.reload(); await t.says('A table.');
    const box = page.locator('.write textarea');
    await box.fill('Read @한글');
    await t.until('a file is completed by its Korean name', async () => (await page.locator('.commands').innerText()).includes(`src/${mac}.txt`), 4000);
    await box.fill('');
    await page.locator('.entries button.preview').first().click();
    const table = page.locator('.report-slot .csv'); await table.waitFor();
    await table.locator('input').first().fill('한글');
    await t.until('a table is filtered by it', async () => await table.locator('tbody tr').count() === 1, 4000);
    await page.locator('.talk .down').click(); await page.locator('#about').getByRole('button', { name: 'Conversation tools', exact: true }).click();
    const dialog = page.locator('#desk'); await dialog.getByRole('button', { name: 'Project notes', exact: true }).first().click();
    await dialog.locator('textarea').fill('kept by hand');
    await dialog.locator('textarea').evaluate((e) => e.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ctrlKey: true, key: 'ㄴ', code: 'KeyS' })));
    await t.until('Ctrl+S saves on a Hangul keyboard', async () => await page.evaluate(() => Object.values(sessionStorage).some((v) => v.includes('kept by hand'))), 4000);
    await page.evaluate(() => document.getElementById('desk').close());
    await t.go('#/projects');
    const named = page.locator('#main').getByText(mac).first();
    await t.until('the project is listed', async () => await named.count() === 1);
    await page.locator('#main input[type=search]').first().fill('없음');
    await t.until('another name hides it', async () => !await named.count());
    await page.locator('#main input[type=search]').first().fill('한글');
    await t.until('a project is found by it', async () => await named.count() === 1, 4000);
    return [home, f];
  },

  async reportKo(browser) {
    const { home, f, t, pi } = await talking(browser, { terminal: true });
    const { page } = t;
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    const files = [['점수.csv', 'csv', '이름,값\n가,1\n나,2'], ['물.xyz', 'xyz', '3\nwater\nO 0 0 0\nH 0.9572 0 0\nH -0.24 0.9266 0'], ['파동.js', 'js', '(x)'], ['빈.html', 'html', '<p></p>']]
      .map(([name, kind, text], i) => ({ id: `${i + 1}`.repeat(32), name, kind, text, size: text.length, artifact: true }));
    if (opt.socket) {
      // Socket entries cannot supply file handles. OMS resolves links in the project.
      const dir = join(pi.row.directory, 'artifacts');
      mkdirSync(dir, { recursive: true });
      for (const { name, text } of files) writeFileSync(join(dir, name), text);
      pi.say('assistant', '보고서입니다. ' + files.map(({ name }) => `[${name}](artifacts/${name})`).join(' '));
    } else {
      await page.route('**/api/v1/report', (route) => { const { id } = route.request().postDataJSON(); const { name, kind, text } = files.find((x) => x.id === id); return route.fulfill({ json: { name, kind, text } }); });
      pi.say('assistant', '보고서입니다.', { files: files.map(({ text, ...x }) => x) });
    }
    await page.reload(); await t.says('보고서입니다.');
    for (const { name } of files) {
      await page.locator('.entries button.preview').filter({ hasText: name }).click();
      const slot = page.locator('.report-slot');
      await t.until(`${name} is drawn`, async () => await slot.locator({ csv: '.csv', xyz: 'oms-molecule canvas', js: '.script-source', html: '.note.bad' }[name.split('.')[1]]).count() > 0);
      if (name === '파동.js') { await slot.locator('.script-source > button').click(); await slot.locator('.warn').waitFor(); }
      const left = await slot.evaluate((el) => {
        const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT), said = [];
        for (let n; (n = walk.nextNode());) if (!n.parentElement.closest('pre, [hidden], .sr')) said.push(n.data);
        for (const e of el.querySelectorAll('*')) for (const k of ['aria-label', 'title', 'placeholder']) if (e.getAttribute(k)) said.push(e.getAttribute(k));
        return said.filter((x) => /[a-z]{3}/i.test(x.replace(/JavaScript|export default.*|[가-힣]+\.[a-z]+/g, '')));
      });
      ok(`${name} says nothing in English`, !left.length, left.join(' | '));
    }
    // A download that fails behind the chat is told in the chat.
    await page.locator('.entries button.preview').first().click(); await page.locator('.report-slot .csv').waitFor();
    let held; await page.route('**/api/v1/report', (route) => { held = route; });
    await page.locator('.report-slot').getByRole('button', { name: '다운로드' }).click();
    await t.until('the download is on its way', async () => !!held);
    await page.locator('.split-expand').first().click();
    await t.until('the chat has the whole room', async () => !await page.locator('.report-slot').isVisible());
    await held.fulfill({ json: {} });
    await t.until('the chat says that it failed', async () => await page.locator('.write, .talk').getByText('다운로드 실패').first().isVisible());
    return [home, f];
  },
  async compactKo(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    await page.setViewportSize({ width: 360, height: 760 });
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    pi.put({ state: 'working', compacting: 'manual', context: { used: 87500, window: 100000 } });
    await page.reload(); await t.says('Which file is it?');
    ok('manual compaction only in the Korean header', (await page.locator('.talk .standing').getAttribute('title')).includes('수동 요청') && (await t.main()).split('컨텍스트 압축 중').length === 2 && !(await t.main()).includes('대기열 편집'));
    const menu = page.locator('.talk .down');
    await menu.click();
    const details = page.locator('#about .about-info summary');
    await page.locator('#about').getByText('세션 이름 변경', { exact: true }).press('Enter');
    await page.locator('#desk[open]').waitFor();
    await page.keyboard.press('Escape');
    await t.until('rename cancellation returns to the title, not a hidden menu item', () => menu.evaluate(el => el === document.activeElement));
    await page.setViewportSize({ width: 650, height: 270 });
    await menu.click();
    await details.click();
    await t.until('short screens reveal the context without moving the page', () => details.evaluate(el => {
      const box = el.closest('.about'), r = el.getBoundingClientRect(), area = box.getBoundingClientRect();
      const usage = box.querySelector('dd').getBoundingClientRect();
      return box.scrollTop > 0 && box.scrollWidth <= box.clientWidth && r.top >= area.top && usage.bottom <= area.bottom && area.bottom <= innerHeight;
    }));
    ok('remaining tokens are distinct from compaction counts', (await page.locator('#about').innerText()).includes('12,500 남음'));
    await page.keyboard.press('Escape');
    for (const width of [650, 390, 320]) {
      await page.setViewportSize({ width, height: 740 });
      ok(`title menu button does not overlap the name or model at ${width}`, await menu.evaluate(el => {
        const r = el.getBoundingClientRect(), top = el.closest('.top');
        return r.left >= top.querySelector('h1').getBoundingClientRect().right && r.right <= top.querySelector('.model-pick').getBoundingClientRect().left;
      }));
    }
    pi.say('summary', '첫 번째 요약', { tokens_before: 87500 });
    pi.say('summary', '두 번째 요약', { tokens_before: 76321 });
    pi.say('summary', '분기 기록');
    pi.put({ state: 'idle', compacting: undefined, context: { used: null, window: 100000 } });
    await t.until('two compactions and a branch summary', async () => await page.locator('.entries details.call').count() >= 4 && (await t.main()).includes('76,321'));
    await page.locator('.write textarea').fill('그대로 둘 초안');
    await menu.click();
    await details.click();
    const jump = page.locator('#about .compact-jump');
    ok('latest loaded compaction available on mobile', await jump.isVisible() && (await jump.innerText()).includes('76,321'));
    if (await jump.isVisible()) {
      await jump.click();
      await t.until('jump opens only the newer compaction, not a branch summary', async () => await page.locator('.entries details[open]').filter({ hasText: '두 번째 요약' }).count() === 1 && !await page.locator('.entries details[open]').filter({ hasText: /첫 번째 요약|분기 기록/ }).count());
      if (opt.out) await page.screenshot({ path: join(opt.out, 'compact-ko.png') });
      ok('jump preserves draft and never sends', !pi.got.length && await page.locator('.write textarea').inputValue() === '그대로 둘 초안');
    }
    await menu.click(); await page.locator('#about').getByRole('button', { name: '대화 도구', exact: true }).click();
    await page.locator('#desk [data-tool="Connection check"]').click();
    await t.until('the connection check names the state in Korean', async () => (await page.locator('#desk').innerText()).includes('qwen4 · 대기'), 4000);
    await page.keyboard.press('Escape'); pi.put({ name: null, terminal: null, last: null }); await sleep(300); await page.keyboard.press('Control+k');
    await t.until('a session without a name has a Korean one in the quick switch', async () => (await page.locator('#quick').innerText()).includes('이름 없는 세션'), 4000);
    return [home, f];
  },

  // What a streamed word costs: the elements the browser styles again, which is the same on every computer.
  async splitEnds(browser) {
    const { home, f, t, pi, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t; teamChats(pis, f);
    await page.setViewportSize({ width: 1700, height: 950 });
    const [a, b] = pis, kept = () => page.evaluate(() => JSON.parse(sessionStorage.getItem('oms-split-layout') ?? '[]').length);
    await page.evaluate((panes) => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), [a, b].map(({ row }) => ({ id: row.id, boot: row.boot, project })));
    await t.go(`#/session/${b.row.id}`); await page.reload();
    await page.locator('.write textarea').first().waitFor(); await sleep(500);
    ok('a member opened by itself stands alone', await page.locator('.with-splits').count() === 0);
    const split = async () => {
      await page.locator('.write textarea').first().fill('/split'); await page.locator('.write textarea').first().press('Enter');
      // With their words in them: until then the buttons of a pane still move.
      await t.until('its group is back', async () => await page.locator('.with-splits .talk').evaluateAll((els) => els.length === 2 && els.every((el) => el.querySelector('.entries > :is(.user, .assistant)'))));
      await sleep(300);
    };
    await split();
    // Nobody has been in the other pane yet.
    await page.locator('.split-remove').last().click();
    await t.until('one chat is left', async () => await page.locator('.with-splits .talk').count() < 2);
    await t.until('and a closed chat does not come back with it', async () => await kept() === 0);
    await page.evaluate((panes) => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }])), [a, b].map(({ row }) => ({ id: row.id, boot: row.boot, project })));
    await page.reload(); await page.locator('.write textarea').first().waitFor(); await sleep(500);
    await split();
    // A failed download is told in the pane that shows the report.
    await page.route('**/api/v1/report', (route) => route.request().postDataJSON().download ? route.fulfill({ json: {} })
      : route.fulfill({ json: { name: 'note.csv', kind: 'csv', text: `${'a,'.repeat(40)}b\n${`${'1,'.repeat(40)}2\n`.repeat(100)}` } }));
    if (opt.socket) {
      const dir = join(a.row.directory, 'artifacts');
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'note.csv'), 'a,b\n1,2');
      a.say('assistant', 'A table. [note.csv](artifacts/note.csv)');
    } else a.say('assistant', 'A table.', { files: [{ id: 'f'.repeat(32), name: 'note.csv', kind: 'csv', size: 7, artifact: true }] });
    await page.locator('.entries button.preview').first().click();
    const viewer = page.locator('.split-tool[data-tool=viewer]');
    await viewer.locator('.report-content td').first().waitFor();
    const table = viewer.locator('.report-table'), place = () => table.evaluate((el) => [el.scrollLeft, el.scrollTop, el.closest('.split-tool').querySelector('.report-slot').scrollTop].join());
    await table.evaluate((el) => { el.scrollLeft = 300; el.scrollTop = 200; }); const was = await place();
    await viewer.getByRole('button', { name: /^Download/ }).first().click();
    await t.until('the viewer says why nothing came', async () => (await viewer.innerText()).includes('Download failed'));
    await viewer.getByRole('button', { name: 'Dismiss' }).click();
    await t.until('and is quiet again', async () => !(await t.main()).includes('Download failed'));
    ok('the table stays where it was read', was.startsWith('300') && await place() === was, `${was} ${await place()}`);
    return [home, f];
  },

  async drawCost(browser) {
    const { home, f, t, pi, pis, project } = await talking(browser, { together: true });
    const { page } = t; teamChats(pis, f);
    const cdp = await t.context.newCDPSession(page);
    let events = [], n = 0, text = '';
    cdp.on('Tracing.dataCollected', e => events.push(...e.value));
    for (let i = 0; i < 90; i++) pi.entries.push({ id: `cost${i}`, at: 1e9, kind: i % 3 ? 'assistant' : 'user', text: `Entry ${i}: ${'words and `code` '.repeat(i % 9 + 1)}`, cut: 0, images: 0 });
    pi.touch(); await t.says('Entry 89:');
    const cost = async () => {
      const draws = 5;
      pi.row.state = 'working'; pi.live = { text: text += 'start ', cut: 0 }; pi.touch(); await sleep(400);
      events = [];
      await cdp.send('Tracing.start', { transferMode: 'ReportEvents', traceConfig: { includedCategories: ['devtools.timeline', 'disabled-by-default-devtools.timeline'] } });
      for (let i = 0; i < draws; i++) { pi.live = { text: text += `word${n++} **bold** `, cut: 0 }; pi.touch(); await sleep(100); }
      const done = new Promise(r => cdp.once('Tracing.tracingComplete', r));
      await cdp.send('Tracing.end'); await done;
      return Math.round(events.filter(e => e.name === 'UpdateLayoutTree').reduce((sum, e) => sum + (e.args.elementCount ?? 0), 0) / draws);
    };
    const all = () => page.evaluate(() => document.querySelectorAll('*').length);
    const one = await cost(), of = await all();
    ok(`a streamed word leaves the rest of a long chat alone (${one} of ${of} elements)`, one > 0 && one < of / 5);
    await t.go('#/'); await page.locator('.home').waitFor(); await sleep(300);
    const asked = [], note = (q) => { if (/\/sessions\/s-open\?limit=/.test(q.url())) asked.push(new URL(q.url()).search); };
    page.on('request', note);
    await t.go('#/session/s-open'); await t.says('Entry 89:'); await sleep(600);
    page.off('request', note);
    ok('opening a chat reads its page once, and then only what follows', asked.filter(q => !q.includes('after=')).length === 1, asked.join(' '));
    await cdp.send('Performance.enable'); await page.emulateMedia({ reducedMotion: 'no-preference' });
    const styled = async () => (await cdp.send('Performance.getMetrics')).metrics.find((m) => m.name === 'RecalcStyleCount').value;
    await t.go('#/projects'); await page.locator('.spinWork').first().waitFor(); await sleep(1500);
    const from = await styled(); await sleep(1000); const turns = await styled() - from;
    ok(`an icon that turns does not draw the page again and again (${turns} times in a second)`, turns < 20 && await page.evaluate(() => document.getAnimations().some((a) => a.animationName === 'working-turn')));
    await page.emulateMedia({ reducedMotion: 'reduce' }); await t.go('#/session/s-open');
    await page.setViewportSize({ width: 1700, height: 950 });
    const panes = pis.slice(0, 4).map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id, tools: [{ id: panes[0].id, tab: 'agents' }] }])), panes);
    await page.reload(); await page.locator('.split-tool').waitFor(); await sleep(800);
    const split = await cost(), among = await all();
    ok(`and the other panes of a split view (${split} of ${among} elements)`, split > 0 && split < among / 5);
    return [home, f];
  },
  async goalClock(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const at = Math.floor(Date.now() / 1000), deadline = at + 12 * 3600;
    const goal = { state: 'active', objective: 'Run a twelve hour usability study and verify delivery.', total: 0, verified: 0, turns: 7, max_turns: 20, deadline };
    await page.route('**/sessions/s-open?limit=50*', async route => {
      const response = await route.fetch(), json = await response.json();
      json.session.goal = goal; await route.fulfill({ response, json });
    });
    const strip = page.locator('.chat-goal'), head = strip.locator('summary');
    const show = async () => { await page.reload(); await t.says('Which file is it?'); await head.waitFor({ timeout: 3000 }); closed = await head.innerText(); await head.click(); };
    let closed;
    await page.setViewportSize({ width: 320, height: 730 });
    await show();
    ok('an open goal says its deadline and turns once', /Deadline/.test(closed) && /7 turns/.test(closed) && (await strip.innerText()).split('Deadline').length === 2 && !/7 turns/.test(await strip.innerText()));
    ok('deadline is visible at 320px and turns are not completion', closed.includes('Deadline') && await strip.locator('progress').count() === 0 && await strip.evaluate(e => e.scrollWidth <= e.clientWidth && e.querySelector('summary').scrollWidth <= e.clientWidth));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'goal-clock.png') });
    Object.assign(goal, { state: 'paused', until: deadline + 500, total: 8, verified: 3 }); await show();
    ok('reset after deadline does not promise a restart', (await strip.innerText()).includes('after the deadline'));
    ok('paused summary keeps its objective visible', await head.evaluate(el => el.scrollWidth <= el.clientWidth && el.querySelector('span').clientWidth >= 40));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'goal-reset.png') });
    goal.until = at - 5; await show();
    ok('past reset is not a running goal', (await strip.innerText()).includes('paused') && (await strip.innerText()).includes('Reset time passed'));
    goal.deadline = at - 1; await show();
    ok('expired paused goal cannot be resumed', (await strip.innerText()).includes('Deadline passed') && (await strip.innerText()).includes('new goal'));
    Object.assign(goal, { objective: '목표 상세 내용을 끝까지 읽을 수 있습니다. '.repeat(32), max_workers: 4 });
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await show();
    const copy = strip.locator('.goal-copy');
    await copy.evaluate(el => el.scrollTop = el.scrollHeight);
    ok('long goal scrolls inside the card with limits and disclosure still visible', await strip.evaluate(el => {
      const body = el.querySelector('.goal-copy'), summary = el.querySelector('summary');
      return body.scrollTop > 0 && el.innerText.includes('워커 한도 4') && summary.querySelector('svg') &&
        getComputedStyle(summary.querySelector('svg')).transitionDuration === '0s' && el.querySelector('.goal-preview').offsetWidth === 0;
    }));
    await head.press('Space');
    await t.until('keyboard folds the goal and keeps focus and the latest position', async () => await head.evaluate(el => el === document.activeElement && !el.parentElement.open) && await t.gap() < 2);
    await page.setViewportSize({ width: 650, height: 262 });
    await head.click();
    await t.until('landscape goal toggle stays below the sticky heading', () => head.evaluate(el => {
      const r = el.getBoundingClientRect();
      return el.parentElement.open && el.contains(document.elementFromPoint(r.x + 18, r.y + r.height / 2));
    }));
    ok('no goal action was sent', !pi.got.length);
    return [home, f];
  },

  async projectDraft(browser) {
    const { home, f, t, project, pis } = await talking(browser, { together: true });
    const { page } = t;
    await page.setViewportSize({ width: 320, height: 672 });
    await page.evaluate(project => {
      sessionStorage.setItem(`oms-box project ${project}`, JSON.stringify({ draft: 'Review the layout', sent: [] }));
      sessionStorage.setItem('oms-box s-other', JSON.stringify({ draft: 'Keep me', sent: [] }));
    }, project);
    await page.reload(); await t.says('Which file is it?'); await t.go(`#/project/${project}`);
    const offer = page.locator('.offer'), choose = offer.getByRole('button', { name: 'Choose session…' });
    const draft = () => page.evaluate(id => JSON.parse(sessionStorage.getItem(`oms-box project ${id}`))?.draft, project);
    await offer.getByRole('button', { name: 'Discard draft…' }).click();
    ok('discard is explicit and defaults to cancel', await page.locator('#ask button:focus').innerText() === 'Go back' && await draft() === 'Review the layout');
    await page.keyboard.press('Escape');
    const quick = page.locator('#quick');
    await choose.click(); await quick.locator('input').fill('s-other');
    ok('choice warns about appending before showing a long model', await quick.locator('.destination small').evaluate(e => e.innerText.startsWith('Append to draft') && e.clientWidth > 130));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'draft-target.png') });
    const moved = async route => {
      const response = await route.fetch(), json = await response.json();
      Object.assign(json.sessions.find(s => s.id === 's-other'), { boot: 'changed', name: 'Restarted target' });
      await route.fulfill({ response, json });
    };
    const refresh = async changed => {
      await page.evaluate(async () => (await import('/api.js')).refresh('/sessions'));
      await t.until('session identity updated', async () => page.evaluate(async changed => {
        const s = (await import('/api.js')).last('/sessions').sessions.find(s => s.id === 's-other');
        const row = document.querySelector('#main a[href="#/session/s-other"]');
        return (s.boot === 'changed') === changed && !!row && row.textContent.includes('Restarted target') === changed;
      }, changed));
    };
    await page.route('**/api/v1/sessions', moved); await refresh(true);
    await page.keyboard.press('Enter');
    ok('restarted session cannot take the project draft', await quick.isVisible() && (await quick.innerText()).includes('Session or draft changed') && await draft() === 'Review the layout');
    await page.keyboard.press('Escape'); await page.unroute('**/api/v1/sessions', moved); await refresh(false);
    await choose.click(); await quick.locator('input').fill('s-other'); await page.keyboard.press('Enter');
    await t.until('chosen session has both drafts', async () => page.url().endsWith('#/session/s-other') && await page.locator('.write textarea').inputValue() === 'Keep me\n\nReview the layout');
    ok('a move is not a send', !await draft() && pis.every(p => !p.got.length));
    t.closedSession = 's-closed';
    await page.evaluate(project => {
      sessionStorage.setItem('oms-box s-closed', JSON.stringify({ project, draft: 'Existing draft',
        sent: ['lost', 'unknown', 'unsure'].map((state, i) => ({ id: `test${i}`, state, text: `Fixture text ${i}`.repeat(60), at: Date.now(), doubt: i > 0 })) }));
    }, project);
    await page.reload(); await t.go('#/session/s-closed'); await t.says('not open in any Pi');
    await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: async text => { window.copiedText = text; } } }));
    const receipts = page.locator('.mine');
    ok('closed receipts offer copy, not retry or unavailable restore', await receipts.getByText('Copy text', { exact: true }).count() === 3 && !/Send again|Back into the box/.test((await receipts.allInnerTexts()).join(' ')));
    await receipts.last().getByText('Copy text', { exact: true }).click();
    ok('copy uses full text and keeps delivery uncertainty', await page.evaluate(() => {
      const saved = JSON.parse(sessionStorage.getItem('oms-box s-closed'));
      return window.copiedText === 'Fixture text 2'.repeat(60) && saved.sent[2].doubt && saved.draft === 'Existing draft';
    }));
    await receipts.last().getByText('Remove receipt…').click(); await page.keyboard.press('Escape');
    ok('cancel preserves all receipts', await receipts.count() === 3 && pis.every(p => !p.got.length));
    return [home, f];
  },

  async findDraft(browser) {
    const { home, f, t, project, pi } = await talking(browser);
    const { page } = t;
    await page.setViewportSize({ width: 320, height: 680 });
    await page.evaluate(project => {
      for (const [id, draft] of [['lost', 'Unsent message'], ['unused', ''], ['project ' + project, 'Review this' + ' long draft'.repeat(500)]]) {
        const pictures = id === 'lost' ? [{ name: '검토.md', size: 200 }, { width: 600, height: 420 }] : [];
        sessionStorage.setItem('oms-box ' + id, JSON.stringify({ draft, sent: [], pictures }));
      }
    }, project);
    await page.reload(); await t.says('Which file is it?'); await t.go('#/');
    await page.keyboard.press('Control+k');
    const quick = page.locator('#quick'), desk = page.locator('#desk');
    await quick.locator('[data-scope=draft]').click();
    ok('only a count in quick switch, no contents or filenames', await quick.locator('.destination').count() === 1 && !/검토|Unsent message|Review this/.test(await quick.innerText()));
    await quick.getByText('Manage drafts', { exact: true }).click();
    const rows = desk.locator('.draft-shelf > div:visible');
    ok('closed and project drafts, no empty records', await rows.count() === 2 && (await desk.innerText()).includes('600 × 420') && await desk.evaluate(el => el.scrollWidth <= el.clientWidth));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'recover-drafts.png') });
    await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: async () => { throw Error('denied'); } } }));
    await rows.filter({ hasText: 'Review this' }).getByText('Copy draft', { exact: true }).click();
    ok('clipboard denied: whole draft selected for manual copy', await desk.locator('textarea').evaluate(el => el.readOnly && el.selectionStart === 0 && el.selectionEnd === el.value.length && el.value.length > 5000 && el.parentNode.scrollWidth <= el.parentNode.clientWidth));
    await desk.getByRole('searchbox').fill('검토'.normalize('NFD'));
    ok('search by Korean file name', await rows.count() === 1 && (await rows.innerText()).includes('Unsent message'));
    ok('unavailable chat is labelled before navigation', (await rows.innerText()).includes('Not in session list'));
    await page.evaluate(() => {
      const drop = Storage.prototype.removeItem;
      Storage.prototype.removeItem = function (key) {
        if (key === 'oms-box lost') throw new DOMException('denied', 'SecurityError');
        return drop.call(this, key);
      };
    });
    page.once('dialog', d => d.accept()); await rows.getByText('Discard draft', { exact: true }).click();
    ok('refused deletion keeps the tab and memory in sync', (await desk.innerText()).includes('storage unavailable') && await page.evaluate(async () => !!sessionStorage.getItem('oms-box lost') && (await import('/box.js')).hasDraft('lost')));
    await desk.getByRole('searchbox').fill('검토');
    await page.evaluate(async () => (await import('/box.js')).write('lost', 'A newer edit'));
    page.once('dialog', d => d.accept()); await rows.getByText('Discard draft', { exact: true }).click();
    ok('an old confirmation cannot discard a newer edit', (await desk.innerText()).includes('Draft changed') && (await desk.innerText()).includes('A newer edit') && !pi.got.length);
    await page.keyboard.press('Escape');
    return [home, f];
  },

  async draftCapacity(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    await page.setViewportSize({ width: 320, height: 720 });
    await page.addInitScript(() => {
      if (sessionStorage.getItem('seeded-drafts')) return;
      sessionStorage.setItem('seeded-drafts', 'yes');
      for (let i = 0; i < 40; i++) sessionStorage.setItem(`oms-box draft${i}`, JSON.stringify({
        draft: i ? `Keep ${i}` : '', sent: i ? [] : [{ id: 'uncertain', state: 'unsure', text: 'Never replay', doubt: true }],
      }));
    });
    await page.reload(); await t.says('Which file is it?');
    const check = () => page.evaluate(() => Object.keys(sessionStorage).filter(k => k.startsWith('oms-box ')).length === 40 && JSON.parse(sessionStorage.getItem('oms-box draft0'))?.sent[0].id === 'uncertain');
    ok('opening session 41 preserves drafts and delivery receipts', await check());
    const manage = page.getByRole('button', { name: 'Manage drafts' });
    ok('capacity offers draft management before typing', await manage.isVisible());
    if (await manage.isVisible()) {
      await manage.click();
      const desk = page.locator('#desk');
      ok('capacity view fits 320px and never offers receipt deletion', await desk.evaluate(el => el.scrollWidth <= el.clientWidth) && await desk.getByRole('button', { name: 'Discard draft' }).count() === 39);
      const search = desk.getByRole('searchbox');
      await search.fill('keep 23');
      ok('find a draft by preview', await desk.getByRole('button', { name: 'Discard draft' }).count() === 1 && (await desk.innerText()).includes('draft23'));
      await search.fill('draft0');
      ok('delivery receipt can be inspected, not removed', await desk.getByRole('button', { name: 'Discard draft' }).count() === 0 && (await desk.innerText()).includes('Receipts: 1'));
      await search.fill('');
      if (opt.out) await page.screenshot({ path: join(opt.out, 'drafts-phone.png') });
      const discard = desk.getByRole('button', { name: 'Discard draft' }).first();
      page.once('dialog', d => d.dismiss()); await discard.click();
      ok('cancel leaves 40 entries', await check());
      page.once('dialog', d => d.accept()); await discard.click();
      const field = page.locator('.write textarea');
      await field.fill('New draft after cleanup'); await page.reload();
      await t.until('new draft restored and original receipt untouched', async () => await field.inputValue() === 'New draft after cleanup' && await check());
      ok('capacity cleanup never sends', !pi.got.length);
    }
    return [home, f];
  },

  async readingSync(browser) {
    const { home, f, t } = await talking(browser, { terminal: true });
    const { page } = t, dialog = page.locator('#desk');
    const choose = name => dialog.getByRole('button', { name, exact: true }).first().click({ timeout: 4000 });
    const open = async () => {
      await page.locator('.talk .down').click();
      await page.locator('#about').getByRole('button', { name: 'Conversation tools', exact: true }).click();
      await choose('Sync reading list');
    };
    const star = page.locator('.entries .star').first();
    await star.press('Enter');
    await open();
    page.once('dialog', d => d.accept()); await choose('Publish this tab');
    await t.until('bookmark published', async () => (await dialog.innerText()).includes('Published'));
    await choose('Close'); await star.press('Enter');
    ok('bookmark removed locally', await star.getAttribute('aria-pressed') === 'false');
    await open();
    let confirmation;
    page.once('dialog', async d => { confirmation = d.message(); await d.accept(); });
    await choose('Use server copy');
    ok('replacement preview names the bookmark count', /1 bookmark/.test(confirmation));
    await t.until('import updates visible stars without a reload', async () => await star.getAttribute('aria-pressed') === 'true', 1500);
    await star.press('Enter');
    ok('one click removes the imported bookmark', await star.getAttribute('aria-pressed') === 'false');
    // pagehide saves the old tab index; seed the next page after that write.
    await page.addInitScript(() => sessionStorage.setItem('oms-reading-list', JSON.stringify([['s-open', { stars: Array.from({ length: 50 }, (_, i) => `old-${i}`) }]])));
    await page.reload(); await t.says('Which file is it?');
    let warning = '';
    page.once('dialog', async d => { warning = d.message(); await d.dismiss(); });
    await star.press('Enter');
    ok('bookmark cap is visible and old stars survive', warning.includes('50') && await star.getAttribute('aria-pressed') === 'false' && await page.evaluate(() => JSON.parse(sessionStorage.getItem('oms-reading-list')).find(([id]) => id === 's-open')[1].stars.includes('old-0')));
    return [home, f];
  },

  async studio(browser) {
    const { home, f, one, t, pi, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    const dialog = page.locator("#desk");
    const choose = (name) => dialog.getByRole("button", { name, exact: true }).first().click();
    const keeps = async (name, text) => {
      let asked = 0;
      page.once("dialog", (d) => { asked++; return d.dismiss(); });
      await dialog.locator("textarea").first().press("Escape"); await sleep(100);
      ok(`${name}: Escape asks before edited text is lost`, asked === 1 && await dialog.locator("textarea").first().inputValue() === text);
    };
    const open = async (label) => {
      await page.locator(".talk .down").click();
      await page.locator("#about").getByRole("button", { name: "Conversation tools", exact: true }).click();
      await choose(label);
    };
    await t.go("#/projects");
    const endpoint = `**/api/v1/projects/${project}/open`;
    // The socket fixture has no tmux pane. Supply the terminal binding of the fake open.
    const sessions = "**/api/v1/sessions";
    await page.route(sessions, (r) => r.fulfill({ json: { sessions: pis.map((p) => p.row), others: [], silent: [] } }));
    let opens = 0;
    await page.route(endpoint, (route) => {
      opens++;
      return route.fulfill({ json: { result: "already", terminal: pi.row.terminal } });
    });
    await page.getByRole("button", { name: "＋ Add project" }).click();
    await dialog.locator("input").fill(one);
    await choose("Add & open Pi");
    await t.until("registering an existing directory goes straight to the matching Pi", async () => page.url().endsWith("#/session/s-open") && await page.locator(".talk .down").isVisible());
    ok("one open, no message", opens === 1 && !pi.got.length);
    await page.unroute(endpoint);
    await page.unroute(sessions);
    const dir = join(home.dir, ".pi/agent/sessions", `--${one.slice(1).replaceAll("/", "-")}--`);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "history.jsonl"), [{ type: "session", id: "closed-test", cwd: one }, { type: "message", message: { role: "user", content: "previous private question" } }].map((r) => JSON.stringify(r)).join("\n"));
    await open("Pi history");
    await dialog.locator("input").fill("previous private");
    await choose("Search");
    await t.until("saved Pi messages found by project", async () => (await dialog.innerText()).includes("closed-test"));
    await choose("Close");
    let release;
    const delayed = new Promise(resolve => { release = resolve; });
    const originalSize = page.viewportSize();
    const deep = 'src/components/UI/project/tree/view/util/color/colormapper-swatch.test.tsx';
    await page.route('**/studio', r => r.fulfill({ json: { paths: [deep, 'src/helpers.js', 'a.txt'], more: false } }), { times: 1 });
    await page.setViewportSize({ width: 320, height: 730 });
    await open('Project files');
    const leaf = dialog.getByRole('button', { name: deep, exact: true });
    await leaf.waitFor({ timeout: 4000 });
    ok('eight folder levels leave room for the filename on phones', await leaf.evaluate(el => el.clientWidth >= 150 && el.offsetHeight < 90 && el.closest('dialog').scrollWidth <= el.closest('dialog').clientWidth));
    ok('phone folder counts share a single touch row', await dialog.locator('.file-folder summary').first().evaluate(el => el.offsetHeight >= 44 && el.offsetHeight <= 48));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'project-tree-phone.png') });
    await choose('Collapse all'); ok('nested path folds away', !await leaf.isVisible());
    await choose('Expand all'); ok('nested path returns', await leaf.isVisible());
    const firstFolder = dialog.locator('.file-folder summary').first();
    await firstFolder.press('ArrowLeft'); await page.keyboard.press('ArrowDown');
    ok('arrows skip collapsed paths', await dialog.locator('button[title="a.txt"]:focus').count() === 1);
    await page.keyboard.press('Home'); await page.keyboard.press('ArrowRight'); await page.keyboard.press('ArrowRight');
    ok('right expands then enters a folder', await dialog.locator('summary:focus bdi').textContent() === 'components');
    await page.keyboard.press('ArrowLeft'); await page.keyboard.press('ArrowLeft');
    ok('left collapses then returns to the parent', await firstFolder.evaluate(el => el === document.activeElement));
    await choose('Close'); await page.setViewportSize(originalSize);
    const firstList = page.waitForRequest(r => r.url().endsWith('/studio'), { timeout: 4000 });
    await page.route('**/studio', async r => { await delayed; await r.continue(); }, { times: 1 });
    try {
      await open('Project files');
      await firstList;
      const filter = dialog.getByPlaceholder('Filter project paths');
      await filter.fill('not-a-file'); await filter.press('Enter');
      await filter.fill('a.txt'); await filter.press('Enter');
    } finally { release(); }
    await t.until('latest submitted filter wins over an in-flight initial list', async () => (await dialog.innerText()).includes('1 listed') && await dialog.getByRole('button', { name: 'a.txt', exact: true }).isVisible());
    await choose("a.txt");
    const projectText = dialog.locator("textarea");
    const projectSave = dialog.getByRole("button", { name: "Save to project" });
    ok("unchanged file cannot be saved", await projectSave.isDisabled());
    await projectText.fill("한".repeat(17000));
    ok("file limit counts UTF-8 bytes", await projectSave.isDisabled() && (await dialog.innerText()).includes("Too large"));
    const finder = dialog.getByRole('textbox', { name: 'Find in file' });
    const editSize = page.viewportSize();
    const longText = 'hello ' + 'x\t한글'.repeat(120) + 'needle' + '\n'.repeat(70) + 'needle   second';
    for (const width of [1440, 320]) {
      await page.setViewportSize({ width, height: width === 320 ? 640 : 850 });
      await projectText.fill(longText);
      await projectText.press('Control+f'); await finder.fill('needle'); await finder.press('Enter');
      ok('long line and search field visible at ' + width, await finder.evaluate(e => e.clientWidth >= 120 && e === document.activeElement)
        && await projectText.evaluate(e => e.selectionStart === 486 && e.scrollLeft + e.clientWidth > e.scrollWidth - 70));
      if (opt.out && width === 320) await page.screenshot({ path: join(opt.out, 'file-search-phone.png') });
      await page.keyboard.press('Enter');
      ok('repeat Enter finds next line without replacing text at ' + width, await projectText.inputValue() === longText && await projectText.evaluate(e => e.selectionStart === 562 && e.scrollLeft < 10));
      await page.keyboard.press('Shift+Enter');
      await dialog.locator('.file-find span button').click();
      ok('explicit jump focuses the previous match at ' + width, await projectText.evaluate(e => e === document.activeElement && e.selectionStart === 486));
    }
    await page.setViewportSize(editSize);
    await projectText.fill("Browser edit\n");
    await projectText.press("Control+f");
    await finder.fill("edit"); await finder.press("Enter");
    ok("editor selects the literal match", await projectText.evaluate((el) => el.value.slice(el.selectionStart, el.selectionEnd)) === "edit");
    await choose("Highlight");
    ok("numbered preview preserves edits", await dialog.locator(".file-code pre.numbered").textContent() === "Browser edit\n");
    await choose("Edit");
    page.once("dialog", (d) => d.dismiss());
    await choose("Close");
    page.once("dialog", (d) => d.dismiss());
    await projectText.press("Escape");
    ok("canceling both close paths preserves edits", await projectText.inputValue() === "Browser edit\n" && (await dialog.innerText()).includes("Unsaved"));
    let leaving = null;
    page.once("dialog", (d) => { leaving = d.type(); return d.dismiss(); });
    await projectText.press("End");
    await page.evaluate(() => { setTimeout(() => location.reload()); });
    await t.until("a reload asks before it drops an edit", async () => leaving === "beforeunload", 3000);
    ok("and staying keeps the edit", await projectText.inputValue() === "Browser edit\n");
    page.once("dialog", (d) => d.accept());
    await projectText.press("Control+s");
    await t.until("owner saves an existing file", async () => readFileSync(join(one, "a.txt"), "utf8") === "Browser edit\n");
    await t.until("a save keeps the editor open, ready to stage", async () => (await dialog.innerText()).includes("Saved a.txt") && await projectText.inputValue() === "Browser edit\n" && await dialog.getByRole("button", { name: "Stage this file", exact: true }).isEnabled());
    await choose("Close");
    const draftField = page.locator(".write textarea");
    await draftField.fill("Before review");
    await t.until("session list includes this draft before the search snapshot", async () => (await page.locator('.projs a[href="#/session/s-open"]').innerText()).includes("Draft"));
    await page.keyboard.press("Control+k");
    await page.locator('#quick [data-scope="draft"]').click();
    ok("draft filter isolates the conversation", await page.locator("#quick .destination").count() === 1);
    await page.locator('#quick [data-scope="command"]').click();
    if (opt.out) await page.screenshot({ path: join(opt.out, "quick-tools.png") });
    const savedSize = page.viewportSize();
    await page.setViewportSize({ width: 360, height: 780 });
    ok("phone filters fit the dialog", await page.locator(".jump-filters").evaluate((el) => el.scrollWidth <= el.clientWidth));
    if (opt.out) await page.screenshot({ path: join(opt.out, "quick-phone.png") });
    await page.setViewportSize({ width: 360, height: 430 });
    const shortFilter = page.locator('.jump-filters select');
    await shortFilter.waitFor({ state: 'visible' });
    ok('keyboard view retains selected filter and at least three complete results', await shortFilter.inputValue() === 'command' && await page.locator('#quick .destination').nth(2).evaluate((el) => el.getBoundingClientRect().bottom <= Math.min(innerHeight, el.parentElement.getBoundingClientRect().bottom)));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'quick-keyboard.png') });
    await shortFilter.selectOption('draft');
    ok('short view can still switch to drafts', await page.locator('#quick .destination').count() === 1);
    await page.keyboard.press('Escape');
    ok('closing the compact filter returns to the original draft', await draftField.evaluate((el) => document.activeElement === el && el.value === 'Before review'));
    await draftField.blur();
    await page.locator('button.switcher').click();
    await page.locator('#switcher .quick-open').click();
    await shortFilter.selectOption('command');
    await page.setViewportSize(savedSize);
    await t.until('filter survives returning to full height', () => page.locator('#quick [data-scope="command"][aria-pressed=true]').isVisible());
    await page.locator("#quick input").fill("Git & PRs");
    await page.keyboard.press("Enter");
    await t.until("working tree diff shows that edit", async () => (await dialog.textContent()).includes("+Browser edit"));
    await dialog.getByText("Working tree", { exact: true }).click();
    await choose("Side by side");
    ok("split view puts additions on the right", (await dialog.locator(".diff-pair:visible .diff-new").allTextContents()).includes("+Browser edit"));
    await choose("Next unreviewed");
    await choose("Reviewed");
    ok("review progress is scoped to the diff", await dialog.getByText("1/1 reviewed in this view").isVisible());
    if (opt.out) await page.screenshot({ path: join(opt.out, "review-location.png") });
    const subject = dialog.getByPlaceholder('Commit subject'), description = dialog.getByPlaceholder('PR description');
    await subject.fill('Keep this title');
    await dialog.getByText('Create draft PR for an already pushed branch', { exact: true }).click();
    await description.fill('Keep my description');
    await choose('Refresh Git');
    await t.until('refresh keeps unchanged Git form and comparison', async () => (await dialog.innerText()).includes('Preview unchanged') && await subject.inputValue() === 'Keep this title' && await description.inputValue() === 'Keep my description' && await dialog.locator('.diff-pair:visible').count() === 1);
    await choose("Quote change in draft");
    await t.until("quote appends a specific hunk without sending", async () => {
      const text = await draftField.inputValue();
      return text.startsWith("Before review") && text.includes("> diff --git a/a.txt b/a.txt") && text.includes("> @@") && text.includes("> +Browser edit") && !pi.got.length;
    });
    const wide = page.viewportSize();
    await page.setViewportSize({ width: 390, height: 844 });
    ok('a phone does not zoom when a place of the review is chosen', await dialog.locator('.review-nav select').evaluate((el) => parseFloat(getComputedStyle(el).fontSize)) >= 16);
    await page.setViewportSize(wide);
    ok('quote keeps the review open', await dialog.isVisible() && await dialog.locator('.review-nav [aria-pressed=true]').count() === 1);
    page.once('dialog', d => d.dismiss()); await choose('Close');
    ok('cancel close retains the Git form', await dialog.isVisible() && await description.inputValue() === 'Keep my description');
    writeFileSync(join(one, 'a.txt'), 'Different preview\n');
    await choose('Refresh Git');
    await t.until('a new diff resets marks but not the same-branch form', async () => (await dialog.textContent()).includes('+Different preview') && !await dialog.locator('.review-nav [aria-pressed=true]').count() && await subject.inputValue() === 'Keep this title');
    // Simulate the write and a new checkout without changing a branch or calling GitHub.
    const branchName = dialog.getByPlaceholder('oms/new-branch');
    let asked = 0; const count = (d) => { asked++; d.dismiss(); };
    page.on('dialog', count); await choose('Create & switch'); page.off('dialog', count);
    ok('a branch without a name is not asked about: its field waits for one', !asked && await branchName.evaluate((e) => e === document.activeElement) && (await dialog.innerText()).includes('Fill in this field first.'), asked);
    await branchName.fill('oms/test-form');
    await page.route('**/studio', r => r.fulfill({ json: { output: 'Simulated branch switch' } }), { times: 1 });
    page.once('dialog', d => d.accept()); await choose('Create & switch');
    await t.until('simulated branch switch finished', async () => (await dialog.innerText()).includes('Simulated branch switch'));
    await page.route('**/studio', async r => {
      const response = await r.fetch();
      await r.fulfill({ response, json: { ...await response.json(), head: 'b'.repeat(40), branch: 'oms/test-form' } });
    }, { times: 1 });
    await choose('Refresh Git');
    await t.until('switch clears only the submitted branch name and labels the new target', async () => (await dialog.innerText()).includes('Branch changed to oms/test-form') && !await branchName.inputValue() && await subject.inputValue() === 'Keep this title' && await description.inputValue() === 'Keep my description');
    page.once('dialog', d => d.accept()); await choose('Close');
    writeFileSync(join(one, 'a.txt'), 'Browser edit\n');
    await draftField.fill("");
    await open("Git & PRs");
    await dialog.getByText("Select file to stage", { exact: true }).click();
    await choose("a.txt");
    await dialog.getByText("Stage this file", { exact: true }).waitFor();
    if (opt.out) await page.screenshot({ path: join(opt.out, "studio-diff.png") });
    page.once("dialog", (d) => d.dismiss()); await choose("Stage this file");
    ok("stage cancellation leaves the file review open", await dialog.getByText("Stage this file", { exact: true }).isVisible());
    await choose("Close");
    await open("Sync reading list");
    page.once("dialog", (d) => d.accept());
    await choose("Publish this tab");
    await t.until("marks go to the terminal-granted server", async () => (await dialog.innerText()).includes("Published"));
    await choose("Close");
    await open("Sync reading list");
    await t.until("a later read sees the revision", async () => (await dialog.innerText()).includes("Revision 1"));
    await choose("Close");
    ok("no prompt sent by project actions", !pi.got.length);
    const savedQueues = [];
    await page.route("**/api/v1/sessions/*/queue", (r) => {
      const req = r.request().postDataJSON();
      if (req.rows) savedQueues.push(req.rows);
      return r.fulfill({ json: { result: "ok", rows: req.rows || ["review", "explain"], version: "1".repeat(32), paused: false } });
    });
    await open("Editable queue");
    await dialog.getByRole("button", { name: "↓", exact: true }).first().click();
    ok("the moved row keeps the focus", await page.evaluate(() => document.activeElement.textContent === "↑" && document.activeElement.closest(".desk-list > div")?.querySelector("textarea").value === "review"));
    await dialog.locator("textarea").first().fill("edited");
    await keeps("Editable queue", "edited");
    await dialog.getByRole("button", { name: "Remove", exact: true }).last().click();
    page.once("dialog", (d) => d.accept());
    await choose("Save queue");
    await t.until("only the confirmed replacement queue is sent", async () => JSON.stringify(savedQueues) === '[["edited"]]');
    await choose("Close");
    ok("worker installs over a same-origin secure context", await page.evaluate(async () => {
      const worker = await navigator.serviceWorker.register("/push-worker.js");
      await navigator.serviceWorker.ready;
      return worker.unregister();
    }));
    // A phone chooses in its settings whose pushes it gets. Its push service is played here.
    const phone = await Tab.open(browser, f.base, home.code("--control", "--terminal"), { viewport: { width: 390, height: 844 }, hasTouch: true }), small = phone.page, told = small.locator("#desk .settings-list:has(.no-notices)");
    await small.addInitScript(() => {
      let sub = null;
      Notification.requestPermission = async () => "granted";
      PushManager.prototype.getSubscription = async () => sub;
      PushManager.prototype.subscribe = async () => (sub = { endpoint: "https://web.push.apple.com/one", unsubscribe: async () => { sub = null; return true; } });
    });
    let gets = null;
    await small.route("**/api/v1/sessions/*/push", (r) => {
      const { endpoint, enable } = r.request().postDataJSON(), whose = r.request().url().split("/").at(-2);
      if (enable !== undefined) gets = enable ? whose : null;
      return r.fulfill({ json: { result: "ok", v: 1, key: "B".repeat(87), failed: false, active: !!endpoint && gets === whose } });
    });
    await small.reload(); await phone.go("#/session/s-open"); await phone.says("Which file is it?");
    await openSettings(small); await told.getByRole("button").first().tap();
    const sheet = small.locator("#desk"), turn = async (name) => { await sheet.getByRole("button", { name, exact: true }).tap(); await phone.until(`${name}: the sheet says that it is on`, async () => (await sheet.innerText()).includes("Enabled for this session.")); };
    ok("the settings of a phone lead to the pushes of the conversation that was read last", (await sheet.innerText()).includes(pi.row.name));
    await turn("Enable push"); await sheet.getByRole("button", { name: "Close", exact: true }).tap();
    await openSettings(small);
    ok("they say which one is on, and every row is large enough to touch", gets === "s-open" && await told.evaluate((el) => /^.*On$/.test(el.querySelector("button").innerText.replace(/\s+/g, " ")) && [...el.querySelectorAll("button")].filter((b) => /On$/.test(b.innerText)).length === 1 && [...el.querySelectorAll("button")].every((b) => b.offsetHeight >= 44)));
    await told.getByRole("button").nth(1).tap(); await turn("Switch to this conversation");
    const other = gets; ok("one press moves them to another conversation", other && other !== "s-open", other);
    await sheet.getByRole("button", { name: "Close", exact: true }).tap(); await phone.go("#/inbox");
    await small.evaluate(() => {
      globalThis.waits = 1;
      ServiceWorkerRegistration.prototype.getNotifications = async () => [{ close: () => { waits--; } }];
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await phone.until("who looks at the page has read the push", () => small.evaluate(() => waits === 0));
    const press = () => small.evaluate(() => navigator.serviceWorker.dispatchEvent(new MessageEvent("message", { data: "pushed" })));
    const at = () => small.evaluate((id) => location.hash === `#/session/${id}` && !!document.querySelector(".talk .write textarea"), other);
    await press(); await phone.until("a press on a push opens the conversation that it is about", at);
    const steps = await small.evaluate(() => { globalThis.same = document.querySelector(".talk .write textarea"); return history.length; });
    await press(); await sleep(150);
    ok("and leaves one that is open as it is", await small.evaluate((steps) => history.length === steps && document.querySelector(".talk .write textarea") === same, steps));
    await small.evaluate(() => { location.hash = "#/pushed"; }); await phone.until("so does the address that a closed page is opened at", at);
    await openSettings(small); await told.getByRole("button").nth(1).tap(); await sheet.getByRole("button", { name: "Switch to this conversation", exact: true }).waitFor();
    await small.evaluate(() => { PushManager.prototype.subscribe = async () => { throw Error("No push service"); }; });
    await sheet.getByRole("button", { name: "Switch to this conversation", exact: true }).tap();
    await phone.until("a switch that fails says that the other one is off too", async () => (await sheet.innerText()).includes("No push service The other conversation no longer notifies this device."));
    await sheet.getByRole("button", { name: "Close", exact: true }).tap();
    await small.evaluate(() => { PushManager.prototype.getSubscription = async () => ({ endpoint: "https://web.push.apple.com/one" }); });
    gets = null; await small.evaluate(([id, boot]) => localStorage.setItem("oms-push", JSON.stringify({ id, boot })), [other, pis.find((p) => p.row.id === other).row.boot]);
    await openSettings(small);
    await phone.until("after Pi forgot this phone the settings no longer say that it is on", () => small.evaluate(() => !localStorage.getItem("oms-push") && !/On$/m.test(document.querySelector("#desk .settings-list:has(.no-notices)").innerText)));
    const sent = [];
    await page.route("**/api/v1/sessions/*/send", (r) => { const ask = r.request().postDataJSON(); sent.push(ask); return r.fulfill({ json: ask.target.model === "second/model" ? { result: "refused", why: "it compacts" } : { result: "handed" } }); });
    pis[1].put({ state: "idle", project_id: project, directory: one, model: "second/model" });
    pi.put({ state: "idle", model: "first/model" });
    await page.reload();
    await t.says("Which file is it?");
    await open("Hand off");
    await dialog.locator("textarea").fill("Only what matters");
    await keeps("Hand off", "Only what matters");
    page.once("dialog", (d) => d.accept()); await choose("Close");
    await open("Ask two models");
    await dialog.locator("textarea").fill("Compare this question");
    await keeps("Ask two models", "Compare this question");
    page.once("dialog", (d) => d.accept());
    await choose("Send to both");
    await t.until("two targeted sends", async () => sent.length === 2);
    await t.until("each outcome is told in words", async () => { const all = await dialog.innerText(); return all.includes("first/model: Pi has it.") && all.includes("second/model: Not sent: it compacts."); });
    ok("distinct tokens and models, same prompt", sent[0]?.id !== sent[1]?.id && sent.every((s) => s.text === "Compare this question") && new Set(sent.map((s) => s.target.model)).size === 2);
    await choose("Close");
    const draft = page.locator(".write textarea"); await draft.fill("Preserve this draft");
    const old = page.locator(".entries > .user").last(); await old.hover();
    await old.getByRole("button", { name: "Edit and resend" }).click();
    await dialog.locator("textarea").fill("Edited question");
    await keeps("Edit and resend", "Edited question");
    page.once("dialog", (d) => d.dismiss()); await choose("Send");
    ok("edited request needs confirmation", sent.length === 2);
    page.once("dialog", (d) => d.accept()); await choose("Send");
    await t.until("edited question sent as one targeted turn", async () => sent.length === 3 && sent[2].target.model === "first/model" && sent[2].text === "Edited question");
    await t.until("and told in words", async () => (await dialog.innerText()).includes("Pi has it."));
    await choose("Close");
    ok("separate draft preserved", await draft.inputValue() === "Preserve this draft");
    await open("Project files"); await choose("a.txt"); await choose("Pin beside chat");
    await t.until("pinned copy is read-only and alongside the draft", async () => (await page.locator(".code-dock pre").textContent()) === "Browser edit\n" && await draft.inputValue() === "Preserve this draft");
    await page.locator('.top [data-tab="agents"]').click();
    await page.locator(".with-splits.with-code .console").waitFor();
    ok("three columns without overlap", await page.evaluate(() => {
      const rect = (q) => document.querySelector(q).getBoundingClientRect();
      return rect(".talk").right <= rect(".code-dock").left && rect(".code-dock").right <= rect(".console").left && rect(".code-dock").width > 200;
    }));
    if (opt.out) await page.screenshot({ path: join(opt.out, "three-columns.png") });
    return [home, f];
  },
  async desk(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const box = page.locator(".write textarea"), dialog = page.locator("#desk");
    const open = async (label = "Conversation tools") => {
      await page.locator(".talk .down").click();
      await page.locator("#about").getByRole("button", { name: label, exact: true }).click();
    };
    const choose = (label) => dialog.getByRole("button", { name: label, exact: true }).first().click();
    await t.go("#/projects"); await t.go("#/session/s-open"); await t.go("#/inbox");
    await page.goBack();
    await t.until("back to the conversation", async () => await box.isVisible());
    const length = await page.evaluate(() => history.length);
    await open(); await choose("Project notes");
    await dialog.locator("textarea").fill("Not yet saved");
    let warned = 0;
    page.once("dialog", async d => { warned++; await d.dismiss(); });
    await page.evaluate(() => history.back());
    await t.until("Back respects the open editor", async () => warned === 1 && await dialog.isVisible() && page.url().endsWith("#/session/s-open") && await page.evaluate(() => history.length) === length);
    await choose("Save"); await choose("Close"); await page.goForward();
    await t.until("declining Back preserves Forward", async () => page.url().endsWith("#/inbox"));
    await page.goBack(); await box.waitFor();
    pi.put({ context: { used: 34000, window: 100000 }, renameable: true });
    pi.say("assistant", "", { calls: [{ name: "read", id: "read1", args: "path: src/hello.ts" }] });
    pi.say("tool", "const greeting = 'hello';", { call: "read1", tool: "read" });
    pi.say("tool", "src/hello.ts:1:2 expected a name\n시험/로그인.test.js:12 failed", { failed: true, tool: "bash", call: "check" });
    pi.say("assistant", "## Greeting\n\nHere is a shorter example.\n\n```ts\nconst say = 'Hi';\nconsole.log(say);\n```\n\n- [x] Write\n- [ ] Verify", { model: "local/test", tokens: 342, output_tokens: 32, estimated_usd: 0.0123 });
    await t.says("Here is a shorter example.");
    const reply = page.locator(".entries > .assistant").filter({ hasText: "shorter example" });
    await reply.hover();
    await reply.locator('[aria-label="Bookmark message"]').click();
    await reply.locator('[title="Line numbers"]').click();
    ok("numbering preserves the exact source", await reply.locator("pre.numbered").textContent() === "const say = 'Hi';\nconsole.log(say);");
    await reply.locator('[title="Collapse or expand code"]').click();
    ok("a folded block hides the source", !await reply.locator("pre").isVisible());
    await box.fill(""); await box.focus(); await page.keyboard.type("Look at @hel"); await page.locator(".commands").first().waitFor(); await page.keyboard.press("Tab");
    const picked = await box.inputValue(), back = []; for (let n = 0; n < 4; n++) { await page.keyboard.press("ControlOrMeta+z"); back.push(await box.inputValue()); }
    ok("what was written before a picked file can be undone", picked.startsWith("Look at @") && picked.endsWith(" ") && back.includes(""), JSON.stringify([picked, ...back]));
    await box.fill("Review @hel");
    await t.until("a path choice comes from a read", async () => (await page.locator(".commands").innerText()).includes("src/hello.ts"));
    await box.press("Tab");
    ok("Tab completes a path without sending", await box.inputValue() === "Review @src/hello.ts " && !pi.got.length);
    await open();
    await choose("Pin session");
    await open(); await choose("Focus mode");
    await page.locator(".focused-chat").waitFor();
    ok("focus hides sidebar", !await page.locator("#side-nav").isVisible());
    await page.getByRole("button", { name: "Exit focus", exact: true }).click();
    await open(); await choose("Tool timeline");
    ok("timeline pairs tool and result", (await dialog.textContent()).includes("const greeting"));
    await choose("Close");
    await open(); await choose("Reply history");
    ok("compare loaded answers", await dialog.locator(".compare-grid pre").count() === 2);
    await choose("Close");
    await open(); await choose("Favorites");
    ok("a window in place of another has the focus", await page.evaluate(() => Boolean(document.activeElement.closest("#desk"))));
    await dialog.getByRole("checkbox", { name: "Gallery", exact: true }).check(); await choose("Save");
    ok("a favorite moves to the first group only once", await dialog.locator(".tool-group").first().getByText("Gallery", { exact: true }).isVisible() && await dialog.locator('[data-tool="Gallery"]').count() === 1);
    await choose("Close");
    await box.press("Control+/");
    await dialog.locator(".tool-filter input").waitFor();
    ok("tool shortcut opens without changing a draft", await box.inputValue() === "Review @src/hello.ts " && !pi.got.length);
    ok("the session is pinned and a reply bookmarked", (await dialog.innerText()).includes("Unpin session") && (await dialog.innerText()).includes("Bookmarks · 1 loaded"));
    ok("a bookmark reads without its Markdown marks", !/[#`]/.test(await dialog.locator(".tool-group").filter({ has: page.getByRole("heading", { name: /^Bookmarks/ }) }).locator("button").first().innerText()));
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-desk.png") });
    const filter = dialog.locator('.tool-filter input');
    const startY = (await filter.boundingBox()).y;
    await filter.fill("not-a-real-command");
    ok("tool input stays put while filtering", (await filter.boundingBox()).y === startY);
    await filter.press("Enter");
    ok("unmatched tool search stays open", (await dialog.innerText()).includes("No matches.") && !pi.got.length);
    await filter.press("Escape");
    ok("Escape clears the tool search first", await dialog.isVisible() && !await filter.inputValue());
    await filter.fill("Greeting");
    ok("search finds bookmarks and headings", await dialog.locator(".desk-list button:visible").count() === 2 && !await dialog.locator(".tool-grid button:visible").count());
    await filter.press("Escape");
    const desktop = page.viewportSize();
    await choose("Close");
    await page.setViewportSize({ width: 390, height: 844 });
    await open();
    ok("mobile tools fit, without opening the keyboard", await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth && document.activeElement.tagName !== "INPUT" && [...el.querySelectorAll(".tool-grid button")].every((b) => b.offsetHeight >= 44)));
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-tools-mobile.png") });
    await filter.focus();
    for (const [width, height, top, visible] of [[390, 844, 0, 405], [320, 780, 72, 270], [812, 390, 38, 216]]) {
      await page.setViewportSize({ width, height });
      await keyboardView(page, visible, top);
      await t.until(`tool search and last action stay above keyboard at ${width}`, async () => dialog.evaluate(el => {
        const list = el.querySelector('.tool-results');
        list.scrollTop = list.scrollHeight;
        const last = [...list.querySelectorAll('button')].filter(b => b.offsetWidth).at(-1);
        const { offsetTop, height } = visualViewport;
        return el.querySelector('input:focus')?.getBoundingClientRect().top >= offsetTop && last.getBoundingClientRect().bottom <= offsetTop + height && el.scrollWidth <= el.clientWidth;
      }));
    }
    await keyboardView(page);
    await page.setViewportSize({ width: 390, height: 844 });
    await filter.fill("세션 이름");
    await filter.dispatchEvent("keydown", { key: "Enter", isComposing: true });
    ok("Korean IME does not launch the result", await filter.isVisible() && await dialog.locator(".tool-grid button:visible").count() === 1);
    await filter.press("ArrowDown");
    ok("arrows reach the filtered action", await dialog.locator('button:focus').innerText() === "Rename session");
    await page.keyboard.press("Enter");
    await page.setViewportSize(desktop);
    await dialog.locator("input").fill("Renamed greeting");
    await choose("Rename");
    await t.until("name changes without a prompt", async () => !pi.got.length && await page.locator(".talk h1").innerText() === "Renamed greeting");
    const draftBefore = await box.inputValue();
    pi.put({ state: "working" });
    const activeMenu = page.locator('.projs .proj-session[aria-current="page"][data-state="working"] + .session-more');
    await activeMenu.click();
    ok("working Pi allows only rename among lifecycle actions", await dialog.getByText("Rename session", { exact: true }).isEnabled() && await dialog.getByText("Close session", { exact: true }).isDisabled() && await dialog.getByText("Delete chat", { exact: true }).isDisabled());
    await choose("Rename session");
    await dialog.locator('input[aria-label="Session name"]').fill("Working greeting");
    await choose("Rename");
    await t.until("rename keeps the current turn and composer", async () => await page.locator(".talk h1").innerText() === "Working greeting" && await activeMenu.isVisible() && await box.inputValue() === draftBefore && !pi.got.length);
    pi.put({ state: 'idle', name: null });
    await t.until('unnamed session has no fabricated title', async () => !(await page.locator('.talk h1').innerText()).trim());
    await page.locator('.talk .down').click();
    await page.locator('.about:popover-open').getByText('Rename session', { exact: true }).click();
    const name = dialog.locator('input[aria-label="Session name"]');
    ok('project label is not the previous name', await name.inputValue() === '');
    await name.fill('가'.repeat(81));
    await choose('Rename');
    ok('title limit is in UTF-8 bytes', (await dialog.innerText()).includes('240 UTF-8 bytes') && pi.row.name === null);
    await name.fill('Renamed greeting');
    pi.put({ turn: pi.row.turn + 1 });
    await choose('Rename');
    await t.until("turn settles normally", async () => !await activeMenu.count() && await page.locator(".talk h1").innerText() === "Renamed greeting");
    await page.locator('.talk .down').click();
    await page.locator('.about:popover-open').getByText('Rename session', { exact: true }).click();
    await name.fill('Stale title');
    pi.put({ name: 'Changed in Pi' });
    await choose('Rename');
    await t.until('a concurrent rename is never overwritten', async () => (await dialog.innerText()).includes('Session changed') && pi.row.name === 'Changed in Pi' && await name.inputValue() === 'Stale title');
    await page.keyboard.press('Escape');
    pi.put({ name: 'Renamed greeting' });
    await open();
    await choose("Failures");
    ok("a place in a file that is not English is found too", await dialog.getByRole("button", { name: "시험/로그인.test.js:12", exact: true }).count() === 1);
    await choose("src/hello.ts:1");
    ok("a failed location filters the tree", await dialog.locator('input[type="search"]').inputValue() === "src/hello.ts");
    await choose('src/hello.ts · recorded');
    await t.until("recorded read preview", async () => (await dialog.innerText()).includes("const greeting"));
    const local = join(home.dir, "local-folder");
    mkdirSync(join(local, "src"), { recursive: true });
    writeFileSync(join(local, "src/hello.ts"), "const localVersion = 42;\n");
    writeFileSync(join(local, ".hidden"), "not indexed");
    await dialog.locator('input[type="file"]').setInputFiles(local);
    await choose('src/hello.ts · recorded');
    await t.until('same-name local file leaves the recorded read selectable', async () => (await dialog.innerText()).includes('const greeting') && !await dialog.getByRole('button', { name: 'Attach file' }).count());
    await choose('src/hello.ts · local');
    await t.until("a local preview distinguishes source from the recorded read", async () => (await dialog.innerText()).includes("Line 1: const localVersion = 42;"));
    ok("a preview indexes no hidden files and adds no attachments", (await dialog.innerText()).includes("1 local file indexed") && !await page.locator(".write .attached").count());
    await choose('Edit a copy');
    const copy = dialog.locator('textarea');
    await copy.fill('Only in the copy');
    page.once('dialog', d => d.dismiss());
    await copy.press('Escape');
    ok('unsaved local copy survives cancelled close', await dialog.isVisible() && await copy.inputValue() === 'Only in the copy');
    page.once('dialog', d => d.accept());
    await choose('Reset');
    ok('Reset restores local text without uploading', await copy.inputValue() === 'const localVersion = 42;\n' && !await page.locator('.write .attached').count());
    await choose("Close");
    await open();
    await choose("Session activity");
    ok("activity separates reported tokens and price estimates", (await dialog.innerText()).includes("342 tokens") && (await dialog.innerText()).includes("$0.0123"));
    await choose("Close");
    await open();
    await choose("Task progress");
    ok("one completed task in the last checklist", (await dialog.innerText()).includes("1/2 · 50%"), await dialog.innerText());
    await choose("Import checklist");
    await choose("Import checklist");
    const board = dialog.locator(".task-board");
    ok("import deduplicates the checklist", await board.locator("article").count() === 2);
    const wide = page.viewportSize(), letters = (at) => at.first().evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
    await page.setViewportSize({ width: 390, height: 844 });
    ok("a phone does not zoom when a task is moved", await letters(board.locator("select")) >= 16);
    await page.setViewportSize(wide);
    await dialog.getByLabel("New task").fill("<b>inspect output</b>");
    await choose("Add");
    await board.locator("article").filter({ hasText: "inspect output" }).locator("select").selectOption({ index: 2 });
    await choose("Close");
    await open();
    await choose("Task progress");
    ok("manual board persists in tab without sending or parsing markup", (await board.locator("section").nth(2).innerText()).includes("<b>inspect output</b>") && !pi.got.length);
    await choose("Close");
    await open();
    await choose("Compare sessions");
    await t.until("two conversations side by side", async () => await dialog.locator(".compare-grid pre").count() === 2 && (await dialog.innerText()).includes("go on"));
    await choose("Close");
    await open();
    await choose("Saved conversations");
    await choose("Save loaded text");
    await choose("Move to trash");
    await choose("Trash");
    await choose("Restore");
    await choose("Archive");
    ok("local archive restores a snapshot without sending", (await dialog.innerText()).includes("Renamed greeting") && !pi.got.length);
    await choose("Close");
    await open();
    await choose("Project notes");
    const memo = dialog.locator("textarea");
    await memo.fill("New reminder");
    await choose("Add to draft");
    await t.until("adding a note is not saving it", async () => await dialog.isVisible() && (await dialog.innerText()).includes("Added to draft · Unsaved") && (await box.inputValue()).endsWith("New reminder"));
    await memo.fill("Project-only reminder");
    await choose("Save");
    await choose("Close");
    await box.fill("Review @src/hello.ts ");
    await open();
    await choose("Project notes");
    ok("project notes do not replace a draft", await dialog.locator("textarea").inputValue() === "Project-only reminder" && await box.inputValue() === "Review @src/hello.ts ");
    await choose("Close");
    await open();
    await choose("Search open sessions");
    const query = dialog.locator('input'), results = dialog.locator('.desk-list button');
    const delayed = url => url.pathname.endsWith('/sessions/s-other') && url.search === '?limit=50';
    let waiting;
    await page.route(delayed, route => { waiting = route; });
    await query.fill('shorter example');
    await query.press('Enter');
    await t.until('a partial match while the other session is pending', async () => !!waiting && await results.count() === 1);
    ok('search keeps focus', await query.evaluate(el => el.readOnly && el === document.activeElement));
    await choose('Stop search');
    await t.until('stop retains partial results, not a failed session', async () => await results.count() === 1 && /1\/2 sessions .* 0 unavailable · Stopped/.test(await dialog.innerText()));
    await waiting.abort().catch(() => {});
    await page.unroute(delayed);
    await query.fill('different words');
    ok('editing clears previous matches and count', !await results.count() && !await dialog.locator('[role=status]').textContent());
    await query.fill('shorter example');
    await query.press('Enter');
    await t.until('the current session is searchable', async () => await results.count() === 1 && await query.evaluate(el => !el.readOnly && el === document.activeElement));
    await query.dispatchEvent('keydown', { key: 'ArrowDown', isComposing: true });
    ok('IME owns arrow keys', await query.evaluate(el => el === document.activeElement));
    await query.press('ArrowDown');
    ok('Down focuses a result', await results.first().evaluate(el => el === document.activeElement));
    await page.keyboard.press('ArrowUp');
    ok('Up returns to search', await query.evaluate(el => el === document.activeElement));
    await page.setViewportSize({ width: 320, height: 780 });
    await keyboardView(page, 270, 72);
    await query.press('ArrowDown');
    await t.until('focused search result stays above keyboard', async () => results.first().evaluate(el => {
      const rect = el.getBoundingClientRect(); return rect.top >= 72 && rect.bottom <= 342;
    }));
    await keyboardView(page);
    await page.keyboard.press('Enter');
    ok("search jumps to its message", await reply.evaluate((e) => e === document.activeElement));
    await open();
    await choose("Outbox");
    for (const text of ["Run checks", "Summarize"]) {
      await dialog.locator("textarea").fill(text);
      await choose("Save");
    }
    await choose("↓");
    ok("and the focus goes with the row", await page.evaluate(() => document.activeElement.textContent === "↑"));
    await choose("Edit");
    ok("outbox can reorder", await dialog.locator("textarea").inputValue() === "Summarize");
    const prompt = dialog.locator("textarea");
    await prompt.fill("Summarize in Korean");
    for (const button of ["Edit", "Copy draft here", "Clear editor", "Escape"]) {
      let asked = false;
      page.once("dialog", async d => { asked = true; await d.dismiss(); });
      if (button === "Escape") await prompt.press(button);
      else await choose(button);
      ok(`Outbox keeps edits after refusing ${button}`, asked && await dialog.isVisible() && await prompt.inputValue() === "Summarize in Korean");
    }
    await prompt.press("Control+s");
    await choose("Add to draft");
    await t.until("outbox appends to an existing draft", async () => (await box.inputValue()).startsWith("Review @src/hello.ts") && (await box.inputValue()).endsWith("Summarize in Korean"));
    await page.setViewportSize({ width: 360, height: 800 });
    ok("no extra toolbar beneath the composer", !await page.locator(".draft-tools").count());
    await open();
    ok("estimate lives in conversation tools", /≈[\d,]+ tokens/.test(await dialog.innerText()));
    await choose("Edit draft");
    ok("a short draft says nothing of its size", await dialog.locator("p.quiet[role=status]").innerText() === "");
    const sample = '# Draft\n\n**test** <img src="/probe">';
    await dialog.locator('textarea').fill(sample);
    await choose('Preview');
    ok('Markdown preview is inert and does not change the composer', await dialog.locator('.md-preview strong').innerText() === 'test' && !await dialog.locator('.md-preview img').count() && !await box.inputValue().then(text => text.includes('# Draft')));
    await choose('Edit');
    ok('Markdown roundtrip preserves the draft', await dialog.locator('textarea').inputValue() === sample);
    await dialog.locator("textarea").fill("한글 초안\nNext line");
    for (const [width, height, top, visible] of [[390, 844, 72, 405], [320, 780, 72, 270], [812, 390, 38, 216]]) {
      await page.setViewportSize({ width, height });
      await keyboardView(page, visible, top);
      await t.until(`full draft and Save visible at ${width}`, async () => dialog.evaluate(el => {
        const field = el.querySelector('textarea').getBoundingClientRect(), actions = el.querySelector('.tools').getBoundingClientRect();
        return field.top >= visualViewport.offsetTop && field.height >= 60 && actions.bottom <= visualViewport.offsetTop + visualViewport.height;
      }));
    }
    await keyboardView(page);
    await page.setViewportSize({ width: 360, height: 800 });
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-editor.png") });
    page.once("dialog", (d) => d.dismiss());
    await dialog.locator("textarea").press("Escape");
    ok("discarding the draft needs confirmation", await dialog.isVisible() && await box.inputValue() !== "한글 초안\nNext line");
    await dialog.locator("textarea").press("Control+s");
    ok("full editor saves locally", await box.inputValue() === "한글 초안\nNext line" && !pi.got.length);
    await open();
    ok("tools fit a mobile viewport", await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth + 1));
    await choose("Templates");
    await choose("Copy draft here");
    await choose("Save");
    await choose("Remove");
    ok("only explicit copies are stored", await page.evaluate(() => !sessionStorage.getItem("oms-templates") && !sessionStorage.getItem("oms-reading-list").includes("shorter example")));
    await choose("Close");
    await open();
    await choose("Settings");
    await dialog.locator("[data-pref=lang]").selectOption("ko");
    ok("language switch retains focus", await page.evaluate(() => document.documentElement.lang === "ko" && document.activeElement.dataset.pref === "lang"));
    await choose("닫기");
    await open("대화 도구");
    ok("the tool labels change without rewriting the draft", (await dialog.innerText()).includes("파일 및 변경 사항") && await box.inputValue() === "한글 초안\nNext line");
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-korean.png") });
    await filter.fill("draft");
    ok("English terms match Korean tools", (await dialog.innerText()).includes("초안 편집"));
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-tools-search.png") });
    await choose("닫기");
    await open("대화 도구");
    await choose("저장한 대화");
    await choose("불러온 대화 저장");
    ok("the archive says in Korean what it kept", (await dialog.innerText()).includes("이 탭에 저장했습니다."), await dialog.innerText());
    await choose("휴지통으로 이동");
    await choose("휴지통");
    let asked = "";
    page.once("dialog", (d) => { asked = d.message(); d.accept(); });
    await choose("영구 삭제");
    ok("the last question before a copy is gone is in Korean", asked.includes("영구 삭제할까요"), asked);
    await choose("닫기");
    await box.fill("Review @hello");
    await page.locator('.path-choice button:text-is("첨부")').click();
    await t.until("explicit attach adds just the chosen file", async () => (await page.locator(".write .attached").count()) === 1);
    ok("attachment completion does not send a prompt", await box.inputValue() === "Review @src/hello.ts " && !pi.got.length);
    return [home, f];
  },

  async reading(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const box = page.locator(".write textarea"), search = page.locator("#quick input");
    await page.evaluate(() => sessionStorage.setItem("oms-box broken", "{"));
    await box.fill("Keep this draft");
    await page.reload();
    await t.until("another malformed draft cannot hide this one", async () => await box.inputValue() === "Keep this draft");
    await t.until("sidebar shows a draft without its contents", async () => /Draft · fix the greeting/.test(await t.text(".projs")) && !(await t.text(".projs")).includes("Keep this draft"));
    await box.press("Control+k");
    await search.fill("draft");
    ok("quick switch can find unsent drafts", (await page.locator('#quick [aria-selected="true"]').innerText()).includes("fix the greeting"));
    await search.press("Escape");
    pi.say("assistant", "Here is the **selected text**.\n\nCheck the rest next.");
    await t.says("Check the rest next.");
    const reply = page.locator(".entries > .assistant").filter({ hasText: "Check the rest next." });
    await t.until("live dot beside OMS", async () => await page.locator('.brand .disc[title="Live"]').count() === 1);
    ok("no separate Live row", !await page.locator(".head .link").count());
    const prompt = page.locator(".entries > .user").last();
    for (const entry of [prompt, reply]) {
      await page.mouse.move(0, 0);
      const tools = entry.locator(".message-tools");
      const size = () => entry.evaluate((el) => [el.offsetWidth, el.offsetHeight].join());
      const before = await size();
      ok("hidden message tools take no layout space", await tools.evaluate((el) => {
        const s = getComputedStyle(el);
        return s.position === "absolute" && s.opacity === "0" && s.pointerEvents === "none";
      }));
      await entry.hover();
      await tools.hover();
      ok("floating tools stay reachable without resizing the message", before === await size() && await tools.evaluate((el) => getComputedStyle(el).opacity === "1"));
    }
    await reply.locator("strong, b").filter({ hasText: "selected text" }).evaluate((el) => {
      const range = document.createRange(); range.selectNodeContents(el);
      window.getSelection().removeAllRanges(); window.getSelection().addRange(range);
    });
    await reply.locator('[title^="Quote reply"]').click();
    await t.until("quote uses just the selection in this reply", async () => await box.inputValue() === "Keep this draft\n\n> selected text\n\n");
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-quote.png") });
    await box.press("Control+z");
    await t.until("undo preserves the original draft", async () => await box.inputValue() === "Keep this draft");
    await prompt.hover();
    await page.locator('[title="Add prompt text to draft"]').last().click();
    await page.locator(".undo-insert button").click();
    await t.until("the Undo button works too", async () => await box.inputValue() === "Keep this draft");
    await reply.hover();
    await reply.locator('[title^="Quote reply"]').click();
    await t.until("a full quote keeps the Markdown and prefixes blank lines", async () => await box.inputValue() === "Keep this draft\n\n> Here is the **selected text**.\n> \n> Check the rest next.\n\n");
    await box.press("End");
    await page.keyboard.insertText("추가 질문");
    await t.until("editing retires the Undo button", async () => !await page.locator(".undo-insert").count());
    await box.fill("Keep this draft");
    await box.dispatchEvent("keydown", { isComposing: true, ctrlKey: true, shiftKey: true, key: "ㄹ", code: "KeyF" });
    ok("the input method owns keys while composing", !await search.isVisible());
    pi.say("user", "오래된 질문\n".repeat(120) + "여기에서 다시 시작");
    pi.say("summary", "Earlier work and decisions", { tokens_before: 85000 });
    for (let i = 0; i < 13; i++) pi.say("assistant", `Result ${i}\n\nDone.`);
    await t.says("Result 12");
    await box.press("Control+Shift+f");
    await search.fill("여기에서");
    await search.dispatchEvent("keydown", { key: "Enter", isComposing: true });
    ok("IME acceptance does not jump to the match", await search.isVisible());
    await search.press("Enter");
    await t.until("a search opens and scrolls a long folded prompt", async () => await page.locator("li.user:focus .words.expanded").evaluate((el) => el.scrollTop > 0));
    await page.keyboard.press("/");
    await search.fill("EARLIER WORK");
    await page.locator("#quick select").selectOption("summary");
    ok("find highlights a case-insensitive match", (await page.locator("#quick mark").innerText()) === "Earlier work");
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-find.png") });
    await search.press("Enter");
    await t.until("jump opens the summary above the newest entries", async () => await page.locator("li.summary:focus details[open]").count() === 1 && await t.gap() > 100);
    await page.setViewportSize({ width: 360, height: 800 });
    await page.locator(".talk .down").click();
    await page.locator('#about button:text-is("Find in conversation")').click();
    const wide = page.viewportSize();
    await page.setViewportSize({ width: 390, height: 844 });
    ok('a phone does not zoom when a type of message is chosen', await page.locator('#quick .find-tools select').evaluate((el) => parseFloat(getComputedStyle(el).fontSize)) >= 16);
    await page.setViewportSize(wide);
    await search.fill("selected text");
    await t.until("mobile search finds a reply", async () => (await page.locator("#quick .hit").count()) === 1);
    await page.locator("#quick .hit").click();
    await t.until("mobile search returns to the conversation", async () => await reply.evaluate((el) => document.activeElement === el));
    ok("the rendered match is highlighted where supported", await page.evaluate(() => !CSS.highlights || CSS.highlights.has("oms-match")));
    ok("search and quote are local and never send", !pi.got.length && await box.inputValue() === "Keep this draft");
    const bubble = page.locator('.entries > .user').filter({ hasText: '오래된 질문' });
    await bubble.evaluate(el => scrollBy(0, el.getBoundingClientRect().top + 290));
    await t.until('inside expanded prompt', async () => bubble.evaluate(el => el.getBoundingClientRect().top < -270 && el.getBoundingClientRect().bottom > 64));
    await t.go('#/session/s-other'); await t.says('go on'); await page.goBack();
    await t.until('Back restores the same prompt even when folded again', async () => bubble.evaluate(el => {
      const rect = el.getBoundingClientRect();
      return rect.top >= 40 && rect.bottom < innerHeight && !!el.querySelector('.words-toggle[aria-expanded=false]');
    }));
    // The tools of a message stand over the text: room that came and went would move the page under the mouse.
    await page.setViewportSize({ width: 820, height: 700 });
    for (let i = 0; i < 12; i++) pi.say(i % 2 ? "assistant" : "user", `Under the mouse ${i}`);
    await t.says("Under the mouse 11"); await page.evaluate(() => scrollTo(0, 1e6));
    const heights = new Set();
    for (let y = 80; y < 600; y += 20) { await page.mouse.move(400, y); await sleep(30); heights.add(await page.evaluate(() => document.documentElement.scrollHeight)); }
    ok("the mouse does not move the page of a narrow window", heights.size === 1, [...heights].join());
    // Nor does a finger: what it met stays under it while the tools of an older message come and go.
    for (let i = 0; i < 6; i++) pi.say(i % 2 ? "assistant" : "user", i % 2 ? `Answer ${i} with a [link](https://docs.example.invalid/${i})` : `Question ${i} ${"and more of it ".repeat(30)}`);
    const phone = await Tab.open(browser, f.base, home.code("--control"), { viewport: { width: 390, height: 780 }, hasTouch: true }), touched = phone.page;
    await phone.go("#/session/s-open"); await phone.says("Answer 5");
    const entry = (text) => touched.locator(".entries > li", { hasText: text }), tap = async (on) => { const r = await on.evaluate((e) => { const r = e.getClientRects()[0]; return [r.x + r.width / 2, r.y + r.height / 2]; }); await touched.touchscreen.tap(...r); };
    await entry("Question 0").locator(".words-toggle").evaluate((e) => e.scrollIntoView({ block: "center" })); await sleep(200);
    await tap(entry("Question 0").locator(".words-toggle"));
    await phone.until("a tap opens an older prompt", async () => await entry("Question 0").locator(".words.expanded").count() === 1, 2000);
    await touched.evaluate(() => addEventListener("click", (e) => { if (e.target.closest(".report a")) { e.preventDefault(); document.body.dataset.followed = "yes"; } }, true));
    await entry("Answer 1").locator("a").evaluate((e) => e.scrollIntoView({ block: "center" })); await sleep(200);
    await tap(entry("Answer 1").locator("a"));
    await phone.until("and the next one the link below it", () => touched.evaluate(() => document.body.dataset.followed === "yes"), 2000);
    await sleep(400); await tap(entry("Answer 1").locator(".message-tools button").nth(1));
    await phone.until("whose tools can be pressed then", async () => (await touched.locator(".talk .box textarea").first().inputValue()).includes("Answer 1"), 2000);
    const shown = (text) => entry(text).locator(".message-tools").evaluate((e) => { const r = e.getBoundingClientRect(); return e.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)); });
    await entry("Question 2").evaluate((e) => e.scrollIntoView({ block: "center" })); await tap(entry("Question 2").locator(".words"));
    await phone.until("a touched prompt shows its tools", () => shown("Question 2"), 2000);
    await tap(entry("Question 2").locator(".message-tools button").nth(1));
    await phone.until("and they can be pressed", async () => (await touched.locator(".talk .box textarea").first().inputValue()).includes("Question 2"), 2000);
    await touched.evaluate(() => document.activeElement.blur()); await entry("Question 2").evaluate((e) => e.scrollIntoView({ block: "center" })); await tap(entry("Answer 3").locator(".report"));
    await phone.until("until something else is touched", async () => !await shown("Question 2"), 2000);
    // A press takes a moment, and a reply grows meanwhile.
    const write = (lines) => { pi.live = { text: "Being written. ".repeat(lines * 12), cut: 0 }; pi.touch(); }, written = () => touched.locator(".entries, .talk").first().evaluate((e) => e.innerText.split("Being written.").length);
    pi.put({ state: "working" }); write(1); await touched.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await phone.until("a reply begins", async () => await written() > 10, 3000); await sleep(300);
    const quote = entry("Answer 5").locator(".message-tools button").nth(1), stood = await quote.boundingBox();
    await touched.mouse.move(stood.x + stood.width / 2, stood.y + stood.height / 2); await touched.mouse.down();
    write(4); await sleep(250); await touched.mouse.up();
    await phone.until("a press meets its button while a reply grows", async () => (await touched.locator(".talk .box textarea").first().inputValue()).includes("Answer 5"), 2000);
    await phone.until("which goes on after it", async () => await written() > 40, 2000);
    // So it is after typing: the press takes the focus, and the field tells that it changed.
    const area = touched.locator(".talk .box textarea").first(), mic = touched.locator(".talk .mic").first(), quoted = await area.inputValue();
    pi.put({ state: "idle" }); await area.fill(""); await area.pressSequentially("words"); await sleep(300); const from = await mic.boundingBox();
    await touched.mouse.move(from.x + from.width / 2, from.y + from.height / 2); await touched.mouse.down(); pi.put({ state: "working" }); await sleep(300);
    const held = await mic.boundingBox(); await touched.mouse.move(5, 300); await touched.mouse.up();
    ok("a button that is pressed after typing stays where it is as Pi begins", held.x === from.x, `${from.x} ${held.x}`);
    await phone.until("and makes room after it", async () => (await mic.boundingBox()).x < from.x, 2000); await area.fill(quoted);
    // Turned, the page lays its text out anew: who was at the end still is.
    pi.live = null; pi.put({ state: "idle" }); for (let i = 0; i < 30; i++) pi.say(i % 2 ? "assistant" : "user", `Turn ${i} ${"and more of it ".repeat(40)}`);
    await phone.says("Turn 29"); const below = () => touched.evaluate(() => Math.round(document.documentElement.scrollHeight - innerHeight - scrollY)), ends = [];
    await touched.evaluate(() => scrollTo(0, document.documentElement.scrollHeight)); await sleep(300);
    for (const [width, height] of [[780, 390], [390, 780], [820, 1180], [1180, 820], [820, 1180], [390, 780]]) { await touched.setViewportSize({ width, height }); await sleep(400); ends.push(await below()); }
    ok("a page that is turned stays at its end", ends.every((by) => by <= 2), ends.join());
    await touched.evaluate(() => scrollBy(0, -300)); await sleep(300); pi.say("assistant", "One more. ".repeat(40)); await phone.says("One more."); await sleep(300);
    ok("and follows nobody who goes up after that", await below() > 250, await below());
    pi.say("assistant", "Every word up to the end of a line can be read. ".repeat(12)); await t.until("a long reply", async () => (await page.locator(".entries > li").last().innerText()).includes("Every word"));
    const full = page.locator(".entries > li").last(); await full.locator(".report").hover({ position: { x: 20, y: 10 } });
    const [bottom, above] = await full.evaluate((li) => [li.querySelector(".report p").getBoundingClientRect().bottom, li.querySelector(".message-tools").getBoundingClientRect().top]);
    ok("and its tools leave the last line to be read", bottom - above < 11, `${bottom} ${above}`);
    for (const [key, from, draft] of [["Tab", ".talk > .top .down", ""], ["Shift+Tab", ".write textarea", ""], ["Tab", ".talk > .top .down", "a long draft\n".repeat(14)]]) {
      const stops = [];
      await page.locator(".write textarea").fill(draft);
      await page.locator(from).last().focus();
      for (let n = 0; n < 60; n++) {
        await page.keyboard.press(key); await sleep(20);
        const at = await page.evaluate(() => {
          const e = document.activeElement, r = e.getBoundingClientRect(), top = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
          return e.closest(".entries") && { name: e.ariaLabel || e.textContent.slice(0, 30), seen: Boolean(top && (e.contains(top) || top.contains(e))) };
        });
        if (at) stops.push(at);
      }
      const hidden = stops.filter((s) => !s.seen).map((s) => s.name);
      ok(`${key} brings what it reaches in a chat into view${draft && " beside a long draft"}`, stops.length > 20 && !hidden.length, `${hidden.length} of ${stops.length}: ${hidden.slice(0, 4)}`);
    }
    return [home, f];
  },

  /// Many entries, page by page, and how quick the page still is.
  async folded(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t, cursors = [];
    page.on('request', request => {
      const before = new URL(request.url()).searchParams.get('before');
      if (before) cursors.push(before);
    });
    for (let i = 0; i < 380; i++) {
      pi.say('assistant', '', { calls: [{ id: `fold${i}`, name: 'bash', args: 'command: ls' }] });
      pi.say('tool', 'output '.repeat(50), { call: `fold${i}` });
    }
    pi.say('assistant', 'After the commands');
    await t.says('After the commands');
    const frames = n => page.evaluate(async n => {
      for (let i = 0; i < n; i++) await new Promise(requestAnimationFrame);
    }, n);
    await t.until('the initial folded history settles', async () => cursors.length === 4 && !await page.locator('[data-key=early] [role=status]').count());
    const head = page.locator('.steps button').first();
    await head.click();
    const firstCall = await page.locator('li.assistant.step:not([hidden])').first().elementHandle();
    const top = () => firstCall.evaluate(el => el.getBoundingClientRect().top);
    const before = await top();
    await page.mouse.move(700, 320);
    await page.mouse.wheel(0, -60);
    await t.until('earlier calls join the open group', () => firstCall.evaluate(el => el.previousElementSibling?.matches('.assistant.step')));
    ok('the first visible call stays in place under the expanded heading', Math.abs(await top() - before) < 2);
    await head.click();
    await page.mouse.move(700, 320);
    for (let i = 0; i < 16; i++) { await page.mouse.wheel(0, -160); await frames(5); }
    await t.says('Which file is it?');
    await frames(15);
    ok('folded commands never page down while scrolling up', cursors.length === new Set(cursors).size, cursors.join());
    await page.locator('button.newest').click();
    await t.says('After the commands');
    await t.until('the latest group settles', async () => await t.gap() < 2 && !await page.locator('button.newest').count());
    await frames(20);
    const group = page.locator('.steps > button').last();
    const y = (await group.boundingBox()).y;
    await group.click();
    pi.say('assistant', 'While reading the commands');
    await t.says('While reading the commands');
    await frames(5);
    ok('opening commands holds their heading, even across a new reply', Math.abs((await group.boundingBox()).y - y) < 2 && await t.gap() > 100);
    // What goes on now stands there without a click, and nothing of it goes while somebody reads it.
    const work = (n) => { pi.say('assistant', '', { thought: { text: `**Plan ${n}** of it`, cut: 0 }, calls: [{ id: `go${n}`, name: 'bash', args: `command: make part${n} ${'and more '.repeat(30)}` }] }); pi.say('tool', 'ok', { call: `go${n}`, tool: 'bash' }); };
    await page.locator('button.newest').click();
    pi.say('user', 'Go on with it');
    for (let n = 0; n < 9; n++) work(n);
    pi.say('assistant', '', { calls: [{ id: 'now', name: 'read', args: 'path: src/now.rs' }] });
    pi.tools = [{ id: 'now', name: 'read', args: 'path: src/now.rs', tail: { text: `first\n${'a long line '.repeat(40)}\n2 of 9\n3 of 9\n`, cut: 0 } }]; pi.put({ state: 'working' });
    const lines = () => page.evaluate(() => { const asked = [...document.querySelectorAll('.entries > .user')].at(-1);
      return [...document.querySelectorAll('.does > summary')].filter((s) => s.offsetHeight && asked.compareDocumentPosition(s) & 4).map((s) => s.innerText.replace(/\s+/g, ' ').trim()); });
    await t.until('the running step is seen with what it works on', async () => /^Read src\/now\.rs .*running a long line .* 2 of 9 3 of 9$/.test((await lines()).at(-1)));
    ok('what it wrote last is three lines at most, within the page', await page.locator('.wrote:visible').evaluate((el) => el.offsetHeight < 60 && el.getBoundingClientRect().right <= innerWidth && el.clientWidth < el.scrollWidth));
    ok('only the newest step stands outside the summary', (await lines()).length === 1 && !(await lines()).some((text) => text.includes('part2 ')) && /Ran \d+ commands/.test(await page.locator('.steps > button:visible').last().innerText()), (await lines()).join('|').slice(0, 300));
    pi.say('tool', 'ok', { call: 'now', tool: 'read' }); pi.tools = []; pi.thinking = true;
    pi.thought = { text: `${'long ago '.repeat(60)}\n\nand **now** this\n`, cut: 0 }; pi.touch();
    await t.until('a thought is followed while it goes on', async () => /^Thought ….* and now this running$/.test((await lines()).at(-1)));
    ok('the end is followed with it', await t.gap() < 2, await t.gap());
    ok('the live thought replaces the last tool', (await lines()).length === 1);
    const history = page.locator('.steps > button').last();
    await history.click();
    const read = await page.locator('.does:visible', { hasText: 'part6 ' }).elementHandle();
    await read.evaluate(el => el.scrollIntoView({block:'center',behavior:'instant'}));
    await page.mouse.move(700,320); await page.mouse.wheel(0,-60); await frames(12);
    const at = () => read.evaluate((el) => el.getBoundingClientRect().top), was = await at();
    pi.thought = null; pi.thinking = false;
    for (let n = 9; n < 13; n++) { work(n); await frames(4); }
    await t.until('more steps came', async () => (await lines()).some((text) => text.includes('part12 ')));
    ok('a step that is read stays where it is while others come', was > 0 && Math.abs(await at() - was) < 2, `${was} ${await at()}`);
    await history.click();
    if (await page.locator('button.newest').isVisible()) await page.locator('button.newest').click();
    work(13);
    await t.until('at the end the first ones go again', async () => (await lines()).some((text) => text.includes('part13 ')) && !(await lines()).some((text) => text.includes('part6 ')));
    pi.say('note','Background update'); pi.touch();
    await t.until('only the notice remains after a tool',async () => (await lines()).length === 0 && await page.locator('.note.step:visible').filter({hasText:'Background update'}).count() === 1);
    pi.say('assistant','',{calls:[{id:'parallel-a',name:'bash',args:'command: first'}, {id:'parallel-b',name:'bash',args:'command: second'}]}); pi.touch();
    await t.until('one line even for parallel calls',async () => (await lines()).length === 1 && (await lines())[0].includes('second'));
    await page.setViewportSize({ width: 360, height: 780 }); await frames(10);
    const high = await page.locator('.does:visible > summary').evaluateAll((all) => all.map((s) => [s.offsetHeight, s.getBoundingClientRect().right]));
    ok('on a phone each is a line to tap, inside the page', high.every(([h, right]) => h >= 40 && h < 70 && right <= 360) && await page.evaluate(() => document.documentElement.scrollWidth) <= 360, high.join(' '));
    return [home, f];
  },
  async long(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    for (let i = 0; i < 760; i++) pi.say(i % 3 ? "assistant" : "user", `Entry ${i}: ${"some words of it ".repeat(i % 7)}`, i % 3 === 1 ? { calls: [{ id: `t${i}`, name: "bash", args: "command: ls" }] } : {});
    await t.says("Entry 759");
    const top = (k) => page.evaluate((k) => document.querySelector(`.entries [data-key="${k}"]`).getBoundingClientRect().top, k);
    const held = () => page.locator('.entries > li[data-key]:not([data-key*=" "])').count();
    ok("there is no button for what was before", (await page.locator('button:text-is("Show earlier")').count()) === 0);
    const reading = page.locator('.entries > li').filter({ hasText: 'Entry 746' }).first();
    await reading.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await openSettings(page);
    const size = page.locator('#desk [data-size=chat]');
    const anchor = await page.evaluate(() => {
      const el = [...document.querySelectorAll('.entries > li')].find(li => li.getBoundingClientRect().bottom > 60 && !li.matches('.tool,.step,.steps'));
      return [el.dataset.key, el.getBoundingClientRect().top];
    });
    await size.selectOption('1.4');
    ok('larger chat text keeps the same leading message', Math.abs(await top(anchor[0]) - anchor[1]) < 2);
    await size.selectOption('1');
    const spacing = page.locator('#desk [data-pref=leading]');
    await spacing.selectOption('roomy');
    ok('roomier lines keep the same leading message', Math.abs(await top(anchor[0]) - anchor[1]) < 2);
    await spacing.selectOption('normal'); await page.keyboard.press('Escape');
    // To the start, and where the first message there is, before anything comes.
    const up = () => page.evaluate(() => {
      scrollTo(0, 0);
      const li = [...document.querySelectorAll(".entries > li[data-key]")].find((e) => !e.matches(".tool") && e.getBoundingClientRect().bottom > 60);
      return [li.dataset.key, li.getBoundingClientRect().top];
    });
    // A page that fails is asked for again only by the reader.
    let failed = 0;
    const earlier = (url) => url.searchParams.has("before");
    t.quiet = true;
    await page.route(earlier, (route) => { failed++; return route.fulfill({ status: 500, contentType: "application/json", body: '{"error":{"kind":"internal","message":"broken"}}' }); });
    const first = await held();
    await up();
    await t.says("Retry earlier messages");
    await page.mouse.wheel(0, -900);
    await page.keyboard.press("Home");
    await sleep(300);
    ok("a failed page is not asked for by itself", failed === 1 && (await held()) === first, `${failed}`);
    await page.unroute(earlier);
    t.quiet = false;
    await page.click('button:text-is("Retry earlier messages")');
    await t.until("the retry brings it", async () => (await held()) > first);
    for (let i = 0; (await held()) < 500 && i < 12; i++) {
      const n = await held();
      const [key, was] = await up();
      await t.until("the page before", async () => (await held()) > n);
      ok("what is read stays where it is", Math.abs((await top(key)) - was) < 1.5, `${await top(key)} ${was}`);
    }
    // Reverse direction while an old page is in flight. At the history cap
    // accepting that page would remove the very reply the reader returned to.
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    await page.route(earlier, async route => { await gate; await route.continue(); });
    const latest = await page.locator('.entries > li').last().elementHandle();
    await page.evaluate(() => scrollTo(0, 180));
    const loading = page.locator('[data-key=early] [role=status]');
    try {
      await loading.waitFor({ state: 'attached', timeout: 4000 });
      ok('loading history adds no scroll correction or pull-to-refresh', await page.evaluate(() => Math.abs(scrollY - 180) <= 1 && getComputedStyle(document.documentElement).overscrollBehaviorY === 'contain'));
      await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
      await t.until('back at the end while waiting', async () => await t.gap() < 2);
    } finally { release(); }
    await loading.waitFor({ state: 'detached', timeout: 4000 });
    await page.unroute(earlier);
    ok('a late prepend does not replace the newest reply', await latest.evaluate(el => el.isConnected && !el.nextElementSibling));
    // The follow indicator redraw is debounced independently of the history response.
    await t.until('latest position settles without a gap', async () => !await page.locator('.newest[data-gap]').count() && await t.gap() < 2 && await latest.evaluate(el => el.isConnected && !el.nextElementSibling));
    await up();
    await t.until("no more than 500 are held", async () => (await held()) === 500 && !(await t.main()).includes("Entry 759"));
    pi.say("assistant", "The very last");
    await sleep(300);
    ok("what is not held at the end is not shown out of place", !(await t.main()).includes("The very last"));
    const slow = await page.evaluate(async () => {
      const el = document.querySelector(".write textarea");
      el.focus();
      const all = [];
      for (let i = 0; i < 20; i++) {
        const at = performance.now();
        document.execCommand("insertText", false, "x");
        await new Promise((r) => setTimeout(() => requestAnimationFrame(() => setTimeout(r)), 17));
        all.push(performance.now() - at - 17);
      }
      return all.sort((a, b) => a - b)[15];
    });
    ok("a key is quick with 500 entries", slow < 80, `${slow} ms`);
    console.log(`     a key with 500 entries: ${Math.round(slow)} ms`);
    for (const text of ["Entry 759", "The very last"]) {
      await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
      await t.says(text);
    }
    ok("scrolling down reloads the trimmed tail within the same bound", await held() === 500);
    await up();
    await t.until('latest entry trimmed again', async () => await held() === 500 && !(await t.main()).includes('The very last'));
    const box = page.locator('.write textarea'), desk = page.locator('#desk');
    const draft = await box.inputValue();
    await box.press('Control+/');
    await desk.getByRole('button', { name: 'Search open sessions', exact: true }).click();
    await desk.locator('input').fill('The very last');
    await desk.getByRole('button', { name: 'Search', exact: true }).click();
    await desk.locator('mark').first().click();
    await t.until('open-session search reaches a trimmed recent match', async () => await page.locator('.entries > .assistant:focus').filter({ hasText: 'The very last' }).count() === 1);
    ok('search jump preserves draft and history bound', await held() <= 500 && await box.inputValue() === draft && !pi.got.length);
    return [home, f];
  },

  /// Every state of a message, by its words and by what can be done then.
  async states(browser) {
    const { home, f, t, pi, pis } = await talking(browser);
    const { page } = t;
    const box = page.locator(".write textarea");
    const primary = page.locator(".write .bar button.main");
    const options = page.locator('button[aria-label="Message options"]');
    const timing = page.locator('select[aria-label="When Pi reads it"]');
    const optionsPopover = page.locator(':popover-open:has(select[aria-label="When Pi reads it"])');
    let stops = 0;
    const stopPi = pi.stop.bind(pi);
    pi.stop = (ask) => { stops += 1; return stopPi(ask); };
    const send = async (text, how) => { if (how) pi.next.push(how); await box.fill(text); await page.keyboard.press("Enter"); };
    const buttons = () => page.locator(".mine button").allInnerTexts();
    const shot = (name) => t.look(`state-${name}`);
    const full = "긴 메시지\n".repeat(9000) + "<b>Last line</b>";
    const preview = full.slice(0, 8000);
    const id = pi.say("user", preview, { cut: Buffer.byteLength(full) - Buffer.byteLength(preview) });
    pi.expanded = { id, kind: "user", at: 1, text: full, cut: 0, images: 0 };
    const bubble = page.locator(".entries .user").last();
    const toggle = bubble.locator(".words-toggle");
    await toggle.waitFor();
    const original = page.viewportSize();
    for (const width of [390, 1280]) {
      await page.setViewportSize({ width, height: 800 });
      const words = bubble.locator(".words");
      ok("collapsed before opening", (await words.textContent()).length < 280);
      await toggle.press("Enter");
      await t.until("the last line is readable", async () => (await words.textContent()) === full);
      ok("long text has its own scroll and no markup", await words.evaluate((p) => !p.children.length && p.scrollHeight > p.clientHeight && p.clientHeight <= 400 && p.scrollWidth <= p.clientWidth + 1));
      await toggle.click();
      ok("the tail leaves the DOM", !(await bubble.textContent()).includes("Last line"));
    }
    await page.setViewportSize(original);
    const controls = [];
    pi.control = (req) => {
      controls.push(req);
      if (req.op === "models") return { result: "models", ok: true, model: pi.row.model, effort: pi.row.effort,
        models: [{ model: "local/first", levels: ["low", "high"] }, { model: "plan/second", levels: ["medium"] },
          ...Array.from({ length: 6 }, (_, i) => ({ model: `sample/model-${i}`, levels: ["low"] }))] };
      if (req.op === "choose") {
        pi.put({ model: req.model, effort: req.effort ?? "medium" });
        return { result: "changed", ok: true, model: pi.row.model, effort: pi.row.effort };
      }
      pi.put({ ...COLD, confirmation: undefined });
      return { result: "answered", answered: true };
    };
    pi.put({ model: "local/first", effort: "low", selectable: true });
    const chip = page.locator(".talk > .top .model-pick");
    const picker = page.locator("#model-picker:popover-open");
    await t.until("model and effort visible without loading a catalog", async () => (await chip.getAttribute("title")) === "local/first · effort low" && !controls.length);
    await box.fill("Preserve this draft");
    await chip.click();
    await picker.locator('[data-field="effort"]').waitFor();
    for (const width of [320, 390, 768, 1440]) {
      await page.setViewportSize({ width, height: 800 });
      await t.until(`model picker opens below the header and fits ${width}px`, async () => {
        const a = await chip.boundingBox(), b = await picker.boundingBox();
        return a && b && b.y >= a.y + a.height - 1 && b.x >= 0 && b.x + b.width <= width && b.y + b.height <= 800;
      });
      if (opt.out && [390, 1440].includes(width)) await page.screenshot({ path: join(opt.out, `model-header-${width}.png`) });
    }
    await page.setViewportSize({ width: 650, height: 230 });
    await t.until('short landscape model picker fits without hiding Apply', () => picker.evaluate(el => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight && el.getBoundingClientRect().bottom <= innerHeight));
    await page.setViewportSize(original);
    await picker.locator('[data-field="effort"]').selectOption("high");
    await picker.getByText("Apply", { exact: true }).click();
    await t.until("only the session effort changed", async () => (await chip.getAttribute("title")) === "local/first · effort high" && !await picker.count());
    ok("choice names the model and turn as seen", controls[1].boot === pi.row.boot && controls[1].turn === pi.row.turn && controls[1].from === "local/first" && controls[1].previous === "low" && controls[1].effort === "high");
    for (const [from, effort] of [[chip, "low"], [box, "high"]]) {
      await box.fill(from === box ? "/model" : "Preserve this draft");
      await from.press("Enter");
      await picker.locator('[data-field="effort"]').selectOption(effort);
      await picker.locator(".main:enabled").press("Enter");
      await t.until(`${effort} is applied`, async () => (await chip.getAttribute("title")) === `local/first · effort ${effort}` && !await picker.count());
      await t.until("the focus is back where the picker was opened", () => from.evaluate((e) => e === document.activeElement));
    }
    controls.length = 2; await box.fill("Preserve this draft");
    await chip.click();
    const modelFilter = picker.getByRole("searchbox");
    await modelFilter.fill("second plan");
    await t.until("model search retains the current option and the match", async () => await picker.locator('[data-field="model"] option').count() === 2);
    await modelFilter.evaluate(el => {
      el.value = 'model-5'; el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await t.until('immediate Enter selects the visible query, not the prior match', async () => (await picker.locator('.model-selection').textContent())?.includes('sample/model-5') && await picker.locator('[data-field="model"]').inputValue() === 'sample/model-5');
    await modelFilter.fill('second plan');
    await modelFilter.press("Enter");
    ok("search does not apply a model", controls.length === 3);
    await t.until("only that model's levels are offered", async () => (await picker.locator('[data-field="effort"] option').allTextContents()).join() === "Let Pi choose,medium");
    await picker.getByText("Apply", { exact: true }).click();
    await t.until("Pi reports the active model", async () => (await chip.getAttribute("title")) === "plan/second · effort medium" && !await picker.count());
    ok("new model did not inherit the previous effort or send a draft", !Object.hasOwn(controls[3], "effort") && !pi.got.length && await box.inputValue() === "Preserve this draft");
    await chip.click();
    await picker.locator('[data-field="model"]').waitFor();
    const question = { id: "b".repeat(32), title: "Keep this note?", message: "Test <b>exact</b> words", command: false };
    pi.put({ state: "asking", asks: { kind: "confirm", title: question.title }, confirmation: question });
    await t.until("an incoming question invalidates the open picker", async () => !await picker.locator("select").count() && await page.locator(".question").isVisible());
    await page.keyboard.press("Escape");
    ok("approval is plain text", (await page.locator(".question .words").innerText()) === question.message);
    await page.locator('.question button:text-is("Yes")').click();
    await t.until("the answered question closes", async () => !await page.locator(".question").count());
    ok("one answer, not a chat send", controls.length === 6 && controls[5].yes === true && controls[5].id === question.id && !pi.got.length && (await box.inputValue()) === "Preserve this draft");
    // Refused: the text stays, and goes with the same id.
    t.quiet = true; // a browser tells of the 409
    await send("run it again", "refuse");
    await t.says(`Not sent: ${FIXTURE.http.refused.why}.`);
    ok("the text stays in the box", (await box.inputValue()) === "run it again");
    t.quiet = false;
    await shot("refused");
    await page.click('.write button:text-is("Send")');
    await t.says("Pi has it.");
    ok("under the same id, without a word of a first try", pi.got[0].id === pi.got[1].id && !pi.got[1].first && pi.got[1].when === "now", JSON.stringify(pi.got));
    ok("the box is empty again", (await box.inputValue()) === "");
    ok("no timing dropdown is visible while idle", !(await timing.isVisible()));
    await shot("handed");
    pi.put({ state: "working", turn: 3 });
    pi.now("delivered");
    await t.says("In the conversation.");
    ok("it stands there once", (await page.locator('.talk .words:text-is("run it again")').count()) === 1);
    await shot("delivered");
    pi.now("begun");
    await t.says("Pi answers.");
    await shot("begun");
    // Sent by somebody who reads above: what becomes of it is in view.
    for (let i = 0; i < 30; i++) pi.say("assistant", `Line ${i} of a long talk.`);
    await t.says("Line 29 of");
    await page.mouse.move(600, 300);
    await t.leaves("it can be left");
    await t.says("Newest");
    pi.next.push("lose");
    t.quiet = true;
    await box.fill("from above"); await page.keyboard.press("Enter");
    await t.says("Pi has it and reads it after its current step.");
    t.quiet = false;
    ok('pending Pi receipt sits beside the time', await page.locator('.mine .who').last().evaluate(el => {
      const time = el.querySelector('time').getBoundingClientRect(), text = el.querySelector('.delivery-status').getBoundingClientRect();
      return text.left >= time.right && text.top < time.bottom && text.bottom > time.top;
    }));
    const [note, edge] = await page.evaluate(() => [".mine .delivery-status", ".box"].map((s) => document.querySelector(s).getBoundingClientRect())).then(([a, b]) => [a.bottom, b.top]);
    ok("its state is in view", note > 60 && note <= edge + 1, `${note} ${edge}`);
    pi.now("delivered"); pi.now("begun");
    // While Pi works.
    await t.until("primary button is Stop while working and empty", async () => (await primary.innerText()).trim() === "Stop" && (await primary.getAttribute("aria-disabled")) !== "true");
    ok("no timing dropdown is visible before opening Message options", !(await timing.isVisible()));
    const [stopsBeforeEnter, gotBeforeEnter] = [stops, pi.got.length];
    await box.focus();
    await page.keyboard.press("Enter");
    ok("Enter on empty textarea does not stop or send", stops === stopsBeforeEnter && pi.got.length === gotBeforeEnter && !(await t.main()).includes("Pi was asked to stop."));
    await box.fill("draft while working");
    await t.until("typing text switches primary button to Send", async () => (await primary.innerText()).trim() === "Send" && (await primary.getAttribute("aria-disabled")) !== "true");
    await box.fill("");
    await t.until("clearing text switches primary button back to Stop", async () => (await primary.innerText()).trim() === "Stop" && (await primary.getAttribute("aria-disabled")) !== "true");
    const gotBeforePrimaryStop = pi.got.length;
    await primary.click();
    await t.says("Pi was asked to stop.");
    ok("clicking Stop on empty draft stops without sending", stops === stopsBeforeEnter + 1 && pi.got.length === gotBeforePrimaryStop && (await box.inputValue()) === "");
    pi.put({ state: "working", turn: 4 });
    await t.until("a new turn clears the stopping note", async () => !(await t.main()).includes("Pi was asked to stop."));
    ok("an empty box has nothing to time", !await options.count());
    await box.fill("then commit");
    await options.click();
    await t.until("Message options opens a native popover", async () => (await optionsPopover.count()) === 1 && await timing.isVisible());
    ok("timing select offers now and after", (await timing.locator('option[value="now"]').count()) === 1 && (await timing.locator('option[value="after"]').count()) === 1);
    await timing.selectOption("after");
    await page.keyboard.press("Escape");
    await t.until("Escape closes Message options and hides timing select", async () => !(await optionsPopover.count()) && !(await timing.isVisible()) && /#\/session\/s-open$/.test(page.url()));
    await box.focus();
    await t.until("the queued choice is visible on the primary action", async () => await primary.innerText() === "Queue");
    await page.keyboard.press("Enter");
    await t.says("Pi has it and reads it when it is done.");
    await shot("queued");
    ok("as it was chosen", pi.got.at(-1).when === "after");
    pi.put({ state: "idle" });
    await t.says("Pi keeps it and reads it with the next message.");
    pi.now("returned");
    await t.says("Taken back into the terminal's input line");
    await shot("returned");
    await page.click("text=Back into the box");
    await t.until("it is a draft again", async () => (await box.inputValue()) === "then commit" && !(await page.locator(".mine").count()));
    await page.keyboard.press("Tab");
    await box.focus(); await page.keyboard.press("Enter");
    await t.says("Pi has it.");
    ok("with an id of its own", pi.got.at(-1).id !== pi.got.at(-2).id);
    pi.now("lost", "Pi could not store it");
    await t.says("Not delivered: Pi could not store it.");
    await shot("lost");
    const removeReceipt = async () => {
      await page.click('button:text-is("Remove receipt…")');
      await page.click('#ask button:text-is("Remove receipt")');
    };
    await removeReceipt();
    await send("what now");
    await t.says("Pi has it.");
    pi.now("unknown");
    await t.says("Not known whether it arrived. If you send it once more, it may arrive twice.");
    await shot("unknown");
    await removeReceipt();
    // The answer is lost, but not the message.
    t.quiet = true;
    await send("one", "lose");
    await t.says("Pi has it.", "a look finds what arrived without an answer");
    pi.now("delivered");
    await t.until("it is in the conversation", async () => !(await page.locator(".mine").count()));
    const before = pi.got.length;
    await send("two", "drop");
    await t.says("Not known whether it arrived. \u201cSend again\u201d sends the same one, not a second.");
    await shot("unsure");
    await sleep(2500);
    ok("it is not sent again by itself", pi.got.length === before + 1);
    await page.reload();
    await t.says("\u201cSend again\u201d sends the same one, not a second.", "nor forgotten by a reload");
    ok("nor by a reload", pi.got.length === before + 1);
    await page.click(`button:text-is("Send again")`);
    await t.says("Pi has it.");
    ok("the same id, and what is known of the first try", pi.got.at(-1).id === pi.got.at(-2).id && pi.got.at(-1).first?.boot === "a1b2c3d4" && pi.got.at(-1).first.age >= 2 && !pi.got.at(-2).first, JSON.stringify(pi.got.slice(-2)));
    pi.now("delivered"); pi.now("begun");
    pi.silent = true;
    await box.fill("still there?"); await page.keyboard.press("Enter");
    await t.says(/Not sent: .*does not answer/);
    ok("the text stays then too", (await box.inputValue()) === "still there?");
    await t.says(/No answer now: .*does not answer.*\. It is asked again/);
    await shot("silent");
    pi.silent = false; pi.touch();
    await t.until("it answers again", async () => !(await t.main()).includes("No answer now"));
    // What Pi does.
    pi.put({ state: "asking", asks: { kind: "confirm", title: "Run it?" } });
    await t.says("Pi waits for an answer in its terminal: Run it?"); await shot("asking");
    pi.put({ state: "busy", asks: null, why: "a handoff is under way" });
    await t.says("Pi takes no message now: a handoff is under way."); await shot("busy");
    pi.put({ state: "working", why: null, turn: 9 }); pi.live = { text: "The tests run ", cut: 40_000 }; pi.tools = FIXTURE.http.session.tools; pi.touch();
    await t.says("tests run"); await shot("working");
    await t.until("primary button stays Send while working with a draft", async () => (await primary.innerText()).trim() === "Send" && (await primary.getAttribute("aria-disabled")) !== "true");
    ok("no timing dropdown is visible with a draft until opened", !(await timing.isVisible()));
    await options.click();
    await t.until("Message options opens with a draft", async () => (await optionsPopover.count()) === 1 && await timing.isVisible());
    const stopDraft = optionsPopover.locator('button:text-is("Stop current response")');
    ok("Stop current response is shown when a draft is present", await stopDraft.isVisible());
    const [stopsBeforeDraftStop, gotBeforeDraftStop] = [stops, pi.got.length];
    await stopDraft.click();
    await t.says("Pi was asked to stop.");
    ok("Stop current response stops without sending or clearing draft", stops === stopsBeforeDraftStop + 1 && pi.got.length === gotBeforeDraftStop && (await box.inputValue()) === "still there?");
    ok("Message options closes after stopping", !(await optionsPopover.count()) && !(await timing.isVisible()));
    await shot("stopping");
    pi.live = null; pi.tools = []; pi.put({ state: "idle", twice: true });
    const twin = new Pi({ ...pi.row, pid: 4299 }); // the server finds it out by itself
    if (opt.socket) f.join(twin);
    await t.says("Open in two Pi processes; close one to write from here.");
    if (opt.socket) {
      const both = (await t.api("/sessions")).sessions.filter((s) => s.id === "s-open");
      ok("both processes are told of", both.length === 2 && both.every((s) => s.twice), JSON.stringify(both));
      await t.go("#/");
      // The two in the project are links on its card. Only the unassigned Pi has a row.
      const expected = [pi, twin, pis[1]].map(({ row: s }) => `#/session/${s.id} ${s.id} ${s.pid}`).sort();
      await t.until("each process has its own conversation link", async () => {
        const links = await page.locator("#main a.session").evaluateAll((as) =>
          as.map((a) => `${a.hash} ${a.dataset.key}`).sort());
        return links.length === 3 && links.every((link, i) => link === expected[i]);
      });
      await t.go("#/session/s-open");
      await t.says("Open in two Pi processes; close one to write from here.");
    }
    const [off, plain] = await page.evaluate(() => [".write .bar button.main", ":root"].map((s) => getComputedStyle(document.querySelector(s))).map((c) => [c.backgroundColor, c.getPropertyValue("--accent")])).then(([a, b]) => [a[0], b[1]]);
    ok("and the button looks so", off !== await page.evaluate((c) => { const e = document.body.appendChild(document.createElement("i")); e.style.color = c; const v = getComputedStyle(e).color; e.remove(); return v; }, plain), off);
    ok("nothing can be sent then", (await primary.getAttribute("aria-disabled")) === "true"); await shot("twice");
    // It goes on to another conversation.
    twin.leave?.();
    if (!opt.socket) pi.put({ twice: false });
    await t.until("one of them is closed", async () => !(await t.main()).includes("Open in two Pi processes"));
    const next = new Pi({ id: "s-next", pid: pi.row.pid, name: "the next one", project_id: pi.row.project_id, directory: pi.row.directory, terminal: "shop" });
    pi.closed = true; pi.leave?.(); f.join(next); t.pis.push(next); f.tell("sessions", {});
    pi.touch();
    await t.says("This conversation is not open in any Pi now. Pi went on to the next one."); await shot("closed");
    ok("the draft is still there", (await box.inputValue()) === "still there?");
    await page.click("text=the next one");
    await t.says("Nothing has been said yet."); await shot("nothing-said");
    // A login that only reads.
    t.quiet = true;
    await t.login(home.code());
    t.quiet = false;
    pi.closed = false; next.leave?.(); f.join(pi);
    await t.go("#/session/s-open");
    await t.says("This login only reads. oms web link --control prints one that may write.");
    ok("and has no box", !(await box.count()) && !(await page.locator('button:text-is("Stop")').count()) && !(await options.count()) && !(await timing.isVisible())); await shot("reads");
    return [home, f];
  },

  /// Pi is opened, asked about runs, and a worker is told something.
  async ask(browser) {
    const { home, one, ids } = seeded();
    home.copy(ids.failed, "rfail1", { session: "s-open" });
    const { created_at } = home.record(ids.failed);
    home.copy(ids.failed, "mlost1", { session: "s-open", action: "remote", status: "interrupted", error: { kind: "interrupted", message: "gone there without an exit code" }, remote: { id: "mlost1", machine: "lab", project: "shop",
      repository: join(one, '.git'), place: "shop-0", command: "python train.py", started_at: created_at, seen_at: created_at, progress: { state: "lost" }, head: null, changed: 0, commit: null, changed_there: 0, directory: null, computer: null, slurm: null } });
    const code = await home.up();
    const pis = [];
    let made = null;
    const f = await front(home, pis, () => { setTimeout(() => { pis.push(made); f.tell("sessions", {}); }, 1500); return { result: "opened", terminal: "shop" }; });
    const t = await Tab.open(browser, f.base, code);
    const { page } = t;
    const project = (await t.api("/projects")).projects.find((p) => p.root === one).id;
    const { pi, other } = talks(home, one, project);
    [pi, other].forEach(f.join);
    made = pi;
    const box = page.locator(".write textarea");
    if (opt.socket) {
      // Without tmux the server opens none: there is one already.
      pis.push(pi);
      await t.go(`#/project/${project}`);
      await t.until("Pi is there", async () => (await page.locator(".row.session").count()) === 1);
      await t.go(`#/run/${ids.asked}`);
      await page.click('button:text-is("Follow up in Pi")');
      await t.until("its conversation opens with the words", async () => (await box.inputValue()) === `Follow up on run ${ids.asked}: `);
    } else {
      // Opened for a run, with one question.
      await t.go(`#/project/${project}`);
      await t.says("None open.");
      await t.look("project-none-open");
      await t.go(`#/run/${ids.asked}`);
      await page.click('button:text-is("Follow up in Pi")');
      const asked = await page.locator("#ask").innerText();
      ok("the question names the directory", asked.includes(one) && asked.includes(`Follow up on run ${ids.asked}:`), asked);
      await t.look("ask-open");
      await page.click('#ask button:text-is("Open Pi")');
      await t.says("Waiting for it to answer");
      await t.until("its conversation opens with the words", async () => (await box.inputValue()) === `Follow up on run ${ids.asked}: `);
    }
    ok("ready to go on, and not sent", !pi.got.length && await box.evaluate((e) => e === document.activeElement && e.selectionStart === e.value.length));
    await page.keyboard.type("what of b.txt?");
    const original = await box.inputValue();
    await t.go(`#/run/${ids.asked}`); await page.click('button:text-is("Follow up in Pi")');
    await t.until('revisiting an edited follow-up does not append the same prefix', async () => await box.inputValue() === original && !pi.got.length);
    await t.go(`#/project/${(await t.api('/projects')).projects.find((p) => p.root === one)?.id}`);
    await wordsUnderMouse(t, 'head of the runs', page.locator('.journal .group > summary:has-text("failed")').first());
    // Words for another run come after those that stand there.
    await t.go(`#/run/${ids.patch}/changes`);
    await t.until("a part can be revised", async () => (await page.locator(".revise:visible").count()) > 0);
    await t.look("revise");
    await wordsUnderMouse(t, 'Revise', page.locator('.revise:visible').first());
    await page.locator(".revise").first().click();
    await t.until("both stand there", async () => /^Follow up on run .*what of b\.txt\?\n\nRevise file 1 of the patch of run \S+?(, tree \w+)?, @@ -\d\S* \+\d\S* @@: $/.test(await box.inputValue()));
    ok("the end of a long text is in view", await box.evaluate((e) => e.scrollHeight - e.clientHeight - e.scrollTop < 2));
    await t.look("session-asked");
    await t.go("#/run/rfail1");
    await page.click('button:text-is("Ask Pi to try again")');
    await t.until("a failed run is asked for once more", async () => /Run rfail1 failed \(.+\)\. Look at why and try it again\.$/.test(await box.inputValue()));
    await t.go("#/run/mlost1");
    ok('the remote run belongs to the same registered project', (await t.api('/runs/mlost1')).project_id === project);
    await t.look("remote-lost");
    await page.click('button:text-is("Ask Pi what became of it")');
    await t.until("one that was lost elsewhere is asked about", async () => /Run mlost1 on lab ended without a known result\. .*do not start it again before that is known\.$/.test(await box.inputValue()));
    ok("nothing was sent by itself", !pi.got.length);
    const english = await box.inputValue();
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    await page.reload(); await box.waitFor(); await box.fill('');
    for (const [hash, name, want] of [['rfail1', 'Pi에 재시도 요청', /실패했어\(.+\)\. 이유를 확인하고 다시 시도해 줘\.$/], ['mlost1', 'Pi에 처리 결과 묻기', /^lab에서 한 실행 mlost1의 결과를 알 수 없어/]]) {
      await t.go(`#/run/${hash}`);
      await page.locator('main button').filter({ hasText: name }).click();
      await t.until(`a Korean page asks Pi in Korean about ${hash}`, async () => want.test(await box.inputValue()), 3000);
      await box.fill('');
    }
    await box.fill(english);
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'en' })));
    await page.reload(); await box.waitFor();
    await t.go(`#/project/${project}`);
    ok("the project links it, and opens no second one", (await page.locator(".row.session").count()) === 1 && !(await page.locator('button:text-is("Open Pi here\u2026")').count()), await t.main());
    await t.look("project-open");
    await t.go(`#/run/${ids.asked}`);
    await page.evaluate(async () => {
      const { Box } = await import('/box.js');
      new Box('s-open', null, () => {}).bindDraft('previous-boot', 'earlier session', true);
    });
    await page.click('button:text-is("Follow up in Pi")');
    await t.until('a blocked follow-up explains recovery without sending', async () => (await page.locator('#desk[open]').innerText()).includes('Draft unchanged') && !pi.got.length);
    await page.keyboard.press('Escape');
    // A worker at work.
    await t.go(`#/run/${ids.live}`);
    await t.until("a worker can be told", async () => (await box.count()) === 1);
    await box.fill("Look at b.txt too");
    t.quiet = true;
    pi.next.push("drop");
    await page.keyboard.press("Control+Enter");
    await t.says("Not known whether it arrived. \u201cSend again\u201d sends the same one, not a second.");
    t.quiet = false;
    await t.look("tell-unsure");
    await page.click('button:text-is("Send again")');
    await t.says("The worker took it in.");
    ok("as the same message", pi.got.length === 2 && pi.got[0].id === pi.got[1].id && pi.got[1].text === "Look at b.txt too", JSON.stringify(pi.got));
    await t.look("tell-taken");
    // Who only reads is offered nothing of it.
    t.quiet = true;
    await t.login(home.code());
    t.quiet = false;
    for (const hash of [`#/run/${ids.live}`, `#/run/${ids.asked}`, `#/run/${ids.patch}/changes`, `#/project/${project}`]) {
      await t.go(hash);
      const offered = await page.locator('.write, .revise:visible, button:text-is("Follow up in Pi"), button:text-is("Open Pi here\u2026")').count();
      ok(`a login that only reads is offered nothing at ${hash}`, !offered, offered);
    }
    return [home, f];
  },

  /// Syllables that are composed, the keyboard alone, and a finger.
  /// Pictures and PDFs: what a text names, what a conversation holds, and what the user adds.
  async pictures(browser) {
    opt.socket = true; // the server looks for the files, which no stand-in for it does
    const { home, f, t, pi, one } = await talking(browser);
    const { page } = t;
    const chart = await page.screenshot({ clip: { x: 0, y: 0, width: 600, height: 400 } });
    writeFileSync(join(one, "chart one.png"), chart);
    writeFileSync(join(one, "paper.pdf"), opt.browser === "chromium" ? await page.pdf() : "%PDF-1.4\n%%EOF\n");
    pi.picture = chart;
    pi.say("assistant", "I made `chart one.png` and [the paper](paper.pdf).");
    pi.say("user", "Like this one?", { images: 1 });
    await t.says("Like this one?");
    const seen = () => page.evaluate(async () => { const all = [...document.querySelectorAll(".pictures img")]; for (const i of all) i.scrollIntoView(); await Promise.all(all.map((i) => i.decode().catch(() => {}))); return all.map((i) => i.naturalWidth); });
    await t.until("a picture that a text names is seen, and one that the conversation holds", async () => (await seen()).join() === "600,600");
    const opened = async (what) => {
      const [tab] = await Promise.all([t.context.waitForEvent("page"), page.click(what)]);
      const href = await page.locator(what).evaluate((e) => (e.closest("a") ?? e).href);
      await tab.close();
      const got = await page.evaluate(async (u) => { const r = await fetch(u); return [r.status, r.headers.get("content-type"), r.headers.get("content-disposition").split(";")[0]]; }, href);
      return got.join();
    };
    ok("a click opens the picture", (await opened('.pictures a[href*="/shown/"]:not([download])')) === "200,image/png,inline");
    ok("and the PDF", (await opened('.named a:has-text("paper.pdf")')) === "200,application/pdf,inline");
    // The same file made anew is another picture.
    writeFileSync(join(one, "chart one.png"), await page.screenshot({ clip: { x: 0, y: 0, width: 200, height: 100 } }));
    pi.say("assistant", "Again: `chart one.png`.");
    await t.says("Again:");
    await t.until("a picture that was made anew is seen as it is now", async () => (await seen()).join() === "600,600,200");
    mkdirSync(join(one, "artifacts"), { recursive: true });
    mkdirSync(join(one, "artifacts/oms-workspace-b3f"), { recursive: true });
    writeFileSync(join(one, "artifacts/oms-workspace-b3f/phone.png"), chart);
    const size = page.viewportSize();
    await page.setViewportSize({ width: 360, height: 780 });
    for (let i = 1; i <= 4; i++) writeFileSync(join(one, `artifacts/view-${i}.png`), chart);
    pi.say("assistant", "- [모바일 한국어 UI](artifacts/oms-workspace-b3f/phone.png)\n\n" + [1,2,3,4].map((i) => `[View ${i}](artifacts/view-${i}.png)`).join(' · '));
    const title = page.getByRole("link", { name: "모바일 한국어 UI", exact: true });
    await title.waitFor({ timeout: 5000 });
    ok("nested image title is a link to a receipt", (await title.getAttribute("href")).includes("/shown/") && !(await t.main()).includes("[모바일 한국어 UI]"));
    const phone = page.locator('.pictures img[alt="phone.png"]');
    await phone.scrollIntoViewIfNeeded({ timeout: 5000 });
    ok("a linked artifact also renders inline at phone width", await phone.evaluate(async (img) => {
      await img.decode();
      const r = img.getBoundingClientRect();
      const strip = img.closest('.pictures');
      return img.naturalWidth === 600 && r.width >= 70 && r.height <= 72 && r.left >= 0 && r.right <= innerWidth && getComputedStyle(img).objectFit === 'contain' && strip.children.length === 5 && strip.scrollWidth > strip.clientWidth && strip.clientHeight <= 125 && document.documentElement.scrollWidth <= innerWidth;
    }));
    await title.scrollIntoViewIfNeeded();
    if (opt.out) await page.screenshot({ path: join(opt.out, "inline-link.png") });
    await phone.click();
    await page.locator('#desk').getByRole('button', { name: 'Next', exact: true }).click();
    ok('the strip opens a single navigable viewer', await page.locator('#desk .viewer img').getAttribute('alt') === 'view-1.png');
    await page.locator('#desk button[aria-label="Close"]').click();
    await title.click();
    const inlineZoom = async (image) => {
      const src = await image.getAttribute("src");
      const tabs = t.context.pages().length;
      await image.click();
      const zoom = page.locator("#desk .zoom img");
      await zoom.waitFor({ timeout: 4000 });
      ok(`phone zoom stays in the same page and decodes ${src}`, await zoom.evaluate(async (i, original) => { await i.decode(); return i.naturalWidth > 0 && i.src === new URL(original, document.baseURI).href; }, src) && t.context.pages().length === tabs && !await page.locator('#desk a[target="_blank"]').count());
      await page.locator('#desk button[aria-label="Close"]').click();
    };
    await inlineZoom(page.locator(".artifact-image"));
    await page.getByRole("button", { name: "Close phone.png" }).click();
    await inlineZoom(page.locator('.pictures img[src*="/picture?"]').first());
    await inlineZoom(page.locator('.pictures a img[src*="/shown/"]').first());
    await page.locator(".talk .down").click();
    await page.locator('#about button:text-is("Conversation tools")').click();
    await page.locator("#desk").getByRole("button", { name: "Gallery", exact: true }).click();
    ok("gallery includes reported images and attachments", await page.locator("#desk .gallery img").count() >= 3);
    await page.locator("#desk .gallery img").first().click();
    const viewer = page.locator("#desk .viewer img");
    const first = await viewer.getAttribute("src");
    await page.locator("#desk").getByRole("button", { name: "Next", exact: true }).click();
    ok("next image in shared viewer", first !== await viewer.getAttribute("src"));
    await viewer.evaluate(async (img) => {
      await img.decode();
      const touch = (type, x) => img.dispatchEvent(new TouchEvent(type, { bubbles: true, cancelable: true, touches: [0, x].map((clientX, identifier) => new Touch({ identifier, target: img, clientX, clientY: 20 })) }));
      touch("touchstart", 60); touch("touchmove", 120);
    });
    ok("pinch zoom is local to the viewer", await viewer.evaluate((img) => img.classList.contains("actual") && parseFloat(img.style.width) > 0));
    await page.locator("#desk").getByRole("button", { name: "Gallery", exact: true }).click();
    ok("gallery returns after zoom", await page.locator("#desk .gallery img").count() >= 3);
    await page.locator('#desk button[aria-label="Close"]').click();
    ok('no download or extra toolbar across the message', !await page.locator('.entries .save-file, .box .phone-tools').count());
    await page.locator('.talk .down').click();
    await page.locator('.about:popover-open [data-key=clusters]').click();
    await page.locator('#desk [data-tool="Gallery"]').click();
    ok("phone tools open the same gallery", await page.locator("#desk .gallery img").count() >= 3);
    await page.locator('#desk button[aria-label="Close"]').click();
    await page.setViewportSize(size);
    // A picture as the clipboard of a browser has it.
    const paste = (width, height, words, drop = false) => page.evaluate(async ([w, h, words, drop]) => {
      const c = Object.assign(document.createElement("canvas"), { width: w, height: h });
      const pen = c.getContext("2d");
      pen.fillStyle = "#08637a"; pen.fillRect(0, 0, w, h); pen.fillStyle = "#fff"; pen.fillRect(w / 4, h / 4, w / 2, h / 2);
      const blob = await new Promise((r) => c.toBlob(r, "image/png"));
      const data = new DataTransfer();
      data.items.add(new File([blob], "image.png", { type: "image/png" }));
      if (words) data.setData("text/plain", words);
      const box = document.querySelector(".write textarea");
      box.focus();
      if (drop) {
        const fire = (name) => box.dispatchEvent(new DragEvent(name, { dataTransfer: data, bubbles: true, cancelable: true }));
        fire("dragenter");
        return [fire("dragover"), fire("drop")];
      }
      return box.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
    }, [width, height, words, drop]);
    const added = page.locator(".write .added img");
    await paste(3000, 1500);
    await t.until("a picture that is pasted is added", async () => (await added.count()) === 1);
    ok('image alone adds no instruction and cannot be sent', !await page.locator('.write textarea').inputValue() && !(await page.locator('.write .word').innerText()).trim() && await page.locator('.write button.main').getAttribute('aria-disabled') === 'true');
    // It is asked for once it is in sight: decode() before that is refused.
    await t.until("and drawn", () => added.first().evaluate((i) => i.naturalWidth > 0));
    ok("and made as small as a model looks at", (await added.first().evaluate((i) => `${i.naturalWidth} ${i.naturalHeight}`)) === "2000 1000");
    ok("words that come with a picture of them stay words", await paste(10, 10, "a table"));
    pi.put({ state: "working", compacting: "threshold" });
    await page.locator('.talk .standing .compressCtx').waitFor();
    await paste(20, 20);
    await t.until("a picture that the queue cannot take is refused in words", async () => (await page.locator(".write").innerText()).includes("files cannot wait in the queue"));
    ok("and not added", await added.count() === 1);
    pi.put({ state: "idle", compacting: undefined });
    await page.locator('.talk .standing .compressCtx').waitFor({state:'detached'});
    // A photo that says where it was taken.
    const photo = Buffer.from(await page.evaluate(() => new Promise((r) => { const c = Object.assign(document.createElement("canvas"), { width: 80, height: 60 }); c.getContext("2d").fillRect(0, 0, 9, 9); c.toBlob(async (b) => r([...new Uint8Array(await b.arrayBuffer())]), "image/jpeg"); })));
    const place = Buffer.from("Exif\0\0MM\0*\0\0\0\x08\0\0GPS here");
    const marked = Buffer.concat([photo.subarray(0, 2), Buffer.from([0xff, 0xe1, 0, place.length + 2]), place, photo.subarray(2)]);
    await page.setInputFiles(".write input[type=file]", { name: "photo.jpg", mimeType: "image/jpeg", buffer: marked });
    await t.until("and one that is chosen", async () => (await added.count()) === 2);
    await page.reload();
    await t.until("they survive a reload", async () => (await added.count()) === 2);
    ok("nothing is sent without words", (await page.locator('.write button:text-is("Send")').getAttribute("aria-disabled")) === "true");
    await t.look("pictures");
    await page.focus('.write button[aria-label="Take picture 1 away"]');
    await page.keyboard.press("Enter");
    ok("by the keyboard one goes on in the box", await page.evaluate(() => document.activeElement.tagName) === "TEXTAREA");
    await t.until("one can be taken away", async () => (await added.count()) === 1);
    await page.fill(".write textarea", "What is on it?");
    await page.click('.write button:text-is("Send")');
    await t.says("Pi has it.");
    const [sent] = pi.got;
    ok("it goes with the words, once", pi.got.length === 1 && sent.text === "What is on it?" && sent.pictures?.length === 1, JSON.stringify(pi.got));
    const kept = readFileSync(join(home.state, "web/pictures", sent.pictures[0]));
    ok("without the place where it was taken", kept[0] === 0xff && !kept.includes("GPS") && !kept.includes("Exif"));
    ok("the box is empty again", (await added.count()) === 0);
    // A local image dragged onto the composer adds it without losing the draft or sending.
    const box = page.locator(".write textarea");
    await box.fill("Keep this draft");
    const [over, drop] = await paste(80, 40, null, true);
    await t.until("a picture dragged onto the box is added", async () => (await added.count()) === 1);
    ok("dropping a picture keeps the draft and does not send", !over && !drop && (await box.inputValue()) === "Keep this draft" && pi.got.length === 1);
    await page.click('.write button[aria-label="Take picture 1 away"]');
    await t.until("the dropped picture can be taken away", async () => (await added.count()) === 0);
    const file = page.locator(".write .attached");
    const prevented = await box.evaluate((el) => {
      const data = new DataTransfer();
      data.items.add(new File(["one,two\n1,2"], "테스트.csv", { type: "text/csv" }));
      return !el.dispatchEvent(new DragEvent("drop", { dataTransfer: data, bubbles: true, cancelable: true }));
    });
    await t.until("the dropped document has a chip", async () => (await file.count()) === 1 && (await file.innerText()).includes("테스트.csv"));
    await page.reload();
    await file.waitFor();
    ok("the file survives a reload without sending", prevented && pi.got.length === 1 && (await box.inputValue()) === "Keep this draft");
    await page.click('.write button:text-is("Send")');
    await t.until("only Send passes the reference to Pi", async () => pi.got.length === 2);
    const text = pi.got[1].text;
    const receipt = /web\/attachments\/([a-f0-9]{32}\.bin)/.exec(text);
    ok("the file is intact and sent by reference", text.startsWith("Keep this draft") && text.includes("테스트.csv") && !text.includes("one,two") && receipt
      && readFileSync(join(home.state, "web/attachments", receipt[1]), "utf8") === "one,two\n1,2");
    pi.now("delivered");
    await t.until("the document has left the box", async () => !await file.count());
    await t.until("the message names the file, not its place on the server", async () => {
      const said = await page.locator(".entries .user").last().innerText();
      return said.includes("Keep this draft") && said.includes("테스트.csv") && !/Attached files|web\/attachments/.test(said);
    });
    await page.getByRole("button", { name: "About this conversation" }).click();
    await page.getByRole("button", { name: "Jump to question", exact: true }).click();
    const asked = page.locator("#desk[open] .question-list button:visible");
    await page.getByRole("searchbox", { name: "Search loaded questions" }).fill("web/attachments");
    ok("a question is not found by what the server added to it", await asked.count() === 0);
    await page.getByRole("searchbox", { name: "Search loaded questions" }).fill("keep this");
    ok("a found question shows only what was typed", await asked.count() === 1 && !(await asked.innerText()).includes("Attached files"));
    await t.until("the list of questions closes", async () => { await page.keyboard.press("Escape"); return !await page.locator("#desk[open]").count(); });
    await page.route("**/api/v1/attachments", async (r) => { await sleep(400); await r.fulfill({ contentType: "application/json", body: '{"id":"none"}' }); });
    await page.setInputFiles(".write input[type=file]", { name: "lost.csv", mimeType: "text/csv", buffer: Buffer.from("1") });
    await t.says("Not added: ");
    await box.pressSequentially("and this");
    ok("typing on does not hide that a file is missing", (await page.locator(".write .word").innerText()).includes("Not added: "));
    await box.fill("");
    await t.until("an empty box has nothing missing", async () => !(await page.locator(".write .word").innerText()).includes("Not added: "));
    await page.unroute("**/api/v1/attachments");
    // One that is on its way holds up what is written meanwhile, also from another page.
    await page.route("**/api/v1/pictures", async (r) => { await sleep(1500); await r.continue(); });
    await paste(20, 20);
    await t.go("#/inbox");
    await t.go("#/session/s-open");
    await page.fill(".write textarea", "With it");
    ok("nothing goes without its picture", (await page.locator('.write button:text-is("Send")').getAttribute("aria-disabled")) === "true" && /Adding attachment/.test(await t.main()), await t.main());
    await t.until("then it is there", async () => (await added.count()) === 1);
    await page.unroute("**/api/v1/pictures");
    for (let n = 2; n <= 6; n++) { await paste(20, 20); await t.until(`${n} pictures`, async () => (await added.count()) === n); }
    Object.assign(pi.sent[0], { state: "lost", why: "Pi went on" });
    pi.touch();
    await t.says("Not delivered");
    const recover = page.getByRole('button', { name: 'Back into the box', exact: true });
    const sources = () => added.evaluateAll(images => images.map(img => img.getAttribute('src')));
    const original = await sources();
    await page.setViewportSize({ width: 360, height: 720 });
    await t.says('Free 1 attachment slot');
    ok('no recovery at the expense of current attachments', await recover.isDisabled() && await box.inputValue() === 'With it' && JSON.stringify(await sources()) === JSON.stringify(original));
    ok('six pictures fit a single scrollable strip', await added.evaluateAll(images => new Set(images.map(i => i.getBoundingClientRect().top)).size === 1 && images[0].closest('.added').scrollWidth > images[0].closest('.added').clientWidth));
    await recover.scrollIntoViewIfNeeded();
    if (opt.out) await page.screenshot({ path: join(opt.out, 'attachment-cap.png') });
    await page.click('.write button[aria-label="Take picture 1 away"]');
    await t.until('recovery enabled after making room', () => recover.isEnabled());
    await recover.press('Enter');
    await t.until('all retained references and both texts restored without sending', async () => {
      const restored = await sources();
      return restored.length === 6 && restored[0].includes(sent.pictures[0]) && JSON.stringify(restored.slice(1)) === JSON.stringify(original.slice(1)) && await box.inputValue() === 'What is on it?\n\nWith it' && !await recover.count() && pi.got.length === 2;
    });
    pi.put({ pictures: false });
    await t.until("no picture for a model that sees none", async () => !(await page.locator(".write.sees").count()));
    await page.click('.write button[aria-label="Take picture 1 away"]');
    await paste(20, 20);
    await t.says("sees no pictures");
    ok("an unsupported picture is not attached as a file", (await added.count()) === 5 && !await file.count());
    await page.setInputFiles(".write input[type=file]", { name: "notes.md", mimeType: "text/markdown", buffer: Buffer.from("hello") });
    await t.until("other files still work", async () => (await file.count()) === 1);
    await page.click('.write button[aria-label="Take file 6 away"]');
    await t.until("the file can be removed", async () => !await file.count() && (await added.count()) === 5);
    return [home, f];
  },

  async typing(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const box = page.locator(".write textarea");
    await box.fill('Preserve on quota failure');
    const attempted = [];
    const intercept = route => { attempted.push(true); return route.fulfill({ json: { result: 'handed' } }); };
    await page.route('**/sessions/*/send', intercept);
    await page.evaluate(() => {
      const write = Storage.prototype.setItem;
      Storage.prototype.setItem = function (key, value) {
        if (key.startsWith('oms-box ')) throw new DOMException('full', 'QuotaExceededError');
        return write.call(this, key, value);
      };
    });
    await box.press('Enter');
    await t.until('failed receipt storage stops before posting and preserves the draft', async () => (await page.locator('.write').innerText()).includes('cannot save a delivery receipt') && await box.inputValue() === 'Preserve on quota failure');
    await page.reload();
    await t.until('reloaded draft was never submitted', async () => await box.inputValue() === 'Preserve on quota failure' && !attempted.length && !pi.got.length);
    await page.unroute('**/sessions/*/send', intercept);
    await box.fill('');
    // At rest the one-line Pi composer sits on the same row as attachment, mic and Send, then wraps for longer text.
    for (const width of [320, 390, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      const inline = await box.evaluate((el) => {
        const row = [".add", "textarea", ".mic", "button.main"].map((q) => el.closest(".write").querySelector(q).getBoundingClientRect());
        const y = row[1].top + row[1].height / 2;
        return el.rows === 1 && row.every((r, i) => r.top < y && y < r.bottom && r.width > 0 && r.right <= innerWidth && (!i || row[i - 1].right <= r.left + 1));
      });
      ok(`one line with attachment, mic and Send at ${width}`, inline);
    }
    await page.evaluate(() => {
      window.SpeechRecognition = class {
        start() { window.recognition = this; }
        say(transcript, isFinal) { this.onresult({ results: [Object.assign([{ transcript }], { isFinal })] }); }
        stop() { this.onend(); }
        abort() {}
      };
    });
    await box.fill('메모');
    const mic = page.locator('.write .mic');
    const height = async () => (await page.locator('.write').boundingBox()).height;
    await t.until('microphone ready', async () => (await mic.getAttribute('title')).includes('Audio'));
    const idle = await height();
    await mic.click();
    await t.until('listening does not grow the composer', async () => await mic.getAttribute('aria-pressed') === 'true' && await height() === idle && !await page.locator('.voice').count());
    await page.evaluate(() => recognition.say('안녕', false));
    await t.until('interim voice goes into the actual box', async () => await box.inputValue() === '메모 안녕');
    await page.keyboard.press('Control+k'); await page.locator('#quick input').fill('Manage drafts'); await page.keyboard.press('Enter');
    await t.until('dictation protects the draft against deletion', async () => (await page.locator('#desk').innerText()).includes('Input in progress') && !await page.locator('#desk').getByText('Discard draft', { exact: true }).count());
    await page.keyboard.press('Escape');
    await page.evaluate(() => recognition.say('안녕하세요', true));
    await t.until('final voice replaces the interim suffix', async () => await box.inputValue() === '메모 안녕하세요');
    if (opt.out) await page.locator('.write').screenshot({ path: join(opt.out, 'voice.png') });
    await mic.click();
    await t.until('second tap stops without appending twice', async () => await mic.getAttribute('aria-pressed') === 'false' && await box.inputValue() === '메모 안녕하세요');
    await mic.click(); await page.evaluate(() => recognition.onerror({ error: 'network' }));
    await t.until('failure preserves height and words', async () => await page.locator('.voice').isVisible() && await height() === idle && await box.inputValue() === '메모 안녕하세요');
    await page.locator('.voice button').click(); await box.fill('');
    const rest = await box.boundingBox();
    await box.fill("Longer draft text that wraps across multiple lines in the composer. ".repeat(4).trim());
    await t.until("longer text wraps in the composer", async () => page.evaluate((base) => {
      const el = document.querySelector(".write textarea");
      return el.rows > 1 && el.getBoundingClientRect().height > base + 10 && el.scrollWidth - el.clientWidth <= 1;
    }, rest.height));
    await box.fill("");
    await t.until("clearing the draft returns the composer to one line", async () => page.evaluate(() => document.querySelector(".write textarea").rows === 1));
    await page.evaluate(() => document.activeElement?.blur?.());
    for (const [width, height] of [[390, 470], [800, 180]]) {
      await page.setViewportSize({ width, height });
      await box.click();
      await sleep(200);
      const place = await page.evaluate(() => {
        const at = (q) => document.querySelector(q).getBoundingClientRect();
        return { top: at(".talk > .top").bottom, box: at(".box").top, end: at(".write textarea").bottom, foot: innerHeight };
      });
      ok(`with a keyboard at ${width} what was said can be read beside the field`, place.box - place.top >= 66 && place.end <= place.foot, JSON.stringify(place));
    }
    // Send /help from there: its list is what the reader asked for.
    await box.fill("/help"); await page.click('.write button:text-is("Send")');
    await t.until("the commands are listed above the keyboard", () => page.locator('.tools[data-key="commands"]').isVisible());
    // As low without one, such as a window beside others.
    await page.evaluate(() => document.activeElement.blur());
    ok("a low window without a keyboard keeps how Pi stands and the ways into the panel", await page.locator(".top .standing").isVisible() && !await page.locator(".write .standing").count() && await page.locator(".top .ways").isVisible());
    await box.fill("");
    await page.setViewportSize({ width: 1440, height: 900 });
    if (opt.browser === "chromium") {
      const cdp = await t.context.newCDPSession(page);
      const compose = (text) => cdp.send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
      await page.evaluate(() => { globalThis.heard = []; for (const n of ["compositionstart", "compositionend", "keydown"]) addEventListener(n, (e) => heard.push(`${n} ${e.key ?? e.data} ${e.isComposing ?? ""}`), true); });
      await box.click();
      await cdp.send("Input.insertText", { text: "\uc548\ub155" });
      for (const part of ["\u314e", "\ud558", "\ud560"]) await compose(part);
      const el = await box.elementHandle();
      await page.keyboard.press("Enter");
      await sleep(200);
      const heard = await page.evaluate(() => heard);
      ok("the browser says that it composes, or this proves nothing", heard.some((x) => x === "keydown Enter true"), heard);
      ok("no half syllable goes out", !pi.got.length, JSON.stringify(pi.got));
      // Things come and go around it.
      pi.say("assistant", "Meanwhile");
      await t.says("Meanwhile");
      await compose("\ud55c");
      ok("a redraw does not break what is composed", (await page.evaluate(() => heard)).every((x) => !x.startsWith("compositionend")) && (await box.inputValue()) === "\uc548\ub155\ud55c", await box.inputValue());
      ok("it is the same field", await el.evaluate((e) => e === document.querySelector(".write textarea") && e === document.activeElement));
      // The button ends the syllable first.
      await page.click('.write button:text-is("Send")');
      await t.says("Pi has it.");
      ok("whole, and once", pi.got.length === 1 && pi.got[0].text === "\uc548\ub155\ud55c", JSON.stringify(pi.got));
      // Pressed by a program that leaves the focus where it is, as Safari does.
      await box.click();
      await compose("\uae00");
      await page.evaluate(() => document.querySelector(".write button.main").click());
      await t.until("also where a press leaves the focus", async () => pi.got.length === 2);
      ok("whole again", pi.got[1]?.text === "\uae00", JSON.stringify(pi.got));
      pi.now("delivered");
    } else console.log("     no composition: only Chromium lets a script compose");
    // The keyboard alone.
    const had = pi.got.length;
    await t.go("#/");
    await page.waitForSelector("a.session");
    await page.evaluate(() => document.activeElement.blur());
    const on = () => page.evaluate(() => document.activeElement.getAttribute("href") ?? document.activeElement.tagName);
    for (let i = 0; i < 20 && (await on()) !== "#/session/s-open"; i++) await page.keyboard.press("j");
    ok("the session is reached with j", (await on()) === "#/session/s-open", await on());
    await page.keyboard.press("Enter");
    await t.says("fix the greeting");
    await t.until("the conversation", async () => (await box.count()) === 1);
    for (let i = 0; i < 60 && (await on()) !== "TEXTAREA"; i++) await page.keyboard.press("Tab");
    ok("the box is reached with Tab", (await on()) === "TEXTAREA");
    const ring = await page.evaluate(() => {
      const box = document.activeElement.closest('.write');
      const style = getComputedStyle(box);
      return box.matches(':focus-within') && style.outlineStyle === 'solid' && parseFloat(style.outlineWidth) >= 2 && style.outlineColor !== style.backgroundColor;
    });
    ok('keyboard focus outlines the composer once', ring && await box.evaluate(el => getComputedStyle(el).outlineStyle === 'none'));
    await page.evaluate(() => { document.querySelector("#said").textContent = ""; });
    await page.keyboard.type("by keys");
    // The microphone and its settings stand between the field and Send.
    const send = () => page.evaluate(() => document.activeElement.matches(".write button.main"));
    for (let i = 0; i < 6 && !(await send()); i++) await page.keyboard.press("Tab");
    ok("then the button", await send());
    await page.keyboard.press("Enter");
    await t.until("it is sent once", async () => pi.got.length === had + 1);
    ok("the focus stays on it", await send());
    ok("it is said aloud", await t.until("aloud", async () => /Pi has it/.test(await page.locator("#said").textContent())), await page.locator("#said").textContent());
    await t.until("the next one can be written", async () => (await box.getAttribute("readonly")) === null);
    for (let i = 0; i < 6 && (await on()) !== "TEXTAREA"; i++) await page.keyboard.press("Shift+Tab");
    await page.keyboard.type("x"); await page.keyboard.press("Escape");
    ok("Escape leaves the field and keeps the text", (await on()) !== "TEXTAREA" && (await box.inputValue()) === "x");
    const names = await page.evaluate(() => [...document.querySelectorAll("#main :is(button, a, textarea, select, input)")].filter((e) => !(e.getAttribute("aria-label") || e.textContent.trim())).length);
    ok("everything has a name", names === 0, names);
    ok("no live region reads the tokens", !(await page.evaluate(() => document.querySelector(".entries").closest("[aria-live], [role=log], [role=status]") || document.querySelector(".now").closest("[aria-live], [role=status]"))));
    // A finger, on a phone.
    const phone = await Tab.open(browser, f.base, home.code("--control"), { viewport: { width: 360, height: 800 }, hasTouch: true, ...(opt.browser === "firefox" ? {} : { isMobile: true }) });
    await phone.go("#/session/s-open");
    await phone.page.locator(".write textarea").tap();
    await phone.page.keyboard.type("from the phone");
    await phone.page.locator('.write button:text-is("Send")').tap();
    await phone.says("Pi has it.");
    const seen = await phone.page.evaluate(() => { const [b, n] = [".write", ".top .ways"].map((s) => document.querySelector(s).getBoundingClientRect()); return [n.bottom, b.top, b.bottom, innerHeight, parseFloat(getComputedStyle(document.querySelector("textarea")).fontSize)]; });
    ok("the box is whole at the end of the window, in letters that do not zoom", seen[0] < seen[1] && seen[2] <= seen[3] && seen[4] >= 16, seen);
    if (opt.browser === "chromium") {
      const small = await phone.page.evaluate(() => [...document.querySelectorAll(".message-tools > button")].filter((e) => getComputedStyle(e.parentElement).clipPath === "none").map((e) => e.getBoundingClientRect()).map((r) => Math.round(Math.min(r.width, r.height))));
      ok("the tools of a message are large enough for a finger", small.length > 0 && small.every((n) => n >= 40), small.join());
    }
    if (opt.out) await phone.page.screenshot({ path: join(opt.out, "phone.png") });
    await phone.go("#/projects");
    if (opt.browser === "chromium") ok("a phone is not told of a key", !(await phone.page.getAttribute("input[type=search]", "placeholder")).includes("(/)"));
    // Exact encoded boundary, including multi-byte syllables across socket reads.
    const long = ("한".repeat(340) + '"\\!\n').repeat(256);
    const before = pi.got.length;
    await box.fill(long + "x");
    await page.keyboard.press("Enter");
    ok("one byte over stays in the draft", await box.inputValue() === long + "x" && pi.got.length === before);
    await box.fill(long);
    await page.evaluate(() => { document.getElementById("said").textContent = ""; }); // the receipt of the message before says the same
    await page.keyboard.press("Enter");
    await t.until("one long message reaches Pi", async () => pi.got.length > before);
    ok("all 256 KiB arrive intact, once", Buffer.byteLength(long) === 256 * 1024 && pi.got.length === before + 1 && pi.got.at(-1).text === long);
    await t.until("its receipt is heard first", async () => (await t.text("#said")).startsWith("Pi has it"));
    for (const [error, heard] of [["usage limit reached", "Pi ended with an error: usage limit reached"], ["stopped", "Stopped."], [undefined, "Pi is done."]]) {
      pi.put({ state: "working" }); await t.until("the work is heard", async () => (await t.text("#said")) === "Pi works.");
      pi.say("assistant", error ? "" : "All done.", error && { error }); pi.put({ state: "idle" });
      await t.until(`how it ended is heard: ${heard}`, async () => (await t.text("#said")) === heard, 4000);
    }
    const reply = "First words to copy.\n\n- one\n- two to copy\n\nThe end is being", writes = (text) => { pi.live = text && { text:text+'\n', cut: 0 }; pi.touch(); };
    const chosen = () => page.evaluate(() => String(getSelection()));
    await page.evaluate(() => document.activeElement.blur()); // as a mouse does that selects
    for (const [words, back] of [["words to", false], ["two to copy", true], ["is being", false]]) {
      pi.put({ state: "working" }); writes(reply); await t.until("the reply is being written", async () => (await t.text(".now")).includes("is being"));
      await page.evaluate(([words, back]) => {
        const walk = document.createTreeWalker(document.querySelector(".now .report"), NodeFilter.SHOW_TEXT);
        for (let node; (node = walk.nextNode());) { const i = node.data.indexOf(words), ends = [[node, i], [node, i + words.length]]; if (i >= 0) return getSelection().setBaseAndExtent(...ends[+back], ...ends[+!back]); }
      }, [words, back]);
      writes(`${reply} written`); await t.until("it grows", async () => (await t.text(".now")).includes("being written"));
      ok(`what is selected stays so while a reply grows: ${words}`, await chosen() === words, await chosen());
      writes(null); pi.say("assistant", `${reply} written.`); pi.put({ state: "idle" }); await t.until("it is done", async () => !(await t.text(".now")).includes("being"));
      ok(`and once it is done: ${words}`, await chosen() === words, await chosen());
    }
    pi.put({ state: "working" }); writes("One reply with a word to keep."); await t.until("one is being written", async () => (await t.text(".now")).includes("to keep"));
    await page.evaluate(() => { const walk = document.createTreeWalker(document.querySelector(".now .report"), NodeFilter.SHOW_TEXT); for (let node; (node = walk.nextNode());) { const i = node.data.indexOf("a word"); if (i >= 0) getSelection().setBaseAndExtent(node, i, node, i + 6); } });
    pi.say("assistant", "One reply with a word to keep."); writes("The next one has begun."); await t.until("the next begins at once", async () => (await t.text(".now")).includes("has begun"));
    ok("what is selected in the one before stays so", await chosen() === "a word", await chosen());
    writes(null); pi.put({ state: "idle" });
    await page.evaluate(() => getSelection().removeAllRanges());
    const times = () => page.locator(".entries .who > time").evaluateAll((all) => all.slice(-3).map((e) => e.textContent));
    ok("a message of today shows its time", (await times()).every((x) => /^\d\d:\d\d$/.test(x)), await times());
    await page.clock.setFixedTime(Date.now() + 86_400_000); pi.touch();
    await t.until("and its date too once the day is over", async () => (await times()).every((x) => /^\d{4}-\d\d-\d\d \d\d:\d\d$/.test(x)), 4000);
    await box.fill(""); await box.focus(); await page.keyboard.type("before it"); await page.keyboard.press("Control+Enter"); await page.keyboard.type("after it");
    const undone = [await box.inputValue()]; for (let n = 0; n < 4; n++) { await page.keyboard.press("ControlOrMeta+z"); undone.push(await box.inputValue()); }
    ok("what was written before a new line can be undone", undone[0] === "before it\nafter it" && undone.includes(""), JSON.stringify(undone));
    await box.fill("line\n".repeat(30)); await box.press("ControlOrMeta+End"); await page.keyboard.press("Control+Enter");
    const under = await box.evaluate((e) => Math.round(e.scrollHeight - e.scrollTop - e.clientHeight));
    ok("a new line at the end of a long text is seen", under < 12, `${under} px are below`);
    return [home, f];
  },

  /// Formulas, code, lists and tables in what Pi says.
  async written(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const asked = () => f.told.filter(([, path]) => path.startsWith("/katex/")).map(([, path]) => path);
    ok("a page without a formula loads nothing for one", !asked().length, asked());
    const count = (what) => page.locator(what).count();
    const wide = "E = \\sum_\\text{bonds} k_b (r - r_0)^2 + \\sum_\\text{angles} k_\\theta (\\theta - \\theta_0)^2 + \\sum_{i<j} \\left[\\frac{A_{ij}}{R_{ij}^{12}} - \\frac{B_{ij}}{R_{ij}^6} + \\frac{q_i q_j}{\\epsilon R_{ij}}\\right]".repeat(2);
    pi.say("assistant", ["## The energy $E_n$", "\uc5ec\uae30\uc11c $\\hat{H}$\ub294 \ud574\ubc00\ud1a0\ub2c8\uc548, \\(\\psi\\)\ub294 *\ud30c\ub3d9\ud568\uc218*. It costs $5 or $10, in $HOME:$PATH.",
      "$$\n\\begin{aligned}\np_i &= \\frac{e^{z_i}}{\\sum_j e^{z_j}} \\\\\n\\mathcal{L} &= \\begin{cases} 1 & \\text{\uac70\uc9d3} \\\\ 0 & \\pmb{x} \\fcolorbox{red}{blue}{y} \\end{cases}\n\\end{aligned}\n$$", `$$${wide}$$`,
      "| Method | $\\Delta G$ | Note |\n|:--|--:|:-:|\n| $P(a|b)$ | $-9.4 \\pm 0.6$ | \\(\\ce{2H2 + O2 -> 2H2O}\\) |\n| `a|b` | 2 | ~~old~~ |",
      "1. First\n\n   ```python\n   def f(x):  # doubles\n       return 2 * x + len('a string that goes on and on so that this line has to be scrolled in its box')\n   ```\n2. Then\n   - [x] done with $x$\n   - [ ] to do\n\n> - in a quote", "```diff\n-old\n+new\n```",
      "See [the guide](https://docs.example.invalid/a?b=1)."].join("\n\n"));
    const all = 10;
    // A scrollbar that takes room would stand below them. With the least bit too much there is one.
    const over = () => page.evaluate(() => [...document.querySelectorAll(".math.display, .math > .katex")].filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.closest(".math").dataset.tex));
    await t.until("the formulas are drawn", async () => (await count(".math > .katex, .math > .katex-display")) === all && (await count(".math")) === all);
    ok("what draws them comes once", new Set(asked()).size === asked().length && ["/katex/katex.min.css", "/katex/katex.min.js", "/katex/mhchem.min.js"].every((p) => asked().includes(p)) && f.told.every(([status, path]) => status === 200 || !path.startsWith("/katex/")), asked());
    ok("in their own letters", await page.evaluate(() => document.fonts.check("1em KaTeX_Main") && document.fonts.check("italic 1em KaTeX_Math")));
    ok("a price and a path stay text", (await t.main()).includes("It costs $5 or $10, in $HOME:$PATH."));
    ok("each can be read aloud", (await count(".math math annotation")) === all && (await count('.math .katex-html[aria-hidden="true"]')) === all);
    ok("a link says where it leads", (await t.text('.entries a[href="https://docs.example.invalid/a?b=1"]')) === "the guide docs.example.invalid");
    await t.until("the end is followed still", async () => (await t.gap()) < 5);
    await t.look("written");
    // On paper nothing stands over the lines of each sheet, and no code or table is cut, as there is no scrolling.
    await page.locator('.report .listing button[aria-pressed=false]').evaluateAll((all) => all.forEach((b) => b.click()));
    const screen = page.viewportSize(); await page.setViewportSize({ width: 794, height: 1123 }); await page.emulateMedia({ media: "print" });
    const onPaper = () => page.evaluate(() => [[...document.querySelectorAll("body *")].filter((e) => e.checkVisibility() && getComputedStyle(e).position === "fixed").map((e) => e.className),
      [...document.querySelectorAll(".report :is(pre, .wide)")].filter((e) => e.scrollWidth > e.clientWidth || e.scrollHeight > e.clientHeight).length]);
    await page.evaluate(() => { const at = document.querySelector(".report .wide"), big = at.cloneNode(true), row = big.querySelector("tbody tr"); big.id = "big"; big.classList.add("tall"); row.replaceChildren(...Array.from({ length: 12 }, () => { const cell = document.createElement("td"); cell.textContent = "a measured value"; return cell; })); row.after(...Array.from({ length: 60 }, () => row.cloneNode(true))); at.after(big); });
    ok("a printed chat is whole", JSON.stringify(await onPaper()) === "[[],0]", JSON.stringify(await onPaper()));
    await page.evaluate(() => document.getElementById("big").remove());
    await t.go("#/projects");
    ok("and so is another page", JSON.stringify(await onPaper()) === "[[],0]", JSON.stringify(await onPaper()));
    if (browser.browserType().name() === "chromium") {
      const sheets = (await page.pdf({ format: "A4" })).toString("latin1").match(/\/Type\s*\/Page\b/g).length;
      ok("a short page takes one sheet", sheets === 1, String(sheets));
    }
    const ink = (theme) => page.evaluate((theme) => { const root = document.documentElement.dataset, was = root.theme; root.theme = theme; const { color } = getComputedStyle(document.querySelector("#main h1")); root.theme = was; return color; }, theme);
    ok("a dark theme is printed with dark letters", await ink("dark") === await ink("light"), await ink("dark"));
    await page.emulateMedia({ media: null }); await page.setViewportSize(screen); await t.go("#/session/s-open"); await t.says("The energy");
    // The colours of code, on what is behind them.
    for (const colorScheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme });
      const low = await page.evaluate(() => {
        const light = (c) => { const [r, g, b] = c.match(/[\d.]+/g).slice(0, 3).map((v) => v / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
        return [...document.querySelectorAll(".listing pre span, .listing .bar > *")].map((e) => { const [a, b] = [light(getComputedStyle(e).color), light(getComputedStyle(e.closest(".listing")).backgroundColor)].sort((x, y) => y - x); return [(a + 0.05) / (b + 0.05), e.className]; }).filter(([by]) => by < 4.5);
      });
      ok(`code can be read, ${colorScheme}`, !low.length && (await count(".listing pre span")) > 4, low.join(" | "));
    }
    await page.emulateMedia({ colorScheme: "light" });
    // Copying gives the source, whatever was chosen of a formula.
    const copied = await page.evaluate(() => {
      const [from, to] = [document.querySelector(".report h4, .report h3"), document.querySelectorAll(".report p .math")[1]];
      getSelection().setBaseAndExtent(from, 0, to.querySelector(".katex-html .mord").firstChild, 0);
      const data = new DataTransfer();
      to.dispatchEvent(new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData: data }));
      getSelection().removeAllRanges();
      return data.getData("text/plain");
    });
    ok("a copy has the source", copied === "The energy $E_n$\n\uc5ec\uae30\uc11c $\\hat{H}$\ub294 \ud574\ubc00\ud1a0\ub2c8\uc548, $\\psi$", JSON.stringify(copied));
    // The rest is copied as by the browser itself where no formula is: nothing that is folded away.
    const passage = "Take $x_1$:\n\n1. first\n\n```\na\n\n\n\nb\n```\n\n| k | v |\n|--|--|\n| $q$K | 2 |";
    const copies = [], atCopy = Math.floor(Date.now() / 1000);
    for (const [i, text] of [passage, passage.replaceAll("$", "")].entries()) {
      pi.say("assistant", text, { at: atCopy, calls: [{ id: `f${i}`, name: "bash", args: "command: cat a" }] });
      pi.say("tool", "folded", { call: `f${i}`, name: "bash" });
      pi.say("assistant", `After ${i}.`);
      await t.says(`After ${i}.`);
      await t.until("its formulas are drawn", async () => (await count(".math > code")) === 0);
      await page.evaluate(() => { const [from, to] = [...document.querySelectorAll(".entries .report")].slice(-2); getSelection().setBaseAndExtent(from, 0, to, 1); });
      copies.push(await page.evaluate(() => {
        const s = getSelection();
        const was = [s.anchorNode, s.focusNode];
        const data = new DataTransfer();
        s.anchorNode.dispatchEvent(new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData: data }));
        return { text: data.getData("text/plain") || String(s), same: s.anchorNode === was[0] && s.focusNode === was[1] && !document.querySelector(".math > code") };
      }));
    }
    const [drawn, plain] = copies.map((c) => c.text.replace(/(After) \d|\d\d:\d\d/g, "$1"));
    ok("only the formulas of a copy are ours", drawn.replaceAll("$", "") === plain && drawn.includes("$x_1$") && drawn.includes("a\n\n\n\nb") && !drawn.includes("folded") && (await page.evaluate(() => document.querySelector(".entries").textContent.split("folded").length)) === 3 && copies.every((c) => c.same), JSON.stringify(copies));
    // While Pi writes, what is drawn stays the same nodes, where the reader scrolled them to.
    await page.setViewportSize({ width: 360, height: 800 });
    const live = `One $a_1$ and\n\n$$${wide}$$\n\n`;
    // The socket withholds an unfinished ASCII word (it could be part of a key).
    // Finish the word, not the formula, so both transports deliver the same test.
    pi.live = { text: `${live}then $b `, cut: 0 };
    pi.put({ state: "working", turn: 5 });
    await t.until("the closed ones are drawn, the open one is text", async () => (await count(".now .katex")) === 2 && /then \$b$/.test((await t.text(".now")).trim()));
    const box = await page.locator(".now .display").elementHandle();
    await box.evaluate((e) => { e.first = e.firstChild; e.scrollLeft = 120; });
    for (let i = 0; i < 4; i++) { pi.live = { text: `${live}then $b_${i}$ and ${"more ".repeat(i)}`, cut: 0 }; pi.touch(); await t.until(`draw ${i}`, async () => (await t.text(".now")).includes("more ".repeat(i).trim()) && (await count(".now .katex")) === 3); }
    ok("they are not drawn again, and stay where they were scrolled to", await box.evaluate((e) => e.isConnected && e.firstChild === e.first && e.scrollLeft === 120));
    const last = await page.locator(".now annotation").last().textContent();
    ok("one that became another is drawn anew", last === "b_3", last);
    ok("the page does not scroll sideways", await page.evaluate(() => document.documentElement.scrollWidth === innerWidth));
    pi.live = null; pi.put({ state: "idle" });
    // The number of a formula has a place of its own, and what belongs to one stays on its line.
    pi.say("assistant", `$$${"a + ".repeat(12)}b \\tag{1}$$\n\n$$\\begin{align} a &= b \\\\ c &= ${"d + ".repeat(12)}e \\end{align}$$\n\n${"$x_i$\uc785\ub2c8\ub2e4 H$_2$O, ".repeat(12)}`);
    await t.until("they are drawn", async () => (await count(".entries > li:last-child .katex")) === 26);
    const torn = await page.evaluate(() => {
      const last = document.querySelector(".entries > li:last-child");
      const on = [...last.querySelectorAll(".katex-tag")].filter((tag) => [...tag.parentNode.children].some((b) => b !== tag && b.getBoundingClientRect().right > tag.getBoundingClientRect().left + 1));
      return on.length + [...last.querySelectorAll(".near")].filter((e) => e.getBoundingClientRect().height > 40).length;
    });
    ok("no number is on a formula, and no word leaves one", torn === 0 && (await count(".entries > li:last-child .katex-tag")) === 2 && (await count(".entries > li:last-child .near")) === 24, torn);
    ok("only what is too wide scrolls", (await over()).every((tex) => tex.includes("R_{ij}") || tex.includes(" + a + ") || tex.includes("d + d")) , (await over()).join(" | "));
    await page.setViewportSize({ width: 1440, height: 900 });
    ok("and on a wide page only the widest", (await over()).every((tex) => tex.includes("R_{ij}")), (await over()).join(" | "));
    // What cannot be drawn, or would take a browser too long.
    const deep = "\\boxed{".repeat(100) + "x" + "}".repeat(100);
    const bomb = `\\def\\a{${"x".repeat(400)}}${"\\a".repeat(290)}`;
    pi.say("assistant", `Broken $\\frac{$ and $${deep}$ and $$${bomb}$$ and $$\\begin{matrix}${"&".repeat(3900)}\\end{matrix}$$ and $\\text{\\char"202E}$ and $\\href{javascript:alert(1)}{y}$ $\\includegraphics{https://example.invalid/x.png}$ end`);
    await t.says("end", "a page with those is there");
    await t.until("those are shown as they were written", async () => (await page.locator(".entries > li:last-child .math > code").allInnerTexts()).map((s) => s.slice(0, 8)).join() === "$\\frac{$,$\\boxed{,$$\\def\\a,$$\\begin,$\\text{\\");
    ok("a formula opens nothing", (await count(".math a, .math img")) === 0);
    // The first formulas of a page come above what is read, which does not move for them.
    const [, other] = t.pis;
    for (let i = 0; i < 20; i++) other.say("assistant", `Early ${i} with $\\frac{a}{b}$ and\n\n$$\\sum_{i=1}^n \\frac{x_i}{y_i}$$`);
    for (let i = 0; i < 60; i++) other.say("assistant", `Later ${i}`);
    const above = await Tab.open(browser, f.base, home.code());
    await above.go("#/session/s-other");
    await above.says("Later 59");
    ok("nothing of them is there yet", (await above.page.locator(".math").count()) === 0);
    const mark = above.page.locator('.entries li:has-text("Later 12")');
    const place = async () => (await mark.boundingBox()).y;
    // Measured in the same turn as the scroll, which brings the page before.
    const at = await above.page.evaluate(() => { scrollTo(0, 0); return [...document.querySelectorAll(".entries li")].find((e) => e.textContent.includes("Later 12")).getBoundingClientRect().y; });
    await above.until("they are drawn", async () => (await above.page.locator(".katex").count()) > 20);
    ok("what is read stays in its place", Math.abs((await place()) - at) < 1.5, `${await place()} ${at}`);
    // There is room for so many. The ones where the reader is have it.
    for (let i = 0; i < 3; i++) other.say("assistant", `Many ${i}\n\n${Array.from({ length: 150 }, (_, n) => `$$x_{${n}} = \\sum_{i<j} \\left[\\frac{A_{ij}}{R_{ij}^{12}} - \\frac{B_{ij}}{R_{ij}^6} + \\frac{q_i q_j}{R_{ij}}\\right] + \\sqrt{${n}}$$`).join("\n")}`);
    const many = await Tab.open(browser, f.base, home.code());
    await many.go("#/session/s-other");
    await many.says("Many 2");
    const state = () => many.page.evaluate(() => { const all = [...document.querySelectorAll(".math.display")].slice(-450).map((m) => Boolean(m.querySelector(".katex"))); return { first: all[0], last: all.at(-1), some: all.includes(false), elements: document.querySelectorAll(".math *").length }; });
    await many.until("the last is drawn, and others are not", async () => { const s = await state(); return s.last && s.some && s.elements > 50_000; });
    await sleep(500);
    const end = await state();
    ok("the first gives way to the last", !end.first && end.last && end.elements < 150_000, JSON.stringify(end));
    await many.page.evaluate(() => [...document.querySelectorAll(".entries > li")].find((e) => e.innerText.includes("Many 0")).scrollIntoView());
    await many.until("and back where the reader goes", async () => { const s = await state(); return s.first && !s.last && s.elements < 150_000; });
    // Without the files the source is what there is.
    const bare = await Tab.open(browser, f.base, home.code());
    bare.quiet = true;
    let down = true;
    await bare.page.route(/\/katex\/katex\.min\.js/, (route) => (down ? route.abort() : route.continue()));
    await bare.go("#/session/s-open");
    await bare.says("$\\hat{H}$", "the source is there where nothing can draw it");
    ok("and only that", (await bare.page.locator(".katex").count()) === 0 && (await bare.page.locator(".math > code").count()) > all);
    // They are asked for again later, and the browser has to go for them.
    down = false;
    await bare.page.evaluate(() => { const now = performance.now.bind(performance); performance.now = () => now() + 31_000; });
    pi.say("assistant", "It is back");
    await bare.until("they are drawn once the files come", async () => (await bare.page.locator(".katex").count()) >= all);
    return [home, f];
  },

  /// The server goes and comes back while somebody writes.
  async gone(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const box = page.locator(".write textarea");
    await box.click();
    await page.keyboard.type("half a thought");
    t.quiet = true;
    // Only the way to it is gone for a moment, with something else in focus.
    const lost = async () => (await t.main()).includes("No connection for");
    await t.go("#/");
    await page.waitForSelector("a.session");
    const row = await page.locator(".row.session").first().elementHandle();
    await row.focus();
    f.cut(true);
    await t.until("a lost connection is told", lost, 20_000);
    // Its seconds change all the time, and an alert would be read out each time.
    ok("the seconds without a connection are not read out", await page.locator("#main").getByText("No connection for").evaluate((e) => !e.closest("[role=alert], [role=status], [aria-live]")));
    ok("that it is lost is said once", (await page.locator("#said").textContent()).startsWith("Connection lost"));
    ok("the focus stays", await row.evaluate((e) => e === document.activeElement));
    f.cut(false);
    await t.until("and when it is back", async () => !(await lost()), 40_000);
    ok("the focus stays then too", await row.evaluate((e) => e === document.activeElement));
    await t.go("#/session/s-open");
    await t.until("the text is there", async () => (await box.inputValue()) === "half a thought");
    // Tailscale answers 502 for a server that is away, and that is a lost connection as well.
    const proxy = (r) => r.fulfill({ status: 502, contentType: "text/plain", body: "" });
    await page.route("**/api/v1/**", proxy);
    f.cut(true); f.cut(false);
    await t.until("a 502 from a proxy is a lost connection", lost, 20_000);
    ok("told once", !(await t.main()).includes("502"));
    await page.unroute("**/api/v1/**", proxy);
    await t.until("and it comes back by itself", async () => !(await lost()), 40_000);
    await box.click();
    const el = await box.elementHandle();
    await home.down();
    await t.until("a lost server is told", async () => (await t.text()).includes("Connection lost") && (await t.main()).includes("No connection for"), 20_000);
    ok("what was there stays", (await t.main()).includes("Which file is it?"));
    ok("the same field, with the focus", await el.evaluate((e) => e === document.activeElement && e.value === "half a thought"));
    await t.look("server-gone");
    await page.keyboard.press("Enter");
    await t.says("Not known whether it arrived");
    await t.go("#/"); await t.look("server-gone-overview"); await t.go("#/session/s-open");
    const code = await home.up();
    await t.until("it is live again, or asks for a login", async () => /\bLive\b/.test(await t.text()) || (await t.text()).includes("Login code"), 40_000);
    if ((await t.text()).includes("Login code")) { await t.login(code); await t.go("#/session/s-open"); }
    await t.until("the text is still there", async () => (await t.main()).includes("half a thought"));
    ok("and was not sent by itself", !pi.got.length);
    await page.click(`button:text-is("Send again")`);
    await t.says("Pi has it.");
    ok("once", pi.got.length === 1 && pi.got[0].text === "half a thought", JSON.stringify(pi.got));
    return [home, f];
  },

  async keyGuide(browser) {
    const { home, f, t, project } = await talking(browser);
    const { page } = t;
    const key = (key, code, isComposing = false) => page.evaluate(init => document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })), { key, code, isComposing });
    const field = page.locator('.write textarea');
    await field.fill('입력 보존');
    await key('ㅎ', 'KeyG'); await key('ㅔ', 'KeyP');
    ok('Korean input never switches pages', page.url().endsWith('/s-open'));
    await field.blur();
    await key('ㅎ', 'KeyG', true); await key('ㅔ', 'KeyP', true);
    ok('composition cannot switch pages', page.url().endsWith('/s-open'));
    await page.setViewportSize({ width: 320, height: 720 });
    await openSettings(page);
    const entry = page.locator('#desk').getByRole('button', { name: 'Keys', exact: true });
    ok('external keyboard help can be reached on a phone', await entry.isVisible());
    await entry.click({ timeout: 3000 });
    const keys = page.locator('#keys');
    ok('key guide explains prompt shortcuts', /Alt.*1.*9/.test(await keys.innerText()));
    ok('key guide fits 320px and opens at the beginning', await keys.evaluate(el => el.scrollWidth <= el.clientWidth && el.scrollTop === 0));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'keys-phone.png') });
    const draw = async (sheet, by) => {
      const { x, y } = await sheet.locator('.desk-title h2').boundingBox();
      await page.mouse.move(x + 20, y + 10); await page.mouse.down(); await page.mouse.move(x + 20, y + 10 + by / 2); await page.mouse.move(x + 20, y + 10 + by); await page.mouse.up();
    };
    await draw(keys, 20);
    await t.until('a sheet that is hardly drawn goes back to its place', () => keys.evaluate(el => el.open && Math.abs(el.getBoundingClientRect().bottom - innerHeight) < 1));
    await draw(keys, 200);
    await t.until('help drawn down closes and returns to the button of the drawer that led there', async () => !await keys.isVisible() && await page.locator('.switcher').evaluate(el => el === document.activeElement));
    // With motion it goes down with all that it held, and blocks nothing meanwhile.
    await page.emulateMedia({ reducedMotion: 'no-preference' }); await openSettings(page); await sleep(400);
    ok('a sheet that closes goes down in sight', await page.locator('#desk').evaluate(async (el) => {
      const at = el.getBoundingClientRect(), held = el.childElementCount; el.querySelector('.sheet-close').click();
      const going = el.getAnimations(); // looked at halfway, however slow this machine is
      for (const a of going) { a.pause(); a.currentTime = 80; }
      const now = el.getBoundingClientRect(), blocked = el.contains(document.elementFromPoint(innerWidth / 2, innerHeight - 8));
      for (const a of going) a.play();
      return !el.open && el.childElementCount === held && Math.abs(now.height - at.height) < 1 && now.width === at.width && now.top > at.top && now.top < innerHeight && !blocked;
    }));
    await t.until('and is gone then', () => page.locator('#desk').evaluate(el => !el.childElementCount && !el.getClientRects().length));
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await openSettings(page);
    ok('all settings fit a phone, each choice at one right edge and large enough to touch', await page.locator('#desk').evaluate(el => new Set([...el.querySelectorAll('select')].map(s => Math.round(s.getBoundingClientRect().right))).size === 1
      && [...el.querySelectorAll('.settings-list > :is(label, button, div)')].every(row => row.offsetHeight >= 44) && el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().bottom <= innerHeight + 1));
    const density = page.locator('#desk [data-pref=density]');
    await density.selectOption('compact');
    ok('interface spacing is saved independently', await page.evaluate(() => document.documentElement.dataset.density === 'compact' && JSON.parse(localStorage.getItem('oms-appearance')).density === 'compact'));
    await density.selectOption('normal');
    ok('language control is named for language, not navigation', await page.locator('#desk').getByLabel(/^Language/).count() === 1);
    await page.evaluate(() => localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' })));
    await page.locator('#desk [data-pref=font]').selectOption('mono');
    ok('font change keeps another tab’s language choice', await page.evaluate(() => {
      const prefs = JSON.parse(localStorage.getItem('oms-appearance'));
      return prefs.lang === 'ko' && prefs.font === 'mono' && document.documentElement.lang === 'en';
    }));
    await page.locator('#desk [data-pref=font]').selectOption('default');
    await page.evaluate(() => localStorage.removeItem('oms-appearance'));
    await page.keyboard.press('Escape');
    await t.until('closing the settings returns to the button of the drawer that led there', () => page.locator('.switcher').evaluate(el => el === document.activeElement));
    const sheet = page.locator('#desk'), notes = sheet.getByRole('textbox', { name: 'Project notes' });
    await page.keyboard.press('Control+/'); await sheet.locator('[data-tool="Project notes"]').click(); await notes.fill('Not saved');
    page.once('dialog', d => d.dismiss()); await draw(sheet, 200);
    ok('a sheet with words that are not saved asks before it goes', await notes.inputValue() === 'Not saved');
    page.once('dialog', d => d.accept()); await draw(sheet, 200);
    await t.until('and goes once it may', async () => !await sheet.isVisible());
    await page.keyboard.press('Control+k');
    const quick = page.locator('#quick[open]'), cancel = quick.getByRole('button', { name: 'Cancel' });
    ok('search takes the whole phone and its way out is a word', (await cancel.boundingBox()).width > 50 && await quick.evaluate(el => { const r = el.getBoundingClientRect(); return r.top === 0 && r.left === 0 && r.right === innerWidth && r.bottom === innerHeight; }));
    await cancel.click(); await t.until('Cancel closes the search', async () => !await quick.count());
    await key('ㅎ', 'KeyG'); await key('ㅔ', 'KeyP');
    ok('Korean g p opens projects', page.url().endsWith('#/projects'));
    const id = (await t.api(`/projects/${project}/runs`)).runs[0].id;
    await t.go(`#/run/${id}`); await page.keyboard.press('?');
    ok('worker key guide distinguishes sending from a line break', /worker/i.test(await keys.locator('h3').first().innerText()) && (await keys.locator('kbd').first().innerText()).includes('Ctrl/⌘ Enter'));
    await page.goBack();
    await t.until('back closes the guide for the previous page', async () => !await keys.isVisible());
    await t.go(`#/run/${id}`);
    const up = page.locator('.head .back');
    for (const [name, end] of [['shop', `#/project/${project}`], ['Projects', '#/projects']]) {
      await t.until(`a phone names the page above this one: ${name}`, async () => await up.innerText() === name);
      await up.click(); await t.until(`and leads to ${end}`, async () => page.url().endsWith(end));
    }
    await t.until('the pages of the tab bar have none above them', async () => !await up.count() && await page.locator('.head .brand').isVisible());
    return [home, f];
  },

  async navigation(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const toggle = page.locator(".side-toggle");
    const split = page.locator(".side-resize");
    const width = () => page.locator("#side-nav").evaluate((e) => e.offsetWidth);
    const draft = page.locator(".write textarea");
    await draft.press("Control+,");
    await page.locator("#desk .settings-sheet").waitFor();
    await page.keyboard.press("Escape");
    ok("the settings open by key and give the focus back", !await page.locator("#desk[open]").count() && await draft.evaluate((el) => el === document.activeElement));
    await draft.fill("내용을 유지합니다");
    const start = await width();
    await split.press("Home");
    ok("narrow navigation", await width() === 200);
    await split.press("ArrowRight");
    ok("keyboard step", await width() === 216);
    const drag = async (by) => {
      const { x, y } = await split.boundingBox();
      await page.mouse.move(x + 5, y + 100);
      await page.mouse.down();
      await page.mouse.move(x + 5 + by, y + 100, { steps: 4 });
    };
    await drag(90); await page.keyboard.press("Escape"); await page.mouse.up();
    ok("Escape cancels drag", await width() === 216);
    await drag(110); await page.mouse.up();
    ok("drag widens navigation", await width() === 326);
    await toggle.click();
    ok("rail leaves navigation accessible", await width() <= 64 && await page.locator(".links a").first().isVisible() && !await split.isVisible());
    await toggle.press("Enter");
    ok("restores size and preserves draft", await width() === 326 && await draft.inputValue() === "내용을 유지합니다" && pi.got.length === 0);
    await split.press("End");
    await page.setViewportSize({ width: 1010, height: 768 });
    await t.until("clamped to available space", async () => await width() === 323);
    await page.setViewportSize({ width: 390, height: 844 });
    await t.until("mobile switcher replaces desktop toggle", async () => !await toggle.isVisible() && await page.locator(".switcher").isVisible());
    await page.setViewportSize({ width: 1440, height: 900 });
    await t.until("restores preferred width", async () => await width() === 400);
    await page.reload();
    await t.until("reloaded width", async () => await split.isVisible() && await width() === 400);
    await split.dblclick();
    ok("double click resets navigation", await width() === start);
    await t.go(`#/session/${t.pis[1].row.id}`);
    await page.locator(".talk .down").waitFor();
    await page.keyboard.press("Control+k");
    await page.locator('#quick [data-scope="recent"]').click();
    await t.until("recent lists the previous conversation first", async () => (await page.locator('#quick [aria-selected="true"]').innerText()).includes("fix the greeting"));
    await page.keyboard.press("Escape");
    await page.locator(".talk h1").focus();
    await page.keyboard.press("g"); await page.keyboard.press("b");
    await t.until("g b returns to the previous open session", async () => page.url().endsWith("#/session/s-open"));
    await t.go("#/projects");
    for (const width of [320, 390, 900]) {
      await page.setViewportSize({ width, height: 740 });
      await t.until(`navigation fills ${width}px`, () => page.locator("nav.links a").evaluateAll((links) => links.length === 4 && links.every((a) => Math.abs(a.offsetWidth - links[0].offsetWidth) <= 1) && ((bar) => bar.left <= 12 && innerWidth - bar.right <= 12)(links[0].parentElement.getBoundingClientRect())));
      if (width === 390 && opt.out) await page.screenshot({ path: join(opt.out, "mobile-tabs.png") });
    }
    ok("no terminal code loaded", !f.told.some(([, path]) => path.includes("/xterm/") || path === "/terminal.js"));
    return [home, f];
  },

  async sidebarGroups(browser) {
    const { home, f, t, project, pis } = await talking(browser, { together: true });
    const { page } = t;
    let inactive = false;
    await page.evaluate(() => localStorage.setItem('oms-side', JSON.stringify({ width: 200 })));
    await t.go('#/');
    await wordsUnderMouse(t, 'quick switch', page.locator('button.quick-open'), ['--dim', '--accent', '--good', '--bad', '--warn']);
    await page.route('**/api/v1/overview', async route => {
      const response = await route.fetch(), json = await response.json();
      const bare = { ...json.projects[0], waiting: 0, pinned: false, now: { ...json.projects[0].now, counts: { running: 0, waiting: 0 }, sessions: [] } };
      json.projects.push({ ...bare, id: 'decision', waiting: 1, name: 'Decision', root: '/work/decision' },
        { ...bare, id: 'release', name: 'Release', idle_temporary: true, root: '/work/release' }, { ...bare, id: 'archive', name: 'Other', root: '/work/other' });
      if (inactive) json.projects = json.projects.map(p => ({ ...p, waiting: 0, now: bare.now }));
      await route.fulfill({ response, json });
    });
    let mixed = true, raised = false;
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json();
      if (inactive) json.sessions = [];
      else if (mixed) Object.assign(json.sessions.find(s => s.id === 's-other'), { project_id: 'release', directory: '/work/release' });
      else json.sessions = Array.from({ length: 7 }, (_, i) => ({ ...json.sessions[0], id: `s-idle-${i}`, pid: i === 0 ? 3817200 : 7200 + i, boot: `aaabcde${i}`,
        name: 'Design review', state: i === 0 ? 'asking' : i === 5 && raised ? 'working' : 'idle', last: null }));
      await route.fulfill({ response, json });
    });
    await page.evaluate(() => localStorage.setItem('oms-side', JSON.stringify({ width: 232 })));
    await page.reload();
    const filterAt = () => page.locator('#switcher .projs-filter').evaluate((e) => e.getBoundingClientRect().left), alone = page.locator('#switcher').getByRole('button', { name: 'Current only' });
    await t.until('the active projects can be shown alone', () => page.locator('#switcher .projs-filter').isVisible());
    const filterWas = await filterAt();
    await t.go(`#/project/${project}`);
    await t.until('and the current one', () => alone.isVisible());
    ok('whose button does not move the one beside it', await filterAt() === filterWas, `${filterWas} ${await filterAt()}`);
    const held = () => page.evaluate(() => document.activeElement.textContent.trim());
    for (const name of ['Active', 'Collapse all']) {
      mixed = false; await page.reload(); await page.locator('#switcher .projs-filter').waitFor(); ok('the other project has no session', !await alone.count());
      await page.locator('#switcher .projs-head').getByRole('button', { name }).focus();
      mixed = true; pis[0].put({ state: name === 'Active' ? 'working' : 'idle' }); await t.until('it has one again', () => alone.isVisible());
      ok(`the focus stays on ${name}`, await held() === name, await held());
    }
    await page.evaluate(() => localStorage.setItem('oms-side', JSON.stringify({ width: 200 })));
    await t.go('#/');
    const panes = pis.map(({ row }, i) => ({ id: row.id, boot: row.boot, project: i ? 'release' : project }));
    await page.evaluate(panes => sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: 's-other' }])), panes);
    await page.reload();
    const nav = page.locator('#switcher');
    await t.until('live group and projects', async () => await nav.locator('.split-group .proj-session').count() === 2 && await nav.locator('.proj-link').count() === 4);
    await nav.locator('.projs-filter').click();
    ok('both project links stay active without empty toggles or duplicate rows', await nav.evaluate((el, project) => {
      const links = [...el.querySelectorAll('a.proj-link')].filter(a => !a.closest('details')).map(a => a.hash);
      return links.length === 3 && links.includes(`#/project/${project}`) && links.includes('#/project/release') && !el.querySelector('.proj-toggle') && el.querySelectorAll('.proj-session').length === 2;
    }, project));
    inactive = true;
    await page.evaluate(async () => { const { refresh } = await import('/api.js'); refresh('/overview'); refresh('/sessions'); });
    await t.until('filter can be cleared when activity ends', async () => await nav.locator('.proj-link').count() === 4 && await nav.getByText('Active 0 · All shown').isVisible());
    await nav.locator('.projs-filter').click();
    inactive = false;
    teamChats(pis, f);
    const local = pis.slice(2).map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate(groups => sessionStorage.setItem('oms-split-layout', JSON.stringify(groups.map(panes => ({ panes, active: panes[0].id })))), [panes, local]);
    await page.reload();
    await t.until('mixed and local groups share one project', async () => await nav.locator('.split-group .proj-session').count() === 6);
    await nav.locator('.proj-toggle').click();
    ok('collapsed count excludes the already visible mixed group', (await nav.locator('.proj-status').innerText()).trim() === '4');
    const told = async (lang) => { await page.evaluate((lang) => localStorage.setItem('oms-appearance', JSON.stringify({ ...JSON.parse(localStorage.getItem('oms-appearance') || '{}'), lang })), lang); await page.reload(); await nav.locator('.proj-status').waitFor(); return nav.locator('.proj-status').evaluate((e) => `${e.title}|${e.ariaLabel}`); };
    const korean = await told('ko'); await told('en');
    ok('and says in the language of the page what goes on there', /[가-힣]/.test(korean) && !/[a-z]/i.test(korean), korean);
    await nav.locator('.proj-toggle').click();
    mixed = false;
    await page.evaluate(() => sessionStorage.removeItem('oms-split-layout')); await page.reload();
    await nav.locator('.proj-sessions-more summary').click();
    const link = nav.locator('[href="#/session/s-idle-5"]'), menu = nav.locator('[href="#/session/s-idle-5"] + .session-more');
    const change = async active => {
      raised = active;
      await page.evaluate(async () => (await import('/api.js')).refresh('/sessions'));
      await t.until('row moved', async () => await link.getAttribute('data-state') === (active ? 'working' : 'idle'));
    };
    const asking = nav.locator('a[href="#/session/s-idle-0"]');
    await asking.hover();
    ok('narrow sidebar keeps the whole PID alongside asking status', await asking.locator('.proj-session-meta').evaluate(el => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth));
    ok('same titles keep distinct actions', (await menu.getAttribute('aria-label')).includes('PID 7205') && await link.locator('.proj-session-meta').innerText() === 'PID 7205');
    await menu.focus();
    for (const active of [true, false]) {
      await change(active);
      ok('same menu stays focused across More', await menu.evaluate(el => el === document.activeElement && el.offsetWidth > 0));
    }
    await menu.click(); await change(true);
    ok('actions follow the same session', await page.locator('#desk .session-options').isVisible());
    await page.keyboard.press('Escape');
    await t.until('closing actions returns to the new button', async () => menu.evaluate(el => el === document.activeElement && el.getAttribute('aria-expanded') === 'false'));
    await change(false);
    await page.setViewportSize({ width: 390, height: 740 });
    await page.locator('button.switcher').click();
    for (const pin of [true, false]) {
      await menu.click();
      ok('menu identifies the chosen chat', (await page.locator('#desk .session-identity').innerText()).startsWith('PID 7205'));
      await page.locator('#desk').getByText(pin ? 'Pin session' : 'Unpin session', { exact: true }).click();
      await t.until('pinning keeps drawer and focus across More', async () => page.url().endsWith('#/') && await nav.isVisible() && await menu.evaluate(el => el === document.activeElement) && (await link.innerText()).includes('★') === pin);
    }
    await page.keyboard.press('Escape');
    await t.go(`#/project/${project}`);
    await t.until('namesakes identified on project', async () => (await page.locator('.row.session .meta').allTextContents()).filter(text => text.includes('PID 7205')).length === 1);
    return [home, f];
  },

  async reveal(browser) {
    const { home, f, t, pi } = await talking(browser, { touch: true });
    const { page } = t;
    let move = false;
    const colors = () => page.evaluate(() => ['#side-nav', '#switcher .projs-head', '#side-nav a[aria-current="page"]'].map(selector => {
      const style = getComputedStyle(document.querySelector(selector));
      return `${style.backgroundColor}/${style.color}`;
    }).join());
    await page.emulateMedia({ reducedMotion: 'reduce' });
    const url = page.url();
    await page.locator('#side-nav .links a[href="#/"]').click();
    await page.locator('#side-nav .links [aria-current="page"]').waitFor();
    const homeColors = await colors();
    await page.locator('#switcher .proj-link').first().click();
    await page.locator('#switcher .proj-link[aria-current="page"]').waitFor();
    ok('the selected project uses the overview sidebar palette', homeColors === await colors());
    await page.goto(url); await t.says('Which file is it?');
    await page.locator('#switcher .proj-session[aria-current]').waitFor({ timeout: 4000 });
    ok('the selected conversation uses the overview sidebar palette', homeColors === await colors());
    const parent = page.locator('#switcher .here .proj-link');
    await page.mouse.move(900, 420);
    ok('only the selected chat has a filled row', await parent.evaluate(el => getComputedStyle(el).backgroundColor === 'rgba(0, 0, 0, 0)'));
    const fill = await page.locator('#switcher .proj-session[aria-current]').evaluate(el => getComputedStyle(el).backgroundColor);
    await page.locator('#switcher .here .proj-toggle').click();
    ok('a collapsed project inherits its selected session color', await parent.evaluate(el => getComputedStyle(el).backgroundColor) === fill);
    await page.locator('#switcher .here .proj-toggle').click();
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.evaluate(() => localStorage.setItem('oms-side', JSON.stringify({ width: 200 })));
    await page.route('**/api/v1/overview', async route => {
      const response = await route.fetch(), json = await response.json();
      json.inbox_total = 1024;
      await route.fulfill({ response, json });
    });
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json();
      const base = json.sessions.find(s => s.id === pi.row.id);
      for (let i = 0; i < 14; i++) json.sessions.push({ ...base, id: `s-above-${i}`, pid: 4800 + i,
        state: move && i === 2 ? 'asking' : 'working', name: `Review ${i}` });
      await route.fulfill({ response, json });
    });
    const nav = page.locator('#switcher'), current = nav.locator('.proj-session[aria-current]');
    const visible = () => current.evaluate(el => {
      const rect = el.getBoundingClientRect(), bounds = el.closest('#switcher').getBoundingClientRect();
      return rect.top >= bounds.top && rect.bottom <= bounds.bottom + 1 && el.contains(document.elementFromPoint(rect.left + 12, rect.top + 3));
    });
    for (const width of [1260, 390, 320]) {
      await page.setViewportSize({ width, height: 490 });
      await page.reload(); await t.says('Which file is it?');
      const phone = width < 1000;
      if (phone) await page.locator('button.switcher').click();
      await current.waitFor();
      await t.until(`current session is visible with a long list at ${width}`, visible);
      const links = page.locator(phone ? '#switcher .pages a' : '#side-nav .links a');
      ok(`all destinations fit at ${width}`, await links.evaluateAll((rows, n) => rows.length === n && rows.every(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().top >= 0), 4));
      if (opt.out) await page.screenshot({ path: join(opt.out, `sidebar-${width}.png`) });
      await nav.evaluate(el => { el.scrollTop = 0; });
      if (phone) {
        await page.keyboard.press('Escape'); await page.locator('button.switcher').click();
        await t.until('drawer reveals the selection again on open', visible);
        ok('focused search is not hidden', await nav.locator('.quick-open').evaluate(el => el.getBoundingClientRect().top >= 0 && el === document.activeElement));
      } else {
        const menu = nav.locator('[href="#/session/s-above-2"] + .session-more');
        await menu.focus(); move = true;
        await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
        await t.until('session moves up on a question', async () => await nav.locator('.proj-session').first().getAttribute('href') === '#/session/s-above-2');
        ok('reordering keeps focus on the same menu and does not return to current', await menu.evaluate(el => el === document.activeElement) && !await visible());
      }
      const project = nav.locator('.here > .proj-link');
      await project.focus();
      for (const [down, up] of [['j', 'k'], ['ArrowDown', 'ArrowUp']]) {
        await page.keyboard.press(down);
        ok(`${down} stays in the project list at ${width}`, await nav.locator('.here .proj-session:focus').count() === 1);
        await page.keyboard.press(up);
        ok(`${up} returns to project at ${width}`, await project.evaluate(el => el === document.activeElement));
      }
      await page.keyboard.press('ArrowLeft');
      await t.until('left folds without navigating', async () => await nav.locator('.here.is-collapsed > .proj-link:focus').count() === 1);
      await page.keyboard.press('ArrowRight');
      await t.until('right restores sessions without opening one', async () => await current.count() === 1 && await project.evaluate(el => el === document.activeElement));
      await project.dispatchEvent('keydown', { key: 'ㅓ', code: 'KeyJ', isComposing: true });
      ok('IME composition does not change sidebar focus', await project.evaluate(el => el === document.activeElement));
      await project.dispatchEvent('keydown', { key: 'ㅓ', code: 'KeyJ' });
      ok('Korean layout J stays in the sidebar', await nav.locator('.here .proj-session:focus').count() === 1);
    }
    await page.keyboard.press('Escape');
    await page.setViewportSize({ width: 1260, height: 620 });
    await page.unroute('**/api/v1/sessions');
    await page.route('**/api/v1/sessions', async route => {
      const response = await route.fetch(), json = await response.json();
      const selected = json.sessions.find(s => s.id === pi.row.id);
      selected.project_id = null;
      selected.state = 'idle';
      for (let i = 0; i < 14; i++) json.sessions.push({ ...selected, id: `s-out-${i}`, pid: 5000 + i, state: 'working', name: `Outside ${i}` });
      await route.fulfill({ response, json });
    });
    await page.reload(); await t.says('Which file is it?');
    const outside = nav.locator('[data-key=unassigned-sessions]');
    await outside.locator('.proj-session[aria-current]').focus({ timeout: 4000 });
    await page.keyboard.press('ArrowDown');
    ok('the last unassigned row leads to search', await outside.locator('button.proj-sessions-all:focus').count() === 1);
    await page.keyboard.press('ArrowUp');
    ok('up returns to the retained current row', await current.evaluate(el => el === document.activeElement));
    await page.keyboard.press('g'); await page.keyboard.press('j');
    await t.until('g j still opens Jobs from a sidebar session', async () => page.url().endsWith('#/jobs'));
    ok('no messages', !pi.got.length);
    return [home, f];
  },

  async rail(browser) {
    const { home, f, t, pi } = await talking(browser, { touch: true });
    const { page } = t;
    for (let i = 1; i <= 21; i++) {
      pi.say("user", `Topic ${i}: ${i === 20 ? "긴 질문입니다. ".repeat(30) + "마지막 검색어" : "Which file changed?"}`);
      pi.say("assistant", "Review the changes.\n\n".repeat(6));
    }
    const marks = page.locator(".turn-mark");
    const active = page.locator(".turn-mark[aria-current]");
    await page.locator('.turn-mark[aria-current][aria-label*="Topic 21:"]').waitFor();
    ok("one Tab stop even in a long conversation", await marks.evaluateAll((all) => all.length > 20 && all.filter((b) => b.tabIndex === 0).length === 1));
    await active.focus();
    await page.keyboard.press("ArrowUp");
    const peek = page.locator(".turn-peek");
    ok("keyboard preview, not a jump", (await peek.textContent()).includes("긴 질문") && (await active.getAttribute("aria-label")).includes("Topic 21:"));
    ok("only the focused preview is tabbable", await marks.evaluateAll((all) => all.filter((b) => b.tabIndex === 0).length === 1 && document.activeElement.tabIndex === 0));
    if (opt.out) await page.screenshot({ path: join(opt.out, "question-preview.png") });
    await page.keyboard.press("Home");
    ok("Home reveals the first mark, not page top", await marks.first().evaluate((b) => b === document.activeElement && b.parentNode.scrollTop === 0 && scrollY > 0));
    await page.keyboard.press("End");
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Enter");
    await t.until("Enter jumps to previewed question", async () => (await active.getAttribute("aria-label")).includes("Topic 20:"));
    await page.setViewportSize({ width: 820, height: 704 });
    // WebKit says "mouse" in the click that follows a finger.
    const finger = (click) => active.evaluate((el, click) => { el.dispatchEvent(new PointerEvent("pointerdown", { pointerType: "touch", bubbles: true })); el.dispatchEvent(new PointerEvent("click", { pointerType: click, bubbles: true })); }, click);
    const list = page.locator("#desk[open] .question-list");
    await finger("mouse");
    await t.until("a finger opens the questions in Safari too", async () => await list.count() === 1);
    await page.keyboard.press("Escape"); await t.until("closed again", async () => !await list.count());
    await active.tap();
    await list.waitFor({ timeout: 3000 });
    await page.keyboard.press("Escape"); await t.until("closed after a tap", async () => !await list.count());
    await page.setViewportSize({ width: 390, height: 704 });
    ok("a phone has its words where the marks would be", !await page.locator(".turn-rail").isVisible() && await page.evaluate(() => getComputedStyle(document.querySelector(".talk [data-slot=talk]")).paddingLeft === "0px"));
    const fromTitle = async () => { await page.locator(".talk .title .down").tap(); await page.locator(".about [data-key=jobs]").tap(); await list.waitFor({ timeout: 3000 }); };
    await fromTitle();
    if (opt.out) await page.screenshot({ path: join(opt.out, "questions-touch.png") });
    const filter = page.getByRole("searchbox", { name: "Search loaded questions" });
    await filter.fill("missing-question");
    ok("filter explains no matches", await page.getByText("No matching questions").isVisible());
    await filter.fill("topic 12:");
    ok("question filter ignores case", await list.locator("button:visible").count() === 1);
    await list.getByText("Topic 12:", { exact: false }).tap();
    await t.until("touch chooses by question text", async () => !await list.count() && (await active.getAttribute("aria-label")).includes("Topic 12:"));
    await page.setViewportSize({ width: 800, height: 740 });
    const off = await page.locator(".model-pick").evaluate((el) => { const mid = (e) => { const r = e.getBoundingClientRect(); return (r.top + r.bottom) / 2; }; return el.querySelector(".model-effort") ? "has an effort" : Math.abs(mid(el) - mid(el.querySelector(".model-name"))); });
    ok("a model without an effort stands in the middle of its button", off < 1, off);
    ok("the keyboard reaches the actions of an older message", await page.locator(".entries > li .message-action").first().evaluate((el) => { el.focus(); return document.activeElement === el && el.closest("li").matches(":not(:nth-last-child(-n+2))") && el.getBoundingClientRect().width > 20; }));
    await page.setViewportSize({ width: 1080, height: 740 });
    await page.locator('.talk .top button[data-tab="agents"]').click();
    await page.locator(".console").waitFor();
    ok("rail clears messages beside an open panel", await page.evaluate(() => document.querySelector(".entries").getBoundingClientRect().left - document.querySelector(".turn-rail").getBoundingClientRect().right >= 6));
    await page.getByRole("button", { name: "About this conversation" }).click();
    await page.getByRole("button", { name: "Jump to question", exact: true }).click();
    const reading = await page.evaluate(() => scrollY);
    await filter.fill("Topic 21:");
    await filter.dispatchEvent("keydown", { key: "Enter", isComposing: true });
    ok("composing a question query does not jump", await filter.isVisible());
    await filter.press("ArrowDown");
    ok("arrow navigation skips hidden questions", await list.locator("button:focus").count() === 1);
    await page.keyboard.press("Enter");
    await t.until("keyboard jumps from the question list", async () => (await active.getAttribute("aria-label")).includes("Topic 21:"));
    await page.getByRole("button", { name: "Back to reading" }).click();
    await t.until("return to the same reading offset", () => page.evaluate((before) => Math.abs(scrollY - before) < 3, reading));
    await page.locator('.turn-mark[aria-label*="Topic 21:"]').click();
    await active.focus();
    await page.keyboard.press("ArrowUp");
    pi.say("user", "A new question arrived while browsing");
    await page.locator('.turn-mark[aria-label*="arrived while browsing"]').waitFor();
    ok("incoming questions keep the focused preview", await page.evaluate(() => document.activeElement.getAttribute("aria-label")?.includes("Topic 20:") && document.activeElement.tabIndex === 0));
    await page.keyboard.press("Tab");
    ok("Tab leaves the entire rail after a live update", await page.evaluate(() => !document.activeElement.closest(".turn-rail") && document.querySelector('.turn-mark[aria-current]').tabIndex === 0));
    await page.evaluate(() => localStorage.setItem("oms-appearance", JSON.stringify({ lang: "ko" })));
    await page.emulateMedia({ colorScheme: "dark" });
    await page.setViewportSize({ width: 360, height: 720 });
    await page.reload();
    await active.waitFor({ state: "attached" });
    await fromTitle();
    const korean = page.getByRole("searchbox", { name: "불러온 질문 검색" });
    await korean.waitFor({ timeout: 3000 });
    ok("Korean search and list fit on a narrow screen", await page.locator("#desk").evaluate((el) => el.scrollWidth <= el.clientWidth && el.querySelector(".desk-title").getBoundingClientRect().top > 0));
    if (opt.out) await page.screenshot({ path: join(opt.out, "questions-ko-dark.png") });
    await korean.fill("긴 질문");
    ok("Korean text matches the prompt", await list.locator("button:visible").count() === 1);
    await korean.fill("마지막 검색어");
    ok("question preview shows a match past the first 180 characters", await list.locator("button:visible mark").innerText() === "마지막 검색어");
    if (opt.out) await page.screenshot({ path: join(opt.out, "question-match.png") });
    await korean.press("Enter");
    await t.until("Enter takes the first match", async () => !await list.count() && (await active.getAttribute("aria-label")).includes("Topic 20:"));
    return [home, f];
  },

  /// Exercise the real receipt path without starting tmux.
  async bookmarks(browser) {
    if (!opt.socket || process.platform !== "linux") return [];
    const { home, f, t, pi, one } = await talking(browser, { terminal: true });
    const { page } = t;
    mkdirSync(join(one, "docs"), { recursive: true });
    writeFileSync(join(one, "docs/web.md"), `# Guide\n\n${"Paragraph\n\n".repeat(100)}## The socket of a Pi session\n\n${"More\n\n".repeat(100)}`);
    writeFileSync(join(one, "docs/architecture.md"), `# Architecture\n\n${"Details\n\n".repeat(100)}`);
    for (let i = 1; i <= 6; i++) {
      pi.say("user", `Jump here ${i}`);
      pi.say("assistant", "Long answer.\n\n".repeat(40));
    }
    for (const name of ['guide', 'faq', 'notes']) writeFileSync(join(one, 'docs', `${name}.md`), `# ${name}`);
    pi.say("assistant", "[Guide](docs/guide.md) [FAQ](docs/faq.md) [Notes](docs/notes.md) [Architecture](docs/architecture.md) · [Pi socket](docs/web.md#the-socket-of-a-pi-session)");
    const link = page.locator(".entries button.preview").filter({ hasText: "Pi socket" });
    await link.waitFor();
    for (const width of [768, 1440]) {
      await page.setViewportSize({ width, height: 844 });
      const mark = page.locator('.turn-mark[aria-label*="Jump here 2"]');
      await mark.hover();
      await t.until(`preview at ${width}`, async () => (await page.locator(".turn-peek").innerText()).includes("Jump here 2"));
      await mark.click();
      const row = page.locator(".entries > .user").filter({ hasText: "Jump here 2" });
      const top = await row.evaluate((el) => el.getBoundingClientRect().top);
      const active = await mark.getAttribute("aria-current");
      ok(`question jump at ${width}`, active === "location" && top >= 0 && top < 180, `row top ${top}, active ${active}`);
      await page.mouse.move(width / 2, 200);
      await t.until(`rail sits at the sidebar edge and tapers at ${width}`, () => page.evaluate(() => {
        const rail = document.querySelector(".turn-rail");
        const offset = rail.getBoundingClientRect().left - document.querySelector("#main").getBoundingClientRect().left;
        const scales = [...rail.querySelectorAll("[aria-current], [aria-current] ~ button")].map((b) => new DOMMatrix(getComputedStyle(b, "::before").transform).a);
        return offset >= 0 && offset <= 6 && scales[0] === 1 && scales[0] > scales[1] && scales[1] > scales[2] && scales[2] > scales[3] && scales[3] > scales[4] && scales[4] < .25;
      }));
      if (opt.out) await page.screenshot({ path: join(opt.out, `question-rail-${width}.png`) });
    }
    const railEdge = () => page.evaluate(() => document.querySelector(".turn-rail").getBoundingClientRect().left - document.querySelector("#main").getBoundingClientRect().left);
    await page.locator(".side-resize").press("End");
    await t.until("rail follows resized sidebar", async () => await railEdge() === 5);
    await page.locator(".side-toggle").click();
    await t.until("rail follows folded sidebar", async () => await railEdge() === 5);
    await page.locator(".side-toggle").click();
    await page.locator(".side-resize").dblclick();
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.locator(".entries > .user").filter({ hasText: "Jump here 4" }).evaluate((el) => el.scrollIntoView({ block: "start" }));
    await t.until("scroll moves the longest mark without animation in reduced motion", () => page.locator('.turn-mark[aria-label*="Jump here 4"]').evaluate((b) =>
      b.hasAttribute("aria-current") && getComputedStyle(b, "::before").transitionDuration === "0s"));
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await page.locator(".entries button.preview").filter({ hasText: "Architecture" }).click();
    const doc = page.locator(".document");
    await doc.getByText("Architecture", { exact: true }).waitFor();
    await doc.getByRole('button', { name: 'Markdown source' }).click();
    ok('show original Markdown without a download in the message', (await doc.locator('.md-source').textContent()).startsWith('# Architecture') && !await doc.locator('.report').isVisible() && !await page.locator('.entries .save-file').count());
    await doc.getByRole('button', { name: 'Preview' }).click();
    await doc.locator('.report').waitFor();
    await doc.evaluate((el) => { el.scrollTop = 425; });
    await link.click();
    await t.until("documentation opens at the linked heading", async () => doc.locator("h4").evaluate((el) =>
      Math.abs(el.getBoundingClientRect().top - el.closest(".document").getBoundingClientRect().top) < 32));
    const web = page.locator('.documents button[title="web.md"]');
    const architecture = page.locator('.documents button[title="architecture.md"]');
    const firstTab = page.locator('.documents > div:first-child button:first-child');
    await web.dragTo(architecture);
    await t.until("drag reorders viewer tabs", async () => await firstTab.innerText() === "web.md");
    await web.press("Alt+ArrowRight");
    await t.until("keyboard reorders viewer tabs", async () => await firstTab.innerText() === "architecture.md");
    await page.getByRole("button", { name: "Pin web.md", exact: true }).click();
    await t.until("pinned document moves first", async () => await firstTab.innerText() === "web.md");
    await page.locator('.console-head button[title^="Expand"]').click();
    await page.locator('.console.expanded').waitFor();
    await doc.evaluate((el) => { el.scrollTop = 725; });
    const restored = async (what) => {
      await doc.locator("h4").waitFor();
      const { top, expanded } = await doc.evaluate((el) => ({ top: el.scrollTop, expanded: !!el.closest(".console.expanded") }));
      ok(what, expanded && Math.abs(top - 725) < 2, `offset ${top}, expanded ${expanded}`);
    };
    await t.go("#/session/s-other");
    await t.says("go on");
    ok("no document leaks to another session", !await doc.count());
    await t.go("#/session/s-open");
    await restored("reading position after session switch");
    await page.reload();
    await restored("reading position after reload");
    ok("pin is restored and protects against accidental close", await firstTab.innerText() === "web.md" && !await page.locator('[aria-label="Close web.md"]').count());
    await page.locator('.document').focus();
    await page.keyboard.down('Escape');
    await t.until('Escape restores the viewer without losing tabs', async () => await page.locator('.console:not(.expanded) .pin-doc').count() === 2);
    await page.keyboard.down('Escape'); await page.keyboard.up('Escape');
    await t.until('holding Escape keeps the reading position and pin', async () => await page.locator('[aria-label="Unpin web.md"]').isVisible() && await doc.evaluate(el => Math.abs(el.scrollTop - 725) < 2));
    let reportRequests = 0;
    page.on('request', r => { if (r.url().endsWith('/report')) reportRequests++; });
    await page.setViewportSize({ width: 390, height: 820 });
    await page.reload();
    await link.waitFor({ state: 'attached' });
    await t.go('#/session/s-other'); await t.says('go on');
    await t.go('#/session/s-open'); await link.waitFor({ state: 'attached' });
    const resume = page.locator('#desk [data-tool="Resume viewer"]');
    await page.locator('.talk .down').click();
    await page.locator('.about:popover-open [data-key=clusters]').click();
    ok('phone offers saved reports without opening any', await resume.isVisible() && !await doc.count() && reportRequests === 0);
    await resume.click({ timeout: 3000 });
    await t.until('phone restores both reports and the pin on request', async () => reportRequests === 2 && await doc.locator('h4').count() && await page.locator('[aria-label="Unpin web.md"]').isVisible());
    await page.setViewportSize({ width: 1440, height: 844 });
    await doc.evaluate(el => { el.scrollTop = 725; });
    for (let i = 0; i < 63; i++) pi.say('assistant', 'Extra message ' + i + '\n\n' + 'later '.repeat(60));
    await page.reload(); await t.says('Extra message 62');
    ok('unloaded history does not request a report', !await link.count() && reportRequests === 2);
    await page.keyboard.press('Control+/'); await resume.click({ timeout: 3000 });
    await t.until('a missing link explains how to load it', async () => (await page.locator('#desk').innerText()).includes('Scroll up'));
    await page.keyboard.press('Escape');
    await page.locator('.with-splits > .talk').evaluate(el => el.scrollTop = 0);
    await link.waitFor({ state: 'attached', timeout: 5000 });
    await page.keyboard.press('Control+/');
    ok('older links do not take over the panel', await resume.isVisible() && reportRequests === 2 && !await doc.count());
    await resume.click({ timeout: 3000 });
    await t.until('explicit resume rechecks both links and restores the offset', async () => reportRequests === 4 && await doc.evaluate(el => Math.abs(el.scrollTop - 725) < 2));
    await page.getByRole("button", { name: "Unpin web.md" }).click();
    await architecture.click();
    await t.until("second document retains its own position", async () => doc.evaluate((el) => Math.abs(el.scrollTop - 425) < 2));
    for (const name of ['Guide', 'FAQ', 'Notes']) await page.locator('.entries button.preview').filter({ hasText: name }).click();
    await page.setViewportSize({ width: 320, height: 780 });
    const tabs = page.locator('.documents'), notes = tabs.locator('[title="notes.md"]');
    await tabs.locator('[aria-label="Pin notes.md"]').press('Enter');
    await t.until('pinning reveals the moved tab including its pin on mobile', async () => await notes.evaluate(el => {
      const r = el.parentElement.getBoundingClientRect();
      return r.left >= 0 && r.right <= innerWidth && el.parentElement.matches(':first-child') && document.activeElement.ariaLabel === 'Unpin notes.md';
    }));
    await notes.press('End');
    ok('End moves focus only', await tabs.locator('[title="faq.md"]:focus').count() && await notes.getAttribute('aria-pressed') === 'true');
    await page.keyboard.press('ArrowRight');
    ok('arrow wraps to first report', await notes.evaluate(el => el === document.activeElement));
    await architecture.click();
    await tabs.locator('[aria-label="Close architecture.md"]').press('Enter');
    const guide = tabs.locator('[title="guide.md"][aria-pressed=true]:focus');
    await t.until('closing selected report focuses the next one', async () => await guide.count() === 1);
    await tabs.locator('[aria-label="Close web.md"]').press('Enter');
    await t.until('closing another report keeps focus on selected report', async () => await guide.count() === 1 && await tabs.locator('[aria-pressed]').count() === 3);
    await page.keyboard.press('Escape');
    await t.until('deliberately closing the panel still clears previews', async () => !await page.locator('.console').count() && !await page.locator('[data-tab=viewer]').count());
    return [home, f];
  },

  /// One browser, two projects and three conversations. A restored panel must not start a shell.
  async panel(browser) {
    const home = new Home();
    const [one, two] = [home.repo("alpha"), home.repo("beta")];
    for (const root of [one, two]) home.oms(root, "run", "Check the project", "--provider", "codex");
    const terminalOn = process.platform === "linux";
    const code = await home.up(...(terminalOn ? ["--terminal"] : []));
    const pis = [];
    const f = await front(home, pis);
    const t = await Tab.open(browser, f.base, code);
    const { page } = t;
    let starts = 0;
    let lists = 0;
    page.on("request", (req) => {
      if (/\/projects\/[^/]+\/terminal$/.test(new URL(req.url()).pathname) && req.postDataJSON()?.action !== "shells") starts++;
    });
    page.on("response", (res) => {
      const req = res.request();
      if (/\/projects\/[^/]+\/terminal$/.test(new URL(req.url()).pathname) && req.postDataJSON()?.action === "shells") lists++;
    });
    const all = (await t.api("/projects")).projects;
    if (terminalOn) await page.route('**/projects/*/terminal', r => r.fulfill({ json: { result:'ok', shells:[{ slot:1, pane:'a'.repeat(32), seq:1 }] } }));
    const alpha = all.find((p) => p.root === one).id;
    const ids = ["s-a1", "s-a2", "s-b1"];
    for (const [i, directory] of [one, one, two].entries()) {
      const project_id = all.find((p) => p.root === directory).id;
      const pi = new Pi({ id: ids[i], pid: 4242 + i, boot: `a1b2c3d${i}`, name: [null, ids[1], "beta"][i], directory, project_id });
      pi.say("user", `Question ${i}`);
      pis.push(pi);
    }
    pis.forEach(f.join);
    const visit = async (i, tab, reload = false) => {
      const listsBefore = lists;
      if (reload) await page.reload();
      else await t.go(`#/session/${ids[i]}`);
      await t.says(`Question ${i}`);
      await t.until(`${ids[i]}: ${tab || "closed"}`, async () => tab
        ? page.locator(`[data-tool=${tab}] .console-head`).isVisible()
        : !(await page.locator(".console").count()) && page.locator('.top [data-tab="terminal"]').isVisible());
      if (terminalOn && tab === "terminal") {
        await page.locator(".console .programs").waitFor();
        await t.until(`${ids[i]}: restored terminal lists only`, async () =>
          lists > listsBefore && !starts && !(await page.locator(".console .xterm").count()));
      }
    };
    const checkTitle = async (project) => {
      const title = page.locator(".talk .top .title");
      await t.until("no repeated project name or badge", async () =>
        !(await title.locator("h1").innerText()).trim() && !await title.locator(".tile").count()
        && (await title.locator(".standing").getAttribute("title")) === "idle" && !(await title.innerText()).includes(project));
      await title.getByRole("button", { name: "About this conversation" }).click();
      ok("the project is still in the session menu", await page.locator("#about:popover-open a").first().innerText() === project);
      await page.keyboard.press("Escape");
    };
    await visit(0, null);
    await checkTitle("alpha");
    await openSettings(page);
    await page.keyboard.press("Escape");
    ok("Escape closes Settings without leaving the session", !await page.locator("#desk[open]").count()
      && await page.locator(".settings").evaluate((el) => el === document.activeElement) && page.url().endsWith("/s-a1"));
    if (terminalOn) {
      await page.locator('.projs a[href="#/session/s-a2"]').waitFor({ state: "attached" });
      const selected = page.locator('.projs .proj-session[aria-current="page"]');
      const actions = page.locator("#desk[open] .session-options");
      await page.setViewportSize({ width: 390, height: 720 });
      await page.locator("button.switcher").click();
      const more = page.locator('#switcher a[href="#/session/s-a2"] + .session-more');
      await more.scrollIntoViewIfNeeded();
      const anchor = await more.evaluate((el) => el.getBoundingClientRect().toJSON());
      await more.click();
      await actions.waitFor({ timeout: 3000 });
      await t.until('mobile action menu stays by its row and within the viewport', () => page.evaluate((a) => {
        const b = document.querySelector('#desk').getBoundingClientRect();
        return b.left >= 7 && b.right <= innerWidth - 7 && b.bottom <= innerHeight - 7 && Math.min(Math.abs(b.top - a.bottom), Math.abs(a.top - b.bottom)) < 9;
      }, anchor));
      if (opt.out) await page.screenshot({ path: join(opt.out, "session-mobile.png") });
      await page.keyboard.press("Escape");
      await t.until("mobile menu returns focus to navigation", () => page.evaluate(() => document.activeElement.matches(".session-more, .switcher")));
      if (await page.locator("#switcher:popover-open").count()) await page.keyboard.press("Escape");
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.locator('.projs a[href="#/session/s-a2"] + .session-more').click();
      ok("all session actions in one place", await actions.getByRole("button").count() === 5 && await actions.getByText("Pin session", { exact: true }).isVisible() && await actions.getByText("Open side by side").isVisible() && await actions.getByText("Rename session").isVisible());
      if (opt.out) await page.screenshot({ path: join(opt.out, "session-actions.png") });
      await actions.getByText("Close session").click();
      await page.locator('#ask[open]').getByText("Close this session?").waitFor();
      ok("review the chosen session before closing", page.url().endsWith("/s-a2") && (await page.locator("#ask").innerText()).includes("s-a2"));
      await page.keyboard.press("Escape");
      await visit(0, null);
      await page.locator('.projs .proj-session[aria-current="page"] + .session-more').click();
      await actions.getByText("Delete chat").click();
      await page.locator('#ask[open]').getByText("Delete this chat?").waitFor();
      await page.keyboard.press("Escape");
      ok("cancelling delete keeps the active chat", page.url().endsWith("/s-a1") && await selected.count() === 1);
      await page.getByRole("button", { name: "About this conversation" }).click();
      await page.getByRole("button", { name: "Close session…", exact: true }).click();
      await page.getByRole("button", { name: "Hand off before closing…" }).click();
      const handoff = page.locator("#desk[open]");
      ok("handoff shows only this project's peers", await handoff.locator(".desk-list button").count() === 1);
      await handoff.locator(".desk-list button").first().click();
      await page.locator("#ask[open]").getByText(/Handoff saved/).waitFor();
      await page.keyboard.press("Escape");
      ok("handoff alone neither sends nor shuts down", page.url().endsWith("/s-a1") && pis.every((pi) => !pi.got.length));
    }
    // Only alpha's second session remembers Terminal. Restoration must not launch a shell.
    await page.evaluate((id) => localStorage.setItem("oms-panels", JSON.stringify([[id, true, "terminal"]])), `${alpha}:${ids[1]}`);
    await visit(1, "terminal");
    if (terminalOn) {
      const box = page.locator(".write textarea");
      ok("reviewed handoff is a draft", (await box.inputValue()).includes("Question 0"));
      await box.fill("");
    }
    await visit(1, "terminal", true);
    const computer = page.getByRole("button", { name: "Computer", exact: true });
    const popup = page.locator("#computer:popover-open");
    await computer.click();
    await t.until("Computer is a popover, not a fourth panel tab", async () => (await popup.innerText()).includes("Swap free")
      && !(await page.locator('[data-tab="resources"]').count()) && (await page.locator('[data-tool=terminal] .console-head').count()) === 1);
    await page.keyboard.press("Escape");
    await t.until("Escape closes only the computer popover", async () => !await popup.count() && await page.locator(".console").isVisible());
    await visit(2, null);
    await page.setViewportSize({ width: 360, height: 740 });
    await checkTitle("beta");
    ok("beside a conversation on a phone the title has its room", !await computer.count());
    await page.setViewportSize({ width: 480, height: 740 });
    await page.locator(".switcher").click();
    await computer.click();
    await t.until("phone popover fits and the draft remains accessible", async () => popup.evaluate((e) => e.scrollWidth <= e.clientWidth && e.getBoundingClientRect().right <= innerWidth));
    await computer.focus();
    await page.keyboard.press("Tab");
    const close = popup.locator(".sheet-close");
    await close.focus();
    ok("the drawer stays while the keyboard is in what it opened", await popup.count() === 1 && await page.locator("#switcher:popover-open").count() === 1);
    await page.keyboard.press("Enter");
    await t.until("closing computer gives the focus back to its button in the drawer", async () => !await popup.count()
      && await computer.evaluate((e) => e === document.activeElement && e.matches("#switcher:popover-open *")));
    await computer.click();
    await popup.waitFor();
    await page.mouse.click(470, 60);
    await t.until("outside click dismisses computer", async () => !await popup.count() && !await page.locator(".console").count());
    await page.setViewportSize({ width: 1440, height: 900 });
    const draft = page.locator(".write textarea");
    await draft.fill("Keep this draft");
    await page.locator('.top [data-tab="project"]').click();
    const split = page.locator('.with-splits .grid-grip');
    await t.until("desktop panel has a draggable divider", async () => await page.locator(".console").isVisible() && await split.isVisible());
    const geometry = () => page.evaluate(() => {
      const chat = document.querySelector(".with-splits > .talk").getBoundingClientRect();
      const panel = document.querySelector(".with-console .console").getBoundingClientRect();
      return { chatWidth: chat.width, chatRight: chat.right, panelLeft: panel.left, panelWidth: panel.width, overflow: document.documentElement.scrollWidth > innerWidth };
    });
    const drag = async (by) => {
      const box = await split.boundingBox();
      const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + by, y, { steps: 5 });
      await page.mouse.up();
    };
    const base = await geometry();
    await drag(-70);
    let left = base;
    await t.until("dragging the divider left widens the panel and narrows chat", async () => {
      left = await geometry();
      return left.panelWidth > base.panelWidth + 20 && left.chatRight < base.chatRight - 10
        && left.chatWidth <= base.chatWidth + 1 && left.chatRight <= left.panelLeft + 1 && !left.overflow;
    }, 2000);
    await drag(70);
    let right = left;
    await t.until("dragging the divider right narrows the panel and widens chat", async () => {
      right = await geometry();
      return right.panelWidth < left.panelWidth - 20 && right.chatRight > left.chatRight + 10
        && right.chatWidth >= left.chatWidth - 1 && right.chatRight <= right.panelLeft + 1 && !right.overflow;
    }, 2000);
    await split.press("ArrowLeft");
    let keyLeft = right;
    await t.until("ArrowLeft widens the panel", async () => {
      keyLeft = await geometry();
      return keyLeft.panelWidth > right.panelWidth + 1 && keyLeft.chatRight < right.chatRight - 1 && !keyLeft.overflow;
    }, 2000);
    await split.press("ArrowRight");
    await t.until("ArrowRight narrows the panel", async () => {
      const g = await geometry();
      return g.panelWidth < keyLeft.panelWidth - 1 && g.chatRight > keyLeft.chatRight + 1 && !g.overflow;
    }, 2000);
    await drag(-70);
    await t.until("divider moves before reset", async () => (await geometry()).panelWidth > base.panelWidth + 20, 2000);
    await split.dblclick();
    await t.until("double click resets the panel divider", async () => {
      const g = await geometry();
      return Math.abs(g.panelWidth - base.panelWidth) <= 2 && Math.abs(g.chatRight - base.chatRight) <= 2 && !g.overflow;
    }, 2000);
    ok("resizing keeps the draft and sends nothing", (await draft.inputValue()) === "Keep this draft" && !pis.some((p) => p.got.length));
    await page.locator(".console .expand").click();
    await t.until("expanded panel hides the divider", async () => (await page.locator(".console.expanded").count()) === 1 && !(await split.isVisible()), 2000);
    await page.locator(".console .expand").click();
    await t.until("restored panel shows the divider", async () => !(await page.locator(".console.expanded").count()) && await split.isVisible(), 2000);
    await page.setViewportSize({ width: 360, height: 740 });
    await t.until("mobile panel hides the divider", async () => await page.locator(".console").isVisible() && !(await split.isVisible()), 2000);
    await page.setViewportSize({ width: 1440, height: 900 });
    await t.until("desktop panel restores the divider", async () => await split.isVisible(), 2000);
    await page.locator(".console .dismiss").click();
    await visit(0, null);
    await visit(0, null, true);
    await visit(2, null);
    await visit(1, "terminal");
    await visit(1, "terminal", true);
    await page.locator('.top [data-tab=agents]').click();
    await page.locator('[data-tool=terminal] .dismiss').click();
    await page.locator('[data-tool=terminal]').waitFor({state:'detached'});
    await visit(0, null);
    await visit(1, "agents");
    await page.keyboard.press("Escape");
    await page.locator('[data-tool=agents]').waitFor({ state:'detached', timeout:4000 });
    await visit(1, null, true);
    // Independent browser preferences, without opening a terminal or sending the draft.
    await draft.fill("Font size draft");
    await page.locator('.top [data-tab="project"]').click();
    const fonts = async () => {
      await page.locator(".console-body .facts dd").first().waitFor();
      return page.evaluate(() => [".entries .words", ".console-body .facts dd"].map((q) => parseFloat(getComputedStyle(document.querySelector(q)).fontSize)));
    };
    const size = async (area, label) => {
      await openSettings(page);
      await page.getByLabel(`${area} text`, { exact: true }).selectOption({ label });
      await page.keyboard.press("Escape");
      return fonts();
    };
    const [chatDefault, panelDefault] = await fonts();
    const [chatBig, unchanged] = await size("Chat", "140%");
    ok("chat scales on its own", chatBig > chatDefault && unchanged === panelDefault);
    const [stillBig, panelBig] = await size("Panel", "125%");
    ok("panel scales on its own", panelBig > panelDefault && stillBig === chatBig);
    ok("terminal size leaves both alone", (await size("Terminal", "85%")).join() === [chatBig, panelBig].join());
    await visit(1, "project", true);
    ok("independent sizes and draft survive reload", (await fonts()).join() === [chatBig, panelBig].join() && await draft.inputValue() === "Font size draft"
      && !pis.some((pi) => pi.got.length) && await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    for (const area of ["Chat", "Panel", "Terminal"]) await size(area, "100%");
    ok("100% restores both defaults", (await fonts()).join() === [chatDefault, panelDefault].join());
    await draft.fill("");
    await page.locator(".console .dismiss").click();
    // Lazy sidebar popovers beside Computer: Clusters (#clusters) and Plans (#plans).
    const now = Math.floor(Date.now() / 1000);
    const machinesBody = {
      local: { hardware: "8 cores, 32 GB memory", looked_at: now },
      machines: [
        {
          name: "gpu-cluster",
          state: "available",
          last: { at: now - 300, state: "available" },
          hardware: "24 cores",
          role: "slurm-login",
          scheduler: "slurm",
          off: ["n4 is down (gpu, 2 GPUs)"],
          looked_at: now - 300,
          gpus: [{ kind: "a100", free: 2 }],
          room: { cpus: [32, 128], memory_mb: [102_400, 512_000], gpus: [2, 8] },
        },
        {
          name: "old-box",
          state: "disabled",
          last: { at: now - 3600, state: "available" },
          hardware: "8 cores",
          role: "development",
          scheduler: null,
          off: [],
          looked_at: now - 3600,
          gpus: [],
          room: { cpus: [2, 8], memory_mb: [4096, 16_384], gpus: [0, 1] },
        },
        {
          name: "past-box",
          state: "expired",
          last: { at: now - 7200, state: "available" },
          hardware: "16 cores",
          role: "slurm-login",
          scheduler: "slurm",
          off: [],
          looked_at: now - 7200,
          gpus: [],
          room: { cpus: [4, 16], memory_mb: [8192, 32_768], gpus: [1, 2] },
        },
      ],
    };
    const plansBody = {
      plans: [
        { login: "codex", window: "weekly", last_used: 35, last_at: now - 60, resets_at: now + 7200 },
        { login: "codex", window: "5h", last_used: 85, last_at: now - 300, resets_at: now - 60 },
        { login: "claude", window: "weekly", last_used: 20, last_at: now - 60, resets_at: now + 10_800 },
      ],
      unreported: [],
      summary: {
        since: now - 604800,
        groups: [{ key: "codex", runs: 2, unmeasured: 0, input_tokens: 1200, output_tokens: 300,
          succeeded: 2, failed: 0, failures: {}, cancelled: 0, median_secs: null, verified: { yes: 0, of: 0 }, adopted: { yes: 0, of: 0 }, cached_tokens: null, cache_read_input: 0 }],
        quota: [],
      },
    };
    let machinesGets = 0;
    let plansGets = 0;
    const popoverPosts = [];
    page.on("request", (req) => {
      const url = new URL(req.url());
      if (req.method() === "POST") popoverPosts.push(url.pathname);
      if (req.method() === "GET" && url.pathname === "/api/v1/machines") machinesGets++;
      if (req.method() === "GET" && url.pathname === "/api/v1/usage"
        && url.searchParams.get("days") === "7"
        && url.searchParams.get("by") === "provider"
        && url.searchParams.get("plans") === "1") plansGets++;
    });
    await page.route("**/api/v1/machines", (r) => r.fulfill({ json: machinesBody }));
    await page.route("**/api/v1/usage*plans=1", (r) => r.fulfill({ json: plansBody }));
    await visit(1, null, true);
    await sleep(150);
    const side = page.locator("#side-nav");
    const clusters = side.getByRole("button", { name: "Clusters", exact: true });
    const plans = side.getByRole("button", { name: "Plans", exact: true });
    const clustersPop = page.locator("#clusters:popover-open");
    const plansPop = page.locator("#plans:popover-open");
    const fits = (loc) => loc.evaluate((e) => {
      const r = e.getBoundingClientRect();
      return r.width > 0 && r.left >= -1 && r.right <= innerWidth + 1
        && e.scrollWidth <= e.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth;
    });
    ok("the sidebar keeps just the four primary pages", (await side.locator("nav.links a").evaluateAll((links) => links.map((a) => a.getAttribute("href")).join())) === "#/,#/inbox,#/projects,#/jobs");
    ok("Clusters and Plans are native popover triggers in the sidebar",
      await clusters.isVisible() && await plans.isVisible()
      && (await clusters.getAttribute("popovertarget")) === "clusters"
      && (await plans.getAttribute("popovertarget")) === "plans");
    ok("closed sidebar popovers do not fetch machines or plans off overview",
      machinesGets === 0 && plansGets === 0, `${machinesGets}, ${plansGets}`);

    await clusters.click();
    await t.until("Clusters popover loads and renders active cluster data", async () =>
      (await clustersPop.count()) === 1 && (await clustersPop.innerText()).includes("gpu-cluster"));
    const clustersText = await clustersPop.innerText();
    ok("opening Clusters fetches GET /machines without fetching plans",
      machinesGets >= 1 && plansGets === 0, `${machinesGets}, ${plansGets}`);
    ok("Clusters shows CPU, Memory and GPU labels and usage",
      /\bCPU\b/.test(clustersText) && /\bMemory\b/.test(clustersText) && /\bGPU\b/.test(clustersText)
      && clustersText.includes("75%") && clustersText.includes("80%"), clustersText);
    ok("Clusters excludes closed machines from active cluster rows",
      !clustersText.includes("old-box") && !clustersText.includes("past-box"), clustersText);
    ok("Clusters popover fits at 1440px", await fits(clustersPop));
    const beforeRefresh = machinesGets;
    machinesBody.machines[0].room.cpus = [64, 128];
    const update = clustersPop.locator(".title").getByRole("button", { name: "Refresh", exact: true });
    const prompt = page.locator("#ask[open]");
    const heldCheck = Promise.withResolvers();
    await page.route("**/api/v1/machines/*/look", async (route) => {
      await heldCheck.promise;
      await route.fulfill({ json: { result: "looked" } });
    });
    await update.click();
    await t.until("one click checks immediately without a modal or repeat", async () => popoverPosts.length === 1 && !await prompt.count()
      && await clustersPop.getByRole("button", { name: "Checking…" }).getAttribute("aria-disabled") === "true");
    heldCheck.resolve();
    await t.until("the open popover shows fresh readings", async () => machinesGets > beforeRefresh && (await clustersPop.innerText()).includes("50%"));
    await update.waitFor();
    ok("only enabled machines contacted", popoverPosts.length === 1 && popoverPosts[0] === "/api/v1/machines/gpu-cluster/look");
    popoverPosts.length = 0;
    await page.keyboard.press("Escape");
    await t.until("Escape closes Clusters popover and keeps the conversation", async () =>
      !(await clustersPop.count()) && page.url().endsWith("/s-a2"));

    await plans.click();
    await t.until("Plans popover loads and renders plan data", async () =>
      (await plansPop.count()) === 1 && (await plansPop.innerText()).includes("codex"));
    const plansText = await plansPop.innerText();
    ok("opening Plans fetches GET /usage?days=7&by=provider&plans=1", plansGets >= 1, `${plansGets}`);
    ok("Plans distinguishes remaining from expired windows",
      plansText.includes("codex") && plansText.includes("claude")
      && plansText.includes("65%") && plansText.includes("80%")
      && !plansText.includes("15%") && /unknown|reset/i.test(plansText), plansText);
    ok("Plans popover fits at 1440px", await fits(plansPop));
    await page.keyboard.press("Escape");
    await t.until("Escape closes Plans popover and keeps the conversation", async () =>
      !(await plansPop.count()) && page.url().endsWith("/s-a2"));

    await page.setViewportSize({ width: 320, height: 740 });
    await page.locator("button.switcher").waitFor(); await sleep(300); // the change of width closes what is open
    await page.evaluate(() => document.getElementById("clusters").showPopover()); // as /clusters does
    await t.until("Clusters popover fits at 320px", async () => (await clustersPop.count()) === 1 && await fits(clustersPop));
    await t.until("mobile Machines entry is in the popover header", () => clustersPop.locator('.title a[href="#/machines"]').isVisible());
    await page.keyboard.press("Escape");
    await t.until("Escape closes Clusters popover at 320px", async () => !(await clustersPop.count()));
    await page.evaluate(() => document.getElementById("plans").showPopover());
    await t.until("Plans popover fits at 320px", async () => (await plansPop.count()) === 1 && await fits(plansPop));
    await t.until("mobile Usage entry is in the popover header", () => plansPop.locator('.title a[href="#/usage"]').isVisible());
    await page.keyboard.press("Escape");
    await t.until("Escape closes Plans popover at 320px", async () => !(await plansPop.count()));
    await page.setViewportSize({ width: 1440, height: 900 });

    const [machinesBefore, plansBefore] = [machinesGets, plansGets];
    await t.go("#/");
    await t.until("Overview loads machines and plans", async () => machinesGets > machinesBefore && plansGets > plansBefore);
    await page.evaluate(() => localStorage.setItem("oms-appearance", JSON.stringify({ lang: "ko" })));
    await page.reload();
    await side.getByRole("button", { name: "클러스터", exact: true }).click();
    const koreanRefresh = clustersPop.getByRole("button", { name: "새로고침", exact: true });
    await koreanRefresh.waitFor();
    if (opt.out) await clustersPop.screenshot({ path: join(opt.out, "cluster-status.png") });
    ok("no further POST requests when opening popovers or overview", !popoverPosts.length, JSON.stringify(popoverPosts));
    const beforeKorean = machinesGets;
    await koreanRefresh.click();
    await t.until("Korean refresh also checks directly", async () => machinesGets > beforeKorean && popoverPosts.length === 1 && !await prompt.count() && await koreanRefresh.isVisible());
    ok("cluster countdown is visible", /다음 점검 [0-5]:\d\d/.test(await clustersPop.innerText()));
    await page.keyboard.press("Escape");
    const automatic = page.waitForRequest((req) => req.method() === "POST" && req.url().endsWith("/machines/gpu-cluster/look") && req.postDataJSON().automatic === true, { timeout: 12000 });
    await page.evaluate(() => { const real = Date.now; Date.now = () => real() + 301000; });
    await automatic;
    ok("visible web checks active machines even with the popup closed", popoverPosts.length === 2 && !await clustersPop.count());
    await side.locator('[popovertarget="clusters"]').click();
    await clustersPop.locator('a[href="#/machines"]').click();
    await t.until("Machines opens from Clusters", async () => page.url().endsWith("#/machines") && !await clustersPop.count());
    await side.locator('[popovertarget="plans"]').click();
    await plansPop.locator('a[href="#/usage"]').click();
    await t.until("Usage opens from Plans", async () => page.url().endsWith("#/usage") && !await plansPop.count());
    await side.locator('[popovertarget="plans"][aria-current="page"]').click();
    await plansPop.locator('a[href="#/usage"]').click();
    await t.until("same-page link dismisses Plans", async () => !await plansPop.count());
    ok("no automatic terminal launch or assets", !starts && (!terminalOn || lists >= 4) && !f.told.some(([, path]) => path.includes("/xterm/") || path === "/terminal.js"));
    return [home, f];
  },

  /// Interactive shell in xterm over an isolated private tmux on Linux.
  async terminal(browser) {
    const stty = ["/usr/bin/stty", "/bin/stty"].find(existsSync);
    if (process.platform !== "linux" || !existsSync("/usr/bin/tmux") || !stty) {
      console.log("     skipped: terminal needs Linux with /usr/bin/tmux and stty");
      return [];
    }
    const wasSocket = opt.socket;
    opt.socket = true;
    const tracked = [];
    let home, f;
    try {
      const got = await talking(browser, { terminal: true });
      ({ home, f } = got);
      const { t, pi } = got;
      const { page } = t;
      home.cleanup = () => { trackSockets(home, tracked); cleanTmux(home, tracked, "SIGKILL"); };

      const draft = page.locator(".write textarea");
      await draft.fill("keep this draft");
      // Real report reads, only from this test project's synthetic artifacts.
      const folder = join(got.one, "artifacts");
      mkdirSync(folder, { mode: 0o700 });
      const writeReports = (files) => files.forEach(({ name, text }) => writeFileSync(join(folder, name), text, { flag: "wx", mode: 0o600 }));
      writeReports([
        { name: "overview.html", kind: "html", text: '<style>body{display:none}</style><h1>Overview</h1><p style="color:red">Static</p><script>throw Error()</script><a href="/probe">Plain</a><img src="/probe"><iframe src="/probe"></iframe><table><tr><td>Cell</td></tr></table>' },
        { name: "results.csv", kind: "csv", text: '\uFEFFName,Value,Note\r\n"Sample, A",42,"line one\nline ""two"""\r\n=1+2,<b>x</b>,\r\n' },
      ]);
      const requests = [];
      let probes = 0;
      await page.route("**/probe", (route) => { probes++; return route.abort(); });
      await page.route("**/api/v1/report", async (route) => {
        const req = route.request();
        requests.push([req.method(), req.headers()["x-oms-act"], req.postDataJSON()]);
        return route.continue();
      });
      pi.say("assistant", "[Overview](artifacts/overview.html) · [Results](artifacts/results.csv) · [Outside](artifacts/../no.csv) · [Legacy](sandbox:/mnt/data/results.csv)");
      const links = page.locator(".entries button.preview");
      await t.until("two report links, neither prefetched", async () => await links.count() === 2 && !requests.length);
      await links.first().click();
      const content = page.locator(".report-content");
      await content.locator("td").waitFor();
      ok("HTML is static and has no links, styles or requests", (await content.innerText()).includes("Static")
        && !(await content.locator("style,script,a,img,iframe,[style]").count()) && !probes);
      await links.last().click();
      await page.locator(".report-content.csv").waitFor();
      const cells = await content.locator("td").allTextContents();
      ok("CSV quotes, line breaks, empty cells and formulas stay text", JSON.stringify(cells) === JSON.stringify(["Sample, A", "42", 'line one\nline "two"', "=1+2", "<b>x</b>", ""]), JSON.stringify(cells));
      await content.getByLabel("Plot column").selectOption({ index: 2 });
      ok("only decimal numbers enter the plot", (await content.locator("output").innerText()).includes("1 numeric · min 42 · mean 42 · max 42") && await content.locator("circle").count() === 1);
      await content.locator("th button").first().click();
      ok("sort keeps formulas as text", await content.locator("td").first().innerText() === "=1+2");
      await content.getByLabel("Filter rows").fill("<b>");
      ok("filter updates the chart", await content.locator("tbody tr").count() === 1 && !await content.locator("circle,b").count());
      await content.getByLabel("Filter rows").fill("");
      await page.setViewportSize({ width: 320, height: 440 });
      await page.locator('.documents button:text-is("overview.html")').click();
      await page.locator(".report-content.html").waitFor();
      ok("viewer fits a phone with its name and controls", await page.locator(".console-head").evaluate((el) =>
        el.scrollWidth <= el.clientWidth && el.querySelector(".panel-owner strong").offsetWidth > 0
        && [...el.querySelectorAll("button:not(.dismiss)")].every((b) => b.getBoundingClientRect().right <= el.querySelector(".dismiss").getBoundingClientRect().left + 1)));
      await page.getByRole("button", { name: "Close overview.html" }).click();
      await page.locator(".report-content.csv").waitFor();
      await page.getByRole("button", { name: "Close results.csv" }).click();
      await t.until("closing the last report returns to the draft", async () => !(await page.locator(".console").count()) && await draft.inputValue() === "keep this draft");
      ok("only two opaque requests, no send", requests.length === 2 && requests.every(([method, header, body]) => method === "POST"
        && header === "1" && Object.keys(body).join() === "id" && /^[a-f0-9]{32}$/.test(body.id)) && requests[0][2].id !== requests[1][2].id && !pi.got.length && !probes);
      await page.setViewportSize({ width: 1440, height: 900 });

      const fetched = () => page.evaluate(() => performance.getEntriesByType("resource").map((r) => new URL(r.name).pathname));
      ok("existing reports do not load artifact engines", !(await fetched()).some((p) => ["/structure.js", "/molecule.js", "/3dmol/viewer.mjs", "/plot.js"].includes(p)));
      writeReports([{ kind: "xyz", name: "water.xyz", text: "3\nwater\nO 0 0 0\nH 0.9572 0 0\nH -0.24 0.9266 0" },
        { kind: "js", name: "wave.js", text: "export default (x, t) => Math.sin(x * t);" },
        { kind: "js", name: "bad.js", text: 'fetch("/probe"); document.title = "not allowed";' }]);
      pi.say("assistant", "[Water](artifacts/water.xyz) [Plot](artifacts/wave.js) [Source](artifacts/bad.js)");
      await links.filter({ hasText: "Water" }).click();
      const stage = page.locator(".molecule-stage");
      await stage.waitFor();
      const pixels = () => stage.evaluate((el) => el.toDataURL());
      const engine = page.locator("oms-molecule");
      const webgl = await page.evaluate(() => Boolean(document.createElement("canvas").getContext("webgl2")));
      ok("uses the local 3Dmol renderer when WebGL2 is available", !webgl || await engine.getAttribute("data-engine") === "3dmol");
      ok("water composition and integrated controls", await engine.locator("strong").textContent() === "H2O" && await engine.locator(".molecule-actions button").count() === 3);
      const initial = await pixels();
      ok("geometry includes inferred bonds", (await page.locator(".molecule").innerText()).includes("3 atoms · 2 bonds (inferred)") && initial.length > 5000);
      await stage.press("ArrowRight");
      ok("arrow rotates the canvas", (await pixels()) !== initial);
      await page.getByRole("button", { name: "Reset view" }).click();
      ok("reset returns to the same geometry", (await pixels()) === initial);
      const rect = await stage.boundingBox();
      await page.mouse.move(rect.x + 30, rect.y + 40);
      await page.mouse.down(); await page.mouse.move(rect.x + 95, rect.y + 90); await page.mouse.up();
      ok("drag rotates the canvas", (await pixels()) !== initial);
      if (opt.out) await page.screenshot({ path: join(opt.out, "water.png") });
      const moved = await pixels();
      for (const name of ["Sticks", "Spheres", "Light background", "Labels"]) {
        const change = engine.getByRole("button", { name, exact: true });
        const before = await pixels();
        await change.click();
        ok(`${name} updates the scene`, await change.getAttribute("aria-pressed") === "true" && before !== await pixels());
      }
      for (const name of ["Labels", "Light background", "Ball & stick"]) await engine.getByRole("button", { name, exact: true }).click();
      ok("changing styles preserves orientation", moved === await pixels());
      await page.evaluate(() => { window.oldScene = document.querySelector(".molecule-scene"); });
      await links.filter({ hasText: "Plot" }).click();
      const plot = page.locator(".script-source");
      await plot.waitFor();
      ok("a hidden tab releases its canvas", await page.evaluate(() => !window.oldScene.firstChild));
      ok("JS opens as source, not an active plot", !await plot.locator("canvas").count());
      await plot.getByText("Plot function").click();
      await plot.locator("canvas").waitFor();
      await plot.getByRole("slider").press("ArrowRight");
      ok("graph slider updates locally", await plot.locator("output").innerText() === "t = 1.05");
      await links.filter({ hasText: "Source" }).click();
      await plot.getByText("Plot function").click();
      await plot.locator(".warn").waitFor();
      ok("a script stays inert and never reaches the server", !probes && !pi.got.length && requests.length === 5 && await page.title() !== "not allowed");
      await page.getByRole("button", { name: "Close bad.js" }).click();
      await page.getByRole("button", { name: "Close wave.js" }).click();
      await stage.waitFor();
      ok("returning to the molecule restores its orientation", moved === await pixels());
      await page.setViewportSize({ width: 320, height: 600 });
      ok("structure fits a phone and does not reload", await stage.evaluate((el) => el.parentNode.scrollWidth <= el.parentNode.clientWidth + 1) && requests.length === 5);
      await page.getByRole("button", { name: "Close water.xyz" }).click();
      await page.setViewportSize({ width: 1440, height: 900 });
      const bytes = '{"sample":"한글"}\r\n';
      const png = await page.screenshot({ clip: { x: 0, y: 0, width: 100, height: 80 } });
      writeReports([{ name: "table.json", text: bytes }, { name: "plot.png", text: png }]);
      pi.say("assistant", "See `artifacts/table.json` and [Figure](artifacts/plot.png).");
      const save = async (locator, name, data) => {
        const [file] = await Promise.all([page.waitForEvent("download", { timeout: 6000 }), locator.click()]);
        ok(`download preserves ${name}`, file.suggestedFilename() === name && readFileSync(await file.path()).equals(Buffer.from(data)));
        await file.delete();
      };
      await links.filter({ hasText: "table.json" }).click();
      ok('only the viewer offers a download', !await page.locator('.entries .save-file').count());
      await page.locator(".document pre").waitFor();
      await save(page.locator(".document button:text-is('Download')"), "table.json", bytes);
      ok('viewer download uses only a receipt', requests.at(-1)[2].download === true && Object.keys(requests.at(-1)[2]).sort().join() === 'download,id');
      await page.getByRole("link", { name: "Figure", exact: true }).click();
      await page.locator(".artifact-image").waitFor();
      await save(page.locator(".document a[download]"), "plot.png", png);
      await page.getByRole("button", { name: "Close plot.png" }).click();
      await page.getByRole("button", { name: "Close table.json" }).click();
      // Synthetic coordinates only. A URL in metadata must never become a request.
      const sites = Array.from({ length: 16 }, (_, i) => ["CA", "O"].map((name, j) => {
        const angle = i * 1.745, r = 2.3 + j;
        return [name, i+1, ...[Math.cos(angle)*r, 1.5*i, Math.sin(angle)*r].map((x) => x.toFixed(3))];
      })).flat();
      const pdb = "REMARK /probe\nHELIX    1   1 GLY A    1  GLY A   16  1\n" + sites.map(([name,n,...xyz], i) =>
        `ATOM  ${String(i+1).padStart(5)} ${(" "+name).padEnd(4)} GLY A${String(n).padStart(4)}    ${xyz.map((x) => x.padStart(8)).join("")}  1.00  0.00          ${name[0].padStart(2)}`).join("\n");
      const cif = "data_demo\nloop_\n" + ["type_symbol", "label_atom_id", "label_comp_id", "label_asym_id", "label_seq_id", "Cartn_x", "Cartn_y", "Cartn_z"].map((k) => `_atom_site.${k}\n`).join("") + sites.map(([name,n,...xyz]) => `${name[0]} ${name} GLY A ${n} ${xyz.join(" ")}`).join("\n");
      writeReports([{ name: "ribbon.pdb", text: pdb }, { name: "chain.mmcif", text: cif }, { name: "empty.cif", text: "data_none\n" }]);
      pi.say("assistant", "[Ribbon](artifacts/ribbon.pdb) and artifacts/chain.mmcif and artifacts/empty.cif");
      for (const [title, name, data] of [["Ribbon", "ribbon.pdb", pdb], ["chain.mmcif", "chain.mmcif", cif]]) {
        await links.filter({ hasText: title }).click();
        await stage.waitFor();
        const ribbon = await pixels();
        ok(`${name} opens as a local protein`, (await engine.innerText()).includes("Protein · 1 chain") && (!webgl || await engine.getByRole("button", { name: "Ribbon" }).getAttribute("aria-pressed") === "true"));
        if (opt.out) await page.screenshot({ path: join(opt.out, `${name}.png`) });
        await engine.getByRole("button", { name: "Sticks", exact: true }).click();
        ok(`${name} alternate view`, ribbon !== await pixels());
        await save(engine.getByRole("button", { name: "Download" }), name, data);
        await page.getByRole("button", { name: `Close ${name}` }).click();
      }
      await links.filter({ hasText: "empty.cif" }).click();
      await page.locator(".document").getByText(/No supported atom coordinates/).waitFor();
      await page.getByRole("button", { name: "Close empty.cif" }).click();
      mkdirSync(join(got.one, "docs"), { recursive: true });
      writeFileSync(join(got.one, "docs/web.md"), `# Guide\n\n${"Paragraph\n\n".repeat(100)}## The socket of a Pi session\n\n${"More\n\n".repeat(100)}`, { flag: "wx" });
      pi.say("assistant", "[Pi socket](docs/web.md#the-socket-of-a-pi-session)");
      await links.filter({ hasText: "Pi socket" }).click();
      await t.until("documentation opens at the linked heading", async () => page.locator(".document h4").evaluate((el) =>
        Math.abs(el.getBoundingClientRect().top - el.closest(".document").getBoundingClientRect().top) < 32));
      await page.getByRole("button", { name: "Close web.md" }).click();
      ok("downloads leave the original draft alone", await draft.inputValue() === "keep this draft" && !pi.got.length && !probes);
      const list = Promise.withResolvers();
      const actions = [];
      await page.route("**/projects/*/terminal", async (route) => {
        const { action } = route.request().postDataJSON();
        if (action === "shells" || action === "open") actions.push(action);
        if (action === "shells") await list.promise;
        await route.continue();
      });
      await page.locator(".top").getByRole("button", { name: "Terminal", exact: true }).click();
      const programs = page.locator(".console .programs");
      const first = programs.getByRole("button", { name: "Terminal 1", exact: true });
      const status = page.locator(".term-welcome [role=status]");
      try {
        await t.until("listing the shells", async () => actions[0] === "shells");
        ok("no provider launch buttons", !(await programs.getByRole("button", { name: /Claude|Codex|AGY/ }).count()));
        await t.until("held discovery shows Connecting\u2026 without clicking Shell", async () =>
          await first.isDisabled() && await status.count() === 1 && (await status.innerText()).trim() === "Connecting\u2026");
      } finally { list.resolve(); }
      ok("Terminal opens a shell on one click", !(await page.getByRole("dialog").count()));

      const term = page.locator(".console .xterm");
      const termInput = term.locator("textarea.xterm-helper-textarea");
      const rows = term.locator(".xterm-rows");
      await t.until("terminal opens with xterm", async () => (await termInput.count()) === 1 && (await rows.count()) === 1);
      ok("one explicit launch after discovery, ready to type", actions.join() === "shells,open" && await termInput.evaluate((el) => el === document.activeElement));
      await page.unroute("**/projects/*/terminal");
      await page.keyboard.press("Control+Backquote");
      await t.until("Ctrl+` hides the panel from xterm without losing the draft", async () =>
        !await term.count() && await draft.inputValue() === "keep this draft" && await draft.evaluate((el) => el === document.activeElement));
      await page.keyboard.down("Control");
      await page.keyboard.down("Backquote");
      await page.keyboard.down("Backquote");
      await page.keyboard.up("Backquote");
      await page.keyboard.up("Control");
      await t.until("Ctrl+` in the draft reconnects once and focuses the shell", async () =>
        await termInput.count() === 1 && await termInput.evaluate((el) => el === document.activeElement));
      ok("no separate terminal input field", (await page.locator(".console .console-line, .console .console-send").count()) === 0
        && (await page.locator(".console input, .console textarea:not(.xterm-helper-textarea)").count()) === 0);

      const screen = async () => (await rows.innerText()).replaceAll("\u00a0", " ");
      const focusTerm = async () => {
        await term.click();
        await t.until("terminal input is focused", async () => termInput.evaluate((e) => e === document.activeElement));
      };
      await focusTerm();

      // Synthetic clipboard only; the real browser, tmux and Bash handle the text.
      const paste = (value) => termInput.evaluate((el, text) => {
        const data = new DataTransfer();
        data.setData("text/plain", text);
        el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
      }, value);
      const shortcut = await termInput.evaluate((el) => [
        { key: "v", code: "KeyV", ctrlKey: true }, { key: "V", code: "KeyV", ctrlKey: true, shiftKey: true },
        { key: "v", code: "KeyV", metaKey: true }, { key: "Insert", code: "Insert", shiftKey: true },
      ].every((key) => el.dispatchEvent(new KeyboardEvent("keydown", { ...key, bubbles: true, cancelable: true }))));
      ok("terminal leaves paste shortcuts to browser", shortcut);
      await paste("echo 붙여넣기$((30+1))\r\n");
      await t.until("trailing CRLF stripped", async () => (await screen()).includes("붙여넣기$"));
      ok("no duplicate or implicit submit", (await screen()).split("붙여넣기").length === 2);
      await page.keyboard.press("Enter");
      await t.until("Enter submits pasted text", async () => (await screen()).includes("붙여넣기31"));
      const hint = page.locator('.shell-panel .tty-error[role=status]');
      await paste("\x1b[201~echo BAD");
      await t.until("escape injection refused", async () => (await hint.textContent()).includes("control"));
      await paste("한".repeat(87_382));
      await t.until("too many UTF-8 bytes refused", async () => (await hint.textContent()).includes("256 KiB"));
      await paste(`spec='${"명세".repeat(5000)}'; (LC_ALL=C; echo LENGTH=\${#spec})\r\n`);
      await t.until("long paste is in the terminal", async () => (await screen()).replace(/\s/g, "").includes("${#spec})"));
      ok("the long paste did not submit", !(await screen()).includes("LENGTH=30000"));
      await page.keyboard.press("Enter");
      await t.until("all 30,000 bytes reached Bash", async () => (await screen()).includes("LENGTH=30000"));
      const socket = tmuxSockets(home)[0];
      const bracketed = execFileSync(join(home.env.PATH, "tmux"), ["-S", socket, "display-message", "-p", "-t", "%0", "#{bracket_paste_flag}"],
        { env: home.env, timeout: 3000 }).toString().trim();
      // Assert bytes seen by Bash, not visual wrapping. A space cannot stand in
      // for an empty line or a tab. Include Windows and classic Mac separators.
      await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true,
        value: { readText: async () => "s='한\r\n\r\n\t  글\rend'; [[ $s == $'한\\n\\n\\t  글\\nend' ]] && echo EXACT$((6+2))\n" } }));
      const pasteButton = page.locator(".console").getByRole("button", { name: "Paste text" });
      const shellSettings = programs.locator('.shell-settings');
      await shellSettings.click();
      await pasteButton.click();
      if (bracketed === "1") {
        await t.until("Paste button preserves multiple lines", async () => (await screen()).replace(/\s/g, "").includes("EXACT$"));
        ok("paste waits for Enter and recovers from rejection", !/EXACT8|BAD/.test(await screen()) && !(await hint.count()));
        await page.keyboard.press("Enter");
        await t.until("Bash got tabs, blank lines and indentation", async () => (await screen()).includes("EXACT8"));
      } else {
        await t.until("no conversion to spaces on older tmux", async () => (await hint.textContent()).includes("bracketed paste"));
        ok("no partial paste or Enter", !(await screen()).includes("EXACT"));
      }
      await page.evaluate(() => { navigator.clipboard.readText = async () => { throw new Error("denied"); }; });
      await shellSettings.click();
      await pasteButton.click();
      await t.until("clipboard denial still permits native paste", async () => (await hint.textContent()).includes("Ctrl+V"));
      await paste("echo FALLBACK$((1+2))");
      await t.until("native paste after denial", async () => (await screen()).includes("FALLBACK$"));
      await page.keyboard.press("Enter");
      await t.until("terminal keeps focus", async () => (await screen()).includes("FALLBACK3"));

      // Real Bash arithmetic, history recall, and Ctrl-C interruption.
      await page.keyboard.type("n=1; echo $((6*7))");
      await page.keyboard.press("Enter");
      await t.until("real Bash prints arithmetic", async () => /(?:^|\n)42(?:\s|$)/.test(await screen()));
      trackSockets(home, tracked);

      await page.keyboard.type("n=$((n+1)); echo H$n");
      await page.keyboard.press("Enter");
      await t.until("history command runs once", async () => /(?:^|\n)H2(?:\s|$)/.test(await screen()));
      await page.keyboard.press("ArrowUp");
      await page.keyboard.press("Enter");
      await t.until("ArrowUp recalls and runs history", async () => /(?:^|\n)H3(?:\s|$)/.test(await screen()));

      await page.keyboard.type("sh -c 'echo WAIT; exec sleep 300'");
      await page.keyboard.press("Enter");
      await t.until("foreground child starts", async () => /(?:^|\n)WAIT(?:\s|$)/.test(await screen()));
      await page.keyboard.press("Control+c");
      await page.keyboard.type("echo $((8*9))");
      await page.keyboard.press("Enter");
      await t.until("Ctrl-C returns control to Bash", async () => /(?:^|\n)72(?:\s|$)/.test(await screen()));

      // Two independent real tmux servers. Closing the panel must not close or recreate either one.
      const newShell = programs.getByRole("button", { name: "New terminal" });
      const shell = (n) => programs.getByRole("button", { name: `Terminal ${n}`, exact: true });
      await newShell.click();
      await t.until("second shell selected", async () => await shell(2).getAttribute("aria-pressed") === "true" && await termInput.count() === 1);
      await focusTerm();
      await page.keyboard.type("echo SHELL${n:-empty}");
      await page.keyboard.press("Enter");
      await t.until("second shell has independent variables", async () => (await screen()).includes("SHELLempty"));
      trackSockets(home, tracked);
      ok("two private servers", tracked.length === 2);
      // Explicit reopen selects and views the first live shell directly, with no additional launches.
      const calls = [];
      page.on("request", (req) => {
        if (/\/projects\/[^/]+\/terminal$/.test(new URL(req.url()).pathname)) calls.push(req.postDataJSON().action);
      });
      await page.locator(".console .dismiss").click();
      calls.length = 0; // A last view before dismissal belongs to the old panel.
      await page.locator('.top [data-tab="terminal"]').click();
      await t.until("reopening reuses the first existing screen directly", async () =>
        (await shell(1).count()) === 1
        && await shell(1).getAttribute("aria-pressed") === "true"
        && (await shell(2).count()) === 1
        && (await termInput.count()) === 1
        && (await screen()).includes("H3")
        && !(await screen()).includes("SHELLempty"));
      trackSockets(home, tracked);
      ok("reopening reuses the first shell with no additional launches",
        calls[0] === "shells" && calls.includes("view") && !calls.includes("open") && tracked.length === 2, calls.join());

      // Reload may resume the same live shell, never launch a replacement.
      calls.length = 0;
      await page.reload();
      await t.says("Which file is it?");
      await t.until('reload returns to the same live shell', async () => await shell(1).getAttribute('aria-pressed') === 'true' && await shell(2).count() === 1 && (await screen()).includes('H3'));
      ok('reload never starts or types', calls.includes('shells') && calls.includes('view') && !calls.some(a => ['open','type','paste'].includes(a)), calls.join());

      // /terminal also reuses the first live shell directly without a second click.
      await page.locator(".console .dismiss").click();
      await t.until("panel closes before /terminal", async () => !(await page.locator(".console").count()));
      calls.length = 0;
      await draft.fill("/terminal");
      await draft.press("Enter");
      await t.until("/terminal reuses the first existing screen directly", async () =>
        (await shell(1).count()) === 1
        && await shell(1).getAttribute("aria-pressed") === "true"
        && (await shell(2).count()) === 1
        && (await termInput.count()) === 1
        && (await screen()).includes("H3")
        && !(await screen()).includes("SHELLempty"));
      ok("/terminal reuses the first shell with no additional launches",
        calls[0] === "shells" && calls.includes("view") && !calls.includes("open")
        && await draft.inputValue() === "" && !pi.got.length, calls.join());
      await draft.fill("keep this draft");

      await shell(2).click();
      await t.until("second screen is still there", async () => (await screen()).includes("SHELLempty"));
      await focusTerm();
      t.exiting = true;
      await page.keyboard.type("exit");
      await page.keyboard.press("Enter");
      await t.until("dead tab is gone", async () => !(await shell(2).count()) && (await first.isEnabled()));
      t.exiting = false;
      await first.click();
      await t.until("first screen restored", async () => (await screen()).includes("H3") && !(await screen()).includes("SHELLempty"));
      await focusTerm();
      await page.keyboard.type("echo KEEP$n");
      await page.keyboard.press("Enter");
      await t.until("first shell state survives", async () => /(?:^|\n)KEEP3(?:\s|$)/.test(await screen()));

      // History is fetched once, on demand, without sending arrow keys to Bash.
      await page.keyboard.type("printf 'row-%03d\\n' {1..180}");
      await page.keyboard.press("Enter");
      await t.until("output has left the viewport", async () => (await screen()).includes("row-180") && !(await screen()).includes("row-001"));
      const history = page.locator('[data-slot="history"]');
      const wheel = async (lines) => term.evaluate((el, deltaY) => {
        const r = el.getBoundingClientRect();
        return !el.dispatchEvent(new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaMode: 1, deltaY, clientX: r.x + 44, clientY: r.y + 25 }));
      }, lines);
      calls.length = 0;
      ok("the terminal takes the wheel", await wheel(-3));
      await t.until("wheel opens earlier output", async () => await history.count() && await history.evaluate((el) => el.textContent.includes("row-001") && el.scrollTop > 0 && el.scrollTop + el.clientHeight < el.scrollHeight));
      ok("no keys or page navigation", calls.includes("history") && !calls.includes("type") && !calls.includes("scroll") && !pi.got.length, calls.join());
      await page.keyboard.press("Escape");
      await t.until("Escape returns to live", async () => !(await history.count()) && await termInput.evaluate((el) => el === document.activeElement));
      await page.keyboard.press("Shift+PageUp");
      await t.until("keyboard opens scrollback", async () => await history.count() && (await history.textContent()).includes("row-180"));
      await history.evaluate((el) => { el.scrollTop = el.scrollHeight; });
      await t.until("bottom returns to live", async () => !(await history.count()));
      // An isolated full-screen reader requests SGR mouse events, as terminal UIs do.
      await page.keyboard.type(String.raw`stty raw -echo; printf '\033[?1049h\033[?1000h\033[?1006hREADY-%s\r\n' wheel; IFS= read -rt 20 -d M ev; printf '\033[?1006l\033[?1000l\033[?1049l'; stty sane; printf 'button-%s\n' ` + '"${ev:3:2}"');
      await page.keyboard.press("Enter");
      await t.until("application ready", async () => (await screen()).includes("READY-wheel"));
      calls.length = 0;
      await wheel(-1);
      await t.until("wheel up reaches the application once", async () => (await screen()).includes("button-64"));
      ok("application scroll does not ask for shell history", calls.filter((a) => a === "scroll").length === 1 && !calls.includes("history"), calls.join());

      // Full column height on desktop, Expand/Restore, and resize propagation via stty.
      const desktop = await page.evaluate(() => {
        const panel = document.querySelector(".console").getBoundingClientRect();
        const box = document.querySelector(".console .xterm").getBoundingClientRect();
        return { panelW: panel.width, panelH: panel.height, termW: box.width, termH: box.height, vh: innerHeight };
      });
      ok("terminal fills desktop column height", desktop.termH > desktop.vh * 0.55 && desktop.panelH > desktop.vh * 0.75, JSON.stringify(desktop));

      const sttySize = async (tag) => {
        await page.keyboard.type(`echo ${tag}:$(stty size)`);
        await page.keyboard.press("Enter");
        let size = null;
        const re = new RegExp(`${tag}:(\\d+)\\s+(\\d+)`);
        await t.until(`stty size (${tag})`, async () => {
          const m = re.exec(await screen());
          if (m) size = [Number(m[1]), Number(m[2])];
          return Boolean(size);
        });
        return size;
      };
      const s1 = await sttySize("S1");
      // tmux can resize its grid a quarter second before it delivers SIGWINCH to the PTY.
      const { sock, pid, started } = tracked[0];
      const tty = execFileSync(join(home.env.PATH, "tmux"), ["-S", sock, "display-message", "-p", "-t", "%0", "#{pane_tty}"], { env: home.env, timeout: 3000 }).toString().trim();
      if (!/^\/dev\/pts\/\d+$/.test(tty)) throw new Error("expected a private PTY");
      const toolbarSize = programs.getByLabel("Terminal text size");
      const settingsSize = page.getByLabel("Terminal text", { exact: true });
      const terminalSize = async (label, tag, toolbar = false) => {
        if (toolbar) { await shellSettings.click(); await toolbarSize.selectOption({ label }); await page.keyboard.press("Escape"); }
        await openSettings(page);
        if (!toolbar) await settingsSize.selectOption({ label });
        ok(`both controls show ${label}`, await settingsSize.inputValue() === await toolbarSize.inputValue());
        await page.keyboard.press("Escape");
        await focusTerm();
        await t.until(`the PTY refits at ${label}`, async () => {
          const n = await rows.locator(":scope > div").count();
          if (!(label === "100%" ? n === s1[0] : n > 0 && n < s1[0]) || procStart(pid) !== started) return false;
          return parseInt(execFileSync(stty, ["-F", tty, "size"], { timeout: 1000 }).toString(), 10) === n;
        });
        return sttySize(tag);
      };
      const larger = await terminalSize("140%", "LARGE");
      ok("larger terminal letters mean fewer rows and columns", larger[0] < s1[0] && larger[1] < s1[1]);
      const restored = await terminalSize("100%", "NORMAL", true);
      ok("reset restores the terminal geometry", restored.join() === s1.join(), `${restored} vs ${s1}`);

      const consoleEl = page.locator(".console");
      await consoleEl.getByRole("button", { name: "Expand" }).click();
      const restore = consoleEl.getByRole("button", { name: "Restore" });
      await t.until("Expand switches to Restore and widens panel", async () => (await restore.count()) === 1
        && (await consoleEl.evaluate((e) => e.getBoundingClientRect().width)) > desktop.panelW + 80);
      await sleep(250);
      await focusTerm();
      const s2 = await sttySize("S2");
      ok("Expand propagates wider cols via stty", Boolean(s1 && s2 && s2[1] > s1[1]), `${s1} -> ${s2}`);

      await restore.click();
      const expand = consoleEl.getByRole("button", { name: "Expand" });
      await t.until("Restore switches back to Expand", async () => (await expand.count()) === 1
        && Math.abs((await consoleEl.evaluate((e) => e.getBoundingClientRect().width)) - desktop.panelW) < 40);
      await sleep(250);
      await focusTerm();
      const s3 = await sttySize("S3");
      ok("Restore propagates narrower cols via stty", Boolean(s2 && s3 && s3[1] < s2[1]), `${s2} -> ${s3}`);

      await page.setViewportSize({ width: 1100, height: 650 });
      await t.until("terminal shrinks with viewport", async () => (await term.boundingBox())?.height < desktop.termH - 100);
      await sleep(250);
      await focusTerm();
      const s4 = await sttySize("S4");
      ok("viewport resize propagates via stty", Boolean(s3 && s4 && s4[0] < s3[0]), `${s3} -> ${s4}`);

      await page.setViewportSize({ width: 320, height: 420 });
      await shellSettings.click();
      await toolbarSize.selectOption({ label: "140%" });
      ok("the phone shell toolbar keeps the selected size and buttons in view", await programs.evaluate((bar) =>
        bar.scrollWidth <= bar.clientWidth && bar.querySelector(".shells").clientWidth > 48 && bar.querySelector("select").value === "1.4"));
      await programs.locator("summary").click();
      const help = await programs.locator('.shell-menu').boundingBox();
      ok("terminal help fits the short viewport", help.x >= 0 && help.x + help.width <= 320 && help.y + help.height <= 420, JSON.stringify(help));
      await programs.locator("summary").click();
      await toolbarSize.selectOption({ label: "100%" });
      await page.keyboard.press("Escape");
      await sleep(250);
      await focusTerm();
      ok("conversation draft is unaffected", (await draft.inputValue()) === "keep this draft" && !pi.got.length);
      const shared = [];
      const captureShare = async (route) => {
        shared.push(route.request().postDataJSON());
        await route.fulfill({ json: { result: "refused", why: "test refusal" } });
      };
      await page.route("**/sessions/*/send", captureShare);
      await page.keyboard.type("echo SNAP-$((4*7))");
      await page.keyboard.press("Enter");
      await t.until("sample to share is visible", async () => (await screen()).includes("SNAP-28"));
      const share = programs.locator(".share-screen");
      await shellSettings.click();
      await share.click();
      const excerpt = page.locator("#desk .shell-excerpt");
      await t.until("the local preview is live and strips SGR", async () => (await excerpt.inputValue()).includes("SNAP-28") && !(await excerpt.inputValue()).includes("\x1b"));
      const shareOnce = page.getByRole("button", { name: "Send snapshot to Pi" });
      ok("no send until frozen", await shareOnce.isDisabled() && !shared.length && !pi.got.length);
      await page.keyboard.press("Escape");
      await shellSettings.click();
      await share.click();
      await page.getByRole("button", { name: "Freeze and edit" }).click();
      await excerpt.fill(" \n  ");
      ok("empty snapshot cannot be sent", await shareOnce.isDisabled() && (await page.locator("#desk").innerText()).includes("No terminal text"));
      await excerpt.fill(("한".repeat(87) + "\n").repeat(1000));
      ok("quote prefixes count toward the UTF-8 limit", await shareOnce.isDisabled() && (await page.locator("#desk").innerText()).includes("Over limit by") && !shared.length);
      await excerpt.fill("!not-a-command\nSHARE-ONCE-442");
      await page.getByLabel("Question for Pi").fill("Check this output");
      await shareOnce.click();
      await t.until("one explicit share", async () => shared.length === 1);
      await t.until("refusal stays separate from the draft", async () => (await page.locator(".write .word").textContent()).includes("test refusal"));
      ok("only edited text in a quoted message, no stored screen", shared[0].text.startsWith("Terminal snapshot · Check this output")
        && shared[0].text.endsWith("> !not-a-command\n> SHARE-ONCE-442") && !shared[0].text.includes("SNAP-28") && !pi.got.length
        && (await draft.inputValue()) === "keep this draft" && !await page.evaluate(() => /SHARE-ONCE-442|SNAP-28/.test(JSON.stringify([localStorage, sessionStorage]))));
      await page.unroute("**/sessions/*/send", captureShare);
      await focusTerm();

      t.exiting = true;
      await page.keyboard.type("exit");
      await page.keyboard.press("Enter");
      await t.until("private terminal process exits", async () => tracked.length > 0 && tracked.every(({ pid, started }) => procStart(pid) !== started));
      await t.until("exited shell leaves the screen", async () => !(await term.count()));
      t.exiting = false;

      // /terminal on an empty list starts one shell immediately without a second click.
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.locator(".console .dismiss").click();
      await t.until("panel closes after exit", async () => !(await page.locator(".console").count()));
      calls.length = 0;
      await draft.fill("/terminal");
      await draft.press("Enter");
      await t.until("/terminal starts a shell on an empty list", async () => (await termInput.count()) === 1 && (await rows.count()) === 1);
      ok("/terminal launches one shell after discovery, ready to type",
        calls.slice(0, 2).join() === "shells,open" && await termInput.evaluate((el) => el === document.activeElement)
        && await draft.inputValue() === "" && !pi.got.length, calls.join());
      await newShell.click();
      await t.until("second tab active", async () => await shell(2).getAttribute("aria-pressed") === "true");
      trackSockets(home, tracked);
      const close = (n) => programs.getByRole("button", { name: `Close terminal ${n}`, exact: true });
      const showing = (n) => close(n).evaluate((e) => getComputedStyle(e).opacity === "1");
      await shell(2).hover();
      ok("only hovered tab shows ×", await showing(2) && !(await showing(1)));
      await close(2).click();
      await t.until("closing the selected shell reconnects its neighbour", async () =>
        !(await close(2).count()) && await first.getAttribute("aria-pressed") === "true" && await termInput.count() === 1);
      // The answer to a key comes only after another shell is chosen: the first can still be closed.
      let late = 0;
      const slow = async (route) => {
        if (late || route.request().postDataJSON().action !== "type") return route.fallback();
        late = 1; const response = await route.fetch(); await sleep(500); await route.fulfill({ response }); late = 2;
      };
      await page.route("**/projects/*/terminal", slow);
      await termInput.focus(); await page.keyboard.type("x");
      await t.until("a key is on its way", async () => late === 1);
      await newShell.click();
      await t.until("replacement selected", async () => await shell(2).getAttribute("aria-pressed") === "true");
      ok("its answer came late", late === 2); await page.unroute("**/projects/*/terminal", slow);
      trackSockets(home, tracked);
      await shell(1).focus();
      ok("keyboard focus reveals ×", await showing(1));
      await page.keyboard.press("Tab");
      ok("Tab reaches the inactive shell close button", await close(1).evaluate((el) => el === document.activeElement));
      await page.keyboard.press("Enter");
      await t.until("closing an inactive tab preserves the selection", async () => !(await close(1).count()) && await shell(2).getAttribute("aria-pressed") === "true");
      ok("keyboard focus returns to the selected shell tab", await shell(2).evaluate((el) => el === document.activeElement));
      await shell(2).hover();
      await close(2).click();
      await t.until("closing the last tab dismisses the panel", async () => !(await page.locator(".console").count()));
      await t.until("private shells really ended", async () => tracked.length === 5 && tracked.every(({ pid, started }) => procStart(pid) !== started));
      ok("one close per click, no replacement launch", calls.filter((a) => a === "close").length === 3 && calls.filter((a) => a === "open").length === 3, calls.join());
    } finally {
      opt.socket = wasSocket;
      if (home) {
        trackSockets(home, tracked);
        cleanTmux(home, tracked, "SIGTERM");
        if (tracked.some(({ pid, started }) => procStart(pid) === started)) {
          await sleep(150);
          cleanTmux(home, tracked, "SIGKILL");
        }
      }
    }
    return [home, f];
  },
};

const procStart = (pid) => {
  try { return readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1).split(" ")[19] ?? null; }
  catch { return null; }
};
const killIfSame = (pid, started, sig = "SIGTERM") => {
  if (pid > 1 && started && procStart(pid) === started) {
    try { process.kill(pid, sig); } catch {}
  }
};
function tmuxSockets(home) {
  const found = [];
  const root = home.env.TMUX_TMPDIR;
  let dirs = [];
  try { dirs = readdirSync(root).filter((d) => d.startsWith("tmux-")); } catch { return found; }
  for (const d of dirs) {
    const at = join(root, d);
    try { for (const name of readdirSync(at)) found.push(join(at, name)); } catch {}
  }
  return found;
}
function trackSockets(home, tracked) {
  const tmux = join(home.env.PATH, "tmux");
  for (const sock of tmuxSockets(home)) {
    if (tracked.some((p) => p.sock === sock)) continue;
    try {
      const pid = Number(execFileSync(tmux, ["-S", sock, "display-message", "-p", "#{pid}"], { env: home.env, timeout: 3000, stdio: ["ignore", "pipe", "ignore"] }).toString().trim());
      const started = Number.isInteger(pid) && pid > 1 ? procStart(pid) : null;
      if (started) tracked.push({ sock, pid, started });
    } catch {}
  }
}
function cleanTmux(home, tracked, sig) {
  const tmux = join(home.env.PATH, "tmux");
  for (const { sock, pid, started } of tracked) {
    if (procStart(pid) !== started) continue;
    try { execFileSync(tmux, ["-S", sock, "kill-server"], { env: home.env, timeout: 3000, stdio: "ignore" }); } catch {}
    killIfSame(pid, started, sig);
  }
}

function keyboardView(page, height, top = 0) {
  return page.evaluate(([height, top]) => {
    delete visualViewport.height; delete visualViewport.offsetTop;
    if (height) {
      Object.defineProperty(visualViewport, 'height', { configurable: true, value: height });
      Object.defineProperty(visualViewport, 'offsetTop', { configurable: true, value: top });
    }
    visualViewport.dispatchEvent(new Event('resize'));
  }, [height, top]);
}

/// A page that shows an open conversation, for a login that may write.
async function splitAction(page, selector = '.split-board') {
  await page.locator('.split-bar [aria-haspopup=dialog]').click({timeout:4000});
  await page.locator('#desk .split-options').locator(selector).click({timeout:4000});
}

/// Opens the settings. On a phone they stand at the end of the drawer.
const openSettings = async (page) => {
  if (!await page.locator(".settings").isVisible()) await page.locator(".switcher").click();
  await page.locator(".settings").click();
  await page.locator("#desk .settings-sheet").waitFor();
};

async function talking(browser, { terminal = false, together = false, touch = false } = {}) {
  const home = new Home({ terminal });
  const one = home.repo("shop");
  home.oms(one, "run", "Review the parser", "--provider", "codex");
  const code = await home.up(...(terminal ? ["--terminal"] : []));
  const pis = [];
  const f = await front(home, pis);
  const t = await Tab.open(browser, f.base, code, { hasTouch: touch });
  const project = (await t.api("/projects")).projects[0].id;
  const { pi, other } = talks(home, one, project);
  if (together) other.put({ directory: one, project_id: project });
  pis.push(pi, other);
  pis.forEach(f.join);
  t.pis = pis;
  await t.go("#/session/s-open");
  await t.says("Which file is it?", "the conversation");
  return { home, f, t, pi, pis, one, project };
}

// ---- All of it

async function run(names) {
  if (!opt.playwright) throw new Error("say where playwright-core is: --playwright DIR");
  const pw = createRequire(join(resolve(opt.playwright), "x.js"))("playwright-core");
  if (opt.out) mkdirSync(opt.out, { recursive: true });
  const browser = await pw[opt.browser].launch();
  for (const name of names) {
    const began = Date.now();
    const [had, n] = [bad.length, good];
    let used = [];
    try { used = await PARTS[name](browser); } catch (e) { ok(`${name} goes to its end`, false, e.stack); }
    const [home, f] = used;
    for (const t of tabs) {
      t.quiet = true;
      // Finish in-flight mock responses before closing their request context.
      await t.page?.unrouteAll({ behavior: 'wait' });
      await t.context?.close();
    }
    f?.close();
    await home?.down();
    if (home) rmSync(home.dir, { recursive: true, force: true });
    console.log(`${bad.length === had ? "ok  " : "FAIL"} ${name}: ${good - n} right, ${bad.length - had} wrong, ${((Date.now() - began) / 1000).toFixed(1)} s`);
  }
  await browser.close();
}

if (asked.length === 1) {
  // A run that is broken off, or fails half way, leaves nothing running.
  process.on("exit", () => { for (const h of homes) { h.cleanup?.(); h.server?.kill("SIGKILL"); rmSync(h.dir, { recursive: true, force: true }); } });
  for (const s of ["SIGINT", "SIGTERM"]) process.on(s, () => process.exit(1));
  await run(asked);
  process.exit(bad.length ? 1 : 0);
}
// Each part by itself: a slow one holds up no other.
const parts = asked.length ? asked : Object.keys(PARTS).filter((p) => p !== "terminal");
const codes = await Promise.all(parts.map((name) => new Promise((done) =>
  spawn(process.execPath, [fileURLToPath(import.meta.url), ...process.argv.slice(2).filter((a) => !asked.includes(a)), name], { stdio: "inherit" }).once("exit", done))));
process.exit(codes.some(Boolean) ? 1 : 0);
