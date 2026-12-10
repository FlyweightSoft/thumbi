#!/bin/bash
# Build pg_dump / pg_restore / psql (and the OpenSSL + MIT Kerberos they load)
# from source for an older macOS than this Mac's, so the bundled tools run on
# every Mac the app does. Homebrew's copies are built for the macOS they were
# installed on (libssl / libcrypto: this Mac's own release).
#   scripts/build-pgtools.sh     → target/pgtools/{bin,lib,versions}
# scripts/bundle-pgtools.sh uses target/pgtools when it exists.
# Needs the Xcode command line tools (clang, make, perl, bison, flex).
set -euo pipefail
cd "$(dirname "$0")/.."
root="$(pwd)"
export MACOSX_DEPLOYMENT_TARGET="${THUMBI_MACOS_MIN:-14.0}"
pg="${THUMBI_PG_VERSION:-17.12}"
ssl="${THUMBI_OPENSSL_VERSION:-3.6.2}"
krb="${THUMBI_KRB5_VERSION:-1.21.3}"
work="$root/target/pgtools-build"
prefix="$root/target/pgtools"
jobs=$(sysctl -n hw.ncpu)
mkdir -p "$work"
rm -rf "$prefix"

# fetch <url> <sha256>: download into $work once, check it, unpack it fresh.
fetch() {
  local file
  file="$work/$(basename "$1")"
  [ -f "$file" ] || curl -fsSL -o "$file" "$1"
  echo "$2  $file" | shasum -a 256 -c - >/dev/null \
    || { echo "build-pgtools: checksum mismatch for $file" >&2; exit 1; }
  tar -xf "$file" -C "$work"
}
# The checksums of the default versions; a different version needs its own.
pg_sha="${THUMBI_PG_SHA256:-9cf136a703d8ee2f83465c43be4e9e8e7930c82b0bfba13be7e2537be769ac55}"
ssl_sha="${THUMBI_OPENSSL_SHA256:-aaf51a1fe064384f811daeaeb4ec4dce7340ec8bd893027eee676af31e83a04f}"
krb_sha="${THUMBI_KRB5_SHA256:-b7a4cd5ead67fb08b980b21abd150ff7217e85ea320c9ed0c6dadd304840ad35}"

# OpenSSL: libraries + headers only. /etc/ssl is where macOS keeps cert.pem,
# so sslrootcert=system finds the roots on any Mac.
rm -rf "$work/openssl-$ssl"
fetch "https://github.com/openssl/openssl/releases/download/openssl-$ssl/openssl-$ssl.tar.gz" "$ssl_sha"
(cd "$work/openssl-$ssl" \
  && ./Configure "darwin64-$(uname -m)-cc" --prefix="$prefix" --openssldir=/etc/ssl \
       shared no-tests no-docs no-module >/dev/null \
  && make -j"$jobs" build_libs >/dev/null && make install_dev >/dev/null)

# MIT Kerberos (GSSAPI logins). Its own crypto: no PKINIT, so no OpenSSL.
rm -rf "$work/krb5-$krb"
fetch "https://kerberos.org/dist/krb5/${krb%.*}/krb5-$krb.tar.gz" "$krb_sha"
(cd "$work/krb5-$krb/src" \
  && ./configure --prefix="$prefix" --disable-nls --disable-pkinit \
       --without-system-verto --without-keyutils >/dev/null \
  && make -j"$jobs" >/dev/null && make install >/dev/null)

# PostgreSQL: libpq and the three client programs. psql uses the system's
# libedit; zlib is the system's too.
rm -rf "$work/postgresql-$pg"
fetch "https://ftp.postgresql.org/pub/source/v$pg/postgresql-$pg.tar.bz2" "$pg_sha"
(cd "$work/postgresql-$pg" \
  && PATH="$prefix/bin:$PATH" ./configure --prefix="$prefix" --with-ssl=openssl --with-gssapi \
       --with-libedit-preferred --without-icu \
       --with-includes="$prefix/include" --with-libraries="$prefix/lib" >/dev/null \
  && make -j"$jobs" -C src/interfaces/libpq install >/dev/null \
  && make -j"$jobs" -C src/bin/pg_dump install >/dev/null \
  && make -j"$jobs" -C src/bin/psql install >/dev/null)

# What scripts/notices.sh reports (same shape as `brew list --versions`).
printf 'libpq %s\nopenssl@3 %s\nkrb5 %s\n' "$pg" "$ssl" "$krb" > "$prefix/versions"
"$prefix/bin/pg_dump" --version
echo "$prefix"
