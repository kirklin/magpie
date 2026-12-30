#!/bin/bash
# Writes the list of the packages of a release, which Magpie looks at to update
# itself, and signs it with the key of the code signing certificate.
#
# Usage: ./scripts/sign-release.sh <folder with the packages> <version>
# Needs APPLE_CERTIFICATE and APPLE_CERTIFICATE_PASSWORD; see generate-cert.sh.
# Output: <folder>/magpie.update

set -euo pipefail

FOLDER="$1"
VERSION="$2"
KEY="${UPDATE_KEY:-$(dirname "$0")/../assets/update-key.pem}"
LIST="${FOLDER}/magpie.update"

umask 077
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

rm -f "$LIST"
for package in "$FOLDER"/*; do
  jq -n \
    --arg name "$(basename "$package")" \
    --argjson size "$(wc -c < "$package")" \
    --arg sha256 "$(openssl dgst -sha256 -r "$package" | cut -d ' ' -f 1)" \
    '{$name, $size, $sha256}'
done | jq -s --arg version "$VERSION" '{$version, packages: .}' > "$WORK/list"

# generate-cert.sh writes the format that macOS reads, which OpenSSL 3 calls legacy.
printf '%s' "$APPLE_CERTIFICATE" | base64 --decode > "$WORK/certificate.p12"
openssl pkcs12 -legacy -in "$WORK/certificate.p12" -passin env:APPLE_CERTIFICATE_PASSWORD \
  -nocerts -noenc -out "$WORK/key.pem"

openssl dgst -sha256 -sign "$WORK/key.pem" -out "$WORK/signature" "$WORK/list"
# With another key, no Magpie out there would install this release.
openssl dgst -sha256 -verify "$KEY" -signature "$WORK/signature" "$WORK/list"

{
  openssl base64 -A -in "$WORK/signature"
  echo
  cat "$WORK/list"
} > "$LIST"
chmod 644 "$LIST"
