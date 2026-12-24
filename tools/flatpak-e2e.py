#!/usr/bin/env python3
# End to end, on Linux: Chrome from Flatpak in the place of the usual one, with the computer of tools/moves-e2e.py (the
# real service, the real Connector, stand-ins for claude.ai and Claude in Chrome). Its sandbox has a process list, a
# session bus and files of its own: the Connector's native host runs in there, and the desktop's accessibility switch
# does nothing for it. It is started as people start it, without DevTools, which it takes for somebody's test: what it
# shows is known from the pages it asks for and from what a screen reader is told.
#   tools/cic-e2e-linux.sh --flatpak [scenario...] runs it, in a session of its own (display, D-Bus, accessibility bus).
# com.google.Chrome has to be installed from Flatpak. No CI job has it: run it on a computer that does. One of the person's
# own that is open there is never touched; the service finds it among their processes, and takes this one for open too.
import glob, importlib.util, json, os, shlex, shutil, signal, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("moves_e2e", ROOT + "/tools/moves-e2e.py")
moves = importlib.util.module_from_spec(spec)
spec.loader.exec_module(moves)
base, EXT, CIC, OURS, check, now = moves.base, moves.EXT, moves.CIC, moves.OURS, moves.check, moves.now

APP, FLATPAK, PORTAL = "com.google.Chrome", "/usr/bin/flatpak", "/usr/libexec/flatpak-portal"
PAGES = [*base.PAGES, "https://claude.ai/three"]


class Lab(moves.Lab):
    known = False  # the service has prepared its launcher before

    def __init__(self, program):
        super().__init__(program)
        # Its own folder is all that its sandbox and the computer share.
        self.own = f"{self.home}/.var/app/{APP}"
        shutil.rmtree(self.home + "/.config/google-chrome")
        self.profiles = self.own + "/config/google-chrome"
        # Chrome's sandbox asks Flatpak's portal for its processes, and nothing starts by itself on this bus.
        with open(self.dir + "/portal.log", "w") as log:
            self.portal = subprocess.Popen([PORTAL, "-r"], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        # Each start of it by the service is written down.
        self.write(self.bin + "/flatpak", f'#!/bin/sh\necho "flatpak $*" >> "$LAB/calls"\nexec {FLATPAK} "$@"\n', 0o755)

    def extensions(self):
        return {EXT: self.own + "/data/claude-bascule/chrome-extension", CIC: self.own + "/claude-in-chrome"}

    def launcher(self, *_):
        """As Flatpak exports it, with this lab's options."""
        words = " ".join(f'"{w}"' if " " in w else w for w in self.flags)
        ours = "--env=ACCESSIBILITY_ENABLED=1 " if self.known else ""
        self.write(self.home + f"/.local/share/applications/{APP}.desktop",
            f"[Desktop Entry]\nType=Application\nName=Google Chrome\nExec={self.bin}/flatpak run {ours}--branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding {APP} {words} @@u %U @@\n")

    def entry(self):
        with open(self.home + f"/.local/share/applications/{APP}.desktop") as f:
            return next(line[5:-1] for line in f if line.startswith("Exec="))

    def debugged(self, access):
        # Only for the preparations: it refuses DevTools on its usual folder, which this one is not from there.
        return [FLATPAK, "run", "--command=/usr/bin/env", APP, "XDG_CONFIG_HOME=" + self.own + "/elsewhere", "/app/bin/chrome", *self.flags, "--user-data-dir=" + self.profiles], self.env

    def prepare(self, signed_in):
        # The Connector where the service puts it for this browser.
        shutil.copytree(self.ext, self.extensions()[EXT])
        shutil.copytree(self.dir + "/claude-in-chrome", self.extensions()[CIC])
        super().prepare(signed_in)

    def computer(self, *names, **kv):
        super().computer(*names, browser="chrome-flatpak", **kv)
        # Installed from the store, Claude in Chrome has a folder there; the service knows by it that a move may come.
        os.makedirs(f"{self.profiles}/Default/Extensions/{CIC}", exist_ok=True)
        self.kept(account=kv["on"], used_ms=now())

    def opens(self, *pages, icon, profile=None):
        """They open it by its icon, or another program does, which says nothing of its accessibility; or another profile in it."""
        argv = [FLATPAK, "run", APP, *self.flags]
        if icon:
            argv = [w for w in shlex.split(self.entry()) if w not in ("@@u", "%U", "@@")]
        if profile:
            argv.append("--profile-directory=" + profile)
        with open(self.dir + "/chrome.log", "a") as log:
            subprocess.Popen([*argv, *pages], env=self.env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        want = {p.removeprefix("https://") for p in [*base.PAGES, *pages]}
        self.wait("its pages are open", lambda: want <= {u for u, _ in list(self.web.seen)}, 120, lambda: str(self.web.seen[-8:]))
        time.sleep(3)  # it writes its windows down every few seconds

    def mains(self):
        """Its main process, by the number it has out of its sandbox."""
        found = []
        for p in glob.glob("/proc/[0-9]*"):
            try:
                with open(p + "/cmdline", "rb") as c, open(p + "/environ", "rb") as e:
                    its = b"--type=" not in c.read() and f"HOME={self.home}".encode() in e.read().split(b"\0")
                if its and os.readlink(p + "/exe") == "/app/extra/chrome":
                    found.append(int(p[6:]))
            except OSError:
                pass
        return found

    def chromes(self):
        # Never by its lock: the number in there is its sandbox's, and somebody else's out here.
        return self.mains()

    def shows(self):
        """The pages a screen reader is told of."""
        h = subprocess.Popen([sys.executable, "-I", ROOT + "/crates/bascule-core/src/a11y_linux.py", "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env={**os.environ, **self.env}, text=True)
        try:
            h.stdout.readline()
            h.stdin.write('{"do": "documents"}\n')
            h.stdin.flush()
            return [d[1] for d in json.loads(h.stdout.readline()).get("a") or []]
        finally:
            h.kill()
            h.wait()

    def access(self):
        return self.state()["web"].get("a11y")

    def started(self):
        """The starts of Chrome through its launcher, theirs and the service's."""
        return self.calls("flatpak run")

    def tidy(self):
        self.wait("no page of ours is left", lambda: not [p for p in self.shows() if p.startswith(OURS)], 30, self.shows)
        check(not self.loaded(), "their pages were not touched")

    def close(self):
        for p in self.mains():
            os.kill(p, signal.SIGKILL)
        self.portal.kill()
        self.portal.wait()
        time.sleep(1)
        super().close()


def scenario_move(l):
    """It is closed as Claude Code switches: nothing opens. Then they open it by its icon, with another profile that they use last, and Claude in Chrome follows, by a page the same Chrome is handed."""
    l.known = True
    l.computer("a", "b", on="a", cic={})
    l.start()
    l.wait("the service answers", lambda: "ok" in l.ask("state"), 30)
    l.switch("b")
    l.holds("Claude in Chrome", "browser")
    check(not l.mains() and not l.started(), "no browser is started for it")
    l.opens(icon=True)
    l.wait("the service reaches it", lambda: l.access() == "ready", 90, l.where)
    chrome = l.mains()
    l.opens("https://claude.ai/four", icon=True, profile="Profile 1")
    check(l.state()["web"]["cic_hold"] == "in_use" and len(l.started()) == 2, "it waits for them to leave claude.ai")
    l.web.seen.clear()
    l.idle(30)
    l.cic_on("b", 240)
    moves.journal(l)
    ours = l.started()[2:]
    check(len(ours) == 1 and all(w in ours[0] for w in ("--new-window", "--profile-directory=Default", OURS)), "after theirs, one start of ours, for its page, in the Connector's profile")
    l.tidy()
    check(len(chrome) == 1 and l.mains() == chrome, "in the Chrome they opened, the only one")
    left = subprocess.run(["pgrep", "-af", "claude-bascule="], capture_output=True, text=True).stdout
    check(OURS not in left, f"that start is over {left[:200]}")


def scenario_restart(l):
    """Another program started it, so that nothing can reach it: one click, and it comes back with its tabs, and Claude in Chrome follows."""
    l.computer("a", "b", on="a", cic={})
    l.opens(PAGES[2], icon=False)
    l.start()
    l.wait("the service cannot reach it", lambda: l.access() == "restart", 90, l.where)
    l.idle(30)
    l.switch("b")
    l.holds("Claude in Chrome", "chrome")
    chrome = l.mains()
    l.web.seen.clear()
    check(l.ask("browser.restart")["ok"], "they click « Restart Chrome »")
    l.wait("another one runs", lambda: l.mains() and l.mains() != chrome, 90, l.mains)
    seen = lambda: {u for u, _ in list(l.web.seen)}
    l.wait("its pages are back", lambda: {p.removeprefix("https://") for p in PAGES} <= seen(), 90, seen)
    l.wait("the service reaches it", lambda: l.access() == "ready", 90, l.where)
    l.cic_on("b", 240)
    moves.journal(l)
    check(len(l.mains()) == 1, "it is the only one")


def scenario_any_start(l):
    """Once the service has seen it, another program starts it, as `flatpak run` or a web app's icon does: Claude in Chrome follows. An uninstall gives everything back."""
    l.known = True
    l.computer("a", "b", on="a", cic={})
    theirs = "# mine\n[Context]\nfilesystems=~/Work;!home;\n"
    override = f"{l.home}/.local/share/flatpak/overrides/{APP}"
    l.write(override, theirs, 0o644)
    entry = l.entry()
    l.idle(30)
    l.start()
    l.wait("it has looked at how to reach it", lambda: l.events("cic.access"), 60)
    l.opens(icon=False)
    l.wait("the service reaches it", lambda: l.access() == "ready", 120, l.where)
    l.switch("b")
    l.cic_on("b", 240)
    moves.journal(l)
    check(open(override).read().startswith(theirs) and "--env=" not in l.entry(), "their own lines are as they were, and their launcher has nothing of ours")
    l.stop()
    print(subprocess.run([l.program, "uninstall"], env=l.env, capture_output=True, text=True, timeout=60).stdout)
    check(open(override).read() == theirs and l.entry() == entry.replace("--env=ACCESSIBILITY_ENABLED=1 ", ""), "an uninstall gives both back")


def scenario_stuck(l):
    """It does not answer for half a minute as they ask to sign in: it keeps its windows, and the sign-in goes on once it does."""
    l.known = True
    l.computer("a", "b", on="a", cic={})
    l.opens(icon=True)
    l.start()
    base.connected(l)
    [chrome] = l.mains()
    os.kill(chrome, signal.SIGSTOP)
    try:
        # Its Connector is silent, so that the service opens it.
        for p in glob.glob("/proc/[0-9]*/exe"):
            try:
                if os.readlink(p) == l.own + "/data/claude-bascule/bascule":
                    os.kill(int(p.split("/")[2]), signal.SIGKILL)
            except OSError:
                pass
        l.wait("the Connector is silent", lambda: not l.state()["web"]["connected"], 90, l.where)
        l.web.seen.clear()
        check(l.ask("renew.start", account="b", only=True, by="card")["result"]["mode"] == "auto", "the sign-in waits for it")
        time.sleep(25)
        there = l.mains()
    finally:
        os.kill(chrome, signal.SIGCONT)
    check(there == [chrome] and l.mains() == [chrome], f"it is the same one, alone ({there}, {l.mains()})")
    ours = l.started()[1:]
    check(len(ours) == 1 and "renew.html" in ours[0], "a start of ours asked it for the sign-in's window, and is over")
    l.wait("they signed in", lambda: l.web.signed == ["b"] and not l.ask("state")["result"].get("sitting"), 180, lambda: f"{l.web.signed} {l.where()}")
    moves.journal(l)
    check(l.mains() == [chrome] and not l.loaded(), "their pages were not touched")


SCENARIOS = {f.__name__[len("scenario_"):].replace("_", "-"): f for f in (scenario_move, scenario_restart, scenario_any_start, scenario_stuck)}

if __name__ == "__main__":
    if not all(map(os.path.exists, (FLATPAK, PORTAL))) or subprocess.run([FLATPAK, "info", APP], capture_output=True).returncode:
        sys.exit(f"not played: {APP} from Flatpak is not installed here")
    base.CHROME = FLATPAK
    base.main(SCENARIOS, Lab, "--flatpak")
