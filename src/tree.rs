//! A persistent copy-on-write B+tree, the one structure behind every index
//! of the file that changes with the data.
//!
//! A tree maps `u128` keys to small values. Its nodes are extents in the
//! envelope of `envelope.rs`:
//!
//! ```text
//! node  = level:u8  gen:varint  count:varint  key-delta{count}  entry{count}
//! leaf entry  = value (delta coded against the previous value of the node)
//! inner entry = child offset in units (signed delta)  length:varint
//!               generation:varint  entries below:varint
//! ```
//!
//! Level 0 is a leaf. Keys are LEB128 deltas from the previous key of the
//! node, the first from zero. In an inner node the key of a child is a
//! lower bound of the keys below it, and child `i` holds every key from its
//! own key up to the next child's; keys below the first child's key go to
//! the first child. An inner entry carries the generation of the commit
//! that wrote the child, so a reader that follows a pointer into space that
//! was reused since finds a node of another generation and stops, and the
//! number of entries below it, so a tree knows its size from its root.
//!
//! A commit merges the pending edits into the tree in one pass: it rewrites
//! the leaves that change, splits those that grow past the target size and
//! merges those that shrink below a quarter of it with a neighbour, and
//! rewrites the inner nodes on the paths to them. Nothing else is touched,
//! so a commit writes about one leaf and one path per changed key range,
//! whatever the size of the tree. Node size is the writer's choice; a
//! reader accepts any node up to `MAX_NODE` bytes.

use crate::envelope;
use crate::store::{Extent, Source, UNIT};
use crate::varint::{put_i, put_u, Rd};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// Largest node a reader accepts, inflated.
pub const MAX_NODE: usize = 64 << 10;
/// Default target sizes of a node's payload, before compression.
pub const LEAF_TARGET: usize = 2048;
pub const INNER_TARGET: usize = 4096;
/// Decoded nodes kept in memory per tree.
const CACHE_NODES: usize = 1 << 14;

/// A value a tree stores. Values are delta coded against the previous value
/// of the same leaf.
pub trait Value: Copy + PartialEq + std::fmt::Debug + Send + Sync + 'static {
    fn zero() -> Self;
    fn put(&self, prev: &Self, b: &mut Vec<u8>);
    fn get(rd: &mut Rd, prev: &Self) -> Self;
}

impl Value for Extent {
    fn zero() -> Self {
        Extent::default()
    }
    fn put(&self, prev: &Self, b: &mut Vec<u8>) {
        put_i(b, (self.off / UNIT) as i64 - (prev.off / UNIT) as i64);
        put_u(b, self.len as u64);
    }
    fn get(rd: &mut Rd, prev: &Self) -> Self {
        let off = ((prev.off / UNIT) as i64 + rd.get_i()) as u64 * UNIT;
        Extent {
            off,
            len: rd.get_u() as u32,
        }
    }
}

/// A key with no value, for trees that are sets.
impl Value for () {
    fn zero() -> Self {}
    fn put(&self, _: &Self, _: &mut Vec<u8>) {}
    fn get(_: &mut Rd, _: &Self) -> Self {}
}

fn put_key(b: &mut Vec<u8>, mut v: u128) {
    while v >= 0x80 {
        b.push((v as u8) | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}

fn get_key(rd: &mut Rd) -> u128 {
    let mut v = 0u128;
    let mut shift = 0u32;
    loop {
        if shift > 126 {
            rd.err = true;
            return 0;
        }
        let x = rd.get_u8();
        if rd.err {
            return 0;
        }
        v |= ((x & 0x7f) as u128) << shift;
        if x < 0x80 {
            return v;
        }
        shift += 7;
    }
}

/// A pointer to a node: where it is, the commit that wrote it, and how
/// many entries lie below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child {
    pub ext: Extent,
    pub gen: u64,
    pub count: u64,
}

#[derive(Debug)]
struct Node<V> {
    level: u8,
    gen: u64,
    keys: Vec<u128>,
    vals: Vec<V>,
    kids: Vec<Child>,
}

impl<V: Value> Node<V> {
    fn count(&self) -> u64 {
        if self.level == 0 {
            self.keys.len() as u64
        } else {
            self.kids.iter().map(|c| c.count).sum()
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(LEAF_TARGET + 64);
        b.push(self.level);
        put_u(&mut b, self.gen);
        put_u(&mut b, self.keys.len() as u64);
        let mut p = 0u128;
        for &k in &self.keys {
            put_key(&mut b, k - p);
            p = k;
        }
        if self.level == 0 {
            let mut p = V::zero();
            for v in &self.vals {
                v.put(&p, &mut b);
                p = *v;
            }
        } else {
            let mut p = 0i64;
            for c in &self.kids {
                let u = (c.ext.off / UNIT) as i64;
                put_i(&mut b, u - p);
                p = u;
                put_u(&mut b, c.ext.len as u64);
                put_u(&mut b, c.gen);
                put_u(&mut b, c.count);
            }
        }
        b
    }

    fn decode(b: &[u8]) -> Result<Node<V>> {
        let mut rd = Rd::new(b);
        let level = rd.get_u8();
        let gen = rd.get_u();
        let n = rd.get_u() as usize;
        if rd.err || n > b.len() || level > 32 {
            bail!("tree node: bad header");
        }
        let mut keys = Vec::with_capacity(n);
        let mut p = 0u128;
        for _ in 0..n {
            let d = get_key(&mut rd);
            p = p.checked_add(d).context("tree node: key overflow")?;
            if !keys.is_empty() && d == 0 {
                bail!("tree node: keys not ascending");
            }
            keys.push(p);
        }
        let (mut vals, mut kids) = (Vec::new(), Vec::new());
        if level == 0 {
            vals.reserve(n);
            let mut p = V::zero();
            for _ in 0..n {
                p = V::get(&mut rd, &p);
                vals.push(p);
            }
        } else {
            kids.reserve(n);
            let mut p = 0i64;
            for _ in 0..n {
                p += rd.get_i();
                if p < 0 {
                    bail!("tree node: bad child offset");
                }
                kids.push(Child {
                    ext: Extent {
                        off: p as u64 * UNIT,
                        len: rd.get_u() as u32,
                    },
                    gen: rd.get_u(),
                    count: rd.get_u(),
                });
            }
            if n == 0 {
                bail!("tree node: inner node without children");
            }
        }
        if rd.err {
            bail!("tree node truncated");
        }
        Ok(Node {
            level,
            gen,
            keys,
            vals,
            kids,
        })
    }
}

/// Where a commit writes nodes and where it gives back the ones it
/// replaces.
pub trait NodeWriter {
    fn write(&mut self, bytes: &[u8]) -> Result<Extent>;
    fn release(&mut self, e: Extent);
}

/// One tree: what is committed, and the edits since.
pub struct Tree<V: Value> {
    kind: u8,
    src: Arc<Source>,
    root: Option<Child>,
    /// Levels: 0 for an empty tree, 1 for a tree that is one leaf.
    height: u8,
    overlay: BTreeMap<u128, Option<V>>,
    len: u64,
    cache: Mutex<HashMap<u64, Arc<Node<V>>>>,
    /// Nodes written by the commit in progress whose parent is not written
    /// yet: the writer may not have put them on disk, and the commit reads
    /// some of them back to merge them.
    fresh: Mutex<HashMap<u64, Arc<Node<V>>>>,
    pub leaf_target: usize,
    pub inner_target: usize,
}

impl<V: Value> Tree<V> {
    /// An empty tree, stored in extents of envelope kind `kind`.
    pub fn empty(kind: u8, src: Arc<Source>) -> Tree<V> {
        Tree {
            kind,
            src,
            root: None,
            height: 0,
            overlay: BTreeMap::new(),
            len: 0,
            cache: Mutex::new(HashMap::new()),
            fresh: Mutex::new(HashMap::new()),
            leaf_target: LEAF_TARGET,
            inner_target: INNER_TARGET,
        }
    }

    /// The tree whose root is `root`, `height` levels high. Reads the root
    /// and nothing else.
    pub fn open(kind: u8, src: Arc<Source>, root: Extent, height: u8) -> Result<Tree<V>> {
        let mut t = Tree::empty(kind, src);
        if root.is_null() {
            if height != 0 {
                bail!("{}: empty root with height {height}", envelope::kind_name(kind));
            }
            return Ok(t);
        }
        let node = t.load(root)?;
        if node.level as usize + 1 != height as usize {
            bail!(
                "{}: root is level {}, the superblock says height {height}",
                envelope::kind_name(kind),
                node.level
            );
        }
        t.root = Some(Child {
            ext: root,
            gen: node.gen,
            count: node.count(),
        });
        t.len = node.count();
        t.height = height;
        Ok(t)
    }

    /// The root and the height, for the superblock.
    pub fn root(&self) -> (Extent, u8) {
        (self.root.map(|c| c.ext).unwrap_or_default(), self.height)
    }

    /// Entries, edits included.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_dirty(&self) -> bool {
        !self.overlay.is_empty()
    }

    fn load(&self, e: Extent) -> Result<Arc<Node<V>>> {
        if let Some(n) = self.cache.lock().map_err(|_| anyhow::anyhow!("tree cache"))?.get(&e.off) {
            return Ok(n.clone());
        }
        let b = self.src.bytes(e)?;
        let raw = envelope::unwrap(self.kind, &b)
            .with_context(|| format!("tree node of {} bytes at {}", e.len, e.off))?;
        if raw.len() > MAX_NODE {
            bail!("tree node at {}: {} bytes", e.off, raw.len());
        }
        let node = Arc::new(
            Node::decode(&raw).with_context(|| format!("tree node at {}", e.off))?,
        );
        let mut c = self.cache.lock().map_err(|_| anyhow::anyhow!("tree cache"))?;
        if c.len() >= CACHE_NODES {
            c.clear();
        }
        c.insert(e.off, node.clone());
        Ok(node)
    }

    fn lock_fresh(&self) -> Result<std::sync::MutexGuard<'_, HashMap<u64, Arc<Node<V>>>>> {
        self.fresh.lock().map_err(|_| anyhow::anyhow!("tree cache"))
    }

    /// Nodes whose parent is now written no longer need to be kept.
    fn written(&self, items: &[(u128, Child)]) -> Result<()> {
        let mut f = self.lock_fresh()?;
        for (_, c) in items {
            f.remove(&c.ext.off);
        }
        Ok(())
    }

    /// The node a pointer names, checked to be the one that was written
    /// there: same generation, same level.
    fn node(&self, c: &Child, level: u8) -> Result<Arc<Node<V>>> {
        if c.gen != 0 {
            if let Some(n) = self.lock_fresh()?.get(&c.ext.off) {
                if n.gen == c.gen {
                    return Ok(n.clone());
                }
            }
        }
        let mut n = self.load(c.ext)?;
        if n.gen != c.gen || n.level != level {
            // The cache may hold what was there before the space was reused
            // by this process: read it again.
            self.cache
                .lock()
                .map_err(|_| anyhow::anyhow!("tree cache"))?
                .remove(&c.ext.off);
            n = self.load(c.ext)?;
        }
        if n.gen != c.gen || n.level != level {
            bail!(
                "{}: node at {} is of generation {} level {}, its parent expects {} level {level}; \
                 the space was reused under this reader",
                envelope::kind_name(self.kind),
                c.ext.off,
                n.gen,
                n.level,
                c.gen
            );
        }
        Ok(n)
    }

    fn committed_get(&self, key: u128) -> Result<Option<V>> {
        let Some(mut c) = self.root else {
            return Ok(None);
        };
        let mut level = self.height - 1;
        loop {
            let n = self.node(&c, level)?;
            if level == 0 {
                return Ok(n.keys.binary_search(&key).ok().map(|i| n.vals[i]));
            }
            let i = n.keys.partition_point(|&k| k <= key).saturating_sub(1);
            c = n.kids[i];
            level -= 1;
        }
    }

    pub fn get(&self, key: u128) -> Result<Option<V>> {
        match self.overlay.get(&key) {
            Some(v) => Ok(*v),
            None => self.committed_get(key),
        }
    }

    /// Set `key`; returns what it held.
    pub fn insert(&mut self, key: u128, v: V) -> Result<Option<V>> {
        let prev = self.get(key)?;
        if prev.is_none() {
            self.len += 1;
        }
        self.overlay.insert(key, Some(v));
        Ok(prev)
    }

    /// Remove `key`; returns what it held.
    pub fn remove(&mut self, key: u128) -> Result<Option<V>> {
        let prev = self.get(key)?;
        if prev.is_some() {
            self.len -= 1;
            self.overlay.insert(key, None);
        }
        Ok(prev)
    }

    /// Committed entries with `lo <= key < hi`, at most `limit`.
    fn committed_range(
        &self,
        c: &Child,
        level: u8,
        lo: u128,
        hi: u128,
        limit: usize,
        out: &mut Vec<(u128, V)>,
    ) -> Result<()> {
        let n = self.node(c, level)?;
        if level == 0 {
            let mut i = n.keys.partition_point(|&k| k < lo);
            while i < n.keys.len() && n.keys[i] < hi && out.len() < limit {
                out.push((n.keys[i], n.vals[i]));
                i += 1;
            }
            return Ok(());
        }
        let start = n.keys.partition_point(|&k| k <= lo).saturating_sub(1);
        for j in start..n.keys.len() {
            if n.keys[j] >= hi || out.len() >= limit {
                break;
            }
            self.committed_range(&n.kids[j], level - 1, lo, hi, limit, out)?;
        }
        Ok(())
    }

    /// Entries with `lo <= key < hi` in key order, edits included, at most
    /// `limit`.
    pub fn range_limit(&self, lo: u128, hi: u128, limit: usize) -> Result<Vec<(u128, V)>> {
        if lo >= hi || limit == 0 {
            return Ok(Vec::new());
        }
        let edits = self.overlay.range(lo..hi);
        // Each edit can hide at most one committed entry.
        let hidden = if self.root.is_some() { edits.clone().count() } else { 0 };
        let mut base = Vec::new();
        if let Some(r) = self.root {
            self.committed_range(&r, self.height - 1, lo, hi, limit.saturating_add(hidden), &mut base)?;
        }
        let mut out = Vec::with_capacity(base.len().min(limit));
        let mut a = base.into_iter().peekable();
        let mut b = edits.peekable();
        while out.len() < limit {
            let take_a = match (a.peek(), b.peek()) {
                (None, None) => break,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (Some(x), Some(y)) => x.0 < *y.0,
            };
            if take_a {
                out.extend(a.next());
            } else {
                let (k, v) = b.next().map(|(k, v)| (*k, *v)).context("tree range")?;
                if a.peek().is_some_and(|x| x.0 == k) {
                    a.next();
                }
                if let Some(v) = v {
                    out.push((k, v));
                }
            }
        }
        Ok(out)
    }

    pub fn range(&self, lo: u128, hi: u128) -> Result<Vec<(u128, V)>> {
        self.range_limit(lo, hi, usize::MAX)
    }

    /// Extents of every committed node.
    pub fn node_extents(&self) -> Result<Vec<Extent>> {
        let mut out = Vec::new();
        if let Some(r) = self.root {
            self.walk_nodes(&r, self.height - 1, &mut out)?;
        }
        Ok(out)
    }

    fn walk_nodes(&self, c: &Child, level: u8, out: &mut Vec<Extent>) -> Result<()> {
        out.push(c.ext);
        if level > 0 {
            let n = self.node(c, level)?;
            for k in &n.kids {
                self.walk_nodes(k, level - 1, out)?;
            }
        }
        Ok(())
    }

    // ---- commit ----------------------------------------------------------

    /// Write `keys` with their values (a leaf level) or children as nodes of
    /// `level`, each within the target size, as evenly as the sizes allow.
    fn write_nodes(
        &self,
        level: u8,
        gen: u64,
        keys: &[u128],
        vals: &[V],
        kids: &[Child],
        w: &mut dyn NodeWriter,
    ) -> Result<Vec<(u128, Child)>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        // Encoded size of each entry, coded against its neighbour.
        let mut sizes = Vec::with_capacity(keys.len());
        let mut scratch = Vec::new();
        for i in 0..keys.len() {
            scratch.clear();
            put_key(&mut scratch, keys[i] - if i > 0 { keys[i - 1] } else { 0 });
            if level == 0 {
                let p = if i > 0 { vals[i - 1] } else { V::zero() };
                vals[i].put(&p, &mut scratch);
            } else {
                let p = if i > 0 { (kids[i - 1].ext.off / UNIT) as i64 } else { 0 };
                put_i(&mut scratch, (kids[i].ext.off / UNIT) as i64 - p);
                put_u(&mut scratch, kids[i].ext.len as u64);
                put_u(&mut scratch, kids[i].gen);
                put_u(&mut scratch, kids[i].count);
            }
            sizes.push(scratch.len());
        }
        let target = if level == 0 { self.leaf_target } else { self.inner_target };
        let total: usize = sizes.iter().sum();
        let pieces = total.div_ceil(target).max(1);
        let each = total.div_ceil(pieces);
        let mut out = Vec::with_capacity(pieces);
        let mut start = 0;
        while start < keys.len() {
            let mut end = start;
            let mut size = 0;
            // An inner node needs two children unless it is the last.
            while end < keys.len() && (end == start || size + sizes[end] <= each) {
                size += sizes[end];
                end += 1;
            }
            let node = Node {
                level,
                gen,
                keys: keys[start..end].to_vec(),
                vals: if level == 0 { vals[start..end].to_vec() } else { Vec::new() },
                kids: if level == 0 { Vec::new() } else { kids[start..end].to_vec() },
            };
            let ext = w.write(&envelope::wrap(self.kind, &node.encode()))?;
            let count = node.count();
            // Whatever was cached at this offset is stale.
            self.cache
                .lock()
                .map_err(|_| anyhow::anyhow!("tree cache"))?
                .remove(&ext.off);
            self.lock_fresh()?.insert(ext.off, Arc::new(node));
            out.push((keys[start], Child { ext, gen, count }));
            start = end;
        }
        Ok(out)
    }

    /// Merge `edits` into the subtree under `c`. Returns the nodes that now
    /// stand at `level` in its place: none if it is empty, itself if
    /// nothing changed, several if it split.
    fn apply(
        &self,
        c: &Child,
        level: u8,
        edits: &[(u128, Option<V>)],
        gen: u64,
        w: &mut dyn NodeWriter,
        released: &mut Vec<Extent>,
    ) -> Result<Vec<(u128, Child)>> {
        let n = self.node(c, level)?;
        if level == 0 {
            let mut keys = Vec::with_capacity(n.keys.len() + edits.len());
            let mut vals = Vec::with_capacity(n.keys.len() + edits.len());
            let mut changed = false;
            let (mut i, mut j) = (0, 0);
            while i < n.keys.len() || j < edits.len() {
                let ek = edits.get(j).map(|e| e.0);
                if ek.is_none_or(|ek| i < n.keys.len() && n.keys[i] < ek) {
                    keys.push(n.keys[i]);
                    vals.push(n.vals[i]);
                    i += 1;
                    continue;
                }
                let (k, v) = edits[j];
                let old = (i < n.keys.len() && n.keys[i] == k).then(|| n.vals[i]);
                if old.is_some() {
                    i += 1;
                }
                if old != v {
                    changed = true;
                }
                if let Some(v) = v {
                    keys.push(k);
                    vals.push(v);
                }
                j += 1;
            }
            if !changed {
                return Ok(vec![(n.keys[0], *c)]);
            }
            released.push(c.ext);
            return self.write_nodes(0, gen, &keys, &vals, &[], w);
        }
        // Edits by child: child i holds keys from its key to the next one's.
        let mut items: Vec<(u128, Child)> = Vec::with_capacity(n.kids.len() + 2);
        let mut changed = false;
        let mut j = 0;
        for i in 0..n.kids.len() {
            let end = edits[j..]
                .iter()
                .position(|e| i + 1 < n.keys.len() && e.0 >= n.keys[i + 1])
                .map_or(edits.len(), |p| j + p);
            if end == j {
                items.push((n.keys[i], n.kids[i]));
                continue;
            }
            let sub = self.apply(&n.kids[i], level - 1, &edits[j..end], gen, w, released)?;
            if sub.len() != 1 || sub[0].1 != n.kids[i] {
                changed = true;
            }
            items.extend(sub);
            j = end;
        }
        if !changed {
            return Ok(vec![(n.keys[0], *c)]);
        }
        self.rebalance(level - 1, gen, &mut items, w, released)?;
        released.push(c.ext);
        self.written(&items)?;
        let (keys, kids): (Vec<u128>, Vec<Child>) = items.into_iter().unzip();
        self.write_nodes(level, gen, &keys, &[], &kids, w)
    }

    /// Merge every node of this commit that came out smaller than a quarter
    /// of the target with a neighbour, so that deletions do not leave a
    /// trail of near-empty nodes.
    fn rebalance(
        &self,
        level: u8,
        gen: u64,
        items: &mut Vec<(u128, Child)>,
        w: &mut dyn NodeWriter,
        released: &mut Vec<Extent>,
    ) -> Result<()> {
        let target = if level == 0 { self.leaf_target } else { self.inner_target };
        let small = |c: &Child| c.gen == gen && (c.ext.len as usize) < target / 4;
        let mut i = 0;
        while items.len() > 1 && i < items.len() {
            if !small(&items[i].1) {
                i += 1;
                continue;
            }
            let (a, b) = if i + 1 < items.len() { (i, i + 1) } else { (i - 1, i) };
            let (mut keys, mut vals, mut kids) = (Vec::new(), Vec::new(), Vec::new());
            for (_, c) in &items[a..=b] {
                let n = self.node(c, level)?;
                keys.extend_from_slice(&n.keys);
                vals.extend_from_slice(&n.vals);
                kids.extend_from_slice(&n.kids);
                released.push(c.ext);
            }
            self.written(&items[a..=b])?;
            let merged = self.write_nodes(level, gen, &keys, &vals, &kids, w)?;
            let n = merged.len();
            items.splice(a..=b, merged);
            // A merge that still comes out small is left as it is.
            i = a + n;
        }
        Ok(())
    }

    /// Write the edits. `gen` is the generation of the commit; nodes it
    /// replaces go to `w.release`.
    pub fn commit(&mut self, gen: u64, w: &mut dyn NodeWriter) -> Result<()> {
        if !self.is_dirty() {
            return Ok(());
        }
        let edits: Vec<(u128, Option<V>)> = std::mem::take(&mut self.overlay).into_iter().collect();
        let mut released = Vec::new();
        let (mut items, mut level) = match self.root {
            None => {
                let (keys, vals): (Vec<u128>, Vec<V>) =
                    edits.iter().filter_map(|(k, v)| v.map(|v| (*k, v))).unzip();
                (self.write_nodes(0, gen, &keys, &vals, &[], w)?, 0u8)
            }
            Some(r) => {
                let level = self.height - 1;
                (self.apply(&r, level, &edits, gen, w, &mut released)?, level)
            }
        };
        while items.len() > 1 {
            self.written(&items)?;
            let (keys, kids): (Vec<u128>, Vec<Child>) = items.into_iter().unzip();
            level += 1;
            items = self.write_nodes(level, gen, &keys, &[], &kids, w)?;
        }
        let mut root = items.pop().map(|i| i.1);
        // A root with one child is replaced by the child.
        while let (Some(r), true) = (root, level > 0) {
            let n = self.node(&r, level)?;
            if n.kids.len() != 1 {
                break;
            }
            released.push(r.ext);
            root = Some(n.kids[0]);
            level -= 1;
        }
        self.root = root;
        self.height = if root.is_some() { level + 1 } else { 0 };
        self.len = root.map_or(0, |r| r.count);
        self.lock_fresh()?.clear();
        let mut cache = self.cache.lock().map_err(|_| anyhow::anyhow!("tree cache"))?;
        for e in released {
            cache.remove(&e.off);
            w.release(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nodes written to a scratch file so that `Source` can read them
    /// back, but only once the commit is over (`flush`), as a writer that
    /// gathers a commit's nodes into one write does: a commit must not read
    /// back from the file what it wrote itself.
    struct Mem {
        src: Arc<Source>,
        end: u64,
        live: HashMap<u64, u32>,
        held: Vec<(u64, Vec<u8>)>,
    }

    impl Mem {
        fn flush(&mut self) {
            for (off, b) in self.held.drain(..) {
                self.src.write_at(&b, off).unwrap();
            }
        }
    }

    impl NodeWriter for Mem {
        fn write(&mut self, bytes: &[u8]) -> Result<Extent> {
            let off = self.end;
            self.held.push((off, bytes.to_vec()));
            self.end += (bytes.len() as u64).div_ceil(UNIT) * UNIT;
            self.live.insert(off, bytes.len() as u32);
            Ok(Extent {
                off,
                len: bytes.len() as u32,
            })
        }
        fn release(&mut self, e: Extent) {
            assert!(self.live.remove(&e.off).is_some(), "released twice: {e:?}");
        }
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    fn check(t: &Tree<Extent>, model: &BTreeMap<u128, Extent>, mem: &Mem) {
        assert_eq!(t.len(), model.len() as u64);
        let all = t.range(0, u128::MAX).unwrap();
        let want: Vec<(u128, Extent)> = model.iter().map(|(k, v)| (*k, *v)).collect();
        assert_eq!(all, want);
        // Every live node is reachable and nothing reachable was released.
        if !t.is_dirty() {
            let mut nodes: Vec<u64> = t.node_extents().unwrap().iter().map(|e| e.off).collect();
            nodes.sort_unstable();
            let mut live: Vec<u64> = mem.live.keys().copied().collect();
            live.sort_unstable();
            assert_eq!(nodes, live, "leaked or released nodes");
        }
    }

    fn run(seed: u64, leaf: usize, inner: usize, min_height: u8) {
        let dir = std::env::temp_dir().join(format!("mosaic-tree-{}-{seed}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = Arc::new(Source::create(&dir.join("t")).unwrap());
        let mut mem = Mem {
            src: src.clone(),
            end: 0,
            live: HashMap::new(),
            held: Vec::new(),
        };
        let mut t: Tree<Extent> = Tree::empty(envelope::K_DIR_NODE, src.clone());
        t.leaf_target = leaf;
        t.inner_target = inner;
        let mut model = BTreeMap::new();
        let mut rng = Rng(seed * 7 + 3);
        let mut gen = 0;
        let mut heights = Vec::new();
        for round in 0..60 {
            // Phases of growth, churn and shrinkage.
            let (ins, del) = match round / 20 {
                0 => (300, 20),
                1 => (100, 100),
                _ => (10, 250),
            };
            for _ in 0..ins {
                // Clustered keys, as tiles are, and a few far ones.
                let k = if rng.next() % 10 == 0 {
                    rng.next() as u128 * rng.next() as u128
                } else {
                    (rng.next() % 50_000) as u128 * 1000
                };
                let v = Extent {
                    off: (rng.next() % 1_000_000) * UNIT,
                    len: (rng.next() % 70_000) as u32,
                };
                assert_eq!(t.insert(k, v).unwrap(), model.insert(k, v));
            }
            for _ in 0..del {
                if model.is_empty() {
                    break;
                }
                let lo = (rng.next() % 50_000) as u128 * 1000;
                let k = model.range(lo..).next().map(|e| *e.0).unwrap_or(*model.keys().next().unwrap());
                assert_eq!(t.remove(k).unwrap(), model.remove(&k));
            }
            // A missing key and a key removed twice.
            assert_eq!(t.remove(u128::MAX - 1).unwrap(), None);
            check(&t, &model, &mem);
            if round % 3 != 2 {
                gen += 1;
                t.commit(gen, &mut mem).unwrap();
                mem.flush();
                check(&t, &model, &mem);
                // Reopen from the root, as a reader of the file does.
                let (root, h) = t.root();
                let mut r: Tree<Extent> = Tree::open(envelope::K_DIR_NODE, src.clone(), root, h).unwrap();
                r.leaf_target = leaf;
                r.inner_target = inner;
                check(&r, &model, &mem);
                t = r;
                heights.push(h);
            }
            // Ranges and lookups against the model.
            for _ in 0..20 {
                let a = (rng.next() % 50_000) as u128 * 1000;
                let b = a + (rng.next() % 3_000_000) as u128;
                let lim = (rng.next() % 5) as usize;
                let want: Vec<_> = model.range(a..b).take(lim).map(|(k, v)| (*k, *v)).collect();
                assert_eq!(t.range_limit(a, b, lim).unwrap(), want);
                assert_eq!(t.get(a).unwrap(), model.get(&a).copied());
            }
        }
        assert!(heights.iter().any(|&h| h >= min_height), "tree never grew: {heights:?}");
        // Remove everything: the tree ends empty with no nodes.
        let keys: Vec<u128> = model.keys().copied().collect();
        for k in keys {
            t.remove(k).unwrap();
            model.remove(&k);
        }
        gen += 1;
        t.commit(gen, &mut mem).unwrap();
        mem.flush();
        assert_eq!(t.root(), (Extent::default(), 0));
        assert!(mem.live.is_empty(), "{} nodes left", mem.live.len());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tree_against_model_small_nodes() {
        for seed in 1..4 {
            run(seed, 64, 96, 3);
        }
    }

    #[test]
    fn tree_against_model_default_nodes() {
        run(9, LEAF_TARGET, INNER_TARGET, 2);
    }

    #[test]
    fn reused_space_is_detected() {
        let dir = std::env::temp_dir().join(format!("mosaic-tree-gen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = Arc::new(Source::create(&dir.join("t")).unwrap());
        let mut mem = Mem {
            src: src.clone(),
            end: 0,
            live: HashMap::new(),
            held: Vec::new(),
        };
        let mut t: Tree<Extent> = Tree::empty(envelope::K_DIR_NODE, src.clone());
        t.leaf_target = 64;
        t.inner_target = 96;
        for k in 0..500u128 {
            t.insert(k * 10, Extent { off: 0, len: 1 }).unwrap();
        }
        t.commit(1, &mut mem).unwrap();
        mem.flush();
        let (root, h) = t.root();
        assert!(h >= 2);
        // A reader holds the tree of generation 1; a node under it is
        // overwritten by a node of another generation.
        let r: Tree<Extent> = Tree::open(envelope::K_DIR_NODE, src.clone(), root, h).unwrap();
        let victim = *mem.live.keys().filter(|&&o| o != root.off).min().unwrap();
        let other = Node::<Extent> {
            level: 0,
            gen: 99,
            keys: vec![5],
            vals: vec![Extent::default()],
            kids: vec![],
        };
        src.write_at(&envelope::wrap(envelope::K_DIR_NODE, &other.encode()), victim).unwrap();
        let err = r.range(0, u128::MAX).unwrap_err().to_string();
        assert!(err.contains("reused") || err.contains("checksum") || err.contains("outside"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
