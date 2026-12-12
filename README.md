# Mosaic

> This project was borne out of my various frustrations with the OSM PBF file format. While PBF is efficient, it lacks spatial indexing and full geometry access, making it unusable for most practical applications. Mosaic addresses these issues, at the cost of file size and the resources needed to create large `.mosaic` files. Common operations such as updating, diffing, extracting and filtering are very quick. The actual implementation of the library and the cli tool are mostly done by coding agents. I am releasing it here with no license attached, because I honestly do not know what kind of license would befit an LLM-coded project. It stands on the shoulders of the anonymous giants of actual OSS development.

## What is Mosaic?

Mosaic is a file format for OpenStreetMap data. A
Mosaic file keeps its data by place, carries the geometry of ways and
relations inline, and is updated in place from replication diffs.

This repository owns the Mosaic format specification and Rust storage library.
The [mosaic-tool repository](https://github.com/mvexel/mosaic-tool) owns the
`mosaic` command-line tool, its tests, installation and releases.

## Why Mosaic?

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

A Mosaic file is about 1.6 times the size of the PBF. The Rust library exposes
its format engine directly; its module API is experimental in 0.1.
The performance and size figures above come from the historical
[measurement report](docs/report.md), rather than guarantees for every dataset.

## Rust library

The library package is `mosaic-osm`, imported as `mosaic`. See
[README-library.md](README-library.md) for usage, API status and limitations.
The first crates.io publication is still pending; the usage guide shows a local
path dependency. This repository builds only the library:

```sh
cargo build --release
cargo test --locked
```

## Command-line tool

Use [mosaic-tool](https://github.com/mvexel/mosaic-tool) for PBF conversion,
osmChange application and derivation, polygon/bbox extraction, validation and
replication updates. Its README documents installation and all commands. The
tool currently vendors an engine snapshot, so updates to this repository do not
automatically update the tool.

## Requirements and limits

- Linux or macOS, stable Rust and a C compiler for bundled compression/TLS code.
- Memory for a build grows with the extract: about 2 GiB for Utah, about
  16 GiB for the United States. Updates, extracts and exports need far
  less.
- Disk: the file is about 1.6 times the PBF, and a build needs about as
  much again for scratch files. Set `build::BuildOpts::tmp` in the library, or
  `--tmp DIR` in `mosaic-tool`, to put them elsewhere.
- The whole planet is not supported yet: its build needs about 80 GiB of
  memory or more.

## Documentation

- [docs/format.md](docs/format.md): the file format, version 1.0.
- [docs/report.md](docs/report.md): what was measured on California, the
  United States, Europe and the planet, and how (historical measurements).
- [CHANGELOG.md](CHANGELOG.md): what changed in each release.
- [CONTRIBUTING.md](CONTRIBUTING.md): tests, scripts and benchmarks.

## License

Who the hell knows.
