//! The reader protocol: a pinned reader keeps its generation across
//! commits, a killed reader stops counting, and a second writer is refused.

use crate::store::{Extent, Store, ROOT_JOURNAL, WAY};
use crate::tile::Tile;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use xxhash_rust::xxh3::xxh3_64;

fn scratch(name: &str) -> crate::util::TestDir {
    let dir = crate::util::TestDir::new(format!("mosaic-lock-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A commit that replaces blocks and rewrites ID map runs, so that it
/// releases extents of the previous generations.
fn churn(s: &mut Store, round: u32) {
    for i in 0..40u32 {
        let body = format!("block {round} {i} ").repeat(1 + (i + round) as usize % 40);
        let e = s.write_new(body.as_bytes(), 0).unwrap();
        if let Some(old) = s.dir.set(Tile::new(12, i, round % 5), e).unwrap() {
            s.release(old);
        }
    }
    for id in 0..3000i64 {
        s.idmap_set(WAY, id * 3, Tile::new(10, ((id as u32) + round) % 13, 3))
            .unwrap();
    }
    s.commit().unwrap();
}

/// Hashes of the bytes of the given extents, read from the file as it is
/// now.
fn hashes(path: &Path, ext: &[(Extent, &str)]) -> Vec<u64> {
    use std::os::unix::fs::FileExt;
    let f = std::fs::File::open(path).unwrap();
    ext.iter()
        .map(|(e, _)| {
            let mut b = vec![0u8; e.len as usize];
            f.read_exact_at(&mut b, e.off).unwrap();
            xxh3_64(&b)
        })
        .collect()
}

#[test]
fn pinned_reader_keeps_its_generation() {
    let dir = scratch("pin");
    let path = dir.join("t.mosaic");
    let mut w = Store::create(&path, 65536).unwrap();
    for r in 0..3 {
        churn(&mut w, r);
    }
    let reader = Store::open(&path, false).unwrap();
    let g = reader.sb.generation;
    // What the generation refers to: its extents, and of the newest journal
    // segment the committed bytes (later commits append after them).
    let head = reader.sb.root(ROOT_JOURNAL);
    let ext: Vec<(Extent, &str)> = reader
        .live_extents()
        .unwrap()
        .into_iter()
        .map(|(e, l)| {
            if e == head {
                (
                    Extent {
                        off: e.off,
                        len: reader.sb.journal_used,
                    },
                    l,
                )
            } else {
                (e, l)
            }
        })
        .collect();
    let before = hashes(&path, &ext);
    let via_map: Vec<u64> = ext
        .iter()
        .map(|(e, _)| xxh3_64(&reader.read_ext(*e).unwrap()))
        .collect();
    assert_eq!(before, via_map);
    for r in 3..103 {
        churn(&mut w, r);
        assert_eq!(w.oldest_reader().unwrap(), Some(g));
    }
    assert_eq!(
        hashes(&path, &ext),
        before,
        "a pinned generation was overwritten"
    );
    let via_map: Vec<u64> = ext
        .iter()
        .map(|(e, _)| xxh3_64(&reader.read_ext(*e).unwrap()))
        .collect();
    assert_eq!(via_map, before);
    reader.finish_read().unwrap();

    // A reader can move to the newest generation.
    let mut reader = reader;
    assert!(reader.refresh().unwrap());
    assert_eq!(reader.sb.generation, w.sb.generation);
    assert_eq!(w.oldest_reader().unwrap(), Some(w.sb.generation));
    drop(reader);
    assert_eq!(w.oldest_reader().unwrap(), None);

    // Without the reader the old generation's space is reused: the test
    // above would have noticed.
    for r in 103..110 {
        churn(&mut w, r);
    }
    assert_ne!(hashes(&path, &ext), before, "no space was reused");
    drop(w);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn one_writer_per_file() {
    let dir = scratch("writer");
    let path = dir.join("t.mosaic");
    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 0);
    let e = Store::open(&path, true)
        .err()
        .expect("a second writer was let in");
    assert!(e.to_string().contains("another process"), "{e}");
    // Readers are welcome.
    let r = Store::open(&path, false).unwrap();
    drop(w);
    // Not replaced while it is read.
    let e = Store::create(&path, 65536)
        .err()
        .expect("a file being read was replaced");
    assert!(e.to_string().contains("being read"), "{e}");
    drop(r);
    let w = Store::open(&path, true).unwrap();
    drop(w);
    std::fs::remove_dir_all(&dir).ok();
}

/// Run by the next test in a child process: open the file, say so, wait to
/// be killed.
#[test]
fn lock_helper() {
    let Ok(job) = std::env::var("MOSAIC_LOCK_HELPER") else {
        return;
    };
    let mut it = job.split('|');
    let (mode, path, ready) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
    let s = Store::open(Path::new(path), mode == "write").unwrap();
    std::fs::write(ready, s.sb.generation.to_string()).unwrap();
    std::thread::sleep(Duration::from_secs(120));
}

// The callers kill and wait for the child.
#[allow(clippy::zombie_processes)]
fn helper(mode: &str, path: &Path, ready: &Path) -> (Child, u64) {
    std::fs::remove_file(ready).ok();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "lock_tests::lock_helper",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(
            "MOSAIC_LOCK_HELPER",
            format!("{mode}|{}|{}", path.display(), ready.display()),
        )
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    loop {
        if let Ok(s) = std::fs::read_to_string(ready) {
            if let Ok(g) = s.parse() {
                return (child, g);
            }
        }
        if t0.elapsed() > Duration::from_secs(30) {
            child.kill().ok();
            child.wait().ok();
            panic!("the helper did not start");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn other_processes() {
    let dir = scratch("proc");
    let path = dir.join("t.mosaic");
    let ready = dir.join("ready");
    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 0);
    drop(w);

    // A reader in another process holds its generation until it dies.
    let (mut child, g) = helper("read", &path, &ready);
    let mut w = Store::open(&path, true).unwrap();
    assert_eq!(w.sb.generation, g);
    for r in 1..4 {
        churn(&mut w, r);
        assert_eq!(w.oldest_reader().unwrap(), Some(g));
    }
    assert!(w
        .readers()
        .unwrap()
        .iter()
        .any(|&(rg, pid)| rg == g && pid == child.id() as u64));
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(
        w.oldest_reader().unwrap(),
        None,
        "a killed reader still counts"
    );
    churn(&mut w, 4);
    drop(w);

    // A writer in another process keeps this one out.
    let (mut child, _) = helper("write", &path, &ready);
    let e = Store::open(&path, true)
        .err()
        .expect("a second writer was let in");
    assert!(e.to_string().contains("another process"), "{e}");
    assert!(Store::create(&path, 65536).is_err());
    child.kill().unwrap();
    child.wait().unwrap();
    let w = Store::open(&path, true).unwrap();
    drop(w);
    std::fs::remove_dir_all(&dir).ok();
}

/// The size of a lock file: a header of 64 bytes and 512 slots of 32.
const LOCK_SIZE: usize = 64 + 512 * 32;

/// A file of the lock file's name that is not a lock file is left as it
/// is, and the data file is not opened; a damaged lock file of the right
/// size is rewritten, and what its slots say does not count.
#[test]
fn foreign_and_stale_lock_files() {
    let dir = scratch("foreign");
    let path = dir.join("t.mosaic");
    let lock = dir.join("t.mosaic.lock");
    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 0);
    drop(w);
    let open_err =
        |writable: bool| format!("{:#}", Store::open(&path, writable).err().expect("opened"));

    // Something else of that name.
    std::fs::remove_file(&lock).unwrap();
    std::fs::write(&lock, b"my notes\n").unwrap();
    for writable in [false, true] {
        let e = open_err(writable);
        assert!(e.contains("not a Mosaic lock file"), "{e}");
    }
    assert_eq!(std::fs::read(&lock).unwrap(), b"my notes\n");

    // A symbolic link, which could name any file.
    std::fs::remove_file(&lock).unwrap();
    let target = dir.join("target");
    std::fs::write(&target, b"x").unwrap();
    std::os::unix::fs::symlink(&target, &lock).unwrap();
    for writable in [false, true] {
        let e = open_err(writable);
        assert!(e.contains("symbolic link"), "{e}");
    }
    assert_eq!(std::fs::read(&target).unwrap(), b"x");
    std::fs::remove_file(&lock).unwrap();

    // A directory.
    std::fs::create_dir(&lock).unwrap();
    for writable in [false, true] {
        assert!(Store::open(&path, writable).is_err());
    }
    std::fs::remove_dir(&lock).unwrap();

    // A lock file of another version.
    let mut v2 = vec![0u8; LOCK_SIZE];
    v2[..8].copy_from_slice(crate::lock::MAGIC);
    v2[8] = 2;
    std::fs::write(&lock, &v2).unwrap();
    for writable in [false, true] {
        let e = open_err(writable);
        assert!(e.contains("another version"), "{e}");
    }
    assert_eq!(std::fs::read(&lock).unwrap(), v2);

    // A damaged lock file: the header is rewritten, and slots that no
    // process holds do not count, whatever generation they name.
    let mut rng = crate::util::fuzz::Rng(11);
    let junk: Vec<u8> = (0..LOCK_SIZE).map(|_| rng.next() as u8).collect();
    std::fs::write(&lock, &junk).unwrap();
    let mut w = Store::open(&path, true).unwrap();
    assert_eq!(w.oldest_reader().unwrap(), None);
    assert!(w.readers().unwrap().is_empty());
    let r = Store::open(&path, false).unwrap();
    assert_eq!(w.oldest_reader().unwrap(), Some(r.sb.generation));
    churn(&mut w, 1);
    r.finish_read().unwrap();
    drop((r, w));
    assert_eq!(&std::fs::read(&lock).unwrap()[..8], crate::lock::MAGIC);

    // A lock file left from a data file that was replaced.
    std::fs::remove_file(&path).unwrap();
    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 0);
    let r = Store::open(&path, false).unwrap();
    assert_eq!(w.oldest_reader().unwrap(), Some(r.sb.generation));
    drop((r, w));
    std::fs::remove_dir_all(&dir).ok();
}

fn chmod(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Run `lock_dir_child` in a child process with `MOSAIC_LOCK_DIR` set.
fn lock_dir_child_run(mode: &str, path: &Path, ready: &Path, locks: &Path) {
    let st = Command::new(std::env::current_exe().unwrap())
        .args([
            "lock_tests::lock_dir_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(
            "MOSAIC_LOCK_CHILD",
            format!("{mode}|{}|{}", path.display(), ready.display()),
        )
        .env("MOSAIC_LOCK_DIR", locks)
        .status()
        .unwrap();
    assert!(st.success(), "the child failed in mode {mode}");
}

/// Run by the next test in a child process, with `MOSAIC_LOCK_DIR` set.
#[test]
fn lock_dir_child() {
    let Ok(job) = std::env::var("MOSAIC_LOCK_CHILD") else {
        return;
    };
    let mut it = job.split('|');
    let (mode, path, ready) = (
        it.next().unwrap(),
        Path::new(it.next().unwrap()),
        Path::new(it.next().unwrap()),
    );
    let locks = PathBuf::from(std::env::var_os("MOSAIC_LOCK_DIR").unwrap());
    if mode == "writable" {
        // The lock file is in MOSAIC_LOCK_DIR, and a reader in another
        // process that finds it there holds its generation.
        let mut w = Store::open(path, true).unwrap();
        let names: Vec<_> = std::fs::read_dir(&locks)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            names.len() == 1 && names[0].to_string_lossy().starts_with("mosaic-"),
            "{names:?}"
        );
        let (mut child, g) = helper("read", path, ready);
        churn(&mut w, 7);
        assert_eq!(w.oldest_reader().unwrap(), Some(g));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(w.oldest_reader().unwrap(), None);
    } else {
        // A MOSAIC_LOCK_DIR that cannot be written is as none.
        let r = Store::open(path, false).unwrap();
        r.finish_read().unwrap();
        let e = format!(
            "{:#}",
            Store::open(path, true)
                .err()
                .expect("a writer without a lock file")
        );
        assert!(e.contains("MOSAIC_LOCK_DIR"), "{e}");
    }
}

/// A data file in a directory that cannot be written: readers without
/// a lock file go unregistered and find out at the end whether a commit
/// was made while they read; a writer needs `MOSAIC_LOCK_DIR`.
#[test]
fn read_only_directories() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 || std::env::var_os("MOSAIC_LOCK_DIR").is_some() {
        return; // root writes anyway
    }
    let dir = scratch("rodir");
    let data = dir.join("data");
    let locks = dir.join("locks");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&locks).unwrap();
    let (path, ready) = (data.join("t.mosaic"), dir.join("ready"));
    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 0);
    drop(w);
    std::fs::remove_file(data.join("t.mosaic.lock")).unwrap();
    chmod(&data, 0o555);

    let r = Store::open(&path, false).unwrap();
    r.finish_read().unwrap();
    let e = format!(
        "{:#}",
        Store::open(&path, true)
            .err()
            .expect("a writer without a lock file")
    );
    assert!(e.contains("MOSAIC_LOCK_DIR"), "{e}");
    assert!(!data.join("t.mosaic.lock").exists());

    // A writer in another process, with MOSAIC_LOCK_DIR: the reader here
    // does not see its lock file, and finds the commit at the end.
    lock_dir_child_run("writable", &path, &ready, &locks);
    let e = format!("{:#}", r.finish_read().unwrap_err());
    assert!(e.contains("changed while it was read"), "{e}");
    drop(r);

    for e in std::fs::read_dir(&locks).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
    chmod(&locks, 0o555);
    lock_dir_child_run("readonly", &path, &ready, &locks);
    chmod(&locks, 0o755);
    chmod(&data, 0o755);
    std::fs::remove_dir_all(&dir).ok();
}

/// Names in a directory, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Found by review: `Store::create` truncated a file that was there before
/// anything was written, so a build that failed destroyed it. Now the new
/// file is written under a temporary name and the first commit renames it
/// into place; until then the old file is as it was, and a store dropped
/// before its first commit removes what it wrote.
#[test]
fn create_replaces_a_file_at_its_first_commit() {
    let dir = scratch("replace");
    let path = dir.join("t.mosaic");
    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 0);
    drop(w);
    let old = std::fs::read(&path).unwrap();

    let mut w = Store::create(&path, 65536).unwrap();
    let e = w.write_new(b"a block that is never committed", 0).unwrap();
    w.dir.set(Tile::new(12, 1, 1), e).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert_eq!(names(&dir).len(), 3, "{:?}", names(&dir));
    drop(w);
    assert_eq!(std::fs::read(&path).unwrap(), old);
    assert_eq!(names(&dir), ["t.mosaic", "t.mosaic.lock"]);

    let mut w = Store::create(&path, 65536).unwrap();
    churn(&mut w, 1);
    assert_ne!(std::fs::read(&path).unwrap(), old);
    assert_eq!(names(&dir), ["t.mosaic", "t.mosaic.lock"]);
    churn(&mut w, 2);
    let g = w.sb.generation;
    drop(w);
    assert_eq!(Store::open(&path, false).unwrap().sb.generation, g);
    std::fs::remove_dir_all(&dir).ok();
}

/// Found by review: the lock file was put next to the file a symbolic link
/// names, where version 1.0 puts it next to the name that was opened, so
/// a reader of 1.0 and a writer of this version did not see each other.
/// It is next to the name again. A file made through a link replaces the
/// file the link names, and the link stays.
#[test]
fn symbolic_links_to_data_files() {
    let dir = scratch("symlink");
    let (real, links) = (dir.join("real"), dir.join("links"));
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(&links).unwrap();
    let target = real.join("f.mosaic");
    let link = links.join("f.mosaic");
    let mut w = Store::create(&target, 65536).unwrap();
    churn(&mut w, 0);
    drop(w);
    std::fs::remove_file(real.join("f.mosaic.lock")).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let r = Store::open(&link, false).unwrap();
    assert_eq!(names(&links), ["f.mosaic", "f.mosaic.lock"]);
    assert_eq!(names(&real), ["f.mosaic"]);
    r.finish_read().unwrap();
    drop(r);

    let mut w = Store::create(&link, 65536).unwrap();
    churn(&mut w, 1);
    let g = w.sb.generation;
    drop(w);
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(names(&links), ["f.mosaic", "f.mosaic.lock"]);
    assert_eq!(names(&real), ["f.mosaic"]);
    assert_eq!(Store::open(&link, false).unwrap().sb.generation, g);
    std::fs::remove_dir_all(&dir).ok();
}
