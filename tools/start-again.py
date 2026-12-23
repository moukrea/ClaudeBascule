#!/usr/bin/env python3
"""start-again.py <jobs.json> <attempt>: whether starting a workflow run again can help (exit code 0),
from GitHub's list of its jobs. It can when no runner took some of its jobs, or, once, when the only
thing that failed is the trial of a release's packages. Any other job that did something and failed
found something: starting it again would hide it."""
import json
import sys


def why(jobs, attempt):
    ended = [j for j in jobs if j["conclusion"] not in ("success", "skipped", "neutral")]
    failed = [j for j in ended if j.get("steps")]
    if ended and not failed and all(j["conclusion"] in ("cancelled", "failure") for j in ended):
        return "no runner took it"
    if failed and attempt == 1 and all(j["conclusion"] == "failure" and j["name"].startswith("Try it") for j in failed):
        return "the packages get a second try"
    return None


if __name__ == "__main__":
    said = json.load(open(sys.argv[1]))
    pages = said if isinstance(said, list) else [said]
    jobs = [j for p in pages for j in p["jobs"]]
    for j in jobs:
        print(f"{j['name']}: {j['conclusion']}, {len(j.get('steps') or [])} steps")
    reason = why(jobs, int(sys.argv[2]))
    print(f"start it again: {reason}" if reason else "starting it again would not help")
    sys.exit(not reason)
