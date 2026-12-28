// What the page of `oms web` holds while events and answers come in any order. Its modules
// run here with just enough of a browser; run with: node --test tests/web.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

class Node {
  childNodes = [];
  dataset = {};
  style = {};
  isConnected = true;
  append(...all) { this.childNodes.push(...all.map((n) => (n instanceof Node ? n : Object.assign(new Node(), { data: n })))); }
  prepend(...all) { this.childNodes.unshift(...all); }
  replaceChildren(...all) { this.childNodes = []; this.append(...all); }
  remove() {}
  setAttribute(name, value) { this[name] = value; }
  getBoundingClientRect() { return { top: 0 }; }
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(""); }
  find(cls) { return this.className?.split(" ").includes(cls) ? [this] : this.childNodes.flatMap((n) => n.find(cls)); }
}
Object.assign(globalThis, {
  Node, innerHeight: 0, scrollY: 0, scrollTo() {}, requestAnimationFrame: setImmediate,
  IntersectionObserver: class { observe() {} unobserve() {} disconnect() {} },
  document: { createElement: () => new Node(), createTextNode: (data) => Object.assign(new Node(), { data }), documentElement: { scrollHeight: 0 } },
});

/// What the server answers now, and what it was asked.
let answer;
let asked = [];
globalThis.fetch = async (path) => {
  asked.push(path.replace("/api/v1", ""));
  const body = await answer(asked.at(-1));
  return { ok: true, status: 200, text: async () => JSON.stringify(body) };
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
const { project } = await import(new URL("views.js", ui));
const { runView } = await import(new URL("run.js", ui));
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
function listed(all, inbox = { items: [], total: 0 }, waiting = 0) {
  answer = (path) => {
    const [, limit, before] = /runs\?limit=(\d+)(?:&before=(.*))?/.exec(path) ?? [];
    if (limit) {
      const from = before ? all.findIndex((r) => r.id === before) + 1 : 0;
      const runs = all.slice(from, from + Number(limit));
      return { runs, next: from + runs.length < all.length ? runs.at(-1).id : null };
    }
    if (path.startsWith("/runs/")) return { run: all.find((r) => `/runs/${r.id}` === path) };
    if (path === "/inbox") return inbox;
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

test("a project says when the inbox does not list all that waits there", async () => {
  const items = [{ kind: "patch_review", project_id: "p1", run: "r1", next: "review patch", at: 1 }];
  const { draw } = listed([made(1)], { items, total: 5 }, 5);
  await until("the rest", () => draw().textContent.includes("5 decisions in all"));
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
