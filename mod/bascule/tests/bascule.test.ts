import { expect, mock, test } from 'claude-code/testing'

type Opts = {
  /** What `$.session.info().state` answers. */
  state?: { status: 'busy' | 'waiting' | 'idle'; waitingFor?: string }
  /** What `$.session.usage().rateLimits` answers. */
  limits?: { kind: string; percentUsed: number; resetsAt?: string }[]
  /** The lines `bascule mod link` prints. */
  link?: string[]
  /** What `bascule mod report` prints for a limit. */
  answer?: string
}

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
  on('process.run', ($: any, e: any) => {
    runs.push(e)
    const body = JSON.parse(e.init.stdin)
    reports.push(body)
    const out = body.kind === 'limit' ? (o.answer ?? '{"switched":true,"message":"Switched to the next account."}') : '{"ok":true}'
    return { value: { exitCode: 0, stdout: out + '\n', stderr: '' } }
  })
  on('process.spawn', async function* ($: any, e: any) {
    spawns.push(e)
    if (spawns.length === 1) for (const line of o.link ?? []) yield { stream: 'stdout', text: line + '\n' }
    return { value: { code: 0, signal: null } }
  })
  on('prompt.submit', ($: any, e: any) => {
    prompts.push(e)
    return { text: e.text }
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
    setState(s: any) {
      state = s
    },
  }
}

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
