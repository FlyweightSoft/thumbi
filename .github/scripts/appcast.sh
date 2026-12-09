#!/bin/bash
# Release CI: sign the macOS DMG for in-app updates and write the update feed
# (target/release/bundle/appcast.xml), published with the release. Copies of
# Thumbi read it from releases/latest/download/appcast.xml, and Sparkle
# installs the DMG only when its signature matches the public key built into
# the app (assets/sparkle-public-key.txt, made by scripts/setup-updates.sh).
#   SPARKLE_ED_KEY  the private key (secret)   VERSION  e.g. 0.2.2
#   THUMBI_BUILD    the build number the app carries as CFBundleVersion
set -euo pipefail
bundle=target/release/bundle
dmg="$bundle/Thumbi-$VERSION-macos-arm64.dmg"
[ -s assets/sparkle-public-key.txt ] || { echo "::warning::no assets/sparkle-public-key.txt: no update feed"; exit 0; }
[ -f "$dmg" ] || { echo "appcast: missing $dmg" >&2; exit 1; }

sparkle="$(scripts/fetch-sparkle.sh)"
key="$RUNNER_TEMP/sparkle.key"
trap 'rm -f "$key"' EXIT
printf '%s' "$SPARKLE_ED_KEY" > "$key"
# → sparkle:edSignature="…" length="…"
signature="$("$sparkle/bin/sign_update" --ed-key-file "$key" "$dmg")"
case "$signature" in *edSignature=*) ;; *) echo "appcast: sign_update gave no signature" >&2; exit 1 ;; esac

url="https://github.com/$GITHUB_REPOSITORY/releases/download/v$VERSION/$(basename "$dmg")"
cat > "$bundle/appcast.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>Thumbi</title>
    <item>
      <title>Thumbi $VERSION</title>
      <sparkle:version>$THUMBI_BUILD</sparkle:version>
      <sparkle:shortVersionString>$VERSION</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>14.0</sparkle:minimumSystemVersion>
      <sparkle:releaseNotesLink>https://github.com/$GITHUB_REPOSITORY/releases/tag/v$VERSION</sparkle:releaseNotesLink>
      <pubDate>$(date -u "+%a, %d %b %Y %H:%M:%S +0000")</pubDate>
      <enclosure url="$url" type="application/octet-stream" $signature />
    </item>
  </channel>
</rss>
XML
cat "$bundle/appcast.xml"
