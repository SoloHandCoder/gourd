//! World generation driven by the official data: the same seed gives the same landscape as the original game.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments, clippy::type_complexity)]

mod aquifer;
mod biome;
mod blocks;
mod carver;
mod caves;
mod city;
mod connect;
mod data;
mod decorate;
mod density;
mod features;
mod fortress;
mod jigsaw;
mod kit;
mod mansion;
mod material;
mod mineshaft;
mod monument;
mod noise;
pub mod place;
mod placement;
mod portal;
mod providers;
mod region;
mod rng;
mod ruins;
mod sculk;
mod shapes;
mod sketch;
mod stronghold;
mod structure;
mod template;
pub use biome::cold;
pub use template::Flip;
mod temples;
mod terrain;
mod tree;

use data::WG;
use decorate::{AROUND, Decorations};
use density::{Scratch, Vol};
use gourd_data::fast::HashMap;
use gourd_world::{BlockPos, Chunk, ChunkPos, Dim, Generator, StructureArea};
use region::Diff;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use structure::{Beard, Structures};
use terrain::{Base, Terrain};

/// A seed as typed by a user: a number, or any text. `None` when empty, meaning a random one.
pub fn parse_seed(text: &str) -> Option<i64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    Some(t.parse().unwrap_or_else(|_| rng::java_hash(t) as i64))
}

pub use rng::Rng;

/// The default world type.
pub struct NormalGenerator {
    dims: [World; 3],
}

struct World {
    terrain: Terrain,
    decorations: OnceLock<Decorations>,
    structures: OnceLock<Structures>,
    bases: Cache<Base>,
    diffs: Cache<[Diff; 9]>,
}

/// Remembers recent chunks. Threads that need the same one wait for each other instead of making it twice.
struct Cache<T> {
    map: Mutex<HashMap<ChunkPos, Slot<T>>>,
    size: AtomicUsize,
    /// Calls of [`Cache::forget_old`] so far.
    round: AtomicU64,
}
struct Slot<T> {
    /// When it was used last: a number that grows with each use, and the round.
    used: u64,
    round: u64,
    value: Arc<OnceLock<Arc<T>>>,
}
/// Rounds (seconds) that something unused is remembered.
const KEEP: u64 = 60;
/// Bases and diffs to remember, for a number of players. A finished chunk needs 25 bases and 9 diffs, nearly all of which
/// the next row of chunks needs as well: with fewer, everything is made again for every row.
fn sizes(players: usize) -> (usize, usize) {
    (300 + 100 * players, 520 + 80 * players)
}

impl<T> Cache<T> {
    fn new(size: usize) -> Self {
        Self { map: Mutex::default(), size: size.into(), round: 0.into() }
    }
    fn get(&self, pos: ChunkPos, make: impl FnOnce() -> T) -> Arc<T> {
        static CLOCK: AtomicU64 = AtomicU64::new(0);
        let now = CLOCK.fetch_add(1, Ordering::Relaxed);
        let slot = {
            let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
            let size = self.size.load(Ordering::Relaxed);
            if m.len() >= size && !m.contains_key(&pos) {
                // drop a quarter at once, so that this happens rarely
                let mut ages: Vec<u64> = m.values().map(|e| e.used).collect();
                let old = ages.len() - size / 4 * 3;
                let limit = *ages.select_nth_unstable(old).1;
                m.retain(|_, e| e.used > limit);
            }
            let round = self.round.load(Ordering::Relaxed);
            let e = m.entry(pos).or_insert_with(|| Slot { used: 0, round, value: Arc::default() });
            (e.used, e.round) = (now, round);
            e.value.clone()
        };
        slot.get_or_init(|| Arc::new(make())).clone()
    }
    /// Takes out what wasn't used for a while. Freeing it takes time, so the caller decides where that happens.
    fn forget_old(&self) -> Vec<Slot<T>> {
        let round = self.round.fetch_add(1, Ordering::Relaxed);
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let old: Vec<ChunkPos> = m.iter().filter(|(_, e)| e.round + KEEP < round).map(|(p, _)| *p).collect();
        let out = old.iter().filter_map(|p| m.remove(p)).collect();
        if m.capacity() > 4 * m.len().max(256) {
            m.shrink_to_fit();
        }
        out
    }
}

impl World {
    fn base(&self, pos: ChunkPos) -> Arc<Base> {
        self.bases.get(pos, || {
            let structures = self.structures();
            let around = structures.around(&self.terrain, pos);
            let mut b = self.terrain.base(pos, Beard::new(&around, pos).as_ref());
            structures.build(&self.terrain, &around, &mut b);
            b
        })
    }
    fn structures(&self) -> &Structures {
        self.structures.get_or_init(|| Structures::new(&self.terrain))
    }
    fn decorations(&self) -> &Decorations {
        self.decorations.get_or_init(|| Decorations::new(&self.terrain))
    }
    fn diff(&self, (x, z): ChunkPos) -> Arc<[Diff; 9]> {
        self.diffs.get((x, z), || {
            let bases = std::array::from_fn(|i| self.base((x + i as i32 % 3 - 1, z + i as i32 / 3 - 1)));
            self.decorations().run(&self.terrain, &bases)
        })
    }
    fn chunk(&self, (x, z): ChunkPos) -> Chunk {
        let own = self.diff((x, z));
        let others = AROUND.map(|(dx, dz)| (self.diff((x + dx, z + dz)), ((1 - dz) * 3 + 1 - dx) as usize));
        let base = self.base((x, z));
        let mut c = decorate::finish(&self.terrain, &base, &own[4], std::array::from_fn(|i| &others[i].0[others[i].1]));
        self.connect(&mut c, &base.extras.joints);
        c
    }
    /// Joins fences and the like of structures with what is next to them, also in other chunks.
    fn connect(&self, c: &mut Chunk, joints: &[BlockPos]) {
        for &p in joints {
            let get = |(x, y, z): BlockPos| {
                let (pos, y_in) = ((x >> 4, z >> 4), y - self.terrain.dim.min_y());
                if pos == c.pos {
                    c.get(x, y, z)
                } else if (0..self.terrain.dim.height()).contains(&y_in) {
                    self.base(pos).states[(y_in >> 4) as usize].get(((y_in & 15) << 8 | (z & 15) << 4 | x & 15) as usize)
                } else {
                    gourd_data::state::AIR
                }
            };
            let old = get(p);
            if connect::connects(old) {
                let new = connect::settle(old, p, &get);
                if new != old {
                    c.set(p.0, p.1, p.2, new);
                }
            }
        }
    }
}

impl NormalGenerator {
    pub fn new(seed: i64) -> Self {
        let dims = Dim::ALL.map(|d| World {
            terrain: Terrain::new(d, seed),
            decorations: OnceLock::new(),
            structures: OnceLock::new(),
            bases: Cache::new(sizes(1).0),
            diffs: Cache::new(sizes(1).1),
        });
        Self { dims }
    }

    /// A column of a chunk where a player can stand under the open sky.
    fn landing(&self, pos: ChunkPos) -> Option<BlockPos> {
        let c = self.generate(Dim::Overworld, pos);
        let sea = self.dims[0].terrain.heights.sea;
        let fits = |x: i32, z: i32| {
            let y = c.surface(x, z);
            let ground = c.get(x, y - 1, z);
            let good = y > sea && gourd_data::block_in_tag(ground, "valid_spawn") || gourd_data::block_in_tag(ground, "sand") && y > sea;
            good.then_some((x, y, z))
        };
        (0..256).map(|i| (i * 7 + 136) & 255).find_map(|i| fits(pos.0 * 16 + (i & 15), pos.1 * 16 + (i >> 4)))
    }
}

impl Generator for NormalGenerator {
    fn expect(&self, dim: Dim, players: usize) {
        let (w, (bases, diffs)) = (&self.dims[dim as usize], sizes(players.max(1)));
        w.bases.size.store(bases, Ordering::Relaxed);
        w.diffs.size.store(diffs, Ordering::Relaxed);
        let old = (w.bases.forget_old(), w.diffs.forget_old());
        if !old.0.is_empty() || !old.1.is_empty() {
            std::thread::spawn(move || drop(old));
        }
    }
    fn find_biome(&self, dim: Dim, wanted: &[u16], from: BlockPos, radius: i32) -> Option<(u16, BlockPos)> {
        self.dims[dim as usize].terrain.find_biome(wanted, from, radius)
    }
    fn generate(&self, dim: Dim, pos: ChunkPos) -> Chunk {
        self.dims[dim as usize].chunk(pos)
    }
    fn locate(&self, dim: Dim, what: &str, from: BlockPos, radius: i32) -> Option<BlockPos> {
        self.locate_except(dim, what, from, radius, &|_| false)
    }
    fn locate_except(&self, dim: Dim, what: &str, from: BlockPos, radius: i32, skip: &dyn Fn(BlockPos) -> bool) -> Option<BlockPos> {
        let w = &self.dims[dim as usize];
        let what = gourd_data::strip_ns(what);
        let tag = what.strip_prefix('#').map(|t| &WG["structure_tag"][gourd_data::strip_ns(t)]);
        let wanted = |name: &str| match tag {
            Some(t) => t.as_array().is_some_and(|t| t.iter().any(|n| n == name)),
            None => name == what,
        };
        w.structures().locate(&w.terrain, &wanted, from, radius, skip)
    }
    fn structures(&self, dim: Dim, pos: ChunkPos) -> Vec<StructureArea> {
        let w = &self.dims[dim as usize];
        w.structures().areas(&w.terrain, pos)
    }
    fn biome_map(&self, dim: Dim, (x, y, z): BlockPos, step: i32, size: usize) -> Option<Vec<u16>> {
        let v = Vol { size: [size, 1, size], min: [x, y & !3, z], step: [step; 3] };
        let cells = self.dims[dim as usize].terrain.cells(&v, &mut Scratch::default());
        Some((0..size * size).map(|i| cells[i % size * size + i / size]).collect())
    }
    fn spawn(&self) -> BlockPos {
        // inland and away from rivers, as near to the middle of the world as possible
        let t = &self.dims[0].terrain;
        let mut s = Scratch::default();
        let mut tries = 0;
        for ring in 0..200i32 {
            for i in 0..(ring * 8).max(1) {
                let (side, along) = if ring == 0 { (0, 0) } else { (i / (ring * 2), i % (ring * 2) - ring) };
                let (cx, cz) = [(along, -ring), (ring, along), (-along, ring), (-ring, -along)][side as usize];
                let (cx, cz) = (cx * 2, cz * 2);
                let [_, _, continents, _, ridges] = t.climate(cx * 16 + 8, cz * 16 + 8, &mut s);
                if continents < -0.11 || ridges.abs() < 0.16 {
                    continue;
                }
                if let Some(p) = self.landing((cx, cz)) {
                    return p;
                }
                tries += 1;
                if tries > 60 {
                    return (8, t.heights.sea + 1, 8);
                }
            }
        }
        (8, t.heights.sea + 1, 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{block_of, info, prop, state};

    #[test]
    fn unused_land_is_forgotten() {
        let (c, mut made) = (Cache::<u8>::new(1000), 0);
        let mut get = |c: &Cache<u8>, x: i32| {
            c.get((x, 0), || {
                made += 1;
                1
            });
            made
        };
        get(&c, 1);
        get(&c, 2);
        for _ in 0..3 * KEEP {
            assert!(c.forget_old().len() <= 1);
            get(&c, 1);
        }
        assert_eq!(get(&c, 1), 2, "in use, so still there");
        assert_eq!(get(&c, 2), 3, "made again");
    }

    fn blocks(c: &Chunk) -> Vec<u16> {
        c.sections.iter().flat_map(|s| (0..4096).map(|i| s.states.get(i))).collect()
    }

    #[test]
    fn features_are_known() {
        let g = NormalGenerator::new(1);
        let missing: Vec<_> = g.dims.iter().flat_map(|w| w.decorations().missing(&w.terrain)).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn order_does_not_matter() {
        for (dim, at) in [(Dim::Overworld, (5, -3)), (Dim::Nether, (0, 2)), (Dim::End, (70, 3))] {
            let (a, b) = (NormalGenerator::new(12345), NormalGenerator::new(12345));
            let first = a.generate(dim, at);
            for (dx, dz) in [(1, 1), (-1, 0), (2, 0), (0, -1)] {
                b.generate(dim, (at.0 + dx, at.1 + dz));
            }
            let later = b.generate(dim, at);
            assert!(blocks(&first) == blocks(&later), "{dim:?}");
            assert_eq!(first.block_entities.len(), later.block_entities.len());
        }
    }

    /// Plants made of two halves must stay whole at chunk borders and nothing may hang in the air.
    #[test]
    fn borders_are_clean() {
        let g = NormalGenerator::new(12345);
        for cx in 0..5 {
            for cz in -6..-1 {
                let c = g.generate(Dim::Overworld, (cx, cz));
                for x in cx * 16..cx * 16 + 16 {
                    for z in cz * 16..cz * 16 + 16 {
                        for y in -60..200 {
                            let s = c.get(x, y, z);
                            if features::is_double_plant(s) {
                                let other = c.get(x, if prop(s, "half") == Some("lower") { y + 1 } else { y - 1 }, z);
                                assert_eq!(block_of(other).name, block_of(s).name, "at {x} {y} {z}");
                            }
                            if s == state::SHORT_GRASS {
                                assert!(info(c.get(x, y - 1, z)).collision != 0, "at {x} {y} {z}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Their pillars are raised above the terrain the noise made.
    #[test]
    fn eroded_badlands() {
        let g = NormalGenerator::new(1);
        let (t, s) = (&g.dims[0].terrain, &mut Scratch::default());
        let has = |c: &gourd_world::chunk::Cells| (0..4096).any(|i| c.get(i) == gourd_data::biome::ERODED_BADLANDS);
        let mut found = 0;
        for i in 0..60 * 60 {
            let pos = ((i % 60 - 30) * 50, (i / 60 - 30) * 50);
            *s = Scratch::default();
            if t.climate(pos.0 * 16, pos.1 * 16, s)[0] > 0.5 && t.biomes(pos, s)[8..14].iter().any(has) {
                (-1..=1).for_each(|d| drop(t.base((pos.0 + d, pos.1), None)));
                found += 1;
            }
        }
        assert!(found > 3, "{found}");
    }

    #[test]
    fn spawn_is_dry_land() {
        for seed in [0, 1, 12345, -987654321] {
            let g = NormalGenerator::new(seed);
            let (x, y, z) = g.spawn();
            let c = g.generate(Dim::Overworld, (x >> 4, z >> 4));
            assert!(info(c.get(x, y - 1, z)).collision != 0 && y > 62, "{seed}: {x} {y} {z}");
            assert!((y..y + 2).all(|y| info(c.get(x, y, z)).collision == 0 && info(c.get(x, y, z)).fluid == 0), "{seed}: {x} {y} {z}");
            println!("{seed}: {x} {y} {z} {}", gourd_data::name_of("worldgen/biome", c.biome(x, y, z)));
        }
    }

    #[test]
    fn seeds() {
        assert_eq!((parse_seed(""), parse_seed("-12"), parse_seed("gourd")), (None, Some(-12), Some(rng::java_hash("gourd") as i64)));
    }
}
