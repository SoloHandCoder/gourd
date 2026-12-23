//! Packet framing: length prefix and optional zlib compression.
use crate::Reader;
use crate::buf::write_varint;
use anyhow::{Result, ensure};
use bytes::Bytes;
use flate2::{Compression, bufread::ZlibDecoder, write::ZlibEncoder};
use std::io::{Read, Write};

pub const MAX_PACKET: usize = 2_097_151;

/// Encodes a packet body (id + fields) into a frame. `threshold` is `None` before compression is enabled.
pub fn encode(body: &[u8], threshold: Option<usize>, out: &mut Vec<u8>) {
    let Some(t) = threshold else {
        write_varint(out, body.len() as i32);
        out.extend(body);
        return;
    };
    let mut inner = Vec::with_capacity(body.len().min(4096) + 5);
    if body.len() < t {
        inner.push(0);
        inner.extend(body);
    } else {
        write_varint(&mut inner, body.len() as i32);
        let mut z = ZlibEncoder::new(inner, Compression::new(4));
        z.write_all(body).unwrap();
        inner = z.finish().unwrap();
    }
    write_varint(out, inner.len() as i32);
    out.extend(inner);
}

/// Takes one frame off the front of `buf` and returns the packet body, or `None` if more data is needed.
pub fn decode(buf: &mut bytes::BytesMut, compressed: bool) -> Result<Option<Bytes>> {
    let mut n = 0usize;
    let mut used = 0;
    loop {
        let Some(&b) = buf.get(used) else { return Ok(None) };
        n |= ((b & 127) as usize) << (7 * used);
        used += 1;
        if b & 128 == 0 {
            break;
        }
        ensure!(used < 3, "frame length too long");
    }
    if buf.len() < used + n {
        return Ok(None);
    }
    let frame = buf.split_to(used + n).freeze().slice(used..);
    if !compressed {
        return Ok(Some(frame));
    }
    let mut r = Reader::new(&frame);
    let size = r.len(8_388_608)?;
    if size == 0 {
        return Ok(Some(frame.slice(frame.len() - r.data.len()..)));
    }
    let mut out = Vec::with_capacity(size);
    ZlibDecoder::new(r.data).take(size as u64 + 1).read_to_end(&mut out)?;
    ensure!(out.len() == size, "bad uncompressed size");
    Ok(Some(out.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for (len, t) in [(10, None), (10, Some(256)), (5000, Some(256)), (5000, None)] {
            let body: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut out = vec![];
            encode(&body, t, &mut out);
            let mut b = bytes::BytesMut::from(&out[..out.len() - 1]);
            assert!(decode(&mut b, t.is_some()).unwrap().is_none());
            b.extend_from_slice(&out[out.len() - 1..]);
            assert_eq!(decode(&mut b, t.is_some()).unwrap().unwrap(), body);
            assert!(b.is_empty());
        }
    }
}
