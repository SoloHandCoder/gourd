//! Numbers behind living things and their gear: attributes, enchantments and durability.
use crate::entity::{Body, EntityId};
use crate::inventory::OFFHAND;
use crate::progress::{Facts, Stat};
use crate::server::Server;
use gourd_data::{ITEM_COMPONENTS, component, enchantment, id_of, in_tag, registry, strip_ns};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, compound};
use serde_json::Value;
use std::sync::LazyLock;

/// Combat and status state of players and mobs alike. Health lives in `Vitals` and `Mob`.
#[derive(Clone, Debug)]
pub struct Living {
    pub effects: Vec<crate::effects::Effect>,
    /// Extra hearts taken before health.
    pub absorption: f32,
    /// Ticks left of the 20 tick cooldown after being hurt, and the damage that started it.
    pub hurt_time: i32,
    pub last_hurt: f32,
    /// Ticks left on fire. Works for every entity.
    pub fire: i32,
    /// Ticks of breath left, 300 when full.
    pub air: i32,
    /// Progress to being frozen, 140 is fully frozen.
    pub frozen: i32,
    /// Who hurt this entity last and at which `Body::age`, for kill credit.
    pub last_attacker: Option<(EntityId, u32)>,
    /// Modifiers given by commands.
    pub modifiers: Vec<Modifier>,
}
impl Default for Living {
    fn default() -> Self {
        Self { effects: vec![], absorption: 0.0, hurt_time: 0, last_hurt: 0.0, fire: 0, air: 300, frozen: 0, last_attacker: None, modifiers: vec![] }
    }
}

/// One change to an attribute, as sent to clients.
#[derive(Clone, Debug, PartialEq)]
pub struct Modifier {
    pub attribute: u16,
    pub id: String,
    pub amount: f64,
    /// 0 add, 1 add a share of the base, 2 multiply the total
    pub op: u8,
}
fn op(name: &str) -> u8 {
    match strip_ns(name) {
        "add_multiplied_base" => 1,
        "add_multiplied_total" => 2,
        _ => 0,
    }
}
/// Does an equipment index (see [`Body::equipment`]) belong to a slot name from the data files?
fn slot_matches(slot: &str, index: usize) -> bool {
    match slot {
        "any" => true,
        "hand" => index < 2,
        "armor" => index >= 2,
        _ => ["mainhand", "offhand", "feet", "legs", "chest", "head"].get(index) == Some(&slot),
    }
}
/// Equipment index of an `equippable` slot name.
pub fn slot_index(slot: &str) -> Option<usize> {
    ["mainhand", "offhand", "feet", "legs", "chest", "head"].iter().position(|s| *s == slot)
}

/// A default component of an item, `Value::Null` when it has none.
pub fn component(item: &ItemStack, name: &str) -> &'static Value {
    &ITEM_COMPONENTS[item.name()][name]
}

/// Modifiers of every item by id, with the slots they work in.
static ITEM_MODIFIERS: LazyLock<Vec<Vec<(&'static str, Modifier)>>> = LazyLock::new(|| {
    let read = |v: &'static Value| {
        let modifier = Modifier {
            attribute: id_of("attribute", v["type"].as_str()?)?,
            id: v["id"].as_str()?.to_owned(),
            amount: v["amount"].as_f64()?,
            op: op(v["operation"].as_str()?),
        };
        Some((v["slot"].as_str().unwrap_or("any"), modifier))
    };
    let list = |n: &&str| ITEM_COMPONENTS[*n]["attribute_modifiers"].as_array().map_or(vec![], |a| a.iter().filter_map(read).collect());
    registry("item").iter().map(list).collect()
});

struct Enchantment {
    slots: Vec<&'static str>,
    attributes: Vec<(u16, &'static str, &'static Value, u8)>,
    effects: &'static Value,
}
static ENCHANTMENTS: LazyLock<Vec<Enchantment>> = LazyLock::new(|| {
    let read = |n: &&str| {
        let e = &gourd_data::ENCHANTMENTS[*n];
        let attribute =
            |a: &'static Value| Some((id_of("attribute", a["attribute"].as_str()?)?, a["id"].as_str()?, &a["amount"], op(a["operation"].as_str()?)));
        Enchantment {
            slots: e["slots"].as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
            attributes: e["effects"]["minecraft:attributes"].as_array().into_iter().flatten().filter_map(attribute).collect(),
            effects: &e["effects"],
        }
    };
    registry("enchantment").iter().map(read).collect()
});

/// Enchantment ids and levels of an item.
pub fn enchantments(item: &ItemStack) -> Vec<(u16, i32)> {
    let read = |b: &[u8]| -> anyhow::Result<Vec<(u16, i32)>> {
        let mut r = Reader::new(b);
        let n = r.len(256)?;
        (0..n).map(|_| Ok((r.varint()? as u16, r.varint()?))).collect()
    };
    item.component(component::ENCHANTMENTS).and_then(|b| read(b).ok()).unwrap_or_default()
}
pub fn set_enchantments(item: &mut ItemStack, list: &[(u16, i32)]) {
    item.set_component(component::ENCHANTMENTS, Packet::raw().list(list.iter(), |p, (e, l)| p.varint(*e as i32).varint(*l)));
}
/// Level of one enchantment on an item, 0 without it.
pub fn enchant(item: &ItemStack, enchantment: u16) -> i32 {
    enchantments(item).iter().find(|e| e.0 == enchantment).map_or(0, |e| e.1)
}
/// Highest level of an enchantment on worn armour.
pub fn armor_enchant(b: &Body, enchantment: u16) -> i32 {
    b.equipment[2..].iter().map(|i| enchant(i, enchantment)).max().unwrap_or(0)
}

/// Evaluates a level-based value from the enchantment data.
pub fn level_value(v: &Value, level: i32) -> f64 {
    if let Some(n) = v.as_f64() {
        return n;
    }
    let l = level as f64;
    let num = |k: &str| v[k].as_f64().unwrap_or(0.0);
    match strip_ns(v["type"].as_str().unwrap_or("")) {
        "linear" => num("base") + num("per_level_above_first") * (l - 1.0),
        "levels_squared" => l * l + num("added"),
        "fraction" => level_value(&v["numerator"], level) / level_value(&v["denominator"], level),
        "clamped" => level_value(&v["value"], level).clamp(num("min"), num("max")),
        "lookup" => v["values"].get((level - 1).max(0) as usize).map_or_else(|| level_value(&v["fallback"], level), |x| x.as_f64().unwrap_or(0.0)),
        _ => 0.0,
    }
}
/// What an enchantment effect is applied to; decides which conditional ones (Smite, Fire Protection...) count.
#[derive(Clone, Copy, Default)]
pub struct Hit {
    pub damage_type: Option<u16>,
    pub target: Option<u16>,
    pub direct: Option<u16>,
}
/// Adds up the additive enchantment effects `key` (`damage`, `damage_protection`, `knockback`...) of an item in a slot.
pub fn enchant_bonus(item: &ItemStack, slot: usize, key: &str, hit: Hit) -> f64 {
    let mut sum = 0.0;
    for (e, level) in enchantments(item) {
        let Some(e) = ENCHANTMENTS.get(e as usize).filter(|e| e.slots.iter().any(|s| slot_matches(s, slot))) else { continue };
        for part in e.effects[&format!("minecraft:{key}")].as_array().into_iter().flatten() {
            if requirements(&part["requirements"], hit) {
                sum += level_value(&part["effect"]["value"], level);
            }
        }
    }
    sum
}
/// Does something worn protect from this kind of damage altogether? Frost Walker does from hot ground.
pub fn immune(b: &Body, damage_type: u16) -> bool {
    let hit = Hit { damage_type: Some(damage_type), ..Default::default() };
    b.equipment.iter().enumerate().any(|(slot, item)| {
        let working = enchantments(item).into_iter().filter_map(|(e, _)| ENCHANTMENTS.get(e as usize));
        let working = working.filter(|e| e.slots.iter().any(|s| slot_matches(s, slot)));
        working.flat_map(|e| e.effects["minecraft:damage_immunity"].as_array().into_iter().flatten()).any(|p| requirements(&p["requirements"], hit))
    })
}
fn requirements(r: &Value, hit: Hit) -> bool {
    if r.is_null() {
        return true;
    }
    match strip_ns(r["type"].as_str().unwrap_or("")) {
        "damage_source_properties" => r["predicate"]["tags"].as_array().into_iter().flatten().all(|t| {
            let has = hit.damage_type.is_some_and(|d| in_tag("damage_type", t["id"].as_str().unwrap_or(""), d));
            has == t["expected"].as_bool().unwrap_or(true)
        }),
        "entity_properties" => {
            let who = if r["entity"] == "this" { hit.target } else { hit.direct };
            let want = r["predicate"]["minecraft:entity_type"].as_str().unwrap_or("");
            who.is_some_and(|k| if want.starts_with('#') { in_tag("entity_type", want, k) } else { id_of("entity_type", want) == Some(k) })
        }
        _ => false,
    }
}

/// What an item changes in an equipment slot: its own list if it has one, else what its kind always does.
fn item_modifiers(item: &ItemStack, index: usize) -> Vec<Modifier> {
    if let Some(wire) = item.component(component::ATTRIBUTE_MODIFIERS) {
        let read = |n: &Nbt| {
            let id = n.str("id")?;
            Some(Modifier {
                attribute: id_of("attribute", n.str("type")?)?,
                id: if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") },
                amount: n.f64("amount")?,
                op: op(n.str("operation")?),
            })
        };
        let all = gourd_protocol::component::to_nbt(component::ATTRIBUTE_MODIFIERS, wire);
        let here = |n: &&Nbt| slot_matches(n.str("slot").unwrap_or("any"), index);
        return all.iter().flat_map(Nbt::as_list).filter(here).filter_map(read).collect();
    }
    if item.components.removed.contains(&component::ATTRIBUTE_MODIFIERS) {
        return vec![];
    }
    let own = ITEM_MODIFIERS.get(item.id as usize).into_iter().flatten();
    own.filter(|(slot, _)| slot_matches(slot, index)).map(|(_, m)| m.clone()).collect()
}

/// Everything that currently changes attributes: gear, its enchantments and status effects.
pub fn modifiers(b: &Body) -> Vec<Modifier> {
    let mut out = vec![];
    for (i, item) in b.equipment.iter().enumerate().filter(|(_, i)| !i.is_empty()) {
        for m in item_modifiers(item, i) {
            // of two with the same name only the last one counts
            out.retain(|o: &Modifier| (o.attribute, &o.id) != (m.attribute, &m.id));
            out.push(m);
        }
        for (e, level) in enchantments(item) {
            let Some(e) = ENCHANTMENTS.get(e as usize).filter(|e| e.slots.iter().any(|s| slot_matches(s, i))) else { continue };
            for (attribute, id, amount, op) in &e.attributes {
                out.push(Modifier { attribute: *attribute, id: format!("{id}/{i}"), amount: level_value(amount, level), op: *op });
            }
        }
    }
    out.extend(b.living.effects.iter().filter_map(|e| e.modifier()));
    out.extend(b.living.modifiers.iter().cloned());
    out
}
/// Tells clients about some attributes, for others than the player itself.
pub fn packet(b: &Body, which: &[u16]) -> Packet {
    let all = modifiers(b);
    let mut which: Vec<u16> = which.to_vec();
    which.sort();
    which.dedup();
    Packet::new(gourd_data::packet::play_s2c::UPDATE_ATTRIBUTES).varint(b.id).list(which.iter(), |k, a| {
        let own: Vec<&Modifier> = all.iter().filter(|m| m.attribute == *a).collect();
        k.varint(*a as i32).f64(base(b, *a)).list(own.iter(), |k, m| k.string(&m.id).f64(m.amount).varint(m.op as i32))
    })
}
/// Names of the operations of modifiers, by number.
pub const OPERATIONS: [&str; 3] = ["add_value", "add_multiplied_base", "add_multiplied_total"];
/// The `attributes` list of vanilla: bases that were changed and lasting modifiers. Keeps what else is in `n`.
pub fn save_attributes(b: &Body, n: &mut Nbt) {
    let mut list: Vec<Nbt> = n.get("attributes").map_or(vec![], |l| l.as_list().to_vec());
    list.iter_mut().for_each(|a| a.remove("modifiers"));
    let entry = |list: &mut Vec<Nbt>, name: &str| {
        list.iter().position(|a| a.str("id").is_some_and(|id| strip_ns(id) == name)).unwrap_or_else(|| {
            list.push(compound! { "id" => format!("minecraft:{name}"), "base" => b.attribute(name) });
            list.len() - 1
        })
    };
    for (k, v) in &b.attributes {
        let i = entry(&mut list, k);
        list[i].set("base", *v);
    }
    // vanilla doesn't work out again what effects do
    let effects = b.living.effects.iter().filter_map(|e| e.modifier());
    let effects = effects.filter(|m| b.ty().attributes.contains_key(gourd_data::name_of("attribute", m.attribute)));
    for m in b.living.modifiers.iter().cloned().chain(effects) {
        let i = entry(&mut list, gourd_data::name_of("attribute", m.attribute));
        let mut all = list[i].get("modifiers").map_or(vec![], |l| l.as_list().to_vec());
        all.push(compound! { "id" => m.id.as_str(), "amount" => m.amount, "operation" => OPERATIONS[m.op.min(2) as usize] });
        list[i].set("modifiers", all);
    }
    if list.is_empty() { n.remove("attributes") } else { n.set("attributes", list) }
}
pub fn load_attributes(b: &mut Body, n: &Nbt) {
    b.living.modifiers.clear();
    for a in n.get("attributes").map_or(&[][..], Nbt::as_list) {
        let Some((k, _)) = a.str("id").and_then(|k| b.ty().attributes.get_key_value(strip_ns(k))) else { continue };
        if let Some(v) = a.f64("base").filter(|v| b.ty().attributes[k] != *v) {
            b.attributes.insert(k, v);
        }
        let Some(attribute) = id_of("attribute", k) else { continue };
        for m in a.get("modifiers").map_or(&[][..], Nbt::as_list) {
            let (Some(id), Some(amount), Some(op)) = (m.str("id"), m.f64("amount"), m.str("operation").map(op)) else { continue };
            // those of items and the like are worked out again
            if !ITEM_MODIFIERS.iter().flatten().any(|(_, m)| m.id == id) && !id.contains("effect.") {
                b.living.modifiers.push(Modifier { attribute, id: id.to_owned(), amount, op });
            }
        }
    }
}
/// Current value of an attribute (`gourd_data::attribute` id) with all modifiers.
pub fn attribute(b: &Body, attribute: u16) -> f64 {
    value(b, attribute, &modifiers(b))
}
/// Unmodified value of an attribute.
pub fn base(b: &Body, attribute: u16) -> f64 {
    b.attribute(gourd_data::name_of("attribute", attribute))
}
/// Lowest and highest value an attribute can get, whatever changes it.
fn limits(attribute: u16) -> (f64, f64) {
    match gourd_data::name_of("attribute", attribute) {
        "luck" | "safe_fall_distance" => (-1024.0, 1024.0),
        "knockback_resistance" => (-2.0, 1.0),
        "gravity" => (-1.0, 1.0),
        "bounciness"
        | "explosion_knockback_resistance"
        | "movement_efficiency"
        | "sneaking_speed"
        | "spawn_reinforcements"
        | "sweeping_damage_ratio"
        | "water_movement_efficiency" => (0.0, 1.0),
        "attack_knockback" => (0.0, 5.0),
        "step_height" => (0.0, 10.0),
        "armor_toughness" | "submerged_mining_speed" => (0.0, 20.0),
        "armor" => (0.0, 30.0),
        "camera_distance" | "jump_strength" => (0.0, 32.0),
        "block_interaction_range" | "entity_interaction_range" => (0.0, 64.0),
        "fall_damage_multiplier" => (0.0, 100.0),
        "below_name_distance" | "name_tag_distance" => (0.0, 512.0),
        "attack_speed" | "block_break_speed" | "burning_time" | "flying_speed" | "mining_efficiency" | "movement_speed" | "oxygen_bonus" => {
            (0.0, 1024.0)
        }
        "air_drag_modifier" | "attack_damage" | "follow_range" | "friction_modifier" | "max_absorption" | "tempt_range" => (0.0, 2048.0),
        "waypoint_receive_range" | "waypoint_transmit_range" => (0.0, 60000000.0),
        "scale" => (0.0625, 16.0),
        "max_health" => (1.0, 1024.0),
        _ => (f64::MIN, f64::MAX),
    }
}
/// Same as [`attribute`], for several attributes with one list of modifiers.
pub fn value(b: &Body, attribute: u16, all: &[Modifier]) -> f64 {
    let of = |op: u8| all.iter().filter(move |m| m.attribute == attribute && m.op == op).map(|m| m.amount);
    let base = base(b, attribute) + of(0).sum::<f64>();
    let v = (base + base * of(1).sum::<f64>()) * of(2).map(|a| 1.0 + a).product::<f64>();
    let (min, max) = limits(attribute);
    if v.is_nan() { min } else { v.clamp(min, max) }
}
pub fn max_health(b: &Body) -> f32 {
    attribute(b, gourd_data::attribute::MAX_HEALTH).max(1.0) as f32
}

pub fn max_damage(item: &ItemStack) -> i32 {
    item.varint_component(component::MAX_DAMAGE).unwrap_or(component(item, "max_damage").as_i64().unwrap_or(0) as i32)
}
/// Uses up durability, respecting Unbreaking. True if the item broke (and is now empty).
pub fn wear(item: &mut ItemStack, amount: i32) -> bool {
    let max = max_damage(item);
    if max == 0 || item.is_empty() || item.component(component::UNBREAKABLE).is_some() {
        return false;
    }
    let level = enchant(item, enchantment::UNBREAKING) as f64;
    let ignore = if in_tag("item", "enchantable/armor", item.id) { 2.0 * level / (5.0 + 5.0 * level) } else { level / (level + 1.0) };
    // no need to count further than it lasts: the amount can be anything
    let left = max.saturating_sub(item.damage()).max(0);
    let used = (0..amount).filter(|_| level == 0.0 || rand::random::<f64>() >= ignore).take(left as usize).count() as i32;
    if used < left {
        item.set_damage(item.damage() + used);
        return false;
    }
    item.take(1);
    true
}

impl Server {
    /// Wears out what an entity has in an equipment slot (0 main hand, 1 off hand, 2-5 feet to head).
    pub fn wear_equipment(&mut self, id: EntityId, slot: usize, amount: i32) {
        let mut worn = ItemStack::EMPTY;
        let broke = if let Some(p) = self.players.get_mut(&id) {
            if p.creative() {
                return;
            }
            let at = [p.inventory.hand_slot(0), OFFHAND, 8, 7, 6, 5][slot];
            let mut item = p.inventory.slots[at].clone();
            let broke = wear(&mut item, amount);
            worn.clone_from(&p.inventory.slots[at]);
            let left = max_damage(&item) - item.damage();
            if item != p.inventory.slots[at] {
                self.set_slot(id, at, item);
                let left = if broke { 0 } else { left as i64 };
                crate::progress::trigger(self, id, "item_durability_changed", Facts { item: Some(&worn), number: left, ..Default::default() });
            }
            broke
        } else {
            self.body_mut(id).is_some_and(|b| wear(&mut b.equipment[slot], amount))
        };
        if broke {
            crate::progress::award(self, id, Stat::new(crate::progress::Kind::Broken, worn.id), 1);
            self.entity_event(id, [47, 48, 52, 51, 50, 49][slot]);
            if !worn.is_empty() {
                crate::plugins::hooks::tool_break(self, id, &worn);
            }
        }
    }
    /// Plays a client-side animation or sound tied to an entity: 3 death, 35 totem, 47-52 broken equipment...
    pub fn entity_event(&self, id: EntityId, event: u8) {
        self.send_watchers(id, Packet::new(gourd_data::packet::play_s2c::ENTITY_EVENT).i32(id).u8(event), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{attribute as attr, damage_type, entity, item};
    use gourd_world::Dim;
    use serde_json::json;

    #[test]
    fn items_with_their_own_modifiers() {
        let with = |list: Value| {
            let mut i = ItemStack::new(item::DIAMOND_SWORD, 1);
            let wire = gourd_protocol::component::from_nbt(component::ATTRIBUTE_MODIFIERS, &Nbt::from_json(&list)).unwrap();
            i.components.added.push((component::ATTRIBUTE_MODIFIERS, wire));
            i
        };
        let mut b = Body::new(entity::PLAYER, Dim::Overworld, [0.0; 3]);
        b.equipment[0] = with(json!([
            { "type": "attack_damage", "id": "a:x", "amount": 4.0, "operation": "add_value", "slot": "mainhand" },
            { "type": "max_health", "id": "a:y", "amount": 10.0, "operation": "add_value" },
            { "type": "armor", "id": "a:z", "amount": 3.0, "operation": "add_value", "slot": "head" }
        ]));
        // instead of what the sword usually does
        assert_eq!((attribute(&b, attr::ATTACK_DAMAGE), attribute(&b, attr::ATTACK_SPEED)), (5.0, 4.0));
        assert_eq!((max_health(&b), attribute(&b, attr::ARMOR)), (30.0, 0.0));
        // the same one in the other hand doesn't count twice
        b.equipment[1] = b.equipment[0].clone();
        assert_eq!(max_health(&b), 30.0);
        // no more than the game allows, whatever a client makes up
        for (amount, health) in [(1e300, 1024.0), (-1e300, 1.0)] {
            b.equipment[1] = with(json!([{ "type": "max_health", "id": "a:q", "amount": amount, "operation": "add_value" }]));
            assert_eq!(max_health(&b), health);
        }
        b.equipment[0] = ItemStack::new(item::DIAMOND_SWORD, 1);
        b.equipment[0].components.removed.push(component::ATTRIBUTE_MODIFIERS);
        assert_eq!(attribute(&b, attr::ATTACK_DAMAGE), 1.0);
    }

    #[test]
    fn gear_changes_attributes() {
        let mut b = Body::new(entity::PLAYER, Dim::Overworld, [0.0; 3]);
        assert_eq!((attribute(&b, attr::ATTACK_DAMAGE), attribute(&b, attr::ATTACK_SPEED)), (1.0, 4.0));
        b.equipment[0] = ItemStack::new(item::DIAMOND_SWORD, 1);
        b.equipment[4] = ItemStack::new(item::DIAMOND_CHESTPLATE, 1);
        assert_eq!(attribute(&b, attr::ATTACK_DAMAGE), 7.0);
        assert!((attribute(&b, attr::ATTACK_SPEED) - 1.6).abs() < 1e-6);
        assert_eq!((attribute(&b, attr::ARMOR), attribute(&b, attr::ARMOR_TOUGHNESS)), (8.0, 2.0));
        // a chestplate in the hand does not protect
        b.equipment.swap(0, 4);
        assert_eq!(attribute(&b, attr::ARMOR), 0.0);
        b.living.effects.push(crate::effects::Effect::new(gourd_data::effect::SPEED, 1, 100));
        assert!((attribute(&b, attr::MOVEMENT_SPEED) - 0.14).abs() < 1e-6);
    }
    #[test]
    fn enchantments_apply_where_they_should() {
        let mut sword = ItemStack::new(item::DIAMOND_SWORD, 1);
        set_enchantments(&mut sword, &[(enchantment::SHARPNESS, 5), (enchantment::SMITE, 2), (enchantment::KNOCKBACK, 2)]);
        let on = |t| enchant_bonus(&sword, 0, "damage", Hit { target: Some(t), ..Default::default() });
        assert_eq!((on(entity::PLAYER), on(entity::ZOMBIE)), (3.0, 8.0));
        assert_eq!(enchant_bonus(&sword, 0, "knockback", Hit::default()), 2.0);
        let mut boots = ItemStack::new(item::IRON_BOOTS, 1);
        set_enchantments(&mut boots, &[(enchantment::FEATHER_FALLING, 4), (enchantment::PROTECTION, 1)]);
        let from = |t| enchant_bonus(&boots, 2, "damage_protection", Hit { damage_type: Some(t), ..Default::default() });
        assert_eq!((from(damage_type::FALL), from(damage_type::MOB_ATTACK), from(damage_type::OUT_OF_WORLD)), (13.0, 1.0, 0.0));
    }
    #[test]
    fn tools_break() {
        let mut hoe = ItemStack::new(item::WOODEN_HOE, 1);
        assert!(!wear(&mut hoe, 58) && hoe.damage() == 58);
        assert!(wear(&mut hoe, 1) && hoe.is_empty());
        let mut stone = ItemStack::new(item::STONE, 1);
        assert!(!wear(&mut stone, 5) && stone.damage() == 0);
    }
}
