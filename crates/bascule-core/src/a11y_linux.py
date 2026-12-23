# Claude Bascule: drive the Claude in Chrome extension through the desktop's accessibility bus
# (AT-SPI), like a screen reader does: sign it out, in, and approve claude.ai's consent.
# Plain D-Bus calls through Gio: libatspi loads a whole application's tree into its cache first,
# which hangs on a browser with many tabs. Only the pages concerned are walked here.
#   python3 -I - probe          -> {"chrome": bool, "content": bool}
#   python3 -I - bus            -> {"chrome": bool}: a browser is on the bus (its application only,
#                                  never its tree)
#   python3 -I - look <email>   -> {"who": "mine"|"other"|"unnamed"|"out"|null, "error": str|null}: whom Claude in
#                                  Chrome is signed in with; nothing in it is signed out
#   python3 -I - resign <email> [login-seconds] [out|stay] -> {"stage": ...} lines, then {"ok": bool, "error": str|null,
#                                  "followed": bool}: it went there by itself, following claude.ai; "stay": it
#                                  may not be signed out for that
#   python3 -I - authorize <email> -> {"ok": bool, "error": str|null}: Claude Code's consent page (a
#                                  sign-in renewal, opened by Claude Bascule) approved for <email>
# The same steps as a11y_flow.rs (Windows, macOS). Tests point the pages at fixtures with
# BASCULE_A11Y_OPTIONS and BASCULE_A11Y_CLAUDE, and keep to their browser with BASCULE_A11Y_PIDS
# and BASCULE_BROWSER_ARGS.
import json, os, re, subprocess, sys, time

try:
    from gi.repository import Gio, GLib
except Exception as e:  # no GLib bindings for Python on this system
    print(json.dumps({"chrome": None, "content": False, "ok": False, "error": "no GLib bindings for Python: %s" % e}))
    sys.exit(0)

CIC = "fcoeoabgfenejglbffodgkkbkcdhcgfn"
CIC_CLIENT = "dae2cad8-15c5-43d2-9046-fcaecc135fa4"
CC_CLIENT = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"  # Claude Code's (claude auth login, 2.1.352)
LOGOUT = {"Abmelden", "Cerrar sesión", "Esci", "Keluar", "Log out", "Sair", "Se déconnecter", "लॉग आउट करें", "ログアウト", "로그아웃"}
SIGNIN = {"Accedi", "Anmelden", "Fazer login", "Iniciar sesión", "Log in", "Masuk", "Se connecter", "लॉग इन करें", "ログイン", "로그인"}
CONTINUE = {"Weiter", "Continue", "Continuar", "Continuer", "जारी रखें", "Lanjutkan", "Continua", "続ける", "계속"}
# Signed out along with claude.ai, which it follows (its i18n id Q6DdancLr/).
SITE_SIGNIN = {"Auf claude.ai anmelden", "Sign in on claude.ai", "Inicia sesión en claude.ai", "Iniciar sesión en claude.ai", "Connectez-vous sur claude.ai", "claude.ai पर साइन इन करें", "Masuk di claude.ai", "Accedi su claude.ai", "claude.aiでサインイン", "claude.ai에서 로그인", "Entrar em claude.ai"}
APPROVE = {"Autoriser", "Authorize", "Allow", "Autorisieren", "Zulassen", "Autorizar", "Permitir", "Autorizza", "Consenti", "Izinkan", "許可", "허용", "अनुमति दें"}
BROWSERS = ("Chrome", "Chromium", "Brave", "Edge", "Vivaldi")
DOCUMENTS = ("document web", "document frame")
BUTTONS = ("push button", "button")
# Buttons that open a menu (aria-haspopup), and menu items.
MENU_BUTTONS = ("push button menu",)
MENU_ITEMS = ("menu item",)
STATE_EXPANDABLE, STATE_HAS_POPUP = 9, 42
OPTIONS = os.environ.get("BASCULE_A11Y_OPTIONS") or "chrome-extension://%s/options.html" % CIC
CLAUDE = os.environ.get("BASCULE_A11Y_CLAUDE") or "https://claude.ai"
# The `state` of the Claude Code sign-in under way: another consent page left open is not ours.
STATE = os.environ.get("BASCULE_A11Y_STATE")
PIDS = {int(p) for p in os.environ.get("BASCULE_A11Y_PIDS", "").split(",") if p}
ROOT = "/org/a11y/atspi/accessible/root"
FOLLOW = 6  # how long Claude in Chrome has to go to claude.ai's account by itself
CHANGES = 35  # and how long its page may show nobody meanwhile: its own silent sign-in has 30 s
ACC = "org.a11y.atspi.Accessible"
T = 3000  # milliseconds per call
DEBUG = bool(os.environ.get("BASCULE_A11Y_DEBUG"))


def debug(*a):
    if DEBUG:
        print("a11y:", *a, file=sys.stderr, flush=True)

_conn = None


def conn():
    global _conn
    if _conn is None:
        s = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        addr = s.call_sync("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", None,
                           GLib.VariantType("(s)"), 0, T, None).unpack()[0]
        flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        _conn = Gio.DBusConnection.new_for_address_sync(addr, flags, None, None)
    return _conn


def call(node, iface, method, args=None, rtype=None):
    try:
        r = conn().call_sync(node[0], node[1], iface, method, args,
                             GLib.VariantType(rtype) if rtype else None, 0, T, None)
        return r.unpack() if r is not None else None
    except Exception:
        return None


def name(node):
    r = call(node, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (ACC, "Name")), "(v)")
    return (r[0] if r else None) or ""


def children(node):
    r = call(node, ACC, "GetChildren", None, "(a(so))")
    return [tuple(c) for c in r[0]] if r else []


def many(reqs):
    # Several calls at once (one round trip each would make a big browser slow to walk).
    out = [None] * len(reqs)
    if not reqs:
        return out
    loop, left = GLib.MainLoop(), [len(reqs)]

    def done(c, res, i):
        try:
            out[i] = c.call_finish(res).unpack()
        except Exception:
            pass
        left[0] -= 1
        if left[0] == 0:
            loop.quit()

    for i, (node, iface, method, args, rtype) in enumerate(reqs):
        conn().call(node[0], node[1], iface, method, args, GLib.VariantType(rtype) if rtype else None,
                    0, T, None, done, i)
    guard = GLib.timeout_add(T + 1000, loop.quit)
    loop.run()
    if left[0] == 0:  # else the guard fired, and is gone
        GLib.source_remove(guard)
    return out


def walk(roots, visit, labels=True, budget=8000):
    # Breadth first, one batch of calls per level: visit(node, role, name, text, path) -> "stop",
    # "skip" (do not go below this node) or None. `path` (child indexes from the root) sorts nodes
    # in document order. Names and texts are only read when `labels`.
    level, n = [(x, (i,)) for i, x in enumerate(roots)], 0
    while level and n < budget:
        n += len(level)
        nodes = [x for x, _ in level]
        roles = many([(x, ACC, "GetRoleName", None, "(s)") for x in nodes])
        none = [None] * len(level)
        names = many([(x, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (ACC, "Name")), "(v)") for x in nodes]) if labels else none
        texts = many([(x, "org.a11y.atspi.Text", "GetText", GLib.Variant("(ii)", (0, -1)), "(s)") for x in nodes]) if labels else none
        expand = []
        for (x, path), r, nm, tx in zip(level, roles, names, texts):
            v = visit(x, r[0] if r else "", (nm[0] if nm else None) or "", tx[0] if tx else "", path)
            if v == "stop":
                return
            if v != "skip":
                expand.append((x, path))
        kids = many([(x, ACC, "GetChildren", None, "(a(so))") for x, _ in expand])
        level = [(tuple(c), path + (i,)) for (_, path), k in zip(expand, kids) if k for i, c in enumerate(k[0])]


def pid_of(app):
    try:
        return conn().call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                                "GetConnectionUnixProcessID", GLib.Variant("(s)", (app[0],)),
                                GLib.VariantType("(u)"), 0, T, None).unpack()[0]
    except Exception:
        return None


def browsers():
    apps = [c for c in children(("org.a11y.atspi.Registry", ROOT)) if any(b in name(c) for b in BROWSERS)]
    return [a for a in apps if pid_of(a) in PIDS] if PIDS else apps


# Browser interface parts that hold no page (not walked into).
LEAVES = {"push button", "button", "toggle button", "notification", "page tab", "page tab list",
          "tool bar", "static", "label", "separator", "slider", "entry", "menu", "menu bar",
          "menu item", "check box", "radio button", "combo box", "image", "icon", "link", "alert",
          "status bar", "progress bar", "tool tip", "text", "list", "list item", "spin button"}


def documents():
    # The pages shown (one per window, plus extension views), without walking into any of them.
    docs = []

    def visit(node, r, nm, tx, path):
        if r in DOCUMENTS:
            docs.append(node)
            return "skip"
        return "skip" if r in LEAVES else None

    walk([(a[0], ROOT) for a in browsers()], visit, labels=False)
    uris = many([(d, "org.a11y.atspi.Document", "GetAttributeValue", GLib.Variant("(s)", ("URI",)), "(s)") for d in docs])
    out = [(d, (u[0] if u else "")) for d, u in zip(docs, uris)]
    debug("pages", [u for _, u in out])
    return out


def is_options(u):
    return u.startswith(OPTIONS)


def is_consent(u):
    # Claude in Chrome's sign-in page on claude.ai (its client id is in the address).
    return u.startswith(CLAUDE + "/oauth/authorize") and (CIC_CLIENT in u or "client_id" not in u)


def is_code_consent(u):
    # Claude Code's consent page on claude.ai, for the sign-in under way: the very page, asked by Claude
    # Code itself (another client can name it elsewhere in its address).
    page, _, query = u.partition("#")[0].partition("?")
    q = dict(p.partition("=")[::2] for p in reversed(query.split("&")))
    return page == CLAUDE + "/oauth/authorize" and q.get("client_id") == CC_CLIENT and STATE in (None, q.get("state"))


ADDRESS = re.compile(r"[a-z0-9._%+'-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+")


def look(doc, labels, email):
    # `scan`, and whether the page shows other addresses than `email`: whole ones, `anne-bob@x.io`
    # is not `bob@x.io`.
    found = {"button": None, "named": False, "other": False}
    odd = not ADDRESS.fullmatch(email)

    def visit(node, r, nm, tx, path):
        if found["button"] is None and r in BUTTONS and nm.strip() in labels:
            found["button"] = node
        text = (nm + " " + tx).lower()
        shown = [a.strip(".-'") for a in ADDRESS.findall(text)]
        if email in shown or (odd and email in text):
            found["named"] = True
        elif shown:
            found["other"] = True
        return "stop" if found["button"] and found["named"] else None

    walk([doc], visit)
    return found["button"], found["named"], found["other"]


def scan(doc, labels, email=None, roles=BUTTONS):
    # A control among `labels` (of `roles`) in the page, and whether the page shows `email`.
    found = {"button": None, "named": email is None}

    def visit(node, r, nm, tx, path):
        if found["button"] is None and r in roles and nm.strip() in labels:
            found["button"] = node
        if not found["named"] and email in (nm + " " + tx).lower():
            found["named"] = True
        if found["button"] and found["named"]:
            return "stop"
        return None

    walk([doc], visit)
    return found["button"], found["named"]


def page(pred):
    return [d for d, u in documents() if pred(u)]


def find(pred, labels, roles=BUTTONS):
    for doc in page(pred):
        b, _ = scan(doc, labels, roles=roles)
        if b:
            return b
    return None


def menu_buttons(doc):
    # Buttons that open a menu, in document order (Claude in Chrome's account menu ends its
    # sidebar, before the settings).
    found = []

    def visit(node, r, nm, tx, path):
        if r in BUTTONS + MENU_BUTTONS:
            found.append((path, node, r))
        return None

    walk([doc], visit, labels=False)
    found.sort(key=lambda f: f[0])
    states = many([(n, ACC, "GetState", None, "(au)") for _, n, _ in found])
    out = []
    for (_, n, r), st in zip(found, states):
        bits = st[0] if st else []
        has = lambda b: len(bits) > b // 32 and bits[b // 32] & (1 << (b % 32))
        if r in MENU_BUTTONS or has(STATE_HAS_POPUP) or has(STATE_EXPANDABLE):
            out.append(n)
    debug("buttons", [(r, list(st[0]) if st else None) for (_, _, r), st in zip(found, states)], "menus", len(out))
    return out


def options_state():
    # "out" (Log in shown), ("logout", node), ("menus", [nodes]) or None (not loaded).
    for doc in page(is_options):
        if scan(doc, SIGNIN)[0]:
            return "out"
        b = scan(doc, LOGOUT, roles=BUTTONS + MENU_ITEMS)[0]
        if b:
            return ("logout", b)
        menus = menu_buttons(doc)
        if menus:
            return ("menus", menus)
        if scan(doc, CONTINUE | SITE_SIGNIN)[0]:  # "Continue as ...?", or "Sign in on claude.ai"
            return "out"
    return None


def whose(email):
    # Whom Claude in Chrome is signed in with: "mine", "other", "unnamed" or "out"; None: its page has not
    # loaded. The address shows in the account's menu only, which is opened for that and stays open.
    st = options_state()
    if st is None or st == "out":
        return st
    if st[0] == "menus":
        for m in st[1][:3]:
            press(m)
            if wait(lambda: find(is_options, LOGOUT, BUTTONS + MENU_ITEMS), 3):
                break

    def shown():
        for doc in page(is_options):
            _, named, other = look(doc, (), email)
            if named or other:
                return "mine" if named else "other"
        return None

    # The address may come a moment after the menu.
    return wait(shown, 3) or "unnamed"


def sign_out(email, may):
    # Why it is not signed out, and whether it is on the account after all. Whom it is on is read right before
    # each press: it may have followed more slowly than FOLLOW. Its button (Claude in Chrome up to 1.0.109, whose
    # page names nobody), or the item of its account menu (1.0.110 and later): where that one names nobody, it
    # may be on the right account.
    for _ in range(2):
        who = wait(lambda: whose(email), CHANGES)
        if not who:
            return "Claude in Chrome's options did not load", False
        if who in ("mine", "out"):
            return None, who == "mine"
        if not may:
            return "Claude in Chrome did not follow claude.ai by itself", False
        button = find(is_options, LOGOUT)
        if who == "unnamed" and not button:
            return "Claude in Chrome's options do not say whom it is signed in with", False
        button = button or find(is_options, LOGOUT, MENU_ITEMS)
        if button:
            # Another switch may have come: the service stops this program then.
            stage("log_out")
            time.sleep(0.5)
            press(button)
        if wait(lambda: options_state() == "out", 8):
            return None, False
    return "Claude in Chrome did not sign out", False


def wait(fn, secs, step=0.5):
    end = time.time() + secs
    while True:
        r = fn()
        if r or time.time() >= end:
            return r
        time.sleep(step)


def press(node):
    # Chrome's first action is the element's default one (a click). Its list of actions is never
    # asked for: older AT-SPI bridges (Ubuntu 22.04's) abort Chrome when an action has no name.
    call(node, "org.a11y.atspi.Component", "GrabFocus", None, "(b)")
    done = call(node, "org.a11y.atspi.Action", "DoAction", GLib.Variant("(i)", (0,)), "(b)")
    debug("press", name(node), done)


def wake():
    # Chrome builds its pages' accessibility only once an assistive technology uses it: started
    # without --force-renderer-accessibility, its windows are on the bus but hold no page. Reading
    # an object's attributes turns it on, for the whole browser (Chromium's
    # ax_platform_node_auralinux.cc: AtkGetAttributes and AtkRefRelationSet, which Orca calls, enable
    # the accessibility mode). Its application and windows are enough; harmless when already on.
    apps = browsers()
    nodes = apps + [c for a in apps for c in children(a)]
    many([(x, ACC, "GetAttributes", None, "(a{ss})") for x in nodes])
    debug("woke", len(nodes))


def open_options():
    # Claude in Chrome's options in a new tab of the running browser (it went behind another tab).
    try:
        exe = os.environ.get("BASCULE_BROWSER")
        if not exe:
            exe = os.readlink("/proc/%d/exe" % pid_of(browsers()[0]))
        args = [a for a in os.environ.get("BASCULE_BROWSER_ARGS", "").split("\n") if a]
        subprocess.Popen([exe] + args + [OPTIONS], stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        return True
    except Exception:
        return False


def probe():
    apps = browsers()
    return {"chrome": bool(apps), "content": bool(apps and documents())}


def options_shown():
    # Claude in Chrome's options page is in view (None), or why not.
    # A browser just started takes a moment to join the bus.
    if not wait(browsers, 15):
        return "Chrome is not on the desktop's accessibility bus"
    wake()
    # Claude in Chrome's options page was opened by Claude Bascule.
    if not wait(lambda: page(is_options), 8) and not (open_options() and wait(lambda: page(is_options), 15)):
        return "Claude in Chrome's options are not visible"
    return None


def look_first(email):
    err = options_shown()
    who = None if err else wait(lambda: whose(email.lower()), 15)
    return {"who": who, "error": err or (None if who else "Claude in Chrome's options did not load")}


def resign(email, login_secs=600, may_sign_out=True):
    # Why not, and whether it followed claude.ai, which has just gone to the account.
    email = email.lower()
    err = options_shown()
    if err:
        return err, False
    # Its Log out also removes the shortcuts and scheduled tasks the person has in it.
    if wait(lambda: whose(email) == "mine", FOLLOW):
        return None, True
    err, followed = sign_out(email, may_sign_out)
    if err or followed:
        return err, followed

    def way_in():
        # Log in; "Continue as ...?", for this account only, which says that it follows claude.ai; or none: it
        # came by itself.
        b = find(is_options, SIGNIN)
        if b:
            return b, False
        for doc in page(is_options):
            b, named, _ = look(doc, CONTINUE, email)
            if b and named:
                return b, True
        return (None, True) if whose(email) == "mine" else None

    found = wait(way_in, 15)
    if not found:
        return "Claude in Chrome did not offer to sign in", False
    button, followed = found
    if button:
        press(button)
        err = approve(email, login_secs)
    return err, followed


def is_login(u):
    return u.startswith(CLAUDE + "/login") or u.startswith(CLAUDE + "/magic-link")


def is_reauth(u):
    # In Claude Code's place, for a session that works but comes from a sign-in Anthropic finds too old.
    return is_login(u) and ("?reauth=" in u or "&reauth=" in u)


def stage(name):
    # Progress for Claude Bascule, which reads every line.
    print(json.dumps({"stage": name}), flush=True)


def approve(email, login_secs):
    # Claude in Chrome's sign-in opens claude.ai's consent page in a tab. When claude.ai is signed
    # out there, its sign-in page shows instead: the user signs in (for up to `login_secs`), then
    # the consent shows, or Claude in Chrome's sign-in is pressed again.
    end = time.time() + 35
    asked_login, pressed_again, wrong_since = False, 0.0, None
    while time.time() < end:
        docs = documents()
        consent = [d for d, u in docs if is_consent(u)]
        if consent:
            button, named = scan(consent[0], APPROVE, email)
            if button and named:
                break
            if button:
                # The page names the account a moment after its button shows.
                wrong_since = wrong_since or time.time()
                if time.time() - wrong_since > 10:
                    return "claude.ai is not signed in with %s in this browser" % email
        elif any(is_login(u) for d, u in docs):
            if not asked_login:
                asked_login = True
                stage("sign_in")
                end = time.time() + login_secs
        elif time.time() - pressed_again > 20 and (asked_login or time.time() > end - 20):
            # Signed in to claude.ai (or the first press was lost): sign Claude in Chrome in again.
            pressed_again = time.time()
            again = find(is_options, SIGNIN)
            if not again and open_options():
                again = wait(lambda: find(is_options, SIGNIN), 10)
            if again:
                press(again)
        time.sleep(0.5)
    else:
        if asked_login:
            return "claude.ai was not signed in to"
        return "claude.ai's sign-in page did not open"
    if asked_login:
        stage("approving")
    time.sleep(1.0)  # the page settles before it accepts the press
    # The first press may only focus the button: press again until the page goes. Only a
    # consent page that names the account is pressed.
    for _ in range(6):
        b, named = None, False
        for doc in page(is_consent):
            b, named = scan(doc, APPROVE, email)
            if b:
                break
        if not b:
            return None
        if not named:
            return "claude.ai is not signed in with %s in this browser" % email
        press(b)
        if wait(lambda: not find(is_consent, APPROVE), 5):
            return None
    return "claude.ai's consent was not accepted"


def authorize(email):
    # The same steps as Flow::authorize (a11y_flow.rs): Authorize only on a page that names the
    # account; claude.ai's sign-in page there means the saved session expired, or that Anthropic wants
    # a more recent sign-in (nobody is waited for).
    email = email.lower()
    if not wait(browsers, 15):
        return "Chrome is not on the desktop's accessibility bus"
    wake()
    start, wrong_since = time.time(), None
    while True:
        now = time.time()
        if now - start >= 40:
            return "Claude Code's sign-in page did not open"
        docs = documents()
        consent = [d for d, u in docs if is_code_consent(u)]
        if consent:
            button, named, other = look(consent[0], APPROVE, email)
            if button and named:
                break
            if button:
                wrong_since = wrong_since or now
                if other and now - wrong_since > 10:
                    return "claude.ai is not signed in with %s in this browser" % email
                # A page out of view keeps its button and never shows the address: that says
                # nothing of the account.
                if now - wrong_since > 25:
                    return "claude.ai's page did not name its account"
        elif any(is_reauth(u) for d, u in docs):
            return "Anthropic asks to sign in to claude.ai again"
        elif any(is_login(u) and ("oauth" in u or now - start > 8) for d, u in docs):
            return "claude.ai is signed out in this browser: %s's saved session has expired" % email
        time.sleep(0.5)
    time.sleep(1.0)
    for _ in range(6):
        # Looked at again right before each press: it names the account, whole.
        b, named = None, False
        for doc in page(is_code_consent):
            b, named, _ = look(doc, APPROVE, email)
            if b:
                break
        if not b:
            return None
        if not named:
            return "claude.ai is not signed in with %s in this browser" % email
        press(b)
        if wait(lambda: not find(is_code_consent, APPROVE), 5):
            return None
    return "claude.ai's consent was not accepted"


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "probe"
    try:
        if cmd == "probe":
            print(json.dumps(probe()))
        elif cmd == "bus":
            print(json.dumps({"chrome": bool(browsers())}))
        elif cmd == "resign":
            err, followed = resign(sys.argv[2], float(sys.argv[3]) if len(sys.argv) > 3 else 600, sys.argv[4:] != ["stay"])
            print(json.dumps({"ok": err is None, "error": err, "followed": followed}))
        elif cmd == "look":
            print(json.dumps(look_first(sys.argv[2])))
        elif cmd == "authorize":
            err = authorize(sys.argv[2])
            print(json.dumps({"ok": err is None, "error": err}))
    except Exception as e:
        print(json.dumps({"chrome": False, "content": False, "ok": False, "error": "accessibility: %s" % e}))
