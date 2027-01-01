// One machine: what OMS keeps of it and how old that is.
import { count, h, known, some, when } from "./dom.js";
import { refresh, use } from "./api.js";
import { Actions, button } from "./act.js";
import { tr } from "./desk.js";
import { empty, facts, ill, jobLimit, jobTable, note, omsState, part, reads, section, stands, tailscale, title, unheard } from "./parts.js";

/// Where nothing may be started nothing is looked at either.
const CLOSED = { disabled: ["This machine is registered, but the configuration blocks OMS connections.", "등록되어 있지만 설정에서 OMS 접속을 막았습니다."], expired: ["Its use has ended, so OMS does not connect to it.", "사용 기한이 끝나 OMS가 접속하지 않습니다."] };

const limits = (s) => [s.max_gpus ? `jobs of at most ${some(s.max_gpus, "GPU")}` : "jobs without a GPU", `, ${count(s.max_hours)} h each, ${count(s.max_jobs)} at once`,
  s.partitions.length > 0 && `, in ${s.partitions.join(", ")}`, s.account && `, charged to ${s.account}`];

export function machine(name, draw) {
  const path = `/machines/${encodeURIComponent(name)}`;
  const actions = new Actions(name, draw, path);
  const look = async () => {
    await actions.send("look", "The look", `Asking ${name}\u2026 This can take up to 2 minutes.`, "look", {}, ({ result, message }) =>
      (result === "looked" ? ["good", "This is what it says now."] : ["warn", `It gave no answer: ${message}.`]));
    refresh("/machines");
  };
  return {
    title: () => name,
    up: () => "#/machines",
    render() {
      const r = use(path);
      if (unheard(r)) return [title("Machine ", h("code", null, name)), note("warn", "The configuration has no machine of this name."),
        h("a", { href: "#/machines" }, "Go to the machines")];
      return [title(name, r.data && (CLOSED[r.data.state] ? omsState(r.data.state) : stands(r.data))), part(r, (m) => {
        const may = reads() === false && !CLOSED[m.state];
        return [
          !CLOSED[m.state] && m.off?.length > 0 && note("warn", ill(m)),
          note("quiet", tr(...(CLOSED[m.state] ?? (may ? ["As OMS last saw it. Visible control pages check enabled machines via SSH every five minutes.", "OMS의 마지막 기록입니다. 이 페이지가 보이는 동안 5분마다 사용 중인 머신을 SSH로 점검합니다."]
            : ["As OMS last saw it. This page does not connect to it.", "OMS의 마지막 기록입니다. 이 페이지는 머신에 접속하지 않습니다."])))),
          may && h("div.tools", null, button("Look now", look, actions.busy)),
          actions.told({}, "look"),
          facts([
            ["Tailscale", m.tailscale && [tailscale(m.tailscale),
              h("div.quiet", null, "A saved status, not an SSH check. ", h("code", null, "oms machines --discover"), " on the OMS host updates it.")]],
            ["System", m.tailscale?.os, "운영체제"],
            ["Last connection", m.last ? [when(m.last.at), m.last.detail && h("div.quiet", null, m.last.detail)] : tr("never", "없음"), "마지막 접속"],
            ["Looked at", m.looked_at ? when(m.looked_at) : tr("never", "없음"), "마지막 확인"],
            ["Last look failed", m.failed && [when(m.failed.at), h("div.quiet", null, m.failed.message)], "최근 확인 실패"],
            ["Role", known(m.role), "역할"],
            ["Scheduler", m.scheduler || tr("none", "없음"), "스케줄러"],
            ["OMS may submit", m.submit ? limits(m.submit) : m.scheduler && tr("no jobs", "작업 제출 안 함"), "작업 제출 한도"],
            ["Usable until", m.until, "사용 기한"],
            ["Data in", m.data && h("code", null, m.data), "데이터 위치"],
            ["Note", m.note, "메모"],
          ], "wide"),
          section("What it has", m.looked_at && h("span.quiet", null, tr("as of ", ""), when(m.looked_at), tr("", " 기준")), m.facts.length ? [
            h("ul.plain.said", null, m.facts.map((line) => h("li", null, line))),
            m.facts.some((line) => / then\b/.test(line)) && empty("\u201cthen\u201d marks what changes fast and is old by now."),
          ] : empty(CLOSED[m.state] ? tr("No hardware details on file.", "저장된 하드웨어 정보가 없습니다.") : tr("OMS has not looked at it yet.", "아직 확인한 적이 없습니다."))),
          section("Started there by OMS", null, jobLimit(m), m.jobs.length ? jobTable(m.jobs) : empty(tr("Nothing that OMS still keeps.", "OMS에 남은 기록이 없습니다."))),
        ];
      })];
    },
    close: () => actions.close(),
  };
}
