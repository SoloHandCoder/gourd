//! What every instance of a plugin can use without the game: files, sockets, workers, connections, ciphers.
//!
//! These go through the host function `gourd.io` and are answered at once on the thread the instance runs on. Bytes are
//! borrowed on both sides, so that large packets are copied as rarely as possible.
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// Number of the part of a plugin that sees the game. Workers have higher ones.
pub const MAIN: u32 = 0;

/// The answer is 0 if there is nothing to say, else a buffer: 0 and the noted data, or 1 and an error text.
#[derive(Debug, Serialize, Deserialize)]
pub enum Io<'a> {
    /// Microseconds since the server started. The answer is the number itself, not a buffer.
    Clock,
    /// Bytes no one can guess.
    Random(u32),

    // files in the plugin's own folder; names use `/`
    /// The content.
    ReadFile(&'a str),
    /// Replaces the file in one step.
    WriteFile(&'a str, #[serde(borrow, with = "serde_bytes")] &'a [u8]),
    AppendFile(&'a str, #[serde(borrow, with = "serde_bytes")] &'a [u8]),
    /// One byte: was there a file?
    DeleteFile(&'a str),
    /// `Vec<FileInfo>`: all files in a folder and below.
    ListFiles(&'a str),

    // workers and messages
    /// `u32`, the number of the worker. `entry` and `f` are functions of the plugin.
    StartWorker {
        entry: u32,
        f: u32,
        #[serde(borrow, with = "serde_bytes")]
        input: &'a [u8],
    },
    StopWorker(u32),
    Send {
        to: u32,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// Microseconds. Only for workers; the main part counts in ticks. A period of 0 means once.
    Timer {
        id: u32,
        delay: u64,
        period: u64,
    },

    // sockets, only for workers
    /// `u32`; port 0 takes a port that is free, as far as the owner allows it.
    UdpListen(u16),
    UdpSend {
        socket: u32,
        to: SocketAddr,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// `u32`
    TcpListen(u16),
    /// `u32`; `host:port`. [`Wake::TcpOpen`] or [`Wake::TcpClosed`] follows.
    TcpConnect(&'a str),
    TcpSend {
        socket: u32,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// `SocketAddr`
    LocalAddr(u32),
    /// Ends any socket, a TCP connection after everything was sent.
    CloseSocket(u32),
    /// `u32`; the answer comes with [`Wake::Http`].
    Http(#[serde(borrow)] HttpRequest<'a>),

    // players without an account, only for workers
    /// `u64`, the number of the connection.
    JoinPlayer(VirtualPlayer),
    /// A packet as this player's client would send it.
    PlayerPacket {
        conn: u64,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    PlayerLeave(u64),

    // translators
    ToServer {
        conn: u64,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    ToClient {
        conn: u64,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// Sends the packet with this position in the current batch on as it is, or with another packet id.
    Pass(u32, Option<i32>),
    CloseClient(u64),

    // ciphers
    /// AES-128 or AES-256 in GCM mode; the tag is at the end of the encrypted data.
    AesGcm {
        encrypt: bool,
        #[serde(borrow, with = "serde_bytes")]
        key: &'a [u8],
        nonce: [u8; 12],
        #[serde(borrow, with = "serde_bytes")]
        extra: &'a [u8],
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// AES-128 or AES-256 in CTR mode with a 128 bit counter, starting `offset` bytes into the stream.
    AesCtr {
        #[serde(borrow, with = "serde_bytes")]
        key: &'a [u8],
        counter: [u8; 16],
        offset: u64,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },

    // facts about the game
    /// `Vec<String>`: names in order of their number, such as `block`, `item`, `entity_type` or `packet/play_s2c`.
    Registry(&'a str),
    /// `Vec<String>`: `oak_log[axis=y]` for every block state.
    BlockStates,

    /// Like [`Io::UdpListen`], on an address of the computer that the plugin chooses.
    UdpListenAt(SocketAddr),
    /// `u32`: packets of this UDP socket that came and weren't handled yet, with all those of the current call.
    UdpWaiting(u32),
    /// `SocketAddr`: this computer's end of a TCP connection.
    TcpHere(u32),
    /// `Vec<(String, String)>`: the English texts of the game, by key.
    Texts,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HttpRequest<'a> {
    pub method: &'a str,
    pub url: &'a str,
    #[serde(borrow)]
    pub headers: Vec<(&'a str, &'a str)>,
    #[serde(borrow, with = "serde_bytes")]
    pub body: &'a [u8],
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileInfo {
    /// Such as `scripts/shop.sk`, starting from the folder of the plugin.
    pub path: String,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u64,
}

/// A player who joins through a plugin. The server doesn't check any of this.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VirtualPlayer {
    pub name: String,
    pub uuid: u128,
    /// Name, value and signature, such as `textures` for the skin.
    pub properties: Vec<(String, String, Option<String>)>,
    /// Where they really are, for the log and bans.
    pub address: SocketAddr,
    pub language: String,
    pub view_distance: u8,
    /// Which layers of the skin are shown, one bit each.
    pub skin_parts: u8,
}

impl VirtualPlayer {
    /// `address` is where they really are. The rest gets usual values.
    pub fn new(name: impl Into<String>, uuid: u128, address: SocketAddr) -> Self {
        let language = "en_us".into();
        Self { name: name.into(), uuid, properties: vec![], address, language, view_distance: 8, skin_parts: 127 }
    }
    /// The skin as Mojang signed it. Java clients ignore skins without a signature.
    pub fn skin(mut self, value: impl Into<String>, signature: impl Into<String>) -> Self {
        self.properties.retain(|p| p.0 != "textures");
        self.properties.push(("textures".into(), value.into(), Some(signature.into())));
        self
    }
}

/// Why an instance is called with [`Call::Wake`](crate::Call::Wake). Several of these follow the call.
#[derive(Debug, Serialize, Deserialize)]
pub enum Wake<'a> {
    Message {
        from: u32,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// The worker crashed and has just been started again.
    Restarted(u32),
    /// The timer, and whether it runs again.
    Timer(u32, bool),
    Udp {
        socket: u32,
        from: SocketAddr,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    /// A new connection; `listener` is 0 for one the plugin made itself.
    TcpOpen {
        listener: u32,
        socket: u32,
        from: SocketAddr,
    },
    Tcp {
        socket: u32,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    TcpClosed {
        socket: u32,
        reason: &'a str,
    },
    /// Status 0 means that it didn't work, and the body says why.
    Http {
        id: u32,
        status: u16,
        #[serde(borrow, with = "serde_bytes")]
        body: &'a [u8],
    },
    /// A packet for a player of [`Io::JoinPlayer`].
    PlayerPacket {
        conn: u64,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    PlayerClosed(u64),
    /// Someone with a protocol version of this translator connected.
    ClientOpen {
        conn: u64,
        protocol: i32,
        address: SocketAddr,
    },
    ClientPacket {
        conn: u64,
        to_client: bool,
        #[serde(borrow, with = "serde_bytes")]
        data: &'a [u8],
    },
    ClientClosed(u64),
}

/// Something the owner of the server has to allow in `gourd.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Permit {
    /// Take packets on a port.
    ListenUdp(u16),
    ListenTcp(u16),
    /// Connect to `host:port`.
    Connect(String),
    VirtualPlayers,
    Translate,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_part, encode};

    #[test]
    fn bytes_are_borrowed() {
        let big = vec![7; 100_000];
        let b = encode(&Io::WriteFile("a/b", &big));
        assert!(b.len() < big.len() + 10);
        let (io, rest) = decode_part::<Io>(&b).unwrap();
        let Io::WriteFile("a/b", d) = io else { panic!("{io:?}") };
        assert!(d == big && b.as_ptr_range().contains(&d.as_ptr()) && rest.is_empty());
    }
}
