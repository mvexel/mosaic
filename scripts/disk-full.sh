#!/usr/bin/env bash
# Fill the file system of a directory and check that apply and build fail
# cleanly when it runs out of space.
#
#   disk-full.sh <mosaic binary> <file.mosaic> <diff.osc.gz> <input.osm.pbf> <dir>
#
# <dir> must be on a small file system of its own, for example on macOS:
#
#   hdiutil create -size 64m -fs HFS+ -volname full full.dmg
#   hdiutil attach -mountpoint /tmp/full full.dmg
#
# For each amount of room left, the diff is applied to a copy of the file.
# The apply succeeds, or it fails and leaves the old elements, in a file
# that verifies and takes the diff once there is room again. A build with
# too little room fails and leaves no file that opens; a build over a file
# that was there fails and leaves that file as it was.
set -euo pipefail
M=$1; FILE=$2; DIFF=$3; PBF=$4; D=$5
ERR=$(mktemp)  # not on the full file system
rm -f "$D/filler"
dig() { "$M" digest "$1" 2>/dev/null | sed 's/^generation [0-9]* //'; }
# Leave about $1 bytes free.
fill() {
  rm -f "$D/filler"
  sync
  local avail
  avail=$(( $(df -Pk "$D" | awk 'NR==2 {print $4}') * 1024 ))
  if [ "$avail" -gt "$1" ]; then
    dd if=/dev/zero of="$D/filler" bs=4096 count=$(( (avail - $1) / 4096 )) 2>/dev/null || true
  fi
  sync
}
cp "$FILE" "$D/a.mosaic"
A=$(dig "$D/a.mosaic")
cp "$FILE" "$D/b.mosaic"
"$M" apply "$D/b.mosaic" "$DIFF" > /dev/null
B=$(dig "$D/b.mosaic")
rm -f "$D/b.mosaic" "$D/b.mosaic.lock"
[ "$A" != "$B" ] || { echo "the diff changes nothing"; exit 2; }
failed=0; ok=0
for room in 0 4096 16384 65536 131072 262144 1048576 8388608; do
  rm -f "$D/filler"
  cp "$FILE" "$D/c.mosaic"
  dig "$D/c.mosaic" > /dev/null # makes the lock file while there is room
  fill "$room"
  if "$M" apply "$D/c.mosaic" "$DIFF" > /dev/null 2> "$ERR"; then
    [ "$(dig "$D/c.mosaic")" = "$B" ] || { echo "room $room: apply succeeded with other elements"; exit 1; }
    ok=$((ok + 1))
  else
    grep -qiE "no space|too large" "$ERR" || { echo "room $room: apply failed otherwise: $(cat "$ERR")"; exit 1; }
    [ "$(dig "$D/c.mosaic")" = "$A" ] || { echo "room $room: the failed apply changed the elements"; exit 1; }
    "$M" verify "$D/c.mosaic" > /dev/null 2>&1 || { echo "room $room: inconsistent after the failed apply"; exit 1; }
    rm -f "$D/filler"
    "$M" apply "$D/c.mosaic" "$DIFF" > /dev/null
    [ "$(dig "$D/c.mosaic")" = "$B" ] || { echo "room $room: apply with room gives other elements"; exit 1; }
    failed=$((failed + 1))
    echo "room $room: $(tail -n 1 "$ERR")"
  fi
done
rm -f "$D/c.mosaic" "$D/c.mosaic.lock" "$D/a.mosaic" "$D/a.mosaic.lock"
echo "apply: $failed failed and left the old state, then took the diff; $ok succeeded"
mkdir -p "$D/tmp"
fill 131072
if "$M" build --tmp "$D/tmp" "$PBF" "$D/built.mosaic" > /dev/null 2> "$ERR"; then
  echo "build: succeeded with little room; not tested"
else
  echo "build: $(tail -n 1 "$ERR")"
  if "$M" digest "$D/built.mosaic" > /dev/null 2>&1; then echo "build: a failed build left a file that opens"; exit 1; fi
  echo "build: failed, and left a file that does not open"
fi
rm -f "$D/filler" "$D/built.mosaic" "$D/built.mosaic.lock"
# Over a file that was there: for each amount of room, the build fails
# somewhere else, and the old file must come through each time.
for room in 0 65536 131072 262144 1048576; do
  rm -f "$D/filler"
  cp "$FILE" "$D/built.mosaic"
  "$M" digest "$D/built.mosaic" > /dev/null
  fill "$room"
  if "$M" build --tmp "$D/tmp" "$PBF" "$D/built.mosaic" > /dev/null 2> "$ERR"; then
    echo "rebuild, room $room: succeeded"
  else
    [ "$(dig "$D/built.mosaic")" = "$A" ] || { echo "rebuild, room $room: the failed build changed the old file"; exit 1; }
    ls "$D" | grep -q '\.tmp$' && { echo "rebuild, room $room: a temporary file was left"; exit 1; }
    echo "rebuild, room $room: failed, the old file is as it was: $(tail -n 1 "$ERR")"
  fi
done
rm -rf "$D/filler" "$D/tmp" "$D/built.mosaic" "$D/built.mosaic.lock" "$ERR"
