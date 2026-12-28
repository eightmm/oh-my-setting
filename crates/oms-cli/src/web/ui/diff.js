// A patch as files that can be found, folded and read line by line.
import { count, h, some } from "./dom.js";
import { note } from "./parts.js";
import { pieces, windowed } from "./lines.js";

const HUNK = /^@@+ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/// Inside a hunk every line has a prefix, so `diff --git` at the start of a line always is a
/// header, while `---` is one only before the first hunk.
function parse(text) {
  const files = [];
  let file = null;
  let old = 0;
  let now = 0;
  let inside = false;
  let binary = false;
  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();
  for (const line of lines) {
    if (line.startsWith("diff --git ") || !file) {
      file = { path: line.replace(/^diff --git (?:a\/)?/, "").replace(/ b\/.*$/, ""), rows: [] };
      files.push(file);
      inside = binary = false;
      if (line.startsWith("diff --git ")) continue;
    }
    const hunk = HUNK.exec(line);
    if (hunk) {
      inside = true;
      [old, now] = [Number(hunk[1]), Number(hunk[2])];
      file.rows.push({ kind: "hunk", text: line });
    } else if (inside) {
      const kind = { "+": "add", "-": "del", " ": "same" }[line[0]] || "meta";
      file.rows.push({ kind, text: line, old: kind === "del" || kind === "same" ? old++ : "", now: kind === "add" || kind === "same" ? now++ : "" });
    } else {
      if (line.startsWith("+++ b/")) file.path = line.slice(6);
      if (line.startsWith("rename to ")) file.path = line.slice(10);
      if (/^(index |--- |\+\+\+ )/.test(line) || binary) continue;
      binary = line === "GIT binary patch";
      file.rows.push({ kind: "meta", text: binary ? "Binary content, not shown." : line });
    }
  }
  return files;
}

const row = (r) => h("div", { class: `line ${r.kind}` },
  h("span.no", { "data-old": r.old, "data-now": r.now, "aria-hidden": "true" }), h("span", null, r.text || " "));

/// The rest of a very long line follows as rows without a number.
const long = (r) => (r.text.length <= 6000 ? r : pieces(r.text).map((text, i) => (i ? { kind: r.kind, text } : { ...r, text })));

const size = (f) => (!f ? null : f.added === null && f.deleted === null ? "binary" : [
  h("span.added", null, `+${count(f.added)}`), " ", h("span.deleted", null, `-${count(f.deleted)}`)]);

/// `files` counts the whole patch in its order; `text` can end before that. The names that the
/// user picks go into `chosen`, and `picked` is told; the page shows the boxes only to who may.
export function diff({ files, text, cut }, chosen, picked) {
  const parts = parse(text);
  const all = Array.from({ length: Math.max(files.length, parts.length) }, (_, i) =>
    ({ path: files[i]?.path ?? parts[i].path, counts: files[i], rows: parts[i]?.rows }));
  const closed = [];
  const blocks = all.map((f) => {
    if (!f.rows) return null;
    const body = h("div.lines.code", { tabindex: "0", role: "region", "aria-label": f.path });
    body.append(...windowed(f.rows.flatMap(long), (r) => r.text.length, row).map((c) => c.el));
    const fold = h("button.fold", { type: "button", "aria-expanded": "true" }, h("b", null, f.path), " ", h("span", null, size(f.counts)));
    const set = (open) => { fold.setAttribute("aria-expanded", String(open)); body.hidden = !open; };
    fold.onclick = () => set(body.hidden);
    closed.push(set);
    return h("section.file", null, h("h3", null, fold), body);
  });
  const jump = (i) => {
    const go = () => blocks[i].scrollIntoView();
    closed[blocks.slice(0, i).filter(Boolean).length](true);
    go();
    // Again once what is above has its real height.
    setTimeout(go, 80);
    blocks[i].querySelector("button").focus({ preventScroll: true });
  };
  const pick = (path) => all.length > 1 && h("label.pick", null, h("input", { type: "checkbox", "aria-label": `Choose ${path}`,
    onchange: (e) => { chosen[e.target.checked ? "add" : "delete"](path); picked(); } }));
  let open = true;
  const fold = h("button", { type: "button", onclick: () => {
    open = !open;
    for (const set of closed) set(open);
    fold.textContent = open ? "Fold all" : "Unfold all";
  } }, "Fold all");
  return h("div", null,
    cut ? note("warn", `This patch goes on: its last ${count(cut)} bytes are not shown here. Read it whole in Pi or with Git.`) : null,
    h("div.title", null, h("h2", null, some(all.length, "file")), all.length > 1 && fold),
    h("ul.files", null, all.map((f, i) => h("li", null, pick(f.path), blocks[i]
      ? h("button.row.jump", { type: "button", onclick: () => jump(i) }, h("span.name", null, f.path), h("span.num", null, size(f.counts)))
      : h("span.row.jump", null, h("span.name", null, f.path), h("span.num", null, size(f.counts), " not in the part shown"))))),
    blocks);
}
