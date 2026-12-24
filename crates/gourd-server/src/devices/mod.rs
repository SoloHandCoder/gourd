//! Blocks that do something by themselves besides redstone and plain containers: beacons, jukeboxes, crafters, campfires,
//! conduits... Everything they remember lives in their block entity under vanilla's names, so saved worlds stay exchangeable.
pub mod beacon;
mod campfire;
mod conduit;
pub mod crafter;
pub mod golem;
pub mod hanging;
pub mod heart;
pub mod hive;
pub mod jukebox;
pub mod leash;
pub mod sculk;
pub mod stand;
mod storage;
pub mod tools;
pub mod trial;
pub mod vibration;

pub use campfire::cook;
pub use storage::{bookshelf, copy_all, copy_to_item, crack, picked, placed, pot, shatter, shelf, sherds, with_item_state};

use crate::blocks::center;
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::player::{GameMode, Player};
use crate::projectile::Projectile;
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::fast::{HashMap, HashSet};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block, block_entity as be, block_of, entity as e, flag, game_event as g, id_of, in_tag, info, prop_on, sound, with};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::{BlockEntity, BlockPos, ChunkPos, Dim};

/// Part of a [`crate::world::World`].
#[derive(Default)]
pub struct Data {
    /// Block entities that want a turn every tick.
    ticking: HashMap<ChunkPos, Vec<BlockPos>>,
    /// Conduits that work.
    active: HashSet<BlockPos>,
    brushed: HashMap<BlockPos, tools::Brushed>,
    /// Item frames, paintings and knots.
    hanging: hanging::Index,
    /// Entities on a lead.
    tied: HashSet<EntityId>,
    /// Armour stands and the tick they were hit.
    struck: HashMap<EntityId, u64>,
    ears: vibration::Ears,
    /// Wardens and whom they are angry at.
    wardens: HashMap<EntityId, HashMap<EntityId, i32>>,
    /// Sculk catalysts with the charges they spread.
    catalysts: HashMap<BlockPos, Vec<sculk::Cursor>>,
    /// What ominous trial spawners may drop, chosen once.
    ominous: HashMap<BlockPos, Vec<ItemStack>>,
    /// Items waiting in the air, with the ticks they did so.
    omens: HashMap<EntityId, u32>,
    bees: HashMap<EntityId, hive::Bee>,
    hearts: HashMap<BlockPos, heart::Heart>,
    /// Copper golems.
    golems: HashSet<EntityId>,
}

impl Data {
    /// What a comparator reads from a creaking heart.
    pub fn heart_output(&self, p: BlockPos) -> u8 {
        self.hearts.get(&p).map_or(0, |h| h.output)
    }
}

/// Tells the advancements of all players in a box that something happened.
fn trigger_near(s: &mut Server, dim: Dim, min: Vec3, max: Vec3, kind: &str, f: crate::progress::Facts) {
    let area = gourd_data::Aabb { min, max };
    let near = s.players.values().filter(|p| p.body.dim == dim && crate::physics::overlaps(&area, &crate::physics::body_box(&p.body)));
    let near: Vec<EntityId> = near.map(|p| p.body.id).collect();
    for id in near {
        crate::progress::trigger(s, id, kind, f.clone());
    }
}

fn ticks(kind: u16) -> bool {
    use be::*;
    matches!(kind, BEACON | JUKEBOX | CRAFTER | CAMPFIRE | CONDUIT | TRIAL_SPAWNER | VAULT | BEEHIVE | CREAKING_HEART)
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
    if entity(s, dim, p).is_some_and(|b| sculk::listens(b.kind)) {
        return sculk::wake(s, dim, p);
    }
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
    let of = |f: fn(u16) -> bool| c.block_entities.iter().filter(|(_, b)| f(b.kind)).map(|(p, _)| *p).collect::<Vec<_>>();
    let (found, sculk) = (of(ticks), of(sculk::listens));
    if !found.is_empty() {
        w.devices.ticking.insert(pos, found);
    }
    sculk.into_iter().for_each(|p| sculk::wake(s, dim, p));
}

pub fn tick(s: &mut Server) {
    if s.tick.is_multiple_of(20) {
        tools::check_compasses(s);
    }
    s.players.values_mut().for_each(|p| p.warnings.tick());
    let now = s.tick;
    for dim in Dim::ALL {
        tools::settle_dust(s, dim);
        hanging::tick(s, dim);
        leash::tick(s, dim);
        sculk::tick(s, dim);
        vibration::tick(s, dim);
        sculk::wardens(s, dim);
        trial::omens(s, dim);
        hive::work(s, dim);
        golem::tick(s, dim);
        s.world_mut(dim).devices.struck.retain(|_, t| now - *t <= 5);
        let w = s.world_mut(dim);
        let chunks = &w.chunks;
        w.devices.ticking.retain(|c, list| {
            let Some(c) = chunks.get(c) else { return false };
            list.retain(|p| c.block_entities.get(p).is_some_and(|b| ticks(b.kind)));
            !list.is_empty()
        });
        let all: Vec<BlockPos> = w.devices.ticking.values().flatten().copied().collect();
        for p in all {
            s.contained(crate::contain::Culprit::Block(dim, p), |s| {
                let Some(kind) = entity(s, dim, p).map(|b| b.kind) else { return };
                let st = s.block(dim, p);
                match kind {
                    be::BEACON => beacon::tick(s, dim, p),
                    be::JUKEBOX => jukebox::tick(s, dim, p, st),
                    be::CRAFTER => crafter::tick(s, dim, p, st),
                    be::CAMPFIRE => campfire::tick(s, dim, p, st),
                    be::CONDUIT => conduit::tick(s, dim, p),
                    be::TRIAL_SPAWNER => trial::tick(s, dim, p, st),
                    be::VAULT => trial::vault(s, dim, p, st),
                    be::BEEHIVE => hive::tick(s, dim, p, st),
                    be::CREAKING_HEART => heart::tick(s, dim, p, st),
                    _ => {}
                }
            });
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
        "BeehiveBlock" => hive::neighbour_changed(s, dim, p, st),
        "CreakingHeartBlock" => heart::neighbour_changed(s, dim, p, st),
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
        be::BEEHIVE if b.nbt.get("bees").is_some_and(|l| !l.as_list().is_empty()) => hive::broken(s, dim, p, old, b),
        be::CREAKING_HEART => heart::broken(s, dim, p, old, b.nbt.get("creaking")),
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

/// An entity is about to appear.
pub fn spawned(s: &mut Server, b: &Body) {
    if let Some((at, _)) = b.block {
        hanging::appeared(s, b.dim, at, b.id);
    }
    if b.kind == e::WARDEN {
        vibration::listen(s, b.dim, b.id, 16.0, "warden_can_listen");
        s.world_mut(b.dim).devices.wardens.insert(b.id, HashMap::default());
    }
    let d = &mut s.world_mut(b.dim).devices;
    match b.kind {
        e::BEE => _ = d.bees.insert(b.id, hive::Bee::read(&b.nbt)),
        e::OMINOUS_ITEM_SPAWNER => _ = d.omens.insert(b.id, 0),
        e::COPPER_GOLEM => _ = d.golems.insert(b.id),
        _ => {}
    }
}
/// Right click on a block with something that becomes an entity, or with a lead.
pub fn use_entity_item(s: &mut Server, id: EntityId, hand: i32, p: BlockPos, face: usize) -> bool {
    let Some(dim) = s.body(id).map(|b| b.dim) else { return false };
    let held = crate::blocks::usage::held(s, id, hand);
    if info(s.block(dim, p)).block == block::TRIAL_SPAWNER
        && let Some(kind) = held.name().strip_suffix("_spawn_egg").and_then(|n| id_of("entity_type", n))
    {
        trial::set_mob(s, dim, p, kind);
        crate::blocks::usage::consume(s, id, hand);
        return true;
    }
    hanging::place(s, id, hand, p, face) || stand::place(s, id, hand, p, face) || leash::use_on(s, id, hand, p) || golem::wake(s, id, hand, dim, p)
}
/// Right click on an entity, `height` above its feet. True if it was handled here.
pub fn interact(s: &mut Server, player: EntityId, target: EntityId, hand: i32, height: f64) -> bool {
    let able = |p: &Player| !p.dead && p.gamemode != GameMode::Spectator && (0..2).contains(&hand);
    let same = s.players.get(&player).is_some_and(|p| able(p) && s.entity(target).is_some_and(|t| t.body.dim == p.body.dim && !t.removed));
    same && (hanging::interact(s, player, target, hand)
        || stand::interact(s, player, target, hand, height)
        || leash::interact(s, player, target, hand)
        || golem::interact(s, player, target, hand))
}
/// Damage to things that break instead of dying. `None` for everything else.
pub fn hurt(s: &mut Server, id: EntityId, amount: f32, cause: Cause) -> Option<bool> {
    let b = &s.entity(id)?.body;
    let hangs = b.block.is_some();
    if !hangs && !matches!(b.kind, e::ARMOR_STAND | e::CREAKING) || b.kind == e::CREAKING && b.nbt.get("home_pos").is_none() {
        return None;
    }
    // they break from being hit, not from an amount, but no damage is no hit
    let none = crate::survival::ask_damage(s, id, amount, cause).is_none_or(|a| a <= 0.0 && amount > 0.0);
    // a plugin may also have removed it
    if none || s.entity(id).is_none_or(|e| e.removed) {
        return Some(false);
    }
    if s.body(id).is_some_and(|b| b.kind == e::CREAKING) {
        return heart::struck(s, id, cause);
    }
    Some(if hangs { hanging::hurt(s, id, cause) } else { stand::hurt(s, id, cause) })
}
/// The middle mouse button on an entity.
pub fn pick_entity(s: &mut Server, id: EntityId, target: EntityId) {
    let (Some(p), Some(t)) = (s.players.get(&id), s.entity(target)) else { return };
    if p.body.dim != t.body.dim || distance(p.body.eye(), t.body.pos) > 8.0 {
        return;
    }
    let name = t.body.ty().name;
    let i = match &t.kind {
        Kind::Hanging(h) => hanging::picked(t.body.kind, h),
        _ => id_of("item", &format!("{name}_spawn_egg")).or(id_of("item", name)).map_or(ItemStack::EMPTY, |i| ItemStack::new(i, 1)),
    };
    if !i.is_empty() {
        crate::blocks::usage::give_picked(s, id, i);
    }
}
/// The state of a block changed: doors, buttons and the like can be heard.
pub fn switched(s: &mut Server, dim: Dim, p: BlockPos, old: State, new: State) {
    if info(old).block != info(new).block || s.world(dim).devices.ears.is_empty() {
        return;
    }
    let (class, on) = (block_of(new).class, |k| (prop_on(old, k) != prop_on(new, k)).then(|| prop_on(new, k)));
    let clicks = ["Lever", "Button", "PressurePlate", "TripWireHook"].iter().any(|c| class.contains(c));
    let event = match (on("open").filter(|_| class != "BarrelBlock"), on("powered").filter(|_| clicks)) {
        (Some(true), _) => g::BLOCK_OPEN,
        (Some(false), _) => g::BLOCK_CLOSE,
        (_, Some(true)) => g::BLOCK_ACTIVATE,
        (_, Some(false)) => g::BLOCK_DEACTIVATE,
        _ => return,
    };
    vibration::emit(s, dim, event, center(p), None);
}
/// A projectile hit a block.
pub fn projectile_hit(s: &mut Server, dim: Dim, p: BlockPos, face: usize, id: EntityId, shot: &Projectile) {
    let Some(b) = s.body(id) else { return };
    let (kind, st, pos) = (b.kind, s.block(dim, p), b.pos);
    let fast = b.vel.iter().map(|v| v * v).sum::<f64>() > 0.36;
    vibration::emit_on(s, dim, g::PROJECTILE_LAND, pos, shot.owner, st);
    let breaks = in_tag("entity_type", "impact_projectiles", kind) && s.rules.projectiles_can_break_blocks;
    let flame = shot.flame || matches!(kind, e::SMALL_FIREBALL | e::FIREBALL);
    match block_of(st).class {
        "DecoratedPotBlock" if breaks => storage::shatter(s, dim, p),
        "ChorusFlowerBlock" if breaks => s.destroy_block(dim, p, true),
        "PointedDripstoneBlock" if breaks && kind == e::TRIDENT && fast => s.destroy_block(dim, p, true),
        "AmethystBlock" | "BuddingAmethystBlock" | "AmethystClusterBlock" => {
            s.block_sound(dim, p, sound::BLOCK_AMETHYST_BLOCK_HIT, 1.0, 0.5 + rand::random::<f32>() * 1.2, None);
            s.block_sound(dim, p, sound::BLOCK_AMETHYST_BLOCK_CHIME, 1.0, 0.5 + rand::random::<f32>() * 1.2, None);
        }
        "BellBlock" if face > 1 => {
            block_event(s, dim, p, 1, face as u8);
            s.block_sound(dim, p, sound::BLOCK_BELL_USE, 2.0, 1.0, None);
            vibration::emit(s, dim, g::BLOCK_CHANGE, center(p), shot.owner);
        }
        "CampfireBlock" | "CandleBlock" if flame && !prop_on(st, "lit") && !prop_on(st, "waterlogged") => {
            s.set_block(dim, p, with(st, "lit", "true"));
        }
        _ => {}
    }
}

// ---- helpers ----

fn block_particles(s: &Server, dim: Dim, st: State, at: Vec3, spread: Vec3, speed: f32, count: i32) {
    let what = Packet::raw().varint(gourd_data::particle::BLOCK as i32).varint(st as i32).buf;
    let k = Packet::new(s2c::LEVEL_PARTICLES).bytes(&what).bool(false).bool(false).f64(at[0]).f64(at[1]).f64(at[2]);
    let k = spread.into_iter().map(|c| c as f32).chain([speed; 3]).fold(k, |k, v| k.f32(v));
    s.broadcast_near(dim, at, 32.0, k.varint(count).varint(0), None);
}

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
