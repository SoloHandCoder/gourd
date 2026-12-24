//! The Java that runs the official server: one that is installed, or Mojang's own, as the Minecraft launcher uses it.
use super::{files, stopped};
use anyhow::{Context, Result, bail, ensure};
use gourd_data::download::{Agent, fetch, json, persist};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// What the official server of this version asks for.
const MAJOR: u32 = 25;
const COMPONENT: &str = "java-runtime-epsilon";
/// Mojang's list of runtimes for all systems.
pub const MANIFEST: &str = "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";
/// Roughly, it changes a little with every update.
pub const SIZE: u64 = 116_000_000;
const PROGRAM: &str = if cfg!(windows) { "java.exe" } else { "java" };

/// The name of this system in the list, if Mojang has a Java for it.
const PLATFORM: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("windows-x64")
} else if cfg!(all(windows, target_arch = "aarch64")) {
    Some("windows-arm64")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")) {
    Some("linux")
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Some("mac-os")
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("mac-os-arm64")
} else {
    None
};

pub fn check(installed: bool) -> Result<()> {
    ensure!(installed || PLATFORM.is_some(), "Mojang offers no Java for this system. Install Java {MAJOR} and try again.");
    Ok(())
}

/// Looks for a suitable one at the usual places.
pub fn installed() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut found: Vec<PathBuf> = var("JAVA_HOME").map(|h| h.join("bin")).into_iter().collect();
    // on macOS a stand-in is always there, and opens a window that offers to install Java
    let path = std::env::var_os("PATH").unwrap_or_default();
    found.extend(std::env::split_paths(&path).filter(|p| p.is_absolute() && !(cfg!(target_os = "macos") && p == Path::new("/usr/bin"))));
    let mut inside = |folder: Option<PathBuf>, rest: &str| {
        let folders = folder.and_then(|f| fs::read_dir(f).ok()).into_iter().flatten().flatten();
        found.extend(folders.map(|f| f.path().join(rest)));
    };
    if cfg!(windows) {
        for vendor in ["Java", "Eclipse Adoptium", "Microsoft", "Zulu", "Amazon Corretto", "BellSoft"] {
            inside(var("ProgramFiles").map(|p| p.join(vendor)), "bin");
        }
        let store = "Packages/Microsoft.4297127D64EC6_8wekyb3d8bbwe/LocalCache/Local";
        for base in [var("APPDATA").map(|p| p.join(".minecraft")), var("LOCALAPPDATA").map(|p| p.join(store))] {
            inside(base.map(|b| b.join("runtime").join(COMPONENT)), &format!("{COMPONENT}/bin"));
        }
    } else if cfg!(target_os = "macos") {
        inside(Some("/Library/Java/JavaVirtualMachines".into()), "Contents/Home/bin");
        let own = var("HOME").map(|h| h.join("Library/Application Support/minecraft/runtime").join(COMPONENT));
        inside(own, &format!("{COMPONENT}/jre.bundle/Contents/Home/bin"));
    } else {
        inside(Some("/usr/lib/jvm".into()), "bin");
        inside(var("HOME").map(|h| h.join(".minecraft/runtime").join(COMPONENT)), &format!("{COMPONENT}/bin"));
    }
    found.into_iter().map(|p| p.join(PROGRAM)).filter(|p| p.is_file()).find(|p| fits(p))
}

/// Without the options that people set for other programs.
pub fn command(java: &Path) -> Command {
    let mut c = Command::new(java);
    ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS", "CLASSPATH"].iter().for_each(|k| _ = c.env_remove(k));
    c
}

fn fits(java: &Path) -> bool {
    let run = || -> Option<String> {
        let mut child = command(java).arg("-version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().ok()?;
        let began = Instant::now();
        while child.try_wait().ok()?.is_none() {
            if began.elapsed() > Duration::from_secs(10) {
                let _ = child.kill();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut said = String::new();
        child.stderr.take()?.read_to_string(&mut said).ok()?;
        Some(said)
    };
    run().is_some_and(|said| version(&said) == Some(MAJOR) && said.contains("64-Bit"))
}
/// The number in `openjdk version "25.0.1" 2025-10-21`.
fn version(said: &str) -> Option<u32> {
    let number = said.split('"').nth(1)?;
    number.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

struct Item {
    path: PathBuf,
    url: String,
    sha1: String,
    size: usize,
    executable: bool,
}

/// Puts Mojang's Java into `to` and returns the program.
pub fn download(manifest: &str, to: &Path, cancel: &AtomicBool, percent: &dyn Fn(u32)) -> Result<PathBuf> {
    let platform = PLATFORM.context("Mojang offers no Java for this system.")?;
    let https = manifest.starts_with("https:");
    let get = || -> Result<PathBuf> {
        let list = persist(https, |agent| {
            stopped(cancel)?;
            let all = json(agent, manifest)?;
            let about = &all[platform][COMPONENT][0]["manifest"];
            let (url, sha1) = (about["url"].as_str(), about["sha1"].as_str());
            let (url, sha1) = url.zip(sha1).context("Mojang doesn't list it")?;
            let mut bytes = vec![];
            fetch(agent, url, sha1, about["size"].as_u64().unwrap_or(0) as usize, &mut bytes, &|_| stopped(cancel))?;
            Ok(serde_json::from_slice::<serde_json::Value>(&bytes)?)
        })?;
        let (mut items, mut links) = (vec![], vec![]);
        for (name, about) in list["files"].as_object().context("Mojang's list can't be read")? {
            let path = Path::new(name);
            ensure!(path.components().all(|c| matches!(c, Component::Normal(_))), "Mojang's list has a strange name in it: {name}");
            let raw = &about["downloads"]["raw"];
            match about["type"].as_str() {
                Some("file") => items.push(Item {
                    path: to.join(path),
                    url: raw["url"].as_str().context("Mojang's list is incomplete")?.into(),
                    sha1: raw["sha1"].as_str().context("Mojang's list is incomplete")?.into(),
                    size: raw["size"].as_u64().context("Mojang's list is incomplete")? as usize,
                    executable: about["executable"] == true,
                }),
                Some("link") => links.push((path.to_owned(), about["target"].as_str().unwrap_or_default().to_owned())),
                _ => {}
            }
        }
        let total: usize = items.iter().map(|i| i.size).sum();
        ensure!(total > 0 && total < 1 << 30, "Mojang's list has a strange size");
        let left: Mutex<Vec<&Item>> = Mutex::new(items.iter().collect());
        let there = AtomicUsize::new(0);
        persist(https, |agent| all(agent, &left, &there, cancel, &|| percent((there.load(Relaxed) * 100 / total).min(100) as u32)))?;
        for (path, target) in links {
            link(to, &path, &target)?;
        }
        let program = items.iter().map(|i| &i.path).find(|p| p.ends_with(Path::new("bin").join(PROGRAM)));
        Ok(program.context("there is no program in it")?.clone())
    };
    let program = get().map_err(|e| match stopped(cancel) {
        Err(cancelled) => cancelled,
        Ok(()) => anyhow::anyhow!(
            "Java can't be downloaded from Mojang: {e:#}. Check the connection to the internet and try again, or install Java {MAJOR} yourself."
        ),
    })?;
    ensure!(fits(&program), "Mojang's Java doesn't run on this system. Install Java {MAJOR} and try again.");
    Ok(program)
}

/// Downloads several files at once. What is done disappears from `left`.
fn all(agent: &Agent, left: &Mutex<Vec<&Item>>, there: &AtomicUsize, cancel: &AtomicBool, tell: &dyn Fn()) -> Result<()> {
    let (running, failed) = (AtomicUsize::new(6), Mutex::new(None));
    let next = || left.lock().unwrap_or_else(|e| e.into_inner()).pop();
    std::thread::scope(|s| {
        for _ in 0..running.load(Relaxed) {
            s.spawn(|| {
                while failed.lock().is_ok_and(|f| f.is_none())
                    && let Some(item) = next()
                {
                    let last = std::cell::Cell::new(0);
                    if let Err(e) = one(agent, item, there, &last, cancel) {
                        there.fetch_sub(last.get(), Relaxed);
                        left.lock().unwrap_or_else(|e| e.into_inner()).push(item);
                        *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                    }
                }
                running.fetch_sub(1, Relaxed);
            });
        }
        while running.load(Relaxed) > 0 {
            std::thread::sleep(Duration::from_millis(50));
            tell();
        }
    });
    failed.into_inner().unwrap_or_else(|e| e.into_inner()).map_or(Ok(()), Err)
}
fn one(agent: &Agent, item: &Item, there: &AtomicUsize, last: &std::cell::Cell<usize>, cancel: &AtomicBool) -> Result<()> {
    let mut bytes = Vec::with_capacity(item.size);
    fetch(agent, &item.url, &item.sha1, item.size, &mut bytes, &|n| {
        there.fetch_add(n - last.replace(n), Relaxed);
        stopped(cancel)
    })?;
    fs::create_dir_all(item.path.parent().context("no folder")?)?;
    files::write(&item.path, &bytes)?;
    #[cfg(unix)]
    if item.executable {
        fs::set_permissions(&item.path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = item.executable;
    Ok(())
}

/// Makes a link that stays inside of `base`.
fn link(base: &Path, path: &Path, target: &str) -> Result<()> {
    let mut depth = path.components().count() as i32 - 1;
    for c in Path::new(target).components() {
        depth += match c {
            Component::Normal(_) => 1,
            Component::ParentDir => -1,
            Component::CurDir => 0,
            _ => i32::MIN / 2,
        };
        if depth < 0 {
            bail!("Mojang's list has a strange link in it: {target}");
        }
    }
    let path = base.join(path);
    fs::create_dir_all(path.parent().context("no folder")?)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let numbers = ["openjdk version \"25.0.1\" 2025-10-21\n", "java version \"1.8.0_202\"", "openjdk version \"25-ea\"", "nothing"].map(version);
        assert_eq!(numbers, [Some(25), Some(1), Some(25), None]);
    }
    #[test]
    fn links_stay_inside() {
        for bad in ["/etc/passwd", "../../x", "../a/../../x"] {
            assert!(link(Path::new("/nowhere"), Path::new("a/b"), bad).unwrap_err().to_string().contains("strange link"), "{bad}");
        }
    }
}
