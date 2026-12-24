//! Workers: more copies of a plugin's wasm, each on its own thread. A worker sleeps until something arrives in its
//! [`Mailbox`] (a message, a packet, a timer) and never sees the game, so it can't hold it up either.
//!
//! The part of a plugin that sees the game has a mailbox too; `plugins::tick` empties it.
use super::connections::{ClientEnd, Op};
use super::files::Folder;
use super::instance::{Instance, Pool, START_LIMIT};
use super::permits::Permits;
use super::sockets::{Http, Room, Socket, Waiting};
use crate::net::NetShared;
use anyhow::{Result, anyhow};
use bytes::Bytes;
use gourd_plugin_types::{Call, MAIN, Permit, Wake, decode, encode};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};

const MAX_WORKERS: usize = 32;
/// More than the main part gets: workers hold the tables of other protocols.
const WORKER_MEMORY: usize = 2 * super::instance::MEMORY_LIMIT;
/// Crashes within [`CRASH_TIME`] after which the plugin is turned off.
const MAX_CRASHES: usize = 5;
const CRASH_TIME: Duration = Duration::from_secs(600);
/// How long workers may take to finish when the plugin is stopped. The game waits for this.
const STOP_TIME: Duration = Duration::from_secs(1);
/// What one call handles at most.
const BATCH: usize = 256;
const BATCH_BYTES: usize = 1 << 20;

/// What plugins need from the server on other threads.
pub struct Env {
    pub net: Arc<NetShared>,
    pub runtime: tokio::runtime::Handle,
    pub start: Instant,
}

/// Everything the parts of one plugin have in common.
pub struct Shared {
    pub name: String,
    pub folder: Option<Folder>,
    pub permits: Permits,
    /// The config file, for messages.
    pub config: String,
    pub env: Arc<Env>,
    pub module: wasmtime::Module,
    pub sockets: RwLock<HashMap<u32, Socket>>,
    /// Virtual players: which worker plays for them, and the way to the server.
    pub(super) players: RwLock<HashMap<u64, (u32, tokio::sync::mpsc::UnboundedSender<Bytes>)>>,
    /// Clients of its translator.
    pub(super) translated: Mutex<HashSet<u64>>,
    pub http: Http,
    mailboxes: RwLock<HashMap<u32, Mailbox>>,
    workers: Mutex<HashMap<u32, Worker>>,
    memory: Pool,
    next: AtomicU32,
    /// Asked for, but not allowed. The owner hears of each once.
    refused: Mutex<HashSet<Permit>>,
    closed: AtomicBool,
}
struct Worker {
    kill: Arc<AtomicBool>,
    done: mpsc::Receiver<()>,
}
/// What a worker runs: two functions of the plugin, as it numbers them, and their input.
#[derive(Clone)]
pub struct Job {
    pub entry: u32,
    pub f: u32,
    pub input: Vec<u8>,
    pub translator: bool,
}

pub enum Event {
    Message {
        from: u32,
        data: Vec<u8>,
    },
    Restarted(u32),
    /// A worker crashed too often.
    GaveUp(String),
    Udp {
        socket: u32,
        from: SocketAddr,
        data: Vec<u8>,
        room: Waiting,
    },
    TcpOpen {
        listener: u32,
        socket: u32,
        from: SocketAddr,
    },
    Tcp {
        socket: u32,
        data: Vec<u8>,
        room: Room,
    },
    TcpClosed {
        socket: u32,
        reason: String,
    },
    Http {
        id: u32,
        status: u16,
        body: Vec<u8>,
    },
    PlayerPacket {
        conn: u64,
        data: Bytes,
        room: Room,
    },
    PlayerClosed(u64),
    ClientOpen {
        conn: u64,
        protocol: i32,
        address: SocketAddr,
        end: ClientEnd,
    },
    ClientPacket {
        conn: u64,
        to_client: bool,
        data: Bytes,
        room: Room,
    },
    /// For the client's socket, after everything before it.
    ClientControl(u64, Op),
    ClientClosed(u64),
    Stop,
}

#[derive(Clone)]
pub struct Mailbox(Arc<(mpsc::Sender<Event>, AtomicUsize)>);
impl Mailbox {
    /// Bytes of messages and web answers that may wait there.
    pub const LIMIT: usize = 64 << 20;
    pub fn new() -> (Self, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        (Self(Arc::new((tx, AtomicUsize::new(0)))), rx)
    }
    /// Lost if the other end is gone.
    pub fn push(&self, e: Event) {
        self.0.1.fetch_add(Self::size(&e), Ordering::Relaxed);
        let _ = self.0.0.send(e);
    }
    /// What counts against [`Self::LIMIT`].
    fn size(e: &Event) -> usize {
        match e {
            Event::Message { data, .. } | Event::Http { body: data, .. } => data.len() + size_of::<Event>(),
            _ => 0,
        }
    }
    /// Bytes of messages there, with some more.
    pub fn waiting(&self, more: usize) -> usize {
        self.0.1.load(Ordering::Relaxed) + more
    }
    /// Call for every event taken out.
    pub fn taken(&self, e: &Event) {
        self.0.1.fetch_sub(Self::size(e), Ordering::Relaxed);
    }
}

/// Timers of one worker, by their next time.
#[derive(Default)]
pub struct Timers {
    all: HashMap<u32, (Instant, Duration)>,
    due: BTreeSet<(Instant, u32)>,
}
impl Timers {
    pub fn set(&mut self, id: u32, delay: Duration, period: Duration) {
        self.cancel(id);
        let at = Instant::now() + delay;
        self.all.insert(id, (at, period));
        self.due.insert((at, id));
    }
    pub fn cancel(&mut self, id: u32) {
        if let Some((at, _)) = self.all.remove(&id) {
            self.due.remove(&(at, id));
        }
    }
    fn next(&self) -> Option<Instant> {
        self.due.first().map(|d| d.0)
    }
    /// Takes one that is due: its id, and whether it runs again.
    fn take(&mut self, now: Instant) -> Option<(u32, bool)> {
        let &(at, id) = self.due.first().filter(|d| d.0 <= now)?;
        self.due.pop_first();
        let (_, period) = self.all.remove(&id)?;
        if !period.is_zero() {
            // after a pause it goes on from now instead of catching up
            let next = (at + period).max(now);
            self.all.insert(id, (next, period));
            self.due.insert((next, id));
        }
        Some((id, !period.is_zero()))
    }
}

/// What belongs to one instance and its thread.
#[derive(Default)]
pub struct Local {
    pub id: u32,
    pub timers: Timers,
    /// Clients of a translator.
    pub(super) clients: HashMap<u64, ClientEnd>,
    /// The packets of the current call, by position, so that they can be passed on without copying them back.
    pub(super) batch: Vec<Option<(u64, bool, Bytes)>>,
}

impl Shared {
    /// Also returns the mailbox of the main part.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        folder: Option<Folder>,
        permits: Permits,
        config: String,
        env: Arc<Env>,
        module: wasmtime::Module,
    ) -> (Arc<Self>, mpsc::Receiver<Event>) {
        let (main, inbox) = Mailbox::new();
        let shared = Self {
            name,
            folder,
            permits,
            config,
            env,
            module,
            sockets: Default::default(),
            players: Default::default(),
            translated: Default::default(),
            http: super::sockets::new_http(),
            mailboxes: RwLock::new(HashMap::from([(MAIN, main)])),
            workers: Default::default(),
            memory: Default::default(),
            next: AtomicU32::new(1),
            refused: Default::default(),
            closed: AtomicBool::new(false),
        };
        (Arc::new(shared), inbox)
    }
    pub fn new_id(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }
    pub fn mailbox(&self, id: u32) -> Option<Mailbox> {
        self.mailboxes.read().unwrap().get(&id).cloned()
    }
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
    /// An error if the owner doesn't allow this. The log tells them how to.
    pub fn need(&self, p: Permit) -> Result<(), String> {
        if self.permits.has(&p) { Ok(()) } else { Err(self.refuse(&[p])) }
    }
    /// Which of these are allowed.
    pub fn check(&self, wanted: &[Permit]) -> Vec<bool> {
        let ok: Vec<bool> = wanted.iter().map(|p| self.permits.has(p)).collect();
        if ok.contains(&false) {
            self.refuse(wanted);
        }
        ok
    }
    fn refuse(&self, wanted: &[Permit]) -> String {
        /// Different ones that are worth a line in the log.
        const MAX: usize = 50;
        let mut refused = self.refused.lock().unwrap();
        let before = refused.len();
        refused.extend(wanted.iter().filter(|p| !self.permits.has(p)).take(MAX.saturating_sub(before)).cloned());
        if refused.len() > before {
            // everything so far, so that the last message is complete
            let mut all: Vec<Permit> = refused.iter().cloned().collect();
            all.sort_by_cached_key(|p| format!("{p:?}"));
            if let Some(m) = self.permits.explain(&self.name, &all, &self.config) {
                tracing::warn!("{m}");
            }
        }
        let missing: Vec<&Permit> = wanted.iter().filter(|p| !self.permits.has(p)).collect();
        format!("the owner of the server doesn't allow this plugin to {}; the log says how to change that", super::permits::describe(&missing))
    }

    pub fn start_worker(self: &Arc<Self>, job: Job) -> Result<u32, String> {
        let mut workers = self.workers.lock().unwrap();
        if self.is_closed() {
            return Err("the plugin is being stopped".into());
        }
        if workers.len() >= MAX_WORKERS {
            return Err(format!("a plugin can have {MAX_WORKERS} workers"));
        }
        let id = self.new_id();
        let (mailbox, rx) = Mailbox::new();
        self.mailboxes.write().unwrap().insert(id, mailbox);
        let (kill, (done_tx, done)) = (Arc::new(AtomicBool::new(false)), mpsc::channel());
        let (shared, stop) = (self.clone(), kill.clone());
        let thread = std::thread::Builder::new().name(format!("{} {id}", self.name)).spawn(move || {
            run(&shared, id, job, rx, stop);
            shared.release(id);
            shared.workers.lock().unwrap().remove(&id);
            drop(done_tx);
        });
        if let Err(e) = thread {
            self.mailboxes.write().unwrap().remove(&id);
            return Err(format!("can't start a worker: {e}"));
        }
        workers.insert(id, Worker { kill, done });
        Ok(id)
    }
    /// Takes away what a worker had: sockets, players, mailbox.
    fn release(&self, id: u32) {
        self.mailboxes.write().unwrap().remove(&id);
        self.release_open(id);
    }
    fn release_open(&self, id: u32) {
        self.close_sockets(Some(id));
        self.players.write().unwrap().retain(|_, p| p.0 != id);
    }
    /// Lets it finish what is waiting, without waiting for that.
    pub fn stop_worker(&self, id: u32) {
        if id != MAIN
            && let Some(m) = self.mailboxes.write().unwrap().remove(&id)
        {
            m.push(Event::Stop);
        }
    }
    /// Ends everything outside of the game: workers, sockets, virtual players.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let workers: Vec<(u32, Worker)> = self.workers.lock().unwrap().drain().collect();
        workers.iter().for_each(|(id, _)| self.stop_worker(*id));
        let end = Instant::now() + STOP_TIME;
        let gone = |w: &Worker, end: Instant| {
            let left = end.saturating_duration_since(Instant::now());
            matches!(w.done.recv_timeout(left), Err(mpsc::RecvTimeoutError::Disconnected))
        };
        let late: Vec<&(u32, Worker)> = workers.iter().filter(|w| !gone(&w.1, end)).collect();
        if !late.is_empty() {
            tracing::warn!("[{}] a worker didn't stop in time and is ended", self.name);
            late.iter().for_each(|w| w.1.kill.store(true, Ordering::Relaxed));
            let end = Instant::now() + STOP_TIME / 4;
            late.iter().all(|w| gone(&w.1, end));
        }
        self.mailboxes.write().unwrap().clear();
        self.players.write().unwrap().clear();
        self.close_sockets(None);
    }
}

/// The life of a worker's thread. After a crash it starts again with a fresh copy, unless that happens too often.
fn run(shared: &Arc<Shared>, id: u32, job: Job, rx: mpsc::Receiver<Event>, kill: Arc<AtomicBool>) {
    let mut crashes = VecDeque::new();
    let mut started = false;
    let tell_main = |e| {
        if let Some(m) = shared.mailbox(MAIN) {
            m.push(e);
        }
    };
    loop {
        let r = live(shared, id, &job, &rx, &kill, &mut started);
        let Err(e) = r else { return };
        if kill.load(Ordering::Relaxed) {
            return;
        }
        shared.release_open(id);
        let now = Instant::now();
        crashes.push_back(now);
        crashes.retain(|c| now - *c < CRASH_TIME);
        if !started || crashes.len() >= MAX_CRASHES {
            return tell_main(Event::GaveUp(format!("a worker {}: {e:#}", if started { "crashed again and again" } else { "didn't start" })));
        }
        tracing::error!("[{}] a worker crashed and starts again: {e:#}", shared.name);
        tell_main(Event::Restarted(id));
    }
}

/// Runs one copy until it is told to stop or crashes.
fn live(shared: &Arc<Shared>, id: u32, job: &Job, rx: &mpsc::Receiver<Event>, kill: &Arc<AtomicBool>, started: &mut bool) -> Result<()> {
    let mut i = Instance::new(&shared.module, WORKER_MEMORY, shared.memory.clone())?;
    i.stop_with(kill.clone());
    i.store.data_mut().shared = Some(shared.clone());
    i.local().id = id;
    let mut input = encode(&Call::InitWorker { id, seed: rand::random(), entry: job.entry, f: job.f, translator: job.translator });
    input.extend(&job.input);
    let answer = i.call_within(&input, START_LIMIT)?;
    decode::<Result<(), String>>(&answer).and_then(|r| r).map_err(|e| anyhow!(e))?;
    *started = true;

    let mut calls = Calls { i, buf: vec![], rooms: vec![] };
    let mailbox = shared.mailbox(id);
    loop {
        let first = match calls.i.local().timers.next() {
            None => Some(rx.recv()?),
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(e) => Some(e),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(e) => return Err(e.into()),
            },
        };
        // timers first, or a flood would keep them waiting
        let now = Instant::now();
        while let Some((id, again)) = calls.i.local().timers.take(now) {
            calls.add(&Wake::Timer(id, again));
            if calls.full() {
                break;
            }
        }
        let mut next = first;
        while let Some(e) = next {
            mailbox.iter().for_each(|m| m.taken(&e));
            if let Event::Stop = e {
                // it is over either way, a mistake here is no reason to start again
                if let Err(e) = calls.flush().and_then(|_| calls.i.call(&encode(&Call::Stop))) {
                    tracing::error!("[{}] a worker crashed while it was stopping: {e:#}", shared.name);
                }
                return Ok(());
            }
            calls.event(e)?;
            next = if calls.full() { None } else { rx.try_recv().ok() };
        }
        calls.flush()?;
    }
}

/// Connection and direction, if it is one for a translator.
type ClientPacket = Option<(u64, bool)>;
/// Collects events for one call.
struct Calls {
    i: Instance,
    buf: Vec<u8>,
    /// Given back after the call.
    rooms: Vec<(ClientPacket, Box<dyn Send>)>,
}
impl Calls {
    fn full(&mut self) -> bool {
        self.buf.len() >= BATCH_BYTES || self.i.local().batch.len() >= BATCH
    }
    fn add(&mut self, w: &Wake) {
        if self.buf.is_empty() {
            self.buf = encode(&Call::Wake);
        }
        add_wake(&mut self.buf, w);
        self.i.local().batch.push(None);
    }
    fn event(&mut self, e: Event) -> Result<()> {
        match e {
            Event::ClientOpen { conn, protocol, address, end } => {
                self.i.local().clients.insert(conn, end);
                self.add(&Wake::ClientOpen { conn, protocol, address });
            }
            // of a client that went down with the copy before this one
            Event::ClientPacket { conn, .. } if !self.i.local().clients.contains_key(&conn) => {}
            Event::ClientPacket { conn, to_client, data, room } => {
                self.add(&Wake::ClientPacket { conn, to_client, data: &data });
                *self.i.local().batch.last_mut().expect("just added") = Some((conn, to_client, data));
                self.rooms.push((Some((conn, to_client)), Box::new(room)));
            }
            Event::ClientControl(conn, op) => {
                self.flush()?;
                self.i.local().control(conn, op);
            }
            Event::ClientClosed(conn) => {
                self.flush()?;
                if self.i.local().clients.remove(&conn).is_some() {
                    self.add(&Wake::ClientClosed(conn));
                }
            }
            e => {
                wake(&e, |w| self.add(w));
                match e {
                    Event::Udp { room, .. } => self.rooms.push((None, Box::new(room))),
                    Event::Tcp { room, .. } | Event::PlayerPacket { room, .. } => self.rooms.push((None, Box::new(room))),
                    _ => {}
                }
            }
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let buf = std::mem::take(&mut self.buf);
        self.i.call(&buf)?;
        let local = self.i.local();
        local.batch.clear();
        for (client, room) in self.rooms.drain(..) {
            if let Some((conn, to_client)) = client {
                local.handled(conn, to_client, room);
            }
        }
        // a big buffer is worth keeping
        self.buf = buf;
        self.buf.clear();
        Ok(())
    }
}
pub fn add_wake(buf: &mut Vec<u8>, w: &Wake) {
    buf.extend(encode(w));
}
/// The form in which a plugin hears of the events that every part of it can get.
pub fn wake(e: &Event, f: impl FnOnce(&Wake)) {
    f(&match e {
        Event::Message { from, data } => Wake::Message { from: *from, data },
        Event::Restarted(id) => Wake::Restarted(*id),
        Event::Udp { socket, from, data, .. } => Wake::Udp { socket: *socket, from: *from, data },
        Event::TcpOpen { listener, socket, from } => Wake::TcpOpen { listener: *listener, socket: *socket, from: *from },
        Event::Tcp { socket, data, .. } => Wake::Tcp { socket: *socket, data },
        Event::TcpClosed { socket, reason } => Wake::TcpClosed { socket: *socket, reason },
        Event::Http { id, status, body } => Wake::Http { id: *id, status: *status, body },
        Event::PlayerPacket { conn, data, .. } => Wake::PlayerPacket { conn: *conn, data },
        Event::PlayerClosed(conn) => Wake::PlayerClosed(*conn),
        _ => return,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers() {
        let mut t = Timers::default();
        let ms = Duration::from_millis;
        t.set(1, ms(0), ms(10));
        t.set(2, ms(5), ms(0));
        t.set(3, ms(5), ms(0));
        t.cancel(3);
        let now = Instant::now();
        assert_eq!(t.take(now), Some((1, true)));
        assert_eq!(t.take(now), None);
        assert_eq!(t.take(now + ms(6)), Some((2, false)));
        assert_eq!(t.take(now + ms(6)), None);
        // no catching up after a long pause
        assert_eq!(t.take(now + ms(1000)), Some((1, true)));
        assert!(t.next().unwrap() >= now + ms(1000));
        t.set(1, ms(0), ms(0));
        assert_eq!((t.all.len(), t.due.len()), (1, 1));
    }
}
