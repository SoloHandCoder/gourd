//! The folder a plugin may use as it likes: `plugins/<name>/`, and nothing outside of it.
//!
//! Names are checked before they touch the disk, with the same rules on every system: what works on Linux must not reach a
//! device or another folder on Windows. Links are never followed. Plugins can't make links, so checking first is enough.
use gourd_plugin_types::FileInfo;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::UNIX_EPOCH;

/// Largest file, also after appending.
const MAX_FILE: u64 = 32 << 20;
/// Everything together.
const MAX_TOTAL: u64 = 1 << 30;
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: usize = 16;
/// Written by the server, see `store.rs`.
const OURS: [&str; 2] = ["data.json", "data.tmp"];

pub struct Folder {
    root: PathBuf,
    /// Bytes and files in it, counted when something is written for the first time.
    used: Mutex<Option<(u64, usize)>>,
    temporary: AtomicU32,
}

/// Splits a name like `scripts/shop.sk`, or says what is wrong with it.
fn parts(name: &str) -> Result<Vec<&str>, String> {
    let parts: Vec<&str> = name.split('/').collect();
    let bad = |why: &str| Err(format!("{name:?} can't be a file name: {why}"));
    if parts.len() > MAX_DEPTH {
        return bad("too many folders");
    }
    for p in &parts {
        let stem = p.split('.').next().unwrap_or(p).trim_end().to_ascii_uppercase();
        let numbered = |s: &str| {
            s.strip_prefix("COM").or(s.strip_prefix("LPT")).is_some_and(|n| matches!(n, "¹" | "²" | "³") || matches!(n.as_bytes(), [b'1'..=b'9']))
        };
        if p.is_empty() {
            return bad("write it like \"folder/file.txt\", without a / at the start or end");
        }
        if *p == "." || *p == ".." {
            return bad("a plugin can only use its own folder");
        }
        if p.len() > 200 {
            return bad("too long");
        }
        if p.chars().any(|c| c.is_control() || "<>:\"|?*\\".contains(c)) {
            return bad("these can't be in it: < > : \" | ? * \\");
        }
        if p.ends_with(['.', ' ']) || p.starts_with(' ') {
            return bad("no spaces or dots at the end");
        }
        if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"].contains(&stem.as_str()) || numbered(&stem) {
            return bad("Windows uses this name for something else");
        }
        if p.starts_with(TEMPORARY) {
            return bad("the server uses such names itself");
        }
    }
    Ok(parts)
}
const TEMPORARY: &str = ".gourd-new-";

impl Folder {
    pub fn new(root: PathBuf) -> Self {
        Self { root, used: Mutex::new(None), temporary: AtomicU32::new(0) }
    }
    /// The real path of a name. Fails if a link is on the way.
    fn path(&self, name: &str) -> Result<PathBuf, String> {
        let parts = parts(name)?;
        if parts.len() == 1 && OURS.iter().any(|o| o.eq_ignore_ascii_case(parts[0])) {
            return Err(format!("{name} belongs to the server, use save() and load()"));
        }
        let mut path = self.root.clone();
        for p in parts {
            path.push(p);
            match path.symlink_metadata() {
                Ok(m) if m.file_type().is_symlink() => return Err(format!("{name}: links can't be used")),
                Ok(m) if !m.is_dir() && !m.is_file() => return Err(format!("{name} is not a normal file")),
                _ => {}
            }
        }
        Ok(path)
    }
    fn problem(name: &str, e: std::io::Error) -> String {
        match e.kind() {
            std::io::ErrorKind::NotFound => format!("there is no file {name}"),
            _ => format!("{name}: {e}"),
        }
    }
    fn size(path: &Path) -> Option<u64> {
        path.symlink_metadata().ok().filter(|m| m.is_file()).map(|m| m.len())
    }
    /// Checks the limits for a file that grows from `old` (if it exists) to `new` bytes, and counts it.
    fn reserve(&self, name: &str, old: Option<u64>, new: u64) -> Result<(), String> {
        if new > MAX_FILE {
            return Err(format!("{name} would be larger than {} MB", MAX_FILE >> 20));
        }
        let mut used = self.used.lock().unwrap();
        let (bytes, files) = used.get_or_insert_with(|| {
            let all = self.walk(&self.root, &mut String::new(), 0);
            (all.iter().map(|f| f.size).sum(), all.len())
        });
        let after = bytes.saturating_sub(old.unwrap_or(0)) + new;
        if new > old.unwrap_or(0) && after > MAX_TOTAL {
            return Err(format!("the folder of this plugin is full ({} MB)", MAX_TOTAL >> 20));
        }
        if old.is_none() && *files >= MAX_FILES {
            return Err(format!("the folder of this plugin has too many files ({MAX_FILES})"));
        }
        (*bytes, *files) = (after, *files + old.is_none() as usize);
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let path = self.path(name)?;
        if Self::size(&path).is_some_and(|s| s > MAX_FILE) {
            return Err(format!("{name} is larger than {} MB", MAX_FILE >> 20));
        }
        std::fs::read(&path).map_err(|e| Self::problem(name, e))
    }
    /// Replaces the file in one step: after a crash there is the old or the new one, never half of it. With `sync` that
    /// also holds for a power failure, but takes a while.
    pub fn write(&self, name: &str, data: &[u8], sync: bool) -> Result<(), String> {
        let path = self.path(name)?;
        let dir = path.parent().unwrap_or(&self.root);
        self.reserve(name, Self::size(&path), data.len() as u64)?;
        let tmp = dir.join(format!("{TEMPORARY}{}", self.temporary.fetch_add(1, Ordering::Relaxed)));
        let write = || {
            std::fs::create_dir_all(dir)?;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(data)?;
            if sync {
                f.sync_all()?;
            }
            drop(f);
            std::fs::rename(&tmp, &path)
        };
        write().map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            *self.used.lock().unwrap() = None; // count again
            Self::problem(name, e)
        })
    }
    pub fn append(&self, name: &str, data: &[u8], sync: bool) -> Result<(), String> {
        let path = self.path(name)?;
        let old = Self::size(&path);
        self.reserve(name, old, old.unwrap_or(0) + data.len() as u64)?;
        let write = || {
            std::fs::create_dir_all(path.parent().unwrap_or(&self.root))?;
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&path)?;
            f.write_all(data)?;
            if sync { f.sync_data() } else { Ok(()) }
        };
        write().map_err(|e| Self::problem(name, e))
    }
    /// Whether there was a file. Folders that are empty afterwards go too.
    pub fn delete(&self, name: &str) -> Result<bool, String> {
        let path = self.path(name)?;
        let Some(size) = Self::size(&path) else { return Ok(false) };
        std::fs::remove_file(&path).map_err(|e| Self::problem(name, e))?;
        if let Some((bytes, files)) = &mut *self.used.lock().unwrap() {
            (*bytes, *files) = (bytes.saturating_sub(size), files.saturating_sub(1));
        }
        let mut dir = path.parent();
        while let Some(d) = dir.filter(|d| *d != self.root && std::fs::remove_dir(d).is_ok()) {
            dir = d.parent();
        }
        Ok(true)
    }
    /// All files in a folder (empty for the whole one) and below, sorted. A folder that isn't there has none.
    pub fn list(&self, dir: &str) -> Result<Vec<FileInfo>, String> {
        let dir = dir.trim_end_matches('/');
        let path = if dir.is_empty() { self.root.clone() } else { self.path(dir)? };
        let mut name = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let mut all = self.walk(&path, &mut name, 0);
        all.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(all)
    }
    /// Leaves out links and names a plugin couldn't use.
    fn walk(&self, dir: &Path, name: &mut String, depth: usize) -> Vec<FileInfo> {
        let mut out = vec![];
        let Ok(entries) = std::fs::read_dir(dir) else { return out };
        for e in entries.flatten() {
            let file = e.file_name();
            let Some(file) = file.to_str().filter(|f| parts(f).is_ok() && !(name.is_empty() && OURS.contains(f))) else { continue };
            let Ok(kind) = e.file_type() else { continue };
            let end = name.len();
            name.push_str(file);
            if kind.is_dir() && depth < MAX_DEPTH {
                name.push('/');
                out.extend(self.walk(&e.path(), name, depth + 1));
            } else if kind.is_file()
                && let Ok(m) = e.metadata()
            {
                let modified = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                out.push(FileInfo { path: name.clone(), size: m.len(), modified });
            }
            name.truncate(end);
            if out.len() > 2 * MAX_FILES {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> Folder {
        let d = std::env::temp_dir().join(format!("gourd-files-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Folder::new(d.join("Plugin"))
    }

    #[test]
    fn read_write_list() {
        let f = folder("plain");
        assert_eq!(f.list("").unwrap(), []);
        assert!(f.read("a.txt").unwrap_err().contains("no file a.txt"));
        f.write("sub/deep/a.sk", b"one", true).unwrap();
        f.write("sub/deep/a.sk", b"two", false).unwrap();
        f.append("log", b"1", false).unwrap();
        f.append("log", b"2", true).unwrap();
        std::fs::write(f.root.join("data.json"), "{}").unwrap();
        assert_eq!((f.read("sub/deep/a.sk").unwrap(), f.read("log").unwrap()), (b"two".to_vec(), b"12".to_vec()));
        let names = |d: &str| f.list(d).unwrap().into_iter().map(|i| (i.path, i.size)).collect::<Vec<_>>();
        assert_eq!(names(""), [("log".to_string(), 2), ("sub/deep/a.sk".to_string(), 3)]);
        assert_eq!(names("sub/"), [("sub/deep/a.sk".to_string(), 3)]);
        assert!(f.delete("sub/deep/a.sk").unwrap() && !f.delete("sub/deep/a.sk").unwrap());
        assert!(!f.root.join("sub").exists());
        assert!(f.write("big", &vec![0; MAX_FILE as usize + 1], false).unwrap_err().contains("larger"));
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    }
    #[test]
    fn nothing_leads_out() {
        let f = folder("escape");
        std::fs::create_dir_all(&f.root).unwrap();
        let bad = [
            "..",
            "../x",
            "a/../../x",
            "/etc/passwd",
            "a//b",
            "a/",
            "",
            ".",
            "./a",
            "C:/x",
            "C:x",
            "\\\\host\\x",
            "a\\..\\..\\x",
            "x:stream",
            "NUL",
            "nul.txt",
            "con",
            "sub/AUX.sk",
            "com1.txt",
            "LPT9",
            "COM¹",
            "nul .txt",
            "a.",
            "a ",
            "a\0b",
            "a\nb",
            "data.json",
            "DATA.JSON",
            "a/.gourd-new-1",
        ];
        for name in bad {
            assert!(
                f.write(name, b"x", false).is_err() && f.read(name).is_err() && f.append(name, b"x", false).is_err() && f.delete(name).is_err(),
                "{name:?}"
            );
        }
        for name in ["comet.txt", "..a", ".hidden", "com", "coma", "COM10", "ä ö.sk", "sub/data.json"] {
            f.write(name, b"x", false).unwrap();
        }
        assert_eq!(std::fs::read_dir(f.root.parent().unwrap()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            let out = f.root.parent().unwrap().join("outside");
            std::fs::create_dir_all(&out).unwrap();
            std::fs::write(out.join("secret"), "s").unwrap();
            std::os::unix::fs::symlink(&out, f.root.join("dir")).unwrap();
            std::os::unix::fs::symlink(out.join("secret"), f.root.join("file")).unwrap();
            std::os::unix::fs::symlink(out.join("new"), f.root.join("dangling")).unwrap();
            for name in ["dir/secret", "dir/new", "file", "dangling"] {
                assert!(f.read(name).unwrap_err().contains("links"), "{name}");
                assert!(f.write(name, b"x", false).is_err() && f.append(name, b"x", false).is_err() && f.delete(name).is_err(), "{name}");
            }
            assert!(f.list("dir").is_err() && !f.list("").unwrap().iter().any(|i| i.path.contains("secret") || i.path == "file"));
            assert_eq!(std::fs::read(out.join("secret")).unwrap(), b"s");
        }
        std::fs::remove_dir_all(f.root.parent().unwrap()).unwrap();
    }
}
