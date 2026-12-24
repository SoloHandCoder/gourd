//! Connections: everything before the play state happens here, then packets are handed to the game thread.
use crate::access::User;
use crate::auth::{self, Profile};
use crate::commands::Source;
use crate::config::Config;
use crate::crypto::{KeyExchange, Stream};
use anyhow::{Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use gourd_data::packet::*;
use gourd_protocol::{Packet, Reader, Text, frame};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, mpsc};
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
enum Out {
    Packet(Bytes),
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
}
impl ClientInfo {
    pub fn read(r: &mut Reader) -> Result<Self> {
        let locale = r.string(16)?.to_owned();
        let view_distance = r.i8()? as i32;
        r.varint()?; // chat visibility
        r.bool()?; // chat colours
        Ok(Self { locale, view_distance, skin_parts: r.u8()?, main_hand: r.varint()? })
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
    logins: Semaphore,
    pub(crate) throttle: Mutex<Throttle>,
    next: AtomicU64,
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
            logins: Semaphore::new(MAX_LOGINS),
            throttle: Mutex::default(),
            next: AtomicU64::new(1),
            config,
        }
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
    rd: OwnedReadHalf,
    wr: OwnedWriteHalf,
    buf: BytesMut,
    compression: Option<usize>,
    /// Inbound and outbound.
    encryption: Option<(Stream, Stream)>,
}
impl Link {
    pub async fn read(&mut self) -> Result<(i32, Bytes)> {
        loop {
            if let Some(f) = frame::decode(&mut self.buf, self.compression.is_some())? {
                let mut r = Reader::new(&f);
                let id = r.varint()?;
                let n = f.len() - r.data.len();
                return Ok((id, f.slice(n..)));
            }
            let n = self.rd.read_buf(&mut self.buf).await?;
            ensure!(n > 0, "closed");
            if let Some((s, _)) = &mut self.encryption {
                let old = self.buf.len() - n;
                s.decrypt(&mut self.buf[old..]);
            }
        }
    }
    pub async fn write(&mut self, p: Packet) -> Result<()> {
        let mut out = vec![];
        frame::encode(&p.buf, self.compression, &mut out);
        if let Some((_, s)) = &mut self.encryption {
            s.encrypt(&mut out);
        }
        self.wr.write_all(&out).await?;
        Ok(())
    }
    async fn login_disconnect(&mut self, t: Text) -> Result<()> {
        self.write(Packet::new(login_s2c::LOGIN_DISCONNECT).string(&t.to_json())).await
    }
}

async fn connection(s: TcpStream, addr: SocketAddr, shared: Arc<NetShared>) -> Result<()> {
    s.set_nodelay(true)?;
    let Ok(permit) = shared.logins.try_acquire() else { bail!("too many logins at once") };
    let (rd, wr) = s.into_split();
    let mut link = Link { rd, wr, buf: BytesMut::new(), compression: None, encryption: None };
    let (profile, info) = match tokio::time::timeout(LOGIN_TIMEOUT, handshake(&mut link, addr, &shared)).await? {
        Ok(Some(x)) => x,
        Ok(None) => return Ok(()),
        Err(e) => return Err(e),
    };
    drop(permit);
    play(link, addr, shared, profile, info).await
}

/// Runs handshake, status, login and configuration. `None` when the client only wanted the status.
async fn handshake(link: &mut Link, addr: SocketAddr, shared: &NetShared) -> Result<Option<(Profile, ClientInfo)>> {
    let (id, data) = link.read().await?;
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
    if protocol != gourd_data::PROTOCOL {
        let key = if protocol < gourd_data::PROTOCOL { "outdated_client" } else { "outdated_server" };
        link.login_disconnect(Text::translate(&format!("multiplayer.disconnect.{key}"), [gourd_data::VERSION.into()])).await?;
        return Ok(None);
    }
    let profile = login(link, addr, shared).await?;
    let info = configure(link).await?;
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
                    "version": { "name": gourd_data::VERSION, "protocol": gourd_data::PROTOCOL },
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
    let profile = if shared.config.online_mode { authenticate(link, addr, shared, name).await? } else { auth::offline_profile(&name) };
    let threshold = usize::try_from(shared.config.compression_threshold).ok();
    if let Some(t) = threshold {
        link.write(Packet::new(login_s2c::SETUP_COMPRESSION).varint(t as i32)).await?;
    }
    // compression starts with the packet after the acknowledgement, in both directions
    let options = if threshold.is_some() { 2 } else { 0 };
    link.write(write_profile(Packet::new(login_s2c::LOGIN_FINISHED).uuid(profile.uuid), &profile).uuid(shared.session).u8(options)).await?;
    let (id, _) = link.read().await?;
    ensure!(id == login_c2s::LOGIN_ACKNOWLEDGED, "expected login acknowledgement");
    link.compression = threshold;
    Ok(profile)
}

/// Agrees on keys with the client, has Mojang confirm the account and turns on encryption.
async fn authenticate(link: &mut Link, addr: SocketAddr, shared: &NetShared, name: String) -> Result<Profile> {
    let exchange = KeyExchange::new();
    let hello = Packet::new(login_s2c::KEY).i64(exchange.salt).string(crate::crypto::SERVER_NAME).byte_array(&exchange.public_key());
    link.write(hello.bool(true)).await?;
    let (id, data) = link.read().await?;
    ensure!(id == login_c2s::KEY, "expected key packet");
    let mut r = Reader::new(&data);
    let session = exchange.finish(r.byte_array(128)?, &name, r.take(32)?)?;

    let ip = shared.config.prevent_proxy_connections.then(|| addr.ip());
    let (mojang, who, server_id) = (shared.mojang.clone(), name.clone(), session.server_id);
    let profile = match tokio::task::spawn_blocking(move || mojang.has_joined(&who, &server_id, ip)).await? {
        Ok(Some(p)) => p,
        Ok(None) => {
            tracing::info!("{name} ({addr}) tried to join with an invalid session");
            link.login_disconnect(Text::translate("multiplayer.disconnect.unverified_username", [])).await?;
            bail!("invalid session");
        }
        Err(e) => {
            tracing::error!("could not verify {name}: {e:#}");
            link.login_disconnect(Text::translate("multiplayer.disconnect.authservers_down", [])).await?;
            return Err(e);
        }
    };
    link.write(Packet::new(login_s2c::APPLY_OPTIONS).u8(1)).await?;
    let (id, _) = link.read().await?;
    ensure!(id == login_c2s::OPTIONS_APPLIED && link.buf.is_empty(), "expected options acknowledgement");
    link.encryption = Some((session.inbound, session.outbound));
    Ok(profile)
}

/// Name and properties of a profile, as in `login_finished` and `player_info_update`.
pub fn write_profile(p: Packet, profile: &Profile) -> Packet {
    p.string(&profile.name).list(profile.properties.iter(), |p, (n, v, s)| p.string(n).string(v).option(s.as_ref(), |p, s| p.string(s)))
}

async fn configure(link: &mut Link) -> Result<ClientInfo> {
    use configuration_c2s as c2s;
    use configuration_s2c as s2c;
    link.write(Packet::new(s2c::CUSTOM_PAYLOAD).string("minecraft:brand").string("Gourd")).await?;
    link.write(Packet::new(s2c::UPDATE_ENABLED_FEATURES).varint(1).string("minecraft:vanilla")).await?;
    link.write(Packet::new(s2c::SELECT_KNOWN_PACKS).varint(1).string("minecraft").string("core").string(gourd_data::VERSION)).await?;
    let mut info = ClientInfo::default();
    loop {
        let (id, data) = link.read().await?;
        let mut r = Reader::new(&data);
        match id {
            c2s::CLIENT_INFORMATION => info = ClientInfo::read(&mut r)?,
            c2s::SELECT_KNOWN_PACKS => {
                // the client already has the vanilla data, so only names are sent
                ensure!(r.varint()? == 1, "client lacks the vanilla data pack");
                for p in REGISTRY_PACKETS.iter() {
                    link.write(p.clone()).await?;
                }
                link.write(Packet::new(s2c::FINISH_CONFIGURATION)).await?;
            }
            c2s::FINISH_CONFIGURATION => return Ok(info),
            _ => {}
        }
    }
}

/// Registry contents and tags, identical for every client.
static REGISTRY_PACKETS: LazyLock<Vec<Packet>> = LazyLock::new(|| {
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

async fn play(link: Link, addr: SocketAddr, shared: Arc<NetShared>, profile: Profile, info: ClientInfo) -> Result<()> {
    let Link { mut rd, mut wr, mut buf, compression, encryption } = link;
    let (mut decrypt, mut encrypt) = encryption.unzip();
    let id = shared.next.fetch_add(1, Ordering::Relaxed);
    let (conn, mut rx) = Conn::new(id, addr);
    let queued = conn.queued.clone();
    let mut writer = tokio::spawn(async move {
        let mut out = vec![];
        let mut closing = false;
        while let Some(first) = rx.recv().await {
            let mut next = Some(first);
            while let Some(o) = next {
                match o {
                    Out::Packet(p) => {
                        frame::encode(&p, compression, &mut out);
                        queued.bytes.fetch_sub(p.len(), Ordering::Relaxed);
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
    });
    let own = conn.clone();
    shared.events.send(NetEvent::Join { conn, profile, info })?;
    let mut budget = Budget { limit: shared.config.max_packets_per_second, used: 0, since: Instant::now() };
    let read = async {
        loop {
            while let Some(data) = frame::decode(&mut buf, compression.is_some())? {
                if !budget.allow(data.len(), Instant::now()) {
                    own.send(crate::player::disconnect_packet(&Text::translate("disconnect.exceeded_packet_rate", [])));
                    own.close();
                    bail!("too many packets");
                }
                shared.events.send(NetEvent::Packet { conn: id, data })?;
            }
            let n = tokio::time::timeout(IDLE_TIMEOUT, rd.read_buf(&mut buf)).await??;
            ensure!(n > 0, "closed");
            if let Some(s) = &mut decrypt {
                let old = buf.len() - n;
                s.decrypt(&mut buf[old..]);
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let mut written = false;
    let r = tokio::select! {
        r = read => r,
        _ = &mut writer => {
            written = true;
            Ok(())
        }
        _ = own.queued.overflow.notified() => Err(anyhow::anyhow!("client is too slow")),
    };
    let _ = shared.events.send(NetEvent::Leave { conn: id });
    if !written {
        // a last message may still be on its way
        let _ = tokio::time::timeout(Duration::from_secs(1), &mut writer).await;
        writer.abort();
    }
    r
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
    }
}
