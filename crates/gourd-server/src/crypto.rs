//! Encrypted logins: an X25519 key exchange in which the server is side A and the client side B,
//! and the AES-128-CFB8 streams used afterwards. Clients before 26.4 encrypt a key with RSA instead, see [`ClassicKeys`].
use aes::cipher::{BlockEncrypt, KeyInit};
use anyhow::{Result, anyhow, ensure};
use hmac::{Hmac, Mac};
use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::sync::OnceLock;
use x25519_dalek::{PublicKey, StaticSecret};

/// What both sides call the server in the key exchange.
pub const SERVER_NAME: &str = "server";
/// X.509 header of an X25519 public key; the 32 key bytes follow.
const DER_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00];
/// Fixed second half of the key derivation salt, part of the protocol.
const SALT: [i64; 3] = [3195254534265565831, 8302438179253405948, 6794457759077931664];

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length works");
    parts.iter().for_each(|p| m.update(p));
    m.finalize().into_bytes().into()
}

/// One AES-CFB8 direction.
pub struct Stream {
    cipher: aes::Aes128,
    register: [u8; 16],
}
impl Stream {
    pub fn new(key: [u8; 16], iv: [u8; 16]) -> Self {
        Self { cipher: aes::Aes128::new(&key.into()), register: iv }
    }
    fn next(&self) -> u8 {
        let mut b = self.register.into();
        self.cipher.encrypt_block(&mut b);
        b[0]
    }
    fn shift(&mut self, cipher_byte: u8) {
        self.register.copy_within(1.., 0);
        self.register[15] = cipher_byte;
    }
    pub fn encrypt(&mut self, data: &mut [u8]) {
        for b in data {
            *b ^= self.next();
            self.shift(*b);
        }
    }
    pub fn decrypt(&mut self, data: &mut [u8]) {
        for b in data {
            let c = *b;
            *b ^= self.next();
            self.shift(c);
        }
    }
}

/// The server's half of a key exchange, used for one login.
pub struct KeyExchange {
    secret: StaticSecret,
    pub salt: i64,
}
/// Outcome of a completed key exchange.
pub struct Session {
    /// Proves to the session server that the client talked to this server.
    pub server_id: String,
    pub inbound: Stream,
    pub outbound: Stream,
}

impl KeyExchange {
    pub fn new() -> Self {
        Self { secret: StaticSecret::from(rand::random::<[u8; 32]>()), salt: rand::random() }
    }
    /// X.509 encoded.
    pub fn public_key(&self) -> [u8; 44] {
        let mut k = [0; 44];
        k[..12].copy_from_slice(&DER_PREFIX);
        k[12..].copy_from_slice(PublicKey::from(&self.secret).as_bytes());
        k
    }
    /// Checks the client's answer and derives everything from it.
    /// `protocol` is the version of the client.
    pub fn finish(&self, client_key: &[u8], client: &str, signature: &[u8], protocol: i32) -> Result<Session> {
        let shared = agree(&self.secret, client_key)?;
        let d = Derived::new(shared, self.salt, &self.public_key(), client, client_key, protocol);
        // compared through another hash so timing says nothing about where they differ
        ensure!(hmac(&d.key, &[&d.digest]) == hmac(&d.key, &[signature]), "wrong signature");
        Ok(Session { server_id: d.server_id, inbound: d.to_server, outbound: d.to_client })
    }
}

/// The client's half, for bots: its public key, its signature and the session.
pub fn answer(server_key: &[u8], salt: i64, client: &str, protocol: i32) -> Result<([u8; 44], [u8; 32], Session)> {
    let own = KeyExchange { secret: StaticSecret::from(rand::random::<[u8; 32]>()), salt };
    let key = own.public_key();
    let d = Derived::new(agree(&own.secret, server_key)?, salt, server_key, client, &key, protocol);
    Ok((key, d.digest, Session { server_id: d.server_id, inbound: d.to_client, outbound: d.to_server }))
}

/// The same for a client before 26.4: the encrypted secret and token, the session, and the id for the session server.
pub fn classic_answer(server_key: &[u8], token: &[u8]) -> Result<([Vec<u8>; 2], Session)> {
    let key = rsa::RsaPublicKey::from_public_key_der(server_key)?;
    let secret: [u8; 16] = rand::random();
    let seal = |d: &[u8]| key.encrypt(&mut rand_core::OsRng, rsa::Pkcs1v15Encrypt, d);
    let stream = || Stream::new(secret, secret);
    let session = Session { server_id: classic_server_id(&[&secret, server_key]), inbound: stream(), outbound: stream() };
    Ok(([seal(&secret)?, seal(token)?], session))
}

fn agree(secret: &StaticSecret, peer: &[u8]) -> Result<[u8; 32]> {
    ensure!(peer.len() == 44 && peer[..12] == DER_PREFIX, "not an X25519 key");
    let peer: [u8; 32] = peer[12..].try_into()?;
    let shared = secret.diffie_hellman(&PublicKey::from(peer));
    ensure!(shared.was_contributory(), "weak key");
    Ok(shared.to_bytes())
}

/// Everything both sides compute from the shared secret.
struct Derived {
    key: [u8; 32],
    digest: [u8; 32],
    server_id: String,
    to_client: Stream,
    to_server: Stream,
}
impl Derived {
    fn new(shared: [u8; 32], salt: i64, server_key: &[u8], client: &str, client_key: &[u8], protocol: i32) -> Self {
        // HKDF-SHA256; no output is longer than one block
        let mut full_salt = salt.to_be_bytes().to_vec();
        SALT.iter().for_each(|s| full_salt.extend(s.to_be_bytes()));
        let key = hmac(&full_salt, &[&shared]);
        let names = format!("a={SERVER_NAME};b={client}");
        let stream = |label: &str| -> [u8; 16] {
            let k = hmac(&key, &[format!("{label};{names};protocol={protocol}").as_bytes(), &[1]]);
            k[..16].try_into().unwrap()
        };
        let sign = |label: &str| hmac(&key, &[format!("{label};{names}").as_bytes(), &[1]]);
        let parts: [&[u8]; 13] = [
            &protocol.to_be_bytes(),
            b"+",
            &salt.to_be_bytes(),
            b"+",
            &[1], // authentication requested
            b"+",
            SERVER_NAME.as_bytes(),
            b"+",
            server_key,
            b"+",
            client.as_bytes(),
            b"+",
            client_key,
        ];
        let digest = hmac(&sign("verify"), &parts);
        let mut ivs = JavaRandom::new(digest.iter().fold(1i32, |h, b| h.wrapping_mul(31).wrapping_add(*b as i8 as i32)));
        let (to_client, to_server) = (ivs.block(), ivs.block());
        Self {
            key,
            digest,
            server_id: base32hex(&hmac(&sign("authenticate"), &[server_key, b"+", client_key])[..25]),
            to_client: Stream::new(stream("a_to_b"), to_client),
            to_server: Stream::new(stream("b_to_a"), to_server),
        }
    }
}
impl Default for KeyExchange {
    fn default() -> Self {
        Self::new()
    }
}

/// The server's RSA key for clients before 26.4, made when the first one comes.
pub struct ClassicKeys {
    private: rsa::RsaPrivateKey,
    /// X.509 encoded.
    pub public: Vec<u8>,
}
impl ClassicKeys {
    /// Slow the first time.
    pub fn get() -> Result<&'static ClassicKeys> {
        static KEYS: OnceLock<ClassicKeys> = OnceLock::new();
        if let Some(k) = KEYS.get() {
            return Ok(k);
        }
        let private = rsa::RsaPrivateKey::new(&mut rand_core::OsRng, 1024)?;
        let public = private.to_public_key().to_public_key_der()?.into_vec();
        Ok(KEYS.get_or_init(|| ClassicKeys { private, public }))
    }
    /// Reads the client's answer: the key for both directions, and what the session server knows this login by.
    pub fn finish(&self, secret: &[u8], token: &[u8], sent: &[u8]) -> Result<([u8; 16], String)> {
        let open = |d: &[u8]| self.private.decrypt_blinded(&mut rand_core::OsRng, rsa::Pkcs1v15Encrypt, d).map_err(|_| anyhow!("bad encryption"));
        // 1.19 to 1.19.2 signed the token instead; a wrong secret is noticed by the session server anyway
        ensure!(token.is_empty() || open(token)? == sent, "wrong token");
        let secret: [u8; 16] = open(secret)?.try_into().map_err(|_| anyhow!("bad key"))?;
        Ok((secret, classic_server_id(&[&secret, &self.public])))
    }
}
/// A SHA-1 hash written like a signed number, as Java does.
pub fn classic_server_id(parts: &[&[u8]]) -> String {
    let mut h = Sha1::new();
    parts.iter().for_each(|p| h.update(p));
    let mut h: [u8; 20] = h.finalize().into();
    let negative = h[0] & 128 != 0;
    if negative {
        let mut carry = true;
        for b in h.iter_mut().rev() {
            (*b, carry) = (!*b).overflowing_add(carry as u8);
        }
    }
    let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}{}", if negative { "-" } else { "" }, hex.trim_start_matches('0'))
}

/// `java.util.Random`, which the protocol uses to stretch a hash into two IVs.
struct JavaRandom(u64);
impl JavaRandom {
    fn new(seed: i32) -> Self {
        Self((seed as i64 as u64 ^ 0x5DEECE66D) & ((1 << 48) - 1))
    }
    fn block(&mut self) -> [u8; 16] {
        let mut out = [0; 16];
        for c in out.chunks_mut(4) {
            self.0 = self.0.wrapping_mul(0x5DEECE66D).wrapping_add(0xB) & ((1 << 48) - 1);
            c.copy_from_slice(&((self.0 >> 16) as u32).to_le_bytes());
        }
        out
    }
}

/// Input length must be a multiple of 5.
fn base32hex(data: &[u8]) -> String {
    let block = |c: &[u8]| {
        let v = c.iter().fold(0u64, |v, b| v << 8 | *b as u64);
        (0..8).rev().map(move |i| b"0123456789ABCDEFGHIJKLMNOPQRSTUV"[(v >> (5 * i) & 31) as usize] as char)
    };
    data.chunks(5).flat_map(block).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The well known examples for this strange format.
    #[test]
    fn classic_ids() {
        assert_eq!(classic_server_id(&[b"Notch"]), "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48");
        assert_eq!(classic_server_id(&[b"je", b"b_"]), "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1");
        assert_eq!(classic_server_id(&[b"simon"]), "88e16a1019277b15d58faf0541e11910eb756f6");
    }
    #[test]
    fn classic_exchange() {
        let k = ClassicKeys::get().unwrap();
        let public = rsa::RsaPublicKey::from(&k.private);
        let seal = |d: &[u8]| public.encrypt(&mut rand_core::OsRng, rsa::Pkcs1v15Encrypt, d).unwrap();
        let (secret, id) = k.finish(&seal(&[7; 16]), &seal(b"abcd"), b"abcd").unwrap();
        assert_eq!((secret, id), ([7; 16], classic_server_id(&[&[7; 16], &k.public])));
        assert!(k.finish(&seal(&[7; 16]), &seal(b"abce"), b"abcd").is_err() && k.finish(&seal(&[7; 15]), &[], b"abcd").is_err());
        assert!(k.finish(b"rubbish", &[], b"abcd").is_err());
    }
    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
    /// Values printed by `tools/crosscheck/KeyExchangeCheck.java`, which uses the official classes.
    #[test]
    fn matches_official_client() {
        assert_eq!(gourd_data::PROTOCOL, 779, "regenerate the vectors");
        let x = KeyExchange { secret: StaticSecret::from(std::array::from_fn(|i| i as u8 + 1)), salt: -0x123456789ABCDEF };
        assert_eq!(x.public_key()[..], hex("302a300506032b656e03210007a37cbc142093c8b755dc1b10e86cb426374ad16aa853ed0bdfc0b2b86d1c7c"));
        let client = hex("302a300506032b656e0321008dafcfeeae9045ee9a78d78a99fcf32e7781e441eb073096c342b8e2dcc3b612");
        let mut signature = hex("098cb1fb74fac5b99ed1a2cd71ebd1ef80fef8bd47cefd68cb7860801c049dc6");
        let mut s = x.finish(&client, "Tester", &signature, gourd_data::PROTOCOL).unwrap();
        assert_eq!(s.server_id, "C70S36TRCEQTI8P9FOV5NMSBETJAK4NBVS8NAAPP");
        let text = b"The quick brown fox jumps over the lazy dog";
        let mut got = hex("84bb40b7789648d0ce1b7e8a54a79fceb09198d93cf090bc2d27b232b954017b1931604d8a48a5afa1efca");
        // in two parts, as it would arrive from the network
        let (a, b) = got.split_at_mut(5);
        s.inbound.decrypt(a);
        s.inbound.decrypt(b);
        assert_eq!(got, text);
        let mut sent = text.to_vec();
        s.outbound.encrypt(&mut sent);
        assert_eq!(sent, hex("16a45775f36de82bbed6bbb26ab9a71b8c82ba3b331fb7ee78711d52b7f7127bebe8d92e3eb5714160ec4b"));

        signature[3] ^= 1;
        assert!(x.finish(&client, "Tester", &signature, 779).is_err());
        assert!(x.finish(&client, "Someone", &hex("098cb1fb74fac5b99ed1a2cd71ebd1ef80fef8bd47cefd68cb7860801c049dc6"), 779).is_err());
        // the version of the client is part of it
        signature[3] ^= 1;
        assert!(x.finish(&client, "Tester", &signature, 778).is_err() && x.finish(&client, "Tester", &signature, 779).is_ok());
        let mut weak = client.clone();
        weak[12..].fill(0);
        assert!(x.finish(&weak, "Tester", &signature, 779).is_err());
    }
}
