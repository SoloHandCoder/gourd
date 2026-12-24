//! Clients of other versions.
use crate::rt::{Entry, Slot, io, log, number_of, report, request};
use crate::{PacketReader, PacketWriter, Result, Setup, Worker};
use gourd_plugin_types::{Io, Request, Wake};
use std::cell::RefCell;
use std::collections::HashMap;
use std::net::SocketAddr;

/// One packet: its number and everything after it.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub id: i32,
    pub data: &'a [u8],
}
impl<'a> Packet<'a> {
    pub(crate) fn read(data: &'a [u8]) -> Result<Self> {
        let mut r = PacketReader::new(data);
        Ok(Self { id: r.varint()?, data: r.rest() })
    }
    pub fn reader(&self) -> PacketReader<'a> {
        PacketReader::new(self.data)
    }
}

/// Who a [`Translator`] works for.
#[derive(Clone, Copy, Debug)]
pub struct Client {
    /// The number of its version, such as 765 for 1.20.4.
    pub protocol: i32,
    pub address: SocketAddr,
}

/// Stands between the server and one client of another version, and turns the packets of one into those of the other.
///
/// It sees every packet in both directions, from the first (the handshake) to the last, also when the client only asks for the
/// server list. Compression and encryption are not its business: packets are plain here. For each packet it does what it wants:
/// pass it on, change it, send several, or nothing.
/// ```no_run
/// # mod plugin {
/// use gourd_plugin::*;
///
/// struct OldClient;
/// impl Translator for OldClient {
///     fn new(_: Client) -> Self {
///         OldClient
///     }
///     fn from_client(&mut self, packet: Packet, wire: &mut Wire) -> Result {
///         match packet.id {
///             7 => wire.pass_as(8),
///             _ => wire.pass(),
///         }
///         Ok(())
///     }
///     fn from_server(&mut self, packet: Packet, wire: &mut Wire) -> Result {
///         if packet.id != 200 {
///             wire.pass();
///         }
///         Ok(())
///     }
/// }
/// #[plugin(name = "Old Versions")]
/// fn main(server: &mut Setup) -> Result {
///     server.translator::<OldClient>(&[765, 766])
/// }
/// # }
/// # fn main() {}
/// ```
/// Translators run in workers of their own, a few for all clients. So they share nothing with the main part, and the game
/// doesn't wait for them. If one crashes or returns an error, only its clients are disconnected.
pub trait Translator: Sized + 'static {
    /// Runs once in every worker before the first client, and may take 30 seconds. The place to read big tables into a
    /// `thread_local!`.
    fn prepare(_worker: Worker) -> Result {
        Ok(())
    }
    /// A client connected.
    fn new(client: Client) -> Self;
    fn from_client(&mut self, packet: Packet, wire: &mut Wire) -> Result;
    fn from_server(&mut self, packet: Packet, wire: &mut Wire) -> Result;
}

/// Where a [`Translator`] puts packets.
pub struct Wire {
    conn: u64,
    /// Of the packet it works on, in the current batch.
    index: u32,
}
impl Wire {
    fn do_it(&self, r: &Io) {
        if let Err(e) = io(r) {
            log(0, &format!("translator: {e}"));
        }
    }
    /// Sends the current packet on as it is. The fastest way.
    pub fn pass(&mut self) {
        self.do_it(&Io::Pass(self.index, None));
    }
    /// The same with another number, without copying the content.
    pub fn pass_as(&mut self, id: i32) {
        self.do_it(&Io::Pass(self.index, Some(id)));
    }
    pub fn to_client(&mut self, id: i32, content: &[u8]) {
        self.do_it(&Io::ToClient { conn: self.conn, data: &PacketWriter::new().varint(id).bytes(content).finish() });
    }
    pub fn to_server(&mut self, id: i32, content: &[u8]) {
        self.do_it(&Io::ToServer { conn: self.conn, data: &PacketWriter::new().varint(id).bytes(content).finish() });
    }
    /// Hangs up after everything was sent.
    pub fn close(&mut self) {
        self.do_it(&Io::CloseClient(self.conn));
    }
}

impl Setup {
    /// Lets clients with these protocol numbers in, through a [`Translator`]. The owner must allow it with `translate = true`,
    /// because a translator can read and change everything these clients send and get.
    pub fn translator<T: Translator>(&mut self, protocols: &[i32]) -> Result {
        let entry: Entry = start::<T>;
        let r = Request::Translate { protocols: protocols.into(), entry: number_of(entry as *const ()), f: 0 };
        Ok(request(&r)?)
    }
}

thread_local!(static ON_CLIENT: RefCell<Slot<dyn FnMut(Wake, u32)>> = RefCell::default());
fn start<T: Translator>(_: u32, _: &[u8]) -> Result {
    let mut clients: HashMap<u64, T> = HashMap::new();
    let run = move |w: Wake, index: u32| match w {
        Wake::ClientOpen { conn, protocol, address } => {
            clients.insert(conn, T::new(Client { protocol, address }));
        }
        Wake::ClientPacket { conn, to_client, data } => {
            let Some(t) = clients.get_mut(&conn) else { return };
            let mut wire = Wire { conn, index };
            let r = Packet::read(data).and_then(|p| if to_client { t.from_server(p, &mut wire) } else { t.from_client(p, &mut wire) });
            if r.is_err() {
                report("translator", r);
                wire.close();
                clients.remove(&conn);
            }
        }
        Wake::ClientClosed(conn) => drop(clients.remove(&conn)),
        _ => {}
    };
    ON_CLIENT.with_borrow(|s| s.set(Box::new(run)));
    T::prepare(Worker::new())
}
pub(crate) fn wake(w: Wake, index: u32) {
    ON_CLIENT.with_borrow(Slot::clone).run(|f| f(w, index));
}
