#!/bin/bash
# Release CI: sign the Windows and Linux downloads in dist/ for in-app
# updates and list them in dist/updates.json, published with the release.
# Copies of Thumbi on Windows and Linux (the tar.gz build) read it from
# releases/latest/download/updates.json and install a file only when its
# SHA-256 and signature match (src/update_feed.rs). The signatures are
# Sparkle's (the same key as the macOS updates).
#   SPARKLE_ED_KEY  the private key (secret)   VERSION  e.g. 0.2.2
set -euo pipefail
[ -s assets/sparkle-public-key.txt ] || { echo "::warning::no assets/sparkle-public-key.txt: no update feed"; exit 0; }
[ -n "${SPARKLE_ED_KEY:-}" ] || { echo "::warning::no SPARKLE_ED_KEY secret: no update feed"; exit 0; }

sparkle="$(scripts/fetch-sparkle.sh)"
key="$RUNNER_TEMP/sparkle.key"
trap 'rm -f "$key"' EXIT
printf '%s' "$SPARKLE_ED_KEY" > "$key"

lines=""
for f in dist/Thumbi-"$VERSION"-windows-*.msi dist/Thumbi-"$VERSION"-windows-*.zip \
         dist/Thumbi-"$VERSION"-linux-x86_64.tar.gz; do
  [ -f "$f" ] || continue
  signature="$("$sparkle/bin/sign_update" --ed-key-file "$key" "$f" | sed -n 's/.*edSignature="\([^"]*\)".*/\1/p')"
  [ -n "$signature" ] || { echo "update-feed: no signature for $f" >&2; exit 1; }
  lines+="$(basename "$f") $(shasum -a 256 "$f" | cut -d' ' -f1) $signature"$'\n'
done
[ -n "$lines" ] || { echo "update-feed: no Windows or Linux downloads in dist/" >&2; exit 1; }

printf '%s' "$lines" | VERSION="$VERSION" python3 -c '
import json, os, sys
files = {}
for line in sys.stdin.read().splitlines():
    name, sha256, signature = line.split(" ")
    files[name] = {"sha256": sha256, "signature": signature}
json.dump({"version": os.environ["VERSION"], "files": files}, open("dist/updates.json", "w"), indent=2)
'
cat dist/updates.json
