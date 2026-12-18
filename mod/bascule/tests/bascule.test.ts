import { expect, mock, test } from 'claude-code/testing'

type Opts = {
  /** What `$.session.info().state` answers. */
  state?: { status: 'busy' | 'waiting' | 'idle'; waitingFor?: string }
  /** What `$.session.usage().rateLimits` answers. */
  limits?: { kind: string; percentUsed: number; resetsAt?: string }[]
  /** The lines `bascule mod link` prints. */
  link?: string[]
  /** The lines the second `bascule mod link` prints (the link starts again after 10 s). */
  later?: string[]
  /** What `bascule mod report` prints for a limit. */
  answer?: string
  /** What Claude Code answers to `$.prompt.submit`, in turn (the last one stays). */
  submits?: (() => any)[]
  /** Holds the service's answer to a limit report until it settles. */
  slowLimit?: Promise<void>
}

/** A promise the test settles. */
function deferred<T = void>() {
  let resolve!: (v: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

/** What the engine raises when it runs a slash command as typed. */
const typed = (command: string) => ({
  command,
  args: '',
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 120 },
})

/** Stub every call the mod makes; returns what it sent and showed. */
function stubs(on: any, o: Opts = {}) {
  const clock = mock.clock(on, { now: 1000 })
  const reports: any[] = []
  const runs: any[] = []
  const spawns: any[] = []
  const prompts: any[] = []
  const toasts: string[] = []
  let state = o.state ?? { status: 'idle' }
  on('session.start', () => ({ cwd: '/work/project' }))
  on('session.state', ($: any, e: any) => ({ status: e.status }))
  on('turn.start', ($: any, e: any) => ({ turnId: e.turnId }))
  on('turn.complete', () => ({ text: '' }))
  on('classic.StopFailure', () => ({}))
  on('session.id', () => ({ value: 'conv-1' }))
  on('session.info', () => ({ value: { transcriptPath: '/t.jsonl', state } }))
  on('session.version', () => ({ value: { version: '2.1.337', base: '2.1.337' } }))
  on('session.usage', () => ({ value: { startedAt: 0, context: {}, rateLimits: o.limits ?? [] } }))
  on('process.hookEnv', () => ({ value: { CLAUDE_PID: '4242' } }))
  on('process.run', async ($: any, e: any) => {
    runs.push(e)
    const body = JSON.parse(e.init.stdin)
    reports.push(body)
    const out = body.kind === 'limit' ? (o.answer ?? '{"switched":true,"message":"Switched to the next account."}') : '{"ok":true}'
    if (body.kind === 'limit' && o.slowLimit) await o.slowLimit
    return { value: { exitCode: 0, stdout: out + '\n', stderr: '' } }
  })
  on('process.spawn', async function* ($: any, e: any) {
    spawns.push(e)
    const lines = spawns.length === 1 ? o.link : spawns.length === 2 ? o.later : []
    for (const line of lines ?? []) yield { stream: 'stdout', text: line + '\n' }
    return { value: { code: 0, signal: null } }
  })
  on('prompt.submit', ($: any, e: any) => {
    prompts.push(e)
    const all = o.submits ?? []
    const next = all[Math.min(prompts.length, all.length) - 1]
    return next ? next() : { text: e.text }
  })
  // Claude Code's own commands: the usage-limit menu stays open until the test closes it.
  const commands: any[] = []
  let menu: ReturnType<typeof deferred> | null = null
  on('command.run', async ($: any, e: any) => {
    commands.push(e)
    if (e.command === 'rate-limit-options') {
      menu = deferred()
      state = { status: 'waiting', waitingFor: 'dialog open' }
      await menu.promise
      state = { status: 'idle' }
    }
    return { text: '' }
  })
  on('ui.toast', ($: any, e: any) => {
    toasts.push(e.text)
    return { value: undefined }
  })
  return {
    clock,
    reports,
    runs,
    spawns,
    prompts,
    toasts,
    commands,
    setState(s: any) {
      state = s
    },
    /** Close the usage-limit menu, as the person's Escape does. */
    closeMenu() {
      menu?.resolve()
    },
  }
}

/** A main-loop turn that a usage limit stops, as Claude Code raises it. */
async function limited($: any, clock: any, turnId = 't1') {
  await $.turn.start({ text: 'go', turnId })
  await $.classic.StopFailure({ error: 'rate_limit', last_assistant_message: "You've hit your weekly limit" })
  await $.turn.complete({ turnId, reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await clock.settle()
}

const resumeLine = (id: string) => JSON.stringify({ type: 'resume', id, text: 'Continue.' })
const outcomes = (s: any) => s.reports.filter((r: any) => r.kind === 'resume').map((r: any) => [r.outcome, r.note])

async function start($: any, clock: any) {
  await $.session.start({ surface: 'terminal', isInteractive: true, cwd: '/work/project' })
  await clock.settle()
}

test('registers the session and starts the link', async ($, on) => {
  const s = stubs(on)
  await start($, s.clock)
  expect(s.reports[0]).toEqual({
    kind: 'hello',
    session: 'conv-1',
    cwd: '/work/project',
    title: 'project',
    titled: false,
    interactive: true,
    status: 'idle',
    waiting_for: null,
    busy_at_ms: null,
    started_ms: 1000,
    pid: 4242,
    claude_version: '2.1.337',
    mod_version: '0.0.0',
  })
  expect(s.runs[0].argv).toEqual(['bascule', 'mod', 'report'])
  expect(s.spawns[0].argv).toEqual(['bascule', 'mod', 'link'])
  expect(JSON.parse(s.spawns[0].input)).toEqual({ session: 'conv-1', pid: 4242 })
})

test('the link starts again after it ended', async ($, on) => {
  const s = stubs(on)
  await start($, s.clock)
  expect(s.spawns).toHaveLength(1)
  await s.clock.advance(10000)
  expect(s.spawns).toHaveLength(2)
})

test('reports state changes and the first prompt as the title', async ($, on) => {
  const s = stubs(on)
  await start($, s.clock)
  await $.prompt.submit({ text: 'Fix the login page\nand its tests', wait: false, origin: { kind: 'composer' } })
  await $.session.state({ status: 'busy' })
  await s.clock.settle()
  const kinds = s.reports.map((r) => r.kind)
  expect(kinds).toEqual(['hello', 'title', 'state'])
  expect(s.reports[1].title).toBe('Fix the login page')
  expect(s.reports[2]).toEqual({ kind: 'state', status: 'busy', waiting_for: null, at_ms: 1000, session: 'conv-1' })
})

test('a usage limit from StopFailure is reported once, with the full window', async ($, on) => {
  const s = stubs(on, {
    limits: [
      { kind: 'five_hour', percentUsed: 100, resetsAt: '2026-12-05T20:00:00.000Z' },
      { kind: 'seven_day', percentUsed: 40, resetsAt: '2026-12-09T08:00:00.000Z' },
    ],
  })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.classic.StopFailure({ error: 'rate_limit', last_assistant_message: "You've hit your limit" })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  const limits = s.reports.filter((r) => r.kind === 'limit')
  expect(limits).toEqual([
    { kind: 'limit', how: 'stop_failure', claim: 'five_hour', resets_at_ms: Date.parse('2026-12-05T20:00:00.000Z'), at_ms: 1000, session: 'conv-1' },
  ])
  expect(s.toasts).toEqual(['Switched to the next account.'])
})

test('a turn ending in an error while a window is full is a limit (settings hooks skipped)', async ($, on) => {
  const s = stubs(on, { limits: [{ kind: 'seven_day', percentUsed: 100, resetsAt: '2026-12-09T08:00:00.000Z' }] })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  const limits = s.reports.filter((r) => r.kind === 'limit')
  expect(limits).toHaveLength(1)
  expect(limits[0].how).toBe('turn_error')
  expect(limits[0].claim).toBe('seven_day')
})

test('StopFailure and turn.complete arriving together report the limit once', async ($, on) => {
  const s = stubs(on, { limits: [{ kind: 'five_hour', percentUsed: 100, resetsAt: '2026-12-05T20:00:00.000Z' }] })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await Promise.all([
    $.classic.StopFailure({ error: 'rate_limit' }),
    $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false }),
  ])
  await s.clock.settle()
  const limits = s.reports.filter((r) => r.kind === 'limit')
  expect(limits).toHaveLength(1)
  expect(limits[0].how).toBe('stop_failure')
  // The next turn's limit is reported again.
  await $.turn.start({ text: 'go on', turnId: 't2' })
  await $.classic.StopFailure({ error: 'rate_limit' })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit')).toHaveLength(2)
})

test('an error with no full window, a subagent or an interrupted turn is no limit', async ($, on) => {
  const s = stubs(on, { limits: [{ kind: 'five_hour', percentUsed: 80 }] })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await $.turn.complete({ turnId: 't2', reason: 'error', answer: '', durationMs: 5, isAborted: false, agentId: 'a1' })
  await $.turn.complete({ turnId: 't1', reason: 'aborted', answer: '', durationMs: 5, isAborted: true })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit')).toEqual([])
})

test('a rate limit with no full window is still reported from StopFailure, without a claim', async ($, on) => {
  const s = stubs(on, { answer: '{"switched":false,"reason":"auto_off"}' })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.classic.StopFailure({ error: 'rate_limit' })
  await s.clock.settle()
  const limits = s.reports.filter((r) => r.kind === 'limit')
  expect(limits).toHaveLength(1)
  expect(limits[0].claim).toBe(null)
  expect(limits[0].resets_at_ms).toBe(null)
  expect(s.toasts).toEqual([])
})

test('resumes an idle session as the user, once per request', async ($, on) => {
  const resume = JSON.stringify({ type: 'resume', id: 'r1', text: 'Continue.' })
  const s = stubs(on, { link: [resume, resume] })
  await start($, s.clock)
  expect(s.prompts).toHaveLength(1)
  expect(s.prompts[0].text).toBe('Continue.')
  expect(s.prompts[0].origin).toEqual({ kind: 'plugin', name: 'bascule', asUser: true })
  const answers = s.reports.filter((r) => r.kind === 'resume').map((r) => r.outcome)
  expect(answers).toEqual(['sent', 'duplicate'])
})

test('never sends to a busy session or over a prompt waiting on the person', async ($, on) => {
  const s = stubs(on, {
    state: { status: 'waiting', waitingFor: 'permission prompt' },
    link: [JSON.stringify({ type: 'resume', id: 'r1', text: 'Continue.' })],
  })
  await start($, s.clock)
  expect(s.prompts).toEqual([])
  const r = s.reports.find((x) => x.kind === 'resume')
  expect(r.outcome).toBe('needs_you')
  expect(r.note).toBe('permission prompt')
})

test('introduces the session again when the service asks', async ($, on) => {
  const s = stubs(on, { link: [JSON.stringify({ type: 'hello' }), 'not json', JSON.stringify({ type: 'other' })] })
  await start($, s.clock)
  expect(s.reports.map((r) => r.kind)).toEqual(['hello', 'hello'])
})

const WEEK = [{ kind: 'seven_day', percentUsed: 100, resetsAt: '2026-12-21T09:30:00.000Z' }]
const TAKEN =
  '{"switched":true,"to":"max","message":"Switched to max.","menu":"Usage limit: Claude Bascule switched to max. This session resumes on its own."}'

test('answers the usage-limit menu Claude Code opens after a limit the service takes on', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  await limited($, s.clock)
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toBe('Usage limit: Claude Bascule switched to max. This session resumes on its own.')
  expect(r.isTextDisplayOnly).toBe(true)
  // No menu opened: Claude Code's own command did not run.
  expect(s.commands).toEqual([])
  // Only the first run after the limit is answered: typed again, the menu opens.
  const again = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands.map((c) => c.command)).toEqual(['rate-limit-options'])
  s.closeMenu()
  await again
})

test('lets the menu open when the service does not take the session on', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: '{"switched":false,"reason":"auto_off"}' })
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(1)
  s.closeMenu()
  await run
})

test('leaves other commands, and the menu with no limit before it, alone', async ($, on) => {
  const s = stubs(on, { answer: TAKEN })
  await start($, s.clock)
  await $.command.run(typed('status'))
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands.map((c) => c.command)).toEqual(['status', 'rate-limit-options'])
  s.closeMenu()
  await run
  // An error with no full window is no limit: the menu after it is Claude Code's.
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  const after = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(3)
  s.closeMenu()
  await after
})

test('the menu opens when the service does not answer in time', async ($, on) => {
  const slow = deferred()
  const s = stubs(on, { limits: WEEK, answer: TAKEN, slowLimit: slow.promise })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  // The limit report is still under way when Claude Code opens its menu.
  const stop = $.classic.StopFailure({ error: 'rate_limit' })
  await s.clock.settle()
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(0)
  await s.clock.advance(10000)
  expect(s.commands).toHaveLength(1)
  slow.resolve()
  await stop
  s.closeMenu()
  await run
})

test('a resume waits while the usage-limit menu is open, then goes once it closes', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: '{"switched":false,"reason":"auto_off"}', later: [resumeLine('r1')] })
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  // The link starts again and brings the request while the menu holds the session.
  await s.clock.advance(10000)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([['needs_you', 'limit_menu']])
  // The person closes the menu: the session is idle again and the message goes.
  s.closeMenu()
  await run
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts.map((p) => p.text)).toEqual(['Continue.'])
  expect(outcomes(s)).toEqual([
    ['needs_you', 'limit_menu'],
    ['sent', null],
  ])
})

test('a held resume is not sent once the session went on by itself', async ($, on) => {
  const s = stubs(on, {
    limits: WEEK,
    answer: '{"switched":false,"reason":"auto_off"}',
    later: [resumeLine('r1')],
  })
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  await s.clock.advance(10000)
  // The person picked an option and typed a prompt: a turn started before the session was idle.
  s.closeMenu()
  await run
  await $.session.state({ status: 'idle' })
  await $.turn.start({ text: 'my own prompt', turnId: 't2' })
  await s.clock.advance(1500)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([
    ['needs_you', 'limit_menu'],
    ['busy', null],
  ])
})

test('a cancelled request is not sent when the menu closes', async ($, on) => {
  const s = stubs(on, {
    limits: WEEK,
    answer: '{"switched":false,"reason":"auto_off"}',
    later: [resumeLine('r1'), JSON.stringify({ type: 'cancel', id: 'r1' })],
  })
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  await s.clock.advance(10000)
  s.closeMenu()
  await run
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([['needs_you', 'limit_menu']])
})

test('a resume waits behind another dialog between turns too', async ($, on) => {
  const s = stubs(on, { state: { status: 'waiting', waitingFor: 'dialog open' }, link: [resumeLine('r1')] })
  await start($, s.clock)
  expect(outcomes(s)).toEqual([['needs_you', 'dialog open']])
  s.setState({ status: 'idle' })
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts).toHaveLength(1)
  expect(outcomes(s).at(-1)).toEqual(['sent', null])
})

test('a refused submit is tried again, then reported', async ($, on) => {
  const s = stubs(on, { link: [resumeLine('r1')], submits: [() => ({ drop: 'blocked by a hook' })] })
  await start($, s.clock)
  expect(s.prompts).toHaveLength(1)
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(2)
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(3)
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(3)
  expect(outcomes(s)).toEqual([['refused', 'blocked by a hook']])
})

test('a submit that lands on a second try is sent', async ($, on) => {
  const s = stubs(on, { link: [resumeLine('r1')], submits: [() => ({ drop: 'busy' }), () => ({ text: 'Continue.' })] })
  await start($, s.clock)
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(2)
  expect(outcomes(s)).toEqual([['sent', null]])
})

test('a submit Claude Code holds behind a dialog is reported, then sent when it lands', async ($, on) => {
  const gate = deferred<any>()
  const s = stubs(on, { link: [resumeLine('r1')], submits: [() => gate.promise] })
  await start($, s.clock)
  await s.clock.advance(3000)
  expect(outcomes(s)).toEqual([['needs_you', 'dialog open']])
  gate.resolve({ text: 'Continue.' })
  await s.clock.settle()
  expect(outcomes(s)).toEqual([
    ['needs_you', 'dialog open'],
    ['sent', null],
  ])
})
