#!/usr/bin/env bash
# The certificate that signs Claude Bascule for macOS, made once and kept for good. It is self-signed: no Apple account.
# macOS ties the Accessibility permission to it (docs/internals.md, "Signing the macOS app"): with another
# certificate, each Mac has to allow Claude Bascule again.
#
#   tools/macos-certificate.sh        make it: its key goes to the repository's secrets (MACOS_CERTIFICATE, with gh) and
#                                     nowhere else, its public part to dist/macos-certificate.pem, to commit
#   tools/macos-certificate.sh DIR    one for a test, in DIR: certificate.p12.txt (the secret's text), certificate.pem
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
pem="$here/dist/macos-certificate.pem"
if [ $# = 0 ] && [ -e "$pem" ]; then
  echo "$pem is there: the releases are signed with it, and macOS knows Claude Bascule by it. Nothing was made." >&2
  exit 1
fi
umask 077
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cat >"$tmp/request" <<'EOF'
[req]
distinguished_name = name
x509_extensions = use
prompt = no
[name]
CN = Claude Bascule
[use]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
EOF
# A hundred years: nothing replaces it. The old ciphers are those macOS imports; GitHub encrypts the secret itself.
openssl req -x509 -newkey rsa:3072 -nodes -days 36500 -config "$tmp/request" -keyout "$tmp/key" -out "$tmp/certificate.pem" 2>/dev/null
openssl pkcs12 -export -inkey "$tmp/key" -in "$tmp/certificate.pem" -name "Claude Bascule" -passout pass:claude-bascule \
  -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg SHA1 | base64 >"$tmp/certificate.p12.txt"
if [ $# = 0 ]; then
  gh secret set MACOS_CERTIFICATE <"$tmp/certificate.p12.txt"
  cp "$tmp/certificate.pem" "$pem"
  chmod 0644 "$pem"
  echo "The key is in the repository's secrets. Commit $pem: the next release is signed with it."
else
  mkdir -p "$1"
  cp "$tmp/certificate.p12.txt" "$tmp/certificate.pem" "$1/"
fi
