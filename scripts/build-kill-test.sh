#!/usr/bin/env bash
# Interrupt `mosaic build` and check that it never leaves a file that opens
# with anything but the old or the new elements.
#   build-kill-test.sh <mosaic binary> <input.osm.pbf> <old.osm.pbf> <work dir> [points]
#
# Each run starts from a build of <old.osm.pbf> at the output path, which
# the build of <input.osm.pbf> replaces. Two ways to stop it: kill -9 at
# even fractions of an undisturbed build's time, and an abort half way
# through write k of the output (MOSAIC_CRASH_AT_WRITE) for an even sample
# of k up to the number of writes. After each, the output must not open,
# or hold the old elements untouched (stopped before the output was
# replaced), or the new ones in a file that passes `verify` (the build had
# finished, or was stopped after its superblock reached the file). No
# scratch file may be left behind, and a file that does not open must be
# replaced by the next build. The output's temporary file, which kill -9
# leaves before the first commit, is counted and removed.
set -uo pipefail
M=$1; IN=$2; OLD=$3; W=$4; POINTS=${5:-20}
mkdir -p "$W"
failed=0
no() { echo "FAIL: $*"; failed=1; }
dig() { "$M" digest "$1" 2> /dev/null | sed 's/^generation [0-9]* //'; }
"$M" build "$OLD" "$W/old.mosaic" --tmp "$W" > /dev/null || exit 1
"$M" build "$IN" "$W/new.mosaic" --tmp "$W" > /dev/null || exit 1
A=$(dig "$W/old.mosaic"); B=$(dig "$W/new.mosaic")
[ "$A" != "$B" ] || { echo "old and new hold the same elements"; exit 2; }
declare -A seen=()

# Interrupt the build started by "$@" with `stop` and judge what is left.
judge() {
  local what=$1 code=$2
  local left
  left=$(find "$W" -name 'mosaic-*.tmp' | wc -l)
  [ "$left" -eq 0 ] || { no "$what: $left scratch files left"; find "$W" -name 'mosaic-*.tmp' -delete; }
  # A build writes the output under a temporary name and renames it at its
  # first commit. kill -9 before that leaves the temporary file, which the
  # next build of the same PID removes. It is counted and removed here.
  left=$(find "$W" -name 'out.mosaic.*.tmp' | wc -l)
  if [ "$left" -gt 0 ]; then
    seen[temporary-left]=$((${seen[temporary-left]:-0} + 1))
    find "$W" -name 'out.mosaic.*.tmp' -delete
  fi
  local d
  d=$(dig "$W/out.mosaic")
  if [ -z "$d" ]; then
    seen[does-not-open]=$((${seen[does-not-open]:-0} + 1))
    # What is left is replaced by the next build.
    "$M" build "$IN" "$W/out.mosaic" --tmp "$W" > /dev/null 2>&1 || no "$what: a build does not replace what is left"
  elif [ "$d" = "$A" ]; then
    seen[old]=$((${seen[old]:-0} + 1))
  elif [ "$d" = "$B" ]; then
    # Finished, or stopped once the superblock had reached the file.
    [ "$("$M" verify "$W/out.mosaic" 2>&1 | tail -1)" = consistent ] || no "$what: finished file is not consistent"
    seen[new]=$((${seen[new]:-0} + 1))
  else
    no "$what: the output opens with other elements (exit $code)"
  fi
}

fresh() { cp "$W/old.mosaic" "$W/out.mosaic"; rm -f "$W/out.mosaic.lock"; }

# kill -9 at fractions of the build time.
t0=$(date +%s.%N)
"$M" build "$IN" "$W/out.mosaic" --tmp "$W" > /dev/null
T=$(echo "$(date +%s.%N) - $t0" | bc)
echo "an undisturbed build takes $T s"
for i in $(seq 1 "$POINTS"); do
  fresh
  at=$(echo "$T * $i / $POINTS" | bc -l)
  "$M" build "$IN" "$W/out.mosaic" --tmp "$W" > /dev/null 2>&1 &
  pid=$!
  sleep "$at"
  kill -9 "$pid" 2> /dev/null
  wait "$pid"; code=$?
  judge "kill at $at s" "$code"
done

# Abort in write k. First find how many writes a build makes.
n=1
while :; do
  fresh
  MOSAIC_CRASH_AT_WRITE=$n "$M" build "$IN" "$W/out.mosaic" --tmp "$W" > /dev/null 2>&1 && break
  n=$((n * 2))
done
lo=$((n / 2)); hi=$n
while [ $((hi - lo)) -gt 1 ]; do
  mid=$(((lo + hi) / 2)); fresh
  if MOSAIC_CRASH_AT_WRITE=$mid "$M" build "$IN" "$W/out.mosaic" --tmp "$W" > /dev/null 2>&1; then hi=$mid; else lo=$mid; fi
done
N=$lo
echo "an undisturbed build makes $N writes"
for k in $( (seq 1 $(((N + POINTS - 1) / POINTS)) "$N"; seq $((N > 3 ? N - 3 : 1)) "$N") | sort -nu); do
  fresh
  MOSAIC_CRASH_AT_WRITE=$k "$M" build "$IN" "$W/out.mosaic" --tmp "$W" > /dev/null 2>&1
  judge "abort in write $k" $?
done

for s in "${!seen[@]}"; do echo "$s: ${seen[$s]}"; done
rm -f "$W/old.mosaic" "$W/new.mosaic" "$W/out.mosaic" "$W"/*.lock
[ $failed -eq 0 ] && echo "no interrupted build left a file that opens with other elements"
exit "$failed"
