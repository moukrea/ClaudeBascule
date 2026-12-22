#!/usr/bin/env python3
"""Say in the repository's issues what the lab found with new Claude Code versions: one issue is open for as
long as something fails, and is closed once everything gets through.

    report.py RESULTS VERSION…

RESULTS holds a folder per version, `result-<version>/lab.json` (lab.py --json); a version without one did not
get through the lab at all. Run by .github/workflows/claude-code.yml, with `gh` signed in as the workflow
(GH_TOKEN, GH_REPO) and RUN, the run's address.
"""

import json
import os
import subprocess
import sys

ROOM = 60_000  # an issue takes 65,536 characters


def gh(*args, text=None):
    return subprocess.run(["gh", *args], input=text, text=True, check=True, stdout=subprocess.PIPE).stdout


def failures(folder, version):
    """What failed with this version: scenarios, or the lab itself."""
    try:
        with open(f"{folder}/result-{version}/lab.json") as f:
            return [s for s in json.load(f)["scenarios"] if s["outcome"] == "FAIL"]
    except FileNotFoundError:
        return [{"name": "the lab itself", "title": "it did not run to its end", "why": "The run's log says why.", "trace": ""}]


def mark(version, failed):
    return f"<!-- claude-lab {version}: {', '.join(s['name'] for s in failed)} -->"


def text(version, failed, run):
    """A report: what failed, then as much of each trace's end as there is room for."""
    command = " ".join(["tools/claude-lab/lab.py", *(s["name"] for s in failed if " " not in s["name"])])
    head = [mark(version, failed), f"With **Claude Code {version}** ([run]({run})):", "",
            *(f"- **{s['name']}**: {s['title']}\n\n  ````text\n  {s['why'][:900].replace(chr(10), chr(10) + '  ')}\n  ````"
              for s in failed), "",
            f"To see it: `npm install --global @anthropic-ai/claude-code@{version}`, then `{command}` (docs/internals.md,"
            " « The lab »)."]
    room = (ROOM - len("\n".join(head))) // len(failed) - 200
    return "\n".join(head + [f"\n<details><summary>{s['name']}</summary>\n\n````text\n{s['trace'][-room:]}\n````\n\n</details>"
                             for s in failed if s["trace"]])


def main(folder, *versions):
    run = os.environ.get("RUN", "")
    failed = {v: f for v in versions if (f := failures(folder, v))}
    # Its own issue only: anybody can write the same words in theirs.
    mine = json.loads(gh("api", "repos/{owner}/{repo}/issues?state=open&creator=github-actions[bot]&per_page=100"))
    issue = next((i for i in mine if "<!-- claude-lab" in (i["body"] or "")), None)
    if issue and not failed:
        gh("issue", "close", str(issue["number"]), "--comment", f"Claude Code {', '.join(versions)}: all well ([run]({run})).")
    said = ""
    if issue:
        comments = gh("api", "repos/{owner}/{repo}/issues/" + f"{issue['number']}/comments?per_page=100")
        said = "\n".join([issue["body"], *(c["body"] or "" for c in json.loads(comments))])
    for version, scenarios in failed.items():
        body = text(version, scenarios, run)
        if mark(version, scenarios) in said:
            continue  # said already: the same scenarios fail with the same version
        if issue:
            gh("issue", "comment", str(issue["number"]), "--body-file", "-", text=body)
        else:
            url = gh("issue", "create", "--title", f"Claude Code {version} breaks something Claude Bascule relies on",
                     "--body-file", "-", text=body)
            issue = {"number": url.strip().rsplit("/", 1)[-1]}


if __name__ == "__main__":
    main(*sys.argv[1:])
