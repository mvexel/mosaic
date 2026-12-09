//! A whole Mosaic file: superblocks, trees, free space, blocks. It is
//! opened for reading and read through the way `digest` and `verify` read
//! it; then opened for writing, and a small diff is applied, as `apply`
//! does to a file it finds damaged.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mosaic_fuzz::osc::Change;
use mosaic_fuzz::store::Store;

fn diff() -> Vec<Change> {
    let node = |id, lon, lat| Change { kind: 0, id, version: 9, lon, lat, ..Default::default() };
    vec![
        node(1, 100, 200),
        node(2, -1_000_000, 500_000),
        Change { kind: 0, id: 3, delete: true, version: 9, ..Default::default() },
        Change { kind: 1, id: 1, version: 9, refs: vec![1, 2, 1], ..Default::default() },
        Change { kind: 2, id: 1, version: 9, members: vec![(1, 1, "outer".into()), (0, 7, String::new())], ..Default::default() },
    ]
}

fuzz_target!(|data: &[u8]| {
    let p = mosaic_fuzz::scratch("f.mosaic");
    let mut lock = p.clone().into_os_string();
    lock.push(".lock");
    if std::fs::write(&p, data).is_err() {
        return;
    }
    if let Ok(s) = Store::open(&p, false) {
        let _ = mosaic_fuzz::scan::digest_mosaic(&s, false);
        let _ = mosaic_fuzz::verify::verify_with(&s, 1 << 20);
        let _ = s.finish_read();
    }
    if let Ok(mut s) = Store::open(&p, true) {
        s.sync = false;
        if let Ok(mut ap) = mosaic_fuzz::apply::Applier::new(&mut s) {
            let _ = ap.apply(&diff());
        }
    }
    std::fs::remove_file(&p).ok();
    std::fs::remove_file(&lock).ok();
});
