//! Machine code of plugins from earlier starts, as compiling is most of the time a start takes.
//!
//! Whoever can write such a file can run anything, so they are not in the server folder, which people copy, download and
//! unpack: they are in the cache folder of the user the server runs as, in a folder nobody else can write to. Plugins can't
//! reach it either, they only have their own folder. Files are named after the plugin's content and the exact version and
//! settings of the engine.
use sha2::{Digest, Sha256};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use wasmtime::{Engine, Module};

/// Files nobody asked for in this time are deleted.
const KEEP: Duration = Duration::from_secs(60 * 24 * 3600);

/// The folder, if there is one that belongs to this user alone.
fn folder() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Caches")
    } else {
        var("XDG_CACHE_HOME").or_else(|| Some(var("HOME")?.join(".cache")))?
    };
    let dir = base.join("gourd").join("plugins");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
        let m = dir.symlink_metadata().ok()?;
        if !m.is_dir() || m.mode() & 0o022 != 0 || m.uid() != rustix::process::geteuid().as_raw() {
            tracing::debug!("{} can be changed by others, plugins are compiled at every start", dir.display());
            return None;
        }
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The machine code of a plugin, from the cache or by `compile`, which is then remembered.
pub fn cached(engine: &Engine, wasm: &[u8], compile: impl FnOnce() -> anyhow::Result<Module>) -> anyhow::Result<Module> {
    let Some(dir) = folder() else { return compile() };
    let mut version = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut version);
    let key = Sha256::new().chain_update(version.finish().to_le_bytes()).chain_update(wasm).finalize();
    let path = dir.join(format!("{key:x}"));
    if let Some(m) = load(engine, &path) {
        return Ok(m);
    }
    let module = compile()?;
    let store = || -> anyhow::Result<()> {
        let code = module.serialize().map_err(|e| anyhow::anyhow!("{e}"))?;
        let tmp = dir.join(format!("{key:x}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, [&Sha256::digest(&code)[..], &code].concat())?;
        std::fs::rename(&tmp, &path)?;
        for f in std::fs::read_dir(&dir)?.flatten() {
            if f.metadata()?.modified()?.elapsed().is_ok_and(|t| t > KEEP) {
                std::fs::remove_file(f.path())?;
            }
        }
        Ok(())
    };
    if let Err(e) = store() {
        tracing::debug!("can't keep a compiled plugin: {e:#}");
    }
    Ok(module)
}
fn load(engine: &Engine, path: &std::path::Path) -> Option<Module> {
    let file = std::fs::read(path).ok()?;
    // half written or damaged files must not run
    let (sum, code) = file.split_at_checked(32)?;
    if Sha256::digest(code)[..] != *sum {
        return None;
    }
    // SAFETY: the bytes must come from `Module::serialize` unchanged. Only this module writes to a folder that no other user
    // and no plugin can write to, see above, and the checksum rules out damage. The engine itself checks that the code was
    // made by the same version with the same settings.
    let module = unsafe { Module::deserialize(engine, code) }.ok()?;
    if let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
    Some(module)
}
