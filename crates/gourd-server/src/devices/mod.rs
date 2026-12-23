//! Blocks that do something by themselves besides redstone and plain containers: beacons, jukeboxes, crafters, campfires,
//! conduits... Everything they remember lives in their block entity under vanilla's names, so saved worlds stay exchangeable.
pub mod beacon;
mod campfire;
mod conduit;
pub mod crafter;
pub mod jukebox;
mod storage;
pub mod tools;

pub use campfire::cook;
pub use storage::{bookshelf, copy_all, copy_to_item, crack, picked, placed, pot, shatter, shelf, sherds, with_item_state};

use crate::blocks::center;
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block_entity as be, block_of, flag, info};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::{BlockEntity, BlockPos, ChunkPos, Dim};
use std::collections::{HashMap, HashSet};

/// Part of a [`crate::world::World`].
#[derive(Default)]
pub struct Data {
    /// Block entities that want a turn every tick.
    ticking: HashMap<ChunkPos, Vec<BlockPos>>,
    /// Conduits that work.
    active: HashSet<BlockPos>,
    brushed: HashMap<BlockPos, tools::Brushed>,
}

fn ticks(kind: u16) -> bool {
    matches!(kind, be::BEACON | be::JUKEBOX | be::CRAFTER | be::CAMPFIRE | be::CONDUIT)
}

/// The block entity at a position.
pub fn entity(s: &Server, dim: Dim, p: BlockPos) -> Option<&BlockEntity> {
    s.world(dim).chunk_at(p)?.block_entities.get(&p)
}
/// The same for changing it; the chunk will be saved.
pub fn entity_mut(s: &mut Server, dim: Dim, p: BlockPos) -> Option<&mut BlockEntity> {
    s.world_mut(dim).chunk_at_mut(p)?.block_entities.get_mut(&p)
}
/// Sends a block and its block entity to clients again.
pub fn show(s: &mut Server, dim: Dim, p: BlockPos) {
    s.world_mut(dim).changed.insert(p);
}

/// Starts ticking a block entity, if its kind does.
pub fn watch(s: &mut Server, dim: Dim, p: BlockPos) {
    if entity(s, dim, p).is_some_and(|b| ticks(b.kind)) {
        let list = s.world_mut(dim).devices.ticking.entry((p.0 >> 4, p.2 >> 4)).or_default();
        if !list.contains(&p) {
            list.push(p);
        }
    }
}
pub fn chunk_loaded(s: &mut Server, dim: Dim, pos: ChunkPos) {
    let w = s.world_mut(dim);
    let Some(c) = w.chunks.get(&pos) else { return };
    let found: Vec<BlockPos> = c.block_entities.iter().filter(|(_, b)| ticks(b.kind)).map(|(p, _)| *p).collect();
    if !found.is_empty() {
        w.devices.ticking.insert(pos, found);
    }
}

pub fn tick(s: &mut Server) {
    if s.tick.is_multiple_of(20) {
        tools::check_compasses(s);
    }
    for dim in Dim::ALL {
        tools::settle_dust(s, dim);
        let w = s.world_mut(dim);
        let chunks = &w.chunks;
        w.devices.ticking.retain(|c, list| {
            let Some(c) = chunks.get(c) else { return false };
            list.retain(|p| c.block_entities.get(p).is_some_and(|b| ticks(b.kind)));
            !list.is_empty()
        });
        let all: Vec<BlockPos> = w.devices.ticking.values().flatten().copied().collect();
        for p in all {
            let Some(kind) = entity(s, dim, p).map(|b| b.kind) else { continue };
            let st = s.block(dim, p);
            match kind {
                be::BEACON => beacon::tick(s, dim, p),
                be::JUKEBOX => jukebox::tick(s, dim, p, st),
                be::CRAFTER => crafter::tick(s, dim, p, st),
                be::CAMPFIRE => campfire::tick(s, dim, p, st),
                be::CONDUIT => conduit::tick(s, dim, p),
                _ => {}
            }
        }
    }
}

// ---- what the rest of the server reports ----

/// A block of another kind is at `p`, with its block entity.
pub fn appeared(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if info(st).is(flag::BLOCK_ENTITY) {
        watch(s, dim, p);
        neighbour_changed(s, dim, p, st);
    }
}
pub fn neighbour_changed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if !info(st).is(flag::BLOCK_ENTITY) {
        return;
    }
    match block_of(st).class {
        "JukeboxBlock" => jukebox::look_above(s, dim, p, st),
        "ShelfBlock" => storage::shelf_power(s, dim, p, st),
        _ => {}
    }
}
/// A slot of a block was filled or emptied, by a player, hopper or anything else.
pub fn slot_changed(s: &mut Server, dim: Dim, p: BlockPos, slot: usize) {
    match entity(s, dim, p).map(|b| b.kind) {
        Some(be::JUKEBOX) => jukebox::disc_changed(s, dim, p),
        Some(be::CHISELED_BOOKSHELF) => storage::book_moved(s, dim, p, slot),
        Some(be::SHELF) => show(s, dim, p),
        _ => {}
    }
}
/// A block is being replaced; its items are already on the ground.
pub fn removed(s: &mut Server, dim: Dim, p: BlockPos, old: State, b: &BlockEntity) {
    match b.kind {
        be::JUKEBOX if jukebox::playing(b) => s.level_event(dim, p, 1011, 0, None),
        be::SHELF => storage::leave(s, dim, p, old),
        be::CONDUIT if s.world_mut(dim).devices.active.remove(&p) => {
            s.block_sound(dim, p, gourd_data::sound::BLOCK_CONDUIT_DEACTIVATE, 1.0, 1.0, None);
        }
        be::BEACON if b.nbt.i64("Levels").unwrap_or(0) > 0 => {
            s.block_sound(dim, p, gourd_data::sound::BLOCK_BEACON_DEACTIVATE, 1.0, 1.0, None);
        }
        _ => {}
    }
}
/// May a hopper or the like take this out? Asked with whether it has an empty slot.
pub fn may_take(kind: crate::containers::Kind, room: bool) -> bool {
    use crate::containers::Kind;
    !matches!(kind, Kind::Jukebox | Kind::Bookshelf) || room
}

// ---- helpers ----

pub(crate) fn particles(s: &Server, dim: Dim, kind: u16, at: Vec3, spread: Vec3, speed: f32, count: i32) {
    let k = Packet::new(s2c::LEVEL_PARTICLES).varint(kind as i32).bool(false).bool(false).f64(at[0]).f64(at[1]).f64(at[2]);
    let k = spread.into_iter().map(|c| c as f32).chain([speed; 3]).fold(k, |k, v| k.f32(v));
    s.broadcast_near(dim, at, 32.0, k.varint(count).varint(0), None);
}
fn block_event(s: &Server, dim: Dim, p: BlockPos, a: u8, b: u8) {
    let block = info(s.block(dim, p)).block;
    s.broadcast_near(dim, center(p), 64.0, Packet::new(s2c::BLOCK_EVENT).pos(p).u8(a).u8(b).varint(block as i32), None);
}
/// One item of what a player holds, taken unless they are creative.
fn take_one(s: &mut Server, id: EntityId, hand: i32) -> ItemStack {
    let mut held = crate::blocks::usage::held(s, id, hand);
    crate::blocks::usage::consume(s, id, hand);
    held.take(1)
}
