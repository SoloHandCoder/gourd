//! Entities to and from vanilla NBT, as stored with their chunks.
//!
//! What was loaded stays in `Body::nbt`, and saving only replaces the keys we know. So nothing of a vanilla world gets
//! lost, whether it is a detail of a mob or a whole kind of entity that just stands around here.
use super::looks::{variant_registry, voice_registry};
use super::trade::{Offer, Villager};
use super::{Mob, Vehicle, interact, looks, vehicle};
use crate::entity::{Body, Entity, EntityId, Kind, mark};
use crate::items::ItemEntity;
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::HashSet;
use gourd_data::{entity as e, id_of, metadata as md, name_of, strip_ns};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{ChunkPos, Dim};
use uuid::Uuid;

/// Equipment slots in the order of `Body::equipment` and `Body::gear`.
pub(super) const SLOTS: [&str; 8] = ["mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle"];
const FOXES: [&str; 2] = ["red", "snow"];
const MOOSHROOMS: [&str; 2] = ["red", "brown"];
const SALMONS: [&str; 3] = ["small", "medium", "large"];
const PANDAS: [&str; 7] = ["normal", "lazy", "worried", "playful", "brown", "weak", "aggressive"];

pub(crate) fn uuid(n: &Nbt) -> Option<Uuid> {
    let Nbt::IntArray(v) = n else { return None };
    let v: [i32; 4] = v[..].try_into().ok()?;
    Some(Uuid::from_u128(v.iter().fold(0, |a, i| a << 32 | *i as u32 as u128)))
}
pub(crate) fn from_uuid(u: Uuid) -> Nbt {
    Nbt::IntArray((0..4).map(|i| (u.as_u128() >> (96 - 32 * i)) as i32).collect())
}
fn flag(n: &Nbt, key: &str) -> bool {
    n.i64(key).unwrap_or(0) != 0
}
fn remove(n: &mut Nbt, key: &str) {
    if let Nbt::Compound(c) = n {
        c.retain(|(k, _)| k != key);
    }
}
/// Where a kind keeps its looks when that is a plain number, and names for those that use words.
enum Variant {
    Number(&'static str),
    Word(&'static str, &'static [&'static str]),
    None,
}
fn variant(kind: u16) -> Variant {
    match kind {
        e::HORSE | e::LLAMA | e::TRADER_LLAMA | e::AXOLOTL | e::PARROT | e::TROPICAL_FISH => Variant::Number("Variant"),
        e::RABBIT => Variant::Number("RabbitType"),
        e::FOX => Variant::Word("Type", &FOXES),
        e::MOOSHROOM => Variant::Word("Type", &MOOSHROOMS),
        e::SALMON => Variant::Word("type", &SALMONS),
        e::PANDA => Variant::Word("MainGene", &PANDAS),
        _ => Variant::None,
    }
}

/// Vanilla NBT of an entity; `None` for those that aren't saved: dying mobs and things that only exist for a moment.
pub(crate) fn save(e: &Entity) -> Option<Nbt> {
    let b = &e.body;
    let lasting = match &e.kind {
        Kind::Mob(m) => m.dying == 0,
        Kind::Item(_) | Kind::Xp { .. } | Kind::Vehicle(_) | Kind::Crystal(_) | Kind::Falling(_) | Kind::Tnt { .. } => true,
        Kind::Projectile(_) => b.kind != e::FISHING_BOBBER,
        Kind::Hanging(_) => b.kind != e::LEASH_KNOT,
        _ => b.nbt.get("id").is_some(),
    };
    (!e.removed && lasting).then(|| describe(e))
}
/// NBT of any entity, passengers left out.
pub fn describe(e: &Entity) -> Nbt {
    let b = &e.body;
    let mut n = b.nbt.clone();
    let list = |v: [f64; 3]| Nbt::List(v.map(Nbt::Double).to_vec());
    n.set("id", format!("minecraft:{}", b.ty().name));
    n.set("Pos", list(b.pos));
    n.set("Motion", list(b.vel));
    n.set("Rotation", vec![Nbt::Float(b.yaw), Nbt::Float(b.pitch)]);
    n.set("OnGround", b.on_ground);
    n.set("fall_distance", b.fall_distance);
    n.set("UUID", from_uuid(b.uuid));
    n.set("PortalCooldown", b.portal.cooldown);
    crate::cargo::save(b, &mut n);
    match &e.kind {
        Kind::Item(i) => {
            n.set("Item", i.item.to_nbt());
            n.set("Age", i.age(b).min(6000) as i16);
            n.set("PickupDelay", i.delay.min(i16::MAX as u32) as i16);
        }
        Kind::Xp { value, count } => {
            n.set("Value", *value);
            n.set("Count", *count);
            n.set("Age", b.age.min(6000) as i16);
        }
        Kind::Mob(m) => save_mob(b, m, &mut n),
        Kind::Tnt { fuse, .. } => n.set("fuse", *fuse as i16),
        Kind::Falling(f) => f.save(&mut n),
        Kind::Projectile(p) => crate::projectile::save(b, p, &mut n),
        Kind::Hanging(h) => h.save(b.kind, &mut n),
        Kind::Crystal(c) => c.save(&mut n),
        _ => {}
    }
    n
}
/// Shows what vanilla lets data packs decide about any entity.
pub(super) fn show(b: &mut Body) {
    b.marks = mark::ALL.iter().filter(|(key, _)| flag(&b.nbt, key)).fold(0, |m, (_, bit)| m | bit);
    let on = |bit| b.marks & bit != 0;
    let (glowing, silent, floats, still, named) =
        (on(mark::GLOWING), on(mark::SILENT), on(mark::NO_GRAVITY), on(mark::NO_AI), on(mark::NAME_VISIBLE));
    let glowing = glowing || crate::effects::has(b, gourd_data::effect::GLOWING);
    b.meta.set_bit(md::ENTITY_DATA_SHARED_FLAGS_ID, 6, glowing);
    for (field, on) in [(md::ENTITY_DATA_SILENT, silent), (md::ENTITY_DATA_NO_GRAVITY, floats), (md::ENTITY_DATA_CUSTOM_NAME_VISIBLE, named)] {
        if on || b.meta.get(field).is_some() {
            b.meta.set(field, |p| p.bool(on));
        }
    }
    if b.ty().mob {
        b.meta.set_bit(md::MOB_DATA_MOB_FLAGS_ID, 0, still);
    }
    if let Some(name) = b.nbt.get("CustomName").map(interact::text) {
        b.meta.set(md::ENTITY_DATA_CUSTOM_NAME, |p| p.option(Some(name), |p, n| p.text(&n)));
    }
    if b.kind == e::COMMAND_BLOCK_MINECART {
        let (line, output) = (b.nbt.str("Command").unwrap_or("").to_owned(), b.nbt.get("LastOutput").map_or_else(|| "".into(), interact::text));
        b.meta.set(md::MINECART_COMMAND_BLOCK_DATA_ID_COMMAND_NAME, |p| p.string(&line));
        b.meta.set(md::MINECART_COMMAND_BLOCK_DATA_ID_LAST_OUTPUT, |p| p.text(&output));
    }
    show_display(b);
}
/// Block, item and text displays, and the boxes that can be clicked: they are nothing but what their data says.
fn show_display(b: &mut Body) {
    let (n, k) = (&b.nbt, &mut b.meta);
    let float = |key: &str| n.f64(key).map(|v| v as f32);
    let int = |key: &str| n.i64(key).map(|v| v as i32);
    match b.kind {
        e::INTERACTION => {
            k.set(md::INTERACTION_DATA_WIDTH_ID, |p| p.f32(float("width").unwrap_or(1.0)));
            k.set(md::INTERACTION_DATA_HEIGHT_ID, |p| p.f32(float("height").unwrap_or(1.0)));
            return k.set(md::INTERACTION_DATA_RESPONSE_ID, |p| p.bool(flag(n, "response")));
        }
        e::BLOCK_DISPLAY => {
            let state = n.get("block_state").and_then(crate::commands::args::state).unwrap_or(0);
            k.set(md::BLOCK_DISPLAY_DATA_BLOCK_STATE_ID, |p| p.varint(state as i32));
        }
        e::ITEM_DISPLAY => {
            let item = n.get("item").map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            k.set(md::ITEM_DISPLAY_DATA_ITEM_STACK_ID, |p| p.item(&item));
            const SHOWN: [&str; 10] = [
                "none",
                "thirdperson_lefthand",
                "thirdperson_righthand",
                "firstperson_lefthand",
                "firstperson_righthand",
                "head",
                "gui",
                "ground",
                "fixed",
                "on_shelf",
            ];
            let how = SHOWN.iter().position(|s| Some(*s) == n.str("item_display")).unwrap_or(0);
            k.set(md::ITEM_DISPLAY_DATA_ITEM_DISPLAY_ID, |p| p.u8(how as u8));
        }
        e::TEXT_DISPLAY => {
            let text = n.get("text").map(interact::text).unwrap_or_else(|| gourd_protocol::Text::plain(""));
            k.set(md::TEXT_DISPLAY_DATA_TEXT_ID, |p| p.text(&text));
            k.set(md::TEXT_DISPLAY_DATA_LINE_WIDTH_ID, |p| p.varint(int("line_width").unwrap_or(200)));
            k.set(md::TEXT_DISPLAY_DATA_BACKGROUND_COLOR_ID, |p| p.varint(int("background").unwrap_or(0x40000000)));
            k.set(md::TEXT_DISPLAY_DATA_TEXT_OPACITY_ID, |p| p.u8(int("text_opacity").unwrap_or(-1) as u8));
            let align = match n.str("alignment") {
                Some("left") => 8,
                Some("right") => 16,
                _ => 0,
            };
            let bits = flag(n, "shadow") as u8 | (flag(n, "see_through") as u8) << 1 | (flag(n, "default_background") as u8) << 2 | align;
            k.set(md::TEXT_DISPLAY_DATA_STYLE_FLAGS_ID, |p| p.u8(bits));
        }
        _ => return,
    }
    let vector = |v: Option<&Nbt>| v.map_or(vec![], |v| v.as_list().iter().filter_map(Nbt::as_f64).map(|v| v as f32).collect::<Vec<f32>>());
    let put = |p: gourd_protocol::Packet, v: &[f32]| v.iter().fold(p, |p, v| p.f32(*v));
    if let Some(t) = n.get("transformation") {
        if let Some((shift, turn, scale)) = matrix(&vector(Some(t))) {
            k.set(md::DISPLAY_DATA_TRANSLATION_ID, |p| put(p, &shift));
            k.set(md::DISPLAY_DATA_SCALE_ID, |p| put(p, &scale));
            k.set(md::DISPLAY_DATA_LEFT_ROTATION_ID, |p| put(p, &turn));
        } else {
            for (key, field, size) in [("translation", md::DISPLAY_DATA_TRANSLATION_ID, 3), ("scale", md::DISPLAY_DATA_SCALE_ID, 3)] {
                if let Some(v) = Some(vector(t.get(key))).filter(|v| v.len() == size) {
                    k.set(field, |p| put(p, &v));
                }
            }
            for (key, field) in [("left_rotation", md::DISPLAY_DATA_LEFT_ROTATION_ID), ("right_rotation", md::DISPLAY_DATA_RIGHT_ROTATION_ID)] {
                let v = match t.get(key) {
                    // an angle around an axis
                    Some(a) if a.get("angle").is_some() => {
                        let (sin, cos) = (a.f64("angle").unwrap_or(0.0) as f32 / 2.0).sin_cos();
                        vector(a.get("axis")).into_iter().map(|v| v * sin).chain([cos]).collect()
                    }
                    v => vector(v),
                };
                if v.len() == 4 {
                    k.set(field, |p| put(p, &v));
                }
            }
        }
    }
    let billboard = ["fixed", "vertical", "horizontal", "center"].iter().position(|s| Some(*s) == n.str("billboard")).unwrap_or(0);
    k.set(md::DISPLAY_DATA_BILLBOARD_RENDER_CONSTRAINTS_ID, |p| p.u8(billboard as u8));
    let light = n.get("brightness").map(|l| (l.i64("block").unwrap_or(0) as i32) << 4 | (l.i64("sky").unwrap_or(0) as i32) << 20);
    k.set(md::DISPLAY_DATA_BRIGHTNESS_OVERRIDE_ID, |p| p.varint(light.unwrap_or(-1)));
    for (key, field, default) in [
        ("view_range", md::DISPLAY_DATA_VIEW_RANGE_ID, 1.0),
        ("shadow_radius", md::DISPLAY_DATA_SHADOW_RADIUS_ID, 0.0),
        ("shadow_strength", md::DISPLAY_DATA_SHADOW_STRENGTH_ID, 1.0),
        ("width", md::DISPLAY_DATA_WIDTH_ID, 0.0),
        ("height", md::DISPLAY_DATA_HEIGHT_ID, 0.0),
    ] {
        k.set(field, |p| p.f32(float(key).unwrap_or(default)));
    }
    for (key, field, default) in [
        ("glow_color_override", md::DISPLAY_DATA_GLOW_COLOR_OVERRIDE_ID, -1),
        ("interpolation_duration", md::DISPLAY_DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID, 0),
        ("start_interpolation", md::DISPLAY_DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID, 0),
        ("teleport_duration", md::DISPLAY_DATA_POS_ROT_INTERPOLATION_DURATION_ID, 0),
    ] {
        k.set(field, |p| p.varint(int(key).unwrap_or(default)));
    }
}
/// Translation, rotation and scale of a matrix written row by row, if it does nothing else.
fn matrix(m: &[f32]) -> Option<(Vec<f32>, Vec<f32>, Vec<f32>)> {
    if m.len() != 16 {
        return None;
    }
    let column = |c: usize| [m[c], m[4 + c], m[8 + c]];
    let mut scale: Vec<f32> = (0..3).map(|c| column(c).iter().map(|v| v * v).sum::<f32>().sqrt()).collect();
    let r = |row: usize, c: usize| if scale[c] == 0.0 { (row == c) as i32 as f32 } else { m[4 * row + c] / scale[c] };
    let turned = r(0, 0) * (r(1, 1) * r(2, 2) - r(1, 2) * r(2, 1)) - r(0, 1) * (r(1, 0) * r(2, 2) - r(1, 2) * r(2, 0))
        + r(0, 2) * (r(1, 0) * r(2, 1) - r(1, 1) * r(2, 0));
    // a mirror image is a rotation with everything the other way round
    let sign = if turned < 0.0 { -1.0 } else { 1.0 };
    let r: Vec<f32> = (0..9).map(|i| r(i / 3, i % 3) * sign).collect();
    let part = |a: f32, b: f32| (a.max(0.0).sqrt() / 2.0).copysign(b);
    let turn = vec![
        part(1.0 + r[0] - r[4] - r[8], r[7] - r[5]),
        part(1.0 - r[0] + r[4] - r[8], r[2] - r[6]),
        part(1.0 - r[0] - r[4] + r[8], r[3] - r[1]),
        (1.0 + r[0] + r[4] + r[8]).max(0.0).sqrt() / 2.0,
    ];
    scale.iter_mut().for_each(|s| *s *= sign);
    Some((column(3).to_vec(), turn, scale))
}
/// The numbers of a list as far as they are usable.
fn numbers(n: &Nbt, key: &str) -> Vec<f64> {
    n.get(key).map_or(vec![], |l| l.as_list().iter().filter_map(Nbt::as_f64).filter(|v| v.is_finite()).collect())
}
fn position(n: &Nbt) -> Option<[f64; 3]> {
    let [x, y, z] = numbers(n, "Pos").try_into().ok()?;
    Some([x.clamp(-3.0e7, 3.0e7), y.clamp(-2.0e7, 2.0e7), z.clamp(-3.0e7, 3.0e7)])
}
fn motion(n: &Nbt) -> [f64; 3] {
    // vanilla ignores what is faster than this
    <[f64; 3]>::try_from(numbers(n, "Motion")).unwrap_or([0.0; 3]).map(|v| if v.abs() > 10.0 { 0.0 } else { v })
}
/// Makes an entity match its new data. Identity and riders stay. False if there is no such entity.
pub fn change(s: &mut Server, id: EntityId, new: &Nbt) -> bool {
    let Some(entity) = s.entity_mut(id) else { return false };
    let old = describe(entity);
    let changed = |key: &str| old.get(key) != new.get(key);
    let b = &mut entity.body;
    let mut n = new.clone();
    for key in ["UUID", "id"] {
        n.set(key, old.get(key).cloned().unwrap_or(Nbt::Byte(0)));
    }
    b.nbt = n;
    if changed("Pos")
        && let Some(pos) = position(new)
    {
        b.pos = pos;
    }
    if changed("Motion") {
        b.vel = motion(new);
        b.push = true;
    }
    if changed("Rotation")
        && let [yaw, pitch] = numbers(new, "Rotation")[..]
    {
        (b.yaw, b.head_yaw, b.pitch) = (yaw as f32, yaw as f32, pitch as f32);
    }
    crate::cargo::load(b);
    b.on_ground = flag(new, "OnGround");
    b.fall_distance = new.f64("fall_distance").unwrap_or(b.fall_distance);
    match &mut entity.kind {
        Kind::Item(i) => {
            i.item = new.get("Item").map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            i.delay = new.i64("PickupDelay").unwrap_or(0).max(0) as u32;
            b.age = new.i64("Age").unwrap_or(0).clamp(0, 6000) as u32;
            i.credit = new.i64("Age").unwrap_or(0).min(0) as i32;
            b.meta.set(md::ITEM_ENTITY_DATA_ITEM, |p| p.item(&i.item));
            entity.removed |= i.item.is_empty();
        }
        Kind::Xp { value, count } => {
            (*value, *count) = (new.i64("Value").unwrap_or(1) as i32, new.i64("Count").unwrap_or(1).max(1) as i32);
            b.meta.set(md::EXPERIENCE_ORB_DATA_VALUE, |p| p.varint(*value));
        }
        Kind::Tnt { fuse, .. } => *fuse = new.i64("fuse").unwrap_or(80) as i32,
        Kind::Mob(m) => {
            load_mob(b, m, new);
            m.changed = true;
        }
        _ => {}
    }
    show(b);
    if let Some(e) = s.entity(id).filter(|e| matches!(&e.kind, Kind::Mob(m) if m.health <= 0.0 && m.dying == 0)) {
        let (id, max) = (e.body.id, e.mob().map_or(1.0, |m| m.max));
        crate::survival::set_health(s, id, max.min(0.1));
        crate::survival::kill(s, id);
    }
    true
}
fn save_mob(b: &Body, m: &Mob, n: &mut Nbt) {
    n.set("Health", m.health);
    n.set("PersistenceRequired", m.persistent);
    crate::playerdata::write_living(&b.living, n);
    match &m.name {
        Some(name) => n.set("CustomName", name.to_nbt()),
        None => remove(n, "CustomName"),
    }
    let worn = b.equipment.iter().chain(&b.gear).zip(SLOTS).filter(|i| !i.0.is_empty());
    let worn: Vec<_> = worn.map(|(i, slot)| (slot.to_owned(), i.to_nbt())).collect();
    remove(n, "equipment");
    if !worn.is_empty() {
        n.set("equipment", Nbt::Compound(worn));
    }
    let is = |class: &str| b.ty().supers.contains(&class);
    if is("AgeableMob") {
        n.set("Age", m.age);
        n.set("InLove", m.love);
    }
    if m.small {
        n.set("IsBaby", true);
    }
    if is("TamableAnimal") || is("AbstractHorse") {
        n.set("Sitting", m.sitting);
        n.set("Tame", m.tame);
        n.set("Temper", m.temper);
        if let Some(o) = m.owner {
            n.set("Owner", from_uuid(o));
        }
    }
    crate::stats::save_attributes(b, n);
    if let Some((list, _)) = variant_registry(b.kind) {
        n.set("variant", format!("minecraft:{}", name_of(list, m.look.variant as u16)));
    }
    if let Some((list, _)) = voice_registry(b.kind) {
        n.set("sound_variant", format!("minecraft:{}", name_of(list, m.look.voice as u16)));
    }
    match variant(b.kind) {
        Variant::Number(key) => n.set(key, m.look.variant),
        Variant::Word(key, names) => n.set(key, names[(m.look.variant as usize).min(names.len() - 1)]),
        Variant::None => {}
    }
    match b.kind {
        e::SHEEP => {
            n.set("Color", m.look.color as i8);
            n.set("Sheared", m.look.sheared);
        }
        e::SNOW_GOLEM => n.set("Pumpkin", !m.look.sheared),
        e::WOLF | e::CAT => n.set("CollarColor", m.look.color as i8),
        // vanilla counts from zero
        e::SLIME | e::MAGMA_CUBE | e::SULFUR_CUBE => n.set("Size", m.look.size - 1),
        e::PHANTOM => n.set("size", m.look.size),
        e::CHICKEN => n.set("EggLayTime", m.egg),
        e::CREEPER => {
            n.set("powered", m.powered);
            n.set("ignited", m.ignited);
        }
        e::ZOMBIE_VILLAGER => {
            n.set("ConversionTime", m.cure.map_or(-1, |c| c.0));
            match m.cure.and_then(|c| c.1) {
                Some(by) => n.set("ConversionPlayer", from_uuid(by)),
                None => n.remove("ConversionPlayer"),
            }
        }
        _ => {}
    }
    if let Some(b) = &m.boss {
        b.save(n);
    }
    if let Some(v) = &m.villager {
        let data = compound! {
            "type" => format!("minecraft:{}", name_of("villager_type", v.home)),
            "profession" => format!("minecraft:{}", name_of("villager_profession", v.profession)),
            "level" => v.level,
        };
        n.set("VillagerData", data);
        n.set("Xp", v.xp);
        n.set("LastRestock", v.restocked as i64);
        v.life.save(b, n);
        if !v.offers.is_empty() {
            n.set("Offers", compound! { "Recipes" => v.offers.iter().map(Offer::to_nbt).collect::<Vec<_>>() });
        }
    }
}

fn load_mob(b: &mut Body, m: &mut Mob, n: &Nbt) {
    if n.get("active_effects").is_some() || !b.living.effects.is_empty() || n.get("Fire").is_some() {
        crate::playerdata::read_living(&mut b.living, n);
        crate::effects::show(b);
    }
    m.persistent = flag(n, "PersistenceRequired");
    m.name = n.get("CustomName").map(interact::text);
    if let Some(gear) = n.get("equipment") {
        for (i, slot) in SLOTS.iter().enumerate() {
            let item = gear.get(slot).map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            if i < 6 { b.equipment[i] = item } else { b.gear[i - 6] = item }
        }
    }
    let int = |k: &str| n.i64(k).map(|v| v as i32);
    if b.ty().supers.contains(&"AgeableMob") {
        m.age = int("Age").unwrap_or(0);
    }
    m.love = int("InLove").unwrap_or(0);
    m.small = flag(n, "IsBaby");
    m.owner = n.get("Owner").and_then(uuid);
    m.tame = flag(n, "Tame") || m.owner.is_some() && !b.ty().supers.contains(&"AbstractHorse");
    m.sitting = flag(n, "Sitting");
    m.temper = int("Temper").unwrap_or(0);
    m.egg = int("EggLayTime").unwrap_or(m.egg);
    m.powered = flag(n, "powered");
    m.ignited = flag(n, "ignited");
    m.cure = int("ConversionTime").filter(|t| *t >= 0).map(|t| (t, n.get("ConversionPlayer").and_then(uuid)));
    crate::stats::load_attributes(b, n);
    let entry = |list: &str, key: &str| n.str(key).and_then(|v| id_of(list, v)).map(|v| v as i32);
    if let Some(v) = variant_registry(b.kind).and_then(|(list, _)| entry(list, "variant")) {
        m.look.variant = v;
    }
    if let Some(v) = voice_registry(b.kind).and_then(|(list, _)| entry(list, "sound_variant")) {
        m.look.voice = v;
    }
    let read = match variant(b.kind) {
        Variant::Number(key) => int(key),
        Variant::Word(key, names) => n.str(key).and_then(|v| names.iter().position(|o| *o == strip_ns(v))).map(|v| v as i32),
        Variant::None => None,
    };
    m.look.variant = read.unwrap_or(m.look.variant);
    m.look.color = int("Color").or(int("CollarColor")).map_or(m.look.color, |c| c as u8 & 15);
    m.look.sheared = flag(n, "Sheared") || n.i64("Pumpkin") == Some(0);
    m.look.size = int("Size").map(|s| s.clamp(0, 126) + 1).or(int("size")).unwrap_or(m.look.size);
    if let (Some(v), Some(data)) = (&mut m.villager, n.get("VillagerData")) {
        let id = |list: &str, key: &str| data.str(key).and_then(|v| id_of(list, v)).unwrap_or(0);
        **v = Villager {
            home: id("villager_type", "type"),
            profession: id("villager_profession", "profession"),
            level: data.i64("level").unwrap_or(1).clamp(1, 5) as i32,
            xp: int("Xp").unwrap_or(0),
            offers: vec![],
            restocked: n.i64("LastRestock").unwrap_or(0).max(0) as u64,
            life: super::village::Life::load(b.dim, n),
        };
    }
    if let (Some(v), Some(o)) = (&mut m.villager, n.get("Offers").and_then(|o| o.get("Recipes"))) {
        v.offers = o.as_list().iter().filter_map(Offer::from_nbt).collect();
    }
    looks::resize(b, m);
    match b.kind {
        e::ARMOR_STAND => crate::devices::stand::load(b),
        e::CREAKING => crate::devices::heart::show_home(b),
        e::COPPER_GOLEM => crate::devices::golem::show_age(b),
        e::BEE => b.meta.set_bit(md::BEE_DATA_FLAGS_ID, 3, flag(n, "HasNectar")),
        _ => {}
    }
    if let Some(b) = &mut m.boss {
        b.load(n);
    }
    m.health = n.f64("Health").map_or(m.max, |h| (h as f32).min(m.max));
}

/// Creates an entity from vanilla NBT, for loading chunks and commands like `/summon`. Mobs without `Health` get the usual
/// random looks and equipment first. Kinds we can't run still appear and keep their data. `None` if it is no entity.
pub fn spawn_nbt(s: &mut Server, dim: Dim, n: &Nbt) -> Option<EntityId> {
    let kind = id_of("entity_type", strip_ns(n.str("id")?)).filter(|k| *k != e::PLAYER)?;
    let pos = position(n)?;
    let mut b = Body::new(kind, dim, pos);
    b.nbt = n.clone();
    b.vel = motion(n);
    if let [yaw, pitch] = numbers(n, "Rotation")[..] {
        (b.yaw, b.head_yaw, b.pitch) = (yaw as f32, yaw as f32, pitch as f32);
    }
    b.on_ground = flag(n, "OnGround");
    b.fall_distance = n.f64("fall_distance").unwrap_or(0.0);
    b.portal.cooldown = n.i64("PortalCooldown").unwrap_or(0).clamp(0, 300) as i32;
    // copies of an entity (summoned from the same data) must not share its identity
    let taken = |id: &Uuid| s.worlds.iter().any(|w| w.entities.values().any(|e| e.body.uuid == *id && !e.removed));
    if let Some(id) = n.get("UUID").and_then(uuid).filter(|id| !taken(id)) {
        b.uuid = id;
    }
    let kind = match kind {
        e::ITEM => {
            let item = n.get("Item").map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            if item.is_empty() {
                return None;
            }
            b.age = n.i64("Age").unwrap_or(0).clamp(0, 6000) as u32;
            b.meta.set(md::ITEM_ENTITY_DATA_ITEM, |p| p.item(&item));
            let credit = n.i64("Age").unwrap_or(0).min(0) as i32;
            Kind::Item(ItemEntity { item, delay: n.i64("PickupDelay").unwrap_or(0).max(0) as u32, credit, thrower: None })
        }
        e::EXPERIENCE_ORB => {
            let value = n.i64("Value").unwrap_or(1) as i32;
            b.age = n.i64("Age").unwrap_or(0).clamp(0, 6000) as u32;
            b.meta.set(md::EXPERIENCE_ORB_DATA_VALUE, |p| p.varint(value));
            Kind::Xp { value, count: n.i64("Count").unwrap_or(1).max(1) as i32 }
        }
        k if crate::devices::hanging::is_hanging(k) => Kind::Hanging(Box::new(crate::devices::hanging::Hanging::load(&mut b, n))),
        e::END_CRYSTAL => Kind::Crystal(crate::bosses::crystal::Crystal::load(&mut b, n)),
        k if vehicle::is_vehicle(k) => Kind::Vehicle(Vehicle::default()),
        k => match Mob::new(k) {
            Some(mut m) => {
                let p = b.block_pos();
                let biome = s.world(dim).chunk_at(p).map_or(gourd_data::biome::PLAINS, |c| c.biome(p.0, p.1, p.2));
                looks::randomize(&mut b, &mut m, biome, s.difficulty());
                if n.get("Health").is_some() {
                    // everything random is in the data
                    (b.equipment, m.small, m.age) = (Default::default(), false, 0);
                    b.attributes.clear();
                }
                load_mob(&mut b, &mut m, n);
                looks::sync(&mut b, &mut m);
                Kind::Mob(Box::new(m))
            }
            None => bring_to_life(&mut b, |id| s.players.values().find(|p| p.profile.uuid == id).map(|p| p.body.id)),
        },
    };
    show(&mut b);
    let id = s.spawn(b, kind);
    crate::devices::leash::loaded(s, dim, id);
    // passengers are entities of their own from now on, except those we can't make
    let (mut riders, mut unknown) = (vec![], vec![]);
    for p in n.get("Passengers").map_or(&[][..], Nbt::as_list) {
        let mut there = p.clone();
        if there.get("Pos").is_none() {
            // commands leave it out
            there.set("Pos", pos.map(Nbt::Double).to_vec());
        }
        match spawn_nbt(s, dim, &there) {
            Some(p) => riders.push(p),
            None => unknown.push(p.clone()),
        }
    }
    if let Some(b) = s.body_mut(id) {
        remove(&mut b.nbt, "Passengers");
        if !unknown.is_empty() {
            b.nbt.set("Passengers", unknown);
        }
    }
    for p in riders {
        super::mount(s, p, id);
    }
    Some(id)
}

/// Lit TNT, falling blocks and projectiles. Everything else is only data to us.
fn bring_to_life(b: &mut Body, player: impl Fn(Uuid) -> Option<EntityId>) -> Kind {
    match b.kind {
        e::TNT => {
            let fuse = b.nbt.i64("fuse").unwrap_or(80) as i32;
            let state = b.nbt.get("block_state").and_then(crate::commands::args::state).unwrap_or(gourd_data::state::TNT);
            b.meta.set(md::PRIMED_TNT_DATA_FUSE_ID, |m| m.varint(fuse));
            b.meta.set(md::PRIMED_TNT_DATA_BLOCK_STATE_ID, |m| m.varint(state as i32));
            Kind::Tnt { fuse, owner: None }
        }
        e::FALLING_BLOCK => {
            let state = match b.nbt.get("BlockState") {
                None => gourd_data::state::SAND,
                Some(n) => match crate::commands::args::state(n) {
                    Some(s) => s,
                    None => return Kind::Other,
                },
            };
            let p = b.block_pos();
            b.data = state as i32;
            b.meta.set(md::FALLING_BLOCK_ENTITY_DATA_START_POS, |m| m.pos(p));
            let hurts = if flag(&b.nbt, "HurtEntities") { b.nbt.f64("FallHurtAmount").unwrap_or(0.0) as f32 } else { 0.0 };
            let most = b.nbt.f64("FallHurtMax").unwrap_or(40.0) as f32;
            Kind::Falling(crate::blocks::falling::FallingBlock { state, age: b.nbt.i64("Time").unwrap_or(0).max(0) as u32, damage: (hurts, most) })
        }
        _ => match crate::projectile::from_nbt(b) {
            Some(mut p) => {
                p.owner = b.nbt.get("Owner").and_then(uuid).and_then(player);
                b.data = p.owner.unwrap_or(0);
                Kind::Projectile(Box::new(p))
            }
            None => Kind::Other,
        },
    }
}

/// The entity at the bottom of a stack of riders, if it is something that gets saved with a chunk.
fn root<'a>(w: &'a World, mut e: &'a Entity) -> &'a Entity {
    while let Some(v) = e.body.vehicle.and_then(|v| w.entities.get(&v)) {
        e = v;
    }
    e
}
fn save_with_riders(w: &World, e: &Entity) -> Option<Nbt> {
    let mut n = save(e)?;
    let mut riders = n.get("Passengers").map_or(vec![], |l| l.as_list().to_vec());
    riders.extend(e.body.passengers.iter().filter_map(|p| save_with_riders(w, w.entities.get(p)?)));
    if !riders.is_empty() {
        n.set("Passengers", riders);
    }
    Some(n)
}

impl Server {
    /// Creates the entities saved with a chunk.
    pub fn load_entities(&mut self, dim: Dim, pos: ChunkPos, list: Vec<Nbt>) {
        let there: HashSet<Uuid> = match list.is_empty() {
            true => return,
            false => self.worlds.iter().flat_map(|w| w.entities.values()).filter(|e| !e.removed).map(|e| e.body.uuid).collect(),
        };
        fn twice(n: &Nbt, there: &HashSet<Uuid>) -> bool {
            n.get("UUID").and_then(uuid).is_some_and(|id| there.contains(&id))
                || n.get("Passengers").is_some_and(|p| p.as_list().iter().any(|p| twice(p, there)))
        }
        for n in list {
            // after a crash it can be in the chunk it left and in the one it went to
            if twice(&n, &there) {
                tracing::warn!("not loading {} in chunk {pos:?} again, it is somewhere else", n.str("id").unwrap_or("an entity"));
                continue;
            }
            if spawn_nbt(self, dim, &n).is_none() && n.str("id").is_some() {
                self.world_mut(dim).unknown_entities.entry(pos).or_default().push(n);
            }
        }
    }
    /// Vanilla NBT of everything that is saved with a chunk, passengers inside their vehicles. Changes nothing.
    pub fn chunk_entities(&self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        let w = self.world(dim);
        let here = w.entities.values().filter(|e| e.body.chunk() == pos && std::ptr::eq(root(w, e), *e));
        here.filter_map(|e| {
            // whatever is wrong with one, the others are saved
            let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| save_with_riders(w, e)));
            saved.unwrap_or_else(|_| {
                tracing::error!("{} at {:.1?} can't be saved, please report this", e.body.ty().name, e.body.pos);
                None
            })
        })
        .chain(w.unknown_entities.get(&pos).into_iter().flatten().cloned())
        .collect()
    }
    /// Removes the entities of a chunk that is about to be unloaded and returns them for saving.
    pub fn unload_entities(&mut self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        let out = self.chunk_entities(dim, pos);
        let w = self.world_mut(dim);
        // riders go with their vehicle even if they sit across the border
        let gone: Vec<EntityId> = w.entities.values().filter(|e| root(w, e).body.chunk() == pos).map(|e| e.body.id).collect();
        for id in gone {
            if let Some(e) = w.entities.get_mut(&id) {
                e.removed = true;
            }
        }
        w.unknown_entities.remove(&pos);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reload(n: &Nbt) -> Nbt {
        Nbt::read_file(&n.write_file()).unwrap()
    }

    #[test]
    fn mobs_survive_saving() {
        let (mut c, mut k) = (Body::new(e::HORSE, Dim::Overworld, [0.0; 3]), Mob::new(e::HORSE).unwrap());
        let mut b = Body::new(e::HORSE, Dim::Overworld, [1.5, 64.0, -3.5]);
        let mut m = Mob::new(e::HORSE).unwrap();
        looks::randomize(&mut b, &mut m, gourd_data::biome::PLAINS, 2);
        k.look.color = m.look.color; // horses have none
        (m.tame, m.owner, m.age, m.health) = (true, Some(Uuid::new_v4()), -500, 7.0);
        m.name = Some(gourd_protocol::Text::plain("Bella"));
        b.gear[1] = ItemStack::new(gourd_data::item::SADDLE, 1);
        let saved = reload(&save(&Entity { body: b.clone(), kind: Kind::Mob(Box::new(m.clone())), removed: false }).unwrap());
        load_mob(&mut c, &mut k, &saved);
        assert_eq!((k.tame, k.owner, k.age, k.health, k.max, &k.look), (m.tame, m.owner, m.age, m.health, m.max, &m.look));
        assert_eq!((c.gear, c.attributes, k.name.unwrap().to_plain()), (b.gear, b.attributes, "Bella".into()));
        assert_eq!(uuid(saved.get("UUID").unwrap()), Some(b.uuid));
    }
}
