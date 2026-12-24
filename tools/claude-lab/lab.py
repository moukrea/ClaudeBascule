#!/usr/bin/env python3
"""Try the real Claude Code with this checkout's Claude Bascule, on throwaway computers.

Each scenario (scenarios.py) runs in a sandbox of its own (sandbox.py): an empty home, made-up accounts, a
stand-in for Anthropic's servers (api.py), the service and the mod of this checkout, and interactive Claude Code
sessions. Nothing reaches the network or your own files, and nothing stays behind.

    cargo build -p bascule
    tools/claude-lab/lab.py                          # every scenario, with the `claude` of your PATH
    tools/claude-lab/lab.py weekly-limit --times 5   # one of them, five times
    tools/claude-lab/lab.py --keep DIR               # keep the sandboxes: traces, Claude Code's debug logs, journals
    tools/claude-lab/lab.py --claude PATH --bascule PATH --jobs 2

A scenario ends in one of three ways: `pass`; `FAIL`, with the trace of what happened, second by second; or
`known`, when it failed the way its mark says (a fault whose fix is to come). Exit status 1 with any FAIL.

Linux only, with unshare (util-linux), tmux and openssl. Ubuntu 24.04 and later keep user namespaces, which a
sandbox is made of, from most programs: .github/actions/claude-lab/action.yml shows what its runner needs.
"""

import argparse
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
import api  # noqa: E402
import sandbox  # noqa: E402
from scenarios import AGAIN, LONG, SCENARIOS  # noqa: E402

PATH = "/usr/sbin:/usr/bin:/sbin:/bin"
DEADLINE = 600  # seconds for one scenario, whatever it waits for


def prepare(root, version, bascule, flags):
    """The sandbox's folder: the home with both programs where their installers put them, the lab, the mod."""
    for d in ("home/.local/bin", "home/.local/share/claude/versions", "run", "work", "logs", "lab"):
        os.makedirs(f"{root}/{d}", mode=0o700)
    here = f"home/.local/share/claude/versions/{version}"
    open(f"{root}/{here}", "w").close()  # the program is mounted there (sandbox.isolate)
    os.symlink(f"{sandbox.ROOT}/{here}", f"{root}/home/.local/bin/claude")
    shutil.copy(bascule, f"{root}/home/.local/bin/bascule")
    for f in os.listdir(HERE):
        if f.endswith(".py"):
            shutil.copy(f"{HERE}/{f}", f"{root}/lab/")
    shutil.copytree(f"{REPO}/mod", f"{root}/mod")
    sandbox.write(f"{root}/flags.json", {**sandbox.FLAGS, **flags})
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
                    "-days", "2", "-subj", "/CN=claude-lab", "-addext", "basicConstraints=critical,CA:FALSE",
                    "-addext", "subjectAltName=" + ",".join(f"DNS:{h}" for h in api.HOSTS),
                    "-keyout", f"{root}/key.pem", "-out", f"{root}/cert.pem"], check=True, stderr=subprocess.DEVNULL)
    return f"{sandbox.ROOT}/{here}"


def run(name, claude, version, bascule, flags, keep):
    """One scenario in a new sandbox: its result, with the trace."""
    root, started = tempfile.mkdtemp(prefix=f"claude-lab-{name}-", dir=keep), time.time()
    try:
        here = prepare(root, version, bascule, flags)
        inside = ["/usr/bin/python3", f"{sandbox.ROOT}/lab/lab.py", "--inside", name, os.path.expanduser("~"), claude, here]
        r = subprocess.run(
            ["unshare", "--user", "--map-current-user", "--keep-caps", "--net", "--mount", "--pid", "--fork",
             "--kill-child", "--mount-proc", "sh", "-c", f'mount --bind "$0" {sandbox.ROOT} && cd {sandbox.ROOT} && exec "$@"',
             root, *inside],
            env={"PATH": PATH, "LANG": "C.UTF-8", "PYTHONDONTWRITEBYTECODE": "1"}, text=True, timeout=DEADLINE,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        said = r.stdout.strip()
    except subprocess.TimeoutExpired:
        said = f"still running after {DEADLINE} s"
    try:
        result = json.load(open(f"{root}/result.json"))
    except (OSError, ValueError):
        result = {"outcome": "FAIL", "why": f"the sandbox ended early: {said[-1500:]}", "trace": ""}
    if not keep:
        shutil.rmtree(root, ignore_errors=True)
    title, known, _ = SCENARIOS[name]
    if known and result["outcome"] == "pass":
        result["why"] = f"it is marked as known to fail ({known[1]}): when its fix is in, remove the mark"
        if os.environ.get("GITHUB_ACTIONS"):
            print(f"::warning title=The lab, {name}::It passes, and {result['why']}")
    elif known and known[0] in result["why"]:
        result |= {"outcome": "known", "why": f"{known[1]}: {result['why']}"}
    return {"name": name, "title": title, "seconds": round(time.time() - started), **result}


def inside(name, real_home, claude, claude_here):
    """In the namespaces: be their first process, then run the scenario and write its result."""
    child = os.fork()
    while child:  # the first process takes in what others leave; everything ends with it
        pid, status = os.wait()
        if pid == child:
            os._exit(os.waitstatus_to_exitcode(status) & 255)
    sandbox.isolate(real_home, claude, claude_here)
    world = sandbox.World(json.load(open(f"{sandbox.ROOT}/flags.json")))
    world.again = name in AGAIN
    result = {"outcome": "pass", "why": ""}
    try:
        SCENARIOS[name][2](world)
    except sandbox.Failed as e:
        result = {"outcome": "FAIL", "why": str(e)}
    except Exception:
        result = {"outcome": "FAIL", "why": traceback.format_exc()[-1500:]}
    result["trace"] = world.trace()
    sandbox.write(f"{sandbox.ROOT}/logs/trace.txt", result["trace"])
    sandbox.write(f"{sandbox.ROOT}/logs/requests.json", world.api.calls)
    sandbox.write(f"{sandbox.ROOT}/result.json", result)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("scenarios", nargs="*", metavar="scenario", help="the scenarios to run (all of them)")
    p.add_argument("--claude", default=shutil.which("claude"), help="the Claude Code to try")
    p.add_argument("--bascule", default=f"{REPO}/target/debug/bascule", help="the bascule to try")
    p.add_argument("--times", type=int, default=1, help="run each scenario this many times")
    p.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="sandboxes at once")
    p.add_argument("--keep", metavar="DIR", help="keep the sandboxes' folders there")
    p.add_argument("--json", metavar="FILE", help="also write the results there")
    p.add_argument("--flags", metavar="FILE", help="more flags for the servers to send Claude Code (a JSON object)")
    p.add_argument("--list", action="store_true", help="say what the scenarios are")
    a = p.parse_args()
    if a.list:
        for name, (title, known, _) in SCENARIOS.items():
            print(f"{name:<22} {title}" + (f"\n{'':<22} known to fail: {known[1]}" if known else ""))
        return 0
    unknown = [s for s in a.scenarios if s not in SCENARIOS]
    missing = [t for t in ("unshare", "tmux", "openssl") if not shutil.which(t)]
    if unknown or missing or not a.claude or not os.path.isfile(a.bascule):
        p.error(f"no scenario named {', '.join(unknown)}" if unknown else f"not installed: {', '.join(missing)}" if missing
                else "no claude found: --claude" if not a.claude else f"no {a.bascule}: cargo build -p bascule, or --bascule")
    if a.keep:
        os.makedirs(a.keep, exist_ok=True)
        a.keep = os.path.abspath(a.keep)
    flags = json.load(open(a.flags)) if a.flags else {}
    claude = os.path.realpath(a.claude)
    with tempfile.TemporaryDirectory() as home:
        version = subprocess.run([claude, "--version"], env={"HOME": home, "PATH": PATH}, text=True, check=True,
                                 stdout=subprocess.PIPE).stdout.split()[0]
    print(f"Claude Code {version}")
    names = sorted((a.scenarios or list(SCENARIOS)) * a.times, key=lambda n: n not in LONG)
    results = []
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        for f in concurrent.futures.as_completed(
                [pool.submit(run, n, claude, version, a.bascule, flags, a.keep) for n in names]):
            r = f.result()
            results.append(r)
            print(f"\n{r['outcome']:<5} {r['name']} ({r['seconds']} s): {r['title']}", flush=True)
            if r["why"]:
                print(f"      {r['why']}")
            if r["outcome"] == "FAIL":
                print("\n".join(f"      {x}" for x in r["trace"].splitlines()), flush=True)
    results.sort(key=lambda r: names.index(r["name"]))
    if a.json:
        with open(a.json, "w") as f:
            json.dump({"claude": version, "scenarios": results}, f, indent=1)
    bad = [r["name"] for r in results if r["outcome"] == "FAIL"]
    print(f"\nClaude Code {version}: " + (f"{len(bad)} of {len(results)} failed: {', '.join(bad)}" if bad else "all well"))
    return 1 if bad else 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--inside"]:
        inside(*sys.argv[2:])
    else:
        sys.exit(main())
