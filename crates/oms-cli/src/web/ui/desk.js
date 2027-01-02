// Navigation state belongs to this browser tab. No conversation text in the index.
import { clean, count, h, icon, stamp, whenGone } from "./dom.js";
import { markdown } from './md.js';
import { get } from "./api.js";

const KEY = "oms-reading-list";
const SESSIONS = 100, STARS = 50;
const index = new Map();
const text = (s) => typeof s === "string" && s.length > 0 && s.length <= 256;
try {
  const raw = sessionStorage.getItem(KEY);
  const saved = raw && raw.length < 512000 && JSON.parse(raw);
  if (Array.isArray(saved)) for (const pair of saved.slice(-SESSIONS)) {
    if (!Array.isArray(pair)) continue;
    const [id, r] = pair;
    if (text(id) && r && Array.isArray(r.stars)) index.set(id, {
      pin: r.pin === true, seen: Number.isFinite(r.seen) ? r.seen : 0, stars: r.stars.filter(text).slice(-STARS),
      anchor: text(r.anchor) && Number.isFinite(r.top) ? r.anchor : null, top: r.top,
    });
  }
} catch { /* Storage is optional. */ }
export function saveIndex() {
  try {
    if (index.size) sessionStorage.setItem(KEY, JSON.stringify([...index]));
    else sessionStorage.removeItem(KEY);
  } catch { /* Keep using the in-memory index. */ }
}
let destination;
export function clearIndex() { index.clear(); destination = null; saveIndex(); }
export function marks() {
  return [...index].map(([id, r]) => ({ id, pin: !!r.pin, stars: r.stars, seen: Math.max(0, Math.floor(r.seen || 0)) }));
}
export function loadMarks(rows) {
  const anchors = new Map(index);
  index.clear();
  for (const { id, ...row } of rows) index.set(id, { ...anchors.get(id), ...row });
  saveIndex();
}
export const pinned = (id) => !!index.get(id)?.pin;
export const unread = (s) => !!index.get(s.id)?.seen && s.last?.at > index.get(s.id).seen && s.last.kind !== "user";
export const bookmarks = id => index.get(id)?.stars;
export const bookmarked = (id, key) => bookmarks(id)?.includes(key) ?? false;
export const anchor = (id) => index.get(id)?.anchor;
export function remember(id, changes) {
  const old = index.get(id) ?? { stars: [] };
  if (Object.keys(changes).every((key) => old[key] === changes[key])) return true;
  // Passive reading must never displace an explicit pin or bookmark.
  if (!index.has(id) && index.size >= SESSIONS) {
    const expendable = [...index].find(([, r]) => !r.pin && !r.stars.length);
    if (!expendable) return false;
    index.delete(expendable[0]);
  }
  index.delete(id);
  index.set(id, { ...old, ...changes });
  saveIndex();
  return true;
}
export function star(id, key) {
  const stars = bookmarks(id) ?? [];
  const next = stars.includes(key) ? stars.filter(k => k !== key) : [...stars, key];
  return next.length <= STARS && remember(id, { stars: next });
}
export function readingLimit(id) {
  return bookmarks(id)?.length >= STARS
    ? tr(`This conversation has ${STARS} bookmarks. Remove one before adding another.`, `이 대화에는 북마크가 ${STARS}개 있습니다. 하나를 해제한 후 추가하세요.`)
    : tr(`All ${SESSIONS} sessions have pins or bookmarks. Free one by removing its pins and bookmarks.`, `세션 ${SESSIONS}개 모두 고정 또는 북마크가 있습니다. 한 세션의 고정과 북마크를 해제하세요.`);
}
export function landing(id) {
  const hit = destination;
  destination = null;
  if (hit?.id === id) return hit;
  const saved = index.get(id);
  return saved?.anchor && { entry: saved.anchor, top: saved.top };
}
export const rawTool = (label, onclick, disabled = false) => h("button", { type: "button", onclick, disabled }, label);
export const tool = (label, onclick, disabled) => rawTool(typeof label === "string" ? tr(label) : label, onclick, disabled);
export function sheet(title, ...children) {
  const dialog = document.getElementById("desk");
  dialog.removeAttribute("closedby");
  dialog.oncancel = dialog.unsaved = null;
  dialog.onclose = () => {
    if (dialog.open) return;
    dialog.oncancel = dialog.unsaved = null;
    whenGone(dialog, () => { if (!dialog.open) dialog.replaceChildren(); });
  };
  dialog.replaceChildren(h("div.desk-title", null, h("h2", { id: "desk-title" }, tr(title)),
    h("button.sheet-close", { type: "button", "aria-label": tr("Close"), onclick: () => {
      if (dialog.dispatchEvent(new Event("cancel", { cancelable: true }))) dialog.close();
    } }, icon("close"))), ...children.flat().filter(Boolean));
  dialog.dataset.holds = children.flat().find((c) => c?.matches?.(".toolbox, .large-draft, .plan-sheet, .settings-sheet"))?.classList[0] ?? "";
  if (!dialog.open) dialog.showModal();
  else if (document.activeElement === document.body) dialog.querySelector("button").focus(); // as in one that opens
  dialog.scrollTop = 0;
  return dialog;
}
/// Text that is not saved is asked about before the window closes, and before the page goes.
export function keeps(dialog, unsaved, question = tr("Discard your edits?")) {
  dialog.unsaved = unsaved;
  dialog.oncancel = (e) => { if (unsaved() && !confirm(question)) e.preventDefault(); };
}
globalThis.addEventListener?.("beforeunload", (e) => {
  if (["desk", "ask"].some((id) => { const dialog = document.getElementById(id); return dialog?.open && dialog.unsaved?.(); })) e.preventDefault();
});
// Search only the controls already available to this login and links in the loaded conversation.
export function toolbox(owner, ...sections) {
  const groups = sections.filter(Boolean);
  let saved = [];
  try { const keys = JSON.parse(sessionStorage.getItem("oms-favorites")); if (Array.isArray(keys)) saved = keys.slice(-8); } catch { /* memory only */ }
  const available = groups.flatMap((g) => [...g.querySelectorAll("button[data-tool]")]);
  const starred = h("div.tool-grid");
  const favorites = h("div.tool-group", null, h("h3", null, tr("Favorites", "즐겨찾기")), starred);
  const edit = tool(tr("Favorites", "즐겨찾기"), () => {
    const picks = available.map((b) => {
      const check = h("input", { type: "checkbox", checked: saved.includes(b.dataset.tool) });
      return { check, name: b.dataset.tool, label: h("label", null, check, " ", b.textContent) };
    });
    const status = h("p", { role: "status" });
    sheet(tr("Favorites", "즐겨찾기"), h("div.tool-picks", null, picks.map((p) => p.label)), status, tool("Save", () => {
      const keys = picks.filter((p) => p.check.checked).map((p) => p.name);
      if (keys.length > 8) { status.textContent = tr("Choose up to eight.", "8개까지 선택하세요."); return; }
      try { sessionStorage.setItem("oms-favorites", JSON.stringify(keys)); } catch { status.textContent = tr("Storage unavailable", "저장할 수 없습니다"); return; }
      toolbox(owner, ...sections);
    }));
  });
  // Move rather than clone: every command has a single keyboard stop and search result.
  const places = [];
  for (const name of saved) {
    const button = available.find((b) => b.dataset.tool === name);
    if (button) { places.push([button, button.parentNode, button.nextSibling]); starred.append(button); }
  }
  if (places.length) groups.unshift(favorites);
  edit.addEventListener("click", () => { for (const [button, parent, next] of places.reverse()) parent.insertBefore(button, next); }, { capture: true, once: true });
  const fold = (s) => s.normalize("NFC").toLowerCase();
  const rows = groups.flatMap((group) => [...group.querySelectorAll("button")].map((button) => {
    const name = button.dataset.tool;
    const text = name ? `${name} ${korean[name] || ""}` : button.textContent;
    return { button, text: fold(`${group.firstChild.textContent} ${text}`) };
  }));
  const label = tr("Search tools, bookmarks & headings", "도구, 북마크, 목차 검색");
  const input = h("input", { type: "search", maxlength: 100, placeholder: tr("Search tools", "도구 검색"), "aria-label": label, autocomplete: "off" });
  const total = h("span", { role: "status" });
  const empty = h("p.quiet", { hidden: true }, tr("No matches. Try a shorter search.", "일치하는 결과가 없습니다. 더 짧게 검색해 보세요."));
  const list = h("div.tool-results", null, groups, empty);
  const bar = h("div.tool-filter", null, icon("search"), input, total, edit);
  const dialog = sheet([tr('Conversation tools'), owner].filter(Boolean).join(' · '), h('div.toolbox', null, bar, list));
  for (const group of groups) group.hidden = false;
  for (const { button } of rows) button.hidden = false;
  function filter() {
    const query = fold(input.value.trim()).split(/\s+/);
    let count = 0;
    for (const { button, text } of rows) {
      button.hidden = !query.every((word) => text.includes(word));
      if (!button.hidden) count++;
    }
    for (const group of groups) group.hidden = !!query[0] && !group.querySelector("button:not([hidden])");
    total.textContent = query[0] ? tr(`${count} found`, `결과 ${count}개`) : "";
    empty.hidden = !!count;
    list.scrollTop = 0;
  }
  input.oninput = filter;
  dialog.querySelector(".toolbox").onkeydown = (event) => {
    if (event.isComposing || event.keyCode === 229 || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    if (event.key === "Escape" && input.value) {
      event.preventDefault(); event.stopPropagation();
      input.value = ""; filter(); input.focus(); return;
    }
    if (!["ArrowDown", "ArrowUp", "Enter"].includes(event.key)) return;
    const active = rows.filter(({ button }) => !button.hidden && !button.disabled);
    if (event.key === "Enter") {
      if (event.target === input && input.value.trim() && active.length === 1) {
        event.preventDefault(); active[0].button.click();
      }
      return;
    }
    event.preventDefault();
    const i = active.findIndex(({ button }) => button === event.target);
    const next = event.key === "ArrowDown" ? i + 1 : (i < 0 ? active.length : i) - 1;
    (active[next]?.button || input).focus();
  };
  if (matchMedia("(min-width: 800px) and (pointer: fine)").matches) input.focus();
  return dialog;
}
export function downloadText(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
  try { h("a", { href: url, download: name }).click(); }
  finally { setTimeout(() => URL.revokeObjectURL(url), 1000); }
}
const roles = { user: "You", assistant: "Pi", summary: "Summary" };
export function transcript(messages) {
  return messages.filter((e) => Object.hasOwn(roles, e.kind) && e.text).map((e) =>
    `## ${roles[e.kind]} · ${stamp(e.at)}\n\n${clean(e.text)}${e.cut ? "\n\n[…preview only]" : ""}`).join("\n\n");
}

export const searchText = value => value.normalize("NFC").toLowerCase();

// NFC and case conversion can change offsets. Keep marks and DOM ranges on the original text.
let segments;
export function matchRange(value, at, length) {
  if (!length || (value.normalize("NFC") === value && value.toLowerCase().length === value.length)) return [at, at + length];
  segments ??= new Intl.Segmenter();
  let pos = 0, start;
  for (const { index, segment } of segments.segment(value)) {
    pos += searchText(segment).length;
    if (pos > at) start ??= index;
    if (pos >= at + length) return [start, index + segment.length];
  }
  return [0, 0];
}

export function excerpt(value, at, length) {
  const [first, end] = matchRange(value, at, length);
  const start = Math.max(0, first - 32);
  return [start ? "…" : "", value.slice(start, first), length > 0 && h("mark", null, value.slice(first, end)),
    value.slice(end, end + 96), end + 96 < value.length ? "…" : ""];
}

// A bounded explicit search. Keep only snippets, not a second transcript cache. Sessions
// that could not be read count separately. Never poll or resubmit on a connection error.
export function searchOpen(sessions, jump) {
  const input = h("input", { type: "search", maxlength: 120, required: true, placeholder: tr("Words in recent messages", "최근 메시지 검색"), "aria-label": tr("Search open sessions") });
  const status = h("p.quiet", { role: "status" });
  const list = h("div.desk-list");
  const run = h("button.main", { type: "submit" }, tr("Search"));
  const all = sessions.filter((s) => s.id && !s.twice).slice(0, 20);
  // Firefox does not scroll to a result that is half in view.
  const reach = (el) => { el?.focus({ preventScroll: true }); el?.scrollIntoView({ block: "nearest" }); };
  let active;
  input.oninput = () => { list.replaceChildren(); status.textContent = ''; };
  input.onkeydown = (event) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === 'Enter' && (active || event.repeat)) event.preventDefault();
    if (event.key === 'ArrowDown' && list.firstElementChild) {
      event.preventDefault(); reach(list.firstElementChild);
    }
  };
  list.onkeydown = (event) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const button = event.target.closest('button');
    if (!button || !['ArrowDown', 'ArrowUp'].includes(event.key)) return;
    event.preventDefault();
    reach(event.key === 'ArrowDown' ? button.nextElementSibling : button.previousElementSibling ?? input);
  };
  const form = h("form.tools", { onsubmit: async (event) => {
    event.preventDefault();
    if (active) { active.abort(); return; }
    const q = searchText(input.value.trim());
    if (!q) return;
    active = new AbortController();
    const { signal } = active;
    input.readOnly = true;
    run.textContent = tr('Stop search', '검색 중지');
    list.replaceChildren();
    let errors = 0, found = 0, cursor = 0, done = 0;
    const next = async () => {
      while (!signal.aborted && form.isConnected && dialog.open && cursor < all.length && found < 80) {
        const s = all[cursor++];
        try {
          const data = await get(`/sessions/${encodeURIComponent(s.id)}?limit=50`, signal);
          if (signal.aborted || !form.isConnected || !dialog.open) return;
          const { id, boot, project_id, twice } = data.session;
          if (twice || id !== s.id || boot !== s.boot || project_id !== s.project_id) throw Error(tr("Session changed", "세션이 바뀌었습니다"));
          for (const e of data.entries.reverse()) {
            if (found >= 80 || !Object.hasOwn(roles, e.kind) || !e.text) continue;
            const at = searchText(e.text).indexOf(q);
            if (at < 0) continue;
            found++;
            const hit = { id: s.id, boot, entry: e.id, query: q };
            list.append(tool([h("small", null, s.name || s.terminal || s.id, " · ", tr(roles[e.kind]), " · ", stamp(e.at)),
              h("span", null, excerpt(e.text, at, q.length))], () => {
              dialog.close();
              if (jump(hit)) return;
              destination = hit;
              location.hash = `#/session/${encodeURIComponent(hit.id)}`;
            }));
          }
        } catch { if (signal.aborted) return; errors++; }
        done++;
        status.textContent = progress();
      }
    };
    const progress = () => tr(`${done}/${all.length} sessions · ${found} matches · ${errors} unavailable`, `세션 ${done}/${all.length} · 결과 ${found}건 · 조회 실패 ${errors}건`);
    status.textContent = tr("Searching…", "검색 중…");
    await Promise.all([next(), next()]);
    if (!form.isConnected || !dialog.open) return;
    active = null;
    status.textContent = progress();
    if (signal.aborted) status.textContent += ' · ' + tr('Stopped');
    else if (found >= 80) status.textContent += tr(" · first 80 results", " · 처음 80건만 표시");
    input.readOnly = false;
    run.textContent = tr('Search');
  } }, input, run);
  const dialog = sheet("Search open sessions", h("p.quiet", null, tr(`Recent 50 entries per session · ${all.length} of ${sessions.length} open · no tool outputs`, `열린 세션 ${sessions.length}개 중 ${all.length}개 · 세션별 최근 50건 · 도구 출력 제외`)), form, status, list);
  // A queued close from the previous sheet can arrive after this one has opened.
  const close = dialog.onclose;
  dialog.onclose = () => {
    if (dialog.open) return;
    active?.abort();
    dialog.onclose = close;
    close();
  };
  input.focus();
}

export function failures(messages, open, retry) {
  const rows = messages.filter((e) => e.failed || e.error).reverse();
  const dialog = sheet("Failures", h("p.quiet", null, tr("Failed tools and replies in loaded messages. Locations are hints from their output; no commands are run.", "불러온 메시지에서 실패한 도구와 답변입니다. 위치는 출력에서 찾은 추정이며 명령을 실행하지 않습니다.")),
    !rows.length && h("p", null, tr("No failures reported.", "실패 기록이 없습니다.")), h("div.desk-list", null, rows.map((e) => {
      const links = new Map();
      const text = String(e.text || e.error || "");
      for (const m of text.matchAll(/(?:^|[\s(])([\p{L}\p{N}_./-]{1,256}\.[a-zA-Z0-9]{1,10}):([1-9]\d{0,7})\b/gmu)) {
        const path = m[1].replace(/^\.\//, ""), line = Number(m[2]);
        links.set(`${path}:${line}`, { path, line });
        if (links.size >= 10) break;
      }
      return h("div", null, h("b", null, e.tool || e.error || e.kind, " · ", stamp(e.at)),
        h("pre", null, text.slice(0, 4096)), h("div.tools", null, retry && tool("Draft a diagnosis", () => { if (retry(e)) dialog.close(); else alert(tr("Draft busy, stale or full.", "초안이 사용 중이거나 오래됐거나 가득 찼습니다.")); }), [...links].map(([label, where]) => tool(label, () => { dialog.close(); open(where); }))));
    })));
}

export function transfer(messages, targets, add) {
  const field = h("textarea", { rows: 8, "aria-label": tr("Handoff text", "인계 내용") });
  field.value = transcript(messages.filter((e) => e.text && Object.hasOwn(roles, e.kind)).slice(-4));
  const before = field.value;
  const status = h("p.quiet", { role: "status" }, targets.length ? "" : tr("Open a second session in this project first.", "먼저 이 프로젝트에서 세션을 하나 더 여세요."));
  const dialog = sheet("Hand off to another session", h("p.quiet", null, tr("Review the last four loaded messages. Choose a session to append text to its draft, not send it. You can change its model there.", "불러온 마지막 메시지 네 개를 확인하세요. 세션을 고르면 그 초안에 추가하며 전송하지 않습니다. 모델은 그 세션에서 바꿀 수 있습니다.")), field, status,
    h("div.desk-list", null, targets.map((s) => tool([s.name || s.id, h("small", null, s.model || tr("Unknown model", "모델 미확인"), " · ", s.id)], () => {
      if (field.value.trim() && add(s, `Handoff for reference:\n\n${field.value}`)) dialog.close();
      else status.textContent = tr("Check the text and destination. Target unavailable, busy or over the draft limit.", "내용과 대상을 확인하세요. 대상을 사용할 수 없거나 사용 중이거나 초안 한도를 넘었습니다.");
    }))));
  keeps(dialog, () => field.value !== before);
}

// Local outbox and templates. A saved item can only be copied back to a draft, not sent.
export function prompts(key = "oms-templates") {
  let rows = [];
  try {
    const raw = sessionStorage.getItem(key);
    const values = raw && raw.length < 400000 && JSON.parse(raw);
    if (Array.isArray(values)) rows = values.filter((s) => typeof s === "string" && s.length <= 8192).slice(0, 20);
  } catch { /* allow recovery by saving a new list */ }
  return rows;
}
export function shelf(box, templates) {
  const key = templates ? "oms-templates" : `oms-outbox ${box.key.session ?? box.key}`;
  let rows = prompts(key);
  const field = h("textarea", { rows: 5, maxlength: 8192, "aria-label": tr("Prompt text", "프롬프트 내용"), placeholder: tr("Type a prompt or copy the draft here", "프롬프트를 입력하거나 초안을 복사하세요") });
  const status = h("p.quiet", { role: "status" });
  const list = h("div.desk-list");
  let editing = -1;
  const dirty = () => field.value !== (rows[editing] ?? "");
  const canLeave = () => !dirty() || confirm(tr("Discard your edits?"));
  const changed = () => { status.textContent = dirty() ? tr("Unsaved", "저장 안 됨") : ""; };
  field.oninput = changed;
  const save = (next, clear = false) => {
    try {
      if (next.length) sessionStorage.setItem(key, JSON.stringify(next));
      else sessionStorage.removeItem(key);
    } catch { status.textContent = tr("Cannot save in this tab. Nothing changed.", "이 탭에 저장할 수 없습니다. 바뀐 것은 없습니다."); return false; }
    rows = next;
    editing = -1;
    if (clear) field.value = "";
    if (dirty()) changed();
    else status.textContent = tr("Saved in this tab.", "이 탭에 저장했습니다.");
    render();
    return true;
  };
  const add = tool("Save", () => {
    if (!field.value.trim() || field.value.length > 8192) { status.textContent = tr("Enter 1–8,192 characters.", "1~8,192자로 입력하세요."); return; }
    if (editing < 0 && rows.length >= 20) { status.textContent = tr("Remove one of the 20 prompts first.", "프롬프트가 20개입니다. 먼저 하나를 지우세요."); return; }
    save(editing < 0 ? [...rows, field.value] : rows.with(editing, field.value), true);
  });
  function render() {
    add.textContent = editing < 0 ? tr("Save") : tr("Update", "수정");
    list.replaceChildren(...rows.map((s, i) => {
      const shift = (by) => save(rows.with(i, rows[i + by]).with(i + by, s)) && keepArrow(list.children[i + by], by);
      return h("div", null, templates && i < 9 && h("kbd", null, `Alt + ${i + 1}`), h("p.words", null, s.slice(0, 240), s.length > 240 && "…"), h("div.tools", null,
        tool("Add to draft", () => {
          if (!box.addPrompt(s)) status.textContent = tr("Cannot add to this draft now.", "현재 초안에 추가할 수 없습니다.");
          else if (dirty()) status.textContent = tr("Added to draft · Unsaved", "초안에 추가됨 · 편집 내용 저장 안 됨");
          else dialog.close();
        }),
        tool("Edit", () => { if (canLeave()) { editing = i; field.value = s; changed(); render(); field.focus(); } }),
        tool("↑", () => shift(-1), i === 0 || editing >= 0), tool("↓", () => shift(1), i === rows.length - 1 || editing >= 0),
        tool("Remove", () => {
          const before = rows;
          if (save(rows.filter((_, n) => n !== i))) status.replaceChildren(tr("Removed.", "지웠습니다."), " ", tool("Undo", () => save(before)));
        }, editing >= 0)));
    }));
  }
  const dialog = sheet(templates ? "Prompt templates" : "Outbox", h("p.quiet", null, templates ? tr("Reusable text in this tab. No attachments.", "이 탭에서만 재사용하는 텍스트입니다. 첨부는 제외됩니다.") : tr("Unsent text for this session. Nothing goes to Pi automatically. Messages already handed to Pi stay in Pi’s queue.", "이 세션의 미전송 텍스트입니다. 자동 전송하지 않으며 이미 전달한 메시지는 Pi 대기열에 남습니다.")),
    field, h("div.tools", null, add,
      tool("Copy draft here", () => { if (canLeave()) { field.value = box.text(); changed(); field.focus(); } }),
      tool("Clear editor", () => { if (canLeave()) { editing = -1; field.value = ""; changed(); render(); } })), status, list);
  keeps(dialog, dirty);
  saveKeys(field, add);
  render();
}

/// A row that was moved keeps the focus, so it can go on: at the same arrow, or at the other one at the end.
export function keepArrow(row, by) {
  const arrow = (up) => [...row.querySelectorAll("button:enabled")].find((b) => b.textContent === (up ? "↑" : "↓"));
  (arrow(by < 0) ?? arrow(by > 0))?.focus();
}

export function saveKeys(field, save) {
  save.title = "Ctrl / ⌘ S";
  save.className = "main";
  field.onkeydown = (e) => {
    if ((e.metaKey || e.ctrlKey) && (e.key.toLowerCase() === "s" || e.key === "ㄴ") && !e.altKey && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      if (!e.repeat) save.click();
    }
  };
}
export function editor(box) {
  const field = h("textarea.large-draft", { "aria-label": tr("Full draft", "전체 초안"), placeholder: tr("Ask") });
  field.value = box.text();
  const before = field.value;
  const status = h("p.quiet", { role: "status" });
  const save = tool("Save draft", () => {
    if (box.text() !== before || box.way || box.off || box.dictating || box.composing) { status.textContent = tr("The draft changed or is busy. Copy your edits before closing.", "초안이 변경됐거나 사용 중입니다. 닫기 전에 수정한 내용을 복사하세요."); return; }
    dialog.close();
    box.el.value = field.value;
    box.el.dispatchEvent(new Event("input", { bubbles: true }));
    box.el.focus();
  });
  const canLeave = () => field.value === before || confirm(tr("Discard your edits?"));
  const rendered = h('div.md-preview', { hidden: true, tabindex: 0 });
  const preview = tool(tr('Preview', '미리보기'), () => {
    const show = rendered.hidden;
    rendered.replaceChildren(...(show ? [markdown(field.value)] : []));
    field.hidden = show;
    rendered.hidden = !show;
    preview.textContent = show ? tr('Edit', '편집') : tr('Preview', '미리보기');
    (show ? rendered : field).focus({ preventScroll: true });
  });
  const dialog = sheet("Edit draft", field, rendered, status, h("div.tools", null, preview, save, tool("Cancel", () => { if (canLeave()) dialog.close(); })));
  keeps(dialog, () => field.value !== before);
  saveKeys(field, save);
  saveKeys(rendered, save);
  field.oninput = () => {
    const bytes = new TextEncoder().encode(field.value).length;
    save.disabled = bytes > box.limit;
    preview.disabled = save.disabled || !field.value.trim();
    status.textContent = save.disabled ? `${tr("Draft too large", "초안 크기 초과")} · ${(bytes / 1024).toFixed(2)} / ${box.limit / 1024} KiB` : "";
  };
  field.oninput();
  field.focus();
}

export function estimate(s) {
  // Heuristic only, not a tokenizer or a context budget.
  return Math.ceil(new TextEncoder().encode(s).length / 3);
}
const choices = [
  ["lang", "Language", [["en", "English"], ["ko", "한국어"]]],
  ['density', 'Interface spacing', [['normal', 'Normal'], ['compact', 'Compact'], ['roomy', 'Roomy']]],
  ["font", "Chat font", [["default", "System"], ["serif", "Serif"], ["mono", "Monospace"]]],
  ["leading", "Line spacing", [["normal", "Normal"], ["compact", "Compact"], ["roomy", "Roomy"]]],
  ["width", "Conversation width", [["normal", "Normal"], ["wide", "Wide"], ["full", "Full"]]],
  ["voice", "Voice language", [["ko", "한국어"], ["en", "English"]]],
];
function savedAppearance() {
  const options = {};
  try {
    const raw = localStorage.getItem('oms-appearance');
    const saved = raw && raw.length < 500 && JSON.parse(raw);
    for (const [key, , values] of choices) if (values.some(([v]) => v === saved?.[key])) options[key] = saved[key];
  } catch { /* use defaults */ }
  // Until a language is chosen here, it is that of the browser.
  if (!options.lang && /^ko\b/.test(navigator.language)) options.lang = "ko";
  return options;
}
const options = savedAppearance();
export function appearance(key) {
  document.documentElement.lang = options.lang === "ko" ? "ko" : "en";
  for (const [key, value] of Object.entries(options)) document.documentElement.setAttribute(`data-${key}`, value);
  // Another tab can change the other fields while this dialog is open.
  const saved = key ? { ...savedAppearance(), [key]: options[key] } : options;
  try { localStorage.setItem('oms-appearance', JSON.stringify(saved)); } catch { /* memory only */ }
}
// Translate only interface labels, never text from a session, a model or the disk.
const korean = {
  "Use an absolute project directory or ~/folder": "/로 시작하는 전체 경로나 ~/폴더 형식으로 입력하세요",
  "Project directory not found or inaccessible": "폴더가 없거나 접근할 수 없습니다",
  "Use the actual project root, not a link, Git subfolder or linked worktree": "링크, Git 하위 폴더, 연결된 worktree가 아닌 실제 프로젝트 루트를 입력하세요",
  "Project is archived. Restore it under Archived too": "보관된 프로젝트입니다. ‘보관된 프로젝트 포함’을 켜고 복원하세요",
  "Project identity changed. Check the existing project first": "이 경로의 폴더가 바뀌었습니다. 기존 프로젝트를 먼저 확인하세요",
  "Project list full or directory already belongs to a project": "프로젝트 목록이 가득 찼거나 이미 다른 프로젝트에 속한 폴더입니다",
  // Why the server refused. # is the number in it.
  "sessions need tmux, and `tmux = false` turns them off": "세션에는 tmux가 필요한데 `tmux = false` 설정으로 꺼져 있습니다",
  "`pi` is not in the PATH that `oms web` was started with": "`oms web`을 시작한 환경의 PATH에 `pi`가 없습니다",
  "OMS was updated; start `oms web` anew": "OMS가 업데이트되었습니다. `oms web`을 다시 시작하세요",
  "this directory does not exist any more": "이 폴더가 더 이상 없습니다",
  "this project is not where OMS knows it, so nothing was opened": "프로젝트가 OMS가 아는 위치에 없어 열지 않았습니다",
  "tmux does not answer; Pi may have been opened all the same": "tmux가 응답하지 않습니다. Pi는 열렸을 수 있습니다",
  "too many terminal inputs; check the screen before continuing": "터미널 입력이 너무 많습니다. 화면을 확인하고 계속하세요",
  "more than # actions within a minute; wait a little": "1분 안에 작업을 #번 넘게 요청했습니다. 잠시 기다리세요",
  "it is pinned, so the project stays in the list": "고정된 프로젝트라 목록에 남겨 두었습니다",
  "something in it waits for you, so the project stays in the list": "결정을 기다리는 일이 있어 목록에 남겨 두었습니다",
  "a terminal session is open in it, so the project stays in the list": "열린 터미널 세션이 있어 목록에 남겨 두었습니다",
  "work in it is running or queued, so the project stays in the list": "실행 중이거나 대기 중인 작업이 있어 목록에 남겨 두었습니다",
  "a goal in it is active or paused, so the project stays in the list": "진행 중이거나 멈춘 목표가 있어 목록에 남겨 두었습니다",
  "a web terminal is open in it, so the project stays in the list": "열린 웹 터미널이 있어 목록에 남겨 두었습니다",
  "Pi is open in it, so the project stays in the list": "Pi가 열려 있어 목록에 남겨 두었습니다",
  "the run already has a decision": "이미 결정한 실행입니다",
  "project is in use; finish work and close sessions before undo": "사용 중인 프로젝트입니다. 작업을 끝내고 세션을 닫은 뒤 되돌리세요",
  "OMS looks at a machine already; wait for that": "이미 다른 머신을 확인하는 중입니다. 잠시 기다리세요",
  "another workspace operation is running": "다른 작업 공간 요청을 처리하는 중입니다",
  "the text is longer than # KiB": "글이 #KiB보다 깁니다",
  "The source changed; reload before continuing.": "원본 파일이 바뀌었습니다. 다시 불러온 뒤 계속하세요.",
  "this report is not known here any more; load the page again": "이 보고서를 더 이상 찾을 수 없습니다. 페이지를 새로고침하세요",
  "this file is not known here any more; load the page again": "이 파일을 더 이상 찾을 수 없습니다. 페이지를 새로고침하세요",
  "above 2 MiB; use Download instead": "2MiB보다 큽니다. 다운로드해서 보세요",
  "this is no PNG, JPEG or WebP picture that can be shown": "표시할 수 있는 PNG, JPEG, WebP 사진이 아닙니다",
  "only complete, non-sensitive UTF-8 text up to 48 KiB": "민감하지 않은 48KiB 이하의 온전한 UTF-8 텍스트만 열 수 있습니다",
  "the terminal ended or tmux could not reach it": "터미널이 끝났거나 tmux가 접근하지 못했습니다",
  "Pi (PID #) did not answer": "Pi(PID #)가 응답하지 않았습니다",
  "Pi (PID #) got it and did not answer": "Pi(PID #)가 받았지만 응답하지 않았습니다",
  "Pi (PID #) does not read": "Pi(PID #)가 요청을 읽지 않습니다",
  "a Pi process (PID #) does not answer, and no other has this conversation open": "Pi 프로세스(PID #)가 응답하지 않고, 이 대화를 연 다른 Pi도 없습니다",
  "this Pi takes no pictures yet; type /reload in its terminal": "이 Pi는 아직 사진을 받지 못합니다. Pi 터미널에서 /reload를 입력하세요",
  "the model of this conversation sees no pictures": "이 대화의 모델은 사진을 볼 수 없습니다",
  "a picture is no longer here; add it again": "사진이 더 이상 없습니다. 다시 첨부하세요",
  "a file is no longer here; add it again": "파일이 더 이상 없습니다. 다시 첨부하세요",
  "Pi did not confirm shutdown. Check the session before trying again.": "Pi가 종료를 확인해 주지 않았습니다. 세션을 확인한 뒤 다시 시도하세요.",
  "Pi did not confirm the new name. Refresh the conversation before retrying.": "Pi가 새 이름을 확인해 주지 않았습니다. 대화를 새로고침한 뒤 다시 시도하세요.",
  "this server only reads; start it with `oms web --control`": "읽기 전용 서버입니다. `oms web --control`로 시작하세요",
  "on this system only a login through Tailscale may act": "이 컴퓨터에서는 Tailscale로 로그인해야 작업할 수 있습니다",
  "this login only reads; `oms web link --control` prints one that may act": "읽기 전용 로그인입니다. `oms web link --control`로 작업할 수 있는 코드를 받으세요",
  "this run belongs to another project, or to one that OMS has not listed yet, which takes some seconds; reload the page then": "다른 프로젝트의 실행이거나 아직 목록에 없는 프로젝트입니다. 몇 초 뒤 페이지를 새로고침하세요",
  "this is no picture that the page shows, and no PDF": "표시할 수 있는 사진이나 PDF가 아닙니다",
  "this conversation is not open in any Pi now": "지금 이 대화를 연 Pi가 없습니다",
  "Pi (PID #) answered something that OMS does not understand": "OMS가 Pi(PID #)의 응답을 이해하지 못했습니다",
  "a Pi process (PID #) does not answer and may have it": "응답하지 않는 Pi 프로세스(PID #)가 이 대화를 열고 있을 수 있습니다",
  "this Pi takes shorter messages; use /reload in its terminal when idle": "이 Pi는 더 짧은 메시지만 받습니다. 작업이 끝나면 Pi 터미널에서 /reload를 입력하세요",
  "the text and the list of files are longer than 256 KiB": "글과 파일 목록이 256KiB보다 깁니다",
  "the Pi extension is not installed; run scripts/install.sh": "Pi 확장이 설치되지 않았습니다. scripts/install.sh를 실행하세요",
  "another terminal is being opened": "다른 터미널을 여는 중입니다. 잠시 기다리세요",
  "# terminals are open; exit one of them first": "터미널이 #개 열려 있습니다. 하나를 끝낸 뒤 여세요",
  "this terminal login has ended": "터미널 로그인이 끝났습니다. 다시 로그인하세요",
  "check project permissions and `oms status` on the host; a recent subscription with overage off is required": "프로젝트 권한과 서버의 `oms status`를 확인하세요. 최근에 확인된 구독이 있고 추가 과금이 꺼져 있어야 합니다",
  "terminals need tmux; tmux = false turns them off": "터미널에는 tmux가 필요합니다. 설정에 tmux = false가 있으면 꺼집니다",
  "the project or its settings changed; check the terminal on the host": "프로젝트나 그 설정이 바뀌었습니다. 서버에서 터미널을 확인하세요",
  "project directory unavailable": "프로젝트 폴더를 열 수 없습니다",
  "the directory of this project is not there now": "지금은 이 프로젝트의 폴더가 없습니다",
  "terminal server changed; nothing closed": "터미널 서버가 바뀌어 아무것도 닫지 않았습니다",
  "paste mode changed; nothing pasted": "붙여넣기 방식이 바뀌어 붙여넣지 않았습니다",
  "could not read the terminal": "터미널을 읽지 못했습니다",
  "a full screen program has no history here": "전체 화면 프로그램이 실행 중이라 이전 출력이 없습니다",
  "the history is too large to show": "이전 출력이 너무 커서 표시할 수 없습니다",
  "the terminal has changed; read it again": "터미널 화면이 바뀌었습니다. 다시 확인하세요",
  "too many inputs": "입력이 너무 많습니다",
  "OMS changed; restart the web server": "OMS가 바뀌었습니다. 웹 서버를 다시 시작하세요",
  "the OMS executable needs a UTF-8 path": "OMS 실행 파일의 경로가 UTF-8이어야 합니다",
  "the terminal did not stay open": "터미널이 열린 뒤 바로 끝났습니다",
  "could not run tmux on this host": "이 서버에서 tmux를 실행하지 못했습니다",
  "Git has cleaned up the files of this change; it keeps them for about two weeks": "Git이 이 변경의 파일을 정리했습니다. 약 2주 동안만 보관합니다",
  "the files did not answer in # s": "파일 시스템이 #초 안에 응답하지 않았습니다",
  "the GPUs did not answer in # s": "GPU 상태가 #초 안에 오지 않았습니다",
  "the projects are not read yet; a file system may not answer": "프로젝트를 아직 읽지 못했습니다. 파일 시스템이 응답하지 않을 수 있습니다",
  "# downloads run already": "이미 다운로드 #개가 진행 중입니다",
  "Pi (PID #) got it and answered something that OMS does not understand": "Pi(PID #)가 받았지만 OMS가 알 수 없는 응답을 보냈습니다",
  "Pi did not answer": "Pi가 응답하지 않았습니다",
  "direct runs require a subscription CLI allowed here": "직접 실행에는 이 프로젝트에서 허용된 구독 CLI가 필요합니다",
  "enter a check explicitly to continue a checked patch": "검사한 패치를 이어 가려면 검사 명령을 직접 입력하세요",
  "tmux did not answer; check the terminal before trying again": "tmux가 응답하지 않았습니다. 터미널을 확인한 뒤 다시 시도하세요",
  "preview expired, moved or already used; check runs before trying again": "미리보기가 만료됐거나 이미 쓰였습니다. 실행 목록을 확인한 뒤 다시 시도하세요",
  "attach between one and six files": "파일은 1~6개까지 첨부할 수 있습니다",
  "too many attachments": "첨부 파일이 너무 많습니다",
  "text and file references exceed 256 KiB": "메시지와 첨부 경로가 256 KiB를 넘습니다",
  "invalid note or sensitive content (256 KiB maximum)": "게시할 수 없습니다. 256 KiB를 넘거나 키·비밀번호 같은 민감한 내용이 들어 있습니다",
  "board full; notes expire after 30 minutes": "게시판이 가득 찼습니다. 글은 30분 뒤 사라집니다",
  "choose an allowed subscription CLI": "허용된 구독 CLI를 선택하세요",
  "choose an effort supported by the selected model": "선택한 모델이 지원하는 추론 강도를 고르세요",
  "choose a successful direct run here, with the same access; only patches can change accounts": "이 프로젝트에서 완료된 실행만 이어 갈 수 있습니다",
  "settings changed; restart the web server before starting direct tasks": "설정이 바뀌었습니다. 웹 서버를 다시 시작한 뒤 작업을 시작하세요",
  "login changed during preview": "미리보기 중에 계정이 바뀌었습니다. 다시 미리 보세요",
  "too many open previews; wait two minutes": "열린 미리보기가 너무 많습니다. 2분 뒤에 다시 시도하세요",
  "this report cannot be shown": "이 보고서는 표시할 수 없습니다",
  "the report is being written; try again": "보고서를 쓰는 중입니다. 잠시 뒤 다시 시도하세요",
  "the report is not UTF-8 text": "UTF-8 텍스트가 아닌 보고서입니다",
  "this report may contain private or binary data": "비공개 정보나 바이너리가 있을 수 있어 표시하지 않습니다",
  "use Download for this file": "이 파일은 다운로드해서 보세요",
  "the file is empty": "빈 파일입니다",
  "this picture is no longer here": "사진이 더 이상 없습니다",
  "too many downloads": "다운로드가 너무 많습니다. 잠시 기다리세요",
  "file not listed by Git": "Git 목록에 없는 파일입니다",
  "expected a single owned regular file": "내 소유의 일반 파일만 열 수 있습니다",
  "check the branch, revision and input; create and commit only on oms/ branches, named in a-z, 0-9 and . _ / -": "브랜치와 입력을 확인하세요. 브랜치 생성과 커밋은 oms/ 브랜치에서만 되며, 이름에는 영문, 숫자와 . _ / - 만 쓸 수 있습니다",
  "commands cannot be queued": "명령은 대기열에 넣을 수 없습니다",
  "Pi runs no commands from here; begin with a word": "여기서는 Pi 명령을 실행하지 않습니다. 일반 글로 시작하세요",
  "the open conversation changed": "열린 대화가 바뀌었습니다",
  "this run has no patch": "이 실행에는 패치가 없습니다",
  "project no longer listed": "목록에 더 이상 없는 프로젝트입니다",
  "Pi could not confirm this model and effort. Check the current session.": "Pi가 모델과 추론 수준 변경을 확인해 주지 않았습니다. 현재 세션을 확인하세요.",
  "A Pi process did not answer; cannot rule out another open copy.": "응답하지 않는 Pi 프로세스가 있어 같은 대화가 또 열려 있는지 알 수 없습니다.",
  "another conversation is open here": "여기에 다른 대화가 열려 있습니다",
  "Pi has changed; look again": "Pi 상태가 바뀌었습니다. 다시 확인하세요",
  "Session is busy. Try renaming again after the current operation.": "세션이 작업 중입니다. 끝난 뒤 이름을 다시 바꾸세요.",
  "Session, turn or name changed. Review it again.": "세션이나 이름이 바뀌었습니다. 다시 확인하세요.",
  "Turn changed. Reopen the queue.": "다음 턴으로 넘어갔습니다. 대기열을 다시 여세요.",
  "Queue changed or invalid. Reopen it.": "대기열이 바뀌었거나 올바르지 않습니다. 다시 여세요.",
  "Add or edit follow-ups during a working turn or compaction.": "후속 질문은 Pi가 작업하거나 압축하는 중에만 추가하거나 고칠 수 있습니다.",
  "Wait for Pi, queued messages, agents and goals to finish first.": "Pi, 대기 중인 메시지, 에이전트, 목표가 모두 끝난 뒤에 하세요.",
  "Session, model or activity changed. Check the conversation before sending again.": "세션이나 모델, 작업 상태가 바뀌었습니다. 대화를 확인한 뒤 다시 보내세요.",
  "Pi could not store it": "Pi가 저장하지 못했습니다",
  "Pi began nothing with it": "Pi가 이 메시지로 작업을 시작하지 않았습니다",
  "Pi is compacting context": "Pi가 컨텍스트를 압축하는 중입니다",
  "Pi compacts or summarises": "Pi가 컨텍스트를 압축하거나 요약하는 중입니다",
  "Reload needs an interactive Pi terminal.": "리로드하려면 대화형 Pi 터미널이 필요합니다.",
  "Wait for Pi to finish and clear its terminal draft before reloading.": "Pi 작업이 끝난 뒤 터미널 초안을 비우고 리로드하세요.",
  "This Pi cannot shut down from the web.": "이 Pi는 웹에서 종료할 수 없습니다.",
  "Only a Pi-managed session file can be deleted here.": "Pi가 관리하는 세션 파일만 여기서 삭제할 수 있습니다.",
  "Not an owned, regular Pi session file.": "내가 소유한 일반 Pi 세션 파일이 아닙니다.",
  "Pi is not idle": "Pi가 대기 중이 아닙니다",
  "this model cannot be chosen here": "여기서는 이 모델을 고를 수 없습니다",
  "Pi did not take the model": "Pi가 이 모델로 바꾸지 않았습니다",
  "Pi changed during selection": "고르는 동안 Pi 상태가 바뀌었습니다",
  "Pi has another effort": "Pi의 추론 수준이 선택과 다릅니다",
  "Pi could not confirm this choice": "Pi가 선택을 확인해 주지 않았습니다",
  "there is no such picture": "해당 사진이 없습니다",
  "Pi gave no such picture": "Pi에 해당 사진이 없습니다",
  "no such recent message on this branch": "이 분기의 최근 대화에 해당 메시지가 없습니다",
  "other words were sent with this id": "같은 ID로 다른 내용이 이미 전송됐습니다",
  "another Pi process may have it": "다른 Pi 프로세스가 받았을 수 있습니다",
  "a picture could not be read; add it again": "사진을 읽지 못했습니다. 다시 첨부하세요",
  "this Pi does not know that": "이 버전의 Pi가 지원하지 않는 요청입니다",
  "Pi is closing": "Pi가 종료되는 중입니다",
  "this Pi only connects to the web": "웹 연결 전용 Pi입니다",
  "Pi cannot name this session": "Pi가 이 세션의 이름을 바꿀 수 없습니다",
  "Push service unavailable or device limit reached": "푸시 서비스를 쓸 수 없거나 기기 수 한도에 도달했습니다",
  "Pi did not confirm the request. Check the session before trying again.": "Pi가 요청을 확인해 주지 않았습니다. 세션을 확인한 뒤 다시 시도하세요.",
  "this run was not started from a conversation in Pi": "Pi 대화에서 시작한 실행이 아닙니다",
  "cannot safely display this follow-up": "이 후속 메시지를 안전하게 표시할 수 없습니다",
  "cannot safely display the pending queue": "대기열을 안전하게 표시할 수 없습니다",
  "too many ask for the sessions of Pi": "Pi 세션 요청이 너무 많습니다",
  "expected a single line name up to 240 bytes": "이름은 한 줄, 240바이트까지 쓸 수 있습니다",
  "the text is empty": "내용이 비어 있습니다",
  "too many reads": "읽기 요청이 너무 많습니다",
  "the server stops": "서버가 종료되는 중입니다",
  "terminal not open here": "여기에 열린 터미널이 없습니다",
  "another request to this terminal is under way": "이 터미널에 다른 요청을 처리 중입니다",
  "paste up to 256 KiB of plain text without trailing Enter": "끝의 줄바꿈 없이 일반 텍스트 256 KiB까지 붙여넣을 수 있습니다",
  "Pi is stopping its turn": "Pi가 턴을 멈추는 중입니다",
  "the model is being changed": "모델을 바꾸는 중입니다",
  "a handoff is under way": "인계하는 중입니다",
  "Pi went on to another conversation": "Pi가 다른 대화로 넘어갔습니다",
  "an extension of Pi may have taken or changed it": "Pi 확장이 가져갔거나 바꿨을 수 있습니다",
  "no agent of this session works now": "이 세션에서 지금 작업 중인 에이전트가 없습니다",
  "this Pi cannot choose a model": "이 Pi는 모델을 바꿀 수 없습니다",
  "acceptance must be 1 to 4096 bytes": "완료 조건이 너무 깁니다. 4KB까지만 됩니다",
  "acceptance and verify must be safe to retain unchanged for corrections": "완료 조건과 검사 명령에는 비밀번호나 키로 보이는 글을 넣을 수 없습니다",
  "a correction keeps the original acceptance and verify; start a new task to change them": "이어 하는 작업은 완료 조건과 검사를 바꿀 수 없습니다. 바꾸려면 새 작업을 시작하세요",
  "another session is being opened; wait for that": "다른 세션을 여는 중입니다. 잠시 기다리세요",
  "review patch": "패치 검토", "inspect partial patch": "남은 부분 패치 확인", "inspect failed verification": "검사 결과 확인", "inspect failure": "실패 원인 확인",
  "answer it in Pi": "Pi에서 답변하세요", "check collected files": "가져온 파일 확인", "open Pi or run `oms agents`, which settles it": "Pi를 열거나 `oms agents`를 실행하면 정리됩니다",
  "check usage reset": "사용량 초기화 확인", "resume or stop the goal": "목표 재개 또는 중단", "its state is as last seen; check the machine": "마지막으로 확인한 상태입니다. 머신을 확인하세요.",
  Project: "프로젝트", Terminal: "터미널", Viewer: "뷰어", Working: "작업 중", Failed: "실패", Attention: "확인 필요", Waiting: "대기 중", Unknown: "미확인", Stopped: "중지됨", Succeeded: "성공",
  queued: "대기열", waiting: "대기 중", starting: "시작 중", running: "실행 중", succeeded: "성공", failed: "실패", "timed out": "시간 초과", cancelled: "취소됨", interrupted: "중단됨", "owner gone": "담당 프로세스 종료", unknown: "미확인",
  available: "사용 가능", "never connected": "연결 기록 없음", offline: "오프라인", unreachable: "연결 불가", "login required": "로그인 필요", disabled: "비활성화", expired: "만료됨", "not configured any more": "설정에서 제거됨",
  active: "활성", paused: "일시정지", met: "달성", stopped: "중지됨", compacting: "컨텍스트 압축 중", idle: "대기", working: "작업 중", busy: "사용 중",
  "no matching completed check": "일치하는 검사 완료 기록 없음", "the check did not succeed": "검사 실패",
  "workspace or HEAD differs from the checked revision": "검사 이후 작업 폴더 또는 HEAD가 달라짐",
  "workspace changed during the check or was not fully observed": "검사 도중 작업 폴더가 바뀌었거나 일부를 확인하지 못함",
  "check failed": "검사 실패", "verification failed": "검사 실패", "patch to review": "패치 검토 필요", "agent failed": "에이전트 실패", "command failed": "명령 실패", "waits for usage reset": "사용량 초기화 대기", "goal paused": "목표 일시정지", "asks you": "답변 필요", "connection lost": "연결 끊김", "files missing": "파일 누락", Created: "생성", Started: "시작",
  "Prompt templates": "프롬프트 템플릿", "Add prompt text to draft": "초안에 질문 추가", "Copy prompt text": "질문 복사", "Copy reply as Markdown": "마크다운으로 답변 복사", "Quote reply or selected text in draft": "답변 또는 선택한 내용을 초안에 인용", "Bookmark message": "메시지 북마크", "Remove bookmark": "북마크 해제",
  "Focus mode": "집중 모드", "Exit focus": "집중 모드 종료", "Reply history": "답변 기록 및 비교", "Edit and resend": "수정 후 다시 보내기", "Tool timeline": "도구 실행 기록", "Connection check": "연결 진단", "Preview server": "서버 미리보기", "Project style": "프로젝트 스타일", "Since last visit": "지난 방문 이후", "Suggest title": "제목 추천", "Saved model": "저장된 모델", "Remember for project": "프로젝트에 기억", "Remembered": "저장됨", "Loading…": "불러오는 중…", "Agents": "에이전트", "Insights": "분석", "Timeline": "시간순", "Board": "보드", "List": "목록", "All messages": "모든 메시지", "Message type": "메시지 종류", "Summary": "요약", "You": "나", "Search loaded messages…": "불러온 메시지 검색…", "No matches here. Scroll up to load older messages.": "일치하는 메시지가 없습니다. 위로 스크롤해 이전 대화를 불러오세요.",
  "Share terminal with Pi": "Pi에 터미널 화면 공유", "Freeze and edit": "화면 고정 후 편집", "Send snapshot to Pi": "Pi에 한 번 보내기",
  "What should Pi check?": "무엇을 확인할까요?", "No terminal text to send.": "보낼 터미널 내용이 없습니다.", "Over limit by": "전송 한도 초과:",
  "Only the frozen text is sent. Remove secrets first. Pi keeps the message in chat history.": "고정한 내용만 한 번 보냅니다. 대화 기록에 남으니 비밀값은 먼저 지워 주세요.",
  "Explain this terminal output and suggest the next step.": "이 터미널 출력을 설명하고 다음 단계를 제안해 줘.",
  Overview: "개요", Inbox: "받은 편지함", Projects: "프로젝트", Machines: "머신", Jobs: "작업", Usage: "사용량",
  Computer: "컴퓨터", Clusters: "클러스터", Plans: "구독 플랜", "Computer resources": "컴퓨터 자원",
  "No machines registered.": "등록된 머신이 없습니다.", "in use · saved readings": "대 사용 중 · 저장된 상태", "Not in use": "사용 안 함",
  "Next check": "다음 점검", "Check enabled machines via SSH": "사용 중인 머신을 SSH로 점검",
  "All machines": "모든 머신", Refresh: "새로고침",
  "Checking…": "점검 중…", "Refreshing…": "불러오는 중…", "Retry loading": "다시 불러오기",
  "Showing older readings. Refresh failed: ": "이전 상태를 표시합니다. 새로고침 실패: ", "Could not load machines: ": "머신 목록을 불러오지 못했습니다: ",
  "Chat text": "대화 글자 크기", "Panel text": "패널 글자 크기", "Terminal text": "터미널 글자 크기",
  Auto: "자동", Light: "밝게", Dark: "어둡게", "Go back": "돌아가기",
  Settings: "설정", Theme: "테마", Keys: "단축키", "Log out": "로그아웃", "Quick switch": "빠른 전환",
  "Conversation tools": "대화 도구", "Find in conversation": "대화 검색", "New session": "새 세션",
  "Microphone access denied. Check the browser's permissions.": "마이크 접근이 거부됐습니다. 브라우저 권한을 확인하세요.",
  "Speech recognition is not allowed here.": "여기서는 음성 인식이 허용되지 않습니다.",
  "The microphone is unavailable.": "마이크를 사용할 수 없습니다.",
  "No speech detected. Try again.": "음성이 감지되지 않았습니다. 다시 시도하세요.",
  "The speech service could not be reached.": "음성 인식 서비스에 연결하지 못했습니다.",
  "The browser does not support this language.": "브라우저에서 지원하지 않는 언어입니다.",
  "Voice input could not start. Check microphone permissions.": "음성 입력을 시작할 수 없습니다. 마이크 권한을 확인하세요.",
  "The speech service did not finish. Check the last phrase.": "인식이 끝나지 않았습니다. 마지막 문장을 확인하세요.",
  "Voice input stopped.": "음성 입력이 중지됐습니다.",
  "Voice input stopped. Try keyboard dictation instead.": "음성 입력이 중지됐습니다. 키보드 받아쓰기를 사용하세요.",
  "Dictation too long. Try a shorter message.": "받아쓰기가 너무 깁니다. 짧게 나눠 말하세요.",
  "Too many phrases. Try a shorter message.": "문장이 너무 많습니다. 짧게 나눠 말하세요.",
  "Model & effort": "모델 및 추론 수준", "Let Pi choose": "Pi가 선택", "Check status": "상태 다시 확인",
  "Search loaded questions": "불러온 질문 검색", "No matching questions": "일치하는 질문이 없습니다",
  "Jump to question": "질문으로 이동", "Questions changed. Open the list again.": "질문이 바뀌었습니다. 목록을 다시 열어 주세요.",
  "Session actions": "세션 관리", "Session name": "세션 이름",
  "Close session": "세션 닫기", "Close session…": "세션 닫기…", "Close this session?": "이 세션을 닫을까요?",
  "Hand off before closing…": "닫기 전에 인계…",
  "Closing or deleting requires terminal access.": "닫기와 삭제에는 터미널 권한이 필요합니다.",
  "Session changed or busy. Review it again.": "세션이 바뀌었거나 작업 중입니다. 다시 확인하세요.",
  "Exit this Pi process, including its terminal. Saved history stays available in Pi’s session picker.": "터미널을 포함해 이 Pi 세션을 종료합니다. 저장된 대화는 Pi 세션 목록에 남습니다.",
  "Delete chat": "대화 삭제", "Delete chat…": "대화 삭제…", "Delete this chat?": "이 대화를 삭제할까요?",
  "Close Pi and remove this chat and its draft. The session file is kept for recovery. Project files and agent records stay.": "Pi를 종료하고 대화와 초안을 목록에서 삭제합니다. 세션 파일은 복구할 수 있도록 보관하며 프로젝트 파일과 에이전트 기록은 유지합니다.",
  Language: "언어", "Chat font": "대화 글꼴", "Line spacing": "줄 간격",
  "Conversation width": "대화 너비", "Voice language": "음성 인식 언어", Send: "전송", Queue: "대기열에 추가", Ask: "질문 입력", Expand: "확대",
  "Pin session": "세션 고정", "Unpin session": "고정 해제", "Rename session": "세션 이름 변경", "Search open sessions": "열린 세션 검색",
  "Resume viewer": "문서 뷰어 복원", "Export loaded Markdown": "불러온 대화 내보내기 (.md)", "Files & changes": "파일 및 변경 사항", Failures: "실패 목록",
  "Session activity": "세션 활동", "Agent board": "에이전트 보드", "Edit draft": "초안 편집", Templates: "템플릿",
  Outbox: "보낼 편지함", "Hand off": "작업 인계", "Branch into new draft": "새 세션에서 초안 편집", Bookmarks: "북마크", Headings: "목차",
  "Project files": "프로젝트 파일", "Pi history": "Pi 대화 기록", "Sync reading list": "읽기 목록 동기화", "Ask two models": "두 모델에 질문", "Git & PRs": "Git 및 PR", "Fork in Pi": "Pi에서 분기", "Compare sessions": "세션 비교", "Split chat": "분할 대화", Gallery: "결과물 모아보기", "Project notes": "프로젝트 메모", "Task progress": "작업 진행률", "Saved conversations": "저장한 대화",
  "Stage this file": "이 파일 스테이징", "Working…": "처리 중…", "Search saved Pi messages": "저장된 Pi 메시지 검색", "Filter project paths": "프로젝트 경로 검색", "Working tree": "작업 폴더 변경", "Staged changes": "스테이징된 변경", "No tracked changes": "추적 중인 파일에 변경이 없습니다", "Nothing staged": "스테이징된 변경이 없습니다", "Commit subject": "커밋 제목", "Base branch": "대상 브랜치", "Draft PR title": "초안 PR 제목", "PR description": "PR 설명", "Create draft PR for an already pushed branch": "이미 푸시한 브랜치에서 초안 PR 만들기", "Discard your edits?": "수정 내용을 버릴까요?", "No open PRs": "열린 PR이 없습니다",
  "Editable queue": "편집 가능한 대기열", "Mobile push": "모바일 푸시 알림", "Save queue": "대기열 저장", "Add draft": "초안 추가", "Send to both": "두 모델에 전송", "Compare replies": "답변 비교",
  "Enable push": "푸시 알림 켜기", "Turn off on this device": "이 기기에서 끄기", "Could not turn off browser push. Check site permissions.": "푸시 알림을 끄지 못했습니다. 사이트 권한을 확인하세요.",
  "Use server copy": "서버 목록 가져오기", "Publish this tab": "현재 탭 목록 올리기", "Search next files": "다음 파일 검색", "Save to project": "프로젝트에 저장", "More files": "파일 더 보기", "Commit staged": "스테이징한 변경 커밋", "Create & switch": "브랜치 생성 및 전환", "Refresh Git": "Git 새로고침", "List GitHub PRs": "GitHub PR 목록", "Create draft PR": "초안 PR 생성",
  Add: "추가", Back: "뒤로", Previous: "이전", Close: "닫기", Cancel: "취소", Copy: "복사", Undo: "되돌리기", Edit: "편집", Remove: "제거", Save: "저장", Reset: "초기화", Export: "내보내기", Attach: "첨부", Search: "검색", Filter: "필터", Rename: "이름 변경", Draft: "초안", Restore: "복원", Trash: "휴지통", Archive: "보관함", Retry: "재시도", Dismiss: "닫기", Earlier: "이전", Latest: "최신", End: "종료", Yes: "예", No: "아니요",
  "Save loaded text": "불러온 대화 저장", "Move to trash": "휴지통으로 이동", "Delete permanently": "영구 삭제", "Clear editor": "편집기 비우기", "Save draft": "초안 저장", "Copy draft here": "여기로 초안 복사", "Copy command": "명령어 복사", "Add to draft": "초안에 추가", "Copy current draft to the other session": "다른 세션에 현재 초안 복사", "Add path": "경로 추가", "Attach file": "파일 첨부", "Draft a diagnosis": "원인 분석 요청 초안 작성", "Edit a copy": "사본 편집", "Download edited copy": "편집한 사본 다운로드", "Hand off to another session": "다른 세션에 인계", "Actual size": "원본 크기", Fit: "화면에 맞추기",
  "Open terminal": "터미널 열기", "Refresh terminals": "터미널 새로고침", "Back to live": "실시간으로 돌아가기", "Look now": "지금 확인", "Look at the machines now": "지금 머신 확인", "Reload list": "목록 새로고침", "Try again": "다시 시도", "Send again": "다시 전송", "Retry earlier messages": "이전 메시지 다시 불러오기", "Back into the box": "입력창으로 복원", "Ask Pi to try again": "Pi에 재시도 요청", "Ask Pi what became of it": "Pi에 처리 결과 묻기", "Follow up in Pi": "Pi에서 계속", "Read the screen again": "화면 다시 읽기", "Check undo…": "되돌리기 검토…", "Accept…": "승인…", "Reject…": "거절…", "Cancel…": "취소…",
  "At work": "작업 중", Changes: "변경 사항", Change: "변경 사항", Commands: "명령", "Computers in use": "사용 중인 머신", Ended: "종료됨", Goals: "목표", "Needs you": "결정 필요", "Not ended": "미종료", "Project limits": "프로젝트 한도", "Runs that ended": "종료된 실행", "Started on other machines": "다른 머신에서 시작한 작업", "Started there by OMS": "OMS가 시작한 작업", "What it had done": "그때까지 한 작업", "What it has": "보유 자원", "Compute & GPUs": "컴퓨팅 및 GPU", "Hide compute": "컴퓨팅 숨기기", "There is no such page": "페이지를 찾을 수 없습니다",
  Stop: "중지", "Stop current response": "현재 답변 중지", loaded: "개 불러옴",
  'Interface spacing': '화면 간격', Review: '검토',
  "not installed": "설치되지 않음", "auth required": "로그인 필요", "quota exhausted": "한도 소진", "rate limited": "요청 한도 초과", "unsupported model": "지원하지 않는 모델", "unsupported effort": "지원하지 않는 추론 수준",
  "permission denied": "권한 거부", "billing blocked": "결제 차단", timeout: "시간 초과", "provider crashed": "제공자 비정상 종료", code: "코드", environment: "환경", dependency: "의존성", network: "네트워크", flaky: "간헐적 실패", "pre existing": "기존 문제", "malformed output": "잘못된 출력 형식", "transport error": "통신 오류", "invalid request": "잘못된 요청",
  "limit reached": "제한 도달", "model substituted": "다른 모델로 대체됨",
  System: "시스템 기본", Serif: "명조", Monospace: "고정폭", Normal: "기본", Compact: "좁게", Roomy: "여유 있게", Wide: "넓게", Full: "전체",
};
export const tr = (label, translation) => options.lang === "ko" && typeof label === "string" ? (translation ?? (Object.hasOwn(korean, label) ? korean[label] : label)) : label;
/// A reason of the server. One that is not known here stays as it came.
export function reason(text) {
  const [, files] = /^later edits conflict: (.+)$/s.exec(text) ?? [];
  if (files) return tr(text, `그 뒤에 같은 위치가 수정되어 되돌릴 수 없습니다: ${files}`);
  const [, cli] = /^([^:]+): need a recent subscription reading; check `oms status` on the host$/.exec(text) ?? [];
  if (cli) return tr(text, `${cli}: 최근에 확인된 구독 정보가 필요합니다. 서버에서 \`oms status\`를 확인하세요`);
  const [part] = Object.hasOwn(korean, text) ? [] : /\d+/.exec(text) ?? [];
  return tr(text, part && korean[text.replace(part, "#")]?.replace("#", part));
}
let frame = () => ({});
export const settingsFrom = (rows) => { frame = rows; };
/// All settings in one place. Each holds at once; what is behind the sheet shows it.
export function preferences(draw, at) {
  // An answer of the browser can come when another sheet stands there.
  const again = (place) => { const now = document.getElementById("desk"); if (now.open && now.dataset.holds === "settings-sheet") preferences(draw, place); };
  const own = frame(again);
  const row = (key) => {
    const [, title, values] = choices.find(([k]) => k === key);
    return h("label", null, h("span", null, tr(title)), h("select", { "data-pref": key, onchange: (e) => {
      options[key] = e.target.value;
      draw(true, () => appearance(key));
      if (key === "lang") again('[data-pref="lang"]');
    } }, values.map(([v, label]) => h("option", { value: v, selected: options[key] === v }, tr(label)))));
  };
  const group = (name, ...rows) => h("section", null, name && h("h3", null, name), h("div.settings-list", null, rows));
  const dialog = sheet(tr("Settings"), h("div.settings-sheet", null,
    group(tr("Appearance", "화면"), own.look, row("lang"), row("density")),
    group(tr("Text", "글자"), own.sizes, row("font"), row("leading"), row("width")),
    group(tr("Notices", "알림"), own.notices),
    group(tr("Voice", "음성"), row("voice")),
    own.more && group(null, own.more),
    own.leave && group(null, own.leave)));
  dialog.setAttribute("closedby", "any");
  if (at) { const place = dialog.querySelector(at); place?.scrollIntoView({ block: "center" }); place?.focus(); }
  return dialog;
}

let projectPrefs;
export function projectStyle(id, update) {
  if (!id) return {};
  try {
    if (!projectPrefs) {
      const raw = sessionStorage.getItem("oms-project-prefs");
      const saved = raw && raw.length < 100000 && JSON.parse(raw);
      projectPrefs = new Map(Array.isArray(saved) ? saved.slice(-60) : []);
    }
    const map = projectPrefs;
    const style = map.get(id) || {};
    if (update) {
      map.delete(id); map.set(id, { ...style, ...update });
      if (map.size > 60) map.delete(map.keys().next().value);
      sessionStorage.setItem("oms-project-prefs", JSON.stringify([...map]));
    }
    return map.get(id) || {};
  } catch { return {}; }
}
/// What people made in this tab, and the sizes of the text.
const SHELF = /^oms-(?:(?:project-prefs|favorites|branches|templates|snapshots|split-layout)$|(?:notes|board|outbox) )/;
const SIZES = /^oms-text-/;
/// A login clears what the browser kept. What this gives puts it back.
export function keepShelf() {
  const kept = [];
  try {
    for (const [store, names] of [[sessionStorage, SHELF], [localStorage, SIZES]])
      for (const [key, value] of Object.entries(store)) if (names.test(key)) kept.push([store, key, value]);
  } catch { /* unavailable */ }
  return () => { try { for (const [store, key, value] of kept) store.setItem(key, value); } catch { /* unavailable */ } };
}
export function forgetShelf() {
  projectPrefs = undefined;
  try {
    for (const key of Object.keys(sessionStorage)) if (SHELF.test(key)) sessionStorage.removeItem(key);
  } catch { /* unavailable */ }
}
