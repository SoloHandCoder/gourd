//! Loot tables. TODO(survival)
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::State;
use gourd_world::{BlockPos, Dim};

/// Drops for a block a player broke; called while the block is still there.
pub fn block_broken(_s: &mut Server, _player: EntityId, _dim: Dim, _pos: BlockPos, _state: State) {}

/// What a loot table is rolled with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    pub tool: Option<&'a gourd_protocol::ItemStack>,
    pub block: State,
    pub killed_by_player: bool,
    pub on_fire: bool,
    pub luck: f32,
    /// `gourd_data::entity` types of the victim and its killer, and the victim's size (slimes) or age (babies).
    pub entity: Option<u16>,
    pub killer: Option<u16>,
    pub size: i32,
    pub baby: bool,
}
/// Rolls a loot table (`blocks/stone`, `entities/zombie`, `chests/simple_dungeon`).
pub fn roll(_table: &str, _ctx: Context) -> Vec<gourd_protocol::ItemStack> {
    vec![]
}
/// Drops a block's loot without a player (explosions, water, lost support).
pub fn drop_block(_s: &mut Server, _dim: Dim, _pos: BlockPos, _state: State) {}
