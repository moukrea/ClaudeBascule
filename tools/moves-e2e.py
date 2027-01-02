#!/usr/bin/env python3
# End to end, on Linux: claude.ai and Claude in Chrome follow a switch of Claude Code. The computer of
# tools/renew-e2e.py (the real service, a real Chrome with a throwaway profile, the real Connector, stand-ins for
# claude.ai, Claude Code, Anthropic and the desktop), with a stand-in for Claude in Chrome that has its id, its options
# page and its steps (tools/claude-in-chrome).
#   tools/cic-e2e-linux.sh --moves [scenario...] runs it, in a session of its own (display, D-Bus, accessibility bus).
import importlib.util, json, os, shutil, signal, socket, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("renew_e2e", ROOT + "/tools/renew-e2e.py")
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
from_base = ("EXT", "PAGES", "CHROME", "check", "now")
EXT, PAGES, CHROME, check, now = (getattr(base, k) for k in from_base)

CIC = "fcoeoabgfenejglbffodgkkbkcdhcgfn"
CIC_CLIENT = "dae2cad8-15c5-43d2-9046-fcaecc135fa4"

# claude.ai's consent for Claude in Chrome: it names the account a moment after its buttons, and hands its answer over
# to the extension with a message.
CONSENT = """<!doctype html><meta charset="utf-8"><title>Authorize | Claude</title>
<h1>Claude in Chrome would like to connect to your Claude chat account</h1><p id="who">&nbsp;</p>
<button id="no">Decline</button> <button id="yes">Authorize</button>
<script>
const q = new URLSearchParams(location.search);
setTimeout(() => { document.getElementById("who").textContent = "Logged in as %(email)s"; }, 700);
document.getElementById("yes").onclick = (e) => {
  fetch("/seen?trusted=" + e.isTrusted);
  if (%(real)s && !e.isTrusted) return;
  chrome.runtime.sendMessage("%(cic)s", { type: "oauth_redirect", redirect_uri: q.get("redirect_uri") + "?code=%(who)s&state=" + q.get("state") });
};
</script>"""

# The same, which answers a press with a check that a person is there, as hCaptcha's does: a frame of its own over the page,
# there from the start and out of view until then. `answer()` is the person's.
CAPTCHA = """<div id="check" aria-hidden="true" style="position:absolute;top:-10000px;visibility:hidden;opacity:0">
<iframe title="hCaptcha challenge" width="400" height="300" src="https://newassets.hcaptcha.com/captcha/v1/lab/static/hcaptcha.html#frame=challenge&id=0"></iframe></div>
<script>
const box = document.getElementById("check"), yes = document.getElementById("yes"), goes = yes.onclick;
yes.onclick = (e) => {
  fetch("/pressed");
  box.removeAttribute("aria-hidden");
  box.style = "position:absolute;top:20px;visibility:visible;opacity:1";
};
const answer = () => { box.style.visibility = "hidden"; goes({ isTrusted: true }); };
</script>"""
# The same, which looks for so many milliseconds whether a person is there, by itself, before it answers: each press starts
# that over.
LOOKS = """<p id="says" role="status"></p>
<script>{
  const yes = document.getElementById("yes"), goes = yes.onclick;
  let looks;
  yes.onclick = () => {
    fetch("/pressed");
    document.getElementById("says").textContent = "Authorizing…";
    clearTimeout(looks);
    looks = setTimeout(() => goes({ isTrusted: true }), %d);
  };
}</script>"""
CHALLENGE = """<!doctype html><title>hCaptcha</title><p>Please click each image containing a boat</p><button>Skip Challenge</button>
<button aria-haspopup="true" aria-label="About hCaptcha & Accessibility Options">…</button><button aria-label="hCaptcha logo, opens new window with more information">h</button>"""

# A page of claude.ai's where the person writes.
CHAT = """<!doctype html><meta charset="utf-8"><title>Claude</title><p>%s</p><textarea autofocus></textarea>"""


class Web(base.Web):
    def __init__(self, lab):
        # What Claude in Chrome is on, each time that changed; accounts claude.ai wants signed in again for it, and those
        # whose consent page is another one than we know.
        self.cics, self.others, self.profiles, self.cic_again, self.cic_changed = [], [], False, set(), set()
        # The account claude.ai answers with an error page for, and how long it takes to say whose session it has.
        self.flaky, self.slow = None, 0
        # Those whose consent wants to see a person there, how long it looks for one by itself, and how often it was pressed.
        self.captcha, self.looks, self.pressed = set(), 0, 0
        # How long that page takes to load, and how often it was asked for.
        self.loads, self.consents = 0, 0
        super().__init__(lab)

    @property
    def cic(self):
        return self.cics[-1] if self.cics else {}

    def more(self, page, host, path, who, q):
        if host == "newassets.hcaptcha.com":
            page.send(200, CHALLENGE)
            return True
        if host != "claude.ai":
            return False
        if path == "/pressed":
            self.pressed += 1
            page.send(200, "")
        elif path == "/cic":
            # That of their other profile, where claude.ai is on zed.
            (self.others if self.profiles and who == "zed" else self.cics).append(json.loads(q["state"]))
            page.send(200, "")
        elif path.startswith("/api/") and who and who == self.flaky:
            page.send(503, "<h1>Service Unavailable</h1>")
        elif path == "/api/account" and self.slow:
            time.sleep(self.slow)
            return False
        elif path == "/oauth/authorize" and q.get("client_id") == CIC_CLIENT and who in self.cic_changed:
            page.send(200, f"<title>Authorize | Claude</title><p>Logged in as {who}@example.com</p><button>Go on</button>")
        elif path == "/oauth/authorize" and q.get("client_id") == CIC_CLIENT and who and who not in self.cic_again:
            self.consents += 1
            time.sleep(self.loads)
            page.send(200, CONSENT % {"email": who + "@example.com", "who": who, "cic": CIC, "real": "true" if self.real_press else "false"} + (CAPTCHA if who in self.captcha else LOOKS % self.looks if self.looks else ""))
        elif path in ("/one", "/two", "/three", "/chat"):
            page.send(200, CHAT % path)
        else:
            return False
        return True


class Lab(base.Lab):
    WEB = Web
    TRACE = 60

    def __init__(self, *a):
        super().__init__(*a)
        self.env["BASCULE_A11Y_DEBUG"] = "1"

    def extensions(self):
        return {EXT: self.ext, CIC: self.dir + "/claude-in-chrome"}

    def computer(self, *names, on, cic, claude_ai=None, sessions=None, used=True, **settings):
        """Accounts `names`, Claude Code on `on`; Claude in Chrome's first state, a session using it (`used`); claude.ai
        on `claude_ai`."""
        self.settings(names, **{"cic_follow": True, "auto_renew": False, "notify": False, **settings})
        for n in names:
            self.account(n, self.dir + "/main" if n == on else self.slot(n), days=20, session=sessions is None or n in sessions)
        shutil.copytree(ROOT + "/tools/claude-in-chrome", self.dir + "/claude-in-chrome")
        who = cic.pop("account", on)
        state = {"account": who and who + "@example.com", "signed": bool(who), "shortcuts": ["mine"], "known": [n + "@example.com" for n in cic.pop("known", [who] if who else [])], **cic}
        self.write(self.dir + "/claude-in-chrome/start.json", json.dumps(state))
        self.launcher("env", "ACCESSIBILITY_ENABLED=1", CHROME, "--force-renderer-accessibility")
        # Each start of the browser by the service is written down (`started`).
        self.write(self.bin + "/env", '#!/bin/sh\necho "env $*" >> "$LAB/calls"\nexec /usr/bin/env "$@"\n', 0o755)
        self.prepare(claude_ai or on)
        self.kept(used_ms=now() if used else None)

    def kept(self, **what):
        """What the service has of Claude in Chrome from before."""
        self.write(self.dir + "/state/claude-in-chrome.json", json.dumps({"follows_site": False, **what}))

    def calls_it(self):
        """A session calls one of Claude in Chrome's tools; how long its call was held."""
        t0 = time.time()
        check(self.ask("mod.report", kind="browser", protocol=2, session="s1")["ok"], "a session calls it")
        return time.time() - t0

    def untouched(self, who="a"):
        """Claude in Chrome was not signed out, and is on `who`."""
        check(self.web.cic["outs"] == 0 and self.web.cic["account"] == who + "@example.com", "Claude in Chrome was not signed out")

    def go(self, access="1"):
        """The person's Chrome is open, then the service starts, and it knows where everything is."""
        self.open_browser(access=access)
        self.start()
        base.connected(self)
        self.wait("Claude in Chrome is there", lambda: self.web.cic, 20)

    def ask(self, method, **params):
        with socket.socket(socket.AF_UNIX) as c:
            c.settimeout(150)
            for _ in range(100):
                try:
                    c.connect(self.dir + "/state/bascule.sock")
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    time.sleep(0.1)  # the service has just started
            c.sendall(json.dumps({"id": 1, "method": method, "params": params}).encode() + b"\n")
            return json.loads(c.makefile().readline())

    def state(self):
        # One that has just started answers before it knows anything of the browser.
        return {"web": {}, **self.ask("state")["result"]}

    def switch(self, to, **follow):
        r = self.ask("switch", to=to, **follow)
        check(r["ok"], f"Claude Code goes to {to} {r.get('error', '')}")

    def cic_on(self, who, secs=120):
        self.wait(f"Claude in Chrome is on {who}", lambda: self.web.cic["signed"] and self.web.cic["account"] == who + "@example.com", secs, lambda: json.dumps(self.web.cic) + " " + self.where())
        self.wait("the service knows", lambda: self.state()["web"]["cic_account"] == who, secs, self.where)

    def tidy(self):
        """No page of ours is left, and theirs were not loaded again."""
        self.left_alone()

    def holds(self, what, why, secs=60):
        key = {"Claude in Chrome": "cic_hold", "claude.ai": "web_hold"}[what]
        self.wait(f"{what} waits: {why}", lambda: self.state()["web"][key] == why, secs, lambda: str(self.state()["web"][key]))

    def attach(self, address):
        for t in self.cdp("Target.getTargets")["targetInfos"]:
            if t["type"] == "page" and t["url"].startswith(address):
                return t["targetId"], self.cdp("Target.attachToTarget", targetId=t["targetId"], flatten=True)["sessionId"]
        raise AssertionError(f"no page {address} in {self.pages()}")

    def run_in(self, address, js):
        s = self.attach(address)[1]
        return self.cdp("Runtime.evaluate", session=s, expression=js, returnByValue=True, awaitPromise=True)["result"].get("value")

    def where(self):
        """What the service says of the browser."""
        return json.dumps({k: v for k, v in self.state()["web"].items() if v not in (None, "", [], False)})

    def window(self):
        t = next(t for t in self.cdp("Target.getTargets")["targetInfos"] if t["url"] == PAGES[0])
        return self.cdp("Browser.getWindowForTarget", targetId=t["targetId"])

    def minimize(self):
        """Their window, by its button: nothing of it is drawn any more."""
        self.cdp("Browser.setWindowBounds", windowId=self.window()["windowId"], bounds={"windowState": "minimized"})
        self.wait("their window is minimized", self.minimized, 10, self.window)

    def minimized(self):
        return self.window()["bounds"]["windowState"] == "minimized"

    def told(self):
        return self.calls("notify-send")


# A page the service opens for a move.
OURS = f"chrome-extension://{CIC}/options.html?claude-bascule="


def started(l, what=""):
    """How the service started the browser's program, once more or not, with `what`."""
    return [c for c in l.calls("env ACCESSIBILITY_ENABLED=1 ") if what in c]


def windows(l, secs):
    """The pages of a move seen in the next `secs`, by the end of their address, and for how long."""
    end, last, seen = time.time() + secs, time.time(), {}
    while time.time() < end:
        time.sleep(0.3)
        t, last = time.time() - last, time.time()
        for p in {p.rsplit("-", 1)[1] for p in l.pages() if p.startswith(OURS)}:
            seen[p] = round(seen.get(p, 0) + t, 1)
    return seen


def another_profile(l, theirs, first=(EXT, CIC)):
    """Their browser has a second profile, with the extensions `theirs`; the first one keeps `first`."""
    l.web.profiles = True
    default = l.profiles + "/Default/Preferences"
    v = json.load(open(default))
    every = v["extensions"]["settings"]
    v["extensions"]["settings"] = {i: every[i] for i in theirs}
    l.write(l.profiles + "/Profile 1/Preferences", json.dumps({"extensions": v["extensions"], "session": {"restore_on_startup": 5}}))
    v["extensions"]["settings"] = {i: e for i, e in every.items() if i in first or i not in (EXT, CIC)}
    l.write(default, json.dumps(v))


def open_it(l):
    """They open that profile too, on claude.ai, where zed is signed in."""
    second = [CHROME, *l.flags, "--user-data-dir=" + l.profiles, "--profile-directory=Profile 1", "https://claude.ai/three"]
    subprocess.run(second, env={**l.env, "HOME": l.dir + "/elsewhere"}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
    l.wait("it is open there too", lambda: "https://claude.ai/three" in l.pages(), 30, l.pages)
    zed = [{"name": c["name"], "value": c["value"], "domain": c["domain"], "path": "/", "secure": True, "httpOnly": c["httpOnly"], "expires": c["expirationDate"]} for c in l.cookies("zed")]

    def signed_in():
        # A profile that has just opened may not take them yet.
        try:
            theirs = [t for t in l.cdp("Target.getTargets")["targetInfos"] if t["url"] == "https://claude.ai/three"][0]
            l.cdp("Storage.setCookies", browserContextId=theirs["browserContextId"], cookies=zed)
            return True
        except (RuntimeError, IndexError):
            return False
    l.wait("zed is signed in there", signed_in, 30, l.pages)
    l.run_in("https://claude.ai/three", "location.reload()")
    time.sleep(3)


def that_one_alone(l):
    """The Claude in Chrome of that profile was not touched, and no page of ours is left in either."""
    seen = {json.dumps([s["account"], s["outs"]]) for s in l.web.others}
    check(len(seen) <= 1, f"the other profile's Claude in Chrome was not touched {seen}")
    l.wait("no page of ours is left", lambda: l.pages() == sorted([*PAGES, "https://claude.ai/three"]), 30, l.pages)


def journal(l):
    base.journal(l, "switch", *{e["kind"] for e in l.events() if e["kind"].split(".")[0] in ("cic", "web")})


def scenario_move(l):
    """Claude Code switches: Claude in Chrome follows, and everything else is as it was."""
    l.computer("a", "b", on="a", cic={})
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    time.sleep(8)
    check(not l.events("cic.hold", "cic.switched", "cic.failed") and l.pages() == PAGES, "nothing opens to know what is known")
    t0 = time.time()
    l.switch("b")
    l.cic_on("b")
    print("   %.1f s after the switch" % (time.time() - t0))
    l.back("S-a")
    journal(l)
    l.tidy()
    check(not l.told(), "without a word")


def scenario_move_follows(l):
    """Claude in Chrome follows claude.ai by itself: claude.ai goes to the account and stays, and what is saved in it is kept."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"]})
    l.idle(30)
    l.go()
    l.switch("b")
    l.cic_on("b")
    time.sleep(15)
    journal(l)
    check(l.web.cic["outs"] == 0, "it was not signed out")
    check(l.web.cic["account"] == "b@example.com" and l.state()["web"]["cic_account"] == "b", "it is still there, and shown there")
    l.back("S-b")
    l.switch("a")
    l.cic_on("a")
    check(l.web.cic["shortcuts"] == ["mine"], "its shortcuts are there")


def scenario_move_new_account(l):
    """It follows claude.ai, and was never on that account: it asks to continue, and is answered."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a"]})
    l.idle(30)
    l.go()
    l.switch("b")
    l.cic_on("b")
    time.sleep(10)
    journal(l)
    check(l.web.cic["outs"] == 0 and l.web.cic["account"] == "b@example.com", "it was not signed out, and stays there")


def scenario_move_minimized(l):
    """Their window is minimized: the same, and it stays so."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
    l.minimize()
    l.switch("b")
    l.cic_on("b")
    l.back("S-a")
    journal(l)
    check(l.minimized(), "their window is still minimized")
    l.tidy()


def scenario_move_profile(l):
    """Their browser is open in another profile too, used last, with a Claude in Chrome of its own: only the Connector's moves."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    another_profile(l, (CIC,))
    l.go()
    open_it(l)
    l.switch("b")
    l.cic_on("b")
    time.sleep(3)
    journal(l)
    one = l.run_in("https://claude.ai/one", "fetch('/api/account').then((r) => r.json()).then((a) => a.email_address)")
    check(one == "a@example.com", f"claude.ai is back on a there ({one})")
    that_one_alone(l)


def scenario_two_connectors(l):
    """Both extensions are in two profiles, and the one used last is not the Connector's at work: only this one's Claude in Chrome moves."""
    l.computer("a", "b", on="a", cic={})
    l.kept(account="a", used_ms=now())
    l.idle(30)
    another_profile(l, (EXT, CIC))
    l.go()
    open_it(l)
    last = lambda: json.load(open(l.profiles + "/Local State")).get("profile", {}).get("last_used")
    l.wait("the other Connector is there", lambda: l.state()["web"]["elsewhere"] == 1, 60, l.where)
    l.wait("the other profile is the one used last", lambda: last() == "Profile 1", 60, last)
    l.switch("b")
    seen = windows(l, 40)
    journal(l)
    print("   our pages, in seconds:", seen)
    l.cic_on("b")
    check(len(started(l, OURS)) == 2 and seen.get("0.", 0) < 5, "the one in the other profile closed at once")
    that_one_alone(l)


def scenario_cic_elsewhere(l):
    """The Connector is in two profiles, Claude in Chrome in the other one only: it is said, and one window opens to know it."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    another_profile(l, (EXT, CIC), first=(EXT,))
    l.open_browser(access="1")
    l.start()
    base.connected(l)
    open_it(l)
    l.wait("the other Connector is there", lambda: l.state()["web"]["elsewhere"] == 1, 60, l.where)
    l.switch("b")
    l.holds("Claude in Chrome", "not_installed")
    check(not windows(l, 90) and len(started(l)) == 1, "one window, and none since")
    journal(l)
    that_one_alone(l)


def scenario_move_no_session(l):
    """claude.ai has no session of the account: nothing is touched, they are asked once, and it follows once they signed in."""
    l.computer("a", "b", on="a", cic={}, sessions=["a"])
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("they are asked", l.told, 60, l.where)
    l.holds("Claude in Chrome", "sign_in")
    time.sleep(20)
    journal(l)
    check(l.session() == "S-a" and l.web.cic["account"] == "a@example.com" and l.web.cic["outs"] == 0, "claude.ai and Claude in Chrome are as they were")
    check(len(l.told()) == 1 and "b@example.com" in l.told()[0], "asked once")
    l.tidy()
    page = l.tab("/login?email=b@example.com")
    l.wait("they signed in", lambda: "b" in l.web.signed, 30)
    l.cdp("Target.closeTarget", targetId=page)
    l.idle(30)
    l.cic_on("b")
    check(len(l.told()) == 1, "nothing more was asked")


def scenario_move_refused(l):
    """claude.ai no longer takes the session saved for the account: the same."""
    l.computer("a", "b", on="a", cic={})
    # Signed out over there: the server knows the key no more.
    l.web.bound["S-b"] = "gone"
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("they are asked", l.told, 90, l.where)
    time.sleep(10)
    journal(l)
    l.back("S-a")
    check(l.web.cic["account"] == "a@example.com" and l.web.cic["outs"] == 0, "Claude in Chrome is as it was")
    check(len(l.told()) == 1, "asked once")
    l.tidy()


def scenario_move_menu(l):
    """Claude in Chrome's account menu, which has Log out, and may have the keyboard: it is open for a moment only."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
    l.switch("b")
    end, spans, since, page = time.time() + 60, [], None, None
    while time.time() < end and l.web.cic["account"] != "b@example.com":
        try:
            page = page or l.attach(OURS)[1]
            there = l.cdp("Runtime.evaluate", session=page, expression="!!document.querySelector('[role=menu]')", returnByValue=True)["result"].get("value")
        except (AssertionError, RuntimeError):
            page = there = None
        if there and since is None:
            since = time.time()
        elif since is not None and not there:
            spans.append(round(time.time() - since, 1))
            since = None
        time.sleep(0.05)
    check(spans and max(spans) < 2, f"in seconds: {spans}")
    l.cic_on("b")
    journal(l)


def scenario_move_offline(l):
    """claude.ai does not answer: nothing is touched nor asked, and it follows once it does."""
    l.computer("a", "b", on="a", cic={})
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.web.offline = True
    l.switch("b")
    l.holds("Claude in Chrome", "offline")
    time.sleep(10)
    journal(l)
    check(l.session() == "S-a" and l.web.cic["account"] == "a@example.com" and l.web.cic["outs"] == 0, "claude.ai and Claude in Chrome are as they were")
    check(not l.told() and not started(l), "without a word, nor a window that opens to find it out")
    l.web.offline = False
    l.cic_on("b", 420)
    l.back("S-a")
    l.tidy()


def scenario_move_killed(l):
    """The service is killed in the middle: the next one puts claude.ai back, and finishes."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("Claude in Chrome is signed out", lambda: l.web.cic["outs"] == 1, 90)
    l.stop(signal.SIGKILL)
    check(not l.web.cic["signed"], "killed in the middle")
    l.start()
    l.wait("the service answers", lambda: l.state().get("web"), 30)
    check(l.state()["web"]["cic_account"] != "a", "Claude in Chrome is not shown on an account it is not on")
    l.cic_on("b", 180)
    l.back("S-a")
    journal(l)
    l.tidy()


def scenario_move_in_use(l):
    """They write on claude.ai: it waits; what they typed is there afterwards."""
    l.computer("a", "b", on="a", cic={})
    l.idle(0)
    l.go()
    page = l.tab("/chat")
    l.wait("the page is there", lambda: l.run_in("https://claude.ai/chat", "document.readyState") == "complete", 20)
    l.run_in("https://claude.ai/chat", "document.querySelector('textarea').value = 'half a sentence'")
    l.cdp("Target.activateTarget", targetId=page)
    time.sleep(1)
    l.switch("b")
    l.holds("Claude in Chrome", "in_use")
    time.sleep(30)
    check(l.session() == "S-a" and l.web.cic["account"] == "a@example.com", "nothing moves while they write")
    l.idle(30)
    l.cic_on("b", 240)
    l.back("S-a")
    journal(l)
    check(l.run_in("https://claude.ai/chat", "document.querySelector('textarea').value") == "half a sentence", "what they typed is there")


def scenario_move_unlisted(l):
    """claude.ai is on an account outside the list: Claude in Chrome follows, and claude.ai is on theirs again."""
    l.computer("a", "b", on="a", cic={}, claude_ai="zed")
    l.idle(30)
    l.open_browser(access="1")
    l.start()
    l.wait("the service sees it", lambda: l.state()["web"].get("unknown_email") == "zed@example.com", 60)
    l.switch("b")
    l.cic_on("b")
    l.back("S-zed")
    journal(l)
    l.tidy()


def scenario_web_unlisted(l):
    """claude.ai follows Claude Code, and they put it on an account outside the list: it is theirs."""
    l.computer("a", "b", on="a", cic={}, claude_ai="zed", cic_follow=False, web_follow=True)
    l.idle(30)
    l.open_browser(access="1")
    l.start()
    l.wait("the service sees it", lambda: l.state()["web"].get("unknown_email") == "zed@example.com", 60)
    time.sleep(10)
    l.switch("b")
    l.holds("claude.ai", "theirs")
    time.sleep(10)
    journal(l)
    check(l.session() == "S-zed", "claude.ai is on their account")
    l.tidy()


def scenario_web_closed(l):
    """claude.ai follows a switch made while the browser was closed, once it is open."""
    l.computer("a", "b", "c", on="a", cic={}, cic_follow=False, web_follow=True)
    l.idle(30)
    l.start()
    l.wait("the service answers", lambda: l.state().get("web"), 30)
    l.switch("c")
    l.switch("b")
    l.open_browser(access="1", forget=False)
    l.back("S-b")
    l.wait("their pages are on it", lambda: ("claude.ai/one", "b") in l.web.seen and ("claude.ai/two", "b") in l.web.seen, 30)
    journal(l)


def scenario_only_claude_code(l):
    """They switch Claude Code alone: the browser stays as it is, after a restart too."""
    l.computer("a", "b", on="a", cic={}, web_follow=True)
    l.idle(30)
    l.go()
    l.switch("b", web=False, cic=False)
    time.sleep(20)
    l.stop()
    l.start()
    time.sleep(25)
    journal(l)
    check(l.session() == "S-a" and l.web.cic["account"] == "a@example.com" and l.web.cic["outs"] == 0, "the browser is as it was")
    l.tidy()


def scenario_unused(l):
    """No session uses it: a switch, then a new start of the service, leave it alone; the first call moves it, and waits for that."""
    l.computer("a", "b", on="a", cic={}, used=False)
    l.idle(30)
    l.go()
    l.switch("b")
    l.holds("Claude in Chrome", "unused")
    time.sleep(10)
    l.stop()
    l.start()
    time.sleep(20)
    l.untouched()
    check(l.session() == "S-a" and not l.told(), "nothing was touched nor said")
    l.tidy()
    held = l.calls_it()
    print("   the call was held %.1f s" % held)
    check(l.web.cic["signed"] and l.web.cic["account"] == "b@example.com", "it was on b when the call went on")
    check(l.web.cic["outs"] == 1 and held < 45, "for as long as the move")
    l.back("S-a")
    check(l.calls_it() < 2, "the next call goes at once")
    journal(l)
    check(l.events("cic.signed_out"), "what that cost is in the journal")
    l.tidy()


def scenario_unused_follows(l):
    """It follows claude.ai, « claude.ai follows » is off, and no session uses it: claude.ai stays where it is until one does."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"]}, used=False)
    l.kept(account="a", follows_site=True)
    l.idle(30)
    l.go()
    l.switch("b")
    l.holds("Claude in Chrome", "unused")
    time.sleep(10)
    check(l.session() == "S-a", "claude.ai stays")
    print("   the call was held %.1f s" % l.calls_it())
    l.untouched("b")
    l.back("S-b")
    journal(l)


def scenario_stops_following(l):
    """It followed claude.ai before and does not any more, and no session uses it: it is left as it is."""
    l.computer("a", "b", on="a", cic={}, used=False, web_follow=True)
    l.kept(account="a", follows_site=True)
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("it is known not to follow", lambda: l.state()["web"]["cic_follows_site"] is False, 90, l.where)
    l.holds("Claude in Chrome", "unused")
    journal(l)
    l.untouched()


def no_claude_ai(l):
    """Their pages of claude.ai are closed; another one is open."""
    l.cdp("Target.createTarget", url="https://platform.claude.com/docs")
    for t in l.cdp("Target.getTargets")["targetInfos"]:
        if t["type"] == "page" and t["url"].startswith("https://claude.ai/"):
            l.cdp("Target.closeTarget", targetId=t["targetId"])
    l.wait("no page of claude.ai is open", lambda: l.pages() == ["https://platform.claude.com/docs"], 10, l.pages)


def scenario_follows_slowly(l):
    """It follows claude.ai and takes twelve seconds, no page of claude.ai's being open: what is saved in it stays."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"], "slow": 12000})
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    no_claude_ai(l)
    l.switch("b")
    l.cic_on("b")
    time.sleep(6)
    journal(l)
    l.untouched("b")
    check(l.pages() == ["https://platform.claude.com/docs"], "no page of ours is left")


def scenario_signed_out_with_claude_ai(l):
    """They are signed out of claude.ai, and Claude in Chrome, which follows it, with them: at a switch it goes to the account."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"]})
    l.idle(30)
    l.go()
    l.cdp("Storage.clearCookies")
    l.run_in("https://claude.ai/one", "location.reload()")
    l.wait("it is out", lambda: (l.web.cic.get("stop") or {}).get("kind") == "signed_out", 20, lambda: json.dumps(l.web.cic))
    time.sleep(4)
    l.switch("b")
    l.cic_on("b", 60)
    journal(l)
    l.untouched("b")


def scenario_by_hand(l):
    """It follows claude.ai, which they put on another account later: it is shown there, and stays until the next switch."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"]})
    l.idle(30)
    l.go()
    l.switch("b")
    l.cic_on("b")
    l.back("S-b")
    time.sleep(6)
    l.sign_in(l.cdp, "a")
    l.run_in("https://claude.ai/one", "location.reload()")
    l.cic_on("a", 40)
    check(l.calls_it() < 2, "nothing waits for what they chose")
    time.sleep(8)
    journal(l)
    l.untouched("a")
    check(l.session() == "S-a", "and claude.ai is where they put it")


def scenario_wrong_account(l):
    """They see five seconds later that they chose the wrong account: Claude in Chrome was not signed out for it."""
    l.computer("a", "b", on="a", cic={})
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    time.sleep(5)
    l.switch("a")
    time.sleep(30)
    journal(l)
    l.untouched()
    l.back("S-a")
    l.tidy()


def scenario_not_there(l):
    """No Claude in Chrome in that browser: no call is held, and nothing opens."""
    l.extensions = lambda: {EXT: l.ext}
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.open_browser(access="1")
    l.start()
    base.connected(l)
    l.switch("b")
    l.holds("Claude in Chrome", "not_installed")
    check(max(l.calls_it() for _ in range(3)) < 2, "no call is held")
    journal(l)
    l.tidy()


def scenario_guided(l):
    """The accessibility cannot work here: they press Claude in Chrome's buttons themselves, and claude.ai is on their own account again."""
    l.computer("a", "b", on="a", cic={}, claude_ai="zed")
    l.write(l.bin + "/no-bindings", '#!/bin/sh\nexec /usr/bin/python3 -S "$@"\n', 0o755)
    l.env["BASCULE_TEST_PYTHON"] = l.bin + "/no-bindings"
    l.idle(0)
    l.open_browser(access="1")
    l.start()
    l.wait("the service sees it", lambda: l.state()["web"].get("unknown_email") == "zed@example.com", 60)
    l.wait("the accessibility cannot work", lambda: l.state()["web"].get("a11y") == "no_gi", 90, l.where)
    r = l.ask("web.cic_begin", to="b")
    check(r["ok"] and r["result"]["mode"] == "guided", "they press the buttons themselves")
    l.wait("its page is there", lambda: any(p.startswith(OURS) for p in l.pages()), 60, l.pages)
    time.sleep(15)
    check(any(p.startswith(OURS) for p in l.pages()), "it stays for as long as they need")
    for say, there in (("log_out", lambda: l.web.cic["outs"] == 1), ("sign_in", lambda: l.web.cic["account"] == "b@example.com")):
        l.run_in(OURS, "chrome.runtime.sendMessage({ type: '%s' }).then(() => 1)" % say)
        l.wait(say, there, 60, lambda: json.dumps(l.web.cic))
    l.cic_on("b")
    l.back("S-zed")
    journal(l)
    l.tidy()


def scenario_consent_refused(l):
    """Anthropic wants a more recent sign-in of b: Claude in Chrome is signed in again on a, and they hear what it lost."""
    l.computer("a", "b", on="a", cic={}, notify=True)
    l.web.cic_again, l.web.person = {"b"}, lambda email: None
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("it failed", lambda: l.events("cic.failed"), 240, l.where)
    l.back("S-a")
    l.holds("Claude in Chrome", "sign_in")
    journal(l)
    s = l.web.cic
    check(s["signed"] and s["account"] == "a@example.com" and s["outs"] == 1, f"it is signed in again where it was {json.dumps(s)}")
    told = l.told()
    check([sum(w in t for t in told) for w in ("scheduled tasks", "Sign b@example.com in")] == [1, 1], f"each is said once {told}")
    l.tidy()


def scenario_consent_changed(l):
    """claude.ai's consent for b is a page nobody knows, for a moment: Claude in Chrome is signed in again on a, and is on b at the next try, by itself."""
    l.computer("a", "b", on="a", cic={})
    l.web.cic_changed = {"b"}
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("it failed", lambda: l.events("cic.failed"), 300, l.where)
    l.back("S-a")
    l.tidy()
    s = l.web.cic
    check(s["signed"] and s["account"] == "a@example.com" and s["outs"] == 1, f"it is signed in again where it was {json.dumps(s)}")
    l.web.cic_changed = set()
    l.cic_on("b", 300)
    journal(l)
    check(l.web.cic["outs"] == 2 and len(l.events("cic.failed")) == 1, "at the first try after that")
    l.back("S-a")


CONSENT_PAGE = "https://claude.ai/oauth/authorize"


def scenario_captcha(l):
    """claude.ai answers the press of its consent with a captcha: the page is left to the person, in front of them, and it goes on from their answer. The next time they close it: nothing is tried again before they ask, and the consent is theirs to press."""
    l.computer("a", "b", on="a", cic={}, notify=True)
    l.web.captcha = {"a", "b"}
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    stage = lambda: (l.state()["web"].get("cic_flow") or {}).get("stage")
    l.switch("b")
    l.wait("the page is theirs", lambda: stage() == "check", 90, l.where)
    check(l.web.pressed == 1, f"it was pressed once {l.web.pressed}")
    check(l.run_in(CONSENT_PAGE, "document.visibilityState") == "visible", "it is in front of them")
    time.sleep(20)
    check(l.web.pressed == 1 and stage() == "check", "nothing is pressed while they answer")
    # Behind another page: their click on the notification brings it back.
    l.cdp("Target.activateTarget", targetId=l.attach(OURS)[0])
    l.wait("it is behind", lambda: l.run_in(CONSENT_PAGE, "document.visibilityState") == "hidden", 10)
    check(l.ask("web.cic_begin", to="b")["result"]["mode"] == "auto", "they click on it")
    l.wait("it is in front again", lambda: l.run_in(CONSENT_PAGE, "document.visibilityState") == "visible", 10)
    l.run_in(CONSENT_PAGE, "answer()")
    l.cic_on("b", 60)
    journal(l)
    l.back("S-a")
    l.tidy()
    told = [t for t in l.told() if "wants to see that it is you" in t]
    check(len(told) == 1, f"they are told once {told}")
    # They close it.
    l.switch("a")
    l.wait("the page is theirs", lambda: stage() == "check", 90, l.where)
    l.cdp("Target.closeTarget", targetId=l.attach(CONSENT_PAGE)[0])
    l.wait("it is given up", lambda: l.events("cic.failed"), 15, l.where)
    l.holds("Claude in Chrome", "check")
    check(l.events("cic.failed")[0]["data"]["cause"] == "check" and l.web.cic["outs"] == 2, "it is not signed in again elsewhere")
    pressed = l.web.pressed
    l.calls_it()
    time.sleep(70)
    check(len(l.events("cic.failed")) == 1 and l.web.pressed == pressed, "nothing is tried again without them")
    check(sum("Nobody answered" in t for t in l.told()) == 1, f"they are asked once {l.told()}")
    # Their click on it.
    l.web.captcha = set()
    check(l.ask("web.cic_begin", to="a")["result"]["mode"] == "auto", "they open it again")
    l.wait("the consent is theirs", lambda: stage() == "check", 60, l.where)
    seen = len(l.web.seen)
    time.sleep(15)
    check(stage() == "check" and not [s for s in l.web.seen[seen:] if s[0] == "claude.ai/seen"], "nobody presses it for them")
    l.run_in(CONSENT_PAGE, "document.getElementById('yes').click()")
    l.cic_on("a", 60)
    l.tidy()


def scenario_consent_slow(l):
    """claude.ai takes twenty seconds to answer the press of its consent, on a computer with much to do: it is pressed once, and its page comes in front meanwhile."""
    l.computer("a", "b", on="a", cic={})
    l.web.looks = 20000
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("it is pressed", lambda: l.web.pressed, 90, l.where)
    seen = lambda: l.run_in(CONSENT_PAGE, "document.visibilityState")
    check(seen() == "hidden", "behind the page in view")
    l.wait("it comes in front", lambda: seen() == "visible", 18, seen)
    l.cic_on("b", 60)
    journal(l)
    check(l.web.pressed == 1 and not l.events("cic.failed"), f"it was pressed once {l.web.pressed}")
    came = l.events("cic.switched")[-1]["data"]["consent"]
    check(came["presses"] == 1 and came["ms"] > 19000, f"the journal has it {came}")
    l.back("S-a")
    l.tidy()


def scenario_consent_slow_alone(l):
    """The same with no page of claude.ai open, and a consent page that takes eleven seconds to load: Claude in Chrome's own page is in view again once it is through, and its Log in was pressed once."""
    l.computer("a", "b", on="a", cic={})
    l.web.looks, l.web.loads = 20000, 11
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    no_claude_ai(l)
    l.switch("b")
    l.cic_on("b", 120)
    journal(l)
    check((l.web.consents, l.web.pressed) == (1, 1) and not l.events("cic.failed"), f"it was opened once, and pressed once {l.web.consents} {l.web.pressed}")
    time.sleep(3)
    check(l.pages() == ["https://platform.claude.com/docs"], "no page of ours is left")


def scenario_consent_never(l):
    """claude.ai never answers the press of its consent: it is given up, and what its page said is kept. It goes there at the next try."""
    l.computer("a", "b", on="a", cic={})
    l.web.looks = 3600000
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("it is pressed", lambda: l.web.pressed, 90, l.where)
    t0 = time.time()
    l.web.looks = 0  # the way back, and the next try
    l.wait("it failed", lambda: l.events("cic.failed"), 200, l.where)
    print("   %.0f s after the first press" % (time.time() - t0))
    journal(l)
    came = l.events("cic.failed")[0]["data"]
    check(came["error"] == "claude.ai's consent was not accepted" and came["cause"] == "other", f"it is said {came}")
    check(came["consent"]["presses"] == 2 and came["consent"]["said"] == "Authorizing…", "the journal has what its page said")
    check(l.web.pressed == 3, f"the Connector pressed it twice, and the accessibility once {l.web.pressed}")
    l.cic_on("b", 180)
    l.back("S-a")
    l.tidy()


def checks(l):
    """claude.ai's page waits for them."""
    l.wait("the page is theirs", lambda: (l.state()["web"].get("cic_flow") or {}).get("stage") == "check", 90, l.where)


def scenario_captcha_switch(l):
    """Claude Code goes to a third account while claude.ai waits to see them: Claude in Chrome goes there, and they are asked for nothing any more."""
    l.computer("a", "b", "c", on="a", cic={}, notify=True)
    l.web.captcha = {"b"}
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    checks(l)
    l.switch("c")
    l.cic_on("c", 90)
    journal(l)
    check(not l.events("cic.failed") and l.web.cic["outs"] == 1, "nothing failed, and it was signed out once")
    l.back("S-a")
    l.tidy()


def scenario_captcha_killed(l):
    """The service stops as claude.ai waits to see them: the next one leaves that consent to them, and begins nothing by itself."""
    l.computer("a", "b", on="a", cic={}, notify=True)
    l.web.captcha = {"b"}
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    checks(l)
    pressed = l.web.pressed
    l.stop(signal.SIGKILL)
    l.start()
    l.wait("the service answers", lambda: l.state().get("web"), 30)
    l.holds("Claude in Chrome", "check")
    l.back("S-a")
    time.sleep(75)
    journal(l)
    check(l.web.pressed == pressed and not l.events("cic.failed"), "nothing is tried again without them")
    l.tidy()
    l.web.captcha = set()
    check(l.ask("web.cic_begin", to="b")["result"]["mode"] == "auto", "they open it again")
    checks(l)
    l.run_in(CONSENT_PAGE, "document.getElementById('yes').click()")
    l.cic_on("b", 60)
    l.tidy()


def scenario_captcha_by_hand(l):
    """claude.ai wanted to see them, and they were not there: they sign Claude in Chrome in themselves later, and nothing waits for them any more."""
    l.computer("a", "b", on="a", cic={}, notify=True)
    l.web.captcha = {"b"}
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    l.switch("b")
    checks(l)
    l.cdp("Target.closeTarget", targetId=l.attach(CONSENT_PAGE)[0])
    l.holds("Claude in Chrome", "check", 20)
    l.tidy()
    l.web.captcha = set()
    l.sign_in(l.cdp, "b")
    page = f"chrome-extension://{CIC}/options.html"
    its = l.cdp("Target.createTarget", url=page)["targetId"]
    l.wait("its page is there", lambda: page in l.pages(), 20, l.pages)
    l.run_in(page, "chrome.runtime.sendMessage({ type: 'sign_in' }).then(() => 1)")
    l.wait("its consent is there", lambda: any(p.startswith(CONSENT_PAGE) for p in l.pages()), 20, l.pages)
    l.run_in(CONSENT_PAGE, "document.getElementById('yes').click()")
    l.cic_on("b", 60)
    journal(l)
    check(l.state()["web"].get("cic_hold") is None and len(l.events("cic.failed")) == 1, "nothing waits any more")
    l.cdp("Target.closeTarget", targetId=its)


def scenario_no_plan(l):
    """claude.ai is on an account whose plan does not have Claude in Chrome, which follows it and says so: at a switch it goes to the account."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"], "free": ["a@example.com"], "signed": False, "stop": {"kind": "free"}})
    l.idle(30)
    l.go()
    l.switch("b")
    l.cic_on("b", 90)
    journal(l)
    l.untouched("b")
    l.back("S-b")


def scenario_asked_then_signed_in(l):
    """They ask for Claude in Chrome on b with the browser closed, then sign c in: the browser opened for that ends as it began."""
    l.computer("a", "b", "c", on="a", cic={})
    l.account("c", l.slot("c"))
    l.idle(0)
    l.start()
    base.answers(l)
    l.ask("web.cic_begin", to="b")
    base.said(base.renew(l, "c"))
    l.wait("the browser ends by itself", lambda: not l.chromes(), 60, l.where)
    time.sleep(8)
    journal(l)
    check(len(started(l)) == 1 and not l.chromes(), "it was opened once")
    l.holds("Claude in Chrome", "browser")
    l.stop()
    key, pages = l.browser_after()
    check((key, pages) == ("S-a", PAGES), f"claude.ai and their pages are as they were ({key} {pages})")


def scenario_frozen(l):
    """Their Chrome does not answer for half a minute (a computer out of memory), nobody is there, and Claude Code switches: it keeps its windows."""
    l.computer("a", "b", on="a", cic={})
    l.kept(account="a", used_ms=now())
    l.idle(30)
    l.go()
    chrome, pages = l.chromes()[0], l.pages()
    os.kill(chrome, signal.SIGSTOP)
    try:
        l.switch("b")
        time.sleep(35)
        with open(f"/proc/{chrome}/stat") as f:
            how = f.read().rsplit(")", 1)[1].split()[0]
    finally:
        os.kill(chrome, signal.SIGCONT)
    check(how == "T" and l.chromes() == [chrome] and not started(l), f"it is the same one, and nothing was started ({how})")
    l.wait("its windows are there", lambda: l.pages() == pages, 20, l.pages)
    l.cic_on("b", 200)
    journal(l)
    l.back("S-a")
    l.tidy()


def scenario_unlisted_slowly(l):
    """claude.ai is on their account outside the list and says so slowly as the service starts: where Claude in Chrome follows it, both stay."""
    l.computer("a", "b", on="b", cic={"account": "a", "follow": True, "known": ["a", "b"]}, claude_ai="zed")
    l.kept(follows_site=True, other=True, used_ms=now())
    l.idle(30)
    l.web.slow = 4
    l.open_browser(access="1")
    l.start()
    l.wait("the service sees it", lambda: l.state()["web"].get("unknown_email") == "zed@example.com", 90)
    l.holds("Claude in Chrome", "theirs")
    time.sleep(20)
    journal(l)
    check(l.session() == "S-zed", "claude.ai is on their account")
    l.tidy()


def scenario_web_asked(l):
    """claude.ai no longer takes the session of the account it has to follow to: they sign in in the window opened for that, and it follows."""
    l.computer("a", "b", on="a", cic={}, cic_follow=False, web_follow=True)
    l.web.bound["S-b"] = "gone"
    l.idle(30)
    l.go()
    l.switch("b")
    l.wait("they are asked", l.told, 90, l.where)
    l.holds("claude.ai", "sign_in")
    l.back("S-a")
    l.idle(0)
    l.ask("renew.start", account="b", only=True, by="notification")
    l.wait("the window is over", lambda: l.events("sitting.end"), 120)
    # Their page of claude.ai is in front: it waits for them to leave.
    l.holds("claude.ai", "in_use")
    l.idle(30)
    l.wait("claude.ai has followed", lambda: (l.session() or "").startswith("F-b") and not l.state()["web"]["web_pending"], 90, l.where)
    time.sleep(10)
    journal(l)
    check((l.session() or "").startswith("F-b"), "and stays there")


def scenario_web_and_renewal(l):
    """The browser comes back with two things owed: claude.ai follows a switch, and the sign-in of the account it is on is renewed."""
    l.computer("a", "b", on="a", cic={}, cic_follow=False, web_follow=True, auto_renew=True)
    l.account("a", l.dir + "/main", days=2)
    l.web.slow = 0.6
    l.idle(30)
    l.start()
    base.answers(l)
    l.switch("b")
    time.sleep(8)
    l.open_browser(access="1", forget=False)
    l.wait("the renewal was tried", lambda: l.events("renew.again", "renew.failed", "renew.done"), 150, l.where)
    time.sleep(20)
    journal(l)
    check(l.session() == "S-b", f"claude.ai is on b ({l.session()})")


def last(l, page):
    """The account a page of theirs was last loaded with."""
    return next((who for url, who in reversed(l.web.seen) if "https://" + url == page), None)


def scenario_web_frozen(l):
    """Chrome froze one of their pages of claude.ai, where they are writing: it follows all the same, that page stays as it is, and the others are loaded with the account."""
    l.computer("a", "b", on="a", cic={}, cic_follow=False, web_follow=True)
    l.idle(30)
    l.go()
    l.run_in(PAGES[0], "(() => { const e = document.createElement('div'); e.id = 'draft'; e.contentEditable = 'true'; e.innerText = 'half a sentence'; document.body.append(e); })()")
    s = l.attach(PAGES[0])[1]
    l.cdp("Page.enable", session=s)
    l.cdp("Page.setWebLifecycleState", session=s, state="frozen")
    l.switch("b")
    l.wait("it is said", lambda: l.events("web.switched", "web.switch_failed"), 40, l.where)
    l.wait("the other page is loaded with it", lambda: last(l, PAGES[1]) == "b", 20, lambda: str(l.web.seen[-6:]))
    journal(l)
    check(not l.events("web.switch_failed"), "nothing failed")
    time.sleep(3)
    l.cdp("Page.setWebLifecycleState", session=s, state="active")
    text = l.run_in(PAGES[0], "(document.getElementById('draft') || {}).innerText || ''")
    check(text == "half a sentence", f"what they were writing is there ({text!r})")


def scenario_web_back_at_once(l):
    """claude.ai follows; they see at once that they chose the wrong account, and go back while claude.ai is on its way there."""
    l.computer("a", "b", on="a", cic={}, cic_follow=False, web_follow=True)
    l.idle(30)
    l.web.slow = 0.6
    l.go()
    l.switch("b")
    l.wait("claude.ai is on b", lambda: l.session() == "S-b", 40, l.session)
    l.switch("a")
    time.sleep(8)
    l.back("S-a")
    journal(l)


def scenario_web_unsaid(l):
    """They have just signed in again, and claude.ai answers with an error page for a moment: claude.ai does not leave that session before it is saved."""
    l.computer("a", "b", on="a", cic={}, cic_follow=False, web_follow=True)
    l.idle(30)
    l.go()
    saved = lambda: next(c["value"] for c in json.load(open(l.slot("a") + "/web-session.json"))["cookies"] if c["name"] == "sessionKey")
    l.web.flaky = "a"
    page = l.tab("/session?as=a&from=/new")
    l.wait("they signed in again", lambda: (l.session() or "").startswith("F-a"), 20, l.session)
    new = l.session()
    l.cdp("Target.closeTarget", targetId=page)
    time.sleep(4)
    l.switch("b")
    time.sleep(20)
    check(l.session() == new and saved() != new, "claude.ai is still on it")
    l.web.flaky = None
    l.wait("it is saved", lambda: saved() == new, 90, saved)
    journal(l)


SCENARIOS = {k[len("scenario_"):].replace("_", "-"): f for k, f in list(globals().items()) if k.startswith("scenario_")}

if __name__ == "__main__":
    # A window is minimized for good in a compositor only, and only there does Chrome know which profile was used last.
    base.main(SCENARIOS, Lab, "--moves", wayland=("move-minimized", "two-connectors"))
