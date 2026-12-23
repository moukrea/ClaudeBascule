# Claude Bascule: reads and presses the browser's pages through the desktop's accessibility bus (AT-SPI), like a
# screen reader does. What is pressed, and when, is decided in a11y_flow.rs, as on the other systems.
# Plain D-Bus calls through Gio: libatspi loads a whole application's tree into its cache first,
# which hangs on a browser with many tabs. Only the pages concerned are walked here.
#   bus [on|off] -> {"bus": bool, "on": bool, "turned": bool, "pids": [pid...], "proxied": bool, "error": str|null}:
#            whether the desktop has an accessibility bus, its own switch (turned on or off when asked), who is on
#            the bus, and whether a browser is there through the program that filters a Flatpak's bus
#   serve -> {"a": "ready"}, then one JSON request a line on its input, one answer a line ({"a": ...}), until
#            its input ends: {"do": "browsers"} -> bool; {"do": "documents"} -> [[number, address]...]: the pages shown;
#            {"do": "page", "node": number} -> {"controls": [[number, kind, name]...], "text": str};
#            {"do": "press", "node": number} -> bool
# BASCULE_A11Y_PIDS: the browser's main process, when it is known.
import json, os, sys

try:
    from gi.repository import Gio, GLib
except Exception as e:  # no GLib bindings for Python on this system
    print(json.dumps({"bus": None, "error": "no GLib bindings for Python: %s" % e}))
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


def session(method, args, rtype, iface="org.freedesktop.DBus.Properties"):
    # A call to the program that starts the accessibility bus. Without a desktop here it is not started:
    # it would keep the environment of that moment.
    shown = os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")
    flags = Gio.DBusCallFlags.NONE if shown else Gio.DBusCallFlags.NO_AUTO_START
    s = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    return s.call_sync("org.a11y.Bus", "/org/a11y/bus", iface, method, args, GLib.VariantType(rtype) if rtype else None, flags, T, None)


def unset():
    # Versions up to 0.20.0 wrote this setting. at-spi2-core goes by it up to 2.60 (what `switch` writes changes it
    # too), Chrome does with any.
    have = Gio.SettingsSchemaSource.get_default()
    have = have and have.lookup("org.gnome.desktop.interface", True)
    if have and have.has_key("toolkit-accessibility"):
        Gio.Settings.new_full(have, None, None).set_boolean("toolkit-accessibility", False)
        Gio.Settings.sync()


def listened_to():
    # A screen reader, or another program that uses the accessibility: each one asks the bus's registry for its events.
    try:
        events = conn().call_sync("org.a11y.atspi.Registry", "/org/a11y/atspi/registry", "org.a11y.atspi.Registry", "GetRegisteredEvents", None, None, 0, T, None).unpack()[0]
    except GLib.Error:
        return False
    return len(events) > 0


def switch(want=None):
    # The desktop's own switch (org.a11y.Status.IsEnabled): what Chrome goes by, at its start, when its
    # environment says nothing, however it is started. From at-spi2-core 2.61 on, it is on only while a
    # screen reader or the like listens, or once it was asked for, until the last of them leaves or the
    # session ends; before, it was the setting `toolkit-accessibility`, which this write changes too.
    # Never the screen reader's own switch, nor off while a program uses it. (whether it is on, whether that changed)
    get = lambda what: session("Get", GLib.Variant("(ss)", ("org.a11y.Status", what)), "(v)").unpack()[0]
    on = get("IsEnabled")
    if want is False:
        try:
            if get("ScreenReaderEnabled"):
                return on, False
        except GLib.Error:  # not there any more from 2.61 on
            pass
        if on and listened_to():
            return on, False
        unset()
    if want is None or on == want:
        return on, False
    session("Set", GLib.Variant("(ssv)", ("org.a11y.Status", "IsEnabled", GLib.Variant("b", want))), None)
    return want, True


def conn():
    global _conn
    if _conn is None:
        addr = session("GetAddress", None, "(s)", "org.a11y.Bus").unpack()[0]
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


def about(apps, what, ask):
    new = [a for a in apps if (a[0], what) not in KNOWN]
    KNOWN.update(((a[0], what), r[0]) for a, r in zip(new, many([ask(a) for a in new])) if r and r[0])
    return [KNOWN.get((a[0], what)) for a in apps]


def names(apps):
    # All asked at once: a program that no longer answers would hold each look for three seconds.
    return about(apps, "name", lambda a: (a, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (ACC, "Name")), "(v)"))


def pids(apps):
    # The bus itself says which process each one is: such a program costs nothing.
    bus = ("org.freedesktop.DBus", "/org/freedesktop/DBus")
    return about(apps, "pid", lambda a: (bus, "org.freedesktop.DBus", "GetConnectionUnixProcessID", GLib.Variant("(s)", (a[0],)), "(u)"))


def browsers():
    apps = children(("org.a11y.atspi.Registry", ROOT))
    if PIDS:
        return [a for a, p in zip(apps, pids(apps)) if p in PIDS]
    return [a for a, n in zip(apps, names(apps)) if any(b in (n or "") for b in BROWSERS)]


def bus(want):
    out = {"bus": False, "on": False, "turned": False, "pids": [], "proxied": False, "error": None}
    try:
        out["on"], out["turned"] = switch(want)
        # Asked of the bus and its registry, never of a program: a busy one is there all the same.
        apps = [tuple(a) for a in conn().call_sync("org.a11y.atspi.Registry", ROOT, ACC, "GetChildren", None, GLib.VariantType("(a(so))"), 0, T, None).unpack()[0]]
        every = pids(apps)
        out["pids"] = [p for p in every if p]
        behind = [a for a, p in zip(apps, every) if p and comm(p).startswith("xdg-dbus-proxy")]
        out["proxied"] = any(b in (n or "") for n in names(behind) for b in BROWSERS)
        out["bus"] = True
    except Exception as e:
        out["error"] = str(e)
    return out


def comm(pid):
    try:
        with open("/proc/%d/comm" % pid) as f:
            return f.read()
    except OSError:
        return ""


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


def serve():
    print(json.dumps({"a": "ready"}), flush=True)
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
    try:
        if sys.argv[1] == "bus":
            print(json.dumps(bus({"on": True, "off": False}.get("".join(sys.argv[2:])))))
        else:
            serve()
    except Exception as e:
        print(json.dumps({"error": "accessibility: %s" % e}))
