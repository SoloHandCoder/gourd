//! One region file: 32x32 compressed chunks in 4 KiB sectors.
//!
//! Crash safety: new data always goes to unused sectors, and only [`Region::commit`] points the header at it, after the
//! data has reached the disk. Until then the old version stays intact, and its sectors are not reused.
use crate::ChunkPos;
use anyhow::{Context, Result, bail, ensure};
use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder, ZlibEncoder};
use gourd_data::fast::HashSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SECTOR: usize = 4096;
/// Chunks of this many sectors or more go to a file of their own.
const EXTERNAL: usize = 256;
/// Nothing sane is larger than this; guards against damaged or hostile data.
const MAX_CHUNK: u64 = 256 << 20;
const ZLIB: u8 = 2;

pub struct Region {
    file: File,
    path: PathBuf,
    /// Per chunk: first sector << 8 | count, then the time of the last change.
    header: Box<[u32; 2048]>,
    /// How many chunks use each sector. More than one only in damaged files.
    used: Vec<u8>,
    /// Replaced data, free to use once the header on disk no longer refers to it.
    freed: Vec<u32>,
    /// Chunks whose separate file, if any, is not needed after the next commit.
    obsolete: HashSet<ChunkPos>,
    dirty: bool,
    /// The header names places outside the file: some chunks are lost.
    pub damaged: bool,
}

/// A chunk as found on disk, still compressed.
pub struct Packed {
    method: u8,
    data: Vec<u8>,
}
impl Packed {
    pub fn unpack(&self) -> Result<Vec<u8>> {
        let mut out = vec![];
        let d = &self.data[..];
        match self.method {
            1 => GzDecoder::new(d).take(MAX_CHUNK).read_to_end(&mut out)?,
            ZLIB => ZlibDecoder::new(d).take(MAX_CHUNK).read_to_end(&mut out)?,
            3 => return Ok(self.data.clone()),
            4 => return unpack_lz4(d),
            m => bail!("unknown compression {m}"),
        };
        Ok(out)
    }
    /// The data version, unpacking no more than needed. `None` if there is none.
    pub fn version(&self) -> Option<i64> {
        const KEY: &[u8] = b"\x03\0\x0bDataVersion";
        let d = &self.data[..];
        let mut r: Box<dyn Read> = match self.method {
            1 => Box::new(GzDecoder::new(d)),
            ZLIB => Box::new(ZlibDecoder::new(d)),
            _ => Box::new(std::io::Cursor::new(self.unpack().ok()?)),
        };
        let mut out = vec![];
        loop {
            let old = out.len().saturating_sub(KEY.len() + 4);
            let n = (&mut r).take(8192).read_to_end(&mut out).ok()?;
            if let Some(at) = out[old..].windows(KEY.len() + 4).position(|w| w.starts_with(KEY)) {
                let at = old + at + KEY.len();
                return Some(i32::from_be_bytes(out[at..at + 4].try_into().ok()?) as i64);
            }
            if n == 0 || out.len() as u64 > MAX_CHUNK {
                return None;
            }
        }
    }
}

/// The stream vanilla writes with `region-file-compression=lz4`: blocks with a header of their own, the last one empty.
fn unpack_lz4(mut d: &[u8]) -> Result<Vec<u8>> {
    const HEADER: usize = 21;
    let mut out = vec![];
    loop {
        ensure!(d.len() >= HEADER && d.starts_with(b"LZ4Block"), "bad LZ4 block");
        let (head, rest) = d.split_at(HEADER);
        let number = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
        let (stored, size) = (number(9), number(13));
        if size == 0 {
            return Ok(out);
        }
        ensure!(stored <= rest.len() && (out.len() + size) as u64 <= MAX_CHUNK, "bad LZ4 length");
        let (block, rest) = rest.split_at(stored);
        let end = out.len() + size;
        match head[8] & 0xF0 {
            0x10 => out.extend(block),
            0x20 => lz4_block(block, &mut out, end)?,
            m => bail!("unknown LZ4 method {m}"),
        }
        ensure!(out.len() == end, "bad LZ4 length");
        d = rest;
    }
}
/// Pairs of new bytes and a copy of earlier ones, until the output reaches `end`.
fn lz4_block(mut d: &[u8], out: &mut Vec<u8>, end: usize) -> Result<()> {
    let start = out.len();
    fn byte(d: &mut &[u8]) -> Result<usize> {
        let (b, rest) = d.split_first().context("LZ4 data ends early")?;
        *d = rest;
        Ok(*b as usize)
    }
    let length = |d: &mut &[u8], short: usize| -> Result<usize> {
        let mut n = short;
        while short == 15 {
            let more = byte(d)?;
            n += more;
            if more < 255 {
                break;
            }
        }
        Ok(n)
    };
    while !d.is_empty() {
        let token = byte(&mut d)?;
        let new = length(&mut d, token >> 4)?;
        ensure!(new <= d.len() && out.len() + new <= end, "bad LZ4 data");
        out.extend(&d[..new]);
        d = &d[new..];
        if d.is_empty() {
            break;
        }
        let back = byte(&mut d)? | byte(&mut d)? << 8;
        let n = length(&mut d, token & 15)? + 4;
        ensure!(back > 0 && back <= out.len() - start && out.len() + n <= end, "bad LZ4 data");
        // the copy may reach into itself
        for i in out.len() - back..out.len() - back + n {
            out.push(out[i]);
        }
    }
    Ok(())
}

fn slot((x, z): ChunkPos) -> usize {
    ((z & 31) << 5 | (x & 31)) as usize
}

impl Region {
    /// Opens a region file. `None` if it does not exist and `create` is false.
    pub fn open(path: &Path, create: bool) -> Result<Option<Region>> {
        if create {
            fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        }
        let mut file = match File::options().read(true).write(true).create(create).truncate(false).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| path.display().to_string()),
        };
        let mut raw = vec![];
        (&mut file).take(2 * SECTOR as u64).read_to_end(&mut raw)?;
        raw.resize(2 * SECTOR, 0);
        let mut header = Box::new([0; 2048]);
        header.iter_mut().zip(raw.chunks(4)).for_each(|(h, b)| *h = u32::from_be_bytes(b.try_into().unwrap()));
        // an empty file is one that was just created
        let mut damaged = (1..2 * SECTOR as u64).contains(&file.metadata()?.len());
        let sectors = file.metadata()?.len().div_ceil(SECTOR as u64) as usize;
        let mut used = vec![0u8; sectors.max(2)];
        used[..2].fill(1);
        let mut outside = 0;
        for h in header[..1024].iter_mut().filter(|h| **h != 0) {
            let (start, n) = ((*h >> 8) as usize, (*h & 255) as usize);
            if start < 2 || n == 0 || start >= sectors {
                *h = 0;
                outside += 1;
                continue;
            }
            used.resize(used.len().max(start + n), 0);
            used[start..start + n].iter_mut().for_each(|u| *u = u.saturating_add(1));
        }
        if outside > 0 {
            tracing::warn!("{}: {outside} chunks are missing, their place is outside the file", path.display());
            damaged = true;
        }
        Ok(Some(Region { file, path: path.to_owned(), header, used, freed: vec![], obsolete: HashSet::default(), dirty: false, damaged }))
    }

    /// Positions in the file of the chunks that are there.
    pub fn chunks(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        (0..1024).filter(|i| self.header[*i as usize] != 0).map(|i| (i & 31, i >> 5))
    }

    pub fn external(&self, (x, z): ChunkPos) -> PathBuf {
        self.path.with_file_name(format!("c.{x}.{z}.mcc"))
    }

    /// What the file has at the place of a chunk, whether it makes sense or not.
    pub fn raw(&mut self, pos: ChunkPos) -> Result<Vec<u8>> {
        let h = self.header[slot(pos)];
        let mut b = vec![];
        self.file.seek(SeekFrom::Start((h >> 8) as u64 * SECTOR as u64))?;
        (&mut self.file).take((h & 255) as u64 * SECTOR as u64).read_to_end(&mut b)?;
        Ok(b)
    }
    pub fn read(&mut self, pos: ChunkPos) -> Result<Option<Packed>> {
        if self.header[slot(pos)] == 0 {
            return Ok(None);
        }
        let mut b = self.raw(pos)?;
        ensure!(b.len() > 5, "truncated");
        let len = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
        let method = b[4];
        if method & 128 != 0 {
            let data = fs::read(self.external(pos)).context("separate chunk file")?;
            return Ok(Some(Packed { method: method & 127, data }));
        }
        ensure!(len > 0 && len + 4 <= b.len(), "bad length {len}");
        b.truncate(len + 4);
        b.drain(..5);
        Ok(Some(Packed { method, data: b }))
    }

    /// Compresses data into the form [`Region::write`] takes.
    pub fn pack(data: &[u8]) -> Result<Vec<u8>> {
        let mut out = vec![0, 0, 0, 0, ZLIB];
        ZlibEncoder::new(data, Compression::new(4)).read_to_end(&mut out)?;
        let len = out.len() as u32 - 4;
        out[..4].copy_from_slice(&len.to_be_bytes());
        Ok(out)
    }

    pub fn write(&mut self, pos: ChunkPos, mut packed: Vec<u8>) -> Result<()> {
        if packed.len().div_ceil(SECTOR) >= EXTERNAL {
            replace_file(&self.external(pos), &packed[5..], None)?;
            packed.truncate(5);
            packed[..4].copy_from_slice(&1u32.to_be_bytes());
            packed[4] |= 128;
            self.obsolete.remove(&pos);
        } else if self.header[slot(pos)] != 0 {
            self.obsolete.insert(pos);
        }
        let n = packed.len().div_ceil(SECTOR);
        packed.resize(n * SECTOR, 0);
        let start = self.allocate(n);
        self.file.seek(SeekFrom::Start((start * SECTOR) as u64))?;
        if let Err(e) = self.file.write_all(&packed) {
            self.used[start..start + n].fill(0);
            return Err(e.into());
        }
        self.point(pos, (start << 8 | n) as u32);
        Ok(())
    }
    /// Forgets a chunk.
    pub fn remove(&mut self, pos: ChunkPos) {
        if self.header[slot(pos)] != 0 {
            self.obsolete.insert(pos);
            self.point(pos, 0);
        }
    }
    fn point(&mut self, pos: ChunkPos, to: u32) {
        let i = slot(pos);
        let old = std::mem::replace(&mut self.header[i], to);
        if old != 0 {
            self.freed.push(old);
        }
        self.header[1024 + i] = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
        self.dirty = true;
    }
    /// First gap of `n` sectors.
    fn allocate(&mut self, n: usize) -> usize {
        let mut start = 2;
        for i in 2..self.used.len() {
            if self.used[i] != 0 {
                start = i + 1;
            } else if i + 1 - start == n {
                break;
            }
        }
        self.used.resize(self.used.len().max(start + n), 0);
        self.used[start..start + n].fill(1);
        start
    }

    /// Makes everything written so far permanent.
    pub fn commit(&mut self) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.file.sync_data()?;
        let raw: Vec<u8> = self.header.iter().flat_map(|h| h.to_be_bytes()).collect();
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&raw)?;
        self.file.sync_data()?;
        for h in self.freed.drain(..) {
            let (start, n) = ((h >> 8) as usize, (h & 255) as usize);
            self.used[start..start + n].iter_mut().for_each(|u| *u = u.saturating_sub(1));
        }
        for p in std::mem::take(&mut self.obsolete) {
            let _ = fs::remove_file(self.external(p));
        }
        self.dirty = false;
        Ok(())
    }
}

/// Writes a file so that after a crash either the old or the new content is there. Can keep the old one as a backup.
pub fn replace_file(path: &Path, data: &[u8], backup: Option<&Path>) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let written = File::create(&tmp).and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all()));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp); // a full disk needs the space
        return Err(e.into());
    }
    if let Some(b) = backup
        && path.exists()
    {
        fs::rename(path, b)?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gourd-region-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d.join("r.0.0.mca")
    }
    /// Data that does not compress.
    fn noise(seed: u64, len: usize) -> Vec<u8> {
        let mut s = seed + 1;
        std::iter::repeat_with(|| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 40) as u8
        })
        .take(len)
        .collect()
    }
    fn get(r: &mut Region, p: ChunkPos) -> Option<Vec<u8>> {
        r.read(p).unwrap().map(|p| p.unpack().unwrap())
    }

    #[test]
    fn rewriting_keeps_every_chunk_and_reuses_space() {
        let path = temp("rewrite");
        assert!(Region::open(&path, false).unwrap().is_none());
        let mut r = Region::open(&path, true).unwrap().unwrap();
        let mut want = gourd_data::fast::HashMap::default();
        for round in 0..300u64 {
            let p = ((round * 7 % 13) as i32, (round * 5 % 3) as i32);
            let d = noise(round, (round * 977 % 30000) as usize + 1);
            r.write(p, Region::pack(&d).unwrap()).unwrap();
            want.insert(p, d);
            if round % 9 == 0 {
                r.commit().unwrap();
            }
            if round % 50 == 0 {
                r.commit().unwrap();
                r = Region::open(&path, false).unwrap().unwrap();
            }
        }
        r.commit().unwrap();
        let mut r = Region::open(&path, false).unwrap().unwrap();
        for (p, d) in &want {
            assert_eq!(get(&mut r, *p).as_ref(), Some(d));
        }
        assert_eq!(get(&mut r, (31, 31)), None);
        let ideal: usize = want.values().map(|d| d.len() / SECTOR + 1).sum();
        assert!(fs::metadata(&path).unwrap().len() < (ideal * 3 * SECTOR) as u64);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn crash_before_commit_keeps_the_old_version() {
        let path = temp("crash");
        let mut r = Region::open(&path, true).unwrap().unwrap();
        r.write((1, 1), Region::pack(b"old").unwrap()).unwrap();
        r.commit().unwrap();
        for i in 0..5 {
            r.write((1, 1), Region::pack(&noise(i, 9000)).unwrap()).unwrap();
        }
        drop(r);
        let mut r = Region::open(&path, false).unwrap().unwrap();
        assert_eq!(get(&mut r, (1, 1)).unwrap(), b"old");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn huge_chunks_get_their_own_file() {
        let path = temp("huge");
        let mut r = Region::open(&path, true).unwrap().unwrap();
        let (p, big) = ((-31, 3), noise(1, 1_200_000));
        let external = path.with_file_name("c.-31.3.mcc");
        r.write(p, Region::pack(&big).unwrap()).unwrap();
        r.commit().unwrap();
        assert_eq!(get(&mut r, p).unwrap(), big);
        assert!(external.exists());
        r.write(p, Region::pack(b"small").unwrap()).unwrap();
        r.commit().unwrap();
        assert_eq!(get(&mut r, p).unwrap(), b"small");
        assert!(!external.exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn damaged_header() {
        let path = temp("damaged");
        let mut r = Region::open(&path, true).unwrap().unwrap();
        r.write((0, 0), Region::pack(b"fine").unwrap()).unwrap();
        r.commit().unwrap();
        let mut b = fs::read(&path).unwrap();
        b[4..8].copy_from_slice(&[255, 255, 255, 9]); // far outside
        b[8..12].copy_from_slice(&[0, 0, 0, 1]); // inside the header
        b.copy_within(0..4, 12); // two chunks share data
        fs::write(&path, b).unwrap();
        let mut r = Region::open(&path, false).unwrap().unwrap();
        assert_eq!((get(&mut r, (1, 0)), get(&mut r, (2, 0))), (None, None));
        r.write((3, 0), Region::pack(b"new").unwrap()).unwrap();
        r.commit().unwrap();
        r.write((4, 0), Region::pack(b"more").unwrap()).unwrap();
        assert_eq!(get(&mut r, (0, 0)).unwrap(), b"fine");
        assert_eq!(get(&mut r, (3, 0)).unwrap(), b"new");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn lz4() {
        let block = |method: u8, data: &[u8], size: u32| {
            [b"LZ4Block", &[method][..], &(data.len() as u32).to_le_bytes(), &size.to_le_bytes(), &[0; 4], data].concat()
        };
        // three letters, nine more from three back, then two that end it
        let mut data = block(0x25, &[0x35, b'a', b'b', b'c', 3, 0, 0x20, b'x', b'y'], 14);
        data.extend(block(0x15, b"raw", 3));
        data.extend(block(0x15, b"", 0));
        assert_eq!(Packed { method: 4, data: data.clone() }.unpack().unwrap(), b"abcabcabcabcxyraw");
        for i in 0..data.len() {
            assert!(Packed { method: 4, data: data[..i].to_vec() }.unpack().is_err());
        }
    }
}
