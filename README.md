# Mosaic

This project was borne out of my various frustrations with the OSM PBF file format. While PBF is efficient, it lacks spatial indexing and full geometry access, making it unusable for most practical applications. Mosaic addresses these issues, at the cost of file size and resources needed to create a `.mosaic` file.

## What is Mosaic?

This repository owns the Mosaic format specification, Rust storage library and
reference executable. The separate `mosaic-tool` repository owns the user-facing
`mosaic` command-line tool, with its own package, tests and release lifecycle.
The commands below also work in the reference executable and document the format
engine's operations.

Mosaic is a file format for OpenStreetMap data. A
Mosaic file keeps its data by place, carries the geometry of ways and
relations inline, and is updated in place from replication diffs.

Use it in place of a PBF when you keep a regional extract current and
read areas out of it:

- **Kept current in place.** `mosaic update` fetches the minutely, hourly
  or daily diffs the file lacks and applies each as one commit. A commit
  takes well under a second on a file of the United States. A file is
  never half updated: a reader sees one commit or the next, and an update
  that is interrupted continues where it stopped.
- **Areas without a full scan.** Data is stored in blocks by tile, so an
  extract reads the blocks over the area, not the whole file. A city box
  reads about 40 MiB of a 20 GiB file of the United States.
- **Geometry included.** Every way carries the coordinates of its nodes, and
  every multipolygon its rings, so a reader needs no node index.
- **Lossless.** `mosaic export` writes the same elements as the PBF the
  file was built from, with the diffs applied since.

A Mosaic file is about 1.6 times the size of the PBF. To read the data in a
program today you export or extract a PBF; the Rust library in `src/lib.rs` exposes the format engine directly. Its module
API is experimental in 0.1; the separate CLI vendors a snapshot of it.

## Rust library

The library package is `mosaic-osm`, imported as `mosaic`. See
[README-library.md](README-library.md) for usage, API status and limitations.
The default build compiles the library. Enable `reference-cli` to build this
repository's reference executable.

## Reference executable

For the user-facing tool, install from the separate `mosaic-tool` repository
with `cargo install --locked --path .` in that checkout. The instructions below
install this repository's reference executable.

### Release binaries

Download the archive for your platform from the
[releases page](https://github.com/mvexel/mosaic/releases): Linux on
x86_64 or aarch64, or macOS on Apple silicon. Unpack it and put `mosaic`
on your `PATH`:

```bash
tar xzf mosaic-0.1.0-x86_64-unknown-linux-gnu.tar.gz
sudo install mosaic-0.1.0-x86_64-unknown-linux-gnu/mosaic /usr/local/bin/
mosaic --version    # mosaic 0.1.0 (format 1.0)
```

The tool and the file format are versioned apart. Mosaic 0.1.0 writes and
reads format 1.0, which is frozen; later versions of the tool keep reading
it.

### From source

You need Rust (stable, from [rustup](https://rustup.rs)) and a C compiler:
zstd and ring are built from bundled C sources.

```bash
cargo install --locked --git https://github.com/mvexel/mosaic --tag v0.1.0
# or, in a clone:
cargo build --release --features reference-cli   # target/release/mosaic
```

## Quick start

```bash
# 1. Get an extract. Geofabrik extracts carry their replication URL.
curl -LO https://download.geofabrik.de/europe/monaco-latest.osm.pbf

# 2. Build a Mosaic file.
mosaic build monaco-latest.osm.pbf monaco.mosaic

# 3. Keep it current: run this as often as the source publishes diffs
#    (daily for Geofabrik), e.g. from cron.
mosaic update monaco.mosaic

# 4. Extract an area to a PBF: a box, or a polygon (.poly or GeoJSON).
mosaic extract monaco.mosaic harbour.osm.pbf --bbox 7.418,43.731,7.428,43.738
mosaic extract monaco.mosaic area.osm.pbf --polygon area.geojson -s smart

# 5. Write the whole file back to a PBF.
mosaic export monaco.mosaic monaco-today.osm.pbf
```

## Commands

| Command | What it does |
|---------|--------------|
| `build IN.osm.pbf OUT.mosaic` | Convert a PBF to a Mosaic file. The PBF must be sorted by type and ID, as planet files, Geofabrik extracts and osmium output are. |
| `update FILE [--url URL]` | Fetch and apply the diffs the file lacks, until it is current. |
| `apply FILE DIFF.osc.gz... [--state STATE.txt]` | Apply osmChange files you have, one commit each. |
| `extract FILE OUT.osm.pbf --bbox W,S,E,N \| --polygon P` | Write an area to a PBF, with osmium's strategies: `simple`, `complete_ways` (the default) or `smart`. |
| `export FILE OUT.osm.pbf` | Write every element to a PBF sorted by type and ID; `-` for standard output. |
| `derive-changes BEFORE.mosaic AFTER.mosaic OUT.osc.gz` | Derive an applicable osmChange between two snapshots. |
| `verify FILE` | Check a file against itself: geometry, indexes, free space. |
| `stats FILE` | Show where the bytes of a file are. |
| `check FILE REF.osm.pbf` | Compare the elements of a file with those of a PBF. |

`validate` is an alias for `verify`. `derive-changes` holds snapshot elements in
memory and requires changes to go forward in version/timestamp order. Its output
must be a new `.osc` or `.osc.gz` file; apply it to a copy of BEFORE to obtain
the elements of AFTER. Replication state is not copied.

`mosaic help COMMAND` gives the options of each. `--jobs N` before the
command sets the number of threads (by default, one per core).

### Keeping a file current

A build takes the replication base URL, sequence number and timestamp from
the PBF header. Geofabrik extracts and planet files carry them. `update`
then fetches `state.txt` and each missing diff under that URL. Each commit
records the diff's sequence number, so a later `update` continues from
there, and an export carries it in its header.

If the PBF has no base URL, or you want another source, give one:

```bash
mosaic update planet-area.mosaic --url https://planet.openstreetmap.org/replication/hour
```

When the file's sequence number does not belong to the source (a new URL,
or diffs applied with `apply` and no `--state`), `update` finds the
starting point from the file's timestamp. A diff from there may hold
changes the file has already; applying them again does no harm. A local
directory laid out as a replication source (`file:///path`, or a plain
path) works as a URL too.

### Several programs at once

Any number of processes may read a file while one writes it: readers keep
the state they opened, and a writer reuses no space a reader may still
use. A second writer is refused. Lock files go next to the data file, or
in `MOSAIC_LOCK_DIR` when that directory is not writable.

## Requirements and limits

- Linux or macOS.
- Memory for a build grows with the extract: about 2 GiB for Utah, about
  16 GiB for the United States. Updates, extracts and exports need far
  less.
- Disk: the file is about 1.6 times the PBF, and a build needs about as
  much again for scratch files (`--tmp DIR` puts them elsewhere).
- The whole planet is not supported yet: its build needs about 80 GiB of
  memory or more.

## Documentation

- [docs/format.md](docs/format.md): the file format, version 1.0.
- [docs/report.md](docs/report.md): what was measured on California, the
  United States, Europe and the planet, and how.
- [CHANGELOG.md](CHANGELOG.md): what changed in each release.
- [CONTRIBUTING.md](CONTRIBUTING.md): tests, scripts and benchmarks.

## License

ISC. See [LICENSE](LICENSE).
