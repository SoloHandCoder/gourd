//! Machine code of plugins from earlier starts, as compiling is most of the time a start takes.
//!
//! Whoever can write such a file can run anything, so they are not in the server folder, which people copy, download and
//! unpack: they are in the cache folder of the user the server runs as, in a folder nobody else can write to. Plugins can't
//! reach it either, they only have their own folder. Files are named after the plugin's content and the exact version and
//! settings of the engine.
use sha2::{Digest, Sha256};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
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
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
        let m = dir.symlink_metadata().ok()?;
        if !m.is_dir() || !own(&m) {
            tracing::debug!("{} can be changed by others, plugins are compiled at every start", dir.display());
            return None;
        }
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Is this ours, and can nobody else write to it?
#[cfg(unix)]
fn own(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.mode() & 0o022 == 0 && m.uid() == rustix::process::geteuid().as_raw()
}

/// The machine code of a plugin, from the cache or by `compile`, which is then remembered.
pub fn cached(engine: &Engine, wasm: &[u8], compile: impl FnOnce() -> anyhow::Result<Module>) -> anyhow::Result<Module> {
    match folder() {
        Some(dir) => cached_in(&dir, engine, wasm, compile),
        None => compile(),
    }
}
fn cached_in(dir: &Path, engine: &Engine, wasm: &[u8], compile: impl FnOnce() -> anyhow::Result<Module>) -> anyhow::Result<Module> {
    let mut version = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut version);
    let key = Sha256::new().chain_update(version.finish().to_le_bytes()).chain_update(wasm).finalize();
    let path = dir.join(format!("{key:x}"));
    if let Some(m) = load(engine, &path, &key) {
        return Ok(m);
    }
    let module = compile()?;
    let store = || -> anyhow::Result<()> {
        let code = module.serialize().map_err(|e| anyhow::anyhow!("{e}"))?;
        // another server, maybe in a container with the same process id, may do the same right now
        let tmp = dir.join(format!("{key:x}.{:x}.tmp", rand::random::<u64>()));
        let done = std::fs::write(&tmp, [&checksum(&key, &code)[..], &code].concat()).and_then(|_| std::fs::rename(&tmp, &path));
        if let Err(e) = done {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        for f in std::fs::read_dir(dir)?.flatten() {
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
/// Of the code and what it was made from, so that files can't be mixed up either.
fn checksum(key: &[u8], code: &[u8]) -> [u8; 32] {
    Sha256::new().chain_update(key).chain_update(code).finalize().into()
}
fn load(engine: &Engine, path: &Path, key: &[u8]) -> Option<Module> {
    let mut file = std::fs::File::open(path).ok()?;
    #[cfg(unix)]
    if !own(&file.metadata().ok()?) {
        return None;
    }
    let mut data = vec![];
    file.read_to_end(&mut data).ok()?;
    // half written or damaged files must not run
    let (sum, code) = data.split_at_checked(32)?;
    if checksum(key, code) != *sum {
        return None;
    }
    // SAFETY: the bytes must come from `Module::serialize` unchanged. Only this module writes to a folder that no other user
    // and no plugin can write to, see above, the open file belongs to this user, and the checksum rules out damage. The
    // engine itself checks that the code was made by the same version with the same settings.
    let module = unsafe { Module::deserialize(engine, code) }.ok()?;
    if let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
    Some(module)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module with nothing but a name in a custom section.
    fn wasm(name: u8) -> Vec<u8> {
        [b"\0asm\x01\0\0\0", &[0, 2, 1, name][..]].concat()
    }

    #[test]
    fn only_the_right_file_is_used() {
        let dir = std::env::temp_dir().join(format!("gourd-compiled-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut slow = wasmtime::Config::new();
        slow.consume_fuel(true);
        let (engine, other) = (Engine::default(), Engine::new(&slow).unwrap());
        // whether it had to be compiled
        let compiles = |e: &Engine, w: &[u8]| {
            let mut done = false;
            cached_in(&dir, e, w, || {
                done = true;
                Module::new(e, w).map_err(|e| anyhow::anyhow!("{e}"))
            })
            .unwrap();
            done
        };
        let files = || {
            let mut f: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().path()).collect();
            f.sort_by_key(|f| std::fs::metadata(f).unwrap().modified().unwrap());
            f
        };
        assert!(compiles(&engine, &wasm(1)) && !compiles(&engine, &wasm(1)));
        let first = files()[0].clone();
        let good = std::fs::read(&first).unwrap();
        // damaged, cut off, empty
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        for bad in [&flipped[..], &good[..good.len() / 2], &good[..32], &[]] {
            std::fs::write(&first, bad).unwrap();
            assert!(compiles(&engine, &wasm(1)) && !compiles(&engine, &wasm(1)));
        }
        // the code of another plugin under this name
        assert!(compiles(&engine, &wasm(2)));
        let second = files().into_iter().find(|f| *f != first).unwrap();
        std::fs::copy(&second, &first).unwrap();
        assert!(compiles(&engine, &wasm(1)));
        // an engine with other settings has files of its own
        assert!(compiles(&other, &wasm(1)) && !compiles(&other, &wasm(1)) && !compiles(&engine, &wasm(1)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&first, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert!(compiles(&engine, &wasm(1)));
        }
        assert_eq!(files().len(), 3, "no leftovers");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
