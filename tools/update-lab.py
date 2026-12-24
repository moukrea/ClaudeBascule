#!/usr/bin/env python3
"""A machine that lives through its updates, for real: Linux (systemd), macOS (launchd), Windows.

On a throwaway CI runner only: it installs Claude Bascule in the runner's own home and session, and
has it take a local server for GitHub (a certificate authority of its own, the hosts file), so that
versions already published update exactly as they do on people's machines.

  tools/update-lab.py --bin target/debug --version 90.0.0
      a build of this tree whose version is 90.0.0 (Cargo.toml); the later versions are made from it
      by changing its bytes
  tools/update-lab.py --new DIR --next DIR
      two versions packaged by the release workflow: the one to publish, and a later one
  --only NAME[,NAME]   some of the scenarios; --list names them

The scenarios, in order: `scratch` (the README's command on a computer without it, on a bad network),
`bad-first` (the published version meets a release that does not work, then one that works for a while:
it comes back, finds what it had, and is not left again for those), `published` (then the good one),
`later` (a version that keeps ending once its installer has left), `bad` (`bad-first` from the new
version), `next` (an update by the new version itself), `many` (updates in a row), `cut` (the installer
and the computer stopped at any moment), `by-name` (the service was started by hand), `window` (one that
was open is opened again), `proxy` (GitHub is reached through one), on Linux `busy` (systemd does not
answer for a while), `refresh` (Claude Code renews a token meanwhile), `plain` (no systemd) and
`elsewhere` (systems the programs do not run on), `button` ("Update" in the published version's window),
`by-hand` (going back holds), `leaves` (the README's « Uninstall », then an install that finds the
accounts again; on Windows, for a user whose folder has an accent).
"""
import argparse
import contextlib
import datetime
import hashlib
import http.server
import json
import os
import pathlib
import random
import re
import shutil
import signal
import socket
import socketserver
import ssl
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
REPO = "moukrea/ClaudeBascule"
WIN, MAC = os.name == "nt", sys.platform == "darwin"
KIND = "windows" if WIN else "macos" if MAC else "linux"
ARCHIVE = {"windows": "claude-bascule-windows-x86_64.zip", "macos": "claude-bascule-macos-universal.tar.gz",
           "linux": "claude-bascule-linux-x86_64.tar.gz"}[KIND]
INSTALLER = "install.ps1" if WIN else "install.sh"
HOSTS = ["github.com", "api.github.com", "api.anthropic.com"]
PROXY = 8118
HOME = pathlib.Path.home()
EXE = ".exe" if WIN else ""
SUDO = [] if WIN or os.geteuid() == 0 else ["sudo", "-n"]


class Failed(Exception):
    pass


def say(*what):
    print(time.strftime("%H:%M:%S"), *what, flush=True)


def run(args, ok=True, **kw):
    kw.setdefault("timeout", 300)
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True, encoding="utf-8", errors="replace", **kw)
    if ok and r.returncode != 0:
        raise Failed(f"{args[0]} ended with {r.returncode}: {r.stdout[-600:]} {r.stderr[-1200:]}")
    return r


def registry(key, value=""):
    """A value of the user's part of the registry (its default one), or nothing. `reg query` would print an
    accent in the console's code page."""
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as k:
            return winreg.QueryValueEx(k, value)[0]
    except OSError:
        return ""


def write_path(text):
    """The user's PATH, as it is written: with the names of variables in it."""
    import winreg
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_SET_VALUE) as k:
        winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, text)


RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
HOST_ID = "io.github.moukrea.claudebascule"


# ---- GitHub, on this computer ---------------------------------------------------------------------

def serve(web, port=443):
    """The releases described in <web>/site.json (read at each request), over TLS."""
    class GitHub(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def answer(self, status, body=b"", head=(), fault=None):
            with open(web / "requests.log", "a") as f:
                f.write(f"{status} {self.headers.get('Host')} {self.path}{f' ({fault})' if fault else ''}\n")
            self.send_response(status)
            for k, v in head:
                self.send_header(k, v)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body[:200_000] if fault else body)
            if fault:
                self.wfile.flush()
                if fault == "silent":
                    time.sleep(200)
                self.close_connection = True
                self.connection.shutdown(socket.SHUT_RDWR)

        def do_GET(self):
            site = json.loads((web / "site.json").read_text())
            live = [r for r in site["releases"] if not r["prerelease"]]
            live.sort(key=lambda r: [int(n) for n in r["version"].split(".")], reverse=True)
            # Through a proxy, the service names the server again (RFC 9112, 3.2.2: a server accepts it).
            path = re.sub(r"^https?://[^/]*", "", self.path).split("?")[0]
            if path == f"/repos/{REPO}/releases":
                return self.answer(200, json.dumps([{
                    "tag_name": "v" + r["version"], "body": "", "draft": False, "prerelease": r["prerelease"],
                    "published_at": r["published_at"], "html_url": f"https://github.com/{REPO}/releases/tag/v{r['version']}",
                    "assets": [{"name": n} for n in os.listdir(r["dir"])]} for r in site["releases"]]).encode())
            m = re.fullmatch(rf"/{REPO}/releases/(?:download/v([0-9.]+)|latest/download)/([\w.-]+)", path)
            if m:
                r = next((r for r in (site["releases"] if m[1] else live) if m[1] in (None, r["version"])), None)
                file = r and pathlib.Path(r["dir"]) / m[2]
                if file and file.is_file():
                    # A bad network: that file's first answers stop half-way, or are another file's.
                    left = web / f"faults-{m[2]}"
                    faults = left.read_text().split() if left.exists() else []
                    if faults:
                        left.write_text(" ".join(faults[1:]))
                    fault = next(iter(faults), None)
                    if fault == "another":
                        return self.answer(200, (web / "another").read_bytes())
                    return self.answer(200, file.read_bytes(), fault=fault)
            if path == f"/{REPO}/releases/latest" and live:
                return self.answer(302, head=[("Location", f"https://github.com/{REPO}/releases/tag/v{live[0]['version']}")])
            self.answer(200 if "/releases/tag/" in path else 404)

        do_HEAD = do_GET

    class Proxy(socketserver.StreamRequestHandler):
        """A company's: `CONNECT <host>:<port>`, then what each side says to the other."""

        def handle(self):
            first = self.rfile.readline().decode().split()
            while self.rfile.readline().strip():
                pass
            with open(web / "proxy.log", "a") as f:
                f.write(" ".join(first[:2]) + "\n")
            host, _, to = first[1].partition(":")
            with socket.create_connection((host, int(to))) as there:
                self.wfile.write(b"HTTP/1.1 200 OK\r\n\r\n")

                def pass_on(a, b):
                    try:
                        while data := a.recv(65536):
                            b.sendall(data)
                        b.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass

                t = threading.Thread(target=pass_on, args=(there, self.connection))
                t.start()
                pass_on(self.connection, there)
                t.join()

    socketserver.ThreadingTCPServer.allow_reuse_address = socketserver.ThreadingTCPServer.daemon_threads = True
    threading.Thread(target=socketserver.ThreadingTCPServer(("127.0.0.1", PROXY), Proxy).serve_forever, daemon=True).start()
    s = http.server.ThreadingHTTPServer(("127.0.0.1", port), GitHub)
    c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    c.load_cert_chain(web / "server.crt", web / "server.key")
    s.socket = c.wrap_socket(s.socket, server_side=True)
    (web / "server.pid").write_text(str(os.getpid()))
    s.serve_forever()


class GitHub:
    """The stand-in, trusted by the whole computer for as long as the lab runs."""

    def __init__(self, tmp):
        self.web = tmp / "web"
        self.web.mkdir()
        self.releases = []
        self.save()
        self.hosts = pathlib.Path(os.environ["SystemRoot"], "System32/drivers/etc/hosts") if WIN else pathlib.Path("/etc/hosts")
        self.hosts_before = self.hosts.read_text()

    def save(self):
        t = self.web / "site.tmp"
        t.write_text(json.dumps({"releases": self.releases}))
        os.replace(t, self.web / "site.json")

    def publish(self, version, folder, prerelease=False):
        """Published yesterday: this machine's part of the hours a release is taken in is over."""
        day = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=1)
        self.releases.append({"version": version, "dir": str(folder), "prerelease": prerelease,
                              "published_at": day.strftime("%Y-%m-%dT%H:%M:%SZ")})
        self.save()

    def take_back(self, version):
        for r in self.releases:
            if r["version"] == version:
                r["prerelease"] = True
        self.save()

    def faults(self, name, *how):
        """The next downloads of that file are `cut`, fall `silent`, or give the file `another`."""
        (self.web / f"faults-{name}").write_text(" ".join(how))

    def requests(self, log="requests.log"):
        f = self.web / log
        return f.read_text() if f.exists() else ""

    def start(self):
        w = self.web
        (w / "ca.cnf").write_text("[req]\ndistinguished_name=dn\nx509_extensions=ca\nprompt=no\n[dn]\nCN=update-lab\n"
                                  "[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n")
        (w / "server.cnf").write_text("[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nCN=github.com\n[san]\n"
                                      "basicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\nsubjectAltName=" + ",".join("DNS:" + h for h in HOSTS) + "\n")
        openssl = shutil.which("openssl") or r"C:\Program Files\Git\usr\bin\openssl.exe"
        run([openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-config", w / "ca.cnf", "-keyout", w / "ca.key", "-out", w / "ca.crt"])
        run([openssl, "req", "-newkey", "rsa:2048", "-nodes", "-config", w / "server.cnf", "-keyout", w / "server.key", "-out", w / "server.csr"])
        run([openssl, "x509", "-req", "-in", w / "server.csr", "-CA", w / "ca.crt", "-CAkey", w / "ca.key", "-CAcreateserial", "-days", "2",
             "-extfile", w / "server.cnf", "-extensions", "san", "-out", w / "server.crt"])
        if WIN:
            run(["certutil", "-addstore", "-f", "Root", w / "ca.crt"])
        elif MAC:
            run([*SUDO, "security", "add-trusted-cert", "-d", "-r", "trustRoot", "-k", "/Library/Keychains/System.keychain", w / "ca.crt"])
            run([*SUDO, "sh", "-c", f"cat '{w}/ca.crt' >> /etc/ssl/cert.pem"])
        else:
            run([*SUDO, "cp", w / "ca.crt", "/usr/local/share/ca-certificates/update-lab.crt"])
            run([*SUDO, "update-ca-certificates"])
        out = open(w / "server.log", "w")
        subprocess.Popen([*SUDO, sys.executable, str(pathlib.Path(__file__).resolve()), "serve", str(w)], stdout=out, stderr=out)
        self.write_hosts(self.hosts_before.rstrip("\n") + "\n" + "".join(f"127.0.0.1 {h}\n" for h in HOSTS))
        for _ in range(60):
            r = run([shutil.which("curl"), "-fsS", "-m", "5", *(["--ssl-no-revoke"] if WIN else []), f"https://api.github.com/repos/{REPO}/releases"], ok=False)
            if r.returncode == 0:
                return say("the stand-in for GitHub answers")
            time.sleep(0.5)
        raise Failed(f"the stand-in for GitHub does not answer: {r.stderr} {(w / 'server.log').read_text()}")

    def write_hosts(self, text):
        if WIN:
            self.hosts.write_text(text)
            run(["ipconfig", "/flushdns"], ok=False)
        else:
            subprocess.run([*SUDO, "tee", str(self.hosts)], input=text, text=True, stdout=subprocess.DEVNULL, check=True)
            if MAC:
                run([*SUDO, "dscacheutil", "-flushcache"], ok=False)
                run([*SUDO, "killall", "-HUP", "mDNSResponder"], ok=False)

    def stop(self):
        self.write_hosts(self.hosts_before)
        pid = self.web / "server.pid"
        if pid.exists():
            run(["taskkill", "/F", "/PID", pid.read_text()] if WIN else [*SUDO, "kill", pid.read_text()], ok=False)


# ---- releases -----------------------------------------------------------------------------------------

STAND_IN = r"""
// A program that passes for version VERSION of the one at REAL, except as the service, which FAULT says.
use std::process::{Command, exit};
use std::time::Duration;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let service = args.first().is_some_and(|a| a == "daemon" || a == "--service");
    match args.first().map(String::as_str) {
        Some("--version") => return println!("bascule {}", env!("VERSION")),
        _ if !service => exit(Command::new(env!("REAL")).args(&args).status().map_or(1, |s| s.code().unwrap_or(1))),
        _ => {}
    }
    if env!("FAULT") == "late" {
        let mut c = Command::new(env!("REAL")).args(&args).spawn().unwrap();
        std::thread::sleep(Duration::from_secs(20));
        // On Windows, with what it started.
        let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &c.id().to_string()]).status();
        let _ = c.kill();
        let _ = c.wait();
    }
    exit(101);
}
"""


class Releases:
    """The versions the lab plays with, each a folder as GitHub serves it."""

    def __init__(self, tmp):
        self.dir = tmp / "releases"
        self.tmp = tmp

    def finish(self, version, folder):
        for f in ("install.sh", "install.ps1"):
            if not (folder / f).exists():
                shutil.copy(ROOT / "dist" / f, folder)
        sums = "".join(f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n" for f in sorted(folder.iterdir()) if f.name != "SHA256SUMS")
        (folder / "SHA256SUMS").write_text(sums, newline="\n")
        say(f"release {version}: {', '.join(sorted(f.name for f in folder.iterdir()))}")
        return folder

    def published(self):
        """The last version people have, as GitHub serves it (before the stand-in takes its place)."""
        with urllib.request.urlopen(f"https://github.com/{REPO}/releases/latest", timeout=60) as r:
            version = r.geturl().rsplit("/v", 1)[1]
        folder = self.dir / version
        folder.mkdir(parents=True)
        for f in (ARCHIVE, "install.sh", "install.ps1", "SHA256SUMS"):
            url = f"https://github.com/{REPO}/releases/download/v{version}/{f}"
            with urllib.request.urlopen(url, timeout=300) as r:
                (folder / f).write_bytes(r.read())
        say(f"published: {version}")
        return version, folder

    def pack(self, version, programs):
        """Package a folder of programs as the release does."""
        folder = self.dir / version
        folder.mkdir(parents=True)
        # Nobody but this computer ever sees them: signed with no certificate, where the release has one.
        env = {**os.environ, "MACOS_CERTIFICATE": "", "MACOS_CERTIFICATE_PEM": "/nowhere"}
        if WIN:
            run(["pwsh", "-NoProfile", "-File", ROOT / "dist/package.ps1", programs, folder, version], env=env)
        else:
            run(["bash", ROOT / "dist/package.sh", KIND, programs, folder, version], env=env)
        return self.finish(version, folder)

    def build(self, built, real, version):
        """The build `real` (folder `built`) as another version: its bytes, with the version changed."""
        assert len(real) == len(version)
        to = self.tmp / f"programs-{version}"
        to.mkdir()
        for p in ("bascule", "bascule-app"):
            b = (built / (p + EXE)).read_bytes()
            assert p == "bascule-app" and not WIN or real.encode() in b, f"no version {real} in {p}"
            (to / (p + EXE)).write_bytes(b.replace(real.encode(), version.encode()))
            os.chmod(to / (p + EXE), 0o755)
            if MAC:
                run(["codesign", "--force", "--sign", "-", to / p])
        return to

    def unpack(self, folder):
        to = self.tmp / f"programs-of-{folder.name}"
        if WIN:
            zipfile.ZipFile(folder / ARCHIVE).extractall(to)
            return to
        with tarfile.open(folder / ARCHIVE) as t:
            t.extractall(to)
        return to / "Claude Bascule.app/Contents/MacOS" if MAC else to

    def faulty(self, version, fault, programs):
        """A release whose service does not work: it ends at once (`dies`), or after 20 s (`late`)."""
        to = self.tmp / f"programs-{version}-{fault}"
        shutil.copytree(programs, to)
        (self.tmp / "stand_in.rs").write_text(STAND_IN)
        for p in ("bascule", "bascule-app"):
            real = self.tmp / f"real-{version}-{p}{EXE}"
            shutil.copy(programs / (p + EXE), real)
            if p == "bascule-app" and not WIN:
                continue
            run(["rustc", "-O", "-o", to / (p + EXE), self.tmp / "stand_in.rs"], env={**os.environ, "VERSION": version, "REAL": str(real), "FAULT": fault})
        return self.pack(version, to)


# A Claude Code with no mod in it, asked to take one out.
NO_MOD = """@echo off
if "%1 %2"=="plugin uninstall" (echo {"success": false, "failureCode": "not_installed"}) else if "%1"=="plugin" (echo {"success": false, "failureCode": "not_configured"}) else echo 2.1.352 (Claude Code)
""" if WIN else """#!/bin/sh
case "$1 $2" in
  "plugin uninstall") echo '{"success": false, "failureCode": "not_installed"}' ;;
  plugin*) echo '{"success": false, "failureCode": "not_configured"}' ;;
  *) echo '2.1.352 (Claude Code)' ;;
esac
"""


# ---- the computer -------------------------------------------------------------------------------------

class Machine:
    def __init__(self, tmp):
        self.tmp = tmp
        if WIN:
            local = pathlib.Path(os.environ["LOCALAPPDATA"])
            self.dir = local / "Programs/ClaudeBascule"
            self.state, self.config = local / "ClaudeBascule", pathlib.Path(os.environ["APPDATA"], "ClaudeBascule")
            self.ext = self.dir / "chrome-extension"
        elif MAC:
            self.app = HOME / "Applications/Claude Bascule.app"
            self.dir = self.app / "Contents/MacOS"
            self.state = self.config = HOME / "Library/Application Support/ClaudeBascule"
            self.ext = self.state / "chrome-extension"
            self.plist = HOME / "Library/LaunchAgents/io.github.moukrea.claudebascule.plist"
            self.domain = f"gui/{os.getuid()}"
            self.unit = f"{self.domain}/io.github.moukrea.claudebascule"
        else:
            run([*SUDO, "loginctl", "enable-linger", os.environ.get("USER", "runner")])
            os.environ["XDG_RUNTIME_DIR"] = f"/run/user/{os.getuid()}"
            os.environ["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path=/run/user/{os.getuid()}/bus"
            for _ in range(40):
                if run(["systemctl", "--user", "show-environment"], ok=False).returncode == 0:
                    break
                time.sleep(0.5)
            self.dir = HOME / ".local/bin"
            self.state, self.config = HOME / ".local/state/bascule", HOME / ".config/bascule"
            self.ext = HOME / ".local/share/claude-bascule/chrome-extension"
        self.program = self.dir / ("bascule" + EXE)
        # Where the user's npm puts programs: a folder only their own shell has on its PATH.
        self.tools = HOME / "lab-tools"
        self.browser = HOME / ("Library/Application Support/Google/Chrome" if MAC else ".config/google-chrome")
        self.host = self.dir / "native-host.json" if WIN else self.browser / "NativeMessagingHosts/io.github.moukrea.claudebascule.json"
        self.menu = None if MAC else HOME / ".local/share/applications/claude-bascule.desktop"
        if WIN:
            self.menu = pathlib.Path(os.environ["APPDATA"], "Microsoft/Windows/Start Menu/Programs/Claude Bascule.lnk")

    # What it has ---------------------------------------------------------------------------------

    def sign_in(self):
        """A made-up account and a setting the updates must keep. No request leaves with it."""
        self.tools.mkdir(exist_ok=True)
        claude = self.tools / ("claude.cmd" if WIN else "claude")
        claude.write_text("@echo 2.1.352 (Claude Code)\r\n" if WIN else "#!/bin/sh\necho '2.1.352 (Claude Code)'\n")
        claude.chmod(0o755)
        if not WIN:
            self.browser.mkdir(parents=True, exist_ok=True)
        now = int(time.time() * 1000)
        (HOME / ".claude").mkdir(exist_ok=True)
        (HOME / ".claude/.credentials.json").write_text(json.dumps({"claudeAiOauth": {
            "accessToken": "made-up", "refreshToken": "made-up-r", "expiresAt": now + 8 * 3600_000, "refreshTokenExpiresAt": now + 20 * 86400_000}}))
        (HOME / ".claude.json").write_text(json.dumps({"oauthAccount": {"emailAddress": "perso@example.com", "accountUuid": "u", "organizationUuid": "o"}}))
        self.config.mkdir(parents=True, exist_ok=True)
        (self.config / "config.toml").write_text("auto_switch = false\nlanguage = \"fr\"\n")

    def version(self):
        r = run([self.program, "--version"], ok=False) if self.program.exists() else None
        return r.stdout.strip().removeprefix("bascule ") if r else None

    def ask(self):
        try:
            return self.call("state", within=20)
        except (OSError, ValueError, KeyError, Failed):
            return None

    def answers(self):
        return (self.ask() or {}).get("version")

    def call(self, method, params=None, within=90):
        """The service's endpoint, as the window uses it."""
        q = {"id": 1, "method": method, "params": params or {}}
        if WIN:
            at = json.loads((self.state / "control.json").read_text())
            s = socket.create_connection(("127.0.0.1", at["port"]), 5)
            q["key"] = at["key"]
        else:
            s = socket.socket(socket.AF_UNIX)
            s.connect(str(self.state / "bascule.sock"))
        with s:
            s.settimeout(within)
            s.sendall((json.dumps(q) + "\n").encode())
            answer = json.loads(s.makefile().readline())
        if not answer["ok"]:
            raise Failed(f"{method}: {answer['error']}")
        return answer["result"]

    def journal(self, kind=None):
        f = self.state / "events.jsonl"
        lines = f.read_text(encoding="utf-8").splitlines() if f.exists() else []
        out = []
        for x in lines:
            try:
                e = json.loads(x)
            except ValueError:
                continue
            if kind in (None, e["kind"]):
                out.append(e)
        return out

    def text(self, name):
        f = self.state / name
        return f.read_text(encoding="utf-8", errors="replace").strip() if f.exists() else ""

    def extension(self):
        f = self.ext / "manifest.json"
        return json.loads(f.read_text(encoding="utf-8"))["version"] if f.exists() else None

    def services(self):
        """The processes that are the service."""
        if WIN:
            r = run(["powershell", "-NoProfile", "-Command",
                     "Get-CimInstance Win32_Process -Filter \"Name='bascule-app.exe'\" | Where-Object { $_.CommandLine -match '--service' } | ForEach-Object { $_.ProcessId }"], ok=False)
            return r.stdout.split()
        r = run(["ps", "-axo", "pid=", "-o", "ppid=", "-o", "args="], ok=False)
        rows = [x.split(None, 2) for x in r.stdout.splitlines()]
        them = {x[0]: x[1] for x in rows if x[2:] and x[2].startswith((f"{self.program} daemon", "bascule daemon"))}
        # What it is starting has its own command line for an instant.
        return [pid for pid, parent in them.items() if parent not in them]

    def managed(self):
        """The system has the service: it starts with the next session."""
        if WIN:
            return registry(RUN, "ClaudeBascule") == f'"{self.dir / "bascule-app.exe"}" --service' and (self.dir / "bascule-app.exe").is_file()
        if MAC:
            return "state = running" in run(["launchctl", "print", self.unit], ok=False).stdout
        return run(["systemctl", "--user", "is-active", "claude-bascule"], ok=False).stdout.strip() == "active" \
            and run(["systemctl", "--user", "is-enabled", "claude-bascule"], ok=False).stdout.strip() == "enabled"

    def check(self, version, what):
        """The whole machine is on that version, its service runs, its account and its settings are there."""
        self.wait(f"{what}: the service answers as {version}", 60, lambda: self.answers() == version)
        s = self.ask()
        bad = [f"{k}: {got!r}, expected {want!r}" for k, got, want in [
            ("bascule --version", self.version(), version), ("the extension's folder", self.extension(), version),
            ("the account in use", s["active"], "perso"), ("a setting", s["settings"]["auto_switch"], False),
            ("kept by the system", self.managed(), True), ("services", len(self.services()) >= 1, True),
            ("services of other versions", len(self.services()) <= (2 if WIN else 1), True),
            # Versions up to 0.18.1 do not know it, and what it says would soon be wrong.
            ("a later version's note of who is signed in", (self.state / "switch.json").exists() and [int(n) for n in version.split(".")] <= [0, 18, 1], False)] if got != want]
        bad += self.around()
        left = [p for p in ([self.dir / ".bascule.new", self.dir / ".bascule-app.new"] if KIND == "linux" else [])
                + [self.state / "update-lock"] if p.exists()] if not self.installing() else []
        if bad or left:
            raise Failed(f"{what}: {'; '.join(bad)} {'left behind: ' + str(left) if left else ''}")
        say(f"ok: {what}: {version}, whole, with its account and its settings")

    def around(self):
        """What is wrong with what goes with the programs: the browser's host, the menu, where Claude Code is."""
        bad = []
        try:
            if pathlib.Path(json.loads(self.host.read_text(encoding="utf-8"))["path"]) != self.program:
                bad.append(f"the browser starts something else: {self.host.read_text(encoding='utf-8')}")
        except (OSError, ValueError, KeyError) as e:
            bad.append(f"the browser does not find it: {e}")
        if WIN:
            if registry(rf"Software\Google\Chrome\NativeMessagingHosts\{HOST_ID}") != str(self.host):
                bad.append("the browser is not told of it")
        elif str(self.tools) not in (self.plist if MAC else HOME / ".config/systemd/user/claude-bascule.service").read_text():
            bad.append("the service no longer finds Claude Code")
        if self.menu and not self.menu.exists():
            bad.append("it is not in the menu")
        return bad

    def installing(self):
        return (self.state / "update-lock").exists()

    def wait(self, what, seconds, cond):
        end = time.time() + seconds
        while time.time() < end:
            if cond():
                return
            time.sleep(0.5)
        raise Failed(f"not within {seconds} s: {what}")

    def settled(self):
        self.wait("no installer at work", 400, lambda: not self.installing())

    # What happens to it --------------------------------------------------------------------------------

    def command(self, folder=None, env=None):
        """The installer's command and environment: the README's, or a script's (as the service runs it)."""
        e = {k: v for k, v in os.environ.items() if not k.startswith("CLAUDE_BASCULE_")}
        e["CLAUDE_BASCULE_NO_LAUNCH"] = "1"
        e.update(env or {})
        if folder is None:
            url = f"https://github.com/{REPO}/releases/latest/download/{INSTALLER}"
            return (["powershell", "-NoProfile", "-Command", f"irm {url} | iex"] if WIN
                    else ["sh", "-c", f"curl -fsSL {url} | sh"]), e
        e.setdefault("CLAUDE_BASCULE_ARCHIVE", str(folder / ARCHIVE))
        if not e["CLAUDE_BASCULE_ARCHIVE"]:
            del e["CLAUDE_BASCULE_ARCHIVE"]
        script = folder / INSTALLER
        return (["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script)] if WIN else ["sh", str(script)]), e

    def install(self, folder=None, env=None):
        """By hand, from a shell that has Claude Code on its PATH (what scripts and the service start has not)."""
        args, e = self.command(folder, env)
        e["PATH"] = f"{self.tools}{os.pathsep}{e['PATH']}"
        r = run(args, ok=False, env=e, timeout=600)
        self.said = r.stdout + r.stderr
        print("    " + "\n    ".join(self.said.strip().splitlines()[-6:]), flush=True)
        return r.returncode

    def start_install(self, folder, env=None):
        args, e = self.command(folder, env)
        out = open(self.tmp / "install.txt", "w")
        kw = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WIN else {"start_new_session": True}
        return subprocess.Popen(args, env=e, stdout=out, stderr=out, stdin=subprocess.DEVNULL, **kw)

    def end_install(self, p):
        """The installer stops at once, and what it was running with it; the service it started goes on."""
        if WIN:
            p.kill()  # `taskkill` takes longer to start than what is left of an install
        else:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        p.wait()
        shutil.rmtree(self.state / "update-lock", ignore_errors=True)

    def quick(self, folder, env=None):
        """An install up to the new service's first answer (the minute that follows is watched elsewhere)."""
        p = self.start_install(folder, env)
        said = self.tmp / "install.txt"
        try:
            self.wait("the new service's answer", 200, lambda: "Making sure" in said.read_text(errors="replace") or p.poll() is not None)
        finally:
            self.end_install(p)
        if "Making sure" not in said.read_text(errors="replace"):
            raise Failed(f"the installer stopped: {said.read_text(errors='replace')[-800:]}")

    def logon(self):
        """The computer goes off at once, and comes back: what starts the service then does."""
        if WIN:
            run(["powershell", "-NoProfile", "-Command", "Get-Process bascule-app -ErrorAction SilentlyContinue | Stop-Process -Force"], ok=False)
            line = registry(RUN, "ClaudeBascule")
            if not line:
                raise Failed("nothing starts the service with the session")
            try:
                subprocess.Popen(line, creationflags=0x8 | 0x200, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except OSError as e:
                raise Failed(f"the session starts {line}: {e}")
        elif MAC:
            run(["launchctl", "kill", "KILL", self.unit], ok=False)
            run(["launchctl", "bootout", self.unit], ok=False)
            self.wait("launchd lets the service go", 30, lambda: run(["launchctl", "print", self.unit], ok=False).returncode != 0)
            self.wait("launchd takes the service", 30, lambda: run(["launchctl", "bootstrap", self.domain, self.plist], ok=False).returncode == 0
                      or run(["launchctl", "print", self.unit], ok=False).returncode == 0)
        else:
            run(["systemctl", "--user", "kill", "-s", "KILL", "claude-bascule"], ok=False)
            time.sleep(0.3)
            run(["systemctl", "--user", "reset-failed", "claude-bascule"], ok=False)
            run(["systemctl", "--user", "daemon-reload"])
            run(["systemctl", "--user", "start", "claude-bascule"])

    def ask_to_end(self):
        """As at a logout; the system starts it again."""
        before = self.ask()
        run(["launchctl", "kill", "TERM", self.unit] if MAC else ["systemctl", "--user", "restart", "claude-bascule"])
        # One that has just started answers before it has a state to give.
        self.wait("another service is there", 100, lambda: (self.ask() or {}).get("pid", before["pid"]) != before["pid"])

    def stop_service(self):
        """The system no longer runs the service."""
        if WIN:
            run(["powershell", "-NoProfile", "-Command", "Get-Process bascule-app -ErrorAction SilentlyContinue | Stop-Process -Force"], ok=False)
        elif MAC:
            run(["launchctl", "bootout", self.unit], ok=False)
        else:
            run(["systemctl", "--user", "stop", "claude-bascule"], ok=False)
        self.wait("the service is stopped", 60, lambda: self.answers() is None)

    def window(self):
        """The window's process, as it says itself."""
        try:
            pid = int(self.text("app.pid"))
        except ValueError:
            return None
        if WIN:
            r = run(["tasklist", "/FI", f"PID eq {pid}", "/NH"], ok=False).stdout
            return pid if "bascule-app" in r else None
        return pid if "bascule-app" in run(["ps", "-o", "args=", "-p", pid], ok=False).stdout else None

    def forget_trial(self):
        for p in ("update-trial", "update-bad.txt", "update.json", "update.exit"):
            f = self.state / p
            shutil.rmtree(f, ignore_errors=True) if f.is_dir() else f.unlink(missing_ok=True)

    def uninstall(self):
        """As the README says, and everything it kept."""
        if WIN:
            run(["powershell", "-NoProfile", "-Command", "Get-Process bascule-app, bascule -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1; "
                 r"Remove-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run ClaudeBascule -ErrorAction SilentlyContinue"], ok=False)
            shutil.rmtree(self.dir, ignore_errors=True)
        elif MAC:
            run(["launchctl", "bootout", self.unit], ok=False)
            self.wait("launchd lets the service go", 30, lambda: run(["launchctl", "print", self.unit], ok=False).returncode != 0)
            shutil.rmtree(self.app, ignore_errors=True)
            shutil.rmtree(HOME / "Applications/.claude-bascule", ignore_errors=True)
            self.plist.unlink(missing_ok=True)
        else:
            run(["systemctl", "--user", "disable", "--now", "claude-bascule"], ok=False)
            for p in (self.program, self.dir / "bascule-app", HOME / ".config/systemd/user/claude-bascule.service"):
                p.unlink(missing_ok=True)
            shutil.rmtree(self.ext.parent, ignore_errors=True)
        shutil.rmtree(self.state, ignore_errors=True)
        for p in (self.host, self.menu, self.config / "proxy.env"):
            if p:
                p.unlink(missing_ok=True)
        self.sign_in()

    def left(self):
        """What the computer still has of it, but the accounts and the settings."""
        if WIN:
            hosts = [rf"Software\{b}\NativeMessagingHosts\{HOST_ID}" for b in
                     (r"Google\Chrome", "Chromium", r"BraveSoftware\Brave-Browser", r"Microsoft\Edge", "Vivaldi")]
            there = [k for k in hosts if registry(k)] + [registry(RUN, "ClaudeBascule")]
            there += [f"the PATH's {p}" for p in registry("Environment", "Path").split(";") if p == str(self.dir)]
            files = [self.dir, self.menu]
        elif MAC:
            there = ["launchd's agent"] if run(["launchctl", "print", self.unit], ok=False).returncode == 0 else []
            files = [self.app, HOME / "Applications/.claude-bascule", self.plist, HOME / ".local/bin/bascule", self.host]
        else:
            there = [x for x in ["systemd's unit"] if run(["systemctl", "--user", "is-enabled", "claude-bascule"], ok=False).stdout.strip() == "enabled"]
            files = [self.program, self.dir / "bascule-app", self.ext.parent, HOME / ".config/systemd/user/claude-bascule.service",
                     HOME / ".config/autostart/claude-bascule-service.desktop", self.menu, self.host]
        window = self.window()
        return [x for x in there if x] + [str(f) for f in files if os.path.lexists(f)] + [f"the service, {p}" for p in self.services()] \
            + ([f"the window, {window}"] if window else [])

    def show(self):
        """What a person would look at when it went wrong."""
        print("---- update.log\n" + self.text("update.log")[-1500:])
        print("---- update.exit:", self.text("update.exit"), "| update.json:", self.text("update.json"), "| trial:", self.text("update-trial/trial.json"),
              "| bad:", self.text("update-bad.txt").split())
        print("---- the last install\n" + ((self.tmp / "install.txt").read_text(errors="replace")[-1500:] if (self.tmp / "install.txt").exists() else ""))
        print("---- journal\n" + "\n".join(json.dumps(e)[:300] for e in self.journal()[-15:]))
        print("---- programs:", self.version(), "| extension:", self.extension(), "| services:", self.services())
        if KIND == "linux":
            print(run(["systemctl", "--user", "status", "claude-bascule", "--no-pager", "-n", "15"], ok=False).stdout)
        elif MAC:
            print("\n".join(x for x in run(["launchctl", "print", self.unit], ok=False).stdout.splitlines() if re.search(r"state =|runs|exit|pid", x)))
        sys.stdout.flush()


# ---- the scenarios --------------------------------------------------------------------------------------

class Lab:
    def __init__(self, a, tmp):
        self.m, self.site, self.r = Machine(tmp), GitHub(tmp), Releases(tmp)
        self.old, self.old_dir = self.r.published()
        if a.bin:
            built = pathlib.Path(a.bin).resolve()
            major = a.version.split(".")[0]
            v = lambda n: f"{int(major) + n}.0.0"
            self.new, self.next = a.version, v(1)
            self.new_dir = self.r.pack(self.new, self.r.build(built, a.version, self.new))
            later = self.r.build(built, a.version, self.next)
            self.next_dir = self.r.pack(self.next, later)
            self.bad, self.late = v(2), v(3)
            self.bad_dir = self.r.faulty(self.bad, "dies", self.r.build(built, a.version, self.bad))
            self.late_dir = self.r.faulty(self.late, "late", self.r.build(built, a.version, self.late))
        else:
            self.new, self.new_dir = self.given(a.new)
            self.next, self.next_dir = self.given(a.next)
            major = max(int(x.split(".")[0]) for x in (self.new, self.next))
            self.bad, self.late = f"{major + 1}.0.0", f"{major + 2}.0.0"
            programs = self.r.unpack(self.next_dir)
            self.bad_dir = self.r.faulty(self.bad, "dies", programs)
            # Its service says it is the version it was built as, which the installer does not take either.
            self.late_dir = self.r.faulty(self.late, "late", programs)
        self.site.start()

    def given(self, folder):
        """A folder the release workflow packaged; its version, from its program."""
        folder = pathlib.Path(folder).resolve()
        to = self.r.dir / folder.name
        shutil.copytree(folder, to)
        version = run([self.r.unpack(to) / ("bascule" + EXE), "--version"]).stdout.strip().removeprefix("bascule ")
        return version, self.r.finish(version, to)

    # Shared steps ----------------------------------------------------------------------------------

    def offer(self, version, folder):
        """The release comes out, and the service looks."""
        self.site.publish(version, folder)
        self.m.settled()
        self.m.call("update.check")

    def comes_back(self, version, bad, what):
        """The service that runs meets a release that does not work: the version before is back, for good."""
        m = self.m
        n = len(m.journal("update.went_back"))
        m.wait(f"{what}: the installer gives it up", 420, lambda: len(m.journal("update.went_back")) > n)
        m.settled()
        m.check(version, f"{what}: back")
        e = m.journal("update.went_back")[-1]["data"]
        if (e["to"], e["back_to"]) != (bad, version) or bad not in m.text("update-bad.txt").split():
            raise Failed(f"{what}: {e}, bad: {m.text('update-bad.txt')}")
        # The next day, or after a restart: the same release is still the last one.
        (m.state / "update.json").unlink(missing_ok=True)
        m.logon()
        m.check(version, f"{what}: after a restart")
        n = len(m.journal("update.went_back"))
        m.call("update.check")
        time.sleep(45)
        m.settled()
        m.check(version, f"{what}: it is not tried again")
        if len(m.journal("update.went_back")) != n:
            raise Failed(f"{what}: {bad} was installed again")

    def updates_itself(self, version, what):
        m = self.m
        n = len(m.journal("update.installed"))
        m.wait(f"{what}: the service installs it by itself", 300, lambda: m.answers() == version)
        m.wait(f"{what}: the service says it is installed", 240, lambda: len(m.journal("update.installed")) > n)
        m.settled()
        m.check(version, what)
        e = m.journal("update.installed")[-1]["data"]
        if e["to"] != version or not e["auto"]:
            raise Failed(f"{what}: {e}")

    def start_from(self, version, folder):
        """That version whole on a clean computer (what the scenarios before left does not matter)."""
        m = self.m
        if m.answers() != version or m.extension() != version:
            m.uninstall()
            before, self.site.releases = self.site.releases, []
            self.site.publish(version, folder)
            # As its own automatic updates do. Up to 0.18.1, the service then keeps these options.
            if m.install(folder, {"CLAUDE_BASCULE_VERSION": version, "CLAUDE_BASCULE_ARCHIVE": ""}) != 0 or not m.managed():
                raise Failed(f"{version} did not install")
            self.site.releases = before
            self.site.save()
        m.settled()
        m.forget_trial()
        m.check(version, "to begin with")

    # The scenarios ------------------------------------------------------------------------------------

    def scratch(self):
        m = self.m
        m.uninstall()
        self.site.publish(self.new, self.new_dir)
        # Another version's archive, whole and good to run, in the place of this one's.
        shutil.copy(self.next_dir / ARCHIVE, self.site.web / "another")
        self.site.faults(ARCHIVE, "another")
        if m.install() == 0 or "checksum" not in m.said or m.version() or m.answers():
            raise Failed(f"an archive that is not the published one was used: {m.version()}")
        self.site.faults(ARCHIVE, "cut", "silent")
        # In a shell whose Claude Code keeps its files elsewhere than the one that is signed in.
        if m.install(None, {"CLAUDE_CONFIG_DIR": str(HOME / "lab-claude")}) != 0:
            raise Failed("the README's command did not install it")
        m.settled()
        m.check(self.new, "from scratch, a download cut and a silent one")
        if not all(f"({f})" in self.site.requests() for f in ("cut", "silent")):
            raise Failed("the network was not bad")
        if m.text("update-trial/trial.json"):
            raise Failed("a first install has nothing to go back to")
        self.site.releases = []
        self.site.save()

    def meets_bad_ones(self, version):
        """Two releases that do not work: one whose service does not start, and one whose service works for
        twenty seconds on what this version left, which finds it again afterwards."""
        for bad, folder, how in [(self.bad, self.bad_dir, "does not start"), (self.late, self.late_dir, "ends a little later")]:
            self.site.releases = [r for r in self.site.releases if r["version"] != bad]
            self.offer(bad, folder)
            self.comes_back(version, bad, f"{version} meets a release that {how}")
            u = self.m.ask()["update"]
            if version != self.old and (u.get("installing") or (u.get("failed") or {}).get("back") is False):
                raise Failed(f"the window is told {u}")
            # Taken back, and repaired by the next one.
            self.site.take_back(bad)

    def bad_first(self):
        self.start_from(self.old, self.old_dir)
        self.meets_bad_ones(self.old)

    def published(self):
        if self.m.answers() != self.old:
            self.start_from(self.old, self.old_dir)
        self.offer(self.new, self.new_dir)
        self.updates_itself(self.new, f"{self.old} updates itself")

    def later(self):
        """A version whose service keeps ending once its installer has left asks for the one before by
        itself. One that is started beside the service that runs says nothing of its version, nor one
        that was asked to end."""
        m = self.m
        self.start_from(self.new, self.new_dir)
        self.offer(self.next, self.next_dir)
        self.updates_itself(self.next, f"{self.new} updates itself")
        gave_up, back = (len(m.journal(k)) for k in ("update.giving_up", "update.went_back"))
        given_up = lambda: len(m.journal("update.giving_up")) > gave_up
        for _ in range(3):
            if run([m.program, "daemon"], ok=False, timeout=60).returncode == 0:
                raise Failed("a second service runs beside the first")
        time.sleep(5)
        if given_up():
            raise Failed("a healthy version was given up for services started beside its own")
        for _ in range(3):
            stops = len(m.journal("daemon.stop"))
            if WIN:  # nothing asks a program without a window to end
                break
            m.ask_to_end()
            m.wait("the service that was asked to end is back", 60, lambda: m.answers() == self.next)
            if len(m.journal("daemon.stop")) == stops:
                raise Failed("the service did not hear that it was asked to end")
        time.sleep(5)
        if given_up():
            raise Failed("a healthy version was given up for services that were asked to end")
        for _ in range(4):
            m.logon()
            end = time.time() + 10
            while time.time() < end and not given_up():
                time.sleep(0.5)
            if given_up():
                break
        m.wait("the version that keeps ending gives way", 200, lambda: len(m.journal("update.went_back")) > back)
        m.settled()
        m.check(self.new, f"{self.next} kept ending after its installer had left: back")
        if self.next not in m.text("update-bad.txt").split():
            raise Failed(f"{self.next} is not listed")

    def by_name(self):
        """The service was started by its name alone, by hand: it is replaced like any other."""
        m = self.m
        self.start_from(self.new, self.new_dir)
        m.stop_service()
        by_hand = subprocess.Popen(["bascule", "daemon"], executable=str(m.program), stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            m.wait("the service started by hand answers", 60, lambda: m.answers() == self.new)
            if m.install(self.next_dir) != 0:
                raise Failed("the update did not install")
            m.wait("the one started by hand has ended", 10, lambda: by_hand.poll() is not None)
            m.settled()
            m.check(self.next, "an update over a service started by hand")
        finally:
            by_hand.kill()

    @contextlib.contextmanager
    def open_window(self):
        """The window, open on a screen as in a desktop session: its process, none where it cannot open."""
        m, screen, env = self.m, None, dict(os.environ)
        if KIND == "linux":
            env["DISPLAY"] = ":97"
            if shutil.which("Xvfb"):
                screen = subprocess.Popen(["Xvfb", ":97", "-screen", "0", "1280x800x24"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            # As a desktop session does.
            run(["systemctl", "--user", "set-environment", "DISPLAY=:97"])
            m.logon()
        try:
            subprocess.Popen([m.dir / ("bascule-app" + EXE)], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                m.wait("the window is open", 30, m.window)
                time.sleep(3)
            except Failed:
                say("no window opens on this computer: not tried")
            yield m.window()
        finally:
            if m.window():
                os.kill(m.window(), signal.SIGTERM)
            if KIND == "linux":
                run(["systemctl", "--user", "unset-environment", "DISPLAY"])
            if screen:
                screen.kill()

    def window(self):
        """The window that is open during an automatic update is opened again, and is told why."""
        m = self.m
        self.start_from(self.new, self.new_dir)
        with self.open_window() as before:
            if not before:
                return
            self.offer(self.next, self.next_dir)
            self.updates_itself(self.next, f"{self.new} updates itself with its window open")
            m.wait("the window is open again", 30, lambda: m.window() not in (None, before))
            how = run(["powershell", "-NoProfile", "-Command", f"(Get-CimInstance Win32_Process -Filter 'ProcessId={m.window()}').CommandLine"] if WIN
                      else ["ps", "-o", "args=", "-p", m.window()]).stdout
            if "--after-update" not in how:
                raise Failed(f"the window is not told why it opens: {how}")
            say("ok: the window is open again")

    def proxy(self):
        """A company's proxy, in the shell the README's command is typed in: the service uses it as well."""
        m, at = self.m, f"http://127.0.0.1:{PROXY}"
        m.uninstall()
        self.site.releases = []
        self.site.publish(self.new, self.new_dir)
        seen = lambda: self.site.requests("proxy.log").splitlines()
        try:
            if m.install(None, {"HTTPS_PROXY": at}) != 0:
                raise Failed("it did not install through a proxy")
            m.settled()
            m.check(self.new, "through a proxy")
            if "CONNECT github.com:443" not in seen():
                raise Failed(f"the installer did not go through the proxy: {seen()}")
            m.logon()
            m.check(self.new, "started again")
            n = len(seen())
            self.offer(self.next, self.next_dir)
            self.updates_itself(self.next, "an update through a proxy")
            if not {"CONNECT api.github.com:443", "CONNECT github.com:443"} <= set(seen()[n:]):
                raise Failed(f"the service did not go through the proxy: {seen()[n:]}")
            if at not in (m.config / "proxy.env").read_text():
                raise Failed("the update forgot the proxy")
        finally:
            m.uninstall()

    def busy(self):
        """The user's systemd does not answer for half a minute as the installer begins, then again while the
        new service is watched (it reads its units again, the computer is short of memory)."""
        m = self.m
        self.start_from(self.old, self.old_dir)
        # The same release, whose installer leaves the time to hold systemd before it looks for it.
        folder = self.r.tmp / "slow-to-begin"
        shutil.copytree(self.new_dir, folder)
        (folder / INSTALLER).write_text("sleep 3\n" + (folder / INSTALLER).read_text())
        self.r.finish(self.new, folder)
        self.site.releases = []
        self.offer(self.new, folder)
        manager = int(run(["systemctl", "show", "-p", "MainPID", "--value", f"user@{os.getuid()}"]).stdout)

        def hold(seconds):
            os.kill(manager, signal.SIGSTOP)
            try:
                time.sleep(seconds)
            finally:
                os.kill(manager, signal.SIGCONT)

        m.wait("the installer begins", 120, lambda: re.search(r"^sleep 3$", run(["ps", "-axo", "args="], ok=False).stdout, re.M))
        time.sleep(0.5)
        hold(30)
        m.wait("the new service is watched", 200, lambda: "Making sure" in m.text("update.log"))
        time.sleep(3)
        hold(40)
        self.updates_itself(self.new, f"{self.old} updates itself while systemd does not always answer")

    def bad_release(self):
        self.start_from(self.new, self.new_dir)
        self.meets_bad_ones(self.new)

    def next_release(self):
        m = self.m
        self.start_from(self.new, self.new_dir)
        hosts = self.hold_the_programs() if WIN else None
        self.offer(self.next, self.next_dir)
        self.updates_itself(self.next, f"{self.new} updates itself")
        if hosts:
            self.let_go(hosts)

    def refresh(self):
        """Claude Code is refreshing a resting account's token for the published version's service, which
        ends it when it is stopped: the update waits, or that account is signed out."""
        m = self.m
        self.start_from(self.old, self.old_dir)
        slot, claude = m.state / "accounts/pro", m.dir / "claude"
        slot.mkdir(parents=True)
        now = int(time.time() * 1000)
        entry = lambda token, ends: json.dumps({"claudeAiOauth": {"accessToken": token, "refreshToken": token + "-r", "expiresAt": ends,
                                                                "refreshTokenExpiresAt": now + 20 * 86400_000}})
        (slot / ".credentials.json").write_text(entry("before", now + 60_000))
        (slot / ".claude.json").write_text(json.dumps({"oauthAccount": {"emailAddress": "pro@example.com", "accountUuid": "p", "organizationUuid": "q"}}))
        (self.r.tmp / "after.json").write_text(entry("after", now + 8 * 3600_000))
        # Between Anthropic's answer and the save: what it holds then exists nowhere else. (Asked the
        # way `vault/refresh.rs` does it first, or the older one.)
        claude.write_text(f"""#!/bin/sh
case "$1 $2" in
  "mcp get"|"mcp list") echo answered > "$CLAUDE_CONFIG_DIR/answered"; sleep 45; cp {self.r.tmp}/after.json "$CLAUDE_CONFIG_DIR/.credentials.json" ;;
  "--version "*) echo "2.1.352 (Claude Code)" ;;
esac
""")
        claude.chmod(0o755)
        (m.config / "accounts.toml").write_text('[[account]]\nname = "perso"\nemail = "perso@example.com"\n[[account]]\nname = "pro"\nemail = "pro@example.com"\n')
        try:
            m.logon()
            m.wait("a refresh under way", 90, (slot / "answered").exists)
            m.quick(self.new_dir)
            time.sleep(1)
            if json.loads((slot / ".credentials.json").read_text())["claudeAiOauth"]["accessToken"] != "after":
                raise Failed("the refresh was cut: the account is signed out")
            m.check(self.new, "an update during a refresh of a token, which is saved")
        finally:
            claude.unlink()
            m.uninstall()

    def plain(self):
        """Linux without a user session of systemd (WSL, a container): the installer is what stops the
        service and starts it."""
        m, home = self.m, self.r.tmp / "plain-home"
        tools = self.r.tmp / "plain-tools"
        home.mkdir()
        tools.mkdir()
        for d in ("/usr/bin", "/bin"):
            for f in pathlib.Path(d).iterdir():
                if f.name not in ("systemctl", "systemd-run", "loginctl") and not (tools / f.name).exists():
                    (tools / f.name).symlink_to(f)
        env = {"HOME": str(home), "PATH": str(tools), "CLAUDE_BASCULE_NO_LAUNCH": "1"}
        program, out, lost = home / ".local/bin/bascule", self.r.tmp / "plain.txt", []

        def services():
            r = run(["ps", "-axo", "pid=", "-o", "args="], ok=False).stdout.splitlines()
            return [int(x.split()[0]) for x in r if x.split(None, 1)[1:] and x.split(None, 1)[1].startswith(f"{program} daemon")]

        def answers():
            r = run([program, "state"], ok=False, env=env)
            return json.loads(r.stdout)["version"] if r.returncode == 0 else None

        try:
            for i in range(20):
                version, folder = [(self.next, self.next_dir), (self.new, self.new_dir)][i % 2]
                with open(out, "w") as f:
                    p = subprocess.Popen(["sh", str(folder / INSTALLER)], env={**env, "CLAUDE_BASCULE_ARCHIVE": str(folder / ARCHIVE)}, stdout=f, stderr=f, start_new_session=True)
                m.wait("the new service's answer", 200, lambda: "Making sure" in out.read_text() or p.poll() is not None)
                m.end_install(p)
                shutil.rmtree(home / ".local/state/bascule/update-lock", ignore_errors=True)
                time.sleep(random.random())
                if answers() != version or len(services()) != 1:
                    lost.append(f"update {i + 1}: answers {answers()}, {len(services())} services: {out.read_text()[-300:]}")
            if lost:
                raise Failed(f"{len(lost)} of 20 updates in a row left no service, or two: {'; '.join(lost)}")
            entry = (home / ".config/autostart/claude-bascule-service.desktop").read_text()
            if f"{program} daemon" not in entry:
                raise Failed(f"the desktop starts something else: {entry}")
            r = run(["sh", self.bad_dir / INSTALLER], ok=False, env={**env, "CLAUDE_BASCULE_ARCHIVE": str(self.bad_dir / ARCHIVE)})
            if r.returncode != 4 or answers() != self.new or len(services()) != 1:
                raise Failed(f"a release that does not work: code {r.returncode}, answers {answers()}: {r.stderr[-400:]}")
            say("ok: without systemd: 20 updates in a row, then a release that does not work")
        finally:
            for pid in services():
                os.kill(pid, signal.SIGKILL)

    def elsewhere(self):
        """A Linux the programs cannot run on: the version it has, if any, is not touched."""
        docker = shutil.which("docker") or shutil.which("podman")
        if not docker:
            return say("no docker or podman here: not tried")
        for image, why in [("debian:11-slim", "glibc 2.34"), ("alpine:3.20", "glibc")]:
            script = ("mkdir -p ~/.local/bin && printf '#!/bin/sh\necho bascule 0.1.0\n' > ~/.local/bin/bascule && chmod +x ~/.local/bin/bascule; "
                      "sh /new/install.sh 2>&1; echo code $?; ~/.local/bin/bascule --version; ls -A ~/.local/bin")
            r = run([docker, "run", "--rm", "-v", f"{self.new_dir}:/new:ro", "-e", f"CLAUDE_BASCULE_ARCHIVE=/new/{ARCHIVE}", "-e", "CLAUDE_BASCULE_NO_LAUNCH=1", image, "sh", "-c", script])
            said = r.stdout.strip().splitlines()
            if why not in r.stdout or said[-3:] != ["code 1", "bascule 0.1.0", "bascule"]:
                raise Failed(f"{image}: {r.stdout}")
            say(f"ok: {image}: {said[-4]}")

    def many(self):
        """Updates in a row, each up to the new service's answer: none leaves the computer without one."""
        m, lost = self.m, 0
        self.start_from(self.new, self.new_dir)
        n = 20 if MAC else 8
        for i in range(n):
            version, folder = [(self.next, self.next_dir), (self.new, self.new_dir)][i % 2]
            m.quick(folder)
            time.sleep(random.random())
            if m.answers() != version or not m.managed():
                lost += 1
                say(f"update {i + 1}: answers {m.answers()}, kept by the system: {m.managed()}")
        if lost:
            raise Failed(f"{lost} of {n} updates in a row left no service")
        say(f"ok: {n} updates in a row")

    def cut(self):
        """The installer ends at any moment from its first change on, and the computer with it."""
        m, seen, half = self.m, {}, 0
        self.start_from(self.new, self.new_dir)
        first = m.dir / ("bascule-app.exe" if WIN else "bascule")
        # How long after the service's program changes such a cut may come: less, each time one is too late.
        aim = 0.2 if WIN else 0.04

        def look():
            try:
                at = first.stat()
                return at.st_ino, at.st_mtime_ns, at.st_size
            except OSError:
                return None

        for i in range(40):
            # Enough, some of them with the service's program in place and the rest still to come.
            if i >= 16 and half >= 3:
                break
            by_service = {"CLAUDE_BASCULE_RELAUNCH": "1", "CLAUDE_BASCULE_VERSION": self.next}
            before = look()
            p = m.start_install(self.next_dir, by_service)
            if i % 2:
                end = time.time() + 120
                while look() in (None, before) and p.poll() is None and time.time() < end:
                    time.sleep(0.001)
                delay = random.random() * aim
            else:
                m.wait("the installer's first change", 120, lambda: (m.state / "update-trial/trial.json").exists() or p.poll() is not None)
                delay = random.random() * (2.5 if WIN else 0.8)
            time.sleep(delay)
            m.end_install(p)
            m.logon()
            m.wait(f"cut {i + 1}, {delay:.2f} s after the first change: a service answers", 60, lambda: m.answers() in (self.new, self.next))
            a, f = m.answers(), m.version()
            # Windows has two programs to replace, the service's first: `bascule` may be of the other
            # version, or away for an instant, until the install is finished (below).
            if a != f and not WIN:
                raise Failed(f"the service answers as {a}, and the command is {f}")
            k = f"service {a}, extension {m.extension()}"
            seen[k] = seen.get(k, 0) + 1
            half += a == self.next and m.extension() != self.next
            if i % 2 and m.extension() == self.next:
                aim /= 2
            m.quick(self.next_dir, by_service)
            m.check(self.next, f"cut {i + 1}, then the same version again")
            m.quick(self.new_dir)
            m.forget_trial()
        if not half:
            raise Failed(f"no install was cut half-way: {seen}")
        say("ok: cut at any moment:", "; ".join(f"{n} x {k}" for k, n in sorted(seen.items())))
        self.finishes_by_itself()

    def finishes_by_itself(self):
        """The version runs, the rest of it is of the one before: the service has it installed again."""
        m = self.m
        self.site.releases = []
        self.site.publish(self.new, self.new_dir)
        self.start_from(self.new, self.new_dir)
        m.call("update.check")
        f = m.ext / "manifest.json"
        f.write_bytes(f.read_bytes().replace(self.new.encode(), b"0.0.1"))
        m.wait("the service finishes an install that was cut", 200, lambda: m.extension() == self.new and m.journal("update.repaired"))
        m.settled()
        m.check(self.new, "an install cut half-way, finished by the service")

    def button(self):
        """"Update" in the window of the published version, which passes on the options of its own install."""
        m = self.m
        self.start_from(self.old, self.old_dir)
        self.site.releases = []
        self.site.publish(self.new, self.new_dir)
        if m.install(None, {"CLAUDE_BASCULE_RELAUNCH": "1", "CLAUDE_BASCULE_VERSION": self.old}) != 0:
            raise Failed("the button did not install the release")
        m.settled()
        m.check(self.new, f"\"Update\" in the window of {self.old}")

    def by_hand(self):
        """Someone goes back to an older version: it stays."""
        m = self.m
        self.start_from(self.new, self.new_dir)
        self.site.releases = []
        self.site.publish(self.old, self.old_dir)
        self.site.publish(self.new, self.new_dir)
        if m.install(None, {"CLAUDE_BASCULE_VERSION": self.old}) != 0:
            raise Failed("the version before could not be installed")
        m.settled()
        m.check(self.old, "back by hand")
        time.sleep(60)
        m.settled()
        m.check(self.old, "back by hand, a minute later")
        if self.new not in m.text("update-bad.txt").split():
            raise Failed("the version left is not listed")

    def others(self):
        """What the browser and a session of Claude Code run of ours: the Connector's host, the mod's link."""
        m = self.m
        host = subprocess.Popen([str(m.program), "chrome-extension://comipnngbifajjpfbagbmlfgckllcobj/"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        link = subprocess.Popen([str(m.program), "mod", "link"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        link.stdin.write((json.dumps({"session": "s1", "pid": os.getpid()}) + "\n").encode())
        link.stdin.flush()
        return host, link

    def leaves(self):
        """The README's « Uninstall », as typed, with the window open and what a browser and a session run: nothing
        of it is left, nothing comes back, and an install finds the account and the settings again."""
        usual, local = self.m, os.environ.get("LOCALAPPDATA")
        usual.uninstall()
        self.site.releases = []
        self.site.publish(self.new, self.new_dir)
        path = None
        if WIN:
            # Somebody whose folder has an accent, and whose PATH names a variable.
            os.environ["LOCALAPPDATA"] = str(self.r.tmp / "Ren\u00e9")
            os.mkdir(os.environ["LOCALAPPDATA"])
            self.m = Machine(self.r.tmp)
            path = r"%USERPROFILE%\lab-bin;" + registry("Environment", "Path")
            write_path(path)
        m, theirs = self.m, []
        try:
            m.sign_in()
            if m.install() != 0:
                raise Failed("the README's command did not install it")
            m.settled()
            m.check(self.new, "to begin with")
            command = str(HOME / ".local/bin")
            if not WIN and command not in os.environ["PATH"].split(":") and f"Add {command} to your PATH" not in m.said:
                raise Failed(f"nobody is told where the command is: {m.said}")
            # A Claude Code that takes the mod out as the real one does: it has none.
            (m.tools / ("claude.cmd" if WIN else "claude")).write_text(NO_MOD)
            signed = (HOME / ".claude/.credentials.json").read_bytes()
            with self.open_window():
                theirs = self.others()
                time.sleep(3)
                name = {"windows": "Windows", "macos": "macOS", "linux": "Linux"}[KIND]
                readme = (ROOT / "README.md").read_text(encoding="utf-8")
                line = re.search(rf"^- \*\*{name}\*\*: [^`]*`(.* uninstall.*)`$", readme, re.M)[1]
                say(line)
                r = run(["powershell", "-NoProfile", "-Command", line] if WIN else ["sh", "-c", line], ok=False,
                        env={**os.environ, "PATH": f"{m.tools}{os.pathsep}{os.environ['PATH']}"})
                print("    " + "\n    ".join((r.stdout + r.stderr).strip().splitlines()), flush=True)
                if r.returncode != 0 or m.left():
                    raise Failed(f"code {r.returncode}, still there: {m.left()}")
                if WIN and registry("Environment", "Path") != path:
                    raise Failed(f"the user's PATH was {path}, and is {registry('Environment', 'Path')}")
                # Whatever finds the service gone looks for it again.
                time.sleep(60)
                if m.left():
                    raise Failed(f"there again a minute later: {m.left()}")
            if (HOME / ".claude/.credentials.json").read_bytes() != signed:
                raise Failed("Claude Code's sign-in is not the same")
            say("ok: nothing is left of it, and nothing comes back")
            if m.install() != 0:
                raise Failed("it does not install again")
            m.settled()
            m.check(self.new, "installed again")
        finally:
            for p in theirs:
                p.kill()
            m.uninstall()
            if WIN:
                os.environ["LOCALAPPDATA"], self.m = local, usual

    # Windows, as people have it --------------------------------------------------------------------------

    def hold_the_programs(self):
        """What Windows machines have in the way of an update: programs in use, a policy, an account that
        starts nothing yet, a service started from PowerShell 7."""
        m = self.m
        run(["reg", "add", r"HKLM\SOFTWARE\Policies\Microsoft\Windows\PowerShell", "/v", "EnableScripts", "/t", "REG_DWORD", "/d", "1", "/f"])
        run(["reg", "add", r"HKLM\SOFTWARE\Policies\Microsoft\Windows\PowerShell", "/v", "ExecutionPolicy", "/d", "AllSigned", "/f"])
        run(["powershell", "-NoProfile", "-Command", "Get-Process bascule-app -ErrorAction SilentlyContinue | Stop-Process -Force"], ok=False)
        run(["reg", "delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/f"], ok=False)
        seven = run(["pwsh", "-NoProfile", "-Command", "$env:PSModulePath"]).stdout.strip()
        subprocess.Popen([str(m.dir / "bascule-app.exe"), "--service"], env={**os.environ, "PSModulePath": seven, "CLAUDE_BASCULE_NO_LAUNCH": "1",
                         "CLAUDE_BASCULE_VERSION": self.old}, creationflags=0x8 | 0x200)
        m.wait("the service answers", 60, lambda: m.answers() == self.new)
        # They hold bascule.exe for as long as they run.
        return self.others()

    def let_go(self, programs):
        for p in programs:
            if p.poll() is not None:
                raise Failed("the update ended a program of the browser or of a session")
            p.kill()
        run(["reg", "delete", r"HKLM\SOFTWARE\Policies\Microsoft\Windows\PowerShell", "/f"])


SCENARIOS = {"scratch": Lab.scratch, "bad-first": Lab.bad_first, "published": Lab.published, "later": Lab.later, "bad": Lab.bad_release,
             "next": Lab.next_release, "many": Lab.many, "cut": Lab.cut, "by-name": Lab.by_name, "window": Lab.window, "proxy": Lab.proxy,
             **({} if WIN or MAC else {"busy": Lab.busy, "refresh": Lab.refresh, "plain": Lab.plain, "elsewhere": Lab.elsewhere}),
             "button": Lab.button, "by-hand": Lab.by_hand, "leaves": Lab.leaves}


def main():
    if sys.argv[1:2] == ["serve"]:
        return serve(pathlib.Path(sys.argv[2]))
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for o in ("--bin", "--version", "--new", "--next", "--only"):
        p.add_argument(o)
    p.add_argument("--list", action="store_true")
    a = p.parse_args()
    if a.list:
        return print("\n".join(SCENARIOS))
    if not (a.bin and a.version) and not (a.new and a.next):
        p.error("--bin and --version, or --new and --next")
    if os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("only on a throwaway CI runner: it installs in your home and changes the hosts file")
    names = a.only.split(",") if a.only else list(SCENARIOS)
    lab = Lab(a, pathlib.Path(tempfile.mkdtemp(prefix="update-lab-")).resolve())
    failed = []
    try:
        for n in names:
            say(f"==== {n}")
            t = time.time()
            try:
                SCENARIOS[n](lab)
                say(f"==== {n}: ok ({time.time() - t:.0f} s)")
            except Exception as e:  # the others still say something
                failed.append(n)
                say(f"==== {n}: FAILED ({time.time() - t:.0f} s): {type(e).__name__}: {e}")
                print(f"::error::{n}: {e}".replace("\n", " ")[:900])
                lab.m.show()
    finally:
        lab.site.stop()
        lab.m.uninstall()
    say(f"{len(names) - len(failed)} of {len(names)} scenarios passed" + (f"; failed: {', '.join(failed)}" if failed else ""))
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
