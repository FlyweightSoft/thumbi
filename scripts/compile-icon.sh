#!/bin/bash
# Compile the app icon into assets/icon/compiled/, which bundle.sh copies into
# Thumbi.app. Run it after changing the icon, on a Mac, and commit the result.
#
# - With Xcode 26+: assets/icon/Thumbi.icon (Icon Composer) becomes Assets.car
#   + Thumbi.icns. CI runners' actool can't compile this format (Xcode 26
#   crashes on macOS 15).
# - Without it: only Thumbi.icns, drawn from assets/icon/thumbi-full.svg. That
#   art fills the whole square, edge to edge, so macOS 26+ masks it to the
#   standard rounded shape itself. An icns with its own rounded square and a
#   margin (thumbi.svg) is not the exact system shape, and macOS shrinks it onto
#   a grey tile.
set -euo pipefail
cd "$(dirname "$0")/.."
out=assets/icon/compiled
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$out"
if xcrun --find actool >/dev/null 2>&1 &&
  xcrun actool --compile "$tmp" --platform macosx \
    --minimum-deployment-target 14.0 --app-icon Thumbi \
    --output-partial-info-plist "$tmp/icon.plist" \
    assets/icon/Thumbi.icon >/dev/null 2>&1 &&
  [ -f "$tmp/Thumbi.icns" ] && [ -f "$tmp/Assets.car" ]; then
  cp "$tmp/Thumbi.icns" "$tmp/Assets.car" "$out/"
  echo "compile-icon: wrote $out/Thumbi.icns and $out/Assets.car"
  exit 0
fi
echo "compile-icon: no Xcode 26+ actool; building Thumbi.icns only (no Assets.car)" >&2
swift scripts/raster-icon.swift assets/icon/thumbi-full.svg "$tmp/Thumbi.iconset"
iconutil -c icns -o "$out/Thumbi.icns" "$tmp/Thumbi.iconset"
echo "compile-icon: wrote $out/Thumbi.icns"
