//! The 3x3 chunks a feature may touch: base terrain shared with the cache, copied where something is placed.
use crate::biome;
use crate::providers::Heights;
use crate::rng::Rng;
use crate::template::Bounds;
use crate::terrain::{Base, blocks_motion, motion_blocking};
use gourd_data::fast::HashMap;
use gourd_data::{State, block_in_tag, flag, info, state};
use gourd_protocol::Nbt;
use gourd_world::chunk::{BlockEntity, Cells};
use gourd_world::{BlockPos, ChunkPos};
use std::sync::Arc;

/// Directions are numbered like block faces: down, up, north, south, west, east.
pub type Dir = usize;
pub const DOWN: Dir = 0;
pub const UP: Dir = 1;
pub const NORTH: Dir = 2;
pub const SOUTH: Dir = 3;
pub const WEST: Dir = 4;
pub const EAST: Dir = 5;
pub const STEP: [BlockPos; 6] = [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
pub const NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
/// Clockwise, which is also the order random picks are numbered in.
pub const HORIZONTAL: [Dir; 4] = [NORTH, EAST, SOUTH, WEST];

pub fn axis(d: Dir) -> &'static str {
    ["y", "z", "x"][d / 2]
}
pub fn clockwise(d: Dir) -> Dir {
    [d, d, EAST, WEST, NORTH, SOUTH][d]
}
pub fn dir_of(name: &str) -> Option<Dir> {
    NAMES.iter().position(|n| *n == name)
}
pub fn random_horizontal(r: &mut Rng) -> Dir {
    HORIZONTAL[r.int(4) as usize]
}
pub fn add(p: BlockPos, x: i32, y: i32, z: i32) -> BlockPos {
    (p.0 + x, p.1 + y, p.2 + z)
}
pub fn step(p: BlockPos, d: Dir, n: i32) -> BlockPos {
    let s = STEP[d];
    (p.0 + s.0 * n, p.1 + s.1 * n, p.2 + s.2 * n)
}
pub fn below(p: BlockPos) -> BlockPos {
    (p.0, p.1 - 1, p.2)
}
pub fn above(p: BlockPos) -> BlockPos {
    (p.0, p.1 + 1, p.2)
}
pub fn manhattan(a: BlockPos, b: BlockPos) -> i32 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Height {
    Surface,
    SurfaceBase,
    Floor,
    FloorBase,
    Motion,
    MotionNoLeaves,
}

impl Height {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "WORLD_SURFACE" => Self::Surface,
            "WORLD_SURFACE_WG" => Self::SurfaceBase,
            "OCEAN_FLOOR" => Self::Floor,
            "OCEAN_FLOOR_WG" => Self::FloorBase,
            "MOTION_BLOCKING" => Self::Motion,
            "MOTION_BLOCKING_NO_LEAVES" => Self::MotionNoLeaves,
            _ => return None,
        })
    }
}

/// Heights that follow every change: surface, floor, motion blocking, the same without leaves.
type Live = [[i16; 256]; 4];

pub fn counts(kind: usize, s: State) -> bool {
    match kind {
        0 => s != state::AIR && !info(s).is(flag::AIR),
        1 => blocks_motion(s),
        2 => motion_blocking(s),
        _ => motion_blocking(s) && !block_in_tag(s, "leaves"),
    }
}

/// What decorating one chunk did to a chunk: sorted `(section << 12 | index, new state)` and block entities.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Diff {
    pub blocks: Vec<(u32, State)>,
    pub entities: Vec<(BlockPos, BlockEntity)>,
    pub mobs: Vec<Nbt>,
    pub flows: Vec<BlockPos>,
}

pub struct Region<'a> {
    pub center: ChunkPos,
    /// Generated part of the dimension.
    pub heights: Heights,
    /// Lowest block and one above the highest block that can exist.
    pub min: i32,
    pub end: i32,
    bases: &'a [Arc<Base>; 9],
    cells: Vec<Arc<Cells>>,
    sections: usize,
    live: Box<[Live; 9]>,
    entities: HashMap<BlockPos, BlockEntity>,
    /// Entities to spawn in the middle chunk.
    pub mobs: Vec<Nbt>,
    /// Fluids that should start to flow.
    pub flows: Vec<BlockPos>,
    /// Remembers written places while it is there.
    pub record: Option<Vec<BlockPos>>,
    /// Randomness for blocks that decide on their own shape.
    pub random: Rng,
    /// Lakes and geodes are older than structures, although they are made later: they leave them alone.
    pub spare_structures: bool,
}

impl<'a> Region<'a> {
    pub fn new(center: ChunkPos, heights: Heights, min: i32, bases: &'a [Arc<Base>; 9], random: Rng) -> Self {
        let sections = bases[0].states.len();
        Self {
            center,
            heights,
            min,
            end: min + sections as i32 * 16,
            cells: bases.iter().flat_map(|b| b.states.iter().cloned()).collect(),
            sections,
            live: Box::new(std::array::from_fn(|i| {
                let b = &bases[i];
                b.extras.heights.as_ref().map_or([b.surface, b.floor, b.motion, b.motion], |h| **h)
            })),
            bases,
            entities: HashMap::default(),
            mobs: vec![],
            flows: vec![],
            record: None,
            random,
            spare_structures: false,
        }
    }
    fn spared(&self, cell: usize, i: usize) -> bool {
        let built = &self.bases[cell / self.sections].extras.built;
        self.spare_structures && !built.is_empty() && built[cell % self.sections * 64 + i / 64] >> (i % 64) & 1 == 1
    }
    #[inline]
    fn chunk(&self, x: i32, z: i32) -> Option<usize> {
        let (cx, cz) = ((x >> 4) - self.center.0 + 1, (z >> 4) - self.center.1 + 1);
        (cx as u32 <= 2 && cz as u32 <= 2).then_some((cz * 3 + cx) as usize)
    }
    #[inline]
    fn cell(&self, (x, y, z): BlockPos) -> Option<(usize, usize)> {
        if y < self.min || y >= self.end {
            return None;
        }
        let c = self.chunk(x, z)?;
        let i = ((y & 15) << 8 | (z & 15) << 4 | x & 15) as usize;
        Some((c * self.sections + ((y - self.min) >> 4) as usize, i))
    }
    /// Can this place be changed?
    pub fn inside(&self, p: BlockPos) -> bool {
        self.cell(p).is_some()
    }
    /// The middle chunk and a border around it.
    pub fn reach(&self, n: i32) -> Bounds {
        let (x, z) = (self.center.0 * 16, self.center.1 * 16);
        Bounds { min: [x - n, self.min, z - n], max: [x + 15 + n, self.end - 1, z + 15 + n] }
    }
    /// Air outside.
    #[inline]
    pub fn get(&self, p: BlockPos) -> State {
        self.cell(p).map_or(state::AIR, |(s, i)| self.cells[s].get(i))
    }
    pub fn is_air(&self, p: BlockPos) -> bool {
        info(self.get(p)).is(flag::AIR)
    }
    pub fn is(&self, p: BlockPos, block: u16) -> bool {
        info(self.get(p)).block == block
    }
    pub fn tag(&self, p: BlockPos, tag: &str) -> bool {
        block_in_tag(self.get(p), tag)
    }
    pub fn sturdy(&self, p: BlockPos, face: Dir) -> bool {
        info(self.get(p)).face_sturdy(face)
    }
    /// Can vines and the like cling to this side? Unlike for other blocks, leaves are good enough.
    pub fn clings(&self, p: BlockPos, face: Dir) -> bool {
        self.sturdy(p, face) || info(self.get(p)).is(flag::FULL_COLLISION)
    }
    /// Does it hide everything behind it?
    pub fn opaque(&self, p: BlockPos) -> bool {
        let i = info(self.get(p));
        i.is(flag::CAN_OCCLUDE) && i.occlusion == info(state::STONE).occlusion
    }
    pub fn water(&self, p: BlockPos) -> bool {
        info(self.get(p)).fluid_kind() == 1
    }
    pub fn water_source(&self, p: BlockPos) -> bool {
        let i = info(self.get(p));
        i.fluid_kind() == 1 && i.fluid_source()
    }
    /// Places without touching the height maps, for ores.
    pub fn swap(&mut self, p: BlockPos, s: State) {
        if let Some((c, i)) = self.cell(p)
            && self.cells[c].get(i) != s
            && !self.spared(c, i)
        {
            Arc::make_mut(&mut self.cells[c]).set(i, s);
        }
    }
    pub fn set(&mut self, p: BlockPos, s: State) -> bool {
        let Some((c, i)) = self.cell(p) else { return false };
        if let Some(v) = &mut self.record {
            v.push(p);
        }
        let old = self.cells[c].get(i);
        if old == s || self.spared(c, i) {
            return true;
        }
        Arc::make_mut(&mut self.cells[c]).set(i, s);
        if !self.entities.is_empty() {
            self.entities.remove(&p);
        }
        let (chunk, column) = (c / self.sections, i & 255);
        for kind in 0..4 {
            let top = self.live[chunk][kind][column] as i32;
            if p.1 + 1 < top {
                continue;
            }
            if counts(kind, s) {
                self.live[chunk][kind][column] = top.max(p.1 + 1) as i16;
            } else if p.1 + 1 == top {
                let mut y = p.1;
                while y > self.min && !counts(kind, self.get((p.0, y - 1, p.2))) {
                    y -= 1;
                }
                self.live[chunk][kind][column] = y as i16;
            }
        }
        true
    }
    pub fn set_entity(&mut self, p: BlockPos, be: BlockEntity) {
        if self.inside(p) {
            self.entities.insert(p, be);
        }
    }
    /// First free y of a column.
    pub fn height(&self, kind: Height, x: i32, z: i32) -> i32 {
        let Some(c) = self.chunk(x, z) else { return self.min };
        let i = ((z & 15) << 4 | x & 15) as usize;
        (match kind {
            Height::Surface => self.live[c][0][i],
            Height::SurfaceBase => self.bases[c].surface[i],
            Height::Floor => self.live[c][1][i],
            Height::FloorBase => self.bases[c].floor[i],
            Height::Motion => self.live[c][2][i],
            Height::MotionNoLeaves => self.live[c][3][i],
        }) as i32
    }
    pub fn biome(&self, (x, y, z): BlockPos) -> u16 {
        let c = self.chunk(x, z).unwrap_or(4);
        self.bases[c].biome(self.min, x, y, z)
    }
    pub fn cold(&self, p: BlockPos) -> bool {
        biome::cold(self.biome(p), p.0, p.1, p.2, self.heights.sea)
    }

    /// Everything that changed, for each of the nine chunks.
    pub fn finish(self) -> [Diff; 9] {
        let mut out: [Diff; 9] = Default::default();
        for (c, d) in out.iter_mut().enumerate() {
            for s in 0..self.sections {
                let (new, old) = (&self.cells[c * self.sections + s], &self.bases[c].states[s]);
                if Arc::ptr_eq(new, old) {
                    continue;
                }
                for i in 0..4096 {
                    if new.get(i) != old.get(i) {
                        d.blocks.push(((s << 12 | i) as u32, new.get(i)));
                    }
                }
            }
        }
        let chunk = |p: BlockPos| (((p.2 >> 4) - self.center.1 + 1) * 3 + (p.0 >> 4) - self.center.0 + 1) as usize;
        for (p, e) in self.entities {
            out[chunk(p)].entities.push((p, e));
        }
        for p in self.flows {
            out[chunk(p)].flows.push(p);
        }
        out[4].mobs = self.mobs;
        for d in &mut out {
            d.entities.sort_by_key(|e| e.0);
        }
        out
    }
}

/// Positions in the order Java's hash sets give them, which decides what random numbers they get.
#[derive(Default)]
pub struct PosSet(HashMap<BlockPos, usize>);

impl PosSet {
    pub fn insert(&mut self, p: BlockPos) {
        let n = self.0.len();
        self.0.entry(p).or_insert(n);
    }
    pub fn has(&self, p: BlockPos) -> bool {
        self.0.contains_key(&p)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn list(&self) -> Vec<BlockPos> {
        let mut size = 16usize;
        while self.0.len() > size / 4 * 3 {
            size *= 2;
        }
        let bucket = |(x, y, z): BlockPos| {
            let h = (z.wrapping_mul(31).wrapping_add(y)).wrapping_mul(31).wrapping_add(x) as u32;
            (h ^ h >> 16) as usize & (size - 1)
        };
        let mut v: Vec<_> = self.0.iter().map(|(p, n)| (bucket(*p), *n, *p)).collect();
        v.sort_unstable();
        v.into_iter().map(|e| e.2).collect()
    }
}
