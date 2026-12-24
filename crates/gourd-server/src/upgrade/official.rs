//! Runs the official server on a world: once to convert it, and once more to finish what it converted.
use super::{java, stopped};
use anyhow::{Context, Result, bail, ensure};
use gourd_data::{EULA, VERSION};
use gourd_protocol::Nbt;
use gourd_world::region::Region;
use gourd_world::{Anvil, ChunkPos, Dim};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// It says something every second while it converts. With nothing new for this long, it hangs.
const SILENCE: Duration = Duration::from_secs(15 * 60);
const MAX_LINES: usize = 5000;

/// Upgrades the folder `world` in `folder`, which has the server.jar in it. Returns how much it had trouble with.
pub fn upgrade(folder: &Path, java: &Path, log: &Path, cancel: &AtomicBool, percent: &dyn Fn(u32)) -> Result<usize> {
    let level = read_level(folder)?;
    give_player_a_file(folder, &level)?;
    fs::write(folder.join("eula.txt"), format!("# accepted by the owner of this server, see {EULA}\neula=true\n"))?;
    fs::write(folder.join("server.properties"), properties(&level))?;
    let run = run_server(folder, java, &["--forceUpgrade"], cancel, &mut Upgrade { percent, part: 0 })?;
    ensure_good(&run, log, run.says("World optimization finished after"))?;
    // Gourd would go back to level.dat_old
    read_level(folder).context("The official server is done, but level.dat is damaged.")?;
    percent(96);
    convert_rest(folder, java, log, cancel)
}

/// Runs the server, without the world's data packs if it refuses to start with them.
fn run_server(folder: &Path, java: &Path, options: &[&str], cancel: &AtomicBool, talk: &mut dyn Talk) -> Result<Run> {
    let server = ["-jar", "server.jar", "nogui"];
    let run = attempt(folder, java, &[&server, options].concat(), cancel, talk)?;
    if !run.says("Failed to load datapacks") {
        return Ok(run);
    }
    attempt(folder, java, &[&server, options, &["--safeMode"]].concat(), cancel, talk)
}

/// Keeps what the server said if it did not work.
fn ensure_good(run: &Run, log: &Path, finished: bool) -> Result<()> {
    if finished && run.good_end {
        let _ = fs::remove_file(log);
        return Ok(());
    }
    let all: Vec<&str> = run.lines.iter().map(String::as_str).collect();
    let place = if fs::write(log, all.join("\n")).is_ok() { format!(" What it said is in {}.", log.display()) } else { String::new() };
    bail!("The official server could not upgrade the world: {}{place}", reason(&run.lines));
}

struct Upgrade<'a> {
    percent: &'a dyn Fn(u32),
    part: usize,
}
impl Talk for Upgrade<'_> {
    fn begin(&mut self, input: &mut ChildStdin) -> Result<()> {
        self.part = 0;
        // it reads this once it is done with the world and runs
        Ok(input.write_all(b"stop\n")?)
    }
    fn hear(&mut self, line: Option<&str>, _: &mut ChildStdin) -> Result<()> {
        let Some(line) = line else { return Ok(()) };
        // files, entities, points of interest and blocks, which take by far the longest
        if let Some(i) = ["Upgrading entities", "Upgrading POIs", "Upgrading blocks"].iter().position(|name| line.ends_with(name)) {
            self.part = i + 1;
        }
        if let Some(p) = progress(line) {
            (self.percent)([p / 10, 10 + p / 10, 20, 20 + p * 3 / 4][self.part]);
        }
        Ok(())
    }
}

/// The official server converts players and most small files only when they are needed, and with `--forceUpgrade` it often
/// misses the last chunk of a kind of files. Our own [`Convert.java`](./Convert.java) has all of this converted by the same
/// code. What can't be converted is left out, and counted.
fn convert_rest(folder: &Path, java: &Path, log: &Path, cancel: &AtomicBool) -> Result<usize> {
    let world = folder.join("world");
    let mut jobs: Vec<(String, PathBuf)> = vec![];
    for (dir, kind) in [("data", "PLAYER"), ("stats", "STATS"), ("advancements", "ADVANCEMENTS")] {
        let end = if kind == "PLAYER" { "dat" } else { "json" };
        list(&world.join("players").join(dir), 0, end, &mut |p| jobs.push((kind.into(), p)));
    }
    for data in std::iter::once(world.join("data")).chain(dimensions(&world).into_iter().map(|d| d.join("data"))) {
        list(&data, 3, "dat", &mut |p| jobs.extend(kind_of(&p).map(|k| (k.into(), p))));
    }
    let old = Anvil::open(&world)?.outdated()?.old;
    let generators = generators(&world);
    let rest = folder.join("rest");
    fs::create_dir_all(&rest)?;
    for (i, (file, pos)) in old.iter().enumerate() {
        let chunk = region(file)?.read(*pos)?.context("A chunk is missing.")?;
        let place = rest.join(format!("{i}.nbt"));
        fs::write(&place, chunk.unpack()?)?;
        let blocks = file.parent().is_some_and(|p| p.ends_with("region"));
        let dimension = file.ancestors().nth(2).and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy();
        let generator = generators.get(&*dimension).map_or("minecraft:noise", String::as_str);
        let kind = if blocks { "CHUNK" } else { "ENTITY_CHUNK" };
        jobs.push((format!("{kind}\t{}\tminecraft:{dimension}\t{generator}", place.strip_prefix(folder)?.display()), place));
    }
    if jobs.is_empty() {
        return Ok(0);
    }

    fs::write(folder.join("Convert.class"), include_bytes!("Convert.class"))?;
    let mut path = format!("versions/{VERSION}/server-{VERSION}.jar");
    list(&folder.join("libraries"), 20, "jar", &mut |p| {
        path += if cfg!(windows) { ";" } else { ":" };
        path += &p.strip_prefix(folder).unwrap_or(&p).to_string_lossy();
    });
    path += if cfg!(windows) { ";." } else { ":." };
    let mut talk = Convert { folder, jobs: &jobs, sent: 0, done: 0, failed: vec![], ended: false };
    let run = attempt(folder, java, &["-cp", &path, "Convert"], cancel, &mut talk)?;
    let (failed, ended) = (talk.failed, talk.ended && talk.done == jobs.len());
    ensure_good(&run, log, ended)?;

    let first = jobs.len() - old.len();
    for i in &failed {
        if *i < first {
            fs::remove_file(&jobs[*i].1)?;
        }
    }
    for (i, (file, pos)) in old.iter().enumerate() {
        let mut to = region(file)?;
        if failed.contains(&(first + i)) {
            to.remove(*pos);
        } else {
            to.write(*pos, Region::pack(&fs::read(&jobs[first + i].1)?)?)?;
        }
        to.commit()?;
    }
    fs::remove_dir_all(rest)?;
    Ok(failed.len())
}

struct Convert<'a> {
    folder: &'a Path,
    jobs: &'a [(String, PathBuf)],
    sent: usize,
    done: usize,
    failed: Vec<usize>,
    ended: bool,
}
impl Talk for Convert<'_> {
    fn hear(&mut self, line: Option<&str>, input: &mut ChildStdin) -> Result<()> {
        if let Some(l) = line.filter(|l| *l == "done" || l.starts_with("failed "))
            && let Some((_, path)) = self.jobs.get(self.done)
        {
            if l != "done" {
                tracing::debug!("{}: {l}", path.display());
                self.failed.push(self.done);
            }
            self.done += 1;
        }
        self.ended |= line == Some("end");
        // a few ahead, so that neither side waits for the other to read
        for (what, path) in self.jobs.iter().take(self.done + 50).skip(self.sent) {
            match path.strip_prefix(self.folder) {
                Ok(p) if !what.contains('\t') => writeln!(input, "{what}\t{}", p.display())?,
                _ => writeln!(input, "{what}")?,
            }
            self.sent += 1;
            if self.sent == self.jobs.len() {
                writeln!(input)?;
            }
        }
        Ok(())
    }
}

/// Which of Mojang's converters is the right one for a file with saved data.
fn kind_of(file: &Path) -> Option<&'static str> {
    let name = file.file_stem()?.to_str()?;
    if file.parent()?.ends_with("maps") {
        return Some(if name == "last_id" { "SAVED_DATA_MAP_INDEX" } else { "SAVED_DATA_MAP_DATA" });
    }
    Some(match name {
        "chunk_tickets" => "SAVED_DATA_FORCED_CHUNKS",
        "command_storage" => "SAVED_DATA_COMMAND_STORAGE",
        "custom_boss_events" => "SAVED_DATA_CUSTOM_BOSS_EVENTS",
        "ender_dragon_fight" => "SAVED_DATA_ENDER_DRAGON_FIGHT",
        "game_rules" => "SAVED_DATA_GAME_RULES",
        "raids" => "SAVED_DATA_RAIDS",
        "random_sequences" => "SAVED_DATA_RANDOM_SEQUENCES",
        "scheduled_events" => "SAVED_DATA_SCHEDULED_EVENTS",
        "scoreboard" => "SAVED_DATA_SCOREBOARD",
        "stopwatches" => "SAVED_DATA_STOPWATCHES",
        "wandering_trader" => "SAVED_DATA_WANDERING_TRADER",
        "weather" => "SAVED_DATA_WEATHER",
        "world_border" => "SAVED_DATA_WORLD_BORDER",
        "world_clocks" => "SAVED_DATA_WORLD_CLOCKS",
        "world_gen_settings" => "SAVED_DATA_WORLD_GEN_SETTINGS",
        _ => return None,
    })
}

fn dimensions(world: &Path) -> Vec<PathBuf> {
    let inside = |p: PathBuf| fs::read_dir(p).into_iter().flatten().flatten().map(|d| d.path());
    inside(world.join("dimensions")).flat_map(inside).collect()
}
/// The files with this ending, in up to `depth` levels of folders.
fn list(dir: &Path, depth: usize, end: &str, f: &mut dyn FnMut(PathBuf)) {
    for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        if path.is_dir() && depth > 0 {
            list(&path, depth - 1, end, f);
        } else if path.is_file() && path.extension().is_some_and(|e| e == end) {
            f(path);
        }
    }
}
fn region(file: &Path) -> Result<Region> {
    Region::open(file, false)?.with_context(|| format!("{} is missing.", file.display()))
}
/// The kind of generator of each of vanilla's dimensions, by the name without `minecraft:`.
fn generators(world: &Path) -> BTreeMap<String, String> {
    let settings = read_gz(&world.join("data/minecraft/world_gen_settings.dat")).ok();
    let Some(Nbt::Compound(all)) = settings.as_ref().and_then(|s| s.get("data")?.get("dimensions")) else { return BTreeMap::new() };
    let kind = |d: &Nbt| d.get("generator")?.str("type").map(str::to_owned);
    all.iter().filter_map(|(name, d)| Some((gourd_data::strip_ns(name).to_owned(), kind(d)?))).collect()
}

/// How many places at once get finished.
const AT_ONCE: usize = 2;

/// Vanilla generates parts of converted chunks again, like the ground below 0 in worlds from before 1.18, but only when they
/// are loaded. So it has to load all of them once, a square of 16 by 16 chunks at a time.
pub fn finish(folder: &Path, java: &Path, log: &Path, cancel: &AtomicBool, percent: &dyn Fn(u32)) -> Result<()> {
    let world = folder.join("world");
    let todo = Anvil::open(&world)?.outdated()?.unfinished;
    if todo.is_empty() {
        return Ok(());
    }
    // the world's own list of places that are always loaded, which is about to be changed
    let tickets: Vec<_> = dimensions(&world).into_iter().map(|d| d.join("data/minecraft/chunk_tickets.dat")).collect();
    let tickets: Vec<_> = tickets.into_iter().map(|p| (fs::read(&p).ok(), p)).collect();
    let mut squares: BTreeMap<(usize, i32, i32), Vec<ChunkPos>> = BTreeMap::new();
    for (dim, (x, z)) in &todo {
        squares.entry((*dim as usize, x >> 4, z >> 4)).or_default().push((*x, *z));
    }
    let squares = squares.into_iter().map(|((dim, ..), left)| Square::new(Dim::ALL[dim], left)).collect();
    let mut talk =
        Finish { percent, all: todo.len(), waiting: squares, now: vec![], asked: VecDeque::new(), state: State::Starting, last: Instant::now() };
    let run = run_server(folder, java, &[], cancel, &mut talk)?;
    ensure_good(&run, log, matches!(talk.state, State::Stopping))?;
    for (was, path) in tickets {
        match was {
            Some(bytes) => fs::write(path, bytes)?,
            None if path.exists() => fs::remove_file(path)?,
            None => {}
        }
    }
    Ok(())
}

struct Square {
    dim: Dim,
    /// First and last chunk of each part that is loaded.
    areas: Vec<(ChunkPos, ChunkPos)>,
    left: Vec<ChunkPos>,
}
impl Square {
    fn new(dim: Dim, mut left: Vec<ChunkPos>) -> Self {
        left.sort();
        // rows that touch, and then the same rows next to each other
        let mut areas: Vec<(ChunkPos, ChunkPos)> = vec![];
        for &(x, z) in &left {
            match areas.last_mut() {
                Some((_, to)) if *to == (x, z - 1) => to.1 = z,
                _ => areas.push(((x, z), (x, z))),
            }
        }
        areas.dedup_by(|b, a| {
            let next = a.1.0 + 1 == b.0.0 && (a.0.1, a.1.1) == (b.0.1, b.1.1);
            if next {
                a.1.0 = b.1.0;
            }
            next
        });
        Self { dim, areas, left }
    }
    fn load(&self, what: &str, input: &mut ChildStdin) -> std::io::Result<()> {
        self.areas.iter().try_for_each(|((x1, z1), (x2, z2))| {
            let [x1, z1, x2, z2] = [x1, z1, x2, z2].map(|c| c * 16);
            writeln!(input, "execute in minecraft:{} run forceload {what} {x1} {z1} {x2} {z2}", self.dim.name())
        })
    }
}

/// Whether it answers a question about a chunk.
fn is_answer(line: &str) -> bool {
    [": Test passed", ": Test failed"].iter().any(|a| line.ends_with(a))
}

enum State {
    Starting,
    Working,
    Stopping,
}
struct Finish<'a> {
    percent: &'a dyn Fn(u32),
    all: usize,
    waiting: VecDeque<Square>,
    now: Vec<Square>,
    /// The chunks that it was asked about. The answers come in the same order.
    asked: VecDeque<(Dim, ChunkPos)>,
    state: State,
    /// When a chunk was finished.
    last: Instant,
}
impl Talk for Finish<'_> {
    fn hear(&mut self, line: Option<&str>, input: &mut ChildStdin) -> Result<()> {
        match (&self.state, line) {
            (State::Starting, Some(l)) if l.contains("]: Done (") => {
                // nothing lives or grows meanwhile
                input.write_all(b"tick freeze\n")?;
                (self.state, self.last) = (State::Working, Instant::now());
            }
            (State::Working, Some(l)) if is_answer(l) => {
                let Some(chunk) = self.asked.pop_front() else { return Ok(()) };
                if l.ends_with("passed") {
                    self.last = Instant::now();
                    self.now.iter_mut().filter(|s| s.dim == chunk.0).for_each(|s| s.left.retain(|c| *c != chunk.1));
                }
            }
            // looks again after a moment of silence
            (State::Working, None) if self.asked.is_empty() => {
                ensure!(self.last.elapsed() < SILENCE, "The official server can't load all chunks of the world.");
                let (done, now) = std::mem::take(&mut self.now).into_iter().partition(|s| s.left.is_empty());
                self.now = now;
                done.iter().try_for_each(|s: &Square| s.load("remove", input))?;
                while self.now.len() < AT_ONCE
                    && let Some(s) = self.waiting.pop_front()
                {
                    s.load("add", input)?;
                    self.now.push(s);
                }
                let left: usize = self.now.iter().chain(&self.waiting).map(|s| s.left.len()).sum();
                (self.percent)(((self.all - left) * 100 / self.all) as u32);
                if self.now.is_empty() {
                    input.write_all(b"stop\n")?;
                    self.state = State::Stopping;
                }
                for s in &self.now {
                    for (x, z) in &s.left {
                        writeln!(input, "execute in minecraft:{} if loaded {} 0 {}", s.dim.name(), x * 16, z * 16)?;
                        self.asked.push_back((s.dim, (*x, *z)));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn read_gz(file: &Path) -> Result<Nbt> {
    let mut bytes = vec![];
    flate2::read::GzDecoder::new(fs::File::open(file)?).read_to_end(&mut bytes)?;
    Nbt::read_file(&bytes)
}
fn read_level(folder: &Path) -> Result<Nbt> {
    read_gz(&folder.join("world/level.dat"))?.get("Data").cloned().context("level.dat has no Data")
}

/// In singleplayer the player is part of `level.dat`. The official server only takes over who it is, and relies on the
/// file that newer versions write as well.
fn give_player_a_file(folder: &Path, level: &Nbt) -> Result<()> {
    let Some(player) = level.get("Player") else { return Ok(()) };
    let half = |k| player.i64(k).map(|v| v as u64 as u128);
    let uuid = match (player.get("UUID"), half("UUIDMost"), half("UUIDLeast")) {
        (Some(Nbt::IntArray(a)), ..) if a.len() == 4 => a.iter().fold(0, |v, i| v << 32 | *i as u32 as u128),
        (_, Some(most), Some(least)) => most << 64 | least,
        _ => return Ok(()),
    };
    let files = folder.join("world/playerdata");
    let file = files.join(format!("{}.dat", uuid::Uuid::from_u128(uuid)));
    if !file.exists() && !folder.join("world/players/data").exists() {
        fs::create_dir_all(files)?;
        let mut gz = flate2::write::GzEncoder::new(fs::File::create(file)?, Default::default());
        gz.write_all(&player.write_file())?;
        gz.finish()?;
    }
    Ok(())
}

/// Nobody can join: it listens on this computer only, on a port that the system picks. The two values that it would write
/// into the world are the world's own.
fn properties(level: &Nbt) -> String {
    let difficulty = level.get("difficulty_settings").and_then(|d| d.str("difficulty").map(str::to_owned));
    let difficulty = difficulty.or_else(|| level.i64("Difficulty").map(|d| d.to_string())).unwrap_or("easy".into());
    let mode = level.i64("GameType").unwrap_or(0);
    format!(
        "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nenforce-secure-profile=false\nwhite-list=true\nenforce-whitelist=true\n\
         max-players=0\nenable-status=false\nenable-query=false\nenable-rcon=false\nmanagement-server-enabled=false\nlevel-name=world\n\
         view-distance=2\nsimulation-distance=2\nmax-tick-time=-1\npause-when-empty-seconds=-1\nsync-chunk-writes=false\ndifficulty={difficulty}\ngamemode={mode}\n"
    )
}

#[derive(Default)]
struct Run {
    lines: VecDeque<String>,
    good_end: bool,
}
impl Run {
    fn says(&self, what: &str) -> bool {
        self.lines.iter().any(|l| l.contains(what))
    }
}
/// Reacts to what a program says. Gets `None` when it says nothing for a moment.
trait Talk {
    fn begin(&mut self, _: &mut ChildStdin) -> Result<()> {
        Ok(())
    }
    fn hear(&mut self, line: Option<&str>, input: &mut ChildStdin) -> Result<()>;
}

fn attempt(folder: &Path, program: &Path, args: &[&str], cancel: &AtomicBool, talk: &mut dyn Talk) -> Result<Run> {
    let mut c = java::command(program);
    c.args(["-XX:MaxRAMPercentage=50", "-Djava.awt.headless=true", "-Duser.language=en"]).args(args);
    // names that aren't English don't work otherwise
    c.env("LC_ALL", if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" });
    c.current_dir(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut java = Leashed::start(c)?;
    let (to, from) = channel();
    let (out, err) = (java.child.stdout.take().context("no output")?, java.child.stderr.take().context("no output")?);
    follow(out, to.clone());
    follow(err, to);
    let mut input = java.child.stdin.take().context("no input")?;

    // if it has ended already, that shows soon enough
    let patient = |r: Result<()>| r.or_else(|e| if e.is::<std::io::Error>() { Ok(()) } else { Err(e) });
    patient(talk.begin(&mut input))?;
    let mut run = Run::default();
    let mut last = Instant::now();
    loop {
        stopped(cancel)?;
        let line = match from.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => Some(line),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        patient(talk.hear(line.as_deref(), &mut input))?;
        let Some(line) = line else {
            ensure!(last.elapsed() < SILENCE, "The official server doesn't answer any more.");
            continue;
        };
        last = Instant::now();
        // these say nothing, and there are very many
        if !is_answer(&line) {
            if run.lines.len() == MAX_LINES {
                run.lines.pop_front();
            }
            run.lines.push_back(line);
        }
    }
    run.good_end = java.child.wait()?.success();
    Ok(run)
}

/// The number in `... 42% completed (420 / 1000 chunks)...` and `... Upgrading progress: 42%`.
fn progress(line: &str) -> Option<u32> {
    let number = match line.split_once("% completed (") {
        Some((before, _)) => before.rsplit(' ').next()?,
        None => line.split_once("Upgrading progress: ")?.1.strip_suffix('%')?,
    };
    number.parse().ok().filter(|p| *p <= 100)
}

/// The most telling line.
fn reason(lines: &VecDeque<String>) -> String {
    let find = |what: &str| lines.iter().find(|l| l.contains(what));
    let line = ["OutOfMemoryError", "No space left", "/FATAL]", "/ERROR]", "Exception", "Error"].iter().find_map(|w| find(w)).or(lines.back());
    let text = line.map_or("it said nothing", |l| l.split_once("]: ").map_or(l.as_str(), |(_, t)| t));
    let mut text: String = text.chars().take(200).collect();
    if !text.ends_with('.') {
        text.push('.');
    }
    text
}

fn follow(from: impl Read + Send + 'static, to: Sender<String>) {
    std::thread::spawn(move || {
        let lines = BufReader::new(from).split(b'\n').map_while(Result::ok);
        lines.map(|l| String::from_utf8_lossy(&l).trim_end().to_owned()).try_for_each(|l| to.send(l))
    });
}

/// A program that ends together with this one, however that happens.
struct Leashed {
    child: Child,
    /// Waits for the end of its input, which comes when this program is gone, and then ends the other one.
    #[cfg(unix)]
    guard: Option<Child>,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}

impl Leashed {
    #[cfg(unix)]
    fn start(mut c: std::process::Command) -> Result<Self> {
        use std::os::unix::process::CommandExt;
        // Ctrl+C reaches the whole group, but the end of these two is up to us
        let child = c.process_group(0).spawn().context("Java doesn't start.")?;
        let mut leashed = Self { child, guard: None };
        let mut guard = std::process::Command::new("/bin/sh");
        guard.args(["-c", "trap '' HUP INT TERM; read -r _; kill -9 \"$0\""]).arg(leashed.child.id().to_string());
        guard.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).current_dir("/");
        leashed.guard = Some(guard.process_group(0).spawn().context("/bin/sh doesn't start.")?);
        Ok(leashed)
    }
    #[cfg(windows)]
    fn start(mut c: std::process::Command) -> Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::JobObjects::*;
        // Ctrl+C is handled here
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        // SAFETY: the handle is checked and has one owner, and `limits` is plain data of the size that is given
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            ensure!(!job.is_null(), "no job object: {}", std::io::Error::last_os_error());
            let job = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of_val(&limits) as u32;
            let set = SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
            ensure!(set != 0, "no job object: {}", std::io::Error::last_os_error());
            job
        };
        let child = c.creation_flags(CREATE_NEW_PROCESS_GROUP).spawn().context("Java doesn't start.")?;
        let leashed = Self { child, _job: job };
        // SAFETY: both handles are open
        let assigned = unsafe { AssignProcessToJobObject(leashed._job.as_raw_handle(), leashed.child.as_raw_handle()) };
        ensure!(assigned != 0, "no job object: {}", std::io::Error::last_os_error());
        Ok(leashed)
    }
}
impl Drop for Leashed {
    fn drop(&mut self) {
        // the guard first: the number of a program that has ended may get a new owner
        #[cfg(unix)]
        if let Some(mut g) = self.guard.take() {
            let _ = g.kill();
            let _ = g.wait();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_says() {
        assert_eq!(progress("[12:00:01] [main/INFO]: 42% completed (420 / 1000 chunks)..."), Some(42));
        assert_eq!(progress("[12:00:01] [main/INFO]: Upgrading progress: 7%"), Some(7));
        assert_eq!(progress("[12:00:01] [main/INFO]: Upgrading blocks"), None);
        let lines = ["[1] [main/INFO]: fine", "[1] [main/ERROR]: Failed to do it", "\tat java.lang.Exception"].map(String::from).into();
        assert_eq!(reason(&lines), "Failed to do it.");
    }
}
