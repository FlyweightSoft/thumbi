#!/usr/bin/env bash
set -euo pipefail

if ! command -v cargo >/dev/null; then
    . "$HOME/.cargo/env"
fi
cd "$(dirname "$0")/.."
cargo build --locked --release

bin_dir="$HOME/.local/bin"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/thumbi" "$bin_dir/thumbi"
scripts/bundle-pgls.sh "$bin_dir"
scripts/bundle-sqls.sh "$bin_dir"
install -Dm644 assets/icon/thumbi-1024.png "$data_dir/icons/hicolor/1024x1024/apps/thumbi.png"
install -Dm644 assets/icon/thumbi.svg "$data_dir/icons/hicolor/scalable/apps/thumbi.svg"
install -Dm644 assets/linux/thumbi.desktop "$data_dir/applications/thumbi.desktop"
echo "Installed Thumbi to $bin_dir/thumbi"
