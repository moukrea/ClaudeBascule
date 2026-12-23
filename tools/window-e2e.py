#!/usr/bin/env python3
"""Run the real window (bascule-app, Linux) against a stand-in for the service, and break it.

tools/ui-check.py and tools/ui-behaviour.py run the page in a browser of their own. This script runs
the program around it, in throwaway folders and with no network needed:

    cargo build -p bascule-app
    xvfb-run -a python3 tools/window-e2e.py target/debug/bascule-app

It checks that the window opens where it was, that it follows the service, that a second start leaves
one window, and that the page comes back by itself when its process ends or hangs (the last picture
would stay on screen with its old numbers and dead buttons).
"""
import ctypes, importlib.util, json, os, signal, socket, subprocess, sys, tempfile, threading, time
from pathlib import Path

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("uicheck", Path(__file__).resolve().parent / "ui-check.py")
uc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(uc)


class Service:
    """Answers on <state>/bascule.sock: a made-up state, null to the rest. Keeps when `state` was asked."""

    def __init__(self, folder):
        self.asked = []
        self.state = uc.fake_state("en", 3)
        self.state["update"]["available"] = False
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.bind(str(folder / "bascule.sock"))
        self.socket.listen(16)
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.socket.accept()
            threading.Thread(target=self.answer, args=(client,), daemon=True).start()

    def answer(self, client):
        with client, client.makefile("rw") as f:
            for line in f:
                m = json.loads(line)
                if m["method"] == "state":
                    self.asked.append(time.time())
                f.write(json.dumps({"id": m.get("id"), "ok": True, "result": self.state if m["method"] == "state" else None}) + "\n")
                f.flush()

    def heard_after(self, since, within):
        """Whether the page asked after `since`, waiting up to `within` seconds for it."""
        while time.time() < since + within:
            if any(t > since for t in self.asked):
                return True
            time.sleep(0.1)
        return False


def on_screen(title):
    """Where the window of that title is, as the X server says: (x, y, width, height)."""
    x11 = ctypes.cdll.LoadLibrary("libX11.so.6")
    x11.XOpenDisplay.restype, x11.XDefaultRootWindow.restype = ctypes.c_void_p, ctypes.c_ulong
    screen, ref, num = ctypes.c_void_p(x11.XOpenDisplay(None)), ctypes.byref, ctypes.c_int
    todo, found = [x11.XDefaultRootWindow(screen)], None
    while todo:
        w = ctypes.c_ulong(todo.pop())
        name, kids, n, any_ = ctypes.c_char_p(), ctypes.POINTER(ctypes.c_ulong)(), ctypes.c_uint(), ctypes.c_ulong()
        x11.XFetchName(screen, w, ref(name))
        if name.value == title.encode():
            at = [num() for _ in range(6)]
            x11.XGetGeometry(screen, w, ref(any_), *map(ref, at))
            found = tuple(v.value for v in at[:4])
        x11.XQueryTree(screen, w, ref(any_), ref(any_), ref(kids), ref(n))
        todo += [kids[i] for i in range(n.value)]
    x11.XCloseDisplay(screen)
    return found


failed = []


def check(ok, says):
    print(("ok   " if ok else "FAIL ") + says, flush=True)
    if not ok:
        failed.append(says)


class Folders:
    """Throwaway folders, a service in them, and the environment that points the window there. At the
    end, everything that has it goes: a window that started itself again is not our child any more."""

    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="bascule-window-")
        root = self.root = Path(self.tmp.name)
        for d in ("home", "run", "state", "config", "claude"):
            (root / d).mkdir(mode=0o700)
        self.env = {"HOME": str(root / "home"), "PATH": "/usr/bin:/bin", "DISPLAY": os.environ["DISPLAY"], "GDK_BACKEND": "x11", "NO_AT_BRIDGE": "1", "LANG": "C.UTF-8",
                    "XDG_RUNTIME_DIR": str(root / "run"), "BASCULE_STATE": str(root / "state"), "BASCULE_CONFIG": str(root / "config"), "BASCULE_CLAUDE_DIR": str(root / "claude"),
                    "BASCULE_VAULT": str(root / "state/accounts"), "LIBGL_ALWAYS_SOFTWARE": "1", "WEBKIT_DISABLE_DMABUF_RENDERER": "1",
                    # A second of `watch` is a tenth: 90 s of silence are 9.
                    "BASCULE_TEST_WATCH_MS": "100"}
        if "XAUTHORITY" in os.environ:
            self.env["XAUTHORITY"] = os.environ["XAUTHORITY"]
        self.service = Service(root / "state")
        return self

    def __exit__(self, *_):
        for p in self.ours():
            try:
                os.kill(p, signal.SIGKILL)
            except ProcessLookupError:
                pass
        time.sleep(0.3)
        self.tmp.cleanup()

    def ours(self):
        """{pid: program} of what runs with these folders."""
        out = {}
        for p in Path("/proc").glob("[0-9]*"):
            try:
                if str(self.root / "home").encode() in (p / "environ").read_bytes():
                    out[int(p.name)] = os.readlink(p / "exe")
            except OSError:
                pass
        return out

    def windows(self, program):
        return [p for p, exe in self.ours().items() if exe == program]

    def again(self, program):
        """Whether the window started itself again: in the same process, with the reason in its environment."""
        def marked(p):
            try:
                return b"CLAUDE_BASCULE_WINDOW_AGAIN=" in Path(f"/proc/{p}/environ").read_bytes()
            except OSError:  # it has just ended, or is about to become the program it starts
                return False
        return any(marked(p) for p in self.windows(program))

    def web(self):
        """The page's own processes."""
        return [p for p, exe in self.ours().items() if exe.endswith("WebKitWebProcess")]

    def reloads(self):
        file = self.root / "state/events.jsonl"
        lines = file.read_text().splitlines() if file.exists() else []
        return [e["data"]["why"] for e in map(json.loads, lines) if e["kind"] == "window.reloaded"]


def kill(pids, sig=signal.SIGKILL):
    for p in pids:
        try:
            os.kill(p, sig)
        except ProcessLookupError:
            pass
    return bool(pids)


def one_window(program):
    with Folders() as f:
        start = lambda: subprocess.Popen([program], env=f.env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, start_new_session=True)
        place = {"x": 60, "y": 40, "width": 900, "height": 600}
        (f.root / "state/window.json").write_text(json.dumps(place))
        window = start()
        began = time.time()
        check(f.service.heard_after(began, 60), "the window opens and asks for the state")
        time.sleep(4)
        check(len(f.service.asked) >= 3, f"it goes on asking ({len(f.service.asked)} times)")
        where = on_screen("Claude Bascule")
        check(where == tuple(place.values()), f"it is where it was, at its size ({where})")

        second = start()
        try:
            code = second.wait(timeout=20)
        except subprocess.TimeoutExpired:
            os.killpg(second.pid, signal.SIGKILL)
            code = "still there"
        check(code == 0 and window.poll() is None, f"a second start leaves one window, the first (the second: {code})")
        check((f.root / "state/app.show").exists(), "and asks it to come forward")

        now = time.time()
        check(kill(f.web()) and f.service.heard_after(now + 0.5, 15), "a page whose process was killed comes back")
        check(f.reloads() == ["ended"], f"and the journal says so ({f.reloads()})")

        # Its process ends as soon as it starts, for a while (no memory left, WebKit replaced).
        time.sleep(11)
        until, before = time.time() + 6, len(f.reloads())
        while time.time() < until:
            kill(f.web())
            time.sleep(0.05)
        tried = len(f.reloads()) - before
        check(tried == 1 and window.poll() is None, f"a page that cannot start is not started over and over ({tried} time(s) in 6 s)")
        check(f.service.heard_after(time.time(), 30), "it comes back once it can")

        time.sleep(3)
        kill(f.web(), signal.SIGSTOP)
        time.sleep(2)
        check(f.service.heard_after(time.time(), 60), "a page that hangs comes back")
        time.sleep(3)
        left = f.windows(program)
        how = "the program started itself again" if f.again(program) else "the page was loaded again"
        check(left == [window.pid], f"and there is one window, in the same process ({how}; {len(left)} run)")
        if failed:
            kill(f.ours())
            print("the window said:\n" + window.stderr.read().decode(errors="replace")[-3000:])


def by_systemd(program):
    """Opened in a unit, as the service and the installers do: systemd ends a unit with its process and
    everything that one started, and the window that starts itself again is still there."""
    manager = Path(f"/run/user/{os.getuid()}/systemd")
    if not (manager / "private").exists():
        print("skip a window that systemd started: no systemd session here")
        return
    with Folders() as f:
        # systemd-run finds the session in these folders too; nothing else of it is there.
        (f.root / "run/systemd").symlink_to(manager)
        unit = f"bascule-window-e2e-{os.getpid()}"
        inside = ["/usr/bin/env", "-i", *[f"{k}={v}" for k, v in f.env.items()], "INVOCATION_ID=e2e", program]
        began = time.time()
        r = subprocess.run(["systemd-run", "--user", "--collect", "--quiet", "--unit", unit, *inside], env={"PATH": "/usr/bin", "XDG_RUNTIME_DIR": str(manager.parent)}, capture_output=True, text=True)
        check(r.returncode == 0 and f.service.heard_after(began, 60), f"a window that systemd started asks for the state {r.stderr[:200]}")
        time.sleep(3)
        first, until = f.windows(program), time.time() + 60
        while not f.again(program) and time.time() < until:
            kill(f.web(), signal.SIGSTOP)
            time.sleep(0.05)
        now = time.time()
        check(f.again(program) and f.service.heard_after(now, 30), "started again by itself, it asks for the state")
        time.sleep(4)
        left = f.windows(program)
        check(left == first and len(left) == 1, f"and it is there, in the same unit ({len(left)} run)")


def main(program):
    one_window(program)
    by_systemd(program)
    print(f"{len(failed)} failed" if failed else "OK")
    return 1 if failed else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    sys.exit(main(str(Path(sys.argv[1]).resolve())))
