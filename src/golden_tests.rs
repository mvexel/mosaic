//! The golden files in `tests/data`: a format change that was not meant
//! fails here. `scripts/golden.sh` writes them again when one is meant.
//!
//! - `fixture.osm.pbf`, a small extract (OpenStreetMap data, ODbL), and
//!   `fixture.mosaic`, its build: a build must give these bytes, with any
//!   number of threads, and the file must read back to the extract.
//! - `fixture.osc.gz`, a diff of that area, and `fixture-applied.mosaic`,
//!   the file after it: it must read as `digests.txt` says, and applying the
//!   diff now must give the same elements.

use crate::apply::Applier;
use crate::build::{build, BuildOpts};
use crate::scan::{digest_mosaic, digest_pbf, Digest};
use crate::store::Store;
use crate::verify;
use std::path::{Path, PathBuf};

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

fn scratch(name: &str) -> crate::util::TestDir {
    let d = crate::util::TestDir::new(format!("mosaic-golden-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn show(d: &Digest) -> String {
    format!(
        "counts {:?} sum {:032x}{:032x}{:032x} xor {:032x}{:032x}{:032x}",
        d.count, d.sum[0], d.sum[1], d.sum[2], d.xor[0], d.xor[1], d.xor[2]
    )
}

fn expected(name: &str) -> String {
    let all = std::fs::read_to_string(data("digests.txt")).unwrap();
    all.lines()
        .find_map(|l| l.strip_prefix(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no digest of {name}"))
        .to_string()
}

/// A golden file opened from a copy: opening writes a lock file next to
/// the data file, which does not belong in the source tree.
fn open_copy(name: &str, dir: &Path, writable: bool) -> Store {
    let p = dir.join(name);
    std::fs::copy(data(name), &p).unwrap();
    Store::open(&p, writable).unwrap()
}

#[test]
fn golden_files_read_back() {
    let dir = scratch("read");
    let s = open_copy("fixture.mosaic", &dir, false);
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture"));
    let (src, _) = digest_pbf(&data("fixture.osm.pbf"), false).unwrap();
    assert_eq!(
        show(&d),
        show(&src),
        "the file does not read back to its source"
    );
    let rep = verify::verify_with(&s, 1 << 16).unwrap();
    assert_eq!(rep.errors, 0, "{:#?}", rep.messages);

    let s = open_copy("fixture-applied.mosaic", &dir, false);
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture-applied"));
    let rep = verify::verify_with(&s, 1 << 16).unwrap();
    assert_eq!(rep.errors, 0, "{:#?}", rep.messages);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn golden_build_is_byte_identical() {
    let dir = scratch("build");
    let want = std::fs::read(data("fixture.mosaic")).unwrap();
    for threads in [1, 3, 8] {
        let out = dir.join(format!("b{threads}.mosaic"));
        let opts = BuildOpts {
            part_zoom: 11,
            target_weight: 8192,
            level: 3,
            spill_batch: 4 << 20,
            buffer: 512 << 20,
            tmp: dir.to_path_buf(),
            sync: false,
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| build(&data("fixture.osm.pbf"), &out, &opts))
            .unwrap();
        let got = std::fs::read(&out).unwrap();
        assert!(
            got == want,
            "a build with {threads} threads differs from tests/data/fixture.mosaic"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn golden_diff_applies_to_the_same_elements() {
    let dir = scratch("apply");
    let mut s = open_copy("fixture.mosaic", &dir, true);
    s.sync = false;
    let changes = crate::osc::read(&data("fixture.osc.gz")).unwrap();
    Applier::new(&mut s).unwrap().apply(&changes).unwrap();
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture-applied"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Run by the next test in a child process: build or apply with the size
/// of files this process writes limited, as on a full disk (writes past
/// the limit fail with EFBIG). Exits 0 on success, 3 on an error.
#[test]
fn file_size_child() {
    let Ok(job) = std::env::var("MOSAIC_FSIZE_CHILD") else {
        return;
    };
    let mut it = job.split('|');
    let (mode, path, limit) = (
        it.next().unwrap(),
        PathBuf::from(it.next().unwrap()),
        it.next().unwrap(),
    );
    let limit: u64 = limit.parse().unwrap();
    // SAFETY: plain calls that change this process's own limits.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        let r = libc::rlimit {
            rlim_cur: limit as libc::rlim_t,
            rlim_max: limit as libc::rlim_t,
        };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &r), 0);
    }
    let r = if mode == "apply" {
        (|| {
            let mut s = Store::open(&path, true)?;
            let changes = crate::osc::read(&data("fixture.osc.gz"))?;
            Applier::new(&mut s)?.apply(&changes)?;
            anyhow::Ok(())
        })()
    } else {
        let opts = BuildOpts {
            part_zoom: 11,
            target_weight: 8192,
            level: 3,
            spill_batch: 4 << 20,
            buffer: 512 << 20,
            tmp: path.parent().unwrap().join("tmp"),
            sync: true,
        };
        std::fs::create_dir_all(&opts.tmp).unwrap();
        build(&data("fixture.osm.pbf"), &path, &opts).map(|_| ())
    };
    match r {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("file_size_child: {e:#}");
            std::process::exit(3)
        }
    }
}

/// Whether `file_size_child` succeeded.
fn with_file_size(mode: &str, path: &Path, limit: u64) -> bool {
    let st = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "golden_tests::file_size_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(
            "MOSAIC_FSIZE_CHILD",
            format!("{mode}|{}|{limit}", path.display()),
        )
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    match st.code() {
        Some(0) => true,
        Some(3) => false,
        _ => panic!("the child ended with {st}"),
    }
}

/// A disk that fills during apply leaves the file as it was: it reads as
/// before, verifies, and takes the diff once there is room. A build that
/// fails so leaves no file that opens, or the file that was there.
#[test]
fn full_disks_leave_the_old_state() {
    let dir = scratch("full");
    let p = dir.join("fixture.mosaic");
    drop(open_copy("fixture.mosaic", &dir, false));
    let len = std::fs::metadata(&p).unwrap().len();
    let mut failures = 0;
    let mut applied = false;
    for extra in [0, 4096, 20_000, 40_000, 60_000, 80_000, 1 << 20] {
        if with_file_size("apply", &p, len + extra) {
            applied = true;
            break;
        }
        failures += 1;
        let s = Store::open(&p, false).unwrap();
        let (d, _) = digest_mosaic(&s, false).unwrap();
        assert_eq!(
            show(&d),
            expected("fixture"),
            "after a failed apply with {extra} bytes of room"
        );
        let rep = verify::verify_with(&s, 1 << 16).unwrap();
        assert_eq!(rep.errors, 0, "{:#?}", rep.messages);
    }
    assert!(applied && failures >= 3, "{failures} failures");
    let s = Store::open(&p, false).unwrap();
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture-applied"));
    drop(s);

    let out = dir.join("built.mosaic");
    for limit in [20_000, 100_000, 200_000] {
        assert!(
            !with_file_size("build", &out, limit),
            "a build in {limit} bytes"
        );
        assert!(
            Store::open(&out, false).is_err(),
            "a failed build left a file that opens"
        );
    }
    assert!(with_file_size("build", &out, 1 << 30));
    assert_eq!(
        std::fs::read(&out).unwrap(),
        std::fs::read(data("fixture.mosaic")).unwrap()
    );

    // Found by review: a build over a file that was there truncated it
    // first, and a build that then failed left nothing that opens. The old
    // file now stays as it was, whatever write fails.
    let names = || {
        let mut v: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    let before = names();
    std::fs::copy(data("fixture-applied.mosaic"), &out).unwrap();
    for limit in [20_000, 100_000, 150_000, 180_000, 200_000] {
        assert!(
            !with_file_size("build", &out, limit),
            "a build in {limit} bytes"
        );
        let s = Store::open(&out, false).unwrap();
        let (d, _) = digest_mosaic(&s, false).unwrap();
        assert_eq!(
            show(&d),
            expected("fixture-applied"),
            "after a failed build in {limit} bytes"
        );
        assert_eq!(names(), before, "a failed build left a file behind");
    }
    assert!(with_file_size("build", &out, 1 << 30));
    assert_eq!(
        std::fs::read(&out).unwrap(),
        std::fs::read(data("fixture.mosaic")).unwrap()
    );
    assert_eq!(names(), before);
    std::fs::remove_dir_all(&dir).ok();
}

/// Found by fuzzing: a superblock with a block bound of 0 made apply divide
/// by zero. Each changed feature now gets a block of its own, and the
/// elements are the same.
#[test]
fn a_block_bound_of_zero_applies() {
    let dir = scratch("bound0");
    let mut s = open_copy("fixture.mosaic", &dir, true);
    s.sync = false;
    s.sb.target_weight = 0;
    let changes = crate::osc::read(&data("fixture.osc.gz")).unwrap();
    Applier::new(&mut s).unwrap().apply(&changes).unwrap();
    let (d, _) = digest_mosaic(&s, false).unwrap();
    assert_eq!(show(&d), expected("fixture-applied"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Inputs the fuzz targets `file` and `pbf` failed on
/// (fuzz/regressions), replayed as the targets run them. The child process
/// skips checksums, as the targets do, so that the damage behind them is
/// reached.
#[test]
fn fuzz_regressions() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "golden_tests::fuzz_replay_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("MOSAIC_FUZZ_REPLAY", "1")
        .env("MOSAIC_TEST_NO_SUMS", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "a fuzz regression failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn regressions(target: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/regressions")
        .join(target);
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    assert!(!v.is_empty(), "no regressions of {target}");
    v
}

/// Run by the test above in a child process: what fuzz/fuzz_targets/file.rs
/// and pbf.rs do with an input. A crash fails the parent.
#[test]
fn fuzz_replay_child() {
    use crate::osc::Change;
    if std::env::var_os("MOSAIC_FUZZ_REPLAY").is_none() {
        return;
    }
    assert!(crate::util::skip_sums());
    let dir = scratch("replay");
    let node = |id, lon, lat| Change {
        kind: 0,
        id,
        version: 9,
        lon,
        lat,
        ..Default::default()
    };
    let diff = vec![
        node(1, 100, 200),
        node(2, -1_000_000, 500_000),
        Change {
            kind: 0,
            id: 3,
            delete: true,
            version: 9,
            ..Default::default()
        },
        Change {
            kind: 1,
            id: 1,
            version: 9,
            refs: vec![1, 2, 1],
            ..Default::default()
        },
        Change {
            kind: 2,
            id: 1,
            version: 9,
            members: vec![(1, 1, "outer".into()), (0, 7, String::new())],
            ..Default::default()
        },
    ];
    for input in regressions("file") {
        eprintln!("file: {}", input.display());
        let p = dir.join("f.mosaic");
        std::fs::copy(&input, &p).unwrap();
        if let Ok(s) = Store::open(&p, false) {
            let _ = digest_mosaic(&s, false);
            let _ = verify::verify_with(&s, 1 << 20);
            let _ = s.finish_read();
        }
        let mut applied = None;
        if let Ok(mut s) = Store::open(&p, true) {
            s.sync = false;
            if let Ok(mut ap) = Applier::new(&mut s) {
                applied = Some(ap.apply(&diff).map_err(|e| format!("{e:#}")));
            }
        }
        // A commit that succeeds leaves a file that opens. Without the
        // overflow checks of the fuzz build, the second input made a
        // commit that wrote a tree node with keys that do not decode.
        if let Some(Ok(())) = &applied {
            assert!(
                Store::open(&p, false).is_ok(),
                "{}: the file does not open after a commit",
                input.display()
            );
        }
        let name = input.file_name().unwrap().to_string_lossy();
        match &*name {
            "bound-zero" => assert_eq!(applied, Some(Ok(()))),
            "merge-unchecked-neighbour" => {
                let e = applied.unwrap().unwrap_err();
                assert!(e.contains("outside the range"), "{e}");
            }
            _ => {}
        }
        std::fs::remove_file(&p).ok();
        std::fs::remove_file(dir.join("f.mosaic.lock")).ok();
    }
    // The PBF input: its header blob is damaged, so the index the build
    // makes does not open. The data blobs are read through the same guard
    // all the same, from an index made by hand: without the guard, the
    // `osmpbf` crate panics on one of them. The zlib checksums, which the
    // fuzz build does not check, are made good first.
    for input in regressions("pbf") {
        eprintln!("pbf: {}", input.display());
        let p = dir.join("f.osm.pbf");
        std::fs::write(&p, seal_zlib(&std::fs::read(&input).unwrap())).unwrap();
        let _ = crate::pbf::PbfIndex::open(&p);
        let mut blobs = Vec::new();
        let mut rd = osmpbf::BlobReader::seekable_from_path(&p).unwrap();
        while let Some(Ok((h, Some(off)))) = rd.next_header_skip_blob() {
            if h.blob_type() == osmpbf::BlobType::OsmData {
                blobs.push(off.0);
            }
        }
        let idx = crate::pbf::PbfIndex::of_blobs(&p, blobs).unwrap();
        let read = |b: &crate::pbf::Block| {
            for g in b.groups() {
                for n in g.dense_nodes() {
                    let _ = (
                        n.id(),
                        n.decimicro_lon(),
                        n.decimicro_lat(),
                        n.tags().count(),
                    );
                }
                for w in g.ways() {
                    let _ = (w.id(), w.refs().count(), w.tags().count());
                }
                for r in g.relations() {
                    for m in r.members() {
                        let _ = (m.member_id, &m.member_type, m.role());
                    }
                    let _ = (r.id(), r.tags().count());
                }
            }
            Ok(())
        };
        // One blob at a time, so that an error in one does not hide the
        // others.
        let errors: Vec<String> = (0..idx.blobs.len())
            .filter_map(|i| {
                idx.unordered(i..i + 1, read)
                    .err()
                    .map(|e| format!("{e:#}"))
            })
            .collect();
        // The input makes `osmpbf` panic only with overflow checks, as in
        // the fuzz build and in a debug build (`cargo test` without
        // `--release`); the guard turns that panic into an error.
        if cfg!(debug_assertions)
            && &*input.file_name().unwrap().to_string_lossy() == "unknown-member-type"
        {
            assert!(errors.iter().any(|e| e.contains("damaged")), "{errors:?}");
        }
        std::fs::remove_file(&p).ok();
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A PBF file with the Adler-32 checksum of every zlib stream made good:
/// built with `--cfg fuzzing`, as the fuzz targets are, `miniz_oxide`
/// does not check it, and inputs the fuzzer finds carry wrong ones.
fn seal_zlib(pbf: &[u8]) -> Vec<u8> {
    use std::io::Read;
    fn varint(b: &[u8], at: &mut usize) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let x = *b.get(*at)?;
            *at += 1;
            v |= ((x & 0x7f) as u64) << shift;
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    // The fields of one protobuf message: (field number, start, end) of
    // each length-delimited one.
    fn fields(b: &[u8]) -> Vec<(u64, usize, usize)> {
        let (mut at, mut v) = (0, Vec::new());
        while at < b.len() {
            let Some(tag) = varint(b, &mut at) else { break };
            match tag & 7 {
                0 => {
                    if varint(b, &mut at).is_none() {
                        break;
                    }
                }
                2 => {
                    let Some(n) = varint(b, &mut at) else { break };
                    let Some(end) = at.checked_add(n as usize).filter(|&e| e <= b.len()) else {
                        break;
                    };
                    v.push((tag >> 3, at, end));
                    at = end;
                }
                _ => break,
            }
        }
        v
    }
    let mut out = pbf.to_vec();
    let mut at = 0usize;
    while at + 4 <= out.len() {
        let hlen = u32::from_be_bytes(out[at..at + 4].try_into().unwrap()) as usize;
        let h = at + 4;
        let Some(header) = out.get(h..h + hlen) else {
            break;
        };
        // BlobHeader field 3: the size of the blob.
        let (mut i, mut size) = (0, None);
        while i < header.len() {
            let Some(tag) = varint(header, &mut i) else {
                break;
            };
            match tag & 7 {
                0 => {
                    let v = varint(header, &mut i);
                    if tag >> 3 == 3 {
                        size = v;
                    }
                }
                2 => {
                    let n = varint(header, &mut i).unwrap_or(u64::MAX) as usize;
                    i = i.saturating_add(n);
                }
                _ => break,
            }
        }
        let Some(size) = size else { break };
        let (b0, b1) = (h + hlen, h + hlen + size as usize);
        if b1 > out.len() {
            break;
        }
        for (field, s, e) in fields(&out[b0..b1]) {
            // Blob field 3: zlib data, a two-byte header, a deflate stream
            // and the checksum.
            let (s, e) = (b0 + s, b0 + e);
            if field != 3 || e - s < 6 {
                continue;
            }
            let mut d = flate2::read::DeflateDecoder::new(&out[s + 2..e]);
            let mut raw = Vec::new();
            if d.read_to_end(&mut raw).is_err() {
                continue;
            }
            let end = s + 2 + d.total_in() as usize;
            if end + 4 > e {
                continue;
            }
            let (mut a, mut b) = (1u32, 0u32);
            for &x in &raw {
                a = (a + x as u32) % 65521;
                b = (b + a) % 65521;
            }
            out[end..end + 4].copy_from_slice(&((b << 16) | a).to_be_bytes());
        }
        at = b1;
    }
    out
}
