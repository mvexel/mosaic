# Freeze the Mosaic v1 file format

> Archived implementation plan. This records the design and rollout of format
> v1; it is not the current task list or installation guide. See the
> [library guide](../README-library.md) and
> [mosaic-tool](https://github.com/mvexel/mosaic-tool) for current interfaces.

## Context

`docs/format.md` describes `MOSAIC03`, a research format that "will change,
and files are not compatible across changes". Before anyone keeps `.mosaic`
files, the format has to become a v1 with a compatibility promise. Decisions
taken with the owner:

- **Redesign first.** The three structural gaps of format.md §8 are fixed in
  v1, not bolted on later: tables rewritten whole per commit (directory, ID
  map page tables, reference tables), no way→relation reverse index (planet
  update projected at 1–2 s, 9 s max, dominated by scanning member lists),
  and no reader tracking (an open reader can have its extents reused).
- **Optional metadata** joins v1. Negative IDs and history files stay out
  (rejected at build, documented).
- No migration from `MOSAIC03`: v1 readers refuse it with "rebuild from the
  PBF". The prototype has no users who keep files.

The outcome: a spec that a second implementation could follow, a reader that
rejects what it does not understand, files that detect corruption, byte-
reproducible builds, and commits whose cost follows the diff, not the file.

## Design

### A. Versioning and the superblock

Superblock slot stays 4096 bytes, two slots. New fixed header:

| Field | Notes |
|---|---|
| magic `\x89MOSAIC\r\n` (8) | high byte and CRLF catch text-mode mangling, like PNG |
| major u16, minor u16 | v1.0; major bump = incompatible |
| header length u32 | bytes covered by the checksum; fields only ever appended |
| features: compat, ro_compat, incompat (u64 each) | ext4 rule: unknown incompat bit → refuse to open; unknown ro_compat bit → open read-only; unknown compat → ignore |
| generation, file_end | as now |
| replication: seq i64, timestamp i64, base URL (len-prefixed, ≤ 256 B) | the URL is what lets a regional file be updated without guessing the source |
| data bbox (4 × i32) | for `info` and for writing PBF headers |
| roots: one entry per tree (see B) | extent + tree height |
| counts ×3, block weight bound, index zoom (see C) | |
| creator string (len-prefixed, ≤ 64 B) | e.g. `mosaic 1.0.0`; no wall-clock time, so builds stay reproducible |
| XXH3-64 over the header | |

v1.0 defines one incompat feature bit, `NO_METADATA` (file-level: the
metadata frames 3, 5, 10, 14 are absent and export writes no `Info`).
Everything that is later optional must come in through these bits.

Code: `Super::to_bytes`/`from_bytes` and `MAGIC` in `src/store.rs`;
`pbf.rs:74` already reads replication seq/ts, extend it to the base URL and
bbox.

### B. Checksums on every extent

- **Blocks** (`block.rs`, `BLOCK_VERSION` → 2): the header gains the block's
  own address (tile u64, catches misdirected writes) and, per frame, a u32
  (low half of XXH3-64 of the stored frame bytes), plus a u32 over the header
  itself. Per-frame rather than per-block, so a geometry-only read or an
  extract still touches only the frames it inflates. Cost ≈ 4 B × ~10 frames
  × 124k blocks ≈ 5 MB on California's 2.2 GB (0.2%). `Decoder::header`
  verifies the header; each frame is verified when inflated.
- **Everything else** (tree nodes, ID map pages, free space structures): one
  envelope, `kind:u8, len, payload, xxh3_64(kind..payload)`, replacing the
  bare `read_table`/`table_bytes` format.
- A checksum failure is an error naming the extent. `verify` checks every
  extent without decoding semantics, so a full integrity check no longer
  needs 13.5 GiB.

### C. Structural redesign (directory, tables, reverse index, readers)

Goal: metadata bytes per commit follow the change. Today a planet-minute
commit would rewrite about 30 MiB of tables (directory ~10, relation table
~18, ID map page table ~3, free list). Target: 2–3 MiB.

**C1. One copy-on-write B+tree** (new `src/tree.rs`), used for every index.

- Node: `kind:u8 (leaf/interior, zstd flag), level:u8, gen:varint,
  count:varint, body`, in the extent envelope of B. Keys are u128, delta
  coded. Interior entries: separator, child extent, child generation (a
  reader detects a node that was reused under it, as btrfs does).
- Node size is the writer's choice (default 2 KiB leaves, 4 KiB interior);
  readers accept nodes up to 64 KiB. The spec fixes the encoding, not the
  tuning.
- Commit: each tree has an in-memory overlay `BTreeMap<u128, Option<V>>`;
  `Tree::commit` merges it in one batched recursive pass. It splits and
  merges leaves, leaves unchanged leaves alone, writes the paths of changed
  leaves and releases what they replace. The build loads trees bottom-up
  through `Store::append_all`, so leaves sit in key order.
- `Store::open` reads only the superblock; nodes load lazily into a cache
  keyed by offset. That also removes the prototype's 2 GiB of planet
  directory held in memory.

Five trees, each with its root in the superblock:

| Tree | Key | Value | Replaces |
|---|---|---|---|
| Directory | `path_key<<21 \| z<<16 \| part` (today's `dir_key` order) | extent | `Directory`'s maps, chunks, `encode_chunk`/`load_chunk` |
| ID map ×3 | run start ID | block address | `Page`, the page tables, `IdMap.pages` |
| Refs | (member type, member ID), (referrer type, referrer ID) | none | `relrel` and `dangling` |

The ID maps become trees of runs rather than trees of pages: a planet node
page averages 26 KiB and is rewritten whenever one of its runs changes (also
on block splits, `Page::remap_runs`); a 2 KiB leaf is not. The rule "an
absent ID may map to any block" stays, so runs still continue across gaps.
`Directory::{get, parts, part_count, is_root, root_of, has_roots_below}`
become range queries over overlay plus tree.

**C2. Reverse index: the refs tree.** It holds every member of every relation
(node, way and relation members, present or not; planet ~178 M entries), and
every way→node reference whose node is not in the file.

- `parents_of(c)` and `referrers_of(id)` become range scans on it.
- `patch_rels` (`apply.rs:829`) looks up the relations of each ID in
  `geom_nodes`/`geom_ways` in the tree instead of inflating frame 11 of every
  block around the change. That removes the scan that dominates the planet
  update projection.
- Membership is maintained only where it changes: `apply_rel` and relation
  deletes, through the sorted set difference of old and new members.
  `patch_rel` (geometry only) no longer goes through `unlink_rel`/`store_rel`
  (`apply.rs:651`, `666`), which today remove and reinsert every member.
- The build emits all member pairs through `spill.rs` and sorts them
  externally (~2.8 GB of pairs on a planet).
- Expected size about 6 B per entry: 1–1.5 GiB on a planet, ~0.8% of the
  file. Gate: measured on the United States in phase 4. If it is too large,
  the superblock field `refs_zmax` (frozen now, value 16 = everything indexed)
  limits the index to relations homed at z ≤ `refs_zmax`, and apply searches
  spatially below that.

**C3. Free space as a journal**, ZFS space-map style, because a free list
inside the COW tree would change with its own allocations.

- On disk: a snapshot extent plus a chain of ~64 KiB journal segments; the
  superblock holds (snapshot, head segment, committed length).
- Each commit appends one record (allocations, and frees stamped with this
  commit's generation) beyond the committed length. Nothing the current
  superblock references is overwritten.
- When the journal exceeds twice the snapshot, a new snapshot is written.
- `Allocator` keeps `free`/`by_len`, and `pending` becomes
  `deferred: BTreeMap<gen, Vec<extent>>`. `serialize`/`load`/`apply_pending`
  become `replay` and `retire(min_gen)`. A minute writes 10–20 KiB.

**C4. Readers**, LMDB style. A sidecar `<file>.lock`, mapped shared: a header
(magic, device and inode of the data file) and 512 slots `{gen, pid, nonce}`.

- Each reading process holds a byte-range lock on its slot (`F_OFD_SETLK` on
  Linux, `F_SETLK` on macOS, with one process-wide handle because macOS
  drops POSIX locks when any descriptor of the file closes). A
  per-process registry publishes the oldest generation its readers use.
- Pinning: read generation G, store it in the slot, re-read the superblock,
  retry if G is no longer the newest.
- The writer holds an exclusive lock on the header byte, which also stops a
  second writer (nothing does today). After each commit it clears slots
  whose lock nobody holds and calls `retire(min(live generations))`.
  Truncating the file counts as reuse.
- Deferred frees live in the data file (journal), so they survive writer
  restarts and crashes; the slot table is volatile, which is correct after
  a reboot. A slow reader makes the file grow and never blocks the writer.
- Without a writable lock file (read-only media): `MOSAIC_LOCK_DIR`, else
  optimistic reads that check the generation at the end of a query. The
  child-generation field and checksums turn a reused node into an error,
  never wrong data. Network filesystems are unsupported.
- `Store::refresh()` moves a reader to the newest generation.

### D. Deterministic builds

Two builds of one input differ by a few KB today. Likely causes, to be
confirmed by building twice with different `--jobs` and diffing:

- The string table orders local strings by use count, tied by the batch's
  global string number (`block.rs:255`), which depends on the order in which
  spill chunks were loaded. Tie-break by the string bytes.
- A partition's spill chunks are listed in write order across threads
  (`spill.rs`, `take_index`): sort each partition's chunk list by a stable
  key (source blob, then sequence) before loading.
- `sort_unstable_by_key(|i| (i.key, i.z))` in `build.rs:451` leaves ties in
  input order: extend the key with (type, ID).

Blocks are already appended in a fixed order (`util::in_order`), and zstd is
deterministic for the same input and level. Add a test that builds the
fixture with `--jobs 1` and `--jobs 8` and compares bytes.

### E. Data model and limits, written down

The spec states every limit as a rule a reader can check: IDs 0 ≤ id < 2⁶³
(negative IDs rejected at build with a clear message), coordinates within
±180°/±90°, `−2³¹` as "not in the file", varints at most 64 bits, extent
length < 2³², at most 65,536 blocks per tile, timestamps as 64-bit seconds.
Elements with `visible=false` (history files) are rejected.

### F. Spec and conformance

- Rewrite `docs/format.md` as the v1 spec: MUST/SHOULD language, the
  compatibility policy (what a minor version may add), every byte layout as a
  table, and the protocol of commits and readers. The prototype's algorithm
  notes (how the build picks roots) move to a separate implementation note;
  a different builder producing a valid file is allowed.
- Golden files in `tests/data/`: a small fixture built to v1 (`.mosaic`), its
  source PBF, and its expected digest. A test decodes it and checks the
  digest, so any accidental format change fails CI.
- `cargo fuzz` targets for block decode, tree-node decode and superblock
  parse: they must return errors, never panic. Remove `unwrap`/`expect` from
  those paths.

## Phases

Each phase lands with `cargo test` green and the crash test passing, and
then passes `scripts/phase-test.sh` on the United States on x1 before it is
committed:

```
phase-test.sh <previous phase's mosaic> <new mosaic> \
  ~/cosmo-stress/data/us-261130.osm.pbf ~/cosmo-stress/data/poly/us.poly \
  ~/mosaic-work/diffs/hour <work dir>
```

The script builds the US with both binaries and checks the new one:
- a rebuild with 4 threads must give identical bytes
- `verify`, and `check` against the source
- three extracts against osmium's
- 24 hourly diffs through `regional-apply`, then `check` against `osmium
  apply-changes` and the extracts again

It also compares the two binaries on size, build, decode and extract time,
and bytes and time per commit. The numbers go into the commit message.
`verify` holds every node in memory and does not fit in x1's 30 GiB on the
US (in phase 1 either), so until its rewrite in phase 6 it also runs on
California, before and after the same diffs.

Status:
- Phase 1: done, `635fcb1`.
- Phase 2: done, `bc2b7ea`. US per-commit metadata other than ID maps
  went from 9.9 MB to 1.9 MB (median of 24 hourly diffs), and commit
  time from 96 ms to 35 ms.
- Phase 3: done. On the US, unchanged against phase 2: file size, scan
  and extract times, per-commit bytes (1.85 MiB of metadata) and commit
  time (31 ms). Crash test: four scenarios (fresh journal, append, segment
  rollover, condense), every write a crash point, all recovered.
- Phase 4: done. The gate on the US (24 hourly diffs against phase 3):
  metadata per commit 2.5 MiB to 0.64 MiB (ID map 679 to 141 KiB, the
  rest 1854 to 496 KiB), relation step 58 to 40 ms, commit 28 to 22 ms,
  wall per diff 0.37 to 0.34 s; the file 1.2% larger (ID map trees
  1.21 GiB against 1.00 GiB of pages), build 317 to 334 s. The reference
  tree holds 14.6 M entries in 40 MiB (2.8 bytes each), so `refs_zmax`
  stays 16: every relation is indexed. Leaf targets of 1, 2 and 4 KiB give
  ID map and other metadata per commit of 90 + 409, 141 + 496 and
  229 + 687 KiB and files of 21.17, 21.00 and 20.94 GiB, at the same
  speed: the defaults stay 2 KiB leaves and 4 KiB inner nodes.
- Phase 5: done. On the US against phase 4: the same blocks, file size
  and bytes per commit; scans and extracts unchanged; commit 18 to 21 ms
  (the lock file is read at every commit). On California an export that ran
  while 24 diffs were applied returned the data from before them, verify
  was consistent before and after, and the reader's slot was gone at the
  end. Reader test: a reader pinned across 100 commits reads the same
  extents; a killed reader stops counting; a second writer is refused.
- Phase 6: done; format 1.0 is frozen. `docs/format.md` states reader and
  writer requirements, gives byte tables for every structure and the
  compatibility policy. Golden files in `tests/data` (an extract, its
  build, a diff and the file after it): builds on 1, 3 and 8 threads give
  the same bytes, on macOS and on Linux. Damaged-input tests for blocks,
  superblocks, tree nodes, envelopes, free-space records and whole files
  (in the test suite; cargo-fuzz is not installed). `verify` runs over
  ranges of IDs: on the US it passes before and after the diffs and its
  heap stays within `--memory` from 2 GiB up (2.2 GiB at 2, 3.4 at 4; the
  floor is about 1.3 GiB, the member keys), where it ran out of memory
  before. US against phase 5: blocks, file and bytes per commit unchanged.
  Evidence on California: export, check and extracts identical; the crash
  test left every one of 26 writes recoverable; after a week of hourly
  and minutely diffs (1577 commits) `check` matches osmium and the file is
  1.1% larger than a fresh build of the same data.

1. Superblock v1, feature bits, extent envelope, block v2 with checksums,
   `NO_METADATA`, limits enforced at build. Determinism fixes and the
   double-build test.
2. `src/tree.rs` with a property test against a `BTreeMap` model (splits,
   merges, underflow, random batches), in the style of `apply_tests.rs`.
   Directory on the tree; lazy `Store::open`.
3. Free-space journal (C3). Commit writes all of its nodes in one contiguous
   allocation. Crash test extended to journal rollover and condense.
4. ID maps as run trees; the refs tree replacing `relrel`/`dangling`;
   `patch_rels` on the index; membership maintained by set difference.
   **Gate:** on the United States, measure the refs tree's size, the
   relation-step time against today's scan, and metadata bytes per commit for
   leaf sizes 1, 2 and 4 KiB. Settle `refs_zmax` and the default node sizes
   here; they are the last open format choices.
5. Reader protocol (C4): lock file, pinning, deferred reuse, writer lock.
6. Spec rewrite, golden files, fuzz targets, `verify` rewritten as an extent
   walk plus the semantic checks (refs tree against the relations, ID maps
   against the blocks), evidence re-run. Then the magic and major version
   are frozen at 1.0.

`verify` (`src/verify.rs`) and `stats` follow each phase. Per-tree counters
replace `Store::written[2]`, so `apply --stats` reports metadata bytes per
tree.

## Verification

- `cargo test`, including `apply_tests.rs` (random diffs against an in-memory
  model after every commit), the new double-build byte test and the golden
  file test.
- `scripts/crash-test.sh`: every write of a commit killed, the file holds the
  old or the new state. It must now also cover tree-node writes and the
  reader-protocol writes.
- Reader test: a reader pinned at generation G across 100 commits keeps the
  same digest; `kill -9` of a reader frees its slot at the next commit; a
  second writer is refused.
- On California (`scripts/evidence.sh ca extracts crash week`): `osmium diff`
  round trip, `mosaic check` after the week of diffs against `osmium
  apply-changes`, the three extracts identical to osmium's.
- Numbers to compare with the report: file size (must stay well under 2× the
  PBF; expect a small rise from checksums and the index), bytes written per
  commit and the split between blocks and tables (United States hourly: 9.7
  MiB of tables today; target metadata ≤ 20% of block bytes), time in the
  relation step (US median 0.056 s, max 0.617 s today), full-decode time
  (checksums must not cost more than a few percent), bytes read by the city
  extract with a cold lazy directory (39–41 MiB today), and a full scan after
  the week of updates, when tree leaves are no longer contiguous.
- The large runs (United States) need x1 (Linux, GNU time, taskset); the
  California stages fit on this Mac.
