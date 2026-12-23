#!/usr/bin/env python3
"""The browser of the lab's accounts: Claude Code starts it with its sign-in page's address (`$BROWSER <address>`),
and the account the page is for signs in and presses Authorize. The page of a `/login` typed in a session is for
nobody: the person chooses (`<lab's folder>/run/person`)."""

import os
import sys
import urllib.error
import urllib.parse
import urllib.request


def authorize(address):
    """What claude.ai does once the person agreed: it sends the browser back to Claude Code with a code."""
    q = {k: v[0] for k, v in urllib.parse.parse_qs(urllib.parse.urlsplit(address).query).items()}
    person = q.get("login_hint") or open(f"{os.path.dirname(os.path.abspath(__file__))}/../run/person").read()
    code = "lab-code-" + person.split("@")[0]
    back = q["redirect_uri"] + "?" + urllib.parse.urlencode({"code": code, "state": q["state"]})

    class Stay(urllib.request.HTTPRedirectHandler):
        redirect_request = lambda *a: None

    try:
        urllib.request.build_opener(Stay).open(back, timeout=20)
    except urllib.error.HTTPError as e:
        if e.code != 302:  # Claude Code sends the browser on to a page that says it is done
            raise


if __name__ == "__main__":
    authorize(sys.argv[1])
