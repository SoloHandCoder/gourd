//! A loaded dimension.
use crate::entity::{Entity, EntityId};
use gourd_data::State;
use gourd_data::fast::{HashMap, HashSet};
use gourd_world::{BlockPos, Chunk, ChunkPos, Dim};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

/// A world that remembers the chunk it looked at last.
pub struct View<'a> {
    world: &'a World,
    last: Cell<Option<(ChunkPos, Option<&'a Chunk>)>>,
}
impl View<'_> {
    /// The same as [`World::get`].
    #[inline]
    pub fn get(&self, p: BlockPos) -> State {
        let at = (p.0 >> 4, p.2 >> 4);
        let chunk = match self.last.get() {
            Some((pos, chunk)) if pos == at => chunk,
            _ => {
                let chunk = self.world.chunks.get(&at);
                self.last.set(Some((at, chunk)));
                chunk
            }
        };
        chunk.map_or(0, |c| c.get(p.0, p.1, p.2))
    }
}

pub struct World {
    pub dim: Dim,
    pub chunks: HashMap<ChunkPos, Chunk>,
    pub entities: HashMap<EntityId, Entity>,
    /// Block changes to send at the end of the tick.
    pub changed: HashSet<BlockPos>,
    /// Chunks whose light changed and must be resent.
    pub relit: HashSet<ChunkPos>,
    /// Changed blocks whose light is not updated yet, see `light.rs`.
    pub unlit: HashMap<ChunkPos, Vec<gourd_world::light::Change>>,
    /// Scheduled block ticks: due game time -> (position, block id).
    pub ticks: BTreeMap<u64, Vec<(BlockPos, u16)>>,
    /// Furnaces, hoppers and brewing stands of loaded chunks, see `containers`.
    pub machines: HashMap<ChunkPos, Vec<BlockPos>>,
    /// What `ticks` holds, to find duplicates quickly.
    pub scheduled: HashSet<(BlockPos, u16)>,
    /// Scheduled fluid ticks.
    pub fluid_ticks: crate::fluids::Schedule,
    pub updates: crate::blocks::Updates,
    /// Chunks around players where mobs move.
    pub near: crate::near::Near,
    /// Where they appear.
    pub habitats: crate::near::Nearby<crate::mobs::Habitat>,
    pub altered: crate::near::Altered,
    /// Who is writing on which sign.
    pub sign_editors: HashMap<BlockPos, EntityId>,
    /// Chunks that stay loaded, see `/forceload`.
    pub forced: std::collections::BTreeSet<ChunkPos>,
    /// Chunks as they were sent a moment ago, for others who come near.
    pub(crate) encoded: HashMap<ChunkPos, (u64, crate::net::Later)>,
    /// Chunks being loaded or generated.
    pub pending: HashSet<ChunkPos>,
    pub redstone: crate::redstone::Data,
    pub border: crate::border::Border,
    pub devices: crate::devices::Data,
    /// Nether portal blocks by chunk, also of chunks that were unloaded since. Missing chunks were never looked at.
    pub portals: HashMap<ChunkPos, Vec<BlockPos>>,
    /// Chunks to keep loaded until a tick, see `Server::hold_chunks`.
    pub held: HashMap<ChunkPos, u64>,
    /// Saved entities of types that don't exist in this version, kept for the next save.
    pub unknown_entities: HashMap<ChunkPos, Vec<gourd_protocol::Nbt>>,
    /// Chunks whose last save contained entities.
    pub(crate) stored_entities: gourd_data::fast::HashSet<ChunkPos>,
    /// Entities whose handling failed on some thread, see `contain`.
    pub(crate) faulty: Vec<EntityId>,
}

impl World {
    pub fn new(dim: Dim) -> Self {
        Self {
            dim,
            chunks: HashMap::default(),
            entities: HashMap::default(),
            changed: HashSet::default(),
            relit: HashSet::default(),
            unlit: HashMap::default(),
            ticks: BTreeMap::new(),
            machines: HashMap::default(),
            scheduled: HashSet::default(),
            fluid_ticks: Default::default(),
            updates: Default::default(),
            near: Default::default(),
            habitats: Default::default(),
            altered: Default::default(),
            sign_editors: HashMap::default(),
            forced: Default::default(),
            encoded: HashMap::default(),
            pending: HashSet::default(),
            redstone: Default::default(),
            border: Default::default(),
            devices: Default::default(),
            portals: HashMap::default(),
            held: HashMap::default(),
            unknown_entities: HashMap::default(),
            stored_entities: Default::default(),
            faulty: vec![],
        }
    }
    pub fn chunk_at(&self, (x, _, z): BlockPos) -> Option<&Chunk> {
        self.chunks.get(&(x >> 4, z >> 4))
    }
    /// For changing blocks or block entities: the chunk will be saved.
    pub fn chunk_at_mut(&mut self, (x, _, z): BlockPos) -> Option<&mut Chunk> {
        self.encoded.remove(&(x >> 4, z >> 4));
        let c = self.chunks.get_mut(&(x >> 4, z >> 4))?;
        c.dirty = true;
        Some(c)
    }
    /// Scheduled ticks in the given chunks as they are saved: position, block and delay.
    pub fn ticks_in(&self, chunks: &HashSet<ChunkPos>, now: u64) -> HashMap<ChunkPos, Vec<(BlockPos, u16, i32)>> {
        let mut out: HashMap<ChunkPos, Vec<_>> = HashMap::default();
        for (due, list) in &self.ticks {
            for &(p, block) in list.iter().filter(|(p, _)| chunks.contains(&(p.0 >> 4, p.2 >> 4))) {
                out.entry((p.0 >> 4, p.2 >> 4)).or_default().push((p, block, due.saturating_sub(now) as i32));
            }
        }
        for (due, p) in self.fluid_ticks.iter().filter(|(_, p)| chunks.contains(&(p.0 >> 4, p.2 >> 4))) {
            let block = match gourd_data::info(self.get(p)).fluid_kind() {
                1 => gourd_data::block::WATER,
                2 => gourd_data::block::LAVA,
                _ => continue,
            };
            out.entry((p.0 >> 4, p.2 >> 4)).or_default().push((p, block, due.saturating_sub(now) as i32));
        }
        out
    }
    /// Asks all entities something. They can change, but see only the blocks around them and not each other.
    pub fn ask<T: Send>(&mut self, f: impl Fn(&World, EntityId, &mut Entity) -> Option<T> + Sync) -> Vec<T> {
        let mut entities = std::mem::take(&mut self.entities);
        let mut all: Vec<_> = entities.iter_mut().filter(|(_, e)| !e.removed).collect();
        let failed = Mutex::new(vec![]);
        let one = |id: EntityId, e: &mut Entity| {
            // a panic must not take all the others along
            catch_unwind(AssertUnwindSafe(|| f(self, id, e))).unwrap_or_else(|_| {
                failed.lock().unwrap().push(id);
                None
            })
        };
        let out = crate::near::pieces(&mut all, 256, |all| all.iter_mut().filter_map(|(id, e)| one(**id, e)).collect());
        self.entities = entities;
        self.faulty.extend(failed.into_inner().unwrap());
        out
    }
    /// Block state, air where nothing is loaded.
    pub fn get(&self, p: BlockPos) -> State {
        self.chunk_at(p).map_or(0, |c| c.get(p.0, p.1, p.2))
    }
    /// For looking at many blocks near each other.
    pub fn view(&self) -> View<'_> {
        View { world: self, last: Cell::new(None) }
    }
    pub fn loaded(&self, p: BlockPos) -> bool {
        self.chunk_at(p).is_some()
    }
    pub fn in_height(&self, y: i32) -> bool {
        (self.dim.min_y()..self.dim.min_y() + self.dim.height()).contains(&y)
    }
    /// Changes a block and tells clients, without neighbour updates. Prefer `Server::set_block`.
    pub fn set_raw(&mut self, p: BlockPos, state: State) -> State {
        let Some(c) = self.chunks.get_mut(&(p.0 >> 4, p.2 >> 4)) else { return 0 };
        let old = c.set(p.0, p.1, p.2, state);
        if old != state {
            self.encoded.remove(&(p.0 >> 4, p.2 >> 4));
            self.changed.insert(p);
            self.altered.note((p.0 >> 4, p.2 >> 4));
            self.updates.count_random(p, self.dim, old, state);
            if let Some(h) = self.habitats.known.get_mut(&(p.0 >> 4, p.2 >> 4)) {
                h.changed(old, state);
            }
            let (was, is) = (crate::portals::is_nether_portal(old), crate::portals::is_nether_portal(state));
            if was != is {
                let list = self.portals.entry((p.0 >> 4, p.2 >> 4)).or_default();
                if is { list.push(p) } else { list.retain(|q| *q != p) }
            }
        }
        old
    }
}
