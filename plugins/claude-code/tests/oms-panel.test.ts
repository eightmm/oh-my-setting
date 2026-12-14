import { expect, mock, test } from 'claude-code/testing'

import { MAX_STDOUT_CHARS, bodyLines, clean, headerLines, parseDashboard, shown } from '../hooks/view.js'
import { register } from '../hooks/register.js'
import { DASHBOARD, DEGRADED } from './fixture.ts'

// What Claude Code passes to a ui.render hook for this pane, apart from the app
const PANE = {
  plugin: 'oms-panel',
  component: 'Pane',
  requestId: 'oms-panel',
  viewport: { columns: 160, rows: 40 },
  props: {
    title: 'OMS',
    isFocused: true,
    bodyColumns: 64,
    placement: 'dock',
    scroll: { offset: 0, bodyRows: 30 },
    view: {},
  },
} as const

const ok = (report: unknown, exitCode = 0) => ({
  value: { exitCode, stdout: JSON.stringify(report), stderr: 'private stderr that must never be drawn' },
})

type Reply = (call: number) => unknown

// Answer every mods API call the mod makes, and record each process it starts.
function harness(on: any, reply: Reply) {
  const clock = mock.clock(on)
  const runs: Array<{ argv: string[]; init: Record<string, unknown> }> = []
  const opened: any[] = []
  on('session.cwd', () => ({ value: '/work' }))
  on('ui.open', (_$: unknown, e: any) => {
    opened.push(e)
    return { value: { isPlaced: true } }
  })
  on('process.run', (_$: unknown, e: any) => {
    runs.push({ argv: e.argv, init: e.init })
    return reply(runs.length)
  })
  // Stands for what Claude Code would draw in a pane this mod leaves alone
  on('ui.render', () => ({ type: 'Text', props: {}, children: ['drawn by Claude Code'] }))
  return { clock, runs, opened }
}

const texts = (lines: Array<{ text: string }>) => lines.map((item) => item.text)

test('parseDashboard accepts a clean or degraded snapshot and refuses everything else', async () => {
  expect(parseDashboard(ok(DASHBOARD).value).status).toBe('ready')
  expect(parseDashboard(ok(DEGRADED, 1).value).status).toBe('ready')

  const usage = parseDashboard({ exitCode: 2, stdout: '', stderr: 'usage: private detail' })
  expect(usage).toEqual({ status: 'error', message: 'oms state dashboard exited with status 2' })
  expect(parseDashboard(undefined).status).toBe('error')
  expect(parseDashboard({ exitCode: 0, stdout: 'not json', stderr: '' }).message).toBe('oms state dashboard did not print JSON')
  expect(parseDashboard(ok({ ...DASHBOARD, schema: 2 }).value).message).toMatch(/^unsupported contract \(schema 2, kind oms-dashboard\)/)
  expect(parseDashboard(ok({ ...DASHBOARD, kind: 'oms-panel' }).value).status).toBe('error')
  expect(parseDashboard(ok([]).value).status).toBe('error')
  const huge = { exitCode: 0, stdout: ' '.repeat(MAX_STDOUT_CHARS + 1), stderr: '' }
  expect(parseDashboard(huge).message).toMatch(/larger than 4 MiB/)
})

test('labels are cleaned and unknown is never shown as zero', async () => {
  // A terminal escape, a bidi override and a zero-width mark all become "?"
  expect(clean('a\u001b[31mb‮c​d\ne')).toBe('a?[31mb?c?d?e')
  expect(clean('abcdef', 4)).toBe('abc…')
  expect(shown(null)).toBe('unknown')
  expect(shown(undefined)).toBe('unknown')
  expect(shown('')).toBe('unknown')
  expect(shown({})).toBe('unknown')
  expect(shown(0)).toBe('0')
  // A line is bounded as a whole, however many labels it joins
  const wide = { ...DASHBOARD, scope: { allowed: Array(500).fill('a'.repeat(80)), forbidden: [], source: 'task' } }
  const scope = texts(bodyLines(wide, 'work')).find((text) => text.startsWith('scope:'))
  expect(Array.from(scope ?? '').length).toBe(2000)

  const recent = texts(bodyLines(DASHBOARD, 'activity')).find((text) => text.includes('att_one'))
  expect(recent).toMatch(/tok unknown cost_microusd unknown/)
})

test('each tab draws the recorded state and marks what it cannot know', async () => {
  const now = texts(bodyLines(DASHBOARD, 'now'))
  expect(now).toEqual(['Goal: operator fixture', 'Verification: 1/2 criteria verified', 'Project task: none active', 'Open attempts: 1'])
  expect(texts(bodyLines(DASHBOARD, 'nope'))).toEqual(now)
  expect(texts(bodyLines({ ...DASHBOARD, goal: null }, 'now'))).toContain('Goal: none recorded')
  // Healthy overall state does not prove the goal sources (e.g. an unreadable PROJECT.md) were read
  for (const goal of ['degraded', undefined]) {
    const unread = { ...DASHBOARD, goal: null, collection: { ok: true, sources: { ...DASHBOARD.collection.sources, goal } } }
    expect(texts(bodyLines(unread, 'now'))).toContain('Goal: unavailable')
  }
  expect(texts(bodyLines({ ...DASHBOARD, task: { healthy: true, present: true, stale: true, task_id: 'older', status: 'open' } }, 'now'))).toContain('Previous task: older · open')

  const work = bodyLines(DASHBOARD, 'work')
  const blocked = { ...DASHBOARD, attempts: { ...DASHBOARD.attempts, by_state: { blocked: 1, cancelled: 1 }, active_recent: [{ ...DASHBOARD.attempts.active_recent[0], state: 'blocked' }] } }
  expect(texts(bodyLines(blocked, 'now'))).toContain('Open attempts: 1')
  const openWork = texts(bodyLines(blocked, 'work'))
  expect(openWork[openWork.indexOf('Recent open attempts:') + 1]).toContain('att_two blocked')
  expect(texts(work)).toContain('scope: unbounded (none recorded)')
  expect(texts(work)).toContain('plan: 2 task(s)  ready=1 review=1  actionable=ready_task')
  expect(texts(work)).toContain('attempts (OMS lifecycle): 2 total, 1 open  running=1 cancelled=1')
  expect(texts(work)).toContain('  att_two running claude/panel task=task_two role=lead model=model-test at=worktree:lead-one 2026-08-01T00:00:09Z')
  expect(work.find((item) => item.text.includes('del_dead'))).toMatchObject({ tone: 'error' })

  const evidence = bodyLines(DASHBOARD, 'results')
  expect(evidence.find((item) => item.text.includes('review_task'))).toMatchObject({ tone: 'warn' })
  expect(evidence.find((item) => item.text.includes('ready_task'))).toMatchObject({ tone: 'ok' })
  expect(texts(evidence)).toContain('review gate: none recorded in window (not a pass)  seat answers=1')

  const attention = texts(bodyLines(DASHBOARD, 'activity'))
  expect(attention).toContain('next decision: initialize_project (repo_write)')
  expect(attention).toContain('  claude review model=unknown served=unreported exit=1 unresolved')
  expect(attention).toContain('  P1 unresolved-artifacts: 1 unresolved artifact outcome(s)')
  expect(attention).toContain('     next: oms artifact-index --repo . unresolved')

  // A null section is "not known": it is never drawn as none or zero
  const header = texts(headerLines({ status: 'ready', report: DEGRADED }))
  expect(header).toContain('COLLECTION FAILED state: degraded')
  expect(header).toContain('COLLECTION FAILED attempts: invalid lifecycle contract')
  expect(texts(bodyLines(DEGRADED, 'now'))).toEqual(['Goal: unavailable', 'Verification: unavailable', 'Project task: unavailable', 'Open attempts: unavailable'])
  const workUnavailable = texts(bodyLines(DEGRADED, 'work'))
  expect(workUnavailable).toContain('scope: unavailable (runtime projection)')
  expect(workUnavailable).toContain('plan: UNAVAILABLE or invalid')
  expect(workUnavailable).toContain('attempts: UNAVAILABLE (lifecycle stream invalid)')
  expect(workUnavailable).toContain('delegations: UNAVAILABLE')
  expect(texts(bodyLines(DEGRADED, 'activity'))).toContain('attention: UNAVAILABLE')
  expect(texts(bodyLines(DEGRADED, 'results'))).toContain('review gate: UNAVAILABLE')
})

test('session start registers /oms-panel so it can open while Claude works', async ($, on) => {
  const registered: unknown[] = []
  on('session.start', () => ({ cwd: '/work' }))
  on('command.register', (_$: unknown, e: any) => {
    registered.push(e)
    return { value: undefined }
  })
  await $.session.start({ surface: 'terminal', isInteractive: true, cwd: '/work' })
  expect(registered.length).toBe(1)
  expect(registered[0]).toMatchObject({ name: 'oms-panel', immediate: true })
})

test('/oms-panel opens the pane and runs only the read-only dashboard query', async ($, on) => {
  const { clock, runs, opened } = harness(on, () => ok(DASHBOARD))

  const answer = await $.command.run({ command: 'oms-panel', args: '' })
  // Nothing is printed in the transcript, and the query has not delayed the command
  expect(answer).toEqual({})
  expect(runs.length).toBe(0)
  expect(opened.length).toBe(1)
  expect(opened[0]).toMatchObject({ id: 'oms-panel', title: 'OMS', focus: true, closeOnEscape: true })

  await clock.settle()
  expect(runs.length).toBe(1)
  expect(runs[0].argv).toEqual(['oms', 'state', 'dashboard', '--repo', '/work', '--json'])
  expect(runs[0].init).toMatchObject({ cwd: '/work', timeoutMs: 20000 })

  // The same tree is valid in the terminal and in the Desktop app
  for (const surface of ['terminal', 'desktop'] as const) {
    const ui = await $.ui.mount({ ...PANE, surface })
    expect(await ui.find({ type: 'Text', text: 'demo · main' })).toBeDefined()
    expect(await ui.find({ type: 'Text', text: 'Goal: operator fixture' })).toBeDefined()
    expect(await ui.find({ type: 'Text', text: /^read-only · auto 15s$/ })).toBeDefined()
    expect(await ui.find({ type: 'Text', text: /private stderr/ })).toBeUndefined()

    for (const [i, label] of ['Now', 'Work', 'Results', 'Activity'].entries()) {
      expect(await ui.find({ type: 'Button', label, hotkey: String(i + 1) })).toBeDefined()
    }
    await ui.press({ key: 'tab-work' })
    expect(await ui.find({ type: 'Text', text: /^delegation: del_dead .*ORPHAN \(dead pid\)$/ })).toBeDefined()
    await ui.press({ key: 'tab-results' })
    expect(await ui.find({ type: 'Text', text: 'worker completion is not acceptance' })).toBeDefined()
    await ui.press({ key: 'tab-activity' })
    expect(await ui.find({ type: 'Text', text: '     next: oms artifact-index --repo . unresolved' })).toBeDefined()
    await ui.press({ key: 'tab-now' })
    expect(await ui.find({ type: 'Text', text: 'Project task: none active' })).toBeDefined()
    await ui.unmount()
  }

  // Tabs redraw from the kept snapshot; only Refresh reads again
  expect(runs.length).toBe(1)
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await ui.press({ key: 'refresh' })
  expect(runs.length).toBe(2)
  await ui.unmount()

  // The suggested commands were drawn as text. Nothing but the query ever ran.
  for (const run of runs) expect(run.argv.slice(0, 3)).toEqual(['oms', 'state', 'dashboard'])
})

test('a degraded snapshot names the failed sources', async ($, on) => {
  const { clock } = harness(on, () => ok(DEGRADED, 1))
  await $.command.run({ command: 'oms-panel', args: '' })
  await clock.settle()

  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  expect(await ui.find({ type: 'Text', text: 'COLLECTION FAILED state: degraded' })).toBeDefined()
  expect(await ui.find({ type: 'Text', text: 'DEGRADED: unavailable sections are not known, not empty' })).toBeDefined()
  expect(await ui.find({ type: 'Text', text: 'Verification: unavailable' })).toBeDefined()
})

test('a missing oms command or an unknown contract is reported, not guessed', async ($, on) => {
  const replies: Reply = (call) =>
    call === 1 ? { deny: 'spawn failed with a private path' } : ok({ ...DASHBOARD, schema: 2 })
  const { clock } = harness(on, replies)
  await $.command.run({ command: 'oms-panel', args: '' })
  await clock.settle()

  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  expect(await ui.find({ type: 'Text', text: /^OMS UNAVAILABLE: the oms command could not be started or timed out/ })).toBeDefined()
  expect(await ui.find({ type: 'Text', text: /private path/ })).toBeUndefined()
  expect(await ui.find({ type: 'Text', text: /^Goal:/ })).toBeUndefined()

  await ui.press({ key: 'refresh' })
  expect(await ui.find({ type: 'Text', text: /^OMS UNAVAILABLE: unsupported contract \(schema 2, kind oms-dashboard\)/ })).toBeDefined()
  expect(await ui.find({ type: 'Text', text: /^Goal:/ })).toBeUndefined()
})

test('the pane reads again while it is drawn and stops once nobody draws it', async ($, on) => {
  const { clock, runs } = harness(on, () => ok(DASHBOARD))
  await $.command.run({ command: 'oms-panel', args: '' })
  await clock.settle()
  expect(runs.length).toBe(1)

  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  await clock.advance(15000)
  expect(runs.length).toBe(2)
  await ui.unmount()

  // With the drawing gone the timer cancels itself within two ticks
  await clock.advance(30000)
  const settled = runs.length
  await clock.advance(120000)
  expect(runs.length).toBe(settled)

  // Opening the pane again starts reading again
  await $.command.run({ command: 'oms-panel', args: '' })
  await clock.settle()
  expect(runs.length).toBe(settled + 1)
})

test('a pane drawn before any read says so and reads on r', async ($, on) => {
  const { runs } = harness(on, () => ok(DASHBOARD))
  // As after a reload of the module: the pane is still open, the snapshot is gone
  const ui = await $.ui.mount({ ...PANE, surface: 'terminal' })
  expect(await ui.find({ type: 'Text', text: 'no snapshot yet: press r to read oms state dashboard' })).toBeDefined()
  expect(await ui.find({ type: 'Text', text: 'read-only · auto paused' })).toBeDefined()
  expect(runs.length).toBe(0)
  await ui.press({ key: 'refresh' })
  expect(runs.length).toBe(1)
  expect(await ui.find({ type: 'Text', text: 'Goal: operator fixture' })).toBeDefined()
})

// The native test app cannot fire ui.close directly. Capture the real hooks and
// control callback delivery, including callbacks already queued when cancelled.
function lifecycleHarness(
  cwd: () => Promise<string> = async () => '/work',
  reply: () => Promise<unknown> = async () => ok(DASHBOARD).value,
) {
  const handlers = new Map<string, any>()
  const scheduled: Array<{ callback: () => unknown; cancelled: boolean; cancel: () => void }> = []
  const polling: typeof scheduled = []
  const runs: string[][] = []
  const buttons = new Map<string, () => unknown>()
  const clock = (queue: typeof scheduled) => (_delay: number, callback: () => unknown) => {
    const handle = { callback, cancelled: false, cancel() { this.cancelled = true } }
    queue.push(handle)
    return handle
  }
  register((name: string, ...args: any[]) => handlers.set(name, args.at(-1)))
  const app = {
    session: { cwd },
    clock: { after: clock(scheduled), every: clock(polling) },
    process: { run: async (argv: string[]) => { runs.push(argv); return reply() } },
    ui: {
      open: async () => ({}), invalidate() {},
      resolve: () => ({
        Box: (props: unknown) => props, Text: (props: unknown) => props,
        Button: (props: any) => { buttons.set(props.key, props.onPress); return props },
      }),
    },
  }
  return {
    scheduled, polling, runs, buttons,
    open: () => handlers.get('command.run')(app),
    close: (id = 'oms-panel') => handlers.get('ui.close')(app, { id }, async (e: unknown) => e),
    draw: () => handlers.get('ui.render')(app, PANE, async () => ({})),
  }
}

test('closing the pane cancels deferred reads and rejects callbacks already queued', async () => {
  const h = lifecycleHarness()
  await h.close()
  await h.open()
  await h.draw()
  const initial = h.scheduled[0], poll = h.polling[0], oldRefresh = h.buttons.get('refresh')!
  await h.close('another-pane')
  expect(initial.cancelled).toBe(false)
  expect(poll.cancelled).toBe(false)
  await h.close()
  expect(initial.cancelled).toBe(true)
  expect(poll.cancelled).toBe(true)
  await initial.callback()
  await poll.callback()
  await oldRefresh()
  expect(h.runs.length).toBe(0)

  await h.open()
  await h.scheduled[1].callback()
  expect(h.runs.length).toBe(1)
  await h.draw()
  await h.buttons.get('refresh')!()
  expect(h.runs.length).toBe(2)
  expect(h.runs[0]).toEqual(['oms', 'state', 'dashboard', '--repo', '/work', '--json'])
  await h.close()
})

test('closing while the session directory is pending prevents a process launch', async () => {
  let release!: (cwd: string) => void
  const directory = new Promise<string>(resolve => { release = resolve })
  const h = lifecycleHarness(() => directory)
  await h.close()
  await h.open()
  const pending = h.scheduled[0].callback()
  await h.close()
  release('/work')
  await pending
  expect(h.runs.length).toBe(0)

  await h.open()
  await h.scheduled[1].callback()
  expect(h.runs.length).toBe(1)
  await h.close()
})

test('closing leaves a process already started to finish and allows reopening', async () => {
  let launched!: () => void, finish!: (value: unknown) => void
  const started = new Promise<void>(resolve => { launched = resolve })
  const result = new Promise<unknown>(resolve => { finish = resolve })
  const h = lifecycleHarness(async () => '/work', () => { launched(); return result })
  await h.close()
  await h.open()
  const pending = h.scheduled[0].callback()
  await started
  expect(h.runs.length).toBe(1)
  await h.close()
  await h.polling[0].callback()
  expect(h.runs.length).toBe(1)
  finish(ok(DASHBOARD).value)
  await pending
  await h.open()
  await h.scheduled[1].callback()
  expect(h.runs.length).toBe(2)
  await h.close()
})

test("another mod's pane is left alone", async ($, on) => {
  harness(on, () => ok(DASHBOARD))
  const ui = await $.ui.mount({ ...PANE, requestId: 'someone-else', surface: 'terminal' })
  expect(await ui.find({ type: 'Text', text: 'drawn by Claude Code' })).toBeDefined()
  expect(await ui.find({ key: 'refresh' })).toBeUndefined()
})
