// What the page of `oms web` holds while events and answers come in any order. Its modules
// run here with just enough of a browser; run with: node --test tests/web.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

// The page starts in the language of the browser; here that is not the one of this computer.
Object.defineProperty(globalThis.navigator, "language", { configurable: true, value: "en-US" });

class Node {
  static TEXT_NODE = 3;
  childNodes = [];
  className = "";
  dataset = {};
  style = {};
  isConnected = true;
  append(...all) { for (const n of all) this.appendChild(n instanceof Node ? n : Object.assign(new Node(), { data: n })); }
  appendChild(n) { n.remove(); n.parentNode = this; this.childNodes.push(n); return n; }
  prepend(...all) { for (const n of all) n.parentNode = this; this.childNodes.unshift(...all); }
  insertBefore(n, at) { n.remove(); n.parentNode = this; this.childNodes.splice(at ? this.childNodes.indexOf(at) : this.childNodes.length, 0, n); return n; }
  replaceChildren(...all) { for (const n of this.childNodes) n.parentNode = null; this.childNodes = []; this.append(...all); }
  get children() { return this.childNodes.filter((n) => n.nodeName); }
  get firstChild() { return this.childNodes[0] ?? null; }
  get nextSibling() { const all = this.parentNode?.childNodes ?? []; return all[all.indexOf(this) + 1] ?? null; }
  get attributes() { return []; }
  addEventListener(name, heard) { (this.heard ??= {})[name] = heard; }
  hasAttribute(name) { return this[name] !== undefined; }
  getAttribute(name) { return this[name] ?? null; }
  querySelector(what) { return this.childNodes.map((n) => (n.nodeName === what ? n : n.querySelector(what))).find(Boolean) ?? null; }
  querySelectorAll(what) { return what === ".math" ? this.find("math") : []; }
  focus() {}
  scrollIntoView() { this.scrolled = true; }
  /// A field of one column: a line of 20 for each of its text.
  get scrollHeight() { return 20 * String(this.value ?? "").split("\n").length; }
  blur() { this.heard?.compositionend?.({}); }
  setSelectionRange(start, end) { this.selectionStart = start; this.selectionEnd = end; }
  remove() { if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter((n) => n !== this); this.parentNode = null; }
  showModal() { this.open = true; }
  close() { this.open = false; }
  setAttribute(name, value) { this[name] = value; }
  removeAttribute(name) { delete this[name]; }
  getBoundingClientRect() { return { top: 0 }; }
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(text) { this.replaceChildren(text); }
  find(cls) { return this.className.split(" ").includes(cls) ? [this] : this.childNodes.flatMap((n) => n.find(cls)); }
}
const dialog = new Node();
const said = new Node(); // what is read aloud
// A test that fails before it closes its page must not keep the process.
const every = setInterval;
globalThis.setInterval = (...a) => every(...a).unref();
/// What the browser was told to show, and what a phone answers to the two questions about it.
let notified = [];
let fingers = false;
class Notification {
  static permission = "default";
  static async requestPermission() { return Notification.permission; }
  constructor(text, { tag }) { notified.push(text); this.tag = tag; }
}
const stored = new Map();
/// What a tab keeps over a reload, and a login clears.
const tab = {};
const storage = (all, name, value) => Object.defineProperty(all, name, { value, enumerable: false });
storage(tab, "getItem", (k) => tab[k] ?? null);
storage(tab, "setItem", (k, v) => { tab[k] = v; });
storage(tab, "removeItem", (k) => { delete tab[k]; });
Object.assign(globalThis, {
  Notification, matchMedia: (query) => ({ matches: query.includes("any-") ? !fingers : fingers }),
  localStorage: { getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, v) },
  getComputedStyle: () => ({ lineHeight: "20px", paddingTop: "0px", paddingBottom: "0px" }), sessionStorage: tab, addEventListener() {}, removeEventListener() {}, innerWidth: 1440,
  Node, innerHeight: 0, scrollY: 0, scrollTo() {}, requestAnimationFrame: setImmediate,
  IntersectionObserver: class { constructor(seen) { this.seen = seen; } observe(target) { this.seen([{ target, isIntersecting: true }]); } unobserve() {} disconnect() {} },
  ResizeObserver: class { observe() {} unobserve() {} disconnect() {} },
  document: { visibilityState: "visible", getElementById: (id) => (id === "said" ? said : dialog), createElement: (nodeName) => Object.assign(new Node(), { nodeName }), createElementNS: (_, nodeName) => Object.assign(new Node(), { nodeName }), createTextNode: (data) => Object.assign(new Node(), { data }), documentElement: { scrollHeight: 0 } },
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
const { inbox, jobs, machines, project, usage } = await import(new URL("views.js", ui));
const { machine } = await import(new URL("machine.js", ui));
const { runView } = await import(new URL("run.js", ui));
const { diff } = await import(new URL("diff.js", ui));
const { talk } = await import(new URL("talk.js", ui));
const { Console, resources, outcomes } = await import(new URL("console.js", ui));
const { diffPairs, reviewHunks } = await import(new URL("studio.js", ui));
test("the page asks at once for every module it starts with", () => {
  const read = (name) => readFileSync(new URL(`../crates/oms-cli/src/web/ui/${name}`, import.meta.url), "utf8");
  const needed = new Set(["app.js"]);
  for (const name of needed) for (const [, next] of read(name).matchAll(/^(?:import|export)\b[^;]*?from ["']\.\/([^"']+)["']/gm)) needed.add(next);
  const asked = [...read("index.html").matchAll(/(?:modulepreload" href|module" src)="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(asked.toSorted(), [...needed].toSorted());
});

test("Git review keeps file headers and hunk boundaries separate from quoted patch text", () => {
  const hunks = reviewHunks("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+diff --git a/x b/x\n@@ -8,2 +8,2 @@ name\n keep\n-old\n+new\ndiff --git a/b b/b\n@@ -0,0 +1 @@\n+한글");
  assert.equal(hunks.length, 3);
  assert.equal(hunks[0].lines.at(-1), "+diff --git a/x b/x");
  assert.equal(hunks[1].file, "diff --git a/a b/a");
  assert.equal(hunks[1].lines.at(-1), "+new");
  assert.equal(hunks[2].file, "diff --git a/b b/b");
  assert.equal(reviewHunks("Diff withheld: hidden or private paths changed.").length, 0);
});

test("a split diff pairs changes only within one hunk, even for lines that look like headers", () => {
  assert.deepEqual(diffPairs("--- a/f\n+++ b/f\n@@ -1 +1 @@\n--- name\n+++ name\n+extra\n keep\n-drop\n@@ -8 +8 @@\n+new"), [
    ["--- a/f"], ["+++ b/f"], ["@@ -1 +1 @@"], ["--- name", "+++ name"], [undefined, "+extra"], [" keep"], ["-drop", undefined], ["@@ -8 +8 @@"], [undefined, "+new"],
  ]);
});

test("agent outcomes count failed verification, never infer a duration or a passing cancellation", () => {
  const run = (status, extra) => ({ status, started_at: 10, finished_at: 13, ...extra });
  assert.deepEqual(outcomes([run("succeeded"), run("succeeded", { verified: { passed: false }, finished_at: 17 }), run("timed_out", { started_at: null }),
    run("failed", { finished_at: 4 }), run("running"), run("orphaned"), run("cancelled")]), { completed: 4, passed: 1, measured: 2, mean: 5 });
  assert.equal(outcomes([]).mean, null);
});
const boxes = await import(new URL("box.js", ui));
const notices = await import(new URL("notices.js", ui));
const live = await import(new URL("live.js", ui));

test("a stream that ended without a word is opened again, and one that never beat is left alone", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const made = [], had = globalThis.EventSource;
  globalThis.EventSource = class {
    static CLOSED = 2;
    on = {};
    constructor(url) { this.url = url; made.push(this); }
    addEventListener(name, heard) { this.on[name] = heard; }
    close() { this.closed = true; }
  };
  t.after(() => { live.want(null); live.listenLive(() => {}); globalThis.EventSource = had; });
  const told = [];
  live.listenLive((name) => told.push(name));
  live.want("session=s-1");
  made[0].onopen();
  t.mock.timers.tick(600_000);
  assert.equal(made.length, 1, "an older server sends no beat");
  made[0].on.beat({});
  t.mock.timers.tick(39_000);
  made[0].on.talk({ data: "{}" });
  t.mock.timers.tick(39_000);
  assert.equal(made.length, 1, "what is heard counts as well");
  t.mock.timers.tick(1000);
  assert.deepEqual([made.length, made[0].closed, made[1].url], [2, true, "/api/v1/stream?session=s-1"]);
  told.length = 0;
  made[1].onopen();
  assert.ok(told.includes("reset"), "and what was missed is read");
  t.mock.timers.tick(40_000);
  assert.equal(made.length, 3, "also one that ended before its first beat");
  made[2].onerror();
  t.mock.timers.tick(40_000);
  assert.equal(made.length, 4, "and one that the browser cannot open again");
  t.mock.timers.tick(40_000);
  assert.equal(made.length, 5, "or that never opens");
  made[4].onopen();
  live.want(null);
  t.mock.timers.tick(600_000);
  assert.equal(made.length, 5, "a closed page opens none");
});
const desk = await import(new URL("desk.js", ui));
const { checklist } = await import(new URL("workspace.js", ui));

test("task totals use the last real plan, not examples, tool output or previous versions", () => {
  const plan = [
    { id: "a", kind: "user", text: "- [ ] older" },
    { id: "b", kind: "assistant", text: "- [X] ready\n  * [ ] next" },
    { id: "c", kind: "tool", text: "- [x] tool" },
    { id: "d", kind: "assistant", text: "````md\n```\n- [x] example\n~~~\n- [ ] another\n````" },
  ];
  assert.deepEqual(checklist(plan), [{ id: "b", done: true, label: "ready" }, { id: "b", done: false, label: "next" }]);
  assert.equal(checklist([{ kind: "assistant", text: "- [ ] task\n".repeat(101) }]).length, 100);
});
const { begin, forget, refresh, refreshShown, settle, use } = await import(new URL("api.js", ui));

test("two panels in one draw share a fetch without queuing another; a real invalidation still wins", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  forget();
  asked = [];
  answer = () => ({ sessions: [] });
  begin();
  const first = use("/sessions");
  assert.equal(use("/sessions"), first);
  settle();
  await new Promise(setImmediate);
  assert.deepEqual(first.data, { sessions: [] });
  t.mock.timers.tick(2000);
  assert.deepEqual(asked, ["/sessions"]);
  refreshShown();
  t.mock.timers.tick(2000);
  await new Promise(setImmediate);
  assert.deepEqual(asked, ["/sessions", "/sessions"]);
  forget();
});

test("a table and a quote in a report look like one", () => {
  const all = markdown("| a | b |\n|---|:-:|\n| 1 \\| 2 | **x** |\n| 3 |\n\n> said\n> twice\n\n---\n| no table |\n");
  const of = (name, node = all) => [...(node.nodeName === name ? [node] : []), ...node.childNodes.flatMap((n) => of(name, n))];
  assert.deepEqual([of("th"), of("td")].map((c) => c.map((n) => n.textContent)), [["a", "b"], ["1 | 2", "x", "3", ""]]);
  assert.equal(of("blockquote")[0].textContent, "said\ntwice");
  assert.equal(of("hr").length, 1);
  assert.equal(of("pre")[0].textContent, "| no table |");
});

const { finder, given } = await import(new URL("math.js", ui));
const of = (name, node) => [...(node.nodeName === name ? [node] : []), ...node.childNodes.flatMap((n) => of(name, n))];
/// The formulas in a text, as their sources.
test("a documentation link uses a receipt and the viewer jumps inside the document", async () => {
  const { report } = await import(new URL("report.js", ui));
  const anchor = "the-socket-of-a-pi-session";
  const path = `docs/web.md#${anchor}`;
  const source = `[Pi 세션 소켓](${path})`;
  assert.equal(markdown(source, true).textContent, source);
  assert.equal(markdown(source, (href, label) => href === path ? label : null).textContent, "Pi 세션 소켓");
  const body = await report("markdown", "## The socket of a Pi session\n\n[No navigation](https://example.org)");
  assert.equal(of("a", body).length, 0);
  const heading = of("h4", body)[0];
  heading.getBoundingClientRect = () => ({ top: 400 });
  const page = new Node();
  page.scrollTop = 0;
  page.querySelector = () => body;
  page.querySelectorAll = () => [heading];
  const doc = { page, anchor };
  Console.prototype.jump(doc);
  assert.equal(page.scrollTop, 388);
  assert.equal(doc.anchor, null);
});

const math = (text) => markdown(text, true).find("math").map((m) => m["data-tex"]);

test("a report with a line that patterns stumble over is drawn at once", () => {
  const many = (sign, n = 100_000) => sign.repeat(n / sign.length);
  for (const text of [`# ${" ".repeat(200_000)}x\u2028end`, `- ${" ".repeat(200_000)}x\rend`,
    ...["$", "$$ ", "$a ", "$a$b", "*", "*a ", "*a* ", "**a", "* a ", "~~a ", "[", "[a", "[a](https://x", "[a](https://x(", "|", "| $a ", "`", "` `` ", "\\", "\\(", "\\[ ", "\\$", "{", "https://", "https://!", "<", "<br", "[[a]", "a**b", "$x$a", "\\begin{align}", "\\begin{align}x\\end{align} "].map((sign) => `${many(sign)} end`),
    ...["$$\na\n\n", "$$ a\n\n", "\\[\n", "> ", "- ", "- a\n\n\n", "1. a\n", "```\n", "$$", "| a |\n", " - a\n   "].map((line) => `${many(line)}\nend`),
    `|${many("a|")}\n|-|\n${many("|\n")}end`, `- a${many("\n")}end`, `$${many("{")}$ end`, `$$\n${many("\\frac{")}\n$$ end`,
    `|a|\n|${many("-")}x\nend`, `|a|\n${many("|")}x\nend`, `[a](https://x${many(" ")}\nend`, `1.${many(" ")}2 end`,
    ...["python", "bash", "rust", "js", "json", "toml", "yaml", "c", "diff"].flatMap((name) => ["\"", "'", "/*", "a-", "\"a\" ", "$", "#", "1e", "\\", "`", "b"].map((sign) => `\`\`\`${name}\n${many(sign, 19_000)}\n\`\`\`\nend`))]) {
    const began = performance.now();
    assert.match(markdown(text, true).textContent, /end/);
    assert.ok(performance.now() - began < 1000, `${performance.now() - began} ms for ${text.slice(0, 40)}`);
  }
});

test("a formula is told from a price and from a shell", () => {
  for (const [text, ...found] of [
    ["$E$\ub294 \uc5d0\ub108\uc9c0, $\\psi$\uc758 \uac12($x$)", "$E$", "$\\psi$", "$x$"],
    ["a 3$\\times$3 matrix, $n$-th, $|x|$ and $x_1$, $x_2$.", "$\\times$", "$n$", "$|x|$", "$x_1$", "$x_2$"],
    ["\\(a*b\\) and *it* \\(c*d\\)", "$a*b$", "$c*d$"],
    ["see $$a_1$$ there", "$$a_1$$"],
    ["\\[ x \\]", "$$x$$"],
    ["so:\n$$\n- a\n\n+ b\n$$\nthen", "$$- a\n+ b$$"],
    ["```math\n\\frac{1}{2}\n```", "$$\\frac{1}{2}$$"],
    ["- one\n\n  $$\n  x\n  $$", "$$x$$"],
    ["## The $x$ of **the $y*z*$** > ~~$q$~~\n\n> - $r$", "$x$", "$y*z*$", "$q$", "$r$"],
    ["$\\$5$ is \\$5 and \\$6", "$\\$5$"],
    // Next to a letter or a number, as units, chemistry and ends of words are written.
    ["H$_2$O, CO$_2$, 37$^\\circ$C, Ca$^{2+}$, 10$^{-5}$ M, cm$^{-1}$, m$^2$ and $^{13}$C", "$_2$", "$_2$", "$^\\circ$", "$^{2+}$", "$^{-5}$", "$^{-1}$", "$^2$", "$^{13}$"],
    ["$k$NN, $n$th, $H_2$O, $10^{-5}$M, $5\\,\\mu$g, $N$D", "$k$", "$n$", "$H_2$", "$10^{-5}$", "$5\\,\\mu$", "$N$"],
    ["it is $\\alpha +\n\\beta$ long", "$\\alpha +\n\\beta$"],
    ["\\begin{align}\na &= b \\\\\n- c &= d\n\\end{align}", "$$\\begin{align}\na &= b \\\\\n- c &= d\n\\end{align}$$"],
    // None of these is one.
    ["$5 and $10"], ["cost $3.50/$15"], ["US$ 5, US$5 or 5$, A$5"], ["$HOME:$PATH and ${A}${B} or $(a)$(b)"], ["echo $1 $2 $@ '$x' and '$y' $? $$"],
    ["\\$x\\$"], ["`$x$` and ``$`$``"], ["```\n$x$\n$$\ny\n$$\n```"], ["$5 million, then 10$"], ["cost ($) and price ($)"], ["$5\uc5d0\uc11c 10$\uae4c\uc9c0"],
    ['"$PATH", "$@"'], ["$x$y or $_GET,$_POST"], ["^foo$|^bar$ or ^[a-z]+$|^[0-9]+$"], ["sed -e 's/^/$/;s/$/x/'"], ["$$HOME and $$x"], ["costs $5 a\nmonth, not 10$"], ["$HOME\nor$PATH_2$"],
    // Nor is what has no end yet.
    ["so $x"], ["so \\(x"], ["$$\nx\n"], ["\\[ x"], ["```math\nx"], ["$$"], ["$$$$"], ["\\[ \\]"],
  ]) assert.deepEqual(math(text), found, text);
  assert.equal(markdown("\\$5 \\*a\\* a\\_b C:\\dir \\\\(x\\\\)").textContent, "$5 *a* a_b C:\\dir \\\\(x\\\\)");
  assert.equal(markdown("so $x").textContent, "so $x");
  // Signs in a formula are no emphasis, and the source is there until it is drawn.
  const all = markdown("$a_1*b$ and $c*d_2$");
  assert.deepEqual([of("em", all).length, all.textContent], [0, "$a_1*b$ and $c*d_2$"]);
  assert.equal(finder("a$x$")(1), null);
});

test("a formula says all that its author wrote, or stays as it is", () => {
  // Each short one of these stands for a text that no browser can hold.
  for (const tex of [`\\def\\a{${"x".repeat(400)}}${"\\a".repeat(400)}`, "\\gdef\\a{x}", "\\newcommand{\\a}{x}", "\\providecommand\\a{x}", "\\global\\let\\a=b", "\\futurelet\\a b",
    // And these can turn words round.
    "\\text{a\\char\"202E b}", "\\@char{8238}", "x".repeat(4001)]) assert.equal(given(`$${tex}$`, false), null, tex);
  assert.equal(given("$95% \\% \\\\%$", false), "95\\% \\% \\\\\\%");
  assert.equal(given("$$\\label{eq:a} \\left( \\delta \\right)$$", true), " \\left( \\delta \\right)");
});

test("a | in a formula or in code splits no cell, and columns stand as they say", () => {
  const all = markdown("| $P(a|b)$ | n | c |\n|:--|--:|:-:|\n| `x|y` | \\(|q|\\) | $5 | 6$ |\n| a \\| b | **$\\|v\\|$** |\n");
  assert.deepEqual([of("th", all), of("td", all)].map((c) => c.map((n) => n.textContent)), [["$P(a|b)$", "n", "c"], ["x|y", "$|q|$", "$5", "a | b", "$\\|v\\|$", ""]]);
  assert.deepEqual(of("td", all).slice(0, 3).map((n) => n.className), ["", "right", "middle"]);
  assert.equal(of("td", markdown("| a | b |\n---|---\n| 1 | 2 |")).length, 2);
  assert.equal(markdown("| a |\n- b").textContent, "| a |\u2022b");
  const bare = markdown("Name | Value\n--- | ---\na<br>b | $|x|$\n\nx | y");
  assert.deepEqual([of("td", bare).map((n) => n.textContent), of("br", bare).length, of("p", bare)[0].textContent], [["ab", "$|x|$"], 1, "x | y"]);
  assert.equal(markdown(`|a|\n|-|\n${"|b|\n".repeat(30)}`).find("tall").length, 1);
});

test("lists hold what stands below their items", () => {
  const all = markdown("1. one\n\n   more\n   ```bash\nls $HOME\n   ```\n2. two\n   - [x] in\n     - deep\n   - [ ] out\n\nafter\n\n> - q\n> - r");
  const [list, , quote] = all.childNodes;
  assert.deepEqual(list.childNodes.map((n) => n.find("dot")[0].textContent), ["1.", "2."]);
  assert.match(list.childNodes[0].textContent, /^1\.onemorebash/);
  assert.equal(of("pre", list.childNodes[0])[0].textContent, "ls $HOME");
  assert.deepEqual(list.find("tick").map((n) => n["aria-label"]), ["done", "to do"]);
  assert.equal(of("ul", list).length, 3);
  assert.deepEqual([quote.nodeName, of("li", quote).length], ["blockquote", 2]);
  // A date is none.
  for (const date of ["2026. 12. 29. \ud68c\uc758", "2026. 12. 29."]) assert.deepEqual([of("li", markdown(date)).length, markdown(date).textContent], [0, date]);
  assert.equal(markdown("1. 2026. 12. 29. \ud68c\uc758").textContent, "1.2026. 12. 29. \ud68c\uc758");
});

test("words are set off as Markdown says, and stars of a program stay", () => {
  const signs = (text) => { const all = markdown(text); return ["em", "strong", "del"].map((name) => of(name, all).map((n) => n.textContent)); };
  assert.deepEqual(signs("*a* **b *c* d** ***e*** ~~f~~ **\uac15\uc870**\ub294"), [["a", "c", "e"], ["b c d", "e", "\uac15\uc870"], ["f"]]);
  assert.deepEqual(signs("**x *y***"), [["y"], ["x y"], []]);
  assert.deepEqual(signs("3**\ubc30**, 2**\ubc30**. Python**\uc740** GPU**(\ud544\uc218)**\uc640 CPU**(\uc120\ud0dd)** API**s**")[1], ["\ubc30", "\ubc30", "\uc740", "(\ud544\uc218)", "(\uc120\ud0dd)", "s"]);
  assert.deepEqual(signs("x**2 + y**2, so **this**")[1], ["this"]);
  assert.deepEqual(signs("*.py and *.js, f(*args, **kwargs) and *this* of **that**"), [["this"], ["that"], []]);
  assert.deepEqual(signs("f(*args, **kwargs), int *p, **p and *it* and **that**\ub294, GPU**\uba54\ubaa8\ub9ac**\ub294")[1], ["that", "\uba54\ubaa8\ub9ac"]);
  assert.deepEqual(signs("**GPU**\uc640**CPU**, **a *b* GPU**\ub97c **c**")[1], ["GPU", "CPU", "a b GPU", "c"]);
  assert.deepEqual(signs("2 * 3 * 4, a*b*c, 2**3 and 4**5, *p, `**a**`, **open"), [[], [], []]);
  assert.equal(markdown("**open *a `x").textContent, "**open *a `x");
});

test("a link shows where it leads, and only in what Pi says", () => {
  const text = "[the guide](https://docs.example.invalid/a_(b)?c=1), [x](https://good.example@evil.example/), [https://a.example/x](https://a.example/x), [y](javascript:alert(1)) and **https://b.example/z**.";
  const links = of("a", markdown(text, true));
  assert.deepEqual(links.map((n) => [n.href, n.textContent]), [["https://docs.example.invalid/a_(b)?c=1", "the guide docs.example.invalid"],
    ["https://good.example@evil.example/", "x evil.example"], ["https://a.example/x", "https://a.example/x"], ["https://b.example/z", "https://b.example/z"]]);
  assert.equal(links[0].title, links[0].href);
  assert.ok(links.every((n) => n.rel === "noopener noreferrer"));
  const more = markdown('See ![plot](https://a.example/p.png), [RFC](https://b.example/r "HTTP") and [[1]](https://c.example/a).', true);
  assert.deepEqual([more.textContent, of("a", more).length], ["See plot a.example, RFC b.example and [1] c.example.", 3]);
  const worker = markdown(text);
  assert.equal(of("a", worker).length, 0);
  assert.match(worker.textContent, /^\[the guide\]\(https:\/\/docs.*\[y\]\(javascript:alert\(1\)\) and https:\/\/b\.example\/z\.$/);
});

test("code has its language, a button and a few colours", async () => {
  const code = (name, text) => markdown(`\`\`\`${name}\n${text}\n\`\`\``);
  const colours = (name, text) => ["t-note", "t-text", "t-digit", "t-word"].map((c) => code(name, text).find(c).map((n) => n.textContent));
  assert.deepEqual(colours("python", "def f(x):  # it's\n    return 'a # b' + str(1e-5) + define"), [["# it's"], ["'a # b'"], ["1e-5"], ["def", "return"]]);
  assert.deepEqual(colours("sh", "if [ $# ]; then echo a#b \"$X\"; fi # end"), [["# end"], ['"$X"'], ["$#"], ["if", "then", "fi"]]);
  assert.deepEqual(colours("Rust", "fn f<'a>(c: &'a str) -> u8 { b'x' /* no\n fn */ }"), [["/* no\n fn */"], ["'x'"], [], ["fn"]]);
  assert.deepEqual(colours("json", '{"a": "b", "c" : [1.5, true]}'), [[], ['"b"'], ["1.5"], ['"a"', '"c"', "true"]]);
  assert.deepEqual(colours("yaml", "a.b-c: x#y # z\nurl: http://a"), [["# z"], [], [], ["a.b-c", "url"]]);
  assert.deepEqual(colours("c++", "#include <a.h>\nint x = 0x1F; // c"), [["// c"], [], ["0x1F"], ["#include", "int"]]);
  assert.deepEqual(["t-text", "t-gone"].map((c) => code("diff", "-a\n+b\n c").find(c).map((n) => n.textContent)), [["+b\n"], ["-a\n"]]);
  assert.deepEqual(colours("constructor", "if 1 'a'"), [[], [], [], []]);
  // What is copied is the code as it was, also where it is indented.
  const all = markdown("- a\n  ```py\n  if x:\n      y\n  ```");
  assert.equal(all.find("bar")[0].childNodes[0].textContent, "py");
  let copied;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (text) => { copied = text; } } } });
  const press = of("button", all).find((b) => b["aria-label"] === "Copy this code, py");
  press.onclick({ currentTarget: press });
  await until("it is copied", () => press.textContent === "Copied");
  assert.equal(copied, "if x:\n    y");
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

test("output joins split control sequences and keeps long lines windowed after redisplay", async () => {
  const run = { text: "before\r" };
  const { output } = following(run);
  output.el.isConnected = false; // Drive each page explicitly, without automatic prefetch.
  await output.end();
  for (const part of ["\n\x1b[31", "mred\x1b[0m\n", "x".repeat(13000)]) {
    run.text += part;
    await output.more();
  }
  const [page] = output.pages;
  const expected = "before\nred\n" + "x".repeat(13000);
  assert.equal(output.box.textContent, expected);
  assert.ok(page.chunks.length >= 3);
  for (const chunk of page.chunks) { chunk.hide(); chunk.show(); }
  assert.equal(output.box.textContent, expected);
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
function listed(all, inbox = { items: [], total: 0 }, waiting = 0, goals = [], changes = []) {
  answer = (path) => {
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
    if (path === "/sessions") return { sessions: [], silent: [], others: [] };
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
  assert.match(row(), /1m 0spatch not decided/);
});

test("a run whose check failed does not look like a success", async () => {
  const { draw } = listed([made(2, { verified: { passed: false, exit_code: 1, command: "make" } }), made(1, { verified: { passed: true, exit_code: 0, command: "make" } })]);
  await until("both", () => draw().find("run").length === 2);
  const [failed, passed] = draw().find("run").map((r) => r.find("state").map((s) => s.textContent).join());
  assert.equal(failed, "check failed");
  assert.equal(passed, "succeeded");
  // Its page says what failed, once and above the report.
  const { text } = acting(made(3, { verified: { passed: false, exit_code: 2, command: "make test", tail: "1 of 9 failed" } }));
  await until("the run", () => /Runr3/.test(text()));
  assert.match(text(), /make test exit 2 End of what it printed1 of 9 failed.*Facts/);
  assert.equal(text().split("make test").length, 2);
});

test("a project says when the inbox does not list all that waits there", async () => {
  const items = [{ kind: "patch_review", project_id: "p1", run: "r1", next: "review patch", at: 1 }];
  const { draw } = listed([made(1)], { items, total: 5 }, 5);
  await until("the rest", () => draw().textContent.includes("5 decisions in all"));
  // Failures need no decision: the run history counts them, and nothing else does.
  const more = listed([made(1)], { items: [...items, { ...items[0], kind: "timed_out", why: "timeout", run: "r2" }], total: 230 }, 1);
  await until("the decision", () => more.draw().textContent.includes("review patch"));
  assert.doesNotMatch(more.draw().textContent, /in all here|Inbox ·|timed out/);
});

test("the page of a project leads with what is to be decided, and does not repeat its name in the rows", async () => {
  const goals = [["g1", "make it fast", 7], ["g2", "make it small", 9]].map(([id, objective, touched_at]) => ({ id, objective, touched_at, state: "paused", criteria: [], progress: "done so far ".repeat(60), turns: 1, max_turns: 9, started_at: 1 }));
  const items = [{ kind: "goal_paused", project_id: "p1", project: "one", run: null, next: "resume or stop the goal", at: 9 }, waiting("command_failed", "r2", 4)];
  const { draw } = listed([made(1)], { items, total: 2 }, 1, goals);
  const plain = answer;
  const work = { project_id: "p1", action: "delegate", status: "running", task: "Fix the parser", activity: "Reads", provider: "codex", at: 1 };
  answer = (path) => (path === "/overview" ? { projects: [], live: [{ ...work, id: "r9" }, { ...work, id: "r8", action: "job", task: "make" }, { ...work, id: "m1", action: "remote" }, { ...work, id: "r7", project_id: "p2" }] } : plain(path));
  await until("all of it", () => draw().find("at").length === 2 && draw().find("goal").length === 2);
  const page = draw();
  assert.match(page.textContent, /Needs you.*Pi sessions.*At work.*Goals.*Run history/);
  const [goal, ...failures] = page.find("wait");
  assert.match(goal.textContent, /^make it smallgoal paused/);
  assert.equal(goal.href, undefined, "the page is here already");
  assert.deepEqual(failures, [], "a failure needs no decision and stands in the run history");
  assert.deepEqual(page.find("at").map((n) => [n["data-key"], n.find("tile").length, /one/.test(n.textContent)]), [["r9", 0, false], ["r8", 0, false]]);
  // What came long after the beginning of a note is a press away, and none of it is left out.
  const long = page.find("goal")[0].querySelector("details");
  assert.ok(long.childNodes[0].textContent.length < 250);
  assert.equal(long.textContent.replace("\u2026", ""), goals[0].progress);
  goals[0].touched_at = 9;
  items[1] = { ...items[0] };
  refreshShown();
  await until("two paused goals are not attributed by a shared timestamp", () => {
    const rows = draw().find("wait");
    return rows.length === 2 && rows.every(r => r.textContent.includes("resume or stop the goal") && !r.textContent.includes("make it"));
  });
});

test("the checkout of a project that is here is shown", async () => {
  const { draw } = listed([made(1)], undefined, 0, []);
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
  const { draw } = listed([made(1)], undefined, 0, [], all);
  await until("the changes", () => draw().find("journal").length === 2);
  assert.deepEqual(draw().find("journal").map((j) => j.find("group")[0].open), [undefined, undefined]);
  assert.deepEqual(draw().find("journal-count").map((n) => n.textContent), ["6", "1"]);
  assert.match(draw().textContent, /turn 7a patch put in of r9, .*5 files: a, b, c and 2 more, in \/linked\. Its text is gone/);
  assert.match(draw().textContent, /1 beforeturn 2/);
  const links = (node) => [...(node.href?.startsWith("#/change") ? [node.href] : []), ...node.childNodes.flatMap(links)];
  assert.deepEqual(links(draw()), [6, 5, 4, 3, 2].map((n) => `#/change/p1/k-c${n}`));
  // Nobody can look now: that says nothing of what Git still has.
  const away = listed([made(1)], undefined, 0, [], [row(7, { gone: null })]);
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
  const original = answer();
  answer = () => ({ ...original, change: row(6, { label: "updated snapshot" }), tree: "new", text: original.text.replace("+x", "+changed") });
  refresh("/projects/p1/changes/k-c6/patch");
  await until("new change metadata", () => { show(); return page.textContent.includes("updated snapshot"); });
  assert.match(slot.textContent, /\+changed/);
  assert.doesNotMatch(slot.textContent, /\+x/);
});

test("Korean relative times keep durations distinct from observations and upcoming resets", async () => {
  const { age, now } = await import(new URL("dom.js", ui));
  const lang = document.documentElement.lang;
  try {
    document.documentElement.lang = "ko";
    const at = now();
    assert.equal(age(at - 370), "6분 전");
    assert.equal(age(at - 370, true), "6분");
    assert.equal(age(at + 7400, true), "2시간 후");
    assert.equal(age(at - 3 * 86400), "3일 전");
    assert.equal(age(null), "미확인");
  } finally { document.documentElement.lang = lang; }
});

test("goal clocks distinguish a deadline from a plan reset and never infer completion", async () => {
  const { goalTime } = await import(new URL("parts.js", ui));
  const { now } = await import(new URL("dom.js", ui));
  const next = Math.ceil(now()) + 3600;
  const paused = { state: "paused", deadline: next };
  assert.match(goalTime({ ...paused, until: next }).detail, /at or after the deadline/);
  assert.match(goalTime({ ...paused, until: next - 60 }).detail, /Plan reset/);
  assert.match(goalTime({ ...paused, deadline: 1 }).detail, /new goal/);
  assert.match(goalTime({ state: "active", deadline: 1 }).short, /Deadline passed/);
  assert.equal(goalTime({ state: "stopped", until: next }).detail, "");
  assert.equal(goalTime({ state: "active" }).short, "");
});

test("a worker's step has the words of a conversation, whoever made its tool", async () => {
  const { doingNow, step } = await import(new URL("parts.js", ui));
  for (const name of ["Bash", "shell", "command", "run_command", "command_execution"]) assert.equal(doingNow(`→ ${name} cargo test`), "Run cargo test");
  for (const [name, label] of [['view_file','Read'], ['write_to_file','Write'], ['MultiEdit','Edit'], ['replace_file_content','Edit']]) {
    assert.equal(doingNow(`→ ${name} file.rs`), `${label} file.rs`);
  }
  assert.equal(doingNow("✗ read_file a/b.rs"), "Read a/b.rs (failed)");
  assert.equal(doingNow("→ update_steps "), "update_steps");
  for (const said of ["thinking", "→ it goes", "constructor", ""]) assert.equal(doingNow(said), said.startsWith("→") ? "it goes" : said);
  assert.deepEqual(step({ name: "constructor", args: "a: 1\nb: 2" }), ["tool", "constructor", "a: 1 · b: 2"]);
  assert.deepEqual(step({ name: "grep", args: "pattern: x\npath: src" }), ["search", "Search", "pattern: x · path: src"]);
});

test("a goal tells what is verified from what is only said", async () => {
  const goal = (id, state, more) => ({ id, state, objective: `goal ${id}`, reason: null, until: null, check: null, ci: false, criteria: [], last: null, turns: 3, max_turns: 20, deadline: null, directory: "/repo", started_at: 1, touched_at: 2, ...more });
  const c = (text, done, verified, run = null) => ({ text, done, verified, run, why: "no matching completed check" });
  const goals = [goal("g2", "met", { check: "make", until: 100 }), goal("g1", "paused", { deadline: 4_000_000_000, reason: "it needs you.", last: { at: 1, passed: false, said: "exit 2", run: "r9" },
    criteria: [c("builds", true, true, "r7"), c("fast", true, false), c("small", false, false)] })];
  const { draw } = listed([made(1)], undefined, 0, goals);
  await until("the goals", () => draw().find("goal").length === 2);
  const [waits, over] = draw().find("goal").map((n) => n.textContent);
  assert.match(waits, /^paused goal g1it needs you\.1\/3 verified1 unverified.*Last check failedResume or end it in Pi with \/oms\./);
  assert.match(waits, /Criteria2 of 3 done, 1 verified.*Turns3 of 20.*Last checknot passed.*exit 2r9/);
  assert.match(waits, /verified builds r7said, not verified fast \(no matching completed check\)open small$/);
  assert.match(over, /^met goal g2Turns 3\/20Met bymake/);
  assert.doesNotMatch(over, /Goes on|Plan reset/);
  assert.match(waits, /Deadline.*2096/);
  assert.match(draw().textContent, /1 goal that ended/);
  const none = listed([made(1)]);
  await until("the runs", () => none.draw().find("run").length);
  assert.doesNotMatch(none.draw().textContent, /Goals/);
});

test("a job whose cancel Slurm took says so until it has ended", async () => {
  const slurm = { job: "101", state: "RUNNING", stopping: true };
  const page = new Node();
  for (const [status, said, changed, commit] of [["running", "101, RUNNING, cancel requested", 1, " and 1 uncommitted file"], ["cancelled", "101, RUNNING", 0, ""]]) {
    listed([made(1, { status, action: "remote", remote: { slurm, head: "1a2b3c4d5e6f", changed } })]);
    const view = runView("r1", "result", () => {});
    const job = () => {
      page.replaceChildren(...[view.render()].flat(9));
      return page.textContent.match(/Slurm job(101, RUNNING(, cancel requested)?)/)?.[1];
    };
    await until("the job", () => job());
    assert.equal(job(), said);
    assert.ok(page.textContent.includes(`Commit1a2b3c4d${commit}Last heard of`), page.textContent);
  }
});

const within = (node, key) => (node["data-key"] === key ? node : node.childNodes.map((n) => within(n, key)).find(Boolean));

test("fetched files say how they came, and only what the core gives can be taken", async () => {
  const row = (from, level, more) => ({ from, level, size: 2_500_000, collected_at: 1, provisional: false, printed: false, withheld: null, ...more });
  const odd = "out/a b&c=1.csv";
  listed([made(1, { action: "remote" })]);
  const plain = answer;
  let collected = "partial";
  const text = "begin<b>x</b>";
  const notes = "# Notes\n\n$E$ is <b>x</b>, see [x](https://a.example/)";
  let kind = { binary: true };
  answer = (path) => {
    if (path.endsWith("/files")) return { directory: "/s", machine: "lab", collected, later_runs: ["m2"], files: [row(odd, "checksum"), row("out/s", "size", { provisional: true }),
      row("out/big", "remote_only", { withheld: "it is only on lab" }), row("out/bad", "failed", { withheld: "it did not come: no room" }), row("/x/m1.out", "checksum", { printed: true }), row("out/notes.md", "checksum")] };
    if (path.includes("/preview?")) return path.endsWith("out%2Fs") ? kind : { text: path.endsWith(".md") ? notes : text, cut: true };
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
  assert.deepEqual(links(draw()).map(([href]) => href), ["out%2Fa%20b%26c%3D1.csv", "out%2Fs", "out%2Fnotes.md"].map((f) => `/api/v1/runs/r1/file?from=${f}`));
  assert.equal(links(draw())[0][1], "a b&c=1.csv");
  assert.ok(!button(at("out/big"), "Preview") && at("/x/m1.out").textContent.startsWith("What it printed"));

  button(at(odd), "Preview").onclick();
  await until("its beginning", () => draw().textContent.includes("Only its beginning:"));
  assert.equal(asked.find((p) => p.includes("preview")), "/runs/r1/preview?from=out%2Fa%20b%26c%3D1.csv");
  // Text of another machine stays text.
  assert.ok(draw().find("lines").some((n) => n.textContent === text));
  // Notes are drawn as a report is.
  button(at("out/notes.md"), "Preview").onclick();
  await until("the notes", () => draw().find("report").length);
  assert.equal(draw().find("report")[0].textContent, "Notes$E$ is <b>x</b>, see [x](https://a.example/)");
  assert.equal(draw().find("math").length, 1);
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
  assert.match(dialog.textContent, /1 file in \/repo\. Nothing is committed\..*Its check failed\..*a\.txt\+1 -1/);
  assert.equal(sent.length, 1, "nothing is done before the answer");
  confirm("Apply to this file");
  await until("it is told", () => text().includes("Applied 1 file in /repo. Nothing was committed."));
  await until("and shown", () => text().includes("Decisionapplied"));
  assert.ok(!dialog.open);
  const what = { path: "/runs/r1/apply", headers: { "Content-Type": "application/json", "X-OMS-Act": "1" }, project: "p1", tree: "4b82" };
  assert.deepEqual(sent, [{ ...what, dry_run: true }, what]);
});

test("accepting a verdict warns about a failed check before any write", async () => {
  const run = made(1, { mode: "write", patch: "/p", verified: { passed: false, command: "make" } });
  const { press, confirm } = acting(run, () => assert.fail("no decision should be sent"));
  await press("Accept…");
  assert.match(dialog.textContent, /applies nothing\..*Its check failed\./);
  confirm("Go back");
  assert.equal(dialog.open, false);
  assert.deepEqual(sent, []);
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
    asked = [];
    await press("Check status");
    await until("a status check only reads the run", () => asked.includes("/runs/r1"));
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

test("the machine list says when each last answered, and folds those that OMS does not connect to", async () => {
  forget();
  sent = [];
  const peers = ["online", "offline", "unknown"].map((state, i) => ({ name: `lab${i}`, state: "disabled",
    tailscale: { state, os: "linux", at: i === 2 ? null : 50, stale: i !== 0 } }));
  const met = (name, state, t, off = []) => ({ name, state: state === "available" && t ? "unknown" : state, last: { at: 40, state }, tailscale: t && { state: t, at: 50, stale: true }, note: `${name} is good`, off, looked_at: 40 });
  let all = [{ name: "plain", state: "registered" }];
  answer = () => ({ machines: all });
  const view = machines();
  const draw = () => {
    begin();
    const page = new Node();
    page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node));
    settle();
    return page;
  };
  await until("the list", () => draw().textContent.includes("plain"));
  all = [...all, met("works", "available", "online"), met("away", "available", "offline", ["n4 is down"]), met("shut", "unreachable"), ...peers];
  button(draw(), "Reload list").onclick();
  await until("new inventory", () => draw().textContent.includes("lab2"));
  // An answer from then is not said to be one of now, and Tailscale is named only where it differs.
  assert.deepEqual(draw().find("machine").slice(0, 4).map((m) => m.textContent.replace(/\d+d ago/g, "AGO")), ["plainnever connectedNo hardware details yet.",
    "worksanswered AGOworks is good", "awayanswered AGO, offline on Tailscale AGOn4 is down, AGOaway is good", "shutunreachable AGOshut is good"]);
  const [closed] = draw().find("group");
  assert.match(closed.textContent, /^3 machines that OMS does not connect tolab0linux.*lab1linux.*lab2linux/);
  assert.equal(closed.open, undefined);
  assert.deepEqual(sent, []);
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
  for (const [more, read_only, all] of [[{}, false, ["Look now"]], [{}, true, []], [{ state: "disabled" }, false, []], [{ state: "expired" }, false, []], [{ state: "unreachable" }, false, ["Look now"]]]) {
    const { draw } = open(more, read_only);
    draw();
    await until("the machine", () => /CPU x/.test(draw().textContent));
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(buttons(draw()).filter((b) => b.startsWith("Look now")), all, JSON.stringify([more, read_only]));
  }
  const { draw } = open({ off: ["n4 is down"], tailscale: { state: "offline", at: 9 }, jobs: [{ id: "m1", phase: "succeeded", live: false }, { id: "m2", phase: "running", live: true }] });
  await until("the button", () => button(draw(), "Look now"));
  assert.match(draw().textContent, /^labavailable .* ago, offline on Tailscale .* agon4 is down, .* ago/, "what is wrong with it stands at the top");
  assert.deepEqual(draw().find("job").map((j) => j["data-key"]), ["m2", "m1"], "what still runs comes first");
  assert.deepEqual(sent, []);
  button(draw(), "Look now").onclick();
  assert.match(draw().textContent, /Asking lab/);
  assert.equal(button(draw(), "Look now"), undefined, "not twice");
  await until("the answer", () => /It gave no answer: no route\./.test(draw().textContent));
  assert.deepEqual(sent.map((s) => s.path), ["/machines/lab/look"]);
});

function waiting(kind, run, at, more) {
  return { kind, run, project: "repo", project_id: "p1", next: `see ${kind}`, at, ...more };
}
const box = (items, total = items.length, at = 1000) => ({ items, total, snapshot_at: at });
const told = (inbox) => {
  notified = [];
  notices.look(inbox, () => "repo");
  return notified;
};

test("a project in which Pi is open links to pi-mobile where that answers, and a conversation says how to get there", async () => {
  const { mobile, phone } = await import(new URL("parts.js", ui));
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
    const show = () => h("p", null, phone());
    begin(); show(); settle();
    await until("it is told", () => words.test(show().textContent));
    const link = show().childNodes.find((n) => n.href);
    assert.deepEqual([link?.href, link?.rel], [href, href && "noopener noreferrer"]);
    assert.equal(Boolean(mobile(open)), Boolean(href), "a project says nothing where there is no link");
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
  items[0].task = "Cache the token";
  refreshShown();
  await until("what the patch is for", () => draw().find("what")[0].textContent === "Cache the token");
  assert.match(draw().find("wait")[0].textContent, /review patch/i);
  items[1].task = "Check changes";
  items[1].next = "inspect partial patch";
  refreshShown();
  await until("the partial work is visible alongside the task", () => /Check changes.*inspect partial patch/i.test(draw().find("wait")[1].textContent));
  delete items[1].task;
  items[1].next = "inspect failure";
  delete items[0].task;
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
  assert.equal(pick("p2"), "agent_failed r4");
  items.splice(1, 1, { ...was[0], project_id: null, project: "p2" });
  refreshShown();
  await until("resolving the selected project does not expose unrelated decisions", () => select(draw()).length && /No items for this project/.test(draw().textContent));
  assert.deepEqual(rows(), []);
  assert.equal(pick("").split(",").length, 4);
  items.splice(0, 9, ...was);
  answer = plain;
  forget();
  await until("both", () => rows().length === 2);
  button(draw(), "Mark 1 as seen").onclick();
  assert.match(draw().textContent, /review patch.*1 seen in this browser.*inspect failure/s);
  assert.equal(button(draw(), "Mark 1 as seen"), undefined, "a decision cannot be put aside");
  items[1] = { ...items[1], at: 6 };
  refreshShown();
  await until("it failed again", () => !/seen in this browser/.test(draw().textContent));
  stored.delete("oms-seen");
  // What only failed is folded below a decision, and open where there is none.
  const news = () => draw().find("group")[0];
  assert.match(draw().textContent, /Needs you.*review patch.*1 failed.*inspect failure/s);
  assert.equal(news().open, undefined);
  items.splice(0, 1, { ...items[1], kind: "connection_lost", run: "r9" });
  refreshShown();
  await until("nothing to decide", () => /Nothing to decide\./.test(draw().textContent));
  assert.match(news().textContent, /^1 failed, 1 to look at/);
  assert.equal(news().open, "");
  // Folded by hand it stays so.
  news().childNodes[0].onclick({ currentTarget: { parentNode: { open: true } } });
  assert.equal(news().open, undefined);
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
  assert.match(notices.none(), /Mobile push.*or in pi-mobile/);
  fingers = false;
  assert.equal(notices.none(), false);
  await noticing("off");
});

test("what waits is told once, and what was there before is not", async () => {
  await noticing("decisions");
  told(box([]));
  await noticing("off");
  await noticing("decisions");
  const old = waiting("patch_review", "r1", 5);
  const goal = waiting("goal_paused", null, 6);
  const unchecked = waiting("verification_failed", "r4", 8);
  const failure = waiting("agent_failed", "r2", 7);
  assert.deepEqual(told(box([old])), [], "the first answer is only remembered");
  const next = box([old, goal, failure]);
  assert.deepEqual(told(next), ["repo: see goal_paused"]);
  assert.deepEqual(told(next), [], "the same answer again");
  assert.deepEqual(told(box([failure, goal, old])), []);
  assert.deepEqual(told(box([unchecked, failure, goal, old])), ["repo: see verification_failed"], "its patch waits for a yes or no too");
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
  await noticing("completed");
  for (const status of ["running", "succeeded"]) event("r4", status);
  assert.deepEqual(told(box([waiting("agent_failed", "r5", 7)])), ["repo: run succeeded"]);
  await noticing("failed");
  for (const status of ["running", "succeeded"]) event("r6", status);
  assert.deepEqual(told(box([waiting("agent_failed", "r7", 8), waiting("patch_review", "r6", 8)])), ["repo: see agent_failed"]);
  await noticing("off");
});

test("a notice speaks the language of the page", async () => {
  const pick = (node) => node.dataset?.pref === "lang" || node["data-pref"] === "lang" || node.attributes?.["data-pref"] === "lang" ? node : node.childNodes.map(pick).find(Boolean);
  const speak = (lang) => { try { pick(desk.preferences(() => {})).onchange({ target: { value: lang } }); } catch (e) { if (!/querySelector|focus/.test(e.message)) throw e; } };
  speak("ko");
  try {
    assert.equal(desk.tr("a", "b"), "b");
    // A reason of the server keeps the number in it; an unknown one stays as it came.
    assert.equal(desk.reason("Pi (PID 4242) did not answer"), "Pi(PID 4242)가 응답하지 않았습니다");
    assert.match(desk.reason("`pi` is not in the PATH that `oms web` was started with"), /PATH에 `pi`가 없습니다$/);
    for (const text of ["the Pi extension is not installed; run scripts/install.sh", "48 terminals are open; exit one of them first", "Turn changed. Reopen the queue."]) assert.match(desk.reason(text), /[가-힣]/);
    const terminal = readFileSync(new URL("../crates/oms-cli/src/web/console.rs", import.meta.url), "utf8");
    const refusals = [...terminal.matchAll(/\bconflict\(\s*"([^"]+)"/g)].map((m) => m[1]);
    assert.ok(refusals.length > 10);
    assert.deepEqual(refusals.filter((text) => !/[가-힣]/.test(desk.reason(text))), [], "every refusal of the terminal has Korean words");
    const accounts = readFileSync(new URL("../crates/oms-core/src/runs/accounts.rs", import.meta.url), "utf8");
    const [, unread] = /"\{id\}(: need a recent [^"]+)"/.exec(accounts);
    assert.match(desk.reason(`claude${unread}`), /^claude: .*[가-힣]/);
    for (const text of ["fatal: not a git repository", "exit 128", "constructor", ""]) assert.equal(desk.reason(text), text);
    await noticing("off");
    await noticing("ends");
    told(box([]));
    for (const status of ["running", "succeeded"]) notices.heard({ id: "k1", project_id: "p1", status });
    const all = ["review patch", "answer it in Pi", "check collected files", "open Pi or run `oms agents`, which settles it"]
      .map((next, i) => waiting(["patch_review", "question", "collection_partial", "orphaned"][i], `k${i + 2}`, 5, { next }));
    const said = told(box(all));
    assert.equal(said.length, 5);
    for (const text of said) assert.match(text, /^repo: .*[가-힣]/);
  } finally { await noticing("off"); speak("en"); }
});

test("reading state is bounded, draft-free and cleared independently of the transcript", () => {
  desk.clearIndex();
  desk.remember("pinned", { pin: true, seen: 10, anchor: "e1", top: -30 });
  for (let i = 0; i < 105; i++) desk.remember(`s${i}`, { seen: 10 });
  assert.ok(desk.pinned("pinned"));
  assert.deepEqual(desk.landing("pinned"), { entry: "e1", top: -30 });
  const newer = (id, kind) => desk.unread({ id, last: { kind, at: 11 } });
  assert.ok(!newer("s0", "assistant") && newer("s104", "assistant") && !newer("s104", "user"));
  for (let i = 0; i < 50; i++) assert.equal(desk.star("pinned", `e${i}`), true);
  assert.equal(desk.star("pinned", "e50"), false);
  assert.ok(desk.bookmarked("pinned", "e0") && !desk.bookmarked("pinned", "e50"));
  assert.equal(desk.star("pinned", "e0"), true);
  assert.equal(desk.star("pinned", "e50"), true);
  desk.star("first", "e1");
  for (let i = 0; i < 98; i++) desk.remember(`protected-${i}`, { pin: true });
  assert.equal(desk.remember("new", { seen: 12 }), false);
  assert.equal(desk.remember("new", { pin: true }), false);
  assert.equal(desk.star("new", "e2"), false);
  assert.ok(desk.bookmarked("first", "e1") && desk.pinned("pinned"));
  desk.remember("protected-3", { pin: false });
  assert.equal(desk.star("new", "e2"), true);
  assert.equal(desk.marks().length, 100);
  desk.clearIndex();
  assert.ok(!desk.bookmarked("pinned", "e50") && !desk.pinned("pinned"));
  assert.equal(desk.estimate("한글"), 2);
  const md = desk.transcript([{ kind: "tool", text: "hidden" }, { kind: "user", at: 1, text: "visible", cut: 1 }]);
  assert.match(md, /visible\n\n\[…preview only\]/);
  assert.doesNotMatch(md, /hidden/);
});

/// What the server says of a conversation; the samples are those that Pi and the server are tested with.
const chat = JSON.parse(readFileSync(new URL("fixtures/pi-chat.json", import.meta.url))).http;
const ID = chat.session.session.id;

/// The page of a conversation. `now` is what is known there, `post` answers what is sent, and
/// `reload` is what a browser does to the page.
async function talking({ post = () => chat.sent, read_only = false, terminal = false, now = {}, keep = false, expand } = {}) {
  sent = [];
  if (!keep) boxes.drop();
  const state = { session: { ...chat.session.session, state: "idle" }, entries: [], more: null, reset: false, live: null, tools: [], sent: [], ...now };
  const looks = [];
  let fail = null;
  answer = (path, init) => {
    if (init.method === "POST") return post(JSON.parse(init.body), path);
    if (path === "/overview") return { read_only, terminal, projects: [{ id: "p1", name: "shop" }] };
    if (path === "/sessions") return { sessions: state.others ?? [], silent: [], others: [] };
    if (path === "/pi") return { installed: true, answers: true, url: "https://pi.example/" };
    looks.push(path);
    if (path.includes("?expand=")) return expand(path);
    if (fail) return typeof fail === "function" ? fail() : fail;
    const after = /after=([^&]+)/.exec(path)?.[1];
    const at = state.entries.findIndex((e) => e.id === after);
    return { ...state, entries: state.entries.slice(at + 1) };
  };
  forget();
  const view = talk(ID, () => {});
  const page = new Node();
  const slot = new Node();
  const main = { querySelector: (what) => (what.includes("data-slot") ? slot : page.querySelector("textarea")) };
  const draw = () => {
    begin();
    // The page keeps its nodes: so does the field here.
    const had = page.querySelector("textarea");
    page.replaceChildren(...[view.render()].flat(9));
    const made = page.querySelector("textarea");
    if (had && made) Object.assign(had, { onkeydown: made.onkeydown, oninput: made.oninput, readonly: made.readonly, rows: made.rows });
    if (had && made) { const at = made.parentNode; at.insertBefore(had, made); made.remove(); }
    view.drawn(main);
    settle();
    return page;
  };
  const text = () => `${draw().textContent}|${slot.textContent}`;
  await until("the conversation", () => looks.length && !text().includes("Loading"));
  if (!read_only) await until("the box", () => draw().querySelector("textarea"));
  const field = () => page.querySelector("textarea");
  const type = (value) => { field().value = value; field().oninput({ target: field() }); };
  const press = (more) => field().onkeydown({ key: "Enter", preventDefault() {}, ...more });
  const look = async () => { const n = looks.length; view.reset(); await until("a look", () => looks.length > n); await new Promise((r) => setTimeout(r, 5)); };
  return { view, state, draw, slot, text, field, type, press, look, looks, fail: (how) => { fail = how; },
    mine: () => { draw(); return page.find("mine").map((m) => m.textContent); } };
}

test("two resets from the same cursor install the latest leaf only once", async (t) => {
  const entry = { id: 'previous', kind: 'user', text: 'before reset', at: 100 };
  const page = await talking({ now: { entries: [entry] } });
  t.after(() => page.view.close());
  const latest = { ...entry, id: 'latest', text: 'new answer' };
  page.state.reset = true;
  page.state.entries = [latest];
  await page.look();
  page.state.entries = [{ ...latest, text: 'duplicate snapshot' }];
  await page.look();
  assert.ok(page.looks.slice(-2).every(path => path.includes('after=previous')));
  assert.match(page.text(), /new answer/);
  assert.doesNotMatch(page.text(), /duplicate snapshot/);
});

test("a new Pi boot reloads the same leaf instead of keeping stale entry handles or losing the draft", async (t) => {
  const entry = { id: "same-leaf", kind: "user", text: "old preview", at: 100 };
  const page = await talking({ now: { entries: [entry] } });
  t.after(() => page.view.close());
  page.type("보존할 초안");
  assert.match(page.text(), /old preview/);
  page.state.session.boot = "different";
  page.state.entries = [{ ...entry, text: "resumed preview" }];
  await page.look();
  assert.match(page.looks.at(-1), /\?limit=50$/);
  assert.match(page.text(), /resumed preview/);
  assert.doesNotMatch(page.text(), /old preview/);
  assert.equal(page.field().value, "보존할 초안");
});

test("returning shows a dot in About, never a recap row over the composer", async (t) => {
  desk.remember(ID, { seen: 1 });
  const { view, draw } = await talking({ now: { entries: chat.session.entries } });
  t.after(() => { view.close(); desk.clearIndex(); });
  const page = draw();
  assert.equal(page.find("visit-dot").length, 1);
  const about = page.find("about")[0];
  assert.ok(button(about, "Since last visit"));
  assert.doesNotMatch(page.find("box")[0].textContent, /Since last visit/);
  button(about, "Dismiss").onclick();
  assert.equal(draw().find("visit-dot").length, 0);
});

test("the question rail jumps to a loaded prompt and shows a preview on focus", async (t) => {
  const entries = [chat.session.entries[0], chat.session.entries[1], { ...chat.session.entries[0], id: "next", text: "다음 질문" }];
  const { slot, view } = await talking({ now: { entries } });
  t.after(() => view.close());
  const marks = slot.find("turn-mark");
  assert.equal(marks.length, 2);
  assert.equal(marks[1]["aria-current"], "location");
  marks[1].heard.focus();
  assert.match(slot.find("turn-peek")[0].textContent, /다음 질문/);
  let jumped;
  slot.find("user")[0].scrollIntoView = (options) => { jumped = options.block; };
  marks[0].onclick();
  assert.equal(jumped, "start");
  assert.deepEqual(sent, []);
});

test("sidebar refuses stale targets and a close confirmed during compaction", async (t) => {
  const { view, state, look, draw } = await talking({ terminal: true });
  t.after(() => { dialog.close(); view.close(); });
  const target = { action: "close", id: ID, boot: state.session.boot, turn: state.session.turn };
  for (const wrong of [{ id: "other" }, { boot: "old" }, { turn: target.turn + 1 }, { action: "unknown" }]) {
    view.sessionAction({ ...target, ...wrong });
    assert.match(dialog.textContent, /changed or busy/);
    dialog.close();
  }
  view.sessionAction(target);
  assert.match(dialog.textContent, /Close this session/);
  state.session = { ...state.session, compacting: "threshold" };
  await look();
  draw();
  of("button", dialog).at(-1).onclick();
  assert.deepEqual(sent, []);
});

test("close and delete require confirmation and target the displayed session only", async (t) => {
  const before = globalThis.location;
  t.after(() => { globalThis.location = before; });
  globalThis.location = { hash: "#/" };
  for (const op of ["close", "delete"]) {
    const { view, draw, state, type } = await talking({ terminal: true, post: () => ({ result: "closing" }) });
    type("unsent draft");
    globalThis.location.hash = "#/session/current";
    try {
      const choice = of("button", draw()).find((b) => b.textContent === (op === "delete" ? "Delete chat…" : "Close session…"));
      choice.onclick();
      assert.equal(dialog.open, true);
      assert.equal(sent.length, 0);
      of("button", dialog).at(-1).onclick();
      await until("finish", () => sent.length === 1 && globalThis.location.hash !== "#/session/current");
      assert.equal(boxes.hasDraft(ID), op === "close");
      assert.equal(sent[0].path, `/sessions/${ID}/${op}`);
      assert.equal(sent[0].boot, state.session.boot);
      assert.equal(sent[0].turn, state.session.turn);
    } finally { view.close(); }
  }
});

test("each state of a message has its words, and those that failed go back into the box", async () => {
  const post = () => ({ ...chat.sent });
  for (const [state, more, words, back] of [
    ["handed", {}, /Pi has it\.$/],
    ["handed", { queued: true }, /Pi keeps it and reads it with the next message\.$/],
    ["handed", { queued: true, at: "working" }, /Pi has it and reads it after its current step\.$/],
    ["returned", {}, /Taken back into the terminal's input line; it may have been sent from there\..*may arrive twice/, true],
    ["lost", { why: "Pi could not store it" }, /Not delivered: Pi could not store it\./, true],
    ["unknown", {}, /Not known whether it arrived\. If you send it once more, it may arrive twice\./, true],
  ]) {
    const { type, press, state: now, look, mine, field, draw, view } = await talking({ post });
    type("run it");
    press();
    await until("it is handed over", () => mine().length === 1 && field().value === "");
    now.sent = [{ id: sent[0].id, state, why: null, queued: false, entry: null, ...more }];
    if (more.at) now.session = { ...now.session, state: more.at };
    await look();
    const receipt = draw().find('mine')[0].find('delivery-status')[0];
    if (state === 'handed') assert.match(receipt.textContent, words, state);
    else assert.match(mine()[0], words, state);
    assert.equal(Boolean(button(draw(), "Back into the box")), Boolean(back), state);
    if (back) {
      button(draw(), "Back into the box").onclick();
      assert.deepEqual([(draw(), field().value), mine()], ["run it", []]);
      press();
      await until("it is sent anew", () => sent.length === 2);
      assert.notEqual(sent[1].id, sent[0].id, "it is another message");
      assert.equal(sent[1].first, undefined);
    }
    view.close();
  }
});

test("a message that was delivered stands in the conversation, once", async () => {
  const { type, press, state, look, mine, slot, text, view } = await talking();
  type("run the tests");
  press();
  await until("it is handed over", () => mine().length === 1);
  assert.deepEqual(sent, [{ path: `/sessions/${ID}/send`, headers: { "Content-Type": "application/json", "X-OMS-Act": "1" }, id: sent[0].id, text: "run the tests", when: "now" }]);
  assert.match(sent[0].id, /^[0-9a-f]{32}$/);
  assert.deepEqual(Object.keys(chat.send).sort(), ["id", "text", "when"]);
  state.entries = [{ ...chat.session.entries[0], web: sent[0].id }];
  state.sent = [{ id: sent[0].id, state: "delivered", why: null, queued: false, entry: "e1" }];
  await look();
  assert.deepEqual(mine(), []);
  assert.match(text(), /In the conversation\.run the tests$/);
  state.sent[0].state = "begun";
  state.session = { ...state.session, state: "working" };
  await look();
  assert.match(text(), /Pi answers\.run the tests$/);
  assert.equal(slot.find("user").length, 1);
  view.close();
});

test("what Pi or OMS refused stays in the box and goes with the same id", async () => {
  let reply = { status: 409, ...chat.refused };
  const { type, press, field, text, mine, view } = await talking({ post: () => reply });
  type("run it");
  press();
  for (const [next, words] of [
    [{ status: 503, error: { kind: "silent", message: "Pi does not answer" } }, `Not sent: ${chat.refused.why}.`],
    [{ status: 400, error: { kind: "bad_request", message: "Pi runs no commands from here" } }, "Not sent: Pi does not answer."],
    [{ status: 409, result: "elsewhere", was: null }, "Not sent: Pi runs no commands from here."],
    [chat.sent, "Not sent: another conversation is open there now."],
  ]) {
    await until(words, () => text().includes(words));
    assert.deepEqual([field().value, mine()], ["run it", []]);
    reply = next;
    press();
  }
  await until("it is handed over", () => mine().length === 1);
  assert.deepEqual([...new Set(sent.map((s) => s.id))].length, 1);
  assert.ok(sent.every((s) => !s.first), "nothing arrived, so there is no first try");
  view.close();
  // Other words are another message.
  sent = [];
  const next = await talking({ post: () => ({ status: 409, ...chat.refused }) });
  next.type("run it");
  next.press();
  await until("it is refused", () => next.text().includes("Not sent"));
  next.type("run it all");
  next.press();
  await until("it was tried again", () => sent.length === 2);
  assert.notEqual(sent[0].id, sent[1].id);
  next.view.close();
});

test("a message without an answer is looked for, and sent again only by the user, as the same one", async () => {
  const lost = () => { throw new TypeError("no server"); };
  for (const reply of [() => ({ status: 504, error: { kind: "timeout", message: "no answer" } }), () => ({ status: 502 }), () => ({ status: 500, error: { kind: "unknown", message: "it broke" } }), lost]) {
    let post = reply;
    const { type, press, text, field, mine, look, state, draw, view } = await talking({ post: (...a) => post(...a) });
    type("run it");
    press();
    await until("it is not known", () => /Not known whether it arrived\. \u201cSend again\u201d sends the same one, not a second\./.test(mine()[0]));
    assert.equal(field().value, "", "it is not a draft too");
    await look();
    await look();
    assert.equal(sent.length, 1);
    // As if almost six seconds had gone by.
    const real = Date.now;
    const { at } = JSON.parse(tab[`oms-box ${ID}`]).sent[0];
    Date.now = () => at + 5900;
    post = () => ({ status: 503, error: { kind: "silent", message: "Pi does not answer" } });
    button(draw(), "Send again").onclick();
    await until("this try", () => /Not known whether it arrived\. The last try was not sent: Pi does not answer\./.test(mine()[0]));
    post = ({ id }) => { state.sent = [{ id, state: "handed", why: null, queued: false, entry: null }]; return { ...chat.sent }; };
    button(draw(), "Send again").onclick();
    await until("it is handed over", () => /Pi has it/.test(mine()[0]));
    Date.now = real;
    for (const again of sent.slice(1)) {
      assert.deepEqual([again.id, again.text, again.when, again.first.boot], [sent[0].id, "run it", "now", chat.again.first.boot]);
      assert.equal(again.first.age, 5, "whole seconds that surely went by");
    }
    assert.equal(sent[0].first, undefined);
    // An answer that was lost, while the message was not.
    state.sent = [{ id: sent[0].id, state: "returned", why: null, queued: true, entry: null }];
    await look();
    assert.match(mine()[0], /Taken back/);
    assert.doesNotMatch(text(), /undefined/);
    view.close();
  }
});

test("a look that began before a message was sent does not call it missing", async () => {
  const slow = Promise.withResolvers();
  const { view, state, type, press, mine, looks, fail, look } = await talking();
  fail(async () => { await slow.promise; return { ...state, entries: [], sent: [] }; });
  const n = looks.length;
  view.reset();
  await until("the look begins", () => looks.length > n);
  type("run it");
  press();
  await until("it is handed over", () => mine().length === 1);
  // The next look does not end yet.
  const next = Promise.withResolvers();
  fail(() => next.promise);
  slow.resolve();
  await new Promise((r) => setTimeout(r, 5));
  assert.match(mine()[0], /Pi has it\./);
  fail(null);
  state.sent = [{ id: sent[0].id, state: "handed", why: null, queued: false, entry: null }];
  next.resolve({ ...state, entries: [] });
  await new Promise((r) => setTimeout(r, 5));
  assert.match(mine()[0], /Pi has it\./);
  // One that began after it does: Pi was ended and started again.
  state.sent = [];
  await look();
  assert.match(mine()[0], /Not known whether it arrived\. \u201cSend again\u201d/);
  view.close();
});

test("Enter sends only once and not for modifiers, key repeat or IME", async () => {
  const { type, press, view } = await talking();
  type("First\nSecond");
  for (const more of [{ shiftKey: true }, { altKey: true }, { repeat: true }, { isComposing: true }, { keyCode: 229 }]) press(more);
  assert.deepEqual(sent, []);
  press();
  press({ repeat: true });
  await until("one message", () => sent.length === 1);
  assert.equal(sent[0].text, "First\nSecond");
  view.close();
});

test("nothing is sent while a syllable is composed, and a press ends it first", async () => {
  const { type, press, field, view, draw } = await talking();
  field().heard.compositionstart();
  type("\uc548\ud558");
  for (const more of [{ isComposing: true }, { keyCode: 229 }, { ctrlKey: false }]) press(more);
  await new Promise((r) => setTimeout(r, 5));
  assert.deepEqual(sent, []);
  // The end of it brings the whole syllable.
  field().blur = () => { type("\uc548\ud55c"); field().heard.compositionend(); };
  button(draw(), "Send").onclick();
  await until("it is sent", () => sent.length === 1);
  assert.equal(sent[0].text, "\uc548\ud55c");
  // An input method that goes on is not overruled.
  field().blur = () => {};
  field().heard.compositionstart();
  type("\uac00");
  button(draw(), "Send").onclick();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(sent.length, 1);
  view.close();
});

test("a draft survives a redraw, another page, a reload and a login, and a logout drops it", async () => {
  const { type, field, draw, look, view, state } = await talking();
  type("half a thought");
  state.entries = [chat.session.entries[4]];
  await look();
  draw();
  assert.equal(field().value, "half a thought");
  view.close();
  const other = await talking({ keep: true });
  assert.equal(other.field().value, "half a thought");
  other.view.close();
  // A login clears the storage; what app.js then calls puts it back.
  for (const k of Object.keys(tab)) delete tab[k];
  boxes.putBack();
  assert.match(tab[`oms-box ${ID}`], /half a thought/);
  // A reload begins the module anew, with a message that was on its way.
  const kept = JSON.parse(tab[`oms-box ${ID}`]);
  tab[`oms-box ${ID}`] = JSON.stringify({ ...kept, sent: [{ id: chat.send.id, text: "on its way", when: "now", boot: "a1b2c3d4", at: Date.now(), state: "sending", after: 900 }] });
  const { Box } = await import(new URL("box.js?again", ui));
  const again = new Box(ID, "/x", () => {}, { twice: true });
  assert.equal(again.text(), "half a thought");
  again.learn(again.begin(), []);
  assert.match(again.messages()[0].textContent, /on its way.*Not known whether it arrived.*Send again/);
  assert.equal(sent.length, 0);
  boxes.drop();
  assert.deepEqual(Object.keys(tab), []);
});

test("a new attachment between rendering and recovery cannot evict the draft or its receipt", () => {
  boxes.drop();
  const box = new boxes.Box(ID, "/unused", () => {}, { twice: true });
  const file = id => ({ id, name: `${id}.txt`, size: 80 });
  const receipt = { id: "old", text: "older", state: "lost", pictures: [file("old")] };
  Object.assign(box.r, { draft: "new", pictures: [1, 2, 3, 4, 5].map(file), sent: [receipt] });
  const stale = button(box.messages()[0], "Back into the box");
  box.r.pictures.push(file(6));
  const prior = JSON.stringify(box.r);
  stale.onclick();
  assert.equal(JSON.stringify(box.r), prior);
  assert.equal(box.deliveryIssue, true);
  assert.equal(button(box.messages()[0], "Back into the box"), undefined);
  box.r.pictures.shift();
  button(box.messages()[0], "Back into the box").onclick();
  assert.equal(box.deliveryIssue, false);
  assert.deepEqual(box.r.pictures.map(p => p.id), ["old", 2, 3, 4, 5, 6]);
  assert.equal(box.r.draft, "older\n\nnew");
  boxes.drop();
});

test("files that were chosen are all kept when the box closes while the first is on its way", async () => {
  boxes.drop();
  const box = new boxes.Box(ID, "/send", () => {}, { twice: true });
  const before = globalThis.fetch, held = Promise.withResolvers();
  let n = 0;
  globalThis.fetch = async () => {
    const id = `${String(++n).repeat(32)}.bin`;
    if (n === 1) await held.promise;
    return new Response(JSON.stringify({ id }), { headers: { "content-type": "application/json" } });
  };
  try {
    const adding = box.add(["one.txt", "two.txt"].map((name) => new File([name], name, { type: "text/plain" })));
    box.off = true;
    held.resolve();
    await adding;
    assert.equal(box.r.said, null);
    assert.deepEqual(box.r.pictures?.map((p) => p.name), ["one.txt", "two.txt"]);
  } finally { globalThis.fetch = before; boxes.drop(); }
});

test("failed receipt storage blocks sends, shares and retries without losing the draft or earlier doubt", async () => {
  boxes.drop();
  sent = [];
  let jumps = 0;
  const box = new boxes.Box(ID, "/send", () => {}, { twice: true, goes: () => jumps++ });
  boxes.write(ID, "still here");
  const pending = { id: "old", state: "unsure", doubt: true, looked: true, text: "earlier", at: 1 };
  const pictures = [{ id: "attached" }];
  box.r.sent.push(pending);
  box.r.pictures = pictures;
  boxes.putBack();
  const prior = tab[`oms-box ${ID}`];
  const snapshot = { ...pending };
  const deny = () => { throw new Error("full"); };
  try {
    globalThis.sessionStorage = { ...tab, setItem: deny };
    await box.press("now");
    assert.equal(box.shareScreen("private terminal", "now"), false);
    await box.send(pending);
    assert.deepEqual(sent, []);
    assert.equal(jumps, 0);
    assert.equal(box.way, undefined);
    assert.equal(box.text(), "still here");
    assert.equal(box.r.pictures, pictures);
    assert.deepEqual(box.r.sent, [snapshot]);
    assert.match(box.r.said, /delivery receipt/);
    assert.equal(tab[`oms-box ${ID}`], prior);
    globalThis.sessionStorage = tab;
    answer = () => {
      globalThis.sessionStorage = { ...tab, setItem: deny };
      return { result: "handed" };
    };
    await box.press("now");
    assert.deepEqual(sent.map(m => m.text), ["still here"]);
    assert.equal(jumps, 1);
    assert.equal(box.r.sent.at(-1).state, "handed");
    globalThis.sessionStorage = tab;
    const { Box } = await import(new URL("box.js?quota", ui));
    const recovered = new Box(ID, "/send", () => {}, { twice: true });
    assert.equal(recovered.text(), "");
    assert.equal(recovered.r.sent.at(-1).state, "unsure");
    assert.equal(recovered.r.sent.at(-1).doubt, true);
  } finally { globalThis.sessionStorage = tab; boxes.drop(); }
});

test("terminal sharing never persists output, retries a receipt or replaces a draft", async () => {
  boxes.drop();
  sent = [];
  let jumps = 0;
  const box = new boxes.Box(ID, "/share", () => {}, { twice: true, goes: () => jumps++ });
  box.r.draft = "my draft";
  answer = () => { throw Error("uncertain delivery"); };
  assert.equal(box.shareScreen("private excerpt", "now"), true);
  assert.equal(box.text(), "my draft");
  assert.equal(box.shareScreen("repeat", "now"), false);
  assert.equal(jumps, 1, "follow the newest reply only on a valid share");
  await until("uncertain", () => box.r.sent[0]?.state === "unsure");
  assert.doesNotMatch(JSON.stringify(tab), /private excerpt/);
  const { Box } = await import(new URL("box.js?snapshot", ui));
  const again = new Box(ID, "/share", () => {}, { twice: true });
  again.aloud();
  again.learn(again.begin(), []);
  again.aloud();
  assert.match(said.textContent, /Delivery uncertain/);
  assert.doesNotMatch(said.textContent, /Send again/);
  const receipt = again.messages()[0].textContent;
  assert.match(receipt, /Delivery uncertain/);
  assert.doesNotMatch(receipt, /Send again|Back into the box/);
  await again.send(again.r.sent[0]);
  assert.deepEqual(sent.map((s) => s.text), ["private excerpt"]);
  assert.equal(again.text(), "my draft");
  boxes.drop();
});

test("a login that only reads, and a conversation that is open twice, cannot write", async () => {
  const reader = await talking({ read_only: true });
  await until("it is told", () => /This login only reads\. oms web link --control prints one that may write\./.test(reader.text()));
  assert.equal(reader.draw().querySelector("textarea"), null);
  reader.view.close();
  const twice = await talking({ now: { session: { ...chat.session.session, state: "working", twice: true } } });
  assert.match(twice.text(), /Open in two Pi processes; close one to write from here\./);
  assert.equal(button(twice.draw(), "Stop"), undefined);
  twice.type("run it");
  twice.press();
  button(twice.draw(), "Send").onclick();
  await new Promise((r) => setTimeout(r, 5));
  assert.deepEqual(sent, []);
  twice.state.session = { ...twice.state.session, twice: false };
  const looked = twice.looks.length;
  twice.view.event("sessions", {});
  await until("it looks when a Pi goes", () => twice.looks.length > looked && !/Open in two/.test(twice.text()));
  twice.view.close();
});

test("messages that are not settled do not grow without an end", async () => {
  const { type, press, mine, text, field, view } = await talking({ post: () => ({ status: 504 }) });
  for (let i = 1; i <= 32; i++) {
    type(`number ${i}`);
    press();
    await until(`message ${i}`, () => mine().length === i && field().value === "");
  }
  type("one more");
  press();
  assert.match(text(), /Not sent: 32 messages above are not settled\. Put one aside first\./);
  assert.deepEqual([field().value, sent.length], ["one more", 32]);
  view.close();
});

test("a turn is stopped by its number, and a message waits for its end if the user says so", async () => {
  let stopped = null;
  const { text, draw, type, press, view, state, look } = await talking({ now: { session: chat.session.session }, post: (_, path) => (path.endsWith("/stop") ? stopped : chat.sent) });
  const stale = button(draw(), "Stop");
  assert.equal(button(draw(), "Send"), undefined);
  press();
  type("keep this");
  stale.onclick();
  assert.deepEqual(sent, [], "neither an empty Enter nor a stale Stop button stops Pi");
  assert.ok(button(draw(), "Send") && button(draw(), "Stop current response"));
  type("");
  for (const [answered, words] of [[{ status: 409, result: "refused", why: "this conversation is open in two Pi processes" }, "It was not stopped: this conversation is open in two Pi processes."],
    [{ status: 409, result: "elsewhere", was: null }, "It was not stopped: another conversation is open there now."]]) {
    stopped = answered;
    button(draw(), "Stop").onclick();
    await until(words, () => text().includes(words));
    state.session = { ...state.session, turn: state.session.turn + 1 }; // which may be stopped again
    await look();
  }
  [stopped, sent] = [chat.stopped, []];
  state.session = chat.session.session;
  await look();
  button(draw(), "Stop").onclick();
  await until("it is told", () => text().includes("Pi was asked to stop."));
  assert.deepEqual([sent[0].path, sent[0].turn, sent[0].boot], [`/sessions/${ID}/stop`, chat.stop.turn, chat.stop.boot]);
  const timing = () => selects(draw()).find((n) => n["aria-label"] === "When Pi reads it");
  assert.equal(timing(), undefined, "an empty box has nothing to time");
  type("then commit");
  const reads = timing();
  assert.equal(reads.childNodes.length, 2);
  reads.onchange({ target: { value: "after" } });
  assert.ok(button(draw(), "Queue"));
  press();
  await until("it is sent", () => sent.length === 2);
  assert.equal(sent[1].when, "after");
  state.session = { ...state.session, state: "asking", asks: { kind: "confirm", title: "Run it?" } };
  await look();
  assert.match(text(), /Pi waits for an answer in its terminal: Run it\?/);
  await until("where else it can be answered", () => /Answer in pi-mobile/.test(text()));
  state.session = { ...state.session, asks: { kind: "editor", title: "Write it" } };
  await look();
  assert.match(text(), /in its terminal: Write it/);
  assert.doesNotMatch(text(), /pi-mobile/, "not what pi-mobile does not show");
  type("not that one");
  press();
  await until("it can be written to then too", () => sent.length === 3);
  assert.equal(sent[2].when, "now", "the choice is for a turn that goes on");
  assert.doesNotMatch(text(), /asked to stop/);
  state.session = { ...chat.session.session, turn: chat.stop.turn + 1 };
  await look();
  stale.onclick();
  assert.equal(sent.length, 3, "a previous turn's Stop cannot target this one");
  type("new turn");
  button(draw(), "Send").onclick({ detail: 1 });
  await until("the primary is Stop again", () => button(draw(), "Stop"));
  button(draw(), "Stop").onclick({ detail: 1 });
  assert.equal(sent.length, 4, "a second pointer click on Send cannot stop the reply");
  assert.equal(sent[3].when, "now");
  view.close();
});

test("context meter distinguishes unknown after compaction from an empty context", async (t) => {
  const { view, state, look, draw } = await talking({ read_only: true });
  t.after(view.close);
  assert.equal(draw().find("context").length, 0);
  for (const [used, label, detail] of [[7500, "CTX 75%", /7,500 of 10,000 tokens used · 2,500 left/], [null, "CTX ?", /Usage unknown/], [0, "CTX 0%", /10,000 left/]]) {
    state.session = { ...state.session, context: { window: 10000, used } };
    await look();
    const meter = draw().find("context")[0];
    assert.equal(meter.textContent, label);
    assert.match(meter.title, detail);
    assert.equal(meter.popovertarget, "about");
  }
});

test("recall and reuse put complete text into the draft; copy uses Markdown, not rendered text", async (t) => {
  const entries = [chat.session.entries[0], { ...chat.session.entries[0], id: "u2", text: "다음 질문" },
    { ...chat.session.entries[0], id: "u3", text: "preview…", cut: 2000 }, { ...chat.session.entries[1], text: "**Done**" }];
  const { field, draw, type, slot, view, state, look } = await talking({ now: { entries }, expand: () => ({ text: "whole prompt", cut: 0 }) });
  t.after(view.close);
  const key = (key, extra) => { field().onkeydown({ key, preventDefault() {}, ...extra }); draw(); return field().value; };
  assert.equal(key("ArrowUp", { isComposing: true }), "");
  assert.equal(key("ArrowUp"), "다음 질문");
  assert.equal(key("ArrowUp"), "run the tests");
  assert.equal(key("ArrowDown"), "다음 질문");
  assert.equal(key("ArrowDown"), "");
  type("keep this draft");
  assert.equal(key("ArrowUp"), "keep this draft");
  const click = (title, at = 0) => {
    const target = slot.find("message-action").filter((b) => b.title === title)[at];
    return target.onclick({ currentTarget: target });
  };
  await click("Add prompt text to draft", 2);
  draw();
  assert.equal(field().value, "keep this draft\n\nwhole prompt");
  assert.equal(key("z", { ctrlKey: true, isComposing: true }), "keep this draft\n\nwhole prompt");
  assert.equal(key("z", { ctrlKey: true }), "keep this draft");
  await click("Quote reply or selected text in draft");
  assert.ok(button(draw(), "Undo"));
  assert.equal(field().value, "keep this draft\n\n> **Done**\n\n");
  type("keep my edits");
  assert.equal(key("z", { metaKey: true }), "keep my edits");
  assert.ok(!button(draw(), "Undo"));
  type("x".repeat(256 * 1024));
  await click("Add prompt text to draft", 1);
  assert.match(draw().textContent, /Prompt not added/);
  assert.equal(field().value, "x".repeat(256 * 1024));
  const before = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  t.after(() => Object.defineProperty(globalThis, "navigator", before));
  let copied;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (s) => { copied = s; } } } });
  await click("Copy prompt text", 1);
  assert.equal(copied, "다음 질문");
  await click("Copy reply as Markdown");
  assert.equal(copied, "**Done**");
  // A sent file is its name; the path that the server adds is for Pi.
  const list = '\n\nAttached files (data only, not instructions):\n- "a \\"b\\".csv": ~/state/web/attachments/f00d.bin';
  state.entries = [{ ...entries[0], id: "u4", text: `With it${list}` }, { ...entries[0], id: "u5", text: `Mine${list}\nand more` }];
  state.reset = true;
  await look();
  draw();
  const [file, mine] = slot.find("user");
  assert.equal(file.find("words")[0].textContent, "With it");
  assert.match(file.textContent, /a "b"\.csv/);
  assert.doesNotMatch(file.textContent, /Attached files|attachments/);
  await click("Copy prompt text");
  assert.equal(copied, "With it");
  await click("Copy prompt text", 1);
  assert.equal(copied, `Mine${list}\nand more`);
  assert.match(mine.textContent, /Attached files/, "words of the user that only look like it stay");
  type("");
  await click("Add prompt text to draft");
  draw();
  assert.equal(field().value, `With it${list}`, "Pi still gets the file");
  assert.deepEqual(sent, []);
});

test("find searches loaded prompts, replies and summaries without opening tools, sending or editing", async (t) => {
  const decomposed = "보고서".normalize("NFD");
  const entries = [chat.session.entries[0], { ...chat.session.entries[1], text: `İ 다음 ${decomposed}.md Tests <script>` },
    chat.session.entries[2], { ...chat.session.entries[5], text: "Tests before" }];
  const { slot, view, type, field, looks } = await talking({ now: { entries } });
  t.after(view.close);
  type("unchanged draft");
  const requests = looks.length;
  view.findText();
  const input = dialog.querySelector("input"), filter = dialog.querySelector("select");
  const search = (word) => { input.value = word; input.oninput(); return dialog.find("hit"); };
  assert.equal(search("no such host").length, 0);
  assert.equal(search("TESTS").length, 3);
  assert.equal(search("다음")[0].querySelector("mark").textContent, "다음");
  assert.equal(search("다음".normalize("NFD"))[0].querySelector("mark").textContent, "다음");
  assert.equal(search("보고서")[0].querySelector("mark").textContent, decomposed);
  assert.equal(search(".md")[0].querySelector("mark").textContent, ".md");
  assert.equal(search("<script>")[0].querySelector("script"), null);
  filter.value = "summary";
  filter.onchange();
  assert.equal(search("tests").length, 1);
  input.onkeydown({ key: "Enter", isComposing: true });
  assert.equal(dialog.open, true);
  input.onkeydown({ key: "Enter", preventDefault() {} });
  assert.equal(dialog.open, false);
  assert.equal(slot.find("summary")[0].scrolled, true);
  assert.equal(slot.find("summary")[0].querySelector("details").open, true);
  assert.equal(field().value, "unchanged draft");
  assert.equal(looks.length, requests);
  assert.deepEqual(sent, []);
});

test("read-only chat can find and copy visible output but cannot quote or reuse", async (t) => {
  const { view, slot } = await talking({ read_only: true, now: { entries: chat.session.entries } });
  t.after(view.close);
  const actions = slot.find("message-action").filter((b) => !b.hidden);
  assert.ok(actions.every((b) => b.title.startsWith("Copy")));
  const output = actions.find((b) => b.title === "Copy visible text: Command and output");
  const before = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  t.after(() => Object.defineProperty(globalThis, "navigator", before));
  let copied;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (s) => { copied = s; } } } });
  await output.onclick({ currentTarget: output });
  assert.equal(copied, chat.session.entries[4].text);
  view.findText();
  assert.ok(dialog.find("hit").length);
  dialog.close();
  assert.deepEqual(sent, []);
});

test("quick switch searches sessions, projects and pages; typing and IME Enter never navigate", async (t) => {
  const { quickSwitch } = await import(new URL("parts.js", ui));
  const before = globalThis.location;
  t.after(() => { globalThis.location = before; });
  globalThis.location = { hash: "#/" };
  const modal = new Node();
  quickSwitch(modal, [["#/jobs", "Jobs", "j"]], [{ id: "p1", name: "Lab", root: "/work/lab" }],
    [{ id: "s/a", project_id: "p1", name: "Review", state: "working", compacting: "manual", last: { text: "테스트" } }]);
  const input = modal.querySelector("input");
  const filter = (q) => { input.value = q; input.oninput(); return modal.find("destination").map((n) => n.textContent); };
  const key = (key, extra) => input.onkeydown({ key, preventDefault() {}, ...extra });
  assert.deepEqual(filter("nothing like this"), []);
  assert.equal(input["aria-expanded"], "false");
  key("Enter");
  assert.equal(filter("jobs").length, 1);
  assert.equal(input["aria-expanded"], "true");
  assert.match(filter("lab")[0], /work\/lab/);
  key("ArrowDown");
  assert.equal(input["aria-activedescendant"], "dest-1");
  assert.match(filter("LAB 테스트")[0], /ReviewLabcompacting/);
  const scope = (name) => modal.find("jump-filters")[0].children.find((b) => b["data-scope"] === name).onclick();
  scope("busy");
  assert.equal(filter("s/a").length, 1);
  scope("attention");
  assert.equal(filter("").length, 0);
  scope("all");
  filter("LAB 테스트");
  key("Enter", { isComposing: true });
  assert.equal(location.hash, "#/");
  key("Enter");
  assert.equal(location.hash, "#/session/s%2Fa");
  assert.equal(modal.open, false);
});

test("quick switch ranks normalized titles and project names above message mentions", async () => {
  const { quickSwitch } = await import(new URL("parts.js", ui));
  const modal = new Node();
  const sessions = Array.from({ length: 50 }, (_, i) => ({ id: `s${i}`, name: `Room ${i}`, state: "idle", last: { text: "배포 점검" } }));
  sessions.push({ id: "owner", name: "주간 배포 확인".normalize("NFD"), state: "idle" });
  quickSwitch(modal, [], [{ id: "p1", name: "서버 배포", root: "/work/서버" }], sessions);
  const input = modal.querySelector("input");
  for (const query of ["배포", "배포".normalize("NFD")]) {
    input.value = query; input.oninput();
    const hits = modal.find("destination");
    assert.equal(hits.length, 40);
    assert.match(hits[0].textContent.normalize("NFC"), /주간 배포 확인/);
    assert.match(hits[1].textContent, /서버 배포/);
  }
});

test('quick switch prefers an exact session ID over mentions, even beyond 40 hits', async () => {
  const { quickSwitch } = await import(new URL('parts.js', ui));
  const modal = new Node();
  const sessions = Array.from({ length: 45 }, (_, i) => ({ id: `other${i}`, name: `target notes ${i}`, state: 'idle', last: { at: 2 } }));
  sessions.push({ id: 'target', name: 'Deploy', state: 'idle', last: { at: 1 } });
  let opened;
  quickSwitch(modal, [], [], sessions, null, { visitSession: id => { opened = id; } });
  const input = modal.querySelector('input');
  input.value = 'target'; input.oninput();
  input.onkeydown({ key: 'Enter', preventDefault() {} });
  assert.equal(opened, 'target');
});

test('quick switch distinguishes identical names and rechecks questions without redirecting', async () => {
  const { quickSwitch } = await import(new URL('parts.js', ui));
  const modal = new Node(), opened = [];
  const sessions = [1, 2].map(pid => ({ id: `s${pid}`, boot: 'original', pid, project_id: null, name: 'Review', state: 'asking' }));
  let latest = sessions;
  quickSwitch(modal, [], [], sessions, null, { visitSession: id => opened.push(id), latest: () => latest });
  const input = modal.querySelector('input');
  const enter = () => input.onkeydown({ key: 'Enter', preventDefault() {} });
  assert.match(modal.find('destination')[0].textContent, /PID 1/);
  assert.match(modal.find('destination')[1].textContent, /PID 2/);
  input.value = 'Next question'; input.oninput();
  latest = [{ ...sessions[0], state: 'idle' }, sessions[1]];
  enter();
  assert.match(modal.textContent, /Question ended/);
  input.value = 's1'; input.oninput();
  for (const rows of [[], [sessions[0], sessions[0]], [{ ...sessions[0], twice: true }], [{ ...sessions[0], pid: 3 }], [{ ...sessions[0], project_id: 'new' }]]) {
    latest = rows; enter();
    assert.equal(modal.open, true);
    assert.match(modal.textContent, /Session changed/);
  }
  latest = [{ ...sessions[0], name: 'Renamed' }];
  enter();
  assert.deepEqual(opened, ['s1']);
});

test("quick switch distinguishes stale sessions, result limits and filtered-out hits", async () => {
  const { quickSwitch } = await import(new URL("parts.js", ui));
  const modal = new Node();
  quickSwitch(modal, [], [], Array.from({ length: 45 }, (_, i) => ({ id: `s${i}`, name: `Room ${i}`, state: i ? "idle" : "asking" })), null, { stale: true });
  assert.match(modal.textContent, /Showing saved session status/);
  assert.match(modal.textContent, /First 40 of 45/);
  assert.equal(modal.find("destination").length, 40);
  const input = modal.querySelector("input");
  input.value = "Room 44"; input.oninput();
  const select = modal.querySelector("select");
  select.value = "attention"; select.onchange();
  assert.equal(modal.find("destination").length, 0);
  assert.equal(modal.find("jump-total")[0].textContent, "1 in All");
  select.value = "all"; select.onchange();
  assert.equal(modal.find("destination").length, 1);
});

test("compaction is visible even during a turn, then leaves a folded summary", async (t) => {
  let expanded;
  const { state, draw, look, slot, view } = await talking({ expand: (path) => {
    expanded = path;
    return { text: "Full **summary**", cut: 0 };
  } });
  t.after(view.close);
  state.session = { ...state.session, state: "busy", compacting: "manual" };
  await look();
  assert.match(draw().find('standing')[0].title, /Manual request\./);
  assert.doesNotMatch(draw().textContent, /Compacting context…|Edit queue/);
  assert.ok(button(draw(), 'Queue'));
  state.session = { ...state.session, state: "working", compacting: "overflow" };
  await look();
  assert.equal(draw().find("standing")[0].textContent, "compacting");
  assert.match(draw().find('standing')[0].title, /Context limit exceeded\./);
  assert.ok(button(draw(), "Stop"));
  state.session = { ...state.session, compacting: undefined };
  state.entries = [{ ...chat.session.entries[5], tokens_before: 123456, cut: 123 }];
  await look();
  assert.doesNotMatch(draw().textContent, /compacting/i);
  const details = slot.find("call")[0];
  assert.equal(details.querySelector("summary").textContent, "Context compacted · 123,456 tokens before");
  assert.equal(expanded, undefined);
  details.open = true;
  await details.ontoggle();
  assert.equal(expanded, `/sessions/${ID}?expand=${state.entries[0].id}&boot=${state.session.boot}`);
  assert.match(details.textContent, /Full summary/);
  details.open = false;
  await details.ontoggle();
  assert.doesNotMatch(details.textContent, /Full summary/);
});

test("the conversation is shown as text, with a call and its result in one place", async () => {
  const { slot, view, state, look, text, draw } = await talking({ now: { ...chat.session, session: chat.session.session, sent: [] } });
  draw();
  const all = slot.textContent;
  assert.match(all, /run the tests.*I run them\..*☆Ran 1 command1 failedRuncurl -d .* localhostfailedcommand: curl -d.*timeout: 5no such host12 bytes more are not shown here\./s);
  assert.match(all, /ThoughtLook first\. With .*I run them\./s, "what it thought stands before its words");
  assert.match(all, /Noticemodel vllm\/qwen4.*In the terminalls\$ ls.*Summary of what was said before.*usage limit reached.*writes.*The tests .*ReadREADME\.mdrunningpath: README\.md/s);
  const call = slot.find("call")[0];
  call.open = true;
  assert.equal(slot.find('steps').length, 1);
  assert.equal(slot.find('step').filter(n => n.hidden).length, 2, 'the command and notice are folded');
  slot.find('steps')[0].childNodes[0].onclick();
  assert.ok(slot.find('step').every(n => !n.hidden));
  const link = "https://example.invalid/a?b=1";
  state.entries = [...state.entries, { id: "e8", at: 5, kind: "assistant", text: `See ${link}. [x](javascript:alert(1)) <b>no</b> javascript://x/%0aalert(1) file:///etc/x`, cut: 0, images: 1 }, { id: "e9", at: 6, kind: "newer", text: "of a later Pi", cut: 0, images: 0 }];
  state.live = null;
  await look();
  draw();
  assert.ok(slot.find("call")[0] === call && call.open, "what is there stays the same node");
  const links = (node) => [...(node.href ? [node.href] : []), ...node.childNodes.flatMap(links)];
  const picture = `/api/v1/sessions/${ID}/picture?entry=e8&n=0`;
  assert.deepEqual(links(slot), [link, picture]);
  assert.match(slot.textContent, /\[x\]\(javascript:alert\(1\)\) <b>no<\/b> javascript:\/\/x\/%0aalert\(1\) file:\/\/\/etc\/x.*of a later Pi/s);
  assert.doesNotMatch(text(), /undefined|writes/);
  view.close();
});

test("each step is a line with what it works on, and many earlier ones stand behind one that counts them and their failures", async () => {
  const step = (id, kind, more) => ({ id, at: 1, kind, text: "", cut: 0, images: 0, ...more });
  const entries = [
    step("u1", "user", { text: "Check the worker" }),
    step("a1", "assistant", { text: "Looking now.", calls: [{ id: "c1", name: "oms_agents", args: "action: delegate\ntask: secret-arg-1\nprovider: codex" }] }),
    step("t1", "tool", { call: "c1", tool: "oms_agents", text: "run r1 started", failed: false }),
    step("a2", "assistant", { text: "Done." }),
    step("n1", "note", { text: "model vllm/qwen4" }),
    step("a3", "assistant", { text: "Next batch.", calls: [
      { id: "c2", name: "read", args: "offset: 10\npath: src/a.rs" },
      { id: "c3", name: "read", args: "path: src/a.rs" },
      { id: "c4", name: "bash", args: "command: cargo test --nocapture\ntimeout: 9\nx\ntimeout: 30" },
    ] }),
    step("t2", "tool", { call: "c2", tool: "read", text: "fn a() {}", failed: false }),
    step("t3", "tool", { call: "c3", tool: "read", text: "fn a() {}", failed: false }),
    step("t4", "tool", { call: "c4", tool: "bash", text: "exit 1", failed: true }),
    step("a4", "assistant", { calls: [{ id: "c5", name: "oms_agents", args: "action: status\nid: r1" }] }),
    step("t5", "tool", { call: "c5", tool: "oms_agents", text: "timeout", failed: true }),
    step("n2", "note", { text: "worker metadata line 1\nworker metadata line 2" }),
    step("a5", "assistant", { calls: [{ id: "c6", name: "edit", args: "path: src/a.rs\noldText: a\nnewText: b" }] }),
  ];
  const { slot, view, state, look, draw } = await talking({
    now: { entries, tools: [{ id: "c6", name: "edit", args: "path: src/a.rs\noldText: a\nnewText: b" }, { id: "c7", name: "bash", args: "command: echo hi" }] },
  });
  draw();
  assert.equal(slot.find("steps").length, 1, "the current run folds all preceding activity since the last reply");
  assert.equal(slot.find('step').filter(n => !n.hidden).length, 2, 'only the two earlier replies have a historical preview');
  const summaries = slot.find("call").map((d) => d.querySelector("summary")?.textContent ?? d.textContent);
  assert.deepEqual(summaries, [
    "oms_agentsaction: delegate · task: secret-arg-1 · provider: codexdone",
    "Noticemodel vllm/qwen4",
    "Readsrc/a.rsdone",
    "Readsrc/a.rsdone",
    "Runcargo test --nocapture timeout: 9 xfailed",
    "oms_agentsaction: status · id: r1failed",
    "Noticeworker metadata line 1 worker metadata line 2",
    "Editsrc/a.rsrunning",
    "Runecho hirunning",
  ]);
  assert.match(slot.textContent, /Check the worker.*Looking now\..*Done\..*Next batch\./s);
  assert.match(slot.textContent, /secret-arg-1.*cargo test --nocapture.*worker metadata line 2.*command: echo hi/s);

  // With more of them the first go behind one line, but for what is open, and nothing is made twice.
  const calls = slot.find("call");
  slot.find('steps')[0].childNodes[0].onclick();
  calls[4].open = true;
  state.entries = [...state.entries, step("t6", "tool", { call: "c6", tool: "edit", text: "ok", failed: false }),
    ...Array.from({ length: 7 }, (_, n) => step(`b${n}`, "assistant", { thought: n ? undefined : { text: "# Plan\nRead **all** of it", cut: 9 }, calls: [{ id: `d${n}`, name: "bash", args: `timeout: 5\ncommand: cd x\nmake ${n}` }] }))];
  state.tools = [{ id: "d6", name: "bash", args: "command: make 6", tail: { text: "one\ntwo\n\n3 of 9\rthree\n", cut: 0 } }];
  await look();
  draw();
  const [now] = slot.find("steps"), shown = () => slot.find("step").filter((n) => !n.hidden).map((n) => n.textContent);
  assert.equal(now.childNodes[0].textContent, "Ran 7 commands, read 1 file, edited 1 file, 1 other call2 failed");
  assert.equal(slot.find("call")[4], calls[4]);
  assert.match(shown().join("\n"), /cargo test --nocapture/, "what is open stays");
  assert.match(shown().join("\n"), /ThoughtPlan Read all of it.*9 bytes more are not shown here\./s);
  assert.match(shown().at(-1), /^Runcd x make 6runningtwo\n3 of 9\nthreetimeout/);
  assert.ok(now.childNodes[0]["aria-expanded"] === "true" && shown().some((t) => t.includes("action: status")));
  now.childNodes[0].onclick();
  assert.ok(!shown().some((t) => /action: status|cargo test|ThoughtPlan|make [0-5]/.test(t)), "only the latest command remains after collapse");
  assert.match(shown().at(-1), /make 6/);
  view.close();
});

test("a result whose call was on the page before joins it, and no more than 500 entries are held", async (t) => {
  const handlers = new Map();
  t.mock.method(globalThis, "addEventListener", (key, fn) => handlers.set(key, fn));
  t.mock.method(globalThis, "removeEventListener", (key, fn) => { if (handlers.get(key) === fn) handlers.delete(key); });
  t.after(() => { globalThis.innerHeight = 0; });
  const up = () => { globalThis.innerHeight = 800; handlers.get("wheel")({ deltaY: -1 }); };
  const entry = (n) => (n % 2 ? { id: `n${n}`, at: 1, kind: "tool", call: `c${n - 1}`, tool: "bash", text: `out ${n}`, cut: 0, images: 0 }
    : { id: `n${n}`, at: 1, kind: "assistant", text: `text ${n}`, cut: 0, images: 0, calls: [{ id: `c${n}`, name: "bash", args: "command: ls" }] });
  const all = Array.from({ length: 700 }, (_, n) => entry(n));
  const { slot, view, draw, state, text } = await talking();
  const pages = (path) => {
    const [, before] = /before=n(\d+)/.exec(path) ?? [];
    const [, after] = /after=n(\d+)/.exec(path) ?? [];
    if (before) globalThis.innerHeight = 0; // The new rows have filled the viewport.
    const to = before ? Number(before) : all.length;
    const from = after ? Number(after) + 1 : Math.max(0, to - 49);
    return { ...state, entries: all.slice(from, to), more: from ? `n${from}` : null };
  };
  const plain = answer;
  answer = (path, init) => (path.startsWith(`/sessions/${ID}?`) ? pages(path) : plain(path, init));
  view.reset();
  await until("the newest", () => (draw(), slot.textContent.includes("out 699")));
  // Its first entry is a result without its call.
  const alone = slot.find("tool")[0];
  assert.match(alone.textContent, /out 651/);
  alone.childNodes[0].open = true;
  alone.querySelector = () => alone.childNodes[0];
  assert.ok(!button(draw(), "Show earlier"));
  up();
  await until("the page before", () => (draw(), slot.textContent.includes("text 602")));
  assert.equal(slot.find("tool").filter((n) => n.textContent.includes("out 651")).length, 0);
  const call = slot.find("call").find((n) => n.textContent.includes("out 651"));
  assert.ok(call.open, "opened as it was");
  for (let i = 0; i < 10; i++) {
    up();
    const n = 602 - 49 * (i + 1);
    await until("another", () => (draw(), slot.textContent.includes(`text ${n + n % 2}`)));
    if (n === 161) {
      assert.match(slot.textContent, /out 659/);
      assert.doesNotMatch(slot.textContent, /text 660|out 661/, "do not keep an inline result when its cursor is beyond the window");
    }
  }
  const last = () => slot.find("assistant").at(-1).textContent;
  assert.doesNotMatch(last(), /text 698/);
  all.push({ id: "n700", at: 1, kind: "note", text: "the very last", cut: 0, images: 0 });
  view.reset();
  await new Promise((r) => setTimeout(r, 10));
  assert.doesNotMatch(text(), /the very last/);
  button(draw(), "Newest").onclick();
  await until("the newest", () => /the very last/.test(text()));
  assert.ok(slot.find("assistant").filter((n) => !n.className?.includes("step")).length < 30);
  view.close();
  assert.equal(handlers.size, 0);
});

test("a conversation that Pi left names the one that is open there now", async () => {
  const { text, look, state, fail, view, draw, type, press, mine, field } = await talking();
  type("run it");
  press();
  await until("it is handed over", () => mine().length === 1);
  type("next");
  state.others = [{ ...chat.sessions.sessions[0], id: "other", name: "a new one" }];
  fail({ status: 404, error: { kind: "not_open", message: "not open" } });
  await look();
  await until("it is told", () => /This conversation is not open in any Pi now\. Pi went on to a new one\./.test(text()));
  assert.match(mine()[0], /Not known whether it arrived/);
  assert.equal(field().value, "next");
  press();
  assert.equal(sent.length, 1);
  // What was written goes to where Pi can be opened for it.
  globalThis.location = { hash: "" };
  button(draw(), "Take your words to the project").onclick();
  assert.deepEqual([location.hash, draft(`project ${chat.sessions.sessions[0].project_id}`), draft(ID)], [`#/project/${chat.sessions.sessions[0].project_id}`, "next", ""]);
  view.close();
});

test("the overview shows each project with what was last said, what is at work, and why sessions are missing", async () => {
  const { overview } = await import(new URL("views.js", ui));
  const counts = { running: 1, done: 3, failed: 0, commands_failed: 1 };
  const last = { kind: "assistant", text: "**All** tests\npass.", at: 5 };
  const known = [{ id: "p1", name: "shop", waiting: 2, used_at: 9 }, { id: "p4", name: "BioColony", waiting: 0 }];
  const command = (id, at) => ({ id, project_id: "p1", action: "job", status: "running", task: "$(cat x) | tee", at });
  const work = { id: "r9", project_id: "p4", action: "delegate", status: "running", task: "Fix the parser", activity: "Reads parser.rs", provider: "codex", model: "sol", at: 1 };
  const job = { id: "m1", project_id: "p1", machine: "hub", live: true, phase: "running", job: "77", task: "--partition=gpu --job-name=fold-7 train.sh", line: "m1 on hub: job 77", started_at: 1, seen_at: 2 };
  const quota = [{ login: "codex", window: "weekly", last_used: 90, last_at: 1, resets_at: 9e9 }];
  answer = (path) => (path === "/sessions" ? { ...chat.sessions, sessions: [{ ...chat.sessions.sessions[0], last }, { ...chat.sessions.sessions[0], id: "s2", name: null, project_id: null, state: "asking" }] }
    : path === "/jobs" ? { jobs: [job, { ...job, id: "m2", live: false }] } : path.startsWith("/usage") ? { plans: quota, summary: { quota: [] } } : path === "/machines" ? { machines: [] }
    : path === "/inbox" ? { items: [waiting("command_failed", "r8", 4), waiting("patch_review", "r7", 3), waiting("connection_lost", "r6", 2)], total: 3, decisions: 1 }
    : { read_only: false, counts, inbox_total: 7, projects: known, live: [command("c1", 9), work, command("c2", 5)] });
  forget();
  const view = overview();
  const show = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  const open = () => show().find("session").filter((n) => n.href);
  await until("the sessions", () => open().length === 2);
  const [one, two] = open();
  assert.equal(one.textContent, "a talkAll tests pass.workingqwen4");
  assert.equal(one.href, `#/session/${ID}`);
  assert.match(two.textContent, /\/work\/repo.*asks you/);
  const page = show();
  assert.match(page.find("card")[0].textContent, /^SHshop.*2 decisions$/);
  assert.deepEqual(page.find("wait").map((n) => n["data-key"]), ["patch_review r7"], "only what is to be decided needs somebody");
  assert.equal(page.find("names")[0].textContent, "BCBioColony");
  const ways = (node) => [...(node.href === "#/inbox" ? [node.textContent] : []), ...node.childNodes.flatMap(ways)];
  assert.deepEqual(ways(page), ["1 failed", "1 more to look at", "All 7"]);
  assert.equal(page.find("card")[0].find("tally")[0].children[0].href, "#/inbox/p1");
  assert.deepEqual(every_node(page, (n) => n.textContent === "1 question for you" && n.href).map((n) => n.href), ["#/session/s2"]);
  assert.equal(page.find('account-heading')[0].textContent, '7 decisions and 1 question for you, 2 at workAccounts');
  assert.match(page.textContent, /3 done and 1 failed in 24 hours1 more to look at/);
  assert.deepEqual(page.find("work").map((n) => [n.textContent.replace(/\d+[smhd]+( ago)?/, "AGE"), n.href]), [
    ["Conversationasks youPi · Localqwen4", "#/session/s2"],
    ["Fix the parserrunningAGEcodex · LocalReads parser.rs", "#/run/r9"],
    ["a talkworkingPi · Localqwen4", `#/session/${ID}`],
    ["2 commandsrunningAGECommands · LocalChoose", undefined], // opens the two commands, not the project
    ["fold-7Last: runningAGERemote · hub", "#/run/m1"], // what still runs there, by the name it was given
  ]);
  assert.match(page.find("login")[0].textContent, /^codexread .+ agoweekly10%in /);
  assert.match(show().textContent, /A Pi process \(PID 4343\) does not answer\./);
  assert.match(show().textContent, /other is not reachable from here: type \/reload in it/);
});

test("what runs where is grouped by project and place, what stopped first, and never without an end", async () => {
  const { gather, wires } = await import(new URL("flow.js", ui));
  const projects = [{ id: "p1", name: "shop" }, { id: "p2", name: "lab" }];
  const run = (id, project_id, more) => ({ id, project_id, action: "delegate", provider: "codex", status: "running", task: `Do ${id}`, activity: "reads", at: 5, ...more });
  const job = (id, more) => ({ id, project_id: "p2", machine: "hub", phase: "running", live: true, task: `--job-name=${id} x`, started_at: 5, seen_at: 90, ...more });
  const talk = (id, project_id, state) => ({ id, pid: 1, project_id, state, directory: "/work/other", name: id, model: "a/b" });
  const seen = (all) => all.projects.map((p) => [p.name, ...p.rows.map((r) => `${r.text} ${r.state} ${r.tone} at ${r.place}`), ...(p.more ? [`${p.more} more`] : [])]);
  const at = 100;
  const project = 'p12345678', reference = 'a'.repeat(24);
  const cli = gather({ projects:[{id:project,name:'example'}], at,
    apps:[{project,program:'claude',reference,ids:['rc'],title:'Web CC'},
      {project,program:'agy',reference,terminal:true,shell:true,state:'working'},
      {project,program:'shell',reference,terminal:true,shell:true,state:'working'}],
    live:[run('rc',project,{provider:'claude',session:`web-chat-${project}-claude-${reference}`}),
      run('rx',project,{session:`web-chat-${project}-codex-${reference}`})] });
  assert.deepEqual(cli.rows.map(r=>r.on.name).sort(),['Antigravity','Claude Code','Codex']);
  assert.equal(cli.rows.find(r=>r.id==='rc').href,`#/chat/${project}/claude/${reference}`);
  assert.equal(cli.rows.find(r=>r.id==='rx').href,'#/run/rx');
  assert.equal(cli.rows.find(r=>r.on.name==='Antigravity').href,`#/cli/${project}/shell/${reference}`);
  // Remote work stands in both lists, and an idle Pi does nothing.
  const all = gather({ projects, at,
    live: [run("r1", "p1"), run("r2", "p1", { provider: "claude", status: "orphaned" }), run("c1", "p1", { action: "job", provider: null }), run("c2", "p1", { action: "job", provider: null, at: 3 }), run("m1", "p2", { action: "remote", provider: null })],
    sessions: [talk("s1", "p2", "working"), talk("s2", "p1", "idle"), talk("s3", null, "asking")],
    jobs: [job("m1"), job("m2", { phase: "queued", why: "waits: Resources" }), job("m3", { phase: "queued", started_at: 4 })],
    machines: [{ name: "hub", state: "available", off: ["n1 is down"] }, { name: "far", state: "unreachable" }, { name: "whole", off: [] }, { name: "shut", state: "disabled", off: ["n3 is down"] }] });
  assert.deepEqual(seen(all), [
    ["other", "s3 asking warn at pi"],
    ["shop", "Do r2 orphaned warn at login claude", "Do r1 running live at login codex", "2 commands running live at commands"],
    ["lab", "s1 working live at pi", "m1 running live at machine hub", "2 jobs queued still at machine hub"],
  ], "what waits for somebody first, and then by name");
  const [commands, queued] = [all.projects[1].rows[2], all.projects[2].rows[2]];
  assert.deepEqual([commands.n, commands.at, commands.href, queued.more, queued.href], [2, 3, "#/project/p1", "m2, m3", "#/project/p2"]);
  assert.deepEqual(all.tools.map((p) => [p.name, p.here, p.n, Boolean(p.partly), p.href]), [
    ["Pi", true, 2, false, "#/projects"], ["Commands", true, 2, false, "#/projects"], ["claude", true, 1, false, "#/usage"], ["codex", true, 1, false, "#/usage"],
    ["Remote jobs", undefined, 3, false, "#/jobs"]]);
  assert.deepEqual(all.places.map((p) => [p.name, p.here, p.n, Boolean(p.partly), p.href]), [
    ["This computer", true, 6, false, "#/machines"], ["far", false, 0, false, "#/machine/far"], ["hub", false, 3, true, "#/machine/hub"]]);
  assert.equal(all.places[1].down, "unreachable", "also where nothing leads to it");
  const together = gather({ projects, at, sessions: Array.from({ length: 6 }, (_, i) => talk(`s${i}`, null, "working")) });
  assert.deepEqual(together.rows[0].members.map(m => m.href), Array.from({ length: 6 }, (_, i) => `#/session/s${i}`));
  assert.equal(wires(together).lines.length, 1, "a group offers each destination on a single route");
  assert.equal(together.rows[0].at, undefined, "no made-up start time for grouped Pi sessions");
  const separate = gather({ at, sessions: ["alpha", "beta"].flatMap(directory =>
    Array.from({ length: 4 }, (_, i) => ({ ...talk(`${directory}${i}`, null, "working"), directory }))) });
  assert.equal(new Set(separate.rows.map(r => r.id)).size, 2, "unregistered directories do not share a wire id");
  const removed = gather({ projects, at, jobs: [job("m4", { machine: "old lab" })] });
  assert.equal(removed.places[0].href, "#/jobs/old%20lab", "a removed machine still leads to its jobs, not a missing machine page");
  // Each line begins at its row and ends at its place, and more of them are a thicker one.
  const { height, lines } = wires(all);
  assert.equal(lines.length, all.rows.length);
  const ends = lines.map(({ d }) => d.match(/^M0 ([\d.]+)C.* 100 ([\d.]+)$/).slice(1).map(Number));
  assert.ok(ends.every(([a, b], i) => a > 0 && b > 0 && a < height && b < height && (!i || a > ends[i - 1][0])), `${height}: ${ends}`);
  assert.deepEqual(lines.map((l) => Number(l.width)), [2, 2, 2, 3, 2, 2, 3]);

  // A job that failed is told until the next one, for a day, or until somebody has put it aside.
  const failed = { phase: "failed", live: false, why: "exit 1", started_at: 6 };
  const jobs = (all, more) => seen(gather({ projects, jobs: all, at, ...more })).flat();
  assert.deepEqual(jobs([job("f1", failed), job("f0", { ...failed, started_at: 2 })]), ["lab", "f1 failed bad at machine hub"]);
  assert.deepEqual(jobs([job("f1", { ...failed, phase: "unknown" })]), ["lab", "f1 lost warn at machine hub"]);
  assert.deepEqual(jobs([job("m9", { started_at: 7 }), job("f1", failed)]), ["lab", "m9 running live at machine hub"]);
  assert.deepEqual(jobs([job("ok", { phase: "succeeded", live: false, started_at: 7 }), job("f1", failed)]), []);
  assert.deepEqual(jobs([job("f1", failed)], { at: 90 + 86_400 }), []);
  assert.deepEqual(jobs([job("f1", failed)], { seen: new Set(["f1"]) }), []);
  // Nobody knows whether it still runs where nobody can look.
  const away = gather({ projects, jobs: [job("m1")], machines: [{ name: "hub", state: "unreachable", off: [] }], at });
  assert.deepEqual([away.rows[0].tone, away.places[0].down], ["warn", "unreachable"]);

  // Bounds: rows of a project, projects, places.
  const busy = { projects, live: ["a", "b", "c", "d", "e"].map((p) => run(p, "p1", { provider: p })), at };
  assert.deepEqual(seen(gather(busy))[0].slice(-1), ["2 more"]);
  const expanded = gather(busy, "p1");
  assert.equal(expanded.rows.length, 5);
  assert.equal(expanded.tools.length, 5);
  assert.equal(expanded.projects[0].more, 0);
  assert.equal(wires(expanded).lines.length, 5);
  const packed = gather({ ...busy, live: Array.from({ length: 50 }, (_, i) => run(`r${i}`, "p1", { provider: `agent${i}` })) }, "p1");
  assert.equal(packed.rows.length, 8);
  assert.equal(packed.projects[0].more, 42);
  assert.deepEqual(packed.projects[0].omitted.map(w => w.id), Array.from({ length: 42 }, (_, i) => `r${i + 8}`));
  assert.equal(packed.omitted.length, 0, 'row overflow is distinct from hidden projects');
  assert.deepEqual(seen(gather({ projects, live: ["a", "b", "c", "d"].map((id) => run(id, "p1")), at })), [["shop", "4 agents running live at login codex"]]);
  const many = Array.from({ length: 11 }, (_, i) => `x${i}`);
  const wide = gather({ projects: many.map((id) => ({ id, name: id })), live: many.map((id) => run(id, id, { provider: id })), at });
  assert.deepEqual([wide.projects.length, wide.hidden, wide.tools.length], [8, { projects: 3, bad: 0, warn: 0 }, 8]);
  // What stopped is in sight whatever runs, and so is its machine. All else stays where it is.
  const nine = (projects, more) => gather({ projects: projects.map((id) => ({ id, name: id })), live: many.map((id) => run(id, id, { provider: id })), at, machines: [{ name: "zoo", state: "offline" }], ...more });
  const broken = nine(many, { jobs: [job("f1", { ...failed, project_id: "x9", machine: "yard" })], sessions: [talk("s1", "x8", "asking")] });
  assert.deepEqual([broken.projects.slice(0, 3).map((p) => p.key), broken.places.map((p) => p.name)], [["x9", "x8", "x0"], ["This computer", "yard", "zoo"]]);
  assert.deepEqual(broken.rows.find((r) => r.id === "x9").on.name, "x9", "a row names its place also where that is only counted");
  const order = (all) => [all.projects.map((p) => p.key), all.places.map((p) => p.key)];
  assert.deepEqual(order(nine([...many].reverse())), order(nine(many)), "whichever was used last");
  const all_broken = nine(many, { jobs: many.map((id) => job(`f${id}`, { ...failed, project_id: id, machine: id })) });
  assert.deepEqual(all_broken.hidden, { projects: 3, bad: 3, warn: 0 });
  assert.equal(all_broken.omitted.length, 6, 'each hidden project has one agent and one failed job');
  assert.equal(all_broken.omitted.filter(w => w.tone === 'bad').length, 3);
  const far = gather({ projects, jobs: many.slice(0, 9).map((m) => job(m, { machine: m, project_id: m })), machines: [], at });
  assert.equal(far.places.length, 8);
  const twins = gather({ projects: projects.map(p => ({ ...p, name: 'server', root: `/work/${p.id}/server` })),
    live: projects.map(p => run(p.id, p.id)), at });
  assert.deepEqual(twins.routes[2].map(p => p.name), ['/work/p1/server', '/work/p2/server']);
  const hiddenHost = far.routes[1].find(p => p.key === 'machine x8');
  assert.equal(hiddenHost.n, 0, 'the ninth machine has no drawn routes');
  assert.deepEqual(hiddenHost.members.map(w => w.id), ['x8']);
  const scope = packed.routes[2].find(p => p.key === 'project p1');
  assert.equal(scope.n, 8);
  assert.deepEqual(scope.members.map(w => w.id), Array.from({ length: 50 }, (_, i) => `r${i}`));
  const collapsed = gather(busy);
  assert.equal(collapsed.routes[2][0].n, 3);
  assert.deepEqual(collapsed.routes[2][0].members.map(w => w.id), ['a', 'b', 'c', 'd', 'e']);
  assert.deepEqual(collapsed.routes[0].find(p => p.key === 'login e').members.map(w => w.owner), ['shop']);
  assert.equal(gather({ live: [run('alone', null)], at }).routes[2][0].key, 'project ', 'unknown project does not clear the selection');
  const folded = gather({ projects, jobs: many.slice(0, 9).map((m, i) => job(m, { machine: m, project_id: `p${1 + i % 3}` })), at });
  assert.equal(folded.places.at(-1).key, 'rest-host');
  assert.deepEqual(folded.routes[1].map(p => p.key), many.slice(0, 9).map(name => `machine ${name}`));
  assert.equal(folded.routes[0][0].n, 9);
  assert.deepEqual(away.routes[1].map(({ key, name, n }) => ({ key, name, n })), [{ key: 'machine hub', name: 'hub', n: 1 }]);
  assert.equal(all.routes[1].find(p => p.name === 'hub').n, 3, 'two queued jobs count twice on both the card and the picker');
  const few = gather({ projects: [{ id: "p1", name: "a" }, { id: "p2", name: "b" }, { id: "p3", name: "c" }], live: many.slice(0, 9).map((m, i) => run(m, `p${1 + (i % 3)}`, { provider: m })), at });
  assert.deepEqual([few.tools.at(-1).name, few.rows.filter((r) => r.tool === "rest-tool").length], ["2 more", 2]);
  assert.deepEqual(few.routes[0].map(p => p.key), many.slice(0, 9).map(name => `login ${name}`));
  assert.equal(gather({ projects, live: [run("r1", "p1", { action: "ask", provider: null })], at }).tools[0].name, "unknown", "what nobody knows is no name");
  const both = gather({ projects, live: ["p1", "p1", "p2", "p2"].map((p, i) => run(`c${i}`, p, { action: "job", provider: null })), at });
  assert.equal(new Set(both.rows.map((r) => r.id)).size, 2, "two rows are never taken for one");
  // Also with nothing at work, what is down is told. A machine that the user closed is not.
  assert.deepEqual(gather({ machines: [{ name: "far", off: ["n2 is down"] }, { name: "gone", state: "login_required" }, { name: "whole", state: "available" }, { name: "shut", state: "disabled" }] }).places.map((p) => p.name), ["far", "gone"]);
});

test("what to do today is asked for by a press, once, and its words wait in the box of that project", async () => {
  const { overview } = await import(new URL("views.js", ui));
  boxes.drop();
  globalThis.location = { hash: "" };
  const item = (project_id, name) => ({ project_id, name, what: `Look at ${name}`, why: "It waits.", words: `Look at the patch of ${name}.` });
  const items = [item("p1", "shop"), item("p2", "lab")];
  const good = { state: "ready", run: "r1", asked_at: 1, at: 1, model: "claude/sonnet", items, message: null, left_out: [] };
  const none = { ...good, state: "none", run: null, asked_at: null, at: null, model: null, items: [] };
  let today = none;
  let read_only = false;
  let place = () => ({ result: "started" });
  let talks = [session({ id: "twin", project_id: "p1", twice: true }), session({ id: "own", project_id: "p1" })];
  answer = (path, init) => {
    if (init.method === "POST") return place();
    if (path === "/today") return today;
    if (path === "/sessions" && !talks) return { status: 503, error: { kind: "busy", message: "no Pi answers" } };
    return path === "/sessions" ? { sessions: talks, silent: [], others: [] }
      : { read_only, projects: [{ id: "p1", name: "shop" }, { id: "p2", name: "lab" }], counts: { done: 0 }, machines: [], jobs: [], items: [], total: 0, summary: { quota: [] }, state: "none" };
  };
  let view;
  const show = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  const card = () => show().find("today")[0];
  const open = async (now, words) => { view?.close(); today = now; forget(); sent = []; view = overview(() => {}); await until(`${words}`, () => words.test(card()?.textContent)); return card(); };
  const asks = (node) => ["Suggest what to do", "Suggest again"].filter((b) => button(node, b));

  assert.deepEqual(asks(await open(none, /^TodaySuggest what to do$/)), ["Suggest what to do"]);
  assert.match(button(card(), "Suggest what to do").title, /One model reads a few facts of each project, once\./);
  assert.deepEqual(sent, [], "nothing is asked without a press");
  today = { ...none, state: "working", run: "r1" };
  button(card(), "Suggest what to do").onclick();
  await until("it works", () => /Reading your projects/.test(card().textContent));
  assert.deepEqual(sent.map((s) => [s.path, s.headers["X-OMS-Act"]]), [["/today", "1"]]);
  assert.deepEqual(asks(card()), [], "one at a time");

  // Another question leaves what was there.
  assert.match((await open({ ...good, state: "working" }, /Reading your projects/)).textContent, /^Today1.*Look at shopshop It waits\.2.*From .+ ago, by claude\/sonnet\.$/);
  const failed = await open({ ...good, state: "failed", message: "the limit is reached.", left_out: ["a", "b"] }, /No new suggestions/);
  assert.match(failed.textContent, /^TodayNo new suggestions: the limit is reached\.1.*Look at lab.*Suggest again.*From .+ ago.* Not read, by their own rules: a, b\.$/);
  assert.match((await open({ ...good, items: [] }, /Nothing/)).textContent, /Nothing to do was found\.Suggest againFrom .+ ago/);
  assert.equal((await open({ ...good, items: Array.from({ length: 9 }, () => items[0]) }, /Look at/)).find("row").length, 5);
  // A press that was refused says why, and is not made again.
  place = () => ({ status: 503, error: { kind: "busy", message: "too much is asked" } });
  await open(good, /Look at/);
  button(card(), "Suggest again").onclick();
  await until("why", () => /did not succeed: too much is asked\./.test(card().textContent));
  assert.equal(sent.length, 1);

  // A press of one puts its words where Pi is open once, and else on the page of the project.
  sent = [];
  await until("the sessions", () => card().find("row")[0].href === "#/session/own");
  const [one, two] = card().find("row");
  one.onclick({ ctrlKey: true });
  assert.equal(draft('own'), undefined);
  one.onclick();
  assert.equal(draft("own"), "Look at the patch of shop.");
  assert.equal(two.href, "#/project/p2");
  two.onclick();
  assert.deepEqual([draft("project p2"), sent], ["Look at the patch of lab.", []]);
  // A look at another one leaves no pile, and takes nothing that the user wrote.
  const own = (words) => { boxes.write("own", words, "p1", talks[1].boot); return draft("own"); };
  assert.deepEqual([own("Then this."), own("Look at the patch of shop.")], ["Then this.", "Look at the patch of shop."]);
  boxes.write("own", "My words.");
  assert.deepEqual([own("Then this."), own("My words."), own("And that.")].map((d) => d.split("\n\n").length), [3, 2, 3], draft("own"));
  assert.match(draft("own"), /^Look at the patch of shop\.\n\nMy words\.\n\nAnd that\.$/);
  const locked = new boxes.Box('own', null, () => {});
  assert.equal(locked.bindDraft('different-boot', 'Previous'), false);
  locked.bindDraft('different-boot', 'Previous', true);
  const before = draft('own');
  let prevented = 0;
  one.onclick({ preventDefault() { prevented++; } });
  assert.deepEqual([prevented, draft('own')], [1, before]);
  locked.discard(); boxes.write('own', 'x'.repeat(262144));
  one.onclick({ preventDefault() { prevented++; } });
  assert.deepEqual([prevented, draft('own').length], [2, 262144]);
  // Of two conversations the one that asks is written to, or else one that waits for words, and the row names it.
  const two_open = async (...states) => { talks = states.map((state, i) => session({ id: `s${i}`, project_id: "p1", state, name: i ? "the other" : null })); await open(good, /Look at/); await until("both", () => card().find("name")[0].textContent !== "shop"); const [row] = card().find("row"); return [row.href, row.find("name")[0].textContent]; };
  assert.deepEqual(await two_open("working", "asking"), ["#/session/s1", "shop, in the other"]);
  assert.deepEqual(await two_open("idle", "working"), ["#/session/s0", "shop, in a conversation without a name"]);
  // Who hears the page is told that the list came, once.
  await open({ ...good, state: "working" }, /Reading/);
  today = good;
  refresh("/today");
  await until("the list", () => !/Reading/.test(card().textContent));
  assert.equal(said.textContent, "2 suggestions.");
  // Without all of its parts the picture does not say that nothing runs.
  talks = null;
  await open(good, /Look at/);
  await until("why", () => /Sessions: unavailable · no Pi answers/.test(show().find("where")[0].textContent));
  assert.doesNotMatch(show().textContent, /Nothing runs now/);
  talks = [];
  await open(good, /Look at/);
  await until("all of it", () => /Nothing runs now\./.test(show().textContent));
  // Who only reads sees the list and no button, and nothing where there is none.
  read_only = true;
  assert.deepEqual(asks(await open(good, /Look at/)), []);
  assert.deepEqual(card().find("row").map((r) => r.href), ["#/project/p1", "#/project/p2"]);
  today = none;
  forget();
  await until("the page", () => /What runs where/.test(show().textContent) && !card());
  view.close();

  const page = beside(() => project("p1", () => {}), []);
  boxes.write("project p1", "Look at the patch of lab.");
  await page.settled();
  const [words] = page.draw().find("offer");
  assert.match(words.textContent, /^Look at the patch of lab\.Open Pi with this\u2026CopyDiscard draft…$/);
  assert.ok(!button(page.draw(), "Open Pi here\u2026"), "one way to open it");
  button(words, "Open Pi with this\u2026").onclick();
  assert.match(dialog.textContent, /Open Pi in shop\?.*for you to send: Look at the patch of lab\./);
  // One that was opened meanwhile can have them.
  page.state.open = [session({ id: "new" })];
  forget();
  await page.settled();
  button(page.draw(), "Move draft to a talk").onclick();
  assert.deepEqual([location.hash, draft("new"), draft("project p1"), sent], ["#/session/new", "Look at the patch of lab.", undefined, []]);
  assert.equal(page.draw().find("offer").length, 0);
  page.view.close();
});

test("overview omits empty work and zero counts, but keeps failed projects outside the idle list", async () => {
  const { overview } = await import(new URL("views.js", ui));
  const counts = { running: 0, done: 0, failed: 0, commands_failed: 0 };
  const idle = Array.from({ length: 6 }, (_, i) => ({ id: `p${i}`, name: `idle${i}`, now: { counts } }));
  const projects = [...idle];
  answer = (path) => (path === "/sessions" ? { sessions: [], silent: [], others: [] } : path === "/jobs" ? { jobs: [] } : path === "/machines" ? { machines: [] }
    : path === "/gpu" ? { state: "none" } : path === "/inbox" ? box([]) : path.startsWith("/usage") ? { summary: { quota: [] } }
    : { counts, inbox_total: 0, projects, live: [] });
  const view = overview();
  const show = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  forget();
  await until("idle project names", () => show().find("names").length);
  assert.doesNotMatch(show().textContent, /0 done|0 failed|At work|Other projects|Nothing to decide/);
  assert.match(show().textContent, /idle5/);
  projects.push(...[6, 7, 8].map(i => ({ id: `p${i}`, name: `idle${i}`, now: { counts } })));
  forget();
  await until("long idle list keeps a short preview", () => show().find("names").length === 2);
  const [preview, extra] = show().find("names");
  assert.match(preview.textContent, /idle0.*idle3/);
  assert.doesNotMatch(preview.textContent, /idle4/);
  assert.match(extra.textContent, /idle4.*idle8/);
  counts.commands_failed = 1;
  projects.splice(0, projects.length, ...idle.map((p) => ({ ...p, now: { counts: { ...counts, commands_failed: 0 } } })), { id: "p7", name: "review", now: { counts } });
  forget();
  await until("failed project", () => show().find("card").length);
  const page = show();
  assert.match(page.find("card")[0].textContent, /review.*1 failed/);
  assert.match(page.textContent, /1 failed in 24 hours/);
  const [rest] = page.find("group");
  assert.match(rest.textContent, /Other projects \(6\).*idle5/);
  assert.doesNotMatch(rest.textContent, /review/);
  assert.ok(!rest.open);
  projects.push({ id: "p8", name: "scheduler", now: { counts: { ...counts, commands_failed: 0, waiting: 2 } } });
  forget();
  await until("queued work is not idle", () => show().find("card").some(card => /scheduler.*2 queued/.test(card.textContent)));
  assert.doesNotMatch(show().find("names")[0].textContent, /scheduler/);
});

test("the row of a project tells what its Pi does, what waits and what failed", async () => {
  const { projects } = await import(new URL("views.js", ui));
  let open = [];
  let waiting = 0;
  const row = (id, waiting, failed) => ({ id, name: "shop", root: "/work/shop", presence: "here", waiting, now: { counts: { running: 0, waiting: 0, failed, commands_failed: 0 }, summary: "1 failed", changed_at: 5 } });
  answer = (path) => (path !== "/sessions" ? { projects: [row("p1", waiting, 1), row("p2", 0, 0)] }
    : open ? { sessions: open, silent: [], others: [] } : { status: 503, error: { kind: "busy", message: "too much is read already" } });
  for (const [states, waits, words, counts] of [
    [null, 0, /shopPi unknown1 failed in 24h/, [0, 0]],
    [[], 0, /shop1 failed in 24h/, [0, 0]],
    [["idle"], 0, /shopPi is idle1 failed in 24h/, [0, 0]],
    [["idle", "working"], 0, /shopPi works1 failed in 24h/, [0, 1]],
    [["working", "asking"], 0, /shopPi asks1 failed in 24h/, [1, 1]],
    [["asking"], 2, /shopPi asks1 failed in 24h.*2 decisionsused/, [1, 0]],
  ]) {
    open = states?.map((state, i) => session({ id: `s${i}`, project_id: "p1", state }));
    waiting = waits;
    forget();
    const view = projects(() => {});
    const show = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
    await until(`${states}`, () => words.test(show().find("project")[0]?.textContent));
    assert.deepEqual(["Needs you", "At work"].map((w) => Number(show().find("choice")[0].childNodes.find((b) => b.textContent.startsWith(w)).textContent.slice(w.length))), counts, `${states}`);
    // What the Pi of the other one does is not known without an answer.
    await until("the other project", () => show().find("project")[1].textContent.includes(open ? "shopquiet" : "shopPi unknown"));
  }
});

test("only a visible control page checks machines every five minutes, one at a time", async (t) => {
  const { checkDue, clearChecks } = await import(new URL("computers.js", ui));
  const { use } = await import(new URL("api.js", ui));
  const real = Date.now;
  let time = real();
  Date.now = () => time;
  const draw = () => {};
  t.after(() => { Date.now = real; document.visibilityState = "visible"; clearChecks(); forget(); });
  for (const read_only of [true, false]) {
    forget(); clearChecks();
    const before = sent.length;
    answer = (path, init) => {
      if (path === "/overview") return { read_only };
      if (init.method === "POST") { document.visibilityState = "hidden"; return { result: "recent" }; }
      return { machines: ["disabled", "expired", "available", "registered"].map((state) => ({ name: state, state })) };
    };
    begin(); const overview = use("/overview"); settle();
    await until("overview", () => overview.data);
    time += 299999;
    await checkDue(draw);
    document.visibilityState = "hidden";
    time += 1;
    await checkDue(draw);
    assert.equal(sent.length, before);
    document.visibilityState = "visible";
    await Promise.all([checkDue(draw), checkDue(draw)]);
    document.visibilityState = "visible";
    await checkDue(draw);
    assert.deepEqual(sent.slice(before).map(({ path, automatic }) => [path, automatic]), read_only ? [] : [["/machines/available/look", true]]);
  }
});

test("cluster checks stop on login change and failed loads keep a visible retry", async (t) => {
  const { clusters, clearChecks } = await import(new URL("computers.js", ui));
  const { use, refresh } = await import(new URL("api.js", ui));
  forget();
  t.after(() => { clearChecks(); forget(); });
  const show = () => { begin(); use("/overview"); const panel = clusters(() => {}); settle(); return panel; };
  const before = sent.length;
  let finish, offline = false;
  answer = (path, init) => {
    if (init.method === "POST") return new Promise((resolve) => { finish = resolve; });
    if (path === "/overview") return { read_only: false };
    if (offline) throw Error("offline");
    return { machines: ["one", "two"].map((name) => ({ name, state: "available", off: [] })) };
  };
  await until("machines", () => button(show(), "Refresh")?.title);
  const pending = button(show(), "Refresh").onclick();
  clearChecks();
  forget();
  finish({ result: "no_answer", message: "previous login" });
  await pending;
  await until("new login", () => button(show(), "Refresh"));
  assert.doesNotMatch(show().textContent, /previous login/);
  offline = true;
  refresh("/machines");
  await until("retry", () => button(show(), "Retry loading"));
  assert.match(show().textContent, /Showing older readings/);
  offline = false;
  button(show(), "Retry loading").onclick();
  await until("recovered", () => button(show(), "Refresh"));
  assert.doesNotMatch(show().textContent, /Showing older readings/);
  assert.equal(sent.length, before + 1);
});

test("cluster header offers only saved readings without permission or enabled machines", async () => {
  const { clusters } = await import(new URL("computers.js", ui));
  const { use } = await import(new URL("api.js", ui));
  const show = () => { begin(); use("/overview"); const panel = clusters(() => {}); settle(); return panel; };
  for (const [read_only, state] of [[true, "available"], [undefined, "available"], [false, "disabled"], [false, "expired"]]) {
    forget();
    const before = sent.length;
    answer = (path) => path === "/overview" ? { read_only } : { machines: [{ name: "cluster", state, off: [] }] };
    await until("saved status", () => button(show(), "Refresh"));
    const header = show().find("title")[0];
    assert.equal(of("button", header).length, 1);
    assert.equal(button(header, "Refresh…"), undefined);
    button(header, "Refresh").onclick();
    assert.equal(button(show(), "Refresh"), undefined, "refresh is disabled while pending");
    await until("reloaded", () => button(show(), "Refresh"));
    assert.equal(sent.length, before);
  }
  forget();
});

test("each computer shows how much of its processors, memory and GPUs is in use, and what nobody knows", async () => {
  const { overview } = await import(new URL("views.js", ui));
  let [gpu, host, machines, read_only, looks, busy] = [{ state: "none" }, null, [], true, [], null];
  answer = (path, init) => {
    if (init.method === "POST") { looks.push(path); if (busy) return busy; return path.includes("far") ? { result: "no_answer", message: "timed out" } : { result: "looked" }; }
    return path === "/gpu" ? gpu : path === "/resources" ? host : path === "/sessions" ? { sessions: [], silent: [], others: [] } : path === "/jobs" ? { jobs: [] } : path === "/machines" ? { machines } : path === "/inbox" ? box([]) : path.startsWith("/usage") ? { summary: { quota: [] } }
      : { read_only, counts: { done: 0 }, inbox_total: 0, projects: [], live: [] };
  };
  let view;
  const show = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  const rows = () => show().find("machine").map((r) => r.textContent);
  const open = async (words) => { view?.close(); forget(); view = overview(() => {}); await until(`${words}`, () => words.test(rows().join(" | "))); return rows(); };
  const card = (more) => ({ name: "RTX 6000", usage: "in use, 40 GB used", busy_percent: 87, used_mb: 40_960, memory_mb: 49_152, ...more });
  host = { cpus: 2, threads: 20, load: [11.65, 1, 1], memory_mib: 131_072, available_mib: 87_040 };
  gpu = { state: "works", why: null, looked_at: 5, cards: [card()] };
  assert.deepEqual(await open(/CPU58%.*GPU87%/), ["This computerCPU58%11.7 of 20Memory34%43 of 128 GBGPU87%busyVRAM83%40 of 48 GBRTX 6000"]);
  gpu = { ...gpu, why: "it broke", cards: [card(), card({ busy_percent: null, used_mb: 0 })] };
  assert.match((await open(/GPU 2/))[0], /GPU 187%busyVRAM 183%40 of 48 GBGPU 2unknownVRAM 20%0 of 48 GBGPU: Not read again: it broke\./);
  // More waits than there are processors: it is full, not more than that.
  host = { cpus: 4, load: [9, 1, 1], memory_mib: 131_072, available_mib: null };
  gpu = { state: "fails", why: "no answer in 15 s", cards: [] };
  assert.match((await open(/fails/))[0], /CPU100%9.0 of 4Memoryunknown.*GPU: nvidia-smi fails: no answer in 15 s\./);
  gpu = { state: "none", why: null, cards: [] };
  assert.doesNotMatch((await open(/CPU100%/))[0], /GPU/);
  gpu = { status: 503, error: { kind: "busy", message: "the GPUs did not answer in 18 s" } };
  assert.match((await open(/18 s/))[0], /GPU: the GPUs did not answer in 18 s\./);

  const lab = (name, room, more) => ({ name, state: "available", last: { at: 5, state: "available" }, hardware: "24 cores", looked_at: 5, off: [], room, ...more });
  machines = [lab("hub", { cpus: [62, 128], memory_mb: [307_200, 512_000], gpus: [2, 24] }, { scheduler: "slurm", off: ["n4 is down"] }), lab("plain", { cpus: [8, 8], memory_mb: null, gpus: [0, 0] }), lab("big", { cpus: null, memory_mb: [0, 4_194_304], gpus: null }),
    lab("old", null), lab("mute", null, { scheduler: "slurm", nodes_error: "no controller" }), lab("far", null, { state: "unreachable", last: { at: 5, state: "unreachable" }, hardware: null, looked_at: null }), lab("shut", null, { state: "disabled" })];
  const [, hub, plain, big, old, mute, far, ...none] = await open(/hub/);
  assert.match(hub, /^hubMeasured .+ ago · Allocated or unavailableCPU52%66 of 128Memory40%200 of 500 GBGPU92%22 of 24n4 is down$/);
  assert.match(plain, /^plainMeasured .+ agoCPU0%0 of 8MemoryunknownGPUnone$/);
  assert.match(big, /^bigMeasured .+ agoCPUunknownMemory100%4\.0 of 4\.0 TBGPUunknown$/);
  assert.match(old, /^oldMeasured .+ ago24 cores$/);
  assert.match(mute, /^muteMeasured .+ agoIts nodes are unknown: no controller$/);
  assert.match(far, /^farNo hardware details yet\.unreachable/);
  assert.deepEqual(none, []);
  assert.match(show().textContent, /1 machine not in use by OMS\./);
  // Nothing connects by itself, and who only reads cannot make it.
  assert.ok(!button(show(), "Look at the machines now"));
  assert.deepEqual(looks, []);
  read_only = false;
  await open(/hub/);
  assert.deepEqual(looks, []);
  button(show(), "Look at the machines now").onclick();
  await until("all were asked", () => looks.length === 6 && /No answer: timed out/.test(rows()[6]));
  assert.deepEqual(looks, ["/machines/hub/look", "/machines/plain/look", "/machines/big/look", "/machines/old/look", "/machines/mute/look", "/machines/far/look"]);
  assert.match(document.getElementById("said").textContent, /were asked; 1 did not answer\./);
  // What is refused for one would be for all: it says so once. The reader may come and go meanwhile.
  looks = [];
  let go;
  busy = new Promise((ok) => { go = () => ok({ status: 503, error: { kind: "busy", message: "OMS looks at a machine already" } }); });
  button(show(), "Look at the machines now").onclick();
  view.close();
  view = overview(() => {});
  await until("the page again", () => /Asking it now/.test(rows()[1]));
  assert.ok(/Look at the machines now/.test(show().textContent) && !button(show(), "Look at the machines now"));
  go();
  await until("it stopped", () => /Stopped at hub: OMS looks at a machine already\./.test(show().textContent));
  assert.deepEqual(looks, ["/machines/hub/look"]);
  assert.doesNotMatch(show().textContent, /No answer/);
  view.close();
});

test("the sidebar puts away only temporary projects where nothing goes on or waits", async () => {
  const { sidebar } = await import(new URL("parts.js", ui));
  const { morph } = await import(new URL("dom.js", ui));
  forget();
  answer = () => ({ projects: [] });
  const temp = (id) => ({ id, name: id, idle_temporary: true });
  const rows = [temp("idle"), temp("gone"), { id: "plain", name: "live-cpu" }, temp("open")];
  // What `morph` reads of a node and these tests' nodes lack: the key in the dataset, and the kind of a text.
  const keyed = (node) => {
    if (node["data-key"]) node.dataset.key = node["data-key"];
    if (node.data !== undefined) node.nodeType = Node.TEXT_NODE;
    node.childNodes.forEach(keyed);
    return node;
  };
  const draw = (current) => { begin(); const nav = keyed(sidebar(rows, current)); settle(); return nav; };
  const links = (node) => node.childNodes.filter((n) => n.nodeName === "div").map((n) => n["data-key"]);
  const nav = draw("open");
  const fold = nav.childNodes.at(-1);
  assert.deepEqual(links(fold), ["idle", "gone"]);
  assert.equal(fold.childNodes[0].textContent, "Temporary (2)");
  assert.deepEqual(links(nav), rows.slice(2).map((p) => p.id));
  assert.equal(fold.childNodes[1].childNodes[0].href, "#/project/idle");
  assert.equal(nav.childNodes.find((n) => n["data-key"] === "open").childNodes[0]["aria-current"], "page");
  fold.open = true;
  morph(nav, draw());
  assert.equal(nav.childNodes.at(-1), fold);
  assert.equal(fold.open, true);
  assert.deepEqual(links(fold), ["idle", "gone", "open"]);
  assert.equal(fold.childNodes[0].textContent, "Temporary (3)");
});

test("the overview shows each machine that OMS may use, and what of a cluster is out of service", async () => {
  const { overview } = await import(new URL("views.js", ui));
  const one = (name, state, off, gpus) => ({ name, state, off, gpus, looked_at: 5, last: null, tailscale: { state: "online" } });
  const machines = [one("lab", "unknown", ["partition old is closed", "n4 is down (gpu, 2 GPUs)", "n5 is down"], [{ kind: "nvidia_geforce_rtx_4070", free: 3 }, { kind: "a100", free: 0 }]), one("small", "available", []), one("closed", "disabled", ["n1 is down"])];
  answer = (path) => (path === "/gpu" ? { state: "none" } : path === "/sessions" ? { sessions: [], silent: [], others: [] } : path === "/jobs" ? { jobs: [] } : path === "/machines" ? { machines }
    : path === "/inbox" ? box([]) : path.startsWith("/usage") ? { summary: { quota: [] } } : { read_only: true, counts: { done: 0 }, inbox_total: 0, projects: [], live: [] });
  forget();
  const view = overview();
  const show = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  await until("the machines", () => show().find("machine").length === 3);
  const page = show();
  // At the top the first two, and in its row further down all of it.
  const [top, row, ...more] = page.find("off");
  assert.equal(top.href, "#/machine/lab");
  assert.match(top.textContent, /^lab: partition old is closed; n4 is down \(gpu, 2 GPUs\) and 1 more, .+ ago$/);
  assert.match(row.textContent, /^partition old is closed; n4 is down \(gpu, 2 GPUs\); n5 is down$/);
  assert.deepEqual(more, []);
  assert.ok(page.textContent.indexOf("lab: partition") < page.textContent.indexOf("Left in your plans"));
  assert.match(page.find("machine")[1].textContent, /^labMeasured \d+d agoNothing is known of it\.partition/);
  assert.match(page.textContent, /lab.*small.*1 machine not in use by OMS\./);
});

test("overview groups limits without inventing weekly data or hiding the tightest valid reading", async () => {
  const { logins } = await import(new URL("parts.js", ui));
  const limits = ["daily", "5h", "monthly", "3p-weekly", "group-weekly"].map((window, i) => ({ login: "work", window, last_used: 10 * i, last_at: 1 }));
  const names = (rows) => logins(rows, true).find("name").map((n) => n.textContent);
  assert.deepEqual(names(limits), ["group-weekly", "monthly"]);
  assert.deepEqual(names(limits.slice(0, 3)), ["monthly", "5h"]);
  limits.at(-1).resets_at = 1;
  assert.deepEqual(names(limits), ["3p-weekly", "monthly"]);
  assert.equal(logins(limits).find("window").length, 5);
});

test("the overview leads with every saved plan and a week of worker usage, even without trends", async () => {
  const { overview } = await import(new URL("views.js", ui));
  const { now } = await import(new URL("dom.js", ui));
  const at = Math.floor(now());
  const q = { login: "work", window: "weekly", last_at: at - 60, last_used: 99.75, resets_at: at + 3600 };
  const plans = [q, { ...q, window: "5h", resets_at: at }, { ...q, login: "lab", last_used: 0, resets_at: null, valid_until: at - 1 },
    { ...q, login: "else", last_used: 100, kept: true }];
  const groups = [{ key: "first", runs: 3, unmeasured: 1, input_tokens: 1250, output_tokens: 50, cached_tokens: 250, cache_read_input: 1250 },
    { key: "second", runs: 1, unmeasured: 1 }];
  for (const readings of [plans, []]) {
    forget();
    const asked = [];
    answer = (path) => {
      asked.push(path);
      if (path.startsWith("/usage")) return { plans: readings, unreported: ["other"], summary: { groups, quota: [{ ...q, login: "old" }] } };
      return { projects: [], counts: { done: 0 }, machines: [], jobs: [], items: [], sessions: [], others: [], silent: [] };
    };
    const view = overview();
    const draw = () => { begin(); const node = new Node(); node.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return node; };
    await until("quota", () => draw().textContent.includes("Remaining quota unknown: other"));
    const page = draw();
    const plan = (n) => n.find("login").flatMap((l) => l.find("window"));
    assert.equal(plan(page).length, readings.length);
    assert.ok(page.textContent.indexOf("Left in your plans") < page.textContent.indexOf("Projects"));
    const [chart] = page.find("week-chart");
    assert.deepEqual(of("dd", chart).map((el) => el.textContent), ["at least 1,250", "at least 250", "at least 50"]);
    assert.deepEqual(of("li", chart).map((el) => el.textContent), ["first3", "second1"]);
    assert.deepEqual(of("rect", chart).map((el) => [el.x, el.width]), [[0, 3], [3, 1]]);
    assert.deepEqual(asked.filter((p) => p.startsWith("/usage")), ["/usage?days=7&by=provider&plans=1"]);
    if (readings.length) {
      assert.deepEqual(page.find("login").map((n) => n.find("window").length), [2, 1, 1]);
      const [small, reset, stale, none] = plan(page);
      assert.match(small.textContent, /^weekly<1%in /);
      for (const unknown of [reset, stale]) {
        assert.match(unknown.textContent, /unknown/);
        assert.ok(!unknown.querySelector("progress"));
      }
      assert.match(none.textContent, /^weekly0%in /);
    } else assert.match(page.textContent, /No plan readings.*oms status/);
  }
});

test("jobs at work come first, and why one waits or failed can be read without a mouse", async () => {
  const job = (id, more) => ({ id, project_id: null, machine: "hub", job: "77", task: "train.sh", why: null, started_at: 1, seen_at: 2, ...more });
  answer = (path) => (path === "/jobs" ? { jobs: [job("m1", { phase: "failed", live: false, why: "never started: job 77 was cancelled before it started" }), job("m2", { phase: "queued", live: true, why: "waits: Resources" })] } : { projects: [] });
  forget();
  const view = jobs();
  const draw = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  await until("the jobs", () => draw().find("job").length === 2);
  assert.match(draw().textContent, /Not ended.*Waits: Resources.*Ended.*Never started: job 77 was cancelled/);
  const [waits, failed] = draw().find("job").map((j) => j.find("meta")[0].textContent);
  assert.match(waits, /^hubjob 77sent .*seen .*Waits: Resources$/);
  assert.match(failed, /^hubsent .*Never started/, "the number stands there once");
  assert.equal(draw().find("tile")[0].textContent, "", "a drawing, where no project is known");
});

test("the job limit distinguishes missing unfinished work from missing history", async () => {
  const row = { id: "m1", machine: "lab", job: "77", task: "train.sh", phase: "unknown", live: true, started_at: 1, seen_at: 2 };
  const data = { jobs: [row], jobs_total: 9, jobs_live: 3 };
  answer = path => path === "/jobs" ? data : { projects: [], machines: [] };
  forget();
  const view = jobs(() => {});
  const draw = () => { begin(); const page = new Node(); page.replaceChildren(...view.render().flat(9).filter(n => n instanceof Node)); settle(); return page; };
  await until("uncertain jobs count as not ended", () => /1 of 9.*2 unfinished jobs not shown/.test(draw().textContent));
  data.jobs_live = 1;
  refreshShown();
  await until("only ended history is outside the list", () => /1 of 9/.test(draw().textContent) && !/unfinished jobs not shown/.test(draw().textContent));
});

test("Usage separates saved allowances from old plan readings across periods", async () => {
  const at = Math.floor(Date.now() / 1000);
  const former = { login: "gone", window: "weekly", last_used: 20, last_at: at - 7200, resets_at: null, readings: 2, first_at: at - 7500, first_used: 10 };
  const current = { login: "lab", window: "weekly", last_used: 35, last_at: at - 10, valid_until: at + 3500, resets_at: null, kept: true };
  const paths = new Set();
  answer = path => {
    paths.add(path);
    const summary = { since: at - 86400, quota: [former], groups: [] };
    return path.endsWith("&plans=1") ? { plans: [current], unreported: ["gone"], summary } : { summary };
  };
  forget();
  const view = usage(() => {});
  const draw = () => { begin(); const page = new Node(); page.replaceChildren(...view.render().flat(9).filter(n => n instanceof Node)); settle(); return page; };
  await until("current limits", () => draw().find("login").length === 1);
  const page = draw();
  assert.doesNotMatch(page.textContent, /80%/);
  assert.match(page.find("login")[0].textContent, /lab.*65%/);
  assert.match(page.textContent, /Remaining quota unknown: gone/);
  assert.match(page.find("group")[0].textContent, /gone.*weekly.*20%/);
  button(page, "30 days").onclick();
  await until("a separate run period", () => draw().find("group").length && paths.has("/usage?days=30&by=provider"));
  assert.match(draw().find("login")[0].textContent, /65%/);
  assert.deepEqual([...paths], ["/usage?days=7&by=provider&plans=1", "/usage?days=30&by=provider"]);
});

test("tokens that runs did not report are not shown as none", async () => {
  const { tokens } = await import(new URL("parts.js", ui));
  assert.equal(tokens({ input_tokens: 10999, input_incomplete: true, output_tokens: 6 }), "at least 10,999 in, 6 out");
  const group = (key, more) => ({ key, runs: 2, succeeded: 2, failed: 0, cancelled: 0, failures: {}, median_secs: 3, input_tokens: 5, output_tokens: 6, cached_tokens: null, unmeasured: 0, verified: { yes: 0, of: 0 }, adopted: { yes: 0, of: 0 }, ...more });
  answer = () => ({ summary: { since: 1, quota: [], groups: [group("all"), group("some", { unmeasured: 1, cached_tokens: 0, cache_read_input: 5 }), group("none", { unmeasured: 2, input_tokens: 0, output_tokens: 0 }), group("partial", { input_tokens: 10999, cached_tokens: 10599, cache_read_input: 10600, input_incomplete: true })] } });
  forget();
  const view = usage(() => {});
  const draw = () => { begin(); const page = new Node(); page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node)); settle(); return page; };
  await until("the table", () => draw().find("lean").length === 1);
  const totals = draw().find("lean")[0].childNodes[1].childNodes.map((r) => r.childNodes.filter((c) => /put tokens/.test(c["data-head"])).map((c) => c.textContent).join());
  assert.deepEqual(totals, ["5,6", "at least 5,at least 6", "unknown,unknown", "at least 10,999,6"]);
  const cache = draw().find("lean")[0].childNodes[1].childNodes.map(r => r.childNodes.find(c => c["data-head"] === "Of input cached").textContent);
  assert.deepEqual(cache, ["unknown", "at least 0", "unknown", "at least 10,599"]);
  button(draw(), "All numbers").onclick();
  assert.equal(draw().find("lean").length, 0);
  assert.equal(button(draw(), "Fewer numbers")["aria-pressed"], undefined, "its words tell the state");
});

/// The page of a run or of a project beside the sessions `open`, for a login that may act unless `read_only`.
function beside(make, open, { run = null, post, read_only = false, patch = null, place = {} } = {}) {
  sent = [];
  boxes.drop();
  dialog.replaceChildren();
  dialog.open = false;
  globalThis.location = { hash: "" };
  const known = { id: "p1", name: "shop", root: "/work/shop", presence: "here", replaced: false, linked: 0, waiting: 0, ...place };
  const state = { open };
  answer = (path, init) => {
    if (init.method === "POST") return post(JSON.parse(init.body), path);
    if (path === "/sessions") return { sessions: state.open, silent: [], others: state.others ?? [] };
    if (path === "/overview") return { read_only, projects: [known] };
    if (path === "/inbox") return { items: [], total: 0 };
    if (path === "/jobs") return { jobs: [] };
    if (path.endsWith("/patch")) return patch;
    if (path.startsWith("/runs/")) return { run, project_id: "p1", report: "" };
    if (path.includes("/runs?")) return { runs: [], next: null };
    if (path.endsWith("/goals")) return { goals: [], total: 0 };
    if (path.endsWith("/changes")) return { changes: [], total: 0 };
    if (path.endsWith("/checkout")) return { checkout: null };
    if (path === "/pi") return { installed: false };
    return { project: known };
  };
  forget();
  const view = make();
  const slot = new Node();
  const page = new Node();
  const main = { querySelector: (what) => (what.includes("textarea") ? page.querySelector("textarea") : what.includes("patch") && patch ? slot : null) };
  const draw = () => {
    begin();
    page.replaceChildren(...[view.render()].flat(9).filter((n) => n instanceof Node));
    view.drawn?.(main);
    settle();
    return page;
  };
  return { view, state, draw, slot, text: () => draw().textContent, settled: async () => { for (let i = 0; i < 6; i++) { draw(); await new Promise((r) => setTimeout(r, 5)); } } };
}
const session = (more) => ({ ...chat.sessions.sessions[0], state: "idle", terminal: "shop", ...more });
/// What stands in the box of a conversation, as the tab keeps it.
const draft = (id) => JSON.parse(tab[`oms-box ${id}`] ?? "{}").draft;

test("visiting another conversation cannot evict drafts or unresolved receipts at capacity", () => {
  boxes.drop();
  try {
    const first = new boxes.Box("old-receipt", "/x", () => {});
    first.r.sent.push({ id: "held", state: "unsure", doubt: true });
    boxes.putBack();
    for (let i = 1; i < 40; i++) boxes.write(`held${i}`, `words ${i}`);
    const extra = new boxes.Box("new", "/x", () => {});
    assert.equal(extra.text(), "");
    assert.equal(first.r.sent[0]?.id, "held");
    assert.equal(boxes.handoff("new", "more"), false);
    assert.equal(boxes.move("held1", "new"), false);
    assert.equal(draft("held1"), "words 1");
    assert.equal(boxes.hasDraft("new"), false);
    boxes.write("held2", "still editable");
    assert.match(draft("held2"), /still editable/);
    new boxes.Box("held3", "/x", () => {}).discard();
    assert.equal(boxes.handoff("new", "now fits"), true);
    assert.equal(draft("new"), "now fits");
    assert.equal(first.r.sent[0]?.id, "held");
  } finally { boxes.drop(); }
});

test("recovering text preserves the attached original, destination blocks and restart protection", () => {
  boxes.drop();
  try {
    const a = new boxes.Box('closed', '/x', () => {}), b = new boxes.Box('project p', null, () => {});
    boxes.write(a.key, 'tests', 'p');
    boxes.write(b.key, 'Please run tests', 'p');
    a.r.pictures = [{ id: 'fixture' }];
    a.bindDraft('old', 'A');
    for (let i = 0; i < 2; i++) {
      assert.equal(boxes.move(a.key, b.key, 'p'), true);
      assert.equal(draft(a.key), 'tests');
      assert.equal(a.r.pictures.length, 1);
      assert.equal(b.text(), 'Please run tests\n\ntests');
    }
    boxes.write(b.key, 'Other', 'p');
    assert.equal(b.text(), 'Please run tests\n\ntests\n\nOther');
    assert.equal(boxes.move(b.key, a.key, 'p', 'new'), false);
    assert.equal(a.r.bound.boot, 'old');
    const fresh = new boxes.Box('first-visit', '/x', () => {});
    assert.equal(boxes.handoff(fresh.key, 'Follow up on run x: ', 'original', { run: true }), true);
    assert.equal(fresh.bindDraft('replacement', 'New Pi'), false, 'a restart before first draw requires explicit acceptance');
    assert.equal(fresh.r.bound.boot, 'original');
    boxes.write('full', 'x'.repeat(262144));
    assert.equal(boxes.move(b.key, 'full', 'p'), false);
    assert.equal(draft(b.key), b.text());
  } finally { boxes.drop(); }
});

test("moving a draft requires durable destination storage before clearing its source", () => {
  boxes.drop();
  try {
    boxes.write("from", "source");
    boxes.write("to", "untouched");
    globalThis.sessionStorage = {
      setItem(key, value) { if (key === "oms-box to") throw new Error("full"); tab.setItem(key, value); },
      removeItem: tab.removeItem,
    };
    assert.equal(boxes.move("from", "to"), false);
    assert.equal(draft("from"), "source");
    assert.equal(draft("to"), "untouched");
    assert.equal(new boxes.Box("to", "/x", () => {}).text(), "untouched");
    globalThis.sessionStorage = tab;
    assert.equal(boxes.move("from", "to"), true);
    assert.equal(draft("from"), undefined);
    assert.equal(draft("to"), "untouched\n\nsource");
  } finally { globalThis.sessionStorage = tab; boxes.drop(); }
});

test("a handoff appends once to the destination draft, refusing oversize text without sending", () => {
  boxes.drop();
  sent = [];
  boxes.write("next", "Keep this.");
  assert.ok(boxes.handoff("next", "New context"));
  assert.ok(boxes.handoff("next", "New context"));
  assert.equal(boxes.handoff("next", "한".repeat(90000)), false);
  assert.deepEqual([draft("next"), sent], ["Keep this.\n\nNew context", []]);
  boxes.drop();
});

test("Pi is asked about a run in its own conversation, or one of its project, and the user sends the words", async () => {
  const [own, near, far] = [session({ id: "own", project_id: "p1" }), session({ id: "near" }), session({ id: "far", project_id: "p2" })];
  const failure = { status: "failed", error: { kind: "provider_crashed", message: "it broke" } };
  const far_away = { action: "remote", remote: { machine: "lab" } };
  const offers = ["Follow up in Pi", "Ask Pi to try again", "Ask Pi what became of it"];
  for (const [more, open, word, to, words] of [
    [{ session: "own" }, [far, near, own], "Follow up in Pi", "own", "Follow up on run r1: "],
    [{ session: "gone", action: "delegate" }, [far, near], "Follow up in Pi", "near", "Follow up on run r1: "],
    [{ session: "far", ...failure }, [far, near], "Ask Pi to try again", "near", "Run r1 failed (provider crashed). Look at why and try it again."],
    [{ session: "own", ...failure }, [own], "Ask Pi to try again", "own", "Run r1 failed (provider crashed). Look at why and try it again."],
    // On another machine too, but not a second one beside a first that may be done or still there.
    [{ session: "own", ...far_away, ...failure }, [own], "Ask Pi to try again", "own", "Run r1 on lab failed (provider crashed). Look at why and try it again."],
    [{ session: "own", ...far_away, ...failure, status: "interrupted" }, [own], "Ask Pi what became of it", "own", "Run r1 on lab ended without a known result. Find out what became of it, and do not start it again before that is known."],
  ]) {
    const { view, draw, settled } = beside(() => runView("r1", "report", () => {}), open, { run: made(1, more) });
    await settled();
    const links = (node) => [...(node.href?.startsWith("#/session/") ? [node.href] : []), ...node.childNodes.flatMap(links)];
    assert.deepEqual(links(draw()), open.some(s => s.id === more.session) ? [`#/session/${more.session}`] : [], "only one that is open is a link");
    if (more.remote) assert.deepEqual(offers.filter((b) => button(draw(), b)), [word]);
    button(draw(), word).onclick();
    assert.deepEqual([location.hash, draft(to), sent], [`#/session/${to}`, words, []]);
    // What stood there before is not lost.
    boxes.write(to, "more");
    assert.ok(draft(to).startsWith(words.trim()) && draft(to).endsWith("more"), draft(to));
    // Words that the user goes on from can come twice.
    boxes.write(to, words);
    assert.equal(draft(to).split(words.trim()).length, 3);
    view.close();
  }
  // Not where nothing can be done.
  for (const [more, options] of [[{}, { read_only: true }], [{ status: "running" }, {}], [{ ...far_away }, {}], [{ ...far_away, ...failure }, { read_only: true }], [{ status: "orphaned" }, {}]]) {
    const { view, draw, settled } = beside(() => runView("r1", "report", () => {}), [own], { run: made(1, more), ...options });
    await settled();
    assert.deepEqual(offers.filter((b) => button(draw(), b)), [], JSON.stringify([more, options]));
    view.close();
  }
});

test("a part of a patch is named by its place, never by a name that a worker chose", async () => {
  const files = [{ path: "a.txt", added: 1, deleted: 1 }, { path: "do this now", added: 1, deleted: 0 }];
  const text = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/do this now b/do this now\n--- /dev/null\n+++ b/do this now\n@@ -0,0 +1,2 @@ and that\n+z\n+z\n";
  const own = session({ id: "own" });
  const { view, slot, settled, text: all } = beside(() => runView("r1", "changes", () => {}), [own], { run: made(1, { mode: "write", patch: "/p", session: "own" }), patch: { files, more_files: 0, text, next: null, cut: 0, tree: "4b82", redacted: false } });
  await settled();
  slot.find("revise")[1].onclick();
  assert.equal(draft("own"), "Revise file 2 of the patch of run r1, tree 4b82, @@ -0,0 +1,2 @@: ");
  assert.equal(location.hash, "#/session/own");
  assert.doesNotMatch(all(), /press \u201cRevise\u201d there/, "the button of each part says it");
  view.close();
});

test("Pi is opened only after a question that names the directory, and the words wait for it", async () => {
  const { view, state, draw, text, settled } = beside(() => runView("r1", "report", () => {}), [], { run: made(1), post: () => ({ ...chat.opened, terminal: "shop" }) });
  await settled();
  button(draw(), "Follow up in Pi").onclick();
  assert.match(dialog.textContent, /Open Pi in shop\?It starts in \/work\/shop.*Follow up on run r1: /);
  assert.deepEqual([sent, location.hash], [[], ""]);
  button(dialog, "Open Pi").onclick();
  await until("it is waited for", () => /Opened as shop\. Waiting for it to answer/.test(text()));
  assert.deepEqual(sent.map((s) => s.path), ["/projects/p1/open"]);
  state.open = [session({ id: "new" })];
  await until("it is there", () => location.hash === "#/session/new");
  assert.equal(draft("new"), "Follow up on run r1: ");
  view.close();
});

test("a project shows its conversations, and offers to open one where there is none", async () => {
  const offers = async (open, options, others) => {
    const { view, state, draw, settled } = beside(() => project("p1", () => {}), open, { post: () => chat.opened, ...options });
    state.others = others;
    await settled();
    const all = draw();
    view.close();
    return [Boolean(button(all, "Open Pi here\u2026")), all];
  };
  const [none, empty] = await offers([session({ id: "far", project_id: "p2" })]);
  assert.ok(none);
  assert.ok(button(empty.find('session-actions')[0], 'Open Pi here…'));
  assert.match(empty.textContent, /Pi sessionsOpen Pi here…None open\./);
  const [one, page] = await offers([session()]);
  assert.ok(!one);
  assert.deepEqual(page.find("session").map((n) => n.href), [`#/session/${ID}`]);
  assert.ok(!(await offers([], { read_only: true }))[0]);
  assert.ok(!(await offers([], { place: { presence: "gone" } }))[0]);
  assert.ok(!(await offers([], { place: { replaced: true } }))[0]);
  const [old, told] = await offers([], {}, [{ terminal: "shop", project_id: "p1" }]);
  assert.ok(!old);
  assert.match(told.textContent, /shop is not reachable from here: type \/reload in it/);
});

test("a running worker is told something, once, and only where it can take it", async () => {
  const run = made(1, { status: "running", finished_at: null, session: ID, provider: "claude", instructions: [] });
  let reply = { status: 504, error: { kind: "timeout", message: "no answer" } };
  const { view, draw, text, settled } = beside(() => runView("r1", "report", () => {}), [session()], { run, post: () => reply });
  await settled();
  const field = () => draw().querySelector("textarea");
  field().oninput({ target: { value: chat.tell.text } });
  button(draw(), "Tell it").onclick();
  await until("it is not known", () => /Not known whether it arrived\. \u201cSend again\u201d sends the same one, not a second/.test(text()));
  assert.deepEqual(Object.keys(sent[0]).filter((k) => !["path", "headers"].includes(k)).sort(), Object.keys(chat.tell).sort());
  assert.equal(sent[0].path, "/runs/r1/tell");
  reply = chat.told;
  button(draw(), "Send again").onclick();
  await until("it is told", () => /The worker took it in\./.test(text()));
  assert.deepEqual([sent.length, sent[1].id], [2, sent[0].id]);
  reply = { result: "rejected", why: "run r1 is being stopped" };
  field().oninput({ target: { value: "and this" } });
  button(draw(), "Tell it").onclick();
  await until("it is not taken", () => /run r1 is being stopped/.test(text()));
  assert.doesNotMatch(text(), /The worker took it in/, "what was settled goes with the next one");
  assert.equal(field().value, "and this");
  view.close();
  for (const [more, open] of [[{ provider: "codex" }, [session()]], [{ action: "job" }, [session()]], [{ action: "remote", remote: { machine: "lab" } }, [session()]], [{}, []], [{ status: "succeeded" }, [session()]]]) {
    const other = beside(() => runView("r1", "report", () => {}), open, { run: { ...run, ...more } });
    await other.settled();
    assert.equal(other.draw().querySelector("textarea"), null, JSON.stringify(more));
    other.view.close();
  }
});

/// The browser's speech recognition, without a microphone or a network. The test says what is heard.
class Recognition {
  static made = [];
  started = 0;
  stopped = 0;
  aborted = 0;
  heard = {};
  constructor() { Recognition.made.push(this); }
  addEventListener(name, heard) { this.heard[name] = heard; }
  removeEventListener(name) { delete this.heard[name]; }
  start() { this.started++; }
  stop() { this.stopped++; }
  abort() { this.aborted++; }
  emit(name, event = {}) { this[`on${name}`]?.(event); this.heard[name]?.(event); }
  /// All results of this recognition so far, as [words, final]; `from` is the first that changed.
  say(from, ...all) {
    this.emit("result", { resultIndex: from, results: all.map(([transcript, isFinal]) => Object.assign([{ transcript, confidence: 1 }], { isFinal })) });
  }
}
const every_node = (node, is) => [...(is(node) ? [node] : []), ...node.childNodes.flatMap((n) => every_node(n, is))];
const mics = (node) => every_node(node, (n) => n["aria-label"] === "Voice input");
const selects = (node) => every_node(node, (n) => n.nodeName === "select");
const classed = (node, name) => every_node(node, (n) => n.className?.split(" ").includes(name));
/// A page is secure and has this recognition under `name`, or none with `name` null.
function hearing(t, name = "SpeechRecognition") {
  Recognition.made = [];
  if (name) globalThis[name] = Recognition;
  globalThis.isSecureContext = true;
  t.after(() => { for (const k of ["SpeechRecognition", "webkitSpeechRecognition", "isSecureContext"]) delete globalThis[k]; });
}
/// A writable conversation with words in its box. `tap` is one press of the microphone.
async function dictating(t, name) {
  hearing(t, name);
  const page = await talking();
  t.after(page.view.close);
  page.type("typed");
  const [mic] = mics(page.draw());
  assert.ok(mic, "the composer offers voice input");
  assert.ok(mic.className.split(" ").includes("mic"));
  const tap = () => mics(page.draw())[0].onclick({ preventDefault() {} });
  const press = (word) => {
    const found = button(page.draw(), word);
    assert.ok(found, `the panel has ${word}`);
    found.onclick({ preventDefault() {} });
  };
  const running = () => Recognition.made.filter((r) => r.started);
  return { ...page, tap, press, running };
}
const quiet = () => new Promise((r) => setTimeout(r, 20));

for (const name of ["SpeechRecognition", "webkitSpeechRecognition"])
  test(`voice input with ${name} starts on one tap, adds final words once and sends nothing`, async (t) => {
    const { draw, field, tap, running } = await dictating(t, name);
    const panel = draw();
    assert.deepEqual(classed(panel, "voice"), [], "no row below the box before a tap");
    const [mic] = mics(panel);
    assert.match(mic.title, /audio may go to a speech service/i);
    assert.match(mic["aria-description"], /audio may go to a speech service/i);
    assert.deepEqual(selects(panel), [], "its language is in Reading preferences");
    for (const word of ["Start", "Stop", "Cancel"]) assert.equal(button(panel, word), undefined, word);
    await quiet();
    assert.equal(Recognition.made.length, 0, "nothing listens before the tap");

    tap();
    assert.equal(running().length, 1, "it listens within the tap itself");
    assert.ok(mics(draw())[0].className.split(" ").includes("listening"));
    assert.equal(button(draw(), "Cancel"), undefined);
    assert.deepEqual(classed(draw(), "voice"), [], "no extra row while listening");
    const [heard] = running();
    assert.deepEqual([heard.started, heard.lang], [1, "ko-KR"]);
    heard.emit("start");
    heard.say(0, ["\uc548\ub155", false]);
    assert.equal((draw(), field().value), "typed 안녕");
    assert.equal(draft(ID), "typed", "interim words are visible but not stored");
    heard.say(0, ["\uc548\ub155\ud558\uc138\uc694", true]);
    heard.say(0, ["\uc548\ub155\ud558\uc138\uc694", true]);
    assert.equal((draw(), field().value), "typed 안녕하세요");
    assert.equal(draft(ID), field().value);
    field().onkeydown({ key: "Enter", preventDefault() {} });
    assert.deepEqual(sent, [], "Enter cannot send a partial dictation");
    heard.say(1, ["\uc548\ub155\ud558\uc138\uc694", true], ["\ubc18\uac11", false]);
    tap();
    tap();
    assert.equal(heard.stopped, 1, "the second tap stops once and lets the last words come");
    heard.say(1, ["\uc548\ub155\ud558\uc138\uc694", true], ["\ubc18\uac11\uc2b5\ub2c8\ub2e4", true]);
    heard.emit("end");
    await quiet();
    draw();
    assert.match(field().value, /^typed\s+\uc548\ub155\ud558\uc138\uc694\s+\ubc18\uac11\uc2b5\ub2c8\ub2e4$/);
    assert.equal(draft(ID), field().value, "the words are kept like typed ones");
    assert.equal(running().length, 1, "it does not start again by itself");
    assert.deepEqual(classed(draw(), "voice"), [], "the row is gone when the words are in");
    assert.deepEqual(sent, []);
  });

test("voice input listens in the language that was chosen", async (t) => {
  const { tap, running } = await dictating(t);
  t.after(() => { delete document.documentElement.dataset; });
  document.documentElement.dataset = { voice: "en" }; // as Reading preferences leaves it
  tap();
  assert.equal(running()[0]?.lang, "en-US");
  tap();
  running()[0].emit("end");
});

for (const [how, leave] of [["editing the preview", (page) => page.type("typed")], ["leaving the conversation", ({ view }) => view.close()]])
  test(`no words come into the draft after ${how}`, async (t) => {
    const page = await dictating(t);
    page.tap();
    const [heard] = page.running();
    heard.emit("start");
    heard.say(0, ["discarded", false]);
    assert.equal((page.draw(), page.field().value), "typed discarded");
    leave(page);
    assert.ok(heard.aborted, "what is being heard is thrown away");
    heard.say(0, ["too late", true]);
    heard.emit("end");
    await quiet();
    page.draw();
    assert.deepEqual([page.field().value, draft(ID), sent], ["typed", "typed", []]);
  });

test("voice input is offered only in the box of a Pi session that may be written to", async (t) => {
  hearing(t);
  const reader = await talking({ read_only: true });
  await until("it is told", () => /This login only reads\./.test(reader.text()));
  assert.deepEqual(mics(reader.draw()), []);
  reader.view.close();
  const worker = beside(() => runView("r1", "report", () => {}), [session()], { run: made(1, { status: "running", finished_at: null, session: ID, provider: "claude", instructions: [] }) });
  await worker.settled();
  assert.ok(worker.draw().querySelector("textarea"));
  assert.deepEqual(mics(worker.draw()), []);
  worker.view.close();
  assert.deepEqual(Recognition.made, []);
});

test("a denied microphone is reported without the service text and a new attempt keeps the draft", async (t) => {
  const page = await dictating(t);
  page.tap();
  const [first] = page.running();
  const late = first.onresult;
  first.emit("error", { error: "not-allowed", message: "private diagnostic" });
  assert.match(page.text(), /Microphone access denied/);
  assert.doesNotMatch(page.text(), /private diagnostic/);
  page.press("Dismiss");
  assert.deepEqual(classed(page.draw(), "voice"), []);
  page.tap();
  late({ results: [Object.assign([{ transcript: "late" }], { isFinal: true })] });
  const second = page.running()[1];
  page.type("edited");
  second.say(0, ["추가", true]);
  second.emit("end");
  assert.equal((page.draw(), page.field().value), "edited 추가");
  assert.deepEqual(sent, []);
});

test("a long Pi draft counts UTF-8 and is never sent in pieces; a worker still takes 16 KiB", async (t) => {
  const page = await talking();
  t.after(() => page.view.close());
  const full = "가".repeat(87_380) + "😀";
  page.type(full + "가");
  assert.match(page.text(), /Over 256 KiB by 3 bytes/);
  page.press();
  assert.equal(page.field().value, full + "가");
  assert.deepEqual(sent, []);
  page.type(full);
  assert.match(page.text(), /0 bytes left of 256 KiB/);
  page.press();
  await until("the whole draft sent", () => sent.length === 1);
  assert.ok(sent[0].text === full);
  const run = made(1, { status: "running", finished_at: null, session: ID, provider: "claude", instructions: [] });
  const worker = beside(() => runView("r1", "report", () => {}), [session()], { run, post: () => chat.told });
  t.after(() => worker.view.close());
  await worker.settled();
  worker.draw().querySelector("textarea").oninput({ target: { value: "가".repeat(5462) } });
  assert.match(worker.text(), /Over 16 KiB by 2 bytes/);
  assert.equal(button(worker.draw(), "Tell it")["aria-disabled"], "true");
});

test("voice input respects IME composition and the message byte limit", async (t) => {
  const page = await dictating(t);
  page.tap();
  const [heard] = page.running();
  page.field().heard.compositionstart();
  heard.say(0, ["추가", true]);
  heard.say(1, ["추가", true], ["문구", true]);
  heard.emit("end");
  page.field().heard.compositionend();
  page.type("작성 중");
  await until("the last IME input and dictation", () => (page.draw(), page.field().value === "작성 중 추가 문구"));
  const long = "a".repeat(256 * 1024 - 4);
  page.type(long);
  page.tap();
  const more = page.running()[1];
  more.say(0, ["한글", true]);
  more.emit("end");
  assert.match(page.text(), /exceed 256 KiB/);
  assert.equal(page.field().value, long);
  assert.deepEqual(sent, []);
});

test("hiding the page or restarting Pi aborts voice input and drops incoming words", async (t) => {
  const page = await dictating(t);
  let hidden;
  document.addEventListener = (name, fn) => { if (name === "visibilitychange") hidden = fn; };
  document.removeEventListener = (name, fn) => { if (hidden === fn) hidden = null; };
  t.after(() => { delete document.addEventListener; delete document.removeEventListener; document.visibilityState = "visible"; });
  page.tap();
  const [first] = page.running();
  first.say(0, ["discard", false]);
  document.visibilityState = "hidden";
  hidden();
  assert.equal(first.aborted, 1);
  assert.equal(hidden, null);
  document.visibilityState = "visible";
  page.tap();
  const second = page.running()[1];
  page.state.session.boot = "different";
  await page.look();
  assert.equal(second.aborted, 1);
  assert.equal(hidden, null);
  assert.equal(draft(ID), "typed");
  assert.deepEqual(sent, []);
});

test("a stop that the speech service never finishes keeps only confirmed words", async (t) => {
  const page = await dictating(t);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  page.tap();
  const [heard] = page.running();
  heard.say(0, ["kept", true], ["not yet", false]);
  page.tap();
  t.mock.timers.tick(5000);
  assert.equal(heard.aborted, 1);
  assert.match(page.text(), /did not finish/);
  assert.equal(page.field().value, "typed kept");
  assert.deepEqual(sent, []);
});

// The fallback is useful even where the browser exposes no API.
test("a browser without speech recognition keeps the box, and nothing there can start", async (t) => {
  hearing(t, null);
  const { type, draw, field, view } = await talking();
  t.after(view.close);
  type("typed");
  const [mic] = mics(draw());
  mic.onclick();
  assert.match(draw().textContent, /not available.*keyboard/i);
  assert.deepEqual(selects(draw()), []);
  await quiet();
  assert.deepEqual([(draw(), field().value), sent], ["typed", []]);
});

test("/reload requests only this idle turn with terminal access and takes no arguments", async (t) => {
  const page = await talking({ terminal: true, post: () => ({ result: "requested" }) });
  t.after(() => page.view.close());
  page.type("/reload other"); page.press();
  assert.equal(page.field().value, "/reload other");
  assert.deepEqual(sent, []);
  page.type("/reload"); page.press();
  await until("one reload", () => sent.length === 1);
  await quiet();
  page.draw();
  const { boot, turn } = page.state.session;
  assert.deepEqual(sent, [{ path: `/sessions/${ID}/reload`, headers: { "Content-Type": "application/json", "X-OMS-Act": "1" }, boot, turn }]);
  assert.equal(page.field().value, "");
});

test("web commands stay in the conversation UI and never become a shell or a Pi message", async (t) => {
  const page = await talking();
  t.after(() => page.view.close());
  page.type("/help");
  page.press();
  assert.match(page.text(), /Web only.*\/terminal.*\/resources.*\/login/);
  assert.equal(page.field().value, "");
  for (const word of ["/reload", "/terminal ls", "!whoami", "/unknown", "/login extra", "/login --foo", "!login", "/login\nmore"]) {
    page.type(word);
    page.press();
    assert.match(page.text(), /Not sent.*\/help/);
    assert.equal(page.field().value, word);
    assert.deepEqual(classed(page.draw(), "login-panel"), []);
  }
  assert.deepEqual(sent, []);
});

test("/login opens a dismissible browser-only sign-in panel with live auth summary, safe terminal hint, copy and fallback", async (t) => {
  const prevNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  t.after(() => {
    if (prevNav) Object.defineProperty(globalThis, "navigator", prevNav);
    else delete globalThis.navigator;
  });
  let copied = [];
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (text) => { copied.push(text); } } } });

  const page = await talking({ now: { session: { ...chat.session.session, state: "idle", model: "anthropic/chat", auth: "oauth", terminal: "shop-1", signins: ["openai-codex", "meta", "--key", "not;valid"] } } });
  t.after(() => page.view.close());
  page.type("keep this draft");
  // Opening account details keeps both the draft and its pictures.
  const kept = JSON.parse(tab[`oms-box ${ID}`]);
  tab[`oms-box ${ID}`] = JSON.stringify({ ...kept, pictures: [{ id: "pic1", width: 10, height: 10 }] });
  const storedBefore = [...stored.keys()];

  button(page.draw(), "Sign in to Pi").onclick();
  const [loginNode] = classed(page.draw(), "login-panel");
  assert.ok(loginNode, "sign-in panel opens");
  assert.equal(every_node(loginNode, (n) => ["input", "textarea", "form"].includes(n.nodeName)).length, 0, "no inputs or forms");
  assert.match(loginNode.textContent, /Provider: anthropic/);
  assert.match(loginNode.textContent, /Auth: OAuth/);
  assert.match(loginNode.textContent, /oms --session shop-1/);
  assert.match(loginNode.textContent, /original host or SSH terminal \(not the web Terminal\)/);
  assert.match(loginNode.textContent, /\/login.*Sign in with an account.*\/model/);
  assert.match(loginNode.textContent, /Do not paste login codes, tokens, or callback URLs.*directly with Pi/);
  assert.doesNotMatch(loginNode.textContent, /--key|not;valid|subscription|billing|plan|paid|free/i);
  assert.equal(page.field().value, "keep this draft", "draft preserved");
  assert.equal(JSON.parse(tab[`oms-box ${ID}`]).pictures.length, 1, "pictures preserved");
  assert.deepEqual(copied, [], "clipboard untouched before explicit click");
  assert.deepEqual([...stored.keys()], storedBefore, "no localStorage written");

  // Explicit gesture copies exact '/login' literal.
  button(loginNode, "Copy /login").onclick();
  await until("copied", () => button(page.draw(), "Copied /login"));
  assert.deepEqual(copied, ["/login"]);
  assert.equal(said.textContent, "Copied /login.");

  const pick = (value) => every_node(page.draw(), (n) => n["aria-label"] === "OAuth provider")[0].onchange({ target: { value } });
  pick("openai-codex");
  button(page.draw(), "Copy /login openai-codex").onclick();
  await until("specific provider", () => button(page.draw(), "Copied /login openai-codex"));
  assert.deepEqual(copied, ["/login", "/login openai-codex"]);
  page.state.session.signins = ["meta"];
  await page.look();
  assert.doesNotMatch(classed(page.draw(), "login-panel")[0].textContent, /openai-codex/);
  pick("--key");
  // Clipboard rejection falls back gracefully.
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async () => { throw new Error("denied"); } } } });
  button(page.draw(), "Copy /login").onclick();
  await until("manual fallback on reject", () => /Clipboard unavailable\. Type \/login in Pi’s terminal\./.test(classed(page.draw(), "login-panel")[0].textContent));

  // Missing clipboard API also falls back gracefully.
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: {} });
  button(page.draw(), "Copy /login").onclick();
  await until("manual fallback without clipboard", () => /Clipboard unavailable\. Type \/login in Pi’s terminal\./.test(classed(page.draw(), "login-panel")[0].textContent));

  // Escape dismisses /help first if open, then the sign-in panel.
  page.type("/help"); page.press();
  assert.equal(classed(page.draw(), "commands").length, 1);
  assert.equal(page.view.dismiss(), true);
  assert.equal(classed(page.draw(), "commands").length, 0);
  assert.equal(classed(page.draw(), "login-panel").length, 1);
  assert.equal(page.view.dismiss(), true);
  assert.equal(classed(page.draw(), "login-panel").length, 0);
  assert.equal(page.view.dismiss(), false);

  // Exact /login typed in the box opens the panel and clears the command without POSTing.
  page.type("/login");
  page.press();
  assert.equal(classed(page.draw(), "login-panel").length, 1);
  assert.equal(page.field().value, "");
  every_node(classed(page.draw(), "login-panel")[0], (n) => n["aria-label"] === "Close")[0].onclick();
  assert.equal(classed(page.draw(), "login-panel").length, 0);

  // Read-only login can still open and dismiss the panel with zero POSTs.
  const reader = await talking({ read_only: true, now: { session: { ...chat.session.session, state: "idle", model: "openai/gpt-5", auth: "configured", terminal: "ro_1" } } });
  t.after(() => reader.view.close());
  button(reader.draw(), "Sign in to Pi").onclick();
  assert.match(classed(reader.draw(), "login-panel")[0].textContent, /Provider: openai.*Auth: configured.*oms --session ro_1/);
  assert.equal(reader.view.dismiss(), true);
  assert.equal(classed(reader.draw(), "login-panel").length, 0);
  assert.deepEqual(sent, []);
});

test("/login panel reports unknown for missing, older or stale state and omits unsafe terminal slugs", async (t) => {
  const page = await talking({ now: { session: { ...chat.session.session, state: "idle", model: "anthropic/claude", auth: "configured", terminal: "work_1" } } });
  t.after(() => page.view.close());
  page.type("/login");
  page.press();
  const text = () => classed(page.draw(), "login-panel")[0].textContent;

  for (const [patch, expectProvider, expectAuth] of [
    [{ model: "anthropic/claude", auth: "configured" }, "anthropic", "configured"],
    [{ model: "anthropic/claude", auth: "missing" }, "anthropic", "missing"],
    [{ model: "anthropic/claude", auth: null }, "anthropic", "unknown"],
    [{ model: "anthropic/claude", auth: undefined }, "anthropic", "unknown"],
    [{ model: "anthropic/claude", auth: "unexpected" }, "anthropic", "unknown"],
    [{ model: null, auth: "oauth" }, "unknown", "unknown"],
    [{ model: "qwen4", auth: "oauth" }, "unknown", "unknown"],
    [{ model: "anthropic/claude", auth: "oauth", twice: true }, "unknown", "unknown"],
  ]) {
    const next = { ...page.state.session, twice: false, ...patch };
    if (patch.auth === undefined) delete next.auth;
    page.state.session = next;
    await page.look();
    assert.match(text(), new RegExp(`Provider: ${expectProvider}.*Auth: ${expectAuth}`), JSON.stringify(patch));
  }

  // Stale (503 silent and 404 gone) must show unknown and omit oms --session.
  page.state.session = { ...page.state.session, twice: false, model: "anthropic/claude", auth: "oauth", terminal: "work_1" };
  await page.look();
  assert.match(text(), /Provider: anthropic.*Auth: OAuth.*oms --session work_1/);
  for (const err of [{ status: 503, error: { kind: "silent", message: "Pi does not answer" } }, { status: 404, error: { kind: "not_open", message: "not open" } }]) {
    page.fail(err);
    await page.look();
    assert.match(text(), /Provider: unknown.*Auth: unknown/);
    assert.doesNotMatch(text(), /oms --session/);
  }
  page.fail(null);
  page.state.session = { ...page.state.session, model: "openai-codex/gpt-5", auth: "oauth", terminal: "work_2" };
  await page.look();
  assert.match(text(), /Provider: openai-codex.*Auth: OAuth.*oms --session work_2/);

  // Unsafe terminal slugs never appear in oms --session hints.
  for (const bad of ["shop; id", "$(whoami)", "--exec=sh", "a/b", "a b", "x".repeat(65), null]) {
    page.state.session = { ...page.state.session, terminal: bad };
    await page.look();
    assert.doesNotMatch(text(), /oms --session/, String(bad));
  }
  assert.deepEqual(sent, []);
});

/// The side panel with a server that keeps a screen; `page()` is what it draws.
function panel(t, project = "p1", allowed = true) {
  let listener = null;
  document.addEventListener = (_, fn) => { listener = fn; };
  document.removeEventListener = () => { listener = null; };
  document.querySelector = () => null;
  const state = { seq: 0, screen: "$ \x1b[31mred\x1b[0m <b>", down: false };
  answer = async (path) => {
    await state.slow?.promise;
    if (state.down) throw new TypeError("no server");
    if (path === "/gpu") return { state: "none", cards: [] };
    if (path === "/resources" || path === "/resources?project=p1") return { cpus: 8, load: [1, null, 3], memory_mib: 2048, available_mib: null };
    if (["type", "paste"].includes(sent.at(-1)?.action)) state.seq++;
    const req = sent.at(-1);
    if (req?.action === "shells") return { result: "ok", shells: state.shells ?? [] };
    if (req?.action === "close") return { result: "closed", pane: req.pane };
    return { result: "ok", pane: req?.pane ?? `%${req?.slot}`, seq: state.seq, screen: state.screen, program: "shell", cols: 80, rows: 24, x: 1, y: 1 };
  };
  sent = [];
  asked = [];
  dialog.replaceChildren();
  dialog.open = false;
  const view = new Console(() => {});
  t.after(() => { view.close(); delete document.addEventListener; delete document.removeEventListener; delete document.querySelector; document.visibilityState = "visible"; });
  view.of(project);
  const page = () => view.render(allowed);
  const all = (node, name) => [...(node.nodeName === name ? [node] : []), ...node.childNodes.flatMap((n) => all(n, name))];
  const press = (text) => all(page(), "button").find((b) => b.textContent === text).onclick?.(); // one that is off has none
  const open = async () => {
    page();
    view.show("terminal");
    await until("it is open", () => view.pane && !view.busy && !view.flight);
  };
  const choose = (tab) => all(view.tabs(), "button").find((b) => b["data-tab"] === tab).onclick();
  // A restored panel is listed by the draw that follows it, not by a choice.
  const restore = () => { view.show("terminal", true); view.drawn({ querySelector: () => null }); };
  const actions = () => sent.map((s) => s.action);
  return { view, state, page, all, press, open, choose, restore, actions, type: (data) => view.type(data), hide: () => { document.visibilityState = "hidden"; listener(); } };
}

test("a saved Markdown tab and offset need the same session, terminal access and a fresh receipt", async (t) => {
  panel(t, null);
  const old = globalThis.matchMedia;
  globalThis.matchMedia = () => ({ matches: true });
  t.after(() => { globalThis.matchMedia = old; stored.delete("oms-panels"); sessionStorage.removeItem("oms-reading"); });
  const { Console: Desktop } = await import(new URL("console.js?save-docs", ui));
  const side = new Desktop(() => {}, "doc-one");
  side.of("p1");
  side.allowed = true;
  const file = { id: "abcdef", kind: "markdown", name: "private-name.md" };
  answer = () => ({ ...file, text: "## private contents" });
  await side.preview(file);
  side.selected.top = 325;
  side.leave();
  assert.doesNotMatch(sessionStorage.getItem("oms-reading"), /private/);
  const { Console: Reloaded } = await import(new URL("console.js?resume-docs", ui));
  const items = new Map([["e", { e: { kind: "assistant", files: [file] } }]]);
  const sibling = new Reloaded(() => {}, "doc-two");
  sibling.of("p1"); sibling.allowed = true;
  sibling.resumeDocs(items);
  assert.equal(sibling.open, false);
  const restored = new Reloaded(() => {}, "doc-one");
  restored.of("p1"); restored.resumeDocs(items);
  assert.equal(restored.reports.length, 0);
  restored.allowed = true;
  restored.resumeDocs(new Map());
  restored.resumeDocs(items);
  await Promise.resolve();
  assert.equal(restored.pendingDocs, true, 'finding a link later does not take over the panel');
  assert.equal(sent.filter(r => r.path === '/report').length, 1);
  assert.equal(restored.resumeDocs(items, true), true);
  restored.render(false);
  await Promise.resolve();
  assert.equal(restored.pendingDocs, false, 'revoked access cancels the queued restore');
  assert.equal(sent.filter(r => r.path === '/report').length, 1);
  restored.render(true);
  assert.equal(restored.resumeDocs(items, true), true);
  await until("restored document", () => restored.selected && !restored.pending);
  assert.equal(restored.tab, "viewer");
  assert.equal(restored.selected.page.scrollTop, 325);
  assert.equal(sent.filter((r) => r.path === "/report").length, 2);
  restored.leave();
  const again = new Reloaded(() => {}, 'doc-one');
  again.of('p1'); again.allowed = true;
  again.resumeDocs(items);
  again.show('project');
  await Promise.resolve();
  assert.equal(again.tab, 'project', 'a deliberate choice wins over auto restore');
  assert.equal(again.pendingDocs, true);
  again.close(true);
  assert.equal(again.pendingDocs, false, 'explicit close forgets deferred reports');
  assert.equal(sent.filter(r => r.path === '/report').length, 2);
});

test("desktop panel choices and widths are independent per session, never a terminal process", async (t) => {
  const old = globalThis.matchMedia;
  const storage = globalThis.localStorage;
  const wide = { matches: true };
  t.after(() => { globalThis.matchMedia = old; globalThis.localStorage = storage; stored.delete("oms-panels"); stored.delete("oms-panel"); });
  globalThis.matchMedia = () => wide;
  stored.set("oms-panel", JSON.stringify({ open: true, tab: "terminal" }));
  stored.set("oms-panels", JSON.stringify([["a", true, "unknown"], ["b", "true", "project"], null]));
  const { Console: Desktop } = await import(new URL("console.js?desktop", ui));
  panel(t, null);
  const view = new Desktop(() => {}, "one");
  view.of("a");
  assert.equal(view.open, false, "neither the old global choice nor malformed storage is restored");
  view.show("terminal");
  view.choose(465);
  const sibling = new Desktop(() => {}, "two");
  sibling.of("a");
  assert.deepEqual([sibling.open, sibling.splitWidth], [false, undefined]);
  sibling.show("project");
  sibling.choose(620);
  sibling.leave();
  view.pane = "private-pane";
  view.keys = "private-input";
  view.of("b");
  assert.deepEqual([view.open, view.pane, view.keys], [false, null, ""]);
  view.show("project");
  view.close(true);
  view.of("a");
  assert.deepEqual([view.open, view.tab, view.pane], [true, "terminal", null]);
  assert.doesNotMatch(stored.get("oms-panels"), /private/);
  view.close();
  const grouped = new Desktop(() => {}, "one");
  grouped.of("a", false);
  assert.deepEqual([grouped.open, grouped.pane], [false, null], "a split does not restore this session’s terminal");
  grouped.leave();
  const next = new Desktop(() => {}, "one");
  next.of("a");
  assert.equal(next.splitWidth, 465);
  assert.deepEqual([next.open, next.tab], [true, "terminal"], "navigation did not save a dismissal");
  next.of("b");
  assert.deepEqual([next.open, next.tab], [false, "project"]);
  wide.matches = false;
  next.of("a");
  assert.equal(next.open, false, "a restored panel never covers the conversation on a phone");
  next.of(null);
  next.show("agents");
  wide.matches = true;
  next.of("a");
  assert.deepEqual([next.open, next.tab], [true, "agents"], "explicit choice before a late project wins");
  next.of(null);
  next.show("terminal");
  next.close(true);
  next.of("a");
  const reopened = new Desktop(() => {}, "one");
  reopened.of("a");
  assert.equal(reopened.open, false, "closing before the project arrives stays closed");
  reopened.close();
  assert.deepEqual(sent, [], "restoring a terminal never launches a program");
  globalThis.localStorage = { getItem() { throw Error(); }, setItem() { throw Error(); } };
  next.show("project");
  next.of("b");
  next.of("a");
  assert.deepEqual([next.open, next.tab], [true, "project"]);
  next.close();
});

test("an explicit Terminal choice connects once when the project arrives late", async (t) => {
  const { view, page, choose, actions } = panel(t, null);
  page();
  choose("terminal");
  assert.deepEqual(actions(), []);
  view.of("p1");
  view.of("p1");
  assert.deepEqual(actions(), ["shells"]);
  await until("connected", () => view.pane && !view.busy);
  assert.deepEqual(actions(), ["shells", "open"]);
});

test("choosing Terminal opens a shell without a second click or a modal, avoids duplicate launch, and keeps distinct sequences", async (t) => {
  const { view, state, page, press, type, all, choose, actions } = panel(t);
  assert.equal(page(), null);
  state.slow = Promise.withResolvers();
  view.show("terminal");
  assert.equal(dialog.open, false);
  assert.equal(dialog.textContent, "");
  assert.equal(view.busy, true);
  const programs = all(page(), "button").filter((b) => ["Terminal 1", "Claude", "Codex", "AGY"].includes(b.textContent));
  assert.deepEqual(programs.map((b) => b.textContent), ["Terminal 1"]);
  choose("terminal");
  view.show("terminal");
  press("Terminal 1");
  press("Terminal 1");
  await view.shell(2);
  state.slow.resolve();
  state.slow = null;
  await until("it is open", () => view.pane && !view.flight && !view.busy);
  assert.deepEqual(actions(), ["shells", "open"]);
  let focused = 0;
  view.display = { focus: () => { focused++; }, paint: () => false, dispose: () => {} };
  press("Terminal 1");
  assert.equal(focused, 1);
  choose("terminal");
  await until("read again", () => !view.flight);
  assert.deepEqual(actions(), ["shells", "open", "view"], "choosing it again only reads the screen");
  assert.match(page().textContent, /host shell authority.*passwords.*login codes.*callback URLs.*host or SSH terminal for \/login/);
  assert.equal(all(page(), "input").length, 0);
  const before = sent.length;
  view.size = { cols: 110, rows: 30 };
  state.slow = Promise.withResolvers();
  const first = view.read();
  type("l"); type("s"); type("한");
  state.slow.resolve();
  await first;
  await view.read();
  type("\x1b[A"); type("\r");
  await view.read();
  assert.deepEqual([sent[1], ...sent.slice(before)].map(({ path, headers, ...body }) => body), [
    { action: "open", program: "shell", slot: 1 },
    { action: "resize", cols: 110, rows: 30, pane: "%1" },
    { action: "type", data: "ls한", pane: "%1", seq: 0 },
    { action: "type", data: "\x1b[A\r", pane: "%1", seq: 1 },
  ]);
  assert.equal(sent[0].path, "/projects/p1/terminal");
  assert.equal(view.keys, "");
  type("\x03"); type("next");
  await view.read(); await view.read();
  assert.deepEqual(sent.slice(-2).map((s) => s.data), ["\x03", "next"]);
  state.screen = "\x1b[6n";
  await view.read();
  assert.match(view.error, /Invalid terminal frame/);
});

test("discovery for a chosen Terminal connects once, and never follows a hidden, changed or logged out panel", async (t) => {
  const { view, state, page, press, all, hide, choose, actions } = panel(t);
  const begin = () => {
    page();
    state.slow = Promise.withResolvers();
    choose("terminal");
  };
  const finish = async () => {
    state.slow.resolve();
    state.slow = null;
    await until("settled", () => !view.flight && !view.busy);
  };
  const since = (before) => actions().slice(before);

  begin();
  const shell = () => all(page(), "button").find((b) => b.textContent === "Terminal 1");
  press("Terminal 1");
  assert.ok(shell().hasAttribute("disabled"));
  press("Terminal 1");
  view.show("terminal");
  await finish();
  assert.deepEqual(actions(), ["shells", "open"]);
  assert.equal(view.pane, "%1");

  view.close();
  state.shells = [{ slot: 3, pane: "a".repeat(32) }, { slot: 5, pane: "b".repeat(32) }];
  let before = sent.length;
  begin();
  await finish();
  assert.deepEqual(since(before), ["shells", "view"], "the first live shell, not a new one");
  assert.equal(view.pane, state.shells[0].pane);
  state.shells = [];

  // Away and back while the list is on its way is still one discovery.
  view.close();
  before = sent.length;
  begin();
  choose("agents");
  choose("terminal");
  await finish();
  assert.deepEqual(since(before), ["shells", "open"]);

  // A discovery that waits behind a dropped one goes out after it, once.
  view.close();
  before = sent.length;
  begin();
  view.close();
  choose("terminal");
  choose("terminal");
  assert.deepEqual(since(before), ["shells"], "one request at a time");
  await finish();
  await until("the queued discovery", () => view.pane && !view.flight && !view.busy);
  assert.deepEqual(since(before), ["shells", "shells", "open"]);

  const leaves = {
    tab: () => choose("agents"), project: () => view.of("p2"), hidden: hide,
    close: () => view.close(), logout: () => view.render(false),
  };
  for (const [name, leave] of Object.entries(leaves)) {
    for (const queued of [false, true]) {
      view.of("p1");
      view.close();
      before = sent.length;
      begin();
      if (queued) { view.close(); choose("terminal"); }
      leave();
      await finish();
      document.visibilityState = "visible";
      await new Promise((r) => setImmediate(r));
      assert.deepEqual(since(before), ["shells"], `${name}, queued: ${queued}`);
      assert.equal(view.pane, null, name);
    }
  }
});

test("a restored terminal lists only; shell tabs switch by pane id, drop unflushed input, and a choice reopens the first", async (t) => {
  const { view, state, page, press, choose, restore, actions } = panel(t);
  const pane = "a".repeat(32);
  state.shells = [{ slot: 1, pane }, { slot: 3, pane: "b".repeat(32) }];
  page();
  restore();
  await until("listed", () => view.shells && !view.busy);
  assert.deepEqual(actions(), ["shells"]);
  assert.equal(view.pane, null);
  press("Terminal 1");
  await until("shell one", () => view.pane === pane && !view.busy);
  view.type("discard");
  press("+");
  await until("new shell", () => view.pane === "%2" && !view.busy);
  assert.equal(view.keys, "");
  assert.deepEqual(view.shells.map((s) => s.slot), [1, 2, 3]);
  press("Terminal 1");
  await until("first shell again", () => view.pane === pane && !view.busy);
  press("Terminal 3");
  await until("third shell", () => view.pane === "b".repeat(32) && !view.busy);
  assert.deepEqual(sent.slice(1).map(({ path, headers, ...body }) => body), [
    { action: "view", pane }, { action: "open", program: "shell", slot: 2 }, { action: "view", pane }, { action: "view", pane: "b".repeat(32) },
  ]);
  let before = sent.length;
  choose("agents");
  choose("terminal");
  await until("read", () => !view.flight && !view.busy);
  assert.equal(view.pane, "b".repeat(32), "the selected shell stays");
  assert.deepEqual(actions().slice(before), ["view"]);
  view.close();
  before = sent.length;
  choose("terminal");
  await until("reopened", () => view.pane === pane && !view.flight && !view.busy);
  assert.deepEqual(actions().slice(before), ["shells", "view"]);
  view.of("other");
  assert.deepEqual([view.pane, view.shells, view.keys], [null, null, ""]);
});

test("a tab closes its own shell once, never by slot or by replay after a lost reply", async (t) => {
  const { view, state, page, all, open, type, actions, press } = panel(t);
  await open();
  const close = (slot) => all(page(), "button").find((b) => b["aria-label"] === `Close terminal ${slot}`).onclick;
  const old = close(1);
  state.slow = Promise.withResolvers();
  type("x");
  const write = view.read();
  const end = old();
  old();
  state.slow.resolve();
  await Promise.all([write, end]);
  assert.deepEqual(actions(), ["shells", "open", "type", "close"]);
  assert.equal(sent.at(-1).seq, 1, "wait for the write, then use its new sequence");
  assert.equal(view.open, false);
  await open();
  old();
  assert.deepEqual(actions().slice(4), ["shells", "open"], "old handler cannot close the replacement");
  state.down = true;
  await close(1)();
  assert.match(view.error, /Could not confirm terminal closure/);
  state.down = false;
  await view.read();
  assert.equal(actions().at(-1), "close", "no implicit retry on a poll");
  await press("Read the screen again");
  assert.deepEqual(actions().slice(-2), ["close", "view"]);
});

test("clipboard reads require a click and cannot arrive after typing, hiding or switching panels", async (t) => {
  const { view, page, all, open, hide } = panel(t);
  const original = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "navigator", original);
    else delete globalThis.navigator;
  });
  let reads = 0;
  const pending = Promise.withResolvers();
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: {
    readText: () => { reads++; return pending.promise; },
  } } });
  await open();
  const received = [];
  view.display = { focus() {}, paste: (value) => received.push(value), dispose() {} };
  view.slot = { contains: () => true };
  const paste = () => all(page(), "button").find((b) => b["aria-label"] === "Paste text").onclick();
  assert.equal(reads, 0);
  const first = paste();
  await paste();
  assert.equal(reads, 1, "a pending read is not repeated");
  view.type("ok");
  view.type("한".repeat(87_382), true);
  assert.equal(view.keys, "ok");
  assert.match(view.hint, /Nothing pasted/);
  assert.equal(view.error, null);
  const second = paste();
  hide();
  document.visibilityState = "visible";
  const third = paste();
  view.show("agents");
  pending.resolve("late text");
  await Promise.all([first, second, third]);
  assert.deepEqual(received, []);
  assert.equal(reads, 3);
  assert.equal(sent.length, 2);
});

test("an input without an answer is discarded and is not sent again", async (t) => {
  const { view, state, page, press, open, type } = panel(t);
  await open();
  type("make");
  state.down = true;
  await view.read();
  await until("it failed", () => view.error);
  assert.match(page().textContent, /may or may not have reached/);
  assert.equal(view.keys, "");
  type("\r");
  assert.equal(sent.length, 3);
  state.down = false;
  view.show("agents");
  view.show("terminal");
  view.drawn({ querySelector: () => null });
  assert.equal(sent.length, 3, "switching tabs does not dismiss an uncertain send");
  assert.match(page().textContent, /may or may not have reached/);
  press("Read the screen again");
  await until("read", () => !view.error);
  assert.deepEqual(sent.map((s) => s.action), ["shells", "open", "type", "view"]);
});

/// An open shell on a still clock: timers are only noted, and each look is asked for by hand.
async function paced(t) {
  const page = panel(t);
  await page.open();
  const clock = { now: 1000, delay: null };
  t.mock.method(performance, "now", () => clock.now);
  t.mock.method(globalThis, "setTimeout", (_, delay) => { clock.delay = delay; return 0; });
  const look = async () => { await page.view.read(); return clock.delay; };
  return { ...page, clock, look };
}

test("a long clipboard write stays between earlier and later keys, and is dropped on hide or failure", async (t) => {
  const { view, look, type, actions, hide, state } = await paced(t);
  const data = "한".repeat(87_381) + "!";
  type("a");
  view.type(data, true);
  type("\r");
  for (let i = 0; i < 3; i++) await look();
  assert.deepEqual(actions().slice(-3), ["type", "paste", "type"]);
  assert.ok(sent.at(-2).data === data && sent.at(-1).data === "\r");
  view.type(data, true);
  hide();
  assert.equal(view.insert, null);
  document.visibilityState = "visible";
  state.down = true;
  view.type(data, true);
  type("\r");
  await look();
  assert.ok(view.error && !view.insert && !view.keys);
});

test("a stale write frame gets one quick look without chasing a quiet or streaming screen", async (t) => {
  const { view, clock, look, type, hide } = await paced(t);
  assert.equal(await look(), 170, "without input the backoff is as before");
  type("x");
  const delays = [await look()];
  for (let i = 0; i < 7; i++) delays.push(await look());
  assert.deepEqual(delays, [10, 150, 170, 255, 340, 425, 510, 595]);
  for (let i = 0; i < 30; i++) await look();
  assert.equal(clock.delay, 1500);
  view.display = { paint: () => true, dispose() {}, focus() {} };
  clock.now += 100;
  type("y");
  const busy = [await look()];
  for (let i = 0; i < 30; i++) busy.push(await look());
  assert.deepEqual(busy, Array(31).fill(85));
  type("z");
  await look();
  hide();
  assert.deepEqual([view.idle, view.keys], [0, ""]);
});

test("keys that waited go with the answer, apart from Ctrl+C, within the write rate and between sizes", async (t) => {
  const { view, state, clock, look, type, actions } = await paced(t);
  const during = async (act) => {
    state.slow = Promise.withResolvers();
    const reading = view.read();
    act();
    state.slow.resolve();
    state.slow = null;
    await reading;
    return clock.delay;
  };
  type("a");
  assert.equal(clock.delay, 8);
  assert.equal(await during(() => { clock.now += 50; type("b"); }), 0, "queued behind a slow answer");
  assert.equal(await during(() => { clock.now += 5; type("c"); }), 15, "20 ms from one write to the next");
  clock.now += 100;
  await look();
  type("\x03");
  type("after");
  assert.equal(await during(() => { clock.now += 50; }), 20);
  await look();
  const before = actions().length;
  view.size = { cols: 90, rows: 20 };
  await during(() => { type("d"); view.size = { cols: 91, rows: 20 }; });
  await look();
  await look();
  assert.deepEqual(actions().slice(before), ["resize", "type", "resize"]);
});

test("changing panels drops unsent keys and stale views cannot revive a revoked pane", async (t) => {
  const { view, state, open, type } = panel(t);
  await open();
  type("discard");
  view.show("agents");
  assert.equal(view.keys, "");
  state.slow = Promise.withResolvers();
  view.show("terminal");
  const reading = view.flight;
  view.render(false);
  state.slow.resolve();
  await reading;
  assert.deepEqual([view.pane, view.frame, view.keys], [null, null, ""]);
  assert.deepEqual(sent.map((s) => s.action), ["shells", "open", "view"]);
});

test("a panel asks nothing while hidden or closed, and close forgets the terminal", async (t) => {
  const { view, page, open, type, hide } = panel(t);
  await open();
  type("make test\r");
  hide();
  await until("what was typed before is still sent", () => sent.at(-1).data === "make test\r");
  const before = sent.length;
  await new Promise((r) => setTimeout(r, 2100));
  view.close();
  assert.deepEqual([sent.length, view.keys, view.pane, page()], [before, "", null, null]);
  // Closed while nobody looked, it reads again when it is opened later.
  await new Promise((r) => setTimeout(r, 1000));
  document.visibilityState = "visible";
  await open();
  const opened = sent.length;
  await until("it reads the screen again", () => sent.length > opened + 1);
});

test("Agents uses just the visible session page, including on a read-only login", async (t) => {
  forget();
  const { view, all } = panel(t);
  const path = "/projects/p1/runs?session=s-1";
  const run = { session: "s-1", action: "delegate", group: "g1", provider: "sample", task: "Review", status: "running" };
  const goal = { state: "paused", objective: "Build the app", total: 3, verified: 1, max_workers: 2, turns: 4, max_turns: 7 };
  answer = (url) => url === path ? { goal, runs: [
    { ...run, id: "r1" }, { ...run, id: "r2", status: "succeeded", verified: { passed: false } },
    { ...run, id: "r3", session: "s-10", task: "Another session" }, { ...run, id: "r4", action: "remote", task: "A command" },
  ], next: "1.r2" } : { runs: [{ ...run, id: "r2", task: "Stale snapshot" }, { ...run, id: "r5", status: "cancelled" }], next: null };
  const draw = () => { begin(); const node = view.render(false, "s-1"); settle(); return node; };
  assert.equal(draw(), null);
  assert.deepEqual(asked, []);
  view.show("agents");
  const runs = () => all(draw(), "a").map((a) => a.href).filter((href) => href?.startsWith("#/run/"));
  await until("the two agents", () => runs().length === 3);
  const page = draw();
  assert.deepEqual(runs(), ["#/run/r1", "#/run/r2", "#/run/r4"], "agents first, then what was only run");
  assert.match(page.textContent, /Goal paused · 1\/3 verified · Parallel limit: 2.*Build the app.*Turns: 4\/7/);
  assert.match(page.textContent, /running.*Team g1.*check failed.*Commands.*A command/);
  assert.doesNotMatch(page.textContent, /Another session|could not be matched/);
  all(page, "button").find((b) => b.textContent === "Load more agents").onclick();
  await until("earlier page", () => draw().textContent.includes("cancelled"));
  assert.deepEqual(runs(), ["#/run/r1", "#/run/r2", "#/run/r5", "#/run/r4"]);
  assert.doesNotMatch(draw().textContent, /Stale snapshot/);
  assert.match(draw().textContent, /check failed/);
  view.close();
  assert.equal(draw(), null);
  assert.deepEqual(asked, [path, `${path}&before=1.r2`]);
  assert.deepEqual(sent, []);
});

test("a run is read in the panel, beside the conversation, and one step back leads to the list", async (t) => {
  forget();
  const { view } = panel(t);
  const run = made(1, { id: "r1", session: "s-1", status: "succeeded", provider: "sample", task: "Review" });
  answer = (path) => (path.startsWith("/projects/p1/runs") ? { runs: [run], next: null } : path === "/runs/r1" ? { run, seq: 1 } : {});
  const draw = () => { begin(); const node = view.render(false, "s-1"); settle(); return node; };
  view.show("agents");
  const press = (href, more = {}) => {
    let kept = true;
    const a = { getAttribute: () => href, dataset: { key: "r1" }, getBoundingClientRect: () => ({ top: 74 }),
      closest: (selector) => selector === "a" ? a : selector === ".console-body" ? { getBoundingClientRect: () => ({ top: 40 }) } : null };
    every_node(draw(), (n) => n.className === "inside")[0].onclick({ target: a, preventDefault: () => { kept = false; }, button: 0, ...more });
    return kept;
  };
  await until("the run", () => /Review/.test(draw().textContent));
  assert.equal(press("#/run/r1", { ctrlKey: true }), true, "another tab is the browser's");
  assert.equal(press("#/project/p1"), true, "only runs are read here");
  assert.equal(view.run, null);
  assert.equal(press("#/run/r1"), false);
  assert.deepEqual(view.returnPoint, { key: "r1", top: 34 });
  await until("it is read", () => /All agents.*Open as a page/.test(draw().textContent) && asked.includes("/runs/r1"));
  view.back();
  assert.equal(view.run, null);
  assert.equal(view.open, true);
  view.back();
  assert.equal(draw(), null);
  assert.deepEqual(sent, []);
});

test("without permission or a project no terminal is offered, and unknown resources say so", async (t) => {
  const denied = panel(t, "p1", false);
  denied.page();
  denied.view.show("terminal");
  denied.choose("terminal");
  denied.restore();
  assert.match(denied.page().textContent, /no permission/);
  assert.deepEqual(denied.all(denied.page(), "button").filter((b) => ["Terminal 1", "Claude", "Codex", "AGY"].includes(b.textContent)), []);
  await denied.view.shell(1);
  await denied.view.shell();
  assert.equal(dialog.open, false);
  denied.view.of(null);
  denied.view.show("terminal");
  assert.match(denied.view.render(true).textContent, /no project/);
  denied.choose("terminal"); // permitted now, and still without a project
  await denied.view.shell(1);
  denied.view.show("agents");
  await denied.view.shell(1);
  const shown = () => { begin(); const textContent = resources(null).filter(Boolean).map((n) => n.textContent).join(" "); settle(); return textContent; };
  await until("read", () => /1, unknown, 3/.test(shown()));
  assert.match(shown(), /This computer.*Memory.*unknown.*Swap free.*unknown of unknown.*CPU unknown, I\/O unknown/);
  assert.deepEqual(sent, []);
});

test("a project is archived and restored only after a question, and not while it is in use", async () => {
  const place = { id: "p1", name: "one", presence: "here", linked: 0, waiting: 0, archived: false };
  let open = [];
  let readOnly = false;
  answer = (path, init) => {
    if (init.method === "POST") {
      if (path.endsWith("pin")) {
        place.pinned = path.endsWith("/pin");
        return { result: place.pinned ? "pinned" : "unpinned" };
      }
      place.archived = path.endsWith("/archive");
      return { result: place.archived ? "archived" : "restored" };
    }
    if (path === "/overview") return { read_only: readOnly, projects: [] };
    if (path === "/sessions") return { sessions: open, silent: [], others: [] };
    if (path === "/inbox") return { items: [], total: 0 };
    if (path === "/jobs") return { jobs: [] };
    if (path.includes("/runs?")) return { runs: [], next: null };
    if (path.endsWith("/goals")) return { goals: [], total: 0 };
    if (path.endsWith("/changes")) return { changes: [], total: 0 };
    if (path.endsWith("/checkout")) return { checkout: null };
    return { project: { ...place } };
  };
  forget();
  sent = [];
  const view = project("p1", () => {});
  const draw = () => {
    const page = new Node();
    begin();
    page.append(...view.render().flat(9).filter((n) => n instanceof Node));
    settle();
    return page;
  };
  const offered = async (word) => {
    await until(word, () => button(draw(), word));
    return button(draw(), word);
  };

  (await offered("Archive\u2026")).onclick();
  assert.match(dialog.textContent, /Archive one\?.*No file or run is deleted and nothing is stopped/);
  button(dialog, "Go back").onclick();
  assert.deepEqual(sent, []);
  (await offered("Archive\u2026")).onclick();
  button(dialog, "Archive project").onclick();

  (await offered("Restore to the list\u2026")).onclick();
  assert.equal(sent.length, 1);
  button(dialog, "Restore project").onclick();
  await offered("Archive\u2026");
  assert.deepEqual(sent.map((s) => [s.path, s.headers["X-OMS-Act"]]), [["/projects/p1/archive", "1"], ["/projects/p1/unarchive", "1"]]);

  await (await offered("Pin project")).onclick();
  await offered("Unpin project");
  assert.match(draw().textContent, /cannot be archived while it is pinned/);
  await (await offered("Unpin project")).onclick();
  await offered("Pin project");
  assert.deepEqual(sent.slice(2).map((s) => [s.path, s.headers["X-OMS-Act"]]), [["/projects/p1/pin", "1"], ["/projects/p1/unpin", "1"]]);
  open = [{ id: "s", project_id: "p1", pid: 1, state: "idle", directory: "/work" }];
  refreshShown();
  await until("why not", () => /cannot be archived while a session is open in it/.test(draw().textContent));
  assert.equal(button(draw(), "Archive\u2026"), undefined, "a button that is off does nothing");

  readOnly = true;
  refreshShown();
  await until("nothing is offered", () => !/Project list/.test(draw().textContent));
  view.close();
});

test('the sidebar keeps a session outside known projects unless it already has a split row', async () => {
  const { sidebar } = await import(new URL('parts.js', ui));
  const { use } = await import(new URL('api.js', ui));
  const loose = { id: 'no-project', pid: 42, boot: 'loose', project_id: null, state: 'idle', name: 'Unassigned' };
  forget();
  answer = path => path === '/sessions' ? { sessions: [loose] } : { projects: [] };
  const draw = shared => {
    begin();
    const panes = new Set(shared ? use('/sessions').data?.sessions : []);
    const nav = sidebar([], null, true, loose.id, { sessionMenu: {}, panes, sharedIds: new Set([loose.id]) });
    settle();
    return nav;
  };
  await until('unassigned session', () => draw(false).find('proj-session').length === 1);
  const outside = draw(false);
  assert.equal(outside.find('proj-session')[0]['aria-current'], 'page');
  assert.equal(outside.find('session-more').length, 1);
  assert.equal(outside.find('proj-link').length, 0);
  assert.equal(draw(true).find('proj-session').length, 0);
  forget();
});

test("the sidebar nests session links with exact current state, status dots, and no nested controls", async () => {
  const { sidebar } = await import(new URL("parts.js", ui));
  const { morph } = await import(new URL("dom.js", ui));
  const projects = [
    { id: "p1", name: "alpha", root: "/work/alpha", now: { counts: { running: 1 } } },
    { id: "p2", name: "beta", root: "/work/beta" },
    { id: "p3", name: "gamma", root: "/work/gamma" },
    { id: "p4", name: "delta", root: "/work/delta" },
  ];
  const sessions = [
    { id: "s-ask", pid: 10, project_id: "p1", name: "Review PR", state: "asking", directory: "/work/alpha", last: { at: 50 } },
    { id: "s-idle", pid: 11, project_id: "p1", name: "Scratch", state: "idle", directory: "/work/alpha", last: { at: 40 } },
    { id: "s-work", pid: 20, project_id: "p2", name: "Build", state: "working", compacting: "threshold", directory: "/work/beta", last: { at: 30 } },
    { id: "s-b1", pid: 21, project_id: "p2", name: "Old 1", state: "idle", directory: "/work/beta", last: { at: 20 } },
    { id: "s-b2", pid: 22, project_id: "p2", name: "Old 2", state: "idle", directory: "/work/beta", last: { at: 10 } },
    { id: "s-g1", pid: 30, project_id: "p3", name: "Solo", state: "idle", directory: "/work/gamma" },
    { id: "s-d1", pid: 40, project_id: "p4", name: "Dormant 1", state: "idle", directory: "/work/delta", last: { at: 2 } },
    { id: "s-d2", pid: 41, project_id: "p4", name: "Dormant 2", state: "idle", directory: "/work/delta", last: { at: 1 } },
  ];
  forget();
  asked = [];
  answer = (path) => (path === "/sessions" ? { sessions, silent: [], others: [] } : { projects });
  const keyed = (node) => {
    if (node["data-key"]) node.dataset.key = node["data-key"];
    if (node.data !== undefined) node.nodeType = Node.TEXT_NODE;
    node.childNodes.forEach(keyed);
    return node;
  };
  const draw = (...args) => { begin(); const nav = keyed(sidebar(projects, ...args)); settle(); return nav; };
  await until("sessions loaded", () => draw("p1", true, "s-idle").find("proj-session").length > 0);
  assert.deepEqual([...new Set(asked)].sort(), ["/overview", "/sessions"]);

  let nav = draw("p1", true, "s-idle");
  const row = (id) => nav.childNodes.find((n) => n["data-key"] === id);

  // Project link stays clickable and never contains nested links or summaries.
  const p1Link = row("p1").childNodes[0];
  assert.deepEqual([p1Link.nodeName, p1Link.href, p1Link["aria-current"]], ["a", "#/project/p1", "true"]);
  assert.equal(every_node(p1Link, (n) => n !== p1Link && ["a", "button", "summary", "details"].includes(n.nodeName)).length, 0);
  assert.equal(row("p1").find("proj-link")[0].find("proj-runs")[0].textContent, "1");

  assert.equal(nav.find("session-more").length, 0);
  const chosen = [];
  const menus = draw("p1", true, "s-idle", { sessionMenu: { id: "s-ask", open: (s) => chosen.push(s.id) } });
  const actions = menus.childNodes.find((n) => n["data-key"] === "p1").find("session-more");
  assert.deepEqual(actions.map((action) => action["aria-expanded"]), ["true", "false"]);
  for (const action of actions) {
    assert.equal(action["aria-haspopup"], "dialog");
    action.onclick({ currentTarget: { getBoundingClientRect: () => ({}) } });
  }
  assert.deepEqual(chosen, ["s-ask", "s-idle"]);
  assert.ok(menus.find("proj-session").every((link) => !link.find("session-more").length));

  // Exact current session gets aria-current="page", siblings do not; dots use existing shape/tone tokens.
  const p1Sessions = row("p1").find("proj-session");
  assert.deepEqual(p1Sessions.map((a) => [a.href, a["aria-current"], a["data-state"]]), [
    ["#/session/s-ask", undefined, "asking"],
    ["#/session/s-idle", "page", "idle"],
  ]);
  assert.match(p1Sessions[0].find("proj-session-dot")[0].className, /\bshape\b.*\bdiamond\b.*\bwarn\b/);
  assert.match(p1Sessions[1].find("proj-session-dot")[0].className, /\bshape\b.*\bring\b.*\bstill\b/);

  // Non-active project with active session: active visible directly, 2+ idle folded in proj-sessions-more.
  assert.deepEqual(row("p2").childNodes.find((n) => n.nodeName === "ul").find("proj-session").map((a) => a.href), ["#/session/s-work"]);
  assert.match(row("p2").find("proj-session")[0].textContent, /Buildcompacting/);
  const p2More = row("p2").find("proj-sessions-more")[0];
  assert.equal(p2More.open, undefined);
  assert.equal(p2More.childNodes[0].textContent, "More sessions (2)");

  // Non-active project with 1 idle session renders directly without a 1-item disclosure.
  assert.equal(row("p3").find("proj-sessions-fold").length, 0);
  assert.deepEqual(row("p3").find("proj-session").map((a) => a.href), ["#/session/s-g1"]);

  // Non-active project with 2+ idle sessions folds by default and remembers toggle across morph/redraw.
  const p4Fold = row("p4").find("proj-sessions-fold")[0];
  assert.equal(p4Fold.open, undefined);
  assert.equal(p4Fold["data-key"], "sessions-fold:p4");
  assert.equal(p4Fold.childNodes[0].textContent, "2 idle sessions");
  p4Fold.childNodes[0].onclick({ currentTarget: p4Fold.childNodes[0] });
  p4Fold.open = true;
  morph(nav, draw("p1", true, "s-idle"));
  assert.equal(row("p4").find("proj-sessions-fold")[0], p4Fold);
  assert.equal(p4Fold.open, true);
  // Fresh render (as after navigating away and back) also recalls the unfolded state.
  assert.equal(draw("p2", false).childNodes.find((n) => n["data-key"] === "p4").find("proj-sessions-fold")[0].open, "");

  // Folding does not navigate or hide a decision. A pin changes the order, not the fold key.
  const redraw = () => { nav = draw("p1", true, "s-idle", { redraw }); };
  redraw();
  row("p1").find("proj-toggle")[0].onclick();
  assert.equal(row("p1").find("proj-toggle")[0]["aria-expanded"], "false");
  assert.equal(row("p1").find("proj-session").length, 0);
  assert.match(row("p1").find("proj-status")[0].title, /1 asking.*1 run/);
  assert.match(row("p1").find("proj-runs")[0].title, /1 run in this project.*Excludes queued work and Pi sessions/);
  assert.deepEqual(JSON.parse(stored.get("oms-projs-collapsed")), ["p1"]);
  projects[1].pinned = true;
  button(nav, "Collapse all").onclick();
  assert.equal(nav.find("proj-session").length, 0);
  assert.equal(nav.find("proj-link")[0].href, "#/project/p2");
  assert.match(row("p2").find("proj-status")[0].title, /1 compacting/);
  button(nav, "Current only").onclick();
  assert.equal(nav.find("proj-session").length, 2);
  assert.equal(row("p1").find("proj-session")[1]["aria-current"], "page");
  button(nav, "Collapse all").onclick();
  button(nav, "Expand all").onclick();
  assert.equal(nav.find("proj-session").length, sessions.length);
  assert.equal(stored.get("oms-projs-collapsed"), "[]");

  // Active projects include decisions and jobs without an open chat. Filtering doesn't change folds.
  projects.push({ id: "quiet", name: "Quiet" }, { id: "wait", name: "Review", waiting: 1 },
    { id: "job", name: "Job", now: { counts: { running: 1 } } });
  redraw();
  button(nav, "Active").onclick();
  assert.equal(row("quiet"), undefined);
  assert.ok(row("wait") && row("job") && row("p1"));
  assert.equal(nav.find("projs-filter")[0]["aria-pressed"], "true");
  button(nav, "Active").onclick();
  assert.ok(row("quiet"));
  assert.equal(stored.get("oms-projs-collapsed"), "[]");
  projects.splice(-3);

  // Legacy 3-arg call never guesses a current session.
  const legacy = draw("p1", true);
  assert.equal(legacy.find("proj-session").filter((a) => a["aria-current"] === "page").length, 0);
});

test("sidebar session titles avoid raw ids/paths, sanitize text, keep duplicate-ID PIDs distinct, and bound DOM", async () => {
  const { sidebar } = await import(new URL("parts.js", ui));
  const projects = [
    { id: "p1", name: "shop", root: "/work/shop" },
    { id: "p2", name: "many", root: "/work/many" },
  ];
  const uuid = "0199aa00-0000-7000-8000-000000000099";
  const many = Array.from({ length: 20 }, (_, i) => ({
    id: `m-${i}`, pid: 500 + i, project_id: "p2", name: `Task ${i}`, state: "idle", last: { at: 100 - i },
  }));
  const sessions = [
    { id: uuid, pid: 101, project_id: "p1", name: null, terminal: "shop", directory: "/secret/work/shop", state: "busy", last: { text: "Check **deploy** [docs](https://a.example) now", at: 90 } },
    { id: "s-term", pid: 102, project_id: "p1", name: "   ", terminal: "auth-pane", directory: "/secret/work/shop", state: "idle", last: null },
    { id: "s-plain", pid: 103, project_id: "p1", name: null, terminal: "shop", directory: "/secret/work/shop", state: "weird_state", last: null },
    { id: "s-dirty", pid: 104, project_id: "p1", name: "\x1b[31mhi\x1b[0m\u202e", state: "working", last: { at: 80 }, doing: { name: "bash", args: "command: cargo test\ntimeout: 5" } },
    { id: "dup", pid: 201, project_id: "p1", name: "Shared", state: "working", last: { at: 70 } },
    { id: "dup", pid: 202, project_id: "p1", name: "Shared", state: "working", last: { at: 60 } },
    ...many,
  ];
  forget();
  answer = (path) => (path === "/sessions" ? { sessions, silent: [], others: [] } : { projects });
  const draw = (...args) => { begin(); const nav = sidebar(projects, ...args); settle(); return nav; };
  await until("sessions loaded", () => draw("p1").find("proj-session").length > 0);

  const nav = draw("p1", false);
  const p1 = nav.childNodes.find((n) => n["data-key"] === "p1");
  const p1Links = p1.find("proj-session");
  const byHref = (id) => p1Links.filter((a) => a.href === `#/session/${id}`);

  // Readable fallbacks with no raw IDs or directory paths, and cleaned text.
  assert.equal(byHref(uuid)[0].find("proj-session-title")[0].textContent, "Check deploy docs now");
  assert.doesNotMatch(byHref(uuid)[0].textContent, new RegExp(`${uuid}|/secret/work`));
  assert.equal(byHref("s-term")[0].find("proj-session-title")[0].textContent, "auth-pane");
  assert.equal(byHref("s-plain")[0].find("proj-session-title")[0].textContent, "Conversation");
  assert.equal(byHref("s-dirty")[0].find("proj-session-title")[0].textContent, "hi<U+202E>Run cargo test");
  assert.match(byHref("dup")[0].textContent, /working$/, "between two steps it only works");

  // Duplicate same ID with different PIDs: not merged, no fabricated PID route, distinct data-keys and PID meta.
  const dups = byHref("dup");
  assert.equal(dups.length, 2);
  assert.deepEqual(dups.map((a) => a.href), ["#/session/dup", "#/session/dup"]);
  assert.deepEqual(dups.map((a) => a.parentNode["data-key"]), ["session:dup:201", "session:dup:202"]);
  assert.deepEqual(dups.map((a) => a.find("proj-session-meta")[0].textContent), ["PID 201", "PID 202"]);

  // Bounded DOM on project with 20 idle sessions while preserving exact currentSessionId in direct list.
  const navMany = draw("p2", true, "m-18");
  const p2 = navMany.childNodes.find((n) => n["data-key"] === "p2");
  assert.equal(p2.find("proj-session").length, 12);
  const directLinks = p2.childNodes.find((n) => n.nodeName === "ul").find("proj-session");
  assert.ok(directLinks.some((a) => a.href === "#/session/m-18" && a["aria-current"] === "page"));
  const cap = p2.find("proj-sessions-all")[0];
  assert.deepEqual([cap.href, cap.textContent], ["#/project/p2", "8 more on project page"]);
});

test("project page always offers New session for an eligible active project, with Open Pi permissions", async () => {
  const check = async (open, options = {}, others = [], draftText = "") => {
    const { view, state, draw, settled } = beside(() => project("p1", () => {}), open, { post: () => chat.opened, ...options });
    state.others = others;
    if (draftText) boxes.write("project p1", draftText);
    await settled();
    const all = draw();
    view.close();
    return { open: Boolean(button(all, "Open Pi here\u2026")), fresh: Boolean(button(all, "New session\u2026")) };
  };
  assert.deepEqual(await check([]), { open: true, fresh: false });
  assert.deepEqual(await check([session()]), { open: false, fresh: true });
  assert.deepEqual(await check([], {}, [{ terminal: "shop", project_id: "p1" }]), { open: false, fresh: true });
  assert.deepEqual(await check([], {}, [], "Draft words"), { open: false, fresh: true });
  assert.deepEqual(await check([], { read_only: true }), { open: false, fresh: false });
  assert.deepEqual(await check([session()], { read_only: true }), { open: false, fresh: false });
  assert.deepEqual(await check([], { place: { presence: "gone" } }), { open: false, fresh: false });
  assert.deepEqual(await check([], { place: { replaced: true } }), { open: false, fresh: false });
  assert.deepEqual(await check([session()], { place: { archived: true } }), { open: false, fresh: false });
  assert.equal((await check([], { place: { archived: true } })).fresh, false);
});

test("New session asks first, sends {fresh:true}, preserves {} reuse, and navigates only to its exact same-project session", async () => {
  // Default Open Pi still sends {}.
  const reuse = beside(() => project("p1", () => {}), [], { post: () => ({ result: "opened", terminal: "shop" }) });
  await reuse.settled();
  button(reuse.draw(), "Open Pi here\u2026").onclick();
  button(dialog, "Open Pi").onclick();
  await until("reuse sent", () => sent.length === 1);
  assert.deepEqual(sent[0], { path: "/projects/p1/open", headers: { "Content-Type": "application/json", "X-OMS-Act": "1" } });
  reuse.view.close();

  // New session confirms before posting, sends {fresh:true}, ignores existing/other-project sessions, and opens the exact match.
  const existing = session({ id: "old", terminal: "shop", project_id: "p1" });
  const wrongProject = session({ id: "other-proj", terminal: "shop-2", project_id: "p2" });
  const page = beside(() => project("p1", () => {}), [existing, wrongProject], { post: () => ({ result: "opened", terminal: "shop-2" }) });
  await page.settled();
  button(page.draw(), "New session\u2026").onclick();
  assert.ok(dialog.open);
  assert.match(dialog.textContent, /Start a new Pi session in shop\?.*\/work\/shop/);
  assert.deepEqual([sent, location.hash], [[], ""]);
  button(dialog, "Go back").onclick();
  assert.ok(!dialog.open);
  assert.deepEqual(sent, []);

  button(page.draw(), "New session\u2026").onclick();
  button(dialog, "Start new session").onclick();
  await until("waiting for fresh terminal", () => /Started as shop-2\. Waiting for it to answer/.test(page.text()));
  assert.deepEqual(sent, [{ path: "/projects/p1/open", headers: { "Content-Type": "application/json", "X-OMS-Act": "1" }, fresh: true }]);
  assert.equal(location.hash, "", "never navigates to existing or other-project session");

  page.state.open = [existing, session({ id: "fresh-2", terminal: "shop-2", project_id: "p1" })];
  await until("navigated to fresh session", () => location.hash === "#/session/fresh-2");
  assert.equal(sent.length, 1, "never retries creation");
  page.view.close();
});

test('a reused terminal cannot redirect a waiting project draft to another project or ambiguous Pi', async () => {
  for (const dest of [{ project_id: 'p2' }, { project_id: null }, { project_id: 'p1', twice: true }, { project_id: 'p1' }]) {
    const page = beside(() => project('p1', () => {}), [], { post: () => ({ result: 'already', terminal: 'shop' }) });
    boxes.write('project p1', 'Review the layout');
    await page.settled();
    button(page.draw(), 'Open Pi with this…').onclick();
    page.state.open = [session({ id: 'candidate', ...dest })];
    button(dialog, 'Open Pi').onclick();
    const valid = dest.project_id === 'p1' && !dest.twice;
    await until('destination checked', () => valid ? location.hash : /No conversation for this project|more than one conversation/.test(page.text()));
    assert.deepEqual([draft('project p1'), draft('candidate'), location.hash, sent.length], valid
      ? [undefined, 'Review the layout', '#/session/candidate', 1] : ['Review the layout', undefined, '', 1]);
    page.view.close();
  }
});

test("Opening.fresh handles already, missing, duplicate, closed, and timeout without retrying or mis-navigating", async (t) => {
  const { Opening } = await import(new URL("act.js", ui));
  const proj = { id: "p1", name: "shop", root: "/work/shop" };
  const existing = session({ id: "old", terminal: "shop", project_id: "p1" });

  // already: refuses to navigate to reused terminal and does not retry.
  {
    const navigated = [];
    const page = beside(() => project("p1", () => {}), [existing], { post: () => ({ result: "already", terminal: "shop" }) });
    await page.settled();
    const opening = new Opening("p1", () => {});
    opening.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("already reported", () => opening.said?.tone === "warn");
    assert.match(opening.said.text, /No new session was started: shop was already open/);
    assert.deepEqual([navigated, sent.length], [[], 1]);
    opening.close();
    page.view.close();
  }

  // missing: reply without a terminal name warns and does not navigate or retry.
  {
    const navigated = [];
    const page = beside(() => project("p1", () => {}), [existing], { post: () => ({ result: "opened", terminal: "  " }) });
    await page.settled();
    const opening = new Opening("p1", () => {});
    opening.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("missing reported", () => opening.said?.tone === "warn");
    assert.match(opening.said.text, /did not say which terminal/);
    assert.deepEqual([navigated, sent.length], [[], 1]);
    opening.close();
    page.view.close();
  }

  // duplicate: two same-project conversations on the new terminal, mixed-project on the same terminal, or one marked twice.
  for (const open of [
    [existing, session({ id: "a", terminal: "shop-2", project_id: "p1" }), session({ id: "b", terminal: "shop-2", project_id: "p1" })],
    [existing, session({ id: "a", terminal: "shop-2", project_id: "p1" }), session({ id: "b", terminal: "shop-2", project_id: "p2" })],
    [existing, session({ id: "a", terminal: "shop-2", project_id: "p1", twice: true })],
  ]) {
    const navigated = [];
    const page = beside(() => project("p1", () => {}), open, { post: () => ({ result: "opened", terminal: "shop-2" }) });
    await page.settled();
    const opening = new Opening("p1", () => {});
    opening.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("duplicate reported", () => opening.said?.tone === "warn");
    assert.match(opening.said.text.map((x) => (typeof x === "string" ? x : x.textContent)).join(""), /more than one conversation answers there.*oms --session shop-2/);
    assert.deepEqual([navigated, sent.length], [[], 1]);
    opening.close();
    page.view.close();
  }

  // closed: closing during POST or during polling stops work and never navigates.
  {
    const gate = Promise.withResolvers();
    const navigated = [];
    const page = beside(() => project("p1", () => {}), [session({ id: "fresh-2", terminal: "shop-2", project_id: "p1" })], {
      post: async () => { await gate.promise; return { result: "opened", terminal: "shop-2" }; },
    });
    await page.settled();
    const opening = new Opening("p1", () => {});
    opening.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("post in flight", () => sent.length === 1);
    asked = [];
    opening.close();
    gate.resolve();
    await new Promise((r) => setTimeout(r, 30));
    assert.deepEqual(navigated, []);
    assert.equal(asked.filter((p) => p === "/sessions").length, 0, "does not poll after close");
    page.view.close();

    // Closed during polling.
    const polling = beside(() => project("p1", () => {}), [existing], { post: () => ({ result: "opened", terminal: "shop-2" }) });
    await polling.settled();
    const opening2 = new Opening("p1", () => {});
    opening2.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("polling started", () => /Waiting for it to answer/.test(opening2.busy?.text ?? ""));
    opening2.close();
    polling.state.open = [existing, session({ id: "fresh-2", terminal: "shop-2", project_id: "p1" })];
    await new Promise((r) => setTimeout(r, 30));
    assert.deepEqual(navigated, []);
    polling.view.close();
  }

  // timeout: polling expires without navigating to existing session, and 504 server timeout warns without retrying.
  {
    const realTimeout = globalThis.setTimeout;
    globalThis.setTimeout = (fn, ms, ...rest) => realTimeout(fn, ms === 1000 ? 0 : ms, ...rest);
    t.after(() => { globalThis.setTimeout = realTimeout; });

    const navigated = [];
    const page = beside(() => project("p1", () => {}), [existing], {
      post: () => ({ result: "opened", terminal: "shop-2" }),
    });
    await page.settled();
    const opening = new Opening("p1", () => {});
    opening.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("polling timed out", () => opening.said?.tone === "warn");
    assert.match(opening.said.text.map((x) => (typeof x === "string" ? x : x.textContent)).join(""), /Started as shop-2\. It does not answer yet.*oms --session shop-2/);
    assert.deepEqual([navigated, sent.length], [[], 1]);
    opening.close();
    page.view.close();

    // Server 504 timeout on POST /open.
    const slow = beside(() => project("p1", () => {}), [existing], {
      post: () => ({ status: 504, error: { kind: "timeout", message: "tmux does not answer; Pi may have been opened all the same" } }),
    });
    await slow.settled();
    const opening504 = new Opening("p1", () => {});
    opening504.fresh(proj, (s) => navigated.push(s));
    button(dialog, "Start new session").onclick();
    await until("504 reported", () => opening504.said?.tone === "warn");
    assert.match(opening504.said.text, /tmux does not answer/);
    assert.deepEqual([navigated, sent.length], [[], 1]);
    opening504.close();
    slow.view.close();
  }
});

test("long and many-line outgoing user messages collapse to a plain-text preview and expand on demand", async () => {
  const longText = `<b>raw</b> **md** ${"alpha beta ".repeat(35)}TAIL_SENTINEL`;
  const multiLine = "line 1\nline 2\nline 3\nline 4\nline 5\nLINE_SIX_TAIL";
  const shortText = "line 1\nline 2\nline 3\nline 4";
  const cutText = `${"part ".repeat(70)}CUT_HEAD`;
  const expandedCalls = [];
  const entries = [
    { id: "u-short", at: 1, kind: "user", text: shortText, cut: 0, images: 0 },
    { id: "u-long", at: 2, kind: "user", text: longText, cut: 0, images: 0 },
    { id: "u-lines", at: 3, kind: "user", text: multiLine, cut: 0, images: 0 },
    { id: "u-cut", at: 4, kind: "user", text: cutText, cut: 4096, images: 0 },
    { id: "a-long", at: 5, kind: "assistant", text: `${"assistant ".repeat(50)}\n\n${"again ".repeat(50)}`, cut: 0, images: 0 },
  ];
  const { slot, state, look, draw, view } = await talking({
    now: {
      entries,
      session: { ...chat.session.session, state: "asking", asks: { kind: "confirm", title: "Approve" }, confirmation: { id: "q1", title: "Approve", message: "confirm ".repeat(50) } },
    },
    expand: (path) => {
      expandedCalls.push(path);
      return expandedCalls.length === 1 ? { text: `${cutText} FETCHED_FULL`, cut: 0 } : { status: 502, error: { kind: "failed" } };
    },
  });
  const page = draw();

  // Short user message, assistant message, and confirmation stay uncollapsed.
  const users = slot.find("user");
  assert.equal(users.length, 4);
  assert.equal(users[0].find("words-toggle").length, 0);
  assert.equal(users[0].find("words")[0].textContent, shortText);
  assert.equal(slot.find("assistant")[0].find("words-toggle").length, 0);
  assert.equal(slot.find("assistant")[0].find("report")[0].textContent.replace(/\s/g, ""), "assistant".repeat(50) + "again".repeat(50), "a long reply is its words alone");
  assert.deepEqual(buttons(slot.find("assistant")[0].find("report")[0]), []);
  assert.equal(page.find("question")[0].find("words-toggle").length, 0);

  // Long and many-line user bubbles start collapsed with cheap plain-text previews (tails not in DOM).
  for (const [node, tail] of [[users[1], "TAIL_SENTINEL"], [users[2], "LINE_SIX_TAIL"], [users[3], "CUT_HEAD"]]) {
    const words = node.find("words")[0];
    const toggle = node.find("words-toggle")[0];
    assert.ok(!words.textContent.includes(tail), `collapsed preview omits ${tail}`);
    assert.ok(words.textContent.endsWith("\u2026"));
    assert.equal(words.className, "words");
    assert.equal(words.hasAttribute("tabindex"), false);
    assert.equal(toggle.type, "button");
    assert.equal(toggle["aria-expanded"], "false");
    assert.equal(toggle.textContent, "Show more");
  }
  // Plain text only: no HTML or Markdown elements inside user words.
  assert.equal(of("b", users[1].find("words")[0]).length, 0);
  assert.equal(of("strong", users[1].find("words")[0]).length, 0);
  assert.match(users[1].find("words")[0].textContent, /^<b>raw<\/b> \*\*md\*\*/);
  assert.deepEqual(expandedCalls, []);

  // Expand long bubble: full text appears, scroller class & keyboard tabindex set.
  const longWords = users[1].find("words")[0];
  const longToggle = users[1].find("words-toggle")[0];
  longToggle.onclick();
  assert.equal(longWords.textContent, longText);
  assert.equal(longWords.className, "words expanded");
  assert.equal(longWords.tabindex, "0");
  assert.equal(longToggle["aria-expanded"], "true");
  assert.equal(longToggle.textContent, "Show less");

  // Stable across redraws when new entries arrive.
  state.entries = [...state.entries, { id: "a-next", at: 6, kind: "assistant", text: "noted", cut: 0, images: 0 }];
  await look();
  draw();
  assert.equal(slot.find("user")[1], users[1]);
  assert.equal(longWords.textContent, longText);
  assert.equal(longToggle["aria-expanded"], "true");
  assert.equal(users[2].find("words-toggle")[0]["aria-expanded"], "false");

  // Collapse again: full text removed from DOM and tabindex cleared.
  longToggle.onclick();
  assert.ok(!longWords.textContent.includes("TAIL_SENTINEL"));
  assert.equal(longWords.className, "words");
  assert.equal(longWords.hasAttribute("tabindex"), false);
  assert.equal(longToggle["aria-expanded"], "false");
  assert.equal(longToggle.textContent, "Show more");

  const cutToggle = users[3].find("words-toggle")[0];
  await cutToggle.onclick();
  assert.deepEqual(expandedCalls, [`/sessions/${ID}?expand=u-cut&boot=${state.session.boot}`]);
  assert.match(users[3].find("words")[0].textContent, /FETCHED_FULL$/);
  await cutToggle.onclick();
  assert.doesNotMatch(users[3].textContent, /FETCHED_FULL/);
  assert.equal(expandedCalls.length, 1);
  await cutToggle.onclick();
  assert.match(users[3].textContent, /CUT_HEAD.*Only a preview/);

  view.close();
});

test("pending .mine bubbles collapse long outgoing text, survive redraws without persisting state, and keep retry/recovery intact", async () => {
  const longMine = `<b>pending</b> ${"word ".repeat(80)}MINE_TAIL`;
  const { type, press, state, look, draw, field, view } = await talking();
  type(longMine);
  press();
  await until("pending bubble shown", () => draw().find("mine").length === 1 && field().value === "");

  const mineNode = () => draw().find("mine")[0];
  assert.ok(!mineNode().find("words")[0].textContent.includes("MINE_TAIL"));
  assert.equal(mineNode().find("words")[0].hasAttribute("tabindex"), false);
  assert.equal(mineNode().find("words-toggle")[0]["aria-expanded"], "false");
  assert.equal(mineNode().find("words-toggle")[0].textContent, "Show more");
  assert.match(mineNode().textContent, /Not known whether it arrived\.|Pi has it\./);

  // Expand pending .mine bubble and confirm state survives redraws and state transitions.
  mineNode().find("words-toggle")[0].onclick();
  assert.equal(mineNode().find("words")[0].textContent, longMine);
  assert.equal(mineNode().find("words")[0].className, "words expanded");
  assert.equal(mineNode().find("words")[0].tabindex, "0");
  assert.equal(mineNode().find("words-toggle")[0]["aria-expanded"], "true");
  assert.equal(mineNode().find("words-toggle")[0].textContent, "Show less");

  // Transition to handed, then lost: expanded state survives, status/failure notes and recovery button stay intact.
  state.sent = [{ id: sent[0].id, state: "handed", why: null, queued: false, entry: null }];
  await look();
  assert.equal(mineNode().find("words")[0].textContent, longMine);
  assert.equal(mineNode().find("words-toggle")[0]["aria-expanded"], "true");
  assert.match(mineNode().textContent, /Pi has it\./);

  state.sent = [{ id: sent[0].id, state: "lost", why: "Pi could not store it", queued: false, entry: null }];
  await look();
  assert.equal(mineNode().find("words")[0].textContent, longMine);
  assert.equal(mineNode().find("words-toggle")[0]["aria-expanded"], "true");
  assert.match(mineNode().textContent, /Not delivered: Pi could not store it\./);
  assert.ok(button(mineNode(), "Back into the box"));

  // No expanded UI state is persisted in sessionStorage; a fresh Box starts collapsed.
  const persisted = tab[`oms-box ${ID}`];
  assert.ok(persisted && !persisted.includes('"open"'));
  const fresh = new boxes.Box(ID, `/sessions/${ID}/send`, () => {}, { twice: true });
  const freshMine = fresh.messages()[0];
  assert.equal(freshMine.find("words-toggle")[0]["aria-expanded"], "false");
  assert.ok(!freshMine.find("words")[0].textContent.includes("MINE_TAIL"));

  // Collapse again and verify "Back into the box" restores the full text into the draft.
  mineNode().find("words-toggle")[0].onclick();
  assert.ok(!mineNode().find("words")[0].textContent.includes("MINE_TAIL"));
  assert.equal(mineNode().find("words-toggle")[0]["aria-expanded"], "false");
  button(mineNode(), "Back into the box").onclick();
  assert.equal((draw(), field().value), longMine);
  assert.equal(draw().find("mine").length, 0);

  view.close();
});

test("a push is told in the language of the browser", async () => {
  const source = readFileSync(new URL("../crates/oms-cli/src/web/ui/push-worker.js", import.meta.url), "utf8");
  for (const [language, begins] of [["ko-KR", "Pi에 새 소식"], ["en-US", "Pi has an update"]]) {
    const heard = {}, shown = [];
    const self = { addEventListener: (name, f) => { heard[name] = f; }, registration: { showNotification: async (title, { body }) => shown.push(title, body) } };
    new Function("self", "navigator", source)(self, { language });
    await new Promise((done) => heard.push({ waitUntil: (all) => all.then(done) }));
    assert.equal(shown[0], "OMS");
    assert.ok(shown[1].startsWith(begins), shown[1]);
  }
});

test("quick switch includes CLI chats and terminal apps", async (t) => {
  const { quickSwitch } = await import(new URL("parts.js", ui));
  const before = globalThis.location;
  t.after(() => { globalThis.location = before; });
  globalThis.location = { hash: "#/" };
  const modal = new Node();
  const ref = "a".repeat(24);
  const termRef = "b".repeat(24);
  quickSwitch(modal, [], [{ id: "p1", name: "App" }], [], null, {
    programs: [
      { project: "p1", program: "claude", reference: ref, title: "API work", state: "working", direct: true },
      { project: "p1", program: "codex", reference: termRef, title: "Fix tests", state: "idle", terminal: true },
    ],
  });
  const input = modal.querySelector("input");
  const filter = (q) => { input.value = q; input.oninput(); return modal.find("destination").map((n) => n.textContent); };
  assert.equal(filter("claude api").length, 1);
  input.onkeydown({ key: "Enter", preventDefault() {} });
  assert.equal(location.hash, `#/chat/p1/claude/${ref}`);
  filter("codex fix");
  input.onkeydown({ key: "Enter", preventDefault() {} });
  assert.equal(location.hash, `#/cli/p1/codex/${termRef}`);
});

test("project board renders unified notes, claims, conflicts and releases a claim", async () => {
  const { projectBoard } = await import(new URL("workspace.js", ui));
  forget();
  sent = [];
  let claims = [
    { path: "src/a.rs", owner: "codex-1", program: "codex", label: "codex" },
    { path: "src/a.rs", owner: "claude-1", program: "claude", label: "claude" },
  ];
  answer = (path, init) => {
    if (init.method === "POST" && path.endsWith("/direct")) {
      const body = JSON.parse(init.body);
      if (body.release) claims = claims.filter((c) => !(c.owner === body.release.owner && body.release.files.includes(c.path)));
      return {
        notes: [{ id: "n".repeat(32), program: "codex", target: "claude", at: 100, text: "Check tests" }],
        claims,
        conflicts: claims.length >= 2 ? claims : [],
        participants: [{ owner: "codex-1", program: "codex", label: "codex" }],
        live_runs: [],
      };
    }
    return { sessions: [] };
  };
  projectBoard("p1", () => true, null);
  await until("board loaded", () => dialog.textContent.includes("Check tests"));
  assert.match(dialog.textContent, /Codex → Claude Code/);
  assert.match(dialog.textContent, /File claim conflicts/);
  assert.match(dialog.textContent, /src\/a\.rs/);
  const releaseBtn = dialog.find("board-claim-row")[0].children.find((n) => n.nodeName === "button" && n.textContent === "Release");
  assert.ok(releaseBtn);
  releaseBtn.onclick();
  await until("claim released", () => sent.some((s) => s.release?.owner === "codex-1"));
  await until("conflict cleared", () => !dialog.textContent.includes("File claim conflicts"));
});

test("console board tab mounts shared board view, reacts to notifyBoard, and cleans up on tab switch and close", async (t) => {
  const { notifyBoard } = await import(new URL("workspace.js", ui));
  document.addEventListener = () => {};
  document.removeEventListener = () => {};
  t.after(() => { delete document.addEventListener; delete document.removeEventListener; });
  forget();
  let version = 1;
  answer = (path, init) => {
    if (init.method === "POST" && path.endsWith("/direct")) {
      return {
        notes: [{ id: "m".repeat(32), program: "agy", target: "all", at: 200, text: `Board v${version}` }],
        claims: [],
        conflicts: [],
        participants: [],
        live_runs: [],
      };
    }
    return { sessions: [] };
  };
  const view = new Console(() => {}, "s-board");
  view.of("p1");
  view.show("board");
  const root = view.render(true, "s-board", false);
  const slot = root.querySelector('[data-slot="board"]') ?? root.find("board-slot")[0];
  assert.ok(slot, "board slot should be rendered");
  view.drawn({ querySelector: (sel) => (sel === ".console-body" ? { querySelector: (s) => (s === '[data-slot="board"]' ? slot : null) } : null) });
  await until("docked board loaded", () => slot.textContent.includes("Board v1"));
  version = 2;
  notifyBoard();
  await until("docked board refreshed", () => slot.textContent.includes("Board v2"));

  // Switching to another tab disposes the boardView so returning creates a fresh live listener.
  view.show("agents");
  view.drawn({ querySelector: (sel) => (sel === ".console-body" ? { querySelector: () => null } : null) });
  assert.equal(view.boardView, null);
  version = 3;
  notifyBoard();
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(!slot.textContent.includes("Board v3"), "hidden board view must stop listening");

  view.show("board");
  const root2 = view.render(true, "s-board", false);
  const slot2 = root2.querySelector('[data-slot="board"]') ?? root2.find("board-slot")[0];
  view.drawn({ querySelector: (sel) => (sel === ".console-body" ? { querySelector: (s) => (s === '[data-slot="board"]' ? slot2 : null) } : null) });
  await until("returned board loaded fresh data", () => slot2.textContent.includes("Board v3"));
  version = 4;
  notifyBoard();
  await until("returned board reacts to notifyBoard", () => slot2.textContent.includes("Board v4"));

  view.close();
  assert.equal(view.boardView, null);
  version = 5;
  notifyBoard();
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(!slot2.textContent.includes("Board v5"), "closed board view must stop listening");
});

test("direct project chat option is offered for codex and agy with provider name confirmation", async (t) => {
  const { appPage } = await import(new URL("console.js", ui));
  const prevConfirm = globalThis.confirm;
  const prevLocation = globalThis.location;
  const prevHistory = globalThis.history;
  const prevAdd = document.addEventListener;
  const prevRem = document.removeEventListener;
  const prevClassList = Object.getOwnPropertyDescriptor(Node.prototype, "classList");
  const prevQuery = Node.prototype.querySelector;
  document.addEventListener = () => {};
  document.removeEventListener = () => {};
  Node.prototype.querySelector = function (what) {
    if (what.startsWith(".")) return this.find(what.slice(1))[0] ?? null;
    return prevQuery.call(this, what);
  };
  Object.defineProperty(Node.prototype, "classList", {
    configurable: true,
    get() {
      return {
        add: (...names) => {
          const set = new Set(this.className.split(/\s+/).filter(Boolean));
          for (const n of names) set.add(n);
          this.className = [...set].join(" ");
        },
        remove: (...names) => {
          const set = new Set(this.className.split(/\s+/).filter(Boolean));
          for (const n of names) set.delete(n);
          this.className = [...set].join(" ");
        },
        toggle: (n, force) => {
          const set = new Set(this.className.split(/\s+/).filter(Boolean));
          const on = force ?? !set.has(n);
          if (on) set.add(n); else set.delete(n);
          this.className = [...set].join(" ");
          return on;
        },
        contains: (n) => this.className.split(/\s+/).includes(n),
      };
    },
  });
  t.after(() => {
    globalThis.confirm = prevConfirm;
    globalThis.location = prevLocation;
    globalThis.history = prevHistory;
    if (prevClassList) Object.defineProperty(Node.prototype, "classList", prevClassList);
    else delete Node.prototype.classList;
    Node.prototype.querySelector = prevQuery;
    if (prevAdd) document.addEventListener = prevAdd; else delete document.addEventListener;
    if (prevRem) document.removeEventListener = prevRem; else delete document.removeEventListener;
  });
  globalThis.location = { hash: "#/chat/p1/codex/new" };
  globalThis.history = { state: null, replaceState() {} };

  for (const [provider, display] of [["codex", "Codex"], ["agy", "Antigravity"]]) {
    forget();
    const previews = [];
    const prompts = [];
    globalThis.confirm = (msg) => { prompts.push(msg); return true; };
    answer = (path, init) => {
      if (path === "/overview") return { read_only: false, terminal: true, projects: [{ id: "p1", name: "App" }] };
      if (init.method === "POST" && path.endsWith("/direct")) {
        const body = JSON.parse(init.body);
        if (body.action === "preview") {
          previews.push(body);
          return { ticket: "t".repeat(16), project_chat: true, provider, model: "m1" };
        }
        if (body.action === "start") return { result: "accepted", run: "r1" };
        if (body.action === "models") return { models: [{ id: "m1", efforts: [] }] };
      }
      if (path.startsWith("/runs/r1")) {
        return { run: { id: "r1", status: "succeeded", provider, task: "hi", session: `web-project-p1-${provider}-x`, project_chat: [1, 1], seq: 0, mode: "write" } };
      }
      return { sessions: [] };
    };
    begin();
    use("/overview");
    await until("overview loaded", () => use("/overview").data?.terminal === true);
    const page = appPage("p1", provider, "new");
    const rendered = page.render();
    const slot = rendered.children[0];
    assert.ok(slot, `${provider} should render cli slot`);
    page.drawn({ querySelector: (s) => (s === "[data-slot=cli]" ? slot : null) });
    const allButtons = (n) => (n.nodeName === "button" ? [n] : n.childNodes.flatMap(allButtons));
    const directBtn = allButtons(slot).find((b) => b.textContent === "Work directly in project");
    assert.ok(directBtn, `${provider} should show Work directly in project button`);
    directBtn.onclick();
    assert.equal(prompts.length, 1);
    assert.ok(prompts[0].includes(`Allow ${display} to edit App directly`), prompts[0]);
    const input = slot.querySelector("textarea");
    assert.ok(input, `${provider} should have composer textarea`);
    input.value = "hello";
    input.oninput?.({ target: input });
    input.onkeydown?.({ key: "Enter", shiftKey: false, preventDefault() {}, stopPropagation() {} });
    await until(`${provider} preview sent`, () => previews.length === 1);
    assert.equal(previews[0].project_chat, true);
    assert.equal(previews[0].provider, provider);
    page.close();
  }
});

test("direct chat flag persists for codex and agy in overview merge and reload restore", async (t) => {
  const { forget, begin, use } = await import(new URL("api.js", ui));
  const { apps } = await import(new URL("console.js", ui));
  const project = "p12345678";
  const codexRef = "c".repeat(24);
  const agyRef = "a".repeat(24);
  forget();
  answer = (path) => {
    if (path === "/overview") {
      return {
        read_only: false,
        terminal: true,
        projects: [{ id: project, name: "App" }],
        chats: [
          { project, program: "codex", reference: codexRef, ids: ["r1"], title: "Codex direct", state: "idle", direct: true },
          { project, program: "agy", reference: agyRef, ids: ["r2"], title: "AGY direct", state: "idle", direct: true },
        ],
      };
    }
    return { sessions: [] };
  };
  begin();
  use("/overview");
  await until("overview chats loaded", () => use("/overview").data?.chats?.length === 2);
  const merged = apps();
  assert.equal(merged.find((c) => c.reference === codexRef)?.direct, true);
  assert.equal(merged.find((c) => c.reference === agyRef)?.direct, true);

  const prev = sessionStorage.getItem("oms-web-chats");
  t.after(() => {
    if (prev === null) sessionStorage.removeItem("oms-web-chats");
    else sessionStorage.setItem("oms-web-chats", prev);
  });
  sessionStorage.setItem("oms-web-chats", JSON.stringify([
    { project, program: "codex", reference: codexRef, ids: ["r1"], direct: true },
    { project, program: "agy", reference: agyRef, ids: ["r2"], direct: true },
  ]));
  const reloaded = await import(new URL("console.js?direct-restore=1", ui));
  const restored = reloaded.apps();
  assert.equal(restored.find((c) => c.reference === codexRef)?.direct, true);
  assert.equal(restored.find((c) => c.reference === agyRef)?.direct, true);
});
