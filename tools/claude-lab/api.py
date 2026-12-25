"""The stand-in for Anthropic's servers: it answers what Claude Code and Claude Bascule's service ask for, for
the lab's made-up accounts, and writes it down.

It answers under the servers' own names (sandbox.py points them to this computer and has both programs trust
its certificate), so they run as they are, with their real addresses.
"""

import gzip
import json
import ssl
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import artifacts

HOSTS = ["api.anthropic.com", "platform.claude.com", "console.anthropic.com", "mcp-proxy.anthropic.com",
         "claude.ai", "claude.com", "downloads.claude.ai", *artifacts.HOSTS]
HOUR, DAY = 3600, 86400


class Account:
    """A made-up account: who it is, its current tokens (a refresh or a sign-in gives new ones and ends the
    old ones) and how much of its usage windows it used."""

    def __init__(self, name, digit, used):
        self.name, self.email, self.serial = name, f"{name}@example.com", 1
        self.over, self.slow = False, 0  # its sign-in is over; the seconds its new tokens take to arrive
        self.retired = None  # an access token the server refuses before its time
        self.cost = 0  # the points of its five hours each answer takes
        self.uuid = f"{digit * 8}-{digit * 4}-4{digit * 3}-8{digit * 3}-{digit * 12}"
        self.org = f"{digit * 8}-{digit * 4}-4{digit * 3}-9{digit * 3}-{digit * 12}"
        self.used = {"five_hour": used, "seven_day": used}
        self.models = {}  # when the week of a model resets, by a word of its name: it is over until then
        self.trouble = None  # what its prompts end with, as `Api.trouble` for every account's
        self.plan = "active"  # its biller's word; any other: every request is refused
        self.resets = {"five_hour": time.time() + 3 * HOUR, "seven_day": time.time() + 4 * DAY}
        self.offers = []  # the resets Anthropic offers it (`offer`)
        self.claims = {}  # the requests that used one: by their id, which one

    def access(self):
        return f"lab-access-{self.name}-{self.serial}"

    def refresh(self):
        return f"lab-refresh-{self.name}-{self.serial}"

    def limit(self, window, resets_in):
        """The account reached this window's limit; the window resets in so many seconds."""
        self.used[window], self.resets[window] = 100, time.time() + resets_in

    def limit_model(self, model, resets_in):
        """The week of one model is over on this account: its other models go on."""
        self.models[model] = time.time() + resets_in

    def model_out(self, model):
        return next((m for m, at in self.models.items() if m in (model or "") and at > time.time()), None)

    def offer(self, clears=("seven_day", "seven_day_overage_included"), left=1, ends_in=5 * DAY, at_limit=False):
        """Anthropic offers it resets of these windows; `at_limit`: they serve once a limit is reached only."""
        self.offers.append({"id": f"lab-offer-{self.name}-{len(self.offers)}", "label": "One reset of the lab's",
                            "resets_total": left, "resets_left": left, "clears": list(clears), "type": "weekly",
                            "use_requires_limit": at_limit, "paused": False, "ends_at": iso(time.time() + ends_in)})

    def offered(self):
        """Its resets, as the quotas give them to Claude Code."""
        full = self.full()
        grants = [g | {"usable_now": g["resets_left"] > 0 and bool(full or not g["use_requires_limit"])} for g in self.offers]
        return {"eligible": bool(grants), "ineligible_reason": None, "at_limit": bool(full), "exhausted": [full] if full else [],
                "next_grant_id": next((g["id"] for g in grants if g["usable_now"]), None), "cooldown_until": None, "grants": grants}

    def use_offer(self, offer, request):
        """One reset for one request, however often it comes. What the real server answers to one it has served is
        not known; Claude Code takes « already used » for the end of its own."""
        if request in self.claims:
            return "already_used"
        g = next((g for g in self.offers if g["id"] == offer), None)
        if not g or not g["resets_left"]:
            return "already_used" if g else "ineligible"
        g["resets_left"], self.claims[request] = g["resets_left"] - 1, offer
        for w in self.used:
            if w in g["clears"]:
                self.used[w] = 0  # its day stays
        if "seven_day_overage_included" in g["clears"]:
            self.models = {}
        return "reset"

    def comes_back(self):
        """Its windows reset now: it has room again."""
        self.resets = dict.fromkeys(self.resets, 0)

    def full(self):
        """The window that refuses requests now, if any (one whose reset passed is empty again)."""
        now = time.time()
        for w, at in self.resets.items():
            if at <= now:
                self.used[w], self.resets[w] = 0, now + (5 * HOUR if w == "five_hour" else 7 * DAY)
        return max((w for w in self.used if self.used[w] >= 100), key=self.resets.get, default=None)

    def headers(self):
        full, p = self.full(), "anthropic-ratelimit-unified-"
        claim = full or "five_hour"
        h = {p + "status": "rejected" if full else "allowed", p + "representative-claim": claim,
             p + "reset": int(self.resets[claim]), p + "overage-status": "rejected",
             p + "overage-disabled-reason": "org_level_disabled"}
        for w, short in (("five_hour", "5h"), ("seven_day", "7d")):
            h |= {f"{p}{short}-utilization": self.used[w] / 100, f"{p}{short}-reset": int(self.resets[w]),
                  f"{p}{short}-status": "rejected" if self.used[w] >= 100 else "allowed"}
        return h

    def model_headers(self, model):
        at, p = int(self.models[model]), "anthropic-ratelimit-unified-"
        return self.headers() | {p + "status": "rejected", p + "representative-claim": "seven_day_overage_included",
                                 p + "reset": at, p + "7d_oi-utilization": 1.0, p + "7d_oi-reset": at,
                                 p + "7d_oi-status": "rejected"}

    def usage(self):
        self.full()
        weeks = [{"kind": "weekly_scoped", "group": "weekly", "percent": 100, "severity": "critical", "is_active": True,
                  "resets_at": iso(at), "scope": {"model": {"id": None, "display_name": m.capitalize()}, "surface": None}}
                 for m, at in self.models.items() if at > time.time()]
        return {w: {"utilization": float(self.used[w]), "resets_at": iso(self.resets[w])} for w in self.used} | {"limits": weeks}

    def profile(self):
        return {"account": {"uuid": self.uuid, "email": self.email, "display_name": self.name, "full_name": self.name,
                            "has_claude_max": True, "has_claude_pro": False, "created_at": "2026-01-01T00:00:00Z"},
                "organization": {"uuid": self.org, "name": self.name, "organization_type": "claude_max",
                                 "rate_limit_tier": "default_claude_max_20x", "has_extra_usage_enabled": False,
                                 "billing_type": "stripe_subscription", "subscription_status": self.plan}}


def iso(t):
    return datetime.fromtimestamp(t, timezone.utc).isoformat()


class Api:
    """The server, on this computer's port 443. `calls` keeps every request; `say` takes a line for each that
    a reader of the trace needs. `flags` are the server's flags for Claude Code. `acts`: the tool the model uses
    when a prompt holds this text, (its name, its input); it answers once it has the tool's result."""

    def __init__(self, accounts, flags, cert, key, say):
        self.accounts, self.flags, self.say = accounts, flags, say
        self.artifacts, self.acts = artifacts.Artifacts(say), {}
        self.calls, self.lock = [], threading.Lock()
        # What a scenario can have the Messages API do: fail (`overloaded`, `broken`: 500, `expired`: 401, `cut`: no
        # network), refuse a conversation for good (`refused`: 400, `filtered`: in the middle of the answer), refuse for a moment though no limit is
        # reached (`throttled`), take its time (seconds), start so many agents in its next answer (on
        # another model than the session's: `agents_model`), or take the
        # account each session worked with 30 s ago for its own, as Claude Code does with macOS's keychain.
        self.trouble, self.slow, self.agents, self.keeps = None, 0, 0, 0
        self.agents_model = None
        self.tokens = 10  # what each answer says that the conversation takes
        # How many tokens of a conversation are written to the cache of an account that has not read it yet.
        self.whole, self.read = 0, set()
        self.thinks = 0  # the seconds each answer thinks first, with no word of it
        self.busy = None  # a word of the prompts that every model but `sonnet` is too busy for
        self.kept = {}
        # How the next requests to use an offered reset end, one after the other: `lost` (it is used, the answer
        # never comes), `held` (the same, and the connection stays open), `down` (500, it is not used).
        self.claims = []
        api = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            log_message = lambda *a: None
            do_GET = do_HEAD = do_POST = do_PUT = do_PATCH = do_DELETE = lambda self: api.answer(self)

        http = ThreadingHTTPServer(("127.0.0.1", 443), Handler)
        http.daemon_threads, http.handle_error = True, lambda *a: None
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        http.socket = tls.wrap_socket(http.socket, server_side=True, do_handshake_on_connect=False)
        threading.Thread(target=http.serve_forever, daemon=True).start()

    def resets(self):
        """The requests to use an offered reset."""
        with self.lock:
            return [c for c in self.calls if c["kind"] == "claim"]

    def prompts(self, text, account=None, ok=None):
        """The requests of a session's own work whose new message holds `text`."""
        with self.lock:
            return [c for c in self.calls if c["kind"] == "prompt" and text in c["text"]
                    and account in (None, c["account"]) and ok in (None, c["status"] == 200)]

    # ---- requests ----------------------------------------------------------------------------------

    def answer(self, h):
        raw = h.rfile.read(int(h.headers.get("content-length") or 0))
        try:
            body = json.loads(gzip.decompress(raw) if h.headers.get("content-encoding") == "gzip" else raw or b"{}")
        except (ValueError, OSError):
            body = {}
        host, path = (h.headers.get("host") or "").split(":")[0], h.path.split("?")[0]
        token = (h.headers.get("authorization") or "").removeprefix("Bearer ")
        account = next((a for a in self.accounts if a.access() == token and not a.over and token != a.retired), None)
        call = {"at": time.time(), "kind": "other", "method": h.command, "host": host, "path": path,
                "account": account and account.name, "status": 0, "text": ""}
        with self.lock:
            self.calls.append(call)
        try:
            self.route(h, call, body, account)
        except OSError:
            pass  # the program hung up

    def route(self, h, call, body, account):
        if self.trouble == "cut" and call["path"] != "/v1/messages":  # no network, for the service's reads either
            h.close_connection = True
            return
        if given := self.artifacts.answer(call["method"], call["host"], call["path"], account, body):
            return self.send(h, call, *given)
        path = call["path"] if call["host"] in ("api.anthropic.com", "platform.claude.com") else None
        if path and path.startswith("/api/organizations/") and path.endswith("/reset_rate_limits"):
            return self.claim(h, call, body, account)
        if path == "/v1/messages":
            return self.messages(h, call, body, account)
        if path == "/v1/oauth/token":
            return self.token(h, call, body)
        if path and path.startswith("/api/eval"):
            # The server's flags: Claude Code asks for them as it starts and keeps them in its global config.
            return self.send(h, call, 200, {"features": {k: {"defaultValue": v} for k, v in self.flags.items()}})
        if path in ("/api/oauth/usage", "/api/oauth/profile"):
            if not account:
                return self.send(h, call, 401, error("authentication_error", "invalid bearer token"))
            if path.endswith("profile"):
                return self.send(h, call, 200, account.profile())
            # Claude Code asks with `at_wall=1` once a limit is reached; the other clients get none.
            asked = any(q in h.path for q in ("cedar_ember=1", "at_wall=1")) and "claude-cli/" in h.headers.get("user-agent", "")
            offered = {"cedar_ember": account.offered()} if asked and account.offers else {}
            return self.send(h, call, 200, account.usage() | offered)
        if path == "/v1/mcp_servers" and not account:
            return self.send(h, call, 401, error("authentication_error", "invalid bearer token"))
        fixed = {"/api/hello": {}, "/api/claude_cli/bootstrap": {}, "/api/event_logging/v2/batch": {},
                 "/v1/mcp_servers": {"data": [], "has_more": False}, "/v1/messages/count_tokens": {"input_tokens": 9}}
        if path in fixed:
            return self.send(h, call, 200, fixed[path])
        self.send(h, call, 404, error("not_found_error", "the lab does not know this address"))

    def send(self, h, call, code, value, headers=None):
        call["status"] = code
        page = isinstance(value, str)
        data = b"" if value is None else value.encode() if page else json.dumps(value).encode()
        kind = "text/html" if page else "application/json"
        h.send_response(code)
        for k, v in {"content-type": kind, "content-length": len(data), **(headers or {})}.items():
            h.send_header(k, str(v))
        h.end_headers()
        if h.command != "HEAD":
            h.wfile.write(data)

    def messages(self, h, call, body, account):
        """The Messages API: a short answer that names the account, or the refusal of one at its limit."""
        call["text"] = said(body.get("messages") or [])
        call["told"] = said(body.get("messages") or [], whole=True)
        # A session's own work goes out with its tools; a title or a probe of the quota has none.
        call["kind"] = "prompt" if body.get("tools") else "aside"
        say = lambda what: call["kind"] == "prompt" and self.say(f"« {short(call['text'])} » → {what}")
        if not account:
            say("401, no valid sign-in")
            return self.send(h, call, 401, error("authentication_error", "invalid bearer token"))
        if self.keeps:
            session = str((body.get("metadata") or {}).get("user_id"))
            if time.time() - self.kept.get(session, (None, 0))[1] > self.keeps:
                self.kept[session] = account, time.time()
            account = self.kept[session][0]
            call["account"] = account.name
        if account.plan != "active":
            time.sleep(self.slow / 2)
            say(f"403, the plan of {account.name} is {account.plan}")
            refusal = error("permission_error", "OAuth authentication is currently not allowed for this organization.")
            refusal["error"]["details"] = {"error_visibility": "user_facing", "error_code": "oauth_not_allowed_for_organization"}
            return self.send(h, call, 403, refusal)
        trouble = self.trouble or account.trouble
        if self.busy and self.busy in call["text"] and "sonnet" not in str(body.get("model")):
            trouble = "overloaded"
        if trouble:
            say(trouble)
        if trouble == "overloaded":
            return self.send(h, call, 529, error("overloaded_error", "Overloaded"))
        if trouble == "broken":
            return self.send(h, call, 500, error("api_error", "Internal server error"))
        if trouble == "expired":
            return self.send(h, call, 401, error("authentication_error", "OAuth token has expired."))
        if trouble == "refused":
            words = "messages.1.content.0: Invalid `signature` in `thinking` block"
            return self.send(h, call, 400, error("invalid_request_error", words))
        if trouble == "cut":  # no network: the connection ends with no answer
            call["status"], h.close_connection = 0, True
            return
        if trouble == "throttled":
            return self.send(h, call, 429, error("rate_limit_error", "Rate limited. Please try again later."),
                             {"x-should-retry": "false"})
        if call["kind"] == "prompt":
            time.sleep(self.slow)
            if self.trouble == "cut":  # it went while this one was answered
                say("cut in the middle")
                h.close_connection = True
                return
        full = account.full()
        if full:
            say(f"429, {account.name} is out ({full})")
            refusal = error("rate_limit_error", "This request would exceed your account's rate limit.")
            return self.send(h, call, 429, refusal,
                             {**account.headers(), "retry-after": 3600, "x-should-retry": "false"})
        out = account.model_out(body.get("model"))
        if out:
            say(f"429, the week of {out} is over on {account.name}")
            refusal = error("rate_limit_error", "This request would exceed your account's rate limit.")
            return self.send(h, call, 429, refusal,
                             {**account.model_headers(out), "retry-after": 3600, "x-should-retry": "false"})
        account.used["five_hour"] = min(100, account.used["five_hour"] + account.cost)
        starts, self.agents = (self.agents, 0) if call["kind"] == "prompt" else (0, self.agents)
        say(f"answered on {account.name}" + (f", with {starts} agents" if starts else ""))
        text = call["answer"] = f"Answer {len(self.calls)}, on account {account.name}."
        reader = account.name, str((body.get("metadata") or {}).get("user_id"))
        new = call["kind"] == "prompt" and reader not in self.read
        if new:
            self.read.add(reader)
        message = {"id": f"msg_{time.time_ns()}", "type": "message", "role": "assistant", "model": body.get("model"),
                   "content": [], "stop_reason": None, "stop_sequence": None,
                   "usage": {"input_tokens": self.tokens, "output_tokens": 1, "cache_read_input_tokens": 0,
                             "cache_creation_input_tokens": self.whole if new else 0}}
        if not body.get("stream"):
            done = {**message, "content": [{"type": "text", "text": text}], "stop_reason": "end_turn"}
            return self.send(h, call, 200, done, account.headers())
        h.send_response(200)
        for k, v in {"content-type": "text/event-stream", "connection": "close", **account.headers()}.items():
            h.send_header(k, str(v))
        h.end_headers()
        blocks = [({"type": "text", "text": ""}, {"type": "text_delta", "text": text})]
        thinks = self.thinks if call["kind"] == "prompt" else 0
        if thinks:
            blocks.insert(0, ({"type": "thinking", "thinking": "", "signature": ""}, {"type": "signature_delta", "signature": "c2lnbmVk"}))
        work = {"model": self.agents_model} if self.agents_model else {}
        used = [("Agent", {"description": f"part {n}", "prompt": f"Agent work number {n}.", **work}) for n in range(starts)]
        used += [act for asked, act in self.acts.items() if call["kind"] == "prompt" and asked in call["text"]]
        for n, (tool, given) in enumerate(used):
            blocks.append(({"type": "tool_use", "id": f"toolu_{time.time_ns()}{n}", "name": tool, "input": {}},
                           {"type": "input_json_delta", "partial_json": json.dumps(given)}))
        parts = [part for n, (block, delta) in enumerate(blocks) for part in (
            ("content_block_start", {"index": n, "content_block": block}),
            ("content_block_delta", {"index": n, "delta": delta}),
            ("content_block_stop", {"index": n}))]
        why = {"stop_reason": "tool_use" if used else "end_turn", "stop_sequence": None}
        events = [
            ("message_start", {"message": message}),
            *parts,
            ("message_delta", {"delta": why, "usage": {"output_tokens": 3}}),
            ("message_stop", {}),
        ]
        blocked = trouble == "filtered" and call["kind"] == "prompt"
        if blocked:  # the answer has begun: the error has no status
            words = "Output blocked by content filtering policy"
            events[3:] = [("error", {"error": {"type": "invalid_request_error", "message": words}})]
        for n, (kind, data) in enumerate(events):
            if thinks and n == 2:  # its thinking has begun
                time.sleep(thinks)
            h.wfile.write(f"event: {kind}\ndata: {json.dumps({**data, 'type': kind})}\n\n".encode())
        h.close_connection = True
        call["status"] = 400 if blocked else 200

    def claim(self, h, call, body, account):
        """An offered reset is used (Claude Code's `/limit-reset`, and Claude Bascule)."""
        call["kind"], call["body"] = "claim", body
        call["headers"] = {k: h.headers.get(k) for k in ("content-type", "anthropic-beta", "user-agent")}
        if not account or f"/{account.org}/" not in call["path"]:
            return self.send(h, call, 403, error("permission_error", "not a member of this organization"))
        how = self.claims.pop(0) if self.claims else None
        result = account.use_offer(body.get("grant_id"), body.get("request_id")) if how != "down" else None
        self.say(f"a reset of {account.name} is asked for → {result or '500'}{f', the answer is {how}' if how in ('lost', 'held') else ''}")
        if how == "down":
            return self.send(h, call, 500, error("api_error", "Internal server error"))
        if how == "held":
            time.sleep(60)
        if how:
            call["status"], h.close_connection = 0, True
            return
        self.send(h, call, 200, {"result": result})

    def token(self, h, call, body):
        """OAuth: a sign-in (the code names its account, browser.py) or a refresh, each with new tokens. A
        sign-in that is over is refused."""
        grant = body.get("grant_type")
        if grant == "authorization_code":
            account = next((a for a in self.accounts if body.get("code") == f"lab-code-{a.name}"), None)
        else:
            account = next((a for a in self.accounts if body.get("refresh_token") == a.refresh() and not a.over), None)
        if not account:
            self.say(f"a sign-in is refused ({grant})")
            return self.send(h, call, 400, {"error": "invalid_grant", "error_description": "Refresh token expired"})
        account.serial, account.over = account.serial + 1, False
        self.say(f"new tokens for {account.name} ({grant})")
        time.sleep(account.slow)
        self.send(h, call, 200, {
            "token_type": "Bearer", "access_token": account.access(), "refresh_token": account.refresh(),
            "expires_in": 8 * HOUR, "refresh_token_expires_in": 30 * DAY,
            "scope": "user:inference user:profile user:sessions:claude_code user:mcp_servers",
            "account": {"uuid": account.uuid, "email_address": account.email},
            "organization": {"uuid": account.org, "name": account.name}})


def said(messages, whole=False):
    """What the user said since the model last answered; `whole`: with the reminders Claude Code adds and the tools'
    results."""
    new = []
    for m in messages:
        new = [] if m.get("role") == "assistant" else [*new, m]
    parts = []
    for m in (m for m in new if m.get("role") == "user"):
        content = m.get("content")
        blocks = [{"text": content}] if isinstance(content, str) else content or []
        parts += [b.get("text") or "" for b in blocks if isinstance(b, dict)]
        parts += [json.dumps(b["content"]) for b in blocks if whole and isinstance(b, dict) and b.get("content")]
    return "\n".join(p for p in parts if p and (whole or not p.startswith("<system-reminder>")))


def short(text):
    text = " / ".join(text.split("\n"))
    return text if len(text) <= 90 else "…" + text[-89:]  # the newest is last


def error(kind, message):
    return {"type": "error", "error": {"type": kind, "message": message}, "request_id": "req_lab"}
