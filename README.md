# Mosaic

A research prototype of a file format for OpenStreetMap data that is stored
by place, carries geometry inline and is updated in place.

- [docs/format.md](docs/format.md): the format.
- [docs/report.md](docs/report.md): what was measured, on which data, and
  what the measurements say about a planet file.

Mosaic is a crate of its own. It was first written on a branch of the
cosmo repository, shares no code with cosmo, and nothing in cosmo depends
on it.

## Build

```bash
cargo build --release
```

zstd is built from bundled C sources, so a C compiler is needed.

## Commands

```bash
# Convert a PBF (sorted by type and ID) to a Mosaic file. Blobs may be raw
# or compressed with zlib, lz4 or zstd. Input out of order, with an element
# twice, or with IDs below 0 or from 2^62 on is refused, as is damaged
# input. An existing output is replaced only if it is a Mosaic file, or what
# an interrupted build left, and no other process uses it.
mosaic build input.osm.pbf out.mosaic [--tmp DIR] [--block-weight N]

# Write every element back to a sorted PBF. `-` writes to standard output.
# The header carries the bounding box and the replication fields of the
# file. After an apply it leaves out the sequence number, which apply does
# not move. The bytes do not depend on the number of threads.
mosaic export out.mosaic back.osm.pbf [--compression zlib|zlib:N|none] [--tmp DIR]

# Extract a box or a polygon to a PBF, with the strategies of osmium
# extract: simple, complete_ways (the default) or smart, and their -S
# options. A polygon is a .poly file or GeoJSON.
mosaic extract out.mosaic box.osm.pbf --bbox -122.52,37.70,-122.35,37.83
mosaic extract out.mosaic area.osm.pbf --polygon area.poly -s smart -S types=multipolygon,route

# Apply osmChange files, one commit each.
mosaic apply out.mosaic 001.osc.gz 002.osc.gz [--stats apply.tsv]

# Cut planet diffs down to the region a file covers, write the regional
# diffs, and apply them.
mosaic regional-apply out.mosaic *.osc.gz --region-poly region.poly --out-dir regional/

# Check a file against itself: inline geometry against node records, rings,
# ID maps, reference tables, block placement, space accounting.
mosaic verify out.mosaic

# Compare the elements of a Mosaic file with those of a PBF.
mosaic check out.mosaic reference.osm.pbf

# Where the bytes of a file are: blocks by zoom, tables, free space.
mosaic stats out.mosaic

# Read benchmarks: decode everything, or geometry only; the same totals
# from a PBF; build the rings of every multipolygon from its own record.
mosaic scan out.mosaic [--what geometry]
mosaic scan-pbf input.osm.pbf
mosaic rings out.mosaic

# Measure an input too large to convert: the node ID map it would get, and
# the vertices its relations would carry.
mosaic sim-idmap planet.osm.pbf
mosaic sim-relations planet.osm.pbf
```

`--jobs N` before the command sets the number of threads.

## Scripts

| Script | Purpose |
|--------|---------|
| `scripts/extract-test.sh` | Extracts at three sizes, compared with `osmium extract` |
| `scripts/fetch-diffs.sh` | Download replication diffs |
| `scripts/week-test.sh` | Apply a week of diffs and compare with `osmium apply-changes` |
| `scripts/crash-test.sh` | Kill an update inside every write and check the file |
| `scripts/bench.sh` | Run commands in shuffled rounds; wall, CPU, memory |
| `scripts/bench-read-write.sh` | Read and write benchmarks against osmium and osmpbf |
| `scripts/evidence.sh` | Every measurement of the report, in stages |
| `scripts/apply-summary.py` | Per-commit statistics of `apply --stats` in one table |
| `scripts/report-numbers.py` | Medians, ratios and the planet projection, from the stage logs |

The scripts need osmium, GNU time and `shuf`. Of the stages of
`evidence.sh`, the two `pinned` ones also need `taskset`, and `uslowmem`
needs `systemd-run --user` with the memory controller.

## Tests

```bash
cargo test
```

`apply_tests.rs` grows a file from nothing with random diffs and compares it
with an in-memory model after every commit.
