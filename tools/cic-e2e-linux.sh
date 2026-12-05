#!/usr/bin/env bash
# Run the Claude in Chrome end-to-end test (crates/bascule-core/tests/cic_e2e.rs) on Linux in a
# session of its own: a private runtime folder, D-Bus session, accessibility bus and virtual
# display, so the desktop's own session is never involved.
#   tools/cic-e2e-linux.sh [cargo test filter]
#
# at-spi-bus-launcher binds $XDG_RUNTIME_DIR/at-spi/bus, whatever D-Bus session it runs in: started
# with the desktop's runtime folder, it would replace the desktop's accessibility bus socket. It is
# only started once XDG_RUNTIME_DIR is a private folder, the bus address it gives is checked to be
# in there, and the run fails if the desktop's socket changed.
set -euo pipefail
cd "$(dirname "$0")/.."

launcher=/usr/libexec/at-spi-bus-launcher
registry=/usr/libexec/at-spi2-registryd
for p in "$launcher" "$registry" dbus-run-session xvfb-run python3; do
  command -v "$p" >/dev/null || { echo "missing: $p (at-spi2-core, dbus, xvfb, python3)" >&2; exit 1; }
done

desktop="/run/user/$(id -u)/at-spi/bus"
mark() { stat -c '%i %Y' "$desktop" 2>/dev/null || echo none; }
before=$(mark)

rt=$(mktemp -d "${TMPDIR:-/tmp}/bascule-e2e-XXXXXX")
chmod 700 "$rt"
trap 'rm -rf "$rt"' EXIT
case "$rt" in
  /run/user/*) echo "refusing: $rt is in the desktop's runtime folder" >&2; exit 1 ;;
esac

cargo test -p bascule-core --test cic_e2e --no-run

status=0
env -u DBUS_SESSION_BUS_ADDRESS -u AT_SPI_BUS_ADDRESS -u DISPLAY -u WAYLAND_DISPLAY \
  -u XDG_SESSION_TYPE XDG_RUNTIME_DIR="$rt" \
  dbus-run-session -- bash -c '
    launcher=$1 registry=$2; shift 2
    "$launcher" --launch-immediately & bus=$!
    for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/at-spi/bus" ] && break; sleep 0.1; done
    address=$(python3 -I -c "
from gi.repository import Gio, GLib
s = Gio.bus_get_sync(Gio.BusType.SESSION, None)
print(s.call_sync(\"org.a11y.Bus\", \"/org/a11y/bus\", \"org.a11y.Bus\", \"GetAddress\", None,
                  GLib.VariantType(\"(s)\"), 0, 3000, None).unpack()[0])")
    case "$address" in
      "unix:path=$XDG_RUNTIME_DIR/at-spi/bus"*) ;;
      *) echo "the accessibility bus is not the private one ($address): stopping" >&2
         kill "$bus"; exit 1 ;;
    esac
    "$registry" & reg=$!
    sleep 1
    xvfb-run -a -s "-screen 0 1280x900x24" \
      cargo test -p bascule-core --test cic_e2e -- --ignored --nocapture --test-threads=1 "$@"
    code=$?
    kill "$reg" "$bus" 2>/dev/null
    wait 2>/dev/null
    exit $code' bash "$launcher" "$registry" "$@" || status=$?

after=$(mark)
if [ "$before" != "$after" ]; then
  echo "::error::the desktop's accessibility bus socket changed ($before -> $after)" >&2
  exit 1
fi
exit $status
