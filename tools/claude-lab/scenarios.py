"""What Claude Bascule relies on in Claude Code, one scenario each.

A scenario is a function that gets a fresh computer (sandbox.World) and drives it as a person would. It passes
when it returns; `sandbox.Failed` (raised by `w.wait` and the sessions' own checks) says what did not happen.
Check what a person or the servers see (what a session shows, which account answered, which sign-in is where),
not how the service or the mod go about it, so that a scenario outlives both.

`known=(words, why)` marks a fault whose fix is to come (`why` starts with the finding's name): failing with
`words` in its message is then no failure of the lab. Remove the mark with the fix, or the fault could come back
unseen.
"""

import json
import os
import time

import browser
from api import DAY, HOUR
from sandbox import HOME, RESUME, ROOT, Failed, write

SCENARIOS = {}


def scenario(title, known=None):
    def add(f):
        SCENARIOS[f.__name__.replace("_", "-")] = title, known, f
        return f
    return add


def tokens(folder):
    """The sign-in Claude Code keeps in a folder: `claudeAiOauth`."""
    try:
        return json.load(open(f"{folder}/.credentials.json")).get("claudeAiOauth") or {}
    except FileNotFoundError:
        return {}


def each_in_its_place(w, active):
    """Every account's sign-in is in one place: Claude Code's own for the active account, its entry for the others."""
    places = {"Claude Code": f"{HOME}/.claude", **{f"{a.name}'s entry": w.place(a) for a in w.accounts}}
    held = {a.name: [p for p, folder in places.items() if tokens(folder).get("refreshToken") == a.refresh()]
            for a in w.accounts}
    if held != {a.name: ["Claude Code" if a is active else f"{a.name}'s entry"] for a in w.accounts}:
        raise Failed(f"the sign-ins are held by {held}")


# ---- the mod -----------------------------------------------------------------------------------------


@scenario("Claude Code accepts the mod, and the mod's own tests pass")
def mod_tests(w):
    # One event name this Claude Code does not know and it refuses the whole mod, in silence.
    w.run("claude", "plugin", "validate", f"{ROOT}/mod/bascule")
    w.run("claude", "plugin", "test", cwd=f"{ROOT}/mod/bascule", timeout=120)


@scenario("The mod installs through Claude Code's own commands, connects the sessions (one already open too), and goes")
def mod_install(w):
    w.sign_in(w.one)
    w.start_service()
    before = w.open(connected=False)
    w.install_mod()
    w.wait("the session that was already open is connected", before.info, 30)
    s = w.open()
    s.ask("Name this session.", "one")
    w.wait("the service knows it as an interactive session, by its first prompt",
           lambda: (i := s.info())["interactive"] and i["title"] == "Name this session.", 10)
    w.run("bascule", "mod", "remove")
    left = w.run("claude", "plugin", "list", "--json").stdout
    if "bascule" in left:
        raise Failed(f"the mod is still there after its removal: {left}")


# ---- usage limits --------------------------------------------------------------------------------------


@scenario("A five-hour limit with another account free: Claude Bascule switches, the session goes on by itself")
def five_hour_limit(w):
    s = w.ready()
    w.one.limit("five_hour", 2 * HOUR)
    s.refused("Do the next step.", "one")
    s.goes_on("two")
    each_in_its_place(w, w.two)


@scenario("A weekly limit with another account free: the same, and Claude Code's usage-limit menu stays closed")
def weekly_limit(w):
    s = w.ready()
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    s.goes_on("two")
    each_in_its_place(w, w.two)


@scenario("No account left, then one comes back: the session goes on by itself")
def no_account_left(w):
    s = w.ready()
    w.two.limit("five_hour", 30)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()  # it reads every account's quotas again: only the first is left
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    s.rests()
    s.goes_on("two", 70)


def waits(w, window="seven_day", resets_in=3 * DAY):
    """A session at work that a limit stops, with no account left."""
    s = w.ready()
    w.two.limit("five_hour", 4 * HOUR)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()  # it reads every account's quotas again: only the first is left
    w.one.limit(window, resets_in)
    s.refused("Do the next step.", "one")
    s.rests()
    return s


def two_is_back(w):
    w.two.comes_back()
    w.restart_service()


def nothing_goes(w, seconds=25):
    """The account has room again, and nobody is sent anything."""
    time.sleep(seconds)
    if w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went out")


def on_the_list(w):
    return [(e["title"], e["state"]) for e in w.state()["resume"]]


@scenario("No account left, one comes back while the service is down: the session goes on by itself once it starts again")
def restart_while_waiting(w):
    s = waits(w)
    two_is_back(w)
    s.goes_on("two", 50)


@scenario("A weekly limit in the seconds after the service restarted: the session goes on by itself all the same")
def limit_after_a_restart(w):
    s = w.ready()
    w.restart_service(connected=False)
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    s.goes_on("two")


@scenario("Someone types as the session could go on: nothing is sent over them, and what they send is enough")
def typing(w):
    s = w.ready()
    w.one.limit("seven_day", 3 * DAY)
    s.type("Do the next step.")
    for word in "And look at the tests too, all of them, one after the other.".split(" "):
        s.write(word + " ")
        time.sleep(1)
    if not w.api.prompts("Do the next step.", "one", ok=False) or w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went out while someone was typing, or no limit stopped the session")
    s.write("Thanks.", enter=True)
    s.answered("Thanks.", "two")
    time.sleep(8)
    if w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went out after theirs")


@scenario("A stopped session is closed, then opened again with --resume: it goes on there, with no menu in the way")
def opened_again(w):
    s = waits(w)
    s.close()
    s = w.open(resume=s)
    s.rests()
    two_is_back(w)
    s.goes_on("two", 50)


@scenario("A stopped conversation is opened with /resume in a session already open: the same")
def opened_inside(w):
    s = waits(w)
    s.close()
    other = w.open()
    other.type("/resume " + s.id)
    w.wait("it shows the stopped conversation", lambda: other.shows("Do the next step."), 20)
    other.rests()
    two_is_back(w)
    other.goes_on("two", 50)


@scenario("The same conversation in two terminals: the first one gets the message, and only that one")
def two_terminals(w):
    s = waits(w)
    second = w.open(resume=s)
    second.rests()
    two_is_back(w)
    s.goes_on("two", 50)
    if second.shows(RESUME):
        raise Failed("the second terminal got the message")


@scenario("A copy of a stopped conversation (--fork-session) waits for the person, and the original goes on")
def a_copy(w):
    s = waits(w)
    copy = w.open(resume=s, fork=True)
    w.wait("Claude Code opens its menu there, as without Claude Bascule", copy.open_dialog, 30)
    copy.escape()
    copy.rests()
    two_is_back(w)
    s.goes_on("two", 50)
    w.wait("the copy is on the list, left to the person", lambda: "ready" in [state for _, state in on_the_list(w)], 20)
    if copy.shows(RESUME):
        raise Failed("the copy got the message")


@scenario("A stopped session moved to the background (the agents view) goes on there, under its own title")
def to_the_background(w):
    s = waits(w)
    other = w.open()
    other.type("Another task.")  # stopped by the same limit, with the same words
    w.wait("both are on the list", lambda: len(on_the_list(w)) == 2, 20)
    s.key("Left")
    w.wait("the other process says it", lambda: [e for e in w.state()["resume"] if not e["session"].startswith((s.id, other.id))], 40)
    titles = sorted(t for t, _ in on_the_list(w))
    if titles != ["Another task.", "Start the task."]:
        raise Failed(f"the list names {titles}")
    two_is_back(w)
    w.wait("both go on", lambda: len(w.api.prompts(RESUME, "two", ok=True)) == 2, 60)
    time.sleep(5)
    if len(w.api.prompts(RESUME)) != 2:
        raise Failed("a message went out twice")


# ---- the person's hand -----------------------------------------------------------------------------------


@scenario("A session dismissed in the window stays dismissed: the service restarts, the mod loads again, it is opened again")
def dismissed(w):
    s = waits(w)
    w.call("resume.dismiss", {"sessions": [s.info()["session"]]})
    w.say("lab", "the person dismisses it")
    two_is_back(w)
    s.type("/reload-plugins")
    nothing_goes(w)
    s.close()
    w.open(resume=s)
    nothing_goes(w)


@scenario("Escape on Claude Bascule's message: opened again later, the conversation is left alone")
def interrupted(w):
    s = w.ready()
    w.api.slow = 20
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    w.wait("the message goes", lambda: w.api.prompts(RESUME), 40)
    time.sleep(1)
    s.escape()
    w.wait("the turn is interrupted", lambda: s.shows("Interrupted"), 15)
    w.api.slow = 0
    s.close()
    s = w.open(resume=s)
    time.sleep(25)
    if len(w.api.prompts(RESUME)) != 1:
        raise Failed("the message went out again")


@scenario("Escape on « set to continue automatically »: shown as ready, and sent nothing when the account is back")
def cancelled(w):
    s = waits(w, "five_hour", 2 * HOUR)
    w.wait("Claude Code says it continues by itself", lambda: s.shows("set to continue automatically"), 15)
    s.escape()
    w.wait("it does not any more", lambda: s.shows("Automatic continue cancelled"), 15)
    two_is_back(w)
    nothing_goes(w)
    if [state for _, state in on_the_list(w)] != ["ready"]:
        raise Failed(f"the list says {on_the_list(w)}")


# ---- refusals that are not the account's -----------------------------------------------------------------


def nobody_else_is_out(w, *out):
    marked = sorted(a["name"] for a in w.state()["accounts"] if a["exhausted"])
    if marked != sorted(out):
        raise Failed(f"marked as out: {marked}")


@scenario("Anthropic refuses for a moment, with no limit reached: no account is out, and the session goes on")
def throttled(w):
    s = w.ready()
    w.api.trouble = "throttled"
    s.type("Do the next step.")
    w.wait("it is refused", lambda: w.api.prompts("Do the next step.", ok=False), 30)
    time.sleep(10)
    nobody_else_is_out(w)
    w.api.trouble = None
    s.goes_on("one", 40)
    nobody_else_is_out(w)


@scenario("Twelve agents and their session meet the limit together: only that account is out")
def agents(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Agent"], "defaultMode": "default"}})
    s = w.ready()
    w.api.agents, w.api.slow = 12, 2
    s.type("Start the agents.")
    w.wait("the agents are at work", lambda: len(w.api.prompts("Agent work number")) >= 6, 30)
    w.one.limit("seven_day", 3 * DAY)
    w.wait("they are refused", lambda: len([c for c in w.api.calls if c["status"] == 429]) >= 2, 30)
    time.sleep(25)
    nobody_else_is_out(w, "one")


@scenario("The session keeps its sign-in for 30 seconds after a switch, as on macOS: only the first account is out")
def old_sign_in(w):
    s = w.ready()
    w.api.keeps = 30
    s.ask("And this one.", "one")
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    w.wait("it goes on", lambda: w.api.prompts(RESUME, "two", ok=True), 120)
    nobody_else_is_out(w, "one")


@scenario("The API is down for minutes right after the switch: the session is tried again until Claude answers")
def outage(w):
    s = w.ready()
    w.one.limit("seven_day", 3 * DAY)
    w.api.trouble = None
    s.type("Do the next step.")
    w.wait("it is refused", lambda: w.api.prompts("Do the next step.", "one", ok=False), 30)
    w.api.trouble = "overloaded"
    # Claude Code tries again by itself, for about three minutes.
    w.wait("the turn fails for good", lambda: s.shows("API Error") and (s.info() or {}).get("status") == "idle", 400)
    w.api.trouble = None
    w.wait("Claude answers", lambda: w.api.prompts(RESUME, "two", ok=True), 120)


# ---- switches ------------------------------------------------------------------------------------------


@scenario("An open session follows a switch at its next message, with no « This session belongs to another account »")
def other_account(w):
    w.set(continue_sessions=False)
    s = w.ready()
    # First without Claude Bascule's answer: Claude Code must ask, or this scenario sees nothing.
    w.run("bascule", "switch", "two", "--yes")
    s.type("Go on over there.")
    try:
        w.wait("Claude Code asks before it goes on", lambda: s.shows("This session belongs to another account"), 15)
    except Failed:
        raise Failed("the lab is blind: Claude Code no longer asks, with nothing to answer it (see sandbox.FLAGS)")
    w.set(continue_sessions=True)
    s = w.open()
    s.ask("Start another task.", "two")
    w.run("bascule", "switch", "one", "--yes")
    s.ask("And its next step.", "one")


@scenario("Two switches in a row, with a session that writes Claude Code's config from an older copy: no sign-in is lost",
          known=("the sign-ins are held by", "crash-03, tokens are filed under the account the config names"))
def switches_in_a_row(w):
    for a in w.accounts:
        w.sign_in(a)
    w.start_service()
    config = f"{HOME}/.claude.json"
    older = open(config).read()
    w.run("bascule", "switch", "two", "--yes")
    w.say("lab", "a session writes Claude Code's config from the copy it had")  # seen with real ones, right after a switch
    write(config, older)
    w.run("bascule", "switch", "three", "--yes")
    each_in_its_place(w, w.three)


@scenario("A switch while Claude Code waits for new tokens leaves them time to arrive: no sign-in is lost",
          known=("the sign-ins are held by", "custody-01, the switch keeps the tokens that were just replaced"))
def switch_in_a_refresh(w):
    s = w.ready()
    w.token_ends(f"{HOME}/.claude")
    before, w.one.slow = w.one.serial, 3
    s.type("Do the next step.")
    w.wait("Claude Code asks for new tokens", lambda: w.one.serial > before, 20)
    w.run("bascule", "switch", "two", "--yes")
    w.wait("the prompt is answered", lambda: w.api.prompts("Do the next step.", ok=True), 40)
    each_in_its_place(w, w.two)


# ---- sign-ins ------------------------------------------------------------------------------------------


@scenario("`claude auth login --email` hands its page over to $BROWSER, and leaves a sign-in with its 30 days")
def sign_in(w):
    page, folder = f"{ROOT}/run/page", w.place(w.three)
    os.makedirs(folder, mode=0o700)
    # As a renewal does (login.rs, `Handover`): Claude Bascule's program is the browser and keeps the address.
    login = w.start("claude", "auth", "login", "--email", w.three.email, cwd=folder, env={
        "CLAUDE_CONFIG_DIR": folder, "BROWSER": f"{HOME}/.local/bin/bascule", "BASCULE_LOGIN_URL_TO": page})
    w.wait("Claude Code hands its sign-in page over", lambda: os.path.exists(page), 30)
    address = open(page).read()
    for part in ("https://", "client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e", "login_hint=three%40example.com"):
        if part not in address:
            raise Failed(f"no {part} in the page's address: {address}")
    browser.authorize(address)
    w.wait("Claude Code finishes the sign-in by itself", lambda: login.poll() is not None, 60)
    three = next(a for a in json.loads(w.run("bascule", "status", "--json").stdout) if a["name"] == "three")
    left = (three["token"]["refresh_expires_at"] or 0) / 1000 - time.time()
    if login.returncode or three["place"] != "resting" or not 29 * DAY < left < 31 * DAY:
        raise Failed(f"claude auth login ended with {login.returncode}; Claude Bascule sees {three}")


@scenario("A sign-in whose 30 days are over is recognised, and Claude Code moves on, open session included")
def sign_in_over(w):
    w.set(active_poll_seconds=15)
    s = w.ready()
    folder = w.place(w.two)
    w.sign_in_ends(w.two, folder)
    w.run("claude", "mcp", "list", cwd=folder, env={"CLAUDE_CONFIG_DIR": folder})
    left = tokens(folder)
    if left.get("accessToken") or left.get("refreshToken") or left.get("loginEnded") != "time_limit":
        raise Failed(f"Claude Code leaves {left} of a sign-in that is over")
    w.restart_service()
    two = next(a for a in w.state()["accounts"] if a["name"] == "two")
    if two["place"] != "signed_out" or two["ended"] != "time_limit":
        raise Failed(f"Claude Bascule sees {two}")
    # Then the one Claude Code works with, in the middle of a session.
    w.sign_in_ends(w.one, f"{HOME}/.claude")
    s.type("Do the next step.")
    w.wait("the session says its sign-in is over", lambda: s.shows("/login"), 20)
    w.wait("Claude Bascule moves Claude Code to the third account", lambda: w.state().get("active") == "three", 40)
    s.ask("Do it now.", "three")


# ---- Claude Code's commands ------------------------------------------------------------------------------


@scenario("Claude Code refreshes a resting account's tokens when Claude Bascule asks, and keeps the end of its 30 days")
def refresh(w):
    w.sign_in(w.one)
    w.sign_in(w.two)
    folder = w.place(w.two)
    before = tokens(folder)
    w.token_ends(folder)
    w.run("bascule", "refresh", "two")
    after = tokens(folder)
    if after.get("refreshToken") != w.two.refresh() or after.get("refreshTokenExpiresAt") != before["refreshTokenExpiresAt"]:
        raise Failed(f"before {before}, after {after}")
    status = json.loads(w.run("claude", "auth", "status", env={"CLAUDE_CONFIG_DIR": folder}).stdout)
    if not status["loggedIn"] or status["email"] != w.two.email:
        raise Failed(f"claude auth status says {status}")


@scenario("A headless run with the options Claude Bascule publishes pages with has the Artifact tool")
def headless(w):
    w.sign_in(w.one)
    out = w.run("claude", "-p", "Say done.", "--model", "sonnet", "--setting-sources", "project", "--allowedTools",
                "Read,Artifact", "--output-format", "stream-json", "--verbose", "--no-session-persistence",
                env={"CLAUDE_CODE_ARTIFACT": "1"}).stdout
    lines = [json.loads(x) for x in out.splitlines() if x.startswith("{")]
    tools = next((x["tools"] for x in lines if x.get("subtype") == "init"), [])
    if lines[-1].get("subtype") != "success" or "Artifact" not in tools:
        raise Failed(f"it ended with {lines[-1]}, its tools were {tools}")
