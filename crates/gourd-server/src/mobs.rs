//! Mobs: spawning, AI, movement, saving. TODO(mobs)
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_protocol::Nbt;
use gourd_world::{ChunkPos, Dim};

#[derive(Clone, Debug)]
pub struct Mob {
    pub health: f32,
}

/// Spawns a mob of a `gourd_data::entity` type with its default health, equipment and variant.
pub fn spawn_mob(_s: &mut Server, _dim: Dim, _pos: Vec3, _kind: u16) -> Option<EntityId> {
    None
}
/// A mob reached 0 health: death animation, loot, experience, removal. Called by `survival::hurt`.
pub fn died(_s: &mut Server, _id: EntityId, _cause: crate::survival::Cause) {}

/// A mob was hurt and survived: anger, fleeing... Called by `survival::hurt`.
pub fn on_hurt(_s: &mut Server, _id: EntityId, _cause: crate::survival::Cause) {}

pub fn tick(_s: &mut Server) {}
/// Right click on an entity.
pub fn interact(_s: &mut Server, _player: EntityId, _target: EntityId, _hand: i32) {}

impl Server {
    /// Spawns entities stored with a chunk.
    pub fn load_entities(&mut self, _dim: Dim, _pos: ChunkPos, _entities: Vec<Nbt>) {}
    /// Takes the entities of a chunk that is about to be unloaded.
    pub fn unload_entities(&mut self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        self.world_mut(dim).entities.values_mut().filter(|e| e.body.chunk() == pos).for_each(|e| e.removed = true);
        vec![]
    }
}
