// The panel beside a conversation: its agents, its project, a terminal there and this computer.
// It asks only while it is open and seen, one request at a time, and sends nothing by itself.
import { h, icon, known, some, when } from "./dom.js";
import { post, refresh, use } from "./api.js";
import { button } from "./act.js";
import { here } from "./computers.js";
import { command, facts, live, note, part, project as projectOf, runRow, section, to } from "./parts.js";
import { changes, checkout, goals } from "./project.js";
import { runView } from "./run.js";

const EVERY = 5000;
const PROGRAMS = [["shell", "Shell"], ["claude", "Claude"], ["codex", "Codex"], ["agy", "AGY"]];
const TERMINAL_NOTE = "Runs with your host shell authority. Do not enter passwords, keys, login codes or callback URLs; use the host or SSH terminal for /login.";
const visible = () => document.visibilityState === "visible";
const bytes = new TextEncoder();
const validFrame = (r) => [r.x, r.y, r.cols, r.rows].every(Number.isSafeInteger) && r.x >= 0 && r.y >= 0 && r.x < r.cols && r.y < r.rows
  && r.cols <= 300 && r.rows <= 100 && !/[\x00-\x08\x0b-\x1a\x1c-\x1f\x7f-\x9f]|\x1b(?!\[[0-9;:]{0,64}m)/.test(r.screen);

const size = (mib) => (typeof mib !== "number" ? "unknown" : mib < 1024 ? `${mib} MiB` : `${(mib / 1024).toFixed(1)} GiB`);
const free = (left, all) => `${size(left)} of ${size(all)}`;
const percent = (n) => (typeof n === "number" ? `${n}%` : "unknown");

const TABS = [["agents", "Agents"], ["project", "Project", "projects"], ["terminal", "Terminal"], ["resources", "Computer", "machines"]];
/// Store only the last 100 project choices, never a pane, run, session or terminal contents.
const KEY = "oms-panels";
const MOST = 100;
let kept = new Map();
let unsaved = false; // what could not be written is newer than what is stored
const validId = (id) => typeof id === "string" && id.length > 0 && id.length <= 128;
function takePanels() {
  if (unsaved) return;
  try {
    const raw = localStorage.getItem(KEY);
    const was = raw && raw.length <= 100000 ? JSON.parse(raw) : [];
    if (Array.isArray(was)) kept = new Map(was.slice(-MOST)
      .filter((e) => Array.isArray(e) && validId(e[0]) && TABS.some(([tab]) => tab === e[2]))
      .map(([id, open, tab]) => [id, { open: open === true, tab }]));
  } catch { /* not stored */ }
}
takePanels();
/// Without a project it only writes again what is held, as after a login.
export function keepPanel(project, panel) {
  if (panel) {
    if (!validId(project)) return;
    takePanels(); // another page of this browser may have written
    kept.delete(project);
    kept.set(project, panel);
    if (kept.size > MOST) kept.delete(kept.keys().next().value);
  }
  try {
    localStorage.setItem(KEY, JSON.stringify([...kept].map(([id, { open, tab }]) => [id, open, tab])));
    unsaved = false;
  } catch { unsaved = true; }
}
const wide = matchMedia("(min-width: 1001px)");

// Team membership comes from the run, not its provider, timing or task text. Those that were sent alone stand in one list.
function roster(runs) {
  const teams = Map.groupBy(runs, (run) => run.group ?? "");
  const active = ([, team]) => team.some(live);
  return [...teams].sort((a, b) => Number(active(b)) - Number(active(a))).map(([group, team]) => h("div.team", { "data-key": `team ${group}` },
    group && h("h3", { title: group }, "Team \u00b7 ", some(team.length, "agent")),
    h("div.rows", null, team.map(runRow))));
}

export class Console {
  constructor(draw) {
    this.draw = draw;
    this.open = false;
    this.tab = "agents";
    this.chose = false; // opened or closed by the reader while no project was known
    this.run = null; // {id, view}: the run that is read in the panel
    this.epoch = 0; // what was asked before a reset is dropped
    this.timer = 0;
    this.flight = null;
    this.id = null;
    this.allowed = false;
    this.heard = () => this.seen();
    this.forget();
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
    this.clip = this.hint = null;
    this.keys = "";
    this.idle = 0;
    clearTimeout(this.timer);
  }

  show(tab, restore = false) {
    if (!this.open) document.addEventListener("visibilitychange", this.heard);
    if (tab !== this.tab) {
      this.unmount();
      this.expanded = false;
    }
    this.open = true;
    this.tab = tab;
    this.before = null;
    this.look(null);
    this.chose = !this.id;
    if (!restore) keepPanel(this.id, { open: true, tab });
    this.read();
  }

  /// The project of the conversation, which may come late or change. The panel is then as it was left for
  /// that project, where it does not cover the conversation. True if it was another one.
  of(project) {
    if (project === this.id) return false;
    const chosen = this.chose; // keep an explicit choice made before the project arrived
    if (!chosen) this.close();
    this.id = project;
    this.before = null;
    this.chose = false;
    if (chosen) this.read();
    else {
      takePanels();
      const was = kept.get(project);
      this.tab = was?.tab ?? "agents";
      if (was?.open && wide.matches) this.show(was.tab, true);
    }
    return true;
  }

  /// `told` by the reader, or because the conversation is left.
  close(told) {
    if (this.open) document.removeEventListener("visibilitychange", this.heard);
    if (told) {
      this.chose = !this.id;
      keepPanel(this.id, { open: false, tab: this.tab });
    }
    this.open = this.expanded = false;
    this.run?.view.close();
    this.run = null;
    this.forget();
  }

  /// One step back: from a run to the list, and from there out of the panel.
  back() {
    if (this.run) this.look(null);
    else { this.close(true); this.draw(); }
  }

  /// Reads a run here and not instead of the conversation. Null goes back to the list.
  look(id, tab) {
    if (this.run?.id !== id) {
      this.run?.view.close();
      this.left = this.run?.id;
      const here = () => { if (this.covers) this.close(); this.expanded = false; this.draw(); };
      this.run = id ? { id, view: runView(id, tab, this.draw, here) } : null;
    } else this.run?.view.tab(tab);
    clearTimeout(this.timer);
    this.draw();
    this.run?.view.placed();
    this.schedule();
  }

  /// A press on a run or on a part of it.
  follow(e) {
    const [, id, tab] = /^#\/run\/([^/]+)(?:\/(\w+))?$/.exec(e.target.closest?.("a")?.getAttribute("href") ?? "") ?? [];
    if (!id || e.ctrlKey || e.metaKey || e.shiftKey || e.button) return;
    e.preventDefault();
    this.look(decodeURIComponent(id), tab);
  }

  event(name, e) { this.run?.view.event(name, e); }

  /// Whether it is over the conversation and not beside it.
  get covers() { return this.open && !wide.matches; }

  seen() {
    if (!visible()) { clearTimeout(this.timer); this.keys = ""; this.clip = null; }
    else if (this.tab !== "terminal" || !this.error) this.read();
  }

  /// The next look, if there is something to look at. A failure ends it until the user asks.
  schedule() {
    clearTimeout(this.timer);
    if (!this.open || !visible() || this.flight) return;
    if (this.tab !== "terminal") {
      if (this.tab === "resources" || this.run) this.timer = setTimeout(() => this.read(), EVERY);
    } else if (this.pane && this.allowed && !this.error) {
      this.timer = setTimeout(() => this.read(), this.keys || this.size ? 20 : Math.min(1500, 85 * (1 + this.idle)));
    }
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
    const panel = this.open && main.querySelector(".console-body");
    if (panel && this.run) this.run.view.drawn(panel);
    if (panel && this.placed !== this.run) {
      // The focus goes along: to what was opened, or back to where it was opened from.
      const at = panel.querySelector(this.run ? "h1" : `[data-key="${this.left}"]`);
      if (at || !this.run) this.placed = this.run;
      if (this.run) panel.scrollTo(0, 0);
      at?.focus({ preventScroll: Boolean(this.run) });
    }
    if (!this.open || this.tab !== "terminal" || !this.pane || this.slot) return;
    const slot = main.querySelector('[data-slot="pty"]');
    if (!slot) return;
    this.slot = slot;
    import("./terminal.js").then(({ mount }) => {
      if (slot !== this.slot || !slot.isConnected) return;
      this.display = mount(slot, (data, paste) => this.type(data, paste), (cols, rows) => {
        if (this.frame?.cols === cols && this.frame?.rows === rows && !this.flight) { this.size = null; return; }
        this.size = { cols, rows };
        this.schedule();
      }, (message) => this.pasteHint(message));
      if (this.frame) this.display.paint(this.frame);
    }).catch(() => { if (slot === this.slot) this.warn("Could not load the terminal. Close and reopen the panel."); });
  }

  pasteHint(message) {
    this.clip = null;
    this.hint = message;
    this.draw();
  }

  async paste() {
    if (!this.display || this.clip || this.error || !visible()) return;
    this.display.focus();
    const ticket = this.clip = {};
    let text;
    try { text = await navigator.clipboard.readText(); } catch { /* native paste still works */ }
    // Typing, hiding, switching programs or losing access cancels a pending permission prompt.
    if (ticket !== this.clip) return;
    this.clip = null;
    if (!visible() || !this.slot.contains(document.activeElement)) return;
    if (text === undefined) this.pasteHint("Clipboard unavailable. Use Ctrl+V, ⌘V or your device’s Paste command.");
    else this.display.paste(text);
  }

  warn(message) {
    this.clip = this.hint = null;
    this.error = message;
    this.keys = "";
    clearTimeout(this.timer);
    this.draw();
  }

  type(data, paste = false) {
    if (!data || !this.pane || this.error || this.busy || !this.allowed || !visible() || this.tab !== "terminal") return;
    this.clip = null;
    if (data.length > 4096 || data.includes("\0") || bytes.encode(this.keys + data).length > 4096) {
      if (paste) return this.pasteHint("Paste exceeds the 4,096-byte input limit. Nothing pasted.");
      return this.warn("Input too long or invalid. Unsent keys were discarded.");
    }
    if (this.hint) this.pasteHint(null);
    this.keys += data;
    this.idle = 0;
    if (this.keys === data) this.schedule();
    return true;
  }

  read() {
    if (!this.open || this.flight || this.busy || !visible()) return;
    if (this.tab !== "terminal") {
      if (this.tab === "resources") for (const path of ["/resources", this.limits()]) refresh(path);
      // The page hears of the output of one thing at a time, and that is the conversation.
      else if (this.run && live(use(`/runs/${encodeURIComponent(this.run.id)}`).data?.run ?? {})) this.run.view.event("output", { id: this.run.id });
      return this.schedule();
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
    const reply = await post(`/projects/${encodeURIComponent(this.id)}/terminal`, value, { "X-OMS-Act": "1" });
    if (!reply || reply.result !== "ok" || typeof reply.pane !== "string" || typeof reply.screen !== "string" || !Number.isSafeInteger(reply.seq)
        || (value.pane && value.pane !== reply.pane) || (value.program && value.program !== reply.program)) throw new Error("the answer of the server cannot be read");
    return reply;
  }

  async launch(program) {
    if (this.busy || !this.allowed || !this.open || !this.id || this.tab !== "terminal") return;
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

  /// `allowed` is whether this login may use a terminal.
  render(allowed, session, active) {
    if (Boolean(allowed) !== this.allowed) {
      this.allowed = Boolean(allowed);
      this.forget();
    }
    if (!this.open) return null;
    const terminal = this.tab === "terminal";
    const expand = this.expanded ? "Restore" : "Expand";
    return h("div.console", { class: `${terminal ? "shell-panel" : ""}${this.expanded ? " expanded" : ""}`,
      role: "complementary", "aria-label": "Session tools", "data-key": "console" },
      h("div.console-head", null, this.tabs(active),
        h("button.expand", { type: "button", title: expand, "aria-label": expand, onclick: () => {
          this.expanded = !this.expanded; this.draw(); this.display?.focus();
        } }, icon(this.expanded ? "restore" : "expand")),
        h("button.dismiss", { type: "button", title: "Close", "aria-label": "Close", onclick: () => { this.close(true); this.draw(); } }, icon("close"))),
      h("div.console-body", { "data-key": `${this.tab} ${this.run?.id ?? ""}` }, this[this.tab](session)));
  }

  /// The ways into the panel: in the head of the conversation, and in its own while it is open.
  tabs(active) {
    return h("div.choice.ways", { role: "group", "aria-label": "Panel" }, TABS.map(([tab, text, sign]) =>
      h("button", { type: "button", "data-tab": tab, title: text, "aria-label": tab === "agents" && active ? `${text}, at work` : text, "aria-pressed": String(this.open && tab === this.tab),
        onclick: () => this.show(tab) }, icon(sign ?? tab), h("span", null, text), tab === "agents" && active && h("i.signal"))));
  }

  /// Only the visible page joins the same live updates as project history. No pane polling here.
  agents(session) {
    if (!this.id || !session) return note("quiet", "No project is linked to this conversation.");
    if (this.run) return [
      h("div.tools", null, button("All agents", () => this.look(null)), h("a", { href: to.run(this.run.id) }, "Open as a page")),
      h("div.inside", { onclick: (e) => this.follow(e) }, this.run.view.render())];
    const path = `/projects/${encodeURIComponent(this.id)}/runs?session=${encodeURIComponent(session)}`;
    const page = (before) => { this.before = before; this.draw(); };
    const older = this.before ? `&before=${encodeURIComponent(this.before)}` : "";
    return [this.before && button("Latest", () => page(null)),
      part(use(path + older), ({ runs, next }) => {
        const mine = runs.filter((r) => r.session === session);
        const [agents, commands] = [mine.filter((r) => !command(r)), mine.filter(command)];
        return h("div.inside", { onclick: (e) => this.follow(e) },
          agents.length ? roster(agents) : note("quiet", this.before ? "No earlier agents." : "No subagents yet. Delegated tasks will appear here."),
          commands.length > 0 && section("Commands", null, h("div.rows", null, commands.map(runRow))),
          next && button("Earlier", () => page(next)));
      })];
  }

  terminal() {
    if (!this.id) return note("quiet", "This conversation belongs to no project, so there is no terminal for it.");
    if (!this.allowed) return note("quiet", "This login has no permission to use a terminal. In owner mode, use the owner’s Tailscale HTTPS address and a control login. Otherwise both server and login need --control --terminal.");
    return [
      h("div.programs", { role: "group", "aria-label": "Programs", "data-key": "open" }, PROGRAMS.map(([program, name]) =>
        h("button", { type: "button", disabled: this.busy, "aria-pressed": String(this.program === program), onclick: () => {
          if (this.program === program && !this.error) this.display?.focus();
          else this.launch(program);
        } }, name)),
        this.pane && h("button.paste", { type: "button", title: "Paste text", "aria-label": "Paste text", disabled: Boolean(this.error), onclick: () => this.paste() }, icon("paste")),
        this.pane && h("details", { "data-key": this.pane }, h("summary", { "aria-label": "About this terminal" }, icon("more")),
          h("div", null, h("p", null, TERMINAL_NOTE),
            h("p", null, "Closing leaves the program running. Exit before logout or attach on the host:"),
            h("code", null, `tmux -L oms-web-${this.pane} attach`)))),
      this.hint && h("div.tty-error", { role: "status", "data-key": "hint" }, this.hint),
      this.error && h("div.tty-error", { role: "alert", "data-key": "told" }, this.error,
        this.pane && button("Read the screen again", () => this.read())),
      this.pane ? h("div.term-view", { "data-key": this.pane, "data-slot": "pty", role: "region", "aria-label": "Terminal screen",
        onkeydown: (event) => event.stopPropagation() })
        : h("div.term-welcome", { "data-key": "none" }, icon("terminal"), this.busy ? "Opening…" : "Choose a program above",
            h("p.note.quiet", null, TERMINAL_NOTE)),
    ];
  }

  limits() { return this.id ? `/resources?project=${encodeURIComponent(this.id)}` : "/resources"; }

  /// Its files in Git, its goals and what was changed: the same as on its page.
  project() {
    const p = projectOf(this.id);
    if (!p) return note("quiet", "This conversation belongs to no project.");
    const files = checkout(p);
    return [files && facts([["Files", files]], "wide"), goals(p.id, p.root), changes(p.id, p.root), h("p", null, h("a", { href: to.project(p.id) }, "Open the project"))];
  }

  resources() {
    const { data: r, error } = use(this.limits());
    const list = (all) => (Array.isArray(all) ? all.map(known).join(", ") : "unknown");
    return [
      h("div.rows", null, here()),
      error && note("warn", `Could not read the resources: ${error.message}.${r ? " These numbers are from before." : ""}`),
      r && facts([["Load (1, 5, 15 min)", list(r.load)], ["Swap free", free(r.swap_free_mib, r.swap_mib)],
        ["Pressure", `CPU ${percent(r.cpu_pressure)}, I/O ${percent(r.io_pressure)}`]], "wide"),
      r?.project && section("Limits of the project", null, facts([
        ["Pool CPUs", known(r.project.pool_cpus)], ["Project CPUs", known(r.project.project_cpus)],
        ["CPU pressure", percent(r.project.cpu_pressure)],
        ["Memory / cap", free(r.project.memory_current_mib, r.project.memory_max_mib)],
        ["Swap / cap", free(r.project.swap_current_mib, r.project.swap_max_mib)],
        ["Tasks / cap", `${known(r.project.tasks_current)} of ${known(r.project.tasks_max)}`],
      ], "wide")),
    ];
  }
}
