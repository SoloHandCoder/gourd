//! Decides what fills the space that is not solid: air, water or lava, with separate water tables underground.
use crate::density::{Graph, Id, Scratch, Vol};
use crate::rng::Positional;
use gourd_data::fast::HashMap;
use gourd_data::{State, state};
use serde_json::Value;

/// Marks terrain that the surface rules turn into a block.
pub const SOLID: State = State::MAX;
const NONE: i32 = -32512;

/// Fluid of a region: `fluid` below `level`, air above.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fluid {
    level: i32,
    fluid: State,
}
impl Fluid {
    fn at(self, y: i32) -> State {
        if y < self.level { self.fluid } else { state::AIR }
    }
}

/// Fluid without aquifers: the sea, and lava at the very bottom.
#[derive(Clone, Copy)]
pub struct Sea {
    pub level: i32,
    pub fluid: State,
}
impl Sea {
    pub fn at(self, y: i32) -> Fluid {
        if y < self.level.min(-54) { Fluid { level: -54, fluid: state::LAVA } } else { Fluid { level: self.level, fluid: self.fluid } }
    }
}

/// The density functions aquifers need.
pub struct Config {
    barrier: Id,
    flooded: Id,
    spread: Id,
    lava: Id,
    exclusion: Id,
    surface: Id,
    random: Positional,
}
impl Config {
    pub fn new(j: &Value, g: &mut Graph) -> Self {
        let random = g.random.id("aquifer").positional();
        let mut f = |k: &str| g.compile(&j[k]);
        Self {
            barrier: f("barrier"),
            flooded: f("fluid_level_floodedness"),
            spread: f("fluid_level_spread"),
            lava: f("lava"),
            exclusion: f("exclusion"),
            surface: f("surface_level"),
            random,
        }
    }
}

pub struct Aquifer<'a> {
    g: &'a Graph,
    c: Option<&'a Config>,
    sea: Sea,
    /// Smallest grid cell and number of cells.
    min: [i32; 3],
    size: [i32; 3],
    centers: Vec<[i32; 3]>,
    fluids: Vec<Option<Fluid>>,
    surface: HashMap<(i32, i32), i32>,
    /// Above this the sea rules.
    top: i32,
    /// Whether the last fluid block should start flowing.
    pub flowing: bool,
}

const FLOWING: f64 = 1.0 - (144.0 - 100.0) / 25.0;
/// Chunk offsets where the surface is checked around an aquifer.
const AROUND: [(i32, i32); 13] = [(0, 0), (-2, -1), (-1, -1), (0, -1), (1, -1), (-3, 0), (-2, 0), (-1, 0), (1, 0), (-2, 1), (-1, 1), (0, 1), (1, 1)];

fn similarity(a: i32, b: i32) -> f64 {
    1.0 - (b - a) as f64 / 25.0
}
fn map(v: f64, a: f64, b: f64, x: f64, y: f64) -> f64 {
    x + (v - a) / (b - a) * (y - x)
}

impl<'a> Aquifer<'a> {
    pub fn new(g: &'a Graph, c: Option<&'a Config>, sea: Sea, v: &Vol, s: &mut Scratch) -> Self {
        let end = [0, 1, 2].map(|a| v.min[a] + v.size[a] as i32 - 1);
        let min = [(v.min[0] - 5) >> 4, (v.min[1] + 1).div_euclid(12) - 1, (v.min[2] - 5) >> 4];
        let max = [((end[0] - 5) >> 4) + 1, (end[1] + 1).div_euclid(12) + 1, ((end[2] - 5) >> 4) + 1];
        let size = [0, 1, 2].map(|a| max[a] - min[a] + 1);
        let n = if c.is_some() { size.iter().product::<i32>() as usize } else { 0 };
        let mut a = Self {
            g,
            c,
            sea,
            min,
            size,
            centers: Vec::with_capacity(n),
            fluids: vec![None; n],
            surface: HashMap::default(),
            top: i32::MIN,
            flowing: false,
        };
        if let Some(c) = c {
            for (y, z, x) in (0..size[1]).flat_map(|y| (0..size[2]).flat_map(move |z| (0..size[0]).map(move |x| (y, z, x)))) {
                let cell = [min[0] + x, min[1] + y, min[2] + z];
                let mut r = c.random.at(cell[0], cell[1], cell[2]);
                a.centers.push([cell[0] * 16 + r.int(10), cell[1] * 12 + r.int(9), cell[2] * 16 + r.int(10)]);
            }
            let (x0, z0) = ((min[0] * 16) >> 2, (min[2] * 16) >> 2);
            let (x1, z1) = ((max[0] * 16 + 9) >> 2, (max[2] * 16 + 9) >> 2);
            let v = Vol { size: [(x1 - x0 + 1) as usize, 1, (z1 - z0 + 1) as usize], min: [x0 * 4, 0, z0 * 4], step: [4, 1, 4] };
            let r = g.sample(c.surface, &v, s);
            let mut highest = i32::MIN;
            for x in 0..v.size[0] {
                for z in 0..v.size[2] {
                    let y = r[v.index(x, 0, z)].floor() as i32;
                    a.surface.insert((v.x(x), v.z(z)), y);
                    highest = highest.max(y);
                }
            }
            a.top = ((highest + 8 + 12).div_euclid(12) + 1) * 12 + 10;
        }
        a
    }

    /// The content of a block: `SOLID`, air or a fluid.
    pub fn at(&mut self, x: i32, y: i32, z: i32, density: f64, s: &mut Scratch) -> State {
        self.flowing = false;
        if density > 0.0 {
            return SOLID;
        }
        let global = self.sea.at(y).at(y);
        if self.c.is_none() || y > self.top || global == state::LAVA {
            return global;
        }
        let anchor = [(x - 5) >> 4, (y + 1).div_euclid(12), (z - 5) >> 4];
        // the four closest aquifer centres as (distance, index)
        let mut near = [(i32::MAX, 0usize); 4];
        for dx in 0..=1 {
            for dy in -1..=1 {
                for dz in 0..=1 {
                    let [ox, oy, oz] = [anchor[0] + dx - self.min[0], anchor[1] + dy - self.min[1], anchor[2] + dz - self.min[2]];
                    let i = ((oy * self.size[2] + oz) * self.size[0] + ox) as usize;
                    let p = self.centers[i];
                    let d = (p[0] - x).pow(2) + (p[1] - y).pow(2) + (p[2] - z).pow(2);
                    if d > near[3].0 {
                        continue;
                    }
                    let mut k = 3;
                    while k > 0 && near[k - 1].0 >= d {
                        near[k] = near[k - 1];
                        k -= 1;
                    }
                    near[k] = (d, i);
                }
            }
        }
        let first = self.fluid(near[0].1, s);
        let content = first.at(y);
        let s12 = similarity(near[0].0, near[1].0);
        if s12 <= 0.0 {
            self.flowing = s12 >= FLOWING && first != self.fluid(near[1].1, s);
            return content;
        }
        if content == state::WATER && self.sea.at(y - 1).at(y - 1) == state::LAVA {
            self.flowing = true;
            return content;
        }
        let mut barrier = None;
        let second = self.fluid(near[1].1, s);
        if density + s12 * self.pressure([x, y, z], &mut barrier, first, second, s) > 0.0 {
            return SOLID;
        }
        let third = self.fluid(near[2].1, s);
        let s13 = similarity(near[0].0, near[2].0);
        if s13 > 0.0 && density + s12 * s13 * self.pressure([x, y, z], &mut barrier, first, third, s) > 0.0 {
            return SOLID;
        }
        let s23 = similarity(near[1].0, near[2].0);
        if s23 > 0.0 && density + s12 * s23 * self.pressure([x, y, z], &mut barrier, second, third, s) > 0.0 {
            return SOLID;
        }
        self.flowing = first != second
            || s23 >= FLOWING && second != third
            || s13 >= FLOWING && first != third
            || s13 >= FLOWING && similarity(near[0].0, near[3].0) >= FLOWING && first != self.fluid(near[3].1, s);
        content
    }

    /// How strongly two regions with different fluids want a wall between them.
    fn pressure(&self, [x, y, z]: [i32; 3], barrier: &mut Option<f64>, a: Fluid, b: Fluid, s: &mut Scratch) -> f64 {
        let (fa, fb) = (a.at(y), b.at(y));
        if fa == state::LAVA && fb == state::WATER || fa == state::WATER && fb == state::LAVA {
            return 2.0;
        }
        let diff = (a.level - b.level).abs();
        if diff == 0 {
            return 0.0;
        }
        let above = y as f64 + 0.5 - 0.5 * (a.level as f64 + b.level as f64);
        let inside = diff as f64 / 2.0 - above.abs();
        let gradient = if above > 0.0 {
            inside / if inside > 0.0 { 1.5 } else { 2.5 }
        } else {
            let v = 3.0 + inside;
            v / if v > 0.0 { 3.0 } else { 10.0 }
        };
        let noise = if (-2.0..=2.0).contains(&gradient) {
            *barrier.get_or_insert_with(|| self.g.at(self.c.unwrap().barrier, [x, y, z], s) as f64)
        } else {
            0.0
        };
        2.0 * (noise + gradient)
    }

    fn fluid(&mut self, i: usize, s: &mut Scratch) -> Fluid {
        if let Some(f) = self.fluids[i] {
            return f;
        }
        let f = self.compute(self.centers[i], s);
        self.fluids[i] = Some(f);
        f
    }
    fn surface(&mut self, x: i32, z: i32, s: &mut Scratch) -> i32 {
        let (x, z) = (x & !3, z & !3);
        let (g, f) = (self.g, self.c.unwrap().surface);
        *self.surface.entry((x, z)).or_insert_with(|| g.at(f, [x, 0, z], s).floor() as i32)
    }
    fn compute(&mut self, [x, y, z]: [i32; 3], s: &mut Scratch) -> Fluid {
        let global = self.sea.at(y);
        let mut lowest = i32::MAX;
        let mut under_sea = false;
        for (i, (dx, dz)) in AROUND.iter().enumerate() {
            let surface = self.surface(x + dx * 16, z + dz * 16, s);
            let top = surface + 8;
            if i == 0 && y - 12 > top {
                return global;
            }
            let pokes_out = y + 12 > top;
            if pokes_out || i == 0 {
                let there = self.sea.at(top);
                if there.at(top) != state::AIR {
                    under_sea |= i == 0;
                    if pokes_out {
                        return there;
                    }
                }
            }
            lowest = lowest.min(surface);
        }
        let c = self.c.unwrap();
        let level = if self.g.at(c.exclusion, [x, y, z], s) > 0.0 {
            NONE
        } else {
            let depth = (lowest + 8 - y) as f64;
            let factor = if under_sea { map(depth.clamp(0.0, 64.0), 0.0, 64.0, 1.0, 0.0) } else { 0.0 };
            let noise = (self.g.at(c.flooded, [x, y, z], s) as f64).clamp(-1.0, 1.0);
            if noise > map(factor, 1.0, 0.0, -0.3, 0.8) {
                global.level
            } else if noise > map(factor, 1.0, 0.0, -0.8, 0.4) {
                let cell = [x.div_euclid(16), y.div_euclid(40), z.div_euclid(16)];
                let spread = self.g.at(c.spread, cell, s) * 10.0;
                lowest.min(cell[1] * 40 + 20 + (spread / 3.0).floor() as i32 * 3)
            } else {
                NONE
            }
        };
        let mut fluid = global.fluid;
        if level <= -10
            && level != NONE
            && fluid != state::LAVA
            && self.g.at(c.lava, [x.div_euclid(64), y.div_euclid(40), z.div_euclid(64)], s).abs() > 0.3
        {
            fluid = state::LAVA;
        }
        Fluid { level, fluid }
    }
}
