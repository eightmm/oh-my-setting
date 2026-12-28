// The benchmarks of a project. The page finds and shows them; what may be compared, and with
// which outcome, the core says.
import { count, h, known, some, span, when } from "./dom.js";
import { get, use } from "./api.js";
import { empty, facts, mark, note, part, section, table, to } from "./parts.js";

const FIRST = 8;
const MORE = 50;
/// On one side of a comparison, as the core takes them.
const SIDE = 32;
const SIDES = [["base", "Baseline"], ["candidate", "Candidate"]];
/// What the core answers. The two in the middle are no loss, and must not look like one.
const VERDICTS = {
  passed: ["disc", "no loss"], incomparable: ["query", "cannot be compared"],
  insufficient_evidence: ["query", "not enough evidence"], failed: ["cross", "worse, or missed"],
};

/// The numbers of one measurement belong together; an old one without an id stands alone.
function measured(records) {
  const all = new Map();
  records.forEach((r, i) => {
    const id = `${r.name} ${r.key ?? `#${i}`}`;
    if (all.has(id)) all.get(id).rows.push(r);
    else all.set(id, { id, key: r.key, name: r.name, r, rows: [r] });
  });
  // Of two that began in one second the later line is the later one.
  return [...all.values()].reverse().sort((a, b) => b.r.started_at - a.r.started_at);
}

const seed = (m) => m.r.conditions.seed;
const data = ({ conditions: c, dataset }) => (c.dataset ? [c.dataset, c.dataset_version] : dataset ? dataset.id.split("@") : []);
const gpu = (r) => (r.gpus ? `${count(r.gpus)} ${r.gpu_type || "GPU"}` : r.conditions.gpu_model);

function fits(m, text) {
  const { r } = m;
  const words = [m.name, m.key, r.experiment_id, r.machine, r.computer, r.job, gpu(r), r.commit, r.tree, ...data(r), seed(m) && `seed ${seed(m)}`, r.conditions.model];
  return words.some((w) => w && String(w).toLowerCase().includes(text));
}

/// Whether it can count at all. A number of one that did not end well is shown, but as such.
function standing({ rows }) {
  const bad = rows.find((r) => r.exit !== 0 || r.failure);
  if (bad) return mark("cross", bad.failure ? String(bad.failure).replaceAll("_", " ") : `failed, exit ${bad.exit}`);
  return rows.some((r) => r.partial) ? mark("bang", "incomplete") : null;
}

function values(m) {
  const whole = !standing(m);
  return h("ul.plain", null, m.rows.map((r) => {
    const value = typeof r.value === "number" ? `${r.value}${r.unit ?? ""}` : "no value";
    return h("li", null, r.metric, " ", whole && typeof r.value === "number" ? h("b.num", null, value) : h("span.num", null, value),
      h("span.quiet", null, r.lower ? ", lower is better" : ", higher is better"));
  }));
}

const lasted = (ms, secs) => (typeof ms === "number" && ms < 1000 ? `${ms}ms` : span(secs));

function phases(r) {
  const t = r.timing;
  if (!t) return r.from ? "unknown: OMS keeps no run of this attempt" : null;
  return `prepared ${lasted(t.preparation_ms, t.preparation_secs)}, sent ${lasted(t.transfer_ms, t.transfer_secs)}, queued ${span(t.queue_secs)}, `
    + `ran ${span(t.execution_secs)}, collected ${lasted(t.collection_ms, t.collection_secs)}`;
}

/// Everything else that was kept, below what tells one measurement from the next.
function more({ r, rows }) {
  const code = (text) => text && h("code", null, text);
  return h("details", null, h("summary", null, "Details"), facts([
    ["Run and its files", r.from && h("a", { href: to.run(r.from) }, code(r.from))],
    ["Attempt", r.attempt],
    ["Slurm job", r.job],
    ["Measurement", code(r.local_id)],
    ["Experiment", r.experiment_id],
    ["Goes on from", r.parent_experiment],
    ["Artifact", r.artifact_id],
    ["MLflow run", r.mlflow_run_id],
    ["Conditions", Object.keys(r.conditions).length ? Object.entries(r.conditions).map(([k, v]) => `${k}=${v}`).join(", ") : "none recorded"],
    ["Decided by", r.kind && { speed: "speed: hardware and precision must match", quality: "quality: data and evaluation must match" }[r.kind]],
    ["Phases", phases(r)],
    ["Command", code(r.command)],
    ["Exit code", rows.map((x) => x.exit).find(Boolean) ?? 0],
    ["Commit", code(r.commit)],
    ["Files as a tree", code(r.tree) || "unknown"],
    ["Directory there", code(r.workspace)],
  ]));
}

export function experiments(id, draw) {
  const path = `/projects/${encodeURIComponent(id)}`;
  let text = "";
  let only = "";
  let most = FIRST;
  let seeds = "";
  let verdict = null; // of what is chosen now: {busy}, {said} or {error}
  const chosen = { base: new Map(), candidate: new Map() };
  const all = () => SIDES.flatMap(([side]) => [...chosen[side].values()]);

  function choose(side, m) {
    verdict = null;
    if (!chosen[side].delete(m.id)) {
      SIDES.forEach(([other]) => chosen[other].delete(m.id));
      chosen[side].set(m.id, m);
    }
    draw();
  }

  async function compare() {
    const mine = verdict = { busy: true };
    draw();
    const list = (side) => [...chosen[side].values()].map((m) => encodeURIComponent(m.key)).join(",");
    const many = Math.max(chosen.base.size, chosen.candidate.size) > 1;
    try {
      mine.said = await get(`${path}/compare?name=${encodeURIComponent(all()[0].name)}&base=${list("base")}&candidate=${list("candidate")}${many ? `&min_seeds=${seeds}` : ""}`);
    } catch (e) { mine.error = e; }
    mine.busy = false;
    draw();
  }

  /// Two buttons of a row: a comparison is of one benchmark.
  function pick(m) {
    if (!m.key) return "it has no id to compare it by";
    const other = all()[0];
    return h("div.choice", { role: "group", "aria-label": `Compare ${m.key} as` }, SIDES.map(([side, word]) => {
      const on = chosen[side].has(m.id);
      const off = Boolean(other) && other.name !== m.name || !on && chosen[side].size === SIDE;
      return h("button", { type: "button", "aria-pressed": String(on), disabled: off, title: off ? "Another benchmark is chosen" : null, onclick: () => choose(side, m) }, word);
    }));
  }

  const row = (m) => ({
    key: m.id,
    cells: [
      [h("div", null, m.name), standing(m), m.r.experiment_id && h("div.quiet", null, m.r.experiment_id), more(m)],
      values(m),
      [data(m.r).length ? h("div", null, data(m.r).filter(Boolean).join(" "), m.r.dataset?.checked === false && " (version not checked)") : h("div.quiet", null, "data unknown"),
        h("div", { class: seed(m) ? "" : "quiet" }, `seed ${known(seed(m))}`), m.r.conditions.model && h("div", null, `model ${m.r.conditions.model}`)],
      [h("code", { title: m.r.commit }, m.r.commit ? m.r.commit.slice(0, 10) : "unknown"), m.r.changed ? h("div.quiet", null, `and ${some(m.r.changed, "changed file")}`) : null],
      [h("div", null, m.r.machine === "local" ? "this computer" : m.r.machine), h("div.quiet", null, [gpu(m.r), m.r.conditions.precision].filter(Boolean).join(", "))],
      [when(m.r.started_at), h("div.quiet", null, `took ${span(m.r.secs)}`)],
      pick(m),
    ],
  });

  function outcome() {
    if (!verdict || verdict.busy) return verdict && h("p.note.quiet", { role: "status" }, "Comparing\u2026");
    if (verdict.error) return note("bad", "Could not compare: ", verdict.error.message, ".");
    const { status, details } = verdict.said;
    const [shape, word] = VERDICTS[status] || ["query", known(status)];
    return h("div", { role: "status" }, h("p", null, mark(shape, word)), h("ul.plain", null, details.map((d) => h("li", null, d))),
      h("p.note.quiet", null, "Any loss counts. With a tolerance or a target: ", h("code", null, "oms bench NAME --baseline \u2026 --candidate \u2026 --target \u2026")));
  }

  function bench() {
    if (!all().length) return null;
    const many = Math.max(chosen.base.size, chosen.candidate.size) > 1;
    const ready = chosen.base.size && chosen.candidate.size && (!many || /^([1-9]|[12]\d|3[0-2])$/.test(seeds));
    return h("div.compare", { role: "group", "aria-label": "Comparison" },
      facts([["Benchmark", all()[0].name], ...SIDES.map(([side, word]) => [word, chosen[side].size ? h("ul.plain", null, [...chosen[side].values()].map((m) =>
        h("li", null, h("code", null, m.key), seed(m) && ` seed ${seed(m)}`))) : "none chosen yet"])]),
      h("div.tools", null,
        many && h("label", null, "Seeds that must match ", h("input", { type: "text", inputmode: "numeric", maxlength: 2, size: 3, value: seeds, "aria-describedby": "seeds", oninput: (e) => { seeds = e.target.value.trim(); verdict = null; draw(); } }),
          h("span.quiet", { id: "seeds" }, " 1 to 32")),
        h("button.main", { type: "button", disabled: !ready || verdict?.busy, onclick: compare }, "Compare"),
        h("button", { type: "button", onclick: () => { SIDES.forEach(([side]) => chosen[side].clear()); verdict = null; draw(); } }, "Clear")),
      outcome());
  }

  return {
    render() {
      const r = use(`${path}/benchmarks`);
      const d = r.data;
      // Most projects have none.
      if (!r.error && !(d?.records.length || d?.earlier.length || d?.damaged_lines)) return null;
      const save = (name, word) => h("a", { href: `/api/v1${path}/${name}`, download: name.endsWith(".csv") ? "benchmarks.csv" : "benchmarks.json" }, word);
      return section("Experiments", d?.records.length ? [save("benchmarks.csv", "Save as CSV"), save("benchmarks", "Save as JSON")] : null, part(r, () => {
        const every = measured(d.records);
        const names = [...new Set(every.map((m) => m.name))].sort();
        const find = text.trim().toLowerCase();
        const found = every.filter((m) => (!only || m.name === only) && (!find || fits(m, find)));
        const heads = [["Benchmark"], ["Measured"], ["Data and seed"], ["Commit"], ["On"], ["When"], ["Compare as"]];
        return [
          d.damaged_lines > 0 && note("warn", `${some(d.damaged_lines, "line")} of what OMS keeps of them cannot be read and ${d.damaged_lines === 1 ? "is" : "are"} left out.`),
          every.length > 0 && h("div.tools", null,
            h("input", { type: "search", "aria-label": "Search experiments", placeholder: "Name, run, machine, commit, data, seed", value: text, oninput: (e) => { text = e.target.value; most = FIRST; draw(); } }),
            names.length > 1 && h("label", null, "Benchmark ", h("select", { onchange: (e) => { only = e.target.value; most = FIRST; draw(); } },
              h("option", { value: "" }, "all"), names.map((n) => h("option", { value: n }, n))))),
          every.length > 0 && (found.length ? h("div.bench", null, table("Experiments", heads, found.slice(0, most).map(row))) : empty("No measurement fits this search.")),
          found.length > most && h("button", { type: "button", onclick: () => { most += MORE; draw(); } }, `Show more of ${count(found.length)}`),
          bench(),
          d.earlier.map((line) => empty("Numbers from before the project moved: ", h("code", null, line))),
        ];
      }));
    },
  };
}
