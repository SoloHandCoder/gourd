//! Where and when mobs appear: naturally, with new chunks, and from spawner blocks.
use super::path::{Space, space};
use super::{spawn_with, table};
use crate::entity::{Vec3, distance};
use crate::near::{Crowd, pieces};
use crate::physics;
use crate::server::Server;
use crate::world::World;
use gourd_data::{
    Aabb, BIOMES, State, block, block_entity, block_in_tag, entity as e, entity_type, flag, id_of, in_tag, info, registry, state, strip_ns,
};
use gourd_protocol::{Nbt, compound};
use gourd_world::{BlockEntity, BlockPos, Chunk, ChunkPos, Dim, Spawn as Entry};
use rand::{Rng, SeedableRng, rngs::SmallRng, seq::IteratorRandom};
use serde_json::Value;
use std::sync::LazyLock;

/// Mobs that are counted and limited together: name, how many per 17x17 chunks, and every how many ticks it is tried.
const CATEGORIES: [(&str, usize, u64); 7] = [
    ("monster", 70, 1),
    ("creature", 10, 400),
    ("ambient", 15, 1),
    ("axolotls", 5, 1),
    ("underground_water_creature", 5, 1),
    ("water_creature", 5, 1),
    ("water_ambient", 20, 1),
];
const CREATURE: usize = 1;
const AXOLOTLS: usize = 3;

struct Biome {
    lists: [Vec<Entry>; CATEGORIES.len()],
    /// Chance for each further pack when a chunk is generated.
    animals: f64,
}
static LISTS: LazyLock<Vec<Biome>> = LazyLock::new(|| {
    let read = |v: &Value| {
        let c = &v["count"];
        let n = |k: &str| c.as_i64().or(c[k].as_i64()).unwrap_or(1) as i32;
        let kind = id_of("entity_type", v["type"].as_str()?)?;
        Some(Entry { kind, weight: v["weight"].as_u64().unwrap_or(1) as u32, min: n("min_inclusive"), max: n("max_inclusive") })
    };
    let biome = |name: &&str| {
        let a = &BIOMES[*name]["attributes"];
        let by = &a["minecraft:gameplay/natural_mob_spawns"]["argument"]["spawns_by_category"];
        let p = &a["minecraft:gameplay/creature_world_gen_spawn_probability"];
        Biome {
            lists: CATEGORIES.map(|c| by[c.0].as_array().into_iter().flatten().filter_map(read).collect()),
            animals: p.as_f64().or(p["argument"].as_f64()).unwrap_or(0.1),
        }
    };
    registry("worldgen/biome").iter().map(biome).collect()
});
fn choose<'a>(list: &'a [Entry], rng: &mut SmallRng) -> Option<&'a Entry> {
    let total: u32 = list.iter().map(|e| e.weight).sum();
    let mut n = rng.random_range(0..total.max(1));
    list.iter().find(|e| {
        let hit = n < e.weight;
        n = n.saturating_sub(e.weight);
        hit
    })
}

/// Index in [`CATEGORIES`] by entity type.
static CATEGORY_OF: LazyLock<Vec<Option<usize>>> =
    LazyLock::new(|| gourd_data::entity_types().iter().map(|t| CATEGORIES.iter().position(|c| c.0 == t.category)).collect());

/// How much of the sky light is missing: 0 at noon, 11 at midnight.
pub fn sky_darkness(day_time: u64) -> i32 {
    // the clock starts at six in the morning, when the night just ends
    let night = match (day_time % 24000) as f64 {
        t if t < 133.0 => (133.0 - t) / 1803.0,
        t if t < 11867.0 => 0.0,
        t if t < 13670.0 => (t - 11867.0) / 1803.0,
        t if t < 22330.0 => 1.0,
        t => 1.0 - (t - 22330.0) / 1803.0,
    };
    (night * 11.0) as i32
}

/// The blocks animals of a kind like to appear on.
fn ground_tag(kind: u16) -> &'static str {
    match kind {
        e::WOLF => "wolves_spawnable_on",
        e::FOX => "foxes_spawnable_on",
        e::GOAT => "goats_spawnable_on",
        e::FROG => "frogs_spawnable_on",
        e::PARROT => "parrots_spawnable_on",
        e::RABBIT => "rabbits_spawnable_on",
        e::MOOSHROOM => "mooshrooms_spawnable_on",
        e::ARMADILLO => "armadillo_spawnable_on",
        e::CAMEL => "camels_spawnable_on",
        _ => "animals_spawnable_on",
    }
}

/// A place somebody might appear at. Works on worlds and on chunks that are still being made.
struct Spot<'a> {
    get: &'a dyn Fn(BlockPos) -> State,
    pos: BlockPos,
    biome: u16,
    dim: Dim,
    /// Sky and block light.
    light: (u8, u8),
    darkness: i32,
}
impl Spot<'_> {
    fn near(&self, dy: i32) -> State {
        (self.get)((self.pos.0, self.pos.1 + dy, self.pos.2))
    }
    fn is_biome(&self, tag: &str) -> bool {
        in_tag("worldgen/biome", tag, self.biome)
    }
    fn brightness(&self) -> i32 {
        (self.light.0 as i32 - self.darkness).max(self.light.1 as i32)
    }
    fn dark(&self, rng: &mut SmallRng) -> bool {
        let most = match self.dim {
            Dim::Overworld => rng.random_range(0..8),
            Dim::Nether => 7,
            Dim::End => 15,
        };
        let lamps = if self.dim == Dim::Nether { 15 } else { 0 };
        self.light.0 as i32 <= rng.random_range(0..32) && self.light.1 <= lamps && self.brightness() <= most
    }
    /// Light, height and ground this kind asks for.
    fn allows(&self, kind: u16, rng: &mut SmallRng) -> bool {
        let y = self.pos.1;
        let open = self.light.0 == 15;
        match kind {
            e::SLIME => {
                let swamp = self.is_biome("allows_surface_slime_spawns") && (51..70).contains(&y) && rng.random();
                let deep = y < 40 && slime_chunk((self.pos.0 >> 4, self.pos.2 >> 4)) && rng.random_range(0..10) == 0;
                swamp && self.brightness() <= rng.random_range(0..8) || deep
            }
            e::DROWNED if self.is_biome("more_frequent_drowned_spawns") => self.dark(rng) && rng.random_range(0..15) == 0,
            e::DROWNED => self.dark(rng) && y < 58 && rng.random_range(0..40) == 0,
            e::GHAST => rng.random_range(0..20) == 0,
            e::MAGMA_CUBE | e::STRIDER => true,
            e::ZOMBIFIED_PIGLIN | e::PIGLIN | e::HOGLIN => self.near(-1) != state::NETHER_WART_BLOCK,
            e::STRAY | e::FROSTBITE => self.dark(rng) && (open || self.is_biome("spawns_cold_variants_underground")),
            e::HUSK | e::PARCHED | e::CAMEL_HUSK => self.dark(rng) && open,
            e::GUARDIAN => rng.random_range(0..20) == 0 || !open,
            e::BAT => !open && rng.random() && self.light.1 <= rng.random_range(0..4),
            e::GLOW_SQUID => y <= 30 && self.light == (0, 0),
            e::AXOLOTL => (1..6).any(|d| block_in_tag(self.near(-d), "axolotls_spawnable_on")),
            _ => match entity_type(kind).category {
                "creature" => block_in_tag(self.near(-1), ground_tag(kind)) && self.light.0.max(self.light.1) > 8,
                c if c.starts_with("water") => (50..64).contains(&y) || self.is_biome("allows_tropical_fish_spawns_at_any_height"),
                _ => self.dark(rng),
            },
        }
    }
}
/// Room and floor for a kind, whatever the light.
fn fits(kind: u16, get: impl Fn(i32) -> State) -> bool {
    let floor = get(-1);
    let [below, at, above] = [floor, get(0), get(1)].map(space);
    let t = entity_type(kind);
    if t.category.contains("water") || matches!(kind, e::DROWNED | e::GUARDIAN | e::AXOLOTL) {
        return at == Space::Water && above != Space::Solid;
    }
    if kind == e::STRIDER {
        return at == Space::Lava && above == Space::Open;
    }
    let flies = table::def(kind).is_some_and(|d| d.motion == table::Motion::Fly);
    let firm = below == Space::Solid && info(floor).face_sturdy(1) && info(floor).block != block::BEDROCK;
    at == Space::Open && (t.height <= 1.0 || above == Space::Open) && (firm || flies && kind != e::PARROT)
}
/// One chunk in ten has slimes deep down.
fn slime_chunk(c: ChunkPos) -> bool {
    let h = (c.0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (c.1 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    ((h ^ h >> 29).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 32).is_multiple_of(10)
}
fn room(w: &World, kind: u16, pos: Vec3) -> bool {
    let (half, height) = (entity_type(kind).width / 2.0, entity_type(kind).height);
    physics::is_free(w, Aabb { min: [pos[0] - half, pos[1], pos[2] - half], max: [pos[0] + half, pos[1] + height, pos[2] + half] })
}

pub fn tick(s: &mut Server) {
    if s.tick.is_multiple_of(20) {
        find_spawners(s);
    }
    if s.rules.spawner_blocks_work {
        run_spawners(s);
    }
    if s.config.spawn_mobs && s.rules.spawn_mobs {
        (0..s.worlds.len()).for_each(|i| natural(s, i));
        if s.tick.is_multiple_of(24000) {
            wandering_trader(s);
        }
        // every one or two minutes
        if s.rules.spawn_monsters && s.rules.spawn_phantoms && s.tick.is_multiple_of(20) && rand::random_range(0..90) == 0 {
            phantoms(s);
        }
    }
}

/// Ticks between two looks at a chunk whose blocks change.
const REFRESH: i32 = 400;

/// What decides whether it is worth trying to place mobs in a chunk.
#[derive(Clone, Copy)]
pub struct Habitat {
    /// The share of places that aren't inside of a block.
    open: f32,
    /// Categories (bits) that can live in its biomes, structures and waters, and those of its neighbours too.
    own: u8,
    tries: u8,
    stale: bool,
}
fn is_full(st: State) -> bool {
    info(st).is(flag::FULL_COLLISION)
}
impl Habitat {
    fn of(c: &Chunk) -> Self {
        let (min, max) = (c.dim.min_y(), c.dim.min_y() + c.dim.height() - 1);
        let mut free = [0; 256];
        for s in &c.sections {
            free.iter_mut().zip(s.states.columns(|st| !is_full(st))).for_each(|(a, b)| *a += b as i32);
        }
        let share = |(i, free): (usize, &i32)| {
            let (x, z) = (i as i32 & 15, i as i32 >> 4);
            let top = c.surface(x, z);
            let above = if top >= max { !is_full(c.get(x, max, z)) as i32 } else { max - top };
            (free - above - !is_full(c.get(x, min, z)) as i32) as f32 / (top - min + 1) as f32
        };
        let open = free.iter().enumerate().map(share).sum::<f32>() / 256.0;
        let wet = c.sections.iter().any(|s| s.states.may_have(|st| info(st).fluid_kind() == 1));
        let lives = |i: usize| {
            let native = c.sections.iter().any(|s| s.biomes.may_have(|b| !LISTS[b as usize].lists[i].is_empty()));
            (native || c.structures.iter().any(|a| a.has_spawns(CATEGORIES[i].0))) && (wet || !CATEGORIES[i].0.contains("water") && i != AXOLOTLS)
        };
        let own = (0..CATEGORIES.len()).filter(|i| lives(*i)).fold(0, |a, i| a | 1 << i);
        Self { open, own, tries: own, stale: false }
    }
    pub fn changed(&mut self, old: State, new: State) {
        self.stale |= is_full(old) != is_full(new) || info(new).fluid_kind() == 1;
    }
}
/// A random place in a chunk that isn't inside of a block.
fn start(c: &Chunk, rng: &mut SmallRng) -> Option<BlockPos> {
    let (min, max) = (c.dim.min_y(), c.dim.min_y() + c.dim.height() - 1);
    (0..4096).find_map(|_| {
        let (x, z) = (c.pos.0 * 16 + rng.random_range(0..16), c.pos.1 * 16 + rng.random_range(0..16));
        let y = rng.random_range(min..=c.surface(x, z));
        (y > min && y < max && !is_full(c.get(x, y, z))).then_some((x, y, z))
    })
}

fn natural(s: &mut Server, i: usize) {
    let dim = s.worlds[i].dim;
    let watching = s.players.values().filter(|p| p.body.dim == dim && p.gamemode != crate::player::GameMode::Spectator);
    let players = Crowd::new(watching.clone().map(|p| p.body.pos));
    let centers: Vec<ChunkPos> = watching.map(|p| p.body.chunk()).collect();
    let (now, range) = (s.tick, s.config.simulation_distance.min(8));
    let World { habitats, chunks, .. } = &mut s.worlds[i];
    let new = habitats.update(centers.into_iter(), range, now.is_multiple_of(100), chunks, Habitat::of);
    let turn = |c: &ChunkPos| (now as i32).wrapping_add(c.0 * 31 + c.1 * 17).rem_euclid(REFRESH) == 0;
    let stale = habitats.known.iter().filter(|(c, h)| h.stale && turn(c)).filter_map(|(c, _)| Some((*c, Habitat::of(chunks.get(c)?))));
    let stale: Vec<_> = stale.collect();
    for (c, h) in new.into_iter().chain(stale) {
        habitats.known.insert(c, h);
        // packs wander to the next chunk
        let around = (-1..=1).flat_map(|x| (-1..=1).map(move |z| (c.0 + x, c.1 + z)));
        let mut all = h.own;
        for n in around.filter(|n| *n != c) {
            if let Some(n) = habitats.known.get_mut(&n) {
                n.tries |= h.own;
                all |= n.own;
            }
        }
        habitats.known.get_mut(&c).unwrap().tries = all;
    }
    let (w, peaceful) = (&s.worlds[i], s.difficulty() == 0);
    let mut near: Vec<(ChunkPos, Habitat)> = w.habitats.known.iter().map(|(c, h)| (*c, *h)).collect();
    if near.is_empty() {
        return;
    }
    let mut counts = [0; CATEGORIES.len()];
    for e in w.entities.values().filter(|e| e.mob().is_some_and(|m| !m.persistent)) {
        if let Some(c) = CATEGORY_OF[e.body.kind as usize] {
            counts[c] += 1;
        }
    }
    let home = (dim == Dim::Overworld).then_some([s.spawn.0 as f64, s.spawn.1 as f64, s.spawn.2 as f64]);
    let darkness = if s.weather.thundering() { 10 } else { s.sky_darken() as i32 };
    let mut left: [usize; CATEGORIES.len()] = std::array::from_fn(|c| {
        let (name, cap, every) = CATEGORIES[c];
        let now = s.tick.is_multiple_of(every) && (name != "monster" || !peaceful && s.rules.spawn_monsters);
        if now { (cap * near.len()).div_ceil(289).saturating_sub(counts[c]) } else { 0 }
    });
    // start anywhere, so no chunk is favoured when the limit is close
    let first = rand::random_range(0..near.len());
    near.rotate_left(first);
    let born = pieces(&mut near, 512, |near| {
        let mut rng = SmallRng::from_rng(&mut rand::rng());
        let mut packs = vec![];
        let mut left = left;
        for (at, h) in &*near {
            let tries = (0..CATEGORIES.len()).filter(|c| h.tries >> c & 1 == 1);
            for c in tries {
                if left[c] == 0 || rng.random::<f32>() >= h.open || !players.beside(*at) {
                    continue;
                }
                let Some(start) = w.chunks.get(at).and_then(|c| start(c, &mut rng)) else { continue };
                let mut born = vec![];
                for _ in 0..3 {
                    pack(w, start, c, darkness, &players, home, &mut rng, &mut born);
                }
                left[c] = left[c].saturating_sub(born.len());
                packs.extend((!born.is_empty()).then_some((c, born)));
            }
        }
        packs
    });
    for (c, born) in born.into_iter() {
        // the threads didn't know of each other
        if left[c] == 0 {
            continue;
        }
        left[c] = left[c].saturating_sub(born.len());
        for (kind, pos) in born {
            spawn_with(s, dim, pos, kind, |_, _| {});
        }
    }
}
/// Tries to place a group of one kind around a block.
#[allow(clippy::too_many_arguments)]
fn pack(
    w: &World,
    (mut x, y, mut z): BlockPos,
    category: usize,
    darkness: i32,
    players: &Crowd,
    home: Option<Vec3>,
    rng: &mut SmallRng,
    born: &mut Vec<(u16, Vec3)>,
) {
    let mut entry: Option<(&Entry, i32)> = None;
    let mut tries = rng.random_range(1..5);
    while tries > 0 {
        tries -= 1;
        x += rng.random_range(0..6) - rng.random_range(0..6);
        z += rng.random_range(0..6) - rng.random_range(0..6);
        let at = [x as f64 + 0.5, y as f64, z as f64 + 0.5];
        let Some(c) = w.chunk_at((x, y, z)) else { continue };
        let d = players.distance(at);
        if !(24.0..128.0).contains(&d) || home.is_some_and(|h| distance(h, at) < 24.0) {
            continue;
        }
        // most places are nothing for the kind this pack is made of, whatever else is there
        if entry.is_some_and(|(e, left)| left > 0 && !fits(e.kind, |d| c.get(x, y + d, z))) {
            continue;
        }
        let biome = c.biome(x, y, z);
        let own = c.structures.iter().find_map(|a| a.spawns(CATEGORIES[category].0, (x, y, z), c.get(x, y - 1, z)));
        let list = own.unwrap_or(&LISTS[biome as usize].lists[category]);
        let (e, left) = match entry {
            Some(e) => e,
            None => {
                let Some(e) = choose(list, rng) else { return };
                let n = rng.random_range(e.min..=e.max.max(e.min));
                tries = n - 1;
                (e, n)
            }
        };
        if left == 0 || !list.iter().any(|o| o.kind == e.kind) {
            return;
        }
        entry = Some((e, left));
        let get = |p: BlockPos| w.get(p);
        let spot = Spot { get: &get, pos: (x, y, z), biome, dim: w.dim, light: c.light(x, y, z), darkness };
        if fits(e.kind, |d| c.get(x, y + d, z)) && spot.allows(e.kind, rng) && room(w, e.kind, at) {
            born.push((e.kind, at));
            entry = Some((e, left - 1));
        }
    }
}

/// Animals of a freshly generated chunk. They are saved in it like any others and appear when it is added to the world.
pub fn populate(c: &mut Chunk) {
    let (x0, z0) = (c.pos.0 * 16, c.pos.1 * 16);
    let biome = c.biome(x0 + 8, (c.surface(x0 + 8, z0 + 8) - 1).max(c.dim.min_y()), z0 + 8);
    let Some(b) = LISTS.get(biome as usize).filter(|b| !b.lists[CREATURE].is_empty()) else { return };
    let mut rng = SmallRng::from_rng(&mut rand::rng());
    let mut born = vec![];
    while rng.random_bool(b.animals.min(0.9)) {
        let Some(e) = choose(&b.lists[CREATURE], &mut rng) else { break };
        let (mut x, mut z) = (rng.random_range(0..16), rng.random_range(0..16));
        for _ in 0..rng.random_range(e.min..=e.max.max(e.min)) {
            for _ in 0..4 {
                let (wx, wz) = (x0 + x, z0 + z);
                let y = c.surface(wx, wz);
                let get = |p: BlockPos| c.get(p.0, p.1, p.2);
                let inside = y > c.dim.min_y() && y + 2 < c.dim.min_y() + c.dim.height();
                let spot = Spot { get: &get, pos: (wx, y, wz), biome, dim: c.dim, light: (15, 0), darkness: 0 };
                if inside && fits(e.kind, |d| c.get(wx, y + d, wz)) && spot.allows(e.kind, &mut rng) {
                    let pos = vec![Nbt::Double(wx as f64 + 0.5), Nbt::Double(y as f64), Nbt::Double(wz as f64 + 0.5)];
                    born.push(compound! { "id" => format!("minecraft:{}", entity_type(e.kind).name), "Pos" => pos });
                    break;
                }
                x = (x + rng.random_range(-4i32..=4)).clamp(0, 15);
                z = (z + rng.random_range(-4i32..=4)).clamp(0, 15);
            }
            x = (x + rng.random_range(-4i32..=4)).clamp(0, 15);
            z = (z + rng.random_range(-4i32..=4)).clamp(0, 15);
        }
    }
    c.entities.extend(born);
}

/// Phantoms come at night for those who haven't slept for three days.
fn phantoms(s: &mut Server) {
    let difficulty = s.difficulty();
    if s.sky_darken() < 5 || difficulty == 0 {
        return;
    }
    let mut rng = SmallRng::from_rng(&mut rand::rng());
    let w = s.world(Dim::Overworld);
    let mut born = vec![];
    for p in s.players.values().filter(|p| p.body.dim == Dim::Overworld && p.gamemode != crate::player::GameMode::Spectator) {
        let (x, y, z) = p.body.block_pos();
        let outside = y >= 63 && w.chunk_at((x, y, z)).is_some_and(|c| y >= c.surface(x, z));
        let awake = p.progress.stats.get(crate::progress::Stat::custom("time_since_rest")).max(1);
        if !outside || rng.random::<f32>() * 3.0 >= difficulty as f32 || rng.random_range(0..awake) < 72000 {
            continue;
        }
        let at = (x + rng.random_range(-10..=10), y + rng.random_range(20..35), z + rng.random_range(-10..=10));
        if w.loaded(at) && w.get(at) == state::AIR {
            born.extend(std::iter::repeat_n([at.0 as f64 + 0.5, at.1 as f64, at.2 as f64 + 0.5], rng.random_range(1..=difficulty as usize + 1)));
        }
    }
    for at in born {
        spawn_with(s, Dim::Overworld, at, e::PHANTOM, |_, _| {});
    }
}

/// Now and then a trader with two llamas visits someone.
fn wandering_trader(s: &mut Server) {
    let mut rng = SmallRng::from_rng(&mut rand::rng());
    let Some(p) = s.players.values().filter(|p| p.body.dim == Dim::Overworld).choose(&mut rng) else { return };
    let here = p.body.block_pos();
    if rng.random_range(0..10) > 0 || s.worlds[0].entities.values().any(|e| e.body.kind == e::WANDERING_TRADER) {
        return;
    }
    let (x, z) = (here.0 + rng.random_range(-40..=40), here.2 + rng.random_range(-40..=40));
    let Some(c) = s.worlds[0].chunk_at((x, 0, z)) else { return };
    let at = [x as f64 + 0.5, c.surface(x, z) as f64, z as f64 + 0.5];
    if physics::medium(&s.worlds[0], &crate::entity::Body::new(e::WANDERING_TRADER, Dim::Overworld, at)).water > 0.0 {
        return;
    }
    for kind in [e::WANDERING_TRADER, e::TRADER_LLAMA, e::TRADER_LLAMA] {
        spawn_with(s, Dim::Overworld, at, kind, |_, _| {});
    }
}

// ---- spawner blocks

/// Sets what a spawner makes.
pub fn set_spawner(c: &mut Chunk, pos: BlockPos, kind: u16) {
    let be = c.block_entities.entry(pos).or_insert_with(|| BlockEntity::new(block_entity::MOB_SPAWNER, 0));
    be.nbt.set("SpawnData", compound! { "entity" => compound! { "id" => format!("minecraft:{}", entity_type(kind).name) } });
    be.nbt.set("Delay", 20i16);
    c.dirty = true;
}
/// Collects the spawners players are close to.
fn find_spawners(s: &mut Server) {
    s.spawners.clear();
    for p in s.players.values().filter(|p| p.gamemode != crate::player::GameMode::Spectator) {
        let (at, c) = (p.body.pos, p.body.chunk());
        for near in crate::chunks::area(c, 1) {
            let Some(chunk) = s.worlds[p.body.dim as usize].chunks.get(&near) else { continue };
            for (pos, _) in chunk.block_entities.iter().filter(|b| b.1.kind == block_entity::MOB_SPAWNER) {
                if distance(crate::blocks::center(*pos), at) < 16.0 && !s.spawners.contains(&(p.body.dim, *pos)) {
                    s.spawners.push((p.body.dim, *pos));
                }
            }
        }
    }
}
fn run_spawners(s: &mut Server) {
    for i in 0..s.spawners.len() {
        let (dim, pos) = s.spawners[i];
        let Some(be) = s.world_mut(dim).chunk_at_mut(pos).and_then(|c| c.block_entities.get_mut(&pos)) else { continue };
        let get = |k: &str, or: i64| be.nbt.i64(k).unwrap_or(or);
        let delay = get("Delay", 20);
        if delay > 0 {
            be.nbt.set("Delay", delay as i16 - 1);
            continue;
        }
        let (count, range, most) = (get("SpawnCount", 4), get("SpawnRange", 4) as f64, get("MaxNearbyEntities", 6));
        let wait = rand::random_range(get("MinSpawnDelay", 200)..=get("MaxSpawnDelay", 800).max(get("MinSpawnDelay", 200)));
        be.nbt.set("Delay", wait as i16);
        let kind = be.nbt.get("SpawnData").and_then(|d| d.get("entity")).and_then(|e| e.str("id")).and_then(|n| id_of("entity_type", strip_ns(n)));
        let Some(kind) = kind.filter(|k| table::def(*k).is_some()) else { continue };
        if s.difficulty() == 0 && entity_type(kind).category == "monster" {
            continue;
        }
        let mid = crate::blocks::center(pos);
        let mut rng = SmallRng::from_rng(&mut rand::rng());
        for _ in 0..count {
            let around = s.world(dim).entities.values().filter(|e| e.body.kind == kind && distance(e.body.pos, mid) < range * 2.0).count();
            if around as i64 >= most {
                break;
            }
            let mut off = || (rng.random::<f64>() - rng.random::<f64>()) * range;
            let at = [mid[0] + off(), pos.1 as f64 + (off() / range * 1.5).round(), mid[2] + off()];
            let (w, p) = (s.world(dim), crate::entity::block_pos(at));
            let Some(c) = w.chunk_at(p) else { continue };
            let (sky, block) = c.light(p.0, p.1, p.2);
            let dark = (sky as i32 - s.sky_darken() as i32).max(block as i32) <= 7;
            let dark = dark || matches!(kind, e::BLAZE | e::MAGMA_CUBE | e::SILVERFISH); // they do not mind light
            if room(w, kind, at) && (dark || entity_type(kind).category != "monster") {
                spawn_with(s, dim, at, kind, |_, _| {});
                s.level_event(dim, pos, 2004, 0, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::biome;

    #[test]
    fn biomes_have_mobs() {
        let plains = &LISTS[biome::PLAINS as usize];
        assert!(plains.lists[0].iter().any(|e| e.kind == e::CREEPER && e.weight > 0));
        assert!(plains.lists[CREATURE].iter().any(|e| e.kind == e::COW));
        let mut rng = SmallRng::seed_from_u64(1);
        let horses = (0..5000).filter(|_| choose(&plains.lists[CREATURE], &mut rng).unwrap().kind == e::HORSE).count();
        assert!((300..700).contains(&horses), "{horses}");
    }
    #[test]
    fn nights_are_dark() {
        assert_eq!([6000, 18000, 22330].map(sky_darkness), [0, 11, 11]);
        assert!((0..11).contains(&sky_darkness(0)) && (0..24000).all(|t| (0..=11).contains(&sky_darkness(t))));
    }
    #[test]
    fn new_chunks_get_animals() {
        use gourd_world::{Flat, Generator};
        let mut found = 0;
        for x in 0..200 {
            let mut c = Flat.generate(Dim::Overworld, (x, 0));
            populate(&mut c);
            found += c.entities.len();
            assert!(c.entities.iter().all(|e| e.get("Pos").unwrap().as_list()[1].as_f64() == Some(-60.0)));
        }
        assert!(found > 20, "{found}");
    }
}
