//! Installing and updating, always inside the folder of the launcher.
use crate::process;
use crate::release::{Asset, Release, Source, launcher_asset, megabytes, server_asset};
use crate::settings::{self, Settings};
use anyhow::{Context, Result, anyhow, bail, ensure};
use semver::Version;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const SERVER: &str = if cfg!(windows) { "gourd.exe" } else { "gourd" };
const LAUNCHER: &str = if cfg!(windows) { "gourd-launcher.exe" } else { "gourd-launcher" };
/// The server that is being replaced, until the new one is in place.
const BACKUP: &str = if cfg!(windows) { "gourd-old.exe" } else { "gourd-old" };
/// Downloads go here and it is deleted afterwards. It is next to the server so that files can be moved in one step.
const WORK: &str = "gourd-download";
/// The server keeps what it makes of Mojang's files here.
const DATA: &str = "minecraft-data";
const MAX_UNPACKED: u64 = 600 << 20;

/// The folder that everything is installed into.
#[derive(Clone, Debug)]
pub struct Folder {
    pub path: PathBuf,
    /// The launcher's own file.
    pub launcher: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Installed {
    No,
    Yes(Version),
    /// There is a server file, but it doesn't run.
    Broken,
}

/// What to do next. Every variant is one question to the user.
#[derive(Clone, Debug)]
pub enum Next {
    /// First run.
    Install { release: Release, other_files: Vec<String> },
    /// `server` and `launcher` say which of the two are out of date. `from` is `None` if the installed server doesn't run.
    Update { release: Release, from: Option<Version>, server: bool, launcher: bool },
    /// Installed. `note` says why there was no update check, or what else is worth knowing.
    Run { version: Version, note: Option<String> },
    /// Nothing can be done until the user has fixed this.
    Stuck(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Download,
    Verify,
    /// Minecraft's own files, which the server downloads from Mojang and prepares.
    Files,
    Place,
    Settings,
    Launcher,
}

impl Folder {
    /// The folder of the running launcher, or `path`.
    pub fn new(path: Option<PathBuf>) -> Result<Self> {
        let launcher = std::env::current_exe().context("The launcher can't find its own folder.")?;
        let path = match path {
            Some(p) => std::path::absolute(p)?,
            None => launcher.parent().context("The launcher can't find its own folder.")?.to_owned(),
        };
        ensure!(path.is_dir(), "{} is not a folder.", path.display());
        Ok(Self { path, launcher })
    }
    pub fn server(&self) -> PathBuf {
        self.path.join(SERVER)
    }
    fn backup(&self) -> PathBuf {
        self.path.join(BACKUP)
    }
    /// Starts the launcher that an update has put in place, the same way as this one. This one has to end then.
    pub fn restart_launcher(&self) -> Result<()> {
        let mut new = std::process::Command::new(&self.launcher);
        process::spawn(new.args(std::env::args_os().skip(1)))?;
        Ok(())
    }
    fn old_launcher(&self) -> PathBuf {
        let mut name = self.launcher.file_name().unwrap_or_default().to_owned();
        name.push(".old");
        self.launcher.with_file_name(name)
    }

    /// Repairs what an update that was cut off (power loss, crash) left behind.
    pub fn recover(&self) {
        // Windows can't delete a running program, so this is left to the next start. After a restart the old launcher
        // may take a moment to end.
        let old = self.old_launcher();
        if fs::remove_file(&old).is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound) {
            std::thread::spawn(move || {
                (0..50).any(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    fs::remove_file(&old).is_ok()
                })
            });
        }
        // the old server is also left over if it couldn't be put back, or not be deleted because it still ran
        let interrupted = self.path.join(WORK).is_dir() || self.backup().is_file();
        // if this fails, another launcher is at work here
        let Some(_work) = interrupted.then(|| Work::begin(self)).and_then(Result::ok) else { return };
        if !self.backup().is_file() || self.is_running() {
            return;
        }
        // the new server may have been put in place without ever proving that it works
        let works = |server: &Path| process::output(server, &self.path, &["init"]).is_ok();
        if self.server().is_file() && works(&self.server()) {
            let _ = fs::remove_file(self.backup());
        } else if !self.server().is_file() || works(&self.backup()) {
            let _ = rename(&self.backup(), &self.server());
        }
    }

    pub fn installed(&self) -> Installed {
        if !self.server().exists() {
            return Installed::No;
        }
        version_of(&self.server(), &self.path).map_or(Installed::Broken, Installed::Yes)
    }

    /// True if a server has this folder's world open.
    pub fn is_running(&self) -> bool {
        let world = Settings::load(&self.path).unwrap_or_default().world_dir;
        let lock = File::options().write(true).open(self.path.join(world).join("session.lock"));
        lock.is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)))
    }

    /// Files that have nothing to do with Gourd.
    fn other_files(&self) -> Vec<String> {
        let ours = |name: &str| {
            let known = [SERVER, BACKUP, WORK, DATA, settings::FILE, "plugins", "world", "ops.json", "whitelist.json", "desktop.ini", "Thumbs.db"];
            known.contains(&name) || name.starts_with('.') || name.starts_with("gourd-launcher") || name.starts_with("banned-")
        };
        let names = fs::read_dir(&self.path).into_iter().flatten().flatten();
        let names = names.filter(|e| e.path() != self.launcher).map(|e| e.file_name().to_string_lossy().into_owned());
        let mut names: Vec<String> = names.filter(|n| !ours(n)).collect();
        names.sort();
        names
    }

    fn check_writable(&self) -> Result<()> {
        let probe = self.path.join(".gourd-test");
        fs::write(&probe, "").and_then(|_| fs::remove_file(&probe)).map_err(|e| {
            anyhow!(
                "Nothing can be saved in {}. Move the launcher to a folder of your own, for example one in your documents. ({e})",
                self.path.display()
            )
        })
    }

    /// Compares what is installed with the newest release.
    pub fn next(&self, installed: &Installed, source: &Source) -> Next {
        self.try_next(installed, source).unwrap_or_else(|e| Next::Stuck(crate::plain(&e)))
    }
    fn try_next(&self, installed: &Installed, source: &Source) -> Result<Next> {
        ensure!(
            !self.server().is_dir(),
            "There is a folder called {SERVER} here, where the server has to go. Move the launcher to a new, empty folder."
        );
        let version = match installed {
            Installed::No => {
                self.check_writable()?;
                let release = source.latest()?;
                find(&release, &server_asset())?;
                return Ok(Next::Install { release, other_files: self.other_files() });
            }
            Installed::Broken => {
                self.check_writable().context("The installed server doesn't work.")?;
                let release =
                    source.latest().map_err(|e| anyhow!("The server in this folder doesn't work, and a new one can't be downloaded. {e}"))?;
                return Ok(Next::Update { release, from: None, server: true, launcher: false });
            }
            Installed::Yes(v) => v.clone(),
        };
        let run = |note: Option<String>| Ok(Next::Run { version: version.clone(), note });
        let release = match source.latest() {
            Ok(r) => r,
            Err(e) => return run(Some(format!("Couldn't look for updates. {}", crate::plain(&e)))),
        };
        let own = Version::parse(env!("CARGO_PKG_VERSION"))?;
        let server = release.version > version;
        // the file is newer than the running launcher after an update, until the next start
        let outdated = || release.version > own && version_of(&self.launcher, &self.path).map_or(true, |v| release.version > v);
        let launcher = release.asset(&launcher_asset()).is_some() && outdated();
        if !server && !launcher {
            return run(None);
        }
        let new = &release.version;
        if server && find(&release, &server_asset()).is_err() {
            return run(Some(format!("Version {new} is out, but not for this system.")));
        }
        if self.is_running() {
            return run(Some(format!("Version {new} is out. Stop the server that is running in this folder to update.")));
        }
        if let Err(e) = self.check_writable() {
            return run(Some(format!("Version {new} is out, but can't be installed. {e}")));
        }
        Ok(Next::Update { release, from: Some(version), server, launcher })
    }
}

fn find<'a>(release: &'a Release, name: &str) -> Result<&'a Asset> {
    release.asset(name).with_context(|| format!("Version {} has no download for this system ({name}).", release.version))
}

/// Asks a server or launcher file for its version: `gourd 0.1.0 for Minecraft ...`.
fn version_of(program: &Path, folder: &Path) -> Result<Version> {
    let text = process::output(program, folder, &["--version"])?;
    text.split_whitespace().nth(1).and_then(|v| Version::parse(v).ok()).context("it doesn't tell its version")
}

/// The temporary folder of one installation. Removes itself.
struct Work {
    path: PathBuf,
    lock: Option<File>,
}
impl Work {
    fn begin(folder: &Folder) -> Result<Self> {
        let path = folder.path.join(WORK);
        fs::create_dir_all(&path)?;
        let lock = File::create(path.join("lock"))?;
        lock.try_lock().map_err(|_| anyhow!("Another launcher is installing in this folder right now."))?;
        Ok(Self { path, lock: Some(lock) })
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        self.lock = None;
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// What an installation reports: the step it is at, and how much of it is done.
pub type Report<'a> = &'a dyn Fn(Step, f32);

/// Installs or updates the server. If anything fails, everything is as it was before.
pub fn install_server(folder: &Folder, source: &Source, release: &Release, cancel: &AtomicBool, report: Report) -> Result<()> {
    ensure!(!folder.is_running(), "The server is running. Stop it first.");
    let asset = find(release, &server_asset())?;
    let work = Work::begin(folder)?;
    let new = fetch(&work, source, release, asset, SERVER, cancel, report)?;
    ensure!(
        version_of(&new, &folder.path)? == release.version,
        "The downloaded server has a different version than announced. It was not installed."
    );
    let settings = folder.path.join(settings::FILE);
    if settings.exists() {
        process::output(&new, &folder.path, &["init"])
            .map_err(|e| anyhow!("Version {} can't read your settings in {}:\n{e}", release.version, settings::FILE))?;
    }
    report(Step::Verify, 1.0);
    // before anything is replaced: the files of the old server stay next to the new ones, so it still works if this fails
    let data = folder.path.join(DATA);
    let names = || fs::read_dir(&data).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let before = names();
    let clean = || {
        names().iter().filter(|f| !before.contains(f)).for_each(|f| drop(fs::remove_file(f)));
        if before.is_empty() {
            let _ = fs::remove_dir(&data);
        }
    };
    let line = |l: &str| {
        // says nothing of the kind if the files are there already
        if l.starts_with("Downloading") {
            report(Step::Files, 0.0);
        } else if let Some(percent) = l.strip_suffix(" %").and_then(|p| p.parse::<f32>().ok()) {
            report(Step::Files, percent.min(99.0) / 100.0);
        }
    };
    let mut setup = process::hidden(&new, &folder.path);
    setup.arg("setup");
    process::follow(setup, cancel, Duration::ZERO, &line).inspect_err(|_| clean())?;
    report(Step::Files, 1.0);
    let done = put_in_place(folder, &new, report);
    if done.is_err() {
        clean();
    }
    done
}

/// Replaces the server with one that has been tried out.
fn put_in_place(folder: &Folder, new: &Path, report: Report) -> Result<()> {
    let settings = folder.path.join(settings::FILE);
    let had_settings = settings.exists();
    let plugins = folder.path.join(Settings::load(&folder.path)?.plugin_dir);
    let had_plugins = plugins.exists();
    let (server, backup) = (folder.server(), folder.backup());
    // the download took a while, and another launcher may have started the server
    ensure!(!folder.is_running(), "The server was started in the meantime. Stop it first.");
    let swap = Swap::new(&server, &backup, new).context("The server can't be put in place.")?;
    report(Step::Place, 1.0);
    let finish = || {
        fs::create_dir_all(&plugins).context("The plugins folder can't be created.")?;
        process::output(&server, &folder.path, &["init"]).context("The new server doesn't work.").map(|_| ())
    };
    if let Err(e) = finish() {
        swap.undo();
        if !had_settings {
            let _ = fs::remove_file(&settings);
        }
        if !had_plugins {
            let _ = fs::remove_dir(&plugins);
        }
        return Err(e);
    }
    swap.keep();
    report(Step::Settings, 1.0);
    Ok(())
}

/// Replaces the launcher's own file. The running launcher goes on until it is closed.
pub fn update_launcher(folder: &Folder, source: &Source, release: &Release, cancel: &AtomicBool, report: Report) -> Result<()> {
    let asset = find(release, &launcher_asset())?;
    let work = Work::begin(folder)?;
    let quiet = |_, part| report(Step::Launcher, part);
    let new = fetch(&work, source, release, asset, LAUNCHER, cancel, &quiet)?;
    ensure!(version_of(&new, &folder.path)? == release.version, "The downloaded launcher has a different version than announced.");
    // on Windows the running file can be renamed, but deleted only by the next start
    Swap::new(&folder.launcher, &folder.old_launcher(), &new).context("The launcher can't be replaced.")?.keep();
    report(Step::Launcher, 1.0);
    Ok(())
}

/// Downloads a file of the release, verifies it and returns the program in it.
fn fetch(work: &Work, source: &Source, release: &Release, asset: &Asset, program: &str, cancel: &AtomicBool, report: Report) -> Result<PathBuf> {
    report(Step::Download, 0.0);
    let sums = source.checksums(release)?;
    let (download, target) = (work.path.join("download"), work.path.join(program));
    let mut file = File::create(&download)?;
    let hash = source.download(asset, &mut file, cancel, &|part| report(Step::Download, part))?;
    file.sync_all()?;
    drop(file);
    report(Step::Verify, 0.0);
    sums.check(&asset.name, &hash)?;
    if asset.name.ends_with(".tar.gz") {
        unpack(File::open(&download)?, program, &target).with_context(|| format!("{} can't be unpacked.", asset.name))?;
    } else {
        fs::rename(&download, &target)?;
    }
    #[cfg(unix)]
    fs::set_permissions(&target, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(target)
}

/// Writes the one expected file of an archive to `target`. Names in the archive never become paths.
fn unpack(archive: impl Read, name: &str, target: &Path) -> Result<()> {
    // headers count too, so an archive can't grow without end
    let plain = flate2::read::GzDecoder::new(archive).take(MAX_UNPACKED + (1 << 20));
    for entry in tar::Archive::new(plain).entries()? {
        let mut entry = entry?;
        let path = entry.path_bytes();
        if path.strip_prefix(b"./").unwrap_or(&path) != name.as_bytes() || !entry.header().entry_type().is_file() {
            continue;
        }
        ensure!(entry.size() <= MAX_UNPACKED, "{name} is far too big ({})", megabytes(entry.size()));
        let expected = entry.size();
        let mut file = File::create(target)?;
        ensure!(std::io::copy(&mut entry, &mut file)? == expected, "the archive ends too early");
        file.sync_all()?;
        return Ok(());
    }
    bail!("{name} is not in it")
}

/// A file that was replaced, with the old one kept aside.
struct Swap<'a> {
    current: &'a Path,
    old: Option<&'a Path>,
}
impl<'a> Swap<'a> {
    fn new(current: &'a Path, aside: &'a Path, new: &Path) -> Result<Self> {
        let old = current.exists().then_some(aside);
        if let Some(aside) = old {
            rename(current, aside)?;
        }
        let swap = Self { current, old };
        if let Err(e) = rename(new, current) {
            swap.undo();
            return Err(e.into());
        }
        Ok(swap)
    }
    fn undo(self) {
        let _ = match self.old {
            Some(old) => rename(old, self.current),
            None => fs::remove_file(self.current),
        };
    }
    fn keep(self) {
        if let Some(old) = self.old {
            let _ = fs::remove_file(old);
        }
    }
}

/// Renames a file, with patience for virus scanners, which hold on to new files on Windows.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let began = Instant::now();
    loop {
        match fs::rename(from, to) {
            Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied && began.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(vec![], Default::default()));
        for (name, kind, data) in entries {
            let mut h = tar::Header::new_gnu();
            // set_path refuses bad names, an attacker wouldn't
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_cksum();
            tar.append(&h, *data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn only_the_expected_file_is_unpacked() {
        use tar::EntryType::{Regular, Symlink};
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("in");
        fs::create_dir(&inside).unwrap();
        let target = inside.join("gourd");
        let bad = archive(&[("../gourd", Regular, b"bad"), ("/tmp/gourd", Regular, b"bad"), ("gourd", Symlink, b""), ("x/gourd", Regular, b"bad")]);
        assert!(unpack(&bad[..], "gourd", &target).unwrap_err().to_string().contains("not in it"));
        assert_eq!(fs::read_dir(&inside).unwrap().count(), 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        let good = archive(&[("._gourd", Regular, b"mac"), ("./gourd", Regular, b"good")]);
        unpack(&good[..], "gourd", &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"good");
        assert!(unpack(&good[..good.len() / 2], "gourd", &target).is_err());
    }

    #[test]
    fn huge_archives_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_path("gourd").unwrap();
        h.set_size(MAX_UNPACKED + 1);
        h.set_cksum();
        let mut gz = flate2::write::GzEncoder::new(vec![], Default::default());
        std::io::Write::write_all(&mut gz, h.as_bytes()).unwrap();
        let bytes = gz.finish().unwrap();
        assert!(unpack(&bytes[..], "gourd", &dir.path().join("gourd")).unwrap_err().to_string().contains("too big"));
    }

    #[test]
    fn an_interrupted_update_is_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder { path: dir.path().into(), launcher: dir.path().join(LAUNCHER) };
        fs::write(folder.backup(), "old").unwrap();
        fs::create_dir(dir.path().join(WORK)).unwrap();
        fs::write(folder.old_launcher(), "").unwrap();
        folder.recover();
        assert_eq!(fs::read_to_string(folder.server()).unwrap(), "old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
