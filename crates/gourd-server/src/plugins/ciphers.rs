//! Ciphers for plugins. In wasm they would have to do without the processor's help and be many times slower.
use aes_gcm::aead::{Aead, KeyInit, Payload};
use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};

const BAD_KEY: &str = "an AES key has 16 or 32 bytes";

pub fn gcm(encrypt: bool, key: &[u8], nonce: [u8; 12], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>, String> {
    fn run<C: Aead + KeyInit>(encrypt: bool, key: &[u8], nonce: &aes_gcm::aead::Nonce<C>, p: Payload) -> Result<Vec<u8>, String> {
        let c = C::new_from_slice(key).map_err(|_| BAD_KEY)?;
        if encrypt { c.encrypt(nonce, p) } else { c.decrypt(nonce, p) }.map_err(|_| "this was encrypted with another key, or changed".into())
    }
    let p = Payload { msg, aad };
    match key.len() {
        16 => run::<aes_gcm::Aes128Gcm>(encrypt, key, &nonce.into(), p),
        _ => run::<aes_gcm::Aes256Gcm>(encrypt, key, &nonce.into(), p),
    }
}

pub fn ctr(key: &[u8], counter: [u8; 16], offset: u64, data: &[u8]) -> Result<Vec<u8>, String> {
    fn run<C: KeyIvInit + StreamCipher + StreamCipherSeek>(key: &[u8], iv: &[u8], offset: u64, data: &[u8]) -> Result<Vec<u8>, String> {
        let mut c = C::new_from_slices(key, iv).map_err(|_| BAD_KEY)?;
        let mut out = data.to_vec();
        c.try_seek(offset).and_then(|_| c.try_apply_keystream(&mut out)).map_err(|_| "too far into the stream")?;
        Ok(out)
    }
    match key.len() {
        16 => run::<ctr::Ctr128BE<aes::Aes128>>(key, &counter, offset, data),
        _ => run::<ctr::Ctr128BE<aes::Aes256>>(key, &counter, offset, data),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_answers() {
        // from the GCM specification: test cases 2 and 14
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(&gcm(true, &[0; 16], [0; 12], b"", &[0; 16]).unwrap()), "0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf");
        let long = gcm(true, &[0; 32], [0; 12], b"", &[0; 16]).unwrap();
        assert_eq!(hex(&long), "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919");
        assert_eq!(gcm(false, &[0; 32], [0; 12], b"", &long).unwrap(), [0; 16]);
        assert!(gcm(false, &[0; 32], [0; 12], b"x", &long).is_err() && gcm(true, &[0; 5], [0; 12], b"", b"").is_err());
        // GCM is CTR that starts at 2 behind the nonce
        let mut counter = [0; 16];
        counter[15] = 2;
        assert_eq!(ctr(&[0; 32], counter, 0, &[0; 16]).unwrap(), long[..16]);
        assert_eq!(ctr(&[0; 32], counter, 5, &[0; 11]).unwrap(), long[5..16]);
        assert!(ctr(&[0; 3], counter, 0, b"").is_err());
    }
}
