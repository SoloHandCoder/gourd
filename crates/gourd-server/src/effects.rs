//! Status effects and potions.
use crate::entity::{Body, EntityId};
use crate::server::Server;
use crate::stats::{Modifier, attribute as attribute_of};
use crate::survival::{Cause, heal, health, hurt, is_living};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{attribute, component, damage_type, effect, in_tag, metadata, particle};
use gourd_protocol::{ItemStack, Packet, Reader};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effect {
    /// `gourd_data::effect` id.
    pub id: u16,
    /// 0 is the first level.
    pub level: i32,
    /// Ticks left, -1 lasts forever.
    pub ticks: i32,
    /// 1 from a beacon or the like, 2 with particles, 4 with an icon.
    pub flags: u8,
}

/// Particle and potion colour of every effect.
const COLORS: [i32; 41] = [
    3402751, 9154528, 14270531, 4866583, 16762624, 16262179, 11101546, 16646020, 5578058, 13458603, 9520880, 16750848, 10017472, 16185078, 2039587,
    12779366, 5797459, 4738376, 8889187, 7561558, 16284963, 2445989, 16262179, 9740385, 13565951, 5882118, 12624973, 15978425, 1950417, 8954814,
    745784, 4521796, 2696993, 1484454, 14565464, 12438015, 7891290, 10092451, 9214860, 65518, 10415854,
];
pub fn color(effect: u16) -> i32 {
    COLORS.get(effect as usize).copied().unwrap_or(0xFFFFFF)
}

impl Effect {
    pub fn new(id: u16, level: i32, ticks: i32) -> Self {
        Self { id, level, ticks, flags: 6 }
    }
    pub fn modifier(&self) -> Option<Modifier> {
        let (attribute, amount, op) = match self.id {
            effect::SPEED => (attribute::MOVEMENT_SPEED, 0.2, 2),
            effect::SLOWNESS => (attribute::MOVEMENT_SPEED, -0.15, 2),
            effect::HASTE => (attribute::ATTACK_SPEED, 0.1, 2),
            effect::MINING_FATIGUE => (attribute::ATTACK_SPEED, -0.1, 2),
            effect::STRENGTH => (attribute::ATTACK_DAMAGE, 3.0, 0),
            effect::WEAKNESS => (attribute::ATTACK_DAMAGE, -4.0, 0),
            effect::JUMP_BOOST => (attribute::SAFE_FALL_DISTANCE, 1.0, 0),
            effect::HEALTH_BOOST => (attribute::MAX_HEALTH, 4.0, 0),
            effect::ABSORPTION => (attribute::MAX_ABSORPTION, 4.0, 0),
            effect::LUCK => (attribute::LUCK, 1.0, 0),
            effect::UNLUCK => (attribute::LUCK, -1.0, 0),
            _ => return None,
        };
        let id = format!("minecraft:effect.{}", gourd_data::name_of("mob_effect", self.id));
        Some(Modifier { attribute, id, amount: amount * (self.level + 1) as f64, op })
    }
    fn packet(&self, target: EntityId) -> Packet {
        Packet::new(s2c::UPDATE_MOB_EFFECT).varint(target).varint(self.id as i32).varint(self.level).varint(self.ticks).u8(self.flags)
    }
}

/// Level of an active effect.
pub fn level(b: &Body, effect: u16) -> Option<i32> {
    b.living.effects.iter().find(|e| e.id == effect).map(|e| e.level)
}
pub fn has(b: &Body, effect: u16) -> bool {
    level(b, effect).is_some()
}

fn immune(b: &Body, effect: u16) -> bool {
    let tag = match effect {
        effect::POISON => "immune_to_poison",
        effect::REGENERATION => "immune_to_regeneration",
        effect::WITHER => "immune_to_wither",
        effect::WEAKNESS => "immune_to_weakness",
        effect::OOZING => "immune_to_oozing",
        effect::INFESTED => "immune_to_infested",
        _ => return false,
    };
    in_tag("entity_type", tag, b.kind)
}

/// Gives an effect; weaker or shorter ones than the active one are ignored. Instant effects act at once.
/// False if nothing changed.
pub fn add(s: &mut Server, target: EntityId, e: Effect) -> bool {
    if instant(e.id) {
        apply_instant(s, target, e, 1.0, Cause::new(damage_type::MAGIC));
        return true;
    }
    if !is_living(s, target) || e.ticks == 0 {
        return false;
    }
    let Some(b) = s.body_mut(target) else { return false };
    if immune(b, e.id) || crate::bosses::is_boss(b.kind) {
        return false;
    }
    let longer = |a: i32, b: i32| a == -1 || b != -1 && a > b;
    match b.living.effects.iter_mut().find(|o| o.id == e.id) {
        Some(old) if e.level > old.level || e.level == old.level && longer(e.ticks, old.ticks) => *old = e,
        Some(_) => return false,
        None => b.living.effects.push(e),
    }
    if e.id == effect::ABSORPTION {
        b.living.absorption = b.living.absorption.max(4.0 * (e.level + 1) as f32);
    }
    show(b);
    if let Some(p) = s.players.get(&target) {
        p.send(e.packet(target));
        crate::progress::trigger(s, target, "effects_changed", Default::default());
    }
    true
}
/// Ends one effect, or all of them.
pub fn clear(s: &mut Server, target: EntityId, effect: Option<u16>) -> bool {
    let Some(b) = s.body_mut(target) else { return false };
    let gone: Vec<Effect> = b.living.effects.extract_if(.., |e| effect.is_none_or(|x| x == e.id)).collect();
    if gone.is_empty() {
        return false;
    }
    if gone.iter().any(|e| e.id == effect::ABSORPTION) {
        b.living.absorption = 0.0;
    }
    show(b);
    if let Some(p) = s.players.get(&target) {
        gone.iter().for_each(|e| p.send(Packet::new(s2c::REMOVE_MOB_EFFECT).varint(target).varint(e.id as i32)));
    }
    if gone.iter().any(|e| e.id == effect::HEALTH_BOOST) {
        heal(s, target, 0.0); // clamps to the new maximum
    }
    true
}
/// Tells a player about all its effects again, after the client rebuilt its world.
pub fn send_all(s: &Server, id: EntityId) {
    if let Some(p) = s.players.get(&id) {
        p.body.living.effects.iter().for_each(|e| p.send(e.packet(id)));
    }
}

/// Particles, invisibility and glow.
pub(crate) fn show(b: &mut Body) {
    let list: Vec<u16> = b.living.effects.iter().map(|e| e.id).collect();
    let shown: Vec<u16> = b.living.effects.iter().filter(|e| e.flags & 2 != 0).map(|e| e.id).collect();
    b.meta.set(metadata::LIVING_ENTITY_DATA_EFFECT_PARTICLES, |p| {
        p.list(shown.iter(), |p, e| p.varint(particle::ENTITY_EFFECT as i32).i32(color(*e) | 0xFF << 24))
    });
    b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 5, list.contains(&effect::INVISIBILITY));
    b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 6, list.contains(&effect::GLOWING) || b.marked(crate::entity::mark::GLOWING));
}

/// Counts down and applies the periodic effects of one entity.
pub fn tick(s: &mut Server, id: EntityId) {
    let Some(b) = s.body_mut(id) else { return };
    if b.living.effects.is_empty() {
        return;
    }
    for e in &mut b.living.effects {
        if e.ticks > 0 {
            e.ticks -= 1;
        }
    }
    let active = b.living.effects.clone();
    let age = b.age as i32;
    for e in active {
        let Effect { id: kind, level, ticks, .. } = e;
        if ticks == 0 {
            clear(s, id, Some(kind));
            continue;
        }
        let every = |period: i32| {
            let period = period >> level.min(30);
            period <= 0 || if ticks < 0 { age } else { ticks } % period == 0
        };
        match kind {
            effect::REGENERATION if every(50) => heal(s, id, 1.0),
            effect::POISON if every(25) && health(s, id).is_some_and(|h| h > 1.0) => {
                hurt(s, id, 1.0, Cause::new(damage_type::MAGIC));
            }
            effect::WITHER if every(40) => {
                hurt(s, id, 1.0, Cause::new(damage_type::WITHER));
            }
            effect::HUNGER => crate::survival::exhaust(s, id, 0.005 * (level + 1) as f32),
            effect::ABSORPTION if s.body(id).is_some_and(|b| b.living.absorption <= 0.0) => drop(clear(s, id, Some(kind))),
            _ => {}
        }
    }
}

pub fn instant(effect: u16) -> bool {
    matches!(effect, effect::INSTANT_HEALTH | effect::INSTANT_DAMAGE | effect::SATURATION)
}
/// Healing, harming and saturation; `scale` lowers the strength further away from a splash.
pub fn apply_instant(s: &mut Server, target: EntityId, e: Effect, scale: f32, cause: Cause) {
    let Some(b) = s.body(target).filter(|_| is_living(s, target)) else { return };
    let level = e.level.clamp(0, 16);
    match e.id {
        effect::SATURATION => crate::survival::eat(s, target, level + 1, (level + 1) as f32 * 2.0),
        _ if (e.id == effect::INSTANT_HEALTH) != in_tag("entity_type", "inverted_healing_and_harm", b.kind) => {
            heal(s, target, (scale * (4 << level) as f32 + 0.5).floor());
        }
        _ => {
            hurt(s, target, (scale * (6 << level) as f32 + 0.5).floor(), cause);
        }
    }
}

/// Effects of a brewed potion (`potion` registry name), with their durations when drunk.
pub fn potion(name: &str) -> Vec<Effect> {
    let e = |id, ticks, level| vec![Effect::new(id, level, ticks)];
    let (kind, base) = match name.split_once('_') {
        Some((k @ ("long" | "strong"), rest)) => (k, rest),
        _ => ("", name),
    };
    // durations of the plain, long and strong variants
    let pick = |plain: i32, long: i32, strong: i32| match kind {
        "long" => (long, 0),
        "strong" => (strong, 1),
        _ => (plain, 0),
    };
    let simple = |id: u16, plain, long, strong| {
        let (ticks, level) = pick(plain, long, strong);
        e(id, ticks, level)
    };
    match base {
        "night_vision" => simple(effect::NIGHT_VISION, 3600, 9600, 0),
        "invisibility" => simple(effect::INVISIBILITY, 3600, 9600, 0),
        "leaping" => simple(effect::JUMP_BOOST, 3600, 9600, 1800),
        "fire_resistance" => simple(effect::FIRE_RESISTANCE, 3600, 9600, 0),
        "swiftness" => simple(effect::SPEED, 3600, 9600, 1800),
        "slowness" if kind == "strong" => e(effect::SLOWNESS, 400, 3),
        "slowness" => simple(effect::SLOWNESS, 1800, 4800, 0),
        "turtle_master" => {
            let (ticks, up) = if kind == "long" { (800, 0) } else { (400, (kind == "strong") as i32) };
            vec![Effect::new(effect::SLOWNESS, 3 + 2 * up, ticks), Effect::new(effect::RESISTANCE, 2 + up, ticks)]
        }
        "water_breathing" => simple(effect::WATER_BREATHING, 3600, 9600, 0),
        "healing" => simple(effect::INSTANT_HEALTH, 1, 1, 1),
        "harming" => simple(effect::INSTANT_DAMAGE, 1, 1, 1),
        "poison" => simple(effect::POISON, 900, 1800, 432),
        "regeneration" => simple(effect::REGENERATION, 900, 1800, 450),
        "strength" => simple(effect::STRENGTH, 3600, 9600, 1800),
        "weakness" => simple(effect::WEAKNESS, 1800, 4800, 0),
        "luck" => simple(effect::LUCK, 6000, 6000, 0),
        "slow_falling" => simple(effect::SLOW_FALLING, 1800, 4800, 0),
        "wind_charged" => simple(effect::WIND_CHARGED, 3600, 0, 0),
        "weaving" => simple(effect::WEAVING, 3600, 0, 0),
        "oozing" => simple(effect::OOZING, 3600, 0, 0),
        "infested" => simple(effect::INFESTED, 3600, 0, 0),
        "freezing" => simple(effect::FREEZING, 900, 1800, 0),
        _ => vec![],
    }
}
/// Colour and effects of a potion, tipped arrow or splash potion item.
pub fn potion_contents(item: &ItemStack) -> (i32, Vec<Effect>) {
    let read = |b: &[u8]| -> anyhow::Result<(Option<i32>, Vec<Effect>)> {
        let mut r = Reader::new(b);
        let mut out = if r.bool()? { potion(gourd_data::name_of("potion", r.varint()? as u16)) } else { vec![] };
        let color = if r.bool()? { Some(r.i32()?) } else { None };
        for _ in 0..r.len(64)? {
            out.push(Effect::new(r.varint()? as u16, r.varint()?, r.varint()?));
            // ambient, particles, icon, then nested hidden effects that are not worth reading
            if (r.bool()?, r.bool()?, r.bool()?, r.bool()?).3 {
                break;
            }
        }
        Ok((color, out))
    };
    let (custom, list) = item.component(component::POTION_CONTENTS).and_then(|b| read(b).ok()).unwrap_or_default();
    (custom.unwrap_or_else(|| mix(&list)), list)
}
fn mix(list: &[Effect]) -> i32 {
    if list.is_empty() {
        return 0x385DC6; // water
    }
    let total: i32 = list.iter().map(|e| e.level + 1).sum::<i32>().max(1);
    let part = |shift: i32| list.iter().map(|e| (color(e.id) >> shift & 255) * (e.level + 1)).sum::<i32>() / total;
    part(16) << 16 | part(8) << 8 | part(0)
}

/// Runs the `on_consume_effects` / `death_effects` lists of items.
pub fn apply_list(s: &mut Server, id: EntityId, list: &Value) {
    for e in list.as_array().into_iter().flatten() {
        match gourd_data::strip_ns(e["type"].as_str().unwrap_or("")) {
            "apply_effects" => {
                if rand::random::<f64>() < e["probability"].as_f64().unwrap_or(1.0) {
                    for e in e["effects"].as_array().into_iter().flatten() {
                        let n = |k: &str, d| e[k].as_i64().unwrap_or(d) as i32;
                        if let Some(kind) = e["id"].as_str().and_then(|n| gourd_data::id_of("mob_effect", n)) {
                            add(s, id, Effect::new(kind, n("amplifier", 0), n("duration", 1)));
                        }
                    }
                }
            }
            "remove_effects" => {
                let names = &e["effects"];
                let list = names.as_array().map_or_else(|| vec![names], |a| a.iter().collect());
                for kind in list.iter().filter_map(|n| gourd_data::id_of("mob_effect", n.as_str()?)) {
                    clear(s, id, Some(kind));
                }
            }
            "clear_all_effects" => drop(clear(s, id, None)),
            "teleport_randomly" => teleport_randomly(s, id, e["diameter"].as_f64().unwrap_or(16.0)),
            _ => {}
        }
    }
}
/// Chorus fruit: up to 16 tries to find ground nearby.
fn teleport_randomly(s: &mut Server, id: EntityId, diameter: f64) {
    let Some(b) = s.body(id) else { return };
    let (dim, from, ty) = (b.dim, b.pos, b.ty());
    for _ in 0..16 {
        let r = || (rand::random::<f64>() - 0.5) * diameter;
        let mut to = [from[0] + r(), (from[1] + r()).floor(), from[2] + r()];
        let w = s.world(dim);
        let (x, z) = (to[0], to[2]);
        let solid = |y: f64| !gourd_data::shape(gourd_data::info(w.get(crate::entity::block_pos([x, y, z]))).collision).is_empty();
        while to[1] > w.dim.min_y() as f64 && !solid(to[1] - 1.0) {
            to[1] -= 1.0;
        }
        let (h, v) = (ty.width / 2.0, ty.height);
        let area = gourd_data::Aabb { min: [to[0] - h, to[1], to[2] - h], max: [to[0] + h, to[1] + v, to[2] + h] };
        let dry = gourd_data::info(w.get(crate::entity::block_pos(to))).fluid_kind() == 0;
        if to[1] > w.dim.min_y() as f64 && w.loaded(crate::entity::block_pos(to)) && dry && crate::physics::is_free(w, area) {
            let look = s.players.get(&id).map(|p| (p.body.yaw, p.body.pitch));
            match look {
                Some((yaw, pitch)) if !crate::plugins::hooks::send_to(s, id, (dim, to, yaw, pitch)) => return,
                Some(_) => {}
                None => s.move_entity(id, to),
            }
            for at in [from, to] {
                s.sound(dim, at, gourd_data::sound::ITEM_CHORUS_FRUIT_TELEPORT, 7, 1.0, 1.0, None);
            }
            return;
        }
    }
}

/// Is an attribute-like effect making this entity float or fall softly?
pub fn no_fall(b: &Body) -> bool {
    has(b, effect::SLOW_FALLING) || has(b, effect::LEVITATION)
}
/// Luck for loot tables.
pub fn luck(b: &Body) -> f32 {
    attribute_of(b, attribute::LUCK) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn potions_and_colors() {
        assert_eq!(potion("strong_swiftness"), [Effect::new(effect::SPEED, 1, 1800)]);
        assert_eq!(potion("long_turtle_master").len(), 2);
        assert!(potion("awkward").is_empty());
        let mut item = ItemStack::new(gourd_data::item::POTION, 1);
        let id = gourd_data::id_of("potion", "swiftness").unwrap();
        item.set_component(component::POTION_CONTENTS, Packet::raw().bool(true).varint(id as i32).bool(false).varint(0).bool(false));
        assert_eq!(potion_contents(&item), (color(effect::SPEED), vec![Effect::new(effect::SPEED, 0, 3600)]));
        // every potion but the four basic ones does something
        let empty = gourd_data::registry("potion").iter().filter(|p| potion(p).is_empty()).count();
        assert_eq!(empty, 4);
    }
}
