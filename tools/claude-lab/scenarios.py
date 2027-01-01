"""What Claude Bascule relies on in Claude Code, one scenario each.

A scenario is a function that gets a fresh computer (sandbox.World) and drives it as a person would. It passes
when it returns; `sandbox.Failed` (raised by `w.wait` and the sessions' own checks) says what did not happen.
Check what a person or the servers see (what a session shows, which account answered, which sign-in is where),
not how the service or the mod go about it, so that a scenario outlives both.

`known=(words, why)` marks a fault whose fix is to come (`why` starts with the finding's name): failing with
`words` in its message is then no failure of the lab. Remove the mark with the fix, or the fault could come back
unseen.
"""

import ctypes
import glob
import json
import os
import shutil
import signal
import time

import browser
from api import DAY, HOUR, Account
from sandbox import HOME, RESUME, ROOT, STATE, WORK, Failed, write

SCENARIOS, LONG, AGAIN = {}, set(), set()


def scenario(title, known=None, long=False, again=False):
    """`long`, for more than a minute: it starts before the others, so that the end does not wait for it alone.
    `again`: a refused request is made again in its turn, as on a user's computer. The others try what is left
    when that cannot be: the session stops, and goes on with a message."""
    def add(f):
        name = f.__name__.replace("_", "-")
        SCENARIOS[name] = title, known, f
        if long:
            LONG.add(name)
        if again:
            AGAIN.add(name)
        return f
    return add


def tokens(folder):
    """The sign-in Claude Code keeps in a folder: `claudeAiOauth`."""
    try:
        return json.load(open(f"{folder}/.credentials.json")).get("claudeAiOauth") or {}
    except FileNotFoundError:
        return {}


def each_in_its_place(w, active, but=()):
    """Every account's sign-in is in one place: Claude Code's own for the active account, its entry for the others
    (`but` those not signed in)."""
    places = {"Claude Code": f"{HOME}/.claude", **{f"{a.name}'s entry": w.place(a) for a in w.accounts}}
    held = {a.name: [p for p, folder in places.items() if tokens(folder).get("refreshToken") == a.refresh()]
            for a in w.accounts if a not in but}
    if held != {a.name: ["Claude Code" if a is active else f"{a.name}'s entry"] for a in w.accounts if a not in but}:
        raise Failed(f"the sign-ins are held by {held}")


def config_names(w, account):
    """Claude Code's config names the account whose sign-in is in place: at once, or when a session let it be."""
    w.wait(f"Claude Code's config names {account.name}", lambda: json.load(open(f"{HOME}/.claude.json"))
           .get("oauthAccount", {}).get("emailAddress") == account.email, 15)


# ---- the mod -----------------------------------------------------------------------------------------


@scenario("Claude Code accepts the mod and the pages' module, and their own tests pass")
def mod_tests(w):
    # One event name this Claude Code does not know and it refuses the whole mod, in silence.
    for mod in ("bascule", "pages"):
        w.run("claude", "plugin", "validate", f"{ROOT}/mod/{mod}")
        w.run("claude", "plugin", "test", cwd=f"{ROOT}/mod/{mod}", timeout=120)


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


# ---- the service ---------------------------------------------------------------------------------------


def services():
    """The service's processes, whoever started them."""
    found = []
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            if b"bascule\0daemon\0" in open(f"/proc/{p}/cmdline", "rb").read():
                found.append(int(p))
        except OSError:
            pass  # it ended meanwhile
    return found


@scenario("No systemd: an open session starts the service that is gone, and it stays when that session leaves", long=True)
def started_by_a_session(w):
    # Claude Code ends what a session's programs started when the session ends, whichever way it ends.
    write(f"{HOME}/.config/autostart/claude-bascule-service.desktop",
          f"[Desktop Entry]\nType=Application\nExec=env PATH={HOME}/.local/bin:/usr/bin:/bin {HOME}/.local/bin/bascule daemon\n")
    w.sign_in(w.one)
    w.start_service()
    w.install_mod()
    for way in ("/exit", "its terminal closes"):
        s = w.open()
        s.ask("Start the task.", "one") if way == "/exit" else s.ask("Another task.", "one")
        w.say("lab", "the service is killed")
        for p in services():
            os.kill(p, signal.SIGKILL)
        # At once after 20 s; not again within the minute when it does not hold.
        w.wait("the session starts the service again", w.state, 120)
        w.wait("it is connected again", s.info, 30)
        there = services()
        w.say("lab", f"{s.name} leaves: {way}")
        s.type("/exit") if way == "/exit" else w.tmux("kill-window", "-t", f"lab:{s.name}")
        time.sleep(12)
        if services() != there or not w.state():
            raise Failed(f"the service left with the session that started it ({way})")
    w.open().ask("Is it still there?", "one")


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


def takes_fable(s):
    s.write("/model fable", enter=True)
    time.sleep(3)
    if s.info()["status"] != "idle":
        s.key("Enter")  # Claude Code asks first, in a conversation under way
    s.rests()


@scenario("The person takes another model, and its week is over here: the session goes on where that model has room")
def model_changed(w):
    s = w.ready()
    w.one.limit_model("fable", 3 * DAY)
    takes_fable(s)
    s.refused("Do the next step.", "one")
    s.goes_on("two")


@scenario("A model's week is over on every account: its session goes on with the first one back, and another model's is not held")
def model_everywhere(w):
    s, other = w.ready(), w.open()
    other.ask("Another task.", "one")
    takes_fable(s)
    w.two.limit_model("fable", 4 * DAY)
    w.three.limit_model("fable", 90)
    w.restart_service()
    w.one.limit_model("fable", 3 * DAY)
    s.refused("Do the next step.", "one")
    w.api.trouble = "throttled"
    other.type("Go further.")
    w.wait("the other one is refused for a moment", lambda: w.api.prompts("Go further.", ok=False), 30)
    w.api.trouble = None
    w.wait("it goes on where it is", lambda: w.api.prompts(RESUME, "one", ok=True), 60)
    w.wait("the first one goes on on the account that is back", lambda: w.api.prompts(RESUME, "three", ok=True), 150)


@scenario("Two accounts whose week resets at the same minute, the second one out just after the switch: it goes on on the third")
def same_reset(w):
    s = w.ready()
    w.one.limit("seven_day", 3 * DAY)
    w.two.resets["seven_day"] = w.one.resets["seven_day"]
    s.refused("Do the next step.", "one")
    s.goes_on("two")
    w.two.used["seven_day"] = 100
    s.refused("And the one after.", "two")
    w.wait("it goes on on the third account", lambda: w.api.prompts(RESUME, "three", ok=True), 40)
    if w.api.prompts(RESUME, "two", ok=False):
        raise Failed("the message went to the account that is out first")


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


@scenario("Escape twice takes a waiting conversation back to before the refused prompt: nothing is sent into it")
def rewound(w):
    s = waits(w)
    takes_back(s, "hit your weekly limit")
    two_is_back(w)
    # The prompt is back in the box: nobody types for 20 s, then the message would go.
    nothing_goes(w, 45)


def takes_back(s, ends):
    """The person takes the conversation back to before its last prompt, which ended on these words."""
    for _ in range(3):
        s.key("Escape")
        time.sleep(0.3)
        s.key("Escape")
        time.sleep(2)
        s.key("Up")
        time.sleep(0.5)
        s.key("Enter")
        time.sleep(2)
        if s.info()["status"] != "idle":
            s.key("Enter")  # what to restore: the conversation
        s.rests()
        if not s.shows(ends):
            return
        # A busy computer took « Up » after « Enter »: the list closed on where the conversation is. They do it again.
    raise Failed("the conversation was not taken back")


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


# ---- offered resets ------------------------------------------------------------------------------------


def shows_resets(w):
    """The servers show Claude Code the resets they offer (`/limit-reset`, the usage-limit menu)."""
    w.api.flags["tengu_cedar_ember"] = {"enabled": True}


def limit_reset(w, s):
    """The person uses the offered reset in Claude Code, and confirms."""
    s.type("/limit-reset")
    w.wait("Claude Code asks whether to use the reset", lambda: s.shows("Yes, use my weekly reset"), 20)
    before = len(w.api.resets())
    s.key("Enter")
    return w.wait("Claude Code asks Anthropic for it", lambda: w.api.resets()[before:], 20)[0]


@scenario("/limit-reset in Claude Code and `bascule reset` send the same request; asked for again, both send the id they had")
def offered_reset(w):
    shows_resets(w)
    s = w.ready()
    w.one.offer(left=2)
    w.two.offer(left=2)
    # Claude Code: the first one is used and its answer lost, the second one says so.
    w.api.claims = ["lost"]
    first = limit_reset(w, s)
    w.wait("Claude Code does not know", lambda: s.shows("Couldn't confirm the reset went through"), 40)
    again = limit_reset(w, s)
    w.wait("Claude Code knows", lambda: s.shows("Your earlier reset went through after all"), 40)
    # Claude Bascule: the first one is not used, and nobody says so; then the same request.
    w.api.claims = ["down"]
    w.call("reread", {})
    w.run("bascule", "reset", "two", "--yes")
    ours = w.api.resets()[2:]
    if [a.offers[0]["resets_left"] for a in (w.one, w.two)] != [1, 1]:
        raise Failed(f"one reset each: {w.one.offers} {w.two.offers}")
    if len(ours) != 2 or ours[0]["body"] != ours[1]["body"] or first["body"] != again["body"]:
        raise Failed(f"another id: {[c['body'] for c in w.api.resets()]}")
    # Whose and which one aside, it is one request.
    shape = lambda c, a: (c["method"], c["path"].replace(a.org, "ORG"), c["headers"],
                          {k: "ID" if k == "request_id" else v.replace(a.name, "NAME") for k, v in c["body"].items()},
                          [len(x) for x in c["body"]["request_id"].split("-")])
    if shape(first, w.one) != shape(ours[0], w.two):
        raise Failed(f"Claude Code sends {shape(first, w.one)}, Claude Bascule {shape(ours[0], w.two)}")


@scenario("« When no account has quota left »: the reset offered to a resting account is used by itself, the stopped session goes on there")
def reset_by_itself(w):
    w.set(use_resets="none_left")
    s = w.ready()
    w.two.limit("seven_day", 3 * DAY)
    w.two.offer(at_limit=True)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()  # it reads every account's quotas again: only the first is left
    if w.api.resets():
        raise Failed("a reset was used while an account had room")
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    s.goes_on("two")
    if [c["account"] for c in w.api.resets()] != ["two"] or w.two.offers[0]["resets_left"]:
        raise Failed(f"one reset, of two: {w.api.resets()}")
    each_in_its_place(w, w.two)


@scenario("The account in use has its reset used at a five-hour limit: the session goes on at once, and not once more at the time its limit was to end")
def reset_before_its_time(w):
    s = w.ready()
    w.two.limit("seven_day", 3 * DAY)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()
    w.one.offer(("five_hour", "seven_day"))
    w.one.limit("five_hour", 100)  # Claude Code sets itself to go on then, 50 to 93 s later
    ends = w.one.resets["five_hour"]
    s.refused("Do the next step.", "one")
    w.call("reread", {})
    w.run("bascule", "reset", "one", "--yes")
    s.goes_on("one")
    sent = len(w.api.prompts(""))
    time.sleep(max(0, ends + 110 - time.time()))
    if len(w.api.prompts("")) != sent:
        raise Failed(f"Claude Code went on once more: {w.api.prompts('')[sent:]}")


@scenario("The service is killed while Anthropic uses a reset: the next one finds out, uses no other, and the session goes on")
def killed_in_a_reset(w):
    w.set(use_resets="at_limit")
    s = w.ready()
    w.one.offer(left=2)
    w.api.claims = ["held"]
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    w.wait("the reset is asked for", w.api.resets, 30)
    w.restart_service()
    s.goes_on("one", 60)
    if len(w.api.resets()) != 1 or w.one.offers[0]["resets_left"] != 1:
        raise Failed(f"more than one reset: {w.api.resets()}")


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


@scenario("The agents use a model whose week is over here, and their session does not: a switch, their next run works, the session goes on")
def agents_on_another_model(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Agent"], "defaultMode": "default"}})
    s = w.ready()
    w.one.limit_model("fable", 3 * DAY)
    w.api.agents, w.api.agents_model = 3, "fable"
    s.type("Start the agents.")
    w.wait("the agents are refused", lambda: len(w.api.prompts("Agent work number", "one", ok=False)) == 3, 30)
    w.wait("Claude Code is on the second account", lambda: w.state()["active"] == "two", 20)
    s.rests()
    w.api.agents = 3
    s.type("Start them again.")
    w.wait("they work there", lambda: len(w.api.prompts("Agent work number", "two", ok=True)) == 3, 30)
    s.rests()
    s.ask("And the next step.", "two")
    nobody_else_is_out(w, "one")
    if w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went to a session no limit stopped")


@scenario("A workflow's agents meet the limit while their session waits: a switch, the next ones work there, nothing is sent to the session")
def workflow(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Workflow"], "defaultMode": "default"}})
    s = w.ready()
    script = """export const meta = { name: 'parts', description: 'Eight parts, one after the other' }
for (let n = 0; n < 8; n++) await agent(`Workflow part ${n}.`)
"""
    w.api.acts["Start the workflow."], w.api.slow = ("Workflow", {"script": script}), 2
    s.type("Start the workflow.")
    w.wait("its second agent is at work", lambda: w.api.prompts("Workflow part 1."), 60)
    w.one.limit("seven_day", 3 * DAY)
    w.wait("an agent is refused", lambda: w.api.prompts("Workflow part", "one", ok=False), 30)
    w.wait("the last one works on the second account", lambda: w.api.prompts("Workflow part 7.", "two", ok=True), 60)
    w.wait("the session is told of its end", lambda: any("<task-notification>" in c.get("told", "") and c["account"] == "two" for c in list(w.api.calls)), 30)
    s.rests()
    s.ask("And the next step.", "two")
    nobody_else_is_out(w, "one")
    if w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went to a session no limit stopped")


@scenario("An agent of a team, a command and an agent end while a limit holds their session: it goes on by itself, whatever they say meanwhile", long=True)
def said_meanwhile(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Agent", "Bash"], "defaultMode": "default"},
                                            "env": {"CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS": "1"}, "teammateMode": "in-process"})
    s = w.ready()
    w.two.limit("five_hour", 4 * HOUR)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()  # it reads every account's quotas again: only the first is left
    pause = lambda n: ("Bash", {"command": f"sleep {n}", "description": "wait"})
    agent = lambda n, **more: ("Agent", {"description": f"part {n}", "prompt": f"Agent work number {n}.", **more})
    w.api.acts |= {
        "the command": ("Bash", {**pause(12)[1], "run_in_background": True}), "Agent work number 7.": pause(16), "Agent work number 8.": pause(20),
        "the reviewer": agent(7, name="reviewer"), "the agent": agent(8, run_in_background=True),
    }
    s.type("Start the command, the reviewer and the agent.")
    w.wait("the agents are at work", lambda: all(w.api.prompts(f"Agent work number {n}.", "one", ok=True) for n in (7, 8)), 30)
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    said = lambda: [r for r in s.rows() if r["type"] == "user" and any(x in str(r["message"]["content"]) for x in ("<teammate-message", "<task-notification"))]
    time.sleep(30)
    for r in said():
        w.say("lab", f"written down: {str(r['message']['content'])[:90]!r}, {'no turn' if r.get('queueTranscriptOnly') else 'a turn'}, {r.get('origin')}, {r.get('rowSource')}")
    if not any(r.get("queueTranscriptOnly") for r in said()):
        raise Failed("nothing was written down without a turn: this no longer tries what it is for")
    two_is_back(w)
    s.goes_on("two", 50)


@scenario("The session keeps its sign-in for 30 seconds after a switch, as on macOS: only the first account is out")
def old_sign_in(w):
    s = w.ready()
    w.api.keeps = 30
    s.ask("And this one.", "one")
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    w.wait("it goes on", lambda: w.api.prompts(RESUME, "two", ok=True), 120)
    nobody_else_is_out(w, "one")


@scenario("The API is down for minutes right after the switch: the session is tried again until Claude answers", long=True)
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


def fails_there(w, trouble):
    """The first turn on the new account fails. Claude Code comes to its usage-limit menu half a second after the
    refusal, about when Claude Bascule's message does: behind it, the menu opens once that turn failed (4 times in 10
    where nothing answers it)."""
    write(f"{HOME}/.claude/settings.json", {"env": {"CLAUDE_CODE_MAX_RETRIES": "1"}})
    s = w.ready()
    w.one.limit("seven_day", 3 * DAY)
    w.two.trouble = trouble
    s.refused("Do the next step.", "one")
    w.wait("the turn on the new account fails", lambda: any(kind == "resume.retry" for _, kind, _ in w.journal()), 60)
    time.sleep(4)
    if s.open_dialog():
        raise Failed(f"the session is held by « {s.open_dialog()} »")
    w.two.trouble = None
    w.wait("it goes on once that is over", lambda: w.api.prompts(RESUME, "two", ok=True), 90)
    s.rests()


@scenario("The API is overloaded as the session goes on (529): no menu holds it, and it goes on")
def after_overloaded(w):
    fails_there(w, "overloaded")


@scenario("The API fails as the session goes on (500): the same")
def after_an_error(w):
    fails_there(w, "broken")


@scenario("The network is lost as the session goes on: the same")
def after_no_network(w):
    fails_there(w, "cut")


@scenario("The sign-in is refused for a moment as the session goes on (401, tokens being renewed): the same")
def after_a_refused_sign_in(w):
    fails_there(w, "expired")


# ---- a turn the API failed, with no limit -----------------------------------------------------------------


def one_message(s):
    """Claude Bascule sent one, however many requests Claude Code made of it."""
    def sent():
        rows = []
        for f in glob.glob(f"{HOME}/.claude/projects/*/{s.id}.jsonl"):
            rows += [json.loads(line) for line in open(f).read().split("\n")[:-1]]  # without a line it is writing
        return [r for r in rows if (r.get("origin") or {}).get("name") == "bascule"]
    # Claude Code can write it a moment after the server answered it.
    s.world.wait(f"a message for {s.name} is in its transcript", sent, 10)
    if len(sent()) != 1:
        raise Failed(f"{len(sent())} messages went out")


def gives_up(w, s):
    """Claude Code tried again by itself, for about three minutes."""
    w.wait("the turn fails for good", lambda: s.shows("API Error") and (s.info() or {}).get("status") == "idle", 240)


def quick_to_give_up():
    write(f"{HOME}/.claude/settings.json", {"env": {"CLAUDE_CODE_MAX_RETRIES": "1"}})


@scenario("The API is overloaded for five minutes (529): the session goes on by itself, with one message", long=True)
def a_storm(w):
    s = w.ready()
    w.api.trouble, began = "overloaded", time.time()
    s.type("Do the next step.")
    gives_up(w, s)
    w.wait("the message goes", lambda: w.api.prompts(RESUME), 40)
    time.sleep(max(0, began + 300 - time.time()))
    w.api.trouble = None
    w.wait("Claude answers", lambda: w.api.prompts(RESUME, "one", ok=True), 60)
    s.rests()
    one_message(s)
    nobody_else_is_out(w)


@scenario("The network goes in the middle of an answer, for longer than Claude Code tries by itself: the session goes on once it is back", long=True)
def no_network(w):
    w.set(active_poll_seconds=30)
    s = w.ready()
    w.api.slow = 4
    s.type("Do the next step.")
    time.sleep(2)
    w.api.trouble = "cut"
    gives_up(w, s)
    time.sleep(40)
    if w.api.prompts(RESUME):
        raise Failed("a message went out while nobody could answer")
    w.api.trouble, w.api.slow = None, 0
    w.wait("Claude answers", lambda: w.api.prompts(RESUME, "one", ok=True), 90)
    s.rests()
    one_message(s)


@scenario("The computer sleeps in the middle of an answer and wakes up with no network for a few seconds: the session goes on by itself", long=True)
def asleep(w):
    quick_to_give_up()  # by itself, it would try for longer than these seconds
    s = w.ready()
    w.api.slow = 5
    s.type("Do the next step.")
    time.sleep(2)
    with s.stopped():
        w.service.send_signal(signal.SIGSTOP)
        w.api.trouble = "cut"
        time.sleep(45)
        w.service.send_signal(signal.SIGCONT)
    gives_up(w, s)
    w.api.trouble, w.api.slow = None, 0
    s.goes_on("one", 60)


def at_work(w, s):
    """A turn that has begun to work: a command runs."""
    w.api.acts = {"Do the next step.": ("Bash", {"command": "sleep 5"})}
    s.type("Do the next step.")
    w.wait("a command runs", lambda: w.api.prompts("Do the next step.", "one", ok=True), 30)


@scenario("The sign-in ends in the middle of a turn, with another account free: Claude Code moves on, and the session goes on by itself")
def sign_in_ends_at_work(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Bash"], "defaultMode": "default"}})
    s = w.ready()
    at_work(w, s)
    w.sign_in_ends(w.one, f"{HOME}/.claude")
    w.wait("the session says its sign-in is over", lambda: s.shows("/login"), 30)
    s.goes_on("two")
    each_in_its_place(w, w.two, but=[w.one])


@scenario("The sign-in ends in the middle of a turn, with no other account: the session waits, and goes on once the person signed in again", long=True)
def sign_in_ends_alone(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Bash"], "defaultMode": "default"}})
    w.sign_in(w.one)
    w.start_service()
    w.install_mod()
    s = w.open()
    s.ask("Start the task.", "one")
    at_work(w, s)
    w.sign_in_ends(w.one, f"{HOME}/.claude")
    w.wait("the session says its sign-in is over", lambda: s.shows("/login"), 30)
    nothing_goes(w, 40)
    if [state for _, state in on_the_list(w)] != ["waiting"]:
        raise Failed(f"the list says {on_the_list(w)}")
    w.sign_in(w.one)
    s.goes_on("one", 90)


def out_for_its_plan(w, account):
    """The window says that this account is left out for its plan."""
    return next(a for a in w.state()["accounts"] if a["name"] == account.name)["no_plan"]


@scenario("A payment is late on the account in use (403): the session goes on with another one, nobody goes back there, and all works again once it is paid",
          long=True)
def payment_late(w):
    s = w.ready()
    w.one.plan = "past_due"
    s.type("Do the next step.")
    w.wait("Claude Code says that it cannot use the plan", lambda: s.shows("use your Claude subscription"), 30)
    s.goes_on("two")
    one_message(s)
    each_in_its_place(w, w.two)
    if not out_for_its_plan(w, w.one):
        raise Failed("the window does not say why the first account is left out")
    # The others are full in their turn: the account with room is the one nobody can use.
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()
    w.two.limit("seven_day", 3 * DAY)
    before = len(w.api.prompts("", "one"))
    s.refused("And the one after.", "two")
    s.rests()
    time.sleep(25)
    if len(w.api.prompts("", "one")) != before:
        raise Failed("the session went back to the account whose payment is late")
    w.one.plan = "active"
    w.restart_service()  # it asks its profile at once, not in five minutes
    w.wait("it goes on there once it is paid", lambda: w.api.prompts(RESUME, "one", ok=True), 60)
    s.rests()
    if out_for_its_plan(w, w.one):
        raise Failed("the account is still left out")


@scenario("A limit sends the session to an account whose plan has ended: it goes on on the third one")
def limit_to_an_ended_plan(w):
    s = w.ready()
    w.two.plan = "canceled"
    w.one.limit("five_hour", 2 * HOUR)
    s.refused("Do the next step.", "one")
    w.wait("it goes on on the third account", lambda: w.api.prompts(RESUME, "three", ok=True), 90)
    s.rests()
    each_in_its_place(w, w.three)
    if not out_for_its_plan(w, w.two):
        raise Failed("the window does not say why the second account is left out")


@scenario("A payment is late as a workflow runs: its next agents work on another account, and nothing is sent to its session")
def workflow_without_a_plan(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Workflow"], "defaultMode": "default"}})
    s = w.ready()
    script = """export const meta = { name: 'parts', description: 'Twelve parts, one after the other' }
for (let n = 0; n < 12; n++) await agent(`Workflow part ${n}.`)
"""
    w.api.acts["Start the workflow."], w.api.slow = ("Workflow", {"script": script}), 2
    s.type("Start the workflow.")
    w.wait("its second agent is at work", lambda: w.api.prompts("Workflow part 1."), 60)
    w.one.plan = "past_due"
    w.wait("an agent is refused", lambda: w.api.prompts("Workflow part", "one", ok=False), 30)
    w.wait("the last one works on the second account", lambda: w.api.prompts("Workflow part 11.", "two", ok=True), 60)
    s.rests()
    s.ask("And the next step.", "two")
    if w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went to a session nothing stopped")


@scenario("One request is refused though the account's plan is active: nobody is moved to accounts at their limit, and the session goes on where it is", long=True)
def refused_once(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Bash"], "defaultMode": "default"}})
    s, other = w.ready(), w.open()
    w.two.limit("five_hour", 4 * HOUR)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()  # it reads every account's quotas again: only the first has room
    w.api.acts = {"Work for long.": ("Bash", {"command": "sleep 30"})}
    other.type("Work for long.")
    w.wait("the other session works", lambda: w.api.prompts("Work for long.", "one", ok=True), 30)
    time.sleep(15)  # its numbers are no news any more
    fine = w.one.profile()
    w.one.profile, w.one.plan = lambda: fine, "refused once"
    s.type("Do the next step.")
    w.wait("it is refused", lambda: w.api.prompts("Do the next step.", "one", ok=False), 30)
    w.one.plan = "active"
    s.goes_on("one")
    other.rests()
    if any(kind in ("switch", "plan.refused") for _, kind, _ in w.journal()):
        raise Failed("the account was left for one refusal")


@scenario("A session has a token of its own in its shell, whose plan ends: it is left alone, and no account is", long=True)
def a_token_of_its_own(w):
    s = w.ready()
    four = Account("four", "7", 20)
    four.resets = {"five_hour": time.time() + HOUR, "seven_day": time.time() + 6 * DAY}  # its own, as each account's
    w.api.accounts = [*w.accounts, four]
    w.tmux("set-environment", "-g", "CLAUDE_CODE_OAUTH_TOKEN", four.access())
    own = w.open()
    own.ask("Start mine.", "four")
    own.ask("Go on with mine.", "four")
    four.plan = "canceled"
    own.type("Once more with mine.")
    w.wait("it is refused", lambda: own.shows("use your Claude subscription"), 30)
    s.ask("Do the next step.", "one")
    time.sleep(70)  # a second try would come after a quarter of a minute, a third after a minute
    if w.api.prompts(RESUME) or any(kind in ("switch", "plan.refused") for _, kind, _ in w.journal()):
        raise Failed("a sign-in that is no account's was taken for one")


@scenario("The conversation is full as the plan is refused: what makes it shorter fails, and it goes on with another account")
def full_without_a_plan(w):
    s = w.ready()
    s.ask("A second step.", "one")
    w.api.tokens = 995_000
    s.ask("A third step.", "one")
    w.api.tokens, w.one.plan = 10, "canceled"
    s.type("Do the next step.")
    s.goes_on("two", 60)


@scenario("In an outage, a turn the person stopped and a session that had finished are left alone")
def not_cut(w):
    s, other = w.ready(), w.open()
    other.ask("Another task.", "one")
    w.api.trouble = "overloaded"
    s.type("Do the next step.")
    w.wait("Claude Code tries again", lambda: len(w.api.prompts("Do the next step.", ok=False)) >= 3, 30)
    s.escape()
    s.rests()
    w.api.trouble = None
    nothing_goes(w, 30)
    if on_the_list(w):
        raise Failed(f"the list says {on_the_list(w)}")


def cut(w, s=None):
    """A session at work that an outage cuts."""
    quick_to_give_up()
    s = s or w.ready()
    w.api.trouble = "overloaded"
    s.type("Do the next step.")
    gives_up(w, s)
    return s


@scenario("Escape twice takes a conversation back to before the prompt an outage cut: nothing is sent into it")
def rewound_after_a_cut(w):
    s = cut(w)
    w.api.trouble = None
    takes_back(s, "API Error")
    nothing_goes(w, 45)


@scenario("A session an outage cut is closed, then opened again with --resume: it goes on there")
def cut_opened_again(w):
    s = cut(w)
    s.close()
    s = w.open(resume=s)
    s.rests()
    w.api.trouble = None
    s.goes_on("one", 60)


@scenario("A conversation an outage cut is opened with /resume in a session that worked on something else: it goes on there")
def cut_opened_inside(w):
    quick_to_give_up()
    s, other = w.ready(), w.open()
    other.ask("Another task.", "one")
    cut(w, s)
    s.close()
    other.type("/resume " + s.id)
    w.wait("it shows the conversation", lambda: other.shows("Do the next step."), 20)
    other.rests()
    w.api.trouble = None
    other.goes_on("one", 60)


@scenario("A session an outage cut is moved to the background (the agents view): it goes on there")
def cut_to_the_background(w):
    s = cut(w)
    s.key("Left")
    w.wait("the other process has it", lambda: [e for e in w.state()["resume"] if not e["session"].startswith(s.id)], 40)
    w.api.trouble = None
    w.wait("it goes on", lambda: w.api.prompts(RESUME, "one", ok=True), 90)


@scenario("Dismissed while Claude Code still tries by itself: nothing more is sent, though that try fails after", long=True)
def dismissed_in_an_outage(w):
    write(f"{HOME}/.claude/settings.json", {"env": {"CLAUDE_CODE_MAX_RETRIES": "5"}})
    s = w.ready()
    w.api.trouble = "overloaded"
    s.type("Do the next step.")
    gives_up(w, s)
    w.wait("the message goes", lambda: w.api.prompts(RESUME), 40)
    time.sleep(3)
    w.call("resume.dismiss", {"sessions": [s.info()["session"]]})
    w.say("lab", "the person dismisses it")
    gives_up(w, s)
    time.sleep(30)
    one_message(s)
    if on_the_list(w):
        raise Failed(f"the list says {on_the_list(w)}")


@scenario("Claude's answer is refused in the middle (the output filter): it would be again, and nothing is sent")
def filtered(w):
    s = w.ready()
    w.api.trouble = "filtered"
    s.type("Do the next step.")
    gives_up(w, s)
    nothing_goes(w)
    if on_the_list(w):
        raise Failed(f"the list says {on_the_list(w)}")


@scenario("An outage cuts the turn, and the API then refuses the conversation for good (400): one message, and the person is told")
def refused_behind_an_outage(w):
    s = cut(w)
    w.api.trouble = "refused"
    w.wait("it is given up", lambda: [state for _, state in on_the_list(w)] == ["failed"], 60)
    time.sleep(20)
    one_message(s)


@scenario("The person stops a command, then one in the background ends while the API is down: the session is left to them", long=True)
def stopped_in_an_outage(w):
    write(f"{HOME}/.claude/settings.json",
          {"permissions": {"allow": ["Bash"], "defaultMode": "default"}, "env": {"CLAUDE_CODE_MAX_RETRIES": "1"}})
    s = w.ready()
    w.api.acts = {"Start the server.": ("Bash", {"command": "sleep 25", "run_in_background": True}),
                  "Delete the old files.": ("Bash", {"command": "tail -f /dev/null"})}
    s.type("Start the server.")
    w.wait("it runs", lambda: w.api.prompts("Start the server.", "one", ok=True), 30)
    s.rests()
    s.type("Delete the old files.")
    w.wait("the command runs", lambda: w.api.prompts("Delete the old files.", "one", ok=True), 30)
    time.sleep(2)
    s.escape()
    s.rests()
    w.api.trouble = "overloaded"
    w.wait("a turn of Claude Code's own fails", lambda: s.shows("API Error"), 60)
    w.api.trouble = None
    w.wait("the service took it for a cut", lambda: any(k == "resume.cut" for _, k, _ in w.journal()), 20)
    w.wait("it is off the list", lambda: not on_the_list(w), 60)
    nothing_goes(w, 10)


@scenario("A key of its shell's is refused in a session: no account has to do with it, and nothing is sent")
def own_key(w):
    quick_to_give_up()
    w.ready()
    key = "sk-lab-0123456789-0123456789-0123456789"
    config = json.load(open(f"{HOME}/.claude.json"))
    config["customApiKeyResponses"] = {"approved": [key[-20:]], "rejected": []}
    write(f"{HOME}/.claude.json", config)
    w.tmux("set-environment", "-g", "ANTHROPIC_API_KEY", key)
    s = w.open()
    s.type("Do the next step.")
    w.wait("the key is refused", lambda: s.shows("401"), 30)
    nothing_goes(w)
    if on_the_list(w):
        raise Failed(f"the list says {on_the_list(w)}")


@scenario("Four sessions the network left: once it is back they go on one after the other, with one message each", long=True)
def many_sessions_back(w):
    quick_to_give_up()
    w.set(active_poll_seconds=30)
    all = [w.ready()]
    for n in range(3):
        all.append(w.open())
        all[-1].ask(f"Task {n}.", "one")
    w.api.trouble = "cut"
    for s in all:
        s.type("Do the next step.")
    w.wait("every one is cut", lambda: len(on_the_list(w)) == 4, 60)
    time.sleep(25)
    if w.api.prompts(RESUME):
        raise Failed("a message went out while nobody could answer")
    w.api.trouble = None
    w.wait("they go on", lambda: len(w.api.prompts(RESUME, "one", ok=True)) == 4, 90)
    at = sorted(c["at"] for c in w.api.prompts(RESUME))
    if len(at) != 4 or min(b - a for a, b in zip(at, at[1:])) < 0.8:
        raise Failed(f"they went {[round(t - at[0], 1) for t in at]} s after the first")
    for s in all:
        s.rests()
        one_message(s)


@scenario("The person opens the usage-limit menu by hand while the session waits: it opens, and the session goes on once it is closed")
def menu_by_hand(w):
    s = waits(w)
    s.write("/rate-limit-options", enter=True)
    w.wait("the menu opens", s.open_dialog, 10)
    two_is_back(w)
    nothing_goes(w, 8)
    s.escape()
    s.goes_on("two", 50)


# ---- quotas --------------------------------------------------------------------------------------------


@scenario("The five hours fill up as a session works: Claude Code changes account before the limit, and no prompt is refused")
def before_the_limit(w):
    s = w.ready()
    w.one.used["five_hour"], w.one.cost = 88, 1
    w.restart_service()  # it read 88 %; from then on only the session tells how it goes, for five minutes
    for i in range(12):
        text = f"Step {i}."
        s.type(text)
        w.wait(f"« {text} » is answered", lambda: w.api.prompts(text, ok=True), 30)
        s.rests()
        # A step of real work takes minutes: the service has time to look at what it said.
        seen = time.time() + 1
        w.wait("the service had a turn since", lambda: w.state()["at"] / 1000 > seen + 1, 30)
        if w.state()["active"] == "two":
            break
    else:
        raise Failed("Claude Code is still on the first account")
    s.ask("And the next one.", "two")
    refused = [c["text"] for c in w.api.prompts("Step", ok=False)]
    if refused:
        raise Failed(f"refused: {refused}")
    if not [d for _, kind, d in w.journal() if kind == "switch" and str(d.get("reason", "")).startswith("anticipate")]:
        raise Failed("no switch before the limit in the journal")
    each_in_its_place(w, w.two)


@scenario("Anthropic refuses a resting account's token before its time and takes the other's: Claude Code renews it, and its quotas are read again")
def refused_token(w):
    w.sign_in(w.one)
    w.sign_in(w.two)
    w.two.retired = w.two.access()
    w.start_service()
    two = lambda: next(a for a in w.state()["accounts"] if a["name"] == "two")
    refused = lambda: "refused" in (two()["usage_error"] or "")
    w.wait("the second account is refused", refused, 60)
    w.call("reread", {})
    if w.two.serial != 2:
        raise Failed("a new token was asked for before the other account's was taken")
    w.call("reread", {})
    w.wait("the second account's quotas are read with a new token", lambda: two()["usage"] and not two()["usage_error"], 60)
    if w.two.serial != 3:  # its sign-in, then this one
        raise Failed(f"{w.two.serial - 2} new tokens were asked for")
    if tokens(w.place(w.two)).get("refreshToken") != w.two.refresh():
        raise Failed("the new tokens are not in the second account's entry")
    # The whole sign-in is refused: known as over, not read again and again.
    w.two.over = True
    w.restart_service()
    w.wait("the second account is refused again", refused, 60)
    w.call("reread", {})
    w.call("reread", {})
    w.wait("the second account is signed out", lambda: two()["place"] == "signed_out", 60)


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


@scenario("Two switches in a row, with a session that writes Claude Code's config from an older copy: no sign-in is lost")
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


@scenario("A switch while Claude Code waits for new tokens leaves them time to arrive: no sign-in is lost")
def switch_in_a_refresh(w):
    s = w.ready()
    w.token_ends(f"{HOME}/.claude")
    before, w.one.slow = w.one.serial, 3
    s.type("Do the next step.")
    w.wait("Claude Code asks for new tokens", lambda: w.one.serial > before, 20)
    w.run("bascule", "switch", "two", "--yes")
    w.wait("the prompt is answered", lambda: w.api.prompts("Do the next step.", ok=True), 40)
    each_in_its_place(w, w.two)


@scenario("The computer does not run a session for 16 s in the middle of its renewal: a switch leaves it its lock")
def stalled_in_a_refresh(w):
    s = w.ready()
    w.set(auto_switch=False, active_poll_seconds=3600)
    # Twice: the time a Claude Code gives its first lock is not like the others'.
    for prompt in ("Do the next step.", "And the one after."):
        w.token_ends(f"{HOME}/.claude")
        before, w.one.slow = w.one.serial, 2
        s.type(prompt)
        w.wait("Claude Code asks for new tokens", lambda: w.one.serial > before, 30)
        if prompt.startswith("Do"):
            w.wait("the prompt is answered", lambda: w.api.prompts(prompt, ok=True), 40)
            s.rests()
    with s.stopped():
        switch = w.start("bascule", "switch", "two", "--yes")
        time.sleep(16)
    switch.wait(60)
    w.wait("the prompt is answered", lambda: w.api.prompts(prompt, ok=True), 40)
    each_in_its_place(w, w.two)


@scenario("A session is killed while it waits for new tokens: the lock it left holds up no switch")
def killed_in_a_refresh(w):
    s = w.ready()
    w.set(active_poll_seconds=3600)
    for _ in range(16):  # as on a real computer: where fewer programs show, one that does not may be alive
        w.start("sleep", "infinity")
    w.token_ends(f"{HOME}/.claude")
    before, w.one.slow = w.one.serial, 60
    s.type("Do the next step.")
    w.wait("Claude Code asks for new tokens", lambda: w.one.serial > before, 20)
    s.kill()
    asked = time.time()
    w.run("bascule", "switch", "two", "--yes")
    if time.time() - asked > 30:  # 7.5 s without a move, then the switch, on a slow disk at times; it was 70 s
        raise Failed(f"the switch waited {time.time() - asked:.0f} s for a session that is no more")
    each_in_its_place(w, w.two, but=[w.one])  # its new tokens went with the session
    w.open().ask("Go on.", "two")


@scenario("A limit while a slow server gives the next account its new tokens: the session goes on with a third one instead")
def limit_while_the_next_is_renewed(w):
    s = w.ready()
    w.set(auto_send=True, active_poll_seconds=3600)
    folder = w.place(w.two)
    w.token_ends(folder)
    before, w.two.slow = w.two.serial, 25
    w.start("claude", "mcp", "get", "claude-bascule-none", cwd=folder, env={"CLAUDE_CONFIG_DIR": folder})
    w.wait("Claude Code asks for two's new tokens", lambda: w.two.serial > before, 30)
    w.one.limit("five_hour", 2 * HOUR)
    s.refused("Do the next step.", "one")
    s.goes_on("three", 30)
    if tokens(folder).get("refreshToken") == w.two.refresh():
        raise Failed("the lab is blind: two's new tokens had arrived already")
    w.wait("two's new tokens are in place", lambda: tokens(folder).get("refreshToken") == w.two.refresh(), 30)
    each_in_its_place(w, w.three)


@scenario("Switches 100 ms apart under a session at work, five times: every sign-in in its place, the session on the last")
def switches_under_a_session(w):
    s, active = w.ready(), w.one
    w.set(auto_switch=False)
    for i in range(5):
        passing, last = (a for a in w.accounts if a is not active)
        s.type(f"Step {i}.")  # its turn writes Claude Code's config, around the switches
        w.run("bascule", "switch", passing.name, "--yes")
        time.sleep(0.1)
        w.run("bascule", "switch", last.name, "--yes")
        each_in_its_place(w, last)
        s.ask(f"Step {i}, second half.", last.name)
        config_names(w, last)
        each_in_its_place(w, last)
        active = last


@scenario("A second switch a few seconds after the first: nothing puts the first one's name back over the second one's sign-in")
def switch_again_soon(w):
    for a in w.accounts:
        w.sign_in(a)
    w.start_service()
    w.set(auto_switch=False)
    w.run("bascule", "switch", "two", "--yes")
    time.sleep(5)
    w.run("bascule", "switch", "three", "--yes")
    config_names(w, w.three)
    end = time.time() + 9  # what the first switch still had to look at came within these seconds
    while time.time() < end:
        config_names(w, w.three)
        time.sleep(0.3)
        if json.load(open(f"{HOME}/.claude.json"))["oauthAccount"]["emailAddress"] != w.three.email:
            raise Failed("Claude Code's config names the first switch's account again")
    w.run("bascule", "switch", "one", "--yes")
    each_in_its_place(w, w.one)


@scenario("The service is killed in the middle of switches: the next start finds every sign-in, and frees Claude Code's locks")
def killed_in_a_switch(w):
    s = w.ready()
    w.set(auto_switch=False)
    for i in range(8):
        to = next(a for a in w.accounts if a.name != w.state()["active"])
        asked = w.start("bascule", "switch", to.name, "--yes")
        time.sleep(0.005 * (i + 1))
        w.service.kill()
        w.service.wait()
        asked.wait()
        w.start_service()
        active = next(a for a in w.accounts if a.name == w.state()["active"])
        # One left behind stops every session's refresh for a minute.
        w.wait("no lock is left", lambda: not [f for f in os.listdir(f"{HOME}/.claude") if f.endswith(".lock")], 25)
        each_in_its_place(w, active)
        config_names(w, active)
    w.wait("the session is connected again", s.info, 60)
    s.ask("Do the next step.", active.name)


@scenario("~/.claude.json is a link, as with dotfiles kept in a repository: a switch says so and touches nothing")
def linked_config(w):
    # Claude Bascule writes through no link: without its approvals in there, a switch would leave every open session
    # on « This session belongs to another account ».
    config = f"{HOME}/.claude.json"
    os.rename(config, f"{HOME}/dotfiles.json")
    os.symlink(f"{HOME}/dotfiles.json", config)
    s = w.ready()
    r = w.run("bascule", "switch", "two", "--yes", check=False)
    if r.returncode == 0 or "symlink" not in r.stderr:
        raise Failed(f"bascule switch ended with {r.returncode}: {(r.stdout + r.stderr).strip()}")
    each_in_its_place(w, w.one)
    s.ask("Go on.", "one")
    # At a limit the session is stopped already: the switch is made all the same, and the session will ask.
    w.one.limit("five_hour", 2 * HOUR)
    s.refused("Go further.", "one")
    w.wait("two is in use", lambda: w.state().get("active") == "two", 20)
    each_in_its_place(w, w.two)
    w.one.comes_back()
    w.run("bascule", "switch", "one", "--yes", check=False)  # refused again: by hand, nothing is changed
    each_in_its_place(w, w.two)


@scenario("~/.claude.json was a link and is a plain file again, as the message asks: switches work, sessions follow")
def unlinked_config(w):
    config = f"{HOME}/.claude.json"
    os.rename(config, f"{HOME}/dotfiles.json")
    os.symlink(f"{HOME}/dotfiles.json", config)
    s = w.ready()
    if not w.run("bascule", "switch", "two", "--yes", check=False).returncode:
        raise Failed("the switch was made")
    os.replace(f"{HOME}/dotfiles.json", config)
    w.run("bascule", "switch", "two", "--yes")
    each_in_its_place(w, w.two)
    time.sleep(3)  # the approvals were written just before the switch: an open session looks once a second
    s.ask("And over there.", "two")


@scenario("Claude Code keeps its files elsewhere (CLAUDE_CONFIG_DIR): a command typed there, and a switch reaches it")
def other_folder(w):
    folder, default = f"{HOME}/.config/claude", f"{HOME}/.claude"
    there = {"CLAUDE_CONFIG_DIR": folder, "BROWSER": f"{ROOT}/lab/browser.py"}
    os.makedirs(folder, mode=0o700)
    os.rename(f"{HOME}/.claude.json", f"{folder}/.claude.json")
    w.service = w.start("bascule", "daemon", cwd=HOME)  # as installed: it knows nothing of the terminals' variable
    w.wait("the service looks at the default folder", lambda: w.state().get("claude_dir") == default, 20)
    w.run("claude", "auth", "login", "--email", w.one.email, env=there)
    typed = w.start("bascule", "status", env=there)
    w.wait("the service ends, to start again there", lambda: w.service.poll() is not None, 15)
    w.start_service()  # systemd does
    w.wait("the command is over", lambda: typed.poll() is not None, 30)
    if w.state()["claude_dir"] != folder:
        raise Failed(f"the service works in {w.state()['claude_dir']}")
    if any(kind == "service.revived" for _, kind, _ in w.journal()):
        raise Failed("the Log says that the service did not start again, when it did")
    w.run("bascule", "login", "two", env=there)
    w.run("bascule", "switch", "two", "--yes", env=there)
    if tokens(folder).get("refreshToken") != w.two.refresh() or tokens(w.place(w.one)).get("refreshToken") != w.one.refresh():
        raise Failed("the switch did not reach the folder Claude Code uses")
    w.run("claude", "-p", "Who answers?", env=there)
    w.wait("two answers", lambda: w.api.prompts("Who answers?", "two", ok=True), 10)
    if os.path.exists(f"{default}/.credentials.json"):
        raise Failed("a sign-in went to the folder nobody uses")
    # A terminal without it: its Claude Code is another one, where somebody signs in one day.
    w.run("claude", "auth", "login", "--email", w.three.email, env={"BROWSER": there["BROWSER"]})
    said = w.run("bascule", "status").stderr
    if default not in said or folder not in said:
        raise Failed(f"nothing says that this terminal's Claude Code is another one: {said}")
    config = open(f"{HOME}/.config/bascule/config.toml").read()
    write(f"{HOME}/.config/bascule/config.toml", config + "\nnot = a setting\n")
    w.restart_service()
    said = w.run("bascule", "status", env=there, check=False).stderr
    if w.state()["claude_dir"] != folder or default in said:
        raise Failed(f"a settings file nobody can read sends somebody to the default folder: {said}")
    # Back to the default one, by hand: the account in use stays where it is, and that is said; the mod follows.
    write(f"{HOME}/.config/bascule/config.toml", config)
    w.install_mod()
    kept = tokens(folder)
    w.set(claude_config_dir="")
    w.wait("the service ends, to start again there", lambda: w.service.poll() is not None, 15)
    w.start_service()
    left = [d for at, kind, d in w.journal() if kind == "claude.folder"][-1]
    if left["account"] != "two" or tokens(folder) != kept:
        raise Failed(f"nobody says that two stays in the former folder: {left}")
    w.wait("the mod left the former folder", lambda: "bascule" not in w.run("claude", "plugin", "list", env=there).stdout, 30)


@scenario("CLAUDE_CONFIG_DIR names ~/.claude itself: its config is another one, and a switch stops no session there")
def default_folder_named(w):
    default = f"{HOME}/.claude"
    there = {"CLAUDE_CONFIG_DIR": default, "BROWSER": f"{ROOT}/lab/browser.py"}
    os.makedirs(default, mode=0o700, exist_ok=True)
    write(f"{default}/.claude.json", open(f"{HOME}/.claude.json").read())  # Claude Code was used both ways
    w.run("claude", "auth", "login", "--email", w.one.email, env=there)
    for a in (w.two, w.three):
        w.sign_in(a)
    w.start_service()
    typed = w.start("bascule", "status", env=there)
    w.wait("the service ends, to start again there", lambda: w.service.poll() is not None, 15)
    w.start_service()
    w.wait("the command is over", lambda: typed.poll() is not None, 40)
    w.install_mod()
    w.tmux("set-environment", "-g", "CLAUDE_CONFIG_DIR", default)
    s = w.open()
    s.ask("Start the task.", "one")
    w.run("bascule", "switch", "two", "--yes", env=there)
    s.ask("Go on.", "two")


@scenario("Signed out for a moment, `bascule status` typed where a project has another folder: the service stays with the usual one")
def signed_out_for_a_moment(w):
    folder, default, its = f"{WORK}/project/claude", f"{HOME}/.claude", {"BROWSER": f"{ROOT}/lab/browser.py"}
    os.makedirs(folder, mode=0o700)
    s = w.ready()
    w.set(auto_send=True)
    w.run("claude", "auth", "logout")
    w.wait("nobody is in use", lambda: "active" in (st := w.state()) and st["active"] is None, 20)
    said = w.run("bascule", "status", env={"CLAUDE_CONFIG_DIR": folder}).stderr
    if f"claude_config_dir = '{folder}'" not in said:
        raise Failed(f"no line to paste: {said}")
    time.sleep(3)
    if w.service.poll() is not None or w.state()["claude_dir"] != default:
        raise Failed("the service went to the project's folder")
    w.run("claude", "auth", "login", "--email", w.one.email, env=its)
    w.wait("one is in use again", lambda: w.state().get("active") == "one", 20)
    w.one.limit("five_hour", 2 * HOUR)
    s.type("Do the next step.")
    s.goes_on("two", 30)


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


@scenario("`/login` typed in a session with another account: the one it replaced is asked for, until it is signed in again")
def login_in_a_session(w):
    s = w.ready()
    one = lambda: next(a for a in w.state()["accounts"] if a["name"] == "one")
    s.login(w.three)
    w.wait("the service sees that one's sign-in was replaced", lambda: one()["ended"] == "replaced", 20)
    s.ask("Go on.", "three")
    w.restart_service()
    if one()["ended"] != "replaced":
        raise Failed("the service that starts next forgets it")
    w.run("bascule", "login", "one", env={"BROWSER": f"{ROOT}/lab/browser.py"})
    w.wait("one has a sign-in again", lambda: one()["place"] == "resting" and not one()["ended"], 20)
    each_in_its_place(w, w.three)


@scenario("`/login` with a listed address in another of its organizations: it is not taken for the one kept here, and /login again ends it")
def other_organization(w):
    for a in w.accounts:
        w.sign_in(a)
    w.start_service()
    usual, kept, its = w.two.org, tokens(w.place(w.two)), {"BROWSER": f"{ROOT}/lab/browser.py"}
    w.two.org = "33333333-3333-4333-b333-333333333333"
    w.run("claude", "auth", "login", "--email", w.two.email, env=its)
    w.wait("nobody is in use", lambda: "active" in (s := w.state()) and s["active"] is None, 20)
    r = w.run("bascule", "switch", "three", "--yes", check=False)
    if r.returncode == 0 or "another organization" not in r.stderr:
        raise Failed(f"bascule switch ended with {r.returncode}: {(r.stdout + r.stderr).strip()}")
    if tokens(w.place(w.two)) != kept:
        raise Failed("the sign-in kept here changed")
    # Then as it says: the usual one again.
    w.two.org = usual
    w.run("claude", "auth", "login", "--email", w.two.email, env=its)
    w.wait("two is in use", lambda: w.state().get("active") == "two", 20)
    w.run("bascule", "switch", "three", "--yes")
    each_in_its_place(w, w.three, but=[w.one])  # one's went with the first /login, as Claude Code does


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
    s.goes_on("three")


# ---- Claude Code's commands ------------------------------------------------------------------------------


@scenario("Signed in from Claude Code itself with an account Claude Bascule does not know: it joins the list, and the rules run")
def signed_in_from_claude_code(w):
    s = w.ready()
    four = Account("four", "7", 20)
    w.api.accounts.append(four)
    w.run("claude", "auth", "login", "--email", four.email, env={"BROWSER": f"{ROOT}/lab/browser.py"})
    read = lambda: any(a["name"] == "four" and a["usage"] for a in w.state().get("accounts", []))
    w.wait("the new account is in the list, in use, its quotas read", lambda: w.state().get("active") == "four" and read(), 15)
    four.limit("seven_day", 3 * DAY)  # until the next read, only a session can say it
    s.refused("Do the next step.", "four")
    s.goes_on("two")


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


@scenario("The service starts on a slow network, the active account's token over since the night: its sign-in stays good")
def slow_start(w):
    w.sign_in(w.one)
    w.sign_in(w.two)
    w.token_ends(f"{HOME}/.claude")
    # Longer than Claude Code waits for new tokens behind most of its commands (8 s).
    before, w.one.slow = w.one.serial, 12
    w.start("bascule", "daemon", cwd=HOME)
    w.wait("Claude Code asks for new tokens", lambda: w.one.serial > before, 30)
    w.wait("they are in place", lambda: tokens(f"{HOME}/.claude").get("refreshToken") == w.one.refresh(), 30)
    each_in_its_place(w, w.one, but=[w.three])


@scenario("The disk is full when a resting account's tokens are due: none is asked for, and it goes on by itself with room again")
def full_disk(w):
    for a in w.accounts:
        os.makedirs(w.place(a), mode=0o700)
    # A small disk of its own for what Claude Bascule keeps, the resting sign-ins with it.
    if ctypes.CDLL(None, use_errno=True).mount(b"tmpfs", STATE.encode(), b"tmpfs", 0, b"size=8m,mode=0700"):
        raise Failed(f"no small disk: {os.strerror(ctypes.get_errno())}")
    for a in w.accounts:
        w.sign_in(a)
    w.token_ends(w.place(w.two))
    before = w.two.serial
    with open(f"{STATE}/something-large", "wb", buffering=0) as f:
        try:
            while f.write(b"x" * 4096):
                pass
        except OSError:
            pass
    w.start_service()
    w.wait("the service says that the disk is full", lambda: (w.state().get("obstacle") or {}).get("full"), 20)
    if "is full" not in w.run("bascule", "status").stderr:
        raise Failed("bascule status does not say it")
    if w.two.serial != before:
        raise Failed("Claude Code asked for new tokens it could not save")
    os.remove(f"{STATE}/something-large")
    w.wait("the service sees that there is room", lambda: "active" in (s := w.state()) and not s["obstacle"], 20)
    w.wait("two's tokens are renewed by themselves", lambda: w.two.serial > before
           and tokens(w.place(w.two)).get("refreshToken") == w.two.refresh(), 40)
    each_in_its_place(w, w.one)


@scenario("The service is stopped while Claude Code waits for a resting account's new tokens: they arrive all the same")
def stopped_in_a_refresh(w):
    w.sign_in(w.one)
    w.sign_in(w.two)
    w.start_service()
    w.token_ends(w.place(w.two))
    before, w.two.slow = w.two.serial, 6
    refresh = w.start("bascule", "refresh", "two")  # as the service does for each account every 8 hours
    w.wait("Claude Code asks for new tokens", lambda: w.two.serial > before, 30)
    refresh.terminate()
    w.service.terminate()
    w.service.wait(70)
    w.wait("they are in place", lambda: tokens(w.place(w.two)).get("refreshToken") == w.two.refresh(), 20)
    each_in_its_place(w, w.one, but=[w.three])


# ---- the open sessions' pages -----------------------------------------------------------------------------


# In place of the built-in Artifact tool in a session whose connector answers.
CONNECTOR = "mcp__claude-artifacts__publish_files"


def may_publish(w):
    """The person lets their sessions publish without being asked."""
    write(f"{HOME}/.claude/settings.json", {"permissions": {"defaultMode": "default", "allow": ["Artifact", "mcp__claude-artifacts"]}})


def publish(w, session, name, tool, given):
    """The session's model publishes a page with this tool, the person having allowed it."""
    w.api.acts = {f"Publish {name}.": (tool, given)}
    before = len(w.api.artifacts.of("one"))
    session.type(f"Publish {name}.")
    w.wait(f"{name} is published", lambda: len(w.api.artifacts.of("one")) > before, 30)
    session.rests()


@scenario("The open sessions' pages are under the next account after a switch, once, with no model asked, and an"
          " account's own link gets what changed")
def pages(w):
    w.set(republish_artifacts=True)
    may_publish(w)
    w.api.artifacts.connects = False
    own = w.ready()  # it has Claude Code's own tool, the next one the connector's in its place
    w.api.artifacts.connects = True
    s = w.open()
    write(f"{WORK}/plan.html", "<title>Plan</title><p>First.</p>")
    write(f"{WORK}/report.html", "<title>Report</title><link rel=stylesheet href=a.css>")
    write(f"{WORK}/a.css", "p { color: red }")
    publish(w, own, "the report", "Artifact", {"file_path": f"{WORK}/report.html", "icon": "chart",
                                               "files": {"a.css": f"{WORK}/a.css"}})
    publish(w, s, "the plan", CONNECTOR, {"title": "Plan", "icon": "map", "files": [
        {"as": "index.html", "path": f"{WORK}/plan.html"}]})
    w.run("bascule", "switch", "two", "--yes")
    w.wait("both pages are account two's too", lambda: len(w.api.artifacts.of("two")) == 2, 60)

    def page(account, title):
        """The account's artifact with that title: its link, its versions."""
        return next(((url, texts) for url, t, texts in w.api.artifacts.of(account) if t == title), (None, []))

    if "First." not in "".join(page("two", "Plan")[1]) or not page("two", "Report")[1]:
        raise Failed(f"account two has {w.api.artifacts.of('two')}")
    w.wait("the service is done with them", lambda: not w.state()["pages"]["to"], 20)
    # The sessions rest since long: a request to a model would be this run's.
    began = next(c["at"] for c in w.api.calls if c["account"] == "two" and c["path"].startswith("/api/frame/deploy"))
    if asked := [c["text"] for c in w.api.calls if c["path"] == "/v1/messages" and c["at"] > began - 8]:
        raise Failed(f"a model was asked: {asked}")
    # The sessions go on with the links of this account.
    first, plan, report = page("one", "Plan")[0], page("two", "Plan")[0], page("two", "Report")[0]
    write(f"{WORK}/plan.html", "<title>Plan</title><p>Second.</p>")
    changes = lambda link: (CONNECTOR, {"title": "Plan", "slug": link.split("/")[-1], "files": [
        {"as": "index.html", "path": f"{WORK}/plan.html"}]})
    w.api.acts = {"Change the plan.": changes(first), "Change it there.": changes(plan)}
    time.sleep(1)  # each session's mod asks for its news four times a second
    s.type("Change the plan.")
    w.wait("the call with account one's link is not made", lambda: refused(w, plan), 30)
    s.rests()
    told = w.api.prompts("Change the plan.", "two")[0]["told"]
    if f"- Plan: {plan}" not in told or f"before: {first}" not in told or "Report" in told:
        raise Failed(f"the session is told: {told[-900:]}")
    s.type("Change it there.")
    w.wait("it is changed there", lambda: len(page("two", "Plan")[1]) == 2, 30)
    s.rests()
    # Claude Code's own tool would publish the file again to the link it has for it.
    given = {"file_path": f"{WORK}/report.html", "files": {"a.css": f"{WORK}/a.css"}}
    w.api.acts = {"Change the report.": ("Artifact", given),
                  "Read it there.": ("Artifact", {"action": "read", "url": report}),
                  "Change it there.": ("Artifact", {**given, "url": report})}
    own.type("Change the report.")
    w.wait("nor is the one that gives the file only", lambda: refused(w, report), 30)
    for text in ("Read it there.", "Change it there."):
        own.rests()
        own.type(text)
    w.wait("the report is changed there", lambda: len(page("two", "Report")[1]) == 2, 30)
    own.rests()
    # The person shared account one's report meanwhile: what others see there is theirs to change.
    w.api.artifacts.share(page("one", "Report")[0])
    # Back on the first account: its own links get the changes.
    w.run("bascule", "switch", "one", "--yes")
    w.wait("account one's own plan has the change", lambda: "Second." in page("one", "Plan")[1][-1], 60)
    w.wait("the service is done with them", lambda: not w.state()["pages"]["to"], 20)
    counts = {a.name: len(w.api.artifacts.of(a.name)) for a in w.accounts}
    if counts != {"one": 2, "two": 2, "three": 0}:
        raise Failed(f"the accounts have {counts} artifacts")
    left = [(p["title"], p["why"]) for _, kind, d in w.journal() if kind.startswith("artifacts.") for p in d.get("left", [])]
    if left != [("Report", "shared")] or len(page("one", "Report")[1]) != 1:
        raise Failed(f"left alone: {left}; account one's report has {len(page('one', 'Report')[1])} versions")


def refused(w, link):
    """A call was not made, and its answer says the page's link on this account."""
    return any("Make the call again with that link" in c.get("told", "") and link in c["told"] for c in w.api.calls)


@scenario("A second switch, then the service's end, in the middle of a run: no page is there twice, none is forgotten")
def pages_cut(w):
    w.set(republish_artifacts=True)
    may_publish(w)
    s = w.ready()
    titles = [f"Page {n}" for n in range(4)]
    for n, title in enumerate(titles):
        write(f"{WORK}/{n}.html", f"<title>{title}</title>")
        publish(w, s, title, CONNECTOR, {"title": title, "files": [{"as": "index.html", "path": f"{WORK}/{n}.html"}]})
    there = lambda: sorted(t for _, t, _ in w.api.artifacts.of("two"))
    w.api.artifacts.slow = 1.5
    w.run("bascule", "switch", "two", "--yes")
    w.wait("the run is under way", there, 90)
    w.run("bascule", "switch", "one", "--yes")
    w.run("bascule", "switch", "two", "--yes")
    before = len(there())
    w.wait("the next one too", lambda: len(there()) > before, 60)
    w.say("lab", "the service is asked to end")
    w.service.terminate()
    w.service.wait(70)
    w.start_service()
    w.wait("every page is account two's too", lambda: set(there()) == set(titles), 120)
    w.wait("the service is done with them", lambda: not w.state()["pages"]["to"], 20)
    if there() != titles:
        raise Failed(f"account two has {there()}")


@scenario("A page claude.ai refuses for a while is tried again; what stands in the way is in the journal")
def pages_refused(w):
    w.set(republish_artifacts=True)
    may_publish(w)
    s = w.ready()
    write(f"{WORK}/plan.html", "<title>Plan</title>")
    publish(w, s, "the plan", CONNECTOR, {"title": "Plan", "files": [
        {"as": "index.html", "path": f"{WORK}/plan.html"}]})
    w.api.artifacts.refuses = 503
    w.run("bascule", "switch", "two", "--yes")
    waits = lambda: [d for _, kind, d in w.journal() if kind == "artifacts.waits"]
    # Three tries, once Claude Code has started: forty seconds on a computer that does four of these at once.
    said = w.wait("the service will try again", waits, 120)[0]
    if "503" not in said["error"] or w.api.artifacts.of("two"):
        raise Failed(f"the journal says {said}; account two has {w.api.artifacts.of('two')}")
    w.api.artifacts.refuses = 0
    w.run("bascule", "artifacts", "--publish")
    if len(w.api.artifacts.of("two")) != 1:
        raise Failed(f"account two has {w.api.artifacts.of('two')}")


# ---- backups ---------------------------------------------------------------------------------------------


@scenario("A backup puts a new computer to work with nothing else to do: the accounts are signed in, tried, and"
          " Claude Code uses one; a sign-in renewed since says so")
def backup(w):
    for a in w.accounts:
        w.sign_in(a)
    w.start_service()
    file = f"{WORK}/backup.json"
    w.run("bascule", "export", "--out", file)
    # A new computer: Claude Code was never signed in, Claude Bascule knows nobody.
    w.service.kill()
    w.service.wait()
    for path in (f"{HOME}/.claude", STATE):
        shutil.rmtree(path)
    for path in (f"{HOME}/.claude.json", f"{HOME}/.config/bascule/accounts.toml"):
        os.remove(path)
    made = json.load(open(file))
    write(file, {**made, "machine": "another"})
    w.one.serial += 1  # it was renewed over there since
    w.service = w.start("bascule", "daemon", cwd=HOME)
    w.wait("the service answers", w.state, 20)

    def imported(**words):
        said = w.run("bascule", "import", file).stdout
        lines = {line.split()[1]: line for line in said.splitlines() if line[:1].strip()}
        for name, text in words.items():
            if text not in lines.get(name, ""):
                raise Failed(f"the import says of {name}: {said}")

    imported(one="renewed since the backup, sign in again", two="restored from another computer",
             three="restored from another computer")
    each_in_its_place(w, w.two, but=[w.one])  # the least used
    status = json.loads(w.run("claude", "auth", "status").stdout)
    if not status["loggedIn"] or status["email"] != w.two.email:
        raise Failed(f"claude auth status says {status}")
    # On the computer that made it, a token that is still good says nothing of a renewal made since: it is tried.
    shutil.rmtree(w.place(w.three))
    write(file, made)
    before = w.three.serial
    imported(one="renewed since the backup, sign in again", two="already signed in", three="Claude Code restored;")
    each_in_its_place(w, w.two, but=[w.one])
    if w.three.serial != before + 1:
        raise Failed("account three's sign-in was told as restored without a renewal")


# ---- a refused request is made again in its turn --------------------------------------------------------


def nothing_showed(w, s):
    """The session went on in its turn: no message, no refusal on its screen or in its transcript, no menu."""
    time.sleep(3)
    if w.api.prompts(RESUME):
        raise Failed("Claude Bascule's message went out")
    if s.shows("hit your") or s.shows("rate-limit-options"):
        raise Failed("the refusal shows")
    if errors := [r.get("error") for r in s.rows() if r.get("isApiErrorMessage")]:
        raise Failed(f"the transcript has {errors}")
    if on_the_list(w):
        raise Failed(f"the list says {on_the_list(w)}")


@scenario("A limit in a turn: its request goes again on another account, and the turn goes on as if nothing had happened", again=True)
def limit_in_a_turn(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Bash"], "defaultMode": "default"}})
    s = w.ready()
    w.one.limit("seven_day", 3 * DAY)
    s.ask("Do the next step.", "two")
    nothing_showed(w, s)
    nobody_else_is_out(w, "one")
    # Between two steps of a turn: the result of a command is on its way.
    w.api.acts = {"Work for a while.": ("Bash", {"command": "sleep 3 && echo it-is-done"})}
    s.type("Work for a while.")
    w.wait("the command runs", lambda: w.api.prompts("Work for a while.", "two", ok=True), 30)
    w.two.limit("five_hour", 2 * HOUR)
    w.wait("its next step is on the third account",
           lambda: [c for c in w.api.prompts("", "three", ok=True) if "it-is-done" in c["told"]], 60)
    s.rests()
    nothing_showed(w, s)


@scenario("After a switch, each session says once which account it is on and what Claude has read again there", again=True)
def says_what_was_read_again(w):
    s = w.ready()
    w.api.whole = 123456
    w.one.limit("seven_day", 3 * DAY)
    s.ask("Do the next step.", "two")
    line = "Claude has just read this conversation again there"
    w.wait("the session says so", lambda: s.shows(line) and s.shows("123,000 tokens"), 20)
    s.ask("And the one after.", "two")
    if (n := " ".join(s.screen().split()).count(line)) != 1:
        raise Failed(f"said {n} times")
    told = lambda: [data["tokens"] for _, kind, data in w.journal() if kind == "session.reread"]
    w.wait("the journal has it", told, 10)
    if told() != [123456 + w.api.tokens]:
        raise Failed(f"the journal has {told()}")
    nothing_showed(w, s)


def parts(count):
    """A workflow whose agents come one after the other, and whether all of them answered."""
    return "Workflow", {"script": """export const meta = { name: 'parts', description: 'Parts, one after the other' }
const said = []
for (let n = 0; n < COUNT; n++) said.push(await agent(`Workflow part ${n}.`))
return said.every(Boolean) ? 'ALL ANSWERED' : 'SOME ARE LOST'
""".replace("COUNT", str(count))}


def all_answered(w, s, account):
    """The workflow ends with the work of all its agents, and its session is told so on this account."""
    told = lambda: [c["told"] for c in list(w.api.calls) if "<task-notification>" in c.get("told", "")]
    w.wait("the workflow is over", told, 90)
    if "SOME ARE LOST" in told()[-1] or "ALL ANSWERED" not in told()[-1]:
        raise Failed("agents were lost")
    s.rests()
    s.ask("And the next step.", account)
    nothing_showed(w, s)


@scenario("A workflow meets a limit: none of its agents is lost", long=True, again=True)
def workflow_in_a_turn(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Workflow"], "defaultMode": "default"}})
    s = w.ready()
    w.api.acts["Start the workflow."], w.api.slow = parts(8), 1
    s.type("Start the workflow.")
    w.wait("its second agent is at work", lambda: w.api.prompts("Workflow part 1."), 60)
    w.one.limit("seven_day", 3 * DAY)
    all_answered(w, s, "two")
    nobody_else_is_out(w, "one")


@scenario("A payment is late as a workflow runs: none of its agents is lost", long=True, again=True)
def workflow_paid_late(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Workflow"], "defaultMode": "default"}})
    s = w.ready()
    w.api.acts["Start the workflow."], w.api.slow = parts(8), 1
    s.type("Start the workflow.")
    w.wait("its second agent is at work", lambda: w.api.prompts("Workflow part 1."), 60)
    w.one.plan = "past_due"
    all_answered(w, s, "two")


@scenario("Twelve agents and their session meet the limit together: all of them go on", again=True)
def agents_in_a_turn(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Agent"], "defaultMode": "default"}})
    s = w.ready()
    w.api.agents, w.api.slow = 12, 1
    s.type("Start twelve agents.")
    w.wait("they start", lambda: w.api.prompts("Start twelve agents.", "one", ok=True), 30)
    w.one.limit("seven_day", 3 * DAY)
    w.wait("the twelve are answered",
           lambda: len({c["text"] for c in w.api.prompts("Agent work number", ok=True)}) == 12, 60)
    s.rests()
    nothing_showed(w, s)
    nobody_else_is_out(w, "one")


@scenario("The session keeps its sign-in for 30 seconds after a switch, as on macOS: its request waits, and goes again", long=True, again=True)
def old_sign_in_in_a_turn(w):
    s = w.ready()
    w.api.keeps = 30
    s.ask("And this one.", "one")
    w.one.limit("seven_day", 3 * DAY)
    s.type("Do the next step.")
    w.wait("it is answered on the second account", lambda: w.api.prompts("Do the next step.", "two", ok=True), 100)
    s.rests()
    nothing_showed(w, s)
    nobody_else_is_out(w, "one")


@scenario("The week of the model a turn or its agents use is over: they go on where it has room", again=True)
def model_in_a_turn(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Agent"], "defaultMode": "default"}})
    s = w.ready()
    w.one.limit_model("fable", 3 * DAY)
    w.api.agents, w.api.agents_model = 3, "fable"
    s.type("Start the agents.")
    w.wait("they are answered on the second account", lambda: len(w.api.prompts("Agent work number", "two", ok=True)) == 3, 40)
    s.rests()
    nothing_showed(w, s)
    w.two.limit_model("fable", 3 * DAY)
    takes_fable(s)
    s.ask("Do the next step.", "three")
    nothing_showed(w, s)


@scenario("A script (claude -p) meets a limit: it ends with its answer", again=True)
def script_in_a_turn(w):
    w.ready()
    w.one.limit("five_hour", 2 * HOUR)
    r = w.run("claude", "-p", "Work for the script.")
    if "on account two" not in r.stdout:
        raise Failed(f"the script says {r.stdout + r.stderr}")


@scenario("No account left in a turn: the session stops, and goes on by itself once one comes back", again=True)
def nobody_in_a_turn(w):
    s = w.ready()
    w.two.limit("five_hour", 40)
    w.three.limit("seven_day", 4 * DAY)
    w.restart_service()  # it reads every account's quotas again: only the first is left
    w.one.limit("seven_day", 3 * DAY)
    s.refused("Do the next step.", "one")
    s.rests()
    s.goes_on("two", 80)


def held_in_a_turn(w):
    """A limit in a turn, and the switch waits: another Claude Code renews the tokens of the other accounts."""
    s = w.ready()
    locks = [f"{w.place(a)}/.oauth_refresh.lock" for a in (w.two, w.three)]
    for lock in locks:
        os.mkdir(lock)
    w.one.limit("seven_day", 3 * DAY)
    s.type("Do the next step.")
    w.wait("it is refused", lambda: w.api.prompts("Do the next step.", "one", ok=False), 30)
    w.wait("the switch waits", lambda: any(kind == "switch.waits" for _, kind, _ in w.journal()), 30)
    time.sleep(2)
    if s.shows("hit your"):
        raise Failed("the refusal shows already")
    return s, locks


@scenario("Escape while a refused request is held: the turn ends at once, and nothing is sent later", again=True)
def escape_in_a_turn(w):
    s, locks = held_in_a_turn(w)
    s.escape()
    w.wait("the turn is over", lambda: (s.info() or {}).get("status") == "idle", 10)
    for lock in locks:
        os.rmdir(lock)
    w.wait("Claude Code is on another account", lambda: w.state()["active"] != "one", 30)
    time.sleep(20)
    if len(w.api.prompts("Do the next step.")) != 1 or w.api.prompts(RESUME):
        raise Failed("the request went again, or a message did")
    s.ask("Something else.", w.state()["active"])


@scenario("The service is killed while a refused request is held: the session goes on by itself all the same", long=True, again=True)
def killed_in_a_turn(w):
    s, locks = held_in_a_turn(w)
    w.service.kill()
    w.service.wait()
    w.wait("the refusal shows", lambda: s.shows("hit your"), 20)
    for lock in locks:
        os.rmdir(lock)
    w.start_service()
    w.wait("the session goes on", lambda: [c for c in w.api.prompts(RESUME, ok=True) if c["account"] != "one"], 90)


@scenario("Anthropic refuses the token in use before its time: it is renewed, and the turn goes on", again=True)
def token_in_a_turn(w):
    s = w.ready()
    w.one.retired, before = w.one.access(), w.one.serial
    s.ask("Do the next step.", "one")
    nothing_showed(w, s)
    if w.one.serial != before + 1:
        raise Failed(f"{w.one.serial - before} new tokens were asked for")


@scenario("The API is overloaded in a turn for good: the refusal shows at once, and the session is tried again as before", long=True, again=True)
def outage_in_a_turn(w):
    s = w.ready()
    w.api.trouble = "overloaded"
    s.type("Do the next step.")
    gives_up(w, s)
    w.api.trouble = None
    s.goes_on("one", 60)


@scenario("The model thinks for a while before it answers: the session shows that it does", again=True)
def it_thinks(w):
    s = w.ready()
    w.api.thinks = 6
    s.type("Weigh this.")
    w.wait("it shows", lambda: s.shows("thinking"), 5)
    s.answered("Weigh this.", "one")


@scenario("A limit sends a workflow to an account whose plan has ended: its agents go on on the third one", long=True, again=True)
def two_refusals_in_a_turn(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Workflow"], "defaultMode": "default"}})
    s = w.ready()
    w.two.plan = "canceled"
    w.api.acts["Start the workflow."], w.api.slow = parts(6), 1
    s.type("Start the workflow.")
    w.wait("its second agent is at work", lambda: w.api.prompts("Workflow part 1."), 60)
    w.one.limit("five_hour", 2 * HOUR)
    all_answered(w, s, "three")


@scenario("The network goes as a limit was met: no other account is blamed for it", long=True, again=True)
def outage_after_a_limit(w):
    s = w.ready()
    w.one.limit("five_hour", 4 * HOUR)
    w.two.trouble = "cut"
    s.type("Do the next step.")
    w.wait("Claude Code is on the second account", lambda: w.state()["active"] == "two", 30)
    w.api.trouble = "cut"
    w.wait("the turn fails", lambda: s.shows("API Error") and (s.info() or {}).get("status") == "idle", 480)
    out = [a["name"] for a in w.state()["accounts"] if a["exhausted"]]
    if out != ["one"] or w.state()["active"] != "two":
        raise Failed(f"marked as out: {out}, in use: {w.state()['active']}")
    w.api.trouble = w.two.trouble = None
    w.wait("the session goes on", lambda: w.api.prompts(RESUME, "two", ok=True), 120)


@scenario("An agent's model is overloaded, and it has another one to fall back on: it goes there at once", again=True)
def fallback_in_a_turn(w):
    write(f"{HOME}/.claude/settings.json", {"permissions": {"allow": ["Agent"], "defaultMode": "default"}})
    w.ready()
    w.api.busy, w.api.agents = "Agent work number", 1
    w.run("claude", "-p", "--fallback-model", "sonnet", "Start an agent for the script.")
    its = w.api.prompts("Agent work number")
    if not its or its[-1]["status"] != 200 or its[-1]["at"] - its[0]["at"] > 12:
        raise Failed(f"its requests: {[(round(c['at'] - its[0]['at'], 1), c['status']) for c in its]}")
