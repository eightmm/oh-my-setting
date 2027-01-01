// The files that came of a run on another machine. The core says which it gives, and why not.
import { count, h, known, some, when } from "./dom.js";
import { use } from "./api.js";
import { markdown } from "./md.js";
import { tr } from "./desk.js";
import { empty, facts, mark, note, part, table, to } from "./parts.js";

const LEVELS = {
  checksum: ["disc", "same checksum", "체크섬 일치"], size: ["query", "same size, not checked", "크기 일치, 내용 미확인"],
  remote_only: ["ring", "only there", "원격에만 있음"], failed: ["cross", "did not come", "가져오지 못함"],
};
/// How much of what the project names is here. Half of it must not look like all.
const COLLECTED = { complete: ["disc", "all named results", "지정한 결과 전부"], partial: ["bang", "not all named results", "지정한 결과 중 일부"], none: ["ring", "no named results", "지정한 결과 없음"] };

function size(bytes) {
  if (typeof bytes !== "number") return tr("unknown", "알 수 없음");
  const [unit, by] = [["GB", 1e9], ["MB", 1e6], ["KB", 1e3]].find(([, n]) => bytes >= n) || ["B", 1];
  return h("span.num", { title: tr(`${count(bytes)} bytes`, `${count(bytes)}바이트`) }, `${by === 1 ? bytes : (bytes / by).toFixed(1)} ${unit}`);
}

/// What a run printed lies at a place of OMS there, which says nothing.
const name = (f) => (f.printed ? h("span", { title: f.from }, tr("What it printed", "출력 내용")) : h("code", null, f.from));

/// The tab of a run: it knows which of the files is looked at.
export class Files {
  constructor(id, draw) {
    this.path = `/runs/${encodeURIComponent(id)}`;
    this.draw = draw;
    this.open = null;
    this.sought = false; // the preview was asked for and is not in view yet
  }

  drawn(main) {
    if (this.returnTo != null) {
      const rows = [...main.querySelectorAll(".came tr[data-key]")];
      const row = rows.find((r) => r.dataset.key === this.returnTo);
      this.returnTo = null;
      const trigger = row?.querySelector("button") ?? main.querySelector(".came button");
      trigger?.focus({ preventScroll: true });
      trigger?.scrollIntoView({ block: "center" });
    }
    const at = this.sought && main.querySelector(".came ~ section:not(:has([role=status]))");
    if (!at) return;
    this.sought = false;
    at.scrollIntoView({ block: "nearest" });
  }

  preview({ from, printed, collected_at }) {
    const name = encodeURIComponent(from);
    // What was fetched again is another picture, and a browser keeps the one of an address.
    const src = `/api/v1${this.path}/picture?from=${name}&at=${collected_at}`;
    return part(use(`${this.path}/preview?from=${name}`), ({ picture: p, pdf, binary, too_large, text, cut }) =>
      p ? [empty(tr(`${count(p.width)} \u00d7 ${count(p.height)} pixels`, `${count(p.width)} \u00d7 ${count(p.height)} 픽셀`)), h("img.picture", { src, width: p.width, height: p.height, alt: tr(`The picture ${from}. If you see only this, your browser cannot show it.`, `사진 ${from}. 이 글만 보이면 브라우저가 표시하지 못하는 형식입니다.`) })]
      : pdf ? h("p", null, h("a", { href: src, target: "_blank", rel: "noopener" }, tr("Open the PDF", "PDF 열기")))
      : binary ? empty(too_large ? tr("This picture is too large to show here. Download it to see it.", "사진이 너무 커서 표시할 수 없습니다. 다운로드해서 보세요.") : tr("This is no text.", "텍스트 파일이 아닙니다."))
      : !text ? empty(tr("It is empty.", "빈 파일입니다."))
      : [cut && empty(printed ? tr("Only its end:", "끝부분만 표시:") : tr("Only its beginning:", "앞부분만 표시:")), !printed && /\.(md|markdown)$/i.test(from) ? markdown(text) : h("pre.lines", { tabindex: "0", "aria-label": tr(`Preview of ${from}`, `미리보기: ${from}`) }, text)]);
  }

  row(f, machine) {
    const [shape, word, korean] = LEVELS[f.level] || ["query", known(f.level)];
    const open = this.open === f.from;
    const show = () => { this.open = open ? null : f.from; this.sought = !open; this.draw(); };
    return {
      key: f.from,
      cells: [
        name(f),
        size(f.size),
        [mark(shape, f.level === "remote_only" ? tr(`only on ${machine}`, `${machine}에만 있음`) : tr(word, korean)), f.provisional && mark("bang", tr("may still change", "아직 바뀔 수 있음")),
          f.withheld && h("div.quiet", null, f.withheld)],
        f.collected_at ? when(f.collected_at) : tr("not here", "없음"),
        f.withheld ? null : h("div.tools", null,
          h("button", { type: "button", "aria-expanded": String(open), "aria-label": tr(`Preview ${f.printed ? "what it printed" : f.from}`, `미리보기: ${f.printed ? "출력 내용" : f.from}`), onclick: show }, tr("Preview", "미리보기")),
          !f.printed && h("a", { href: `/api/v1${this.path}/file?from=${encodeURIComponent(f.from)}`, download: f.from.split("/").at(-1), "aria-label": tr(`Download ${f.from}`, `다운로드: ${f.from}`) }, tr("Download", "다운로드"))),
      ],
    };
  }

  render() {
    return part(use(`${this.path}/files`), (d) => {
      if (!d.files.length) return empty(tr("Nothing of this run was fetched.", "이 실행에서 가져온 파일이 없습니다."));
      const shown = d.files.find((f) => f.from === this.open && !f.withheld);
      const [shape, word, korean] = COLLECTED[d.collected] || ["query", known(d.collected)];
      const heads = [[tr("File on the machine", "머신의 파일")], [tr("Size", "크기")], [tr("Compared with there", "원본과 비교")], [tr("Fetched", "가져온 시각")], [tr("Look at it", "보기")]];
      return [
        facts([["Collected", mark(shape, tr(word, korean)), "가져온 범위"], ["Kept in", h("code", null, d.directory), "보관 위치"]], "wide"),
        d.later_runs.length > 0 && note("warn", tr(`${some(d.later_runs.length, "later run")} used the same directory there, so these may be of `, `이후 실행 ${count(d.later_runs.length)}개가 같은 폴더를 썼으므로 다음 실행의 파일일 수 있습니다: `),
          d.later_runs.map((id, i) => [i > 0 && ", ", h("a", { href: to.run(id) }, h("code", null, id))]), "."),
        h("div.came", null, table(tr("Fetched files", "가져온 파일"), heads, d.files.map((f) => this.row(f, d.machine)))),
        d.files.some((f) => !f.withheld && !f.printed) && empty(tr("A download is the file as it is. It may hold keys that the preview leaves out.", "다운로드는 원본 그대로입니다. 미리보기에서 뺀 키가 들어 있을 수 있습니다.")),
        shown && h("section", { "data-key": `preview ${shown.from}` }, h("div.title", null, h("h2", null, tr("Preview of ", "미리보기: "), shown.printed ? tr("what it printed", "출력 내용") : name(shown)),
          h("button", { type: "button", onclick: () => { this.returnTo = shown.from; this.sought = false; this.open = null; this.draw(); } }, tr("Close", "닫기"))), this.preview(shown)),
      ];
    });
  }
}
