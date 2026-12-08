//! The golden files in `tests/data`: a format change that was not meant
//! fails here. `scripts/golden.sh` writes them again when one is meant.
//!
//! - `fixture.osm.pbf`, a small extract (OpenStreetMap data, ODbL), and
//!   `fixture.mosaic`, its build: a build must give these bytes, with any
//!   number of threads, and the file must read back to the extract.
//! - `fixture.osc.gz`, a diff of that area, and `fixture-applied.mosaic`,
//!   the file after it: it must read as `digests.txt` says, and applying the
//!   diff now must give the same elements.

use crate::apply::Applier;
use crate::build::{build, BuildOpts};
use crate::scan::{digest_mosaic, digest_pbf, Digest};
use crate::store::Store;
use crate::verify;
use std::path::{Path, PathBuf};

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mosaic-golden-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn show(d: &Digest) -> String {
    format!(
        "counts {:?} sum {:032x}{:032x}{:032x} xor {:032x}{:032x}{:032x}",
        d.count, d.sum[0], d.sum[1], d.sum[2], d.xor[0], d.xor[1], d.xor[2]
    )
}

fn expected(name: &str) -> String {
    let all = std::fs::read_to_string(data("digests.txt")).unwrap();
    all.lines()
        .find_map(|l| l.strip_prefix(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no digest of {name}"))
        .to_string()
}

/// A golden file opened from a copy: opening writes a lock file next to
/// the data file, which does not belong in the source tree.
fn open_copy(name: &str, dir: &Path, writable: bool) -> Store {
    let p = dir.join(name);
    std::fs::copy(data(name), &p).unwrap();
    Store::open(&p, writable).unwrap()
}

#[test]
fn golden_files_read_back() {
    let dir = scratch("read");
    let s = open_copy("fixture.mosaic", &dir, false);
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture"));
    let (src, _) = digest_pbf(&data("fixture.osm.pbf"), false).unwrap();
    assert_eq!(show(&d), show(&src), "the file does not read back to its source");
    let rep = verify::verify_with(&s, 1 << 16).unwrap();
    assert_eq!(rep.errors, 0, "{:#?}", rep.messages);

    let s = open_copy("fixture-applied.mosaic", &dir, false);
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture-applied"));
    let rep = verify::verify_with(&s, 1 << 16).unwrap();
    assert_eq!(rep.errors, 0, "{:#?}", rep.messages);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn golden_build_is_byte_identical() {
    let dir = scratch("build");
    let want = std::fs::read(data("fixture.mosaic")).unwrap();
    for threads in [1, 3, 8] {
        let out = dir.join(format!("b{threads}.mosaic"));
        let opts = BuildOpts {
            part_zoom: 11,
            target_weight: 8192,
            level: 3,
            spill_batch: 4 << 20,
            buffer: 512 << 20,
            tmp: dir.clone(),
            sync: false,
        };
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| build(&data("fixture.osm.pbf"), &out, &opts)).unwrap();
        let got = std::fs::read(&out).unwrap();
        assert!(got == want, "a build with {threads} threads differs from tests/data/fixture.mosaic");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn golden_diff_applies_to_the_same_elements() {
    let dir = scratch("apply");
    let mut s = open_copy("fixture.mosaic", &dir, true);
    s.sync = false;
    let changes = crate::osc::read(&data("fixture.osc.gz")).unwrap();
    Applier::new(&mut s).unwrap().apply(&changes).unwrap();
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture-applied"));
    std::fs::remove_dir_all(&dir).ok();
}
