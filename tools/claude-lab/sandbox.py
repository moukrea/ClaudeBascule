"""One throwaway computer for one scenario: an empty home, made-up accounts, the service and the mod of this
checkout, Claude Code sessions at a terminal.

It runs in namespaces of its own (lab.py starts them; `isolate` finishes them): no network but the stand-in
(api.py), the real home and temporary folders out of sight, and nothing left running when it ends. The lab's
folder is /mnt there.
"""

import contextlib
import ctypes
import fcntl
import glob
import json
import os
import re
import shlex
import signal
import socket
import struct
import subprocess
import time
import uuid
from datetime import datetime

import api

ROOT = "/mnt"
HOME = f"{ROOT}/home"
WORK = f"{ROOT}/work"
STATE = f"{HOME}/.local/state/bascule"
RESUME = "Go on, says the lab."  # the resume message Claude Bascule sends (`resume_message`)
# What Anthropic's servers turn on that Claude Bascule must live with. tengu_serene_hammock: a session whose
# sign-in changed asks before it goes on ("This session belongs to another account").
FLAGS = {"tengu_serene_hammock": True}
ENV = {
    "HOME": HOME, "USER": "lab", "LOGNAME": "lab", "SHELL": "/bin/bash", "TERM": "xterm-256color", "TZ": "UTC",
    "LANG": "C.UTF-8", "PATH": f"{HOME}/.local/bin:/usr/local/bin:/usr/bin:/bin", "XDG_RUNTIME_DIR": f"{ROOT}/run",
    "DISABLE_AUTOUPDATER": "1",
    # Both programs trust the stand-in's certificate, as they would a company proxy's.
    "NODE_EXTRA_CA_CERTS": f"{ROOT}/cert.pem", "SSL_CERT_FILE": f"{ROOT}/cert.pem",
}


class Failed(Exception):
    """What the scenario expected did not happen."""


def isolate(real_home, claude, claude_here):
    """The rest of the isolation, with the rights `unshare` gave in these namespaces; then drop them."""
    mount = lambda *a: subprocess.run(["mount", *a], check=True)
    with socket.socket() as s:  # the loopback interface up: SIOCSIFFLAGS with IFF_UP
        fcntl.ioctl(s, 0x8914, struct.pack("16sh22x", b"lo", 1))
    write(f"{ROOT}/hosts", f"127.0.0.1 localhost {' '.join(api.HOSTS)}\n")
    mount("--bind", f"{ROOT}/hosts", "/etc/hosts")
    mount("--bind", claude, claude_here)
    # /run holds the sockets of the computer's services (name lookups among them), /etc/claude-code a company's settings.
    for folder in (real_home, "/tmp", "/run", "/etc/claude-code"):
        if os.path.isdir(folder):
            mount("-t", "tmpfs", "-o", "mode=0700", "tmpfs", folder)
    # The programs started from here have their user's rights only (PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL).
    ctypes.CDLL(None).prctl(47, 4, 0, 0, 0)


class Session:
    """An interactive Claude Code, at a terminal of its own (a tmux window)."""

    def __init__(self, world, name, resume=None, fork=False):
        self.world, self.name, self.known = world, name, None
        self.others = {s["session"] for s in world.state().get("sessions", [])}  # one of them may show the same conversation
        self.id = str(uuid.uuid4()) if fork or not resume else resume.id
        world.say("lab", f"{name} opens" + (f" {'a copy of ' if fork else ''}the conversation of {resume.name}" if resume else ""))
        opens = ["--resume", resume.id, *(["--fork-session", "--session-id", self.id] if fork else [])] if resume else ["--session-id", self.id]
        world.tmux("new-window", "-d", "-n", name, "-c", WORK, "-e", f"BROWSER={ROOT}/lab/browser.py", shlex.join(
            ["claude", *opens, "--debug-file", f"{ROOT}/logs/{name}.debug"]))

    def screen(self):
        text = self.world.tmux("capture-pane", "-p", "-t", f"lab:{self.name}", check=False)
        return re.sub(r"\n{3,}", "\n\n", text).strip("\n")

    def shows(self, text):
        return text in " ".join(self.screen().split())

    def info(self):
        """The session as the service knows it from the mod (by the id of its conversation, whatever it puts after
        it); None while it is not connected."""
        all = self.world.state().get("sessions", [])
        mine = next((s for s in all if s["session"] == self.known or (
            not self.known and s["session"].startswith(self.id) and s["session"] not in self.others)), None)
        self.known = mine["session"] if mine else self.known
        return mine

    def open_dialog(self):
        """The dialog that waits for the person, if one is open."""
        dialogs = ("What do you want to do?", "This session belongs to another account")
        return next((d for d in dialogs if self.shows(d)), None)

    def type(self, text):
        """A prompt, as a person gives it: the text, then Enter once it shows."""
        self.world.say("lab", f"{self.name}: types « {text} »")
        self.world.tmux("send-keys", "-t", f"lab:{self.name}", "-l", "--", text)
        self.world.wait(f"{self.name} shows what was typed", lambda: self.shows(text), 15)
        self.world.tmux("send-keys", "-t", f"lab:{self.name}", "Enter")

    def write(self, text, enter=False):
        """Keys, whatever the session is doing."""
        self.world.tmux("send-keys", "-t", f"lab:{self.name}", "-l", "--", text)
        if enter:
            time.sleep(0.5)
            self.key("Enter")

    def key(self, name):
        self.world.tmux("send-keys", "-t", f"lab:{self.name}", name)

    def escape(self):
        self.world.say("lab", f"{self.name}: Escape")
        self.key("Escape")

    def close(self):
        """The person closes the terminal."""
        self.world.say("lab", f"{self.name} is closed")
        self.world.tmux("kill-window", "-t", f"lab:{self.name}")
        self.world.sessions.remove(self)

    def login(self, account):
        """`/login`, and this account chosen on claude.ai's page."""
        write(f"{ROOT}/run/person", account.email)
        self.type("/login")
        self.world.wait(f"{self.name} shows the ways to sign in", lambda: self.shows("Select login method"), 15)
        self.key("Enter")
        self.world.wait(f"{self.name} is signed in", lambda: self.shows("Login successful. Press Enter"), 30)
        self.key("Enter")

    def ask(self, text, account):
        """A prompt that this account answers."""
        self.type(text)
        self.answered(text, account)

    def answered(self, text, account):
        """The prompt went out on this account, its answer shows, and nothing waits for the person."""
        w = self.world
        call = w.wait(f"« {text} » is answered on {account}", lambda: w.api.prompts(text, account, ok=True), 30)[-1]
        w.wait(f"{self.name} shows the answer", lambda: self.shows(call["answer"]), 15)
        self.rests()

    def refused(self, text, account):
        """A prompt that this account's usage limit stops."""
        self.type(text)
        self.world.wait(f"« {text} » is refused on {account}",
                        lambda: self.world.api.prompts(text, account, ok=False) and self.shows("limit"), 30)

    @contextlib.contextmanager
    def stopped(self):
        """The computer does not run it meanwhile, as when it sleeps or has no memory left."""
        # tmux too: it sets a program of its own that is stopped going again.
        of = lambda *target: int(self.world.tmux("display-message", "-p", *target).strip())
        pids = of("#{pid}"), of("-t", f"lab:{self.name}", "#{pane_pid}")
        for pid in pids:
            os.kill(pid, signal.SIGSTOP)
        self.world.say("lab", f"{self.name} no longer runs")
        yield
        for pid in pids:
            os.kill(pid, signal.SIGCONT)
        self.world.say("lab", f"{self.name} runs again")

    def kill(self):
        """Its program is gone at once, as with a computer that is out of memory; its terminal shows no more."""
        pid = self.world.tmux("display-message", "-p", "-t", f"lab:{self.name}", "#{pane_pid}").strip()
        self.world.say("lab", f"{self.name} is killed")
        os.kill(int(pid), signal.SIGKILL)

    def rows(self):
        """Its conversation's transcript, as Claude Code writes it."""
        files = glob.glob(f"{HOME}/.claude/projects/*/{self.id}.jsonl")
        return [json.loads(l) for l in open(files[0]) if l.endswith("\n")] if files else []

    def had_an_agent(self):
        """It started an agent earlier, as most sessions do: that one's transcript stays beside the conversation's."""
        self.world.wait(f"{self.name}'s transcript is there", self.rows, 15)
        folder = glob.glob(f"{HOME}/.claude/projects/*/{self.id}.jsonl")[0].removesuffix(".jsonl")
        os.makedirs(f"{folder}/subagents", exist_ok=True)
        row = {"type": "assistant", "isSidechain": True, "timestamp": "2026-12-22T12:40:00.000Z",
               "message": {"role": "assistant", "model": "claude-opus-5-5", "content": [{"type": "text", "text": "Done."}]}}
        write(f"{folder}/subagents/agent-a1.jsonl", json.dumps(row) + "\n")

    def rests(self):
        """Its turn is over and nothing waits for the person."""
        self.world.wait(f"{self.name} is idle, with no dialog open",
                        lambda: (self.info() or {}).get("status") == "idle" and not self.open_dialog(), 20)

    def goes_on(self, account, seconds=40):
        """It works again with nobody touching it: Claude Bascule's message goes out once, on this account."""
        try:
            self.world.wait(f"{self.name} goes on by itself", lambda: self.world.api.prompts(RESUME), seconds)
        except Failed as e:
            dialog = self.open_dialog()
            raise Failed(f"{e} (open on its screen: « {dialog} »)" if dialog else str(e))
        self.answered(RESUME, account)
        time.sleep(3)
        times = len(self.world.api.prompts(RESUME))
        if times != 1:
            raise Failed(f"the resume message went out {times} times")


class World:
    """The computer: three accounts (`one`, `two`, `three`), the stand-in, the service, the sessions, and the
    trace of what happened."""

    def __init__(self, flags):
        self.lines, self.sessions, self.opened, self.service = [], [], 0, None
        self.again = False  # whether a refused request is made again in its turn (`scenario`)
        # The second is the least used: the one Claude Bascule picks after the first.
        self.accounts = [api.Account("one", "1", 50), api.Account("two", "3", 10), api.Account("three", "5", 30)]
        self.one, self.two, self.three = self.accounts
        self.api = api.Api(self.accounts, flags, f"{ROOT}/cert.pem", f"{ROOT}/key.pem", lambda x: self.say("api", x))
        write(f"{HOME}/.claude.json", {
            "hasCompletedOnboarding": True, "theme": "dark", "numStartups": 5,
            "projects": {WORK: {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}})
        self.settings = {}
        self.set(language="en", auto_send=True, resume_message=RESUME, notify=False, check_updates=False, cic_follow=False,
                 collect_seconds=2, spontaneous_restart_seconds=1, reset_margin_seconds=1)
        write(f"{HOME}/.config/bascule/accounts.toml",
              "".join(f'[[account]]\nname = "{a.name}"\nemail = "{a.email}"\n' for a in self.accounts))
        self.tmux("new-session", "-d", "-s", "lab", "-x", "150", "-y", "45", "-n", "none", "sleep infinity")

    # ---- setting up --------------------------------------------------------------------------------

    def set(self, **settings):
        """Change Claude Bascule's settings (its service reads the file again within a second)."""
        self.settings |= settings
        write(f"{HOME}/.config/bascule/config.toml",
              "".join(f"{k} = {json.dumps(v)}\n" for k, v in self.settings.items()))

    def place(self, account):
        """The Claude Code folder that holds the account's sign-in while it rests."""
        return f"{STATE}/accounts/{account.name}"

    def sign_in(self, account):
        """The person signs an account in: the first in Claude Code itself, the others in Claude Bascule."""
        browser = {"BROWSER": f"{ROOT}/lab/browser.py"}
        if account is self.one:
            self.run("claude", "auth", "login", "--email", account.email, env=browser)
        else:
            self.run("bascule", "login", account.name, env=browser)

    def ready(self):
        """Everything as on a user's computer: accounts signed in, the service running, the mod installed, one
        session at work on account one."""
        for a in self.accounts:
            self.sign_in(a)
        self.start_service()
        self.install_mod()
        session = self.open()
        session.ask("Start the task.", "one")
        session.had_an_agent()
        return session

    def token_ends(self, folder, **dates):
        """The access token in this folder is over, as it is every 8 hours: Claude Code asks for a new one first."""
        creds = json.load(open(f"{folder}/.credentials.json"))
        creds["claudeAiOauth"] |= {"expiresAt": int(time.time() * 1000) - 60_000, **dates}
        write(f"{folder}/.credentials.json", creds)

    def sign_in_ends(self, account, folder):
        """The account's 30 days are over: its dates in the folder passed, and the server takes its tokens no more."""
        self.say("lab", f"{account.name}'s sign-in is over")
        account.over = True
        self.token_ends(folder, refreshTokenExpiresAt=int(time.time() * 1000) - 1000)

    def start_service(self):
        self.say("lab", "the service starts")
        self.service = self.start("bascule", "daemon", cwd=HOME)
        self.wait("the service read every account's quotas", lambda: self.state().get("accounts")
                  and all(a["usage"] or a["usage_error"] for a in self.state()["accounts"]), 30)

    def restart_service(self, connected=True):
        """The service dies and starts again (a crash, an update); the sessions connect again within seconds."""
        self.say("lab", "the service is killed")
        self.service.kill()
        self.service.wait()
        self.start_service()
        for s in self.sessions if connected else []:
            self.wait(f"{s.name} is connected again", s.info, 30)

    def install_mod(self):
        """`bascule mod install`, asked again while the service is busy with the mod itself."""
        def installed():
            r = self.run("bascule", "mod", "install", check=False)
            if r.returncode and "busy" not in r.stderr:
                raise Failed(f"the mod is not installed: {r.stderr.strip()}")
            return r.returncode == 0
        self.wait("the mod is installed", installed, 60)
        self.say("lab", "the mod is installed")

    def open(self, connected=True, resume=None, fork=False):
        """A new session, the conversation of another one, or a copy of it; the mod connects it."""
        self.opened += 1
        s = Session(self, f"s{self.opened}", resume, fork)
        self.sessions.append(s)
        if connected:
            self.wait(f"{s.name} is connected to the service", s.info, 60)
        self.wait(f"{s.name} shows its prompt", lambda: "❯" in s.screen(), 60)
        return s

    # ---- programs ----------------------------------------------------------------------------------

    def run(self, *argv, env=None, cwd=WORK, timeout=90, check=True):
        try:
            r = subprocess.run(argv, env={**ENV, **(env or {})}, cwd=cwd, timeout=timeout, text=True,
                               stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        except subprocess.TimeoutExpired:
            raise Failed(f"{shlex.join(argv)} still ran after {timeout} s")
        if check and r.returncode:
            raise Failed(f"{shlex.join(argv)} ended with {r.returncode}: {(r.stdout + r.stderr).strip()[-900:]}")
        return r

    def start(self, *argv, env=None, cwd=WORK):
        """A program that runs meanwhile, its output in logs/<its name>.out."""
        off = {} if self.again else {"BASCULE_NO_AGAIN": "1"}
        return subprocess.Popen(argv, env={**ENV, **off, **(env or {})}, cwd=cwd, stdin=subprocess.DEVNULL,
                                stdout=open(f"{ROOT}/logs/{argv[0]}.out", "a"), stderr=subprocess.STDOUT)

    def tmux(self, *args, check=True):
        return self.run("tmux", "-S", f"{ROOT}/run/tmux", "-f", "/dev/null", *args, check=check).stdout

    def state(self):
        """What the service shows (`bascule state`); empty while it does not answer."""
        r = self.run("bascule", "state", check=False)
        return json.loads(r.stdout) if r.returncode == 0 else {}

    def call(self, method, params):
        """Ask the service as its window does."""
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(f"{STATE}/bascule.sock")
            s.sendall((json.dumps({"id": 1, "method": method, "params": params}) + "\n").encode())
            answer = json.loads(s.makefile().readline())
        if not answer.get("ok"):
            raise Failed(f"{method}: {answer.get('error')}")
        return answer.get("result")

    def wait(self, what, happened, seconds):
        """Wait for `happened()`; the scenario fails when it does not come in time."""
        end = time.time() + seconds
        while not (r := happened()):
            if time.time() > end:
                raise Failed(f"not within {seconds} s: {what}")
            time.sleep(0.2)
        return r

    # ---- the trace ---------------------------------------------------------------------------------

    def say(self, who, what):
        self.lines.append((time.time(), who, what))

    def journal(self):
        """What the service wrote in its journal: (time, kind, data without what is empty or known)."""
        try:
            lines = open(f"{STATE}/events.jsonl", errors="replace").read().split("\n")[:-1]  # without a line it is writing
        except FileNotFoundError:
            return
        for line in lines:
            try:
                e = json.loads(line)
            except ValueError:  # the service was killed while it wrote it
                continue
            at = datetime.fromisoformat(re.sub(r"(\.\d{6})\d*", r"\1", e["at"])).timestamp()
            yield at, e["kind"], bare(e["data"])

    def trace(self):
        """The whole story, in order, then what each session shows."""
        names = {s.id: s.name for s in self.sessions}
        lines = self.lines + [(at, "service", f"{kind} {json.dumps(data, ensure_ascii=False) if data else ''}")
                              for at, kind, data in self.journal() if kind not in ("claude_mod.status", "settings.reloaded")]
        out = []
        for at, who, what in sorted(lines, key=lambda x: x[0]):
            for id, name in names.items():
                what = what.replace(id, name)
            out.append(f"{at - self.lines[0][0]:7.1f}  {who:<8} {what.rstrip()[:300]}")
        for s in self.sessions:
            out += ["", f"what {s.name} shows:", *(f"  | {x.rstrip()}" for x in s.screen().splitlines())]
        return "\n".join(out)


def bare(value):
    """A journal entry without its empty values and the texts the trace has already."""
    if not isinstance(value, dict):
        return value
    kept = {k: bare(v) for k, v in value.items() if k not in ("title", "settings", "text", "interactive")}
    return {k: v for k, v in kept.items() if v not in (None, "", False, [], {})}


def write(path, value):
    """Write a private file in one go, as the programs that read it do."""
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    with open(f"{path}.lab", "w", opener=lambda p, flags: os.open(p, flags, 0o600)) as f:
        f.write(value if isinstance(value, str) else json.dumps(value, indent=2))
    os.replace(f"{path}.lab", path)
