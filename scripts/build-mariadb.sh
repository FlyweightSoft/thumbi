#!/bin/bash
# Build the MariaDB server for Local Services on a Mac: MariaDB publishes
# builds for Linux and Windows only. It runs from any folder and loads
# nothing but the system's libraries.
#   scripts/build-mariadb.sh 12.3.4
#   → target/mariadb/mariadb-12.3.4-macos-arm64.tar.gz (and .sha256)
# .github/workflows/mariadb.yml runs it and publishes the result; its
# checksum then goes into src/servers/catalog.rs.
# Needs the Xcode command line tools, and cmake, gnutls and a current bison
# from Homebrew (gnutls is for the client programs, which aren't kept).
set -euo pipefail
cd "$(dirname "$0")/.."
version="${1:?usage: scripts/build-mariadb.sh <version, e.g. 12.3.4>}"
# The source's SHA-256, as mariadb.org lists it.
case "$version" in
  12.3.4) sha=75aae4d48df905734e24a85b955bbcdc43f4b122b450bc4ad2bc92f5d1ac578d ;;
  11.8.10) sha=77d62a86477d5b836da960f5228eb4e13458692ab775f2ad95d55fd4a4d3b117 ;;
  *) echo "build-mariadb: add the checksum of $version's source first" >&2; exit 1 ;;
esac
export MACOSX_DEPLOYMENT_TARGET="${THUMBI_MACOS_MIN:-14.0}"
work="$(pwd)/target/mariadb"
name="mariadb-$version-macos-$(uname -m)"
source="$work/mariadb-$version"
stage="$work/$name"
url="https://archive.mariadb.org/mariadb-$version/source/mariadb-$version.tar.gz"
mkdir -p "$work"
# (Published beside the result: how it was made is part of its source.)
cp scripts/build-mariadb.sh "$work/"

file="$work/mariadb-$version-source.tar.gz"
[ -f "$file" ] || curl -fsSL --retry 3 -o "$file" "$url"
echo "$sha  $file" | shasum -a 256 -c - >/dev/null \
  || { echo "build-mariadb: checksum mismatch for $file" >&2; exit 1; }
rm -rf "$source" "$stage" "$work/build"
tar -xzf "$file" -C "$work"

# Its own copies of TLS, regular expressions and compression, and none of
# the engines and plugins that bring libraries of their own. Homebrew's
# folder is kept out, or its libraries would be linked.
off=()
for plugin in ROCKSDB MROONGA SPIDER CONNECT OQGRAPH COLUMNSTORE SPHINX S3 \
  CRACKLIB_PASSWORD_CHECK AUTH_GSSAPI AUTH_PAM HASHICORP_KEY_MANAGEMENT \
  PROVIDER_BZIP2 PROVIDER_LZ4 PROVIDER_LZMA PROVIDER_LZO PROVIDER_SNAPPY; do
  off+=("-DPLUGIN_$plugin=NO")
done
brew="$(brew --prefix)"
cmake -S "$source" -B "$work/build" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$stage" \
  -DCMAKE_IGNORE_PREFIX_PATH="$brew;/usr/local" \
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
  -DBISON_EXECUTABLE="$brew/opt/bison/bin/bison" \
  -DINSTALL_LAYOUT=STANDALONE \
  -DWITH_SSL=bundled -DWITH_PCRE=bundled -DWITH_ZLIB=bundled -DWITH_LIBFMT=bundled \
  -DWITH_WSREP=OFF -DWITH_MARIABACKUP=OFF -DWITH_UNIT_TESTS=OFF \
  -DWITH_EMBEDDED_SERVER=OFF \
  "${off[@]}"
cmake --build "$work/build" --parallel "$(sysctl -n hw.ncpu)"
cmake --install "$work/build" >/dev/null

# Only the server, what sets up its data, and what checks and repairs it.
# The client programs stay behind: they load GnuTLS, which macOS doesn't
# have, and Thumbi talks to the server itself.
bin="$stage/bin"
mkdir "$stage/keep"
for program in mariadbd my_print_defaults resolveip aria_chk innochecksum; do
  test -x "$bin/$program" || { echo "build-mariadb: no bin/$program" >&2; exit 1; }
  mv "$bin/$program" "$stage/keep/"
done
rm -rf "$bin"
mv "$stage/keep" "$bin"
mv "$stage/lib/plugin" "$stage/plugin"
rm -rf "${stage:?}/lib"
mkdir "$stage/lib"
mv "$stage/plugin" "$stage/lib/plugin"
(cd "$stage" && rm -rf mariadb-test mysql-test sql-bench include man docs support-files \
  share/man share/aclocal share/doc)
(cd "$stage/lib/plugin" && rm -rf ./*test* plugin_name_* ./*example* qa_auth_* auth_0x0100* adt_null* \
  mypluglib* debug_key_management* \
  client_ed25519* caching_sha2_password* sha256_password* parsec.so dialog.so mysql_clear_password* \
  auth_gssapi_client*)
cp "$source/COPYING" "$source/THIRDPARTY" "$stage/"
# The two libraries its build fetches itself: their source goes with
# MariaDB's, their licences into the package.
for library in pcre2 fmt; do
  zips=("$work/build/extra/"*/src/"$library"-*.zip)
  [ ${#zips[@]} = 1 ] && [ -f "${zips[0]}" ] \
    || { echo "build-mariadb: the source of $library isn't there" >&2; exit 1; }
  cp "${zips[0]}" "$work/$(basename "${zips[0]}" .zip)-source.zip"
  unzip -p "${zips[0]}" "*/LICEN[CS]E*" > "$stage/LICENCE-$library.txt"
  grep -qi copyright "$stage/LICENCE-$library.txt"
done
cat > "$stage/README-THUMBI.txt" <<EOF
MariaDB Server $version for macOS ($(uname -m)), built for Thumbi's Local
Services from MariaDB's unchanged source with scripts/build-mariadb.sh
(https://github.com/flyweightsoft/thumbi). The server only: the client
programs are left out.

MariaDB is free software under the GNU General Public License, version 2
(COPYING). Its source is attached to the release this came from, and is
MariaDB's own: $url
SHA-256 $sha
It contains PCRE2 and {fmt} (LICENCE-pcre2.txt, LICENCE-fmt.txt), whose
source is attached there too.

Not an official MariaDB build. MariaDB is a trademark of MariaDB plc.
EOF

# Smaller without symbols; what is changed has to be signed again. Each
# may need only the system's own libraries, and no newer macOS than the app.
bad="$work/bad.txt"
: > "$bad"
find "$stage" -type f \( -perm -u+x -o -name '*.so' -o -name '*.dylib' \) | while read -r f; do
  file -b "$f" | grep -q Mach-O || continue
  strip -x "$f" 2>/dev/null
  codesign --force --sign - "$f" 2>/dev/null
  otool -L "$f" | tail -n +2 | awk '{print $1}' \
    | grep -vE '^(/usr/lib/|/System/Library/|@rpath/|@loader_path/)' \
    | grep -v "/$(basename "$f")$" | sed "s|^|${f#"$stage/"} needs |" >> "$bad" || true
  min=$(vtool -show-build "$f" | awk '/minos/ {print $2; exit}')
  if [ "$(printf '%s\n' "$min" "$MACOSX_DEPLOYMENT_TARGET" | sort -V | tail -1)" != "$MACOSX_DEPLOYMENT_TARGET" ]; then
    echo "${f#"$stage/"} needs macOS $min" >> "$bad"
  fi
done
if [ -s "$bad" ]; then
  echo "build-mariadb: not for every Mac:" >&2
  cat "$bad" >&2
  exit 1
fi

tar -C "$work" -czf "$work/$name.tar.gz" "$name"

# Try it the way Thumbi runs it: unpacked elsewhere, in a folder with a
# space in its name, the build's own folder out of the way.
mv "$stage" "$stage.away"
try="$(mktemp -d)/Application Support"
mkdir -p "$try/programs"
tar -xzf "$work/$name.tar.gz" --strip-components 1 -C "$try/programs"
bin="$try/programs/bin"
socket="$(mktemp -u /tmp/mariadb-try-XXXXXX)"
# (The setup script can't take a --basedir with a space in it.)
(cd "$try/programs" && ./scripts/mariadb-install-db --no-defaults \
  --auth-root-authentication-method=normal --skip-test-db --basedir=. \
  --datadir="$try/data") > "$try/setup.log" 2>&1 \
  || { cat "$try/setup.log"; exit 1; }
"$bin/mariadbd" --no-defaults --basedir="$try/programs" --datadir="$try/data" \
  --port=23306 --bind-address=127.0.0.1 --socket="$socket" > "$try/server.log" 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
# (The client programs of this build do for trying it.)
client=("$work/build/client/mariadb" --no-defaults -h 127.0.0.1 -P 23306 -u root)
for _ in $(seq 60); do
  "${client[@]}" -e 'select 1' >/dev/null 2>&1 && break
  kill -0 "$server" 2>/dev/null || { cat "$try/server.log"; exit 1; }
  sleep 0.5
done
"${client[@]}" -e "create database a; create table a.t (id int primary key, j json, s text) engine=innodb;
  insert into a.t values (1, '{\"k\": 1}', 'é'); select version(), json_value(j, '\$.k'), s from a.t;"
"$work/build/client/mariadb-dump" --no-defaults -h 127.0.0.1 -P 23306 -u root a > "$try/dump.sql"
grep -q "INSERT INTO" "$try/dump.sql"
kill "$server"
wait "$server"
trap - EXIT
rm -rf "$try"
mv "$stage.away" "$stage"

(cd "$work" && shasum -a 256 "$name.tar.gz" | tee "$name.tar.gz.sha256" && du -h "$name.tar.gz")
