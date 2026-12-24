#!/bin/sh
# Claude Bascule installer for Linux and macOS. Installs or updates, for the current user only.
#
#   curl -fsSL https://github.com/moukrea/ClaudeBascule/releases/latest/download/install.sh | sh
#
# Options (environment):
#   CLAUDE_BASCULE_VERSION=1.2.3     a given release instead of the latest
#   CLAUDE_BASCULE_ARCHIVE=path      install from a local archive (development)
#   CLAUDE_BASCULE_NO_LAUNCH=1       do not open the app at the end
#
# Every machine updates by itself with this script, so it never leaves one without its service
# (docs/internals.md, "Updates"): what was downloaded is checked and tried before anything
# changes, the programs it replaces are kept, each is replaced in one step, and they come back
# when the new service does not answer, or not for a minute.
#
# Exit codes: 0 installed; 1 or 3 (no room) or 75 (the network, a systemd that is busy: soon again)
# nothing changed; 4 the new version did not work here, the one before is back; 5 a version that did
# not work here, asked again by the service on its own: nothing changed; 6 no service answers.
set -eu

REPO="moukrea/ClaudeBascule"
ID="io.github.moukrea.claudebascule"
UNIT="claude-bascule.service"
# The browser extension (Claude Bascule Connector) and its native messaging host.
EXT_ID="comipnngbifajjpfbagbmlfgckllcobj"

# ---- small tools ---------------------------------------------------------------------------

# Saying something never stops the install (a log on a full disk).
paint() { if [ -t 1 ]; then printf '\033[%sm%s\033[0m\n' "$1" "$2"; else printf '%s\n' "$2"; fi || true; }
say() { paint 1 "$*"; }
warn() { paint 33 "$*" >&2; }
# The reason comes last in the output: the service shows it.
fail() { code=$1; shift; said=1; paint 31 "Error: $*" >&2; exit "$code"; }

# Run a command for at most $1 seconds. (Killed, not asked: while this script holds off signals, what
# it starts ignores them too.)
limited() {
  steps=$(($1 * 5)); shift
  "$@" & job=$!
  (while [ "$steps" -gt 0 ]; do
    sleep 0.2; kill -0 "$job" || exit 0
    steps=$((steps - 1))
  done; kill -9 "$job") >/dev/null 2>&1 &
  if wait "$job"; then return 0; else return $?; fi
}

# Start a program that stays, on its own: out of this terminal's session where that can be done.
leave() {
  if command -v setsid >/dev/null 2>&1; then set -- setsid nohup "$@"; else set -- nohup "$@"; fi
  (trap - INT TERM HUP; exec "$@" >/dev/null 2>&1 &)
}

# Whether version $1 is newer than $2.
newer() {
  awk -v a="$1" -v b="$2" 'BEGIN {
    split(a, x, "."); split(b, y, ".")
    for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 > y[i] + 0)
    exit 1
  }'
}

# $1 as it is written in JSON, XML, a unit's quoted value and a desktop entry's command.
json() { printf '%s' "$1" | sed 's/[\\"]/\\&/g'; }
xml() { printf '%s' "$1" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g'; }
unit() { printf '%s' "$1" | sed 's/[\\"]/\\&/g; s/%/%%/g'; }
entry() {
  case "$1" in
    *[!A-Za-z0-9_./:=+@,-]*) printf '"%s"' "$(printf '%s' "$1" | sed 's/[\\"`$]/\\\\&/g; s/%/%%/g')" ;;
    *) printf '%s' "$1" ;;
  esac
}

# The KB free on the disk of folder $1; nothing when `df` does not say.
free_kb() {
  df -Pk "$1" 2>/dev/null | awk 'NR > 1 { for (i = 2; i <= NF; i++) if ($i ~ /^[0-9]+%$/) { print $(i - 1); exit } }'
}

room() { # KB
  free=$(free_kb "$own")
  [ -z "$free" ] || [ "$free" -ge "$1" ] \
    || fail 3 "not enough room on the disk: $(($1 / 1024)) MB are needed, $((free / 1024)) MB are free"
}

# On the disk for good before they take their place: a power cut must not leave an empty program.
flush() { sync "$@" 2>/dev/null || sync; }

# ---- processes -----------------------------------------------------------------------------

# This user's processes started as program $1 (with $2 as first argument, when given).
running() {
  if [ -d /proc/self ]; then
    for at in $(grep -lsF -- "$1" /proc/[0-9]*/cmdline 2>/dev/null | cut -d/ -f3); do
      [ -O "/proc/$at" ] || continue
      case "$(tr '\0' ' ' <"/proc/$at/cmdline" 2>/dev/null)" in "$1 ${2:-}"*) echo "$at" ;; esac
    done
  else
    ps -U "$(id -u)" -x -o pid= -o args= | while read -r at line; do
      case "$line " in "$1 ${2:-}"*) echo "$at" ;; esac
    done
  fi
}

children() {
  if [ -d /proc/self ]; then grep -lsE "^PPid:[[:space:]]*$1\$" /proc/[0-9]*/status 2>/dev/null | cut -d/ -f3 || true
  else pgrep -P "$1" || true; fi
}

arguments() {
  if [ -d /proc/self ]; then tr '\0' ' ' <"/proc/$1/cmdline" 2>/dev/null || true
  else ps -o args= -p "$1" 2>/dev/null || true; fi
}

group() { ps -o pgid= -p "$1" 2>/dev/null | tr -d ' ' || true; }

# Whether process $1 is an installer still at work: a shell. After a power cut, its number may be
# any other program's.
at_work() {
  kill -0 "$1" 2>/dev/null || return 1
  first=$(arguments "$1"); first=${first%% *}
  case "${first##*/}" in sh | bash | dash | zsh | ksh | ash | busybox) return 0 ;; *) return 1 ;; esac
}

# Stop processes: asked first, and given $1 seconds to finish what they do.
stop() {
  patience=$1; shift
  [ $# -gt 0 ] || return 0
  kill "$@" 2>/dev/null || true
  tries=$((patience * 5))
  while [ "$tries" -gt 0 ]; do
    left=""
    for at in "$@"; do if kill -0 "$at" 2>/dev/null; then left="$left $at"; fi; done
    [ -n "$left" ] || return 0
    sleep 0.2; tries=$((tries - 1))
  done
  # shellcheck disable=SC2086
  kill -9 $left 2>/dev/null || true
}

# One installer at a time: the service's, the window's, one run by hand. This folder is also what
# says that an install is under way (update.rs, `installer_runs`), to those who would start a
# service they find stopped: there from the first second to the last, however the install ends, and
# not believed when `mark` has said nothing for ten minutes.
lock() {
  waited=0
  until mkdir "$state/update-lock" 2>/dev/null; do
    [ -d "$state/update-lock" ] || fail 1 "nothing can be written in $state"
    holder=$(cat "$state/update-lock/pid" 2>/dev/null || true)
    # Left by an installer that was ended (its number may be another program's since).
    if { [ -n "$holder" ] && ! at_work "$holder"; } || { [ -z "$holder" ] && [ "$waited" -ge 10 ]; } \
      || [ -n "$(find "$state/update-lock" -prune -mmin +30 2>/dev/null)" ]; then
      rm -rf "$state/update-lock"
      continue
    fi
    [ "$waited" != 3 ] || say "Another install is running: waiting for its end…"
    [ "$waited" -lt 600 ] || fail 1 "another install is still running (process $holder)"
    sleep 1; waited=$((waited + 1))
  done
  locked=1
  echo $$ >"$state/update-lock/pid"
}

# (-c: it may be gone, taken by another for a dead one's.)
mark() { touch -c "$state/update-lock" 2>/dev/null || true; }

# ---- this computer ---------------------------------------------------------------------------

# The user's own systemd answers. `su` and some scripts lose the variable it is found with. One that is
# there but busy is waited for, then left alone: taken for absent, its service would give way to a
# copy that ends with the unit this script runs in.
find_systemd() {
  command -v systemctl >/dev/null 2>&1 || return 1
  if [ -z "${XDG_RUNTIME_DIR:-}" ] && [ -d "/run/user/$(id -u)/systemd" ]; then
    XDG_RUNTIME_DIR="/run/user/$(id -u)"
    export XDG_RUNTIME_DIR
  fi
  if manager=$(limited 90 systemctl --user show-environment 2>/dev/null); then return 0; fi
  [ ! -d "${XDG_RUNTIME_DIR:-/nowhere}/systemd" ] \
    || fail 75 "systemd does not answer here for now: nothing was changed, try again in a moment"
  return 1
}

# A folder the service's environment gives it (systemd's, not this shell's), when it is a plain path.
managers() { printf '%s\n' "$manager" | sed -n "s|^$1=\\(/.*\\)\$|\\1|p" | head -n 1; }

find_system() {
  # The command's folder: the programs themselves, or on a Mac a link into the app.
  bin="$HOME/.local/bin"
  case "$(uname -s)" in
    Linux)
      [ "$(uname -m)" = x86_64 ] || fail 1 "Linux $(uname -m) is not supported yet (x86_64 only)."
      asset="claude-bascule-linux-x86_64.tar.gz"
      if find_systemd; then
        kind=systemd
        conf=$(managers XDG_CONFIG_HOME); data=$(managers XDG_DATA_HOME); state=$(managers XDG_STATE_HOME)
      else
        kind=plain
        conf=${XDG_CONFIG_HOME:-}; data=${XDG_DATA_HOME:-}; state=${XDG_STATE_HOME:-}
      fi
      conf=${conf:-$HOME/.config}; data=${data:-$HOME/.local/share}; state=${state:-$HOME/.local/state}/bascule
      program="$bin/bascule"; window="$bin/bascule-app"
      own="$data/claude-bascule"
      ext="$own/chrome-extension" ;;
    Darwin)
      asset="claude-bascule-macos-universal.tar.gz"
      kind=launchd
      state="$HOME/Library/Application Support/ClaudeBascule"
      app="$HOME/Applications/Claude Bascule.app"
      program="$app/Contents/MacOS/bascule"; window="$app/Contents/MacOS/bascule-app"
      # Beside the app, on the same disk: the two are swapped.
      own="$HOME/Applications/.claude-bascule"
      ext="$state/chrome-extension"
      plist="$HOME/Library/LaunchAgents/$ID.plist"
      domain="gui/$(id -u)" ;;
    *) fail 1 "$(uname -s) is not supported by this script. On Windows, run in PowerShell: irm https://github.com/$REPO/releases/latest/download/install.ps1 | iex" ;;
  esac
  work="$own/install" prev="$own/previous"
  trial="$state/update-trial" bad="$state/update-bad.txt"
}

# ---- the release -----------------------------------------------------------------------------

# Download $1 into $2. A line that is cut, or silent for a minute, is tried again, five times.
fetch() {
  try=1
  while :; do
    mark
    result=0
    if command -v curl >/dev/null 2>&1; then
      http=$(curl -sSL --fail --connect-timeout 20 --speed-limit 1000 --speed-time 60 -o "$2" -w '%{http_code}' "$1") || result=$?
      case "$result:$http" in
        22:404 | 22:410) fail 1 "not found: $1" ;;
        23:*) fail 3 "the download could not be written in $work" ;;
      esac
    elif command -v wget >/dev/null 2>&1; then
      wget -q -T 60 -O "$2" "$1" || result=$?
    else
      fail 1 "curl or wget is needed"
    fi
    [ "$result" != 0 ] || return 0
    [ "$try" -lt 5 ] || fail 75 "the download failed: check the connection and try again"
    sleep $((try * 5)); try=$((try + 1))
  done
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# The archive, checked, unpacked in $new and tried: its program runs here and is the version asked.
get_release() {
  room 81920
  mkdir -p "$new"
  if [ -n "$archive" ]; then
    pack=$archive
  else
    if [ -n "$want" ]; then base="https://github.com/$REPO/releases/download/v$want"
    else base="https://github.com/$REPO/releases/latest/download"; fi
    say "Downloading Claude Bascule…"
    pack="$work/$asset"
    fetch "$base/$asset" "$pack"
    fetch "$base/SHA256SUMS" "$work/SHA256SUMS"
    sum=$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1; exit }' "$work/SHA256SUMS")
    [ -n "$sum" ] && [ "$sum" = "$(sha256 "$pack")" ] || fail 1 "the download is corrupted (checksum mismatch)"
  fi
  # Unpacked, copied in place, and some left for the machine to work.
  room $(($(gzip -dc "$pack" 2>/dev/null | wc -c) / 1024 * 2 + 20480))
  tar -xzf "$pack" -C "$new" || fail 1 "the archive could not be read"
  if [ "$kind" = launchd ]; then
    # Not named .app: macOS must not take it for an app of its own.
    mv "$new/Claude Bascule.app" "$new/app"
    xattr -dr com.apple.quarantine "$new/app" 2>/dev/null || true
  fi
  if ! limited 60 "$(program_in "$new")" --version >"$work/version" 2>"$work/error"; then cannot_run; fi
  got=$(sed -n 's/^bascule //p' "$work/version")
  [ -z "$want" ] || [ "$got" = "$want" ] || fail 1 "the archive holds version ${got:-unknown}, not $want"
  want=$got
}

program_in() { if [ "$kind" = launchd ]; then echo "$1/app/Contents/MacOS/bascule"; else echo "$1/bascule"; fi; }

cannot_run() {
  case "$(cat "$work/error")" in
    *GLIBC*) fail 1 "this Linux is too old for this version: its programs need glibc 2.34 or later (Debian 12, Ubuntu 22.04, Fedora 35, RHEL 9)" ;;
    *"not found"* | *"No such file"*) fail 1 "this version cannot run on this Linux: its programs need glibc (Alpine and other musl systems have none)" ;;
    *) fail 1 "this version cannot run here: $(head -n 1 "$work/error")" ;;
  esac
}

version_of() { if [ -x "$1" ]; then limited 60 "$1" --version 2>/dev/null | sed -n 's/^bascule //p'; fi; }

# ---- the service -------------------------------------------------------------------------------

# What the service says it is: its version ($is), and its process ($it; the system's word for those
# from before this script, which do not say). Nothing when it does not answer.
look() {
  heard=$(limited 10 env BASCULE_STATE="$state" "$program" state 2>/dev/null) || true
  is=$(printf '%s\n' "$heard" | sed -n 's/^  "version": "\([^"]*\)".*/\1/p' | head -n 1)
  it=$(printf '%s\n' "$heard" | sed -n 's/^  "pid": \([0-9]*\).*/\1/p' | head -n 1)
  if [ -n "$is" ] && [ -z "$it" ]; then it=$(service_pid); fi
}

property() { limited 10 systemctl --user show -p "$1" "$UNIT" 2>/dev/null | sed -n "s/^$1=//p"; }

service_pid() {
  case $kind in
    systemd) at=$(property MainPID); [ "$at" = 0 ] || echo "$at" ;;
    launchd) launchctl print "$domain/$ID" 2>/dev/null | awk '$1 == "pid" && $2 == "=" { print $3; exit }' ;;
    plain) running "$program" daemon | head -n 1 ;;
  esac
}

# How many times the system has started it; nothing when it does not say.
starts() {
  case $kind in
    systemd) property NRestarts ;;
    launchd) launchctl print "$domain/$ID" 2>/dev/null | awk '$1 == "runs" && $2 == "=" { print $3; exit }' ;;
    plain) if [ -n "$(service_pid)" ]; then echo 0; else echo 9; fi ;; # nothing starts it again
  esac
}

# Claude Code, run by the service, may be refreshing an account's token: ended between Anthropic's
# answer and the save, that account is signed out. Services up to 0.18.1 do not wait for it when
# they are stopped: do it for them, a minute and a half at most. Only for one the system ends with
# the service: systemd its unit's processes, launchd its group.
wait_for_claude() {
  tries=90
  while [ -n "$1" ] && [ "$tries" -gt 0 ]; do
    busy=""
    for at in $(children "$1"); do
      case "$(arguments "$at")" in claude | "claude "* | */claude | */"claude "*) ;; *) continue ;; esac
      case $kind in
        systemd) if grep -qsF "/$UNIT" "/proc/$at/cgroup"; then busy=1; fi ;;
        launchd) if [ "$(group "$at")" = "$(group "$1")" ]; then busy=1; fi ;;
      esac
    done
    [ -n "$busy" ] || return 0
    sleep 1; tries=$((tries - 1))
  done
}

# The process that has the service's endpoint, however it was started: by its name alone, through a link.
holder() {
  if [ -d /proc/self ]; then
    # Num RefCount Protocol Flags Type St Inode Path; that flag: it listens.
    for at in $(awk -v s="$state/bascule.sock" '$4 == "00010000" && substr($0, index($0, "/")) == s { print $7 }' /proc/net/unix 2>/dev/null); do
      find /proc/[0-9]*/fd -maxdepth 1 -lname "socket:\\[$at\\]" 2>/dev/null | cut -d/ -f3
    done
  else lsof -t -- "$state/bascule.sock" 2>/dev/null || true; fi
}

# A copy of the service that the system did not start (an install from before systemd answered, one
# started by hand or by a session) would keep the place. A test's, on another state folder, is left
# alone.
strays() {
  main=""
  [ "$kind" = plain ] || main=$(service_pid)
  for at in $(running "$program" daemon); do
    named=$(tr '\0' '\n' <"/proc/$at/environ" 2>/dev/null | sed -n 's/^BASCULE_STATE=//p')
    if [ "$at" != "$main" ] && { [ -z "$named" ] || [ "$named" = "$state" ]; }; then echo "$at"; fi
  done
  for at in $(holder); do if [ "$at" != "$main" ]; then echo "$at"; fi; done
}

# Start the program in place as the service, in the place of the one that runs. The old one has
# up to 100 s to end by itself: it may be waiting for Claude Code.
restart_service() {
  mark
  case $kind in
    systemd)
      # shellcheck disable=SC2046
      stop 100 $(strays)
      wait_for_claude "$(service_pid)"
      systemctl --user reset-failed "$UNIT" >/dev/null 2>&1 || true
      systemctl --user restart "$UNIT" || return 1 ;;
    plain)
      # shellcheck disable=SC2046
      stop 100 $(strays)
      leave env PATH="$svc_path" DISABLE_AUTOUPDATER=1 "$program" daemon ;;
    launchd)
      launchctl print "$domain" >/dev/null 2>&1 || return 2 # nobody is logged in (ssh)
      if launchctl print "$domain/$ID" >/dev/null 2>&1; then
        wait_for_claude "$(service_pid)"
        launchctl bootout "$domain/$ID" >/dev/null 2>&1 || true
        # bootout comes back before the service has ended, and launchd then refuses to load it
        # again ("Bootstrap failed: 5: Input/output error").
        tries=500
        while [ "$tries" -gt 0 ] && launchctl print "$domain/$ID" >/dev/null 2>&1; do sleep 0.2; tries=$((tries - 1)); done
      fi
      # shellcheck disable=SC2046
      stop 100 $(strays)
      tries=30
      until launchctl bootstrap "$domain" "$plist" 2>"$work/error" || launchctl print "$domain/$ID" >/dev/null 2>&1; do
        tries=$((tries - 1))
        [ "$tries" -gt 0 ] || { warn "$(cat "$work/error")"; return 1; }
        sleep 1
      done ;;
  esac
  counted=$(starts)
  [ "$kind" != plain ] || counted=0
}

# The service answers as version $1 within $2 seconds. When it does not, $why says how. (Seconds and
# looks: a computer put to sleep meanwhile finds the time gone by when it wakes up.)
answers() {
  mark
  why="" looks=0
  began=$(date +%s)
  while :; do
    look; looks=$((looks + 1))
    [ "$is" != "$1" ] || return 0
    past=$(($(date +%s) - began))
    if [ "$past" -ge 3 ]; then
      now=$(starts)
      if [ -n "$now" ] && [ -n "$counted" ] && [ $((now - counted)) -ge 3 ]; then
        why="its service ends as soon as it starts"; return 1
      fi
    fi
    if [ "$past" -ge "$2" ] && [ "$looks" -ge $(($2 / 4)) ]; then
      why="its service did not answer within $2 seconds"; return 1
    fi
    sleep 1
  done
}

# The service that answered is still the same one a minute later, and answers.
lasts() {
  first=$it
  tries=12
  while [ "$tries" -gt 0 ]; do
    sleep 5; tries=$((tries - 1))
    look; same || return 1
  done
  answers "$1" 60 && same
}

# (A look without an answer says nothing: the computer may be busy.)
same() {
  [ -n "$first" ] || first=$it
  [ -z "$it" ] || [ "$it" = "$first" ] || { why="its service ended within a minute"; return 1; }
}

# What the service said last, for the person or for update.log.
last_words() {
  case $kind in
    systemd) journalctl --user -u "$UNIT" -n 5 --no-pager -o cat 2>/dev/null || true ;;
    launchd) tail -n 5 "$HOME/Library/Logs/ClaudeBascule.log" 2>/dev/null || true ;;
  esac
}

# ---- what is installed ---------------------------------------------------------------------------

# Copy the extension $1 over the one in place. Its folder stays the same: a browser that loaded it
# through the desktop's file portal (Flatpak) keeps a link to the folder itself. The manifest goes
# last: its version says that the rest is there.
put_extension() {
  [ -f "$1/manifest.json" ] || return 0
  (cd "$1" && find . -type d) | while IFS= read -r at; do mkdir -p "$ext/$at" || exit 1; done || return 1
  { (cd "$1" && find . -type f ! -path ./manifest.json); echo ./manifest.json; } | while IFS= read -r at; do
    { rm -f "$ext/$at.new" && cp "$1/$at" "$ext/$at.new" && mv -f "$ext/$at.new" "$ext/$at"; } || exit 1
  done || return 1
}

# What is in place, kept whole until the new version has proved itself.
keep_previous() {
  # The last version tried here did not get that far (its install was cut, its service does not
  # answer), or is the one that is installed again: the one kept then is still the last that worked.
  if [ -f "$trial/trial.json" ] && [ -s "$prev/version" ] \
    && { [ ! -f "$trial/placed" ] || [ "$was" != "$from" ] || [ "$want" = "$from" ]; }; then
    from=$(cat "$prev/version")
    return 0
  fi
  [ -n "$from" ] || return 0
  rm -rf "$work/kept"; mkdir -p "$work/kept"
  if [ "$kind" = launchd ]; then
    # A clone (APFS) takes no room.
    cp -cRp "$app" "$work/kept/app" 2>/dev/null || cp -Rp "$app" "$work/kept/app" || return 1
  else
    for at in bascule bascule-app; do
      [ -e "$bin/$at" ] || continue
      # The same file under a second name: it takes no room, and coming back needs none.
      { [ ! -L "$bin/$at" ] && ln "$bin/$at" "$work/kept/$at" 2>/dev/null; } || cp -p "$bin/$at" "$work/kept/$at" || return 1
    done
    if [ -d "$ext" ]; then cp -R "$ext" "$work/kept/chrome-extension" || return 1; fi
  fi
  printf '%s\n' "$from" >"$work/kept/version" || return 1
  rm -rf "$prev"
  mv "$work/kept" "$prev"
}

# From here on, the service of the new version counts its starts, and asks for the previous
# programs itself when it keeps ending after this script is done (update.rs, `on_start`). $1 brings
# this script, for that.
begin_trial() {
  rm -rf "$trial"
  # Nothing to go back to: a first install, or the same version again.
  if [ -z "$from" ] || [ "$from" = "$want" ]; then rm -rf "$prev"; return 0; fi
  mkdir -p "$trial" || return 1
  if [ -f "$1" ]; then cp "$1" "$trial/install.sh"; fi
  printf '{"version": "%s", "from": "%s", "at_ms": %s000}\n' "$want" "$from" "$(date +%s)" >"$trial/trial.json"
}

end_trial() { rm -rf "$trial" "$prev"; }

# Put the programs of folder $1 beside those in place, ready: nothing changed if it fails. Those
# that come back are linked rather than copied, which needs no room.
prepare() {
  [ "$kind" != launchd ] || return 0
  mkdir -p "$bin"
  for at in bascule bascule-app; do
    rm -f "$bin/.$at.new"
    [ -f "$1/$at" ] || continue
    { [ "$1" = "$prev" ] && ln "$1/$at" "$bin/.$at.new" 2>/dev/null; } || cp "$1/$at" "$bin/.$at.new" || return 1
    chmod 0755 "$bin/.$at.new" || return 1
    flush "$bin/.$at.new"
  done
}

# Put them in place. The service's program goes first, in one step: whatever stops this script,
# the service that starts next is a whole one, and it has the rest installed again when the
# extension's version is not its own.
put() {
  if [ "$kind" = launchd ]; then
    swap_app "$1/app" || return 1
    mkdir -p "$bin"
    ln -sfn "$program" "$bin/bascule" || true
    put_extension "$app/Contents/Resources/chrome-extension" || warn "the browser extension could not be updated"
  else
    for at in bascule bascule-app; do
      [ ! -f "$bin/.$at.new" ] || mv -f "$bin/.$at.new" "$bin/$at" || return 1
    done
    put_extension "$1/chrome-extension" || warn "the browser extension could not be updated"
  fi
}

# Swap the app and folder $1 in one step (the programs know how since this script does).
swap_app() {
  if [ ! -d "$app" ]; then mv "$1" "$app"; return; fi
  for at in "$1/Contents/MacOS/bascule" "$program"; do
    if "$at" setup-step swap "$1" "$app" 2>/dev/null; then return 0; fi
  done
  # Between two older versions: two steps.
  rm -rf "$1.old"
  mv "$app" "$1.old" || return 1
  if ! mv "$1" "$app"; then mv "$1.old" "$app"; return 1; fi
  mv "$1.old" "$1"
}

# ---- around the programs -----------------------------------------------------------------------------

# The folders of the service's PATH where Claude Code is. Those it had are kept while `claude` is
# still there: an install run from ssh or a script, whose PATH has no `claude`, must not take it
# from the service.
find_claude() {
  dirs=""
  known=$(command -v claude 2>/dev/null || true)
  look_in "$(dirname "${known:-/nowhere/claude}")"
  old=""
  case $kind in
    systemd) old=$(sed -n 's/^Environment="\{0,1\}PATH=\([^"]*\)"\{0,1\}$/\1/p' "$conf/systemd/user/$UNIT" 2>/dev/null | sed 's/%%/%/g') ;;
    launchd) old=$(sed -n 's|.*<key>PATH</key><string>\(.*\)</string>.*|\1|p' "$plist" 2>/dev/null | sed 's/&lt;/</g; s/&gt;/>/g; s/&amp;/\&/g') ;;
    plain) old=$(sed -n 's/^Exec=env "\{0,1\}PATH=\([^"]*\)"\{0,1\} DISABLE.*/\1/p' "$conf/autostart/claude-bascule-service.desktop" 2>/dev/null || true) ;;
  esac
  ifs=$IFS; IFS=:
  for at in $old; do look_in "$at"; done
  IFS=$ifs
  if [ -z "$dirs" ] && [ ! -x "$HOME/.local/bin/claude" ]; then
    known=$(limited 5 "${SHELL:-/bin/sh}" -lc 'command -v claude' 2>/dev/null </dev/null | tail -n 1 || true)
    look_in "$(dirname "${known:-/nowhere/claude}")"
    nvm="" # the version of Node.js Claude Code was last installed with
    for at in "$HOME"/.nvm/versions/node/*/bin; do
      # shellcheck disable=SC3013
      if [ -x "$at/claude" ] && { [ -z "$nvm" ] || [ "$at/claude" -nt "$nvm/claude" ]; }; then nvm=$at; fi
    done
    for at in "$HOME/.claude/local" "$HOME/.npm-global/bin" "$nvm" "$HOME/.volta/bin" "$HOME/.bun/bin" /opt/homebrew/bin; do
      [ -n "$dirs" ] || look_in "$at"
    done
  fi
  [ -n "$dirs" ] || [ -x "$HOME/.local/bin/claude" ] \
    || warn "Claude Code (claude) was not found on this machine: install it first, Claude Bascule switches its account."
}

look_in() {
  case "$1" in /*) ;; *) return 0 ;; esac
  [ -x "$1/claude" ] && [ "$1" != "$HOME/.local/bin" ] || return 0
  case ":$dirs:" in *":$1:"*) ;; *) dirs="${dirs:+$dirs:}$1" ;; esac
}

# The proxy of the shell this is run from, for the service, which does not see it (proxy.rs reads
# it when nothing else says it). One written by hand in the service's file is kept too: that file is
# written again below.
keep_proxy() {
  names="HTTPS_PROXY https_proxy ALL_PROXY all_proxy HTTP_PROXY http_proxy NO_PROXY no_proxy NODE_EXTRA_CA_CERTS SSL_CERT_FILE"
  if [ "$kind" = launchd ]; then to="$state/proxy.env"; else to="$conf/bascule/proxy.env"; fi
  found=""
  for at in $names; do
    if [ -z "$by_app" ]; then eval "value=\${$at:-}"; else value=""; fi
    if [ -z "$value" ] && [ ! -f "$to" ]; then
      case $kind in
        systemd) value=$(sed -n "s/^Environment=\"\{0,1\}$at=\([^\"]*\)\"\{0,1\}\$/\1/p" "$conf/systemd/user/$UNIT" 2>/dev/null | sed 's/%%/%/g') ;;
        launchd) value=$(sed -n "s|.*<key>$at</key><string>\(.*\)</string>.*|\1|p" "$plist" 2>/dev/null | sed 's/&amp;/\&/g') ;;
      esac
    fi
    [ -z "$value" ] || found="$found$at=$value
"
  done
  case "$found" in
    *[Pp][Rr][Oo][Xx][Yy]=*) (umask 077 && mkdir -p "$(dirname "$to")" && printf '%s' "$found" >"$to.new" && mv -f "$to.new" "$to") ;;
    # GitHub was reached without one from here.
    *) if [ -z "$by_app" ] && [ -z "$archive" ]; then rm -f "$to"; fi ;;
  esac
}

# Write file $1 from stdin, in one step, when its text changed.
save() {
  mkdir -p "$(dirname "$1")" && cat >"$1.new" || return 1
  if cmp -s "$1.new" "$1"; then rm -f "$1.new"; return 0; fi
  mv -f "$1.new" "$1" || return 1
  changed=1
}

# A browser that finds the extension's native messaging host: $1 is its configuration folder.
write_host() {
  [ -d "$1" ] || return 0
  browser=1
  save "$1/NativeMessagingHosts/$ID.json" <<EOF
{
  "name": "$ID",
  "description": "Claude Bascule",
  "path": "$(json "$program")",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$EXT_ID/"]
}
EOF
}

# How the service starts, the same for every version: written before the programs change.
write_service() {
  changed=""
  case $kind in
    systemd)
      svc_path="$bin${dirs:+:$dirs}:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
      for at in bascule.service bascule-observer.service; do # earlier development installs
        [ -f "$conf/systemd/user/$at" ] || continue
        systemctl --user disable --now "$at" >/dev/null 2>&1 || true
        rm -f "$conf/systemd/user/$at"
      done
      # Started again whatever ended it, however often, unless another service has the place (exit
      # code 4). KillMode, TimeoutStopSec: only the service is asked to end, and it has the time to
      # wait for a `claude` it runs. NotifyAccess, WatchdogSignal: for the watchdog the service asks
      # for itself.
      save "$conf/systemd/user/$UNIT" <<EOF || return 1
[Unit]
Description=Claude Bascule (switches Claude Code between your accounts)
Documentation=https://github.com/$REPO
StartLimitIntervalSec=0

[Service]
ExecStart="$(unit "$program")" daemon
Restart=always
RestartSec=5
RestartPreventExitStatus=4
NotifyAccess=main
WatchdogSignal=SIGKILL
KillMode=mixed
TimeoutStopSec=90
LimitCORE=0
Environment="PATH=$(unit "$svc_path")"
Environment=DISABLE_AUTOUPDATER=1
Nice=10

[Install]
WantedBy=default.target
EOF
      if [ -n "$changed" ] || [ "$(property NeedDaemonReload)" = yes ]; then systemctl --user daemon-reload || return 75; fi
      systemctl --user --quiet enable "$UNIT" || return 75
      # From an install made before systemd answered: the service would start twice.
      rm -f "$conf/autostart/claude-bascule-service.desktop" ;;
    plain)
      svc_path="$bin${dirs:+:$dirs}:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
      # No systemd user session: start with the desktop session instead.
      save "$conf/autostart/claude-bascule-service.desktop" <<EOF || return 1
[Desktop Entry]
Type=Application
Name=Claude Bascule service
Exec=env $(entry "PATH=$svc_path") DISABLE_AUTOUPDATER=1 $(entry "$program") daemon
NoDisplay=true
X-GNOME-Autostart-enabled=true
EOF
      ;;
    launchd)
      svc_path="$HOME/.local/bin${dirs:+:$dirs}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
      mkdir -p "$HOME/Library/Logs"
      save "$plist" <<EOF || return 1
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$ID</string>
  <key>ProgramArguments</key>
  <array><string>$(xml "$program")</string><string>daemon</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>$(xml "$svc_path")</string>
    <key>DISABLE_AUTOUPDATER</key><string>1</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ExitTimeOut</key><integer>90</integer>
  <key>ProcessType</key><string>Background</string>
  <key>StandardErrorPath</key><string>$(xml "$HOME/Library/Logs/ClaudeBascule.log")</string>
</dict>
</plist>
EOF
      ;;
  esac
}

# The menu entry and the browsers. A failure here changes nothing for the service.
write_desktop() {
  if [ "$kind" = launchd ]; then
    sup="$HOME/Library/Application Support"
    for at in "Google/Chrome" "Google/Chrome Beta" "Chromium" "BraveSoftware/Brave-Browser" "Microsoft Edge" "Vivaldi"; do
      write_host "$sup/$at" || return 1
    done
    return 0
  fi
  for at in google-chrome google-chrome-beta chromium BraveSoftware/Brave-Browser microsoft-edge vivaldi; do
    write_host "$conf/$at" || return 1
  done
  icons="$data/icons/hicolor"
  mkdir -p "$icons/256x256/apps" "$icons/scalable/apps" || return 1
  cp "$new/claude-bascule.png" "$icons/256x256/apps/claude-bascule.png" || return 1
  if [ -f "$new/claude-bascule.svg" ]; then cp "$new/claude-bascule.svg" "$icons/scalable/apps/claude-bascule.svg" || return 1; fi
  save "$data/applications/claude-bascule.desktop" <<EOF || return 1
[Desktop Entry]
Type=Application
Name=Claude Bascule
GenericName=Claude account switcher
Comment=Switch Claude Code between your accounts before a usage limit
Exec=$(entry "$window")
Icon=claude-bascule
Terminal=false
Categories=Utility;Development;
StartupWMClass=claude-bascule
EOF
  # Earlier development installs used other names.
  rm -f "$data/applications/bascule.desktop" "$icons/256x256/apps/bascule.png"
  # Launchers notice a new icon when its folders and the desktop entry change.
  touch "$icons" "$icons/scalable/apps" "$icons/256x256/apps" "$data/applications/claude-bascule.desktop"
  update-desktop-database "$data/applications" >/dev/null 2>&1 || true
  gtk-update-icon-cache -q -t -f "$icons" >/dev/null 2>&1 || true
}

# What the service uses a browser with, where there is one: a11y.rs looks for the same Python programs in
# the same order, and says what is missing once it needs it.
check_browser_tools() {
  [ -n "$browser" ] || return 0
  try="from gi.repository import Gio, GLib"
  if ! limited 10 /usr/bin/python3 -I -c "$try" >/dev/null 2>&1 \
    && ! limited 10 env PATH="$svc_path" python3 -I -c "$try" >/dev/null 2>&1; then
    warn "For Claude in Chrome to follow your account, Claude Bascule needs Python's GLib bindings. Install them with your package manager, for example:"
    warn "  Debian/Ubuntu: sudo apt install python3-gi    Fedora: sudo dnf install python3-gobject    Arch: sudo pacman -S python-gobject"
  fi
  if [ ! -f /usr/share/dbus-1/services/org.a11y.Bus.service ]; then
    warn "For Claude in Chrome to follow your account, Claude Bascule needs the desktop's accessibility service: install at-spi2-core, then log out and in."
  fi
}

# ---- the window ----------------------------------------------------------------------------------------

# Open the window on the version in place: again when it was open, or as asked. Again, it is told so:
# it comes back as it was, minimised or not, and takes the keyboard from nobody.
open_window() {
  shown=$(running "$window")
  if [ -n "$by_app" ]; then [ -n "$shown" ] || return 0
  elif [ -n "$no_launch" ]; then return 0; fi
  screen=${DISPLAY:-}${WAYLAND_DISPLAY:-}
  if [ "$kind" != launchd ] && [ -z "$screen" ]; then
    # Run from elsewhere (ssh): only a window that is open is, on the screen systemd knows of.
    [ -n "$shown" ] && printf '%s\n' "$manager" | grep -qE '^(WAYLAND_)?DISPLAY=.' || return 0
  fi
  # shellcheck disable=SC2086
  stop 5 $shown
  if [ "$kind" = launchd ]; then
    if [ -n "$by_app" ]; then open -g "$app" --args --after-update || true; else open "$app" || true; fi
    return 0
  fi
  set -- "$window" ${by_app:+--after-update}
  # KillMode: a browser that a link of the window opened stays when the window goes.
  if ! { command -v systemd-run >/dev/null 2>&1 \
    && systemd-run --user --collect --quiet --unit "claude-bascule-app-$$-$(date +%s)" -p KillMode=process \
      ${DISPLAY:+"--setenv=DISPLAY=$DISPLAY"} ${WAYLAND_DISPLAY:+"--setenv=WAYLAND_DISPLAY=$WAYLAND_DISPLAY"} \
      ${XAUTHORITY:+"--setenv=XAUTHORITY=$XAUTHORITY"} "$@" >/dev/null 2>&1; }; then
    leave "$@"
  fi
}

# ---- Claude Code's folder ---------------------------------------------------------------------------------

# This shell's Claude Code keeps its files elsewhere than in ~/.claude, which the service cannot see.
# `bascule status` compares the two folders, takes this one when nobody is signed in to the other, and
# says so (then fails when there is no account yet). The service ends to start again there: only once it
# is no longer watched, and where nothing else does it, it is started from here.
tell_folder() {
  if [ -n "$by_app" ] || [ -z "${CLAUDE_CONFIG_DIR:-}" ]; then return 0; fi
  limited 60 "$program" status 2>&1 >/dev/null | grep -F -- "$CLAUDE_CONFIG_DIR" >&2
  if ! answers "$want" 60 && ! { restart_service && answers "$want" 60; }; then
    warn "Claude Bascule $want is installed, but $why"
  fi
}

# ---- going back -----------------------------------------------------------------------------------------

unlist() { # a version someone installs by hand is given another chance
  if grep -qxF -- "$1" "$bad" 2>/dev/null; then grep -vxF -- "$1" "$bad" >"$bad.new" || true; mv -f "$bad.new" "$bad"; fi
}
list_bad() { unlist "$1"; printf '%s\n' "$1" >>"$bad"; }

# Version $1 is in place. Those up to 0.18.1 do not keep the note of whose sign-in Claude Code's place
# holds (vault/moves.rs): left there, it would tell the version that follows them what is no longer true.
drop_note() { [ "$1" = 0.0.0 ] || newer "$1" 0.18.1 || rm -f "$state/switch.json"; }

# Version $want does not work here ($why): the programs of $from come back, and the service never
# installs $want again on its own. With an argument, it is the system that kept it from being put
# in place or started, which says nothing of the version. Ends the script.
go_back() {
  set +e
  what=$why
  last_words
  if [ -z "$from" ] || [ "$from" = "$want" ] || [ ! -s "$prev/version" ]; then
    fail 6 "Claude Bascule $want is installed, but $what"
  fi
  warn "Claude Bascule $want: $what. Back to $from."
  # The new program says it in the person's language, whatever the version that comes back knows.
  teller="$work/teller"
  mkdir -p "$work"
  if [ "$kind" = launchd ]; then teller="$(program_in "$prev")" # where the swap leaves it
  else ln "$program" "$teller" 2>/dev/null || cp "$program" "$teller" 2>/dev/null || true; fi
  # Of no use any more: a full disk needs that room for what comes back.
  rm -rf "$new" "$work/kept" "${work:?}/$asset"
  if ! prepare "$prev" || ! put "$prev"; then
    fail 6 "Claude Bascule $want does not work here ($what), and version $from could not be put back"
  fi
  rm -rf "$trial"
  restart_service || true
  if ! answers "$from" 120; then
    last_words
    fail 6 "neither Claude Bascule $want nor $from works here: $why"
  fi
  drop_note "$from"
  if [ -n "${1:-}" ]; then
    unlist "$from"
    open_window
    rm -rf "$prev"
    fail 1 "Claude Bascule $want is not installed: $what"
  fi
  # Only now: when neither works, the version is not what is wrong.
  unlist "$from"
  list_bad "$want"
  BASCULE_STATE="$state" limited 30 "$teller" setup-step went-back "$want" "$from" "$what" ${by_app:+--notify} >/dev/null 2>&1 || true
  open_window
  rm -rf "$prev"
  fail 4 "Claude Bascule $want does not work here ($what): version $from is back"
}

# ---- the install -----------------------------------------------------------------------------------------

clean() {
  code=$?
  trap '' INT TERM HUP
  if [ "$code" != 0 ] && [ -z "$said" ]; then paint 31 "Error: the installer stopped (exit code $code)" >&2; fi
  [ -n "$locked" ] || return 0
  # One that was held for too long: another has taken its place since.
  holder=$(cat "$state/update-lock/pid" 2>/dev/null || true)
  [ "${holder:-$$}" = $$ ] || return 0
  # Stopped between the two, by something nothing here foresees: the service does not stay as it was.
  if [ -n "$swapped" ]; then restart_service || true; fi
  rm -rf "$work"
  if [ "$kind" != launchd ]; then rm -f "$bin/.bascule.new" "$bin/.bascule-app.new"; fi
  rm -rf "$state/update-lock"
}

main() {
  # This install's options: what it starts (the service, the window) must not keep them.
  want=${CLAUDE_BASCULE_VERSION:-}
  want=${want#v}
  archive=${CLAUDE_BASCULE_ARCHIVE:-}
  no_launch=${CLAUDE_BASCULE_NO_LAUNCH:-}
  by_app=${CLAUDE_BASCULE_RELAUNCH:-}   # started by Claude Bascule: its service, or its window
  asked=${CLAUDE_BASCULE_ASKED:-}       # with it: someone clicked "Update"
  put_back=${CLAUDE_BASCULE_PUT_BACK:-} # started by a service that keeps ending
  unset CLAUDE_BASCULE_VERSION CLAUDE_BASCULE_ARCHIVE CLAUDE_BASCULE_NO_LAUNCH CLAUDE_BASCULE_RELAUNCH
  unset CLAUDE_BASCULE_ASKED CLAUDE_BASCULE_PUT_BACK BASCULE_STATE BASCULE_VAULT BASCULE_CONFIG BASCULE_CLAUDE_DIR
  said="" locked="" swapped="" why="" was="" is="" it="" manager="" svc_path="" browser="" counted=0 bin="" conf="" data=""
  find_system
  new="$work/new"

  (umask 077 && mkdir -p "$state")
  mkdir -p "$own"
  trap clean EXIT
  trap 'exit 130' INT TERM HUP
  lock
  # What an install that was cut left.
  rm -rf "$work"
  if [ "$kind" = launchd ]; then rm -rf "$app.new"; else rm -f "$bin/.bascule.new" "$bin/.bascule-app.new"; fi
  mkdir -p "$work"

  if [ -n "$put_back" ]; then
    want=$(sed -n 's/.*"version": "\([^"]*\)".*/\1/p' "$trial/trial.json")
    from=$(cat "$prev/version" 2>/dev/null || true)
    by_app=1
    find_claude
    write_service || true
    why="its service keeps ending"
    trap '' INT TERM HUP
    go_back
  fi

  from=$(version_of "$program")
  leaving=$from
  # The "Update" button up to 0.18.1 names no version, and may pass on the one its window was
  # installed with (Linux without systemd): it means the latest.
  if [ -n "$by_app" ] && [ -z "$archive" ] && { [ -z "$want" ] || ! newer "$want" "$from"; }; then want="" asked=1; fi
  if [ -n "$by_app" ] && [ -z "$asked" ] && grep -qxF -- "$want" "$bad" 2>/dev/null; then
    fail 5 "Claude Bascule $want did not work on this computer: it is not installed again on its own"
  fi
  # An installer that a stalled network held for long: a newer version came meanwhile.
  if [ -n "$by_app" ] && [ -n "$want" ] && [ -n "$from" ] && newer "$from" "$want"; then
    fail 1 "Claude Bascule $from is already installed, newer than $want"
  fi

  get_release
  find_claude
  look; was=$is
  keep_proxy || warn "the proxy could not be kept for the service"
  write_service || fail $? "the service could not be set up: nothing was changed"
  keep_previous || fail 3 "the programs in place could not be kept: nothing was changed"
  prepare "$new" || fail 3 "the new programs could not be written: nothing was changed"
  if [ "$kind" != launchd ]; then script="$new/install.sh"; else script="$new/app/Contents/Resources/install.sh"; fi
  knows=""
  if [ -f "$script" ]; then knows=1; fi
  begin_trial "$script" || fail 3 "nothing can be written in $state: nothing was changed"

  # From here to the new service's start, nothing the person does cuts it, nor any failure that is not
  # looked at.
  trap '' INT TERM HUP
  set +e
  if ! put "$new"; then why="its programs could not be put in place"; go_back anyway; fi
  swapped=1
  [ ! -d "$trial" ] || touch "$trial/placed"
  if [ -z "$by_app" ] || [ -n "$asked" ]; then
    unlist "$want"
    # Going back by hand holds: the version left is not installed again by itself.
    if [ -n "$leaving" ] && [ "$want" != 0.0.0 ] && newer "$leaving" "$want"; then list_bad "$leaving"; fi
  fi
  started=0
  restart_service || started=$?
  swapped=""
  if [ "$started" = 2 ]; then
    say "Claude Bascule $want is installed: it starts at your next login."
    exit 0
  fi
  if [ "$started" != 0 ]; then why="its service could not be started"; go_back anyway; fi
  if ! answers "$want" 120; then
    # The service from before has kept the place, whatever starts it: that says nothing of this version.
    if [ -n "$was" ] && [ "$was" != "$want" ] && [ "$is" = "$was" ]; then
      why="the service of version $was could not be ended"
      go_back anyway
    fi
    go_back
  fi
  drop_note "$want"
  trap 'exit 130' INT TERM HUP
  write_desktop || warn "the menu entry or the browsers' files could not be written"
  open_window
  say "Claude Bascule $want answers. Making sure that it stays (a minute)…"
  if ! lasts "$want"; then trap '' INT TERM HUP; go_back; fi

  # A version from before this script does not follow its trial: it has passed it.
  [ -n "$knows" ] || end_trial

  if [ "$kind" = plain ]; then
    say "No systemd session here: the service starts with the desktop, or with the first 'bascule' command, window or Claude Code session (once its mod is installed) that finds it stopped."
  fi
  if [ "$kind" != launchd ]; then
    # The window needs WebKitGTK 4.1.
    if command -v ldconfig >/dev/null 2>&1 && ! ldconfig -p 2>/dev/null | grep -q 'libwebkit2gtk-4.1'; then
      warn "The window needs WebKitGTK 4.1. Install it with your package manager, for example:"
      warn "  Debian/Ubuntu: sudo apt install libwebkit2gtk-4.1-0    Fedora: sudo dnf install webkit2gtk4.1    Arch: sudo pacman -S webkit2gtk-4.1"
    fi
    check_browser_tools
  fi
  case ":$PATH:" in *":$bin:"*) ;; *) warn "Add $bin to your PATH to use the 'bascule' command." ;; esac
  tell_folder
  say "Claude Bascule is installed."
}

# On the last line: a download of this script that was cut runs nothing.
main "$@"
