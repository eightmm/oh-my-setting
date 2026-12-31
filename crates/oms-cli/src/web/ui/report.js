// Never attach a parsed node, URL, style or event handler supplied by a report.
import { h, svg } from "./dom.js";

const MAX = 20_000;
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
    if (++tags > MAX) throw Error("Too many elements to preview.");
    return tag.replace(/(\s)style(?=\s*=)/gi, "$1data-style");
  });
  let nodes = 1;
  function walk(parent, depth) {
    const out = [];
    for (const el of parent.childNodes) {
      if (++nodes > MAX || depth > 40) throw Error("Too many elements or nesting levels to preview.");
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
  let cells = [], nodes = 5;
  for (let i = 0; i < text.length;) {
    if ((nodes += 2) > MAX) throw Error("Too many cells to preview.");
    let value;
    if (text[i] === '"') {
      const start = ++i;
      for (;;) {
        i = text.indexOf('"', i);
        if (i < 0) throw Error("Unclosed quoted CSV field.");
        if (text[i + 1] !== '"') break;
        i += 2;
      }
      value = text.slice(start, i++).replaceAll('""', '"');
      if (i < text.length && !",\r\n".includes(text[i])) throw Error("Unexpected text after a CSV quote.");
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
    nodes++;
  }
  const headers = rows.shift();
  const body = h("tbody"), stats = h("output"), chart = h("div.csv-plot");
  const filter = h("input", { type: "search", maxlength: 160, placeholder: "Filter rows", "aria-label": "Filter rows" });
  const metric = h("select", { "aria-label": "Plot column" }, h("option", null, "Plot column…"),
    headers.map((s, i) => h("option", null, `${i + 1} · ${s.slice(0, 60)}`)));
  let column = -1, ascending = true;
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
    const q = filter.value.toLowerCase();
    const visible = rows.filter((row) => !q || row.some((s) => s.toLowerCase().includes(q)));
    headings.forEach((th, i) => th.setAttribute("aria-sort", i !== column ? "none" : ascending ? "ascending" : "descending"));
    if (column >= 0) {
      const numeric = visible.every((r) => !r[column]?.trim() || number(r[column]) !== null);
      visible.sort((a, b) => {
        const x = a[column], y = b[column];
        if (!x?.trim() || !y?.trim()) return Number(!x?.trim()) - Number(!y?.trim());
        return (ascending ? 1 : -1) * (numeric ? Number(x) - Number(y) : x.localeCompare(y));
      });
    }
    body.replaceChildren(...visible.map((row) => h("tr", null, row.map((s) => h("td", null, s)))));
    stats.textContent = `${visible.length}/${rows.length} rows`;
    chart.replaceChildren();
    if (!metric.selectedIndex) return;
    const values = visible.map((r) => number(r[metric.selectedIndex - 1]));
    const data = values.filter((n) => n !== null);
    stats.textContent += ` · ${data.length} numeric`;
    if (!data.length) return;
    const min = Math.min(...data), max = Math.max(...data), scale = Math.max(Math.abs(min), Math.abs(max)) || 1;
    const mean = data.reduce((s, n) => s + n / scale, 0) / data.length * scale;
    stats.textContent += ` · min ${min} · mean ${Number(mean.toPrecision(6))} · max ${max}`;
    const y = (n) => min === max ? 40 : 76 - 72 * (n / scale - min / scale) / (max / scale - min / scale);
    const points = values.flatMap((n, i) => n === null ? [] : [svg("circle", { cx: 4 + 312 * i / Math.max(1, values.length - 1), cy: y(n), r: 2 }, svg("title", {}, `Row ${i + 1}: ${n}`))]);
    chart.append(svg("svg", { viewBox: "0 0 320 80", role: "img", "aria-label": "Numeric values by displayed row, scaled from minimum to maximum" }, ...points));
  }
  filter.oninput = metric.onchange = display;
  display();
  return h("div.report-content.csv", null, h("div.csv-options", null, filter, metric), stats, chart,
    table(h("table", null, h("thead", null, h("tr", null, headings)), body)));
}

export function report(kind, text) {
  if (typeof text !== "string" || new TextEncoder().encode(text).length > 2 * 1024 * 1024) throw Error("Expected text up to 2 MiB.");
  text = text.replace(/^\uFEFF/, "");
  if (!text.trim()) throw Error("The report is empty.");
  if (kind === "markdown") return import("./md.js").then(({ markdown }) => markdown(text));
  if (kind === "text") return h("div.report-content", null, h("pre", { tabindex: "0" }, text));
  if (kind === "js") return import("./plot.js").then(({ plot }) => plot(text));
  if (["xyz", "mol", "sdf", "pdb", "cif"].includes(kind)) {
    return import("./structure.js").then(async ({ structure }) => {
      const coordinates = structure(kind, text);
      return (await import("./molecule.js")).molecule(coordinates);
    });
  }
  if (kind === "csv") return csv(text);
  if (kind !== "html") throw Error("Unsupported report type.");
  const body = html(text);
  if (!body.textContent.trim()) throw Error("No static text or tables. This report may require scripts.");
  return body;
}
