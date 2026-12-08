#!/usr/bin/env bash
# Measure tree node sizes on a large extract: for each leaf target (bytes;
# inner nodes get twice that), build the file, report the size of the ID
# map and reference trees, apply hourly diffs and report what each commit
# writes.
#
#   node-size-test.sh <mosaic> <source.osm.pbf> <region.poly> <hourly diff dir> <work dir> [hours] [leaf sizes...]
#
# Defaults: 24 hours; leaf targets 1024 2048 4096.
set -uo pipefail
M=$1; PBF=$2; POLY=$3; HOURS=$4; W=$5; N=${6:-24}; shift 5; [ $# -gt 0 ] && shift
SIZES=("$@"); [ ${#SIZES[@]} -gt 0 ] || SIZES=(1024 2048 4096)
mkdir -p "$W"
find "$HOURS" -name '*.osc.gz' | sort | head -"$N" > "$W/diffs.txt"
for leaf in "${SIZES[@]}"; do
  echo "== $(date +%T) leaf target $leaf"
  export MOSAIC_TREE_LEAF=$leaf
  "$M" build "$PBF" "$W/f.mosaic" --tmp "$W" 2>&1 | grep -E "ID map:|reference tree|^file:|^time:"
  "$M" stats "$W/f.mosaic" | grep -E "ID map node|reference node|directory node"
  rm -rf "$W/regional"
  xargs -a "$W/diffs.txt" "$M" regional-apply "$W/f.mosaic" --region-poly "$POLY" \
    --out-dir "$W/regional" --stats "$W/apply.tsv" > /dev/null 2>&1 || echo "regional-apply FAILED"
  # 21 ID map bytes, 22 other metadata, 26 relation step, 28 commit, 29 wall.
  awk -F'\t' -v leaf="$leaf" '
    { ib[NR]=$21; tb[NR]=$22; tr[NR]=$26; tc[NR]=$28; w[NR]=$29; si+=$21; st+=$22 }
    function med(a, n,   i, j, t, s) { for (i = 1; i <= n; i++) s[i] = a[i]
      for (i = 2; i <= n; i++) for (j = i; j > 1 && s[j-1] > s[j]; j--) { t = s[j]; s[j] = s[j-1]; s[j-1] = t }
      return n % 2 ? s[(n+1)/2] : (s[n/2] + s[n/2+1]) / 2 }
    END { printf "leaf %s: per diff median ID map %.1f KiB, other metadata %.1f KiB, relation step %.1f ms, commit %.1f ms, wall %.3f s; mean metadata %.1f KiB\n",
          leaf, med(ib,NR)/1024, med(tb,NR)/1024, med(tr,NR)*1000, med(tc,NR)*1000, med(w,NR), (si+st)/NR/1024 }' "$W/apply.tsv"
  "$M" stats "$W/f.mosaic" | grep -E "ID map node|reference node|directory node|free-space"
  rm -f "$W/f.mosaic" "$W/apply.tsv"; rm -rf "$W/regional"
done
echo "node-size-test: done"
