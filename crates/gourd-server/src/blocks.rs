//! Changing blocks, neighbour updates, scheduled and random ticks.
use crate::server::Server;
use gourd_data::State;
use gourd_world::{BlockPos, Dim};

/// Offsets of the six faces: down up north south west east.
pub const FACES: [BlockPos; 6] = [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
pub const FACE_NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

pub fn offset(p: BlockPos, face: usize) -> BlockPos {
    let f = FACES[face];
    (p.0 + f.0, p.1 + f.1, p.2 + f.2)
}
pub fn center(p: BlockPos) -> crate::entity::Vec3 {
    [p.0 as f64 + 0.5, p.1 as f64 + 0.5, p.2 as f64 + 0.5]
}

impl Server {
    pub fn block(&self, dim: Dim, p: BlockPos) -> State {
        self.world(dim).get(p)
    }
    /// The way to change a block: updates clients, light, block entities and neighbours. Returns the old state.
    pub fn set_block(&mut self, dim: Dim, p: BlockPos, state: State) -> State {
        let old = self.world_mut(dim).set_raw(p, state);
        if old != state {
            if gourd_data::info(old).block != gourd_data::info(state).block && !crate::containers::same_container(old, state) {
                if let Some(be) = self.world_mut(dim).chunk_at_mut(p).and_then(|c| c.block_entities.remove(&p)) {
                    crate::containers::block_removed(self, dim, p, &be);
                }
                // redstone and hoppers expect containers to have their block entity from the start
                crate::containers::block_entity(self, dim, p);
            }
            block_changed(self, dim, p, old, state);
        }
        old
    }
    /// Asks for `scheduled_tick` in `delay` ticks, unless one is already waiting for this block.
    pub fn schedule_tick(&mut self, dim: Dim, p: BlockPos, delay: u64) {
        let due = self.game_time + delay.max(1);
        let w = self.world_mut(dim);
        let block = gourd_data::info(w.get(p)).block;
        if !w.ticks.values().flatten().any(|t| *t == (p, block)) {
            w.ticks.entry(due).or_default().push((p, block));
        }
    }
}

/// Called after every change. TODO(blocks): shape updates, support checks
fn block_changed(s: &mut Server, dim: Dim, p: BlockPos, old: State, new: State) {
    crate::light::block_changed(s, dim, p, old, new);
    crate::redstone::block_changed(s, dim, p, old, new);
}

/// Runs due scheduled ticks and random ticks. TODO(blocks)
pub fn tick(s: &mut Server) {
    let now = s.game_time;
    for dim in Dim::ALL {
        while let Some(due) = s.world_mut(dim).ticks.first_entry().filter(|e| *e.key() <= now) {
            for (p, block) in due.remove() {
                let state = s.block(dim, p);
                if gourd_data::info(state).block == block {
                    crate::redstone::scheduled_tick(s, dim, p, state);
                }
            }
        }
    }
}
