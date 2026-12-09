#!/bin/bash
# Build a signed + notarized + stapled Thumbi.app and DMG (needs a Developer ID).
#   scripts/release.sh
#   → target/release/bundle/Thumbi-<version>-macos-arm64.dmg
#
# Notarization credentials, whichever is set:
#   - App Store Connect API key (CI): NOTARY_KEY_PATH, NOTARY_KEY_ID, NOTARY_ISSUER_ID
#   - a keychain profile (local):     $THUMBI_NOTARY_PROFILE (default "thumbi"),
#     made once by scripts/setup-release.sh.
# THUMBI_SKIP_NOTARIZE=1 skips notarization (local tests only).
set -euo pipefail
cd "$(dirname "$0")/.."
version="${THUMBI_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
out="target/release/bundle"
app="$out/Thumbi.app"
dmg="$out/Thumbi-${version}-macos-arm64.dmg"

# notarize <file to submit> <file to staple the ticket to>
notarize() {
  if [ -n "${THUMBI_SKIP_NOTARIZE:-}" ]; then
    echo "release: notarization skipped"
    return
  fi
  if [ -n "${NOTARY_KEY_PATH:-}" ]; then
    xcrun notarytool submit "$1" --key "$NOTARY_KEY_PATH" --key-id "$NOTARY_KEY_ID" \
      --issuer "$NOTARY_ISSUER_ID" --wait --timeout 30m
  else
    xcrun notarytool submit "$1" --keychain-profile "${THUMBI_NOTARY_PROFILE:-thumbi}" --wait --timeout 30m
  fi
  xcrun stapler staple "$2"
}

# Signed with the Developer ID (hardened runtime, timestamp) by bundle.sh.
THUMBI_VERSION="$version" scripts/bundle.sh
codesign --verify --deep --strict "$app"
identity=$(codesign -dvv "$app" 2>&1 | sed -n 's/^Authority=\(Developer ID Application:.*\)/\1/p' | head -1)
[ -n "$identity" ] || { echo "release: Thumbi.app isn't signed with a Developer ID" >&2; exit 1; }

# Notarize the app itself first, so a copy taken out of the DMG keeps its ticket.
zip="$out/Thumbi-notarize.zip"
ditto -c -k --keepParent "$app" "$zip"
notarize "$zip" "$app"
rm -f "$zip"

# DMG with an /Applications shortcut, signed and notarized too.
stage=$(mktemp -d)
ditto "$app" "$stage/Thumbi.app"
ln -s /Applications "$stage/Applications"
rm -f "$dmg"
hdiutil create -volname "Thumbi ${version}" -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null
rm -rf "$stage"
codesign --force --timestamp --sign "$identity" "$dmg"
notarize "$dmg" "$dmg"

# What a user's Gatekeeper will say.
if [ -z "${THUMBI_SKIP_NOTARIZE:-}" ]; then
  spctl -a -vv -t exec "$app"
  spctl -a -vv -t open --context context:primary-signature "$dmg"
fi

shasum -a 256 "$dmg"
echo "$dmg"
