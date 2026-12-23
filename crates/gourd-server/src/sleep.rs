//! Beds. TODO(survival)
use crate::entity::EntityId;
use crate::server::Server;
use gourd_world::{BlockPos, Dim};

/// Right click on a bed: sleep, set the respawn point, or blow up. False if this is no bed.
pub fn use_bed(_s: &mut Server, _id: EntityId, _dim: Dim, _pos: BlockPos) -> bool {
    false
}
