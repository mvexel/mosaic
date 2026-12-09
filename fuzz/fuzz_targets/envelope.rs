//! An envelope: header, lengths, the zstd payload. The first byte picks
//! the largest payload the caller accepts, as a tree node or a snapshot.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mosaic_fuzz::envelope::*;

fuzz_target!(|data: &[u8]| {
    let Some((&pick, b)) = data.split_first() else {
        return;
    };
    let kind = b.first().copied().unwrap_or(0);
    let r = if pick & 1 == 0 {
        unwrap_max(kind, b, mosaic_fuzz::tree::MAX_NODE)
    } else {
        unwrap(kind, b)
    };
    if let Ok(raw) = r {
        // What comes out wraps again and reads back the same.
        let again = wrap(kind, &raw);
        assert_eq!(unwrap(kind, &again).unwrap().as_ref(), raw.as_ref());
    }
});
