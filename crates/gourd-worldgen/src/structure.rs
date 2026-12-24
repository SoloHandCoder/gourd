//! Structures: which chunks they start in, what pieces they have, and what they do to the terrain.
//!
//! A structure depends on nothing but the seed and the bare terrain. Its pieces are put into the bare chunks they touch before
//! those are decorated, so that all chunks around see the same building.
use crate::Cache;
use crate::aquifer::SOLID;
use crate::city::EndCity;
use crate::data::WG;
use crate::density::Scratch;
use crate::fortress::Fortress;
use crate::jigsaw::{Jigsaw, Pools};
use crate::mansion::Mansion;
use crate::mineshaft::Mineshaft;
use crate::monument::Monument;
use crate::placement::{Loader, Placed};
use crate::portal::Portal;
use crate::providers::{HeightP, float};
use crate::region::Height;
use crate::rng::Rng;
use crate::ruins::{Igloo, NetherFossil, OceanRuin, Shipwreck, Treasure};
use crate::stronghold::Stronghold;
use crate::template::Bounds;
use crate::temples::Temple;
use crate::terrain::{Base, Terrain};
use gourd_data::fast::HashMap;
use gourd_data::{State, state};
use gourd_protocol::Nbt;
use gourd_world::chunk::{BlockEntity, Cells};
use gourd_world::{BlockPos, ChunkPos, Spawn, StructureArea};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, OnceLock};

/// How far a structure can reach from its chunk, in chunks.
const RANGE: i32 = 8;
/// Distance over which the ground adapts to buildings.
const BEARD: i32 = 12;

/// A kind of structure that knows how to design one.
pub trait Plan: Send + Sync {
    /// The pieces of the structure that starts in a chunk, if it can stand there.
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>>;
    /// Runs in every chunk after its pieces were built.
    fn finish(&self, _pieces: &[Piece], _w: &mut Site, _r: &mut Rng) {}
}

/// Something that can be built, chunk by chunk and in any order.
pub trait Part: Send + Sync {
    fn build(&self, w: &mut Site, r: &mut Rng);
    /// How far it changes things outside of its box.
    fn reach(&self) -> i32 {
        0
    }
    /// Height of the ground above the lowest block, `None` when the part follows the ground.
    fn ground(&self) -> Option<i32> {
        Some(0)
    }
    /// Points outside the box that the ground is adapted to.
    fn links(&self) -> &[BlockPos] {
        &[]
    }
}

pub struct Piece {
    /// Official name of the type.
    #[allow(dead_code)]
    pub kind: &'static str,
    pub bounds: Bounds,
    pub part: Box<dyn Part>,
}

/// What a plan can find out about its surroundings.
pub struct Context<'a> {
    pub t: &'a Terrain,
    pub chunk: ChunkPos,
    /// Any if empty.
    biomes: &'a [u16],
    /// Height of flat ground, instead of what the terrain would have.
    ground: Option<i32>,
    scratch: RefCell<Scratch>,
    columns: RefCell<HashMap<(i32, i32), [i32; 2]>>,
}

impl<'a> Context<'a> {
    fn new(t: &'a Terrain, chunk: ChunkPos, biomes: &'a [u16]) -> Self {
        Self { t, chunk, biomes, ground: None, scratch: RefCell::default(), columns: RefCell::default() }
    }
    /// For something that is built on demand.
    pub fn free(t: &'a Terrain, chunk: ChunkPos, ground: Option<i32>) -> Self {
        Self { ground, ..Self::new(t, chunk, &[]) }
    }
    /// Whether the structure may stand here by its biome.
    pub fn fits(&self, p: BlockPos) -> bool {
        self.biomes.is_empty() || self.biomes.contains(&self.t.biome_at(p))
    }
    fn tops(&self, x: i32, z: i32) -> [i32; 2] {
        if let Some(y) = self.ground {
            return [y; 2];
        }
        *self.columns.borrow_mut().entry((x, z)).or_insert_with(|| self.t.tops_at(x, z, &mut self.scratch.borrow_mut()))
    }
    /// First free y of the bare terrain, or of what is under water.
    pub fn surface(&self, x: i32, z: i32) -> i32 {
        self.tops(x, z)[0]
    }
    pub fn floor(&self, x: i32, z: i32) -> i32 {
        self.tops(x, z)[1]
    }
    /// Lowest ground at the corners of an area; sizes may be negative.
    pub fn lowest(&self, x: i32, z: i32, [w, d]: [i32; 2]) -> i32 {
        [(x, z), (x, z + d), (x + w, z), (x + w, z + d)].iter().map(|c| self.surface(c.0, c.1) - 1).min().unwrap_or(0)
    }
    /// Blocks of the bare terrain without its surface: stone, fluids and air.
    pub fn column(&self, x: i32, z: i32) -> Vec<State> {
        if let Some(y) = self.ground {
            let (min, height) = (self.t.dim.min_y(), self.t.dim.height());
            return (min..min + height).map(|i| if i < y { state::STONE } else { state::AIR }).collect();
        }
        let mut c = self.t.column_at(x, z, &mut self.scratch.borrow_mut());
        c.iter_mut().filter(|s| **s == SOLID).for_each(|s| *s = state::STONE);
        c
    }
    /// The middle of the chunk.
    pub fn middle(&self) -> (i32, i32) {
        (self.chunk.0 * 16 + 8, self.chunk.1 * 16 + 8)
    }
}

/// How the ground around a structure is shaped.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Adapt {
    None,
    Bury,
    Thin,
    Box,
    Encase,
}

struct Kind {
    name: String,
    /// Which step of decoration it belongs to, and its number there.
    step: usize,
    index: usize,
    biomes: Vec<u16>,
    adapt: Adapt,
    plan: Option<Box<dyn Plan>>,
    /// Mobs that appear here instead of those of the biome, by category, and whether only inside of its pieces.
    spawns: Arc<Vec<(String, bool, Vec<Spawn>)>>,
    /// Name and tags.
    names: Arc<Vec<String>>,
}

impl Kind {
    fn new(name: &str, j: &Value, t: &Terrain, pools: &Arc<Pools>, (step, index): (usize, usize), biomes: Vec<u16>) -> Self {
        let adapt = match j["terrain_adaptation"].as_str() {
            Some("bury") => Adapt::Bury,
            Some("beard_thin") => Adapt::Thin,
            Some("beard_box") => Adapt::Box,
            Some("encapsulate") => Adapt::Encase,
            _ => Adapt::None,
        };
        let plan = plan(j, t, pools);
        if plan.is_none() {
            tracing::warn!("unknown structure {name}");
        }
        let (spawns, names) = (Arc::new(spawns_of(&j["spawn_overrides"])), Arc::new(names_of(name)));
        Self { name: name.into(), step, index, biomes, adapt, plan, spawns, names }
    }
}

/// Structures sharing a grid.
struct SetOf {
    /// Rings around the middle of the world instead of a grid.
    rings: Option<Rings>,
    spacing: i32,
    separation: i32,
    triangular: bool,
    salt: i32,
    frequency: f32,
    method: String,
    /// Stay this many chunks away from structures of another set.
    away: Option<(usize, i32)>,
    options: Choices,
}

const STEPS: [&str; 11] = [
    "raw_generation",
    "lakes",
    "local_modifications",
    "underground_structures",
    "surface_structures",
    "strongholds",
    "underground_ores",
    "underground_decoration",
    "fluid_springs",
    "vegetal_decoration",
    "top_layer_modification",
];

/// Structures at growing distances from the middle of the world.
struct Rings {
    distance: i32,
    count: i32,
    spread: i32,
    biomes: Vec<u16>,
    spots: OnceLock<Vec<Spot>>,
}
struct Spot {
    /// Where it would be without regard to biomes.
    ideal: ChunkPos,
    seed: i64,
    /// Looking for a biome takes a while, so that waits until somebody is near.
    settled: OnceLock<ChunkPos>,
}

impl Rings {
    /// How far from its ideal place a structure can end up, in chunks.
    const LEEWAY: i32 = 8;

    fn spots(&self, t: &Terrain) -> &[Spot] {
        self.spots.get_or_init(|| {
            let mut r = Rng::legacy(t.seed);
            let (mut angle, mut spread) = (r.double() * std::f64::consts::PI * 2.0, self.spread);
            let (mut circle, mut n) = (0, 0);
            let mut spots = vec![];
            for i in 0..self.count {
                let d = (4 * self.distance + self.distance * circle * 6) as f64 + (r.double() - 0.5) * (self.distance as f64 * 2.5);
                let round = |v: f64| (v + 0.5).floor() as i32;
                spots.push(Spot { ideal: (round(angle.cos() * d), round(angle.sin() * d)), seed: r.long(), settled: OnceLock::new() });
                angle += std::f64::consts::PI * 2.0 / spread as f64;
                n += 1;
                if n == spread {
                    circle += 1;
                    n = 0;
                    spread += 2 * spread / (circle + 1);
                    spread = spread.min(self.count - i);
                    angle += r.double() * std::f64::consts::PI * 2.0;
                }
            }
            spots
        })
    }
    fn chunk(&self, t: &Terrain, s: &Spot) -> ChunkPos {
        *s.settled.get_or_init(|| self.settle(t, s.ideal, s.seed))
    }
    /// Moves a structure to a biome it prefers.
    fn settle(&self, t: &Terrain, (x, z): ChunkPos, seed: i64) -> ChunkPos {
        const REACH: i32 = 28;
        let (qx, qz) = ((x * 16 + 8) >> 2, (z * 16 + 8) >> 2);
        let map = t.biome_map([qx - REACH, qz - REACH], (REACH * 2 + 1) as usize);
        let mut r = Rng::legacy(seed);
        let (mut best, mut n) = ((x, z), 0);
        for (i, b) in map.into_iter().enumerate() {
            if self.biomes.contains(&b) {
                if n == 0 || r.int(n + 1) == 0 {
                    let i = i as i32;
                    let (dx, dz) = (i % (REACH * 2 + 1), i / (REACH * 2 + 1));
                    best = ((qx - REACH + dx) >> 2, (qz - REACH + dz) >> 2);
                }
                n += 1;
            }
        }
        best
    }
}

pub fn biomes_of(j: &Value) -> Vec<u16> {
    match j {
        Value::String(s) => match s.strip_prefix('#') {
            Some(t) => gourd_data::tag("worldgen/biome", t).to_vec(),
            None => vec![crate::biome::biome_id(s)],
        },
        Value::Array(a) => a.iter().flat_map(biomes_of).collect(),
        _ => vec![],
    }
}

/// A structure's name and its tags.
fn names_of(name: &str) -> Vec<String> {
    let tags = WG["structure_tag"].as_object().into_iter().flatten();
    let tags = tags.filter(|(_, v)| v.as_array().is_some_and(|v| v.iter().any(|n| n == name))).map(|(k, _)| format!("#{k}"));
    [name.to_owned()].into_iter().chain(tags).collect()
}

fn spawns_of(j: &Value) -> Vec<(String, bool, Vec<Spawn>)> {
    let read = |v: &Value| {
        let n = |k: &str| v["count"].as_i64().or(v["count"][k].as_i64()).unwrap_or(1) as i32;
        let kind = gourd_data::id_of("entity_type", v["type"].as_str()?)?;
        Some(Spawn { kind, weight: v["weight"].as_u64().unwrap_or(1) as u32, min: n("min_inclusive"), max: n("max_inclusive") })
    };
    let of = |v: &Value| v["spawns"].as_array().into_iter().flatten().filter_map(read).collect();
    j.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v["bounding_box"] == "piece", of(v))).collect()
}

/// Builds everything but the placement, for one type of structure.
fn plan(j: &Value, t: &Terrain, pools: &Arc<Pools>) -> Option<Box<dyn Plan>> {
    Some(match j["type"].as_str()? {
        "buried_treasure" => Box::new(Treasure),
        "shipwreck" => Box::new(Shipwreck { beached: j["is_beached"] == true }),
        "ocean_ruin" => Box::new(OceanRuin::parse(j)?),
        "igloo" => Box::new(Igloo),
        "nether_fossil" => Box::new(NetherFossil { height: HeightP::parse(&j["height"], t.heights)? }),
        "ruined_portal" => Box::new(Portal::parse(j)?),
        "ocean_monument" => Box::new(Monument::new()),
        "woodland_mansion" => Box::new(Mansion::new()),
        "end_city" => Box::new(EndCity::new()),
        "desert_pyramid" => Box::new(Temple::Desert),
        "jungle_temple" => Box::new(Temple::Jungle),
        "swamp_hut" => Box::new(Temple::Hut),
        "mineshaft" => Box::new(Mineshaft { mesa: j["mineshaft_type"] == "mesa" }),
        "fortress" => Box::new(Fortress),
        "stronghold" => Box::new(Stronghold),
        "jigsaw" => Box::new(Jigsaw::parse(j, t.heights, pools)?),
        _ => return None,
    })
}

/// A structure with all its pieces.
pub struct Start {
    kind: Arc<Kind>,
    pub pieces: Vec<Piece>,
    pub bounds: Bounds,
}

impl Start {
    fn new(kind: Kind, pieces: Vec<Piece>) -> Option<Start> {
        let bounds = pieces.iter().map(|p| p.bounds).reduce(|a, b| a.join(&b))?;
        Some(Start { kind: Arc::new(kind), pieces, bounds })
    }
    /// Pieces without a structure they belong to.
    pub fn loose(pieces: Vec<Piece>) -> Option<Start> {
        let (spawns, names, step) = (Arc::default(), Arc::default(), 4);
        Self::new(Kind { name: String::new(), step, index: 0, biomes: vec![], adapt: Adapt::None, plan: None, spawns, names }, pieces)
    }
}

pub fn pools(t: &Terrain) -> Pools {
    Pools::new(Loader { heights: t.heights, seed: t.seed, biomes: None })
}

/// All structures of a dimension.
pub struct Structures {
    /// Every set of the game; those that don't occur here have no options.
    sets: Vec<SetOf>,
    starts: Vec<Cache<Option<Start>>>,
}

/// What the structures of a chunk do besides setting blocks.
#[derive(Default)]
pub struct Extras {
    pub entities: Vec<(BlockPos, BlockEntity)>,
    pub mobs: Vec<Nbt>,
    /// Fences and the like that connect to their neighbours once those are built.
    pub joints: Vec<BlockPos>,
    /// Features that belong to structures: step and number of the structure, position.
    pub features: Vec<(usize, usize, Features)>,
    /// A bit per block of the chunk that belongs to a structure, empty without any.
    pub built: Vec<u64>,
    /// Heights like in `Region`, after building.
    pub heights: Option<Box<[[i16; 256]; 4]>>,
}
pub type Features = Vec<(Arc<Placed>, BlockPos)>;

impl Structures {
    pub fn new(t: &Terrain) -> Self {
        let possible = t.possible_biomes();
        let pools = Arc::new(pools(t));
        let mut counts = [0; STEPS.len()];
        let names: BTreeMap<&String, &Value> = WG["structure"].as_object().into_iter().flatten().collect();
        let mut kinds: HashMap<&str, Arc<Kind>> = HashMap::default();
        for (name, j) in names {
            let step = STEPS.iter().position(|s| j["step"] == *s).unwrap_or(4);
            let index = counts[step];
            counts[step] += 1;
            let biomes = biomes_of(&j["biomes"]);
            if !biomes.iter().any(|b| possible.contains(b)) {
                continue;
            }
            kinds.insert(name, Arc::new(Kind::new(name, j, t, &pools, (step, index), biomes)));
        }
        let all: Vec<(&String, &Value)> = WG["structure_set"].as_object().into_iter().flatten().collect();
        let sets: Vec<SetOf> = all
            .iter()
            .map(|(_, j)| {
                let p = &j["placement"];
                let int = |k: &str| p[k].as_i64().unwrap_or(0) as i32;
                let away = p["exclusion_zone"]["other_set"].as_str().and_then(|o| all.iter().position(|a| a.0 == o));
                SetOf {
                    rings: (p["type"] == "concentric_rings").then(|| Rings {
                        distance: int("distance"),
                        count: int("count"),
                        spread: int("spread"),
                        biomes: biomes_of(&p["preferred_biomes"]),
                        spots: OnceLock::new(),
                    }),
                    spacing: int("spacing"),
                    separation: int("separation"),
                    triangular: p["spread_type"] == "triangular",
                    salt: int("salt"),
                    frequency: if p["frequency"].is_null() { 1.0 } else { float(&p["frequency"]) },
                    method: p["frequency_reduction_method"].as_str().unwrap_or("default").into(),
                    away: away.map(|a| (a, p["exclusion_zone"]["chunk_count"].as_i64().unwrap_or(0) as i32)),
                    options: options(&j["structures"], &kinds),
                }
            })
            .collect();
        let starts = sets.iter().map(|_| Cache::new(256)).collect();
        Self { sets, starts }
    }

    fn spot(&self, set: &SetOf, seed: i64, gx: i32, gz: i32) -> ChunkPos {
        let mut r = Rng::legacy(0);
        r.set_region_seed(seed, gx, gz, set.salt);
        let n = set.spacing - set.separation;
        let mut pick = || if set.triangular { (r.int(n) + r.int(n)) / 2 } else { r.int(n) };
        let x = pick();
        (gx * set.spacing + x, gz * set.spacing + pick())
    }
    /// Whether the rules of the set allow a structure in the chunk its grid cell picked.
    fn allowed(&self, set: &SetOf, t: &Terrain, (x, z): ChunkPos) -> bool {
        let seed = t.seed;
        if set.frequency < 1.0 {
            let mut r = Rng::legacy(0);
            let hit = match set.method.as_str() {
                "legacy_type_1" => {
                    r.set_seed(((x >> 4) ^ (z >> 4) << 4) as i64 ^ seed);
                    r.skip(1);
                    r.int((1.0 / set.frequency) as i32) == 0
                }
                "legacy_type_2" => {
                    r.set_region_seed(seed, x, z, 10387320);
                    r.float() < set.frequency
                }
                "legacy_type_3" => {
                    r.set_large_feature_seed(seed, x, z);
                    r.double() < set.frequency as f64
                }
                _ => {
                    // the arguments are in this order in the original, too
                    r.set_region_seed(seed, set.salt, x, z);
                    r.float() < set.frequency
                }
            };
            if !hit {
                return false;
            }
        }
        set.away.is_none_or(|(other, n)| self.near(&self.sets[other], t, (x, z), n).is_empty())
    }
    /// Chunks with structures of a set at most `n` chunks away.
    fn near(&self, set: &SetOf, t: &Terrain, (x, z): ChunkPos, n: i32) -> Vec<ChunkPos> {
        if let Some(r) = &set.rings {
            let close = |p: ChunkPos, n: i32| (p.0 - x).abs() <= n && (p.1 - z).abs() <= n;
            let spots = r.spots(t).iter().filter(|s| close(s.ideal, n + Rings::LEEWAY));
            return spots.map(|s| r.chunk(t, s)).filter(|p| close(*p, n)).collect();
        }
        let mut out = vec![];
        for gx in (x - n).div_euclid(set.spacing)..=(x + n).div_euclid(set.spacing) {
            for gz in (z - n).div_euclid(set.spacing)..=(z + n).div_euclid(set.spacing) {
                let p = self.spot(set, t.seed, gx, gz);
                if (p.0 - x).abs() <= n && (p.1 - z).abs() <= n && self.allowed(set, t, p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Structures that reach into a chunk.
    pub fn around(&self, t: &Terrain, pos: ChunkPos) -> Vec<Arc<Option<Start>>> {
        let chunk = column(pos, 0);
        let mut out = vec![];
        for i in 0..self.sets.len() {
            for p in self.near(&self.sets[i], t, pos, RANGE) {
                let s = self.start(t, i, p);
                if s.as_ref().as_ref().is_some_and(|s| s.bounds.touches(&chunk)) {
                    out.push(s);
                }
            }
        }
        out
    }

    /// What is known about the structures in a chunk afterwards.
    pub fn areas(&self, t: &Terrain, pos: ChunkPos) -> Vec<StructureArea> {
        let chunk = column(pos, 0);
        let corners = |b: Bounds| [(b.min[0], b.min[1], b.min[2]), (b.max[0], b.max[1], b.max[2])];
        let area = |s: &Start| {
            let whole = s.pieces.iter().map(|p| p.bounds).reduce(|a, b| a.join(&b)).filter(|b| b.touches(&chunk))?;
            let pieces = s.pieces.iter().map(|p| p.bounds).filter(|b| b.touches(&chunk)).map(corners).collect();
            Some(StructureArea { names: s.kind.names.clone(), pieces, whole: corners(whole), spawns: s.kind.spawns.clone() })
        };
        self.around(t, pos).iter().filter_map(|s| area(s.as_ref().as_ref()?)).collect()
    }

    /// The structure of a set that starts in a chunk the set allows.
    fn start(&self, t: &Terrain, set: usize, at: ChunkPos) -> Arc<Option<Start>> {
        self.starts[set].get(at, || self.design(t, &self.sets[set], at))
    }

    fn design(&self, t: &Terrain, set: &SetOf, at: ChunkPos) -> Option<Start> {
        let mut options: Vec<_> = set.options.iter().collect();
        let mut r = Rng::legacy(0);
        r.set_large_feature_seed(t.seed, at.0, at.1);
        while !options.is_empty() {
            let i = if set.options.len() == 1 {
                0
            } else {
                let mut n = r.int(options.iter().map(|o| o.1).sum());
                options.iter().position(|o| {
                    n -= o.1;
                    n < 0
                })?
            };
            let Some(kind) = &options.remove(i).0 else { continue };
            let Some(plan) = &kind.plan else { continue };
            let mut own = Rng::legacy(0);
            own.set_large_feature_seed(t.seed, at.0, at.1);
            if let Some(pieces) = plan.lay_out(&Context::new(t, at, &kind.biomes), &mut own) {
                let Some(bounds) = pieces.iter().map(|p| p.bounds.grow(p.part.reach())).reduce(|a, b| a.join(&b)) else { continue };
                let bounds = if kind.adapt == Adapt::None { bounds } else { bounds.grow(BEARD) };
                return Some(Start { kind: kind.clone(), pieces, bounds });
            }
        }
        None
    }

    /// The nearest structure whose name is wanted, searched for like the original game does.
    pub fn locate(
        &self,
        t: &Terrain,
        wanted: &dyn Fn(&str) -> bool,
        from: BlockPos,
        radius: i32,
        skip: &dyn Fn(BlockPos) -> bool,
    ) -> Option<BlockPos> {
        let distance = |p: ChunkPos| ((p.0 * 16) as f64 - from.0 as f64).powi(2) + ((p.1 * 16) as f64 - from.2 as f64).powi(2);
        let is_wanted =
            |set: usize, p: ChunkPos| !skip((p.0 * 16, 0, p.1 * 16)) && self.start(t, set, p).as_ref().as_ref().is_some_and(|s| wanted(&s.kind.name));
        let mut best: Option<ChunkPos> = None;
        let closer = |p: ChunkPos, best: &Option<ChunkPos>| best.is_none_or(|b| distance(p) < distance(b));
        let sets = self.sets.iter().enumerate().filter(|(_, s)| s.options.iter().any(|o| o.0.as_ref().is_some_and(|k| wanted(&k.name))));
        let (rings, grids): (Vec<_>, Vec<_>) = sets.partition(|(_, s)| s.rings.is_some());
        for (i, set) in rings {
            let rings = set.rings.as_ref()?;
            let mut spots: Vec<&Spot> = rings.spots(t).iter().collect();
            spots.sort_by(|a, b| distance(a.ideal).total_cmp(&distance(b.ideal)));
            for s in spots {
                let nearest = (distance(s.ideal).sqrt() - (Rings::LEEWAY * 16) as f64 * std::f64::consts::SQRT_2).max(0.0);
                if best.is_some_and(|b| nearest * nearest > distance(b)) {
                    break;
                }
                let p = rings.chunk(t, s);
                if closer(p, &best) && is_wanted(i, p) {
                    best = Some(p);
                }
            }
        }
        let (cx, cz) = (from.0 >> 4, from.2 >> 4);
        for ring in 0..=radius {
            let mut found = false;
            for (i, set) in &grids {
                let (gx, gz) = (cx.div_euclid(set.spacing), cz.div_euclid(set.spacing));
                for x in -ring..=ring {
                    let step = if x.abs() == ring { 1 } else { (ring * 2).max(1) as usize };
                    for z in (-ring..=ring).step_by(step) {
                        let p = self.spot(set, t.seed, gx + x, gz + z);
                        if self.allowed(set, t, p) && closer(p, &best) && is_wanted(*i, p) {
                            (best, found) = (Some(p), true);
                        }
                    }
                }
            }
            if found {
                break;
            }
        }
        best.map(|p| (p.0 * 16, 0, p.1 * 16))
    }

    /// One of a kind in a certain chunk, whatever the biome or the dimension.
    pub fn single(t: &Terrain, name: &str, at: ChunkPos, ground: Option<i32>) -> Option<Start> {
        let j = &WG["structure"][name];
        let step = STEPS.iter().position(|s| j["step"] == *s)?;
        let kind = Kind::new(name, j, t, &Arc::new(pools(t)), (step, 0), vec![]);
        let mut r = Rng::legacy(0);
        r.set_large_feature_seed(t.seed, at.0, at.1);
        let pieces = kind.plan.as_ref()?.lay_out(&Context::free(t, at, ground), &mut r)?;
        Start::new(kind, pieces)
    }

    /// Builds the parts inside a chunk.
    pub fn build(&self, t: &Terrain, starts: &[Arc<Option<Start>>], base: &mut Base) {
        Self::raise(t, starts.iter().filter_map(|s| s.as_ref().as_ref()).collect(), base);
    }
    pub fn raise(t: &Terrain, mut starts: Vec<&Start>, base: &mut Base) {
        if starts.is_empty() {
            return;
        }
        let clip = Bounds {
            min: [base.pos.0 * 16, t.dim.min_y(), base.pos.1 * 16],
            max: [base.pos.0 * 16 + 15, t.dim.min_y() + t.dim.height() - 1, base.pos.1 * 16 + 15],
        };
        starts.sort_by_key(|s| (s.kind.step, s.kind.index));
        let mut r = Rng::decoration();
        let seed = r.set_decoration_seed(t.seed, clip.min[0], clip.min[2]);
        let mut w = Site { t, clip, center: (0, 0, 0), features: vec![], flows: vec![], joints: vec![], key: (0, 0), base, out: Extras::default() };
        let mut last = None;
        for s in starts {
            let key = (s.kind.step, s.kind.index);
            // several structures of a kind share their random numbers
            if last != Some(key) {
                r.set_feature_seed(seed, key.1, key.0);
                last = Some(key);
            }
            w.key = key;
            let b = s.pieces[0].bounds;
            let middle = |a: usize| b.min[a] + (b.max[a] - b.min[a] + 1) / 2;
            w.center = (middle(0), b.min[1], middle(2));
            for p in s.pieces.iter().filter(|p| p.bounds.grow(p.part.reach()).touches(&clip)) {
                p.part.build(&mut w, &mut r);
            }
            if let Some(p) = &s.kind.plan {
                p.finish(&s.pieces, &mut w, &mut r);
            }
            if !w.features.is_empty() {
                let features = std::mem::take(&mut w.features);
                w.out.features.push((key.0, key.1, features));
            }
        }
        let (mut out, flows) = (w.out, w.flows);
        out.joints = w.joints;
        base.flows.extend(flows);
        out.heights = Some(base.count_heights(t.dim.min_y()));
        base.extras = out;
    }
}

/// Everything above and below a chunk and a border around it.
fn column((x, z): ChunkPos, border: i32) -> Bounds {
    Bounds { min: [x * 16 - border, i32::MIN / 2, z * 16 - border], max: [x * 16 + 15 + border, i32::MAX / 2, z * 16 + 15 + border] }
}

/// Structures with their weights; those of other dimensions are never built but take part in the choice.
type Choices = Vec<(Option<Arc<Kind>>, i32)>;

fn options(j: &Value, kinds: &HashMap<&str, Arc<Kind>>) -> Choices {
    let entry = |e: &Value| (e["structure"].as_str().and_then(|n| kinds.get(n)).cloned(), e["weight"].as_i64().unwrap_or(1) as i32);
    let all: Choices = j.as_array().into_iter().flatten().map(entry).collect();
    if all.iter().any(|o| o.0.is_some()) { all } else { vec![] }
}

/// A chunk of bare terrain while structures are put on it.
pub struct Site<'a> {
    pub t: &'a Terrain,
    /// The blocks of the chunk.
    pub clip: Bounds,
    /// Middle of the first piece on its lowest level.
    pub center: BlockPos,
    pub features: Features,
    /// Fluids that should start to flow.
    pub flows: Vec<BlockPos>,
    /// Blocks whose connections are worked out at the end.
    pub joints: Vec<BlockPos>,
    /// Step and number of the kind of structure that is being built.
    key: (usize, usize),
    base: &'a mut Base,
    out: Extras,
}

impl Site<'_> {
    fn cell(&self, p: BlockPos) -> Option<(usize, usize)> {
        self.clip.has(p).then(|| (((p.1 - self.clip.min[1]) >> 4) as usize, ((p.1 & 15) << 8 | (p.2 & 15) << 4 | p.0 & 15) as usize))
    }
    /// The random numbers this kind of structure starts with in a chunk.
    pub fn random_of(&self, chunk: ChunkPos) -> Rng {
        let mut r = Rng::decoration();
        let seed = r.set_decoration_seed(self.t.seed, chunk.0 * 16, chunk.1 * 16);
        r.set_feature_seed(seed, self.key.1, self.key.0);
        r
    }
    /// Makes a container roll its items from a table.
    pub fn loot(&mut self, p: BlockPos, table: &str, r: &mut Rng) {
        if let Some((_, be)) = self.out.entities.iter_mut().find(|e| e.0 == p && crate::template::has_loot(e.1.kind)) {
            be.nbt.set("LootTable", format!("minecraft:{table}"));
            be.nbt.set("LootTableSeed", Nbt::Long(r.long()));
        }
    }
    pub fn biome(&self, p: BlockPos) -> u16 {
        self.base.biome(self.clip.min[1], p.0, p.1, p.2)
    }
    /// First free block of the bare terrain at a column of this chunk.
    pub fn height(&self, kind: Height, x: i32, z: i32) -> i32 {
        let i = ((z & 15) << 4 | x & 15) as usize;
        (match kind {
            Height::Surface | Height::SurfaceBase => self.base.surface[i],
            Height::Floor | Height::FloorBase => self.base.floor[i],
            Height::Motion | Height::MotionNoLeaves => self.base.motion[i],
        }) as i32
    }
}

impl crate::template::Place for Site<'_> {
    fn get(&self, p: BlockPos) -> State {
        self.cell(p).map_or(state::AIR, |(s, i)| self.base.states[s].get(i))
    }
    fn set(&mut self, p: BlockPos, s: State) -> bool {
        let Some((section, i)) = self.cell(p) else { return false };
        Arc::make_mut(&mut self.base.states[section]).set(i, s);
        if self.out.built.is_empty() {
            self.out.built = vec![0; self.base.states.len() * 64];
        }
        self.out.built[section * 64 + i / 64] |= 1 << (i % 64);
        self.out.entities.retain(|e| e.0 != p);
        true
    }
    fn ground(&self, x: i32, z: i32) -> i32 {
        self.height(Height::SurfaceBase, x, z)
    }
    fn set_entity(&mut self, p: BlockPos, be: BlockEntity) {
        self.out.entities.push((p, be));
    }
    fn add_mob(&mut self, _: BlockPos, mob: Nbt) {
        self.out.mobs.push(mob);
    }
    fn join(&mut self, p: BlockPos) {
        self.joints.push(p);
    }
}

impl Base {
    pub fn count_heights(&self, min: i32) -> Box<[[i16; 256]; 4]> {
        let mut out = Box::new([[min as i16; 256]; 4]);
        for i in 0..256 {
            let mut missing = [true; 4];
            'column: for (s, cells) in self.states.iter().enumerate().rev() {
                if matches!(**cells, Cells::Uniform(state::AIR)) {
                    continue;
                }
                for y in (0..16).rev() {
                    let b = cells.get(y << 8 | i);
                    for kind in 0..4 {
                        if missing[kind] && crate::region::counts(kind, b) {
                            out[kind][i] = (min + (s * 16 + y) as i32 + 1) as i16;
                            missing[kind] = false;
                        }
                    }
                    if missing == [false; 4] {
                        break 'column;
                    }
                }
            }
        }
        out
    }
}

/// Raises and digs the ground around the structures of a chunk.
pub struct Beard {
    boxes: Vec<(Bounds, Adapt, i32)>,
    links: Vec<BlockPos>,
    pub reach: Bounds,
}

/// Influence of a point by distance: z, x, y.
static KERNEL: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let square = |v: i32| ((v - BEARD) * (v - BEARD)) as f64;
    let mut out = vec![];
    for z in 0..BEARD * 2 {
        for x in 0..BEARD * 2 {
            for y in 0..BEARD * 2 {
                let dy = (y - BEARD) as f64 + 0.5;
                out.push(std::f64::consts::E.powf(-(square(x) + dy * dy + square(z)) / 16.0) as f32);
            }
        }
    }
    out
});

impl Beard {
    pub fn new(starts: &[Arc<Option<Start>>], pos: ChunkPos) -> Option<Self> {
        let (x0, z0) = (pos.0 * 16, pos.1 * 16);
        let close = column(pos, BEARD);
        let (mut boxes, mut links) = (vec![], vec![]);
        for s in starts.iter().filter_map(|s| s.as_ref().as_ref()).filter(|s| s.kind.adapt != Adapt::None) {
            for p in s.pieces.iter().filter(|p| p.bounds.touches(&close)) {
                if let Some(ground) = p.part.ground() {
                    boxes.push((p.bounds, s.kind.adapt, ground));
                }
                let strictly = |v: i32, from: i32| v > from - BEARD && v < from + 15 + BEARD;
                links.extend(p.part.links().iter().copied().filter(|l| strictly(l.0, x0) && strictly(l.2, z0)));
            }
        }
        let all = boxes.iter().map(|b| b.0).chain(links.iter().map(|l| Bounds::of(*l, *l)));
        let reach = all.reduce(|a, b| a.join(&b))?.grow(BEARD * 2);
        Some(Self { boxes, links, reach })
    }

    pub fn at(&self, x: i32, y: i32, z: i32) -> f32 {
        let outside = |v: i32, b: &Bounds, a: usize| 0.max(b.min[a] - v).max(v - b.max[a]);
        let mut sum = 0.0;
        for (b, adapt, ground) in &self.boxes {
            let (dx, dz) = (outside(x, b, 0), outside(z, b, 2));
            let up = y - (b.min[1] + ground);
            sum += match adapt {
                Adapt::None => 0.0,
                Adapt::Bury => bury(dx as f32, up as f32 / 2.0, dz as f32),
                Adapt::Thin => beard(dx, up, dz, up) * 0.8,
                Adapt::Box => beard(dx, 0.max(-up).max(y - b.max[1]), dz, up) * 0.8,
                Adapt::Encase => bury(dx as f32 / 2.0, outside(y, b, 1) as f32 / 2.0, dz as f32 / 2.0) * 0.8,
            };
        }
        for l in &self.links {
            sum += beard(x - l.0, y - l.1, z - l.2, y - l.1) * 0.4;
        }
        sum
    }
}

fn bury(x: f32, y: f32, z: f32) -> f32 {
    let d = x * x + y * y + z * z;
    if d >= 36.0 { 0.0 } else { 1.0 - d.sqrt() / 6.0 }
}

fn beard(dx: i32, dy: i32, dz: i32, up: i32) -> f32 {
    let [x, y, z] = [dx, dy, dz].map(|d| d + BEARD);
    let size = BEARD * 2;
    if ![x, y, z].iter().all(|v| (0..size).contains(v)) {
        return 0.0;
    }
    let up = up as f32 + 0.5;
    let d = (dx * dx) as f32 + up * up + (dz * dz) as f32;
    let slope = -up * fast_inverse_root((d / 2.0) as f64) as f32 / 2.0;
    slope * KERNEL[((z * size + x) * size + y) as usize]
}

/// The famous approximation; its error shows in the terrain.
fn fast_inverse_root(x: f64) -> f64 {
    let half = 0.5 * x;
    let y = f64::from_bits((6910469410427058090i64 - ((x.to_bits() as i64) >> 1)) as u64);
    y * (1.5 - half * y * y)
}
