// Long text: only what is near the viewport is in the page. The rest is empty boxes of the
// height it had, or would have at one row for each line.
import { clean, h } from "./dom.js";
import { APART, get } from "./api.js";
import { tr } from "./desk.js";

const ROW = 18; // the line height of .lines in app.css
const LINES = 80;
const CHARS = 6000;
const chunks = new WeakMap();

const near = new IntersectionObserver((seen) => {
  for (const e of seen) {
    const c = chunks.get(e.target);
    // Safari tells of one that left the page when nothing knows it any more.
    if (e.isIntersecting) c?.show();
    else c?.hide();
  }
}, { rootMargin: "1000px 0px" });

class Chunk {
  constructor(rows, fill) {
    this.fill = fill;
    this.shown = false;
    this.el = h("div.chunk");
    this.high = rows * ROW;
    this.el.style.height = `${this.high}px`;
    chunks.set(this.el, this);
    near.observe(this.el);
  }
  show() {
    this.release();
    if (this.shown) return;
    this.shown = true;
    this.el.style.height = "";
    this.el.replaceChildren(...this.fill());
  }
  release() {
    if (!this.selected) return;
    document.removeEventListener("selectionchange", this.selected);
    this.selected = null;
  }
  hide() {
    if (!this.shown) return;
    const selection = document.getSelection?.();
    if (selection && !selection.isCollapsed && selection.containsNode(this.el, true)) {
      if (!this.selected) {
        this.selected = () => this.hide();
        document.addEventListener("selectionchange", this.selected);
      }
      return;
    }
    this.release();
    // Zero in a closed file: then the last known height stays.
    this.high = this.el.offsetHeight || this.high;
    this.shown = false;
    this.el.style.height = `${this.high}px`;
    this.el.replaceChildren();
  }
  gone() {
    this.release();
    near.unobserve(this.el);
    this.el.remove();
  }
}

/// A line longer than a chunk goes in pieces: one alone can be megabytes.
export const pieces = (line) => line.match(/[^]{1,6000}/gu) || [line];

/// Cuts `items` into chunks by number and by size.
function batches(items, size) {
  const out = [];
  for (let i = 0; i < items.length;) {
    const from = i;
    for (let chars = 0; i < items.length && i - from < LINES && chars < CHARS; i++) chars += size(items[i]);
    out.push(items.slice(from, i));
  }
  return out;
}

export function windowed(items, size, node) {
  return batches(items, size).map(rows => new Chunk(rows.length, () => rows.map(node)));
}

// Reparse the joined page: even CRLF or a colour escape can span two reads.
// Keep existing text nodes so that streaming cannot detach a reader's selection.
function renderOutput(page) {
  const lines = (clean(page.text).match(/[^\n]*\n|[^\n]+$/g) || []).flatMap(pieces);
  const groups = batches(lines, line => line.length);
  while (page.chunks.length > groups.length) page.chunks.pop().gone();
  groups.forEach((rows, i) => {
    const fill = () => rows.map(line => document.createTextNode(line));
    const chunk = page.chunks[i];
    if (!chunk) {
      const added = new Chunk(rows.length, fill);
      added.rows = rows;
      page.chunks.push(added);
      page.el.append(added.el);
      return;
    }
    chunk.rows = rows;
    chunk.fill = fill;
    if (!chunk.shown) return;
    const nodes = chunk.el.childNodes;
    while (nodes.length > rows.length) nodes[nodes.length - 1].remove();
    rows.forEach((line, j) => {
      const node = nodes[j];
      if (!node) chunk.el.append(document.createTextNode(line));
      else if (node.data !== line) {
        if (line.startsWith(node.data)) node.appendData(line.slice(node.data.length));
        else node.data = line;
      }
    });
  });
}

const PAGE = 65_536; // `store::PAGE`
/// Pages of output held at once, about 1.5 MB: the others are asked for again.
const HELD = 24;
/// How far below the viewport the next page is asked for.
const AHEAD = 800;
/// What the core puts where output is no longer kept.
const CUT = "[\u2026 the middle of this output was not kept \u2026]\n";
const bytes = (text) => new TextEncoder().encode(text).length;

/// The output of one run. The server gives a page from a byte offset and the offset after it,
/// and ends a page after a full line. A page here is [start, next) with its text.
export class Output {
  constructor(id, changed) {
    this.id = id;
    this.changed = changed;
    this.pages = [];
    this.error = null;
    this.busy = false;
    this.loaded = false;
    this.atEnd = false;
    this.told = 0; // up to where it goes by what was heard and not followed yet
    this.poking = false;
    this.poked = -APART;
    this.timer = 0;
    this.cut = false; // whether the first page follows a gap
    this.box = h("div.lines", { tabindex: "0", role: "region", "aria-label": tr("Output", "출력") });
    this.foot = h("div.foot");
    this.el = h("div", null, this.box, this.foot);
    this.below = new IntersectionObserver(() => this.fill(), { rootMargin: `${AHEAD}px 0px` });
    this.below.observe(this.foot);
    // Another width lays the lines out anew, and each browser moves the page then at its own moment.
    // That is no scroll of the reader: who was at the end still is.
    this.low = false;
    this.width = this.settled = 0;
    this.scrolled = () => { if (this.el.isConnected && this.width === this.box.clientWidth && performance.now() > this.settled) this.low = this.near(); };
    addEventListener("scroll", this.scrolled, { capture: true, passive: true });
    this.sized = new ResizeObserver(() => {
      const was = this.width, width = this.width = this.box.clientWidth;
      if (!width) this.low = false;
      if (!was || width === was || !this.low) return;
      this.settled = performance.now() + 300;
      this.bottom();
      setTimeout(() => { if (this.low) this.bottom(); }, 150);
    });
    this.sized.observe(this.box);
  }

  near() {
    const root = this.root();
    return root.scrollHeight - root.clientHeight - root.scrollTop < 120;
  }

  /// Gets the next page while the end of what is here is near the viewport.
  fill() {
    if (this.busy || this.poking || !this.loaded || this.atEnd || this.error || !this.el.isConnected) return;
    if (this.foot.getBoundingClientRect().top < innerHeight + AHEAD) this.more();
  }

  get atStart() { return !this.pages.length || this.pages[0].start === 0; }

  page(query) { return get(`/runs/${encodeURIComponent(this.id)}/output?${query}`); }

  /// One request at a time; the page is told before and after.
  async work(job) {
    if (this.busy) return;
    this.busy = true;
    this.error = null;
    this.changed();
    try {
      await job();
      this.loaded = true;
    } catch (e) {
      this.error = e;
    }
    this.busy = false;
    this.changed();
    if (this.error) return;
    this.follow();
    this.fill();
  }

  put(page, first) {
    page.chunks = [];
    page.el = h("div");
    renderOutput(page);
    if (first) {
      this.pages.unshift(page);
      this.box.prepend(page.el);
    } else {
      this.pages.push(page);
      this.box.append(page.el);
      // Without waiting for the observer, or the end of a growing output would blink.
      for (const c of page.chunks.slice(-2)) c.show();
    }
  }

  drop(first) {
    const page = first ? this.pages.shift() : this.pages.pop();
    for (const c of page.chunks) c.gone();
    page.el.remove();
    if (first) this.cut = false;
    else this.atEnd = false;
  }

  clear() {
    while (this.pages.length) this.drop(true);
    this.cut = false;
    this.atEnd = false;
  }

  /// Where the text of an answer begins is known only by counting back from its end. A page
  /// asked for at any byte begins within a line: that piece goes, the page before has it.
  /// `from` is where it was asked for, 0 for the first byte and undefined for the end.
  whole({ text, next }, from) {
    const cut = text.lastIndexOf(CUT);
    if (cut >= 0) return { text: text.slice(cut + CUT.length), cut: true, start: next - bytes(text.slice(cut + CUT.length)), next };
    if (from ?? next > bytes(text)) {
      const line = text.indexOf("\n") + 1;
      if (line && line < text.length) text = text.slice(line);
      else if (from) return { text, cut: false, start: from, next };
    }
    return { text, cut: false, start: Math.max(0, next - bytes(text)), next };
  }

  end() {
    return this.work(async () => {
      const page = this.whole(await this.page("tail=1"));
      this.clear();
      if (page.text) this.put(page, true);
      this.cut = page.cut;
      this.atEnd = true;
    });
  }

  start() {
    return this.work(async () => {
      const { text, next } = await this.page("offset=0");
      this.clear();
      if (text) this.put({ text, start: 0, next }, true);
      this.atEnd = !text;
    });
  }

  async more() {
    let moved = 0;
    await this.work(async () => {
      const at = this.pages.at(-1)?.next ?? 0;
      const { text, next } = await this.page(`offset=${at}`);
      if (!text || next <= at) { this.atEnd = true; return; }
      const last = this.pages.at(-1);
      // Output that comes in small pieces, or in the middle of a line, joins the page before it.
      const held = last ? last.next - last.start : 0;
      if (last && (held < PAGE / 2 || (held < 4 * PAGE && !/[\r\n]$/.test(last.text)))) {
        last.text += text;
        last.next = next;
        renderOutput(last);
        for (const c of last.chunks.slice(-2)) c.show();
      } else this.put({ text, start: at, next }, false);
      if (this.pages.length > HELD) {
        const root = this.root(), anchor = this.pages[1].el;
        const edge = root === document.documentElement ? 0 : root.getBoundingClientRect().top;
        const top = anchor.getBoundingClientRect().top, before = root.scrollTop;
        this.drop(true);
        // Preserve the visible rows when the removed page was above them. Some
        // browsers already do this; panels with native anchoring off do not.
        if (anchor.isConnected && top <= edge) {
          const delta = anchor.getBoundingClientRect().top - top;
          if (delta) root.scrollTop += delta;
          moved = root.scrollTop - before;
        }
      }
    });
    return moved;
  }

  earlier() {
    return this.work(async () => {
      const until = this.pages[0].start;
      const from = Math.max(0, until - PAGE);
      let page = this.whole(await this.page(`offset=${from}`), from);
      // A long line made the answer end early: get the rest, a few times at most.
      for (let i = 0; i < 4 && page.next < until; i++) {
        const { text, next } = await this.page(`offset=${page.next}`);
        if (next <= page.next) break;
        page = { ...page, text: page.text + text, next };
      }
      if (page.next < until) throw new Error("the part before this one could not be put together");
      const extra = page.next - until;
      if (extra) {
        const all = new TextEncoder().encode(page.text);
        page = { ...page, text: new TextDecoder().decode(all.slice(0, Math.max(0, all.length - extra))), next: until };
      }
      if (page.text) {
        const anchor = this.pages[0]?.el;
        const top = anchor?.isConnected ? anchor.getBoundingClientRect().top : null;
        this.put(page, true);
        // The session panel disables native scroll anchoring. Compensate only for
        // the displacement the browser did not already absorb on a standalone page.
        if (top !== null) {
          for (const c of page.chunks.slice(-2)) c.show();
          const delta = anchor.getBoundingClientRect().top - top;
          if (delta) this.root().scrollTop += delta;
        }
      }
      this.cut = page.cut;
      while (this.pages.length > HELD) this.drop(false);
    });
  }

  /// The run wrote more, up to `end` if that is known.
  poke(end = Infinity) {
    this.told = Math.max(this.told, end);
    return this.follow();
  }

  /// Goes on after a failure, or a time without events.
  again() {
    this.told = Infinity;
    if (!this.loaded) return this.end();
    this.error = null;
    this.fill();
    return this.follow();
  }

  /// Only a reader at the end gets what was told at once, and stays at the end. However
  /// many events come, it is read once a second.
  async follow() {
    if (!this.told || !this.loaded || !this.atEnd || this.busy || this.poking || this.timer) return;
    const wait = this.poked + APART - performance.now();
    if (wait > 0) {
      this.timer = setTimeout(() => { this.timer = 0; this.follow(); }, wait);
      return;
    }
    this.poked = performance.now();
    const end = this.told;
    this.told = 0;
    const last = () => this.pages.at(-1)?.next ?? 0;
    if (last() >= end) return;
    const root = this.root();
    let from = root.scrollTop;
    const follows = this.el.isConnected && this.near();
    this.atEnd = false;
    this.error = null;
    this.poking = true;
    for (let i = 0; i < 8 && !this.atEnd && !this.error; i++) {
      // Only discount movement caused by pruning, not scrolling during the fetch.
      from += await this.more();
      if (last() >= end) this.atEnd = true;
    }
    this.poking = false;
    if (this.error) {
      // The next event asks again.
      this.atEnd = true;
      this.told = Math.max(this.told, end);
    }
    this.changed();
    // Whoever went up meanwhile wants to read there.
    if (follows && root.scrollTop >= from) this.bottom();
    if (!this.error) this.follow();
  }

  // Search the held rows, including chunks temporarily absent from the DOM.
  // A retained rows array is a snapshot: renderOutput replaces it on append.
  snapshot() {
    return this.pages.flatMap(page => page.chunks.map(chunk => ({ chunk, rows: chunk.rows })));
  }

  reveal(chunk, index, [start, end]) {
    chunk.show();
    this.box.focus({ preventScroll: true });
    const node = chunk.el.childNodes[index], selection = document.getSelection();
    selection.setBaseAndExtent(node, start, node, end);
    const range = selection.getRangeAt(0), root = this.root();
    const center = () => {
      const top = root === document.documentElement ? 0 : root.getBoundingClientRect().top;
      root.scrollTop += range.getBoundingClientRect().top - top - root.clientHeight * 0.57;
    };
    center();
    const y = root.scrollTop;
    requestAnimationFrame(() => {
      if (node.isConnected && root.scrollTop === y && selection.rangeCount && selection.getRangeAt(0) === range) center();
    });
  }

  /// What scrolls it: the page, or the panel beside a conversation.
  root() { return this.el.closest?.(".console-body") ?? document.documentElement; }

  /// More than once, as what comes into view may be higher than it was taken for. Not again
  /// for somebody who has gone up since.
  bottom() {
    const root = this.root();
    let at = 0;
    const down = () => {
      if (!this.el.isConnected || root.scrollTop < at) return;
      root.scrollTop = root.scrollHeight;
      at = root.scrollTop;
    };
    down();
    requestAnimationFrame(() => { down(); setTimeout(down, 60); });
  }

  close() {
    clearTimeout(this.timer);
    this.sized.disconnect();
    removeEventListener("scroll", this.scrolled, { capture: true });
    this.below.disconnect();
    this.clear();
  }
}
