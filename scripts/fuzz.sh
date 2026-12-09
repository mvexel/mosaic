#!/usr/bin/env bash
# Run every fuzz target for a while, from seeds made of the golden files.
#
#   fuzz.sh <seconds per target> [target...]
#
# Needs a nightly toolchain and cargo-fuzz. The targets are built with
# overflow checks and debug assertions (fuzz/Cargo.toml). A target fails
# on a panic, on an allocation of more than MALLOC_MB (default 512) MiB,
# on more than RSS_MB (default 2048) MiB in all, or on an input that takes
# more than 10 seconds. Inputs that fail are left in fuzz/artifacts/<target>/.
# EXTRA names more seed files: small .mosaic and .osm.pbf files.
set -uo pipefail
cd "$(dirname "$0")/../fuzz"
SECS=${1:-60}; shift || true
TARGETS=${*:-block tree_node envelope superblock free_space osc pbf file}
export MOSAIC_FUZZ_TMP=${MOSAIC_FUZZ_TMP:-/dev/shm}
[ -d "$MOSAIC_FUZZ_TMP" ] || MOSAIC_FUZZ_TMP=${TMPDIR:-/tmp}
if [ ! -d seeds ]; then
  RUSTFLAGS="--cfg fuzzing" cargo +nightly run --release --target-dir target/seeds --bin make_seeds -- \
    ../tests/data seeds ${EXTRA:-} || exit 1
fi
status=0
for t in $TARGETS; do
  case $t in
    file|pbf) max=400000 ;;
    osc) max=65536 ;;
    *) max=131072 ;;
  esac
  mkdir -p "corpus/$t" "artifacts/$t" "regressions/$t"
  echo "== $t: $SECS s"
  cargo +nightly fuzz run "$t" "corpus/$t" "seeds/$t" "regressions/$t" -- \
    -max_total_time="$SECS" -max_len="$max" -timeout=10 \
    -rss_limit_mb="${RSS_MB:-2048}" -malloc_limit_mb="${MALLOC_MB:-512}" \
    -artifact_prefix="artifacts/$t/" -print_final_stats=1 2>&1 | tail -n 25
  [ "${PIPESTATUS[0]}" = 0 ] || { echo "== $t: FAILED"; status=1; }
done
exit $status
