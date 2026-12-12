//! Export to PBF, read back with an independent decoder (the osmpbf crate).
//!
//! A file is filled through `apply` with elements that cover the corners of
//! the PBF encoding: users with odd names, large changesets, ways without
//! nodes or with missing nodes, relations without members or with
//! themselves as member, coordinates at the edges of the world, and IDs in
//! many buckets of the sink. The export must read back to the file's
//! elements, sorted by type and ID, with the header the superblock implies,
//! and be the same bytes whatever the number of threads.

use crate::apply::Applier;
use crate::batch::Batch;
use crate::block::{Decoder, M_ALL};
use crate::extract::export;
use crate::osc::Change;
use crate::pbfwrite::{PbfHeader, PbfSink};
use crate::store::{Store, INCOMPAT_NO_METADATA};
use crate::tile::BBox;
use osmpbf::{BlobDecode, BlobReader, Element, ElementReader, RelMemberType};
use std::collections::BTreeMap;
use std::path::Path;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn scratch(name: &str) -> crate::util::TestDir {
    let d = crate::util::TestDir::new(format!("mosaic-export-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const USERS: [&str; 6] = ["", "alice", "Bjørn Ø", "名前", "a b&c<d>\"e'=,", "u"];

fn meta(rng: &mut Rng, c: &mut Change) {
    c.version = 1 + rng.below(2000) as u32;
    c.ts = 1_100_000_000 + rng.below(700_000_000) as u32;
    c.cs = match rng.below(10) {
        0 => u32::MAX,
        1 => 1,
        _ => rng.below(200_000_000) as u32,
    };
    c.uid = match rng.below(10) {
        0 => 0,
        1 => i32::MAX as u32,
        _ => rng.below(30_000_000) as u32,
    };
    c.user = if c.uid == 0 {
        String::new()
    } else {
        let u = USERS[rng.below(USERS.len() as u64) as usize];
        if u == "u" {
            "u".repeat(255)
        } else {
            u.to_string()
        }
    };
}

fn tags(rng: &mut Rng, most: u64) -> Vec<(String, String)> {
    let n = rng.below(most + 1);
    let mut t: Vec<(String, String)> = (0..n)
        .map(|i| {
            let k = match rng.below(5) {
                0 => format!("name:{i}"),
                1 => "highway".to_string(),
                2 => format!("k=é{i}"),
                // Index 0 ends the tags of a dense node; an empty key may
                // not have it.
                3 => String::new(),
                _ => format!("note{i}"),
            };
            let v = match rng.below(5) {
                0 => String::new(),
                1 => "x".repeat(255),
                2 => "ünïcødé ✓".to_string(),
                _ => format!("{}", rng.below(1000)),
            };
            (k, v)
        })
        .collect();
    t.sort();
    t.dedup_by(|a, b| a.0 == b.0);
    t
}

/// Elements that cover the corners of the encoding. Node IDs fall in
/// many buckets of the sink; relations are more than one block's worth.
fn elements(seed: u64) -> Vec<Change> {
    let mut rng = Rng(seed * 2 + 1);
    let mut out = Vec::new();
    let mut node_ids = Vec::new();
    for i in 0..30_000i64 {
        let id = 1 + i * 997 + (i / 3000) * (1 << 25);
        let (lon, lat) = match i {
            0 => (-1_800_000_000, -900_000_000),
            1 => (1_800_000_000, 900_000_000),
            2 => (0, 0),
            _ => (
                (rng.below(3_600_000_001) as i64 - 1_800_000_000) as i32,
                (rng.below(1_800_000_001) as i64 - 900_000_000) as i32,
            ),
        };
        let mut c = Change {
            kind: 0,
            id,
            lon,
            lat,
            ..Default::default()
        };
        meta(&mut rng, &mut c);
        if rng.below(3) == 0 {
            c.tags = tags(&mut rng, 6);
        }
        node_ids.push(id);
        out.push(c);
    }
    let mut way_ids = Vec::new();
    for i in 0..12_000i64 {
        let id = 5 + i * 31 + (i / 4000) * (1 << 26);
        let mut c = Change {
            kind: 1,
            id,
            ..Default::default()
        };
        meta(&mut rng, &mut c);
        c.tags = tags(&mut rng, 4);
        let n = match rng.below(20) {
            0 => 0,
            1 => 1,
            _ => 2 + rng.below(60) as usize,
        };
        for _ in 0..n {
            let r = if rng.below(50) == 0 {
                // A node the file does not hold.
                9_000_000_000 + rng.below(1000) as i64
            } else {
                node_ids[rng.below(node_ids.len() as u64) as usize]
            };
            c.refs.push(r);
        }
        if n > 2 && rng.below(4) == 0 {
            let first = c.refs[0];
            c.refs.push(first);
        }
        way_ids.push(id);
        out.push(c);
    }
    for i in 0..9_000i64 {
        let id = 3 + i * 7;
        let mut c = Change {
            kind: 2,
            id,
            ..Default::default()
        };
        meta(&mut rng, &mut c);
        c.tags = tags(&mut rng, 5);
        let n = match rng.below(10) {
            0 => 0,
            _ => 1 + rng.below(40) as usize,
        };
        for _ in 0..n {
            let role = ["", "outer", "inner", "stop", "rôle ✓"][rng.below(5) as usize].to_string();
            let m = match rng.below(10) {
                0..=3 => (0, node_ids[rng.below(node_ids.len() as u64) as usize], role),
                4..=7 => (1, way_ids[rng.below(way_ids.len() as u64) as usize], role),
                8 => (2, id, role),
                _ => (2, 3 + rng.below(9_000) as i64 * 7, role),
            };
            c.members.push(m);
        }
        out.push(c);
    }
    out
}

/// A file holding `changes`, with the header fields a build would set.
fn file(dir: &Path, changes: &[Change], meta: bool) -> Store {
    let path = dir.join(if meta { "m.mosaic" } else { "n.mosaic" });
    let mut store = Store::create(&path, 4096).unwrap();
    store.sync = false;
    if !meta {
        store.sb.incompat |= INCOMPAT_NO_METADATA;
    }
    store.sb.repl_seq = 7_404_200;
    store.sb.repl_url = "https://planet.openstreetmap.org/replication/minute".into();
    store.sb.bbox = BBox {
        min_lon: -1_119_000_000,
        min_lat: 370_000_000,
        max_lon: -1_090_000_000,
        max_lat: 420_000_000,
    };
    store.commit().unwrap();
    // Applied in a few commits, so that elements move between blocks.
    for part in changes.chunks(changes.len() / 3 + 1) {
        Applier::new(&mut store).unwrap().apply(part).unwrap();
    }
    store
}

/// Every element of a file, as the export should write it.
fn read_file(store: &Store) -> BTreeMap<(u8, i64), Change> {
    let mut out = BTreeMap::new();
    let mut dec = Decoder::new().unwrap();
    let s = |b: &Batch, id: u32| String::from_utf8(b.strings.get(id).to_vec()).unwrap();
    for (addr, ext) in store.dir.iter().unwrap() {
        let mut b = Batch::new();
        dec.decode(&store.block(addr, ext).unwrap(), M_ALL, &mut b)
            .unwrap();
        let m = |c: &mut Change, m: crate::batch::Meta| {
            (c.version, c.ts, c.cs, c.uid) = (m.version, m.ts, m.cs, m.uid);
            c.user = s(&b, m.user);
        };
        for r in 0..b.n_id.len() {
            let mut c = Change {
                kind: 0,
                id: b.n_id[r],
                lon: b.n_lon[r],
                lat: b.n_lat[r],
                tags: b.n_tag[r]
                    .range()
                    .map(|i| (s(&b, b.nt_key[i]), s(&b, b.nt_val[i])))
                    .collect(),
                ..Default::default()
            };
            m(&mut c, b.n_meta[r]);
            out.insert((0, c.id), c);
        }
        for r in 0..b.w_id.len() {
            let mut c = Change {
                kind: 1,
                id: b.w_id[r],
                tags: b.w_tag[r]
                    .range()
                    .map(|i| (s(&b, b.wt_key[i]), s(&b, b.wt_val[i])))
                    .collect(),
                refs: b.way_refs(r as u32).to_vec(),
                ..Default::default()
            };
            m(&mut c, b.w_meta[r]);
            out.insert((1, c.id), c);
        }
        for r in 0..b.r_id.len() {
            let mut c = Change {
                kind: 2,
                id: b.r_id[r],
                tags: b.r_tag[r]
                    .range()
                    .map(|i| (s(&b, b.rt_key[i]), s(&b, b.rt_val[i])))
                    .collect(),
                members: b.r_mem[r]
                    .range()
                    .map(|i| (b.m_type[i], b.m_ref[i], s(&b, b.m_role[i])))
                    .collect(),
                ..Default::default()
            };
            m(&mut c, b.r_meta[r]);
            out.insert((2, c.id), c);
        }
    }
    out
}

/// What a PBF holds, in file order, and how many elements carry metadata.
fn read_pbf(path: &Path) -> (Vec<Change>, usize) {
    let mut out = Vec::new();
    let mut with_meta = 0;
    let own = |t: osmpbf::TagIter| -> Vec<(String, String)> {
        t.map(|(k, v)| (k.to_string(), v.to_string())).collect()
    };
    ElementReader::from_path(path)
        .unwrap()
        .for_each(|e| {
            let mut c = Change::default();
            match e {
                Element::DenseNode(n) => {
                    (c.kind, c.id, c.lon, c.lat) =
                        (0, n.id(), n.decimicro_lon(), n.decimicro_lat());
                    c.tags = n
                        .tags()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect();
                    if let Some(i) = n.info() {
                        with_meta += 1;
                        c.version = i.version() as u32;
                        c.ts = (i.milli_timestamp() / 1000) as u32;
                        c.cs = i.changeset() as u32;
                        c.uid = i.uid() as u32;
                        c.user = i.user().unwrap().to_string();
                    }
                }
                Element::Node(_) => panic!("the export writes dense nodes only"),
                Element::Way(w) => {
                    (c.kind, c.id) = (1, w.id());
                    c.tags = own(w.tags());
                    c.refs = w.refs().collect();
                    let i = w.info();
                    if let Some(v) = i.version() {
                        with_meta += 1;
                        c.version = v as u32;
                        c.ts = (i.milli_timestamp().unwrap() / 1000) as u32;
                        c.cs = i.changeset().unwrap() as u32;
                        c.uid = i.uid().unwrap() as u32;
                        c.user = i.user().unwrap().unwrap().to_string();
                    }
                }
                Element::Relation(r) => {
                    (c.kind, c.id) = (2, r.id());
                    c.tags = own(r.tags());
                    c.members = r
                        .members()
                        .map(|m| {
                            let t = match m.member_type {
                                RelMemberType::Node => 0,
                                RelMemberType::Way => 1,
                                RelMemberType::Relation => 2,
                            };
                            (t, m.member_id, m.role().unwrap().to_string())
                        })
                        .collect();
                    let i = r.info();
                    if let Some(v) = i.version() {
                        with_meta += 1;
                        c.version = v as u32;
                        c.ts = (i.milli_timestamp().unwrap() / 1000) as u32;
                        c.cs = i.changeset().unwrap() as u32;
                        c.uid = i.uid().unwrap() as u32;
                        c.user = i.user().unwrap().unwrap().to_string();
                    }
                }
            }
            out.push(c);
        })
        .unwrap();
    (out, with_meta)
}

fn export_with(store: &Store, out: &Path, threads: usize) -> [u64; 3] {
    export_zlib(store, out, threads, Some(6))
}

fn export_zlib(store: &Store, out: &Path, threads: usize, zlib: Option<u32>) -> [u64; 3] {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap();
    pool.install(|| {
        let sink = PbfSink::new(out.parent().unwrap(), PbfHeader::of(&store.sb))?.compression(zlib);
        export(store, &sink)?;
        sink.finish(out)
    })
    .unwrap()
}

fn header(path: &Path) -> osmpbf::HeaderBlock {
    let blob = BlobReader::from_path(path)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    match blob.decode().unwrap() {
        BlobDecode::OsmHeader(h) => *h,
        _ => panic!("the first blob is not the header"),
    }
}

fn round_trip(meta: bool) {
    let dir = scratch(if meta { "meta" } else { "nometa" });
    let store = file(&dir, &elements(1), meta);
    let want = read_file(&store);
    assert_eq!(want.len(), 30_000 + 12_000 + 9_000);

    let mut first: Option<Vec<u8>> = None;
    for threads in [1, 3, 8] {
        let out = dir.join(format!("e{threads}.osm.pbf"));
        let counts = export_with(&store, &out, threads);
        assert_eq!(counts, [30_000, 12_000, 9_000]);
        let bytes = std::fs::read(&out).unwrap();
        match &first {
            None => first = Some(bytes),
            Some(f) => assert!(
                *f == bytes,
                "the export with {threads} threads differs from the one with 1"
            ),
        }
    }
    let out = dir.join("e1.osm.pbf");
    let (got, with_meta) = read_pbf(&out);
    // Sorted by type, then ID, each element once.
    for w in got.windows(2) {
        assert!(
            (w[0].kind, w[0].id) < (w[1].kind, w[1].id),
            "{:?} {} before {:?} {}",
            w[0].kind,
            w[0].id,
            w[1].kind,
            w[1].id
        );
    }
    assert_eq!(with_meta, if meta { got.len() } else { 0 });
    let got: BTreeMap<(u8, i64), Change> = got.into_iter().map(|c| ((c.kind, c.id), c)).collect();
    assert_eq!(got.len(), want.len());
    for (k, w) in &want {
        assert_eq!(got.get(k), Some(w), "{k:?}");
    }

    let h = header(&out);
    let bb = h.bbox().unwrap();
    assert_eq!(
        [bb.left, bb.bottom, bb.right, bb.top],
        [-111.9, 37.0, -109.0, 42.0]
    );
    // A diff applied without its replication state leaves the sequence
    // number unknown: the header leaves it out.
    assert!(store.sb.generation > 1);
    assert_eq!(store.sb.repl_seq, 0);
    assert_eq!(h.osmosis_replication_sequence_number(), None);
    assert_eq!(
        h.osmosis_replication_base_url(),
        Some("https://planet.openstreetmap.org/replication/minute")
    );
    // Apply sets the timestamp to that of the newest element it was given.
    assert!(store.sb.repl_ts > 0);
    assert_eq!(h.osmosis_replication_timestamp(), Some(store.sb.repl_ts));
    assert_eq!(h.writing_program(), Some(crate::store::creator().as_str()));
    assert_eq!(h.required_features(), ["OsmSchema-V0.6", "DenseNodes"]);
    assert_eq!(h.optional_features(), ["Sort.Type_then_ID"]);

    // Uncompressed and fast blocks hold the same elements.
    for zlib in [None, Some(1)] {
        let other = dir.join("other.osm.pbf");
        export_zlib(&store, &other, 2, zlib);
        assert!(read_pbf(&other) == read_pbf(&out), "compression {zlib:?}");
    }
    // Nothing is left beside the output.
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".pbf") || n.contains("partial") || n.contains("pbfsink"))
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["e1.osm.pbf", "e3.osm.pbf", "e8.osm.pbf", "other.osm.pbf"]
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn export_reads_back_with_metadata() {
    round_trip(true);
}

#[test]
fn export_reads_back_without_metadata() {
    round_trip(false);
}

/// A file as built carries the sequence number of its source to the
/// header. Once a change is applied without its replication state, the
/// header leaves it out and keeps the timestamp and the base URL.
#[test]
fn the_header_drops_the_sequence_number_after_an_apply() {
    let dir = scratch("seq");
    let mut store = file(&dir, &[], true);
    store.sb.repl_ts = 1_769_300_000;
    assert_eq!(store.sb.generation, 1);
    let out = dir.join("built.osm.pbf");
    export_with(&store, &out, 2);
    let h = header(&out);
    assert_eq!(h.osmosis_replication_sequence_number(), Some(7_404_200));
    assert_eq!(h.osmosis_replication_timestamp(), Some(1_769_300_000));

    let mut c = elements(1).swap_remove(0);
    c.ts = 1_796_000_000;
    Applier::new(&mut store).unwrap().apply(&[c]).unwrap();
    let out = dir.join("applied.osm.pbf");
    export_with(&store, &out, 2);
    let h = header(&out);
    assert_eq!(h.osmosis_replication_sequence_number(), None);
    assert_eq!(h.osmosis_replication_timestamp(), Some(1_796_000_000));
    assert_eq!(
        h.osmosis_replication_base_url(),
        Some("https://planet.openstreetmap.org/replication/minute")
    );

    // A diff applied with its state records its sequence number and
    // timestamp, and the header carries them again.
    let mut c = elements(1).swap_remove(0);
    c.ts = 1_796_000_100;
    c.version += 1;
    let mut ap = Applier::new(&mut store).unwrap();
    ap.state = Some(crate::replication::State {
        seq: 7_500_000,
        ts: 1_796_000_120,
    });
    ap.apply(&[c]).unwrap();
    drop(ap);
    let out = dir.join("updated.osm.pbf");
    export_with(&store, &out, 2);
    let h = header(&out);
    assert_eq!(h.osmosis_replication_sequence_number(), Some(7_500_000));
    assert_eq!(h.osmosis_replication_timestamp(), Some(1_796_000_120));
    std::fs::remove_dir_all(&dir).ok();
}

/// An export reads the generation it opened, whatever a writer commits
/// meanwhile.
#[test]
fn export_of_a_pinned_generation_ignores_later_commits() {
    let dir = scratch("pinned");
    let mut w = file(&dir, &elements(1), true);
    let reader = Store::open(&dir.join("m.mosaic"), false).unwrap();
    let want = read_file(&reader);
    // Other contents for the same IDs, newer where the version is higher,
    // and deletions.
    let mut later = elements(2);
    for c in later.iter_mut().step_by(7) {
        c.delete = true;
        c.version = u32::MAX;
        c.tags.clear();
        c.refs.clear();
        c.members.clear();
    }
    for part in later.chunks(later.len() / 5 + 1) {
        Applier::new(&mut w).unwrap().apply(part).unwrap();
    }
    assert!(read_file(&w) != want, "the commits changed nothing");
    let out = dir.join("pinned.osm.pbf");
    export_with(&reader, &out, 4);
    reader.finish_read().unwrap();
    let (got, _) = read_pbf(&out);
    let got: BTreeMap<(u8, i64), Change> = got.into_iter().map(|c| ((c.kind, c.id), c)).collect();
    assert!(
        got == want,
        "the export does not hold the generation it opened"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The golden extract, built and exported, is its source again.
#[test]
fn export_of_the_golden_file_is_its_source() {
    let dir = scratch("golden");
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let p = dir.join("fixture.mosaic");
    std::fs::copy(data.join("fixture.mosaic"), &p).unwrap();
    let store = Store::open(&p, false).unwrap();
    let out = dir.join("fixture.osm.pbf");
    export_with(&store, &out, 4);
    let (got, _) = read_pbf(&out);
    let (src, _) = read_pbf(&data.join("fixture.osm.pbf"));
    assert_eq!(got.len(), src.len());
    for (g, s) in got.iter().zip(&src) {
        assert_eq!(g, s);
    }
    std::fs::remove_dir_all(&dir).ok();
}
