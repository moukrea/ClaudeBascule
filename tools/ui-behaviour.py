#!/usr/bin/env python3
"""Check what the window and the Connector's popup do, with a stand-in for the service (made-up
accounts, no real data).

tools/ui-check.py measures the layout of a state that does not move. This script plays the
service over time: the state changes while the user clicks, types or has a menu open, a request is
slow or fails, the service restarts. Each check is one sentence that must be true.

    python3 tools/ui-behaviour.py               # every check; exit status 1 when one fails
    python3 tools/ui-behaviour.py click draft   # the checks whose name holds one of these words

Needs Playwright for Python, as ui-check.py (pip install playwright && playwright install chromium).
"""
import asyncio, importlib.util, json, sys
from pathlib import Path

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("uicheck", Path(__file__).resolve().parent / "ui-check.py")
uc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(uc)

# Stands in for Tauri. STATE: what `state` answers now; RESULT, FAIL, DELAY: per method, its answer, its
# error, how long it takes (ms); LOG: every other call; WIN: what the page asked of the window. ASKED:
# how many times `state` was asked; WAITS: the service waits for a change to answer it, as it does
# from the version that has `rev`; without it, it answers at once like the ones before.
SHIM = """
window.STATE = %s; window.BROWSERS_ = %s; window.RESULT = {}; window.FAIL = {}; window.DELAY = {}; window.LOG = []; window.WIN = [];
window.ASKED = 0; window.WAITS = %s;
const answer_ = async (args) => {
  ASKED++;
  // As the service: a loop that is stuck shows no new state; that it has been for a minute is news.
  const now = () => { const text = JSON.stringify({ ...STATE, at: 0, step: 0, busy_ms: STATE.busy_ms > 60000 }); if (text !== window.LAST_) { window.LAST_ = text; window.REV_ = (window.REV_ || 100) + 1; } return REV_; };
  if (!WAITS) return JSON.parse(JSON.stringify(STATE));
  for (const end = Date.now() + (args.wait_ms || 0); args.rev === now() && Date.now() < end && !FAIL.state;) await new Promise((r) => setTimeout(r, 20));
  if (FAIL.state) throw FAIL.state;
  return args.rev === now() ? null : { ...JSON.parse(JSON.stringify(STATE)), rev: now() };
};
const w_ = (name) => () => { WIN.push(name); return Promise.resolve(); };
window.__TAURI__ = {
  core: { invoke: async (cmd, args) => {
    const m = cmd === 'call' ? args.method : cmd;
    if (m !== 'state') LOG.push([m, cmd === 'call' ? args.params : args]);
    if (DELAY[m]) await new Promise((r) => setTimeout(r, DELAY[m]));
    if (FAIL[m]) throw FAIL[m];
    if (m === 'state') return answer_(args.params || {});
    return m === 'browsers' ? BROWSERS_ : RESULT[m] ?? null;
  } },
  app: { getVersion: () => Promise.resolve('1.0.0') },
  window: { getCurrentWindow: () => new Proxy({}, { get: (_, k) => (k === 'isMaximized' ? () => Promise.resolve(false) : w_(k)) }) },
};
"""
# Stands in for the browser's extension API: what the popup asks goes through its service worker.
POPUP_SHIM = """
window.VIEW = %s; window.FAIL = {}; window.DELAY = {}; window.RESULT = {}; window.LOG = [];
window.chrome = { runtime: { lastError: null, sendMessage: (m, reply) => {
  if (m.popup !== 'state') LOG.push([m.popup, m.params]);
  setTimeout(() => reply(FAIL[m.popup] ? { error: 'service', detail: FAIL[m.popup] } : { result: m.popup === 'state' ? JSON.parse(JSON.stringify(VIEW)) : RESULT[m.popup] ?? { ok: true } }), DELAY[m.popup] || 0);
} } };
"""
POLL = 1700  # a little more than the page's own period


def ready(i=0, **k):
    """A session to resume (« Send » not clicked yet)."""
    title, cwd, _ = uc.SESSION_TITLES[i]
    return {"session": f"s{i}", "title": title, "cwd": cwd, "state": "ready", "blocked_at_ms": uc.NOW - uc.HOUR, "note": None, "text": None, **k}


def state(n=3, resume=(), variant=""):
    st = uc.fake_state("en", n, variant)
    st["resume"] = list(resume)
    st["login"] = {"account": None, "status": "", "url": None, "lines": [], "message": None}
    st["update"].update(error=None, url=None, installing=None, installed=None)
    return st


def popup_view(n=3, resume=(), **k):
    """What the service gives the popup (popup::view), from the same made-up accounts."""
    st = state(n)
    accounts = [{"name": a["name"], "index": i, "label": a["label"], "icon": None, "place": a["place"], "ended": a["ended"], "renew_by": a["renew_by"], "tier": a["tier"],
                 "subscription": a["subscription"], "in_rotation": True, "exhausted_until": None, "read_at": uc.NOW, "windows": (a["usage"] or {}).get("windows", []), "error": None}
                for i, a in enumerate(st["accounts"])]
    return {"at": uc.NOW, "version": "1.0.0", "language": "en", "observe_only": False, "auto_switch": True, "anticipate": True, "threshold_percent": 95.0, "thresholds": {},
            "active": "alex", "accounts": accounts, "sessions": 2, "resume": [dict(session=e["session"], title=e["title"], state=e["state"], blocked_at_ms=e["blocked_at_ms"], ready_at_ms=e.get("ready_at_ms")) for e in resume],
            "web_account": "alex", "browser_name": "Google Chrome", "update": None, **k}


CHECKS = []


def check(says, **kw):
    def add(f):
        CHECKS.append((f.__name__, says, kw, f))
        return f
    return add


SWITCHED = "STATE.active = 'studio'; STATE.accounts[0].place = 'resting'; STATE.accounts[1].place = 'active';"
ACTIVE = "document.querySelector('.card.active .c-name').textContent"
RESTING = ".card:not(.active) .c-foot .btn.ink >> nth=0"


@check("after a click on a switch of the accounts page, the page still follows the service")
async def follows_after_a_click_on_a_switch(p):
    await p.click(".head-actions label.toggle >> nth=0")
    await p.evaluate(SWITCHED)
    await p.wait_for_timeout(2 * POLL)
    return "Studio" in await p.evaluate(ACTIVE), await p.evaluate(ACTIVE)


@check("what changed while a menu was open shows once it is closed")
async def follows_after_a_menu(p):
    await p.click(".card .more >> nth=0")
    await p.evaluate(SWITCHED)
    await p.wait_for_timeout(POLL)
    await p.keyboard.press("Escape")
    await p.wait_for_timeout(POLL)
    return "Studio" in await p.evaluate(ACTIVE), await p.evaluate(ACTIVE)


@check("sessions to resume that arrive while a message is typed are shown, and the text stays", st=state(resume=[ready(0)]))
async def new_sessions_while_typing(p):
    await p.fill(".composer input", "Go on with step 3")
    await p.evaluate("(more) => STATE.resume.push(...more)", [ready(1), ready(2)])
    await p.wait_for_timeout(2 * POLL)
    tiles, text = await p.evaluate("[document.querySelectorAll('.tile').length, document.querySelector('.composer input').value]")
    return tiles == 3 and text == "Go on with step 3", f"{tiles} of 3 shown, text {text!r}"


@check("the page shows that a session restarted, after its message was sent with Enter", st=state(resume=[ready(0)]))
async def restarted_after_enter(p):
    await p.click(".composer input")
    await p.keyboard.press("Enter")
    await p.evaluate("STATE.resume[0].state = 'resumed'")
    await p.wait_for_timeout(2 * POLL)
    t = await p.evaluate("document.querySelector('.tile .state').textContent")
    return t == "restarted", t


@check("a red banner goes as soon as the service answers again, with the same state")
async def banner_goes(p):
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'")
    await p.wait_for_timeout(POLL)
    await p.evaluate("delete FAIL.state")
    await p.wait_for_timeout(2 * POLL)
    return await p.evaluate("document.getElementById('banner').hidden"), await p.evaluate("document.getElementById('banner').innerText")


@check("a click made while the state changes counts")
async def click_during_a_redraw(p):
    await p.hover(RESTING)
    await p.mouse.down()
    await p.evaluate("async () => { STATE.sessions[1].status = 'busy'; await refresh(); }")
    await p.mouse.up()
    await p.wait_for_timeout(100)
    n = await p.evaluate("modals.length")
    return n == 1, f"{n} dialog opened"


@check("the keyboard's place on the page survives a change of the state")
async def focus_kept(p):
    await p.focus(RESTING)
    await p.evaluate("STATE.sessions[1].status = 'busy'")
    await p.wait_for_timeout(POLL)
    t = await p.evaluate("document.activeElement.tagName")
    return t == "BUTTON", f"focus on {t}"


@check("a message typed for one stop is not sent at the session's next stop", st=state(resume=[ready(0), ready(1)]))
async def old_draft(p):
    await p.fill(".composer input >> nth=1", "Typed and never sent")
    await p.fill(".composer input >> nth=0", "Yes, drop the old table")
    await p.click(".composer .btn >> nth=0")
    await p.evaluate("STATE.resume = []")
    await p.wait_for_timeout(POLL)
    await p.evaluate("(k) => { LOG.length = 0; STATE.resume = k; }", [ready(0, blocked_at_ms=uc.NOW), ready(1, blocked_at_ms=uc.NOW)])
    await p.wait_for_timeout(POLL)
    await p.click(".head .btn.ink")
    sent = await p.evaluate("LOG.filter((c) => c[0] === 'resume.send').map((c) => [c[1].texts.s0, c[1].texts.s1])[0]")
    return all(t in (None, "Continue.") for t in sent), sent


@check("a message being typed is there in the next window, until it is sent", st=state(resume=[ready(0), ready(1)]))
async def draft_survives_an_update(p):
    await p.click("#tabs .tab >> nth=1")
    await p.fill(".composer input >> nth=0", "Go on with step 3")
    await p.reload()
    await p.wait_for_function("typeof S !== 'undefined' && S && document.querySelector('.composer')")
    texts = "[...document.querySelectorAll('.composer input')].map((i) => i.value)"
    kept = await p.evaluate(texts)
    await p.click(".composer .btn >> nth=0")
    await p.wait_for_timeout(500)
    await p.reload()
    await p.wait_for_function("typeof S !== 'undefined' && S && document.querySelector('.composer')")
    return kept == ["Go on with step 3", "Continue."] and await p.evaluate(texts) == ["Continue.", "Continue."], f"{kept}, then {await p.evaluate(texts)}"


@check("« Sign in again » in a card's menu lets Claude Bascule renew the sign-in by itself, as the card's button does", st=state(5))
async def menu_signs_in_again(p):
    await p.evaluate("RESULT['renew.start'] = { mode: 'auto' }")
    await p.click(".card:has-text('Nordlicht') .more")
    await p.click(".menu-item:has-text('Sign in again')")
    await p.wait_for_timeout(200)
    calls = await p.evaluate("LOG.map((c) => c[0]).filter((c) => /^(login|renew)/.test(c))")
    return calls == ["renew.start"], ", ".join(calls)


RUNNING = "STATE.login = { account: 'lab', status: 'running', url: 'https://claude.ai/oauth/authorize?made-up', lines: [], message: null };"


@check("a click beside the sign-in dialog does not cancel the sign-in under way")
async def click_beside_a_sign_in(p):
    await p.evaluate(f"startLogin(S.accounts[2]); {RUNNING}")
    await p.wait_for_timeout(POLL)
    await p.mouse.click(120, 400)
    await p.wait_for_timeout(200)
    calls = await p.evaluate("LOG.map((c) => c[0]).filter((c) => c === 'login.cancel')")
    return not calls, f"login.cancel sent {len(calls)} time(s)"


@check("a sign-in that cannot start says why in its dialog and stops waiting")
async def sign_in_that_cannot_start(p):
    await p.evaluate("FAIL['login.start'] = 'run claude auth login: No such file or directory'; startLogin(S.accounts[2])")
    await p.wait_for_timeout(5000)
    text, spins = await p.evaluate("[document.querySelector('.modal').innerText, !!document.querySelector('.modal .spinner')]")
    return "Claude Code was not found" in text and "Try again" in text and not spins, text.replace("\n", " | ")


@check("Escape does not drop changed settings without a word")
async def settings_and_escape(p):
    await p.evaluate("openSettings('switch')")
    await p.click(".pane label.toggle >> nth=0")
    await p.keyboard.press("Escape")
    await p.wait_for_timeout(100)
    n = await p.evaluate("modals.length")
    return n >= 1, "the dialog closed and the change is gone"


@check("a switch that takes a while shows that it runs")
async def slow_action(p):
    await p.evaluate("DELAY.switch = 5000")
    await p.click(RESTING)
    await p.click(".modal .btn.ink")
    await p.wait_for_timeout(1500)
    card, line = await p.evaluate("[!!document.querySelector('.card .btn .spinner'), (document.querySelector('.toast') || {}).innerText || '']")
    return card and "Switching to" in line, f"spinner on the card {card}, line {line!r}"


@check("the reason of an action that failed can still be read after ten seconds")
async def failure_stays(p):
    await p.evaluate("FAIL.switch = 'the vault entry is signed in as someone else'")
    await p.click(RESTING)
    await p.click(".modal .btn.ink")
    await p.wait_for_timeout(10000)
    return "someone else" in await p.evaluate("document.body.innerText"), "gone"


USE_RESET = ".card[data-k=lab] .notice .btn"
RESET_ENDS = "STATE.events = [{ at: Date.now(), kind: '%s', data: { account: 'lab', by: 'person', clears: ['five_hour', 'seven_day'], why: '%s' } }]; STATE.accounts[2].reset = null;"


@check("an offered reset is used after one confirmation, which says what starts again, how many are left and until when")
async def reset_used(p):
    await p.click(USE_RESET)
    asks = await p.inner_text(".modal")
    # Enter does not answer: the safe button has the focus.
    safe = await p.evaluate("document.activeElement.textContent")
    sent = await p.evaluate("LOG.filter((c) => c[0] === 'reset.use').length")
    await p.evaluate("RESULT['reset.use'] = { started: true }")
    await p.click(".modal .btn.ink")
    await p.evaluate("STATE.accounts[2].reset = { running: true, checking: false, next_ms: 0 }")
    await p.wait_for_timeout(POLL)
    card, offers = await p.evaluate(f"[document.querySelector('.card[data-k=lab]').innerText, !!document.querySelector('{USE_RESET}')]")
    await p.evaluate(RESET_ENDS % ("reset.used", ""))
    await p.wait_for_timeout(POLL)
    line, calls = await p.evaluate("[(document.querySelector('.toast') || {}).innerText || '', LOG.filter((c) => c[0] === 'reset.use')]")
    right = all(w in asks for w in ("5 h (100 %), Week (97 %)", "1 offered reset · until")) and "would be lost" not in asks
    ok = right and safe == "Cancel" and sent == 0 and "Using the reset" in card and not offers and "Reset used" in line and calls == [["reset.use", {"account": "lab", "grant": "weekly-1"}]]
    return ok, f"{asks!r}, focus on {safe}, {card!r}, {line!r}, {calls}"


@check("used from the list while the account has quota left, a reset is said to be wasted, and one that was not used says why")
async def reset_not_used(p):
    await p.evaluate("Object.assign(STATE.accounts[0].usage.resets.grants[0], { usable_now: true })")
    await p.wait_for_timeout(POLL)
    await p.click(".card[data-k=alex] .resets")
    offers = await p.evaluate("document.querySelector('.modal .grant').innerText")
    await p.click(".modal .grant .btn")
    asks = await p.inner_text(".modal")
    await p.click(".modal .btn.ink")
    await p.evaluate((RESET_ENDS % ("reset.failed", "ineligible")).replace("'lab'", "'alex'"))
    await p.wait_for_timeout(POLL)
    line = await p.evaluate("(document.querySelector('.toast.bad') || {}).innerText || ''")
    names = "refills: week\n" in offers.lower() and not any(w in offers + asks for w in ("oauth", "cowork"))
    return names and "29 % is still to use" in asks and "nothing was used" in line and "ineligible" not in line, f"{offers!r}, {asks!r}, {line!r}"


@check("one reset at a time: while one is used, no other can be asked for; one kept for a limit is not offered before it")
async def reset_one_at_a_time(p):
    before = await p.evaluate(f"document.querySelector('{USE_RESET}').disabled")
    await p.evaluate("STATE.accounts[1].reset = { running: true, checking: true, next_ms: 0 }")
    await p.wait_for_timeout(POLL)
    during, says = await p.evaluate(f"[document.querySelector('{USE_RESET}').disabled, document.querySelector('.card[data-k=studio]').innerText]")
    await p.click(".card[data-k=alex] .resets")
    kept = await p.evaluate("document.querySelectorAll('.modal .grant .btn').length")
    return not before and during and "without using another one" in says and kept == 0, f"{before} {during} {says!r} {kept}"


@check("a setting the service refused goes back to what it is")
async def refused_setting(p):
    await p.evaluate("FAIL['settings.set'] = 'No space left on device'")
    await p.click("#auto label")
    await p.wait_for_timeout(2 * POLL)
    shown, real = await p.evaluate("[document.querySelector('#auto input').checked, S.settings.auto_switch]")
    return shown == real, f"automatic switch shown {shown}, in the service {real}"


@check("« Update » while GitHub cannot be reached offers no version « null »")
async def update_offline(p):
    await p.evaluate("RESULT['update.check'] = { ...STATE.update, latest: null, available: false, notes: null, error: 'GitHub unreachable' }")
    await p.click(".upd-pill")
    await p.wait_for_timeout(400)
    text = (await p.evaluate("document.querySelector('.modal').innerText")).replace("\n", " | ")
    return "null" not in text and "1.1.0" in text and "GitHub cannot be reached" in text, text


@check("« Sign in again » says at once that it runs, once, and never cuts the sign-in it opened", st=state(5))
async def sign_in_again_once(p):
    await p.evaluate("STATE.accounts[0].renew_by = Date.now() + 86400000; DELAY['renew.start'] = 1500; RESULT['renew.start'] = { mode: 'manual' }")
    await p.wait_for_timeout(POLL)
    button = ".notice .btn"
    await p.click(button)
    await p.wait_for_timeout(700)
    waits, line = await p.evaluate("[document.querySelector('.notice .btn').disabled, (document.querySelector('.toast') || {}).innerText || '']")
    # Pressed again while it runs, from the menu, then once its dialog is open.
    await p.evaluate("signIn(S.accounts[0])")
    await p.wait_for_timeout(1600)
    await p.evaluate("STATE.login = { account: 'alex', status: 'running', url: 'https://claude.ai/x', opened: true, lines: [], message: null }; signIn(S.accounts[0]); startLogin(S.accounts[0])")
    await p.wait_for_timeout(2 * POLL)
    calls = await p.evaluate("LOG.map((c) => c[0]).filter((m) => /renew|login/.test(m))")
    return waits and "sign-in page" in line and calls == ["renew.start", "login.start"], f"button waits {waits}, line {line!r}, calls {calls}"


@check("one click in the banner signs every account in again, and the sitting can go on without one", st=state(5, variant="ended"))
async def banner_signs_in(p):
    await p.evaluate("RESULT['renew.start'] = { mode: 'auto' }")
    asks = await p.evaluate("document.getElementById('ask').innerText")
    await p.click("#ask .btn")
    await p.wait_for_timeout(200)
    await p.evaluate("Object.assign(STATE, { sign_in: null, sitting: { account: 'alex', n: 1, of: 3 } }); refresh()")
    await p.wait_for_timeout(POLL)
    goes_on = await p.evaluate("document.getElementById('ask').innerText")
    await p.click("#ask .btn:has-text('Skip')")
    await p.wait_for_timeout(200)
    calls = await p.evaluate("LOG.filter((c) => /^renew/.test(c[0])).map((c) => [c[0], (c[1] || {}).account ?? null])")
    return "to sign in again" in asks and "(1 of 3)" in goes_on and calls == [["renew.start", None], ["renew.skip", None]], f"{asks!r}, then {goes_on!r}, {calls}"


@check("an update that installed is not called unfinished by the window that saw it install")
async def update_that_installed(p):
    await p.evaluate("STATE.update.installing = '1.1.0'")
    await p.wait_for_timeout(POLL)
    await p.evaluate("Object.assign(STATE.update, { installing: null, available: false, current: '1.1.0', installed: { from: '1.0.0', to: '1.1.0', at_ms: Date.now(), auto: true } })")
    await p.wait_for_timeout(POLL)
    t = await p.evaluate("[...document.querySelectorAll('.toast')].map((t) => t.innerText)")
    return not any("did not finish" in x for x in t), " | ".join(t)


@check("a held Enter on « Remove » in a card's menu does not remove the account")
async def held_enter(p):
    await p.focus(".card:has-text('Nordlicht') .more")
    await p.keyboard.press("Enter")
    for _ in range(await p.evaluate("document.querySelectorAll('.menu-item').length") - 1):
        await p.keyboard.press("Tab")
    for _ in range(12):
        await p.keyboard.down("Enter")
        await p.wait_for_timeout(33)
    await p.keyboard.up("Enter")
    calls = await p.evaluate("LOG.filter((c) => c[0] === 'accounts.remove').length")
    return calls == 0, f"accounts.remove sent {calls} time(s)"


@check("a held Enter on a card's « Switch » asks, and does not answer its own question")
async def held_enter_asks(p):
    await p.focus(RESTING)
    for _ in range(12):
        await p.keyboard.down("Enter")
        await p.wait_for_timeout(33)
    await p.keyboard.up("Enter")
    n, calls = await p.evaluate("[modals.length, LOG.filter((c) => c[0] === 'switch').length]")
    return n == 1 and calls == 0, f"{n} dialog, switch sent {calls} time(s)"


@check("« Show » for the accounts out of rotation is remembered by the next window", st=state(5, variant="hidden"))
async def show_hidden(p):
    await p.click(".hidden-note button")
    await p.reload()
    await p.wait_for_function("document.querySelector('.card')")
    n = await p.evaluate("document.querySelectorAll('.card').length")
    return n == 5, f"{n} of 5 cards"


# ---------- drawing ----------
@check("a change of a session does not touch the cards, nor a button's handler what it was for")
async def cards_stay(p):
    await p.evaluate("window.CARDS = [...document.querySelectorAll('.card')]; window.BTN = document.querySelector('.card:not(.active) .c-foot .btn.ink')")
    await p.evaluate("STATE.sessions[1].status = 'busy'; STATE.accounts[1].usage.windows[0].percent = 77")
    await p.wait_for_timeout(POLL)
    kept, shown = await p.evaluate("[CARDS.every((c, i) => c === document.querySelectorAll('.card')[i]) && BTN.isConnected, document.querySelectorAll('.card')[1].innerText.includes('77')]")
    await p.click(RESTING)
    title = await p.evaluate("document.querySelector('.modal h3').innerText")
    return kept and shown and "Studio" in title, f"kept {kept}, shown {shown}, {title}"


@check("every switch of the page sends what it shows, also after the page was drawn again")
async def switches_after_a_redraw(p):
    seen = []
    for i in range(3):
        for _ in range(2):
            await p.evaluate("STATE.sessions[1].status = STATE.sessions[1].status === 'busy' ? 'idle' : 'busy'; LOG.length = 0")
            await p.evaluate("refresh()")
            await p.click(f".head-actions label.toggle >> nth={i}")
            await p.wait_for_timeout(100)
            sent, shown = await p.evaluate(f"[Object.values(LOG.find((c) => c[0] === 'settings.set')[1].settings)[0], document.querySelectorAll('.head-actions input')[{i}].checked]")
            seen.append(sent == shown)
            await p.evaluate("Object.assign(STATE.settings, LOG.find((c) => c[0] === 'settings.set')[1].settings)")
    return all(seen), str(seen)


@check("what is under a button held down does not change until it is released")
async def held_button(p):
    await p.hover(RESTING)
    await p.mouse.down()
    await p.evaluate("Object.assign(STATE.accounts[1], { place: 'signed_out', ended: 'time_limit' }); refresh()")
    await p.wait_for_timeout(200)
    held = await p.evaluate("document.querySelectorAll('.card')[1].innerText.includes('Switch')")
    await p.mouse.up()
    await p.wait_for_timeout(300)
    after, calls = await p.evaluate("[document.querySelectorAll('.card')[1].innerText.includes('Sign in again'), LOG.map((c) => c[0]).filter((c) => /login|renew/.test(c))]")
    return held and after and not calls, f"held {held}, after {after}, {calls}"


@check("each change shows at once, and a service at rest is asked three times a minute", waits=True)
async def waits_for_changes(p):
    await p.wait_for_timeout(300)
    n = await p.evaluate("ASKED")
    await p.wait_for_timeout(4000)
    rest = await p.evaluate("ASKED") - n
    await p.evaluate(SWITCHED)
    await p.wait_for_timeout(150)
    name = await p.evaluate(ACTIVE)
    return rest <= 1 and "Studio" in name, f"asked {rest} times in 4 s at rest, active {name}"


@check("the page follows a service that waits, also after an action and after a restart", waits=True)
async def follows_after_a_restart(p):
    await p.click(".head-actions .icon-btn >> nth=1")
    await p.wait_for_timeout(200)
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'; STATE.sessions[1].status = 'busy'")
    await p.wait_for_timeout(500)
    away = await p.evaluate("document.getElementById('banner').innerText")
    await p.evaluate("delete FAIL.state; REV_ = 7; LAST_ = ''; " + SWITCHED)
    await p.wait_for_timeout(POLL + 300)
    name, banner = await p.evaluate(f"[{ACTIVE}, document.getElementById('banner').hidden]")
    return "restarting" in away and "Studio" in name and banner, f"{away} | {name} | banner gone {banner}"


NULLS = """async () => {
  const said = [], full = JSON.stringify(STATE);
  const real = console.error; console.error = (e) => said.push(String(e));
  for (const key of Object.keys(STATE).filter((k) => !['accounts', 'settings'].includes(k))) {
    STATE = JSON.parse(full); STATE[key] = null;
    for (const p of ['accounts', 'sessions', 'journal']) { page = p; await refresh(); const n = said.length; for (const t of ['browser', 'claude_code', 'about']) { openSettings(t); modals.at(-1).close(); } if (said.length) return `${key} null, ${p}: ${said[0]}`; }
  }
  for (const key of Object.keys(JSON.parse(full).accounts[0])) if (key !== 'name') {
    STATE = JSON.parse(full); STATE.accounts[0][key] = null; page = 'accounts'; await refresh(); if (said.length) return `an account's ${key} null: ${said[0]}`;
  }
  console.error = real; return '';
}"""


@check("a field the service leaves empty breaks no page")
async def empty_fields(p):
    seen = await p.evaluate(NULLS)
    return not seen, seen


@check("markup in names, titles, notes and errors stays text", st=state(resume=[ready(0)]))
async def markup_stays_text(p):
    bad = "<img src=x onerror=window.HURT=1><b>x</b>"
    await p.evaluate("""(bad) => {
      for (const a of STATE.accounts) { a.label = a.email = bad + a.name; a.usage_error = bad; }
      for (const e of [...STATE.sessions, ...STATE.resume]) { e.title = e.cwd = bad; e.note = bad; }
      STATE.events.push({ at: Date.now(), kind: 'cic.failed', data: { account: 'alex', error: bad } });
      STATE.update.notes = '# 1.1.0\\n## ' + bad + '\\n- ' + bad;
    }""", bad)
    found = 0
    for page in ("accounts", "sessions", "journal"):
        await p.evaluate(f"page = '{page}'; refresh()")
        await p.wait_for_timeout(100)
        found += await p.evaluate("document.querySelectorAll('#page img, #page b').length")
    await p.evaluate("complain('" + bad + "'); showUpdate()")
    found += await p.evaluate("document.querySelectorAll('#layer img, #toasts img, #toasts b, .notes b').length")
    return found == 0 and not await p.evaluate("!!window.HURT"), f"{found} elements made"


# The state behind proxies that note each field the page reads, on every page and in the dialogs.
READS = """() => {
  const seen = new Set(), real = S;
  const watch = (v, path) => (v === null || typeof v !== 'object' ? v : new Proxy(v, { get: (t, k) => {
    const x = Reflect.get(t, k), list = Array.isArray(t);
    if (typeof k !== 'string' || k === 'toJSON' || typeof x === 'function' || (list && k === 'length')) return x;
    const here = list ? path + '[]' : path ? path + '.' + k : k;
    if (!list) seen.add(here);
    return watch(x, here);
  } }));
  const look = (f) => { S = watch(real, ''); try { f(); } finally { S = real; } };
  for (const p of ['accounts', 'sessions', 'journal']) { page = p; look(() => render(true)); }
  for (const t of ['switch', 'thresholds', 'delays', 'accounts', 'browser', 'resume', 'claude_code', 'appearance', 'advanced', 'about']) look(() => { openSettings(t); settingsRepaint(); modals.at(-1).close(); });
  look(() => { confirmSwitch(S.accounts[1]); openResets(S.accounts[0]); showUpdate(); updateNotices(S); openRename(S.accounts[0]); browserState(); browserName(S.web); syncCic(); });
  login = { m: modals[0], account: 'lab', stage: 'running', lost: 0 }; look(() => renderLogin());
  return [...seen];
}"""


@check("the page reads no field of the state but the ones the service is held to (tools/state-fields.txt)", st=uc.fake_state("en", 8, "cic"))
async def fields_of_the_state(p):
    listed = [l.lstrip("?") for l in (uc.ROOT / "tools/state-fields.txt").read_text().splitlines() if l and not l.startswith("#")]
    read = [f for f in await p.evaluate(READS) if not f.startswith("settings") and not f.startswith("events[].data.") and f != "events[].count"]
    # A field that holds others is there when they are.
    new = [f for f in read if not any(l == f or l.startswith((f + ".", f + "[")) for l in listed)]
    return not new and len(read) > 60, f"{len(read)} read, not listed: {new}"


# ---------- the Log ----------
def journal(n, kind="usage.rate_limited", first=()):
    """The service's journal in the page: `n` events, then older ones of other kinds, given by pages as it does."""
    events = [{"at": uc.NOW - i * 60_000, "first": uc.NOW - i * 60_000, "kind": kind, "data": {"account": "alex", "retry_after_s": 600}, "count": 1} for i in range(n)]
    events += [{"at": uc.NOW - (n + i) * 60_000, "first": uc.NOW - (n + i) * 60_000, "count": 1, **e} for i, e in enumerate(first)]
    return """window.JOURNAL = %s; RESULT.journal = null; const real_ = __TAURI__.core.invoke;
      __TAURI__.core.invoke = async (cmd, args) => { if (cmd !== 'call' || args.method !== 'journal' || FAIL.journal) return real_(cmd, args);
        const p = args.params; LOG.push(['journal', p]);
        const all = JOURNAL.filter((e) => (!p.before || e.at < p.before) && (!p.group || group(e.kind) === p.group));
        return { events: all.slice(0, p.limit), more: all.length > p.limit }; };
      STATE.journal = 1; go('journal');""" % json.dumps(events)


LINES = "document.querySelectorAll('.ev').length"
OLDER = "[...document.querySelectorAll('.hidden-note .btn')].some((b) => /Older/.test(b.textContent))"


@check("the Log goes back page by page, each from where the last one ends")
async def log_older(p):
    await p.evaluate(journal(450))
    # The first page ends with a line that stands for several: what comes before the first of them.
    first = await p.evaluate("Object.assign(JOURNAL[199], { count: 3, first: JOURNAL[199].at - 40000 }).first")
    await p.wait_for_timeout(600)
    seen = [await p.evaluate(LINES)]
    for _ in range(2):
        await p.click(".hidden-note .btn")
        await p.wait_for_timeout(500)
        seen.append(await p.evaluate(LINES))
    twice = await p.evaluate("new Set(journal.events.map((e) => e.at)).size !== journal.events.length")
    before = await p.evaluate("LOG.filter((c) => c[0] === 'journal' && c[1].before).map((c) => c[1].before)[0]")
    return seen == [200, 400, 450] and before == first and not twice and not await p.evaluate(OLDER), f"{seen} lines, some twice: {twice}, from {before} ({first})"


@check("a filter of the Log finds what is older than its last lines, and never says « Nothing yet » while there is more")
async def log_filter(p):
    await p.evaluate(journal(450, first=[{"kind": "switch", "data": {"from": "alex", "to": "studio", "reason": "manual", "manual": True}}]))
    await p.wait_for_timeout(600)
    await p.click(".seg2 button >> nth=1")
    await p.wait_for_timeout(600)
    lines, text = await p.evaluate(f"[{LINES}, document.getElementById('page-in').innerText]")
    # A page of lines this window has no words for (a newer service): not nothing, there is more.
    await p.evaluate("JOURNAL.forEach((e) => { e.kind = 'something.new'; }); STATE.journal = 2; filter = 'all'; render(true)")
    await p.wait_for_timeout(POLL)
    none, older, page = await p.evaluate(f"[{LINES}, {OLDER}, document.getElementById('page-in').innerText]")
    return lines == 1 and "Nothing yet" not in text and none == 0 and older and "Nothing yet" not in page, f"{lines} line(s): {text[-120:]!r}; then {none}: {page[-120:]!r}"


@check("« Older » while the service is away keeps the lines and says why; they go on after")
async def log_older_fails(p):
    await p.evaluate(journal(450))
    await p.wait_for_timeout(600)
    await p.evaluate("FAIL.journal = 'the Claude Bascule service is not running'")
    await p.click(".hidden-note .btn")
    await p.wait_for_timeout(600)
    lines, older, toast = await p.evaluate(f"[{LINES}, {OLDER}, (document.querySelector('.toast.bad') || {{}}).innerText || '']")
    await p.evaluate("delete FAIL.journal")
    await p.click(".hidden-note .btn")
    await p.wait_for_timeout(600)
    return lines == 200 and older and "not running" in toast and await p.evaluate(LINES) == 400, f"{lines} lines, « Older » {older}, line {toast!r}, then {await p.evaluate(LINES)}"


@check("what only the journal's file has (an account added) shows in the Log at once")
async def log_file_only(p):
    await p.evaluate(journal(3))
    await p.wait_for_timeout(600)
    await p.evaluate("JOURNAL.unshift({ at: Date.now(), first: Date.now(), kind: 'accounts.add', data: { name: 'studio' }, count: 1 }); STATE.journal = 2")
    await p.wait_for_timeout(POLL)
    text = await p.evaluate("document.querySelector('.ev').innerText")
    return "Account added" in text, text


@check("the Log names a session by its title, or says that it is closed: never by its id")
async def log_names_sessions(p):
    await p.evaluate(journal(0))
    await p.evaluate("""() => { STATE.events = [{ at: 1, kind: 'resume.sent', data: { session: 'gone-1', title: 'Closed since', cwd: '/w' } }];
      JOURNAL = ['s1', 'gone-1', 'gone-2'].map((session, i) => ({ at: Date.now() - i, first: Date.now() - i, count: 1, kind: 'resume.failed', data: { session, why: 'no answer' } })); STATE.journal = 9; }""")
    await p.wait_for_timeout(POLL)
    log = await p.evaluate("[...document.querySelectorAll('.ev')].map((e) => e.innerText.replace(/\\s+/g, ' ')).join(' | ')")
    return uc.SESSION_TITLES[1][0] in log and "Closed since" in log and "a session that is closed" in log and "gone-" not in log, log


@check("no raw code of the service in the Log: a reason has words, or is not shown")
async def log_words(p):
    await p.evaluate("""STATE.settings.language = 'fr'; STATE.language = 'fr'; STATE.events = [
      { kind: 'resume.failed', data: { session: 's0', why: 'no restart' } }, { kind: 'resume.failed', data: { session: 's0', why: 'not connected' } }, { kind: 'window.reloaded', data: { why: 'silent' } },
      { kind: 'resume.withdrawn', data: { session: 's0', title: 'X', why: 'update', to: '1.1.0' } }, { kind: 'cic.failed', data: { account: 'alex', error: 'Claude in Chrome did not offer to sign in' } },
      { kind: 'web.switch_failed', data: { account: 'alex', error: 'claude.ai did not accept the saved session' } },
      { kind: 'all_exhausted', data: { account: 'alex', why: 'signed_out', return: null, partly: false } }].map((e, i) => ({ at: Date.now() - i * 1000, ...e })); FAIL.journal = "unknown method 'journal'"; go('journal')""")
    await p.wait_for_timeout(POLL)
    text = await p.evaluate("document.getElementById('page-in').innerText")
    raw = [w for w in ("no restart", "not connected", "silent", "update", "did not") if w in text]
    # A sign-in that ended is no limit: others may have room.
    return not raw and "n'a pas affiché la page attendue" in text and "connexion expirée" in text and "Plus aucun compte" not in text, f"{raw} in {text!r}"


@check("a filter of the Log pressed while the service is away is asked once, and again when it is back", waits=True)
async def log_filter_away(p):
    await p.evaluate(journal(50))
    await p.wait_for_timeout(600)
    await p.evaluate("FAIL.state = FAIL.journal = 'the Claude Bascule service is not running'; DELAY.journal = 2; LOG.length = 0; refresh()")
    await p.wait_for_timeout(300)
    await p.evaluate("document.querySelectorAll('.seg2 button')[1].click()")
    await p.wait_for_timeout(2000)
    asked = "LOG.filter((c) => c[0] === 'journal').length"
    away = await p.evaluate(asked)
    await p.evaluate("delete FAIL.state; delete FAIL.journal; LOG.length = 0")
    await p.wait_for_timeout(2 * POLL)
    back, group = await p.evaluate(f"[{asked}, (LOG.find((c) => c[0] === 'journal') || [0, {{}}])[1].group]")
    return 1 <= away <= 2 and back >= 1 and group == "switch", f"{away} reads while away, {back} once back ({group})"


@check("why an update did not install is about the update: never about a sign-in or the quotas, never raw")
async def update_reasons(p):
    wrong = []
    for why, key in (
        ("the new programs could not be written: nothing was changed", "e_files"),
        ("nothing can be written in /home/x/.local/state/bascule: nothing was changed", "e_files"),
        ("systemd does not answer here for now: nothing was changed, try again in a moment", "e_system"),
        ("Claude Bascule 1.1.0 does not work here (its service did not answer within 90 seconds): version 1.0.0 is back", "e_back"),
        ("Claude Bascule 1.1.0 is installed, but its service did not answer within 90 seconds", "e_not_restarted"),
        ("neither Claude Bascule 1.1.0 nor 1.0.0 works here: its service keeps ending", "e_reinstall"),
        ("an update is already being installed", "e_install_runs"),
        ("the installer stopped (exit code 1)", "e_installer"),
    ):
        said, dialog = await p.evaluate("""([why, key]) => { while (modals.length) modals.at(-1).close();
          STATE.update = { ...STATE.update, installing: null, available: true, latest: '1.1.0', failed: { from: '1.0.0', to: '1.1.0', at_ms: Date.now(), auto: false, failed: why, back: false, again_ms: null } };
          return refresh().then(() => { showUpdate(); return [tr(key, { x: '1.0.0' }), document.querySelector('.modal').innerText]; }); }""", [why, key])
        await p.evaluate("modals.at(-1).close(); openSettings('about')")
        about = await p.evaluate("document.querySelector('.about').innerText")
        if said not in dialog or said not in about:
            wrong.append((why, said, dialog, about))
    await p.evaluate("modals.at(-1).close()")
    await p.evaluate(journal(0))
    await p.evaluate("""() => { JOURNAL = [
      ['update.went_back', { to: '1.2.0', back_to: '1.0.0', why: 'its service did not answer within 90 seconds' }],
      ['update.failed', { to: '1.1.0', why: 'the programs in place could not be kept: nothing was changed' }],
      ['notify.failed', { error: 'the desktop did not show the notification (GDBus.Error: x)' }],
    ].map(([kind, data], i) => ({ at: Date.now() - i, first: Date.now() - i, count: 1, kind, data })); STATE.journal = 9; }""")
    await p.wait_for_timeout(POLL)
    log = await p.evaluate("[...document.querySelectorAll('.ev')].map((e) => e.innerText).join(' | ')")
    raw = [w for w in ("answer within", "nothing was changed", "GDBus", "quotas", "sign-in") if w in log]
    return not wrong and log and not raw, f"{wrong} {raw} {log!r}"


# ---------- dialogs ----------
@check("Tab stays in the dialog that is open, and closing it gives the focus back to its button")
async def tab_stays(p):
    await p.focus(RESTING)
    await p.keyboard.press("Enter")
    await p.wait_for_timeout(60)
    out = 0
    for _ in range(14):
        await p.keyboard.press("Tab")
        out += await p.evaluate("!!document.activeElement.closest('#frame')")
    await p.keyboard.press("Escape")
    back = await p.evaluate("document.activeElement.innerText")
    return out == 0 and "Switch" in back, f"{out} of 14 stops behind the dialog, back on {back!r}"


@check("the arrows move in a menu, and Escape gives the focus back to its button")
async def arrows(p):
    await p.focus(".card .more >> nth=1")
    await p.keyboard.press("Enter")
    first = await p.evaluate("document.activeElement.innerText")
    await p.keyboard.press("ArrowDown")
    second = await p.evaluate("document.activeElement.innerText")
    await p.keyboard.press("End")
    last = await p.evaluate("document.activeElement.innerText")
    await p.keyboard.press("Escape")
    back = await p.evaluate("document.activeElement.matches('.more')")
    return first != second and "Remove" in last and back, f"{first} → {second} → {last}, back on the button {back}"


RING = "getComputedStyle(document.activeElement).outlineStyle !== 'none' && document.activeElement !== document.body"


@check("a ring shows where the keyboard is, never after a click nor on what a click opened")
async def ring(p):
    await p.evaluate("confirmSwitch(S.accounts[1])")
    await p.wait_for_timeout(200)
    alone = await p.evaluate(RING)
    await p.evaluate("modals[0].close()")
    await p.click(RESTING)
    await p.wait_for_timeout(200)
    opened = await p.evaluate("[document.activeElement.textContent, " + RING + "]")
    await p.keyboard.press("Shift+Tab")
    tab = await p.evaluate(RING)
    await p.keyboard.press("Escape")
    await p.click("#settings-btn")
    await p.wait_for_timeout(200)
    # The class too: other engines guess otherwise when a script moves the focus after a click.
    clicked = await p.evaluate(RING + " || document.documentElement.classList.contains('keys')")
    return not alone and opened == ["Switch", False] and tab and not clicked, f"opened by nobody {alone}, by a click {opened}, after Tab {tab}, after another click {clicked}"


@check("the button that waited for its action has the keyboard's place again, and an arrow at the end of a list keeps it")
async def focus_given_back(p):
    await p.evaluate("DELAY.reread = 700")
    await p.focus("[aria-label='Re-read quotas']")
    await p.keyboard.press("Enter")
    await p.wait_for_timeout(1500)
    after = await p.evaluate("document.activeElement.getAttribute('aria-label')")
    await p.evaluate("openSettings('accounts')")
    await p.focus(".acct-item[data-k=studio] [aria-label='Move up']")
    await p.keyboard.press("Enter")
    top = await p.evaluate("[document.activeElement.getAttribute('aria-label'), document.activeElement.closest('.acct-item')?.dataset.k]")
    return after == "Re-read quotas" and top == ["Move up", "studio"], f"after a re-read: {after}; at the top: {top}"


@check("a second click on a menu's button closes the menu")
async def menu_closes(p):
    await p.click(".card .more >> nth=0")
    await p.click(".card .more >> nth=0")
    n = await p.evaluate("document.querySelectorAll('.popover').length")
    await p.click(".card .more >> nth=0")
    again = await p.evaluate("document.querySelectorAll('.popover').length")
    return n == 0 and again == 1, f"{n} open after the second click, {again} after the third"


@check("the window can be closed and minimised while a dialog is open")
async def window_buttons(p):
    await p.evaluate("installing('1.1.0')")
    await p.wait_for_timeout(300)
    for b in ("n", "c"):
        r = await p.evaluate(f"(() => {{ const r = document.querySelector('#wc .{b}').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()")
        await p.mouse.click(*r)
    win = await p.evaluate("WIN.filter((w) => w === 'close' || w === 'minimize')")
    return win == ["minimize", "close"], str(win)


@check("the question of a switch follows what happens meanwhile, and promises nothing about sessions nobody sees")
async def switch_question(p):
    await p.click(RESTING)
    await p.wait_for_timeout(200)
    text = "document.querySelector('.modal').innerText"
    before = await p.evaluate(text)
    await p.evaluate("STATE.claude_mod.status.installed = null")
    await p.wait_for_timeout(POLL)
    alone = await p.evaluate(text)
    await p.evaluate(SWITCHED)
    await p.wait_for_timeout(POLL)
    chips, note = await p.evaluate("[document.querySelectorAll('.modal .chip.live').length, " + text + "]")
    return "offered for resuming" in before and "Every Claude Code session" in alone and "resuming" not in alone and chips and "Every Claude Code session" not in note, f"{before!r} / {alone!r} / {note!r}"


@check("a question about an account follows what becomes of it: in use, it cannot be removed; gone, nothing is asked any more")
async def account_question(p):
    await p.evaluate("openRename(S.accounts[1]); confirmRemove(S.accounts[1])")
    await p.wait_for_timeout(200)
    last = "[...document.querySelectorAll('.modal')].pop()"
    can = "!" + last + ".querySelector('.btn.danger').disabled"
    before = await p.evaluate(can)
    await p.evaluate(SWITCHED)
    await p.wait_for_timeout(POLL)
    after, says = await p.evaluate(f"[{can}, {last}.innerText]")
    await p.evaluate("STATE.accounts.splice(1, 1); STATE.active = 'alex'; STATE.accounts[0].place = 'active'")
    await p.wait_for_timeout(POLL)
    left = await p.evaluate("document.querySelectorAll('.modal').length")
    return before and not after and "switch to another" in says.lower() and left == 0, f"{before} {after} {says!r} left={left}"


@check("the question of an update closes once that update is installed")
async def update_question(p):
    await p.evaluate("showUpdate()")
    # A state of before the check that found the update takes nothing back.
    await p.evaluate("STATE.update.available = false; STATE.update.latest = null")
    await p.wait_for_timeout(POLL)
    asked = await p.evaluate("document.querySelectorAll('.modal').length")
    await p.evaluate("STATE.update.installing = '1.1.0'")
    await p.wait_for_timeout(POLL)
    during = await p.evaluate("document.querySelectorAll('.modal').length")
    await p.evaluate("Object.assign(STATE.update, { installing: null, available: false, current: '1.1.0', installed: { from: '1.0.0', to: '1.1.0', at_ms: Date.now(), auto: true } })")
    await p.wait_for_timeout(POLL)
    left = await p.evaluate("document.querySelectorAll('.modal').length")
    return (asked, during, left) == (1, 1, 0), f"{asked} {during} {left}"


@check("the sessions page counts what is still to resume, not what goes on again", st=state(3, [ready(0), ready(1, state="resumed")]))
async def still_to_resume(p):
    await p.evaluate("go('sessions')")
    sub = "document.querySelector('.head .sub').textContent"
    one = await p.evaluate(sub)
    await p.evaluate("STATE.resume[0].state = 'resumed'")
    await p.wait_for_timeout(POLL)
    none = await p.evaluate(sub)
    return "1 to resume" in one and "to resume" not in none, f"{one!r} then {none!r}"


@check("a try that is not for this minute says when it comes, and a session an outage cut shows its own message",
       st=state(3, [ready(0, state="pending", ready_at_ms=uc.NOW + 40 * 60000), ready(1, usual="An API error cut you off.")]))
async def cut_session(p):
    await p.evaluate("go('sessions')")
    chip = "document.querySelector('.tile .state').textContent"
    later, message = await p.evaluate(f"[{chip}, document.querySelector('.composer input').value]")
    await p.evaluate("STATE.resume[0].ready_at_ms = Date.now() + 9000")
    await p.wait_for_timeout(POLL)
    soon = await p.evaluate(chip)
    return ":" in later and soon == "a few seconds" and message == "An API error cut you off.", f"{later!r} then {soon!r}, {message!r}"


@check("the cross closes a small form at once; Escape does not lose what was typed in it")
async def cross_closes(p):
    await p.evaluate("openRename(S.accounts[0])")
    await p.keyboard.type("Work")
    await p.keyboard.press("Escape")
    stays = await p.evaluate("modals.length")
    await p.click(".modal .m-head .icon-btn")
    return stays == 1 and await p.evaluate("modals.length") == 0, f"after Escape {stays}, after the cross {await p.evaluate('modals.length')}"


@check("in a small window too, the window's buttons are clear of a wide dialog, and a line is clear of its buttons")
async def small_window(p):
    seen = []
    for w, h in ((720, 480), (900, 700), (980, 700)):
        await p.set_viewport_size({"width": w, "height": h})
        await p.evaluate("openSettings('switch')")
        await p.wait_for_timeout(300)
        await p.evaluate("complain('no claude.ai session is saved for it', 'studio')")
        await p.wait_for_timeout(300)
        hit = await p.evaluate("""() => { const at = (e) => { const r = e.getBoundingClientRect(); return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); };
          return [[...document.querySelectorAll('.scrim-bar .wc button')].every((b) => b.contains(at(b))), [...document.querySelectorAll('.m-foot .btn')].every((b) => { const r = b.getBoundingClientRect(), t = document.querySelector('.toast').getBoundingClientRect(); return r.left >= t.right || r.top >= t.bottom || r.bottom <= t.top; })]; }""")
        seen.append((w, h, *hit))
        await p.evaluate("modals.at(-1).close(); document.querySelectorAll('.toast').forEach((t) => t.remove())")
    return all(a and b for _, _, a, b in seen), str(seen)


@check("the dialog that removes an account opens on « Cancel »")
async def removal_is_asked(p):
    await p.evaluate("confirmRemove(S.accounts[1])")
    await p.wait_for_timeout(80)
    t = await p.evaluate("document.activeElement.innerText")
    return t == "Cancel", t


@check("a number only looked at changes nothing in the settings")
async def looked_at(p):
    await p.evaluate("openSettings('delays')")
    await p.click(".step-val input >> nth=0")
    await p.click(".step-val input >> nth=1")
    foot = await p.evaluate("document.querySelector('.m-foot').innerText")
    return "Unsaved" not in foot, foot.replace("\n", " | ")


@check("the settings keep what is typed and chosen while the state moves, and save only what was changed")
async def settings_follow(p):
    await p.evaluate("openSettings('browser')")
    await p.click(".pane .select-btn >> nth=0")
    await p.evaluate("STATE.web.version = '1.0.1'; refresh()")
    await p.click(".opt:has-text('Flatpak')")
    await p.evaluate("STATE.web.version = '1.0.2'; STATE.settings.auto_switch = false; refresh()")
    await p.wait_for_timeout(100)
    shown = await p.evaluate("document.querySelector('.pane .select-btn').innerText")
    await p.click(".stab:has-text('Timing')")
    await p.click(".step-val input >> nth=0")
    await p.keyboard.press("Control+a")
    await p.keyboard.type("4")
    await p.evaluate("STATE.web.version = '1.0.3'; refresh()")
    await p.keyboard.type("5")
    await p.click(".modal .btn.ink")
    await p.wait_for_timeout(100)
    sent = await p.evaluate("LOG.find((c) => c[0] === 'settings.set')[1].settings")
    return "Flatpak" in shown and sent == {"browser": "chromium-flatpak", "collect_seconds": 45}, f"{shown!r}, {sent}"


@check("an account moved up twice in the settings is two places higher")
async def moved_twice(p):
    await p.evaluate("openSettings('accounts')")
    up = ".acct-item[data-k=lab] [aria-label='Move up']"
    await p.click(up)
    await p.click(up)
    order = await p.evaluate("[...document.querySelectorAll('.pane .acct-item')].map((r) => r.dataset.k)")
    return order == ["lab", "alex", "studio"], str(order)


@check("with the keyboard too: the button that moved it keeps the focus")
async def moved_with_the_keyboard(p):
    await p.evaluate("openSettings('accounts')")
    await p.focus(".acct-item[data-k=alex] [aria-label='Move down']")
    await p.keyboard.press("Enter")
    focus = await p.evaluate("document.activeElement.closest('.acct-item')?.dataset.k")
    await p.keyboard.press("Enter")
    order = await p.evaluate("[...document.querySelectorAll('.pane .acct-item')].map((r) => r.dataset.k)")
    return order == ["studio", "lab", "alex"] and focus == "alex", f"{order}, focus on {focus}"


@check("a sign-in says that its page is open, and shows the way with a code only when asked")
async def sign_in_dialog(p):
    await p.evaluate(f"{RUNNING} startLogin(S.accounts[2])")
    await p.wait_for_timeout(300)
    text, field = await p.evaluate("[document.querySelector('.modal').innerText, !!document.querySelector('.modal input')]")
    await p.click(".more-btn")
    await p.fill(".modal input", "a-code#part")
    await p.evaluate("STATE.sessions[1].status = 'busy'; refresh()")
    await p.wait_for_timeout(100)
    await p.click(".composer .btn")
    sent = await p.evaluate("(LOG.find((c) => c[0] === 'login.code') || [])[1]")
    return "has just opened" in text and not field and sent == {"code": "a-code#part"}, f"{text!r}, field at first {field}, sent {sent}"


@check("what Claude Code says of a sign-in it refuses is told")
async def login_said(p):
    await p.evaluate("startLogin(S.accounts[1]); STATE.login = { account: 'studio', status: 'error', url: null, opened: true, said: 'Your organization asks for another sign-in.', message: 'the sign-in did not finish', lines: [] }")
    await p.wait_for_timeout(2 * POLL)
    text = await p.evaluate("document.querySelector('.modal').innerText")
    return "Claude Code says: Your organization asks for another sign-in." in text and "not finished in the browser" in text, text


@check("a sign-in cut by a restart of the service says so, and can be started over")
async def sign_in_cut(p):
    await p.evaluate(f"{RUNNING} startLogin(S.accounts[2])")
    await p.wait_for_timeout(300)
    await p.evaluate("STATE.login = { account: null, status: '', url: null, lines: [], message: null }; refresh()")
    await p.wait_for_timeout(2 * POLL)
    text, spins = await p.evaluate("[document.querySelector('.modal').innerText, !!document.querySelector('.modal .spinner')]")
    return "Start it over" in text and "Try again" in text and not spins, text.replace("\n", " | ")


@check("a Claude in Chrome move that failed stays on screen once the service has forgotten it")
async def failed_move_stays(p):
    flow = {"id": 9, "to": "lab", "started_ms": uc.NOW, "stage": "working", "mode": "auto", "by_user": True}
    await p.evaluate("(f) => { STATE.web.cic_flow = f; return refresh(); }", flow)
    await p.evaluate("Object.assign(STATE.web.cic_flow, { stage: 'failed', error: 'timeout' }); refresh()")
    await p.wait_for_timeout(100)
    await p.evaluate("STATE.web.cic_flow = null; refresh()")
    await p.wait_for_timeout(200)
    text = await p.evaluate("(document.querySelector('.modal') || {}).innerText || ''")
    return "took too long" in text, text.replace("\n", " | ") or "no dialog"


@check("a move of Claude in Chrome that nobody needs, or that signed it out for nothing, says what it costs and starts on a click only")
async def unused_move(p):
    await p.evaluate("openSettings('browser')")
    for hold, why in (("tried", "It is no longer tried by itself"), ("unused", "no session has used it for a day")):
        await p.evaluate("Object.assign(STATE.web, { cic_pending: { to: 'lab', next_ms: Date.now() }, cic_hold: '%s' }); refresh()" % hold)
        await p.wait_for_timeout(2 * POLL + 300)
        text = await p.evaluate("document.body.innerText")
        if not (why in text and "Move it now" in text and "This removes the shortcuts" in text):
            return False, hold + ": " + text.replace("\n", " | ")[-600:]
    before = await p.evaluate("LOG.filter((c) => c.m === 'web.cic_begin' || c[0] === 'web.cic_begin').length")
    await p.click("text=Move it now")
    await p.wait_for_timeout(300)
    asked = await p.evaluate("JSON.stringify(LOG).includes('web.cic_begin')")
    return before == 0 and asked, f"asked {before} times before, then {asked}"


@check("claude.ai's check that a person is there: the browser's settings say it once, and its button opens the page again")
async def check_waits(p):
    said = lambda: p.evaluate("document.querySelector('.modal').innerText.split('wants to see that it is you').length - 1")
    # While the page waits for them, in a move nobody asked for: no dialog says it.
    flow = {"id": 9, "to": "lab", "started_ms": uc.NOW, "stage": "check", "mode": "auto", "by_user": False}
    await p.evaluate("(f) => { Object.assign(STATE.web, { a11y: 'ready', cic_flow: f, cic_hold: null }); return refresh(); }", flow)
    await p.evaluate("openSettings('browser')")
    await p.wait_for_timeout(2 * POLL + 300)
    first = [await said(), await p.locator("text=Open the page").count()]
    # Nobody answered.
    await p.evaluate("Object.assign(STATE.web, { cic_flow: null, cic_pending: { to: 'lab', next_ms: null, error: 'x' }, cic_hold: 'check' }); refresh()")
    await p.wait_for_timeout(2 * POLL + 300)
    text = await p.evaluate("document.querySelector('.modal').innerText")
    then = [await said(), await p.locator("text=Open the page").count()]
    # The same where Claude in Chrome follows nobody: they asked for that account.
    await p.evaluate("STATE.settings.cic_follow = false; refresh()")
    await p.wait_for_timeout(2 * POLL + 300)
    alone = [await said(), await p.locator("text=Open the page").count()]
    before = await p.evaluate("JSON.stringify(LOG).includes('web.cic_begin')")
    await p.click("text=Open the page")
    await p.wait_for_timeout(300)
    asked = await p.evaluate("JSON.stringify(LOG).includes('web.cic_begin')")
    return first == then == alone == [1, 1] and not before and asked, f"said {first}, {then}, {alone}, asked {before} then {asked}: " + text.replace("\n", " | ")[-500:]


@check("a move that waits for them on claude.ai's page says so, for as long as it does")
async def move_checks(p):
    flow = {"id": 9, "to": "lab", "started_ms": uc.NOW, "stage": "working", "mode": "auto", "by_user": True}
    await p.evaluate("(f) => { STATE.web.cic_flow = f; return refresh(); }", flow)
    await p.wait_for_timeout(100)
    await p.evaluate("STATE.web.cic_flow.stage = 'check'; refresh()")
    await p.wait_for_timeout(2 * POLL + 3000)
    text = await p.evaluate("(document.querySelector('.modal') || {}).innerText || ''")
    return "answer it in Chrome, or press “Authorize” there" in text and "may open and close" not in text, text.replace("\n", " | ") or "no dialog"


@check("an account they were asked to sign in to has its button in the browser's settings, whatever is saved for it")
async def asked_to_sign_in(p):
    await p.evaluate("Object.assign(STATE.web, { account: S.accounts[1].name, asked: [S.accounts[1].name, S.accounts[2].name] }); refresh()")
    await p.evaluate("openSettings('browser')")
    await p.wait_for_timeout(2 * POLL + 300)
    rows = await p.evaluate("[...document.querySelectorAll('.web-item')].map((r) => [r.dataset.k, r.querySelector('button').innerText.trim(), r.querySelector('button').disabled])")
    asked = [r for r in rows if r[0] in await p.evaluate("STATE.web.asked")]
    good = len(asked) == 2 and all(r[1] == "Sign in in the browser" and not r[2] for r in asked)
    return good and any(r[1] == "Switch claude.ai here" for r in rows), str(rows)


@check("a move asked for that cannot run yet says what it waits for")
async def move_waits(p):
    await p.evaluate("RESULT['web.cic_begin'] = { mode: 'waits', why: 'not_installed' }; startCic(S.accounts[2])")
    await p.wait_for_timeout(300)
    text = await p.evaluate("(document.querySelector('.toast') || {}).innerText || ''")
    return "is not installed in Chrome" in text, text or "nothing is said"


@check("claude.ai asked for on another account while it does not answer: said at once, not after 45 s")
async def web_waits(p):
    await p.evaluate("switchWeb(S.accounts[2]); setTimeout(() => { Object.assign(STATE.web, { web_pending: { to: S.accounts[2].name }, web_hold: 'offline' }); }, 300)")
    text = ""
    # A busy computer takes its time, but not 45 s.
    for _ in range(100):
        text = await p.evaluate("(document.querySelector('.toast') || {}).innerText || ''") or text
        if "once it answers" in text:
            break
        await p.wait_for_timeout(200)
    return "once it answers" in text, text or "nothing is said"


@check("the browser's settings say what claude.ai and Claude in Chrome wait for, and why claude.ai goes along")
async def browser_waits(p):
    await p.evaluate("""Object.assign(STATE.web, { web_pending: { to: 'lab' }, web_hold: 'in_use', cic_pending: { to: 'lab', next_ms: Date.now() + 60000, error: 'timeout' },
      cic_hold: 'later', cic_follows_site: true }); STATE.settings.web_follow = false; refresh()""")
    await p.evaluate("openSettings('browser')")
    await p.wait_for_timeout(300)
    text = await p.evaluate("document.body.innerText")
    good = all(x in text for x in ("once you leave its pages", "claude.ai switches with it", "Next try, by itself"))
    await p.evaluate("Object.assign(STATE.web, { web_hold: null, web_pending: null, cic_hold: null, cic_pending: null }); refresh()")
    await p.wait_for_timeout(2 * POLL)
    left = await p.evaluate("document.body.innerText")
    return good and "Next try" not in left and "leave its pages" not in left, text.replace("\n", " | ")[-900:]


@check("with Developer mode off, the settings ask for that and do not say that the browser is closed", st=state(3, variant="a11y_developer"))
async def developer_mode_off(p):
    await p.evaluate("""Object.assign(STATE.web, { web_pending: { to: 'lab' }, web_hold: 'browser', cic_pending: { to: 'lab' }, cic_hold: 'browser' });
      STATE.settings.web_follow = true; refresh()""")
    await p.evaluate("openSettings('browser')")
    await p.wait_for_timeout(300)
    asked = await p.evaluate("document.querySelector('.modal').innerText")
    # On again: what is owed waits for the browser, if it does.
    await p.evaluate("STATE.web.developer_off = false; refresh()")
    await p.wait_for_timeout(2 * POLL)
    then = await p.evaluate("document.querySelector('.modal').innerText")
    closed = "when the browser is open"
    return "Developer mode" in asked and closed not in asked and then.count(closed) == 2, asked.replace("\n", " | ")[-700:]


@check("a guided move ticks its first step once claude.ai is on the account, and names buttons that exist")
async def guided_move(p):
    flow = {"id": 9, "to": "lab", "started_ms": uc.NOW, "stage": "waiting", "mode": "manual", "by_user": True}
    await p.evaluate("(f) => { STATE.language = 'fr'; STATE.settings.language = 'fr'; STATE.web.cic_flow = f; return refresh(); }", flow)
    await p.wait_for_timeout(100)
    before, text = await p.evaluate("[!!document.querySelector('.modal .sn.done'), document.querySelector('.modal').innerText]")
    await p.evaluate("STATE.web.account = 'lab'; refresh()")
    await p.wait_for_timeout(100)
    after = await p.evaluate("!!document.querySelector('.modal .sn.done')")
    return not before and after and "Se déconnecter" in text and "Autoriser" in text, f"ticked before {before}, after {after}: {text!r}"


# ---------- the service away ----------
@check("a service that stays away is said, with a button that starts it and says why it does not start")
async def service_away(p):
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'")
    await p.wait_for_timeout(2 * POLL)
    banner = "document.getElementById('banner').innerText"
    first = await p.evaluate(banner)
    await p.evaluate("away.since -= 60000; FAIL.start_service = 'it is not installed here'")
    await p.wait_for_timeout(POLL + 300)
    # Its program starts it by itself, as long as nobody turned it off: the page only when asked.
    asked = "LOG.filter((c) => c[0] === 'start_service').length"
    before, down = await p.evaluate(f"[{asked}, {banner}]")
    await p.click("#banner .btn")
    await p.wait_for_timeout(300)
    calls, text = await p.evaluate(f"[{asked}, {banner}]")
    return "restarting" in first and before == 0 and "is not running" in down and calls == 1 and "install command" in text and "Start it again" in text, f"{first!r}, {down!r}, asked {before} then {calls}: {text!r}"


@check("without the service the page can still be read to its end, and not used", st=state(5))
async def away_scrolls(p):
    await p.set_viewport_size({"width": 720, "height": 480})
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'; away = { since: Date.now() - 60000, phase: 'down', why: null }")
    await p.wait_for_timeout(POLL)
    await p.mouse.move(360, 300)
    await p.mouse.wheel(0, 600)
    await p.wait_for_timeout(400)
    top = await p.evaluate("document.getElementById('page').scrollTop")
    await p.mouse.click(360, 300)
    return top > 100 and await p.evaluate("modals.length") == 0 and not await p.evaluate("!!openPop"), f"scrolled to {top}, {await p.evaluate('modals.length')} dialog"


@check("a service that takes the question and says nothing is told, with its last numbers", waits=True)
async def mute_service(p):
    # Ten seconds of silence are half a second here.
    await p.evaluate("""() => { const slow = setTimeout; window.setTimeout = (f, ms, ...a) => slow(f, ms >= 10000 ? ms / 20 : ms, ...a); DELAY.state = 1e9; refresh(); }""")
    await p.wait_for_timeout(1000)
    first = await p.evaluate("!!away")
    await p.evaluate("away && (away.since -= 60000)")
    await p.wait_for_timeout(3000)
    text, button, cards = await p.evaluate("[document.getElementById('banner').innerText, !!document.querySelector('#banner .btn'), document.querySelectorAll('.card').length]")
    # It runs: there is nothing to start.
    return first and "does not answer" in text and not button and cards == 3, f"away {first}, banner {text!r}, button {button}, {cards} cards"


@check("without a service from the start, the window says so and throws nothing", before="FAIL.state = 'the Claude Bascule service is not running';", silent=True)
async def no_service(p):
    await p.wait_for_timeout(1000)
    text = await p.evaluate("document.body.innerText")
    await p.evaluate("away.since -= 60000")
    await p.wait_for_timeout(POLL)
    down = await p.evaluate("document.body.innerText")
    await p.evaluate("delete FAIL.state")
    await p.wait_for_timeout(POLL + 300)
    return "Connecting" in text and "is not running" in down and "Start it again" in down and await p.evaluate("document.querySelectorAll('.card').length") == 3, f"{text!r}, then {down!r}"


# ---------- what it says ----------
@check("an update that the service refuses says why, and one it tries again by itself asks nothing")
async def update_refused(p):
    await p.evaluate("FAIL['apply_update'] = 'GitHub unreachable: https://api.github.com/x: Dns Failed'; showUpdate()")
    await p.click(".modal .btn.ink")
    await p.wait_for_timeout(300)
    text = await p.evaluate("document.querySelector('.modal').innerText")
    await p.evaluate("modals.at(-1).close(); STATE.update.installing = '1.1.0'; refresh()")
    await p.wait_for_timeout(200)
    await p.evaluate("STATE.update.installing = null; refresh()")
    await p.wait_for_timeout(200)
    dialogs, toast = await p.evaluate("[modals.length, [...document.querySelectorAll('.toast')].map((t) => t.innerText).join(' | ')]")
    return "GitHub cannot be reached" in text and "Try again" in text and dialogs == 0 and "tries again by itself" in toast, f"{text!r}; then {dialogs} dialog, {toast!r}"


@check("the settings say which update did not install, why, and when it is tried again")
async def update_failed_in_about(p):
    await p.evaluate("STATE.update = { ...STATE.update, available: false, failed: { from: '1.0.0', to: '1.1.0', at_ms: Date.now(), auto: true, failed: 'GitHub unreachable: timed out', again_ms: Date.now() + 300000 } }; openSettings('about')")
    await p.wait_for_timeout(POLL)
    text = await p.evaluate("document.querySelector('.about').innerText")
    return all(w in text for w in ("Version 1.1.0 did not install.", "GitHub cannot be reached", "Next try, by itself:")), text


@check("the settings say that a version was put back, and that a build from source does not update itself")
async def update_put_back(p):
    await p.evaluate("STATE.update = { ...STATE.update, available: false, failed: { from: '1.0.0', to: '1.1.0', at_ms: Date.now(), auto: true, back: true, failed: 'it did not answer' } }; openSettings('about')")
    await p.wait_for_timeout(POLL)
    back = await p.evaluate("document.querySelector('.about').innerText")
    await p.evaluate("STATE.update = { ...STATE.update, available: true, latest: '1.1.0', failed: null, source: true }")
    await p.wait_for_timeout(POLL)
    source, buttons, pill = await p.evaluate("[document.querySelector('.about').innerText, document.querySelectorAll('.about .btn').length, !document.getElementById('upd').hidden]")
    return "version 1.0.0 is back" in back and "Built from source" in source and not buttons and not pill, f"{back!r}; {source!r}, {buttons} button, pill {pill}"


@check("an open dialog is a use of the window, without a key or a click")
async def dialog_is_a_use(p):
    said = "LOG.filter((c) => c[0] === 'window.used').length"
    await p.evaluate("usedAt = 0; inDialog()")
    without = await p.evaluate(said)
    await p.evaluate("openAddAccount(); inDialog()")
    return without == 0 and await p.evaluate(said) == 1, f"said {without} time(s) without a dialog, {await p.evaluate(said)} with one"


@check("a window older than its service starts again once nobody uses it, once for each version")
async def older_window(p):
    await p.click("#tabs .tab >> nth=1")
    await p.evaluate("STATE.version = '1.1.0'")
    await p.wait_for_timeout(POLL)
    used = await p.evaluate("[LOG.filter((c) => c[0] === 'restart').length, LOG.filter((c) => c[0] === 'window.used').length]")
    await p.evaluate("usedAt = 0")
    await p.wait_for_timeout(3 * POLL)
    after = await p.evaluate("LOG.filter((c) => c[0] === 'restart').length")
    return used == [0, 1] and after == 1, f"in use: restarts and « used » {used}; later: {after} restart(s)"


@check("a service that has been at the same thing for minutes says from when the page is", waits=True)
async def busy_service(p):
    await p.evaluate("STATE.busy_ms = 200000; STATE.at = Date.now() - 200000")
    await p.wait_for_timeout(POLL)
    banner = await p.evaluate("document.getElementById('banner').innerText")
    await p.evaluate("STATE.busy_ms = 20; STATE.at = Date.now()")
    await p.wait_for_timeout(POLL)
    return "is busy" in banner and await p.evaluate("document.getElementById('banner').hidden"), banner


@check("the Log says which session failed, why, and what came before the service's last events")
async def log_says(p):
    ev = lambda at, kind, **d: {"at": uc.NOW - at, "kind": kind, "data": d}
    file = [ev(1000, "resume.failed", session="gone-1", title="Fix the flaky tests", cwd="~/code/x", error="timeout"), ev(5000, "error", where="settings", error="parse x"),
            ev(9000, "anticipate.no_room", over="seven_day 96%") | {"count": 40}, ev(40 * uc.HOUR, "switch.failed", to="lab", error="verification failed: the main slot holds another token")]
    await p.evaluate("(e) => { RESULT.journal = { events: e, more: true }; page = 'journal'; return refresh(); }", file)
    await p.wait_for_timeout(200)
    text = await p.evaluate("document.getElementById('page').innerText")
    want = ["Fix the flaky tests", "took too long", "settings file cannot be read", "× 40", "changed its sign-in at the same moment", "Older"]
    return all(w in text for w in want), f"missing {[w for w in want if w not in text]} in {text!r}"


@check("no language shows a limit by its code, nor empty brackets when it is not known which")
async def limits_in_words(p):
    said = await p.evaluate("""() => Object.keys(I18N).flatMap((l) => { lang = l; return ['five_hour', 'seven_day', 'seven_day_overage_included', 'limit:some_kind', 'unknown', null].flatMap((w) => [
      { kind: 'switch', data: { from: 'alex', to: 'studio', reason: w ? `limit (proxy): ${w}` : 'limit' } }, { kind: 'switch', data: { from: 'alex', to: 'studio', reason: `anticipate: ${w && w !== 'unknown' ? w : 'five_hour'} 95%` } },
      { kind: 'session.limit', data: { title: 'Work', lastTurn: { limit_kind: w } } }, { kind: 'limit.reported', data: { source: 'proxy', account: 'alex', claim: w } }].map((e) => l + ': ' + evText(e))); })""")
    bad = [t for t in said if "_" in t or "unknown" in t.lower() or "()" in t or "limit:some" in t]
    return len(said) == 6 * 6 * 4 and not bad, f"{len(said)} texts, {bad[:5]}"


@check("hours of another day come with their day", st=state(resume=[ready(0, blocked_at_ms=uc.NOW - 3 * uc.DAY)]))
async def days_are_said(p):
    await p.evaluate("page = 'sessions'; refresh()")
    await p.wait_for_timeout(100)
    text = await p.evaluate("document.querySelector('.tile .s').innerText")
    day = await p.evaluate("(t) => new Date(t).toLocaleDateString('en', { weekday: 'short' })", uc.NOW - 3 * uc.DAY)
    return day in text, text


@check("an extension that is off in an open browser is something to repair", st=state(3, variant="closed"))
async def silent_browser(p):
    lamp = "[...document.querySelector('#web .lamp').classList].join(' ')"
    closed = [await p.evaluate(lamp), await p.evaluate("document.getElementById('web').dataset.tip")]
    await p.evaluate("STATE.web.silent = true")
    await p.wait_for_timeout(POLL)
    silent = [await p.evaluate(lamp), await p.evaluate("document.getElementById('web').dataset.tip")]
    await p.click("#web")
    await p.wait_for_timeout(300)
    guide = await p.evaluate("document.querySelector('.modal h3').textContent")
    ok = closed[0] == "lamp idle" and "or its extension is off" in closed[1] and silent[0] == "lamp warn" and "does not answer" in silent[1] and guide == "Connect the browser"
    return ok, f"closed {closed}, silent {silent}, then {guide!r}"


@check("a browser that is closed is not one to connect", st=state(3, variant="closed"))
async def closed_browser(p):
    text, tip, lamp = await p.evaluate("[document.getElementById('web').innerText, document.getElementById('web').dataset.tip, document.querySelector('#web .lamp').className]")
    await p.click("#web")
    pane = await p.evaluate("document.querySelector('.pane').innerText")
    return text == "browser" and "is closed, or its extension is off" in tip and "idle" in lamp and "is closed, or its extension is off" in pane and "Install it again" in pane and "Not installed" not in pane, f"{text} / {tip} / {lamp} / {pane[:80]!r}"


@check("without a browser that could have the extension, the guide and the settings say which ones would do", st=state(3, variant="offline"), browsers=[])
async def no_browser(p):
    lamp = await p.evaluate("document.querySelector('#web .lamp').className")
    await p.click("#web")
    await p.wait_for_timeout(100)
    text = await p.evaluate("document.querySelector('.modal').innerText")
    ok = "idle" in lamp and "Vivaldi" in text and "chrome://" not in text and "Waiting" not in text
    # Windows says that its accessibility is ready, whatever is installed.
    settings = "modals.at(-1).close(); openSettings('browser')"
    await p.evaluate("STATE.web.a11y = 'ready'")
    await p.wait_for_timeout(POLL)
    await p.evaluate(settings)
    pane = await p.evaluate("document.querySelector('.modal').innerText")
    ok = ok and "Vivaldi" in pane and not any(t in pane for t in ("Ready: ", "Connect the browser", "Not signed in"))
    # One was installed since: seen when the settings open.
    await p.evaluate("BROWSERS_.push({ id: 'chrome', name: 'Google Chrome', page: 'chrome://extensions', extension_dir: null }); " + settings)
    await p.wait_for_timeout(100)
    then = await p.evaluate("document.querySelector('.modal').innerText")
    ok = ok and "Connect the browser" in then and "Vivaldi" not in then and "Ready: " not in then
    return ok, f"{lamp} / {text!r} / {pane!r} / {then!r}"


@check("an action says how it ended: done, done in part, or not", st=state(3, resume=[ready(0), ready(1)]))
async def result_lines(p):
    said = "[...document.querySelectorAll('.toast')].map((t) => (t.classList.contains('bad') ? '! ' : '') + t.innerText.trim())"
    out = []

    async def after(js):
        await p.evaluate("document.querySelectorAll('.toast').forEach((t) => t.remove()); " + js)
        await p.wait_for_timeout(700)
        out.append(" ".join(await p.evaluate(said)))
    await after("switchTo(S.accounts[1])")
    await after("RESULT.reread = { ok: true, failed: [], held: [] }; reread()")
    await after("RESULT.reread = { ok: true, failed: [{ account: 'studio', error: 'refresh: Claude Code did not refresh the token' }], held: [] }; reread()")
    await after("RESULT.reread = { ok: false, failed: ['alex', 'studio'] }; STATE.accounts[0].usage_error = STATE.accounts[1].usage_error = 'usage: request failed'; S.accounts[0].usage_error = S.accounts[1].usage_error = 'usage: request failed'; reread()")
    await after("RESULT['resume.send'] = { sent: ['s0'], unknown: ['s1'] }; sendResume(S.resume, 'send')")
    await after("FAIL['settings.set'] = 'write /x/config.toml: No space left on device (os error 28)'; setting({ notify: false }, tr('saved'))")
    want = ["Switched to Studio", "Quotas re-read", "! Not read: Studio", "! Not read: alex@example.com, Studio", "! No longer waiting to be resumed", "! The disk is full"]
    return all(o.startswith(w) for o, w in zip(out, want)) and "never" not in out[2], str(out)


@check("a typed message stays when it could not be sent", st=state(resume=[ready(0)]))
async def failed_send_keeps_the_text(p):
    await p.evaluate("FAIL['resume.send'] = 'the Claude Bascule service is not running'")
    await p.fill(".composer input", "Go on with step 3")
    await p.click(".composer .btn")
    await p.wait_for_timeout(600)
    text, line = await p.evaluate("[document.querySelector('.composer input').value, (document.querySelector('.toast.bad') || {}).innerText || '']")
    await p.evaluate("delete FAIL['resume.send']")
    await p.click(".composer .btn")
    await p.wait_for_timeout(400)
    sent = await p.evaluate("LOG.filter((c) => c[0] === 'resume.send').map((c) => c[1].texts.s0)")
    return text == "Go on with step 3" and "not running" in line and sent == [text] * 2, f"{text!r}, line {line!r}, sent {sent}"


@check("a switch of claude.ai is done once the browser says so")
async def web_switch_waits(p):
    await p.evaluate("switchWeb(S.accounts[1])")
    await p.wait_for_timeout(1200)
    line = "[...document.querySelectorAll('.toast')].map((t) => (t.querySelector('.spinner') ? '… ' : '') + t.innerText.trim()).join(' | ')"
    during = await p.evaluate(line)
    await p.evaluate("STATE.web.account = 'studio'")
    await p.wait_for_timeout(POLL)
    after = await p.evaluate(line)
    await p.evaluate("document.querySelectorAll('.toast').forEach((t) => t.remove()); switchWeb(S.accounts[0])")
    await p.wait_for_timeout(200)
    await p.evaluate("STATE.events.push({ at: Date.now(), kind: 'web.switch_failed', data: { account: 'alex', error: 'claude.ai did not accept the saved session' } })")
    await p.wait_for_timeout(POLL)
    failed = await p.evaluate(line)
    return during == "… Switching the browser…" and after.startswith("Browser switched to Studio") and "must be signed in to claude.ai once" in failed, f"{during!r}, then {after!r}; one that fails: {failed!r}"


@check("a backup names the accounts it holds no Claude Code sign-in of")
async def backup_without(p):
    await p.evaluate("RESULT['accounts.export'] = { path: '/home/user/Downloads/b.json', dir: '/home/user/Downloads', accounts: 3, with_web: 2, without_cli: ['studio'] }; exportAccounts([])")
    await p.wait_for_timeout(500)
    text = await p.evaluate("document.querySelector('.modal').innerText")
    return "3 accounts saved" in text and "Without a Claude Code sign-in" in text and "Studio Nordlicht" in text, text


@check("« Sign in » in an import's report signs in the way the card's button does", st=state(3))
async def import_signs_in(p):
    await p.evaluate("STATE.accounts[0].place = 'signed_out'; RESULT['renew.start'] = { mode: 'auto' }")
    await p.wait_for_timeout(2 * POLL)
    await p.evaluate("showImport({ accounts: [{ name: S.accounts[0].name, status: 'added', cli: 'retired', web: 'none' }] })")
    await p.click(".modal .imp-item .btn.ink")
    await p.wait_for_timeout(200)
    calls = await p.evaluate("LOG.filter((c) => /^(login|renew)/.test(c[0])).map((c) => [c[0], (c[1] || {}).by])")
    return calls == [["renew.start", "import"]], str(calls)


@check("an account whose sign-in is out of reach, or cannot be read just now, is never told to sign in again", st=state(3))
async def out_of_reach(p):
    await p.evaluate("""Object.assign(STATE.accounts[0], { credential_manager: 'person', token: null, usage: null });
      Object.assign(STATE.accounts[1], { usage_error: 'states: the login keychain is locked', usage: null })""")
    await p.wait_for_timeout(POLL)
    said = await p.evaluate("[...document.querySelectorAll('.card')].slice(0, 2).map((e) => e.innerText)")
    await p.evaluate("document.querySelector('.card .more').click()")
    menu = await p.evaluate("[...document.querySelectorAll('.menu-item')].map((e) => e.innerText)")
    want = "Out of reach" in said[0] and "CLAUDE_CODE_FORCE_WINDOWS_CREDMAN" in said[0] and "can't be read right now" in said[1]
    return want and menu and not any("Sign in" in t for t in said + menu), str(said + menu)


@check("each failure of a quota read has its own words on the card", st=state(5))
async def quota_errors(p):
    await p.evaluate("""['refresh: Claude Code did not refresh the token', 'usage: HTTP 429, retry after 600s', 'usage: refused (HTTP 401)', 'usage: request failed', 'run claude mcp list: No such file or directory']
      .forEach((e, i) => { STATE.accounts[i].usage_error = e; STATE.accounts[i].no_plan = null; STATE.accounts[i].place = i ? 'resting' : 'active'; })""")
    await p.wait_for_timeout(POLL)
    said = await p.evaluate("[...document.querySelectorAll('.card .err')].map((e) => e.innerText)")
    want = ["did not renew", "refusing quota reads", "sign in again", "network", "Claude Code was not found"]
    return len(said) == 5 and all(any(w in t for t in said) for w in want), str(said)


@check("a plan Claude Code cannot use: the card says why, whatever its quotas' reads say, and offers no reset there; the banner when nobody takes over")
async def no_plan(p):
    said = []
    for why in ("late", "over", "refused"):
        await p.evaluate("""(why) => { Object.assign(STATE.accounts[0], { no_plan: why, place: 'active', usage_error: 'usage: no plan (HTTP 403)' });
          STATE.nowhere = { windows: '', partly: false, back: null, choose: false }; STATE.sign_in = null; }""", why)
        await p.wait_for_timeout(POLL)
        said.append(await p.evaluate("document.querySelector('.card .err').innerText"))
    banner = await p.evaluate("document.getElementById('banner').innerText")
    use = await p.evaluate("document.querySelector('.card').innerText.includes(tr('reset_use'))")
    # In doubt, and still in use: its quotas could not be read, no more.
    await p.evaluate("STATE.accounts[0].no_plan = null")
    await p.wait_for_timeout(POLL)
    said.append(await p.evaluate("document.querySelector('.card .err').innerText"))
    want = ["payment is late", "has ended", "refuses this account", "did not give the quotas"]
    return all(w in t for w, t in zip(want, said)) and "no other account takes over" in banner and not use, f"{said}, {banner!r}, {use}"


@check("a refusal that can pass asks for no sign-in, a company that accepts others only is named, and the banner says when Claude Code uses no account")
async def not_used(p):
    await p.evaluate("""Object.assign(STATE.accounts[0], { usage_error: 'usage: refused (HTTP 401)', refused: false });
      Object.assign(STATE.accounts[1], { barred: true }); STATE.claude_auth = { method: 'api_key_helper' };""")
    await p.wait_for_timeout(POLL)
    said = await p.evaluate("[...document.querySelectorAll('.card .err')].map((e) => e.innerText)")
    banner = await p.evaluate("document.getElementById('banner').innerText")
    want = ["did not give the quotas", "company"]
    return all(w in t for w, t in zip(want, said)) and "does not use your accounts" in banner, f"{said}, {banner!r}"


@check("the banner says which sessions wait: one model's, those of an account the person has to change, or all as Claude Code is signed out")
async def who_waits(p):
    said = []
    for n in ("windows: 'model:Fable', partly: true, choose: false", "windows: 'seven_day', partly: false, choose: true", "windows: '', partly: false, choose: false"):
        await p.evaluate("STATE.nowhere = { %s, back: ['studio', Date.now() + 86400000] }" % n)
        await p.wait_for_timeout(POLL)
        said.append(await p.evaluate("document.getElementById('banner').innerText"))
    want = ["No account left for Fable", "choose another account", "Claude Code is signed out"]
    return all(w in t for w, t in zip(want, said)), str(said)


@check("a message left blank is the usual one", st=state(resume=[ready(0)]))
async def blank_message(p):
    await p.fill(".composer input", "  ")
    await p.click(".composer .btn")
    await p.wait_for_timeout(400)
    texts = await p.evaluate("LOG.filter((c) => c[0] === 'resume.send')[0][1].texts")
    return texts == {}, str(texts)


@check("nobody left: the banner says it, who comes back first and when; a reset that has passed is not announced")
async def nobody_left(p):
    await p.evaluate("STATE.nowhere = { windows: 'seven_day', partly: false, choose: false, back: ['studio', Date.now() + 86400000] }; STATE.accounts[0].usage.windows[0].resets_at = new Date(Date.now() - 3600000).toISOString()")
    await p.wait_for_timeout(POLL)
    text, foot = await p.evaluate("[document.getElementById('banner').innerText, document.querySelector('.card .mt-foot').innerText]")
    return "No account left" in text and "Studio" in text and not foot, f"{text!r}, under the bar {foot!r}"


@check("every sign-in ended: one banner, with its button; a second one only says what else can be done", st=state(3))
async def one_banner(p):
    seen = []
    for rest in ("signed_out", "resting"):
        await p.evaluate("""(rest) => { STATE.accounts.forEach((a, i) => Object.assign(a, i && rest === 'resting' ? { place: rest } : { place: 'signed_out', ended: 'time_limit', usage: null, usage_error: 'signed out', renew: { asks: true } }));
          STATE.nowhere = { windows: '', partly: false, choose: false, back: null }; STATE.sign_in = { accounts: ['alex'], n: 1, ended: 1, before_ms: null }; }""", rest)
        await p.wait_for_timeout(POLL)
        seen.append(await p.evaluate("['ask', 'banner'].map((id) => document.getElementById(id)).map((b) => (b.hidden ? '' : b.innerText.replace(/\\n/g, ' ')))"))
    card = await p.evaluate("document.querySelector('.card').innerText")
    (ask, other), (_, both) = seen
    return "sign in" in ask.lower() and not other and "switch to another" in both and "not read yet" not in card, f"{seen} {card!r}"


@check("an account out of one model only says which: it goes on with the others", st=state(3))
async def one_model_out(p):
    chips = "[...document.querySelectorAll('.card .badge.warn')].map((b) => b.innerText)"
    await p.evaluate("""() => { const until_ms = Date.now() + 3 * 86400000; STATE.accounts.forEach((a) => { a.exhausted = null; });
      STATE.accounts[0].exhausted = { windows: ['model:Fable'], until_ms }; STATE.accounts[1].exhausted = { windows: ['model:Fable', 'seven_day'], until_ms }; }""")
    await p.wait_for_timeout(POLL)
    seen = await p.evaluate(chips)
    return len(seen) == 2 and seen[0].startswith("Fable · exhausted") and seen[1].startswith("exhausted"), str(seen)


@check("the popup: an account out of one model only says which", popup=popup_view())
async def popup_one_model_out(p):
    await p.evaluate("""() => { const at = Date.now() + 3 * 86400000; Object.assign(VIEW.accounts[0], { exhausted_until: at, exhausted_windows: ['model:Fable'] });
      Object.assign(VIEW.accounts[1], { exhausted_until: at, exhausted_windows: ['five_hour'] }); return refresh(); }""")
    await p.wait_for_timeout(300)
    seen = await p.evaluate("[...document.querySelectorAll('.card')].map((c) => (c.innerText.match(/[^\\n]*exhausted[^\\n]*/) || [''])[0])")
    return "Fable · exhausted" in seen[0] and seen[1].strip().startswith("exhausted"), str(seen)


@check("a switch that failed says why in the person's words, and what the service said in its tooltip")
async def errors_in_words(p):
    raw = "the account signed in to Claude Code (x@example.com) is not in accounts.toml: add it before switching"
    await p.evaluate("(e) => { STATE.settings.language = STATE.language = 'fr'; FAIL.switch = e; return refresh(); }", raw)
    await p.click(RESTING)
    await p.click(".modal .btn.ink")
    await p.wait_for_timeout(200)
    text, tip = await p.evaluate("[document.querySelector('.toast').innerText, document.querySelector('.toast').dataset.tip]")
    return "ajoutez-le d'abord" in text and tip == raw, f"{text!r} / {tip!r}"


# ---------- the popup ----------
@check("the popup: a click made while its numbers change counts, and a switch shows that it runs", popup=popup_view())
async def popup_switch(p):
    await p.hover(".card .btn.go >> nth=0")
    await p.mouse.down()
    await p.evaluate("VIEW.accounts[0].windows[0].percent = 72; refresh(true)")
    await p.wait_for_timeout(100)
    await p.mouse.up()
    await p.wait_for_timeout(100)
    await p.evaluate("DELAY.switch = 1500")
    await p.click(".confirm .btn.ink")
    await p.wait_for_timeout(200)
    spins, off = await p.evaluate("[!!document.querySelector('.card .btn .spinner'), [...document.querySelectorAll('.btn.go')].every((b) => b.disabled)]")
    return spins and off, f"spinner {spins}, buttons wait {off}"


@check("the popup: an error is in the person's words and stays, an hour of another day has its day", popup=popup_view(resume=[ready(0, blocked_at_ms=uc.NOW - 3 * uc.DAY)], language="de"))
async def popup_errors(p):
    await p.evaluate("FAIL.resume = 'the daemon did not answer in 120s'")
    await p.click(".tile .icon-btn >> nth=0")
    await p.wait_for_timeout(7000)
    text, since = await p.evaluate("[(document.querySelector('.toast.bad') || {}).innerText || '', document.querySelector('.tile .s').innerText]")
    day = await p.evaluate("(t) => new Date(t).toLocaleDateString('de', { weekday: 'short' })", uc.NOW - 3 * uc.DAY)
    return "Der Dienst liest gerade" in text and day in since, f"{text!r} / {since!r}"


@check("the popup: the automatic switch stays where it was put, and a question opens in view", popup=popup_view(5))
async def popup_stays(p):
    seen = []
    await p.click("#auto .tg")
    for _ in range(4):
        seen.append(await p.evaluate("document.querySelector('#auto input').checked"))
        await p.wait_for_timeout(700)
    await p.evaluate("VIEW.auto_switch = false")
    await p.wait_for_timeout(2300)
    seen.append(await p.evaluate("document.querySelector('#auto input').checked"))
    await p.set_viewport_size({"width": 380, "height": 420})
    last = p.locator(".card .btn.go").last
    await last.click()
    await p.wait_for_timeout(200)
    r = await p.evaluate("(() => { const q = document.querySelector('.confirm').getBoundingClientRect(), m = document.getElementById('page').getBoundingClientRect(); return [q.top >= m.top - 1, q.bottom <= m.bottom + 1]; })()")
    return seen == [False] * 5 and r == [True, True], f"shown {seen}, question in view {r}"


@check("the popup counts what is still to resume, not what goes on again", popup=popup_view(3, [ready(0), ready(1, state="resumed")]))
async def popup_still_to_resume(p):
    n = "(document.querySelector('.sec .n') || {}).textContent || ''"
    one = await p.evaluate(n)
    await p.evaluate("VIEW.resume[0].state = 'resumed'; refresh()")
    await p.wait_for_timeout(300)
    return one == "1" and await p.evaluate(n) == "", one


@check("the popup: a try that is not for this minute says when it comes", popup=popup_view(3, [ready(0, state="pending", ready_at_ms=uc.NOW + 40 * 60000)]))
async def popup_later(p):
    chip = await p.evaluate("document.querySelector('.tile .state').textContent")
    return ":" in chip, chip


@check("the popup: it stays when no window opened, and says so", popup=popup_view())
async def popup_open(p):
    await p.evaluate("window.CLOSED = 0; window.close = () => { CLOSED++; }; RESULT.open = { ok: true, opened: false }; document.getElementById('open').click()")
    await p.wait_for_timeout(400)
    closed, line = await p.evaluate("[CLOSED, (document.querySelector('.toast.bad') || {}).innerText || '']")
    await p.evaluate("RESULT.open = { ok: true, opened: true }; document.getElementById('open').click()")
    await p.wait_for_timeout(400)
    return closed == 0 and "did not open" in line and "Details" not in line and await p.evaluate("CLOSED") == 1, f"closed {closed}, line {line!r}"


@check("the popup: what it shows of a service that stopped cannot be pressed", popup=popup_view())
async def popup_down(p):
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'; refresh()")
    await p.wait_for_timeout(200)
    text, inert = await p.evaluate("[document.getElementById('banner').innerText, page.children.length > 0 && [...page.children].every((e) => e.inert)]")
    return "is not running" in text and inert, f"{text!r}, inert {inert}"


@check("the popup: on Windows, where only the installer makes the link, it asks for nothing else", popup=popup_view())
async def popup_no_link(p):
    said = []
    for system in ("Windows NT 10.0; Win64; x64", "X11; Linux x86_64"):
        await p.evaluate("(s) => { Object.defineProperty(navigator, 'userAgent', { value: `Mozilla/5.0 (${s})`, configurable: true }); down = 'host'; paintBanner(); }", system)
        said.append(await p.evaluate("document.getElementById('banner').innerText"))
    right = "Install Claude Bascule again" in said[0] and "by itself" not in said[0] and "by itself within a minute" in said[1]
    return right, " / ".join(said)


async def one(browser, name, kw, run):
    """Run a check in a window of its own: whether it holds, and what was seen."""
    ctx = await browser.new_context(viewport={"width": 1080, "height": 700}, locale="en-GB")
    ctx.set_default_timeout(20000)
    page = await ctx.new_page()
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("console", lambda m: m.type == "error" and "Failed to load resource" not in m.text and errors.append(m.text))
    try:
        if kw.get("popup"):
            await page.set_viewport_size({"width": 380, "height": 600})
            await page.add_init_script(POPUP_SHIM % json.dumps(kw["popup"]))
            await page.goto((uc.ROOT / "extension/chrome/popup.html").as_uri())
            await page.wait_for_function("typeof S !== 'undefined' && S && document.querySelector('.card')")
        else:
            st = kw.get("st") or state()
            await page.add_init_script(SHIM % (json.dumps(st), json.dumps(kw.get("browsers", uc.BROWSERS)), json.dumps(kw.get("waits", False))) + kw.get("before", ""))
            await page.goto(uc.INDEX.as_uri())
            if not kw.get("silent"):
                await page.wait_for_function("typeof S !== 'undefined' && S && document.getElementById('page-in')")
        await page.wait_for_timeout(200)
        ok, seen = await run(page)
    except Exception as e:
        ok, seen = False, str(e).split("\n")[0]
    await ctx.close()
    return (False, "the page threw: " + errors[0]) if errors else (ok, seen)


async def main(words):
    from playwright.async_api import async_playwright
    todo = [c for c in CHECKS if not words or any(w in c[0] for w in words)]
    bad = 0
    async with async_playwright() as pw:
        browser = await pw.chromium.launch(args=["--allow-file-access-from-files"])
        # They mostly wait: a few at once.
        turn = asyncio.Semaphore(4)

        async def go(name, says, kw, run):
            async with turn:
                ok, seen = await one(browser, name, kw, run)
                if not ok:  # a machine under load: once more, alone
                    ok, seen = await one(browser, name, kw, run)
            print(f"{'ok  ' if ok else 'FAIL'} {name}: {says}" + ("" if ok else f"\n       seen: {seen}"), flush=True)
            return ok
        bad = (await asyncio.gather(*(go(*c) for c in todo))).count(False)
        await browser.close()
    print(f"{len(todo) - bad} of {len(todo)} hold")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main(sys.argv[1:])))
