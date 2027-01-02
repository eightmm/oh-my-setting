// The box that writes to a Pi session or a worker, and what became of each message sent from it.
// A message is sent when the user says so and never again by itself. The draft and what is not
// settled stay in this tab: through a redraw, a reload and a login.
import { clean, count, h, icon, svg } from "./dom.js";
import { MESSAGE, last, post } from "./api.js";
import { ask, button } from "./act.js";
import { note, receipt, speaker, tell, to } from "./parts.js";
import { reason as inWords, sheet, tool, tr } from "./desk.js";
import { MOST as PICTURES, added, give } from "./shown.js";
import { Voice } from "./voice.js";

const memoryOnly = new WeakSet();
/// The server gives up after 10 s.
const WAIT = 20_000;
/// Boxes whose text is kept, and messages of one that are not settled.
const MOST = 40;
const OPEN = 32;

/// Never scan an entire long message just to show its first four lines.
export function messageWords(text, load) {
  const short = previewWords(text);
  if (!short && !load) return text && h('p.words', null, text);
  const body = h('p.words', null, short ?? `${text}…`), preview = body.textContent;
  const status = load && h('p.quiet', { role: 'status' });
  let open = false, loading = false;
  const toggle = h('button.words-toggle', { type: 'button', 'aria-expanded': 'false', onclick: async () => {
    open = !open;
    body.className = open ? 'words expanded' : 'words';
    if (open) body.setAttribute('tabindex', '0');
    else body.removeAttribute('tabindex');
    body.textContent = open ? clean(text) : preview;
    body.scrollTop = 0;
    toggle.setAttribute('aria-expanded', String(open));
    toggle.textContent = open ? tr('Show less', '접기') : tr('Show more', '더 보기');
    if (!load) return;
    status.textContent = open ? tr('Loading the rest…', '나머지를 불러오는 중…') : '';
    if (!open || loading) return;
    loading = true;
    try {
      const full = await load();
      if (!open) return;
      body.textContent = clean(full.text);
      status.textContent = full.note;
      full.show();
    } catch {
      if (open) status.textContent = tr('Only a preview is available. Reopen to retry, or use /reload in Pi when idle.', '미리보기만 표시합니다. 다시 열어 재시도하거나 대기 중인 Pi에서 /reload 하세요.');
    } finally { loading = false; }
  } }, tr('Show more', '더 보기'));
  return [body, toggle, status || null];
}
export function previewWords(text) {
  const head = text.slice(0, 280).split(/\r\n?|\n/, 5);
  if (head.length <= 4 && text.length <= 280) return null;
  return `${head.slice(0, 4).join("\n").replace(/[\ud800-\udbff]$/, "").trimEnd()}…`;
}

// ---- What is kept: {draft, put, project, pictures, id, said, sent: [{id, text, pictures, when, boot, at, state, why, queued, doubt}]}
// Keep the existing draft key for attachments: an image has dimensions, another file has a name and size.

const PLACE = "oms-box ";
const kept = new Map();
try {
  for (const name of Object.keys(sessionStorage).filter((k) => k.startsWith(PLACE))) {
    try {
      const r = JSON.parse(sessionStorage.getItem(name));
      if (typeof r?.draft === "string" && Array.isArray(r.sent) && r.sent.every((m) => typeof m?.id === "string")
        && (r.pictures == null || Array.isArray(r.pictures))) kept.set(name.slice(PLACE.length), r);
    } catch { /* One damaged record must not hide other drafts. */ }
  }
} catch { /* session storage is unavailable */ }
/// Messages on their way now. One that was so before a reload may have arrived.
const flying = new Set();
for (const { sent } of kept.values()) for (const m of sent) {
  m.after = 0;
  if (m.state === "sending") Object.assign(m, { state: "unsure", doubt: true });
}
/// Pictures on their way to a box, also while its conversation is not on the page.
const adding = new Map();
/// Looks at what is known of messages, numbered as they begin.
let looks = 0;

const empty = (r) => !r.draft && !r.pictures?.length && !r.sent.length;
function store(key, next) {
  // CLI inputs are memory-only, separate from Pi receipts and session storage.
  if (key.startsWith('cli:')) return true;
  try {
    if (!empty(next)) sessionStorage.setItem(PLACE + key, JSON.stringify(next));
    else sessionStorage.removeItem(PLACE + key);
    memoryOnly.delete(kept.get(key));
    return true;
  } catch { return false; }
}
function keep(key) {
  const r = kept.get(key);
  if (r && !store(key, r)) memoryOnly.add(r);
}

function record(key) {
  if (kept.has(key)) return kept.get(key);
  const r = { draft: "", id: null, said: null, sent: [] };
  // A redraw, including a background split pane, must not evict a real draft.
  if (kept.size >= MOST) {
    const spare = [...kept].find(([id, o]) => empty(o) && !adding.has(id));
    if (!spare) return { ...r, full: true };
    kept.delete(spare[0]);
  }
  kept.set(key, r);
  return r;
}

export function discardCliDraft(key) {
  if (!key.startsWith('cli:') || adding.has(key)) return false;
  kept.delete(key);
  return true;
}

/// Navigation only needs to know whether a draft exists. Never expose its contents.
export function hasDraft(key) {
  const r = kept.get(key);
  return Boolean(r?.draft || r?.pictures?.length);
}

// What is written to a CLI is in memory only: the browser asks before it goes with the page.
globalThis.addEventListener?.("beforeunload", (e) => {
  if ([...kept.keys()].some((key) => key.startsWith("cli:") && hasDraft(key))) e.preventDefault();
});

// Do not keep an entire former chat alive just to check for unfinished input.
const writers = new WeakMap();
function editing(r) {
  const box = writers.get(r)?.deref();
  return box?.dictating || (box?.composing && box.el?.isConnected);
}
export const discardWarning = () => tr('Draft changed or storage unavailable. Check it again before discarding.', '초안이 바뀌었거나 저장소를 사용할 수 없습니다. 다시 확인 후 삭제하세요.');

// The picker reads the same drafts as the chat. Discard never clears receipts.
export function closedDrafts(boundOnly = true) {
  return [...kept].flatMap(([id, r]) => {
    if ((boundOnly && !r.bound) || !hasDraft(id) || editing(r) || adding.has(id) || r.sent.some(m => flying.has(m.id))) return [];
    const { draft, pictures } = r;
    const bound = r.bound;
    return [{ id, draft, pictures, boot: bound?.boot, label: bound?.label, discard() {
      if (kept.get(id) !== r || r.bound?.boot !== bound?.boot || r.draft !== draft || r.pictures !== pictures || editing(r) || adding.has(id) || r.sent.some(m => flying.has(m.id))) return false;
      const next = { ...r, draft: "", pictures: [], id: null, put: null, said: null, bound: null };
      if (!store(id, next)) return false;
      Object.assign(r, next);
      return true;
    } }];
  });
}

const fullMessage = () => tr(`Draft storage full (${MOST}/${MOST}). Review drafts and delivery receipts.`, `초안 보관함이 가득 찼습니다(${MOST}/${MOST}). 초안과 전송 기록을 확인하세요.`);
export const draftWarning = () => tr("Draft unchanged. Check the destination session, uploads, message size and tab storage.", "초안을 변경하지 않았습니다. 대상 세션, 업로드, 메시지 크기와 탭 저장 공간을 확인하세요.");
function copyWords(label, text) {
  return tool(label, async e => {
    const el = e.currentTarget;
    try { await navigator.clipboard.writeText(text); el.textContent = tr("Copied", "복사 완료"); }
    catch {
      if (!el.isConnected || document.querySelector('dialog[open]') && !el.closest('dialog[open]')) return;
      const input = h('textarea', { readonly: true, rows: 3, 'aria-label': label });
      input.value = text;
      if (el.closest('.draft-shelf')) {
        el.parentNode.before(input);
        el.textContent = tr('Select & copy', '선택 복사');
        el.onclick = () => { input.focus(); input.select(); };
      } else sheet(label, tr('Clipboard unavailable. Copy the selected text.', '클립보드를 사용할 수 없습니다. 선택한 글을 복사하세요.'), input);
      input.focus(); input.select();
      tell(tr('Text selected. Copy manually.', '글을 선택했습니다. 직접 복사하세요.'));
      return;
    }
    tell(el.textContent);
  });
}
const records = () => [...kept].filter(([, r]) => !empty(r));
// The switcher needs only a count, never draft contents or attachment names.
export function draftShelf(sessions = []) {
  const live = new Set(sessions.map(s => s.id));
  const rows = records();
  return { count: rows.length, extra: rows.some(([key, r]) => !live.has(key) || !hasDraft(key) || r.sent.length) };
}
export function attachmentNames(pictures) {
  return (pictures ?? []).slice(0, PICTURES).map(p => p?.name || (p?.width && p?.height ? `${p.width} × ${p.height}` : tr("Picture", "그림"))).join(" · ");
}
export function manageDrafts(draw, message = fullMessage(), visit) {
  const drafts = new Map(closedDrafts(false).map(d => [d.id, d]));
  const labelSearch = tr("Find a draft", "초안 찾기");
  const search = h("input", { type: "search", placeholder: labelSearch, "aria-label": labelSearch });
  const noResult = h("p.quiet", { role: "status", hidden: true }, tr("No matches", "검색 결과 없음"));
  const live = new Map(last('/sessions')?.sessions?.map(s => [s.id, s]));
  const projects = new Map(last('/overview')?.projects?.map(p => [p.id, p.name]));
  const rows = records().map(([key, r]) => {
    const draft = drafts.get(key);
    const href = key.startsWith("run ") ? to.run(key.slice(4)) : key.startsWith("project ") ? to.project(key.slice(8)) : to.session(key);
    const name = key.startsWith('project ') && projects.get(key.slice(8));
    const session = live.get(key);
    const chat = !key.startsWith('run ') && !key.startsWith('project ');
    const changed = session && r.bound && r.bound.boot !== session.boot;
    const label = session?.name || draft?.label || (name && `${tr('Project', '프로젝트')} · ${name}`) || key;
    const context = chat && [projects.get(session?.project_id ?? r.project), label !== key && key.slice(-8),
      !session ? tr('Not in session list', '세션 목록에 없음') : session.twice ? tr('Multiple processes', '여러 프로세스에서 열림') : changed && tr('Pi restarted', 'Pi 재시작됨')].filter(Boolean).join(' · ');
    const files = attachmentNames(r.pictures);
    const open = e => {
      if (e.button || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      dialog.close();
      if (visit && session && !session.twice && !changed) { e.preventDefault(); visit(key); }
    };
    const preview = previewWords(r.draft) ?? r.draft;
    const info = [context, editing(r) && tr('Input in progress', '입력 중'), r.pictures?.length && tr(`Attachments: ${r.pictures.length}`, `첨부 ${r.pictures.length}개`),
      r.sent.length && tr(`Receipts: ${r.sent.length}`, `전송 기록 ${r.sent.length}개`)].filter(Boolean);
    return h("div", { "data-find": `${label} ${key} ${context || ''} ${preview} ${files}`.normalize().toLowerCase() }, h("a.words", { href, onclick: open }, label),
      preview && h("p.words", null, preview), info.length > 0 && h("small", null, info.join(" · ")),
      files && h('p.words.quiet', null, files),
      h("div.tools", null,
        draft?.draft && copyWords(tr("Copy draft", "초안 복사"), draft.draft),
        draft && tool(tr("Discard draft", "초안 삭제"), () => {
          if (!confirm(`${tr("Discard this draft and its attachments? Receipts are kept.", "이 초안과 첨부를 삭제할까요? 전송 기록은 유지됩니다.")}\n${label}${context ? ` · ${context}` : ''}`)) return;
          if (!draft.discard()) return manageDrafts(draw, discardWarning(), visit);
          dialog.close(); draw();
        })));
  });
  search.oninput = () => {
    const query = search.value.trim().normalize().toLowerCase();
    for (const row of rows) row.hidden = !row.dataset.find.includes(query);
    noResult.hidden = rows.some(row => !row.hidden);
  };
  const dialog = sheet(tr("Manage drafts", "초안 관리"), h("p", null, message), h("div.tools", null, search), noResult, h("div.desk-list.draft-shelf", null, rows));
  noResult.hidden = rows.length > 0;
  search.focus();
}

/// A login clears what the browser kept.
export const putBack = () => [...kept.keys()].forEach(keep);
/// Who logs out leaves no text behind.
export function drop() {
  try {
    // Include entries skipped during recovery, such as a damaged draft.
    for (const name of Object.keys(sessionStorage)) if (name.startsWith(PLACE)) sessionStorage.removeItem(name);
  } catch { /* as above */ }
  kept.clear();
}

let ready = null; // the box to write in next
/// Puts words into a box, after what stands there. The user sends them. Those that were only proposed,
/// for a `project`, make room for the next proposal as long as nobody changed them.
export function write(key, words, project, boot) {
  const r = record(key);
  if (r.full) { alert(fullMessage()); return false; }
  if (project || boot) {
    if (receive(key, boot, next => append(next, words, project))) return true;
    tell(draftWarning());
    return false;
  }
  append(r, words, project);
  keep(key);
  ready = key;
  return true;
}
function append(r, words, project) {
  const before = r.draft;
  const rest = project && r.put && before.endsWith(r.put) ? before.slice(0, -r.put.length).trimEnd() : before;
  r.draft = (project ? rest.includes(words) : rest.endsWith(words)) ? rest : join(rest, words);
  if (r.draft !== before) r.id = null;
  r.put = project && r.draft !== rest ? words : null;
  if (project) r.project = project;
}
// Cross-box operations must be durable before navigating or releasing the original.
function receive(key, boot, change) {
  const target = record(key);
  if (target.full || editing(target) || adding.has(key) || target.sent.some(m => flying.has(m.id))) return false;
  const bound = target.bound?.boot === boot ? target.bound : null;
  if (hasDraft(key) && target.bound && !bound) return false;
  // Bind before navigation: Pi can restart before its first composer is drawn.
  const next = { ...target, bound: bound ?? (boot ? { boot, label: key } : null) };
  change(next);
  if (bytes(next.draft) > MESSAGE || !store(key, next)) return false;
  Object.assign(target, next);
  ready = key;
  return true;
}
export function handoff(key, text, boot, { run = false } = {}) {
  return receive(key, boot, next => {
    // A previous run prompt can already have the user's answer after its prefix.
    if (run && (next.draft.startsWith(text) || next.draft.includes(`\n\n${text}`))) return;
    append(next, text);
  });
}
/// Recover text as user-owned, not a replaceable Today suggestion. Never move attachments between sessions.
export function move(from, to, project, boot) {
  const r = record(from);
  if (r.full || !r.draft || from === to || adding.has(from) || r.sent.some(m => flying.has(m.id))) return false;
  if (!receive(to, boot, next => {
    if (next.draft !== r.draft && !next.draft.endsWith(`\n\n${r.draft}`)) {
      next.draft = join(next.draft, r.draft);
      next.id = null;
    }
    next.put = null;
    if (project) next.project = project;
  })) return false;
  if (r.pictures?.length) return true;
  Object.assign(r, { draft: "", id: null, said: null, put: null, bound: null });
  keep(from);
  return true;
}
const join = (a, b) => (a.trim() ? `${a}\n\n${b}` : b);

// ---- What is said of a message

const sentence = (why) => String(why ? inWords(why) : tr("for no reason that was told", "이유를 알 수 없음")).replace(/[.\s]+$/, "");
const AGAIN = "If you send it once more, it may arrive twice.";

/// Its tone and words, and what can be done: `again` sends the same one, `back` makes a new one of it.
function said(m, idle, closed = false) {
  // Visible receipts and live announcements must offer the same safe recovery.
  const looked = m.state === 'unsure' && m.looked;
  if (looked && m.snapshot) return ['warn', tr('Delivery uncertain. Check Pi before sharing again.', '전달 여부가 불확실합니다. 다시 공유하기 전에 Pi에서 확인하세요.'), 'back'];
  const reason = m.why ? `: ${sentence(m.why)}` : "";
  switch (looked && (closed || m.target) ? 'unknown' : m.state) {
    case "sending": return ["quiet", tr("Sending…", "보내는 중…")];
    case "handed": return ["quiet", !m.queued ? tr("Pi has it.", "Pi에 전달했습니다.") : idle ? tr("Pi keeps it and reads it with the next message.", "Pi가 다음 메시지와 함께 읽습니다.")
      : m.when === "after" ? tr("Pi has it and reads it when it is done.", "현재 답변이 끝나면 Pi가 읽습니다.") : tr("Pi has it and reads it after its current step.", "현재 단계가 끝나면 Pi가 읽습니다.")];
    case "delivered": return ["quiet", tr("In the conversation.", "대화에 반영됐습니다.")];
    case "begun": return ["quiet", tr("Pi answers.", "Pi가 답변 중입니다.")];
    case "returned": return ["warn", tr(`Taken back into the terminal's input line; it may have been sent from there. ${AGAIN}`, "터미널 입력창으로 돌아갔습니다. 이미 터미널에서 보냈다면 중복될 수 있습니다."), "back"];
    case "lost": return ["bad", tr(`Not delivered: ${sentence(m.why)}.`, `전달되지 않았습니다${reason}.`), "back"];
    case "unknown": return ["warn", tr(`Not known whether it arrived${reason}. ${AGAIN}`, `전달 여부를 확인할 수 없습니다${reason}. 다시 보내면 중복될 수 있습니다.`), "back"];
    case "unsure": return m.looked ? ["warn", tr(`Not known whether it arrived. ${reason ? `The last try was not sent${reason}. ` : ""}“Send again” sends the same one, not a second.`,
      `전달 여부를 확인할 수 없습니다. ${reason ? `마지막 시도는 전송되지 않았습니다${reason}. ` : ""}‘다시 전송’은 같은 메시지 ID로 재시도합니다.`), "again"]
      : ["quiet", tr("No answer came. Looking whether it arrived…", "응답이 없어 전달 여부를 확인 중입니다…")];
    // Of a worker.
    case "queued": return ["quiet", tr("Kept for its prompt, which has not been sent yet.", "아직 보내지 않은 프롬프트에 함께 넣도록 보관했습니다.")];
    case "in_prompt": return ["good", tr("It is in the worker's prompt.", "워커의 프롬프트에 들어갔습니다.")];
    case "sent": return ["quiet", tr("Given to the worker. It has not shown that it read it.", "워커에게 전달했습니다. 읽었는지는 아직 확인되지 않았습니다.")];
    case "acknowledged": return ["good", tr("The worker took it in.", "워커가 읽었습니다.")];
    default: return ["warn", tr(`Its state is \u201c${m.state}\u201d, which this page does not know.`, `이 페이지가 모르는 상태입니다: ${m.state}`), "back"];
  }
}
/// Nothing more comes of these.
const DONE = ["delivered", "begun"];
/// Nor of these: they are shown until the worker is told something else.
const TOLD = ["in_prompt", "acknowledged"];
/// What was not taken: the text goes back into the box.
const NOT = ["refused", "rejected", "unsupported"];
/// What became of a text that was sent without a box.
export const outcome = ({ result, why }) => result === "elsewhere" ? tr("Not sent: another conversation is open there now.", "전송되지 않았습니다. 지금은 다른 대화가 열려 있습니다.")
  : NOT.includes(result) ? tr(`Not sent: ${sentence(why)}.`, `전송되지 않았습니다: ${sentence(why)}.`) : said({ state: result, why })[1];

const random = () => [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
/// Only OMS itself can say that nothing was sent: before that it answers 503, and 504 after it.
const surely = (e) => e.told && (e.status === 503 || (e.status >= 400 && e.status < 500));

export class Box {
  /// `twice` is for a session: it takes `when`, and with `first` finds out whether another Pi may
  /// have had the message. `look` is called when it is worth asking what is known now, and `goes`
  /// when the user sends what stands in the box.
  constructor(key, path, draw, { twice = false, look = () => {}, goes = () => {} } = {}) {
    Object.assign(this, { key, path, draw, twice, look, goes, boot: null });
    this.limit = twice ? MESSAGE : 16 * 1024;
    if (twice) this.voice = new Voice(draw, (words) => this.dictated(words), this.limit);
    this.el = null; // the text field in the page
    this.rows = 1;
    this.fitted = null; // the text and the room that `rows` is of
    this.composing = false;
    this.sendClick = -Infinity;
    this.told = null; // of what it was said aloud last
    this.arrived = false;
    this.idle = false;
    this.sees = undefined; // whether pictures can be given, null where Pi is too old for it
    this.open = new WeakSet(); // pending bubbles; never part of the stored draft
  }

  discard() {
    this.closeVoice();
    Object.assign(this.r, { draft: "", pictures: [], sent: [], id: null, put: null, said: null, bound: null });
    keep(this.key);
  }

  get dictating() { return Boolean(this.voice?.rec || this.pendingWords); }

  closeVoice() {
    this.voice?.close();
    this.pendingWords = null;
    clearTimeout(this.afterComposition);
  }

  dictated(words) {
    const { r } = this;
    const phrase = this.pendingWords ? `${this.pendingWords} ${words}` : words;
    const text = spoken(r.draft, phrase);
    if (r.full || bytes(text) > this.limit) return false;
    if (this.composing || this.pendingWords) { this.pendingWords = phrase; return true; }
    this.insert = this.past = null;
    Object.assign(r, { draft: text, id: null });
    keep(this.key);
    return true;
  }

  /// The project of its conversation, which nobody can ask for once that is closed.
  of(project) {
    const { r } = this;
    if (!project || r.project === project) return;
    r.project = project;
    keep(this.key);
  }

  get adding() { return adding.get(this.key) ?? 0; }
  get unsaved() { return memoryOnly.has(this.r); }

  get r() { return record(this.key); }

  /// The same box under another key, with what is written in it unless there is something there.
  rename(key) {
    if (key === this.key || this.adding) return;
    if (hasDraft(this.key) && !hasDraft(key)) { kept.set(key, kept.get(this.key)); kept.delete(this.key); }
    this.key = key;
  }
  staleDraft(boot) {
    const { bound } = this.r;
    return !!bound && bound.boot !== boot && hasDraft(this.key);
  }
  // A normal draft can enter a split without being edited. Persist its boot then, too.
  bindDraft(boot, label, accept = false) {
    const r = this.r;
    if (!accept && this.staleDraft(boot)) return false;
    if ((label || accept || (r.bound && !hasDraft(this.key))) && (r.bound?.boot !== boot || r.bound?.label !== label)) {
      r.bound = label ? { boot, label } : null;
      if (hasDraft(this.key)) keep(this.key);
    }
    return true;
  }
  get way() { return this.r.sent.find((m) => flying.has(m.id)); }
  get deliveryIssue() {
    return this.r.sent.some(m => ["lost", "returned", "unknown", "unsure"].includes(m.state));
  }

  /// What stands in the box: while it is sent for the first time, the message itself.
  canStop() {
    return !this.text().trim() && !this.r.pictures?.length && !this.way && !this.adding && !this.dictating && !this.composing;
  }
  stopButton(key, disabled, stop) {
    const primary = this.canStop();
    return h(primary ? 'button.main.stop' : 'button.stop', {
      type: 'button', 'data-key': `stop ${key}`, 'aria-disabled': disabled ? 'true' : null,
      title: tr('Stop the current response and keep the draft', '초안을 유지하고 현재 응답 중지'), onclick: (event) => {
        // The second click on Send must not stop the response it just requested.
        if (disabled || (primary && (!this.canStop() || event?.detail > 1 || (event?.detail && performance.now() - this.sendClick < 500)))) return;
        event?.currentTarget?.closest('[popover]')?.hidePopover();
        stop();
      },
    }, primary && svg('svg', { class: 'icon', viewBox: '0 0 24 24', 'aria-hidden': 'true' }, svg('path', { d: 'M7 7h10v10H7z', fill: 'currentColor' })),
    tr(primary ? 'Stop' : 'Stop current response'));
  }
  text() {
    const m = this.way;
    return m && !m.doubt && !m.snapshot ? m.text : this.r.draft;
  }

  addPrompt(words, kind = "Prompt") {
    const { r } = this;
    if (r.full) { alert(fullMessage()); return false; }
    if (!words) r.said = tr("Could not load the full prompt. Your draft is unchanged.", "전체 프롬프트를 불러오지 못했습니다. 초안은 그대로입니다.");
    else if (r.draft.endsWith(words)) { ready = this.key; tell(tr(`${kind} already in draft.`, "이미 초안에 있는 내용입니다.")); }
    else if (bytes(join(r.draft, words)) > this.limit) r.said = tr(`${kind} not added: the draft would exceed ${this.limit / 1024} KiB.`, `초안이 ${this.limit / 1024} KiB를 넘어 추가하지 않았습니다.`);
    else {
      const { draft, put } = r;
      this.past = r.said = null;
      write(this.key, words);
      this.insert = { draft, put, after: r.draft, kind };
      tell(tr(`${kind} added to draft.`, "초안에 추가했습니다."));
    }
    this.draw();
    return !!words && r.draft.endsWith(words);
  }

  // One local undo only. Never replace edits, a different draft, or its current attachments.
  undoInsert() {
    const { r, insert } = this;
    if (!insert || r.draft !== insert.after || this.off || this.way || this.composing || this.dictating) return;
    Object.assign(r, { draft: insert.draft, put: insert.put, id: null });
    this.insert = null;
    keep(this.key);
    ready = this.key;
    this.draw();
    tell(tr("Draft restored.", "초안을 되살렸습니다."));
  }

  /// Browse only prompts already loaded in this conversation. Never keep another copy on disk.
  recall(e) {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return false;
    if (!this.history || this.r.full || this.way || this.dictating || this.adding || e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return false;
    const { r, el } = this;
    if (!r.draft && e.key === "ArrowUp") this.past = { words: ["", ...this.history()], at: 0 };
    const p = this.past;
    if (!p || p.words[p.at] !== r.draft || (r.draft && (el.selectionStart !== el.selectionEnd || el.selectionEnd !== r.draft.length))) return false;
    const at = p.at + (e.key === "ArrowUp" ? 1 : -1);
    if (at < 0 || at >= p.words.length) return false;
    p.at = at;
    Object.assign(r, { draft: p.words[at], put: null, id: null, said: null });
    keep(this.key);
    ready = this.key;
    this.draw();
    return true;
  }

  /// A slash shortcut never goes through the message queue, including on retry.
  shortcut(word) {
    if (this.off || this.way || this.adding || this.dictating || this.composing) return;
    const run = this.command(word);
    if (run) Object.assign(this.r, { draft: "", id: null, said: null });
    else this.r.said = tr("Not sent. Use /help for web commands or run this in Pi’s own terminal.", "전송되지 않았습니다. /help에서 웹 명령을 확인하거나 Pi 터미널에서 실행하세요.");
    keep(this.key);
    run?.();
    this.draw();
  }

  /// A press of Send ends an unfinished syllable first; the IME keeps its own Enter.
  async press(when) {
    if (this.dictating) return;
    if (this.composing) {
      this.el.blur();
      await new Promise((r) => setTimeout(r));
      if (this.composing) return;
    }
    const { r } = this;
    if (this.dictating || this.way || this.adding || !r.draft.trim() || bytes(r.draft) > this.limit) return;
    if (this.off || this.enqueuing) return;
    if (this.preview) return this.preview(r.draft, r.pictures ?? []);
    if (this.command && /^[!/]/.test(r.draft.trim())) return this.shortcut(r.draft.trim());
    if (this.enqueue) {
      const text = r.draft;
      this.enqueuing = true;
      if (this.el) this.el.readOnly = true; // as in send()
      try {
        if (r.pictures?.length) throw Error(tr('Queue accepts text only. Your draft is unchanged.', '대기열에는 글만 담을 수 있습니다. 초안은 유지됩니다.'));
        const result = await this.enqueue(text);
        if (r.draft === text) {
          Object.assign(r, { draft: '', id: null, said: null });
          this.queued = result;
        }
      } catch (e) { r.said = e.message; }
      finally { this.enqueuing = false; if (kept.get(this.key) === r) keep(this.key); this.draw(); }
      return;
    }
    const target = this.target?.();
    if (this.target && !target) return;
    const sent = r.sent.filter((m) => !TOLD.includes(m.state));
    if (sent.length >= OPEN) {
      r.said = tr(`Not sent: ${OPEN} messages above are not settled. Put one aside first.`, `전송되지 않았습니다. 처리되지 않은 메시지가 ${OPEN}개 있습니다. 먼저 하나를 정리하세요.`);
      keep(this.key);
      this.draw();
      return;
    }
    const m = { id: r.id ?? random(), text: r.draft, ...(r.pictures?.length && { pictures: r.pictures }), at: Date.now(), ...(this.twice && { when, boot: this.boot }), target };
    await this.send(m, null, { sent: [...sent, m], draft: "", pictures: [], id: null, said: null });
  }

  /// Only the receipt survives a reload. Neither the draft nor the retry queue holds terminal output.
  shareScreen(text, when) {
    const target = this.target?.();
    if (this.r.full || (this.target && !target) || !this.twice || this.off || this.way || this.adding || this.dictating || this.composing || this.r.sent.length >= OPEN) return false;
    if (!text || bytes(text) > this.limit) return false;
    const m = { id: random(), text: "Terminal snapshot", snapshot: true, at: Date.now(), when, boot: this.boot, target };
    return Boolean(this.send(m, text, { sent: [...this.r.sent, m], said: null }));
  }

  // Stage synchronously: never POST while a reload could bring back the old unsent draft.
  send(m, snapshot, update) {
    const { r } = this;
    if (this.way || (m.snapshot && !snapshot) || (m.target && m.doubt) || (!update && !r.sent.includes(m))) return;
    const prior = m.state;
    m.state = "sending";
    if (!store(this.key, { ...r, ...update, said: null })) {
      m.state = prior;
      r.said = tr("Not sent: cannot save a delivery receipt. Free browser storage or use the terminal.", "전송 기록을 저장할 수 없어 보내지 않았습니다. 브라우저 저장 공간을 확보하거나 터미널을 사용하세요.");
      this.draw();
      return;
    }
    r.said = null;
    if (update) Object.assign(r, update);
    if (update && !snapshot) this.insert = this.past = null;
    flying.add(m.id);
    // Until the next draw the sent words still stand in the field. A key would make them a draft again.
    if (this.el) this.el.readOnly = true;
    if (update) this.goes();
    this.draw();
    return this.deliver(r, m, snapshot);
  }

  /// Sends it once. An `m.doubt` tells that an earlier try may have arrived.
  async deliver(r, m, snapshot) {
    const first = this.twice && m.doubt && { boot: m.boot, age: Math.max(0, Math.floor((Date.now() - m.at) / 1000)) };
    let got = null;
    let failed = null;
    try {
      const body = { id: m.id, text: snapshot ?? m.text, ...(this.twice && { when: m.when }), ...(first && { first }), ...(m.target && { target: m.target }) };
      for (const { id, name } of m.pictures ?? []) {
        if (name) (body.files ??= []).push({ id, name });
        else (body.pictures ??= []).push(id);
      }
      got = await post(this.path, body, { "X-OMS-Act": "1" }, WAIT);
    } catch (e) { failed = e; }
    flying.delete(m.id);
    m.after = looks;
    // Logged out, or found in the conversation meanwhile.
    if (kept.get(this.key) !== r || !r.sent.includes(m)) return;
    if (failed && surely(failed)) {
      this.not(m, failed.message, m.doubt);
      this.down = failed.status === 503 && !m.snapshot && r.said;
    }
    else if (!got?.result) Object.assign(m, { state: "unsure", doubt: true, looked: false, why: null });
    else if (got.result !== "elsewhere") this.take(m, got.result, got);
    else if (got.was) this.take(m, got.was.state, got.was);
    else this.not(m, tr("another conversation is open there now", "지금은 다른 대화가 열려 있습니다"), m.doubt);
    keep(this.key);
    this.draw();
    this.look();
  }

  /// Pi answers again. What was not sent still is not; only the reason is out of date.
  answers() {
    const { r } = this;
    if (this.down && r.said === this.down) {
      r.said = tr("Not sent. Press Send to try again.", "전송되지 않았습니다. 다시 전송하세요.");
      keep(this.key);
    }
    this.down = null;
  }

  take(m, state, { why = null, queued = m.queued } = {}) {
    if (m.target?.working && why?.includes("does not know")) why += tr(" · Run /reload in this Pi terminal when idle.", " · Pi가 대기 중일 때 해당 Pi 터미널에서 /reload를 실행하세요.");
    if (NOT.includes(state)) this.not(m, why, false, state !== "refused");
    else Object.assign(m, { state, why, queued, doubt: false });
  }

  /// This try was not sent. What an earlier one did is still not known, if there was one.
  not(m, why, doubt, fresh) {
    if (doubt) {
      Object.assign(m, { state: "unsure", looked: true, why });
      return;
    }
    if (m.snapshot) {
      this.aside(m);
      this.r.said = tr(`Terminal snapshot not sent: ${sentence(why)}.`, `터미널 화면을 보내지 못했습니다: ${sentence(why)}.`);
      return;
    }
    if (!this.back(m)) {
      Object.assign(m, { state: "lost", why, doubt: false });
      return;
    }
    const same = this.r.draft === m.text && (this.r.pictures?.length ?? 0) === (m.pictures?.length ?? 0);
    Object.assign(this.r, { id: fresh || !same ? null : m.id, said: tr(`Not sent: ${sentence(why)}.`, `전송되지 않았습니다: ${sentence(why)}.`) });
  }

  excess(m) {
    return Math.max(0, (m.pictures?.length ?? 0) + (this.r.pictures?.length ?? 0) + this.adding - PICTURES);
  }

  /// Recovery is all or nothing, even if an upload started since the last draw.
  back(m) {
    const { r } = this;
    if (!r.sent.includes(m) || this.excess(m)) return false;
    this.aside(m);
    r.draft = r.draft.trim() ? join(m.text, r.draft) : m.text;
    r.pictures = [...(m.pictures ?? []), ...(r.pictures ?? [])];
    r.id = null;
    return true;
  }

  /// Files share the picture queue and limit; the draft holds only references.
  async add(files) {
    if (!this.twice || this.off || this.way || !files.length) return;
    const { r } = this;
    if (r.full) return;
    if (this.enqueue) {
      r.said = this.missed = tr('Not added: files cannot wait in the queue. Add them when Pi is ready.', '첨부하지 않았습니다. 파일은 대기열에 넣을 수 없습니다. Pi가 준비되면 추가하세요.');
      this.draw();
      return;
    }
    const room = Math.max(0, PICTURES - (r.pictures?.length ?? 0) - this.adding);
    const now = Array.from({ length: Math.min(room, files.length) }, (_, i) => files[i]);
    r.said = now.length < files.length ? tr(`At most ${PICTURES} attachments go with one message.`, `메시지 하나에 첨부는 ${PICTURES}개까지입니다.`) : null;
    this.missed = r.said;
    if (now.length) adding.set(this.key, this.adding + now.length);
    this.draw();
    // One after the other: a phone has little memory.
    for (const f of now) {
      try {
        if (f.type.startsWith("image/") && !this.sees) throw Error(this.sees === null
          ? tr("This Pi takes no pictures yet: type /reload in its terminal", "이 Pi는 아직 사진을 받지 못합니다. 터미널에서 /reload를 입력하세요") : tr("The model of this conversation sees no pictures", "이 대화의 모델은 사진을 볼 수 없습니다"));
        if (kept.get(this.key) === r) {
          const item = await give(f);
          r.pictures = [...(r.pictures ?? []), item];
          r.put = r.id = null;
        }
      } catch (e) { r.said = tr(`Not added: ${sentence(e.message)}.`, `첨부하지 못했습니다: ${sentence(e.message)}.`); this.missed = r.said; }
      if (this.adding <= 1) adding.delete(this.key);
      else adding.set(this.key, this.adding - 1);
      if (kept.get(this.key) === r) keep(this.key);
      this.draw();
    }
  }
  aside(m) { this.r.sent = this.r.sent.filter((o) => o !== m); }

  /// Called when a look begins; what it gives is passed to `learn` with this number.
  begin() { return ++looks; }

  /// What a look says: `sent` are the messages that are known there, and `has` tells whether one
  /// is in the conversation. Only a look that began after the last try can show that one is missing;
  /// without an answer `sent` is null.
  learn(look, sent, has = () => false) {
    const { r } = this;
    const before = JSON.stringify(r.sent);
    for (const m of [...r.sent]) {
      const known = sent?.find((s) => s.id === m.id);
      if (has(m.id) || DONE.includes(known?.state)) {
        this.aside(m);
        this.arrived = true;
      }
      else if (known) Object.assign(m, { state: known.state, why: known.why ?? null, queued: known.queued, doubt: false });
      else if (!flying.has(m.id) && look > (m.after ?? 0) && (m.state === "unsure" || (sent && m.state === "handed")))
        Object.assign(m, { state: "unsure", doubt: true, looked: true });
    }
    if (JSON.stringify(r.sent) !== before) keep(this.key);
  }

  words(m) {
    const short = previewWords(m.text);
    if (!short) return h("p.words", { "data-key": "words" }, m.text);
    const open = this.open.has(m);
    return [
      h("p.words", { "data-key": "words", class: open ? "expanded" : null, tabindex: open ? "0" : null }, open ? m.text : short),
      h("button.words-toggle", {
        type: "button",
        "data-key": "toggle",
        "aria-expanded": String(open),
        onclick: () => {
          if (!this.open.delete(m)) this.open.add(m);
          this.draw();
        },
      }, open ? tr("Show less", "접기") : tr("Show more", "더 보기")),
    ];
  }

  /// The messages that are not settled, oldest first.
  messages({ idle = false, off = false, closed = false } = {}) {
    const { r } = this;
    this.idle = idle;
    return r.sent.filter((m) => m !== this.way || m.doubt).map((m) => {
      const [tone, text, offer] = said(m, idle, closed);
      const back = !closed && !m.snapshot && offer === "back";
      const excess = back && this.excess(m);
      const act = (go) => () => { go(); keep(this.key); this.draw(); };
      const inline = this.twice && !offer && tone === 'quiet' && ['handed','delivered','begun'].includes(m.state);
      return h("div.mine", { "data-key": m.id },
        inline && speaker(tr('You'), m.at / 1000, null, receipt(text)),
        this.words(m),
        added(m.pictures),
        !inline && note(tone, text),
        excess > 0 && note("warn", tr(`Free ${excess} attachment ${excess === 1 ? "slot" : "slots"} before restoring. Both messages are unchanged.`, `복원하려면 첨부 ${excess}개를 더 넣을 공간이 필요합니다. 두 메시지 모두 그대로 두었습니다.`)),
        (offer || DONE.includes(m.state) || !this.twice) && m.state !== "sending" && h("div.tools", null,
          closed && offer && !m.snapshot && m.text && copyWords(tr("Copy text", "글 복사"), m.text),
          !closed && !m.snapshot && offer === "again" && button("Send again", () => this.send(m), off || this.way || this.dictating),
          back && button("Back into the box", act(() => {
            if (!this.way && !this.dictating && !this.composing && this.back(m)) { r.said = null; ready = this.key; }
          }), this.way || this.dictating || excess || (this.twice && off)),
          offer ? button(tr("Remove receipt…", "전송 기록 삭제…"), () => ask(tr("Remove receipt?", "전송 기록을 삭제할까요?"),
            [h("p", null, tr("Remove this message and its attachments from the tab. This does not cancel delivery.", "이 탭의 메시지와 첨부를 삭제합니다. 전송을 취소하지는 않습니다."))],
            tr("Remove receipt", "전송 기록 삭제"), act(() => { if (!flying.has(m.id)) this.aside(m); })))
            : button("Close", act(() => this.aside(m)))));
    });
  }

  /// Nothing can be sent while it is `off`. `when` is asked at the moment of sending.
  render({ label, hint, name = "Send", off = false, when = () => "now", sees, actions }) {
    const { r, way } = this;
    this.sees = sees;
    if (r.full) {
      this.closeVoice();
      this.off = true;
      return h("div.write", { "data-key": `full ${this.key}` }, note("warn", fullMessage()),
        tool(tr("Manage drafts", "초안 관리"), () => manageDrafts(this.draw)));
    }
    const pictures = way && !way.doubt && !way.snapshot ? way.pictures : r.pictures;
    const text = this.text();
    if (this.insert && r.draft !== this.insert.after) this.insert = null;
    // At most three UTF-8 bytes per code unit. Measure only near the limit.
    const left = this.limit - (text.length * 3 >= this.limit * 0.85 ? bytes(text) : 0);
    const cap = `${this.limit / 1024} KiB`;
    const long = left < 0 && tr(`Over ${cap} by ${count(-left)} bytes. Shorten the message${this.twice ? " or attach a file" : ""}.`, `${cap} 한도를 ${count(-left)}바이트 넘었습니다. 메시지를 줄이${this.twice ? "거나 파일로 첨부하" : ""}세요.`);
    const near = left >= 0 && left <= this.limit * 0.15 && tr(`${count(left)} bytes left of ${cap} (≈${count(Math.floor(left / 3))} Korean characters).`, `${cap} 중 ${count(left)}바이트 남음 (한글 약 ${count(Math.floor(left / 3))}자).`);
    if (off || way) this.closeVoice();
    const voice = !off && this.voice;
    const waits = Boolean(way || this.pendingWords);
    this.off = off;
    const canAdd = this.twice && !off && !way && !this.enqueue;
    if (text || off || way || r.said || !this.enqueue) this.queued = null;
    const queued = this.queued;
    const receipt = queued && tr(`Queued ${queued.count}/8 · Edit queue`, `대기열에 추가됨 ${queued.count}/8 · 대기열 편집`);
    const drop = (e) => {
      if (!e.dataTransfer?.types.includes("Files")) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = canAdd ? "copy" : "none";
      e.currentTarget.classList.toggle("dropping", canAdd && e.type !== "drop");
      if (canAdd && e.type === "drop") this.add(e.dataTransfer.files);
    };
    const send = h("button.main", { type: "button", title: actions ? name : null, disabled: this.target && (off || way || !this.target() || this.dictating || this.adding || !!long || !text.trim()), "aria-disabled": off || way || this.dictating || this.adding || long || !text.trim() ? "true" : null,
      onclick: (e) => {
        if (off) return;
        if (e?.detail) this.sendClick = performance.now();
        this.press(when());
      } }, actions && icon('send'), name);
    // Fixed wrappers keep the field in place, including while the IME is active.
    return h("div.write", { "data-key": `box ${this.key}`, class: sees ? "sees" : null,
      ondragover: drop, ondrop: drop, ondragleave: (e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.classList.remove("dropping");
      } },
      h("div.held", { "data-key": "held" }, added(pictures, !way && !off && ((p, e) => {
        r.pictures = r.pictures.filter((o) => o !== p);
        r.id = null;
        keep(this.key);
        this.draw();
        // The button is gone: by the keyboard one goes on in the box.
        if (!e.detail) this.el.focus();
      }))),
      h("div.bar", { class: queued && "has-queue", "data-key": "bar" },
        h("div.lead", { "data-key": "lead" }, this.twice && h("label.add", { title: tr("Add files or pictures · files up to 8 MiB", "파일·사진 첨부 · 파일당 최대 8 MiB") }, icon('attach'),
          h("input", { type: "file", multiple: true, "aria-label": tr("Add files or pictures", "파일·사진 첨부"), disabled: !canAdd,
            onchange: (e) => { this.add(e.target.files); e.target.value = ""; } }))),
        h("textarea", { "data-key": "say", "aria-label": label, placeholder: hint, rows: this.rows, value: text, readonly: Boolean(way || this.enqueuing || ((this.target || this.preview) && off)), spellcheck: "false", enterkeyhint: this.twice ? "send" : null, "aria-keyshortcuts": this.twice ? "Enter Meta+Enter" : "Control+Enter Meta+Enter",
          "aria-description": this.twice ? tr("Enter sends. Ctrl+Enter or Shift+Enter adds a new line.", "Enter로 전송합니다. Ctrl+Enter나 Shift+Enter로 줄을 바꿉니다.") : null,
          oninput: (e) => {
            const { r } = this;
            if (r.full) { this.draw(); return; }
            // Editing a visible partial phrase takes ownership of it; ignore late revisions.
            if (this.previewing) { this.voice.close(); this.previewing = false; }
            this.insert = this.past = null;
            r.draft = e.target.value;
            // Other words are another message.
            r.id = null;
            // A file that is missing stays told while there is a draft to send without it.
            if (!r.draft || r.said !== this.missed) r.said = null;
            keep(this.key);
            this.draw();
          },
          onkeydown: (e) => {
            // 229: a key that the input method took, in browsers that do not say so.
            if (e.isComposing || this.composing || e.keyCode === 229) {
              // Never turn an IME acceptance into a form submission or a stray newline.
              if (this.twice && e.key === "Enter") e.preventDefault();
              return;
            }
            if (this.insert && !off && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && (e.key === "z" || e.code === "KeyZ")) {
              e.preventDefault();
              this.undoInsert();
              return;
            }
            if (!off && (this.shortcutKey?.(e) || this.recall(e))) { e.preventDefault(); return; }
            if (e.key !== "Enter" || e.altKey || e.shiftKey || (!this.twice && !e.ctrlKey && !e.metaKey)) return;
            e.preventDefault();
            if (this.twice && e.ctrlKey) {
              if (this.way) return;
              const el = e.currentTarget;
              // As if typed, so that the browser can still undo what was written before it.
              if (!document.execCommand?.("insertText", false, "\n")) {
                el.setRangeText("\n", el.selectionStart, el.selectionEnd, "end");
                el.dispatchEvent(new Event("input", { bubbles: true }));
              }
              // Browsers do not always scroll to the new line.
              if (el.selectionEnd === el.value.length) el.scrollTop = el.scrollHeight;
            } else if (!off && !e.repeat) this.press(when());
          } }),
        queued && h('button.queue-receipt', { type: 'button', title: receipt, 'aria-label': receipt, 'data-key': 'queued',
          onclick: () => { this.queued = null; queued.open(); this.draw(); } },
          h('span', null, icon('check'), h('span', null, tr('Queued', '대기')), `${queued.count}/8`)),
        voice && voice.trigger(waits),
        actions && (!off || this.preview) ? actions(send) : send),
      voice && !waits && voice.panel(),
      h("div.word", null, way && !way.doubt ? note("quiet", tr("Sending\u2026", "보내는 중\u2026")) : long ? note("bad", long) : r.said ? note("warn", r.said) : this.adding ? note("quiet", tr("Adding attachment\u2026", "첨부 추가 중\u2026")) : near ? note("quiet", near) : null,
        this.insert && !off && !way && !this.dictating && h("div.undo-insert", null, tr(`${this.insert.kind} added`, "초안에 추가했습니다"), button("Undo", () => this.undoInsert())),
        this.unsaved && note("warn", tr("Draft kept in memory only. Copy it before reloading.", "메모리에만 있는 초안입니다. 새로고침 전에 복사하세요."))));
  }

  /// As many lines as the text takes, up to half of what is seen of the page.
  fit() {
    const { el } = this;
    const seen = globalThis.visualViewport?.height ?? innerHeight;
    const style = getComputedStyle(el);
    const fit = this.fitted;
    if (fit && fit.width === el.clientWidth && fit.seen === seen && fit.line === style.lineHeight && fit.value === el.value) return;
    this.fitted = { width: el.clientWidth, seen, line: style.lineHeight, value: el.value };
    const y = scrollY;
    el.rows = this.rows = 1;
    if (!el.value) return; // A long placeholder is not a second line of text.
    const [line, above, below] = [style.lineHeight, style.paddingTop, style.paddingBottom].map(parseFloat);
    const lines = (high) => (high - above - below) / line;
    el.rows = this.rows = Math.max(1, Math.min(Math.round(lines(el.scrollHeight)), Math.floor(lines(seen / 2))));
    // The page was shorter for a moment.
    if (scrollY !== y) scrollTo(0, y);
  }

  /// Brings the field in the page up to date: a redraw leaves alone what was typed in it.
  drawn(main) {
    const el = main.querySelector(".write textarea");
    if (el && el !== this.el) {
      this.composing = false;
      el.addEventListener("compositionstart", () => { this.composing = true; });
      el.addEventListener("compositionend", () => {
        this.composing = false;
        // The IME's last input event may come after compositionend.
        if (this.pendingWords) this.afterComposition = setTimeout(() => {
          const words = this.pendingWords;
          this.pendingWords = null;
          if (words && !this.dictated(words)) this.voice.fail(tr(`Dictation would exceed ${this.limit / 1024} KiB.`, `받아쓴 글을 넣으면 ${this.limit / 1024} KiB를 넘습니다.`));
          this.draw();
        });
      });
      // Words that come with a picture of themselves, as from a table, stay words.
      if (this.twice) el.addEventListener("paste", (e) => {
        const { files } = e.clipboardData;
        if (!files.length || e.clipboardData.getData("text/plain")) return;
        e.preventDefault();
        this.add(files);
      });
    }
    this.el = el;
    if (el && writers.get(this.r)?.deref() !== this) writers.set(this.r, new WeakRef(this));
    if (el && !this.composing) {
      const text = this.text();
      const interim = !this.pendingWords && this.voice?.interim;
      const preview = interim ? spoken(text, interim) : text;
      this.previewing = !!interim && bytes(preview) <= this.limit;
      const value = this.previewing ? preview : text;
      if (el.value !== value) {
        el.value = value;
        if (this.dictating) el.scrollTop = el.scrollHeight;
      }
    }
    if (el) this.fit();
    if (el && ready === this.key) {
      ready = null;
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
      // What was proposed is read before it is sent, and what one begins oneself is written on.
      el.scrollTop = this.r.put && this.r.put === this.r.draft ? 0 : el.scrollHeight;
    }
    this.aloud();
  }

  /// Says it when a message has come further.
  aloud() {
    const count = this.queued?.count;
    const all = this.r.sent.map((m) => `${m.id} ${m.state} ${!!m.looked}`).join() + (this.r.said ?? "") + (count ? `queued:${count}` : '');
    if (this.told !== null && all !== this.told) {
      const last = this.r.sent.at(-1);
      const words = this.r.said ?? (count ? tr(`Queued ${count}/8`, `대기열에 추가됨 ${count}/8`) : this.arrived ? tr("In the conversation.", "대화에 반영됐습니다.") : last && said(last, this.idle)[1]);
      if (words) tell(words);
    }
    this.told = all;
    this.arrived = false;
  }
}

const spoken = (text, words) => text + (text && !/\s$/.test(text) ? " " : "") + words;
const bytes = (text) => new TextEncoder().encode(text).length;
