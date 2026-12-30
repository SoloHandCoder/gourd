//! Worlds on disk, in the layout and format of vanilla.
//!
//! Writing happens on one background thread. What is waiting to be written stays readable, so a chunk that is loaded
//! again right after it was saved comes back with its latest content.
use crate::chunk::{Cells, Kept, KeptCells, Light, Section, bits_for};
use crate::region::{Region, replace_file};
use crate::{BlockEntity, Chunk, ChunkPos, Dim, Storage};
use anyhow::{Context, Result, anyhow, bail, ensure};
use flate2::Compression;
use flate2::read::{GzDecoder, GzEncoder};
use gourd_data::fast::HashMap;
use gourd_data::{DATA_VERSION, State};
use gourd_protocol::{Nbt, compound};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Open region files. Each covers 512x512 blocks.
const MAX_OPEN: usize = 128;
/// Chunks written between two commits, if there is no pause earlier.
const COMMIT_EVERY: usize = 256;
/// Chunks that may wait to be written before more threads help; each takes some 60 KB until then.
const BACKLOG: usize = 1000;
/// Pause before what could not be written is tried again, for instance because the disk was full.
const RETRY: Duration = Duration::from_secs(30);
/// Marks light computed by our engine. Vanilla drops the key when it saves, so chunks it touched get new light.
/// Change the number when the light rules change.
const LIGHT_KEY: (&str, i32) = ("gourd_light", 1);
/// The data version of the last change to the format of worlds, look for the last schema in vanilla's `DataFixers`. What
/// was saved before it has other names and other keys, and only vanilla can convert that.
pub const LAST_CHANGE: i64 = 5138;

pub struct Anvil {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
    /// Holds the lock on `session.lock`.
    _lock: File,
}

struct Shared {
    dir: PathBuf,
    regions: Mutex<HashMap<PathBuf, OpenRegion>>,
    queue: Mutex<Queue>,
    /// Signalled on new work and when the writer catches up.
    changed: Condvar,
    /// Chunks that are damaged or can't be understood on disk. They must not be overwritten.
    guarded: Mutex<HashMap<(PathBuf, ChunkPos), Guard>>,
}
#[derive(Clone, Copy, PartialEq)]
enum Guard {
    /// Until there is a copy of the file.
    Copy,
    /// Vanilla has to convert it first.
    Always,
}
struct OpenRegion {
    region: Arc<Mutex<Region>>,
    last_use: u64,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Chunk(Dim, ChunkPos),
    File(String),
}
#[derive(Clone)]
enum Data {
    Chunk(Arc<Chunk>),
    File(Arc<Nbt>),
    Text(Arc<str>),
}
/// Encoded and compressed data, which takes much longer than writing it.
enum Ready {
    /// A chunk and its entities, if those are known.
    Chunk(Vec<u8>, Option<Option<Vec<u8>>>),
    File(Vec<u8>),
}
struct Job {
    data: Data,
    /// Still in `Queue::order`; false while it is being written.
    waiting: bool,
}
#[derive(Default)]
struct Queue {
    order: VecDeque<Key>,
    jobs: HashMap<Key, Job>,
    /// Could not be written; tried again after [`RETRY`] and with the next `flush`.
    failed: Vec<Key>,
    /// Written, but not certain to be on disk.
    uncommitted: bool,
    /// Somebody waits for all of it.
    flushing: bool,
    /// Nothing is being written and everything is committed.
    idle: bool,
    stop: bool,
}

impl Queue {
    /// Lines up again what could not be written.
    fn retry(&mut self) {
        for key in std::mem::take(&mut self.failed) {
            if let Some(j) = self.jobs.get_mut(&key).filter(|j| !j.waiting) {
                j.waiting = true;
                self.order.push_back(key);
                self.idle = false;
            }
        }
        self.idle &= !self.uncommitted;
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Anvil {
    /// Opens or creates a world folder. Fails if another server or game has it open.
    pub fn open(dir: impl AsRef<Path>) -> Result<Anvil> {
        let dir = dir.as_ref().to_owned();
        fs::create_dir_all(&dir).with_context(|| format!("can't create {}", dir.display()))?;
        let lock = lock_session(&dir.join("session.lock"))?;
        let shared = Arc::new(Shared {
            dir,
            regions: Mutex::default(),
            queue: Mutex::new(Queue { idle: true, ..Default::default() }),
            changed: Condvar::new(),
            guarded: Mutex::default(),
        });
        let s = shared.clone();
        let writer = std::thread::Builder::new().name("storage".into()).spawn(move || s.write_loop())?;
        Ok(Anvil { shared, writer: Some(writer), _lock: lock })
    }
    /// True for a folder that holds a world already.
    pub fn has_chunks(&self) -> bool {
        self.shared.dir.join("dimensions").exists() || self.shared.dir.join("region").exists()
    }
    /// Counts the chunks saved by versions with another format, which has to look at the whole world.
    pub fn outdated(&self) -> Result<Outdated> {
        self.shared.outdated()
    }
    fn enqueue(&self, key: Key, data: Data) {
        let mut q = lock(&self.shared.queue);
        if !q.jobs.insert(key.clone(), Job { data, waiting: true }).is_some_and(|old| old.waiting) {
            q.order.push_back(key);
        }
        q.idle = false;
        self.shared.changed.notify_all();
    }
}

impl Drop for Anvil {
    fn drop(&mut self) {
        lock(&self.shared.queue).stop = true;
        self.shared.changed.notify_all();
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

/// Takes the lock vanilla uses, so neither a second Gourd nor vanilla can open the world at the same time.
pub fn lock_session(path: &Path) -> Result<File> {
    let in_use = || anyhow!("{} is locked: the world is open in another server or game", path.display());
    let mut f = File::options().create(true).truncate(false).write(true).open(path)?;
    // a program that was just started may still hold a copy of the lock for a moment
    if (0..5).all(|_| f.try_lock().inspect_err(|_| std::thread::sleep(Duration::from_millis(50))).is_err()) {
        return Err(in_use());
    }
    // Java uses the other kind of lock on Unix. Linux keeps the two apart, so both are needed; for macOS they are the same,
    // and the second one would fail because of the first.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: `flock` is plain data and the descriptor is open.
        let taken = unsafe {
            let mut l: libc::flock = std::mem::zeroed();
            l.l_type = libc::F_WRLCK as _;
            l.l_whence = libc::SEEK_SET as _;
            libc::fcntl(f.as_raw_fd(), libc::F_SETLK, &l) == 0
        };
        ensure!(taken, in_use());
    }
    f.write_all("☃".as_bytes())?;
    Ok(f)
}

impl Shared {
    fn region_path(&self, dim: Dim, kind: &str, (x, z): ChunkPos) -> PathBuf {
        self.dir.join(format!("dimensions/minecraft/{}/{kind}/r.{}.{}.mca", dim.name(), x >> 5, z >> 5))
    }
    fn region(&self, path: &Path, create: bool) -> Result<Option<Arc<Mutex<Region>>>> {
        let mut open = lock(&self.regions);
        let now = open.values().map(|r| r.last_use).max().unwrap_or(0) + 1;
        if let Some(r) = open.get_mut(path) {
            r.last_use = now;
            return Ok(Some(r.region.clone()));
        }
        while open.len() >= MAX_OPEN {
            // Never close one that is in use: opening it twice would corrupt it.
            let unused = open.iter().filter(|(_, r)| Arc::strong_count(&r.region) == 1);
            let Some((oldest, r)) = unused.min_by_key(|(_, r)| r.last_use).map(|(p, r)| (p.clone(), r)) else { break };
            lock(&r.region).commit()?;
            open.remove(&oldest);
        }
        let Some(region) = Region::open(path, create)? else { return Ok(None) };
        if region.damaged {
            let start = |p: &Path| -> Result<_> {
                let mut head = vec![];
                let f = File::open(p)?;
                Ok((f.metadata()?.len(), f.take(8192).read_to_end(&mut head)?, head))
            };
            keep_copy(path, |copy| Ok(start(copy)? == start(path)?))?;
        }
        let region = Arc::new(Mutex::new(region));
        open.insert(path.to_owned(), OpenRegion { region: region.clone(), last_use: now });
        Ok(Some(region))
    }
    fn read_chunk(&self, path: &Path, pos: ChunkPos) -> Result<Option<Nbt>> {
        let Some(r) = self.region(path, false)? else { return Ok(None) };
        let packed = lock(&r).read(pos)?;
        packed.map(|p| Nbt::read_file(&p.unpack()?)).transpose()
    }
    /// `None` removes the chunk.
    fn write_chunk(&self, path: &Path, pos: ChunkPos, packed: Option<Vec<u8>>) -> Result<()> {
        let key = (path.to_owned(), pos);
        let guard = lock(&self.guarded).get(&key).copied();
        match guard {
            Some(Guard::Always) => return Ok(()),
            Some(Guard::Copy) => {
                self.keep_chunk(path, pos).context("the damaged chunk on disk is not overwritten before there is a copy of it")?;
                lock(&self.guarded).remove(&key);
            }
            None => {}
        }
        match packed {
            Some(p) => {
                let r = self.region(path, true)?.context("no region")?;
                lock(&r).write(pos, p)
            }
            None => {
                if let Some(r) = self.region(path, false)? {
                    lock(&r).remove(pos);
                }
                Ok(())
            }
        }
    }
    /// Makes sure that a chunk we could not read exists in a copy of its file.
    fn keep_chunk(&self, path: &Path, pos: ChunkPos) -> Result<()> {
        let region = self.region(path, false)?;
        // nothing may change while it is copied
        let mut region = region.as_ref().map(|r| lock(r));
        let here = region.as_mut().map(|r| r.raw(pos)).transpose()?;
        if let Some(large) = region.as_ref().map(|r| r.external(pos)).filter(|p| p.exists()) {
            keep_copy(&large, |copy| Ok(fs::read(copy)? == fs::read(&large)?))?;
        }
        keep_copy(path, |copy| Ok(Region::open(copy, false)?.map(|mut c| c.raw(pos)).transpose()? == here))
    }
    /// Deals with a chunk that could not be read.
    fn guard(&self, path: &Path, pos: ChunkPos, e: &anyhow::Error) {
        let outdated = e.is::<OtherVersion>();
        if !outdated {
            match self.keep_chunk(path, pos) {
                Ok(()) => return,
                Err(e) => tracing::error!("could not make a copy of {}: {e:#}", path.display()),
            }
        }
        lock(&self.guarded).insert((path.to_owned(), pos), if outdated { Guard::Always } else { Guard::Copy });
    }

    fn load(&self, dim: Dim, pos: ChunkPos) -> Result<Option<Chunk>> {
        let path = self.region_path(dim, "region", pos);
        let read = || self.read_chunk(&path, pos)?.map_or(Ok(None), |n| read_chunk(dim, pos, n));
        let Some(mut c) = read().inspect_err(|e| {
            self.guard(&path, pos, e);
            if e.is::<OtherVersion>() {
                // its entities are as old
                self.guard(&self.region_path(dim, "entities", pos), pos, e);
            }
        })?
        else {
            return Ok(None);
        };
        c.entities.extend(self.load_entities(dim, pos));
        Ok(Some(c))
    }
    fn load_entities(&self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        let path = self.region_path(dim, "entities", pos);
        let read = || -> Result<Vec<Nbt>> {
            let Some(n) = self.read_chunk(&path, pos)? else { return Ok(vec![]) };
            check_version(&n)?;
            if let Some(Nbt::IntArray(p)) = n.get("Position") {
                ensure!(p[..] == [pos.0, pos.1], "belong to another chunk");
            }
            Ok(n.get("Entities").map_or(vec![], |e| e.as_list().to_vec()))
        };
        read().unwrap_or_else(|e| {
            tracing::error!("the entities of chunk {pos:?} in {} can't be read: {e:#}", dim.name());
            self.guard(&path, pos, &e);
            vec![]
        })
    }
    /// Finds the chunks that were saved by versions with another format.
    fn outdated(&self) -> Result<Outdated> {
        let mut files = vec![];
        for dim in Dim::ALL {
            for kind in ["region", "entities"] {
                let some = self.region_path(dim, kind, (0, 0));
                match some.parent().map(fs::read_dir) {
                    Some(Ok(dir)) => {
                        let regions = dir.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "mca"));
                        files.extend(regions.map(|p| (dim, kind == "region", p)));
                    }
                    _ => continue,
                }
            }
        }
        let (next, found) = (AtomicUsize::new(0), Mutex::new(Outdated::default()));
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()).min(files.len()) {
                s.spawn(|| {
                    while let Some((dim, blocks, path)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let mut name =
                            path.file_name().and_then(|n| n.to_str()).unwrap_or("").split('.').skip(1).map_while(|n| n.parse::<i32>().ok());
                        let (Some(x), Some(z), Ok(Some(mut r))) = (name.next(), name.next(), Region::open(path, false)) else { continue };
                        let all: Vec<ChunkPos> = r.chunks().map(|c| (x * 32 + c.0, z * 32 + c.1)).collect();
                        // damaged ones are dealt with when they are loaded
                        for pos in all {
                            let Ok(Some(chunk)) = r.read(pos) else { continue };
                            if chunk.version().is_some_and(|v| v < LAST_CHANGE || v > DATA_VERSION as i64) {
                                lock(&found).old.push((path.clone(), pos));
                            } else if *blocks && chunk.unpack().is_ok_and(|n| is_unfinished(&n)) {
                                lock(&found).unfinished.push((*dim, pos));
                            }
                        }
                    }
                });
            }
        });
        Ok(found.into_inner().unwrap_or_else(|e| e.into_inner()))
    }
    fn pack(data: &Data) -> Result<Ready> {
        Ok(match data {
            Data::Chunk(c) => {
                let entities = || compound! { "DataVersion" => DATA_VERSION, "Position" => vec![c.pos.0, c.pos.1], "Entities" => c.entities.clone() };
                let pack = |n: Nbt| Region::pack(&n.write_file());
                // without knowing them, the stored ones are the best we have
                let entities = (!c.entities_live).then(|| (!c.entities.is_empty()).then(|| pack(entities())).transpose()).transpose()?;
                Ready::Chunk(pack(write_chunk(c))?, entities)
            }
            Data::File(n) => {
                let mut gz = vec![];
                GzEncoder::new(&n.write_file()[..], Compression::default()).read_to_end(&mut gz)?;
                Ready::File(gz)
            }
            Data::Text(t) => Ready::File(t.as_bytes().to_vec()),
        })
    }
    fn write(&self, key: &Key, data: &Data, ready: Ready) -> Result<()> {
        match (key, ready) {
            (Key::Chunk(dim, pos), Ready::Chunk(chunk, entities)) => {
                self.write_chunk(&self.region_path(*dim, "region", *pos), *pos, Some(chunk))?;
                if let Some(e) = entities {
                    self.write_chunk(&self.region_path(*dim, "entities", *pos), *pos, e)?;
                }
                // where beds, bells and the like are, for vanilla, which finds them again if nothing is stored
                self.write_chunk(&self.region_path(*dim, "poi", *pos), *pos, None)?;
            }
            (Key::File(name), Ready::File(bytes)) => {
                let path = self.dir.join(name);
                let old = path.with_file_name(old_name(name));
                replace_file(&path, &bytes, matches!(data, Data::File(_)).then_some(&old))?;
            }
            _ => bail!("mismatched job"),
        }
        Ok(())
    }
    fn commit(&self) -> Result<()> {
        let open: Vec<_> = lock(&self.regions).values().map(|r| r.region.clone()).collect();
        open.iter().try_for_each(|r| lock(r).commit())
    }

    fn write_loop(&self) {
        let mut since_commit = 0;
        let mut q = lock(&self.queue);
        loop {
            if q.order.is_empty() {
                if !q.idle {
                    drop(q);
                    let done = self.commit();
                    if let Err(e) = &done {
                        tracing::error!("could not save the world: {e:#}");
                    }
                    since_commit = 0;
                    q = lock(&self.queue);
                    q.uncommitted = done.is_err();
                    if q.order.is_empty() {
                        q.idle = true;
                        self.changed.notify_all();
                    }
                } else if q.stop {
                    return;
                } else if q.failed.is_empty() && !q.uncommitted {
                    q = self.changed.wait(q).unwrap_or_else(|e| e.into_inner());
                } else {
                    let (mut again, pause) = self.changed.wait_timeout(q, RETRY).unwrap_or_else(|e| e.into_inner());
                    if pause.timed_out() {
                        again.retry();
                    }
                    q = again;
                }
                continue;
            }
            // one after the other while people play, on all cores when somebody waits or it is more than one can manage
            let threads = if q.flushing || q.order.len() > BACKLOG { std::thread::available_parallelism().map_or(1, |n| n.get()) } else { 1 };
            let many = q.order.len().min(if threads > 1 { threads * 16 } else { 1 });
            let keys: Vec<Key> = q.order.drain(..many).collect();
            let take = |key: Key| {
                let job = q.jobs.get_mut(&key)?;
                job.waiting = false;
                Some((key, job.data.clone()))
            };
            let jobs: Vec<(Key, Data)> = keys.into_iter().filter_map(take).collect();
            drop(q);
            let pack = |jobs: &[(Key, Data)]| jobs.iter().map(|(_, d)| Self::pack(d)).collect::<Vec<_>>();
            let ready: Vec<Result<Ready>> = std::thread::scope(|s| {
                let mut parts = jobs.chunks(jobs.len().div_ceil(threads).max(1));
                let own = parts.next().unwrap_or_default();
                let others: Vec<_> = parts.map(|p| s.spawn(move || pack(p))).collect();
                let mut all = pack(own);
                others.into_iter().for_each(|t| all.extend(t.join().unwrap_or_else(|e| std::panic::resume_unwind(e))));
                all
            });
            for ((key, data), ready) in jobs.into_iter().zip(ready) {
                let mut result = ready.and_then(|r| self.write(&key, &data, r));
                since_commit += 1;
                if since_commit >= COMMIT_EVERY {
                    since_commit = 0;
                    result = result.and(self.commit());
                }
                let mut q = lock(&self.queue);
                // a newer version may have arrived meanwhile
                let current = q.jobs.get(&key).is_some_and(|j| !j.waiting);
                match result {
                    Err(e) => {
                        tracing::error!("could not save {key:?}: {e:#}");
                        if current {
                            q.failed.push(key);
                        }
                    }
                    Ok(()) if current => drop(q.jobs.remove(&key)),
                    Ok(()) => {}
                }
            }
            q = lock(&self.queue);
        }
    }
}

/// `level.dat` -> `level.dat_old`, as in vanilla.
fn old_name(path: &str) -> String {
    format!("{}_old", path.rsplit('/').next().unwrap_or(path))
}

/// Gives a file that makes no sense another name, so that it isn't overwritten.
fn set_aside(path: &Path) -> Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let free =
        (1..).map(|n| path.with_file_name(if n == 1 { format!("{name}_damaged") } else { format!("{name}_damaged{n}") })).find(|p| !p.exists());
    if let Some(to) = free.filter(|_| path.exists()) {
        fs::rename(path, &to)?;
        tracing::warn!("kept the damaged file as {}", to.display());
    }
    Ok(())
}

/// Keeps a copy of a region file we could not read completely, before anything in it is overwritten. `enough` tells
/// whether an earlier copy does.
fn keep_copy(path: &Path, mut enough: impl FnMut(&Path) -> Result<bool>) -> Result<()> {
    for n in 1.. {
        let mut copy = path.to_owned().into_os_string();
        copy.push(if n == 1 { ".damaged".into() } else { format!(".damaged{n}") });
        let copy = PathBuf::from(copy);
        if copy.exists() {
            if enough(&copy).unwrap_or(false) {
                break;
            }
            continue;
        }
        let mut new = copy.clone().into_os_string();
        new.push(".tmp");
        if let Err(e) = fs::copy(path, &new).and_then(|_| File::open(&new)?.sync_all()).and_then(|_| fs::rename(&new, &copy)) {
            let _ = fs::remove_file(&new);
            return Err(e.into());
        }
        tracing::warn!("kept a copy of the damaged file as {}", copy.display());
        break;
    }
    Ok(())
}

/// Chunks that only vanilla can convert.
#[derive(Default)]
pub struct Outdated {
    /// Saved by versions with another format, with the region file that each is in.
    pub old: Vec<(PathBuf, ChunkPos)>,
    /// Converted, but vanilla wants to generate parts of them again when they are loaded.
    pub unfinished: Vec<(Dim, ChunkPos)>,
}
impl Outdated {
    pub fn count(&self) -> usize {
        self.old.len() + self.unfinished.len()
    }
}
/// What vanilla notes in such a chunk.
const RETROGEN: &str = "retrogen";
/// Whether somebody may have been in the unfinished chunk. Others are as good as new, and get generated again.
fn was_visited(n: &Nbt) -> bool {
    let target = n.get(RETROGEN).and_then(|r| r.str("target_status")).map_or("", gourd_data::strip_ns);
    ["features", "initialize_light", "light", "spawn", "full"].contains(&target) && n.str("status").map(gourd_data::strip_ns) != Some("full")
}
fn is_unfinished(chunk: &[u8]) -> bool {
    // most chunks don't have the word in them at all
    chunk.windows(RETROGEN.len()).any(|w| w == RETROGEN.as_bytes()) && Nbt::read_file(chunk).is_ok_and(|n| was_visited(&n))
}

/// The chunk has to be converted by vanilla.
#[derive(Debug)]
struct OtherVersion(i64);
impl std::fmt::Display for OtherVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let age = if self.0 <= DATA_VERSION as i64 { "an older" } else { "a newer" };
        write!(f, "saved by {age} version of Minecraft (data version {}). It stays on disk as it is, and what happens there is not saved", self.0)
    }
}
impl std::error::Error for OtherVersion {}
fn check_version(n: &Nbt) -> Result<()> {
    let v = n.i64("DataVersion").unwrap_or(0);
    if (LAST_CHANGE..=DATA_VERSION as i64).contains(&v) { Ok(()) } else { Err(OtherVersion(v).into()) }
}

impl Storage for Anvil {
    fn load(&self, dim: Dim, pos: ChunkPos) -> Result<Option<Chunk>> {
        let pending = lock(&self.shared.queue).jobs.get(&Key::Chunk(dim, pos)).map(|j| j.data.clone());
        if let Some(Data::Chunk(saved)) = pending {
            let mut c = Chunk { dirty: false, entities_live: false, ..(*saved).clone() };
            if saved.entities_live {
                c.entities = self.shared.load_entities(dim, pos);
            }
            return Ok(Some(c));
        }
        self.shared.load(dim, pos)
    }
    fn entities(&self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        self.shared.load_entities(dim, pos)
    }
    fn save(&self, dim: Dim, chunk: &Chunk) -> Result<()> {
        self.enqueue(Key::Chunk(dim, chunk.pos), Data::Chunk(Arc::new(chunk.clone())));
        Ok(())
    }
    fn read_file(&self, path: &str) -> Result<Option<Nbt>> {
        if let Some(Job { data: Data::File(n), .. }) = lock(&self.shared.queue).jobs.get(&Key::File(path.to_owned())) {
            return Ok(Some((**n).clone()));
        }
        let read = |p: &Path| -> Result<Option<Nbt>> {
            let f = match File::open(p) {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                f => f?,
            };
            let mut raw = vec![];
            GzDecoder::new(f).take(256 << 20).read_to_end(&mut raw)?;
            Nbt::read_file(&raw).map(Some)
        };
        let path = self.shared.dir.join(path);
        let old = path.with_file_name(old_name(&path.to_string_lossy()));
        match read(&path) {
            Ok(Some(n)) => Ok(Some(n)),
            now => {
                if let Err(e) = &now {
                    tracing::error!("{} is damaged ({e:#}), trying the previous version", path.display());
                    set_aside(&path)?;
                }
                match (read(&old), now) {
                    (Ok(None), Ok(_)) => Ok(None),
                    (Ok(Some(n)), _) => Ok(Some(n)),
                    (Ok(None), Err(e)) => Err(e.context(format!("{} is damaged and there is no backup", path.display()))),
                    (Err(e), _) => {
                        set_aside(&old)?;
                        Err(e.context(format!("the backup of {} is damaged, too", path.display())))
                    }
                }
            }
        }
    }
    fn write_file(&self, path: &str, data: Nbt) -> Result<()> {
        self.enqueue(Key::File(path.to_owned()), Data::File(Arc::new(data)));
        Ok(())
    }
    fn read_text(&self, path: &str) -> Result<Option<String>> {
        if let Some(Job { data: Data::Text(t), .. }) = lock(&self.shared.queue).jobs.get(&Key::File(path.to_owned())) {
            return Ok(Some(t.to_string()));
        }
        match fs::read_to_string(self.shared.dir.join(path)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            // not even text
            Err(e) if e.kind() == ErrorKind::InvalidData => set_aside(&self.shared.dir.join(path)).and(Err(e.into())),
            t => Ok(Some(t?)),
        }
    }
    fn set_aside(&self, path: &str) -> Result<()> {
        set_aside(&self.shared.dir.join(path))
    }
    fn write_text(&self, path: &str, text: String) -> Result<()> {
        self.enqueue(Key::File(path.to_owned()), Data::Text(text.into()));
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        let mut q = lock(&self.shared.queue);
        q.retry();
        q.flushing = true;
        self.shared.changed.notify_all();
        while !q.idle {
            q = self.shared.changed.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        q.flushing = false;
        ensure!(q.failed.is_empty(), "{} chunks or files could not be saved", q.failed.len());
        ensure!(!q.uncommitted, "the last changes may not be on disk");
        Ok(())
    }
}

/// Root keys we write ourselves or that vanilla recreates. Everything else is kept as it is.
const CHUNK_KEYS: [&str; 15] = [
    "DataVersion",
    "xPos",
    "yPos",
    "zPos",
    "LastUpdate",
    "status",
    "Status",
    "sections",
    "isLightOn",
    "block_entities",
    "block_ticks",
    "fluid_ticks",
    "Heightmaps",
    "entities",
    LIGHT_KEY.0,
];

/// Reads a chunk. `None` if vanilla had not finished generating it.
fn read_chunk(dim: Dim, pos: ChunkPos, mut n: Nbt) -> Result<Option<Chunk>> {
    check_version(&n)?;
    let status = n.str("status").context("no status")?;
    if gourd_data::strip_ns(status) != "full" {
        ensure!(!was_visited(&n), OtherVersion(n.i64("DataVersion").unwrap_or(0)));
        return Ok(None);
    }
    ensure!((n.i64("xPos"), n.i64("zPos")) == (Some(pos.0 as i64), Some(pos.1 as i64)), "belongs to another position");
    let mut c = Chunk::new(dim, pos);
    c.lit = n.i64(LIGHT_KEY.0) == Some(LIGHT_KEY.1 as i64);
    if c.lit {
        c.sky_light.fill(Light::Uniform(0));
    }
    let mut kept = Kept::default();
    let unknown = |what: &str| tracing::warn!("chunk {pos:?} in {}: unknown {what} is kept, but not shown", dim.name());
    for s in n.get("sections").context("no sections")?.as_list() {
        let y = s.i64("Y").context("section without Y")? * 16 - dim.min_y() as i64;
        let i = usize::try_from(y / 16 + 1).ok().filter(|i| *i <= c.sections.len() + 1);
        let Some(i) = i.filter(|i| (1..=c.sections.len()).contains(i) || s.get("block_states").is_none()) else {
            kept.sections.extend(s.get("block_states").is_some().then(|| s.clone()));
            continue;
        };
        if let Some(section) = i.checked_sub(1).and_then(|i| c.sections.get_mut(i)) {
            let known = |what: &str, n: &Nbt, id: Option<u16>| {
                if id.is_none() {
                    unknown(&format!("{what} {n:?}"));
                }
                id
            };
            if let Some(n) = s.get("block_states") {
                let (cells, rest) = read_cells(n, 4, Kept::BLOCK, |n| known("block", n, read_state(n)))?;
                section.states = cells;
                kept.blocks.extend(rest.map(|r| (i - 1, r)));
            }
            if let Some(n) = s.get("biomes") {
                let id = |n: &Nbt| n.as_str().and_then(|b| gourd_data::id_of("worldgen/biome", b));
                let (cells, rest) = read_cells(n, 1, Kept::BIOME, |n| known("biome", n, id(n)))?;
                section.biomes = cells;
                kept.biomes.extend(rest.map(|r| (i - 1, r)));
            }
        }
        if c.lit && i < c.sky_light.len() {
            for (key, l) in [("SkyLight", &mut c.sky_light[i]), ("BlockLight", &mut c.block_light[i])] {
                if let Some(Nbt::ByteArray(b)) = s.get(key) {
                    *l = Light::Data(b[..].try_into().map(Box::new).context("bad light data")?);
                    l.compact();
                }
            }
        }
    }
    for be in n.get("block_entities").map_or(&[][..], Nbt::as_list) {
        match BlockEntity::from_nbt(be.clone()) {
            Some((p, be)) if (p.0 >> 4, p.2 >> 4) == pos => drop(c.block_entities.insert(p, be)),
            _ => {
                unknown(&format!("block entity {:?}", be.str("id")));
                let at = be.i64("x").zip(be.i64("y")).zip(be.i64("z")).map(|((x, y), z)| (x as i32, y as i32, z as i32));
                let at = at.filter(|p| (p.0 >> 4, p.2 >> 4) == pos);
                kept.block_entities.push((at.map(|p| (p, c.get(p.0, p.1, p.2))), be.clone()));
            }
        }
    }
    for (key, fluids) in [("block_ticks", false), ("fluid_ticks", true)] {
        for t in n.get(key).map_or(&[][..], Nbt::as_list) {
            let name = t.str("i").unwrap_or("");
            // older versions and earlier Gourds gave flowing fluids a name of their own, vanilla has only the one now
            let block = gourd_data::block_by_name(&if fluids { name.replace("flowing_", "") } else { name.to_owned() });
            match (block, t.i64("x"), t.i64("y"), t.i64("z")) {
                (Some(b), Some(x), Some(y), Some(z)) => {
                    c.ticks.push(((x as i32, y as i32, z as i32), b.id, t.i64("t").unwrap_or(1) as i32));
                }
                _ if fluids => kept.fluid_ticks.push(t.clone()),
                _ => kept.block_ticks.push(t.clone()),
            }
        }
    }
    // normally in their own file, but vanilla accepts them here too
    c.entities = n.get("entities").map_or(vec![], |e| e.as_list().to_vec());
    if let Nbt::Compound(root) = &mut n {
        c.extra = root.extract_if(.., |(k, _)| !CHUNK_KEYS.contains(&&k[..])).collect();
    }
    let Kept { blocks, biomes, block_entities, block_ticks, fluid_ticks, sections } = &kept;
    let all = [blocks.len(), biomes.len(), block_entities.len(), block_ticks.len(), fluid_ticks.len(), sections.len()];
    if all != [0; 6] {
        c.kept = Some(Box::new(kept));
    }
    c.dirty = false;
    Ok(Some(c))
}

fn write_chunk(c: &Chunk) -> Nbt {
    let min = c.dim.min_y() >> 4;
    let nothing = Kept::default();
    let kept = c.kept.as_deref().unwrap_or(&nothing);
    let of = |all: &[(usize, KeptCells)], section: usize| all.iter().position(|k| k.0 == section);
    let mut sections: Vec<Nbt> = (0..c.sky_light.len())
        .map(|i| {
            let mut n = compound! { "Y" => (min + i as i32 - 1) as i8 };
            if let Some(Section { states, biomes }) = i.checked_sub(1).and_then(|i| c.sections.get(i)) {
                let rest = of(&kept.blocks, i - 1).map(|k| (&kept.blocks[k].1, Kept::BLOCK));
                n.set("block_states", write_cells(states, rest, 4, state_nbt));
                let rest = of(&kept.biomes, i - 1).map(|k| (&kept.biomes[k].1, Kept::BIOME));
                n.set("biomes", write_cells(biomes, rest, 1, |b| format!("minecraft:{}", gourd_data::name_of("worldgen/biome", b)).into()));
            }
            for (key, l) in [("SkyLight", &c.sky_light[i]), ("BlockLight", &c.block_light[i])] {
                match l {
                    Light::Uniform(0) => {}
                    _ if !c.lit => {}
                    Light::Uniform(v) => n.set(key, Nbt::ByteArray(vec![v | v << 4; 2048])),
                    Light::Data(d) => n.set(key, Nbt::ByteArray(d.to_vec())),
                }
            }
            n
        })
        .collect();
    sections.extend(kept.sections.iter().cloned());
    let ticks = |fluids: bool| {
        let list = c.ticks.iter().filter(|(_, b, _)| is_fluid(*b) == fluids).map(|&((x, y, z), block, delay)| {
            let id = format!("minecraft:{}", gourd_data::block(block).name);
            compound! { "i" => id, "x" => x, "y" => y, "z" => z, "t" => delay, "p" => 0 }
        });
        list.chain(if fluids { &kept.fluid_ticks } else { &kept.block_ticks }.iter().cloned()).collect::<Vec<_>>()
    };
    let block_entities = c.block_entities.iter().map(|(p, b)| b.to_nbt(*p));
    let still =
        kept.block_entities.iter().filter(|(at, _)| at.is_none_or(|(p, state)| c.get(p.0, p.1, p.2) == state && !c.block_entities.contains_key(&p)));
    let mut n = compound! {
        "DataVersion" => DATA_VERSION,
        "xPos" => c.pos.0,
        "yPos" => min,
        "zPos" => c.pos.1,
        "LastUpdate" => 0i64,
        "status" => "minecraft:full",
        "sections" => sections,
        "block_entities" => block_entities.chain(still.map(|b| b.1.clone())).collect::<Vec<_>>(),
        "block_ticks" => ticks(false),
        "fluid_ticks" => ticks(true),
        "Heightmaps" => Nbt::Compound(vec![]), // vanilla fills them in
    };
    if c.lit {
        n.set("isLightOn", true);
        n.set(LIGHT_KEY.0, LIGHT_KEY.1);
    }
    if let Nbt::Compound(root) = &mut n {
        root.extend(c.extra.iter().cloned());
    }
    n
}

fn is_fluid(block: u16) -> bool {
    [gourd_data::block::WATER, gourd_data::block::LAVA].contains(&block)
}

/// A block's name if it is in its default state, otherwise `{id, properties}`.
pub fn state_nbt(s: State) -> Nbt {
    let b = gourd_data::block_of(s);
    let id = format!("minecraft:{}", b.name);
    if s == b.default {
        return id.into();
    }
    let props = b.props.iter().map(|p| (p.name.to_owned(), gourd_data::prop(s, p.name).unwrap_or("").into()));
    compound! { "id" => id, "properties" => Nbt::Compound(props.collect()) }
}
/// Unknown properties are ignored.
fn read_state(n: &Nbt) -> Option<State> {
    let mut s = gourd_data::block_by_name(gourd_data::strip_ns(n.as_str().or(n.str("id"))?))?.default;
    if let Some(Nbt::Compound(props)) = n.get("properties") {
        for (k, v) in props {
            s = gourd_data::with(s, k, v.as_str().unwrap_or(""));
        }
    }
    Some(s)
}

/// Reads a paletted container. Values that `value` doesn't know become `placeholder` and are returned separately.
fn read_cells(n: &Nbt, min_bits: u32, placeholder: u16, mut value: impl FnMut(&Nbt) -> Option<u16>) -> Result<(Cells, Option<KeptCells>)> {
    let names = n.get("palette").context("no palette")?.as_list();
    let mut kept = KeptCells { palette: vec![], ids: Box::new([0; 4096]) };
    let palette: Vec<(u16, u16)> = names
        .iter()
        .map(|n| {
            value(n).map_or_else(
                || {
                    kept.palette.push(n.clone());
                    (placeholder, kept.palette.len() as u16)
                },
                |v| (v, 0),
            )
        })
        .collect();
    let cells = match palette[..] {
        [] => bail!("empty palette"),
        [(v, id)] => {
            kept.ids.fill(id);
            Cells::Uniform(v)
        }
        _ => {
            let Some(Nbt::LongArray(data)) = n.get("data") else { bail!("no data") };
            let bits = bits_for(palette.len()).max(min_bits) as usize;
            let per = 64 / bits;
            ensure!(data.len() == 4096usize.div_ceil(per), "{} longs for a palette of {}", data.len(), palette.len());
            let mut out = Box::new([0; 4096]);
            for (i, (o, k)) in out.iter_mut().zip(kept.ids.iter_mut()).enumerate() {
                let v = data[i / per] as u64 >> (i % per * bits) & ((1 << bits) - 1);
                (*o, *k) = *palette.get(v as usize).context("bad palette index")?;
            }
            Cells::Dense(out)
        }
    };
    Ok((cells, (!kept.palette.is_empty()).then_some(kept)))
}
/// `kept` comes with its placeholder: where that still is, the original goes back.
fn write_cells(c: &Cells, kept: Option<(&KeptCells, u16)>, min_bits: u32, value: impl Fn(u16) -> Nbt) -> Nbt {
    let mut ids = [0; 4096];
    let palette: Vec<Nbt> = match (kept, c) {
        (None, Cells::Uniform(v)) => vec![value(*v)],
        (None, _) => c.indexed(&mut ids).into_iter().map(value).collect(),
        (Some((kept, placeholder)), _) => {
            let mut palette = vec![];
            let mut places: HashMap<(u16, u16), u16> = HashMap::default();
            for (i, id) in ids.iter_mut().enumerate() {
                let v = c.get(i);
                let old = if v == placeholder { kept.ids[i] } else { 0 };
                *id = *places.entry((v, old)).or_insert_with(|| {
                    palette.push(if old == 0 { value(v) } else { kept.palette[old as usize - 1].clone() });
                    palette.len() as u16 - 1
                });
            }
            palette
        }
    };
    if palette.len() == 1 {
        return compound! { "palette" => palette };
    }
    let bits = bits_for(palette.len()).max(min_bits);
    let data = ids.chunks(64 / bits as usize).map(|c| c.iter().rev().fold(0u64, |a, v| a << bits | *v as u64) as i64);
    compound! { "data" => data.collect::<Vec<_>>(), "palette" => palette }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{biome, block_entity, item, state};
    use gourd_protocol::ItemStack;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("gourd-anvil-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            Self(d)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn same(a: &Chunk, b: &Chunk) {
        assert_eq!(a.sections, b.sections);
        assert_eq!((&a.sky_light, &a.block_light, a.lit), (&b.sky_light, &b.block_light, b.lit));
        assert_eq!((&a.block_entities, &a.entities, &a.ticks, &a.extra), (&b.block_entities, &b.entities, &b.ticks, &b.extra));
    }
    fn sample(dim: Dim, pos: ChunkPos) -> Chunk {
        let mut c = Chunk::new(dim, pos);
        let (x, y, z) = (pos.0 * 16, dim.min_y(), pos.1 * 16);
        // sections with 2, 3 and very many different states
        for i in 0..256 {
            c.set(i & 15, y, i >> 4, state::STONE);
        }
        c.set(5, y + 20, 5, state::TORCH);
        c.set(6, y + 20, 5, gourd_data::parse_state("oak_stairs[facing=west,half=top]").unwrap());
        for i in 0..4096 {
            c.set(i & 15, y + 32 + (i >> 8), i >> 4 & 15, i as u16 + 1);
            c.set_biome(i & 15, y + (i >> 8), i >> 4 & 15, [biome::PLAINS, biome::DESERT, biome::RIVER][i as usize % 3]);
            c.set_biome(i & 15, y + 16 + (i >> 8), i >> 4 & 15, (i % 40) as u16);
        }
        let mut chest = BlockEntity::new(block_entity::CHEST, 27);
        chest.items[13] = ItemStack::new(item::DIAMOND, 5);
        chest.nbt.set("CustomName", "Loot");
        c.block_entities.insert((x + 1, y + 1, z + 1), chest);
        let mut jukebox = BlockEntity::new(block_entity::JUKEBOX, 1);
        jukebox.items[0] = ItemStack::new(item::MUSIC_DISC_13, 1);
        c.block_entities.insert((x + 2, y + 1, z + 1), jukebox);
        c.entities.push(compound! { "id" => "minecraft:pig" });
        c.ticks = vec![((x, y, z), gourd_data::block::REPEATER, 2), ((x + 1, y, z), gourd_data::block::WATER, 5)];
        c.extra.push(("structures".into(), compound! { "References" => Nbt::Compound(vec![]) }));
        crate::light::prepare(&mut c);
        c
    }

    #[test]
    fn chunks_round_trip() {
        let t = Temp::new("round");
        let chunks: Vec<Chunk> = Dim::ALL.into_iter().flat_map(|d| [(0, 0), (-1, 31), (-33, 5)].map(|p| sample(d, p))).collect();
        let a = Anvil::open(&t.0).unwrap();
        for c in &chunks {
            a.save(c.dim, c).unwrap();
            same(&a.load(c.dim, c.pos).unwrap().unwrap(), c); // probably still in the queue
        }
        a.flush().unwrap();
        drop(a);
        assert!(t.0.join("dimensions/minecraft/the_nether/entities/r.-1.0.mca").exists());
        let a = Anvil::open(&t.0).unwrap();
        for c in &chunks {
            let l = a.load(c.dim, c.pos).unwrap().unwrap();
            assert!(!l.dirty);
            same(&l, c);
        }
        assert!(a.load(Dim::End, (7, 7)).unwrap().is_none());
        assert!(a.load(Dim::End, (700, 7)).unwrap().is_none());
        // without entities the stored ones go away, unless they are still out in the world
        let mut c = chunks[0].clone();
        c.entities.clear();
        c.entities_live = true;
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        assert_eq!(a.load(c.dim, c.pos).unwrap().unwrap().entities.len(), 1);
        c.entities_live = false;
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        assert!(a.load(c.dim, c.pos).unwrap().unwrap().entities.is_empty());
    }

    #[test]
    fn foreign_chunks() {
        let c = sample(Dim::Overworld, (3, 4));
        let read = |n: &Nbt| read_chunk(Dim::Overworld, (3, 4), n.clone());
        let n = write_chunk(&c);
        // vanilla does not know our light marker
        let mut v = n.clone();
        v.set(LIGHT_KEY.0, 0);
        assert!(!read(&v).unwrap().unwrap().lit);
        for status in ["minecraft:noise", "minecraft:empty"] {
            v.set("status", status);
            assert!(read(&v).unwrap().is_none());
        }
        for version in [2000, DATA_VERSION + 1] {
            let mut v = n.clone();
            v.set("DataVersion", version);
            assert!(read(&v).is_err());
        }
        assert!(read_chunk(Dim::Overworld, (3, 5), n.clone()).is_err());
    }

    /// What a mod or data pack adds goes back where it was.
    #[test]
    fn unknown_things_are_kept() {
        let n = write_chunk(&sample(Dim::Overworld, (0, 0)));
        let thing = compound! { "id" => "mod:thing", "properties" => compound! { "side" => "up" } };
        let machine = compound! { "id" => "mod:machine", "x" => 1, "y" => -64, "z" => 0, "power" => 9 };
        let tick = compound! { "i" => "mod:thing", "x" => 2, "y" => -64, "z" => 0, "t" => 3, "p" => -1 };
        let above = compound! { "Y" => 30i8, "block_states" => compound! { "palette" => vec![Nbt::from("minecraft:stone")] } };
        let mut v = n.clone();
        let mut sections = n.get("sections").unwrap().as_list().to_vec();
        sections[1].set(
            "block_states",
            compound! {
                "palette" => vec![Nbt::from("minecraft:oak_log"), thing.clone(), Nbt::from("minecraft:bedrock")],
                "data" => vec![0x1111_1111_1111_1210i64; 256],
            },
        );
        sections[1].set("biomes", compound! { "palette" => vec![Nbt::from("mod:moor")] });
        sections[2].set("block_states", compound! { "palette" => vec![thing.clone()] });
        sections.push(above.clone());
        v.set("sections", sections);
        v.set("block_entities", vec![machine.clone()]);
        v.set("block_ticks", vec![tick.clone()]);

        let read = |n: &Nbt| read_chunk(Dim::Overworld, (0, 0), n.clone()).unwrap().unwrap();
        let mut c = read(&v);
        assert_eq!([0, 1, 2].map(|x| c.get(x, -64, 0)), [state::OAK_LOG, Kept::BLOCK, state::BEDROCK]);
        c.compact();
        let again = write_chunk(&c);
        let name = |n: &Nbt, x: usize| {
            let s = n.get("sections").unwrap().as_list()[1].get("block_states").unwrap();
            let palette = s.get("palette").unwrap().as_list();
            let Some(Nbt::LongArray(d)) = s.get("data") else { panic!() };
            palette[(d[0] >> (4 * x) & 15) as usize].clone()
        };
        assert_eq!([0, 1, 2, 3].map(|x| name(&again, x)), ["minecraft:oak_log".into(), thing.clone(), "minecraft:bedrock".into(), thing.clone()]);
        let all = again.get("sections").unwrap().as_list();
        assert_eq!(all[1].get("biomes"), Some(&compound! { "palette" => vec![Nbt::from("mod:moor")] }));
        assert_eq!(all[2].get("block_states"), Some(&compound! { "palette" => vec![thing.clone()] }));
        assert_eq!(all.last(), Some(&above));
        assert_eq!(again.get("block_entities").unwrap().as_list(), [machine]);
        assert_eq!(again.get("block_ticks").unwrap().as_list(), [tick]);
        // what replaced it stays
        c.set(1, -64, 0, state::STONE);
        c.set(0, -48, 0, state::DIRT);
        let again = write_chunk(&c);
        assert_eq!([1, 3].map(|x| name(&again, x)), ["minecraft:stone".into(), thing]);
        assert_eq!(again.get("block_entities").unwrap().as_list(), []);
        assert_eq!(read(&again).get(0, -48, 0), state::DIRT);
    }

    #[test]
    fn fluids_tick_on() {
        let mut c = Chunk::new(Dim::Overworld, (0, 0));
        let flowing = gourd_data::with(state::WATER, "level", "3");
        let wet = gourd_data::with(state::OAK_FENCE, "waterlogged", "true");
        for (x, s) in [state::WATER, flowing, wet, state::LAVA].into_iter().enumerate() {
            c.set(x as i32, 0, 0, s);
            c.ticks.push(((x as i32, 0, 0), if x == 3 { gourd_data::block::LAVA } else { gourd_data::block::WATER }, 1));
        }
        let n = write_chunk(&c);
        let names: Vec<_> = n.get("fluid_ticks").unwrap().as_list().iter().map(|t| t.str("i").unwrap()).collect();
        assert_eq!(names, ["minecraft:water", "minecraft:water", "minecraft:water", "minecraft:lava"]);
        assert_eq!(read_chunk(c.dim, c.pos, n).unwrap().unwrap().ticks, c.ticks);
    }

    #[test]
    fn damaged_chunks_are_backed_up() {
        let t = Temp::new("damaged");
        let c = sample(Dim::Overworld, (0, 0));
        let a = Anvil::open(&t.0).unwrap();
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        drop(a);
        let path = t.0.join("dimensions/minecraft/overworld/region/r.0.0.mca");
        let copies = || [1, 2, 3].map(|n| fs::read(path.with_extension(if n == 1 { "mca.damaged".into() } else { format!("mca.damaged{n}") })).ok());
        let mut b = fs::read(&path).unwrap();
        b[8192 + 200..8192 + 300].fill(0);
        fs::write(&path, &b).unwrap();
        let a = Anvil::open(&t.0).unwrap();
        assert!(a.load(c.dim, c.pos).is_err());
        assert!(a.load(c.dim, c.pos).is_err());
        assert_eq!(copies(), [Some(b), None, None]);
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        drop(a);
        // the next time something breaks, that needs a copy too; here the header is gone
        let mut b = fs::read(&path).unwrap();
        b[..4].fill(0xFF);
        fs::write(&path, &b).unwrap();
        let a = Anvil::open(&t.0).unwrap();
        assert!(a.load(c.dim, c.pos).unwrap().is_none());
        assert_eq!(copies()[1..], [Some(b), None]);
    }

    #[test]
    fn one_copy_is_enough() {
        let t = Temp::new("copies");
        let a = Anvil::open(&t.0).unwrap();
        for x in 0..9 {
            a.save(Dim::Overworld, &sample(Dim::Overworld, (x, 0))).unwrap();
        }
        a.flush().unwrap();
        drop(a);
        let path = t.0.join("dimensions/minecraft/overworld/region/r.0.0.mca");
        let mut b = fs::read(&path).unwrap();
        // lengths that can't be, and two that say the chunk is in a file of its own
        b[8192..].fill(0x77);
        let sector = |b: &[u8], i: usize| (u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()) >> 8) as usize * 4096;
        for i in [3, 4] {
            let at = sector(&b, i);
            b[at + 4] = 130;
        }
        fs::write(&path, &b).unwrap();
        let large = path.with_file_name("c.3.0.mcc");
        fs::write(&large, "noise").unwrap();
        let a = Anvil::open(&t.0).unwrap();
        for x in 0..9 {
            assert!(a.load(Dim::Overworld, (x, 0)).is_err());
            a.save(Dim::Overworld, &sample(Dim::Overworld, (x, 0))).unwrap();
            a.flush().unwrap();
        }
        drop(a);
        assert_eq!(fs::read(path.with_extension("mca.damaged")).unwrap(), b);
        assert!(!path.with_extension("mca.damaged2").exists());
        assert_eq!(fs::read(path.with_file_name("c.3.0.mcc.damaged")).unwrap(), b"noise");
        let a = Anvil::open(&t.0).unwrap();
        (0..9).for_each(|x| assert!(a.load(Dim::Overworld, (x, 0)).unwrap().is_some()));
    }

    /// The content of a chunk nobody could read or copy is not replaced by a new one.
    #[test]
    fn damaged_chunks_without_a_copy_stay() {
        let t = Temp::new("guard");
        let c = sample(Dim::Overworld, (0, 0));
        let a = Anvil::open(&t.0).unwrap();
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        drop(a);
        let path = t.0.join("dimensions/minecraft/overworld/region/r.0.0.mca");
        let copy = path.with_extension("mca.damaged");
        let mut b = fs::read(&path).unwrap();
        b[8192 + 200..8192 + 300].fill(0);
        fs::write(&path, &b).unwrap();
        // in place of a full disk: something is in the way
        let block = path.with_extension("mca.damaged.tmp");
        fs::create_dir(&block).unwrap();
        let a = Anvil::open(&t.0).unwrap();
        assert!(a.load(c.dim, c.pos).is_err());
        a.save(c.dim, &c).unwrap();
        assert!(a.flush().is_err());
        assert_eq!(fs::read(&path).unwrap(), b);
        fs::remove_dir(&block).unwrap();
        a.flush().unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b);
        same(&a.load(c.dim, c.pos).unwrap().unwrap(), &c);
        drop(a);
        same(&Anvil::open(&t.0).unwrap().load(c.dim, c.pos).unwrap().unwrap(), &c);
    }

    #[test]
    fn chunks_of_other_versions_stay() {
        let t = Temp::new("versions");
        let c = sample(Dim::Overworld, (40, 0));
        let a = Anvil::open(&t.0).unwrap();
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        assert_eq!(a.outdated().unwrap().count(), 0);
        drop(a);
        let path = t.0.join("dimensions/minecraft/overworld/region/r.1.0.mca");
        let mut r = Region::open(&path, false).unwrap().unwrap();
        let mut old = write_chunk(&c);
        old.set("DataVersion", 3465);
        r.write(c.pos, Region::pack(&old.write_file()).unwrap()).unwrap();
        r.commit().unwrap();
        let before = fs::read(&path).unwrap();
        let a = Anvil::open(&t.0).unwrap();
        assert_eq!(a.outdated().unwrap().count(), 1);
        assert!(a.load(c.dim, c.pos).is_err());
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    #[test]
    fn chunks_that_vanilla_did_not_finish_converting() {
        let t = Temp::new("retrogen");
        let half = |target: &str| {
            compound! {
                "DataVersion" => DATA_VERSION, "status" => "minecraft:noise_biomes",
                "retrogen" => compound! { "target_status" => target }
            }
        };
        let path = t.0.join("dimensions/minecraft/overworld/region/r.0.0.mca");
        let mut r = Region::open(&path, true).unwrap().unwrap();
        // in the first somebody was, the other was never finished before either
        r.write((1, 0), Region::pack(&half("minecraft:full").write_file()).unwrap()).unwrap();
        r.write((2, 0), Region::pack(&half("minecraft:terrain").write_file()).unwrap()).unwrap();
        r.commit().unwrap();
        let before = fs::read(&path).unwrap();
        let a = Anvil::open(&t.0).unwrap();
        assert_eq!(a.outdated().unwrap().unfinished, [(Dim::Overworld, (1, 0))]);
        assert!(a.load(Dim::Overworld, (1, 0)).is_err());
        assert!(a.load(Dim::Overworld, (2, 0)).unwrap().is_none());
        // it is not replaced with new land
        a.save(Dim::Overworld, &sample(Dim::Overworld, (1, 0))).unwrap();
        a.flush().unwrap();
        assert!(fs::read(&path).unwrap() == before);
    }

    /// A mob that walked away while the chunk waited to be written must not come back with it.
    #[test]
    fn waiting_chunks_have_no_old_entities() {
        let t = Temp::new("waiting");
        let mut c = sample(Dim::Overworld, (0, 0));
        let a = Anvil::open(&t.0).unwrap();
        a.save(c.dim, &c).unwrap();
        a.flush().unwrap();
        c.entities.clear();
        for _ in 0..50 {
            a.save(c.dim, &c).unwrap();
            assert_eq!(a.load(c.dim, c.pos).unwrap().unwrap().entities, []);
        }
    }

    #[test]
    fn many_threads() {
        let t = Temp::new("threads");
        let a = Anvil::open(&t.0).unwrap();
        std::thread::scope(|s| {
            for thread in 0..4 {
                let a = &a;
                s.spawn(move || {
                    for round in 0..40u16 {
                        for i in 0..4 {
                            // far apart, so region files get closed and opened again
                            let mut c = Chunk::new(Dim::Overworld, (thread * 9 + i * 32 * (round as i32 % 40), i));
                            c.set(0, 0, 0, round + 1);
                            a.save(c.dim, &c).unwrap();
                            assert_eq!(a.load(c.dim, c.pos).unwrap().unwrap().get(0, 0, 0), round + 1);
                        }
                    }
                });
            }
        });
        a.flush().unwrap();
        assert_eq!(a.load(Dim::Overworld, (0, 0)).unwrap().unwrap().get(0, 0, 0), 40);
        assert_eq!(a.load(Dim::Overworld, (9 + 32 * 39, 1)).unwrap().unwrap().get(0, 0, 0), 40);
    }

    #[test]
    fn files_and_session_lock() {
        let t = Temp::new("files");
        let a = Anvil::open(&t.0).unwrap();
        assert!(Anvil::open(&t.0).is_err());
        assert_eq!(a.read_file("players/data/x.dat").unwrap(), None);
        for i in 0..3 {
            a.write_file("players/data/x.dat", compound! { "i" => i }).unwrap();
            assert_eq!(a.read_file("players/data/x.dat").unwrap().unwrap().i64("i"), Some(i as i64));
            a.flush().unwrap();
        }
        a.write_text("players/stats/x.json", "{}".into()).unwrap();
        assert_eq!(a.read_text("players/stats/x.json").unwrap().as_deref(), Some("{}"));
        a.flush().unwrap();
        assert_eq!(a.read_text("players/stats/x.json").unwrap().as_deref(), Some("{}"));
        assert_eq!(a.read_text("players/stats/y.json").unwrap(), None);
        fs::write(t.0.join("players/data/x.dat"), b"garbage").unwrap();
        assert_eq!(a.read_file("players/data/x.dat").unwrap().unwrap().i64("i"), Some(1));
        // the backup is lost, too: both stay, also when the player gets a new file
        for f in ["x.dat", "x.dat_old"] {
            fs::write(t.0.join("players/data").join(f), f).unwrap();
        }
        assert!(a.read_file("players/data/x.dat").is_err());
        for i in 0..3 {
            a.write_file("players/data/x.dat", compound! { "i" => i }).unwrap();
            a.flush().unwrap();
        }
        let kept = ["x.dat_damaged", "x.dat_damaged2", "x.dat_old_damaged"].map(|f| fs::read(t.0.join("players/data").join(f)).unwrap());
        assert_eq!(kept, [&b"garbage"[..], b"x.dat", b"x.dat_old"]);
        fs::write(t.0.join("players/stats/x.json"), [0xFF, 0xFE]).unwrap();
        assert!(a.read_text("players/stats/x.json").is_err());
        assert_eq!(fs::read(t.0.join("players/stats/x.json_damaged")).unwrap(), [0xFF, 0xFE]);
        drop(a);
        Anvil::open(&t.0).unwrap();
    }
}
