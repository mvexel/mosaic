#!/usr/bin/env bash
# Compare `mosaic extract` with `osmium extract` on the same data, for each
# area and strategy.
#   extract-test.sh <mosaic binary> <file.mosaic> <source.osm.pbf> <out dir> [name=area ...]
#
# An area is a box, min_lon,min_lat,max_lon,max_lat, or a polygon file
# (.poly or GeoJSON) given as poly:<file>. Without areas: a city, a county
# and a third of California.
#
# Environment:
#   STRATEGIES   strategies to run (default: complete_ways; all three:
#                "simple complete_ways smart")
#   OPTIONS      -S options for smart, space-separated (default: none)
#   KEEP=1       keep the output files
#   GNU_TIME     GNU time (default /usr/bin/time)
set -euo pipefail
M=$1; FILE=$2; PBF=$3; OUT=$4; shift 4
TIME=${GNU_TIME:-/usr/bin/time}
STRATEGIES=${STRATEGIES:-complete_ways}
mkdir -p "$OUT"
run() {
  local name=$1 area=$2 strategy=$3
  local args=() oargs=() opts=()
  if [[ $area == poly:* ]]; then
    args=(--polygon="${area#poly:}")
    oargs=(-p "${area#poly:}")
  else
    args=(--bbox="$area")
    oargs=(-b "$area")
  fi
  if [ "$strategy" = smart ]; then
    for o in ${OPTIONS:-}; do opts+=(-S "$o"); done
  fi
  local tag="$name-$strategy"
  echo "== $name  ${area}  -s $strategy ${opts[*]:-}"
  "$TIME" -f "mosaic: %e s wall, %U+%S s cpu, %M KiB RSS" \
    "$M" extract "$FILE" "$OUT/$tag-mosaic.pbf" "${args[@]}" -s "$strategy" ${opts[@]+"${opts[@]}"} \
    | grep -E "^polygon|read |extract|wrote"
  "$TIME" -f "osmium: %e s wall, %U+%S s cpu, %M KiB RSS" \
    osmium extract "${oargs[@]}" -s "$strategy" ${opts[@]+"${opts[@]}"} --overwrite -o "$OUT/$tag-osmium.pbf" "$PBF" 2>&1 | grep -v "^\[" || true
  if osmium diff -q "$OUT/$tag-osmium.pbf" "$OUT/$tag-mosaic.pbf"; then
    echo "osmium diff: identical ($(osmium fileinfo -e -g data.count.nodes "$OUT/$tag-osmium.pbf") nodes)"
  else
    echo "osmium diff: DIFFERENT"
    "$M" pbf-diff "$OUT/$tag-osmium.pbf" "$OUT/$tag-mosaic.pbf" --show 10 || true
    failed=1
  fi
  if [ -z "${KEEP:-}" ]; then
    rm -f "$OUT/$tag-osmium.pbf" "$OUT/$tag-mosaic.pbf"
  fi
}
failed=0
if [ $# -eq 0 ]; then
  set -- city=-122.52,37.70,-122.35,37.83 county=-118.95,33.70,-117.65,34.82 region=-124.50,37.00,-119.00,42.00
fi
for spec in "$@"; do
  for s in $STRATEGIES; do
    run "${spec%%=*}" "${spec#*=}" "$s"
  done
done
exit "$failed"
