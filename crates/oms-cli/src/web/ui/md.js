// The little of Markdown that reports use, as DOM nodes. In a report links stay text: a worker wrote
// it. In what Pi says an address can be opened, and is always the one that is read there.
import { clean, h } from "./dom.js";

const ADDRESS = /(https?:\/\/[\x21\x23-\x3b\x3d\x3f-\x7e]*[A-Za-z0-9\/])/;
const linked = (text) => text.split(ADDRESS).map((piece, i) => (i % 2 ? h("a", { href: piece, target: "_blank", rel: "noopener noreferrer" }, piece) : piece));

const inline = (text, links) =>
  text.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/).map((piece) => {
    if (piece.length > 2 && piece.startsWith("`") && piece.endsWith("`")) return h("code", null, piece.slice(1, -1));
    if (piece.length > 4 && piece.startsWith("**") && piece.endsWith("**")) return h("strong", null, inline(piece.slice(2, -2), links));
    return links ? linked(piece) : piece;
  });

const FENCE = /^\s*(```|~~~)/;
const HEAD = /^(#{1,6})\s+(.*)$/;
const QUOTE = /^\s{0,3}>\s?/;
const RULE = /^\s{0,3}(?:-{3,}|\*{3,}|_{3,})\s*$/;
const ROW = /^\s*\|/;
/// What stands below the head of a table, and only there.
const BELOW = /^[\s|:-]*-[\s|:-]*$/;
const cells = (line) => line.trim().replace(/^\|/, "").replace(/\|$/, "").split(/(?<!\\)\|/).map((c) => c.trim().replaceAll("\\|", "|"));

function table(lines, links) {
  const [head, , ...body] = lines.map(cells);
  const row = (tag) => (all) => h("tr", null, head.map((_, i) => h(tag, null, inline(all[i] ?? "", links))));
  return h("div.wide", { tabindex: "0" }, h("table", null, h("thead", null, row("th")(head)), h("tbody", null, body.map(row("td")))));
}

const ITEM = /^(\s*)(?:[-*+]|(\d{1,4})[.)])\s+(.*)$/;

export function markdown(text, links = false) {
  const out = [];
  // Clean first: `.` stops at some characters, and a pattern would then try every space before.
  const lines = clean(text).split("\n");
  let words = [];
  const flush = () => {
    if (words.length) out.push(h("p", null, inline(words.join("\n"), links)));
    words = [];
  };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fence = FENCE.exec(line);
    const head = HEAD.exec(line);
    const item = ITEM.exec(line);
    if (QUOTE.test(line)) {
      flush();
      const body = [line];
      while (i + 1 < lines.length && QUOTE.test(lines[i + 1])) body.push(lines[++i]);
      out.push(h("blockquote", null, inline(body.map((l) => l.replace(QUOTE, "")).join("\n"), links)));
    } else if (RULE.test(line)) {
      flush();
      out.push(h("hr"));
    } else if (ROW.test(line) && BELOW.test(lines[i + 1] ?? "")) {
      flush();
      const body = [line];
      while (i + 1 < lines.length && ROW.test(lines[i + 1])) body.push(lines[++i]);
      out.push(table(body, links));
    } else if (fence || ROW.test(line)) {
      // Code, or lines with columns of their own.
      flush();
      const body = fence ? [] : [line];
      const more = fence ? (l) => !l.trim().startsWith(fence[1]) : (l) => ROW.test(l);
      while (i + 1 < lines.length && more(lines[i + 1])) body.push(lines[++i]);
      if (fence) i++;
      out.push(h("pre", { tabindex: "0" }, body.join("\n")));
    } else if (head) {
      flush();
      // The page has its own h1 and h2.
      out.push(h(`h${Math.min(6, head[1].length + 2)}`, null, inline(head[2], links)));
    } else if (item) {
      flush();
      const body = [item[3]];
      while (i + 1 < lines.length && /^\s+\S/.test(lines[i + 1]) && !ITEM.test(lines[i + 1]) && !FENCE.test(lines[i + 1]))
        body.push(lines[++i].trim());
      const deep = Math.min(4, Math.floor(item[1].length / 2));
      out.push(h("div.item", { class: `deep${deep}` }, h("span.dot", null, item[2] ? `${item[2]}.` : "\u2022"), h("div", null, inline(body.join("\n"), links))));
    } else if (!line.trim()) flush();
    else words.push(line);
  }
  flush();
  return h("div.report", null, out);
}
