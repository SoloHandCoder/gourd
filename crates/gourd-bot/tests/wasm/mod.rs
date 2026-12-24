//! Building plugins for tests, and folders to put them in.
use gourd_server::Config;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub const TARGET: &str = "wasm32-unknown-unknown";

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}
pub fn scratch() -> PathBuf {
    repo().join("target/plugin-tests")
}
pub fn cargo_build(dir: &Path) {
    let out = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", TARGET])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", scratch())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    let warnings = String::from_utf8_lossy(&out.stderr).lines().filter(|l| l.starts_with("warning")).count();
    assert_eq!(warnings, 0, "{}", String::from_utf8_lossy(&out.stderr));
}
/// Builds everything once and returns the folder with the .wasm files.
pub fn built() -> Option<&'static Path> {
    static BUILT: OnceLock<Option<PathBuf>> = OnceLock::new();
    let dir = BUILT.get_or_init(|| {
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let lib = Command::new(rustc).args(["--print", "target-libdir", "--target", TARGET]).output().ok()?;
        if !Path::new(String::from_utf8_lossy(&lib.stdout).trim()).exists() {
            eprintln!("skipped, this needs: rustup target add {TARGET}");
            return None;
        }
        cargo_build(&repo().join("crates/gourd-bot/tests/plugins"));
        cargo_build(&repo().join("examples/plugins"));
        Some(scratch().join(TARGET).join("release"))
    });
    dir.as_deref()
}

/// A plugin folder of its own, deleted at the end.
pub struct Folder(pub PathBuf);
impl Folder {
    pub fn new(name: &str, plugins: &[&str]) -> Option<Self> {
        let dir = std::env::temp_dir().join(format!("gourd-plugins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = built()?;
        for p in plugins {
            std::fs::copy(from.join(format!("{p}.wasm")), dir.join(format!("{p}.wasm"))).unwrap();
        }
        Some(Self(dir))
    }
    pub fn config(&self) -> impl FnOnce(&mut Config) {
        let dir = self.0.to_string_lossy().into_owned();
        move |c| c.plugin_dir = dir
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
