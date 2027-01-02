// What the page of a project shows besides its runs, and the page of one of its changes.
import { count, h, icon, known, some, stamp, when } from "./dom.js";
import { act, get, refresh, use } from "./api.js";
import { ask, button } from "./act.js";
import { diff } from "./diff.js";
import { empty, facts, fold, goalTime, mark, note, part, reads, sameSession, section, state, tell, title, to, unheard } from "./parts.js";
import { searchText, tr } from "./desk.js";

const at = (id, what) => `/projects/${encodeURIComponent(id)}/${what}`;

/// Where the files of a project stand in Git, read when the page is opened and each minute.
export function checkout(p) {
  if (p.presence !== "here" || p.replaced) return null;
  return part(use(at(p.id, "checkout")), ({ checkout: c, bare }) => {
    if (!c) return tr("unknown");
    if (bare) return tr("no files of its own: a bare Git repository", "파일이 없는 bare Git 저장소");
    if (!c.name) return tr("no Git repository", "Git 저장소 아님");
    const all = [[c.changed, "changed", "변경"], [c.staged, "of them staged", "그중 스테이징"], [c.conflicts, "of them in conflict", "그중 충돌"], [c.untracked, "untracked", "추적 안 함"]].filter(([n]) => n);
    return [c.branch ? h("b", null, c.branch) : tr("no branch", "브랜치 없음"), c.commit ? [tr(" at ", " · "), h("code", null, c.commit)] : tr(", no commit yet", " · 커밋 없음"),
      c.ahead + c.behind > 0 && tr(`, ${count(c.ahead)} ahead of and ${count(c.behind)} behind its upstream as last fetched`, ` · 마지막으로 가져온 업스트림보다 ${count(c.ahead)}개 앞, ${count(c.behind)}개 뒤`),
      h("div.quiet", null, all.length ? `${all.map(([n, what, ko]) => tr(`${count(n)} ${what}`, `${ko} ${count(n)}개`)).join(", ")}${c.changed && c.added === null ? tr(" (lines not counted)", " (줄 수 미집계)") : c.added + c.deleted ? ` (+${count(c.added)} \u2212${count(c.deleted)})` : ""}` : tr("nothing changed", "변경 없음"))];
  });
}

/// A criterion that the model only says is done is not one that a run has shown.
const criterion = (c) => h("li", null,
  c.verified ? mark('disc', tr('verified', '검증됨')) : c.done ? mark('query', tr('said, not verified', '완료 보고 · 미검증')) : mark('ring', tr('open', '미완료')), ' ', c.text,
  c.done && !c.verified && c.why && h('span.quiet', null, ` (${tr(c.why)})`),
  c.run && [" ", h("a", { href: to.run(c.run) }, h("code", null, c.run))]);

/// A long text, of which a press shows what follows its beginning.
const BEGIN = 96;
function begun(text) {
  if (!text || text.length < 2 * BEGIN) return text;
  const at = text.lastIndexOf(" ", BEGIN) + 1 || BEGIN;
  return h("details.goal-note", null, h("summary", null, text.slice(0, at), h('span', null, '…')), text.slice(at));
}

function goal(g, root) {
  const all = g.criteria.length, last = g.last;
  const verified = g.criteria.filter(c => c.verified).length;
  const done = g.criteria.filter(c => c.done).length;
  const pending = g.criteria.filter(c => c.done && !c.verified).length;
  const waits = g.state === 'paused', timing = goalTime(g);
  const turns = `${count(g.turns)}/${count(g.max_turns)}`;
  const details = [
    [tr('Met by', '달성 조건'), g.check ? h('code', null, g.check) : g.ci ? tr('passed CI of the commit', '커밋 CI 통과') : tr('its criteria', '기준 충족')],
    [tr('Criteria', '검증 기준'), all > 0 && tr(`${done} of ${all} done, ${verified} verified`, `전체 ${all}개 · 완료 ${done}개 · 검증 ${verified}개`)],
    [tr('Turns', '사용한 턴'), tr(`${count(g.turns)} of ${count(g.max_turns)}`, turns)],
    [tr('Last check', '마지막 검사'), last ? [last.passed ? mark('disc', tr('passed', '통과')) : mark('cross', tr('not passed', '실패')), ' ', when(last.at),
      last.said && h('div.quiet', null, last.said), last.run && h('a', { href: to.run(last.run) }, h('code', null, last.run))] : tr('none yet', '검사 전')],
    [tr('Timing', '시간 제한'), timing.detail || null],
    [tr('Set', '시작'), when(g.started_at)],
    [tr('Last change', '최근 변경'), when(g.touched_at)],
    [tr('Directory', '작업 폴더'), g.directory !== root && h('code', null, known(g.directory))],
  ];
  return h('details.goal.goal-fold', { 'data-key': g.id, class: waits ? 'paused' : null },
    h('summary', null, h('span.goal-overview', null,
      h('span.task', null, state(g.state), ' ', h('b', null, g.objective)),
      g.reason && h('span.goal-reason', null, g.reason),
      h('span.goal-stats', null,
        all ? h('span.goal-count', null, h('progress', { value: verified, max: all, 'aria-hidden': 'true' }), tr(`${verified}/${all} verified`, `검증 ${verified}/${all}`)) : tr(`Turns ${turns}`, `턴 ${turns}`),
        pending > 0 && h('span.warn', null, tr(`${pending} unverified`, `미검증 ${pending}`)),
        timing.short && h('span', { class: timing.expired ? 'warn' : null }, timing.short),
        last && !last.passed && mark('cross', tr('Last check failed', '최근 검사 실패')))), icon('down')),
    waits && !timing.expired && !g.until && note('quiet', tr('Resume or end it in Pi with /oms.', 'Pi에서 /oms로 재개하거나 종료하세요.')),
    facts(details, 'goal-details'),
    (g.progress || g.stop_when) && facts([[tr('Stops when', '중단 조건'), g.stop_when], [tr('Progress', '진행 메모'), begun(g.progress)]]),
    all > 0 && h('ul.plain', null, g.criteria.map(criterion)));
}

/// The goals of a project, those that go on or wait first. They are only shown: Pi has the rest.
export function goals(id, root, compact = false) {
  const r = use(at(id, "goals"));
  if (!r.error && !r.data?.total) return compact && !r.data ? part(r) : null;
  return section("Goals", null, part(r, (d) => {
    const open = d.goals.filter((g) => g.state === "active" || g.state === "paused");
    const over = d.goals.filter((g) => !open.includes(g));
    return [
      open.length ? open.map((g) => goal(g, root)) : empty(tr('None goes on now.', '진행 중인 목표가 없습니다.')),
      over.length > 0 && h('details.ended-goals', { 'data-key': 'ended' }, h('summary', null, tr(`${some(over.length, 'goal')} that ended`, `종료된 목표 ${count(over.length)}개`)), over.map((g) => goal(g, root))),
      d.total > d.goals.length && empty(tr(`The last ${count(d.goals.length)} of ${count(d.total)}.`, `전체 ${count(d.total)}개 중 최근 ${count(d.goals.length)}개`)),
    ];
  }));
}

const DID = { turn: ["a turn of Pi", "Pi의 작업"], undo: ["taken back", "되돌림"], apply: ["a patch put in", "패치 적용"] };
const did = (c) => (DID[c.kind] ? tr(...DID[c.kind]) : known(c.kind));
const what = (c) => c.label || tr("no words with it", "설명 없음");
const named = (c) => [c.files.join(", "), c.total > c.files.length && tr(` and ${count(c.total - c.files.length)} more`, ` 외 ${count(c.total - c.files.length)}개`)];
/// Of a change of its own, or of a run.
const source = (c) => c.of && (/^r/.test(c.of) ? h("a", { href: to.run(c.of) }, h("code", null, c.of)) : h("code", null, c.of));

const changed = (id, root) => (c) => h("li", { "data-key": c.id },
  c.gone !== false ? what(c) : h("a", { href: to.change(id, c.id) }, what(c)),
  h("div.quiet", null, did(c), c.of && [tr(" of ", " · "), source(c)], ", ", when(c.at), ", ", tr(some(c.total, "file"), `파일 ${count(c.total)}개`), c.total > 0 && [": ", named(c)],
    c.directory !== root && [tr(", in ", " · 폴더 "), h("code", null, known(c.directory))], c.gone ? tr(". Its text is gone", ". 내용이 남아 있지 않습니다") : c.gone === null && tr(". It cannot be read while the directory of the project is not there", ". 프로젝트 폴더가 없어 읽을 수 없습니다")));

// Keep the disclosure open across live updates and a trip to the detail page.
export function journal(key, glyph, label, amount, recent, hint, tools, ...children) {
  return h("div.journal", { "data-key": key }, fold(key, false, [icon(glyph), h("b", null, label), h("span.journal-count", null, amount),
    h("span.journal-recent", null, recent), hint], tools, h("div.journal-body", null, children)));
}

// Keep the query in the visit, not the URL or browser storage.
export function journalSearch(label, text, update) {
  const query = searchText(text.trim());
  const words = query.split(/\s+/);
  return {
    active: !!query,
    field: h('input', { type: 'search', 'aria-label': label, placeholder: label, value: text, maxlength: 256,
      oninput(e) { e.target.closest('.journal').querySelector('.journal-body').scrollTop = 0; update(e.target.value); } }),
    filter(rows, fields) {
      if (!query) return rows;
      const exact = rows.find(r => searchText(r.id) === query);
      if (exact) return [exact];
      return rows.filter(row => {
        const value = searchText([row.id, ...fields(row)].join(' '));
        return words.every(word => value.includes(word));
      });
    },
  };
}

const FEW = 5;
/// What turns and patches changed in the files.
export function changes(id, root, compact = false, search) {
  const r = use(at(id, "changes"));
  if (!r.error && !r.data?.total) return compact && !r.data ? part(r) : null;
  return part(r, ({ changes: all, total }) => {
    const list = (some) => h("ul.plain.changes", null, some.map(changed(id, root)));
    const shown = search ? search.filter(all, c => [c.label, c.kind, c.of, c.directory, ...(c.files ?? [])]) : all;
    const limit = search?.active ? shown.length : FEW;
    return journal(`changes ${id}`, "branch", tr("Changes", "변경 사항"), count(total), all.length ? what(all[0]) : "",
      all.length && h("span.age", null, when(all[0].at)),
      search && h('div.tools', null, search.field, h('small.quiet', { role: 'status' }, tr(`${count(shown.length)} of ${count(all.length)} loaded`, `불러온 ${count(all.length)}건 중 ${count(shown.length)}건`))),
      shown.length ? list(shown.slice(0, limit)) : empty(tr('No matching changes loaded.', '불러온 변경 사항 중 일치하는 항목이 없습니다.')),
      shown.length > limit && h("details", null, h("summary", null, tr(`${count(shown.length - FEW)} before`, `이전 변경 ${count(shown.length - FEW)}개`)), list(shown.slice(FEW))),
      total > all.length && empty(tr(`The last ${count(all.length)} of ${count(total)}.`, `전체 ${count(total)}개 중 최근 ${count(all.length)}개입니다.`)));
  });
}

export function change(id, name, draw, visitSession) {
  const path = at(id, `changes/${encodeURIComponent(name)}/patch`);
  let shown = null, checked; // Keep folds and loaded pages across identical refreshes.
  let busy = false, status, closed = false;
  async function undo(got, dry_run) {
    if (closed || busy || reads() !== false || shown?.got !== got) return;
    busy = true;
    status = note("quiet", dry_run ? tr("Checking for conflicts…", "충돌 확인 중…") : tr("Undoing…", "되돌리는 중…"));
    draw();
    try {
      const done = await act(at(id, "undo"), { change: name, tree: got.tree, before: got.before, dry_run });
      if (closed) return;
      if (shown?.got !== got) { busy = false; draw(); return; }
      if (dry_run && done.result === "fits") {
        status = null;
        ask(tr("Undo this change?", "이 변경을 되돌릴까요?"), [h("p", null, tr("Reverse the reviewed diff in ", ""), h("code", null, done.directory), tr(". No commit will be made. OMS records a new checkpoint.", " 폴더에서, 검토한 변경을 되돌립니다. 커밋은 만들지 않으며 OMS가 새 체크포인트를 기록합니다.")),
          h("p", null, got.files.map((f) => f.path).join(", "))], tr("Undo change", "변경 되돌리기"), () => undo(got, false));
      } else if (done.result === "already") status = note("quiet", tr("The change is already absent.", "이미 되돌려진 변경입니다."));
      else if (done.result === "undone") {
        status = note("good", tr("Change undone. See project changes for the reverse checkpoint.", "변경을 되돌렸습니다. 되돌린 내용을 기록한 새 체크포인트는 프로젝트의 변경 사항에서 확인하세요."));
        refresh(at(id, "changes"));
      } else status = note("warn", tr("Undo not confirmed. Check the files.", "되돌리기를 확인하지 못했습니다. 파일을 확인하세요."));
    } catch (e) { status = note("warn", e.message, dry_run ? "" : tr(" Check the files before retrying.", " 다시 시도하기 전에 파일을 확인하세요.")); }
    busy = false;
    if (!closed) draw();
  }
  // The session recorded the checkpoint, not necessarily every edit or the current branch.
  function recording(c) {
    if (c.kind !== 'turn' || !c.session) return null;
    const all = use('/sessions'), rows = all.data?.sessions;
    const s = rows?.find(row => row.id === c.session);
    if (all.error || s?.project_id !== id || !sameSession(s, rows)) return null;
    return h('a.recording', { href: to.session(s.id), onclick(e) {
      if (e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
      e.preventDefault();
      if (closed || all.error || !sameSession(s, all.data?.sessions)) return tell(tr('Session changed. Check the project.', '세션이 바뀌었습니다. 프로젝트에서 확인하세요.'));
      visitSession(s.id);
    } }, s.name || `PID ${s.pid}`);
  }
  return {
    returnRow: from => from.startsWith('#/session/') ? document.querySelector('#main .recording') : null,
    close() { closed = true; },
    title: () => (shown ? what(shown.got.change) : tr("Change")),
    up: () => to.project(id),
    render() {
      const r = use(path);
      if (unheard(r)) return [title("Change"), note("warn", tr("OMS keeps no such change of this project any more.", "이 프로젝트의 해당 변경 기록이 더는 없습니다.")), h("a", { href: to.project(id) }, tr("Go to the project", "프로젝트로"))];
      if (r.data && checked !== r.data) {
        if (shown && JSON.stringify(shown.got) !== JSON.stringify(r.data)) {
          shown = null;
          status = note("warn", tr("Change updated. Review the new diff before undoing.", "변경 내용이 갱신됐습니다. 되돌리기 전에 새 차이를 확인하세요."));
        }
        checked = r.data;
      }
      return [title(r.data ? what(r.data.change) : "Change"), part(r, ({ change: c }) => [
        note("quiet", tr("What was changed then; the files can be different now.", "당시 바뀐 내용입니다. 지금 파일은 다를 수 있습니다."), !r.data.before && tr(" To take it back, ask Pi.", " 되돌리려면 Pi에 요청하세요.")),
        facts([
          [tr('Recording session', '기록한 세션'), recording(c)],
          ["Came of", [did(c), c.of && [tr(" of ", " · "), source(c)]], "출처"],
          ["When", when(c.at), "시각"],
          ["Kept until", c.kept_until && stamp(c.kept_until), "보관 기한"],
          ["Not in it", c.left_out.length > 0 && h("ul.plain", null, c.left_out.map((f) => h("li", null, h("code", null, f)))), "제외된 파일"],
        ], "wide"),
        r.data.redacted && note("quiet", tr("Keys that OMS recognizes are left out here.", "OMS가 알아본 키는 여기서 뺐습니다.")),
        reads() === false && (r.data.before ? [h("div.tools", null, button("Check undo…", () => undo(shown?.got, true), busy)), status] : note("quiet", tr("Browser undo needs a complete text diff in the main worktree. Review other changes in Pi.", "브라우저에서 되돌리려면 기본 작업 폴더의 전체 텍스트 diff가 필요합니다. 다른 변경은 Pi에서 검토하세요."))),
        h("div", { "data-slot": "patch" }),
      ])];
    },
    drawn(main) {
      const slot = main.querySelector('[data-slot="patch"]');
      const got = slot && use(path).data;
      if (!got) return;
      shown ??= { got, el: diff({ ...got }, (offset) => get(`${path}?offset=${offset}`), draw) };
      if (shown.el.parentNode !== slot) slot.replaceChildren(shown.el);
    },
  };
}
