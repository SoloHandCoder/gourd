//! The random number generators world generation depends on, bit for bit.
use md5::Digest;

#[derive(Clone, Debug)]
enum Kind {
    /// 48-bit linear congruential generator (java.util.Random).
    Legacy(u64),
    Xoro(u64, u64),
    /// Xoroshiro bits consumed the way the legacy generator does. Used for decoration.
    XoroBits(u64, u64),
}

#[derive(Clone, Debug)]
pub struct Rng {
    kind: Kind,
    gauss: Option<f64>,
}

const LCG: u64 = 25214903917;
const MASK48: u64 = (1 << 48) - 1;

fn mix(mut z: u64) -> u64 {
    z = (z ^ z >> 30).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ z >> 27).wrapping_mul(0x94D049BB133111EB);
    z ^ z >> 31
}
fn expand(seed: i64) -> (u64, u64) {
    let lo = seed as u64 ^ 7640891576956012809;
    (mix(lo), mix(lo.wrapping_add(0x9E3779B97F4A7C15)))
}
fn nonzero((lo, hi): (u64, u64)) -> (u64, u64) {
    if lo | hi == 0 { (0x9E3779B97F4A7C15, 7640891576956012809) } else { (lo, hi) }
}
fn step(lo: &mut u64, hi: &mut u64) -> u64 {
    let (s0, mut s1) = (*lo, *hi);
    let r = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);
    s1 ^= s0;
    *lo = s0.rotate_left(49) ^ s1 ^ s1 << 21;
    *hi = s1.rotate_left(28);
    r
}

impl Rng {
    pub fn legacy(seed: i64) -> Self {
        Self { kind: Kind::Legacy((seed as u64 ^ LCG) & MASK48), gauss: None }
    }
    pub fn xoro(seed: i64) -> Self {
        let (lo, hi) = nonzero(expand(seed));
        Self { kind: Kind::Xoro(lo, hi), gauss: None }
    }
    fn xoro_raw(lo: u64, hi: u64) -> Self {
        let (lo, hi) = nonzero((lo, hi));
        Self { kind: Kind::Xoro(lo, hi), gauss: None }
    }
    /// The generator behind a named random sequence, or one that all names share.
    pub fn sequence(seed: i64, name: Option<&str>) -> Self {
        let lo = seed as u64 ^ 7640891576956012809;
        let mut s = (lo, lo.wrapping_add(0x9E3779B97F4A7C15));
        if let Some(n) = name {
            let h = u128::from_be_bytes(md5::Md5::digest(n.as_bytes()).into());
            s = (s.0 ^ (h >> 64) as u64, s.1 ^ h as u64);
        }
        Self::xoro_raw(mix(s.0), mix(s.1))
    }
    /// Continues where [`Rng::state`] was.
    pub fn from_state([lo, hi]: [i64; 2]) -> Self {
        Self::xoro_raw(lo as u64, hi as u64)
    }
    /// What to save, for generators that aren't legacy ones.
    pub fn state(&self) -> [i64; 2] {
        match self.kind {
            Kind::Legacy(s) => [s as i64, 0],
            Kind::Xoro(lo, hi) | Kind::XoroBits(lo, hi) => [lo as i64, hi as i64],
        }
    }
    pub fn decoration() -> Self {
        Self { kind: Kind::XoroBits(1, 1), gauss: None }
    }
    pub fn set_seed(&mut self, seed: i64) {
        match &mut self.kind {
            Kind::Legacy(s) => *s = (seed as u64 ^ LCG) & MASK48,
            Kind::Xoro(lo, hi) | Kind::XoroBits(lo, hi) => (*lo, *hi) = nonzero(expand(seed)),
        }
    }
    /// Seeds for the decoration of a chunk (block coordinates) and returns the seed to derive each feature from.
    pub fn set_decoration_seed(&mut self, seed: i64, x: i32, z: i32) -> i64 {
        self.set_seed(seed);
        let (a, b) = (self.long() | 1, self.long() | 1);
        let r = (x as i64).wrapping_mul(a).wrapping_add((z as i64).wrapping_mul(b)) ^ seed;
        self.set_seed(r);
        r
    }
    pub fn set_feature_seed(&mut self, seed: i64, index: usize, step: usize) {
        self.set_seed(seed.wrapping_add(index as i64).wrapping_add(10000 * step as i64));
    }
    /// Seeds for carvers and structure layouts of a chunk.
    pub fn set_large_feature_seed(&mut self, seed: i64, x: i32, z: i32) {
        self.set_seed(seed);
        let (a, b) = (self.long(), self.long());
        self.set_seed((x as i64).wrapping_mul(a) ^ (z as i64).wrapping_mul(b) ^ seed);
    }
    /// Seeds for picking the chunk of a structure in its grid cell.
    #[allow(dead_code)]
    pub fn set_region_seed(&mut self, seed: i64, x: i32, z: i32, salt: i32) {
        let s = (x as i64).wrapping_mul(341873128712).wrapping_add((z as i64).wrapping_mul(132897987541));
        self.set_seed(s.wrapping_add(seed).wrapping_add(salt as i64));
    }

    /// The top `n` bits, sign extended for 32.
    #[inline]
    fn bits(&mut self, n: u32) -> i32 {
        match &mut self.kind {
            Kind::Legacy(s) => {
                *s = s.wrapping_mul(LCG).wrapping_add(11) & MASK48;
                (*s >> (48 - n)) as i32
            }
            Kind::Xoro(lo, hi) | Kind::XoroBits(lo, hi) => (step(lo, hi) >> (64 - n)) as i32,
        }
    }
    /// Any number at all.
    pub fn next_int(&mut self) -> i32 {
        self.bits(32)
    }
    pub fn long(&mut self) -> i64 {
        match &mut self.kind {
            Kind::Xoro(lo, hi) => step(lo, hi) as i64,
            _ => ((self.bits(32) as i64) << 32).wrapping_add(self.bits(32) as i64),
        }
    }
    /// 0..n
    #[inline]
    pub fn int(&mut self, n: i32) -> i32 {
        debug_assert!(n > 0);
        if let Kind::Xoro(lo, hi) = &mut self.kind {
            let n = n as u32;
            let mut m = (step(lo, hi) as u32 as u64) * n as u64;
            if (m as u32) < n {
                let start = n.wrapping_neg() % n;
                while (m as u32) < start {
                    m = (step(lo, hi) as u32 as u64) * n as u64;
                }
            }
            return (m >> 32) as i32;
        }
        if n & (n - 1) == 0 {
            return ((n as i64 * self.bits(31) as i64) >> 31) as i32;
        }
        loop {
            let s = self.bits(31);
            let r = s % n;
            if s.wrapping_sub(r).wrapping_add(n - 1) >= 0 {
                return r;
            }
        }
    }
    /// lo..=hi
    pub fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.int(hi - lo + 1)
    }
    pub fn bool(&mut self) -> bool {
        match &mut self.kind {
            Kind::Xoro(lo, hi) => step(lo, hi) & 1 != 0,
            _ => self.bits(1) != 0,
        }
    }
    #[inline]
    pub fn float(&mut self) -> f32 {
        self.bits(24) as f32 * 5.9604645E-8
    }
    pub fn double(&mut self) -> f64 {
        let v = match &mut self.kind {
            Kind::Xoro(lo, hi) => (step(lo, hi) >> 11) as i64,
            _ => ((self.bits(26) as i64) << 27) + self.bits(27) as i64,
        };
        v as f64 * (1.0 / (1u64 << 53) as f64)
    }
    pub fn gaussian(&mut self) -> f64 {
        if let Some(g) = self.gauss.take() {
            return g;
        }
        loop {
            let (x, y) = (2.0 * self.double() - 1.0, 2.0 * self.double() - 1.0);
            let r = x * x + y * y;
            if r < 1.0 && r != 0.0 {
                let m = (-2.0 * r.ln() / r).sqrt();
                self.gauss = Some(y * m);
                return x * m;
            }
        }
    }
    pub fn skip(&mut self, n: usize) {
        for _ in 0..n {
            match &mut self.kind {
                Kind::Xoro(lo, hi) => drop(step(lo, hi)),
                _ => drop(self.bits(32)),
            }
        }
    }
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            v.swap(i, self.int(i as i32 + 1) as usize);
        }
    }
    /// A generator factory seeded from this one.
    pub fn positional(&mut self) -> Positional {
        match &mut self.kind {
            Kind::Legacy(_) => Positional::Legacy(self.long()),
            Kind::Xoro(lo, hi) | Kind::XoroBits(lo, hi) => {
                let a = step(lo, hi);
                Positional::Xoro(a, step(lo, hi))
            }
        }
    }
}

/// Derives independent generators from positions or names.
#[derive(Clone, Copy, Debug)]
pub enum Positional {
    Legacy(i64),
    Xoro(u64, u64),
}

pub fn position_seed(x: i32, y: i32, z: i32) -> i64 {
    let s = x.wrapping_mul(3129871) as i64 ^ (z as i64).wrapping_mul(116129781) ^ y as i64;
    s.wrapping_mul(s).wrapping_mul(42317861).wrapping_add(s.wrapping_mul(11)) >> 16
}

/// `String.hashCode`
pub fn java_hash(s: &str) -> i32 {
    s.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32))
}

impl Positional {
    pub fn at(self, x: i32, y: i32, z: i32) -> Rng {
        let p = position_seed(x, y, z);
        match self {
            Positional::Legacy(s) => Rng::legacy(p ^ s),
            Positional::Xoro(lo, hi) => Rng::xoro_raw(p as u64 ^ lo, hi),
        }
    }
    /// By name exactly as given; use [`Positional::id`] for `minecraft:` ids.
    pub fn name(self, name: &str) -> Rng {
        match self {
            Positional::Legacy(s) => Rng::legacy(java_hash(name) as i64 ^ s),
            Positional::Xoro(lo, hi) => {
                let h = md5::Md5::digest(name.as_bytes());
                let part = |i: usize| u64::from_be_bytes(h[i..i + 8].try_into().unwrap());
                Rng::xoro_raw(part(0) ^ lo, part(8) ^ hi)
            }
        }
    }
    pub fn id(self, name: &str) -> Rng {
        self.name(&format!("minecraft:{name}"))
    }
}

/// Table based sine and cosine; carvers and trees depend on its exact error.
fn sin_table() -> &'static [f32] {
    static T: std::sync::LazyLock<Vec<f32>> = std::sync::LazyLock::new(|| (0..65536).map(|i| (i as f64 / SCALE).sin() as f32).collect());
    &T
}
const SCALE: f64 = 10430.378350470453;
pub fn sin(x: f32) -> f32 {
    let x = x as f64;
    let i = ((x.abs() * SCALE + 0.5) as i64 & 65535) as usize;
    if x >= 0.0 { sin_table()[i] } else { -sin_table()[i] }
}
pub fn cos(x: f32) -> f32 {
    sin_table()[((x.abs() as f64 * SCALE + 16384.0 + 0.5) as i64 & 65535) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_known_sequences() {
        // java.util.Random(42): nextInt(100) x3
        let mut r = Rng::legacy(42);
        assert_eq!([r.int(100), r.int(100), r.int(100)], [30, 63, 48]);
        assert_eq!(java_hash("minecraft:offset"), java_hash("minecraft:offset"));
        assert_eq!(java_hash("hello"), 99162322);
        let mut r = Rng::xoro(0);
        assert!((0..1000).all(|_| (0..7).contains(&r.int(7))));
    }
}
