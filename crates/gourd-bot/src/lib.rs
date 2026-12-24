//! A headless protocol client for tests, and a helper that runs a server in the background.
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use gourd_data::packet::*;
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text, frame};
use gourd_server::{Config, Server, crypto};
use gourd_world::BlockPos;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A server on a random local port, stopped on drop.
pub struct TestServer {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
/// Offline, flat, creative, without mobs, and in memory only.
pub fn test_config() -> Config {
    Config {
        address: "127.0.0.1:0".into(),
        online_mode: false,
        world_type: "flat".into(),
        gamemode: "creative".into(),
        view_distance: 3,
        simulation_distance: 3,
        world_dir: String::new(), // empty means nothing is saved
        plugin_dir: String::new(),
        seed: "1".into(),
        default_op_level: 4, // bots may use every command
        spawn_mobs: false,   // tests want to know who is there
        ..Config::default()
    }
}

impl TestServer {
    /// Offline, flat, creative and in-memory by default; adjust with `change`.
    pub fn start(change: impl FnOnce(&mut Config)) -> Self {
        Self::with(change, |_| {})
    }
    /// Also runs `setup` on the server before its first tick.
    pub fn with(change: impl FnOnce(&mut Config), setup: impl FnOnce(&mut Server)) -> Self {
        let mut c = Self::config();
        change(&mut c);
        let mut server = Server::start(c).expect("server start");
        setup(&mut server);
        let (addr, stop) = (server.addr, server.stop.clone());
        // Server owns non-Send handles in some builds, so keep it on one thread from here on
        let thread = std::thread::spawn(move || server.run());
        Self { addr, stop, thread: Some(thread) }
    }
    pub fn config() -> Config {
        test_config()
    }
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().expect("server thread panicked");
        }
    }
}
impl Drop for TestServer {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.stop();
        }
    }
}

fn varint_len(b: &[u8]) -> usize {
    b.iter().position(|b| b & 128 == 0).map_or(b.len(), |i| i + 1)
}

pub struct Bot {
    sock: TcpStream,
    buf: BytesMut,
    compression: Option<usize>,
    /// Set after logging in to a server in online mode.
    encryption: Option<crypto::Session>,
    playing: bool,
    pub entity_id: i32,
    pub pos: [f64; 3],
    /// Yaw and pitch.
    pub look: [f32; 2],
    seq: i32,
    /// Packets read while waiting for something else: (id, fields).
    pub log: Vec<(i32, Bytes)>,
}

impl Bot {
    /// Logs in and waits until the server has placed the player.
    pub fn join(addr: SocketAddr, name: &str) -> Result<Bot> {
        Self::join_as(addr, name, |_| {})
    }
    /// For servers in online mode: `announce` gets the id a real client would send to the session service.
    pub fn join_as(addr: SocketAddr, name: &str, announce: impl Fn(&str)) -> Result<Bot> {
        let mut b = Self::connect(addr, 2)?;
        b.login(name, announce)?;
        Ok(b)
    }
    /// The JSON shown in the server list.
    pub fn status(addr: SocketAddr) -> Result<String> {
        let mut b = Self::connect(addr, 1)?;
        b.send(Packet::new(status_c2s::STATUS_REQUEST));
        let (_, d) = b.read(Duration::from_secs(5))?;
        Ok(Reader::new(&d).string(32767)?.to_owned())
    }
    fn connect(addr: SocketAddr, next: i32) -> Result<Bot> {
        let sock = TcpStream::connect(addr)?;
        sock.set_nodelay(true)?;
        sock.set_read_timeout(Some(Duration::from_millis(20)))?;
        let mut b = Bot {
            sock,
            buf: BytesMut::new(),
            compression: None,
            encryption: None,
            playing: false,
            entity_id: 0,
            pos: [0.0; 3],
            look: [0.0; 2],
            seq: 0,
            log: vec![],
        };
        b.send(Packet::new(handshake_c2s::INTENTION).varint(gourd_data::PROTOCOL).string("localhost").u16(addr.port()).varint(next));
        Ok(b)
    }
    fn login(&mut self, name: &str, announce: impl Fn(&str)) -> Result<()> {
        let b = self;
        b.send(Packet::new(login_c2s::HELLO).string(name).u128(0));
        let (mut threshold, mut session) = (None, None);
        loop {
            let (id, d) = b.read(Duration::from_secs(5))?;
            match id {
                login_s2c::SETUP_COMPRESSION => threshold = Some(Reader::new(&d).varint()? as usize),
                login_s2c::KEY => {
                    let mut r = Reader::new(&d);
                    let (salt, _) = (r.i64()?, r.string(20)?);
                    let (key, signature, s) = crypto::answer(r.byte_array(128)?, salt, name)?;
                    announce(&s.server_id);
                    session = Some(s);
                    b.send(Packet::new(login_c2s::KEY).byte_array(&key).bytes(&signature));
                }
                login_s2c::APPLY_OPTIONS => {
                    b.send(Packet::new(login_c2s::OPTIONS_APPLIED));
                    b.encryption = session.take();
                }
                login_s2c::LOGIN_FINISHED => break,
                login_s2c::LOGIN_DISCONNECT => bail!("refused: {}", Reader::new(&d).string(32767)?),
                _ => bail!("unexpected login packet {id}"),
            }
        }
        b.send(Packet::new(login_c2s::LOGIN_ACKNOWLEDGED));
        b.compression = threshold;
        b.send(
            Packet::new(configuration_c2s::CLIENT_INFORMATION)
                .string("en_us")
                .u8(8)
                .varint(0)
                .bool(true)
                .u8(127)
                .varint(1)
                .bool(false)
                .bool(true)
                .varint(0),
        );
        loop {
            let (id, _) = b.read(Duration::from_secs(5))?;
            match id {
                configuration_s2c::SELECT_KNOWN_PACKS => b.send(
                    Packet::new(configuration_c2s::SELECT_KNOWN_PACKS).varint(1).string("minecraft").string("core").string(gourd_data::VERSION),
                ),
                configuration_s2c::FINISH_CONFIGURATION => break,
                configuration_s2c::DISCONNECT => bail!("disconnected during configuration"),
                _ => {}
            }
        }
        b.send(Packet::new(configuration_c2s::FINISH_CONFIGURATION));
        b.playing = true;
        let d = b.wait(play_s2c::LOGIN)?;
        b.entity_id = Reader::new(&d).i32()?;
        b.wait(play_s2c::PLAYER_POSITION)?;
        b.send(Packet::new(play_c2s::PLAYER_LOADED));
        Ok(())
    }

    pub fn send(&mut self, p: Packet) {
        let mut out = vec![];
        frame::encode(&p.buf, self.compression, &mut out);
        if let Some(e) = &mut self.encryption {
            e.outbound.encrypt(&mut out);
        }
        let _ = self.sock.write_all(&out);
    }
    /// Next packet; answers keep-alives, teleports and chunk batches itself.
    pub fn read(&mut self, timeout: Duration) -> Result<(i32, Bytes)> {
        let end = Instant::now() + timeout;
        loop {
            if let Some(f) = frame::decode(&mut self.buf, self.compression.is_some())? {
                let mut r = Reader::new(&f);
                let id = r.varint()?;
                let data = f.slice(f.len() - r.data.len()..);
                if self.entity_id != 0 || self.playing && [play_s2c::PLAYER_POSITION, play_s2c::DISCONNECT].contains(&id) {
                    self.react(id, &data)?;
                }
                return Ok((id, data));
            }
            ensure!(Instant::now() < end, "timed out");
            let mut tmp = [0; 16384];
            match self.sock.read(&mut tmp) {
                Ok(0) => bail!("server closed the connection"),
                Ok(n) => {
                    if let Some(e) = &mut self.encryption {
                        e.inbound.decrypt(&mut tmp[..n]);
                    }
                    self.buf.extend_from_slice(&tmp[..n]);
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    fn react(&mut self, id: i32, data: &Bytes) -> Result<()> {
        let mut r = Reader::new(data);
        match id {
            play_s2c::KEEP_ALIVE => self.send(Packet::new(play_c2s::KEEP_ALIVE).i64(r.i64()?)),
            play_s2c::CHUNK_BATCH_FINISHED => self.send(Packet::new(play_c2s::CHUNK_BATCH_RECEIVED).f32(25.0)),
            play_s2c::PLAYER_POSITION => {
                let t = r.varint()?;
                self.pos = [r.f64()?, r.f64()?, r.f64()?];
                let [x, y, z] = self.pos;
                self.send(Packet::new(play_c2s::ACCEPT_TELEPORTATION).varint(t).f64(x).f64(y).f64(z).f32(0.0).f32(0.0));
            }
            play_s2c::DISCONNECT => bail!("kicked: {:?}", Nbt::read_network(&mut r)?),
            _ => {}
        }
        Ok(())
    }
    /// Handles whatever has arrived without waiting, and tells `f` the id, fields and size on the wire of every packet.
    /// Only the first bytes of packets over 4 KB are unpacked, which keeps many bots cheap. For load tests.
    pub fn poll(&mut self, mut f: impl FnMut(i32, &[u8], usize)) -> Result<()> {
        self.sock.set_nonblocking(true)?;
        let r = self.poll_inner(&mut f);
        self.sock.set_nonblocking(false)?;
        r
    }
    fn poll_inner(&mut self, f: &mut impl FnMut(i32, &[u8], usize)) -> Result<()> {
        let mut tmp = vec![0; 1 << 16];
        loop {
            match self.sock.read(&mut tmp) {
                Ok(0) => bail!("server closed the connection"),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
            loop {
                let mut r = Reader::new(&self.buf);
                let Ok(n) = r.varint() else { break };
                let size = self.buf.len() - r.data.len() + n as usize;
                if self.buf.len() < size {
                    break;
                }
                let big = self.compression.is_some() && r.varint()? > 4096;
                let body = if big {
                    let packed = self.buf.split_to(size);
                    let at = size - (n as usize - (varint_len(&packed[varint_len(&packed)..])));
                    let mut head = vec![];
                    flate2::bufread::ZlibDecoder::new(&packed[at..]).take(16).read_to_end(&mut head)?;
                    head.into()
                } else {
                    frame::decode(&mut self.buf, self.compression.is_some())?.context("half a packet")?
                };
                let mut r = Reader::new(&body);
                let id = r.varint()?;
                let data = body.slice(body.len() - r.data.len()..);
                if !big {
                    self.react(id, &data)?;
                }
                f(id, &data, size);
            }
        }
        Ok(())
    }
    /// Tells the server how many chunks this client wants to see.
    pub fn set_view(&mut self, chunks: u8) {
        let p = Packet::new(play_c2s::CLIENT_INFORMATION).string("en_us").u8(chunks).varint(0).bool(true).u8(127);
        self.send(p.varint(1).bool(false).bool(true).varint(0));
    }
    /// Reads until a packet with this id arrives (5 s at most); others go to `log`.
    pub fn wait(&mut self, id: i32) -> Result<Bytes> {
        self.wait_for(|i, d| (i == id).then(|| d.clone()))
    }
    /// Reads until `f` returns something (20 s at most, as a busy machine can be slow). Everything else is kept in `log`.
    pub fn wait_for<T>(&mut self, mut f: impl FnMut(i32, &Bytes) -> Option<T>) -> Result<T> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let (id, d) = self.read(left)?;
            if let Some(t) = f(id, &d) {
                return Ok(t);
            }
            self.log.push((id, d));
        }
    }
    /// Reads whatever arrives during `ms` milliseconds into `log`.
    pub fn idle(&mut self, ms: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            match self.read(end - Instant::now()) {
                Ok(p) => self.log.push(p),
                Err(e) if e.to_string() == "timed out" => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// Waits for a system or chat message containing `text`.
    pub fn wait_message(&mut self, text: &str) -> Result<()> {
        let mut seen = vec![];
        let found = self.wait_for(|id, d| {
            let nbt = (id == play_s2c::SYSTEM_CHAT).then(|| Nbt::read_network(&mut Reader::new(d)))?;
            let message = format!("{nbt:?}");
            // as data, and the way it reads in English
            let found = message.contains(text) || nbt.is_ok_and(|n| n.is_some_and(|n| Text::from_nbt(&n).to_plain().contains(text)));
            seen.push(message);
            found.then_some(())
        });
        found.with_context(|| format!("no message with '{text}', only {seen:#?}"))
    }
    /// Waits for a single block update at `pos` and returns the new state.
    pub fn wait_block(&mut self, pos: BlockPos) -> Result<u16> {
        self.wait_for(|id, d| {
            let mut r = Reader::new(d);
            (id == play_s2c::BLOCK_UPDATE && r.pos().ok()? == pos).then(|| r.varint().unwrap() as u16)
        })
    }

    pub fn chat(&mut self, m: &str) {
        self.send(Packet::new(play_c2s::CHAT).string(m).i64(0).i64(0).bool(false).varint(0).bytes(&[0; 3]).u8(0));
    }
    pub fn command(&mut self, c: &str) {
        self.send(Packet::new(play_c2s::CHAT_COMMAND).string(c));
    }
    pub fn move_to(&mut self, pos: [f64; 3], on_ground: bool) {
        self.pos = pos;
        self.send(Packet::new(play_c2s::MOVE_PLAYER_POS).f64(pos[0]).f64(pos[1]).f64(pos[2]).u8(on_ground as u8));
    }
    pub fn look(&mut self, yaw: f32, pitch: f32) {
        self.look = [yaw, pitch];
        self.send(Packet::new(play_c2s::MOVE_PLAYER_ROT).f32(yaw).f32(pitch).u8(1));
    }
    /// 0 start digging, 2 abort, 3 finish; see `Server::player_action`.
    pub fn dig(&mut self, action: i32, pos: BlockPos, face: u8) {
        self.seq += 1;
        self.send(Packet::new(play_c2s::PLAYER_ACTION).varint(action).pos(pos).u8(face).varint(self.seq));
    }
    /// Right-clicks the middle of a block face with the main hand.
    pub fn click_block(&mut self, pos: BlockPos, face: i32) {
        self.click_at(pos, face, [0.5; 3]);
    }
    /// Right-clicks a certain point of a block, relative to its lowest corner.
    pub fn click_at(&mut self, pos: BlockPos, face: i32, at: [f32; 3]) {
        self.seq += 1;
        let p = Packet::new(play_c2s::USE_ITEM_ON).varint(0).pos(pos).varint(face).f32(at[0]).f32(at[1]).f32(at[2]).bool(false).bool(false);
        self.send(p.varint(self.seq));
    }
    pub fn use_item(&mut self) {
        self.seq += 1;
        self.send(Packet::new(play_c2s::USE_ITEM).varint(0).varint(self.seq).f32(self.look[0]).f32(self.look[1]));
    }
    /// Puts an item in a slot (creative mode only). Hotbar slots are 36-44.
    pub fn creative_set(&mut self, slot: i16, item: ItemStack) {
        let p = Packet::new(play_c2s::SET_CREATIVE_MODE_SLOT).i16(slot);
        self.send(if item.is_empty() { p.varint(0) } else { p.varint(item.count).varint(item.id as i32).varint(0).varint(0) });
    }
}
