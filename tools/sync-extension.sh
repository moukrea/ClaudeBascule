#!/usr/bin/env bash
# Copy the files the Connector's popup shares with the app (strings, account icons, logo, fonts)
# into the extension's folder, which has no build step and is loaded unpacked as it is.
#   tools/sync-extension.sh           write the copies (extension/chrome/shared)
#   tools/sync-extension.sh --check   fail when the copies differ from app/ui (CI)
set -euo pipefail
cd "$(dirname "$0")/.."
dest=extension/chrome/shared
files=(i18n.js avatars.js dom.js LICENSE-lucide logo.svg squircle.svg
  fonts/ibm-plex-sans-latin-400-normal.woff2 fonts/ibm-plex-sans-latin-500-normal.woff2
  fonts/ibm-plex-sans-latin-600-normal.woff2 fonts/OFL-IBM-Plex.txt)
if [ "${1:-}" = "--check" ]; then
  bad=0
  for f in "${files[@]}"; do
    cmp -s "app/ui/$f" "$dest/$f" || { echo "::error::$dest/$f differs from app/ui/$f: run tools/sync-extension.sh"; bad=1; }
  done
  extra=$(cd "$dest" && find . -type f | sed 's|^\./||' | sort)
  want=$(printf '%s\n' "${files[@]}" | sort)
  [ "$extra" = "$want" ] || { echo "::error::$dest holds other files than the shared ones: run tools/sync-extension.sh"; bad=1; }
  exit $bad
fi
rm -rf "$dest"
mkdir -p "$dest/fonts"
for f in "${files[@]}"; do cp "app/ui/$f" "$dest/$f"; done
