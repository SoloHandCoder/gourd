//! Connections that plugins take part in: custom payloads, players who come through a plugin, and translators, which
//! stand between clients of other versions and the server.
//!
//! ```text
//! client <- socket, compression, encryption -> pump <- packets -> translator (wasm) <- packets -> net::serve
//! ```
//! The server's side runs the same code as for everyone else, only with a [`Pipe`] in place of the socket. A client with the
//! server's own version never gets here; what it costs is one comparison when it connects.
use super::workers::{Event, Job, Mailbox, Shared};
use super::{PluginId, call_and_drain, notify};
use crate::auth::Profile;
use crate::crypto::Stream;
use crate::entity::EntityId;
use crate::net::{self, ClientInfo, ConnId, Link, NetShared, Pipe, Socket};
use crate::server::Server;
use anyhow::{Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use gourd_data::packet::play_s2c as s2c;
use gourd_plugin_types::{Call, ConnectingChange, ConnectingInfo, Permit, VirtualPlayer, encode};
use gourd_protocol::{Packet, Reader, Text, frame};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use uuid::Uuid;

/// Bytes that may be on their way through a plugin, per connection and direction.
const WINDOW: usize = 4 << 20;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PLAYERS: usize = 10_000;
/// Clients one copy of a translator takes before another copy is started.
const CLIENTS_PER_COPY: usize = 8;
/// What clients may send and get in one payload.
const MAX_IN: usize = 32_767;
const MAX_OUT: usize = 1 << 20;

/// What plugins add to connections. Empty and out of the way as long as none wants to.
#[derive(Default)]
pub struct Hooks {
    translators: RwLock<HashMap<i32, Arc<Translator>>>,
    channels: RwLock<Vec<String>>,
    watched: AtomicBool,
}
impl Hooks {
    pub fn translator(&self, protocol: i32) -> Option<Arc<Translator>> {
        self.translators.read().unwrap().get(&protocol).cloned()
    }
    /// Does a plugin want to know of players in the configuration phase?
    pub fn watched(&self) -> bool {
        self.watched.load(Ordering::Relaxed)
    }
    /// Tells a client which channels plugins listen to.
    pub fn register_packet(&self, id: i32) -> Option<Packet> {
        let c = self.channels.read().unwrap();
        (!c.is_empty()).then(|| Packet::new(id).string("minecraft:register").bytes(c.join("\0").as_bytes()))
    }
}
/// What a plugin decides about someone in the configuration phase.
pub enum Step {
    Send(Packet),
    Release,
    Kick(Text),
}

// ---- the server's end of a pipe ----

/// The way out of a [`Pipe`]: into the mailbox of a worker.
pub struct Sink {
    mailbox: Mailbox,
    conn: u64,
    translated: bool,
    room: Arc<Semaphore>,
}
impl Sink {
    fn new(mailbox: Mailbox, conn: u64, translated: bool) -> Self {
        Self { mailbox, conn, translated, room: Arc::new(Semaphore::new(WINDOW)) }
    }
    /// Waits if the plugin or the client is too slow.
    pub async fn send(&mut self, data: Bytes) {
        let Ok(room) = take_room(&self.room, data.len()).await else { return };
        self.mailbox.push(match self.translated {
            true => Event::ClientPacket { conn: self.conn, to_client: true, data, room },
            false => Event::PlayerPacket { conn: self.conn, data, room },
        });
    }
    fn control(&self, op: Op) {
        if self.translated {
            self.mailbox.push(Event::ClientControl(self.conn, op));
        }
    }
    /// The server is waiting for the next packet.
    pub fn want(&self) {
        self.control(Op::Want);
    }
    pub fn compress(&self, threshold: usize) {
        self.control(Op::Compress(threshold));
    }
    pub fn encrypt(&self, inbound: Stream, outbound: Stream) {
        self.control(Op::Encrypt(Box::new((inbound, outbound))));
    }
    /// From now on packets may come at any time.
    pub fn stream(&self) {
        self.control(Op::Stream);
    }
}
impl Drop for Sink {
    fn drop(&mut self) {
        self.control(Op::Close);
        if !self.translated {
            self.mailbox.push(Event::PlayerClosed(self.conn));
        }
    }
}
async fn take_room(room: &Arc<Semaphore>, len: usize) -> Result<OwnedSemaphorePermit> {
    Ok(room.clone().acquire_many_owned(len.clamp(1, WINDOW) as u32).await?)
}

// ---- players who come through a plugin ----

impl Shared {
    pub fn join_player(self: &Arc<Self>, owner: u32, mailbox: Mailbox, p: VirtualPlayer) -> Result<u64, String> {
        self.need(Permit::VirtualPlayers)?;
        // selectors, quotes and spaces would make the name unusable in commands
        if !(1..=16).contains(&p.name.len()) || !p.name.chars().all(|c| c.is_ascii_graphic() && !"@\"'\\/".contains(c)) {
            return Err(format!("{:?} can't be a player name", p.name));
        }
        // the client's own limits
        let small = |(n, v, s): &(String, String, Option<String>)| n.len() <= 64 && v.len() <= 32767 && s.as_ref().is_none_or(|s| s.len() <= 1024);
        if p.properties.len() > 16 || !p.properties.iter().all(small) {
            return Err("the skin or other properties are too large".into());
        }
        let conn = self.env.net.new_id();
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut players = self.players.write().unwrap();
            if self.is_closed() || players.len() >= MAX_PLAYERS {
                return Err("no more players can join".into());
            }
            players.insert(conn, (owner, tx));
        }
        let profile = Profile { name: p.name, uuid: Uuid::from_u128(p.uuid), properties: p.properties };
        let info = ClientInfo {
            locale: p.language,
            view_distance: p.view_distance as i32,
            skin_parts: p.skin_parts,
            main_hand: 1,
            brand: self.name.clone(),
            channels: vec![],
        };
        let link = Link::pipe(Pipe { rx, out: Sink::new(mailbox, conn, false) }, gourd_data::PROTOCOL);
        let shared = self.clone();
        self.env.runtime.spawn(async move {
            if let Err(e) = net::play(link, conn, p.address, shared.env.net.clone(), profile, info).await {
                tracing::debug!("[{}] player {conn}: {e:#}", shared.name);
            }
            shared.players.write().unwrap().remove(&conn);
        });
        Ok(conn)
    }
    pub fn player_packet(&self, conn: u64, data: &[u8]) -> Result<(), String> {
        if data.len() > frame::MAX_PACKET {
            return Err("this packet is too large".into());
        }
        // gone already is normal: the plugin may not know yet
        if let Some((_, tx)) = self.players.read().unwrap().get(&conn) {
            let _ = tx.send(Bytes::copy_from_slice(data));
        }
        Ok(())
    }
    pub fn player_leave(&self, conn: u64) {
        self.players.write().unwrap().remove(&conn);
    }
}

// ---- translators ----

/// What happens at a client's socket, in this order.
pub enum Op {
    Packet(Bytes),
    Compress(usize),
    /// Inbound and outbound.
    Encrypt(Box<(Stream, Stream)>),
    /// Read one more packet.
    Want,
    /// Read as they come.
    Stream,
    /// Forget this after everything before is sent.
    Room(Box<dyn Send>),
    Close,
}
/// Both ways out of a translator.
pub struct ClientEnd {
    ops: mpsc::UnboundedSender<Op>,
    server: mpsc::UnboundedSender<Bytes>,
    /// Something went to the server since the client's last packet.
    fed: bool,
}
impl super::workers::Local {
    pub fn send_client(&mut self, conn: u64, data: &[u8]) -> Result<(), String> {
        self.forward(conn, true, Bytes::copy_from_slice(data))
    }
    pub fn send_server(&mut self, conn: u64, data: &[u8]) -> Result<(), String> {
        self.forward(conn, false, Bytes::copy_from_slice(data))
    }
    fn forward(&mut self, conn: u64, to_client: bool, data: Bytes) -> Result<(), String> {
        if data.is_empty() || data.len() > 4 * frame::MAX_PACKET {
            return Err("a packet can't be empty or this large".into());
        }
        let Some(c) = self.clients.get_mut(&conn) else { return Ok(()) };
        if to_client {
            let _ = c.ops.send(Op::Packet(data));
        } else {
            c.fed = true;
            let _ = c.server.send(data);
        }
        Ok(())
    }
    pub fn pass(&mut self, i: u32, id: Option<i32>) -> Result<(), String> {
        let (conn, to_client, data) = self.batch.get(i as usize).cloned().flatten().ok_or("there is no such packet")?;
        let data = match id {
            None => data,
            Some(id) => {
                let mut r = Reader::new(&data);
                r.varint().map_err(|e| e.to_string())?;
                Packet::new(id).bytes(r.data).build()
            }
        };
        self.forward(conn, to_client, data)
    }
    pub fn close_client(&mut self, conn: u64) {
        if let Some(c) = self.clients.get(&conn) {
            let _ = c.ops.send(Op::Close);
        }
    }
    pub fn control(&mut self, conn: u64, op: Op) {
        if let Some(c) = self.clients.get(&conn) {
            let _ = c.ops.send(op);
        }
    }
    /// The plugin is done with a packet.
    pub fn handled(&mut self, conn: u64, to_client: bool, room: Box<dyn Send>) {
        let Some(c) = self.clients.get_mut(&conn) else { return };
        if to_client {
            let _ = c.ops.send(Op::Room(room));
        } else if !std::mem::take(&mut c.fed) {
            // the server is still waiting for one
            let _ = c.ops.send(Op::Want);
        }
    }
}

/// The translator of one plugin. Runs as several workers that share the clients.
pub struct Translator {
    plugin: Arc<Shared>,
    job: Job,
    /// Worker and how many clients it has.
    copies: Mutex<Vec<(u32, Arc<AtomicUsize>)>>,
}
/// Counts a client until it is gone.
pub struct Assigned(Arc<AtomicUsize>, Arc<Shared>);
/// Keeps a client in the list of its plugin.
struct Known(Assigned, ConnId);
impl Known {
    fn new(a: Assigned, conn: ConnId) -> Self {
        a.1.translated.lock().unwrap().insert(conn);
        Self(a, conn)
    }
}
impl Drop for Known {
    fn drop(&mut self) {
        self.0.1.translated.lock().unwrap().remove(&self.1);
    }
}
impl Drop for Assigned {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
impl Translator {
    /// The copy that a new client talks to.
    pub fn assign(&self) -> Result<(Mailbox, Assigned)> {
        let mut copies = self.copies.lock().unwrap();
        copies.retain(|c| self.plugin.mailbox(c.0).is_some());
        let busiest_ok = copies.iter().map(|c| c.1.load(Ordering::Relaxed)).min().is_some_and(|n| n < CLIENTS_PER_COPY);
        let max = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
        if copies.is_empty() || !busiest_ok && copies.len() < max {
            match self.plugin.start_worker(self.job.clone()) {
                Ok(id) => copies.push((id, Default::default())),
                Err(e) if copies.is_empty() => bail!("no translator: {e}"),
                Err(_) => {}
            }
        }
        let Some((id, count)) = copies.iter().min_by_key(|c| c.1.load(Ordering::Relaxed)) else { bail!("no translator") };
        let Some(mailbox) = self.plugin.mailbox(*id) else { bail!("the translator is being stopped") };
        count.fetch_add(1, Ordering::Relaxed);
        Ok((mailbox, Assigned(count.clone(), self.plugin.clone())))
    }
}
/// Starts translating for clients with these protocol versions.
pub fn add_translator(s: &mut Server, plugin: &Arc<Shared>, protocols: Vec<i32>, job: Job) -> Result<(), String> {
    plugin.need(Permit::Translate)?;
    let t = Arc::new(Translator { plugin: plugin.clone(), job, copies: Default::default() });
    let mut all = s.net.hooks.translators.write().unwrap();
    for p in &protocols {
        if *p == gourd_data::PROTOCOL {
            return Err(format!("{p} is the protocol version of the server itself"));
        }
        if let Some(other) = all.get(p) {
            return Err(format!("{} already translates protocol version {p}", other.plugin.name));
        }
    }
    // the first copy starts now, so that mistakes show up at once
    t.copies.lock().unwrap().push((plugin.start_worker(t.job.clone())?, Default::default()));
    protocols.into_iter().for_each(|p| drop(all.insert(p, t.clone())));
    Ok(())
}

struct Gone(Mailbox, u64);
impl Drop for Gone {
    fn drop(&mut self) {
        self.0.push(Event::ClientClosed(self.1));
    }
}
/// Runs the connection of a client that talks through a translator. `first` is its handshake.
pub async fn translated(
    socket: Socket,
    first: Bytes,
    protocol: i32,
    (mailbox, assigned): (Mailbox, Assigned),
    addr: SocketAddr,
    shared: Arc<NetShared>,
    permit: OwnedSemaphorePermit,
) -> Result<()> {
    let conn = shared.new_id();
    let _known = Known::new(assigned, conn);
    let (ops, ops_rx) = mpsc::unbounded_channel();
    let (server, server_rx) = mpsc::unbounded_channel();
    mailbox.push(Event::ClientOpen { conn, protocol, address: addr, end: ClientEnd { ops, server, fed: false } });
    let gone = Gone(mailbox.clone(), conn);
    let link = Link::pipe(Pipe { rx: server_rx, out: Sink::new(mailbox.clone(), conn, true) }, protocol);
    let server = tokio::spawn(net::serve(link, None, conn, addr, shared, permit));

    let Socket { rd, wr, buf, .. } = socket;
    let state = State::default();
    let first = Packet::new(gourd_data::packet::handshake_c2s::INTENTION).bytes(&first).build();
    let r = tokio::select! {
        r = pump_in(first, rd, buf, &state, &mailbox, conn) => r,
        r = pump_out(ops_rx, wr, &state) => r,
    };
    drop(gone);
    server.await??;
    r
}
/// How the client's packets are to be read.
#[derive(Default)]
struct State {
    now: Mutex<Now>,
    changed: Notify,
}
#[derive(Default)]
struct Now {
    compressed: bool,
    decrypt: Option<Stream>,
    /// Before the play state, packets are read only when the server waits for one: the answer to the last may change how
    /// the next one is read.
    wanted: bool,
    stream: bool,
}
impl State {
    fn change(&self, f: impl FnOnce(&mut Now)) {
        f(&mut self.now.lock().unwrap());
        self.changed.notify_one();
    }
    async fn wanted(&self) {
        while !matches!(*self.now.lock().unwrap(), Now { wanted: true, .. } | Now { stream: true, .. }) {
            self.changed.notified().await;
        }
    }
}
async fn pump_in(first: Bytes, mut rd: OwnedReadHalf, mut buf: BytesMut, state: &State, mailbox: &Mailbox, conn: u64) -> Result<()> {
    let window = Arc::new(Semaphore::new(WINDOW));
    let mut next = Some(first);
    loop {
        state.wanted().await;
        let data = match next.take() {
            Some(f) => f,
            None => loop {
                let compressed = state.now.lock().unwrap().compressed;
                if let Some(f) = frame::decode(&mut buf, compressed)? {
                    break f;
                }
                let n = tokio::time::timeout(IDLE_TIMEOUT, rd.read_buf(&mut buf)).await??;
                ensure!(n > 0, "closed");
                if let Some(s) = &mut state.now.lock().unwrap().decrypt {
                    let old = buf.len() - n;
                    s.decrypt(&mut buf[old..]);
                }
            },
        };
        ensure!(!data.is_empty(), "empty packet");
        let room = take_room(&window, data.len()).await?;
        state.now.lock().unwrap().wanted = false;
        mailbox.push(Event::ClientPacket { conn, to_client: false, data, room });
    }
}
async fn pump_out(mut ops: mpsc::UnboundedReceiver<Op>, mut wr: OwnedWriteHalf, state: &State) -> Result<()> {
    let (mut out, mut rooms) = (vec![], vec![]);
    let (mut compression, mut encrypt) = (None, None::<Stream>);
    let mut closing = false;
    while let Some(first) = ops.recv().await {
        let mut next = Some(first);
        while let Some(op) = next {
            match op {
                Op::Packet(p) => {
                    let start = out.len();
                    frame::encode(&p, compression, &mut out);
                    if let Some(s) = &mut encrypt {
                        s.encrypt(&mut out[start..]);
                    }
                }
                Op::Compress(t) => {
                    compression = Some(t);
                    state.change(|n| n.compressed = true);
                }
                Op::Encrypt(s) => {
                    let (inbound, outbound) = *s;
                    state.change(|n| n.decrypt = Some(inbound));
                    encrypt = Some(outbound);
                }
                Op::Stream => state.change(|n| n.stream = true),
                Op::Want => state.change(|n| n.wanted = true),
                Op::Room(r) => rooms.push(r),
                Op::Close => {
                    closing = true;
                    break;
                }
            }
            next = if out.len() < 1 << 18 { ops.try_recv().ok() } else { None };
        }
        tokio::time::timeout(IDLE_TIMEOUT, wr.write_all(&out)).await??;
        out.clear();
        rooms.clear();
        if closing {
            break;
        }
    }
    let _ = wr.shutdown().await;
    Ok(())
}

// ---- payloads and the configuration phase, on the game thread ----

/// Someone in the configuration phase.
pub struct Joining {
    info: ConnectingInfo,
    steps: mpsc::UnboundedSender<Step>,
    /// Plugins that aren't ready.
    holds: HashSet<PluginId>,
}

/// Names of channels look like `voicechat:secret`.
fn channel_name(c: &str) -> Result<(), String> {
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c));
    match c.split_once(':') {
        Some((a, b)) if ok(a) && ok(b) && !b.contains(':') && c.len() <= 256 => Ok(()),
        _ => Err(format!("{c:?} can't be a channel; name it like \"myplugin:hello\"")),
    }
}
fn payload_packet(id: i32, channel: &str, data: &[u8]) -> Result<Packet, String> {
    channel_name(channel)?;
    if data.len() > MAX_OUT {
        return Err(format!("{} bytes are too much for one payload, the limit is {MAX_OUT}", data.len()));
    }
    Ok(Packet::new(id).string(channel).bytes(data))
}

/// Brings what the network threads know in line with what plugins want, and tells clients about changed channels.
pub fn refresh(s: &mut Server) {
    let hooks = &s.net.hooks;
    let mut channels: Vec<String> = s.plugins.list.iter().flat_map(|p| p.channels.iter().cloned()).collect();
    channels.sort();
    channels.dedup();
    let old = std::mem::replace(&mut *hooks.channels.write().unwrap(), channels.clone());
    let change = |name: &str, list: Vec<&str>| {
        if !list.is_empty() {
            s.broadcast(Packet::new(s2c::CUSTOM_PAYLOAD).string(name).bytes(list.join("\0").as_bytes()));
        }
    };
    let missing = |a: &'_ [String], b: &[String]| a.iter().filter(|c| !b.contains(c)).cloned().collect::<Vec<_>>();
    let (added, removed) = (missing(&channels, &old), missing(&old, &channels));
    change("minecraft:register", added.iter().map(String::as_str).collect());
    change("minecraft:unregister", removed.iter().map(String::as_str).collect());
    hooks.watched.store(s.plugins.list.iter().any(|p| p.watches), Ordering::Relaxed);
}
pub fn open_channel(s: &mut Server, plugin: PluginId, channel: String) -> Result<(), String> {
    channel_name(&channel)?;
    if channel.starts_with("minecraft:") {
        return Err(format!("{channel} belongs to the game"));
    }
    if let Some(p) = s.plugins.list.iter().find(|p| p.id != plugin && p.channels.contains(&channel)) {
        return Err(format!("the channel {channel} is already used by {}", p.info.name));
    }
    if let Some(p) = s.plugins.slot(plugin).filter(|p| !p.channels.contains(&channel)) {
        super::room(p.channels.len(), "channels")?;
        p.channels.push(channel);
        refresh(s);
    }
    Ok(())
}
pub fn close_channel(s: &mut Server, plugin: PluginId, channel: &str) {
    if let Some(p) = s.plugins.slot(plugin) {
        p.channels.retain(|c| c != channel);
        refresh(s);
    }
}
pub fn send_payload(s: &Server, player: EntityId, channel: &str, data: &[u8]) -> Result<(), String> {
    let p = payload_packet(s2c::CUSTOM_PAYLOAD, channel, data)?;
    s.players.get(&player).into_iter().for_each(|to| to.send(p.clone()));
    Ok(())
}

/// Something a client in the world sent on a channel.
pub fn payload(s: &mut Server, player: EntityId, r: &mut Reader) -> Result<()> {
    let channel = r.string(32767)?;
    ensure!(r.data.len() <= MAX_IN, "payload too large");
    let Some(p) = s.players.get_mut(&player) else { return Ok(()) };
    if p.info.payload(channel, r.data) {
        return Ok(());
    }
    let Some(plugin) = s.plugins.list.iter().find(|p| p.channels.iter().any(|c| c == channel)).map(|p| p.id) else { return Ok(()) };
    let Some(who) = super::api::entity_ref(s, player) else { return Ok(()) };
    let mut call = encode(&Call::Payload { player: who, channel: channel.to_owned() });
    call.extend(r.data);
    notify(s, plugin, call);
    Ok(())
}

pub fn connecting(s: &mut Server, id: ConnId, profile: Profile, addr: SocketAddr, steps: mpsc::UnboundedSender<Step>) {
    let info = ConnectingInfo { id, name: profile.name, uuid: profile.uuid.as_u128(), address: addr.ip().to_canonical().to_string() };
    s.plugins.joining.retain(|_, j| !j.steps.is_closed());
    s.plugins.joining.insert(id, Joining { info: info.clone(), steps, holds: HashSet::new() });
    let watching: Vec<PluginId> = s.plugins.list.iter().filter(|p| p.watches && p.error.is_none()).map(|p| p.id).collect();
    let call = encode(&Call::Connecting(info));
    for p in watching {
        // must answer now, or the player would be let through
        let _ = call_and_drain(s, p, &call);
    }
    release(s, id, None);
}
/// Lets someone in when no plugin objects any more.
fn release(s: &mut Server, id: ConnId, by: Option<PluginId>) {
    let Some(j) = s.plugins.joining.get_mut(&id) else { return };
    by.iter().for_each(|p| {
        j.holds.remove(p);
    });
    if j.holds.is_empty() {
        let _ = j.steps.send(Step::Release);
        s.plugins.joining.remove(&id);
    }
}
pub fn connecting_payload(s: &mut Server, id: ConnId, channel: String, data: &[u8]) {
    let Some(plugin) = s.plugins.list.iter().find(|p| p.channels.contains(&channel)).map(|p| p.id) else { return };
    let mut call = encode(&Call::ConnectingPayload { id, channel });
    call.extend(data);
    notify(s, plugin, call);
}
pub fn change_connecting(s: &mut Server, plugin: PluginId, id: ConnId, c: ConnectingChange) -> Result<(), String> {
    let Some(j) = s.plugins.joining.get_mut(&id) else { return Ok(()) };
    match c {
        ConnectingChange::Payload(channel, data) => {
            let p = payload_packet(gourd_data::packet::configuration_s2c::CUSTOM_PAYLOAD, &channel, &data)?;
            let _ = j.steps.send(Step::Send(p));
        }
        ConnectingChange::Hold => drop(j.holds.insert(plugin)),
        ConnectingChange::Release => release(s, id, Some(plugin)),
        ConnectingChange::Kick(why) => {
            tracing::info!("{} was refused: {why}", j.info.name);
            let _ = j.steps.send(Step::Kick(super::text::parse(&why)));
            s.plugins.joining.remove(&id);
        }
    }
    Ok(())
}

/// Takes a plugin out of all connections. Its clients are told goodbye while it can still translate that.
pub fn teardown(s: &mut Server, plugin: PluginId, shared: &Arc<Shared>) {
    /// How long goodbyes may take. The game waits for this.
    const GOODBYE: Duration = Duration::from_millis(500);
    s.net.hooks.translators.write().unwrap().retain(|_, t| !Arc::ptr_eq(&t.plugin, shared));
    let held: Vec<ConnId> = s.plugins.joining.iter().filter(|(_, j)| j.holds.contains(&plugin)).map(|(id, _)| *id).collect();
    held.into_iter().for_each(|id| release(s, id, Some(plugin)));
    refresh(s);

    let mut players: Vec<ConnId> = shared.translated.lock().unwrap().iter().copied().collect();
    players.extend(shared.players.read().unwrap().keys());
    let mut kicked = false;
    for id in players.iter().filter_map(|c| s.conns.get(c).copied()).collect::<Vec<_>>() {
        s.kick(id, Text::plain(format!("The plugin {} was stopped", shared.name)));
        kicked = true;
    }
    let start = std::time::Instant::now();
    while kicked && start.elapsed() < GOODBYE && (!shared.translated.lock().unwrap().is_empty() || !shared.players.read().unwrap().is_empty()) {
        std::thread::sleep(Duration::from_millis(5));
    }
}
