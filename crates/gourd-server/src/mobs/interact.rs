//! Right clicks on mobs and vehicles, and items that make them: spawn eggs, boats, minecarts.
use super::acts::{convert, cry, event, spawn_child};
use super::table::def;
use super::{looks, mount, spawn_with, spawning, trade, vehicle};
use crate::blocks::offset;
use crate::components::ItemExt;
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::player::GameMode;
use crate::progress::Facts;
use crate::server::Server;
use crate::survival;
use gourd_data::{component, effect, entity as e, id_of, in_tag, info, item, name_of, sound, state, strip_ns};
use gourd_protocol::{ItemStack, Nbt, Reader, Text};
use gourd_world::{BlockPos, Dim};
use rand::random_range;
use uuid::Uuid;

const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];
/// Wool item of a colour.
pub(super) fn wool(color: u8) -> u16 {
    id_of("item", &format!("{}_wool", COLORS[color as usize & 15])).unwrap_or(item::WHITE_WOOL)
}
fn dye(item: u16) -> Option<u8> {
    let color = name_of("item", item).strip_suffix("_dye")?;
    COLORS.iter().position(|c| *c == color).map(|c| c as u8)
}

/// Someone clicking with something.
struct Click {
    player: EntityId,
    uuid: Uuid,
    hand: i32,
    held: ItemStack,
}
impl Click {
    fn new(s: &Server, player: EntityId, hand: i32) -> Option<Self> {
        let p = s.players.get(&player).filter(|p| p.gamemode != GameMode::Spectator && !p.dead && (0..2).contains(&hand))?;
        Some(Self { player, uuid: p.profile.uuid, hand, held: p.inventory.slots[p.inventory.hand_slot(hand)].clone() })
    }
    /// Uses up one item, unless in creative mode. `left` is what remains of it, like an empty bucket.
    fn consume(&self, s: &mut Server, left: Option<u16>) {
        self.swap(s, left.map_or(ItemStack::EMPTY, |i| ItemStack::new(i, 1)));
    }
    fn swap(&self, s: &mut Server, left: ItemStack) {
        let Some(p) = s.players.get(&self.player) else { return };
        let slot = p.inventory.hand_slot(self.hand);
        let mut held = p.inventory.slots[slot].clone();
        if !p.creative() {
            held.take(1);
        }
        if held.is_empty() {
            s.set_slot(self.player, slot, left);
        } else {
            s.set_slot(self.player, slot, held);
            if !left.is_empty() {
                s.give(self.player, left);
            }
        }
    }
    /// One point of durability.
    fn wear(&self, s: &mut Server) {
        s.wear_equipment(self.player, self.hand as usize, 1);
    }
}

/// Right click of a player on an entity. True if something came of it.
pub fn interact(s: &mut Server, player: EntityId, target: EntityId, hand: i32) -> bool {
    if let Some(done) = crate::cargo::interact(s, player, target, hand) {
        return done;
    }
    let Some(c) = Click::new(s, player, hand) else { return false };
    let p = &s.players[&player];
    let (sneaking, dim) = (p.sneaking, p.body.dim);
    let Some(entity) = s.entity(target).filter(|e| e.body.dim == dim && !e.removed && !e.body.passengers.contains(&player)) else { return false };
    if matches!(entity.kind, Kind::Vehicle(_)) {
        // carts that carry something else have no seat
        let seat = entity.body.kind == e::MINECART || !entity.body.ty().supers.contains(&"AbstractMinecart");
        return hand == 0 && !sneaking && seat && mount(s, player, target);
    }
    if entity.mob().is_none_or(|m| !m.alive()) {
        return false;
    }
    if use_egg_on(s, target, &c) || name(s, target, &c) {
        return true;
    }
    if let Some(taken) = super::gifts::offer(s, target, player, hand, &c.held) {
        if taken {
            c.consume(s, None);
        }
        return true;
    }
    // each of these returns true if it did something
    if tool(s, target, &c) || pet(s, target, &c) || feed(s, target, &c) || gear(s, target, &c) {
        return true;
    }
    let Some(entity) = s.entity_mut(target).filter(|_| hand == 0) else { return false };
    let (kind, rideable) = (entity.body.kind, rideable(&entity.body));
    let Some(m) = entity.mob_mut() else { return false };
    if matches!(kind, e::VILLAGER | e::WANDERING_TRADER) {
        if kind == e::VILLAGER {
            crate::progress::count(s, player, "talked_to_villager", 1);
        }
        trade::open(s, player, target)
    } else if m.tame && m.owner == Some(c.uuid) && matches!(kind, e::WOLF | e::CAT | e::PARROT) {
        (m.sitting, m.target, m.changed) = (!m.sitting, None, true);
        true
    } else {
        !sneaking && !m.baby() && rideable && mount(s, player, target)
    }
}
fn rideable(b: &Body) -> bool {
    match b.kind {
        e::PIG | e::STRIDER | e::NAUTILUS | e::ZOMBIE_NAUTILUS => !b.gear[1].is_empty(),
        e::HAPPY_GHAST => !b.gear[0].is_empty(),
        _ => b.ty().supers.contains(&"AbstractHorse"),
    }
}

fn name(s: &mut Server, target: EntityId, c: &Click) -> bool {
    if c.held.id != item::NAME_TAG {
        return false;
    }
    let name = c.held.component(component::CUSTOM_NAME).and_then(|b| Nbt::read_network(&mut Reader::new(b)).ok()?);
    let (Some(name), Some(m)) = (name, s.mob_mut(target)) else { return false };
    (m.name, m.persistent, m.changed) = (Some(text(&name)), true, true);
    c.consume(s, None);
    true
}
/// Text component from NBT.
pub(super) fn text(n: &Nbt) -> Text {
    fn json(n: &Nbt) -> serde_json::Value {
        match n {
            Nbt::String(s) => s.as_str().into(),
            Nbt::Byte(b) => (*b != 0).into(),
            Nbt::List(l) => l.iter().map(json).collect(),
            Nbt::Compound(c) => c.iter().map(|(k, v)| (k.clone(), json(v))).collect::<serde_json::Map<_, _>>().into(),
            _ => n.as_i64().into(),
        }
    }
    n.as_str().map_or_else(|| Text(json(n)), Text::plain)
}

/// Shears, buckets, dyes, flint and steel...
fn tool(s: &mut Server, target: EntityId, c: &Click) -> bool {
    if c.held.id == item::SHEARS && (shear(s, target) || super::gifts::undress(s, target, c.player)) {
        c.wear(s);
        return true;
    }
    let Some(entity) = s.entity_mut(target) else { return false };
    let (kind, dim, pos) = (entity.body.kind, entity.body.dim, entity.body.pos);
    // sulfur cubes are not fish
    let cube = kind == e::SULFUR_CUBE;
    let bucket = c.held.id == if cube { item::BUCKET } else { item::WATER_BUCKET };
    let caught = super::bucket::caught(entity).filter(|_| bucket && entity.body.gear[0].is_empty());
    let weak = crate::effects::has(&entity.body, effect::WEAKNESS);
    let worn_armor = entity.body.gear[0].damage() > 0;
    let Some(m) = entity.mob_mut() else { return false };
    let baby = m.baby();
    match (c.held.id, kind) {
        (item::BUCKET, e::COW | e::MOOSHROOM | e::GOAT) if !baby => {
            cry(s, target, if kind == e::GOAT { sound::ENTITY_GOAT_MILK } else { sound::ENTITY_COW_MILK }, 1.0);
            c.consume(s, Some(item::MILK_BUCKET));
        }
        (item::BOWL, e::MOOSHROOM) if !baby => {
            cry(s, target, sound::ENTITY_MOOSHROOM_MILK, 1.0);
            c.consume(s, Some(item::MUSHROOM_STEW));
        }
        (item::WATER_BUCKET | item::BUCKET, _) if let Some(full) = &caught => {
            entity.removed = true;
            s.sound(dim, pos, sound::ITEM_BUCKET_FILL_FISH, 6, 1.0, 1.0, None);
            crate::progress::trigger(s, c.player, "filled_bucket", Facts { item: Some(full), ..Default::default() });
            c.swap(s, full.clone());
        }
        (item::FLINT_AND_STEEL | item::FIRE_CHARGE, e::CREEPER) => {
            (m.ignited, m.changed) = (true, true);
            s.sound(dim, pos, sound::ITEM_FLINTANDSTEEL_USE, 5, 1.0, 1.0, None);
            if c.held.id == item::FIRE_CHARGE { c.consume(s, None) } else { c.wear(s) }
        }
        (item::GOLDEN_APPLE, e::ZOMBIE_VILLAGER) if m.cure.is_none() && weak => {
            let ticks = random_range(3600..=6000);
            (m.cure, m.changed) = (Some((ticks, Some(c.uuid))), true);
            crate::effects::clear(s, target, Some(effect::WEAKNESS));
            survival::add_effect(s, target, effect::STRENGTH, (s.difficulty() - 1).clamp(0, 2), ticks);
            event(s, target, 16);
            c.consume(s, None);
        }
        (item::BRUSH, e::ARMADILLO) if !baby => {
            let scutes = crate::loot::roll("brush/armadillo", crate::loot::Context { tool: Some(&c.held), entity: Some(kind), ..Default::default() });
            scutes.into_iter().for_each(|i| _ = s.drop_item(dim, [pos[0], pos[1] + 0.3, pos[2]], [0.0, 0.1, 0.0], i, 10));
            cry(s, target, sound::ENTITY_ARMADILLO_BRUSH, 1.0);
            s.wear_equipment(c.player, c.hand as usize & 1, 16);
        }
        (item::ARMADILLO_SCUTE, e::WOLF) if m.tame && m.owner == Some(c.uuid) && m.sitting && worn_armor => {
            let armor = &mut entity.body.gear[0];
            armor.set_damage((armor.damage() - armor.max_damage() / 8).max(0));
            cry(s, target, sound::ITEM_WOLF_ARMOR_REPAIR, 1.0);
            c.consume(s, None);
        }
        (item::IRON_INGOT, e::IRON_GOLEM) if m.health < m.max => {
            survival::heal(s, target, 25.0);
            cry(s, target, sound::ENTITY_IRON_GOLEM_REPAIR, 1.0);
            c.consume(s, None);
        }
        (i, e::SHEEP) if !m.look.sheared && dye(i).is_some_and(|d| d != m.look.color) => {
            (m.look.color, m.changed) = (dye(i).unwrap_or(0), true);
            s.sound(dim, pos, sound::ITEM_DYE_USE, 7, 1.0, 1.0, None);
            c.consume(s, None);
        }
        _ => return false,
    }
    true
}
/// Cuts wool, pumpkins and mushrooms off a mob. False if there is nothing to cut.
pub fn shear(s: &mut Server, target: EntityId) -> bool {
    let Some(entity) = s.entity_mut(target).filter(|e| !e.removed) else { return false };
    let (kind, dim, pos) = (entity.body.kind, entity.body.dim, entity.body.pos);
    let Some(m) = entity.mob_mut().filter(|m| m.alive()) else { return false };
    let baby = m.baby();
    match kind {
        e::SHEEP if !m.look.sheared && !baby => {
            (m.look.sheared, m.changed) = (true, true);
            let wool = wool(m.look.color);
            shorn(s, dim, pos, sound::ENTITY_SHEEP_SHEAR, wool, random_range(1..=3));
        }
        e::SNOW_GOLEM if !m.look.sheared => {
            (m.look.sheared, m.changed) = (true, true);
            shorn(s, dim, pos, sound::ENTITY_SNOW_GOLEM_SHEAR, item::CARVED_PUMPKIN, 1);
        }
        e::MOOSHROOM if !baby => {
            let mushroom = if m.look.variant == 1 { item::BROWN_MUSHROOM } else { item::RED_MUSHROOM };
            shorn(s, dim, pos, sound::ENTITY_MOOSHROOM_SHEAR, mushroom, 5);
            convert(s, target, e::COW);
        }
        _ => return false,
    }
    true
}
fn shorn(s: &mut Server, dim: Dim, pos: Vec3, sound: u16, drop: u16, count: i32) {
    s.sound(dim, pos, sound, 7, 1.0, 1.0, None);
    for _ in 0..count {
        let r = || random_range(-0.1..0.1);
        s.drop_item(dim, [pos[0], pos[1] + 1.0, pos[2]], [r(), random_range(0.0..0.1), r()], ItemStack::new(drop, 1), 10);
    }
}

/// Taming, healing and collars of wolves, cats, parrots and nautiluses.
fn pet(s: &mut Server, target: EntityId, c: &Click) -> bool {
    let Some(entity) = s.entity_mut(target) else { return false };
    let (b, Kind::Mob(m)) = (&mut entity.body, &mut entity.kind) else { return false };
    let Some(d) = def(b.kind) else { return false };
    if m.tame {
        let friend = matches!(b.kind, e::WOLF | e::CAT | e::NAUTILUS);
        if let Some(color) = dye(c.held.id).filter(|d| friend && m.owner == Some(c.uuid) && *d != m.look.color) {
            (m.look.color, m.changed) = (color, true);
        } else if friend && m.health < m.max && d.food.is_some_and(|f| in_tag("item", f, c.held.id)) {
            survival::heal(s, target, 4.0);
        } else {
            return false;
        }
        c.consume(s, None);
        return true;
    }
    let likes = match b.kind {
        e::WOLF => c.held.id == item::BONE && m.anger == 0,
        e::PARROT | e::CAT | e::NAUTILUS => d.tame_with.is_some_and(|f| in_tag("item", f, c.held.id)),
        _ => false,
    };
    if !likes {
        return false;
    }
    let lucky = random_range(0..if b.kind == e::PARROT { 10 } else { 3 }) == 0;
    let tamed = lucky && crate::plugins::hooks::tame(s, c.player, target);
    let Some(entity) = s.entity_mut(target) else { return false };
    let (b, Kind::Mob(m)) = (&mut entity.body, &mut entity.kind) else { return false };
    if tamed {
        (m.tame, m.owner, m.sitting, m.persistent, m.target, m.changed) = (true, Some(c.uuid), b.kind != e::NAUTILUS, true, None, true);
        looks::resize(b, m);
        m.health = m.max;
        crate::progress::trigger(s, c.player, "tame_animal", Facts { entity: Some(target), ..Default::default() });
    }
    c.consume(s, None);
    event(s, target, if tamed { 7 } else { 6 });
    true
}

/// Food: love for adults, growth for children, health and trust for horses.
fn feed(s: &mut Server, target: EntityId, c: &Click) -> bool {
    let Some(entity) = s.entity_mut(target) else { return false };
    let Some(food) = def(entity.body.kind).and_then(|d| d.food).filter(|f| in_tag("item", f, c.held.id)) else { return false };
    let horse = entity.body.ty().supers.contains(&"AbstractHorse");
    let pet = matches!(entity.body.kind, e::WOLF | e::CAT | e::NAUTILUS);
    let Some(m) = entity.mob_mut() else { return false };
    let hurt = m.health < m.max;
    // horses are picky about love
    let romantic = food != "horse_food" || matches!(c.held.id, item::GOLDEN_APPLE | item::GOLDEN_CARROT | item::ENCHANTED_GOLDEN_APPLE);
    if m.age < 0 {
        // a tenth of what is left
        m.age = (m.age - m.age / 10).min(-1);
    } else if horse && !m.tame && (hurt || m.temper < 100) {
        m.temper += 5;
    } else if m.age == 0 && m.love == 0 && romantic && (m.tame || !horse && !pet) {
        (m.love, m.persistent, m.fed_by) = (600, true, Some(c.player));
        event(s, target, 18);
    } else if !horse || !hurt {
        return false;
    }
    if horse {
        survival::heal(s, target, if c.held.id == item::HAY_BLOCK { 20.0 } else { 2.0 });
    }
    c.consume(s, (food == "axolotl_food").then_some(item::WATER_BUCKET));
    true
}

/// Saddles, horse and wolf armour, carpets, harnesses.
fn gear(s: &mut Server, target: EntityId, c: &Click) -> bool {
    let done = saddle_up(s, target, &c.held);
    if done {
        c.consume(s, None);
    }
    done
}
/// A dispenser puts one item on a mob or armour stand. False if it doesn't fit.
pub fn equip(s: &mut Server, target: EntityId, one: &ItemStack) -> bool {
    if saddle_up(s, target, one) {
        return true;
    }
    let slot = crate::stats::component(one, "equippable")["slot"].as_str().and_then(crate::stats::slot_index);
    let Some(entity) = s.entity_mut(target) else { return false };
    let b = &mut entity.body;
    let Some(slot @ 1..) = slot.filter(|i| b.equipment[*i].is_empty()) else { return false };
    // mobs only take what they could pick up as well
    if if b.kind == e::ARMOR_STAND { crate::devices::stand::locked(b, slot) } else { b.nbt.i64("CanPickUpLoot").unwrap_or(0) == 0 } {
        return false;
    }
    b.equipment[slot] = one.clone();
    // whatever happens to it, it gives this back
    let mut chances = b.nbt.get("drop_chances").cloned().unwrap_or(Nbt::Compound(vec![]));
    chances.set(super::save::SLOTS[slot], 2.0f32);
    b.nbt.set("drop_chances", chances);
    if let Some(m) = entity.mob_mut() {
        m.persistent = true;
    }
    true
}
/// Which of `Body::gear` an item can be for a kind of animal.
pub fn gear_slot(kind: u16, item: u16) -> Option<usize> {
    let wearable = &gourd_data::item_components(item)["equippable"];
    let slot = match wearable["slot"].as_str() {
        Some("saddle") => 1,
        Some("body") => 0,
        _ => return None,
    };
    let fits = |v: &str| v.strip_prefix('#').map_or(strip_ns(v) == name_of("entity_type", kind), |t| in_tag("entity_type", strip_ns(t), kind));
    let allowed = &wearable["allowed_entities"];
    allowed.as_str().into_iter().chain(allowed.as_array().into_iter().flatten().filter_map(|v| v.as_str())).any(fits).then_some(slot)
}
fn saddle_up(s: &mut Server, target: EntityId, item: &ItemStack) -> bool {
    let Some(entity) = s.entity_mut(target) else { return false };
    let kind = entity.body.kind;
    let Some(slot) = gear_slot(kind, item.id) else { return false };
    let Some(m) = entity.mob_mut() else { return false };
    let willing = !m.baby() && (m.tame || matches!(kind, e::PIG | e::STRIDER | e::HAPPY_GHAST | e::CAMEL));
    if !willing || !entity.body.gear[slot].is_empty() {
        return false;
    }
    entity.body.gear[slot] = ItemStack { count: 1, ..item.clone() };
    if let Some(m) = entity.mob_mut() {
        m.persistent = true;
    }
    cry(s, target, if slot == 1 { sound::ENTITY_HORSE_SADDLE } else { sound::ENTITY_HORSE_ARMOR }, 0.5);
    true
}

/// Which mob a spawn egg makes.
fn egg(item: u16) -> Option<u16> {
    id_of("entity_type", name_of("item", item).strip_suffix("_spawn_egg")?)
}
/// An egg used on its own kind makes a child.
fn use_egg_on(s: &mut Server, target: EntityId, c: &Click) -> bool {
    let same = egg(c.held.id).is_some_and(|k| s.body(target).is_some_and(|b| b.kind == k));
    let done = same && spawn_child(s, target).is_some();
    if done {
        c.consume(s, None);
    }
    done
}
/// Spawns the mob of an egg with its feet in block `pos`. False if `item_id` is no spawn egg.
pub fn use_spawn_egg(s: &mut Server, _player: EntityId, dim: Dim, pos: BlockPos, item_id: u16) -> bool {
    let Some(kind) = egg(item_id) else { return false };
    // stand on slabs and the like instead of inside them
    let floor = gourd_data::shape(info(s.block(dim, pos)).collision).iter().map(|b| b.max[1]).fold(0.0, f64::max);
    let at = [pos.0 as f64 + 0.5, pos.1 as f64 + floor, pos.2 as f64 + 0.5];
    spawn_with(s, dim, at, kind, |_, _| {}).is_some()
}

/// Right click on a block with something that becomes an entity. True if it did.
pub fn use_item_on_block(s: &mut Server, player: EntityId, hand: i32, pos: BlockPos, face: usize) -> bool {
    let Some(c) = Click::new(s, player, hand) else { return false };
    let p = &s.players[&player];
    let (dim, yaw) = (p.body.dim, p.body.yaw);
    let clicked = s.block(dim, pos);
    let used = match (egg(c.held.id), id_of("entity_type", c.held.name())) {
        (Some(kind), _) if clicked == state::SPAWNER => {
            let w = s.world_mut(dim);
            if let Some(c) = w.chunk_at_mut(pos) {
                spawning::set_spawner(c, pos, kind);
            }
            w.changed.insert(pos);
            true
        }
        (Some(_), _) => {
            let open = gourd_data::shape(info(clicked).collision).is_empty();
            use_spawn_egg(s, player, dim, if open { pos } else { offset(pos, face) }, c.held.id)
        }
        (None, Some(cart)) if c.held.name().contains("minecart") && gourd_data::block_in_tag(clicked, "rails") => {
            vehicle::place(s, dim, [pos.0 as f64 + 0.5, pos.1 as f64 + 0.0625, pos.2 as f64 + 0.5], yaw, cart);
            true
        }
        _ => false,
    };
    if used {
        c.consume(s, None);
    }
    used
}
/// Right click in the air or on water with a boat. True if it became one.
pub fn use_item(s: &mut Server, player: EntityId, hand: i32) -> bool {
    let Some(c) = Click::new(s, player, hand) else { return false };
    let boat = id_of("entity_type", c.held.name()).filter(|k| !c.held.name().contains("minecart") && vehicle::is_vehicle(*k));
    let used = boat.is_some_and(|k| vehicle::launch(s, player, k));
    if used {
        c.consume(s, None);
    }
    used
}
