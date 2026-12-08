#!/usr/bin/env bash
# Compare two builds of mosaic on a large extract, the one before a change
# and the one after it: the new one is checked against osmium, and both are
# measured on size, time and bytes written per commit.
#
#   phase-test.sh <old mosaic> <new mosaic> <source.osm.pbf> <region.poly> \
#                 <hourly diff dir> <work dir> [hours]
#
# The new build must be byte-identical with fewer threads, pass `verify` and
# `check` against the source, give the same extracts as osmium, and after
# `regional-apply` of the first <hours> diffs (default 24) hold exactly what
# `osmium apply-changes` makes of the source and the regional diffs.
# Prints "phase-test: PASSED" or "phase-test: FAILED" last. The work dir
# needs room for three files of about twice the source and the build's
# spill; everything in it is removed at the end except the logs.
set -uo pipefail
OLD=$1; NEW=$2; PBF=$3; POLY=$4; HOURS=$5; W=$6; N=${7:-24}
here=$(cd "$(dirname "$0")" && pwd)
TIME=${GNU_TIME:-/usr/bin/time}
T() { "$TIME" -f "$1: %e s wall, %U+%S s cpu, %M KiB RSS" "${@:2}"; }
fail=0
no() { echo "FAILED: $*"; fail=1; }
bin() { if [ "$1" = old ]; then echo "$OLD"; else echo "$NEW"; fi; }
mkdir -p "$W"
echo "== $(date +%T) inputs"
ls -l "$PBF"
echo "old: $("$OLD" --version 2>/dev/null || echo "$OLD")"
echo "new: $("$NEW" --version 2>/dev/null || echo "$NEW")"

echo "== $(date +%T) build"
for v in old new; do
  T "$v build" "$(bin $v)" build "$PBF" "$W/$v.mosaic" --tmp "$W" 2>&1 | grep -E "^(file|time):|build:" || no "$v build"
done
ls -l "$W/old.mosaic" "$W/new.mosaic"
T "new build, 4 threads" "$NEW" --jobs 4 build "$PBF" "$W/again.mosaic" --tmp "$W" > /dev/null 2>&1 || no "rebuild"
if cmp -s "$W/new.mosaic" "$W/again.mosaic"; then echo "rebuild with 4 threads: identical bytes"; else no "rebuild with 4 threads differs"; fi
rm -f "$W/again.mosaic"
for v in old new; do
  echo "-- $v stats"
  "$(bin $v)" stats "$W/$v.mosaic" | sed -n '/^extents/,$p'
done

echo "== $(date +%T) consistency"
T "new verify" "$NEW" verify "$W/new.mosaic" 2>&1 | tail -2 || no "verify"
T "new check" "$NEW" check "$W/new.mosaic" "$PBF" 2>&1 | tail -2 | tee "$W/check.txt"
grep -q "identical" "$W/check.txt" || no "check against the source"

echo "== $(date +%T) reads"
cat "$W/old.mosaic" "$W/new.mosaic" > /dev/null
for i in 1 2 3; do
  for v in old new; do T "$v scan" "$(bin $v)" scan "$W/$v.mosaic" > /dev/null; done
done
boxes=(city=-122.52,37.70,-122.35,37.83 county=-118.95,33.70,-117.65,34.82 region=-124.50,37.00,-119.00,42.00)
for i in 1 2; do
  for b in "${boxes[@]}"; do
    for v in old new; do
      T "$v extract ${b%%=*}" "$(bin $v)" extract "$W/$v.mosaic" "$W/x.osm.pbf" --bbox="${b#*=}" > /dev/null
    done
  done
done
rm -f "$W/x.osm.pbf"
bash "$here/extract-test.sh" "$NEW" "$W/new.mosaic" "$PBF" "$W/extracts" "${boxes[@]}" || no "extracts"
rm -rf "$W/extracts"

echo "== $(date +%T) $N hourly diffs"
find "$HOURS" -name '*.osc.gz' | sort | head -"$N" > "$W/diffs.txt"
for v in old new; do
  rm -rf "$W/regional-$v"
  xargs -a "$W/diffs.txt" "$(bin $v)" regional-apply "$W/$v.mosaic" --region-poly "$POLY" \
    --out-dir "$W/regional-$v" --stats "$W/apply-$v.tsv" > "$W/apply-$v.log" 2>&1 || no "$v regional-apply"
done
# Columns of APPLY_COLUMNS: 18 blocks written, 20-22 block, ID map and other
# metadata bytes written, 26 relation step, 28 commit time, 29 wall time,
# 31 file size.
echo "per diff (median over $N): blocks written, MiB of blocks, KiB of ID map, KiB of other metadata, relation step ms, commit ms, wall s; then file GiB after"
for v in old new; do
  awk -F'\t' -v v="$v" '
    { b[NR]=$18; bb[NR]=$20; ib[NR]=$21; tb[NR]=$22; tr[NR]=$26; tc[NR]=$28; w[NR]=$29; size=$31 }
    function med(a, n,   i, j, t, s) { for (i = 1; i <= n; i++) s[i] = a[i]
      for (i = 2; i <= n; i++) for (j = i; j > 1 && s[j-1] > s[j]; j--) { t = s[j]; s[j] = s[j-1]; s[j-1] = t }
      return n % 2 ? s[(n+1)/2] : (s[n/2] + s[n/2+1]) / 2 }
    END { printf "  %s %8d %8.2f %9.1f %9.1f %8.1f %8.1f %7.3f   %.2f\n", v, med(b,NR), med(bb,NR)/1048576,
          med(ib,NR)/1024, med(tb,NR)/1024, med(tr,NR)*1000, med(tc,NR)*1000, med(w,NR), size/1073741824 }' "$W/apply-$v.tsv"
done
for f in "$W"/regional-new/*.osc.gz; do
  cmp -s <(zcat "$f") <(zcat "$W/regional-old/$(basename "$f")") || no "regional diff $(basename "$f") differs from the old build's"
done
T "new verify after diffs" "$NEW" verify "$W/new.mosaic" 2>&1 | tail -2 || no "verify after diffs"
T "osmium apply-changes" osmium apply-changes "$PBF" "$W"/regional-new/*.osc.gz -o "$W/reference.osm.pbf" -f pbf --overwrite || no "osmium apply-changes"
T "new check after diffs" "$NEW" check "$W/new.mosaic" "$W/reference.osm.pbf" 2>&1 | tail -2 | tee "$W/check.txt"
grep -q "identical" "$W/check.txt" || no "check after diffs"
bash "$here/extract-test.sh" "$NEW" "$W/new.mosaic" "$W/reference.osm.pbf" "$W/extracts" "${boxes[@]}" || no "extracts after diffs"

rm -rf "$W/extracts" "$W"/regional-* "$W/reference.osm.pbf" "$W/old.mosaic" "$W/new.mosaic" "$W/check.txt"
echo "== $(date +%T) done"
if [ "$fail" = 0 ]; then echo "phase-test: PASSED"; else echo "phase-test: FAILED"; fi
