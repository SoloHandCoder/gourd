//! Reads zip files: data packs, and the jar of the official server.
use anyhow::{Context, Result, bail};
use std::io::Read;

/// Names and contents of the files that are wanted.
pub fn unzip(zip: &[u8], wanted: impl Fn(&str) -> bool) -> Result<Vec<(String, Vec<u8>)>> {
    /// Unpacked size at which a file is cut off.
    const LARGEST: u64 = 64 << 20;
    let number = |at: usize, n: usize| -> Result<usize> {
        let b = zip.get(at..at + n).context("cut off")?;
        Ok(b.iter().rev().fold(0, |v, b| v << 8 | *b as usize))
    };
    let end = zip.windows(4).rposition(|w| w == b"PK\x05\x06").context("not a zip file")?;
    let (count, mut at) = (number(end + 10, 2)?, number(end + 16, 4)?);
    let mut out = vec![];
    for _ in 0..count {
        if zip.get(at..at + 4) != Some(b"PK\x01\x02") {
            bail!("broken directory");
        }
        let (method, size, name_len) = (number(at + 10, 2)?, number(at + 20, 4)?, number(at + 28, 2)?);
        let (skip, local) = (number(at + 30, 2)? + number(at + 32, 2)?, number(at + 42, 4)?);
        let name = String::from_utf8_lossy(zip.get(at + 46..at + 46 + name_len).context("cut off")?).into_owned();
        at += 46 + name_len + skip;
        if !wanted(&name) || name.ends_with('/') {
            continue;
        }
        let start = local + 30 + number(local + 26, 2)? + number(local + 28, 2)?;
        let packed = zip.get(start..start + size).context("cut off")?;
        let mut bytes = vec![];
        match method {
            0 => bytes.extend(packed),
            8 => drop(flate2::read::DeflateDecoder::new(packed).take(LARGEST).read_to_end(&mut bytes)?),
            m => bail!("{name} uses the unsupported compression {m}"),
        }
        out.push((name, bytes));
    }
    Ok(out)
}
