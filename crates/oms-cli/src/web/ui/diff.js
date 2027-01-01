// A patch as files that can be found, folded and read line by line.
import { count, h, some } from "./dom.js";
import { empty, note, quickList } from "./parts.js";
import { searchText, tr } from "./desk.js";
import { pieces, windowed } from "./lines.js";

const HUNK = /^@@+ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/// Inside a hunk every line has a prefix, so `diff --git` at the start of a line always is a
/// header, while `---` is one only before the first hunk. A page of a patch ends with a line, and
/// the next goes on in the same file: `feed` gives the rows of each file that it saw.
class Reader {
  files = [];
  old = 0;
  now = 0;
  inside = false;
  binary = false;

  feed(text) {
    const seen = [];
    let part = null; // {i, rows} of the file it is in
    const to = (i) => seen.push(part = { i, rows: [] });
    const lines = text.split("\n");
    if (lines.at(-1) === "") lines.pop();
    if (this.files.length && lines.length && !lines[0].startsWith("diff --git ")) to(this.files.length - 1);
    for (const line of lines) {
      if (line.startsWith("diff --git ") || !part) {
        this.files.push({ path: line.replace(/^diff --git (?:a\/)?/, "").replace(/ b\/.*$/, "") });
        to(this.files.length - 1);
        this.inside = this.binary = false;
        if (line.startsWith("diff --git ")) continue;
      }
      const file = this.files[part.i];
      const hunk = HUNK.exec(line);
      if (hunk) {
        this.inside = true;
        [this.old, this.now] = [Number(hunk[1]), Number(hunk[2])];
        part.rows.push({ kind: "hunk", text: line, file: part.i, span: /-[\d,]+ \+[\d,]+/.exec(line)[0] });
      } else if (this.inside) {
        const kind = { "+": "add", "-": "del", " ": "same" }[line[0]] || "meta";
        part.rows.push({ kind, text: line, old: kind === "del" || kind === "same" ? this.old++ : "", now: kind === "add" || kind === "same" ? this.now++ : "" });
      } else {
        if (line.startsWith("+++ b/")) file.path = line.slice(6);
        if (line.startsWith("rename to ")) file.path = line.slice(10);
        if (/^(index |--- |\+\+\+ )/.test(line) || this.binary) continue;
        this.binary = line === "GIT binary patch";
        part.rows.push({ kind: "meta", text: this.binary ? "Binary content, not shown." : line });
      }
    }
    return seen;
  }
}

const row = (revise) => (r) => h("div", { class: `line ${r.kind}` },
  h("span.no", { "data-old": r.old, "data-now": r.now, "aria-hidden": "true" }), h("span", null, r.text || " "),
  r.span && revise && h("button.revise", { type: "button", "aria-label": tr(`Revise ${r.span}`, `수정 요청 ${r.span}`), onclick: () => revise(r.file + 1, r.span) }, tr("Revise", "수정 요청")));

/// The rest of a very long line follows as rows without a number.
const long = (r) => (r.text.length <= 6000 ? r : pieces(r.text).map((text, i) => (i ? { kind: r.kind, text } : { ...r, text })));

const size = (f) => (!f ? null : f.added === null && f.deleted === null ? tr("binary", "바이너리") : [
  h("span.added", null, `+${count(f.added)}`), " ", h("span.deleted", null, `-${count(f.deleted)}`)]);

/// What is said of files whose text the server keeps back.
export function withheld(got) {
  const { files = [], total = 0 } = got.withheld || {};
  const more = total - files.length;
  return total > 0 && tr(`The text of ${files.join(", ")}${more > 0 ? ` and ${count(more)} more` : ""} is not shown here: files with such names often hold keys.`, `${files.join(", ")}${more > 0 ? ` 외 ${count(more)}개` : ""}의 내용은 표시하지 않습니다. 이런 이름의 파일에는 키가 들어 있는 경우가 많습니다.`);
}

/// `got` is the first page of a patch. Its `files` count the whole patch in its order, while `text`
/// can end before that: then `more(offset)` reads on, and `got` says what is still not shown. The
/// names that the user picks go into `chosen`, and `told` hears of that and of each page; the page
/// shows the boxes only to who may. Without `chosen` there are none. `revise` gets the place of a file
/// in the patch, from 1 on, and the lines of a part that the user wants changed.
export function diff(got, more, told, chosen, revise) {
  const reader = new Reader();
  const blocks = []; // {path, body, set} for each file whose text is here, by its place in the patch
  const list = h("ul.files");
  const parts = h("div");
  const total = () => Math.max(got.files.length + (got.more_files || 0), blocks.length);
  let open = true;

  const jump = (i) => {
    const { el, set } = blocks[i];
    const go = () => el.scrollIntoView();
    set(true);
    go();
    // Again once what is above has its real height.
    const heading = el.querySelector("button.fold");
    heading.focus({ preventScroll: true });
    setTimeout(() => { if (document.activeElement === heading) go(); }, 80);
  };
  // Search loaded sections without hiding checked files or changing what Apply would do.
  const label = tr('Find file', '파일 찾기');
  const find = h('button.find-file', { type: 'button', 'aria-haspopup': 'dialog', onclick() {
    const entries = blocks.map(({ path, el }, i) => ({ path, el, i, key: searchText(path) }));
    const info = h('small', { role: 'status' });
    quickList(document.getElementById('quick'), {
      label, placeholder: tr('File path…', '파일 경로…'), emptyText: tr('No matching files', '일치하는 파일 없음'),
      tools: () => h('div.jump-filters', null, info),
      search(query) {
        const words = query.split(/\s+/).slice(0, 12);
        const hits = entries.filter(c => words.every(word => c.key.includes(word)));
        if (query) hits.sort((a, b) => (b.key === query) - (a.key === query));
        info.textContent = `${Math.min(40, hits.length)} / ${hits.length} · ${tr('Loaded files only', '불러온 파일만')}`;
        return hits.slice(0, 40);
      },
      render: c => h('span.file-hit', null, c.path),
      valid(c) {
        if (c.el.getClientRects().length && getComputedStyle(c.el).visibility === 'visible') return true;
        info.textContent = tr('Patch changed or hidden. Reopen the file list.', '패치가 바뀌었거나 닫혔습니다. 목록을 다시 여세요.');
        return false;
      },
      open: c => jump(c.i),
    });
  } }, label);
  /// Only of a name as the server has it.
  const pick = (path, sure) => sure && chosen && total() > 1 && h("label.pick", null, h("input", { type: "checkbox", "aria-label": tr(`Choose ${path}`, `선택: ${path}`),
    onchange: (e) => { chosen[e.target.checked ? "add" : "delete"](path); told(); } }));
  /// Its line in the list: what jumps to it comes in once its text is here.
  const listed = (i) => {
    const counts = got.files[i];
    const path = counts?.path ?? blocks[i].path;
    const name = h("span.name", null, path);
    const item = list.childNodes[i] || list.appendChild(h("li", null, pick(path, counts)));
    const had = item.childNodes[item.childNodes.length - 1];
    if (had?.className?.includes("jump")) had.remove();
    item.append(blocks[i] ? h("button.row.jump", { type: "button", onclick: () => jump(i) }, name, h("span.num", null, size(counts)))
      : h("span.row.jump", null, name, h("span.num", null, size(counts), tr(" not in the part shown", " 표시된 부분에 없음"))));
  };
  const block = (i) => {
    const path = got.files[i]?.path ?? reader.files[i].path;
    const body = h("div.lines.code", { tabindex: "0", role: "region", "aria-label": path });
    const fold = h("button.fold", { type: "button" }, h("b", null, path), " ", h("span", null, size(got.files[i])));
    const set = (to) => { fold.setAttribute("aria-expanded", String(to)); body.hidden = !to; };
    fold.onclick = () => {
      const file = blocks[i].el;
      const stuck = !body.hidden && fold.getBoundingClientRect().top > file.getBoundingClientRect().top + 2;
      set(body.hidden);
      if (stuck) file.scrollIntoView();
    };
    set(open);
    const back = total() > 1 && h("button.file-back", { type: "button", "aria-label": tr(`Back to file list: ${path}`, `파일 목록으로: ${path}`),
      onclick: () => {
        const entry = list.childNodes[i].querySelector("button.jump");
        entry.scrollIntoView({ block: "center" });
        entry.focus({ preventScroll: true });
      } }, tr("↑ Files", "↑ 목록"));
    blocks[i] = { path, body, set, el: h("section.file", null, h("h3.file-head", null, fold, back), body) };
    parts.append(blocks[i].el);
    listed(i);
  };
  const add = (text) => {
    for (const { i, rows } of reader.feed(text)) {
      if (!blocks[i]) block(i);
      blocks[i].body.append(...windowed(rows.flatMap(long), (r) => r.text.length, row(revise)).map((c) => c.el));
    }
  };

  const top = h("div");
  const rest = h("div");
  const foot = h("div", { tabindex: "-1" });
  const wrong = h("div", { role: "status" });
  let busy = false;
  let failed = null;
  const go = async () => {
    if (busy) return;
    busy = true;
    failed = null;
    say();
    try {
      const page = await more(got.next);
      if (page.tree !== got.tree) throw new Error("it is another patch now; reload the page");
      Object.assign(got, { next: page.next, cut: page.cut });
      add(page.text);
    } catch (e) {
      failed = e;
    }
    busy = false;
    say();
    told();
  };
  const on = h("button", { type: "button", onclick: go });
  const say = () => {
    find.hidden = blocks.length < 8;
    const left = tr(`its last ${count(got.cut)} bytes are not shown`, `마지막 ${count(got.cut)}바이트가 표시되지 않았습니다`);
    const secret = withheld(got);
    top.replaceChildren(...(secret ? [note("quiet", secret)] : []), ...(got.cut ? [note("warn", got.next ? tr(`This patch goes on: ${left} yet. \u201cShow more\u201d below reads on.`, `패치가 더 있습니다. ${left}. 아래 \u201c더 보기\u201d를 누르세요.`)
      : tr(`This patch goes on: ${left} here. Read it whole in Pi or with Git.`, `패치가 더 있습니다. ${left}. 전체는 Pi나 Git에서 확인하세요.`))] : []));
    on.textContent = busy ? tr("Loading\u2026", "불러오는 중\u2026") : tr("Show more", "더 보기");
    on.setAttribute("aria-disabled", String(busy));
    const unlisted = total() - list.childNodes.length;
    rest.replaceChildren(...(unlisted ? [empty(tr(`and ${some(unlisted, "file")} more.`, `외 파일 ${count(unlisted)}개.`))] : []));
    // The button stays the same one while there is more, so that it keeps the focus.
    if (got.next && !on.parentNode) foot.append(on);
    if (!got.next && on.parentNode) {
      const here = document.activeElement === on;
      foot.replaceChildren(empty(got.cut ? tr("The rest is not shown here.", "나머지는 여기에 표시되지 않습니다.") : tr("That is all of it.", "여기까지가 전부입니다.")));
      if (here) foot.focus({ preventScroll: true });
    }
    wrong.replaceChildren(...(failed ? [note("bad", tr("Could not load more: ", "더 불러오지 못했습니다: "), failed.message, ".")] : []));
  };

  const fold = h("button", { type: "button", onclick: () => {
    open = !open;
    for (const b of blocks) b.set(open);
    fold.textContent = open ? tr("Fold all", "모두 접기") : tr("Unfold all", "모두 펼치기");
  } }, tr("Fold all", "모두 접기"));
  add(got.text);
  for (let i = blocks.length; i < got.files.length; i++) listed(i);
  say();
  return h("div", null, top,
    h("div.title", null, h("h2", null, tr(some(total(), "file"), `파일 ${count(total())}개`)), total() > 1 && fold, find),
    list, rest, parts, foot, wrong);
}
