//! Feature types: how the things of the data are built in the world.
use crate::blocks::{Pick, Set, Test, survives};
use crate::data::state_of;
use crate::placement::{Loader, Placed};
use crate::providers::{IntP, Weighted, float};
use crate::region::*;
use crate::rng::Rng;
use crate::template::{Options, Pose, Process, Template, Turn, turn};
use gourd_data::{State, block_of, flag, info, prop, prop_on, state, with};
use gourd_world::BlockPos;
use serde_json::Value;
use std::sync::Arc;

pub trait Feature: Send + Sync {
    /// Returns whether something was built.
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool;
}

impl<F: Fn(&mut Region, &mut Rng, BlockPos) -> bool + Send + Sync> Feature for F {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        self(w, r, p)
    }
}

pub type Made = Option<Arc<dyn Feature>>;

/// Wraps a closure, giving its arguments their types.
pub fn make(f: impl Fn(&mut Region, &mut Rng, BlockPos) -> bool + Send + Sync + 'static) -> Made {
    Some(Arc::new(f))
}

pub fn parse(j: &Value, l: &Loader) -> Made {
    let h = l.heights;
    let pick = |k: &str| Pick::parse(&j[k], h);
    let test = |k: &str| Test::parse(&j[k], h);
    let int = |k: &str| IntP::parse(&j[k]);
    let list = |k: &str| j[k].as_array()?.iter().map(|f| l.placed(f)).collect::<Option<Vec<_>>>();
    match j["type"].as_str()? {
        "simple_block" => {
            let to = pick("to_place")?;
            make(move |w, r, p| simple_block(&to, w, r, p))
        }
        "block_column" => {
            let layers = j["layers"]
                .as_array()?
                .iter()
                .map(|l| Some((IntP::parse(&l["height"])?, Pick::parse(&l["provider"], h)?)))
                .collect::<Option<Vec<_>>>()?;
            let (dir, allowed, tip) = (dir_of(j["direction"].as_str()?)?, test("allowed_placement")?, j["prioritize_tip"] == true);
            make(move |w, r, p| column(&layers, dir, &allowed, tip, w, r, p))
        }
        "random_selector" => {
            let options =
                j["features"].as_array()?.iter().map(|e| Some((float(&e["chance"]), l.placed(&e["feature"])?))).collect::<Option<Vec<_>>>()?;
            let default = l.placed(&j["default"])?;
            make(move |w, r, p| options.iter().find(|o| r.float() < o.0).map_or(&default, |o| &o.1).place(w, r, p))
        }
        "template" => {
            let entry = |e: &Value| {
                let turns = e["rotations"].as_array().map(|a| a.iter().map(turn_of).collect::<Option<Vec<_>>>());
                Some((Template::get(e["id"].as_str()?)?, turns.unwrap_or_else(|| Some(vec![0, 1, 2, 3]))?))
            };
            let options = Weighted::parse(&j["templates"], entry)?;
            let steps = Process::list(&j["processors"])?;
            let seed = l.seed;
            make(move |w, r, p| {
                let (template, turns) = options.pick(r);
                let t = turns[r.int(turns.len() as i32) as usize];
                let o = turn((-(template.size[0] / 2), 0, -(template.size[2] / 2)), t);
                let at = add(p, o.0, o.1, o.2);
                let clip = w.reach(16);
                template.place(
                    w,
                    r,
                    Pose::new(at, t),
                    &Options { steps: &steps, clip, water: true, center: at, shared: true, seed, known: true, mobs: true },
                );
                true
            })
        }
        "fossil" => {
            let templates = |k: &str| j[k].as_array()?.iter().map(|n| Template::get(n.as_str()?)).collect::<Option<Vec<_>>>();
            let (bones, ores) = (templates("fossil_structures")?, templates("overlay_structures")?);
            let steps = [Process::list(&j["fossil_processors"])?, Process::list(&j["overlay_processors"])?];
            let (open, seed) = (j["max_empty_corners_allowed"].as_i64()? as i32, l.seed);
            make(move |w, r, p| {
                let t = r.int(4);
                let i = r.int(bones.len() as i32) as usize;
                let b = bones[i].bounds((0, 0, 0), t);
                let size = [0, 2].map(|a| b.max[a] - b.min[a] + 1);
                let low = add(p, -size[0] / 2, 0, -size[1] / 2);
                let columns = (0..size[0]).flat_map(|x| (0..size[1]).map(move |z| (low.0 + x, low.2 + z)));
                let ground = columns.map(|(x, z)| w.height(Height::FloorBase, x, z)).fold(p.1, i32::min);
                let y = (ground - 15 - r.int(10)).max(w.min + 10);
                let at = (low.0 - b.min[0], y, low.2 - b.min[2]);
                let b = b.shift(at);
                let corners = (0..8).map(|c| std::array::from_fn(|a| if c >> a & 1 == 0 { b.min[a] } else { b.max[a] }));
                let empty = |[x, y, z]: [i32; 3]| {
                    let i = info(w.get((x, y, z)));
                    i.is(flag::AIR) || i.block == info(state::WATER).block || i.block == info(state::LAVA).block
                };
                if corners.filter(|c| empty(*c)).count() as i32 > open {
                    return false;
                }
                let clip = w.reach(16);
                for (template, steps) in [&bones[i], &ores[i]].into_iter().zip(&steps) {
                    template.place(
                        w,
                        r,
                        Pose::new(at, t),
                        &Options { steps, clip, water: true, center: at, shared: true, seed, known: true, mobs: true },
                    );
                }
                true
            })
        }
        "simple_random_selector" => {
            let options = list("features")?;
            make(move |w, r, p| options[r.int(options.len() as i32) as usize].place(w, r, p))
        }
        "weighted_random_selector" => {
            let options = Weighted::parse(&j["features"], |f| l.placed(f))?;
            make(move |w, r, p| options.pick(r).place(w, r, p))
        }
        "random_boolean_selector" => {
            let (yes, no) = (l.placed(&j["feature_true"])?, l.placed(&j["feature_false"])?);
            make(move |w, r, p| if r.bool() { &yes } else { &no }.place(w, r, p))
        }
        "sequence" => {
            let all = list("features")?;
            make(move |w, r, p| all.iter().all(|f| f.place(w, r, p)))
        }
        "overlay" => {
            let all = list("features")?;
            make(move |w, r, p| all.iter().fold(false, |any, f| f.place(w, r, p) | any))
        }
        "vegetation_patch" => Some(Arc::new(Patch::parse(j, l, false)?)),
        "waterlogged_vegetation_patch" => Some(Arc::new(Patch::parse(j, l, true)?)),
        "spring_feature" => {
            let fluid = if j["state"]["id"] == "lava" { state::LAVA } else { state::WATER };
            let (valid, ground) = (Set::parse(&j["valid_blocks"])?, j["requires_block_below"] != false);
            let (rocks, holes) = (j["rock_count"].as_i64().unwrap_or(4) as usize, j["hole_count"].as_i64().unwrap_or(1) as usize);
            make(move |w, _, p| {
                let here = w.get(p);
                if !valid.has(w.get(above(p))) || ground && !valid.has(w.get(below(p))) || !info(here).is(flag::AIR) && !valid.has(here) {
                    return false;
                }
                let around = [WEST, EAST, NORTH, SOUTH, DOWN].map(|d| step(p, d, 1));
                let fits =
                    around.iter().filter(|q| valid.has(w.get(**q))).count() == rocks && around.iter().filter(|q| w.is_air(**q)).count() == holes;
                if fits && w.set(p, fluid) {
                    w.flows.push(p);
                }
                fits
            })
        }
        "block_pile" => {
            let block = pick("state_provider")?;
            make(move |w, r, p| pile(&block, w, r, p))
        }
        "disk" => {
            let (block, target, radius) = (pick("state_provider")?, test("target")?, int("radius")?);
            let half = j["half_height"].as_i64()? as i32;
            make(move |w, r, p| {
                let n = radius.get(r);
                let mut any = false;
                for z in -n..=n {
                    for x in -n..=n {
                        if x * x + z * z > n * n {
                            continue;
                        }
                        for y in (-half..=half).rev() {
                            let q = add(p, x, y, z);
                            if target.check(w, q)
                                && let Some(s) = block.optional(w, r, q)
                            {
                                any |= w.set(q, s);
                            }
                        }
                    }
                }
                any
            })
        }
        "ore" => {
            let o = Ore::parse(j)?;
            make(move |w, r, p| o.vein(w, r, p))
        }
        "scattered_ore" => {
            let o = Ore::parse(j)?;
            make(move |w, r, p| o.scatter(w, r, p))
        }
        "bamboo" => {
            let podzol = float(&j["probability"]);
            make(move |w, r, p| bamboo(podzol, w, r, p))
        }
        "multiface_growth" => {
            let on = |k: &str| j[k] == true;
            let mut faces = vec![];
            if on("can_place_on_ceiling") {
                faces.push(UP);
            }
            if on("can_place_on_floor") {
                faces.push(DOWN);
            }
            if on("can_place_on_wall") {
                faces.extend(HORIZONTAL);
            }
            let g = Growth {
                block: gourd_data::block_by_name(j["block"].as_str()?)?.default,
                range: j["search_range"].as_i64().unwrap_or(10) as i32,
                spread: j["chance_of_spreading"].as_f64().unwrap_or(0.5) as f32,
                on: Set::parse(&j["can_be_placed_on"])?,
                faces,
            };
            Some(Arc::new(g))
        }
        "root_system" => Some(Arc::new(Roots::parse(j, l)?)),
        "netherrack_replace_blobs" => {
            let (new, old, radius) = (state_of(&j["state"])?, state_of(&j["target"])?, int("radius")?);
            make(move |w, r, p| replace_blob(new, info(old).block, &radius, w, r, p))
        }
        "end_island" => make(|w, r, p| {
            let mut size = r.int(3) as f32 + 4.0;
            let mut y = 0;
            while size > 0.5 {
                for x in (-size).floor() as i32..=size.ceil() as i32 {
                    for z in (-size).floor() as i32..=size.ceil() as i32 {
                        if (x * x + z * z) as f32 <= (size + 1.0) * (size + 1.0) {
                            w.set(add(p, x, y, z), state::END_STONE);
                        }
                    }
                }
                size -= r.int(2) as f32 + 0.5;
                y -= 1;
            }
            true
        }),
        _ => crate::shapes::parse(j, l).or_else(|| crate::caves::parse(j, l)).or_else(|| crate::tree::parse(j, l)),
    }
}

fn waterlogged(w: &Region, s: State, p: BlockPos) -> State {
    with(s, "waterlogged", if w.water(p) { "true" } else { "false" })
}

pub fn double_plant(w: &mut Region, s: State, p: BlockPos) {
    let q = above(p);
    let upper = waterlogged(w, with(s, "half", "upper"), q);
    let lower = waterlogged(w, with(s, "half", "lower"), p);
    w.set(p, lower);
    w.set(q, upper);
}

pub fn is_double_plant(s: State) -> bool {
    matches!(block_of(s).class, "DoublePlantBlock" | "TallFlowerBlock" | "TallSeagrassBlock" | "SmallDripleafBlock" | "PitcherCropBlock")
}

fn simple_block(to: &Pick, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let Some(s) = to.optional(w, r, p) else { return false };
    if !survives(w, s, p) {
        return false;
    }
    if is_double_plant(s) {
        let up = info(w.get(above(p)));
        if !up.is(flag::AIR) && (info(s).fluid != up.fluid || !up.is(flag::REPLACEABLE)) {
            return false;
        }
        double_plant(w, s, p);
    } else if block_of(s).class == "MossyCarpetBlock" {
        moss_carpet(w, block_of(s).default, p);
    } else {
        w.set(p, s);
    }
    true
}

/// Pale moss climbs neighbouring walls.
fn moss_carpet(w: &mut Region, carpet: State, p: BlockPos) {
    let block = info(carpet).block;
    let shaped = |w: &Region, s: State, p: BlockPos| {
        HORIZONTAL.iter().fold(s, |s, d| {
            let side = if !w.sturdy(step(p, *d, 1), d ^ 1) {
                "none"
            } else {
                let (up, down) = (w.get(above(p)), w.get(below(p)));
                let climbs = |s: State| info(s).block == block && prop(s, NAMES[*d]) != Some("none");
                if !prop_on(s, "bottom") && info(down).block == block && !climbs(down) {
                    "none"
                } else if climbs(up) && !prop_on(up, "bottom") {
                    "tall"
                } else {
                    "low"
                }
            };
            with(s, NAMES[*d], side)
        })
    };
    let s = shaped(w, carpet, p);
    w.set(p, s);
    let q = above(p);
    let old = w.get(q);
    let is_carpet = info(old).block == block;
    if is_carpet && prop_on(old, "bottom") || !is_carpet && !info(old).is(flag::REPLACEABLE) {
        return;
    }
    let mut top = shaped(w, with(carpet, "bottom", "false"), q);
    for d in HORIZONTAL {
        if prop(top, NAMES[d]) != Some("none") && !w.random.bool() {
            top = with(top, NAMES[d], "none");
        }
    }
    if HORIZONTAL.iter().any(|d| prop(top, NAMES[*d]) != Some("none")) && top != old {
        w.set(q, top);
        let s = shaped(w, s, p);
        w.set(p, s);
    }
}

fn column(layers: &[(IntP, Pick)], dir: Dir, allowed: &Test, tip: bool, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let mut heights: Vec<i32> = layers.iter().map(|l| l.0.get(r)).collect();
    let total: i32 = heights.iter().sum();
    if total == 0 {
        return false;
    }
    let free = (1..=total).take_while(|i| allowed.check(w, step(p, dir, *i))).count() as i32;
    let mut cut = total - free;
    let n = heights.len();
    for i in 0..n {
        let h = &mut heights[if tip { i } else { n - 1 - i }];
        let c = cut.min(*h);
        *h -= c;
        cut -= c;
    }
    let mut q = p;
    for ((_, block), h) in layers.iter().zip(heights) {
        for _ in 0..h {
            let s = block.get(w, r, q);
            w.set(q, s);
            q = step(q, dir, 1);
        }
    }
    true
}

fn pile(block: &Pick, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    if p.1 < w.min + 5 {
        return false;
    }
    let (rx, rz) = (2 + r.int(2), 2 + r.int(2));
    for z in -rz..=rz {
        for y in 0..=1 {
            for x in -rx..=rx {
                let q = add(p, x, y, z);
                let near = (x * x + z * z) as f32 <= r.float() * 10.0 - r.float() * 6.0;
                if (near || (r.float() as f64) < 0.031) && w.is_air(q) {
                    let on = w.get(below(q));
                    let fits = if block_of(on).name == "dirt_path" { r.bool() } else { info(on).face_sturdy(UP) };
                    if fits {
                        let s = block.get(w, r, q);
                        w.set(q, s);
                    }
                }
            }
        }
    }
    true
}

/// Ground with plants on it, on cave floors or ceilings.
struct Patch {
    replaceable: Set,
    ground: Pick,
    plants: Arc<Placed>,
    /// Into the ground.
    dir: Dir,
    depth: IntP,
    extra_bottom: f32,
    range: i32,
    chance: f32,
    radius: IntP,
    extra_edge: f32,
    water: bool,
}

impl Patch {
    fn parse(j: &Value, l: &Loader, water: bool) -> Option<Self> {
        Some(Self {
            replaceable: Set::parse(&j["replaceable"])?,
            ground: Pick::parse(&j["ground_state"], l.heights)?,
            plants: l.placed(&j["vegetation_feature"])?,
            dir: if j["surface"] == "ceiling" { UP } else { DOWN },
            depth: IntP::parse(&j["depth"])?,
            extra_bottom: float(&j["extra_bottom_block_chance"]),
            range: j["vertical_range"].as_i64()? as i32,
            chance: float(&j["vegetation_chance"]),
            radius: IntP::parse(&j["xz_radius"])?,
            extra_edge: float(&j["extra_edge_column_chance"]),
            water,
        })
    }
    fn ground(&self, w: &mut Region, r: &mut Rng, mut p: BlockPos, depth: i32) -> bool {
        for i in 0..depth {
            let (new, old) = (self.ground.get(w, r, p), w.get(p));
            if info(new).block != info(old).block {
                if !self.replaceable.has(old) {
                    return i != 0;
                }
                w.set(p, new);
                p = step(p, self.dir, 1);
            }
        }
        true
    }
}

impl Feature for Patch {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let (rx, rz) = (self.radius.get(r) + 1, self.radius.get(r) + 1);
        let (inward, outward) = (self.dir, self.dir ^ 1);
        let mut spots = PosSet::default();
        for x in -rx..=rx {
            for z in -rz..=rz {
                match (x.abs() == rx, z.abs() == rz) {
                    (true, true) => continue,
                    (false, false) => {}
                    _ if self.extra_edge == 0.0 || r.float() > self.extra_edge => continue,
                    _ => {}
                }
                let mut q = add(p, x, 0, z);
                for _ in 0..self.range {
                    if !w.is_air(q) {
                        break;
                    }
                    q = step(q, inward, 1);
                }
                for _ in 0..self.range {
                    if w.is_air(q) {
                        break;
                    }
                    q = step(q, outward, 1);
                }
                let g = step(q, inward, 1);
                if w.is_air(q) && w.sturdy(g, outward) {
                    let depth = self.depth.get(r) + (self.extra_bottom > 0.0 && r.float() < self.extra_bottom) as i32;
                    if self.ground(w, r, g, depth) {
                        spots.insert(g);
                    }
                }
            }
        }
        if self.water {
            let mut pools = PosSet::default();
            for g in spots.list() {
                if [NORTH, EAST, SOUTH, WEST, DOWN].iter().all(|d| w.sturdy(step(g, *d, 1), d ^ 1)) {
                    pools.insert(g);
                }
            }
            spots = pools;
            for g in spots.list() {
                w.set(g, state::WATER);
            }
        }
        for g in spots.list() {
            if self.chance > 0.0 && r.float() < self.chance {
                let from = if self.water { below(g) } else { g };
                let q = step(from, outward, 1);
                if self.plants.place(w, r, q) && self.water {
                    let s = with(w.get(g), "waterlogged", "true");
                    w.set(g, s);
                }
            }
        }
        !spots.is_empty()
    }
}

struct Ore {
    targets: Vec<(Rule, State)>,
    size: i32,
    /// Chance to leave out blocks that would be visible.
    hidden: f32,
}

fn turn_of(j: &Value) -> Option<Turn> {
    ["none", "clockwise_90", "180", "counterclockwise_90"].iter().position(|n| j == n).map(|t| t as Turn)
}

pub enum Rule {
    Always,
    Set(Set),
    State(State),
    Random(Set, f32),
    Height(i32, i32),
    All(Vec<Rule>),
    Any(Vec<Rule>),
}

impl Rule {
    pub fn parse(j: &Value) -> Option<Self> {
        let rules = || j["rules"].as_array()?.iter().map(Self::parse).collect::<Option<Vec<_>>>();
        let int = |k: &str| j[k].as_i64().map(|v| v as i32);
        Some(match j["predicate_type"].as_str()? {
            "height_match" => Rule::Height(int("min_inclusive")?, int("max_inclusive")?),
            "all_of" => Rule::All(rules()?),
            "any_of" => Rule::Any(rules()?),
            "always_true" => Rule::Always,
            "tag_match" => Rule::Set(Set::tag(j["tag"].as_str()?)),
            "block_match" => Rule::Set(Set::parse(&j["block"])?),
            "random_block_match" => Rule::Random(Set::parse(&j["block"])?, float(&j["probability"])),
            "blockstate_match" => Rule::State(state_of(&j["block_state"])?),
            _ => return None,
        })
    }
    pub fn check(&self, s: State, y: i32, r: &mut Rng) -> bool {
        match self {
            Rule::Always => true,
            Rule::Set(b) => b.has(s),
            Rule::State(b) => s == *b,
            Rule::Random(b, chance) => b.has(s) && r.float() < *chance,
            Rule::Height(lo, hi) => (*lo..=*hi).contains(&y),
            Rule::All(v) => v.iter().all(|t| t.check(s, y, r)),
            Rule::Any(v) => v.iter().any(|t| t.check(s, y, r)),
        }
    }
}

impl Ore {
    fn parse(j: &Value) -> Option<Self> {
        Some(Self {
            targets: j["targets"].as_array()?.iter().map(|t| Some((Rule::parse(&t["target"])?, state_of(&t["state"])?))).collect::<Option<_>>()?,
            size: j["size"].as_i64()? as i32,
            hidden: float(&j["discard_chance_on_air_exposure"]),
        })
    }
    fn turn(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let old = w.get(p);
        let Some((_, new)) = self.targets.iter().find(|t| t.0.check(old, p.1, r)) else { return false };
        let ignore_air = self.hidden <= 0.0 || self.hidden < 1.0 && r.float() >= self.hidden;
        if !ignore_air && (0..6).any(|d| w.is_air(step(p, d, 1))) {
            return false;
        }
        w.swap(p, *new);
        true
    }
    fn scatter(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        for i in 0..r.int(self.size + 1) {
            let mut offset = || ((r.float() - r.float()) * i.min(7) as f32 + 0.5).floor() as i32;
            let (x, y, z) = (offset(), offset(), offset());
            self.turn(w, r, add(p, x, y, z));
        }
        true
    }
    /// A row of balls along a line.
    fn vein(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let angle = r.float() * std::f32::consts::PI;
        let spread = self.size as f32 / 8.0;
        let reach = ((self.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
        let (dx, dz) = ((angle as f64).sin() * spread as f64, (angle as f64).cos() * spread as f64);
        let (x0, x1) = (p.0 as f64 + dx, p.0 as f64 - dx);
        let (z0, z1) = (p.2 as f64 + dz, p.2 as f64 - dz);
        let y0 = (p.1 + r.int(3) - 2) as f64;
        let y1 = (p.1 + r.int(3) - 2) as f64;
        let side = 2 * (spread.ceil() as i32 + reach);
        let (sx, sy, sz) = (p.0 - side / 2, p.1 - 2 - reach, p.2 - side / 2);
        if !(sx..sx + side).any(|x| (sz..sz + side).any(|z| w.height(Height::FloorBase, x, z) >= sy)) {
            return false;
        }
        let n = self.size as usize;
        let mut largest = 0f64;
        let mut balls: Vec<[f64; 4]> = (0..n)
            .map(|i| {
                let t = i as f32 / self.size as f32;
                let lerp = |a: f64, b: f64| a + t as f64 * (b - a);
                let s = r.double() * self.size as f64 / 16.0;
                let radius = ((crate::rng::sin(std::f32::consts::PI * t) + 1.0) as f64 * s + 1.0) / 2.0;
                largest = largest.max(radius);
                [lerp(x0, x1), lerp(y0, y1), lerp(z0, z1), radius]
            })
            .collect();
        // forget balls inside others
        let gap = ((x1 - x0).powi(2) + (y1 - y0).powi(2) + (z1 - z0).powi(2)).sqrt() / self.size as f64;
        for i in 0..n.saturating_sub(1) {
            let radius = balls[i][3];
            if radius <= 0.0 {
                continue;
            }
            for k in i + 1..n {
                let other = balls[k][3];
                if other <= 0.0 {
                    continue;
                }
                let (dist, more) = ((k - i) as f64 * gap, radius - other);
                if more * more > dist * dist {
                    if more <= 0.0 {
                        balls[i][3] = -1.0;
                        break;
                    }
                    balls[k][3] = -1.0;
                }
                if dist > largest {
                    break;
                }
            }
        }
        let mut spans = vec![(i32::MAX, i32::MIN); (side * side) as usize];
        for [x, y, z, radius] in balls {
            if radius < 0.0 {
                continue;
            }
            let from = |c: f64, s: i32| ((c - radius).floor() as i32).max(s);
            let to = |c: f64, s: i32, lo: i32| ((c + radius).floor() as i32).max(lo).min(s + side - 1);
            let (ax, az) = (from(x, sx), from(z, sz));
            for bx in ax..=to(x, sx, ax) {
                let left = radius * radius - (bx as f64 + 0.5 - x).powi(2);
                if left <= 0.0 {
                    continue;
                }
                for bz in az..=to(z, sz, az) {
                    let left = left - (bz as f64 + 0.5 - z).powi(2);
                    if left <= 0.0 {
                        continue;
                    }
                    let half = left.sqrt();
                    let lo = ((y - 0.5 - half).floor() as i32 + 1).max(w.min);
                    let hi = ((y - 0.5 + half).ceil() as i32 - 1).min(w.end - 1);
                    if lo <= hi {
                        let s = &mut spans[((bx - sx) * side + bz - sz) as usize];
                        *s = (s.0.min(lo), s.1.max(hi));
                    }
                }
            }
        }
        let mut any = false;
        for (i, (lo, hi)) in spans.into_iter().enumerate() {
            let i = i as i32;
            for y in lo..=hi {
                any |= self.turn(w, r, (sx + i / side, y, sz + i % side));
            }
        }
        any
    }
}

fn bamboo(podzol: f32, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    if !w.is_air(p) {
        return false;
    }
    let trunk = with(with(with(state::BAMBOO, "age", "1"), "leaves", "none"), "stage", "0");
    if !survives(w, trunk, p) {
        return true;
    }
    let height = r.int(12) + 5;
    if r.float() < podzol {
        let n = r.int(4) + 1;
        for x in -n..=n {
            for z in -n..=n {
                if x * x + z * z <= n * n {
                    let q = (p.0 + x, w.height(Height::Surface, p.0 + x, p.2 + z) - 1, p.2 + z);
                    if w.tag(q, "beneath_bamboo_podzol_replaceable") {
                        w.set(q, state::PODZOL);
                    }
                }
            }
        }
    }
    let mut n = 0;
    while n < height && w.is_air(add(p, 0, n, 0)) {
        w.set(add(p, 0, n, 0), trunk);
        n += 1;
    }
    if n >= 3 {
        let large = with(trunk, "leaves", "large");
        w.set(add(p, 0, n, 0), with(large, "stage", "1"));
        w.set(add(p, 0, n - 1, 0), large);
        w.set(add(p, 0, n - 2, 0), with(trunk, "leaves", "small"));
    }
    true
}

/// Glow lichen and sculk veins.
struct Growth {
    block: State,
    range: i32,
    spread: f32,
    on: Set,
    faces: Vec<Dir>,
}

/// The multi-face block with one more face, if that face has something to hold on to.
pub fn with_face(w: &Region, block: State, p: BlockPos, d: Dir) -> Option<State> {
    let old = w.get(p);
    let same = info(old).block == info(block).block;
    if same && prop_on(old, NAMES[d]) || !w.clings(step(p, d, 1), d ^ 1) {
        return None;
    }
    let s = if same { old } else { with(block, "waterlogged", if w.water_source(p) { "true" } else { "false" }) };
    Some(with(s, NAMES[d], "true"))
}

impl Growth {
    fn grow(&self, w: &mut Region, r: &mut Rng, p: BlockPos, dirs: &[Dir]) -> bool {
        for d in dirs {
            if !self.on.has(w.get(step(p, *d, 1))) {
                continue;
            }
            let Some(s) = with_face(w, self.block, p, *d) else { return false };
            w.set(p, s);
            if r.float() < self.spread {
                self.crawl(w, r, s, p, *d);
            }
            return true;
        }
        false
    }
    fn crawl(&self, w: &mut Region, r: &mut Rng, s: State, p: BlockPos, face: Dir) {
        let mut dirs = [DOWN, UP, NORTH, SOUTH, WEST, EAST];
        r.shuffle(&mut dirs);
        for d in dirs {
            if d / 2 == face / 2 || prop_on(s, NAMES[d]) {
                continue;
            }
            let next = step(p, d, 1);
            let to = [(p, d), (next, face), (step(next, face, 1), d ^ 1)].into_iter().find_map(|(q, f)| {
                let old = w.get(q);
                let free = info(old).is(flag::AIR) || info(old).block == info(self.block).block || block_of(old).name == "water" && w.water_source(q);
                if free { with_face(w, self.block, q, f).map(|s| (q, s)) } else { None }
            });
            if let Some((q, s)) = to
                && w.set(q, s)
            {
                return;
            }
        }
    }
}

impl Feature for Growth {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let open = |s: State| info(s).is(flag::AIR) || info(s).block == info(state::WATER).block;
        if !open(w.get(p)) {
            return false;
        }
        let mut dirs = self.faces.clone();
        r.shuffle(&mut dirs);
        if self.grow(w, r, p, &dirs) {
            return true;
        }
        for d in dirs {
            let mut to: Vec<Dir> = self.faces.iter().copied().filter(|f| *f != d ^ 1).collect();
            r.shuffle(&mut to);
            // the original never looks further than one block, whatever the range says
            for _ in 0..self.range {
                let q = step(p, d, 1);
                let s = w.get(q);
                if !open(s) && info(s).block != info(self.block).block {
                    break;
                }
                if self.grow(w, r, q, &to) {
                    return true;
                }
            }
        }
        false
    }
}

/// A tree above a cave whose roots reach down.
struct Roots {
    tree: Arc<Placed>,
    space: i32,
    level_distance: i32,
    level_deviation: i32,
    radius: i32,
    replaceable: Set,
    root: Pick,
    attempts: i32,
    max_height: i32,
    hanging_radius: i32,
    hanging_span: i32,
    hanging: Pick,
    hanging_attempts: i32,
    water: i32,
    allowed: Test,
}

impl Roots {
    fn parse(j: &Value, l: &Loader) -> Option<Self> {
        let int = |k: &str| j[k].as_i64().map(|v| v as i32);
        Some(Self {
            tree: l.placed(&j["feature"])?,
            space: int("required_vertical_space_for_tree")?,
            level_distance: int("level_test_distance").unwrap_or(0),
            level_deviation: int("max_level_deviation").unwrap_or(0),
            radius: int("root_radius")?,
            replaceable: Set::parse(&j["root_replaceable"])?,
            root: Pick::parse(&j["root_state_provider"], l.heights)?,
            attempts: int("root_placement_attempts")?,
            max_height: int("root_column_max_height")?,
            hanging_radius: int("hanging_root_radius")?,
            hanging_span: int("hanging_roots_vertical_span")?,
            hanging: Pick::parse(&j["hanging_root_state_provider"], l.heights)?,
            hanging_attempts: int("hanging_root_placement_attempts")?,
            water: int("allowed_vertical_water_for_tree").unwrap_or(0),
            allowed: Test::parse(&j["allowed_tree_position"], l.heights)?,
        })
    }
    fn fits(&self, w: &Region, p: BlockPos) -> bool {
        (1..=self.space).all(|i| w.is_air(add(p, 0, i, 0)) || i < self.water && w.water(add(p, 0, i, 0)))
            && (self.level_distance == 0
                || HORIZONTAL.iter().all(|d| {
                    let q = step(p, *d, self.level_distance);
                    !w.is_air(add(q, 0, -self.level_deviation, 0)) && w.is_air(add(q, 0, self.level_deviation, 0))
                }))
    }
    fn tree(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        for y in 0..self.max_height {
            let q = add(p, 0, y + 1, 0);
            if w.height(Height::Surface, q.0, q.2) < q.1 {
                return false;
            }
            if self.allowed.check(w, q) && self.fits(w, q) {
                let ground = info(w.get(below(q)));
                if ground.fluid_kind() == 2 || !ground.is(flag::SOLID) {
                    return false;
                }
                if self.tree.place(w, r, q) {
                    for y in 0..y {
                        for _ in 0..self.attempts {
                            let x = r.int(self.radius) - r.int(self.radius);
                            let q = add(p, x, y, r.int(self.radius) - r.int(self.radius));
                            if self.replaceable.has(w.get(q)) {
                                let s = self.root.get(w, r, q);
                                w.set(q, s);
                            }
                        }
                    }
                    return true;
                }
            }
        }
        false
    }
}

impl Feature for Roots {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        if !w.is_air(p) {
            return false;
        }
        if self.tree(w, r, p) {
            for _ in 0..self.hanging_attempts {
                let mut offset = |n: i32| r.int(n) - r.int(n);
                let (x, y, z) = (offset(self.hanging_radius), offset(self.hanging_span), offset(self.hanging_radius));
                let q = add(p, x, y, z);
                if w.is_air(q) {
                    let s = self.hanging.get(w, r, q);
                    if survives(w, s, q) && w.sturdy(above(q), DOWN) {
                        w.set(q, s);
                    }
                }
            }
        }
        true
    }
}

fn replace_blob(new: State, old: u16, radius: &IntP, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let start = p.1.clamp(w.min + 1, w.end - 1);
    let Some(y) = (w.min + 2..=start).rev().find(|y| w.is((p.0, *y, p.2), old)) else { return false };
    let (rx, ry, rz) = (radius.get(r), radius.get(r), radius.get(r));
    let most = rx.max(ry).max(rz);
    for x in -rx..=rx {
        for y2 in -ry..=ry {
            for z in -rz..=rz {
                let q = (p.0 + x, y + y2, p.2 + z);
                if x.abs() + y2.abs() + z.abs() <= most && w.is(q, old) {
                    w.set(q, new);
                }
            }
        }
    }
    true
}
