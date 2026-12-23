//! Redstone: wire, torches, repeaters, comparators, levers, buttons, plates, pistons, doors and lamps reacting. TODO(redstone)
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::State;
use gourd_world::{BlockPos, Dim};

pub fn tick(_s: &mut Server) {}
/// A block changed: update power around it. Called by `Server::set_block`.
pub fn block_changed(_s: &mut Server, _dim: Dim, _p: BlockPos, _old: State, _new: State) {}
/// A scheduled tick is due. True if this was a redstone component.
pub fn scheduled_tick(_s: &mut Server, _dim: Dim, _p: BlockPos, _state: State) -> bool {
    false
}
/// Right click on levers, buttons, repeaters, comparators, note blocks... True if handled.
pub fn use_block(_s: &mut Server, _player: EntityId, _dim: Dim, _p: BlockPos, _state: State) -> bool {
    false
}
/// The contents of a container changed, for comparators.
pub fn container_changed(_s: &mut Server, _dim: Dim, _p: BlockPos) {}
/// How many players have a trapped chest open.
pub fn chest_viewers(_s: &mut Server, _dim: Dim, _p: BlockPos, _viewers: usize) {}
/// Redstone signal (0-15) arriving at a position.
pub fn power_at(_s: &Server, _dim: Dim, _p: BlockPos) -> u8 {
    0
}
