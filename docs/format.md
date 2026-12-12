# Mosaic file format

Implementation notes in this specification refer to the `mosaic-osm` Rust
library in this repository. The `mosaic` executable is maintained separately in
[mosaic-tool](https://github.com/mvexel/mosaic-tool).

Version of this document: 1.0. It describes format version 1.0, which is
frozen: section 9 says what a later version may change. Files of the
research prototype (magic `MOSAIC03`) are not version 1 and must be built
again from their PBF.

A Mosaic file holds one OpenStreetMap dataset: every node, way and relation
with its tags and metadata. It differs from PBF in three ways:

- Ways carry the coordinates of their nodes, and relations carry the
  coordinates of their member ways and nodes. A multipolygon or boundary
  relation also carries its assembled rings.
- Elements are stored by place, in blocks of a quadtree, so a reader can
  take one area without reading the rest.
- The file is updated in place. A diff becomes one atomic commit that
  rewrites only the blocks it touches.

### Conventions

The key words MUST, MUST NOT, SHOULD and MAY are used as in RFC 2119. A
*reader* is a program that opens a file and reads it; a *writer* is one
that creates or changes it. A rule for "the file" binds every writer: a
file that breaks it is *invalid*, and a reader that finds an invalid file
MUST report an error rather than return data from it. A reader MAY check
less than every rule; the checksums (section 4) are the checks it MUST
make.

All fixed-size integers are little-endian. A *varint* is unsigned LEB128 of
at most 10 bytes (64 bits); a longer one is invalid. A *signed varint* is a
zigzag-coded varint: `(v << 1) ^ (v >> 63)`. A *u128 varint*, used for tree
keys only, is LEB128 of at most 19 bytes. *XXH3-64* is the 64-bit XXH3 hash
with seed 0; *sum32* is its low 32 bits. A column of *deltas* stores each
value as the difference from the one before it, the first from zero.

Byte tables give offsets from the start of the structure; a field after a
varint has no fixed offset and is marked `+`.

## 1. Coordinates and tiles

Coordinates are the integers PBF and the OSM API use: longitude and latitude
in units of 10⁻⁷ degree. There is no projection and no floating point.

For tiling, a coordinate is shifted to an unsigned value:
`ux = lon + 1 800 000 000`, `uy = lat + 900 000 000`. Both fit in 32 bits.
The quadtree divides the square 2³² × 2³² of these values. The tile of a
point at zoom `z` is `(ux >> (32 − z), uy >> (32 − z))`. The deepest zoom is
16; a zoom-16 tile is 65 536 units on a side, about 730 m of latitude.

A tile is written as one 64-bit value, `z << 48 | part << 32 | x << 16 | y`.
`part` is zero for a tile; with a part number the value is the address of
one of the tile's blocks (section 2). Two zoom codes above 16 are not tiles:
31 marks a group of elements without geometry (the low 32 bits are the
element ID divided by 4096), and 30 means "no entry" in an ID map.

### Home tile

Every element has a home tile:

- a node: the zoom-16 tile that contains it;
- a way or relation: take the bounding box of its coordinates. The home zoom
  is the deepest `z ≤ 16` whose tile side, `2^(32−z)` units, is at least the
  longer side of the box. The home tile is the tile at that zoom that
  contains the south-west corner of the box;
- a way or relation without any coordinate: the group tile of its ID.

A feature therefore reaches at most one tile width east and north of its
home tile. Two properties follow, and the format depends on both:

1. *Bounded search for an area.* The features that can intersect a box are
   homed in tiles whose area, extended by one tile width east and north,
   meets the box.
2. *Bounded search for a point.* Every way or relation whose geometry
   contains a given point is homed, at each zoom, in one of four tiles: the
   tile of the point, its west neighbour, its south neighbour and its
   south-west neighbour. That is at most 68 tiles for all 17 zooms. This is
   how an update finds the ways that use a node and the relations that use a
   way, without a stored reverse index.

## 2. Blocks and the directory

A *block* holds elements. A tile that has at least one block is a *root*.
An element is stored in a block of the deepest root that is its home tile or
an ancestor of it. The world tile is the root of last resort. Group tiles
are their own roots. The *directory* lists the blocks by address: tile and
part number.

Each element has a weight that estimates its stored size (node: 8 + 6 per
tag; way: 12 + 6 per node + 4 per tag; relation: 16 + 4 per tag + 4 per
member + 4 per member vertex). The bound on a block is 65 536 by default.

The bulk build chooses roots top-down. For a tile, if the weight of
everything homed in its subtree is at most the bound, the subtree is one
block of that tile. Otherwise the elements homed exactly at the tile stay
with the tile and each child is treated in turn. The Mosaic library's build
sorts its input into partition tiles first (`build::BuildOpts::part_zoom`,
11 by default in `mosaic-tool`). It applies
the rule to each of them, and once more from the world tile to the features
homed above zoom 11. A sparse area that would fit one block of a larger
tile therefore gets a block for each zoom-11 tile that has data.

The elements homed exactly at a tile cannot be divided by place: each is
larger than half the tile. If they exceed the bound they are divided by type
and ID into several blocks of the same tile, each within the bound. This is
what happens to the large relations of the low zooms (borders, long routes)
and to very dense zoom-16 tiles. Two rules keep it simple:

- A tile with several blocks holds only elements homed exactly at it. An
  element homed below such a tile, where no deeper root exists, opens a
  block for its quadrant.
- A new element of such a tile goes to the block with the highest part
  number.

So no block is heavier than twice the bound unless it is a single element,
and a relation of a million vertices is rewritten alone, not with its
neighbours.

An update that makes a block heavier than twice the bound splits it: the
only block of a tile by the tree rule above, one of several blocks into
pieces by ID. Blocks are not merged when they shrink; an empty block is
removed.

## 3. Block encoding

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 1 | block version, 2 |
| 1 | 8 | address (section 1) |
| 9 | varint | *n*, number of frames, at most 16 |
| + | *n* × | frame header: id u8, raw_len varint, comp_len varint, sum u32 |
| + | 4 | header_sum: sum32 of every byte of the block before it |
| + | | frame data, in the order of the frame headers |

Frame data follow in header order, with nothing between them; the block
ends with the last frame. `comp_len` is the stored length of a zstd frame
that inflates to exactly `raw_len` bytes, or 0 when the frame is stored
uncompressed with length `raw_len`. Frames with no content are absent, and a
frame ID appears at most once. A reader inflates only the frames it wants.
A frame ID above 15 or a block version other than 2 makes the block
invalid.

`address` is the block's address (section 1: tile and part number). A
reader that follows a directory entry to a block checks that the block
names that address. `sum` is the low 32 bits of XXH3-64 over the frame's
stored bytes, checked whenever the frame is read; `header_sum` is the same
over every byte of the block before it. Every byte of a block is thereby
covered, and a reader that inflates two frames reads and checks only
those two.

Frame 15, the bounding boxes of the block's relations, is written first. A
reader that wants the relations of an area reads a block's header and this
frame, a few bytes per relation, and inflates the relation frames only if a
box meets the area. Every query lies under the large tiles of the low zooms;
this is what keeps it from reading their relations.

| id | Frame | Content |
|---:|-------|---------|
| 0 | strings | count; lengths; bytes. String 0 is the empty string and is not stored. Strings are ordered by use, most used first |
| 1 | tagged nodes | count; IDs; longitudes; latitudes |
| 2 | tagged node tags | tag count per node; keys; values (string numbers) |
| 3 | tagged node metadata | see below |
| 4 | untagged nodes | count; IDs; longitudes; latitudes |
| 5 | untagged node metadata | |
| 6 | ways | count; IDs; per way `node count << 1 | closed` |
| 7 | way node IDs | node IDs of all ways, concatenated |
| 8 | way coordinates | longitudes of all ways, then latitudes |
| 9 | way tags | |
| 10 | way metadata | |
| 11 | relations | count; IDs; member count per relation; member types (one byte each: 0 node, 1 way, 2 relation); member IDs; member roles (string numbers) |
| 12 | relation geometry | vertex count per member; longitudes; latitudes; per relation the ring recipe (word count, words) |
| 13 | relation tags | |
| 14 | relation metadata | |
| 15 | relation boxes | count; per relation its width plus one, or zero if it has no coordinates; then for the others height, west, south |

Within a frame each column is a run of varints. IDs, coordinates,
timestamps, changesets, user IDs and user-name string numbers are deltas
from the previous value in the column, as signed varints. Elements of one
type are in ascending ID order. Tagged nodes and untagged nodes are separate
lists.

A closed way (first node equals last, at least two nodes) stores its
repeated last node once: frames 7 and 8 hold `node count − 1` entries for it.

Metadata frames hold five columns: version, timestamp (seconds since 1970),
changeset, user ID, user name. In a file with the feature `NO_METADATA`
(section 4) the four metadata frames are absent, user names are not in the
string table, and every element has version 0 and no other metadata.

A coordinate of `−2³¹` in both columns means the node is not in the file.

### Relation geometry

Each member carries its coordinates: one vertex for a node member, the way's
vertices for a way member, nothing for a relation member or for a member
that is not in the file. Reading a relation's geometry needs no other
record. A relation that contains relations holds their IDs only.

A relation tagged `type=multipolygon` or `type=boundary` also holds a ring
recipe, so that a reader builds polygons without searching for matching way
ends:

```
recipe = rings << 1 | incomplete
         ( parts << 1 | inner   ( member << 1 | reversed ){parts} ){rings}
```

`member` is the position in the relation's member list. A ring is the
members' coordinates concatenated in the listed order, each reversed when
its flag is set, with the duplicate joining vertex dropped. `inner` is set
when every member of the ring has the role `inner`. `incomplete` is set when
some way member is in no ring. The recipe refers to members, not to
coordinates, so an update that moves a vertex rewrites the member's
coordinates and leaves the recipe valid unless the way's ends changed.

Ways are joined where their end points have the same coordinates. A ring
has at least four vertices and its first and last are equal. A shorter loop
(two ways over the same segment, a closed way of three nodes) is not a ring;
its ways are left out and `incomplete` is set. A way with a vertex whose
node is not in the file is left out as well. Nothing else is checked: rings
touch or cross if the member ways do, and which ring lies inside which is
left to the reader.

## 4. File layout

```
offset 0      superblock slot 0 (4096 bytes)
offset 4096   superblock slot 1 (4096 bytes)
offset 8192   extents
```

Everything after the superblocks is an *extent*: a run of 32-byte units
holding one block, one tree node, the free-space snapshot or a free-space
journal segment. An extent is identified by
its byte offset and byte length.

### Superblock

| Offset | Bytes | Field |
|-------:|------:|-------|
| 0 | 8 | magic `89 4D 4F 53 41 49 43 0A` (`\x89MOSAIC\n`) |
| 8 | 2 | major version, 1 |
| 10 | 2 | minor version, 0 |
| 12 | 4 | header length *h*: the bytes the checksum covers, 656 in 1.0 |
| 16 | 8 × 3 | feature bits: compat, ro_compat, incompat |
| 40 | 8 | generation |
| 48 | 8 | end of file in bytes (end of the last extent in use) |
| 56 | 8 | replication sequence number of the state the data is at, 0 if unknown (section 6) |
| 64 | 8 | replication timestamp of the data, seconds since 1970, 0 if unknown |
| 72 | 4 × 4 | bounding box of the data at build time: west, south, east, north (i32, 10⁻⁷ degree); west > east if empty |
| 88 | 8 × 3 | counts of nodes, ways, relations |
| 112 | 4 | block weight bound |
| 116 | 1 | `refs_zmax`: relations homed at this zoom or above are in the reference index; 16 means all |
| 117 | 3 | reserved, zero |
| 120 | 13 × 16 | roots: offset u64, length u32, tree height u8 (slot 0 directory tree, 1–3 ID map trees of nodes, ways and relations, 4 free-space snapshot, 5 reference tree, 6 newest free-space journal segment; the others zero) |
| 328 | 2 + 256 | replication base URL: length u16, bytes |
| 586 | 1 + 64 | program that wrote the file: length u8, bytes |
| 651 | 4 | committed bytes of the journal segment in root slot 6 (u32) |
| *h* | 8 | XXH3-64 of bytes 0 to *h* |

The rest of the 4096-byte slot is zero. A later minor version only appends
fields before the checksum and raises *h*; a reader reads the fields it
knows and checks the checksum where *h* says.

A reader takes the slot with a valid checksum and the higher generation. A
slot with a valid checksum and a major version or an incompat bit the
reader does not know means the file was written by a newer program: the
reader refuses the file rather than fall back to the other slot.

**Feature bits** follow the rule of ext4. An unknown `incompat` bit: do not
open the file. An unknown `ro_compat` bit: read, but do not write. An
unknown `compat` bit: ignore it. Every optional part of the format is one
of these bits. Version 1.0 defines one:

| Field | Bit | Name | Meaning |
|-------|----:|------|---------|
| incompat | 0 | `NO_METADATA` | no element carries metadata (section 3); a diff is applied without the version rule of section 6 |

### Envelope

Every extent other than a block or a journal segment (tree nodes, the
free-space snapshot) is an envelope:

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 1 | kind: 1 directory tree node, 2 ID map tree node, 3 reference tree node, 4 free-space snapshot |
| 1 | 1 | flags: bit 0 set when the payload is compressed; the other bits zero |
| 2 | varint | raw_len, the payload's length inflated, at most 2³⁰ |
| + | varint | stored_len, the payload's length in the file, at most 2³⁰ |
| + | stored_len | payload: a zstd frame when flags bit 0 is set, otherwise raw_len bytes |
| + | 8 | XXH3-64 of every byte of the envelope before it |

Without compression, `stored_len` equals `raw_len`. A reader checks the
kind against what the pointer it followed expects. An extent may be longer
than its envelope; the bytes after it are ignored.

### Trees

An index that changes with the data is a copy-on-write B+tree of `u128`
keys. A node is the payload of an envelope:

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 1 | level: 0 for a leaf |
| 1 | varint | generation of the commit that wrote the node |
| + | varint | *n*, number of entries |
| + | *n* u128 varints | keys, as deltas |
| + | *n* × | entries |

A leaf entry is a value, coded against the previous value of the node (the
codings follow the trees below). An inner entry is the child's offset in
units as a signed varint delta from the previous child's (the first from
zero), the child's length in bytes, its generation and the number of leaf
entries below it, each a varint. The node's bytes end with its last entry.

Level 0 is a leaf. Keys ascend strictly within a node and are LEB128
deltas from the previous key, the first from zero. In an inner node the key
of a child is a lower bound of every key below it; child *i* holds the keys
from its own key up to the key of child *i* + 1, and keys below the first
child's key belong to the first child. A reader checks that the node a
pointer leads to has the generation and level the pointer names: a node in
space that was reused since reads as an error, not as other data. The
superblock gives the root and the height (0 for an empty tree, 1 for a
single leaf); the root's own generation is not checked.

How large nodes are is the writer's choice, up to 64 KiB inflated; a larger
node makes the file invalid. The Mosaic library writes leaves of about 2 KiB and inner nodes
of about 4 KiB before compression, splits nodes that grow past that, and
merges a node that shrinks below a quarter of it with a neighbour. A commit
rewrites the leaves that change and the inner nodes on their paths, and
nothing else.

- **Directory.** One entry per block. Key: the path key of the block's tile
  (section 1's order of tiles: Morton code of the tile left-aligned to 32
  bits, or 2⁴⁰ plus the group number for a group tile) shifted left by 24,
  or'ed with the zoom code shifted left by 16, or'ed with the part number.
  Keys thereby sort parents before children, siblings in Morton order and
  the blocks of a tile by part. Value: the block's extent, as offset in
  units (delta from the previous entry, signed) and length in bytes.

- **ID maps**, one per element type: element ID to block address, as runs.
  Key: the first ID of a run. Value: a block address (below). Every ID from
  a run's key up to the next run's key maps to that block; an ID below the
  first key maps to nothing. An ID that is not in the file may map to any
  block, and a reader confirms by looking in it: a run continues across
  absent IDs, which keeps a regional file's maps small. Neighbouring runs
  name different blocks.
- **Reference tree.** A set (values are empty): one key for every member of
  every relation, present in the file or not, and one for every way node
  that is not in the file. Key: member type × 2⁶² + member ID in the high
  64 bits, referrer type × 2⁶² + referrer ID in the low 64 bits (types: 0
  node, 1 way, 2 relation). The referrers of one element are thus one key
  range. A member listed twice in a relation has one key.

A block address value is coded against the previous value of the leaf (the
first against "no entry", zoom code 30):

```
address = flags:varint  [zoom:u8]  [part:varint]  position
flags   = bit 0: zoom follows (it differs from the previous value's)
          bit 1: part follows (it is not zero)
position = spatial tile: zigzag(x − previous x)  zigzag(y − previous y)
                         (the previous x and y are 0 if it was not spatial)
           group tile:   group:varint
           no entry:     nothing
```

The reference tree exists because the point search of section 1 follows
coordinates: it cannot find the relations of a member, nor a way node that
has no coordinates in the file.

### Free space

Space is counted in units of 32 bytes from the start of the file. An extent
a commit stops using is *deferred*: it is stamped with that commit's
generation and becomes free only when no superblock or reader that can still
be in use refers to it. The state is kept as a snapshot plus a journal.

```
snapshot = end:varint  retired_below:varint
           nfree:varint  (offset delta:varint  length:varint){nfree}
           ngroups:varint  (generation:varint  n:varint  (offset delta  length){n}){ngroups}
record   = generation:varint  retired_below:varint
           nalloc:varint  (offset delta  length){nalloc}
           nfree:varint   (offset delta  length){nfree}
```

A journal segment is a 32-byte header followed by framed records:

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 1 | kind, 8 |
| 1 | 3 | zero |
| 4 | 4 | committed bytes of the previous segment, u32 |
| 8 | 8 | byte offset of the previous segment, u64; 0 if none |
| 16 | 4 | byte length of the previous segment, u32 |
| 20 | 4 | zero |
| 24 | 8 | XXH3-64 of bytes 0 to 24 |
| 32 | | records: payload length u32, payload, XXH3-64 of the length and payload |

All offsets and lengths are in units, and offsets ascend within a list,
each coded as the difference from the one before. The snapshot is the
payload of an envelope (kind 4); `end` is the end of the file it describes.
The snapshot's free extents are free; its groups are the deferred extents by
generation; deferred extents of generations below `retired_below` have
already been made free.

Journal segments are not envelopes. A segment names the segment before it,
or none for the first segment after the snapshot. The superblock names the
newest segment (root slot 6) and the bytes of it that are committed; a reader follows the segments back to the first,
then applies their records in order to the snapshot. For each record:

1. the deferred extents of generations below `retired_below` become free;
2. each allocation is taken out of the free space, or extends the end of
   the file (space between the old end and the allocation becomes free); an
   allocation of space that is neither free nor past the end makes the file
   invalid;
3. each released extent is deferred with the record's `generation`.

The end of the file after the last record must equal the superblock's file
end. A record lists, among its allocations, the segment it opened, if any.

A commit appends one record after the committed bytes of the newest
segment, or opens a new segment when the record does not fit. When the
journal would grow past twice the snapshot (the Mosaic library
also waits until it holds 1 MiB), the commit instead writes a new snapshot
that describes the state after the commit, and releases the old snapshot
and all segments. A
writer that finds deferred extents may make free those of generations no
reader uses; with no readers, everything released before the current
generation.

## 5. Commits

Nothing in use is overwritten. A commit:

1. writes each changed block to free space or to the end of the file, the
   tree nodes it rewrites side by side in one region, and then its
   free-space record or a new snapshot;
2. syncs the file;
3. writes the superblock, with the next generation, to the slot the current
   superblock does not occupy;
4. syncs again.

Extents released by a commit are deferred and become free only after
step 4, so a crash at any point leaves the previous superblock and
everything it refers to intact; the journal record is written past the
committed bytes, which the previous superblock does not cover. The record
or snapshot written in step 1 already describes the state after the commit.
Free extents are coalesced and allocated best-fit.

### Readers and the writer

A reader that opened the file at generation G keeps a consistent view for
as long as the extents of G are not reused. Extents released by commit g
were in use at generation g − 1, so the writer makes them free only when
no reader uses a generation below g. Readers say which generation they use
in a lock file next to the data file, named after it with `.lock`
appended. The name is the one the data file was opened by; a symbolic
link is not resolved. Processes that open one file by different names
use different lock files and do not see each other, so a file that is
written while it is read must be opened by one name.

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 8 | magic `MOSAICLK` |
| 8 | 4 | version, 1 |
| 12 | 4 | zero |
| 16 | 8 | device of the data file |
| 24 | 8 | inode of the data file |
| 32 | 32 | zero; the writer locks byte 32 |
| 64 | 512 × 32 | reader slots: generation u64, process ID u64, nonce u64, zero u64 |

Device and inode are those of the data file, and a header that names
another file is rewritten. All fields are read and
written as aligned 64-bit atomics through a shared mapping.

A process does not write to a lock file it cannot trust: a symbolic link,
something that is not a regular file, a file whose header is neither the
magic nor zeros and whose size is not that of a lock file, or a lock file
of another version. Reader and writer alike report an error and leave it
as it is. They do not fall back to `MOSAIC_LOCK_DIR` or to an unregistered
read, since a writer that uses the lock file would not see them. A file of
the lock file's size with a damaged header is a lock file, and is
rewritten; its slots count only while another process holds their locks.

- **Writer.** Holds a write lock on byte 32 for as long as it has the file
  open; a second writer finds it taken and is refused. It takes the lock
  before it reads the superblock. Creating a file (truncating it) is
  refused while any reader is registered.
- **Reader.** A process that reads takes a slot by write-locking the slot's
  first byte without waiting (the first slot whose lock it gets), and
  stores in the slot the oldest generation its open stores use (0: none).
  A slot counts only while its lock is held; locks go away with the
  process, so a reader that is killed stops counting at once.
- **Pinning.** Read the newest generation G; store it in the slot; read the
  newest generation again. If it is still G, every commit from then on
  sees the slot; if not, a commit may have missed it, and the reader starts
  over. The slot is written before anything but the superblock is read.
- **Retiring.** After its superblock is written, the writer reads every
  slot whose lock another process holds, and makes free the extents
  released by commits up to min(oldest generation + 1, this generation + 1)
  − 1. Opening the file for writing does the same.

Locks are open-file-description locks on Linux and POSIX record locks
elsewhere. A process keeps one descriptor of the lock file for all its
stores, because closing any descriptor drops a process's POSIX locks. The
table needs no durability: after a reboot there is no reader. The deferred
extents are part of the free space in the data file, so they survive a
restart of the writer.

When no lock file can be opened for writing next to the data file (for a
file on read-only media), `MOSAIC_LOCK_DIR` names a directory where the
lock file is `mosaic-<device>-<inode>.lock`, in hexadecimal. Failing that,
a reader is unregistered. It checks at the end of a read that the newest
generation is still the one it read, and reports an error otherwise: a
commit only reuses extents released by an earlier commit, so nothing it
read was overwritten while the generation was still the newest. A writer
needs a lock file. Network file systems are not supported.

## 6. Applying a diff

Input is an osmChange file. For each element the newest version in the file
is used. A change is applied unless the Mosaic file holds a newer version of
the element (by version, then timestamp). This is the rule of `osmium
apply-changes`.

1. **Nodes.** Look the node up through the ID map. Remove, insert or
   replace it in the block of its home tile. Record the old position of
   every node that moved or was deleted.
2. **Ways in the diff.** Coordinates of the way's nodes come from the diff,
   else from the way's previous version, else from the node's record.
3. **Ways that use a moved node.** For each old position, the candidate
   blocks are those of the roots of the 68 home tiles of section 1. Only
   frames 6 and 7 of those blocks are inflated. A way that lists a moved
   node has that coordinate replaced, and moves to another block if its
   home changed.
4. **Relations in the diff.** Member coordinates come from the diff, else
   from the relation's previous version, else from the member's record. The
   reference tree gains the members the new version adds and loses the ones
   it drops.
5. **Relations that use a changed way or node.** Found in the reference
   tree. Their member coordinates and ring recipes are rebuilt.
6. **Arrivals.** A node that is new to the file is looked up in the
   reference tree; ways that were waiting for it are patched.
7. Changed blocks are re-encoded, split if needed, and the commit of
   section 5 is made.

The commit also sets the replication fields of the superblock. When the
diff's replication state is known (its `state.txt`), they become its
sequence number and timestamp, so that a file updated from a replication
source records how far it got in the same commit as the data. Otherwise
the sequence number becomes 0, unknown, and the timestamp the later of its
old value and the newest timestamp in the diff. The base URL is kept.

## 7. Reading

- **Everything**: decode every block listed in the directory. Blocks are
  independent, so this is parallel. Order within the file is by place, not
  by ID.
- **Geometry only**: frames 1, 2, 6, 8, 9, 11, 12, 13 and 0. Untagged
  nodes, all metadata and the node IDs of ways are never inflated.
- **An area**: walk the directory from the world tile, descend into tiles
  whose extended area meets the box, and read their blocks: nodes and ways
  always, relations if a relation box meets the area.
- **One element by ID**: the ID map's run at or below the ID, then the
  block.

## 8. Limits

Of the format:

- Element IDs are at least 0 and below 2⁶². Files with negative IDs (from
  editors) cannot be stored.
- Node coordinates are within ±180° and ±90°.
- One version per element: a file holds no history.
- A tile has at most 65 536 blocks; a tree node inflates to at most
  64 KiB; a block has at most 16 frames.
- Elements without geometry are grouped 4096 IDs to a tile and are found by
  ID only.

Limits of the Mosaic library implementation, not of the format:

- Blocks are never merged. A region that loses most of its data keeps small
  blocks.
- The bulk build needs input sorted by type and ID, as planet files and
  osmium output are. It keeps the coordinates of every node, 8 bytes each,
  in a mapped temporary file, and is fast only while that file fits in
  memory: 82 GiB for a planet.

## 9. Conformance and compatibility

### What a reader must do

A reader:

- MUST refuse a file whose superblock slots both fail their checksum.
- MUST refuse a file whose chosen superblock has a magic other than
  `\x89MOSAIC\n`, a major version other than 1, or an `incompat` bit it does
  not know; and MUST NOT fall back to the other slot in that case
  (section 4).
- MUST NOT write to a file with a `ro_compat` bit it does not know.
- MUST check the checksum of every structure it reads: block header and
  each frame it inflates, envelope, journal segment header and record.
- MUST check that a block reached through the directory names the address
  of its entry, that a tree node has the kind, level and generation its
  pointer names, and that every offset and length stays within the extent
  or frame that holds it.
- MUST treat an extent that starts in the superblocks or ends past the
  superblock's end of file as invalid.
- SHOULD register in the lock file (section 5) when it can, and otherwise
  check the generation at the end of a read.

A reader MAY ignore the replication fields, the creator and the bounding
box, and MAY read frames, trees and extents in any order.

### What a writer must do

A writer:

- MUST hold the writer lock while the file is open for writing.
- MUST follow the commit order of section 5, and MUST NOT write to an
  extent that a superblock slot, or a generation a registered reader uses,
  can reach.
- MUST write every rule of sections 1 to 6 that is stated of the file:
  element order, home tiles and roots, the ID maps and the reference tree
  in step with the blocks, the counts in the superblock.
- MUST write the lowest minor version that has every field it writes, and
  set only feature bits it implements.
- MAY choose block bounds, node sizes, compression levels and where in
  the file extents go. Two files with the same elements MAY differ in
  bytes. The Mosaic library's bulk build gives the same bytes
  for the same input and options, whatever the number of threads; that is
  a property of the implementation, not of the format.

### Versions

The magic and the major version are frozen at `\x89MOSAIC\n` and 1. A
change that a reader of version 1.0 would misread needs a new major
version, and a 1.x reader refuses such a file.

A minor version MAY:

- append fields to the superblock before its checksum and raise the header
  length (section 4); a reader that does not know them reads the fields it
  knows;
- define new feature bits. Everything a minor version adds that a 1.0
  reader would misread, such as a new frame, a new envelope kind, a new
  tree or a new coding of a value, is behind an `incompat` bit; a part that
  such a reader could read but must not update is behind a `ro_compat`
  bit; a part it may ignore is behind a `compat` bit.

A minor version MUST NOT change the meaning of a field, frame, envelope
kind or coding that 1.0 defines. A file that sets no feature bit unknown
to 1.0 is readable by every 1.x reader.

### Golden files

`tests/data` holds a small extract (`fixture.osm.pbf`, OpenStreetMap data
under the ODbL), its build (`fixture.mosaic`), a diff of the same area
(`fixture.osc.gz`) and the file after the diff (`fixture-applied.mosaic`),
with the digests of their elements (`digests.txt`). A version-1 reader
MUST read both Mosaic files to those digests. They are written by
`scripts/golden.sh` and change only with a new version of this document.
