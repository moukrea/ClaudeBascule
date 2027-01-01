import { expect, mock, test } from 'claude-code/testing'

type Opts = {
  /** What `$.session.info().state` answers. */
  state?: { status: 'busy' | 'waiting' | 'idle'; waitingFor?: string }
  /** What `$.session.usage().rateLimits` answers. */
  limits?: { kind: string; percentUsed: number; resetsAt?: string }[]
  /** The lines `bascule mod link` prints. */
  link?: string[]
  /** The lines the second and the third `bascule mod link` print (the link starts again after 10 s). */
  later?: string[]
  last?: string[]
  /** `bascule mod link` goes on after its lines, as it does while the service is there. */
  stays?: boolean
  /** What `bascule mod report` prints for a limit. */
  answer?: string
  /** What Claude Code answers to `$.prompt.submit`, in turn (the last one stays). */
  submits?: (() => any)[]
  /** Holds the service's answer to a limit report until it settles. */
  slowLimit?: Promise<void>
  /** Holds its answer to a session that is about to use Claude in Chrome. */
  slowBrowser?: Promise<void>
  /** Holds its answer about a refused request. */
  slowStep?: Promise<void>
  /** The service is away: `bascule mod report` exits 1. */
  down?: () => boolean
  /** What `$.session.id()` answers, in place of `conv-1`; it may throw. */
  id?: () => string
  /** `$.session.version()` fails. */
  noVersion?: boolean
  /** What `bascule mod report` answers to anything but a limit. */
  says?: string | (() => string)
  /** What `$.session.messages()` answers. */
  rows?: { role: string; text: string }[] | (() => { role: string; text: string }[])
  /** What stands in the prompt box. */
  draft?: () => string
  /** Claude Code takes a submitted prompt without starting a turn. */
  noTurn?: boolean
  /** The call that fails now, by its name. */
  broken?: () => string | null
  /** Holds what `$.session.info()` or `$.session.usage()` answers until it settles. */
  slow?: { [call: string]: Promise<void> }
}

/** A promise the test settles. */
function deferred<T = void>() {
  let resolve!: (v: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

/** The person runs a slash command: their Enter empties the prompt box just before. */
async function byHand($: any, clock: any, command: string) {
  await clock.advance(1000)
  await $.prompt.change({ text: '', cursor: 0, origin: { kind: 'clear' } })
  return { run: $.command.run(typed(command)) }
}

/** What the engine raises when it runs a slash command as typed. */
const typed = (command: string) => ({
  command,
  args: '',
  origin: { kind: 'composer' },
  presentation: { isFullscreen: false, columns: 120 },
})

/**
 * Stub every call the mod makes; returns what it sent and showed. With `engine` (the test's `$`), a
 * submitted prompt starts its turn, as in Claude Code.
 */
function stubs(on: any, o: Opts = {}, engine: any = null) {
  const clock = mock.clock(on, { now: 1000 })
  const reports: any[] = []
  const runs: any[] = []
  const spawns: any[] = []
  const prompts: any[] = []
  const toasts: string[] = []
  const logs: string[] = []
  let state = o.state ?? { status: 'idle' }
  let turn = 0
  const call = (name: string, f: (...a: any[]) => any) =>
    on(name, async (...a: any[]) => {
      if (o.broken && o.broken() === name) throw new Error('not in this build')
      if (o.slow && o.slow[name]) await o.slow[name]
      return f(...a)
    })
  on('session.start', () => ({ cwd: '/work/project' }))
  on('session.state', ($: any, e: any) => ({ status: e.status }))
  on('prompt.change', ($: any, e: any) => ({ text: e.text, cursor: e.cursor }))
  on('turn.start', ($: any, e: any) => ({ turnId: e.turnId }))
  on('turn.complete', () => ({ text: '' }))
  on('classic.StopFailure', () => ({}))
  call('session.id', () => ({ value: o.id ? o.id() : 'conv-1' }))
  call('session.info', () => ({ value: { transcriptPath: '/t.jsonl', state } }))
  on('session.version', () => {
    if (o.noVersion) throw new Error('no such call')
    return { value: { version: '2.1.337', base: '2.1.337' } }
  })
  call('session.usage', () => ({ value: { startedAt: 0, context: {}, rateLimits: o.limits ?? [] } }))
  call('session.messages', () => ({ value: typeof o.rows === 'function' ? o.rows() : (o.rows ?? []) }))
  call('process.hookEnv', () => ({ value: { CLAUDE_PID: '4242' } }))
  call('process.run', async ($: any, e: any) => {
    runs.push(e)
    const body = JSON.parse(e.init.stdin)
    if (o.down && o.down()) return { value: { exitCode: 1, stdout: '', stderr: 'bascule: the Claude Bascule service is not running' } }
    reports.push(body)
    const out = body.kind === 'limit' ? (o.answer ?? '{"switched":true,"message":"Switched to the next account."}') : ((typeof o.says === 'function' ? o.says() : o.says) ?? '{"ok":true}')
    if (body.kind === 'limit' && o.slowLimit) await o.slowLimit
    if (body.kind === 'browser' && o.slowBrowser) await o.slowBrowser
    if (body.kind === 'step' && o.slowStep) await o.slowStep
    return { value: { exitCode: 0, stdout: out + '\n', stderr: '' } }
  })
  on('process.spawn', async function* ($: any, e: any) {
    if (o.broken && o.broken() === 'process.spawn') throw new Error('not in this build')
    spawns.push(e)
    const lines = [o.link, o.later, o.last][spawns.length - 1]
    for (const line of lines ?? []) yield { stream: 'stdout', text: line + '\n' }
    if (o.stays) await deferred().promise
    return { value: { code: 0, signal: null } }
  })
  call('prompt.read', () => ({ value: { text: o.draft ? o.draft() : '', cursor: 0 } }))
  on('prompt.submit', async ($: any, e: any) => {
    prompts.push(e)
    const all = o.submits ?? []
    const next = all[Math.min(prompts.length, all.length) - 1]
    const r = await (next ? next() : { text: e.text })
    // Claude Code starts the turn of a prompt it takes, then answers the submit.
    if (typeof r.drop !== 'string' && !o.noTurn && engine) await engine.turn.start({ text: e.text, turnId: `p${++turn}` })
    return r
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
  call('ui.toast', ($: any, e: any) => {
    toasts.push(e.text)
    return { value: undefined }
  })
  call('ui.log', ($: any, e: any) => {
    logs.push(e.text)
    return { value: undefined }
  })
  return {
    clock,
    logs,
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

const WEEK = [{ kind: 'seven_day', percentUsed: 100, resetsAt: '2026-12-21T09:30:00.000Z' }]
const TAKEN =
  '{"switched":true,"to":"max","message":"Switched to max.","menu":"Usage limit: Claude Bascule switched to max. This session resumes on its own."}'
/** What the service says with every answer while it takes limits on. */
const STANDING = '{"ok":true,"standing":{"menu":"Claude Bascule takes this session on.","away":"Claude Bascule is not running."}}'

const line = (type: string, more: object = {}) => JSON.stringify({ type, ...more })
const resumeLine = (id: string, more: object = {}) => line('resume', { id, text: 'Continue.', ...more })
const outcomes = (s: any) => s.reports.filter((r: any) => r.kind === 'resume').map((r: any) => [r.outcome, r.note])
const kinds = (s: any) => s.reports.map((r: any) => r.kind)
const last = (s: any) => s.reports.at(-1)

async function start($: any, clock: any, isInteractive = true) {
  await $.session.start({ surface: isInteractive ? 'terminal' : null, isInteractive, cwd: '/work/project' })
  await clock.settle()
}

/** The person's own prompt, as Claude Code raises it: busy, the prompt, its turn. */
async function asks($: any, clock: any, text: string, turnId: string) {
  await $.session.state({ status: 'busy' })
  await $.turn.start({ text, turnId })
  await $.prompt.submit({ text, wait: false, origin: { kind: 'composer' } })
  await clock.settle()
}

// ---- the session ----------------------------------------------------------------------------

test('registers the session and starts the link', async ($, on) => {
  const s = stubs(on)
  await start($, s.clock)
  expect(s.reports[0]).toEqual({
    kind: 'hello',
    protocol: 2,
    session: 'conv-1.4242',
    conversation: 'conv-1',
    cwd: '/work/project',
    title: 'project',
    titled: false,
    interactive: true,
    status: 'idle',
    waiting_for: null,
    busy_at_ms: null,
    turn_at_ms: null,
    turn_end: null,
    started_ms: 1000,
    pid: 4242,
    claude_version: '2.1.337',
    mod_version: '0.0.0',
    code: '',
    stop: null,
    request: null,
    limits: null,
    limits_at_ms: null,
  })
  expect(s.runs[0].argv).toEqual(['bascule', 'mod', 'report'])
  expect(s.spawns[0].argv).toEqual(['bascule', 'mod', 'link'])
  expect(JSON.parse(s.spawns[0].input)).toEqual({ session: 'conv-1.4242', pid: 4242 })
})

test('a run with nobody at the prompt says so', async ($, on) => {
  const s = stubs(on)
  await start($, s.clock, false)
  expect(s.reports[0].interactive).toBe(false)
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
  await s.clock.settle()
  await $.session.state({ status: 'busy' })
  await s.clock.settle()
  expect(kinds(s)).toEqual(['hello', 'title', 'state'])
  expect(s.reports[1].title).toBe('Fix the login page')
  expect(s.reports[2].status).toBe('busy')
  expect(s.reports[2].busy_at_ms).toBe(1000)
  expect(s.reports[2].at_ms).toBe(1000)
  await $.session.state({ status: 'waiting', waitingFor: 'permission prompt' })
  await s.clock.settle()
  expect([last(s).status, last(s).waiting_for]).toEqual(['waiting', 'permission prompt'])
})

test('a title is never cut inside a character, nor a report lost to half of one', async ($, on) => {
  const s = stubs(on, { link: [line('hello')] })
  await start($, s.clock)
  await $.prompt.submit({ text: 'x'.repeat(58) + '🚀 and more words to say it all', wait: false, origin: { kind: 'composer' } })
  await s.clock.settle()
  expect(last(s).title).toBe('x'.repeat(58) + '🚀…')
  // Another text may be cut elsewhere: half a character is replaced.
  await $.session.state({ status: 'waiting', waitingFor: 'dialog \ud83d' })
  await s.clock.settle()
  expect(last(s).waiting_for).toBe('dialog \ufffd')
})

test('introduces the session again when the service asks', async ($, on) => {
  const s = stubs(on, { link: [line('hello'), 'not json', 'null', line('other')] })
  await start($, s.clock)
  expect(kinds(s)).toEqual(['hello', 'hello'])
})

test('after /clear the reports name the conversation that goes on', async ($, on) => {
  let id = 'conv-1'
  const s = stubs(on, { id: () => id })
  await start($, s.clock)
  await $.prompt.submit({ text: 'First subject', wait: false, origin: { kind: 'composer' } })
  await s.clock.settle()
  // /clear: the process goes on under a new conversation, with no session.start.
  id = 'conv-2'
  await $.session.state({ status: 'idle' })
  await s.clock.settle()
  expect([last(s).conversation, last(s).title, last(s).titled]).toEqual(['conv-2', 'project', false])
  await $.prompt.submit({ text: 'Second subject', wait: false, origin: { kind: 'composer' } })
  await s.clock.settle()
  expect([last(s).conversation, last(s).title]).toEqual(['conv-2', 'Second subject'])
  // The process is still the same session for the service.
  expect(s.reports.every((r) => r.session === 'conv-1.4242')).toBe(true)
})

test('its processes do not start in the folder of the session, which can be gone', async ($, on) => {
  const s = stubs(on)
  await start($, s.clock)
  expect(s.runs[0].init.cwd).toBe('/')
  expect(s.spawns[0].cwd).toBe('/')
})

test('a call that fails at the start does not lose the session', async ($, on) => {
  const s = stubs(on, { noVersion: true })
  await start($, s.clock)
  expect(s.reports[0].claude_version).toBe(null)
  expect(s.spawns).toHaveLength(1)
})

test('a start that fails is tried again', async ($, on) => {
  let ready = false
  const s = stubs(on, {
    id: () => {
      if (!ready) throw new Error('not yet')
      return 'conv-1'
    },
  })
  await start($, s.clock)
  expect(s.reports).toEqual([])
  ready = true
  await s.clock.advance(10000)
  expect(kinds(s)).toEqual(['hello'])
  expect(s.spawns).toHaveLength(1)
})

test('a start that fails is tried again at the next prompt', async ($, on) => {
  let ready = false
  const s = stubs(on, {
    id: () => {
      if (!ready) throw new Error('not yet')
      return 'conv-1'
    },
  })
  await start($, s.clock)
  ready = true
  await asks($, s.clock, 'Fix it', 't1')
  expect(kinds(s)).toEqual(['hello'])
  await s.clock.advance(60000)
  expect(s.reports.filter((r) => r.kind === 'hello')).toHaveLength(1)
})

test('what the service does not hear is said again, whole, until it does', async ($, on) => {
  let down = true
  const s = stubs(on, { down: () => down })
  await start($, s.clock)
  const tries = () => s.runs.length
  expect(tries()).toBe(1)
  await s.clock.advance(10000)
  expect(tries()).toBe(2)
  await s.clock.advance(10000)
  expect(tries()).toBe(2)
  down = false
  await s.clock.advance(10000)
  expect(tries()).toBe(3)
  expect(kinds(s)).toEqual(['hello'])
  // Heard: nothing more to say.
  await s.clock.advance(600000)
  expect(tries()).toBe(3)
})

// ---- a usage limit --------------------------------------------------------------------------

test('a usage limit from StopFailure is reported once, with the full window', async ($, on) => {
  const s = stubs(on, {
    limits: [
      { kind: 'five_hour', percentUsed: 100, resetsAt: '2026-12-05T20:00:00.000Z' },
      { kind: 'seven_day', percentUsed: 40, resetsAt: '2026-12-09T08:00:00.000Z' },
    ],
  })
  await start($, s.clock)
  await limited($, s.clock)
  const limits = s.reports.filter((r) => r.kind === 'limit')
  expect(limits).toHaveLength(1)
  const resets_at_ms = Date.parse('2026-12-05T20:00:00.000Z')
  expect(limits[0]).toMatchObject({ how: 'stop_failure', claim: 'five_hour', resets_at_ms, at_ms: 1001, session: 'conv-1.4242' })
  expect(limits[0].stop).toEqual({
    at_ms: 1001,
    how: 'stop_failure',
    claim: 'five_hour',
    resets_at_ms,
    message: "You've hit your weekly limit",
    menu: false,
  })
  expect(s.toasts).toEqual(['Switched to the next account.'])
})

test('a turn ending in an error while a window is full is a limit (settings hooks skipped)', async ($, on) => {
  const s = stubs(on, { limits: WEEK })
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
  const s = stubs(on, { limits: WEEK })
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
  let limits: any = [{ kind: 'five_hour', percentUsed: 80 }]
  const s = stubs(on, {
    get limits() {
      return limits
    },
  } as any)
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  limits = WEEK
  await $.turn.start({ text: 'go', turnId: 't2' })
  await $.classic.StopFailure({ error: 'rate_limit', agent_id: 'a1' })
  await $.turn.complete({ turnId: 'a', reason: 'error', answer: '', durationMs: 5, isAborted: false, agentId: 'a1' })
  await $.turn.complete({ turnId: 't2', reason: 'aborted', answer: '', durationMs: 5, isAborted: true })
  await s.clock.settle()
  // The subagent's is the account's business, not a stop of the session.
  expect(s.reports.filter((r) => r.kind === 'limit' && !r.agent)).toEqual([])
  expect(last(s).stop).toBe(null)
})

test('an API error that is no usage limit is not reported as one', async ($, on) => {
  // After a switch the session still shows the full week of the account it left.
  const s = stubs(on, { limits: WEEK })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.classic.StopFailure({ error: 'server_error', last_assistant_message: 'API Error: 529 Overloaded.' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit')).toEqual([])
  // The service hears at once how the turn ended: it has the session go on.
  expect(last(s)).toMatchObject({ kind: 'turn', turn_end: 'error', stop: null })
})

test('a full window whose reset has passed is no limit, and names none', async ($, on) => {
  const passed = [{ kind: 'five_hour', percentUsed: 100, resetsAt: '1970-01-01T00:00:00.500Z' }]
  const s = stubs(on, { limits: passed })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit')).toEqual([])
  await $.turn.start({ text: 'go', turnId: 't2' })
  await $.classic.StopFailure({ error: 'rate_limit' })
  await s.clock.settle()
  expect(last(s).stop.claim).toBe(null)
})

test('of two full windows, the one that resets last is named', async ($, on) => {
  const five = { kind: 'five_hour', percentUsed: 100, resetsAt: '2026-12-05T20:00:00.000Z' }
  const s = stubs(on, { limits: [WEEK[0], five] })
  await start($, s.clock)
  await limited($, s.clock)
  expect(last(s).stop.claim).toBe('seven_day')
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

test('every report says the stop until a turn of the main loop starts', async ($, on) => {
  const s = stubs(on, { limits: WEEK })
  await start($, s.clock)
  await limited($, s.clock)
  // A command (/usage, Claude Code's own /rate-limit-options) and a background agent make the
  // session busy: the session is still stopped.
  await $.session.state({ status: 'busy' })
  await $.turn.start({ text: 'look', turnId: 'a', agentId: 'a1' })
  await $.session.state({ status: 'idle' })
  await s.clock.settle()
  expect(last(s).kind).toBe('state')
  expect(last(s).stop.at_ms).toBe(1001)
  await s.clock.advance(5000)
  await $.turn.start({ text: 'go on', turnId: 't2' })
  await s.clock.settle()
  // Said at once, and how it ends: the service waits for it.
  expect(last(s)).toMatchObject({ kind: 'turn', at_ms: 6000, turn_at_ms: 6000, turn_end: null, stop: null })
  await $.turn.complete({ turnId: 't2', reason: 'answer', answer: 'Done.', durationMs: 5, isAborted: false })
  await s.clock.settle()
  expect(last(s)).toMatchObject({ kind: 'turn', turn_at_ms: 6000, turn_end: 'answer' })
  await $.turn.start({ text: 'and on', turnId: 't3' })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'turn')).toHaveLength(2)
})

test('a limit the service did not hear is told once it is back', async ($, on) => {
  let down = false
  const s = stubs(on, { limits: WEEK, answer: TAKEN, down: () => down, later: [line('hello')] })
  await start($, s.clock)
  // The service restarts (an update) while the limit stops the turn.
  down = true
  await limited($, s.clock)
  down = false
  // It is back, does not know the session and asks it to introduce itself.
  await s.clock.advance(10000)
  expect(last(s).kind).toBe('hello')
  expect(last(s).stop.claim).toBe('seven_day')
})

test('a limit Claude Code names is reported even when the usage cannot be read', async ($, on) => {
  let shape: any = null
  const s = stubs(on, {
    get limits() {
      if (!shape) throw new Error('no usage in this session')
      return shape
    },
  } as any)
  await start($, s.clock)
  await limited($, s.clock)
  // A release of Claude Code that says it another way.
  shape = { five_hour: { percentUsed: 100 } }
  await limited($, s.clock, 't2')
  const all = s.reports.filter((r) => r.kind === 'limit')
  expect(all.map((r) => [r.how, r.claim, r.resets_at_ms])).toEqual([
    ['stop_failure', null, null],
    ['stop_failure', null, null],
  ])
})

test('a limit a subagent met is told apart, and does not hide the main loop\'s own', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  // Its own model's: the session can use another one.
  const words = "You've hit your Fable limit · resets Dec 26"
  await $.classic.StopFailure({ error: 'rate_limit', agent_id: 'a1', agent_type: 'general-purpose', last_assistant_message: words, model: 'claude-fable-5-2' })
  await s.clock.settle()
  expect(last(s)).toMatchObject({ kind: 'limit', agent: true, claim: 'seven_day', message: words, model: 'claude-fable-5-2', stop: null })
  // The switch went by, the main loop worked on, and meets the next account's limit.
  await $.classic.StopFailure({ error: 'rate_limit' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  const limits = s.reports.filter((r) => r.kind === 'limit')
  expect(limits.map((r) => r.agent)).toEqual([true, undefined])
  expect(last(s).stop.claim).toBe('seven_day')
})

test("the account's plan refused to a subagent is told, and is no limit", async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.classic.StopFailure({ error: 'oauth_org_not_allowed', agent_id: 'a1', agent_type: 'general-purpose' })
  await s.clock.settle()
  // No window has to do with it, full or not.
  expect(last(s)).toMatchObject({ kind: 'limit', agent: true, plan: true, claim: null, stop: null })
  await $.classic.StopFailure({ error: 'overloaded', agent_id: 'a2', agent_type: 'general-purpose' })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit').length).toBe(1)
})

// The agents view (left arrow at an empty prompt) and `--resume` start a stopped conversation in
// another process: what Claude Code 2.1.352 answers there, the limit's row, then one of its own.
const STOPPED = [
  { role: 'user', text: 'Do it' },
  { role: 'assistant', text: "You've hit your 5-hour limit \u00b7 resets 3:43pm (UTC)" },
  { role: 'assistant', text: 'No response requested.' },
]

test('a process that starts in a stopped conversation says so, and answers the menu opened for it', async ($, on) => {
  const s = stubs(on, { rows: STOPPED, answer: '{"menu":"Claude Bascule takes this session on."}' })
  // Claude Code runs it again as `--resume` opens the conversation, before the mod started.
  const run = $.command.run(typed('rate-limit-options'))
  await start($, s.clock)
  expect(s.reports[0]).toMatchObject({ kind: 'limit', how: 'start', interactive: true })
  expect(s.reports[0].stop).toEqual({ at_ms: 1000, how: 'start', claim: null, resets_at_ms: null, message: STOPPED[1].text, menu: true })
  expect((await run).text).toBe('Claude Bascule takes this session on.')
  expect(s.commands).toEqual([])
})

test('a run with nobody at the prompt has nothing to go on with', async ($, on) => {
  const s = stubs(on, { rows: STOPPED })
  await start($, s.clock, false)
  expect(s.reports[0]).toMatchObject({ kind: 'hello', interactive: false, stop: null })
})

test('a stopped conversation that opens while the service restarts is answered for once it is back', async ($, on) => {
  let down = true
  const s = stubs(on, { rows: STOPPED, answer: '{"menu":"Claude Bascule takes this session on."}', down: () => down })
  await start($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.advance(3000)
  expect(s.reports).toEqual([])
  down = false
  await s.clock.advance(1000)
  expect((await run).text).toBe('Claude Bascule takes this session on.')
  expect(s.commands).toEqual([])
})

test('a stopped conversation opened with /resume is told like one opened with --resume', async ($, on) => {
  let id = 'conv-1'
  let rows: any[] = []
  const s = stubs(on, { id: () => id, rows: () => rows, answer: '{"menu":"Claude Bascule takes this session on."}' })
  await start($, s.clock)
  expect(s.reports.map((r) => r.kind)).toEqual(['hello'])
  // No session.start: Claude Code runs its menu for the conversation the process shows now.
  id = 'conv-2'
  rows = STOPPED
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toBe('Claude Bascule takes this session on.')
  expect(last(s)).toMatchObject({ kind: 'limit', how: 'start', session: 'conv-1.4242', conversation: 'conv-2', stop: { how: 'start' } })
  // One that did not stop.
  id = 'conv-3'
  rows = []
  await $.session.state({ status: 'idle' })
  await s.clock.settle()
  expect(last(s)).toMatchObject({ conversation: 'conv-3', stop: null })
})

test('a conversation that went on since is not stopped', async ($, on) => {
  const s = stubs(on, { rows: [...STOPPED, { role: 'user', text: 'Continue.' }, { role: 'assistant', text: 'Done.' }] })
  await start($, s.clock)
  expect(s.reports[0].stop).toBe(null)
})

// ---- the usage-limit menu -------------------------------------------------------------------

test('answers the usage-limit menu Claude Code opens after a limit the service takes on', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  await limited($, s.clock)
  // An agent that starts meanwhile changes nothing.
  await $.turn.start({ text: 'look', turnId: 'a', agentId: 'a1' })
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toBe('Usage limit: Claude Bascule switched to max. This session resumes on its own.')
  expect(r.isTextDisplayOnly).toBe(true)
  // No menu opened: Claude Code's own command did not run. The service learns that Claude Code
  // will not continue the session by itself.
  expect(s.commands).toEqual([])
  await $.session.state({ status: 'idle' })
  await s.clock.settle()
  expect(last(s).stop.menu).toBe(true)
  // Typed again, the menu opens. (This Claude Code never told of the prompt box: only the first run
  // after a limit is known to be its own.)
  const again = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands.map((c) => c.command)).toEqual(['rate-limit-options'])
  s.closeMenu()
  await again
})

const SWITCHED = 'Usage limit: Claude Bascule switched to max. This session resumes on its own.'

/** Claude Code runs its menu by itself; or it opens, and is closed again. */
async function itsMenu($: any, s: any) {
  const before = s.commands.length
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  const opened = s.commands.length > before
  if (opened) s.closeMenu()
  return opened ? 'it opens' : (await run).text
}

test('the menu is the person\'s when they type it, and Claude Code\'s own is answered each time', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  // Enter on the prompt empties the box too: what is refused at once is no command typed by hand.
  await $.prompt.change({ text: '', cursor: 0, origin: { kind: 'clear' } })
  await limited($, s.clock)
  expect(await itsMenu($, s)).toBe(SWITCHED)
  await s.clock.advance(600000)
  expect(await itsMenu($, s)).toBe(SWITCHED)
  const { run } = await byHand($, s.clock, 'rate-limit-options')
  await s.clock.settle()
  expect(s.commands).toHaveLength(1)
  s.closeMenu()
  await run
  // A plugin's text put in the box, a recalled prompt: no Enter.
  await s.clock.advance(1000)
  await $.prompt.change({ text: 'x', cursor: 1, origin: { kind: 'plugin', name: 'other' } })
  expect(await itsMenu($, s)).toBe(SWITCHED)
})

// Claude Code opens it once a turn that already ran is over, when that one brought no news of the limit: an
// overloaded API, no network, a refused sign-in. The limit is the account's Claude Bascule left.
test('a menu that comes after the resumed turn failed is answered, for as long as the session is tried again', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN, later: [resumeLine('r1')] }, $)
  await start($, s.clock)
  await $.prompt.change({ text: '', cursor: 0, origin: { kind: 'clear' } })
  await limited($, s.clock)
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(1)
  // While its turn runs, as it fails, and long after: the next try can be an hour away.
  expect(await itsMenu($, s)).toBe(SWITCHED)
  await $.classic.StopFailure({ error: 'server_error', last_assistant_message: 'API Error: 529' })
  await $.turn.complete({ turnId: 'p1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  expect(await itsMenu($, s)).toBe(SWITCHED)
  await s.clock.advance(3000000)
  expect(await itsMenu($, s)).toBe(SWITCHED)
  // The next try fails too.
  await $.turn.start({ text: 'Continue.', turnId: 'p2' })
  await $.turn.complete({ turnId: 'p2', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  expect(await itsMenu($, s)).toBe(SWITCHED)
  expect(s.commands).toEqual([])
})

test('once the service is gone, or takes no limit on any more, a menu that comes late opens', async ($, on) => {
  let says = STANDING
  const s = stubs(on, { limits: WEEK, answer: `${TAKEN.slice(0, -1)},${STANDING.slice(1)}`, says: () => says, later: [resumeLine('r1')] }, $)
  await start($, s.clock)
  await $.prompt.change({ text: '', cursor: 0, origin: { kind: 'clear' } })
  await limited($, s.clock)
  await s.clock.advance(10000)
  await $.classic.StopFailure({ error: 'server_error', last_assistant_message: 'API Error: 529' })
  await $.turn.complete({ turnId: 'p1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  expect(await itsMenu($, s)).toBe(SWITCHED)
  // Automatic switching is turned off meanwhile.
  says = '{"ok":true,"standing":null}'
  await $.session.state({ status: 'idle' })
  await s.clock.settle()
  expect(await itsMenu($, s)).toBe('it opens')
})

for (const [how, end] of [
  ['Claude answered', { reason: 'answer', answer: 'Done.', isAborted: false }],
  ['the person stopped it', { reason: 'answer', answer: '', isAborted: true }],
] as const) {
  test(`once ${how}, that limit is over: a menu just behind is answered, a later one opens`, async ($, on) => {
    const s = stubs(on, { answer: TAKEN, later: [resumeLine('r1')] }, $)
    await start($, s.clock)
    await $.prompt.change({ text: '', cursor: 0, origin: { kind: 'clear' } })
    await limited($, s.clock)
    await s.clock.advance(10000)
    await $.turn.complete({ turnId: 'p1', durationMs: 5, ...end })
    expect(await itsMenu($, s)).toBe(SWITCHED)
    await s.clock.advance(3000)
    expect(await itsMenu($, s)).toBe('it opens')
    await $.turn.start({ text: 'more', turnId: 't9' })
    await $.turn.complete({ turnId: 't9', reason: 'answer', answer: 'Done.', durationMs: 5, isAborted: false })
    expect(await itsMenu($, s)).toBe('it opens')
  })
}

test('lets the menu open when the service does not take the session on', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: '{"switched":false,"reason":"auto_off"}', says: STANDING })
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(1)
  s.closeMenu()
  await run
})

test('leaves other commands, and the menu with no limit before it, alone', async ($, on) => {
  const s = stubs(on, { answer: TAKEN, says: STANDING })
  await start($, s.clock)
  await $.command.run(typed('status'))
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands.map((c) => c.command)).toEqual(['status', 'rate-limit-options'])
  s.closeMenu()
  await run
  // An error with no full window is no limit: a menu opened later is the person's.
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.advance(3000)
  const after = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(3)
  s.closeMenu()
  await after
})

test("Claude Code's own menu right after a failed turn says it was a limit", async ($, on) => {
  // A model's weekly limit is in no rate limit of the session, and settings hooks are skipped.
  const s = stubs(on, { answer: TAKEN })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit')).toEqual([])
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toContain('Claude Bascule switched to max')
  expect(s.commands).toEqual([])
  expect(s.reports.filter((r) => r.kind === 'limit')).toHaveLength(1)
  expect(last(s).stop).toMatchObject({ how: 'menu', claim: null })
})

test("the menu Claude Code opens after a subagent's limit is answered too", async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.classic.StopFailure({ error: 'rate_limit', agent_id: 'a1', agent_type: 'general-purpose' })
  await $.turn.complete({ turnId: 't1', reason: 'answer', answer: 'Done.', durationMs: 5, isAborted: false })
  await s.clock.settle()
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toContain('Claude Bascule switched to max')
  expect(s.commands).toEqual([])
  // The session itself is not stopped.
  expect(last(s).stop).toBe(null)
  // The one the person opens then is theirs, and so is one after a later turn.
  const again = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(1)
  s.closeMenu()
  await again
  await $.turn.start({ text: 'more', turnId: 't2' })
  await $.classic.StopFailure({ error: 'rate_limit', agent_id: 'a2', agent_type: 'general-purpose' })
  await $.turn.start({ text: 'more', turnId: 't3' })
  await $.turn.complete({ turnId: 't3', reason: 'answer', answer: 'Done.', durationMs: 5, isAborted: false })
  const later = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(2)
  s.closeMenu()
  await later
})

test('a menu another mod asks for after a limit is its own business', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN })
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run({ ...typed('rate-limit-options'), origin: { kind: 'plugin', name: 'other' } })
  await s.clock.settle()
  expect(s.commands).toHaveLength(1)
  s.closeMenu()
  await run
})

test('the menu opens when the service does not answer in time', async ($, on) => {
  const slow = deferred()
  const s = stubs(on, { limits: WEEK, answer: TAKEN, slowLimit: slow.promise })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  // The limit report is still under way when Claude Code opens its menu.
  const stopped = $.classic.StopFailure({ error: 'rate_limit' })
  await s.clock.settle()
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(0)
  await s.clock.advance(8000)
  expect(s.commands).toHaveLength(1)
  slow.resolve()
  await stopped
  s.closeMenu()
  await run
})

test('a service that restarts at that moment still takes the session on', async ($, on) => {
  let down = false
  const s = stubs(on, { limits: WEEK, says: STANDING, down: () => down })
  await start($, s.clock)
  down = true
  await limited($, s.clock)
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toBe('Claude Bascule takes this session on.')
  expect(s.commands).toEqual([])
  // Back within seconds, it hears the stop.
  down = false
  await s.clock.advance(1000)
  expect(last(s)).toMatchObject({ kind: 'limit', stop: { claim: 'seven_day', menu: true } })
})

test('with the service gone for good the menu opens, and a session it took on is told', async ($, on) => {
  let down = false
  const s = stubs(on, { limits: WEEK, says: STANDING, answer: STANDING, down: () => down, later: [line('service', { up: false })] })
  await start($, s.clock)
  await limited($, s.clock)
  expect(s.toasts).toEqual([])
  down = true
  await s.clock.advance(10000)
  expect(s.toasts).toEqual(['Claude Bascule is not running.'])
  await limited($, s.clock, 't2')
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  expect(s.commands).toHaveLength(1)
  s.closeMenu()
  await run
})

test('a service that is gone is no news to a session it did not take on', async ($, on) => {
  const s = stubs(on, { says: STANDING, link: [line('service', { up: false })] })
  await start($, s.clock)
  await s.clock.settle()
  expect(s.toasts).toEqual([])
})

// ---- the resume -----------------------------------------------------------------------------

test('an idle session is free, even if the end of its turn was not told', async ($, on) => {
  const s = stubs(on, { link: [], later: [resumeLine('r1')] })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await $.session.state({ status: 'idle' })
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(1)
})

test('resumes an idle session as the user, once per request', async ($, on) => {
  const s = stubs(on, { link: [resumeLine('r1'), resumeLine('r1')] }, $)
  await start($, s.clock)
  expect(s.prompts).toHaveLength(1)
  expect(s.prompts[0].text).toBe('Continue.')
  expect(s.prompts[0].origin).toEqual({ kind: 'plugin', name: 'bascule', asUser: true })
  expect(outcomes(s).map((o) => o[0])).toEqual(['sent', 'duplicate'])
  // What became of the request stays in every report.
  expect(last(s).request).toEqual({ id: 'r1', outcome: 'sent', note: null })
})

test('resumes a session a limit stopped, and says that its turn started', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN, later: [resumeLine('r1', { at_ms: 1001, conversation: 'conv-1' })] }, $)
  await start($, s.clock)
  await limited($, s.clock)
  await s.clock.advance(10000)
  expect(s.prompts.map((p) => p.text)).toEqual(['Continue.'])
  expect(outcomes(s)).toEqual([['sent', null]])
  expect(s.reports.filter((r) => r.kind === 'turn')).toHaveLength(1)
  expect(last(s)).toMatchObject({ stop: null, turn_at_ms: 11000 })
})

test('never sends over a prompt waiting on the person', async ($, on) => {
  const s = stubs(on, { state: { status: 'waiting', waitingFor: 'permission prompt' }, link: [resumeLine('r1')] })
  await start($, s.clock)
  await s.clock.advance(60000)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([['needs_you', 'permission prompt']])
})

test('a background agent at work does not keep the stopped main loop from its resume', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN, later: [resumeLine('r1')] }, $)
  await start($, s.clock)
  await limited($, s.clock)
  // `busy` is « a turn or a background agent »: the main loop stopped, its agent goes on.
  s.setState({ status: 'busy' })
  await s.clock.advance(10000)
  expect(outcomes(s)).toEqual([['sent', null]])
  expect(s.prompts.map((p) => p.text)).toEqual(['Continue.'])
})

test('waits while a turn runs, then goes', async ($, on) => {
  const s = stubs(on, { later: [resumeLine('r1')] }, $)
  await start($, s.clock)
  // Put on the list by hand while it works.
  await $.turn.start({ text: 'go', turnId: 't1' })
  s.setState({ status: 'busy' })
  await s.clock.advance(60000)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([['held', 'busy']])
  await $.turn.complete({ turnId: 't1', reason: 'answer', answer: 'Done.', durationMs: 5, isAborted: false })
  s.setState({ status: 'idle' })
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts).toHaveLength(1)
  expect(outcomes(s).at(-1)).toEqual(['sent', null])
})

test('waits while the person is typing, and goes once the text stands still', async ($, on) => {
  let draft = 'and al'
  const s = stubs(on, { draft: () => draft, link: [resumeLine('r1')] }, $)
  await start($, s.clock)
  expect(outcomes(s)).toEqual([['held', 'typing']])
  for (const more of ['and also', 'and also the', 'and also the tests']) {
    draft = more
    await s.clock.advance(12000)
  }
  expect(s.prompts).toEqual([])
  await s.clock.advance(24000)
  expect(s.prompts.map((p) => p.text)).toEqual(['Continue.'])
})

test('sends nothing when the person sends what they were typing', async ($, on) => {
  let draft = 'and al'
  const s = stubs(on, { draft: () => draft, link: [resumeLine('r1')] })
  await start($, s.clock)
  draft = ''
  await asks($, s.clock, 'and also the tests', 't1')
  await s.clock.advance(60000)
  expect(s.prompts.map((p) => p.text)).toEqual(['and also the tests'])
  expect(outcomes(s)).toEqual([
    ['held', 'typing'],
    ['busy', null],
  ])
})

test('sends nothing for a stop that a turn already ended', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN, later: [resumeLine('r1', { at_ms: 1001 })] })
  await start($, s.clock)
  await limited($, s.clock)
  await s.clock.advance(5000)
  await asks($, s.clock, 'go on', 't2')
  await s.clock.advance(5000)
  expect(s.prompts.map((p) => p.text)).toEqual(['go on'])
  expect(outcomes(s)).toEqual([['busy', null]])
})

test('asked again while a request is held, it is one message, under the last name', async ($, on) => {
  const s = stubs(on, { state: { status: 'waiting', waitingFor: 'dialog open' }, link: [resumeLine('r1'), resumeLine('r2'), resumeLine('r2')] }, $)
  await start($, s.clock)
  expect(s.reports.filter((r) => r.kind === 'resume').map((r) => r.id)).toEqual(['r1', 'r2', 'r2'])
  s.setState({ status: 'idle' })
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts).toHaveLength(1)
  expect(last(s).request).toEqual({ id: 'r2', outcome: 'sent', note: null })
})

test('a message Claude Code took without starting a turn can be asked for again', async ($, on) => {
  const s = stubs(on, { noTurn: true, link: [resumeLine('r1')], later: [resumeLine('r2')] }, $)
  await start($, s.clock)
  await s.clock.advance(10000)
  expect(outcomes(s)).toEqual([
    ['sent', null],
    ['sent', null],
  ])
  expect(s.prompts).toHaveLength(2)
})

test('the conversation a limit stopped is not resumed in another one', async ($, on) => {
  let id = 'conv-1'
  const s = stubs(on, { id: () => id, limits: WEEK, answer: TAKEN, later: [resumeLine('r1', { at_ms: 1001, conversation: 'conv-1' })] })
  await start($, s.clock)
  await limited($, s.clock)
  id = 'conv-2'
  await s.clock.advance(10000)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([['gone', null]])
  expect(last(s).stop).toBe(null)
})

/** What the conversation shows before a limit, and once it is refused. */
const WORKED = [
  { role: 'user', text: 'Do it' },
  { role: 'assistant', text: 'Done.' },
]
const REFUSED = [...WORKED, { role: 'user', text: 'Go on' }, { role: 'assistant', text: "You've hit your weekly limit" }]

/** A limit, what the conversation shows at that moment and later on, then the message to send. */
async function asksLater($: any, on: any, atFirst: any[], later: any[]) {
  let rows: any[] = WORKED
  const s = stubs(on, { rows: () => rows, limits: WEEK, answer: TAKEN, later: [resumeLine('r1', { at_ms: 1001, conversation: 'conv-1' })] }, $)
  await start($, s.clock)
  rows = atFirst
  await limited($, s.clock)
  rows = later
  await s.clock.advance(10000)
  return s
}

for (const [where, later] of [
  ['before the refused prompt', WORKED],
  ['its very start', []],
] as const) {
  test(`nothing is sent into a conversation the person took back to ${where}`, async ($, on) => {
    const s = await asksLater($, on, REFUSED, [...later])
    expect(s.prompts).toEqual([])
    expect(outcomes(s)).toEqual([['gone', null]])
    expect(last(s).stop).toBe(null)
  })
}

for (const [what, atFirst, later] of [
  ['this Claude Code never shows its refusal there', WORKED, WORKED],
  ['this Claude Code words its refusal another way there', [...WORKED, { role: 'assistant', text: 'Limit reached.' }], WORKED],
  ['commands pushed the refusal out of sight', REFUSED, Array(5).fill({ role: 'user', text: '/usage' })],
] as const) {
  test(`the message goes when ${what}`, async ($, on) => {
    const s = await asksLater($, on, [...atFirst], [...later])
    expect(outcomes(s)).toEqual([['sent', null]])
    expect(s.prompts).toHaveLength(1)
  })
}

/** The API fails the turn, in the words the conversation shows then; what it shows later on; the message to send. */
async function cutThen($: any, on: any, words: string | null, later: any[]) {
  let rows: any[] = WORKED
  const s = stubs(on, { rows: () => rows, later: [resumeLine('r1', { at_ms: 1001, conversation: 'conv-1' })] }, $)
  await start($, s.clock)
  await $.turn.start({ text: 'Go on', turnId: 't1' })
  rows = [...WORKED, { role: 'user', text: 'Go on' }, { role: 'assistant', text: 'API Error: 529 Overloaded. Try again.' }]
  if (words) await $.classic.StopFailure({ error: 'server_error', last_assistant_message: words })
  await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })
  await s.clock.settle()
  if (later.length) rows = later
  await s.clock.advance(10000)
  return s
}

const OVERLOADED = 'API Error: 529 Overloaded. Try again.'

test('the message goes to a session the API cut', async ($, on) => {
  const s = await cutThen($, on, OVERLOADED, [])
  expect(outcomes(s)).toEqual([['sent', null]])
  expect(s.prompts).toHaveLength(1)
})

test('nothing is sent into a conversation the person took back to before the error that cut it', async ($, on) => {
  const s = await cutThen($, on, OVERLOADED, WORKED)
  expect(outcomes(s)).toEqual([['gone', null]])
  expect(s.prompts).toEqual([])
})

test('where Claude Code does not say its words for the error, the message goes', async ($, on) => {
  const s = await cutThen($, on, null, WORKED)
  expect(outcomes(s)).toEqual([['sent', null]])
})

test('a conversation that moved to another process is not refused there', async ($, on) => {
  const moved = () => ({ drop: '$.prompt.submit is not available in this mode: no session is bound in this process' })
  const s = stubs(on, { link: [resumeLine('r1')], submits: [moved] })
  await start($, s.clock)
  await s.clock.advance(30000)
  expect(outcomes(s)).toEqual([['gone', null]])
})

test('a resume waits while the usage-limit menu is open, then goes once it closes', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: '{"switched":false,"reason":"auto_off"}', later: [resumeLine('r1')] }, $)
  await start($, s.clock)
  await limited($, s.clock)
  const run = $.command.run(typed('rate-limit-options'))
  await s.clock.settle()
  // The link starts again and brings the request while the menu holds the session.
  await s.clock.advance(10000)
  expect(s.prompts).toEqual([])
  expect(outcomes(s)).toEqual([['needs_you', 'limit_menu']])
  // The person closes the menu: the session is idle again and the message goes, a moment later.
  s.closeMenu()
  await run
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1400)
  expect(s.prompts).toEqual([])
  await s.clock.advance(100)
  expect(s.prompts.map((p) => p.text)).toEqual(['Continue.'])
  expect(outcomes(s)).toEqual([
    ['needs_you', 'limit_menu'],
    ['sent', null],
  ])
})

test('a held resume is not sent once the session went on by itself', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: '{"switched":false,"reason":"auto_off"}', later: [resumeLine('r1')] })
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

test('a held resume does not go into another dialog', async ($, on) => {
  const s = stubs(on, { state: { status: 'waiting', waitingFor: 'dialog open' }, link: [resumeLine('r1')] }, $)
  await start($, s.clock)
  // One dialog closes and another opens within the second.
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts).toEqual([])
  s.setState({ status: 'idle' })
  await $.session.state({ status: 'idle' })
  await s.clock.advance(1500)
  expect(s.prompts).toHaveLength(1)
  expect(outcomes(s)).toEqual([
    ['needs_you', 'dialog open'],
    ['sent', null],
  ])
})

test('a cancelled request is not sent when the menu closes', async ($, on) => {
  const s = stubs(on, {
    limits: WEEK,
    answer: '{"switched":false,"reason":"auto_off"}',
    later: [resumeLine('r1'), line('cancel', { id: 'r1' })],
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
  // Withdrawn, not dismissed: the session is still stopped.
  expect(last(s).stop.at_ms).toBe(1001)
})

test('a stop dismissed in the app is not told again', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN, later: [line('cancel', { id: 'r0', at_ms: 1001 }), line('hello')] })
  await start($, s.clock)
  await limited($, s.clock)
  await s.clock.advance(10000)
  expect(last(s)).toMatchObject({ kind: 'hello', stop: null })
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
  const s = stubs(on, { link: [resumeLine('r1')], submits: [() => ({ drop: 'busy' }), () => ({ text: 'Continue.' })] }, $)
  await start($, s.clock)
  await s.clock.advance(10000)
  expect(s.prompts).toHaveLength(2)
  expect(outcomes(s)).toEqual([['sent', null]])
})

test('a submit slowed by a hook of the person is no dialog', async ($, on) => {
  const gate = deferred<any>()
  const s = stubs(on, { link: [resumeLine('r1')], submits: [() => gate.promise] }, $)
  await start($, s.clock)
  await s.clock.advance(4000)
  gate.resolve({ text: 'Continue.' })
  await s.clock.settle()
  expect(outcomes(s)).toEqual([
    ['held', 'busy'],
    ['sent', null],
  ])
})

test('a submit Claude Code holds behind a dialog is reported, then sent when it lands', async ($, on) => {
  const gate = deferred<any>()
  const s = stubs(on, { link: [resumeLine('r1')], submits: [() => gate.promise] }, $)
  await start($, s.clock)
  // A dialog opened as the message went.
  s.setState({ status: 'waiting', waitingFor: 'dialog open' })
  await s.clock.advance(3000)
  expect(outcomes(s)).toEqual([['needs_you', 'dialog open']])
  gate.resolve({ text: 'Continue.' })
  await s.clock.settle()
  expect(outcomes(s)).toEqual([
    ['needs_you', 'dialog open'],
    ['sent', null],
  ])
})

test('while Claude Code holds one message, a second one is not submitted', async ($, on) => {
  const gate = deferred<any>()
  const s = stubs(on, { link: [resumeLine('r1')], later: [line('cancel', { id: 'r1' }), resumeLine('r2')], submits: [() => gate.promise] }, $)
  await start($, s.clock)
  s.setState({ status: 'waiting', waitingFor: 'dialog open' })
  // Its answer came after 3 s: the link ends then, and starts again 10 s later.
  await s.clock.advance(13000)
  expect(outcomes(s)).toEqual([
    ['needs_you', 'dialog open'],
    ['needs_you', 'dialog open'],
  ])
  s.setState({ status: 'idle' })
  await s.clock.advance(20000)
  expect(s.prompts).toHaveLength(1)
  // The first one lands after all: its turn is the one the second asked for.
  gate.resolve({ text: 'Continue.' })
  await s.clock.advance(20000)
  expect(s.prompts).toHaveLength(1)
  expect(last(s).request).toEqual({ id: 'r2', outcome: 'busy', note: null })
})

/** Claude Code continues the session by itself, as it set itself to when the limit stopped it. */
const goesOnItself = ($: any) => $.prompt.submit({ text: 'Your limit has reset. Continue.', wait: false, origin: { kind: 'auto-continuation' } })

test('a session that went on before its limit ended is not told to go on once more when it ends', async ($, on) => {
  const ends = [{ kind: 'five_hour', percentUsed: 100, resetsAt: new Date(121000).toISOString() }]
  const later = [resumeLine('r1', { at_ms: 1001, conversation: 'conv-1', late: 'It went on already.' })]
  const s = stubs(on, { limits: ends, answer: TAKEN, later }, $)
  await start($, s.clock)
  await limited($, s.clock)
  await s.clock.advance(10000)
  expect(s.prompts.map((p) => p.text)).toEqual(['Continue.'])
  // Any other prompt of Claude Code's own goes: before that end, and after.
  await goesOnItself($)
  await s.clock.advance(170000)
  await asks($, s.clock, 'Something else.', 't2')
  expect(s.prompts).toHaveLength(3)
  expect(await goesOnItself($)).toEqual({ drop: 'It went on already.' })
  expect(s.prompts).toHaveLength(3)
  await goesOnItself($)
  expect(s.prompts).toHaveLength(4)
})

for (const [what, late, again] of [
  ['the service has no word for it (an older one)', undefined, false],
  ['another limit stopped the session since', 'It went on already.', true],
] as [string, string | undefined, boolean][]) {
  test(`Claude Code's own continue goes when ${what}`, async ($, on) => {
    const ends = [{ kind: 'five_hour', percentUsed: 100, resetsAt: new Date(121000).toISOString() }]
    const s = stubs(on, { limits: ends, answer: TAKEN, later: [resumeLine('r1', { at_ms: 1001, late })] }, $)
    await start($, s.clock)
    await limited($, s.clock)
    await s.clock.advance(10000)
    if (again) await limited($, s.clock, 't2')
    await s.clock.advance(170000)
    await goesOnItself($)
    expect(s.prompts.map((p) => p.text)).toEqual(['Continue.', 'Your limit has reset. Continue.'])
  })
}

// ---- the usage figures ---------------------------------------------------------------------

const five = (percentUsed: number, resetsAt = '2026-12-21T09:30:00.000Z') => [{ kind: 'five_hour', percentUsed, resetsAt }]
const over = (turnId: string) => ({ turnId, reason: 'answer', answer: 'Done.', durationMs: 5, isAborted: false })

test('while a turn runs, each point more of a window that nears its limit is told at once', async ($, on) => {
  const o: Opts = { limits: five(83.2), says: '{"ok":true,"watch":85}' }
  const s = stubs(on, o)
  await start($, s.clock)
  const told = () => s.reports.filter((r) => r.kind === 'usage').map((r) => r.limits[0].percent)
  await $.turn.start({ text: 'go', turnId: 't1' })
  for (const percent of [84.9, 85.1, 85.6, 86, 99.5]) {
    o.limits = five(percent)
    await s.clock.advance(20000)
  }
  expect(told()).toEqual([85.1, 86, 99.5])
  // Another turn while one is watched: once each all the same.
  await $.turn.start({ text: 'go on', turnId: 't2' })
  o.limits = five(100)
  await s.clock.advance(20000)
  expect(told()).toEqual([85.1, 86, 99.5, 100])
  // The turn is over: nothing moves until the next one.
  await $.turn.complete(over('t2'))
  await s.clock.advance(20000)
  o.limits = five(85, '2026-12-21T14:30:00.000Z')
  await s.clock.advance(60000)
  expect(told()).toHaveLength(4)
})

test('each report has the last figures, and since when', async ($, on) => {
  const o: Opts = { limits: five(40) }
  const s = stubs(on, o)
  await start($, s.clock)
  const reset = Date.parse('2026-12-21T09:30:00.000Z')
  expect(last(s).limits).toEqual([{ kind: 'five_hour', percent: 40, resets_at_ms: reset }])
  expect(last(s).limits_at_ms).toBe(1000)
  // The same ones later: they are still those of an answer of then.
  await s.clock.advance(5000)
  await $.session.state({ status: 'busy' })
  await s.clock.settle()
  expect(last(s).limits_at_ms).toBe(1000)
  o.limits = five(41)
  await $.session.state({ status: 'idle' })
  await s.clock.settle()
  expect(last(s).limits_at_ms).toBe(6000)
})

test('without figures (an API key), a report has none', async ($, on) => {
  const s = stubs(on, {})
  await start($, s.clock)
  expect(last(s).limits).toBe(null)
})

// ---- the service's other commands -----------------------------------------------------------

// A page with a link on two accounts: `one` is the account the session published it on.
const ONE = 'https://claude.ai/code/artifact/a0000000-0000-4000-8000-000000000001'
const TWO = 'https://claude.ai/code/artifact/a0000000-0000-4000-8000-000000000002'
const PLAN = { title: 'Plan', file: '/work/project/plan.html', last: ONE, last_ms: 900 }
const onTwo = { ...PLAN, to: TWO, version: 'v7', others: [ONE] }
const onOne = { ...PLAN, to: ONE, version: null, others: [TWO] }
const pagesLine = (pages: object[], conversation = 'conv-1') => line('pages', { conversation, pages })
const typing = (text: string, more: object = {}) => ({ text, wait: false as const, origin: { kind: 'composer' as const }, ...more })

test('the model learns the links its pages have on another account with the next prompt, once', async ($, on) => {
  const other = { ...onTwo, title: 'Report', last: TWO }
  const s = stubs(on, { link: [pagesLine([]), pagesLine([onTwo, other])], later: [pagesLine([onOne])] })
  await start($, s.clock)
  // A command goes to no model.
  await $.prompt.submit(typing('/usage', { command: 'usage' }))
  await $.prompt.submit(typing('Go on', { context: ['mine'] }))
  await $.prompt.submit(typing('And then'))
  // Back on the first account: the page's own link is the good one again.
  await s.clock.advance(10000)
  await $.prompt.submit(typing('At last'))
  await $.prompt.submit(typing('Once more'))
  const said = s.prompts.map((p) => p.context ?? [])
  expect(said.map((c) => c.length)).toEqual([0, 2, 0, 1, 0])
  expect(said[1][0]).toBe('mine')
  expect(said[1][1]).toContain(`- Plan: ${TWO} (version v7), before: ${ONE}`)
  expect(said[1][1]).not.toContain('Report')
  expect(said[3][0]).toContain(`- Plan: ${ONE}, before: ${TWO}`)
})

test('what is known of another conversation is kept to it', async ($, on) => {
  // A service that starts again says what it knows once the session introduced itself.
  const s = stubs(on, { link: [pagesLine([onTwo]), line('hello'), pagesLine([onTwo], 'conv-0')] })
  const calls = artifactTools(on)
  await start($, s.clock)
  await $.prompt.submit(typing('Go on'))
  expect(s.prompts[0].context ?? []).toEqual([])
  expect((await $.tool.call({ tool: 'Artifact', file_path: '/work/project/plan.html' } as any)).deny).toBeUndefined()
  expect(calls).toHaveLength(1)
})

/** What stands for the artifact tools: each call that reaches them, and an answer. */
function artifactTools(on: any, answer: () => object = () => ({ result: 'done' })) {
  const calls: any[] = []
  on('tool.call', ($: any, e: any) => {
    calls.push(e)
    return answer()
  })
  return calls
}

test('a call that names a page by its link on another account is not made', async ($, on) => {
  const s = stubs(on, { link: [pagesLine([onTwo])], stays: true })
  const calls = artifactTools(on)
  await start($, s.clock)
  const call = async (tool: string, more: object) => (await $.tool.call({ tool, ...more } as any)).deny ?? null
  const connector = 'mcp__claude-artifacts__publish_files'
  // By its id, as the connector takes it; it says where the page is.
  expect(await call(connector, { slug: ONE.split('/').pop(), files: [] })).toContain(`${TWO} (version v7)`)
  expect(calls).toHaveLength(0)
  // The model knows now: the next prompt says nothing. One that insists is not held up.
  await $.prompt.submit(typing('Go on'))
  expect(s.prompts[0].context ?? []).toEqual([])
  expect(await call(connector, { slug: ONE, files: [] })).toBeNull()
  await s.clock.advance(6 * 60000)
  // The same id in base 58.
  expect(await call('mcp__claude-artifacts__read_artifact', { slug: 'LkwArLszcuhTqGrCN11vF2' })).toContain(TWO)
  // The right link, another page, another tool.
  await s.clock.advance(6 * 60000)
  expect(await call(connector, { slug: TWO, files: [] })).toBeNull()
  expect(await call(connector, { files: [] })).toBeNull()
  expect(await call('WebFetch', { url: ONE })).toBeNull()
})

test("Claude Code's own tool, given the file only, would publish to the link of the account before", async ($, on) => {
  const s = stubs(on, { link: [pagesLine([onTwo])], stays: true })
  let answer: object = { result: 'done' }
  const calls = artifactTools(on, () => answer)
  await start($, s.clock)
  const publish = async (more: object) => (await $.tool.call({ tool: 'Artifact', ...more } as any)).deny ?? null
  const minutes = () => s.clock.advance(6 * 60000)
  expect(await publish({ file_path: 'plan.html' })).toContain(TWO)
  expect(await publish({ file_path: 'other.html' })).toBeNull()
  // It could not go there: nothing changed.
  await minutes()
  answer = { result: 'read it first', isError: true }
  expect(await publish({ file_path: 'plan.html', url: TWO })).toBeNull()
  expect(await publish({ file_path: '/work/project/plan.html' })).toContain(TWO)
  // Published there: the tool has that link for the file from now on.
  await minutes()
  answer = { result: 'done' }
  expect(await publish({ file_path: 'plan.html', url: TWO })).toBeNull()
  expect(await publish({ file_path: 'plan.html' })).toBeNull()
  expect(calls).toHaveLength(4)
})

test('a page published anew all the same keeps the link its session gave it', async ($, on) => {
  const s = stubs(on, { link: [pagesLine([onTwo])], stays: true })
  artifactTools(on)
  await start($, s.clock)
  const publish = async () => (await $.tool.call({ tool: 'Artifact', file_path: 'plan.html' } as any)).deny ?? null
  expect(await publish()).toContain(TWO)
  expect(await publish()).toBeNull()
  await s.clock.advance(6 * 60000)
  expect(await publish()).toBeNull()
})

test('takes a newer mod while the session is idle', async ($, on) => {
  const s = stubs(on, { link: [line('reload')] })
  await start($, s.clock)
  expect(s.commands.map((c) => c.command)).toEqual(['reload-plugins'])
})

test('does not reload over a stop, a turn or a held resume', async ($, on) => {
  const s = stubs(on, { limits: WEEK, answer: TAKEN, later: [line('reload')] })
  await start($, s.clock)
  await limited($, s.clock)
  await s.clock.advance(10000)
  expect(s.commands).toEqual([])
})

test('does not reload over a message it holds', async ($, on) => {
  let typed = 0
  const s = stubs(on, { draft: () => `one more word ${typed++}`, link: [resumeLine('r1')], later: [line('reload')] })
  await start($, s.clock)
  await s.clock.advance(13000)
  expect(s.spawns).toHaveLength(2)
  expect(s.prompts).toEqual([])
  expect(s.commands).toEqual([])
})

test('does not reload a run with nobody at the prompt', async ($, on) => {
  const s = stubs(on, { link: [line('reload')] })
  await start($, s.clock, false)
  await s.clock.settle()
  expect(s.commands).toEqual([])
})

test('does not reload a busy session', async ($, on) => {
  const s = stubs(on, { state: { status: 'busy' }, link: [line('reload')] })
  await start($, s.clock)
  expect(s.commands).toEqual([])
})

// ---- Claude in Chrome -------------------------------------------------------------------------

/** What a tool's call answers here, in Claude Code's place; the names of those that ran. */
function tools(on: any) {
  const ran: string[] = []
  on('tool.call', ($: any, e: any) => {
    ran.push(e.tool)
    return { result: 'done' }
  })
  return ran
}

test('a call of Claude in Chrome goes on once the service answered, and holds no other report', async ($, on) => {
  const gate = deferred()
  const s = stubs(on, { slowBrowser: gate.promise })
  const ran = tools(on)
  await start($, s.clock)
  const call = $.tool.call({ tool: 'mcp__claude-in-chrome__navigate', url: 'https://example.com' })
  await s.clock.settle()
  expect(ran).toEqual([])
  expect(last(s).kind).toBe('browser')
  expect(last(s).session).toBe('conv-1.4242')
  await $.session.state({ status: 'busy' })
  await s.clock.settle()
  expect(last(s).kind).toBe('state')
  gate.resolve()
  await call
  expect(ran).toEqual(['mcp__claude-in-chrome__navigate'])
})

test('other tools are not told, and a service that is away holds nothing', async ($, on) => {
  let away = false
  const s = stubs(on, { down: () => away })
  const ran = tools(on)
  await start($, s.clock)
  const before = s.runs.length
  await $.tool.call({ tool: 'Bash', command: 'true' })
  await $.tool.call({ tool: 'mcp__other__navigate' })
  expect(s.runs.length).toBe(before)
  away = true
  await $.tool.call({ tool: 'mcp__claude-in-chrome__computer' })
  expect(ran).toEqual(['Bash', 'mcp__other__navigate', 'mcp__claude-in-chrome__computer'])
})

// ---- the session comes first ----------------------------------------------------------------

test('a limit whose check ends after the next turn began is not told', async ($, on) => {
  const gate = deferred()
  const s = stubs(on, { answer: TAKEN, limits: WEEK, slow: { 'session.usage': gate.promise } })
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  const failed = $.classic.StopFailure({ error: 'rate_limit' })
  await s.clock.settle()
  await $.turn.start({ text: 'again', turnId: 't2' })
  gate.resolve()
  await failed
  await s.clock.settle()
  expect(s.reports.filter((r) => r.kind === 'limit')).toEqual([])
  expect(last(s).stop).toBe(null)
})

test('a start that hangs holds the session three seconds at most', async ($, on) => {
  const s = stubs(on, { slow: { 'session.info': new Promise(() => {}) } })
  let started = false
  const run = $.session.start({ surface: 'terminal', isInteractive: true, cwd: '/work/project' }).then(() => (started = true))
  await s.clock.advance(2900)
  expect(started).toBe(false)
  await s.clock.advance(200)
  await run
})

for (const broken of ['session.info', 'session.usage', 'session.messages', 'process.run', 'process.spawn', 'process.hookEnv', 'prompt.read', 'ui.toast', 'session.id']) {
  test(`Claude Code goes on whatever fails in the mod: ${broken}`, async ($, on) => {
    let armed = false
    const s = stubs(on, { limits: WEEK, answer: TAKEN, link: [resumeLine('r1')], broken: () => (armed ? broken : null) })
    await start($, s.clock)
    armed = true
    expect(await $.turn.start({ text: 'go', turnId: 't1' })).toEqual({ turnId: 't1' })
    expect(await $.session.state({ status: 'busy' })).toEqual({ status: 'busy' })
    await $.classic.StopFailure({ error: 'rate_limit' })
    expect(await $.turn.complete({ turnId: 't1', reason: 'error', answer: '', durationMs: 5, isAborted: false })).toEqual({ text: '' })
    expect(await $.prompt.submit({ text: 'hello', origin: { kind: 'composer' } })).toMatchObject({ text: 'hello' })
    expect(await $.command.run({ command: 'usage', args: '', origin: { kind: 'composer' } })).toEqual({ text: '' })
  })
}

// ---- a refused request ----------------------------------------------------------------------------

const STREAM = [{ kind: 'text', index: 0, text: 'All ' }, { kind: 'text', index: 0, text: 'done.' }, { kind: 'stop', stopReason: 'end_turn', usage: null }]

/**
 * Claude Code's requests: each streams what one of `all` holds (the last one stays); nothing: it is refused.
 * (What Claude Code says of a refusal is a chunk no test can make: the lab tries it.)
 */
function requests(on: any, all: any[][]) {
  const seen: any[] = []
  on('turn.step', async function* ($: any, e: any) {
    seen.push(e)
    const chunks = all[Math.min(seen.length, all.length) - 1]
    for (const c of chunks) yield c
    const answer = chunks.map((c) => c.text ?? '').join('')
    return { turnId: e.turnId, index: e.index, answer, toolUses: [], stopReason: chunks.length ? 'end_turn' : null, usage: null }
  })
  return seen
}

/** One request of a turn, as Claude Code makes it: what leaves the mod, and its result. */
async function asksClaude($: any, more: object = {}) {
  const stream = $.turn.step({ turnId: 't1', index: 0, model: 'claude-opus-5-5', messageCount: 3, ...more })
  const kinds: string[] = []
  for (;;) {
    const c = await stream.next()
    if (c.done) return { kinds, result: c.value }
    kinds.push(c.value.kind)
  }
}

const steps = (s: any) => s.reports.filter((r: any) => r.kind === 'step')

test('a request that is answered goes through as it came', async ($, on) => {
  const s = stubs(on)
  const seen = requests(on, [STREAM])
  await start($, s.clock)
  const { kinds: chunks, result } = await asksClaude($)
  expect(chunks).toEqual(['text', 'text', 'stop'])
  expect([result.answer, result.stopReason]).toEqual(['All done.', 'end_turn'])
  expect(seen).toHaveLength(1)
  expect(kinds(s)).toEqual(['hello'])
})

test('a refused request goes again once the service says so', async ($, on) => {
  const s = stubs(on, { limits: WEEK, says: '{"again":true,"message":"Weekly limit: switched to max."}' })
  const seen = requests(on, [[], [], STREAM])
  await start($, s.clock)
  const { kinds: chunks, result } = await asksClaude($, { agentId: 'a1' })
  expect(chunks).toEqual(['text', 'text', 'stop'])
  expect(result.answer).toBe('All done.')
  expect(seen).toHaveLength(3)
  expect(steps(s).map((r: any) => [r.agent, r.model, r.claim, r.tries])).toEqual([
    [true, 'claude-opus-5-5', 'seven_day', 0],
    [true, 'claude-opus-5-5', 'seven_day', 1],
  ])
  // That window was full before: nothing says that this is what refused it.
  expect(steps(s).map((r: any) => r.stale)).toEqual([true, true])
  expect(steps(s)[0].session).toBe('conv-1.4242')
  expect(steps(s)[0].sent_ms <= steps(s)[0].at_ms).toBe(true)
  expect(s.toasts).toEqual(['Weekly limit: switched to max.', 'Weekly limit: switched to max.'])
})

test('a refusal goes its way when nothing can be done, or the service is not there', async ($, on) => {
  let down = false
  const s = stubs(on, { says: () => (steps(s).length ? '{"again":false}' : '{"ok":true}'), down: () => down })
  const seen = requests(on, [[]])
  await start($, s.clock)
  for (down of [false, true]) expect((await asksClaude($)).result.stopReason).toBe(null)
  expect(seen).toHaveLength(2)
  expect(steps(s)).toHaveLength(1)
  expect(s.toasts).toEqual([])
})

test('a refused request is not made again for ever', async ($, on) => {
  const s = stubs(on, { says: '{"again":true}' })
  const seen = requests(on, [[]])
  await start($, s.clock)
  expect((await asksClaude($)).result.stopReason).toBe(null)
  expect(seen).toHaveLength(9)
})

test('the menu Claude Code opens for a limit met in a step is answered, once the turn is over', async ($, on) => {
  const s = stubs(on, { limits: WEEK, says: STANDING }, $)
  requests(on, [[]])
  await start($, s.clock)
  await $.turn.start({ text: 'go', turnId: 't1' })
  await asksClaude($)
  await $.turn.complete({ turnId: 't1', reason: 'aborted', answer: '', durationMs: 5, isAborted: true })
  await s.clock.settle()
  const r = await $.command.run(typed('rate-limit-options'))
  expect(r.text).toContain('Claude Bascule takes this session on.')
})

test('a window that the refusal filled is told as what refused it, once', async ($, on) => {
  const limits: any[] = [{ kind: 'seven_day', percentUsed: 97, resetsAt: WEEK[0].resetsAt }]
  const s = stubs(on, { limits, says: '{"again":true}' })
  let n = 0
  on('turn.step', async function* ($: any, e: any) {
    // The answer that refuses it says how full the week is.
    limits[0] = { ...limits[0], percentUsed: 100 }
    n += 1
    if (n === 3) yield STREAM[2]
    return { turnId: e.turnId, index: e.index, answer: '', toolUses: [], stopReason: n === 3 ? 'end_turn' : null, usage: null }
  })
  await start($, s.clock)
  await asksClaude($)
  expect(steps(s).map((r: any) => [r.claim, r.stale])).toEqual([
    ['seven_day', false],
    ['seven_day', true],
  ])
})

test('the question about a refused request does not wait behind the reports, and says whose it is', async ($, on) => {
  const report = deferred()
  const s = stubs(on, { limits: WEEK, slowLimit: report.promise, says: '{"again":false}' })
  requests(on, [[]])
  await start($, s.clock)
  // An agent's limit is being told, and the service is slow to answer.
  const told = $.classic.StopFailure({ error: 'rate_limit', agent_id: 'a1' })
  await asksClaude($)
  expect(steps(s).map((r: any) => r.agent)).toEqual([false])
  report.resolve()
  await told
})

/** The service takes its time over a refused request: what the session shows after so long, and once it is over. */
async function waitsFor($: any, on: any, more: object) {
  const answer = deferred()
  const s = stubs(on, { slowStep: answer.promise, says: '{"again":false,"standing":{"holds":"It waits."}}' })
  requests(on, [[]])
  await start($, s.clock)
  const done = asksClaude($, more)
  await s.clock.advance(7000)
  const before = [...s.toasts]
  await s.clock.advance(1000)
  const after = [...s.toasts]
  answer.resolve()
  await done
  await s.clock.advance(20000)
  return [before, after, s.toasts]
}

test('a request that waits for long is told of once', async ($, on) => {
  expect(await waitsFor($, on, {})).toEqual([[], ['It waits.'], ['It waits.']])
})

test("nothing is said of an agent's that waits", async ($, on) => {
  expect(await waitsFor($, on, { agentId: 'a1' })).toEqual([[], [], []])
})

// ---- another account ------------------------------------------------------------------------

/** What the service says as Claude Code goes to another account, at this moment. */
const went = (from: string, to: string, at_ms: number, more: object = {}) =>
  line('account', { from, to, at_ms, lang: 'en', text: `Now on ${to}: read again ({n} tokens).`, more: 'Its thinking stays there.', ...more })

/** What a session on an account of the list is told of its usage. */
const SOME = [{ kind: 'seven_day', percentUsed: 12, resetsAt: '2026-12-21T09:30:00.000Z' }]

/** Requests that are answered, having had `written[i]` tokens written to the cache of the account (the last one stays). */
function answers(on: any, written: number[], kept = 21000) {
  let n = 0
  on('turn.step', async function* ($: any, e: any) {
    const cache_creation_input_tokens = written[Math.min(n++, written.length - 1)]
    for (const c of STREAM) yield c
    const usage = { model: e.model, input_tokens: 2, output_tokens: 9, cache_read_input_tokens: kept, cache_creation_input_tokens }
    return { turnId: e.turnId, index: e.index, answer: 'All done.', toolUses: [], stopReason: 'end_turn', usage }
  })
}

const rereads = (s: any) => s.reports.filter((r: any) => r.kind === 'reread').map((r: any) => r.tokens)
/** Earlier than any switch below, which the session hears of ten seconds after its start. */
const BEFORE = { model: 'claude-opus-5-6[1m]', messageCount: 9 }
const AFTER = { model: 'claude-opus-5-6[1m]', messageCount: 11 }

test("Claude's first answer on another account says that it read the conversation again, once", async ($, on) => {
  const s = stubs(on, { limits: SOME, later: [went('Pro', 'Max', 5000)] })
  answers(on, [90000, 90000, 313836, 90000])
  await start($, s.clock)
  await asksClaude($, BEFORE)
  await s.clock.advance(10000)
  // An agent's own conversation is not this one.
  await asksClaude($, { ...AFTER, agentId: 'a1' })
  expect(s.logs).toEqual([])
  for (let i = 0; i < 2; i++) await asksClaude($, AFTER)
  await s.clock.settle()
  expect(s.logs).toEqual(['Now on Max: read again (314,000 tokens). Its thinking stays there.'])
  expect(rereads(s)).toEqual([313838])
})

test('of a model whose thinking any account can read, nothing is said to stay behind', async ($, on) => {
  const s = stubs(on, { limits: SOME, later: [went('Pro', 'Max', 5000)] })
  answers(on, [50000])
  await start($, s.clock)
  await asksClaude($)
  await s.clock.advance(10000)
  // The one that answers now did not write it.
  await asksClaude($, AFTER)
  expect(s.logs).toEqual(['Now on Max: read again (50,000 tokens).'])
})

for (const [what, later, o] of [
  ['back on the account of its last answer', [went('Pro', 'Max', 5000), went('Max', 'Pro', 6000)], {}],
  ['little of it is new there', [went('Pro', 'Max', 5000)], { written: 30000 }],
  ['the conversation has just begun, or another process held it before', [went('Pro', 'Max', 5000)], { first: false }],
  ['it is compacted, or taken back, meanwhile', [went('Pro', 'Max', 5000)], { then: { ...AFTER, messageCount: 4 } }],
  ['another conversation is opened in its place', [went('Pro', 'Max', 5000)], { moves: true }],
  ['a request made before the switch is answered', [went('Pro', 'Max', 50000)], {}],
  ['a long step is added to what the account has of it', [went('Pro', 'Max', 5000)], { kept: 300000 }],
  ['the session has a key of its own', [went('Pro', 'Max', 5000)], { limits: [] }],
  ['nobody was signed in before', [line('account', { from: null, to: 'Pro', at_ms: 5000, text: 'Now on Pro.' })], {}],
] as const) {
  test(`nothing is said to be read again: ${what}`, async ($, on) => {
    const { written = 90000, kept, limits = SOME, first = true, then = AFTER, moves = false } = o as any
    let id = 'conv-1'
    const s = stubs(on, { limits, later: [...later], id: () => id })
    answers(on, [written], kept)
    await start($, s.clock)
    if (first) await asksClaude($, BEFORE)
    await s.clock.advance(10000)
    if (moves) id = 'conv-2'
    await asksClaude($, then)
    await s.clock.settle()
    expect(s.logs).toEqual([])
    expect(rereads(s)).toEqual([])
  })
}

test('the next switch is told of too, from where the session has come to', async ($, on) => {
  const s = stubs(on, { limits: SOME, later: [went('Pro', 'Max', 5000)], last: [went('Max', 'Pro', 15000)] })
  answers(on, [90000])
  await start($, s.clock)
  for (let i = 0; i < 3; i++) {
    await asksClaude($)
    await s.clock.advance(10000)
  }
  expect(s.logs).toEqual(['Now on Max: read again (90,000 tokens).', 'Now on Pro: read again (90,000 tokens).'])
})

test('a switch the session hears of after the answer is told of all the same', async ($, on) => {
  const s = stubs(on, { limits: SOME, later: [went('Pro', 'Max', 1500)] })
  answers(on, [3000, 90000, 700])
  await start($, s.clock)
  for (const ms of [0, 1000, 1000]) {
    await s.clock.advance(ms)
    await asksClaude($)
  }
  expect(s.logs).toEqual([])
  await s.clock.advance(8000)
  expect(s.logs).toEqual(['Now on Max: read again (90,000 tokens).'])
  expect(rereads(s)).toEqual([90002])
})

test('where Claude Code keeps its sign-in for a while, an answer that read little says nothing yet', async ($, on) => {
  const s = stubs(on, { limits: SOME, later: [went('Pro', 'Max', 10500, { keeps_ms: 31000 })] })
  answers(on, [90000, 400, 90000])
  await start($, s.clock)
  await asksClaude($)
  await s.clock.advance(10000)
  // Still on Pro, then there.
  await asksClaude($)
  expect(s.logs).toEqual([])
  await asksClaude($)
  expect(s.logs).toEqual(['Now on Max: read again (90,000 tokens).'])
})

test('a refused request that goes again on another account counts from then', async ($, on) => {
  const s = stubs(on, { limits: WEEK, later: [went('Pro', 'Max', 5000)], says: '{"again":true}' })
  let n = 0
  on('turn.step', async function* ($: any, e: any) {
    n += 1
    const refused = n === 2
    if (!refused) for (const c of STREAM) yield c
    const usage = refused ? null : { model: e.model, input_tokens: 0, output_tokens: 1, cache_read_input_tokens: 0, cache_creation_input_tokens: 90000 }
    return { turnId: e.turnId, index: e.index, answer: '', toolUses: [], stopReason: refused ? null : 'end_turn', usage }
  })
  await start($, s.clock)
  await asksClaude($)
  await s.clock.advance(10000)
  await asksClaude($)
  expect(n).toBe(3)
  expect(s.logs).toEqual(['Now on Max: read again (90,000 tokens).'])
})
