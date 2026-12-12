//! Randomised test of the applier against a model.
//!
//! A file is grown from nothing by applying random diffs: creates, moves,
//! retags, deletes (including deletes of nodes that ways still use and of
//! ways that relations still use), references to elements that do not exist
//! and their later arrival, stale versions, and several versions of one
//! element in a diff. After every diff the elements read back from the file
//! must equal the model, and the consistency check must pass: inline
//! geometry, ID maps, tables, placement and free space.

use crate::apply::Applier;
use crate::batch::Batch;
use crate::block::{Decoder, M_ALL};
use crate::osc::Change;
use crate::store::Store;
use crate::verify;
use std::collections::BTreeMap;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo) as u64) as i64
    }
}

struct Model {
    el: BTreeMap<(u8, i64), Change>,
    next_id: [i64; 3],
    ghosts: [Vec<i64>; 3],
    ts: u32,
    /// The file keeps metadata. Without it the file cannot tell an old
    /// version from a new one, so the diffs hold no stale versions.
    meta: bool,
}

impl Model {
    fn existing(&self, rng: &mut Rng, kind: u8) -> Option<i64> {
        let n = self.el.range((kind, i64::MIN)..=(kind, i64::MAX)).count();
        if n == 0 {
            return None;
        }
        self.el
            .range((kind, i64::MIN)..=(kind, i64::MAX))
            .nth(rng.below(n as u64) as usize)
            .map(|e| e.0 .1)
    }

    /// The rule the applier and osmium follow.
    fn apply(&mut self, c: &Change) {
        let key = (c.kind, c.id);
        if let Some(old) = self.el.get(&key) {
            if (old.version, old.ts) > (c.version, c.ts) {
                return;
            }
        }
        if c.delete {
            self.el.remove(&key);
        } else {
            self.el.insert(key, c.clone());
        }
    }

    fn fresh_id(&mut self, rng: &mut Rng, kind: u8, pending: &[Change]) -> i64 {
        let k = kind as usize;
        // Sometimes an ID that something already refers to. Not one this
        // diff has already used: within a diff the highest version wins,
        // so a delete followed by a new version 1 is not a valid history.
        if !self.ghosts[k].is_empty() && rng.chance(30) {
            let i = rng.below(self.ghosts[k].len() as u64) as usize;
            let id = self.ghosts[k].swap_remove(i);
            if !self.el.contains_key(&(kind, id))
                && !pending.iter().any(|p| p.kind == kind && p.id == id)
            {
                return id;
            }
        }
        self.next_id[k] += 1 + rng.below(3) as i64;
        self.next_id[k]
    }

    fn ghost(&mut self, rng: &mut Rng, kind: u8) -> i64 {
        let id = 1_000_000 + rng.range(0, 5000) * 4096 / 7;
        self.ghosts[kind as usize].push(id);
        id
    }
}

fn position(rng: &mut Rng) -> (i32, i32) {
    match rng.below(10) {
        // A dense cluster, so that blocks split.
        0..=6 => (
            -1_224_000_000 + rng.range(0, 400_000) as i32,
            377_000_000 + rng.range(0, 400_000) as i32,
        ),
        // A region.
        7 | 8 => (
            -1_230_000_000 + rng.range(0, 40_000_000) as i32,
            370_000_000 + rng.range(0, 40_000_000) as i32,
        ),
        // Anywhere, including the edges of the coordinate space.
        _ => match rng.below(8) {
            0 => (-1_800_000_000, -900_000_000),
            1 => (1_800_000_000, 900_000_000),
            _ => (
                rng.range(-1_800_000_000, 1_800_000_001) as i32,
                rng.range(-900_000_000, 900_000_001) as i32,
            ),
        },
    }
}

fn tags(rng: &mut Rng, kind: u8) -> Vec<(String, String)> {
    let mut t = Vec::new();
    if kind == 2 && rng.chance(60) {
        t.push((
            "type".to_string(),
            if rng.chance(70) {
                "multipolygon"
            } else {
                "boundary"
            }
            .to_string(),
        ));
    }
    let n = if kind == 0 && rng.chance(70) {
        0
    } else {
        rng.below(4)
    };
    for _ in 0..n {
        let k = ["highway", "name", "building", "amenity", "ref", "note"][rng.below(6) as usize];
        if t.iter().any(|(x, _)| x == k) {
            continue;
        }
        t.push((k.to_string(), format!("v{}", rng.below(50))));
    }
    t
}

fn meta(rng: &mut Rng, m: &Model, c: &mut Change, version: u32) {
    c.version = version;
    c.ts = m.ts + rng.below(50) as u32;
    c.cs = 1000 + rng.below(100) as u32;
    c.uid = rng.below(20) as u32;
    c.user = if c.uid == 0 {
        String::new()
    } else {
        format!("user {}", c.uid)
    };
}

fn diff(rng: &mut Rng, m: &mut Model, ops: usize) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    for _ in 0..ops {
        let kind = match rng.below(10) {
            0..=4 => 0u8,
            5..=7 => 1,
            _ => 2,
        };
        let old = if rng.chance(55) {
            m.existing(rng, kind)
        } else {
            None
        };
        let mut c = Change {
            kind,
            ..Default::default()
        };
        match old {
            Some(id) => {
                let prev = m.el[&(kind, id)].clone();
                c = prev.clone();
                let stale = m.meta && rng.chance(4) && prev.version > 1;
                let v = if stale {
                    prev.version - 1
                } else {
                    prev.version + 1 + rng.below(2) as u32
                };
                meta(rng, m, &mut c, v);
                if stale {
                    c.ts = prev.ts.saturating_sub(1);
                }
                match rng.below(10) {
                    0 | 1 => {
                        c.delete = true;
                        c.tags.clear();
                        c.refs.clear();
                        c.members.clear();
                    }
                    2..=4 => c.tags = tags(rng, kind),
                    _ => fill(rng, m, &mut c, &out),
                }
            }
            None => {
                c.id = m.fresh_id(rng, kind, &out);
                meta(rng, m, &mut c, 1);
                c.tags = tags(rng, kind);
                fill(rng, m, &mut c, &out);
            }
        }
        // Sometimes a second, newer or older, version in the same diff.
        if rng.chance(5) && !c.delete {
            let mut d = c.clone();
            d.version += 1;
            d.ts += 1;
            d.tags = tags(rng, kind);
            if rng.chance(50) {
                out.push(d.clone());
                out.push(c.clone());
            } else {
                out.push(c.clone());
                out.push(d.clone());
            }
            m.apply(&c);
            m.apply(&d);
            continue;
        }
        m.apply(&c);
        out.push(c);
    }
    out
}

/// New geometry or members for a change.
fn fill(rng: &mut Rng, m: &mut Model, c: &mut Change, pending: &[Change]) {
    match c.kind {
        0 => {
            let (lon, lat) = position(rng);
            c.lon = lon;
            c.lat = lat;
        }
        1 => {
            c.refs.clear();
            let n = match rng.below(20) {
                0 => 0,
                1 => 1,
                _ => 2 + rng.below(10),
            };
            for _ in 0..n {
                let r = match rng.below(20) {
                    0 => m.ghost(rng, 0),
                    1 | 2 => pending
                        .iter()
                        .rev()
                        .find(|p| p.kind == 0 && !p.delete)
                        .map(|p| p.id)
                        .unwrap_or_else(|| m.ghost(rng, 0)),
                    _ => m.existing(rng, 0).unwrap_or_else(|| m.ghost(rng, 0)),
                };
                c.refs.push(r);
            }
            if c.refs.len() > 2 && rng.chance(40) {
                let first = c.refs[0];
                c.refs.push(first);
            }
        }
        _ => {
            c.members.clear();
            let n = rng.below(7);
            for _ in 0..n {
                let ty = match rng.below(10) {
                    0 | 1 => 0u8,
                    2..=8 => 1,
                    _ => 2,
                };
                let id = if rng.chance(8) {
                    m.ghost(rng, ty)
                } else {
                    m.existing(rng, ty).unwrap_or_else(|| m.ghost(rng, ty))
                };
                let role = ["outer", "inner", "", "stop"][rng.below(4) as usize];
                c.members.push((ty, id, role.to_string()));
            }
        }
    }
}

fn read_all(store: &Store) -> BTreeMap<(u8, i64), Change> {
    let mut out = BTreeMap::new();
    let mut dec = Decoder::new().unwrap();
    let s = |b: &Batch, id: u32| String::from_utf8(b.strings.get(id).to_vec()).unwrap();
    for (addr, ext) in store.dir.iter().unwrap() {
        let mut b = Batch::new();
        dec.decode(&store.block(addr, ext).unwrap(), M_ALL, &mut b)
            .unwrap();
        for r in 0..b.n_id.len() {
            let m = b.n_meta[r];
            let c = Change {
                kind: 0,
                id: b.n_id[r],
                version: m.version,
                ts: m.ts,
                cs: m.cs,
                uid: m.uid,
                user: s(&b, m.user),
                lon: b.n_lon[r],
                lat: b.n_lat[r],
                tags: b.n_tag[r]
                    .range()
                    .map(|i| (s(&b, b.nt_key[i]), s(&b, b.nt_val[i])))
                    .collect(),
                ..Default::default()
            };
            assert!(out.insert((0, c.id), c).is_none(), "node stored twice");
        }
        for r in 0..b.w_id.len() {
            let m = b.w_meta[r];
            let c = Change {
                kind: 1,
                id: b.w_id[r],
                version: m.version,
                ts: m.ts,
                cs: m.cs,
                uid: m.uid,
                user: s(&b, m.user),
                tags: b.w_tag[r]
                    .range()
                    .map(|i| (s(&b, b.wt_key[i]), s(&b, b.wt_val[i])))
                    .collect(),
                refs: b.way_refs(r as u32).to_vec(),
                ..Default::default()
            };
            assert!(out.insert((1, c.id), c).is_none(), "way stored twice");
        }
        for r in 0..b.r_id.len() {
            let m = b.r_meta[r];
            let c = Change {
                kind: 2,
                id: b.r_id[r],
                version: m.version,
                ts: m.ts,
                cs: m.cs,
                uid: m.uid,
                user: s(&b, m.user),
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
            assert!(out.insert((2, c.id), c).is_none(), "relation stored twice");
        }
    }
    out
}

fn run(seed: u64, rounds: usize, ops: usize, weight: u32) {
    run_with(seed, rounds, ops, weight, true)
}

fn run_with(seed: u64, rounds: usize, ops: usize, weight: u32, meta: bool) {
    let dir = crate::util::TestDir::new(format!("mosaic-apply-{}-{seed}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.mosaic");
    let mut rng = Rng(seed * 2 + 1);
    let mut model = Model {
        el: BTreeMap::new(),
        next_id: [100, 100, 100],
        ghosts: Default::default(),
        ts: 1_700_000_000,
        meta,
    };
    let mut store = Store::create(&path, weight).unwrap();
    store.sync = false;
    if !meta {
        store.sb.incompat |= crate::store::INCOMPAT_NO_METADATA;
    }
    store.commit().unwrap();
    let mut blocks_max = 0;
    let mut seen = [0u64; 6];
    // Tiles with several blocks, the most blocks of one tile, blocks opened
    // below such a tile.
    let mut parts = [0u64; 3];
    for round in 0..rounds {
        model.ts += 100;
        let changes = diff(&mut rng, &mut model, ops);
        let mut ap = Applier::new(&mut store).unwrap();
        ap.apply(&changes).unwrap();
        let st = ap.stats.clone();
        drop(ap);
        seen[0] += st.ways_patched;
        seen[1] += st.rels_patched;
        seen[2] += st.splits;
        seen[3] += st.skipped.iter().sum::<u64>();
        seen[4] = seen[4].max(store.refs.len());
        seen[5] = seen[5].max(store.idmaps.iter().map(|m| m.len()).sum::<u64>());
        parts[2] += st.opened_below;
        if round % 3 == 2 {
            drop(store);
            store = Store::open(&path, true).unwrap();
            store.sync = false;
        }
        let have = read_all(&store);
        // The model's node of a deleted way keeps no coordinates and so on;
        // only what OSM defines is compared.
        let want: BTreeMap<(u8, i64), Change> = model
            .el
            .iter()
            .map(|(k, c)| {
                let mut c = c.clone();
                if c.kind != 0 {
                    c.lon = 0;
                    c.lat = 0;
                }
                if !meta {
                    (c.version, c.ts, c.cs, c.uid) = (0, 0, 0, 0);
                    c.user.clear();
                }
                (*k, c)
            })
            .collect();
        if have != want {
            for (k, c) in &want {
                match have.get(k) {
                    None => {
                        let home = crate::tile::Tile::of_point(c.lon, c.lat, 16);
                        let inp: Vec<&Change> =
                            changes.iter().filter(|x| (x.kind, x.id) == *k).collect();
                        let roots: Vec<_> = store.dir.iter().unwrap().iter().map(|d| d.0).collect();
                        panic!("round {round}: {k:?} missing from the file\n model {c:?}\n home {home:?} key {:?} root {:?}\n in diff: {inp:?}\n roots: {roots:?}", home.path_key(), store.dir.root_of(home).unwrap())
                    }
                    Some(h) if h != c => {
                        panic!("round {round}: {k:?} differs\n file  {h:?}\n model {c:?}")
                    }
                    _ => {}
                }
            }
            for k in have.keys() {
                assert!(
                    want.contains_key(k),
                    "round {round}: {k:?} should not be in the file"
                );
            }
        }
        // A small budget, so that the comparisons run over many ranges.
        let rep = verify::verify_with(&store, 1 << 12).unwrap();
        assert_eq!(
            rep.errors, 0,
            "round {round} (seed {seed}): {:#?}",
            rep.messages
        );
        parts[0] = parts[0].max(rep.split_tiles);
        parts[1] = parts[1].max(rep.most_parts);
        blocks_max = blocks_max.max(store.dir.len());
    }
    assert!(
        blocks_max > 1,
        "the test should exercise more than one block"
    );
    // The paths that matter must have run: ways patched after a node moved,
    // relations patched after a member changed, block splits, stale
    // versions refused, and both reference tables in use.
    if weight > 10_000 {
        seen[2] = seen[2].max(1);
    }
    if !meta {
        // Nothing is refused without versions in the file.
        seen[3] = seen[3].max(1);
    }
    assert!(seen.iter().all(|&v| v > 0), "paths not exercised: {seen:?}");
    eprintln!("seed {seed}: patched ways, patched relations, splits, refused, most references, most ID map runs = {seen:?}; tiles with several blocks, most blocks of a tile, blocks opened below one = {parts:?}; {} elements, {blocks_max} blocks", model.el.len());
    if weight < 1000 {
        assert!(
            parts.iter().all(|&v| v > 0) && parts[1] > 2,
            "tiles with several blocks not exercised: {parts:?}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn random_diffs_small_blocks() {
    // Blocks of a few dozen elements: many splits and moves between blocks.
    for seed in [1, 2, 3] {
        run(seed, 40, 120, 600);
    }
}

#[test]
fn random_diffs_large_blocks() {
    run(7, 25, 400, 65536);
}

#[test]
fn random_diffs_tiny_diffs() {
    run(11, 150, 6, 2000);
}

#[test]
fn random_diffs_without_metadata() {
    run_with(5, 40, 120, 600, false);
}

/// Verify reports what is wrong: an ID map entry pointing elsewhere, a
/// reference missing from the tree or one too many, counts that disagree.
#[test]
fn verify_finds_damage() {
    use crate::store::{ref_key, NODE, REL, WAY};
    use crate::tile::Tile;
    let dir = crate::util::TestDir::new(format!("mosaic-damage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.mosaic");
    let mut rng = Rng(99);
    let mut model = Model {
        el: BTreeMap::new(),
        next_id: [100, 100, 100],
        ghosts: Default::default(),
        ts: 1_700_000_000,
        meta: true,
    };
    let mut store = Store::create(&path, 600).unwrap();
    store.sync = false;
    store.commit().unwrap();
    for _ in 0..6 {
        model.ts += 100;
        let changes = diff(&mut rng, &mut model, 150);
        Applier::new(&mut store).unwrap().apply(&changes).unwrap();
    }
    let check = |store: &Store, want: &str| {
        let rep = verify::verify_with(store, 1 << 12).unwrap();
        if want.is_empty() {
            assert_eq!(rep.errors, 0, "{:#?}", rep.messages);
        } else {
            assert!(
                rep.messages.iter().any(|m| m.contains(want)),
                "expected {want:?}, got {:#?}",
                rep.messages
            );
        }
    };
    check(&store, "");

    let node = model
        .el
        .range((0, i64::MIN)..=(0, i64::MAX))
        .map(|e| e.0 .1)
        .nth(3)
        .unwrap();
    let was = store.idmap_get(NODE, node).unwrap();
    store.idmap_set(NODE, node, Tile::new(14, 5, 5)).unwrap();
    store.commit().unwrap();
    check(&store, &format!("ID map: node {node} is in"));
    store.idmap_set(NODE, node, was).unwrap();
    store.commit().unwrap();
    check(&store, "");

    let stale = ref_key(WAY, 1 << 40, REL, 7).unwrap();
    store.refs.insert(stale, ()).unwrap();
    store.commit().unwrap();
    check(&store, "1 stale");
    store.refs.remove(stale).unwrap();
    let real = store.refs.range(0, u128::MAX).unwrap()[0].0;
    store.refs.remove(real).unwrap();
    store.commit().unwrap();
    check(&store, "1 missing");
    store.refs.insert(real, ()).unwrap();
    store.commit().unwrap();
    check(&store, "");

    store.sb.counts[NODE] += 1;
    store.commit().unwrap();
    check(&store, "superblock counts");
    std::fs::remove_dir_all(&dir).ok();
}
