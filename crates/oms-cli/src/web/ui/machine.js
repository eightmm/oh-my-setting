// One machine: what OMS keeps of it and how old that is.
import { count, h, known, some, when } from "./dom.js";
import { refresh, use } from "./api.js";
import { Actions, button } from "./act.js";
import { bars } from "./computers.js";
import { tr } from "./desk.js";
import { empty, facts, ill, jobLimit, jobTable, note, omsState, part, reads, section, stands, tailscale, title, unheard } from "./parts.js";

/// Where nothing may be started nothing is looked at either.
const CLOSED = { disabled: ["This machine is registered, but the configuration blocks OMS connections.", "등록되어 있지만 설정에서 OMS 접속을 막았습니다."], expired: ["Its use has ended, so OMS does not connect to it.", "사용 기한이 끝나 OMS가 접속하지 않습니다."] };

const limits = (s) => [s.max_gpus ? tr(`jobs of at most ${some(s.max_gpus, "GPU")}`, `작업당 GPU 최대 ${count(s.max_gpus)}개`) : tr("jobs without a GPU", "GPU 없는 작업"), tr(`, ${count(s.max_hours)} h each, ${count(s.max_jobs)} at once`, `, 각 ${count(s.max_hours)}시간, 동시에 ${count(s.max_jobs)}개`),
  s.partitions.length > 0 && tr(`, in ${s.partitions.join(", ")}`, `, 파티션 ${s.partitions.join(", ")}`), s.account && tr(`, charged to ${s.account}`, `, 계정 ${s.account}`)];

export function machine(name, draw) {
  const path = `/machines/${encodeURIComponent(name)}`;
  const actions = new Actions(name, draw, path);
  const look = async () => {
    await actions.send("look", tr("The look", "확인"), tr(`Asking ${name}\u2026 This can take up to 2 minutes.`, `${name} 확인 중\u2026 최대 2분 걸립니다.`), "look", {}, ({ result, message }) =>
      (result === "looked" ? ["good", tr("This is what it says now.", "방금 받은 답입니다.")] : ["warn", tr(`It gave no answer: ${message}.`, `응답하지 않았습니다: ${message}.`)]));
    refresh("/machines");
  };
  return {
    title: () => name,
    up: () => "#/machines",
    render() {
      const r = use(path);
      if (unheard(r)) return [title(tr("Machine ", "머신 "), h("code", null, name)), note("warn", tr("The configuration has no machine of this name.", "설정에 이 이름의 머신이 없습니다.")),
        h("a", { href: "#/machines" }, tr("Go to the machines", "머신 목록으로"))];
      return [title(name, r.data && (CLOSED[r.data.state] ? omsState(r.data.state) : stands(r.data)),
        r.data && reads() === false && !CLOSED[r.data.state] && button("Look now", look, actions.busy)), part(r, (m) => {
        const may = reads() === false && !CLOSED[m.state];
        return [
          !CLOSED[m.state] && m.off?.length > 0 && note("warn", ill(m)),
          actions.told({}, "look"),
          section("What it has", m.looked_at && h("span.quiet", null, tr("as of ", ""), when(m.looked_at), tr("", " 기준"), m.scheduler && m.room && tr(" · Allocated or unavailable", " · 할당 또는 사용 불가")), bars(m) && h("div.room", null, bars(m)), m.facts.length ? [
            h("ul.plain.said", null, m.facts.map((line) => h("li", null, line))),
            m.facts.some((line) => / then\b/.test(line)) && empty(tr("\u201cthen\u201d marks what changes fast and is old by now.", "\u201cthen\u201d은 빨리 바뀌어 지금은 오래됐을 값을 뜻합니다.")),
          ] : empty(CLOSED[m.state] ? tr("No hardware details on file.", "저장된 하드웨어 정보가 없습니다.") : tr("OMS has not looked at it yet.", "아직 확인한 적이 없습니다."))),
          section("Started there by OMS", null, jobLimit(m), m.jobs.length ? jobTable(m.jobs, null, false) : empty(tr("Nothing that OMS still keeps.", "OMS에 남은 기록이 없습니다."))),
          section(tr("Details", "상세 정보"), null, facts([
            ["Tailscale", m.tailscale && [tailscale(m.tailscale),
              h("div.quiet", null, tr("A saved status, not an SSH check. ", "저장된 상태이며 SSH로 확인한 것이 아닙니다. OMS 호스트에서 "), h("code", null, "oms machines --discover"), tr(" on the OMS host updates it.", " 명령으로 갱신합니다."))]],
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
          ], "wide")),
          h("p.note.quiet.under", null, tr(...(CLOSED[m.state] ?? (may ? ["As OMS last saw it. Visible control pages check enabled machines via SSH every five minutes.", "OMS의 마지막 기록입니다. 이 페이지가 보이는 동안 5분마다 사용 중인 머신을 SSH로 점검합니다."]
            : ["As OMS last saw it. This page does not connect to it.", "OMS의 마지막 기록입니다. 이 페이지는 머신에 접속하지 않습니다."])))),
        ];
      })];
    },
    close: () => actions.close(),
  };
}
