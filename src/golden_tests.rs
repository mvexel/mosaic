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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mosaic-golden-{name}-{}", std::process::id()));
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
    assert_eq!(show(&d), show(&src), "the file does not read back to its source");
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
            tmp: dir.clone(),
            sync: false,
        };
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| build(&data("fixture.osm.pbf"), &out, &opts)).unwrap();
        let got = std::fs::read(&out).unwrap();
        assert!(got == want, "a build with {threads} threads differs from tests/data/fixture.mosaic");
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
    let (mode, path, limit) = (it.next().unwrap(), PathBuf::from(it.next().unwrap()), it.next().unwrap());
    let limit: u64 = limit.parse().unwrap();
    // SAFETY: plain calls that change this process's own limits.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        let r = libc::rlimit { rlim_cur: limit as libc::rlim_t, rlim_max: limit as libc::rlim_t };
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
        .args(["golden_tests::file_size_child", "--exact", "--nocapture", "--test-threads=1"])
        .env("MOSAIC_FSIZE_CHILD", format!("{mode}|{}|{limit}", path.display()))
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
/// fails so leaves a file that does not open.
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
        assert_eq!(show(&d), expected("fixture"), "after a failed apply with {extra} bytes of room");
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
        assert!(!with_file_size("build", &out, limit), "a build in {limit} bytes");
        assert!(Store::open(&out, false).is_err(), "a failed build left a file that opens");
    }
    assert!(with_file_size("build", &out, 1 << 30));
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(data("fixture.mosaic")).unwrap());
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
