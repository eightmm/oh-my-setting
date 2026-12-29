// What a login that may act can do, mostly to a run. Each action is asked for in a dialog, sent once,
// and what came of it is said beside the buttons: whether it was done, the run itself shows.
import { count, h, known, some } from "./dom.js";
import { withheld } from "./diff.js";
import { act, get, refresh } from "./api.js";
import { command, live, note, to } from "./parts.js";

/// The server takes no more names at once.
const MOST = 200;
const NAMED = 10;

/// One that is off keeps the focus, for when it is on again.
export const button = (text, onclick, off) => h("button", { type: "button", "aria-disabled": off ? "true" : null, onclick: off ? null : onclick }, text);
const box = () => document.getElementById("ask");

/// Asks before something is done; Enter and Escape are both no.
export function ask(title, body, yes, go) {
  const back = () => box().close();
  box().replaceChildren(h("h2", { id: "ask-title" }, title), ...body, h("div.tools", null,
    h("button", { type: "button", autofocus: true, onclick: back }, "Go back"),
    h("button.main", { type: "button", onclick: () => { back(); go(); } }, yes)));
  box().showModal();
}

function names(all) {
  const more = all.length - NAMED;
  return all.slice(0, NAMED).join(", ") + (more > 0 ? ` and ${count(more)} more` : "");
}

/// What the user has to know of a patch before it goes into the files.
function warnings(run, got, look) {
  return [
    run.verified && !run.verified.passed && "Its check failed.",
    run.verify_pending && "Its check did not run.",
    !run.verified && !run.verify_pending && "No check was asked for.",
    run.status !== "succeeded" && "The run did not succeed: this is a partial patch.",
    look.left_out?.length && `Submodules are left out: ${names(look.left_out)}.`,
    got.cut && `${count(got.cut)} bytes of the patch are not shown on this page${got.next ? " yet" : ""}.`,
    withheld(got) && `${withheld(got)} It goes in as it is; oms result ${run.id} --patch prints it.`,
    got.redacted && "Keys in it are hidden on this page and will be written as they are.",
  ].filter(Boolean).map((text) => note("warn", text));
}

function applied(done) {
  if (done.result === "applied") return ["good", `Applied ${some(done.total, "file")} in ${done.directory}. Nothing was committed. To take it out again, ask Pi to undo it.`];
  if (done.result === "already") return ["", "The files already are as this patch wants them; nothing was changed."];
  return ["warn", `Nothing was changed: these files have other changes in the same places: ${names(done.conflicts)}. Ask Pi to bring the patch up to date.`];
}

/// The buttons of one run, or of what else `path` names. `head` are those beside its title and `patch` those above its patch;
/// what came of one is said in the same place.
export class Actions {
  constructor(id, draw, path = `/runs/${encodeURIComponent(id)}`) {
    this.id = id;
    this.path = path;
    this.draw = draw;
    this.busy = null; // {at, text} from the click to the answer
    this.said = null; // {at, tone, text}, and `waits` if it is true only until the run ends
    this.closed = false;
  }

  /// `tell` makes of the answer what is said: its tone, its text and whether it still waits.
  async send(at, name, meanwhile, verb, value, tell) {
    if (this.busy) return null;
    const say = (tone, text, waits) => { this.said = { at, tone, text, waits }; };
    this.busy = { at, text: meanwhile };
    this.said = null;
    this.draw();
    let done = null;
    try {
      done = await act(`${this.path}/${verb}`, value);
      const said = tell(done);
      if (said) say(...said);
    } catch (e) {
      if (!e.told) say("warn", "No answer came. The action may have been carried out: what this page shows now is what OMS has recorded.");
      // Here even the server does not know.
      else if (e.status === 504) say("warn", `${e.message}.`);
      else say("bad", `${name} did not succeed: ${e.message}.`);
    }
    this.busy = null;
    for (const path of [this.path, `${this.path}/patch`, "/overview", "/inbox"]) refresh(path);
    this.draw();
    return done;
  }

  told(run, at) {
    const said = this.busy?.at === at ? { tone: "quiet", text: this.busy.text } : this.said?.at === at && (live(run) || !this.said.waits) ? this.said : null;
    return h("div", { role: "status", "data-key": "told" }, said && note(said.tone, said.text));
  }

  head(run, tab) {
    let all = null;
    if (live(run)) all = run.action === "remote" ? this.stop(run) : this.cancel(run);
    else if (!command(run) && !run.patch && !run.verdict) all = this.judge("head", "result");
    // A patch is decided on where it is read.
    else if (undecided(run) && tab !== "changes") all = h("a", { href: to.run(run.id, "changes") }, "See its patch and decide");
    return [all && h("div.tools", null, all), this.told(run, "head")];
  }

  /// `shown` is the patch in the page once it was read: `got` as it came and the names chosen.
  patch(run, shown, project) {
    if (!undecided(run)) return this.told(run, "patch");
    const { got, chosen } = shown || {};
    const n = chosen?.size;
    const mine = got?.tree && !run.of;
    // All of them are asked for without names, however many.
    const files = got && n === got.files.length + (got.more_files || 0) ? null : [...(chosen || [])];
    const apply = (files) => () => this.apply(run, shown, files, project);
    return [
      h("div.tools", null,
        mine && button("Apply\u2026", apply(null), this.busy),
        mine && got.files.length > 1 && button(n ? `Apply ${count(n)} chosen\u2026` : "Apply chosen files\u2026", apply(files), this.busy || !n || files?.length > MOST),
        this.judge("patch", "patch")),
      mine && files?.length > MOST && note("quiet", `At most ${MOST} files can be chosen, or all of them.`),
      this.told(run, "patch"),
      run.of ? note("quiet", "A check wrote this: it is no change to apply.")
        : got && !got.tree ? note("warn", "This patch is from an older OMS that did not record what it contains. Apply it in Pi.") : null,
    ];
  }

  cancel(run) {
    const go = () => this.send("head", "Cancel", "Asking the run to stop\u2026", "cancel", {}, ({ result }) => ({
      requested: ["", "Cancel requested; waiting for the run to stop.", true],
      orphaned: ["", "Its worker was told to stop. The process that owned the run is gone, so it stays \"owner gone\" until Pi or an oms command next settles it.", true],
      ended: ["", "It had already ended; nothing was cancelled."],
    })[result]);
    return button("Cancel\u2026", () => ask("Cancel this run?", [
      h("p", null, command(run) ? "What it has done so far stays." : "What it has written so far is kept as a partial patch if it can be collected."),
      run.group && h("p", null, "It is part of ", h("code", null, run.group), ", which may go on without it."),
    ].filter(Boolean), "Cancel the run", go), this.busy);
  }

  stop(run) {
    const machine = known(run.remote?.machine);
    const slurm = run.remote?.slurm;
    const go = () => this.send("head", "Stop", `Asking ${machine} to stop it\u2026 This can take up to 150 seconds.`, "stop", {}, ({ result, state }) => ({
      requested: ["", state ? `${state[0].toUpperCase()}${state.slice(1)}.` : "Stop requested; it has not ended yet.", true],
      stopped: ["good", "It was stopped."],
      ended: ["", "It has ended by itself."],
    })[result]);
    return button(`${slurm?.stopping ? "Stop again" : "Stop"} on ${machine}\u2026`, () => ask(`Stop this on ${machine}?`, [
      h("p", null, `Stop ${this.id} on ${machine}? OMS connects to it now.`),
      slurm && h("p", null, slurm.job ? `This cancels job ${slurm.job} there.` : "This cancels its Slurm job there."),
    ].filter(Boolean), "Stop it", go), this.busy);
  }

  judge(at, what) {
    const send = (name, verdict) => () => this.send(at, name, "Recording it\u2026", "verdict", { verdict }, ({ result }) =>
      ["", result === "already" ? `It was already ${verdict}.` : `Recorded as ${verdict}. No file was changed.`]);
    return [
      button("Accept\u2026", () => ask("Accept it as it is?", [h("p", null, "This records your decision and applies nothing.")], "Accept", send("Accept", "accepted")), this.busy),
      button("Reject\u2026", () => ask(`Reject this ${what}?`, [h("p", null, "It stays readable, and nothing here is changed.")], "Reject", send("Reject", "rejected")), this.busy),
    ];
  }

  /// First what it would do, which changes nothing, and then the question.
  async apply(run, shown, files, project) {
    const { got } = shown;
    const value = { project, tree: got.tree, ...(files && { files }) };
    const look = await this.send("patch", "Apply", "Looking at what it would change\u2026", "apply", { ...value, dry_run: true }, (done) => (done.result === "fits" ? null : applied(done)));
    if (look?.result !== "fits" || this.closed) return;
    const size = (f) => (f.added === null ? "binary" : [h("span.added", null, `+${count(f.added)}`), " ", h("span.deleted", null, `-${count(f.deleted)}`)]);
    ask(files ? "Apply the chosen files?" : "Apply this patch?", [
      h("p", null, `${some(look.total, "file")} in `, h("code", null, look.directory), ". Nothing is committed."),
      h("ul.files", { tabindex: "0", role: "region", "aria-label": "Files" }, look.files.map((f) => h("li.row.jump", null, h("span.name", null, f.path), h("span.num", null, size(f))))),
      look.total > look.files.length && h("p.quiet", null, `and ${count(look.total - look.files.length)} more`),
      ...warnings(run, got, look),
    ].filter(Boolean), look.total === 1 ? "Apply to this file" : "Apply to these files",
    async () => {
      const done = await this.send("patch", "Apply", "Applying it\u2026", "apply", value, applied);
      if (done?.result === "applied") shown.unpick();
    });
  }

  close() {
    this.closed = true;
    box().close();
  }
}

/// How often a Pi that was opened is looked for, a second apart.
const LOOKS = 15;

/// Opens Pi in a project where none is open. It answers a moment later, or asks something first.
export class Opening extends Actions {
  /// `then` gets the conversation; `more` says in the question what it is for.
  ask(project, then, ...more) {
    ask(`Open Pi in ${known(project.name)}?`, [
      h("p", null, "It starts in ", h("code", null, project.root), ", in a terminal session that goes on without this page. By itself it asks no model anything."), ...more,
    ], "Open Pi", () => this.go(project, then));
  }

  async go(project, then) {
    this.path = `/projects/${encodeURIComponent(project.id)}`;
    const how = (done) => (done.result === "already" ? "It was open already" : "Opened");
    const done = await this.send("open", "Opening Pi", "Opening Pi\u2026", "open", {}, () => null);
    if (!done?.terminal) return;
    const [at, name] = ["open", done.terminal];
    this.busy = { at, text: `${how(done)} as ${name}. Waiting for it to answer\u2026` };
    this.draw();
    let found = null;
    for (let i = 0; i < LOOKS && !this.closed; i++) {
      if (i) await new Promise((r) => setTimeout(r, 1000));
      const all = await get("/sessions").catch(() => null);
      found = all?.sessions.find((s) => s.terminal === name);
      if (found) break;
    }
    this.busy = null;
    // Whoever has gone to another page stays there.
    if (this.closed) return;
    refresh("/sessions");
    if (found) then(found);
    else this.said = { at, tone: "warn", text: [`${how(done)} as ${name}. It does not answer yet: Pi may be asking something. Look with `, h("code", null, `oms --session ${name}`), "."] };
    this.draw();
  }
}

/// Whether the patch of a run still waits for the user: also one of which a part was applied.
export const undecided = (run) => Boolean(run.patch) && !live(run) && !run.verdict && !run.applied_at;
