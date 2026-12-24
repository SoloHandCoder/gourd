//! Builds features, structures and templates in a world that exists already, for `/place`.
use crate::NormalGenerator;
use crate::connect::{connects, settle};
use crate::jigsaw::Jigsaw;
use crate::placement::Loader;
use crate::region::{Diff, Region};
use crate::rng::Rng;
use crate::structure::{Extras, Start, Structures};
use crate::template::{Bounds, Flip, Options, Place, Pose, Process, Template, Turn};
use crate::terrain::{Base, Terrain};
use gourd_data::fast::HashMap;
use gourd_data::{State, state, strip_ns};
use gourd_protocol::Nbt;
use gourd_world::chunk::{BlockEntity, Cells};
use gourd_world::{BlockPos, Chunk, ChunkPos, Dim};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub enum What<'a> {
    Feature(&'a str),
    Structure(&'a str),
    Jigsaw {
        pool: &'a str,
        target: &'a str,
        depth: i32,
    },
    Template {
        name: &'a str,
        turn: Turn,
        flip: Flip,
        /// Share of the blocks that appear.
        integrity: f32,
        /// Blocks stay as they were saved instead of connecting to what is around.
        strict: bool,
    },
}
#[derive(Debug, PartialEq)]
pub enum Refusal {
    Unknown,
    Unloaded(Vec<ChunkPos>),
    /// It can't stand there.
    Failed,
}
/// What has to change.
#[derive(Default)]
pub struct Built {
    pub blocks: Vec<(BlockPos, State)>,
    pub entities: Vec<(BlockPos, BlockEntity)>,
    pub mobs: Vec<Nbt>,
    /// Fluids that should start to flow.
    pub flows: Vec<BlockPos>,
}

pub struct Setting<'a> {
    pub seed: i64,
    pub dim: Dim,
    /// First free height everywhere in flat worlds.
    pub ground: Option<i32>,
    /// Chunks as they are now, `None` where none is loaded.
    pub chunk: &'a dyn Fn(ChunkPos) -> Option<&'a Chunk>,
}

pub fn place(s: &Setting, what: &What, at: BlockPos, random: i64) -> Result<Built, Refusal> {
    // the last one is kept, since loading all of it takes a while
    static LAST: Mutex<Option<(i64, Arc<NormalGenerator>)>> = Mutex::new(None);
    let g = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let (seed, g) = last.get_or_insert_with(|| (s.seed, Arc::new(NormalGenerator::new(s.seed))));
        if *seed != s.seed {
            (*seed, *g) = (s.seed, Arc::new(NormalGenerator::new(s.seed)));
        }
        g.clone()
    };
    let t = &g.dims[s.dim as usize].terrain;
    let mut d = Draft { t, chunk: s.chunk, chunks: BTreeMap::new(), entities: BTreeMap::new(), joints: vec![], built: Built::default() };
    let home = (at.0 >> 4, at.2 >> 4);
    let mut r = Rng::legacy(random);
    match what {
        What::Feature(name) => {
            let l = Loader { heights: t.heights, seed: t.seed, biomes: None };
            let f = l.feature(&strip_ns(name).into()).ok_or(Refusal::Unknown)?;
            d.load(Bounds::of((at.0 - 16, 0, at.2 - 16), (at.0 + 16, 0, at.2 + 16)))?;
            if !d.decorate(home, random, |w| f.place(w, &mut r, at)) {
                return Err(Refusal::Failed);
            }
        }
        What::Structure(name) => {
            let start = Structures::single(t, strip_ns(name), home, s.ground).ok_or(Refusal::Failed)?;
            d.raise(&start, random)?;
        }
        What::Jigsaw { pool, target, depth } => {
            let start = Jigsaw::by_hand(t, strip_ns(pool), strip_ns(target), *depth, at, s.ground, &mut r).ok_or(Refusal::Failed)?;
            d.raise(&start, random)?;
        }
        What::Template { name, turn, flip, integrity, strict } => {
            let template = Template::known(strip_ns(name)).ok_or(Refusal::Unknown)?;
            let pose = Pose { flip: *flip, ..Pose::new(at, *turn) };
            let clip = pose.bounds(template.size);
            if template.size.contains(&0) {
                return Err(Refusal::Failed);
            }
            d.load(clip)?;
            let steps: &[Process] = if *integrity < 1.0 { &[Process::Rot(None, *integrity)] } else { &[] };
            let shared = !steps.is_empty();
            let mobs = matches!(flip, Flip::None);
            template.place(&mut d, &mut r, pose, &Options { steps, clip, water: true, center: at, shared, seed: random, known: *strict, mobs });
            d.settle();
        }
    }
    Ok(d.finish())
}

/// A copy of the chunks that are built in.
struct Draft<'t, 'a> {
    t: &'t Terrain,
    chunk: &'a dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    /// With the blocks they had before; none if the chunk isn't there.
    chunks: BTreeMap<ChunkPos, (Arc<Base>, Option<Vec<Arc<Cells>>>)>,
    entities: BTreeMap<BlockPos, BlockEntity>,
    joints: Vec<BlockPos>,
    built: Built,
}

impl Draft<'_, '_> {
    fn load(&mut self, b: Bounds) -> Result<(), Refusal> {
        let mut missing = vec![];
        for x in b.min[0] >> 4..=b.max[0] >> 4 {
            for z in b.min[2] >> 4..=b.max[2] >> 4 {
                self.base((x, z));
                if self.chunks[&(x, z)].1.is_none() {
                    missing.push((x, z));
                }
            }
        }
        if missing.is_empty() { Ok(()) } else { Err(Refusal::Unloaded(missing)) }
    }
    fn base(&mut self, pos: ChunkPos) -> Arc<Base> {
        let (t, chunk) = (self.t, self.chunk);
        let new = || {
            let old = chunk(pos);
            let empty = Chunk::new(t.dim, pos);
            let sections = &old.unwrap_or(&empty).sections;
            let states: Vec<_> = sections.iter().map(|s| Arc::new(s.states.clone())).collect();
            let mut b = Base {
                pos,
                states: states.clone(),
                biomes: sections.iter().map(|s| s.biomes.clone()).collect(),
                surface: [0; 256],
                floor: [0; 256],
                motion: [0; 256],
                kinds: vec![],
                flows: vec![],
                extras: Extras::default(),
            };
            measure(&mut b, t);
            (Arc::new(b), old.map(|_| states))
        };
        self.chunks.entry(pos).or_insert_with(new).0.clone()
    }
    fn change(&mut self, pos: ChunkPos, f: impl FnOnce(&mut Base)) {
        self.base(pos);
        if let Some(b) = self.chunks.get_mut(&pos).and_then(|c| Arc::get_mut(&mut c.0)) {
            f(b);
        }
    }
    /// Runs something that decorates the 3x3 chunks around one.
    fn decorate(&mut self, center: ChunkPos, random: i64, f: impl FnOnce(&mut Region) -> bool) -> bool {
        let place = |i: usize| (center.0 + i as i32 % 3 - 1, center.1 + i as i32 / 3 - 1);
        let bases: [Arc<Base>; 9] = std::array::from_fn(|i| self.base(place(i)));
        let mut w = Region::new(center, self.t.heights, self.t.dim.min_y(), &bases, Rng::legacy(random));
        let done = f(&mut w);
        let diffs = w.finish();
        drop(bases);
        for (i, Diff { blocks, entities, mobs, flows }) in diffs.into_iter().enumerate() {
            self.built.mobs.extend(mobs);
            self.built.flows.extend(flows);
            if !blocks.is_empty() {
                let (pos, t) = (place(i), self.t);
                let min = t.dim.min_y();
                self.change(pos, |b| {
                    for (at, s) in &blocks {
                        Arc::make_mut(&mut b.states[(at >> 12) as usize]).set((at & 4095) as usize, *s);
                    }
                    measure(b, t);
                });
                for (at, _) in blocks {
                    let p = (pos.0 * 16 + (at & 15) as i32, min + (at >> 8) as i32, pos.1 * 16 + (at >> 4 & 15) as i32);
                    self.entities.remove(&p);
                }
            }
            self.entities.extend(entities);
        }
        done
    }
    fn raise(&mut self, s: &Start, random: i64) -> Result<(), Refusal> {
        let b = s.pieces.iter().map(|p| p.bounds.grow(p.part.reach())).reduce(|a, b| a.join(&b)).ok_or(Refusal::Failed)?;
        self.load(b)?;
        let mut features = vec![];
        for pos in self.chunks.keys().copied().collect::<Vec<_>>() {
            let t = self.t;
            let mut done = None;
            self.change(pos, |b| {
                Structures::raise(t, vec![s], b);
                done = Some((std::mem::take(&mut b.extras), std::mem::take(&mut b.flows)));
                measure(b, t);
            });
            let Some((e, flows)) = done else { continue };
            self.entities.extend(e.entities);
            self.built.mobs.extend(e.mobs);
            self.built.flows.extend(flows);
            self.joints.extend(e.joints);
            features.extend(e.features.into_iter().flat_map(|f| f.2).map(|f| (pos, f)));
        }
        self.settle();
        let mut r = Rng::legacy(random);
        for (pos, (f, p)) in features {
            self.decorate(pos, random, |w| f.place(w, &mut r, p));
        }
        Ok(())
    }
    /// Connects fences and the like.
    fn settle(&mut self) {
        for p in std::mem::take(&mut self.joints) {
            let old = self.get(p);
            if connects(old) {
                let around: HashMap<BlockPos, State> = {
                    let near = (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| (p.0 + x, p.1 + y, p.2 + z))));
                    let near: Vec<_> = near.collect();
                    near.iter().for_each(|q| drop(self.base((q.0 >> 4, q.2 >> 4))));
                    near.into_iter().map(|q| (q, self.get(q))).collect()
                };
                let new = settle(old, p, &|q| around.get(&q).copied().unwrap_or(state::AIR));
                Place::set(self, p, new);
            }
        }
    }
    fn finish(self) -> Built {
        let mut out = self.built;
        let min = self.t.dim.min_y();
        for (pos, (b, old)) in &self.chunks {
            for (y, (new, old)) in b.states.iter().zip(old.iter().flatten()).enumerate() {
                if Arc::ptr_eq(new, old) {
                    continue;
                }
                let changed = (0..4096).filter(|i| new.get(*i) != old.get(*i));
                let at = |i: usize| (pos.0 * 16 + (i as i32 & 15), min + (y * 16 + (i >> 8)) as i32, pos.1 * 16 + (i as i32 >> 4 & 15));
                out.blocks.extend(changed.map(|i| (at(i), new.get(i))));
            }
        }
        let there = |p: &BlockPos| self.chunks.get(&(p.0 >> 4, p.2 >> 4)).is_some_and(|c| c.1.is_some());
        out.entities = self.entities.iter().filter(|e| there(e.0)).map(|(p, e)| (*p, e.clone())).collect();
        out.flows.retain(there);
        out
    }
    fn cell(&self, p: BlockPos) -> Option<(ChunkPos, usize, usize)> {
        let y = p.1 - self.t.dim.min_y();
        let i = ((p.1 & 15) << 8 | (p.2 & 15) << 4 | p.0 & 15) as usize;
        (0..self.t.dim.height()).contains(&y).then_some(((p.0 >> 4, p.2 >> 4), (y >> 4) as usize, i))
    }
}

/// Finds out how high everything is.
fn measure(b: &mut Base, t: &Terrain) {
    let h = b.count_heights(t.dim.min_y());
    (b.surface, b.floor, b.motion) = (h[0], h[1], h[2]);
    b.extras.heights = Some(h);
}

impl Place for Draft<'_, '_> {
    fn get(&self, p: BlockPos) -> State {
        self.cell(p).and_then(|(c, s, i)| Some(self.chunks.get(&c)?.0.states[s].get(i))).unwrap_or(state::AIR)
    }
    fn set(&mut self, p: BlockPos, new: State) -> bool {
        let Some((c, s, i)) = self.cell(p) else { return false };
        self.entities.remove(&p);
        self.change(c, |b| Arc::make_mut(&mut b.states[s]).set(i, new));
        true
    }
    fn ground(&self, x: i32, z: i32) -> i32 {
        self.chunks.get(&(x >> 4, z >> 4)).map_or(0, |c| c.0.surface[((z & 15) << 4 | x & 15) as usize] as i32)
    }
    fn set_entity(&mut self, p: BlockPos, be: BlockEntity) {
        self.entities.insert(p, be);
    }
    fn add_mob(&mut self, _: BlockPos, mob: Nbt) {
        self.built.mobs.push(mob);
    }
    fn join(&mut self, p: BlockPos) {
        self.joints.push(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::block_of;

    const GROUND: i32 = 70;

    /// Builds on a stone floor of 40x40 chunks.
    fn build(what: What, at: BlockPos, dim: Dim) -> Result<Built, Refusal> {
        let mut chunks = HashMap::default();
        for i in 0..1600 {
            let pos = (i % 40 - 20, i / 40 - 20);
            let mut c = Chunk::new(dim, pos);
            for i in 0..256 {
                c.set(pos.0 * 16 + (i & 15), GROUND - 1, pos.1 * 16 + (i >> 4), state::GRASS_BLOCK);
            }
            chunks.insert(pos, c);
        }
        place(&Setting { seed: 1, dim, ground: Some(GROUND), chunk: &|p| chunks.get(&p) }, &what, at, 5)
    }
    fn count(b: &Built, name: &str) -> usize {
        b.blocks.iter().filter(|(_, s)| block_of(*s).name == name).count()
    }

    #[test]
    fn features() {
        let b = build(What::Feature("minecraft:oak"), (15, GROUND, 0), Dim::Overworld).unwrap();
        assert!(count(&b, "oak_log") >= 4 && count(&b, "oak_leaves") > 20);
        // also in the chunk next to it
        assert!(b.blocks.iter().any(|(p, _)| p.0 >= 16) && b.blocks.iter().any(|(p, _)| p.0 < 16));
        let no = |what, at| build(what, at, Dim::Overworld).err();
        assert_eq!(no(What::Feature("nothing"), (0, GROUND, 0)), Some(Refusal::Unknown));
        assert_eq!(no(What::Feature("oak"), (0, 318, 0)), Some(Refusal::Failed));
        assert!(matches!(no(What::Feature("oak"), (330, GROUND, 0)), Some(Refusal::Unloaded(_))));
    }

    #[test]
    fn structures() {
        let village = build(What::Structure("minecraft:village_plains"), (8, 0, 8), Dim::Overworld).unwrap();
        assert!(village.blocks.len() > 1000 && count(&village, "bell") > 0);
        assert!(village.mobs.iter().any(|m| m.str("id").is_some_and(|i| i.ends_with("villager"))));
        // features that belong to it
        assert!(count(&village, "short_grass") + count(&village, "oak_leaves") + count(&village, "hay_block") > 0);
        // none of its biomes is around
        assert!(count(&build(What::Structure("desert_pyramid"), (8, 0, 8), Dim::Overworld).unwrap(), "tnt") > 0);
        assert!(!build(What::Structure("fortress"), (8, 0, 8), Dim::Nether).unwrap().blocks.is_empty());
        // of another dimension
        assert!(count(&build(What::Structure("end_city"), (8, 0, 8), Dim::Overworld).unwrap(), "purpur_block") > 0);
    }

    #[test]
    fn templates() {
        let name = "minecraft:igloo/top";
        let whole =
            |turn, flip, integrity| build(What::Template { name, turn, flip, integrity, strict: false }, (0, 100, 0), Dim::Overworld).unwrap();
        let a = whole(0, Flip::None, 1.0);
        assert!(count(&a, "snow_block") > 50 && !a.entities.is_empty());
        assert_eq!(count(&whole(1, Flip::WestEast, 1.0), "snow_block"), count(&a, "snow_block"));
        let half = count(&whole(0, Flip::None, 0.5), "snow_block");
        assert!(half > 0 && half < count(&a, "snow_block"));
        let none = build(What::Template { name: "a:b", turn: 0, flip: Flip::None, integrity: 1.0, strict: false }, (0, 100, 0), Dim::Overworld);
        assert_eq!(none.err(), Some(Refusal::Unknown));
    }

    #[test]
    fn jigsaws() {
        let what = What::Jigsaw { pool: "minecraft:village/plains/town_centers", target: "minecraft:bottom", depth: 3 };
        assert!(!build(what, (0, 100, 0), Dim::Overworld).unwrap().blocks.is_empty());
        let what = What::Jigsaw { pool: "minecraft:village/plains/town_centers", target: "minecraft:nothing", depth: 3 };
        assert_eq!(build(what, (0, 100, 0), Dim::Overworld).err(), Some(Refusal::Failed));
    }
}
