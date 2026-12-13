// Run with node --test crates/oms-mcp-server/tests/home-panel.test.mjs.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';

const html = readFileSync(new URL('../src/home-panel.html', import.meta.url), 'utf8');
const script = html.match(/<script>([\s\S]+?)<\/script>/)[1];

// Every DOM lookup returns an inert node, so the page script loads outside a browser and its pure logic can be tested.
function inert() {
  const store = {};
  return new Proxy(function () {}, {
    get(_, key) {
      if (key === Symbol.iterator) return function* () {};
      if (key === Symbol.toPrimitive) return () => '';
      if (key === 'then') return undefined;
      if (!(key in store)) store[key] = inert();
      return store[key];
    },
    set(_, key, value) { store[key] = value; return true; },
    apply() { return inert(); },
  });
}

function load() {
  const ctx = {
    document: inert(), navigator: { language: 'en-US' }, console, performance,
    setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0,
    requestAnimationFrame: () => 0, cancelAnimationFrame() {}, addEventListener() {},
    matchMedia: () => ({ matches: true }),
  };
  ctx.window = ctx;
  ctx.parent = ctx;
  createContext(ctx);
  runInContext(script, ctx);
  return ctx.OMSHome;
}
const home = load();
const plain = value => JSON.parse(JSON.stringify(value));

// Exercise the actual bridge, including async completions, without a browser or live host.
function hosted(options = {}) {
  const elements = new Map(), messages = [], listeners = new Map(), documentListeners = new Map(), timers = new Map(), intervals = new Map();
  const storage = new Map(options.language ? [['oms.panel.language', options.language]] : []);
  let nextTimer = 0, resize, disconnected = false;
  const element = id => { if (!elements.has(id)) elements.set(id, inert()); return elements.get(id); };
  const document = inert();
  document.getElementById = element;
  document.querySelector = () => ({ getBoundingClientRect: () => ({ width: 640, height: 480 }) });
  document.visibilityState = 'visible';
  document.addEventListener = (name, fn) => documentListeners.set(name, fn);
  const parent = { postMessage: (message, origin) => messages.push({ ...plain(message), origin }) };
  const ctx = {
    document, navigator: { language: 'en-US' }, console, performance, parent,
    localStorage: { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) },
    setTimeout: fn => { timers.set(++nextTimer, fn); return nextTimer; }, clearTimeout: id => timers.delete(id),
    setInterval: fn => { intervals.set(++nextTimer, fn); return nextTimer; }, clearInterval: id => intervals.delete(id),
    requestAnimationFrame: () => 0, cancelAnimationFrame() {},
    addEventListener: (name, fn) => listeners.set(name, fn), matchMedia: () => ({ matches: true }),
    ResizeObserver: class { constructor(fn) { resize = fn; } observe() {} disconnect() { disconnected = true; } },
  };
  ctx.window = ctx;
  createContext(ctx); runInContext(script, ctx);
  const deliver = (message, extra = {}) => listeners.get('message')({ source: parent, origin: 'https://host.example', data: { jsonrpc: '2.0', ...message }, ...extra });
  const flush = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };
  return { ctx, messages, element, intervals, timers, deliver, flush,
    visibility(value) { document.visibilityState = value; documentListeners.get('visibilitychange')?.(); },
    resize: () => resize?.(), disconnected: () => disconnected,
    state: () => plain(runInContext('({cards,disposed,loading,failed,hostMode,pending:pending.size})', ctx)),
    async initialize(capabilities = { serverTools: {} }, hostContext = {}) {
      deliver({ id: messages.find(m => m.method === 'ui/initialize').id, result: { protocolVersion: '2026-01-26', hostCapabilities: capabilities, hostContext } });
      await flush();
    },
    async finish(cards) {
      const call = messages.filter(m => m.method === 'tools/call').at(-1);
      deliver({ id: call.id, result: { structuredContent: { cards } } }); await flush();
    },
  };
}

test('home bridge ignores malformed and foreign RPC replies until a valid response arrives', async () => {
  const view = hosted(), init = view.messages[0];
  assert.equal(init.method, 'ui/initialize');
  assert.equal(init.params.protocolVersion, '2026-01-26');
  for (const fields of [{}, { result: {}, error: { code: -32000, message: 'bad' } }, { error: null }, { error: { message: 'missing code' } }]) {
    view.deliver({ id: init.id, ...fields }); await view.flush();
    assert.equal(view.state().pending, 1);
    assert.equal(view.messages.length, 1);
  }
  view.deliver({ id: init.id, result: {} }, { source: {} }); await view.flush();
  assert.equal(view.messages.length, 1);
  await view.initialize();
  assert.deepEqual(view.messages.map(m => m.method), ['ui/initialize', 'ui/notifications/initialized', 'tools/call']);
  const call = view.messages.at(-1);
  view.deliver({ id: call.id, result: { structuredContent: { cards: [{ alias: 'foreign' }] } } }, { origin: 'https://other.example' });
  assert.equal(view.state().cards, null);
  await view.finish([{ alias: 'current', state: 'fresh' }]);
  assert.equal(view.state().cards[0].alias, 'current');
  view.resize(); view.resize();
  assert.equal(view.messages.filter(m => m.method === 'ui/notifications/size-changed').length, 1);
  assert.deepEqual(view.messages.at(-1).params, { width: 640, height: 480 });
});

test('home keeps the chosen language through host updates and translates an active refresh', async () => {
  const saved = hosted({ language: 'en' });
  await saved.initialize(undefined, { locale: 'ko' });
  assert.equal(saved.element('title').textContent, 'OMS Home');
  await saved.finish([]);
  saved.deliver({ method: 'ui/notifications/host-context-changed', params: { locale: 'ko-KR' } });
  assert.equal(saved.element('title').textContent, 'OMS Home');

  const view = hosted();
  await view.initialize(undefined, { locale: 'ko' });
  assert.equal(view.element('title').textContent, 'OMS 홈', 'host locale applies without a saved choice');
  assert.equal(view.element('refresh').textContent, '갱신 중…');
  assert.equal(view.element('status').textContent, '불러오는 중…');
  view.ctx.OMSHome.setLang('en', true);
  assert.equal(view.element('refresh').textContent, 'Refreshing…');
  assert.equal(view.element('status').textContent, 'Loading…');
  view.deliver({ method: 'ui/notifications/host-context-changed', params: { locale: 'ko' } });
  assert.equal(view.element('title').textContent, 'OMS Home');
  assert.equal(view.element('refresh').textContent, 'Refreshing…');
  await view.finish([]);
  assert.equal(view.element('refresh').textContent, 'Refresh');
});

test('home leaves hidden row ages untouched and catches up when visible', async () => {
  const view = hosted();
  await view.initialize();
  await view.finish([{ alias: 'current', state: 'fresh', observedAt: '2026-12-01T12:00:00Z' }]);
  const rowAge = { dataset: { at: '2026-12-01T12:00:00Z' }, textContent: 'before hide' };
  let traversals = 0;
  view.element('list').querySelectorAll = selector => {
    traversals++;
    return selector === '[data-at]' ? [rowAge] : [];
  };
  view.visibility('hidden');
  const age = view.element('age').textContent, requests = view.messages.length;
  runInContext("Date.now=()=>Date.parse('2026-12-01T12:02:00Z');lastLoad=lastTry=Date.now()-120000", view.ctx);
  for (const tick of view.intervals.values()) tick();
  assert.equal(traversals, 0);
  assert.equal(rowAge.textContent, 'before hide');
  assert.equal(view.element('age').textContent, age);
  assert.equal(view.messages.length, requests, 'hidden views make no scheduled tool calls');
  view.visibility('visible'); await view.flush();
  assert.equal(rowAge.textContent, '2 min ago');
  assert.equal(view.element('age').textContent, 'Updated 2 min ago');
  assert.equal(view.messages.filter(m => m.method === 'tools/call').length, 2, 'visibility resumes one due refresh');
  await view.finish([{ alias: 'current', state: 'fresh', observedAt: '2026-12-01T12:00:00Z' }]);
});

test('home teardown stops polling, pending completions, size updates and late notifications', async () => {
  const view = hosted();
  await view.initialize();
  await view.finish([{ alias: 'before', state: 'fresh' }]);
  view.element('refresh').onclick(); await view.flush();
  const pendingCall = view.messages.at(-1);
  assert.equal(view.intervals.size, 1);
  view.deliver({ id: 'teardown', method: 'ui/resource-teardown', params: {} }); await view.flush();
  const count = view.messages.length, title = view.element('title').textContent;
  view.deliver({ id: pendingCall.id, result: { structuredContent: { cards: [{ alias: 'late-response' }] } } });
  view.deliver({ method: 'ui/notifications/tool-result', params: { structuredContent: { cards: [{ alias: 'late-notification' }] } } });
  view.deliver({ method: 'ui/notifications/host-context-changed', params: { locale: 'ko' } });
  view.element('list').querySelectorAll = () => { throw new Error('closed view traversed'); };
  view.visibility('hidden'); view.visibility('visible');
  view.element('refresh').onclick(); view.resize(); await view.flush();
  assert.equal(view.state().disposed, true);
  assert.equal(view.state().cards[0].alias, 'before');
  assert.equal(view.state().failed, false);
  assert.equal(view.state().pending, 0);
  assert.equal(view.intervals.size, 0);
  assert.equal(view.timers.size, 0);
  assert.equal(view.disconnected(), true);
  assert.equal(view.messages.length, count);
  assert.equal(view.element('title').textContent, title);
  assert.equal(view.element('refresh').disabled, true);
  assert.deepEqual(view.messages.at(-1).result, {});
});

test('home announces refresh failures while retaining cards and clears the status on unchanged recovery', async () => {
  const view = hosted(), cards = [{ alias: 'kept', state: 'fresh' }];
  await view.initialize(); await view.finish(cards);
  view.element('refresh').onclick(); await view.flush();
  view.deliver({ id: view.messages.at(-1).id, error: { code: -32000, message: 'unavailable' } }); await view.flush();
  assert.equal(view.state().cards[0].alias, 'kept');
  assert.equal(view.element('status').hidden, false);
  assert.match(view.element('status').textContent, /Could not load/);
  view.element('refresh').onclick(); await view.flush(); await view.finish(cards);
  assert.equal(view.element('status').hidden, true);
  assert.equal(view.element('status').textContent, '');
});

test('home keeps host-delivered cards without tools capability and never schedules a refresh', async () => {
  for (const capabilities of [{}, { serverTools: false }, { serverTools: [] }]) {
    const view = hosted();
    await view.initialize(capabilities);
    assert.deepEqual(view.messages.map(m => m.method), ['ui/initialize', 'ui/notifications/initialized']);
    assert.equal(view.state().hostMode, 'passive');
    assert.equal(view.element('refresh').disabled, true);
    assert.match(view.element('status').textContent, /does not support refresh/);
    const payload = { structuredContent: { cards: [{ alias: 'delivered', state: 'stale' }] } };
    view.deliver({ method: 'ui/notifications/tool-result', params: payload });
    assert.equal(view.state().cards[0].alias, 'delivered');
    assert.equal(view.state().failed, false);
    view.element('refresh').onclick();
    for (const tick of view.intervals.values()) tick();
    runInContext('scheduleWarmup(); due()', view.ctx); await view.flush();
    assert.equal(view.timers.size, 0, 'passive hosts never arm warmup or RPC timers');
    assert.equal(view.messages.some(m => m.method === 'tools/call'), false);
    assert.equal(view.state().failed, false);
    assert.match(view.element('status').textContent, /does not support refresh/);
    assert.doesNotMatch(view.element('status').textContent, /Could not load|Retrying/);
    view.ctx.OMSHome.setLang('ko', true);
    assert.match(view.element('status').textContent, /새로고침을 지원하지 않습니다/);
    view.deliver({ method: 'ui/notifications/tool-result', params: payload });
    assert.match(view.element('status').textContent, /새로고침을 지원하지 않습니다/, 'unchanged cards retain the capability notice');
    assert.equal(view.element('refresh').disabled, true);
    assert.equal(view.element('refresh').textContent, '새로고침');
  }
});

test('home rejects unsupported or malformed initialization without initialized, tool calls or retry loops', async () => {
  for (const result of [null, [], {}, { protocolVersion: 'unsupported', hostCapabilities: {} },
    { protocolVersion: '2026-01-26', hostCapabilities: null }, { protocolVersion: '2026-01-26', hostCapabilities: [] }]) {
    const view = hosted();
    view.deliver({ id: view.messages[0].id, result }); await view.flush();
    assert.equal(view.state().hostMode, 'unsupported');
    assert.equal(view.state().failed, false);
    assert.equal(view.element('refresh').disabled, true);
    assert.equal(view.element('refresh').textContent, 'Refresh');
    assert.match(view.element('status').textContent, /connection is unsupported/);
    view.element('refresh').onclick();
    for (const tick of view.intervals.values()) tick();
    runInContext('scheduleWarmup(); due()', view.ctx); await view.flush();
    assert.equal(view.messages.length, 1);
    assert.equal(view.timers.size, 0);
    view.deliver({ method: 'ui/notifications/tool-result', params: { structuredContent: { cards: [{ alias: 'not-negotiated' }] } } });
    assert.equal(view.state().cards, null, 'unsupported connections cannot deliver a card view');
    view.ctx.OMSHome.setLang('ko', true);
    assert.match(view.element('status').textContent, /연결 방식은 지원하지 않습니다/);
    assert.equal(view.element('refresh').disabled, true);
  }
});

const AREAS = ['chem-ml', 'vision', 'web', null];
function cards(n, offset = 0) {
  return Array.from({ length: n }, (_, k) => {
    const i = k + offset;
    return {
      alias: `project-${i}`, state: ['fresh', 'stale', 'missing', 'unavailable'][i % 4],
      observedAt: '2026-11-27T09:00:00Z', branch: 'main', dirty: i % 2 === 0, goal: 'g', plan: { done: 1, total: 3 },
      attention: i % 3, next: 'n', active: i % 2, main: ['codex', 'claude', 'antigravity'][i % 3],
      crew: [{ provider: 'agy', role: 'builder', id: `${i}`.padStart(12, '0') }], crewTotal: 1 + (i % 2), degraded: false,
      area: AREAS[i % AREAS.length],
    };
  });
}

test('cards come only from structuredContent.cards', () => {
  const list = cards(3);
  assert.equal(home.cardsFrom({ structuredContent: { cards: list } }).length, 3);
  // The text content is a fixed sentence; a catalog without cards means a one-project binding.
  assert.equal(home.cardsFrom({ content: [{ type: 'text', text: JSON.stringify({ cards: list }) }] }), null);
  assert.equal(home.cardsFrom({ structuredContent: { panel: 'OMS home', readOnly: true } }), null);
});

test('normalizes the card contract, including trimmed and withheld cards', () => {
  const [full, trimmed, withheld] = [
    { alias: 'a', state: 'fresh', observedAt: '2026-11-27T09:00:00+00:00', active: 2, main: 'agy', next: 'review',
      crew: [{ provider: 'claude', role: 'security-audit-and-more-words', id: 'abcdef012345' }], crewTotal: 5, degraded: true },
    { alias: 'b', state: 'fresh', trimmed: true },
    { alias: 'c', state: 'withheld' },
  ].map(card => plain(home.norm(card)));
  assert.equal(full.main, 'antigravity');
  assert.equal(full.active, true);
  assert.equal(full.next, 'review');
  assert.equal(full.total, 5);
  assert.equal(full.crew[0].role.length <= 24, true);
  assert.equal(full.degraded, true);
  assert.deepEqual([trimmed.active, trimmed.total, trimmed.crew.length, trimmed.main], [false, 0, 0, null]);
  assert.deepEqual([withheld.state, withheld.total, withheld.crew.length], ['withheld', 0, 0]);
  assert.equal(plain(home.norm({ alias: 'e', state: 'withheld', area: 'lab' })).area, null);
  assert.deepEqual([plain(home.norm({ alias: 'p', state: 'fresh', main: 'pi' })).main, plain(home.norm({ alias: 'q', state: 'fresh', main: 'grok' })).main], ['pi', null]);
  assert.equal(home.norm({ state: 'fresh' }), null);
  assert.equal(plain(home.norm({ alias: 'd', state: 'bogus' })).state, 'missing');
});

test('groups projects by triage in any input order', () => {
  const list = cards(32).map(home.norm);
  const keys = g => Object.fromEntries(Object.entries(g).map(([k, v]) => [k, v.map(c => c.alias)]));
  const grouped = keys(home.groups(list));
  assert.deepEqual(grouped, keys(home.groups([...list].reverse())));
  assert.deepEqual(Object.keys(grouped), ['need', 'busy', 'calm', 'quiet', 'gone']);
  const by = new Map(list.map(c => [c.alias, c]));
  // Anything that needs you leads, most items first; unreachable projects never hide an attention count.
  const need = grouped.need.map(a => by.get(a));
  assert.ok(need.length > 0 && need.every(c => c.attention > 0));
  for (let i = 1; i < need.length; i++) assert.ok(need[i - 1].attention >= need[i].attention);
  assert.ok(grouped.gone.map(a => by.get(a)).every(c => ['missing', 'unavailable'].includes(c.state) && !c.attention));
  assert.ok(grouped.quiet.map(a => by.get(a)).every(c => c.state === 'stale'));
  assert.ok(grouped.busy.map(a => by.get(a)).every(c => c.active && c.state === 'fresh'));
  assert.equal(Object.values(grouped).flat().length, list.length);
  assert.deepEqual(plain(home.groups([home.norm({ alias: 'h', state: 'withheld' })]).gone.map(c => c.alias)), ['h']);
});

test('labels say why a project sits in its band and hide withheld details', () => {
  home.setLang('en');
  const need = home.norm({ alias: 'n', state: 'fresh', attention: 3, main: 'claude', crewTotal: 2, crew: [{ provider: 'codex' }] });
  assert.match(home.label(need), /^n, Needs you, fresh, 3 to check, Main claude, Workers 2/);
  assert.equal(home.label(home.norm({ alias: 'w', state: 'withheld', goal: 'secret' })), 'w, Out of reach, withheld');
});

test('draws a mixed roster without throwing', () => {
  assert.doesNotThrow(() => home.show([...cards(40), { alias: 'hidden', state: 'withheld' }].map(home.norm)));
  assert.doesNotThrow(() => home.show([]));
  // Opening a row, a quiet tag and a withheld tag builds each detail, including the withheld note.
  const roster = [...cards(10), { alias: 'hidden', state: 'withheld' }].map(home.norm);
  home.show(roster);
  const band = plain(home.groups(roster));
  // project-1 is a need row, project-9 a quiet tag (stale, nothing to check), project-3 an unreachable tag.
  assert.ok(band.need.some(c => c.alias === 'project-1') && band.quiet.some(c => c.alias === 'project-9') && band.gone.some(c => c.alias === 'project-3'));
  for (const alias of ['project-1', 'project-9', 'project-3', 'hidden', null]) assert.doesNotThrow(() => home.select(alias, true));
});

test('calls only the read-only card tool and opens no network path', () => {
  assert.ok(Buffer.byteLength(html) <= 256 * 1024);
  assert.deepEqual([...new Set(html.match(/\boms_[a-z_]+/g))], ['oms_list_projects']);
  assert.doesNotMatch(script, /\bfetch\(|XMLHttpRequest|WebSocket|EventSource|\bimport\(/);
});

test('shows stale on need rows with branch, broadens search safely without leaking withheld fields, and avoids village wording', () => {
  assert.doesNotMatch(html, /동네|평온|조용함|폴더 없음|folder missing|worker가|일하는 worker/);
  assert.equal(typeof home.matches, 'function');
  const staleNeed = home.norm({ alias: 'pay', state: 'stale', attention: 2, branch: 'feat/x', goal: 'Fix webhook', next: 'Approve', area: 'backend', main: 'claude', crewTotal: 3 });
  assert.equal(home.matches(staleNeed, 'feat/x'), true);
  assert.equal(home.matches(staleNeed, 'webhook'), true);
  assert.equal(home.matches(staleNeed, 'approve'), true);
  assert.equal(home.matches(staleNeed, 'backend'), true);
  assert.equal(home.matches(staleNeed, 'claude'), true);
  assert.equal(home.matches(staleNeed, 'missing-term'), false);
  const withheldRaw = { alias: 'secret-repo', state: 'withheld', branch: 'top-secret-branch', goal: 'secret-goal', next: 'secret-next', area: 'secret-area', main: 'codex' };
  const withheldNorm = home.norm(withheldRaw);
  for (const term of ['top-secret-branch', 'secret-goal', 'secret-next', 'secret-area', 'codex']) {
    assert.equal(home.matches(withheldNorm, term), false);
    assert.equal(home.matches(withheldRaw, term), false);
  }
  assert.equal(home.matches(withheldNorm, 'secret-repo'), true);
  assert.match(script, /c\.state==='stale'\?L\.st\.stale:null/);
  assert.match(script, /wbadge/);
  // Escape clears focused #find before clearing picked selection; HUD shows attention & active worker totals.
  assert.match(script, /attnTotal/);
  assert.match(script, /workersTotal/);
  assert.match(script, /document\.activeElement===el\('find'\)&&query/);
  home.setLang('en', true);
  home.setLang('ko', true);
});

test('renders provider-matched WebP character portraits with band moods and keeps pi/unknown monogram fallbacks', () => {
  // Mood mapping from triage bands.
  assert.equal(home.moodOf(home.norm({ alias: 'n', state: 'fresh', attention: 1 })), 'worry');
  assert.equal(home.moodOf(home.norm({ alias: 'b', state: 'fresh', active: 1 })), 'busy');
  assert.equal(home.moodOf(home.norm({ alias: 'c', state: 'fresh' })), 'idle');
  assert.equal(home.moodOf(home.norm({ alias: 'q', state: 'stale' })), 'sleep');
  assert.equal(home.moodOf(home.norm({ alias: 'g', state: 'missing' })), 'idle');

  // Saved 4-mood ART WebP map covers codex, claude, antigravity x idle, busy, worry, sleep.
  for (const prov of ['codex', 'claude', 'antigravity']) {
    const uris = new Set();
    for (const mood of ['idle', 'busy', 'worry', 'sleep']) {
      const markup = home.avatar(prov, mood, true, 'lg');
      assert.match(markup, new RegExp(`class="mn lg p-${prov} main"`));
      assert.match(markup, /<img src="data:image\/webp;base64,/);
      uris.add(home.ART[prov][mood]);
    }
    assert.equal(uris.size, 4, `${prov} must have 4 distinct mood WebP sprites`);
  }

  // agy normalizes to antigravity; pi and unknown fall back to Pi and ? monograms.
  const agyMarkup = home.avatar('agy', 'sleep', false, 'sm');
  assert.match(agyMarkup, /class="mn sm p-antigravity"/);
  assert.match(agyMarkup, /<img src="data:image\/webp;base64,/);
  assert.equal(home.avatar('pi', 'busy', true, 'lg'), '<span class="mn lg p-pi main" aria-hidden="true">Pi</span>');
  assert.equal(home.avatar('grok', 'idle', false), '<span class="mn p-none" aria-hidden="true">?</span>');
  assert.equal(home.avatar(null, 'idle', false), '<span class="mn p-none" aria-hidden="true">?</span>');
});

function captureHome() {
  const nodes = [];
  function makeNode(tag) {
    const node = {
      tagName: tag, className: '', id: '', hidden: false, style: {}, dataset: {},
      attributes: new Map(), children: [], _html: '', _text: '',
      classList: { add(c) { node.className = [node.className, c].filter(Boolean).join(' '); } },
      setAttribute(k, v) { node.attributes.set(k, String(v)); },
      getAttribute(k) { return node.attributes.get(k) ?? null; },
      append(...kids) { node.children.push(...kids); },
      set innerHTML(v) { node._html = String(v); },
      get innerHTML() { return node._html; },
      set textContent(v) { node._text = String(v); },
      get textContent() { return node._text; },
    };
    nodes.push(node);
    return node;
  }
  const ctx = {
    document: Object.assign(inert(), { createElement: makeNode }),
    navigator: { language: 'en-US' }, console, performance,
    setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0,
    requestAnimationFrame: () => 0, cancelAnimationFrame() {}, addEventListener() {},
    matchMedia: () => ({ matches: true }),
  };
  ctx.window = ctx; ctx.parent = ctx;
  createContext(ctx);
  runInContext(script, ctx);
  return ctx.OMSHome;
}

test('renders provider portraits in project rows, details and tags', () => {
  const domHome = captureHome();
  const needCard = domHome.norm({
    alias: 'pay', state: 'fresh', attention: 2, main: 'agy',
    crew: [{ provider: 'claude', role: 'reviewer' }, { provider: 'pi', role: 'builder' }, { provider: 'unknown-x' }],
    crewTotal: 3,
  });
  const li = domHome.row(needCard, 'need');
  const rowHtml = li.children[0].innerHTML;
  assert.match(rowHtml, /class="mn lg p-antigravity main"[^>]*><img src="data:image\/webp;base64,/);
  assert.match(rowHtml, /class="mn p-claude"[^>]*><img src="data:image\/webp;base64,/);
  assert.match(rowHtml, /class="mn p-pi"[^>]*>Pi<\/span>/);
  assert.match(rowHtml, /class="mn p-none"[^>]*>\?<\/span>/);
  assert.ok(rowHtml.includes(domHome.ART.antigravity.worry));

  domHome.select('pay', false);
  const det = domHome.detail(needCard);
  assert.match(det.className, /\bhas-pt\b/);
  const pt = det.children[0];
  assert.equal(pt.className, 'pt p-antigravity');
  assert.ok(pt.innerHTML.includes(domHome.ART.antigravity.worry));

  const quietTag = domHome.tag(domHome.norm({ alias: 'dormant', state: 'stale', main: 'codex' }));
  assert.match(quietTag.innerHTML, /class="mn sm p-codex"[^>]*><img src="data:image\/webp;base64,/);
  assert.ok(quietTag.innerHTML.includes(domHome.ART.codex.sleep));

  // Verify CSS layout rules for portrait card, Main accent ring, and head framing.
  assert.match(html, /\.mn\.lg\{width:32px;height:32px/);
  assert.match(html, /\.mn img\{[^}]*object-fit:cover;object-position:50% 15%/);
  assert.match(html, /\.pt\{width:56px;height:76px/);
  assert.match(html, /\.pt img\{[^}]*object-fit:contain/);
});

test('home branch details distinguish unknown Git status from clean and dirty', () => {
  const view = captureHome();
  view.select('pay', false);
  for (const [lang, unknown, clean, dirty] of [
    ['en', 'unknown', 'clean', 'uncommitted changes'], ['ko', '모름', '깨끗함', '변경 있음'],
  ]) {
    view.setLang(lang);
    for (const [fields, label] of [[{}, unknown], [{ dirty: null }, unknown], [{ dirty: 'false' }, unknown],
      [{ dirty: 0 }, unknown], [{ dirty: false }, clean], [{ dirty: true }, dirty]]) {
      const card = view.norm({ alias: 'pay', state: 'fresh', branch: 'feat/<x>', ...fields });
      const [button, detail] = view.row(card, 'calm').children;
      assert.equal(button.getAttribute('aria-expanded'), 'true');
      assert.ok(button.innerHTML.includes('feat/&#60;x&#62;'));
      assert.equal(button.innerHTML.includes(dirty), label === dirty);
      const branch = detail.children[1].children[0].children[1];
      assert.equal(branch.textContent, 'feat/<x> · ' + label);
    }
  }
});
