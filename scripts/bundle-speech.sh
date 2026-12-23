#!/bin/bash
# Build thumbi-speech, which turns speech into text (macos/speech.swift).
#   scripts/bundle-speech.sh <folder>
# It needs the macOS 26 SDK (Xcode 26 or later): the newest Xcode with one is
# looked for. Without it the app is still made, without the microphone; a
# release (CI) fails instead.
set -euo pipefail
cd "$(dirname "$0")/.."
out="$1"
sdk() { xcrun --sdk macosx --show-sdk-version 2>/dev/null | cut -d. -f1; }
if [ "$(sdk)" -lt 26 ]; then
  while read -r xcode; do
    export DEVELOPER_DIR="$xcode/Contents/Developer"
    [ "$(sdk)" -ge 26 ] && break
    unset DEVELOPER_DIR
  done < <(printf '%s\n' /Applications/Xcode*.app | sort -rV)
fi
if [ "$(sdk)" -lt 26 ]; then
  echo "bundle: left out thumbi-speech (the microphone); it needs Xcode 26" >&2
  [ -z "${CI:-}" ]
  exit
fi
mkdir -p "$out"
# (Named main.swift, as a program's top-level code has to be.)
build="$(mktemp -d)"
trap 'rm -rf "$build"' EXIT
cp macos/speech.swift "$build/main.swift"
xcrun --sdk macosx swiftc -O -swift-version 5 -target "$(uname -m)-apple-macos26.0" \
  "$build/main.swift" -o "$out/thumbi-speech"
