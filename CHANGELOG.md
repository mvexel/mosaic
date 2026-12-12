# Changelog

All notable changes to Mosaic are listed here. Versions follow
[Semantic Versioning](https://semver.org); before 1.0, a minor version may
change the command line. The file format has its own version
([docs/format.md](docs/format.md)), and files of format 1.0 stay readable.

## Unreleased

- Prepare the first library release as `mosaic-osm` 0.1.0 (Rust crate `mosaic`),
  with a library-focused README, packaged regression fixtures, and an optional
  `reference-cli` feature. Default dependencies do not include clap.

- Expose the format engine as a Rust library used by the separate `mosaic-tool`
  repository; keep this repository's executable as the reference tool.

- Add `derive-changes BEFORE AFTER OUTPUT` to produce `.osc` or `.osc.gz`
  changes that can be applied to BEFORE to reconstruct AFTER's elements.
- Add `validate` as an alias for `verify`.

## [0.1.0] - 2026-12-09

The first release. It writes and reads format 1.0. You can build a Mosaic file from an extract, keep it
current from replication diffs, and extract or export PBFs from it, on
Linux and macOS, for extracts up to the size of the United States or
Europe.

### File format 1.0

- Frozen and specified in [docs/format.md](docs/format.md), with golden
  files in `tests/data`.
- Two superblocks with checksums, alternating per commit; every block, tree
  node and table checksummed. A commit is atomic: readers and an
  interrupted writer see the old state or the new one.
- Copy-on-write B+trees for the block directory, the ID maps (as run
  trees) and the reference tree; a free-space journal, with space reused
  only once no reader can still see it.
- Files without metadata are flagged (`NO_METADATA`) and stored without
  it.
- Builds are reproducible: the same input gives the same bytes whatever the
  number of threads.

### Commands

- `build`: PBF to Mosaic. Accepts raw, zlib, lz4 and zstd blobs, and
  refuses input that is out of order, holds an element twice, carries IDs
  that cannot be stored, or is damaged. The output is written beside the
  target and renamed when done.
- `update`: fetches the diffs a file lacks from its replication source
  (planet.openstreetmap.org, Geofabrik or a local mirror) and applies each
  as one commit that records its sequence number. An interrupted update
  continues where it stopped. Without a usable sequence number, it finds
  the start from the file's timestamp.
- `apply`: applies osmChange files, one commit each; `--state` records
  the replication state of a single diff.
- `extract`: writes a box or a polygon (`.poly` or GeoJSON) to a PBF with
  osmium's strategies `simple`, `complete_ways` and `smart`, the same
  elements as `osmium extract`.
- `export`: writes the whole file to a PBF sorted by type and ID, identical
  in its elements to the source with the diffs applied, and carrying the
  file's replication fields in its header.
- `verify`, `stats`, `check`: check a file against itself, show where its
  bytes are, compare it with a PBF.
- Any number of readers alongside one writer, coordinated through lock
  files (`MOSAIC_LOCK_DIR` when the data directory is read-only).
- `--version`, which names the format version too: `mosaic 0.1.0 (format
  1.0)`. Developer and benchmark commands are hidden from the help.

### Hardening

- Fuzz targets for every decoder, with the inputs that once failed kept as
  regression tests.
- Memory follows what a file or a diff really holds, not the lengths it
  declares.
- Tested against a crash inside every write of a commit, full disks, and
  readers holding old generations.

### Known limits

- The whole planet cannot be built yet: the build needs about 80 GiB of
  memory or more.
- A file truncated by another process while it is mapped ends the reading
  process with SIGBUS.
- Every process must open a file by the same path: a reader that reaches
  it through a symbolic or hard link, or with another `MOSAIC_LOCK_DIR`,
  is not seen by the writer, which may reuse space it still reads.
- A crafted block frame can still make a reader allocate about 2 GiB.
- There is no library interface yet: read data through `extract` or
  `export`.

[0.1.0]: https://github.com/mvexel/mosaic/releases/tag/v0.1.0
