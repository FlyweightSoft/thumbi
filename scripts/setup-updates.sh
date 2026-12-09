#!/bin/bash
# One-time setup of in-app updates (Sparkle, macOS). Makes the update signing
# key with Sparkle's own tool, which keeps the private half in your login
# keychain ("Private key for signing Sparkle updates", account "thumbi"),
# stores a copy as the secret SPARKLE_ED_KEY in the GitHub "release"
# environment (the release workflow signs each update with it), and writes
# the public half to assets/sparkle-public-key.txt, which bundle.sh puts in
# Thumbi.app so it accepts only updates signed with this key.
#
# Keep the private key safe: without it, apps already out there can't take
# another update. Safe to re-run: an existing key in the keychain is reused.
#   scripts/setup-updates.sh
set -euo pipefail
cd "$(dirname "$0")/.."
REPO="${THUMBI_REPO:-flyweightsoft/thumbi}"
ENV_NAME=release
ACCOUNT=thumbi

command -v gh >/dev/null || { echo "Install the GitHub CLI: brew install gh" >&2; exit 1; }
gh auth status >/dev/null 2>&1 || { echo "Sign in first: gh auth login" >&2; exit 1; }

sparkle="$(scripts/fetch-sparkle.sh)"
keys="$sparkle/bin/generate_keys"

# Made once; afterwards this only prints the public key again.
"$keys" --account "$ACCOUNT" >/dev/null
public="$("$keys" --account "$ACCOUNT" -p)"
printf '%s\n' "$public" > assets/sparkle-public-key.txt
echo "✓ public key written to assets/sparkle-public-key.txt (commit it)"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
"$keys" --account "$ACCOUNT" -x "$tmp/key"
gh secret set SPARKLE_ED_KEY --repo "$REPO" --env "$ENV_NAME" < "$tmp/key" >/dev/null
echo "✓ secret SPARKLE_ED_KEY saved in the \"$ENV_NAME\" environment of $REPO"
echo
echo "Back up the private key (it is in your login keychain); to export a copy:"
echo "  $keys --account $ACCOUNT -x ~/thumbi-sparkle-key.txt"
