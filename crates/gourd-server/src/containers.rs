//! Open windows: chests, furnaces, crafting tables, and clicks in them. TODO(containers)
use crate::entity::EntityId;
use crate::server::Server;
use anyhow::Result;
use gourd_protocol::{ItemStack, Reader, Text};
use gourd_world::{BlockPos, Dim};

#[derive(Clone, Debug)]
pub struct Menu {}

/// Opens the window of a block, if it has one.
pub fn open_block(_s: &mut Server, _id: EntityId, _dim: Dim, _pos: BlockPos) -> bool {
    false
}
/// Closes whatever window the player has open and returns loose items.
pub fn close(_s: &mut Server, _id: EntityId) {}
/// Opens a chest-like window of a plugin. Clicks fire `Event::MenuClick` and move nothing. TODO(containers)
pub fn open_custom(_s: &mut Server, _player: EntityId, _title: Text, _rows: u8, _items: Vec<ItemStack>, _menu_id: u64) {}
pub fn set_custom_slot(_s: &mut Server, _player: EntityId, _slot: usize, _item: ItemStack) {}
/// Container packets from the client; `packet` is a `play_c2s` id.
pub fn packet(s: &mut Server, id: EntityId, _packet: i32, _r: &mut Reader) -> Result<()> {
    s.send_inventory(id);
    Ok(())
}
/// Furnaces, hoppers, brewing stands.
pub fn tick(_s: &mut Server) {}
