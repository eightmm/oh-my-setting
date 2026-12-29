// The panel beside a conversation: its agents, a project terminal and the host's resources.
// It asks only while it is open and seen, one request at a time, and sends nothing by itself.
import { h, icon, known, some, when } from "./dom.js";
import { get, post, use } from "./api.js";
import { ask, button } from "./act.js";
import { command, facts, live, note, outcome, part, to } from "./parts.js";

const EVERY = 2000;
const PROGRAMS = [["shell", "Shell"], ["claude", "Claude"], ["codex", "Codex"], ["agy", "AGY"]];
const visible = () => document.visibilityState === "visible";
const bytes = new TextEncoder();
const validFrame = (r) => [r.x, r.y, r.cols, r.rows].every(Number.isSafeInteger) && r.x >= 0 && r.y >= 0 && r.x < r.cols && r.y < r.rows
  && r.cols <= 300 && r.rows <= 100 && !/[\x00-\x08\x0b-\x1a\x1c-\x1f\x7f-\x9f]|\x1b(?!\[[0-9;:]{0,64}m)/.test(r.screen);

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
    this.unmount();
    this.busy = false;
    this.error = null;
  }

  unmount() {
    this.display?.dispose();
    this.display = this.slot = this.size = this.frame = null;
    this.keys = "";
    this.idle = 0;
    clearTimeout(this.timer);
  }

  show(tab) {
    if (!this.open) document.addEventListener("visibilitychange", this.heard);
    if (tab !== this.tab) {
      this.unmount();
      this.expanded = false;
    }
    this.open = true;
    this.tab = tab;
    this.before = null;
    clearTimeout(this.timer);
    this.draw();
    this.read();
  }

  close() {
    if (this.open) document.removeEventListener("visibilitychange", this.heard);
    this.open = this.expanded = false;
    this.forget();
    this.host = null;
    this.failed = null;
  }

  seen() {
    if (!visible()) { clearTimeout(this.timer); this.keys = ""; }
    else if (!(this.tab === "resources" ? this.failed : this.error)) this.read();
  }

  /// The next look, if there is something to look at. A failure ends it until the user asks.
  schedule() {
    clearTimeout(this.timer);
    if (!this.open || this.tab === "agents" || !visible() || this.flight) return;
    const resources = this.tab === "resources";
    if (resources ? this.failed : !this.pane || !this.allowed || this.error) return;
    const delay = this.keys || this.size ? 20 : Math.min(1500, 85 * (1 + this.idle));
    this.timer = setTimeout(() => this.read(), resources ? EVERY : delay);
  }

  /// One request at a time. `send` is called when its turn has come.
  async request(send, took, failed) {
    const { epoch, tab } = this;
    if (this.flight) await this.flight;
    if (epoch !== this.epoch || this.flight || tab !== this.tab || !visible()) return;
    clearTimeout(this.timer);
    this.flight = send().then((value) => [value], (error) => [null, error]);
    const [value, error] = await this.flight;
    this.flight = null;
    if (epoch === this.epoch) {
      if (error) failed(error);
      else if (value) took(value);
    }
    this.schedule();
  }

  /// The terminal owns its DOM, including the IME textarea. Morph leaves this slot alone.
  drawn(main) {
    if (!this.open || this.tab !== "terminal" || !this.pane || this.slot) return;
    const slot = main.querySelector('[data-slot="pty"]');
    if (!slot) return;
    this.slot = slot;
    import("./terminal.js").then(({ mount }) => {
      if (slot !== this.slot || !slot.isConnected) return;
      this.display = mount(slot, (data) => this.type(data), (cols, rows) => {
        if (this.frame?.cols === cols && this.frame?.rows === rows && !this.flight) { this.size = null; return; }
        this.size = { cols, rows };
        this.schedule();
      }, (message) => this.warn(message));
      if (this.frame) this.display.paint(this.frame);
    }).catch(() => { if (slot === this.slot) this.warn("Could not load the terminal. Close and reopen the panel."); });
  }

  warn(message) {
    this.error = message;
    this.keys = "";
    clearTimeout(this.timer);
    this.draw();
  }

  type(data) {
    if (!data || !this.pane || this.error || this.busy || !this.allowed || !visible() || this.tab !== "terminal") return;
    if (data.length > 4096 || data.includes("\0") || bytes.encode(this.keys + data).length > 4096) return this.warn("Input too long or invalid. Unsent keys were discarded.");
    this.keys += data;
    this.idle = 0;
    if (this.keys === data) this.schedule();
  }

  read() {
    if (!this.open || this.tab === "agents" || this.flight || this.busy || document.visibilityState !== "visible") return;
    if (this.tab === "resources") {
      const path = this.project ? `/resources?project=${encodeURIComponent(this.project)}` : "/resources";
      return this.request(() => get(path),
        (host) => { this.host = host; this.failed = null; this.draw(); },
        (e) => { this.failed = e.message; this.draw(); });
    }
    if (!this.pane || !this.allowed) return;
    const { pane, seq } = this;
    let value = { action: "view", pane };
    if (!this.error && this.size) {
      value = { action: "resize", pane, seq, ...this.size };
      this.size = null;
    } else if (!this.error && this.keys) {
      // The PTY may flush the rest of the write after an interrupt. Keep later keys separate.
      const end = this.keys.indexOf("\x03") + 1 || this.keys.length;
      value = { action: "type", pane, seq, data: this.keys.slice(0, end) };
      this.keys = this.keys.slice(end); // consumed even if the response never comes
    }
    const writing = value.action !== "view";
    const retry = this.error;
    return this.request(() => this.say(value), (reply) => {
      if (!validFrame(reply) || reply.program !== this.program) return this.warn("Invalid terminal frame.");
      if (!retry && reply.seq !== seq + Number(writing)) return this.warn("The terminal changed elsewhere. Check it before typing.");
      this.seq = reply.seq;
      if (this.tab !== "terminal" || !visible()) return;
      this.frame = reply;
      const changed = this.display?.paint(reply);
      this.idle = changed || writing ? 0 : Math.min(17, this.idle + 1);
      if (retry) { this.error = null; this.draw(); this.display?.focus(); }
    }, (e) => {
      if (e.status === 403 || e.status === 404) {
        this.forget();
        this.warn(e.status === 403 ? "Terminal access is no longer available." : "The terminal ended. Choose a program to start another.");
      }
      else this.warn(`${e.message}. ${writing ? "Input may or may not have reached the terminal. " : ""}Check the screen before continuing.`);
    });
  }

  async say(value) {
    const reply = await post(`/projects/${encodeURIComponent(this.project)}/terminal`, value, { "X-OMS-Act": "1" });
    if (!reply || reply.result !== "ok" || typeof reply.pane !== "string" || typeof reply.screen !== "string" || !Number.isSafeInteger(reply.seq)
        || (value.pane && value.pane !== reply.pane) || (value.program && value.program !== reply.program)) throw new Error("the answer of the server cannot be read");
    return reply;
  }

  start(program, name) {
    const epoch = this.epoch;
    ask(`Open ${name} in a terminal?`, [
      h("p", null, "This page then acts with the shell authority of your user on the computer that runs OMS: what you send there runs."),
      h("p", null, "Do not enter passwords, keys or other sensitive input."),
    ], "Open terminal", () => {
      if (epoch === this.epoch) this.launch(program);
    });
  }

  async launch(program) {
    if (this.busy || !this.allowed || !this.open || !this.project || this.tab !== "terminal") return;
    this.forget();
    const epoch = this.epoch;
    this.busy = true;
    this.draw(true);
    await this.request(() => this.say({ action: "open", program }), (reply) => {
      this.pane = reply.pane;
      this.seq = reply.seq;
      this.program = program;
    }, (e) => this.warn(`The terminal may not have opened: ${e.message}.`));
    if (epoch === this.epoch) { this.busy = false; this.draw(); }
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
    const terminal = this.tab === "terminal";
    const expand = this.expanded ? "Restore" : "Expand";
    return h("div.console", { class: terminal ? `shell-panel${this.expanded ? " expanded" : ""}` : null,
      role: "complementary", "aria-label": "Session tools", "data-key": "console" },
      h("div.console-head", null, h("div.choice", { role: "group", "aria-label": "Panel" }, tabs),
        terminal && h("button.expand", { type: "button", title: expand, "aria-label": expand, onclick: () => {
          this.expanded = !this.expanded; this.draw(); this.display?.focus();
        } }, icon(this.expanded ? "restore" : "expand")),
        h("button.dismiss", { type: "button", title: "Close", "aria-label": "Close", onclick: () => { this.close(); this.draw(); } }, icon("close"))),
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
    return [
      h("div.programs", { role: "group", "aria-label": "Programs", "data-key": "open" }, PROGRAMS.map(([program, name]) =>
        h("button", { type: "button", disabled: this.busy, "aria-pressed": String(this.program === program), onclick: () => {
          if (this.program === program && !this.error) this.display?.focus();
          else this.start(program, name);
        } }, name)),
        this.pane && h("details", { "data-key": this.pane }, h("summary", { "aria-label": "About this terminal" }, icon("more")),
          h("div", null, h("p", null, "Full host access. Closing leaves the program running. Exit before logout or attach on the host:"),
            h("code", null, `tmux -L oms-web-${this.pane} attach`)))),
      this.error && h("div.tty-error", { role: "alert", "data-key": "told" }, this.error,
        this.pane && button("Read the screen again", () => this.read())),
      this.pane ? h("div.term-view", { "data-key": this.pane, "data-slot": "pty", role: "region", "aria-label": "Terminal screen",
        onkeydown: (event) => event.stopPropagation() })
        : h("div.term-welcome", { "data-key": "none" }, icon("terminal"), this.busy ? "Opening…" : "Choose a program above"),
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
