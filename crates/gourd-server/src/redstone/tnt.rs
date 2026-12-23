//! Lighting TNT; what happens then is in `combat.rs`.
use crate::combat::prime_tnt;
use crate::entity::EntityId;
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::item;
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};

pub const FUSE: i32 = 80;

/// Right click with flint and steel or a fire charge.
pub fn light(s: &mut Server, player: EntityId, dim: Dim, p: BlockPos, held: &ItemStack) -> bool {
    let Some(pl) = s.players.get(&player) else { return false };
    if !matches!(held.id, item::FLINT_AND_STEEL | item::FIRE_CHARGE) || pl.gamemode == GameMode::Adventure {
        return false;
    }
    if !pl.creative() {
        let slot = pl.inventory.hand_slot(0);
        let mut left = held.clone();
        if held.id == item::FIRE_CHARGE {
            _ = left.take(1)
        } else {
            _ = crate::stats::wear(&mut left, 1)
        }
        s.set_slot(player, slot, left);
    }
    prime_tnt(s, dim, p, FUSE, Some(player));
    s.set_block(dim, p, 0);
    true
}
