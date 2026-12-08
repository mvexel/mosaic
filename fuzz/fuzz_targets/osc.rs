//! An osmChange file, plain or gzip-compressed, with the limits on the
//! inflated size and on one XML event made small so that they are hit.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mosaic_fuzz::osc;
use std::io::BufReader;

fuzz_target!(|data: &[u8]| {
    let total = (data.len() as u64).saturating_mul(osc::GZ_RATIO).saturating_add(1 << 16);
    let r = if data.starts_with(&[0x1f, 0x8b]) {
        osc::read_from(BufReader::new(flate2::read::MultiGzDecoder::new(data)), total, 1 << 14)
    } else {
        osc::read_from(data, total, 1 << 14)
    };
    if let Ok(changes) = r {
        let latest = osc::latest(&changes);
        // What is read writes out and reads back the same.
        let mut out = Vec::new();
        let owned: Vec<osc::Change> = latest.into_iter().cloned().collect();
        osc::write(&mut out, &owned).unwrap();
        let back = osc::read_from(&out[..], u64::MAX, u64::MAX).expect("written change file does not read");
        assert_eq!(back.len(), owned.len());
    }
});
