// Formulas in a text. KaTeX (in katex/, which is not ours) draws them, and is loaded once a page has
// one. Until then, and where it cannot, the source stands there as the author wrote it.
import { h } from "./dom.js";

/// What is longer stays source, and so does what nests deeper or has more elements once it is drawn:
/// a browser needs seconds for boxes in boxes, or never ends.
const LONGEST = 4000;
const DEEPEST = 150;
const LARGEST = 20_000;
/// Elements of all formulas in a page, and how many ms one draw may take for them.
const MOST = 100_000;
const SLICE = 50;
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

/// A dollar that is none of a formula is such as `$5 and 10$`, `$` in a price list, `${A}` or
/// "$A", "$B" of a shell, or `$|^` and `$/` of a pattern.
const NEVER = /^[\s).,;:!?'"\]}\/]|^\|\^|\s$|^[^\\]*"[^\\]*$/;
/// H$_2$O and 3$\times$3 are meant, US$5, $HOME:$PATH and $_GET are not. What is no price and no name
/// may touch a unit or the end of a word: $10^{-5}$M, $n$th.
const SURE = /^(?:\\[A-Za-z]|[_^](?:[^A-Za-z]|.$))/;
const MEANT = /\\|\^|^[A-Za-z]_[\d{]/;
const END = /^(?:th|NN|D)(?!\w)/;
const WORDS = /[A-Za-z]{2,}\s+\w{2,}|^\d[\d.,]*\s+(?:[A-Za-z]{2}|\|)|[\uac00-\ud7a3]/;
function money(tex, before, after) {
  if (NEVER.test(tex) || after[0] === "{" || (tex[0] === "(" && after[0] === "(")) return true;
  if (SURE.test(tex)) return false;
  if (/[A-Za-z0-9]/.test(before) || (/^\w/.test(after) && !MEANT.test(tex) && !(tex.length === 1 && END.test(after)))) return true;
  return !(tex.includes("\n") ? /[\\^]/ : /[\\^_=]/).test(tex) && (tex.includes("\n") || WORDS.test(tex));
}
/// A long one may go on in the next line.
const ONE = /\$((?:\\.|[^\\\n$]|\n(?!\s*\n)){1,1000})\$/y;
const CLOSE = { "$$": "$$", "\\(": "\\)", "\\[": "\\]" };
/// These are formulas without any sign around them too.
const BARE = /\\begin\{((?:align|alignat|equation|gather)\*?)\}/y;

/// Tells of a `$` or a backslash in `text` which formula begins there: {tex, display, end}, or null.
export function finder(text) {
  // A text can open many and close none. What was once looked for in vain is not looked for again.
  const none = new Set();
  return (at) => {
    const two = text.slice(at, at + 2);
    BARE.lastIndex = at;
    const name = two === "\\b" && BARE.exec(text)?.[1];
    const close = name ? `\\end{${name}}` : CLOSE[two];
    if (close) {
      if (none.has(close) || text.startsWith("$$$", at)) return null;
      const to = text.indexOf(close, at + 2);
      if (to < 0) none.add(close);
      if (to < 0) return null;
      const end = to + close.length;
      const tex = name ? text.slice(at, end) : text.slice(at + 2, to).trim();
      // `$$HOME and $$x` is none either.
      if (!tex || (two === "$$" && /\w/.test(text[end] ?? "") && !/[\\^_=]/.test(tex))) return null;
      return { tex, display: two !== "\\(", end };
    }
    ONE.lastIndex = at;
    const one = text[at] === "$" && ONE.exec(text);
    if (!one || money(one[1], text[at - 1] ?? "", text.slice(ONE.lastIndex, ONE.lastIndex + 3))) return null;
    return { tex: one[1], display: false, end: ONE.lastIndex };
  };
}

// ---- Drawing

let katex = null;
let loading = null;
let failed = -AGAIN;
let tries = 0;

async function load() {
  // A browser remembers a script that did not come, and asks for another address only.
  const from = (name) => new URL(tries > 1 ? `${name}?${tries}` : name, HERE).href;
  tries++;
  const sheet = h("link", { rel: "stylesheet", href: from("katex.min.css") });
  const styled = new Promise((done, not) => { sheet.onload = done; sheet.onerror = not; });
  document.head.append(sheet);
  try {
    await Promise.all([styled, import(from("katex.min.js"))]);
    await import(from("mhchem.min.js")); // needs the first
    // Letters that come later would change the lines that they stand in.
    await Promise.allSettled(["1em KaTeX_Main", "italic 1em KaTeX_Math"].map((font) => document.fonts.load(font)));
    document.addEventListener("copy", copy);
    // Those without room get it once the reader stays near them.
    let rest;
    addEventListener("scroll", () => { clearTimeout(rest); if (waits) rest = setTimeout(waits, 150); }, { passive: true });
    ({ katex } = globalThis);
  } catch (e) {
    sheet.remove();
    throw e;
  }
}

/// What KaTeX is given for a formula, or null if that stays source: one short definition can stand for
/// more than any browser holds, and a sign by its number can turn words round.
const REFUSED = /\\(?:[a-z]?def|(?:future)?let|(?:re)?newcommand|providecommand|char)(?![A-Za-z])|\\[A-Za-z]*@/;
export function given(source, display) {
  const n = display ? 2 : 1;
  const tex = source.slice(n, -n);
  if (tex.length > LONGEST || REFUSED.test(tex)) return null;
  // KaTeX knows no labels. After a % it would drop the rest of the line, where a share is meant.
  return tex.replace(/\\label\{[^{}]*\}/g, "").replace(/\\[^]|%/g, (sign) => (sign === "%" ? "\\%" : sign));
}

/// How many elements a drawing will have, or 0 if they are too many or nest too deep. Some have a
/// style written out, which the policy of the page forbids: only what is read aloud, where it does nothing.
function size(tree) {
  let [n, deep] = [0, 0];
  for (let all = [tree]; all.length; all = all.flatMap((e) => e.children ?? [])) {
    n += all.length;
    if (++deep > DEEPEST || n > LARGEST) return 0;
    for (const e of all) delete e.attributes?.style;
  }
  return n;
}

/// How many elements each formula has once it is drawn. One with 0 stays source.
const sizes = new WeakMap();
function drawing(at) {
  let tree = null;
  try {
    const display = at.classList.contains("display");
    const tex = given(at.dataset.tex, display);
    if (tex !== null) tree = katex.__renderToDomTree(tex, { ...OPTIONS, displayMode: display });
  } catch { /* so many braces in each other, for one, that it gives up */ }
  sizes.set(at, !tree || tree.classes.includes("katex-error") ? 0 : size(tree));
  return tree;
}
const written = (at) => at.firstChild.nodeName === "CODE";
const undo = (at) => at.replaceChildren(h("code", null, at.dataset.tex));

let waits = null; // draws the page again, while some formulas have no room
/// Draws the formulas in `place`; `draw` draws the page again when there is more to do. Called within
/// a draw, so that the place of the reader is held for these too. `eye` is the height the reader looks at.
export function formulas(place, draw, eye = innerHeight / 2) {
  waits = null;
  const all = [...place.querySelectorAll(".math")];
  const open = (at) => written(at) && sizes.get(at) !== 0;
  if (!all.some(open)) return;
  if (!katex) {
    if (!loading && performance.now() - failed > AGAIN)
      loading = load().then(draw, () => { failed = performance.now(); }).finally(() => { loading = null; });
    return;
  }
  // The nearest come first, and for them those far away give their room back.
  const far = new Map(all.map((at) => [at, Math.abs(at.getBoundingClientRect().top - eye)]));
  all.sort((a, b) => far.get(a) - far.get(b));
  const drawn = all.filter((at) => !written(at));
  let used = drawn.reduce((n, at) => n + sizes.get(at), 0);
  const until = performance.now() + SLICE;
  for (const at of all.filter(open)) {
    if (performance.now() > until) return draw();
    const tree = sizes.has(at) ? null : drawing(at);
    const more = sizes.get(at);
    if (!more) continue;
    while (used + more > MOST && far.get(drawn.at(-1)) > far.get(at) + innerHeight) {
      used -= sizes.get(drawn.at(-1));
      undo(drawn.pop());
    }
    if (used + more > MOST) {
      waits = draw;
      return;
    }
    at.replaceChildren((tree ?? drawing(at)).toNode());
    used += more;
  }
}

// ---- Copying

/// What is drawn would be copied as letters in a heap. So the sources stand there for a moment, and
/// the browser says what is chosen, as it does without formulas: not what is folded away.
function copy(e) {
  const chosen = getSelection();
  if (!chosen.rangeCount || chosen.isCollapsed || e.target.closest?.("input, textarea")) return;
  const all = [...document.querySelectorAll(".math")].filter((at) => !written(at) && chosen.containsNode(at, true));
  if (!all.length) return;
  const was = [chosen.anchorNode, chosen.anchorOffset, chosen.focusNode, chosen.focusOffset];
  const [x, y] = [scrollX, scrollY];
  const kept = all.map((at) => [at, at.firstChild, at.scrollLeft, at.firstChild.scrollLeft]);
  const range = chosen.getRangeAt(0).cloneRange();
  if (all[0].contains(range.startContainer)) range.setStartBefore(all[0]);
  if (all.at(-1).contains(range.endContainer)) range.setEndAfter(all.at(-1));
  all.forEach(undo);
  chosen.removeAllRanges();
  chosen.addRange(range);
  e.clipboardData.setData("text/plain", String(chosen));
  e.preventDefault();
  for (const [at, drawing, left, inner] of kept) {
    at.replaceChildren(drawing);
    [at.scrollLeft, drawing.scrollLeft] = [left, inner];
  }
  chosen.setBaseAndExtent(...was);
  scrollTo(x, y);
}
