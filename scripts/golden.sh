#!/usr/bin/env bash
# Regenerate the golden files in tests/data from a Utah extract and the
# Jan-Feb hourly diff. Only when the format changes on purpose: the tests
# compare the build with tests/data/fixture.mosaic byte for byte.
#
#   golden.sh <mosaic binary> <utah.osm.pbf> <jan-feb.osc.gz>
set -euo pipefail
M=$1; SRC=$2; DIFF=$3
D=$(cd "$(dirname "$0")/../tests/data" && pwd)
BOX=-111.895,40.755,-111.885,40.765
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
osmium extract -s simple -b $BOX "$SRC" -o "$D/fixture.osm.pbf" -O -f pbf
"$M" build "$D/fixture.osm.pbf" "$T/fixture.mosaic" --block-weight 8192 --no-sync > /dev/null
cp "$T/fixture.mosaic" "$T/cut.mosaic"
"$M" regional-apply "$T/cut.mosaic" "$DIFF" --region $BOX --out-dir "$T/cut" --filter-only > /dev/null
cp "$T/cut/$(basename "$DIFF")" "$D/fixture.osc.gz"
cp "$T/fixture.mosaic" "$T/applied.mosaic"
"$M" apply "$T/applied.mosaic" "$D/fixture.osc.gz" --no-sync > /dev/null
"$M" verify "$T/applied.mosaic" > /dev/null
osmium apply-changes "$D/fixture.osm.pbf" "$D/fixture.osc.gz" -o "$T/ref.osm.pbf" -f pbf
"$M" check "$T/applied.mosaic" "$T/ref.osm.pbf" > /dev/null
cp "$T/fixture.mosaic" "$D/fixture.mosaic"
cp "$T/applied.mosaic" "$D/fixture-applied.mosaic"
{
  echo "fixture $("$M" digest "$D/fixture.mosaic" | sed 's/^generation [0-9]* //')"
  echo "fixture-applied $("$M" digest "$D/fixture-applied.mosaic" | sed 's/^generation [0-9]* //')"
} > "$D/digests.txt"
rm -f "$D"/*.lock
cat "$D/digests.txt"
