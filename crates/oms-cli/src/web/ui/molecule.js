// Only validated coordinates and explicit adjacency reach 3Dmol, never a file or a URL.
import { h, icon, some } from "./dom.js";
import { tr } from "./desk.js";
import { GLViewer } from "./3dmol/viewer.mjs";

const colors = { H: 0xf3f6fc, C: 0x669eb4, N: 0x4378ff, O: 0xff393f, P: 0xff9537, S: 0xffd341,
  F: 0x69ed9d, Cl: 0x3bce73, Br: 0xc75336, I: 0xaa69dd, Fe: 0xe68b48, B: 0xf1a8bf, Si: 0xd7b38b };
const radii = { H: 1.2, C: 1.7, N: 1.55, O: 1.52, P: 1.8, S: 1.8, F: 1.47, Cl: 1.75, Br: 1.85, I: 1.98 };
const norm = (q) => { const n = Math.hypot(...q); return q.map((v) => v / n); };
const initial = norm([0.12, -0.12, 0.04, 1]);
const turn = ([x, y, z, w], dx, dy) => norm([x + dx*w + dy*z, y + dy*w - dx*z, z + dx*y - dy*x, w - dx*x - dy*y]);

// A tab can leave the DOM and return, but it must not retain a renderer, global
// input handlers or observers while detached. A synchronous DOM move is a no-op.
customElements.define("oms-molecule", class extends HTMLElement {
  connectedCallback() { queueMicrotask(() => { if (this.isConnected && !this.stop) this.stop = this.start(); }); }
  disconnectedCallback() { queueMicrotask(() => { if (!this.isConnected) { this.stop?.(); this.stop = null; } }); }
});

export function molecule({ atoms, bonds, inferred, protein, trace, chains, skipped }) {
  const center = ["x", "y", "z"].map((key) => {
    const values = atoms.map((a) => a[key]);
    return (Math.min(...values) + Math.max(...values)) / 2;
  });
  const counts = new Map();
  const model = atoms.map(({ element: elem, x, y, z, ...site }, index) => {
    counts.set(elem, (counts.get(elem) || 0) + 1);
    return { ...site, elem, index, x: x - center[0], y: y - center[1], z: z - center[2],
      color: colors[elem] ?? 0xaf97de, bonds: [], bondOrder: [] };
  });
  // 3Dmol tessellates aromatic dashes by length. Bound their count even
  // for files with extreme coordinates and explicit, very long bonds.
  let dashLength = 0.1;
  for (const [i, j, order] of bonds) {
    if (order === 4) {
      const a = model[i], b = model[j];
      dashLength = Math.max(dashLength, Math.hypot(a.x-b.x, a.y-b.y, a.z-b.z) / 16);
    }
    for (const [a, b] of [[i, j], [j, i]]) {
      model[a].bonds.push(b);
      model[a].bondOrder.push(order === 4 ? 1.5 : order);
    }
  }
  const span = Math.max(...model.map((a) => Math.hypot(a.x, a.y, a.z)));
  const summary = tr(`${some(atoms.length, "atom")} · ${some(bonds.length, "bond")}${inferred ? " (inferred)" : ""}${skipped ? " · first model / primary sites" : ""}`,
    `원자 ${atoms.length}개 · 결합 ${bonds.length}개${inferred ? "(거리로 추정)" : ""}${skipped ? " · 첫 모델 / 주 위치만" : ""}`);
  const rank = (key) => !counts.has("C") ? 0 : key === "C" ? 0 : key === "H" ? 1 : 2;
  const formula = [...counts].sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
    .map(([el, n]) => [el, n > 1 && h("sub", null, n)]);
  let view, q = initial, zoom = 1, mode = protein ? 3 : 0, labels = false, light = false;
  const stage = h("div.molecule-scene", { title: tr("Drag or use arrow keys to rotate · Scroll or pinch to zoom · 0 to reset", "드래그나 방향키로 회전 · 스크롤이나 두 손가락으로 확대 · 0으로 초기화") });
  const btn = (name, text, onclick) => h("button", { type: "button", "aria-label": name, title: name, onclick }, text);
  const pressed = (button, on) => button.setAttribute("aria-pressed", String(on));
  const modes = [tr("Ball & stick", "공과 막대"), tr("Sticks", "막대"), tr("Spheres", "구"), ...(protein ? [trace ? tr("Trace", "사슬 선") : tr("Ribbon", "리본")] : [])]
    .map((name, i) => btn(name, name, () => { mode = i; paint(); }));
  const label = btn(tr("Labels", "원소 표시"), "Aa", () => { labels = !labels; paint(); });
  label.hidden = atoms.length > 512;
  const contrast = btn(tr("Light background", "밝은 배경"), icon("contrast"), () => { light = !light; paint(); });
  const magnify = (f) => { zoom = Math.max(0.3, Math.min(6, zoom * f)); draw(); };
  const reset = () => { zoom = 1; q = initial; draw(); };
  const root = h("oms-molecule.molecule", null,
    h("div.molecule-head", null, h("div", null, h("strong", null, protein ? tr(`Protein · ${some(chains, "chain")}`, `단백질 · 사슬 ${chains}개`) : formula), h("small", null, summary)),
      h("div.molecule-actions", null, label, contrast)), stage,
    h("div.molecule-tools", { role: "group", "aria-label": tr("Molecule controls", "분자 보기 도구") },
      h("div", null, protein && modes[3], modes.slice(0, 3)), h("div", null, btn(tr("Zoom out", "축소"), "−", () => magnify(1 / 1.2)),
        btn(tr("Zoom in", "확대"), "+", () => magnify(1.2)), btn(tr("Reset view", "보기 초기화"), icon("reset"), reset))));
  const radius = (a) => mode === 2 ? radii[a.elem] || 1.7 : mode === 1 && a.bonds.length ? 0.18 : a.elem === "H" ? 0.28 : 0.41;
  let halfWidth, fallback;
  function draw() {
    if (!stage.clientHeight) return;
    const extent = halfWidth * Math.max(1, stage.clientWidth / stage.clientHeight) / (0.86 * zoom);
    if (view) {
      // Orthographic half-width = camera distance * tan(field of view).
      view.setView([0, 0, 0, 150 - extent / Math.tan(Math.PI / 9), ...q]);
    } else if (fallback) flat(fallback, model, bonds, radius, q, extent, labels);
  }
  function paint() {
    halfWidth = Math.max(0.6, ...model.map((a) => Math.hypot(a.x, a.y, a.z) + radius(a)));
    root.classList.toggle("paper", light);
    pressed(contrast, light); pressed(label, labels);
    modes.forEach((b, i) => pressed(b, i === mode));
    if (view) {
      view.setBackgroundColor(light ? 0xf5f7fa : 0x111923);
      view.removeAllLabels();
      const style = mode === 2 ? { sphere: {} } : { stick: { radius: mode ? 0.18 : 0.115, dashedBondConfig: { dashLength } } };
      if (!mode) style.sphere = { radius: 0.41 };
      if (mode === 3) {
        view.setStyle({}, {});
        view.setStyle({ hetflag: false }, { cartoon: { color: "spectrum", style: trace ? "trace" : "oval", arrows: true } });
        view.setStyle({ hetflag: true }, { stick: { radius: 0.18 }, sphere: { radius: 0.26 } });
      } else view.setStyle({}, style);
      if (!mode) view.addStyle({ elem: "H" }, { sphere: { radius: 0.28 } });
      if (mode === 1) view.addStyle({ bonds: 0 }, { sphere: { radius: 0.41 } });
      if (labels) view.addPropertyLabels("elem", {}, { font: "sans-serif", fontSize: 14, fontColor: "white",
        backgroundColor: "#18212c", backgroundOpacity: 0.8, borderThickness: 0, alignment: "center" });
      view.render();
    }
    draw();
  }
  root.start = () => {
    try {
      view = new GLViewer(stage, { orthographic: true, nomouse: true, disableFog: true, antialias: true,
        rows: 1, cols: 1, row: 0, col: 0, backgroundColor: 0x111923 });
      view.addModel().addAtoms(model);
      view.setSlab(-span - 5, span + 5);
      paint();
    } catch {
      view?.destroy(); view = null;
      if (protein) { modes[3].hidden = true; if (mode === 3) mode = 0; }
      fallback = h("canvas"); stage.replaceChildren(fallback);
      paint();
    }
    const canvas = stage.querySelector("canvas");
    canvas.className = "molecule-stage";
    canvas.tabIndex = 0;
    canvas.setAttribute("role", "img");
    canvas.setAttribute("aria-label", tr(`3D molecule, ${summary}. ${stage.title}`, `3차원 분자, ${summary}. ${stage.title}`));
    root.dataset.engine = view ? "3dmol" : "canvas";
    const resize = new ResizeObserver(draw);
    resize.observe(stage);
    const pointers = new Map();
    const distance = () => { const [a, b] = pointers.values(); return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY); };
    canvas.onpointerdown = (e) => {
      if (e.button || pointers.size >= 2) return;
      canvas.setPointerCapture(e.pointerId); pointers.set(e.pointerId, e);
    };
    canvas.onlostpointercapture = (e) => pointers.delete(e.pointerId);
    canvas.onpointermove = (e) => {
      const last = pointers.get(e.pointerId);
      if (!last || !canvas.hasPointerCapture(e.pointerId)) return;
      const before = pointers.size === 2 && distance();
      pointers.set(e.pointerId, e);
      if (before) return magnify(distance() / before);
      q = turn(q, (e.clientY - last.clientY) * 0.005, (e.clientX - last.clientX) * 0.005); draw();
    };
    canvas.onwheel = (e) => {
      if (e.ctrlKey || e.metaKey) return;
      e.preventDefault(); magnify(Math.exp(-Math.max(-120, Math.min(120, e.deltaY)) * 0.002));
    };
    canvas.onkeydown = (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const rotate = (x, y) => { q = turn(q, x, y); draw(); };
      const keys = { ArrowUp: () => rotate(-0.1, 0), ArrowDown: () => rotate(0.1, 0),
        ArrowLeft: () => rotate(0, -0.1), ArrowRight: () => rotate(0, 0.1),
        "+": () => magnify(1.2), "=": () => magnify(1.2), "-": () => magnify(1 / 1.2),
        "0": reset, r: reset, l: () => { if (!label.hidden) label.click(); } };
      const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
      if (!Object.hasOwn(keys, key)) return;
      e.preventDefault(); e.stopPropagation(); keys[key]();
    };
    return () => { resize.disconnect(); view?.destroy(); view = fallback = null; stage.replaceChildren(); };
  };
  return root;
}

// A lightweight projection for browsers without WebGL. Same camera and controls.
function flat(canvas, atoms, bonds, radius, [x,y,z,w], extent, labels) {
  const ctx = canvas.getContext("2d");
  canvas.width = canvas.clientWidth * 2; canvas.height = canvas.clientHeight * 2;
  const scale = canvas.width / (2 * extent);
  const points = atoms.map((a) => {
    const u = y*a.z-z*a.y, v = z*a.x-x*a.z, t = x*a.y-y*a.x;
    return { a, x: canvas.width/2 + scale*(a.x+2*(w*u+y*t-z*v)), y: canvas.height/2 - scale*(a.y+2*(w*v+z*u-x*t)),
      z: a.z+2*(w*t+x*v-y*u), r: radius(a)*scale, color: `#${a.color.toString(16).padStart(6, "0")}` };
  });
  ctx.lineCap = "round";
  for (const [i,j,order] of bonds) {
    const a = points[i], b = points[j], n = order === 4 ? 2 : order;
    const length = Math.hypot(b.x-a.x,b.y-a.y) || 1;
    ctx.lineWidth = Math.max(1, scale*0.23/n);
    for (let k = 0; k < n; k++) {
      const d = (k-(n-1)/2)*ctx.lineWidth*1.8/length;
      const dx = d*(a.y-b.y), dy = d*(b.x-a.x);
      for (const p of [a,b]) {
        ctx.strokeStyle = p.color; ctx.beginPath(); ctx.moveTo(p.x+dx,p.y+dy);
        ctx.lineTo((a.x+b.x)/2+dx,(a.y+b.y)/2+dy); ctx.stroke();
      }
    }
  }
  for (const {a,x,y,r,color} of points.sort((a,b) => a.z-b.z)) {
    const g = ctx.createRadialGradient(x-r*0.35,y-r*0.4,0,x,y,r);
    g.addColorStop(0,"white"); g.addColorStop(0.35,color); g.addColorStop(1,"#243040");
    ctx.fillStyle = g; ctx.beginPath(); ctx.arc(x,y,r,0,2*Math.PI); ctx.fill();
    if (labels) { ctx.font = "bold 24px sans-serif"; ctx.textAlign = "center"; ctx.fillStyle = "#111923"; ctx.fillText(a.elem,x,y+8); }
  }
}
