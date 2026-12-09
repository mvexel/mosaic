//! The command line, run as a user runs it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn mosaic(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mosaic"))
        .args(args)
        .output()
        .expect("run mosaic")
}

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

/// A directory under the system temp directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("mosaic-cli-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&p).ok();
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn version() {
    let o = mosaic(&["--version"]);
    assert!(o.status.success());
    assert_eq!(
        String::from_utf8_lossy(&o.stdout).trim(),
        format!("mosaic {}", env!("CARGO_PKG_VERSION"))
    );
}

/// An extract written over the file it reads is refused, and the file
/// stays as it was.
#[test]
fn extract_refuses_its_own_input() {
    let d = Dir::new("extract-self");
    let f = d.0.join("f.mosaic");
    std::fs::copy(data("fixture.mosaic"), &f).unwrap();
    let before = std::fs::read(&f).unwrap();
    let fs = f.to_str().unwrap();
    let o = mosaic(&["extract", fs, fs, "--bbox", "-180,-90,180,90"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("is the file being read"), "{}", text(&o));
    assert_eq!(std::fs::read(&f).unwrap(), before);
}
