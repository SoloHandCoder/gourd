//! Connections: everything before the play state happens here, then packets are handed to the game thread.
use crate::auth::{self, Profile};
use crate::config::Config;
use anyhow::{Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use gourd_data::packet::*;
use gourd_protocol::{Packet, Reader, Text, frame};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use uuid::Uuid;

pub type ConnId = u64;

/// What the game thread hears from connections.
pub enum NetEvent {
    Join { conn: Conn, profile: Profile, info: ClientInfo },
    Packet { conn: ConnId, data: Bytes },
    Leave { conn: ConnId },
}

/// Sends to one client. Cheap to clone; never blocks.
#[derive(Clone)]
pub struct Conn {
    pub id: ConnId,
    pub addr: SocketAddr,
    tx: mpsc::UnboundedSender<Out>,
}
enum Out {
    Packet(Bytes),
    Close,
}
impl Conn {
    pub fn send(&self, p: Packet) {
        self.send_bytes(p.build());
    }
    pub fn send_bytes(&self, b: Bytes) {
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
    pub events: mpsc::UnboundedSender<NetEvent>,
    pub session: Uuid,
    next: AtomicU64,
}
impl NetShared {
    pub fn new(config: Config, events: mpsc::UnboundedSender<NetEvent>) -> Self {
        Self { config, online: AtomicUsize::new(0), events, session: Uuid::new_v4(), next: AtomicU64::new(1) }
    }
}

pub async fn listen(listener: TcpListener, shared: Arc<NetShared>) {
    loop {
        match listener.accept().await {
            Ok((s, addr)) => {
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
            ensure!(self.rd.read_buf(&mut self.buf).await? > 0, "closed");
        }
    }
    pub async fn write(&mut self, p: Packet) -> Result<()> {
        let mut out = vec![];
        frame::encode(&p.buf, self.compression, &mut out);
        self.wr.write_all(&out).await?;
        Ok(())
    }
    async fn login_disconnect(&mut self, t: Text) -> Result<()> {
        self.write(Packet::new(login_s2c::LOGIN_DISCONNECT).string(&t.to_json())).await
    }
}

async fn connection(s: TcpStream, addr: SocketAddr, shared: Arc<NetShared>) -> Result<()> {
    s.set_nodelay(true)?;
    let (rd, wr) = s.into_split();
    let mut link = Link { rd, wr, buf: BytesMut::new(), compression: None };
    let (profile, info) = match tokio::time::timeout(Duration::from_secs(30), handshake(&mut link, addr, &shared)).await? {
        Ok(Some(x)) => x,
        Ok(None) => return Ok(()),
        Err(e) => return Err(e),
    };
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
                let json = serde_json::json!({
                    "version": { "name": gourd_data::VERSION, "protocol": gourd_data::PROTOCOL },
                    "players": { "max": c.max_players, "online": shared.online.load(Ordering::Relaxed) },
                    "description": Text::legacy(&c.motd).0,
                });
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

async fn login(link: &mut Link, _addr: SocketAddr, shared: &NetShared) -> Result<Profile> {
    let (id, data) = link.read().await?;
    ensure!(id == login_c2s::HELLO, "expected login hello");
    let name = Reader::new(&data).string(16)?.to_owned();
    ensure!(auth::valid_name(&name), "bad player name");
    if shared.config.online_mode {
        // TODO(auth): X25519 key exchange, session check and encryption
        link.login_disconnect("Online mode is not implemented yet, set online_mode = false".into()).await?;
        bail!("online mode not implemented");
    }
    let profile = auth::offline_profile(&name);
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
    let Link { mut rd, mut wr, mut buf, compression } = link;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let id = shared.next.fetch_add(1, Ordering::Relaxed);
    let conn = Conn { id, addr, tx };
    let writer = tokio::spawn(async move {
        let mut out = vec![];
        let mut closing = false;
        while let Some(first) = rx.recv().await {
            let mut next = Some(first);
            while let Some(o) = next {
                match o {
                    Out::Packet(p) => frame::encode(&p, compression, &mut out),
                    Out::Close => {
                        closing = true;
                        break;
                    }
                }
                next = if out.len() < 1 << 18 { rx.try_recv().ok() } else { None };
            }
            if wr.write_all(&out).await.is_err() || closing {
                break;
            }
            out.clear();
        }
        let _ = wr.shutdown().await;
    });
    shared.events.send(NetEvent::Join { conn, profile, info })?;
    let abort = writer.abort_handle();
    let read = async {
        loop {
            while let Some(data) = frame::decode(&mut buf, compression.is_some())? {
                shared.events.send(NetEvent::Packet { conn: id, data })?;
            }
            let n = tokio::time::timeout(Duration::from_secs(30), rd.read_buf(&mut buf)).await??;
            ensure!(n > 0, "closed");
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let r = tokio::select! {
        r = read => r,
        _ = writer => Ok(()),
    };
    abort.abort();
    let _ = shared.events.send(NetEvent::Leave { conn: id });
    r
}
