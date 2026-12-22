#!/usr/bin/env python3
"""lacked-a-runner.py <jobs.json>: whether a workflow run ended only because no runner took some of
its jobs (exit code 0), from GitHub's list of its jobs. A job that did anything and failed is not
that: starting it again would hide what is wrong."""
import json
import sys


def lacked(jobs):
    ended = [j for j in jobs if j["conclusion"] not in ("success", "skipped", "neutral")]
    return bool(ended) and all(j["conclusion"] in ("cancelled", "failure") and not j.get("steps") for j in ended)


if __name__ == "__main__":
    said = json.load(open(sys.argv[1]))
    pages = said if isinstance(said, list) else [said]
    jobs = [j for p in pages for j in p["jobs"]]
    for j in jobs:
        print(f"{j['name']}: {j['conclusion']}, {len(j.get('steps') or [])} steps")
    yes = lacked(jobs)
    print("no runner took it: start it again" if yes else "not for lack of a runner")
    sys.exit(not yes)
