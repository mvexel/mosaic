#!/usr/bin/env bash
# Feed `mosaic build` every kind of input it should take and every kind it
# should refuse.
#   build-input-test.sh <mosaic binary> <small.osm.pbf> <out dir>
#
# The small file is a city or so, sorted, with metadata. Inputs that are
# taken must build, give the same elements as the input (`check`), pass
# `verify` and export to the same elements (`osmium diff`). Inputs that are
# refused must fail with the expected message, without a panic and without
# an output file that opens.
set -uo pipefail
M=$1; SRC=$2; OUT=$3
mkdir -p "$OUT"
cd "$OUT" || exit 1
failed=0
no() { echo "FAIL: $*"; failed=1; }

# ---- inputs ----------------------------------------------------------------

HDR='<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="build-input-test">'
xml() { printf '%s\n%s\n</osm>\n' "$HDR" "$2" > "$1.osm" && osmium cat "$1.osm" -o "$1.osm.pbf" --overwrite; }
N() { echo "<node id=\"$1\" version=\"1\" timestamp=\"2020-01-01T00:00:00Z\" changeset=\"1\" uid=\"1\" user=\"u\" lat=\"${2:-1}\" lon=\"${3:-1}\"/>"; }
W() { local id=$1; shift; printf '<way id="%s" version="1">' "$id"; for r in "$@"; do printf '<nd ref="%s"/>' "$r"; done; echo '</way>'; }
R() { local id=$1; shift; printf '<relation id="%s" version="1">' "$id"; for m in "$@"; do printf '<member type="%s" ref="%s" role="r"/>' "${m%%:*}" "${m#*:}"; done; echo '</relation>'; }

# Format variants of the small file.
osmium cat "$SRC" -o dense.osm.pbf --overwrite
osmium cat "$SRC" -o nodense.osm.pbf -f pbf,pbf_dense_nodes=false --overwrite
osmium cat "$SRC" -o raw.osm.pbf -f pbf,pbf_compression=none --overwrite
osmium cat "$SRC" -o nometa.osm.pbf -f pbf,add_metadata=false --overwrite
osmium cat "$SRC" -o nometa-nodense.osm.pbf -f pbf,add_metadata=false,pbf_dense_nodes=false --overwrite
for m in version timestamp version+timestamp version+changeset uid+user; do
  osmium cat "$SRC" -o "meta-$m.osm.pbf" -f "pbf,add_metadata=$m" --overwrite
done
osmium cat "$SRC" -t node -o onlynodes.osm.pbf --overwrite
osmium cat "$SRC" -t way -o onlyways.osm.pbf --overwrite
osmium cat "$SRC" -t relation -o onlyrels.osm.pbf --overwrite
for c in lz4 zstd; do
  osmium cat "$SRC" -o "$c.osm.pbf" -f "pbf,pbf_compression=$c" --overwrite 2>/dev/null || rm -f "$c.osm.pbf"
done

# Small files written by hand.
xml empty ""
xml extremes "$(N 1 90 180) $(N 2 -90 -180) $(N 3 90 -180) $(N 4 -90 180) $(N 5 0 0)
  $(W 1 1 2 3 4 1 | sed 's|</way>|<tag k="area" v="yes"/></way>|') $(W 2 3 4) $(W 3 1 4)
  $(R 1 way:1 | sed 's|</relation>|<tag k="type" v="multipolygon"/></relation>|')"
xml missing "$(N 1) $(W 3 1 99) $(W 4 98 97) $(W 5)
  $(R 1 node:77 way:66 relation:55 way:4 | sed 's|</relation>|<tag k="type" v="multipolygon"/></relation>|')
  $(R 2 relation:1 relation:2 relation:3) $(R 3 relation:2) $(R 4)"
xml maxid "$(N 0) $(N 4611686018427387903) $(W 0 0) $(W 4611686018427387903 4611686018427387903 4611686018427387903)
  $(R 0 relation:4611686018427387903) $(R 4611686018427387903 node:0 way:4611686018427387903 relation:0)"
# IDs whose ID map pages are numbered above 2^32.
xml highids "$(N 3 1 1) $(N 281474976710661 50 50) $(N 281474976710662 -50 -50) $(W 281474976710661 3 281474976710662)"
xml mixedmeta "$(N 1) <node id=\"2\" lat=\"1\" lon=\"1\"/>"
# A way of 100 000 nodes and relations of 300 000 members, nested.
awk 'BEGIN {
  print "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<osm version=\"0.6\" generator=\"t\">";
  for (i = 1; i <= 300000; i++) printf "<node id=\"%d\" version=\"1\" lat=\"%.7f\" lon=\"%.7f\"/>\n", i, 40 + (i % 1000) / 1000.0, -111 + int(i / 1000) / 1000.0;
  printf "<way id=\"1\" version=\"1\">"; for (i = 1; i <= 100000; i++) printf "<nd ref=\"%d\"/>", i; print "<tag k=\"highway\" v=\"road\"/></way>";
  for (w = 2; w <= 3001; w++) { printf "<way id=\"%d\" version=\"1\">", w; for (i = 0; i < 5; i++) printf "<nd ref=\"%d\"/>", (w * 97 + i) % 300000 + 1; print "</way>" }
  printf "<relation id=\"1\" version=\"1\">"; for (i = 1; i <= 300000; i++) printf "<member type=\"node\" ref=\"%d\" role=\"\"/>", i; print "</relation>";
  printf "<relation id=\"2\" version=\"1\">"; for (w = 1; w <= 3001; w++) printf "<member type=\"way\" ref=\"%d\" role=\"outer\"/>", w; print "<tag k=\"type\" v=\"multipolygon\"/></relation>";
  printf "<relation id=\"3\" version=\"1\">"; for (r = 1; r <= 2; r++) printf "<member type=\"relation\" ref=\"%d\" role=\"\"/>", r; print "</relation>";
  print "</osm>" }' > large.osm
osmium cat large.osm -o large.osm.pbf --overwrite

# Inputs to refuse.
xml negnode "$(N -5) $(N 1)"
xml negway "$(N 1) $(N 2) $(W -3 1 2)"
xml negref "$(N 1) $(N 2) $(W 3 1 -2)"
xml negmember "$(N 1) $(R 3 node:-1)"
xml bignode "$(N 1) $(N 4611686018427387904)"
xml bigway "$(N 1) $(W 4611686018427387904 1)"
xml bigrel "$(N 1) $(R 4611686018427387905 node:1)"
xml bigref "$(N 1) $(W 5 1 4611686018427387904)"
xml bigmember "$(N 1) $(R 5 way:4611686018427387905)"
xml dupnode "$(N 1) $(N 2) $(N 2) $(N 3)"
xml dupway "$(N 1) $(W 3 1) $(W 3 1)"
xml duprel "$(N 1) $(R 3 node:1) $(R 3 node:1)"
xml unsnode "$(N 1) $(N 5) $(N 3)"
xml unsway "$(N 1) $(W 5 1) $(W 3 1)"
xml unsrel "$(N 1) $(R 5 node:1) $(R 3 node:1)"
xml waysfirst "$(W 3 1) $(N 1)"
xml relsfirst "$(R 3 node:1) $(N 1) $(W 3 1)"
xml outlat "$(N 1 90.0000001 0)"
xml outlon "$(N 1 0 -180.0000001)"
printf '%s\n%s\n</osm>\n' "$HDR" "$(N 1) <node id=\"1\" version=\"2\" lat=\"2\" lon=\"2\"/>" > history.osh
osmium cat history.osh -o history.osh.pbf --overwrite
# The same two versions, without the header's history flag.
osmium cat history.osh -o history-noflag.osm.pbf -F osm --overwrite
# Unsorted across blocks: the second half of the nodes before the first.
osmium cat "$SRC" -t node -o nodes.osm.pbf --overwrite
n=$(osmium fileinfo -e -g data.count.nodes nodes.osm.pbf)
osmium getid -i <(osmium cat nodes.osm.pbf -f opl | awk -v h=$((n / 2)) 'NR > h { print $1 }') nodes.osm.pbf -o hi.osm.pbf --overwrite 2>/dev/null
osmium getid -i <(osmium cat nodes.osm.pbf -f opl | awk -v h=$((n / 2)) 'NR <= h { print $1 }') nodes.osm.pbf -o lo.osm.pbf --overwrite 2>/dev/null
osmium cat hi.osm.pbf lo.osm.pbf -o unsblocks.osm.pbf --overwrite
# The whole file twice.
osmium cat "$SRC" "$SRC" -o twice.osm.pbf --overwrite
: > zero.osm.pbf
echo "not a PBF file at all, just some text" > text.osm.pbf
sz=$(wc -c < dense.osm.pbf)
head -c $((sz / 2)) dense.osm.pbf > trunc-half.osm.pbf
head -c $((sz - 100)) dense.osm.pbf > trunc-end.osm.pbf
head -c 100 dense.osm.pbf > trunc-header.osm.pbf
damage() { cp dense.osm.pbf "$1"; printf "$3" | dd of="$1" bs=1 seek="$2" conv=notrunc 2>/dev/null; }
damage damaged-zlib.osm.pbf $((sz / 3)) '\377\377\377\377\377\377\377\377'
damage damaged-size.osm.pbf $((sz / 2)) '\177\377\377\377'

# ---- runs ------------------------------------------------------------------

take() {
  local f=$1 out=${1%.osm.pbf}.mosaic log=${1%.osm.pbf}.log
  rm -f "$out"
  if ! "$M" build "$f" "$out" --tmp . --no-sync > "$log" 2>&1; then
    no "$f: build failed: $(tail -1 "$log")"; return
  fi
  local c v
  c=$("$M" check "$out" "$f" 2>&1 | grep -E "^elements:|^Error" | tr '\n' ' ')
  v=$("$M" verify "$out" 2>&1 | tail -1)
  "$M" export "$out" "${f%.osm.pbf}.export.pbf" > /dev/null 2>&1 || no "$f: export failed"
  if [ "$c" != "elements: identical " ]; then no "$f: check: $c"; fi
  if [ "$v" != "consistent" ]; then no "$f: verify: $v"; fi
  if ! osmium diff -q "$f" "${f%.osm.pbf}.export.pbf" > /dev/null 2>&1; then no "$f: export differs from the input"; fi
  echo "ok    $f: $(grep -E '^elements:' "$log" | cut -c1-90)"
}

refuse() {
  local f=$1 want=$2 out=${1%.osm.pbf}.mosaic log=${1%.osm.pbf}.log
  rm -f "$out"
  "$M" build "$f" "$out" --tmp . --no-sync > "$log" 2>&1
  local rc=$?
  if [ $rc -eq 0 ]; then no "$f: built, should be refused"; return; fi
  if grep -q "panicked" "$log"; then no "$f: panic: $(grep panicked "$log")"; return; fi
  if ! grep -q -- "$want" "$log"; then no "$f: message lacks \"$want\": $(tail -1 "$log")"; return; fi
  if [ -e "$out" ] && "$M" stats "$out" > /dev/null 2>&1; then no "$f: refused, but left a file that opens"; return; fi
  echo "ok    $f refused: $(grep -E '^Error' "$log" | cut -c1-140)"
}

for f in dense nodense raw nometa nometa-nodense meta-version meta-timestamp meta-version+timestamp \
  meta-version+changeset meta-uid+user onlynodes onlyways onlyrels lz4 zstd \
  empty extremes missing maxid highids mixedmeta large; do
  [ -e "$f.osm.pbf" ] && take "$f.osm.pbf"
done
# A file without metadata is marked as such: its blocks have no metadata.
for f in nometa nometa-nodense; do
  "$M" export "$f.mosaic" "$f.meta.pbf" > /dev/null 2>&1
  osmium fileinfo -e "$f.meta.pbf" | grep -q "All objects have following metadata attributes: none" \
    || no "$f: metadata appeared in the export"
done

refuse negnode.osm.pbf "negative IDs"
refuse negway.osm.pbf "negative IDs"
refuse negref.osm.pbf "negative IDs"
refuse negmember.osm.pbf "negative IDs"
refuse bignode.osm.pbf "2^62"
refuse bigway.osm.pbf "2^62"
refuse bigrel.osm.pbf "2^62"
refuse bigref.osm.pbf "2^62"
refuse bigmember.osm.pbf "2^62"
refuse dupnode.osm.pbf "node 2 twice"
refuse dupway.osm.pbf "way 3 twice"
refuse duprel.osm.pbf "relation 3 twice"
refuse unsnode.osm.pbf "not sorted"
refuse unsway.osm.pbf "not sorted"
refuse unsrel.osm.pbf "not sorted"
refuse waysfirst.osm.pbf "not sorted"
refuse relsfirst.osm.pbf "not sorted"
refuse unsblocks.osm.pbf "not sorted"
refuse twice.osm.pbf "not sorted"
refuse outlat.osm.pbf "out of range"
refuse outlon.osm.pbf "out of range"
refuse history.osh.pbf "history file"
refuse history-noflag.osm.pbf "node 1 twice"
refuse zero.osm.pbf "no OSMHeader"
refuse text.osm.pbf "not a PBF"
refuse trunc-half.osm.pbf "truncated"
refuse trunc-end.osm.pbf "truncated"
refuse trunc-header.osm.pbf "truncated"
refuse damaged-zlib.osm.pbf "blob at byte"
refuse damaged-size.osm.pbf "blob"
for c in lz4 zstd; do [ -e "$c.osm.pbf" ] || echo "skip  $c: osmium does not write it"; done
[ $failed -eq 0 ] && echo "all inputs as expected"
exit "$failed"
