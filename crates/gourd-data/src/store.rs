//! Data made from Mojang's files. They may not be passed on with Gourd, so every computer downloads and prepares them once.
use crate::download::{PAGE, SERVER, Wanted};
use anyhow::{Context, Result, anyhow, ensure};
use flate2::{Compression, Crc, read::DeflateDecoder, write::DeflateEncoder};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Names another folder for the prepared data. Useful if many servers or tests share it.
pub const FOLDER_VARIABLE: &str = "GOURD_DATA_DIR";
/// The folder next to a server.
const FOLDER: &str = "minecraft-data";
pub const EULA: &str = "https://aka.ms/MinecraftEULA";

/// What the preparation is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Another program is at it in the same folder.
    Waiting,
    /// How many percent are done.
    Downloading(u32),
    /// The file that somebody put into the folder isn't the right one.
    WrongFile,
    Preparing,
}

static LOADED: OnceLock<Result<Store, String>> = OnceLock::new();

/// Loads the data for a server that keeps it in its own folder, and makes it first if necessary.
pub fn setup(tell: &dyn Fn(Step)) -> Result<()> {
    let folder = named_folder().unwrap_or_else(|| FOLDER.into());
    let store = Store::open(&folder, &SERVER, tell)?;
    let _ = LOADED.set(Ok(store));
    Ok(())
}
/// Deletes what other versions left in the folder of this server.
pub fn tidy() {
    if named_folder().is_none() {
        let old = |p: &Path| p.extension().is_some_and(|e| e == "bin" || e == "part") && !p.ends_with(file_name());
        let files = fs::read_dir(FOLDER).into_iter().flatten().flatten().map(|f| f.path());
        files.filter(|p| old(p)).for_each(|p| drop(fs::remove_file(p)));
    }
}

fn named_folder() -> Option<PathBuf> {
    std::env::var_os(FOLDER_VARIABLE).filter(|d| !d.is_empty()).map(PathBuf::from)
}
/// Where [`ready`] keeps the data. Tools that start the server as a program can hand it on in [`FOLDER_VARIABLE`].
pub fn shared_folder() -> Option<PathBuf> {
    named_folder().or_else(|| Some(cache_folder()?.join("minecraft")))
}

/// Makes sure that the data is there. Without [`setup`] it is kept in the cache folder of the user, where all tests and
/// tools find it.
pub fn ready() -> Result<()> {
    let open = || {
        let folder = shared_folder().with_context(|| format!("There is no folder for Minecraft's own files. Set {FOLDER_VARIABLE}."))?;
        let tell = |s| {
            if s == Step::Downloading(0) {
                say(&format!("Downloading Minecraft's own files from Mojang into {}, this happens once. EULA: {EULA}", folder.display()));
            }
        };
        Store::open(&folder, &SERVER, &tell)
    };
    let loaded = LOADED.get_or_init(|| open().map_err(|e| e.to_string()));
    loaded.as_ref().map(|_| ()).map_err(|e| anyhow!("{e}"))
}

/// Not `eprintln`, which tests keep to themselves.
fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

/// Where Gourd keeps what it can make again.
pub fn cache_folder() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Caches")
    } else {
        var("XDG_CACHE_HOME").or_else(|| Some(var("HOME")?.join(".cache")))?
    };
    Some(base.join("gourd"))
}

/// One part of the data. Nothing works without it, and a panic would only be the first of many, about poisoned locks: if
/// it can't be had, the program ends. Call [`ready`] before to handle that.
pub fn prepared(name: &str) -> Vec<u8> {
    let part = ready().and_then(|_| match LOADED.get() {
        Some(Ok(store)) => store.part(name),
        _ => unreachable!("it is ready"),
    });
    part.unwrap_or_else(|e| {
        say(&format!("\nError: {e:#}"));
        std::process::exit(1)
    })
}
pub(crate) fn json(name: &str) -> serde_json::Value {
    serde_json::from_slice(&prepared(name)).expect(name)
}

/// Changes with everything the result depends on, so nobody has to remember to raise a number.
fn file_name() -> String {
    /// Raise it if [`Store`] writes files in another way.
    const FORMAT: &str = "1";
    let mut c = Crc::new();
    for part in [FORMAT, include_str!("prepare.rs"), crate::STATIC_REGISTRIES] {
        c.update(part.as_bytes());
    }
    format!("{}-{:08x}.bin", crate::VERSION, c.sum())
}

/// The file: for every part the length of its name, the name, its size, its packed size and the packed bytes. The last
/// four bytes are the CRC-32 of all others.
struct Store {
    bytes: Vec<u8>,
    parts: HashMap<String, (usize, Range<usize>)>,
}

impl Store {
    fn open(folder: &Path, wanted: &Wanted, tell: &dyn Fn(Step)) -> Result<Self> {
        let path = folder.join(file_name());
        let there = || fs::read(&path).ok().and_then(Self::parse);
        if let Some(store) = there() {
            return Ok(store);
        }
        let unwritable = |e| anyhow!("Minecraft's own files can't be saved in {}. ({e})", full(folder).display());
        fs::create_dir_all(folder).map_err(unwritable)?;
        let lock = File::create(folder.join("lock")).map_err(unwritable)?;
        if let Err(fs::TryLockError::WouldBlock) = lock.try_lock() {
            tell(Step::Waiting);
            // not every network drive can lock; then the work is done twice, which does no harm
            let _ = lock.lock();
        }
        if let Some(store) = there() {
            return Ok(store);
        }
        let jar = get(folder, wanted, tell).map_err(|(e, by_hand)| {
            anyhow!(
                "Minecraft's own files are missing and can't be downloaded from Mojang: {e:#}. Gourd needs them once. Connect this computer to the \
                 internet and try again, or download {PAGE} on another one and save it as {} here.",
                by_hand.display()
            )
        })?;
        tell(Step::Preparing);
        let parts = (wanted.prepare)(&jar).map_err(|e| anyhow!("Minecraft's own files can't be prepared: {e:#}"))?;
        drop(jar);
        let bytes = Self::pack(&parts)?;
        replace(&path, &bytes).map_err(unwritable)?;
        Self::parse(bytes).context("Minecraft's own files can't be read back")
    }

    fn pack(parts: &[(&str, Vec<u8>)]) -> Result<Vec<u8>> {
        let mut out = vec![];
        for (name, data) in parts {
            let mut packed = DeflateEncoder::new(vec![], Compression::best());
            packed.write_all(data)?;
            let packed = packed.finish()?;
            out.push(name.len() as u8);
            out.extend(name.as_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((packed.len() as u32).to_le_bytes());
            out.extend(packed);
        }
        out.extend(checksum(&out).to_le_bytes());
        Ok(out)
    }
    /// `None` if it is damaged.
    fn parse(bytes: Vec<u8>) -> Option<Self> {
        let end = bytes.len().checked_sub(4)?;
        if bytes[end..] != checksum(&bytes[..end]).to_le_bytes() {
            return None;
        }
        let number = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
        let (mut parts, mut at) = (HashMap::new(), 0);
        while at < end {
            let name = at + 1..at + 1 + bytes[at] as usize;
            let (size, start) = (number(name.end)?, name.end + 8);
            at = start + number(name.end + 4)?;
            parts.insert(String::from_utf8(bytes.get(name)?.into()).ok()?, (size, start..at));
        }
        (at == end && !parts.is_empty()).then_some(Self { bytes, parts })
    }
    fn part(&self, name: &str) -> Result<Vec<u8>> {
        let (size, place) = self.parts.get(name).with_context(|| format!("There is no {name} among Minecraft's own files"))?;
        let mut out = Vec::with_capacity(*size);
        DeflateDecoder::new(&self.bytes[place.clone()]).read_to_end(&mut out)?;
        ensure!(out.len() == *size, "Minecraft's own files are damaged");
        Ok(out)
    }
}

fn checksum(b: &[u8]) -> u32 {
    let mut c = Crc::new();
    c.update(b);
    c.sum()
}
fn full(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or(p.into())
}

/// How large the official server is.
pub const SERVER_SIZE: u64 = SERVER.size as u64;
/// The official server itself, for those who want to run it. It isn't kept.
pub fn official_server(tell: &dyn Fn(Step)) -> Result<Vec<u8>> {
    get(&named_folder().unwrap_or_else(|| FOLDER.into()), &SERVER, tell).map_err(|(e, by_hand)| {
        anyhow!(
            "The official server can't be downloaded from Mojang: {e:#}. Connect this computer to the internet and try again, or download {PAGE} \
             on another one and save it as {} here.",
            by_hand.display()
        )
    })
}

/// The official server jar: put into the folder by hand, or downloaded. An error comes with the place for doing it by hand.
fn get(folder: &Path, wanted: &Wanted, tell: &dyn Fn(Step)) -> Result<Vec<u8>, (anyhow::Error, PathBuf)> {
    let by_hand = folder.join("server.jar");
    if let Ok(jar) = fs::read(&by_hand) {
        if wanted.check(&jar) {
            return Ok(jar);
        }
        tell(Step::WrongFile);
    }
    tell(Step::Downloading(0));
    let last = std::cell::Cell::new(0);
    let percent = |p| {
        if last.replace(p) != p {
            tell(Step::Downloading(p));
        }
    };
    wanted.download(&percent).map_err(|e| (e, full(&by_hand)))
}

/// Puts a file in place in one step, so nobody ever sees half of it.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let aside = path.with_extension("part");
    let write = || {
        let mut f = File::create(&aside)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        // virus scanners hold on to new files on Windows
        for _ in 0..50 {
            match fs::rename(&aside, path) {
                Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied => std::thread::sleep(std::time::Duration::from_millis(100)),
                done => return done,
            }
        }
        fs::rename(&aside, path)
    };
    write().inspect_err(|_| drop(fs::remove_file(&aside)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::{Digest, Sha1};
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};

    /// Stands in for Mojang. Sends at most `piece` bytes of the jar at a time and then hangs up.
    struct Mojang {
        manifest: String,
        sha1: String,
        jar: Vec<u8>,
        asked: Arc<AtomicUsize>,
    }
    impl Mojang {
        fn new(piece: usize, damaged_first: bool) -> Self {
            let jar: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8).collect();
            let sha1: String = Sha1::digest(&jar).iter().map(|b| format!("{b:02x}")).collect();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let asked = Arc::new(AtomicUsize::new(0));
            let (b, j, s, a) = (base.clone(), jar.clone(), sha1.clone(), asked.clone());
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                    let path = lines.next().and_then(|l| Some(l.split(' ').nth(1)?.to_owned())).unwrap_or_default();
                    let head: Vec<String> = lines.take_while(|l| !l.is_empty()).map(|l| l.to_lowercase()).collect();
                    let from = head.iter().find_map(|l| l.strip_prefix("range: bytes=")?.strip_suffix('-')?.parse().ok()).unwrap_or(0);
                    let (status, body, sent) = match &path[..] {
                        "/manifest" => (200, format!(r#"{{"versions":[{{"id":"0"}},{{"id":"1","url":"{b}/version"}}]}}"#).into_bytes(), usize::MAX),
                        "/version" => (200, format!(r#"{{"downloads":{{"server":{{"sha1":"{s}","url":"{b}/jar"}}}}}}"#).into_bytes(), usize::MAX),
                        _ => {
                            let mut rest = j[from..].to_vec();
                            if a.fetch_add(1, Relaxed) == 0 && damaged_first {
                                rest[1000] ^= 1;
                            }
                            (206, rest, piece)
                        }
                    };
                    let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(&body[..body.len().min(sent)]);
                }
            });
            Self { manifest: base + "/manifest", sha1, jar, asked }
        }
        fn wanted(&self) -> Wanted<'_> {
            let prepare = |jar: &[u8]| Ok(vec![("size", jar.len().to_string().into_bytes()), ("all", jar.to_vec())]);
            Wanted { manifest: &self.manifest, version: "1", sha1: &self.sha1, size: self.jar.len(), prepare }
        }
        fn open(&self, folder: &Path) -> Result<Store> {
            Store::open(folder, &self.wanted(), &|_| {})
        }
        fn asked(&self) -> usize {
            self.asked.load(Relaxed)
        }
    }
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("gourd-store-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn made_once_and_again_when_damaged() {
        let (m, dir) = (Mojang::new(usize::MAX, false), Folder::new("damaged"));
        let steps = Mutex::new(vec![]);
        let store = Store::open(&dir.0, &m.wanted(), &|s| steps.lock().unwrap().push(s)).unwrap();
        assert!(store.part("all").unwrap() == m.jar && store.part("size").unwrap() == b"300000" && store.part("other").is_err());
        let steps = steps.into_inner().unwrap();
        assert_eq!((steps[0], &steps[steps.len() - 2..]), (Step::Downloading(0), &[Step::Downloading(100), Step::Preparing][..]));
        // the jar isn't kept
        assert_eq!(dir.names(), [file_name(), "lock".into()]);
        m.open(&dir.0).unwrap();
        assert_eq!(m.asked(), 1);

        let file = dir.0.join(file_name());
        let good = fs::read(&file).unwrap();
        let mut flipped = good.clone();
        flipped[good.len() / 2] ^= 1;
        for (i, bad) in [flipped, good[..good.len() / 2].to_vec(), vec![], vec![0; 4], vec![0; good.len()]].into_iter().enumerate() {
            fs::write(&file, bad).unwrap();
            // what a program that was killed leaves behind
            fs::write(file.with_extension("part"), "half").unwrap();
            m.open(&dir.0).unwrap();
            assert_eq!(m.asked(), i + 2);
            assert!(fs::read(&file).unwrap() == good && dir.names().len() == 2);
        }
    }
    #[test]
    fn broken_connections_are_continued() {
        let (m, dir) = (Mojang::new(120_000, false), Folder::new("broken"));
        assert!(m.open(&dir.0).unwrap().part("all").unwrap() == m.jar);
        assert_eq!(m.asked(), 3);
        // a damaged file isn't continued but fetched again
        let (m, dir) = (Mojang::new(usize::MAX, true), Folder::new("repeated"));
        assert!(m.open(&dir.0).unwrap().part("all").unwrap() == m.jar);
        assert_eq!(m.asked(), 2);
    }
    #[test]
    fn many_at_once_download_once() {
        let (m, dir) = (Mojang::new(usize::MAX, false), Folder::new("many"));
        std::thread::scope(|s| (0..8).for_each(|_| drop(s.spawn(|| m.open(&dir.0).unwrap()))));
        assert_eq!(m.asked(), 1);
    }
    #[test]
    fn without_internet() {
        let (m, dir) = (Mojang::new(0, false), Folder::new("offline"));
        let nobody = Wanted { manifest: "http://127.0.0.1:1/manifest", ..m.wanted() };
        let e = Store::open(&dir.0, &nobody, &|_| {}).err().unwrap().to_string();
        let by_hand = dir.0.join("server.jar");
        assert!(e.contains("127.0.0.1:1 can't be reached") && e.contains(PAGE) && e.contains(&*by_hand.to_string_lossy()), "{e}");
        assert_eq!(e.lines().count(), 1);
        // by hand, first the wrong file
        fs::write(&by_hand, "of another version").unwrap();
        let wrong = std::cell::Cell::new(false);
        assert!(Store::open(&dir.0, &nobody, &|s| wrong.set(wrong.get() || s == Step::WrongFile)).is_err() && wrong.get());
        fs::write(&by_hand, &m.jar).unwrap();
        assert!(Store::open(&dir.0, &nobody, &|_| {}).unwrap().part("all").unwrap() == m.jar);
        assert!(by_hand.exists() && m.asked() == 0);
    }
    /// The result was compared with what the official data generator writes. If you meant to change it, compare again and
    /// put the new number here.
    #[test]
    fn everybody_gets_the_same() {
        ready().unwrap();
        let Some(Ok(store)) = LOADED.get() else { unreachable!() };
        let mut names: Vec<_> = store.parts.keys().collect();
        names.sort();
        let all: Vec<u8> = names.iter().flat_map(|n| [n.as_bytes().to_vec(), store.part(n).unwrap()].concat()).collect();
        assert_eq!(format!("{} parts {:08x}", names.len(), checksum(&all)), "19 parts 87923377");
    }
    /// The numbers in `generated.rs` come from the same files.
    #[test]
    fn ids_agree_with_the_constants() {
        assert_eq!(crate::id_of("worldgen/biome", "the_end"), Some(crate::biome::THE_END));
        assert_eq!(crate::id_of("damage_type", "wither_skull"), Some(crate::damage_type::WITHER_SKULL));
        assert_eq!(crate::id_of("enchantment", "wind_burst"), Some(crate::enchantment::WIND_BURST));
        assert_eq!(crate::id_of("dimension_type", "the_nether"), Some(crate::dimension_type::THE_NETHER));
        for (registry, last) in [("worldgen/biome", crate::biome::WOODED_BADLANDS), ("damage_type", crate::damage_type::WITHER_SKULL)] {
            assert_eq!(crate::registry(registry).len(), last as usize + 1);
        }
    }
}
