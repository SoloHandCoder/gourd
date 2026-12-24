//! Sockets of plugin workers. Tokio tasks read them and wake the worker; writing happens at once on the worker's thread.
//! Whatever comes in is limited, so that a flood costs packets, not memory.
use super::permits::{Permits, split_host};
use super::workers::{Event, Mailbox, Shared};
use gourd_plugin_types::{HttpRequest, Permit};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinHandle;

/// What may wait for a worker, per UDP socket.
const UDP_BYTES: usize = 8 << 20;
const UDP_PACKETS: usize = 8192;
/// Packets per second one address on the internet may send.
const UDP_PER_ADDRESS: u32 = 10_000;
/// Bytes per TCP connection, in each direction.
const TCP_IN: usize = 1 << 20;
const TCP_OUT: usize = 32 << 20;
const MAX_SOCKETS: usize = 2048;
const HTTP_AT_ONCE: usize = 8;
const HTTP_WAITING: usize = 256;
const HTTP_BODY: u64 = 16 << 20;
const HTTP_TIME: Duration = Duration::from_secs(30);

pub struct Socket {
    pub owner: u32,
    local: SocketAddr,
    kind: Kind,
    task: JoinHandle<()>,
}
enum Kind {
    Udp { socket: std::net::UdpSocket, peers: Arc<Mutex<Peers>>, waiting: Counts },
    Listener,
    Tcp { out: mpsc::UnboundedSender<Vec<u8>>, waiting: Arc<AtomicUsize>, here: Arc<OnceLock<SocketAddr>> },
}

/// Addresses that sent something lately. A UDP socket may only answer: permission to listen isn't permission to send
/// packets to anyone, least of all in the owner's own network.
#[derive(Default)]
struct Peers {
    new: HashSet<SocketAddr>,
    old: HashSet<SocketAddr>,
    since: Option<Instant>,
}
impl Peers {
    const MAX: usize = 65_536;
    const TIME: Duration = Duration::from_secs(120);

    fn seen(&mut self, a: SocketAddr, now: Instant) {
        if self.new.len() >= Self::MAX || now - *self.since.get_or_insert(now) > Self::TIME {
            self.old = std::mem::take(&mut self.new);
            self.since = Some(now);
        }
        self.new.insert(a);
    }
    fn knows(&self, a: &SocketAddr) -> bool {
        self.new.contains(a) || self.old.contains(a)
    }
}

/// Counts something as waiting until it is dropped.
pub struct Waiting(Counts, usize);
/// Packets and bytes.
type Counts = Arc<(AtomicUsize, AtomicUsize)>;
impl Waiting {
    fn new(all: &Counts, bytes: usize) -> Option<Self> {
        if all.0.load(Ordering::Relaxed) >= UDP_PACKETS || all.1.load(Ordering::Relaxed) + bytes > UDP_BYTES {
            return None;
        }
        all.0.fetch_add(1, Ordering::Relaxed);
        all.1.fetch_add(bytes, Ordering::Relaxed);
        Some(Self(all.clone(), bytes))
    }
}
impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::Relaxed);
        self.0.1.fetch_sub(self.1, Ordering::Relaxed);
    }
}

fn canonical(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(a.ip().to_canonical(), a.port())
}
fn port_problem(kind: &str, port: u16, e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("{kind} port {port} is used by another program or plugin already"),
        std::io::ErrorKind::AddrNotAvailable => format!("can't listen on {kind} port {port}: this computer doesn't have that address"),
        _ => format!("can't listen on {kind} port {port}: {e}"),
    }
}

impl Shared {
    /// Where the game listens too: for everyone, or on the one address the owner chose.
    pub fn game_address(&self, port: u16) -> SocketAddr {
        let game = &self.env.net.config.address;
        let ip = game.parse::<SocketAddr>().map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |a| a.ip());
        SocketAddr::new(ip, port)
    }
    fn add_socket(&self, id: u32, socket: Socket) -> Result<u32, String> {
        let mut all = self.sockets.write().unwrap();
        if self.is_closed() || all.len() >= MAX_SOCKETS {
            socket.task.abort();
            return Err(if self.is_closed() { "the plugin is being stopped".into() } else { "too many open sockets".into() });
        }
        all.insert(id, socket);
        Ok(id)
    }

    pub fn udp_listen(self: &Arc<Self>, owner: u32, mailbox: &Mailbox, address: SocketAddr) -> Result<u32, String> {
        let port = address.port();
        self.need(Permit::ListenUdp(port))?;
        let open = || {
            let s = socket2::Socket::new(socket2::Domain::for_address(address), socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
            if address.ip() == IpAddr::V6(Ipv6Addr::UNSPECIFIED) {
                let _ = s.set_only_v6(false);
            }
            let _ = s.set_recv_buffer_size(4 << 20);
            let _ = s.set_send_buffer_size(4 << 20);
            s.set_nonblocking(true)?;
            s.bind(&address.into())?;
            let s = std::net::UdpSocket::from(s);
            Ok((s.try_clone()?, s))
        };
        let (reader, socket) = open().map_err(|e| port_problem("UDP", port, e))?;
        let _guard = self.env.runtime.enter();
        let reader = UdpSocket::from_std(reader).map_err(|e| e.to_string())?;
        let id = self.new_id();
        let (peers, waiting) = (Arc::new(Mutex::new(Peers::default())), Counts::default());
        let task = self.env.runtime.spawn(read_udp(id, reader, (peers.clone(), waiting.clone()), mailbox.clone(), self.name.clone()));
        let local = socket.local_addr().map_err(|e| e.to_string())?;
        self.add_socket(id, Socket { owner, local, kind: Kind::Udp { socket, peers, waiting }, task })
    }
    /// Packets the system has no room for are lost, as they may be on their way too.
    pub fn udp_send(&self, id: u32, to: SocketAddr, data: &[u8]) -> Result<(), String> {
        let all = self.sockets.read().unwrap();
        let Some(Socket { kind: Kind::Udp { socket, peers, .. }, local, .. }) = all.get(&id) else { return Err("this UDP socket is closed".into()) };
        let to = canonical(to);
        if !peers.lock().unwrap().knows(&to) {
            return Err(format!("{to} didn't send anything here. A UDP socket can only answer"));
        }
        let to = match to {
            SocketAddr::V4(a) if local.is_ipv6() => SocketAddr::new(a.ip().to_ipv6_mapped().into(), a.port()),
            to => to,
        };
        match socket.send_to(data, to) {
            Err(e) if data.len() > 65_507 => Err(e.to_string()),
            _ => Ok(()),
        }
    }
    pub fn udp_waiting(&self, id: u32) -> u32 {
        match self.sockets.read().unwrap().get(&id) {
            Some(Socket { kind: Kind::Udp { waiting, .. }, .. }) => waiting.0.load(Ordering::Relaxed) as u32,
            _ => 0,
        }
    }

    pub fn tcp_listen(self: &Arc<Self>, owner: u32, mailbox: &Mailbox, port: u16) -> Result<u32, String> {
        self.need(Permit::ListenTcp(port))?;
        let address = self.game_address(port);
        let _guard = self.env.runtime.enter();
        let open = || {
            let l = std::net::TcpListener::bind(address)?;
            l.set_nonblocking(true)?;
            TcpListener::from_std(l)
        };
        let listener = open().map_err(|e| port_problem("TCP", port, e))?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;
        let id = self.new_id();
        let (weak, mailbox) = (Arc::downgrade(self), mailbox.clone());
        let task = self.env.runtime.spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((s, from)) => {
                        let Some(shared) = weak.upgrade() else { return };
                        let from = canonical(from);
                        // too many: hang up
                        let _ = shared.run_tcp(owner, &mailbox, from, |socket| Event::TcpOpen { listener: id, socket, from }, async move { Ok(s) });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        self.add_socket(id, Socket { owner, local, kind: Kind::Listener, task })
    }
    pub fn tcp_connect(self: &Arc<Self>, owner: u32, mailbox: &Mailbox, to: &str) -> Result<u32, String> {
        self.need(Permit::Connect(to.into()))?;
        let (host, port) = split_host(to).map_err(|e| e.to_string())?;
        let port = port.ok_or("an address needs a port, such as example.com:80")?;
        let shared = self.clone();
        let connect = async move {
            let found = tokio::net::lookup_host((host.as_str(), port)).await.map_err(|e| format!("can't find {host}: {e}"))?;
            let addresses = allowed(&shared.permits, &host, found)?;
            drop(shared);
            let connect = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addresses[..]));
            connect.await.map_err(|_| "no answer".to_string())?.map_err(|e| e.to_string())
        };
        let nowhere = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0);
        self.run_tcp(owner, mailbox, nowhere, |socket| Event::TcpOpen { listener: 0, socket, from: nowhere }, connect)
    }
    fn run_tcp(
        self: &Arc<Self>,
        owner: u32,
        mailbox: &Mailbox,
        local: SocketAddr,
        opened: impl FnOnce(u32) -> Event,
        connect: impl Future<Output = Result<TcpStream, String>> + Send + 'static,
    ) -> Result<u32, String> {
        let id = self.new_id();
        let (out, rx) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let here = Arc::new(OnceLock::new());
        let (mailbox, opened, left, here2) = (mailbox.clone(), opened(id), waiting.clone(), here.clone());
        // starts when the socket is in the list, so that the worker can use it at once
        let (start, started) = tokio::sync::oneshot::channel::<()>();
        let shared = Arc::downgrade(self);
        let task = self.env.runtime.spawn(async move {
            let _ = started.await;
            let r = async {
                let s = connect.await?;
                let _ = s.set_nodelay(true);
                let _ = s.local_addr().map(|a| here2.set(canonical(a)));
                mailbox.push(opened);
                run_tcp(id, s, &mailbox, rx, left).await.map_err(|e| e.to_string())
            };
            let reason = r.await.err().unwrap_or_default();
            if let Some(s) = shared.upgrade() {
                s.sockets.write().unwrap().remove(&id);
            }
            mailbox.push(Event::TcpClosed { socket: id, reason });
        });
        let r = self.add_socket(id, Socket { owner, local, kind: Kind::Tcp { out, waiting, here }, task });
        let _ = start.send(());
        r
    }
    pub fn tcp_send(&self, id: u32, data: &[u8]) -> Result<(), String> {
        let all = self.sockets.read().unwrap();
        let Some(Socket { kind: Kind::Tcp { out, waiting, .. }, .. }) = all.get(&id) else { return Err("this connection is closed".into()) };
        if waiting.fetch_add(data.len(), Ordering::Relaxed) + data.len() > TCP_OUT {
            waiting.fetch_sub(data.len(), Ordering::Relaxed);
            return Err("the other side is too slow".into());
        }
        out.send(data.to_vec()).map_err(|_| "this connection is closed".into())
    }
    pub fn local_address(&self, id: u32) -> Result<SocketAddr, String> {
        self.sockets.read().unwrap().get(&id).map(|s| canonical(s.local)).ok_or("this socket is closed".into())
    }
    pub fn tcp_here(&self, id: u32) -> Result<SocketAddr, String> {
        match self.sockets.read().unwrap().get(&id) {
            Some(Socket { kind: Kind::Tcp { here, .. }, .. }) => here.get().copied().ok_or("this isn't connected yet".into()),
            _ => Err("this connection is closed".into()),
        }
    }
    pub fn close_socket(&self, id: u32) {
        let socket = self.sockets.write().unwrap().remove(&id);
        socket.into_iter().for_each(|s| self.finish_socket(s));
    }
    /// Ends all sockets of a worker, or of all. Their ports are free again afterwards.
    pub fn close_sockets(&self, owner: Option<u32>) {
        let gone: Vec<Socket> = {
            let mut all = self.sockets.write().unwrap();
            let ids: Vec<u32> = all.iter().filter(|(_, s)| owner.is_none_or(|o| o == s.owner)).map(|(id, _)| *id).collect();
            ids.iter().filter_map(|id| all.remove(id)).collect()
        };
        gone.into_iter().for_each(|s| self.finish_socket(s));
    }
    fn finish_socket(&self, s: Socket) {
        let Socket { kind, task, .. } = s;
        // a connection first sends what is waiting
        if !matches!(kind, Kind::Tcp { .. }) {
            drop(kind);
            task.abort();
            // the port is free when the task is gone
            let _ = self.env.runtime.block_on(async { tokio::time::timeout(Duration::from_secs(1), task).await });
        }
    }

    /// Answers with [`Event::Http`].
    pub fn http(self: &Arc<Self>, mailbox: &Mailbox, r: HttpRequest) -> Result<u32, String> {
        let request = ureq::http::Request::builder().method(r.method).uri(r.url);
        let request = r.headers.iter().fold(request, |q, (k, v)| q.header(*k, *v)).body(r.body.to_vec()).map_err(|e| format!("{}: {e}", r.url))?;
        let uri = request.uri();
        let (Some(host), Some(scheme)) = (uri.host(), uri.scheme_str()) else { return Err(format!("{}: start it with https://", r.url)) };
        let port = uri.port_u16().unwrap_or(if scheme == "http" { 80 } else { 443 });
        self.need(Permit::Connect(format!("{host}:{port}")))?;
        let id = self.new_id();
        if mailbox.waiting(0) > Mailbox::LIMIT {
            return Err("too many answers are waiting already".into());
        }
        let Some(waiting) = Some(self.http.clone()).filter(|h| Arc::strong_count(h) <= HTTP_WAITING) else {
            return Err("too many requests at once".into());
        };
        let (mailbox, shared) = (mailbox.clone(), self.clone());
        self.env.runtime.spawn(async move {
            let _slot = waiting.0.acquire().await;
            let work = tokio::task::spawn_blocking(move || {
                let agent = shared.http.1.get_or_init(|| agent(&shared));
                fetch(agent, request).unwrap_or_else(|e| (0, e.into_bytes()))
            });
            let (status, body) = work.await.unwrap_or_else(|_| (0, b"it was cancelled".to_vec()));
            mailbox.push(Event::Http { id, status, body });
        });
        Ok(id)
    }
}
pub type Http = Arc<(Semaphore, std::sync::OnceLock<ureq::Agent>)>;
pub fn new_http() -> Http {
    Arc::new((Semaphore::new(HTTP_AT_ONCE), std::sync::OnceLock::new()))
}

/// Keeps the addresses a plugin may reach, or says why there are none.
fn allowed(permits: &Permits, host: &str, found: impl Iterator<Item = SocketAddr>) -> Result<Vec<SocketAddr>, String> {
    let found: Vec<_> = found.collect();
    let ok: Vec<_> = found.iter().copied().filter(|a| permits.address(host, *a)).collect();
    match (ok.is_empty(), found.first()) {
        (true, Some(a)) => Err(format!("{host} is {a}, in your own network. To allow that, write exactly {a} under `connect`")),
        (true, None) => Err(format!("can't find {host}")),
        _ => Ok(ok),
    }
}

/// Every connection, also after a redirect, asks this for an address.
struct Resolver(std::sync::Weak<Shared>, ureq::unversioned::resolver::DefaultResolver);
impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Resolver")
    }
}
impl ureq::unversioned::resolver::Resolver for Resolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let refuse = |e: String| ureq::Error::Io(std::io::Error::other(e));
        let shared = self.0.upgrade().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("http") { 80 } else { 443 });
        let (host, _) = split_host(uri.host().unwrap_or_default()).map_err(|e| refuse(e.to_string()))?;
        shared.need(Permit::Connect(format!("{}:{port}", uri.host().unwrap_or_default()))).map_err(refuse)?;
        let found = self.1.resolve(uri, config, timeout)?;
        let mut out = self.empty();
        allowed(&shared.permits, &host, found.iter().copied()).map_err(refuse)?.into_iter().for_each(|a| out.push(a));
        Ok(out)
    }
}
fn agent(shared: &Arc<Shared>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIME))
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .proxy(None)
        .user_agent("Gourd")
        .build();
    let resolver = Resolver(Arc::downgrade(shared), Default::default());
    ureq::Agent::with_parts(config, ureq::unversioned::transport::DefaultConnector::default(), resolver)
}
fn fetch(agent: &ureq::Agent, request: ureq::http::Request<Vec<u8>>) -> Result<(u16, Vec<u8>), String> {
    let mut r = agent.run(request).map_err(|e| e.to_string())?;
    let body = r.body_mut().with_config().limit(HTTP_BODY).read_to_vec().map_err(|e| e.to_string())?;
    Ok((r.status().as_u16(), body))
}

async fn read_udp(id: u32, socket: UdpSocket, (peers, waiting): (Arc<Mutex<Peers>>, Counts), mailbox: Mailbox, name: String) {
    let mut buf = vec![0; 65_536];
    let (mut lost, mut told) = (0u64, None::<Instant>);
    let (mut counts, mut second) = (HashMap::<IpAddr, u32>::new(), Instant::now());
    loop {
        let (n, from) = match socket.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(_) => {
                // Windows reports here that an earlier answer didn't arrive
                tokio::time::sleep(Duration::from_millis(1)).await;
                continue;
            }
        };
        let (from, now) = (canonical(from), Instant::now());
        if now - second > Duration::from_secs(1) || counts.len() > 65_536 {
            counts.clear();
            second = now;
        }
        let count = counts.entry(from.ip()).or_default();
        *count += 1;
        let room = if *count > UDP_PER_ADDRESS && super::permits::is_public(from.ip()) { None } else { Waiting::new(&waiting, n) };
        let Some(room) = room else {
            lost += 1;
            if told.is_none_or(|t| now - t > Duration::from_secs(60)) {
                tracing::warn!("[{name}] gets more UDP packets than it can handle, {lost} are lost so far");
                told = Some(now);
            }
            // lets others work during a flood
            if lost.is_multiple_of(64) {
                tokio::task::yield_now().await;
            }
            continue;
        };
        peers.lock().unwrap().seen(from, now);
        mailbox.push(Event::Udp { socket: id, from, data: buf[..n].to_vec(), room });
    }
}

/// Until both sides are done, or one breaks.
async fn run_tcp(
    id: u32,
    socket: TcpStream,
    mailbox: &Mailbox,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    waiting: Arc<AtomicUsize>,
) -> std::io::Result<()> {
    let (mut rd, mut wr) = socket.into_split();
    let window = Arc::new(Semaphore::new(TCP_IN));
    let read = async {
        let mut buf = vec![0; 64 << 10];
        loop {
            let n = rd.read(&mut buf).await?;
            if n == 0 {
                // the other side is done, but still waits for answers to what it sent
                let _all_handled = window.clone().acquire_many_owned(TCP_IN as u32).await;
                while waiting.load(Ordering::Relaxed) > 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                return Ok(());
            }
            let Ok(room) = window.clone().acquire_many_owned(n as u32).await else { return Ok(()) };
            mailbox.push(Event::Tcp { socket: id, data: buf[..n].to_vec(), room });
        }
    };
    let write = async {
        while let Some(d) = rx.recv().await {
            tokio::time::timeout(Duration::from_secs(30), wr.write_all(&d)).await??;
            waiting.fetch_sub(d.len(), Ordering::Relaxed);
        }
        wr.shutdown().await
    };
    // the sender goes away when the plugin closes the socket
    tokio::select! { r = read => r, r = write => r }
}
pub type Room = OwnedSemaphorePermit;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peers_are_forgotten() {
        let (mut p, now) = (Peers::default(), Instant::now());
        let a = |i: u32| SocketAddr::new(Ipv4Addr::from(i).into(), 1);
        p.seen(a(1), now);
        assert!(p.knows(&a(1)) && !p.knows(&a(2)));
        p.seen(a(2), now + Peers::TIME * 2);
        assert!(p.knows(&a(1)) && p.knows(&a(2)));
        p.seen(a(2), now + Peers::TIME * 4);
        assert!(!p.knows(&a(1)) && p.knows(&a(2)));
        (0..300_000).for_each(|i| p.seen(a(i + 10), now + Peers::TIME * 4));
        assert!(p.new.len() + p.old.len() <= 2 * Peers::MAX);
    }
}
