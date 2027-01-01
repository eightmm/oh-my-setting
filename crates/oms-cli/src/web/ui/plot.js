// Numeric JS expressions only. The file is never a script, even in a worker.
import { h } from "./dom.js";
import { tr } from "./desk.js";

const unary = new Set("sin cos tan abs exp log log10 sqrt floor ceil round".split(" "));
const binary = new Map([["+", (a, b) => a + b], ["-", (a, b) => a - b], ["*", (a, b) => a * b], ["/", (a, b) => a / b]]);
const example = "export default (x, t) => Math.sin(x * t);";

// Build evaluators from a fixed vocabulary, not property paths or user-supplied functions.
export function formula(source) {
  if (source.length > 2048) throw Error(tr("Formula too long.", "수식이 너무 깁니다."));
  const invalid = () => { throw Error(tr(`Only a single numeric function is supported. Example: ${example}`, `숫자 함수 하나만 지원합니다. 예: ${example}`)); };
  const tokens = source.match(/(?:0|[1-9]\d*)(?:\.\d*)?(?:[eE][+-]?\d+)?|\.\d+(?:[eE][+-]?\d+)?|[a-zA-Z_]\w*|=>|\+\+|--|\S/g);
  if (!tokens || tokens.length > 160) invalid();
  let i = 0;
  function take(word) { if (tokens[i++] !== word) invalid(); }
  function factor() {
    const word = tokens[i++];
    if (word === "x") return (x) => x;
    if (word === "t") return (_, t) => t;
    if (word === "-") { const arg = factor(); return (x, t) => -arg(x, t); }
    if (word === "(") { const arg = sum(); take(")"); return arg; }
    if (word === "Math") {
      take(".");
      const key = tokens[i++];
      if (key === "PI" || key === "E") return () => Math[key];
      if (!unary.has(key)) invalid();
      take("("); const arg = sum(); take(")");
      return (x, t) => Math[key](arg(x, t));
    }
    const number = Number(word);
    if (!Number.isFinite(number)) invalid();
    return () => number;
  }
  function chain(next, ops) {
    let result = next();
    while (ops.includes(tokens[i])) {
      const left = result, op = binary.get(tokens[i++]), right = next();
      result = (x, t) => op(left(x, t), right(x, t));
    }
    return result;
  }
  const sum = () => chain(() => chain(factor, ["*", "/"]), ["+", "-"]);
  for (const word of ["export", "default", "(", "x", ",", "t", ")", "=>"]) take(word);
  const fn = sum();
  if (tokens[i] === ";") i++;
  if (i !== tokens.length) invalid();
  return fn;
}

export function plot(text) {
  const result = h("div", { "aria-live": "polite" });
  const render = h("button", { type: "button", onclick: () => {
    try {
      const fn = formula(text);
      const canvas = h("canvas.plot", { width: 720, height: 400, role: "img", "aria-label": tr("Graph of y = f(x, t), x from −10 to 10 and y from −5 to 5", "y = f(x, t) 그래프, x는 −10부터 10, y는 −5부터 5") });
      const ctx = canvas.getContext("2d");
      if (!ctx) throw Error(tr("Canvas unavailable.", "브라우저에서 그래프를 그릴 수 없습니다."));
      const label = h("output");
      const slider = h("input", { type: "range", min: -5, max: 5, step: 0.05, value: 1, "aria-label": tr("Parameter t", "매개변수 t"), oninput: draw });
      function draw() {
        const t = slider.valueAsNumber;
        label.textContent = `t = ${t.toFixed(2)}`;
        ctx.clearRect(0, 0, 720, 400);
        ctx.fillStyle = "#8093a8";
        ctx.fillRect(0, 199, 720, 2); ctx.fillRect(359, 0, 2, 400);
        ctx.beginPath();
        let joined = false;
        for (let i = 0; i <= 720; i++) {
          const y = 200 - 40 * fn(i / 36 - 10, t);
          if (!(y >= -40 && y <= 440)) { joined = false; continue; }
          if (joined) ctx.lineTo(i, y); else ctx.moveTo(i, y);
          joined = true;
        }
        ctx.strokeStyle = "#14a99b"; ctx.lineWidth = 4; ctx.stroke();
      }
      draw();
      result.replaceChildren(canvas, h("label", null, label, slider), h("small.quiet", null, tr("Sampled · x: −10 … 10 · y: −5 … 5", "표본 그래프 · x: −10 … 10 · y: −5 … 5")));
      render.remove();
    } catch (e) { result.replaceChildren(h("p.note.warn", null, e.message)); }
  } }, tr("Plot function", "함수 그리기"));
  return h("div.report-content.script-source", null, h("p.quiet", null, tr("JavaScript source · Only numeric (x, t) expressions can be plotted. No scripts run.", "JavaScript 원문 · 숫자로 된 (x, t) 식만 그릴 수 있습니다. 스크립트는 실행하지 않습니다.")),
    render, result, h("pre", { tabindex: "0" }, text));
}
