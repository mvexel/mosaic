//! Write a seed corpus for each fuzz target from the golden files.
//!
//!     make_seeds <tests/data> <out dir> [more.mosaic | more.osm.pbf]...
//!
//! Build it with `--cfg fuzzing` (as the targets are) to get blocks with
//! stored frames as well.

use mosaic_fuzz::batch::Batch;
use mosaic_fuzz::block::{Decoder, Encoder, M_ALL};
use mosaic_fuzz::envelope;
use mosaic_fuzz::store::{Store, SB_SIZE};
use std::path::{Path, PathBuf};

fn put(out: &Path, target: &str, name: &str, b: &[u8]) {
    let d = out.join(target);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(name), b).unwrap();
}

fn from_mosaic(path: &Path, tag: &str, out: &Path) {
    let raw = std::fs::read(path).unwrap();
    if raw.len() <= 512 << 10 {
        put(out, "file", tag, &raw);
    }
    for slot in 0..2 {
        let at = slot * SB_SIZE as usize;
        put(out, "superblock", &format!("{tag}-{slot}"), &raw[at..at + SB_SIZE as usize]);
    }
    let tmp = std::env::temp_dir().join(format!("make-seeds-{}-{tag}", std::process::id()));
    std::fs::copy(path, &tmp).unwrap();
    let s = Store::open(&tmp, false).unwrap();
    let mut dec = Decoder::new().unwrap();
    let mut enc = Encoder::new(3).unwrap();
    #[cfg(fuzzing)]
    {
        enc.stored_frames = true;
    }
    for (i, (addr, e)) in s.dir.iter().unwrap().into_iter().enumerate() {
        let b = s.block(addr, e).unwrap();
        put(out, "block", &format!("{tag}-{i}"), &b);
        let mut batch = Batch::new();
        dec.decode(&b, M_ALL, &mut batch).unwrap();
        let rows = |n: usize| (0..n as u32).collect::<Vec<u32>>();
        let mut again = Vec::new();
        enc.encode(&batch, &rows(batch.n_id.len()), &rows(batch.w_id.len()), &rows(batch.r_id.len()), &mut again)
            .unwrap();
        put(out, "block", &format!("{tag}-{i}-again"), &again);
    }
    let mut snapshot = Vec::new();
    let mut journal = Vec::new();
    for (i, (e, label)) in s.live_extents().unwrap().into_iter().enumerate() {
        let kind = match label {
            "directory node" => envelope::K_DIR_NODE,
            "ID map node" => envelope::K_IDMAP_NODE,
            "reference node" => envelope::K_REFS_NODE,
            "free-space snapshot" => envelope::K_FREE,
            "free-space journal" => {
                // Only the committed bytes of the newest segment are written.
                let used = mosaic_fuzz::store::Extent { off: e.off, len: s.sb.journal_used };
                journal = s.read_ext(used).unwrap();
                continue;
            }
            _ => continue,
        };
        let b = s.read_ext(e).unwrap();
        let payload = envelope::unwrap(kind, &b).unwrap().into_owned();
        if i % 3 == 0 || kind == envelope::K_FREE {
            put(out, "envelope", &format!("{tag}-{i}-a"), &[[0u8].as_slice(), &b].concat());
            put(out, "envelope", &format!("{tag}-{i}-b"), &[[1u8].as_slice(), &b].concat());
        }
        if kind == envelope::K_FREE {
            snapshot = payload;
        } else {
            put(out, "tree_node", &format!("{tag}-{i}"), &payload);
        }
    }
    let n = (snapshot.len() as u16).to_le_bytes();
    put(out, "free_space", &format!("{tag}-snapshot"), &[&n[..], &snapshot].concat());
    put(out, "free_space", &format!("{tag}-journal"), &[&n[..], &snapshot, &journal].concat());
    drop(s);
    std::fs::remove_file(&tmp).ok();
    let mut lock = tmp.into_os_string();
    lock.push(".lock");
    std::fs::remove_file(lock).ok();
}

fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (data, out) = (&args[0], &args[1]);
    from_mosaic(&data.join("fixture.mosaic"), "fixture", out);
    from_mosaic(&data.join("fixture-applied.mosaic"), "applied", out);
    for (i, p) in args[2..].iter().enumerate() {
        if p.extension().is_some_and(|e| e == "mosaic") {
            from_mosaic(p, &format!("extra{i}"), out);
        } else {
            put(out, "pbf", &format!("extra{i}"), &std::fs::read(p).unwrap());
        }
    }
    let gz = std::fs::read(data.join("fixture.osc.gz")).unwrap();
    put(out, "osc", "fixture.osc.gz", &gz);
    let mut plain = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::MultiGzDecoder::new(&gz[..]), &mut plain).unwrap();
    // The first changes of the diff, cut at an element's end.
    let cut = plain.windows(7).enumerate().filter(|(_, w)| w == b"</node>").map(|(i, _)| i + 7).nth(20);
    put(out, "osc", "fixture-head.osc", &plain[..cut.unwrap_or(plain.len())]);
    put(
        out,
        "osc",
        "small.osc",
        br#"<?xml version='1.0' encoding='UTF-8'?>
<osmChange version="0.6">
<modify><node id="1" version="2" timestamp="2026-11-30T12:34:56Z" uid="3" user="a&amp;b" changeset="4" lat="47.1" lon="-122.25"><tag k="k" v="v"/></node></modify>
<create><way id="5" version="1" timestamp="2026-11-30T12:34:56Z" changeset="4"><nd ref="1"/><nd ref="2"/><tag k="highway" v="road"/></way></create>
<delete><relation id="7" version="3"><member type="way" ref="5" role="outer"/></relation></delete>
</osmChange>
"#,
    );
    put(out, "pbf", "fixture.osm.pbf", &std::fs::read(data.join("fixture.osm.pbf")).unwrap());
}
