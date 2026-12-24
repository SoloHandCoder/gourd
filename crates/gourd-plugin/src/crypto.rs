//! Things that need the processor's help to be fast, or the system's to be safe.
use crate::Result;
use crate::rt::io;
use gourd_plugin_types::Io;

/// Bytes nobody can guess, for keys and secrets. ([`random`](crate::random) is faster, but could be guessed.)
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let b = io(&Io::Random(N as u32)).unwrap_or_default();
    b.try_into().unwrap_or_else(|_| panic!("no random bytes; is this called outside of the plugin?"))
}
/// AES in GCM mode, with a key of 16 or 32 bytes. The 16 bytes that prove it wasn't changed are at the end. `extra` is not
/// encrypted, but can't be changed either. Never use a nonce twice with the same key.
pub fn aes_gcm_encrypt(key: &[u8], nonce: [u8; 12], extra: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    Ok(io(&Io::AesGcm { encrypt: true, key, nonce, extra, data })?)
}
/// Fails if the key is wrong or something was changed.
pub fn aes_gcm_decrypt(key: &[u8], nonce: [u8; 12], extra: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    Ok(io(&Io::AesGcm { encrypt: false, key, nonce, extra, data })?)
}
/// AES in CTR mode, with a key of 16 or 32 bytes; the same function encrypts and decrypts. `counter` is what the stream
/// starts with, and `offset` how many bytes of it were used before.
pub fn aes_ctr(key: &[u8], counter: [u8; 16], offset: u64, data: &[u8]) -> Result<Vec<u8>> {
    Ok(io(&Io::AesCtr { key, counter, offset, data })?)
}
