// The files that came of a run on another machine. The core says which it gives, and why not.
import { count, h, known, some, when } from "./dom.js";
import { use } from "./api.js";
import { markdown } from "./md.js";
import { empty, facts, mark, note, part, table, to } from "./parts.js";

const LEVELS = {
  checksum: ["disc", "same checksum"], size: ["query", "same size, not checked"],
  remote_only: ["ring", "only there"], failed: ["cross", "did not come"],
};
/// How much of what the project names is here. Half of it must not look like all.
const COLLECTED = { complete: ["disc", "all named results"], partial: ["bang", "not all named results"], none: ["ring", "no named results"] };

function size(bytes) {
  if (typeof bytes !== "number") return "unknown";
  const [unit, by] = [["GB", 1e9], ["MB", 1e6], ["KB", 1e3]].find(([, n]) => bytes >= n) || ["B", 1];
  return h("span.num", { title: `${count(bytes)} bytes` }, `${by === 1 ? bytes : (bytes / by).toFixed(1)} ${unit}`);
}

/// What a run printed lies at a place of OMS there, which says nothing.
const name = (f) => (f.printed ? h("span", { title: f.from }, "What it printed") : h("code", null, f.from));

/// The tab of a run: it knows which of the files is looked at.
export class Files {
  constructor(id, draw) {
    this.path = `/runs/${encodeURIComponent(id)}`;
    this.draw = draw;
    this.open = null;
    this.sought = false; // the preview was asked for and is not in view yet
  }

  drawn(main) {
    if (this.returnTo != null) {
      const rows = [...main.querySelectorAll(".came tr[data-key]")];
      const row = rows.find((r) => r.dataset.key === this.returnTo);
      this.returnTo = null;
      const trigger = row?.querySelector("button") ?? main.querySelector(".came button");
      trigger?.focus({ preventScroll: true });
      trigger?.scrollIntoView({ block: "center" });
    }
    const at = this.sought && main.querySelector(".came ~ section:not(:has([role=status]))");
    if (!at) return;
    this.sought = false;
    at.scrollIntoView({ block: "nearest" });
  }

  preview({ from, printed, collected_at }) {
    const name = encodeURIComponent(from);
    // What was fetched again is another picture, and a browser keeps the one of an address.
    const src = `/api/v1${this.path}/picture?from=${name}&at=${collected_at}`;
    return part(use(`${this.path}/preview?from=${name}`), ({ picture: p, pdf, binary, too_large, text, cut }) =>
      p ? [empty(`${count(p.width)} \u00d7 ${count(p.height)} pixels`), h("img.picture", { src, width: p.width, height: p.height, alt: `The picture ${from}. If you see only this, your browser cannot show it.` })]
      : pdf ? h("p", null, h("a", { href: src, target: "_blank", rel: "noopener" }, "Open the PDF"))
      : binary ? empty(too_large ? "This picture is too large to show here. Download it to see it." : "This is no text.")
      : !text ? empty("It is empty.")
      : [cut && empty(printed ? "Only its end:" : "Only its beginning:"), !printed && /\.(md|markdown)$/i.test(from) ? markdown(text) : h("pre.lines", { tabindex: "0", "aria-label": `Preview of ${from}` }, text)]);
  }

  row(f, machine) {
    const [shape, word] = LEVELS[f.level] || ["query", known(f.level)];
    const open = this.open === f.from;
    const show = () => { this.open = open ? null : f.from; this.sought = !open; this.draw(); };
    return {
      key: f.from,
      cells: [
        name(f),
        size(f.size),
        [mark(shape, f.level === "remote_only" ? `only on ${machine}` : word), f.provisional && mark("bang", "may still change"),
          f.withheld && h("div.quiet", null, f.withheld)],
        f.collected_at ? when(f.collected_at) : "not here",
        f.withheld ? null : h("div.tools", null,
          h("button", { type: "button", "aria-expanded": String(open), "aria-label": `Preview ${f.printed ? "what it printed" : f.from}`, onclick: show }, "Preview"),
          !f.printed && h("a", { href: `/api/v1${this.path}/file?from=${encodeURIComponent(f.from)}`, download: f.from.split("/").at(-1), "aria-label": `Download ${f.from}` }, "Download")),
      ],
    };
  }

  render() {
    return part(use(`${this.path}/files`), (d) => {
      if (!d.files.length) return empty("Nothing of this run was fetched.");
      const shown = d.files.find((f) => f.from === this.open && !f.withheld);
      const heads = [["File on the machine"], ["Size"], ["Compared with there"], ["Fetched"], ["Look at it"]];
      return [
        facts([["Collected", mark(...(COLLECTED[d.collected] || ["query", known(d.collected)]))], ["Kept in", h("code", null, d.directory)]], "wide"),
        d.later_runs.length > 0 && note("warn", `${some(d.later_runs.length, "later run")} used the same directory there, so these may be of `,
          d.later_runs.map((id, i) => [i > 0 && ", ", h("a", { href: to.run(id) }, h("code", null, id))]), "."),
        h("div.came", null, table("Fetched files", heads, d.files.map((f) => this.row(f, d.machine)))),
        d.files.some((f) => !f.withheld && !f.printed) && empty("A download is the file as it is. It may hold keys that the preview leaves out."),
        shown && h("section", { "data-key": `preview ${shown.from}` }, h("div.title", null, h("h2", null, "Preview of ", shown.printed ? "what it printed" : name(shown)),
          h("button", { type: "button", onclick: () => { this.returnTo = shown.from; this.sought = false; this.open = null; this.draw(); } }, "Close")), this.preview(shown)),
      ];
    });
  }
}
