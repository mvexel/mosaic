//! Consistency check of a whole file.
//!
//! Everything the format stores more than once is compared with its source:
//! the coordinates in ways with the node records, the member geometry in
//! relations with the ways and nodes, the ring recipes with a fresh
//! assembly, the ID maps and the reference tree with the blocks, the
//! placement of every element with the directory, the relation boxes with
//! the member coordinates, and the free list with the extents in use.

use crate::batch::{Batch, MEMBER_NODE, MEMBER_REL, MEMBER_WAY};
use crate::block::{Decoder, M_ALL};
use crate::rings;
use crate::store::{ref_key, ref_parts, Extent, Store, NODE, REL, UNIT, WAY};
use crate::tile::{Tile, NO_COORD};
use anyhow::Result;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

#[derive(Default, Debug)]
pub struct VerifyReport {
    pub counts: [u64; 3],
    pub way_vertices: u64,
    pub way_vertices_missing: u64,
    pub member_vertices: u64,
    pub members_without_geometry: u64,
    pub ring_relations: u64,
    /// Tiles with more than one block, and the most blocks one tile has.
    pub split_tiles: u64,
    pub most_parts: u64,
    /// Weight of the heaviest block, and whether it is a single element.
    pub heaviest: u64,
    pub heaviest_elements: u64,
    /// Entries of the reference tree.
    pub refs: u64,
    pub live_extents: u64,
    pub live_bytes: u64,
    pub free_bytes: u64,
    pub slack_bytes: u64,
    pub errors: u64,
    pub messages: Vec<String>,
}

struct Errors {
    count: u64,
    first: Vec<String>,
}

impl Errors {
    fn add(&mut self, msg: impl FnOnce() -> String) {
        self.count += 1;
        if self.first.len() < 40 {
            self.first.push(msg());
        }
    }
}

#[derive(Default)]
struct PassA {
    nodes: Vec<(i64, i32, i32, u32)>,
    ways: Vec<(i64, u32)>,
    rels: Vec<(i64, u32)>,
    member_ways: Vec<i64>,
    weight: u64,
    elements: u64,
}

fn lookup(nodes: &[(i64, i32, i32, u32)], id: i64) -> Option<(i32, i32)> {
    nodes
        .binary_search_by_key(&id, |n| n.0)
        .ok()
        .map(|i| (nodes[i].1, nodes[i].2))
}

pub fn verify(store: &Store) -> Result<VerifyReport> {
    let mut rep = VerifyReport::default();
    let errs = Mutex::new(Errors {
        count: 0,
        first: Vec::new(),
    });
    let err = |msg: &dyn Fn() -> String| {
        if let Ok(mut e) = errs.lock() {
            e.add(msg);
        }
    };
    let blocks: Vec<(Tile, Extent)> = store.dir.iter()?;
    let roots = crate::store::Roots::of(blocks.iter().map(|b| &b.0));

    // Pass A: every element with its block; placement; order within blocks.
    let parts: Vec<Result<PassA>> = blocks
        .par_iter()
        .enumerate()
        .map_init(
            || (Decoder::new(), Batch::new(), Vec::new()),
            |(dec, b, boxes), (bi, (root, ext))| {
                let dec = dec.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
                b.clear();
                let bytes = store.block(*root, *ext)?;
                let d = dec.decode(&bytes, M_ALL, b)?;
                let mut out = PassA::default();
                let bi = bi as u32;
                if d.nodes + d.ways + d.rels == 0 {
                    err(&|| format!("block {root:?} is empty"));
                }
                out.elements = (d.nodes + d.ways + d.rels) as u64;
                // An element is in a block of the deepest root at or above
                // its home, and a tile with several blocks holds only what
                // is homed at the tile itself.
                let tile = root.tile();
                let several = roots.part_count(tile) > 1;
                let misplaced =
                    |home: Tile| roots.root_of(home) != tile || (several && home != tile);
                for r in 0..b.n_id.len() {
                    out.nodes.push((b.n_id[r], b.n_lon[r], b.n_lat[r], bi));
                    out.weight += b.node_weight(r as u32) as u64;
                    let home = b.node_home(r as u32);
                    if misplaced(home) {
                        err(&|| {
                            format!(
                                "node {} is in block {root:?}, its home is {home:?}",
                                b.n_id[r]
                            )
                        });
                    }
                }
                for r in 0..b.w_id.len() {
                    out.ways.push((b.w_id[r], bi));
                    out.weight += b.way_weight(r as u32) as u64;
                    let home = b.way_home(r as u32);
                    if misplaced(home) {
                        err(&|| {
                            format!(
                                "way {} is in block {root:?}, its home is {home:?}",
                                b.w_id[r]
                            )
                        });
                    }
                    if r > 0 && b.w_id[r - 1] >= b.w_id[r] {
                        err(&|| format!("ways out of order in block {root:?}"));
                    }
                }
                dec.rel_boxes(&bytes, boxes)?;
                if boxes.len() != b.r_id.len() {
                    err(&|| {
                        format!(
                            "block {root:?}: {} relation boxes for {} relations",
                            boxes.len(),
                            b.r_id.len()
                        )
                    });
                }
                for r in 0..b.r_id.len() {
                    out.rels.push((b.r_id[r], bi));
                    out.weight += b.rel_weight(r as u32) as u64;
                    if boxes.get(r) != Some(&b.rel_bbox(r as u32)) {
                        err(&|| {
                            format!(
                                "relation {}: stored box differs from its coordinates",
                                b.r_id[r]
                            )
                        });
                    }
                    let home = b.rel_home(r as u32);
                    if misplaced(home) {
                        err(&|| {
                            format!(
                                "relation {} is in block {root:?}, its home is {home:?}",
                                b.r_id[r]
                            )
                        });
                    }
                    if r > 0 && b.r_id[r - 1] >= b.r_id[r] {
                        err(&|| format!("relations out of order in block {root:?}"));
                    }
                    for m in b.r_mem[r].range() {
                        if b.m_type[m] == MEMBER_WAY {
                            out.member_ways.push(b.m_ref[m]);
                        }
                    }
                }
                Ok(out)
            },
        )
        .collect();
    let mut nodes: Vec<(i64, i32, i32, u32)> = Vec::new();
    let mut ways: Vec<(i64, u32)> = Vec::new();
    let mut rels: Vec<(i64, u32)> = Vec::new();
    let mut member_ways: HashSet<i64> = HashSet::new();
    for p in parts {
        let p = p?;
        nodes.extend(p.nodes);
        ways.extend(p.ways);
        rels.extend(p.rels);
        member_ways.extend(p.member_ways);
        if p.weight > rep.heaviest {
            rep.heaviest = p.weight;
            rep.heaviest_elements = p.elements;
        }
        // A block is over twice the bound only if it is a single element.
        if p.weight > 2 * store.sb.target_weight as u64 && p.elements > 1 {
            err(&|| {
                format!(
                    "a block of {} elements weighs {}, over twice the bound",
                    p.elements, p.weight
                )
            });
        }
    }
    {
        let mut tiles: HashMap<Tile, u64> = HashMap::new();
        for (addr, _) in &blocks {
            *tiles.entry(addr.tile()).or_insert(0) += 1;
        }
        rep.split_tiles = tiles.values().filter(|&&n| n > 1).count() as u64;
        rep.most_parts = tiles.values().copied().max().unwrap_or(0);
    }
    nodes.par_sort_unstable_by_key(|n| n.0);
    ways.par_sort_unstable();
    rels.par_sort_unstable();
    rep.counts = [nodes.len() as u64, ways.len() as u64, rels.len() as u64];
    for ty in 0..3 {
        if rep.counts[ty] != store.sb.counts[ty] {
            err(&|| {
                format!(
                    "superblock counts {:?}, blocks hold {:?}",
                    store.sb.counts, rep.counts
                )
            });
            break;
        }
    }

    // ID maps: every element's ID leads to its block, and no ID is stored
    // twice.
    let ids: [Vec<(i64, u32)>; 3] = [nodes.iter().map(|n| (n.0, n.3)).collect(), ways, rels];
    for (ty, list) in ids.iter().enumerate() {
        let name = ["node", "way", "relation"][ty];
        let tree = &store.idmaps[ty];
        if list.windows(2).any(|w| w[0].0 == w[1].0) {
            err(&|| format!("a {name} is stored twice"));
        }
        list.par_chunks(1 << 16)
            .try_for_each(|chunk| -> Result<()> {
                // The run holding the first ID, then every run that starts
                // inside the chunk.
                let (first, last) = (chunk[0].0 as u128, chunk[chunk.len() - 1].0 as u128);
                let mut runs: Vec<(u128, Tile)> = tree.floor(first)?.into_iter().collect();
                runs.extend(tree.range(first + 1, last + 1)?);
                let mut r = 0;
                for &(id, bi) in chunk {
                    while r + 1 < runs.len() && runs[r + 1].0 <= id as u128 {
                        r += 1;
                    }
                    let want = blocks[bi as usize].0;
                    let got = match runs.get(r) {
                        Some(&(k, t)) if k <= id as u128 => t,
                        _ => Tile::ABSENT,
                    };
                    if got != want {
                        err(&|| {
                            format!("ID map: {name} {id} is in {want:?}, the map says {got:?}")
                        });
                    }
                }
                Ok(())
            })?;
    }
    let [_, ways, _] = ids;
    let way_exists = |id: i64| ways.binary_search_by_key(&id, |w| w.0).is_ok();

    // Pass B: way coordinates against node records; relation member
    // geometry against nodes and ways; rings; the reference tables.
    #[derive(Default)]
    struct PassB {
        geoms: Vec<(i64, Vec<i32>, Vec<i32>)>,
        refs: Vec<u128>,
        vertices: u64,
        missing: u64,
    }
    let parts: Vec<Result<PassB>> = blocks
        .par_iter()
        .map_init(
            || (Decoder::new(), Batch::new()),
            |(dec, b), (addr, ext)| {
                let dec = dec.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
                b.clear();
                dec.decode(&store.block(*addr, *ext)?, M_ALL, b)?;
                let mut out = PassB::default();
                for r in 0..b.w_id.len() as u32 {
                    let id = b.w_id[r as usize];
                    let (refs, lons, lats) = (b.way_refs(r), b.way_lons(r), b.way_lats(r));
                    for i in 0..refs.len() {
                        out.vertices += 1;
                        let have = (lons[i] != NO_COORD).then_some((lons[i], lats[i]));
                        let want = lookup(&nodes, refs[i]);
                        if have != want {
                            err(&|| {
                                format!(
                                    "way {id}: node {} is at {want:?}, the way holds {have:?}",
                                    refs[i]
                                )
                            });
                        }
                        if have.is_none() {
                            out.missing += 1;
                            out.refs.push(ref_key(NODE, refs[i], WAY, id)?);
                        }
                    }
                    if member_ways.contains(&id) {
                        out.geoms.push((id, lons.to_vec(), lats.to_vec()));
                    }
                }
                Ok(out)
            },
        )
        .collect();
    let mut geoms: HashMap<i64, (Vec<i32>, Vec<i32>)> = HashMap::new();
    let mut refs: Vec<u128> = Vec::new();
    for p in parts {
        let p = p?;
        rep.way_vertices += p.vertices;
        rep.way_vertices_missing += p.missing;
        refs.extend(p.refs);
        for (id, lons, lats) in p.geoms {
            geoms.insert(id, (lons, lats));
        }
    }

    #[derive(Default)]
    struct PassC {
        refs: Vec<u128>,
        vertices: u64,
        bare: u64,
        rings: u64,
    }
    let parts: Vec<Result<PassC>> = blocks
        .par_iter()
        .map_init(
            || (Decoder::new(), Batch::new()),
            |(dec, b), (addr, ext)| {
                let dec = dec.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
                b.clear();
                dec.decode(&store.block(*addr, *ext)?, M_ALL, b)?;
                let mut out = PassC::default();
                for r in 0..b.r_id.len() as u32 {
                    let id = b.r_id[r as usize];
                    for m in b.r_mem[r as usize].range() {
                        let g = b.m_geom[m].range();
                        let (lons, lats) = (&b.g_lon[g.clone()], &b.g_lat[g]);
                        out.vertices += lons.len() as u64;
                        let mid = b.m_ref[m];
                        let ok = match b.m_type[m] {
                            MEMBER_NODE => match lookup(&nodes, mid) {
                                Some((x, y)) => lons == [x] && lats == [y],
                                None => lons.is_empty(),
                            },
                            MEMBER_WAY => match geoms.get(&mid) {
                                Some((wl, wa)) => lons == wl.as_slice() && lats == wa.as_slice(),
                                None => {
                                    if way_exists(mid) {
                                        err(&|| format!("way {mid} is a member but was not collected"));
                                    }
                                    lons.is_empty()
                                }
                            },
                            _ => lons.is_empty(),
                        };
                        if !ok {
                            err(&|| {
                                format!(
                                    "relation {id}: geometry of member {} {mid} differs from the member ({} vertices held)",
                                    ["node", "way", "relation"][b.m_type[m] as usize],
                                    lons.len()
                                )
                            });
                        }
                        if b.m_type[m] != MEMBER_REL && !b.member_has_geom(m) {
                            out.bare += 1;
                        }
                        out.refs.push(ref_key(b.m_type[m] as usize, mid, REL, id)?);
                    }
                    let want = if rings::is_area_relation(b, r) {
                        out.rings += 1;
                        rings::assemble(b, r)
                    } else {
                        Vec::new()
                    };
                    if b.rel_rings(r) != want.as_slice() {
                        err(&|| format!("relation {id}: stored rings differ from a fresh assembly"));
                    }
                }
                Ok(out)
            },
        )
        .collect();
    for p in parts {
        let p = p?;
        rep.member_vertices += p.vertices;
        rep.members_without_geometry += p.bare;
        rep.ring_relations += p.rings;
        refs.extend(p.refs);
    }
    refs.par_sort_unstable();
    refs.dedup();
    rep.refs = refs.len() as u64;
    let stored: Vec<u128> = store.refs.range(0, u128::MAX)?.into_iter().map(|e| e.0).collect();
    if refs != stored {
        let (mut missing, mut stale, mut ex) = (0u64, 0u64, Vec::new());
        let (mut i, mut j) = (0, 0);
        while i < refs.len() || j < stored.len() {
            if j == stored.len() || (i < refs.len() && refs[i] < stored[j]) {
                missing += 1;
                if ex.len() < 5 {
                    ex.push(("missing", ref_parts(refs[i])));
                }
                i += 1;
            } else if i == refs.len() || stored[j] < refs[i] {
                stale += 1;
                if ex.len() < 5 {
                    ex.push(("stale", ref_parts(stored[j])));
                }
                j += 1;
            } else {
                i += 1;
                j += 1;
            }
        }
        err(&|| format!("reference tree: {missing} missing, {stale} stale; e.g. {ex:?}"));
    }

    // Space: extents in use and free extents tile the file without overlap.
    // What neither covers is slack inside the last unit of each extent,
    // which the allocation unit accounts for, so the comparison is
    // made in units.
    let live = store.live_extents()?;
    let mut spans: Vec<(u64, u64, &'static str)> = live
        .iter()
        .map(|&(e, what)| (e.off / UNIT, e.units(), what))
        .collect();
    rep.live_extents = spans.len() as u64;
    rep.live_bytes = live.iter().map(|e| e.0.len as u64).sum();
    let free = store.alloc.free_list();
    rep.free_bytes = free.iter().map(|f| f.1).sum::<u64>() * UNIT;
    spans.extend(free.iter().map(|&(o, l)| (o, l, "free")));
    spans.sort_unstable();
    let mut at = crate::store::DATA_START / UNIT;
    let mut leaked = 0u64;
    for &(off, len, what) in &spans {
        if off < at {
            err(&|| format!("{what} extent at unit {off} overlaps the extent before it"));
        } else {
            leaked += off - at;
        }
        at = at.max(off + len);
    }
    let end = store.sb.file_end / UNIT;
    if at > end {
        err(&|| format!("an extent ends at unit {at}, past the end of the file at {end}"));
    } else {
        leaked += end - at;
    }
    if leaked > 0 {
        err(&|| {
            format!(
                "{leaked} units ({} bytes) are neither in use nor free",
                leaked * UNIT
            )
        });
    }
    rep.slack_bytes = ((end - crate::store::DATA_START / UNIT) * UNIT)
        .saturating_sub(rep.live_bytes)
        .saturating_sub(rep.free_bytes);

    let e = errs
        .into_inner()
        .map_err(|_| anyhow::anyhow!("error list poisoned"))?;
    rep.errors = e.count;
    rep.messages = e.first;
    Ok(rep)
}
