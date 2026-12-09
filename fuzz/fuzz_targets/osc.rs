//! An osmChange file, plain or gzip-compressed, read with the limits that
//! `osc::read` gives a file of its size. Run with `-rss_limit_mb`, a file
//! that takes far more memory than its size is a finding.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mosaic_fuzz::osc;
use std::io::BufReader;

fuzz_target!(|data: &[u8]| {
    let gz = data.starts_with(&[0x1f, 0x8b]);
    let lim = osc::Limits::for_file(data.len() as u64, gz);
    let r = if gz {
        osc::read_from(BufReader::new(flate2::read::MultiGzDecoder::new(data)), lim)
    } else {
        osc::read_from(data, lim)
    };
    if let Ok(changes) = r {
        // Within the limits of one element, and of the file.
        let mut heap = 0u64;
        for c in &changes {
            assert!(c.tags.len() <= osc::MAX_TAGS && c.refs.len() <= osc::MAX_NODES && c.members.len() <= osc::MAX_MEMBERS);
            assert!((-1_800_000_000..=1_800_000_000).contains(&c.lon) && (-900_000_000..=900_000_000).contains(&c.lat));
            heap += c.heap();
        }
        assert!(heap <= lim.parsed);
        let latest = osc::latest(&changes);
        // What is read writes out and reads back the same.
        let mut out = Vec::new();
        let owned: Vec<osc::Change> = latest.into_iter().cloned().collect();
        osc::write(&mut out, &owned).unwrap();
        let back = osc::read_from(&out[..], osc::Limits::NONE).expect("written change file does not read");
        assert_eq!(back.len(), owned.len());
        for (a, b) in owned.iter().zip(&back) {
            assert_eq!((a.kind, a.id, a.lon, a.lat), (b.kind, b.id, b.lon, b.lat));
            assert_eq!((&a.tags, &a.refs, &a.members), (&b.tags, &b.refs, &b.members));
        }
    }
});
