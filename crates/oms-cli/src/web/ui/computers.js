// How much of each computer is in use: its processors, memory and GPUs, side by side.
import { count, h, icon, now, some, when } from "./dom.js";
import { act, get, last, refresh, use } from "./api.js";
import { button } from "./act.js";
import { tr } from "./desk.js";
import { CLOSED, empty, ill, line, note, part, reads, section, stands, tell, to } from "./parts.js";

const share = (n, all) => (Number.isFinite(n) && all > 0 ? Math.min(100, Math.max(0, (100 * n) / all)) : null);

/// One of them: how full it is, and in what numbers. What nobody knows has no bar. Only memory
/// that runs out is trouble.
function meter(what, percent, words, title) {
  return h("span.window", { "data-key": what, title }, h("span.name", null, tr(what, what.replace("Memory", "메모리"))),
    percent === null ? h("span") : h("progress", { max: 100, value: percent, class: percent >= 95 && what === "Memory" ? "bad" : percent >= 90 ? "warn" : "", "aria-hidden": "true" }),
    h("span.num", null, percent !== null && `${Math.round(percent)}%`), h("span.of", null, percent === null ? tr("unknown", "미확인") : words));
}
/// From how much is free and all of it.
const used = (what, pair, words) => {
  const [free, all] = pair ?? [];
  if (all === 0) return h("span.window", { "data-key": what }, h("span.name", null, tr(what, what.replace("Memory", "메모리"))), h("span"), h("span.num"), h("span.of", null, tr("none", "없음")));
  return meter(what, share(all - free, all), words(all - free, all));
};
const size = (n, all) => {
  const [unit, by] = all >= 1024 * 1024 ? ["TB", 1024 * 1024] : ["GB", 1024];
  const [a, b] = [n, all].map((mb) => (mb && mb / by < 10 ? (mb / by).toFixed(1) : String(Math.round(mb / by))));
  return tr(`${a} of ${b} ${unit}`, `${a} / ${b} ${unit}`);
};

/// Of a computer without numbers. What a cluster's own login node has is not what the cluster has.
const said = (m) => (!m.looked_at ? tr("No hardware details yet.", "하드웨어 정보가 아직 없습니다.") : !m.scheduler ? m.hardware || tr("Nothing is known of it.", "알려진 정보가 없습니다.")
  : m.nodes_error ? tr(`Its nodes are unknown: ${m.nodes_error}`, `노드 상태 미확인: ${m.nodes_error}`) : m.off?.length ? tr("None of its nodes takes jobs.", "작업을 받는 노드가 없습니다.") : tr("Its nodes are read at the next look.", "노드는 다음 점검 때 읽습니다."));

const row = (what, attrs, name, meters, meta) => line(what, attrs, { lead: h("span.tile.plain", { "aria-hidden": "true" }, icon("machines")),
  text: h("b", null, name), meta: [meters, meta].flat().filter(Boolean) });

const NO_USE = { no_tool: ["there is an NVIDIA GPU, but no nvidia-smi", "NVIDIA GPU는 있지만 nvidia-smi가 없음"], fails: ["nvidia-smi fails", "nvidia-smi 실패"] };
/// This computer as it is now. Its processors are in use by what ran or waited in the last minute.
export function here(reading = use("/resources")) {
  const [{ data: host, error }, { data: gpu, error: no }] = [reading, use("/gpu")];
  const why = !gpu ? null : gpu.state === "works" ? gpu.why && tr(`Not read again: ${gpu.why}`, `다시 읽지 못함: ${gpu.why}`) : gpu.state !== "none" && [tr(...(NO_USE[gpu.state] ?? ["unknown", "미확인"])), gpu.why].filter(Boolean).join(": ");
  // Of the whole computer, as the load is: OMS itself may be allowed fewer.
  const [load, threads] = [host?.load?.[0], host?.threads ?? host?.cpus];
  const cards = gpu?.cards ?? [];
  const nth = (what, i) => (cards.length > 1 ? `${what} ${i + 1}` : what);
  const room = (free, all) => (Number.isFinite(free) ? [free, all] : null);
  return row("div.row.machine", { "data-key": "here" }, tr("This computer", "이 컴퓨터"), h("span.meters", null,
    meter("CPU", share(load, threads), tr(`${load?.toFixed(1)} of ${threads}`, `${load?.toFixed(1)} / ${threads}`), tr("Programs that ran or waited in the last minute, of its processors", "최근 1분간 실행 중이거나 대기한 프로그램 수 / 프로세서 수")),
    used("Memory", room(host?.available_mib, host?.memory_mib), size),
    cards.map((c, i) => [meter(nth("GPU", i), share(c.busy_percent, 100), tr("busy", "사용 중"), `${c.name}: ${c.usage}`),
      meter(nth("VRAM", i), share(c.used_mb, c.memory_mb), size(c.used_mb, c.memory_mb), tr(`The memory of ${c.name}`, `${c.name} 메모리`))])),
  [error && h("span.off", null, host ? tr("CPU and memory · older reading: ", "CPU·메모리 이전 측정값: ") : tr("CPU and memory: ", "CPU·메모리: "), error.message, "."),
    no && h("span.off", null, gpu ? tr("GPU · older reading: ", "GPU 이전 측정값: ") : "GPU: ", no.message, "."),
    why && h("span.off", null, `GPU: ${why}.`),
    cards.length > 0 && h("span", null, [...new Set(cards.map((c) => c.name))].join(", "))]);
}

// Connection checks and hardware observations have independent clocks.
export const measured = m => m.looked_at ? [tr("Measured ", "측정 "), when(m.looked_at)] : tr("Reading time unknown", "측정 시각 미상");

const quantity = (n, all) => tr(`${count(n)} of ${count(all)}`, `${count(n)} / ${count(all)}`);
/// What of a cluster is given away or cannot be used, as of the last look.
export const bars = (m) => m.room && Object.values(m.room).some(Boolean)
  && h("span.meters", null, used("CPU", m.room.cpus, quantity), used("Memory", m.room.memory_mb, size), used("GPU", m.room.gpus, quantity));

export function machine(m, told) {
  const room = bars(m);
  return row("a.row.machine", { href: to.machine(m.name), "data-key": m.name }, m.name,
    [(m.looked_at || room) && h("span.stands", null, measured(m), room && m.scheduler && tr(" · Allocated or unavailable", " · 할당 또는 사용 불가")),
      room || h("span.what", null, said(m))],
    // That it answers is told only when what it has was read long before.
    [told, ill(m, false), (m.last?.state !== "available" || m.last.at > m.looked_at + 600 || ["offline", "replaced"].includes(m.tailscale?.state)) && stands(m)]);
}

/// The last saved readings, not a request to connect. A cluster's login node is not its capacity.
export function clusters(draw) {
  const r = use("/machines");
  const active = r.data?.machines.filter((m) => !CLOSED.includes(m.state)) ?? [];
  return section(h("a.resource-page", { href: "#/machines", title: tr("All machines") }, tr("Machines")), update(r, active, draw),
    stopped(active),
    r.error && note("warn", tr(r.data ? "Showing older readings. Refresh failed: " : "Could not load machines: "), r.error.message),
    !(r.error && !r.data) && part(r.error ? { data: r.data } : r, ({ machines }) => {
      const off = machines.filter((m) => CLOSED.includes(m.state));
      return [
        !machines.length && empty(tr("No machines registered.")),
        active.length > 0 && [h("p.quiet", null, `${count(active.length)} ${tr("in use · saved readings")}`, countdown()),
          h("div.rows", null, active.toSorted((a, b) => Number(Boolean(b.scheduler)) - Number(Boolean(a.scheduler)))
            .map((m) => machine(m, [m.scheduler && h("span.tag", null, m.scheduler), progress(m)])))],
        off.length > 0 && h("details", { "data-key": "inactive" }, h("summary", null, `${tr("Not in use")} (${count(off.length)})`),
          h("div.rows", null, off.map((m) => h("a.row", { href: to.machine(m.name), "data-key": m.name }, h("b", null, m.name), h("span.quiet", null, m.state))))),
      ];
    }));
}

/// The look at all of them. It goes on, and is told of, wherever the reader is in the page.
const emptyRound = () => ({ at: null, no: new Map(), stop: null });
let round = emptyRound();
const PERIOD = 5 * 60_000;
let next = Date.now() + PERIOD;

function countdown() {
  if (last("/overview")?.read_only !== false || round.at !== null) return null;
  const left = Math.max(0, Math.ceil((next - Date.now()) / 1000));
  return ` · ${tr("Next check")} ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
}

// Called by the visible page's existing clock, even with the popover closed.
const canCheck = () => document.visibilityState === "visible" && last("/overview")?.read_only === false;
export async function checkDue(draw) {
  if (Date.now() < next || round.at !== null || !canCheck()) return;
  const current = round;
  next = Date.now() + PERIOD;
  let data;
  try { data = await get("/machines"); }
  catch { if (current === round) refresh("/machines"); return; }
  if (current !== round || !canCheck()) return;
  const names = data.machines.filter((m) => !CLOSED.includes(m.state)).map((m) => m.name);
  if (names.length) await look(names, draw, true);
}
// A reply can arrive after the next login. It must not trigger another SSH request.
export function clearChecks() { round = emptyRound(); next = Date.now() + PERIOD; }

function stopped(active) {
  const stop = round.stop;
  const one = stop && active.find((m) => m.name === stop.name);
  return one && !(one.looked_at > stop.at) && note("warn", stop.text);
}

/// One after the other: OMS looks at one machine at a time.
async function look(names, draw, automatic = false) {
  const current = round = emptyRound();
  if (!automatic) tell(tr(`Asking ${some(names.length, "machine")}, one after the other.`, `머신 ${names.length}대를 차례로 확인하는 중입니다.`));
  for (const name of names) {
    if (automatic && !canCheck()) break;
    round.at = name;
    draw();
    const path = `/machines/${encodeURIComponent(name)}`;
    try {
      const { result, message } = await act(`${path}/look`, automatic ? { automatic: true } : {});
      if (current !== round) return;
      if (result !== "looked" && result !== "recent") round.no.set(name, { at: now(), text: message });
    } catch (e) {
      if (current !== round) return;
      // This one took too long. Whatever else is refused or lost would be so for the next one too.
      if (automatic && e.status === 503 && e.kind === "busy") { refresh("/machines"); break; }
      if (e.told && e.status === 504) round.no.set(name, { at: now(), text: e.message });
      else round.stop = { name, at: now(), text: tr(`Stopped at ${name}: ${e.told ? e.message : "OMS did not answer"}.`, `${name}에서 멈췄습니다: ${e.told ? e.message : "OMS가 응답하지 않음"}.`) };
    }
    refresh("/machines");
    refresh(path);
    if (round.stop) break;
  }
  round.at = null;
  next = Date.now() + PERIOD;
  if (!automatic) tell(round.stop?.text ?? tr(`The machines were asked${round.no.size ? `; ${count(round.no.size)} did not answer` : ""}.`, `머신을 모두 확인했습니다${round.no.size ? `. ${count(round.no.size)}대는 응답하지 않았습니다` : ""}.`));
  draw();
}

function check(on, draw) {
  if (round.at === null && reads() === false) return look(on.map((m) => m.name), draw);
}

function update(r, active, draw) {
  if (round.at !== null) return button(tr("Checking…"), null, true);
  if (r.busy || r.timer) return button(tr("Refreshing…"), null, true);
  const reload = () => { refresh(r.path); draw(); };
  if (r.error) return button(tr("Retry loading"), reload);
  if (!active.length || reads() !== false) return button(tr("Refresh"), reload);
  const live = button(tr("Refresh"), () => check(active, draw));
  live.title = tr("Check enabled machines via SSH");
  return live;
}

function progress(one) {
  const no = round.no.get(one.name);
  return round.at === one.name ? h("span", null, tr("Asking it now\u2026", "확인 중\u2026")) : no && !(one.looked_at > no.at) && h("span.off", null, tr(`No answer: ${no.text}`, `응답 없음: ${no.text}`));
}

export function computers(machines, draw) {
  return part(machines, (m) => {
    const on = m.machines.filter((one) => !CLOSED.includes(one.state));
    const off = m.machines.length - on.length;
    const action = on.length > 0 && reads() === false && button("Look at the machines now", () => check(on, draw), round.at !== null);
    return section("Computers in use", m.machines.length > 0 && h("a", { href: "#/machines" }, tr(`All ${count(m.machines.length)}`, `전체 ${count(m.machines.length)}대`)),
      h("div.rows", null, here(), on.map((one) => machine(one, progress(one)))),
      h("div.tools", null, action, off > 0 && h("p.quiet", null, tr(`${some(off, "machine")} not in use by OMS.`, `OMS에서 사용하지 않는 머신 ${count(off)}대`))),
      action && stopped(on));
  });
}
