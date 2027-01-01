// "Today": what to do next, as one model proposes it from short facts of all projects. It is asked only
// when somebody presses for it, and what it proposes is only words, which the user checks and sends.
import { h, known, some, when } from "./dom.js";
import { last, refresh, use } from "./api.js";
import { Actions, ask, button } from "./act.js";
import { Box, closedDrafts, discardWarning, draftWarning, hasDraft, manageDrafts, move, write } from "./box.js";
import { searchText, tr } from "./desk.js";
import { canOpenPi, mark, note, part, quickList, reads, sameSession, section, sessionState, stateLabel, tell, tile, to } from "./parts.js";

const PATH = "/today";
/// An event tells when the answer is there. Without events it is asked for this often meanwhile.
const AGAIN = 5000;
const MOST = 5;
const NAMED = 5;

/// The conversations of a project that can be written to: first one that asks, then one that waits for
/// words, and of those the one used last.
const ORDER = ["asking", "idle"];
const listeners = (id) => {
  const rank = (s) => (ORDER.includes(s.state) ? ORDER.indexOf(s.state) : ORDER.length);
  const source = use("/sessions");
  if (!id || source.error) return [];
  return (source.data?.sessions ?? []).filter(s => s.id && s.project_id === id && !s.twice).sort((a, b) => rank(a) - rank(b) || (b.last?.at ?? 0) - (a.last?.at ?? 0));
};
function current(s, project) {
  const rows = use("/sessions");
  if (rows.error || reads() !== false) return false;
  return s.project_id === project && !!sameSession(s, rows.data?.sessions);
}
/// Words for a project in which no Pi is open are kept as the draft of a box of their own.
const spare = (id) => `project ${id}`;
const notMoved = draw => manageDrafts(draw, draftWarning());
/// Takes there what stands in the box of a conversation that was closed.
export function bring(session, id, draw) {
  if (move(session, spare(id), id)) location.hash = to.project(id);
  else notMoved(draw);
}

function names(all) {
  return all.slice(0, NAMED).join(", ") + (all.length > NAMED ? tr(` and ${all.length - NAMED} more`, ` 외 ${all.length - NAMED}개`) : "");
}

export class Today {
  constructor(draw) {
    this.actions = new Actions("today", draw, "");
    this.draw = draw;
    this.timer = 0;
    this.waits = false; // for an answer that is still to be told
    this.before = null; // what was known when it was asked for, until that is read again
  }

  async ask() {
    const done = await this.actions.send("today", "Asking", tr("Asking\u2026", "요청 중\u2026"), "today", {}, () => null);
    if (done) this.before = last(PATH);
    refresh(PATH);
  }

  render() {
    const t = use(PATH);
    const may = reads() === false;
    if (!may && t.data && !t.data.items?.length && t.data.state !== "ready") return null;
    return h("section.today", { "data-key": "today" }, h("div.title", null, h("h2", null, tr("Today", "오늘 할 일"))), part(t, (d) => {
      const items = (d.items ?? []).slice(0, MOST);
      const works = d.state === "working" || (this.before !== null && this.before === d);
      const news = this.waits && !works;
      this.waits = works;
      if (news) tell(d.state === "failed" ? tr("No new suggestions.", "새 추천이 없습니다.") : items.length ? tr(`${some(items.length, "suggestion")}.`, `추천 ${items.length}건`) : tr("Nothing to do was found.", "추천할 일이 없습니다."));
      if (works) this.timer ||= setTimeout(() => { this.timer = 0; refresh(PATH); }, AGAIN);
      const failed = d.state === "failed" && !works;
      const busy = this.actions.busy;
      const suggest = may && button(items.length || ["ready", "failed"].includes(d.state) ? tr("Suggest again", "다시 추천") : tr("Suggest what to do", "할 일 추천"), () => this.ask(), busy || works);
      if (suggest) suggest.title = tr("One model reads a few facts of each project, once.", "모델 하나가 각 프로젝트의 주요 정보를 한 번 읽습니다.");
      const about = [items.length || (d.state === "ready" && !works) ? [tr("From ", "생성 "), when(d.at), d.model && tr(`, by ${d.model}`, ` · ${d.model}`), "."] : works && tr("This can take a minute.", "잠시 시간이 걸릴 수 있습니다."),
        d.left_out?.length > 0 && tr(` Not read, by their own rules: ${names(d.left_out)}.`, ` 프로젝트 설정에 따라 읽지 않음: ${names(d.left_out)}.`)].filter(Boolean);
      return [
        failed && note("warn", tr("No new suggestions", "새 추천 없음"), d.message ? `: ${d.message.replace(/\.$/, "")}` : "", "."),
        d.state === "ready" && !works && !items.length && h("p.note", null, tr("Nothing to do was found.", "추천할 일이 없습니다.")),
        this.issue && note("warn", this.issue),
        items.length > 0 && h("ol.rows", null, items.map((i, n) => this.item(i, n, may))),
        h("div.tools", null,
          suggest,
          works && h("span", { role: "status" }, mark("half", tr("Reading your projects", "프로젝트 읽는 중"))),
          about.length > 0 && h("p.quiet", null, about)),
        this.actions.told({}, "today"),
      ];
    }));
  }

  /// One proposal, as the way to where its words can be sent.
  item({ project_id: id, name, what, why, words }, n, may) {
    const all = may ? listeners(id) : [];
    const [there] = all;
    return h("li", { "data-key": `${n} ${id}` },
      h("a.row", { href: there ? to.session(there.id) : to.project(id), onclick: (e = {}) => {
        if (!may || e.button || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
        this.issue = null;
        if (reads() !== false || (there && !current(there, id))) this.issue = tr("Session changed. Choose again.", "세션이 바뀌었습니다. 다시 선택하세요.");
        else if (!write(there ? there.id : spare(id), words, id, there?.boot)) this.issue = draftWarning();
        if (this.issue) { e.preventDefault(); this.draw(); }
      } },
        h("span.turn.num", { "aria-hidden": "true" }, n + 1), tile(id, name),
        h("span.body", null, h("b", null, what), h("span.why", null, h("span.name", null, known(name), all.length > 1 && tr(`, in ${there.name || "a conversation without a name"}`, ` · ${there.name || "이름 없는 세션"}`)), " ", why))));
  }

  close() {
    clearTimeout(this.timer);
    this.actions.close();
  }
}

/// On the page of a project: the words that wait for a Pi there. `opening` can open one for them.
export function offer(p, opening, draw, visit = id => { location.hash = to.session(id); }) {
  if (!hasDraft(spare(p.id))) return null;
  const held = new Box(spare(p.id), null, () => {});
  const words = held.text();
  if (!words) return null;
  const discard = tr("Discard draft", "초안 삭제");
  const drop = () => {
    const draft = closedDrafts(false).find(d => d.id === held.key && d.draft === words);
    if (draft) ask(tr("Discard this project draft?", "이 프로젝트의 초안을 삭제할까요?"), [h("p", null, p.name)], discard, () => { if (!draft.discard()) alert(discardWarning()); draw(); });
  };
  const go = s => {
    if (held.text() !== words || reads() !== false || s.project_id !== p.id || s.twice) return draw();
    if (move(held.key, s.id, p.id, s.boot)) visit(s.id);
    else notMoved(draw);
  };
  const source = use("/sessions");
  const sessions = listeners(p.id), [there] = sessions;
  const name = s => s.name || s.terminal || s.id;
  const changed = tr("Session or draft changed. Reopen the list.", "세션이나 초안이 변경됐습니다. 목록을 다시 여세요.");
  const choose = () => {
    const label = tr("Choose session", "세션 선택");
    const notice = h("small.jump-notice", { role: "status" });
    const choices = sessions.map(s => {
      const detail = [hasDraft(s.id) && tr("Append to draft", "초안에 추가"), stateLabel(sessionState(s)), s.id, s.model].filter(Boolean).join(" · ");
      return { s, detail, find: searchText(`${name(s)} ${detail}`) };
    });
    quickList(document.getElementById("quick"), {
      label, placeholder: tr("Name, model or ID…", "이름, 모델 또는 ID…"), emptyText: tr("No results", "검색 결과 없음"),
      tools: () => h("div.jump-filters", null, h("b", null, label), tr("Draft only · no send", "초안으로만 이동 · 전송 안 함"), notice),
      search: q => choices.filter(c => c.find.includes(q)).slice(0, 40),
      render: c => h("span", null, h("b", null, name(c.s)), h("small", { title: c.detail }, c.detail)),
      valid({ s }) {
        if (held.text() === words && current(s, p.id)) return true;
        notice.textContent = changed;
        return false;
      },
      open: c => go(c.s),
    });
  };
  const copy = async () => {
    let said = tr("Copied.", "복사했습니다.");
    try { await navigator.clipboard.writeText(words); } catch { said = tr("Not copied. Mark the words and copy them.", "복사하지 못했습니다. 글을 선택해 직접 복사하세요."); }
    held.r.said = said;
    tell(said);
    draw();
  };
  return h("div.offer", { "data-key": "offer" }, h("p.words.recovery", { tabindex: 0 }, words),
    held.unsaved && note("warn", tr("Draft kept in memory only. Copy it before reloading.", "메모리에만 있는 초안입니다. 새로고침 전에 복사하세요.")), h("div.tools", null,
    reads() === false && (sessions.length > 1 ? button(tr("Choose session…", "세션 선택…"), choose)
      : there ? button(tr(`Move draft to ${name(there)}`, `${name(there)}에 초안 옮기기`), () => current(there, p.id) ? go(there) : notMoved(draw))
      : source.data && !source.error && canOpenPi(p) && button(tr("Open Pi with this…", "초안으로 Pi 열기…"), () => opening.ask(p, go, h("p", null, tr("These words then stand in its box, for you to send: ", "직접 전송할 수 있도록 입력창에 넣습니다: "), h("code.words.recovery", { tabindex: 0 }, words))), opening.busy)),
    button("Copy", copy), button(`${discard}…`, drop), held.r.said && h("span.quiet", null, held.r.said)));
}
