#!/bin/bash
# Build Thumbi.app: release binary + Info.plist + the app icon
# (assets/icon/compiled/, made from assets/icon/Thumbi.icon by compile-icon.sh).
#   scripts/bundle.sh            → target/release/bundle/Thumbi.app
# THUMBI_NO_LSP=1 leaves out the SQL language servers (no downloads, no Go);
# the editor then uses its built-in completions.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$(pwd)"
cargo build --release
app="$root/target/release/bundle/Thumbi.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/thumbi "$app/Contents/MacOS/Thumbi"
# The icon. Thumbi.icns is required; Assets.car (the macOS 26 Icon Composer
# icon, made by scripts/compile-icon.sh with Xcode 26+) is used when present.
[ -f "$root/assets/icon/compiled/Thumbi.icns" ] || { echo "bundle: missing assets/icon/compiled/Thumbi.icns" >&2; exit 1; }
cp "$root/assets/icon/compiled/Thumbi.icns" "$app/Contents/Resources/Thumbi.icns"
icon_name_key=""
if [ -f "$root/assets/icon/compiled/Assets.car" ]; then
  cp "$root/assets/icon/compiled/Assets.car" "$app/Contents/Resources/Assets.car"
  icon_name_key="<key>CFBundleIconName</key><string>Thumbi</string>"
fi
# pg_dump / pg_restore / psql + their libraries, relocatable (Backup / Restore
# work without Homebrew or PostgreSQL on the Mac).
"$root/scripts/bundle-pgtools.sh" "$app/Contents/Resources/pgtools"
# SQL completions + linter (postgres-language-server), no npm needed.
if [ -z "${THUMBI_NO_LSP:-}" ]; then
  "$root/scripts/bundle-pgls.sh" "$app/Contents/Resources/bin"
  # (Built with Go. Without it the app is still made; MySQL / MariaDB
  # editors then use the built-in completions.)
  "$root/scripts/bundle-sqls.sh" "$app/Contents/Resources/bin" \
    || echo "bundle: left out sqls (MySQL completions); install Go to include it" >&2
fi
# Speech to text for New Issue, with macOS 26's own engine (macos/speech.swift).
"$root/scripts/bundle-speech.sh" "$app/Contents/Resources/bin"
# In-app updates (Sparkle), once the release signing key is set up
# (scripts/setup-updates.sh writes its public half to
# assets/sparkle-public-key.txt). Without it, or with THUMBI_NO_UPDATES=1, no
# Sparkle.framework is bundled and Thumbi never looks for a new version.
update_keys=""
if [ -z "${THUMBI_NO_UPDATES:-}" ] && [ -s "$root/assets/sparkle-public-key.txt" ]; then
  sparkle="$("$root/scripts/fetch-sparkle.sh")"
  mkdir -p "$app/Contents/Frameworks"
  ditto "$sparkle/Sparkle.framework" "$app/Contents/Frameworks/Sparkle.framework"
  # The newest release's feed; Sparkle checks it once a day, downloads an
  # update in the background, and checks its signature before using it.
  update_keys="<key>SUFeedURL</key><string>https://github.com/flyweightsoft/thumbi/releases/latest/download/appcast.xml</string>
  <key>SUPublicEDKey</key><string>$(tr -d '[:space:]' < "$root/assets/sparkle-public-key.txt")</string>
  <key>SUEnableAutomaticChecks</key><true/>
  <key>SUAutomaticallyUpdate</key><true/>
  <key>SUScheduledCheckInterval</key><integer>86400</integer>
  <key>SUVerifyUpdateBeforeExtraction</key><true/>"
fi
# Licenses of everything bundled (PostgreSQL tools, readline, OpenSSL, …).
"$root/scripts/notices.sh" > "$app/Contents/Resources/THIRD_PARTY_NOTICES.md"
# The MIT license of the code this app is built from travels with every copy.
cp "$root/LICENSE" "$app/Contents/Resources/LICENSE"
cp "$root/NOTICE" "$app/Contents/Resources/NOTICE"
version="${THUMBI_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Thumbi</string>
  <key>CFBundleDisplayName</key><string>Thumbi</string>
  <key>CFBundleIdentifier</key><string>com.internal.thumbi</string>
  <key>CFBundleExecutable</key><string>Thumbi</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${THUMBI_BUILD:-$version}</string>
  <key>CFBundleIconFile</key><string>Thumbi</string>
  ${icon_name_key}
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>To write down what you say in a new issue. It stays on this Mac.</string>
  <key>NSHumanReadableCopyright</key><string>© 2026 flyweightsoft.</string>
  ${update_keys}
</dict></plist>
PLIST
# Sparkle's own programs, innermost first (as Sparkle's docs order them).
sign_sparkle() {
  local fw="$app/Contents/Frameworks/Sparkle.framework"
  [ -d "$fw" ] || return 0
  codesign --force "$@" "$fw/Versions/B/XPCServices/Installer.xpc"
  codesign --force "$@" --preserve-metadata=entitlements "$fw/Versions/B/XPCServices/Downloader.xpc"
  codesign --force "$@" "$fw/Versions/B/Autoupdate"
  codesign --force "$@" "$fw/Versions/B/Updater.app"
  codesign --force "$@" "$fw"
}
# Distribution signature: a Developer ID, hardened runtime,
# timestamped (what notarization needs). $THUMBI_DIST_IDENTITY overrides.
dist="${THUMBI_DIST_IDENTITY:-$(security find-identity -v -p codesigning 2>/dev/null \
  | sed -n 's/.*"\(Developer ID Application:[^"]*\)".*/\1/p' | head -1)}"
if [ -n "$dist" ]; then
  # Nested code first (the pg tools), then the app.
  for f in "$app"/Contents/Resources/pgtools/lib/* "$app"/Contents/Resources/pgtools/bin/* \
           "$app"/Contents/Resources/bin/*; do
    [ -e "$f" ] || continue
    codesign --force --options runtime --timestamp --sign "$dist" "$f"
  done
  sign_sparkle --options runtime --timestamp --sign "$dist"
  # (The hardened runtime keeps the microphone from both without this.)
  mic="$root/macos/microphone.entitlements"
  if [ -e "$app/Contents/Resources/bin/thumbi-speech" ]; then
    codesign --force --options runtime --timestamp --sign "$dist" --entitlements "$mic" \
      "$app/Contents/Resources/bin/thumbi-speech"
  fi
  codesign --force --options runtime --timestamp --sign "$dist" --entitlements "$mic" \
    --identifier com.internal.thumbi "$app"
else
  # No Developer ID: sign the whole bundle ad hoc (nested code first). A
  # bundle without a seal is reported as "damaged" on other Macs; an ad-hoc
  # one opens after System Settings ▸ Privacy & Security ▸ Open Anyway.
  for f in "$app"/Contents/Resources/pgtools/lib/* "$app"/Contents/Resources/pgtools/bin/* \
           "$app"/Contents/Resources/bin/*; do
    [ -e "$f" ] || continue
    codesign --force --sign - "$f"
  done
  sign_sparkle --sign -
  codesign --force --sign - --identifier com.internal.thumbi "$app"
fi
echo "$app"
