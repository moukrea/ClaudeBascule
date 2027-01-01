#!/usr/bin/env python3
"""Check the window's layout for overflow, with made-up accounts (no real data).

Renders app/ui in headless Chromium (Playwright) with a fake service state, at many window
sizes, in the six UI languages, light and dark, with 1 to 8 accounts, on every page and in the
dialogs a user opens (settings and each of its tabs, the switch dialog that says where each
Claude goes, the Claude in Chrome move, resets, sign-in, import, update, an automatic update...). Each case is
measured in the page; a problem is one of:

    hscroll    a container scrolls sideways (the window must never scroll horizontally)
    offscreen  something sticks out of the window's left or right edge
    clipped    something is cut by a box that hides its overflow (without an ellipsis)
    spill      text or an icon sticks out of the box it sits in (a button, a pill, a card)
    overlap    two pieces of content (text, icons, fields) cover each other, or content stays
               under the legal line at the very end of a page
    wrapped    a label that must hold on one line (a tab, a button, a pill, a name) wrapped
    notip      a name cut with an ellipsis has no tooltip to read it whole
    squeezed   a name cut with an ellipsis is left narrower than 56 px (120 px for an account's name)
    invisible  a switch whose track is not drawn
    error      the page threw an error

    python3 tools/ui-check.py                   # the whole matrix; exit status 1 on any problem
    python3 tools/ui-check.py --quick           # 5 accounts, en/de/fr, a few sizes
    python3 tools/ui-check.py --accounts 5 --langs de --sizes 560x460,1920x1000 --views accounts,settings:browser
    python3 tools/ui-check.py --shots DIR       # also a PNG of each case with a problem
    python3 tools/ui-check.py --shots DIR --all # a PNG of every case
    xvfb-run -a python3 tools/ui-check.py --webkit --quick   # the same in WebKitGTK, the Linux window's engine

The window's minimum size is 560 x 460 and its default 1080 x 700 (app/tauri.conf.json).
Chromium needs Playwright for Python: pip install playwright && playwright install chromium.
The real window is a WebView: WebKitGTK on Linux, WebKit on macOS, WebView2 (Chromium) on Windows.
--webkit measures in WebKitGTK instead (PyGObject and webkit2gtk 4.1, as for building the window,
and a display: xvfb-run gives one). The fonts are bundled, so both engines measure alike.
"""
import argparse, asyncio, json, re, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INDEX = ROOT / "app/ui/index.html"
STRINGS = ROOT / "crates/bascule-core/src/daemon/strings.rs"

WIDTHS = [560, 640, 760, 900, 1080, 1280, 1600, 1920]
HEIGHTS = [460, 700, 1000]
LANGS = ["en", "fr", "de", "es", "it", "pt"]
THEMES = ["light", "dark"]
SETTINGS_TABS = ["switch", "thresholds", "delays", "accounts", "browser", "resume", "claude_code", "appearance", "advanced", "about"]

NOW = int(time.time() * 1000)
HOUR, DAY = 3600_000, 86400_000


def iso(ms):
    return time.strftime("%Y-%m-%dT%H:%M:%S+00:00", time.gmtime(ms / 1000))


def win(name, pct, days):
    sev = "critical" if pct >= 95 else "warning" if pct >= 75 else "normal"
    return {"active": True, "name": name, "percent": float(pct), "resets_at": iso(NOW + days * DAY), "severity": sev}


def grants(left, now=False, clears=("seven_day",)):
    # Anthropic lists the week of other programs too, which has no name here.
    return [{"id": "weekly-1", "clears": [*clears, "seven_day_oauth_apps", "seven_day_cowork"], "ends_at": iso(NOW + 20 * DAY), "kind": "weekly", "label": "One full limit reset", "paused": False,
             "resets_left": left, "resets_total": max(1, left), "usable_now": now, "use_requires_limit": not now},
            {"id": "promo-1", "clears": ["five_hour", "seven_day_overage_included"], "ends_at": iso(NOW + 9 * DAY), "kind": "promo", "label": "Model week and 5-hour refill",
             "paused": False, "resets_left": 0, "resets_total": 1, "usable_now": False, "use_requires_limit": True}]


# Eight made-up accounts, the first n are used. Together they show every state a card can be in:
# active, resting, exhausted (at its limit), signed out, a Claude Code sign-in that another account's
# replaced or that must be renewed soon, quota read refused, out of rotation, model windows (Fable, Opus,
# the Opus and Sonnet weeks), resets usable now or none, one offered at the limit, one being used and one
# nobody knows the end of, long names.
ACCOUNTS = [
    dict(name="alex", email="alex@example.com", place="active", tier="default_claude_max_20x",
         windows=[win("seven_day", 71, 3), win("model:Fable", 88, 3)], resets=grants(1)),
    dict(name="studio", email="studio.nordlicht@example.org", alias="Studio Nordlicht, client work", place="resting", tier="default_claude_max_20x",
         windows=[win("seven_day", 34, 5), win("model:Fable", 41, 5), win("model:Opus", 18, 5)], resets=grants(2)),
    dict(name="lab", email="lab@example.net", place="resting", tier="default_claude_max_5x",
         windows=[win("five_hour", 100, 0.1), win("seven_day", 97, 2)], resets=grants(1, now=True, clears=("five_hour", "seven_day")),
         exhausted={"windows": ["five_hour"], "until_ms": NOW + 2 * DAY + 5 * HOUR}, usage_error="HTTP 429 Too Many Requests"),
    dict(name="research", email="maximilian.vandenberghe-oconnor@research-department.example.org", place="signed_out", tier="default_claude_max_5x",
         windows=None, ended="replaced", renew={"running": False, "asks": True}),
    dict(name="ops", email="firstname.lastname.consultant@subsidiary.company.example.com", place="resting", tier="default_claude_pro", subscription="pro", renew_by=NOW + 2 * DAY + 5 * HOUR, no_plan="late",
         renew={"running": False, "asks": True},
         windows=[win("five_hour", 45, 0.2), win("seven_day", 62, 4), win("seven_day_opus", 80, 4), win("seven_day_sonnet", 12, 4)], resets=None),
    dict(name="design", email="design.team@example.org", place="resting", tier="default_claude_max_5x",
         windows=[win("five_hour", 3, 0.2), win("seven_day", 5, 6)], resets=grants(0), usage_error="refresh: token not moved",
         reset={"running": False, "checking": True, "next_ms": 0}),
    dict(name="qa", email="qa-automation-pipeline@example.net", alias="QA", place="resting", tier="default_claude_max_20x",
         windows=[win("seven_day", 55, 1)], resets=grants(1), reset={"running": True, "checking": True, "next_ms": NOW + 60_000}),
    dict(name="night", email="night@example.com", place="signed_out", tier=None, windows=None),
]
ICONS = {"alex": "rocket", "studio": "briefcase", "lab": "flask-conical", "ops": "terminal"}


def account(t, hide_from_web=False):
    windows = t.get("windows")
    usage = None
    if windows is not None:
        rs = t.get("resets")
        usage = {"fetched_at": NOW - 25 * 60_000, "windows": windows,
                 "resets": None if rs is None else {"at_limit": False, "cooldown_until": None, "eligible": True, "grants": rs}}
    label = t.get("alias") or t["email"]
    token = None
    if t.get("ended"):
        token = {"expires_at": 0, "refresh_expires_at": NOW - DAY}
    elif t["place"] != "signed_out":
        token = {"expires_at": NOW + DAY, "refresh_expires_at": t.get("renew_by") or NOW + 30 * DAY}
    return {"name": t["name"], "email": t["email"], "label": label, "has_alias": "alias" in t, "place": t["place"], "in_rotation": True,
            "exhausted": t.get("exhausted"), "subscription": t.get("subscription", "max" if t.get("tier") else None), "tier": t.get("tier"),
            "token": token, "ended": t.get("ended"), "renew_by": t.get("renew_by"), "renew": t.get("renew"),
            "usage": usage, "usage_error": t.get("usage_error"), "no_plan": t.get("no_plan"), "reset": t.get("reset")}


SESSION_TITLES = [("Refactor the billing module and its invoice exports to the new ledger schema", "~/code/shop", "busy"),
                  ("Write the release notes", "~/code/docs", "idle"),
                  ("Migrate the integration tests from the legacy harness to the new runner, then fix the flaky ones", "~/code/platform/services/integration-tests", "idle"),
                  ("Answer review comments", "~/code/site", "busy")]


def service_says(key, lang):
    """A text of the service in the person's language (`tr`, daemon/strings.rs): what its state holds."""
    row = re.search(rf'"{key}" => \[(.*?)\n        \]', STRINGS.read_text(), re.S)
    texts = re.findall(r'"((?:[^"\\]|\\.)*)"', row[1])
    return texts[LANGS.index(lang)]


OBSTACLE = ("In den Ordner ~/.config/a-folder-with-a-long-name-for-one-of-several-accounts/claude-code kann nicht geschrieben werden: "
            "Kein Konto wird gewechselt, keine Anmeldung erneuert. Sobald das geht, läuft alles von selbst weiter.")


def fake_state(lang, n, variant=""):
    """The service's `state` answer, made up. variant: "" (all in rotation), "hidden" (one account out of
    rotation, shown), "banner" (every account out, waiting for one), "cic" (a Claude in Chrome move),
    "offline" (a browser that never had the Connector and the Claude Code mod to update: the top bar's
    longest labels), "closed" (the browser had the Connector and is closed), "no_claude" (no Claude Code),
    "mod_absent" (Claude Code without the mod), "mod_broken" (which it cannot load), "a11y_<state>" (the unattended Claude in Chrome move's
    readiness: ready, or the gesture that is missing), "renew" (the active account's sign-in ends in a day: the user is
    signing it in, in the browser's window), "ended" (the active account's sign-in ended: Claude Code is
    signed out; its renewal failed and is tried again later), "credman" (Claude Code keeps the active
    account's sign-in in Windows' Credential Manager, out of reach, as the user chose), "obstacle" (nothing
    can be saved on this computer: the longest text), "empty" (no account yet)."""
    accts = [account(t) for t in ACCOUNTS[:n]]
    if variant == "renew":
        accts[0].update(renew_by=NOW + DAY, token={"expires_at": NOW + HOUR, "refresh_expires_at": NOW + DAY}, renew={"running": True, "sitting": True})
    if variant == "ended":
        accts[0].update(place="signed_out", ended="time_limit", usage=None, usage_error="signed out",
                        token={"expires_at": 0, "refresh_expires_at": NOW - HOUR},
                        renew={"running": False, "hold": "later", "next_ms": NOW + 15 * 60_000, "error": "Claude Code's sign-in page did not open"})
    if variant == "credman":
        accts[0].update(credential_manager="person", usage=None, token=None)
    names = [a["name"] for a in accts]
    rotation = [x for x in names if x != "ops"] if variant == "hidden" and "ops" in names else []
    settings = {"active_poll_seconds": 300, "anticipate": True, "anticipate_model_windows": True, "auto_send": False, "auto_switch": True,
                "collect_seconds": 30, "confirm_seconds": 20, "display_names": {t["name"]: t["alias"] for t in ACCOUNTS[:n] if "alias" in t},
                "hide_emails": False, "language": lang, "min_switch_gap_seconds": 300, "next_account_rule": "headroom", "notify": True,
                "offer_claude_mod": True, "read_resets": True, "use_resets": "none_left", "refresh_days_before": 3, "reread_resting_minutes": 15, "reset_margin_seconds": 120,
                "resume_message": "", "rotation": rotation, "spontaneous_restart_seconds": 10, "switch_on_limit": True, "threshold_percent": 95.0,
                "thresholds": {"five_hour": 90, "seven_day": 95, "model": 97}, "check_updates": True, "auto_update": True, "rate_limit_backoff_minutes": 60,
                "web_follow": True, "cic_follow": True, "auto_renew": True, "republish_artifacts": True, "browser": "chrome",
                "avatar_icons": {k: v for k, v in ICONS.items() if k in names}}
    for a in accts:
        a["in_rotation"] = not rotation or a["name"] in rotation
    sessions = [{"session": f"s{i}", "title": t, "cwd": c, "model": "claude-fable-5-2", "status": st, "dialog": None,
                 "interactive": True, "mod_version": "1.0.0", "old_mod": i == 1,
                 "lastTurn": {"ended_at_ms": NOW - 300_000 if i == 2 else None, "limit_kind": "seven_day" if i == 2 else None,
                              "reason": "limit" if i == 2 else None, "resets_at_ms": NOW + 2 * DAY if i == 2 else None}}
                for i, (t, c, st) in enumerate(SESSION_TITLES)]
    resume = [{"session": "s0", "title": SESSION_TITLES[0][0], "cwd": SESSION_TITLES[0][1], "state": "ready", "blocked_at_ms": NOW - 2 * HOUR,
               "note": service_says("shown_cancelled", lang), "text": None},
              {"session": "s2", "title": SESSION_TITLES[2][0], "cwd": SESSION_TITLES[2][1], "state": "needs_you", "blocked_at_ms": NOW - 3 * HOUR,
               "note": service_says("held_busy", lang), "text": None},
              {"session": "s3", "title": SESSION_TITLES[3][0], "cwd": SESSION_TITLES[3][1], "state": "resumed", "blocked_at_ms": NOW - 5 * HOUR, "note": None, "text": None}]
    a0, a1 = names[0], names[min(1, n - 1)]
    asked = [a["name"] for a in accts if (a["renew"] or {}).get("asks")]
    ends = [a["renew_by"] for a in accts if a["name"] in asked and a["renew_by"]]
    events = [{"at": NOW - 9 * HOUR, "kind": "daemon.start", "data": {}},
              {"at": NOW - 8 * HOUR, "kind": "switch", "data": {"from": a1, "to": a0, "reason": "anticipate: seven_day 95%, model:Fable 97%", "manual": False}},
              {"at": NOW - 7 * HOUR, "kind": "limit.reported", "data": {"source": "Claude Passerelle", "account": a0, "claim": "five_hour"}},
              {"at": NOW - 6 * HOUR, "kind": "artifacts.republished", "data": {"to": a0, "items": [
                  {"title": "Quarterly planning board for the platform team", "url": "https://claude.ai/artifacts/0f6c2d8e-made-up-1"},
                  {"title": "Release checklist", "url": "https://claude.ai/artifacts/0f6c2d8e-made-up-2"},
                  {"title": "Incident review: the queue that never drained", "url": "https://claude.ai/artifacts/0f6c2d8e-made-up-3"}],
                  "left": [{"title": "Slides for the board", "url": "https://claude.ai/artifacts/0f6c2d8e-made-up-4", "why": "type"},
                           {"title": "budget.html", "url": "https://claude.ai/artifacts/0f6c2d8e-made-up-5", "why": "gone"}]}},
              {"at": NOW - 5 * HOUR, "kind": "web.switch_failed", "data": {"account": a1, "error": "claude.ai did not accept the saved session"}},
              {"at": NOW - 4 * HOUR, "kind": "cic.failed", "data": {"account": a1, "error": "Claude in Chrome did not offer to sign in"}},
              {"at": NOW - 3.5 * HOUR, "kind": "resume.retry", "data": {"session": "s1", "title": SESSION_TITLES[1][0], "next_ms": NOW}},
              {"at": NOW - 3 * HOUR, "kind": "session.limit", "data": {"session": "s2", "title": SESSION_TITLES[2][0], "lastTurn": {"limit_kind": "seven_day"}}}]
    events += [{"at": NOW - (2 - i * 0.3) * HOUR, "kind": "usage.rate_limited", "data": {"account": a0, "retry_after_s": 3600}} for i in range(3)]
    web = {"connected": True, "browser": "Mozilla/5.0 (X11; Linux x86_64) Chrome/141.0 Safari/537.36", "version": "1.0.0",
           "cic_account": a1, "cic_flow": None, "a11y": "off", "account": a0, "unknown_email": None, "last_error": None,
           "known": True, "seen_ms": NOW, "browser_name": "Google Chrome", "pending": False, "sessions": [a["name"] for a in accts if a["place"] != "signed_out"],
           "extension_dir": "/home/user/.local/share/claude-bascule/extension/chrome-unpacked-connector"}
    if variant == "offline":
        web.update(connected=False, account=None, cic_account=None, sessions=[], version=None, known=False)
    if variant == "closed":
        web.update(connected=False, known=True, seen_ms=NOW - 3 * DAY)
        # A move that failed, for them to ask again: the longest line, with what it costs and its button.
        web.update(cic_hold="tried", cic_pending={"to": names[-1], "failures": 0, "cause": None, "next_ms": NOW, "error": None})
    if variant.startswith("a11y_"):
        web["a11y"] = variant[len("a11y_"):]
        if web["a11y"] == "developer":
            web.update(a11y="ready", developer_off=True, connected=False)
        if web["a11y"] == "restarting":
            web.update(a11y="restart", restarting=True)
        # The Connector in another browser too.
        web["elsewhere"] = 1
        # A move Claude in Chrome still owes, and what it waits for (the longest line: a retry).
        hold = {"ready": "later", "permission": "permission", "check": "check"}.get(web["a11y"], "chrome")
        web["a11y"] = "ready" if hold == "check" else web["a11y"]
        web["cic_hold"] = hold
        web["cic_pending"] = {"to": names[-1], "failures": 2, "cause": "slow", "next_ms": NOW + 300_000,
                              "error": "the desktop's accessibility did not answer in time"}
    if variant == "cic":
        web["cic_flow"] = {"id": 7, "to": names[-1], "started_ms": NOW - 20_000, "stage": "waiting", "mode": "manual"}
    if variant == "cic_check":
        web["cic_flow"] = {"id": 7, "to": names[-1], "started_ms": NOW - 20_000, "stage": "check", "mode": "auto", "by_user": True}
    # The Claude Code mod: installed and current; older than the app ("offline"); missing ("mod_absent"); not
    # loaded by this Claude Code ("mod_broken").
    mod = {"claude": "2.1.337", "supported": True, "installed": "1.0.0", "enabled": True, "current": True, "checked_ms": NOW, "error": None}
    if variant == "offline":
        mod.update(installed="0.9.0", current=False)
    if variant == "mod_absent":
        mod.update(installed=None, enabled=False, current=False)
    if variant == "no_claude":
        mod.update(claude=None, supported=False, installed=None, enabled=False, current=False)
    if variant == "mod_broken":
        mod.update(error="hooks/register.js: this version of Claude Code has no $.prompt.submit (made-up)")
    notes = ("# 1.1.0\n## New\n- The window stays tidy with five accounts or more, at every size.\n- Claude in Chrome moves on macOS and Windows too.\n"
             "## Fixes\n- A long account name no longer pushes the switch button out of its card.\n- Quotas read again after waking from sleep.")
    if variant == "empty":
        accts, a0, resume, sessions, asked = [], None, [], [], []
    return {"accounts": accts, "active": a0, "at": NOW, "default_message": "Continue.", "events": events,
            "claude_mod": {"status": mod, "working": False, "sessions": 0 if variant == "mod_absent" else len(sessions),
                           "version": "1.0.0", "min_claude": "2.1.304"},
            "language": lang, "last_switch": None, "login": {}, "observe_only": False, "resume": resume, "sessions": sessions,
            "settings": settings, "system_language": lang, "version": "1.0.0",
            "nowhere": {"windows": "five_hour", "partly": False, "choose": False, "back": [a0, NOW + 3 * HOUR]} if variant == "banner" else None,
            # What one click signs in again, and the window where that goes on.
            "sign_in": {"accounts": asked, "n": len(asked), "ended": len(asked) - len(ends), "before_ms": min(ends) if ends else None} if asked and variant != "renew" else None,
            "sitting": {"account": a0, "n": 2, "of": 5} if variant == "renew" else None,
            "obstacle": {"full": False, "text": OBSTACLE} if variant == "obstacle" else None, "switching": None,
            "claude_dir": "/home/user/.config/a-folder-with-a-long-name-for-one-of-several-accounts/claude-code",
            "update": {"current": "1.0.0", "latest": "1.1.0", "available": True, "notes": notes, "checked_at": NOW - 600_000}, "platform": "linux", "web": web}


BROWSERS = [{"id": "chrome", "name": "Google Chrome", "page": "chrome://extensions",
             "extension_dir": "/home/user/.local/share/claude-bascule/extension/chrome-unpacked-connector"},
            {"id": "chromium-flatpak", "name": "Chromium (Flatpak)", "page": "chrome://extensions",
             "extension_dir": "/home/user/.var/app/org.chromium.Chromium/data/claude-bascule/extension/chrome-unpacked-connector"},
            {"id": "chromium", "name": "Chromium", "page": "chrome://extensions", "extension_dir": None, "works": False}]

# Stands in for Tauri: `state` answers window.__STATE__, a few calls answer made-up results.
SHIM = """
localStorage.setItem('bascule.accent', 'coral'); localStorage.setItem('bascule.page', 'accounts');
localStorage.setItem('bascule.wcorder', 'classic'); localStorage.setItem('bascule.wcside', 'right');
window.__STATE__ = %s; window.__BROWSERS__ = window.__INSTALLED__ = %s; window.__CALLS__ = {}; window.__FAIL__ = {};
const __noop = () => Promise.resolve();
window.__TAURI__ = {
  core: { invoke: (cmd, args) => {
    if (cmd === 'call' && window.__FAIL__[args.method]) return Promise.reject(window.__FAIL__[args.method]);
    if (cmd === 'call') return Promise.resolve(args.method === 'state' ? JSON.parse(JSON.stringify(window.__STATE__)) : (window.__CALLS__[args.method] ?? null));
    if (cmd === 'browsers') return Promise.resolve(window.__BROWSERS__);
    return Promise.resolve(null);
  } },
  window: { getCurrentWindow: () => ({ unminimize: __noop, show: __noop, setFocus: __noop, requestUserAttention: __noop, isMaximized: () => Promise.resolve(false),
    onResized: __noop, onFocusChanged: __noop, close: __noop, minimize: __noop, toggleMaximize: __noop, startResizeDragging: __noop }) },
};
"""

# A sign-in under way, for the last account.
LOGIN = ("const last = S.accounts[S.accounts.length - 1]; __STATE__.login = { account: last.name, status: 'running', url: 'https://claude.ai/oauth/authorize?made-up' }; "
         "startLogin(last); await new Promise((r) => setTimeout(r, 60)); %s")
# Each view: JavaScript run in the page (it sees app.js's globals) once the state is loaded.
# Whether Claude in Chrome can be reached, or what is missing (`reachable` in app.js).
REACH = ("ready", "check", "restart", "restarting", "permission", "developer", "no_gi", "no_bus")
VIEWS = {
    "accounts": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-hidden": "page = 'accounts'; showDisabled = true; render(true);",
    "accounts-banner": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-offline": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-closed": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-no-claude": "page = 'accounts'; showDisabled = false; render(true);",
    # The service: on its way back, then away (with why it does not start).
    "service-back": "away = { since: Date.now(), phase: 'back', why: null }; showBanner();",
    "service-down": "away = { since: Date.now(), phase: 'down', why: 'it is not installed here' }; showBanner();",
    "accounts-renew": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-ended": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-obstacle": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-empty": "page = 'accounts'; showDisabled = false; render(true);",
    "accounts-credman": "page = 'accounts'; showDisabled = false; render(true);",
    "menu": "page = 'accounts'; render(true); const b = document.querySelectorAll('.card .more'); b[b.length - 1].click();",
    "sessions": "page = 'sessions'; render(true);",
    "journal": "page = 'journal'; render(true);",
    **{f"settings:{t}": f"openSettings('{t}');" for t in SETTINGS_TABS},
    "settings:claude_code-absent": "openSettings('claude_code');",
    "settings:claude_code-broken": "openSettings('claude_code');",
    **{f"settings:browser-{ax}": "openSettings('browser');" for ax in (*REACH, "closed", "offline")},
    "settings:browser-none": "BROWSERS = window.__BROWSERS__ = []; openSettings('browser');",
    "switch": "confirmSwitch(S.accounts.find((a) => a.place === 'resting') || S.accounts[0]);",
    "cic": "",
    "cic-check": "",
    "resets": "openResets(S.accounts.find((a) => a.usage && a.usage.resets) || S.accounts[0]);",
    "reset-use": "{ const a = S.accounts.find((x) => x.exhausted) || S.accounts[0]; confirmReset(a, a.usage.resets.grants[0]); }",
    "rename": "openRename(S.accounts[S.accounts.length - 1]);",
    "icon": "openIconPicker(S.accounts[S.accounts.length - 1]);",
    "add": "openAddAccount();",
    "remove": "confirmRemove(S.accounts[S.accounts.length - 1]);",
    "login": LOGIN % "",
    "login-more": LOGIN % "login.more = true; paintLogin(login);",
    "login-failed": "__FAIL__['login.start'] = 'run claude auth login: No such file or directory (os error 2)'; startLogin(S.accounts[S.accounts.length - 1]);",
    # What an action says: that it runs, and why it failed (two at once).
    "toasts": ("toast(tr('doing_switch', { a: S.accounts[0].label }), 'run'); complain('the browser is not connected'); "
               "complain('no claude.ai session saved for x: sign it in in the browser once', S.accounts[S.accounts.length - 1].name);"),
    "guide": "await openBrowserGuide();",
    "update": "showUpdate();",
    "update-auto": "S.update = { ...S.update, installing: S.update.latest }; updateNotices(S);",
    "export": "await exportAccounts([]);",
    "import": ("showImport({ accounts: S.accounts.map((a, i) => ({ name: a.name, status: ['added', 'completed', 'unchanged', 'refused'][i % 4], "
               "cli: ['restored_elsewhere', 'retired', 'unchecked', 'none', 'not_theirs', 'here', 'expired', 'error'][i % 8], "
               "web: ['restored', 'other_machine', 'here', 'none'][i % 4], error: i % 3 ? null : 'usage: HTTP 503' })), active: S.accounts[0].name });"),
}
VARIANT = {"accounts-hidden": "hidden", "accounts-banner": "banner", "accounts-offline": "offline", "cic": "cic", "cic-check": "cic_check",
           "accounts-closed": "closed", "accounts-no-claude": "no_claude", "settings:browser-closed": "closed", "settings:browser-offline": "offline",
           "settings:browser-none": "offline",
           "accounts-renew": "renew", "accounts-ended": "ended", "accounts-credman": "credman",
           "accounts-obstacle": "obstacle", "accounts-empty": "empty",
           "settings:claude_code-absent": "mod_absent", "settings:claude_code-broken": "mod_broken",
           **{f"settings:browser-{ax}": f"a11y_{ax}" for ax in REACH}}
# Views whose content changes with the number of accounts.
PER_COUNT = ["accounts", "accounts-hidden", "accounts-renew", "accounts-ended", "accounts-credman", "menu", "settings:accounts", "settings:browser", "switch", "import"]

# Puts the page in one case: no dialog open, the theme, the made-up state, then the view.
# Expects st (the state), th (the theme) and code (the view's JavaScript).
PREPARE = """
    closePop(); while (modals.length) modals[modals.length - 1].close();
    document.getElementById('toasts').replaceChildren(); __FAIL__ = {}; updating = null; away = null;
    cicShown = 0; cicSignShown = 0;
    window.__CALLS__ = { 'mod.status': st.claude_mod.status, 'accounts.export': { accounts: st.accounts.length, with_web: st.accounts.length - 1,
      path: '/home/user/Downloads/claude-bascule-backup-2026-12-05-made-up.json', dir: '/home/user/Downloads' } };
    theme = th; applyTheme(); BROWSERS = window.__BROWSERS__ = window.__INSTALLED__;
    window.__STATE__ = st; lastJson = ''; await refresh(); render(true);
    await (async () => {}).constructor(code)();
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    await new Promise((r) => setTimeout(r, 30));
"""

# The measurements, run in the page. Returns a list of problems.
CHECK = r"""
() => {
  const out = [];
  const W = innerWidth, H = innerHeight;
  const frame = document.getElementById('frame');
  const top = [...document.querySelectorAll('#layer .scrim')].pop();
  const scopes = top ? [top.querySelector('.modal')] : [frame];
  const pop = document.querySelector('.popover');
  if (pop) scopes.push(pop);
  // Decoration and floating layers that cover content on purpose.
  const SKIP = '.rz, #tip, #toasts, .tab-ind, .seg-ind, #legal, .cut, .fill, .toggle input';
  // Pieces of text that must stay on one line.
  const ONE_LINE = '.bar *, .tab, .btn, .badge, .chip, .state, .resets, .upd-pill, .stab, .seg2 button, .pills button, .c-name, .m-name, .m-val, .na, .menu-item, .sw-label';
  const styles = new Map();
  const cs = (e) => { let s = styles.get(e); if (!s) { s = getComputedStyle(e); styles.set(e, s); } return s; };
  const name = (e) => {
    let s = e.tagName.toLowerCase();
    if (e.id) s += '#' + e.id;
    const c = typeof e.className === 'string' ? e.className : (e.className && e.className.baseVal) || '';
    if (c.trim()) s += '.' + c.trim().split(/\s+/).join('.');
    return s;
  };
  const where = (e) => { const p = []; for (let x = e; x && x !== document.body && p.length < 4; x = x.parentElement) p.unshift(name(x)); return p.join(' > '); };
  const text = (e) => (e.textContent || e.getAttribute('aria-label') || '').trim().replace(/\s+/g, ' ').slice(0, 48);
  const once = new Set();
  const add = (kind, e, detail) => { const k = kind + '|' + where(e); if (once.has(k)) return; once.add(k); out.push({ kind, at: where(e), text: text(e), detail }); };
  const scrolls = (v) => v === 'auto' || v === 'scroll';
  // Shown elements, in document order (a parent before its children).
  const vis = new Map();
  const shown = (e) => {
    if (vis.has(e)) return vis.get(e);
    const s = cs(e);
    const v = s.display !== 'none' && s.visibility !== 'hidden' && +s.opacity !== 0 && (!e.parentElement || e === document.body || shown(e.parentElement));
    vis.set(e, v);
    return v;
  };
  const all = scopes.flatMap((s) => [s, ...s.querySelectorAll('*')]).filter((e) => shown(e) && e.getClientRects().length && !e.closest(SKIP));

  // Atoms: lines of text, icons, fields, small boxes that must stay whole; with the part the boxes
  // that clip them leave visible, and the first box that cuts them without being a scroll
  // container or their own ellipsis.
  function atomsOf(els) {
    const atoms = [];
    for (const e of els) {
      for (const n of e.childNodes) {
        if (n.nodeType !== 3 || !n.textContent.trim()) continue;
        const r = document.createRange(); r.selectNodeContents(n);
        for (const b of r.getClientRects()) if (b.width > 0.5 && b.height > 0.5) atoms.push({ e, text: true, r: b });
      }
      if (e.matches('svg, input:not([type=checkbox]), textarea, .avatar, .lamp, .track, .tg, .swatch, .step-btn, .wc button, .mark, .spinner, .icon-tile'))
        atoms.push({ e, r: e.getBoundingClientRect() });
    }
    for (const a of atoms) {
      let { left, right, top: t, bottom } = a.r;
      a.cut = null;
      for (let x = a.text ? a.e : a.e.parentElement; x && x !== frame && x !== document.body; x = x.parentElement) {
        const s = cs(x);
        const cx = s.overflowX !== 'visible', cy = s.overflowY !== 'visible';
        if (!cx && !cy) continue;
        const b = x.getBoundingClientRect();
        const own = x === a.e && s.textOverflow === 'ellipsis';
        if (cx) {
          const by = Math.max(b.left - left, right - b.right);
          if (by > 1 && !a.cut && !scrolls(s.overflowX) && !own) a.cut = { x, axis: 'x', by };
          left = Math.max(left, b.left); right = Math.min(right, b.right);
        }
        if (cy) {
          const by = Math.max(b.top - t, bottom - b.bottom);
          if (by > 2 && !a.cut && !scrolls(s.overflowY) && !(own && by < 4)) a.cut = { x, axis: 'y', by };
          t = Math.max(t, b.top); bottom = Math.min(bottom, b.bottom);
        }
      }
      a.out = Math.max(right - W, -left);
      a.v = { left: Math.max(left, 0), right: Math.min(right, W), top: Math.max(t, 0), bottom: Math.min(bottom, H) };
      a.seen = a.v.right - a.v.left > 0.5 && a.v.bottom - a.v.top > 0.5;
      a.scope = scopes.findIndex((s) => s.contains(a.e));
    }
    return atoms.filter((a) => a.seen);
  }
  const hits = (a, b) => Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1.5 && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 1.5;
  function overlaps(seen, note) {
    seen.sort((a, b) => a.v.left - b.v.left);
    for (let i = 0; i < seen.length; i++) {
      const a = seen[i];
      for (let j = i + 1; j < seen.length && seen[j].v.left < a.v.right - 1.5; j++) {
        const b = seen[j];
        if (a.scope !== b.scope || !hits(a.v, b.v) || a.e === b.e || a.e.contains(b.e) || b.e.contains(a.e)) continue;
        const w = Math.min(a.v.right, b.v.right) - Math.max(a.v.left, b.v.left), h = Math.min(a.v.bottom, b.v.bottom) - Math.max(a.v.top, b.v.top);
        add('overlap', a.e, `${Math.round(w)}x${Math.round(h)}px over ${where(b.e)} "${text(b.e)}"${note || ''}`);
      }
    }
  }

  // 1. Containers that scroll sideways.
  for (const e of all) {
    const s = cs(e);
    if (scrolls(s.overflowX) && e.scrollWidth > e.clientWidth + 1) add('hscroll', e, `${e.scrollWidth - e.clientWidth}px wider than its box`);
  }
  const seen = atomsOf(all);
  const lines = new Map();
  for (const a of seen) {
    // 2. Out of the window, left or right.
    if (a.out > 1) add('offscreen', a.e, `${Math.round(a.out)}px out of the window`);
    // 3. Cut by a box that hides its overflow.
    else if (a.cut) add('clipped', a.e, `${Math.round(a.cut.by)}px cut (${a.cut.axis}) by ${name(a.cut.x)}`);
    // 4. Out of the box it sits in: the nearest ancestor with a background, a shadow or a clip.
    let box = null;
    for (let x = a.text ? a.e : a.e.parentElement; x && x !== document.body; x = x.parentElement) {
      const s = cs(x);
      const bg = s.backgroundColor.match(/[\d.]+/g);
      if ((bg && (bg.length < 4 || +bg[3] > 0)) || s.boxShadow !== 'none' || s.overflowX !== 'visible'
        || x.matches('.btn, .badge, .chip, .state, .resets, .tab, .menu-item, .opt, .stab, .upd-pill, .card, .modal')) { box = x; break; }
    }
    if (box && !a.cut) {
      const b = box.getBoundingClientRect();
      const by = Math.max(b.left - a.v.left, a.v.right - b.right, b.top - a.v.top, a.v.bottom - b.bottom);
      if (by > 1.5) add('spill', a.e, `${Math.round(by)}px out of ${name(box)}`);
    }
    if (a.text && a.e.matches(ONE_LINE)) lines.set(a.e, (lines.get(a.e) || new Set()).add(Math.round(a.r.top)));
  }
  // 5. Labels that must stay on one line but wrapped.
  for (const [e, tops] of lines) if (tops.size > 1) add('wrapped', e, `on ${tops.size} lines`);
  // 6. Overlaps between unrelated atoms (a popover is compared with itself only).
  overlaps(seen);
  // 7. Names cut with an ellipsis: readable in a tooltip, and not squeezed to a few letters.
  for (const e of all) {
    const s = cs(e);
    if (s.textOverflow !== 'ellipsis' || e.scrollWidth <= e.clientWidth + 1) continue;
    if (!e.closest('[data-tip], [title]')) add('notip', e, 'cut with an ellipsis, no tooltip');
    const min = e.matches('.c-name') ? 120 : 56;
    if (e.clientWidth < min) add('squeezed', e, `${e.clientWidth}px left (under ${min})`);
  }
  // 8. A switch whose track is not drawn.
  for (const e of all) if (e.matches('label.toggle')) {
    const t = e.querySelector('.tg');
    if (!t || !shown(t) || t.getBoundingClientRect().width < 20) add('invisible', e, 'switch without its track');
  }
  // 9. At the end of the page, nothing under the legal line that floats over its bottom.
  const main = document.getElementById('page'), legal = document.getElementById('legal');
  if (!top && legal && shown(legal) && legal.textContent.trim()) {
    const keep = main.scrollTop;
    main.scrollTop = main.scrollHeight;
    const r = document.createRange(); r.selectNodeContents(legal);
    const lb = [...r.getClientRects()];
    const pageAtoms = atomsOf(all.filter((e) => main.contains(e)));
    for (const a of pageAtoms) if (lb.some((b) => hits(a.v, b))) add('overlap', a.e, 'under the legal line at the end of the page');
    main.scrollTop = keep;
  }
  return out;
}
"""


def parse_sizes(s):
    return [tuple(int(v) for v in x.split("x")) for x in s.split(",") if x]


def shot_name(view, n, lang, theme, w, h):
    return f"{view.replace(':', '-')}-{n}acc-{lang}-{theme}-{w}x{h}.png"


def cases(args):
    """Every (view, accounts, lang, theme, width, height) to check."""
    sizes = parse_sizes(args.sizes) if args.sizes else [(w, h) for w in WIDTHS for h in HEIGHTS]
    langs = args.langs.split(",") if args.langs else LANGS
    themes = args.themes.split(",") if args.themes else THEMES
    views = args.views.split(",") if args.views else list(VIEWS)
    counts = [int(c) for c in args.accounts.split(",")] if args.accounts else list(range(1, 9))
    out = []
    for n in counts:
        # Five accounts: everything. Other counts: the views that change with them, in fewer languages and light only.
        main = n == 5 or args.accounts
        for view in views if main else [v for v in views if v in PER_COUNT]:
            for lang in langs if main else [l for l in langs if l in ("en", "fr", "de")]:
                for theme in themes if main else themes[:1]:
                    for (w, h) in sizes:
                        out.append((view, n, lang, theme, w, h))
    return out


async def run(args):
    from playwright.async_api import async_playwright
    todo = cases(args)
    print(f"{len(todo)} cases", flush=True)
    problems, shots = [], Path(args.shots) if args.shots else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
    # Group cases by (accounts, lang, theme, view) so one page load serves all sizes.
    groups = {}
    for c in todo:
        groups.setdefault(c[:4], []).append(c)
    queue = asyncio.Queue()
    for g in groups.values():
        queue.put_nowait(g)
    done = 0

    async def worker(browser):
        nonlocal done
        ctx = await browser.new_context(viewport={"width": 1080, "height": 700}, device_scale_factor=args.scale, reduced_motion="reduce")
        page = await ctx.new_page()
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        await page.add_init_script(SHIM % (json.dumps(fake_state("en", 5)), json.dumps(BROWSERS)))
        await page.goto(INDEX.as_uri())
        await page.wait_for_function("typeof S !== 'undefined' && S && S.accounts")
        await page.evaluate("document.fonts.ready")
        while not queue.empty():
            group = queue.get_nowait()
            view, n, lang, theme, _, _ = group[0]
            st = fake_state(lang, n, VARIANT.get(view, ""))
            for (_, _, _, _, w, h) in group:
                await page.set_viewport_size({"width": w, "height": h})
                await page.evaluate("async ([st, th, code]) => {" + PREPARE + "}", [st, theme, VIEWS[view]])
                found = await page.evaluate(CHECK)
                if errors:
                    found.append({"kind": "error", "at": "page", "text": "", "detail": errors.pop()})
                case = dict(view=view, accounts=n, lang=lang, theme=theme, size=f"{w}x{h}")
                for f in found:
                    problems.append({**case, **f})
                if shots and (found or args.all):
                    await page.screenshot(path=str(shots / shot_name(view, n, lang, theme, w, h)))
                done += 1
                if done % 200 == 0:
                    print(f"  {done}/{len(todo)}", flush=True)
        await ctx.close()

    async with async_playwright() as p:
        browser = await p.chromium.launch(args=["--allow-file-access-from-files"])
        await asyncio.gather(*(worker(browser) for _ in range(args.jobs)))
        await browser.close()
    return todo, problems


def run_webkit(args):
    """The same cases in WebKitGTK, the engine of the Linux window (macOS's WKWebView is WebKit too),
    one page at a time. Needs PyGObject and webkit2gtk 4.1, and a display (xvfb-run works)."""
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("WebKit2", "4.1")
    from gi.repository import GLib, Gtk, WebKit2
    todo = cases(args)
    print(f"{len(todo)} cases (WebKitGTK {WebKit2.get_major_version()}.{WebKit2.get_minor_version()})", flush=True)
    problems, shots = [], Path(args.shots) if args.shots else None
    if shots:
        shots.mkdir(parents=True, exist_ok=True)
    ucm = WebKit2.UserContentManager()
    ucm.add_script(WebKit2.UserScript(SHIM % (json.dumps(fake_state("en", 5)), json.dumps(BROWSERS)), WebKit2.UserContentInjectedFrames.TOP_FRAME,
                                      WebKit2.UserScriptInjectionTime.START, None, None))
    # WebKitGTK cannot be told to prefer reduced motion: the same effect, as a user style sheet.
    ucm.add_style_sheet(WebKit2.UserStyleSheet("*, *::before, *::after { animation: none !important; transition: none !important; }",
                                               WebKit2.UserContentInjectedFrames.TOP_FRAME, WebKit2.UserStyleLevel.USER, None, None))
    view = WebKit2.WebView.new_with_user_content_manager(ucm)
    view.get_settings().set_allow_file_access_from_file_urls(True)
    window = Gtk.Window()
    window.set_default_size(1080, 700)
    window.add(view)
    window.show_all()
    loop = GLib.MainLoop()

    def wait(start, finish):
        out = {}
        def done(v, res):
            try:
                out["v"] = finish(res)
            except Exception as e:  # reported below, after the loop stops
                out["e"] = e
            loop.quit()
        start(done)
        loop.run()
        if "e" in out:
            raise out["e"]
        return out.get("v")

    def js(body, **kw):
        args_ = GLib.Variant("a{sv}", {k: GLib.Variant("s", json.dumps(v)) for k, v in kw.items()})
        v = wait(lambda done: view.call_async_javascript_function(body, -1, args_, None, None, None, done), view.call_async_javascript_function_finish)
        return json.loads(v.to_json(0)) if v is not None and not v.is_undefined() else None

    h = view.connect("load-changed", lambda v, ev: ev == WebKit2.LoadEvent.FINISHED and loop.quit())
    view.load_uri(INDEX.as_uri())
    loop.run()
    view.disconnect(h)
    js("await new Promise((r) => { const t = () => (typeof S !== 'undefined' && S && S.accounts) ? r() : setTimeout(t, 50); t(); }); await document.fonts.ready;")
    for i, (name, n, lang, theme, w, h) in enumerate(todo):
        window.resize(w, h)
        for _ in range(200):
            while Gtk.events_pending():
                Gtk.main_iteration()
            if js("return [innerWidth, innerHeight];") == [w, h]:
                break
        js("const st = JSON.parse(a), th = JSON.parse(b), code = JSON.parse(c);" + PREPARE, a=fake_state(lang, n, VARIANT.get(name, "")), b=theme, c=VIEWS[name])
        found = js("return (" + CHECK.strip() + ")();")
        for f in found:
            problems.append({"view": name, "accounts": n, "lang": lang, "theme": theme, "size": f"{w}x{h}", **f})
        if shots and (found or args.all):
            surface = wait(lambda done: view.get_snapshot(WebKit2.SnapshotRegion.VISIBLE, WebKit2.SnapshotOptions.NONE, None, done), view.get_snapshot_finish)
            surface.write_to_png(str(shots / ("webkit-" + shot_name(name, n, lang, theme, w, h))))
        if (i + 1) % 200 == 0:
            print(f"  {i + 1}/{len(todo)}", flush=True)
    window.destroy()
    return todo, problems


def report(todo, problems, args):
    if args.json:
        Path(args.json).write_text(json.dumps(problems, indent=1))
    if not problems:
        print(f"OK: {len(todo)} cases, no overflow.")
        return 0
    # One entry per kind of problem at one place, with the views, accounts, languages and sizes that show it.
    by = {}
    for p in problems:
        by.setdefault((p["kind"], p["at"]), []).append(p)
    print(f"{len(problems)} problems in {len({(p['view'], p['accounts'], p['lang'], p['theme'], p['size']) for p in problems})} of {len(todo)} cases:\n")
    for (kind, at), ps in sorted(by.items(), key=lambda kv: (kv[0][0], -len(kv[1]))):
        e = ps[0]
        views = sorted({p["view"] for p in ps})
        widths = sorted({int(p["size"].split("x")[0]) for p in ps})
        heights = sorted({int(p["size"].split("x")[1]) for p in ps})
        print(f"[{kind}] {at}\n    {e['detail']}  \"{e['text']}\"\n    {len(ps)} cases; views {', '.join(views[:6])}{' ...' if len(views) > 6 else ''}; "
              f"accounts {sorted({p['accounts'] for p in ps})}; langs {','.join(sorted({p['lang'] for p in ps}))}; widths {widths}; heights {heights}")
    return 1


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--quick", action="store_true", help="5 accounts, en/de/fr, light, 6 sizes")
    ap.add_argument("--accounts", help="account counts, e.g. 5 or 1,4,6 (default 1 to 8)")
    ap.add_argument("--langs", help="e.g. de,fr (default all six)")
    ap.add_argument("--themes", help="light, dark or light,dark (default both)")
    ap.add_argument("--sizes", help="WxH list, e.g. 560x460,1080x700 (default 8 widths x 3 heights)")
    ap.add_argument("--views", help="comma list of: " + ", ".join(VIEWS))
    ap.add_argument("--shots", help="folder for PNGs of the cases with a problem")
    ap.add_argument("--all", action="store_true", help="with --shots: a PNG of every case")
    ap.add_argument("--scale", type=float, default=1, help="device pixel ratio of the PNGs")
    ap.add_argument("--jobs", type=int, default=4, help="pages measured in parallel")
    ap.add_argument("--json", help="write every problem to this JSON file")
    ap.add_argument("--webkit", action="store_true", help="measure in WebKitGTK (the Linux window's engine) instead of Chromium")
    args = ap.parse_args()
    if args.quick:
        args.accounts = args.accounts or "5"
        args.langs = args.langs or "en,de,fr"
        args.themes = args.themes or "light"
        args.sizes = args.sizes or "560x460,760x700,900x700,1080x700,1600x1000,1920x1000"
    for v in (args.views or "").split(","):
        if v and v not in VIEWS:
            sys.exit(f"unknown view {v}; known: {', '.join(VIEWS)}")
    todo, problems = run_webkit(args) if args.webkit else asyncio.run(run(args))
    sys.exit(report(todo, problems, args))


if __name__ == "__main__":
    main()
