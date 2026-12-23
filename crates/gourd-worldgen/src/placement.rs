//! Where features go: the chain of placement steps of the data.
use crate::biome::detail_noise;
use crate::blocks::Test;
use crate::data::WG;
use crate::features::{self, Feature};
use crate::providers::{HeightP, Heights, IntP, float};
use crate::region::*;
use crate::rng::Rng;
use gourd_data::{info, state};
use gourd_world::BlockPos;
use serde_json::Value;
use std::sync::Arc;

pub enum Mod {
    /// Biomes that have the feature, by id.
    Biome(Arc<[bool]>),
    If(Test),
    Count(IntP),
    EveryLayer(IntP),
    Scan {
        dir: Dir,
        target: Test,
        allowed: Test,
        steps: i32,
    },
    Fixed(Vec<BlockPos>),
    Height(HeightP),
    Heightmap(Height),
    Spread,
    NoiseCount {
        factor: f64,
        offset: f64,
        ratio: f64,
    },
    NoiseThreshold {
        level: f64,
        below: i32,
        above: i32,
    },
    Offset(IntP, IntP, IntP),
    Chance(f32),
    OneOf(Vec<Mod>),
    Relative(Height, i32, i32),
    WaterDepth(i32),
    Cuboid {
        xz: IntP,
        y: IntP,
        edges: bool,
        interior: bool,
    },
}

impl Mod {
    fn parse(j: &Value, l: &Loader) -> Option<Self> {
        let int = |k: &str| IntP::parse(&j[k]);
        let num = |k: &str| j[k].as_f64();
        let heightmap = || Height::parse(j["heightmap"].as_str()?);
        let test = |k: &str| Test::parse(&j[k], l.heights);
        Some(match j["type"].as_str()? {
            "biome" => Mod::Biome(l.biomes.clone()?),
            "block_predicate_filter" => Mod::If(test("predicate")?),
            "count" => Mod::Count(int("count")?),
            "count_on_every_layer" => Mod::EveryLayer(int("count")?),
            "environment_scan" => Mod::Scan {
                dir: dir_of(j["direction_of_search"].as_str()?)?,
                target: test("target_condition")?,
                allowed: if j["allowed_search_condition"].is_null() { Test::True } else { test("allowed_search_condition")? },
                steps: num("max_steps")? as i32,
            },
            "fixed_placement" => Mod::Fixed(
                j["positions"]
                    .as_array()?
                    .iter()
                    .filter_map(|p| Some((p[0].as_i64()? as i32, p[1].as_i64()? as i32, p[2].as_i64()? as i32)))
                    .collect(),
            ),
            "height_range" => Mod::Height(HeightP::parse(&j["height"], l.heights)?),
            "heightmap" => Mod::Heightmap(heightmap()?),
            "in_square" => Mod::Spread,
            "noise_based_count" => {
                Mod::NoiseCount { factor: num("noise_factor")?, offset: num("noise_offset").unwrap_or(0.0), ratio: num("noise_to_count_ratio")? }
            }
            "noise_threshold_count" => {
                Mod::NoiseThreshold { level: num("noise_level")?, below: num("below_noise")? as i32, above: num("above_noise")? as i32 }
            }
            "offset" => Mod::Offset(int("x")?, int("y")?, int("z")?),
            "random_chance" => Mod::Chance(float(&j["chance"])),
            "rarity_filter" => Mod::Chance(1.0 / float(&j["chance"])),
            "randomly_selected" => Mod::OneOf(j["placements"].as_array()?.iter().map(|m| Self::parse(m, l)).collect::<Option<_>>()?),
            "surface_relative_threshold_filter" => {
                let bound = |k: &str, d: i32| num(k).map_or(d, |v| v as i32);
                Mod::Relative(heightmap()?, bound("min_inclusive", i32::MIN), bound("max_inclusive", i32::MAX))
            }
            "surface_water_depth_filter" => Mod::WaterDepth(num("max_water_depth")? as i32),
            "cuboid" => {
                Mod::Cuboid { xz: int("xz_size")?, y: int("y_size")?, edges: j["include_edges"] != false, interior: j["include_interior"] != false }
            }
            _ => return None,
        })
    }

    fn apply(&self, w: &Region, r: &mut Rng, p: BlockPos, out: &mut Vec<BlockPos>) {
        let mut only_if = |b: bool| {
            if b {
                out.push(p);
            }
        };
        match self {
            Mod::Biome(b) => only_if(b[w.biome(p) as usize]),
            Mod::If(t) => only_if(t.check(w, p)),
            Mod::Chance(c) => only_if(r.float() < *c),
            Mod::Relative(kind, lo, hi) => {
                let h = w.height(*kind, p.0, p.2) as i64;
                only_if((h + *lo as i64..=h + *hi as i64).contains(&(p.1 as i64)));
            }
            Mod::WaterDepth(max) => only_if(w.height(Height::Surface, p.0, p.2) - w.height(Height::Floor, p.0, p.2) <= *max),
            Mod::Count(c) => (0..c.get(r)).for_each(|_| out.push(p)),
            Mod::NoiseCount { factor, offset, ratio } => {
                let n = detail_noise(p.0 as f64 / factor, p.2 as f64 / factor);
                (0..((n + offset) * ratio).ceil() as i32).for_each(|_| out.push(p));
            }
            Mod::NoiseThreshold { level, below, above } => {
                let n = detail_noise(p.0 as f64 / 200.0, p.2 as f64 / 200.0);
                (0..if n < *level { *below } else { *above }).for_each(|_| out.push(p));
            }
            Mod::EveryLayer(count) => {
                for layer in 0.. {
                    let mut any = false;
                    let mut i = 0;
                    while i < count.get(r) {
                        let (x, z) = (p.0 + r.int(16), p.2 + r.int(16));
                        if let Some(y) = ground(w, x, z, layer) {
                            out.push((x, y, z));
                            any = true;
                        }
                        i += 1;
                    }
                    if !any {
                        break;
                    }
                }
            }
            Mod::Scan { dir, target, allowed, steps } => {
                let mut q = p;
                if !allowed.check(w, q) {
                    return;
                }
                for _ in 0..*steps {
                    if target.check(w, q) {
                        out.push(q);
                        return;
                    }
                    q = step(q, *dir, 1);
                    if !(w.min..w.end).contains(&q.1) {
                        return;
                    }
                    if !allowed.check(w, q) {
                        break;
                    }
                }
                if target.check(w, q) {
                    out.push(q);
                }
            }
            Mod::Fixed(v) => out.extend(v.iter().filter(|q| (q.0 >> 4, q.2 >> 4) == (p.0 >> 4, p.2 >> 4))),
            Mod::Height(h) => out.push((p.0, h.get(r), p.2)),
            Mod::Heightmap(kind) => {
                let y = w.height(*kind, p.0, p.2);
                if y > w.min {
                    out.push((p.0, y, p.2));
                }
            }
            Mod::Spread => {
                let x = p.0 + r.int(16);
                out.push((x, p.1, p.2 + r.int(16)));
            }
            Mod::Offset(x, y, z) => {
                let (x, y, z) = (x.get(r), y.get(r), z.get(r));
                out.push(add(p, x, y, z));
            }
            Mod::OneOf(v) => v[r.int(v.len() as i32) as usize].apply(w, r, p, out),
            Mod::Cuboid { xz, y, edges, interior } => {
                let (h, sx, sz) = (y.get(r), xz.get(r), xz.get(r));
                for x in 0..sx {
                    for y in 0..h {
                        for z in 0..sz {
                            let faces = [x == 0 || x == sx - 1, y == 0 || y == h - 1, z == 0 || z == sz - 1].iter().filter(|f| **f).count();
                            if faces == 1 || faces == 0 && *interior || faces > 1 && *edges {
                                out.push(add(p, x, y, z));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The floor of the given open layer, counted from the top.
fn ground(w: &Region, x: i32, z: i32, layer: i32) -> Option<i32> {
    let empty = |s| {
        let i = info(s);
        i.is(gourd_data::flag::AIR) || i.block == info(state::WATER).block || i.block == info(state::LAVA).block
    };
    let top = w.height(Height::Motion, x, z);
    let (mut seen, mut open) = (0, empty(w.get((x, top, z))));
    for y in (w.heights.min..top).rev() {
        let s = w.get((x, y, z));
        let e = empty(s);
        if !e && open && s != state::BEDROCK {
            if seen == layer {
                return Some(y + 1);
            }
            seen += 1;
        }
        open = e;
    }
    None
}

/// A feature together with the rules where it goes.
pub struct Placed {
    feature: Arc<dyn Feature>,
    mods: Vec<Mod>,
}

impl Placed {
    pub fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        self.run(&self.mods, w, r, p)
    }
    fn run(&self, mods: &[Mod], w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let Some((first, rest)) = mods.split_first() else { return self.feature.place(w, r, p) };
        let mut out = vec![];
        first.apply(w, r, p, &mut out);
        let mut any = false;
        for q in out {
            any |= self.run(rest, w, r, q);
        }
        any
    }
}

/// Turns the data of features into something that can run.
pub struct Loader {
    pub heights: Heights,
    pub seed: i64,
    /// Biomes having the feature that is being loaded.
    pub biomes: Option<Arc<[bool]>>,
}

impl Loader {
    /// A placed feature given by name or in full.
    pub fn placed(&self, j: &Value) -> Option<Arc<Placed>> {
        if let Some(n) = j.as_str() {
            let named = &WG["placed_feature"][n];
            // plain features are allowed where a placed one is expected
            return if named.is_null() { self.bare(j) } else { self.placed(named) };
        }
        if j["feature"].is_null() || !j["placement"].is_array() {
            return self.bare(j);
        }
        let mods = j["placement"]
            .as_array()?
            .iter()
            .map(|m| {
                let parsed = Mod::parse(m, self);
                if parsed.is_none() {
                    tracing::trace!("unsupported placement {m}");
                }
                parsed
            })
            .collect::<Option<_>>()?;
        Some(Arc::new(Placed { feature: self.feature(&j["feature"])?, mods }))
    }
    fn bare(&self, j: &Value) -> Option<Arc<Placed>> {
        Some(Arc::new(Placed { feature: self.feature(j)?, mods: vec![] }))
    }
    pub fn feature(&self, j: &Value) -> Option<Arc<dyn Feature>> {
        if let Some(n) = j.as_str() {
            let named = &WG["feature"][n];
            return if named.is_null() { None } else { self.feature(named) };
        }
        let f = features::parse(j, self);
        if f.is_none() {
            tracing::trace!("unsupported feature {}", j["type"]);
        }
        f
    }
}
