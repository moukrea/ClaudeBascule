#!/usr/bin/env python3
# End to end, on Linux: the real service (`bascule daemon`), a real Chrome with a throwaway profile, the
# real Connector and native messaging host. Stand-ins for claude.ai (it lets Claude Code in with a recent
# sign-in only, as the real one does), Claude Code's sign-in, Anthropic's quotas, the desktop's commands
# and the person, who signs in to claude.ai when its page asks. Nothing leaves the computer: every address
# Chrome and the service may reach is mapped here.
#   tools/cic-e2e-linux.sh --renew runs it, in a session of its own (display, D-Bus, accessibility bus).
#   python3 -I tools/renew-e2e.py <bascule program> [scenario...]     scenarios: SCENARIOS below
# BASCULE_TEST_CHROME points at another Chrome program (google-chrome-stable by default); RENEW_E2E_JOBS: how
# many scenarios run at once (1).
import concurrent.futures, ctypes, faulthandler, fcntl, glob, http.server, json, os, shutil, signal, socket, sqlite3, ssl, subprocess, sys, tempfile, threading, time
import urllib.parse

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXT = "comipnngbifajjpfbagbmlfgckllcobj"
CC_CLIENT = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"
HOSTS = ["claude.ai", "claude.com", "platform.claude.com", "api.anthropic.com", "newassets.hcaptcha.com"]
CHROME = os.environ.get("BASCULE_TEST_CHROME") or shutil.which("google-chrome-stable") or shutil.which("google-chrome")
DAY = 86_400_000
WAYLAND = bool(os.environ.get("WAYLAND_DISPLAY"))
PAGES = ["https://claude.ai/one", "https://claude.ai/two"]  # the person's own


def now():
    return int(time.time() * 1000)


# ---- Claude Code: `claude auth login` as the service runs it, and the few other commands ----
FAKE_CLAUDE = r'''#!/usr/bin/python3 -I
import http.server, json, os, subprocess, sys, time
lab, args = os.environ["LAB"], sys.argv[1:]
with open(lab + "/calls", "a") as f: f.write("claude " + " ".join(args) + "\n")
if args[:1] == ["--version"]: print("2.1.352 (Claude Code)")
elif args[:2] == ["plugin", "list"]: print("[]")
elif args[:2] == ["plugin", "uninstall"]: print('{"success": false, "failureCode": "not_installed"}')
elif args[:3] == ["plugin", "marketplace", "remove"]: print('{"success": false, "failureCode": "not_configured"}')
elif args[:2] == ["auth", "login"]:
    email, slot = args[args.index("--email") + 1], os.environ["CLAUDE_CONFIG_DIR"]
    got = {}
    class H(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a): pass
        def do_GET(self):
            q = dict(p.split("=", 1) for p in self.path.split("?", 1)[-1].split("&") if "=" in p)
            if not self.path.startswith("/callback") or q.get("state") != "st4te": self.send_error(404); return
            got.update(q); self.send_response(302); self.send_header("location", "https://platform.claude.com/oauth/code/success?app=claude-code"); self.end_headers()
    s = http.server.HTTPServer(("127.0.0.1", 0), H); s.timeout = 1
    url = ("https://claude.com/cai/oauth/authorize?code=true&client_id=%s&response_type=code&redirect_uri=http%%3A%%2F%%2Flocalhost%%3A%d%%2Fcallback"
           "&scope=user%%3Ainference&code_challenge=x&code_challenge_method=S256&state=st4te&login_hint=%s") % ("''' + CC_CLIENT + r'''", s.server_port, email)
    print("Opening browser to sign in…", flush=True); print("If the browser didn't open, visit: " + url, flush=True)
    subprocess.run([os.environ["BROWSER"], url], check=False)
    end = time.time() + 180
    while not got and time.time() < end: s.handle_request()
    who = got.get("code", "")
    if not who: print("Couldn't log in: No authorization code received"); sys.exit(1)
    ms = int(time.time() * 1000)
    # The code names the account claude.ai was on, as Anthropic would tell.
    block = {"accessToken": "AT-%s-%d" % (who, ms), "refreshToken": "RT-%s-%d" % (who, ms), "expiresAt": ms + 8 * 3600000, "refreshTokenExpiresAt": ms + 30 * 86400000,
             "subscriptionType": "max", "accountUuid": "u-" + who, "organizationUuid": "o-" + who, "scopes": ["user:inference"]}
    os.umask(0o077)
    json.dump({"claudeAiOauth": block}, open(slot + "/.credentials.json", "w"))
    json.dump({"oauthAccount": {"emailAddress": who + "@example.com", "accountUuid": "u-" + who, "organizationUuid": "o-" + who}}, open(slot + "/.claude.json", "w"))
    print("Login successful.")
'''

# ---- the desktop's commands: a GNOME session, last touched as $LAB/idle says ----
FAKE = {
    "loginctl": '#!/bin/sh\ncase "$*" in *show-user*) echo 1;; *) printf "Type=x11\\nClass=user\\nState=active\\nLockedHint=no\\nIdleHint=no\\nIdleSinceHint=0\\n";; esac\n',
    "gdbus": '#!/bin/sh\ncat "$LAB/idle"\n',
    "busctl": "#!/bin/sh\nexit 1\n",
    # With a button, it stays until it is clicked ($LAB/click).
    # Interrupted, the real one closes its notification and ends well.
    "notify-send": '#!/bin/sh\ntrap "exit 0" INT\necho "notify-send $*" >> "$LAB/calls"\ncase "$*" in *--wait*) while [ -d "$LAB" ]; do [ -e "$LAB/click" ] && echo open && exit; sleep 0.2; done;; esac\n',
    "gsettings": "#!/bin/sh\nexit 0\n",
    "update-desktop-database": "#!/bin/sh\nexit 0\n",
    "systemctl": '#!/bin/sh\n[ "$2" = show-environment ] && env | grep -E "^(DISPLAY|WAYLAND_DISPLAY|XDG_CURRENT_DESKTOP|XDG_SESSION_TYPE)="\n',
    # A unit of its own is a process group of its own here. What systemd does when the unit's first process ends (Chrome's
    # own « Relaunch », a launcher that starts it and is done) is not played: `opener::start::unit`.
    "systemd-run": '''#!/usr/bin/python3 -I
import os, subprocess, sys
args = sys.argv[1:]
with open(os.environ["LAB"] + "/calls", "a") as f: f.write("systemd-run " + " ".join(args) + "\\n")
i = args.index("--"); env = dict(os.environ)
env.update(a[len("--setenv="):].split("=", 1) for a in args[:i] if a.startswith("--setenv="))
log = open(os.environ["LAB"] + "/chrome.log", "a")
subprocess.Popen([a.replace("$$", "$") for a in args[i + 1:]], env=env, start_new_session=True, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
''',
}

CONSENT = """<!doctype html><meta charset="utf-8"><title>Authorize | Claude</title>
<h1>Claude Code would like to connect to your Claude chat account</h1><p id="who">&nbsp;</p>
<button id="no">Decline</button> <button id="yes">Authorize</button>
<script>
const q = new URLSearchParams(location.search);
setTimeout(() => { document.getElementById("who").textContent = "Logged in as %(email)s"; }, 700);
document.getElementById("yes").onclick = (e) => {
  fetch("/seen?trusted=" + e.isTrusted);
  if (%(real)s && !e.isTrusted) return;
  location = q.get("redirect_uri") + "?code=%(who)s&state=" + q.get("state");
};
</script>"""

# claude.ai's sign-in page: the person signs in when the test lets them.
LOGIN = """<!doctype html><meta charset="utf-8"><title>Sign in - Claude</title>
<h1>Sign in to continue</h1><input value="%(email)s"><button>Continue with email</button>
<script>
const q = new URLSearchParams(location.search);
setInterval(async () => {
  const who = await (await fetch("/person?email=" + encodeURIComponent(q.get("email") || ""))).text();
  if (who) location = "/session?as=" + who + "&from=" + encodeURIComponent(q.get("from") || q.get("returnTo") || "/new");
}, 300);
</script>"""


class Web:
    """claude.ai and its neighbours, over TLS, and Anthropic's quotas; a proxy for the service's requests."""

    def __init__(self, lab):
        self.lab, self.real_press, self.seen, self.refused = lab, False, [], set()
        # The person: which account they sign in with on a page that says this address; None: not now.
        self.person = lambda email: email.split("@")[0]
        # The sign-ins they made, and whether claude.ai then goes back to where it was asked from.
        self.signed, self.comes_back = [], True
        # claude.ai does not answer (no network); and the browser each session was first used in: it is
        # refused in any other (seen on 24 November 2026).
        self.offline, self.bound = False, {}
        web = self

        class H(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *a):
                pass

            def send(self, code, body="", kind="text/html; charset=utf-8", **headers):
                body = body.encode()
                self.send_response(code)
                for k, v in {"content-type": kind, "content-length": str(len(body)), "cache-control": "no-store", **headers}.items():
                    self.send_header(k.replace("_", "-"), v)
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                host, path = self.headers.get("host", "").split(":")[0], self.path.split("?")[0]
                key = next((c.split("=", 1)[1] for c in self.headers.get("cookie", "").split("; ") if c.startswith("sessionKey=")), None)
                # « S-<name> »: signed in weeks ago; « F-<name>-<n> »: just now. Both work for claude.ai.
                who = key.split("-")[1] if key else None
                q = dict(urllib.parse.parse_qsl(self.path.split("?", 1)[-1]))
                browser = "second" if "SecondBrowser" in self.headers.get("user-agent", "") else "first"
                if key and host == "claude.ai" and web.bound.setdefault(key, browser) != browser:
                    key = who = None
                web.seen.append((host + path, who))
                if host == "api.anthropic.com":
                    token = self.headers.get("authorization", "").removeprefix("Bearer ")
                    ok = token.startswith("AT-") and token.split("-")[1] not in web.refused
                    self.send(200 if ok else 401, json.dumps({"five_hour": {"utilization": 3.0, "resets_at": None}, "seven_day": {"utilization": 10.0, "resets_at": None}} if ok else {}), "application/json")
                elif web.more(self, host, path, who, q):
                    pass
                elif host == "claude.com":
                    self.send(307, location="https://claude.ai/oauth/authorize?" + self.path.split("?", 1)[-1])
                elif host == "platform.claude.com":
                    self.send(200, "<title>Claude</title><p>You can close this tab.</p>")
                elif web.offline and path.startswith("/api/"):
                    self.close_connection = True
                elif path == "/api/account":
                    if who:
                        self.send(200, json.dumps({"email_address": who + "@example.com"}), "application/json")
                    else:
                        self.send(403, json.dumps({"error": {"details": {"error_code": "account_session_invalid"}}}), "application/json")
                elif path == "/oauth/authorize":
                    if key and key.startswith("F-"):
                        self.send(200, CONSENT % {"email": who + "@example.com", "who": who, "real": "true" if web.real_press else "false"})
                    elif who:
                        self.send(302, location="/login?" + urllib.parse.urlencode({"reauth": "1", "from": self.path, "email": who + "@example.com"}))
                    else:
                        self.send(302, location="/login?" + urllib.parse.urlencode({"returnTo": self.path, "email": q.get("login_hint", "")}))
                elif path == "/login":
                    self.send(200, LOGIN % {"email": q.get("email", "")})
                elif path == "/person":
                    self.send(200, web.person(q.get("email", "")) or "", "text/plain")
                elif path == "/session":
                    web.signed.append(q["as"])
                    self.send_response(302)
                    for k, v in (("sessionKey", f"F-{q['as']}-{len(web.signed)}"), ("lastActiveOrg", "o-" + q["as"])):
                        self.send_header("set-cookie", f"{k}={v}; Domain=.claude.ai; Path=/; Secure; {'HttpOnly; ' if k == 'sessionKey' else ''}SameSite=Lax; Max-Age=2000000")
                    self.send_header("location", q["from"] if web.comes_back else "/new")
                    self.send_header("content-length", "0")
                    self.end_headers()
                else:
                    self.send(200, "<title>Claude</title><p>%s</p>" % path)

        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(lab.dir + "/leaf.pem", lab.dir + "/leaf.key")

        class S(http.server.ThreadingHTTPServer):
            daemon_threads = True

            def get_request(self):
                s, a = super().get_request()
                s.settimeout(30)
                return s, a

            def finish_request(self, request, client):
                try:
                    super().finish_request(ctx.wrap_socket(request, server_side=True), client)
                except (OSError, ssl.SSLError):
                    pass

        self.tls = S(("127.0.0.1", 0), H)
        self.port = self.tls.server_port
        threading.Thread(target=self.tls.serve_forever, daemon=True).start()
        # The service's requests go through it, and nowhere else.
        self.proxy = socket.create_server(("127.0.0.1", 0))
        threading.Thread(target=self.relay, daemon=True).start()

    def more(self, page, host, path, who, q):
        """Another test's own pages: whether it answered."""
        return False

    def relay(self):
        def pipe(a, b):
            try:
                while d := a.recv(65536):
                    b.sendall(d)
            except OSError:
                pass
            for s in (a, b):
                try:
                    s.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

        while True:
            c, _ = self.proxy.accept()

            def serve(c=c):
                head = b""
                while b"\r\n\r\n" not in head:
                    d = c.recv(4096)
                    if not d:
                        return
                    head += d
                target = head.split()[1].decode()
                if target.split(":")[0] not in HOSTS:
                    c.sendall(b"HTTP/1.1 403 Forbidden\r\n\r\n")
                    c.close()
                    return
                up = socket.create_connection(("127.0.0.1", self.port))
                c.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
                threading.Thread(target=pipe, args=(c, up), daemon=True).start()
                pipe(up, c)

            threading.Thread(target=serve, daemon=True).start()


class Lab:
    TRACE = 0  # how many lines of the service's own output are shown when a scenario fails
    WEB = Web

    def __init__(self, program):
        # Short: the path of a socket in there has a hundred characters at most.
        self.dir = tempfile.mkdtemp(prefix="bsc-", dir=os.environ.get("TMPDIR") or "/tmp")
        os.chmod(self.dir, 0o700)
        self.home, self.bin = self.dir + "/home", self.dir + "/bin"
        self.profiles = self.home + "/.config/google-chrome"
        for d in (self.home, self.bin, self.dir + "/state/accounts", self.dir + "/config", self.dir + "/main"):
            os.makedirs(d, mode=0o700)
        self.program = self.bin + "/bascule"
        shutil.copy(program, self.program)
        for name, text in {**FAKE, "claude": FAKE_CLAUDE}.items():
            self.write(f"{self.bin}/{name}", text, 0o755)
        self.idle(0)
        self.certificates()
        self.web = self.WEB(self)
        self.env = {"HOME": self.home, "LAB": self.dir, "PATH": self.bin + ":/usr/bin:/bin", "LANG": "en_US.UTF-8", "TMPDIR": self.dir,
            "XDG_SESSION_TYPE": "wayland" if WAYLAND else "x11", "XDG_RUNTIME_DIR": os.environ["XDG_RUNTIME_DIR"], "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
            "XDG_CURRENT_DESKTOP": "TEST", "BASCULE_STATE": self.dir + "/state", "BASCULE_CONFIG": self.dir + "/config", "BASCULE_CLAUDE_DIR": self.dir + "/main",
            "HTTPS_PROXY": "http://127.0.0.1:%d" % self.web.proxy.getsockname()[1], "SSL_CERT_FILE": self.dir + "/ca.pem", "DISABLE_AUTOUPDATER": "1",
            **{k: os.environ[k] for k in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY") if k in os.environ}}
        # The Connector where the installer puts it, its native host, and the launcher the user has.
        shutil.copytree(ROOT + "/extension/chrome", self.home + "/.local/share/claude-bascule/chrome-extension")
        self.ext = self.home + "/.local/share/claude-bascule/chrome-extension"
        self.write(self.profiles + "/NativeMessagingHosts/io.github.moukrea.claudebascule.json", json.dumps({"name": "io.github.moukrea.claudebascule",
            "description": "Claude Bascule", "path": self.program, "type": "stdio", "allowed_origins": [f"chrome-extension://{EXT}/"]}))
        rules = ", ".join(f"MAP {h}:443 127.0.0.1:{self.web.port}" for h in HOSTS) + ", MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1"
        self.flags = ["--password-store=basic", "--no-first-run", "--no-default-browser-check", "--ignore-certificate-errors", "--ozone-platform=" + ("wayland" if WAYLAND else "x11"), f"--host-resolver-rules={rules}"]
        self.launcher(CHROME)
        self.service, self.chrome, self.pid = None, None, None

    def launcher(self, *start):
        """What the browser's icon runs."""
        words = " ".join(f'"{w}"' if " " in w else w for w in [*start, *self.flags])
        self.write(self.home + "/.local/share/applications/google-chrome.desktop", f"[Desktop Entry]\nType=Application\nName=Google Chrome\nExec={words} %U\n\n[Desktop Action new]\nExec=/bin/false\n")

    def idle(self, minutes):
        """The computer was last touched so long ago."""
        self.write(self.dir + "/idle", f"(uint64 {minutes * 60000},)\n")

    def write(self, path, text, mode=0o600):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)
        os.chmod(path, mode)

    def certificates(self):
        def ossl(*a):
            subprocess.run(["openssl", *a], check=True, cwd=self.dir, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        ossl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem", "-days", "2", "-subj", "/CN=Test", "-addext", "basicConstraints=critical,CA:TRUE")
        ossl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "leaf.key", "-out", "leaf.csr", "-subj", "/CN=claude.ai")
        self.write(self.dir + "/ext", "subjectAltName=" + ",".join("DNS:" + h for h in HOSTS) + "\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n")
        ossl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-out", "leaf.pem", "-days", "2", "-extfile", "ext")

    # ---- accounts ----
    def slot(self, name):
        return f"{self.dir}/state/accounts/{name}"

    def account(self, name, place, days=None, session=True):
        """`place`: the folder its sign-in is in; `days` before it ends, None: it ended."""
        o = {"accessToken": f"AT-{name}-0", "refreshToken": f"RT-{name}-0", "expiresAt": now() + 6 * 3_600_000, "refreshTokenExpiresAt": now() + int((days or 0) * DAY),
             "subscriptionType": "max", "accountUuid": "u-" + name, "organizationUuid": "o-" + name}
        if days is None:
            o = {"expiresAt": 0, "loginEnded": "time_limit", "refreshTokenExpiresAt": now() - DAY, "subscriptionType": "max", "accountUuid": "u-" + name, "organizationUuid": "o-" + name}
        self.write(place + "/.credentials.json", json.dumps({"claudeAiOauth": o}))
        self.write(place + "/.claude.json", json.dumps({"oauthAccount": {"emailAddress": name + "@example.com", "accountUuid": "u-" + name, "organizationUuid": "o-" + name}}))
        if session:
            self.write(self.slot(name) + "/web-session.json", json.dumps({"email": name + "@example.com", "saved_at": now() - DAY, "cookies": self.cookies(name)}))

    def cookies(self, name):
        def c(k, v):
            return {"name": k, "value": v, "domain": ".claude.ai", "path": "/", "secure": True, "httpOnly": k == "sessionKey", "sameSite": "lax", "hostOnly": False, "session": False, "expirationDate": time.time() + 20 * 86400, "storeId": "0"}

        return [c("sessionKey", "S-" + name), c("lastActiveOrg", "o-" + name)]

    def settings(self, names, **kv):
        self.write(self.dir + "/config/accounts.toml", "".join(f'[[account]]\nname = "{n}"\nemail = "{n}@example.com"\n' for n in names))
        self.write(self.dir + "/config/config.toml", "".join(f"{k} = {json.dumps(v)}\n" for k, v in {"check_updates": False, "cic_follow": False, "language": "en", "active_poll_seconds": 15, **kv}.items()))

    def token(self, place):
        return json.load(open(place + "/.credentials.json")).get("claudeAiOauth") or {}

    # ---- the browser, as the person used it before ----
    def debugged(self, access):
        """What starts it for `pipe`, and in what environment."""
        env = {**self.env, "HOME": self.dir + "/elsewhere", **({"ACCESSIBILITY_ENABLED": access} if access else {})}
        return [CHROME, *self.flags, "--user-data-dir=" + self.profiles], env

    def pipe(self, *args, access="0"):
        """Chrome driven through its DevTools pipe (this test's own steps only). It refuses that on a
        user's usual folder: from another home, this one is not. `access`: its accessibility variable."""
        r3, w3 = os.pipe()
        r4, w4 = os.pipe()

        def fds():
            a, b = fcntl.fcntl(r3, fcntl.F_DUPFD, 100), fcntl.fcntl(w4, fcntl.F_DUPFD, 100)
            os.dup2(a, 3)
            os.dup2(b, 4)

        log = open(self.dir + "/chrome.log", "a")
        argv, env = self.debugged(access)
        p = subprocess.Popen([*argv, "--remote-debugging-pipe", "--enable-unsafe-extension-debugging", *args], env=env,
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, preexec_fn=fds, close_fds=False, start_new_session=True)
        os.close(r3)
        os.close(w4)
        out, state = os.fdopen(w3, "wb", buffering=0), {"id": 0, "buf": b""}

        def call(method, session=None, **params):
            state["id"] += 1
            page = {"sessionId": session} if session else {}
            ended = lambda: RuntimeError(f"Chrome ended ({p.poll()}): " + open(self.dir + "/chrome.log").read()[-900:])
            try:
                out.write(json.dumps({"id": state["id"], "method": method, "params": params, **page}).encode() + b"\0")
            except BrokenPipeError:
                raise ended() from None
            while True:
                while b"\0" not in state["buf"]:
                    d = os.read(r4, 65536)
                    if not d:
                        raise ended()
                    state["buf"] += d
                line, state["buf"] = state["buf"].split(b"\0", 1)
                m = json.loads(line)
                if m.get("id") == state["id"]:
                    if "error" in m:
                        raise RuntimeError(f"{method}: {m['error']}")
                    return m["result"]

        return p, call

    def extensions(self):
        """Those the person has, by their id: the folder of each."""
        return {EXT: self.ext}

    def sign_in(self, call, name):
        call("Storage.setCookies", cookies=[{"name": c["name"], "value": c["value"], "domain": c["domain"], "path": "/", "secure": True, "httpOnly": c["httpOnly"], "expires": c["expirationDate"]} for c in self.cookies(name)])

    def prepare(self, signed_in):
        """The Connector loaded from its folder, claude.ai signed in with `signed_in`, two pages open."""
        prefs = self.profiles + "/Default/Preferences"
        self.write(prefs, json.dumps({"extensions": {"ui": {"developer_mode": True}}, "session": {"restore_on_startup": 1}}))
        # A Chrome that ends on a busy machine may not have written claude.ai's session down: once more, then.
        for pages in (PAGES, [], []):
            self.first_run(signed_in, pages)
            if self.written():
                break
        assert self.written(), "Chrome did not keep claude.ai's session"
        # Loaded that way it goes with this run; as « Load unpacked » does it, it stays.
        with open(prefs) as f:
            v = json.load(f)
        for i in self.extensions():
            v["extensions"]["settings"][i]["creation_flags"] = 38
        v["extensions"].setdefault("ui", {})["developer_mode"] = True
        self.write(prefs, json.dumps(v))
        os.path.exists(self.dir + "/calls") and os.remove(self.dir + "/calls")
        self.web.seen.clear()

    def written(self):
        for f in glob.glob(self.profiles + "/Default/**/Cookies", recursive=True):
            db = sqlite3.connect(f"file:{f}?mode=ro", uri=True)
            try:
                if db.execute("select 1 from cookies where host_key like '%claude.ai' and name = 'sessionKey'").fetchone():
                    return True
            except sqlite3.OperationalError:
                pass  # it ended in the middle of writing: its next run puts that right
            finally:
                db.close()
        return False

    def first_run(self, signed_in, pages):
        p, call = self.pipe(*pages)
        for folder in self.extensions().values():
            call("Extensions.loadUnpacked", path=folder)
        self.sign_in(call, signed_in)
        self.wait("the person's pages open", lambda: self.open_pages(call) == PAGES and self.loaded() == PAGES, 60, lambda: self.open_pages(call))
        self.wait("claude.ai is signed in", lambda: self.session(call), 20)
        time.sleep(4)  # Chrome writes its session down every few seconds
        self.quit(p, call)

    def browser_after(self):
        """What the person finds at their next start: claude.ai's session and their pages."""
        p, call = self.pipe("--profile-directory=Default")
        time.sleep(6)
        jar = {c["name"]: c["value"] for c in call("Storage.getCookies")["cookies"] if c["domain"].endswith("claude.ai")}
        pages = self.open_pages(call)
        self.quit(p, call)
        return jar.get("sessionKey"), pages

    @staticmethod
    def open_pages(call):
        return sorted(t["url"] for t in call("Target.getTargets")["targetInfos"] if t["type"] == "page")

    @staticmethod
    def quit(p, call):
        """Closed as its menu does it."""
        try:
            call("Browser.close")
        except (RuntimeError, OSError):
            pass
        p.wait(60)

    def another_browser(self, signed_in):
        """Another browser of theirs with the Connector too, signed in to claude.ai over there. How to ask
        for its session and its pages, and how to close it."""
        profiles, flags = self.profiles, self.flags
        manifest = "/NativeMessagingHosts/io.github.moukrea.claudebascule.json"
        self.profiles = self.home + "/.config/second"
        self.write(self.profiles + manifest, open(profiles + manifest).read())
        self.flags = [*flags, "--user-agent=Mozilla/5.0 (X11; Linux x86_64) Chrome/159.0.0.0 Safari/537.36 SecondBrowser"]
        p, call = self.pipe("https://claude.ai/three")
        self.profiles, self.flags = profiles, flags
        call("Extensions.loadUnpacked", path=self.ext)
        call("Storage.setCookies", cookies=[{"name": c["name"], "value": c["value"].replace("S-", "T-"), "domain": c["domain"], "path": "/", "secure": True, "httpOnly": True, "expires": c["expirationDate"]} for c in self.cookies(signed_in)])
        return (lambda: self.session(call)), (lambda: self.open_pages(call)), (lambda: self.quit(p, call))

    def tab(self, path):
        """They open a page of claude.ai in a tab of their own."""
        return self.cdp("Target.createTarget", url="https://claude.ai" + path)["targetId"]

    def open_browser(self, access="0", forget=True):
        """The person's own Chrome, open with their pages (their first load is forgotten: `loaded`)."""
        self.chrome, self.cdp = self.pipe(access=access)
        self.wait("the person's pages are back", lambda: self.pages() == PAGES and self.loaded() == PAGES and self.session(), 90, lambda: f"{self.pages()} {self.loaded()} {self.session()}")
        time.sleep(1)
        if forget:
            self.web.seen.clear()

    def loaded(self):
        """The person's pages loaded since claude.ai's visits were last cleared."""
        return [p for p in PAGES if any("https://" + url == p for url, _ in list(self.web.seen))]

    def left_alone(self):
        """The person's own pages: there, and not loaded again since the browser opened."""
        self.wait("no page of ours is left", lambda: self.pages() == PAGES, 30, self.pages)
        again = self.loaded()
        check(not again, f"their pages were not touched {again or ''}")

    def pages(self):
        return self.open_pages(self.cdp)

    def session(self, call=None):
        """claude.ai's session in their browser."""
        jar = {c["name"]: c["value"] for c in (call or self.cdp)("Storage.getCookies")["cookies"] if c["domain"].endswith("claude.ai")}
        return jar.get("sessionKey")

    def back(self, key):
        self.wait(f"claude.ai is on {key}", lambda: self.session() == key, 40, self.session)

    def chromes(self):
        """The Chrome that runs on this lab's folder, as its own lock names it (its command line and its
        environment say nothing sure: Chrome writes over them), until its process is gone: it takes its
        lock away a moment before."""
        try:
            self.pid = int(os.readlink(self.profiles + "/SingletonLock").rsplit("-", 1)[1])
        except (OSError, ValueError):
            pass
        try:
            os.kill(self.pid, 0) if self.pid else None
        except OSError:
            self.pid = None
        return [self.pid] if self.pid else []

    # ---- the service ----
    def start(self):
        log = open(self.dir + "/service.log", "a")
        self.service = subprocess.Popen([self.program, "daemon"], env=self.env, stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)

    def stop(self, sig=signal.SIGTERM):
        """With what it started, as systemd stops it."""
        if self.service:
            os.killpg(self.service.pid, sig)
            self.service.wait(20)
            self.service = None

    def events(self, *kinds):
        try:
            lines = [json.loads(l) for l in open(self.dir + "/state/events.jsonl")]
        except FileNotFoundError:
            return []
        return [e for e in lines if not kinds or e["kind"] in kinds]

    def calls(self, start):
        try:
            return [l for l in open(self.dir + "/calls") if l.startswith(start)]
        except FileNotFoundError:
            return []

    def wait(self, what, test, secs, now=lambda: ""):
        """`now`: what there is instead, said when it never comes."""
        end = time.time() + secs
        while time.time() < end:
            if test():
                return
            if self.service and self.service.poll() is not None:
                raise AssertionError("the service ended: " + open(self.dir + "/service.log").read()[-800:])
            time.sleep(0.3)
        raise AssertionError(f"not in {secs} s: {what} {now()}")

    def status(self):
        return subprocess.run([self.program, "status"], env=self.env, capture_output=True, text=True, timeout=30).stdout

    def close(self):
        try:
            self.stop(signal.SIGKILL)
        except Exception:
            pass
        for pid in self.chromes():
            os.kill(pid, signal.SIGKILL)
        time.sleep(1)
        shutil.rmtree(self.dir, ignore_errors=True)


def check(cond, what):
    if not cond:
        raise AssertionError(what)
    print("   ok:", what, flush=True)


def said(p, secs=300):
    """What `bascule renew` said, once it is over."""
    out = p.communicate(timeout=secs)[0].strip()
    print("   | " + out.replace("\n", "\n   | "))
    return out


def click(l, page, text):
    """A real click on the button that says `text`, in the page whose address starts so."""
    there = lambda: [t for t in l.cdp("Target.getTargets")["targetInfos"] if t["url"].startswith(page)]
    l.wait(page, there, 30)
    s = l.cdp("Target.attachToTarget", targetId=there()[0]["targetId"], flatten=True)["sessionId"]

    def find(node):
        inside = node.get("children", []) + node.get("shadowRoots", [])
        if node["nodeName"] == "BUTTON" and any(c.get("nodeValue", "").strip() == text for c in inside):
            return node["nodeId"]
        return next((n for n in map(find, inside) if n), None)

    node = []
    l.wait(f"the button « {text} »", lambda: node.append(find(l.cdp("DOM.getDocument", session=s, depth=-1, pierce=True)["root"])) or node[-1], 20)
    x = l.cdp("DOM.getBoxModel", session=s, nodeId=node[-1])["model"]["content"]
    at = {"x": (x[0] + x[4]) / 2, "y": (x[1] + x[5]) / 2, "button": "left", "clickCount": 1}
    for kind in ("mousePressed", "mouseReleased"):
        l.cdp("Input.dispatchMouseEvent", session=s, type=kind, **at)


def close_window():
    """A click on the cross of the only window on this display: it is asked to close, as a window manager does."""
    X = ctypes.CDLL("libX11.so.6")
    Ptr, Id = ctypes.c_void_p, ctypes.c_ulong
    X.XOpenDisplay.restype, X.XDefaultRootWindow.restype, X.XInternAtom.restype = Ptr, Id, Id
    X.XDefaultRootWindow.argtypes, X.XInternAtom.argtypes = [Ptr], [Ptr, ctypes.c_char_p, ctypes.c_int]
    X.XQueryTree.argtypes = [Ptr, Id, Ptr, Ptr, Ptr, Ptr]
    X.XGetWMProtocols.argtypes = [Ptr, Id, Ptr, Ptr]
    X.XSendEvent.argtypes = [Ptr, Id, ctypes.c_int, ctypes.c_long, Ptr]
    X.XFlush.argtypes = X.XCloseDisplay.argtypes = [Ptr]
    d = X.XOpenDisplay(None)
    protocols, close = X.XInternAtom(d, b"WM_PROTOCOLS", 0), X.XInternAtom(d, b"WM_DELETE_WINDOW", 0)
    root, parent, kids, n = Id(), Id(), ctypes.POINTER(Id)(), ctypes.c_uint()
    X.XQueryTree(d, X.XDefaultRootWindow(d), ctypes.byref(root), ctypes.byref(parent), ctypes.byref(kids), ctypes.byref(n))

    class Message(ctypes.Structure):
        _fields_ = [("type", ctypes.c_int), ("serial", Id), ("send_event", ctypes.c_int), ("display", Ptr), ("window", Id),
                    ("message_type", Id), ("format", ctypes.c_int), ("data", ctypes.c_long * 5), ("pad", ctypes.c_long * 24)]

    for w in kids[:n.value]:
        all, k = ctypes.POINTER(Id)(), ctypes.c_int()
        if X.XGetWMProtocols(d, w, ctypes.byref(all), ctypes.byref(k)) and close in all[:k.value]:
            m = Message(33, 0, 1, d, w, protocols, 32)
            m.data[0] = close
            X.XSendEvent(d, w, 0, 0, ctypes.byref(m))
    X.XFlush(d)
    X.XCloseDisplay(d)


def opened(l):
    """How the service opened the browser."""
    return l.calls("systemd-run --user --collect --quiet --unit claude-bascule-browser-")


def answers(l):
    l.wait("the service answers", lambda: "renew" in l.status(), 30)


def renewed(l, names, before=()):
    for n in names:
        t = l.token(l.dir + "/main" if n == "active" else l.slot(n))
        check(t.get("refreshToken", "").startswith(f"RT-{n}-") and not t["refreshToken"].endswith("-0") and t["refreshTokenExpiresAt"] > now() + 29 * DAY, f"{n} signed in again for 30 days")
    left = [d for d in os.listdir(l.dir + "/state/accounts") if d.startswith(".signin")]
    check(not left, "no sign-in folder is left")


def journal(l, *kinds):
    for e in l.events():
        if e["kind"].split(".")[0] in ("renew", "sitting", "login") or e["kind"] in kinds:
            print("     ", e["at"][11:21], e["kind"], json.dumps({k: v for k, v in e["data"].items() if v not in (None, False)}))


def renew(l, *args):
    """`bascule renew`, as the person types it."""
    return subprocess.Popen([l.program, "renew", *args], env=l.env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


def connected(l):
    l.wait("the Connector connects", lambda: l.events("web.account"), 90)


def scenario_sitting(l):
    """The browser is closed: one gesture, one window, one claude.ai sign-in per account, and it is as it was."""
    l.settings(["active", "a1", "a2", "a3", "a4"])
    l.account("active", l.dir + "/main", days=2.9)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"), session=False)
    l.account("a3", l.slot("a3"), days=8)
    l.account("a4", l.slot("a4"), days=20)
    l.prepare("active")
    l.start()
    answers(l)
    check("bascule renew a1" in l.status(), "`bascule status` says what to do")
    time.sleep(8)
    check(not opened(l) and not l.chromes(), "no browser opens by itself")
    t0 = time.time()
    p = renew(l)
    l.wait("the window opens", lambda: ("claude.ai/login", "a1") in l.web.seen, 120)
    print("   claude.ai's sign-in page %.1f s after the gesture, the browser being closed" % (time.time() - t0))
    out = said(p)
    print("   done after %.1f s" % (time.time() - t0))
    journal(l)
    check(p.returncode == 0 and "Signed in again: a1@example.com, a2@example.com, a3@example.com, active@example.com." in out, "the command says who")
    check(l.web.signed == ["a1", "a2", "a3", "active"], "one sign-in each, the active account last")
    renewed(l, ["a1", "a2", "a3", "active"])
    check(l.token(l.dir + "/main")["accountUuid"] == "u-active", "Claude Code stays on its account")
    check(l.token(l.slot("a4"))["refreshToken"] == "RT-a4-0", "the one that ends in 20 days is left alone")
    calls = opened(l)
    check(len(calls) == 1 and "ACCESSIBILITY_ENABLED=1" in calls[0] and "--profile-directory=Default" in calls[0], "opened once, in a unit of its own, in the Connector's profile")
    l.wait("the browser ends by itself", lambda: not l.chromes(), 40)
    told = l.calls("notify-send")
    check(len(told) == 1 and "Signed in again for 30 days on this computer" in told[0], "one notice, at the end")
    l.stop()
    key, pages = l.browser_after()
    check(key and key.startswith("F-active-"), "claude.ai is on the account it was on, signed in again")
    check(pages == PAGES, f"the person's pages are as they left them ({pages})")


def scenario_fresh(l):
    """The person signs in to claude.ai for a reason of their own: Claude Code gets its 30 days, without a word."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"), days=10)
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    for n, email in (("a1", "a1@example.com"), ("active", "active@example.com")):
        t0 = time.time()
        page = l.cdp("Target.createTarget", url="https://claude.ai/login?email=" + email)["targetId"]
        l.wait(f"{n} is renewed", lambda: [e for e in l.events("login.adopted") if e["data"]["account"] == n], 90)
        print("   %s: %.1f s after its sign-in page opened" % (n, time.time() - t0))
        time.sleep(5)
        check(l.session().startswith(f"F-{n}-"), "claude.ai stays where the person put it")
        l.cdp("Target.closeTarget", targetId=page)
        time.sleep(1)
        l.left_alone()
    journal(l, "web.signed_in")
    renewed(l, ["a1", "active"])
    check([e["data"]["why"] for e in l.events("renew.done")] == ["fresh", "fresh"], "by itself")
    check(not l.calls("notify-send"), "without a word")
    # Once is enough.
    l.cdp("Target.createTarget", url="https://claude.ai/login?email=a1@example.com")
    time.sleep(12)
    check(len(l.events("renew.start")) == 2, "less than a day old, it is not made again")


def scenario_again(l):
    """claude.ai's session is there, its sign-in too old: tried once, kept, and renewed when the person signs in."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.idle(180)
    l.web.person = lambda email: None
    l.prepare("active")
    l.open_browser()
    l.start()
    l.wait("Anthropic asks", lambda: l.events("renew.again"), 120)
    l.back("S-active")
    l.left_alone()
    check(os.path.exists(l.slot("a1") + "/web-session.json"), "the session stays: it works for claude.ai")
    time.sleep(75)
    check(len(l.events("renew.start")) == 1, "not tried again")
    check(not l.web.signed and not l.events("renew.failed"), "nothing failed, nobody signed in")
    l.web.person = lambda email: email.split("@")[0]
    l.idle(0)
    l.cdp("Target.createTarget", url="https://claude.ai/login?email=a1@example.com")
    l.wait("a1 is renewed", lambda: l.events("login.adopted"), 90)
    journal(l, "web.signed_in")
    renewed(l, ["a1"])


def scenario_closed(l):
    """The person closes the window: over, nothing is said, everything is as it was."""
    l.settings(["active", "a1", "a2"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"))
    l.web.person = lambda email: None
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    p = renew(l, "a2")
    l.wait("claude.ai's sign-in page", lambda: ("claude.ai/login", "a2") in l.web.seen, 60)
    time.sleep(2)
    ours = [t for t in l.cdp("Target.getTargets")["targetInfos"] if t["url"].startswith("https://claude.ai/login")]
    check(len(ours) == 1 and "email=a2%40example.com" in ours[0]["url"], "the page has the address filled in")
    l.cdp("Target.closeTarget", targetId=ours[0]["targetId"])
    out = said(p, 60)
    check(p.returncode == 1 and "Not done: a2@example.com, a1@example.com." in out, "the command says what is left")
    l.back("S-active")
    l.left_alone()
    journal(l)
    check(not l.calls("notify-send") and not l.events("renew.failed"), "without a complaint")
    # The way back is written before anything changes: a service killed in the middle puts it back too.
    p = renew(l, "a1")
    l.wait("claude.ai's sign-in page again", lambda: ("claude.ai/login", "a1") in l.web.seen, 60)
    l.stop(signal.SIGKILL)
    p.communicate(timeout=60)
    check(l.session() == "S-a1", "killed in the middle")
    l.start()
    l.wait("claude.ai is put back", lambda: l.session() == "S-active" and l.pages() == PAGES, 90)
    time.sleep(5)
    l.left_alone()
    check(l.session() == "S-active", "the next service puts claude.ai back and closes the window")


def scenario_quit(l):
    """The browser, opened for it, is quit in the middle: at its next start claude.ai is put back."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.web.person = lambda email: None
    l.prepare("active")
    l.start()
    answers(l)
    p = renew(l, "a1")
    l.wait("claude.ai's sign-in page", lambda: ("claude.ai/login", "a1") in l.web.seen, 120)
    os.kill(l.chromes()[0], signal.SIGTERM)
    out = p.communicate(timeout=60)[0]
    check(p.returncode == 1 and "Not done: a1@example.com." in out, "the command says what is left")
    l.wait("the browser ends", lambda: not l.chromes(), 40)
    time.sleep(5)
    check(not l.chromes(), "it is not opened again")
    l.web.seen.clear()
    l.open_browser(forget=False)
    l.wait("claude.ai is put back", lambda: l.session() == "S-active", 60)

    def last(page):
        return next((who for url, who in reversed(l.web.seen) if "https://" + url == page), None)

    l.wait("their pages are on their account", lambda: all(last(p) == "active" for p in PAGES), 30)
    journal(l, "web.account")
    l.wait("no page of ours is left", lambda: l.pages() == PAGES, 10, l.pages)
    check(not l.calls("notify-send") and not l.events("renew.failed"), "without a complaint")


def scenario_other(l):
    """Another account is signed in to by mistake; claude.ai does not go back to Claude Code's page."""
    l.settings(["active", "a1", "a2"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"), days=15)
    l.prepare("active")
    l.open_browser()
    l.web.comes_back = False
    l.web.person = lambda email: "a2" if not l.web.signed else email.split("@")[0]
    l.start()
    connected(l)
    p = renew(l, "a1")
    said(p)
    journal(l)
    check(p.returncode == 0 and l.web.signed == ["a2", "a1"], "asked once more for the right one")
    renewed(l, ["a1", "a2"])
    check(l.token(l.slot("a1"))["accountUuid"] == "u-a1", "each has its own sign-in")
    l.back("S-active")
    l.left_alone()


def scenario_refused(l):
    """Anthropic refuses the active account's new sign-in: Claude Code keeps the one it has."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=0.5)
    l.account("a1", l.slot("a1"), days=20)
    l.prepare("active")
    l.open_browser()
    before = l.token(l.dir + "/main")
    l.start()
    connected(l)
    l.web.refused.add("active")
    p = renew(l, "active")
    out = said(p)
    check(p.returncode == 1 and "was not signed in" in out, "the command says so")
    check(l.token(l.dir + "/main") == before, "Claude Code keeps the sign-in it had")
    check(not os.path.exists(l.slot(".signin-active")), "the refused one is not kept")
    check(len(l.web.signed) == 1, "the person signed in once: the second try asked them nothing")


def scenario_real_press(l):
    """A page that takes no scripted press: the system's accessibility presses it once they left."""
    l.web.real_press = True
    l.idle(30)
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"), days=10)
    l.launcher("env", "ACCESSIBILITY_ENABLED=1", CHROME, "--force-renderer-accessibility")
    l.prepare("active")
    l.open_browser(access="1")
    l.start()
    connected(l)
    time.sleep(35)  # the service looks at Chrome's accessibility every 30 s
    l.cdp("Target.createTarget", url="https://claude.ai/login?email=a1@example.com")
    l.wait("the renewal", lambda: l.events("login.adopted"), 240)
    journal(l)
    check(l.events("renew.done")[0]["data"]["way"] == "access", "pressed through the accessibility")
    renewed(l, ["a1"])


def scenario_skip(l):
    """They cannot sign the first account in: « Skip this account » on the page, and the next one follows."""
    l.settings(["active", "a1", "a2"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"), days=5)
    l.web.person = lambda email: "a2" if email.startswith("a2") else None
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    p = renew(l)
    l.wait("claude.ai's sign-in page", lambda: ("claude.ai/login", "a1") in l.web.seen, 60)
    click(l, "https://claude.ai/login", "Skip this account")
    out = said(p)
    journal(l)
    check("Signed in again: a2@example.com." in out and "Skipped: a1@example.com." in out, "the command says so")
    renewed(l, ["a2"])
    l.back("S-active")
    l.left_alone()


def scenario_mail(l):
    """The sign-in page waits for a mail: they open its link in a window of their own, for each account."""
    l.settings(["active", "a1", "a2"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"))
    l.web.person = lambda email: None
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    p = renew(l)
    links = []
    for n in ("a1", "a2"):
        l.wait(f"the window asks for {n}", lambda: ("claude.ai/login", n) in l.web.seen, 90)
        time.sleep(3)
        links.append(l.tab(f"/session?as={n}&from=/new"))
    said(p)
    journal(l, "web.signed_in")
    renewed(l, ["a1", "a2"])
    l.back("S-active")
    for t in links:
        l.cdp("Target.closeTarget", targetId=t)
    l.left_alone()


def scenario_too_soon(l):
    """They sign in to claude.ai in the window and close it at once; the next day they are on another account."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.web.comes_back = False  # the page stays on claude.ai a moment after the sign-in
    l.prepare("active")
    l.start()
    answers(l)
    p = renew(l, "a1")
    l.wait("they signed in", lambda: l.web.signed, 120)
    l.wait("the Connector saw it", lambda: l.events("web.signed_in"), 20)
    close_window()
    check("Not done: a1@example.com." in said(p), "the command says what is left")
    l.wait("the browser ends by itself", lambda: not l.chromes(), 40)
    l.open_browser(forget=False)
    l.back("S-active")
    time.sleep(15)
    check(not [e for e in l.events("renew.start") if not e["data"]["sitting"]], "claude.ai is not taken from under their hands")
    l.idle(30)  # they leave
    l.wait("a1 is renewed", lambda: l.events("login.adopted"), 120)
    journal(l, "web.signed_in", "web.account")
    renewed(l, ["a1"])
    l.back("S-active")


def scenario_rapid(l):
    """They sign in to three accounts one after the other in a tab of their own: claude.ai stays on the last one."""
    names = ["a1", "a2", "a3"]
    l.settings(["active", *names])
    l.account("active", l.dir + "/main", days=20)
    for n in names:
        l.account(n, l.slot(n), days=5)
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    for n in names:
        l.tab(f"/login?email={n}@example.com")
        l.wait(f"they signed in with {n}", lambda: n in l.web.signed, 30)
        time.sleep(4)
    l.wait("a3 is renewed", lambda: [e for e in l.events("login.adopted") if e["data"]["account"] == "a3"], 120)
    time.sleep(10)
    journal(l, "web.signed_in", "web.account")
    check(l.session().startswith("F-a3"), "claude.ai is where they put it last")


def scenario_unlisted_twice(l):
    """The same, the browser ending with the window they close in the middle; they ask again, and sign in: their own account, saved nowhere, is there afterwards."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.web.person = lambda email: None
    l.prepare("zed")
    l.start()
    answers(l)
    p = renew(l, "a1")
    l.wait("claude.ai's sign-in page", lambda: ("claude.ai/login", "a1") in l.web.seen, 120)
    time.sleep(3)
    close_window()
    said(p, 60)
    l.wait("the browser ends by itself", lambda: not l.chromes(), 40)
    l.web.person = lambda email: email.split("@")[0]
    said(renew(l, "a1"))
    renewed(l, ["a1"])
    l.wait("the browser ends by itself", lambda: not l.chromes(), 60)
    l.stop()
    key, pages = l.browser_after()
    check(key == "S-zed" and pages == PAGES, f"claude.ai is on it ({key} {pages})")


def scenario_switched(l):
    """During the sitting they put claude.ai on another account, from Claude Bascule's window."""
    l.settings(["active", "a1", "a2"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"), days=25)
    wait = []
    l.web.person = lambda email: email.split("@")[0] if wait else None
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    p = renew(l, "a1")
    l.wait("claude.ai's sign-in page", lambda: ("claude.ai/login", "a1") in l.web.seen, 60)
    with socket.socket(socket.AF_UNIX) as c:
        c.connect(l.dir + "/state/bascule.sock")
        c.sendall(b'{"id": 1, "method": "web.switch", "params": {"to": "a2"}}\n')
        check(json.loads(c.makefile().readline())["ok"], "asked for")
    wait.append(1)
    said(p)
    renewed(l, ["a1"])
    l.back("S-a2")
    l.wait("their pages are on it", lambda: ("claude.ai/one", "a2") in l.web.seen and ("claude.ai/two", "a2") in l.web.seen, 30)


def scenario_unlisted(l):
    """claude.ai is on an account outside the list, the browser closed: they close the window without signing in."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.web.person = lambda email: None
    l.prepare("zed")
    l.start()
    answers(l)
    p = renew(l, "a1")
    l.wait("claude.ai's sign-in page", lambda: ("claude.ai/login", "a1") in l.web.seen, 120)
    time.sleep(3)
    close_window()
    said(p, 60)
    l.wait("the browser ends by itself", lambda: not l.chromes(), 40)
    l.open_browser(forget=False)
    l.back("S-zed")
    check(True, "claude.ai is on their own account again")


def scenario_two_browsers(l):
    """Two browsers have the Connector: one of them does it, the other one is left alone."""
    l.settings(["active", "a1", "a2"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.account("a2", l.slot("a2"))
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    session, pages, close = l.another_browser("active")
    time.sleep(10)
    out = said(renew(l))
    journal(l, "web.account", "web.session_expired")
    check("Signed in again: a1@example.com, a2@example.com." in out, "both accounts are signed in again")
    renewed(l, ["a1", "a2"])
    l.back("S-active")
    l.left_alone()
    check(session() == "T-active" and pages() == ["https://claude.ai/three"], "the other browser is as it was")
    close()


def scenario_profile(l):
    """The browser is open in another profile, which has no Connector: one click, and nothing of theirs moves."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.prepare("active")
    p, call = l.pipe("--profile-directory=Profile 1", "https://claude.ai/three")
    l.wait("it is open", lambda: l.open_pages(call) == ["https://claude.ai/three"], 60)
    l.start()
    answers(l)
    said(renew(l, "a1"))
    renewed(l, ["a1"])
    l.wait("our window is gone", lambda: l.open_pages(call) == ["https://claude.ai/three"], 30, lambda: l.open_pages(call))
    l.quit(p, call)
    l.stop()
    key, pages = l.browser_after()
    check(key == "S-active" and pages == PAGES, f"the Connector's profile is as they left it ({key} {pages})")


def scenario_frozen(l):
    """The same, and it does not answer for half a minute when they click (a computer out of memory): it keeps its windows, and the sign-in goes on once it does."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.prepare("active")
    p, call = l.pipe("--profile-directory=Profile 1", "https://claude.ai/three")
    l.wait("it is open", lambda: l.open_pages(call) == ["https://claude.ai/three"], 60)
    l.start()
    answers(l)
    # By its own number: for a moment after it wakes, Chrome gives its page an empty address.
    page = lambda: {t["targetId"] for t in call("Target.getTargets")["targetInfos"] if t["type"] == "page"}
    chrome, theirs = l.chromes(), page()
    os.kill(chrome[0], signal.SIGSTOP)
    try:
        first = renew(l, "a1")
        time.sleep(35)
        with open(f"/proc/{chrome[0]}/stat") as f:
            how = f.read().rsplit(")", 1)[1].split()[0]
    finally:
        os.kill(chrome[0], signal.SIGCONT)
    check(how == "T" and l.chromes() == chrome, f"it is the same one ({how}, {l.chromes()})")
    check(len(theirs) == 1 and theirs <= page() and first.poll() is None, "its window is there, and the sign-in goes on")
    said(first)
    journal(l)
    renewed(l, ["a1"])
    l.wait("our window is gone", lambda: l.open_pages(call) == ["https://claude.ai/three"], 30, lambda: l.open_pages(call))
    check(page() == theirs, "theirs is the same one")
    l.quit(p, call)


def scenario_offline(l):
    """Nobody is there and claude.ai does not answer: nothing of theirs is touched, and it is tried again."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"), days=2)
    l.idle(180)
    l.prepare("active")
    l.open_browser()
    l.web.offline = True
    l.start()
    l.wait("a try", lambda: l.events("renew.failed"), 120)
    time.sleep(15)
    journal(l)
    check("no network" in l.events("renew.failed")[0]["data"]["error"], "it says why")
    check(l.session() == "S-active", "claude.ai is where it was")
    l.left_alone()


def scenario_unsaved(l):
    """claude.ai's session cannot be saved (a full disk): claude.ai stays on it, and the command says why."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    # Nothing can take the place of a folder.
    saved = l.slot("active") + "/web-session.json"
    os.remove(saved)
    os.makedirs(saved + "/x")
    p = renew(l)
    out = said(p)
    journal(l)
    check(p.returncode == 1 and "could not be saved" in out, "the command says why")
    l.back("S-active")
    l.left_alone()


def scenario_unsaved_after(l):
    """They sign in in the window, and that session cannot be saved: claude.ai stays on it until it can be, then goes back."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"), session=False)
    l.prepare("active")
    l.open_browser()
    l.start()
    connected(l)
    saved = l.slot("a1") + "/web-session.json"
    os.makedirs(saved + "/x")
    out = said(renew(l))
    check("signed in again" in out.lower(), "Claude Code is signed in all the same")
    time.sleep(20)
    check(l.session() == "F-a1-1", f"claude.ai stays on it ({l.session()})")
    shutil.rmtree(saved)
    l.wait("claude.ai is on S-active", lambda: l.session() == "S-active", 200, l.session)
    journal(l)
    with open(saved) as f:
        check("F-a1-1" in f.read(), "it is saved")
    l.left_alone()


def scenario_click(l):
    """They are asked; an update starts the service again; then they click « Sign in »."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"), days=2)
    l.prepare("active")
    l.open_browser()
    l.start()
    l.wait("they are asked", lambda: l.calls("notify-send"), 260)
    asked = l.calls("notify-send")
    check(len(asked) == 1 and "1 account to sign in again on this computer before" in asked[0] and "a1@example.com" in asked[0], "one notification")
    l.stop()
    l.start()
    answers(l)
    l.write(l.dir + "/click", "")
    l.wait("a1 is signed in again", lambda: l.events("login.adopted"), 90)
    journal(l)
    check(l.events("sitting.start")[0]["data"]["by"] == "notification", "the click opened the window")
    renewed(l, ["a1"])


def scenario_no_connector(l):
    """No browser has the Connector: « Sign in » in the notification opens Claude Bascule's window, which has the other way."""
    l.settings(["active", "a1"])
    l.account("active", l.dir + "/main", days=20)
    l.account("a1", l.slot("a1"))
    l.write(l.bin + "/bascule-app", '#!/bin/sh\necho "window opened" >> "$LAB/calls"\n', 0o755)
    l.start()
    answers(l)
    # The program that puts the question, as the service starts it. The window only opens for the user's
    # usual folders, so the state is found where they would be.
    os.makedirs(l.dir + "/xdg")
    os.symlink(l.dir + "/state", l.dir + "/xdg/bascule")
    env = {**l.env, "XDG_STATE_HOME": l.dir + "/xdg"}
    del env["BASCULE_STATE"]
    asked = l.dir + "/state/question-1.json"
    l.write(asked, json.dumps({"title": "1 account to sign in again", "body": "a1", "button": "Sign in"}))
    l.write(l.dir + "/click", "")
    subprocess.run([l.program], env={**env, "BASCULE_QUESTION": asked}, timeout=60, check=True)
    l.wait("the window opens", lambda: l.calls("window opened"), 20)
    journal(l)
    check(l.events("sitting.refused")[0]["data"]["why"] == "missing" and not l.events("sitting.start"), "no browser can do it")


SCENARIOS = {f.__name__[len("scenario_"):].replace("_", "-"): f for f in (
    scenario_sitting, scenario_fresh, scenario_again, scenario_closed, scenario_quit, scenario_other, scenario_refused, scenario_skip, scenario_mail,
    scenario_too_soon, scenario_rapid, scenario_switched, scenario_unlisted, scenario_unlisted_twice, scenario_two_browsers, scenario_profile, scenario_frozen, scenario_offline, scenario_unsaved, scenario_unsaved_after,
    scenario_no_connector, scenario_click, scenario_real_press)}


def together(names, jobs, apart=None, wayland=()):
    """Several at once, each in a program and on a display of its own. The one that uses the accessibility
    bus, which they share, comes last and alone; where all of them do, each has a whole session (`apart`: the
    option of cic-e2e-linux.sh that gives one). `wayland`: those that need GNOME's compositor."""
    # Each its own number: xvfb-run's own choice of a free one is not made for several at once. At random: in sandboxes
    # of their own, two runs may have the same process number.
    first = 200 + int.from_bytes(os.urandom(2), "big") % 5000 * 10

    def run(name):
        display = str(first + names.index(name))
        c = ["xvfb-run", "-n", display, "-s", "-screen 0 1280x900x24", sys.executable, "-I", os.path.abspath(__file__), sys.argv[1], name]
        if apart:
            c = [ROOT + "/tools/cic-e2e-linux.sh", apart, name]
        env = {**os.environ, "RENEW_E2E_JOBS": "1", "BASCULE_E2E_DISPLAY": display, "BASCULE_BIN": sys.argv[1]}
        if name in wayland:
            if not shutil.which("mutter"):
                print(f"== {name}: not played, there is no mutter here", flush=True)
                return 0
            env["BASCULE_E2E_DESKTOP"] = "wayland"
        r = subprocess.run(c, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        print(r.stdout, end="", flush=True)
        return r.returncode

    alone = [n for n in names if n == "real-press"]
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        bad = sum(map(bool, pool.map(run, [n for n in names if n not in alone])))
    return bad + sum(bool(run(n)) for n in alone)


def main(scenarios=SCENARIOS, lab=Lab, apart=None, wayland=()):
    if len(sys.argv) < 2 or not CHROME:
        sys.exit("usage: renew-e2e.py <bascule program> [scenario...] (and Chrome installed)")
    rt = os.environ.get("XDG_RUNTIME_DIR", "")
    if not rt or rt.startswith("/run/user/") or not (WAYLAND or os.environ.get("DISPLAY")) or "/run/user/" in os.environ.get("DBUS_SESSION_BUS_ADDRESS", "/run/user/"):
        sys.exit("run it through tools/cic-e2e-linux.sh: it needs a session of its own")
    os.umask(0o077)
    names, jobs = sys.argv[2:] or list(scenarios), int(os.environ.get("RENEW_E2E_JOBS", "1"))
    if jobs > 1 and len(names) > 1:
        sys.exit(1 if together(names, jobs, apart, wayland) else 0)
    bad = 0
    for name in names:
        if name in wayland and not WAYLAND:
            bad += together([name], 1, apart, wayland)
            continue
        t0 = time.time()
        print(f"== {name}: {scenarios[name].__doc__.splitlines()[0]}", flush=True)
        # A step that hangs says where, and ends the run.
        faulthandler.dump_traceback_later(int(os.environ.get("RENEW_E2E_SECS", "900")), exit=True)
        l = lab(sys.argv[1])
        try:
            scenarios[name](l)
        except Exception as e:
            bad += 1
            print(f"   FAILED: {type(e).__name__}: {e}")
            for ev in l.events()[-60:]:
                print("     ", ev["at"][11:23], ev["kind"], json.dumps(ev["data"])[:400])
            if os.path.exists(l.dir + "/state/renewals.json"):
                print("      kept:", open(l.dir + "/state/renewals.json").read().strip())
            print("      last pages:", l.web.seen[-20:])
            print("      calls:", [c.strip()[:160] for c in l.calls("")][-12:])
            for t in open(l.dir + "/service.log").read().splitlines()[-lab.TRACE:] if lab.TRACE and l.service else []:
                print("      ", t[:330])
        finally:
            l.close()
        print("   (%.0f s)" % (time.time() - t0), flush=True)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
