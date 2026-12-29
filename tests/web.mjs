// What the page of `oms web` holds while events and answers come in any order. Its modules
// run here with just enough of a browser; run with: node --test tests/web.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

class Node {
  childNodes = [];
  className = "";
  dataset = {};
  style = {};
  isConnected = true;
  append(...all) { for (const n of all) this.appendChild(n instanceof Node ? n : Object.assign(new Node(), { data: n })); }
  appendChild(n) { n.remove(); n.parentNode = this; this.childNodes.push(n); return n; }
  prepend(...all) { this.childNodes.unshift(...all); }
  replaceChildren(...all) { for (const n of this.childNodes) n.parentNode = null; this.childNodes = []; this.append(...all); }
  remove() { if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter((n) => n !== this); this.parentNode = null; }
  showModal() { this.open = true; }
  close() { this.open = false; }
  setAttribute(name, value) { this[name] = value; }
  getBoundingClientRect() { return { top: 0 }; }
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(text) { this.replaceChildren(text); }
  find(cls) { return this.className.split(" ").includes(cls) ? [this] : this.childNodes.flatMap((n) => n.find(cls)); }
}
const dialog = new Node();
/// What the browser was told to show, and what a phone answers to the two questions about it.
let notified = [];
let fingers = false;
class Notification {
  static permission = "default";
  static async requestPermission() { return Notification.permission; }
  constructor(text, { tag }) { notified.push(text); this.tag = tag; }
}
const stored = new Map();
Object.assign(globalThis, {
  Notification, matchMedia: (query) => ({ matches: query.includes("any-") ? !fingers : fingers }),
  localStorage: { getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, v) },
  Node, innerHeight: 0, scrollY: 0, scrollTo() {}, requestAnimationFrame: setImmediate,
  IntersectionObserver: class { constructor(seen) { this.seen = seen; } observe(target) { this.seen([{ target, isIntersecting: true }]); } unobserve() {} disconnect() {} },
  document: { getElementById: () => dialog, createElement: (nodeName) => Object.assign(new Node(), { nodeName }), createTextNode: (data) => Object.assign(new Node(), { data }), documentElement: { scrollHeight: 0 } },
});

/// What the server answers now, what it was asked, and what it was sent.
let answer;
let asked = [];
let sent = [];
globalThis.fetch = async (path, init) => {
  asked.push(path.replace("/api/v1", ""));
  if (init.method === "POST") sent.push({ path: asked.at(-1), headers: init.headers, ...JSON.parse(init.body) });
  const body = await answer(asked.at(-1), init);
  // A comparison has a word there.
  const status = Number(body.status) || 200;
  return { ok: status < 300, status, text: async () => JSON.stringify(body) };
};
const until = async (what, done) => {
  for (let i = 0; i < 400; i++) {
    if (done()) return;
    await new Promise((r) => setTimeout(r, 10));
  }
  assert.fail(what);
};

const ui = new URL("../crates/oms-cli/src/web/ui/", import.meta.url);
const { markdown } = await import(new URL("md.js", ui));
const { Output } = await import(new URL("lines.js", ui));
const { change } = await import(new URL("project.js", ui));
const { inbox, project } = await import(new URL("views.js", ui));
const { machine } = await import(new URL("machine.js", ui));
const { runView } = await import(new URL("run.js", ui));
const { diff } = await import(new URL("diff.js", ui));
const notices = await import(new URL("notices.js", ui));
const { begin, forget, refreshShown, settle } = await import(new URL("api.js", ui));

test("a report with a line that patterns stumble over is drawn at once", () => {
  for (const line of [`# ${" ".repeat(200_000)}x\u2028end`, `- ${" ".repeat(200_000)}x\rend`]) {
    const began = performance.now();
    assert.match(markdown(line).textContent, /end/);
    assert.ok(performance.now() - began < 1000, `${performance.now() - began} ms`);
  }
});

/// The output of a run: `text` is what it has written.
function following(run) {
  answer = async (path) => {
    if (run.down) throw new TypeError("no server");
    const text = run.text;
    await run.slow?.promise;
    const from = Number(/offset=(\d+)/.exec(path)?.[1] ?? 0);
    return { text: text.slice(from), next: Math.max(from, text.length) };
  };
  const output = new Output("r1", () => {});
  const shown = () => output.pages.map((p) => p.text).join("");
  return { output, shown };
}

test("output that is told of while other output is read is shown", async () => {
  const run = { text: "one\n", slow: Promise.withResolvers() };
  const { output, shown } = following(run);
  output.end();
  // Written after the first page was read, and told before it came.
  run.text += "two\n";
  output.poke(8);
  run.slow.resolve();
  await until("two", () => shown() === "one\ntwo\n");
  run.slow = Promise.withResolvers();
  run.text += "three\n";
  output.poke(14);
  asked = [];
  await until("it is asked for", () => asked.length);
  run.text += "last\n";
  output.poke(19);
  run.slow.resolve();
  await until("last", () => shown().endsWith("three\nlast\n") && output.atEnd && !output.told);
  output.close();
});

test("output goes on after a request that failed", async () => {
  const run = { text: "one\n", down: true };
  const { output, shown } = following(run);
  await output.end();
  assert.ok(output.error);
  run.down = false;
  await output.again();
  assert.equal(shown(), "one\n");
  await until("the reader is at the end", () => output.atEnd && !output.told);
  run.down = true;
  run.text += "two\n";
  output.poke(8);
  await until("it fails", () => output.error);
  run.down = false;
  output.poke(8);
  await until("two", () => shown() === "one\ntwo\n" && !output.error);
  output.close();
});

/// The page of a project that has `runs`, the newest first.
function listed(all, inbox = { items: [], total: 0 }, waiting = 0, records = [], goals = [], changes = []) {
  answer = (path) => {
    if (path.endsWith("/benchmarks")) return { records, damaged_lines: 0, earlier: [] };
    if (path.includes("/compare?")) return records.verdict;
    const [, limit, before] = /runs\?limit=(\d+)(?:&before=(.*))?/.exec(path) ?? [];
    if (limit) {
      const from = before ? all.findIndex((r) => r.id === before) + 1 : 0;
      const runs = all.slice(from, from + Number(limit));
      return { runs, next: from + runs.length < all.length ? runs.at(-1).id : null };
    }
    if (path.startsWith("/runs/")) return { run: all.find((r) => `/runs/${r.id}` === path) };
    if (path === "/inbox") return inbox;
    if (path.endsWith("/changes")) return { changes, total: changes.length };
    if (path.endsWith("/checkout")) return { checkout: { name: "repo", branch: "topic", commit: "1a2b3c4d", ahead: 2, behind: 0, changed: 3, staged: 1, untracked: 0, conflicts: 0, added: 5, deleted: 1 } };
    if (path.endsWith("/goals")) return { goals, total: goals.length };
    if (path === "/jobs") return { jobs: [] };
    return { project: { id: "p1", name: "one", presence: "here", linked: 0, waiting } };
  };
  forget();
  const view = project("p1", () => {});
  const draw = () => {
    const page = new Node();
    begin();
    page.append(...view.render().flat(9).filter((n) => n instanceof Node));
    settle();
    return page;
  };
  const rows = () => draw().find("run").map((r) => r["data-key"]);
  /// As app.js does when an event comes.
  const event = (id, status) => {
    refreshShown((path) => path.includes("p1") || path.endsWith(id));
    view.event("run", { id, project_id: "p1", status });
  };
  return { view, draw, rows, event };
}
const made = (n, more) => ({ id: `r${n}`, action: "ask", status: "succeeded", created_at: n, started_at: n, finished_at: n, ...more });
const button = (node, text) => (node.onclick && node.textContent === text ? node : node.childNodes.map((n) => button(n, text)).find(Boolean));
/// Shows the runs below, until there are none if `all`.
async function older(draw, all) {
  while (button(draw(), "Show older runs")) {
    button(draw(), "Show older runs").onclick();
    await until("they are loaded", () => !button(draw(), "Loading\u2026"));
    if (!all) return;
  }
}

test("no run is missing from a list that many new ones came to", async () => {
  const all = Array.from({ length: 60 }, (_, i) => made(60 - i));
  const { draw, rows } = listed(all);
  await until("the first page", () => rows().length === 50);
  all.unshift(...Array.from({ length: 70 }, (_, i) => made(130 - i)));
  refreshShown();
  await until("the new ones", () => rows()[0] === "r130");
  await older(draw, true);
  assert.deepEqual(rows(), all.map((r) => r.id));
});

test("an older run that ends is shown as it is then", async () => {
  const all = Array.from({ length: 60 }, (_, i) => made(60 - i));
  all[55] = { ...all[55], status: "running", finished_at: null };
  const { draw, rows, event } = listed(all);
  await until("the first page", () => rows().length === 50);
  await older(draw);
  const row = () => draw().find("run").find((r) => r["data-key"] === "r5")?.textContent;
  await until("the older ones", () => row()?.includes("running"));
  all[55] = made(5, { finished_at: 65, patch: "/p" });
  asked = [];
  event("r5", "succeeded");
  event("r5", "succeeded");
  await until("its end", () => row().includes("succeeded"));
  assert.equal(asked.filter((path) => path === "/runs/r5").length, 2, "once more for all that came meanwhile");
  assert.match(row(), /patch not decided1m 0s/);
});

test("a run whose check failed does not look like a success", async () => {
  const { draw } = listed([made(2, { verified: { passed: false, exit_code: 1, command: "make" } }), made(1, { verified: { passed: true, exit_code: 0, command: "make" } })]);
  await until("both", () => draw().find("run").length === 2);
  const [failed, passed] = draw().find("run").map((r) => r.textContent);
  assert.match(failed, /^check failed/);
  assert.match(passed, /^succeeded/);
});

test("a project says when the inbox does not list all that waits there", async () => {
  const items = [{ kind: "patch_review", project_id: "p1", run: "r1", next: "review patch", at: 1 }];
  const { draw } = listed([made(1)], { items, total: 5 }, 5);
  await until("the rest", () => draw().textContent.includes("5 decisions in all"));
});

test("the checkout of a project that is here is shown", async () => {
  const { draw } = listed([made(1)], undefined, 0, [], []);
  await until("the branch", () => /Checkouttopic at 1a2b3c4d, 2 ahead of and 0 behind its upstream as last fetched3 changed, 1 of them staged \(\+5 \u22121\)/.test(draw().textContent));
});

test("a checkout says what it is and what is not known of it", async () => {
  const git = { name: "repo", branch: "topic", commit: "1a2b3c4d", ahead: null, behind: null, changed: 3, staged: 0, untracked: 0, conflicts: 0, added: null, deleted: null };
  for (const [said, words] of [
    [{ checkout: git, bare: false }, /Checkouttopic at 1a2b3c4d3 changed \(lines not counted\)/],
    [{ checkout: { ...git, name: null }, bare: true }, /Checkoutno files of its own: a bare Git repository/],
    [{ checkout: { ...git, name: null }, bare: false }, /Checkoutno Git repository/],
  ]) {
    const { draw } = listed([made(1)]);
    const plain = answer;
    answer = (path) => (path.endsWith("/checkout") ? said : plain(path));
    await until(String(words), () => words.test(draw().textContent));
  }
});

test("the changes of a project are listed, and one is read", async () => {
  const row = (n, more) => ({ id: `k-c${n}`, at: n, label: `turn ${n}`, kind: "turn", of: null, files: ["a", "b", "c"], total: 5, left_out: [], kept_until: null, directory: "/linked", gone: false, ...more });
  const all = [7, 6, 5, 4, 3, 2].map((n) => row(n));
  all[0] = row(7, { kind: "apply", of: "r9", gone: true });
  const { draw } = listed([made(1)], undefined, 0, [], [], all);
  await until("the changes", () => /Changes/.test(draw().textContent));
  assert.match(draw().textContent, /turn 7a patch put in of r9, .*5 files: a, b, c and 2 more, in \/linked\. Its text is gone/);
  assert.match(draw().textContent, /1 beforeturn 2/);
  const links = (node) => [...(node.href?.startsWith("#/change") ? [node.href] : []), ...node.childNodes.flatMap(links)];
  assert.deepEqual(links(draw()), [6, 5, 4, 3, 2].map((n) => `#/change/p1/k-c${n}`));
  // Nobody can look now: that says nothing of what Git still has.
  const away = listed([made(1)], undefined, 0, [], [], [row(7, { gone: null })]);
  await until("the change", () => /turn 7a turn of Pi/.test(away.draw().textContent));
  assert.match(away.draw().textContent, /in \/linked\. It cannot be read while the directory of the project is not there/);
  assert.deepEqual(links(away.draw()), []);

  answer = () => ({ change: row(6, { left_out: [".env"] }), files: [{ path: "a", added: 1, deleted: 0 }, { path: "b", added: 1, deleted: 0 }], more_files: 0, text: "diff --git a/a b/a\n@@ -0,0 +1 @@\n+x\n", next: null, cut: 0, redacted: true, tree: "t", withheld: { files: [".env"], total: 1 } });
  const view = change("p1", "k-c6", () => {});
  const page = new Node();
  const slot = new Node();
  const show = () => { begin(); page.replaceChildren(...[view.render()].flat(9)); view.drawn({ querySelector: () => slot }); settle(); };
  await until("the change", () => { show(); return slot.childNodes.length; });
  assert.match(page.textContent, /turn 6.*To take it back, ask Pi\..*Not in it\.env.*Keys that OMS recognizes/);
  assert.match(slot.textContent, /^The text of \.env is not shown here: files with such names often hold keys\..*2 files.*\+x/s);
  assert.equal(slot.find("pick").length, 0, "nothing is chosen here");
});

test("a goal tells what is verified from what is only said", async () => {
  const goal = (id, state, more) => ({ id, state, objective: `goal ${id}`, reason: null, until: null, check: null, ci: false, criteria: [], last: null, turns: 3, max_turns: 20, deadline: null, directory: "/repo", started_at: 1, touched_at: 2, ...more });
  const c = (text, done, verified, run = null) => ({ text, done, verified, run, why: "no matching completed check" });
  const goals = [goal("g2", "met", { check: "make" }), goal("g1", "paused", { reason: "it needs you.", last: { at: 1, passed: false, said: "exit 2", run: "r9" },
    criteria: [c("builds", true, true, "r7"), c("fast", true, false), c("small", false, false)] })];
  const { draw } = listed([made(1)], undefined, 0, [], goals);
  await until("the goals", () => draw().find("goal").length === 2);
  const [waits, over] = draw().find("goal").map((n) => n.textContent);
  assert.match(waits, /^paused goal g1Paused: it needs you\. Resume or end it in Pi with \/oms\./);
  assert.match(waits, /Criteria2 of 3 done, 1 verified.*Turns3 of 20.*Last checknot passed.*exit 2r9/);
  assert.match(waits, /verified builds r7said, not verified fast \(no matching completed check\)open small$/);
  assert.match(over, /^met goal g2Met bymake/);
  assert.match(draw().textContent, /1 goal that ended/);
  const none = listed([made(1)]);
  await until("the runs", () => none.draw().find("run").length);
  assert.doesNotMatch(none.draw().textContent, /Goals/);
});

test("a job whose cancel Slurm took says so until it has ended", async () => {
  const slurm = { job: "101", state: "RUNNING", stopping: true };
  const page = new Node();
  for (const [status, said] of [["running", "101, RUNNING, cancel requested"], ["cancelled", "101, RUNNING"]]) {
    listed([made(1, { status, remote: { slurm } })]);
    const view = runView("r1", "result", () => {});
    const job = () => {
      page.replaceChildren(...[view.render()].flat(9));
      return page.textContent.match(/Slurm job(101, RUNNING(, cancel requested)?)/)?.[1];
    };
    await until("the job", () => job());
    assert.equal(job(), said);
  }
});

test("fetched files say how they came, and only what the core gives can be taken", async () => {
  const row = (from, level, more) => ({ from, level, size: 2_500_000, collected_at: 1, provisional: false, printed: false, withheld: null, ...more });
  const odd = "out/a b&c=1.csv";
  listed([made(1, { action: "remote" })]);
  const plain = answer;
  let collected = "partial";
  const text = "begin<b>x</b>";
  let kind = { binary: true };
  answer = (path) => {
    if (path.endsWith("/files")) return { directory: "/s", machine: "lab", collected, later_runs: ["m2"], files: [row(odd, "checksum"), row("out/s", "size", { provisional: true }),
      row("out/big", "remote_only", { withheld: "it is only on lab" }), row("out/bad", "failed", { withheld: "it did not come: no room" }), row("/x/m1.out", "checksum", { printed: true })] };
    if (path.includes("/preview?")) return path.endsWith("out%2Fs") ? kind : { text, cut: true };
    return plain(path);
  };
  const page = new Node();
  const view = runView("r1", "files", () => {});
  const draw = () => { begin(); page.replaceChildren(...[view.render()].flat(9)); settle(); return page; };
  const at = (key) => within(draw(), key);
  await until("the files", () => at(odd));
  assert.match(draw().textContent, /ActivityOutputChangesFilesCollectednot all named results.*1 later run used.*m2.*It may hold keys that the preview leaves out/);
  assert.match(at(odd).textContent, /2\.5 MB.*same checksum.*PreviewDownload$/);
  assert.match(at("out/s").textContent, /same size, not checked.*may still change/);
  assert.match(at("out/big").textContent, /only on lab/);
  assert.match(at("out/bad").textContent, /it did not come: no room/);
  const links = (node) => [...(node.href && node.download ? [[node.href, node.download]] : []), ...node.childNodes.flatMap(links)];
  assert.deepEqual(links(draw()).map(([href]) => href), ["out%2Fa%20b%26c%3D1.csv", "out%2Fs"].map((f) => `/api/v1/runs/r1/file?from=${f}`));
  assert.equal(links(draw())[0][1], "a b&c=1.csv");
  assert.ok(!button(at("out/big"), "Preview") && at("/x/m1.out").textContent.startsWith("What it printed"));

  button(at(odd), "Preview").onclick();
  await until("its beginning", () => draw().textContent.includes("Only its beginning:"));
  assert.equal(asked.find((p) => p.includes("preview")), "/runs/r1/preview?from=out%2Fa%20b%26c%3D1.csv");
  // Text of another machine stays text.
  assert.ok(draw().find("lines").some((n) => n.textContent === text));
  button(at("/x/m1.out"), "Preview").onclick();
  await until("its end", () => draw().textContent.includes("Only its end:"));
  button(at("out/s"), "Preview").onclick();
  await until("no text", () => draw().textContent.includes("This is no text."));
  kind = { binary: true, too_large: true };
  refreshShown();
  await until("it is too large", () => draw().textContent.includes("too large to show here. Download it"));
  kind = { picture: { width: 640, height: 480 } };
  refreshShown();
  await until("a picture", () => draw().find("picture").length);
  assert.match(draw().textContent, /640 \u00d7 480 pixels/);
  assert.match(draw().find("picture")[0].src, /^\/api\/v1\/runs\/r1\/picture\?from=out%2Fs&at=1$/);
  button(draw(), "Close").onclick();
  assert.doesNotMatch(draw().textContent, /no text/);
  collected = "complete";
  refreshShown();
  await until("all of it", () => /Collectedall named results/.test(draw().textContent));

  // Where nothing is fetched from, there is no such part.
  listed([made(1, { action: "job" })]);
  const local = runView("r1", "output", () => {});
  await until("the run", () => { page.replaceChildren(...[local.render()].flat(9)); return /Changes/.test(page.textContent); });
  assert.doesNotMatch(page.textContent, /ChangesFiles/);
});

test("a patch of which a part was applied says so, and that the rest waits", async () => {
  const part = { mode: "write", patch: "/p", applied_at: null, partially_applied: true };
  const { draw } = listed([made(2, { ...part, verdict: "rejected" }), made(1, part)]);
  await until("the runs", () => draw().find("run").length === 2);
  assert.deepEqual(draw().find("did").map((n) => n.textContent), ["rejected, partly applied", "partly applied"]);
  const page = new Node();
  const view = runView("r1", "changes", () => {});
  const shown = () => {
    page.replaceChildren(...[view.render()].flat(9));
    return page.textContent;
  };
  await until("the run", () => shown().includes("Decision"));
  assert.match(shown(), /Decisionpartly applied/);
  assert.match(shown(), /Part of this patch is in your files\. The rest waits for your decision\./);
});

const number = (key, more) => ({ key, name: "fit", metric: "ms", value: 5, unit: " ms", lower: true, exit: 0, machine: "local", started_at: 1, conditions: {}, ...more });
const within = (node, key) => (node["data-key"] === key ? node : node.childNodes.map((n) => within(n, key)).find(Boolean));

test("measurements are found, chosen and compared, and only a loss looks like one", async () => {
  const seed = (n) => ({ conditions: { seed: n, dataset: "casf", dataset_version: "2016" } });
  const records = [number("a1", seed("1")), number("a1", { ...seed("1"), metric: "auc", value: 0.5, unit: "" }), number("a2", seed("2")),
    number("b1", { ...seed("1"), machine: "lab", from: "m1" }), number("x1", { name: "other & more" }), number(null, { value: null, unit: null, exit: 3 }),
    number("p1", { partial: true, name: "part" })];
  const { draw } = listed([made(1)], undefined, 0, records);
  await until("they are there", () => within(draw(), "fit a1"));
  const row = (key) => within(draw(), key);
  assert.match(row("fit a1").textContent, /ms 5 ms, lower is better.*auc 0\.5, lower is better.*casf 2016seed 1/, "both numbers of one measurement");
  assert.match(row("fit #5").textContent, /failed, exit 3.*no value.*no id to compare it by/);
  // What was not measured to its end is not put forward as a number.
  const bold = (key) => row(key).find("num").map((n) => n.nodeName);
  assert.deepEqual([bold("fit a1"), bold("fit #5"), bold("part p1")], [["b", "b"], ["span"], ["span"]]);
  assert.match(row("part p1").textContent, /incomplete.*ms 5 ms/);
  const search = (node) => node.oninput && node.type === "search" ? node : node.childNodes.map(search).find(Boolean);
  search(draw()).oninput({ target: { value: "LAB" } });
  assert.ok(row("fit b1") && !row("fit a1"));
  search(draw()).oninput({ target: { value: "" } });

  const press = (key, word) => button(key ? row(key) : draw(), word).onclick();
  press("fit a1", "Baseline");
  assert.ok(button(draw(), "Compare").disabled !== undefined && button(row("other & more x1"), "Candidate").disabled !== undefined);
  press("fit b1", "Baseline");
  press("fit b1", "Candidate");
  for (const [status, word, tone] of [["incomparable", "cannot be compared", "still"], ["insufficient_evidence", "not enough evidence", "still"],
    ["failed", "worse, or missed", "bad"], ["passed", "no loss", "good"]]) {
    records.verdict = { status, passed: status === "passed", details: [`ms because ${status}`] };
    asked = [];
    press(null, "Compare");
    await until(status, () => draw().textContent.includes(`ms because ${status}`));
    assert.deepEqual(asked.filter((p) => p.includes("compare")), ["/projects/p1/compare?name=fit&base=a1&candidate=b1"]);
    const said = draw().find("compare")[0].find("state")[0];
    assert.deepEqual([said.textContent, said.className], [word, `state ${tone}`]);
  }
  // Another choice is another question, and seeds are matched only if the user says how many.
  press("fit a2", "Baseline");
  assert.doesNotMatch(draw().textContent, /because passed/);
  assert.ok(button(draw(), "Compare").disabled !== undefined);
  const seeds = (node) => (node.inputmode ? node : node.childNodes.map(seeds).find(Boolean));
  for (const [typed, off] of [["0", true], ["33", true], ["2", false]]) {
    seeds(draw()).oninput({ target: { value: typed } });
    assert.equal(button(draw(), "Compare").disabled !== undefined, off, typed);
  }
  asked = [];
  press(null, "Compare");
  await until("it is asked", () => asked.some((p) => p.endsWith("compare?name=fit&base=a1,a2&candidate=b1&min_seeds=2")));
  press(null, "Clear");
  assert.equal(draw().find("compare").length, 0);
});

test("a project without a benchmark says nothing of experiments, and of what is damaged or moved it does", async () => {
  const { draw } = listed([made(1)]);
  await until("the runs", () => draw().find("run").length === 1);
  await until("it was asked", () => asked.some((p) => p.endsWith("/benchmarks")));
  await new Promise((r) => setTimeout(r, 20));
  assert.doesNotMatch(draw().textContent, /Experiments/);
  const plain = answer;
  answer = (path) => (path.endsWith("/benchmarks") ? { records: [], damaged_lines: 2, earlier: ["oms bench --history-from /old"] } : plain(path));
  refreshShown();
  await until("it is told", () => /Experiments2 lines.*are left out.*oms bench --history-from \/old/.test(draw().textContent));
});

/// The page of a run whose login may act, and what is sent from it. `post` answers that.
function acting(run, post, { files = [{ path: "a.txt", added: 1, deleted: 1 }], read_only = false } = {}) {
  sent = [];
  dialog.replaceChildren();
  dialog.open = false;
  answer = (path, init) => {
    if (init.method === "POST") return post(JSON.parse(init.body), path);
    if (path === "/overview" || path === "/projects?all=1") return { read_only, projects: [] };
    if (path.endsWith("/patch")) return { files, text: "", cut: 0, tree: "4b82", redacted: false };
    return { run, project_id: "p1", report: "" };
  };
  forget();
  const view = runView(run.id, run.patch ? "changes" : "report", () => {});
  const page = new Node();
  const main = { querySelector: (what) => (what.includes("patch") && run.patch ? slot : null) };
  const slot = new Node();
  const draw = () => {
    begin();
    page.replaceChildren(...[view.render()].flat(9));
    view.drawn(main);
    settle();
    return page;
  };
  const text = () => draw().textContent;
  const press = async (word) => {
    await until(word, () => button(draw(), word));
    button(draw(), word).onclick();
  };
  return { draw, slot, text, press, confirm: (word) => button(dialog, word).onclick() };
}
const buttons = (node) => (node.onclick ? [node.textContent] : node.childNodes.flatMap(buttons));
const offered = (draw) => buttons(draw()).filter((b) => b.endsWith("\u2026"));

test("a run offers what can be done with it, and only to who may", async () => {
  const patch = { mode: "write", patch: "/p" };
  const remote = { action: "remote", status: "running", remote: { machine: "lab" } };
  const job = { machine: "lab", slurm: { job: "7", state: "RUNNING", stopping: true } };
  for (const [more, all] of [
    [{ status: "running" }, ["Cancel\u2026"]],
    [{ status: "orphaned", action: "job" }, ["Cancel\u2026"]],
    [remote, ["Stop on lab\u2026"]],
    [{ ...remote, remote: job }, ["Stop again on lab\u2026"]],
    [{}, ["Accept\u2026", "Reject\u2026"]],
    [patch, ["Apply\u2026", "Accept\u2026", "Reject\u2026"]],
    [{ ...patch, status: "failed", partially_applied: true }, ["Apply\u2026", "Accept\u2026", "Reject\u2026"]],
    [{ ...patch, of: "r0" }, ["Accept\u2026", "Reject\u2026"]],
    [{ ...patch, verdict: "rejected" }, []],
    [{ ...patch, applied_at: 5 }, []],
    [{ verdict: "accepted" }, []],
    [{ action: "job" }, []],
    [{ ...remote, status: "succeeded" }, []],
  ]) {
    const shown = async (read_only) => {
      const { draw, text } = acting(made(1, more), null, { read_only });
      // What one answer brings is asked for by the next draw.
      for (let i = 0; i < 5; i++) {
        text();
        await new Promise((r) => setTimeout(r, 5));
      }
      assert.match(text(), /Runr1/);
      return [offered(draw), text()];
    };
    const [able, open] = await shown(false);
    assert.deepEqual(able, all, JSON.stringify(more));
    const [none, said] = await shown(true);
    assert.deepEqual(none, []);
    assert.equal(said.includes("oms web link --control"), open.includes("for your decision"));
  }
});

test("a patch is applied after a look at it, as it was shown", async () => {
  const run = made(1, { mode: "write", patch: "/p", verified: { passed: false, command: "make" } });
  const { text, press, confirm } = acting(run, ({ dry_run }) => {
    if (!dry_run) run.applied_at = 5;
    return { result: dry_run ? "fits" : "applied", files: [{ path: "a.txt", added: 1, deleted: 1 }], total: 1, conflicts: [], left_out: [], directory: "/repo" };
  });
  await press("Apply\u2026");
  await until("the question", () => dialog.open);
  assert.match(dialog.textContent, /1 file in \/repo\. Nothing is committed\.a\.txt\+1 -1.*Its check failed\./);
  assert.equal(sent.length, 1, "nothing is done before the answer");
  confirm("Apply to this file");
  await until("it is told", () => text().includes("Applied 1 file in /repo. Nothing was committed."));
  await until("and shown", () => text().includes("Decisionapplied"));
  assert.ok(!dialog.open);
  const what = { path: "/runs/r1/apply", headers: { "Content-Type": "application/json", "X-OMS-Act": "1" }, project: "p1", tree: "4b82" };
  assert.deepEqual(sent, [{ ...what, dry_run: true }, what]);
});

test("a patch that meets other changes is no error, and one that is in place asks nothing", async () => {
  const run = made(1, { mode: "write", patch: "/p" });
  for (const [reply, said] of [
    [{ status: 409, result: "conflict", conflicts: ["a.txt", "b.txt"] }, "these files have other changes in the same places: a.txt, b.txt."],
    [{ result: "already", conflicts: [] }, "The files already are as this patch wants them"],
    [{ status: 409, error: { kind: "refused", message: "the patch changed" } }, "Apply did not succeed: the patch changed."],
  ]) {
    const { text, press } = acting(run, () => reply);
    await press("Apply\u2026");
    await until(said, () => text().includes(said));
    assert.ok(!dialog.open);
    assert.equal(sent.length, 1);
  }
});

test("an action whose answer is lost is not sent again and not called a failure", async () => {
  const lost = () => { throw new TypeError("no server"); };
  // As a proxy between answers when the server behind it is gone.
  for (const post of [lost, () => ({ status: 502 })]) {
    const { text, press, confirm } = acting(made(1, { status: "running" }), post);
    await press("Cancel\u2026");
    assert.equal(sent.length, 0);
    asked = [];
    confirm("Cancel the run");
    await until("it is told", () => text().includes("No answer came. The action may have been carried out"));
    assert.doesNotMatch(text(), /did not succeed/);
    await until("the run is read again", () => asked.includes("/runs/r1"));
    await new Promise((r) => setTimeout(r, 1200));
    assert.equal(sent.length, 1);
  }
});

test("what waits for the end of a run is not said once it has ended", async () => {
  const run = made(1, { status: "running", finished_at: null });
  const { text, press, confirm } = acting(run, () => ({ result: "requested" }));
  await press("Cancel\u2026");
  confirm("Cancel the run");
  await until("it is told", () => text().includes("waiting for the run to stop"));
  Object.assign(run, { status: "cancelled", finished_at: 9 });
  await until("its end", () => text().includes("cancelled"));
  assert.doesNotMatch(text(), /waiting for the run to stop/);
});

/// Switches notices to `name` as the user does, and forgets what was shown before.
async function noticing(name, allowed = "granted") {
  Notification.permission = allowed;
  const pick = (node) => node.onchange ?? node.childNodes.map(pick).find(Boolean);
  let drawn = false;
  const target = { value: name };
  pick(notices.setting(() => { drawn = true; }))({ target });
  await until("it is switched", () => drawn);
  assert.equal(target.value, allowed === "granted" ? name : "off");
}
test("a patch is read page by page, and an apply knows what was not shown", async () => {
  const files = [{ path: "a", added: 3, deleted: 0 }, { path: "b", added: 1, deleted: 0 }, { path: "c", added: 1, deleted: 0 }];
  const text = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1,3 @@\n+one\n+two\n";
  const next = { 90: { text: "+diff --git a/x b/x\ndiff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n+bee\n", next: 190, cut: 60, tree: "t" }, 190: { text: "diff --git a/c b/c\n--- a/c\n+++ b/c\n@@ -1 +1 @@\n+sea\n", next: null, cut: 9, tree: "t" } };
  const first = { files, more_files: 2, text, next: 90, cut: 160, tree: "t" };
  let fail = true;
  let heard = 0;
  const got = { ...first };
  const el = diff(got, async (offset) => { if (fail) throw new Error("no answer"); return next[offset]; }, () => { heard += 1; }, new Set());
  const lines = () => el.find("file").map((f) => f.find("line").map((l) => `${l.childNodes[0]["data-now"] ?? ""}${l.textContent}`).slice(1).join("|"));
  assert.deepEqual(lines(), ["1+one|2+two"]);
  assert.match(el.textContent, /its last 160 bytes are not shown yet.*5 files.*b\+1 -0 not in the part shown.*and 2 files more\./s);
  button(el, "Show more").onclick();
  await until("it says so", () => /Could not load more: no answer\./.test(el.textContent));
  assert.equal(got.cut, 160);
  fail = false;
  button(el, "Show more").onclick();
  await until("the next page", () => got.cut === 60);
  assert.doesNotMatch(el.textContent, /Could not load|b\+1 -0 not in/);
  assert.deepEqual(lines(), ["1+one|2+two|3+diff --git a/x b/x", "1+bee"], "a line of the first file is no header");
  button(el, "Show more").onclick();
  await until("the last page", () => heard === 3);
  assert.match(el.textContent, /its last 9 bytes are not shown here\. Read it whole.*The rest is not shown here\.$/s);
  assert.equal(button(el, "Show more"), undefined);
  assert.equal(el.find("file").length, 3);

  // The question before an apply says it, until all was read.
  const run = made(1, { mode: "write", patch: "/p" });
  const { draw, slot, press } = acting(run, () => ({ result: "fits", total: 3, files, directory: "/r" }));
  const plain = answer;
  answer = (path, init) => (path.includes("/patch") ? (path.includes("offset") ? { ...next[190], cut: 0 } : { ...first, more_files: 0 }) : plain(path, init));
  await press("Apply\u2026");
  await until("the question", () => dialog.open);
  assert.match(dialog.textContent, /160 bytes of the patch are not shown on this page yet\./);
  dialog.open = false;
  button(slot, "Show more").onclick();
  await until("all of it", () => draw() && /That is all of it/.test(slot.textContent));
  await press("Apply\u2026");
  await until("the question again", () => dialog.open);
  assert.doesNotMatch(dialog.textContent, /not shown/);

  // What the page never shows is named there, with where it can be read.
  const secret = acting(run, () => ({ result: "fits", total: 1, files: files.slice(0, 1), directory: "/r" }));
  const other = answer;
  answer = (path, init) => (path.endsWith("/patch") ? { ...first, cut: 0, next: null, withheld: { files: [".env", "a.pem"], total: 21 } } : other(path, init));
  await secret.press("Apply\u2026");
  await until("the question", () => dialog.open);
  assert.match(dialog.textContent, /The text of \.env, a\.pem and 19 more is not shown here: files with such names often hold keys\. It goes in as it is; oms result r1 --patch prints it\./);
});

test("all that can be chosen is not all where the page cannot name every file", async () => {
  const files = [{ path: "a", added: 1, deleted: 0 }, { path: "b", added: 1, deleted: 0 }];
  const boxes = (node) => (node.nodeName === "input" ? [node] : node.childNodes.flatMap(boxes));
  for (const [more_files, named] of [[2, ["a", "b"]], [0, undefined]]) {
    const { draw, slot, press } = acting(made(1, { mode: "write", patch: "/p" }), () => ({ result: "fits", total: 2, files, directory: "/r" }));
    const plain = answer;
    answer = (path, init) => (path.endsWith("/patch") ? { files, more_files, text: "", next: null, cut: 0, tree: "t" } : plain(path, init));
    await until("the boxes", () => draw() && boxes(slot).length === 2);
    for (const box of boxes(slot)) box.onchange({ target: { checked: true } });
    await press("Apply 2 chosen\u2026");
    await until("it is sent", () => sent.length);
    assert.deepEqual(sent[0].files, named, `${more_files} more`);
  }
});

test("a machine is looked at only where that is allowed, and says what came of it", async () => {
  const lab = { name: "lab", state: "available", last: { at: 5, detail: null }, looked_at: 5, facts: ["CPU x: 8 cores, load 1 then"], failed: null, role: "ssh", scheduler: null, submit: null, until: null, data: null, note: null, jobs: [] };
  const open = (more, read_only = false) => {
    sent = [];
    answer = (path, init) => (init.method === "POST" ? { result: "no_answer", message: "no route" } : path === "/overview" ? { read_only, projects: [] } : { ...lab, ...more });
    forget();
    const view = machine("lab", () => {});
    return { view, draw: () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; } };
  };
  for (const [more, read_only, all] of [[{}, false, ["Look now\u2026"]], [{}, true, []], [{ state: "disabled" }, false, []], [{ state: "expired" }, false, []], [{ state: "unreachable" }, false, ["Look now\u2026"]]]) {
    const { draw } = open(more, read_only);
    draw();
    await until("the machine", () => /CPU x/.test(draw().textContent));
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(offered(draw), all, JSON.stringify([more, read_only]));
  }
  const { draw } = open({});
  await until("the button", () => button(draw(), "Look now\u2026"));
  button(draw(), "Look now\u2026").onclick();
  assert.deepEqual(sent, []);
  button(dialog, "Look now").onclick();
  assert.match(draw().textContent, /Asking lab/);
  assert.equal(button(draw(), "Look now\u2026"), undefined, "not twice");
  await until("the answer", () => /It gave no answer: no route\./.test(draw().textContent));
  assert.deepEqual(sent.map((s) => s.path), ["/machines/lab/look"]);
});

const waiting = (kind, run, at, more) => ({ kind, run, project: "repo", project_id: "p1", next: `see ${kind}`, at, ...more });
const box = (items, total = items.length, at = 1000) => ({ items, total, snapshot_at: at });
const told = (inbox) => {
  notified = [];
  notices.look(inbox, () => "repo");
  return notified;
};

test("a project in which Pi is open says how to reach it", async () => {
  const { mobile } = await import(new URL("parts.js", ui));
  const { h } = await import(new URL("dom.js", ui));
  const open = { now: { sessions: [{ name: "s" }] } };
  let pi;
  answer = () => pi;
  for (const [said, words, href] of [
    [{ installed: false, answers: false, url: null }, /add pi-mobile: scripts\/install.sh --with mobile/],
    [{ installed: true, answers: false, url: "https://pi.example/" }, /No Pi session shares itself now/],
    [{ installed: true, answers: true, url: null }, /did not find it when oms web started/],
    [{ installed: true, answers: true, url: "https://pi.example/" }, /lists all sessions.*paired there once/, "https://pi.example/"],
  ]) {
    pi = said;
    forget();
    const show = () => h("p", null, mobile(open));
    begin(); show(); settle();
    await until("it is told", () => words.test(show().textContent));
    const link = show().childNodes.find((n) => n.href);
    assert.deepEqual([link?.href, link?.rel], [href, href && "noopener noreferrer"]);
    asked = [];
    for (const closed of [undefined, { now: null }, { now: { sessions: [] } }]) assert.equal(mobile(closed), null);
    assert.deepEqual(asked, []);
  }
});

test("the inbox is filtered, and what is only told can be put aside", async () => {
  const items = [{ kind: "patch_review", project: "one", run: "r1", next: "review patch", at: 5 },
    { kind: "agent_failed", project: "two", run: "r2", next: "inspect failure", why: "quota_exhausted", at: 4 }];
  answer = () => ({ items, total: items.length, read_only: false });
  forget();
  const view = inbox(() => {});
  const draw = () => {
    const page = new Node();
    begin();
    page.append(...view.render().flat(9).filter((n) => n instanceof Node));
    settle();
    return page;
  };
  const rows = () => draw().find("wait").map((r) => r["data-key"]);
  await until("both", () => rows().length === 2);
  assert.match(draw().textContent, /inspect failure \(quota exhausted\)/);
  // Projects of one name are not one project.
  const [plain, was] = [answer, [...items]];
  const failed = (run, project_id) => ({ ...was[1], project: "api", project_id, run });
  items.splice(0, 9, failed("r3", "p1"), failed("r4", "p2"), failed("r5", "p3"), { ...was[0], project_id: null });
  answer = (path) => (path === "/overview" ? { projects: [{ id: "p1", name: "api", root: "/work/api" }, { id: "p2", name: "api", root: "/old/api" }] } : plain(path));
  forget();
  const select = (node) => (node.nodeName === "select" && node.childNodes[0].textContent === "all" ? [node] : node.childNodes.flatMap(select));
  // The third one is archived, and so in no list that names its directory.
  const names = () => select(draw())[0]?.childNodes.map((o) => o.textContent).join("|");
  await until("the projects", () => names() === "all|api old|api p3|api work|one");
  const pick = (value) => { select(draw())[0].onchange({ target: { value } }); return rows().join(); };
  for (const [name, run] of [["old", "r4"], ["work", "r3"], ["p3", "r5"], ["one", "r1"]]) {
    const option = select(draw())[0].childNodes.find((o) => o.textContent.endsWith(name));
    const shown = pick(option.value);
    assert.ok(shown.includes(run) && !shown.includes(","), `${name}: ${shown}`);
  }
  assert.equal(pick("").split(",").length, 4);
  items.splice(0, 9, ...was);
  answer = plain;
  forget();
  await until("both", () => rows().length === 2);
  button(draw(), "Mark 1 as seen").onclick();
  assert.match(draw().textContent, /review patch.*Seen in this browser.*inspect failure/s);
  assert.equal(button(draw(), "Mark 1 as seen"), undefined, "a decision cannot be put aside");
  items[1] = { ...items[1], at: 6 };
  refreshShown();
  await until("it failed again", () => !/Seen in this browser/.test(draw().textContent));
  stored.delete("oms-seen");
});

test("notices are off until they are asked for, and a phone is sent elsewhere", async () => {
  assert.equal(notices.level(), "off");
  told(box([]));
  assert.deepEqual(told(box([waiting("patch_review", "r1", 5)])), []);
  notified = [];
  await noticing("decisions", "denied");
  assert.deepEqual([notices.on(), notified], [false, []]);
  assert.match(notices.setting(() => {}).textContent, /does not allow/);
  await noticing("decisions");
  assert.deepEqual([notices.on(), notified], [true, ["Notices are on."]]);
  fingers = true;
  assert.match(notices.setting(() => {}).textContent, /come from pi-mobile/);
  fingers = false;
  await noticing("off");
});

test("what waits is told once, and what was there before is not", async () => {
  await noticing("decisions");
  told(box([]));
  await noticing("off");
  await noticing("decisions");
  const old = waiting("patch_review", "r1", 5);
  const goal = waiting("goal_paused", null, 6);
  const failure = waiting("agent_failed", "r2", 7);
  assert.deepEqual(told(box([old])), [], "the first answer is only remembered");
  const next = box([old, goal, failure]);
  assert.deepEqual(told(next), ["repo: see goal_paused"]);
  assert.deepEqual(told(next), [], "the same answer again");
  assert.deepEqual(told(box([failure, goal, old])), []);
  assert.deepEqual(told(box([])), []);
  assert.deepEqual(told(box([old])), ["repo: see patch_review"], "it was settled and came back");
  await noticing("failures");
  // A run that begins to wait for its plan keeps the time it was asked for.
  assert.deepEqual(told(box([old, waiting("usage_reset", "r3", -3600)])), ["repo: see usage_reset"]);
});

test("an old item that moves up into a list that was cut is no news", async () => {
  await noticing("off");
  await noticing("decisions");
  const all = Array.from({ length: 201 }, (_, i) => waiting("patch_review", `r${i}`, 900 - i));
  told(box(all.slice(0, 200), 201, 1000));
  const fresh = waiting("patch_review", "new", 1005);
  assert.deepEqual(told(box([fresh, ...all.slice(0, 199)], 202, 1010)), ["repo: see patch_review"]);
  assert.deepEqual(told(box(all.slice(0, 200), 201, 1020)), []);
  assert.deepEqual(told(box(all.slice(1), 200, 1030)), []);
});

test("an end is told once, and not of a run that is only judged", async () => {
  await noticing("off");
  await noticing("ends");
  const event = (id, status) => notices.heard({ id, project_id: "p1", status });
  told(box([]));
  event("r1", "succeeded"); // it had ended long ago
  assert.deepEqual(told(box([])), []);
  for (const status of ["queued", "running", "succeeded", "succeeded"]) event("r1", status);
  for (const status of ["running", "failed"]) event("r2", status);
  assert.deepEqual(told(box([waiting("agent_failed", "r2", 5)])), ["repo: see agent_failed", "repo: run succeeded"]);
  assert.deepEqual(told(box([])), []);
  await noticing("decisions");
  for (const status of ["running", "succeeded"]) event("r3", status);
  assert.deepEqual(told(box([])), []);
  await noticing("off");
});
