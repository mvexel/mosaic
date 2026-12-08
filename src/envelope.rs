//! The envelope of every extent that is not an element block or a journal
//! segment: tree nodes and the free-space snapshot.
//!
//! ```text
//! envelope = kind:u8  flags:u8  raw_len:varint  stored_len:varint
//!            payload[stored_len]  checksum:u64
//! ```
//!
//! `flags` bit 0 says the payload is a zstd frame that inflates to
//! `raw_len` bytes; otherwise the payload is stored and `stored_len ==
//! raw_len`. The checksum is XXH3-64 of every byte before it. The extent
//! that holds an envelope may be longer than the envelope (the free list
//! is written into a reservation); the bytes after it are ignored.
//!
//! The kind is checked on read, so a pointer to the wrong extent is an
//! error, not garbage.

use crate::varint::{put_u, Rd};
use anyhow::{bail, Context, Result};
use std::borrow::Cow;
use std::cell::RefCell;
use xxhash_rust::xxh3::xxh3_64;

/// A node of the directory tree.
pub const K_DIR_NODE: u8 = 1;
/// A node of an ID map tree.
pub const K_IDMAP_NODE: u8 = 2;
/// A node of the reference tree.
pub const K_REFS_NODE: u8 = 3;
/// The free-space snapshot.
pub const K_FREE: u8 = 4;

const F_ZSTD: u8 = 1;
/// Largest payload an envelope may declare, inflated. Tables of a planet
/// file are tens of MiB; this bounds what a corrupt length can allocate.
pub const MAX_RAW: usize = 1 << 30;
/// Payloads shorter than this are stored: a zstd frame header costs more
/// than it saves.
const MIN_DEFLATE: usize = 64;

thread_local! {
    /// Envelopes are small and many; setting a compressor up costs more
    /// than deflating one of them.
    static ZSTD: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    /// The same for inflating: a tree lookup that misses the cache inflates
    /// one node, and the context cost more than the node.
    static UNZSTD: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
}

fn inflate(payload: &[u8], raw_len: usize) -> std::io::Result<Vec<u8>> {
    UNZSTD.with(|d| {
        let mut d = d.borrow_mut();
        let d = match &mut *d {
            Some(d) => d,
            none => none.insert(zstd::bulk::Decompressor::new()?),
        };
        d.decompress(payload, raw_len)
    })
}

fn deflate(raw: &[u8]) -> Option<Vec<u8>> {
    ZSTD.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            *c = zstd::bulk::Compressor::new(3).ok();
        }
        c.as_mut()?.compress(raw).ok()
    })
}

pub fn kind_name(kind: u8) -> &'static str {
    match kind {
        K_DIR_NODE => "directory node",
        K_IDMAP_NODE => "ID map node",
        K_REFS_NODE => "reference node",
        K_FREE => "free-space snapshot",
        _ => "unknown",
    }
}

/// Wrap `raw` as an envelope of `kind`, compressed when that is smaller.
pub fn wrap(kind: u8, raw: &[u8]) -> Vec<u8> {
    let packed = if raw.len() >= MIN_DEFLATE {
        deflate(raw).filter(|c| c.len() < raw.len())
    } else {
        None
    };
    let (flags, payload): (u8, &[u8]) = match &packed {
        Some(c) => (F_ZSTD, c),
        None => (0, raw),
    };
    let mut b = Vec::with_capacity(payload.len() + 20);
    b.push(kind);
    b.push(flags);
    put_u(&mut b, raw.len() as u64);
    put_u(&mut b, payload.len() as u64);
    b.extend_from_slice(payload);
    let h = xxh3_64(&b);
    b.extend_from_slice(&h.to_le_bytes());
    b
}

/// Check an envelope of `kind` and return its payload, inflated.
pub fn unwrap(kind: u8, b: &[u8]) -> Result<Cow<'_, [u8]>> {
    let name = kind_name(kind);
    if b.len() < 2 {
        bail!("{name}: truncated");
    }
    if b[0] != kind {
        bail!(
            "{name}: extent holds a {} (kind {})",
            kind_name(b[0]),
            b[0]
        );
    }
    let flags = b[1];
    if flags & !F_ZSTD != 0 {
        bail!("{name}: unknown flags {flags:#x}");
    }
    let mut rd = Rd::new(&b[2..]);
    let raw_len = rd.get_u();
    let stored_len = rd.get_u();
    if rd.err || raw_len > MAX_RAW as u64 || stored_len > MAX_RAW as u64 {
        bail!("{name}: bad header");
    }
    let (raw_len, stored_len) = (raw_len as usize, stored_len as usize);
    let start = 2 + rd.pos();
    let end = start
        .checked_add(stored_len)
        .filter(|&e| e + 8 <= b.len())
        .with_context(|| format!("{name}: payload of {stored_len} bytes outside the extent"))?;
    let stored = u64::from_le_bytes(b[end..end + 8].try_into().unwrap_or([0; 8]));
    if stored != xxh3_64(&b[..end]) {
        bail!("{name}: checksum mismatch");
    }
    let payload = &b[start..end];
    if flags & F_ZSTD == 0 {
        if stored_len != raw_len {
            bail!("{name}: stored payload of {stored_len} bytes declares {raw_len}");
        }
        return Ok(Cow::Borrowed(payload));
    }
    let raw = inflate(payload, raw_len).with_context(|| format!("{name}: inflate"))?;
    if raw.len() != raw_len {
        bail!("{name}: inflated to {} bytes, not {raw_len}", raw.len());
    }
    Ok(Cow::Owned(raw))
}

/// Bytes an envelope of a payload of `raw_len` bytes can take at most:
/// header, the payload stored, checksum.
pub fn bound(raw_len: usize) -> usize {
    2 + 10 + 10 + raw_len + 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_stored_and_compressed() {
        for raw in [vec![], vec![7u8; 10], vec![3u8; 10_000], (0..5000u32).map(|i| (i * 7919) as u8).collect()] {
            let b = wrap(K_FREE, &raw);
            assert!(b.len() <= bound(raw.len()));
            assert_eq!(unwrap(K_FREE, &b).unwrap().as_ref(), &raw[..]);
            // Trailing bytes of a reservation are ignored.
            let mut padded = b.clone();
            padded.resize(b.len() + 100, 0);
            assert_eq!(unwrap(K_FREE, &padded).unwrap().as_ref(), &raw[..]);
        }
    }

    #[test]
    fn wrong_kind_and_damage_are_errors() {
        let raw = vec![5u8; 1000];
        let b = wrap(K_DIR_NODE, &raw);
        assert!(unwrap(K_FREE, &b).is_err());
        for i in 0..b.len() {
            let mut bad = b.clone();
            bad[i] ^= 0x10;
            assert!(unwrap(K_DIR_NODE, &bad).is_err(), "flip at {i} went unnoticed");
            assert!(unwrap(K_DIR_NODE, &b[..i]).is_err());
        }
    }
}
