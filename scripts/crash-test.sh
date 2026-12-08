#!/usr/bin/env bash
# Kill `mosaic apply` in the middle of every write it makes and check that
# the file is left in the state before the diff or the state after it.
#
#   crash-test.sh <mosaic binary> <file.mosaic> <diff.osc.gz> <work dir> [max points]
#
# The process is aborted half way through write k (MOSAIC_CRASH_AT_WRITE=k),
# for every k up to the number of writes of an undisturbed apply, or for an
# even sample of them. After each crash the file must open, hold exactly the
# old or the new elements, pass the consistency check, and then take the
# diff. This covers a process crash; power loss also depends on the two
# fsync calls of a commit, which this does not exercise.
#
# A reader holds the file open through each crash and the recovery after
# it (MOSAIC_HOLD_READ): it pinned the old generation, and must read the
# old elements at the end, after two writers have used the file.
#
# PRE_DIFF names a diff applied before the test, so that the commit under
# test finds a free-space journal in place. MOSAIC_JOURNAL_SEGMENT and
# MOSAIC_JOURNAL_MIN (bytes) pass through to mosaic, to make that commit
# start a new journal segment or condense the journal into a snapshot.
set -euo pipefail
M=$1; FILE=$2; DIFF=$3; W=$4; MAX=${5:-200}
mkdir -p "$W"
dig() { "$M" digest "$1" | sed 's/^generation [0-9]* //'; }
cp "$FILE" "$W/base.mosaic"
FILE=$W/base.mosaic
if [ -n "${PRE_DIFF:-}" ]; then "$M" apply "$FILE" "$PRE_DIFF" > /dev/null; fi
cp "$FILE" "$W/b.mosaic"
A=$(dig "$FILE")
N=$("$M" apply "$W/b.mosaic" "$DIFF" | sed -n 1p | cut -f34)
B=$(dig "$W/b.mosaic")
[ "$A" != "$B" ] || { echo "the diff changes nothing"; exit 2; }
echo "an undisturbed apply makes $N writes"
step=$(( N / MAX + 1 ))
old=0; new=0
for k in $(seq 1 "$step" "$N") "$N"; do
  cp "$FILE" "$W/c.mosaic"
  rm -f "$W/go" "$W/go.held"
  MOSAIC_HOLD_READ=$W/go "$M" digest "$W/c.mosaic" > "$W/r.out" 2> "$W/r.err" &
  reader=$!
  until [ -f "$W/go.held" ]; do sleep 0.05; done
  # In a child shell, so that its report of the abort can be discarded.
  if sh -c 'MOSAIC_CRASH_AT_WRITE=$0 "$1" apply "$2" "$3" >/dev/null 2>&1' \
       "$k" "$M" "$W/c.mosaic" "$DIFF" 2>/dev/null; then
    echo "write $k: the process did not crash"; exit 1
  fi
  D=$(dig "$W/c.mosaic")
  if [ "$D" = "$A" ]; then old=$((old + 1));
  elif [ "$D" = "$B" ]; then new=$((new + 1));
  else echo "write $k: file is in neither the old nor the new state"; exit 1; fi
  "$M" verify "$W/c.mosaic" >/dev/null || { echo "write $k: inconsistent after the crash"; exit 1; }
  "$M" apply "$W/c.mosaic" "$DIFF" >/dev/null
  [ "$(dig "$W/c.mosaic")" = "$B" ] || { echo "write $k: applying after the crash gives a different state"; exit 1; }
  "$M" verify "$W/c.mosaic" >/dev/null || { echo "write $k: inconsistent after recovery"; exit 1; }
  touch "$W/go"
  wait "$reader" || { echo "write $k: the reader failed: $(cat "$W/r.err")"; exit 1; }
  [ "$(sed 's/^generation [0-9]* //' "$W/r.out")" = "$A" ] || { echo "write $k: the reader saw other elements"; exit 1; }
done
echo "crashed in $((old + new)) writes: $old left the old state, $new the new state; all consistent, all recovered; a reader held the old state through each"
"$M" stats "$W/b.mosaic" | grep -E "free-space" || true
rm -f "$W/b.mosaic" "$W/c.mosaic" "$W/base.mosaic" "$W"/*.lock "$W/go" "$W/go.held" "$W/r.out" "$W/r.err"
