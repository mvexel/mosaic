//! A superblock slot.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // A slot is 4096 bytes; shorter input is padded with zeros, as the
    // rest of a slot is.
    let mut b = data.to_vec();
    if b.len() < 4096 {
        b.resize(4096, 0);
    }
    mosaic_fuzz::store::fuzz_superblock(&b);
});
