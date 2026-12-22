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


def children(pid):
    """Every process below `pid`: {pid: name}."""
    all_, out = {}, {}
    for p in Path("/proc").glob("[0-9]*"):
        try:
            stat = (p / "stat").read_text().rsplit(")", 1)
            all_[int(p.name)] = (int(stat[1].split()[1]), stat[0].split("(", 1)[1])
        except (OSError, IndexError, ValueError):
            pass
    todo = [pid]
    while todo:
        up = todo.pop()
        for p, (parent, name) in all_.items():
            if parent == up and p not in out:
                out[p] = name
                todo.append(p)
    return out


def web_process(pid):
    # The page's own process; its name is cut at 15 letters. Nested in WebKit's sandbox launcher or not.
    return next((p for p, name in children(pid).items() if name.startswith("WebKitWebProces")), None)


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


def windows(root, program):
    """The window programs of this test: a window that starts itself again is not our child any more."""
    out = []
    for p in Path("/proc").glob("[0-9]*"):
        try:
            if os.readlink(p / "exe") == program and str(root / "home").encode() in (p / "environ").read_bytes():
                out.append(int(p.name))
        except OSError:
            pass
    return out


def main(program):
    failed = []

    def check(ok, says):
        print(("ok   " if ok else "FAIL ") + says, flush=True)
        if not ok:
            failed.append(says)

    with tempfile.TemporaryDirectory(prefix="bascule-window-") as tmp:
        root = Path(tmp)
        for d in ("home", "run", "state", "config", "claude"):
            (root / d).mkdir(mode=0o700)
        env = {"HOME": str(root / "home"), "PATH": "/usr/bin:/bin", "DISPLAY": os.environ["DISPLAY"], "GDK_BACKEND": "x11", "NO_AT_BRIDGE": "1", "LANG": "C.UTF-8",
               "XDG_RUNTIME_DIR": str(root / "run"), "BASCULE_STATE": str(root / "state"), "BASCULE_CONFIG": str(root / "config"), "BASCULE_CLAUDE_DIR": str(root / "claude"),
               "BASCULE_VAULT": str(root / "state/accounts"), "LIBGL_ALWAYS_SOFTWARE": "1", "WEBKIT_DISABLE_DMABUF_RENDERER": "1",
               # A second of `watch` is a tenth: 90 s of silence are 9.
               "BASCULE_TEST_WATCH_MS": "100"}
        if "XAUTHORITY" in os.environ:
            env["XAUTHORITY"] = os.environ["XAUTHORITY"]
        service = Service(root / "state")
        start = lambda: subprocess.Popen([program], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, start_new_session=True)
        events = lambda: [json.loads(line) for line in (root / "state/events.jsonl").read_text().splitlines()] if (root / "state/events.jsonl").exists() else []
        place = {"x": 60, "y": 40, "width": 900, "height": 600}
        (root / "state/window.json").write_text(json.dumps(place))
        window = start()
        try:
            began = time.time()
            check(service.heard_after(began, 60), "the window opens and asks for the state")
            time.sleep(4)
            check(len(service.asked) >= 3, f"it goes on asking ({len(service.asked)} times)")
            where = on_screen("Claude Bascule")
            check(where == tuple(place.values()), f"it is where it was, at its size ({where})")

            second = start()
            try:
                code = second.wait(timeout=20)
            except subprocess.TimeoutExpired:
                os.killpg(second.pid, signal.SIGKILL)
                code = "still there"
            check(code == 0 and window.poll() is None, f"a second start leaves one window, the first (the second: {code})")
            check((root / "state/app.show").exists(), "and asks it to come forward")

            web = web_process(window.pid)
            now = time.time()
            if web:
                os.kill(web, signal.SIGKILL)
            time.sleep(0.5)
            check(bool(web) and service.heard_after(now + 0.5, 15), "a page whose process was killed comes back")
            check(any(e["kind"] == "window.reloaded" and e["data"]["why"] == "ended" for e in events()), "and the journal says so")

            time.sleep(3)
            web = web_process(window.pid)
            if web:
                os.kill(web, signal.SIGSTOP)
            time.sleep(2)
            now = time.time()
            check(bool(web) and service.heard_after(now, 60), "a page that hangs comes back")
            time.sleep(3)
            left = windows(root, program)
            how = "the page was loaded again" if left == [window.pid] else "the program started itself again"
            check(len(left) == 1, f"and there is one window ({how}; {len(left)} run)")
        finally:
            # The window may have started itself again: everything of this session goes.
            for p in {window.pid, *children(window.pid)}:
                try:
                    os.kill(p, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            for p in Path("/proc").glob("[0-9]*"):
                try:
                    if str(root / "home").encode() in (p / "environ").read_bytes():
                        os.kill(int(p.name), signal.SIGKILL)
                except (OSError, ProcessLookupError):
                    pass
            if failed:
                print("the window said:\n" + window.stderr.read().decode(errors="replace")[-3000:])
    print(f"{len(failed)} failed" if failed else "OK")
    return 1 if failed else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    sys.exit(main(str(Path(sys.argv[1]).resolve())))
