// The panel beside a conversation: its agents, its project, a terminal there and this computer.
// It asks only while it is open and seen, one request at a time, and sends nothing by itself.
import { count, h, icon, known, some, textSize } from "./dom.js";
import { MESSAGE, download, post, use } from "./api.js";
import { mediaURL } from "./shown.js";
import { button } from "./act.js";
import { here } from "./computers.js";
import { choice, command, doing, facts, flags, live, mark, note, part, project as projectOf, runRow, runStatus, section, to } from "./parts.js";
import { changes, checkout, goals } from "./project.js";
import { runView } from "./run.js";

const EVERY = 5000;
const MAX_SHELLS = 12;
const GAP = 20; // At most 50 scheduled writes/s, under the server's 60.
const TERMINAL_NOTE = "Runs with your host shell authority. Do not enter passwords, keys, login codes or callback URLs; use the host or SSH terminal for /login.";
const visible = () => document.visibilityState === "visible";
const bytes = new TextEncoder();
const validFrame = (r) => [r.x, r.y, r.cols, r.rows].every(Number.isSafeInteger) && r.x >= 0 && r.y >= 0 && r.x < r.cols && r.y < r.rows
  && r.cols <= 300 && r.rows <= 100 && !/[\x00-\x08\x0b-\x1a\x1c-\x1f\x7f-\x9f]|\x1b(?!\[[0-9;:]{0,64}m)/.test(r.screen);

const size = (mib) => (typeof mib !== "number" ? "unknown" : mib < 1024 ? `${mib} MiB` : `${(mib / 1024).toFixed(1)} GiB`);
const free = (left, all) => `${size(left)} of ${size(all)}`;
const percent = (n) => (typeof n === "number" ? `${n}%` : "unknown");

const TABS = [["agents", "Agents"], ["project", "Project", "projects"], ["terminal", "Terminal"]];
/// Store only the last 100 project choices and widths, never a pane, run, session or terminal contents.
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
      .map(([id, open, tab, width]) => [id, { open: open === true, tab, width: Number.isSafeInteger(width) && width > 0 ? width : undefined }]));
  } catch { /* not stored */ }
}
takePanels();
/// Without a project it only writes again what is held, as after a login.
export function keepPanel(project, panel) {
  if (panel) {
    if (!validId(project)) return;
    takePanels(); // another page of this browser may have written
    const was = kept.get(project);
    kept.delete(project);
    kept.set(project, { ...was, ...panel });
    if (kept.size > MOST) kept.delete(kept.keys().next().value);
  }
  try {
    localStorage.setItem(KEY, JSON.stringify([...kept].map(([id, { open, tab, width }]) => (width ? [id, open, tab, width] : [id, open, tab]))));
    unsaved = false;
  } catch { unsaved = true; }
}
const wide = matchMedia("(min-width: 1001px)");
// What the split leaves to each side, where the workspace has room for both.
const LEAST_PANEL = 320;
const LEAST_CHAT = 360;

const groupKey = (run) => run.group || "";
const teamValue = (group) => (group ? `team:${group}` : "alone");
const teamLabel = (group) => (group ? `Team ${group}` : "Sent alone");
function groupsOf(runs) {
  const teams = Map.groupBy(runs, groupKey);
  const active = ([, team]) => team.some(live);
  return [...teams].sort((a, b) => Number(active(b)) - Number(active(a)));
}

// Team membership comes from the run, not its provider, timing or task text. Those that were sent alone stand in one list.
function roster(groups) {
  const liveFirst = (team) => team.toSorted((a, b) => Number(live(b)) - Number(live(a)));
  return groups.map(([group, team]) => h("div.team", { "data-key": `team ${group}` },
    group && h("h3", { title: group }, "Team \u00b7 ", some(team.length, "agent")),
    h("div.rows", null, liveFirst(team).map(runRow))));
}

// Where a run stands, by its status alone: no progress is guessed. What is not listed here is unknown.
const STAGES = [
  ["failed", "Failed", "cross", ["failed", "timed_out", "verification_failed"]],
  ["attention", "Attention", "bang", ["orphaned", "interrupted"]],
  ["working", "Working", "half", ["starting", "running"]],
  ["waiting", "Waiting", "ring", ["queued", "waiting"]],
  ["unknown", "Unknown", "query", []],
  ["stopped", "Stopped", "dash", ["cancelled"]],
  ["succeeded", "Succeeded", "disc", ["succeeded"]],
];
function board(runs) {
  const stages = Map.groupBy(runs, (run) => {
    const status = runStatus(run);
    if (status === "succeeded" && run.undecided) return "attention";
    return STAGES.find(([, , , all]) => all.includes(status))?.[0] ?? "unknown";
  });
  return h("div.swarm", { "data-key": "swarm", role: "group", "aria-label": "Swarm board" }, STAGES.filter(([id]) => stages.has(id)).map(([id, name, shape]) =>
    h("section", { "data-key": `stage ${id}`, "data-stage": id, "aria-label": `${name}, ${some(stages.get(id).length, "agent")}` },
      h("h3", null, mark(shape, name), h("span.quiet", null, count(stages.get(id).length))),
      h("ul", null, stages.get(id).map((run) => {
        const team = teamLabel(run.group);
        return h("li.rows", { "data-key": `card ${run.id}` }, h("p.swarm-id", null, h("span", null, team), h("span", null, `Run ${run.id}`)), runRow(run));
      })))));
}

/// What a panel is about, in one line.
const top = (name, more) => h("div.title.panel-top", null, h("h2", null, name), more);

export class Console {
  constructor(draw) {
    this.draw = draw;
    this.open = false;
    this.tab = "agents";
    this.agentView = "list"; // as long as this page is loaded
    this.team = "";
    this.teamSession = null;
    this.reports = [];
    this.pending = 0;
    this.notice = null;
    this.chose = false; // opened or closed by the reader while no project was known
    this.run = null; // {id, view}: the run that is read in the panel
    this.epoch = 0; // what was asked before a reset is dropped
    this.timer = 0;
    this.flight = null;
    this.id = null;
    this.allowed = false;
    this.heard = () => this.seen();
    this.resized = () => {}; // the conversation got another width by the hand of the reader
    this.loose = undefined; // the chosen width while no project is known
    this.desk = this.watch = this.drag = null;
    this.wrote = -GAP; // kept over shells and panels, as the server's limit is
    this.forget();
  }

  forget(shells = null) {
    this.epoch++;
    this.pane = null;
    this.shells = shells;
    this.unmount();
    this.busy = false;
    this.error = null;
  }

  unmount() {
    this.display?.dispose();
    this.display = this.slot = this.size = this.frame = null;
    this.chooseFirst = false;
    this.insert = this.clip = this.hint = null;
    this.past = this.wheel = null;
    this.focusLive = false;
    this.keys = "";
    this.idle = 0;
    this.sized = false;
    clearTimeout(this.timer);
  }

  show(tab, restore = false) {
    if (!this.open) document.addEventListener("visibilitychange", this.heard);
    if (tab !== this.tab) {
      this.unmount();
      this.expanded = false;
    }
    if (tab === "viewer" && this.tab !== tab) this.previous = this.tab;
    this.open = true;
    this.tab = tab;
    if (this.before) this.team = "";
    this.before = null;
    this.look(null);
    this.chose = !this.id;
    if (!restore && tab !== "viewer") keepPanel(this.id, { open: true, tab });
    // Only a deliberate Terminal selection (including /terminal) may start a shell.
    if (!restore && tab === "terminal" && !this.error) {
      if (!this.pane) return this.firstShell();
      this.display?.focus();
    }
    this.read();
  }

  /// The project of the conversation, which may come late or change. The panel is then as it was left for
  /// that project, where it does not cover the conversation. True if it was another one.
  of(project) {
    if (project === this.id) return false;
    const chosen = this.chose; // keep an explicit choice made before the project arrived
    this.stopDrag();
    this.loose = undefined;
    if (!chosen) this.close();
    this.id = project;
    this.before = null;
    this.team = "";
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
    this.clearReports();
    if (this.open) document.removeEventListener("visibilitychange", this.heard);
    if (told) {
      this.chose = !this.id;
      keepPanel(this.id, { open: false, tab: this.tab });
    }
    this.open = this.expanded = false;
    this.unsplit();
    this.run?.view.close();
    this.run = null;
    this.forget();
  }

  /// The width that was chosen for this project. Without one the panel takes its usual share.
  get splitWidth() { return validId(this.id) ? kept.get(this.id)?.width : this.loose; }

  choose(width) {
    if (!validId(this.id)) this.loose = width;
    else keepPanel(this.id, { open: true, tab: this.tab === "viewer" ? this.previous : this.tab, width });
  }

  /// The least and the most that the panel may take of the workspace. Where that is tight, both sides give.
  bounds() {
    const room = this.space - this.gap;
    const min = Math.min(LEAST_PANEL, Math.floor(room / 2));
    return [min, Math.max(min, Math.floor(room - Math.min(LEAST_CHAT, room / 2)))];
  }

  clamp(width) {
    const [min, max] = this.bounds();
    return Math.round(Math.min(max, Math.max(min, width)));
  }

  /// Whether there is a split to move: measured, and the panel beside the conversation.
  get splits() { return Boolean(this.desk) && wide.matches && !this.expanded && this.space > 0; }

  /// Puts the split in place from what was last measured. It draws nothing and reads no layout.
  fit() {
    if (!this.desk || !wide.matches || !(this.space > 0)) return this.stopDrag();
    this.width = this.clamp(this.drag?.width ?? this.splitWidth ?? Math.max(340, this.space * .46));
    document.documentElement.style.setProperty("--panel-w", `${this.width}px`);
    const handle = this.desk.querySelector(".split-resize");
    if (!handle) return;
    const [min, max] = this.bounds();
    handle.setAttribute("aria-valuemin", String(min));
    handle.setAttribute("aria-valuemax", String(max));
    handle.setAttribute("aria-valuenow", String(this.width));
    handle.setAttribute("aria-valuetext", `${this.width} pixels`);
  }

  /// Follows the workspace that is drawn now, or none.
  split(desk) {
    if (desk !== this.desk) {
      this.unsplit();
      if (!desk || typeof ResizeObserver !== "function") return;
      this.desk = desk;
      // The workspace changes with the window and with the navigation at the left.
      this.watch = new ResizeObserver(([entry]) => {
        this.space = entry.contentRect.width;
        this.gap = parseFloat(getComputedStyle(desk).columnGap) || 0;
        this.fit();
      });
      this.watch.observe(desk);
    }
    const handle = this.desk?.querySelector(".split-resize");
    if (!handle) return;
    // Set here: a redraw leaves them on the node, which its key keeps.
    handle.onpointerdown = (e) => this.startDrag(e);
    handle.ondblclick = () => this.setSplit(undefined);
    this.fit();
  }

  unsplit() {
    this.stopDrag();
    if (!this.desk) return;
    this.watch.disconnect();
    this.desk = this.watch = null;
    this.space = 0;
    document.documentElement.style.removeProperty("--panel-w");
  }

  startDrag(e) {
    if (!this.splits || e.isPrimary === false || (e.pointerType === "mouse" && e.button !== 0)) return;
    this.stopDrag();
    e.preventDefault(); // the focus and the selection stay where they are
    const handle = e.currentTarget;
    const id = e.pointerId;
    const from = e.clientX + this.width;
    const controller = new AbortController();
    const { signal } = controller;
    handle.setPointerCapture(id);
    this.drag = { id, handle, controller, width: this.width, moved: false };
    document.documentElement.dataset.panelResizing = "true";
    handle.addEventListener("pointermove", (ev) => {
      if (ev.pointerId !== id || !this.drag) return;
      const width = this.clamp(from - ev.clientX);
      if (width === this.drag.width) return;
      this.drag.width = width;
      this.drag.moved = true;
      this.fit();
      this.resized();
    }, { signal });
    for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) handle.addEventListener(name, (ev) => {
      if (ev.pointerId === id) this.stopDrag(name === "pointercancel");
    }, { signal });
    addEventListener("blur", () => this.stopDrag(), { signal });
  }

  /// A cancelled drag, or a press that did not move, keeps what was chosen before.
  stopDrag(cancel = false) {
    if (!this.drag) return;
    const { handle, id, controller, width, moved } = this.drag;
    this.drag = null;
    controller.abort();
    if (handle.hasPointerCapture(id)) handle.releasePointerCapture(id);
    delete document.documentElement.dataset.panelResizing;
    if (!moved) return;
    if (!cancel) return this.choose(width);
    this.fit();
    this.resized();
  }

  /// Takes a width at once, or the usual share again.
  setSplit(width) {
    this.stopDrag();
    this.choose(width);
    this.fit();
    this.resized();
  }

  splitKey(e) {
    if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing || !this.splits) return;
    const [min, max] = this.bounds();
    const by = e.shiftKey ? 48 : 16;
    // The separator goes the way of the arrow: to the left the panel grows.
    const next = { ArrowLeft: this.width + by, ArrowRight: this.width - by, Home: min, End: max }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    this.setSplit(this.clamp(next));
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
    if (!visible()) {
      clearTimeout(this.timer);
      this.keys = "";
      this.idle = 0;
      this.insert = this.clip = this.wheel = null;
      this.chooseFirst = false;
      if (this.past) { this.past = null; this.draw(); }
    }
    else if (this.tab !== "terminal" || !this.error) this.read();
  }

  /// The next look, if there is something to look at. A failure ends it until the user asks.
  schedule(answered = false) {
    clearTimeout(this.timer);
    if (!this.open || !visible() || this.flight) return;
    if (this.tab !== "terminal") {
      if (this.run) this.timer = setTimeout(() => this.read(), EVERY);
    } else if (this.pane && this.allowed && !this.error && !this.past) {
      // One early look for a write whose frame preceded its echo. No fast loop on streaming output.
      const delay = this.keys || this.insert ? Math.max(answered ? 0 : 8, this.wrote + GAP - performance.now())
        : this.size ? GAP : this.wheel ? (this.frame?.mouse ? 30 : 90)
        : this.idle === -2 ? 10 : this.idle === -1 ? 150 : Math.min(1500, 85 * (1 + this.idle));
      this.timer = setTimeout(() => this.read(), delay);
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
    this.schedule(true);
  }

  /// The terminal owns its DOM, including the IME textarea. Morph leaves this slot alone.
  drawn(main) {
    this.split(this.open ? main.querySelector(".with-console") : null);
    const panel = this.open && main.querySelector(".console-body");
    if (panel && this.run) this.run.view.drawn(panel);
    const team = panel && this.tab === "agents" && !this.run && panel.querySelector(".swarm-team");
    if (team && team.value !== this.team) team.value = this.team;
    if (panel && this.tab === "viewer") {
      const slot = panel.querySelector('[data-slot="report"]');
      if (slot && slot.firstChild !== this.selected.page) {
        slot.replaceChildren(this.selected.page);
        panel.querySelector('.documents [aria-pressed="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
        this.selected.page.scrollTop = this.selected.top ?? 0;
      }
    }
    if (panel && this.placed !== this.run) {
      // The focus goes along: to what was opened, or back to where it was opened from.
      const at = panel.querySelector(this.run ? "h1" : `[data-key="${this.left}"]`);
      if (at || !this.run) this.placed = this.run;
      if (this.run) panel.scrollTo(0, 0);
      at?.focus({ preventScroll: Boolean(this.run) });
    }
    if (!this.open || this.tab !== "terminal" || !this.allowed || !this.id) return;
    if (this.past?.text !== undefined) {
      const el = panel?.querySelector('[data-slot="history"]');
      if (el && this.past.el !== el) {
        this.past.el = el;
        el.textContent = this.past.text;
        el.focus({ preventScroll: true });
        const bottom = el.scrollHeight - el.clientHeight;
        el.scrollTop = Math.max(0, bottom - this.past.lines * parseFloat(getComputedStyle(el).lineHeight));
        el.onscroll = () => {
          if (el === this.past?.el && el.scrollTop > 0 && el.scrollTop + el.clientHeight >= el.scrollHeight - 1) this.resume();
        };
      }
    }
    if (this.focusLive) {
      this.focusLive = false;
      if (visible()) this.display?.focus();
    }
    if (this.slot) return;
    if (!this.pane) {
      if (!this.shells && !this.busy && !this.error && visible()) this.shell();
      return;
    }
    panel?.querySelector('.shell-tab:has([aria-pressed="true"])')?.scrollIntoView({ block: "nearest", inline: "nearest" });
    const slot = main.querySelector('[data-slot="pty"]');
    if (!slot) return;
    this.slot = slot;
    if (!this.frame) this.read(); // Fetch the first screen while the emulator loads.
    import("./terminal.js").then(({ mount }) => {
      if (slot !== this.slot || !slot.isConnected) return;
      this.display = mount(slot, (data, paste) => this.type(data, paste), (cols, rows) => {
        if (this.frame?.cols === cols && this.frame?.rows === rows && !this.flight) { this.size = null; return; }
        this.size = { cols, rows };
        this.schedule();
      }, (message) => this.pasteHint(message), (lines, x, y) => this.scroll(lines, x, y));
      if (this.frame) this.display.paint(this.frame);
    }).catch(() => { if (slot === this.slot) this.warn("Could not load the terminal. Close and reopen the panel."); });
  }

  // The live screen is a snapshot, not an append-only stream. Read tmux history only on demand.
  async scroll(lines, x, y) {
    if (!this.frame || this.error || this.busy || !this.allowed || !visible() || this.tab !== "terminal") return;
    if (this.frame.mouse || this.frame.alternate) {
      // Batch trackpad bursts without resetting the timer for every pixel.
      const pending = this.wheel?.lines ?? 0;
      const total = Math.max(-12, Math.min(12, pending + lines));
      this.wheel = total ? { lines: total, x, y } : null;
      if (!pending) this.schedule();
      return;
    }
    if (lines >= 0 || this.past || this.keys || this.insert || this.clip) return;
    const pane = this.pane;
    const past = { lines: -lines };
    this.past = past;
    this.draw();
    await this.request(async () => {
      if (this.past !== past || this.error) return;
      const reply = await this.say({ action: "history", pane });
      if (reply?.result !== "ok" || reply.pane !== pane || typeof reply.history !== "string" || reply.history.length > 1048576) throw new Error("Invalid shell history");
      return reply;
    }, (r) => { past.text = r.history; }, (e) => {
      if (this.past === past) this.pasteHint(`Could not read earlier output: ${e.message}.`);
    });
    if (this.past !== past) return;
    if (past.text === undefined) this.past = null;
    this.draw();
    this.schedule();
  }

  resume() {
    this.past = null;
    this.focusLive = true; // Only after the next draw removes inert from the terminal.
    this.draw();
    this.read();
  }

  pasteHint(message) {
    this.clip = null;
    this.hint = message;
    this.draw();
  }

  async paste() {
    if (!this.display || this.clip || this.error || this.past || !visible()) return;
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
    this.insert = this.clip = this.hint = this.wheel = this.past = null;
    this.error = message;
    this.keys = "";
    clearTimeout(this.timer);
    this.draw();
  }

  type(data, paste = false) {
    if (!data || !this.pane || this.error || this.busy || this.past || !this.allowed || !visible() || this.tab !== "terminal") return;
    this.clip = null;
    const empty = !this.keys && !this.insert;
    if (paste) {
      if (this.insert) return this.pasteHint("A paste is pending. Nothing else pasted.");
      if (bytes.encode(data).length > MESSAGE) return this.pasteHint(`Paste up to ${MESSAGE / 1024} KiB. Nothing pasted.`);
      // One paste is one write, between keys typed before and after it. Never append Enter.
      this.insert = { data, at: this.keys.length };
    } else {
      if (data.length > 4096 || data.includes("\0") || bytes.encode(this.keys + data).length > 4096)
        return this.warn("Input too long or invalid. Unsent keys were discarded.");
      this.keys += data;
    }
    if (this.hint) this.pasteHint(null);
    this.idle = 0;
    if (empty) this.schedule();
    return true;
  }

  read() {
    if (!this.open || this.flight || this.busy || !visible()) return;
    if (this.tab !== "terminal") {
      if (this.run && live(use(`/runs/${encodeURIComponent(this.run.id)}`).data?.run ?? {})) this.run.view.event("output", { id: this.run.id });
      return this.schedule();
    }
    if (!this.pane || !this.allowed || this.past) return;
    const current = this.shells.find((s) => s.pane === this.pane);
    const { pane, seq } = current;
    let value = { action: "view", pane };
    // A drag gives size after size: keys that wait take every other turn.
    if (!this.error && this.size && !((this.keys || this.insert) && this.sized)) {
      value = { action: "resize", pane, seq, ...this.size };
      this.size = null;
    } else if (!this.error && this.insert?.at === 0) {
      value = { action: "paste", pane, seq, data: this.insert.data };
      this.insert = null;
    } else if (!this.error && this.keys) {
      // The PTY may flush the rest of the write after an interrupt. Keep later keys separate.
      const end = Math.min(this.keys.indexOf("\x03") + 1 || this.keys.length, this.insert?.at ?? this.keys.length);
      if (this.insert) this.insert.at -= end;
      value = { action: "type", pane, seq, data: this.keys.slice(0, end) };
      this.keys = this.keys.slice(end); // consumed even if the response never comes
    } else if (!this.error && this.wheel) {
      if (this.frame?.mouse || this.frame?.alternate) value = { action: "scroll", pane, seq, ...this.wheel };
      this.wheel = null;
    }
    const writing = value.action !== "view";
    if (writing) {
      this.wrote = performance.now();
      this.sized = value.action === "resize";
    }
    const retry = this.error;
    return this.request(() => this.say(value), (reply) => {
      if (!validFrame(reply) || reply.program !== "shell") return this.warn("Invalid terminal frame.");
      if (!retry && reply.seq !== seq + Number(writing)) return this.warn("The terminal changed elsewhere. Check it before typing.");
      current.seq = reply.seq;
      if (this.tab !== "terminal" || !visible()) return;
      this.frame = reply;
      const changed = this.display?.paint(reply);
      // Borrow time from the next look rather than adding a polling burst after every key.
      if (writing) this.idle = changed ? 0 : -2;
      else if (this.idle === -2) this.idle = -1;
      else this.idle = changed ? 0 : Math.min(17, Math.max(1, this.idle + 1));
      if (value.data?.endsWith("\x03")) this.wrote = performance.now(); // keep the next keys clear of the interrupt
      if (retry) { this.error = null; this.draw(); this.display?.focus(); }
    }, (e) => {
      if (e.status === 404) {
        this.forget(); // Refresh the live shell list, never replace an exited process automatically.
        this.draw();
      } else if (e.status === 403) {
        this.forget();
        this.warn("Terminal access is no longer available.");
      }
      else this.warn(`${e.message}. ${writing ? "Input may or may not have reached the terminal. " : ""}Check the screen before continuing.`);
    });
  }

  async say(value) {
    const reply = await post(`/projects/${encodeURIComponent(this.id)}/terminal`, value, { "X-OMS-Act": "1" });
    if (value.action === "history") return reply;
    if (value.action === "shells") {
      const rows = reply?.shells;
      if (reply?.result !== "ok" || !Array.isArray(rows) || rows.length > MAX_SHELLS || !rows.every((r, i) =>
        Number.isInteger(r?.slot) && r.slot > (rows[i - 1]?.slot ?? 0) && r.slot <= MAX_SHELLS && /^[a-f0-9]{32}$/.test(r.pane))) throw new Error("Invalid shell list");
      return rows;
    }
    if (value.action === "close") {
      if (reply?.result !== "closed" || reply.pane !== value.pane) throw new Error("Invalid close response");
      return reply;
    }
    if (!reply || reply.result !== "ok" || reply.program !== "shell" || typeof reply.pane !== "string" || typeof reply.screen !== "string" || !Number.isSafeInteger(reply.seq)
        || (value.pane && value.pane !== reply.pane)) throw new Error("the answer of the server cannot be read");
    return reply;
  }

  firstShell() {
    const first = this.shells?.[0];
    return this.shell(first?.slot ?? 1, first?.pane);
  }

  /// Close only the pane on the clicked tab. Never infer a replacement from its slot.
  async closeShell(target) {
    if (!this.allowed || !this.open || this.tab !== "terminal" || !visible() || this.busy || this.error || !this.shells?.includes(target) || !Number.isSafeInteger(target.seq)) return;
    this.busy = true;
    const { epoch } = this;
    const active = this.pane === target.pane;
    if (active) { this.clip = this.insert = null; this.keys = ""; }
    this.draw();
    let closed = false;
    await this.request(() => {
      if (this.error) return Promise.resolve();
      return this.say({ action: "close", pane: target.pane, seq: target.seq });
    }, () => { closed = true; }, (e) => {
      if (e.status === 404) closed = true;
      else this.warn(`Could not confirm shell closure: ${e.message}. Check the shell before trying again.`);
    });
    if (epoch !== this.epoch) return;
    this.busy = false;
    if (closed) {
      const index = this.shells.indexOf(target);
      this.shells.splice(index, 1);
      if (active) this.forget(this.shells);
      if (!this.shells.length && this.tab === "terminal") {
        if (this.reports.length) return this.show("viewer");
        this.close(true);
      } else if (active && this.tab === "terminal" && visible()) {
        const next = this.shells[index] ?? this.shells[index - 1];
        return this.shell(next.slot, next.pane);
      }
    }
    this.draw();
  }

  /// Without a list, the first shell means discover, then attach or open once.
  async shell(slot, pane) {
    if (!this.allowed || !this.open || !this.id || this.tab !== "terminal" || !visible()) return;
    const discover = slot === 1 && !this.shells;
    if (this.busy) {
      if (discover && !this.chooseFirst) {
        this.chooseFirst = true;
        this.draw();
      }
      return;
    }
    if (pane && pane === this.pane && !this.error) return this.display?.focus();
    this.forget(this.shells);
    if (discover) {
      this.chooseFirst = true;
      slot = undefined;
    }
    const epoch = this.epoch;
    this.busy = true;
    this.draw();
    const value = !slot ? { action: "shells" } : pane ? { action: "view", pane } : { action: "open", program: "shell", slot };
    await this.request(() => this.say(value), (reply) => {
      if (!slot) { this.shells = reply; return; }
      if (pane && !validFrame(reply)) return this.warn("Invalid terminal frame.");
      if (!pane) this.shells = [...(this.shells ?? []), { slot, pane: reply.pane }].sort((a, b) => a.slot - b.slot);
      this.pane = reply.pane;
      this.shells.find((s) => s.pane === this.pane).seq = reply.seq;
      if (pane) this.frame = reply;
    }, (e) => {
      if (e.status === 404 && pane) this.forget();
      else { this.shells = null; this.warn(`Could not access shells: ${e.message}.`); }
    });
    if (epoch === this.epoch) {
      this.busy = false;
      const connect = !slot && this.chooseFirst && this.shells;
      this.chooseFirst = false;
      if (connect) return this.firstShell();
    }
    this.draw();
  }

  /// `allowed` is whether this login may use a terminal.
  render(allowed, session, active) {
    if (session !== this.teamSession) {
      this.teamSession = session;
      this.team = "";
    }
    if (Boolean(allowed) !== this.allowed) {
      this.allowed = Boolean(allowed);
      this.clearReports();
      this.forget();
    }
    if (!this.open) return null;
    const terminal = this.tab === "terminal";
    const expand = this.expanded ? "Restore" : "Expand";
    return h("div.console", { class: `${terminal ? "shell-panel" : ""}${this.expanded ? " expanded" : ""}`,
      id: "session-tools", role: "complementary", "aria-label": "Session tools", "data-key": "console" },
      h("div.console-head", null, this.tabs(active),
        h("button.expand", { type: "button", title: expand, "aria-label": expand, onclick: () => {
          this.stopDrag(); this.expanded = !this.expanded; this.draw(); this.display?.focus();
        } }, icon(this.expanded ? "restore" : "expand")),
        h("button.dismiss", { type: "button", title: "Close", "aria-label": "Close", onclick: () => { this.close(true); this.draw(); } }, icon("close"))),
      h("div.console-body", { "data-key": `${this.tab} ${this.run?.id ?? ""}` }, this[this.tab](session)),
      h("div.split-resize", { "data-key": "split-resize", role: "separator", tabindex: "0", "aria-orientation": "vertical",
        "aria-label": "Resize session tools", "aria-controls": "session-tools",
        title: "Drag or use arrow keys to resize, double-click to reset", onkeydown: (e) => this.splitKey(e) }));
  }

  /// The ways into the panel: in the head of the conversation, and in its own while it is open.
  tabs(active) {
    const tabs = this.reports.length ? [...TABS, ["viewer", "Viewer", "file"]] : TABS;
    return h("div.choice.ways", { role: "group", "aria-label": "Panel" }, tabs.map(([tab, text, sign]) =>
      h("button", { type: "button", "data-tab": tab, title: tab === "terminal" ? "Open shell · full access as your user on this computer" : text,
        "aria-description": tab === "terminal" ? TERMINAL_NOTE : null,
        "aria-label": tab === "agents" && active ? `${text}, at work` : text, "aria-pressed": String(this.open && tab === this.tab),
        onclick: () => this.show(tab) }, icon(sign ?? tab), h("span", null, text), tab === "agents" && active && h("i.signal"))));
  }

  // Only in this conversation. No paths, file contents or viewer tabs in browser storage.
  clearReports() {
    if (this.tab === "viewer") this.tab = this.previous;
    this.reports = [];
    this.selected = this.notice = null;
  }

  async saveReport(file) {
    if (this.saving) return;
    const scope = this.reports;
    this.saving = true;
    this.notice = null;
    this.draw();
    try {
      if (!this.allowed || !this.id) throw Error("Downloads require terminal access for this login.");
      const data = await download(file.id);
      if (!this.allowed || scope !== this.reports) return;
      const url = URL.createObjectURL(data);
      try { h("a", { href: url, download: file.name }).click(); }
      finally { setTimeout(() => URL.revokeObjectURL(url), 1000); }
    } catch (error) {
      if (scope === this.reports) this.notice = `Download failed: ${error.message}`;
    } finally { this.saving = false; this.draw(); }
  }

  async preview(file) {
    const warn = (message) => { this.notice = message; this.draw(); };
    this.notice = null;
    if (file.kind !== "picture" && (!this.allowed || !this.id)) return warn("Viewing reports requires terminal access for this login.");
    let doc = this.reports.find((r) => r.id === file.id);
    if (!doc) {
      if (this.reports.length >= 6 || this.pending >= 6) return warn("Close a report or wait for one to finish loading.");
      doc = { id: file.id, name: file.name, page: h("article.document", { tabindex: "0", "aria-label": file.name }) };
      doc.page.onscroll = () => { if (doc.page.isConnected) doc.top = doc.page.scrollTop; };
      this.reports.push(doc);
    }
    this.selected = doc;
    this.show("viewer");
    if (doc.page.firstChild) return;
    if (file.kind === "picture") {
      const url = mediaURL(file);
      doc.page.append(h("a.save-file", { href: url, download: file.name }, "Download"),
        h("a", { href: url, target: "_blank", rel: "noopener" }, h("img.artifact-image", { src: url, alt: file.name })));
      return;
    }
    const save = button("Download", () => this.saveReport(file));
    doc.page.append(note("quiet", "Loading…"));
    this.pending++;
    try {
      const [{ report }, data] = await Promise.all([import("./report.js"), post("/report", { id: file.id }, { "X-OMS-Act": "1" })]);
      if (!this.reports.includes(doc)) return;
      if (data.name !== file.name || data.kind !== file.kind || typeof data.text !== "string") throw Error("Unexpected report response.");
      const page = await report(data.kind, data.text);
      if (!this.reports.includes(doc)) return;
      const bar = page.querySelector(".molecule-actions");
      if (bar) {
        save.title = "Download";
        save.setAttribute("aria-label", "Download");
        save.replaceChildren(icon("download"));
        bar.append(save);
        doc.page.replaceChildren(page);
      } else doc.page.replaceChildren(save, page);
    } catch (error) {
      if (!this.reports.includes(doc)) return;
      doc.page.replaceChildren(save, note("bad", "Cannot preview this file: ", error.message),
        button("Retry", () => { doc.page.replaceChildren(); this.preview(file); }));
    } finally { this.pending--; }
  }

  drop(doc) {
    const index = this.reports.indexOf(doc);
    if (index === -1) return;
    this.reports.splice(index, 1);
    if (!this.reports.length) this.back();
    else {
      if (this.selected === doc) this.selected = this.reports.at(-1);
      this.draw();
    }
  }

  viewer() {
    return [h("div.documents", { role: "group", "aria-label": "Open reports" }, this.reports.map((doc) =>
      h("div", { "data-key": doc.id }, h("button", { type: "button", title: doc.name, "aria-pressed": String(doc === this.selected),
        onclick: () => { this.selected = doc; this.draw(); } }, doc.name),
      h("button", { type: "button", "aria-label": `Close ${doc.name}`, onclick: () => this.drop(doc) }, icon("close"))))),
    h("div.report-slot", { "data-slot": "report" })];
  }

  /// Only the visible page joins the same live updates as project history. No pane polling here.
  agents(session) {
    if (!this.id || !session) return note("quiet", "No project is linked to this conversation.");
    if (this.run) return [
      h("div.tools", null, button("All agents", () => this.look(null)), h("a", { href: to.run(this.run.id) }, "Open as a page")),
      h("div.inside", { onclick: (e) => this.follow(e) }, this.run.view.render())];
    const path = `/projects/${encodeURIComponent(this.id)}/runs?session=${encodeURIComponent(session)}`;
    const page = (before) => { this.before = before; this.team = ""; this.draw(); };
    const older = this.before ? `&before=${encodeURIComponent(this.before)}` : "";
    return [this.before && button("Latest", () => page(null)),
      part(use(path + older), ({ runs, next }) => {
        const mine = runs.filter((r) => r.session === session);
        const [agents, commands] = [mine.filter((r) => !command(r)), mine.filter(command)];
        const active = agents.filter(live).length;
        const groups = groupsOf(agents);
        const teams = groups.length > 1 ? groups : [];
        const picked = teams.find(([group]) => teamValue(group) === this.team);
        if (this.team && !picked) this.team = "";
        const focused = this.agentView === "board" && picked;
        const scope = focused ? (this.before || next ? " (all teams on this page)" : " (all teams)")
          : (this.before || next ? " on this page" : "");
        return h("div.inside", { onclick: (e) => this.follow(e) },
          top("Agents", agents.length > 0 && h("span.quiet", null,
            `${count(active)} active \u00b7 ${count(agents.length - active)} ended${scope}`)),
          agents.length > 0 && h("div.agent-views", { "data-key": "views" },
            choice("Agent view", [["list", "List"], ["board", "Board"]],
              this.agentView, (view) => { this.agentView = view; this.draw(); }),
            this.agentView === "board" && teams.length > 0 && h("select.swarm-team", {
              "data-key": "team", "aria-label": "Team", title: "Team",
              onchange: (e) => { this.team = e.target.value; this.draw(); },
            },
              h("option", { "data-key": "all", value: "", selected: !this.team }, `All teams (${count(agents.length)})`),
              teams.map(([group, members]) => {
                const value = teamValue(group);
                return h("option", { "data-key": value, value, selected: this.team === value }, `${teamLabel(group)} (${count(members.length)})`);
              }))),
          agents.length ? (this.agentView === "board" ? board(focused ? picked[1] : agents) : roster(groups)) : h("div.console-empty", null, icon("agents"),
            note("quiet", this.before ? "No earlier agents." : "No subagents yet. Delegated tasks will appear here.")),
          commands.length > 0 && section("Commands", null, h("div.rows", null, commands.map(runRow))),
          next && button("Earlier", () => page(next)));
      })];
  }

  terminal() {
    if (!this.id) return note("quiet", "This conversation belongs to no project, so there is no terminal for it.");
    if (!this.allowed) return note("quiet", "This login has no permission to use a terminal. In owner mode, use the owner’s Tailscale HTTPS address and a control login. Otherwise both server and login need --control --terminal.");
    const shells = this.shells ?? [];
    const connecting = this.chooseFirst || (this.busy && Boolean(this.shells));
    const free = shells.findIndex((row, i) => row.slot !== i + 1);
    const next = (free < 0 ? shells.length : free) + 1;
    return [
      h("div.programs", { role: "group", "aria-label": "Shells", "data-key": "open" },
        h("div.shells", null, (shells.length ? shells : [{ slot: 1 }]).map((shell) => {
          const { slot, pane, seq } = shell;
          const name = slot === 1 && shells.length < 2 ? "Shell" : `Shell ${slot}`;
          return h("div.shell-tab", { "data-key": pane ?? "empty" },
            h("button", { type: "button", disabled: connecting || Boolean(this.error && !this.shells), "aria-label": name,
              "aria-pressed": String(Boolean(pane && this.pane === pane)), onclick: () => this.shell(slot, pane) },
              shells.length < 2 ? name : h("span", null, h("span.shell-label", null, "Shell "), String(slot))),
            pane && Number.isSafeInteger(seq) && h("button.close-shell", { type: "button", disabled: this.busy || Boolean(this.error),
              title: `Close shell ${slot} and end its running program`, "aria-label": `Close shell ${slot}`, "aria-description": "Also ends the program running in this shell.",
              onclick: () => this.closeShell(shell) }, icon("close")));
        })),
        shells.length > 0 && h("button.new-shell", { type: "button", title: "New shell", "aria-label": "New shell",
          disabled: this.busy || next > MAX_SHELLS, onclick: () => this.shell(next) }, "+"),
        textSize("terminal", "Shell text size", this.draw),
        this.pane && h("button.paste", { type: "button", title: "Paste text", "aria-label": "Paste text", disabled: Boolean(this.error || this.past), onclick: () => this.paste() }, icon("paste")),
        this.pane && h("details", { "data-key": this.pane }, h("summary", { "aria-label": "About this terminal" }, icon("more")),
          h("div", null, h("p", null, TERMINAL_NOTE),
            h("p", null, "Closing the panel leaves shells running. The × on a shell tab ends that shell. Exit before logout or attach on the host:"),
            h("code", null, `tmux -L oms-web-${this.pane} attach`)))),
      this.hint && h("div.tty-error", { role: "status", "data-key": "hint" }, this.hint),
      this.error && h("div.tty-error", { role: "alert", "data-key": "told" }, this.error,
        this.pane ? button("Read the screen again", () => this.read()) : button("Refresh shells", () => this.shell())),
      this.past && h("div.term-past", { "data-key": "history", onkeydown: (e) => {
        e.stopPropagation();
        if (e.key === "Escape" || e.key === "End") { e.preventDefault(); this.resume(); }
      } }, h("div", null, this.past.text === undefined ? "Loading earlier output…" : "Earlier output · read only",
        button("Back to live", () => this.resume())),
      h("pre", { tabindex: "0", "aria-label": "Terminal history", "data-slot": "history" })),
      this.pane ? h("div.term-view", { "data-key": this.pane, "data-slot": "pty", role: "region", "aria-label": "Terminal screen", inert: Boolean(this.past),
        onkeydown: (event) => event.stopPropagation() })
        : h("div.term-welcome", { "data-key": "none" }, icon("terminal"),
            connecting ? h("span", { role: "status" }, "Connecting…") : shells.length ? "Choose a shell above"
              : !this.error && button("Open shell", () => this.shell(1)),
            h("p.quiet", null, "Full access as your user on this computer."),
            h("details", null, h("summary", null, "Shell access and sign-in"), h("p", null, TERMINAL_NOTE))),
    ];
  }

  /// What is at work in it, its files in Git, its goals and what was changed.
  project() {
    if (!this.id) return note("quiet", "No project is linked to this conversation.");
    const p = projectOf(this.id);
    return p ? this.summary(p) : part(use(`/projects/${encodeURIComponent(this.id)}`), ({ project }) => this.summary(project));
  }

  summary(p) {
    const warnings = flags(p).filter(Boolean);
    const files = checkout(p);
    const aims = goals(p.id, p.root, true);
    const done = changes(p.id, p.root, true);
    return [
      top(known(p.name), h("a", { href: to.project(p.id) }, "Open the project")),
      warnings.length > 0 && h("div.panel-state", null, warnings),
      h("div.panel-state", { role: "group", "aria-label": "Work" }, p.waiting > 0 && mark("diamond", some(p.waiting, "decision")), doing(p)),
      files && facts([["Files", h("div", null, files)]], "wide"), done, aims,
      !aims && !done && h("div.console-empty", null, icon("projects"), note("quiet", "No goals or recorded changes yet.")),
    ];
  }
}

/// The sidebar popover uses a single host reading, including project limits when available.
export function resources(project) {
  const reading = use(project ? `/resources?project=${encodeURIComponent(project)}` : "/resources");
  const { data: r, error } = reading;
  const list = (all) => (Array.isArray(all) ? all.map(known).join(", ") : "unknown");
  return [
    here(reading),
    error && note("warn", `Could not read the resources: ${error.message}.${r ? " These numbers are from before." : ""}`),
    r && facts([["Load (1, 5, 15 min)", list(r.load)], ["Swap free", free(r.swap_free_mib, r.swap_mib)],
      ["Pressure", `CPU ${percent(r.cpu_pressure)}, I/O ${percent(r.io_pressure)}`]]),
    r?.project && section("Project limits", null, facts([
      ["Pool CPUs", known(r.project.pool_cpus)], ["Project CPUs", known(r.project.project_cpus)],
      ["CPU pressure", percent(r.project.cpu_pressure)],
      ["Memory / cap", free(r.project.memory_current_mib, r.project.memory_max_mib)],
      ["Swap / cap", free(r.project.swap_current_mib, r.project.swap_max_mib)],
      ["Tasks / cap", `${known(r.project.tasks_current)} of ${known(r.project.tasks_max)}`],
    ])),
    project && r && !r.project && h("p.quiet", null, "No project limits reported."),
  ];
}
