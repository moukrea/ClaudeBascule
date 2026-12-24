#!/usr/bin/env bash
# Run the browser's end-to-end tests on Linux in a session of its own: a private runtime folder,
# D-Bus session, accessibility bus and virtual display, so the desktop's own session is never
# involved.
#   tools/cic-e2e-linux.sh [cargo test filter]     Claude in Chrome moves and consents
#                                                  (crates/bascule-core/tests/cic_e2e.rs)
#   tools/cic-e2e-linux.sh --renew [scenario...]   the whole service renewing sign-ins in a browser it
#                                                  opens (tools/renew-e2e.py; needs openssl too).
#                                                  BASCULE_BIN: a program already built
#   tools/cic-e2e-linux.sh --moves [scenario...]   the whole service, claude.ai and Claude in Chrome following a
#                                                  switch (tools/moves-e2e.py), the same way
#   tools/cic-e2e-linux.sh --reach [scenario...]   the same, in a Chrome that others start, install or update
#                                                  (tools/reach-e2e.py)
#   tools/cic-e2e-linux.sh --flatpak [scenario...] the same, with Chrome from Flatpak, which has to be installed
#                                                  (tools/flatpak-e2e.py)
# BASCULE_E2E_DESKTOP=wayland: in GNOME's compositor without a screen (mutter), where a window can be
# minimized or covered, rather than on a bare X server. BASCULE_E2E_LAUNCHER: another at-spi-bus-launcher.
#
# at-spi-bus-launcher binds $XDG_RUNTIME_DIR/at-spi/bus, whatever D-Bus session it runs in: started
# with the desktop's runtime folder, it would replace the desktop's accessibility bus socket. It is
# only started once XDG_RUNTIME_DIR is a private folder, the bus address it gives is checked to be
# in there, and the run fails if the desktop's socket changed. It also keeps its switch in the desktop's
# settings: the home folder is another one here, and the private bus starts nothing by itself.
set -euo pipefail
cd "$(dirname "$0")/.."

launcher=${BASCULE_E2E_LAUNCHER:-/usr/libexec/at-spi-bus-launcher}
registry=/usr/libexec/at-spi2-registryd
screen=xvfb-run
[ "${BASCULE_E2E_DESKTOP:-}" != wayland ] || screen=mutter
for p in "$launcher" "$registry" dbus-run-session "$screen" python3; do
  command -v "$p" >/dev/null || { echo "missing: $p (at-spi2-core, dbus, xvfb or mutter, python3)" >&2; exit 1; }
done

desktop="/run/user/$(id -u)/at-spi/bus"
mark() { stat -c '%i %Y' "$desktop" 2>/dev/null || echo none; }
before=$(mark)

rt=$(mktemp -d "${TMPDIR:-/tmp}/bascule-e2e-XXXXXX")
chmod 700 "$rt"
# A desktop service the private bus started (the document portal) takes its own mount away as it ends.
clean() { for _ in 1 2 3 4 5; do rm -rf "$rt" 2>/dev/null && return; sleep 1; done; }
trap clean EXIT
case "$rt" in
  /run/user/*) echo "refusing: $rt is in the desktop's runtime folder" >&2; exit 1 ;;
esac

case "${1:-}" in --renew | --moves | --reach | --flatpak) whole=1 ;; *) whole= ;; esac
if [ -n "$whole" ]; then
  command -v openssl >/dev/null || { echo "missing: openssl" >&2; exit 1; }
  [ -n "${BASCULE_BIN:-}" ] || { cargo build -p bascule; BASCULE_BIN="${CARGO_TARGET_DIR:-target}/debug/bascule"; }
  export BASCULE_BIN whole
else
  cargo test -p bascule-core --test cic_e2e --no-run
fi

mkdir -m 700 "$rt/home"
cat > "$rt/bus.conf" <<'CONF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
CONF

status=0
env -u DBUS_SESSION_BUS_ADDRESS -u AT_SPI_BUS_ADDRESS -u DISPLAY -u WAYLAND_DISPLAY \
  -u XDG_SESSION_TYPE -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME -u XDG_STATE_HOME \
  CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
  HOME="$rt/home" GSETTINGS_BACKEND=keyfile XDG_RUNTIME_DIR="$rt" \
  dbus-run-session --config-file="$rt/bus.conf" -- bash -c '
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
    if [ -n "$whole" ]; then
      program=tools/${1#--}-e2e.py; shift
      set -- python3 -I "$program" "$BASCULE_BIN" "$@"
    else
      set -- cargo test -p bascule-core --test cic_e2e -- --ignored --nocapture --test-threads=1 "$@"
    fi
    shell=
    if [ "${BASCULE_E2E_DESKTOP:-}" = wayland ]; then
      mutter --headless --wayland --no-x11 --virtual-monitor 1280x900 --wayland-display bascule-e2e \
        >"$XDG_RUNTIME_DIR/mutter.log" 2>&1 & shell=$!
      for _ in $(seq 600); do [ -S "$XDG_RUNTIME_DIR/bascule-e2e" ] && break; sleep 0.1; done
      [ -S "$XDG_RUNTIME_DIR/bascule-e2e" ] || { tail -5 "$XDG_RUNTIME_DIR/mutter.log" >&2; kill "$reg" "$bus"; exit 1; }
      WAYLAND_DISPLAY=bascule-e2e XDG_SESSION_TYPE=wayland "$@"
    else
      # A number of its own when several run at once.
      display=-a; [ -z "${BASCULE_E2E_DISPLAY:-}" ] || display="-n $BASCULE_E2E_DISPLAY"
      xvfb-run $display -s "-screen 0 1280x900x24" "$@"
    fi
    code=$?
    kill "$reg" "$bus" $shell 2>/dev/null
    wait 2>/dev/null
    exit $code' bash "$launcher" "$registry" "$@" || status=$?

after=$(mark)
if [ "$before" != "$after" ]; then
  echo "::error::the desktop's accessibility bus socket changed ($before -> $after)" >&2
  exit 1
fi
exit $status
