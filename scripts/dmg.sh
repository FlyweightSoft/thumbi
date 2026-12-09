#!/bin/bash
# The DMG without a Developer ID or notarization (what the release ships
# until signing secrets are set up) (scripts/release.sh does the signed + notarized release):
# Thumbi.app (ad-hoc signed when no signing identity is installed) with an
# /Applications shortcut, compressed.
#   scripts/dmg.sh       → target/release/bundle/Thumbi-<version>-macos-<arch>.dmg
# THUMBI_NO_LSP=1 leaves out the SQL language servers (see bundle.sh).
set -euo pipefail
cd "$(dirname "$0")/.."
version="${THUMBI_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
out="target/release/bundle"
app="$out/Thumbi.app"
dmg="$out/Thumbi-${version}-macos-$(uname -m).dmg"

THUMBI_VERSION="$version" scripts/bundle.sh
codesign --verify --deep --strict "$app"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
ditto "$app" "$stage/Thumbi.app"
ln -s /Applications "$stage/Applications"
rm -f "$dmg"
hdiutil create -volname "Thumbi ${version}" -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null
hdiutil verify "$dmg" >/dev/null
shasum -a 256 "$dmg"
echo "$dmg"
