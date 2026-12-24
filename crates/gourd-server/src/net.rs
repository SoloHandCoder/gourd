//! Connections: everything before the play state happens here, then packets are handed to the game thread.
//!
//! A connection is a [`Link`]: usually a socket, or a [`Pipe`] to a plugin that translates packets or plays for someone.
use crate::access::User;
use crate::auth::{self, Profile};
use crate::commands::Source;
use crate::config::Config;
use crate::crypto::{ClassicKeys, KeyExchange, Stream};
use crate::plugins::connections::{self, Hooks, Sink, Step};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use gourd_data::packet::*;
use gourd_protocol::{Packet, Reader, Text, frame};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

pub type ConnId = u64;

/// Time to get from connecting into the world.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
/// Silence after which a connection counts as dead, in either direction.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Connections that may be logging in at once.
const MAX_LOGINS: usize = 1000;
/// Bytes that may wait for a slow client before it is dropped.
const MAX_QUEUED: usize = 64 << 20;
/// What a packet counts for whose size isn't known yet. That is nearly always a chunk.
const LATER: usize = 32 << 10;

/// What the game thread hears from connections.
pub enum NetEvent {
    Join {
        conn: Conn,
        profile: Profile,
        info: ClientInfo,
    },
    Packet {
        conn: ConnId,
        data: Bytes,
    },
    Leave {
        conn: ConnId,
    },
    /// Answer to an account lookup; `line` is the command that needed it.
    Account {
        name: String,
        found: Result<Option<User>>,
        src: Source,
        line: String,
    },
    /// Someone is in the configuration phase and a plugin wants to know. See `plugins/connections.rs`.
    Connecting {
        id: ConnId,
        profile: Profile,
        addr: SocketAddr,
        steps: mpsc::UnboundedSender<Step>,
    },
    ConnectingPayload {
        id: ConnId,
        channel: String,
        data: Bytes,
    },
    /// The late answer of a command that had to work for a while.
    Answer {
        src: Source,
        text: Text,
    },
    /// A command from a remote console and where to send its output.
    Remote {
        line: String,
        reply: tokio::sync::oneshot::Sender<String>,
    },
}

impl NetEvent {
    /// The client it came from.
    pub fn conn(&self) -> Option<ConnId> {
        match self {
            Self::Join { conn, .. } => Some(conn.id),
            Self::Packet { conn, .. } | Self::Leave { conn } => Some(*conn),
            _ => None,
        }
    }
}

/// Sends to one client. Cheap to clone; never blocks.
#[derive(Clone)]
pub struct Conn {
    pub id: ConnId,
    pub addr: SocketAddr,
    tx: mpsc::UnboundedSender<Out>,
    queued: Arc<Queued>,
}
#[derive(Default)]
struct Queued {
    bytes: AtomicUsize,
    overflow: Notify,
}
/// A packet that is still being encoded on another thread, as the finished frame. Several clients can wait for the same.
pub type Later = watch::Receiver<Option<Bytes>>;
enum Out {
    Packet(Bytes),
    Later(Later),
    Close,
}
impl Conn {
    fn new(id: ConnId, addr: SocketAddr) -> (Self, mpsc::UnboundedReceiver<Out>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { id, addr, tx, queued: Default::default() }, rx)
    }
    pub fn send(&self, p: Packet) {
        self.send_bytes(p.build());
    }
    pub fn send_bytes(&self, b: Bytes) {
        if self.queued.bytes.fetch_add(b.len(), Ordering::Relaxed) > MAX_QUEUED {
            // too slow to keep up: end the connection instead of using ever more memory
            self.queued.bytes.fetch_sub(b.len(), Ordering::Relaxed);
            self.queued.overflow.notify_one();
            return;
        }
        let _ = self.tx.send(Out::Packet(b));
    }
    /// Sends something as soon as it is ready; what is sent afterwards waits for it.
    pub fn send_later(&self, l: Later) {
        self.queued.bytes.fetch_add(LATER, Ordering::Relaxed);
        let _ = self.tx.send(Out::Later(l));
    }
    /// Closes after everything already queued is sent.
    pub fn close(&self) {
        let _ = self.tx.send(Out::Close);
    }
}

/// Client settings (language, view distance, skin parts...).
#[derive(Clone, Debug, Default)]
pub struct ClientInfo {
    pub locale: String,
    pub view_distance: i32,
    pub skin_parts: u8,
    pub main_hand: i32,
    /// What the client calls itself, such as `vanilla` or `fabric`, and the channels its mods listen to. Only filled in when
    /// someone joins.
    pub brand: String,
    pub channels: Vec<String>,
}
impl ClientInfo {
    pub fn read(r: &mut Reader) -> Result<Self> {
        let locale = r.string(16)?.to_owned();
        let view_distance = r.i8()? as i32;
        r.varint()?; // chat visibility
        r.bool()?; // chat colours
        Ok(Self { locale, view_distance, skin_parts: r.u8()?, main_hand: r.varint()?, ..Self::default() })
    }
}

/// Shared by all connections.
pub struct NetShared {
    pub config: Config,
    pub online: AtomicUsize,
    /// Players named in the server list.
    pub sample: Mutex<Vec<(String, Uuid)>>,
    pub events: mpsc::UnboundedSender<NetEvent>,
    pub session: Uuid,
    pub mojang: Arc<auth::Mojang>,
    /// `server-icon.png` as a data URL.
    icon: Option<String>,
    logins: Arc<Semaphore>,
    pub(crate) throttle: Mutex<Throttle>,
    next: AtomicU64,
    /// What plugins add to connections.
    pub hooks: Hooks,
}
impl NetShared {
    pub fn new(config: Config, events: mpsc::UnboundedSender<NetEvent>) -> Self {
        Self {
            online: AtomicUsize::new(0),
            sample: Mutex::default(),
            events,
            session: Uuid::new_v4(),
            mojang: Arc::new(auth::Mojang::new(&config.discovery_url)),
            icon: if config.persistent() { load_icon(&config.dir.join("server-icon.png")) } else { None },
            logins: Arc::new(Semaphore::new(MAX_LOGINS)),
            throttle: Mutex::default(),
            next: AtomicU64::new(1),
            hooks: Hooks::default(),
            config,
        }
    }
    pub fn new_id(&self) -> ConnId {
        self.next.fetch_add(1, Ordering::Relaxed)
    }
}

fn load_icon(path: &std::path::Path) -> Option<String> {
    use base64::prelude::*;
    let png = std::fs::read(path).ok()?;
    let size = |at: usize| png.get(at..at + 4) == Some(&[0, 0, 0, 64]);
    if !png.starts_with(b"\x89PNG") || !size(16) || !size(20) {
        tracing::warn!("{} must be a 64x64 PNG", path.display());
        return None;
    }
    Some(format!("data:image/png;base64,{}", BASE64_STANDARD.encode(png)))
}

/// Counts new connections per address in windows of 10 seconds.
#[derive(Default)]
pub(crate) struct Throttle(HashMap<IpAddr, (Instant, u32)>);
impl Throttle {
    pub(crate) fn allow(&mut self, ip: IpAddr, limit: u32, now: Instant) -> bool {
        const WINDOW: Duration = Duration::from_secs(10);
        let ip = match ip.to_canonical() {
            // one customer usually has a whole /64
            IpAddr::V6(v) if !v.is_loopback() => IpAddr::V6((u128::from(v) >> 64 << 64).into()),
            ip => ip,
        };
        if limit == 0 || ip.is_loopback() {
            return true;
        }
        if self.0.len() > 4096 {
            self.0.retain(|_, (t, _)| now - *t < WINDOW);
        }
        let e = self.0.entry(ip).or_insert((now, 0));
        if now - e.0 >= WINDOW {
            *e = (now, 0);
        }
        e.1 += 1;
        e.1 <= limit
    }
}

/// Limits what a player may send per second. Big packets count as several.
struct Budget {
    limit: u32,
    used: u32,
    since: Instant,
}
impl Budget {
    fn allow(&mut self, size: usize, now: Instant) -> bool {
        if now - self.since >= Duration::from_secs(1) {
            (self.used, self.since) = (0, now);
        }
        self.used += 1 + (size >> 13) as u32;
        self.limit == 0 || self.used <= self.limit
    }
}

pub async fn listen(listener: TcpListener, shared: Arc<NetShared>) {
    loop {
        match listener.accept().await {
            Ok((s, addr)) => {
                if !shared.throttle.lock().unwrap().allow(addr.ip(), shared.config.connections_per_address, Instant::now()) {
                    tracing::debug!("{addr}: too many connections");
                    continue;
                }
                let shared = shared.clone();
                tokio::spawn(async move {
                    if let Err(e) = connection(s, addr, shared).await {
                        tracing::debug!("{addr}: {e:#}");
                    }
                });
            }
            Err(e) => {
                tracing::warn!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// A connection before the play state, used in lockstep.
pub struct Link {
    io: Io,
    /// The version of the client's own protocol. Differs from ours only behind a translator.
    protocol: i32,
}
enum Io {
    Socket(Box<Socket>),
    Pipe(Pipe),
}
pub struct Socket {
    pub rd: OwnedReadHalf,
    pub wr: OwnedWriteHalf,
    pub buf: BytesMut,
    compression: Option<usize>,
    /// Inbound and outbound.
    encryption: Option<(Stream, Stream)>,
}
/// A connection whose other end is a plugin.
pub struct Pipe {
    pub rx: mpsc::UnboundedReceiver<Bytes>,
    pub out: Sink,
}
/// Id and fields of a packet.
fn split(f: &Bytes) -> Result<(i32, Bytes)> {
    let mut r = Reader::new(f);
    let id = r.varint()?;
    Ok((id, f.slice(f.len() - r.data.len()..)))
}
impl Socket {
    async fn read(&mut self) -> Result<Bytes> {
        loop {
            if let Some(f) = frame::decode(&mut self.buf, self.compression.is_some())? {
                return Ok(f);
            }
            let n = self.rd.read_buf(&mut self.buf).await?;
            ensure!(n > 0, "closed");
            if let Some((s, _)) = &mut self.encryption {
                let old = self.buf.len() - n;
                s.decrypt(&mut self.buf[old..]);
            }
        }
    }
}
impl Link {
    fn socket(s: TcpStream) -> Self {
        let (rd, wr) = s.into_split();
        let s = Socket { rd, wr, buf: BytesMut::new(), compression: None, encryption: None };
        Self { io: Io::Socket(Box::new(s)), protocol: gourd_data::PROTOCOL }
    }
    pub fn pipe(p: Pipe, protocol: i32) -> Self {
        Self { io: Io::Pipe(p), protocol }
    }
    pub async fn read(&mut self) -> Result<(i32, Bytes)> {
        let f = match &mut self.io {
            Io::Socket(s) => s.read().await?,
            Io::Pipe(p) => match p.rx.try_recv() {
                Ok(f) => f,
                Err(_) => {
                    p.out.want();
                    p.rx.recv().await.context("closed")?
                }
            },
        };
        split(&f)
    }
    pub async fn write(&mut self, p: Packet) -> Result<()> {
        match &mut self.io {
            Io::Socket(link) => {
                let mut out = vec![];
                frame::encode(&p.buf, link.compression, &mut out);
                if let Some((_, s)) = &mut link.encryption {
                    s.encrypt(&mut out);
                }
                link.wr.write_all(&out).await?;
            }
            Io::Pipe(link) => link.out.send(p.build()).await,
        }
        Ok(())
    }
    /// Counts for the next packet in each direction.
    fn compress(&mut self, threshold: Option<usize>) {
        match &mut self.io {
            Io::Socket(s) => s.compression = threshold,
            Io::Pipe(p) => threshold.into_iter().for_each(|t| p.out.compress(t)),
        }
    }
    fn encrypt(&mut self, inbound: Stream, outbound: Stream) -> Result<()> {
        match &mut self.io {
            Io::Socket(s) => {
                ensure!(s.buf.is_empty(), "sent something too early");
                s.encryption = Some((inbound, outbound));
            }
            Io::Pipe(p) => p.out.encrypt(inbound, outbound),
        }
        Ok(())
    }
    async fn login_disconnect(&mut self, t: Text) -> Result<()> {
        self.write(Packet::new(login_s2c::LOGIN_DISCONNECT).string(&t.to_json())).await
    }
}

async fn connection(s: TcpStream, addr: SocketAddr, shared: Arc<NetShared>) -> Result<()> {
    s.set_nodelay(true)?;
    let Ok(permit) = shared.logins.clone().try_acquire_owned() else { bail!("too many logins at once") };
    let mut link = Link::socket(s);
    let first = tokio::time::timeout(LOGIN_TIMEOUT, link.read()).await??;
    let protocol = if first.0 == handshake_c2s::INTENTION { Reader::new(&first.1).varint()? } else { gourd_data::PROTOCOL };
    if protocol != gourd_data::PROTOCOL
        && let Some(Ok(translator)) = shared.hooks.translator(protocol).map(|t| t.assign())
        && let Io::Socket(socket) = link.io
    {
        return connections::translated(*socket, first.1, protocol, translator, addr, shared, permit).await;
    }
    let id = shared.new_id();
    serve(link, Some(first), id, addr, shared, permit).await
}

/// Takes a connection from its first packet to its end. `permit` limits how many are logging in.
pub async fn serve(
    mut link: Link,
    first: Option<(i32, Bytes)>,
    id: ConnId,
    addr: SocketAddr,
    shared: Arc<NetShared>,
    permit: OwnedSemaphorePermit,
) -> Result<()> {
    let (profile, info) = match tokio::time::timeout(LOGIN_TIMEOUT, handshake(&mut link, first, id, addr, &shared)).await? {
        Ok(Some(x)) => x,
        Ok(None) => return Ok(()),
        Err(e) => return Err(e),
    };
    drop(permit);
    play(link, id, addr, shared, profile, info).await
}

/// Runs handshake, status, login and configuration. `None` when the client only wanted the status.
async fn handshake(
    link: &mut Link,
    first: Option<(i32, Bytes)>,
    conn: ConnId,
    addr: SocketAddr,
    shared: &NetShared,
) -> Result<Option<(Profile, ClientInfo)>> {
    let (id, data) = match first {
        Some(p) => p,
        None => link.read().await?,
    };
    ensure!(id == handshake_c2s::INTENTION, "expected handshake");
    let mut r = Reader::new(&data);
    let protocol = r.varint()?;
    r.string(1024)?;
    r.u16()?;
    match r.varint()? {
        1 => {
            status(link, shared).await?;
            return Ok(None);
        }
        2 | 3 => {}
        i => bail!("unknown intent {i}"),
    }
    // behind a translator the client's own version is fine
    if protocol != gourd_data::PROTOCOL && protocol != link.protocol {
        let key = if protocol < gourd_data::PROTOCOL { "outdated_client" } else { "outdated_server" };
        link.login_disconnect(Text::translate(&format!("multiplayer.disconnect.{key}"), [gourd_data::VERSION.into()])).await?;
        return Ok(None);
    }
    let profile = login(link, addr, shared).await?;
    let info = configure(link, conn, addr, &profile, shared).await?;
    Ok(Some((profile, info)))
}

async fn status(link: &mut Link, shared: &NetShared) -> Result<()> {
    loop {
        let (id, data) = link.read().await?;
        match id {
            status_c2s::STATUS_REQUEST => {
                let c = &shared.config;
                let sample: Vec<_> =
                    shared.sample.lock().unwrap().iter().map(|(name, id)| serde_json::json!({ "name": name, "id": id.to_string() })).collect();
                let mut json = serde_json::json!({
                    "version": { "name": gourd_data::VERSION, "protocol": link.protocol },
                    "players": { "max": c.max_players, "online": shared.online.load(Ordering::Relaxed), "sample": sample },
                    "description": Text::legacy(&c.motd).0,
                });
                if let Some(i) = &shared.icon {
                    json["favicon"] = i.as_str().into();
                }
                link.write(Packet::new(status_s2c::STATUS_RESPONSE).string(&json.to_string())).await?;
            }
            status_c2s::PING_REQUEST => {
                link.write(Packet::new(status_s2c::PONG_RESPONSE).i64(Reader::new(&data).i64()?)).await?;
                return Ok(());
            }
            _ => bail!("unexpected status packet {id}"),
        }
    }
}

async fn login(link: &mut Link, addr: SocketAddr, shared: &NetShared) -> Result<Profile> {
    let (id, data) = link.read().await?;
    ensure!(id == login_c2s::HELLO, "expected login hello");
    let name = Reader::new(&data).string(16)?.to_owned();
    ensure!(auth::valid_name(&name), "bad player name");
    let classic = link.protocol < FIRST_WITH_KEY_EXCHANGE;
    let profile = match shared.config.online_mode {
        true if classic => authenticate_classic(link, addr, shared, name).await?,
        true => authenticate(link, addr, shared, name).await?,
        false => auth::offline_profile(&name),
    };
    let threshold = shared.config.compression();
    if let Some(t) = threshold {
        link.write(Packet::new(login_s2c::SETUP_COMPRESSION).varint(t as i32)).await?;
    }
    // compression starts with the packet after the acknowledgement, in both directions; for older clients at once
    let options = if threshold.is_some() && !classic { 2 } else { 0 };
    if classic {
        link.compress(threshold);
    }
    link.write(write_profile(Packet::new(login_s2c::LOGIN_FINISHED).uuid(profile.uuid), &profile).uuid(shared.session).u8(options)).await?;
    let (id, _) = link.read().await?;
    ensure!(id == login_c2s::LOGIN_ACKNOWLEDGED, "expected login acknowledgement");
    if !classic {
        link.compress(threshold);
    }
    Ok(profile)
}

/// Protocol version of 26.4. Clients before it use RSA, and begin with encryption and compression without being told.
const FIRST_WITH_KEY_EXCHANGE: i32 = 778;

/// Agrees on keys with the client, has Mojang confirm the account and turns on encryption.
async fn authenticate(link: &mut Link, addr: SocketAddr, shared: &NetShared, name: String) -> Result<Profile> {
    let exchange = KeyExchange::new();
    let hello = Packet::new(login_s2c::KEY).i64(exchange.salt).string(crate::crypto::SERVER_NAME).byte_array(&exchange.public_key());
    link.write(hello.bool(true)).await?;
    let (id, data) = link.read().await?;
    ensure!(id == login_c2s::KEY, "expected key packet");
    let mut r = Reader::new(&data);
    let session = exchange.finish(r.byte_array(128)?, &name, r.take(32)?, link.protocol)?;
    let profile = verify(link, addr, shared, name, session.server_id).await?;
    link.write(Packet::new(login_s2c::APPLY_OPTIONS).u8(1)).await?;
    let (id, _) = link.read().await?;
    ensure!(id == login_c2s::OPTIONS_APPLIED, "expected options acknowledgement");
    link.encrypt(session.inbound, session.outbound)?;
    Ok(profile)
}
/// The same for clients before 26.4, which only get here through a translator. The packets are those of 26.3.
async fn authenticate_classic(link: &mut Link, addr: SocketAddr, shared: &NetShared, name: String) -> Result<Profile> {
    let keys = tokio::task::spawn_blocking(ClassicKeys::get).await??;
    let token: [u8; 4] = rand::random();
    link.write(Packet::new(login_s2c::KEY).string("").byte_array(&keys.public).byte_array(&token).bool(true)).await?;
    let (id, data) = link.read().await?;
    ensure!(id == login_c2s::KEY, "expected key packet");
    let mut r = Reader::new(&data);
    let (secret, server_id) = keys.finish(r.byte_array(512)?, r.byte_array(512)?, &token)?;
    link.encrypt(Stream::new(secret, secret), Stream::new(secret, secret))?;
    verify(link, addr, shared, name, server_id).await
}
/// Asks Mojang whether the client really owns the account.
async fn verify(link: &mut Link, addr: SocketAddr, shared: &NetShared, name: String, server_id: String) -> Result<Profile> {
    let ip = shared.config.prevent_proxy_connections.then(|| addr.ip());
    let (mojang, who) = (shared.mojang.clone(), name.clone());
    match tokio::task::spawn_blocking(move || mojang.has_joined(&who, &server_id, ip)).await? {
        Ok(Some(p)) => Ok(p),
        Ok(None) => {
            tracing::info!("{name} ({addr}) tried to join with an invalid session");
            link.login_disconnect(Text::translate("multiplayer.disconnect.unverified_username", [])).await?;
            bail!("invalid session");
        }
        Err(e) => {
            tracing::error!("could not verify {name}: {e:#}");
            link.login_disconnect(Text::translate("multiplayer.disconnect.authservers_down", [])).await?;
            Err(e)
        }
    }
}

/// Name and properties of a profile, as in `login_finished` and `player_info_update`.
pub fn write_profile(p: Packet, profile: &Profile) -> Packet {
    p.string(&profile.name).list(profile.properties.iter(), |p, (n, v, s)| p.string(n).string(v).option(s.as_ref(), |p, s| p.string(s)))
}

async fn configure(link: &mut Link, conn: ConnId, addr: SocketAddr, profile: &Profile, shared: &NetShared) -> Result<ClientInfo> {
    use configuration_c2s as c2s;
    use configuration_s2c as s2c;
    link.write(Packet::new(s2c::CUSTOM_PAYLOAD).string("minecraft:brand").string("Gourd")).await?;
    if let Some(p) = shared.hooks.register_packet(s2c::CUSTOM_PAYLOAD) {
        link.write(p).await?;
    }
    link.write(Packet::new(s2c::UPDATE_ENABLED_FEATURES).varint(1).string("minecraft:vanilla")).await?;
    link.write(Packet::new(s2c::SELECT_KNOWN_PACKS).varint(1).string("minecraft").string("core").string(gourd_data::VERSION)).await?;
    // plugins may take part, and decide when it goes on
    let mut steps = shared.hooks.watched().then(|| {
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = shared.events.send(NetEvent::Connecting { id: conn, profile: profile.clone(), addr, steps: tx });
        rx
    });
    let watched = steps.is_some();
    let mut info = ClientInfo::default();
    let (mut registries, mut payloads) = (false, 0);
    loop {
        let step = async {
            match &mut steps {
                Some(s) => s.recv().await.unwrap_or(Step::Release),
                None => std::future::pending().await,
            }
        };
        let (id, data) = tokio::select! {
            p = link.read() => p?,
            step = step => {
                match step {
                    Step::Send(p) => link.write(p).await?,
                    Step::Release => {
                        steps = None;
                        if registries {
                            link.write(Packet::new(s2c::FINISH_CONFIGURATION)).await?;
                        }
                    }
                    Step::Kick(t) => {
                        link.write(Packet::new(s2c::DISCONNECT).text(&t)).await?;
                        bail!("refused by a plugin");
                    }
                }
                continue;
            }
        };
        let mut r = Reader::new(&data);
        match id {
            c2s::CLIENT_INFORMATION => info = ClientInfo { brand: info.brand, channels: info.channels, ..ClientInfo::read(&mut r)? },
            c2s::CUSTOM_PAYLOAD => {
                payloads += 1;
                ensure!(payloads <= 1000, "too many payloads");
                let channel = r.string(32767)?;
                if !info.payload(channel, r.data) && watched {
                    let data = data.slice(data.len() - r.data.len()..);
                    let _ = shared.events.send(NetEvent::ConnectingPayload { id: conn, channel: channel.into(), data });
                }
            }
            c2s::SELECT_KNOWN_PACKS if !registries => {
                // the client already has the vanilla data, so only names are sent
                ensure!(r.varint()? == 1, "client lacks the vanilla data pack");
                for p in REGISTRY_PACKETS.iter() {
                    link.write(p.clone()).await?;
                }
                registries = true;
                if steps.is_none() {
                    link.write(Packet::new(s2c::FINISH_CONFIGURATION)).await?;
                }
            }
            c2s::FINISH_CONFIGURATION => {
                ensure!(registries && steps.is_none(), "finished too early");
                return Ok(info);
            }
            _ => {}
        }
    }
}
impl ClientInfo {
    /// Channels one client may listen to.
    const MAX_CHANNELS: usize = 1024;
    /// Takes in what a client says about itself and its mods. False if the payload is about something else.
    pub fn payload(&mut self, channel: &str, data: &[u8]) -> bool {
        let names = || data.split(|b| *b == 0).filter_map(|n| std::str::from_utf8(n).ok()).filter(|n| !n.is_empty() && n.len() <= 256);
        match channel {
            "minecraft:brand" => {
                if let Ok(b) = Reader::new(data).string(256) {
                    self.brand = b.to_owned();
                }
            }
            "minecraft:register" => {
                let mut known: HashSet<String> = self.channels.iter().cloned().collect();
                for n in names() {
                    if known.len() >= Self::MAX_CHANNELS {
                        break;
                    }
                    if known.insert(n.to_owned()) {
                        self.channels.push(n.to_owned());
                    }
                }
            }
            "minecraft:unregister" => {
                let gone: HashSet<&str> = names().collect();
                self.channels.retain(|c| !gone.contains(c.as_str()));
            }
            _ => return false,
        }
        true
    }
}

/// Registry contents and tags, identical for every client.
pub(crate) static REGISTRY_PACKETS: LazyLock<Vec<Packet>> = LazyLock::new(|| {
    let mut out: Vec<Packet> = gourd_data::synced_registries()
        .iter()
        .map(|r| {
            Packet::new(configuration_s2c::REGISTRY_DATA)
                .string(&format!("minecraft:{r}"))
                .list(gourd_data::registry(r).iter(), |p, n| p.string(&format!("minecraft:{n}")).bool(false))
        })
        .collect();
    out.push(Packet::new(configuration_s2c::UPDATE_TAGS).list(gourd_data::TAGS.iter(), |p, (r, tags)| {
        p.string(&format!("minecraft:{r}"))
            .list(tags.iter(), |p, (n, ids)| p.string(&format!("minecraft:{n}")).list(ids.iter(), |p, i| p.varint(*i as i32)))
    }));
    out
});

/// Hands packets of a client to the game thread, unless there are too many.
struct Inbox {
    conn: Conn,
    shared: Arc<NetShared>,
    budget: Budget,
}
impl Inbox {
    fn put(&mut self, data: Bytes) -> Result<()> {
        if !self.budget.allow(data.len(), Instant::now()) {
            self.conn.send(crate::player::disconnect_packet(&Text::translate("disconnect.exceeded_packet_rate", [])));
            self.conn.close();
            bail!("too many packets");
        }
        Ok(self.shared.events.send(NetEvent::Packet { conn: self.conn.id, data })?)
    }
}

/// Runs a connection of someone in the world until it ends.
pub async fn play(link: Link, id: ConnId, addr: SocketAddr, shared: Arc<NetShared>, profile: Profile, info: ClientInfo) -> Result<()> {
    let (conn, rx) = Conn::new(id, addr);
    let queued = conn.queued.clone();
    let budget = Budget { limit: shared.config.max_packets_per_second, used: 0, since: Instant::now() };
    let inbox = Inbox { conn: conn.clone(), shared: shared.clone(), budget };
    shared.events.send(NetEvent::Join { conn, profile, info })?;
    let compressed = shared.config.compression().is_some();
    let r = match link.io {
        Io::Socket(link) => {
            let Socket { rd, wr, buf, compression, encryption } = *link;
            let (decrypt, encrypt) = encryption.unzip();
            let writer = tokio::spawn(write_socket(rx, queued.clone(), wr, compression, encrypt));
            run(read_socket(inbox, rd, buf, compression.is_some(), decrypt), writer, &queued).await
        }
        Io::Pipe(Pipe { rx: packets, out }) => {
            out.stream();
            let writer = tokio::spawn(write_pipe(rx, queued.clone(), out, compressed));
            run(read_pipe(inbox, packets), writer, &queued).await
        }
    };
    let _ = shared.events.send(NetEvent::Leave { conn: id });
    match r {
        // a last message may still be on its way
        (r, Some(mut writer)) => {
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut writer).await;
            writer.abort();
            r
        }
        (r, None) => r,
    }
}
/// Until either side is done. Returns the writer if it still runs.
async fn run(read: impl Future<Output = Result<()>>, mut writer: JoinHandle<()>, queued: &Queued) -> (Result<()>, Option<JoinHandle<()>>) {
    tokio::select! {
        r = read => (r, Some(writer)),
        _ = &mut writer => (Ok(()), None),
        _ = queued.overflow.notified() => (Err(anyhow::anyhow!("client is too slow")), Some(writer)),
    }
}
async fn read_socket(mut inbox: Inbox, mut rd: OwnedReadHalf, mut buf: BytesMut, compressed: bool, mut decrypt: Option<Stream>) -> Result<()> {
    loop {
        while let Some(data) = frame::decode(&mut buf, compressed)? {
            inbox.put(data)?;
        }
        let n = tokio::time::timeout(IDLE_TIMEOUT, rd.read_buf(&mut buf)).await??;
        ensure!(n > 0, "closed");
        if let Some(s) = &mut decrypt {
            let old = buf.len() - n;
            s.decrypt(&mut buf[old..]);
        }
    }
}
async fn read_pipe(mut inbox: Inbox, mut packets: mpsc::UnboundedReceiver<Bytes>) -> Result<()> {
    loop {
        inbox.put(tokio::time::timeout(IDLE_TIMEOUT, packets.recv()).await?.context("closed")?)?;
    }
}
async fn write_socket(
    mut rx: mpsc::UnboundedReceiver<Out>,
    queued: Arc<Queued>,
    mut wr: OwnedWriteHalf,
    compression: Option<usize>,
    mut encrypt: Option<Stream>,
) {
    let mut out = vec![];
    let mut closing = false;
    let mut late = None;
    while let Some(first) = match late.take() {
        Some(l) => Some(l),
        None => rx.recv().await,
    } {
        let mut next = Some(first);
        while let Some(o) = next {
            match o {
                Out::Packet(p) => {
                    frame::encode(&p, compression, &mut out);
                    queued.bytes.fetch_sub(p.len(), Ordering::Relaxed);
                }
                // send the rest before waiting
                Out::Later(l) if !out.is_empty() && l.borrow().is_none() => {
                    late = Some(Out::Later(l));
                    break;
                }
                Out::Later(mut l) => {
                    queued.bytes.fetch_sub(LATER, Ordering::Relaxed);
                    if let Ok(frame) = l.wait_for(Option::is_some).await {
                        out.extend_from_slice(frame.as_ref().expect("just checked"));
                    }
                }
                Out::Close => {
                    closing = true;
                    break;
                }
            }
            next = if out.len() < 1 << 18 { rx.try_recv().ok() } else { None };
        }
        if let Some(s) = &mut encrypt {
            s.encrypt(&mut out);
        }
        if !matches!(tokio::time::timeout(IDLE_TIMEOUT, wr.write_all(&out)).await, Ok(Ok(()))) || closing {
            break;
        }
        out.clear();
    }
    let _ = wr.shutdown().await;
}
async fn write_pipe(mut rx: mpsc::UnboundedReceiver<Out>, queued: Arc<Queued>, mut out: Sink, compressed: bool) {
    loop {
        let (p, len) = match rx.recv().await {
            Some(Out::Packet(p)) => (p.clone(), p.len()),
            Some(Out::Later(mut l)) => {
                queued.bytes.fetch_sub(LATER, Ordering::Relaxed);
                let Ok(frame) = l.wait_for(Option::is_some).await.map(|f| f.clone()) else { continue };
                let mut frame = BytesMut::from(&frame.expect("just checked")[..]);
                let Ok(Some(p)) = frame::decode(&mut frame, compressed) else { continue };
                (p, 0)
            }
            _ => break,
        };
        if tokio::time::timeout(IDLE_TIMEOUT, out.send(p)).await.is_err() {
            break;
        }
        queued.bytes.fetch_sub(len, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_counts_per_address() {
        let (mut t, now) = (Throttle::default(), Instant::now());
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!((0..3).all(|_| t.allow(ip("10.0.0.1"), 3, now)));
        assert!(!t.allow(ip("::ffff:10.0.0.1"), 3, now) && t.allow(ip("10.0.0.2"), 3, now));
        assert!(t.allow(ip("10.0.0.1"), 3, now + Duration::from_secs(10)));
        assert!((0..9).all(|_| t.allow(ip("127.0.0.1"), 3, now) && t.allow(ip("::1"), 3, now)));
        assert!((0..3).all(|i| t.allow(ip(&format!("2001:db8::{i}")), 3, now)) && !t.allow(ip("2001:db8::9"), 3, now));
    }
    #[test]
    fn slow_clients_overflow() {
        let (c, _rx) = Conn::new(1, "127.0.0.1:1".parse().unwrap());
        let big = Bytes::from(vec![0; 1 << 20]);
        (0..200).for_each(|_| c.send_bytes(big.clone()));
        assert!(c.queued.bytes.load(Ordering::Relaxed) <= MAX_QUEUED + big.len());
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(c.queued.overflow.notified());
        // chunks that are still being packed count too
        let (c, _rx) = Conn::new(2, "127.0.0.1:1".parse().unwrap());
        let (_tx, later) = tokio::sync::watch::channel(None);
        (0..MAX_QUEUED / LATER + 1).for_each(|_| c.send_later(later.clone()));
        c.send_bytes(big);
        rt.block_on(c.queued.overflow.notified());
    }
    #[test]
    fn channels_come_and_go() {
        let mut info = ClientInfo::default();
        assert!(info.payload("minecraft:register", b"a:b\0c:d\0a:b"));
        assert!(info.payload("minecraft:unregister", b"a:b\0x:y"));
        assert_eq!(info.channels, ["c:d"]);
    }
}
