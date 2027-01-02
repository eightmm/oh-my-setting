// What a login that may act can do, mostly to a run. Each action is asked for in a dialog, sent once,
// and what came of it is said beside the buttons: whether it was done, the run itself shows.
import { count, h, known, some, stamp } from "./dom.js";
import { withheld } from "./diff.js";
import { keeps, tr } from "./desk.js";
import { act, get, refresh } from "./api.js";
import { command, limitName, live, note, slurmState, to } from "./parts.js";

/// The server takes no more names at once.
const MOST = 200;
const NAMED = 10;

/// One that is off keeps the focus, for when it is on again.
export const button = (text, onclick, off) => h("button", { type: "button", "aria-disabled": off ? "true" : null, onclick: off ? null : onclick }, typeof text === "string" ? tr(text) : text);
const box = () => document.getElementById("ask");

/// Asks before something is done; Enter and Escape are both no.
export function ask(title, body, yes, go) {
  const back = () => box().close();
  box().replaceChildren(h("h2", { id: "ask-title" }, title), ...body, h("div.tools", null,
    h("button", { type: "button", autofocus: true, onclick: back }, tr("Go back")),
    h("button.main", { type: "button", onclick: () => { back(); go(); } }, tr(yes))));
  box().showModal();
}

// A separate dialog leaves both a direct task and a chat draft mounted underneath.
export function modelLabel(id, version) {
  return version && id && !id.includes(version) ? `${id} ${version}` : id;
}

export function cliModel(path, account, write, changed, valid) {
  const automatic = tr('Auto model', '자동 모델'), level = tr('Effort', '추론 강도');
  let id = '', effort = '', picker;
  const trigger = button(automatic, open);
  trigger.className = 'cli-model';
  trigger.setAttribute('aria-haspopup', 'dialog');
  function set(model = '', value = '', version = '') {
    id = model; effort = value;
    trigger.title = trigger.textContent = [modelLabel(id, version) || automatic, effort].filter(Boolean).join(' · ');
    trigger.setAttribute('aria-label', `${tr('Model', '모델')}: ${trigger.title}`);
  }
  set();
  async function open(query = '', requested = '') {
    const provider = account();
    if (!provider || !valid() || trigger.disabled || picker?.open) return;
    const search = h('input', { type:'text', maxlength:160, placeholder:tr('Search or enter a model ID', '모델 검색 또는 ID 입력'), autocomplete:'off' });
    const list = h('div.cli-model-list'), levels = h('div.cli-efforts', { role:'group', 'aria-label':level });
    const info = h('small.quiet', { role:'status' }, tr('Checking available models…', '사용 가능한 모델 확인 중…'));
    const warning = h('small.warn', {hidden:true}, tr('Ultracode · xhigh + automatic workflows. Allows multi-agent runs without further prompts and can use much more of your plan. Claude settings may disable workflows.', 'Ultracode · xhigh + 자동 워크플로. 추가 확인 없이 여러 에이전트를 실행할 수 있어 구독 한도를 더 빨리 소모합니다. Claude 설정에 따라 워크플로가 비활성화될 수 있습니다.'));
    const apply = button(tr('Select', '선택'), save); apply.classList.add('main');
    const dialog = picker = h('dialog.cli-picker', { 'aria-label':tr('Select model', '모델 선택') },
      h('strong', null, provider, ' · ', tr('Model', '모델')), search, info, list, levels, warning,
      h('div.tools', null, button(tr('Cancel', '취소'), () => dialog.close()), apply));
    dialog.onclose = () => dialog.remove();
    document.body.append(dialog); dialog.showModal(); search.focus();
    let catalog = [], options = [], index = 0, value = requested || effort;
    const here = () => dialog.open && valid() && provider === account() && !trigger.disabled;
    function save() {
      if (!here() || !options[index]) return;
      const row = options[index];
      set(row.id, value, row.version); dialog.close(); changed(id, effort, row.manual, row.version);
    }
    function choose(i, keep = false) {
      index = i;
      const row = options[i], choices = row?.efforts || [];
      if (!keep || (value && !choices.includes(value))) value = requested || (row?.id === id && choices.includes(effort) ? effort : '');
      warning.hidden = value !== 'ultracode';
      for (const [n, b] of [...list.children].entries()) b.setAttribute('aria-pressed', String(n === i));
      list.children[i]?.scrollIntoView({ block:'nearest' });
      levels.hidden = !choices.length;
      levels.replaceChildren(h('small.quiet', null, level), ...['', ...choices].map(e => {
        const b = button(e === 'ultracode' ? 'Ultracode' : e || tr('Auto', '자동'), () => { value = e; choose(index, true); levels.querySelector('[aria-pressed=true]')?.focus(); });
        b.setAttribute('aria-pressed', String(e === value)); return b;
      }));
      apply.disabled = !row;
    }
    function draw(preferred) {
      const q = search.value.trim();
      options = catalog.filter(m => modelLabel(m.id, m.version).toLowerCase().includes(q.toLowerCase()));
      if (!q && !requested) options.unshift({id:''});
      const literal = requested ? '' : q || id;
      if (literal && !options.some(m => m.id === literal || modelLabel(m.id, m.version).toLowerCase() === literal.toLowerCase())) options.push({id:literal, manual:true});
      list.replaceChildren(...options.map((m, i) => {
        const detail = [m.manual && tr('Manual ID · checked at preview', '직접 입력 · 미리보기에서 확인'), m.context && `${count(m.context)} CTX`].filter(Boolean).join(' · ');
        const b = button([h('span', null, modelLabel(m.id, m.version) || automatic), h('small.quiet', null, detail)], () => choose(i));
        b.dataset.model = m.id; return b;
      }));
      choose(Math.max(0, options.findIndex(m => m.id === preferred)), true);
    }
    search.oninput = () => { if (options.length || catalog.length) draw(search.value.trim()); };
    search.onkeydown = e => {
      if (e.isComposing || e.altKey || e.ctrlKey || e.metaKey) return;
      if (e.key === 'Enter') { e.preventDefault(); save(); }
      if (options.length && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
        e.preventDefault(); choose((index + (e.key === 'ArrowDown' ? 1 : -1) + options.length) % options.length);
      }
    };
    if (typeof query === 'string') search.value = query;
    apply.disabled = true;
    try {
      const result = await act(path, { action:'models', provider, write:write() });
      if (!here()) return;
      if (result.provider !== provider || !Array.isArray(result.models)) throw Error(tr('Unexpected model list', '모델 목록이 일치하지 않습니다.'));
      catalog = requested ? result.models.filter(m => m.efforts?.includes(requested)) : result.models;
      info.textContent = requested && !catalog.length ? tr('No available model reports support for this option.', '이 옵션을 지원하는 모델이 확인되지 않았습니다.') : catalog.length ? tr('↑ ↓ to move · Enter to select · Esc to close', '↑ ↓ 이동 · Enter 선택 · Esc 닫기') : tr('No available models reported.', '사용 가능한 모델이 보고되지 않았습니다.');
    } catch (e) { if (!here()) return; info.textContent = e.message; }
    draw(search.value.trim() || id);
  }
  return { trigger, open, set, close:() => picker?.close(), request:() => ({ model:id || undefined, effort:effort || undefined }) };
}

/// Explicitly addressed work. No Pi draft, automatic retry or automatic apply.
export function direct(project, run, name = project) {
  const path = `/projects/${encodeURIComponent(project)}/direct`;
  const dialog = box();
  const provider = h('select');
  const model = cliModel(path, () => provider.value, () => write.checked, () => task.focus(), () => here() && !fields.disabled);
  provider.onchange = () => { model.set(); model.trigger.disabled = !provider.value; };
  const task = h('textarea', { rows: 5 });
  const write = h('input', { type: 'checkbox', disabled: !!run });
  write.checked = run?.mode === 'write';
  const check = h('input', { placeholder: tr('optional check in the copy', '복사본에서 실행할 검사 (선택)') });
  const criteria = h('input', { placeholder: tr('optional; requires a check', '선택 사항 · 검사 필요'), maxlength: 4096 });
  const acceptance = run?.acceptance;
  // The server takes no other check with the same criteria, and names it in the preview.
  if (acceptance) {
    check.value = run.verified?.command ?? '';
    check.placeholder = tr('the first check, shown in the preview', '처음 검사 그대로 · 미리보기에 표시');
    check.readOnly = true;
  }
  const goal = tr('Acceptance criteria', '완료 조건');
  const label = (title, input) => h('p', null, h('label', null, title, ' ', input));
  const status = h('div', { role: 'status' });
  const preview = button(tr('Preview', '미리보기'), review);
  const cancel = button('Go back', () => { if (dialog.dispatchEvent(new Event('cancel', { cancelable: true }))) dialog.close(); });
  const actions = h('div.tools', null, cancel, preview);
  const fields = h('fieldset', { disabled: true }, label(tr('CLI account', 'CLI 계정'), provider), label(tr('Model', '모델'), model.trigger),
    label(tr('Task', '작업'), task), label(tr('Isolated patch', '격리 패치'), write), label(tr('Check', '검사'), check),
    label(goal, acceptance ? h('pre.lines', null, acceptance) : criteria));
  write.onchange = () => { criteria.disabled = check.disabled = !write.checked; };
  write.onchange();
  dialog.replaceChildren(h('h2', { id: 'ask-title' }, tr('Direct task', '직접 실행'), ' · ', name),
    note('quiet', tr('Subscription only, without a Pi turn. Patches are not applied automatically.', 'Pi 호출 없이 구독으로만 실행합니다. 패치는 자동 적용하지 않습니다.')),
    run ? note('warn', run.id, ' · ', run.provider, ' · ', write.checked
      ? tr('Continuing may replay the patch and check. Changing accounts shares the prior task, report and files, not the conversation.', '패치와 검사를 다시 실행할 수 있습니다. 계정 변경 시 대화 대신 이전 작업·보고·파일이 전달됩니다.')
      : tr('Continue on the original account.', '기존 계정에서 이어갑니다.')) : '', fields, status, actions);
  dialog.showModal();
  const here = () => dialog.open && dialog.contains(fields);
  let sending = false;
  keeps(dialog, () => here() && !sending && [task, check, criteria].some(f => !f.readOnly && f.value.trim()));
  const failed = e => status.replaceChildren(note('bad', e.message));
  preview.disabled = true;
  act(path, { action: 'logins' }).then(({ logins }) => {
    if (!here()) return;
    provider.append(h('option', { value: '' }, tr('Choose a CLI', 'CLI 선택')), ...logins.map(id => h('option', null, id)));
    if (run) provider.value = run.provider;
    provider.disabled = !!run && !write.checked;
    provider.onchange();
    fields.disabled = preview.disabled = false;
    task.focus();
  }).catch(failed);
  async function review() {
    if (!provider.value || !task.value.trim()) return status.replaceChildren(note('warn', tr('Choose an account and enter a task.', '계정을 선택하고 작업을 입력하세요.')));
    const required = write.checked && (acceptance || criteria.value.trim()) || undefined;
    if (required && !acceptance && !check.value.trim()) return status.replaceChildren(note('warn', tr('Enter the offline check for this patch.', '패치의 오프라인 검사 명령을 입력하세요.')));
    fields.disabled = preview.disabled = true;
    const edit = () => { fields.disabled = preview.disabled = false; actions.replaceChildren(cancel, preview); status.replaceChildren(); };
    // The focus goes to Edit, which brings Start into view: a held Enter must not start anything.
    const change = button(tr('Edit', '수정'), () => { edit(); task.focus(); });
    status.replaceChildren(tr('Checking…', '확인 중…'));
    try {
      const plan = await act(path, { action: 'preview', provider: provider.value, ...model.request(),
        task: task.value, write: write.checked, acceptance: required, verify: write.checked && !acceptance && check.value.trim() || undefined, previous: run?.id });
      if (!here()) return;
      const room = plan.room;
      status.replaceChildren(h('strong', null, [plan.provider, plan.model, plan.effort].filter(Boolean).join(' · ')),
        note('quiet', room ? [limitName(room.window), tr(`${room.remaining} left`, `${room.remaining} 남음`), stamp(room.at),
          room.kept && tr('last known', '이전 기록')].filter(Boolean).join(' · ') : tr('Remaining quota unknown', '남은 한도 미확인')),
        note('quiet', plan.reasons.join(' · ')), note(write.checked ? 'warn' : 'quiet',
          write.checked ? tr('Isolated patch', '격리 패치') : tr('Read only', '읽기 전용'),
          plan.verify ? ` · ${plan.verify}` : ''), h('pre.lines', null, task.value),
        required ? h('pre.lines', null, `${goal}: ${required}`) : '');
      const start = button(tr('Start task', '작업 시작'), async () => {
        sending = true;
        actions.replaceChildren();
        status.replaceChildren(tr('Starting…', '시작 중…'));
        const wait = e => { if (here()) e.preventDefault(); };
        dialog.addEventListener('cancel', wait);
        try {
          const result = await act(path, { action: 'start', ticket: plan.ticket });
          refresh('/overview');
          if (here()) { dialog.close(); location.hash = to.run(result.run); }
        } catch (e) {
          failed(e);
          status.append(note('warn', tr('Check runs before submitting again.', '다시 요청하기 전에 실행 목록을 확인하세요.')));
          actions.append(cancel, change);
          change.focus();
        } finally { sending = false; dialog.removeEventListener('cancel', wait); }
      });
      actions.replaceChildren(change, start);
      change.focus();
    } catch (e) { edit(); failed(e); preview.focus(); }
  }
}

function names(all) {
  const more = all.length - NAMED;
  return all.slice(0, NAMED).join(", ") + (more > 0 ? tr(` and ${count(more)} more`, ` 외 ${count(more)}개`) : "");
}

/// What a run with criteria still lacks.
export const lacks = ({ submission }) => ({
  blocked: tr('its worker met a blocker', '워커가 막힌 부분이 있습니다'),
  check_failed: tr('its check failed', '검사에 실패했습니다'),
  incomplete_patch: tr('the patch leaves out some changes', '패치에 빠진 변경이 있습니다'),
  no_patch: tr('there is no patch', '패치가 없습니다'),
  not_checked: tr('its check did not run', '검사가 실행되지 않았습니다'),
  unchanged: tr('the correction changed nothing', '수정에서 바뀐 것이 없습니다'),
  worker_failed: tr('its worker failed', '워커가 실패했습니다'),
})[submission] ?? submission;

/// What the user has to know of a patch before it goes into the files.
function patchStatus(run) {
  return [
    run.submission && !['reviewable', 'check_failed', 'not_checked'].includes(run.submission) && tr(`Not complete: ${lacks(run)}.`, `미완료: ${lacks(run)}.`),
    run.verified && !run.verified.passed && tr("Its check failed.", "검사에 실패했습니다."),
    run.verify_pending && tr("Its check did not run.", "검사가 실행되지 않았습니다."),
    !run.verified && !run.verify_pending && tr("No check was asked for.", "검사를 요청하지 않았습니다."),
    run.status !== "succeeded" && tr("The run did not succeed: this is a partial patch.", "작업이 성공하지 못했습니다. 일부 변경만 남은 패치입니다."),
  ].filter(Boolean).map(text => note("warn", text));
}

function warnings(run, got, look) {
  return patchStatus(run).concat([
    look.left_out?.length && tr(`Submodules are left out: ${names(look.left_out)}.`, `서브모듈은 제외됩니다: ${names(look.left_out)}.`),
    got.cut && tr(`${count(got.cut)} bytes of the patch are not shown on this page${got.next ? " yet" : ""}.`, `패치 중 ${count(got.cut)}바이트가 이 화면에 표시되지 않았습니다.`),
    withheld(got) && `${withheld(got)} ${tr(`It goes in as it is; oms result ${run.id} --patch prints it.`, `그대로 적용되며, oms result ${run.id} --patch 로 볼 수 있습니다.`)}`,
    got.redacted && tr("Keys in it are hidden on this page and will be written as they are.", "패치 안의 키는 화면에서만 숨기고 파일에는 그대로 씁니다."),
  ].filter(Boolean).map((text) => note("warn", text)));
}

function applied(done, project) {
  const change = project && done.change && to.change(project, done.change);
  if (done.result === "applied") return ["good", tr(`Applied ${some(done.total, "file")} in ${done.directory}. Nothing was committed. ${change ? "To take it out again, ask Pi or" : "To take it out again, ask Pi to undo it."}`, `${done.directory}에 파일 ${count(done.total)}개를 적용했습니다. 커밋하지 않았습니다. 되돌리려면 Pi에 ${change ? "요청하거나" : "요청하세요."}`), false, change];
  if (done.result === "already") return ["", tr("The files already are as this patch wants them; nothing was changed.", "파일이 이미 패치와 같아 바꾸지 않았습니다.")];
  return ["warn", tr(`Nothing was changed: these files have other changes in the same places: ${names(done.conflicts)}. Ask Pi to bring the patch up to date.`, `바꾸지 않았습니다. 같은 위치에 다른 변경이 있습니다: ${names(done.conflicts)}. Pi에 패치 갱신을 요청하세요.`)];
}

/// The buttons of one run, or of what else `path` names. `head` are those beside its title and `patch` those above its patch;
/// what came of one is said in the same place.
export class Actions {
  constructor(id, draw, path = `/runs/${encodeURIComponent(id)}`) {
    this.id = id;
    this.path = path;
    this.draw = draw;
    this.busy = null; // {at, text} from the click to the answer
    this.said = null; // {at, tone, text}, `waits` if it is true only until the run ends, and `change` for what undoes it
    this.closed = false;
  }

  /// `tell` makes of the answer what is said: its tone, its text, whether it still waits and the address of what undoes it.
  async send(at, name, meanwhile, verb, value, tell) {
    if (this.busy) return null;
    const say = (tone, text, waits, change) => { this.said = { at, tone, text, waits, change }; };
    this.busy = { at, text: meanwhile };
    this.said = null;
    this.draw();
    let done = null;
    const place = () => `${globalThis.location?.hash} ${globalThis.scrollY}`, from = place();
    try {
      done = await act(`${this.path}/${verb}`, value);
      const said = tell(done);
      if (said) say(...said);
    } catch (e) {
      if (!e.told) say("warn", tr("No answer came. The action may have been carried out: what this page shows now is what OMS has recorded.", "응답이 없습니다. 작업이 실행됐을 수 있습니다. 이 화면은 OMS에 기록된 상태입니다."));
      // Here even the server does not know.
      else if (e.status === 504) say("warn", `${e.message}.`);
      else say("bad", tr(`${name} did not succeed: ${e.message}.`, `${tr(name)} 실패: ${tr(e.message)}.`));
      if (!e.told || e.status === 504) this.said.uncertain = true;
    }
    this.busy = null;
    this.checkStatus();
    // It stands below its button, which can be the last of a phone's page. Who went on is left alone.
    if (this.said) setTimeout(() => {
      if (from === place()) document.querySelector?.(`[data-key="told ${at}"]`)?.scrollIntoView?.({ block: "nearest" });
    }, 60);
    return done;
  }

  checkStatus() {
    for (const path of [this.path, `${this.path}/patch`, "/overview", "/inbox"]) refresh(path);
    this.draw();
  }

  told(run, at) {
    const said = this.busy?.at === at ? { tone: "quiet", text: this.busy.text } : this.said?.at === at && (live(run) || !this.said.waits) ? this.said : null;
    return h("div", { role: "status", "data-key": `told ${at}` }, said && note(said.tone, said.text, said.uncertain && button("Check status", () => this.checkStatus()),
      said.change && [" ", h("a", { href: said.change }, tr("open this change", "이 변경을 여세요")), "."]));
  }

  /// `more` are buttons that stand first in the same row.
  head(run, tab, more) {
    let all = null;
    if (live(run)) all = run.action === "remote" ? this.stop(run) : this.cancel(run);
    else if (!command(run) && !run.patch && !run.verdict) all = this.judge("head", "result");
    // A patch is decided on where it is read.
    else if (undecided(run) && tab !== "changes") all = h("a", { href: to.run(run.id, "changes") }, tr("See its patch and decide", "패치를 보고 결정하기"));
    return [(all || more?.length > 0) && h("div.tools", null, more, all), this.told(run, "head")];
  }

  /// `shown` is the patch in the page once it was read: `got` as it came and the names chosen.
  patch(run, shown, project) {
    if (!undecided(run)) return this.told(run, "patch");
    const { got, chosen } = shown || {};
    const n = chosen?.size;
    const mine = got?.tree && !run.of;
    // All of them are asked for without names, however many.
    const files = got && n === got.files.length + (got.more_files || 0) ? null : [...(chosen || [])];
    const apply = (files) => () => this.apply(run, shown, files, project);
    return [
      h("div.tools", null,
        mine && h("button.main", { type: "button", "data-key": "apply", "aria-disabled": this.busy ? "true" : null, onclick: this.busy ? null : apply(null) }, tr("Apply\u2026", "적용\u2026")),
        mine && n > 0 && got.files.length > 1 && button(tr(`Apply ${count(n)} chosen\u2026`, `선택한 ${count(n)}개 적용\u2026`), apply(files), this.busy || files?.length > MOST),
        this.judge("patch", "patch", run, !run.of && (!got || got.tree))),
      mine && files?.length > MOST && note("quiet", tr(`At most ${MOST} files can be chosen, or all of them.`, `최대 ${MOST}개까지 고르거나 전체를 적용할 수 있습니다.`)),
      this.told(run, "patch"),
      run.of ? note("quiet", tr("A check wrote this: it is no change to apply.", "검사가 만든 변경이라 적용할 내용이 아닙니다."))
        : got && !got.tree ? note("warn", tr("This patch is from an older OMS that did not record what it contains. Apply it in Pi.", "내용 기록이 없는 이전 OMS의 패치입니다. Pi에서 적용하세요.")) : null,
    ];
  }

  cancel(run) {
    const go = () => this.send("head", tr("Cancel", "취소"), tr("Asking the run to stop\u2026", "실행 중지를 요청하는 중\u2026"), "cancel", {}, ({ result }) => ({
      requested: ["", tr("Cancel requested; waiting for the run to stop.", "취소를 요청했습니다. 실행이 멈추기를 기다립니다."), true],
      orphaned: ["", tr("Its worker was told to stop. The process that owned the run is gone, so it stays \"owner gone\" until Pi or an oms command next settles it.", "워커에 중지를 알렸습니다. 담당 프로세스가 없어 Pi나 oms 명령이 정리할 때까지 \"담당 프로세스 종료\"로 남습니다."), true],
      ended: ["", tr("It had already ended; nothing was cancelled.", "이미 끝난 실행이라 취소하지 않았습니다.")],
    })[result]);
    return button("Cancel\u2026", () => ask(tr("Cancel this run?", "이 실행을 취소할까요?"), [
      h("p", null, command(run) ? tr("What it has done so far stays.", "지금까지 한 작업은 남습니다.") : tr("What it has written so far is kept as a partial patch if it can be collected.", "지금까지 쓴 내용은 가능하면 부분 패치로 보관합니다.")),
      run.group && h("p", null, tr("It is part of ", "묶음 "), h("code", null, run.group), tr(", which may go on without it.", "의 일부이며 나머지는 계속될 수 있습니다.")),
    ].filter(Boolean), tr("Cancel the run", "이 실행 취소"), go), this.busy);
  }

  stop(run) {
    const machine = known(run.remote?.machine);
    const slurm = run.remote?.slurm;
    const go = () => this.send("head", tr("Stop", "중지"), tr(`Asking ${machine} to stop it\u2026 This can take up to 150 seconds.`, `${machine}에 중지를 요청하는 중\u2026 최대 150초 걸릴 수 있습니다.`), "stop", {}, ({ result, state }) => ({
      requested: ["", state ? tr(`${state[0].toUpperCase()}${state.slice(1)}.`, `${slurmState(state)}.`) : tr("Stop requested; it has not ended yet.", "중지를 요청했습니다. 아직 끝나지 않았습니다."), true],
      stopped: ["good", tr("It was stopped.", "중지했습니다.")],
      ended: ["", tr("It has ended by itself.", "스스로 끝났습니다.")],
    })[result]);
    return button(tr(`${slurm?.stopping ? "Stop again" : "Stop"} on ${machine}\u2026`, `${machine}에서 ${slurm?.stopping ? "다시 중지" : "중지"}\u2026`), () => ask(tr(`Stop this on ${machine}?`, `${machine}에서 중지할까요?`), [
      h("p", null, tr(`Stop ${this.id} on ${machine}? OMS connects to it now.`, `${machine}에서 ${this.id} 실행을 중지합니다. OMS가 지금 접속합니다.`)),
      slurm && h("p", null, slurm.job ? tr(`This cancels job ${slurm.job} there.`, `그 머신에서 작업 ${slurm.job}번을 취소합니다.`) : tr("This cancels its Slurm job there.", "그 머신의 Slurm 작업을 취소합니다.")),
    ].filter(Boolean), tr("Stop it", "중지"), go), this.busy);
  }

  judge(at, what, patch, applies) {
    const send = (name, verdict) => () => this.send(at, name, tr("Recording it\u2026", "기록하는 중\u2026"), "verdict", { verdict }, ({ result }) =>
      ["", result === "already" ? tr(`It was already ${verdict}.`, `이미 기록된 결정입니다: ${name}.`) : tr(`Recorded as ${verdict}. No file was changed.`, `결정 기록: ${name}. 파일은 바꾸지 않았습니다.`)]);
    return [
      button("Accept\u2026", () => ask(tr("Accept it as it is?", "이대로 승인할까요?"), [h("p", null, tr("This records your decision and applies nothing.", "결정만 기록합니다. 파일에는 적용하지 않습니다."),
        applies && tr(" After that only Pi can apply it. To put it into your files now, go back and choose Apply.", " 승인한 뒤에는 Pi에서만 적용할 수 있습니다. 지금 파일에 넣으려면 돌아가서 ‘적용’을 누르세요.")), ...(patch ? patchStatus(patch) : [])], tr("Accept", "승인"), send(tr("Accept", "승인"), "accepted")), this.busy),
      button("Reject\u2026", () => ask(tr(`Reject this ${what}?`, patch ? "이 패치를 거절할까요?" : "이 결과를 거절할까요?"), [h("p", null, tr("It stays readable, and nothing here is changed.", "내용은 계속 볼 수 있고 아무것도 바뀌지 않습니다."))], tr("Reject", "거절"), send(tr("Reject", "거절"), "rejected")), this.busy),
    ];
  }

  /// First what it would do, which changes nothing, and then the question.
  async apply(run, shown, files, project) {
    const { got } = shown;
    const value = { project, tree: got.tree, ...(files && { files }) };
    const look = await this.send("patch", tr("Apply", "적용"), tr("Looking at what it would change\u2026", "바뀔 내용을 확인하는 중\u2026"), "apply", { ...value, dry_run: true }, (done) => (done.result === "fits" ? null : applied(done)));
    if (look?.result !== "fits" || this.closed) return;
    const size = (f) => (f.added === null ? tr("binary", "바이너리") : [h("span.added", null, `+${count(f.added)}`), " ", h("span.deleted", null, `-${count(f.deleted)}`)]);
    ask(files ? tr("Apply the chosen files?", "선택한 파일을 적용할까요?") : tr("Apply this patch?", "이 패치를 적용할까요?"), [
      h("p", null, tr(`${some(look.total, "file")} in `, `파일 ${count(look.total)}개 · `), h("code", null, look.directory), tr(". Nothing is committed.", ". 커밋하지 않습니다.")),
      ...warnings(run, got, look),
      h("ul.files", { tabindex: "0", role: "region", "aria-label": tr("Files", "파일") }, look.files.map((f) => h("li.row.jump", null, h("span.name", null, f.path), h("span.num", null, size(f))))),
      look.total > look.files.length && h("p.quiet", null, tr(`and ${count(look.total - look.files.length)} more`, `외 ${count(look.total - look.files.length)}개`)),
    ].filter(Boolean), look.total === 1 ? tr("Apply to this file", "이 파일에 적용") : tr("Apply to these files", "이 파일들에 적용"),
    async () => {
      const done = await this.send("patch", tr("Apply", "적용"), tr("Applying it\u2026", "적용하는 중\u2026"), "apply", value, (done) => applied(done, project));
      if (done?.result === "applied") shown.unpick();
    });
  }

  close() {
    this.closed = true;
    box().close();
  }
}

/// How often a Pi that was opened is looked for, a second apart.
const LOOKS = 15;

/// Opens Pi in a project, either reusing one that is open or starting a fresh one.
export class Opening extends Actions {
  /// `then` gets the conversation; `more` says in the question what it is for.
  ask(project, then, ...more) {
    ask(tr(`Open Pi in ${known(project.name)}?`, `${known(project.name)}에서 Pi를 열까요?`), [
      h("p", null, tr("It starts in ", "시작 위치: "), h("code", null, project.root), tr(", in a terminal session that goes on without this page. By itself it asks no model anything.", ". 이 화면을 닫아도 계속되는 터미널 세션이며, 스스로 모델에 묻지 않습니다.")), ...more,
    ], tr("Open Pi", "Pi 열기"), () => this.go(project, then));
  }

  /// Starts a new Pi session in `project`, even when others are already open.
  fresh(project, then) {
    if (this.busy || this.closed) return;
    ask(tr(`Start a new Pi session in ${known(project.name)}?`, `${known(project.name)}에서 새 Pi 세션을 시작할까요?`), [
      h("p", null, tr("Existing conversations stay open. The new Pi has its own history but shares the files in ", "기존 대화는 열린 채로 있습니다. 새 Pi는 기록은 따로 갖고 파일은 함께 씁니다: "), h("code", null, project.root), tr(". It won’t call a model until asked.", ". 요청하기 전에는 모델을 부르지 않습니다.")),
    ], tr("Start new session", "새 세션 시작"), () => this.go(project, then, true));
  }

  async go(project, then, fresh = false) {
    if (this.closed || this.busy) return;
    this.path = `/projects/${encodeURIComponent(project.id)}`;
    const at = "open";
    const title = fresh ? tr("Starting a new session", "새 세션 시작") : tr("Opening Pi", "Pi 열기");
    const done = await this.send(at, title, `${title}\u2026`, "open", fresh ? { fresh: true } : {}, () => null);
    if (!done || this.closed) return;
    if (fresh && done.result === "already") {
      refresh("/sessions");
      this.said = { at, tone: "warn", text: done.terminal ? tr(`No new session was started: ${done.terminal} was already open.`, `새 세션을 시작하지 않았습니다. ${done.terminal}이(가) 이미 열려 있습니다.`) : tr("No new session was started: a session was already open.", "새 세션을 시작하지 않았습니다. 이미 열린 세션이 있습니다.") };
      this.draw();
      return;
    }
    const name = typeof done.terminal === "string" && done.terminal.trim() ? done.terminal : "";
    if (!name || (fresh && done.result !== "opened")) {
      refresh("/sessions");
      this.said = { at, tone: "warn", text: tr("The server did not say which terminal was started. Check the session list instead of starting another.", "시작된 터미널을 확인하지 못했습니다. 다시 시작하지 말고 세션 목록을 확인하세요.") };
      this.draw();
      return;
    }
    const how = fresh ? "Started" : done.result === "already" ? "It was open already" : "Opened";
    this.busy = { at, text: tr(`${how} as ${name}. Waiting for it to answer\u2026`, `${name} 열림. 응답을 기다리는 중\u2026`) };
    this.draw();
    let found = null;
    let duplicate = false, mismatch = false;
    for (let i = 0; i < LOOKS && !this.closed; i++) {
      if (i) {
        await new Promise((r) => setTimeout(r, 1000));
        if (this.closed) break;
      }
      const all = await get("/sessions").catch(() => null);
      if (this.closed) break;
      // A reused terminal can now be running Pi in a different project.
      const onTerminal = (all?.sessions ?? []).filter(s => s.terminal === name);
      const match = onTerminal.find(s => project.id && s.project_id === project.id && s.id);
      if (match && (onTerminal.length > 1 || match.twice || all.sessions.some(s => s !== match && s.id === match.id))) {
        duplicate = true;
        break;
      }
      if (match) { found = match; break; }
      if (onTerminal.length) {
        mismatch = true;
        if (done.result === "already" && project.result !== "registered") break;
      }
    }
    this.busy = null;
    // Whoever has gone to another page stays there.
    if (this.closed) return;
    refresh("/sessions");
    if (found) then(found);
    else if (duplicate) this.said = { at, tone: "warn", text: [tr(`${how} as ${name}, but more than one conversation answers there. Pick the one you want from the session list, or look with `, `${name}에서 대화가 둘 이상 응답합니다. 세션 목록에서 고르거나 다음 명령으로 확인하세요: `), h("code", null, `oms --session ${name}`), "."] };
    else if (mismatch) this.said = { at, tone: "warn", text: tr(`No conversation for this project on ${name}. Check the session list.`, `${name}에서 이 프로젝트의 대화를 찾지 못했습니다. 세션 목록을 확인하세요.`) };
    else this.said = { at, tone: "warn", text: [tr(`${how} as ${name}. It does not answer yet: Pi may be asking something. Look with `, `${name}이(가) 아직 응답하지 않습니다. Pi가 무언가 묻고 있을 수 있습니다. 다음 명령으로 확인하세요: `), h("code", null, `oms --session ${name}`), "."] };
    this.draw();
  }
}

/// Whether the patch of a run still waits for the user: also one of which a part was applied.
export const undecided = (run) => Boolean(run.patch) && !live(run) && !run.verdict && !run.applied_at;
