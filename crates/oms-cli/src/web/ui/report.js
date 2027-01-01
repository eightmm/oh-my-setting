// Never attach a parsed node, URL, style or event handler supplied by a report.
import { h, svg } from "./dom.js";
import { searchText, tr } from "./desk.js";

const MAX = 20_000;
/// Cells of a CSV file that are read, and those that are drawn at a time.
const CELLS = 400_000, DRAWN = 3_000;
const ALLOW = new Set(("div section article header footer h2 h3 h4 h5 h6 p blockquote pre hr figure figcaption " +
  "ul ol li dl dt dd table caption thead tbody tfoot tr th td details summary span b i u s strong em small " +
  "mark del ins sub sup code kbd samp var abbr cite q time br wbr").split(" "));
const OMIT = new Set(("head title base link meta style script noscript template iframe frame object embed svg math canvas " +
  "audio video picture img form input button select textarea dialog").split(" "));

function html(text) {
  // A template in a document with no browsing context: even parsing must not fetch resources.
  const inert = document.implementation.createHTMLDocument("").createElement("template");
  // Bound parser work before allocating the tree. Chromium checks even inert style
  // attributes against CSP; omit them here too. The allowlist below is authoritative.
  let tags = 0;
  inert.innerHTML = text.replace(/<[a-z][^<>]*/gi, (tag) => {
    if (++tags > MAX) throw Error(tr("Too many elements to preview.", "요소가 너무 많아 미리 볼 수 없습니다."));
    return tag.replace(/(\s)style(?=\s*=)/gi, "$1data-style");
  });
  let nodes = 1;
  function walk(parent, depth) {
    const out = [];
    for (const el of parent.childNodes) {
      if (++nodes > MAX || depth > 40) throw Error(tr("Too many elements or nesting levels to preview.", "요소나 중첩 단계가 너무 많아 미리 볼 수 없습니다."));
      if (el.nodeType === Node.TEXT_NODE) { out.push(el.data); continue; }
      if (el.namespaceURI !== "http://www.w3.org/1999/xhtml" || OMIT.has(el.localName)) continue;
      const tag = el.localName === "h1" ? "h2" : el.localName;
      const children = walk(el, depth + 1);
      if (!ALLOW.has(tag)) { out.push(children); continue; }
      const attrs = {};
      if (tag === "td" || tag === "th") for (const key of ["colspan", "rowspan"]) {
        const span = el.getAttribute(key);
        if (/^[1-9]\d?$/.test(span)) attrs[key] = span;
      }
      const node = h(tag, attrs, children);
      out.push(tag === "table" ? table(node) : node);
    }
    return out;
  }
  return h("div.report-content.html", null, walk(inert.content, 1));
}

const table = (node) => h("div.report-table", { tabindex: "0" }, node);

// Keep all fields as text, including formulas. A quoted field may span lines.
function csv(text) {
  const rows = [];
  let cells = [], read = 0;
  for (let i = 0; i < text.length;) {
    if (++read > CELLS || cells.length > DRAWN) throw Error(tr("Too many cells to preview.", "칸이 너무 많아 미리 볼 수 없습니다."));
    let value;
    if (text[i] === '"') {
      const start = ++i;
      for (;;) {
        i = text.indexOf('"', i);
        if (i < 0) throw Error(tr("Unclosed quoted CSV field.", "CSV에 닫히지 않은 따옴표가 있습니다."));
        if (text[i + 1] !== '"') break;
        i += 2;
      }
      value = text.slice(start, i++).replaceAll('""', '"');
      if (i < text.length && !",\r\n".includes(text[i])) throw Error(tr("Unexpected text after a CSV quote.", "CSV의 닫는 따옴표 뒤에 다른 글자가 있습니다."));
    } else {
      const start = i;
      while (i < text.length && !",\r\n".includes(text[i])) i++;
      value = text.slice(start, i);
    }
    cells.push(value);
    if (text[i] === ",") {
      if (++i < text.length) continue;
      cells.push("");
    }
    if (text[i] === "\r") i++;
    if (text[i] === "\n") i++;
    rows.push(cells);
    cells = [];
  }
  const headers = rows.shift();
  const body = h("tbody"), stats = h("output"), chart = h("div.csv-plot");
  const filter = h("input", { type: "search", maxlength: 160, placeholder: tr("Filter rows", "행 필터"), "aria-label": tr("Filter rows", "행 필터") });
  const metric = h("select", { "aria-label": tr("Plot column", "그래프로 볼 열") }, h("option", null, tr("Plot column…", "그래프로 볼 열…")),
    headers.map((s, i) => h("option", null, `${i + 1} · ${s.slice(0, 60)}`)));
  let column = -1, ascending = true, visible = [], drawn = 0;
  // The first line can be a title of one cell.
  const step = Math.ceil(DRAWN / rows.reduce((n, row) => Math.max(n, row.length), headers.length));
  const more = h("button", { type: "button", onclick: add });
  function add() {
    body.append(...visible.slice(drawn, drawn += step).map((row) => h("tr", null, row.map((s) => h("td", null, s)))));
    const left = visible.length - drawn;
    more.hidden = left <= 0;
    more.textContent = tr(`Show more rows (${left} left)`, `행 더 보기 (${left}행 남음)`);
  }
  const headings = headers.map((label, i) => h("th", null, h("button", { type: "button", onclick: () => {
    if (column !== i) { column = i; ascending = true; }
    else if (ascending) ascending = false;
    else column = -1;
    display();
  } }, label || `#${i + 1}`)));
  function number(value) {
    const s = value?.trim();
    if (!s || !/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(s)) return null;
    return Number.isFinite(+s) ? +s : null;
  }
  function display() {
    const q = searchText(filter.value);
    visible = rows.filter((row) => !q || row.some((s) => searchText(s).includes(q)));
    headings.forEach((th, i) => th.setAttribute("aria-sort", i !== column ? "none" : ascending ? "ascending" : "descending"));
    if (column >= 0) {
      const numeric = visible.every((r) => !r[column]?.trim() || number(r[column]) !== null);
      visible.sort((a, b) => {
        const x = a[column], y = b[column];
        if (!x?.trim() || !y?.trim()) return Number(!x?.trim()) - Number(!y?.trim());
        return (ascending ? 1 : -1) * (numeric ? Number(x) - Number(y) : x.localeCompare(y));
      });
    }
    body.replaceChildren();
    drawn = 0;
    add();
    stats.textContent = tr(`${visible.length}/${rows.length} rows`, `${rows.length}행 중 ${visible.length}행`);
    chart.replaceChildren();
    if (!metric.selectedIndex) return;
    const values = visible.map((r) => number(r[metric.selectedIndex - 1]));
    const data = values.filter((n) => n !== null);
    stats.textContent += tr(` · ${data.length} numeric`, ` · 숫자 ${data.length}개`);
    if (!data.length) return;
    const min = data.reduce((a, b) => Math.min(a, b)), max = data.reduce((a, b) => Math.max(a, b)), scale = Math.max(Math.abs(min), Math.abs(max)) || 1;
    const mean = data.reduce((s, n) => s + n / scale, 0) / data.length * scale;
    stats.textContent += tr(` · min ${min} · mean ${Number(mean.toPrecision(6))} · max ${max}`, ` · 최소 ${min} · 평균 ${Number(mean.toPrecision(6))} · 최대 ${max}`);
    const y = (n) => min === max ? 40 : 76 - 72 * (n / scale - min / scale) / (max / scale - min / scale);
    const every = Math.ceil(values.length / DRAWN);
    if (every > 1) stats.textContent += tr(` · the plot has 1 of ${every} rows`, ` · 그래프는 ${every}행마다 한 점`);
    const points = values.flatMap((n, i) => n === null || i % every ? [] : [svg("circle", { cx: 4 + 312 * i / Math.max(1, values.length - 1), cy: y(n), r: 2 }, svg("title", {}, tr(`Row ${i + 1}: ${n}`, `${i + 1}행: ${n}`)))]);
    chart.append(svg("svg", { viewBox: "0 0 320 80", role: "img", "aria-label": tr("Numeric values by displayed row, scaled from minimum to maximum", "표시된 행 순서의 숫자 값, 최소에서 최대까지") }, ...points));
  }
  filter.oninput = metric.onchange = display;
  display();
  return h("div.report-content.csv", null, h("div.csv-options", null, filter, metric), stats, chart,
    table(h("table", null, h("thead", null, h("tr", null, headings)), body)), more);
}

/// A part that did not come, or is newer than this page, comes only to a page that is loaded again.
const late = (part) => part.catch(() => {
  throw Error(tr("The viewer could not be loaded. Reload the page.", "보기 도구를 불러오지 못했습니다. 페이지를 새로고침하세요."));
});

export function report(kind, text) {
  if (typeof text !== "string" || new TextEncoder().encode(text).length > 2 * 1024 * 1024) throw Error(tr("Expected text up to 2 MiB.", "2 MiB 이하의 텍스트만 볼 수 있습니다."));
  text = text.replace(/^\uFEFF/, "");
  if (!text.trim()) throw Error(tr("The report is empty.", "보고서가 비어 있습니다."));
  if (kind === "markdown") return late(import("./md.js")).then(({ markdown }) => markdown(text));
  if (kind === "text") return h("div.report-content", null, h("pre", { tabindex: "0" }, text));
  if (kind === "js") return late(import("./plot.js")).then(({ plot }) => plot(text));
  if (["xyz", "mol", "sdf", "pdb", "cif"].includes(kind)) {
    return late(import("./structure.js")).then(async ({ structure }) => {
      const coordinates = structure(kind, text);
      return (await late(import("./molecule.js"))).molecule(coordinates);
    });
  }
  if (kind === "csv") return csv(text);
  if (kind !== "html") throw Error(tr("Unsupported report type.", "지원하지 않는 보고서 형식입니다."));
  const body = html(text);
  if (!body.textContent.trim()) throw Error(tr("No static text or tables. This report may require scripts.", "표시할 글이나 표가 없습니다. 스크립트가 필요한 보고서일 수 있습니다."));
  return body;
}
