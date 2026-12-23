//! Damage between entities, projectiles, explosions. TODO(combat)
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_protocol::ItemStack;
use gourd_world::Dim;

pub fn player_attack(_s: &mut Server, _attacker: EntityId, _target: EntityId) {}
pub fn tick(_s: &mut Server) {}
/// Launches a projectile (`gourd_data::entity` id: arrow, snowball, egg, ender_pearl, small_fireball...).
pub fn shoot(_s: &mut Server, _owner: Option<EntityId>, _kind: u16, _dim: Dim, _pos: Vec3, _vel: Vec3, _damage: f32) -> Option<EntityId> {
    None
}
/// [`shoot`] with the item it is made of, which matters for potions, tipped arrows and fireworks.
#[allow(clippy::too_many_arguments)]
pub fn shoot_item(
    _s: &mut Server,
    _owner: Option<EntityId>,
    _kind: u16,
    _dim: Dim,
    _pos: Vec3,
    _vel: Vec3,
    _damage: f32,
    _item: ItemStack,
) -> Option<EntityId> {
    None
}
/// Explosion with vanilla `power` (creeper 3, TNT 4).
pub fn explode(_s: &mut Server, _dim: Dim, _pos: Vec3, _power: f32, _fire: bool, _source: Option<EntityId>) {}
