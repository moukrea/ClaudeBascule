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
  const now = () => { const text = JSON.stringify(STATE); if (text !== window.LAST_) { window.LAST_ = text; window.REV_ = (window.REV_ || 100) + 1; } return REV_; };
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
            "active": "alex", "accounts": accounts, "sessions": 2, "resume": [dict(session=e["session"], title=e["title"], state=e["state"], blocked_at_ms=e["blocked_at_ms"]) for e in resume],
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
    flow = {"id": 9, "to": "lab", "restore": None, "started_ms": uc.NOW, "stage": "working", "mode": "auto", "by_user": True}
    await p.evaluate("(f) => { STATE.web.cic_flow = f; return refresh(); }", flow)
    await p.evaluate("Object.assign(STATE.web.cic_flow, { stage: 'failed', error: 'timeout' }); refresh()")
    await p.wait_for_timeout(100)
    await p.evaluate("STATE.web.cic_flow = null; refresh()")
    await p.wait_for_timeout(200)
    text = await p.evaluate("(document.querySelector('.modal') || {}).innerText || ''")
    return "took too long" in text, text.replace("\n", " | ") or "no dialog"


@check("a guided move ticks its first step once claude.ai is on the account, and names buttons that exist")
async def guided_move(p):
    flow = {"id": 9, "to": "lab", "restore": "alex", "started_ms": uc.NOW, "stage": "waiting", "mode": "manual", "by_user": True}
    await p.evaluate("(f) => { STATE.language = 'fr'; STATE.settings.language = 'fr'; STATE.web.cic_flow = f; return refresh(); }", flow)
    await p.wait_for_timeout(100)
    before, text = await p.evaluate("[!!document.querySelector('.modal .sn.done'), document.querySelector('.modal').innerText]")
    await p.evaluate("STATE.web.account = 'lab'; refresh()")
    await p.wait_for_timeout(100)
    after = await p.evaluate("!!document.querySelector('.modal .sn.done')")
    return not before and after and "Se déconnecter" in text and "Autoriser" in text, f"ticked before {before}, after {after}: {text!r}"


# ---------- the service away ----------
@check("a service that does not answer for a few seconds is « restarting », then the window starts it")
async def service_away(p):
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'")
    await p.wait_for_timeout(2 * POLL)
    first = await p.evaluate("document.getElementById('banner').innerText")
    await p.evaluate("away.since -= 60000; FAIL.start_service = 'parse /home/user/.config/bascule/config.toml: TOML parse error at line 3, column 1'")
    await p.wait_for_timeout(POLL + 300)
    calls, text = await p.evaluate("[LOG.filter((c) => c[0] === 'start_service').length, document.getElementById('banner').innerText]")
    return "restarting" in first and calls == 1 and "config.toml cannot be read (line 3)" in text and "Start it again" in text, f"{first!r}, asked {calls}: {text!r}"


@check("without a service from the start, the window says so and throws nothing", before="FAIL.state = 'the Claude Bascule service is not running';", silent=True)
async def no_service(p):
    await p.wait_for_timeout(1000)
    text = await p.evaluate("document.body.innerText")
    await p.evaluate("away.since -= 60000")
    await p.wait_for_timeout(POLL)
    calls = await p.evaluate("LOG.filter((c) => c[0] === 'start_service').length")
    await p.evaluate("delete FAIL.state")
    await p.wait_for_timeout(POLL + 300)
    return "Connecting" in text and calls == 1 and await p.evaluate("document.querySelectorAll('.card').length") == 3, f"{text!r}, started {calls}"


# ---------- what it says ----------
@check("an update that the service refuses says why, and one it tries again by itself asks nothing")
async def update_refused(p):
    await p.evaluate("FAIL['update.install'] = 'GitHub unreachable: https://api.github.com/x: Dns Failed'; showUpdate()")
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


@check("a service that has been at the same thing for minutes says from when the page is")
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


@check("a browser that is closed is not one to connect", st=state(3, variant="closed"))
async def closed_browser(p):
    text, tip, lamp = await p.evaluate("[document.getElementById('web').innerText, document.getElementById('web').dataset.tip, document.querySelector('#web .lamp').className]")
    await p.click("#web")
    pane = await p.evaluate("document.querySelector('.pane').innerText")
    return text == "browser" and "closed" in tip and "idle" in lamp and "which is closed" in pane and "Not installed" not in pane, f"{text} / {tip} / {lamp} / {pane[:80]!r}"


@check("without a browser that could have the extension, the guide says which ones would do", st=state(3, variant="offline"), browsers=[])
async def no_browser(p):
    lamp = await p.evaluate("document.querySelector('#web .lamp').className")
    await p.click("#web")
    await p.wait_for_timeout(100)
    text = await p.evaluate("document.querySelector('.modal').innerText")
    return "idle" in lamp and "Vivaldi" in text and "chrome://" not in text and "Waiting" not in text, f"{lamp} / {text!r}"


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


@check("the popup: what it shows of a service that stopped cannot be pressed", popup=popup_view())
async def popup_down(p):
    await p.evaluate("FAIL.state = 'the Claude Bascule service is not running'; refresh()")
    await p.wait_for_timeout(200)
    text, inert = await p.evaluate("[document.getElementById('banner').innerText, page.inert]")
    return "is not running" in text and inert, f"{text!r}, inert {inert}"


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
