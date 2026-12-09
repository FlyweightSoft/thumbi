#!/bin/bash
# Sparkle (https://sparkle-project.org), the macOS updater Thumbi.app embeds,
# downloaded once into target/ and checked against its published checksum.
# Prints the folder holding Sparkle.framework and bin/ (sign_update,
# generate_keys).
#   scripts/fetch-sparkle.sh
set -euo pipefail
cd "$(dirname "$0")/.."
version=2.10.1
sha256=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
dir="$(pwd)/target/sparkle-$version"
if [ ! -d "$dir/Sparkle.framework" ]; then
  mkdir -p target
  archive="target/Sparkle-$version.tar.xz"
  curl -fsSL -o "$archive" \
    "https://github.com/sparkle-project/Sparkle/releases/download/$version/Sparkle-$version.tar.xz"
  echo "$sha256  $archive" | shasum -a 256 -c - >/dev/null \
    || { echo "fetch-sparkle: checksum mismatch for $archive" >&2; rm -f "$archive"; exit 1; }
  rm -rf "$dir.part" && mkdir -p "$dir.part"
  tar -xJf "$archive" -C "$dir.part"
  rm -f "$archive"
  mv "$dir.part" "$dir"
fi
echo "$dir"
