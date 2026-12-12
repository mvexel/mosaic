//! Mosaic format 1.0 implementation and storage operations.
//!
//! Package name: `mosaic-osm`; Rust import name: `mosaic`.
//! This repository builds only the format library. The separate
//! [mosaic-tool](https://github.com/mvexel/mosaic-tool) repository owns the
//! executable and currently vendors a snapshot of this engine. Library changes
//! reach the tool when its snapshot is updated.
//!
//! ```no_run
//! use mosaic::{store::Store, verify};
//! # fn main() -> anyhow::Result<()> {
//! let file = Store::open(std::path::Path::new("region.mosaic"), false)?;
//! let report = verify::verify_with(&file, 64 << 20)?;
//! file.finish_read()?;
//! anyhow::ensure!(report.errors == 0, "{} inconsistencies", report.errors);
//! # Ok(())
//! # }
//! ```
//! Module APIs are experimental in 0.1; the on-disk format remains version 1.0.
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

pub mod apply;
#[cfg(test)]
mod apply_tests;
pub mod batch;
pub mod block;
pub mod build;
pub mod derive;
pub mod envelope;
#[cfg(test)]
mod export_tests;
pub mod extract;
#[cfg(test)]
mod extract_tests;
#[cfg(test)]
mod golden_tests;
pub mod lock;
#[cfg(test)]
mod lock_tests;
pub mod nodeidx;
pub mod osc;
pub mod pbf;
pub mod pbfwrite;
pub mod polygon;
pub mod regional;
pub mod replication;
pub mod rings;
pub mod scan;
pub mod sim;
pub mod space;
pub mod spill;
pub mod store;
pub mod tile;
pub mod tree;
pub mod util;
pub mod varint;
pub mod verify;
