use crate::{Nbt, Text};
use anyhow::{Result, bail, ensure};
use bytes::Bytes;
use uuid::Uuid;

/// Reads packet fields in order.
#[derive(Clone)]
pub struct Reader<'a> {
    pub data: &'a [u8],
}

macro_rules! num {
    ($($name:ident $ty:ty),*) => { $(
        pub fn $name(&mut self) -> Result<$ty> {
            Ok(<$ty>::from_be_bytes(self.take(size_of::<$ty>())?.try_into().unwrap()))
        }
    )* };
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(self.data.len() >= n, "packet too short");
        let (a, b) = self.data.split_at(n);
        self.data = b;
        Ok(a)
    }
    num!(u8 u8, i8 i8, u16 u16, i16 i16, i32 i32, u32 u32, i64 i64, u64 u64, f32 f32, f64 f64, u128 u128);
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }
    pub fn varint(&mut self) -> Result<i32> {
        let mut v = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            v |= ((b & 127) as u32) << (7 * i);
            if b & 128 == 0 {
                return Ok(v as i32);
            }
        }
        bail!("varint too long")
    }
    pub fn varlong(&mut self) -> Result<i64> {
        let mut v = 0u64;
        for i in 0..10 {
            let b = self.u8()?;
            v |= ((b & 127) as u64) << (7 * i);
            if b & 128 == 0 {
                return Ok(v as i64);
            }
        }
        bail!("varlong too long")
    }
    /// A length or count: a non-negative varint of at most `max`.
    pub fn len(&mut self, max: usize) -> Result<usize> {
        let n = self.varint()?;
        ensure!(n >= 0 && n as usize <= max, "length {n} out of range");
        Ok(n as usize)
    }
    /// A string of at most `max` UTF-16 units.
    pub fn string(&mut self, max: usize) -> Result<&'a str> {
        let n = self.len(max * 3)?;
        let s = std::str::from_utf8(self.take(n)?)?;
        ensure!(s.encode_utf16().count() <= max, "string too long");
        Ok(s)
    }
    pub fn uuid(&mut self) -> Result<Uuid> {
        Ok(Uuid::from_u128(self.u128()?))
    }
    /// Packed block position.
    pub fn pos(&mut self) -> Result<(i32, i32, i32)> {
        let v = self.i64()?;
        Ok(((v >> 38) as i32, (v << 52 >> 52) as i32, (v << 26 >> 38) as i32))
    }
    pub fn option<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        if self.bool()? { f(self).map(Some) } else { Ok(None) }
    }
    pub fn byte_array(&mut self, max: usize) -> Result<&'a [u8]> {
        let n = self.len(max)?;
        self.take(n)
    }
    /// Low precision vector (velocities, interaction points).
    pub fn lp_vec3(&mut self) -> Result<[f64; 3]> {
        let lo = self.u8()? as u64;
        if lo == 0 {
            return Ok([0.0; 3]);
        }
        let v = lo | (self.u8()? as u64) << 8 | (self.u32()? as u64) << 16;
        let mut scale = lo & 3;
        if lo & 4 != 0 {
            scale |= (self.varint()? as u32 as u64) << 2;
        }
        let f = |o: u32| (((v >> o & 32767) as f64).min(32766.0) * 2.0 / 32766.0 - 1.0) * scale as f64;
        Ok([f(3), f(18), f(33)])
    }
}

/// Builds an outgoing packet: `Packet::new(id).varint(3).string("hi")`.
#[derive(Clone, Debug, Default)]
pub struct Packet {
    pub buf: Vec<u8>,
}

macro_rules! put {
    ($($name:ident $ty:ty),*) => { $(
        pub fn $name(mut self, v: $ty) -> Self { self.buf.extend(v.to_be_bytes()); self }
    )* };
}

impl Packet {
    pub fn new(id: i32) -> Self {
        Self::default().varint(id)
    }
    /// A buffer without packet id, for nested data.
    pub fn raw() -> Self {
        Self::default()
    }
    put!(u8 u8, i8 i8, u16 u16, i16 i16, i32 i32, u32 u32, i64 i64, u64 u64, f32 f32, f64 f64, u128 u128);
    pub fn bool(self, v: bool) -> Self {
        self.u8(v as u8)
    }
    pub fn varint(mut self, v: i32) -> Self {
        write_varint(&mut self.buf, v);
        self
    }
    pub fn varlong(mut self, v: i64) -> Self {
        let mut v = v as u64;
        while v > 127 {
            self.buf.push(v as u8 | 128);
            v >>= 7;
        }
        self.buf.push(v as u8);
        self
    }
    pub fn string(self, s: &str) -> Self {
        self.byte_array(s.as_bytes())
    }
    pub fn bytes(mut self, b: &[u8]) -> Self {
        self.buf.extend(b);
        self
    }
    /// Length-prefixed bytes.
    pub fn byte_array(self, b: &[u8]) -> Self {
        self.varint(b.len() as i32).bytes(b)
    }
    pub fn uuid(self, u: Uuid) -> Self {
        self.bytes(u.as_bytes())
    }
    pub fn pos(self, (x, y, z): (i32, i32, i32)) -> Self {
        self.i64((x as i64 & 0x3FFFFFF) << 38 | (z as i64 & 0x3FFFFFF) << 12 | (y as i64 & 0xFFF))
    }
    pub fn text(self, t: &Text) -> Self {
        self.nbt(&t.to_nbt())
    }
    /// Network NBT (no root name).
    pub fn nbt(mut self, n: &Nbt) -> Self {
        n.write_network(&mut self.buf);
        self
    }
    /// Angle in degrees as 1/256 turns.
    pub fn angle(self, deg: f32) -> Self {
        self.u8((deg * 256.0 / 360.0).floor() as i32 as u8)
    }
    pub fn option<T>(self, v: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match v {
            Some(v) => f(self.bool(true), v),
            None => self.bool(false),
        }
    }
    pub fn list<T>(self, items: impl ExactSizeIterator<Item = T>, mut f: impl FnMut(Self, T) -> Self) -> Self {
        let mut p = self.varint(items.len() as i32);
        for i in items {
            p = f(p, i);
        }
        p
    }
    pub fn lp_vec3(self, v: [f64; 3]) -> Self {
        let v = v.map(|c| if c.is_nan() { 0.0 } else { c.clamp(-1.7179869183E10, 1.7179869183E10) });
        let max = v.iter().fold(0.0f64, |a, b| a.max(b.abs()));
        if max < 3.051944088384301E-5 {
            return self.u8(0);
        }
        let scale = max.ceil() as u64;
        let partial = scale & 3 != scale;
        let pack = |c: f64| ((c / scale as f64 * 0.5 + 0.5) * 32766.0).round() as u64;
        let bits = if partial { scale & 3 | 4 } else { scale } | pack(v[0]) << 3 | pack(v[1]) << 18 | pack(v[2]) << 33;
        let p = self.u8(bits as u8).u8((bits >> 8) as u8).u32((bits >> 16) as u32);
        if partial { p.varint((scale >> 2) as i32) } else { p }
    }
    pub fn build(self) -> Bytes {
        self.buf.into()
    }
}

pub fn write_varint(out: &mut Vec<u8>, v: i32) {
    let mut v = v as u32;
    while v > 127 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let p = Packet::raw().varint(-1).varint(300).varlong(-5).pos((-3, -64, 30_000_000)).string("hé").lp_vec3([0.5, -3.2, 9.0]);
        let mut r = Reader::new(&p.buf);
        assert_eq!(r.varint().unwrap(), -1);
        assert_eq!(r.varint().unwrap(), 300);
        assert_eq!(r.varlong().unwrap(), -5);
        assert_eq!(r.pos().unwrap(), (-3, -64, 30_000_000));
        assert_eq!(r.string(16).unwrap(), "hé");
        let v = r.lp_vec3().unwrap();
        assert!((v[0] - 0.5).abs() < 1e-3 && (v[1] + 3.2).abs() < 1e-3 && (v[2] - 9.0).abs() < 1e-3);
        assert!(r.data.is_empty() && r.u8().is_err());
    }
}
