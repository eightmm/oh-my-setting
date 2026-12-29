// The panel beside a conversation: its agents, a project terminal and the host's resources.
// It asks only while it is open and seen, one request at a time, and sends nothing by itself.
import { h, known, some, when } from "./dom.js";
import { get, post, use } from "./api.js";
import { ask, button } from "./act.js";
import { command, facts, live, note, outcome, part, to } from "./parts.js";

const EVERY = 2000;
const PROGRAMS = [["shell", "Shell"], ["claude", "Claude"], ["codex", "Codex"], ["agy", "agy"]];
const KEYS = ["Enter", "Escape", "Up", "Down", "Left", "Right", "Tab", "C-c"];

const size = (mib) => (typeof mib !== "number" ? "unknown" : mib < 1024 ? `${mib} MiB` : `${(mib / 1024).toFixed(1)} GiB`);
const free = (left, all) => `${size(left)} of ${size(all)}`;
const percent = (n) => (typeof n === "number" ? `${n}%` : "unknown");

const TABS = [["agents", "Agents"], ["terminal", "Terminal"], ["resources", "Resources"]];

// Team membership comes from the run, not its provider, timing or task text.
function roster(runs) {
  const teams = new Map();
  for (const run of runs) {
    const key = run.group ? `team ${run.group}` : run.id;
    if (!teams.has(key)) teams.set(key, []);
    teams.get(key).push(run);
  }
  const active = (team) => team.some(live);
  return [...teams.values()].sort((a, b) => Number(active(b)) - Number(active(a))).map((team) => {
    const { group, id } = team[0];
    return h("div.team", { "data-key": group ? `team ${group}` : id },
      group && h("h3", { title: group }, "Team · ", some(team.length, "agent")),
      team.map((r) => h("a.worker", { href: to.run(r.id), "data-key": r.id },
        h("div", null, h("b", null, r.provider || r.action || "Agent"), outcome(r)),
        h("span.task", null, r.task || "No task text"),
        h("div.quiet", null, h("span", null, r.model || r.action), when(r.created_at)),
        live(r) && r.activity && h("span.activity", null, r.activity))));
  });
}

export class Console {
  constructor(draw) {
    this.draw = draw;
    this.open = false;
    this.tab = "terminal";
    this.epoch = 0; // what was asked before a reset is dropped
    this.timer = 0;
    this.flight = null;
    this.project = null;
    this.allowed = false;
    this.heard = () => this.seen();
    this.forget();
    this.host = null;
    this.failed = null;
  }

  forget() {
    this.epoch++;
    this.pane = null;
    this.program = null;
    this.seq = 0;
    this.screen = "";
    this.draft = ""; // only ever here: never stored
    this.busy = false; // from a click to its answer
    this.error = null; // nothing more is sent until the screen was read again
  }

  show(tab) {
    if (!this.open) document.addEventListener("visibilitychange", this.heard);
    this.open = true;
    this.tab = tab;
    this.before = null;
    clearTimeout(this.timer);
    this.draw();
    this.read();
  }

  close() {
    if (this.open) document.removeEventListener("visibilitychange", this.heard);
    this.open = false;
    clearTimeout(this.timer);
    this.forget();
    this.host = null;
    this.failed = null;
  }

  seen() {
    if (document.visibilityState !== "visible") clearTimeout(this.timer);
    else if (!(this.tab === "resources" ? this.failed : this.error)) this.read();
  }

  /// The next look, if there is something to look at. A failure ends it until the user asks.
  schedule() {
    clearTimeout(this.timer);
    if (!this.open || this.tab === "agents" || document.visibilityState !== "visible") return;
    const wanted = this.tab === "resources" ? !this.failed : this.pane && this.allowed && !this.error;
    if (wanted) this.timer = setTimeout(() => this.read(), EVERY);
  }

  /// One request at a time. `send` is called when its turn has come.
  async request(send, took, failed) {
    const epoch = this.epoch;
    while (this.flight) await this.flight;
    if (epoch !== this.epoch) return;
    clearTimeout(this.timer);
    this.flight = Promise.resolve().then(() => epoch === this.epoch && document.visibilityState === "visible" ? send() : null).then((value) => [value], (error) => [null, error]);
    const [value, error] = await this.flight;
    this.flight = null;
    if (epoch === this.epoch) {
      if (error) failed(error);
      else if (value) took(value);
    }
    this.schedule();
  }

  /// Draws at once, and stays at the end of the screen only if the reader was there.
  redraw() {
    const old = document.querySelector(".console-screen");
    const follow = !old || old.scrollHeight - old.scrollTop - old.clientHeight < 8;
    this.draw(true);
    const screen = document.querySelector(".console-screen");
    if (screen && follow) screen.scrollTop = screen.scrollHeight;
    const line = document.querySelector(".console-line");
    if (line && line.value !== this.draft) line.value = this.draft;
  }

  read() {
    if (!this.open || this.tab === "agents" || this.flight || this.busy || document.visibilityState !== "visible") return;
    if (this.tab === "resources") {
      const path = this.project ? `/resources?project=${encodeURIComponent(this.project)}` : "/resources";
      return this.request(() => get(path),
        (host) => { this.host = host; this.failed = null; this.redraw(); },
        (e) => { this.failed = e.message; this.redraw(); });
    }
    if (!this.pane || !this.allowed) return;
    return this.request(() => this.say({ action: "screen", pane: this.pane }),
      (reply) => this.took(reply),
      (e) => { this.error = `The screen could not be read: ${e.message}.`; this.redraw(); });
  }

  async say(value) {
    const reply = await post(`/projects/${encodeURIComponent(this.project)}/terminal`, value, { "X-OMS-Act": "1" });
    if (!reply || typeof reply.pane !== "string" || typeof reply.screen !== "string" || !Number.isSafeInteger(reply.seq)
        || (value.pane && value.pane !== reply.pane) || (value.program && value.program !== reply.program)) throw new Error("the answer of the server cannot be read");
    return reply;
  }

  took(reply) {
    const same = !this.error && reply.screen === this.screen && reply.pane === this.pane && reply.program === this.program;
    this.pane = reply.pane;
    this.seq = reply.seq;
    this.screen = reply.screen;
    this.program = reply.program;
    this.error = null;
    // An unchanged screen is left alone, with what is selected in it.
    if (!same) this.redraw();
  }

  start(program, name) {
    const epoch = this.epoch;
    ask(`Open ${name} in a terminal?`, [
      h("p", null, "This page then acts with the shell authority of your user on the computer that runs OMS: what you send there runs."),
      h("p", null, "Do not enter passwords, keys or other sensitive input."),
    ], "Open terminal", () => {
      if (epoch === this.epoch) this.act({ action: "open", program }, (e) => `The terminal may not have opened: ${e.message}.`);
    });
  }

  /// Sent once. What became of it without an answer is for the user to look up on the screen.
  async act(value, trouble) {
    if (this.busy || !this.allowed || !this.open || !this.project || this.tab !== "terminal") return;
    const opening = value.action === "open";
    if (opening) this.error = null;
    else if (!this.pane || this.error) return;
    const epoch = this.epoch;
    const { pane, seq } = this;
    this.busy = true;
    this.draw();
    await this.request(
      // A look that failed meanwhile holds it back.
      () => (!opening && this.error ? null : this.say(opening ? value : { ...value, pane, seq })),
      (reply) => {
        this.busy = false;
        if (reply.pane !== pane || (value.text !== undefined && value.text === this.draft)) this.draft = "";
        this.error = null;
        this.screen = null; // drawn anew
        this.took(reply);
      },
      (e) => { this.busy = false; this.error = trouble(e); this.redraw(); });
    if (epoch === this.epoch && this.busy) { this.busy = false; this.redraw(); }
  }

  input(part) {
    return this.act({ action: "input", ...part }, (e) => `${e.message}. The input may or may not have reached the terminal: look at the screen before you send it again.`);
  }

  /// `project` is that of the conversation, or null; `allowed` whether this login may use a terminal.
  render(project, allowed, session) {
    if (project !== this.project || Boolean(allowed) !== this.allowed) {
      this.host = this.failed = this.before = null;
      this.project = project;
      this.allowed = Boolean(allowed);
      this.forget();
    }
    if (!this.open) return null;
    const tabs = TABS.map(([tab, text]) =>
      h("button", { type: "button", "aria-pressed": String(tab === this.tab), onclick: () => this.show(tab) }, text));
    return h("div.console", { role: "complementary", "aria-label": "Session tools", "data-key": "console" },
      h("div.console-head", null, h("div.choice", { role: "group", "aria-label": "Panel" }, tabs),
        button("Close", () => { this.close(); this.draw(); })),
      h("div.console-body", { "data-key": this.tab }, this.tab === "agents" ? this.agents(session) : this.tab === "terminal" ? this.terminal() : this.resources()));
  }

  /// Only the visible page joins the same live updates as project history. No pane polling here.
  agents(session) {
    if (!this.project || !session) return note("quiet", "No project is linked to this conversation.");
    const path = `/projects/${encodeURIComponent(this.project)}/runs?session=${encodeURIComponent(session)}`;
    const page = (before) => { this.before = before; this.draw(); };
    const older = this.before ? `&before=${encodeURIComponent(this.before)}` : "";
    return [this.before && button("Latest agents", () => page(null)),
      part(use(path + older), ({ runs, next }) => {
        const mine = runs.filter((r) => r.session === session && !command(r));
        return [h("h2", null, this.before ? "Earlier agents" : "In this session"),
          mine.length !== runs.length && note("warn", "Some records could not be matched to this session."),
          runs.length ? roster(mine) : note("quiet", this.before ? "No earlier agents." : "No subagents yet. Delegated tasks will appear here."),
          next && button("Earlier agents", () => page(next))];
      })];
  }

  terminal() {
    if (!this.project) return note("quiet", "This conversation belongs to no project, so there is no terminal for it.");
    if (!this.allowed) return note("quiet", "This login has no permission to use a terminal. In owner mode, use the owner’s Tailscale HTTPS address and a control login. Otherwise both server and login need --control --terminal.");
    const off = this.busy || Boolean(this.error);
    return [
      h("div.tools", { "data-key": "open" }, PROGRAMS.map(([program, name]) => button(`${name}\u2026`, () => this.start(program, name), this.busy))),
      h("div", { role: "status", "data-key": "told" },
        this.busy && note("quiet", "Sending\u2026"),
        this.error && [note("warn", this.error), this.pane && button("Read the screen again", () => this.read())]),
      this.pane ? [
        h("details", { "data-key": "program" }, h("summary", null, `Running: ${known(this.program)} · host access`),
          h("p", null, "Close leaves it running. Quit the program before logout or attach on the host:"),
          h("code", null, `tmux -L oms-web-${this.pane} attach`)),
        h("pre.console-screen", { tabindex: "0", role: "region", "aria-label": "Terminal screen", "data-key": "screen" }, this.screen),
        // Its key changes with the project, so that no words move from one to another.
        h("form.console-send", { "data-key": `send ${this.pane}`, onsubmit: (e) => { e.preventDefault(); if (this.draft && !off) this.input({ text: this.draft }); } },
          h("input.console-line", { "aria-label": "Line for the terminal", value: this.draft, maxlength: 4000, autocomplete: "off", autocapitalize: "off", autocorrect: "off", spellcheck: "false", oninput: (e) => { this.draft = e.target.value; } }),
          h("button", { type: "submit", "aria-disabled": off ? "true" : null }, "Send")),
        h("div.tools.console-keys", { "data-key": "keys" }, KEYS.map((key) => button(key, () => this.input({ key }), off))),
      ] : h("p.quiet", { "data-key": "none" }, "No terminal is open here. Opening one asks first."),
    ];
  }

  resources() {
    const r = this.host;
    return [
      h("div", { role: "status", "data-key": "told" }, this.failed && [note("warn", `Could not read the resources: ${this.failed}.`), button("Try again", () => this.read())]),
      r && h("b", null, "Host"),
      r ? facts([
        ["CPUs", known(r.cpus)],
        ["Load (1, 5, 15 min)", Array.isArray(r.load) ? r.load.map(known).join(", ") : "unknown"],
        ["Memory available", free(r.available_mib, r.memory_mib)],
        ["Swap free", free(r.swap_free_mib, r.swap_mib)],
        ["CPU pressure", percent(r.cpu_pressure)],
        ["I/O pressure", percent(r.io_pressure)],
      ]) : !this.failed && h("p.quiet", { role: "status" }, "Loading\u2026"),
      r && this.project && [h("b", null, "Project limits"), r.project ? facts([
        ["Scope", r.project.active == null ? "unknown" : r.project.active ? "active" : "idle"],
        ["Pool CPUs", known(r.project.pool_cpus)], ["Project CPUs", known(r.project.project_cpus)],
        ["CPU pressure", percent(r.project.cpu_pressure)],
        ["Memory / cap", free(r.project.memory_current_mib, r.project.memory_max_mib)],
        ["Swap / cap", free(r.project.swap_current_mib, r.project.swap_max_mib)],
        ["Tasks / cap", `${known(r.project.tasks_current)} of ${known(r.project.tasks_max)}`],
      ]) : note("quiet", "No project scope found or the kernel limits are unavailable.")],
    ];
  }
}
