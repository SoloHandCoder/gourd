//! The way Minecraft writes numbers and texts in packets.
use crate::Result;

/// Reads the content of a packet or payload from the front. Every function fails with `?` when there is too little left.
/// ```
/// # use gourd_plugin::*;
/// # fn main() -> Result {
/// let bytes = PacketWriter::new().varint(300).string("hi").finish();
/// let mut r = PacketReader::new(&bytes);
/// assert_eq!((r.varint()?, r.string()?), (300, "hi"));
/// # Ok(()) }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct PacketReader<'a>(&'a [u8]);
macro_rules! numbers {
    ($($t:ident)*) => {
        impl PacketReader<'_> {
            $(pub fn $t(&mut self) -> Result<$t> {
                Ok($t::from_be_bytes(self.take(size_of::<$t>())?.try_into()?))
            })*
        }
        impl PacketWriter {
            $(pub fn $t(self, v: $t) -> Self {
                self.bytes(&v.to_be_bytes())
            })*
        }
    };
}
numbers!(u8 i8 u16 i16 i32 u32 i64 u64 f32 f64 u128);
impl<'a> PacketReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(data)
    }
    /// What wasn't read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.0
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or("the packet is too short")?;
        self.0 = b;
        Ok(a)
    }
    pub fn varint(&mut self) -> Result<i32> {
        Ok(self.var(5)? as i32)
    }
    pub fn varlong(&mut self) -> Result<i64> {
        Ok(self.var(10)? as i64)
    }
    fn var(&mut self, max: u32) -> Result<u64> {
        let mut v = 0;
        for i in 0..max {
            let b = self.u8()?;
            v |= ((b & 127) as u64).wrapping_shl(7 * i);
            if b < 128 {
                return Ok(v);
            }
        }
        Err("a number in the packet is too long".into())
    }
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }
    /// Length, then text.
    pub fn string(&mut self) -> Result<&'a str> {
        Ok(std::str::from_utf8(self.byte_array()?)?)
    }
    /// Length, then bytes.
    pub fn byte_array(&mut self) -> Result<&'a [u8]> {
        let n = self.varint()?;
        self.take(usize::try_from(n)?)
    }
    pub fn uuid(&mut self) -> Result<u128> {
        self.u128()
    }
}

/// The number of a packet in the server's own version: `packet_id("play_s2c", "keep_alive")`. The first part is the state
/// (`handshake`, `status`, `login`, `configuration`, `play`), and `s2c` for packets to the client or `c2s` for those from it.
///
/// Numbers change with every version of Minecraft, names rarely. An unknown name stops the plugin, so look all of them up when
/// it starts, and not again for every packet. `registry("packet/play_s2c")` lists the names.
#[track_caller]
pub fn packet_id(state: &str, name: &str) -> i32 {
    let all = crate::registry(&format!("packet/{state}"));
    let at = std::panic::Location::caller();
    all.iter().position(|n| n == name).unwrap_or_else(|| panic!("{at}: this version has no packet {name} in {state}")) as i32
}

/// Builds the content of a packet or payload. See [`PacketReader`].
#[derive(Clone, Debug, Default)]
pub struct PacketWriter(Vec<u8>);
impl PacketWriter {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn finish(self) -> Vec<u8> {
        self.0
    }
    /// As they are, without a length.
    pub fn bytes(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
    pub fn varint(self, v: i32) -> Self {
        self.var(v as u32 as u64)
    }
    pub fn varlong(self, v: i64) -> Self {
        self.var(v as u64)
    }
    fn var(mut self, mut v: u64) -> Self {
        while v > 127 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
        self
    }
    pub fn bool(self, v: bool) -> Self {
        self.u8(v as u8)
    }
    pub fn string(self, s: &str) -> Self {
        self.byte_array(s.as_bytes())
    }
    pub fn byte_array(self, b: &[u8]) -> Self {
        self.varint(b.len() as i32).bytes(b)
    }
    pub fn uuid(self, id: u128) -> Self {
        self.u128(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_come_back() {
        for v in [0, 1, 127, 128, 25565, i32::MAX, -1, i32::MIN] {
            let b = PacketWriter::new().varint(v).varlong(v as i64).finish();
            let mut r = PacketReader::new(&b);
            assert_eq!((r.varint().unwrap(), r.varlong().unwrap(), r.rest().len()), (v, v as i64, 0));
        }
        assert_eq!(PacketWriter::new().varint(-1).finish(), [255, 255, 255, 255, 15]);
        assert!(PacketReader::new(&[255; 20]).varint().is_err() && PacketReader::new(&[255]).varint().is_err());
        assert!(PacketReader::new(&[5, b'a']).string().is_err() && PacketReader::new(&[255, 255, 255, 255, 15]).string().is_err());
        assert_eq!(PacketWriter::new().i16(-2).f32(1.0).bool(true).finish(), [255, 254, 63, 128, 0, 0, 1]);
    }
}
