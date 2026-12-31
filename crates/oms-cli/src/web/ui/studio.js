// Every project operation needs a fresh terminal grant on the server. No free-form shell input.
import { act } from "./api.js";
import { h, clean, icon } from "./dom.js";
import { listing } from "./code.js";
import { sheet, tool, rawTool, marks, loadMarks, saveKeys, tr } from "./desk.js";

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
function changesView(text, empty, source, quote) {
  if (!text) return pre(empty);
  const raw = pre(text), split = h("div.diff-pair", { hidden: true, tabindex: 0 });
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
  const done = tool(tr("Reviewed", "검토함"), () => { if (seen.has(at)) seen.delete(at); else seen.add(at); update(); });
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
    raw.textContent = clean(displayed); raw.scrollTop = raw.scrollLeft = 0;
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
function treeOf(buttons, query) {
  const root = { folders: new Map(), files: [], count: 0 };
  for (const button of buttons) {
    const path = button.textContent, parts = path.split("/");
    let at = root;
    for (const dir of parts.slice(0, -1).slice(0, 8)) {
      if (!at.folders.has(dir)) at.folders.set(dir, { folders: new Map(), files: [], count: 0 });
      at = at.folders.get(dir); at.count++;
    }
    button.setAttribute("aria-label", path); button.title = path;
    button.replaceChildren(icon("file"), parts.slice(Math.min(8, parts.length - 1)).join("/"));
    at.files.push(button);
  }
  function render(node) {
    return [...[...node.folders].map(([dir, child]) => h("details.file-folder", { open: !!query || buttons.length < 12 },
      h("summary", null, icon("projects"), `${dir}/`, h("small", null, child.count)), h("div.desk-list", null, render(child)))), ...node.files];
  }
  return render(root);
}
export function codePreview(path, text) {
  const view = listing(text, path.split(".").at(-1));
  view.querySelector('[title="Line numbers"]')?.click();
  return view;
}
export function studio(project, page, draw, pin, compose) {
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
    } catch (e) { status.textContent = e.message; }
    finally { busy = false; }
  }
  if (page === "Sync reading list") {
    run({ op: "marks" }, ({ rows, revision }) => {
      const local = marks();
      body.replaceChildren(h("p", null, tr(`This tab: ${local.length} sessions · Server: ${rows.length} · Revision ${revision}`, `이 탭 ${local.length}개 · 서버 ${rows.length}개 · 버전 ${revision}`)),
        h("p.quiet", null, tr("Manual sync for all projects. Includes session IDs, pins, bookmarks and last read times. No drafts or message text. Shared with other terminal logins. Logging out does not erase the server copy.", "모든 프로젝트의 세션 ID, 고정, 북마크, 마지막으로 읽은 시각만 동기화합니다. 초안과 본문은 제외합니다. 터미널 권한이 있는 다른 로그인과 공유하며 로그아웃해도 서버 목록은 남습니다.")),
        tools(tool("Use server copy", () => {
          if (!confirm(tr("Replace this tab’s reading list with the server copy?", "이 탭의 읽기 목록을 서버 목록으로 바꿀까요?"))) return;
          loadMarks(rows); dialog.close(); draw();
        }), tool("Publish this tab", () => {
          if (!confirm(tr("Replace the shared reading list on this server?", "서버의 공유 읽기 목록을 이 탭의 목록으로 바꿀까요?"))) return;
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
    const filter = field("Filter project paths"), paths = h("div.desk-list");
    const list = (query, offset) => run({ op: "files", filter: query, offset }, ({ paths: names, more }) => {
      status.textContent = tr(`Git files · ${offset + names.length} listed · hidden and private paths excluded`, `Git 파일 ${offset + names.length}개 · 숨김 및 민감 경로 제외`);
      const files = names.map((path) => rawTool(path, () => run({ op: "read", path }, ({ text, stamp }) => {
        const area = h("textarea.large-draft", { "aria-label": path, spellcheck: "false", maxlength: 49152 });
        area.value = text;
        const original = area.value;
        const canLeave = () => !busy && (area.value === original || confirm(tr("Discard your edits?")));
        dialog.oncancel = (e) => { if (!canLeave()) e.preventDefault(); };
        const back = () => {
          dialog.oncancel = null;
          body.replaceChildren(bar, paths); status.textContent = "";
          files.find((b) => b.title === path)?.focus();
        };
        const contents = () => text.includes("\r\n") ? area.value.replaceAll("\n", "\r\n") : area.value;
        const save = tool("Save to project", () => {
          if (busy || area.value === original || !confirm(tr(`Replace ${path} on the server? This changes the working tree, not the Git index.`, `서버의 ${path} 파일을 바꿀까요? 작업 폴더만 변경하며 스테이징하지 않습니다.`))) return;
          const replacement = contents();
          area.readOnly = true;
          run({ op: "save", path, stamp, text: replacement }, () => { back(); status.textContent = tr(`Saved ${path}`, `저장 완료: ${path}`); }).finally(() => { area.readOnly = false; });
        });
        const stage = tool("Stage this file", () => {
          if (area.value !== original) { status.textContent = tr("Save and reopen before staging."); return; }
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
        area.oninput = update;
        saveKeys(area, save);
        update();
        const search = field(tr("Find in file", "파일 내 검색"), 256), match = h("span.quiet", { role: "status" });
        const highlighted = h("div.file-code", { hidden: true });
        const preview = tool(tr("Highlight", "구문 강조"), () => {
          area.hidden = !area.hidden; highlighted.hidden = !area.hidden;
          highlighted.replaceChildren(...(area.hidden ? [codePreview(path, area.value)] : []));
          preview.textContent = area.hidden ? tr("Edit") : tr("Highlight", "구문 강조");
          if (!area.hidden) area.focus();
        });
        function find(backward) {
          if (!search.value) return;
          if (area.hidden) preview.click();
          const text = area.value, term = search.value;
          let at = backward ? (area.selectionStart ? text.lastIndexOf(term, area.selectionStart - 1) : -1) : text.indexOf(term, area.selectionEnd);
          if (at < 0) at = backward ? text.lastIndexOf(term) : text.indexOf(term);
          if (at < 0) { match.textContent = tr("No match", "일치 없음"); return; }
          const line = text.slice(0, at).split("\n").length;
          match.textContent = tr(`Line ${line}`, `${line}행`);
          area.focus(); area.setSelectionRange(at, at + term.length);
          area.scrollTop = Math.max(0, (line - 3) * parseFloat(getComputedStyle(area).lineHeight));
        }
        area.wrap = "off";
        search.onkeydown = (e) => { if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); find(e.shiftKey); } };
        area.addEventListener("keydown", (e) => { if ((e.ctrlKey || e.metaKey) && e.key === "f" && !e.isComposing) { e.preventDefault(); search.focus(); search.select(); } });
        const dock = pin && tool(tr("Pin beside chat", "대화 옆에 고정"), () => {
          if (area.value !== original || busy) { status.textContent = tr("Save or undo edits first.", "먼저 저장하거나 수정을 취소하세요."); return; }
          dialog.close(); pin(path, original);
        });
        body.replaceChildren(h("h3", null, path), tools(search, tool("↑", () => find(true)), tool("↓", () => find(false)), match, preview),
          area, highlighted, h("div.file-status", null, state, meter),
          tools(save, stage, dock, tool("Back", () => { if (canLeave()) back(); })));
        area.focus();
      })));
      paths.replaceChildren(...treeOf(files, query));
      if (!names.length) paths.append(h("p.quiet", null, tr("No matching files", "일치하는 파일 없음")));
      if (offset) paths.append(tool("Previous", () => list(query, offset - 200)));
      if (more) paths.append(tool("More files", () => list(query, offset + 200)));
    });
    const bar = h("form.tools", { onsubmit: (e) => { e.preventDefault(); list(filter.value, 0); } }, filter, h("button", { type: "submit" }, tr("Filter")));
    body.append(bar, paths); list("", 0); return;
  }
  const quote = compose && ((source, text) => {
    if (busy) return;
    const excerpt = clean(text);
    if (excerpt.length > 12000) { status.textContent = tr("Change too large to quote.", "인용하기에 너무 큰 변경입니다."); return; }
    const prompt = `${source} · ${tr("Git preview", "Git 미리보기")}\n${excerpt.split("\n").map((line) => `> ${line}`).join("\n")}\n`;
    if (compose(prompt)) dialog.close();
    else status.textContent = tr("Draft unavailable. Check the session and draft size.", "세션 상태와 초안 크기를 확인하세요.");
  });
  const review = () => run({ op: "review" }, ({ head, branch, tree, status: changes, diff, work }) => {
    const name = field("oms/new-branch"), subject = field("Commit subject"), base = field("Base branch"), title = field("Draft PR title");
    const description = h("textarea", { placeholder: tr("PR description"), maxlength: 8192 });
    const change = (question, data) => {
      if (!busy && confirm(question)) run({ ...data, head }, ({ output }) => body.replaceChildren(pre(output), tool("Refresh Git", review)));
    };
    // A short-status line is only a suggestion; read the named file again, show its full contents and stage that stamp only.
    const paths = changes.split("\n").filter((s) => /^(?:[ AM]M|\?\?) [\w./-]+$/.test(s)).slice(0, 100).map((s) => s.slice(3));
    const selected = h("div");
    const pick = (path) => run({ op: "read", path }, ({ text, stamp }) => {
      selected.replaceChildren(h("b", null, path), pre(text), tool("Stage this file", () => {
        if (!confirm(tr(`Stage all of ${path}, replacing partial staging?`, `${path} 전체를 스테이징할까요? 부분 스테이징은 대체됩니다.`))) return;
        run({ op: "stage", path, stamp }, () => {
          body.replaceChildren(h("p", null, tr(`Staged ${path}`, `${path} 스테이징 완료`)), tool("Refresh Git", review));
        });
      }));
    });
    body.replaceChildren(h("h3", null, `${branch || "Detached"} · ${head.slice(0, 12)}`), pre(changes),
      h("details", { hidden: !paths.length }, h("summary", null, tr("Select file to stage", "스테이징할 파일 선택")), h("div.desk-list", null, paths.map((path) => rawTool(path, () => pick(path)))), selected),
      h("p.quiet", null, tr("Diff previews up to 128 KiB each. Stage files in Project files. Git hooks may run. No automatic push.", "변경 내용은 각각 최대 128 KiB까지 표시합니다. 프로젝트 파일에서 스테이징하세요. Git 훅이 실행될 수 있으며 자동으로 푸시하지 않습니다.")),
      h("details", null, h("summary", null, tr("Working tree")), changesView(work, tr("No tracked changes"), tr("Working tree"), quote)),
      h("h3", null, tr("Staged changes")), changesView(diff, tr("Nothing staged"), tr("Staged changes"), quote),
      tools(subject, tool("Commit staged", () => change(tr(`Commit the staged changes on ${branch}: ${subject.value}?`, `${branch}에 스테이징된 변경을 커밋할까요?\n${subject.value}`), { op: "commit", branch, tree, subject: subject.value }), !tree || !branch.startsWith("oms/"))),
      tools(name, tool("Create & switch", () => change(tr(`Create and switch this checkout to ${name.value}?`, `${name.value} 브랜치를 생성하고 전환할까요?`), { op: "branch", name: name.value }))),
      tools(tool("Refresh Git", review), tool("List GitHub PRs", () => run({ op: "pulls" }, (r) => pulls.replaceChildren(pre(r.output || tr("No open PRs")))))), pulls,
      h("details", null, h("summary", null, tr("Create draft PR for an already pushed branch")), tools(base, title), description,
        tool("Create draft PR", () => change(tr(`Publish a draft PR on GitHub: ${branch} → ${base.value}?`, `GitHub에 초안 PR을 게시할까요? ${branch} → ${base.value}`), { op: "draft_pr", branch, base: base.value, title: title.value, body: description.value }))));
  });
  const pulls = h("div");
  review();
}
