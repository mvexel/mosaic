//! The sources of mosaic, built as a library for the fuzz targets.
//!
//! The crate under test is a program, not a library, so its modules are
//! included here by path. They refer to each other as `crate::…`, which
//! holds here too. A module added to `src/` that these depend on must be
//! listed here as well.
//!
//! The targets are built with `--cfg fuzzing`: the readers then skip
//! their checksums, which a fuzzer cannot forge, and test what lies behind
//! them.

#![allow(dead_code, unused_imports, clippy::all)]

#[path = "../../src/apply.rs"]
pub mod apply;
#[path = "../../src/batch.rs"]
pub mod batch;
#[path = "../../src/block.rs"]
pub mod block;
#[path = "../../src/build.rs"]
pub mod build;
#[path = "../../src/envelope.rs"]
pub mod envelope;
#[path = "../../src/extract.rs"]
pub mod extract;
#[path = "../../src/lock.rs"]
pub mod lock;
#[path = "../../src/nodeidx.rs"]
pub mod nodeidx;
#[path = "../../src/osc.rs"]
pub mod osc;
#[path = "../../src/pbf.rs"]
pub mod pbf;
#[path = "../../src/pbfwrite.rs"]
pub mod pbfwrite;
#[path = "../../src/polygon.rs"]
pub mod polygon;
#[path = "../../src/regional.rs"]
pub mod regional;
#[path = "../../src/rings.rs"]
pub mod rings;
#[path = "../../src/scan.rs"]
pub mod scan;
#[path = "../../src/sim.rs"]
pub mod sim;
#[path = "../../src/space.rs"]
pub mod space;
#[path = "../../src/spill.rs"]
pub mod spill;
#[path = "../../src/store.rs"]
pub mod store;
#[path = "../../src/tile.rs"]
pub mod tile;
#[path = "../../src/tree.rs"]
pub mod tree;
#[path = "../../src/util.rs"]
pub mod util;
#[path = "../../src/varint.rs"]
pub mod varint;
#[path = "../../src/verify.rs"]
pub mod verify;

use batch::Batch;

/// Read every row of a decoded batch the way the commands do, so that a
/// decoder that returns rows whose parts do not agree fails here.
pub fn touch(b: &Batch) {
    for r in 0..b.n_id.len() as u32 {
        let _ = (b.node_home(r), b.node_weight(r));
        for i in b.n_tag[r as usize].range() {
            let _ = (b.strings.get(b.nt_key[i]), b.strings.get(b.nt_val[i]));
        }
        let _ = b.strings.get(b.n_meta[r as usize].user);
    }
    for r in 0..b.w_id.len() as u32 {
        let _ = (b.way_refs(r), b.way_home(r), b.way_weight(r));
        assert_eq!(b.way_lons(r).len(), b.way_lats(r).len());
        for i in b.w_tag[r as usize].range() {
            let _ = (b.strings.get(b.wt_key[i]), b.strings.get(b.wt_val[i]));
        }
    }
    for r in 0..b.r_id.len() as u32 {
        let _ = (b.rel_home(r), b.rel_weight(r), b.rel_rings(r));
        for m in b.r_mem[r as usize].range() {
            let _ = (b.m_type[m], b.m_ref[m], b.strings.get(b.m_role[m]));
            let _ = b.member_has_geom(m);
        }
        for i in b.r_tag[r as usize].range() {
            let _ = (b.strings.get(b.rt_key[i]), b.strings.get(b.rt_val[i]));
        }
        if rings::is_area_relation(b, r) {
            let _ = rings::expand(b, r);
            let _ = rings::assemble(b, r);
        }
    }
}

/// A scratch file name of this process, for targets that need a path.
pub fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::var_os("MOSAIC_FUZZ_TMP")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join(format!("mosaic-fuzz-{}-{name}", std::process::id()))
}
