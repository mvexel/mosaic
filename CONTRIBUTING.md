# Developing Mosaic

Mosaic is a crate of its own. It was first written on a branch of the
cosmo repository, shares no code with cosmo, and nothing in cosmo depends
on it.

This repository builds the format library exposed through `src/lib.rs`.
The executable and all command-line tests belong in
[mosaic-tool](https://github.com/mvexel/mosaic-tool). Its vendored engine snapshot
is tracked in that repository's
[vendor/README.md](https://github.com/mvexel/mosaic-tool/blob/main/vendor/README.md).
Library changes do not reach that snapshot automatically.

## Build and test

```bash
cargo build --release --locked
cargo test --release --locked
cargo clippy --release --locked --all-targets -- -D warnings
cargo fmt --check
```

CI compiles the library, verifies the package, and runs formatting, Clippy and
tests on Linux and macOS for every push to `main` and every pull request
([workflow](.github/workflows/ci.yml)).

`apply_tests.rs` grows a file from nothing with random diffs and compares it
with an in-memory model after every commit. The command-line tests in
`mosaic-tool` cover conversion, extraction and replication recovery by running
the executable as a user does.

`fuzz/` holds cargo-fuzz targets for each decoder: blocks, tree nodes,
envelopes, superblocks, free space, osmChange, PBF, and whole files.
`scripts/fuzz.sh 900` runs each for 15 minutes. Inputs that made a target
fail are kept in `fuzz/regressions`, and each fix has a test.
`tests/regressions` links to that directory so Cargo includes the regression
inputs in the crate archive (Cargo excludes the nested `fuzz` workspace).
`cargo test` replays them as well (`golden_tests::fuzz_regressions`), in a child
process
that skips checksums, as the fuzz build does (`MOSAIC_TEST_NO_SUMS`, read in
test builds only).

`tests/data` holds golden files: a small extract, its diff, and the Mosaic
files built from them. `scripts/golden.sh` makes them again; a change that
alters the bytes of a build must say why.

## Developer commands

These commands are provided by `mosaic-tool`, including the commands hidden
from its `--help`. Build that tool with the library snapshot under test before
using these commands or the scripts below. Follow the tool's vendoring guide to
refresh its engine, then build it in the tool checkout with
`cargo build --release --locked`. Pass that executable to scripts that accept a
binary argument, or set `MOSAIC` for scripts that read it from the environment:

```bash
# Read benchmarks: decode everything, or geometry only; the same totals
# from a PBF; build the rings of every multipolygon from its own record.
mosaic scan out.mosaic [--what geometry]
mosaic scan-pbf input.osm.pbf
mosaic rings out.mosaic

# The element digest of a file, and two PBFs compared element by element.
mosaic digest out.mosaic
mosaic pbf-diff a.osm.pbf b.osm.pbf

# Cut planet diffs down to the region a file covers, write the regional
# diffs, and apply them.
mosaic regional-apply out.mosaic *.osc.gz --region-poly region.poly --out-dir regional/

# Measure an input too large to convert: the node ID map it would get, and
# the vertices its relations would carry.
mosaic sim-idmap planet.osm.pbf
mosaic sim-relations planet.osm.pbf
```

`--no-sync` (build, apply, update) skips waiting for the disk, for
benchmarks.

## Environment variables for tests

These are for the tests and the scripts only, and must not be set
otherwise:

| Variable | Effect |
|----------|--------|
| `MOSAIC_CRASH_AT_WRITE=k` | Abort the process half way through its k-th write |
| `MOSAIC_HOLD_READ=path` | A reader that opened a file creates `path.held`, then waits up to ten minutes for `path` to exist, holding its generation: a writer cannot reuse space meanwhile |
| `MOSAIC_JOURNAL_SEGMENT`, `MOSAIC_JOURNAL_MIN` | Size of free-space journal segments, and the smallest journal that is condensed |
| `MOSAIC_TREE_LEAF` | Target size of tree leaves |

## Scripts

| Script | Purpose |
|--------|---------|
| `scripts/phase-test.sh` | Large-file checks of a change against the commit before it: build, export, extract, apply, verify |
| `scripts/extract-test.sh` | Extracts at three sizes, compared with `osmium extract` |
| `scripts/fetch-diffs.sh` | Download replication diffs |
| `scripts/week-test.sh` | Apply a week of diffs and compare with `osmium apply-changes` |
| `scripts/crash-test.sh` | Kill an update inside every write, with a reader open, and check the file |
| `scripts/disk-full.sh` | Run apply and build out of disk space and check the file |
| `scripts/fuzz.sh` | Run the fuzz targets in `fuzz/` (nightly and cargo-fuzz) |
| `scripts/golden.sh` | Make the golden files in `tests/data` again |
| `scripts/bench.sh` | Run commands in shuffled rounds; wall, CPU, memory |
| `scripts/bench-read-write.sh` | Read and write benchmarks against osmium and osmpbf |
| `scripts/evidence.sh` | Every measurement of the report, in stages |
| `scripts/apply-summary.py` | Per-commit statistics of `apply --stats` in one table |
| `scripts/report-numbers.py` | Medians, ratios and the planet projection, from the stage logs |

The CLI-based scripts require a `mosaic-tool` executable with the intended engine
snapshot; this library checkout does not produce a binary. The comparison and
benchmark scripts also need osmium, GNU time and `shuf`. Of the stages of
`evidence.sh`, the two `pinned` ones also need `taskset`, and `uslowmem`
needs `systemd-run --user` with the memory controller.

## Large-file checks

CI tests small files only. Before a release, and once at the end of a body
of work rather than at each step of it, `scripts/phase-test.sh` runs on the
United States on a Linux machine with 30 GiB of memory. It compares two
`mosaic-tool` builds, using engine snapshots from the change and its predecessor:

```bash
scripts/phase-test.sh OLD_MOSAIC NEW_MOSAIC us.osm.pbf us.poly HOURLY_DIFF_DIR WORK_DIR
```

It must end with `phase-test: PASSED`.

## Library release (prepared, not published)

The crates.io package name is `mosaic-osm`; `mosaic` is already owned by an
unrelated project. The library's Rust import name remains `mosaic`. The first
library version is 0.1.0, independent of the existing reference binary's `v0.1.0`
tag. Library releases use tags such as `mosaic-osm-v0.1.0`.
Binary releases are maintained in the `mosaic-tool` repository.

Publication has not been performed. When publication is authorized:

1. Review and commit the release changes. The package should come from a clean
   worktree; do not use `--allow-dirty` for the real upload. Put the library's
   release notes in a new entry distinct from the historical reference-tool
   0.1.0 release, and ensure the package version is unused on crates.io.
2. Run the normal checks above, then `cargo publish --dry-run --locked`.
   `cargo package --list` shows the upload contents: sources, format spec,
   golden fixtures and fuzz regressions, with no generated `.mosaic.lock` files,
   reference executable or scripts. `Cargo.lock` remains included.
3. Sign in to crates.io, verify the account email, create a publishing token and
   run `cargo login` locally. Keep the token out of source files and command-line
   arguments.
4. Create the release tag (`git tag mosaic-osm-v0.1.0`) on the tested commit,
   then run `cargo publish --locked`. Push the release commit and library tag
   when ready. Verify the crate page and a fresh registry-based consumer build.
5. After the version is available, switch `mosaic-tool` from its vendored snapshot
   to `mosaic = { package = "mosaic-osm", version = "0.1" }`, regenerate its
   lockfile, and run its CLI test suite before removing the vendored source.

To verify an uncommitted preparation locally without uploading, run
`cargo publish --dry-run --allow-dirty --locked`. This checks registry metadata,
packages the sources and compiles the extracted package, but skips the upload.

## Golden files and versions

The library version is recorded as the file creator. When changing the version,
rebuild `tests/data/fixture.mosaic` using `mosaic-tool` with the updated engine
snapshot (`mosaic build tests/data/fixture.osm.pbf tests/data/fixture.mosaic
--block-weight 8192`). Check with `cmp -l` that only the superblock differs.
