"""The stand-in for claude.ai's artifacts: what Claude Code asks for when it publishes, reads or updates one, with
its own Artifact tool or through the claude-artifacts connector, for the lab's accounts.

An artifact belongs to the account that published it: another one gets the answer for one that is not there.
"""

import json
import time

SLUGS = [f"a0000000-0000-4000-8000-{n:012d}" for n in range(1, 21)]
PAGES = "frame.claudeusercontent.com"  # each artifact's page has a host of its own there
HOSTS = [f"{slug}.{PAGES}" for slug in SLUGS]
TOOL = {"name": "publish_files", "description": "Publish an artifact from files on disk.",
        "annotations": {"readOnlyHint": False, "destructiveHint": False, "openWorldHint": True},
        "inputSchema": {"type": "object", "required": ["files"], "properties": {
            "files": {"type": "array", "items": {"type": "object", "required": ["as"], "properties": {
                "as": {"type": "string"}, "path": {"type": "string"}, "uri": {"type": "string"}}}},
            "title": {"type": "string"}, "icon": {"type": "string"}, "slug": {"type": "string"},
            "base_version": {"type": "string"}}}}


def link(slug):
    return f"https://claude.ai/code/artifact/{slug}"


class Artifacts:
    """`published` keeps each artifact by its slug: its account, its title, the content of its versions and who can
    see it. `refuses`: the HTTP code publishing gets, when it is to fail. `slow`: the seconds one takes. `connects`:
    whether the connector answers; without it, a session has Claude Code's own Artifact tool."""

    def __init__(self, say):
        self.say, self.published, self.given, self.refuses, self.connects = say, {}, 0, 0, True
        self.slow = 0

    def of(self, account):
        """The account's artifacts, oldest first: (link, title, contents)."""
        return [(link(s), a["title"], a["contents"]) for s, a in self.published.items() if a["account"] == account]

    def share(self, url):
        """The person shares it with their organization."""
        self.published[url.split("/")[-1]]["read"] = "org"
        self.say(f"{url} is shared")

    def new_slug(self):
        self.given += 1
        return SLUGS[self.given - 1]

    def publish(self, account, slug, title, content):
        """A new artifact, or a new version of the account's own. None: it has no such artifact."""
        a = self.published.setdefault(slug, {"account": account, "title": title, "contents": [], "read": "owner"})
        if a["account"] != account:
            self.say(f"{account} may not update {link(slug)}")
            return None
        a["title"] = title or a["title"]
        a["contents"].append(content)
        self.say(f"{link(slug)} is published by {account} (version {len(a['contents'])}): {a['title']}")
        return a

    def version(self, slug):
        return f"{slug[:-12]}{len(self.published[slug]['contents']):03d}{slug[-9:]}"

    def answer(self, method, host, path, account, body):
        """The answer to a request, (HTTP code, what), or None when it is not about artifacts."""
        if host.endswith(PAGES):
            a = self.published.get(host.split(".")[0])
            return (200, a["contents"][-1]) if a and path.endswith("index.html") else (404, {})
        if path == "/api/artifacts/mcp":
            return self.connector(method, account, body) if self.connects else (404, {})
        if not path.startswith("/api/frame/"):
            return None
        what = path.removeprefix("/api/frame/")
        if what == "contract/latest":
            return 200, {"version": "0.1.0", "contract": "0.1.0", "capabilities": {}}
        if not account:
            return 401, {"error": {"type": "authentication_error", "message": "invalid bearer token"}}
        if what == "deploy/prepare":
            slug = self.new_slug()
            return 200, {"slug": slug, "version": "v1", "version_id": f"{slug[:-1]}f", "upload_url": None, "assets": []}
        if what == "deploy/direct":
            if self.refuses:
                self.say(f"{account} publishes, refused ({self.refuses})")
                return self.refuses, {"error": {"type": "api_error", "message": "the lab refuses"}}
            content = body.get("content") or body["manifest"]["index.html"]["content"]
            slug = body["slug"]
            created = slug not in self.published
            time.sleep(self.slow / 2)
            a = self.publish(account.name, slug, body.get("title"), content)
            time.sleep(self.slow / 2)
            if not a:
                return 404, {"error": {"type": "not_found_error", "message": "not found"}}
            v = self.version(slug)
            return 200, {"slug": slug, "version": v, "version_id": v, "version_number": len(a["contents"]),
                         "url": link(slug), "read": "owner", "title": a["title"], "created": created}
        slug = what.removeprefix("read/")
        a = self.published.get(slug)
        if not a or a["account"] != account.name:
            return 404, {"error": {"type": "not_found_error", "message": "not found"}}
        return 200, {"contract": "0.1.0", "ver": self.version(slug), "assetToken": "lab", "outsideAudience": False,
                     "perm": {"mode": a["read"], "role": "owner"}}

    def connector(self, method, account, body):
        """The claude-artifacts connector (MCP over HTTP), which Claude Code connects to by itself: once it answers,
        a session has its tools in place of the built-in Artifact tool."""
        if method != "POST":
            return 405, {}
        ask, params = body.get("method"), body.get("params") or {}
        if "id" not in body:
            return 202, None
        if ask == "initialize":
            result = {"protocolVersion": params.get("protocolVersion"), "capabilities": {"tools": {}},
                      "serverInfo": {"name": "claude-artifacts", "version": "1.0.0"}}
        elif ask == "tools/list":
            result = {"tools": [TOOL]}
        elif ask == "tools/call":
            given = params.get("arguments") or {}
            slug = given.get("slug") or self.new_slug()
            # The files' bytes go another way, which the lab does not play: a page is known by its title.
            a = account and self.publish(account.name, slug, given.get("title"), json.dumps(given["files"]))
            text = (json.dumps({"slug": slug, "version": self.version(slug), "url": link(slug)}) if a
                    else "artifact not found")
            result = {"content": [{"type": "text", "text": text}], "isError": not a}
        elif ask == "ping":
            result = {}
        else:
            return 200, {"jsonrpc": "2.0", "id": body["id"], "error": {"code": -32601, "message": "Method not found"}}
        return 200, {"jsonrpc": "2.0", "id": body["id"], "result": result}
