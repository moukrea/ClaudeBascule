#!/usr/bin/env python3
# End to end, on Windows and macOS: whole moves of Claude in Chrome with the real service, the real Connector and Chromium
# in their usual folders, and the stand-ins of moves-e2e.py. What only such a computer shows: which program has the
# keyboard before, during and after, one in full screen, a locked screen, and on Windows the sign-in's window in front of
# the one they click in, the real one.
#   python tools/winmac-e2e.py <folder of the programs> <folder for pictures and logs>
# On a GitHub runner only, a computer that is thrown away: it works in the folders of whoever runs it, installs Chromium
# there, and refuses to run anywhere else. It needs psutil, websocket-client and pillow; Windows: uiautomation too.
import ctypes, importlib.util, json, os, re, shutil, socket, subprocess, sys, tempfile, threading, time, types, urllib.request, zipfile

WIN, MAC = os.name == "nt", sys.platform == "darwin"
if not (os.environ.get("GITHUB_ACTIONS") == "true" and (WIN or MAC)):
    sys.exit("on a GitHub runner only, with Windows or macOS: it works in the computer's own folders")
if WIN:
    sys.modules["fcntl"] = types.ModuleType("fcntl")  # the Linux tests' own, not used here
import psutil, websocket
from PIL import ImageGrab

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("moves_e2e", os.path.join(ROOT, "tools", "moves-e2e.py"))
moves = importlib.util.module_from_spec(spec)
spec.loader.exec_module(moves)
base, EXT, CIC, HOSTS = moves.base, moves.EXT, moves.CIC, moves.base.HOSTS

PROGRAMS, OUT, HOME, T0 = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]), os.path.expanduser("~"), time.time()
THEIRS = ["https://claude.ai/one", "https://platform.claude.com/docs"]  # the person's pages
if WIN:
    LOCAL, SEP = os.environ["LOCALAPPDATA"], "\\"
    STATE, CONFIG = LOCAL + r"\ClaudeBascule", os.environ["APPDATA"] + r"\ClaudeBascule"
    APP, DATA = LOCAL + r"\Chromium\Application", LOCAL + r"\Chromium\User Data"
    BROWSER, COVER = "chrome.exe", "python.exe"
else:
    SEP = "/"
    STATE = CONFIG = HOME + "/Library/Application Support/ClaudeBascule"
    APP, DATA = "/Applications/Chromium.app", HOME + "/Library/Application Support/Chromium"
    BROWSER, COVER = "Chromium", "TextEdit"
PROGRAM, CHROMIUM = os.path.join(PROGRAMS, "bascule.exe" if WIN else "bascule"), APP + (r"\chrome.exe" if WIN else "/Contents/MacOS/Chromium")


def say(*a):
    print("%6.1f" % (time.time() - T0), *a, flush=True)


def write(path, text, mode=0o600):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    os.chmod(path, mode)


def check(good, what):
    assert good, what
    say("   ok:", what)


def wait(what, test, secs, now=lambda: ""):
    end, wrong = time.time() + secs, ""
    while time.time() < end:
        try:
            if test():
                return
            wrong = ""
        except Exception as e:  # it is not there yet
            wrong = repr(e)
        time.sleep(0.3)
    raise AssertionError(f"not in {secs} s: {what} {wrong or now()}")


# ---- the service ---------------------------------------------------------------------------------
def ask(method, **params):
    if WIN:
        with open(STATE + r"\control.json", encoding="utf-8") as f:
            v = json.load(f)
        c, key = socket.create_connection(("127.0.0.1", v["port"]), 10), {"key": v["key"]}
    else:
        c, key = socket.socket(socket.AF_UNIX), {}
        c.connect(STATE + "/bascule.sock")
    with c:
        c.settimeout(150)
        c.sendall(json.dumps({"id": 1, "method": method, "params": params, **key}).encode() + b"\n")
        r = json.loads(c.makefile(encoding="utf-8").readline())
    assert "result" in r, (method, r)
    return r["result"]


def web():
    return ask("state").get("web") or {}


def where():
    try:
        return json.dumps({k: v for k, v in web().items() if v not in (None, "", [], False) and k != "extension_dir"})
    except (OSError, AssertionError) as e:
        return repr(e)


def events(*kinds):
    try:
        with open(STATE + "/events.jsonl", encoding="utf-8") as f:
            return [e for e in map(json.loads, f) if not kinds or e["kind"].split(".")[0] in kinds]
    except OSError:
        return []


# ---- the browser ---------------------------------------------------------------------------------
def install():
    """Chromium where people have it, the build nearest to today's stable version: Chrome itself takes no extension from a command line any more."""
    def read(url):
        with urllib.request.urlopen(url, timeout=60) as r:
            return json.load(r)

    store, folder, name = "https://storage.googleapis.com/", "Win_x64" if WIN else "Mac", "chrome-win" if WIN else "chrome-mac"
    stable = int(read("https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions.json")["channels"]["Stable"]["revision"])
    near = f"{store}storage/v1/b/chromium-browser-snapshots/o?delimiter=/&fields=prefixes&prefix={folder}/"
    built = [int(p.split("/")[1]) for n in (stable // 1000 - 1, stable // 1000) for p in read(near + str(n)).get("prefixes", [])]
    build = min(built, key=lambda n: abs(n - stable))
    kept = lab.dir + SEP + name
    urllib.request.urlretrieve(f"{store}chromium-browser-snapshots/{folder}/{build}/{name}.zip", kept + ".zip")
    if WIN:
        with zipfile.ZipFile(kept + ".zip") as z:
            z.extractall(lab.dir)
    else:
        subprocess.run(["ditto", "-x", "-k", kept + ".zip", lab.dir], check=True)
    os.makedirs(os.path.dirname(APP), exist_ok=True)
    shutil.move(kept if WIN else kept + "/Chromium.app", APP)
    os.remove(kept + ".zip")


class Cdp:
    """What a page is asked from outside, as its developer tools do."""

    def __init__(self, port):
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=5) as r:
            v = json.load(r)
        self.version, self.n = v["Browser"], 0
        self.ws = websocket.create_connection(v["webSocketDebuggerUrl"], timeout=40, suppress_origin=True)

    def __call__(self, method, session=None, **params):
        self.n += 1
        self.ws.send(json.dumps({"id": self.n, "method": method, "params": params, **({"sessionId": session} if session else {})}))
        while True:
            m = json.loads(self.ws.recv())
            if m.get("id") == self.n:
                assert "error" not in m, (method, m.get("error"))
                return m["result"]

    def targets(self):
        return [t for t in self("Target.getTargets")["targetInfos"] if t["type"] == "page"]

    def pages(self):
        return sorted(t["url"] for t in self.targets())

    def run(self, target, js):
        s = self("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]
        try:
            return self("Runtime.evaluate", session=s, expression=js, awaitPromise=True, returnByValue=True)["result"].get("value")
        finally:
            self("Target.detachFromTarget", sessionId=s)

    def in_page(self, url, ready, js):
        t = self("Target.createTarget", url=url)["targetId"]
        wait("the page " + url, lambda: self.run(t, ready), 30)
        r = self.run(t, js)
        self("Target.closeTarget", targetId=t)
        return r


def its_pages(cdp):
    return [p for p in cdp.pages() if p.startswith(moves.OURS)]


# ---- the screen ----------------------------------------------------------------------------------
if WIN:
    import uiautomation as reader  # what a screen reader is told of a window
    from ctypes import wintypes
    user32 = ctypes.windll.user32
    user32.SetProcessDPIAware()

    def front():
        """The program that has the keyboard."""
        pid, h = wintypes.DWORD(), user32.GetForegroundWindow()
        user32.GetWindowThreadProcessId(h, ctypes.byref(pid))
        try:
            return psutil.Process(pid.value).name() if h else ""
        except psutil.Error:
            return ""

    def click(x, y):
        """As the person's mouse does it."""
        user32.SetCursorPos(int(x), int(y))
        user32.mouse_event(2, 0, 0, 0, 0)
        user32.mouse_event(4, 0, 0, 0, 0)
else:
    def said(*a):
        return subprocess.run(a, capture_output=True, text=True, timeout=30).stdout.strip()

    def front():
        """The program that has the keyboard."""
        named = re.search(r'="([^"]*)"', said("lsappinfo", "info", "-only", "name", said("lsappinfo", "front")))
        return named[1] if named else ""

    def on_screen():
        """The programs whose windows are in the Space that shows, from the front to the back."""
        js = "ObjC.import('CoreGraphics'); JSON.stringify(ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(17, 0))).filter((w) => w.kCGWindowLayer === 0).map((w) => w.kCGWindowOwnerName))"
        return json.loads(said("osascript", "-l", "JavaScript", "-e", js) or "[]")

    def window_of(name, what):
        r = subprocess.run(["osascript", "-e", f'tell application "System Events" to tell process "{name}" to {what}'], capture_output=True, text=True, timeout=30)
        assert r.returncode == 0, r.stderr

SEEN = []


def watch():
    """Which program is in front, each time that changes."""
    while True:
        try:
            now = front()
            if now and (not SEEN or SEEN[-1][1] != now):
                SEEN.append((round(time.time() - T0, 1), now))
        except (OSError, subprocess.SubprocessError):
            pass
        time.sleep(0.2)


def picture(name):
    try:
        im = ImageGrab.grab(include_layered_windows=True)
        im.thumbnail((1280, 900))
        im.convert("RGB").save(f"{OUT}/{name}.jpg", quality=60)
    except Exception as e:
        say("   no picture:", e)


# ---- the computer --------------------------------------------------------------------------------
class Lab:
    dir = tempfile.mkdtemp(prefix="bsc-")

    def write(self, *a):
        write(*a)


lab = Lab()


def accounts(names, on):
    write(CONFIG + "/accounts.toml", "".join(f'[[account]]\nname = "{n}"\nemail = "{n}@example.com"\n' for n in names))
    settings = {"check_updates": False, "cic_follow": True, "web_follow": False, "auto_renew": False, "auto_switch": False, "notify": False, "language": "en", "browser": "chromium"}
    write(CONFIG + "/config.toml", "".join(f"{k} = {json.dumps(v)}\n" for k, v in settings.items()))
    lab.slot = lambda n: f"{STATE}/accounts/{n}"
    lab.cookies = lambda n: base.Lab.cookies(lab, n)
    for n in names:
        # One of them has to sign in again.
        base.Lab.account(lab, n, HOME + "/.claude" if n == on else lab.slot(n), days=None if n == names[-1] else 20)
    # Claude Code keeps whose sign-in it is beside its folder.
    os.replace(HOME + "/.claude/.claude.json", HOME + "/.claude.json")
    write(STATE + "/claude-in-chrome.json", json.dumps({"follows_site": False, "account": on}))


def native_host():
    name = "io.github.moukrea.claudebascule"
    text = json.dumps({"name": name, "description": "Claude Bascule", "path": PROGRAM, "type": "stdio", "allowed_origins": [f"chrome-extension://{EXT}/"]})
    if WIN:
        import winreg
        write(lab.dir + r"\host.json", text)
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, rf"Software\Chromium\NativeMessagingHosts\{name}") as k:
            winreg.SetValueEx(k, None, 0, winreg.REG_SZ, lab.dir + r"\host.json")
    else:
        write(DATA + f"/NativeMessagingHosts/{name}.json", text)


# Starts the program its « .args » names, with the arguments there first.
WRAP = '''fn main() {
    let me = std::env::current_exe().unwrap();
    let text = std::fs::read_to_string(me.with_extension("args")).unwrap();
    let mut words = text.lines();
    let mut c = std::process::Command::new(words.next().unwrap());
    let how = c.args(words).args(std::env::args_os().skip(1)).status().unwrap();
    std::process::exit(how.code().unwrap_or(1));
}
'''


def claude():
    """Claude Code, as `claude auth login` runs."""
    lab.bin = lab.dir + SEP + "bin"
    if MAC:
        return write(lab.bin + "/claude", base.FAKE_CLAUDE.replace("#!/usr/bin/python3 -I", "#!" + sys.executable + " -I", 1), 0o755)
    write(lab.dir + r"\claude.py", base.FAKE_CLAUDE)
    write(lab.dir + r"\wrap.rs", WRAP)
    os.makedirs(lab.bin)
    subprocess.run(["rustc", "-O", "-o", lab.bin + r"\claude.exe", lab.dir + r"\wrap.rs"], check=True)
    write(lab.bin + r"\claude.args", "\n".join([sys.executable, "-I", lab.dir + r"\claude.py"]) + "\n")


def environment():
    """Of the programs of ours: claude.ai and Anthropic are this test's."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("BASCULE_") and k != "GITHUB_ACTIONS"}
    proxy = "http://127.0.0.1:%d" % lab.web.proxy.getsockname()[1]
    return {**env, "HTTPS_PROXY": proxy, "SSL_CERT_FILE": lab.dir + "/ca.pem", "LAB": lab.dir, "PATH": lab.bin + os.pathsep + env["PATH"]}


def start(program, *args, log):
    apart = {"creationflags": 0x8 | 0x200} if WIN else {"start_new_session": True}
    env = environment()
    if log == "service":
        env["BASCULE_A11Y_DEBUG"] = "1"
    with open(f"{OUT}/{log}.log", "a") as f:
        return subprocess.Popen([program, *args], env=env, stdin=subprocess.DEVNULL, stdout=f, stderr=f, cwd=lab.dir, **apart)


def open_browser():
    rules = ", ".join(f"MAP {h}:443 127.0.0.1:{lab.web.port}" for h in HOSTS) + ", MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1"
    flags = ["--no-first-run", "--no-default-browser-check", "--ignore-certificate-errors", f"--host-resolver-rules={rules}", "--remote-debugging-port=9333",
             "--remote-allow-origins=*", f"--load-extension={lab.ext},{lab.cic}", "--window-size=1000,700", "--window-position=80,60"]
    if WIN:
        start(CHROMIUM, *flags, THEIRS[1], log="chromium")
    else:
        subprocess.run(["open", "-n", "-a", APP, "--args", *flags, "--use-mock-keychain", THEIRS[1]], check=True)
    wait("the browser answers", lambda: Cdp(9333), 90)
    return Cdp(9333)


def in_prefs():
    """The extensions Chromium has written down in the profile."""
    found = set()
    for f in ("Preferences", "Secure Preferences"):
        with open(f"{DATA}/Default/{f}", encoding="utf-8") as h:
            found |= set(json.load(h).get("extensions", {}).get("settings", {}))
    return found


def prepare():
    install()
    base.Lab.certificates(lab)
    lab.web = moves.Web(lab)
    lab.ext, lab.cic = lab.dir + SEP + "connector", lab.dir + SEP + "claude-in-chrome"
    shutil.copytree(ROOT + "/extension/chrome", lab.ext)
    shutil.copytree(ROOT + "/tools/claude-in-chrome", lab.cic)
    write(lab.cic + "/start.json", json.dumps({"account": "a@example.com", "signed": True, "shortcuts": ["mine"], "known": ["a@example.com"]}))
    accounts(["a", "b", "c"], "a")
    native_host()
    claude()
    write(DATA + "/Default/Preferences", json.dumps({"extensions": {"ui": {"developer_mode": True}}, "browser": {"has_seen_welcome_page": True}}))
    write(DATA + "/First Run", "")
    cdp = lab.cdp = open_browser()
    say(cdp.version)
    # Developer mode is set by its own page here: written in the file beforehand, it is not believed.
    cdp.in_page("chrome://extensions/", "!!(window.chrome && chrome.developerPrivate)", "new Promise((r) => chrome.developerPrivate.updateProfileConfiguration({ inDeveloperMode: true }, r))")
    cdp("Storage.setCookies", cookies=[{"name": c["name"], "value": c["value"], "domain": c["domain"], "path": "/", "secure": True, "httpOnly": c["httpOnly"], "expires": c["expirationDate"]} for c in lab.cookies("a")])
    cdp("Target.createTarget", url=THEIRS[0], background=True)
    wait("Chromium wrote both extensions down", lambda: {EXT, CIC} <= in_prefs(), 60)
    start(PROGRAM, "daemon", log="service")
    wait("the Connector is there", lambda: web()["connected"] and web()["a11y"] == "ready" and web()["account"] == "a", 120, where)


# ---- the tries ----------------------------------------------------------------------------------
def move(during=lambda: None):
    """« Switch Claude in Chrome » to another account: it goes there, and the person's pages are as they were."""
    to = "b" if web()["cic_account"] != "b" else "a"
    t0 = time.time()
    r = ask("web.cic_begin", to=to)
    check(r["mode"] == "auto", f"Claude in Chrome goes to {to}")
    wait("our page is there", lambda: its_pages(lab.cdp), 30, where)
    time.sleep(1)
    during()
    there = lambda: lab.web.cic["signed"] and lab.web.cic["account"] == to + "@example.com" and web()["cic_account"] == to
    wait("Claude in Chrome is there", there, 120, where)
    wait("our page is closed", lambda: lab.cdp.pages() == THEIRS, 40, lab.cdp.pages)
    say("   %.0f s" % (time.time() - t0))


def cover(full=False):
    """Another program of theirs, over the whole screen, where they are."""
    if WIN:
        code = "import tkinter as tk; r = tk.Tk(); r.title('their work'); r.configure(bg='teal'); r.state('zoomed'); r.mainloop()"
        p = subprocess.Popen([sys.executable, "-c", code])
        its = reader.WindowControl(searchDepth=1, Name="their work")
        wait("its window is there", lambda: its.Exists(2), 60)
        time.sleep(1)
        click(user32.GetSystemMetrics(0) // 2, user32.GetSystemMetrics(1) // 2)
    else:
        write(lab.dir + "/their work.txt", "their work\n")
        subprocess.run(["open", "-a", "TextEdit", lab.dir + "/their work.txt"], check=True)
        p = None
    wait("they are in another program", lambda: front() == COVER and (WIN or on_screen()[:1] == [COVER]), 30, front)
    if full:
        window_of(COVER, 'set value of attribute "AXFullScreen" of window 1 to true')
        time.sleep(5)
        check(on_screen()[:1] == [COVER], "it is in full screen, in a Space of its own")
    return p


def uncover(p):
    if p:
        p.kill()
    else:
        subprocess.run(["killall", COVER])
    time.sleep(2)


def they_are_back_in_it():
    wait("the program they were in has the keyboard again", lambda: front() == COVER, 10, lambda: f"{front()} has it")
    time.sleep(3)
    check(front() == COVER, "the program they were in has the keyboard again")


def covered():
    """Another program is over the browser's window, and they are in it: they are in it again afterwards."""
    p = cover()
    try:
        move()
        they_are_back_in_it()
    finally:
        uncover(p)


def full_screen():
    """The same, in full screen: its Space shows again."""
    p = cover(full=True)
    try:
        move()
        they_are_back_in_it()
        wait("its Space shows", lambda: on_screen()[:1] == [COVER], 10, on_screen)
    finally:
        uncover(p)


def sign_in():
    """They click « Sign in again » in Claude Bascule's window: the browser's opens in front of it."""
    p = start(os.path.join(PROGRAMS, "bascule-app.exe"), log="window")
    try:
        its = reader.WindowControl(searchDepth=1, Name="Claude Bascule")
        button = its.ButtonControl(Name="Sign in again")
        wait("the window is there, with its button", lambda: button.Exists(2), 120, lambda: [c.Name for c, _ in reader.WalkControl(its, maxDepth=12)][:60])
        wait("they are in Claude Bascule's window", lambda: front() == "bascule-app.exe", 10, front)
        r = button.BoundingRectangle
        click(r.xcenter(), r.ycenter())
        wait("the sign-in began", lambda: ask("state").get("sitting"), 20, where)
        wait("the sign-in's window is in front", lambda: front() == BROWSER, 10, lambda: f"{front()} is")
        picture("sign-in")
        time.sleep(1)
        check(front() == BROWSER, "the sign-in's window is in front of the one they clicked in")
        wait("the sign-in is over", lambda: not ask("state").get("sitting"), 120)
        check(lab.web.signed == ["c"], "they signed in")
    finally:
        p.kill()


def mains():
    """The browser's programs, without what each one starts."""
    found = []
    for p in psutil.process_iter(["exe", "cmdline"]):
        if p.info["exe"] == CHROMIUM and not any(w.startswith("--type=") for w in p.info["cmdline"] or []):
            found.append(p.pid)
    return found


def stuck():
    """The browser does not answer when they ask to sign in: it keeps its windows, none of ours waits to end it, and the sign-in goes on once it does."""
    [pid] = mains()
    browser = psutil.Process(pid)
    hosts = [p for p in browser.children(recursive=True) if "bascule" in " ".join(p.cmdline())]
    lab.web.signed.clear()
    browser.suspend()
    try:
        for p in hosts:
            p.kill()
        wait("the Connector is silent", lambda: not web()["connected"], 90)
        r = ask("renew.start", account="b", only=True, by="card")
        check(r["mode"] == "auto", "the sign-in waits for it")
        time.sleep(25)
        there = mains()
    finally:
        browser.resume()
    check(there == [pid] and mains() == [pid], f"it is the same one, alone ({pid}, {there}, {mains()})")
    wait("they signed in", lambda: lab.web.signed == ["b"] and not ask("state").get("sitting"), 150, lambda: f"{lab.web.signed} {where()}")


def locked():
    """The screen is locked: nothing opens, and the reason is said."""
    if WIN:
        assert user32.LockWorkStation(), "it cannot be locked here"
    else:
        ctypes.CDLL("/System/Library/PrivateFrameworks/login.framework/Versions/Current/login").SACLockScreenImmediate()
    time.sleep(6)
    ask("web.cic_begin", to="b" if web()["cic_account"] != "b" else "a")
    wait("it waits for the screen", lambda: web()["cic_hold"] == "locked", 20, where)
    for _ in range(50):
        assert lab.cdp.pages() == THEIRS, lab.cdp.pages()
        time.sleep(0.5)
    check(web()["cic_hold"] == "locked", "nothing opened under the lock")


def main():
    os.makedirs(OUT, exist_ok=True)
    assert not (os.path.exists(DATA) or os.path.exists(STATE)), "somebody's browser or Claude Bascule is here"
    threading.Thread(target=watch, daemon=True).start()
    bad = []
    prepare()
    say("the service sees:", where())
    # The sign-in first: a browser that was in front a moment ago may come back there by itself (Windows).
    for t in [sign_in, covered, stuck, locked] if WIN else [covered, full_screen, stuck, locked]:
        say(f"== {t.__name__}: {t.__doc__}")
        n, m = len(events()), len(SEEN)
        try:
            wait("their pages are as they were", lambda: lab.cdp.pages() == THEIRS, 30, lab.cdp.pages)
            t()
        except Exception as e:
            bad.append(t.__name__)
            say(f"   FAILED: {type(e).__name__}: {e}")
            picture(t.__name__)
            for e in events()[n:]:
                print("       ", e["at"][11:19], e["kind"], json.dumps(e["data"])[:200])
        say("   in front:", SEEN[max(0, m - 1):])
    return bad


try:
    failed = main()
except BaseException as e:
    failed = ["start"]
    say(f"FAILED to start: {type(e).__name__}: {e}", where())
    picture("start")
    for e in events():
        print("       ", e["at"][11:19], e["kind"], json.dumps(e["data"])[:200])
say("failed: " + ", ".join(failed) if failed else "all passed")
sys.stdout.flush()
os._exit(1 if failed else 0)
