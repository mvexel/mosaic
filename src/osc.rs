//! osmChange (.osc, .osc.gz) reading and writing.

use anyhow::{bail, Context, Result};
use flate2::read::MultiGzDecoder;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::rc::Rc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// 0 node, 1 way, 2 relation.
    pub kind: u8,
    pub id: i64,
    pub delete: bool,
    pub version: u32,
    pub ts: u32,
    pub cs: u32,
    pub uid: u32,
    pub user: String,
    pub lon: i32,
    pub lat: i32,
    pub tags: Vec<(String, String)>,
    pub refs: Vec<i64>,
    pub members: Vec<(u8, i64, String)>,
}

/// Decimal degrees to 1e-7 degree integers, exactly.
pub fn parse_coord(s: &str) -> Result<i32> {
    let b = s.as_bytes();
    let (neg, digits) = match b.first() {
        Some(b'-') => (true, &b[1..]),
        Some(b'+') => (false, &b[1..]),
        _ => (false, b),
    };
    let mut v: i64 = 0;
    let mut frac = 0u32;
    let mut seen_dot = false;
    let mut round_up = false;
    let mut any = false;
    for &c in digits {
        match c {
            b'0'..=b'9' => {
                any = true;
                if seen_dot {
                    if frac < 7 {
                        v = v * 10 + (c - b'0') as i64;
                        frac += 1;
                    } else if frac == 7 {
                        round_up = c >= b'5';
                        frac += 1;
                    }
                } else {
                    v = v * 10 + (c - b'0') as i64;
                    if v > 1000 {
                        bail!("coordinate out of range: {s}");
                    }
                }
            }
            b'.' if !seen_dot => seen_dot = true,
            _ => bail!("bad coordinate: {s}"),
        }
    }
    if !any {
        bail!("bad coordinate: {s}");
    }
    for _ in frac.min(7)..7 {
        v *= 10;
    }
    if round_up {
        v += 1;
    }
    Ok(if neg { -v } else { v } as i32)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// `2026-11-30T12:34:56Z` to seconds since the epoch.
pub fn parse_timestamp(s: &str) -> Result<u32> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        bail!("bad timestamp: {s}");
    }
    let num = |r: std::ops::Range<usize>| -> Result<i64> {
        s.get(r)
            .and_then(|x| x.parse::<i64>().ok())
            .with_context(|| format!("bad timestamp: {s}"))
    };
    let days = days_from_civil(num(0..4)?, num(5..7)?, num(8..10)?);
    let t = days * 86400 + num(11..13)? * 3600 + num(14..16)? * 60 + num(17..19)?;
    u32::try_from(t).with_context(|| format!("timestamp out of range: {s}"))
}

pub fn format_timestamp(t: u32) -> String {
    let days = t as i64 / 86400;
    let secs = t as i64 % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn attrs(e: &BytesStart, mut f: impl FnMut(&[u8], &str) -> Result<()>) -> Result<()> {
    for a in e.attributes() {
        let a = a.context("xml attribute")?;
        let v = a.unescape_value().context("xml attribute value")?;
        f(a.key.as_ref(), &v)?;
    }
    Ok(())
}

fn element(kind: u8, delete: bool, e: &BytesStart) -> Result<Change> {
    let mut c = Change {
        kind,
        delete,
        ..Default::default()
    };
    let (mut lon, mut lat) = (None, None);
    attrs(e, |k, v| {
        match k {
            b"id" => c.id = v.parse().context("id")?,
            b"version" => c.version = v.parse().context("version")?,
            b"timestamp" => c.ts = parse_timestamp(v)?,
            b"changeset" => c.cs = v.parse().context("changeset")?,
            b"uid" => c.uid = v.parse::<i64>().context("uid")? as u32,
            b"user" => c.user = v.to_string(),
            b"lon" => lon = Some(parse_coord(v)?),
            b"lat" => lat = Some(parse_coord(v)?),
            _ => {}
        }
        Ok(())
    })?;
    crate::store::check_id(c.id)?;
    if kind == 0 {
        match (lon, lat) {
            (Some(x), Some(y)) => {
                if !(-1_800_000_000..=1_800_000_000).contains(&x) || !(-900_000_000..=900_000_000).contains(&y) {
                    bail!("node {}: coordinate out of range", c.id);
                }
                c.lon = x;
                c.lat = y;
            }
            _ if delete => {}
            _ => bail!("node {} without coordinates", c.id),
        }
    }
    Ok(c)
}

/// Most bytes a compressed change file may inflate to per stored byte,
/// beyond `GZ_SLACK`. Diffs of OpenStreetMap inflate about 11 times, 16
/// at most; a gzip bomb inflates a thousand times, and every element it
/// holds would be kept in memory.
pub const GZ_RATIO: u64 = 100;
pub const GZ_SLACK: u64 = 64 << 20;
/// Longest single XML event (a start tag with its attributes, a text
/// run): the parser holds one event in memory at a time.
pub const MAX_EVENT: u64 = 16 << 20;

/// A reader that refuses to give more than `total` bytes, or more than
/// `event` bytes since the counter in `since` was last reset.
struct Guard<R> {
    inner: R,
    left: u64,
    event: u64,
    since: Rc<Cell<u64>>,
}

impl<R: BufRead> std::io::Read for Guard<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let b = self.fill_buf()?;
        let n = b.len().min(out.len());
        out[..n].copy_from_slice(&b[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Guard<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.since.get() > self.event {
            return Err(std::io::Error::other(format!(
                "an XML element or text longer than {} bytes",
                self.event
            )));
        }
        let b = self.inner.fill_buf()?;
        if !b.is_empty() && self.left == 0 {
            return Err(std::io::Error::other(
                "the file inflates to far more than a change file does",
            ));
        }
        // Give no more than the event may still take, plus one byte, so
        // that a long event is found however large the inner buffer is.
        let room = (self.event - self.since.get()).saturating_add(1);
        let n = (b.len() as u64).min(self.left).min(room) as usize;
        Ok(&b[..n])
    }

    fn consume(&mut self, n: usize) {
        self.left -= n as u64;
        self.since.set(self.since.get() + n as u64);
        self.inner.consume(n);
    }
}

/// Parse an osmChange file, gzip-compressed if the name ends in `.gz`.
/// Changes are returned in file order.
pub fn read(path: &Path) -> Result<Vec<Change>> {
    let f = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let len = f.metadata().with_context(|| format!("stat {}", path.display()))?.len();
    let r = if path.extension().is_some_and(|e| e == "gz") {
        let total = len.saturating_mul(GZ_RATIO).saturating_add(GZ_SLACK);
        read_from(BufReader::with_capacity(1 << 16, MultiGzDecoder::new(f)), total, MAX_EVENT)
    } else {
        read_from(BufReader::with_capacity(1 << 16, f), u64::MAX, MAX_EVENT)
    };
    r.with_context(|| format!("parse {}", path.display()))
}

/// Parse osmChange XML of at most `total` bytes, none of its events longer
/// than `event` bytes.
pub fn read_from(inner: impl BufRead, total: u64, event: u64) -> Result<Vec<Change>> {
    let since = Rc::new(Cell::new(0));
    let mut rd = Reader::from_reader(Guard {
        inner,
        left: total,
        event,
        since: since.clone(),
    });
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut delete = false;
    let mut cur: Option<Change> = None;
    loop {
        since.set(0);
        let ev = rd.read_event_into(&mut buf)?;
        let (e, empty) = match &ev {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(e) => {
                if matches!(e.name().as_ref(), b"node" | b"way" | b"relation") {
                    if let Some(c) = cur.take() {
                        out.push(c);
                    }
                }
                buf.clear();
                continue;
            }
            Event::Eof => break,
            _ => {
                buf.clear();
                continue;
            }
        };
        match e.name().as_ref() {
            b"create" | b"modify" => delete = false,
            b"delete" => delete = true,
            n @ (b"node" | b"way" | b"relation") => {
                let kind = match n {
                    b"node" => 0,
                    b"way" => 1,
                    _ => 2,
                };
                let c = element(kind, delete, e)?;
                if empty {
                    out.push(c);
                } else {
                    cur = Some(c);
                }
            }
            b"tag" => {
                if let Some(c) = cur.as_mut() {
                    let (mut k, mut v) = (String::new(), String::new());
                    attrs(e, |key, val| {
                        match key {
                            b"k" => k = val.to_string(),
                            b"v" => v = val.to_string(),
                            _ => {}
                        }
                        Ok(())
                    })?;
                    c.tags.push((k, v));
                }
            }
            b"nd" => {
                if let Some(c) = cur.as_mut() {
                    attrs(e, |key, val| {
                        if key == b"ref" {
                            let id = val.parse().context("nd ref")?;
                            crate::store::check_id(id)?;
                            c.refs.push(id);
                        }
                        Ok(())
                    })?;
                }
            }
            b"member" => {
                if let Some(c) = cur.as_mut() {
                    let (mut ty, mut id, mut role) = (0u8, 0i64, String::new());
                    attrs(e, |key, val| {
                        match key {
                            b"type" => {
                                ty = match val {
                                    "node" => 0,
                                    "way" => 1,
                                    "relation" => 2,
                                    _ => bail!("member type {val}"),
                                }
                            }
                            b"ref" => id = val.parse().context("member ref")?,
                            b"role" => role = val.to_string(),
                            _ => {}
                        }
                        Ok(())
                    })?;
                    crate::store::check_id(id)?;
                    c.members.push((ty, id, role));
                }
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// The newest version of every element in a change file (version, then
/// timestamp, then position in the file), ordered by type and ID.
pub fn latest(changes: &[Change]) -> Vec<&Change> {
    let mut best: HashMap<(u8, i64), usize> = HashMap::with_capacity(changes.len());
    for (i, c) in changes.iter().enumerate() {
        match best.entry((c.kind, c.id)) {
            Entry::Occupied(mut e) => {
                let o = &changes[*e.get()];
                if (c.version, c.ts) >= (o.version, o.ts) {
                    e.insert(i);
                }
            }
            Entry::Vacant(e) => {
                e.insert(i);
            }
        }
    }
    let mut v: Vec<&Change> = best.into_values().map(|i| &changes[i]).collect();
    v.sort_unstable_by_key(|c| (c.kind, c.id));
    v
}

/// Write changes to a gzip-compressed osmChange file.
pub fn write_gz(path: &Path, changes: &[Change]) -> Result<()> {
    let f = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::new(1));
    write(&mut gz, changes)?;
    gz.finish().context("finish gzip")?.flush().context("flush")
}

fn esc(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c => out.push(c),
        }
    }
}

fn coord(v: i32) -> String {
    let neg = v < 0;
    let a = (v as i64).abs();
    format!(
        "{}{}.{:07}",
        if neg { "-" } else { "" },
        a / 10_000_000,
        a % 10_000_000
    )
}

/// Write changes as an osmChange document, in order.
pub fn write(out: &mut impl Write, changes: &[Change]) -> Result<()> {
    let mut s = String::with_capacity(changes.len() * 200 + 128);
    s.push_str("<?xml version='1.0' encoding='UTF-8'?>\n<osmChange version=\"0.6\" generator=\"mosaic-prototype\">\n");
    for c in changes {
        let action = if c.delete { "delete" } else { "modify" };
        let name = ["node", "way", "relation"][c.kind as usize];
        s.push_str(&format!(
            "<{action}><{name} id=\"{}\" version=\"{}\" timestamp=\"{}\" uid=\"{}\" user=\"",
            c.id,
            c.version,
            format_timestamp(c.ts),
            c.uid
        ));
        esc(&c.user, &mut s);
        s.push_str(&format!("\" changeset=\"{}\"", c.cs));
        if c.kind == 0 {
            s.push_str(&format!(
                " lat=\"{}\" lon=\"{}\"",
                coord(c.lat),
                coord(c.lon)
            ));
        }
        s.push('>');
        for (k, v) in &c.tags {
            s.push_str("<tag k=\"");
            esc(k, &mut s);
            s.push_str("\" v=\"");
            esc(v, &mut s);
            s.push_str("\"/>");
        }
        for r in &c.refs {
            s.push_str(&format!("<nd ref=\"{r}\"/>"));
        }
        for (ty, id, role) in &c.members {
            s.push_str(&format!(
                "<member type=\"{}\" ref=\"{id}\" role=\"",
                ["node", "way", "relation"][*ty as usize]
            ));
            esc(role, &mut s);
            s.push_str("\"/>");
        }
        s.push_str(&format!("</{name}></{action}>\n"));
    }
    s.push_str("</osmChange>\n");
    out.write_all(s.as_bytes()).context("write osc")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coords_exact() {
        assert_eq!(parse_coord("-122.3015709").unwrap(), -1_223_015_709);
        assert_eq!(parse_coord("37.558997").unwrap(), 375_589_970);
        assert_eq!(parse_coord("0").unwrap(), 0);
        assert_eq!(parse_coord("-0.0000001").unwrap(), -1);
        assert_eq!(parse_coord("180").unwrap(), 1_800_000_000);
        assert_eq!(parse_coord("1.23456785").unwrap(), 12_345_679);
        assert!(parse_coord("abc").is_err());
        for v in [
            -1_223_015_709,
            375_589_970,
            0,
            -1,
            1,
            1_800_000_000,
            -900_000_000,
        ] {
            assert_eq!(parse_coord(&coord(v)).unwrap(), v);
        }
    }

    #[test]
    fn timestamps() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(
            parse_timestamp("2024-12-13T07:56:21Z").unwrap(),
            1_734_076_581
        );
        for t in [
            0u32,
            1_734_076_581,
            951_782_400,
            1_709_251_199,
            4_000_000_000,
        ] {
            assert_eq!(parse_timestamp(&format_timestamp(t)).unwrap(), t);
        }
    }

    #[test]
    fn roundtrip() {
        let changes = vec![
            Change {
                kind: 0,
                id: 5,
                version: 2,
                ts: 1_734_076_581,
                cs: 9,
                uid: 7,
                user: "a<b>&\"c\"\n".into(),
                lon: -1_223_015_709,
                lat: 375_589_970,
                tags: vec![("name".into(), "Caf\u{e9} & Bar".into())],
                ..Default::default()
            },
            Change {
                kind: 1,
                id: 6,
                version: 1,
                refs: vec![5, 8, 5],
                ..Default::default()
            },
            Change {
                kind: 2,
                id: 7,
                delete: true,
                members: vec![(1, 6, "outer".into()), (0, 5, "".into())],
                ..Default::default()
            },
        ];
        let dir = std::env::temp_dir().join(format!("mosaic-osc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.osc");
        let mut f = File::create(&p).unwrap();
        write(&mut f, &changes).unwrap();
        drop(f);
        let back = read(&p).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].user, changes[0].user);
        assert_eq!(back[0].tags, changes[0].tags);
        assert_eq!((back[0].lon, back[0].lat), (changes[0].lon, changes[0].lat));
        assert_eq!(back[1].refs, changes[1].refs);
        assert!(back[2].delete);
        assert_eq!(back[2].members, changes[2].members);
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod hostile {
    use super::*;
    use std::io::Cursor;

    fn parse(xml: &str) -> Result<Vec<Change>> {
        read_from(Cursor::new(xml.as_bytes()), u64::MAX, MAX_EVENT)
    }

    fn gz(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    /// Found by review: negative IDs, and coordinates past the poles
    /// or the antimeridian, were taken in, and made rows that the block
    /// decoder now refuses. They are errors here.
    #[test]
    fn bad_ids_and_coordinates_are_errors() {
        let ok = r#"<osmChange><create><node id="1" lon="180" lat="-90"/></create></osmChange>"#;
        assert_eq!(parse(ok).unwrap()[0].lon, 1_800_000_000);
        for (xml, want) in [
            (r#"<create><node id="1" lon="180.0000001" lat="0"/></create>"#, "out of range"),
            (r#"<create><node id="1" lon="0" lat="90.5"/></create>"#, "out of range"),
            (r#"<create><node id="-1" lon="0" lat="0"/></create>"#, "negative IDs"),
            (r#"<delete><way id="-3"/></delete>"#, "negative IDs"),
            (r#"<create><way id="3"><nd ref="-1"/></way></create>"#, "negative IDs"),
            (r#"<create><relation id="3"><member type="way" ref="-2" role=""/></relation></create>"#, "negative IDs"),
            (r#"<create><node id="4611686018427387904" lon="0" lat="0"/></create>"#, "2^62"),
            (r#"<create><relation id="3"><member type="area" ref="1" role=""/></relation></create>"#, "member type"),
        ] {
            let e = format!("{:#}", parse(&format!("<osmChange>{xml}</osmChange>")).unwrap_err());
            assert!(e.contains(want), "{xml}: {e}");
        }
    }

    /// Found by review: a gzip bomb was inflated in full, with every element
    /// in it kept in memory, and one endless attribute was held whole. Now
    /// the inflated size is bounded by the compressed size, and so is the
    /// length of one XML event.
    #[test]
    fn bombs_are_errors() {
        let mut xml = String::from("<osmChange><delete>");
        for i in 1..=200_000 {
            xml.push_str(&format!("<node id=\"{i}\"/>"));
        }
        xml.push_str("</delete></osmChange>");
        let packed = gz(xml.as_bytes());
        let ratio = xml.len() / packed.len();
        assert!(ratio > 5, "ratio {ratio}");
        let open = |total| read_from(BufReader::new(MultiGzDecoder::new(&packed[..])), total, MAX_EVENT);
        assert_eq!(open(xml.len() as u64).unwrap().len(), 200_000);
        let e = format!("{:#}", open(packed.len() as u64 * 3).unwrap_err());
        assert!(e.contains("inflates to far more"), "{e}");

        let user = "x".repeat(100_000);
        let long = format!(r#"<osmChange><create><node id="1" lon="0" lat="0" user="{user}"/></create></osmChange>"#);
        assert!(read_from(Cursor::new(long.as_bytes()), u64::MAX, 200_000).is_ok());
        let e = format!("{:#}", read_from(Cursor::new(long.as_bytes()), u64::MAX, 50_000).unwrap_err());
        assert!(e.contains("longer than 50000"), "{e}");
    }

    /// A gzip file of several members is read to its end, as `gzip -d`
    /// reads it. Before, the reader stopped after the first member and
    /// dropped the rest of the changes without an error.
    #[test]
    fn every_gzip_member_is_read() {
        let a = r#"<osmChange><create><node id="1" lon="1" lat="1"/></create>"#;
        let b = r#"<modify><node id="2" lon="2" lat="2"/></modify></osmChange>"#;
        let dir = std::env::temp_dir().join(format!("mosaic-osc-members-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.osc.gz");
        std::fs::write(&p, [gz(a.as_bytes()), gz(b.as_bytes())].concat()).unwrap();
        let ids: Vec<i64> = read(&p).unwrap().iter().map(|c| c.id).collect();
        assert_eq!(ids, [1, 2]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
