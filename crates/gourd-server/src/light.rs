//! Keeps light levels up to date when blocks change. TODO(storage-light)
use crate::server::Server;
use gourd_data::State;
use gourd_world::{BlockPos, Dim};

/// Updates sky and block light around a changed block and marks chunks in `World::relit`.
pub fn block_changed(_s: &mut Server, _dim: Dim, _p: BlockPos, _old: State, _new: State) {}
