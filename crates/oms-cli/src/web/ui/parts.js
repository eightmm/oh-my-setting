// Pieces that several views share.
import { age, apart, clean, count, h, icon, known, now, short, some, span, stamp, svg, when } from "./dom.js";
import { refresh, use } from "./api.js";
import { pinned, projectStyle, searchText, sheet, tr, unread } from "./desk.js";

/// Addresses in the page. Only these build one, so an id can never be more than an id.
export const cliNames = new Map([['codex', 'Codex'], ['claude', 'Claude Code'], ['agy', 'Antigravity']]);
export const to = {
  change: (project, id) => `#/change/${encodeURIComponent(project)}/${encodeURIComponent(id)}`,
  inbox: (id) => id ? `#/inbox/${encodeURIComponent(id)}` : "#/inbox",
  waiting: item => item.run ? to.run(item.run, item.kind === 'patch_review' ? 'changes' : null) : item.project_id ? to.project(item.project_id) : null,
  machine: (name) => `#/machine/${encodeURIComponent(name)}`,
  jobs: (machine) => `#/jobs/${encodeURIComponent(machine)}`,
  project: (id) => `#/project/${encodeURIComponent(id)}`,
  session: (id) => `#/session/${encodeURIComponent(id)}`,
  shell: (id, reference) => `#/cli/${encodeURIComponent(id)}/shell/${reference}`,
  chat: (id, program, reference) => `#/chat/${encodeURIComponent(id)}/${program}${reference ? '/' + reference : ''}`,
  run: (id, tab) => `#/run/${encodeURIComponent(id)}${tab ? `/${tab}` : ""}`,
};

// A state is a word and a shape; its colour only repeats that.
const STATES = {
  queued: ["queued", "ring"], waiting: ["waiting", "ring"], starting: ["starting", "half"],
  running: ["running", "half"], succeeded: ["succeeded", "disc"], failed: ["failed", "cross"],
  timed_out: ["timed out", "cross"], cancelled: ["cancelled", "dash"], interrupted: ["interrupted", "bang"],
  orphaned: ["owner gone", "bang"], unknown: ["unknown", "query"],
  // Machines.
  available: ["available", "disc"], registered: ["never connected", "ring"], offline: ["offline", "dash"],
  unreachable: ["unreachable", "cross"], login_required: ["login required", "bang"], disabled: ["disabled", "dash"],
  expired: ["expired", "dash"], archived: ["not configured any more", "dash"],
  // Goals.
  active: ["active", "half"], paused: ["paused", "diamond"], met: ["met", "disc"], stopped: ["stopped", "dash"],
  // Sessions of Pi.
  compacting: ['compacting', 'compressCtx'],
  idle: ['idle', 'ring'], working: ['working', 'spinWork'], asking: ['asks you', 'diamond'], busy: ['busy', 'busyWait'],
  // What waits.
  verification_failed: ["check failed", "cross"], patch_review: ["patch to review", "diamond"],
  agent_failed: ["agent failed", "cross"], command_failed: ["command failed", "cross"],
  usage_reset: ["waits for usage reset", "ring"], goal_paused: ["goal paused", "diamond"],
  question: ["asks you", "diamond"], connection_lost: ["connection lost", "bang"], collection_partial: ["files missing", "bang"],
};
const TONES = { spinWork: 'live', compressCtx: 'live', busyWait: 'warn', half: "live", ring: "still", disc: "good", cross: "bad", bang: "warn", diamond: "warn", dash: "still", query: "still" };

function glyph(shape, extra = '') {
  const drawn = ['spinWork', 'compressCtx', 'busyWait'].includes(shape);
  return h('i', { class: `shape ${shape}${drawn ? ' drawn' : ''}${extra}`, 'aria-hidden': 'true' }, drawn && icon(shape));
}
export const sessionGlyph = status => glyph(STATES[status]?.[1] ?? (status === 'error' ? 'cross' : 'query'));
export function mark(shape, text, tone = TONES[shape]) {
  return h('span', { class: `state ${tone}` }, glyph(shape), h('span', null, text));
}
// A state this page does not know yet is shown as it came.
export const stateLabel = name => tr(STATES[name]?.[0] ?? (name ? String(name).replaceAll("_", " ") : "unknown"));
// The names that Pi, Claude Code, Codex and Antigravity have for the same work. They stay English, as in those apps.
const TOOLS = new Map([
  ["terminal", "Run", "bash shell command run_command command_execution"], ["file", "Read", "read read_file view_file"],
  ["rename", "Edit", "edit edit_file file_change multiedit replace_file_content"], ["rename", "Write", "write write_file write_to_file"],
  ["search", "Search", "grep grep_files"], ["search", "Find", "find find_files glob"], ["projects", "List", "ls"],
  ["search", "Search web", "web_search search_web websearch"],
  ["agents", "Subagent", "agent task spawn_agent subagent collab_tool_call"],
].flatMap(([glyph, label, names]) => names.split(" ").map((name) => [name, [glyph, label]])));
const tool = (name) => TOOLS.get(name.toLowerCase()) ?? [name.startsWith("oms") ? "agents" : "tool", name];
export const flat = (text) => clean(text).replace(/\s+/g, " ").trim();
/// A call of a tool in words: its drawing, its name, and what it works on.
export function step({ name = tr("Tool", "도구"), args }) {
  const all = clean(args ?? "");
  const what = name === "bash" ? all.replace(/^timeout: [\d.]+\n|\ntimeout: [\d.]+$/, "").trim().replace(/^command: /, "")
    : (["read", "edit", "write"].includes(name) && /^path: (.+)$/m.exec(all)?.[1]) || all.trim().replace(/\n+/g, " · ");
  return [...tool(name), flat(what)];
}
export const PHASES = { working: "작업 중", thinking: "생각 중", writing: "작성 중" };
/// What a worker said that it does, as such a step: the last is whether it failed. Null for plain words.
export function deed(text) {
  const [, mark, name, what] = /^([→✗]) (\S+) ?(.*)$/.exec(first(text)) ?? [];
  if (!name) return null;
  const nested = /^agent#(\d{1,2})\/(.+)$/.exec(name);
  if (nested) {
    const [glyph, label] = tool(nested[2]);
    const agent = tr(`Subagent ${nested[1]}`, `하위 에이전트 ${nested[1]}`);
    return [glyph, label === 'Subagent' ? agent : `${agent} · ${label}`, what, mark === '✗'];
  }
  const [glyph, label] = tool(name);
  return [glyph, label === 'Subagent' ? tr(label, '하위 에이전트') : label, what, mark === '✗'];
}
/// The same in one line of words.
export function doingNow(text) {
  const [, name, what, bad] = deed(text) ?? [];
  const said = first(text);
  return name ? [name, what, bad && tr("(failed)", "(실패)")].filter(Boolean).join(" ") : Object.hasOwn(PHASES, said) ? tr(said, PHASES[said]) : said;
}
/// What Pi is at now, for a list of sessions. Between two steps it only works.
function atWork(s) {
  if (sessionState(s) !== "working") return null;
  const [, name, what] = s.doing ? step(s.doing) : [];
  return h("span.doing", null, name ? [h("b", null, name), " ", what] : stateLabel("working"));
}
// Keep the full text in the disclosure, not in the collapsed transcript.
export const stepLine = (glyph, name, what, ...end) => [icon(glyph), h('b', null, name),
  h('span.what', null, what.length > 240 ? `${what.slice(0, 240)}…` : what), end];
export const stepRow = (head, ...body) => h('details.call.does', null, h('summary', null, head), body);
export const stepCode = (text, label) => h('div.call-text', null,
  h('pre', { tabindex:'0', role:'region', 'aria-label':label }, text),
  messageAction(tr(`Copy visible text: ${label}`, `보이는 내용 복사: ${label}`), 'copy', b => copyText(text,b)));
// The transcript owns its rows. Pi and CLI runs share one disclosure and failure count.
export function changeLink(attrs, label, detail) {
  return h('a.change-link', attrs, icon('branch'), h('span', null, label), detail && h('small', null, detail));
}
export function stepGroup(change) {
  const did = h('span.did'), at = h('span.at');
  let open = false, failures;
  const button = h('button', { type: 'button', 'aria-expanded': 'false', onclick: () => {
    open = !open;
    button.setAttribute('aria-expanded', String(open));
    change(open);
  } }, did, at);
  return { button, update(label, failed) {
    if (did.textContent !== label) did.textContent = label;
    if (failures === failed) return;
    failures = failed;
    at.replaceChildren(...(failed ? [mark('cross', tr(`${count(failed)} failed`, `${count(failed)}개 실패`))] : []));
  } };
}
export function stepLabel(ran, read, wrote, other, told, thought) {
  const named = [ran && `ran ${some(ran, 'command')}`, read && `read ${some(read, 'file')}`, wrote && `edited ${some(wrote, 'file')}`].filter(Boolean);
  const all = [...named, other && some(other, named.length ? 'other call' : 'tool call')].filter(Boolean).join(', ') || (told ? some(told, 'notice') : some(thought, 'thought'));
  return tr(all.charAt(0).toUpperCase() + all.slice(1),
    [ran && `명령 ${count(ran)}개 실행`, read && `파일 ${count(read)}개 읽음`, wrote && `파일 ${count(wrote)}개 수정`,
      other && `${named.length ? '다른 ' : ''}도구 호출 ${count(other)}개`].filter(Boolean).join(', ') || (told ? `알림 ${count(told)}개` : `생각 ${count(thought)}개`));
}

export function state(name, label = stateLabel(name)) {
  return mark(STATES[name]?.[1] ?? "query", label);
}

// A plan reset is only an opportunity to resume. Pausing does not stop the clock.
export function goalTime(g) {
  const paused = g.state === "paused", clock = now();
  const valid = at => Number.isSafeInteger(at) && at > 0 && at <= 8_640_000_000_000;
  const deadline = (paused || g.state === "active") && valid(g.deadline) && g.deadline;
  const reset = paused && valid(g.until) && g.until;
  const expired = deadline && deadline <= clock;
  const due = tr("Deadline", "마감"), plan = tr("Plan reset", "한도 초기화");
  const short = expired ? tr("Deadline passed", "마감 지남")
    : deadline ? `${due} ${stamp(deadline).slice(5, 16)}`
    : reset && reset > clock ? `${plan} ${stamp(reset).slice(5, 16)}` : "";
  const detail = [deadline && `${due} ${stamp(deadline)}`];
  if (expired) detail.push(paused ? tr("Deadline passed. Start a new goal.", "마감이 지났습니다. 새 목표가 필요합니다.")
    : tr("Deadline passed. Check the latest turn in Pi.", "마감이 지났습니다. Pi에서 마지막 턴을 확인하세요."));
  else if (reset && deadline && reset >= deadline) detail.push(tr("Plan reset is at or after the deadline.", "한도 초기화가 마감과 같거나 더 늦습니다."));
  else if (reset) detail.push(`${reset <= clock ? tr("Reset time passed", "초기화 시각 지남") : plan} ${stamp(reset)}`);
  return { short, detail: detail.filter(Boolean).join(" · "), expired: !!expired };
}

/// The colour of a state, as the class that gives it.
export const tone = (name) => TONES[STATES[name]?.[1] ?? "query"];

/// OMS connects to none of these.
export const CLOSED = ["disabled", "expired"];
/// A disabled machine is only listed: OMS does not try it, so it is not called offline.
export const omsState = (name) => (name === "disabled" ? h("span.quiet", null, tr("Inventory only", "목록 전용")) : state(name));

// What Tailscale listed of a device. That is not whether OMS can run something there.
const TAILSCALE = {
  online: ["online", "온라인", "disc", "good"], offline: ["offline", "오프라인", "dash"], unknown: ["unknown", "미확인", "query"],
  replaced: ["device replaced", "다른 기기로 바뀜", "bang"], unavailable: ["unavailable", "사용 불가", "query"], local: ["this computer", "이 컴퓨터", "disc"],
};
/// The stored word on a device and its age; a stale one loses its colour.
export function tailscale(t) {
  const [word, ko, shape, tone] = TAILSCALE[t.state] || TAILSCALE.unknown;
  if (typeof t.at !== "number") return mark("query", t.state === "unavailable" ? tr(word, ko) : tr("not checked", "확인 안 함"));
  return h("span.net", null, mark(shape, tr(word, ko), t.stale ? "still" : tone), t.stale && [" ", h("span.tag.warn", null, tr("stale", "오래된 정보"))],
    " ", h("span.quiet", null, tr("as of ", ""), when(t.at), tr("", " 기준")));
}

export const live = (run) => ["queued", "waiting", "starting", "running", "orphaned"].includes(run.status);

/// Whether this login may only look. As long as nobody has said, it is neither yes nor no.
export const reads = () => use("/overview").data?.read_only;

/// Says it to who hears the page, without a change to what is seen.
export const tell = (text) => { document.getElementById("said").textContent = text; };
export const today = () => stamp(Date.now() / 1000).slice(0, 10);
export const brief = all => all.startsWith(today()) ? all.slice(11, 16) : all.slice(0, 16);
export const clock = at => h('time', { title: stamp(at) }, brief(stamp(at)));
export const speaker = (name, at, extra, receipt) => h('p.who', null, h('b', null, name), ' ', at != null && clock(at), extra, receipt);
export const receipt = (text = '') => h('span.delivery-status', {title:text}, text);
export const messageAction = (name, image, click) => h('button.message-action', { type: 'button', title: tr(name), 'aria-label': tr(name),
  onclick: e => click(e.currentTarget) }, icon(image));
export async function copyText(text, button, say = tell) {
  let result;
  try {
    await navigator.clipboard.writeText(clean(text));
    say(tr('Copied to clipboard.', '복사했습니다.'));
    result = 'check';
  } catch {
    say(tr('Clipboard unavailable. Select the text to copy it.', '클립보드를 사용할 수 없습니다. 글을 선택해 복사하세요.'));
    result = 'alert';
  }
  if (button) {
    button.replaceChildren(icon(result));
    setTimeout(() => button.replaceChildren(icon('copy')), 1500);
  }
}

/// What is known of a project; the overview leaves out archived ones.
export function project(id) {
  const at = (path) => use(path).data?.projects?.find((p) => p.id === id);
  return id && (at("/overview") ?? at("/projects?all=1"));
}

export const note = (tone, ...text) => h("p", { class: `note ${tone}`, role: tone === "bad" ? "alert" : null }, text);

/// Loading, failed, stale and there are four different things to see.
export function part(r, draw) {
  if (!r.data && !r.error) return h("p.note.quiet.loading", { role: "status" }, tr("Loading\u2026", "불러오는 중\u2026"));
  const again = () => h("button", { type: "button", onclick: () => refresh(r.path) }, tr("Try again", "다시 시도"));
  if (!r.data) return h("div.failed", null, note("bad", tr("Could not load this: ", "불러오지 못했습니다: "), r.error.message, "."), again());
  // A lost connection is told once, for the whole page.
  if (!r.error || r.error.kind === "network") return draw(r.data);
  const old = typeof r.data.now === "number" ? tr(`This is from ${age(r.data.now)}.`, `${age(r.data.now)} 기준입니다.`) : "";
  return [h("div.failed", null, note("warn", tr("Could not refresh: ", "새로고침 실패: "), r.error.message, ". ", old), again()), draw(r.data)];
}

/// Whether the server says that it has no such thing: the core calls an unknown id a bad request.
export const unheard = (r) => !r.data && (r.error?.status === 404 || r.error?.status === 400);

/// How old a snapshot is. The server makes one within seconds of a change, and the page asks
/// once a minute: older than two minutes means that something is stuck.
const OLD = 120;
export function taken(data) {
  if (!data) return null;
  if (typeof data.snapshot_at !== "number") return h("span.quiet", null, tr("age unknown", "갱신 시각 미상"));
  const old = now() - data.snapshot_at > OLD;
  const text = tr(`${old ? "Old: " : ""}as of ${age(data.snapshot_at)}`, `${old ? "오래된 정보 · " : ""}${age(data.snapshot_at)} 기준`);
  return old ? mark("bang", text) : h("span.quiet", { title: stamp(data.snapshot_at) }, text);
}

export const title = (text, ...more) => h("div.title", null, h("h1", { tabindex: "-1" }, typeof text === "string" ? tr(text) : text), more);
export const section = (text, more, ...body) =>
  h("section", null, h("div.title", null, h("h2", null, typeof text === "string" ? tr(text) : text), more), body);
export const empty = (...text) => h("p.note.quiet", null, text);

const unfolded = new Map();
const MAX_FOLDS = 200;
export function unfold(key, open) {
  if (unfolded.size >= MAX_FOLDS && !unfolded.has(key)) unfolded.delete(unfolded.keys().next().value);
  unfolded.set(key, open);
}
/// A group below its heading, `open` until somebody folds or unfolds it. That holds until the page
/// is loaded anew, so who comes back from a row of it finds that row.
export const fold = (key, open, head, ...body) =>
  h("details.group", { "data-key": key, open: unfolded.get(key) ?? open },
    h("summary", { onclick: (e) => unfold(key, !e.currentTarget.parentNode.open) }, h("h2", null, head)), body);

/// A name, its value and its Korean name; a null value leaves the row out.
export const facts = (rows, cls) =>
  h("dl.facts", { class: cls }, rows.filter(([, v]) => v !== null && v !== undefined && v !== false).map(([name, value, ko]) =>
    h("div", { "data-key": name }, h("dt", null, tr(name, ko)), h("dd", null, value))));

/// A row of buttons of which one is chosen.
export const choice = (label, options, chosen, pick) =>
  h("div.choice", { role: "group", "aria-label": label }, options.map(([value, text]) =>
    h("button", { type: "button", "aria-pressed": String(value === chosen), onclick: () => pick(value) }, text)));

/// A table that becomes a list of named values on a narrow screen. Where `all` is false a phone
/// leaves out the columns of the class `more`.
export const table = (label, heads, rows, all) =>
  h("table.sheet", { class: all === false ? "lean" : "", "aria-label": label },
    h("thead", null, h("tr", null, heads.map(([head, cls]) => h("th", { class: cls, scope: "col" }, head)))),
    h("tbody", null, rows.map(({ key, cells }) => h("tr", { "data-key": key }, cells.map((cell, i) =>
      h(i ? "td" : "th", { class: heads[i][1], scope: i ? null : "row", "data-head": heads[i][0] }, h("div", null, cell)))))));

/// Two letters for a project: of its first two words, or of its only one.
function letters(name) {
  const words = clean(name ?? "").split(/[^\p{L}\p{N}]+/u).filter(Boolean).flatMap((w) => w.split(/(?<=\p{Ll})(?=\p{Lu})/u));
  const two = words.length > 1 ? words.slice(0, 2).map((w) => [...w][0]) : [...(words[0] ?? "?")].slice(0, 2);
  return two.join("").toUpperCase();
}
const HUES = 10;
/// The mark of a project, which is the same wherever it is named. Its colour goes by when OMS first
/// saw it, so that a new project and one that is archived change no other's.
const tiles = new WeakMap(); // One colour order per overview, not per project on every draw.
export function tile(id, name) {
  const { projects, known_projects: order } = use("/overview").data ?? {};
  if (projects && !tiles.has(projects)) {
    const names = new Map(projects.map((p) => [p.id, p.name]));
    tiles.set(projects, new Map((order ?? [...names.keys()]).map((id, i) => [id, { hue: `h${i % HUES}`, name: names.get(id) }])));
  }
  const item = tiles.get(projects)?.get(id);
  name ??= item?.name;
  const { hue, glyph } = projectStyle(id);
  return !name ? h("span.tile.plain", { "aria-hidden": "true" }, icon("projects"))
    : h("span.tile", { class: /^h\d$/.test(hue) ? hue : item?.hue, "aria-hidden": "true" }, ["projects", "terminal", "branch", "agents", "jobs", "file"].includes(glyph) ? icon(glyph) : letters(name));
}

// A display label only: a turn can still take a queued message during auto-compaction.
export const sessionState = (s) => s.compacting && s.state !== "asking" ? "compacting" : s.state;
export const canName = (s) => !s.twice && ["idle", "working"].includes(sessionState(s));
const SESSION_RANK = { asking: 0, working: 1, compacting: 1, busy: 2, idle: 3 };
const MAX_SESSIONS_PER_PROJECT = 12;

function sessionLabel(s, p) {
  const title = s.name?.trim() || gist(s.last?.text ?? "") || (!p ? tr("Untitled session", "이름 없는 세션") : s.terminal !== p.name && s.terminal) || tr("Conversation", "이름 없는 세션");
  return title.length > 80 ? `${title.slice(0, 79)}…` : title;
}
// A repeated title needs a visual cue, not the restrictions of a repeated session ID.
export function matchingTitles(rows, label) {
  const groups = Map.groupBy(rows, s => searchText(clean(label(s))));
  return new Set([...groups.values()].filter(group => group.length > 1).flat());
}
export function sessionItem(s, p, current, duplicate, draft, sessionMenu, pane = null, namesake = false) {
  const status = sessionState(s);
  const word = stateLabel(status), shape = STATES[status]?.[1] ?? 'query';
  const label = sessionLabel(s, p);
  const extra = (duplicate || namesake) && s.pid && `PID ${s.pid}`;
  const target = [pane?.number, label, extra].filter(Boolean).join(' · ');
  const pin = pinned(s.id), fresh = !current && unread(s);
  const aria = [pane?.number, label, extra, word, draft && tr("Draft"), pin && tr("Pinned", "고정"), fresh && tr("Unread", "읽지 않음")].filter(Boolean).join(", ");
  return h("li", { "data-key": `session:${s.id}:${s.pid}` },
    h("a.proj-session", { href: to.session(s.id), "data-state": known(status), title: aria,
      ...(!duplicate && !s.twice && s.boot && sessionMenu?.drag && sessionMenu.drag(s)),
      onclick: pane ? (e) => {
        if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button) return;
        e.preventDefault(); pane.select();
      } : null,
      "aria-current": current && !duplicate ? "page" : null, "aria-label": aria },
      glyph(shape, ` ${TONES[shape]} proj-session-dot`),
      h("span.proj-session-title", null, pane?.number && `${pane.number} · `, pin && "★ ", draft && h("small", null, tr("Draft"), " · "), fresh ? h("b", null, "● ", label) : label,
        extra && h('span.proj-session-meta.quiet', null, extra), atWork(s)),
      status === "asking" && h("span.badge", null, tr("asks you", "답변 필요")),
      status === "compacting" && h("span.proj-session-meta", null, word),
      pane?.project && h("span.split-project", { title: s.directory || pane.project }, pane.project)),
    !duplicate && !s.twice && sessionMenu && h("button.session-more", {
      type: "button", title: tr("Session actions"), "aria-label": `${tr("Session actions")}: ${target}`, "aria-haspopup": "dialog",
      "aria-expanded": String(sessionMenu.id === s.id), onclick: (event) => sessionMenu.open(s, label, event.currentTarget) }, icon("more")),
    !pane && !current && !duplicate && !s.twice && s.boot && sessionMenu?.split && h("button.session-split", {
      type: "button", title: tr("Open side by side", "나란히 열기"), "aria-label": `${tr("Open side by side", "나란히 열기")}: ${target}`,
      onclick: () => sessionMenu.split(s) }, "＋"));
}

/// Nested session links under a project: open for the active project or active sessions,
/// and folded compactly when there are multiple inactive ones.
function projectSessions(p, all = [], { activeProject, currentSessionId, hasDraft, sessionMenu, jump }) {
  if (!all.length) return null;

  const namesakes = matchingTitles(all, s => sessionLabel(s, p));
  const current = (s) => activeProject && s.id === currentSessionId;
  const rank = (s) => pinned(s.id) ? -1 : unread(s) && s.state === "idle" ? 2 : SESSION_RANK[sessionState(s)] ?? 2;
  const sorted = all.toSorted((a, b) => rank(a) - rank(b) || (b.last?.at ?? 0) - (a.last?.at ?? 0));
  const shown = sorted.slice(0, MAX_SESSIONS_PER_PROJECT);
  const here = sorted.find(current);
  if (here && !shown.includes(here)) shown[shown.length - 1] = here;
  const active = (s) => current(s) || pinned(s.id) || unread(s) || sessionState(s) !== "idle" || hasDraft?.(s.id);
  const idle = shown.filter((s) => !active(s));
  const direct = shown.filter(active);
  const n = activeProject ? 3 : 0;
  direct.push(...idle.splice(0, idle.length <= n + 1 ? idle.length : n));
  const hidden = all.length - shown.length;
  const key = `sessions-${direct.length ? "more" : "fold"}:${p?.id ?? 'unassigned'}`;
  const list = (rows) => h("ul.proj-sessions", { "aria-label": p ? tr(`Sessions in ${p.name}`, `${p.name}의 세션`) : tr('Other sessions', '기타 세션') }, rows.map((s) =>
    sessionItem(s, p, current(s), all.some((other) => other !== s && other.id === s.id), hasDraft?.(s.id), sessionMenu, null, namesakes.has(s))));
  return [direct.length > 0 && list(direct),
    idle.length > 0 && h("details", { class: direct.length ? "proj-sessions-more" : "proj-sessions-fold", "data-key": key, open: unfolded.get(key) },
      h("summary", { onclick: (e) => unfold(key, !e.currentTarget.parentNode.open) },
        direct.length ? tr(`More sessions (${count(idle.length)})`, `세션 더 보기 (${count(idle.length)})`) : tr(some(idle.length, "idle session"), `대기 세션 ${count(idle.length)}개`)), list(idle)),
    hidden > 0 && (p ? h("a.proj-sessions-all", { href: to.project(p.id) }, tr(`${count(hidden)} more on project page`, `프로젝트 페이지에 ${count(hidden)}개 더 있음`))
      : h('button.proj-sessions-all', { type: 'button', onclick: jump }, tr('Find session', '세션 찾기')))];
}

const FOLDS = "oms-projs-collapsed";
const collapsed = new Set();
let activeOnly = false;
try {
  const raw = localStorage.getItem(FOLDS);
  const ids = raw && raw.length <= 24000 && JSON.parse(raw);
  if (Array.isArray(ids)) for (const id of ids.slice(-100)) if (typeof id === "string" && id && id.length <= 200) collapsed.add(id);
} catch { /* private browsing or a broken value */ }
export function keepCollapsedProjects() {
  try { localStorage.setItem(FOLDS, JSON.stringify([...collapsed].slice(-100))); } catch { /* in memory only */ }
}

function activity(p, list) {
  const runs = p.now?.counts?.running || 0;
  const by = Map.groupBy(list, sessionState);
  const labels = [...by].map(([state, items]) => tr(`${items.length} ${known(state)}`, `${stateLabel(state)} ${items.length}개`));
  if (runs) labels.push(tr(some(runs, "run"), `실행 ${runs}건`));
  const status = ['asking', 'busy', 'compacting', 'working'].find(key => by.has(key));
  const shape = status ? STATES[status][1] : runs ? 'half' : 'ring';
  const label = labels.join(", ");
  return h("span.proj-status", { title: label, "aria-label": label }, glyph(shape, ` ${TONES[shape]}`), list.length);
}

export const terminalLabel = slot => slot ? tr(`Terminal ${slot}`, `터미널 ${slot}`) : tr('Terminal','터미널');

export function cliHref({shell, terminal, project, reference, program}) {
  return shell ? to.shell(project, reference) : terminal ? `#/cli/${project}/${program}/${reference}` : to.chat(project, program, reference);
}

/// Web chats share Pi's sidebar. Existing interactive processes keep explicit terminal links.
export function cliItem(app, number, select, active, menu) {
  const { project, program, reference, shell } = app;
  const plain = shell && program === 'shell';
  const name = plain ? terminalLabel(app.slot) : cliNames.get(program);
  const href = cliHref(app);
  const title = app.title || name, state = reference && !plain ? app.state : null;
  const shape = STATES[state]?.[1];
  const label = tr('Session actions');
  return h('li', { 'data-key':href }, h('a.proj-session', { href, title:[title, title !== name && name, state && stateLabel(state)].filter(Boolean).join(' · '),
    'data-state':state, 'aria-label':[title, title !== name && name, state && stateLabel(state)].filter(Boolean).join(', '),
    'aria-current':(active ?? location.hash === href) ? 'page' : null,
    ...(menu?.drag && !shell && !app.terminal && reference ? menu.drag(app) : {}),
    onclick:select && (e => {
      if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey || e.button) return;
      e.preventDefault(); document.querySelector('#switcher:popover-open')?.hidePopover(); select();
    }) }, !shell && shape ? glyph(shape, ` ${TONES[shape]} proj-session-dot`) : icon('terminal'), h('span.proj-session-title', null, number && `${number} · `, app.pin && '★ ', title,
    (!plain && shell || title !== name) && h('span.doing', null, [shell && terminalLabel(app.slot), title !== name && name, state === 'working' && stateLabel(state)].filter(Boolean).join(' · ')))),
    menu && !shell && reference && h('button.session-more', {type:'button', title:label, 'aria-label':`${label}: ${title}`, 'aria-haspopup':'dialog',
      'aria-expanded':String(menu.id === href), onclick:e => menu(app, e.currentTarget, title)}, icon('more')));
}

/// The projects in the sidebar; `current` is the one that the page is about.
export function sidebar(projects = [], current = null, session = false, currentSessionId = null, add = null) {
  const open = new Map(), live = new Set();
  const programs = Map.groupBy((add?.programs ?? []).filter(x => cliNames.has(x.program) || (x.shell && x.program === 'shell'))
    .sort((a,b) => (a.slot || 0) - (b.slot || 0)), x => x.project);
  for (const id of programs.keys()) live.add(id);
  for (const s of use("/sessions").data?.sessions ?? []) {
    if (!s?.id) continue;
    live.add(s.project_id);
    // Shared panes already have a row, but their projects still have open sessions.
    if (add?.panes?.has(s) && add.sharedIds?.has(s.id)) continue;
    if (!open.has(s.project_id)) open.set(s.project_id, []);
    open.get(s.project_id).push(s);
  }
  const active = projects.filter(p => p.id === current || live.has(p.id) || p.waiting > 0 || p.now?.counts.running > 0 || p.now?.counts.waiting > 0);
  const visible = activeOnly && active.length ? active : projects;
  const groups = Map.groupBy(visible, (p) => p.pinned ? "Pinned" : p.id !== current && p.idle_temporary === true && !live.has(p.id) ? "Temporary" : "Other");
  const byName = Map.groupBy(projects, (p) => p.name);
  const byId = new Set(projects.map(p => p.id));
  const ids = projects.filter((p) => open.has(p.id) || programs.has(p.id)).map((p) => p.id);
  const fold = (keys, close) => {
    for (const id of keys) {
      collapsed.delete(id);
      if (close(id)) collapsed.add(id);
    }
    while (collapsed.size > 1000) collapsed.delete(collapsed.values().next().value);
    keepCollapsedProjects();
    add?.redraw?.();
  };
  const expand = ids.every((id) => collapsed.has(id));
  const action = (glyph, label, onclick) => h("button.projs-act", { type: "button", "data-key": glyph === "current" ? glyph : "fold", title: label, "aria-label": label, onclick }, icon(glyph), h("span.sr-only", null, label));
  const header = projects.length > 0 && h("header.projs-head", { "data-key": "projs-head" },
    h("span.projs-title", null, tr("Projects"), h("span.num", null, count(visible.length))),
    ids.length > 1 && ids.includes(current) && action("current", tr("Current only", "현재만"), () => fold(ids, (id) => id !== current)),
    (activeOnly || (active.length > 0 && active.length < projects.length)) && h("button.projs-filter", {
      type: "button", "data-key": "active", "aria-pressed": String(activeOnly), title: tr("Current project, open sessions, running or queued jobs and decisions", "현재 프로젝트 · 열린 세션 · 실행 중 · 작업 대기 · 결정 대기"),
      onclick: () => { activeOnly = !activeOnly; add?.redraw?.(); },
    }, active.length ? tr("Active", "활성") : tr("Active 0 · All shown", "활성 0 · 전체 표시")),
    ids.length > 0 && action(expand ? "unfoldAll" : "foldAll", expand ? tr("Expand all", "모두 펼치기") : tr("Collapse all", "모두 접기"), () => fold(ids, () => !expand)));
  const onSession = Boolean(session || currentSessionId);
  const link = (p) => {
    const list = open.get(p.id) ?? [];
    const activeProject = p.id === current;
    const group = add?.nested?.get(p.id);
    const rest = group ? list.filter((s) => !add.panes.has(s)) : list;
    const apps = programs.get(p.id);
    const any = list.length > 0 || !!apps;
    const shut = any && collapsed.has(p.id);
    const cls = [activeProject && "here", any && "has-sessions", shut && "is-collapsed"].filter(Boolean).join(" ") || null;
    const above = apart(p, byName.get(p.name));
    const runs = p.now?.counts?.running;
    const running = runs > 0 && tr(`${some(runs, "run")} in this project · agents and local or remote jobs starting, running or no longer tracked. Excludes queued work and Pi sessions.`,
      `프로젝트 작업 ${count(runs)}개 · 시작 중, 실행 중 또는 추적이 끊긴 에이전트와 로컬·원격 작업입니다. 대기 작업과 Pi 세션은 제외합니다.`);
    return h("div", { "data-key": p.id, class: cls },
      h("a.proj-link", { href: to.project(p.id), title: p.root, "aria-current": !activeProject ? null : onSession ? "true" : "page" },
        tile(p.id, p.name), h("span", null, p.name ?? known(""), above && h("small", null, ` ${above}`)),
        running && h("span.proj-runs.num", { title: running, "aria-label": running }, icon("jobs"), count(runs)),
        shut && list.length > 0 && activity(p, list), p.waiting ? h("span.badge.num", { "aria-label": tr(`${p.waiting} waiting`, `결정 필요 ${p.waiting}건`) }, p.waiting) : null),
      any && h("button.proj-toggle", { type: "button", "data-key": "toggle", "aria-expanded": String(!shut),
        "aria-label": tr(`${shut ? "Expand" : "Collapse"} sessions for ${known(p.name)}`, `${known(p.name)} 세션 ${shut ? "펼치기" : "접기"}`), onclick: () => fold([p.id], () => !shut) }, icon("down")),
      add?.start && canOpenPi(p) && h("button.proj-add", { type: "button", "data-key": "add", title: tr("New session", "새 세션"),
        "aria-label": tr(`New session in ${known(p.name)}`, `${known(p.name)}에 새 세션`), "aria-disabled": add.busy ? "true" : null,
        onclick: add.busy ? null : () => add.start(p) }, "+"),
      !shut && apps && h('ul.proj-sessions', null, apps.map(app => cliItem(app, null, null, null, add.appMenu))),
      !shut && group,
      !shut && projectSessions(p, rest, { activeProject, currentSessionId, hasDraft: add?.hasDraft, sessionMenu: add?.sessionMenu }));
  };
  const away = groups.get("Temporary");
  // A Pi outside the project list still has a live conversation and its own actions.
  const unassigned = [...open].filter(([id]) => !byId.has(id)).flatMap(([, rows]) => rows);
  return h("nav.projs", { "aria-label": tr("Projects") }, header,
    ["Pinned", "Other"].map((name) => groups.has(name) && [groups.has("Pinned") && h("span.projs-group", { "data-key": `group:${name}` }, tr(name, name === "Pinned" ? "고정" : "기타")), groups.get(name).map(link)]),
    away && h("details", { "data-key": "temporary" }, h("summary", null, tr(`Temporary (${away.length})`, `임시 (${away.length})`)), away.map(link)),
    unassigned.length > 0 && h('div', { 'data-key': 'unassigned-sessions' },
      h('span.projs-group', null, tr('Other sessions', '기타 세션')),
      projectSessions(null, unassigned, { activeProject: unassigned.some(s => s.id === currentSessionId), currentSessionId,
        hasDraft: add?.hasDraft, sessionMenu: add?.sessionMenu, jump: add?.jump })));
}

// An ID can outlive its Pi, and two live processes can share it.
export function sameSession(s, sessions) {
  if (!s.id || s.twice) return null;
  const matches = sessions?.filter(n => n.id === s.id);
  if (matches?.length !== 1) return null;
  const [n] = matches;
  return !n.twice && n.boot === s.boot && n.pid === s.pid && n.project_id === s.project_id ? n : null;
}

/// Search a snapshot: live updates must not move the selection underneath Enter.
export function quickSwitch(dialog, links, projects = [], sessions = [], hasDraft, { recent = [], current, visitSession, commands = [], programs = [], shelf, available = true, stale = false, latest = () => sessions } = {}) {
  const names = new Map(projects.map((p) => [p.id, p.name]));
  let scope = "all";
  const attention = h("small"), total = h("small.jump-total", { role: "status" });
  const filters = [["all", tr("All", "전체")], ["recent", tr("Recent", "최근")], ["attention", tr("Unread or asking", "안 읽음·질문")],
    ["busy", tr("Active", "진행 중")], ["draft", tr("Drafts", "초안")], ["pin", tr("Pinned", "고정")]];
  const asking = sessions.filter(s => s.state === 'asking' && !s.twice);
  const next = visitSession && asking.length ? asking[(asking.findIndex(s => s.id === current) + 1) % asking.length] : null;
  const notice = h('small.jump-notice', { role: 'status' });
  if (commands.length || shelf || next) filters.push(["command", tr("Tools", "도구")]);
  const choices = [
    ...sessions.toSorted((a, b) => pinned(b.id) - pinned(a.id) || (b.last?.at ?? 0) - (a.last?.at ?? 0)).map((s) => ({
      href: to.session(s.id), name: s.name?.trim() || gist(s.last?.text ?? "") || s.terminal || tr("Conversation", "이름 없는 세션"),
      detail: [pinned(s.id) && tr("Pinned", "고정"), unread(s) && tr("Unread", "읽지 않음"), hasDraft?.(s.id) && tr("Draft"), names.get(s.project_id) || s.directory].filter(Boolean).join(" · "),
      id: s.id, session: s, recent: recent.includes(s.id), attention: s.state === "asking" || unread(s),
      busy: ["working", "compacting", "busy"].includes(sessionState(s)), draft: hasDraft?.(s.id), pin: pinned(s.id),
      status: sessionState(s), image: "sessions", other: `session ${s.model ?? ""} ${s.id} ${s.terminal ?? ""} ${s.last?.text ?? ""}`,
    })),
    ...programs.map((a) => {
      const appName = cliNames.get(a.program) ?? tr("Terminal", "터미널");
      const href = a.terminal ? (a.shell ? to.shell(a.project, a.reference) : `#/cli/${encodeURIComponent(a.project)}/${a.program}/${a.reference}`) : to.chat(a.project, a.program, a.reference);
      const st = a.state || "unknown";
      return {
        href, name: a.title || appName,
        detail: [appName, a.terminal && tr("Terminal", "터미널"), a.direct && tr("Direct", "직접"), a.pin && tr("Pinned", "고정"), names.get(a.project) || a.project].filter(Boolean).join(" · "),
        busy: ["working", "compacting", "busy"].includes(st), pin: !!a.pin, status: st,
        image: a.terminal ? "terminal" : "agents", other: `${a.program} ${appName} ${a.reference}`,
      };
    }),
    ...(shelf ? [{ image: 'file', name: tr('Manage drafts', '초안 관리'), other: 'Manage drafts', detail: shelf.detail, command: true, draft: shelf.extra, run: shelf.run }] : []),
    ...(next ? [{ image: 'sessions', name: tr('Next question', '다음 답변 필요'), detail: next.name || next.id,
      command: true, session: next, other: 'Next question', run: () => visitSession(next.id) }] : []),
    ...commands.map(([image, name, run, detail]) => ({ image, name: tr(name), other: name, command: true, run, detail })),
    ...links.map(([href, name, key]) => ({ href, name: tr(name), other: name, detail: tr("Page", "페이지"), key, image: name === "Overview" ? "home" : name.toLowerCase() })),
    ...projects.map((p) => ({ href: to.project(p.id), name: known(p.name), detail: p.root || "Project", image: "projects", other: "project" })),
  ];
  for (const c of choices) c.title = searchText(clean(c.name));
  const titles = Map.groupBy(choices.filter(c => c.id), c => c.title);
  for (const c of choices) {
    if (c.id && (c.session.twice || titles.get(c.title).length > 1)) {
      const s = c.session;
      c.detail = [s.twice && tr('Duplicate ID', '중복 ID'), s.pid ? `PID ${s.pid}` : s.id, c.detail, s.model].filter(Boolean).join(' · ');
    }
    if (c.id && c.id === current) c.detail = [tr("Current", "현재"), c.detail].filter(Boolean).join(" · ");
    c.search = searchText(clean([c.title, c.detail, c.status, c.other].join(" ")));
  }
  quickList(dialog, {
    label: tr("Quick switch"), placeholder: tr("Search OMS…", "OMS 검색…"), emptyText: tr("No matches. Change the filter or search.", "결과가 없습니다. 필터나 검색어를 바꿔보세요."),
    tools(refresh) {
      const name = tr("Filter results", "결과 필터");
      const choose = (key) => {
        scope = key;
        compact.value = key;
        buttons.forEach((button, i) => button.setAttribute("aria-pressed", String(filters[i][0] === scope)));
        refresh();
      };
      const compact = h("select", { "aria-label": name, onchange: () => choose(compact.value) },
        filters.map(([value, label]) => h("option", { value }, label)));
      const buttons = filters.map(([key, label]) => h("button", { type: "button", "data-scope": key,
        "aria-pressed": String(scope === key), onclick: () => choose(key) }, label, key === "attention" && attention));
      return h("div.jump-filters", { role: "group", "aria-label": name }, buttons, compact, total, notice);
    },
    search(query) {
      const words = query.split(/\s+/).slice(0, 12);
      notice.textContent = !available ? tr('Session list unavailable. Reopen after connecting.', '세션 목록을 불러오지 못했습니다. 연결 후 다시 여세요.')
        : stale ? tr('Showing saved session status. Reopen after reconnecting.', '마지막 세션 상태입니다. 다시 연결한 뒤 열어 주세요.') : '';
      // Searching for “draft” still puts the actual chat before the management command.
      const rank = (c) => c.id && searchText(c.id) === query ? -1 : c.title === query ? 0 : c.run === shelf?.run && c.command ? 3 : c.title.startsWith(query) ? 1 : c.title.includes(query) ? 2 : 3;
      const order = (c) => c.id === current ? recent.length : recent.indexOf(c.id);
      const hits = choices.filter((c) => words.every((w) => c.search.includes(w)));
      const waiting = hits.filter((c) => c.attention).length;
      attention.hidden = !waiting;
      attention.textContent = waiting ? count(waiting) : "";
      const matches = scope === "all" ? hits : hits.filter((c) => c[scope]);
      const n = count(matches.length);
      total.className = matches.length <= 40 && (matches.length || !hits.length) ? "jump-total brief" : "jump-total";
      total.textContent = matches.length > 40 ? tr(`First 40 of ${n} · Refine search`, `${n}건 중 첫 40건 · 검색어를 더 입력하세요`)
        : !matches.length && hits.length ? tr(`${count(hits.length)} in All`, `전체에서 ${count(hits.length)}건`) : tr(some(matches.length, 'result'), `결과 ${n}건`);
      return matches.sort((a, b) => rank(a) - rank(b) || (scope === "recent" ? order(a) - order(b) : 0)).slice(0, 40);
    },
    render: (c) => [icon(c.image), h("span", null, h("b", null, c.name), h("small", null, c.detail)), c.status ? state(c.status) : c.key && h("kbd", null, `g ${c.key}`)],
    valid(c) {
      if (!c.session) return true;
      const now = sameSession(c.session, latest());
      if (now && (!c.command || now.state === 'asking')) return true;
      notice.textContent = c.session.twice ? tr('Open in two Pi processes. Close one in Pi.', 'Pi 두 곳에서 열려 있습니다. 한쪽을 닫아 주세요.')
        : now ? tr('Question ended. Reopen to update.', '질문이 끝났습니다. 다시 열어 주세요.')
        : tr('Session changed or ambiguous. Reopen to update.', '세션이 바뀌었거나 구분할 수 없습니다. 다시 열어 주세요.');
      return false;
    },
    open: (c) => {
      if (c.command) c.run();
      else if (c.id && visitSession) visitSession(c.id);
      else location.hash = c.href;
    },
  });
}

/// The keyboard and focus rules are the same for switching pages and finding messages.
export function quickList(dialog, { label, placeholder, emptyText, search, render, open, tools, valid }) {
  dialog.setAttribute("aria-label", label);
  let at = 0, matches = [];
  const list = h("div.quick-list", { id: "destinations", role: "listbox", "aria-label": label });
  // Native dialog dismissal restores focus, but not always the caret of a multiline draft.
  const field = document.activeElement?.closest?.(".write textarea");
  const caret = field && [field.selectionStart, field.selectionEnd, field.selectionDirection];
  const close = () => {
    dialog.close();
    if (field && document.activeElement === field) field.setSelectionRange(...caret);
  };
  const go = (c) => {
    if (valid && !valid(c)) return;
    close(); open(c, searchText(input.value.trim()));
  };
  const select = (index) => {
    list.children[at]?.setAttribute("aria-selected", "false");
    at = index;
    const option = list.children[at];
    if (!option) return input.removeAttribute("aria-activedescendant");
    input.setAttribute("aria-activedescendant", option.id);
    option.setAttribute("aria-selected", "true");
    option.scrollIntoView?.({ block: "nearest" });
  };
  const empty = h("p.quiet", { role: "status" }, emptyText);
  const filter = () => {
    const query = searchText(input.value.trim());
    matches = search(query);
    list.replaceChildren(...matches.map((c, i) => h("div.destination", { id: `dest-${i}`, role: "option", onclick: () => go(c) }, render(c, query))));
    empty.hidden = !!matches.length;
    list.hidden = !matches.length;
    input.setAttribute("aria-expanded", String(!list.hidden));
    select(0);
  };
  const input = h("input", { type: "search", role: "combobox", value: "", maxlength: 200, autocomplete: "off", spellcheck: "false",
    "aria-label": label, placeholder, "aria-controls": list.id, "aria-autocomplete": "list",
    oninput: filter, onkeydown: (e) => {
      if (e.isComposing || e.keyCode === 229 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      // A native search field consumes Escape to clear the query instead of closing the dialog.
      if (e.key === "Escape") { e.preventDefault(); close(); return; }
      if (!matches.length) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") select((at + (e.key === "ArrowDown" ? 1 : -1) + matches.length) % matches.length);
      else if (e.key === "Enter" && !e.repeat) go(matches[at]);
      else return;
      e.preventDefault();
    } });
  dialog.replaceChildren(h("div.quick-head", null, icon("search"), input,
    h("button", { type: "button", "aria-label": tr("Close"), onclick: close }, icon("close"))),
    tools?.(() => { filter(); input.focus(); }), list, empty,
    h("div.quick-hint", null, tr("↑ ↓ Navigate · Enter Open · Esc Close", "↑ ↓ 이동 · Enter 열기 · Esc 닫기")));
  filter();
  dialog.showModal();
  input.focus();
}

/// One thing in a list: a mark, what it is, less important facts below, and how it stands at the right.
export function line(what, attrs, { lead, text, meta, side }) {
  return h(what, attrs, lead, h("span.body", null, h("span.what", null, text),
    h("span.meta", null, [meta].flat(2).filter(Boolean).map((m) => (m instanceof Node ? m : h("span", null, m))))), h("span.side", null, side));
}

/// The name that a job was given, or else what it runs without the options before it.
export const jobName = (j) => /(?:^|\s)(?:--job-name[= ]|-J ?)([^\s-]\S*)/.exec(j.task ?? "")?.[1]
  || (first(j.task) || "").replace(/^(?:-\S+\s+)+/, "").replace(/^[-\u2026]\S*$/, "") || (j.job ? `Job ${j.job}` : j.id);
const sentence = (text) => clean(text).replace(/^./u, (c) => c.toUpperCase());
const WHY = [[/^waits: /, "대기 사유: "], [/^never started/, "시작하지 못함"], [/\bexit (\d+)$/, "종료 코드 $1"], [/^last heard: /, "마지막 상태: "],
  [/^on hold, not checked$/, "보류 중 · 확인하지 않음"], [/^sent, not known whether it started$/, "제출함 · 시작 여부 미확인"], [/^ended, result unknown$/, "종료됨 · 결과 미확인"]];
export const jobWhy = (why) => tr(sentence(why), WHY.reduce((text, [from, to]) => text.replace(from, to), clean(why)));
/// Why a run failed. Only how a command ended is OMS's own wording: the rest stays as it came.
export const failWhy = (why) => tr(why, why.replace(/(^| with )exit code (\d+)$/, (_, slurm, code) => `${slurm && ", "}종료 코드 ${code}`));
/// What Slurm shows of a job, or what OMS says since it was asked to cancel it.
export const slurmState = (state) => tr(clean(known(state)), clean(known(state)).replace(/^cancel requested; (?:Slurm still shows (.+)|nobody could check yet)$/, (_, now) => `취소 요청됨 · ${now ? `Slurm 상태 ${now}` : "아직 확인하지 못함"}`));
/// A limit is named by its length.
export const limitName = (name) => tr(name, name.replace(/(^|-|(?<=· ))(?:weekly|(\d+)([hd]))(?=$| )/i, (_, dash, n, unit) => (dash && " ") + (n ? n + (unit === "h" ? "시간" : "일") : "주간")));
/// What OMS started on other machines, as it last heard, with the reason where one waits or failed.
const jobRow = (j, project) => line("a.row.job", { href: to.run(j.id), "data-key": j.id }, {
  lead: tile(j.project_id), text: h("b", null, jobName(j)),
  meta: [project && h('span', { title: project }, project), h("span.name", { title: j.machine }, j.machine),
    j.job && !j.why?.includes(`job ${j.job}`) && tr(`job ${j.job}`, `작업 ${j.job}`), h("span", null, tr('sent ', '제출 '), when(j.started_at)),
    j.live && h("span.seen", null, tr('seen ', '기록 '), when(j.seen_at)), j.why && h("span.why", null, jobWhy(j.why))],
  side: state(j.phase),
});
export function jobLimit({ jobs, jobs_total: total, jobs_live: live }) {
  if (!(total > jobs.length)) return null;
  const missing = live - jobs.filter(j => j.live).length;
  return h("p.note.quiet", null, tr(`Loaded ${count(jobs.length)} of ${count(total)} saved jobs.`, `저장된 작업 ${count(total)}개 중 ${count(jobs.length)}개 불러옴.`),
    missing > 0 && h("strong", null, " ", tr(`${some(missing, "unfinished job")} not shown.`, `미종료 작업 ${count(missing)}개가 더 있습니다.`)));
}
export const jobTable = (jobs, names) => h("div.rows", null, jobs.toSorted((a, b) => Boolean(b.live) - Boolean(a.live)).map(j => jobRow(j, names?.get(j.project_id))));

/// How a machine stood when OMS last heard of it. An answer from then says nothing of now, and
/// Tailscale is named only where it came later and speaks against it.
export function stands({ state: name, last, tailscale: t }) {
  const at = typeof last?.at === "number" && when(last.at);
  const against = { offline: tr("offline on Tailscale ", "Tailscale 오프라인 "), replaced: tr("another device has its Tailscale name ", "Tailscale 이름이 다른 기기에 할당됨 ") }[t?.state];
  return h("span.stands", null, last?.state === "available" ? mark("ring", [tr("answered ", "응답 "), at]) : [state(name), at && [" ", at]],
    against && !(t.at <= last?.at) && [", ", against, typeof t.at === "number" && when(t.at)]);
}

/// The nodes and partitions of a cluster that take no job, as of the last look.
export const ill = (m, dated = true) => m.off?.length > 0 && h("span.off", null, m.off.join("; "), dated && [", ", when(m.looked_at)]);

/// The beginning of a text without its marks, on one line.
export const gist = (text) => clean(text).replace(/\[([^\]\n]{1,200})\]\([^)\s]{1,500}\)/g, "$1").replace(/[*`#>|]+/g, "").replace(/\s+/g, " ").trim().slice(0, 220);
/// What was last said, by whom.
export const lastly = (s) => s.last && [s.last.kind === "user" && h("span.quiet", null, tr("You: ", "나: ")), gist(s.last.text)];
export const model = (s) => h("span", { title: known(s.model) }, String(known(s.model)).split("/").at(-1));

/// An open conversation of Pi, with the name of its project where the page does not say it.
export const sessionRow = (s, where, split, namesake = false) => line("a.row.session", { class: `${where ? "" : "alone"}${split?.picked ? " picked" : ""}`, href: to.session(s.id), onclick: split?.onclick, "data-key": `${s.id} ${s.pid}`, title: s.directory }, {
  lead: where && tile(s.project_id, where),
  text: [h("b", null, split?.number && `${split.number} · `, s.name || where || tr("Conversation", "이름 없는 세션")), (s.name || !where) && where && h("span.quiet", null, ` ${where}`)],
  meta: [namesake && s.pid && `PID ${s.pid}`, split?.chip, s.doing && atWork(s) || s.last && h("span.last", null, lastly(s)), model(s), !split && s.terminal && tr(`terminal ${s.terminal}`, `터미널 ${s.terminal}`)],
  side: [state(sessionState(s)), s.last?.at > 0 && h("span.age", null, when(s.last.at))],
});
/// Whether Pi can be started in the directory of a project.
export const opens = (p) => p?.presence === "here" && !p.replaced;
export const canOpenPi = (p) => opens(p) && !p.archived && reads() === false;
/// A session of OMS in tmux that does not answer to the web.
export const unreached = (o) => h("p.note.quiet", { "data-key": o.terminal }, h("b", null, o.terminal), tr(" is not reachable from here: type /reload in it, or open it with ", "에 여기서 연결할 수 없습니다. 그 터미널에서 /reload를 입력하거나 다음 명령으로 여세요: "), h("code", null, `oms --session ${o.terminal}`), ".");

/// The way to pi-mobile, for a project in which Pi is open and where there is one.
export function mobile(project) {
  const pi = project?.now?.sessions.length ? use("/pi").data : null;
  return pi?.answers && pi.url ? phone() : null;
}
export function phone() {
  const said = (...text) => h("p.note.quiet", null, text);
  return part(use("/pi"), (pi) => {
    if (!pi.installed) return said(tr("To talk to Pi from here, add pi-mobile: ", "여기서 Pi와 대화하려면 pi-mobile을 추가하세요: "), h("code", null, "scripts/install.sh --with mobile"), tr(", then /remote in Pi.", " 실행 후 Pi에서 /remote를 입력하세요."));
    if (!pi.answers) return said(tr("No Pi session shares itself now. Type /remote in Pi.", "지금 공유 중인 Pi 세션이 없습니다. Pi에서 /remote를 입력하세요."));
    if (!pi.url) return said(tr("/remote in Pi shows its address. OMS did not find it when oms web started.", "주소는 Pi에서 /remote로 볼 수 있습니다. oms web을 시작할 때 찾지 못했습니다."));
    return [h("a", { href: pi.url, target: "_blank", rel: "noopener noreferrer" }, tr("Pi on the phone and in the browser (lists all sessions)", "휴대폰과 브라우저의 Pi (모든 세션 표시)")),
      said(tr("A browser must be paired there once: /remote pair. One session can be left out of the list.", "브라우저는 그곳에서 한 번 연결해야 합니다: /remote pair. 세션 하나를 목록에서 뺄 수도 있습니다."))];
  });
}

export const first = (text) => clean(text || "").trim().split("\n", 1)[0].slice(0, 300);

export function took(run) {
  if (typeof run.started_at !== "number") return null;
  if (typeof run.finished_at === "number") return span(run.finished_at - run.started_at);
  return live(run) ? span(now() - run.started_at) : known("");
}

/// What became of the patch of a run, or null without one.
export function decision(run) {
  const said = run.verdict?.replaceAll("_", " ");
  // Of a selection the core keeps no time of applying: the rest is still open.
  if (run.partially_applied) return said ? `${said}, partly applied` : "partly applied";
  if (run.applied_at) return "applied";
  if (said) return said;
  return !run.patch ? null : run.status === "succeeded" ? "patch not decided" : "partial patch";
}

/// A run that ended well while its check did not is no success to look at.
export const runStatus = (run) => run.status === "succeeded" && run.verified && !run.verified.passed ? "verification_failed" : run.status;
export const outcome = (run) => state(runStatus(run));

/// Not an agent, but a command here or on another machine.
export const command = (run) => run.action === "job" || run.action === "remote";

export function agentModel(run) {
  const { provider, served_model: served, model } = run;
  const source = served ? tr("reported", "보고됨") : model ? tr("selected", "선택됨") : null;
  return h("span.agent-model", null,
    h("b.agent-provider", null, known(provider)), " · ", known(served || model),
    source && h("span.quiet", null, ` (${source})`),
    served && model && model !== served && h("span.agent-selected.quiet", null, tr(`Selected: ${model}`, `선택한 모델: ${model}`)));
}

const DECIDED = { accepted: "승인됨", rejected: "거절됨", applied: "적용됨", "partly applied": "일부 적용됨", "patch not decided": "패치 미결정", "partial patch": "부분 패치" };
export const decided = (run) => decision(run)?.split(", ").map((word) => tr(word, DECIDED[word])).join(", ");
export const patchLabel = run => run.undecided ? tr("patch to review") : decided(run);
export function runRow(run) {
  const isCommand = command(run);
  const said = patchLabel(run);
  const machine = run.remote?.machine;
  const who = isCommand ? (machine ? tr(`on ${machine}`, machine) : tr("on this computer", "이 컴퓨터")) : [
    agentModel(run), run.served_mismatch && h("span.tag.warn", null, tr("vendor mismatch", "제공자 불일치")),
    machine ? tr(`on ${machine}`, machine) : run.local_endpoint && tr("local endpoint", "로컬 모델"),
    run.effort && tr(`effort ${run.effort}`, `추론 수준 ${run.effort}`),
  ];
  return line("a.row.run", { href: to.run(run.id), "data-key": run.id }, {
    text: [run.name ? h("b", null, `${first(run.name)}: `) : "", first(run.task) || tr("no task text", "작업 설명 없음")],
    meta: [who, known(run.action), took(run) ?? tr("not started", "시작 전"), said && h("span.did", null, said),
      !isCommand && run.activity && runStatus(run) !== "succeeded" && h("span.last", null, live(run) ? "" : tr("Last: ", "마지막: "), doingNow(run.activity))],
    side: [outcome(run), h("span.age", null, when(run.finished_at ?? run.created_at))],
  });
}

/// A run that is at work now, by what it does at this moment.
export const liveRow = (r) => line("a.row.at.alone", { href: to.run(r.id), "data-key": r.id }, {
  text: command(r) ? h("code", null, first(r.task) || r.id) : first(r.task) || tr("no task text", "작업 설명 없음"),
  // The last line that a command printed says little without the others.
  meta: !command(r) && [h("span", null, known(r.model || r.provider)), h("span.last", null, doingNow(r.activity) || stateLabel(r.status))],
  side: h("span.age", null, span(now() - r.at)),
});

/// What waits for a yes or no, as the server counts it. That cannot be put aside as seen.
export const DECISIONS = ["patch_review", "verification_failed", "goal_paused", "question"];
export const decides = (item) => DECISIONS.includes(item.kind);
export const broke = (item) => STATES[item.kind]?.[1] === "cross";
/// What only tells that something went wrong, by its number.
export function troubles(items) {
  const failed = items.filter(broke).length;
  return [failed && tr(`${count(failed)} failed`, `실패 ${count(failed)}건`), items.length > failed && tr(`${count(items.length - failed)} to look at`, `확인할 항목 ${count(items.length - failed)}건`)].filter(Boolean).join(", ");
}

export function waitingRow(item, named = true) {
  // What is no run waits in its project, whose own page needs no way there.
  const where = item.run || named ? to.waiting(item) : null;
  const why = item.why && ![item.kind, "unknown", item.kind === "timed_out" && "timeout"].includes(item.why) && ` (${tr(item.why.replaceAll("_", " "))})`;
  return line(where ? "a.row.wait" : "div.row.wait", { class: named ? "" : "alone", href: where, "data-key": item.run ? `${item.kind} ${item.run}` : null }, {
    lead: named && tile(item.project_id, item.project),
    text: item.task ? first(item.task) : [tr(item.next), why],
    meta: [named && h("span.name", null, known(item.project)),
      where && item.task && item.next && item.kind !== "patch_review" && h("span.wait-next", null, tr(item.next)),
      item.task && why && h("span", null, why.slice(2, -1))],
    side: [item.task && item.kind === "patch_review" && item.next ? mark("diamond", tr(item.next)) : state(item.kind), h("span.age", null, when(item.at))],
  });
}

const PRESENCE = { gone: ["directory gone", "폴더 없음"], unreachable: ["unreachable", "연결 불가"], unknown: ["place unknown", "위치 미확인"] };

/// The conversations of Pi that are open in a project and, with a state, those that are in it.
export const openIn = (p, state) => use("/sessions").data?.sessions.filter((s) => s.project_id === p.id && (!state || s.state === state)) ?? [];

const PI = { asking: ['Pi asks', 'Pi 답변 필요'], compacting: ['Pi is compacting context', 'Pi 컨텍스트 압축 중'], working: ['Pi works', 'Pi 작업 중'], busy: ['Pi is busy', 'Pi 사용 중'], idle: ['Pi is idle', 'Pi 대기'] };
/// What goes on in a project: its Pi, what is at work or waits for a place, and what failed.
export function doing(p) {
  const c = p.now?.counts;
  const sessions = openIn(p).map(sessionState);
  const pi = Object.keys(PI).find((s) => sessions.includes(s));
  const failed = (c?.failed || 0) + (c?.commands_failed || 0);
  const all = [
    // Until its Pi was asked, or where that failed, nobody knows.
    pi ? state(pi, tr(...PI[pi])) : !use("/sessions").data && mark("query", tr("Pi unknown", "Pi 상태 미확인")),
    c?.running > 0 && mark("half", tr(some(c.running, "run"), `실행 ${count(c.running)}건`)), c?.waiting > 0 && mark("ring", tr(`${count(c.waiting)} queued`, `대기 ${count(c.waiting)}건`)),
    failed > 0 && mark("cross", tr(`${count(failed)} failed in 24h`, `24시간 내 실패 ${count(failed)}건`)),
  ].filter(Boolean);
  return all.length ? all : h("span", null, tr("quiet", "활동 없음"));
}

/// Presence is told only where it is not the plain case.
export const flags = (p) => [
  p.pinned && h("span.tag", null, tr("pinned", "고정됨")),
  p.archived && h("span.tag", null, tr("archived", "보관됨")),
  p.presence !== "here" && h("span.tag.warn", null, PRESENCE[p.presence] ? tr(...PRESENCE[p.presence]) : known(p.presence)),
  p.replaced && h("span.tag.warn", null, tr("replaced by another repository", "다른 저장소로 바뀜")),
];

/// The server joins the parts of a summary with dots.
const COUNTED = [["patch(es)? waits?", "검토할 패치"], ["goals? paused", "일시정지된 목표"], ["running", "실행 중"], ["waiting", "대기"], ["agents? failed", "에이전트 실패"],
  ["commands? failed", "명령 실패"], ["done", "완료"], ["goals? active", "진행 중인 목표"], ["sessions?", "세션"], ["worktrees?", "worktree"]].map(([en, ko]) => [RegExp(`^(\\+?\\d+) ${en}$`), `${ko} $1`]);
export const summary = (p) => (p.now?.summary || "nothing within a week").split(" \u00b7 ").map((said) => {
  const [en, ko] = [...COUNTED, [/^changed (\d+)([smhd]) ago$/, (_, n, u) => `${n}${{ s: "초", m: "분", h: "시간", d: "일" }[u]} 전 변경`], [/^nothing within a week$/, "최근 7일간 기록 없음"], [/^quiet$/, "최근 활동 없음"]].find(([en]) => en.test(said)) ?? [];
  return tr(said, en && said.replace(en, ko));
});

export function projectRow(p) {
  return line("a.row.project", { href: to.project(p.id), "data-key": p.id }, {
    lead: tile(p.id, p.name), text: [h("b", null, known(p.name)), flags(p)],
    meta: [doing(p), h("span.root", { title: p.root }, h("bdi", null, p.root || tr("known only from remote work", "원격 작업으로만 확인됨")))],
    side: [p.waiting > 0 && mark("diamond", tr(some(p.waiting, "decision"), `결정 필요 ${count(p.waiting)}건`)), h("span.age", null, tr("used ", ""), when(p.used_at), p.used_at ? tr("", " 사용") : null)],
  });
}

/// What is left of a plan, as its provider last said it: nothing where that is not known.
function remains(q) {
  const valid = Number.isFinite(q.last_used) && q.last_used >= 0 && !(q.valid_until <= now());
  const left = valid ? Math.max(0, 100 - q.last_used) : null;
  const reset = typeof q.resets_at === "number" ? q.resets_at : null;
  // What was said before the window began anew says nothing of this one.
  const over = reset !== null && reset <= now();
  return { over, reset, left: over ? null : left, words: over || left === null ? known("") : `${left > 0 && left < 1 ? "<1" : Math.floor(left)}%` };
}
const gauge = (q, left) => left !== null && h("progress", { max: 100, value: left, class: left < 15 ? "bad" : left < 35 ? "warn" : "", "aria-label": tr(`${q.login} ${q.window}, left`, `${q.login} ${limitName(q.window)} 잔여량`) });

/// The limit of a login that runs out first, as a ring. The lines beside it say the same in words.
function planRing({ left, words }) {
  const arc = (kind, length) => svg("circle", { class: kind, cx: 22, cy: 22, r: 18.5, pathLength: 100, "stroke-dasharray": `${length} 200` });
  return h("span.plan-ring", { "aria-hidden": "true", class: left === null ? "" : left < 15 ? "bad" : left < 35 ? "warn" : "" },
    svg("svg", { viewBox: "0 0 44 44" }, arc("track", 200), ...(left > 0 ? [arc("arc", Math.max(1, left))] : [])), h("b", null, left === null ? "?" : words));
}

/// A reading as old as this says when it was made.
const STALE = 1800;
/// The plans of one login, a line each. The one with the least left comes first.
function login(name, plans, compact = false) {
  const all = plans.map((q) => ({ q, ...remains(q) })).sort((a, b) => (a.left ?? 101) - (b.left ?? 101));
  const oldest = Math.min(...plans.map((q) => q.last_at));
  const kept = plans.some(q => q.kept);
  let rows = all;
  if (compact) {
    // Show actual buckets, not an average of unrelated model groups.
    const weekly = (r) => /\b(?:weekly|7d)\b/i.test(r.q.window);
    const week = all.find(weekly);
    const other = all.find((r) => !weekly(r));
    rows = week && other ? [week, other] : all.slice(0, 2);
  }
  const hidden = compact ? all.filter((r) => !rows.includes(r)) : [];
  const label = tr(`Show all ${all.length} limits for ${name}`, `${name} 한도 ${all.length}개 모두 보기`);
  return h("article.login", { "data-key": name }, h("h3", null, compact ? h("span.plan-name", { title: name }, name) : name,
    (kept || now() - oldest > STALE) && h("span.age", null, kept ? tr("saved ", "저장 ") : tr("read ", "확인 "), when(oldest)),
    compact && h("button.more-limits", { type: "button", title: label, "aria-label": label, "data-low": hidden.some((r) => r.left !== null && r.left < 15),
      onclick: () => sheet(tr("All plan limits", "전체 구독 한도"), planDetail(name, { plans })) }, hidden.length ? `+${hidden.length}` : icon("expand"))),
    rows.map(({ q, over, reset, left, words }) => h("div.window", { "data-key": q.window, title: reset === null ? tr("no reset known", "초기화 시각 미상")
      : `${over ? tr("reset", "초기화 시각 지남") : tr("resets", "초기화 예정")} ${stamp(reset).slice(0, 16)}` },
      h("span.name", { title: q.window }, limitName(q.window)), gauge(q, left) || h("span"), h("span.plan-left", null, h("span.num", null, left === null ? tr("unknown", "미확인") : words), h("span.age", null, reset !== null && !over && age(reset))))), compact && planRing(all[0]));
}

export function planDetail(name, data, error) {
  const rows = data?.plans?.filter(q => q.login === name);
  return h("div.plan-sheet", { "data-plan": name },
    error && note("warn", tr("Could not refresh: ", "새로고침 실패: "), error.message),
    rows?.length ? login(name, rows) : empty(tr(`Remaining quota unknown: ${name}.`, `남은 한도 미확인: ${name}.`)));
}

export const logins = (all, compact = false) => h("div.logins", null, [...new Set(all.map((q) => q.login))].map((name) => login(name, all.filter((q) => q.login === name), compact)));

// Rounding up would overstate a lower bound.
export function tokenAmount(n, incomplete) {
  if (!Number.isFinite(n)) return tr("unknown", "미확인");
  return incomplete ? `${tr("at least ", "최소 ")}${count(n)}` : short(n);
}

export function tokens(u) {
  if (!u) return null;
  return tr(`${tokenAmount(u.input_tokens, u.input_incomplete)} in, ${tokenAmount(u.output_tokens, u.output_incomplete)} out`, `입력 ${tokenAmount(u.input_tokens, u.input_incomplete)}, 출력 ${tokenAmount(u.output_tokens, u.output_incomplete)}`);
}
