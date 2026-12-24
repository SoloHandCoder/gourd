//! Right-clicking with items: eating, drinking, drawing bows, throwing, wearing armour, gliding.
use crate::effects;
use crate::entity::{EntityId, Vec3};
use crate::progress::{Facts, trigger, used};
use crate::projectile::{Pickup, Projectile};
use crate::server::Server;
use crate::stats::{Hit, component, enchant, enchant_bonus, max_damage, slot_index};
use crate::survival::Cause;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{component as comp, enchantment, entity, id_of, in_tag, item, metadata, sound};
use gourd_protocol::{ItemStack, Packet, Reader};

/// The item a player holds the use button for.
#[derive(Clone, Copy, Debug)]
pub struct Using {
    pub hand: i32,
    pub item: u16,
    /// Ticks since it started.
    pub ticks: u32,
    /// Ticks after which food is eaten, `None` for bows and shields.
    pub done: Option<u32>,
}

fn hand_item(s: &Server, id: EntityId, hand: i32) -> Option<&ItemStack> {
    s.players.get(&id).map(|p| &p.inventory.slots[p.inventory.hand_slot(hand)])
}
/// Uses up one item of a hand, unless the player is creative.
pub fn consume(s: &mut Server, id: EntityId, hand: i32) {
    if let Some(p) = s.players.get(&id).filter(|p| !p.creative()) {
        let slot = p.inventory.hand_slot(hand);
        let mut left = p.inventory.slots[slot].clone();
        left.take(1);
        s.set_slot(id, slot, left);
    }
}
fn cooldown_group(i: &ItemStack) -> String {
    component(i, "use_cooldown")["cooldown_group"].as_str().map_or_else(|| format!("minecraft:{}", i.name()), str::to_owned)
}
pub fn on_cooldown(s: &Server, id: EntityId, i: &ItemStack) -> bool {
    s.players.get(&id).is_some_and(|p| p.vitals.cooldowns.get(&cooldown_group(i)).is_some_and(|end| *end > s.tick))
}
/// Blocks an item type for a while and greys it out on the client.
pub fn set_cooldown(s: &mut Server, id: EntityId, i: &ItemStack, ticks: u32) {
    let end = s.tick + ticks as u64;
    if let Some(p) = s.players.get_mut(&id) {
        let group = cooldown_group(i);
        p.send(Packet::new(s2c::COOLDOWN).string(&group).varint(ticks as i32));
        p.vitals.cooldowns.insert(group, end);
    }
}
fn own_cooldown(s: &mut Server, id: EntityId, i: &ItemStack) {
    if let Some(t) = component(i, "use_cooldown")["seconds"].as_f64() {
        set_cooldown(s, id, i, (t * 20.0) as u32);
    }
}
fn named_sound(v: &serde_json::Value) -> Option<u16> {
    id_of("sound_event", v.as_str().or(v["sound_id"].as_str())?)
}
fn play(s: &Server, id: EntityId, sound: u16, volume: f32, pitch: f32) {
    if let Some(b) = s.body(id) {
        s.sound(b.dim, b.pos, sound, 7, volume, pitch, None);
    }
}
fn throw_pitch() -> f32 {
    0.4 / (rand::random::<f32>() * 0.4 + 0.8)
}

/// Starts using, throwing or wearing what a hand holds.
pub fn start(s: &mut Server, id: EntityId, hand: i32) {
    let hand = hand & 1;
    let Some(p) = s.players.get(&id).filter(|p| !p.dead && p.gamemode != crate::player::GameMode::Spectator) else { return };
    let i = p.inventory.slots[p.inventory.hand_slot(hand)].clone();
    if i.is_empty() || p.vitals.using.is_some() || on_cooldown(s, id, &i) {
        return;
    }
    let (creative, food, hungry) = (p.creative(), component(&i, "food"), p.vitals.food < 20);
    match i.id {
        item::BOW => {
            if creative || find_arrow(s, id).is_some() {
                hold(s, id, hand, i.id, None);
            }
            return;
        }
        item::CROSSBOW => {
            if let Some(list) = charged(&i) {
                fire_crossbow(s, id, hand, &i, list);
            } else if creative || find_arrow(s, id).is_some() {
                hold(s, id, hand, i.id, None);
                play(s, id, sound::ITEM_CROSSBOW_LOADING_START, 0.5, 1.0);
            }
            return;
        }
        item::TRIDENT => {
            if i.damage() < max_damage(&i) - 1 && (enchant(&i, enchantment::RIPTIDE) == 0 || wet(s, id)) {
                hold(s, id, hand, i.id, None);
            }
            return;
        }
        item::ENDER_EYE => return crate::portals::throw_eye(s, id, hand),
        item::FISHING_ROD => return crate::projectile::use_fishing_rod(s, id, hand),
        item::FIREWORK_ROCKET => {
            if p.vitals.gliding.is_some() {
                boost(s, id, &i);
                used(s, id, i.id);
                consume(s, id, hand);
            }
            return;
        }
        _ if crate::devices::tools::start(s, id, hand, &i) => return,
        _ if component(&i, "kinetic_weapon").is_object() => {
            hold(s, id, hand, i.id, None);
            if let Some(p) = s.players.get_mut(&id) {
                p.vitals.stabbed.clear();
            }
            if let Some(noise) = named_sound(&component(&i, "kinetic_weapon")["sound"]) {
                play(s, id, noise, 1.0, 1.0);
            }
            return;
        }
        _ => {}
    }
    // kind, speed, extra pitch, sound
    let throw = match i.id {
        item::SNOWBALL => Some((entity::SNOWBALL, 1.5, 0.0, sound::ENTITY_SNOWBALL_THROW)),
        item::EGG | item::BLUE_EGG | item::BROWN_EGG => Some((entity::EGG, 1.5, 0.0, sound::ENTITY_EGG_THROW)),
        item::ENDER_PEARL => Some((entity::ENDER_PEARL, 1.5, 0.0, sound::ENTITY_ENDER_PEARL_THROW)),
        item::EXPERIENCE_BOTTLE => Some((entity::EXPERIENCE_BOTTLE, 0.7, -20.0, sound::ENTITY_EXPERIENCE_BOTTLE_THROW)),
        item::SPLASH_POTION => Some((entity::SPLASH_POTION, 0.5, -20.0, sound::ENTITY_SPLASH_POTION_THROW)),
        item::LINGERING_POTION => Some((entity::LINGERING_POTION, 0.5, -20.0, sound::ENTITY_LINGERING_POTION_THROW)),
        item::WIND_CHARGE => Some((entity::WIND_CHARGE, 1.5, 0.0, sound::ENTITY_WIND_CHARGE_THROW)),
        _ => None,
    };
    if let Some((kind, speed, tilt, noise)) = throw {
        play(s, id, noise, 0.5, throw_pitch());
        let mut one = i.clone();
        launch(s, id, kind, Projectile { item: one.take(1), ..Default::default() }, speed, 1.0, tilt, 0.0);
        own_cooldown(s, id, &i);
        used(s, id, i.id);
        return consume(s, id, hand);
    }
    let eat = component(&i, "consumable");
    if eat.is_object() {
        if food.is_null() || food["can_always_eat"] == true || hungry || creative {
            let ticks = (eat["consume_seconds"].as_f64().unwrap_or(1.6) * 20.0) as u32;
            hold(s, id, hand, i.id, Some(ticks));
            if ticks == 0 {
                finish(s, id, hand);
            }
        }
    } else if component(&i, "blocks_attacks").is_object() {
        hold(s, id, hand, i.id, None);
    } else if component(&i, "equippable").is_object() && component(&i, "equippable")["swappable"] != false {
        equip(s, id, hand, i);
    }
}

pub fn hold(s: &mut Server, id: EntityId, hand: i32, item: u16, done: Option<u32>) {
    if let Some(p) = s.players.get_mut(&id) {
        p.vitals.using = Some(Using { hand, item, ticks: 0, done });
        p.body.meta.set(metadata::LIVING_ENTITY_DATA_LIVING_ENTITY_FLAGS, |m| m.u8(1 | (hand as u8) << 1));
    }
}
/// Stops using without any effect.
pub fn stop(s: &mut Server, id: EntityId) {
    if let Some(p) = s.players.get_mut(&id)
        && let Some(u) = p.vitals.using.take()
    {
        p.body.meta.set(metadata::LIVING_ENTITY_DATA_LIVING_ENTITY_FLAGS, |m| m.u8(0));
        if u.item == item::SPYGLASS {
            play(s, id, sound::ITEM_SPYGLASS_STOP_USING, 1.0, 1.0);
        }
    }
}

/// Counts use time, finishes food, and handles gliding and riptide.
pub fn tick(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    if p.vitals.spin > 0 {
        p.vitals.spin -= 1;
        let on = p.vitals.spin > 0;
        p.body.meta.set(metadata::LIVING_ENTITY_DATA_LIVING_ENTITY_FLAGS, |m| m.u8(if on { 4 } else { 0 }));
    }
    if let Some(u) = &mut p.vitals.using {
        u.ticks += 1;
        let u = *u;
        if p.inventory.slots[p.inventory.hand_slot(u.hand)].id != u.item {
            stop(s, id);
        } else if u.done.is_some_and(|d| u.ticks >= d) {
            finish(s, id, u.hand);
        } else {
            crate::devices::tools::tick(s, id, u);
            crate::spear::charge(s, id, u);
        }
    }
    tick_gliding(s, id);
}

/// Food or drink is gone: nutrition, effects, the empty bottle.
fn finish(s: &mut Server, id: EntityId, hand: i32) {
    stop(s, id);
    if !s.allowed(crate::events::Event::Consume { player: id, hand, cancelled: false }) {
        return s.send_inventory(id);
    }
    let Some(i) = hand_item(s, id, hand).cloned().filter(|i| component(i, "consumable").is_object()) else { return };
    let (eat, food) = (component(&i, "consumable"), component(&i, "food"));
    if food.is_object() {
        crate::survival::eat(s, id, food["nutrition"].as_i64().unwrap_or(0) as i32, food["saturation"].as_f64().unwrap_or(0.0) as f32);
        play(s, id, sound::ENTITY_PLAYER_BURP, 0.5, 0.9 + rand::random::<f32>() * 0.1);
    }
    if let (Some(sound), Some(b)) = (named_sound(&eat["sound"]), s.body(id)) {
        s.sound(b.dim, b.pos, sound, 7, 0.5, crate::survival::pitch(), Some(id));
    }
    if let Some((dim, pos)) = s.body(id).map(|b| (b.dim, b.pos)) {
        crate::devices::vibration::emit(
            s,
            dim,
            if food.is_object() { gourd_data::game_event::EAT } else { gourd_data::game_event::DRINK },
            pos,
            Some(id),
        );
    }
    // before the effects: whoever dies of them must not keep it
    consume(s, id, hand);
    let rest = component(&i, "use_remainder")["id"].as_str().and_then(|n| id_of("item", n));
    if let (Some(rest), Some(p)) = (rest, s.players.get(&id).filter(|p| !p.creative())) {
        let slot = p.inventory.hand_slot(hand);
        if p.inventory.slots[slot].is_empty() {
            s.set_slot(id, slot, ItemStack::new(rest, 1));
        } else {
            s.give(id, ItemStack::new(rest, 1));
        }
    }
    effects::apply_list(s, id, &eat["on_consume_effects"]);
    if component(&i, "potion_contents").is_object() {
        for e in effects::potion_contents(&i).1 {
            effects::add(s, id, e);
        }
    }
    for e in stew_effects(&i) {
        effects::add(s, id, e);
    }
    own_cooldown(s, id, &i);
    used(s, id, i.id);
    trigger(s, id, "consume_item", Facts { item: Some(&i), ..Default::default() });
}
fn stew_effects(i: &ItemStack) -> Vec<effects::Effect> {
    let read = |b: &[u8]| -> anyhow::Result<Vec<effects::Effect>> {
        let mut r = Reader::new(b);
        (0..r.len(64)?).map(|_| Ok(effects::Effect::new(r.varint()? as u16, 0, r.varint()?))).collect()
    };
    i.component(comp::SUSPICIOUS_STEW_EFFECTS).and_then(|b| read(b).ok()).unwrap_or_default()
}

fn equip(s: &mut Server, id: EntityId, hand: i32, i: ItemStack) {
    let e = component(&i, "equippable");
    let Some(slot) = e["slot"].as_str().and_then(slot_index).filter(|s| *s >= 2) else { return };
    let p = &s.players[&id];
    let (from, to) = (p.inventory.hand_slot(hand), 10 - slot);
    let worn = p.inventory.slots[to].clone();
    if enchant(&worn, enchantment::BINDING_CURSE) > 0 && !p.creative() || worn == i {
        return;
    }
    used(s, id, i.id);
    let mut left = i.clone();
    let one = left.take(1);
    s.set_slot(id, to, one);
    if left.is_empty() {
        s.set_slot(id, from, worn);
    } else {
        s.set_slot(id, from, left);
        if !worn.is_empty() {
            s.give(id, worn);
        }
    }
    if let Some(sound) = named_sound(&e["equip_sound"]) {
        play(s, id, sound, 1.0, 1.0);
    }
}

/// Inventory slot of the arrows a bow would use: hands first.
fn find_arrow(s: &Server, id: EntityId) -> Option<usize> {
    let inv = &s.players.get(&id)?.inventory;
    let mut slots = [inv.hand_slot(1), inv.hand_slot(0)].into_iter().chain(36..45).chain(9..36);
    slots.find(|i| in_tag("item", "arrows", inv.slots[*i].id) && !inv.slots[*i].is_empty())
}
/// Takes the arrow for a shot: the item and whether it can be picked up again.
fn take_arrow(s: &mut Server, id: EntityId, weapon: &ItemStack) -> Option<(ItemStack, Pickup)> {
    let creative = s.players.get(&id)?.creative();
    let Some(slot) = find_arrow(s, id) else { return creative.then(|| (ItemStack::new(item::ARROW, 1), Pickup::Creative)) };
    let mut stack = s.players[&id].inventory.slots[slot].clone();
    let free = creative || stack.id == item::ARROW && enchant(weapon, enchantment::INFINITY) > 0;
    let one = ItemStack { count: 1, ..stack.clone() };
    if !free {
        stack.take(1);
        s.set_slot(id, slot, stack);
    }
    Some((one, if free { Pickup::Creative } else { Pickup::Always }))
}
fn arrow_kind(i: &ItemStack) -> u16 {
    if i.id == item::SPECTRAL_ARROW { entity::SPECTRAL_ARROW } else { entity::ARROW }
}

/// The use button was released: shoot.
pub fn release(s: &mut Server, id: EntityId) {
    let Some(u) = s.players.get(&id).and_then(|p| p.vitals.using) else { return };
    stop(s, id);
    let Some(i) = hand_item(s, id, u.hand).filter(|i| i.id == u.item).cloned() else { return };
    match u.item {
        item::BOW => {
            let power = bow_power(u.ticks);
            if power < 0.1 {
                return;
            }
            let Some((arrow, pickup)) = take_arrow(s, id, &i) else { return };
            let p = arrow_from(&i, arrow, pickup, power >= 1.0);
            launch(s, id, arrow_kind(&p.item), p, power as f64 * 3.0, 1.0, 0.0, 0.0);
            play(s, id, sound::ENTITY_ARROW_SHOOT, 1.0, 1.0 / (rand::random::<f32>() * 0.4 + 1.2) + power * 0.5);
            s.wear_equipment(id, u.hand as usize, 1);
            used(s, id, i.id);
        }
        item::CROSSBOW if u.ticks as f32 >= charge_time(&i) => {
            let Some((arrow, _)) = take_arrow(s, id, &i) else { return };
            let n = if enchant(&i, enchantment::MULTISHOT) > 0 { 3 } else { 1 };
            let mut loaded = i.clone();
            loaded.set_component(comp::CHARGED_PROJECTILES, charge(&arrow, n));
            let slot = s.players[&id].inventory.hand_slot(u.hand);
            s.set_slot(id, slot, loaded);
            play(s, id, sound::ITEM_CROSSBOW_LOADING_END, 1.0, throw_pitch());
        }
        item::TRIDENT if u.ticks >= 10 => throw_trident(s, id, u.hand, i),
        _ => {}
    }
}
/// Strength of a bow drawn for some ticks, 0-1.
fn bow_power(ticks: u32) -> f32 {
    let t = ticks as f32 / 20.0;
    ((t * t + t * 2.0) / 3.0).min(1.0)
}
fn charge_time(i: &ItemStack) -> f32 {
    25.0 - 5.0 * enchant(i, enchantment::QUICK_CHARGE) as f32
}
/// An arrow with everything its bow or crossbow adds.
fn arrow_from(weapon: &ItemStack, arrow: ItemStack, pickup: Pickup, crit: bool) -> Projectile {
    let hit = Hit { direct: Some(entity::ARROW), ..Default::default() };
    Projectile {
        damage: 2.0,
        crit,
        pickup,
        knockback: enchant_bonus(weapon, 0, "knockback", hit),
        flame: enchant(weapon, enchantment::FLAME) > 0,
        pierce: enchant(weapon, enchantment::PIERCING),
        weapon: weapon.clone(),
        item: arrow,
        ..Default::default()
    }
}

/// `charged_projectiles` component: a list of item id, count and component changes.
fn charge(arrow: &ItemStack, n: usize) -> Packet {
    Packet::raw().list(0..n, |p, _| {
        // same as an item stack, except that the count comes second
        let c = &arrow.components;
        let mut p = p.varint(arrow.id as i32).varint(1).varint(c.added.len() as i32).varint(c.removed.len() as i32);
        for (id, v) in &c.added {
            p = p.varint(*id as i32).bytes(v);
        }
        c.removed.iter().fold(p, |p, id| p.varint(*id as i32))
    })
}
/// Number of loaded projectiles and the first one's item, `None` when empty.
fn charged(i: &ItemStack) -> Option<(usize, ItemStack)> {
    let mut r = Reader::new(i.component(comp::CHARGED_PROJECTILES)?);
    let n = r.len(1024).ok().filter(|n| *n > 0)?;
    // all are the same, so each takes an equal part of the bytes
    let (total, size) = (r.data.len(), r.data.len() / n);
    let mut arrow = ItemStack::new(r.varint().ok()? as u16, 1);
    r.varint().ok()?;
    let (added, _) = (r.len(64).ok()?, r.len(64).ok()?);
    // components have no length of their own, but arrows only ever carry potion contents
    if added == 1 && r.varint().ok()? == comp::POTION_CONTENTS as i32 {
        let value = r.data.get(..size.checked_sub(total - r.data.len())?)?;
        arrow.set_component(comp::POTION_CONTENTS, Packet::raw().bytes(value));
    }
    Some((n, arrow))
}
fn fire_crossbow(s: &mut Server, id: EntityId, hand: i32, i: &ItemStack, (n, arrow): (usize, ItemStack)) {
    let mut empty = i.clone();
    empty.clear_component(comp::CHARGED_PROJECTILES);
    let slot = s.players[&id].inventory.hand_slot(hand);
    s.set_slot(id, slot, empty);
    let creative = s.players[&id].creative();
    for k in 0..n {
        // the extra arrows of Multishot can't be collected
        let pickup = if creative || k > 0 { Pickup::Creative } else { Pickup::Always };
        let p = arrow_from(i, arrow.clone(), pickup, true);
        launch(s, id, arrow_kind(&arrow), p, 3.15, 1.0, 0.0, [0.0, -10.0, 10.0][k % 3]);
    }
    play(s, id, sound::ITEM_CROSSBOW_SHOOT, 1.0, throw_pitch() + 0.2);
    used(s, id, i.id);
    trigger(s, id, "shot_crossbow", Facts { item: Some(i), ..Default::default() });
    s.wear_equipment(id, hand as usize, 1);
}

pub(crate) fn wet(s: &Server, id: EntityId) -> bool {
    s.body(id).is_some_and(|b| {
        let feet = b.block_pos();
        gourd_data::info(s.block(b.dim, feet)).fluid_kind() == 1 || s.rains_on(b.dim, crate::entity::block_pos(b.eye()))
    })
}
fn throw_trident(s: &mut Server, id: EntityId, hand: i32, i: ItemStack) {
    used(s, id, i.id);
    let riptide = enchant(&i, enchantment::RIPTIDE);
    if riptide > 0 {
        if wet(s, id) {
            s.wear_equipment(id, hand as usize, 1);
            let noise = [sound::ITEM_TRIDENT_RIPTIDE_1, sound::ITEM_TRIDENT_RIPTIDE_2, sound::ITEM_TRIDENT_RIPTIDE_3];
            play(s, id, noise[(riptide as usize - 1).min(2)], 1.0, 1.0);
            if let Some(p) = s.players.get_mut(&id) {
                p.vitals.spin = 20;
            }
        }
        return;
    }
    s.wear_equipment(id, hand as usize, 1);
    let Some(thrown) = hand_item(s, id, hand).filter(|i| !i.is_empty()).cloned() else { return };
    let creative = s.players[&id].creative();
    let p = Projectile {
        damage: 8.0,
        pickup: if creative { Pickup::Creative } else { Pickup::Always },
        weapon: thrown.clone(),
        item: thrown,
        loyalty: enchant(&i, enchantment::LOYALTY),
        ..Default::default()
    };
    launch(s, id, entity::TRIDENT, p, 2.5, 1.0, 0.0, 0.0);
    play(s, id, sound::ITEM_TRIDENT_THROW, 1.0, 1.0);
    consume(s, id, hand);
}

/// Launches a projectile where a player looks. `tilt` and `turn` are extra degrees of pitch and yaw.
#[allow(clippy::too_many_arguments)]
fn launch(s: &mut Server, id: EntityId, kind: u16, p: Projectile, speed: f64, spread: f64, tilt: f32, turn: f32) -> Option<EntityId> {
    let b = &s.players.get(&id)?.body;
    let own = s.players[&id].vitals.last_step;
    let (yaw, pitch) = (((b.yaw + turn) as f64).to_radians(), (b.pitch as f64).to_radians());
    let up = ((b.pitch + tilt) as f64).to_radians();
    let dir = [-yaw.sin() * pitch.cos(), -up.sin(), yaw.cos() * pitch.cos()];
    let len = crate::entity::distance(dir, [0.0; 3]).max(1e-6);
    let wobble = || (rand::random::<f64>() - rand::random::<f64>()) * 0.0172275 * spread;
    let vel: Vec3 = std::array::from_fn(|i| (dir[i] / len + wobble()) * speed + if i == 1 && b.on_ground { 0.0 } else { own[i] });
    let eye = b.eye();
    let dim = b.dim;
    Some(crate::projectile::spawn(s, kind, dim, [eye[0], eye[1] - 0.1, eye[2]], vel, Projectile { owner: Some(id), ..p }))
}

/// Does a raised shield stop this hit? Wears the shield and disables it after axe hits.
pub fn block_with_shield(s: &mut Server, id: EntityId, amount: f32, cause: Cause) -> bool {
    let Some(p) = s.players.get(&id) else { return false };
    let Some(u) = p.vitals.using else { return false };
    let shield = p.inventory.slots[p.inventory.hand_slot(u.hand)].clone();
    let rules = component(&shield, "blocks_attacks");
    let delay = rules["block_delay_seconds"].as_f64().unwrap_or(0.0) * 20.0;
    if !rules.is_object() || (u.ticks as f64) < delay || cause.is("bypasses_shield") {
        return false;
    }
    let Some(from) = cause.origin(s) else { return false };
    let yaw = (p.body.yaw as f64).to_radians();
    let to = [from[0] - p.body.pos[0], from[2] - p.body.pos[2]];
    if -yaw.sin() * to[0] + yaw.cos() * to[1] <= 0.0 {
        return false;
    }
    let source = cause.direct.filter(|_| cause.direct == cause.attacker).and_then(|d| s.body(d));
    let disable = source.and_then(|a| component(&a.equipment[0], "weapon")["disable_blocking_for_seconds"].as_f64());
    used(s, id, shield.id);
    if amount >= 3.0 {
        s.wear_equipment(id, u.hand as usize, 1 + amount as i32);
    }
    play(s, id, sound::ITEM_SHIELD_BLOCK, 1.0, 0.8 + rand::random::<f32>() * 0.4);
    if let Some(seconds) = disable {
        set_cooldown(s, id, &shield, (seconds * 20.0) as u32);
        stop(s, id);
        play(s, id, sound::ITEM_SHIELD_BREAK, 0.8, 0.8 + rand::random::<f32>() * 0.4);
    }
    if let (Some(a), Some(me)) = (cause.direct.filter(|_| cause.direct == cause.attacker), s.body(id).map(|b| b.pos)) {
        let from = s.body(a).map_or(me, |b| b.pos);
        crate::survival::knockback(s, a, 0.5, from[0] - me[0], from[2] - me[2]);
    }
    true
}

/// Jumping in mid-air with an elytra.
pub fn start_gliding(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let ok = !p.dead && !p.flying && p.vitals.gliding.is_none() && crate::survival::can_glide(&p.body);
    if ok {
        p.vitals.gliding = Some(0);
    }
    let on = p.vitals.gliding.is_some();
    // sent either way, so that a refused client stops as well
    p.body.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 7, true);
    p.body.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 7, on);
}
fn tick_gliding(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let Some(ticks) = &mut p.vitals.gliding else { return };
    *ticks += 1;
    let ticks = *ticks;
    if p.flying || !crate::survival::can_glide(&p.body) {
        p.vitals.gliding = None;
        p.body.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 7, false);
    } else if ticks % 20 == 0 {
        s.wear_equipment(id, 4, 1);
    }
}
/// A rocket pulling a gliding player; the client does the flying.
fn boost(s: &mut Server, id: EntityId, rocket: &ItemStack) {
    let Some(b) = s.body(id) else { return };
    let (dim, pos) = (b.dim, b.pos);
    let p = Projectile { owner: Some(id), attached: Some(id), item: ItemStack { count: 1, ..rocket.clone() }, ..Default::default() };
    crate::projectile::spawn(s, entity::FIREWORK_ROCKET, dim, pos, [0.0; 3], p);
}
/// Right click on a block with an item that is no block: fireworks take off. False if nothing happened.
pub fn use_on(s: &mut Server, id: EntityId, hand: i32, pos: gourd_world::BlockPos, face: usize, cursor: [f32; 3]) -> bool {
    let Some(i) = hand_item(s, id, hand).filter(|i| i.id == item::FIREWORK_ROCKET).cloned() else { return false };
    let Some(p) = s.players.get(&id).filter(|p| p.vitals.gliding.is_none()) else { return false };
    let (dim, out) = (p.body.dim, crate::blocks::FACES[face]);
    let at = [
        pos.0 as f64 + cursor[0] as f64 + out.0 as f64 * 0.15,
        pos.1 as f64 + cursor[1] as f64 + out.1 as f64 * 0.15,
        pos.2 as f64 + cursor[2] as f64 + out.2 as f64 * 0.15,
    ];
    let r = || (rand::random::<f64>() - rand::random::<f64>()) * 0.002297;
    let p = Projectile { owner: Some(id), item: ItemStack { count: 1, ..i }, ..Default::default() };
    crate::projectile::spawn(s, entity::FIREWORK_ROCKET, dim, at, [r(), 0.05, r()], p);
    consume(s, id, hand);
    true
}
/// Ticks a rocket flies.
pub fn rocket_life(i: &ItemStack) -> u32 {
    let flight = i.component(comp::FIREWORKS).and_then(|b| Reader::new(b).varint().ok()).unwrap_or(1).clamp(0, 127) as u32;
    10 * (flight + 1) + rand::random_range(0..6) + rand::random_range(0..7)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bows_and_crossbows() {
        assert!(bow_power(2) < 0.1 && bow_power(20) == 1.0 && bow_power(200) == 1.0);
        let mut tipped = ItemStack::new(item::TIPPED_ARROW, 1);
        tipped.set_component(comp::POTION_CONTENTS, crate::loot::potion(id_of("potion", "poison").unwrap()));
        for (arrow, n) in [(ItemStack::new(item::ARROW, 1), 1), (tipped, 3)] {
            let mut bow = ItemStack::new(item::CROSSBOW, 1);
            assert!(charged(&bow).is_none());
            bow.set_component(comp::CHARGED_PROJECTILES, charge(&arrow, n));
            assert_eq!(charged(&bow), Some((n, arrow)));
        }
    }
}
