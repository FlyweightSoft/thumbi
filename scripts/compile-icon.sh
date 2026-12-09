#!/bin/bash
# Compile assets/icon/Thumbi.icon (Icon Composer) into assets/icon/compiled/
# (Assets.car + Thumbi.icns), which bundle.sh copies into Thumbi.app. Run it after
# changing the icon, on a Mac with Xcode 26 or later, and commit the result:
# CI runners' actool can't compile this format (Xcode 26 crashes on macOS 15).
set -euo pipefail
cd "$(dirname "$0")/.."
out=assets/icon/compiled
tmp=$(mktemp -d)
xcrun actool --compile "$tmp" --platform macosx \
  --minimum-deployment-target 14.0 --app-icon Thumbi \
  --output-partial-info-plist "$tmp/icon.plist" \
  assets/icon/Thumbi.icon >/dev/null
[ -f "$tmp/Thumbi.icns" ] && [ -f "$tmp/Assets.car" ] || {
  echo "compile-icon: actool produced no icon (need Xcode 26+; have: $(xcodebuild -version | head -1))" >&2
  exit 1
}
mkdir -p "$out"
cp "$tmp/Thumbi.icns" "$tmp/Assets.car" "$out/"
rm -rf "$tmp"
echo "compile-icon: wrote $out/Thumbi.icns and $out/Assets.car"
