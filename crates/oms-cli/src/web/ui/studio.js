// Every project operation needs a fresh terminal grant on the server. No free-form shell input.
import { act, get } from "./api.js";
import { diff } from "./diff.js";
import { h, clean, icon } from "./dom.js";
import { markdown } from './md.js';
import { listing } from "./code.js";
import { tell } from './parts.js';
import { sheet, keeps, tool, rawTool, marks, loadMarks, saveKeys, tr } from "./desk.js";

const field = (label, max = 200) => h("input", { placeholder: tr(label), "aria-label": tr(label), maxlength: max });
const pre = (s) => h("pre.words", { tabindex: 0 }, clean(s));
const tools = (...nodes) => h("div.tools", null, nodes);
// Pair only changed rows in a hunk. Keep file headers and context intact; the raw diff remains authoritative.
export function diffPairs(text) {
  const rows = [], removed = [], added = [];
  let hunk = false;
  function flush() {
    for (let i = 0; i < Math.max(removed.length, added.length); i++) rows.push([removed[i], added[i]]);
    removed.length = added.length = 0;
  }
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) hunk = false;
    if (line.startsWith("@@ ")) hunk = true;
    if (hunk && line.startsWith("-")) { if (added.length) flush(); removed.push(line); }
    else if (hunk && line.startsWith("+")) added.push(line);
    else { flush(); rows.push([line]); }
  }
  flush();
  return rows;
}
// Only identify ordinary unified hunks. Never infer a path from an added line.
export function reviewHunks(text) {
  const hunks = [];
  let file, current;
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) { file = line; current = null; }
    else if (file && /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/.test(line)) {
      if (hunks.length >= 500) return []; // Fall back to the full preview instead of a partial index.
      current = { file, header: line, lines: [line] };
      hunks.push(current);
    } else if (current) current.lines.push(line);
  }
  return hunks;
}
// Keep the text as it is: only the changed rows of a hunk are wrapped.
function paint(text) {
  const lines = clean(text).split("\n");
  if (lines.length > 2500) return lines.join("\n");
  let hunk = false;
  return lines.map((line, i) => {
    if (line.startsWith("diff --git ")) hunk = false;
    if (line.startsWith("@@ ")) hunk = true;
    const row = i < lines.length - 1 ? `${line}\n` : line;
    return hunk && line[0] === "-" ? h("span.diff-old", null, row) : hunk && line[0] === "+" ? h("span.diff-new", null, row) : row;
  });
}
function changesView(text, empty, source, quote) {
  if (!text) return h("p.quiet", null, empty);
  const raw = h("pre.words", { tabindex: 0 }, paint(text)), split = h("div.diff-pair", { hidden: true, tabindex: 0 });
  const chunks = reviewHunks(text);
  const seen = new Set();
  const all = tr("All changes", "전체 변경");
  const select = h("select", { "aria-label": tr("Change location", "변경 위치"), onchange: () => show(Number(select.value)) },
    h("option", { value: "-1" }, all), chunks.map(({ file, header }, i) => {
      const path = file.slice(11, 260).replace(/^a\/(.+) b\/\1$/, "$1");
      const [, before, after, length] = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,(\d+))? @@/.exec(header);
      const line = length === "0" ? `−${before}` : `+${after}`;
      return h("option", { value: String(i) }, `${i + 1} · ${path} : ${line}`);
    }));
  let at = -1, displayed = text;
  const progress = h("small.quiet", { role: "status" });
  const next = tool(tr("Next unreviewed", "다음 미검토"), () => {
    for (let n = 1; n <= chunks.length; n++) {
      const i = (at + n) % chunks.length;
      if (!seen.has(i)) return show(i);
    }
  });
  const done = tool(tr("Reviewed", "검토함"), () => {
    const option = select.options[at + 1];
    if (seen.delete(at)) option.textContent = option.textContent.slice(2);
    else { seen.add(at); option.textContent = `✓ ${option.textContent}`; }
    update();
  });
  const add = tool(tr("Quote change in draft", "초안에 변경 인용"), () => quote(source, displayed));
  function update() {
    progress.textContent = tr(`${seen.size}/${chunks.length} reviewed in this view`, `이 화면에서 ${seen.size}/${chunks.length}개 검토`);
    next.disabled = seen.size === chunks.length;
    done.disabled = add.disabled = at < 0;
    done.setAttribute("aria-pressed", String(seen.has(at)));
  }
  function show(i) {
    at = i; select.value = String(at);
    const part = chunks[i];
    displayed = part ? [part.file, ...part.lines].join("\n") : text;
    raw.replaceChildren(...[paint(displayed)].flat()); raw.scrollTop = raw.scrollLeft = 0;
    split.replaceChildren(); split.scrollTop = split.scrollLeft = 0;
    toggle.disabled = false;
    if (!split.hidden) { split.hidden = true; raw.hidden = false; compare(); }
    else toggle.textContent = tr("Side by side", "좌우 비교");
    update();
  }
  function compare() {
    if (!split.childElementCount) {
      const rows = diffPairs(displayed);
      if (rows.length > 2500) { toggle.textContent = tr("Large diff · unified only", "큰 변경 · 통합 보기만 지원"); toggle.disabled = true; return; }
      split.append(h("b", null, tr("Before", "변경 전")), h("b", null, tr("After", "변경 후")));
      for (const pair of rows) {
        if (pair.length === 1) split.append(h("div.diff-context", null, pair[0] || " "));
        else split.append(h("div.diff-old", null, pair[0] ?? ""), h("div.diff-new", null, pair[1] ?? ""));
      }
    }
    split.hidden = !split.hidden; raw.hidden = !split.hidden;
    toggle.textContent = split.hidden ? tr("Side by side", "좌우 비교") : tr("Unified diff", "통합 비교");
  }
  const toggle = tool(tr("Side by side", "좌우 비교"), compare);
  update();
  return h("div", null, chunks.length > 0 && h("div.review-nav", null, select, tools(next, done, quote && add, progress)), toggle, raw, split);
}
// Studio serializes requests. Keep only the latest explicit filter submitted during a list read.
function filePages(load, show, status) {
  let loading = false, pending;
  return async (filter, offset) => {
    pending = { op: "files", filter, offset };
    if (loading) return;
    loading = true;
    try {
      while (pending) {
        const request = pending;
        pending = null;
        const bytes = new TextEncoder().encode(request.filter).length;
        if (bytes > 256) {
          status.textContent = `${tr('Shorten the filter', '필터를 줄여 주세요')} · ${bytes}/256 ${tr("UTF-8 bytes", "바이트(UTF-8)")}`;
          continue;
        }
        await load(request, data => { if (!pending) show(request.filter, request.offset, data); });
      }
    } finally { loading = false; }
  };
}
// Keep native Tab, Enter and Space. Arrows only navigate the rendered rows.
function treeKey(e) {
  if (e.isComposing || e.keyCode === 229 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
  const item = e.target;
  if (!item.matches('summary, button[title]') || !['ArrowRight', 'ArrowLeft', 'ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
  e.preventDefault(); e.stopPropagation();
  const folder = item.matches('summary') ? item.parentElement : null;
  if (e.key === 'ArrowLeft') {
    if (folder?.open) folder.open = false;
    else (folder ?? item).parentElement.closest('details.file-folder')?.firstElementChild.focus();
    return;
  }
  if (e.key === 'ArrowRight' && !folder?.open) { if (folder) folder.open = true; return; }
  // Collapsed details can still report layout widths for their hidden children.
  const rows = [...e.currentTarget.querySelectorAll('summary, button[title]')].filter(b => !b.closest('.file-folder:not([open]) > div'));
  const at = e.key === 'Home' ? 0 : e.key === 'End' ? rows.length - 1 : rows.indexOf(item) + (e.key === 'ArrowUp' ? -1 : 1);
  rows[at]?.focus();
}
export function treeOf(buttons, query) {
  const root = { folders: new Map(), files: [], count: 0 };
  for (const button of buttons) {
    const path = button.textContent, parts = path.split("/");
    let at = root;
    for (const dir of parts.slice(0, -1).slice(0, 8)) {
      if (!at.folders.has(dir)) at.folders.set(dir, { folders: new Map(), files: [], count: 0 });
      at = at.folders.get(dir); at.count++;
    }
    const source = button.dataset.source;
    button.setAttribute('aria-label', source ? `${path} · ${source}` : path); button.title = path;
    button.replaceChildren(icon('file'), h('bdi', null, parts.slice(Math.min(8, parts.length - 1)).join('/') || '/'));
    if (source) button.append(h('small', null, source));
    at.files.push(button);
  }
  function render(node) {
    return [...[...node.folders].map(([dir, child]) => h('details.file-folder', { open: !!query || buttons.length < 12 },
      h('summary', null, icon('projects'), h('bdi', null, dir || '/'), h('small', null, child.count)), h('div', null, render(child)))), ...node.files];
  }
  const tree = h('div.file-tree', { onkeydown: treeKey }, render(root));
  if (root.folders.size) {
    const toggle = open => { for (const folder of tree.querySelectorAll('details')) folder.open = open; };
    tree.prepend(h('div.tree-actions', null,
      tool(tr('Expand all', '모두 펼치기'), () => toggle(true)), tool(tr('Collapse all', '모두 접기'), () => toggle(false))));
  }
  return tree;
}
export function codePreview(path, text) {
  const view = listing(text, path.split(".").at(-1));
  view.querySelector('.bar [aria-pressed]')?.click();
  return view;
}
// Only compare the visible snapshot. Never use this to validate a write.
function sameReview(a, b) {
  return a && ["branch", "head", "tree", "status", "work", "diff"].every(key => a[key] === b[key]);
}
const unchanged = () => tr("Preview unchanged", "미리보기 변경 없음");
// Keep its DOM in the owning console only; never share drafts or paths across sessions.
export function inspection(project, tab, checkpoint, current, edit, compose, handoff) {
  const root = `/projects/${encodeURIComponent(project)}`;
  const body = h("div.studio"), status = h("small.quiet", { role: "status" });
  let busy = false, previous;
  const run = async (request, show) => {
    if (busy || !current()) return;
    busy = true; status.textContent = tr("Working…");
    body.inert = true;
    try {
      const data = await request();
      if (current()) { status.textContent = ""; show(data); }
    } catch (e) {
      if (!current()) return;
      if ((e.status === 503 || e.kind === "network") && (previous || (files && body.querySelector('.file-tree')))) {
        const earlier = files ? tr('Showing earlier file list', '이전 파일 목록 표시 중') : tr('Showing earlier preview', '이전 미리보기 표시 중');
        status.textContent = `${earlier} · ${e.message}`;
      } else {
        previous = null;
        body.replaceChildren(); status.textContent = e.message;
      }
    }
    finally { busy = false; body.inert = false; }
  };
  const load = (data, show) => run(() => act(`${root}/studio`, data), show);
  const quote = (source, text) => {
    if (!current() || busy) return;
    if (text.length > 12000) { status.textContent = tr("Change too large to quote.", "인용하기에 너무 큰 변경입니다."); return; }
    const ok = compose(`${source}\n${clean(text).replace(/^/gm, "> ")}\n`);
    status.textContent = ok ? tr("Added to draft", "초안에 추가됨") : tr("Draft unavailable", "초안에 추가할 수 없습니다");
  };
  const filter = field("Filter project paths");
  const list = filePages(load, (query, offset, { paths, more }) => {
    const files = paths.map(path => rawTool(path, () => { if (current()) edit(path); }));
    body.replaceChildren(treeOf(files, query), !paths.length ? tr('No matching files', '일치하는 파일 없음') : '',
      tools(offset > 0 && tool("Previous", () => list(query, offset - 200)), more && tool("More files", () => list(query, offset + 200))));
  }, status);
  const review = () => load({ op: "review" }, data => {
    if (sameReview(previous, data)) { status.textContent = unchanged(); return; }
    previous = data;
    const { branch, head, status: changes, work, diff: staged } = data;
    const section = (label, text) => h("details", { open: !!text }, h("summary", null, label), changesView(text, tr("No tracked changes"), label, quote));
    body.replaceChildren(h("b", null, `${branch || "Detached"} · ${head.slice(0, 12)}`),
      h("small.quiet", null, tr("Snapshot · up to 128 KiB per diff. A changed preview resets marks.", "스냅샷 · 각 변경 최대 128 KiB. 미리보기가 달라지면 검토 표시가 초기화됩니다.")),
      h("details", null, h("summary", null, tr("Git status", "Git 상태")), pre(changes)),
      section(tr("Working tree"), work), section(tr("Staged changes"), staged));
  });
  const patch = () => {
    const path = `${root}/changes/${encodeURIComponent(checkpoint.id)}/patch`;
    run(() => get(path), got => {
      if (got.change.session !== checkpoint.session || got.change.reply !== checkpoint.reply) throw new Error(tr("Checkpoint changed", "체크포인트가 변경됐습니다"));
      body.replaceChildren(h("small.quiet", null, tr("Recorded snapshot, not the current disk.", "기록 당시의 스냅샷입니다.")),
        diff(got, offset => get(`${path}?offset=${offset}`), () => {}));
    });
  };
  const files = tab === "files";
  const refresh = files ? () => list(filter.value, 0) : checkpoint ? patch : review;
  const view = h("div.panel-inspection", null,
    files ? h("form.tools", { onsubmit: e => { e.preventDefault(); refresh(); } }, filter, h("button", { type: "submit" }, tr("Filter"))) :
      tools(h("b", null, checkpoint ? tr("This reply", "이번 답변") : tr("Whole project", "프로젝트 전체")), tool("Refresh", refresh),
        handoff && tool(tr("Hand off selection", "선택 영역 인계"), () => {
          const selection = window.getSelection();
          if (current() && !selection?.isCollapsed && body.contains(selection?.anchorNode) && body.contains(selection?.focusNode)) handoff(selection.toString());
          else status.textContent = tr("Select diff text first.", "변경 내용을 먼저 선택하세요.");
        })), status, body);
  queueMicrotask(refresh);
  return view;
}

export function studio(project, page, draw, pin, compose, initialPath, transfer) {
  const status = h("p.quiet", { role: "status" });
  const body = h("div.studio");
  let busy = false;
  const dialog = sheet(tr(page), status, body);
  async function run(data, show) {
    if (busy || !body.isConnected || !dialog.open) return;
    busy = true;
    status.textContent = tr("Working…");
    try {
      const reply = await act(`/projects/${encodeURIComponent(project)}/studio`, data);
      if (!body.isConnected || !dialog.open) return;
      status.textContent = "";
      show(reply);
    } catch (e) { status.textContent = e.message; return e; }
    finally { busy = false; }
  }
  if (page === "Sync reading list") {
    run({ op: "marks" }, ({ rows, revision }) => {
      const summary = (label, list) => {
        const pins = list.filter(r => r.pin).length, stars = list.reduce((n, r) => n + r.stars.length, 0);
        const number = (n, name) => `${n} ${name}${n === 1 ? "" : "s"}`;
        return label + tr(`: ${number(list.length, "session")} · ${number(pins, "pin")} · ${number(stars, "bookmark")}`, `: 세션 ${list.length}개 · 고정 ${pins}개 · 북마크 ${stars}개`);
      };
      const local = () => summary(tr("This tab", "이 탭"), marks());
      const server = summary(tr("Server", "서버"), rows);
      body.replaceChildren(h("p", null, local()), h("p", null, server), h("small.quiet", null, tr(`Revision ${revision}`, `버전 ${revision}`)),
        h("p.quiet", null, tr("Manual sync for all projects. Includes session IDs, pins, bookmarks and last read times. No drafts or message text. Shared with other terminal logins. Logging out does not erase the server copy.", "모든 프로젝트의 세션 ID, 고정, 북마크, 마지막으로 읽은 시각만 동기화합니다. 초안과 본문은 제외합니다. 터미널 권한이 있는 다른 로그인과 공유하며 로그아웃해도 서버 목록은 남습니다.")),
        tools(tool("Use server copy", () => {
          if (!confirm(`${tr("Replace this tab’s reading list with the server copy?", "이 탭의 읽기 목록을 서버 목록으로 바꿀까요?")}\n${local()}\n→ ${server}`)) return;
          loadMarks(rows); dialog.close(); draw();
        }), tool("Publish this tab", () => {
          if (!confirm(`${tr("Replace the shared reading list on this server?", "서버의 공유 읽기 목록을 이 탭의 목록으로 바꿀까요?")}\n${server}\n→ ${local()}`)) return;
          run({ op: "marks", rows: marks(), revision }, () => { status.textContent = tr("Published. Open Sync on your other device to load it.", "서버에 저장했습니다. 다른 기기의 동기화 메뉴에서 가져오세요."); body.replaceChildren(); });
        })));
    });
    return;
  }
  if (page === "Pi history") {
    const input = field("Search saved Pi messages", 256), results = h("div.desk-list");
    const search = (query, offset, position = 0) => run({ op: "history", query, offset, position }, ({ hits, skipped, next, total, position: resume }) => {
      status.textContent = tr(`${hits.length} matches · files ${next || 0}/${total} · ${skipped} skipped or partial`, `일치 ${hits.length}건 · 파일 ${next || 0}/${total} · 누락 또는 일부 생략 ${skipped}건`);
      results.replaceChildren(...hits.map((v) => h("details", null, h("summary", null, `${v.at} · ${v.role} · ${v.session}`), pre(v.text))));
      if (next < total) results.append(tool("Search next files", () => search(query, next, resume)));
    });
    body.append(h("p", null, tr("This project’s default Pi folder, including closed conversations and older branches. Up to 64 files, 32 MiB and 100 matches per page.", "이 프로젝트의 기본 Pi 폴더에서 종료된 대화와 이전 분기도 검색합니다. 페이지당 최대 64개 파일, 32 MiB, 결과 100건입니다.")),
      h("form.tools", { onsubmit: (e) => { e.preventDefault(); search(input.value, 0); } }, input, h("button", { type: "submit" }, tr("Search"))), results);
    input.focus();
    return;
  }
  if (page === "Project files") {
    const filter = field("Filter project paths"), paths = h('div.file-results');
    const render = (query, offset, { paths: names, more }, fromPanel = false) => {
      const summary = tr(`Git files · ${offset + names.length} listed · hidden and private paths excluded`, `Git 파일 ${offset + names.length}개 · 숨김 및 민감 경로 제외`);
      status.textContent = summary;
      const files = names.map((path) => rawTool(path, () => run({ op: "read", path }, ({ text, stamp }) => {
        const area = h("textarea.large-draft", { "aria-label": path, spellcheck: "false", maxlength: 49152 });
        area.value = text;
        area.setSelectionRange(0, 0); // or the focus shows the end of the file
        let original = area.value;
        const canLeave = () => !busy && (area.value === original || confirm(tr("Discard your edits?")));
        dialog.oncancel = (e) => { if (!canLeave()) e.preventDefault(); };
        dialog.unsaved = () => area.value !== original;
        const back = saved => {
          dialog.oncancel = dialog.unsaved = null;
          // A panel selection seeded only this file, not a second project listing.
          if (fromPanel) { dialog.close(); if (saved) tell(saved); return; }
          body.replaceChildren(bar, paths); status.textContent = saved || summary;
          files.find((b) => b.title === clean(path))?.focus();
        };
        const contents = () => text.includes("\r\n") ? area.value.replaceAll("\n", "\r\n") : area.value;
        const sent = new Set(); // what saves put there, perhaps: their answers never came
        const save = tool("Save to project", async () => {
          if (busy || area.value === original || !confirm(tr(`Replace ${path} on the server? This changes the working tree, not the Git index.`, `서버의 ${path} 파일을 바꿀까요? 작업 폴더만 변경하며 스테이징하지 않습니다.`))) return;
          const replacement = contents(), keys = save.matches(":focus-visible");
          area.readOnly = true;
          const put = async () => {
            const failed = await run({ op: "save", path, stamp, text: replacement }, reply => {
              const saved = tr(`Saved ${path}`, `저장 완료: ${path}`);
              sent.clear();
              if (!reply.stamp) return back(saved);
              stamp = reply.stamp; original = area.value;
              update(); status.textContent = saved;
            });
            if (failed && (!failed.told || failed.status === 504)) sent.add(replacement);
            return failed?.kind === "changed";
          };
          let changed = await put();
          if (changed && sent.size) {
            await run({ op: "read", path }, now => { if (sent.has(now.text)) { stamp = now.stamp; changed = false; } });
            if (!changed) changed = await put();
          }
          if (changed) status.textContent = tr("The file changed meanwhile and was not replaced. Copy your text, then open the file again.", "그사이 파일이 바뀌어 저장하지 않았습니다. 수정한 글을 복사한 뒤 파일을 다시 여세요.");
          area.readOnly = false;
          // The button is off now and drops the focus. Who saves by keys goes on writing.
          if (keys && save.disabled && area.isConnected) area.focus({ preventScroll: true });
        });
        const stage = tool("Stage this file", () => {
          if (area.value !== original) { status.textContent = tr("Save before staging.", "먼저 저장한 뒤 스테이징하세요."); return; }
          if (confirm(tr(`Stage the entire file ${path}? This replaces any partial staging of this file.`, `${path} 파일 전체를 스테이징할까요? 이 파일에서 부분적으로 스테이징한 내용은 대체됩니다.`))) run({ op: "stage", path, stamp }, () => { status.textContent = tr(`Staged ${path}`, `스테이징 완료: ${path}`); });
        });
        if (/\r(?!\n)/.test(text) || (text.includes("\r\n") && /(?<!\r)\n/.test(text))) {
          area.readOnly = save.disabled = true;
          status.textContent = tr("Mixed or legacy line endings. Preview only.", "줄바꿈 형식이 혼합되었거나 오래된 형식입니다. 미리보기만 가능합니다.");
        }
        const meter = h("span.file-meter"), state = h("strong");
        function update() {
          const changed = original !== area.value;
          const bytes = new TextEncoder().encode(contents()).length;
          const over = bytes > 49152;
          state.textContent = over ? tr("Too large", "크기 초과") : changed ? tr("Unsaved", "저장 안 됨") : "";
          meter.textContent = `${area.value.split("\n").length} ${tr("lines", "줄")} · ${(bytes / 1024).toFixed(2)} / 48 KiB`;
          save.disabled = area.readOnly || !changed || over;
          stage.disabled = changed;
        }
        const search = field(tr("Find in file", "파일 내 검색"), 256), match = h("span.quiet", { role: "status" });
        search.oninput = () => match.replaceChildren();
        area.oninput = () => { match.replaceChildren(); update(); };
        saveKeys(area, save);
        saveKeys(search, save);
        update();
        const md = /\.(?:md|markdown)$/i.test(path);
        const label = md ? tr('Markdown preview', 'Markdown 미리보기') : tr('Highlight', '구문 강조');
        const highlighted = h(md ? 'div.md-preview' : 'div.file-code', { hidden: true, tabindex: 0 });
        const preview = tool(label, () => {
          match.replaceChildren();
          area.hidden = !area.hidden; highlighted.hidden = !area.hidden;
          highlighted.replaceChildren(...(area.hidden ? [md ? markdown(area.value) : codePreview(path, area.value)] : []));
          preview.textContent = area.hidden ? tr("Edit") : label;
          if (!area.hidden) area.focus();
        });
        function find(backward) {
          if (!search.value) return;
          if (area.hidden) preview.click();
          search.focus();
          const text = area.value, term = search.value;
          let at = backward ? (area.selectionStart ? text.lastIndexOf(term, area.selectionStart - 1) : -1) : text.indexOf(term, area.selectionEnd);
          if (at < 0) at = backward ? text.lastIndexOf(term) : text.indexOf(term);
          if (at < 0) { match.textContent = tr("No match", "일치 없음"); return; }
          const before = text.slice(0, at), line = before.split("\n").length;
          const prefix = before.slice(before.lastIndexOf("\n") + 1);
          const jump = rawTool([tr(`Line ${line}`, `${line}행`), " · ", h("mark", null, term.slice(0, 16)), " ↗"], () => {
            area.focus(); area.setSelectionRange(at, at + term.length);
          });
          jump.title = tr("Focus match in editor", "편집기에서 일치 항목 선택");
          match.replaceChildren(jump);
          area.setSelectionRange(at, at + term.length);
          const style = getComputedStyle(area);
          area.scrollTop = Math.max(0, (line - 3) * parseFloat(style.lineHeight));
          if (area.scrollWidth > area.clientWidth) {
            // Measure only the start of this line, including tab stops and wide characters.
            const measure = h("span", null, prefix);
            Object.assign(measure.style, { font: style.font, tabSize: style.tabSize, letterSpacing: style.letterSpacing,
              whiteSpace: "pre", position: "fixed", visibility: "hidden" });
            document.body.append(measure);
            const x = measure.getBoundingClientRect().width;
            measure.remove();
            area.scrollLeft = Math.max(0, x - area.clientWidth / 4);
          }
        }
        area.wrap = "off";
        search.addEventListener("keydown", e => {
          if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); find(e.shiftKey); }
        });
        area.addEventListener("keydown", (e) => { if ((e.ctrlKey || e.metaKey) && ["f", "ㄹ"].includes(e.key) && !e.isComposing) { e.preventDefault(); search.focus(); search.select(); } });
        const dock = pin && tool(tr("Pin beside chat", "대화 옆에 고정"), () => {
          if (area.value !== original || busy) { status.textContent = tr("Save or undo edits first.", "먼저 저장하거나 수정을 취소하세요."); return; }
          dialog.close(); pin(path, original);
        });
        const handoff = transfer && tool(tr("Hand off code", "코드 인계"), () => {
          if (busy || area.value !== original || area.hidden) { status.textContent = tr("Return to the saved text first.", "저장된 원문으로 먼저 돌아가세요."); return; }
          const selection = area.value.slice(area.selectionStart, area.selectionEnd);
          if (!selection.trim() || path.length + selection.length + 1 > 12000) { status.textContent = tr("Select a shorter code excerpt first.", "코드 일부를 짧게 선택하세요."); return; }
          transfer(`${path}\n${selection}`);
        });
        const step = back => h("button", { type: "button", onclick: () => find(back),
          "aria-label": back ? tr("Previous match", "이전 일치") : tr("Next match", "다음 일치") }, back ? "↑" : "↓");
        body.replaceChildren(h("h3", null, path), h("div.tools.file-find", null, search, step(true), step(false), match, preview),
          area, highlighted, h("div.file-status", null, state, meter),
          tools(save, stage, dock, handoff, tool("Back", () => { if (canLeave()) back(); })));
        area.focus();
      })));
      paths.replaceChildren(treeOf(files, query));
      if (!names.length) paths.append(h("p.quiet", null, tr("No matching files", "일치하는 파일 없음")));
      if (offset) paths.append(tool("Previous", () => list(query, offset - 200)));
      if (more) paths.append(tool("More files", () => list(query, offset + 200)));
      return files;
    };
    const list = filePages(async (request, show) => {
      paths.inert = true;
      try { await run(request, show); }
      finally { paths.inert = false; }
    }, render, status);
    const bar = h("form.tools", { onsubmit: (e) => { e.preventDefault(); list(filter.value, 0); } }, filter, h("button", { type: "submit" }, tr("Filter")));
    body.append(bar, paths);
    // Read the exact panel selection. A substring filter can omit it or reject a long path.
    if (initialPath) render('', 0, { paths: [initialPath] }, true)[0].click();
    else list("", 0);
    return;
  }
  const quote = compose && ((source, text) => {
    if (busy) return;
    const excerpt = clean(text);
    if (excerpt.length > 12000) { status.textContent = tr("Change too large to quote.", "인용하기에 너무 큰 변경입니다."); return; }
    const prompt = `${source} · ${tr("Git preview", "Git 미리보기")}\n${excerpt.split("\n").map((line) => `> ${line}`).join("\n")}\n`;
    if (compose(prompt)) status.textContent = tr("Added to draft", "초안에 추가됨");
    else status.textContent = tr("Draft unavailable. Check the session and draft size.", "세션 상태와 초안 크기를 확인하세요.");
  });
  let previous, selected;
  const name = field("oms/new-branch"), subject = field("Commit subject"), base = field("Base branch"), title = field("Draft PR title");
  const description = h("textarea", { placeholder: tr("PR description"), maxlength: 8192 });
  const fields = [name, subject, base, title, description];
  keeps(dialog, () => fields.some(input => input.value), tr("Discard the Git form text?", "작성 중인 Git 입력 내용을 지울까요?"));
  const review = () => run({ op: "review" }, data => {
    const { head, branch, tree, status: changes, diff, work } = data;
    // The selected full file can change outside the bounded Git preview.
    selected?.replaceChildren();
    if (body.contains(subject) && sameReview(previous, data)) { status.textContent = unchanged(); return; }
    if (previous && previous.branch !== branch && fields.some(input => input.value)) {
      status.textContent = tr(`Branch changed to ${branch || "Detached"}. Check your form before continuing.`, `현재 브랜치: ${branch || "Detached"}. 계속하기 전에 입력 내용을 확인하세요.`);
    }
    previous = data;
    const change = (question, data) => {
      if (busy) return;
      const submitted = data.op === "branch" ? [name] : data.op === "commit" ? [subject] : [base, title, description];
      const empty = submitted.find((input) => input !== description && !input.value.trim());
      if (empty) { status.textContent = tr("Fill in this field first.", "이 칸을 먼저 입력하세요."); return empty.focus(); }
      if (!confirm(question)) return;
      const values = submitted.map(input => input.value);
      run({ ...data, head }, ({ output }) => {
        submitted.forEach((input, i) => { if (input.value === values[i]) input.value = ""; });
        body.replaceChildren(pre(output), tool("Refresh Git", review));
      });
    };
    // A short-status line is only a suggestion; read the named file again, show its full contents and stage that stamp only.
    const paths = changes.split("\n").map((s) => /^(?:[ AM]M|\?\?) ("?)([^"\\]*[^"\\/])\1$/.exec(s)?.[2]).filter(Boolean).slice(0, 100);
    selected = h("div");
    const pick = (path) => run({ op: "read", path }, ({ text, stamp }) => {
      selected.replaceChildren(h("b", null, path), pre(text), tool("Stage this file", () => {
        if (!confirm(tr(`Stage all of ${path}, replacing partial staging?`, `${path} 전체를 스테이징할까요? 부분 스테이징은 대체됩니다.`))) return;
        run({ op: "stage", path, stamp }, () => {
          body.replaceChildren(h("p", null, tr(`Staged ${path}`, `${path} 스테이징 완료`)), tool("Refresh Git", review));
        });
      }));
    });
    body.replaceChildren(h("h3", null, `${branch || "Detached"} · ${head.slice(0, 12)}`), h("details", null, h("summary", null, tr("Git status", "Git 상태")), pre(changes)),
      h("details", { hidden: !paths.length }, h("summary", null, tr("Select file to stage", "스테이징할 파일 선택")), h("div.desk-list", null, paths.map((path) => rawTool(path, () => pick(path)))), selected),
      h("p.quiet", null, tr("Git hooks may run. Nothing is pushed.", "Git 훅이 실행될 수 있습니다. 푸시하지 않습니다.")),
      h("details", null, h("summary", null, tr("Working tree")), changesView(work, tr("No tracked changes"), tr("Working tree"), quote)),
      h("h3", null, tr("Staged changes")), changesView(diff, tr("Nothing staged"), tr("Staged changes"), quote),
      tools(subject, tool("Commit staged", () => change(tr(`Commit the staged changes on ${branch}: ${subject.value}?`, `${branch}에 스테이징된 변경을 커밋할까요?\n${subject.value}`), { op: "commit", branch, tree, subject: subject.value }), !tree || !branch.startsWith("oms/")),
        !tree ? diff && h("small.quiet", null, tr("The staged changes cannot be shown in full. Commit them with Git.", "스테이징된 변경을 모두 표시할 수 없습니다. Git으로 커밋하세요.")) : !branch.startsWith("oms/") && h("small.quiet", null, tr("Commits need an oms/ branch. Create one below.", "oms/ 브랜치에서만 커밋할 수 있습니다. 아래에서 만드세요."))),
      tools(name, tool("Create & switch", () => change(tr(`Create and switch this checkout to ${name.value}?`, `${name.value} 브랜치를 생성하고 전환할까요?`), { op: "branch", name: name.value }))),
      tools(tool("Refresh Git", review), tool("List GitHub PRs", () => run({ op: "pulls" }, (r) => pulls.replaceChildren(pre(r.output || tr("No open PRs")))))), pulls,
      h("details", null, h("summary", null, tr("Create draft PR for an already pushed branch")), tools(base, title), description,
        tool("Create draft PR", () => change(tr(`Publish a draft PR on GitHub: ${branch} → ${base.value}?`, `GitHub에 초안 PR을 게시할까요? ${branch} → ${base.value}`), { op: "draft_pr", branch, base: base.value, title: title.value, body: description.value }))));
  });
  const pulls = h("div");
  review();
}
