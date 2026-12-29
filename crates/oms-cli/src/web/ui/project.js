// What the page of a project shows besides its runs.
import { age, count, h, known, some, stamp, when } from "./dom.js";
import { use } from "./api.js";
import { empty, facts, mark, note, part, section, state, to } from "./parts.js";

const at = (id, what) => `/projects/${encodeURIComponent(id)}/${what}`;

/// Where the files of a project stand in Git, read when the page is opened and each minute.
export function checkout(p) {
  if (p.presence !== "here" || p.replaced) return null;
  return part(use(at(p.id, "checkout")), ({ checkout: c }) => {
    if (!c) return "unknown";
    if (!c.name) return "no Git repository";
    const all = [[c.changed, "changed"], [c.staged, "of them staged"], [c.conflicts, "of them in conflict"], [c.untracked, "untracked"]].filter(([n]) => n);
    return [c.branch ? h("b", null, c.branch) : "no branch", c.commit ? [" at ", h("code", null, c.commit)] : ", no commit yet",
      c.ahead + c.behind > 0 && `, ${count(c.ahead)} ahead of and ${count(c.behind)} behind its upstream as last fetched`,
      h("div.quiet", null, all.length ? `${all.map(([n, what]) => `${count(n)} ${what}`).join(", ")}${c.added + c.deleted ? ` (+${count(c.added)} \u2212${count(c.deleted)})` : ""}` : "nothing changed")];
  });
}

/// A criterion that the model only says is done is not one that a run has shown.
const criterion = (c) => h("li", null,
  c.verified ? mark("disc", "verified") : c.done ? mark("query", "said, not verified") : mark("ring", "open"), " ", c.text,
  c.done && !c.verified && h("span.quiet", null, ` (${c.why})`),
  c.run && [" ", h("a", { href: to.run(c.run) }, h("code", null, c.run))]);

function goal(g, root) {
  const all = g.criteria.length;
  const n = (what) => count(g.criteria.filter((c) => c[what]).length);
  const last = g.last;
  const waits = g.state === "paused";
  return h("div.goal", { "data-key": g.id },
    h("p.task", null, state(g.state), " ", h("b", null, g.objective)),
    g.reason && note(waits ? "warn" : "quiet", `${waits ? "Paused" : "Ended"}: `, g.reason.replace(/\.$/, ""), ".", waits && !g.until && " Resume or end it in Pi with /oms."),
    facts([
      ["Met by", g.check ? h("code", null, g.check) : g.ci ? "passed CI of the commit" : "its criteria"],
      ["Criteria", all > 0 && `${n("done")} of ${count(all)} done, ${n("verified")} verified`],
      ["Turns", `${count(g.turns)} of ${count(g.max_turns)}`],
      ["Last check", last ? [mark(...(last.passed ? ["disc", "passed"] : ["cross", "not passed"])), " ", when(last.at),
        last.said && h("div.quiet", null, last.said), last.run && h("a", { href: to.run(last.run) }, h("code", null, last.run))] : "none yet"],
      ["Goes on", g.until && [stamp(g.until), ` (${age(g.until)})`]],
      ["Ends at the latest", g.state === "active" && g.deadline && stamp(g.deadline)],
      ["Stops when", g.stop_when],
      ["Progress", g.progress],
      ["Set", when(g.started_at)],
      ["Last change", when(g.touched_at)],
      ["Directory", g.directory !== root && h("code", null, known(g.directory))],
    ], "wide"),
    all > 0 && h("ul.plain", null, g.criteria.map(criterion)));
}

/// The goals of a project, those that go on or wait first. They are only shown: Pi has the rest.
export function goals(id, root) {
  const r = use(at(id, "goals"));
  if (!r.error && !r.data?.total) return null;
  return section("Goals", null, part(r, (d) => {
    const open = d.goals.filter((g) => g.state === "active" || g.state === "paused");
    const over = d.goals.filter((g) => !open.includes(g));
    return [
      open.length ? open.map((g) => goal(g, root)) : empty("None goes on now."),
      over.length > 0 && h("details", null, h("summary", null, some(over.length, "goal"), " that ended"), over.map((g) => goal(g, root))),
      d.total > d.goals.length && empty(`The last ${count(d.goals.length)} of ${count(d.total)}.`),
    ];
  }));
}
