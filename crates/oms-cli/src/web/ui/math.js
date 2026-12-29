// Formulas in a text. KaTeX (in katex/, which is not ours) draws them, and is loaded once a page has
// one. Until then, and where it cannot, the source stands there as the author wrote it.
import { h } from "./dom.js";

/// What is longer stays source, and so does what nests deeper once it is drawn: a browser needs
/// seconds for boxes in boxes, or never ends. Elements of formulas in a page, and drawings kept.
const LONGEST = 4000;
const DEEPEST = 150;
const MOST = 100_000;
const KEPT = 1000;
/// After the files did not come they are asked for again, but not at each draw.
const AGAIN = 30_000;
const OPTIONS = { trust: false, throwOnError: false, strict: "ignore", errorColor: "var(--bad)", maxSize: 20, maxExpand: 500 };
const HERE = new URL("./katex/", import.meta.url);

/// One formula, still as its source.
export const formula = ({ tex, display }) => {
  const source = display ? `$$${tex}$$` : `$${tex}$`;
  // The page leaves what is drawn in it alone, and goes by the source to tell it from another one.
  return h("span.math", { class: display && "display", "data-slot": "math", "data-tex": source }, h("code", null, source));
};

/// Such as `$5 and 10$`, `$` in a price list, or `${A}` of a shell: a dollar that is none of a formula.
const WORDS = /[A-Za-z]{2,}\s+\w{2,}|^\d[\d.,]*\s+(?:[A-Za-z]{2}|\|)|[\uac00-\ud7a3]/;
function money(tex, before, after) {
  if (/^[\s).,;:!?'"\]}]|\s$/.test(tex) || /[{]/.test(after) || (tex[0] === "(" && after === "(")) return true;
  // 3$\times$3 is meant, US$5 or $HOME:$PATH are not.
  return !/^\\[A-Za-z]/.test(tex) && (/[A-Za-z0-9]/.test(before + after) || (!/[\\^_=]/.test(tex) && WORDS.test(tex)));
}
const ONE = /\$((?:\\[^\n]|[^\\\n$]){1,1000})\$/y;
const CLOSE = { "$$": "$$", "\\(": "\\)", "\\[": "\\]" };

/// Tells of a `$` or a backslash in `text` which formula begins there: {tex, display, end}, or null.
export function finder(text) {
  // A text can open many and close none. What was once looked for in vain is not looked for again.
  const none = new Set();
  return (at) => {
    const two = text.slice(at, at + 2);
    const close = CLOSE[two];
    if (close) {
      if (none.has(close) || text.startsWith("$$$", at)) return null;
      const to = text.indexOf(close, at + 2);
      if (to < 0) none.add(close);
      const tex = to < 0 ? "" : text.slice(at + 2, to).trim();
      return tex ? { tex, display: two !== "\\(", end: to + 2 } : null;
    }
    ONE.lastIndex = at;
    const one = text[at] === "$" && ONE.exec(text);
    if (!one || money(one[1], text[at - 1] ?? "", text[ONE.lastIndex] ?? "")) return null;
    return { tex: one[1], display: false, end: ONE.lastIndex };
  };
}

// ---- Drawing

let katex = null;
let loading = null;
let failed = -AGAIN;

async function load() {
  const sheet = h("link", { rel: "stylesheet", href: new URL("katex.min.css", HERE).href });
  const styled = new Promise((done, not) => { sheet.onload = done; sheet.onerror = not; });
  document.head.append(sheet);
  try {
    await Promise.all([styled, import(new URL("katex.min.js", HERE))]);
    await import(new URL("mhchem.min.js", HERE)); // needs the first
    // Letters that come later would change the lines that they stand in.
    await Promise.allSettled(["1em KaTeX_Main", "italic 1em KaTeX_Math"].map((font) => document.fonts.load(font)));
    document.addEventListener("copy", copy);
    ({ katex } = globalThis);
  } catch (e) {
    sheet.remove();
    throw e;
  }
}

/// How many elements a drawing will have, or null if they nest too deep. Some have a style written
/// out, which the policy of the page forbids: only what is read aloud, where it does nothing.
function size(tree) {
  let [n, deep] = [0, 0];
  for (let all = [tree]; all.length; all = all.flatMap((e) => e.children ?? [])) {
    n += all.length;
    if (++deep > DEEPEST) return null;
    for (const e of all) delete e.attributes?.style;
  }
  return n;
}

/// Drawn ones by their source, the last used at the end: {node, size}. Null cannot be drawn.
const drawn = new Map();
function drawing(source, display) {
  let got = drawn.get(source);
  if (got === undefined) {
    got = null;
    const n = display ? 2 : 1;
    try {
      const tree = katex.__renderToDomTree(source.slice(n, -n), { ...OPTIONS, displayMode: display });
      const many = tree.classes.includes("katex-error") ? null : size(tree);
      if (many) got = { node: tree.toNode(), size: many };
    } catch { /* so many braces in each other, for one, that it gives up */ }
  }
  drawn.delete(source);
  drawn.set(source, got);
  if (drawn.size > KEPT) drawn.delete(drawn.keys().next().value);
  return got;
}

const seen = new WeakSet();
/// Draws the formulas that came into `place` since the last time; `draw` draws the page again when
/// that is possible. Called within a draw, so that the place of the reader is held for these too.
export function formulas(place, draw) {
  const fresh = [...place.querySelectorAll(".math")].filter((m) => !seen.has(m));
  if (!fresh.length) return;
  if (!katex) {
    if (!loading && performance.now() - failed > AGAIN)
      loading = load().then(draw, () => { failed = performance.now(); }).finally(() => { loading = null; });
    return;
  }
  let room = MOST - document.querySelectorAll(".math *").length;
  for (const at of fresh) {
    seen.add(at);
    const source = at.dataset.tex;
    const got = source.length <= LONGEST && room > 0 ? drawing(source, at.classList.contains("display")) : null;
    if (!got || got.size > room) continue;
    at.replaceChildren(got.node.cloneNode(true));
    room -= got.size;
  }
}

// ---- Copying

const BLOCK = /^(P|DIV|UL|LI|TR|PRE|H[1-6]|BLOCKQUOTE|TABLE|HR)$/;
function words(node) {
  if (node.nodeType === Node.TEXT_NODE) return node.data;
  if (node.dataset?.tex) return node.dataset.tex;
  if (node.nodeName === "BUTTON") return "";
  const all = [...node.childNodes].map(words).join("");
  return BLOCK.test(node.nodeName) ? `\n${all}\n` : /^T[DH]$/.test(node.nodeName) ? `${all}\t` : all;
}
/// What is drawn would be copied as letters in a heap: its source is what can be used elsewhere.
function copy(e) {
  const chosen = getSelection();
  if (!chosen.rangeCount || chosen.isCollapsed || e.target.closest?.("input, textarea")) return;
  const range = chosen.getRangeAt(0).cloneRange();
  const formula = (node) => (node.closest ? node : node.parentElement)?.closest(".math");
  const [from, to] = [formula(range.startContainer), formula(range.endContainer)];
  if (from) range.setStartBefore(from);
  if (to) range.setEndAfter(to);
  const part = range.cloneContents();
  if (!part.querySelector(".math")) return;
  e.clipboardData.setData("text/plain", words(part).replace(/\n{3,}/g, "\n\n").trim());
  e.preventDefault();
}
