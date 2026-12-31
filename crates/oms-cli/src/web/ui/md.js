// The little of Markdown that Pi and workers use, as DOM nodes. In a report links stay text: a
// worker wrote it. In what Pi says an address can be opened, and the reader sees where it leads.
import { listing } from "./code.js";
import { clean, h } from "./dom.js";
import { finder, formula } from "./math.js";

const ADDRESS = /https?:\/\/[\x21\x23-\x3b\x3d\x3f-\x7e]*[A-Za-z0-9\/]/y;
/// [words](address "title"), where words and address may hold a pair of brackets.
const LINK = /\[((?:\\.|[^\[\]\\\n]|\[[^\[\]\\\n]*\])+)\]\(((?:https?:\/\/|artifacts\/|docs\/)(?:[^\s()<>"]|\([^\s()<>"]*\))+)(?: +"[^"\n]*")?\)/y;
const BREAK = /<br ?\/?>\n?/iy;
const CODE = /`[^`\n]+`|```(?:[^`\n]|``?(?!`))+```|``(?:[^`\n]|`(?!`))+``/y;
const ticks = (text) => /^`+/.exec(text)[0].length;
/// Where something can begin that is not a plain word.
const NEXT = /[`\\$*[<]|~~|https?:\/\//g;
const ESCAPED = /[$*`~_#]/;
const MARKS = { "*": (all) => h("em", null, all), "**": (all) => h("strong", null, all), "***": (all) => h("strong", null, h("em", null, all)), "~~": (all) => h("del", null, all) };
const at = (pattern, text, i) => { pattern.lastIndex = i; return pattern.exec(text); };
const NAME = /[A-Za-z0-9]/;
/// Marks that wait at once: a list of *.py, *.js opens many and ends none.
const OPEN = 50;
/// A part of a word, as in API**s**. 2**3 is none.
const WITHIN = /\*\*[^\s*]+\*\*(?!\w)/y;
/// What touches a formula stays on its line, as far as it is no long word, nor the formula a long one.
const SHORT = 60;
const LEFT = /(?<![\w(])[\w(]{1,12}$/;
const RIGHT = /[\w\uac00-\ud7a3-]{0,12}(?![\w\uac00-\ud7a3-])[.,;:!?)\]\u2026]{0,3}/y;

const address = (href, ...body) => h("a", { href, target: "_blank", rel: "noopener noreferrer" }, body);
function link([all, words, href], links) {
  if (href.startsWith("artifacts/") || href.startsWith("docs/")) {
    // Only an assistant entry with a matching server receipt can offer a preview.
    return typeof links === "function" ? links(href, words) ?? all : all;
  }
  let host;
  try { ({ host } = new URL(href)); } catch { return all; }
  if (words === href) return address(href, href);
  const a = address(href, inline(words, false), " ", h("span.host", null, host));
  a.title = clean(href);
  return a;
}

/// Code and formulas come first, so that what stands in them is no sign for anything else.
function inline(text, links) {
  const formulaAt = finder(text);
  let nodes = [];
  let words = "";
  const open = []; // marks that wait for their end: {mark, nodes} with what came before each
  const put = (node) => { if (words) nodes.push(words); words = ""; if (node) nodes.push(node); };
  /// Ends the last mark: as its element, or as the signs that it was written with.
  const end = (whole) => {
    put();
    const { mark, nodes: before } = open.pop();
    // Into what was there: a copy for each of many would take long.
    if (whole) before.push(MARKS[mark](nodes));
    else for (const node of [mark, ...nodes]) before.push(node);
    nodes = before;
  };
  for (let i = 0; i < text.length;) {
    const next = at(NEXT, text, i)?.index ?? text.length;
    words += text.slice(i, next);
    i = next;
    const c = text[i];
    let found;
    if ((c === "$" || c === "\\") && (found = formulaAt(i))) {
      i = found.end;
      if (found.display) {
        // It has lines of its own.
        words = words.replace(/\n$/, "");
        if (text[i] === "\n") i++;
        put(formula(found));
      } else if (found.tex.length > SHORT) put(formula(found));
      else {
        const left = LEFT.exec(words.slice(-13))?.[0] ?? "";
        const right = at(RIGHT, text, i)?.[0] ?? "";
        words = words.slice(0, words.length - left.length);
        i += right.length;
        put(left || right ? h("span.near", null, left, formula(found), right) : formula(found));
      }
    } else if (c === "\\") {
      const sign = text[i + 1] ?? "";
      words += ESCAPED.test(sign) ? sign : c + sign;
      i += 2;
    } else if (c === "`" && (found = at(CODE, text, i))) {
      const n = ticks(found[0]);
      put(h("code", null, n > 1 ? found[0].slice(n, -n).trim() : found[0].slice(n, -n)));
      i += found[0].length;
    } else if (c === "<" && (found = at(BREAK, text, i))) {
      put(h("br"));
      i += found[0].length;
    } else if (c === "[" && links && (found = at(LINK, text, i))) {
      if (text[i - 1] === "!") words = words.slice(0, -1); // a picture elsewhere is not fetched
      put(link(found, links));
      i += found[0].length;
    } else if (c === "h" && (found = at(ADDRESS, text, i))) {
      if (links) put(address(found[0], found[0]));
      else words += found[0];
      i += found[0].length;
    } else if (c === "*" || c === "~") {
      let n = 1;
      while (text[i + n] === c) n++;
      let mark = text.slice(i, i + n);
      // `**bold *and both***` ends one after the other.
      if (n === 3 && open.at(-1)?.mark[0] === c && !open.some((o) => o.mark === mark)) mark = open.at(-1).mark;
      const [before, after] = [text[i - 1] ?? " ", text[i + mark.length] ?? " "];
      const was = open.findLastIndex((o) => o.mark === mark);
      const within = mark === "**" && NAME.test(before) && at(WITHIN, text, i);
      i += mark.length;
      // One of a program that waits since long, as in **kwargs, is not ended by a part of a word.
      if (was >= 0 && /\S/.test(before) && (mark !== "*" || !NAME.test(after)) && !(within && nodes.some((n) => typeof n !== "string"))) {
        while (open.length > was + 1) end(false);
        end(true);
      } else if (open.length < OPEN && Object.hasOwn(MARKS, mark) && /\S/.test(after) && (!NAME.test(before) || within || (mark === "**" && !NAME.test(after)))) {
        put();
        open.push({ mark, nodes });
        nodes = [];
      } else words += mark;
    } else if (c) {
      // A row of dollars or ticks that begins nothing is passed whole.
      const from = i++;
      while (c !== "[" && text[i] === c) i++;
      words += text.slice(from, i);
    }
  }
  while (open.length) end(false);
  put();
  return nodes;
}

const FENCE = /^\s*(`{3,}|~{3,})\s*([^`\s]*)(.*)$/;
/// [sign, language] of the line that begins a block of code; what ends in its own line is none.
const fence = (line) => { const [, sign, name, rest] = FENCE.exec(line) ?? []; return sign && !(sign[0] === "`" && rest.includes("`")) ? [sign, name] : null; };
const HEAD = /^(#{1,6})\s+(.*)$/;
const QUOTE = /^\s{0,3}>\s?/;
const RULE = /^\s{0,3}(?:-{3,}|\*{3,}|_{3,})\s*$/;
const ROW = /^\s*\|/;
/// What stands below the head of a table, and only there.
const BELOW = /^[\s|:-]+$/;
const headed = (line, below = "") => line.includes("|") && ["|", "-"].every((sign) => below.includes(sign)) && BELOW.test(below);
/// `2026. 12. 29.` is a date and no list.
const ITEM = /^(\s*)(?:[-*+]|(\d{1,4})[.)](?!\s+\d{1,2}[.)](?:\s|$)))\s+(.*)$/;
const TASK = /^\[([ xX])\]\s+/;
/// A formula of more lines, from the start of one.
const SHOWN = /^\s*(\$\$(?!\$)|\\\[|\\begin\{(?:align|alignat|equation|gather)\*?\})(.*)$/;
const indent = (line) => /^\s*/.exec(line)[0].length;

/// The cells of a row. A | in code or in a formula ends none.
function cells(line) {
  const text = line.trim().replace(/^\|/, "").replace(/(?<!\\)\|$/, "");
  const formulaAt = finder(text);
  const all = [""];
  for (let i = 0; i < text.length;) {
    const next = at(/[`\\$|]/g, text, i)?.index ?? text.length;
    let piece = text.slice(i, next);
    i = next;
    const c = text[i];
    const found = c === "`" ? at(CODE, text, i) : c === "$" || c === "\\" ? formulaAt(i) : null;
    if (found) {
      const to = found.end ?? i + found[0].length;
      piece += found.end ? text.slice(i, to) : found[0].replaceAll("\\|", "|");
      i = to;
    } else if (c === "\\") {
      piece += text[i + 1] === "|" ? "|" : text.slice(i, i + 2);
      i += 2;
    } else if (c) {
      if (c !== "|") piece += c;
      i++;
    }
    all[all.length - 1] += piece;
    if (c === "|" && !found) all.push("");
  }
  return all.map((cell) => cell.trim());
}

/// More cells than this are lines, not a table: each row has as many as the head.
const CELLS = 20_000;
/// From so many rows on it scrolls in its own box, below its head.
const TALL = 20;
function table(lines, links) {
  const [head, below, ...body] = lines.map(cells);
  if (head.length * body.length > CELLS) return h("pre", { tabindex: "0" }, lines.join("\n"));
  const sides = below.map((c) => (/^:.*:$/.test(c) ? "middle" : c.endsWith(":") ? "right" : null));
  const row = (tag) => (all) => h("tr", null, head.map((_, i) => h(tag, { class: sides[i] }, inline(all[i] ?? "", links))));
  return h("div.wide", { tabindex: "0", class: body.length > TALL && "tall" }, h("table", null, h("thead", null, row("th")(head)), h("tbody", null, body.map(row("td")))));
}

/// Lists and quotes in each other, at most: what is deeper stays text.
const DEEP = 8;

function blocks(lines, links, deep) {
  const out = [];
  let words = [];
  let list = null; // the list that the next item goes on with
  let until = {}; // up to where a formula of more lines was looked for in vain
  const put = (node) => { out.push(node); list = null; };
  const flush = () => {
    if (words.length) put(h("p", null, inline(words.join("\n"), links)));
    words = [];
  };
  /// The last line of the formula that begins in line `i`, or `i` if none does.
  const shown = (i) => {
    const [, mark, rest] = SHOWN.exec(lines[i]) ?? [];
    const close = mark === "\\[" ? "\\]" : mark?.replace("begin", "end");
    if (!mark || rest.includes(close) || i < until[mark]) return i;
    let to = i + 1;
    // Signs with a line of their own may have empty lines between them.
    while (to < lines.length && !lines[to].includes(close) && (lines[to].trim() || !rest.trim())) to++;
    if (lines[to]?.includes(close)) return to;
    until[mark] = to;
    return i;
  };
  /// The lines of the item that begins in line `i`, as if they stood alone, and the last of them.
  const inside = (i, [, before, , first]) => {
    const [base, wide] = [before.length, lines[i].length - first.length];
    const all = [first];
    while (i + 1 < lines.length) {
      let next = i + 1;
      while (next < lines.length && !lines[next].trim()) next++;
      const line = lines[next] ?? "";
      const by = indent(line);
      if (by <= base || (next > i + 1 && by < base + 2 && line[0] !== "\t")) break;
      if (next > i + 1) all.push("");
      const cut = Math.min(by, wide);
      all.push(line.slice(cut));
      i = next;
      const [sign] = fence(line) ?? [];
      // Code may stand further left than what it belongs to.
      if (sign) while (i + 1 < lines.length) {
        const code = lines[++i];
        all.push(code.slice(Math.min(indent(code), cut)));
        if (code.trim().startsWith(sign)) break;
      }
    }
    return [all, i];
  };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const [sign, language] = fence(line) ?? [];
    const head = HEAD.exec(line);
    const item = deep < DEEP && !RULE.test(line) && ITEM.exec(line);
    const last = shown(i);
    if (last > i) {
      words.push(lines.slice(i, last + 1).filter((l) => l.trim()).join("\n"));
      i = last;
    } else if (deep < DEEP && QUOTE.test(line)) {
      flush();
      const body = [line];
      while (i + 1 < lines.length && QUOTE.test(lines[i + 1])) body.push(lines[++i]);
      put(h("blockquote", null, blocks(body.map((l) => l.replace(QUOTE, "")), links, deep + 1)));
    } else if (RULE.test(line)) {
      flush();
      put(h("hr"));
    } else if (headed(line, lines[i + 1])) {
      flush();
      const row = ROW.test(line) ? ROW : /\|/;
      const body = [line, lines[++i]];
      while (i + 1 < lines.length && row.test(lines[i + 1])) body.push(lines[++i]);
      put(table(body, links));
    } else if (sign) {
      flush();
      const by = indent(line);
      const body = [];
      while (i + 1 < lines.length && !lines[i + 1].trim().startsWith(sign)) body.push(by ? lines[++i].slice(Math.min(by, indent(lines[i]))) : lines[++i]);
      // One that is still written has no end yet.
      const whole = ++i < lines.length;
      const text = body.join("\n");
      put(whole && language === "math" && text.trim() ? h("p", null, formula({ tex: text.trim(), display: true })) : listing(text, language));
    } else if (ROW.test(line)) {
      // Lines with columns of their own.
      flush();
      const body = [line];
      while (i + 1 < lines.length && ROW.test(lines[i + 1])) body.push(lines[++i]);
      put(h("pre", { tabindex: "0" }, body.join("\n")));
    } else if (head) {
      flush();
      // The page has its own h1 and h2.
      put(h(`h${Math.min(6, head[1].length + 2)}`, null, inline(head[2], links)));
    } else if (item) {
      flush();
      if (!list) {
        const now = h("ul.items", { role: "list" });
        put(now);
        list = now;
      }
      const [body, to] = inside(i, item);
      i = to;
      const task = TASK.exec(body[0]);
      if (task) body[0] = body[0].slice(task[0].length);
      const done = task && task[1] !== " ";
      list.append(h("li.item", null, task ? h("span.tick", { class: done && "done", role: "img", "aria-label": done ? "done" : "to do" }) : h("span.dot", null, item[2] ? `${item[2]}.` : "\u2022"),
        h("div", null, blocks(body, links, deep + 1))));
    } else if (!line.trim()) flush();
    else words.push(line);
  }
  flush();
  return out;
}

/// Cleaned first: `.` stops at some characters, and a pattern would then try every space before.
export const markdown = (text, links = false) => h("div.report", null, blocks(clean(text).split("\n"), links, 0));
