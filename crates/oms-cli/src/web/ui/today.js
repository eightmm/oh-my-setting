// "Today": what to do next, as one model proposes it from short facts of all projects. It is asked only
// when somebody presses for it, and what it proposes is only words, which the user checks and sends.
import { h, known, some, when } from "./dom.js";
import { last, refresh, use } from "./api.js";
import { Actions, button } from "./act.js";
import { Box, move, write } from "./box.js";
import { mark, note, openIn, opens, part, reads, section, tell, tile, to } from "./parts.js";

const PATH = "/today";
/// An event tells when the answer is there. Without events it is asked for this often meanwhile.
const AGAIN = 5000;
const MOST = 5;
const NAMED = 5;

/// The conversations of a project that can be written to: first one that asks, then one that waits for
/// words, and of those the one used last.
const ORDER = ["asking", "idle"];
const listeners = (id) => {
  const rank = (s) => (ORDER.includes(s.state) ? ORDER.indexOf(s.state) : ORDER.length);
  return openIn({ id }).filter((s) => !s.twice).sort((a, b) => rank(a) - rank(b) || (b.last?.at ?? 0) - (a.last?.at ?? 0));
};
/// Words for a project in which no Pi is open are kept as the draft of a box of their own.
const spare = (id) => `project ${id}`;
/// Takes there what stands in the box of a conversation that was closed.
export function bring(session, id) {
  move(session, spare(id), id);
  location.hash = to.project(id);
}

function names(all) {
  return all.slice(0, NAMED).join(", ") + (all.length > NAMED ? ` and ${all.length - NAMED} more` : "");
}

export class Today {
  constructor(draw) {
    this.actions = new Actions("today", draw, "");
    this.timer = 0;
    this.waits = false; // for an answer that is still to be told
    this.before = null; // what was known when it was asked for, until that is read again
  }

  async ask() {
    const done = await this.actions.send("today", "Asking", "Asking\u2026", "today", {}, () => null);
    if (done) this.before = last(PATH);
    refresh(PATH);
  }

  render() {
    const t = use(PATH);
    const may = reads() === false;
    if (!may && t.data && !t.data.items?.length && t.data.state !== "ready") return null;
    return h("section.today", { "data-key": "today" }, h("div.title", null, h("h2", null, "Today")), part(t, (d) => {
      const items = (d.items ?? []).slice(0, MOST);
      const works = d.state === "working" || (this.before !== null && this.before === d);
      const news = this.waits && !works;
      this.waits = works;
      if (news) tell(d.state === "failed" ? "No new suggestions." : items.length ? `${some(items.length, "suggestion")}.` : "Nothing to do was found.");
      if (works) this.timer ||= setTimeout(() => { this.timer = 0; refresh(PATH); }, AGAIN);
      const failed = d.state === "failed" && !works;
      const busy = this.actions.busy;
      return [
        failed && note("warn", "No new suggestions", d.message ? `: ${d.message.replace(/\.$/, "")}` : "", "."),
        d.state === "ready" && !works && !items.length && h("p.note", null, "Nothing to do was found."),
        items.length > 0 && h("ol.rows", null, items.map((i, n) => this.item(i, n, may))),
        h("div.tools", null,
          may && button(items.length || ["ready", "failed"].includes(d.state) ? "Suggest again" : "Suggest what to do", () => this.ask(), busy || works),
          works && h("span", { role: "status" }, mark("half", "Reading your projects")),
          h("p.quiet", null, items.length || (d.state === "ready" && !works) ? ["From ", when(d.at), d.model && `, by ${d.model}`, "."] : works ? "This can take a minute." : !failed && "One model reads a few facts of each project, once.",
            d.left_out?.length > 0 && ` Not read, by their own rules: ${names(d.left_out)}.`)),
        this.actions.told({}, "today"),
      ];
    }));
  }

  /// One proposal, as the way to where its words can be sent.
  item({ project_id: id, name, what, why, words }, n, may) {
    const all = may ? listeners(id) : [];
    const [there] = all;
    return h("li", { "data-key": `${n} ${id}` },
      h("a.row", { href: there ? to.session(there.id) : to.project(id), onclick: () => write(there ? there.id : spare(id), words, id) },
        h("span.turn.num", { "aria-hidden": "true" }, n + 1), tile(id, name),
        h("span.body", null, h("b", null, what), h("span.why", null, h("span.name", null, known(name), all.length > 1 && `, in ${there.name || "a conversation without a name"}`), " ", why))));
  }

  close() {
    clearTimeout(this.timer);
    this.actions.close();
  }
}

/// On the page of a project: the words that wait for a Pi there. `opening` can open one for them.
export function offer(p, opening, draw) {
  const held = new Box(spare(p.id), null, () => {});
  const words = held.text();
  if (!words) return null;
  const drop = () => { held.r.draft = ""; write(held.key, ""); };
  const go = (s) => { move(held.key, s.id, p.id); location.hash = to.session(s.id); };
  const [there] = listeners(p.id);
  const copy = async () => {
    let said = "Copied.";
    try { await navigator.clipboard.writeText(words); } catch { said = "Not copied. Mark the words and copy them."; }
    held.r.said = said;
    tell(said);
    draw();
  };
  return h("div.offer", { "data-key": "offer" }, h("p.words", null, words), h("div.tools", null,
    reads() === false && (there ? button("Put into the box of Pi", () => go(there))
      : use("/sessions").data && opens(p) && button("Open Pi with this\u2026", () => opening.ask(p, go, h("p", null, "These words then stand in its box, for you to send: ", h("code", null, words))), opening.busy)),
    button("Copy", copy), button("Put aside", () => { held.r.said = null; drop(); draw(); }), held.r.said && h("span.quiet", null, held.r.said)));
}
