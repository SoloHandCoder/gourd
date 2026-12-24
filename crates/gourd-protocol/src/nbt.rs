//! NBT values with network (nameless root) and file (named root) encodings.
use crate::Reader;
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub enum Nbt {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Nbt>),
    /// Keeps insertion order.
    Compound(Vec<(String, Nbt)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

macro_rules! from {
    ($($t:ty => $v:ident),*) => { $( impl From<$t> for Nbt { fn from(v: $t) -> Self { Nbt::$v(v.into()) } } )* };
}
from!(i8 => Byte, bool => Byte, i16 => Short, i32 => Int, i64 => Long, f32 => Float, f64 => Double,
    String => String, &str => String, Vec<Nbt> => List, Vec<i32> => IntArray, Vec<i64> => LongArray);

impl From<Uuid> for Nbt {
    fn from(u: Uuid) -> Self {
        let u = u.as_u128();
        Nbt::IntArray((0..4).rev().map(|i| (u >> (32 * i)) as i32).collect())
    }
}

/// `compound! { "x" => 1, "name" => "foo" }`
#[macro_export]
macro_rules! compound {
    ($($k:expr => $v:expr),* $(,)?) => { $crate::Nbt::Compound(vec![$(($k.to_string(), $crate::Nbt::from($v))),*]) };
}

impl Nbt {
    pub fn get(&self, key: &str) -> Option<&Nbt> {
        match self {
            Nbt::Compound(c) => c.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Nbt> {
        match self {
            Nbt::Compound(c) => c.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Sets a key on a compound; does nothing on other values.
    pub fn set(&mut self, key: &str, value: impl Into<Nbt>) {
        if let Nbt::Compound(c) = self {
            match c.iter_mut().find(|(k, _)| k == key) {
                Some(e) => e.1 = value.into(),
                None => c.push((key.to_owned(), value.into())),
            }
        }
    }
    pub fn remove(&mut self, key: &str) {
        if let Nbt::Compound(v) = self {
            v.retain(|(k, _)| k != key);
        }
    }
    /// Any numeric value as f64.
    pub fn as_f64(&self) -> Option<f64> {
        Some(match self {
            Nbt::Byte(v) => *v as f64,
            Nbt::Short(v) => *v as f64,
            Nbt::Int(v) => *v as f64,
            Nbt::Long(v) => *v as f64,
            Nbt::Float(v) => *v as f64,
            Nbt::Double(v) => *v,
            _ => return None,
        })
    }
    /// Any integer value as i64.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Nbt::Long(v) => Some(*v),
            _ => self.as_f64().map(|v| v as i64),
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        if let Nbt::String(s) = self { Some(s) } else { None }
    }
    pub fn as_list(&self) -> &[Nbt] {
        if let Nbt::List(l) = self { l } else { &[] }
    }
    /// Entity and account ids are saved as four ints.
    pub fn as_uuid(&self) -> Option<Uuid> {
        let Nbt::IntArray(a) = self else { return None };
        let [a, b, c, d] = a[..].try_into().ok()?;
        Some(Uuid::from_u128([a, b, c, d].iter().fold(0, |u, i: &i32| u << 32 | *i as u32 as u128)))
    }
    // shorthands for `get(key)` + conversion
    pub fn f64(&self, key: &str) -> Option<f64> {
        self.get(key)?.as_f64()
    }
    pub fn i64(&self, key: &str) -> Option<i64> {
        self.get(key)?.as_i64()
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str()
    }

    fn tag(&self) -> u8 {
        match self {
            Nbt::Byte(_) => 1,
            Nbt::Short(_) => 2,
            Nbt::Int(_) => 3,
            Nbt::Long(_) => 4,
            Nbt::Float(_) => 5,
            Nbt::Double(_) => 6,
            Nbt::ByteArray(_) => 7,
            Nbt::String(_) => 8,
            Nbt::List(_) => 9,
            Nbt::Compound(_) => 10,
            Nbt::IntArray(_) => 11,
            Nbt::LongArray(_) => 12,
        }
    }
    fn write_payload(&self, out: &mut Vec<u8>) {
        match self {
            Nbt::Byte(v) => out.push(*v as u8),
            Nbt::Short(v) => out.extend(v.to_be_bytes()),
            Nbt::Int(v) => out.extend(v.to_be_bytes()),
            Nbt::Long(v) => out.extend(v.to_be_bytes()),
            Nbt::Float(v) => out.extend(v.to_be_bytes()),
            Nbt::Double(v) => out.extend(v.to_be_bytes()),
            Nbt::ByteArray(v) => {
                out.extend((v.len() as i32).to_be_bytes());
                out.extend(v);
            }
            Nbt::String(s) => write_str(out, s),
            Nbt::List(l) => {
                // mixed lists are stored as compounds, wrapping odd elements under an empty key
                let tag = l.first().map_or(0, Nbt::tag);
                let mixed = l.iter().any(|e| e.tag() != tag);
                out.push(if mixed { 10 } else { tag });
                out.extend((l.len() as i32).to_be_bytes());
                for e in l {
                    if mixed && e.tag() != 10 {
                        out.push(e.tag());
                        write_str(out, "");
                        e.write_payload(out);
                        out.push(0);
                    } else {
                        e.write_payload(out);
                    }
                }
            }
            Nbt::Compound(c) => {
                for (k, v) in c {
                    out.push(v.tag());
                    write_str(out, k);
                    v.write_payload(out);
                }
                out.push(0);
            }
            Nbt::IntArray(v) => {
                out.extend((v.len() as i32).to_be_bytes());
                v.iter().for_each(|i| out.extend(i.to_be_bytes()));
            }
            Nbt::LongArray(v) => {
                out.extend((v.len() as i32).to_be_bytes());
                v.iter().for_each(|i| out.extend(i.to_be_bytes()));
            }
        }
    }
    /// Network form: type byte and payload, no root name.
    pub fn write_network(&self, out: &mut Vec<u8>) {
        out.push(self.tag());
        self.write_payload(out);
    }
    /// File form: a root compound with an empty name.
    pub fn write_file(&self) -> Vec<u8> {
        let mut out = vec![self.tag(), 0, 0];
        self.write_payload(&mut out);
        out
    }
    pub fn read_network(r: &mut Reader) -> Result<Option<Nbt>> {
        match r.u8()? {
            0 => Ok(None),
            t => read(r, t, 0).map(Some),
        }
    }
    pub fn read_file(data: &[u8]) -> Result<Nbt> {
        let mut r = Reader::new(data);
        let t = r.u8()?;
        read_str(&mut r)?;
        read(&mut r, t, 0)
    }

    /// Converts JSON the way vanilla does: booleans become bytes, whole numbers ints.
    pub fn from_json(v: &Value) -> Nbt {
        match v {
            Value::Null => Nbt::Compound(vec![]),
            Value::Bool(b) => Nbt::from(*b),
            Value::Number(n) => match n.as_i64() {
                Some(i) => i32::try_from(i).map_or(Nbt::Long(i), Nbt::Int),
                None => Nbt::Double(n.as_f64().unwrap_or(0.0)),
            },
            Value::String(s) => Nbt::String(s.clone()),
            Value::Array(a) => Nbt::List(a.iter().map(Nbt::from_json).collect()),
            Value::Object(o) => Nbt::Compound(o.iter().map(|(k, v)| (k.clone(), Nbt::from_json(v))).collect()),
        }
    }
    /// The reverse of `from_json`: bytes 0 and 1 are booleans.
    pub fn to_json(&self) -> Value {
        match self {
            Nbt::Byte(b @ 0..=1) => (*b == 1).into(),
            Nbt::Byte(v) => (*v).into(),
            Nbt::Short(v) => (*v).into(),
            Nbt::Int(v) => (*v).into(),
            Nbt::Long(v) => (*v).into(),
            Nbt::Float(v) => (*v).into(),
            Nbt::Double(v) => (*v).into(),
            Nbt::String(s) => s.as_str().into(),
            Nbt::ByteArray(a) => a.iter().map(|b| *b as i8).collect(),
            Nbt::IntArray(a) => a.iter().copied().collect(),
            Nbt::LongArray(a) => a.iter().copied().collect(),
            Nbt::List(l) => l.iter().map(Nbt::to_json).collect(),
            Nbt::Compound(c) => Value::Object(c.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
        }
    }
}

/// Java's modified UTF-8.
fn write_str(out: &mut Vec<u8>, s: &str) {
    let start = out.len();
    out.extend([0, 0]);
    for c in s.encode_utf16() {
        match c {
            1..=0x7F => out.push(c as u8),
            0 | 0x80..=0x7FF => out.extend([0xC0 | (c >> 6) as u8, 0x80 | (c & 63) as u8]),
            _ => out.extend([0xE0 | (c >> 12) as u8, 0x80 | (c >> 6 & 63) as u8, 0x80 | (c & 63) as u8]),
        }
        if out.len() - start - 2 > 65532 {
            break;
        }
    }
    let n = (out.len() - start - 2) as u16;
    out[start..start + 2].copy_from_slice(&n.to_be_bytes());
}
fn read_str(r: &mut Reader) -> Result<String> {
    let n = r.u16()? as usize;
    let b = r.take(n)?;
    if b.is_ascii() {
        return Ok(String::from_utf8(b.to_vec())?);
    }
    let mut u = vec![];
    let mut i = 0;
    while i < b.len() {
        let at = |k: usize| b.get(i + k).map(|c| (c & 63) as u16).ok_or_else(|| anyhow::anyhow!("bad string"));
        let c = b[i];
        if c < 0x80 {
            u.push(c as u16);
            i += 1;
        } else if c & 0xE0 == 0xC0 {
            u.push(((c & 31) as u16) << 6 | at(1)?);
            i += 2;
        } else {
            u.push(((c & 15) as u16) << 12 | at(1)? << 6 | at(2)?);
            i += 3;
        }
    }
    Ok(String::from_utf16_lossy(&u))
}
fn read(r: &mut Reader, tag: u8, depth: usize) -> Result<Nbt> {
    ensure!(depth < 512, "nbt too deep");
    let count = |r: &mut Reader, size: usize| -> Result<usize> {
        let n = r.i32()?.max(0) as usize;
        ensure!(n.saturating_mul(size) <= r.data.len(), "nbt array too long");
        Ok(n)
    };
    Ok(match tag {
        1 => Nbt::Byte(r.i8()?),
        2 => Nbt::Short(r.i16()?),
        3 => Nbt::Int(r.i32()?),
        4 => Nbt::Long(r.i64()?),
        5 => Nbt::Float(r.f32()?),
        6 => Nbt::Double(r.f64()?),
        7 => {
            let n = count(r, 1)?;
            Nbt::ByteArray(r.take(n)?.to_vec())
        }
        8 => Nbt::String(read_str(r)?),
        9 => {
            let t = r.u8()?;
            let n = count(r, 1)?;
            ensure!(t != 0 || n == 0, "typeless nbt list");
            let mut l = vec![];
            for _ in 0..n {
                let e = read(r, t, depth + 1)?;
                l.push(match e {
                    Nbt::Compound(mut c) if c.len() == 1 && c[0].0.is_empty() => c.remove(0).1,
                    e => e,
                });
            }
            Nbt::List(l)
        }
        10 => {
            let mut c = vec![];
            loop {
                match r.u8()? {
                    0 => break Nbt::Compound(c),
                    t => {
                        let k = read_str(r)?;
                        c.push((k, read(r, t, depth + 1)?));
                    }
                }
            }
        }
        11 => {
            let n = count(r, 4)?;
            Nbt::IntArray((0..n).map(|_| r.i32()).collect::<Result<_>>()?)
        }
        12 => {
            let n = count(r, 8)?;
            Nbt::LongArray((0..n).map(|_| r.i64()).collect::<Result<_>>()?)
        }
        t => bail!("unknown nbt tag {t}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut n = compound! { "a" => 1, "s" => "h\u{0}é😀", "l" => vec![Nbt::Int(1), Nbt::from("x")], "arr" => vec![1i64, -2] };
        n.set("a", 2i64);
        assert_eq!(Nbt::read_file(&n.write_file()).unwrap(), n);
        let mut b = vec![];
        n.write_network(&mut b);
        assert_eq!(Nbt::read_network(&mut Reader::new(&b)).unwrap(), Some(n.clone()));
        assert!(Nbt::read_file(&n.write_file()[..20]).is_err());
        assert_eq!(n.i64("a"), Some(2));
        let id = Uuid::from_u128(0x1234_5678_9ABC_DEF0_0000_0001_FFFF_FFFF);
        assert_eq!(Nbt::from(id), Nbt::IntArray(vec![0x12345678, 0x9ABCDEF0u32 as i32, 1, -1]));
        assert_eq!(Nbt::from(id).as_uuid(), Some(id));
    }
}
