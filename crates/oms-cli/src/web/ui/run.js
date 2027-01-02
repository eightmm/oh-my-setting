// One run: what is known of it, and its report, activity, output and changes.
import { age, count, h, icon, known, morph, short, some, span, stamp, when } from "./dom.js";
import { get, refresh, use } from "./api.js";
import { stream } from "./live.js";
import { agentModel, command, decided, decision, deed, doingNow, empty, facts, failWhy, first, live, note, opens, outcome, part, PHASES, project, quickList, reads, sameSession, section, slurmState, state, tell, title, to, took, tokens, unheard } from "./parts.js";
import { Actions, Opening, button, direct, undecided, lacks } from "./act.js";
import { Box, draftWarning, handoff, manageDrafts } from "./box.js";
import { markdown } from "./md.js";
import { Output } from "./lines.js";
import { diff } from "./diff.js";
import { Files } from "./files.js";
import { named } from "./shown.js";
import { excerpt, matchRange, searchText, tr } from "./desk.js";

const TABS = [["report", "Report", "보고서"], ["activity", "Activity", "활동"], ["output", "Output", "출력"], ["changes", "Changes", "변경 사항"], ["files", "Files", "파일"]];
const words = (name) => (name ? String(name).replaceAll("_", " ") : known(""));
const kindWord = (name) => tr(words(name));
const list = (items) => items?.length ? h("ul.plain", null, items.map((i) => h("li", null, i))) : null;
const at = (t) => (typeof t === "number" ? h("time", { title: age(t) }, stamp(t)) : null);
const runs = (ids) => ids?.length ? ids.map((id) => [h("a", { href: to.run(id) }, h("code", null, id)), " "]) : null;

const checkFailed = (run) => run.verified && !run.verified.passed && !run.verify_pending;
const exit = (code) => tr(` exit ${known(code)} `, ` 종료 코드 ${known(code)} `);
const printed = (v) => [v.hint && h("p", null, v.hint),
  v.tail && h("details", null, h("summary", null, tr("End of what it printed", "출력의 끝부분")), h("pre", { tabindex: "0" }, v.tail))];

/// A failed check stands at the top of the page.
function verification(run) {
  const v = run.verified;
  if (run.verify_pending) return tr("asked for, no result yet", "요청됨, 아직 결과 없음");
  if (!v) return tr("none asked for", "요청하지 않음");
  return !checkFailed(run) && [state("succeeded"), exit(v.exit_code), h("code", null, v.command), printed(v)];
}

function routed(run) {
  if (!run.route?.length && !run.candidates?.length) return null;
  return [list(run.route), run.candidates?.length ? h("details", null, h("summary", null, tr(`${some(run.candidates.length, "login")} looked at`, `계정 ${count(run.candidates.length)}개 검토`)),
    h("ul.plain", null, run.candidates.map((c) => h("li", null, h("b", null, c.provider), ` ${c.outcome}`, c.model && ` ${c.model}`,
      c.effort && ` ${c.effort}`, c.kind && ` (${words(c.kind)})`, ": ", c.reasons.join("; "))))) : null];
}

function used(run) {
  const u = run.usage;
  if (!u) return live(run) ? tr("none reported yet", "아직 보고 없음") : tr("unknown, none reported", "미확인, 보고 없음");
  // Older records say 0 where nobody knew.
  const cached = u.cached_tokens_known === true || (u.cached_tokens_known === undefined && u.cached_tokens > 0);
  return [h("div", { title: tr(`${count(u.input_tokens)} in, ${count(u.output_tokens)} out`, `입력 ${count(u.input_tokens)}, 출력 ${count(u.output_tokens)}`) }, tokens(u)),
    h("div.quiet", null, tr(`cache read ${cached ? short(u.cached_tokens) : "unknown"}, written ${short(u.cache_write_tokens)}`, `캐시 읽기 ${cached ? short(u.cached_tokens) : known("")}, 쓰기 ${short(u.cache_write_tokens)}`)),
    typeof u.credits === "number" && h("div.quiet", null, tr(`${count(u.credits)} credits`, `크레딧 ${count(u.credits)}`))];
}

/// The conversations that are open now. One of a run may be over, or have been a command line.
const open = () => use("/sessions").data?.sessions;

function about(run, project, name) {
  const agent = !command(run);
  const r = run.remote;
  const model = [h("div", null, known(run.model)),
    run.served_model && run.served_model !== run.model && h("div.quiet", null, tr(`served: ${run.served_model}`, `실제 응답: ${run.served_model}`)),
    run.served_mismatch && note("warn", tr("Another vendor's model than the one asked for.", "요청과 다른 제공사의 모델입니다.")),
    run.served_note && h("div.quiet", null, run.served_note)];
  return facts([
    ["Project", project ? h("a", { href: to.project(project) }, name || project) : tr("unknown"), "프로젝트"],
    ["Action", words(run.action), "작업 종류"],
    ["Decision", (run.verdict || run.applied_at || run.partially_applied) && decided(run), "결정"],
    ["Model", agent && model, "모델"],
    ["Effort", agent && known(run.effort), "추론 수준"],
    ["Local address", run.endpoint, "로컬 주소"],
    ["Tokens", agent && used(run), "토큰"],
    ["Tool calls", agent && run.tools > 0 && count(run.tools), "도구 호출"],
    ["Check", agent && run.mode === "write" ? verification(run) : run.verified ? verification(run) : null, "검사"],
    ["Exit code", !agent && (live(run) ? null : known(run.exit_code ?? r?.progress?.code)), "종료 코드"],
    ["Likely cause", run.failure_cause && [kindWord(run.failure_cause.cause), run.failure_cause.evidence && h("div.quiet", null, run.failure_cause.evidence)], "추정 원인"],
    ["Machine", r && [r.machine, r.computer && ` (${r.computer})`], "머신"],
    ["Slurm job", r?.slurm && `${known(r.slurm.job)}, ${slurmState(r.slurm.state)}${live(run) && r.slurm.stopping && !/^cancel requested/.test(r.slurm.state) ? tr(", cancel requested", ", 취소 요청됨") : ""}`, "Slurm 작업"],
    ["Commit", r?.head && [h("code", null, r.head.slice(0, 8)), r.changed > 0 && tr(` and ${some(r.changed, "uncommitted file")}`, `, 커밋 안 된 파일 ${count(r.changed)}개`)], "커밋"],
    ["Last heard of", r && [when(r.seen_at)], "마지막 확인"],
    ["Asked", stamp(run.created_at) !== stamp(run.started_at) && at(run.created_at), "요청"],
    ["Started", at(run.started_at) || (live(run) ? tr("not yet", "아직 아님") : tr("never", "시작 안 함")), "시작"],
    ["Ended", live(run) ? null : at(run.finished_at) || tr("unknown"), "종료"],
    ["Goes on", run.resume_at && [stamp(run.resume_at), ` (${age(run.resume_at)})`], "재개 예정"],
    ["Took", took(run), "걸린 시간"],
    ["May write", run.mode === "write" && (agent ? tr("yes, in its own copy", "예, 별도 사본에서") : tr("yes", "예")), "쓰기 허용"],
    ["Why this one", agent && routed(run), "선택 이유"],
    ["Failed before", run.attempts?.length ? h("ul.plain", null, run.attempts.map((a) =>
      h("li", null, h("b", null, a.provider), a.model && ` ${a.model}`, `: ${kindWord(a.error.kind)}, ${failWhy(a.error.message)}`))) : null, "이전 실패"],
    ["Stays local", run.local_only && tr("yes", "예"), "로컬에서만"],
    ["Goes on from", runs(run.continues && [run.continues]), "이어받은 실행"],
    ["Checks", runs(run.of && [run.of]), "검사 대상"],
    ["Checked by", runs(run.checked_by), "검사한 실행"],
    ["Group", run.group && h("code", null, run.group), "묶음"],
    ["Directory", h("code", null, known(run.cwd)), "작업 폴더"],
    ["Left out", list(run.left_out), "제외된 항목"],
    ["Copy kept in", run.kept && h("code", null, run.kept), "사본 위치"],
    ["Told meanwhile", run.instructions?.length ? h("ul.plain", null, run.instructions.map((i) =>
      h("li", null, `${i.text} (${words(i.delivery)})`))) : null, "도중에 보낸 지시"],
    ["Session", run.session && (open()?.some((s) => s.id === run.session) ? h("a", { href: to.session(run.session) }, h("code", null, run.session)) : h("code", null, run.session)), "세션"],
    ["Run", h("code", null, run.id), "실행"],
  ]);
}

let reports = 0; // counted over all runs: the page of one may still stand when the next is drawn
function report(body, read = markdown) {
  const { run } = body;
  const text = body.report || run.summary;
  const notes = run.notes;
  return [
    notes?.question && note("warn", notes.question.needs_user ? tr("It asks you: ", "답변 필요: ") : tr("It asks: ", "질문: "), notes.question.text,
      notes.question.answered_by ? tr(" (answered)", " (답변함)") : ""),
    text ? [read(text), named(body.files)] : empty(live(run) ? tr("No report yet: it comes when the run ends.", "아직 보고서가 없습니다. 실행이 끝나면 나옵니다.") : command(run)
      ? tr("A command writes no report. See its output.", "명령은 보고서를 쓰지 않습니다. 출력을 확인하세요.") : tr("This run left no report.", "이 실행은 보고서를 남기지 않았습니다.")),
    body.report_cut ? note("warn", tr("The report is longer than what is shown here. Read it whole in Pi.", "보고서의 일부만 표시합니다. 전체는 Pi에서 읽으세요.")) : null,
    run.handoff && section("What it had done", null, markdown(run.handoff)),
    notes && ["reported_checks", "unresolved", "limitations", "suggested_next_steps"].map((name) => notes[name]?.length
      ? section({ reported_checks: tr("Checks it says it made", "직접 했다고 보고한 검사"), unresolved: tr("Unresolved", "미해결"), limitations: tr("Limits", "한계"), suggested_next_steps: tr("Next steps it suggests", "제안한 다음 단계") }[name], null, list(notes[name]))
      : null),
  ];
}

const EVENTS = 200;

export function happened(e) {
  if (e.kind === "status") return [state(e.to), e.from && h("span.quiet", null, tr(` was ${words(e.from)}`, ` (이전: ${tr(words(e.from))})`)),
    typeof e.exit_code === "number" && tr(` exit ${e.exit_code}`, ` 종료 코드 ${e.exit_code}`), e.error && h("div", null, `${kindWord(e.error.kind)}: ${failWhy(e.error.message)}`)];
  if (e.kind === "activity") {
    const [glyph, name, what, bad] = deed(e.text) ?? [];
    return name ? h("p.does", null, icon(glyph), h("b", null, name), h("span.what", null, what), bad && state("failed")) : doingNow(e.text);
  }
  if (e.kind === "instruction") return [tr("instruction ", "지시 "), h("code", null, e.key), ` ${words(e.delivery)}`];
  if (e.kind === "recovered") return [tr("taken over: ", "이어받음: "), e.facts.join("; ")];
  if (e.kind === "truncated") return tr("The log is full: later activity was left out.", "기록이 가득 차 이후 활동은 빠졌습니다.");
  return words(e.kind);
}

/// That it thought or wrote says something only while it does: what came of it is the next step.
const tells = (e, i, all) => i === all.length - 1 || e.kind !== "activity" || !Object.hasOwn(PHASES, e.text);

/// The event log, newest first. It is asked for what comes after the last one known.
class Activity {
  constructor(id, changed) {
    this.id = id;
    this.standing = null; // the rows that the page has: what happened does not change
    this.path = (after) => `/runs/${encodeURIComponent(id)}/events?after=${after}&limit=${EVENTS}`;
    this.changed = changed;
    this.items = null;
    this.error = null;
    this.busy = false;
    this.seq = -1; // up to which the log was asked for
  }
  async work(job) {
    if (this.busy) return;
    this.busy = true;
    this.error = null;
    try { await job(); } catch (e) { this.error = e; }
    this.busy = false;
    this.changed();
  }
  sync(seq) {
    if (this.busy || this.error || seq <= this.seq) return;
    this.work(async () => {
      // The log is small: a few rounds reach its end, and the next event goes on.
      for (let i = 0; i < 5; i++) {
        const after = this.items?.at(-1)?.seq ?? Math.max(0, seq - EVENTS);
        const { events } = await get(this.path(after));
        this.items = [...(this.items || []), ...events];
        if (events.length < EVENTS) break;
      }
      this.seq = seq;
    });
  }
  earlier() {
    this.work(async () => {
      const first = this.items[0].seq;
      const { events } = await get(this.path(Math.max(0, first - 1 - EVENTS)));
      this.items = [...events.filter((e) => e.seq < first), ...this.items];
    });
  }
  drawn(main) {
    const of = main.querySelector("ol.log")?.dataset.key;
    this.standing = of === this.key() ? { of, first: this.items[0].seq, last: this.items.at(-1).seq } : null;
  }
  key() { return `log ${this.id} ${document.documentElement.lang}`; }
  render(seq) {
    this.sync(seq);
    const again = h("button", { type: "button", onclick: () => { this.error = null; this.changed(); } }, tr("Try again", "다시 시도"));
    const failed = this.error && h("div.failed", null, note("bad", tr("Could not load the activity: ", "활동을 불러오지 못했습니다: "), this.error.message, "."), again);
    if (!this.items) return failed || h("p.note.quiet", { role: "status" }, tr("Loading\u2026", "불러오는 중\u2026"));
    if (!this.items.length) return failed || empty(tr("Nothing has been recorded yet.", "아직 기록이 없습니다."));
    const key = this.key(), { of, first, last } = this.standing ?? {};
    const there = (e) => of === key && e.seq >= first && e.seq <= last;
    return [failed, h("ol.log", { "data-key": key }, this.items.filter(tells).toReversed().map((e) => h("li", { "data-key": e.seq, "data-slot": "event" },
      there(e) ? null : [h("time", { title: stamp(e.at) }, stamp(e.at).slice(11)), h("div", null, happened(e))]))),
    this.items[0].seq > 1 && h("button", { type: "button", onclick: () => this.earlier() }, tr("Show earlier", "이전 내용 보기"))];
  }
}

/// Providers whose workers take nothing while they run. Of an account with another name the core says it.
const DEAF = ["codex", "agy", "kiro"];
/// How a run ended that can be asked for once more.
const FAILED = ["failed", "timed_out", "interrupted"];

/// What somebody does to move on a page.
export const MOVES = ["wheel", "touchstart", "pointerdown", "keydown"];

/// `here` can reveal the destination in an already open chat or split.
export function runView(id, asked, draw, here, visitSession) {
  const path = `/runs/${encodeURIComponent(id)}`;
  const activity = new Activity(id, draw);
  const actions = new Actions(id, draw);
  const files = new Files(id, draw);
  const opening = new Opening(id, draw);
  const worker = new Box(`run ${id}`, `${path}/tell`, draw, { look: told });
  let output = null;
  let patch = null; // the patch in the page, what it was made from, and the files chosen in it
  let gone = false;
  let body = null;
  let unfolded = false;
  let sought = false, position = null;
  let watched = false;
  let scrolling, lastTop;
  let tabs, tabSize, tabHeight;
  function measureTabs() {
    if (!tabs?.isConnected) return;
    tabHeight = `${tabs.offsetHeight}px`;
    tabs.parentElement.style.setProperty('--tabs-height', tabHeight);
  }
  // Activity is newest first; output is oldest first. Fetch only on movement toward
  // the corresponding edge, not simply because a short run fits in the viewport.
  function scrolled() {
    const root = scrolling === window ? document.documentElement : scrolling;
    const previous = lastTop;
    lastTop = root.scrollTop;
    if (document.hidden || !body || !root.isConnected) return;
    if (tab() === "activity" && lastTop > previous && root.scrollHeight - lastTop - root.clientHeight < 200
      && !activity.busy && !activity.error && activity.items?.[0]?.seq > 1) activity.earlier();
    if (tab() === "output" && lastTop < previous && output?.el.isConnected && !output.atStart && !output.cut
      && !output.busy && !output.poking && !output.error) {
      const top = scrolling === window ? 0 : root.getBoundingClientRect().top;
      const first = output.box.getBoundingClientRect().top - top;
      if (first > -240 && first < root.clientHeight) output.earlier();
    }
  }

  const tab = () => asked || (body.run.action === "remote" ? "files" : command(body.run) ? "output" : live(body.run) ? "activity" : "report");

  /// Words about this run go to the conversation that started it, or else to one of its project.
  const listeners = () => open()?.filter(s => !s.twice && s.project_id === body.project_id && (s.project_id || s.id === body.run.session)) ?? [];
  const asks = () => reads() === false && Boolean(listeners().length || (open() && opens(project(body.project_id))));
  /// Puts them into its box. The user sends them.
  function ask(words) {
    const go = (s) => {
      if (!handoff(s.id, words, s.boot, { run: true })) return manageDrafts(draw, draftWarning());
      if (here?.(s)) return;
      if (visitSession) visitSession(s.id);
      else location.hash = to.session(s.id);
    };
    const peers = listeners();
    const there = peers.find(s => s.id === body.run.session) ?? (peers.length === 1 ? peers[0] : null);
    const changed = tr('Session changed. Reopen the run.', '세션이 바뀌었습니다. 실행 기록을 다시 여세요.');
    const valid = s => !gone && reads() === false && !use('/sessions').error && s.project_id === body.project_id && sameSession(s, open());
    if (there) return valid(there) ? go(there) : tell(changed);
    if (peers.length) {
      const choices = peers.map(s => ({ s, key: searchText([s.name, s.id, s.pid, s.model].join(' ')) }));
      const info = h('small', { role: 'status' }, tr('Choose a conversation · draft only', '대화 선택 · 초안만 추가'));
      quickList(document.getElementById('quick'), {
        label: tr('Choose draft destination', '초안을 추가할 대화 선택'), placeholder: tr('Name, model or ID…', '이름, 모델 또는 ID…'), emptyText: tr('No results', '검색 결과 없음'),
        tools: () => h('div.jump-filters', null, info),
        search: query => choices.filter(c => c.key.includes(query)).slice(0, 40),
        render: ({ s }) => h('span', null, h('b', null, s.name || s.id), h('small', null, `PID ${s.pid} · ${s.model || s.id}`)),
        valid({ s }) { if (valid(s)) return true; info.textContent = changed; return false; },
        open: ({ s }) => go(s),
      });
    } else opening.ask(project(body.project_id), go, h("p", null, tr("These words then stand in its box, for you to send: ", "입력창에 다음 내용을 넣습니다. 직접 전송하세요: "), h("code", null, words)));
  }

  /// Buttons for what Pi can be asked about a run that ended.
  function later(run) {
    if (live(run) || !asks()) return null;
    const [on, there] = run.remote ? [` on ${run.remote.machine}`, `${run.remote.machine}에서 한 `] : ["", ""];
    // Its work may be done, or go on: a second one could meet it.
    const lost = run.action === "remote" && run.status === "interrupted";
    const first = (b) => { if (!run.patch) b.className = "main"; return b; };
    return [
      ["ask", "delegate"].includes(run.action) && button("Follow up in Pi", () => ask(tr(`Follow up on run ${id}: `, `실행 ${id}에 이어서: `)), opening.busy),
      lost && button("Ask Pi what became of it", () => ask(tr(`Run ${id}${on} ended without a known result. Find out what became of it, and do not start it again before that is known.`, `${there}실행 ${id}의 결과를 알 수 없어. 어떻게 됐는지 확인하고, 그 전에는 다시 시작하지 마.`)), opening.busy),
      FAILED.includes(run.status) && !lost && first(button("Ask Pi to try again", () => ask(tr(`Run ${id}${on} failed (${words(run.error?.kind ?? run.status)}). ${run.patch ? "Inspect the partial patch and the failure first. Check what can be reused before retrying; do not apply or discard the patch without confirmation." : "Look at why and try it again."}`,
        `${there}실행(${id})이 실패했어(${words(run.error?.kind ?? run.status)}). ${run.patch ? "먼저 일부만 남은 패치와 실패 이유를 살펴봐. 다시 시도하기 전에 재사용할 수 있는 것을 확인하고, 내 확인 없이 패치를 적용하거나 버리지 마." : "이유를 확인하고 다시 시도해 줘."}`)), opening.busy)),
    ].filter(Boolean);
  }

  // A report can be 256 KB. While its text is the same, the one in the page is left alone.
  let said = {}, standing;
  function still(text) {
    const { lang } = document.documentElement;
    if (text !== said.text || lang !== said.lang) said = { text, lang, n: ++reports };
    const key = `report ${said.n}`;
    const el = standing === key ? h("div.report") : markdown(text);
    Object.assign(el.dataset, { slot: "report", key });
    return el;
  }

  /// What a running worker was told is on its record, under the id of the message.
  const heard = (run) => (run.instructions ?? []).map((i) => ({ id: i.key, state: i.delivery }));
  async function told() {
    const n = worker.begin();
    const got = await get(path).catch(() => null);
    worker.learn(n, got && heard(got.run));
    refresh(path);
    draw();
  }
  /// A message in the conversation waits for the worker where Pi does: this one does not.
  function instruct(run) {
    const can = reads() === false && run.status === "running" && !command(run) && !DEAF.includes(run.provider) && open()?.some((s) => s.id === run.session);
    worker.learn(0, heard(run));
    return h("div", { "data-key": "worker" },
      worker.messages({ off: !can }),
      can ? worker.render({ label: tr("Instruction for the worker", "워커에게 보낼 지시"), hint: tr("Tell the worker something", "워커에게 지시"), name: tr("Tell it", "보내기") })
        : worker.text() && reads() === false && note("quiet", tr("Not sent to the worker: ", "워커에게 보내지 않음: "), h("span.words", null, worker.text())));
  }

  function changes(run) {
    if (!run.patch) return empty(live(run) && run.mode === "write" ? tr("No changes yet: they are collected when the run ends.", "아직 변경이 없습니다. 실행이 끝나면 모읍니다.")
      : run.mode === "write" && !command(run) ? tr("This run changed nothing that a patch could hold.", "패치로 담을 변경이 없습니다.")
      : command(run) ? tr("A command works in place: its changes are not recorded with it.", "명령은 작업 폴더에서 바로 실행되어 변경을 따로 기록하지 않습니다.") : tr("This run was read-only: it has no changes.", "읽기 전용 실행이라 변경이 없습니다."));
    const waits = { "patch not decided": tr("This patch waits for your decision.", "이 패치는 결정을 기다립니다."), "partly applied": tr("Part of this patch is in your files. The rest waits for your decision.", "패치 일부가 적용되었습니다. 나머지는 결정을 기다립니다.") }[decision(run)];
    const got = use(`${path}/patch`);
    const mine = undecided(run) && !run.of && reads() === false;
    return [
      waits && note("warn", waits, reads() && [tr(" Decide in Pi with /oms, or log in with a code from ", " Pi에서 /oms로 결정하거나 다음 명령의 코드로 로그인하세요: "), h("code", null, "oms web link --control"), "."]),
      reads() === false && actions.patch(run, patch, body.project_id),
      undecided(run) && !run.of && !asks() && empty(tr("To have it changed, tell Pi: ", "수정하려면 Pi에 입력하세요: "), h("code", null, `revise ${id}: \u2026`)),
      part(got, () => h("div", { "data-slot": "patch", class: mine ? `choosing ${asks() ? "revising" : ""}` : "" })),
    ];
  }

  return {
    /// The output of a run that is at work, and to the end of it: only that can grow.
    watches() {
      watched ||= Boolean(body) && live(body.run);
      return watched ? `run=${encodeURIComponent(id)}` : "";
    },
    /// Another part of the same run: what was read of it stays.
    tab(name, y) {
      asked = name;
      if (here) return;
      const mine = position = { y };
      // Who moves while the data is on its way is not pulled back.
      if (y != null) for (const kind of MOVES) addEventListener(kind, () => { mine.moved = true; }, { once: true, capture: true, passive: true });
    },
    placed() { if (output?.loaded && output.atEnd && tab() === "output") output.bottom(); },
    title: () => (body ? `${words(body.run.action)} ${id}` : id),
    up: () => (body?.project_id ? to.project(body.project_id) : "#/"),
    render() {
      const r = use(path);
      body = r.data;
      if (unheard(r) || gone) return [title(tr("Run ", "실행 "), h("code", null, id)),
        note("warn", tr("OMS keeps no record of this run: it was removed, or never was here.", "이 실행의 기록이 없습니다. 삭제됐거나 여기에 없던 실행입니다.")), h("a", { href: "#/" }, tr("Go to the overview", "개요로 이동"))];
      return part(r, () => {
        const { run } = body;
        const now = tab();
        const heading = run.name || first(run.task);
        const more = later(run);
        return h("div.one", null,
          h("header", null,
            title([heading || words(run.action)], live(run) && body.phase ? state(body.phase) : outcome(run), !live(run) && decision(run) && h("span.tag", { class: run.applied_at || run.verdict ? "" : "warn" }, decided(run))),
            !command(run) && agentModel(run),
            // The heading can be cut short.
            (run.task?.trim() !== heading || heading.length > 120) && h("p.task", null, run.task || tr("no task text", "작업 설명 없음")),
            run.error && note("bad", h("b", null, kindWord(run.error.kind)), ": ", failWhy(run.error.message),
              run.error.resets_at ? tr(` · Resets ${age(run.error.resets_at)}.`, ` · 초기화 시각: ${age(run.error.resets_at)}.`) : ""),
            run.acceptance && h('p.task', null, tr('Acceptance criteria: ', '완료 조건: '), run.acceptance),
            run.submission && (run.submission === 'reviewable'
              ? note('quiet', tr('Patch ready for review. Check the diff against the criteria.', '패치 검토 가능. 변경 사항이 완료 조건에 맞는지 확인하세요.'))
              : note('warn', tr('Not complete: ', '미완료: '), lacks(run))),
            checkFailed(run) && [note("bad", h("code", null, run.verified.command), exit(run.verified.exit_code)), printed(run.verified)],
            run.status === "orphaned" && note("warn", tr("The process that owned this run is gone. The next OMS that starts settles it; its worker may still run.", "담당 프로세스가 사라졌습니다. 다음에 시작하는 OMS가 정리합니다. 워커는 아직 실행 중일 수 있습니다.")),
            live(run) && run.activity && h("p.note", null, h("b", null, tr("Now: ", "지금: ")), doingNow(run.activity)),
            reads() === false && actions.head(run, now, more),
            body.project_id && run.session === `web-direct-${body.project_id}` && run.status === 'succeeded' && reads() === false && use('/overview').data?.terminal &&
              button(tr('Continue task…', '작업 이어가기…'), () => direct(body.project_id, run, project(body.project_id)?.name)),
            more && opening.told({}, "open"), instruct(run)),
          h("aside", { class: unfolded ? "unfolded" : "" },
            h("button.unfold", { type: "button", "aria-expanded": String(unfolded), onclick: () => { unfolded = !unfolded; draw(); } }, tr("Facts", "상세 정보"),
              h("span.quiet", null, took(run))),
            about(run, body.project_id, project(body.project_id)?.name)),
          h("div.main", null,
            h("nav.tabs", { "aria-label": tr("Parts of this run", "실행 내용") }, TABS.filter(([name]) => name !== "files" || run.action === "remote").map(([name, text, korean]) =>
              h("a", { href: to.run(id, name), "aria-current": name === now ? "page" : null }, tr(text, korean)))),
            h("div.tab", { "data-key": now },
              now === "report" ? report(body, still) : now === "activity" ? activity.render(run.seq)
                : now === "files" ? files.render() : now === "output" ? [h("div.tools", { "data-slot": "tools" }), h("div", { "data-slot": "output" })] : changes(run))));
      });
    },
    /// What keeps its own nodes is put in after the draw.
    drawn(main) {
      standing = main.querySelector('[data-slot="report"]')?.dataset.key;
      activity.drawn(main);
      files.drawn(main);
      worker.drawn(main);
      const root = body && ["activity", "output"].includes(tab())
        ? (main.matches?.(".console-body") ? main : main.ownerDocument?.defaultView) : null;
      if (scrolling !== root) {
        scrolling?.removeEventListener("scroll", scrolled);
        scrolling = root;
        if (root) {
          lastTop = root === window ? scrollY : root.scrollTop;
          root.addEventListener("scroll", scrolled, { passive: true });
        }
      }
      const place = main.querySelector('[data-slot="output"]');
      if (place) {
        if (!output) {
          output = new Output(id, draw);
          sought = true;
          output.end();
        }
        if (output.el.parentNode !== place) place.replaceChildren(output.el);
        if (sought && output.loaded) {
          sought = false;
          if (position?.y == null) output.bottom();
        }
        tools(main.querySelector('[data-slot="tools"]'));
      }
      const slot = main.querySelector('[data-slot="patch"]');
      const nav = main.querySelector('.one nav.tabs');
      if (nav !== tabs) {
        tabSize?.disconnect();
        tabs = nav;
        if (tabs) {
          measureTabs();
          tabSize = new ResizeObserver(measureTabs);
          tabSize.observe(tabs);
        }
      } else if (tabs && tabHeight) {
        // morph removes inline properties from the run body on each refresh.
        tabs.parentElement.style.setProperty('--tabs-height', tabHeight);
      }
      const got = slot && use(`${path}/patch`).data;
      if (got) {
        // Drawn again only when it is another patch, or folds and place would be lost.
        if (patch?.got.text !== got.text || patch.got.tree !== got.tree) {
          const chosen = new Set();
          // What is still not shown of it changes as the user reads on.
          const mine = { ...got };
          const more = (offset) => get(`${path}/patch?offset=${offset}`);
          patch = { got: mine, chosen, el: diff(mine, more, draw, chosen, revise), unpick: () => { patch = null; draw(); } };
          draw(); // what can be done with it is known now
        }
        if (patch.el.parentNode !== slot) slot.replaceChildren(patch.el);
      }
      // A deep link may arrive before the run or its output. Place it once, not on live redraws.
      if (position && body) {
        if (position.y != null) {
          if (place && !output.loaded && !output.error) return;
          const coming = tab() === "changes" && body.run.patch && use(`${path}/patch`);
          if (coming && !coming.data && !coming.error) return;
          if (!position.moved) scrollTo(0, position.y);
        } else {
          const content = main.querySelector(".one .main");
          if (!asked) scrollTo(0, 0);
          else if (content && (content.getBoundingClientRect().top < 0 || matchMedia("(max-height: 480px)").matches))
            content.scrollIntoView({ block: "start" });
          this.placed();
        }
        position = null;
      }
    },
    event(name, e) {
      if (e.id !== id) return;
      if (name === "gone") gone = true;
      else output?.poke(name === "output" ? e.end : undefined);
    },
    reset() { output?.again(); },
    close() { gone = true; tabSize?.disconnect(); scrolling?.removeEventListener("scroll", scrolled); output?.close(); actions.close(); opening.close(); },
  };

  /// The place of the file and the numbers of its lines, no name: a worker chose that, and it would
  /// become a word of the user.
  function revise(file, span) {
    const { tree } = patch.got;
    ask(tr(`Revise file ${file} of the patch of run ${id}${tree ? `, tree ${tree}` : ""}, @@ ${span} @@: `, `실행 ${id} 패치의 파일 ${file}${tree ? `, tree ${tree}` : ""}, @@ ${span} @@ 수정: `));
  }

  function findOutput(o) {
    const pages = o.snapshot().reverse();
    for (const page of pages) page.key = searchText(page.rows.join('\n'));
    const info = h('small', { role: 'status' }, tr('Loaded output only · up to 40 newest matches', '불러온 출력만 · 최근 일치 항목 최대 40개'));
    quickList(document.getElementById('quick'), {
      label: tr('Find in output', '출력 검색'), placeholder: tr('Search loaded output…', '불러온 출력 검색…'),
      emptyText: tr('No matching lines', '일치하는 줄 없음'), tools: () => h('div.jump-filters', null, info),
      search(query) {
        const hits = [];
        if (!query) return hits;
        for (const { chunk, rows, key } of pages) {
          if (!key.includes(query)) continue;
          for (let i = rows.length - 1; i >= 0; i--) {
            const line = rows[i], at = searchText(line).indexOf(query);
            if (at < 0) continue;
            hits.push({ chunk, i, line, at });
            if (hits.length === 40) return hits;
          }
        }
        return hits;
      },
      render: ({ line, at }, query) => h('span.file-hit', null, excerpt(line, at, query.length)),
      valid({ chunk, i, line }) {
        if (!gone && o === output && chunk.el.getClientRects().length && getComputedStyle(chunk.el).visibility === 'visible' && chunk.rows[i] === line) return true;
        info.textContent = tr('Output changed. Reopen search.', '출력이 변경되었습니다. 검색을 다시 여세요.');
        return false;
      },
      open: ({ chunk, i, line, at }, query) => o.reveal(chunk, i, matchRange(line, at, query.length)),
    });
  }

  function tools(place) {
    const o = output;
    const first = o.pages[0];
    const button = (text, off, act, tag = 'button') => h(tag, { type: 'button', disabled: off || o.busy, onclick: act }, text);
    const end = o.atEnd && !o.told, whole = o.atStart && end;
    const running = body?.run && live(body.run);
    const say = o.error ? note("bad", tr("Could not load the output: ", "출력을 불러오지 못했습니다: "), o.error.message, ".")
      : !o.loaded ? h("p.note.quiet", null, tr("Loading\u2026", "불러오는 중\u2026"))
      : !first && body?.run.action === "remote" ? empty(tr("What a run on another machine printed is fetched with its ", "다른 머신의 출력은 함께 가져온 "), h("a", { href: to.run(id, "files") }, tr("files", "파일")), tr(".", "에 있습니다."))
      : !first ? empty(running ? tr("No output yet.", "아직 출력이 없습니다.") : tr("This run has no output.", "이 실행은 출력이 없습니다."))
      : (!whole || running) && h("p.quiet.num", null, tr(`Bytes ${count(first.start)} to ${count(o.pages.at(-1).next)}`, `${count(first.start)}~${count(o.pages.at(-1).next)}바이트`), end ? tr(", the end", ", 끝") : "",
        end && running ? (stream.state === "open" ? tr("; new output appears here", ", 새 출력은 여기에 표시됩니다") : tr("; asked for once a minute", ", 1분마다 확인합니다")) : "", ".");
    const top = [
      first && !(o.atStart && o.atEnd) && button(tr("Start", "처음"), false, () => o.start().then(() => place.scrollIntoView({ block: "nearest" }))),
      first && !(o.atStart && o.atEnd) && button(tr("End", "끝"), false, () => (o.atEnd ? o.poke() : o.end()).then(() => o.bottom())),
      first && button(tr('Find in output', '출력 검색'), false, () => findOutput(o), 'button.find-output'),
      o.error && button(tr("Try again", "다시 시도"), false, () => o.again()), say,
      first && o.cut && note("warn", tr("The middle of this output was not kept. Start shows what came before it.", "출력의 중간은 보관되지 않았습니다. 처음을 누르면 그 앞부분을 볼 수 있습니다.")),
      first && !o.cut && !o.atStart && button(tr("Show earlier", "이전 내용 보기"), false, () => o.earlier()),
    ];
    // The place itself is a slot, which the page leaves alone: its content is brought up to date here.
    const inner = place.firstElementChild || place.appendChild(h("div.tools"));
    morph(inner, h("div.tools", null, top));
    const foot = o.loaded && !o.atEnd && first ? (o.error ? "" : tr("Loading more\u2026", "더 불러오는 중\u2026")) : "";
    if (o.foot.textContent !== foot) o.foot.textContent = foot;
  }
}
