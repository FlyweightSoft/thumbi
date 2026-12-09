#!/bin/bash
# Put the SQL language server sqls (used for MySQL / MariaDB) into
# <dest>/sqls as a universal binary.
#   scripts/bundle-sqls.sh <dest>
# Source: $THUMBI_SQLS_SRC (a built binary), else built from the tagged
# release with Go (the published macOS build is x86_64 only and cgo-less).
set -euo pipefail
dest="$1"
version="${THUMBI_SQLS_VERSION:-v0.2.48}"
mkdir -p "$dest"
dest=$(cd "$dest" && pwd)
if [ -n "${THUMBI_SQLS_SRC:-}" ]; then
  cp -f "$THUMBI_SQLS_SRC" "$dest/sqls"
else
  command -v go >/dev/null || { echo "bundle-sqls: needs Go" >&2; exit 1; }
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  git clone -q --depth 1 --branch "$version" https://github.com/sqls-server/sqls "$tmp/src"
  if [ "$(uname -s)" = Darwin ]; then
    for arch in arm64 amd64; do
      cc_arch=$([ "$arch" = amd64 ] && echo x86_64 || echo arm64)
      (cd "$tmp/src" && CGO_ENABLED=1 GOARCH=$arch CC="clang -arch $cc_arch" GOFLAGS=-mod=mod \
        go build -trimpath -ldflags "-s -w" -o "$tmp/sqls-$arch" .)
    done
    lipo -create -output "$dest/sqls" "$tmp/sqls-arm64" "$tmp/sqls-amd64"
  else
    (cd "$tmp/src" && CGO_ENABLED=1 GOFLAGS=-mod=mod \
      go build -trimpath -ldflags "-s -w" -o "$dest/sqls" .)
  fi
fi
chmod +x "$dest/sqls"
if [ "$(uname -s)" = Darwin ]; then
  codesign --force --sign - "$dest/sqls" 2>/dev/null
fi
echo "bundled sqls $version"
