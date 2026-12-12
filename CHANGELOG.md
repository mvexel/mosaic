# Changelog

All notable changes to Mosaic are listed here. Versions follow
[Semantic Versioning](https://semver.org); before 1.0, a minor version may
change the Rust API. Command-line changes are tracked in
[mosaic-tool](https://github.com/mvexel/mosaic-tool/blob/main/CHANGELOG.md).
The file format has its own version
([docs/format.md](docs/format.md)), and files of format 1.0 stay readable.

## Unreleased

The first crates.io library release is prepared but has not been published.
The historical `v0.1.0` release below predates the library/CLI split.

### Added

- `mosaic-osm` library package, imported as `mosaic`, exposing the format engine.
  Its Rust module API is experimental; the on-disk format remains 1.0.
- Library support for deriving an applicable `.osc` or `.osc.gz` diff between
  two Mosaic snapshots, including element additions, modifications and deletions.
- Library usage documentation, package verification in CI, and regression
  fixtures included in the crate archive.

### Changed

- [mosaic-tool](https://github.com/mvexel/mosaic-tool) now owns the `mosaic`
  executable, installation instructions and command-line tests. It currently
  vendors an engine snapshot; it does not automatically track library changes.
- Library release instructions use `mosaic-osm-vVERSION` tags separately from
  the historical executable release tags.
- Label the research report, implementation plan and measurement evidence as
  historical; point current development and installation instructions to the
  library and separate tool repositories.

### Removed

- Reference CLI, `reference-cli` feature, clap dependency, duplicate CLI tests
  and binary-release workflow from this repository. Cargo builds only the library.

## [0.1.0] - 2026-12-09

The first release of the former combined format/reference-tool repository.
The commands and known limits in this entry describe that release, not the
current library API. It writes and reads format 1.0. You can build a Mosaic file from an extract, keep it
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
