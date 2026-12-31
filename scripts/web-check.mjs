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
  home.copy(ids.asked, ids.live, { status: "running", action: "delegate", provider: "claude", model: "test-writer", served_model: null, task: "Write the tests", session: "s-open", finished_at: null, created_at: Math.floor(Date.now() / 1000), started_at: Math.floor(Date.now() / 1000), activity: "reads a.txt", summary: "", owner: { pid: process.pid, started: mine } });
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
    return { entries: this.entries.slice(begin, end), more: begin > 0 && (lost || !after) ? this.entries[begin].id : null, reset: Boolean(lost), live: this.live, tools: this.tools, sent: this.sent.slice(-32) };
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
      if (t.exiting && m.location().url.endsWith("/terminal") && /\b404\b/.test(m.text())) return; // view after exit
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
            "is too small to touch": wide < 1000 ? told(all("button, select, textarea, input:not([type=checkbox]), nav a, a.row, summary, .head a").filter((e) => at(e).height < 40 && !e.closest(".chunk"))) : "",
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

const PARTS = {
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
      { key: "claude", runs: 12, unmeasured: 12 }, { key: "agy", runs: 6, unmeasured: 6 }];
    await t.page.route("**/api/v1/usage*plans=1", (r) => r.fulfill({ json: { plans, unreported: [], summary: { groups, quota: [] } } }));
    await t.go("#/");
    await t.says(/a-cluster: partition old is closed; n4 is down/, "what of a cluster is out of service");
    await t.until("weekly chart shows recorded runs, not tokens", async () => (await t.page.locator(".run-ring").textContent()) === "36");
    ok("three provider segments", await t.page.locator(".run-ring circle").count() === 3);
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
      const first = await t.page.locator(".first .wait").first().boundingBox();
      await t.page.locator(".links").waitFor({ state: "visible" });
      const foot = (await t.page.locator(".links").boundingBox()).y;
      ok(`on a phone of ${width} the first decision is on the first screen`, first.y + first.height < foot, `${first.y} + ${first.height}, ${foot}`);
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
    let jobs = [job("fold", "running"), job("wait1", "queued", { why: "waits: QOSMaxGRESPerUser" }), job("wait2", "queued"), job("sweep", "running", { machine: "far-away", project_id: id(third) }), job("train", "failed", { live: false, project_id: id(one), why: "exit 1: out of memory" })];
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
          const [rows, wires] = [[...document.querySelectorAll(".flow .work")], [...document.querySelectorAll(".wires a")]];
          const places = [...document.querySelectorAll(".place")].map(at);
          return !rows.length || rows.length !== wires.length ? ["a line is missing"] : wires.flatMap((a, i) => {
            const wire = a.querySelector(".wire");
            const m = wire.getScreenCTM();
            const [from, to] = [0, wire.getTotalLength()].map((n) => { const p = wire.getPointAtLength(n); return [p.x * m.a + m.e, p.y * m.d + m.f]; });
            const row = at(rows[i]);
            return a.dataset.key === rows[i].dataset.key && Math.abs(from[0] - row.right) < 2 && Math.abs(from[1] - (row.top + row.bottom) / 2) < 2
              && places.some((p) => Math.abs(to[0] - p.left) < 2 && to[1] > p.top && to[1] < p.bottom) ? [] : [`${a.dataset.key}: ${from} to ${to}`];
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
    ok("two commands and two waiting jobs are one row each, and the rest of a project is a number", /2 commands/.test(words) && /2 jobs\s+queued/.test(words) && /and 2 more/.test(words), words);
    const lit = () => page.evaluate(() => [...document.querySelectorAll(".flow.lit .work.on")].map((e) => e.dataset.key));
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
    // That Pi is closed before they are sent.
    pis.splice(2, 1)[0].leave?.();
    t.quiet = true; // 404
    await page.reload();
    await t.until("the words outlive its conversation", async () => (await t.main()).includes("not open in any Pi") && (await t.main()).includes("Then go on."));
    await t.look("main-left", null, sizes);
    t.quiet = false;
    await page.click('button:text-is("Take your words to the project")');
    await t.until("and wait in its project", async () => (await t.text(".offer")).includes("Then go on."));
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
    await t.until("long names", async () => (await page.locator(".place").count()) === 8);
    await joined("long names");
    await t.look("main-long", null, sizes);

    // Nothing at work is one line. Who only reads is offered no question.
    [live, jobs] = [[], []];
    for (const remaining of pis.splice(0)) remaining.leave?.();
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

  /// The conversation: how it grows, who reads above, what is typed.
  async agents(browser) {
    const { home, one, ids } = seeded();
    const group = "gtest";
    home.copy(ids.failed, "rfailed", { session: "s-open", task: "Check imports", group, provider: "codex", model: "review-fast", served_model: null });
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
    ok("group, activity and failures", ["Team", "Check imports", "failed", "Check build", "check failed", "Write the tests", "reads a.txt", "running"].every((s) => panel.includes(s)) && !panel.includes("A different session"), panel);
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
    pi.control = ({ post }) => {
      const roster = { from, members: [member], limited: false };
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
    await views.getByText("Insights").click();
    const insights = page.locator(".insights");
    await insights.waitFor();
    ok("outcomes and membership are scoped to this session", await insights.locator(".team-tree a").count() === 4 && (await insights.innerText()).includes("3/4 ended"));
    if (opt.out) await page.screenshot({ path: join(opt.out, "agent-insights.png") });
    await insights.getByText("Review results").click();
    await page.getByText("Clear selection", { exact: true }).click();
    ok("review requires a selection", await page.getByText("Review selected", { exact: true }).isDisabled());
    await page.getByText("First 8 failures", { exact: true }).click();
    ok("only failures and failed checks are selected", await page.locator(".review-picks input:checked").count() === 2);
    if (opt.out) await page.screenshot({ path: join(opt.out, "agent-selection.png") });
    await page.getByText("Draft retry for selected failures").click();
    await t.until("retry draft excludes active and successful runs", async () => {
      const text = await draft.inputValue();
      return text.includes("rfailed") && text.includes("rverify") && !text.includes("rdocs") && text.startsWith("Do not send");
    });
    await draft.fill("Do not send");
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
    ok("board replaces the duplicate list", !await views.getByText("List").count());
    await page.locator(".agent-search").fill("agy build");
    await t.until("search combines provider and task", () => only("rverify"));
    await page.locator(".agent-search").press("Enter");
    await page.getByRole("button", { name: "All agents" }).click();
    await t.until("keyboard result restores search and focus", async () => await only("rverify") && await agent("rverify").evaluate((a) => a === document.activeElement));
    await page.locator(".agent-search").fill("");
    await page.locator('.stage-picks [data-key="failed"]').click();
    await t.until("one tap isolates failed checks", () => only("rfailed", "rverify"));
    await page.getByText("Clear filters", { exact: true }).click();
    await t.until("clear restores all stages", () => only("rdocs", "rfailed", "rlive1", "rverify"));
    await agent("rverify").waitFor();
    for (const width of [320, 1040, 1440]) {
      await page.setViewportSize({ width, height: 740 });
      const visible = await page.locator(".console-head").evaluate((head) => {
        const labels = [...head.querySelectorAll("[data-tab] span")];
        const limit = head.querySelector(".expand").offsetWidth ? head.querySelector(".expand") : head.querySelector(".dismiss");
        return labels.map((el) => el.innerText).join() === "Agents,Project,Terminal"
          && labels.every((el) => el.offsetWidth && el.offsetTop === labels[0].offsetTop && el.getBoundingClientRect().right <= limit.getBoundingClientRect().left)
          && head.scrollWidth <= head.clientWidth;
      });
      ok(`the panel tabs have room for their names at ${width}`, visible);
      ok(`model names fit the panel at ${width}`, await agent("rverify").locator(".agent-model").evaluate((el) => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth + 1));
    }
    await page.locator('.console [data-tab="project"]').click();
    await t.until("Project shows the current checkout and project link", async () => (await t.text(".console-body")).includes("nothing changed")
      && (await page.locator(`.console-body a[href="#/project/${project}"]`).count()) === 1);
    await page.locator('.console [data-tab="agents"]').click();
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
    await page.locator('.console [data-tab="project"]').click();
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
    // A phone has no room beside it: the panel closes.
    await page.setViewportSize({ width: 360, height: 720 });
    await page.locator('.console button:text-is("Follow up in Pi")').click();
    await t.until("a follow-up is seen in the box at once", async () => !await page.locator(".console").count() && await draft.isVisible() && /Do not send[^]*Follow up on run rfailed/.test(await draft.inputValue()), 1000);
    await page.locator('.top [data-tab="agents"]').click();
    await agent("rfailed").click();
    await page.locator('.console button:text-is("All agents")').click();
    await t.until("the focus goes back to its row", () => page.evaluate(() => document.activeElement.dataset.key === "rfailed"));
    ok("a phone shows how each ended", /check failed/.test(await t.text(".console")));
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
    await page.route("**/runs?session=s-fresh*", (route) => {
      const before = new URL(route.request().url()).searchParams.get("before");
      if (before) older.push(before);
      const card = (i) => ({ ...sample, id: `r${i}`, task: `Task ${i}`, session: "s-fresh" });
      return route.fulfill({ json: before ? { runs: [card(11), card(12)], next: null } : { runs: Array.from({ length: 12 }, (_, i) => card(i)), next: "a.b" } });
    });
    await page.locator('.top [data-tab="agents"]').click();
    await t.until("first board page", async () => await board.locator("a.row").count() === 12);
    await page.locator(".console-body").evaluate((el) => { el.scrollTop = el.scrollHeight; });
    await t.until("scroll appends older cards without replacing or repeating a run", async () => await board.locator("a.row").count() === 13 && await agent("r0").count() && await agent("r12").count());
    ok("one older cursor read", older.join() === "a.b");
    const run = { ...sample, id: "r0", session: "s-fresh", seq: 220, status: "succeeded" };
    await page.route("**/api/v1/runs/r0", (route) => route.fulfill({ json: { run, project_id: project } }));
    await page.route("**/api/v1/runs/r0/events?*", (route) => {
      const after = Number(new URL(route.request().url()).searchParams.get("after"));
      const events = Array.from({ length: Math.min(200, 220 - after) }, (_, i) => ({ seq: after + i + 1, at: 1000, kind: "activity", text: `Event ${after + i + 1}` }));
      return route.fulfill({ json: { events } });
    });
    await agent("r0").click();
    await page.locator('.console a[href$="/activity"]').click();
    await t.until("latest activity page", async () => await page.locator(".console .log li").count() === 200);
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

  async chat(browser) {
    const { home, f, t, pi } = await talking(browser);
    pi.put({ state: "working", compacting: "threshold", context: { used: 90000, window: 100000 } });
    await t.says("Compacting context…", "Pi compacts during a turn");
    await t.look("session", null, [...SIZES, [320, 740], [338, 740], [374, 740], [375, 740]]);
    // Its head is one line; the rest is a press away.
    ok("the session title stays concise beside Agents", (await t.text(".talk > .top h1")).trim() === "fix the greeting" && (await t.text('.top [data-tab="agents"]')).trim() === "Agents" && !await t.page.locator(".talk .title .tile").count(), await t.text(".talk > .top"));
    await t.page.click(".talk .down");
    ok("and in which terminal it is, once pressed", /Model[^]*In a terminal/.test(await t.page.locator("#about:popover-open").innerText()));
    await t.page.keyboard.press("Escape");
    ok("Escape closes that, and the conversation stays", (await t.page.locator("#about:popover-open").count()) === 0 && /#\/session\//.test(t.page.url()), t.page.url());
    const y = () => t.page.evaluate(() => scrollY);
    const { page } = t;
    await page.locator(".talk .context").click();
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
    const states = (await page.locator(".steps button").allInnerTexts()).join();
    ok("steps are one line, which says that one failed", /Ran \d+ commands[^]*failed/.test(states) && (await page.locator(".call:visible").count()) < 3, states);

    for (let i = 0; i < 40; i++) pi.say("assistant", `Line ${i} of a long talk.\n\nWith two parts.`);
    await t.says("Line 39 of");
    ok("the end is followed", (await t.gap()) < 5, await t.gap());
    // A trackpad starts with small deltas. A redraw must not reclaim the bottom
    // between events or each step starts from the same position.
    await page.mouse.move(600, 400);
    const smallSteps = [];
    for (let i = 0; i < 5; i++) {
      await page.mouse.wheel(0, -7);
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => done())))));
      smallSteps.push(await t.gap());
    }
    ok("small upward wheel steps accumulate without snapping back", smallSteps.every((gap, i) => Math.abs(gap - 7 * (i + 1)) < 2), smallSteps.join(", "));
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await t.until("returning to the bottom resumes following", async () => !await page.locator('button.newest').count());
    // Beside a long talk at its end, the panel stands whole in the window.
    await page.locator('.top [data-tab="project"]').click();
    const shut = await page.locator(".console .dismiss").boundingBox();
    ok("the panel can be closed from there", shut.y >= 0 && (await t.gap()) < 5, JSON.stringify(shut));
    await page.locator(".console .dismiss").click();
    // Somebody reads above, with something opened.
    await page.locator(".steps button").first().click();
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
    await page.evaluate(() => sessionStorage.setItem("probe", "1"));
    await t.context.clearCookies();
    pi.touch();
    await t.until("logged out", async () => (await t.text()).includes("Login code"));
    await t.login(home.code("--control"));
    await t.go("#/session/s-open");
    await t.until("and a login", async () => (await box.inputValue()) === "look at a.txt\nand b.txt!!!");
    ok("the storage was cleared by the login, or this proves nothing", await page.evaluate(() => !sessionStorage.getItem("probe")));
    await page.reload();
    await t.until("and a reload after it", async () => (await box.inputValue()) === "look at a.txt\nand b.txt!!!");
    await page.evaluate(() => sessionStorage.setItem("oms-box broken", "{"));
    t.quiet = true;
    await page.click(".menu > summary");
    await page.click("text=Log out");
    await t.until("logged out", async () => (await t.text()).includes("Login code"));
    ok("a logout leaves no text", await page.evaluate(() => sessionStorage.length === 0));
    await t.login(home.code("--control"));
    await t.go("#/session/s-open");
    await t.until("nor does the page know it", async () => (await box.inputValue()) === "");
    pi.put({ auth: "missing", signins: ["openai-codex", "google-ai-ultra", "anthropic"] });
    await box.fill("a draft");
    await page.click('[aria-label="About this conversation"]');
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
    return [home, f];
  },

  async teamdesk(browser) {
    const { home, f, t, pi, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    const names = ['채팅 레이아웃', '배포 검토', '접근성 확인', '모바일 테스트', '도구 패널', '문서 정리'];
    for (let i = 0; i < 6; i++) {
      if (!pis[i]) {
        const peer = new Pi({ ...pi.row, id: `s-team-${i}`, pid: 4550 + i, boot: `aaaaaaa${i}` });
        peer.say('assistant', `진행 사항 ${i}`); pis.push(peer); f.join(peer);
      }
      pis[i].put({ name: names[i], state: i % 2 ? 'working' : 'idle' });
    }
    const terminal = [];
    let seq = 0, cols = 80, rows = 24;
    await page.route('**/projects/*/terminal', (route) => {
      const body = route.request().postDataJSON(); terminal.push(body.action);
      const pane = 'b'.repeat(32);
      if (body.action === 'resize') { seq++; cols = body.cols; rows = body.rows; }
      return route.fulfill({ json: body.action === 'shells' ? { result: 'ok', shells: [{ slot: 1, pane, seq }] } :
        { result: 'ok', pane, seq, screen: 'demo $', program: 'shell', x: 6, y: 0, cols, rows } });
    });
    let goalState = 'active';
    await page.route('**/sessions/s-open?limit=50*', async (route) => {
      const response = await route.fetch(), json = await response.json();
      json.session.goal = { state: goalState, objective: '분할 화면에서 모든 세션의 작업 상태 확인', verified: 2, total: 5, turns: 7, max_turns: 30, max_workers: 3 };
      await route.fulfill({ response, json });
    });
    await page.setViewportSize({ width: 1860, height: 1050 });
    const panes = pis.map(({ row }) => ({ id: row.id, boot: row.boot, project }));
    await page.evaluate((panes) => {
      localStorage.setItem('oms-appearance', JSON.stringify({ lang: 'ko' }));
      sessionStorage.setItem('oms-split-layout', JSON.stringify([{ panes, active: panes[0].id }]));
    }, panes);
    await page.reload();
    const grid = page.locator('.with-splits'), chats = grid.locator('.talk'), tool = grid.locator('.split-tool');
    await t.until('six real chats restored in a 3 by 2 grid', async () => await chats.evaluateAll((els) => els.length === 6 && new Set(els.map((el) => Math.round(el.getBoundingClientRect().x))).size === 3 && new Set(els.map((el) => Math.round(el.getBoundingClientRect().y))).size === 2 && els.every((el) => el.clientHeight > 300 && el.scrollWidth <= el.clientWidth + 1)));
    await t.until('goal is visible without opening agents', async () => (await grid.locator('.chat-goal').innerText()).includes('2/5'));
    await grid.locator('.split-add').click();
    ok('six is the chat cap and no terminal opens automatically', await page.locator('.split-choices select').isDisabled() && !terminal.length);
    await page.keyboard.press('Escape');
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-six.png') });
    await grid.locator('.chat-goal summary').click(); await grid.locator('.chat-goal button').click();
    await t.until('agents dock keeps six chats mounted', async () => await tool.locator('[data-tab=agents][aria-pressed=true]').count() === 1 && await chats.count() === 6);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-dock.png') });
    await tool.locator('.dismiss').click(); await grid.locator('.chat-goal summary').click();
    await grid.locator('.split-board').click();
    const cards = page.locator('.split-roster article');
    await t.until('one board card per session, no tool duplicate', async () => await cards.count() === 6 && (await cards.first().innerText()).includes('2/5'));
    for (let i = 0; i < 2; i++) {
      await cards.nth(i).locator('input').first().fill(names[i]);
      await cards.nth(i).locator('input').last().fill(i ? 'web/ui/app.css' : 'web/ui');
    }
    const draft = cards.nth(1).locator('.tools button').last();
    ok('overlapping folder warns and blocks duplicate draft', await draft.isDisabled() && await cards.locator('.bad').count() === 2);
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-board.png') });
    await cards.nth(1).locator('input').last().fill('docs/web.md'); await draft.click();
    const peer = grid.locator('[data-session=s-other]');
    await t.until('worker request goes only to the chosen draft', async () => (await peer.locator('.write textarea').inputValue()).includes('docs/web.md') && !pis.some((p) => p.got.length));
    await peer.locator('.top [data-tab=agents]').click();
    await t.until('companion also opens its own side panel', async () => await tool.locator('.console').isVisible() && (await tool.getAttribute('aria-label')).includes(names[1]));
    await page.keyboard.press('Control+Backquote');
    await t.until('shortcut opens the companion project terminal', async () => await tool.locator('.share-screen:enabled').count() === 1 && (await tool.getAttribute('aria-label')).includes('shop'));
    await tool.locator('.share-screen').click();
    await page.locator('#desk .shell-excerpt').waitFor({ timeout: 3000 });
    await page.locator('#desk .tools button').first().click();
    await page.locator('#desk .tools button').last().click();
    await t.until('shared terminal text targets companion without its draft', async () => pis[1].got.some((r) => r.text?.includes('demo $') && !r.text.includes('docs/web.md')) && !pi.got.length && (await peer.locator('.write textarea').inputValue()).includes('docs/web.md'));
    await page.keyboard.press('Control+Backquote');
    await t.until('same shortcut closes the terminal', async () => !await tool.count());
    await grid.locator('.split-pane[data-session=s-team-5] .split-remove').click();
    await grid.locator('.split-add').click();
    await page.locator('.split-choices button').first().click();
    await t.until('terminal opens beside five chats only by request', async () => await tool.locator('.term-view').isVisible() && await chats.count() === 5 && terminal.includes('view'));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'split-terminal.png') });
    await tool.locator('.dismiss').click();
    await t.go(`#/project/${project}`);
    await t.until('five chats in project group and one outside', async () => await page.locator('main .split-set a.session').count() === 5 && await page.locator('main a.session').count() === 6);
    await page.setViewportSize({ width: 390, height: 844 });
    if (opt.out) await page.screenshot({ path: join(opt.out, 'project-phone.png') });
    goalState = 'paused';
    await page.locator('main .split-set header a').click();
    await t.until('phone reopens only conversations, never a shell', async () => await chats.count() === 5 && !await tool.count() && await chats.filter({ visible: true }).count() === 1);
    await t.until('paused goal keeps verified progress on a phone', async () => (await grid.locator('.chat-goal.paused summary').textContent()).includes('일시정지') && await grid.locator('.chat-goal progress').evaluate((el) => el.value === 2 && el.max === 5));
    if (opt.out) await page.screenshot({ path: join(opt.out, 'goal-phone.png') });
    await grid.locator('.talk:visible .top [data-tab=agents]').click();
    await t.until('phone panel leaves session tabs usable', async () => await tool.isVisible() && await tool.evaluate((el) => el.getBoundingClientRect().top >= document.querySelector('.split-tabs').getBoundingClientRect().bottom));
    await grid.locator('.split-tabs button').first().click();
    ok('switching back from mobile panel preserves all sessions', await chats.count() === 5 && !await tool.isVisible());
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
    const close = () => dialog.getByRole("button", { name: "Close split chat", exact: true }).click();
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
    await page.reload(); await t.says('Which file is it?');
    await t.until('reload restores layout but not the companion text', async () => await dialog.locator('.split-pane.chosen textarea').inputValue() === '' && await selected.getAttribute('href') === peerHref);
    await main.evaluate((el) => { window.originalComposer = el; });
    await close();
    await t.until('closing split restores both individual sessions', async () => !await group.count() && await page.locator(`#switcher a[href="${peerHref}"], #switcher a[href="#/session/s-open"]`).count() === 2);
    await page.setViewportSize({ width: 390, height: 400 });
    await page.locator('.top .open-split').click();
    await t.until('header split with phone keyboard shows the main chat', async () => await dialog.locator(':scope > .talk').evaluate((el) => el.clientHeight > 110 && el.getBoundingClientRect().bottom <= innerHeight + 1));
    await page.setViewportSize({ width: 390, height: 812 });
    await page.locator('button.switcher').click();
    await grouped.last().click();
    await t.until('phone group switches panes and dismisses the drawer', async () => !await group.isVisible() && await dialog.locator('.split-pane.chosen').isVisible());
    await close();
    await page.setViewportSize({ width: 1440, height: 900 });
    await main.fill("Keep main"); await open();
    const pick = page.locator(".split-choices select"), panels = dialog.locator(":scope > .talk, .split-pane");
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
    await t.until('three narrower panes stack on the right', async () => await layout() === '2x2' && (await left.boundingBox()).height > 750);
    await page.setViewportSize({ width: 1440, height: 900 });
    await addPane(); await pick.selectOption({ index: 1 });
    await t.until('sidebar follows pane additions without duplicates', async () => await grouped.count() === 4 && await page.locator('#switcher .proj-session').count() === 4 && await group.locator('.session-more').count() === 4);
    ok('four panes share the chat area evenly', await layout() === '2x2' && (await left.boundingBox()).height < 450);
    await t.until("four live panes with Markdown", async () => await panels.count() === 4 && await right.locator(".report").count() > 0);
    const working = panels.filter({ hasText: 'Task 1 in progress' }).first();
    ok('working session controls', await working.locator('.write .stop').first().isVisible());
    const steering = [];
    await page.route('**/api/v1/sessions/s-extra-0/send', (r) => { steering.push(r.request().postDataJSON()); return r.fulfill({ json: { result: 'handed' } }); });
    await working.locator('textarea').fill('Guide the running turn'); await working.locator('textarea').press('Enter');
    await t.until('working companion can steer', async () => steering[0]?.target.working && steering[0].when === 'now' && !await working.locator('textarea').inputValue());
    await working.locator('.delivery-more').click(); await working.locator('.delivery-options select').selectOption('after'); await page.keyboard.press('Escape');
    await working.locator('textarea').fill('Then check output'); await working.locator('textarea').press('Enter');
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
    await t.until("split never sends slash commands as prompts", () => send.isDisabled());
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
    await t.until("uncertain sends stay local and locked", async () => await send.isDisabled() && (await right.innerText()).includes("No retry") && await right.locator("textarea").inputValue() === "Do not retry");
    await page.route("**/api/v1/sessions/s-other?limit=50*", (r) => r.fulfill({ json: { session: { ...other.row, boot: "bbbbbbbb" }, entries: [] } }));
    await refreshSplit();
    await t.until("restart freezes the old pane", async () => (await right.innerText()).includes("Session changed") && await right.locator("textarea").evaluate((el) => el.readOnly));
    ok("no repeat after reconnect", sent.length === 2);
    await right.locator('button[aria-label*="Remove"]').click();
    const recovered = dialog.locator('.recovered-draft');
    await addPane(); await pick.selectOption({ value: await pick.locator('optgroup option').getAttribute('value') });
    ok('closed stale draft can only be read, not resent', await recovered.locator('textarea').inputValue() === 'Do not retry' && await recovered.locator('textarea').evaluate((el) => el.readOnly) && (await recovered.innerText()).includes('Check delivery') && !await recovered.getByText('Send').count());
    page.once('dialog', (d) => d.dismiss()); await recovered.getByText('Discard').click();
    ok('cancel retains draft', await recovered.isVisible());
    page.once('dialog', (d) => d.accept()); await recovered.getByText('Discard').click();
    await addPane();
    ok('discard releases closed draft and never sends', !await pick.locator('optgroup').count() && sent.length === 2);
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
      await addPane(); await pick.selectOption({ value: await pick.locator("option").filter({ hasText: "릴리스 검토" }).getAttribute("value") });
      await panels.nth(1).locator('button[aria-label*="빼기"]').click();
    }
    await t.until("Korean pair ready", async () => (await dialog.innerText()).includes("남은 확인 항목") && await grouped.count() === 2 && (await group.innerText()).includes('릴리스 검토'));
    if (opt.out) {
      await page.screenshot({ path: join(opt.out, "split-pair-ko.png") });
      await page.setViewportSize({ width: 1750, height: 850 });
      await addPane(); await pick.selectOption({ index: 1 });
      await t.until('third pane has its own composer', async () => await dialog.locator('.talk .write textarea').count() === 3);
      await page.screenshot({ path: join(opt.out, "split-three-ko.png") });
      await panels.last().locator('.split-remove').click();
      await page.setViewportSize({ width: 1440, height: 900 });
    }
    await dialog.locator('.split-bar > button').last().click();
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
      ok('no automatic cross-project pane; show the chat and available choices', await left.isVisible() && !await group.count() && await pick.isDisabled() === only && await pick.locator('option').count() === (only ? 1 : 2));
      if (only) { ok('no peer is explained', (await pick.innerText()).includes('다른 열린 세션이 없습니다')); await page.keyboard.press('Escape'); }
      else {
        ok('project is visible before opening a companion', (await pick.locator('option').nth(1).innerText()).startsWith('release · '));
        await pick.selectOption({ index: 1 });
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
    await page.locator('#switcher > .split-group .forget-split').click();
    await t.until('dismissing one group leaves the other intact', async () => await group.count() === 1 && await grouped.count() === 2 && await group.locator('a[href="#/session/s-open"]').count() === 1);
    return [home, f];
  },

  async studio(browser) {
    const { home, f, one, t, pi, pis, project } = await talking(browser, { terminal: true, together: true });
    const { page } = t;
    const dialog = page.locator("#desk");
    const choose = (name) => dialog.getByRole("button", { name, exact: true }).first().click();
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
    await open("Project files");
    await choose("a.txt");
    const projectText = dialog.locator("textarea");
    const projectSave = dialog.getByRole("button", { name: "Save to project" });
    ok("unchanged file cannot be saved", await projectSave.isDisabled());
    await projectText.fill("한".repeat(17000));
    ok("file limit counts UTF-8 bytes", await projectSave.isDisabled() && (await dialog.innerText()).includes("Too large"));
    await projectText.fill("Browser edit\n");
    await projectText.press("Control+f");
    const finder = dialog.getByRole("textbox", { name: "Find in file" });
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
    page.once("dialog", (d) => d.accept());
    await projectText.press("Control+s");
    await t.until("owner saves an existing file", async () => readFileSync(join(one, "a.txt"), "utf8") === "Browser edit\n");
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
    await draftField.blur(); // Dismiss the keyboard to expose the phone toolbar.
    await page.locator('.phone-tools').getByRole('button', { name: 'Switch', exact: true }).click();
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
    await choose("Quote change in draft");
    await t.until("quote appends a specific hunk without sending", async () => {
      const text = await draftField.inputValue();
      return text.startsWith("Before review") && text.includes("> diff --git a/a.txt b/a.txt") && text.includes("> @@") && text.includes("> +Browser edit") && !pi.got.length;
    });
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
    await dialog.locator("textarea").first().fill("edited");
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
    const sent = [];
    await page.route("**/api/v1/sessions/*/send", (r) => { sent.push(r.request().postDataJSON()); return r.fulfill({ json: { result: "handed" } }); });
    pis[1].put({ state: "idle", project_id: project, directory: one, model: "second/model" });
    pi.put({ state: "idle", model: "first/model" });
    await page.reload();
    await t.says("Which file is it?");
    await open("Ask two models");
    await dialog.locator("textarea").fill("Compare this question");
    page.once("dialog", (d) => d.accept());
    await choose("Send to both");
    await t.until("two targeted sends", async () => sent.length === 2);
    ok("distinct tokens and models, same prompt", sent[0]?.id !== sent[1]?.id && sent.every((s) => s.text === "Compare this question") && new Set(sent.map((s) => s.target.model)).size === 2);
    await choose("Close");
    const draft = page.locator(".write textarea"); await draft.fill("Preserve this draft");
    const old = page.locator(".entries > .user").last(); await old.hover();
    await old.getByRole("button", { name: "Edit and resend" }).click();
    await dialog.locator("textarea").fill("Edited question");
    page.once("dialog", (d) => d.dismiss()); await choose("Send");
    ok("edited request needs confirmation", sent.length === 2);
    page.once("dialog", (d) => d.accept()); await choose("Send");
    await t.until("edited question sent as one targeted turn", async () => sent.length === 3 && sent[2].target.model === "first/model" && sent[2].text === "Edited question");
    await choose("Close");
    ok("separate draft preserved", await draft.inputValue() === "Preserve this draft");
    await open("Project files"); await choose("a.txt"); await choose("Pin beside chat");
    await t.until("pinned copy is read-only and alongside the draft", async () => (await page.locator(".code-dock pre").textContent()) === "Browser edit\n" && await draft.inputValue() === "Preserve this draft");
    await page.locator('.top [data-tab="agents"]').click();
    await page.locator(".with-console.with-code .console").waitFor();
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
    pi.put({ context: { used: 34000, window: 100000 }, renameable: true });
    pi.say("assistant", "", { calls: [{ name: "read", id: "read1", args: "path: src/hello.ts" }] });
    pi.say("tool", "const greeting = 'hello';", { call: "read1", tool: "read" });
    pi.say("tool", "src/hello.ts:1:2 expected a name", { failed: true, tool: "bash", call: "check" });
    pi.say("assistant", "## Greeting\n\nHere is a shorter example.\n\n```ts\nconst say = 'Hi';\nconsole.log(say);\n```\n\n- [x] Write\n- [ ] Verify", { model: "local/test", tokens: 342, output_tokens: 32, estimated_usd: 0.0123 });
    await t.says("Here is a shorter example.");
    const reply = page.locator(".entries > .assistant").filter({ hasText: "shorter example" });
    await reply.hover();
    await reply.locator('[aria-label="Bookmark message"]').click();
    await reply.locator('[title="Line numbers"]').click();
    ok("numbering preserves the exact source", await reply.locator("pre.numbered").textContent() === "const say = 'Hi';\nconsole.log(say);");
    await reply.locator('[title="Collapse or expand code"]').click();
    ok("a folded block hides the source", !await reply.locator("pre").isVisible());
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
    await dialog.getByRole("checkbox", { name: "Gallery", exact: true }).check(); await choose("Save");
    ok("a favorite moves to the first group only once", await dialog.locator(".tool-group").first().getByText("Gallery", { exact: true }).isVisible() && await dialog.locator('[data-tool="Gallery"]').count() === 1);
    await choose("Close");
    await box.press("Control+/");
    await dialog.locator(".tool-filter input").waitFor();
    ok("tool shortcut opens without changing a draft", await box.inputValue() === "Review @src/hello.ts " && !pi.got.length);
    ok("the session is pinned and a reply bookmarked", (await dialog.innerText()).includes("Unpin session") && (await dialog.innerText()).includes("Bookmarks · 1 loaded"));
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
    await choose("src/hello.ts:1");
    ok("a failed location filters the tree", await dialog.locator('input[type="search"]').inputValue() === "src/hello.ts");
    await choose("hello.ts");
    await t.until("recorded read preview", async () => (await dialog.innerText()).includes("const greeting"));
    const local = join(home.dir, "local-folder");
    mkdirSync(join(local, "src"), { recursive: true });
    writeFileSync(join(local, "src/hello.ts"), "const localVersion = 42;\n");
    writeFileSync(join(local, ".hidden"), "not indexed");
    await dialog.locator('input[type="file"]').setInputFiles(local);
    await choose("hello.ts · local");
    await t.until("a local preview distinguishes source from the recorded read", async () => (await dialog.innerText()).includes("Line 1: const localVersion = 42;"));
    ok("a preview indexes no hidden files and adds no attachments", (await dialog.innerText()).includes("1 local file indexed") && !await page.locator(".write .attached").count());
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
    await dialog.locator("textarea").fill("Project-only reminder");
    await choose("Save");
    await choose("Close");
    await open();
    await choose("Project notes");
    ok("project notes do not replace a draft", await dialog.locator("textarea").inputValue() === "Project-only reminder" && await box.inputValue() === "Review @src/hello.ts ");
    await choose("Close");
    await open();
    await choose("Search open sessions");
    await dialog.locator("input").fill("shorter example");
    await choose("Search");
    await t.until("the current session is searchable", async () => (await dialog.locator("mark").count()) > 0);
    if (!await dialog.locator("mark").count()) throw new Error(await dialog.innerText());
    await dialog.locator("mark").first().click();
    ok("search jumps to its message", await reply.evaluate((e) => e === document.activeElement));
    await open();
    await choose("Outbox");
    for (const text of ["Run checks", "Summarize"]) {
      await dialog.locator("textarea").fill(text);
      await choose("Save");
    }
    await choose("↓");
    await choose("Edit");
    ok("outbox can reorder", await dialog.locator("textarea").inputValue() === "Summarize");
    await dialog.locator("textarea").fill("Summarize in Korean");
    await choose("Update");
    await choose("Add to draft");
    await t.until("outbox appends to an existing draft", async () => (await box.inputValue()).startsWith("Review @src/hello.ts") && (await box.inputValue()).endsWith("Summarize in Korean"));
    await page.setViewportSize({ width: 360, height: 800 });
    ok("no extra toolbar beneath the composer", !await page.locator(".draft-tools").count());
    await open();
    ok("estimate lives in conversation tools", /≈[\d,]+ tokens/.test(await dialog.innerText()));
    await choose("Edit draft");
    await dialog.locator("textarea").fill("한글 초안\nNext line");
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
    await choose("Reading preferences");
    await dialog.locator("select").first().selectOption("ko");
    ok("language switch retains focus", await page.evaluate(() => document.documentElement.lang === "ko" && document.activeElement.dataset.pref === "lang"));
    await choose("닫기");
    await open("대화 도구");
    ok("the tool labels change without rewriting the draft", (await dialog.innerText()).includes("파일 및 변경 사항") && await box.inputValue() === "한글 초안\nNext line");
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-korean.png") });
    await filter.fill("draft");
    ok("English terms match Korean tools", (await dialog.innerText()).includes("초안 편집"));
    if (opt.out) await page.screenshot({ path: join(opt.out, "session-tools-search.png") });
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
    await search.fill("selected text");
    await t.until("mobile search finds a reply", async () => (await page.locator("#quick .hit").count()) === 1);
    await page.locator("#quick .hit").click();
    await t.until("mobile search returns to the conversation", async () => await reply.evaluate((el) => document.activeElement === el));
    ok("the rendered match is highlighted where supported", await page.evaluate(() => !CSS.highlights || CSS.highlights.has("oms-match")));
    ok("search and quote are local and never send", !pi.got.length && await box.inputValue() === "Keep this draft");
    return [home, f];
  },

  /// Many entries, page by page, and how quick the page still is.
  async long(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    for (let i = 0; i < 760; i++) pi.say(i % 3 ? "assistant" : "user", `Entry ${i}: ${"some words of it ".repeat(i % 7)}`, i % 3 === 1 ? { calls: [{ id: `t${i}`, name: "bash", args: "command: ls" }] } : {});
    await t.says("Entry 759");
    const top = (k) => page.evaluate((k) => document.querySelector(`.entries [data-key="${k}"]`).getBoundingClientRect().top, k);
    const held = () => page.locator('.entries > li[data-key]:not([data-key*=" "])').count();
    ok("there is no button for what was before", (await page.locator('button:text-is("Show earlier")').count()) === 0);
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
    await page.setViewportSize(original);
    await picker.locator('[data-field="effort"]').selectOption("high");
    await picker.getByText("Apply", { exact: true }).click();
    await t.until("only the session effort changed", async () => (await chip.getAttribute("title")) === "local/first · effort high" && !await picker.count());
    ok("choice names the model and turn as seen", controls[1].boot === pi.row.boot && controls[1].turn === pi.row.turn && controls[1].from === "local/first" && controls[1].previous === "low" && controls[1].effort === "high");
    await chip.click();
    const modelFilter = picker.getByRole("searchbox");
    await modelFilter.fill("second plan");
    await t.until("model search retains the current option and the match", async () => await picker.locator('[data-field="model"] option').count() === 2);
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
    const [note, edge] = await page.evaluate(() => [".mine .note", ".box"].map((s) => document.querySelector(s).getBoundingClientRect())).then(([a, b]) => [a.bottom, b.top]);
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
    await options.click();
    await t.until("Message options opens a native popover", async () => (await optionsPopover.count()) === 1 && await timing.isVisible());
    ok("timing select offers now and after", (await timing.locator('option[value="now"]').count()) === 1 && (await timing.locator('option[value="after"]').count()) === 1);
    ok("Stop current response is absent without a draft", !(await optionsPopover.locator('button:text-is("Stop current response")').isVisible()));
    await timing.selectOption("after");
    await page.keyboard.press("Escape");
    await t.until("Escape closes Message options and hides timing select", async () => !(await optionsPopover.count()) && !(await timing.isVisible()) && /#\/session\/s-open$/.test(page.url()));
    await box.fill("then commit");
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
    await page.click("text=Put aside");
    await send("what now");
    await t.says("Pi has it.");
    pi.now("unknown");
    await t.says("Not known whether it arrived. If you send it once more, it may arrive twice.");
    await shot("unknown");
    await page.click("text=Put aside");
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
      place: "shop-0", command: "python train.py", started_at: created_at, seen_at: created_at, progress: { state: "lost" }, head: null, changed: 0, commit: null, changed_there: 0, directory: null, computer: null, slurm: null } });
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
    // Words for another run come after those that stand there.
    await t.go(`#/run/${ids.patch}/changes`);
    await t.until("a part can be revised", async () => (await page.locator(".revise:visible").count()) > 0);
    await t.look("revise");
    await page.locator(".revise").first().click();
    await t.until("both stand there", async () => /^Follow up on run .*what of b\.txt\?\n\nRevise file 1 of the patch of run \S+?(, tree \w+)?, @@ -\d\S* \+\d\S* @@: $/.test(await box.inputValue()));
    ok("the end of a long text is in view", await box.evaluate((e) => e.scrollHeight - e.clientHeight - e.scrollTop < 2));
    await t.look("session-asked");
    await t.go("#/run/rfail1");
    await page.click('button:text-is("Ask Pi to try again")');
    await t.until("a failed run is asked for once more", async () => /Run rfail1 failed \(.+\)\. Look at why and try it again\.$/.test(await box.inputValue()));
    await t.go("#/run/mlost1");
    await t.look("remote-lost");
    await page.click('button:text-is("Ask Pi what became of it")');
    await t.until("one that was lost elsewhere is asked about", async () => /Run mlost1 on lab ended without a known result\. .*do not start it again before that is known\.$/.test(await box.inputValue()));
    ok("nothing was sent by itself", !pi.got.length);
    await t.go(`#/project/${project}`);
    ok("the project links it, and opens no second one", (await page.locator(".row.session").count()) === 1 && !(await page.locator('button:text-is("Open Pi here\u2026")').count()), await t.main());
    await t.look("project-open");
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
    ok("a picture that a text names is seen, and one that the conversation holds", (await seen()).join() === "600,600", await seen());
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
    ok("a picture that was made anew is seen as it is now", (await seen()).join() === "600,600,200", await seen());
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
    await page.locator(".phone-tools").getByText("Gallery", { exact: true }).click();
    ok("phone shortcut opens the same gallery", await page.locator("#desk .gallery img").count() >= 3);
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
    await added.first().evaluate((i) => i.decode());
    ok("and made as small as a model looks at", (await added.first().evaluate((i) => `${i.naturalWidth} ${i.naturalHeight}`)) === "2000 1000");
    ok("words that come with a picture of them stay words", await paste(10, 10, "a table"));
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
    await page.click('button:text-is("Back into the box")');
    await t.says("1 of the attachments found no room: at most 6 go with one message.");
    ok("the six attachments that fit are still present", (await added.count()) === 6);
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
    const ring = await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle);
    ok("where the focus is can be seen", ring === "solid", ring);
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
    await page.keyboard.press("Enter");
    await t.until("one long message reaches Pi", async () => pi.got.length > before);
    ok("all 256 KiB arrive intact, once", Buffer.byteLength(long) === 256 * 1024 && pi.got.length === before + 1 && pi.got.at(-1).text === long);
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
    ok("the focus stays", await row.evaluate((e) => e === document.activeElement));
    f.cut(false);
    await t.until("and when it is back", async () => !(await lost()), 40_000);
    ok("the focus stays then too", await row.evaluate((e) => e === document.activeElement));
    await t.go("#/session/s-open");
    await t.until("the text is there", async () => (await box.inputValue()) === "half a thought");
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

  async navigation(browser) {
    const { home, f, t, pi } = await talking(browser);
    const { page } = t;
    const toggle = page.locator(".side-toggle");
    const split = page.locator(".side-resize");
    const width = () => page.locator("#side-nav").evaluate((e) => e.offsetWidth);
    const draft = page.locator(".write textarea");
    await page.locator(".menu > summary").click();
    await page.locator(".menu[open]").waitFor();
    await draft.focus();
    ok("focus leaving settings releases shortcuts", !await page.locator(".menu[open]").count());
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
      await t.until(`navigation fills ${width}px`, () => page.locator("nav.links a").evaluateAll((links) => links.length === 4 && links.every((a) => Math.abs(a.getBoundingClientRect().width - innerWidth / 4) <= 1)));
      if (width === 390 && opt.out) await page.screenshot({ path: join(opt.out, "mobile-tabs.png") });
    }
    ok("no terminal code loaded", !f.told.some(([, path]) => path.includes("/xterm/") || path === "/terminal.js"));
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
    await page.setViewportSize({ width: 390, height: 704 });
    await active.tap();
    const list = page.locator("#desk[open] .question-list");
    await list.waitFor({ timeout: 3000 });
    if (opt.out) await page.screenshot({ path: join(opt.out, "questions-touch.png") });
    const filter = page.getByRole("searchbox", { name: "Search loaded questions" });
    await filter.fill("missing-question");
    ok("filter explains no matches", await page.getByText("No matching questions").isVisible());
    await filter.fill("topic 12:");
    ok("question filter ignores case", await list.locator("button:visible").count() === 1);
    await list.getByText("Topic 12:", { exact: false }).tap();
    await t.until("touch chooses by question text", async () => !await list.count() && (await active.getAttribute("aria-label")).includes("Topic 12:"));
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
    await active.tap();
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
    pi.say("assistant", "[Architecture](docs/architecture.md) · [Pi socket](docs/web.md#the-socket-of-a-pi-session)");
    const link = page.locator(".entries button.preview").filter({ hasText: "Pi socket" });
    await link.waitFor();
    for (const width of [390, 1440]) {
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
    await page.getByRole("button", { name: "Unpin web.md" }).click();
    await architecture.click();
    await t.until("second document retains its own position", async () => doc.evaluate((el) => Math.abs(el.scrollTop - 425) < 2));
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
        ? page.locator(`.console-head [aria-pressed=true][data-tab=${tab}]`).isVisible()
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
    await page.locator(".menu > summary").click();
    await page.keyboard.press("Escape");
    ok("Escape closes Settings without leaving the session", !await page.locator(".menu[open]").count()
      && await page.locator(".menu > summary").evaluate((el) => el === document.activeElement) && page.url().endsWith("/s-a1"));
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
      ok("all session actions in one place", await actions.getByRole("button").count() === 4 && await actions.getByText("Open side by side").isVisible() && await actions.getByText("Rename session").isVisible());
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
      && !(await page.locator('[data-tab="resources"]').count()) && (await page.locator('.console-head [data-tab="terminal"][aria-pressed=true]').count()) === 1);
    await page.keyboard.press("Escape");
    await t.until("Escape closes only the computer popover", async () => !await popup.count() && await page.locator(".console").isVisible());
    await visit(2, null);
    await page.setViewportSize({ width: 360, height: 740 });
    await checkTitle("beta");
    await computer.click();
    await t.until("phone popover fits and the draft remains accessible", async () => popup.evaluate((e) => e.scrollWidth <= e.clientWidth && e.getBoundingClientRect().right <= innerWidth));
    await page.locator(".write textarea").click();
    await t.until("outside click dismisses computer", async () => !await popup.count() && !await page.locator(".console").count());
    await page.setViewportSize({ width: 1440, height: 900 });
    const draft = page.locator(".write textarea");
    await draft.fill("Keep this draft");
    await page.locator('.top [data-tab="project"]').click();
    const split = page.locator('.with-console [role="separator"]');
    await t.until("desktop panel has a draggable divider", async () => await page.locator(".console").isVisible() && await split.isVisible());
    const geometry = () => page.evaluate(() => {
      const chat = document.querySelector(".with-console > .talk").getBoundingClientRect();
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
    await page.locator('.console-head [data-tab="agents"]').click();
    await visit(0, null);
    await visit(1, "agents");
    await page.keyboard.press("Escape");
    await visit(1, null, true);
    // Independent browser preferences, without opening a terminal or sending the draft.
    await draft.fill("Font size draft");
    await page.locator('.top [data-tab="project"]').click();
    const fonts = async () => {
      await page.locator(".console-body .facts dd").first().waitFor();
      return page.evaluate(() => [".entries .words", ".console-body .facts dd"].map((q) => parseFloat(getComputedStyle(document.querySelector(q)).fontSize)));
    };
    const size = async (area, label) => {
      if (!await page.locator(".menu[open]").count()) await page.locator(".menu > summary").click();
      await page.getByLabel(`${area} text`, { exact: true }).selectOption({ label });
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
    if (await page.locator(".menu[open]").count()) await page.locator(".menu > summary").click();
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
        groups: [{ key: "codex", runs: 2, unmeasured: 0, input_tokens: 1200, output_tokens: 300 }],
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
    await computer.click();
    await clusters.click();
    await t.until("Clusters popover fits at 320px", async () => (await clustersPop.count()) === 1 && await fits(clustersPop));
    await t.until("mobile Machines entry is in the popover header", () => clustersPop.locator('.title a[href="#/machines"]').isVisible());
    await page.keyboard.press("Escape");
    await t.until("Escape closes Clusters popover at 320px", async () => !(await clustersPop.count()));
    await computer.click();
    await plans.click();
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
      ok("viewer fits a phone with all four controls", await page.locator(".console-head").evaluate((el) =>
        el.scrollWidth <= el.clientWidth && el.querySelectorAll("[data-tab]").length === 4
        && [...el.querySelectorAll("[data-tab]")].every((b) => b.offsetWidth && b.getBoundingClientRect().right <= el.querySelector(".dismiss").getBoundingClientRect().left)));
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
      await save(page.getByRole("button", { name: "Download table.json", exact: true }), "table.json", bytes);
      ok("direct download uses only a receipt and does not open a panel", !await page.locator(".console").count() && requests.length === 6 && requests.at(-1)[2].download === true
        && Object.keys(requests.at(-1)[2]).sort().join() === "download,id");
      await links.filter({ hasText: "table.json" }).click();
      await page.locator(".document pre").waitFor();
      await save(page.locator(".document button:text-is('Download')"), "table.json", bytes);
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
      const first = programs.getByRole("button", { name: "Shell", exact: true });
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
      const hint = page.locator(".programs + [role=status]");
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
      const newShell = programs.getByRole("button", { name: "New shell" });
      const shell = (n) => programs.getByRole("button", { name: `Shell ${n}`, exact: true });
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

      // Automatic project panel restore (wide reload) must only list, with no start or view.
      calls.length = 0;
      await page.reload();
      await t.says("Which file is it?");
      await t.until("wide reload restores the terminal tab and lists shells without connecting", async () =>
        (await shell(1).count()) === 1
        && (await shell(2).count()) === 1
        && (await page.locator(".term-welcome").count()) === 1
        && (await page.locator(".term-welcome").innerText()).includes("Choose a shell above"));
      ok("automatic restore only lists shells", calls.slice(calls.indexOf("shells")).join() === "shells" && !(await term.count()) && !calls.includes("open"), calls.join());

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
      await t.until("dead tab is gone", async () => !(await shell(2).count()) && (await programs.getByRole("button", { name: "Shell", exact: true }).isEnabled()));
      t.exiting = false;
      await programs.getByRole("button", { name: "Shell", exact: true }).click();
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
      const toolbarSize = programs.getByLabel("Shell text size");
      const settingsSize = page.getByLabel("Terminal text", { exact: true });
      const terminalSize = async (label, tag, toolbar = false) => {
        if (!toolbar) await page.locator(".menu > summary").click();
        await (toolbar ? toolbarSize : settingsSize).selectOption({ label });
        ok(`both controls show ${label}`, await settingsSize.inputValue() === await toolbarSize.inputValue());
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
      await toolbarSize.selectOption({ label: "140%" });
      ok("the phone shell toolbar keeps the selected size and buttons in view", await programs.evaluate((bar) =>
        bar.scrollWidth <= bar.clientWidth && bar.querySelector(".shells").clientWidth > 48 && bar.querySelector("select").value === "1.4"));
      await programs.locator("summary").click();
      const help = await programs.locator("details > div").boundingBox();
      ok("terminal help fits the short viewport", help.x >= 0 && help.x + help.width <= 320 && help.y + help.height <= 420, JSON.stringify(help));
      await programs.locator("summary").click();
      await toolbarSize.selectOption({ label: "100%" });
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
      await share.click();
      const excerpt = page.locator("#desk .shell-excerpt");
      await t.until("the local preview is live and strips SGR", async () => (await excerpt.inputValue()).includes("SNAP-28") && !(await excerpt.inputValue()).includes("\x1b"));
      const shareOnce = page.getByRole("button", { name: "Send snapshot to Pi" });
      ok("no send until frozen", await shareOnce.isDisabled() && !shared.length && !pi.got.length);
      await page.keyboard.press("Escape");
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
      const close = (n) => programs.getByRole("button", { name: `Close shell ${n}`, exact: true });
      const showing = (n) => close(n).evaluate((e) => getComputedStyle(e).opacity === "1");
      await shell(2).hover();
      ok("only hovered tab shows ×", await showing(2) && !(await showing(1)));
      await close(2).click();
      await t.until("closing the selected shell reconnects its neighbour", async () =>
        !(await close(2).count()) && await first.getAttribute("aria-pressed") === "true" && await termInput.count() === 1);
      await newShell.click();
      await t.until("replacement selected", async () => await shell(2).getAttribute("aria-pressed") === "true");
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

/// A page that shows an open conversation, for a login that may write.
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
    for (const t of tabs) { t.quiet = true; await t.context.close(); }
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
