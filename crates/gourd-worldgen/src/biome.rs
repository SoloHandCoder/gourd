//! Which biome is where.
use crate::data::WG;
use crate::noise::Simplex;
use crate::rng::Rng;
use gourd_data::BIOMES;
use serde_json::Value;
use sha2::Digest;
use std::sync::LazyLock;

/// Number of climate axes; the offset is kept apart.
const AXES: usize = 6;
const DEPTH: usize = 4;

/// Finds the biome whose climate ranges are closest to a point.
pub struct Climate {
    spans: Vec<(i64, i64)>,
    /// Rows grouped by their depth range, as depth is all that changes within a column.
    groups: Vec<(u16, Vec<Row>)>,
    pub biomes: Vec<u16>,
}
struct Row {
    spans: [u16; AXES - 1],
    biome: u16,
    offset: i64,
}

fn quantize(v: f32) -> i64 {
    (v * 10000.0) as i64
}
fn distance((lo, hi): (i64, i64), v: i64) -> i64 {
    let above = v - hi + 1;
    let d = if above > 0 { above } else { (lo - v).max(0) };
    d * d
}

impl Climate {
    pub fn new(dim: &str) -> Self {
        let j = &WG["biome_parameters"][dim];
        let float = |v: &Value| quantize(v.as_f64().unwrap() as f32);
        let spans: Vec<(i64, i64)> = j["spans"].as_array().unwrap().iter().map(|s| (float(&s[0]), float(&s[1]))).collect();
        let biomes: Vec<u16> = j["biomes"].as_array().unwrap().iter().map(|b| biome_id(b.as_str().unwrap())).collect();
        let rows: Vec<u16> = j["rows"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u16).collect();
        let mut groups: Vec<(u16, Vec<Row>)> = vec![];
        for r in rows.chunks_exact(AXES + 2) {
            let row = Row { spans: [r[1], r[2], r[3], r[4], r[6]], biome: biomes[r[0] as usize], offset: spans[r[7] as usize].0.pow(2) };
            let depth = r[1 + DEPTH];
            match groups.iter_mut().find(|g| g.0 == depth) {
                Some(g) => g.1.push(row),
                None => groups.push((depth, vec![row])),
            }
        }
        Self { spans, groups, biomes }
    }
    /// Biomes of a column with the climate (temperature, humidity, continents, erosion, weirdness) at several depths.
    pub fn column(&self, climate: [f32; AXES - 1], depths: impl Iterator<Item = f32>, mut out: impl FnMut(u16)) {
        let tables = climate.map(|c| {
            let c = quantize(c);
            self.spans.iter().map(|s| distance(*s, c)).collect::<Vec<_>>()
        });
        let best: Vec<(u16, i64, u16)> = self
            .groups
            .iter()
            .map(|(depth, rows)| {
                let cost = |r: &Row| r.offset + (0..AXES - 1).map(|a| tables[a][r.spans[a] as usize]).sum::<i64>();
                let (d, b) = rows.iter().fold((i64::MAX, 0), |m, r| if cost(r) < m.0 { (cost(r), r.biome) } else { m });
                (*depth, d, b)
            })
            .collect();
        for d in depths {
            let d = quantize(d);
            out(best.iter().map(|b| (b.1 + distance(self.spans[b.0 as usize], d), b.2)).min_by_key(|b| b.0).unwrap().1);
        }
    }
}

pub fn biome_id(name: &str) -> u16 {
    gourd_data::id_of("worldgen/biome", name).unwrap_or_else(|| panic!("unknown biome {name}"))
}

/// Seed that wobbles the borders between 4x4x4 biome cells.
pub fn zoom_seed(seed: i64) -> i64 {
    let h = sha2::Sha256::digest(seed.to_le_bytes());
    i64::from_le_bytes(h[..8].try_into().unwrap())
}
/// Offset of the centre of a biome cell.
pub fn wobble(seed: i64, x: i32, y: i32, z: i32) -> [f64; 3] {
    let next = |s: i64, c: i64| s.wrapping_mul(s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407)).wrapping_add(c);
    let offset = |s: i64| (((s >> 24).rem_euclid(1024)) as f64 / 1024.0 - 0.5) * 0.9;
    let a = [x, y, z, x, y, z].iter().fold(seed, |s, c| next(s, *c as i64));
    let b = next(a, seed);
    [offset(a), offset(b), offset(next(b, seed))]
}

pub struct BiomeInfo {
    pub temperature: f32,
    frozen: bool,
    pub precipitation: bool,
}
static INFO: LazyLock<Vec<BiomeInfo>> = LazyLock::new(|| {
    let get = |n: &&str| {
        let b = &BIOMES[*n];
        BiomeInfo {
            temperature: b["temperature"].as_f64().unwrap_or(0.5) as f32,
            frozen: b["temperature_modifier"] == "frozen",
            precipitation: b["has_precipitation"] == true,
        }
    };
    gourd_data::registry("worldgen/biome").iter().map(get).collect()
});
pub fn info(biome: u16) -> &'static BiomeInfo {
    &INFO[biome as usize]
}

struct Noises {
    temperature: Simplex,
    frozen: [Simplex; 3],
    detail: Simplex,
}
static NOISES: LazyLock<Noises> = LazyLock::new(|| {
    let mut r = Rng::legacy(3456);
    Noises {
        temperature: Simplex::new(&mut Rng::legacy(1234)),
        frozen: std::array::from_fn(|_| Simplex::new(&mut r)),
        detail: Simplex::new(&mut Rng::legacy(2345)),
    }
});
/// The noise behind plant density and flower choices.
pub fn detail_noise(x: f64, z: f64) -> f64 {
    NOISES.detail.get(x, z) as f64
}
/// Temperature including altitude and ocean ice patches.
pub fn temperature(biome: u16, x: i32, y: i32, z: i32, sea: i32) -> f32 {
    let b = info(biome);
    let mut t = b.temperature;
    let at = |f: f64| (x as f64 * f, z as f64 * f);
    if b.frozen {
        let (fx, fz) = at(0.05);
        let [a, b, c] = &NOISES.frozen;
        let large = a.get(fx, fz) * 0.14285715 + b.get(fx * 0.5, fz * 0.5) * 0.2857143 + c.get(fx * 0.25, fz * 0.25) * 0.5714286;
        let (dx, dz) = at(0.2);
        let (sx, sz) = at(0.09);
        if (large * 7.0) as f64 + detail_noise(dx, dz) < 0.3 && detail_noise(sx, sz) < 0.8 {
            t = 0.2;
        }
    }
    let snow = sea + 17;
    if y > snow {
        let v = NOISES.temperature.get((x as f32 / 8.0) as f64, (z as f32 / 8.0) as f64) * 8.0;
        t -= (v + y as f32 - snow as f32) * 0.05 / 40.0;
    }
    t
}
pub fn cold(biome: u16, x: i32, y: i32, z: i32, sea: i32) -> bool {
    temperature(biome, x, y, z, sea) < 0.15
}
