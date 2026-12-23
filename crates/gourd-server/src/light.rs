//! Keeps light levels up to date when blocks change. The rules are in `gourd_world::light`; here changes are collected
//! and applied together once per tick.
use crate::server::Server;
use gourd_data::State;
use gourd_world::light::Change;
use gourd_world::{BlockPos, Dim};
use std::time::{Duration, Instant};

/// Notes that light around a changed block must be updated; [`tick`] marks the affected chunks in `World::relit`.
pub fn block_changed(s: &mut Server, dim: Dim, p: BlockPos, old: State, new: State) {
    if let Some(c) = Change::new(p, old, new) {
        s.world_mut(dim).unlit.entry((p.0 >> 4, p.2 >> 4)).or_default().push(c);
    }
}

/// Applies changes for about `budget`; after huge edits the rest follows in the next ticks.
pub fn tick(s: &mut Server, budget: Duration) {
    let start = Instant::now();
    for w in &mut s.worlds {
        while start.elapsed() < budget
            && let Some(pos) = w.unlit.keys().next().copied()
            && let Some(blocks) = w.unlit.remove(&pos)
        {
            w.relit.extend(gourd_world::light::blocks_changed(&mut w.chunks, pos, &blocks));
        }
    }
}
