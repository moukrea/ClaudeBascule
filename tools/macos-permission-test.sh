#!/usr/bin/env bash
# macOS, on GitHub's runners only: an update keeps the Accessibility permission. Two versions are packaged as the release
# does it (dist/package.sh), with a certificate made for this test, and put one after the other where the installer puts
# them; the permission is given to the first one in the runner's own list (no person is there to tick it), and the
# second one, started by launchd as the service is, must still have it. Two versions signed otherwise must lose it: that
# is what makes the test one.
set -euo pipefail
[ -n "${GITHUB_ACTIONS:-}" ] || { echo "on a throwaway runner only: it changes the list of the programs macOS trusts" >&2; exit 2; }
here=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d); agent=io.github.moukrea.permission-test; domain="gui/$(id -u)"
db="/Library/Application Support/com.apple.TCC/TCC.db"
app="$HOME/Applications/Claude Bascule.app"
[ ! -e "$app" ] || { echo "$app is there already" >&2; exit 2; }
trap 'launchctl bootout "$domain/$agent" 2>/dev/null || true; rm -rf "$t" "$app"' EXIT

# A stand-in for `bascule`: whether macOS trusts it, asked as the service asks it. Each version is another program.
cat >"$t/bascule.c" <<'EOF'
#include <ApplicationServices/ApplicationServices.h>
#include <stdio.h>
int main(int argc, char **argv) {
  const void *k[] = {kAXTrustedCheckOptionPrompt}, *v[] = {kCFBooleanTrue};
  CFDictionaryRef ask = CFDictionaryCreate(NULL, k, v, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
  FILE *f = fopen(argv[1], "w");
  fprintf(f, "%s %s\n", VERSION, AXIsProcessTrustedWithOptions(argc > 2 ? ask : NULL) ? "trusted" : "refused");
  return fclose(f);
}
EOF
mkdir -p "$HOME/Applications" "$t/1" "$t/2"
for v in 1 2; do
  clang -DVERSION="\"$v\"" -framework ApplicationServices "$t/bascule.c" -o "$t/$v/bascule"
  cp "$t/$v/bascule" "$t/$v/bascule-app"
done
"$here/tools/macos-certificate.sh" "$t/certificate"

install_version() { # version
  rm -rf "$t/x"; mkdir "$t/x"
  "$here/dist/package.sh" macos "$t/$1" "$t/out" "0.0.$1"
  tar -xzf "$t/out/claude-bascule-macos-universal.tar.gz" -C "$t/x"
  rm -rf "$app"; mv "$t/x/Claude Bascule.app" "$app"
}
service() { # what it says of itself, started by launchd ($1: it also asks for the permission)
  rm -f "$t/said"
  cat >"$t/agent.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>Label</key><string>$agent</string><key>RunAtLoad</key><true/><key>ProgramArguments</key>
<array><string>$app/Contents/MacOS/bascule</string><string>$t/said</string>${1:+<string>ask</string>}</array></dict></plist>
EOF
  launchctl bootstrap "$domain" "$t/agent.plist"
  for _ in $(seq 60); do [ -s "$t/said" ] && break; sleep 0.5; done
  launchctl bootout "$domain/$agent" 2>/dev/null || true
  cat "$t/said"
}
# Whom macOS takes the app for: the service, inside it, counts as the app.
requirement() { codesign -d -r- "$app" 2>/dev/null | sed -n 's/.*designated => //p'; }
sql() { sudo sqlite3 "$db" "$1"; }
ours="service = 'kTCCServiceAccessibility' and client = 'io.github.moukrea.bascule'"

run() { # what the second version must be
  sql "delete from access where $ours"
  install_version 1
  local before; before=$(requirement)
  echo "  version 1 is: $before"
  [ "$(service ask)" = "1 refused" ] || { echo "  nobody allowed it yet"; exit 1; }
  sleep 2
  sql "update access set auth_value = 2 where $ours" # what the person's tick does
  [ "$(service)" = "1 trusted" ] || { echo "  the permission was not taken: $(cat "$t/said")"; exit 1; }
  install_version 2
  echo "  version 2 is: $(requirement)"
  service
  [ "$(cat "$t/said")" = "2 $1" ] || exit 1
}
echo "signed with the certificate:"
MACOS_CERTIFICATE=$(cat "$t/certificate/certificate.p12.txt") MACOS_CERTIFICATE_PEM="$t/certificate/certificate.pem" run trusted
echo "signed by each build for itself:"
MACOS_CERTIFICATE="" MACOS_CERTIFICATE_PEM="$t/none" run refused
sql "delete from access where $ours"
echo "An update keeps the permission."
