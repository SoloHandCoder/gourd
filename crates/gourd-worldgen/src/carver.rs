//! Caves and canyons cut into the finished terrain.
use crate::data::WG;
use crate::providers::*;
use crate::rng::{Rng, cos, sin};
use std::f32::consts::{PI, TAU};

/// Chunks a carver may start in to reach this one.
pub const RANGE: i32 = 8;
const MAX_LENGTH: i32 = 112;

pub enum Carver {
    Cave {
        probability: f32,
        y: HeightP,
        count: IntP,
        thickness: FloatP,
        thickness_bias: bool,
        room_vertical: FloatP,
        horizontal: FloatP,
        vertical: FloatP,
        start_vertical: FloatP,
        floor: FloatP,
    },
    Canyon {
        probability: f32,
        y: HeightP,
        rotation: FloatP,
        distance: FloatP,
        thickness: FloatP,
        smoothness: i32,
        horizontal: FloatP,
        vertical_default: f32,
        vertical_center: f32,
        y_scale: FloatP,
        heights: Heights,
    },
}

/// Which blocks of a chunk are carved.
pub struct Mask {
    min: i32,
    max: i32,
    bits: Vec<u64>,
    chunk: (i32, i32),
    pub any: bool,
}

impl Mask {
    pub fn new(h: Heights, chunk: (i32, i32)) -> Self {
        let (min, max) = (h.min + 1, h.max - 7);
        Self { min, max, bits: vec![0; ((max - min + 1) as usize * 256).div_ceil(64)], chunk, any: false }
    }
    #[inline]
    fn index(&self, x: usize, y: i32, z: usize) -> usize {
        (x << 4 | z) * (self.max - self.min + 1) as usize + (y - self.min) as usize
    }
    #[inline]
    pub fn get(&self, x: usize, y: i32, z: usize) -> bool {
        if y < self.min || y > self.max {
            return false;
        }
        let i = self.index(x, y, z);
        self.bits[i >> 6] >> (i & 63) & 1 != 0
    }
    fn middle(&self) -> (f64, f64) {
        ((self.chunk.0 * 16 + 8) as f64, (self.chunk.1 * 16 + 8) as f64)
    }
    fn ellipsoid(&mut self, [x, y, z]: [f64; 3], hr: f64, vr: f64, skip: &impl Fn(f64, f64, f64, i32) -> bool) {
        let (mx, mz) = self.middle();
        let reach = 16.0 + hr * 2.0;
        if (x - mx).abs() > reach || (z - mz).abs() > reach {
            return;
        }
        let (cx, cz) = (self.chunk.0 * 16, self.chunk.1 * 16);
        let span = |c: f64, o: i32| (((c - hr).floor() as i32 - o - 1).max(0), ((c + hr).floor() as i32 - o).min(15));
        let ((x0, x1), (z0, z1)) = (span(x, cx), span(z, cz));
        let (y0, y1) = (((y - vr).floor() as i32 - 1).max(self.min), ((y + vr).floor() as i32 + 1).min(self.max));
        for ix in x0..=x1 {
            let dx = ((cx + ix) as f64 + 0.5 - x) / hr;
            for iz in z0..=z1 {
                let dz = ((cz + iz) as f64 + 0.5 - z) / hr;
                if dx * dx + dz * dz >= 1.0 {
                    continue;
                }
                for wy in y0 + 1..=y1 {
                    let dy = (wy as f64 - 0.5 - y) / vr;
                    if !skip(dx, dy, dz, wy) {
                        let i = self.index(ix as usize, wy, iz as usize);
                        self.bits[i >> 6] |= 1 << (i & 63);
                        self.any = true;
                    }
                }
            }
        }
    }
    fn reachable(&self, x: f64, z: f64, left: i32, thickness: f32) -> bool {
        let (mx, mz) = self.middle();
        let r = (thickness + 2.0 + 16.0) as f64;
        (x - mx).powi(2) + (z - mz).powi(2) - (left as f64).powi(2) <= r * r
    }
}

/// Everything about a tunnel that stays the same along its branches.
struct Tunnel {
    horizontal: f64,
    vertical: f64,
    floor: f64,
    length: i32,
}

impl Carver {
    pub fn load(name: &str, heights: Heights) -> Option<Self> {
        let j = &WG["carver"][name];
        let probability = float(&j["probability"]);
        let y = HeightP::parse(&j["y"], heights)?;
        let f = |k: &str| if j[k].is_null() { Some(FloatP::Const(1.0)) } else { FloatP::parse(&j[k]) };
        Some(match j["type"].as_str()? {
            "cave" => Carver::Cave {
                probability,
                y,
                count: IntP::parse(&j["count"])?,
                thickness: f("thickness")?,
                thickness_bias: j["weird_thickness_bias"] == true,
                room_vertical: f("room_vertical_radius_multiplier")?,
                horizontal: f("horizontal_radius_multiplier")?,
                vertical: f("vertical_radius_multiplier")?,
                start_vertical: f("start_vertical_radius_multiplier")?,
                floor: f("floor_level")?,
            },
            "canyon" => {
                let s = &j["shape"];
                Carver::Canyon {
                    probability,
                    y,
                    rotation: f("vertical_rotation")?,
                    distance: FloatP::parse(&s["distance_factor"])?,
                    thickness: FloatP::parse(&s["thickness"])?,
                    smoothness: s["width_smoothness"].as_i64()? as i32,
                    horizontal: FloatP::parse(&s["horizontal_radius_factor"])?,
                    vertical_default: float(&s["vertical_radius_default_factor"]),
                    vertical_center: float(&s["vertical_radius_center_factor"]),
                    y_scale: FloatP::parse(&s["y_scale"])?,
                    heights,
                }
            }
            _ => return None,
        })
    }

    /// Carves what starts in the chunk `(sx, sz)`; `r` is seeded for that chunk.
    pub fn carve(&self, r: &mut Rng, (sx, sz): (i32, i32), m: &mut Mask) {
        match self {
            Carver::Cave { probability, y, count, thickness, thickness_bias, room_vertical, horizontal, vertical, start_vertical, floor } => {
                if r.float() > *probability {
                    return;
                }
                for _ in 0..count.get(r) {
                    let x = (sx * 16 + r.int(16)) as f64;
                    let y = y.get(r) as f64;
                    let p = [x, y, (sz * 16 + r.int(16)) as f64];
                    let (h, v) = (horizontal.get(r) as f64, vertical.get(r) as f64);
                    let start = start_vertical.get(r) as f64;
                    let floor = floor.get(r) as f64;
                    let mut tunnels = 1;
                    if r.int(4) == 0 {
                        let scale = room_vertical.get(r) as f64;
                        let radius = 1.5 + (1.0 + r.float() * 6.0) as f64;
                        m.ellipsoid([p[0] + 1.0, p[1], p[2]], radius, radius * scale, &round(floor));
                        tunnels += r.int(4);
                    }
                    for _ in 0..tunnels {
                        let yaw = r.float() * TAU;
                        let pitch = (r.float() - 0.5) / 4.0;
                        let mut width = thickness.get(r);
                        if *thickness_bias && r.int(10) == 0 {
                            width *= r.float() * r.float() * 3.0 + 1.0;
                        }
                        let length = MAX_LENGTH - r.int(MAX_LENGTH / 4);
                        let t = Tunnel { horizontal: h, vertical: v, floor, length };
                        t.dig(m, r.long(), p, width, yaw, pitch, 0, start);
                    }
                }
            }
            Carver::Canyon {
                probability,
                y,
                rotation,
                distance,
                thickness,
                smoothness,
                horizontal,
                vertical_default,
                vertical_center,
                y_scale,
                heights,
            } => {
                if r.float() > *probability {
                    return;
                }
                let x = (sx * 16 + r.int(16)) as f64;
                let y = y.get(r) as f64;
                let mut p = [x, y, (sz * 16 + r.int(16)) as f64];
                let mut yaw = r.float() * TAU;
                let mut pitch = rotation.get(r);
                let scale = y_scale.get(r) as f64;
                let width = thickness.get(r);
                let length = (MAX_LENGTH as f32 * distance.get(r)) as i32;
                let r = &mut Rng::legacy(r.long());
                let mut f = 1.0;
                let widths: Vec<f64> = (0..heights.max - heights.min + 1)
                    .map(|i| {
                        if i == 0 || r.int(*smoothness) == 0 {
                            f = 1.0 + r.float() * r.float();
                        }
                        (f * f) as f64
                    })
                    .collect();
                let skip = |dx: f64, dy: f64, dz: f64, y: i32| (dx * dx + dz * dz) * widths[(y - heights.min - 1) as usize] + dy * dy / 6.0 >= 1.0;
                let (mut dyaw, mut dpitch) = (0f32, 0f32);
                for i in 0..length {
                    let base = 1.5 + (sin(i as f32 * PI / length as f32) * width) as f64;
                    let hr = base * horizontal.get(r) as f64;
                    let center = 1.0 - (0.5 - i as f32 / length as f32).abs() * 2.0;
                    let vr = (vertical_default + vertical_center * center) as f64 * (base * scale) * (0.75 + r.float() * 0.25) as f64;
                    advance(&mut p, yaw, pitch);
                    pitch = pitch * 0.7 + dpitch * 0.05;
                    yaw += dyaw * 0.05;
                    dpitch = dpitch * 0.8 + wander(r, 2.0);
                    dyaw = dyaw * 0.5 + wander(r, 4.0);
                    if r.int(4) != 0 {
                        if !m.reachable(p[0], p[2], length - i, width) {
                            return;
                        }
                        m.ellipsoid(p, hr, vr, &skip);
                    }
                }
            }
        }
    }
}

/// An ellipsoid with a flat floor.
fn round(floor: f64) -> impl Fn(f64, f64, f64, i32) -> bool {
    move |dx, dy, dz, _| dy <= floor || dx * dx + dy * dy + dz * dz >= 1.0
}
fn advance(p: &mut [f64; 3], yaw: f32, pitch: f32) {
    let c = cos(pitch);
    p[0] += (cos(yaw) * c) as f64;
    p[1] += sin(pitch) as f64;
    p[2] += (sin(yaw) * c) as f64;
}
fn wander(r: &mut Rng, by: f32) -> f32 {
    (r.float() - r.float()) * r.float() * by
}

impl Tunnel {
    #[allow(clippy::too_many_arguments)]
    fn dig(&self, m: &mut Mask, seed: i64, mut p: [f64; 3], width: f32, mut yaw: f32, mut pitch: f32, from: i32, y_scale: f64) {
        let r = &mut Rng::legacy(seed);
        let split = r.int(self.length / 2) + self.length / 4;
        let damping = if r.int(6) == 0 { 0.92 } else { 0.7 };
        let (mut dyaw, mut dpitch) = (0f32, 0f32);
        for i in from..self.length {
            let hr = 1.5 + (sin(PI * i as f32 / self.length as f32) * width) as f64;
            let vr = hr * y_scale;
            advance(&mut p, yaw, pitch);
            pitch = pitch * damping + dpitch * 0.1;
            yaw += dyaw * 0.1;
            dpitch = dpitch * 0.9 + wander(r, 2.0);
            dyaw = dyaw * 0.75 + wander(r, 4.0);
            if i == split && width > 1.0 {
                for side in [-PI / 2.0, PI / 2.0] {
                    let seed = r.long();
                    let width = r.float() * 0.5 + 0.5;
                    self.dig(m, seed, p, width, yaw + side, pitch / 3.0, i, 1.0);
                }
                return;
            }
            if r.int(4) != 0 {
                if !m.reachable(p[0], p[2], self.length - i, width) {
                    return;
                }
                m.ellipsoid(p, hr * self.horizontal, vr * self.vertical, &round(self.floor));
            }
        }
    }
}
