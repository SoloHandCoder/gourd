//! Health, hunger, experience, status effects, digging speed, food, death. TODO(survival)
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::Packet;
use gourd_world::BlockPos;

#[derive(Clone, Debug)]
pub struct Vitals {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub exhaustion: f32,
    pub xp_level: i32,
    /// Progress to the next level, 0-1.
    pub xp_progress: f32,
    pub xp_total: i32,
}
impl Default for Vitals {
    fn default() -> Self {
        Self { health: 20.0, food: 20, saturation: 5.0, exhaustion: 0.0, xp_level: 0, xp_progress: 0.0, xp_total: 0 }
    }
}

/// Sends health, food and experience.
pub fn send_all(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let v = &p.vitals;
    p.send(Packet::new(s2c::SET_HEALTH).f32(v.health).varint(v.food).f32(v.saturation));
    p.send(Packet::new(s2c::SET_EXPERIENCE).f32(v.xp_progress).varint(v.xp_level).varint(v.xp_total));
}
/// Why something got hurt.
#[derive(Clone, Copy, Debug)]
pub struct Cause {
    /// `gourd_data::damage_type` id.
    pub kind: u16,
    /// Who is to blame (the shooter for projectiles).
    pub attacker: Option<EntityId>,
    /// What touched the target (the arrow itself).
    pub direct: Option<EntityId>,
}
impl Cause {
    pub fn new(kind: u16) -> Self {
        Self { kind, attacker: None, direct: None }
    }
    pub fn by(kind: u16, attacker: EntityId) -> Self {
        Self { kind, attacker: Some(attacker), direct: Some(attacker) }
    }
}
/// The one way to hurt any living entity, player or mob: fires `Event::Damage`, applies armour, invulnerability time,
/// effects, sounds and death. Returns whether damage was dealt.
pub fn hurt(_s: &mut Server, _target: EntityId, _amount: f32, _cause: Cause) -> bool {
    false
}
/// Sets an entity on fire for at least this many ticks.
pub fn ignite(_s: &mut Server, _id: EntityId, _ticks: i32) {}
pub fn heal(_s: &mut Server, _target: EntityId, _amount: f32) {}
/// Status effect (`gourd_data::effect` id); level 0 is the first level.
pub fn add_effect(_s: &mut Server, _target: EntityId, _effect: u16, _level: i32, _ticks: i32) {}
pub fn clear_effect(_s: &mut Server, _target: EntityId, _effect: Option<u16>) {}
pub fn add_xp(_s: &mut Server, _player: EntityId, _points: i32) {}

pub fn tick(_s: &mut Server) {}
/// After an accepted movement: fall damage, exhaustion.
pub fn moved(_s: &mut Server, _id: EntityId, _from: Vec3, _to: Vec3, _on_ground: bool) {}
/// Survival digging; `finish` is false when it starts.
pub fn dig(s: &mut Server, id: EntityId, pos: BlockPos, finish: bool) {
    if finish {
        s.break_block(id, pos);
    }
}
/// Right click with an item in the air: food, buckets, bows...
pub fn use_item(_s: &mut Server, _id: EntityId, _hand: i32) {}
/// The client let go of the use button.
pub fn release_item(_s: &mut Server, _id: EntityId) {}
/// Bed, elytra and riding actions, see `play.rs`.
pub fn player_command(_s: &mut Server, _id: EntityId, _action: i32) {}
/// The respawn button.
pub fn respawn(_s: &mut Server, _id: EntityId) {}
