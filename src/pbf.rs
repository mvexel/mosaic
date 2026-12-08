//! Reading the source PBF with the `osmpbf` crate.

use anyhow::{bail, Context, Result};
use osmpbf::{BlobDecode, BlobReader, BlobType, ByteOffset, PrimitiveBlock};
use rayon::prelude::*;
use std::cell::RefCell;
use std::fs::File;
use std::io::BufReader;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Run `f` on the block at `off`, with a panic in it turned into an
/// error. Found by fuzzing: the `osmpbf` crate panics on some damaged
/// blocks, such as a relation member of a type it does not know, and a
/// damaged input must not crash the program.
fn guard<T>(off: u64, f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| bail!("the PBF block at byte {off} is damaged"))
}

pub struct PbfIndex {
    pub path: PathBuf,
    /// Offsets of the data blobs, in file order.
    pub blobs: Vec<u64>,
    /// First blob that holds ways or relations; first that holds relations.
    pub first_way: usize,
    pub first_rel: usize,
    pub repl_seq: i64,
    pub repl_ts: i64,
    /// Replication base URL from the header, empty if absent.
    pub repl_url: String,
}

thread_local! {
    static READER: RefCell<Option<(PathBuf, BlobReader<BufReader<File>>)>> = const { RefCell::new(None) };
}

pub fn read_block(path: &Path, off: u64) -> Result<PrimitiveBlock> {
    READER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_none_or(|(p, _)| p != path) {
            let r = BlobReader::seekable_from_path(path)
                .with_context(|| format!("open {}", path.display()))?;
            *slot = Some((path.to_path_buf(), r));
        }
        let Some((_, r)) = slot.as_mut() else {
            bail!("reader slot empty");
        };
        let blob = r.blob_from_offset(ByteOffset(off)).context("read blob")?;
        match blob.decode().context("decode blob")? {
            BlobDecode::OsmData(b) => Ok(b),
            _ => bail!("blob at {off} is not a data blob"),
        }
    })
}

fn kinds(b: &PrimitiveBlock) -> (bool, bool, bool) {
    let (mut n, mut w, mut r) = (false, false, false);
    for g in b.groups() {
        n |= g.dense_nodes().next().is_some() || g.nodes().next().is_some();
        w |= g.ways().next().is_some();
        r |= g.relations().next().is_some();
    }
    (n, w, r)
}

impl PbfIndex {
    /// Walk the blob headers and find where ways and relations start. The
    /// input must be sorted by type, then ID.
    pub fn open(path: &Path) -> Result<PbfIndex> {
        let mut r = BlobReader::seekable_from_path(path)
            .with_context(|| format!("open {}", path.display()))?;
        let mut blobs = Vec::new();
        let mut header_off = None;
        while let Some(h) = r.next_header_skip_blob() {
            let (h, off) = h.context("read blob header")?;
            let off = off.context("blob offset unavailable")?;
            match h.blob_type() {
                BlobType::OsmData => blobs.push(off.0),
                BlobType::OsmHeader => header_off = Some(off),
                BlobType::Unknown(_) => {}
            }
        }
        let (mut repl_seq, mut repl_ts, mut repl_url) = (0, 0, String::new());
        if let Some(off) = header_off {
            if let BlobDecode::OsmHeader(h) = r.blob_from_offset(off)?.decode()? {
                for f in h.required_features() {
                    match f.as_str() {
                        "OsmSchema-V0.6" | "DenseNodes" => {}
                        "HistoricalInformation" => bail!(
                            "{} is a history file (several versions per element); \
                             Mosaic holds one version of each element",
                            path.display()
                        ),
                        _ => bail!("{} requires the PBF feature {f:?}, which is not supported", path.display()),
                    }
                }
                repl_seq = h.osmosis_replication_sequence_number().unwrap_or(0);
                repl_ts = h.osmosis_replication_timestamp().unwrap_or(0);
                repl_url = h.osmosis_replication_base_url().unwrap_or("").to_string();
            }
        }
        let mut idx = PbfIndex {
            path: path.to_path_buf(),
            blobs,
            first_way: 0,
            first_rel: 0,
            repl_seq,
            repl_ts,
            repl_url,
        };
        // Highest element type present in a blob is monotone in a sorted file.
        let top = |i: usize| -> Result<u8> {
            let off = idx.blobs[i];
            let (_, w, r) = guard(off, || Ok(kinds(&read_block(&idx.path, off)?)))?;
            Ok(if r {
                2
            } else if w {
                1
            } else {
                0
            })
        };
        let search = |level: u8| -> Result<usize> {
            let (mut lo, mut hi) = (0usize, idx.blobs.len());
            while lo < hi {
                let mid = (lo + hi) / 2;
                if top(mid)? < level {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            Ok(lo)
        };
        idx.first_way = search(1)?;
        idx.first_rel = search(2)?;
        Ok(idx)
    }

    /// Blobs that can hold nodes, ways, relations. Neighbouring ranges
    /// overlap by one blob in case a blob mixes two types.
    pub fn node_range(&self) -> Range<usize> {
        0..(self.first_way + 1).min(self.blobs.len())
    }
    pub fn way_range(&self) -> Range<usize> {
        self.first_way..(self.first_rel + 1).min(self.blobs.len())
    }
    pub fn rel_range(&self) -> Range<usize> {
        self.first_rel..self.blobs.len()
    }

    /// Run `work` on every block of `range` in parallel and hand the results
    /// to `consume` in file order.
    pub fn ordered<T: Send>(
        &self,
        range: Range<usize>,
        work: impl Fn(&PrimitiveBlock) -> Result<T> + Sync,
        mut consume: impl FnMut(T) -> Result<()>,
    ) -> Result<()> {
        // A block is a millisecond or two of work. Enough of them under way
        // that no thread runs dry, and enough results allowed to wait that
        // one slow block does not stop the rest.
        let threads = rayon::current_num_threads() as u64;
        let window = crate::util::Window {
            active: threads * 4,
            waiting: threads * 16,
        };
        crate::util::in_order(
            &self.blobs[range],
            window,
            |_| 1,
            |&off| guard(off, || work(&read_block(&self.path, off)?)),
            |r| consume(r?),
        )
    }

    /// Run `work` on every block of `range` in parallel, order not kept.
    pub fn unordered<T: Send>(
        &self,
        range: Range<usize>,
        work: impl Fn(&PrimitiveBlock) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        self.blobs[range]
            .par_iter()
            .map(|&off| guard(off, || work(&read_block(&self.path, off)?)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(out: &mut Vec<u8>, key: u8, b: &[u8]) {
        out.push(key);
        crate::varint::put_u(out, b.len() as u64);
        out.extend_from_slice(b);
    }

    /// Found by fuzzing: the `osmpbf` crate panics on damaged blocks. The
    /// input in fuzz/regressions/pbf overflows a multiplication, which
    /// panics only with overflow checks (`golden_tests::fuzz_regressions`).
    /// A relation member of a type it does not know panics in any build:
    /// here such a file is made by hand, one relation whose member has
    /// type 7; reading it is an error, not a crash.
    #[test]
    fn unknown_member_type_is_an_error() {
        let mut rel = vec![0x08, 0x02];
        field(&mut rel, 0x42, &[0]);
        field(&mut rel, 0x4a, &[2]);
        field(&mut rel, 0x52, &[7]);
        let mut group = Vec::new();
        field(&mut group, 0x22, &rel);
        let mut block = Vec::new();
        field(&mut block, 0x0a, &[0x0a, 0x00]);
        field(&mut block, 0x12, &group);
        let mut blob = Vec::new();
        field(&mut blob, 0x0a, &block);
        let mut header = Vec::new();
        field(&mut header, 0x0a, b"OSMData");
        header.push(0x18);
        crate::varint::put_u(&mut header, blob.len() as u64);
        let mut file = (header.len() as u32).to_be_bytes().to_vec();
        file.extend_from_slice(&header);
        file.extend_from_slice(&blob);
        let p = std::env::temp_dir().join(format!("mosaic-member-type-{}.osm.pbf", std::process::id()));
        std::fs::write(&p, &file).unwrap();
        let idx = PbfIndex::open(&p).unwrap();
        let r = idx.unordered(idx.rel_range(), |b| {
            for g in b.groups() {
                for r in g.relations() {
                    for m in r.members() {
                        let _ = (m.member_id, m.role());
                    }
                }
            }
            Ok(())
        });
        let err = r.unwrap_err().to_string();
        assert!(err.contains("damaged"), "{err}");
        std::fs::remove_file(&p).ok();
    }
}
