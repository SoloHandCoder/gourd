//! Features of caves, seabeds and the outer dimensions: geodes, dripstone, columns, corals, sculk, obsidian pillars.
use crate::blocks::{Pick, Set, Test};
use crate::data::state_of;
use crate::features::{Feature, Made, make};
use crate::noise::Stack;
use crate::placement::{Loader, Placed};
use crate::providers::{FloatP, IntP, float};
use crate::region::*;
use crate::rng::{Rng, cos, sin};
use gourd_data::{State, block_in_tag, flag, info, state, with};
use gourd_protocol::Nbt;
use gourd_world::BlockPos;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn parse(j: &Value, l: &Loader) -> Made {
    let pick = |k: &str| Pick::parse(&j[k], l.heights);
    let test = |k: &str| Test::parse(&j[k], l.heights);
    let int = |k: &str| IntP::parse(&j[k]);
    let flt = |k: &str| FloatP::parse(&j[k]);
    let num = |k: &str| j[k].as_i64().map(|v| v as i32);
    let or = |k: &str, d: f32| j[k].as_f64().map_or(d, |v| v as f32);
    match j["type"].as_str()? {
        "geode" => Some(Arc::new(Geode::parse(j, l)?)),
        "speleothem" => {
            let (s, taller) = (Stone::parse(j)?, or("chance_of_taller_generation", 0.2));
            let spread = [or("chance_of_directional_spread", 0.7), or("chance_of_spread_radius2", 0.5), or("chance_of_spread_radius3", 0.5)];
            make(move |w, r, p| {
                let tip = match (s.is_base(w.get(above(p))), s.is_base(w.get(below(p)))) {
                    (true, true) => r.bool() as usize ^ 1,
                    (true, false) => DOWN,
                    (false, true) => UP,
                    _ => return false,
                };
                let root = step(p, tip ^ 1, 1);
                s.fill(w, root);
                for d in HORIZONTAL {
                    if r.float() > spread[0] {
                        continue;
                    }
                    let mut q = step(root, d, 1);
                    s.fill(w, q);
                    for chance in &spread[1..] {
                        if r.float() > *chance {
                            break;
                        }
                        q = step(q, r.int(6) as usize, 1);
                        s.fill(w, q);
                    }
                }
                let height = if r.float() < taller && open(w.get(step(p, tip, 1))) { 2 } else { 1 };
                s.grow(w, p, tip, height, false);
                true
            })
        }
        "speleothem_cluster" => Some(Arc::new(Cluster {
            stone: Stone::parse(j)?,
            range: num("floor_to_ceiling_search_range")?,
            height: int("height")?,
            radius: int("radius")?,
            difference: num("max_stalagmite_stalactite_height_diff")?,
            deviation: num("height_deviation")? as f32,
            layer: int("speleothem_block_layer_thickness")?,
            density: flt("density")?,
            wetness: flt("wetness")?,
            edge_chance: or("chance_of_speleothem_at_max_distance_from_center", 0.0) as f64,
            edge: num("max_distance_from_edge_affecting_chance_of_speleothem")? as f64,
            center: num("max_distance_from_center_affecting_height_bias")? as f64,
            floor: j["placement_options"]["placement_mode"] != "ceiling_only",
            ceiling: j["placement_options"]["placement_mode"] != "floor_only",
            water: j["placement_options"]["allow_water_placement"] != false,
        })),
        "large_speleothem" => {
            let limits = &j["column_radius"];
            Some(Arc::new(Large {
                stone: Stone { base: state_of(&j["base_block"])?, tip: state::AIR, replaceable: Set::parse(&j["replaceable_blocks"])?, attached: false },
                range: num("floor_to_ceiling_search_range").unwrap_or(30),
                radius: (limits["min_inclusive"].as_i64()? as i32, limits["max_inclusive"].as_i64()? as i32),
                ratio: float(&j["max_column_radius_to_cave_height_ratio"]),
                scale: flt("height_scale")?,
                blunt: [flt("stalactite_bluntness")?, flt("stalagmite_bluntness")?],
                wind: flt("wind_speed")?,
                wind_radius: num("min_radius_for_wind")?,
                wind_blunt: float(&j["min_bluntness_for_wind"]) as f64,
            }))
        }
        "underwater_magma" => {
            let (range, n, chance) = (num("floor_search_range")?, num("placement_radius_around_floor")?, or("placement_probability_per_valid_position", 0.0));
            make(move |w, r, p| magma(range, n, chance, w, r, p))
        }
        "vines" => make(|w, _, p| {
            if !w.is_air(p) {
                return false;
            }
            let Some(d) = (1..6).find(|d| w.sturdy(step(p, *d, 1), d ^ 1)) else { return false };
            w.set(p, with(state::VINE, NAMES[d], "true"))
        }),
        "stepped_column_cluster" => Some(Arc::new(Columns {
            block: pick("block")?,
            through: test("continue_through")?,
            free: test("can_replace")?,
            avoid: Set::parse(&j["cannot_place_on"])?,
            cluster: int("cluster_reach")?,
            count: int("column_count")?,
            reach: int("column_reach")?,
            height: int("height")?,
        })),
        "single_block_pillar" => {
            let free = if j["can_replace"].is_null() { Test::True } else { test("can_replace")? };
            let (block, dir, more) = (pick("block")?, dir_of(j["direction"].as_str()?)?, or("chance_to_continue", 1.0));
            let cap = if j["cap_feature"].is_null() { None } else { Some(l.placed(&j["cap_feature"])?) };
            make(move |w, r, mut p| {
                while free.check(w, p) && r.float() < more && (w.min..w.end).contains(&p.1) {
                    let s = block.get(w, r, p);
                    w.set(p, s);
                    p = step(p, dir, 1);
                }
                if let Some(cap) = &cap {
                    cap.place(w, r, step(p, dir ^ 1, 1));
                }
                true
            })
        }
        "projected_random_patchy_square" => {
            let (block, through, size, max) = (pick("block")?, test("project_through")?, int("size")?, num("max_projection_height")?);
            make(move |w, r, p| {
                let n = size.get(r);
                let bound = n * n + 1;
                for x in -n..=n {
                    for z in -n..=n {
                        if r.int(bound) >= bound - x.abs() * z.abs() {
                            continue;
                        }
                        let mut q = add(p, x, 0, z);
                        for _ in 0..max.max(1) {
                            if !through.check(w, below(q)) {
                                break;
                            }
                            q.1 -= 1;
                        }
                        if let Some(s) = block.optional(w, r, q) {
                            w.set(q, s);
                        }
                    }
                }
                true
            })
        }
        "coral_claw" => {
            let piece = l.placed(&j["feature"])?;
            make(move |w, r, p| coral_claw(&piece, w, r, p))
        }
        "coral_tree" => {
            let piece = l.placed(&j["feature"])?;
            make(move |w, r, p| coral_tree(&piece, w, r, p))
        }
        "sculk_patch" => {
            let charge = num("charge_count")? * num("amount_per_charge")?;
            make(move |w, r, p| sculk(charge, w, r, p))
        }
        "crevasse" => Some(Arc::new(Crevasse {
            width: num("max_width")? as f32,
            length: num("max_length")?,
            least: num("min_footprint")? as usize,
            search: [num("cursor_surface_search_range")?, num("column_surface_search_range")?],
            twist: or("twistiness", 0.0),
            taper: or("tapering", 0.0),
            turn: or("turn_factor", 0.0),
            depth: int("carve_depth")?,
            fill: int("fill_depth")?,
            surface: pick("surface_block")?,
            fluid: pick("fill_block")?,
            carvable: test("carvable_blocks")?,
            barrier: test("acceptable_barrier")?,
        })),
        "end_spike" => {
            let spikes = spikes(l.seed);
            make(move |w, r, p| {
                for s in spikes.iter().filter(|s| (s.x >> 4, s.z >> 4) == (p.0 >> 4, p.2 >> 4)) {
                    s.build(w, r);
                }
                true
            })
        }
        "end_gateway" => {
            let exit = j["exit"].as_array().map(|a| a.iter().map(|v| v.as_i64().unwrap_or(0) as i32).collect::<Vec<_>>());
            let exact = j["exact"] == true;
            make(move |w, _, p| {
                for x in -1..=1i32 {
                    for y in -2..=2i32 {
                        for z in -1..=1i32 {
                            let middle = x == 0 && z == 0;
                            let rock = if y.abs() == 2 { middle } else { y != 0 && (x == 0 || z == 0) };
                            let s = match (middle && y == 0, rock) {
                                (true, _) => state::END_GATEWAY,
                                (_, true) => state::BEDROCK,
                                _ => state::AIR,
                            };
                            w.set(add(p, x, y, z), s);
                        }
                    }
                }
                let mut be = gourd_world::BlockEntity::new(gourd_data::block_entity::END_GATEWAY, 0);
                let mut nbt = vec![("Age".into(), Nbt::Long(0))];
                if let Some(e) = &exit {
                    nbt.push(("exit_portal".into(), Nbt::IntArray(e.clone())));
                }
                if exact {
                    nbt.push(("ExactTeleport".into(), Nbt::Byte(1)));
                }
                be.nbt = Nbt::Compound(nbt);
                w.set_entity(p, be);
                true
            })
        }
        // where travellers to the end arrive
        "end_platform" => make(|w, _, p| {
            for x in -2..=2 {
                for z in -2..=2 {
                    for y in -1..3 {
                        w.set(add(p, x, y, z), if y == -1 { state::OBSIDIAN } else { state::AIR });
                    }
                }
            }
            true
        }),
        "no_op" => make(|_, _, _| true),
        _ => None,
    }
}

fn is_water(s: State) -> bool {
    info(s).block == info(state::WATER).block
}
fn is_lava(s: State) -> bool {
    info(s).block == info(state::LAVA).block
}
/// Air or water.
fn open(s: State) -> bool {
    info(s).is(flag::AIR) || is_water(s)
}

struct Geode {
    fill: Pick,
    inner: Pick,
    budding: Pick,
    middle: Pick,
    outer: Pick,
    crystals: Vec<State>,
    keep: Set,
    invalid: Set,
    max_invalid: i32,
    /// Filling, inner, middle and outer layer.
    layers: [f64; 4],
    crack_chance: f32,
    crack_size: f64,
    crack_offset: f64,
    crystal_chance: f64,
    budding_chance: f64,
    on_budding: bool,
    wall: IntP,
    points: IntP,
    offset: IntP,
    range: (i32, i32),
    noise: Stack,
    noise_scale: f64,
}

impl Geode {
    fn parse(j: &Value, l: &Loader) -> Option<Self> {
        let b = &j["blocks"];
        let pick = |k: &str| Pick::parse(&b[k], l.heights);
        let or = |j: &Value, d: f64| j.as_f64().unwrap_or(d);
        let int = |k: &str, lo, hi| if j[k].is_null() { Some(IntP::Uniform(lo, hi)) } else { IntP::parse(&j[k]) };
        let layers = &j["layers"];
        Some(Self {
            fill: pick("filling_provider")?,
            inner: pick("inner_layer_provider")?,
            budding: pick("alternate_inner_layer_provider")?,
            middle: pick("middle_layer_provider")?,
            outer: pick("outer_layer_provider")?,
            crystals: b["inner_placements"].as_array()?.iter().map(state_of).collect::<Option<_>>()?,
            keep: Set::parse(&b["cannot_replace"])?,
            invalid: Set::parse(&b["invalid_blocks"])?,
            max_invalid: j["invalid_blocks_threshold"].as_i64()? as i32,
            layers: [or(&layers["filling"], 1.7), or(&layers["inner_layer"], 2.2), or(&layers["middle_layer"], 3.2), or(&layers["outer_layer"], 4.2)],
            crack_chance: or(&j["crack"]["generate_crack_chance"], 1.0) as f32,
            crack_size: or(&j["crack"]["base_crack_size"], 2.0),
            crack_offset: or(&j["crack"]["crack_point_offset"], 2.0),
            crystal_chance: or(&j["use_potential_placements_chance"], 0.35),
            budding_chance: or(&j["use_alternate_layer0_chance"], 0.0),
            on_budding: j["placements_require_layer0_alternate"] != false,
            wall: int("outer_wall_distance", 4, 5)?,
            points: int("distribution_points", 3, 4)?,
            offset: int("point_offset", 1, 2)?,
            range: (or(&j["min_gen_offset"], -16.0) as i32, or(&j["max_gen_offset"], 16.0) as i32),
            noise: Stack::normal(&json!({"base_octave": -4, "base_amplitude": 0.955388882960065}), &mut Rng::legacy(l.seed)),
            noise_scale: or(&j["noise_multiplier"], 0.05),
        })
    }
}

impl Feature for Geode {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let n = self.points.get(r);
        let more = n as f64 / self.wall.max() as f64;
        let limit = |v: f64| 1.0 / v.sqrt();
        let [fill, inner, middle, outer] = self.layers;
        let (fill, inner, middle, outer) = (limit(fill), limit(inner + more), limit(middle + more), limit(outer + more));
        let crack = limit(self.crack_size + r.double() / 2.0 + if n > 3 { more } else { 0.0 });
        let cracked = r.float() < self.crack_chance;
        let mut bad = 0;
        let mut points = vec![];
        for _ in 0..n {
            let (x, y, z) = (self.wall.get(r), self.wall.get(r), self.wall.get(r));
            let q = add(p, x, y, z);
            if w.is_air(q) || self.invalid.has(w.get(q)) {
                bad += 1;
                if bad > self.max_invalid {
                    return false;
                }
            }
            points.push((q, self.offset.get(r) as f64));
        }
        let mut cracks = vec![];
        if cracked {
            let far = n * 2 + 1;
            let (x, z) = [(far, 0), (0, far), (far, far), (0, 0)][r.int(4) as usize];
            cracks = [7, 5, 1].map(|y| add(p, x, y, z)).to_vec();
        }
        let near = |a: BlockPos, b: BlockPos, more: f64| {
            let d = |a: i32, b: i32| ((a - b) as f64).powi(2);
            1.0 / (d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2) + more).sqrt()
        };
        let mut buds = vec![];
        let (lo, hi) = self.range;
        for z in lo..=hi {
            for y in lo..=hi {
                for x in lo..=hi {
                    let q = add(p, x, y, z);
                    // the noise is weak, so far places need no look at it
                    let plain: f64 = points.iter().map(|(c, o)| near(q, *c, *o)).sum();
                    if plain + 4.0 * self.noise_scale * (n as f64) < outer {
                        continue;
                    }
                    let noise = self.noise.get(q.0 as f64, q.1 as f64, q.2 as f64) as f64 * self.noise_scale;
                    let shell: f64 = points.iter().map(|(c, o)| near(q, *c, *o) + noise).sum();
                    if shell < outer {
                        continue;
                    }
                    let block = if shell >= fill {
                        self.fill.get(w, r, q)
                    } else if cracked && cracks.iter().map(|c| near(q, *c, self.crack_offset) + noise).sum::<f64>() >= crack {
                        state::AIR
                    } else if shell >= inner {
                        let bud = (r.float() as f64) < self.budding_chance;
                        let s = if bud { &self.budding } else { &self.inner }.get(w, r, q);
                        if (!self.on_budding || bud) && (r.float() as f64) < self.crystal_chance {
                            buds.push(q);
                        }
                        s
                    } else if shell >= middle {
                        self.middle.get(w, r, q)
                    } else {
                        self.outer.get(w, r, q)
                    };
                    if !self.keep.has(w.get(q)) {
                        w.set(q, block);
                    }
                }
            }
        }
        for b in buds {
            let crystal = self.crystals[r.int(self.crystals.len() as i32) as usize];
            for d in 0..6 {
                let q = step(b, d, 1);
                let old = w.get(q);
                if info(old).is(flag::AIR) || is_water(old) && info(old).fluid_amount() == 8 {
                    let s = with(with(crystal, "facing", NAMES[d]), "waterlogged", if info(old).fluid_source() { "true" } else { "false" });
                    w.set(q, s);
                    break;
                }
            }
        }
        true
    }
}

/// What a dripstone-like formation is made of.
struct Stone {
    base: State,
    tip: State,
    replaceable: Set,
    attached: bool,
}

impl Stone {
    fn parse(j: &Value) -> Option<Self> {
        Some(Self {
            base: state_of(&j["base_block"])?,
            tip: state_of(&j["pointed_block"])?,
            replaceable: Set::parse(&j["replaceable_blocks"])?,
            attached: j["placement_options"]["base_block_transformer"] == "set_attached",
        })
    }
    fn is_base(&self, s: State) -> bool {
        info(s).block == info(self.base).block || self.replaceable.has(s)
    }
    fn fill(&self, w: &mut Region, p: BlockPos) -> bool {
        self.replaceable.has(w.get(p)) && w.set(p, self.base)
    }
    fn grow(&self, w: &mut Region, p: BlockPos, dir: Dir, length: i32, merged: bool) {
        if !self.is_base(w.get(step(p, dir ^ 1, 1))) {
            return;
        }
        for i in 0..length {
            let thickness = match length - i {
                1 if merged => "tip_merge",
                1 => "tip",
                2 => "frustum",
                _ if i == 0 => "base",
                _ => "middle",
            };
            let q = step(p, dir, i);
            let s = with(with(self.tip, "vertical_direction", NAMES[dir]), "thickness", thickness);
            let s = with(s, "waterlogged", if w.water(q) { "true" } else { "false" });
            w.set(q, if i == 0 && self.attached { with(s, "attached", "true") } else { s });
        }
    }
}

/// Floor and ceiling of an open column around a point.
fn scan(w: &Region, p: BlockPos, range: i32, inside: impl Fn(State) -> bool, edge: impl Fn(State) -> bool) -> Option<(Option<i32>, Option<i32>)> {
    if !inside(w.get(p)) {
        return None;
    }
    let look = |d: Dir| {
        let mut q = p;
        for _ in 1..range {
            if !inside(w.get(q)) {
                break;
            }
            q = step(q, d, 1);
        }
        edge(w.get(q)).then_some(q.1)
    };
    let ceiling = look(UP);
    Some((look(DOWN), ceiling))
}

fn clamped_map(v: f64, lo: f64, hi: f64, a: f64, b: f64) -> f64 {
    let t = (v - lo) / (hi - lo);
    if t < 0.0 {
        a
    } else if t > 1.0 {
        b
    } else {
        a + t * (b - a)
    }
}

struct Cluster {
    stone: Stone,
    range: i32,
    height: IntP,
    radius: IntP,
    difference: i32,
    deviation: f32,
    layer: IntP,
    density: FloatP,
    wetness: FloatP,
    edge_chance: f64,
    edge: f64,
    center: f64,
    floor: bool,
    ceiling: bool,
    water: bool,
}

impl Cluster {
    fn free(&self, s: State) -> bool {
        info(s).is(flag::AIR) || self.water && is_water(s)
    }
    fn length(&self, r: &mut Rng, (x, z): (i32, i32), density: f32, max: i32) -> i32 {
        if r.float() > density {
            return 0;
        }
        let mean = clamped_map((x.abs() + z.abs()) as f64, 0.0, self.center, max as f64 / 2.0, 0.0) as f32;
        (mean + r.gaussian() as f32 * self.deviation).clamp(0.0, max as f32) as i32
    }
    fn layer(&self, w: &mut Region, r: &mut Rng, p: BlockPos, d: Dir) {
        for i in 0..self.layer.get(r) {
            if !self.stone.fill(w, step(p, d, i)) {
                break;
            }
        }
    }
    fn pool(&self, w: &Region, p: BlockPos) -> bool {
        let s = w.get(p);
        let wet = |p: BlockPos| w.tag(p, "base_stone_overworld") || w.water(p);
        let other = |b: State| info(s).block != info(b).block;
        !is_water(s) && other(self.stone.base) && other(self.stone.tip) && !w.water(above(p)) && [NORTH, EAST, SOUTH, WEST, DOWN].iter().all(|d| wet(step(p, *d, 1)))
    }
    #[allow(clippy::too_many_arguments)]
    fn column(&self, w: &mut Region, r: &mut Rng, p: BlockPos, at: (i32, i32), wetness: f32, chance: f64, height: i32, density: f32) {
        let Some((floor, ceiling)) = scan(w, p, self.range, |s| self.free(s), |s| !open(s)) else { return };
        let room = floor.zip(ceiling).map(|(f, c)| c - f - 1);
        let mut floor = floor.filter(|_| self.floor);
        let ceiling = ceiling.filter(|_| self.ceiling);
        if floor.is_none() && ceiling.is_none() {
            return;
        }
        let on = |y: i32| (p.0, y, p.2);
        if r.float() < wetness
            && let Some(f) = floor
            && self.pool(w, on(f))
        {
            w.set(on(f), state::WATER);
            floor = Some(f - 1);
        }
        let both = self.floor && self.ceiling;
        let max = if both { height } else { room.map_or(height, |h| h.min(height)) };
        let mut down = 0;
        let wanted = r.double() < chance;
        if let Some(c) = ceiling.filter(|c| wanted && !is_lava(w.get(on(*c)))) {
            self.layer(w, r, on(c), UP);
            let max = if let (true, Some(f)) = (both, floor) { height.min(c - f) } else { max };
            down = self.length(r, at, density, max);
        }
        let mut up = 0;
        let wanted = r.double() < chance;
        if let Some(f) = floor.filter(|f| wanted && !is_lava(w.get(on(*f)))) {
            self.layer(w, r, on(f), DOWN);
            up = if ceiling.is_some() { (down + r.range(-self.difference, self.difference)).max(0) } else { self.length(r, at, density, max) };
        }
        if let (Some(f), Some(c)) = (floor, ceiling)
            && c - down <= f + up
        {
            let bottom = r.range((c - down).max(f + 1), (f + up).min(c - 1) + 1);
            down = c - bottom;
            up = bottom - 1 - f;
        }
        let fits = |w: &Region, p: BlockPos, d: Dir, n: i32| (0..n).take_while(|i| self.free(w.get(step(p, d, *i)))).count() as i32;
        if let Some(c) = ceiling {
            down = fits(w, on(c - 1), DOWN, down);
        }
        if let Some(f) = floor {
            up = fits(w, on(f + 1), UP, up);
        }
        let merged = r.bool() && down > 0 && up > 0 && floor.zip(ceiling).is_some_and(|(f, c)| c - f - 1 == down + up);
        if let Some(c) = ceiling {
            self.stone.grow(w, on(c - 1), DOWN, down, merged);
        }
        if let Some(f) = floor {
            self.stone.grow(w, on(f + 1), UP, up, merged);
        }
    }
}

impl Feature for Cluster {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        if !open(w.get(p)) {
            return false;
        }
        let height = self.height.get(r);
        let (wetness, density) = (self.wetness.get(r), self.density.get(r));
        let (rx, rz) = (self.radius.get(r), self.radius.get(r));
        for x in -rx..=rx {
            for z in -rz..=rz {
                let edge = (rx - x.abs()).min(rz - z.abs()) as f64;
                let chance = clamped_map(edge, 0.0, self.edge, self.edge_chance, 1.0);
                self.column(w, r, add(p, x, 0, z), (x, z), wetness, chance, height, density);
            }
        }
        true
    }
}

struct Large {
    stone: Stone,
    range: i32,
    radius: (i32, i32),
    ratio: f32,
    scale: FloatP,
    blunt: [FloatP; 2],
    wind: FloatP,
    wind_radius: i32,
    wind_blunt: f64,
}

/// One cone of a large formation.
struct Cone {
    root: BlockPos,
    dir: Dir,
    radius: i32,
    blunt: f64,
    scale: f64,
}

impl Cone {
    fn height(&self, at: f32) -> i32 {
        let r = (at as f64).max(self.blunt) / self.radius as f64 * 0.384;
        let h = self.scale * (0.75 * r.powf(4.0 / 3.0) - r.powf(2.0 / 3.0) - r.ln() / 3.0);
        (h.max(0.0) / 0.384 * self.radius as f64) as i32
    }
    /// Moves the base into the rock, getting thinner where that is impossible.
    fn embed(&mut self, w: &Region, wind: &Wind) -> bool {
        let empty = |p: BlockPos| open(w.get(p)) || is_lava(w.get(p));
        while self.radius > 1 {
            for i in 0..self.height(0.0).min(10) {
                let root = step(self.root, self.dir ^ 1, i);
                if is_lava(w.get(root)) {
                    return false;
                }
                let c = wind.shift(root);
                let mut angle = 0f32;
                let mut inside = !empty(c);
                while inside && angle < std::f32::consts::TAU {
                    let (x, z) = ((cos(angle) * self.radius as f32) as i32, (sin(angle) * self.radius as f32) as i32);
                    inside = !empty(add(c, x, 0, z));
                    angle += 6.0 / self.radius as f32;
                }
                if inside {
                    self.root = root;
                    return true;
                }
            }
            self.radius /= 2;
        }
        false
    }
    fn build(&self, w: &mut Region, r: &mut Rng, wind: &Wind, block: State) {
        let n = self.radius;
        for x in -n..=n {
            for z in -n..=n {
                let far = ((x * x + z * z) as f32).sqrt();
                if far > n as f32 {
                    continue;
                }
                let mut height = self.height(far);
                if height <= 0 {
                    continue;
                }
                if (r.float() as f64) < 0.2 {
                    height = (height as f32 * (0.8 + r.float() * (1.0 - 0.8))) as i32;
                }
                let start = add(self.root, x, 0, z);
                let top = if self.dir == UP { w.height(Height::SurfaceBase, start.0, start.2) } else { i32::MAX };
                let mut out = false;
                for i in 0..height {
                    let q = step(start, self.dir, i);
                    if q.1 >= top {
                        break;
                    }
                    let q = wind.shift(q);
                    let s = w.get(q);
                    if open(s) || is_lava(s) {
                        out = true;
                        w.set(q, block);
                    } else if out && block_in_tag(s, "base_stone_overworld") {
                        break;
                    }
                }
            }
        }
    }
}

/// Bends large formations to one side.
struct Wind {
    y: i32,
    speed: (f64, f64),
    max: i32,
}

impl Wind {
    fn shift(&self, p: BlockPos) -> BlockPos {
        let dy = (self.y - p.1) as f64;
        let to = |s: f64| ((s * dy).floor() as i32).clamp(-self.max, self.max);
        add(p, to(self.speed.0), 0, to(self.speed.1))
    }
}

impl Feature for Large {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let edge = |s: State| self.stone.is_base(s) || is_lava(s);
        let Some((Some(floor), Some(ceiling))) = scan(w, p, self.range, open, edge) else { return false };
        let room = ceiling - floor - 1;
        if room < 4 {
            return false;
        }
        let max = ((room as f32 * self.ratio) as i32).clamp(self.radius.0, self.radius.1);
        let radius = r.range(self.radius.0, max);
        let mut cone = |y: i32, dir: Dir, blunt: &FloatP| Cone {
            root: (p.0, y, p.2),
            dir,
            radius,
            blunt: blunt.get(r) as f64,
            scale: self.scale.get(r) as f64,
        };
        let mut cones = [cone(ceiling - 1, DOWN, &self.blunt[0]), cone(floor + 1, UP, &self.blunt[1])];
        let mut wind = Wind { y: 0, speed: (0.0, 0.0), max: 0 };
        if cones.iter().all(|c| c.radius >= self.wind_radius && c.blunt >= self.wind_blunt) {
            let speed = self.wind.get(r);
            let angle = r.float() * std::f32::consts::PI;
            wind = Wind { y: p.1, speed: ((cos(angle) * speed) as f64, (sin(angle) * speed) as f64), max: 16 - radius };
        }
        let good = [cones[0].embed(w, &wind), cones[1].embed(w, &wind)];
        for (c, good) in cones.iter().zip(good) {
            if good {
                c.build(w, r, &wind, self.stone.base);
            }
        }
        true
    }
}

fn magma(range: i32, n: i32, chance: f32, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let Some((Some(floor), _)) = scan(w, p, range, is_water, |s| !is_water(s)) else { return false };
    let mut any = false;
    for z in -n..=n {
        for y in -n..=n {
            for x in -n..=n {
                let q = (p.0 + x, floor + y, p.2 + z);
                if r.float() < chance
                    && !open(w.get(q))
                    && w.opaque(below(q))
                    && HORIZONTAL.iter().all(|d| w.opaque(step(q, *d, 1)))
                {
                    any |= w.set(q, state::MAGMA_BLOCK);
                }
            }
        }
    }
    any
}

/// Basalt columns.
struct Columns {
    block: Pick,
    through: Test,
    free: Test,
    avoid: Set,
    cluster: IntP,
    count: IntP,
    reach: IntP,
    height: IntP,
}

impl Columns {
    fn stands(&self, w: &Region, p: BlockPos) -> bool {
        let s = w.get(below(p));
        self.free.check(w, p) && !info(s).is(flag::AIR) && !self.avoid.has(s)
    }
    fn start(&self, w: &Region, mut p: BlockPos, limit: i32) -> Option<BlockPos> {
        let falls = self.free.check(w, p);
        for _ in 0..limit {
            if falls {
                if p.1 <= w.min + 1 {
                    return None;
                }
                if self.stands(w, p) {
                    return Some(p);
                }
                p.1 -= 1;
            } else {
                let s = w.get(p);
                if p.1 >= w.end || self.avoid.has(s) {
                    return None;
                }
                if info(s).is(flag::AIR) {
                    return Some(p);
                }
                p.1 += 1;
            }
        }
        None
    }
}

impl Feature for Columns {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        if !self.stands(w, p) {
            return false;
        }
        let height = self.height.get(r);
        let around = height.min(self.cluster.get(r));
        let mut any = false;
        for _ in 0..self.count.get(r) {
            let x = r.int(around * 2 + 1) - around;
            r.int(1);
            let c = add(p, x, 0, r.int(around * 2 + 1) - around);
            let tall = height - manhattan(c, p);
            if tall < 0 {
                continue;
            }
            let n = self.reach.get(r);
            for z in -n..=n {
                for x in -n..=n {
                    let far = x.abs() + z.abs();
                    let Some(mut q) = self.start(w, add(c, x, 0, z), far) else { continue };
                    for _ in 0..=tall - far / 2 {
                        if self.free.check(w, q) {
                            let s = self.block.get(w, r, q);
                            any |= w.set(q, s);
                        } else if !self.through.check(w, q) {
                            break;
                        }
                        q.1 += 1;
                    }
                }
            }
        }
        any
    }
}

fn coral_claw(piece: &Placed, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    if !piece.place(w, r, p) {
        return false;
    }
    let to = random_horizontal(r);
    let n = r.int(2) as usize + 2;
    let mut dirs = [to, clockwise(to), clockwise(to) ^ 1];
    r.shuffle(&mut dirs);
    for d in &dirs[..n] {
        let sideways = r.int(2) + 1;
        let mut q = step(p, *d, 1);
        let (dir, length) = if *d == to {
            (to, r.int(3) + 2)
        } else {
            q = above(q);
            let dir = [*d, UP][r.int(2) as usize];
            (dir, r.int(3) + 3)
        };
        for _ in 0..sideways {
            if !piece.place(w, r, q) {
                break;
            }
            q = step(q, dir, 1);
        }
        q = above(step(q, dir ^ 1, 1));
        for _ in 0..length {
            q = step(q, to, 1);
            if !piece.place(w, r, q) {
                break;
            }
            if r.float() < 0.25 {
                q = above(q);
            }
        }
    }
    true
}

fn coral_tree(piece: &Placed, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let height = r.int(3) + 1;
    for y in 0..height {
        if !piece.place(w, r, add(p, 0, y, 0)) {
            return true;
        }
    }
    let n = r.int(3) as usize + 2;
    let mut dirs = HORIZONTAL;
    r.shuffle(&mut dirs);
    for d in &dirs[..n] {
        let mut q = step(add(p, 0, height, 0), *d, 1);
        let mut run = 0;
        for j in 0..r.int(5) + 2 {
            if !piece.place(w, r, q) {
                break;
            }
            run += 1;
            q = above(q);
            if j == 0 || run >= 2 && r.float() < 0.25 {
                q = step(q, *d, 1);
                run = 0;
            }
        }
    }
    true
}

/// Sculk creeps over the rock around the start, with veins at its edge.
fn sculk(charge: i32, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    if !open(w.get(p)) || !(0..6).any(|d| info(w.get(step(p, d, 1))).is(flag::SOLID)) {
        return false;
    }
    let bare = |w: &Region, q: BlockPos| (0..6).any(|d| open(w.get(step(q, d, 1))));
    let mut edge: Vec<BlockPos> = (0..6).map(|d| step(p, d, 1)).filter(|q| w.tag(*q, "sculk_replaceable_world_gen")).collect();
    let mut left = charge / 2;
    while left > 0 && !edge.is_empty() {
        let i = r.int(edge.len() as i32) as usize;
        let q = edge.swap_remove(i);
        left -= 1;
        if !w.tag(q, "sculk_replaceable_world_gen") || !bare(w, q) {
            continue;
        }
        w.set(q, state::SCULK);
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    let n = add(q, x, y, z);
                    if (x.abs() + y.abs() + z.abs()) < 3 && w.tag(n, "sculk_replaceable_world_gen") && bare(w, n) {
                        edge.push(n);
                    }
                }
            }
        }
    }
    for q in edge {
        if !w.tag(q, "sculk_replaceable_world_gen") {
            continue;
        }
        for d in 0..6 {
            let n = step(q, d, 1);
            let old = w.get(n);
            let vein = info(old).block == info(state::SCULK_VEIN).block;
            if (info(old).is(flag::AIR) || vein || w.water_source(n) && is_water(old)) && w.sturdy(q, d) && r.int(2) == 0 {
                let s = if vein { old } else { with(state::SCULK_VEIN, "waterlogged", if is_water(old) { "true" } else { "false" }) };
                w.set(n, with(s, NAMES[d ^ 1], "true"));
            }
        }
    }
    true
}

/// A crack in an ice field, with water at the bottom.
struct Crevasse {
    width: f32,
    length: i32,
    least: usize,
    search: [i32; 2],
    twist: f32,
    taper: f32,
    turn: f32,
    depth: IntP,
    fill: IntP,
    surface: Pick,
    fluid: Pick,
    carvable: Test,
    barrier: Test,
}

/// Carved columns: surface height, surface block, depth.
type Cracks = BTreeMap<(i32, i32), (i32, State, i32)>;

impl Crevasse {
    fn top(&self, w: &Region, p: BlockPos, range: i32) -> Option<i32> {
        let start = p.1 + range / 2;
        (w.min.max(start - range)..=start).rev().find(|y| w.is_air((p.0, y + 1, p.2)) && self.carvable.check(w, (p.0, *y, p.2)))
    }
    fn branch(&self, out: &mut Cracks, w: &Region, r: &mut Rng, p: BlockPos, depth: i32, mut yaw: f32) {
        let (mut x, mut z, mut y) = (p.0 as f64, p.2 as f64, p.1);
        let mut turning = 0f32;
        for i in 0..self.length / 2 {
            x += (yaw as f64).cos();
            z += (yaw as f64).sin();
            let side = r.gaussian() as f32;
            turning = turning * 0.5 + side * r.float() * self.twist;
            yaw += turning * self.turn;
            let (bx, bz) = (x.floor() as i32, z.floor() as i32);
            let Some(top) = self.top(w, (bx, y, bz), self.search[0]) else { continue };
            y = top;
            let taper = 1.0 - i as f32 / (self.length / 2) as f32 * self.taper;
            let radius = (self.width * 0.5 * taper).max(0.5);
            let deepest = ((depth as f32 * taper) as i32).max(1);
            let n = radius.ceil() as i32;
            for dx in -n..=n {
                for dz in -n..=n {
                    let (cx, cz) = (bx + dx, bz + dz);
                    if (dx * dx + dz * dz) as f32 > radius * radius || out.contains_key(&(cx, cz)) {
                        continue;
                    }
                    if let Some(t) = self.top(w, (cx, top, cz), self.search[1]) {
                        let d = (1..deepest).take_while(|d| self.carvable.check(w, (cx, t - d, cz))).count() as i32;
                        out.insert((cx, cz), (t, w.get((cx, t, cz)), d));
                    }
                }
            }
        }
    }
}

impl Feature for Crevasse {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let depth = self.depth.get(r);
        if p.1 <= w.min + depth {
            return false;
        }
        let yaw = r.float() * std::f32::consts::TAU;
        let fill = self.fill.get(r);
        let mut all = Cracks::new();
        for i in 0..2 {
            self.branch(&mut all, w, r, p, depth, yaw + i as f32 * std::f32::consts::PI);
        }
        // only what hangs together without steps
        let side = |c: (i32, i32), d: Dir| (c.0 + STEP[d].0, c.1 + STEP[d].2);
        let steep = |c: (i32, i32)| HORIZONTAL.iter().any(|d| all.get(&side(c, *d)).is_some_and(|n| (n.0 - all[&c].0).abs() > 1));
        let mut cracks = Cracks::new();
        let mut queue = vec![(p.0, p.2)];
        while let Some(c) = queue.pop() {
            if all.contains_key(&c) && !cracks.contains_key(&c) && !steep(c) {
                cracks.insert(c, all[&c]);
                queue.extend(HORIZONTAL.iter().map(|d| side(c, *d)));
            }
        }
        if cracks.len() < self.least.max(1) {
            return false;
        }
        let level = (p.1 - fill).min(cracks.values().map(|c| c.0).min().unwrap_or(0) - 1);
        for ((x, z), (top, old, depth)) in &cracks {
            let bottom = top - depth;
            let mut any = false;
            for y in (bottom..=*top).rev() {
                let q = (*x, y, *z);
                let fluid = self.fluid.optional(w, r, q).filter(|_| y <= level);
                if fluid.is_none() && HORIZONTAL.iter().any(|d| info(w.get(step(q, *d, 1))).fluid != 0) {
                    break;
                }
                let new = fluid.unwrap_or(state::AIR);
                let seal = |w: &mut Region, n: BlockPos| {
                    if !self.barrier.check(w, n) && info(w.get(n)).block != info(new).block {
                        w.set(n, *old);
                    }
                };
                for d in HORIZONTAL {
                    let n = step(q, d, 1);
                    if !cracks.get(&(n.0, n.2)).is_some_and(|c| (c.0 - c.2..=c.0).contains(&y)) {
                        seal(w, n);
                    }
                }
                w.set(q, new);
                if fluid.is_some() && y == bottom {
                    seal(w, below(q));
                }
                any = true;
            }
            if any && let Some(s) = self.surface.optional(w, r, (*x, *top, *z)) {
                w.set((*x, *top, *z), s);
            }
        }
        true
    }
}

/// An obsidian pillar of the main end island.
struct Spike {
    x: i32,
    z: i32,
    radius: i32,
    height: i32,
    guarded: bool,
}

fn spikes(seed: i64) -> Vec<Spike> {
    let key = Rng::legacy(seed).long() & 65535;
    let mut sizes: [i32; 10] = std::array::from_fn(|i| i as i32);
    Rng::legacy(key).shuffle(&mut sizes);
    let pi = std::f64::consts::PI;
    (0..10)
        .map(|i| {
            let angle = 2.0 * (-pi + pi / 10.0 * i as f64);
            let size = sizes[i];
            Spike {
                x: (42.0 * angle.cos()).floor() as i32,
                z: (42.0 * angle.sin()).floor() as i32,
                radius: 2 + size / 3,
                height: 76 + size * 3,
                guarded: size == 1 || size == 2,
            }
        })
        .collect()
}

impl Spike {
    fn build(&self, w: &mut Region, r: &mut Rng) {
        let n = self.radius;
        for x in -n..=n {
            for z in -n..=n {
                for y in w.min..=self.height + 10 {
                    let q = (self.x + x, y, self.z + z);
                    if x * x + z * z <= n * n + 1 && y < self.height {
                        w.set(q, state::OBSIDIAN);
                    } else if y > 65 {
                        w.set(q, state::AIR);
                    }
                }
            }
        }
        if self.guarded {
            for x in -2..=2i32 {
                for z in -2..=2i32 {
                    for y in 0..=3 {
                        if x.abs() != 2 && z.abs() != 2 && y != 3 {
                            continue;
                        }
                        let (ex, ez) = (x.abs() == 2 || y == 3, z.abs() == 2 || y == 3);
                        let on = [("north", ex && z != -2), ("south", ex && z != 2), ("west", ez && x != -2), ("east", ez && x != 2)];
                        let bars = on.iter().fold(state::IRON_BARS, |s, (k, v)| with(s, k, if *v { "true" } else { "false" }));
                        w.set((self.x + x, self.height + y, self.z + z), bars);
                    }
                }
            }
        }
        let top = (self.x, self.height + 1, self.z);
        w.set(below(top), state::BEDROCK);
        w.set(top, state::FIRE);
        let double = |v: f64| Nbt::Double(v);
        w.mobs.push(Nbt::Compound(vec![
            ("id".into(), Nbt::String("minecraft:end_crystal".into())),
            ("Pos".into(), Nbt::List(vec![double(top.0 as f64 + 0.5), double(top.1 as f64), double(top.2 as f64 + 0.5)])),
            ("Rotation".into(), Nbt::List(vec![Nbt::Float(r.float() * 360.0), Nbt::Float(0.0)])),
            ("ShowBottom".into(), Nbt::Byte(1)),
        ]));
    }
}

