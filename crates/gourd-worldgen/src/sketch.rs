//! A copy of the bare terrain where something can be built that needs to see more than one chunk.
use crate::region::Height;
use crate::structure::Site;
use crate::template::{Bounds, Place};
use crate::terrain::{Base, Terrain};
use gourd_data::fast::HashMap;
use gourd_data::{State, state};
use gourd_protocol::Nbt;
use gourd_world::chunk::BlockEntity;
use gourd_world::{BlockPos, ChunkPos};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub struct Sketch<'a> {
    pub t: &'a Terrain,
    /// Nothing is built outside, that is above or below the world.
    pub clip: Bounds,
    chunks: RefCell<HashMap<ChunkPos, Rc<Base>>>,
    drawn: Drawing,
}

/// What was built.
#[derive(Default)]
pub struct Drawing {
    blocks: BTreeMap<BlockPos, State>,
    entities: Vec<(BlockPos, BlockEntity)>,
    mobs: Vec<(BlockPos, Nbt)>,
    joints: Vec<BlockPos>,
}

impl<'a> Sketch<'a> {
    pub fn new(t: &'a Terrain) -> Self {
        let far = 1 << 29;
        let clip = Bounds { min: [-far, t.dim.min_y(), -far], max: [far, t.dim.min_y() + t.dim.height() - 1, far] };
        Self { t, clip, chunks: RefCell::default(), drawn: Drawing::default() }
    }
    fn chunk(&self, x: i32, z: i32) -> Rc<Base> {
        let pos = (x >> 4, z >> 4);
        self.chunks.borrow_mut().entry(pos).or_insert_with(|| Rc::new(self.t.base(pos, None))).clone()
    }
    /// First free block above the ground as it was in the beginning.
    pub fn height(&self, kind: Height, x: i32, z: i32) -> i32 {
        let (c, i) = (self.chunk(x, z), ((z & 15) << 4 | x & 15) as usize);
        (match kind {
            Height::Surface | Height::SurfaceBase => c.surface[i],
            Height::Floor | Height::FloorBase => c.floor[i],
            Height::Motion | Height::MotionNoLeaves => c.motion[i],
        }) as i32
    }
    pub fn finish(self) -> Drawing {
        self.drawn
    }
}

impl Place for Sketch<'_> {
    fn get(&self, p: BlockPos) -> State {
        if !self.clip.has(p) {
            return state::AIR;
        }
        self.drawn.blocks.get(&p).copied().unwrap_or_else(|| {
            let i = (p.1 & 15) << 8 | (p.2 & 15) << 4 | p.0 & 15;
            self.chunk(p.0, p.2).states[((p.1 - self.clip.min[1]) >> 4) as usize].get(i as usize)
        })
    }
    fn set(&mut self, p: BlockPos, s: State) -> bool {
        let inside = self.clip.has(p);
        if inside {
            self.drawn.blocks.insert(p, s);
            self.drawn.entities.retain(|e| e.0 != p);
        }
        inside
    }
    fn ground(&self, x: i32, z: i32) -> i32 {
        self.height(Height::SurfaceBase, x, z)
    }
    fn set_entity(&mut self, p: BlockPos, be: BlockEntity) {
        self.drawn.entities.push((p, be));
    }
    fn add_mob(&mut self, p: BlockPos, mob: Nbt) {
        self.drawn.mobs.push((p, mob));
    }
    fn join(&mut self, p: BlockPos) {
        self.drawn.joints.push(p);
    }
}

impl Drawing {
    /// Builds the part that lies in a chunk.
    pub fn copy(&self, w: &mut Site) {
        let clip = w.clip;
        for (p, s) in self.blocks.iter().filter(|b| clip.has(*b.0)) {
            w.set(*p, *s);
        }
        for (p, be) in self.entities.iter().filter(|e| clip.has(e.0)) {
            w.set_entity(*p, be.clone());
        }
        for (p, mob) in self.mobs.iter().filter(|m| clip.has(m.0)) {
            w.add_mob(*p, mob.clone());
        }
        w.joints.extend(self.joints.iter().filter(|p| clip.has(**p)));
    }
}
