//! A PBF file: blob headers, blobs, zlib, the header block and the
//! primitive blocks, every element read as the build reads it. Then the
//! same bytes as a file, through the index the build makes of it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use osmpbf::{BlobDecode, BlobReader, PrimitiveBlock};

fn read_all(b: &PrimitiveBlock) {
    for g in b.groups() {
        for n in g.dense_nodes() {
            let _ = (n.id(), n.decimicro_lon(), n.decimicro_lat());
            if let Some(i) = n.info() {
                let _ = (i.version(), i.milli_timestamp(), i.changeset(), i.uid(), i.user());
            }
            for (k, v) in n.tags() {
                let _ = (k.len(), v.len());
            }
        }
        for n in g.nodes() {
            let _ = (n.id(), n.decimicro_lon(), n.decimicro_lat());
            let i = n.info();
            let _ = (i.version(), i.milli_timestamp(), i.changeset(), i.uid(), i.user());
            for (k, v) in n.tags() {
                let _ = (k.len(), v.len());
            }
        }
        for w in g.ways() {
            let _ = w.id();
            for r in w.refs() {
                let _ = r;
            }
            let i = w.info();
            let _ = (i.version(), i.milli_timestamp(), i.changeset(), i.uid(), i.user());
            for (k, v) in w.tags() {
                let _ = (k.len(), v.len());
            }
        }
        for r in g.relations() {
            let _ = r.id();
            for m in r.members() {
                let _ = (m.member_id, &m.member_type, m.role());
            }
            let i = r.info();
            let _ = (i.version(), i.milli_timestamp(), i.changeset(), i.uid(), i.user());
            for (k, v) in r.tags() {
                let _ = (k.len(), v.len());
            }
        }
    }
}

/// The `osmpbf` crate panics on some damaged blocks (a member type it does
/// not know); mosaic turns such a panic into an error (`pbf::guarded`). So
/// that fuzzing goes on past them, a panic raised in that crate or in
/// `protobuf` is let unwind; any other panic still ends the run.
fn tolerate_panics_in_osmpbf() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let next = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let file = info.location().map(|l| l.file()).unwrap_or("");
            if !(file.contains("/osmpbf-") || file.contains("/protobuf-")) {
                next(info);
            }
        }));
    });
}

fuzz_target!(|data: &[u8]| {
    tolerate_panics_in_osmpbf();
    let _ = std::panic::catch_unwind(|| in_memory(data));
    in_file(data);
});

fn in_memory(data: &[u8]) {
    let r = BlobReader::new(std::io::Cursor::new(data));
    for blob in r.take(64) {
        let Ok(blob) = blob else {
            break;
        };
        match blob.decode() {
            Ok(BlobDecode::OsmData(b)) => read_all(&b),
            Ok(BlobDecode::OsmHeader(h)) => {
                let _ = (h.required_features(), h.optional_features());
                let _ = (
                    h.osmosis_replication_sequence_number(),
                    h.osmosis_replication_timestamp(),
                    h.osmosis_replication_base_url(),
                );
            }
            _ => {}
        }
    }
}

fn in_file(data: &[u8]) {
    // A new name each time: the reader keeps the last file open by name.
    static RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let k = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = mosaic_fuzz::scratch(&format!("{k}.osm.pbf"));
    if std::fs::write(&p, data).is_ok() {
        if let Ok(idx) = mosaic_fuzz::pbf::PbfIndex::open(&p) {
            let _ = idx.unordered(idx.rel_range(), |b| {
                read_all(b);
                Ok(())
            });
        }
        std::fs::remove_file(&p).ok();
    }
}
