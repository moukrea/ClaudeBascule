# Claude Bascule: reads and presses the browser's pages through the desktop's accessibility bus (AT-SPI), like a
# screen reader does. What is pressed, and when, is decided in a11y_flow.rs, as on the other systems.
# Plain D-Bus calls through Gio: libatspi loads a whole application's tree into its cache first,
# which hangs on a browser with many tabs. Only the pages concerned are walked here.
#   probe -> {"chrome": bool, "content": bool}
#   bus   -> {"chrome": bool}: a browser is on the bus (its application only, never its tree)
#   serve -> one JSON request a line on its input, one answer a line ({"a": ...}), until its input ends:
#            {"do": "browsers"} -> bool; {"do": "documents"} -> [[number, address]...]: the pages shown;
#            {"do": "page", "node": number} -> {"controls": [[number, kind, name]...], "text": str};
#            {"do": "press", "node": number} -> bool
# BASCULE_A11Y_PIDS: the browser's main process, when it is known.
import json, os, sys

try:
    from gi.repository import Gio, GLib
except Exception as e:  # no GLib bindings for Python on this system
    print(json.dumps({"chrome": None, "content": False, "ok": False, "error": "no GLib bindings for Python: %s" % e}))
    sys.exit(0)

BROWSERS = ("Chrome", "Chromium", "Brave", "Edge", "Vivaldi")
DOCUMENTS = ("document web", "document frame")
BUTTONS = ("push button", "button")
# Buttons that open a menu (aria-haspopup), and menu items.
MENU_BUTTONS = ("push button menu",)
MENU_ITEMS = ("menu item",)
STATE_EXPANDABLE, STATE_HAS_POPUP = 9, 42
PIDS = {int(p) for p in os.environ.get("BASCULE_A11Y_PIDS", "").split(",") if p}
ROOT = "/org/a11y/atspi/accessible/root"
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


# What is known of an application on the bus, by its connection (its name is never given to another one).
KNOWN = {}


def about(apps, ask):
    new = [a for a in apps if a[0] not in KNOWN]
    KNOWN.update((a[0], r[0]) for a, r in zip(new, many([ask(a) for a in new])) if r and r[0])
    return [KNOWN.get(a[0]) for a in apps]


def browsers():
    apps = children(("org.a11y.atspi.Registry", ROOT))
    if PIDS:
        # The bus itself says which process each one is: a program that no longer answers costs nothing.
        bus = ("org.freedesktop.DBus", "/org/freedesktop/DBus")
        pids = about(apps, lambda a: (bus, "org.freedesktop.DBus", "GetConnectionUnixProcessID", GLib.Variant("(s)", (a[0],)), "(u)"))
        return [a for a, p in zip(apps, pids) if p in PIDS]
    # All asked at once: such a program would hold each look for three seconds.
    names = about(apps, lambda a: (a, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (ACC, "Name")), "(v)"))
    return [a for a, n in zip(apps, names) if any(b in (n or "") for b in BROWSERS)]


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


# The nodes given out, by number.
NODES = []


def number(node):
    NODES.append(node)
    return len(NODES) - 1


def read(doc):
    # The page's buttons and menu items in document order, and its text.
    found, text = [], []

    def visit(node, r, nm, tx, path):
        if r in BUTTONS + MENU_BUTTONS + MENU_ITEMS:
            found.append((path, node, r, nm))
        if nm or tx:
            text.append(nm + " " + tx)
        return None

    walk([doc], visit)
    found.sort(key=lambda f: f[0])
    states = many([(n, ACC, "GetState", None, "(au)") for _, n, _, _ in found])
    controls = []
    for (_, n, r, nm), st in zip(found, states):
        bits = st[0] if st else []
        has = lambda b: len(bits) > b // 32 and bits[b // 32] & (1 << (b % 32))
        menu = r in MENU_BUTTONS or has(STATE_HAS_POPUP) or has(STATE_EXPANDABLE)
        controls.append([number(n), "item" if r in MENU_ITEMS else "menu" if menu else "button", nm])
    debug("controls", [c[1:] for c in controls])
    return {"controls": controls, "text": "\n".join(text)}


def press(node):
    # Chrome's first action is the element's default one (a click). Its list of actions is never
    # asked for: older AT-SPI bridges (Ubuntu 22.04's) abort Chrome when an action has no name.
    call(node, "org.a11y.atspi.Component", "GrabFocus", None, "(b)")
    done = call(node, "org.a11y.atspi.Action", "DoAction", GLib.Variant("(i)", (0,)), "(b)")
    debug("press", node, done)
    return bool(done and done[0])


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


def probe():
    apps = browsers()
    return {"chrome": bool(apps), "content": bool(apps and documents())}


def serve():
    woken = False
    for line in iter(sys.stdin.buffer.readline, b""):
        q = json.loads(line)
        node = NODES[q["node"]] if "node" in q else None
        if q["do"] == "browsers":
            a = bool(browsers())
            if a and not woken:
                wake()
                woken = True
        elif q["do"] == "documents":
            a = [[number(d), u] for d, u in documents()]
        elif q["do"] == "page":
            a = read(node)
        else:
            a = press(node)
        print(json.dumps({"a": a}), flush=True)


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "probe"
    try:
        if cmd == "probe":
            print(json.dumps(probe()))
        elif cmd == "bus":
            print(json.dumps({"chrome": bool(browsers())}))
        elif cmd == "serve":
            serve()
    except Exception as e:
        print(json.dumps({"chrome": False, "content": False, "ok": False, "error": "accessibility: %s" % e}))
