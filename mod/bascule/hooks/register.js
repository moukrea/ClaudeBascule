// Claude Bascule's mod for Claude Code.
//
// - Registers the session with the Claude Bascule service (`bascule mod report`) and keeps it
//   registered: a `bascule mod link` child polls the service for the session's life and prints
//   the service's commands, one JSON object per line.
// - Reports a turn stopped by a usage limit (`bascule mod report`), which the service handles as
//   any limit report: it switches accounts, or marks the account exhausted.
// - Resumes the session when the service asks: the resume message is submitted as the user's own,
//   only while the session is idle, and once per request.
//
// It never reads credentials: the service and `bascule` own them, and no token passes here.
import { BASCULE, STATE, VERSION } from './where.js'

/** How long to wait before the link starts again after it ended (service gone, update). */
const RESTART_MS = 10000
/** A report that takes longer than this is dropped. */
const REPORT_MS = 15000

/** The session as the service shows it; set at session.start. */
let me = null
/** The main loop's current turn, whether its limit was already reported, and the check under way. */
let turn = { id: null, limited: false, check: null }
/** Resume requests already submitted, by id: never twice. */
const submitted = new Set()
/** Reports go one at a time, in the order of the events. */
let reports = Promise.resolve(null)

export function register(on) {
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    await begin($, e)
    return started
  })

  on('session.state', async ($, e, next) => {
    const result = await next(e)
    if (me) {
      const at = await $.clock.now()
      if (e.status === 'busy') me.busy_at_ms = at
      me.status = e.status
      me.waiting_for = e.waitingFor ?? null
      report($, { kind: 'state', status: e.status, waiting_for: me.waiting_for, at_ms: at })
    }
    return result
  })

  on('prompt.submit', async ($, e, next) => {
    const result = await next(e)
    // The first prompt the person (or the SDK host, `claude -p`) gave names the session.
    const kind = e.origin && e.origin.kind
    const typed = kind === 'composer' || kind === 'bridge' || kind === 'sdk'
    if (me && !me.titled && typed && !e.command && result && typeof result.drop !== 'string') {
      me.titled = true
      me.title = titleOf(e.text, me.cwd)
      report($, { kind: 'title', title: me.title })
    }
    return result
  })

  on('turn.start', ($, e, next) => {
    if (e.agentId === undefined) turn = { id: e.turnId, limited: false, check: null }
    return next(e)
  })

  // Where settings hooks run, Claude Code says why the turn stopped.
  on('classic.StopFailure', async ($, e, next) => {
    const result = await next(e)
    if (e.error === 'rate_limit') await limitHit($, 'stop_failure', false)
    return result
  })

  // Everywhere else (an organization's built-in guard skips settings hooks in a person's mods): a
  // main-loop turn that ended in an error while a usage window is full stopped on that limit.
  on('turn.complete', async ($, e, next) => {
    const result = await next(e)
    if (e.agentId === undefined && e.reason === 'error' && !e.isAborted) {
      await limitHit($, 'turn_error', true)
    }
    return result
  })
}

/** Register the session and start the link for its life. */
async function begin($, e) {
  const info = await $.session.info()
  const at = await $.clock.now()
  let pid = null
  try {
    const env = await $.process.hookEnv()
    pid = Number(env.CLAUDE_PID) || null
  } catch {
    // Without its pid, the link stops with its parent process on Linux and macOS only.
  }
  me = {
    session: await $.session.id(),
    cwd: e.cwd,
    title: titleOf('', e.cwd),
    titled: false,
    interactive: e.isInteractive === true,
    status: (info.state && info.state.status) || 'idle',
    waiting_for: (info.state && info.state.waitingFor) || null,
    busy_at_ms: null,
    started_ms: at,
    pid,
    claude_version: (await $.session.version()).version,
    mod_version: VERSION,
  }
  void report($, hello())
  void link($).catch(() => {})
}

/** The link: one `bascule mod link` child at a time, started again when it ends. */
async function link($) {
  for (;;) {
    let pending = ''
    try {
      const child = $.process.spawn({ argv: command('link'), env: environment(), input: introduction() + '\n' })
      for await (const piece of child) {
        if (piece.stream !== 'stdout') continue
        pending += piece.text
        let end = pending.indexOf('\n')
        while (end >= 0) {
          const line = pending.slice(0, end).trim()
          pending = pending.slice(end + 1)
          if (line) await order($, line)
          end = pending.indexOf('\n')
        }
      }
    } catch {
      // `bascule` could not start (not installed any more): try again later.
    }
    await $.clock.sleep(RESTART_MS)
  }
}

/** One command from the service. */
async function order($, line) {
  let c = null
  try {
    c = JSON.parse(line)
  } catch {
    return
  }
  if (!c) return
  // The service does not know the session (it started again): introduce it again.
  if (c.type === 'hello') return report($, hello())
  if (c.type !== 'resume' || typeof c.text !== 'string' || !c.text.trim() || !c.id) return
  if (submitted.has(c.id)) return answer($, c.id, 'duplicate', null)
  const info = await $.session.info()
  const state = info.state || { status: 'idle' }
  // The session went on by itself: nothing to send.
  if (state.status === 'busy') return answer($, c.id, 'busy', null)
  // A prompt waits on the person (a permission, a dialog): never answer it for them.
  if (state.status === 'waiting') return answer($, c.id, 'needs_you', state.waitingFor || null)
  submitted.add(c.id)
  const r = await $.prompt.submit({ text: c.text, asUser: true })
  if (r && typeof r.drop === 'string') return answer($, c.id, 'refused', r.drop)
  return answer($, c.id, 'sent', null)
}

function answer($, id, outcome, note) {
  return report($, { kind: 'resume', id, outcome, note })
}

/**
 * A usage limit stopped the turn: report it once per turn, with the full window when the
 * session's rate limits show one. `needFull`: report only when a window is full. The StopFailure
 * hook and turn.complete can both get here at once: one check runs at a time.
 */
function limitHit($, how, needFull) {
  const t = turn
  t.check = (t.check || Promise.resolve()).then(() => limitCheck($, t, how, needFull))
  return t.check
}

async function limitCheck($, t, how, needFull) {
  if (t.limited) return
  const usage = await $.session.usage()
  const full = fullest(usage.rateLimits || [])
  if (needFull && !full) return
  t.limited = true
  const at = await $.clock.now()
  const r = await report($, {
    kind: 'limit',
    how,
    claim: full ? full.kind : null,
    resets_at_ms: full && full.resetsAt ? Date.parse(full.resetsAt) || null : null,
    at_ms: at,
  })
  if (r && typeof r.message === 'string' && r.message) $.ui.toast(r.message)
}

/** The full window (100 % used) that resets last; null when none is full. */
function fullest(windows) {
  let best = null
  for (const w of windows) {
    if (!(w.percentUsed >= 100)) continue
    if (!best || (w.resetsAt || '') > (best.resetsAt || '')) best = w
  }
  return best
}

/** Send one report to the service, after the ones before it; resolves the service's answer or null. */
function report($, body) {
  if (!me) return Promise.resolve(null)
  const line = JSON.stringify({ ...body, session: me.session })
  reports = reports
    .then(() => $.process.run(command('report'), { stdin: line + '\n', env: environment(), timeoutMs: REPORT_MS }))
    .then(
      (r) => {
        if (!r || r.exitCode !== 0) return null
        try {
          return JSON.parse(r.stdout)
        } catch {
          return null
        }
      },
      () => null,
    )
  return reports
}

/** What the service shows of the session; `titled: false` keeps the title the service knows (a reload). */
function hello() {
  return { ...me, kind: 'hello' }
}

/** What the link needs: the session to poll for, and the process it lives for. */
function introduction() {
  return JSON.stringify({ session: me.session, pid: me.pid })
}

function command(verb) {
  return [BASCULE || 'bascule', 'mod', verb]
}

/** The service's state folder when it was installed by one run with BASCULE_STATE (tests). */
function environment() {
  return STATE ? { BASCULE_STATE: STATE } : undefined
}

/** A short title: the first line of the first prompt, else the folder's name. */
function titleOf(text, cwd) {
  const first = String(text || '').trim().split('\n')[0].trim()
  if (first) return first.length > 60 ? first.slice(0, 59) + '…' : first
  const parts = String(cwd || '').split(/[\\/]/).filter(Boolean)
  return parts.length ? parts[parts.length - 1] : 'Claude Code'
}
