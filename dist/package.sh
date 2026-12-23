#!/usr/bin/env bash
# Package release binaries into the archive install.sh expects.
#   dist/package.sh linux  <dir with bascule, bascule-app>  <out dir>  [<version>]
#   dist/package.sh macos  <dir with bascule, bascule-app (universal)>  <out dir>  <version>
# Windows: dist/package.ps1.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
kind=$1 bin=$2 out=$3 version=${4:-0.0.0}
mkdir -p "$out"
stage=$(mktemp -d)
private=$(mktemp -d)
trap 'rm -rf "$stage" "$private"' EXIT

# Sign the macOS app $1 with the releases' own certificate when there is one (MACOS_CERTIFICATE, made by
# tools/macos-certificate.sh): macOS ties the Accessibility permission to who signed the app, so an update keeps it
# (docs/internals.md, "Signing the macOS app"). Without one, an ad-hoc signature, which Apple silicon needs to run it at
# all: macOS then takes each build for another program.
sign_macos() {
  local pem=${MACOS_CERTIFICATE_PEM:-$here/dist/macos-certificate.pem} who=- keychain=""
  if [ -n "${MACOS_CERTIFICATE:-}" ]; then
    # The one macOS knows Claude Bascule by, not just any.
    who=$(openssl x509 -in "$pem" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g')
    keychain="$private/sign.keychain-db"
    local password=claude-bascule line others=()
    (umask 077 && base64 -d <<<"$MACOS_CERTIFICATE" >"$private/certificate.p12")
    security create-keychain -p "$password" "$keychain"
    security unlock-keychain -p "$password" "$keychain"
    security import "$private/certificate.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign >/dev/null
    security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
    # codesign finds a key only in the user's list of keychains (seen with macOS 26, --keychain given or not).
    while IFS= read -r line; do line=${line#*\"}; others+=("${line%\"}"); done < <(security list-keychains -d user)
    security list-keychains -d user -s "$keychain" ${others[@]+"${others[@]}"}
  elif [ -e "$pem" ] && [ -n "${GITHUB_ACTIONS:-}" ]; then
    echo "the secret MACOS_CERTIFICATE is missing: signed otherwise, each Mac would have to allow Claude Bascule again" >&2
    return 1
  elif [ -n "${GITHUB_ACTIONS:-}" ]; then
    echo "::warning::the macOS app has no certificate (tools/macos-certificate.sh): each Mac loses the Accessibility permission with this version"
  fi
  codesign --force --timestamp=none --identifier io.github.moukrea.claudebascule --sign "$who" "$1/Contents/MacOS/bascule"
  codesign --force --timestamp=none --sign "$who" "$1"
  # Both halves of the universal programs: only one of them runs on the computer that builds them.
  codesign --verify --strict --deep --all-architectures "$1"
  # Out of the list again.
  [ -z "$keychain" ] || security delete-keychain "$keychain"
}

# The browser extension says the app's version; the installer comes along, since it is what puts
# the previous version back when this one does not last.
add_files() {
  cp -R "$here/extension/chrome" "$1/chrome-extension"
  perl -pi -e 's/("version":\s*")[^"]*"/${1}'"$version"'"/' "$1/chrome-extension/manifest.json"
  install -m 0755 "$here/dist/install.sh" "$1/install.sh"
}
case "$kind" in
  linux)
    install -m 0755 "$bin/bascule" "$bin/bascule-app" "$stage/"
    install -m 0644 "$here/app/icons/icon.png" "$stage/claude-bascule.png"
    install -m 0644 "$here/assets/icon.svg" "$stage/claude-bascule.svg"
    add_files "$stage"
    tar -czf "$out/claude-bascule-linux-x86_64.tar.gz" -C "$stage" .
    ;;
  macos)
    app="$stage/Claude Bascule.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    install -m 0755 "$bin/bascule" "$bin/bascule-app" "$app/Contents/MacOS/"
    cp "$here/app/icons/icon.icns" "$app/Contents/Resources/icon.icns"
    add_files "$app/Contents/Resources"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Claude Bascule</string>
  <key>CFBundleDisplayName</key><string>Claude Bascule</string>
  <key>CFBundleIdentifier</key><string>io.github.moukrea.bascule</string>
  <key>CFBundleExecutable</key><string>bascule-app</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
    sign_macos "$app"
    tar -czf "$out/claude-bascule-macos-universal.tar.gz" -C "$stage" "Claude Bascule.app"
    ;;
  *) echo "unknown kind $kind" >&2; exit 2 ;;
esac
