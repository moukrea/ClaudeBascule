#!/usr/bin/env python3
# End to end, on Linux: the browser can be reached, whatever started it. The computer of tools/moves-e2e.py (the
# real service, a real Chrome with a throwaway profile, the real Connector, the desktop's accessibility bus),
# where Chrome is started by other programs, installed after Claude Bascule, or updated under it.
#   tools/cic-e2e-linux.sh --reach [scenario...] runs it, in a session of its own (display, D-Bus, accessibility bus).
import importlib.util, json, os, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("moves_e2e", ROOT + "/tools/moves-e2e.py")
moves = importlib.util.module_from_spec(spec)
spec.loader.exec_module(moves)
base = moves.base
CHROME, PAGES, check = base.CHROME, base.PAGES, base.check

try:
    from gi.repository import Gio, GLib
except ImportError:
    sys.exit("missing: python3-gi (python3-gobject)")


def switch(value=None):
    """The desktop's accessibility switch, which Chrome goes by at its start; `value` sets it."""
    s = Gio.bus_get_sync(Gio.BusType.SESSION, None)

    def call(method, args, answer):
        return s.call_sync("org.a11y.Bus", "/org/a11y/bus", "org.freedesktop.DBus.Properties", method, args, answer and GLib.VariantType(answer), 0, 5000, None)

    if value is not None:
        call("Set", GLib.Variant("(ssv)", ("org.a11y.Status", "IsEnabled", GLib.Variant("b", value))), None)
    return call("Get", GLib.Variant("(ss)", ("org.a11y.Status", "IsEnabled")), "(v)").unpack()[0]


class Lab(moves.Lab):
    def computer(self, *names, **kv):
        # Chrome runs from another home (`pipe`), and its native host with it.
        os.makedirs(self.home + "/.local/state", exist_ok=True)
        os.makedirs(self.dir + "/elsewhere")
        os.symlink(self.home + "/.local", self.dir + "/elsewhere/.local")
        super().computer(*names, **kv)
        # Installed from the store, Claude in Chrome has a folder there; the service knows where it is.
        os.makedirs(f"{self.profiles}/Default/Extensions/{moves.CIC}", exist_ok=True)
        self.write(self.dir + "/state/claude-in-chrome.json", json.dumps({"account": kv["on"]}))

    def chromes(self):
        if self.chrome:
            self.chrome.poll()
        return super().chromes()

    def answers(self):
        try:
            return self.ask("state")["ok"]
        except OSError:
            return False

    def entry(self, *start):
        """The launcher the person made for their Chrome, and what it runs now."""
        path = self.home + "/.local/share/applications/google-chrome.desktop"
        if start:
            self.launcher(*start)
        with open(path) as f:
            return next(l[5:-1] for l in f if l.startswith("Exec="))

    def access(self):
        return self.state()["web"]["a11y"]

    def reached(self):
        self.wait("the service reaches the browser", lambda: self.access() == "ready", 60, self.access)

    def browser_with(self, *args, access="1"):
        """The person's own Chrome, open with their pages and these options."""
        self.chrome, self.cdp = self.pipe(*args, access=access)
        self.wait("the person's pages are back", lambda: self.pages() == PAGES and self.loaded() == PAGES and self.session(), 90)
        time.sleep(1)
        self.web.seen.clear()

    def in_extensions_page(self, js):
        """What a script of chrome://extensions answers."""
        t = self.cdp("Target.createTarget", url="chrome://extensions/", background=True)["targetId"]
        s = self.cdp("Target.attachToTarget", targetId=t, flatten=True)["sessionId"]
        self.wait("the extensions page", lambda: self.cdp("Runtime.evaluate", session=s, expression="!!(window.chrome && chrome.developerPrivate)", returnByValue=True)["result"].get("value"), 20)
        r = self.cdp("Runtime.evaluate", session=s, expression=js, awaitPromise=True, returnByValue=True)["result"].get("value")
        self.cdp("Target.closeTarget", targetId=t)
        return r

    def developer_mode(self, on):
        self.in_extensions_page("new Promise((r) => chrome.developerPrivate.updateProfileConfiguration({ inDeveloperMode: %s }, () => r(1)))" % json.dumps(on))

        def written():
            with open(self.profiles + "/Default/Preferences") as f:
                return json.load(f)["extensions"]["ui"].get("developer_mode") is on

        self.wait("Chrome wrote it down", written, 60)

    def connector(self):
        """How the browser's extensions page shows the Connector."""
        return self.in_extensions_page("new Promise((r) => chrome.developerPrivate.getExtensionsInfo({}, (l) => r(l.filter((e) => e.id === '%s').map((e) => e.state).join())))" % base.EXT)

    def quit_browser(self):
        self.quit(self.chrome, self.cdp)
        self.wait("the browser is closed", lambda: not self.chromes(), 30)


def journal(l):
    moves.journal(l)


def scenario_any_start(l):
    """Another program starts Chrome, with nothing said of its accessibility: Claude in Chrome follows."""
    switch(False)
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go(access=None)
    l.wait("the desktop's switch is on", switch, 60)
    # That Chrome started before: the next one is reached, however it starts.
    l.quit_browser()
    l.open_browser(access=None)
    l.reached()
    l.switch("b")
    l.cic_on("b")
    journal(l)
    # A program that used the accessibility leaves: from at-spi2-core 2.61 on, the switch goes with it. It is
    # on again for the browser's next start.
    switch(False)
    l.quit_browser()
    l.wait("the switch is on again", switch, 60)


def scenario_wrapped(l):
    """The person's own launcher wraps Chrome: it still starts it, as they wrote it, and Claude in Chrome follows."""
    l.write(l.bin + "/wrap", '#!/bin/sh\necho "wrap $*" >> "$LAB/calls"\nexec "$@"\n', 0o755)
    l.computer("a", "b", on="a", cic={})
    theirs = l.entry("env", "-u", "NOTHING", "wrap", CHROME)
    l.idle(30)
    l.go(access="0")
    l.wait("the launcher is prepared", lambda: l.entry() != theirs, 60)
    check(l.entry() == "env ACCESSIBILITY_ENABLED=1 " + theirs, "their command is as it was, behind the variable")
    l.quit_browser()
    # As the desktop does it, on the profile of this test.
    words = l.entry().replace(" %U", "")
    env = {**l.env, "HOME": l.home}
    log = open(l.dir + "/chrome.log", "a")
    subprocess.Popen(["sh", "-c", words], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    l.wait("Chrome starts", l.chromes, 60)
    check(l.calls("wrap"), "through their wrapper")
    l.reached()
    l.switch("b")
    l.cic_on("b")
    journal(l)


def scenario_covered(l):
    """Another program is in full screen over the person's window: Claude in Chrome follows, and theirs stays behind."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
    page = "https://claude.ai/one"
    behind = lambda: not l.run_in(page, "document.hasFocus()")
    l.cdp("Target.activateTarget", targetId=l.attach(page)[0])
    l.wait("their window is in front", lambda: not behind(), 20)
    film = [CHROME, "--password-store=basic", "--no-first-run", "--ozone-platform=wayland", "--user-data-dir=" + l.dir + "/film", "--start-fullscreen", "data:text/html,<title>film</title><body style='background:teal'>"]
    p = subprocess.Popen(film, env={**l.env, "ACCESSIBILITY_ENABLED": "0", "HOME": l.dir + "/film-home"}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        l.wait("the other program is over it", behind, 30)
        # The compositor tells a window that nobody sees it after three seconds.
        time.sleep(4)
        l.switch("b")
        l.cic_on("b")
        journal(l)
        l.tidy()
        check(behind() and p.poll() is None, "the other program is still over it")
    finally:
        os.killpg(p.pid, 15)
        p.wait(20)


def scenario_restart(l):
    """Chrome started without its accessibility: one click, and it comes back with the windows of its two profiles, and Claude in Chrome follows."""
    l.computer("a", "b", on="a", cic={})
    l.idle(0)
    l.go(access="0")
    # Another profile of theirs, without the Connector.
    subprocess.run([CHROME, *l.flags, "--user-data-dir=" + l.profiles, "--profile-directory=Profile 1", "https://claude.ai/three"], env={**l.env, "HOME": l.dir + "/elsewhere"}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
    l.wait("the service cannot reach it", lambda: l.access() == "restart", 60, l.access)
    before = l.chromes()
    l.switch("b")
    time.sleep(12)
    check(l.chromes() == before and l.web.cic["account"] == "a@example.com", "nothing is closed by itself")
    l.web.seen.clear()
    r = l.ask("browser.restart")
    check(r["ok"], f"they click « Restart Chrome » {r.get('error', '')}")
    # And leave: it comes back on their pages of claude.ai, which it would wait for.
    l.idle(30)
    l.wait("another Chrome runs", lambda: l.chromes() and l.chromes() != before, 60, l.chromes)
    theirs = ["claude.ai/one", "claude.ai/two", "claude.ai/three"]
    l.wait("their pages are back, in both profiles", lambda: {u for u, _ in l.web.seen} >= set(theirs), 60, lambda: str({u for u, _ in l.web.seen}))
    l.reached()
    l.cic_on("b")
    journal(l)
    # The other windows opened that way are the pages of the move.
    run = [c for c in l.calls("systemd-run --user --collect --quiet --unit claude-bascule-browser-") if "--new-window" not in c]
    check(len(run) == 1 and "ACCESSIBILITY_ENABLED=1" in run[0], "through their launcher, out of the service's unit")


def scenario_developer_mode(l):
    """Developer mode is turned off: Chrome stops the Connector, the service knows why, and it follows once it is on again."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.go()
    l.developer_mode(False)
    check(l.connector() == "DISABLED", "Chrome stops it")
    l.wait("the service knows why", lambda: l.state()["web"]["developer_off"], 120)
    # An update comes meanwhile: the new code is there when it starts again.
    with open(l.ext + "/manifest.json") as f:
        m = json.load(f)
    l.write(l.ext + "/manifest.json", json.dumps({**m, "version": "9.9.9"}), 0o644)
    l.stop()
    l.start()
    l.wait("the service answers", l.answers, 30)
    l.developer_mode(True)
    l.wait("it runs the new code", lambda: l.state()["web"]["connected"] and l.state()["web"]["version"] == "9.9.9", 90, lambda: str(l.state()["web"]))
    l.wait("nothing is missing", lambda: not l.state()["web"]["developer_off"], 60)
    l.switch("b")
    l.cic_on("b")
    journal(l)


def scenario_later_browser(l):
    """Chrome was installed after Claude Bascule: it gets its link to it by itself."""
    # Where the installer puts everything: a service run from elsewhere leaves the browsers alone.
    os.makedirs(l.home + "/.local/bin")
    os.rename(l.program, l.home + "/.local/bin/bascule")
    os.symlink(l.home + "/.local/bin/bascule", l.program)
    l.program = l.home + "/.local/bin/bascule"
    os.makedirs(l.home + "/.local/state", exist_ok=True)
    os.symlink(l.dir + "/state", l.home + "/.local/state/bascule")
    del l.env["BASCULE_STATE"]
    l.computer("a", "b", on="a", cic={})
    os.remove(l.profiles + "/NativeMessagingHosts/io.github.moukrea.claudebascule.json")
    l.idle(30)
    l.open_browser(access="1")
    time.sleep(5)
    l.start()
    base.connected(l)
    check(l.events("web.linked"), "the service wrote it")
    l.reached()
    l.switch("b")
    l.cic_on("b")
    journal(l)


def scenario_chrome_control(l):
    """Remote debugging is allowed, the accessibility is not there: an update keeps the connection, and a move goes through it."""
    l.computer("a", "b", on="a", cic={})
    l.idle(30)
    l.browser_with("--remote-debugging-port=0", access="0")
    l.start()
    base.connected(l)
    control = lambda: l.state()["web"]["cdp"]
    l.wait("the port is seen", lambda: control() == "available", 60, control)
    check(l.ask("cdp.connect")["ok"], "they connect it")
    l.wait("connected", lambda: control() == "connected", 30, control)
    keeper = json.load(open(l.dir + "/state/cdp.json"))["pid"]
    l.stop()
    l.start()
    l.wait("connected still, with nothing asked", lambda: l.answers() and control() == "connected", 60)
    check(json.load(open(l.dir + "/state/cdp.json"))["pid"] == keeper, "through the same connection")
    l.switch("b")
    l.cic_on("b")
    journal(l)
    # It ends with the browser.
    l.quit_browser()
    l.wait("the keeper ends", lambda: not os.path.exists(f"/proc/{keeper}"), 40)


SCENARIOS = {k[len("scenario_"):].replace("_", "-"): f for k, f in list(globals().items()) if k.startswith("scenario_")}

if __name__ == "__main__":
    # One window is over another in a compositor only.
    base.main(SCENARIOS, Lab, "--reach", wayland=("covered",))
