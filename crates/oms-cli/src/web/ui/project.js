// What the page of a project shows besides its runs, and the page of one of its changes.
import { age, count, h, icon, known, some, stamp, when } from "./dom.js";
import { act, get, refresh, use } from "./api.js";
import { ask, button } from "./act.js";
import { diff } from "./diff.js";
import { empty, facts, fold, mark, note, part, reads, section, state, title, to, unheard } from "./parts.js";
import { tr } from "./desk.js";

const at = (id, what) => `/projects/${encodeURIComponent(id)}/${what}`;

/// Where the files of a project stand in Git, read when the page is opened and each minute.
export function checkout(p) {
  if (p.presence !== "here" || p.replaced) return null;
  return part(use(at(p.id, "checkout")), ({ checkout: c, bare }) => {
    if (!c) return "unknown";
    if (bare) return "no files of its own: a bare Git repository";
    if (!c.name) return "no Git repository";
    const all = [[c.changed, "changed"], [c.staged, "of them staged"], [c.conflicts, "of them in conflict"], [c.untracked, "untracked"]].filter(([n]) => n);
    return [c.branch ? h("b", null, c.branch) : "no branch", c.commit ? [" at ", h("code", null, c.commit)] : ", no commit yet",
      c.ahead + c.behind > 0 && `, ${count(c.ahead)} ahead of and ${count(c.behind)} behind its upstream as last fetched`,
      h("div.quiet", null, all.length ? `${all.map(([n, what]) => `${count(n)} ${what}`).join(", ")}${c.changed && c.added === null ? " (lines not counted)" : c.added + c.deleted ? ` (+${count(c.added)} \u2212${count(c.deleted)})` : ""}` : "nothing changed")];
  });
}

/// A criterion that the model only says is done is not one that a run has shown.
const criterion = (c) => h("li", null,
  c.verified ? mark("disc", "verified") : c.done ? mark("query", "said, not verified") : mark("ring", "open"), " ", c.text,
  c.done && !c.verified && h("span.quiet", null, ` (${c.why})`),
  c.run && [" ", h("a", { href: to.run(c.run) }, h("code", null, c.run))]);

/// A long text, of which a press shows what follows its beginning.
const BEGIN = 240;
function begun(text) {
  if (!text || text.length < 2 * BEGIN) return text;
  const at = text.lastIndexOf(" ", BEGIN) + 1 || BEGIN;
  return h("details", null, h("summary", null, text.slice(0, at), "\u2026"), text.slice(at));
}

function goal(g, root, compact) {
  const all = g.criteria.length;
  const n = (what) => count(g.criteria.filter((c) => c[what]).length);
  const last = g.last;
  const waits = g.state === "paused";
  const progress = ["Criteria", all > 0 && `${n("done")} of ${count(all)} done, ${n("verified")} verified`];
  const check = ["Last check", last ? [mark(...(last.passed ? ["disc", "passed"] : ["cross", "not passed"])), " ", when(last.at),
    last.said && h("div.quiet", null, last.said), last.run && h("a", { href: to.run(last.run) }, h("code", null, last.run))] : "none yet"];
  const details = [
    ["Met by", g.check ? h("code", null, g.check) : g.ci ? "passed CI of the commit" : "its criteria"],
    !compact && progress,
    ["Turns", `${count(g.turns)} of ${count(g.max_turns)}`],
    !compact && check,
    ["Goes on", g.until && [stamp(g.until), ` (${age(g.until)})`]],
    ["Ends at the latest", g.state === "active" && g.deadline && stamp(g.deadline)],
    ["Stops when", g.stop_when],
    ["Progress", begun(g.progress)],
    ["Set", when(g.started_at)],
    ["Last change", when(g.touched_at)],
    ["Directory", g.directory !== root && h("code", null, known(g.directory))],
  ].filter(Boolean);
  const criteria = all > 0 && h("ul.plain", null, g.criteria.map(criterion));
  return h("div.goal", { "data-key": g.id },
    h("p.task", null, state(g.state), " ", h("b", null, g.objective)),
    g.reason && note(waits ? "warn" : "quiet", `${waits ? "Paused" : "Ended"}: `, g.reason.replace(/\.$/, ""), ".", waits && !g.until && " Resume or end it in Pi with /oms."),
    compact ? [facts([progress, check], "wide"), h("details", { "data-key": `more ${g.id}` }, h("summary", null, "Goal details"), facts(details), criteria)]
      : [facts(details, "wide"), criteria]);
}

/// The goals of a project, those that go on or wait first. They are only shown: Pi has the rest.
export function goals(id, root, compact = false) {
  const r = use(at(id, "goals"));
  if (!r.error && !r.data?.total) return compact && !r.data ? part(r) : null;
  return section("Goals", null, part(r, (d) => {
    const open = d.goals.filter((g) => g.state === "active" || g.state === "paused");
    const over = d.goals.filter((g) => !open.includes(g));
    return [
      open.length ? open.map((g) => goal(g, root, compact)) : empty("None goes on now."),
      over.length > 0 && h("details", null, h("summary", null, some(over.length, "goal"), " that ended"), over.map((g) => goal(g, root))),
      d.total > d.goals.length && empty(`The last ${count(d.goals.length)} of ${count(d.total)}.`),
    ];
  }));
}

const DID = { turn: "a turn of Pi", undo: "taken back", apply: "a patch put in" };
const what = (c) => c.label || "no words with it";
const named = (c) => [c.files.join(", "), c.total > c.files.length && ` and ${count(c.total - c.files.length)} more`];
/// Of a change of its own, or of a run.
const source = (c) => c.of && (/^r/.test(c.of) ? h("a", { href: to.run(c.of) }, h("code", null, c.of)) : h("code", null, c.of));

const changed = (id, root) => (c) => h("li", { "data-key": c.id },
  c.gone !== false ? what(c) : h("a", { href: to.change(id, c.id) }, what(c)),
  h("div.quiet", null, DID[c.kind] || known(c.kind), c.of && [" of ", source(c)], ", ", when(c.at), ", ", some(c.total, "file"), c.total > 0 && [": ", named(c)],
    c.directory !== root && [", in ", h("code", null, known(c.directory))], c.gone ? ". Its text is gone" : c.gone === null && ". It cannot be read while the directory of the project is not there"));

// Keep the disclosure open across live updates and a trip to the detail page.
export function journal(key, glyph, label, amount, recent, hint, ...children) {
  return h("div.journal", { "data-key": key }, fold(key, false, [icon(glyph), h("b", null, label), h("span.journal-count", null, amount),
    h("span.journal-recent", null, recent), hint], h("div.journal-body", null, children)));
}

const FEW = 5;
/// What turns and patches changed in the files.
export function changes(id, root, compact = false) {
  const r = use(at(id, "changes"));
  if (!r.error && !r.data?.total) return compact && !r.data ? part(r) : null;
  return part(r, ({ changes: all, total }) => {
    const list = (some) => h("ul.plain.changes", null, some.map(changed(id, root)));
    return journal(`changes ${id}`, "branch", tr("Changes", "변경 사항"), count(total), all.length ? what(all[0]) : "",
      all.length && h("span.age", null, when(all[0].at)), list(all.slice(0, FEW)),
      all.length > FEW && h("details", null, h("summary", null, tr(`${count(all.length - FEW)} before`, `이전 변경 ${count(all.length - FEW)}개`)), list(all.slice(FEW))),
      total > all.length && empty(`The last ${count(all.length)} of ${count(total)}.`));
  });
}

export function change(id, name, draw) {
  const path = at(id, `changes/${encodeURIComponent(name)}/patch`);
  let shown = null, checked; // Keep folds and loaded pages across identical refreshes.
  let busy = false, status, closed = false;
  async function undo(got, dry_run) {
    if (closed || busy || reads() !== false || shown?.got !== got) return;
    busy = true;
    status = note("quiet", dry_run ? "Checking for conflicts…" : "Undoing…");
    draw();
    try {
      const done = await act(at(id, "undo"), { change: name, tree: got.tree, before: got.before, dry_run });
      if (closed) return;
      if (shown?.got !== got) { busy = false; draw(); return; }
      if (dry_run && done.result === "fits") {
        status = null;
        ask("Undo this change?", [h("p", null, "Reverse the reviewed diff in ", h("code", null, done.directory), ". No commit will be made. OMS records a new checkpoint."),
          h("p", null, got.files.map((f) => f.path).join(", "))], "Undo change", () => undo(got, false));
      } else if (done.result === "already") status = note("quiet", "The change is already absent.");
      else if (done.result === "undone") {
        status = note("good", "Change undone. See project changes for the reverse checkpoint.");
        refresh(at(id, "changes"));
      } else status = note("warn", "Undo not confirmed. Check the files.");
    } catch (e) { status = note("warn", e.message, dry_run ? "" : " Check the files before retrying."); }
    busy = false;
    if (!closed) draw();
  }
  return {
    close() { closed = true; },
    title: () => (shown ? what(shown.got.change) : "Change"),
    up: () => to.project(id),
    render() {
      const r = use(path);
      if (unheard(r)) return [title("Change"), note("warn", "OMS keeps no such change of this project any more."), h("a", { href: to.project(id) }, "Go to the project")];
      if (r.data && checked !== r.data) {
        if (shown && JSON.stringify(shown.got) !== JSON.stringify(r.data)) {
          shown = null;
          status = note("warn", tr("Change updated. Review the new diff before undoing.", "변경 내용이 갱신됐습니다. 되돌리기 전에 새 차이를 확인하세요."));
        }
        checked = r.data;
      }
      return [title(r.data ? what(r.data.change) : "Change"), part(r, ({ change: c }) => [
        note("quiet", "What was changed then; the files can be different now.", !r.data.before && " To take it back, ask Pi."),
        facts([
          ["Came of", [DID[c.kind] || known(c.kind), c.of && [" of ", source(c)]]],
          ["When", when(c.at)],
          ["Kept until", c.kept_until && stamp(c.kept_until)],
          ["Not in it", c.left_out.length > 0 && h("ul.plain", null, c.left_out.map((f) => h("li", null, h("code", null, f))))],
        ], "wide"),
        r.data.redacted && note("quiet", "Keys that OMS recognizes are left out here."),
        h("div", { "data-slot": "patch" }),
        reads() === false && (r.data.before ? [button("Check undo…", () => undo(shown?.got, true), busy), status] : note("quiet", "Browser undo needs a complete text diff in the main worktree. Review other changes in Pi.")),
      ])];
    },
    drawn(main) {
      const slot = main.querySelector('[data-slot="patch"]');
      const got = slot && use(path).data;
      if (!got) return;
      shown ??= { got, el: diff({ ...got }, (offset) => get(`${path}?offset=${offset}`), draw) };
      if (shown.el.parentNode !== slot) slot.replaceChildren(shown.el);
    },
  };
}
