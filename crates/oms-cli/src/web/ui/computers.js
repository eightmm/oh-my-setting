// How much of each computer is in use: its processors, memory and GPUs, side by side.
import { count, h, icon, now, some, when } from "./dom.js";
import { act, refresh, use } from "./api.js";
import { ask, button } from "./act.js";
import { CLOSED, empty, ill, line, note, part, reads, section, stands, tell, to } from "./parts.js";

const share = (n, all) => (Number.isFinite(n) && all > 0 ? Math.min(100, Math.max(0, (100 * n) / all)) : null);

/// One of them: how full it is, and in what numbers. What nobody knows has no bar. Only memory
/// that runs out is trouble.
function meter(what, percent, words, title) {
  return h("span.window", { "data-key": what, title }, h("span.name", null, what),
    percent === null ? h("span") : h("progress", { max: 100, value: percent, class: percent >= 95 && what === "Memory" ? "bad" : percent >= 90 ? "warn" : "", "aria-hidden": "true" }),
    h("span.num", null, percent !== null && `${Math.round(percent)}%`), h("span.of", null, percent === null ? "unknown" : words));
}
/// From how much is free and all of it.
const used = (what, pair, words) => {
  const [free, all] = pair ?? [];
  if (all === 0) return h("span.window", { "data-key": what }, h("span.name", null, what), h("span"), h("span.num"), h("span.of", null, "none"));
  return meter(what, share(all - free, all), words(all - free, all));
};
const size = (n, all) => {
  const [unit, by] = all >= 1024 * 1024 ? ["TB", 1024 * 1024] : ["GB", 1024];
  const [a, b] = [n, all].map((mb) => (mb && mb / by < 10 ? (mb / by).toFixed(1) : String(Math.round(mb / by))));
  return `${a} of ${b} ${unit}`;
};

/// Of a computer without numbers. What a cluster's own login node has is not what the cluster has.
const said = (m) => (!m.looked_at ? "OMS has not looked at it yet." : !m.scheduler ? m.hardware || "Nothing is known of it."
  : m.nodes_error ? `Its nodes are unknown: ${m.nodes_error}` : m.off?.length ? "None of its nodes takes jobs." : "Its nodes are read at the next look.");

const row = (what, attrs, name, meters, meta) => line(what, attrs, { lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")),
  text: h("b", null, name), meta: [meters, meta].flat().filter(Boolean) });

const NO_USE = { no_tool: "there is an NVIDIA GPU, but no nvidia-smi", fails: "nvidia-smi fails" };
/// This computer as it is now. Its processors are in use by what ran or waited in the last minute.
export function here(reading = use("/resources")) {
  const [{ data: host, error }, { data: gpu, error: no }] = [reading, use("/gpu")];
  const why = !gpu ? no?.message : gpu.state === "works" ? gpu.why && `Not read again: ${gpu.why}` : gpu.state !== "none" && [NO_USE[gpu.state] ?? "unknown", gpu.why].filter(Boolean).join(": ");
  // Of the whole computer, as the load is: OMS itself may be allowed fewer.
  const [load, threads] = [host?.load?.[0], host?.threads ?? host?.cpus];
  const cards = gpu?.cards ?? [];
  const nth = (what, i) => (cards.length > 1 ? `${what} ${i + 1}` : what);
  const room = (free, all) => (Number.isFinite(free) ? [free, all] : null);
  return row("div.row.machine", { "data-key": "here" }, "This computer", h("span.meters", null,
    meter("CPU", share(load, threads), `${load?.toFixed(1)} of ${threads}`, "Programs that ran or waited in the last minute, of its processors"),
    used("Memory", room(host?.available_mib, host?.memory_mib), size),
    cards.map((c, i) => [meter(nth("GPU", i), share(c.busy_percent, 100), "busy", `${c.name}: ${c.usage}`),
      meter(nth("VRAM", i), share(c.used_mb, c.memory_mb), size(c.used_mb, c.memory_mb), `The memory of ${c.name}`)])),
  [error && error.kind !== "network" && !host && h("span.off", null, `${error.message}.`), why && h("span.off", null, `GPU: ${why}.`),
    cards.length > 0 && h("span", null, [...new Set(cards.map((c) => c.name))].join(", "))]);
}

const machine = (m, told) => row("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, m.name,
  m.room && Object.values(m.room).some(Boolean) ? h("span.meters", null, used("CPU", m.room.cpus, (n, all) => `${count(n)} of ${count(all)}`),
    used("Memory", m.room.memory_mb, size), used("GPU", m.room.gpus, (n, all) => `${count(n)} of ${count(all)}`)) : h("span.what", null, said(m)),
  [told, ill(m, false), (m.last?.state !== "available" || ["offline", "replaced"].includes(m.tailscale?.state)) && stands(m), m.looked_at && h("span.stands", null, "as of ", when(m.looked_at))]);

/// The last saved readings, not a request to connect. A cluster's login node is not its capacity.
export function clusters(draw) {
  const r = use("/machines");
  const loading = r.busy || r.timer;
  return section("Clusters & machines", button(loading ? "Refreshing…" : "Refresh", () => { refresh(r.path); draw(); }, loading),
    part(r, ({ machines }) => {
      const active = machines.filter((m) => !CLOSED.includes(m.state));
      const off = machines.filter((m) => CLOSED.includes(m.state));
      return [
        !machines.length && empty("No machines registered."),
        active.length > 0 && [h("p.quiet", null, "In use · last saved readings, not a live check"),
          h("div.rows", null, active.toSorted((a, b) => Number(Boolean(b.scheduler)) - Number(Boolean(a.scheduler)))
            .map((m) => machine(m, [m.scheduler && h("span.tag", null, m.scheduler), progress(m)])))],
        h("div.tools", null, h("a", { href: "#/machines" }, "Machines"), check(active, draw, "Check live…")),
        round.why && note("warn", round.why),
        off.length > 0 && h("details", { "data-key": "inactive" }, h("summary", null, `Not in use (${count(off.length)})`),
          h("div.rows", null, off.map((m) => h("a.row", { href: to.machine(m.name), "data-key": m.name }, h("b", null, m.name), h("span.quiet", null, m.state))))),
      ];
    }));
}

/// The look at all of them. It goes on, and is told of, wherever the reader is in the page.
const round = { at: null, no: new Map(), why: null };

/// One after the other: OMS looks at one machine at a time.
async function look(names, draw) {
  round.no.clear();
  round.why = null;
  tell(`Asking ${some(names.length, "machine")}, one after the other.`);
  for (const name of names) {
    round.at = name;
    draw();
    const path = `/machines/${encodeURIComponent(name)}`;
    try {
      const { result, message } = await act(`${path}/look`, {});
      if (result !== "looked") round.no.set(name, { at: now(), text: message });
    } catch (e) {
      // This one took too long. Whatever else is refused or lost would be so for the next one too.
      if (e.told && e.status === 504) round.no.set(name, { at: now(), text: e.message });
      else { round.why = `Stopped at ${name}: ${e.told ? e.message : "OMS did not answer"}.`; break; }
    } finally {
      refresh("/machines");
      refresh(path);
    }
  }
  round.at = null;
  tell(round.why ?? `The machines were asked${round.no.size ? `; ${count(round.no.size)} did not answer` : ""}.`);
  draw();
}

function check(on, draw, label) {
  if (!on.length || reads() !== false) return null;
  const names = on.map((m) => m.name);
  return button(label, () => ask("Look at all machines now?", [h("p", null, `OMS connects once to each of ${names.join(", ")}, one after the other, with your SSH, and reads its load, memory, GPUs and queue. It starts nothing there.`)], "Look now", () => look(names, draw)), round.at !== null);
}

function progress(one) {
  const no = round.no.get(one.name);
  return round.at === one.name ? h("span", null, "Asking it now\u2026") : no && !(one.looked_at > no.at) && h("span.off", null, `No answer: ${no.text}`);
}

export function computers(machines, draw) {
  return part(machines, (m) => {
    const on = m.machines.filter((one) => !CLOSED.includes(one.state));
    const off = m.machines.length - on.length;
    const action = check(on, draw, "Look at the machines now\u2026");
    return section("Computers in use", m.machines.length > 0 && h("a", { href: "#/machines" }, `All ${count(m.machines.length)}`),
      h("div.rows", null, here(), on.map((one) => machine(one, progress(one)))),
      off > 0 && empty(`${some(off, "machine")} not in use by OMS.`),
      action && [h("div.tools", null, action), round.why && note("warn", round.why)]);
  });
}
