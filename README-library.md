# Mosaic format library

`mosaic-osm` reads and writes Mosaic format 1.0: OpenStreetMap data stored by
place, with inline way/relation geometry and atomic updates from osmChange diffs.
The crate's Rust import name is `mosaic`.

```toml
[dependencies]
mosaic = { package = "mosaic-osm", version = "0.1" }
```

```rust,no_run
use mosaic::{store::Store, verify};

fn main() -> anyhow::Result<()> {
    let file = Store::open(std::path::Path::new("region.mosaic"), false)?;
    println!("nodes, ways, relations: {:?}", file.sb.counts);
    let report = verify::verify_with(&file, 64 << 20)?;
    file.finish_read()?;
    anyhow::ensure!(report.errors == 0, "{} inconsistencies", report.errors);
    Ok(())
}
```

The module API is experimental in 0.1. The on-disk format is independently
versioned and frozen at 1.0. Existing format 1.0 files stay readable.

## Operations

- `build`: create a Mosaic file from a PBF sorted by type and ID.
- `store`: open snapshots, manage locks and commit updates.
- `osc`, `apply`: parse and apply osmChange diffs.
- `derive`: derive an applicable osmChange between two Mosaic snapshots.
- `polygon`, `extract`: select by bbox, `.poly` or GeoJSON, with simple,
  complete-ways or smart extraction strategies.
- `pbfwrite`: write PBF exports, including replication metadata.
- `replication`: fetch and apply missing replication diffs.
- `verify`: validate geometry, references, indexes and allocation.

See the [format specification](https://github.com/mvexel/mosaic/blob/main/docs/format.md)
and the module documentation for details. The separate `mosaic-tool` repository
owns the user-facing CLI. This crate provides the shared format engine; it does
not require or launch a separate executable.

The library builds by default. The optional `reference-cli` feature also builds
this repository's reference `mosaic` executable and its command-line tests:

```sh
cargo build --release --features reference-cli
cargo test --locked --all-features
```

## Requirements and limits

Linux or macOS, stable Rust, and a C compiler for bundled compression/TLS sources.
PBF builds need memory proportional to the input; whole-planet builds are not yet
supported. Deriving changes holds snapshot elements in memory and requires
forward version/timestamp order. It preserves elements, not replication state.
File readers pin a generation; call `finish_read` to report read errors before
releasing it.

ISC license; see LICENSE. Test fixtures contain OpenStreetMap data, copyright
OpenStreetMap contributors, under the ODbL; see https://www.openstreetmap.org/copyright.
