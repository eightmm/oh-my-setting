// How much of each computer is in use: its processors, memory and GPUs, side by side.
import { count, h, icon, some, when } from "./dom.js";
import { refresh, use } from "./api.js";
import { Actions, ask, button } from "./act.js";
import { CLOSED, empty, ill, line, part, reads, section, stands, to } from "./parts.js";

const share = (n, all) => (Number.isFinite(n) && all > 0 ? Math.min(100, Math.max(0, (100 * n) / all)) : null);

/// One of them: how full it is, and in what numbers. What nobody knows has no bar. Only memory
/// that runs out is trouble.
function meter(of, what, percent, words, title) {
  return h("span.window", { "data-key": what, title }, h("span.name", null, what),
    percent === null ? h("span") : h("progress", { max: 100, value: percent, class: percent >= 95 && what === "Memory" ? "bad" : percent >= 90 ? "warn" : "", "aria-label": `${what} of ${of}, in use` }),
    h("span.num", null, percent !== null && `${Math.round(percent)}%`), h("span.of", null, percent === null ? "unknown" : words));
}
/// From how much is free and all of it.
const used = (of, what, pair, words) => {
  const [free, all] = pair ?? [];
  if (all === 0) return h("span.window", { "data-key": what }, h("span.name", null, what), h("span"), h("span.num"), h("span.of", null, "none"));
  return meter(of, what, share(all - free, all), words(all - free, all));
};
const size = (n, all) => {
  const [unit, by] = all >= 1024 * 1024 ? ["TB", 1024 * 1024] : ["GB", 1024];
  const [a, b] = [n, all].map((mb) => (mb && mb / by < 10 ? (mb / by).toFixed(1) : String(Math.round(mb / by))));
  return `${a} of ${b} ${unit}`;
};

/// Of a computer without a reading as this version makes it: what the last one said.
const said = (m) => m.hardware || "OMS has not looked at it yet.";

const row = (what, attrs, name, meters, meta) => line(what, attrs, { lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")),
  text: h("b", null, name), meta: [meters, meta].flat().filter(Boolean) });

const NO_USE = { no_tool: "there is an NVIDIA GPU, but no nvidia-smi", fails: "nvidia-smi fails" };
/// This computer as it is now. Its processors are in use by what ran or waited in the last minute.
function here() {
  const [{ data: host, error }, { data: gpu, error: no }] = [use("/resources"), use("/gpu")];
  const name = "this computer";
  const why = !gpu ? no?.message : gpu.state === "works" ? gpu.why && `Not read again: ${gpu.why}` : gpu.state !== "none" && [NO_USE[gpu.state] ?? "unknown", gpu.why].filter(Boolean).join(": ");
  const load = host?.load?.[0];
  const cards = gpu?.cards ?? [];
  return row("div.row.machine", { "data-key": "here" }, "This computer", h("span.meters", null,
    meter(name, "CPU", share(load, host?.cpus), `${load?.toFixed(1)} of ${host?.cpus}`, "Programs that ran or waited in the last minute, of its processors"),
    meter(name, "Memory", share(host?.memory_mib - host?.available_mib, host?.memory_mib), size(host?.memory_mib - host?.available_mib, host?.memory_mib)),
    cards.map((c, i) => meter(name, cards.length > 1 ? `GPU ${i + 1}` : "GPU", share(c.busy_percent, 100), Number.isFinite(c.used_mb) && c.memory_mb > 0 ? size(c.used_mb, c.memory_mb) : c.usage, `${c.name}: ${c.usage}`))),
  [error && error.kind !== "network" && !host && h("span.off", null, `${error.message}.`), why && h("span.off", null, `GPU: ${why}.`),
    cards.length > 0 && h("span", null, [...new Set(cards.map((c) => c.name))].join(", "))]);
}

const machine = (m, told) => row("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, m.name,
  m.room && Object.values(m.room).some(Boolean) ? h("span.meters", null, used(m.name, "CPU", m.room.cpus, (n, all) => `${count(n)} of ${count(all)}`),
    used(m.name, "Memory", m.room.memory_mb, size), used(m.name, "GPU", m.room.gpus, (n, all) => `${count(n)} of ${count(all)}`)) : h("span.what", null, said(m)),
  [told, ill(m, false), m.last?.state !== "available" && stands(m), m.looked_at && h("span.stands", null, "as of ", when(m.looked_at))]);

export class Computers {
  constructor(draw) {
    this.draw = draw;
    this.at = null; // the machine that is asked now
    this.no = new Map(); // why one did not answer
    this.closed = false;
  }

  /// One after the other: OMS looks at one machine at a time.
  async look(names) {
    this.no.clear();
    for (const name of names) {
      if (this.closed) return;
      this.at = name;
      const one = new Actions(name, this.draw, `/machines/${encodeURIComponent(name)}`);
      const done = await one.send("look", "The look", "", "look", {}, ({ result, message }) => result !== "looked" && ["warn", message]);
      if (one.said) this.no.set(name, one.said.text);
      if (done) refresh("/machines");
    }
    this.at = null;
    this.draw();
  }

  render(machines) {
    return part(machines, (m) => {
      const on = m.machines.filter((one) => !CLOSED.includes(one.state));
      const off = m.machines.length - on.length;
      const names = on.map((one) => one.name);
      const sure = () => ask("Look at all machines now?", [h("p", null, `OMS connects once to each of ${names.join(", ")}, one after the other, with your SSH, and reads its load, memory, GPUs and queue. It starts nothing there.`)], "Look now", () => this.look(names));
      const told = (one) => (this.at === one.name ? h("span", null, "Asking it now\u2026") : this.no.has(one.name) && h("span.off", null, `No answer: ${this.no.get(one.name)}`));
      return section("Computers in use", m.machines.length > 0 && h("a", { href: "#/machines" }, `All ${count(m.machines.length)}`),
        h("div.rows", null, here(), on.map((one) => machine(one, told(one)))),
        off > 0 && empty(`${some(off, "machine")} not in use by OMS.`),
        names.length > 0 && reads() === false && h("div.tools", null, button("Look at the machines now\u2026", sure, this.at !== null)));
    });
  }

  close() { this.closed = true; }
}
