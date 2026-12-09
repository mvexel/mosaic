//! Extracts of the golden fixture against a model of `osmium extract`.
//!
//! The model reads the whole source PBF and applies osmium's rules for each
//! strategy, as osmium does, pass by pass. The extract reads only the
//! blocks over the area. Both use the same point test, which `polygon.rs`
//! tests against osmium's own. Areas are boxes and polygons whose vertices
//! and edges run through nodes of the fixture, so that points on the
//! boundary are decided both ways.

use crate::extract::{extract, Smart, Strategy};
use crate::pbfwrite::{PbfHeader, PbfSink};
use crate::polygon::{Area, Polygon};
use crate::store::Store;
use crate::tile::BBox;
use osmpbf::{Element, ElementReader, RelMemberType};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

#[derive(Default)]
struct Osm {
    nodes: Vec<(i64, i32, i32)>,
    ways: Vec<(i64, Vec<i64>)>,
    /// ID, members (0 node, 1 way, 2 relation; ID), tags.
    rels: Vec<(i64, Vec<(u8, i64)>, Vec<(String, String)>)>,
}

type Ids = [BTreeSet<i64>; 3];

fn read(path: &Path) -> Osm {
    let mut o = Osm::default();
    ElementReader::from_path(path)
        .unwrap()
        .for_each(|e| match e {
            Element::Node(n) => o.nodes.push((n.id(), n.decimicro_lon(), n.decimicro_lat())),
            Element::DenseNode(n) => o.nodes.push((n.id(), n.decimicro_lon(), n.decimicro_lat())),
            Element::Way(w) => o.ways.push((w.id(), w.refs().collect())),
            Element::Relation(r) => o.rels.push((
                r.id(),
                r.members()
                    .map(|m| {
                        let t = match m.member_type {
                            RelMemberType::Node => 0,
                            RelMemberType::Way => 1,
                            RelMemberType::Relation => 2,
                        };
                        (t, m.member_id)
                    })
                    .collect(),
                r.tags()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            )),
        })
        .unwrap();
    o
}

fn ids_of(o: &Osm) -> Ids {
    [
        o.nodes.iter().map(|n| n.0).collect(),
        o.ways.iter().map(|w| w.0).collect(),
        o.rels.iter().map(|r| r.0).collect(),
    ]
}

/// osmium's strategies over the whole file.
fn model(o: &Osm, area: &Area, s: &Strategy) -> Ids {
    let node_ids: HashSet<i64> = o
        .nodes
        .iter()
        .filter(|n| area.contains(n.1, n.2))
        .map(|n| n.0)
        .collect();
    let way_ids: HashSet<i64> = o
        .ways
        .iter()
        .filter(|w| w.1.iter().any(|r| node_ids.contains(r)))
        .map(|w| w.0)
        .collect();
    let member_in = |&(t, id): &(u8, i64)| match t {
        0 => node_ids.contains(&id),
        1 => way_ids.contains(&id),
        _ => false,
    };
    let mut nodes: HashSet<i64> = node_ids.clone();
    let mut ways: HashSet<i64> = way_ids.clone();
    let mut rels: HashSet<i64> = HashSet::new();
    match s {
        Strategy::Simple => {
            for (id, mem, _) in &o.rels {
                if mem.iter().find(|m| m.0 < 2).is_some_and(member_in) {
                    rels.insert(*id);
                }
            }
        }
        Strategy::CompleteWays { .. } | Strategy::Smart(_) => {
            let relations = *s != Strategy::CompleteWays { relations: false };
            for (id, mem, tags) in &o.rels {
                let Strategy::Smart(sm) = s else {
                    if relations && mem.iter().any(member_in) {
                        rels.insert(*id);
                    }
                    continue;
                };
                let type_ok = sm.types.is_empty()
                    || tags
                        .iter()
                        .find(|t| t.0 == "type")
                        .is_some_and(|t| sm.types.iter().any(|w| w.as_slice() == t.1.as_bytes()));
                let tags_ok = match &sm.tags {
                    None => !tags.is_empty(),
                    Some(rules) => tags.iter().any(|(k, v)| {
                        rules.iter().any(|(rk, rv)| {
                            rk.as_slice() == k.as_bytes()
                                && rv.as_ref().is_none_or(|rv| rv.as_slice() == v.as_bytes())
                        })
                    }),
                };
                let mut wanted = 0u64;
                let mut fill = false;
                for m in mem {
                    if member_in(m) {
                        if wanted == 0 {
                            rels.insert(*id);
                            if type_ok && tags_ok {
                                fill = true;
                                break;
                            }
                        }
                        wanted += 1;
                    }
                }
                if fill || (wanted * 100 >= mem.len() as u64 * sm.percent && tags_ok) {
                    for &(t, m) in mem {
                        match t {
                            0 => {
                                nodes.insert(m);
                            }
                            1 => {
                                ways.insert(m);
                            }
                            _ => {}
                        }
                    }
                }
            }
            // Parents, recursively.
            let mut parents: HashMap<i64, Vec<i64>> = HashMap::new();
            for (id, mem, _) in &o.rels {
                for &(t, m) in mem {
                    if t == 2 {
                        parents.entry(m).or_default().push(*id);
                    }
                }
            }
            let mut queue: Vec<i64> = rels.iter().copied().collect();
            while let Some(c) = queue.pop() {
                for &p in parents.get(&c).into_iter().flatten() {
                    if rels.insert(p) {
                        queue.push(p);
                    }
                }
            }
            for (id, refs) in &o.ways {
                if ways.contains(id) {
                    nodes.extend(refs.iter().copied());
                }
            }
        }
    }
    let all = ids_of(o);
    [
        all[0]
            .iter()
            .filter(|i| nodes.contains(i))
            .copied()
            .collect(),
        all[1]
            .iter()
            .filter(|i| ways.contains(i))
            .copied()
            .collect(),
        all[2]
            .iter()
            .filter(|i| rels.contains(i))
            .copied()
            .collect(),
    ]
}

/// A polygon through nodes of the fixture: star-shaped around the centre
/// of `b`, its vertices either a node, or the ends of an edge whose
/// midpoint is a node, or of a horizontal or vertical edge through one.
/// With `hole`, a second such ring inside is a hole.
fn polygon_through(o: &Osm, b: BBox, seed: u64, hole: bool) -> String {
    let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut ring = |b: BBox, n: usize| {
        let (cx, cy) = (
            (b.min_lon as f64 + b.max_lon as f64) / 2.0,
            (b.min_lat as f64 + b.max_lat as f64) / 2.0,
        );
        let inside: Vec<(i32, i32)> = o
            .nodes
            .iter()
            .filter(|p| b.contains(p.1, p.2))
            .map(|p| (p.1, p.2))
            .collect();
        let mut pick: Vec<(i32, i32)> = (0..n)
            .map(|_| inside[(next() % inside.len() as u64) as usize])
            .collect();
        pick.sort_by(|p, q| {
            let a = (p.1 as f64 - cy).atan2(p.0 as f64 - cx);
            let c = (q.1 as f64 - cy).atan2(q.0 as f64 - cx);
            a.total_cmp(&c)
        });
        pick.dedup();
        let mut out = Vec::new();
        for (x, y) in pick {
            let d = (next() % 300) as i32 + 1;
            let e = (next() % 300) as i32 + 1;
            match next() % 4 {
                0 => out.push((x, y)),
                1 => {
                    let (dx, dy) = ((next() % 601) as i32 - 300, (next() % 601) as i32 - 300);
                    out.push((x - dx, y - dy));
                    out.push((x + dx, y + dy));
                }
                2 => {
                    out.push((x - d, y));
                    out.push((x + e, y));
                }
                _ => {
                    out.push((x, y - d));
                    out.push((x, y + e));
                }
            }
        }
        if next() % 2 == 0 {
            out.reverse();
        }
        out
    };
    let deg = |v: i32| {
        let s = if v < 0 { "-" } else { "" };
        let a = (v as i64).abs();
        format!("{s}{}.{:07}", a / 10_000_000, a % 10_000_000)
    };
    let mut t = String::from("test\n1\n");
    for (x, y) in ring(b, 60) {
        t += &format!("  {} {}\n", deg(x), deg(y));
    }
    t += "END\n";
    if hole {
        let (w, h) = (b.max_lon - b.min_lon, b.max_lat - b.min_lat);
        let inner = BBox {
            min_lon: b.min_lon + w / 3,
            min_lat: b.min_lat + h / 3,
            max_lon: b.max_lon - w / 3,
            max_lat: b.max_lat - h / 3,
        };
        t += "!2\n";
        for (x, y) in ring(inner, 25) {
            t += &format!("  {} {}\n", deg(x), deg(y));
        }
        t += "END\n";
    }
    t + "END\n"
}

fn run(store: &mut Store, dir: &Path, area: &Area, s: &Strategy) -> Ids {
    let out = dir.join("out.osm.pbf");
    let sink = PbfSink::new(dir, PbfHeader::of(&store.sb)).unwrap();
    extract(store, area, s, &sink).unwrap();
    sink.finish(&out).unwrap();
    ids_of(&read(&out))
}

#[test]
fn extracts_match_osmium_rules() {
    let dir = crate::util::TestDir::new(format!("mosaic-extract-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("fixture.mosaic");
    std::fs::copy(data("fixture.mosaic"), &p).unwrap();
    let mut store = Store::open(&p, false).unwrap();
    let o = read(&data("fixture.osm.pbf"));

    let mut env = BBox::EMPTY;
    for n in &o.nodes {
        env.add(n.1, n.2);
    }
    let (w, h) = (env.max_lon - env.min_lon, env.max_lat - env.min_lat);
    let sub = |a: i32, b: i32, c: i32, d: i32| BBox {
        min_lon: env.min_lon + w / 10 * a,
        min_lat: env.min_lat + h / 10 * b,
        max_lon: env.min_lon + w / 10 * c,
        max_lat: env.min_lat + h / 10 * d,
    };
    // A box whose sides run through nodes.
    let n0 = o.nodes[o.nodes.len() / 3];
    let n1 = o.nodes[o.nodes.len() / 2];
    let through = BBox {
        min_lon: n0.1.min(n1.1),
        min_lat: n0.2.min(n1.2),
        max_lon: n0.1.max(n1.1),
        max_lat: n0.2.max(n1.2),
    };
    let wide = BBox {
        min_lon: env.min_lon - w,
        min_lat: env.min_lat - h,
        max_lon: env.max_lon + w,
        max_lat: env.max_lat + h,
    };
    let mut areas = vec![
        ("west half", Area::Box(sub(0, 0, 5, 10))),
        ("centre", Area::Box(sub(3, 3, 7, 7))),
        ("through nodes", Area::Box(through)),
        ("all", Area::Box(wide)),
    ];
    for seed in 1..=4 {
        let t = polygon_through(&o, sub(1, 1, 9, 9), seed, seed % 2 == 0);
        areas.push(("polygon", Area::Polygon(Polygon::from_poly(&t).unwrap())));
    }
    let square = format!(
        "all\n1\n {} {}\n {} {}\n {} {}\n {} {}\nEND\nEND\n",
        wide.min_lon as f64 / 1e7,
        wide.min_lat as f64 / 1e7,
        wide.max_lon as f64 / 1e7,
        wide.min_lat as f64 / 1e7,
        wide.max_lon as f64 / 1e7,
        wide.max_lat as f64 / 1e7,
        wide.min_lon as f64 / 1e7,
        wide.max_lat as f64 / 1e7,
    );
    areas.push((
        "polygon over all",
        Area::Polygon(Polygon::from_poly(&square).unwrap()),
    ));
    let d = |v: i32| v as f64 / 1e7;
    let c = sub(2, 2, 8, 8);
    let (x0, y0, x1, y1) = (d(c.min_lon), d(c.min_lat), d(c.max_lon), d(c.max_lat));
    let xm = (x0 + x1) / 2.0;
    // GeoJSON rings left open, which osmium does not close. The result
    // changes at the envelope and west of the ends of the ring.
    for ring in [
        format!("[{x0},{y0}],[{x1},{y0}],[{x1},{y1}],[{xm},{y1}]"),
        format!("[{xm},{y0}],[{x1},{y1}],[{x0},{y1}],[{x0},{y0}]"),
    ] {
        let g = format!(r#"{{"type":"Polygon","coordinates":[[{ring}]]}}"#);
        areas.push((
            "open ring",
            Area::Polygon(Polygon::from_geojson(&g).unwrap()),
        ));
    }
    // Holes that reach below the envelope: by more than a band, so that
    // osmium leaves their slanted segments out, and by less.
    for below in [1.25, 0.5] {
        let yb = y0 - (y1 - y0) * below;
        let (xa, xb, ym) = (x0 + (x1 - x0) * 0.3, x0 + (x1 - x0) * 0.7, (y0 + y1) / 2.0);
        let t = format!(
            "h\n1\n {x0} {y0}\n {x1} {y0}\n {x1} {y1}\n {x0} {y1}\nEND\n!2\n {xa} {ym}\n {xm} {yb}\n {xb} {ym}\nEND\nEND\n"
        );
        areas.push(("hole below", Area::Polygon(Polygon::from_poly(&t).unwrap())));
    }

    let smart = |opts: &[&str]| {
        let o: Vec<String> = opts.iter().map(|s| s.to_string()).collect();
        Strategy::parse("smart", &o).unwrap()
    };
    let strategies = [
        Strategy::Simple,
        Strategy::CompleteWays { relations: true },
        Strategy::parse("complete_ways", &["relations=false".to_string()]).unwrap(),
        Strategy::Smart(Smart::default()),
        smart(&["types=any"]),
        smart(&["types=multipolygon,route", "complete-partial-relations=50"]),
        smart(&["types=any", "tags=name,type=route"]),
    ];
    let mut differ = 0;
    let mut sizes = Vec::new();
    for (name, area) in &areas {
        for s in &strategies {
            let want = model(&o, area, s);
            let got = run(&mut store, &dir, area, s);
            sizes.push(want[0].len());
            for k in 0..3 {
                if want[k] != got[k] {
                    differ += 1;
                    let a: Vec<_> = want[k].difference(&got[k]).take(5).collect();
                    let b: Vec<_> = got[k].difference(&want[k]).take(5).collect();
                    eprintln!("{name} {s:?} type {k}: missing {a:?}, extra {b:?}");
                }
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(differ, 0);
    // The areas select something, and not everything.
    assert!(sizes.iter().any(|&n| n > 0 && n < o.nodes.len()));
}

#[test]
fn strategy_options() {
    let o = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let smart = |v: &[&str]| match Strategy::parse("smart", &o(v)).unwrap() {
        Strategy::Smart(s) => s,
        s => panic!("{s:?}"),
    };
    assert_eq!(smart(&[]), Smart::default());
    assert!(smart(&["types"]).types.is_empty());
    let s = smart(&["types=a,,b", "complete-partial-relations=0"]);
    assert_eq!(s.types, vec![b"a".to_vec(), b"b".to_vec()]);
    assert_eq!(s.percent, 100);
    // osmium's str_to_int: the whole value must be a number, or it is 0,
    // and 0 means no partial completion.
    for (v, p) in [
        ("40", 40),
        (" +40", 40),
        ("40x", 100),
        ("50%", 100),
        ("40 ", 100),
        ("true", 100),
        ("-5", 100),
        ("101", 100),
        ("99999999999999999999", 100),
    ] {
        let s = smart(&[&format!("complete-partial-relations={v}")]);
        assert_eq!(s.percent, p, "{v}");
    }
    assert_eq!(smart(&["complete-partial-relations"]).percent, 100);
    // The last value of a key counts, an empty one too.
    assert_eq!(
        smart(&[
            "complete-partial-relations=50",
            "complete-partial-relations="
        ])
        .percent,
        100
    );
    let s = smart(&["tags=k,a=b", "relations=false"]);
    assert_eq!(
        s.tags,
        Some(vec![
            (b"k".to_vec(), None),
            (b"a".to_vec(), Some(b"b".to_vec()))
        ])
    );
    // complete_ways knows relations=false; other options are ignored.
    let cw = |v: &[&str]| Strategy::parse("complete_ways", &o(v)).unwrap();
    assert_eq!(cw(&[]), Strategy::CompleteWays { relations: true });
    assert_eq!(
        cw(&["types=any"]),
        Strategy::CompleteWays { relations: true }
    );
    assert_eq!(
        cw(&["relations=false"]),
        Strategy::CompleteWays { relations: false }
    );
    assert_eq!(
        cw(&["relations=no"]),
        Strategy::CompleteWays { relations: false }
    );
    assert_eq!(
        cw(&["relations"]),
        Strategy::CompleteWays { relations: true }
    );
    assert_eq!(
        Strategy::parse("simple", &o(&["relations=false"])).unwrap(),
        Strategy::Simple
    );
    assert!(Strategy::parse("careful", &[]).is_err());
}
