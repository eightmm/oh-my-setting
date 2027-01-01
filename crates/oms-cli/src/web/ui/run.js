// One run: what is known of it, and its report, activity, output and changes.
import { age, count, h, known, morph, short, some, span, stamp, when } from "./dom.js";
import { get, refresh, use } from "./api.js";
import { stream } from "./live.js";
import { agentModel, command, decision, empty, facts, live, note, opens, outcome, part, project, quickList, reads, sameSession, section, state, tell, title, to, took, tokens, unheard } from "./parts.js";
import { Actions, Opening, button, undecided } from "./act.js";
import { Box, draftWarning, handoff, manageDrafts } from "./box.js";
import { markdown } from "./md.js";
import { Output } from "./lines.js";
import { diff } from "./diff.js";
import { Files } from "./files.js";
import { named } from "./shown.js";
import { excerpt, matchRange, searchText, tr } from "./desk.js";

const TABS = [["report", "Report"], ["activity", "Activity"], ["output", "Output"], ["changes", "Changes"], ["files", "Files"]];
const words = (name) => (name ? String(name).replaceAll("_", " ") : "unknown");
const list = (items) => items?.length ? h("ul.plain", null, items.map((i) => h("li", null, i))) : null;
const at = (t) => (typeof t === "number" ? h("time", { title: age(t) }, stamp(t)) : null);
const runs = (ids) => ids?.length ? ids.map((id) => [h("a", { href: to.run(id) }, h("code", null, id)), " "]) : null;

function verification(run) {
  const v = run.verified;
  if (run.verify_pending) return "asked for, no result yet";
  if (!v) return "none asked for";
  return [state(v.passed ? "succeeded" : "failed"), ` exit ${known(v.exit_code)} `, h("code", null, v.command),
    v.hint && h("p", null, v.hint),
    v.tail && h("details", null, h("summary", null, "End of what it printed"), h("pre", { tabindex: "0" }, v.tail))];
}

function routed(run) {
  if (!run.route?.length && !run.candidates?.length) return null;
  return [list(run.route), run.candidates?.length ? h("details", null, h("summary", null, some(run.candidates.length, "login"), " looked at"),
    h("ul.plain", null, run.candidates.map((c) => h("li", null, h("b", null, c.provider), ` ${c.outcome}`, c.model && ` ${c.model}`,
      c.effort && ` ${c.effort}`, c.kind && ` (${words(c.kind)})`, ": ", c.reasons.join("; "))))) : null];
}

function used(run) {
  const u = run.usage;
  if (!u) return live(run) ? "none reported yet" : "unknown, none reported";
  // Older records say 0 where nobody knew.
  const cached = u.cached_tokens_known === true || (u.cached_tokens_known === undefined && u.cached_tokens > 0);
  return [h("div", { title: `${count(u.input_tokens)} in, ${count(u.output_tokens)} out` }, tokens(u)),
    h("div.quiet", null, `cache read ${cached ? short(u.cached_tokens) : "unknown"}, written ${short(u.cache_write_tokens)}`),
    typeof u.credits === "number" && h("div.quiet", null, `${count(u.credits)} credits`)];
}

/// The conversations that are open now. One of a run may be over, or have been a command line.
const open = () => use("/sessions").data?.sessions;

function about(run, project, name) {
  const agent = !command(run);
  const r = run.remote;
  const model = [h("div", null, known(run.model)),
    run.served_model && run.served_model !== run.model && h("div.quiet", null, `served: ${run.served_model}`),
    run.served_mismatch && note("warn", "Another vendor's model than the one asked for."),
    run.served_note && h("div.quiet", null, run.served_note)];
  return facts([
    ["Project", project ? h("a", { href: to.project(project) }, name || project) : "unknown"],
    ["Decision", run.verdict || run.applied_at || run.partially_applied ? decision(run) : run.patch && "none recorded"],
    ["Model", agent && model],
    ["Provider login", agent && known(run.provider)],
    ["Effort", agent && known(run.effort)],
    ["Local address", run.endpoint],
    ["Tokens", agent && used(run)],
    ["Tool calls", agent && count(run.tools)],
    ["Check", agent && run.mode === "write" ? verification(run) : run.verified ? verification(run) : null],
    ["Exit code", !agent && (live(run) ? null : known(run.exit_code ?? r?.progress?.code))],
    ["Likely cause", run.failure_cause && [words(run.failure_cause.cause), run.failure_cause.evidence && h("div.quiet", null, run.failure_cause.evidence)]],
    ["Machine", r && [r.machine, r.computer && ` (${r.computer})`]],
    ["Slurm job", r?.slurm && `${known(r.slurm.job)}, ${known(r.slurm.state)}${live(run) && r.slurm.stopping ? ", cancel requested" : ""}`],
    ["Commit", r?.head && [h("code", null, r.head.slice(0, 8)), r.changed > 0 && ` and ${some(r.changed, "uncommitted file")}`]],
    ["Last heard of", r && [when(r.seen_at)]],
    ["Asked", at(run.created_at)],
    ["Started", at(run.started_at) || (live(run) ? "not yet" : "never")],
    ["Ended", live(run) ? null : at(run.finished_at) || "unknown"],
    ["Goes on", run.resume_at && [stamp(run.resume_at), ` (${age(run.resume_at)})`]],
    ["Took", took(run)],
    ["May write", words(run.mode) === "write" ? (agent ? "yes, in its own copy" : "yes") : "no"],
    ["Why this one", agent && routed(run)],
    ["Failed before", run.attempts?.length ? h("ul.plain", null, run.attempts.map((a) =>
      h("li", null, h("b", null, a.provider), a.model && ` ${a.model}`, `: ${words(a.error.kind)}, ${a.error.message}`))) : null],
    ["Stays local", run.local_only && "yes"],
    ["Goes on from", runs(run.continues && [run.continues])],
    ["Checks", runs(run.of && [run.of])],
    ["Checked by", runs(run.checked_by)],
    ["Group", run.group && h("code", null, run.group)],
    ["Directory", h("code", null, known(run.cwd))],
    ["Left out", list(run.left_out)],
    ["Copy kept in", run.kept && h("code", null, run.kept)],
    ["Told meanwhile", run.instructions?.length ? h("ul.plain", null, run.instructions.map((i) =>
      h("li", null, `${i.text} (${words(i.delivery)})`))) : null],
    ["Session", run.session && (open()?.some((s) => s.id === run.session) ? h("a", { href: to.session(run.session) }, h("code", null, run.session)) : h("code", null, run.session))],
    ["Run", h("code", null, run.id)],
  ]);
}

function report(body) {
  const { run } = body;
  const text = body.report || run.summary;
  const notes = run.notes;
  return [
    notes?.question && note("warn", notes.question.needs_user ? "It asks you: " : "It asks: ", notes.question.text,
      notes.question.answered_by ? " (answered)" : ""),
    text ? [markdown(text), named(body.files)] : empty(live(run) ? "No report yet: it comes when the run ends." : command(run)
      ? "A command writes no report. See its output." : "This run left no report."),
    body.report_cut ? note("warn", "The report is longer than what is shown here. Read it whole in Pi.") : null,
    run.handoff && section("What it had done", null, markdown(run.handoff)),
    notes && ["reported_checks", "unresolved", "limitations", "suggested_next_steps"].map((name) => notes[name]?.length
      ? section({ reported_checks: "Checks it says it made", unresolved: "Unresolved", limitations: "Limits", suggested_next_steps: "Next steps it suggests" }[name], null, list(notes[name]))
      : null),
  ];
}

const EVENTS = 200;

function happened(e) {
  if (e.kind === "status") return [state(e.to), e.from && h("span.quiet", null, ` was ${words(e.from)}`),
    typeof e.exit_code === "number" && ` exit ${e.exit_code}`, e.error && h("div", null, `${words(e.error.kind)}: ${e.error.message}`)];
  if (e.kind === "activity") return e.text;
  if (e.kind === "instruction") return ["instruction ", h("code", null, e.key), ` ${words(e.delivery)}`];
  if (e.kind === "recovered") return ["taken over: ", e.facts.join("; ")];
  if (e.kind === "truncated") return "The log is full: later activity was left out.";
  return words(e.kind);
}

/// The event log, newest first. It is asked for what comes after the last one known.
class Activity {
  constructor(id, changed) {
    this.path = (after) => `/runs/${encodeURIComponent(id)}/events?after=${after}&limit=${EVENTS}`;
    this.changed = changed;
    this.items = null;
    this.error = null;
    this.busy = false;
    this.seq = -1; // up to which the log was asked for
  }
  async work(job) {
    if (this.busy) return;
    this.busy = true;
    this.error = null;
    try { await job(); } catch (e) { this.error = e; }
    this.busy = false;
    this.changed();
  }
  sync(seq) {
    if (this.busy || this.error || seq <= this.seq) return;
    this.work(async () => {
      // The log is small: a few rounds reach its end, and the next event goes on.
      for (let i = 0; i < 5; i++) {
        const after = this.items?.at(-1)?.seq ?? Math.max(0, seq - EVENTS);
        const { events } = await get(this.path(after));
        this.items = [...(this.items || []), ...events];
        if (events.length < EVENTS) break;
      }
      this.seq = seq;
    });
  }
  earlier() {
    this.work(async () => {
      const first = this.items[0].seq;
      const { events } = await get(this.path(Math.max(0, first - 1 - EVENTS)));
      this.items = [...events.filter((e) => e.seq < first), ...this.items];
    });
  }
  render(seq) {
    this.sync(seq);
    const again = h("button", { type: "button", onclick: () => { this.error = null; this.changed(); } }, "Try again");
    const failed = this.error && h("div.failed", null, note("bad", "Could not load the activity: ", this.error.message, "."), again);
    if (!this.items) return failed || h("p.note.quiet", { role: "status" }, "Loading\u2026");
    if (!this.items.length) return failed || empty("Nothing has been recorded yet.");
    return [failed, h("ol.log", null, this.items.toReversed().map((e) => h("li", { "data-key": e.seq },
      h("time", { title: stamp(e.at) }, stamp(e.at).slice(11)), h("div", null, happened(e))))),
    this.items[0].seq > 1 && h("button", { type: "button", onclick: () => this.earlier() }, "Show earlier")];
  }
}

/// Providers whose workers take nothing while they run. Of an account with another name the core says it.
const DEAF = ["codex", "agy", "kiro"];
/// How a run ended that can be asked for once more.
const FAILED = ["failed", "timed_out", "interrupted"];

/// `here` can reveal the destination in an already open chat or split.
export function runView(id, asked, draw, here, visitSession) {
  const path = `/runs/${encodeURIComponent(id)}`;
  const activity = new Activity(id, draw);
  const actions = new Actions(id, draw);
  const files = new Files(id, draw);
  const opening = new Opening(id, draw);
  const worker = new Box(`run ${id}`, `${path}/tell`, draw, { look: told });
  let output = null;
  let patch = null; // the patch in the page, what it was made from, and the files chosen in it
  let gone = false;
  let body = null;
  let unfolded = false;
  let sought = false, position = null;
  let watched = false;
  let scrolling, lastTop;
  let tabs, tabSize, tabHeight;
  function measureTabs() {
    if (!tabs?.isConnected) return;
    tabHeight = `${tabs.offsetHeight}px`;
    tabs.parentElement.style.setProperty('--tabs-height', tabHeight);
  }
  // Activity is newest first; output is oldest first. Fetch only on movement toward
  // the corresponding edge, not simply because a short run fits in the viewport.
  function scrolled() {
    const root = scrolling === window ? document.documentElement : scrolling;
    const previous = lastTop;
    lastTop = root.scrollTop;
    if (document.hidden || !body || !root.isConnected) return;
    if (tab() === "activity" && lastTop > previous && root.scrollHeight - lastTop - root.clientHeight < 200
      && !activity.busy && !activity.error && activity.items?.[0]?.seq > 1) activity.earlier();
    if (tab() === "output" && lastTop < previous && output?.el.isConnected && !output.atStart && !output.cut
      && !output.busy && !output.poking && !output.error) {
      const top = scrolling === window ? 0 : root.getBoundingClientRect().top;
      const first = output.box.getBoundingClientRect().top - top;
      if (first > -240 && first < root.clientHeight) output.earlier();
    }
  }

  const tab = () => asked || (body.run.action === "remote" ? "files" : command(body.run) ? "output" : live(body.run) ? "activity" : "report");

  /// Words about this run go to the conversation that started it, or else to one of its project.
  const listeners = () => open()?.filter(s => !s.twice && s.project_id === body.project_id && (s.project_id || s.id === body.run.session)) ?? [];
  const asks = () => reads() === false && Boolean(listeners().length || (open() && opens(project(body.project_id))));
  /// Puts them into its box. The user sends them.
  function ask(words) {
    const go = (s) => {
      if (!handoff(s.id, words, s.boot, { run: true })) return manageDrafts(draw, draftWarning());
      if (here?.(s)) return;
      if (visitSession) visitSession(s.id);
      else location.hash = to.session(s.id);
    };
    const peers = listeners();
    const there = peers.find(s => s.id === body.run.session) ?? (peers.length === 1 ? peers[0] : null);
    const changed = tr('Session changed. Reopen the run.', '세션이 바뀌었습니다. 실행 기록을 다시 여세요.');
    const valid = s => !gone && reads() === false && !use('/sessions').error && s.project_id === body.project_id && sameSession(s, open());
    if (there) return valid(there) ? go(there) : tell(changed);
    if (peers.length) {
      const choices = peers.map(s => ({ s, key: searchText([s.name, s.id, s.pid, s.model].join(' ')) }));
      const info = h('small', { role: 'status' }, tr('Choose a conversation · draft only', '대화 선택 · 초안만 추가'));
      quickList(document.getElementById('quick'), {
        label: tr('Choose draft destination', '초안을 추가할 대화 선택'), placeholder: tr('Name, model or ID…', '이름, 모델 또는 ID…'), emptyText: tr('No results', '검색 결과 없음'),
        tools: () => h('div.jump-filters', null, info),
        search: query => choices.filter(c => c.key.includes(query)).slice(0, 40),
        render: ({ s }) => h('span', null, h('b', null, s.name || s.id), h('small', null, `PID ${s.pid} · ${s.model || s.id}`)),
        valid({ s }) { if (valid(s)) return true; info.textContent = changed; return false; },
        open: ({ s }) => go(s),
      });
    } else opening.ask(project(body.project_id), go, h("p", null, "These words then stand in its box, for you to send: ", h("code", null, words)));
  }

  /// What Pi can be asked about a run that ended.
  function later(run) {
    if (live(run) || !asks()) return null;
    const on = run.remote ? ` on ${run.remote.machine}` : "";
    // Its work may be done, or go on: a second one could meet it.
    const lost = run.action === "remote" && run.status === "interrupted";
    const all = [
      ["ask", "delegate"].includes(run.action) && button("Follow up in Pi", () => ask(`Follow up on run ${id}: `), opening.busy),
      lost && button("Ask Pi what became of it", () => ask(`Run ${id}${on} ended without a known result. Find out what became of it, and do not start it again before that is known.`), opening.busy),
      FAILED.includes(run.status) && !lost && button("Ask Pi to try again", () => ask(`Run ${id}${on} failed (${words(run.error?.kind ?? run.status)}). ${run.patch ? "Inspect the partial patch and the failure first. Check what can be reused before retrying; do not apply or discard the patch without confirmation." : "Look at why and try it again."}`), opening.busy),
    ].filter(Boolean);
    return [all.length > 0 && h("div.tools", null, all), opening.told({}, "open")];
  }

  /// What a running worker was told is on its record, under the id of the message.
  const heard = (run) => (run.instructions ?? []).map((i) => ({ id: i.key, state: i.delivery }));
  async function told() {
    const n = worker.begin();
    const got = await get(path).catch(() => null);
    worker.learn(n, got && heard(got.run));
    refresh(path);
    draw();
  }
  /// A message in the conversation waits for the worker where Pi does: this one does not.
  function instruct(run) {
    const can = reads() === false && run.status === "running" && !command(run) && !DEAF.includes(run.provider) && open()?.some((s) => s.id === run.session);
    worker.learn(0, heard(run));
    return h("div", { "data-key": "worker" },
      worker.messages({ off: !can }),
      can ? worker.render({ label: "Instruction for the worker", hint: "Tell the worker something", name: "Tell it" })
        : worker.text() && reads() === false && note("quiet", "Not sent to the worker: ", h("span.words", null, worker.text())));
  }

  function changes(run) {
    if (!run.patch) return empty(live(run) && run.mode === "write" ? "No changes yet: they are collected when the run ends."
      : run.mode === "write" && !command(run) ? "This run changed nothing that a patch could hold."
      : command(run) ? "A command works in place: its changes are not recorded with it." : "This run was read-only: it has no changes.");
    const waits = { "patch not decided": "This patch waits for your decision.", "partly applied": "Part of this patch is in your files. The rest waits for your decision." }[decision(run)];
    const got = use(`${path}/patch`);
    const mine = undecided(run) && !run.of && reads() === false;
    return [
      waits && note("warn", waits, reads() && [" Decide in Pi with /oms, or log in with a code from ", h("code", null, "oms web link --control"), "."]),
      reads() === false && actions.patch(run, patch, body.project_id),
      undecided(run) && !run.of && h("p.note.quiet", null, asks() ? "To have a part of it changed, press \u201cRevise\u201d there. You say how in the box of Pi."
        : ["To have it changed, tell Pi: ", h("code", null, `revise ${id}: \u2026`)]),
      part(got, () => h("div", { "data-slot": "patch", class: mine ? `choosing ${asks() ? "revising" : ""}` : "" })),
    ];
  }

  return {
    /// The output of a run that is at work, and to the end of it: only that can grow.
    watches() {
      watched ||= Boolean(body) && live(body.run);
      return watched ? `run=${encodeURIComponent(id)}` : "";
    },
    /// Another part of the same run: what was read of it stays.
    tab(name, y) {
      asked = name;
      if (!here) position = { y };
    },
    placed() { if (output?.loaded && output.atEnd && tab() === "output") output.bottom(); },
    title: () => (body ? `${words(body.run.action)} ${id}` : id),
    up: () => (body?.project_id ? to.project(body.project_id) : "#/"),
    render() {
      const r = use(path);
      body = r.data;
      if (unheard(r) || gone) return [title("Run ", h("code", null, id)),
        note("warn", "OMS keeps no record of this run: it was removed, or never was here."), h("a", { href: "#/" }, "Go to the overview")];
      return part(r, () => {
        const { run } = body;
        const now = tab();
        return h("div.one", null,
          h("header", null,
            title(run.name || `${words(run.action)}`, outcome(run), !live(run) && decision(run) && h("span.tag", { class: run.applied_at || run.verdict ? "" : "warn" }, decision(run))),
            !command(run) && agentModel(run),
            h("p.task", null, run.task || "no task text"),
            run.error && note("bad", h("b", null, words(run.error.kind)), ": ", run.error.message,
              run.error.resets_at ? tr(` Resets ${age(run.error.resets_at)}.`, ` 초기화 시각: ${age(run.error.resets_at)}.`) : ""),
            run.status === "orphaned" && note("warn", "The process that owned this run is gone. The next OMS that starts settles it; its worker may still run."),
            live(run) && run.activity && h("p.note", null, h("b", null, "Now: "), run.activity),
            reads() === false && actions.head(run, now),
            later(run), instruct(run)),
          h("aside", { class: unfolded ? "unfolded" : "" },
            h("button.unfold", { type: "button", "aria-expanded": String(unfolded), onclick: () => { unfolded = !unfolded; draw(); } }, "Facts",
              h("span.quiet", null, took(run))),
            about(run, body.project_id, project(body.project_id)?.name)),
          h("div.main", null,
            h("nav.tabs", { "aria-label": "Parts of this run" }, TABS.filter(([name]) => name !== "files" || run.action === "remote").map(([name, text]) =>
              h("a", { href: to.run(id, name), "aria-current": name === now ? "page" : null }, text))),
            h("div.tab", { "data-key": now },
              now === "report" ? report(body) : now === "activity" ? activity.render(run.seq)
                : now === "files" ? files.render() : now === "output" ? [h("div.tools", { "data-slot": "tools" }), h("div", { "data-slot": "output" })] : changes(run))));
      });
    },
    /// What keeps its own nodes is put in after the draw.
    drawn(main) {
      files.drawn(main);
      worker.drawn(main);
      const root = body && ["activity", "output"].includes(tab())
        ? (main.matches?.(".console-body") ? main : main.ownerDocument?.defaultView) : null;
      if (scrolling !== root) {
        scrolling?.removeEventListener("scroll", scrolled);
        scrolling = root;
        if (root) {
          lastTop = root === window ? scrollY : root.scrollTop;
          root.addEventListener("scroll", scrolled, { passive: true });
        }
      }
      const place = main.querySelector('[data-slot="output"]');
      if (place) {
        if (!output) {
          output = new Output(id, draw);
          sought = true;
          output.end();
        }
        if (output.el.parentNode !== place) place.replaceChildren(output.el);
        if (sought && output.loaded) {
          sought = false;
          if (position?.y == null) output.bottom();
        }
        tools(main.querySelector('[data-slot="tools"]'));
      }
      const slot = main.querySelector('[data-slot="patch"]');
      const nav = main.querySelector('.one nav.tabs');
      if (nav !== tabs) {
        tabSize?.disconnect();
        tabs = nav;
        if (tabs) {
          measureTabs();
          tabSize = new ResizeObserver(measureTabs);
          tabSize.observe(tabs);
        }
      } else if (tabs && tabHeight) {
        // morph removes inline properties from the run body on each refresh.
        tabs.parentElement.style.setProperty('--tabs-height', tabHeight);
      }
      const got = slot && use(`${path}/patch`).data;
      if (got) {
        // Drawn again only when it is another patch, or folds and place would be lost.
        if (patch?.got.text !== got.text || patch.got.tree !== got.tree) {
          const chosen = new Set();
          // What is still not shown of it changes as the user reads on.
          const mine = { ...got };
          const more = (offset) => get(`${path}/patch?offset=${offset}`);
          patch = { got: mine, chosen, el: diff(mine, more, draw, chosen, revise), unpick: () => { patch = null; draw(); } };
          draw(); // what can be done with it is known now
        }
        if (patch.el.parentNode !== slot) slot.replaceChildren(patch.el);
      }
      // A deep link may arrive before the run or its output. Place it once, not on live redraws.
      if (position && body) {
        if (position.y != null) {
          if (place && !output.loaded && !output.error) return;
          scrollTo(0, position.y);
        } else {
          const content = main.querySelector(".one .main");
          if (!asked) scrollTo(0, 0);
          else if (content && (content.getBoundingClientRect().top < 0 || matchMedia("(max-height: 480px)").matches))
            content.scrollIntoView({ block: "start" });
          this.placed();
        }
        position = null;
      }
    },
    event(name, e) {
      if (e.id !== id) return;
      if (name === "gone") gone = true;
      else output?.poke(name === "output" ? e.end : undefined);
    },
    reset() { output?.again(); },
    close() { gone = true; tabSize?.disconnect(); scrolling?.removeEventListener("scroll", scrolled); output?.close(); actions.close(); opening.close(); },
  };

  /// The place of the file and the numbers of its lines, no name: a worker chose that, and it would
  /// become a word of the user.
  function revise(file, span) {
    const { tree } = patch.got;
    ask(`Revise file ${file} of the patch of run ${id}${tree ? `, tree ${tree}` : ""}, @@ ${span} @@: `);
  }

  function findOutput(o) {
    const pages = o.snapshot().reverse();
    for (const page of pages) page.key = searchText(page.rows.join('\n'));
    const info = h('small', { role: 'status' }, tr('Loaded output only · up to 40 newest matches', '불러온 출력만 · 최근 일치 항목 최대 40개'));
    quickList(document.getElementById('quick'), {
      label: tr('Find in output', '출력 검색'), placeholder: tr('Search loaded output…', '불러온 출력 검색…'),
      emptyText: tr('No matching lines', '일치하는 줄 없음'), tools: () => h('div.jump-filters', null, info),
      search(query) {
        const hits = [];
        if (!query) return hits;
        for (const { chunk, rows, key } of pages) {
          if (!key.includes(query)) continue;
          for (let i = rows.length - 1; i >= 0; i--) {
            const line = rows[i], at = searchText(line).indexOf(query);
            if (at < 0) continue;
            hits.push({ chunk, i, line, at });
            if (hits.length === 40) return hits;
          }
        }
        return hits;
      },
      render: ({ line, at }, query) => h('span.file-hit', null, excerpt(line, at, query.length)),
      valid({ chunk, i, line }) {
        if (!gone && o === output && chunk.el.getClientRects().length && getComputedStyle(chunk.el).visibility === 'visible' && chunk.rows[i] === line) return true;
        info.textContent = tr('Output changed. Reopen search.', '출력이 변경되었습니다. 검색을 다시 여세요.');
        return false;
      },
      open: ({ chunk, i, line, at }, query) => o.reveal(chunk, i, matchRange(line, at, query.length)),
    });
  }

  function tools(place) {
    const o = output;
    const first = o.pages[0];
    const button = (text, off, act, tag = 'button') => h(tag, { type: 'button', disabled: off || o.busy, onclick: act }, text);
    const end = o.atEnd && !o.told;
    const say = o.error ? note("bad", "Could not load the output: ", o.error.message, ".")
      : !o.loaded ? h("p.note.quiet", null, "Loading\u2026")
      : !first && body?.run.action === "remote" ? empty("What a run on another machine printed is fetched with its ", h("a", { href: to.run(id, "files") }, "files"), ".")
      : !first ? empty(body?.run && live(body.run) ? "No output yet." : "This run has no output.")
      : h("p.quiet.num", null, `Bytes ${count(first.start)} to ${count(o.pages.at(-1).next)}`, end ? ", the end" : "",
        end && body?.run && live(body.run) ? (stream.state === "open" ? "; new output appears here" : "; asked for once a minute") : "", ".");
    const top = [
      button("Start", !o.pages.length, () => o.start().then(() => place.scrollIntoView({ block: "nearest" }))),
      button("End", !o.pages.length, () => (o.atEnd ? o.poke() : o.end()).then(() => o.bottom())),
      first && button(tr('Find in output', '출력 검색'), false, () => findOutput(o), 'button.find-output'),
      o.error && button("Try again", false, () => o.again()), say,
      first && o.cut && note("warn", "The middle of this output was not kept. Start shows what came before it."),
      first && !o.cut && !o.atStart && button("Show earlier", false, () => o.earlier()),
    ];
    const want = h("div.tools", { "data-slot": "tools" }, top);
    // The place itself is a slot, which the page leaves alone: its content is brought up to date here.
    const inner = place.firstElementChild || place.appendChild(h("div"));
    morph(inner, h("div", null, ...want.childNodes));
    const foot = o.loaded && !o.atEnd && first ? (o.error ? "" : "Loading more\u2026") : "";
    if (o.foot.textContent !== foot) o.foot.textContent = foot;
  }
}
