//! Gradient noise in the variants the terrain uses.
use crate::density::Vol;
use crate::rng::Rng;
use gourd_data::fast::floor;
use serde_json::Value;

const GRAD: [[f32; 3]; 16] = [
    [1., 1., 0.],
    [-1., 1., 0.],
    [1., -1., 0.],
    [-1., -1., 0.],
    [1., 0., 1.],
    [-1., 0., 1.],
    [1., 0., -1.],
    [-1., 0., -1.],
    [0., 1., 1.],
    [0., -1., 1.],
    [0., 1., -1.],
    [0., -1., -1.],
    [1., 1., 0.],
    [0., -1., 1.],
    [-1., 1., 0.],
    [0., -1., -1.],
];

#[inline(always)]
fn lerp(a: f32, x: f32, y: f32) -> f32 {
    x + a * (y - x)
}
#[inline(always)]
fn fade(x: f32) -> f32 {
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}
/// Keeps coordinates in a range where doubles stay precise.
#[inline(always)]
fn wrap(x: f64) -> f64 {
    if x.abs() < 16777215.0 { x } else { x - (x / 33554432.0 + 0.5).floor() * 33554432.0 }
}

struct Table {
    perm: [u8; 256],
    off: [f64; 3],
}
impl Table {
    fn new(r: &mut Rng, scale: f64) -> Self {
        let off = [r.double() * scale, r.double() * scale, r.double() * scale];
        let mut perm: [u8; 256] = std::array::from_fn(|i| i as u8);
        for i in 0..256 {
            perm.swap(i, i + r.int(256 - i as i32) as usize);
        }
        Self { perm, off }
    }
    #[inline(always)]
    fn p(&self, i: i32) -> i32 {
        self.perm[(i & 255) as usize] as i32
    }
}

pub struct Perlin {
    t: Table,
    /// Vertical smear step of the old terrain noise, 0 for plain Perlin noise.
    smear: f64,
}

/// Gradients around a cell with the x and z part already applied.
#[derive(Default, Clone, Copy)]
struct Corners {
    d: [f32; 8],
    gy: [f32; 8],
}

impl Perlin {
    pub fn new(r: &mut Rng) -> Self {
        Self { t: Table::new(r, 256.0), smear: 0.0 }
    }
    #[inline(always)]
    fn corners(&self, x0: i32, x1: i32, y: i32, z: i32, rx: f32, rz: f32) -> Corners {
        let t = &self.t;
        let mut c = Corners::default();
        // bit 0: x, bit 1: y, bit 2: z
        let xy = [t.p(x0 + y), t.p(x1 + y), t.p(x0 + y + 1), t.p(x1 + y + 1)];
        for i in 0..8 {
            let g = &GRAD[(t.p(xy[i & 3] + z + (i as i32 >> 2)) & 15) as usize];
            c.d[i] = g[0] * (rx - (i & 1) as f32) + g[2] * (rz - (i >> 2) as f32);
            c.gy[i] = g[1];
        }
        c
    }
    #[inline(always)]
    fn blend(c: &Corners, ax: f32, ay: f32, az: f32, ry: f32) -> f32 {
        let (d, g) = (&c.d, &c.gy);
        let y1 = ry - 1.0;
        lerp(
            az,
            lerp(ay, lerp(ax, d[0] + g[0] * ry, d[1] + g[1] * ry), lerp(ax, d[2] + g[2] * y1, d[3] + g[3] * y1)),
            lerp(ay, lerp(ax, d[4] + g[4] * ry, d[5] + g[5] * ry), lerp(ax, d[6] + g[6] * y1, d[7] + g[7] * y1)),
        )
    }
    #[inline(always)]
    fn smeared(&self, original: f64, ry: f64) -> f32 {
        if self.smear == 0.0 {
            return ry as f32;
        }
        let limit = if original >= 0.0 && original < ry { original } else { ry };
        (ry - floor(limit / self.smear + 1.0E-7f32 as f64) as f64 * self.smear) as f32
    }
    pub fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let [ox, oy, oz] = self.t.off;
        let (px, py, pz) = (wrap(x) + ox, wrap(y) + oy, wrap(z) + oz);
        let (fx, fy, fz) = (floor(px) as f64, floor(py) as f64, floor(pz) as f64);
        let (rx, ry, rz) = ((px - fx) as f32, py - fy, (pz - fz) as f32);
        let ix = fx as i32;
        let c = self.corners(self.t.p(ix), self.t.p(ix + 1), fy as i32, fz as i32, rx, rz);
        Self::blend(&c, fade(rx), fade(ry as f32), fade(rz), self.smeared(y, ry))
    }
    fn add(&self, out: &mut [f32], v: &Vol, xz: f64, ys: f64, amp: f32) {
        let [ox, oy, oz] = self.t.off;
        let mut rows = out.chunks_exact_mut(v.size[1]);
        // the y axis is the same for every column
        let ys: Vec<(i32, f32, f32)> = (0..v.size[1])
            .map(|i| {
                let orig = v.y(i) as f64 * ys;
                let y = wrap(orig) + oy;
                let f = floor(y) as f64;
                (f as i32, fade((y - f) as f32), self.smeared(orig, y - f))
            })
            .collect();
        for x in 0..v.size[0] {
            let px = wrap(v.x(x) as f64 * xz) + ox;
            let fx = floor(px) as f64;
            let rx = (px - fx) as f32;
            let (x0, x1, ax) = (self.t.p(fx as i32), self.t.p(fx as i32 + 1), fade(rx));
            for z in 0..v.size[2] {
                let pz = wrap(v.z(z) as f64 * xz) + oz;
                let fz = floor(pz) as f64;
                let rz = (pz - fz) as f32;
                let az = fade(rz);
                let mut row = rows.next().unwrap();
                for run in ys.chunk_by(|a, b| a.0 == b.0) {
                    let c = self.corners(x0, x1, run[0].0, fz as i32, rx, rz);
                    let (now, rest) = row.split_at_mut(run.len());
                    for (o, &(_, ay, ry)) in now.iter_mut().zip(run) {
                        *o += amp * Self::blend(&c, ax, ay, az, ry);
                    }
                    row = rest;
                }
            }
        }
    }
}

/// A sum of octaves.
#[derive(Default)]
pub struct Stack {
    layers: Vec<(Perlin, f64, f32)>,
}

impl std::fmt::Debug for Stack {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Stack({})", self.layers.len())
    }
}

impl Stack {
    pub fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        self.layers.iter().fold(0.0, |s, (n, f, a)| s + a * n.get(x * f, y * f, z * f))
    }
    /// Adds the noise over a volume to `out`.
    pub fn add(&self, out: &mut [f32], v: &Vol, xz: f64, y: f64, amp: f32) {
        for (n, f, a) in &self.layers {
            n.add(out, v, xz * f, y * f, amp * a);
        }
    }

    /// The octaves of a `worldgen/noise` entry as (octave index, frequency, amplitude) and the overall factor.
    fn octaves(j: &Value) -> (Vec<(i32, f64, f64)>, f64) {
        let base = j["base_octave"].as_i64().unwrap_or(0) as i32;
        let count = j["octave_count"].as_u64().unwrap_or(1) as i32;
        let modifier = |i: i32| j["amplitude_modifiers"].get(i as usize).and_then(Value::as_f64).unwrap_or(1.0);
        let mut amp = j["base_amplitude"].as_f64().unwrap_or(1.0);
        if j["normalize"].as_bool() != Some(false) {
            amp *= 2f64.powi(count - 1) / (2f64.powi(count) - 1.0);
        }
        let v: Vec<_> = (0..count).map(|i| (base + i, 2f64.powi(base + i), amp * 0.5f64.powi(i) * modifier(i))).filter(|o| o.2 != 0.0).collect();
        let total: f64 = v.iter().map(|o| o.2.abs()).sum();
        let deviation = v.iter().map(|o| (0.2702247831245211 * o.2.abs()).powi(2)).sum::<f64>().sqrt();
        let factor = if deviation == 0.0 { 0.0 } else { total * 0.3333333333333333 / (deviation * 2f64.sqrt()) };
        (v, factor)
    }
    /// Two decorrelated stacks summed, as described by a `worldgen/noise` entry.
    pub fn normal(j: &Value, r: &mut Rng) -> Self {
        let (a, b) = (r.positional(), r.positional());
        let (octaves, factor) = Self::octaves(j);
        let mut layers = vec![];
        for (i, freq, amp) in octaves {
            let seed = format!("octave_{i}");
            let v = (factor * amp) as f32;
            layers.push((Perlin::new(&mut a.name(&seed)), freq, v));
            layers.push((Perlin::new(&mut b.name(&seed)), freq * 1.0181268882175227, v));
        }
        Self { layers }
    }
    /// The nether climate noises, seeded octave after octave from one generator.
    pub fn legacy(j: &Value, r: &mut Rng) -> Self {
        let base = j["base_octave"].as_i64().unwrap_or(0) as i32;
        let count = j["octave_count"].as_u64().unwrap_or(1) as i32;
        let v = (Self::octaves(j).1 * j["base_amplitude"].as_f64().unwrap_or(1.0)) as f32;
        let mut layers = vec![];
        for pass in [1.0, 1.0181268882175227] {
            let zero = -base;
            let mut levels: Vec<Option<Perlin>> = (0..count).map(|_| None).collect();
            let first = Perlin::new(r);
            if zero < count {
                levels[zero as usize] = Some(first);
            }
            for i in (0..zero).rev() {
                if i < count {
                    levels[i as usize] = Some(Perlin::new(r));
                } else {
                    r.skip(262);
                }
            }
            let top = 2f64.powi(count - 1) / (2f64.powi(count) - 1.0);
            for (i, n) in levels.into_iter().enumerate() {
                let Some(n) = n else { continue };
                let amp = (top * 0.5f64.powi(i as i32)) as f32;
                layers.push((n, 2f64.powi(base + i as i32) * pass, amp * v));
            }
        }
        Self { layers }
    }
    /// One of the three stacks of the old terrain noise.
    fn smeared(r: &mut Rng, first: i32, smear: f64, factor: f64) -> Self {
        let n = 1 - first;
        let unit = factor / (2f64.powi(n) - 1.0);
        Self {
            layers: (0..n)
                .map(|i| {
                    let f = 0.5f64.powi(i);
                    (Perlin { smear: smear * f, ..Perlin::new(r) }, f, (unit * 2f64.powi(i)) as f32)
                })
                .collect(),
        }
    }
}

/// `old_blended_noise`: two limit noises mixed by a third.
pub struct Blended {
    min: Stack,
    max: Stack,
    main: Stack,
    limit_scale: [f64; 2],
    main_scale: [f64; 2],
}

impl Blended {
    pub fn new(j: &Value, r: &mut Rng) -> Self {
        let f = |k: &str| j[k].as_f64().unwrap();
        let (xz, y) = (684.412 * f("xz_scale"), 684.412 * f("y_scale"));
        let smear = y * f("smear_scale_multiplier");
        let limit = 0.99998474f32 as f64;
        Self {
            min: Stack::smeared(r, -15, smear, limit),
            max: Stack::smeared(r, -15, smear, limit),
            main: Stack::smeared(r, -7, smear / f("y_factor"), 12.75),
            limit_scale: [xz, y],
            main_scale: [xz / f("xz_factor"), y / f("y_factor")],
        }
    }
    pub fn fill(&self, out: &mut [f32], v: &Vol) {
        let mut pick = vec![0.0; out.len()];
        self.main.add(&mut pick, v, self.main_scale[0], self.main_scale[1], 1.0);
        pick.iter_mut().for_each(|p| *p = (*p + 0.5).clamp(0.0, 1.0));
        let limit = |s: &Stack, used: bool| {
            let mut b = vec![0.0; pick.len()];
            if used {
                s.add(&mut b, v, self.limit_scale[0], self.limit_scale[1], 1.0);
            }
            b
        };
        let min = limit(&self.min, pick.iter().any(|p| *p < 1.0));
        let max = limit(&self.max, pick.iter().any(|p| *p > 0.0));
        for (i, o) in out.iter_mut().enumerate() {
            *o = match pick[i] {
                0.0 => min[i],
                1.0 => max[i],
                p => lerp(p, min[i], max[i]),
            };
        }
    }
}

pub struct Simplex(Table);

impl Simplex {
    /// Without the random offset, as every user in the game does.
    pub fn new(r: &mut Rng) -> Self {
        Self(Table::new(r, 0.0))
    }
    pub fn get(&self, x: f64, y: f64) -> f32 {
        let s3 = 3f64.sqrt();
        let (f2, g2) = (0.5 * (s3 - 1.0), (3.0 - s3) / 6.0);
        let s = (x + y) * f2;
        let (i, j) = ((x + s).floor() as i32, (y + s).floor() as i32);
        let t = (i.wrapping_add(j)) as f64 * g2;
        let (x0, y0) = (x - (i as f64 - t), y - (j as f64 - t));
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let corner = |di: i32, dj: i32, x: f64, y: f64| {
            let g = GRAD[(self.0.p((i & 255) + di + self.0.p((j & 255) + dj)) % 12) as usize];
            let t = 0.5 - x * x - y * y;
            if t < 0.0 { 0.0 } else { t * t * t * t * (g[0] as f64 * x + g[1] as f64 * y) }
        };
        let n0 = corner(0, 0, x0, y0);
        let n1 = corner(i1, j1, x0 - i1 as f64 + g2, y0 - j1 as f64 + g2);
        let n2 = corner(1, 1, x0 - 1.0 + 2.0 * g2, y0 - 1.0 + 2.0 * g2);
        (70.0 * (n0 + n1 + n2)) as f32
    }
}
