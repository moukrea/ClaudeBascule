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

# A page of claude.ai's where the person writes.
CHAT = """<!doctype html><meta charset="utf-8"><title>Claude</title><p>%s</p><textarea autofocus></textarea>"""


class Web(base.Web):
    def __init__(self, lab):
        # What Claude in Chrome is on, each time that changed; accounts claude.ai wants signed in again for it.
        self.cics, self.others, self.profiles, self.cic_again = [], [], False, set()
        super().__init__(lab)

    @property
    def cic(self):
        return self.cics[-1] if self.cics else {}

    def more(self, page, host, path, who, q):
        if host != "claude.ai":
            return False
        if path == "/cic":
            # That of their other profile, where claude.ai is on zed.
            (self.others if self.profiles and who == "zed" else self.cics).append(json.loads(q["state"]))
            page.send(200, "")
        elif path == "/oauth/authorize" and q.get("client_id") == CIC_CLIENT and who and who not in self.cic_again:
            page.send(200, CONSENT % {"email": who + "@example.com", "who": who, "cic": CIC, "real": "true" if self.real_press else "false"})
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
    l.web.profiles = True
    l.idle(30)
    default, other = l.profiles + "/Default/Preferences", l.profiles + "/Profile 1/Preferences"
    v = json.load(open(default))
    del v["extensions"]["settings"][EXT]
    v["extensions"]["settings"] = {CIC: v["extensions"]["settings"][CIC]}
    v["session"] = {"restore_on_startup": 5}
    l.write(other, json.dumps({k: v[k] for k in ("extensions", "session")}))
    l.go()
    second = [CHROME, *l.flags, "--user-data-dir=" + l.profiles, "--profile-directory=Profile 1", "https://claude.ai/three"]
    subprocess.run(second, env={**l.env, "HOME": l.dir + "/elsewhere"}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
    l.wait("it is open there too", lambda: "https://claude.ai/three" in l.pages(), 30, l.pages)
    theirs = [t for t in l.cdp("Target.getTargets")["targetInfos"] if t["url"] == "https://claude.ai/three"][0]
    l.cdp("Storage.setCookies", browserContextId=theirs["browserContextId"], cookies=[{"name": c["name"], "value": c["value"], "domain": c["domain"], "path": "/", "secure": True, "httpOnly": c["httpOnly"], "expires": c["expirationDate"]} for c in l.cookies("zed")])
    l.run_in("https://claude.ai/three", "location.reload()")
    time.sleep(3)
    l.switch("b")
    l.cic_on("b")
    time.sleep(3)
    journal(l)
    seen = {json.dumps([s["account"], s["outs"]]) for s in l.web.others}
    check(len(seen) <= 1, f"the other profile's Claude in Chrome was not touched {seen}")
    one = l.run_in("https://claude.ai/one", "fetch('/api/account').then((r) => r.json()).then((a) => a.email_address)")
    check(one == "a@example.com", f"claude.ai is back on a there ({one})")
    check(l.pages() == sorted([*PAGES, "https://claude.ai/three"]), "no page of ours is left")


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


def scenario_move_offline(l):
    """claude.ai does not answer: nothing is touched nor asked, and it follows once it does."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
    l.web.offline = True
    l.switch("b")
    l.holds("Claude in Chrome", "offline")
    time.sleep(10)
    journal(l)
    check(l.session() == "S-a" and l.web.cic["account"] == "a@example.com" and l.web.cic["outs"] == 0, "claude.ai and Claude in Chrome are as they were")
    check(not l.told(), "without a word")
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


def scenario_follows_slowly(l):
    """It follows claude.ai and takes twelve seconds, no page of claude.ai's being open: what is saved in it stays."""
    l.computer("a", "b", on="a", cic={"follow": True, "known": ["a", "b"], "slow": 12000})
    l.idle(30)
    l.go()
    l.cdp("Target.createTarget", url="https://platform.claude.com/docs")
    for t in l.cdp("Target.getTargets")["targetInfos"]:
        if t["type"] == "page" and t["url"].startswith("https://claude.ai/"):
            l.cdp("Target.closeTarget", targetId=t["targetId"])
    l.wait("no page of claude.ai is open", lambda: l.pages() == ["https://platform.claude.com/docs"], 10, l.pages)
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


SCENARIOS = {k[len("scenario_"):].replace("_", "-"): f for k, f in list(globals().items()) if k.startswith("scenario_")}

if __name__ == "__main__":
    # A window is minimized for good in a compositor only.
    base.main(SCENARIOS, Lab, "--moves", wayland=("move-minimized",))
