#!/bin/bash
# A compressed disk image of a folder.
#   scripts/make-dmg.sh <volume name> <folder> <out.dmg>
# hdiutil now and then fails with "Resource busy" while macOS (Spotlight, the
# malware scan) still reads the files just written: it is tried again.
set -euo pipefail
name="$1" folder="$2" dmg="$3"
for try in 1 2 3 4 5; do
  rm -f "$dmg"
  if hdiutil create -volname "$name" -srcfolder "$folder" -ov -format UDZO "$dmg" >/dev/null; then
    exit 0
  fi
  [ "$try" = 5 ] || { echo "make-dmg: trying again" >&2; sleep $((try * ${THUMBI_DMG_WAIT:-5})); }
done
echo "make-dmg: couldn't make $dmg" >&2
exit 1
