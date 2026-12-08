//! The area of an extract: a box or a polygon.
//!
//! A polygon decides which points it contains the way `osmium extract`
//! decides, so the two give the same extract to the node. That is an
//! even-odd test over the segments of every ring, in integer coordinates,
//! with these rules from osmium:
//!
//! - A point outside the envelope of the outer rings is outside.
//! - A point equal to a vertex is inside.
//! - A segment counts if one end is above the point and the other is not,
//!   in latitude. It flips the result if the point is west of it. For a
//!   segment whose first end is the higher, a point on it is not west of
//!   it; for the other direction it is. Outer rings run counter-clockwise
//!   and inner rings clockwise, so the direction of a segment is known.
//!
//! Rings are read from osmium's `.poly` format or from GeoJSON (a Polygon,
//! a MultiPolygon, a Feature with one of them, or a FeatureCollection whose
//! first feature has one). Both readers follow osmium's: a `.poly` ring is
//! closed if it is open, a GeoJSON ring is taken as it is, and the
//! orientation of a ring is fixed with the shoelace sum in floating point.

use crate::tile::BBox;
use anyhow::{bail, Context, Result};
use std::path::Path;

/// A segment from (x1, y1) to (x2, y2), in units of 10⁻⁷ degree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seg {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
}

/// A rectangle in units of 10⁻⁷ degree, inclusive on all sides. It may
/// reach beyond the valid range of coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

impl Rect {
    pub fn of_bbox(b: &BBox) -> Rect {
        Rect {
            x0: b.min_lon as i64,
            y0: b.min_lat as i64,
            x1: b.max_lon as i64,
            y1: b.max_lat as i64,
        }
    }
}

/// How a rectangle lies with respect to an area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// No point of the rectangle is in the area.
    Outside,
    /// Every point of the rectangle is in the area.
    Inside,
    /// Some points may be in the area and some not.
    Partial,
}

const MAX_LON: i32 = 1_800_000_000;
const MAX_LAT: i32 = 900_000_000;

/// osmium's `Location::valid`.
fn valid(x: i32, y: i32) -> bool {
    (-MAX_LON..=MAX_LON).contains(&x) && (-MAX_LAT..=MAX_LAT).contains(&y)
}

/// osmium's conversion of degrees to integer coordinates: round half away
/// from zero.
fn fix(d: f64) -> i32 {
    (d * 1e7).round() as i32
}

pub struct Polygon {
    segs: Vec<Seg>,
    env: BBox,
    /// Segments by band of latitude, as osmium keeps them: a segment is in
    /// every band its latitude range meets.
    bands: Vec<Vec<Seg>>,
    dy: i64,
}

/// A ring as read, outer or inner, before its orientation is fixed.
struct Ring {
    inner: bool,
    pts: Vec<(i32, i32)>,
}

impl Polygon {
    /// Build from rings in file order. As in osmium, inner rings before the
    /// first outer ring are dropped, and the envelope is that of the outer
    /// rings.
    fn new(rings: Vec<Ring>) -> Result<Polygon> {
        let mut segs = Vec::new();
        let mut env = BBox::EMPTY;
        let mut seen_outer = false;
        for r in &rings {
            if r.inner && !seen_outer {
                continue;
            }
            if !r.inner {
                seen_outer = true;
                for &(x, y) in &r.pts {
                    env.add(x, y);
                }
            }
            for w in r.pts.windows(2) {
                segs.push(Seg {
                    x1: w[0].0,
                    y1: w[0].1,
                    x2: w[1].0,
                    y2: w[1].1,
                });
            }
        }
        if env.is_empty() {
            bail!("polygon without an outer ring");
        }
        // Bands of latitude, ten segments to a band, at most 10 000.
        let nb = (segs.len() as i64 / 10).clamp(1, 10_000);
        let span = env.max_lat as i64 - env.min_lat as i64;
        let dy = ((span + nb - 1) / nb).max(1);
        let mut bands = vec![Vec::new(); nb as usize + 1];
        let last = bands.len() as i64 - 1;
        for s in &segs {
            let (lo, hi) = (s.y1.min(s.y2) as i64, s.y1.max(s.y2) as i64);
            let b0 = ((lo - env.min_lat as i64).max(0) / dy).min(last);
            let b1 = ((hi - env.min_lat as i64).max(0) / dy).min(last);
            for b in b0..=b1 {
                bands[b as usize].push(*s);
            }
        }
        Ok(Polygon {
            segs,
            env,
            bands,
            dy,
        })
    }

    pub fn envelope(&self) -> BBox {
        self.env
    }

    pub fn segment_count(&self) -> usize {
        self.segs.len()
    }

    /// Whether the point is in the polygon, decided as osmium decides it.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        if !valid(x, y) || !self.env.contains(x, y) {
            return false;
        }
        let b = ((y as i64 - self.env.min_lat as i64) / self.dy) as usize;
        let mut inside = false;
        for s in &self.bands[b.min(self.bands.len() - 1)] {
            if (s.x1 == x && s.y1 == y) || (s.x2 == x && s.y2 == y) {
                return true;
            }
            if (s.y2 > y) != (s.y1 > y) {
                let ax = s.x1 as i64 - s.x2 as i64;
                let ay = s.y1 as i64 - s.y2 as i64;
                let tx = x as i64 - s.x2 as i64;
                let ty = y as i64 - s.y2 as i64;
                let comp = tx * ay < ax * ty;
                if (ay > 0) == comp {
                    inside = !inside;
                }
            }
        }
        inside
    }

    /// Indices of the segments of `from` that meet the rectangle (all
    /// segments if `from` is `None`), appended to `out`.
    pub fn segments_meeting(&self, r: &Rect, from: Option<&[u32]>, out: &mut Vec<u32>) {
        let meets = |i: u32| seg_meets_rect(&self.segs[i as usize], r);
        match from {
            Some(f) => out.extend(f.iter().copied().filter(|&i| meets(i))),
            None => out.extend((0..self.segs.len() as u32).filter(|&i| meets(i))),
        }
    }

    /// How the rectangle lies, given the segments that meet it.
    pub fn cover(&self, r: &Rect, meeting: &[u32]) -> Cover {
        if !meeting.is_empty() {
            return Cover::Partial;
        }
        // No boundary in the rectangle: one point decides for all.
        let x0 = r.x0.max(-MAX_LON as i64);
        let y0 = r.y0.max(-MAX_LAT as i64);
        if x0 > r.x1.min(MAX_LON as i64) || y0 > r.y1.min(MAX_LAT as i64) {
            return Cover::Outside;
        }
        if self.contains(x0 as i32, y0 as i32) {
            // Points beyond the valid range are never in the area; the
            // rectangle is inside only if it has none.
            if r.x0 < -MAX_LON as i64
                || r.y0 < -MAX_LAT as i64
                || r.x1 > MAX_LON as i64
                || r.y1 > MAX_LAT as i64
            {
                Cover::Partial
            } else {
                Cover::Inside
            }
        } else {
            Cover::Outside
        }
    }

    /// Read a polygon from a `.poly` file or a GeoJSON file. The format is
    /// taken from the first character that is not white space.
    pub fn read(path: &Path) -> Result<Polygon> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let what = || format!("polygon file {}", path.display());
        if text.trim_start().starts_with('{') {
            Polygon::from_geojson(&text).with_context(what)
        } else {
            Polygon::from_poly(&text).with_context(what)
        }
    }

    /// osmium's reader of the `.poly` format: a name line, then rings (a
    /// header line, `!` first for an inner ring, coordinate lines, `END`),
    /// then `END`. Further sections like it may follow. Empty lines are
    /// skipped.
    pub fn from_poly(text: &str) -> Result<Polygon> {
        let lines: Vec<&str> = text
            .split('\n')
            .filter(|l| !l.is_empty())
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        if lines.is_empty() {
            bail!("empty file");
        }
        let is_end = |l: &str| l.trim() == "END";
        let mut rings = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            // The name of the section.
            let start = i;
            i += 1;
            loop {
                let Some(&l) = lines.get(i) else {
                    bail!("line {i}: expected END for end of (multi)polygon");
                };
                if is_end(l) {
                    i += 1;
                    if i == start + 2 {
                        bail!("line {i}: need at least one ring in (multi)polygon");
                    }
                    break;
                }
                let inner = l.starts_with('!');
                i += 1;
                let mut pts: Vec<(i32, i32)> = Vec::new();
                loop {
                    let Some(&l) = lines.get(i) else {
                        bail!("line {i}: expected coordinates or END to end the ring");
                    };
                    i += 1;
                    if is_end(l) {
                        break;
                    }
                    let mut it = l.split_whitespace().map(str::parse::<f64>);
                    let (Some(Ok(lon)), Some(Ok(lat))) = (it.next(), it.next()) else {
                        bail!("line {i}: expected coordinates or END to end the ring");
                    };
                    let p = (fix(lon), fix(lat));
                    if !lon.is_finite() || !lat.is_finite() || !valid(p.0, p.1) {
                        bail!("line {i}: invalid location ({lon}, {lat})");
                    }
                    pts.push(p);
                }
                if pts.len() < 3 {
                    bail!("line {i}: expected at least three lines with coordinates");
                }
                if pts.first() != pts.last() {
                    pts.push(pts[0]);
                }
                // The orientation is taken from the integer coordinates.
                let area = double_area(pts.iter().map(|&(x, y)| (x as f64 / 1e7, y as f64 / 1e7)));
                if (area > 0.0) == inner {
                    pts.reverse();
                }
                rings.push(Ring { inner, pts });
            }
        }
        Polygon::new(rings)
    }

    /// osmium's reader of GeoJSON. The first ring of each polygon is outer,
    /// the others inner. Rings are not closed if they are open.
    pub fn from_geojson(text: &str) -> Result<Polygon> {
        let v = json::parse(text)?;
        let geom = match v.get_str("type")? {
            "Polygon" | "MultiPolygon" => &v,
            "Feature" => feature_geometry(&v)?,
            "FeatureCollection" => {
                let Some(json::Value::Array(fs)) = v.get("features") else {
                    bail!("expected 'features' array");
                };
                let Some(f) = fs.first() else {
                    bail!("features array must contain at least one polygon");
                };
                if f.get_str("type")? != "Feature" {
                    bail!("expected 'type' value to be 'Feature'");
                }
                feature_geometry(f)?
            }
            "" => bail!("expected 'type' with the value Feature, FeatureCollection, Polygon or MultiPolygon"),
            t => bail!("unsupported 'type' {t:?}"),
        };
        let Some(coords) = geom.get("coordinates") else {
            bail!("geometry without 'coordinates'");
        };
        let mut rings = Vec::new();
        if geom.get_str("type")? == "Polygon" {
            geojson_rings(coords, &mut rings)?;
        } else {
            let json::Value::Array(polys) = coords else {
                bail!("MultiPolygon coordinates must be an array");
            };
            if polys.is_empty() {
                bail!("MultiPolygon without polygons");
            }
            for p in polys {
                geojson_rings(p, &mut rings)?;
            }
        }
        Polygon::new(rings)
    }
}

fn feature_geometry(f: &json::Value) -> Result<&json::Value> {
    let Some(g) = f.get("geometry") else {
        bail!("feature without 'geometry'");
    };
    match g.get_str("type")? {
        "Polygon" | "MultiPolygon" => Ok(g),
        t => bail!("expected Polygon or MultiPolygon geometry, not {t:?}"),
    }
}

fn geojson_rings(v: &json::Value, rings: &mut Vec<Ring>) -> Result<()> {
    let json::Value::Array(rs) = v else {
        bail!("polygon must be an array");
    };
    if rs.is_empty() {
        bail!("polygon without rings");
    }
    for (k, r) in rs.iter().enumerate() {
        let json::Value::Array(ps) = r else {
            bail!("ring must be an array");
        };
        if ps.len() < 3 {
            bail!("ring must contain at least three coordinate pairs");
        }
        let mut deg = Vec::with_capacity(ps.len());
        for p in ps {
            let json::Value::Array(c) = p else {
                bail!("coordinates must be an array");
            };
            let (Some(json::Value::Number(x)), Some(json::Value::Number(y))) =
                (c.first(), c.get(1))
            else {
                bail!("coordinates must be a pair of numbers");
            };
            deg.push((*x, *y));
        }
        let inner = k > 0;
        // The orientation is taken from the coordinates as given.
        if (double_area(deg.iter().copied()) > 0.0) == inner {
            deg.reverse();
        }
        let mut pts = Vec::with_capacity(deg.len());
        for (x, y) in deg {
            let p = (fix(x), fix(y));
            if !x.is_finite() || !y.is_finite() || !valid(p.0, p.1) {
                bail!("invalid location ({x}, {y})");
            }
            pts.push(p);
        }
        rings.push(Ring { inner, pts });
    }
    Ok(())
}

/// Twice the signed area of a ring by the shoelace sum, without the segment
/// from the last point back to the first, as osmium computes it. Positive
/// for a counter-clockwise ring.
fn double_area(pts: impl Iterator<Item = (f64, f64)>) -> f64 {
    let mut total = 0.0;
    let mut prev: Option<(f64, f64)> = None;
    for cur in pts {
        if let Some(p) = prev {
            total += (p.0 * cur.1) - (cur.0 * p.1);
        }
        prev = Some(cur);
    }
    total
}

/// Whether a closed segment meets a closed rectangle: their boxes overlap
/// and the corners of the rectangle are not all strictly on one side of
/// the segment's line.
fn seg_meets_rect(s: &Seg, r: &Rect) -> bool {
    let (sx0, sx1) = (s.x1.min(s.x2) as i64, s.x1.max(s.x2) as i64);
    let (sy0, sy1) = (s.y1.min(s.y2) as i64, s.y1.max(s.y2) as i64);
    if sx1 < r.x0 || sx0 > r.x1 || sy1 < r.y0 || sy0 > r.y1 {
        return false;
    }
    let (dx, dy) = ((s.x2 - s.x1) as i128, (s.y2 as i64 - s.y1 as i64) as i128);
    let side = |cx: i64, cy: i64| {
        let d = dx * (cy - s.y1 as i64) as i128 - dy * (cx - s.x1 as i64) as i128;
        d.signum()
    };
    let c = [
        side(r.x0, r.y0),
        side(r.x1, r.y0),
        side(r.x0, r.y1),
        side(r.x1, r.y1),
    ];
    !(c.iter().all(|&v| v > 0) || c.iter().all(|&v| v < 0))
}

/// The area of an extract.
pub enum Area {
    Box(BBox),
    Polygon(Polygon),
}

impl Area {
    /// The box that holds the area.
    pub fn envelope(&self) -> BBox {
        match self {
            Area::Box(b) => *b,
            Area::Polygon(p) => p.envelope(),
        }
    }

    #[inline]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        match self {
            Area::Box(b) => valid(x, y) && b.contains(x, y),
            Area::Polygon(p) => p.contains(x, y),
        }
    }

    /// How a rectangle lies. For a polygon, `from` narrows the segments to
    /// test to those that meet a rectangle holding this one, and `out`
    /// receives those that meet this one.
    pub fn cover(&self, r: &Rect, from: Option<&[u32]>, out: &mut Vec<u32>) -> Cover {
        out.clear();
        match self {
            Area::Box(b) => {
                let e = Rect::of_bbox(b);
                if r.x1 < e.x0 || r.x0 > e.x1 || r.y1 < e.y0 || r.y0 > e.y1 {
                    Cover::Outside
                } else if r.x0 >= e.x0 && r.x1 <= e.x1 && r.y0 >= e.y0 && r.y1 <= e.y1 {
                    // A box given by the user may reach beyond the valid
                    // range; points there are never in the area.
                    if r.x0 < -MAX_LON as i64
                        || r.y0 < -MAX_LAT as i64
                        || r.x1 > MAX_LON as i64
                        || r.y1 > MAX_LAT as i64
                    {
                        Cover::Partial
                    } else {
                        Cover::Inside
                    }
                } else {
                    Cover::Partial
                }
            }
            Area::Polygon(p) => {
                let e = Rect::of_bbox(&p.env);
                if r.x1 < e.x0 || r.x0 > e.x1 || r.y1 < e.y0 || r.y0 > e.y1 {
                    return Cover::Outside;
                }
                p.segments_meeting(r, from, out);
                p.cover(r, out)
            }
        }
    }
}

/// A small JSON reader, enough for GeoJSON polygons.
mod json {
    use anyhow::{bail, Result};

    #[derive(Debug, PartialEq)]
    pub enum Value {
        Null,
        Bool(bool),
        Number(f64),
        String(String),
        Array(Vec<Value>),
        Object(Vec<(String, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Value::Object(kv) => kv.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }

        /// The string value of `key`; empty if there is none.
        pub fn get_str(&self, key: &str) -> Result<&str> {
            match self.get(key) {
                None => Ok(""),
                Some(Value::String(s)) => Ok(s),
                Some(_) => bail!("value for name '{key}' must be a string"),
            }
        }
    }

    pub fn parse(text: &str) -> Result<Value> {
        let mut p = Parser {
            s: text.as_bytes(),
            i: 0,
        };
        let v = p.value(0)?;
        p.ws();
        if p.i != p.s.len() {
            bail!("JSON: trailing characters at byte {}", p.i);
        }
        Ok(v)
    }

    struct Parser<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl Parser<'_> {
        fn ws(&mut self) {
            while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
                self.i += 1;
            }
        }

        fn eat(&mut self, c: u8) -> Result<()> {
            self.ws();
            if self.s.get(self.i) != Some(&c) {
                bail!("JSON: expected '{}' at byte {}", c as char, self.i);
            }
            self.i += 1;
            Ok(())
        }

        fn lit(&mut self, w: &str, v: Value) -> Result<Value> {
            if self.s[self.i..].starts_with(w.as_bytes()) {
                self.i += w.len();
                Ok(v)
            } else {
                bail!("JSON: unexpected character at byte {}", self.i)
            }
        }

        fn value(&mut self, depth: usize) -> Result<Value> {
            if depth > 64 {
                bail!("JSON: nested too deeply");
            }
            self.ws();
            match self.s.get(self.i) {
                None => bail!("JSON: unexpected end"),
                Some(b'{') => {
                    self.i += 1;
                    let mut kv = Vec::new();
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return Ok(Value::Object(kv));
                    }
                    loop {
                        self.ws();
                        let k = self.string()?;
                        self.eat(b':')?;
                        kv.push((k, self.value(depth + 1)?));
                        self.ws();
                        match self.s.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b'}') => {
                                self.i += 1;
                                return Ok(Value::Object(kv));
                            }
                            _ => bail!("JSON: expected ',' or '}}' at byte {}", self.i),
                        }
                    }
                }
                Some(b'[') => {
                    self.i += 1;
                    let mut a = Vec::new();
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Ok(Value::Array(a));
                    }
                    loop {
                        a.push(self.value(depth + 1)?);
                        self.ws();
                        match self.s.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b']') => {
                                self.i += 1;
                                return Ok(Value::Array(a));
                            }
                            _ => bail!("JSON: expected ',' or ']' at byte {}", self.i),
                        }
                    }
                }
                Some(b'"') => Ok(Value::String(self.string()?)),
                Some(b't') => self.lit("true", Value::Bool(true)),
                Some(b'f') => self.lit("false", Value::Bool(false)),
                Some(b'n') => self.lit("null", Value::Null),
                Some(_) => {
                    let start = self.i;
                    while self.i < self.s.len()
                        && matches!(
                            self.s[self.i],
                            b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'
                        )
                    {
                        self.i += 1;
                    }
                    let t = std::str::from_utf8(&self.s[start..self.i])?;
                    match t.parse::<f64>() {
                        Ok(d) if !t.is_empty() => Ok(Value::Number(d)),
                        _ => bail!("JSON: bad number {t:?} at byte {start}"),
                    }
                }
            }
        }

        fn string(&mut self) -> Result<String> {
            if self.s.get(self.i) != Some(&b'"') {
                bail!("JSON: expected a string at byte {}", self.i);
            }
            self.i += 1;
            let mut out: Vec<u8> = Vec::new();
            loop {
                let Some(&c) = self.s.get(self.i) else {
                    bail!("JSON: unterminated string");
                };
                self.i += 1;
                match c {
                    b'"' => return Ok(String::from_utf8(out)?),
                    b'\\' => {
                        let Some(&e) = self.s.get(self.i) else {
                            bail!("JSON: unterminated string");
                        };
                        self.i += 1;
                        match e {
                            b'"' | b'\\' | b'/' => out.push(e),
                            b'b' => out.push(8),
                            b'f' => out.push(12),
                            b'n' => out.push(b'\n'),
                            b'r' => out.push(b'\r'),
                            b't' => out.push(b'\t'),
                            b'u' => {
                                let h = self
                                    .s
                                    .get(self.i..self.i + 4)
                                    .and_then(|h| std::str::from_utf8(h).ok())
                                    .and_then(|h| u32::from_str_radix(h, 16).ok());
                                let Some(h) = h else {
                                    bail!("JSON: bad \\u escape at byte {}", self.i);
                                };
                                self.i += 4;
                                // Names and types are ASCII; anything else
                                // becomes the replacement character.
                                let ch = char::from_u32(h).unwrap_or('\u{fffd}');
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                            _ => bail!("JSON: bad escape at byte {}", self.i),
                        }
                    }
                    _ => out.push(c),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test osmium makes, over every segment, without bands.
    fn brute(p: &Polygon, x: i32, y: i32) -> bool {
        if !valid(x, y) || !p.env.contains(x, y) {
            return false;
        }
        let mut inside = false;
        for s in &p.segs {
            if (s.x1 == x && s.y1 == y) || (s.x2 == x && s.y2 == y) {
                return true;
            }
            if (s.y2 > y) != (s.y1 > y) {
                let (ax, ay) = (s.x1 as i64 - s.x2 as i64, s.y1 as i64 - s.y2 as i64);
                let (tx, ty) = (x as i64 - s.x2 as i64, y as i64 - s.y2 as i64);
                if (ay > 0) == (tx * ay < ax * ty) {
                    inside = !inside;
                }
            }
        }
        inside
    }

    const SQUARE_WITH_HOLE: &str = "test\n1\n 0 0\n 1 0\n 1 1\n 0 1\nEND\n!2\n 0.25 0.25\n 0.25 0.75\n 0.75 0.75\n 0.75 0.25\nEND\nEND\n";

    #[test]
    fn poly_square_with_hole() {
        let p = Polygon::from_poly(SQUARE_WITH_HOLE).unwrap();
        assert_eq!(p.segment_count(), 8);
        assert!(p.contains(1_000_000, 1_000_000));
        assert!(!p.contains(5_000_000, 5_000_000));
        assert!(!p.contains(-1, 5_000_000));
        // Vertices are inside, of the hole too.
        assert!(p.contains(0, 0));
        assert!(p.contains(2_500_000, 2_500_000));
    }

    /// Points on edges: in or out by the direction of the segment, as in
    /// osmium. The outer ring runs counter-clockwise: the west edge goes
    /// down, the east edge up.
    #[test]
    fn edges_follow_osmium() {
        let p = Polygon::from_poly(SQUARE_WITH_HOLE).unwrap();
        // West edge, first end higher: the point is not west of it, and
        // the east edge flips it: inside.
        assert!(p.contains(0, 5_000_000));
        // East edge, first end lower: the point counts as west of it.
        assert!(p.contains(10_000_000, 5_000_000));
        // South and north edges are horizontal and never count; the point
        // on the south edge has the east edge east of it: inside. On the
        // north edge the east edge's upper end is not above: outside.
        assert!(p.contains(5_000_000, 0));
        assert!(!p.contains(5_000_000, 10_000_000));
        for x in (-2..=12).map(|v| v * 1_000_000) {
            for y in (-2..=12).map(|v| v * 1_000_000) {
                assert_eq!(p.contains(x, y), brute(&p, x, y), "{x} {y}");
            }
        }
    }

    #[test]
    fn orientation_is_normalised() {
        // The same square given clockwise.
        let cw = "t\n1\n 0 0\n 0 1\n 1 1\n 1 0\nEND\nEND\n";
        let ccw = "t\n1\n 0 0\n 1 0\n 1 1\n 0 1\nEND\nEND\n";
        let (a, b) = (
            Polygon::from_poly(cw).unwrap(),
            Polygon::from_poly(ccw).unwrap(),
        );
        for x in (-1..=11).map(|v| v * 1_000_000) {
            for y in (-1..=11).map(|v| v * 1_000_000) {
                assert_eq!(a.contains(x, y), b.contains(x, y), "{x} {y}");
            }
        }
    }

    #[test]
    fn geojson_forms_agree_with_poly() {
        let poly = Polygon::from_poly(SQUARE_WITH_HOLE).unwrap();
        let rings = "[[[0,0],[1,0],[1,1],[0,1],[0,0]],[[0.25,0.25],[0.75,0.25],[0.75,0.75],[0.25,0.75],[0.25,0.25]]]";
        for text in [
            format!(r#"{{"type":"Polygon","coordinates":{rings}}}"#),
            format!(r#"{{"type":"MultiPolygon","coordinates":[{rings}]}}"#),
            format!(
                r#"{{"type":"Feature","properties":{{"name":"a \"b\" é"}},"geometry":{{"type":"Polygon","coordinates":{rings}}}}}"#
            ),
            format!(
                r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","geometry":{{"type":"MultiPolygon","coordinates":[{rings}]}}}},{{"type":"Feature","geometry":null}}]}}"#
            ),
        ] {
            let g = Polygon::from_geojson(&text).unwrap();
            for x in (-1..=11).map(|v| v * 1_000_000) {
                for y in (-1..=11).map(|v| v * 1_000_000) {
                    assert_eq!(g.contains(x, y), poly.contains(x, y), "{text} {x} {y}");
                }
            }
        }
        assert!(Polygon::from_geojson(r#"{"type":"Point","coordinates":[0,0]}"#).is_err());
        assert!(Polygon::from_geojson(r#"{"type":"FeatureCollection","features":[]}"#).is_err());
    }

    #[test]
    fn multipolygon_sections_and_bands() {
        // Two sections, and enough vertices for many bands.
        let mut t = String::from("a\n1\n");
        let n = 400;
        for i in 0..n {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            t += &format!(" {:.7} {:.7}\n", 10.0 + 3.0 * a.cos(), 50.0 + 2.0 * a.sin());
        }
        t += "END\n!2\n 10 50\n 10.5 50\n 10.5 50.5\nEND\nEND\nb\n1\n 20 50\n 21 50\n 21 51\nEND\nEND\n";
        let p = Polygon::from_poly(&t).unwrap();
        assert!(p.bands.len() > 10);
        let mut s = 0x1234_5678u64;
        for _ in 0..20_000 {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let x = 60_000_000 + ((s >> 33) % 160_000_000) as i32;
            let y = 470_000_000 + ((s >> 13) % 50_000_000) as i32;
            assert_eq!(p.contains(x, y), brute(&p, x, y), "{x} {y}");
        }
        // Every vertex.
        for sg in &p.segs {
            assert!(p.contains(sg.x1, sg.y1));
        }
    }

    #[test]
    fn cover_of_rectangles() {
        let a = Area::Polygon(Polygon::from_poly(SQUARE_WITH_HOLE).unwrap());
        let mut out = Vec::new();
        let r = |x0: i64, y0: i64, x1: i64, y1: i64| Rect { x0, y0, x1, y1 };
        assert_eq!(a.cover(&r(1, 1, 100, 100), None, &mut out), Cover::Inside);
        assert_eq!(
            a.cover(
                &r(3_000_000, 3_000_000, 4_000_000, 4_000_000),
                None,
                &mut out
            ),
            Cover::Outside
        );
        assert_eq!(a.cover(&r(-5, -5, 5, 5), None, &mut out), Cover::Partial);
        assert_eq!(
            a.cover(&r(20_000_000, 0, 30_000_000, 5), None, &mut out),
            Cover::Outside
        );
        // A rectangle that holds the whole polygon.
        assert_eq!(
            a.cover(
                &r(-50_000_000, -50_000_000, 50_000_000, 50_000_000),
                None,
                &mut out
            ),
            Cover::Partial
        );
        // Diagonal segment passing by a corner without touching it.
        let tri = Area::Polygon(Polygon::from_poly("t\n1\n 0 0\n 1 0\n 0 1\nEND\nEND\n").unwrap());
        assert_eq!(
            tri.cover(
                &r(5_000_001, 5_000_001, 6_000_000, 6_000_000),
                None,
                &mut out
            ),
            Cover::Outside
        );
        assert_eq!(
            tri.cover(
                &r(5_000_000, 5_000_000, 6_000_000, 6_000_000),
                None,
                &mut out
            ),
            Cover::Partial
        );
    }

    #[test]
    fn poly_errors() {
        assert!(Polygon::from_poly("").is_err());
        assert!(Polygon::from_poly("t\nEND\n").is_err());
        assert!(Polygon::from_poly("t\n1\n 0 0\n 1 0\nEND\nEND\n").is_err());
        assert!(Polygon::from_poly("t\n1\n 0 0\n 1 0\n 1 1\n").is_err());
        assert!(Polygon::from_poly("t\n1\n 0 0\n 1 x\n 1 1\nEND\nEND\n").is_err());
        assert!(Polygon::from_poly("t\n1\n 0 0\n 1 0\n 1 91\nEND\nEND\n").is_err());
        // CR line ends and an open ring are fine.
        let p = Polygon::from_poly("t\r\n1\r\n 0 0\r\n 1 0\r\n 1 1\r\nEND\r\nEND\r\n").unwrap();
        assert_eq!(p.segment_count(), 3);
    }
}
