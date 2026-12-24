//! What entities carry around: chests in minecarts and boats, hopper minecarts, and donkeys, mules and llamas with a chest.
//!
//! The items are in `Body::cargo`, which has as many slots as the entity can use, and in `Items` once saved. Windows find
//! them through `containers`.
use crate::containers;
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos};
use crate::player::GameMode;
use crate::progress::Facts;
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::HashMap;
use gourd_data::{Aabb, block, entity as e, game_event, info, item, metadata as md, prop_on, sound};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::{BlockPos, Dim};
use rand::random_range;

/// Horses and their like.
pub fn is_horse(b: &Body) -> bool {
    b.ty().supers.contains(&"AbstractHorse")
}
/// Can it be given a chest?
fn takes_chest(kind: u16) -> bool {
    matches!(kind, e::DONKEY | e::MULE) || is_llama(kind)
}
fn is_llama(kind: u16) -> bool {
    matches!(kind, e::LLAMA | e::TRADER_LLAMA)
}
pub fn has_chest(b: &Body) -> bool {
    takes_chest(b.kind) && b.nbt.i64("ChestedHorse").unwrap_or(0) != 0
}
/// How much a llama carries, 1 to 5.
fn strength(b: &Body) -> i32 {
    b.nbt.i64("Strength").unwrap_or(1).clamp(1, 5) as i32
}
pub fn random_strength() -> i32 {
    random_range(1..=if random_range(0..25) == 0 { 5 } else { 3 })
}
/// Columns of three slots each in the window of an animal.
pub fn columns(b: &Body) -> usize {
    match has_chest(b) {
        false => 0,
        true if is_llama(b.kind) => strength(b) as usize,
        true => 5,
    }
}
/// A cart or boat that holds items.
pub fn is_container(b: &Body) -> bool {
    matches!(b.kind, e::CHEST_MINECART | e::HOPPER_MINECART) || b.ty().supers.contains(&"AbstractChestBoat")
}
fn size(b: &Body) -> usize {
    match b.kind {
        e::HOPPER_MINECART => 5,
        _ if is_container(b) => 27,
        _ => columns(b) * 3,
    }
}

/// Unpacks what the data of a new or changed entity says that it carries.
pub fn load(b: &mut Body) {
    if is_llama(b.kind) {
        let n = strength(b);
        b.nbt.set("Strength", n);
        b.meta.set(md::LLAMA_DATA_STRENGTH_ID, |p| p.varint(n));
    }
    if takes_chest(b.kind) {
        let chest = has_chest(b);
        b.meta.set(md::ABSTRACT_CHESTED_HORSE_DATA_ID_CHEST, |p| p.bool(chest));
    }
    let n = size(b);
    b.cargo = vec![ItemStack::EMPTY; n];
    if n == 0 {
        return;
    }
    for i in b.nbt.get("Items").map_or(&[][..], Nbt::as_list) {
        let slot = i.i64("Slot").and_then(|s| usize::try_from(s).ok());
        if let Some(to) = slot.and_then(|s| b.cargo.get_mut(s)) {
            *to = ItemStack::from_nbt(i);
        }
    }
    b.nbt.remove("Items");
}
pub fn save(b: &Body, n: &mut Nbt) {
    // before the first look into it there is only the name of a loot table
    if !b.cargo.is_empty() && n.get("LootTable").is_none() {
        n.set("Items", crate::playerdata::write_slots(&b.cargo));
    }
}

/// Rolls the loot nobody has seen yet, for `player` if one opens it.
pub fn fill(s: &mut Server, id: EntityId, player: Option<EntityId>) {
    let Some(b) = s.body_mut(id).filter(|b| !b.cargo.is_empty()) else { return };
    let Some(table) = b.nbt.str("LootTable").map(|t| gourd_data::strip_ns(t).to_owned()) else { return };
    let seed = b.nbt.i64("LootTableSeed").unwrap_or(0);
    b.nbt.remove("LootTable");
    b.nbt.remove("LootTableSeed");
    let (dim, pos) = (b.dim, b.block_pos());
    if let Some(p) = player {
        crate::progress::trigger(s, p, "player_generates_container_loot", Facts { name: &table, ..Default::default() });
    }
    let mut loot = crate::loot::with_seed(seed, || crate::loot::roll(&table, Default::default()));
    crate::maps::explore(s, dim, pos, &mut loot);
    if let Some(b) = s.body_mut(id) {
        crate::loot::with_seed(seed, || containers::scatter(&mut b.cargo, loot));
    }
}
/// Everything it carries, and the chest itself of an animal.
pub fn carried(b: &Body) -> Vec<ItemStack> {
    let chest = has_chest(b).then(|| ItemStack::new(item::CHEST, 1));
    b.cargo.iter().filter(|i| !i.is_empty()).cloned().chain(chest).collect()
}
/// Takes all of that away.
pub fn unload(b: &mut Body) -> Vec<ItemStack> {
    let all = carried(b);
    b.cargo.clear();
    if has_chest(b) {
        b.nbt.set("ChestedHorse", false);
    }
    all
}
/// Everything it carries falls to the ground.
pub fn spill(s: &mut Server, id: EntityId) {
    fill(s, id, None);
    let Some(b) = s.body_mut(id) else { return };
    let (dim, pos, cargo) = (b.dim, b.pos, unload(b));
    for i in cargo {
        let r = || random_range(-0.05..0.05);
        s.drop_item(dim, pos, [r(), 0.2, r()], i, 10);
    }
}

/// Puts a chest on a tamed animal. False if it can't have one.
fn equip(s: &mut Server, id: EntityId) -> bool {
    let Some(entity) = s.entity_mut(id).filter(|e| takes_chest(e.body.kind) && !has_chest(&e.body)) else { return false };
    if !entity.mob().is_some_and(|m| m.tame && m.alive() && !m.baby()) {
        return false;
    }
    let b = &mut entity.body;
    b.nbt.set("ChestedHorse", true);
    load(b);
    let (dim, pos) = (b.dim, b.pos);
    let sound = if is_llama(b.kind) { sound::ENTITY_LLAMA_CHEST } else { sound::ENTITY_DONKEY_CHEST };
    s.sound(dim, pos, sound, 6, 1.0, 1.0 + random_range(-0.2..0.2), None);
    true
}

/// Right click on something that carries items: `None` if it means something else.
pub fn interact(s: &mut Server, player: EntityId, id: EntityId, hand: i32) -> Option<bool> {
    let p = s.players.get(&player).filter(|p| !p.dead)?;
    let (sneaking, watching) = (p.sneaking, p.gamemode == GameMode::Spectator);
    let held = p.inventory.slots.get(p.inventory.hand_slot(hand))?.id;
    let entity = s.entity(id).filter(|e| !e.removed)?;
    let b = &entity.body;
    if is_container(b) {
        // boats are for sitting first
        let boat = !b.ty().supers.contains(&"AbstractMinecart");
        let seat = boat && !sneaking && b.passengers.is_empty() && !watching;
        return (!seat).then(|| open(s, player, id));
    }
    let m = entity.mob().filter(|m| m.alive() && !m.baby() && b.passengers.is_empty() && !watching)?;
    if sneaking && has_window(b) && tamed(b.kind, m.tame) {
        return Some(open(s, player, id));
    }
    if held == item::CHEST && equip(s, id) {
        let p = s.players.get(&player)?;
        let slot = p.inventory.hand_slot(hand);
        if !p.creative() {
            let mut left = p.inventory.slots[slot].clone();
            left.take(1);
            s.set_slot(player, slot, left);
        }
        return Some(true);
    }
    None
}
/// Animals with a saddle slot in a window of their own.
fn has_window(b: &Body) -> bool {
    is_horse(b) || matches!(b.kind, e::NAUTILUS | e::ZOMBIE_NAUTILUS)
}
fn tamed(kind: u16, tame: bool) -> bool {
    tame || matches!(kind, e::CAMEL | e::CAMEL_HUSK)
}
/// The inventory key while riding.
pub fn open_ridden(s: &mut Server, player: EntityId) {
    let Some(id) = s.players.get(&player).filter(|p| !p.dead).and_then(|p| p.body.vehicle) else { return };
    let Some(entity) = s.entity(id).filter(|e| !e.removed) else { return };
    let b = &entity.body;
    let boat = is_container(b) && !b.ty().supers.contains(&"AbstractMinecart");
    if boat || has_window(b) && entity.mob().is_some_and(|m| m.alive() && tamed(b.kind, m.tame)) {
        open(s, player, id);
    }
}
fn open(s: &mut Server, player: EntityId, id: EntityId) -> bool {
    let watching = s.players.get(&player).is_some_and(|p| p.gamemode == GameMode::Spectator);
    let Some(b) = s.body(id) else { return false };
    let (dim, pos, container) = (b.dim, b.pos, is_container(b));
    if watching && b.nbt.get("LootTable").is_some() {
        return false;
    }
    if !crate::plugins::hooks::open_container(s, player, dim, block_pos(pos), Some(id))
        || s.entity(id).is_none_or(|e| e.removed)
        || !s.players.contains_key(&player)
    {
        return true;
    }
    fill(s, id, Some(player));
    containers::open_cargo(s, player, id);
    if container && !watching {
        crate::devices::vibration::emit(s, dim, game_event::CONTAINER_OPEN, pos, Some(player));
    }
    true
}

/// Shows a player what something carries from any distance, for plugins.
pub fn show(s: &mut Server, player: EntityId, id: EntityId) {
    if open(s, player, id) {
        containers::from_anywhere(s, player, id);
    }
}

/// Things lying around and carts to put something in, by block. Hoppers share it within a tick.
#[derive(Default)]
pub struct Nearby {
    pub items: HashMap<BlockPos, Vec<EntityId>>,
    carts: HashMap<BlockPos, Vec<EntityId>>,
}
impl Nearby {
    pub fn new(w: &World) -> Self {
        let mut n = Self::default();
        for (id, e) in w.entities.iter().filter(|e| !e.1.removed) {
            let list = match e.kind {
                Kind::Item(_) => &mut n.items,
                Kind::Vehicle(_) if !e.body.cargo.is_empty() => &mut n.carts,
                _ => continue,
            };
            list.entry(e.body.block_pos()).or_default().push(*id);
        }
        n
    }
    /// Any cart or boat with items that touches the block around a point.
    pub fn cart(&self, w: &World, at: Vec3) -> Option<EntityId> {
        if self.carts.is_empty() {
            return None;
        }
        let area = Aabb { min: at.map(|c| c - 0.5), max: at.map(|c| c + 0.5) };
        let (x, y, z) = block_pos(at);
        let cells = (-1..=1).flat_map(|dx| (-1..=1).flat_map(move |dy| (-1..=1).map(move |dz| (x + dx, y + dy, z + dz))));
        let touches = |id: &&EntityId| {
            let b = w.entities.get(id).filter(|e| !e.removed).map(|e| crate::physics::body_box(&e.body));
            b.is_some_and(|b| (0..3).all(|i| b.min[i] < area.max[i] && b.max[i] > area.min[i]))
        };
        let found: Vec<EntityId> = cells.filter_map(|c| self.carts.get(&c)).flatten().filter(touches).copied().collect();
        (!found.is_empty()).then(|| found[random_range(0..found.len())])
    }
}
/// The same for something that only asks once.
pub fn cart_at(s: &Server, dim: Dim, at: BlockPos) -> Option<EntityId> {
    let w = s.world(dim);
    Nearby::new(w).cart(w, crate::blocks::center(at))
}

/// Puts as much as possible of an item into an entity. Returns the rest.
pub fn insert(s: &mut Server, id: EntityId, mut item: ItemStack) -> ItemStack {
    fill(s, id, None);
    let Some(b) = s.body_mut(id) else { return item };
    for there in &mut b.cargo {
        if item.is_empty() {
            break;
        }
        if there.is_empty() {
            let max = item.max_stack();
            *there = item.take(max);
        } else if there.stacks_with(&item) {
            let n = (there.max_stack() - there.count).clamp(0, item.count);
            item.take(n);
            there.count += n;
        }
    }
    item
}
/// Takes one item out and offers it to `to`, which returns it if there is no room. True if something was moved.
pub fn hand_over(s: &mut Server, id: EntityId, to: impl Fn(&mut Server, ItemStack) -> bool) -> bool {
    fill(s, id, None);
    for i in 0..s.body(id).map_or(0, |b| b.cargo.len()) {
        let Some(mut left) = s.body(id).and_then(|b| b.cargo.get(i)).filter(|i| !i.is_empty()).cloned() else { continue };
        let one = left.take(1);
        if to(s, one)
            && let Some(slot) = s.body_mut(id).and_then(|b| b.cargo.get_mut(i))
        {
            *slot = if left.is_empty() { ItemStack::EMPTY } else { left };
            return true;
        }
    }
    false
}

/// An activator rail that has power, or not, is under a minecart.
fn activated(s: &mut Server, id: EntityId, on: bool) {
    let Some(b) = s.body_mut(id) else { return };
    match b.kind {
        e::HOPPER_MINECART => b.nbt.set("Enabled", !on),
        e::MINECART if on => {
            for p in b.passengers.clone() {
                crate::mobs::dismount(s, p);
            }
            if let Some(Kind::Vehicle(v)) = s.entity_mut(id).map(|e| &mut e.kind)
                && v.rocking == 0
            {
                (v.rocking, v.damage) = (10, 50.0);
            }
        }
        _ => {}
    }
}
/// What minecarts do besides rolling.
pub fn tick_carts(s: &mut Server, dim: Dim, carts: &[EntityId]) {
    let mut near = None;
    for &id in carts {
        let w = s.world(dim);
        let Some(b) = w.entities.get(&id).filter(|e| !e.removed).map(|e| &e.body) else { continue };
        let (x, y, z) = b.block_pos();
        let rail = [w.get((x, y, z)), w.get((x, y - 1, z))].into_iter().find(|s| info(*s).block == block::ACTIVATOR_RAIL);
        if let Some(rail) = rail {
            activated(s, id, prop_on(rail, "powered"));
        }
        let hopper = |b: &&Body| b.kind == e::HOPPER_MINECART && b.nbt.i64("Enabled") != Some(0) && s.world(dim).loaded(b.block_pos());
        let Some(b) = s.body(id).filter(hopper) else { continue };
        let full = |i: &ItemStack| !i.is_empty() && i.count >= i.max_stack();
        if b.cargo.iter().all(full) && b.nbt.get("LootTable").is_none() {
            continue;
        }
        let pos = b.pos;
        containers::fill_cart(s, dim, id, pos, &mut near);
    }
}
