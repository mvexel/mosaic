//! The reader protocol: a pinned reader keeps its generation across
//! commits, a killed reader stops counting, and a second writer is refused.

use crate::store::{Extent, Store, ROOT_JOURNAL, WAY};
use crate::tile::Tile;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use xxhash_rust::xxh3::xxh3_64;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mosaic-lock-{name}-{}", std::process::id()));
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
        s.idmap_set(WAY, id * 3, Tile::new(10, ((id as u32) + round) % 13, 3)).unwrap();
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
        .map(|(e, l)| if e == head { (Extent { off: e.off, len: reader.sb.journal_used }, l) } else { (e, l) })
        .collect();
    let before = hashes(&path, &ext);
    let via_map: Vec<u64> = ext.iter().map(|(e, _)| xxh3_64(&reader.read_ext(*e).unwrap())).collect();
    assert_eq!(before, via_map);
    for r in 3..103 {
        churn(&mut w, r);
        assert_eq!(w.oldest_reader().unwrap(), Some(g));
    }
    assert_eq!(hashes(&path, &ext), before, "a pinned generation was overwritten");
    let via_map: Vec<u64> = ext.iter().map(|(e, _)| xxh3_64(&reader.read_ext(*e).unwrap())).collect();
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
    let e = Store::open(&path, true).err().expect("a second writer was let in");
    assert!(e.to_string().contains("another process"), "{e}");
    // Readers are welcome.
    let r = Store::open(&path, false).unwrap();
    drop(w);
    // Not replaced while it is read.
    let e = Store::create(&path, 65536).err().expect("a file being read was replaced");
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
        .args(["lock_tests::lock_helper", "--exact", "--nocapture", "--test-threads=1"])
        .env("MOSAIC_LOCK_HELPER", format!("{mode}|{}|{}", path.display(), ready.display()))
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
    assert!(w.readers().unwrap().iter().any(|&(rg, pid)| rg == g && pid == child.id() as u64));
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(w.oldest_reader().unwrap(), None, "a killed reader still counts");
    churn(&mut w, 4);
    drop(w);

    // A writer in another process keeps this one out.
    let (mut child, _) = helper("write", &path, &ready);
    let e = Store::open(&path, true).err().expect("a second writer was let in");
    assert!(e.to_string().contains("another process"), "{e}");
    assert!(Store::create(&path, 65536).is_err());
    child.kill().unwrap();
    child.wait().unwrap();
    let w = Store::open(&path, true).unwrap();
    drop(w);
    std::fs::remove_dir_all(&dir).ok();
}
