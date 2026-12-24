//! Sockets, web requests and players who come through the plugin.
use crate::rt::{Slot, io, io_as, report, rt};
use crate::{Error, Outcome, Result};
use gourd_plugin_types::{HttpRequest, Io, VirtualPlayer, Wake};
use std::collections::HashMap;
use std::net::SocketAddr;

type OnBytes = Slot<dyn FnMut(&[u8]) -> Result>;
type OnAnswer = Box<dyn FnOnce(Result<Response>) -> Result>;
#[derive(Clone, Default)]
struct Tcp {
    open: Slot<dyn FnMut() -> Result>,
    data: OnBytes,
    close: Slot<dyn FnMut(&str) -> Result>,
}
#[derive(Clone, Default)]
struct Virtual {
    packet: Slot<dyn FnMut(crate::Packet) -> Result>,
    close: Slot<dyn FnMut() -> Result>,
}
#[derive(Default)]
pub(crate) struct Handlers {
    udp: HashMap<u32, Slot<dyn FnMut(SocketAddr, &[u8]) -> Result>>,
    /// How many packets of each UDP socket this call has handled, with the current one.
    pub done: HashMap<u32, u32>,
    listeners: HashMap<u32, Slot<dyn FnMut(TcpConnection) -> Result>>,
    tcp: HashMap<u32, Tcp>,
    http: HashMap<u32, OnAnswer>,
    players: HashMap<u64, Virtual>,
}

pub(crate) fn wake(w: Wake) {
    match w {
        Wake::Udp { socket, from, data } => {
            rt(|r| *r.net.done.entry(socket).or_default() += 1);
            if let Some(h) = rt(|r| r.net.udp.get(&socket).cloned()) {
                h.run(|f| report("on_packet", f(from, data)));
            }
        }
        Wake::TcpOpen { listener: 0, socket, .. } => {
            if let Some(h) = rt(|r| r.net.tcp.get(&socket).cloned()) {
                h.open.run(|f| report("on_open", f()));
            }
        }
        Wake::TcpOpen { listener, socket, .. } => {
            let c = TcpConnection(socket);
            match rt(|r| r.net.listeners.get(&listener).cloned()) {
                Some(h) => {
                    rt(|r| r.net.tcp.insert(socket, Tcp::default()));
                    h.run(|f| report("on_connect", f(c)));
                }
                None => c.close(),
            }
        }
        Wake::Tcp { socket, data } => {
            if let Some(h) = rt(|r| r.net.tcp.get(&socket).cloned()) {
                h.data.run(|f| report("on_data", f(data)));
            }
        }
        Wake::TcpClosed { socket, reason } => {
            if let Some(h) = rt(|r| r.net.tcp.remove(&socket)) {
                h.close.run(|f| report("on_close", f(reason)));
            }
        }
        Wake::Http { id, status, body } => {
            if let Some(f) = rt(|r| r.net.http.remove(&id)) {
                let answer = match status {
                    0 => Err(Error::from(String::from_utf8_lossy(body))),
                    _ => Ok(Response { status, body: body.into() }),
                };
                report("fetch", f(answer));
            }
        }
        Wake::PlayerPacket { conn, data } => {
            if let Some(h) = rt(|r| r.net.players.get(&conn).cloned())
                && let Ok(p) = crate::Packet::read(data)
            {
                h.packet.run(|f| report("on_packet", f(p)));
            }
        }
        Wake::PlayerClosed(conn) => {
            if let Some(h) = rt(|r| r.net.players.remove(&conn)) {
                h.close.run(|f| report("on_close", f()));
            }
        }
        _ => {}
    }
}
fn address(id: u32) -> Result<SocketAddr> {
    Ok(io_as(&Io::LocalAddr(id))?)
}

/// An open UDP port, see [`Worker::listen_udp`](crate::Worker::listen_udp).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UdpSocket(u32);
impl UdpSocket {
    pub(crate) fn open(port: u16) -> Result<Self> {
        Self::opened(&Io::UdpListen(port))
    }
    pub(crate) fn open_at(address: SocketAddr) -> Result<Self> {
        Self::opened(&Io::UdpListenAt(address))
    }
    fn opened(how: &Io) -> Result<Self> {
        let id = io_as(how)?;
        rt(|r| r.net.udp.insert(id, Slot::default()));
        Ok(Self(id))
    }
    /// Runs for every packet, as soon as it arrives: `|from, data|`.
    pub fn on_packet<R: Outcome>(&self, mut f: impl FnMut(SocketAddr, &[u8]) -> R + 'static) {
        rt(|r| r.net.udp.entry(self.0).or_default().clone()).set(Box::new(move |a, d| f(a, d).into_result()));
    }
    pub fn send(&self, to: SocketAddr, data: &[u8]) -> Result {
        Ok(io(&Io::UdpSend { socket: self.0, to, data }).map(drop)?)
    }
    /// Its own address; useful if it was opened with port 0, which means any that is free.
    pub fn address(&self) -> Result<SocketAddr> {
        address(self.0)
    }
    /// How many packets have come that weren't handled yet, with the one that is being handled now. If this grows, the worker
    /// is too slow, and it may be better to leave out what is too late anyway.
    pub fn waiting(&self) -> u32 {
        // the server counts those of this call until its end
        let done = rt(|r| r.net.done.get(&self.0).map_or(0, |n| n - 1));
        io_as::<u32>(&Io::UdpWaiting(self.0)).unwrap_or(0).saturating_sub(done)
    }
    pub fn close(&self) {
        let _ = io(&Io::CloseSocket(self.0));
        rt(|r| r.net.udp.remove(&self.0));
    }
}

/// An open TCP port, see [`Worker::listen_tcp`](crate::Worker::listen_tcp).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TcpListener(u32);
impl TcpListener {
    pub(crate) fn open(port: u16) -> Result<Self> {
        let id = io_as(&Io::TcpListen(port))?;
        rt(|r| r.net.listeners.insert(id, Slot::default()));
        Ok(Self(id))
    }
    /// Runs for everyone who connects. Set the handlers of the connection there.
    pub fn on_connect<R: Outcome>(&self, mut f: impl FnMut(TcpConnection) -> R + 'static) {
        rt(|r| r.net.listeners.entry(self.0).or_default().clone()).set(Box::new(move |c| f(c).into_result()));
    }
    pub fn address(&self) -> Result<SocketAddr> {
        address(self.0)
    }
    pub fn close(&self) {
        let _ = io(&Io::CloseSocket(self.0));
        rt(|r| r.net.listeners.remove(&self.0));
    }
}
/// A TCP connection. Bytes arrive in pieces of any size: collect them until a message is complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TcpConnection(u32);
impl TcpConnection {
    pub(crate) fn open(to: &str) -> Result<Self> {
        let id = io_as(&Io::TcpConnect(to))?;
        rt(|r| r.net.tcp.insert(id, Tcp::default()));
        Ok(Self(id))
    }
    fn handlers(&self) -> Tcp {
        rt(|r| r.net.tcp.get(&self.0).cloned().unwrap_or_default())
    }
    /// Runs when a connection made with [`connect_tcp`](crate::Worker::connect_tcp) stands.
    pub fn on_open<R: Outcome>(&self, mut f: impl FnMut() -> R + 'static) {
        self.handlers().open.set(Box::new(move || f().into_result()));
    }
    pub fn on_data<R: Outcome>(&self, mut f: impl FnMut(&[u8]) -> R + 'static) {
        self.handlers().data.set(Box::new(move |d| f(d).into_result()));
    }
    /// Runs when the other side hung up or the connection broke. The text says why, and is empty for a normal end.
    pub fn on_close<R: Outcome>(&self, mut f: impl FnMut(&str) -> R + 'static) {
        self.handlers().close.set(Box::new(move |why| f(why).into_result()));
    }
    /// Fails if the connection is gone, or if 32 MB are waiting because the other side is slow.
    pub fn send(&self, data: &[u8]) -> Result {
        Ok(io(&Io::TcpSend { socket: self.0, data }).map(drop)?)
    }
    /// The address of the other side, for connections that came in.
    pub fn address(&self) -> Result<SocketAddr> {
        address(self.0)
    }
    /// The address of this computer that the other side connected to. Differs from the listener's if that takes all addresses.
    pub fn local_address(&self) -> Result<SocketAddr> {
        Ok(io_as(&Io::TcpHere(self.0))?)
    }
    /// Hangs up after everything was sent.
    pub fn close(&self) {
        let _ = io(&Io::CloseSocket(self.0));
        rt(|r| r.net.tcp.remove(&self.0));
    }
}

/// Someone who plays through the plugin, see [`Worker::join_player`](crate::Worker::join_player).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerConnection(u64);
impl PlayerConnection {
    pub(crate) fn open(p: VirtualPlayer) -> Result<Self> {
        let id = io_as(&Io::JoinPlayer(p))?;
        rt(|r| r.net.players.insert(id, Virtual::default()));
        Ok(Self(id))
    }
    fn handlers(&self) -> Virtual {
        rt(|r| r.net.players.get(&self.0).cloned().unwrap_or_default())
    }
    /// Runs for every packet the server sends to this player.
    pub fn on_packet<R: Outcome>(&self, mut f: impl FnMut(crate::Packet) -> R + 'static) {
        self.handlers().packet.set(Box::new(move |p| f(p).into_result()));
    }
    /// Runs when the server ended the connection. A disconnect packet came before.
    pub fn on_close<R: Outcome>(&self, mut f: impl FnMut() -> R + 'static) {
        self.handlers().close.set(Box::new(move || f().into_result()));
    }
    /// Sends a packet as the client of this player would.
    pub fn send(&self, id: i32, content: &[u8]) -> Result {
        let data = crate::PacketWriter::new().varint(id).bytes(content).finish();
        Ok(io(&Io::PlayerPacket { conn: self.0, data: &data }).map(drop)?)
    }
    /// They left.
    pub fn leave(&self) {
        let _ = io(&Io::PlayerLeave(self.0));
        rt(|r| r.net.players.remove(&self.0));
    }
}

/// The answer of a web server.
#[derive(Clone, Debug)]
pub struct Response {
    /// 200 means fine, 404 not found and so on.
    pub status: u16,
    pub body: Vec<u8>,
}
impl Response {
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    /// Reads JSON into a type marked with [`#[data]`](macro@crate::data).
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        crate::rt::from_json(&self.text())
    }
}
/// A request to a web server, from [`fetch`].
#[derive(Clone, Debug)]
pub struct Fetch {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}
/// Asks a web server. Works everywhere in a plugin; the answer comes later, and the game doesn't wait for it. The owner must
/// allow the address, see [`Setup::needs`](crate::Setup::needs).
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) -> Result {
/// fetch("https://api.example.com/joke").send(move |answer| {
///     player.message(answer?.text());
///     Ok(())
/// })?;
/// fetch("https://api.example.com/scores").json(&("Alex", 12)).send(|_| ())?;
/// # Ok(()) }
/// ```
pub fn fetch(url: &str) -> Fetch {
    Fetch { url: url.into(), method: "GET".into(), headers: vec![], body: vec![] }
}
impl Fetch {
    /// `"POST"`, `"PUT"`, ... Without it, it's `GET`, or `POST` if there is a body.
    pub fn method(mut self, method: &str) -> Self {
        self.method = method.into();
        self
    }
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        if self.method == "GET" {
            self.method = "POST".into();
        }
        self
    }
    /// Sends a value as JSON.
    pub fn json(self, value: &impl serde::Serialize) -> Self {
        self.header("Content-Type", "application/json").body(crate::rt::to_json(value))
    }
    /// Sends it. The handler gets the [`Response`], or an error if there was no answer within 30 seconds. An answer can have up
    /// to 16 MB.
    pub fn send<R: Outcome>(self, f: impl FnOnce(Result<Response>) -> R + 'static) -> Result {
        let headers = self.headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let id = io_as(&Io::Http(HttpRequest { method: &self.method, url: &self.url, headers, body: &self.body }))?;
        rt(|r| r.net.http.insert(id, Box::new(move |a| f(a).into_result())));
        Ok(())
    }
}
