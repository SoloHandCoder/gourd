//! Copying, measuring and moving worlds.
use super::stopped;
use anyhow::{Context, Result, ensure};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// The file that is locked while a world is open.
pub const SESSION: &str = "session.lock";

/// The full path, with a link to the world followed even if it leads to nothing.
pub fn real(path: &Path) -> Result<PathBuf> {
    let mut path = std::path::absolute(path)?;
    for _ in 0..16 {
        let Ok(to) = fs::read_link(&path) else { break };
        path = std::path::absolute(path.parent().unwrap_or(&path).join(to))?;
    }
    Ok(path)
}
pub fn name(world: &Path) -> Result<String> {
    let name = world.file_name().and_then(OsStr::to_str);
    Ok(name.with_context(|| format!("{} can't be used as a world folder for this.", world.display()))?.to_owned())
}

/// Calls `f` for every file, with links followed.
fn walk(dir: &Path, depth: usize, f: &mut dyn FnMut(&Path, u64) -> Result<()>) -> Result<()> {
    ensure!(depth < 40, "{} leads in circles.", dir.display());
    for e in fs::read_dir(dir).with_context(|| format!("{} can't be read.", dir.display()))? {
        let path = e?.path();
        // links to nothing are left out
        let Ok(m) = path.metadata() else { continue };
        if m.is_dir() {
            walk(&path, depth + 1, f)?;
        } else if m.is_file() && path.file_name() != Some(OsStr::new(SESSION)) {
            f(&path, m.len())?;
        }
    }
    Ok(())
}
pub fn size(dir: &Path) -> Result<u64> {
    let mut sum = 0;
    walk(dir, 0, &mut |_, n| {
        sum += n;
        Ok(())
    })?;
    Ok(sum)
}

pub fn copy(from: &Path, to: &Path, total: u64, cancel: &AtomicBool, percent: &dyn Fn(u32)) -> Result<()> {
    let mut done = 0;
    fs::create_dir(to)?;
    walk(from, 0, &mut |file, size| {
        stopped(cancel)?;
        let target = to.join(file.strip_prefix(from)?);
        fs::create_dir_all(target.parent().unwrap_or(to))?;
        fs::copy(file, &target).with_context(|| format!("{}:", file.display()))?;
        // the official server has to write into it
        let mut may = fs::metadata(&target)?.permissions();
        if may.readonly() {
            #[cfg(unix)]
            std::os::unix::fs::PermissionsExt::set_mode(&mut may, 0o644);
            #[cfg(not(unix))]
            may.set_readonly(false);
            fs::set_permissions(&target, may)?;
        }
        done += size;
        percent((done * 100).checked_div(total).unwrap_or(100).min(100) as u32);
        Ok(())
    })
}

/// How many chunks a world has, in all dimensions.
pub fn chunks(world: &Path) -> usize {
    let mut sum = 0;
    let _ = walk(world, 0, &mut |file, _| {
        if file.extension() == Some(OsStr::new("mca")) && file.parent().and_then(Path::file_name) == Some(OsStr::new("region")) {
            let mut head = vec![];
            File::open(file)?.take(4096).read_to_end(&mut head)?;
            sum += head.chunks_exact(4).filter(|c| c != &[0; 4]).count();
        }
        Ok(())
    });
    sum
}

pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let save = || {
        let mut f = File::create(path)?;
        f.write_all(bytes)?;
        f.sync_all()
    };
    save().with_context(|| format!("{} can't be saved.", path.display()))
}

/// Makes sure that everything has reached the disk.
pub fn sync(dir: &Path) -> Result<()> {
    walk(dir, 0, &mut |file, _| Ok(File::options().append(true).open(file)?.sync_all()?))
}
/// The same for the names in the folder that `path` is in.
pub fn sync_folder(path: &Path) {
    #[cfg(unix)]
    if let Some(f) = path.parent().and_then(|p| File::open(p).ok()) {
        let _ = f.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Virus scanners and the like hold on to files for a moment on Windows.
fn patiently<T>(mut what: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let began = Instant::now();
    loop {
        match what() {
            Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied && began.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    patiently(|| fs::rename(from, to))?;
    sync_folder(to);
    Ok(())
}

/// Removes a work folder. The file that marks it as one goes last, so that what is left can be found again.
pub fn remove(work: &Path, lock: Option<File>) {
    let mut all = true;
    for e in fs::read_dir(work).into_iter().flatten().flatten().filter(|e| e.file_name() != super::LOCK) {
        let path = e.path();
        let folder = e.file_type().is_ok_and(|t| t.is_dir());
        all &= patiently(|| if folder { fs::remove_dir_all(&path) } else { fs::remove_file(&path) }).is_ok();
    }
    drop(lock);
    if all {
        let _ = patiently(|| fs::remove_dir_all(work));
    }
}

/// Bytes that can still be written to the disk with this folder.
#[cfg(unix)]
pub fn free_space(dir: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(dir).ok()?;
    Some(s.f_bavail * s.f_frsize)
}
#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends with a zero, `free` outlives the call, and the other two may be null
    let ok =
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// Such a folder can't be renamed.
pub fn is_mounted(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let device = |p: &Path| p.metadata().ok().map(|m| m.dev());
        // folders that containers share can be on the same device
        let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let listed = mounts.lines().filter_map(|l| l.split(' ').nth(4)).any(|m| Path::new(m) == dir);
        listed || dir.parent().is_some_and(|p| device(p) != device(dir))
    }
    #[cfg(not(unix))]
    {
        dir.parent().is_none()
    }
}

/// Does something that can't be interrupted on a thread of its own, which is left alone if the user cancels.
pub fn abandonable<T: Send + 'static>(
    cancel: &Arc<AtomicBool>,
    work: impl FnOnce(&Sender<u32>) -> Result<T> + Send + 'static,
    percent: &dyn Fn(u32),
) -> Result<T> {
    let (to, from) = channel();
    let thread = std::thread::spawn(move || work(&to));
    loop {
        match from.recv_timeout(Duration::from_millis(100)) {
            Ok(p) => percent(p),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        stopped(cancel)?;
    }
    thread.join().unwrap_or_else(|_| Err(anyhow::anyhow!("The download failed.")))
}
