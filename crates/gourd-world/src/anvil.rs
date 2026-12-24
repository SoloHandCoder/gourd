//! Worlds on disk, in the layout and format of vanilla.
//!
//! Writing happens on one background thread. What is waiting to be written stays readable, so a chunk that is loaded
//! again right after it was saved comes back with its latest content.
use crate::chunk::{Cells, Light, Section, bits_for};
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
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// Open region files. Each covers 512x512 blocks.
const MAX_OPEN: usize = 128;
/// Chunks written between two commits, if there is no pause earlier.
const COMMIT_EVERY: usize = 256;
/// Chunks that may wait to be written before more threads help; each takes some 60 KB until then.
const BACKLOG: usize = 1000;
/// Marks light computed by our engine. Vanilla drops the key when it saves, so chunks it touched get new light.
/// Change the number when the light rules change.
const LIGHT_KEY: (&str, i32) = ("gourd_light", 1);
/// First data version with the current chunk layout (1.18).
const OLDEST_CHUNK: i64 = 2860;
/// Blocks that got a new name since then.
const RENAMED: [(&str, &str); 2] = [("grass", "short_grass"), ("chain", "iron_chain")];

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
    /// Could not be written; tried again with the next `flush`.
    failed: Vec<Key>,
    /// Somebody waits for all of it.
    flushing: bool,
    /// Nothing is being written and everything is committed.
    idle: bool,
    stop: bool,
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
        });
        let s = shared.clone();
        let writer = std::thread::Builder::new().name("storage".into()).spawn(move || s.write_loop())?;
        Ok(Anvil { shared, writer: Some(writer), _lock: lock })
    }
    /// True for a folder that holds a world already.
    pub fn has_chunks(&self) -> bool {
        self.shared.dir.join("dimensions").exists() || self.shared.dir.join("region").exists()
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
fn lock_session(path: &Path) -> Result<File> {
    let in_use = || anyhow!("{} is locked: the world is open in another server or game", path.display());
    let mut f = File::options().create(true).truncate(false).write(true).open(path)?;
    f.try_lock().map_err(|_| in_use())?;
    // Java uses the other, independent kind of lock on Unix.
    #[cfg(unix)]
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
            let Some(oldest) = unused.min_by_key(|(_, r)| r.last_use).map(|(p, _)| p.clone()) else { break };
            if let Some(r) = open.remove(&oldest) {
                lock(&r.region).commit()?;
            }
        }
        let Some(region) = Region::open(path, create)? else { return Ok(None) };
        let region = Arc::new(Mutex::new(region));
        open.insert(path.to_owned(), OpenRegion { region: region.clone(), last_use: now });
        Ok(Some(region))
    }
    fn read_chunk(&self, path: &Path, pos: ChunkPos) -> Result<Option<Nbt>> {
        let Some(r) = self.region(path, false)? else { return Ok(None) };
        let packed = lock(&r).read(pos)?;
        packed.map(|p| Nbt::read_file(&p.unpack()?)).transpose()
    }
    fn write_chunk(&self, path: &Path, pos: ChunkPos, packed: Vec<u8>) -> Result<()> {
        let r = self.region(path, true)?.context("no region")?;
        lock(&r).write(pos, packed)
    }

    fn load(&self, dim: Dim, pos: ChunkPos) -> Result<Option<Chunk>> {
        let path = self.region_path(dim, "region", pos);
        let mut lossy = false;
        let chunk = match self.read_chunk(&path, pos) {
            Ok(Some(n)) => read_chunk(dim, pos, n, &mut lossy),
            Ok(None) => return Ok(None),
            Err(e) => Err(e),
        };
        if lossy || chunk.is_err() {
            keep_copy(&path);
        }
        let Some(mut c) = chunk? else { return Ok(None) };
        c.entities.extend(self.load_entities(dim, pos));
        Ok(Some(c))
    }
    fn load_entities(&self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        let path = self.region_path(dim, "entities", pos);
        match self.read_chunk(&path, pos) {
            Ok(n) => n.iter().filter_map(|n| n.get("Entities")).flat_map(Nbt::as_list).cloned().collect(),
            Err(e) => {
                tracing::error!("entities of chunk {pos:?} in {} are lost: {e:#}", dim.name());
                keep_copy(&path);
                vec![]
            }
        }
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
                self.write_chunk(&self.region_path(*dim, "region", *pos), *pos, chunk)?;
                let path = self.region_path(*dim, "entities", *pos);
                match entities {
                    Some(Some(e)) => self.write_chunk(&path, *pos, e)?,
                    Some(None) => {
                        if let Some(r) = self.region(&path, false)? {
                            lock(&r).remove(*pos);
                        }
                    }
                    None => {}
                }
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
                    if let Err(e) = self.commit() {
                        tracing::error!("could not save the world: {e:#}");
                    }
                    since_commit = 0;
                    q = lock(&self.queue);
                    if q.order.is_empty() {
                        q.idle = true;
                        self.changed.notify_all();
                    }
                } else if q.stop {
                    return;
                } else {
                    q = self.changed.wait(q).unwrap_or_else(|e| e.into_inner());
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

/// Keeps a copy of a region file we could not read completely, before anything in it is overwritten.
fn keep_copy(path: &Path) {
    let copy = path.with_extension("mca.damaged");
    if !copy.exists() {
        match fs::copy(path, &copy) {
            Ok(_) => tracing::warn!("kept a copy of the damaged file as {}", copy.display()),
            Err(e) => tracing::error!("could not back up {}: {e}", path.display()),
        }
    }
}

impl Storage for Anvil {
    fn load(&self, dim: Dim, pos: ChunkPos) -> Result<Option<Chunk>> {
        let pending = lock(&self.shared.queue).jobs.get(&Key::Chunk(dim, pos)).map(|j| j.data.clone());
        if let Some(Data::Chunk(c)) = pending {
            let mut c = Chunk { dirty: false, entities_live: false, ..(*c).clone() };
            if c.entities.is_empty() {
                c.entities = self.shared.load_entities(dim, pos);
            }
            return Ok(Some(c));
        }
        self.shared.load(dim, pos)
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
            Ok(None) => read(&old),
            Err(e) => {
                tracing::error!("{} is damaged ({e:#}), trying the previous version", path.display());
                fs::rename(&path, path.with_file_name(old_name(&path.to_string_lossy()).replace("_old", "_damaged")))?;
                read(&old).ok().flatten().map(Some).with_context(|| format!("{} is damaged and there is no backup", path.display()))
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
            t => Ok(Some(t?)),
        }
    }
    fn write_text(&self, path: &str, text: String) -> Result<()> {
        self.enqueue(Key::File(path.to_owned()), Data::Text(text.into()));
        Ok(())
    }
    fn flush(&self) -> Result<()> {
        let mut q = lock(&self.shared.queue);
        for key in std::mem::take(&mut q.failed) {
            if let Some(j) = q.jobs.get_mut(&key).filter(|j| !j.waiting) {
                j.waiting = true;
                q.order.push_back(key);
                q.idle = false;
            }
        }
        q.flushing = true;
        self.shared.changed.notify_all();
        while !q.idle {
            q = self.shared.changed.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        q.flushing = false;
        ensure!(q.failed.is_empty(), "{} chunks or files could not be saved", q.failed.len());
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

/// Reads a chunk. `None` if vanilla had not finished generating it. Sets `lossy` if something had to be left out.
fn read_chunk(dim: Dim, pos: ChunkPos, mut n: Nbt, lossy: &mut bool) -> Result<Option<Chunk>> {
    let version = n.i64("DataVersion").unwrap_or(0);
    ensure!(version >= OLDEST_CHUNK, "saved by a version before 1.18, open the world in vanilla and optimize it first");
    ensure!(version <= DATA_VERSION as i64, "saved by a newer version of Minecraft");
    let status = n.str("status").or(n.str("Status")).unwrap_or("empty");
    if gourd_data::strip_ns(status) != "full" {
        return Ok(None);
    }
    ensure!((n.i64("xPos"), n.i64("zPos")) == (Some(pos.0 as i64), Some(pos.1 as i64)), "belongs to another position");
    let mut c = Chunk::new(dim, pos);
    c.lit = n.i64(LIGHT_KEY.0) == Some(LIGHT_KEY.1 as i64);
    if c.lit {
        c.sky_light.fill(Light::Uniform(0));
    }
    let mut unknown = |what: &str| {
        tracing::warn!("chunk {pos:?} in {}: unknown {what}", dim.name());
        *lossy = true;
    };
    for s in n.get("sections").context("no sections")?.as_list() {
        let y = s.i64("Y").context("section without Y")? * 16 - dim.min_y() as i64;
        let Ok(i) = usize::try_from(y / 16 + 1) else { continue };
        if let Some(section) = i.checked_sub(1).and_then(|i| c.sections.get_mut(i)) {
            if let Some(n) = s.get("block_states") {
                section.states = read_cells(n, 4, |n| {
                    read_state(n).unwrap_or_else(|| {
                        unknown(&format!("block {n:?}"));
                        0
                    })
                })?;
            }
            // unfinished chunks have a coarser container instead
            if let Some(n) = s.get("biomes").or(s.get("noise_biomes")) {
                section.biomes = read_cells(n, 1, |n| {
                    n.as_str().and_then(|b| gourd_data::id_of("worldgen/biome", b)).unwrap_or_else(|| {
                        unknown(&format!("biome {n:?}"));
                        gourd_data::biome::PLAINS
                    })
                })?;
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
            _ => unknown(&format!("block entity {:?}", be.str("id"))),
        }
    }
    for t in ["block_ticks", "fluid_ticks"].iter().flat_map(|k| n.get(k)).flat_map(Nbt::as_list) {
        // a flowing fluid ticks as its block
        let block = t.str("i").and_then(|i| gourd_data::block_by_name(i.replace("flowing_", "").as_str()));
        if let (Some(b), Some(x), Some(y), Some(z)) = (block, t.i64("x"), t.i64("y"), t.i64("z")) {
            c.ticks.push(((x as i32, y as i32, z as i32), b.id, t.i64("t").unwrap_or(1) as i32));
        }
    }
    // normally in their own file, but vanilla accepts them here too
    c.entities = n.get("entities").map_or(vec![], |e| e.as_list().to_vec());
    if let Nbt::Compound(root) = &mut n {
        c.extra = root.extract_if(.., |(k, _)| !CHUNK_KEYS.contains(&&k[..])).collect();
    }
    c.dirty = false;
    Ok(Some(c))
}

fn write_chunk(c: &Chunk) -> Nbt {
    let min = c.dim.min_y() >> 4;
    let sections: Vec<Nbt> = (0..c.sky_light.len())
        .map(|i| {
            let mut n = compound! { "Y" => (min + i as i32 - 1) as i8 };
            if let Some(Section { states, biomes }) = i.checked_sub(1).and_then(|i| c.sections.get(i)) {
                n.set("block_states", write_cells(states, 4, state_nbt));
                n.set("biomes", write_cells(biomes, 1, |b| format!("minecraft:{}", gourd_data::name_of("worldgen/biome", b)).into()));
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
    let ticks = |fluids: bool| {
        let list = c.ticks.iter().filter(|(_, b, _)| is_fluid(*b) == fluids).map(|&((x, y, z), block, delay)| {
            let id = format!("minecraft:{}", gourd_data::block(block).name);
            compound! { "i" => id, "x" => x, "y" => y, "z" => z, "t" => delay, "p" => 0 }
        });
        list.collect::<Vec<_>>()
    };
    let mut n = compound! {
        "DataVersion" => DATA_VERSION,
        "xPos" => c.pos.0,
        "yPos" => min,
        "zPos" => c.pos.1,
        "LastUpdate" => 0i64,
        "status" => "minecraft:full",
        "sections" => sections,
        "block_entities" => c.block_entities.iter().map(|(p, b)| b.to_nbt(*p)).collect::<Vec<_>>(),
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
fn state_nbt(s: State) -> Nbt {
    let b = gourd_data::block_of(s);
    let id = format!("minecraft:{}", b.name);
    if s == b.default {
        return id.into();
    }
    let props = b.props.iter().map(|p| (p.name.to_owned(), gourd_data::prop(s, p.name).unwrap_or("").into()));
    compound! { "id" => id, "properties" => Nbt::Compound(props.collect()) }
}
/// Also understands the capitalised keys of older versions. Unknown properties are ignored.
fn read_state(n: &Nbt) -> Option<State> {
    let name = gourd_data::strip_ns(n.as_str().or(n.str("id")).or(n.str("Name"))?);
    let name = RENAMED.iter().find(|r| r.0 == name).map_or(name, |r| r.1);
    let mut s = gourd_data::block_by_name(name)?.default;
    if let Some(Nbt::Compound(props)) = n.get("properties").or(n.get("Properties")) {
        for (k, v) in props {
            s = gourd_data::with(s, k, v.as_str().unwrap_or(""));
        }
    }
    Some(s)
}

/// Reads a paletted container of 4096 entries, or of 64 for the biomes of older versions.
fn read_cells(n: &Nbt, min_bits: u32, mut value: impl FnMut(&Nbt) -> u16) -> Result<Cells> {
    let palette: Vec<u16> = n.get("palette").context("no palette")?.as_list().iter().map(&mut value).collect();
    match palette[..] {
        [] => bail!("empty palette"),
        [v] => return Ok(Cells::Uniform(v)),
        _ => {}
    }
    let Some(Nbt::LongArray(data)) = n.get("data") else { bail!("no data") };
    let read = |bits: u32, i: usize| -> Result<u16> {
        let per = 64 / bits as usize;
        let v = data[i / per] as u64 >> (i % per * bits as usize) & ((1 << bits) - 1);
        palette.get(v as usize).copied().context("bad palette index")
    };
    let bits = bits_for(palette.len());
    let longs = |bits: u32, count: usize| count.div_ceil(64 / bits as usize);
    let mut out = Box::new([0; 4096]);
    if data.len() == longs(bits.max(min_bits), 4096) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = read(bits.max(min_bits), i)?;
        }
    } else if data.len() == longs(bits, 64) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = read(bits, (i >> 10 & 3) << 4 | (i >> 6 & 3) << 2 | (i >> 2 & 3))?;
        }
    } else {
        bail!("{} longs for a palette of {}", data.len(), palette.len());
    }
    Ok(Cells::Dense(out))
}
fn write_cells(c: &Cells, min_bits: u32, value: impl Fn(u16) -> Nbt) -> Nbt {
    if let Cells::Uniform(v) = c {
        return compound! { "palette" => vec![value(*v)] };
    }
    let mut ids = [0; 4096];
    let palette: Vec<Nbt> = c.indexed(&mut ids).into_iter().map(value).collect();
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
        let read = |n: &Nbt| {
            let mut lossy = false;
            read_chunk(Dim::Overworld, (3, 4), n.clone(), &mut lossy).map(|c| (c, lossy))
        };
        let n = write_chunk(&c);
        // vanilla does not know our light marker
        let mut v = n.clone();
        v.set(LIGHT_KEY.0, 0);
        assert!(!read(&v).unwrap().0.unwrap().lit);
        for status in ["minecraft:noise", "minecraft:empty"] {
            v.set("status", status);
            assert!(read(&v).unwrap().0.is_none());
        }
        for version in [2000, DATA_VERSION + 1] {
            let mut v = n.clone();
            v.set("DataVersion", version);
            assert!(read(&v).is_err());
        }
        assert!(read_chunk(Dim::Overworld, (3, 5), n.clone(), &mut false).is_err());
        // biomes per 4x4x4 cell, capitalised keys, an old and an unknown block
        let cells = (0..64u64).step_by(32).map(|s| (0..32).fold(0u64, |a, i| a | ((s + i) % 3) << (2 * i)) as i64);
        let section = compound! {
            "Y" => 0i8,
            "block_states" => compound! {
                "palette" => vec![
                    compound! { "Name" => "minecraft:grass" },
                    compound! { "Name" => "minecraft:oak_log", "Properties" => compound! { "axis" => "x" } },
                    compound! { "Name" => "mod:thing" },
                ],
                "data" => vec![0x2222_2222_2222_2210i64; 256],
            },
            "biomes" => compound! { "palette" => ["plains", "desert", "river"].map(Nbt::from).to_vec(), "data" => cells.collect::<Vec<_>>() },
        };
        let mut v = n.clone();
        v.set("sections", vec![section]);
        let (c, lossy) = read(&v).unwrap();
        let c = c.unwrap();
        assert!(lossy);
        assert_eq!([0, 1, 2].map(|x| c.get(x, 0, 0)), [state::SHORT_GRASS, gourd_data::with(state::OAK_LOG, "axis", "x"), 0]);
        assert_eq!(
            [(0, 0, 0), (4, 3, 0), (11, 0, 0), (0, 0, 4)].map(|p| c.biome(p.0, p.1, p.2)),
            [biome::PLAINS, biome::DESERT, biome::RIVER, biome::DESERT]
        );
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
        let mut b = fs::read(&path).unwrap();
        b[8192 + 200..8192 + 300].fill(0);
        fs::write(&path, &b).unwrap();
        let a = Anvil::open(&t.0).unwrap();
        assert!(a.load(c.dim, c.pos).is_err());
        assert_eq!(fs::read(path.with_extension("mca.damaged")).unwrap(), b);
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
        drop(a);
        Anvil::open(&t.0).unwrap();
    }
}
