//! The game thread: owns all state and runs 20 ticks per second.
use crate::config::Config;
use crate::entity::EntityId;
use crate::net::{ConnId, NetEvent, NetShared};
use crate::player::{GameMode, Player};
use crate::world::World;
use anyhow::Context;
use gourd_data::fast::HashMap;
use gourd_protocol::{Packet, Text};
use gourd_world::{BlockPos, Chunk, ChunkPos, Dim, Generator, Storage};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub const TICK: Duration = Duration::from_millis(50);

pub struct Server {
    pub config: Config,
    pub worlds: [World; 3],
    pub players: HashMap<EntityId, Player>,
    pub conns: HashMap<ConnId, EntityId>,
    /// Ticks since the server started.
    pub tick: u64,
    /// Total world age and time of day, both in ticks.
    pub game_time: u64,
    pub day_time: u64,
    pub spawn: BlockPos,
    pub seed: i64,
    /// Contents of `level.dat`, see `level.rs`.
    pub(crate) level: gourd_protocol::Nbt,
    /// Changed chunks still to be written by the running autosave.
    pub(crate) save_queue: Vec<(Dim, ChunkPos)>,
    pub weather: crate::weather::Weather,
    /// The player whose packet is being handled: whoever makes the noise that `devices/vibration.rs` reports.
    pub(crate) actor: Option<EntityId>,
    pub generator: Arc<dyn Generator>,
    pub storage: Arc<dyn Storage>,
    /// Spawner blocks near players, looked up once a second.
    pub(crate) spawners: Vec<(Dim, BlockPos)>,
    pub commands: crate::commands::Commands,
    /// Collects what commands print to the console, see `run_captured`.
    pub(crate) captured: std::cell::RefCell<Option<String>>,
    /// Operators, bans, whitelist.
    pub access: crate::access::Access,
    pub rules: crate::rules::Rules,
    pub scoreboard: crate::scoreboard::Scoreboard,
    pub bossbars: crate::bossbar::BossBars,
    /// Functions, predicates, loot tables... of data packs.
    pub functions: crate::commands::functions::Library,
    /// Where `/data` keeps things that belong to nothing in the world.
    pub storages: crate::commands::Storages,
    /// What command blocks said while they ran.
    pub(crate) block_output: std::cell::RefCell<Vec<(crate::commands::Source, Text)>>,
    /// Commands of command blocks, already parsed.
    pub(crate) parsed: crate::commands::ParsedLines,
    pub(crate) stopwatches: std::collections::BTreeMap<String, Instant>,
    pub ticking: crate::tickrate::TickRate,
    pub clock: crate::tickrate::Clock,
    /// Where players look when they start at the world's spawn.
    pub spawn_look: (f32, f32),
    /// Whether the world is saved from time to time.
    pub autosave: bool,
    pub bosses: crate::bosses::Bosses,
    pub timing: Timing,
    pub(crate) profile: crate::profile::Profile,
    /// Drawn maps, see `maps.rs`.
    pub maps: crate::maps::Maps,
    pub plugins: crate::plugins::Plugins,
    pub raids: crate::mobs::raid::Raids,
    pub sequences: crate::sequences::Sequences,
    pub portals: crate::portals::Portals,
    pub net: Arc<NetShared>,
    pub faults: crate::contain::Faults,
    /// Set to stop after the current tick. Shared with signal handlers and tests.
    pub stop: Arc<AtomicBool>,
    /// Chunks that are still waiting to be loaded are no longer needed.
    pub(crate) closing: Arc<AtomicBool>,
    pub addr: std::net::SocketAddr,
    pub(crate) chunk_tx: mpsc::Sender<Chunk>,
    pub(crate) chunk_rx: mpsc::Receiver<Chunk>,
    net_rx: tokio::sync::mpsc::UnboundedReceiver<NetEvent>,
    console: mpsc::Receiver<String>,
    _runtime: tokio::runtime::Runtime,
}

/// Waits until the system or Ctrl+C asks the server to end, so that it can save first.
pub(crate) async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let when = async |kind: Option<SignalKind>| match kind.map(signal) {
            Some(Ok(mut s)) => drop(s.recv().await),
            _ => std::future::pending().await,
        };
        // the terminal was closed; `nohup` asks to go on in that case
        let hangup = (!ignores_hangup()).then(SignalKind::hangup);
        tokio::select! { _ = ctrl_c => {}, _ = when(Some(SignalKind::terminate())) => {}, _ = when(hangup) => {} }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};
        let (Ok(mut a), Ok(mut b), Ok(mut c), Ok(mut d)) = (ctrl_break(), ctrl_close(), ctrl_logoff(), ctrl_shutdown()) else {
            return ctrl_c.await;
        };
        tokio::select! { _ = ctrl_c => {}, _ = a.recv() => {}, _ = b.recv() => {}, _ = c.recv() => {}, _ = d.recv() => {} }
    }
}
#[cfg(unix)]
fn ignores_hangup() -> bool {
    // SAFETY: neither value installs a handler, and the server's own one is set only after this
    unsafe {
        let before = libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGHUP, before);
        before == libc::SIG_IGN
    }
}

/// How long recent ticks took.
#[derive(Default)]
pub struct Timing(std::collections::VecDeque<(Instant, Duration)>);
impl Timing {
    fn record(&mut self, start: Instant, busy: Duration) {
        self.0.push_back((start, busy));
        if self.0.len() > 200 {
            self.0.pop_front();
        }
    }
    /// How long the last ticks took, fastest first.
    pub fn sorted(&self) -> Vec<Duration> {
        let mut all: Vec<Duration> = self.0.iter().map(|t| t.1).collect();
        all.sort();
        all
    }
    /// Ticks per second over the last 10 seconds, at most 20.
    pub fn tps(&self) -> f64 {
        let (Some(a), Some(b)) = (self.0.front(), self.0.back()) else { return 20.0 };
        let span = (b.0 - a.0).as_secs_f64();
        if span > 0.0 { ((self.0.len() - 1) as f64 / span).min(20.0) } else { 20.0 }
    }
    /// Average milliseconds of work per tick.
    pub fn mean_ms(&self) -> f64 {
        self.0.iter().map(|t| t.1.as_secs_f64() * 1000.0).sum::<f64>() / self.0.len().max(1) as f64
    }
}

/// Makes tables that would otherwise hold up the tick in which the first player joins.
fn warm() {
    use std::sync::LazyLock as L;
    L::force(&crate::net::REGISTRY_PACKETS);
    L::force(&crate::progress::TREE);
    L::force(&crate::crafting::JOIN_PACKET);
    L::force(&crate::crafting::SHOWN_AS);
    L::force(&crate::mobs::table::DEFS);
    L::force(&crate::physics::SPECIAL);
}

impl Server {
    /// Binds the port and prepares the world.
    pub fn start(mut config: Config) -> anyhow::Result<Server> {
        gourd_data::ready()?;
        let level = crate::level::open(&mut config)?;
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        let bind = |address: &str| runtime.block_on(tokio::net::TcpListener::bind(address));
        let listener = bind(&config.address).with_context(|| format!("can't listen on {}", config.address))?;
        // tried right away, so that a mistake shows before everything is loaded
        let rcon = match config.rcon_password.as_str() {
            "" => None,
            _ => Some(bind(&config.rcon_address).with_context(|| format!("can't open the remote console on {}", config.rcon_address))?),
        };
        let addr = listener.local_addr()?;
        let (net_tx, net_rx) = tokio::sync::mpsc::unbounded_channel();
        let net = Arc::new(NetShared::new(config.clone(), net_tx));
        let (chunk_tx, chunk_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (line_tx, console) = mpsc::channel();
        let s = stop.clone();
        std::thread::spawn(move || {
            // whatever is typed or pasted, a line that isn't valid text must not end the console
            for line in std::io::BufRead::split(std::io::stdin().lock(), b'\n').map_while(Result::ok) {
                if line_tx.send(String::from_utf8_lossy(&line).into_owned()).is_err() {
                    break;
                }
            }
            // the launcher holds the other end: if it is gone, nobody can stop the server any more
            if std::env::var_os(crate::plugins::launcher::VARIABLE).is_some() {
                s.store(true, Ordering::Relaxed);
            }
        });
        let s = stop.clone();
        runtime.spawn(async move {
            shutdown_signal().await;
            s.store(true, Ordering::Relaxed);
        });
        let rules = crate::rules::Rules::load(&config, &*level.storage);
        let mut server = Server {
            worlds: Dim::ALL.map(World::new),
            players: HashMap::default(),
            conns: HashMap::default(),
            tick: 0,
            game_time: level.game_time,
            day_time: level.day_time,
            spawn: level.spawn,
            seed: level.seed,
            level: level.saved,
            save_queue: vec![],
            generator: level.generator,
            storages: crate::commands::Storages::new(level.storage.clone()),
            storage: level.storage,
            weather: level.weather,
            spawners: vec![],
            commands: Default::default(),
            actor: None,
            captured: Default::default(),
            access: crate::access::Access::load(&config),
            rules,
            scoreboard: Default::default(),
            bossbars: Default::default(),
            raids: Default::default(),
            functions: Default::default(),
            block_output: Default::default(),
            parsed: Default::default(),
            stopwatches: Default::default(),
            ticking: Default::default(),
            clock: Default::default(),
            spawn_look: (0.0, 0.0),
            autosave: true,
            maps: Default::default(),
            timing: Timing::default(),
            profile: crate::profile::Profile::from_env(),
            plugins: Default::default(),
            sequences: Default::default(),
            bosses: Default::default(),
            portals: Default::default(),
            net: net.clone(),
            faults: Default::default(),
            stop,
            closing: Default::default(),
            addr,
            chunk_tx,
            chunk_rx,
            net_rx,
            console,
            _runtime: runtime,
            config,
        };
        server.load_state();
        server.load_fight();
        server.save_level();
        crate::commands::register(&mut server);
        crate::plugins::load_all(&mut server);
        crate::commands::functions::reload(&mut server);
        let (x, _, z) = server.spawn;
        server.load_chunk_now(Dim::Overworld, (x >> 4, z >> 4));
        if let Some(listener) = rcon {
            tracing::info!("Remote console listening on {}", listener.local_addr()?);
            server._runtime.spawn(crate::rcon::listen(listener, net.clone()));
        }
        server._runtime.spawn(crate::net::listen(listener, net));
        std::thread::spawn(warm);
        tracing::info!("Gourd for Minecraft {} listening on {addr}", gourd_data::VERSION);
        Ok(server)
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Handle {
        self._runtime.handle()
    }

    /// Runs until `/stop`, ctrl-c or [`Server::stop`].
    pub fn run(mut self) {
        let mut next = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            if !crate::contain::survives(|| self.tick()) {
                tracing::error!("the game can't go on because of a mistake in the server, please report this");
                self.tidy();
                break;
            }
            self.count_sprint();
            if self.ticking.sprinting() {
                self.timing.record(start, start.elapsed());
                next = Instant::now();
                continue;
            }
            next += self.ticking.length();
            let now = Instant::now();
            self.timing.record(start, now - start);
            if next > now {
                std::thread::sleep(next - now);
            } else if now - next > Duration::from_secs(2) {
                tracing::warn!("can't keep up, skipping {} ticks", (now - next).as_millis() / 50);
                next = now;
            }
        }
        self.shutdown();
        // doesn't wait for the answers of slow web servers
        self._runtime.shutdown_timeout(Duration::from_secs(1));
    }

    pub fn tick(&mut self) {
        self.profile.begin();
        while let Ok(e) = self.net_rx.try_recv() {
            let conn = e.conn();
            if !crate::contain::survives(|| self.net_event(e)) {
                self.tidy();
                self.drop_client(conn);
            }
        }
        self.system("packets", |s| {
            while let Ok(line) = s.console.try_recv() {
                if crate::plugins::launcher::read(s, &line) {
                    continue;
                }
                crate::commands::run(s, crate::commands::Source::Console, line.trim().trim_start_matches('/'));
            }
        });
        self.tick += 1;
        self.system("functions", crate::commands::functions::tick);
        if self.ticking.begin() {
            self.game_time += 1;
            self.system("time", Self::tick_time);
            self.system("weather", crate::weather::tick);
            self.system("blocks", crate::blocks::tick);
            self.system("fluids", crate::fluids::tick);
            self.system("redstone", crate::redstone::tick);
            self.system("command_block", crate::command_block::tick);
            self.system("items", crate::items::tick);
            self.system("mobs", crate::mobs::tick);
            self.system("bosses", crate::bosses::tick);
            self.system("combat", crate::combat::tick);
            self.system("border", crate::border::tick);
        }
        self.system("viewer", crate::viewer::tick);
        self.system("survival", crate::survival::tick);
        self.system("devices", crate::devices::tick);
        self.system("containers", crate::containers::tick);
        self.system("portals", crate::portals::tick);
        self.system("plugins", crate::plugins::tick);
        self.system("bossbar", crate::bossbar::tick);
        self.system("scoreboard", crate::scoreboard::tick);
        self.system("progress", crate::progress::tick);
        self.system("maps", crate::maps::tick);
        self.system("guard", crate::guard::tick);
        self.system("tick_players", Self::tick_players);
        self.system("tick_chunks", Self::tick_chunks);
        self.system("track_entities", Self::track_entities);
        self.profile.end(self.tick, &self.worlds);
    }
    /// Ends the connection of somebody whose packet made the server panic.
    fn drop_client(&mut self, conn: Option<ConnId>) {
        let Some(id) = conn.and_then(|c| self.conns.get(&c).copied()) else {
            return tracing::error!("an event from the network caused a panic, please report this");
        };
        let name = self.players.get(&id).map_or_else(String::new, |p| p.profile.name.clone());
        tracing::error!("something {name} did caused a panic, please report this");
        self.expel(id);
    }
    fn net_event(&mut self, e: NetEvent) {
        match e {
            NetEvent::Join { conn, profile, info } => self.join(conn, profile, info),
            NetEvent::Leave { conn } => {
                if let Some(id) = self.conns.get(&conn).copied() {
                    self.leave(id);
                }
            }
            NetEvent::Account { name, found, src, line } => match found {
                Ok(user) => {
                    self.access.known.insert(name.to_lowercase(), user);
                    crate::commands::run(self, src, &line);
                }
                Err(e) => self.reply(src, Text::plain(format!("Could not look up {name}: {e:#}")).color("red")),
            },
            NetEvent::Answer { src, text } => self.reply(src, text),
            NetEvent::Remote { line, reply } => {
                tracing::info!("Remote console ran /{}", self.commands.loggable(line.trim().trim_start_matches('/')));
                let _ = reply.send(self.run_captured(line.trim().trim_start_matches('/')));
            }
            NetEvent::Connecting { id, profile, addr, steps } => crate::plugins::connections::connecting(self, id, profile, addr, steps),
            NetEvent::ConnectingPayload { id, channel, data } => crate::plugins::connections::connecting_payload(self, id, channel, &data),
            NetEvent::Packet { conn, data } => {
                if let Some(id) = self.conns.get(&conn).copied() {
                    self.actor = Some(id);
                    if let Err(e) = self.handle_packet(id, &data) {
                        self.kick(id, Text::plain(format!("Bad packet: {e}")));
                    }
                    self.actor = None;
                }
            }
        }
    }

    fn shutdown(&mut self) {
        tracing::info!("Stopping");
        self.attempt("ending the plugins", crate::plugins::unload_all);
        let ids: Vec<_> = self.players.keys().copied().collect();
        ids.into_iter().for_each(|id| self.attempt("closing a window", |s| crate::containers::close(s, id)));
        self.save_and_close();
        for p in self.players.values() {
            p.conn.send(crate::player::disconnect_packet(&Text::translate("multiplayer.disconnect.server_shutdown", [])));
            p.conn.close();
        }
        // let the network threads flush
        std::thread::sleep(Duration::from_millis(200));
        // chunk loaders hold on to the world folder
        self.closing.store(true, Ordering::Relaxed);
        let start = Instant::now();
        while Arc::strong_count(&self.closing) > 1 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn world(&self, dim: Dim) -> &World {
        &self.worlds[dim as usize]
    }
    pub fn world_mut(&mut self, dim: Dim) -> &mut World {
        &mut self.worlds[dim as usize]
    }
    pub fn player_by_name(&self, name: &str) -> Option<EntityId> {
        self.players.values().find(|p| p.profile.name.eq_ignore_ascii_case(name)).map(|p| p.body.id)
    }
    pub fn default_gamemode(&self) -> GameMode {
        GameMode::parse(&self.config.gamemode).unwrap_or(GameMode::Survival)
    }
    /// 0 peaceful, 1 easy, 2 normal, 3 hard
    pub fn difficulty(&self) -> i32 {
        crate::config::DIFFICULTIES.iter().position(|d| *d == self.config.difficulty).unwrap_or(2) as i32
    }

    /// Sends a packet to every player.
    pub fn broadcast(&self, p: Packet) {
        let b = p.build();
        self.players.values().for_each(|p| p.conn.send_bytes(b.clone()));
    }
    /// Sends to players in a dimension within `range` blocks of a point (sounds, particles, animations).
    pub fn broadcast_near(&self, dim: Dim, pos: crate::entity::Vec3, range: f64, p: Packet, except: Option<EntityId>) {
        let b = p.build();
        for p in self.players.values() {
            if p.body.dim == dim && Some(p.body.id) != except && crate::entity::distance(p.body.pos, pos) <= range {
                p.conn.send_bytes(b.clone());
            }
        }
    }
    /// Plays a sound (`gourd_data::sound` id) at a point. Category as in vanilla: 4 blocks, 5 hostile, 6 neutral, 7 players.
    pub fn sound(&self, dim: Dim, pos: crate::entity::Vec3, sound: u16, category: i32, volume: f32, pitch: f32, except: Option<EntityId>) {
        let [x, y, z] = pos.map(|c| (c * 8.0) as i32);
        let p = Packet::new(gourd_data::packet::play_s2c::SOUND)
            .varint(sound as i32 + 1)
            .varint(category)
            .i32(x)
            .i32(y)
            .i32(z)
            .f32(volume)
            .f32(pitch)
            .i64(rand::random());
        self.broadcast_near(dim, pos, 16.0 * volume.max(1.0) as f64, p, except);
    }
    /// Shows clients the data of a block entity again.
    pub fn block_entity_changed(&mut self, dim: Dim, pos: BlockPos) {
        self.world_mut(dim).changed.insert(pos);
    }
    /// World event such as block break particles (2001 with the block state id).
    pub fn level_event(&self, dim: Dim, pos: BlockPos, event: i32, data: i32, except: Option<EntityId>) {
        let p = Packet::new(gourd_data::packet::play_s2c::LEVEL_EVENT).i32(event).pos(pos).i32(data).bool(false);
        self.broadcast_near(dim, [pos.0 as f64, pos.1 as f64, pos.2 as f64], 64.0, p, except);
    }

    /// A world event everyone on the server hears, such as the death of a dragon.
    pub fn global_event(&self, dim: Dim, pos: BlockPos, event: i32) {
        if !self.rules.global_sound_events {
            return self.level_event(dim, pos, event, 0, None);
        }
        let at = crate::blocks::center(pos);
        for p in self.players.values() {
            let from = p.body.pos;
            let far = crate::entity::distance(from, at);
            // the client plays it at full volume only when it is close
            let heard = if p.body.dim != dim {
                from
            } else if far < 32.0 {
                at
            } else {
                std::array::from_fn(|i| from[i] + (at[i] - from[i]) / far * 32.0)
            };
            let k = Packet::new(gourd_data::packet::play_s2c::LEVEL_EVENT).i32(event).pos(crate::entity::block_pos(heard)).i32(0).bool(true);
            p.send(k);
        }
    }

    fn tick_time(&mut self) {
        if self.rules.advance_time {
            self.day_time += self.clock.advance();
        }
        if self.tick % 20 == 0 {
            self.broadcast(self.time_packet());
        }
    }
    pub fn time_packet(&self) -> Packet {
        // clocks: 0 overworld, 1 the_end
        let clock = gourd_data::id_of("world_clock", "overworld").unwrap_or(0);
        Packet::new(gourd_data::packet::play_s2c::SET_TIME)
            .i64(self.game_time as i64)
            .varint(1)
            .varint(clock as i32)
            .varlong(self.day_time as i64)
            .f32(self.clock.part)
            .f32(if self.rules.advance_time && !self.clock.paused { self.clock.rate } else { 0.0 })
    }
    pub fn spawn_packet(&self) -> Packet {
        Packet::new(gourd_data::packet::play_s2c::SET_DEFAULT_SPAWN_POSITION)
            .string("minecraft:overworld")
            .pos(self.spawn)
            .f32(self.spawn_look.0)
            .f32(self.spawn_look.1)
    }
}
