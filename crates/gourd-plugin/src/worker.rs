//! Parts of a plugin on other threads.
use crate::net::{TcpConnection, TcpListener, UdpSocket};
use crate::rt::{Action, Slot, io, mistake, new_id, report, rt};
use crate::{Outcome, PlayerConnection, Result, Timer, VirtualPlayer};
use gourd_plugin_types::{Io, MAIN, decode, encode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Handlers {
    /// Which part of the plugin this is.
    pub id: u32,
    messages: HashMap<u32, Slot<dyn FnMut(&[u8]) -> Result>>,
    restart: HashMap<u32, Slot<dyn FnMut() -> Result>>,
}

/// Starts a worker: a second copy of the plugin on its own thread. It is made for work that takes long, and for sockets, which
/// wake it at once instead of at the next tick.
///
/// The worker begins with the function you give, and `input` is handed to it. Since it is a copy, it shares **nothing** with the
/// rest of the plugin: no [`shared`](crate::shared) values, no statics. It also can't see or change the game. Both sides send
/// each other messages instead: anything marked with [`#[data]`](macro@crate::data), and most types of the standard library.
/// ```no_run
/// # mod plugin {
/// use gourd_plugin::*;
///
/// #[plugin(name = "Primes")]
/// fn main(server: &mut Setup) -> Result {
///     let worker = start_worker(count_primes, "")?;
///     worker.on_message(|(limit, found): (u32, u32)| broadcast(format!("There are {found} primes below {limit}")));
///     server.command("primes <limit:int>", move |ctx| worker.send(&ctx.arg::<u32>("limit")?));
///     Ok(())
/// }
/// fn count_primes(worker: Worker, _: String) {
///     let main = worker.main();
///     main.on_message(move |limit: u32| {
///         let found = (2..limit).filter(|n| (2..*n).take_while(|d| d * d <= *n).all(|d| n % d > 0)).count();
///         main.send(&(limit, found as u32))
///     });
/// }
/// # }
/// # fn main() {}
/// ```
/// One call in a worker may take 2 seconds, and its start 30. A worker that crashes is started again with the same input, see
/// [`WorkerHandle::on_restart`]; after 5 crashes in 10 minutes the plugin is turned off.
///
/// Only the main part can start workers, up to 32.
pub fn start_worker<I: DeserializeOwned, R: Outcome>(f: fn(Worker, I) -> R, input: impl Serialize) -> Result<WorkerHandle> {
    Ok(crate::rt::start_worker(f, &encode(&input)).map(WorkerHandle)?)
}

/// Another part of the plugin: a worker, or the main part. Can be copied, and sent to other workers so that they can talk to
/// each other directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkerHandle(u32);
impl WorkerHandle {
    /// Sends it a message. It arrives in the [`on_message`](Self::on_message) over there: in a worker at once, in the main part
    /// with the next tick. Fails if the worker was stopped or 64 MB are waiting.
    pub fn send(&self, message: &(impl Serialize + ?Sized)) -> Result {
        Ok(io(&Io::Send { to: self.0, data: &encode(message) }).map(drop)?)
    }
    /// Runs for everything that part sends to this one. The type must be the one that is sent.
    pub fn on_message<T: DeserializeOwned, R: Outcome>(&self, mut f: impl FnMut(T) -> R + 'static) {
        let f: Box<dyn FnMut(&[u8]) -> Result> = Box::new(move |data| {
            let m = decode(data).map_err(|e| format!("it isn't a {}: {e}", std::any::type_name::<T>()))?;
            f(m).into_result()
        });
        rt(|r| r.worker.messages.entry(self.0).or_default().clone()).set(f);
    }
    /// Runs after the worker crashed and started again. Send it here what it needs to know.
    pub fn on_restart<R: Outcome>(&self, mut f: impl FnMut() -> R + 'static) {
        rt(|r| r.worker.restart.entry(self.0).or_default().clone()).set(Box::new(move || f().into_result()));
    }
    /// Ends it after it has handled what is waiting. Its sockets are closed.
    pub fn stop(&self) {
        let _ = io(&Io::StopWorker(self.0));
        rt(|r| (r.worker.messages.remove(&self.0), r.worker.restart.remove(&self.0)));
    }
}
pub(crate) fn message(from: u32, data: &[u8]) {
    match rt(|r| r.worker.messages.get(&from).cloned()) {
        Some(h) => drop(h.run(|f| report("message between workers", f(data)))),
        None => crate::rt::log(1, "a message of a worker is lost, because there is no on_message for it"),
    }
}
pub(crate) fn restarted(id: u32) {
    if let Some(h) = rt(|r| r.worker.restart.get(&id).cloned()) {
        h.run(|f| report("on_restart", f()));
    }
}

/// What a worker can use, see [`start_worker`]. Can be copied into handlers.
#[derive(Clone, Copy, Debug)]
pub struct Worker(());
impl Worker {
    pub(crate) fn new() -> Self {
        Self(())
    }
    /// The part of the plugin that sees the game.
    pub fn main(self) -> WorkerHandle {
        WorkerHandle(MAIN)
    }
    /// This worker, to tell others about it.
    pub fn handle(self) -> WorkerHandle {
        WorkerHandle(rt(|r| r.worker.id))
    }
    /// Same as [`WorkerHandle::on_message`] of the main part.
    pub fn on_message<T: DeserializeOwned, R: Outcome>(self, f: impl FnMut(T) -> R + 'static) {
        self.main().on_message(f);
    }
    /// Runs again and again, as exactly as the system can. [`every`](crate::every) and [`after`](crate::after) work here, too.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(worker: Worker) {
    /// worker.every(std::time::Duration::from_millis(20), || log!("50 times per second"));
    /// # }
    /// ```
    pub fn every<R: Outcome>(self, interval: Duration, mut f: impl FnMut() -> R + 'static) -> Timer {
        let us = interval.as_micros().max(100) as u64;
        timer(us, us, Box::new(move || f().into_result()))
    }
    /// Runs once.
    pub fn after<R: Outcome>(self, delay: Duration, f: impl FnOnce() -> R + 'static) -> Timer {
        let mut f = Some(f);
        timer(delay.as_micros() as u64, 0, Box::new(move || f.take().map_or(Ok(()), |f| f().into_result())))
    }
    /// Runs when the plugin is unloaded or the worker is stopped. The game waits up to a second for it.
    pub fn on_stop<R: Outcome>(self, mut f: impl FnMut() -> R + 'static) {
        rt(|r| r.stop.push(Box::new(move || f().into_result())));
    }

    /// Opens a UDP port. The owner must allow it, see [`Setup::needs`](crate::Setup::needs).
    /// ```no_run
    /// # use gourd_plugin::*;
    /// fn echo(worker: Worker, port: u16) -> Result {
    ///     let socket = worker.listen_udp(port)?;
    ///     socket.on_packet(move |from, data| socket.send(from, data));
    ///     Ok(())
    /// }
    /// ```
    /// A UDP socket can only answer: it can send to addresses it got something from in the last minutes.
    pub fn listen_udp(self, port: u16) -> Result<UdpSocket> {
        UdpSocket::open(port)
    }
    /// Opens a UDP port on one address of this computer, if it shouldn't be the one the server uses. `0.0.0.0` means all of
    /// them. The owner has to allow the port in the same way.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(worker: Worker) -> Result {
    /// let socket = worker.listen_udp_at("192.168.1.5:24454".parse()?)?;
    /// # Ok(()) }
    /// ```
    pub fn listen_udp_at(self, address: std::net::SocketAddr) -> Result<UdpSocket> {
        UdpSocket::open_at(address)
    }
    /// Opens a TCP port. The owner must allow it.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// fn echo(worker: Worker, port: u16) -> Result {
    ///     worker.listen_tcp(port)?.on_connect(|c| c.on_data(move |data| c.send(data)));
    ///     Ok(())
    /// }
    /// ```
    pub fn listen_tcp(self, port: u16) -> Result<TcpListener> {
        TcpListener::open(port)
    }
    /// Connects to `"example.com:1234"`. The owner must allow it. You can send right away; it is sent when the connection stands.
    /// If there is none, [`TcpConnection::on_close`] runs.
    pub fn connect_tcp(self, address: &str) -> Result<TcpConnection> {
        TcpConnection::open(address)
    }
    /// Lets someone play who doesn't use the Java client: the plugin plays for them, by reading and sending the packets that
    /// client would. The server doesn't check the account, so the owner must allow this with `virtual_players = true`, and the
    /// plugin must check who it is.
    ///
    /// The connection begins in the play state: login and configuration are left out. The plugin has to answer keep-alives and
    /// teleports like a client. Bans, the whitelist and the player limit still count; a refused player gets a disconnect packet.
    pub fn join_player(self, player: VirtualPlayer) -> Result<PlayerConnection> {
        PlayerConnection::open(player)
    }
}
fn timer(delay: u64, period: u64, f: Action) -> Timer {
    let id = new_id();
    rt(|r| r.timers.insert(id, f));
    if let Err(e) = io(&Io::Timer { id, delay, period }) {
        mistake(&e);
    }
    crate::Timer(id)
}

/// Bytes in messages between workers. A `Vec<u8>` works too, but is much slower.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bytes(#[serde(with = "serde_bytes")] pub Vec<u8>);
impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}
impl<T: Into<Vec<u8>>> From<T> for Bytes {
    fn from(b: T) -> Self {
        Self(b.into())
    }
}
