//! Being alive: health, damage, hunger, breath, fire, experience, death and respawning.
use crate::blocks::family::tagged;
use crate::contain::Culprit;
use crate::effects::{self, Effect};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos};
use crate::events::{Event, Harm};
use crate::server::Server;
use crate::stats::{Hit, attribute, enchant, enchant_bonus, max_health};
use crate::world::World;
use gourd_data::fast::HashMap;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{
    DAMAGE_TYPES, State, attribute as attr, block, block_of, damage_type, effect, enchantment, id_of, in_tag, info, item, metadata, name_of, sound,
};
use gourd_plugin_types::DeathDrops;
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_world::{BlockPos, Dim};

/// A personal spawn point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RespawnPoint {
    pub dim: Dim,
    /// Head of the bed, or the block to stand in if `forced`.
    pub pos: BlockPos,
    /// Set by a command: no bed needed, only space for the player.
    pub forced: bool,
}

/// Player-only state of a life.
#[derive(Clone, Debug)]
pub struct Vitals {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub exhaustion: f32,
    pub xp_level: i32,
    /// Progress to the next level, 0-1.
    pub xp_progress: f32,
    pub xp_total: i32,
    /// Where to come back after dying instead of at the world spawn.
    pub respawn: Option<RespawnPoint>,
    /// Bed the player lies in and for how many ticks.
    pub sleeping: Option<(BlockPos, u32)>,
    /// Item held in use, see `using.rs`.
    pub using: Option<crate::using::Using>,
    /// Cooldown group -> tick it ends.
    pub cooldowns: HashMap<String, u64>,
    /// Ticks since the last swing, for the strength of the next attack.
    pub swing: u32,
    /// Ticks of elytra flight.
    pub gliding: Option<u32>,
    /// Bobber in the water.
    pub fishing: Option<EntityId>,
    /// Crack stage other players see on the block being mined.
    pub crack: Option<(BlockPos, i32)>,
    /// Block the client finished too early and the tick digging began; it breaks once it really is done.
    pub mining_late: Option<(BlockPos, u64)>,
    pub death_time: u32,
    food_timer: u32,
    /// On the ground after the last movement packet.
    grounded: bool,
    /// Last reported movement per tick, and the ticks since then.
    pub last_step: Vec3,
    /// Who a charge with a spear hit, and when.
    pub stabbed: Vec<(EntityId, u64)>,
    pub still: u32,
    /// Ticks left of a riptide spin.
    pub spin: u32,
    sent: (f32, i32, bool),
    sent_modifiers: Vec<crate::stats::Modifier>,
    sent_bases: std::collections::BTreeMap<&'static str, f64>,
}
impl Vitals {
    /// What is left of them after dying. The experience is gone already, unless it is meant to be kept.
    pub fn reborn(&self) -> Self {
        Self { respawn: self.respawn, xp_level: self.xp_level, xp_progress: self.xp_progress, xp_total: self.xp_total, ..Default::default() }
    }
}
impl Default for Vitals {
    fn default() -> Self {
        Self {
            health: 20.0,
            food: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            respawn: None,
            sleeping: None,
            using: None,
            cooldowns: HashMap::default(),
            swing: 100,
            gliding: None,
            fishing: None,
            crack: None,
            mining_late: None,
            death_time: 0,
            food_timer: 0,
            grounded: true,
            last_step: [0.0; 3],
            stabbed: vec![],
            still: 0,
            spin: 0,
            sent: (-1.0, 0, false),
            sent_modifiers: vec![],
            sent_bases: Default::default(),
        }
    }
}

/// Sends everything the client shows about its own body: health, food, experience, effects and attributes.
pub fn send_all(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    p.vitals.sent = (-1.0, 0, false);
    p.vitals.sent_modifiers.clear();
    p.vitals.sent_bases.clear();
    send_health(p);
    send_xp(p);
    effects::send_all(s, id);
    send_attributes(s, id);
}
fn send_health(p: &mut crate::player::Player) {
    let v = &mut p.vitals;
    let now = (v.health, v.food, v.saturation == 0.0);
    if v.sent != now {
        v.sent = now;
        p.conn.send(Packet::new(s2c::SET_HEALTH).f32(v.health).varint(v.food).f32(v.saturation));
    }
}
fn send_xp(p: &crate::player::Player) {
    let v = &p.vitals;
    p.send(Packet::new(s2c::SET_EXPERIENCE).f32(v.xp_progress).varint(v.xp_level).varint(v.xp_total));
}
/// Tells the player about changed modifiers; the client uses them for speed, reach, digging and the armour bar.
fn send_attributes(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let mut now = crate::stats::modifiers(&p.body);
    let mut extra = |attribute, id: &str, amount, op| now.push(crate::stats::Modifier { attribute, id: id.into(), amount, op });
    if p.sprinting {
        extra(attr::MOVEMENT_SPEED, "minecraft:sprinting", 0.3, 2);
    }
    if p.creative() {
        extra(attr::BLOCK_INTERACTION_RANGE, "minecraft:creative_mode_block_range", 0.5, 0);
        extra(attr::ENTITY_INTERACTION_RANGE, "minecraft:creative_mode_entity_range", 2.0, 0);
    }
    let v = &mut p.vitals;
    if now == v.sent_modifiers && p.body.attributes == v.sent_bases {
        return;
    }
    let mut changed: Vec<u16> = now.iter().chain(&v.sent_modifiers).map(|m| m.attribute).collect();
    changed.sort();
    changed.dedup();
    let of = |list: &[crate::stats::Modifier], a: u16| list.iter().filter(|m| m.attribute == a).cloned().collect::<Vec<_>>();
    changed.retain(|a| of(&now, *a) != of(&v.sent_modifiers, *a));
    let bases = p.body.attributes.iter().chain(&v.sent_bases).filter(|(k, _)| p.body.attributes.get(*k) != v.sent_bases.get(*k));
    changed.extend(bases.filter_map(|(k, _)| id_of("attribute", k)));
    changed.sort();
    changed.dedup();
    let packet = Packet::new(s2c::UPDATE_ATTRIBUTES).varint(id).list(changed.iter(), |k, a| {
        let k = k.varint(*a as i32).f64(crate::stats::base(&p.body, *a));
        k.list(of(&now, *a).iter(), |k, m| k.string(&m.id).f64(m.amount).varint(m.op as i32))
    });
    p.conn.send(packet);
    v.sent_modifiers = now;
    v.sent_bases = p.body.attributes.clone();
}

/// Why something got hurt.
#[derive(Clone, Copy, Debug)]
pub struct Cause {
    /// `gourd_data::damage_type` id.
    pub kind: u16,
    /// Who is to blame (the shooter for projectiles).
    pub attacker: Option<EntityId>,
    /// What touched the target (the arrow itself).
    pub direct: Option<EntityId>,
    /// Where it came from, if that isn't where `direct` is.
    pub at: Option<Vec3>,
}
impl Cause {
    pub fn new(kind: u16) -> Self {
        Self { kind, attacker: None, direct: None, at: None }
    }
    pub fn by(kind: u16, attacker: EntityId) -> Self {
        Self { kind, attacker: Some(attacker), direct: Some(attacker), at: None }
    }
    /// Where it came from: this decides about knockback and shields.
    pub fn origin(&self, s: &Server) -> Option<Vec3> {
        self.at.or_else(|| Some(s.body(self.direct?)?.pos))
    }
    /// Is the damage type in a `damage_type` tag?
    pub fn is(&self, tag: &str) -> bool {
        in_tag("damage_type", tag, self.kind)
    }
}

pub fn is_living(s: &Server, id: EntityId) -> bool {
    health(s, id).is_some()
}
/// Health of a player or mob, `None` for anything else.
pub fn health(s: &Server, id: EntityId) -> Option<f32> {
    if let Some(p) = s.players.get(&id) {
        return Some(p.vitals.health);
    }
    s.worlds.iter().find_map(|w| w.entities.get(&id)).and_then(|e| match &e.kind {
        Kind::Mob(m) if !e.removed => Some(m.health),
        _ => None,
    })
}
/// Sets health within its limits, without events or death.
pub fn set_health(s: &mut Server, id: EntityId, to: f32) {
    let Some(b) = s.body_mut(id) else { return };
    let to = to.clamp(0.0, max_health(b));
    b.meta.set(metadata::LIVING_ENTITY_DATA_HEALTH_ID, |p| p.f32(to));
    if let Some(p) = s.players.get_mut(&id) {
        p.vitals.health = to;
    } else if let Some(e) = s.worlds.iter_mut().find_map(|w| w.entities.get_mut(&id))
        && let Kind::Mob(m) = &mut e.kind
    {
        m.health = to;
    }
}
pub fn heal(s: &mut Server, target: EntityId, amount: f32) {
    let Some(h) = health(s, target).filter(|h| *h > 0.0) else { return };
    let hurt = s.body(target).is_some_and(|b| h < max_health(b));
    let amount = if amount > 0.0 && hurt { crate::plugins::hooks::heal(s, target, amount) } else { amount };
    if let Some(h) = health(s, target).filter(|h| *h > 0.0) {
        set_health(s, target, h + amount);
    }
}

/// The one way to hurt any living entity, player or mob: fires `Event::Damage`, applies armour, invulnerability time,
/// effects, sounds and death. Returns whether damage was dealt.
pub fn hurt(s: &mut Server, target: EntityId, amount: f32, cause: Cause) -> bool {
    if let Some(done) = crate::devices::hurt(s, target, amount, cause) {
        return done;
    }
    if health(s, target).is_none_or(|h| h <= 0.0) {
        return false;
    }
    let unstoppable = cause.is("bypasses_invulnerability");
    let b = s.body(target).expect("living entities have a body");
    let is_fire = cause.is("is_fire");
    let creative = cause.attacker.and_then(|a| s.players.get(&a)).is_some_and(|p| p.creative());
    if (b.portal.leaving() || b.marked(crate::entity::mark::INVULNERABLE) && !creative) && !unstoppable {
        return false;
    }
    if is_fire && (b.ty().fire_immune || effects::has(b, effect::FIRE_RESISTANCE))
        || cause.is("is_fall") && in_tag("entity_type", "fall_damage_immune", b.kind)
        || crate::stats::immune(b, cause.kind)
    {
        return false;
    }
    let r = &s.rules;
    if s.players.contains_key(&target)
        && (is_fire && !r.fire_damage
            || cause.is("is_fall") && !r.fall_damage
            || cause.is("is_drowning") && !r.drowning_damage
            || cause.is("is_freezing") && !r.freeze_damage)
    {
        return false;
    }
    let mut amount = amount;
    let by_player = cause.attacker.is_some_and(|a| s.players.contains_key(&a));
    if let Some(p) = s.players.get(&target) {
        let spared = |a| a != target && (!s.config.pvp || s.friendly_fire_off(a, target));
        if p.dead || !p.can_be_hurt() && !unstoppable || by_player && cause.attacker.is_some_and(spared) {
            return false;
        }
        let scaled = DAMAGE_TYPES[name_of("damage_type", cause.kind)]["scaling"] == "always" || cause.attacker.is_some() && !by_player;
        if scaled {
            amount = match s.difficulty() {
                0 => 0.0,
                1 => amount.min(amount / 2.0 + 1.0),
                2 => amount,
                _ => amount * 1.5,
            };
        }
        if amount <= 0.0 {
            return false;
        }
    }
    let Some(mut amount) = ask_damage(s, target, amount, cause) else { return false };
    // a plugin may have healed, killed or removed it meanwhile
    let Some(old) = health(s, target).filter(|h| *h > 0.0) else { return false };
    let Some(shielded) = crate::bosses::shield(s, target, amount, cause) else { return false };
    amount = shielded;
    crate::sleep::wake(s, target);
    let b = s.body(target).expect("still alive");
    if cause.is("is_freezing") && in_tag("entity_type", "freeze_hurts_extra_types", b.kind) {
        amount *= 5.0;
    }
    if amount > 0.0 && crate::using::block_with_shield(s, target, amount, cause) {
        crate::progress::hurt(s, target, cause, crate::progress::Harm { lost: 0.0, dealt: amount, taken: 0.0, absorbed: 0.0, blocked: true });
        return false;
    }
    if cause.is("damages_helmet") && !s.body(target).unwrap().equipment[5].is_empty() {
        s.wear_equipment(target, 5, (amount * 4.0) as i32);
        amount *= 0.75;
    }
    // within half a second only the difference to a stronger hit counts
    let l = &mut s.body_mut(target).unwrap().living;
    let fresh = l.hurt_time <= 10 || cause.is("bypasses_cooldown");
    let full = amount;
    if fresh {
        l.hurt_time = 20;
    } else {
        if amount <= l.last_hurt {
            return false;
        }
        amount -= l.last_hurt;
    }
    l.last_hurt = full;
    let amount = if crate::mobs::armoured(s, target, amount, cause) { 0.0 } else { reduce(s, target, amount, cause) };
    let b = s.body_mut(target).unwrap();
    let absorbed = amount.min(b.living.absorption);
    b.living.absorption -= absorbed;
    if let Some(a) = cause.attacker.filter(|a| *a != target) {
        b.living.last_attacker = Some((a, b.age));
    }
    if let Some(p) = s.players.get_mut(&target) {
        let absorption = p.body.living.absorption;
        p.body.meta.set(metadata::PLAYER_DATA_PLAYER_ABSORPTION_ID, |k| k.f32(absorption));
        exhaust(s, target, DAMAGE_TYPES[name_of("damage_type", cause.kind)]["exhaustion"].as_f64().unwrap_or(0.0) as f32);
    }
    let left = crate::bosses::last_stand(s, target, old, old - (amount - absorbed), cause);
    set_health(s, target, left);
    if fresh {
        show_damage(s, target, cause);
        if !cause.is("no_knockback") {
            knock_from(s, target, 0.4, cause);
        }
    }
    let dead = left <= 0.0 && !totem(s, target, cause);
    if fresh && let Some((dim, pos)) = s.body(target).map(|b| (b.dim, b.pos)) {
        crate::devices::vibration::emit(s, dim, gourd_data::game_event::ENTITY_DAMAGE, pos, cause.attacker.or(Some(target)));
    }
    if fresh && !cause.is("no_hurt_sound") {
        cry(s, target, dead, cause);
    }
    if let Some(a) = cause.attacker.filter(|_| cause.kind != damage_type::THORNS && cause.direct == cause.attacker) {
        thorns(s, target, a);
    }
    let harm = crate::progress::Harm { lost: old - left.max(0.0), dealt: full, taken: amount, absorbed, blocked: false };
    crate::progress::hurt(s, target, cause, harm);
    if dead {
        die(s, target, cause);
    } else if !s.players.contains_key(&target) {
        crate::mobs::on_hurt(s, target, cause);
    }
    true
}

/// What is left after armour, resistance and protection enchantments. Wears the armour.
fn reduce(s: &mut Server, target: EntityId, mut amount: f32, cause: Cause) -> f32 {
    if !cause.is("bypasses_armor") {
        let wear = (amount / 4.0).max(1.0) as i32;
        for slot in 2..6 {
            let i = &s.body(target).unwrap().equipment[slot];
            let resists = crate::stats::component(i, "damage_resistant")["types"].as_str().is_some_and(|t| cause.is(t));
            let e = crate::stats::component(i, "equippable");
            if e.is_object() && e["damage_on_hurt"] != false && !resists {
                s.wear_equipment(target, slot, wear);
            }
        }
        let b = s.body(target).unwrap();
        let (armor, toughness) = (attribute(b, attr::ARMOR).min(30.0) as f32, attribute(b, attr::ARMOR_TOUGHNESS) as f32);
        let breach = cause.direct.and_then(|d| s.body(d)).map_or(0, |d| enchant(&d.equipment[0], enchantment::BREACH));
        amount = after_armor(amount, armor, toughness, 0.15 * breach as f32);
    }
    if !cause.is("bypasses_effects") {
        if let Some(l) = effects::level(s.body(target).unwrap(), effect::RESISTANCE).filter(|_| !cause.is("bypasses_resistance")) {
            let left = amount * (1.0 - 0.2 * (l + 1) as f32).max(0.0);
            crate::progress::resisted(s, target, cause, amount - left);
            amount = left;
        }
        let b = s.body(target).unwrap();
        if !cause.is("bypasses_enchantments") {
            let hit = Hit { damage_type: Some(cause.kind), ..Default::default() };
            let points: f64 = (2..6).map(|i| enchant_bonus(&b.equipment[i], i, "damage_protection", hit)).sum();
            amount *= 1.0 - points.clamp(0.0, 20.0) as f32 / 25.0;
        }
    }
    amount
}
/// The vanilla armour formula; `pierce` is the share of armour ignored.
fn after_armor(damage: f32, armor: f32, toughness: f32, pierce: f32) -> f32 {
    let real = (armor - damage / (2.0 + toughness / 4.0)).clamp(armor * 0.2, 20.0);
    damage * (1.0 - (real / 25.0 - pierce).clamp(0.0, 1.0))
}

fn show_damage(s: &mut Server, target: EntityId, cause: Cause) {
    let id = |e: Option<EntityId>| e.map_or(0, |e| e + 1);
    let p = Packet::new(s2c::DAMAGE_EVENT).varint(target).varint(cause.kind as i32).varint(id(cause.attacker)).varint(id(cause.direct));
    let p = p.bool(cause.at.is_some());
    s.send_watchers(target, cause.at.into_iter().flatten().fold(p, Packet::f64), true);
}
fn cry(s: &Server, id: EntityId, dead: bool, cause: Cause) {
    let Some(b) = s.body(id).filter(|b| !b.marked(crate::entity::mark::SILENT)) else { return };
    let player = s.players.contains_key(&id);
    let ty = b.ty();
    let which = match DAMAGE_TYPES[name_of("damage_type", cause.kind)]["effects"].as_str() {
        _ if dead => "death",
        Some("burning") if player => "hurt_on_fire",
        Some("drowning") if player => "hurt_drown",
        Some("freezing") if player => "hurt_freeze",
        Some("poking") if player => "hurt_sweet_berry_bush",
        _ => "hurt",
    };
    if let Some(sound) = id_of("sound_event", &format!("entity.{}.{which}", ty.name)) {
        let category = if player {
            7
        } else if ty.category == "monster" {
            5
        } else {
            6
        };
        // clients play the sounds of their own player from the damage packet
        s.sound(b.dim, b.pos, sound, category, 1.0, pitch(), player.then_some(id));
    }
}
/// The usual slight variation of voices.
pub fn pitch() -> f32 {
    (rand::random::<f32>() - rand::random::<f32>()) * 0.2 + 1.0
}

/// Pushes a living entity along (x, z), less if it resists knockback.
pub fn knockback(s: &mut Server, id: EntityId, power: f64, x: f64, z: f64) {
    let Some(b) = s.body_mut(id) else { return };
    let power = power * (1.0 - attribute(b, attr::KNOCKBACK_RESISTANCE)).max(0.0);
    let len = x.hypot(z);
    if power <= 0.0 || len < 1e-5 {
        return;
    }
    b.vel[0] = b.vel[0] / 2.0 + x / len * power;
    b.vel[2] = b.vel[2] / 2.0 + z / len * power;
    if b.on_ground {
        b.vel[1] = (b.vel[1] / 2.0 + power).min(0.4);
    }
    b.push = true;
}
fn knock_from(s: &mut Server, target: EntityId, power: f64, cause: Cause) {
    let (Some(b), Some(from)) = (s.body(target), cause.origin(s)) else { return };
    let shot = cause.direct.and_then(|d| s.body(d)).filter(|_| cause.is("is_projectile"));
    let (mut x, mut z) = shot.map_or((b.pos[0] - from[0], b.pos[2] - from[2]), |d| (d.vel[0], d.vel[2]));
    if x.hypot(z) < 1e-3 {
        (x, z) = (rand::random::<f64>() - 0.5, rand::random::<f64>() - 0.5);
    }
    let tilt = (-z).atan2(-x).to_degrees() as f32 - b.yaw;
    if let Some(p) = s.players.get(&target) {
        p.send(Packet::new(s2c::HURT_ANIMATION).varint(target).f32(tilt));
    }
    knockback(s, target, power, x, z);
}
fn thorns(s: &mut Server, target: EntityId, attacker: EntityId) {
    for slot in 2..6 {
        let level = enchant(&s.body(target).unwrap().equipment[slot], enchantment::THORNS);
        if level > 0 && rand::random::<f32>() < 0.15 * level as f32 {
            hurt(s, attacker, rand::random_range(1.0..=5.0), Cause::by(damage_type::THORNS, target));
            s.wear_equipment(target, slot, 2);
        }
    }
}
/// Uses a totem of undying from either hand. True if it saved its holder.
fn totem(s: &mut Server, id: EntityId, cause: Cause) -> bool {
    if cause.is("bypasses_invulnerability") {
        return false;
    }
    let b = s.body(id).unwrap();
    let Some(hand) = (0..2).find(|&h| crate::stats::component(&b.equipment[h], "death_protection").is_object()) else { return false };
    let list = &crate::stats::component(&b.equipment[hand], "death_protection")["death_effects"];
    if let Some(p) = s.players.get(&id) {
        let slot = p.inventory.hand_slot(hand as i32);
        let held = p.inventory.slots[slot].clone();
        let mut left = held.clone();
        left.take(1);
        s.set_slot(id, slot, left);
        crate::progress::used(s, id, held.id);
        crate::progress::trigger(s, id, "used_totem", crate::progress::Facts { item: Some(&held), ..Default::default() });
    } else if let Some(b) = s.body_mut(id) {
        b.equipment[hand] = ItemStack::EMPTY;
    }
    set_health(s, id, 1.0);
    effects::apply_list(s, id, list);
    s.entity_event(id, 35);
    true
}

fn die(s: &mut Server, id: EntityId, cause: Cause) {
    let b = s.body(id).unwrap();
    let recent = b.living.last_attacker.filter(|(_, age)| b.age - age < 100).map(|a| a.0);
    let (dim, pos) = (b.dim, b.pos);
    let cause = Cause { attacker: cause.attacker.or(recent.filter(|_| !s.players.contains_key(&id))), ..cause };
    let message = death_message(s, id, cause, recent);
    let harm = Harm { cause: name_of("damage_type", cause.kind), message: Some(message), victim: Some((id, cause)), ..Harm::default() };
    let harm = s.fire_harm(&mut Event::Death { entity: id, killer: cause.attacker.or(recent) }, harm);
    s.count_kill(cause.attacker.or(recent), id);
    crate::devices::vibration::emit(s, dim, gourd_data::game_event::ENTITY_DIE, pos, cause.attacker.or(Some(id)));
    // what tame wolves kill counts for their owner
    let killer = cause.attacker.or(recent);
    let killer = crate::mobs::master(s, killer).1.or(killer);
    crate::progress::killed(s, id, Cause { attacker: killer, ..cause });
    let rules = s.rules.clone();
    let Some(p) = s.players.get_mut(&id) else {
        if is_living(s, id) {
            crate::mobs::died(s, id, cause, harm.drops == DeathDrops::Drop, harm.items);
        }
        return;
    };
    p.dead = true;
    p.digging = None;
    p.vitals.death_time = 0;
    p.vitals.gliding = None;
    p.body.living.fire = 0;
    p.body.meta.set(metadata::ENTITY_DATA_POSE, |m| m.varint(7));
    let (dim, eye) = (p.body.dim, p.body.eye());
    let xp = p.vitals.xp_level.saturating_mul(7).min(100);
    let keep = harm.drops == DeathDrops::Keep || rules.keep_inventory && harm.drops == DeathDrops::Drop;
    if !keep {
        (p.vitals.xp_level, p.vitals.xp_progress, p.vitals.xp_total) = (0, 0.0, 0);
    }
    // event 11: whether the client skips the death screen
    p.send(Packet::new(s2c::GAME_EVENT).u8(11).f32(rules.immediate_respawn as i32 as f32));
    let shown = harm.message.clone().unwrap_or_else(|| Text::plain(String::new()));
    p.send(Packet::new(s2c::PLAYER_COMBAT_KILL).varint(id).text(&shown));
    crate::using::stop(s, id);
    crate::containers::close(s, id);
    if rules.forgive_dead_players {
        crate::mobs::forgive(s, id);
    }
    if rules.ender_pearls_vanish_on_death {
        let own = |e: &crate::entity::Entity| {
            e.body.kind == gourd_data::entity::ENDER_PEARL && matches!(&e.kind, Kind::Projectile(p) if p.owner == Some(id))
        };
        s.worlds.iter_mut().flat_map(|w| w.entities.values_mut()).filter(|e| own(e)).for_each(|e| e.removed = true);
    }
    effects::clear(s, id, None);
    s.entity_event(id, 3);
    if let Some(m) = harm.message {
        s.tell_death(id, m);
    }
    if keep {
        return;
    }
    let p = s.players.get_mut(&id).unwrap();
    let mut items: Vec<ItemStack> = p.inventory.slots[1..].iter_mut().map(std::mem::take).collect();
    items.push(std::mem::take(&mut p.inventory.cursor));
    s.send_inventory(id);
    if harm.drops == DeathDrops::Nothing {
        return;
    }
    if let Some(chosen) = harm.items {
        items = chosen;
    }
    for i in items.into_iter().filter(|i| !i.is_empty() && enchant(i, enchantment::VANISHING_CURSE) == 0) {
        let (speed, angle) = (rand::random::<f64>() * 0.5, rand::random::<f64>() * std::f64::consts::TAU);
        s.drop_item(dim, [eye[0], eye[1] - 0.3, eye[2]], [-angle.sin() * speed, 0.2, angle.cos() * speed], i, 40);
    }
    crate::xp::spawn(s, dim, [eye[0], eye[1] - 1.0, eye[2]], xp);
}

/// Name of an entity as used in messages.
pub fn display_name(s: &Server, id: EntityId) -> Text {
    let name = match s.players.get(&id) {
        Some(p) => Text::plain(p.profile.name.clone()),
        None => match s.entity(id) {
            Some(e) => e.custom_name().unwrap_or_else(|| Text::translate(&format!("entity.minecraft.{}", e.body.ty().name), [])),
            None => Text::translate("entity.minecraft.unknown", []),
        },
    };
    match s.scoreboard.team_of(&s.score_name(id)) {
        Some((_, team)) => team.decorate(name),
        None => name,
    }
}
fn death_message(s: &Server, id: EntityId, cause: Cause, recent: Option<EntityId>) -> Text {
    let ty = &DAMAGE_TYPES[name_of("damage_type", cause.kind)];
    let key = format!("death.attack.{}", ty["message_id"].as_str().unwrap_or("generic"));
    let victim = display_name(s, id);
    let other = recent.map(|r| display_name(s, r));
    match ty["death_message_type"].as_str() {
        Some("fall_variants") if s.body(id).is_some_and(|b| b.fall_distance > 5.0) => match other {
            Some(o) => Text::translate("death.fell.assist", [victim, o]),
            None => Text::translate("death.fell.accident.generic", [victim]),
        },
        Some("intentional_game_design") => {
            let mut link = Text::translate(&format!("{key}.link"), []);
            link.0 = serde_json::json!({ "text": "[", "extra": [link.0, { "text": "]" }] });
            Text::translate(&format!("{key}.message"), [victim, link])
        }
        _ => match (cause.attacker.or(cause.direct), other) {
            (Some(a), _) => {
                let held = s.body(a).map(|b| &b.equipment[0]).filter(|i| i.component(gourd_data::component::CUSTOM_NAME).is_some());
                match held {
                    Some(i) => Text::translate(&format!("{key}.item"), [victim, display_name(s, a), item_name(i)]),
                    None => Text::translate(&key, [victim, display_name(s, a)]),
                }
            }
            (None, Some(o)) => Text::translate(&format!("{key}.player"), [victim, o]),
            _ => Text::translate(&key, [victim]),
        },
    }
}
fn item_name(i: &ItemStack) -> Text {
    let kind = if gourd_data::block_for_item(i.id).is_some() { "block" } else { "item" };
    let name = Text::translate(&format!("{kind}.minecraft.{}", i.name()), []);
    Text(serde_json::json!({ "text": "[", "extra": [name.0, { "text": "]" }] }))
}

/// Status effect (`gourd_data::effect` id); level 0 is the first level.
pub fn add_effect(s: &mut Server, target: EntityId, effect: u16, level: i32, ticks: i32) {
    effects::add(s, target, Effect::new(effect, level, ticks));
}
pub fn clear_effect(s: &mut Server, target: EntityId, effect: Option<u16>) {
    effects::clear(s, target, effect);
}

/// Experience points needed to get from a level to the next.
pub fn level_cost(level: i32) -> i32 {
    match level {
        ..15 => 7 + 2 * level,
        15..30 => 37 + 5 * (level - 15),
        _ => 9i32.saturating_mul(level - 30).saturating_add(112),
    }
}
/// Gives (or takes) experience points.
pub fn add_xp(s: &mut Server, player: EntityId, points: i32) {
    let points = if points > 0 { crate::plugins::hooks::gain_xp(s, player, points) } else { points };
    let Some(p) = s.players.get_mut(&player) else { return };
    let v = &mut p.vitals;
    let before = v.xp_level;
    v.xp_total = v.xp_total.saturating_add(points).max(0);
    // whole points towards the next level, as i64 so huge values can't overflow
    let mut have = (v.xp_progress as f64 * level_cost(v.xp_level) as f64).round() as i64 + points as i64;
    while have < 0 && v.xp_level > 0 {
        v.xp_level -= 1;
        have += level_cost(v.xp_level) as i64;
    }
    while have >= level_cost(v.xp_level) as i64 && v.xp_level < i32::MAX {
        have -= level_cost(v.xp_level) as i64;
        v.xp_level = v.xp_level.saturating_add(1);
    }
    v.xp_progress = (have.max(0) as f64 / level_cost(v.xp_level) as f64).min(1.0) as f32;
    let level = v.xp_level;
    send_xp(p);
    if level / 5 > before / 5 {
        let (dim, pos) = (p.body.dim, p.body.pos);
        s.sound(dim, pos, sound::ENTITY_PLAYER_LEVELUP, 7, (level as f32 / 30.0).min(1.0) * 0.75, 1.0, None);
    }
}
/// Sets the level, keeping the progress bar.
pub fn set_xp_level(s: &mut Server, player: EntityId, level: i32) {
    if let Some(p) = s.players.get_mut(&player) {
        p.vitals.xp_level = level.max(0);
        send_xp(p);
    }
}
/// Drops experience orbs, e.g. for killed mobs.
pub fn drop_xp(s: &mut Server, dim: Dim, pos: Vec3, points: i32) {
    crate::xp::spawn(s, dim, pos, points);
}

/// Makes a player hungrier.
pub fn exhaust(s: &mut Server, id: EntityId, amount: f32) {
    if let Some(p) = s.players.get_mut(&id).filter(|p| p.can_be_hurt()) {
        p.vitals.exhaustion = (p.vitals.exhaustion + amount).min(40.0);
    }
}
pub fn eat(s: &mut Server, id: EntityId, food: i32, saturation: f32) {
    let Some(before) = s.players.get(&id).map(|p| p.vitals.food) else { return };
    let full = (before + food).min(20);
    let now = crate::plugins::hooks::food(s, id, before, full);
    if now == before && full != before {
        return;
    }
    if let Some(p) = s.players.get_mut(&id) {
        let v = &mut p.vitals;
        v.food = now;
        v.saturation = (v.saturation + saturation).min(v.food as f32);
    }
}
/// Hunger, natural healing and starvation.
fn tick_food(s: &mut Server, id: EntityId) {
    let (difficulty, heals) = (s.difficulty(), s.rules.natural_health_regeneration);
    let (age, max) = s.players.get(&id).map_or((0, 20.0), |p| (p.body.age, max_health(&p.body)));
    let Some(p) = s.players.get_mut(&id) else { return };
    let v = &mut p.vitals;
    let mut hungrier = None;
    if v.exhaustion > 4.0 {
        v.exhaustion -= 4.0;
        if v.saturation > 0.0 {
            v.saturation = (v.saturation - 1.0).max(0.0);
        } else if difficulty > 0 && v.food > 0 {
            hungrier = Some(v.food);
        }
    }
    if let Some(food) = hungrier {
        let food = crate::plugins::hooks::food(s, id, food, food - 1);
        s.players.get_mut(&id).into_iter().for_each(|p| p.vitals.food = food);
    }
    let Some(p) = s.players.get_mut(&id) else { return };
    let v = &mut p.vitals;
    v.food_timer += 1;
    let hurt_now = heals && v.health < max;
    if v.food >= 20 && v.saturation > 0.0 && hurt_now {
        if v.food_timer >= 10 {
            v.food_timer = 0;
            let used = v.saturation.min(6.0);
            v.exhaustion = (v.exhaustion + used).min(40.0);
            heal(s, id, used / 6.0);
        }
    } else if v.food >= 18 && hurt_now {
        if v.food_timer >= 80 {
            v.food_timer = 0;
            v.exhaustion = (v.exhaustion + 6.0).min(40.0);
            heal(s, id, 1.0);
        }
    } else if v.food <= 0 {
        if v.food_timer >= 80 {
            v.food_timer = 0;
            if v.health > 10.0 || difficulty == 3 || v.health > 1.0 && difficulty == 2 {
                hurt(s, id, 1.0, Cause::new(damage_type::STARVE));
            }
        }
    } else {
        v.food_timer = 0;
    }
    if difficulty == 0
        && heals
        && let Some(p) = s.players.get_mut(&id)
    {
        if age % 10 == 0 {
            p.vitals.food = (p.vitals.food + 1).min(20);
        }
        if age % 20 == 0 {
            p.vitals.saturation = (p.vitals.saturation + 1.0).min(20.0);
            heal(s, id, 1.0);
        }
    }
}

/// Is a point below the surface of a fluid (1 water, 2 lava)?
pub fn submerged(w: &World, p: Vec3, kind: u8) -> bool {
    let at = block_pos(p);
    let i = info(w.get(at));
    if i.fluid_kind() != kind {
        return false;
    }
    let above = info(w.get((at.0, at.1 + 1, at.2))).fluid_kind() == kind;
    above || p[1] - (at.1 as f64) < i.fluid_amount() as f64 / 9.0
}

/// What a body touches.
#[derive(Default)]
struct Around {
    water: bool,
    lava: bool,
    /// Damage per hit of the hottest fire touched.
    fire: f32,
    campfire: f32,
    cactus: bool,
    berries: bool,
    powder_snow: bool,
    /// Ladders, webs, water...: falling stops here.
    soft: bool,
    drowning: bool,
    choking: bool,
}
fn around(w: &World, b: &Body) -> Around {
    let mut a = Around::default();
    let area = crate::physics::body_box(b);
    let (lo, hi) = (block_pos(area.min.map(|c| c + 1e-5)), block_pos(area.max.map(|c| c - 1e-5)));
    for x in lo.0..=hi.0 {
        for y in lo.1..=hi.1 {
            for z in lo.2..=hi.2 {
                let state = w.get((x, y, z));
                let i = info(state);
                if state == 0 {
                    continue;
                }
                if i.fluid_kind() != 0 && area.min[1] < y as f64 + i.fluid_amount() as f64 / 9.0 {
                    a.water |= i.fluid_kind() == 1;
                    a.lava |= i.fluid_kind() == 2;
                }
                match i.block {
                    block::FIRE => a.fire = a.fire.max(1.0),
                    block::SOUL_FIRE => a.fire = 2.0,
                    block::CAMPFIRE if gourd_data::prop_on(state, "lit") => a.campfire = 1.0,
                    block::SOUL_CAMPFIRE if gourd_data::prop_on(state, "lit") => a.campfire = 2.0,
                    block::SWEET_BERRY_BUSH => a.berries |= gourd_data::prop_int(state, "age") > 0,
                    block::POWDER_SNOW => a.powder_snow = true,
                    _ => {}
                }
                a.soft |= tagged!(state, "fall_damage_resetting") || tagged!(state, "climbable");
            }
        }
    }
    // cacti are slightly smaller than a block, so touching them means standing right next to one
    let near = gourd_data::Aabb { min: area.min.map(|c| c - 0.01), max: area.max.map(|c| c + 0.01) };
    let (lo, hi) = (block_pos(near.min), block_pos(near.max));
    a.cactus = (lo.0..=hi.0).any(|x| {
        (lo.1..=hi.1).any(|y| {
            (lo.2..=hi.2).any(|z| {
                info(w.get((x, y, z))).block == block::CACTUS
                    && near.min[0] < x as f64 + 0.9375
                    && near.max[0] > x as f64 + 0.0625
                    && near.min[2] < z as f64 + 0.9375
                    && near.max[2] > z as f64 + 0.0625
            })
        })
    });
    let eye = b.eye();
    let state = w.get(block_pos(eye));
    a.drowning = info(state).block != block::BUBBLE_COLUMN && submerged(w, eye, 1);
    a.choking = crate::physics::chokes(w, b);
    a
}

/// Sets an entity on fire for at least this many ticks.
pub fn ignite(s: &mut Server, id: EntityId, ticks: i32) {
    if s.players.get(&id).is_some_and(|p| !p.can_be_hurt()) {
        return;
    }
    if let Some(b) = s.body_mut(id).filter(|b| !b.ty().fire_immune) {
        let ticks = if b.ty().attributes.is_empty() { ticks } else { (ticks as f64 * attribute(b, attr::BURNING_TIME)).ceil() as i32 };
        b.living.fire = b.living.fire.max(ticks);
        b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 0, true);
    }
}

pub fn tick(s: &mut Server) {
    let mut ids: Vec<EntityId> = s.players.keys().copied().collect();
    for w in &mut s.worlds {
        ids.extend(w.ask(|w, id, e| match &e.kind {
            Kind::Mob(m) if m.health > 0.0 && !calm(w, &mut e.body) => Some(id),
            _ => None,
        }));
    }
    for id in ids {
        let who = if s.players.contains_key(&id) { Culprit::Player(id) } else { Culprit::Entity(id) };
        s.contained(who, |s| {
            if health(s, id).is_some_and(|h| h > 0.0) {
                effects::tick(s, id);
                tick_surroundings(s, id);
            }
        });
    }
    let ids: Vec<EntityId> = s.players.keys().copied().collect();
    for id in ids {
        s.contained(Culprit::Player(id), |s| tick_player(s, id));
    }
    crate::sleep::tick(s);
}

/// Fire, fluids, breath, cold and blocks that hurt.
/// `tick_surroundings` for a mob that has nothing to fear where it is, which is nearly all of them. False if it does.
fn calm(w: &World, b: &mut Body) -> bool {
    let l = &b.living;
    if l.fire > 0 || l.frozen > 0 || !l.effects.is_empty() || b.pos[1] < (w.dim.min_y() - 64) as f64 {
        return false;
    }
    let plain = crate::physics::look_around(w, b);
    let a = if plain { Around::default() } else { around(w, b) };
    let below = if plain { 0 } else { w.get(block_pos([b.pos[0], b.pos[1] - 0.2, b.pos[2]])) };
    let harmed = a.lava || a.fire > 0.0 || a.campfire > 0.0 || a.cactus || a.berries || a.powder_snow || a.choking;
    let falls = b.on_ground && b.fall_distance > 0.0 && !a.water && !a.soft;
    if harmed || falls || b.on_ground && info(below).block == block::MAGMA_BLOCK {
        return false;
    }
    if a.drowning && !in_tag("entity_type", "can_breathe_under_water", b.kind) {
        return false;
    }
    if a.water || a.soft {
        b.fall_distance = 0.0;
    }
    let l = &mut b.living;
    l.hurt_time = (l.hurt_time - 1).max(0);
    l.air = (l.air + 4).min(300);
    let air = l.air;
    b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 0, false);
    b.meta.set(metadata::ENTITY_DATA_AIR_SUPPLY_ID, |p| p.varint(air));
    b.meta.set(metadata::ENTITY_DATA_TICKS_FROZEN, |p| p.varint(0));
    true
}
fn tick_surroundings(s: &mut Server, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    let ty = b.ty();
    let w = s.world(b.dim);
    let mut a = around(w, b);
    if let Some(p) = s.players.get(&id) {
        let eye = match pose(w, p) {
            5 => 1.27,
            1 | 3 | 4 => 0.4,
            _ => b.ty().eye,
        };
        let eye = [b.pos[0], b.pos[1] + eye * b.scale, b.pos[2]];
        a.choking = p.vitals.sleeping.is_none() && crate::physics::smothers(w, eye, b.ty().width * b.scale);
    }
    let below = w.get(block_pos([b.pos[0], b.pos[1] - 0.2, b.pos[2]]));
    let mortal = s.players.get(&id).is_none_or(|p| p.can_be_hurt());
    let rain = b.living.fire > 0 && s.rains_on(b.dim, block_pos(b.eye()));
    let breathes = !in_tag("entity_type", "can_breathe_under_water", b.kind);
    let deep_lungs = [effect::WATER_BREATHING, effect::CONDUIT_POWER, effect::BREATH_OF_THE_NAUTILUS].iter().any(|e| effects::has(b, *e));
    a.drowning &= mortal && breathes && !deep_lungs;
    let warm =
        b.equipment[2..].iter().any(|i| in_tag("item", "freeze_immune_wearables", i.id)) || in_tag("entity_type", "immune_to_freezing", b.kind);
    let respiration = attribute(b, attr::OXYGEN_BONUS);
    let sneaking = s.players.get(&id).is_some_and(|p| p.sneaking);
    let (dim, pos, age, on_ground) = (b.dim, b.pos, b.age, b.on_ground);
    let moved = b.vel[0] != 0.0 || b.vel[2] != 0.0 || s.players.get(&id).is_some_and(|p| p.vitals.last_step != [0.0; 3]);

    let b = s.body_mut(id).unwrap();
    let l = &mut b.living;
    l.hurt_time = (l.hurt_time - 1).max(0);
    if a.water || a.lava || a.soft || effects::has(b, effect::LEVITATION) || effects::has(b, effect::SLOW_FALLING) {
        b.fall_distance = 0.0;
    }
    let l = &mut b.living;
    let mut hits: Vec<(f32, u16)> = vec![];
    if mortal {
        if a.lava {
            hits.push((4.0, damage_type::LAVA));
        }
        if a.fire > 0.0 {
            hits.push((a.fire, damage_type::IN_FIRE));
        }
        if a.campfire > 0.0 {
            hits.push((a.campfire, damage_type::CAMPFIRE));
        }
        if a.cactus {
            hits.push((1.0, damage_type::CACTUS));
        }
        if a.berries && moved && !matches!(ty.name, "fox" | "bee") {
            hits.push((1.0, damage_type::SWEET_BERRY_BUSH));
        }
        if a.choking {
            hits.push((1.0, damage_type::IN_WALL));
        }
        if on_ground && info(below).block == block::MAGMA_BLOCK && !sneaking {
            hits.push((1.0, damage_type::HOT_FLOOR));
        }
        if l.fire > 0 && l.fire % 20 == 0 && !a.lava {
            hits.push((1.0, damage_type::ON_FIRE));
        }
        if pos[1] < (dim.min_y() - 64) as f64 {
            hits.push((4.0, damage_type::OUT_OF_WORLD));
        }
    }
    let burned = l.fire > 0;
    if a.water || a.powder_snow || rain || !mortal {
        l.fire = 0;
    } else {
        l.fire -= (l.fire > 0) as i32;
    }
    if a.drowning {
        if respiration <= 0.0 || rand::random::<f64>() < 1.0 / (respiration + 1.0) {
            l.air -= 1;
        }
        if l.air <= -20 {
            l.air = 0;
            hits.push((2.0, damage_type::DROWN));
        }
    } else {
        l.air = (l.air + 4).min(300);
    }
    if a.powder_snow && !warm && mortal {
        l.frozen = (l.frozen + 1).min(140);
    } else {
        l.frozen = (l.frozen - 2).max(0);
    }
    if l.frozen >= 140 && age % 40 == 0 {
        hits.push((1.0, damage_type::FREEZE));
    }
    let (fire, air, frozen) = (l.fire > 0, l.air, l.frozen);
    b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 0, fire && !ty.fire_immune);
    b.meta.set(metadata::ENTITY_DATA_AIR_SUPPLY_ID, |p| p.varint(air));
    b.meta.set(metadata::ENTITY_DATA_TICKS_FROZEN, |p| p.varint(frozen));
    if burned && !fire && (a.water || rain) {
        s.sound(dim, pos, sound::ENTITY_GENERIC_EXTINGUISH_FIRE, 7, 0.7, 1.6, None);
    }
    if a.lava || a.fire > 0.0 {
        ignite(s, id, if a.lava { 300 } else { 160 });
    }
    // mobs fall by `move_body`, players report their movement
    if !s.players.contains_key(&id) && on_ground {
        land(s, id);
    }
    for (amount, kind) in hits {
        if hurt(s, id, amount, Cause::new(kind)) && kind == damage_type::DROWN {
            s.entity_event(id, 67);
        }
    }
}

fn tick_player(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let pose = pose(s.world(p.body.dim), p);
    let Some(p) = s.players.get_mut(&id) else { return };
    p.vitals.swing = p.vitals.swing.saturating_add(1);
    p.vitals.still += 1;
    if p.vitals.still > 2 {
        p.vitals.last_step = [0.0; 3];
    }
    if !p.body.push {
        p.body.vel = [0.0; 3];
    }
    if p.dead {
        p.vitals.death_time += 1;
        send_health(p);
        return crate::mining::tick(s, id);
    }
    p.body.meta.set(metadata::ENTITY_DATA_POSE, |m| m.varint(pose));
    p.vitals.cooldowns.retain(|_, end| *end > s.tick);
    if p.can_be_hurt() {
        tick_food(s, id);
    }
    crate::mining::tick(s, id);
    crate::using::tick(s, id);
    let Some(p) = s.players.get_mut(&id) else { return };
    let absorption = p.body.living.absorption;
    p.body.meta.set(metadata::PLAYER_DATA_PLAYER_ABSORPTION_ID, |k| k.f32(absorption));
    send_health(p);
    send_attributes(s, id);
}
/// Pose other players see: 0 standing, 1 gliding, 2 sleeping, 3 swimming or crawling, 4 riptide, 5 sneaking.
fn pose(w: &World, p: &crate::player::Player) -> i32 {
    let b = &p.body;
    let wanted = match () {
        _ if p.vitals.sleeping.is_some() => return 2,
        _ if p.vitals.gliding.is_some() => return 1,
        _ if p.sprinting && !p.flying && b.vehicle.is_none() && submerged(w, b.eye(), 1) => return 3,
        _ if p.vitals.spin > 0 => return 4,
        _ if p.sneaking && !p.flying => 5,
        _ => 0,
    };
    // whoever doesn't fit bends down like the client does
    let fits = |height: f64| {
        let r = b.ty().width * b.scale / 2.0 - 1e-3;
        let area = gourd_data::Aabb {
            min: [b.pos[0] - r, b.pos[1] + 1e-3, b.pos[2] - r],
            max: [b.pos[0] + r, b.pos[1] + height * b.scale - 1e-3, b.pos[2] + r],
        };
        crate::physics::is_free(w, area)
    };
    let free = p.gamemode == crate::player::GameMode::Spectator || b.vehicle.is_some();
    match wanted {
        _ if free || fits(if wanted == 5 { 1.5 } else { 1.8 }) || !fits(0.6) => wanted,
        _ if fits(1.5) => 5,
        _ => 3,
    }
}

/// Fall damage when a body touches the ground.
pub(crate) fn land(s: &mut Server, id: EntityId) {
    let Some(b) = s.body_mut(id).filter(|b| b.fall_distance > 0.0) else { return };
    let distance = b.fall_distance;
    let (dim, pos) = (b.dim, b.pos);
    crate::progress::landed(s, id, distance);
    let Some(b) = s.body(id) else { return };
    let safe = attribute(b, attr::SAFE_FALL_DISTANCE);
    let multiplier = attribute(b, attr::FALL_DAMAGE_MULTIPLIER);
    let ground = s.block(dim, block_pos([pos[0], pos[1] - 0.2, pos[2]]));
    let sneaking = s.players.get(&id).is_some_and(|p| p.sneaking);
    let damage = (fall_factor(ground, sneaking) * multiplier * (distance + 1e-6 - safe)).floor();
    if damage > 0.0 && hurt(s, id, damage as f32, Cause::new(damage_type::FALL)) {
        let player = s.players.contains_key(&id);
        let sound = match (player, damage > 4.0) {
            (true, true) => sound::ENTITY_PLAYER_BIG_FALL,
            (true, false) => sound::ENTITY_PLAYER_SMALL_FALL,
            (false, true) => sound::ENTITY_GENERIC_BIG_FALL,
            (false, false) => sound::ENTITY_GENERIC_SMALL_FALL,
        };
        s.sound(dim, pos, sound, if player { 7 } else { 6 }, 1.0, 1.0, None);
    }
    if let Some(b) = s.body_mut(id) {
        b.fall_distance = 0.0;
    }
}
/// How much of a fall a block passes on.
fn fall_factor(ground: State, sneaking: bool) -> f64 {
    match block_of(ground).name {
        "hay_block" | "honey_block" => 0.2,
        "slime_block" if !sneaking => 0.0,
        "powder_snow" | "sweet_berry_bush" | "cobweb" => 0.0,
        n if n.ends_with("_bed") => 0.5,
        _ => 1.0,
    }
}

/// After an accepted movement: fall damage, exhaustion.
pub fn moved(s: &mut Server, id: EntityId, from: Vec3, to: Vec3, on_ground: bool) {
    let Some(p) = s.players.get(&id) else { return };
    let step: Vec3 = std::array::from_fn(|i| to[i] - from[i]);
    let a = around(s.world(p.body.dim), &p.body);
    let floats = p.flying || !p.can_be_hurt() || effects::no_fall(&p.body);
    let p = s.players.get_mut(&id).unwrap();
    let v = &mut p.vitals;
    let jumped = v.grounded && !on_ground && step[1] > 0.0;
    v.grounded = on_ground;
    v.still = 0;
    let before = std::mem::replace(&mut v.last_step, step);
    if v.gliding.is_some() && step[1] > -0.5 {
        p.body.fall_distance = 1.0;
    }
    if a.water || a.lava || a.soft || floats {
        p.body.fall_distance = 0.0;
    } else if step[1] < 0.0 {
        p.body.fall_distance -= step[1];
    }
    let (sprinting, gliding) = (p.sprinting, p.vitals.gliding.is_some());
    if gliding && step != [0.0; 3] {
        let lost = before[0].hypot(before[2]) - step[0].hypot(step[2]);
        let damage = lost * 10.0 - 3.0;
        let wall = crate::physics::body_box(&s.players[&id].body);
        let wall = gourd_data::Aabb { min: wall.min.map(|c| c - 0.05), max: wall.max.map(|c| c + 0.05) };
        if damage > 0.0 && !crate::physics::is_free(s.world(s.players[&id].body.dim), wall) {
            hurt(s, id, damage as f32, Cause::new(damage_type::FLY_INTO_WALL));
        }
    }
    crate::progress::moved(s, id, from, to, jumped);
    if on_ground {
        land(s, id);
    }
    let flat = step[0].hypot(step[2]) as f32;
    let used = if a.water {
        0.01 * (flat.hypot(step[1] as f32))
    } else if on_ground && sprinting {
        0.1 * flat
    } else {
        0.0
    };
    exhaust(
        s,
        id,
        used + if !jumped {
            0.0
        } else if sprinting {
            0.2
        } else {
            0.05
        },
    );
    if jumped {
        crate::plugins::hooks::jump(s, id);
    }
}

impl Server {
    /// Moves any entity within its dimension at once.
    pub fn move_entity(&mut self, id: EntityId, to: Vec3) {
        if let Some(p) = self.players.get(&id) {
            let (yaw, pitch) = (p.body.yaw, p.body.pitch);
            self.teleport(id, to, yaw, pitch);
        } else if let Some(b) = self.body_mut(id) {
            b.pos = to;
            b.fall_distance = 0.0;
        }
    }
}

/// Survival digging; `finish` is false when it starts.
pub fn dig(s: &mut Server, id: EntityId, pos: BlockPos, finish: bool) {
    crate::mining::dig(s, id, pos, finish);
}
/// Right click with an item in the air: food, buckets, bows...
pub fn use_item(s: &mut Server, id: EntityId, hand: i32) {
    crate::using::start(s, id, hand);
}
/// The client let go of the use button.
pub fn release_item(s: &mut Server, id: EntityId) {
    crate::using::release(s, id);
}
/// Bed, elytra and riding actions, see `play.rs`.
pub fn player_command(s: &mut Server, id: EntityId, action: i32) {
    match action {
        0 => crate::sleep::wake(s, id),
        5 => crate::cargo::open_ridden(s, id),
        6 => crate::using::start_gliding(s, id),
        _ => {}
    }
}

/// Where a player comes back to life, and whether their own spawn point is unusable.
pub fn respawn_point(s: &mut Server, id: EntityId) -> (Dim, Vec3, bool) {
    let own = s.players.get(&id).and_then(|p| p.vitals.respawn);
    if let Some(r) = own
        && let Some(at) = crate::sleep::respawn_place(s, r)
    {
        return (r.dim, at, false);
    }
    (Dim::Overworld, spawn_place(s), own.is_some())
}
/// Where somebody without a bed appears: anywhere on the ground within `respawn_radius` of the world's spawn.
pub fn spawn_place(s: &mut Server) -> Vec3 {
    let (x, y, z) = s.spawn;
    let radius = s.rules.respawn_radius.clamp(0, 128);
    let middle = [x as f64 + 0.5, y as f64, z as f64 + 0.5];
    s.load_chunk_now(Dim::Overworld, (x >> 4, z >> 4));
    let w = s.world(Dim::Overworld);
    let room = |[x, y, z]: Vec3| gourd_data::Aabb { min: [x - 0.3, y, z - 0.3], max: [x + 0.3, y + 1.8, z + 0.3] };
    let free = |at: Vec3| {
        crate::physics::is_free(w, room(at)) && [0.0, 1.0].iter().all(|up| info(w.get(block_pos([at[0], at[1] + up, at[2]]))).fluid_kind() == 0)
    };
    let ground = |(x, z): (i32, i32)| {
        let y = w.chunk_at((x, 0, z))?.surface(x, z);
        let at = [x as f64 + 0.5, y as f64, z as f64 + 0.5];
        (info(w.get((x, y - 1, z))).face_sturdy(1) && free(at) && w.border.contains(at[0], at[2])).then_some(at)
    };
    let any = || (x + rand::random_range(-radius..=radius), z + rand::random_range(-radius..=radius));
    let found = if radius == 0 { None } else { (0..200).find_map(|_| ground(any())) };
    // the exact spot may have been built over
    let above = |at: Vec3| (0..w.dim.min_y() + w.dim.height() - y).map(|up| [at[0], at[1] + up as f64, at[2]]).find(|at| free(*at));
    found.or_else(|| above(middle)).unwrap_or(middle)
}

/// The respawn button.
pub fn respawn(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id).filter(|p| p.dead) else { return };
    let point = p.vitals.respawn;
    let (dim, pos, missing) = respawn_point(s, id);
    let mut e = Event::Respawn { player: id, place: None };
    s.fire(&mut e);
    let (dim, pos, yaw, pitch) = match e {
        Event::Respawn { place: Some(place), .. } => place,
        _ => (dim, pos, 0.0, 0.0),
    };
    let Some(p) = s.players.get_mut(&id).filter(|p| p.dead) else { return };
    let left = (p.body.dim, p.body.pos);
    p.vitals = Vitals { respawn: point.filter(|_| !missing), ..p.vitals.reborn() };
    p.dead = false;
    p.body.portal.stay();
    p.sprinting = false;
    p.sneaking = false;
    p.body.living = Default::default();
    p.body.vel = [0.0; 3];
    p.body.on_ground = false;
    let skin = p.info.skin_parts;
    p.body.meta = Default::default();
    p.body.meta.set(metadata::AVATAR_DATA_PLAYER_MODE_CUSTOMISATION, |m| m.u8(skin));
    p.body.dim = dim;
    p.body.pos = pos;
    let health = max_health(&p.body);
    p.body.living.hurt_time = 0;
    if missing {
        p.send(Packet::new(s2c::GAME_EVENT).u8(0).f32(0.0));
    }
    set_health(s, id, health);
    s.respawn_packet(id, 0);
    s.teleport(id, pos, yaw, pitch);
    if dim != left.0 {
        crate::plugins::hooks::change_world(s, id, left.0, left.1);
    }
}

/// Lets plugins change or refuse damage.
pub fn ask_damage(s: &mut Server, target: EntityId, amount: f32, cause: Cause) -> Option<f32> {
    let mut e = Event::Damage { target, source: cause.attacker, amount, cancelled: false };
    s.fire_harm(&mut e, Harm { cause: name_of("damage_type", cause.kind), ..Harm::default() });
    if let Event::Damage { amount, cancelled: false, .. } = e { Some(amount) } else { None }
}

/// Kills any living entity without regard to armour or game mode.
pub fn kill(s: &mut Server, id: EntityId) {
    hurt(s, id, f32::MAX, Cause::new(damage_type::GENERIC_KILL));
}

/// Is an elytra (or anything else with the `glider` component) ready to fly?
pub fn can_glide(b: &Body) -> bool {
    let chest = &b.equipment[4];
    !b.on_ground
        && b.vehicle.is_none()
        && crate::stats::component(chest, "glider").is_object()
        && (chest.id != item::ELYTRA || chest.damage() < crate::stats::max_damage(chest) - 1)
        && !effects::has(b, effect::LEVITATION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armor_formula() {
        // full diamond (20 armour, 8 toughness) against a 10 damage hit
        assert!((after_armor(10.0, 20.0, 8.0, 0.0) - 3.0).abs() < 1e-5);
        // strong hits get through weak armour, but at least a fifth of it counts
        assert!((after_armor(40.0, 7.0, 0.0, 0.0) - 40.0 * (1.0 - 1.4 / 25.0)).abs() < 1e-4);
        assert_eq!(after_armor(5.0, 0.0, 0.0, 0.0), 5.0);
    }
    #[test]
    fn levels() {
        assert_eq!((0..16).map(level_cost).sum::<i32>(), 352);
        assert_eq!((level_cost(0), level_cost(15), level_cost(30)), (7, 37, 112));
    }
    #[test]
    fn soft_landings() {
        assert_eq!(fall_factor(gourd_data::state::HAY_BLOCK, false), 0.2);
        assert_eq!((fall_factor(gourd_data::state::SLIME_BLOCK, false), fall_factor(gourd_data::state::SLIME_BLOCK, true)), (0.0, 1.0));
        assert_eq!(fall_factor(gourd_data::state::STONE, false), 1.0);
    }
}
