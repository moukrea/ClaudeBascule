// Claude Bascule's mod for Claude Code.
//
// - Registers the session with the Claude Bascule service (`bascule mod report`) and keeps it
//   registered: a `bascule mod link` child polls the service for the session's life and prints
//   the service's commands, one JSON object per line.
// - Reports a turn stopped by a usage limit (`bascule mod report`), which the service handles as
//   any limit report: it switches accounts, or marks the account exhausted.
// - Resumes the session when the service asks: the resume message is submitted as the user's own,
//   only while the session is idle, and once per request.
// - Keeps Claude Code's usage-limit menu out of the way when the service takes the session on:
//   after a limit, Claude Code may run /rate-limit-options by itself, and a menu then holds the
//   session until someone answers it. When the service switched accounts (or will resume the
//   session when an account comes back), the mod answers that command in its place, with the
//   service's message. A menu that is open anyway (opened by hand, or before the service answered)
//   is never answered for the person: the resume waits for it to close, then goes.
//
// It never reads credentials: the service and `bascule` own them, and no token passes here.
import { BASCULE, STATE, VERSION } from './where.js'

/** How long to wait before the link starts again after it ended (service gone, update). */
const RESTART_MS = 10000
/** A report that takes longer than this is dropped. */
const REPORT_MS = 15000
/** The command Claude Code runs by itself after a usage limit to open its menu. */
const LIMIT_MENU = 'rate-limit-options'
/** How long the usage-limit menu waits for the service's answer to the limit before it opens. */
const MENU_WAIT_MS = 10000
/** A submit still pending after this is held behind a dialog: the service is told. */
const SLOW_SUBMIT_MS = 3000
/** How long the session stays idle after a dialog closed before a held resume goes. */
const RELEASE_MS = 1500
/** A submit Claude Code refused is tried again this many times, this far apart. */
const SUBMIT_TRIES = 3
const RETRY_MS = 10000

/** The session as the service shows it; set at session.start. */
let me = null
/**
 * The main loop's current turn: whether its limit was reported, the check under way, the service's
 * answer to it, and whether Claude Code's usage-limit menu was already met after it.
 */
let turn = newTurn(null)
/** Main-loop turns started: a turn after a resume was held means the session went on by itself. */
let turns = 0
/** Claude Code's usage-limit menu is open (its command runs). */
let menuOpen = false
/** The resume request being sent or waiting for the session to be idle: `{ id, text, turns }`. */
let current = null
/** Whether `current` waits for the session to be idle (a dialog or the limit menu is open). */
let held = false
/** Resume requests already taken, by id: never sent twice. */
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
    // The dialog a held resume waited for is closed.
    if (e.status === 'idle' && held) void release($)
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
    if (e.agentId === undefined) {
      turn = newTurn(e.turnId)
      turns += 1
    }
    return next(e)
  })

  // Where settings hooks run, Claude Code says why the turn stopped. The check starts at once, so
  // that the usage-limit menu Claude Code may open next finds it under way.
  on('classic.StopFailure', async ($, e, next) => {
    const check = e.error === 'rate_limit' ? limitHit($, 'stop_failure', false) : null
    const result = await next(e)
    await check
    return result
  })

  // Everywhere else (an organization's built-in guard skips settings hooks in a person's mods): a
  // main-loop turn that ended in an error while a usage window is full stopped on that limit.
  on('turn.complete', async ($, e, next) => {
    const limit = e.agentId === undefined && e.reason === 'error' && !e.isAborted
    const check = limit ? limitHit($, 'turn_error', true) : null
    const result = await next(e)
    await check
    return result
  })

  // Claude Code opens its usage-limit menu by running /rate-limit-options itself, as if typed,
  // right after the turn a limit stopped (with "Continue automatically at usage limit" off, or
  // when the limit resets more than a day later). The menu holds the session (`waiting`, `dialog
  // open`) and every prompt submitted until someone answers it. The first such run after a limit
  // the service takes on is answered here instead, with the service's message: no menu opens and
  // the session stays idle for the resume. Any other run opens the menu as usual.
  on('command.run', async ($, e, next) => {
    if (e.command !== LIMIT_MENU) return next(e)
    const t = turn
    if (!t.menu && t.check && e.origin && e.origin.kind === 'composer') {
      t.menu = true
      await within($, t.check, MENU_WAIT_MS)
      const text = t.limited && t.answer && t.answer.menu
      if (typeof text === 'string' && text) return { text, isTextDisplayOnly: true }
    }
    menuOpen = true
    try {
      return await next(e)
    } finally {
      menuOpen = false
      if (held) void release($)
    }
  })
}

function newTurn(id) {
  return { id, limited: false, check: null, answer: null, menu: false }
}

/** Wait for `promise`, at most `ms`. */
function within($, promise, ms) {
  return Promise.race([Promise.resolve(promise).catch(() => null), $.clock.sleep(ms)])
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
  // The service forgot a request (dismissed in the app): a held one is not sent.
  if (c.type === 'cancel') {
    if (current && current.id === c.id) {
      current = null
      held = false
    }
    return
  }
  if (c.type !== 'resume' || typeof c.text !== 'string' || !c.text.trim() || !c.id) return
  if (submitted.has(c.id)) return answer($, c.id, 'duplicate', null)
  submitted.add(c.id)
  const req = { id: c.id, text: c.text, turns, releasing: false }
  const state = await stateNow($)
  // Claude Code's usage-limit menu, or another dialog between turns, holds the session: never
  // answer it for the person. The request waits, and goes once the session is idle again.
  if (menuOpen || (state.status === 'waiting' && state.waitingFor === 'dialog open')) {
    current = req
    held = true
    return answer($, c.id, 'needs_you', menuOpen ? 'limit_menu' : state.waitingFor)
  }
  // The session went on by itself: nothing to send.
  if (state.status === 'busy') return answer($, c.id, 'busy', null)
  // A prompt waits on the person inside a turn (a permission, a question): theirs to answer.
  if (state.status === 'waiting') return answer($, c.id, 'needs_you', state.waitingFor || null)
  current = req
  held = false
  // Its outcome is reported before the next command is read, unless Claude Code holds it.
  await within($, send($, req), SLOW_SUBMIT_MS + 1000)
}

async function stateNow($) {
  const info = await $.session.info()
  return (info && info.state) || { status: 'idle' }
}

/**
 * A held request, once the dialog closed: send it if the session is still idle a moment later and
 * did not go on by itself (a menu choice that continues, a prompt the person typed).
 */
async function release($) {
  const req = current
  if (!req || !held || menuOpen || req.releasing) return
  req.releasing = true
  try {
    await $.clock.sleep(RELEASE_MS)
    if (current !== req || !held || menuOpen) return
    if (turns !== req.turns) {
      current = null
      held = false
      return answer($, req.id, 'busy', null)
    }
    // Still behind a dialog: the next idle tries again.
    if ((await stateNow($)).status !== 'idle' || current !== req || !held || menuOpen) return
    held = false
  } finally {
    req.releasing = false
  }
  return send($, req)
}

/**
 * Submit the resume message as the user's own. A refusal is tried again a few times while the
 * session stays idle; a submit Claude Code keeps pending (a dialog opened meanwhile) is reported,
 * and its outcome too once it lands.
 */
async function send($, req) {
  for (let i = 1; ; i++) {
    let settled = false
    const pending = $.prompt.submit({ text: req.text, asUser: true }).then(
      (r) => ((settled = true), r),
      (err) => ((settled = true), { drop: String((err && err.message) || err || 'error') }),
    )
    await within($, pending, SLOW_SUBMIT_MS)
    if (!settled) answer($, req.id, 'needs_you', menuOpen ? 'limit_menu' : 'dialog open')
    const r = await pending
    if (!(r && typeof r.drop === 'string')) {
      if (current === req) current = null
      return answer($, req.id, 'sent', null)
    }
    if (current !== req) return
    if (i >= SUBMIT_TRIES) {
      current = null
      return answer($, req.id, 'refused', r.drop)
    }
    await $.clock.sleep(RETRY_MS)
    if (current !== req) return
    const state = await stateNow($)
    if (turns !== req.turns || state.status === 'busy') {
      current = null
      return answer($, req.id, 'busy', null)
    }
    if (menuOpen || state.status === 'waiting') {
      held = true
      return answer($, req.id, 'needs_you', menuOpen ? 'limit_menu' : state.waitingFor || null)
    }
  }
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
  t.answer = r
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
