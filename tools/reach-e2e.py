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


def listening():
    """Another program uses the accessibility, as a screen reader does, until this connection is closed."""
    s = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    at = s.call_sync("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", None, GLib.VariantType("(s)"), 0, 5000, None).unpack()[0]
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    c = Gio.DBusConnection.new_for_address_sync(at, flags, None, None)
    ask = lambda what, args=None: c.call_sync("org.a11y.atspi.Registry", "/org/a11y/atspi/registry", "org.a11y.atspi.Registry", what, args, None, 0, 5000, None)
    # Older ones (2.44) take the name alone, and say nothing wrong of the rest.
    for args in (GLib.Variant("(sass)", ("object:text-changed", [], "")), GLib.Variant("(s)", ("object:text-changed",))):
        try:
            ask("RegisterEvent", args)
        except GLib.Error:
            continue
        if ask("GetRegisteredEvents").unpack()[0]:
            break
    else:
        raise AssertionError("nobody can listen to the accessibility here")
    time.sleep(1)
    return c


def passing_by():
    """For a moment only."""
    listening().close_sync(None)
    time.sleep(0.5)


class Lab(moves.Lab):
    without = ()  # variables the browser is started without

    def pipe(self, *args, access="0"):
        env = self.env
        self.env = {k: v for k, v in env.items() if k not in self.without}
        try:
            return super().pipe(*args, access=access)
        finally:
            self.env = env

    def computer(self, *names, **kv):
        # Chrome runs from another home (`pipe`), and its native host with it.
        os.makedirs(self.home + "/.local/state", exist_ok=True)
        os.makedirs(self.dir + "/elsewhere")
        os.symlink(self.home + "/.local", self.dir + "/elsewhere/.local")
        super().computer(*names, **kv)
        # Installed from the store, Claude in Chrome has a folder there; the service knows where it is.
        os.makedirs(f"{self.profiles}/Default/Extensions/{moves.CIC}", exist_ok=True)
        self.kept(account=kv["on"], used_ms=moves.now())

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
    l.tidy()
    # From at-spi2-core 2.61 on, the switch falls when the last program that uses the accessibility leaves. It is
    # on again at once, for a browser that starts right then (twice: the looks are half a minute apart).
    l.quit_browser()
    for _ in range(2):
        passing_by()
        l.wait("the switch is on again at once", switch, 4)
    l.open_browser(access=None)
    l.reached()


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
    """A program started Chrome with no word of the desktop's bus: one click, and it comes back with the windows of its two profiles, and Claude in Chrome follows."""
    l.computer("a", "b", on="a", cic={})
    l.idle(0)
    l.without = ("DBUS_SESSION_BUS_ADDRESS",)
    l.go(access=None)
    l.without = ()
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


def scenario_restart_one(l):
    """One profile is open, the usual case, with a web app in a window of its own: one click, and both windows are back."""
    l.computer("a", "b", on="a", cic={})
    l.idle(0)
    l.without = ("DBUS_SESSION_BUS_ADDRESS",)
    l.go(access=None)
    l.without = ()
    subprocess.run([CHROME, *l.flags, "--user-data-dir=" + l.profiles, "--app=https://claude.ai/three"], env={**l.env, "HOME": l.dir + "/elsewhere"}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
    l.wait("the web app is open", lambda: "https://claude.ai/three" in l.pages(), 30, l.pages)
    l.wait("the service cannot reach it", lambda: l.access() == "restart", 60, l.access)
    time.sleep(3)  # Chrome writes its windows down every few seconds
    before = l.chromes()
    l.web.seen.clear()
    check(l.ask("browser.restart")["ok"], "they click « Restart Chrome »")
    l.wait("another Chrome runs", lambda: l.chromes() and l.chromes() != before, 60, l.chromes)
    seen = lambda: {u for u, _ in l.web.seen}
    l.wait("its pages are back, the web app's too", lambda: seen() >= {"claude.ai/one", "claude.ai/two", "claude.ai/three"}, 60, lambda: str(seen()))
    l.reached()


def scenario_restart_fails(l):
    """Chrome closes on their click, and what starts it does nothing: they are told, and what to do."""
    l.computer("a", "b", on="a", cic={}, notify=True)
    l.idle(0)
    l.without = ("DBUS_SESSION_BUS_ADDRESS",)
    l.go(access=None)
    l.without = ()
    l.wait("the service cannot reach it", lambda: l.access() == "restart", 60, l.access)
    l.launcher("true")
    check(l.ask("browser.restart")["ok"], "they click « Restart Chrome »")
    l.wait("Chrome closes", lambda: not l.chromes(), 60, l.chromes)
    told = lambda: [c for c in l.calls("notify-send") if "could not be started again" in c]
    l.wait("they are told", told, 90, lambda: str(l.calls("notify-send")))
    check("Open it yourself" in told()[0] and not l.events("browser.restarted"), "and what to do")
    # They do.
    l.launcher(CHROME)
    l.idle(30)
    l.open_browser(access=None)
    l.reached()
    l.switch("b")
    l.cic_on("b")
    journal(l)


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


def scenario_after_an_update(l):
    """0.20.0 had prepared the launchers they wrote: its option goes, once, and an uninstall gives everything back."""
    l.computer("a", "b", on="a", cic={})
    own, auto = l.home + "/.local/share/applications/google-chrome.desktop", l.home + "/.config/autostart/google-chrome.desktop"
    env, flag, theirs = "env ACCESSIBILITY_ENABLED=1 ", "--force-renderer-accessibility", "prime-run " + CHROME

    def command(path):
        with open(path) as f:
            return next(x[5:-1] for x in f if x.startswith("Exec="))

    # As it left them, with the desktop's accessibility on.
    l.write(own, f"[Desktop Entry]\nName=Mine\nExec={env}{theirs} {flag} %U\n")
    l.write(auto, f"[Desktop Entry]\nName=Mine\nExec={env}{theirs} --no-startup-window {flag}\n")
    l.env["GSETTINGS_BACKEND"] = "keyfile"
    setting = lambda *v: subprocess.run(["/usr/bin/gsettings", v[0], "org.gnome.desktop.interface", "toolkit-accessibility", *v[1:]], env=l.env, capture_output=True, text=True, timeout=20).stdout.strip()
    setting("set", "true")
    switch(True)
    l.start()
    looks = lambda n: len(l.events("cic.access")) >= n
    l.wait("the service looks at them", lambda: looks(1), 60)
    check((command(own), command(auto)) == (f"{env}{theirs} %U", f"{env}{theirs} --no-startup-window"), f"its option is gone, their commands are as they wrote them {command(own)}")
    # They want that option since: it stays, for the next service too.
    with open(own) as f:
        asked = f.read().replace(" %U", f" {flag} %U")
    l.write(own, asked)
    l.stop()
    l.start()
    l.wait("the next one looks at them", lambda: looks(2), 60)
    time.sleep(2)
    check(command(own) == f"{env}{theirs} {flag} %U", "one they put there since stays")

    def uninstall():
        out = subprocess.run([l.program, "uninstall"], env=l.env, capture_output=True, text=True, timeout=120)
        print("   " + "\n   ".join((out.stdout + out.stderr).replace(l.dir, "").strip().splitlines()))
        check(out.returncode == 0, "`bascule uninstall`")
        return out.stdout

    uninstall()
    check(l.service.wait(20) == 0 and not l.answers(), "it stopped the service")
    l.service = None
    check((command(own), command(auto)) == (f"{theirs} {flag} %U", f"{theirs} --no-startup-window"), "their launchers are theirs again")
    check(not switch() and setting("get") != "true", "the desktop's accessibility is off again")
    check(not os.path.exists(l.profiles + "/NativeMessagingHosts/io.github.moukrea.claudebascule.json"), "the browser has no link to it left")
    # A screen reader works with it: it stays on.
    switch(True)
    l.write(l.dir + "/state/accessibility-on", "")
    reader = listening()
    check("left on" in uninstall() and switch(), "a screen reader keeps the desktop's accessibility")
    reader.close_sync(None)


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
    # Lost since: made again within a minute, as the popup says.
    link = l.profiles + "/NativeMessagingHosts/io.github.moukrea.claudebascule.json"
    os.remove(link)
    l.wait("the link is there again", lambda: os.path.exists(link), 90)
    l.reached()
    l.switch("b")
    l.cic_on("b")
    journal(l)


SCENARIOS = {k[len("scenario_"):].replace("_", "-"): f for k, f in list(globals().items()) if k.startswith("scenario_")}

if __name__ == "__main__":
    # One window is over another in a compositor only.
    base.main(SCENARIOS, Lab, "--reach", wayland=("covered",))
