//! Load test: starts the `gourd` program, lets many bots play and reports how the server coped. See docs/SPEED.md.
use anyhow::{Context, Result, bail, ensure};
use gourd_bot::Bot;
use gourd_data::packet::{play_c2s, play_s2c};
use gourd_protocol::{Packet, Reader};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// What the bots do besides looking around and chatting.
#[derive(Clone, Copy, PartialEq)]
enum Play {
    Watch,
    /// Walks about, and builds, digs and opens chests every few seconds.
    Build,
    /// Hits whoever is there.
    Fight,
    /// Straight on, never back.
    Fly,
}

struct Scenario {
    name: &'static str,
    about: &'static str,
    players: usize,
    /// `flat`, `normal`, or `kept`: a normal world that is generated once and copied for every run.
    world: &'static str,
    /// Blocks per second.
    speed: f64,
    /// Blocks between players.
    spread: f64,
    play: Play,
    mobs: bool,
    setup: fn() -> Vec<String>,
    /// Commands to run every few seconds.
    repeat: Option<(u64, fn() -> Vec<String>)>,
}
const BASE: Scenario = Scenario {
    name: "",
    about: "",
    players: 1,
    world: "flat",
    speed: 0.0,
    spread: 0.0,
    play: Play::Watch,
    mobs: false,
    setup: Vec::new,
    repeat: None,
};

/// `f` for every place of a grid on the ground of the flat world.
fn grid(nx: i32, nz: i32, step: i32, f: impl Fn(i32, i32) -> Vec<String>) -> Vec<String> {
    (0..nx).flat_map(|x| (0..nz).map(move |z| (x, z))).flat_map(|(x, z)| f((x - nx / 2) * step, (z - nz / 2) * step)).collect()
}
fn one(s: String) -> Vec<String> {
    vec![s]
}
fn night() -> Vec<String> {
    vec!["time set night".into(), "effect give @a resistance infinite 255 true".into(), "gamemode survival @a".into()]
}
fn cows() -> Vec<String> {
    let mut v = vec!["fill -12 -60 -12 12 -58 12 oak_planks outline".into(), "fill -11 -58 -11 11 -58 11 air".into()];
    v.extend(grid(23, 22, 1, |x, z| one(format!("summon cow {x}.5 -60 {z}.5"))).into_iter().take(500));
    v
}
fn villagers() -> Vec<String> {
    let mut v = grid(8, 8, 4, |x, z| vec![format!("setblock {x} -60 {z} composter"), format!("setblock {x} -60 {} white_bed[part=foot]", z + 1)]);
    v.extend(grid(8, 8, 4, |x, z| one(format!("summon villager {}.5 -60 {z}.5", x + 1))));
    v.extend((0..6).map(|i| format!("summon iron_golem {}.5 -60 20.5", i * 3)));
    v
}
fn redstone() -> Vec<String> {
    // two observers looking at each other never rest; each pair drives a line of dust, lamps and pistons
    grid(12, 12, 8, |x, z| {
        let mut v = vec![format!("fill {x} -60 {z} {} -60 {z} redstone_wire", x + 4)];
        v.extend((0..4).map(|i| format!("setblock {} -60 {} piston[facing=south]", x + i, z + 1)));
        v.extend((0..4).map(|i| format!("setblock {} -60 {} stone", x + i, z + 2)));
        v.push(format!("setblock {} -60 {z} redstone_lamp", x + 5));
        v.push(format!("setblock {} -60 {z} observer[facing=west]", x - 1));
        v.push(format!("setblock {} -60 {z} observer[facing=east]", x - 2));
        v
    })
}
fn hoppers() -> Vec<String> {
    grid(30, 6, 1, |x, z| {
        let z = z * 14;
        let mut v = vec![format!("setblock {x} -60 {z} chest"), format!("setblock {x} -60 {} hopper[facing=north]", z + 1)];
        v.push(format!("fill {x} -60 {} {x} -60 {} hopper[facing=north]", z + 2, z + 9));
        v.push(format!("setblock {x} -59 {} chest", z + 9));
        v.extend((0..9).map(|i| format!("item replace block {x} -59 {} container.{i} with stone 64", z + 9)));
        v
    })
}
fn pour() -> Vec<String> {
    vec!["fill -40 -30 -40 -5 -30 40 water".into(), "fill 5 -30 -40 40 -30 40 lava".into()]
}
fn drain() -> Vec<String> {
    let mut v: Vec<String> = pour().iter().map(|l| l.replace("water", "air").replace("lava", "air")).collect();
    v.push("fill -40 -30 -40 -40 -30 -40 stone".into());
    v
}
fn pour_again() -> Vec<String> {
    static ON: AtomicBool = AtomicBool::new(true);
    if ON.fetch_xor(true, Ordering::Relaxed) { drain() } else { pour() }
}
fn tnt() -> Vec<String> {
    vec!["fill -40 -60 -3 40 -57 3 tnt".into(), "setblock -41 -60 0 redstone_block".into()]
}
fn tnt_again() -> Vec<String> {
    let mut v = vec!["fill -50 -64 -20 50 -61 20 stone".into(), "setblock -41 -60 0 air".into()];
    v.extend(tnt());
    v
}
fn hives() -> Vec<String> {
    let mut v = grid(20, 20, 3, |x, z| {
        let i = (x + z).rem_euclid(3);
        vec![
            format!("setblock {x} -60 {z} {}", ["beehive", "sculk_sensor", "stone"][i as usize]),
            format!("setblock {x} -60 {} poppy", z + 1),
            format!("summon item_frame {x} -60 {} {{Facing:2b,Item:{{id:\"stone\",count:1}}}}", z - 1),
        ]
    });
    v.extend(grid(10, 10, 6, |x, z| one(format!("summon bee {x}.5 -58 {z}.5"))));
    v
}
fn items() -> Vec<String> {
    grid(32, 32, 1, |x, z| {
        one(format!("summon item {x}.5 -59 {z}.5 {{Item:{{id:\"diamond_sword\",count:1,components:{{\"custom_name\":\"{x}/{z}\"}}}}}}"))
    })
}

fn scenarios() -> Vec<Scenario> {
    let spread = |name, players| Scenario {
        name,
        about: "players walk around a generated world, build and dig",
        players,
        world: "kept",
        speed: 5.0,
        spread: 200.0,
        play: Play::Build,
        mobs: true,
        ..BASE
    };
    vec![
        spread("one", 1),
        spread("spread20", 20),
        spread("spread50", 50),
        spread("spread100", 100),
        Scenario { name: "spread200", spread: 140.0, ..spread("", 200) },
        Scenario { name: "settled20", about: "20 players build around their homes, without new terrain", speed: 1.0, ..spread("", 20) },
        Scenario { name: "settled100", about: "100 players build around their homes, without new terrain", speed: 1.0, ..spread("", 100) },
        Scenario { name: "crowd", about: "50 players fight in one spot", players: 50, speed: 3.0, play: Play::Fight, ..BASE },
        Scenario {
            name: "fly",
            about: "10 players fly over new terrain at 30 blocks per second",
            players: 10,
            world: "normal",
            speed: 30.0,
            spread: 150.0,
            play: Play::Fly,
            ..BASE
        },
        Scenario { name: "night", about: "10 players among as many monsters as may appear", players: 10, setup: night, ..spread("", 10) },
        Scenario { name: "cows", about: "500 cows in a pen", setup: cows, ..BASE },
        Scenario { name: "village", about: "64 villagers with beds and work, 6 golems", setup: villagers, ..BASE },
        Scenario { name: "redstone", about: "144 observer clocks with 576 pistons, dust and lamps", setup: redstone, ..BASE },
        Scenario { name: "hoppers", about: "180 chains of 9 hoppers", setup: hoppers, ..BASE },
        Scenario { name: "fluids", about: "lakes of water and lava pour down and dry up", setup: pour, repeat: Some((15, pour_again)), ..BASE },
        Scenario { name: "tnt", about: "2268 TNT, one lit", setup: tnt, repeat: Some((15, tnt_again)), ..BASE },
        Scenario {
            name: "devices",
            about: "hives, bees, sculk sensors, 400 item frames",
            play: Play::Build,
            speed: 3.0,
            players: 3,
            setup: hives,
            ..BASE
        },
        Scenario { name: "items", about: "1024 dropped items", setup: items, ..BASE },
        Scenario {
            name: "save",
            about: "20 players while the whole world is saved every 10 s",
            repeat: Some((10, || vec!["save-all".into()])),
            ..spread("", 20)
        },
    ]
}

/// The server as a program of its own, so that its CPU time and memory can be told from those of the bots.
struct Gourd {
    child: Child,
    console: ChildStdin,
    addr: SocketAddr,
    dir: PathBuf,
}
impl Gourd {
    fn start(o: &Options, dir: PathBuf, world: &str, mobs: bool) -> Result<(Self, Duration)> {
        std::fs::create_dir_all(&dir)?;
        let addr = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let world_dir = if world != "kept" && !o.disk { "" } else { "world" };
        let world_type = if world == "flat" { "flat" } else { "normal" };
        let config = format!(
            "address = \"{addr}\"\nonline_mode = false\nworld_type = \"{world_type}\"\nworld_dir = \"{world_dir}\"\nplugin_dir = \"{}\"\nseed = \"{}\"\n\
             gamemode = \"creative\"\nallow_flight = true\nview_distance = {}\nsimulation_distance = {}\nspawn_mobs = {mobs}\nmax_players = 1000\n",
            o.plugins,
            o.seed,
            o.view,
            o.view.min(8)
        );
        std::fs::write(dir.join("gourd.toml"), config)?;
        // the same for all runs, and there before the time is taken
        gourd_data::ready()?;
        let data = std::path::absolute(gourd_data::shared_folder().context("no folder for Minecraft's own files")?)?;
        let start = Instant::now();
        let mut child = Command::new(std::fs::canonicalize(&o.server).with_context(|| format!("no server at {}", o.server.display()))?)
            .current_dir(&dir)
            .env("GOURD_PROFILE", "ticks.txt")
            .env(gourd_data::FOLDER_VARIABLE, data)
            .env("RUST_LOG", "warn")
            .stdin(Stdio::piped())
            .stdout(std::fs::File::create(dir.join("log.txt"))?)
            .spawn()?;
        while TcpStream::connect(addr).is_err() {
            ensure!(child.try_wait()?.is_none(), "the server ended: {}", std::fs::read_to_string(dir.join("log.txt"))?);
            ensure!(start.elapsed() < Duration::from_secs(120), "the server doesn't answer");
            std::thread::sleep(Duration::from_millis(2));
        }
        let took = start.elapsed();
        let console = child.stdin.take().context("no console")?;
        Ok((Self { child, console, addr, dir }, took))
    }
    fn run(&mut self, lines: &[String]) -> Result<()> {
        self.console.write_all((lines.join("\n") + "\n").as_bytes())?;
        Ok(self.console.flush()?)
    }
    /// CPU seconds used so far, and memory in MB: now and at its peak.
    fn usage(&self) -> (f64, f64, f64) {
        let read = |f: &str| std::fs::read_to_string(format!("/proc/{}/{f}", self.child.id())).unwrap_or_default();
        let stat = read("stat");
        let fields: Vec<f64> = stat.rsplit(')').next().unwrap_or("").split_whitespace().map(|f| f.parse().unwrap_or(0.0)).collect();
        let status = read("status");
        let kb = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0);
        (fields.get(11..13).map_or(0.0, |t| (t[0] + t[1]) / 100.0), kb("VmRSS:") / 1024.0, kb("VmHWM:") / 1024.0)
    }
    fn ticks(&self) -> Vec<Tick> {
        std::fs::read_to_string(self.dir.join("ticks.txt")).unwrap_or_default().lines().filter_map(Tick::parse).collect()
    }
    fn stop(mut self) -> Result<Duration> {
        let start = Instant::now();
        self.run(&["stop".into()])?;
        while self.child.try_wait()?.is_none() {
            if start.elapsed() > Duration::from_secs(120) {
                self.child.kill()?;
                bail!("the server doesn't stop");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(start.elapsed())
    }
}
impl Drop for Gourd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A line of `GOURD_PROFILE`, in ms.
struct Tick {
    wall: f64,
    cpu: f64,
    /// Loaded chunks and entities.
    size: [usize; 2],
    phases: Vec<(String, f64, f64)>,
}
impl Tick {
    fn parse(l: &str) -> Option<Self> {
        let mut parts = l.split(' ');
        let ms = |s: &str| s.parse::<f64>().ok().map(|v| v / 1000.0);
        parts.next()?;
        let (wall, cpu) = (ms(parts.next()?)?, ms(parts.next()?)?);
        let mut counts = parts.clone().map_while(|p| p.parse().ok());
        let size = [counts.next().unwrap_or(0), counts.next().unwrap_or(0)];
        let phase = |p: &str| {
            let mut p = p.split(':');
            Some((p.next()?.to_owned(), ms(p.next()?)?, ms(p.next()?)?))
        };
        Some(Self { wall, cpu, size, phases: parts.filter_map(phase).collect() })
    }
}
fn percentiles(mut v: Vec<f64>) -> [f64; 4] {
    v.sort_by(f64::total_cmp);
    [0.5, 0.95, 0.99, 1.0].map(|q| v.get(((v.len() as f64 * q) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0))
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as f64 / (1u64 << 31) as f64
    }
}

/// Steps all bots take together.
#[derive(Default)]
struct Shared {
    /// 1: gather at the start, 2: play, 3: leave
    stage: AtomicU64,
    bytes: AtomicU64,
    packets: AtomicU64,
    chunks: AtomicU64,
    /// Bots that have all chunks in view.
    ready: AtomicU64,
    gone: AtomicU64,
}

struct Joined {
    /// Until the player stood in the world, and until all chunks in view were there.
    join: Duration,
    view: Option<Duration>,
}

fn play(o: &Options, s: &Scenario, i: usize, addr: SocketAddr, shared: &Shared, barrier: &Barrier) -> Result<Joined> {
    let mut rng = Rng(o.seed.wrapping_mul(31).wrapping_add(i as u64) ^ 0x9E37_79B9_7F4A_7C15);
    // people don't all connect in the same moment
    std::thread::sleep(Duration::from_millis(o.pause * i as u64));
    let start = Instant::now();
    let bot = Bot::join(addr, &format!("bot{i}"));
    let join = start.elapsed();
    if bot.is_err() {
        shared.gone.fetch_add(1, Ordering::Relaxed);
    }
    let mut b = match bot {
        Ok(b) => b,
        Err(e) => {
            barrier.wait();
            return Err(e);
        }
    };
    b.set_view(o.view as u8);
    let want = ((2 * o.view + 1) * (2 * o.view + 1)) as u64;
    let mut have = b.log.iter().filter(|p| p.0 == play_s2c::LEVEL_CHUNK_WITH_LIGHT).count() as u64;
    b.log.clear();
    let mut near = vec![];
    let mut view = None;
    let mut told = false;
    let mut heading = rng.next() * std::f64::consts::TAU;
    let (mut n, mut last) = (0u64, Instant::now());
    let mut chest = None;
    let mut home: Option<[f64; 3]> = None;
    barrier.wait();
    loop {
        b.poll(|id, d, size| {
            shared.bytes.fetch_add(size as u64, Ordering::Relaxed);
            shared.packets.fetch_add(1, Ordering::Relaxed);
            match id {
                play_s2c::LEVEL_CHUNK_WITH_LIGHT => {
                    have += 1;
                    shared.chunks.fetch_add(1, Ordering::Relaxed);
                }
                play_s2c::ADD_ENTITY => near.extend(Reader::new(d).varint().ok()),
                _ => {}
            }
        })
        .inspect_err(|_| _ = shared.gone.fetch_add(1, Ordering::Relaxed))?;
        if have >= want && view.is_none() {
            view = Some(start.elapsed());
        }
        if view.is_some() && !told {
            told = true;
            shared.ready.fetch_add(1, Ordering::Relaxed);
        }
        let stage = shared.stage.load(Ordering::Relaxed);
        if stage == 3 {
            return Ok(Joined { join, view });
        }
        std::thread::sleep(Duration::from_millis(50).saturating_sub(last.elapsed()));
        last = Instant::now();
        n += 1;
        if stage != 2 {
            continue;
        }
        if s.speed > 0.0 {
            let start = *home.get_or_insert(b.pos);
            if s.play == Play::Fly {
                heading = i as f64 / s.players as f64 * std::f64::consts::TAU;
            } else if n % 40 == 0 {
                // stay within reach of the start
                let away = [b.pos[0] - start[0], b.pos[2] - start[2]];
                heading = if away[0].hypot(away[1]) > 60.0 { (-away[1]).atan2(-away[0]) } else { heading + rng.next() * 2.0 - 1.0 };
            }
            let step = s.speed / 20.0;
            b.move_to([b.pos[0] + heading.cos() * step, b.pos[1], b.pos[2] + heading.sin() * step], s.world == "flat");
        }
        if n % 3 == 0 {
            b.look((rng.next() * 360.0) as f32 - 180.0, (rng.next() * 90.0) as f32 - 45.0);
        }
        let [x, y, z] = b.pos.map(|c| c.floor() as i32);
        let turn = (n + i as u64 * 7) % 100;
        match s.play {
            // one round takes 5 seconds
            Play::Build => match turn {
                0 => {
                    b.command(&format!("setblock {x} {} {z} chest", y - 2));
                    chest = Some((x, y - 2, z));
                }
                20 => {
                    b.creative_set(36, gourd_protocol::ItemStack::new(gourd_data::item::STONE, 64));
                    chest.into_iter().for_each(|c| b.click_block(c, 1));
                }
                40 => b.send(Packet::new(play_c2s::CONTAINER_CLOSE).varint(0)),
                45 => {
                    b.send(Packet::new(play_c2s::PLAYER_INPUT).u8(32));
                    chest.into_iter().for_each(|c| b.click_block(c, 4));
                    b.send(Packet::new(play_c2s::PLAYER_INPUT).u8(0));
                }
                60 => chest.into_iter().for_each(|(x, y, z)| b.dig(0, (x - 1, y, z), 1)),
                70 => chest.take().into_iter().for_each(|c| b.dig(0, c, 1)),
                _ => {}
            },
            Play::Fight if n % 10 == 0 => {
                let target = near.get((rng.next() * near.len() as f64) as usize).copied();
                b.send(Packet::new(play_c2s::PUNCH).varint(0));
                target.into_iter().for_each(|t| b.send(Packet::new(play_c2s::ATTACK).varint(t)));
            }
            _ => {}
        }
        if (n + i as u64 * 31) % 600 == 0 {
            b.chat("nice weather today");
        }
    }
}

struct Options {
    server: PathBuf,
    dir: PathBuf,
    seed: u64,
    view: i32,
    seconds: u64,
    /// Milliseconds between two players joining.
    pause: u64,
    plugins: String,
    disk: bool,
    phases: bool,
    players: Option<usize>,
}

/// Where a player spends its time, in a square of all players.
fn place(s: &Scenario, i: usize) -> String {
    let side = (s.players as f64).sqrt().ceil();
    let (x, z) = ((i as f64 % side - side / 2.0) * s.spread, ((i as f64 / side).floor() - side / 2.0) * s.spread);
    let y = if s.world == "flat" { -58 } else { 140 };
    format!("tp bot{i} {x:.1} {y} {z:.1}")
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let to = to.join(e.file_name());
        if e.file_type()?.is_dir() { copy(&e.path(), &to)? } else { _ = std::fs::copy(e.path(), to)? }
    }
    Ok(())
}

fn run(o: &Options, s: &Scenario, keep: Option<&Path>) -> Result<()> {
    let dir = o.dir.join(s.name);
    let _ = std::fs::remove_dir_all(&dir);
    let kept = o.dir.join(format!("world-{}-{}-{}", o.seed, s.players, s.spread));
    if s.world == "kept" && keep.is_none() {
        if !kept.exists() {
            println!("{}: making the world, this happens only once", s.name);
            let first = Scenario { name: "prepare", setup: Vec::new, repeat: None, play: Play::Watch, speed: 0.0, mobs: false, about: "", ..*s };
            run(
                &Options { seconds: 1, server: o.server.clone(), dir: o.dir.clone(), plugins: String::new(), players: None, phases: false, ..*o },
                &first,
                Some(&kept),
            )?;
        }
        copy(&kept, &dir.join("world"))?;
    }
    let (mut g, start) = Gourd::start(o, dir.clone(), s.world, s.mobs && keep.is_none())?;
    let idle = g.usage();
    let shared = Shared::default();
    let barrier = Barrier::new(s.players + 1);
    let mut line = String::new();
    std::thread::scope(|scope| -> Result<()> {
        let bots: Vec<_> = (0..s.players)
            .map(|i| {
                let (addr, shared, barrier) = (g.addr, &shared, &barrier);
                scope.spawn(move || play(o, s, i, addr, shared, barrier))
            })
            .collect();
        // every way out must let the bots go
        let mut work = || -> Result<()> {
            let began = Instant::now();
            barrier.wait();
            let joined = g.ticks().len();
            g.run(&(0..s.players).map(|i| place(s, i)).collect::<Vec<_>>())?;
            shared.stage.store(1, Ordering::Relaxed);
            let left = |shared: &Shared| shared.gone.load(Ordering::Relaxed);
            // the view is complete when nothing new arrives any more
            let (mut before, mut quiet) = (0, 0);
            let limit = Duration::from_secs(if keep.is_some() { 3600 } else { 180 });
            while (quiet < 8 || shared.ready.load(Ordering::Relaxed) + left(&shared) < s.players as u64) && began.elapsed() < limit {
                std::thread::sleep(Duration::from_millis(250));
                let now = shared.chunks.load(Ordering::Relaxed);
                quiet = if now == before { quiet + 1 } else { 0 };
                before = now;
            }
            let arrived = began.elapsed().as_secs_f64() - 2.0;
            let loading = g.ticks();
            g.run(&(s.setup)())?;
            // what the setup itself costs is not what is asked
            std::thread::sleep(Duration::from_secs(2));
            shared.stage.store(2, Ordering::Relaxed);
            std::thread::sleep(Duration::from_secs(1));
            let first = g.ticks().len();
            let (cpu, bytes, chunks, t) = (g.usage().0, shared.bytes.load(Ordering::Relaxed), shared.chunks.load(Ordering::Relaxed), Instant::now());
            for second in 1..=o.seconds {
                std::thread::sleep(Duration::from_secs(1));
                if let Some((every, f)) = s.repeat
                    && second % every == 0
                {
                    g.run(&f())?;
                }
            }
            let secs = t.elapsed().as_secs_f64();
            let (end, ram, peak) = g.usage();
            let all = g.ticks();
            let ticks = &all[first.min(all.len())..];
            let [p50, p95, p99, max] = percentiles(ticks.iter().map(|t| t.wall).collect());
            let [c50, _, c99, _] = percentiles(ticks.iter().map(|t| t.cpu).collect());
            let [_, _, l99, lmax] = percentiles(loading.iter().skip(joined.min(1)).map(|t| t.wall).collect());
            let gone = left(&shared);
            use std::fmt::Write;
            write!(
                line,
                "{:<10} {:>4} | tick {p50:6.2} {p95:6.2} {p99:6.2} {max:6.1} cpu {c50:6.2} {c99:6.2} | {:4.1} tps | load: ticks {l99:5.1} {lmax:5.1}, {arrived:5.1} s | {:5.0}% cpu | {ram:5.0} MB (idle {:.0}, peak {peak:.0}) | {:6.1} KB/s each, {:5.0} chunks/s",
                s.name,
                s.players,
                ticks.len() as f64 / secs,
                (end - cpu) / secs * 100.0,
                idle.1,
                (shared.bytes.load(Ordering::Relaxed) - bytes) as f64 / 1024.0 / secs / s.players as f64,
                (shared.chunks.load(Ordering::Relaxed) - chunks) as f64 / secs,
            )?;
            if let Some(t) = ticks.last() {
                write!(line, " | {} chunks, {} entities", t.size[0], t.size[1])?;
            }
            if gone > 0 {
                write!(line, " | {gone} BOTS LOST")?;
            }
            if o.phases {
                let mut sum: BTreeMap<&str, (f64, f64, f64)> = BTreeMap::new();
                for (name, wall, cpu) in ticks.iter().flat_map(|t| &t.phases) {
                    let e = sum.entry(name).or_default();
                    *e = (e.0 + wall, e.1 + cpu, e.2.max(*wall));
                }
                let mut sum: Vec<_> = sum.into_iter().collect();
                sum.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
                for (name, (wall, cpu, max)) in sum.into_iter().take(10) {
                    let n = ticks.len().max(1) as f64;
                    write!(line, "\n    {name:<16} {:7.3} ms, cpu {:7.3}, worst {max:6.1}", wall / n, cpu / n)?;
                }
            }
            Ok(())
        };
        let r = work();
        shared.stage.store(3, Ordering::Relaxed);
        let (mut joins, mut views, mut errors) = (vec![], vec![], vec![]);
        for b in bots {
            match b.join().expect("bot") {
                Ok(j) => {
                    joins.push(j.join.as_secs_f64() * 1000.0);
                    views.extend(j.view.map(|v| v.as_secs_f64()));
                }
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        r?;
        let ([j50, _, _, jmax], [v50, _, _, vmax]) = (percentiles(joins), percentiles(views));
        print!(
            "{line}\n    start {} ms, join {j50:.0} ms (worst {jmax:.0}), first view complete after {v50:.1} s (worst {vmax:.1})",
            start.as_millis()
        );
        errors.first().into_iter().for_each(|e| print!(", {} errors: {e}", errors.len()));
        Ok(())
    })?;
    println!(", stop {} ms", g.stop()?.as_millis());
    let log = std::fs::read_to_string(dir.join("log.txt"))?;
    log.lines().filter(|l| l.contains("WARN") || l.contains("ERROR") || l.contains("panicked")).take(5).for_each(|l| println!("    {l}"));
    if let Some(k) = keep {
        std::fs::rename(dir.join("world"), k)?;
    }
    Ok(())
}

/// Players come, look around somewhere else and leave, again and again. Memory must level off.
fn roam(o: &Options, rounds: usize) -> Result<()> {
    let dir = o.dir.join("roam");
    let _ = std::fs::remove_dir_all(&dir);
    let (mut g, _) = Gourd::start(&Options { server: o.server.clone(), dir: o.dir.clone(), plugins: o.plugins.clone(), ..*o }, dir, "flat", true)?;
    println!("roam: 10 players at a time see 5 places each, then leave");
    for round in 0..rounds {
        let mut bots = (0..10).map(|i| Bot::join(g.addr, &format!("r{round}x{i}"))).collect::<Result<Vec<_>>>()?;
        for stop in 0..5 {
            let at = |i: usize| ((round * 50 + stop * 10 + i) as i32 * 137 % 400 * 40, (round * 7 + i) as i32 * 300);
            g.run(&(0..10).map(|i| (i, at(i))).map(|(i, (x, z))| format!("tp r{round}x{i} {x} -50 {z}")).collect::<Vec<_>>())?;
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                bots.iter_mut().try_for_each(|b| b.poll(|_, _, _| ()))?;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        drop(bots);
        std::thread::sleep(Duration::from_secs(6));
        println!("    round {:>2}: {:.0} MB", round + 1, g.usage().1);
    }
    g.stop()?;
    Ok(())
}

fn main() -> Result<()> {
    let mut o = Options {
        server: std::env::current_exe()?.with_file_name("gourd"),
        dir: std::env::current_dir()?.join("target/load"),
        seed: 1,
        view: 10,
        seconds: 30,
        pause: 50,
        plugins: String::new(),
        disk: false,
        phases: true,
        players: None,
    };
    let all = scenarios();
    let (mut names, mut args) = (vec![], std::env::args().skip(1));
    while let Some(a) = args.next() {
        let mut value = || args.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--server" => o.server = value()?.into(),
            "--dir" => o.dir = std::path::absolute(value()?)?,
            "--seed" => o.seed = value()?.parse()?,
            "--view" => o.view = value()?.parse()?,
            "--seconds" => o.seconds = value()?.parse()?,
            "--pause" => o.pause = value()?.parse()?,
            "--players" => o.players = Some(value()?.parse()?),
            "--plugins" => o.plugins = std::fs::canonicalize(value()?)?.display().to_string(),
            "--disk" => o.disk = true,
            "--short" => o.phases = false,
            "--help" | "-h" => names.clear(),
            _ if a.starts_with('-') => bail!("unknown option {a}"),
            _ => names.push(a),
        }
    }
    if names.is_empty() {
        println!("load [options] all | scenario...\n");
        all.iter().for_each(|s| println!("  {:<10} {:>3} players: {}", s.name, s.players, s.about));
        println!(
            "  roam       players come and go; shows memory\n\nOptions: --server FILE --dir DIR --seed N --view CHUNKS --seconds N --pause MS --players N --plugins DIR --disk --short\nSee docs/SPEED.md."
        );
        return Ok(());
    }
    if names == ["all"] {
        names = all.iter().map(|s| s.name.into()).chain(["roam".into()]).collect();
    }
    println!(
        "scenario  players | tick ms: median 95% 99% worst, cpu median 99% | while chunks load: tick 99% worst, seconds | server CPU | memory | network"
    );
    for n in names {
        if n == "roam" {
            roam(&o, 24)?;
            continue;
        }
        let s = all.iter().find(|s| s.name == n).with_context(|| format!("no scenario {n}"))?;
        let s = Scenario { players: o.players.unwrap_or(s.players), setup: s.setup, repeat: s.repeat, ..*s };
        if let Err(e) = run(&o, &s, None) {
            println!("{n}: {e:#}");
        }
    }
    Ok(())
}
