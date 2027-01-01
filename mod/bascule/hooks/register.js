// Claude Bascule's mod for Claude Code.
//
// - Registers the session with the Claude Bascule service (`bascule mod report`) and keeps it
//   registered: a `bascule mod link` child polls the service for the session's life and prints
//   the service's commands, one JSON object per line.
// - Says that a usage limit stopped the session. The service handles it as any limit report: it
//   switches accounts, or marks the account exhausted. The stop is kept here until a turn starts,
//   and every report carries it: a service that restarted, or missed a report, learns it again.
// - Holds a request Anthropic refuses in the middle of a turn while the service takes Claude Code to an
//   account that answers, then makes it again: the turn goes on, and no agent is lost. What follows is
//   for when that cannot be.
// - Says how each turn ended: the service has a session the API cut go on too.
// - Resumes the session when the service asks: the resume message is submitted as the user's own,
//   once per stop, only while the session is idle, never over a dialog, a turn or a prompt being
//   typed. A request that cannot go yet is held here until it can.
// - Keeps Claude Code's usage-limit menu out of the way when the service takes the session on:
//   after a limit, Claude Code may run /rate-limit-options by itself, and a menu then holds the
//   session until someone answers it. The mod answers that command in its place, with the
//   service's message, until Claude answers a turn: the menu can come behind a resumed turn that
//   failed. One typed by hand opens. A menu that is open (opened by hand, or with the service
//   gone) is never answered for the person: the resume waits for it to close, then goes.
// - Tells the model the links its pages (artifacts) have on the account in use after a switch, when
//   it needs them (pages.js): nothing is sent for it.
//
// - Says once, after Claude's first answer on another account, that it has read the conversation again for it:
//   Claude Code warns of it in words of its own, which name no cause.
// - Says when the session is about to use Claude in Chrome, which the service then takes to Claude
//   Code's account, and holds that call until it is there.
//
// It never reads credentials: the service and `bascule` own them, and no token passes here. The
// prompt box is read only to see whether its text changes (someone is typing), or that Enter
// emptied it; the text is not sent anywhere.
import * as pages from './pages.js'
import { BASCULE, CODE, STATE, VERSION } from './where.js'

/** What the reports say (docs/internals.md): since 2, each one says where the session stands. */
const PROTOCOL = 2
/** How long to wait before the link starts again after it ended (service gone, update). */
const RESTART_MS = 10000
/**
 * Where its processes start. Not in the session's folder, their default: a worktree removed while
 * the session goes on would stop every report.
 */
const FOLDER = '/'
/** A report that takes longer than this is dropped. */
const REPORT_MS = 15000
/** The service answers within 45 s that Claude in Chrome may be used. */
const BROWSER_MS = 50000
/** It answers within 120 s whether a refused request can be made again; a request is, this many times. */
const STEP_MS = 130000
const AGAIN_TIMES = 8
/**
 * A refusal ends its request within milliseconds. What lasts longer is something else (it thinks, or tries
 * again later), which the person sees at once.
 */
const ENDS_MS = 500
/** A request held for longer than this is told of in the session. */
const WAITS_MS = 8000
/**
 * Fewer tokens than this are no conversation read again: an account it left a moment ago, or a new one, whose first
 * request has Claude Code's instructions and tools (some 25,000).
 */
const REREAD = 40000
/**
 * The models whose thinking any account can read. That of the later ones is read on the account it was written on
 * alone, and Claude goes on without it elsewhere (docs/internals.md).
 */
const READ_ANYWHERE = /^claude-(3|(opus|sonnet|haiku)-4|(opus|sonnet|fable|mythos)-5(-20\d{6})?$|(opus-5-5|fable-5-1|mythos-5-1)(-20\d{6})?$|mythos-preview)/
/** What the service did not hear is said again after this, then less and less often. */
const AGAIN_MS = 10000
const AGAIN_MAX_MS = 300000
/** A start that failed is tried again after this. */
const START_AGAIN_MS = 10000
/** The session does not wait longer than this for the mod's start. */
const START_WAIT_MS = 3000
/** The command Claude Code runs by itself after a usage limit to open its menu. */
const LIMIT_MENU = 'rate-limit-options'
/** How Claude Code's words for a limit start. */
const REFUSAL = "You've hit your "
/** How long the usage-limit menu waits for the service's answer to the limit before it opens. */
const MENU_WAIT_MS = 8000
/** A stop the service did not hear (it restarts) is told again after this, for as long. */
const TELL_AGAIN_MS = 1000
/** /rate-limit-options run this soon after a turn of the main loop is Claude Code's own. */
const OWN_MENU_MS = 2000
/** Claude Code's name for the refusal of an account's plan: it ended, or a payment is late. */
const NO_PLAN = 'oauth_org_not_allowed'
/** A command typed by hand runs at the moment Enter empties the prompt box: they are told this close. */
const HAND_MS = 100
/** A submit still pending after this is held behind a dialog: the service is told. */
const SLOW_SUBMIT_MS = 3000
/** Claude Code's own continue comes this long after the end of a limit, at most (50 to 93 s seen). */
const OWN_CONTINUE_MS = 900000
/** How long the session stays idle after a dialog closed before a held resume goes. */
const RELEASE_MS = 1500
/** How often a held resume looks again (it is woken when the session turns idle). */
const HELD_MS = 5000
/** The prompt box counts as being typed in this long after its text last changed. */
const TYPING_MS = 20000
const TYPING_LOOK_MS = 2000
/** How often the session's usage figures are looked at while a turn runs. */
const FIGURES_MS = 20000
/** A submit Claude Code refused is tried again this many times, this far apart. */
const SUBMIT_TRIES = 3
const RETRY_MS = 10000

/** Where the session stands, as every report says it; null until the mod started. */
let me = null
/** What `session.start` said: what a start tried again needs. */
let origin = null
let starting = false
/** Resolves once the mod started. */
let started = null
const ready = new Promise((resolve) => (started = resolve))
/** The usage limit that stopped the last main-loop turn, until a turn starts. */
let stop = null
/** The stops, and the turns the API failed, the conversation showed as its last answer (`takenBack`). */
const ended = new WeakSet()
/** The last resume request and what became of it, as every report says it. */
let request = null
/**
 * The main loop's current turn: when it began and ended, the error Claude Code named, whether its
 * limit was reported, the check under way, the service's answer to it, and whether Claude Code's
 * usage-limit menu was already met after it.
 */
let turn = newTurn(null)
/**
 * The turn a limit stopped last, until Claude answers one. Claude Code can open its menu for it as late as
 * the end of a turn that came to nothing since: it waits for the one that runs, then looks again.
 */
let refused = null
/** A turn of the main loop runs. The session is `busy` with a command or a background agent too. */
let running = false
/** The last limit a subagent met: the service's answer to it (`{ answered }`). */
let aside = null
/** Main-loop turns started: a turn after a resume was asked means the session went on by itself. */
let turns = 0
/** Claude Code's usage-limit menu is open (its command runs). */
let menuOpen = false
/** When the prompt box was last emptied (a promise); null: this Claude Code told nothing of it yet. */
let emptied = null
/** The resume request being sent or held. */
let current = null
/** The request whose submit Claude Code has not answered yet: another one would be a second message. */
let landing = null
/**
 * The session went on before its limit's end (an offered reset was used): when that end is, and what is
 * said then in the place of Claude Code's own continue, which it still has in store.
 */
let early = null
/** The main loop's last answers in this conversation (`readAgain`), and where Claude Code went since (`movedTo`). */
let answers = []
let moved = null
/** Resume requests already taken, by id. */
const taken = new Set()
/**
 * What the service does with a limit, from its last answer: `{ menu, away }`; null: nothing;
 * undefined: it has not answered yet.
 */
let standing
/**
 * What the last answer said of the account's usage windows, since when, and from how many percent of
 * one each point more is told at once: the service reads the account every few minutes, a window
 * can fill up in between.
 */
let figures = null
let figuresAt = null
let watch = 85
/** Whether the figures are being looked at, turn after turn. */
let looking = false
/** Reports go one at a time, in the order of the events. */
let reports = Promise.resolve(null)
/** The service did not hear the last report; whether the loop that says it again runs. */
let unheard = false
let sayingAgain = false
/** Ends the wait of a held resume early. */
let wakeHeld = null

export function register(on) {
  on('session.start', async ($, e, next) => {
    const result = await next(e)
    origin = { cwd: e.cwd, interactive: e.isInteractive === true }
    await within($, start($), START_WAIT_MS)
    return result
  })

  on('session.state', async ($, e, next) => {
    const result = await next(e)
    await quietly(() => stateChanged($, e))
    return result
  })

  on('prompt.submit', async ($, e, next) => {
    const late = await maybe(() => lateContinue($, e), null)
    if (late) return { drop: late }
    // A command goes to no model.
    const news = me && !e.command ? pages.news(me.conversation) : null
    const result = await next(news ? { ...e, context: [...(e.context ?? []), news.text] } : e)
    if (news && result && typeof result.drop !== 'string') pages.given(news, await now($))
    await quietly(() => prompted($, e, result))
    return result
  })

  // Enter empties the prompt box as it runs a command typed by hand. Nothing does when Claude Code
  // runs one itself.
  on('prompt.change', ($, e, next) => {
    if (e.origin && e.origin.kind === 'clear') emptied = now($)
    return next(e)
  })

  // A page of the session called by its link on another account: that call could only fail.
  on('tool.call', { tool: pages.TOOLS }, async ($, e, next) => {
    if (!me) return next(e)
    const deny = pages.elsewhere(e, me.conversation, me.cwd, await now($))
    if (deny) return { deny }
    const result = await next(e)
    if (result && !result.deny && !result.isError) pages.done(e, me.conversation, me.cwd, await now($))
    return result
  })

  // A turn of the main loop is what ends a limit: a command (/usage, Claude Code's own
  // /rate-limit-options) or a background agent makes the session busy too.
  on('turn.start', ($, e, next) => {
    if (e.agentId === undefined) turnStarted($, e)
    return next(e)
  })

  // A request Anthropic refuses (a limit, a sign-in or a plan that ended) is held while the service takes
  // Claude Code to another account, then made again: the turn goes on, and an agent is not lost. Of what
  // Claude Code says of a request before its answer begins, the last thing is held for a moment: it is the
  // refusal when the request ends there.
  on('turn.step', async function* ($, e, next) {
    for (let tries = 0; ; tries++) {
      const sent = await now($)
      const full = await fullWindow($, sent)
      const stream = next(e)
      let held = null
      let said = 0
      let result
      for (;;) {
        const coming = stream.next()
        if (held && (await lasts($, coming))) {
          yield held
          held = null
        }
        const c = await coming
        if (c.done) {
          result = c.value
          break
        }
        if (held) yield held
        held = null
        if (c.value.kind !== 'engine') {
          yield c.value
          result = yield* stream
          await quietly(() => readAgain($, e, result, sent))
          return result
        }
        held = c.value
        said += 1
      }
      const refused = result && result.stopReason === null
      // A refusal is one thing said, two for a sign-in that is over; more are tries of Claude Code's own.
      const asked = { sent, full, tries, retried: said > 2 }
      if (refused && tries < AGAIN_TIMES && (await maybe(() => goesAgain($, e, next, asked), false))) continue
      // Interrupted meanwhile: the person asks for nothing more, and has no use for the refusal.
      if (held && !(refused && isCut(next))) yield held
      await quietly(() => readAgain($, e, result, sent))
      return result
    }
  })

  // Where settings hooks run, Claude Code says why the turn stopped. The check starts at once, so
  // that the usage-limit menu Claude Code may open next finds it under way.
  on('classic.StopFailure', async ($, e, next) => {
    let check = null
    if (e.agent_id !== undefined) {
      if (e.error === 'rate_limit' || e.error === NO_PLAN) check = agentLimit($, e)
    } else {
      turn.error = e.error
      turn.message = wordsOf(e.last_assistant_message)
      if (e.error === 'rate_limit') check = limitHit($, 'stop_failure', e.last_assistant_message)
    }
    const result = await next(e)
    await check
    return result
  })

  // Everywhere else (an organization's built-in guard skips settings hooks in a person's mods): a
  // main-loop turn that ended in an error while a usage window is full stopped on that limit.
  on('turn.complete', async ($, e, next) => {
    const check = e.agentId === undefined ? turnEnded($, e) : null
    const result = await next(e)
    await check
    return result
  })

  // Moving Claude in Chrome to another account can cost what the person saved in it: the service does it when a
  // session uses it. It is told before each call, which goes on once it answered: at once, unless a move runs.
  on('tool.call', { tool: /^mcp__claude-in-chrome__/ }, async ($, e, next) => {
    await quietly(() => browserWanted($))
    return next(e)
  })

  // Claude Code opens its usage-limit menu by running /rate-limit-options itself, as if typed,
  // right after the turn a limit stopped (with "Continue automatically at usage limit" off, or
  // when the limit resets more than a day later), or behind the turn that follows. The menu holds
  // the session (`waiting`, `dialog open`) and every prompt submitted until someone answers it.
  // While the service takes the limit on, such a run is answered here instead, with the service's
  // message: no menu opens and the session stays idle for the resume. One typed by hand opens it.
  on('command.run', async ($, e, next) => {
    if (e.command !== LIMIT_MENU) return next(e)
    const text = await maybe(() => menuAnswer($, e), null)
    if (text) return { text, isTextDisplayOnly: true }
    menuOpen = true
    try {
      return await next(e)
    } finally {
      menuOpen = false
      wake()
    }
  })
}

function newTurn(id) {
  return { id, began: null, ended: null, awaited: false, error: null, message: null, limited: false, check: null, again: null, answer: null, menu: false }
}

// ---- small helpers --------------------------------------------------------------------------

/** What `f` resolves, or `fallback` when it fails (a call this build of Claude Code lacks). */
async function maybe(f, fallback) {
  try {
    const v = await f()
    return v === undefined ? fallback : v
  } catch {
    return fallback
  }
}

/** Run the mod's own part of a hook: whatever happens in it, the event goes on. */
async function quietly(f) {
  try {
    await f()
  } catch {
    // Nothing of the session depends on it.
  }
}

function now($) {
  return maybe(() => $.clock.now(), Date.now())
}

/** Wait for `promise`, at most `ms`: what it resolves, or undefined when it failed or is late. */
function within($, promise, ms) {
  return Promise.race([Promise.resolve(promise).catch(() => undefined), $.clock.sleep(ms)])
}

// ---- the session ----------------------------------------------------------------------------

/**
 * Register the session and start the link for its life. Only the conversation's id is needed; a
 * start that fails is tried again later, and at the next prompt or turn.
 */
async function start($) {
  if (me || starting || !origin) return
  starting = true
  try {
    const conversation = await $.session.id()
    const at = await now($)
    const info = await maybe(() => $.session.info(), null)
    const env = await maybe(() => $.process.hookEnv(), {})
    const version = await maybe(() => $.session.version(), null)
    const state = (info && info.state) || {}
    // Without its pid, the link stops with its parent process on Linux and macOS only.
    const pid = Number(env.CLAUDE_PID) || null
    me = {
      protocol: PROTOCOL,
      // The session's own name: two processes can show the same conversation.
      session: pid ? `${conversation}.${pid}` : conversation,
      conversation,
      cwd: origin.cwd,
      title: titleOf('', origin.cwd),
      titled: false,
      interactive: origin.interactive,
      status: state.status || 'idle',
      waiting_for: state.waitingFor || null,
      busy_at_ms: null,
      turn_at_ms: null,
      turn_end: null,
      started_ms: at,
      pid,
      claude_version: version && version.version ? version.version : null,
      mod_version: VERSION,
      code: CODE,
    }
    if (me.interactive) stop = await stoppedBefore($, at)
  } catch {
    void $.clock.sleep(START_AGAIN_MS).then(
      () => start($),
      () => {},
    )
    return
  } finally {
    starting = false
  }
  // Told as any limit: Claude Code may open its menu for it again as the conversation opens.
  if (stop) turn.check = tellStop($, turn)
  else void report($, { kind: 'hello' })
  started()
  void link($).catch(() => {})
}

/**
 * The conversation this process shows from now on (`--resume`, `/resume`, the agents view moving it
 * to the background, a reload of this mod) may have stopped on a limit before: its last answer says
 * so. The service reads what came after it. Claude Code does not continue it by itself any more.
 */
async function stoppedBefore($, at) {
  const text = (await lastAnswer($)) || ''
  if (!text.startsWith(REFUSAL)) return null
  const before = { at_ms: at, how: 'start', claim: null, resets_at_ms: null, message: text.slice(0, 200), menu: true }
  ended.add(before)
  return before
}

/** The conversation's last answer: '' when it is empty, null when that does not show. */
async function lastAnswer($) {
  const rows = await maybe(() => $.session.messages({ last: 5 }), null)
  if (!Array.isArray(rows)) return null
  const answers = rows.filter((m) => m && m.role === 'assistant' && m.text !== 'No response requested.')
  if (!answers.length) return rows.length ? null : ''
  return String(answers[answers.length - 1].text || '')
}

async function stateChanged($, e) {
  if (!me) return
  const at = await now($)
  if (e.status === 'busy') me.busy_at_ms = at
  me.status = e.status
  me.waiting_for = e.waitingFor ?? null
  if (e.status === 'idle') running = false
  await follow($)
  void report($, { kind: 'state', at_ms: at })
  if (e.status === 'idle') void takenBack($)
  // The dialog a held resume waited for is closed.
  if (e.status === 'idle') wake()
}

async function prompted($, e, result) {
  if (!me) return void start($)
  await follow($)
  // The first prompt the person (or the SDK host, `claude -p`) gave names the conversation.
  const kind = e.origin && e.origin.kind
  const typed = kind === 'composer' || kind === 'bridge' || kind === 'sdk'
  if (!me.titled && typed && !e.command && result && typeof result.drop !== 'string') {
    me.titled = true
    me.title = titleOf(e.text, me.cwd)
    void report($, { kind: 'title' })
  }
}

/** A turn of the main loop: the limit before it is over, and a resume still held is not needed. */
function turnStarted($, e) {
  const before = turn
  const t = (turn = newTurn(e.turnId))
  // The service waits for this turn; it learns any other with the next change of state.
  t.awaited = stop !== null || current !== null
  // Claude answered the one before, or the person stopped it: that limit is over.
  if (before.ended !== null && before.ended !== 'error') refused = null
  turns += 1
  running = true
  stop = null
  aside = null
  wake()
  void watchFigures($).catch(() => {})
  t.began = now($).then((at) => {
    if (me) {
      me.turn_at_ms = at
      me.turn_end = null
    }
    if (t.awaited) void report($, { kind: 'turn', at_ms: at })
    return at
  })
  if (!me) void start($)
}

/** Its end: an answer, an interruption, or an error, which may be a limit (told on its own). */
async function turnEnded($, e) {
  const t = turn
  running = false
  t.ended = e.isAborted ? 'aborted' : e.reason
  await t.began
  if (me) me.turn_end = t.ended
  if (t.ended === 'error') await limitHit($, 'turn_error')
  t.endedAt = await now($)
  const failed = t.ended === 'error'
  // The service starts a session the API cut again: it hears of it at once.
  if ((t.awaited || failed) && !t.limited) void report($, { kind: 'turn', at_ms: t.endedAt })
  if (failed) void takenBack($)
}

/**
 * The conversation the session shows now: /clear and /resume change it in the same process, with
 * no `session.start`. What a limit stopped in the one before is not there to be resumed; the new one
 * may have stopped before too.
 */
async function follow($) {
  const id = await maybe(() => $.session.id(), null)
  if (!me || !id || id === me.conversation) return
  me.conversation = id
  me.titled = false
  me.title = titleOf('', me.cwd)
  stop = null
  refused = null
  answers = []
  moved = null
  wake()
  if (!me.interactive) return
  const before = await stoppedBefore($, await now($))
  if (!before || me.conversation !== id || running) return
  stop = before
  turn = newTurn(null)
  turn.check = tellStop($, turn)
}

/** A short title: the first line of the first prompt, cut between two characters, else the folder's name. */
function titleOf(text, cwd) {
  const first = String(text || '').trim().split('\n')[0].trim()
  const letters = Array.from(first)
  if (first) return letters.length > 60 ? letters.slice(0, 59).join('') + '…' : first
  const parts = String(cwd || '').split(/[\\/]/).filter(Boolean)
  return parts.length ? parts[parts.length - 1] : 'Claude Code'
}

// ---- the usage figures ----------------------------------------------------------------------

/** Read them: they are the last answer's, a subagent's too. Returns whether they moved. */
async function readFigures($) {
  const usage = await maybe(() => $.session.usage(), null)
  const all = usage && Array.isArray(usage.rateLimits) ? usage.rateLimits : []
  const read = all.filter((w) => w && w.percentUsed >= 0).map((w) => ({ kind: w.kind, percent: w.percentUsed, resets_at_ms: Date.parse(w.resetsAt) || null }))
  const same = JSON.stringify(read) === JSON.stringify(figures || [])
  if (!same) {
    figures = read
    figuresAt = await now($)
  }
  return !same
}

/** The highest whole percent of each window from `watch` on, by window and reset. */
function near() {
  return (figures || []).filter((w) => w.percent >= watch).map((w) => `${w.kind} ${w.resets_at_ms} ${Math.floor(w.percent)}`).join()
}

/** While a turn runs, each point more of a window that nears its limit is told at once. */
async function watchFigures($) {
  if (looking) return
  looking = true
  try {
    await readFigures($)
    for (let told = near(); running; ) {
      await $.clock.sleep(FIGURES_MS)
      if (!(await readFigures($)) || near() === told) continue
      told = near()
      if (told) await report($, { kind: 'usage' })
    }
  } finally {
    looking = false
  }
}

// ---- a usage limit --------------------------------------------------------------------------

/**
 * A usage limit may have stopped the turn: report it once per turn, with the full window when the
 * session's rate limits show one. The StopFailure hook and turn.complete can both get here at
 * once: one check runs at a time.
 */
function limitHit($, how, message) {
  const t = turn
  t.check = (t.check || Promise.resolve()).then(() => limitCheck($, t, how, message)).catch(() => {})
  return t.check
}

async function limitCheck($, t, how, message) {
  if (t.limited) return
  const began = await t.began
  const at = await now($)
  const full = await fullWindow($, at)
  // `rateLimits` show the last answer that carried them, not this error's cause (an overloaded
  // API, the previous account's full week): Claude Code's own word decides when there is one.
  if (how === 'turn_error' && (!full || (t.error && t.error !== 'rate_limit'))) return
  // A turn already started since.
  if (t.limited || turn !== t) return
  early = null
  stop = {
    at_ms: Math.max(at, (began || 0) + 1),
    how,
    ...windowOf(full),
    message: wordsOf(message),
    menu: false,
  }
  await tellStop($, t)
}

/** Tell the service of the stop; its answer is what Claude Code's menu gets (`menuAnswer`). */
async function tellStop($, t) {
  const { how, claim, resets_at_ms, at_ms } = stop
  t.limited = true
  refused = t
  const tell = async () => {
    t.answer = await report($, { kind: 'limit', how, claim, resets_at_ms, at_ms })
    if (t.answer && typeof t.answer.message === 'string' && t.answer.message) $.ui.toast(t.answer.message)
  }
  await tell()
  if (!t.answer) t.again = tellAgain($, t, tell).catch(() => {})
  void takenBack($)
}

/** The service restarts: it is told again, for as long as a menu can wait for what it does. */
async function tellAgain($, t, tell) {
  for (let waited = 0; !t.answer && waited < MENU_WAIT_MS; waited += TELL_AGAIN_MS) {
    await $.clock.sleep(TELL_AGAIN_MS)
    if (turn !== t || !stop) return
    await tell()
  }
}

/**
 * A subagent met the limit, or the account's plan was refused to it: the account is handled, and the main
 * loop is left alone. It works on, or stops by itself. The agent can use another model than the session: its
 * refusal names it.
 */
async function agentLimit($, e) {
  const at = await now($)
  const plan = e.error === NO_PLAN
  const full = plan ? null : await fullWindow($, at)
  const model = typeof e.model === 'string' ? e.model : null
  const its = { ...windowOf(full), message: wordsOf(e.last_assistant_message), model }
  const answered = report($, { kind: 'limit', how: 'agent', agent: true, plan, ...its, at_ms: at })
  // Claude Code opens its usage-limit menu for a limit only.
  if (!plan) aside = { answered }
  await answered
}

/** Whether nothing comes from a request for a moment. */
function lasts($, coming) {
  const comes = coming.then(() => false, () => false)
  return Promise.race([comes, $.clock.sleep(ENDS_MS).then(() => true, () => false)])
}

/** Claude answered a request made at `sent`: how much it read anew for it, as the API counts. */
async function readAgain($, e, result, sent) {
  if (!me || e.agentId !== undefined || !result || !result.usage) return
  await follow($)
  const { cache_creation_input_tokens: written, cache_read_input_tokens: kept, input_tokens: rest, model } = result.usage
  const tokens = (written || 0) + (rest || 0)
  // All of it, and not a long step of it: then more was kept than read.
  const whole = tokens >= REREAD && tokens > (kept || 0)
  answers.push({ sent, tokens, whole, messages: e.messageCount, model: String(model || e.model).replace(/\[.*$/, '') })
  if (answers.length > 8) answers.shift()
  await sayRead($)
}

/**
 * Its first answer on another account: it has read the whole conversation again, of which nothing was kept there.
 * That Claude Code went there can be known a moment after the answer.
 */
async function sayRead($) {
  if (!moved) return
  const { to, at_ms, keeps_ms, text, more, lang } = moved
  // For a while, Claude Code may go on with the sign-in it had: an answer that read little says nothing yet.
  const first = answers.find((a) => a.sent >= at_ms && (a.whole || a.sent >= at_ms + (keeps_ms || 0)))
  if (!first) return
  const before = answers.findLast((a) => a.sent < at_ms) || moved.before
  moved = null
  // Compacted or taken back meanwhile, the conversation is another one.
  if (!first.whole || first.messages < before.messages) return
  // A key in its shell has no usage windows, and no switch changes anything for it.
  const usage = await maybe(() => $.session.usage(), null)
  if (!usage || !Array.isArray(usage.rateLimits) || !usage.rateLimits.length) return
  void report($, { kind: 'reread', tokens: first.tokens })
  if (!me.interactive || !text) return
  const said = await maybe(() => (Math.round(first.tokens / 1000) * 1000).toLocaleString(lang), String(first.tokens))
  $.ui.log(text.replace('{n}', said) + (more && !READ_ANYWHERE.test(before.model) ? ' ' + more : ''))
}

/**
 * Claude Code went to another account: told of once Claude answers there, if it held this conversation on the one
 * before, as far as this process saw. Back on that one meanwhile, the session has missed nothing.
 */
function movedTo($, c) {
  const before = moved ? moved.before : answers.findLast((a) => a.sent < c.at_ms)
  // Nobody was signed in: it may be the same account again.
  const home = moved ? moved.home : c.from
  moved = before && home && c.to !== home ? { ...c, home, before } : null
  return sayRead($)
}

/** The person interrupted what this hook is at (Escape). */
function isCut(next) {
  return Boolean(next.signal && next.signal.aborted)
}

/**
 * Whether a request that was refused can be made again now. The service answers once it has done what it can,
 * apart from the reports, which go on meanwhile; without it, the refusal goes its way at once. `full`: the
 * window that was full as the request went, at `sent`.
 */
async function goesAgain($, e, next, { sent, full, tries, retried }) {
  if (!me || isCut(next)) return false
  const at = await now($)
  const its = windowOf(await fullWindow($, at))
  const before = windowOf(full)
  // These figures are the last answer's that had some: an account's that Claude Code left, say.
  const stale = its.claim !== null && its.claim === before.claim && its.resets_at_ms === before.resets_at_ms
  // Claude Code can open its usage-limit menu for it once the turn is over.
  if (its.claim) aside = { answered: Promise.resolve(null) }
  const body = { kind: 'step', agent: e.agentId !== undefined, model: e.model, ...its, stale, retried, sent_ms: sent, at_ms: at, tries }
  const ask = async () => {
    const r = await $.process.run(command('report'), { stdin: said(body), cwd: FOLDER, env: environment(), timeoutMs: STEP_MS })
    return r && r.exitCode === 0 ? JSON.parse(r.stdout) : null
  }
  // The person interrupts it meanwhile (Escape).
  const cut = new Promise((done) => {
    if (isCut(next)) done(null)
    else if (next.signal) next.signal.addEventListener('abort', () => done(null), { once: true })
  })
  const waits = $.clock.after(WAITS_MS, () => {
    if (e.agentId === undefined && standing && standing.holds) $.ui.toast(standing.holds, { timeoutMs: 10000 })
  })
  const answer = await Promise.race([maybe(ask, null), cut])
  waits.cancel()
  if (!answer || answer.again !== true) return false
  if (typeof answer.message === 'string' && answer.message) $.ui.toast(answer.message)
  return true
}

/**
 * The session's full window (100 % used) that resets last, among those not reset yet; null when
 * none is full, or when Claude Code does not say (the service then reads the account).
 */
async function fullWindow($, at) {
  const usage = await maybe(() => $.session.usage(), null)
  let best = null
  for (const w of usage && Array.isArray(usage.rateLimits) ? usage.rateLimits : []) {
    if (!w || !(w.percentUsed >= 100)) continue
    if (w.resetsAt && Date.parse(w.resetsAt) <= at) continue
    if (!best || (w.resetsAt || '') > (best.resetsAt || '')) best = w
  }
  return best
}

/** Claude Code's words for a limit (« You've hit your weekly limit · resets … »). */
function wordsOf(message) {
  return message ? String(message).slice(0, 200) : null
}

function windowOf(full) {
  return { claim: full ? full.kind : null, resets_at_ms: full && full.resetsAt ? Date.parse(full.resetsAt) || null : null }
}

/** What answers Claude Code's usage-limit menu in its place; null lets it open. */
async function menuAnswer($, e) {
  const ran = now($)
  // A stopped conversation opens (`--resume`, `/resume`): its menu comes with it, before the mod
  // started or saw that it changed.
  if (!me) await within($, ready, MENU_WAIT_MS)
  await follow($)
  if (!e.origin || e.origin.kind !== 'composer' || (await byHand(ran))) return null
  const t = turn
  // Where nothing tells a command typed by hand, only the first run after a turn is Claude Code's.
  if (t.menu && emptied === null) return null
  t.menu = true
  const own = t.ended !== null && (t.endedAt === undefined || (await ran) - t.endedAt < OWN_MENU_MS)
  if (t.check) {
    await within($, t.check, MENU_WAIT_MS)
    // Claude Code runs it on a limit only: a limit neither hook could name (a model's weekly limit
    // is not in the session's rate limits, where settings hooks are skipped).
    if (!t.limited && own && t.ended === 'error' && (!t.error || t.error === 'rate_limit')) {
      await within($, limitHit($, 'menu'), MENU_WAIT_MS)
    }
    // Nothing stands yet for a service that restarts: the mod just started.
    if (!t.answer && standing === undefined) await within($, t.again, MENU_WAIT_MS)
  }
  // This turn's limit, else the last one's, which this turn did not get over: until it is answered,
  // and a moment more, for as long as the service is there and takes limits on.
  const over = t.ended !== null && t.ended !== 'error' && !own
  const met = t.limited ? t : over || standing === null ? null : refused
  if (met) {
    // Its menu ran: Claude Code does not continue the session by itself at the reset.
    if (stop) stop.menu = true
    return menuOf(met.answer)
  }
  // A subagent met the limit, and the main loop is done: Claude Code opens its menu then too.
  return aside && own ? menuOf(await within($, aside.answered, MENU_WAIT_MS)) : null
}

/** Whether the person typed the command that ran then: Enter had just emptied the prompt box, and no turn began. */
async function byHand(ran) {
  const [at, then, began] = await Promise.all([ran, emptied, turn.began])
  return then !== null && Math.abs(at - then) < HAND_MS && then > (began || 0)
}

/** A service that is silent for a moment (it restarts) goes on doing what it said it does. */
function menuOf(answer) {
  const menu = answer ? answer.menu : standing && standing.menu
  return typeof menu === 'string' && menu ? menu : null
}

// ---- the resume -----------------------------------------------------------------------------

/**
 * Take a resume request: `{ id, text, at_ms, conversation }`, `at_ms` naming the stop it is for.
 * Resolves once its first outcome is known; the request itself may be held much longer.
 */
async function resume($, c) {
  // Asked again while the first request is held or on its way: it is one message all the same.
  if (current) {
    current.id = c.id
    current.at = typeof c.at_ms === 'number' ? c.at_ms : current.at
    if (!current.submitted) current.text = c.text
    taken.add(c.id)
    if (current.outcome) await answer($, current, current.outcome, current.note)
    return
  }
  if (taken.has(c.id)) return report($, { kind: 'resume', id: c.id, outcome: 'duplicate', note: null })
  taken.add(c.id)
  const req = {
    id: c.id,
    text: c.text,
    late: typeof c.late === 'string' ? c.late : null,
    at: typeof c.at_ms === 'number' ? c.at_ms : null,
    conversation: c.conversation || null,
    turns,
    submitted: false,
    draft: '',
    draftAt: 0,
    outcome: null,
    note: null,
    known: null,
  }
  current = req
  const known = new Promise((resolve) => (req.known = resolve))
  const delivered = deliver($, req)
    .catch(() => {})
    .then(() => {
      if (current === req) current = null
    })
  await Promise.race([known, delivered])
}

/** Send a request once nothing holds the session, or say why it is not needed any more. */
async function deliver($, req) {
  let steady = true
  for (let tries = 0; ; ) {
    await follow($)
    if (req.conversation && req.conversation !== me.conversation) return answer($, req, 'gone', null)
    if (wentOn(req)) return answer($, req, 'busy', null)
    const back = await takenBack($)
    const held = await holds($, req)
    if (current !== req) return
    if (back) {
      stop = null
      return answer($, req, 'gone', null)
    }
    if (held) {
      // A command makes the session busy for a moment: not worth a word.
      if (held.note !== 'busy' || !steady) await say($, req, held.outcome, held.note)
      steady = false
      await nap($, held.note === 'typing' ? TYPING_LOOK_MS : HELD_MS)
      continue
    }
    // What held it is gone: the session must stay idle for a moment.
    if (!steady) {
      steady = true
      await $.clock.sleep(RELEASE_MS)
      continue
    }
    tries += 1
    req.submitted = true
    const ends = stop && stop.resets_at_ms
    const drop = await submit($, req)
    if (drop === null && req.late && ends > (await now($))) early = { ends, text: req.late }
    // The conversation went on in another process, whose mod says what stopped it.
    if (drop && drop.includes('no session is bound')) {
      stop = null
      return answer($, req, 'gone', null)
    }
    // Withdrawn while Claude Code held it: what became of it concerns nobody any more.
    if (current !== req) return
    if (drop === null) return answer($, req, 'sent', null)
    req.submitted = false
    if (tries >= SUBMIT_TRIES) return answer($, req, 'refused', drop)
    await $.clock.sleep(RETRY_MS)
  }
}

/**
 * Whether the person took the conversation back to before the refusal, or the error, its last turn ended on
 * (Escape twice): it ended on it, and ends on something else now. Where it never showed it, it says nothing
 * of the kind: Claude Code may show it another way one day, and the session has to go on.
 */
async function takenBack($) {
  const it = stop || (turn.ended === 'error' && !turn.limited ? turn : null)
  const last = it && (await lastAnswer($))
  if (!it || last === null) return false
  if (!last.startsWith(it.message ? it.message.slice(0, 60) : REFUSAL)) return ended.has(it)
  ended.add(it)
  return false
}

/** The session went on by itself since the stop the request is for. */
function wentOn(req) {
  return turns !== req.turns || (req.at !== null && me.turn_at_ms !== null && me.turn_at_ms > req.at)
}

/**
 * Claude Code sets itself to continue a session once its limit ends, and a prompt of a mod's does not take that
 * back: of a session that went on long before, it would be told to go on once more. Returns what to say instead.
 */
async function lateContinue($, e) {
  if (!early || !e.origin || e.origin.kind !== 'auto-continuation') return null
  const { ends, text } = early
  const at = await now($)
  if (at < ends) return null
  early = null
  return at < ends + OWN_CONTINUE_MS ? text : null
}

/** What a request waits for: `{ outcome, note }`; null when it can go. */
async function holds($, req) {
  const info = await maybe(() => $.session.info(), null)
  const state = (info && info.state) || { status: 'idle' }
  // Claude Code's usage-limit menu, another dialog, or a question: never answered for the person.
  if (menuOpen) return { outcome: 'needs_you', note: 'limit_menu' }
  if (state.status === 'waiting') return { outcome: 'needs_you', note: state.waitingFor || null }
  // Busy with a background agent, the main loop is free; Claude Code waits for a command to end.
  if (running || (landing && landing !== req)) return { outcome: 'held', note: 'busy' }
  const box = await maybe(() => $.prompt.read(), null)
  const draft = (box && box.text) || ''
  const at = await now($)
  if (draft !== req.draft) {
    req.draft = draft
    req.draftAt = at
  }
  return draft && at - req.draftAt < TYPING_MS ? { outcome: 'held', note: 'typing' } : null
}

/**
 * Submit the resume message as the user's own: null once Claude Code took it, else its reason. A
 * submit Claude Code keeps pending (a dialog opened meanwhile) is reported.
 */
async function submit($, req) {
  const pending = $.prompt.submit({ text: req.text, asUser: true }).then(
    (r) => ({ drop: r && typeof r.drop === 'string' ? r.drop : null }),
    (err) => ({ drop: String((err && err.message) || err || 'error') }),
  )
  landing = req
  void pending.then(() => {
    landing = null
    wake()
  })
  let r = await within($, pending, SLOW_SUBMIT_MS)
  if (!r) {
    const held = await holds($, req)
    // A dialog, or a hook of the person's that takes its time.
    if (held && held.outcome === 'needs_you') await say($, req, held.outcome, held.note)
    else await say($, req, 'held', 'busy')
    r = await pending
  }
  return r.drop
}

/** Tell the service what became of a request; every later report says it too. */
function answer($, req, outcome, note) {
  req.outcome = outcome
  req.note = note
  request = { id: req.id, outcome, note }
  const said = report($, { kind: 'resume', id: req.id, outcome, note })
  if (req.known) said.then(req.known, req.known)
  return said
}

/** The same, once per change. */
function say($, req, outcome, note) {
  if (req.outcome === outcome && req.note === note) return
  return answer($, req, outcome, note)
}

/** Sleep `ms`, or until `wake()`. */
function nap($, ms) {
  return Promise.race([$.clock.sleep(ms), new Promise((resolve) => (wakeHeld = resolve))])
}

function wake() {
  if (wakeHeld) wakeHeld()
  wakeHeld = null
}

// ---- the service's commands -----------------------------------------------------------------

/** One command from the service. */
async function order($, line) {
  let c = null
  try {
    c = JSON.parse(line)
  } catch {
    return
  }
  if (!c || typeof c !== 'object') return
  switch (c.type) {
    // The service does not know the session (it started again): introduce it again.
    case 'hello':
      pages.are(null)
      await follow($)
      return report($, { kind: 'hello' })
    // Its first outcome is reported before the next command is read.
    case 'resume':
      if (typeof c.text !== 'string' || !c.text.trim() || !c.id) return
      return within($, resume($, c), SLOW_SUBMIT_MS + 1000)
    // The service withdraws a request; with `at_ms`, the stop too (dismissed in the app).
    case 'cancel':
      if (current && (!c.id || current.id === c.id)) {
        current = null
        wake()
      }
      if (stop && c.at_ms === stop.at_ms) stop = null
      return
    case 'reload':
      return void reload($).catch(() => {})
    case 'account':
      return typeof c.to === 'string' && typeof c.at_ms === 'number' ? movedTo($, c) : undefined
    // The links the session's pages have on the account in use.
    case 'pages':
      return pages.are(c)
    // From the link: the service has not answered for a while.
    case 'service':
      return serviceGone($)
  }
}

/** The mod's files are those of a newer version: Claude Code reads them again. */
async function reload($) {
  if (!me || !me.interactive || current || stop) return
  const info = await maybe(() => $.session.info(), null)
  if (!info || !info.state || info.state.status !== 'idle') return
  await $.command.run({ command: 'reload-plugins' })
}

/** What the service promised does not stand any more, and the person is told. */
function serviceGone($) {
  const away = standing && standing.away
  standing = null
  if (stop && away) $.ui.toast(away)
}

// ---- the processes --------------------------------------------------------------------------

/** The link: one `bascule mod link` child at a time, started again when it ends. */
async function link($) {
  for (;;) {
    let pending = ''
    try {
      const child = $.process.spawn({ argv: command('link'), cwd: FOLDER, env: environment(), input: introduction() + '\n' })
      for await (const piece of child) {
        if (piece.stream !== 'stdout') continue
        pending += piece.text
        let end = pending.indexOf('\n')
        while (end >= 0) {
          const line = pending.slice(0, end).trim()
          pending = pending.slice(end + 1)
          if (line) await quietly(() => order($, line))
          end = pending.indexOf('\n')
        }
      }
    } catch {
      // `bascule` could not start (not installed any more): try again later.
    }
    await $.clock.sleep(RESTART_MS)
  }
}

/**
 * Send one report to the service, after the ones before it, with where the session stands then;
 * resolves its answer, or null when it did not hear it.
 */
function report($, body) {
  if (!me) return Promise.resolve(null)
  reports = reports.then(() => tell($, body)).catch(() => null)
  return reports
}

async function tell($, body) {
  let answered = null
  try {
    await readFigures($)
    const r = await $.process.run(command('report'), { stdin: said(body), cwd: FOLDER, env: environment(), timeoutMs: REPORT_MS })
    if (r && r.exitCode === 0) answered = JSON.parse(r.stdout)
  } catch {
    answered = null
  }
  if (!answered || typeof answered !== 'object') {
    unheard = true
    void sayAgain($).catch(() => {})
    return null
  }
  unheard = false
  if ('standing' in answered) standing = answered.standing || null
  if (answered.watch > 0) watch = answered.watch
  return answered
}

/** Apart from the other reports, which go on meanwhile. */
async function browserWanted($) {
  if (!me) return
  await $.process.run(command('report'), { stdin: said({ kind: 'browser' }), cwd: FOLDER, env: environment(), timeoutMs: BROWSER_MS })
}

/** One report, as a line: with it, where the session stands. */
function said(body) {
  return JSON.stringify({ ...me, stop, request, limits: figures, limits_at_ms: figuresAt, ...body }, whole) + '\n'
}

/** Half a character (a text cut inside an emoji) would make the whole report unreadable. */
function whole(key, value) {
  return typeof value === 'string' ? value.replace(/\p{Surrogate}/gu, '\ufffd') : value
}

/** The service did not hear a report: a hello, which says everything, goes until it does. */
async function sayAgain($) {
  if (sayingAgain) return
  sayingAgain = true
  try {
    for (let wait = AGAIN_MS; unheard; wait = Math.min(wait * 2, AGAIN_MAX_MS)) {
      await $.clock.sleep(wait)
      if (unheard) await report($, { kind: 'hello' })
    }
  } finally {
    sayingAgain = false
  }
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
