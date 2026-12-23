#!/usr/bin/env python3
# End to end, on Linux: claude.ai and Claude in Chrome follow a switch of Claude Code. The computer of
# tools/renew-e2e.py (the real service, a real Chrome with a throwaway profile, the real Connector, stand-ins for
# claude.ai, Claude Code, Anthropic and the desktop), with a stand-in for Claude in Chrome that has its id, its options
# page and its steps (tools/claude-in-chrome).
#   tools/cic-e2e-linux.sh --moves [scenario...] runs it, in a session of its own (display, D-Bus, accessibility bus).
import importlib.util, json, os, shutil, signal, socket, sys, time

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
        self.cics, self.cic_again = [], set()
        super().__init__(lab)

    @property
    def cic(self):
        return self.cics[-1] if self.cics else {}

    def more(self, page, host, path, who, q):
        if host != "claude.ai":
            return False
        if path == "/cic":
            self.cics.append(json.loads(q["state"]))
            page.send(200, "")
        elif path == "/oauth/authorize" and q.get("client_id") == CIC_CLIENT and who and who not in self.cic_again:
            page.send(200, CONSENT % {"email": who + "@example.com", "who": who, "cic": CIC, "real": "true" if self.real_press else "false"})
        elif path in ("/one", "/two", "/chat"):
            page.send(200, CHAT % path)
        else:
            return False
        return True


class Lab(base.Lab):
    WEB = Web

    def extensions(self):
        return {EXT: self.ext, CIC: self.dir + "/claude-in-chrome"}

    def computer(self, *names, on, cic, claude_ai=None, sessions=None, **settings):
        """Accounts `names`, Claude Code on `on`; Claude in Chrome's first state; claude.ai on `claude_ai`."""
        self.settings(names, **{"cic_follow": True, "auto_renew": False, **settings})
        for n in names:
            self.account(n, self.dir + "/main" if n == on else self.slot(n), days=20, session=sessions is None or n in sessions)
        shutil.copytree(ROOT + "/tools/claude-in-chrome", self.dir + "/claude-in-chrome")
        who = cic.pop("account", on)
        state = {"account": who and who + "@example.com", "signed": bool(who), "shortcuts": ["mine"], "known": [n + "@example.com" for n in cic.pop("known", [who] if who else [])], **cic}
        self.write(self.dir + "/claude-in-chrome/start.json", json.dumps(state))
        self.launcher("env", "ACCESSIBILITY_ENABLED=1", CHROME, "--force-renderer-accessibility")
        self.prepare(claude_ai or on)

    def go(self, access="1"):
        """The person's Chrome is open, then the service starts, and it knows where everything is."""
        self.open_browser(access=access)
        self.start()
        base.connected(self)
        self.wait("Claude in Chrome is there", lambda: self.web.cic, 20)

    def ask(self, method, **params):
        with socket.socket(socket.AF_UNIX) as c:
            c.settimeout(150)
            c.connect(self.dir + "/state/bascule.sock")
            c.sendall(json.dumps({"id": 1, "method": method, "params": params}).encode() + b"\n")
            return json.loads(c.makefile().readline())

    def state(self):
        return self.ask("state")["result"]

    def switch(self, to, **follow):
        r = self.ask("switch", to=to, **follow)
        check(r["ok"], f"Claude Code goes to {to} {r.get('error', '')}")

    def cic_on(self, who, secs=120):
        self.wait(f"Claude in Chrome is on {who}", lambda: self.web.cic["signed"] and self.web.cic["account"] == who + "@example.com", secs, lambda: json.dumps(self.web.cic))
        self.wait("the service knows", lambda: self.state()["web"]["cic_account"] == who, 30, lambda: str(self.state()["web"]))

    def tidy(self):
        """No page of ours is left, and theirs were not loaded again."""
        self.left_alone()

    def attach(self, address):
        for t in self.cdp("Target.getTargets")["targetInfos"]:
            if t["type"] == "page" and t["url"].startswith(address):
                return t["targetId"], self.cdp("Target.attachToTarget", targetId=t["targetId"], flatten=True)["sessionId"]
        raise AssertionError(f"no page {address} in {self.pages()}")

    def run_in(self, address, js):
        s = self.attach(address)[1]
        return self.cdp("Runtime.evaluate", session=s, expression=js, returnByValue=True)["result"].get("value")

    def told(self):
        return self.calls("notify-send")


def journal(l):
    base.journal(l, "switch", *{e["kind"] for e in l.events() if e["kind"].split(".")[0] in ("cic", "web")})


def scenario_move(l):
    """Claude Code switches: Claude in Chrome follows, and everything else is as it was."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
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


def scenario_move_no_session(l):
    """claude.ai has no session of the account: nothing is touched, they are asked once, and it follows once they signed in."""
    l.computer("a", "b", on="a", cic={}, sessions=["a"])
    l.idle(0)
    l.go()
    l.switch("b")
    l.wait("they are asked", l.told, 60)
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
    l.wait("they are asked", l.told, 90)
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
    time.sleep(40)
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
    l.wait("the service answers", lambda: "renew" in l.status(), 30)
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
    l.switch("b")
    time.sleep(45)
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
    time.sleep(20)
    journal(l)
    check(l.session() == "S-zed", "claude.ai is on their account")
    l.tidy()


def scenario_web_closed(l):
    """claude.ai follows a switch made while the browser was closed, once it is open."""
    l.computer("a", "b", "c", on="a", cic={}, cic_follow=False, web_follow=True)
    l.idle(30)
    l.start()
    l.wait("the service answers", lambda: "renew" in l.status(), 30)
    l.switch("c")
    l.switch("b")
    l.open_browser(access="1")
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


SCENARIOS = {k[len("scenario_"):].replace("_", "-"): f for k, f in list(globals().items()) if k.startswith("scenario_")}

if __name__ == "__main__":
    base.main(SCENARIOS, Lab)
