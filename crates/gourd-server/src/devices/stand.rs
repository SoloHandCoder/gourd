//! Armour stands. They are mobs without a will; what makes them special is here. Options such as `Small` or `ShowArms` stay in
//! `Body::nbt`, where vanilla data has them.
use super::take_one;
use crate::blocks::{offset, usage};
use crate::components::ItemExt;
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::physics::{body_box, is_free, overlaps};
use crate::player::GameMode;
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::{Aabb, component, entity as e, game_event, item, metadata as md, sound};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{BlockPos, Dim};

const OPTIONS: [(&str, u8); 4] = [("Small", 0), ("ShowArms", 2), ("NoBasePlate", 3), ("Marker", 4)];
const LIMBS: [(&str, (u8, u8)); 6] = [
    ("Head", md::ARMOR_STAND_DATA_HEAD_POSE),
    ("Body", md::ARMOR_STAND_DATA_BODY_POSE),
    ("LeftArm", md::ARMOR_STAND_DATA_LEFT_ARM_POSE),
    ("RightArm", md::ARMOR_STAND_DATA_RIGHT_ARM_POSE),
    ("LeftLeg", md::ARMOR_STAND_DATA_LEFT_LEG_POSE),
    ("RightLeg", md::ARMOR_STAND_DATA_RIGHT_LEG_POSE),
];
/// Bits of the equipment slots in `DisabledSlots`.
const BITS: [u32; 6] = [0, 5, 1, 2, 3, 4];

fn on(b: &Body, option: &str) -> bool {
    b.nbt.i64(option).unwrap_or(0) != 0
}
/// Shows the options from its data.
pub fn load(b: &mut Body) {
    for (name, bit) in OPTIONS {
        let on = on(b, name);
        b.meta.set_bit(md::ARMOR_STAND_DATA_CLIENT_FLAGS, bit, on);
    }
    let hidden = on(b, "Invisible");
    b.meta.set_bit(md::ENTITY_DATA_SHARED_FLAGS_ID, 5, hidden);
    b.scale = if on(b, "Small") { 0.5 } else { 1.0 };
    let pose = b.nbt.get("Pose").cloned().unwrap_or(compound! {});
    for (limb, field) in LIMBS {
        if let [x, y, z] = pose.get(limb).map_or(&[][..], Nbt::as_list) {
            b.meta.set(field, |p| [x, y, z].iter().fold(p, |p, a| p.f32(a.as_f64().unwrap_or(0.0) as f32)));
        }
    }
}
pub fn floats(b: &Body) -> bool {
    on(b, "NoGravity") || on(b, "Marker")
}

/// Right click on a block with an armour stand.
pub fn place(s: &mut Server, id: EntityId, hand: i32, clicked: BlockPos, face: usize) -> bool {
    let held = usage::held(s, id, hand);
    let Some(p) = s.players.get(&id).filter(|p| held.id == item::ARMOR_STAND && face != 0 && p.gamemode != GameMode::Adventure) else { return false };
    let (dim, yaw) = (p.body.dim, p.body.yaw);
    let replaced = gourd_data::info(s.block(dim, clicked)).is(gourd_data::flag::REPLACEABLE);
    let at = if replaced { clicked } else { offset(clicked, face) };
    let pos = [at.0 as f64 + 0.5, at.1 as f64, at.2 as f64 + 0.5];
    let room = Aabb { min: [pos[0] - 0.25, pos[1], pos[2] - 0.25], max: [pos[0] + 0.25, pos[1] + 1.975, pos[2] + 0.25] };
    let taken = |b: &Body| b.dim == dim && overlaps(&body_box(b), &room);
    let taken = s.players.values().any(|p| p.gamemode != GameMode::Spectator && taken(&p.body))
        || s.world(dim).entities.values().any(|e| !e.removed && taken(&e.body));
    if taken || !is_free(s.world(dim), room) {
        return false;
    }
    let yaw = (((yaw - 180.0 + 540.0).rem_euclid(360.0) - 180.0 + 22.5) / 45.0).floor() * 45.0;
    if !put(s, dim, pos, yaw, &held) {
        return false;
    }
    super::vibration::emit(s, dim, game_event::ENTITY_PLACE, pos, Some(id));
    take_one(s, id, hand);
    true
}
/// Makes an armour stand of its item.
pub fn put(s: &mut Server, dim: Dim, pos: Vec3, yaw: f32, held: &ItemStack) -> bool {
    let mut n = held.data(component::ENTITY_DATA).unwrap_or(compound! {});
    n.set("id", "minecraft:armor_stand");
    n.set("Pos", Nbt::List(pos.map(Nbt::Double).to_vec()));
    n.set("Rotation", vec![Nbt::Float(yaw), Nbt::Float(0.0)]);
    n.set("Health", 20.0f32);
    if let Some(name) = held.data(component::CUSTOM_NAME) {
        n.set("CustomName", name);
    }
    if crate::mobs::spawn_nbt(s, dim, &n).is_none() {
        return false;
    }
    s.sound(dim, pos, sound::ENTITY_ARMOR_STAND_PLACE, 4, 0.75, 0.8, None);
    true
}
/// Can nothing be put into this equipment slot?
pub fn locked(b: &Body, slot: usize) -> bool {
    b.nbt.i64("DisabledSlots").unwrap_or(0) as u32 & 1 << BITS[slot] != 0 || slot < 2 && !on(b, "ShowArms")
}

/// Where a click at this height goes to, if something is there. Main hand otherwise.
fn clicked_slot(b: &Body, height: f64) -> usize {
    let small = b.scale < 1.0;
    let (y, worn) = (height / b.scale, |i: usize| !b.equipment[i].is_empty());
    let within = |from: f64, size: f64| y >= from && y < from + size;
    if within(0.1, if small { 0.8 } else { 0.45 }) && worn(2) {
        2
    } else if within(if small { 1.2 } else { 0.9 }, if small { 1.0 } else { 0.7 }) && worn(4) {
        4
    } else if within(0.4, if small { 1.0 } else { 0.8 }) && worn(3) {
        3
    } else if y >= 1.6 && worn(5) {
        5
    } else if !worn(0) && worn(1) {
        1
    } else {
        0
    }
}
/// Right click `height` above its feet: changes clothes. False if `target` is no armour stand.
pub fn interact(s: &mut Server, player: EntityId, target: EntityId, hand: i32, height: f64) -> bool {
    let Some(b) = s.body(target).filter(|b| b.kind == e::ARMOR_STAND) else { return false };
    let held = usage::held(s, player, hand);
    if held.id == item::NAME_TAG {
        return false;
    }
    let locked = b.nbt.i64("DisabledSlots").unwrap_or(0) as u32;
    let disabled = |i: usize| self::locked(b, i);
    let wants = crate::stats::component(&held, "equippable")["slot"].as_str().and_then(crate::stats::slot_index).unwrap_or(0);
    let slot = if held.is_empty() {
        let at = clicked_slot(b, height);
        if disabled(at) { 0 } else { at }
    } else {
        wants
    };
    let worn = b.equipment[slot].clone();
    if on(b, "Marker") || disabled(slot) || held.is_empty() && worn.is_empty() {
        return true;
    }
    // slots can be locked against taking things out or putting them in
    if locked & 1 << (BITS[slot] + if worn.is_empty() { 16 } else { 8 }) != 0 {
        return true;
    }
    let creative = s.players.get(&player).is_some_and(|p| p.creative());
    let new = ItemStack { count: held.count.min(1), ..held.clone() };
    if creative && worn.is_empty() {
    } else if held.count <= 1 {
        usage::set_held(s, player, hand, worn);
    } else if worn.is_empty() {
        usage::consume(s, player, hand);
    } else {
        return true;
    }
    let noise = crate::stats::component(&new, "equippable")["equip_sound"].as_str().and_then(|n| gourd_data::id_of("sound_event", n));
    let Some(b) = s.body_mut(target) else { return true };
    b.equipment[slot] = new;
    let (dim, pos) = (b.dim, b.pos);
    if let Some(n) = noise {
        s.sound(dim, pos, n, 6, 1.0, 1.0, None);
    }
    super::vibration::emit(s, dim, if held.is_empty() { game_event::UNEQUIP } else { game_event::EQUIP }, pos, Some(player));
    true
}

/// Two quick hits break it, everything in creative mode does at once.
pub fn hurt(s: &mut Server, id: EntityId, cause: Cause) -> bool {
    let Some(b) = s.body(id) else { return false };
    let by_mob = cause.attacker.is_some_and(|a| s.mob(a).is_some());
    let player = cause.attacker.and_then(|a| s.players.get(&a));
    let creative = player.is_some_and(|p| p.creative() && cause.direct == cause.attacker);
    if s.entity(id).is_none_or(|e| e.removed) || by_mob && !s.rules.mob_griefing {
        return false;
    }
    if cause.is("bypasses_invulnerability") {
        gone(s, id);
        return false;
    }
    if on(b, "Invulnerable") && !creative || on(b, "Invisible") || on(b, "Marker") {
        return false;
    }
    if cause.is("is_explosion") {
        fall_apart(s, id, false);
        return false;
    }
    if cause.is("ignites_armor_stands") {
        if b.living.fire > 0 {
            burn(s, id, 0.15)
        } else {
            crate::survival::ignite(s, id, 100)
        }
        return false;
    }
    if cause.is("burns_armor_stands") {
        burn(s, id, 4.0);
        return false;
    }
    let kills = cause.is("always_kills_armor_stands");
    if !kills && !cause.is("can_break_armor_stand") || player.is_some_and(|p| p.gamemode == GameMode::Adventure) {
        return false;
    }
    if creative {
        crumble(s, id);
        gone(s, id);
        return true;
    }
    let (dim, pos, now) = (b.dim, b.pos, s.tick);
    let again = s.world_mut(dim).devices.struck.insert(id, now).is_some_and(|t| now - t <= 5);
    if again || kills {
        fall_apart(s, id, true);
    } else {
        s.entity_event(id, 32);
        super::vibration::emit(s, dim, game_event::ENTITY_DAMAGE, pos, cause.attacker);
    }
    true
}
fn burn(s: &mut Server, id: EntityId, damage: f32) {
    let Some(m) = s.mob_mut(id) else { return };
    if m.health - damage <= 0.5 {
        fall_apart(s, id, false);
    } else {
        m.health -= damage;
    }
}
fn crumble(s: &Server, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    s.sound(b.dim, b.pos, sound::ENTITY_ARMOR_STAND_BREAK, 6, 1.0, 1.0, None);
    let (at, wide, high): (Vec3, _, _) = ([b.pos[0], b.pos[1] + 1.3, b.pos[2]], b.ty().width / 4.0, b.ty().height / 4.0);
    super::block_particles(s, b.dim, gourd_data::state::OAK_PLANKS, at, [wide, high, wide], 0.05, 10);
}
fn gone(s: &mut Server, id: EntityId) {
    let Some(e) = s.entity_mut(id) else { return };
    e.removed = true;
    let (dim, pos) = (e.body.dim, e.body.pos);
    super::vibration::emit(s, dim, game_event::ENTITY_DIE, pos, None);
}
/// Drops what it wears, and itself.
fn fall_apart(s: &mut Server, id: EntityId, whole: bool) {
    crumble(s, id);
    let Some(e) = s.entity_mut(id) else { return };
    let (dim, at) = (e.body.dim, e.body.block_pos());
    let worn = std::mem::take(&mut e.body.equipment);
    let name = if let Kind::Mob(m) = &e.kind { m.name.as_ref().map(|n| n.to_nbt()) } else { None };
    if whole {
        let mut i = ItemStack::new(item::ARMOR_STAND, 1);
        if let Some(name) = name {
            i.set_data(component::CUSTOM_NAME, name);
        }
        s.pop_item(dim, at, i);
    }
    let vanishes = |i: &ItemStack| crate::stats::enchant(i, gourd_data::enchantment::VANISHING_CURSE) > 0;
    for i in worn.into_iter().filter(|i| !vanishes(i)) {
        s.pop_item(dim, offset(at, 1), i);
    }
    gone(s, id);
}
