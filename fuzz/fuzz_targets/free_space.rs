//! The free-space snapshot and a journal segment after it.
//!
//! Input: snapshot length (u16, little-endian), the snapshot payload, then
//! a journal segment (header and records). What loads is then used as a
//! writer uses it, and must stay a state in which no two extents share
//! space.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mosaic_fuzz::space::*;

fn no_overlap(a: &Allocator) {
    let l = a.free_list();
    assert!(l.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0), "free extents overlap: {l:?}");
    assert!(l.last().is_none_or(|&(o, n)| o + n <= a.end_units), "free space past the end");
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let n = (u16::from_le_bytes([data[0], data[1]]) as usize).min(data.len() - 2);
    let (snap, seg) = data[2..].split_at(n);
    let Ok(mut a) = Allocator::load_snapshot(snap) else {
        return;
    };
    // A snapshot that loads describes itself again.
    assert_eq!(Allocator::load_snapshot(&a.snapshot()).ok().as_ref(), Some(&a));
    let _ = parse_segment_header(seg);
    if let Ok(recs) = records(seg) {
        for r in recs {
            if a.replay(r).is_err() {
                return;
            }
        }
    }
    // What the store checks once the journal is replayed.
    if a.check().is_err() || a.end_units > u64::MAX / 64 {
        return;
    }
    a.retire(a.gen);
    no_overlap(&a);
    // A commit: allocations, a release, the record, the next generation.
    let gen = a.gen;
    let x = a.alloc(3);
    let y = a.alloc(1);
    a.release(x, 3);
    let rec = a.record();
    a.committed(gen);
    a.retire(gen.saturating_add(1));
    let _ = (y, rec, a.free_units(), a.free_extents(), a.snapshot_bound());
    no_overlap(&a);
    assert!(Allocator::load_snapshot(&a.snapshot()).is_ok());
});
