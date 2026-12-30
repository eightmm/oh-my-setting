// Interactive 3D ball-and-stick canvas renderer for small molecules. Local only, no external deps.
import { h, some } from "./dom.js";

const [WIDTH, HEIGHT] = [720, 480];
const INIT_Q = [0.96, 0.17, -0.22, 0.04];
const COLORS = {
  H: "#e8ecf2", C: "#4a5568", N: "#3b82f6", O: "#ef4444", F: "#22c55e", Cl: "#16a34a", Br: "#b91c1c", I: "#7e22ce",
  S: "#eab308", P: "#f97316", B: "#f472b6", Si: "#d97706", Fe: "#c2410c", Cu: "#ea580c", Zn: "#64748b", Mg: "#14b8a6",
  Ca: "#0d9488", Na: "#8b5cf6", K: "#7c3aed", Li: "#a855f7", Au: "#f59e0b", Ag: "#cbd5e1", Pt: "#94a3b8", Se: "#ca8a04",
};
const LIGHT = new Set(["H", "S", "F", "Ag", "Au", "Mg", "B"]);
const RADII = { H: 0.68, C: 1, N: 0.96, O: 0.94, F: 0.9, P: 1.16, S: 1.14, Cl: 1.14, Si: 1.18, Br: 1.22, I: 1.28 };
const OFFSETS = { 1: [0], 2: [-0.95, 0.95], 3: [-1.15, 0, 1.15], 4: [-0.85, 0.85] };

const norm = (q) => { const l = Math.hypot(...q) || 1; return q.map((v) => v / l); };
const mul = ([w, x, y, z], [a, b, c, d]) => [
  w * a - x * b - y * c - z * d, w * b + x * a + y * d - z * c,
  w * c - x * d + y * a + z * b, w * d + x * c - y * b + z * a,
];
const turn = (q, dx, dy) => norm(mul([Math.cos(dx / 2), 0, Math.sin(dx / 2), 0], mul([Math.cos(dy / 2), Math.sin(dy / 2), 0, 0], q)));
const tint = (hex, to, t) => { const n = parseInt(hex.slice(1), 16), c = (s) => Math.round(((n >> s) & 255) * (1 - t) + to * t); return `rgb(${c(16)},${c(8)},${c(0)})`; };
const seg = (ctx, x0, y0, x1, y1, col, lw) => { ctx.beginPath(); ctx.moveTo(x0, y0); ctx.lineTo(x1, y1); ctx.strokeStyle = col; ctx.lineWidth = lw; ctx.stroke(); };

// structure.js has validated the whole record. Fit its bounding sphere once per tab.
export function molecule({ atoms: points, bonds, inferred }) {
  const [cx, cy, cz] = ["x", "y", "z"].map((axis) => {
    const values = points.map((p) => p[axis]);
    return (Math.min(...values) + Math.max(...values)) / 2;
  });
  const span = Math.max(1.2, ...points.map((a) => Math.hypot(a.x - cx, a.y - cy, a.z - cz)));
  const atoms = points.map(({ element: el, x, y, z }) => ({
    el, x: (x - cx) / span, y: (y - cy) / span, z: (z - cz) / span,
    col: COLORS[el] ?? "#94a3b8", rad: RADII[el] ?? 1.08,
  }));
  const summary = `${some(atoms.length, "atom")} · ${some(bonds.length, "bond")}${inferred ? " (inferred)" : ""}`;
  let [q, zoom, labels, drag] = [norm(INIT_Q), 1, false, null];

  const stepZoom = (f) => { zoom = Math.max(0.4, Math.min(3.5, zoom * f)); draw(); };
  const reset = () => { q = norm(INIT_Q); zoom = 1; draw(); };
  const toggleLabels = () => { labels = !labels; labelBtn.setAttribute("aria-pressed", String(labels)); draw(); };
  const keys = {
    ArrowLeft: () => { q = turn(q, -0.15, 0); draw(); }, ArrowRight: () => { q = turn(q, 0.15, 0); draw(); },
    ArrowUp: () => { q = turn(q, 0, -0.15); draw(); }, ArrowDown: () => { q = turn(q, 0, 0.15); draw(); },
    "+": () => stepZoom(1.2), "=": () => stepZoom(1.2), "-": () => stepZoom(1 / 1.2), _: () => stepZoom(1 / 1.2),
    0: reset, r: reset, R: reset, l: toggleLabels, L: toggleLabels,
  };
  const labelBtn = h("button", { type: "button", "aria-pressed": "false", onclick: toggleLabels }, "Labels");
  const canvas = h("canvas.molecule-stage", {
    width: WIDTH, height: HEIGHT, tabindex: "0", role: "img",
    "aria-label": `3D molecule, ${summary}. Drag or use arrow keys to rotate, plus or minus to zoom, zero to reset.`,
    onkeydown: (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey || !Object.hasOwn(keys, e.key)) return;
      e.preventDefault(); e.stopPropagation(); keys[e.key]();
    },
  });

  const ctx = canvas.getContext("2d");
  if (!ctx) throw Error("Canvas unavailable.");
  function draw() {
    ctx.clearRect(0, 0, WIDTH, HEIGHT);
    const [w, x, y, z] = q;
    const m = [
      1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w),
      2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w),
      2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y),
    ];
    const scale = Math.min(WIDTH, HEIGHT) * 0.36 * zoom;
    const baseR = Math.max(5.5, Math.min(44, (scale / Math.cbrt(atoms.length)) * 0.28));
    const proj = atoms.map((a) => {
      const rx = m[0] * a.x + m[1] * a.y + m[2] * a.z, ry = m[3] * a.x + m[4] * a.y + m[5] * a.z, rz = m[6] * a.x + m[7] * a.y + m[8] * a.z;
      const p = 4.5 / Math.max(0.8, 4.5 - rz);
      return { a, sx: WIDTH / 2 + rx * scale * p, sy: HEIGHT / 2 - ry * scale * p, rz, r: baseR * a.rad * p };
    });
    const list = [
      ...proj.map((p) => ({ kind: 0, z: p.rz, p })),
      ...bonds.map(([i, j, order]) => ({ kind: 1, z: (proj[i].rz + proj[j].rz) / 2, a: proj[i], b: proj[j], order })),
    ].sort((u, v) => u.z - v.z || v.kind - u.kind);

    for (const item of list) {
      if (item.kind) {
        const { a, b, order } = item, len = Math.hypot(b.sx - a.sx, b.sy - a.sy);
        // Keep each stroke off the label of the more distant atom too.
        if (len < a.r + b.r) continue;
        const [nx, ny] = [-(b.sy - a.sy) / len, (b.sx - a.sx) / len];
        const sw = Math.max(1.8, Math.min(a.r, b.r) * (order > 1 ? 0.24 : 0.36));
        const [mx, my] = [(a.sx + b.sx) / 2, (a.sy + b.sy) / 2];
        ctx.lineCap = "butt";
        OFFSETS[order].forEach((off, idx) => {
          const [ox, oy] = [nx * off * sw, ny * off * sw];
          const ax = a.sx + ox + ny * a.r * 0.9, ay = a.sy + oy - nx * a.r * 0.9;
          const bx = b.sx + ox - ny * b.r * 0.9, by = b.sy + oy + nx * b.r * 0.9;
          ctx.setLineDash(order === 4 && idx === 1 ? [sw * 2, sw * 1.4] : []);
          seg(ctx, ax, ay, bx, by, "rgba(15,23,42,0.28)", sw + 1.6);
          if (a.a.col === b.a.col) seg(ctx, ax, ay, bx, by, tint(a.a.col, 0, 0.1), sw);
          else {
            seg(ctx, ax, ay, mx + ox, my + oy, tint(a.a.col, 0, 0.1), sw);
            seg(ctx, mx + ox, my + oy, bx, by, tint(b.a.col, 0, 0.1), sw);
          }
        });
        ctx.setLineDash([]);
      } else {
        const { a, sx, sy, r } = item.p;
        const g = ctx.createRadialGradient(sx - r * 0.32, sy - r * 0.32, r * 0.08, sx, sy, r);
        g.addColorStop(0, tint(a.col, 255, 0.6)); g.addColorStop(0.55, a.col); g.addColorStop(1, tint(a.col, 0, 0.42));
        ctx.beginPath(); ctx.arc(sx, sy, r, 0, Math.PI * 2);
        ctx.fillStyle = g; ctx.fill(); ctx.strokeStyle = "rgba(15,23,42,0.35)"; ctx.lineWidth = 1; ctx.stroke();
        if (labels && r >= 7) {
          ctx.fillStyle = LIGHT.has(a.el) ? "#111827" : "#ffffff";
          ctx.font = `600 ${Math.round(Math.max(9, r * 0.92))}px system-ui, sans-serif`;
          ctx.textAlign = "center"; ctx.textBaseline = "middle"; ctx.fillText(a.el, sx, sy + 0.5);
        }
      }
    }
  }

  canvas.addEventListener("pointerdown", (e) => {
    if (e.button || !e.isPrimary) return;
    canvas.setPointerCapture(e.pointerId);
    drag = { id: e.pointerId, x: e.clientX, y: e.clientY };
  });
  canvas.addEventListener("pointermove", (e) => {
    if (drag?.id !== e.pointerId || !canvas.hasPointerCapture(e.pointerId)) return;
    q = turn(q, (e.clientX - drag.x) * 0.01, (e.clientY - drag.y) * 0.01);
    drag.x = e.clientX; drag.y = e.clientY; draw();
  });
  canvas.addEventListener("lostpointercapture", () => { drag = null; });

  draw();
  return h("div.molecule", null, canvas,
    h("div.molecule-tools", { role: "group", "aria-label": "Molecule controls" },
      h("span", null, summary),
      h("button", { type: "button", "aria-label": "Zoom in", onclick: () => stepZoom(1.2) }, "+"),
      h("button", { type: "button", "aria-label": "Zoom out", onclick: () => stepZoom(1 / 1.2) }, "−"),
      labelBtn, h("button", { type: "button", "aria-label": "Reset view", onclick: reset }, "Reset")),
    h("small.quiet", null, "Drag or use arrow keys to rotate. Geometry only · ", inferred ? "bonds estimated from distances." : "charge and stereochemistry not shown."));
}
