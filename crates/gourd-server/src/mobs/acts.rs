//! What mobs do to others, carried out after all of them decided.
use super::table::{Shot, Target, def};
use super::{Look, drop_xp, fangs, gifts, looks, raid, spawn_mob, spawn_with, village};
use crate::contain::Culprit;
use crate::entity::{EntityId, Kind, Vec3, distance};
use crate::physics;
use crate::progress::Facts;
use crate::server::Server;
use crate::stats;
use crate::survival::{self, Cause, hurt};
use gourd_data::{attribute, damage_type, effect, entity as e, item, packet::play_s2c as s2c, sound, state};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::BlockPos;
use rand::random_range;

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Melee hit.
    Hit(EntityId),
    /// The environment hurts the mob itself.
    Hurt(u16, f32),
    /// Too many press against it: these.
    Crush(Vec<EntityId>),
    /// Catches fire for some ticks.
    Burn(i32),
    Shoot(Shot, EntityId),
    /// Blows itself up.
    Explode(f32),
    Beam(EntityId),
    Fangs(EntityId),
    SummonVexes,
    /// Has a child with someone.
    Breed(EntityId),
    /// A villager thinks about its life, works, or finds no way to its work.
    Village,
    Work,
    GiveUp,
    /// What kept it busy is over.
    Done,
    /// Entity event shown by clients.
    Event(u8),
    /// Its own noise: sound id and volume.
    Sound(u16, f32),
    EatGrass,
    LayEgg,
    Door(BlockPos, bool),
    /// Turns into another kind.
    Convert(u16),
    /// Untamed horse trying to get rid of its rider.
    Buck,
    /// Dead for long enough.
    Vanish,
}

pub fn run(s: &mut Server, acts: Vec<(EntityId, Act)>) {
    for (id, a) in acts {
        // earlier acts of the same tick may have killed or removed it
        let still_there = s.entity(id).is_none_or(|e| !e.removed && e.mob().is_none_or(super::Mob::alive));
        if still_there || matches!(a, Act::Vanish | Act::Event(_) | Act::Sound(..)) {
            let who = if s.players.contains_key(&id) { Culprit::Player(id) } else { Culprit::Entity(id) };
            s.contained(who, |s| act(s, id, a));
        }
    }
}

fn act(s: &mut Server, id: EntityId, a: Act) {
    let Some(b) = s.body(id) else { return };
    let (dim, pos, kind) = (b.dim, b.pos, b.kind);
    match a {
        Act::Hit(t) => hit(s, id, t),
        Act::Hurt(kind, amount) => drop(hurt(s, id, amount, Cause::new(kind))),
        Act::Crush(mut crowd) => {
            // others of the crowd may have been crushed in this tick, which makes room
            crowd.retain(|c| s.entity(*c).is_none_or(|e| !e.removed && e.mob().is_none_or(super::Mob::alive)));
            if crowd.len() >= s.rules.max_entity_cramming.max(1) as usize {
                hurt(s, id, 6.0, Cause::new(gourd_data::damage_type::CRAMMING));
            }
        }
        Act::Burn(ticks) => survival::ignite(s, id, ticks),
        Act::Shoot(shot, t) => shoot(s, id, shot, t),
        Act::Explode(power) => {
            if let Some(e) = s.entity_mut(id) {
                e.removed = true;
            }
            crate::combat::explode(s, dim, pos, power, false, Some(id));
        }
        Act::Beam(t) => {
            hurt(s, t, 1.0, Cause::by(damage_type::INDIRECT_MAGIC, id));
            let damage = s.body(id).map_or(6.0, |b| b.attribute("attack_damage")) as f32;
            hurt(s, t, damage, Cause::by(damage_type::MOB_ATTACK, id));
            if kind == e::ELDER_GUARDIAN {
                survival::add_effect(s, t, effect::MINING_FATIGUE, 2, 6000);
            }
        }
        Act::Fangs(t) => fangs::summon(s, id, t),
        Act::SummonVexes => {
            s.sound(dim, pos, sound::ENTITY_EVOKER_CAST_SPELL, 5, 1.0, 1.0, None);
            let target = s.mob(id).and_then(|m| m.target);
            for _ in 0..3 {
                let p = [pos[0] + random_range(-2.0..2.0), pos[1] + 1.0, pos[2] + random_range(-2.0..2.0)];
                spawn_with(s, dim, p, e::VEX, |_, m| m.target = target);
            }
        }
        Act::Breed(with) if kind == e::VILLAGER => village::birth(s, id, with),
        Act::Breed(with) => breed(s, id, with),
        Act::Village => village::think(s, id),
        Act::Work => village::work(s, id),
        Act::Done => gifts::done(s, id),
        Act::GiveUp => village::give_up(s, id),
        Act::Event(n) => event(s, id, n),
        Act::Sound(sound, volume) => cry(s, id, sound, volume),
        Act::EatGrass if s.rules.mob_griefing => {
            let p = s.body(id).unwrap().block_pos();
            let below = (p.0, p.1 - 1, p.2);
            let ate = if s.block(dim, p) == state::SHORT_GRASS {
                s.set_block(dim, p, 0);
                true
            } else if s.block(dim, below) == state::GRASS_BLOCK {
                s.level_event(dim, below, 2001, state::GRASS_BLOCK as i32, None);
                s.set_block(dim, below, state::DIRT);
                true
            } else {
                false
            };
            if let Some(m) = s.mob_mut(id).filter(|_| ate) {
                m.look.sheared = false;
                if m.age < 0 {
                    m.age = (m.age + 1200).min(-1);
                }
                m.changed = true;
            }
        }
        Act::EatGrass => {}
        Act::LayEgg => {
            let egg = match s.mob(id).map(|m| gourd_data::name_of("chicken_variant", m.look.variant as u16)) {
                Some("warm") => item::BROWN_EGG,
                Some("cold") => item::BLUE_EGG,
                _ => item::EGG,
            };
            cry(s, id, sound::ENTITY_CHICKEN_EGG, 1.0);
            s.drop_item(dim, pos, [0.0, 0.2, 0.0], ItemStack::new(egg, 1), 10);
        }
        Act::Door(p, open) => {
            let door = s.block(dim, p);
            if gourd_data::block_in_tag(door, "mob_interactable_doors") && gourd_data::prop_on(door, "open") != open {
                let set = |d| gourd_data::with(d, "open", if open { "true" } else { "false" });
                let other = if gourd_data::prop(door, "half") == Some("lower") { (p.0, p.1 + 1, p.2) } else { (p.0, p.1 - 1, p.2) };
                let second = s.block(dim, other);
                s.set_block(dim, p, set(door));
                if gourd_data::block_of(second).id == gourd_data::block_of(door).id {
                    s.set_block(dim, other, set(second));
                }
                s.sound(dim, pos, if open { sound::BLOCK_WOODEN_DOOR_OPEN } else { sound::BLOCK_WOODEN_DOOR_CLOSE }, 4, 1.0, 1.0, None);
            }
        }
        Act::Convert(into) => _ = convert(s, id, into),
        Act::Buck => buck(s, id),
        Act::Vanish => {
            event(s, id, 60);
            if let Some(e) = s.entity_mut(id) {
                e.removed = true;
            }
        }
    }
}

pub fn event(s: &Server, id: EntityId, n: u8) {
    s.send_watchers(id, Packet::new(s2c::ENTITY_EVENT).i32(id).u8(n), false);
}
/// A noise made by a mob; babies sound higher.
pub fn cry(s: &Server, id: EntityId, sound: u16, volume: f32) {
    let (Some(b), Some(m)) = (s.body(id), s.mob(id)) else { return };
    let category = if b.ty().category == "monster" { 5 } else { 6 };
    let pitch = random_range(0.8..1.2) + if m.baby() { 0.5 } else { 0.0 };
    s.sound(b.dim, b.pos, sound, category, volume, pitch, None);
}

fn hit(s: &mut Server, id: EntityId, target: EntityId) {
    let (Some(b), Some(t)) = (s.body(id), s.body(target)) else { return };
    if b.dim != t.dim {
        return;
    }
    let (kind, weapon, yaw) = (b.kind, b.equipment[0].clone(), (b.yaw as f64).to_radians());
    let kind_of = if kind == e::BEE { damage_type::STING } else { damage_type::MOB_ATTACK };
    let with = stats::Hit { damage_type: Some(kind_of), target: Some(t.kind), direct: Some(kind) };
    let bonus = |key| stats::enchant_bonus(&weapon, 0, key, with);
    let mut damage = (stats::attribute(b, attribute::ATTACK_DAMAGE) + bonus("damage")) as f32;
    if kind == e::IRON_GOLEM && damage >= 1.0 {
        damage = damage / 2.0 + random_range(0..damage as i32) as f32;
    }
    let push = stats::attribute(b, attribute::ATTACK_KNOCKBACK) + bonus("knockback");
    let (burning, difficulty) = (b.living.fire > 0, s.difficulty());
    s.send_watchers(id, Packet::new(s2c::SWING_ANIMATION).varint(id).varint(0).varint(1).varint(6), false);
    if matches!(kind, e::IRON_GOLEM | e::RAVAGER | e::HOGLIN | e::ZOGLIN | e::WARDEN) {
        event(s, id, 4);
        cry(s, id, if kind == e::IRON_GOLEM { sound::ENTITY_IRON_GOLEM_ATTACK } else { sound::ENTITY_HOGLIN_ATTACK }, 1.0);
    }
    if !hurt(s, target, damage, Cause::by(kind_of, id)) {
        return;
    }
    if let Some(p) = s.players.get(&target) {
        let (owner, dim, pos) = (p.profile.uuid, p.body.dim, p.body.pos);
        set_pets(s, dim, pos, owner, id);
    }
    if push > 0.0 && !matches!(kind, e::IRON_GOLEM | e::HOGLIN | e::ZOGLIN) {
        survival::knockback(s, target, push * 0.5, -yaw.sin(), yaw.cos());
    }
    if matches!(kind, e::IRON_GOLEM | e::HOGLIN | e::ZOGLIN)
        && let Some(t) = s.body_mut(target)
    {
        t.vel[1] += 0.4 * (1.0 - stats::attribute(t, attribute::KNOCKBACK_RESISTANCE)).max(0.0);
        t.push = true;
    }
    crate::combat::burden(s, target, &weapon);
    let zombie = gourd_data::entity_type(kind).supers.contains(&"Zombie");
    if zombie && weapon.is_empty() && burning && random_range(0.0..1.0) < difficulty as f32 * 0.3 {
        survival::ignite(s, target, 40 * difficulty);
    }
    if matches!(kind, e::SLIME | e::MAGMA_CUBE) {
        cry(s, id, sound::ENTITY_SLIME_ATTACK, 1.0);
    }
    if let Some((effect, level, ticks)) = def(kind).and_then(|d| d.hit_effect) {
        // peaceful, easy, normal, hard
        let by_difficulty = |seconds: [i32; 4]| seconds[difficulty.clamp(0, 3) as usize] * 20;
        let ticks = match kind {
            e::CAVE_SPIDER => by_difficulty([0, 0, 7, 15]),
            e::BEE => by_difficulty([0, 0, 10, 18]),
            e::HUSK if !weapon.is_empty() => 0,
            e::HUSK => ticks * difficulty,
            _ => ticks,
        };
        if ticks > 0 {
            survival::add_effect(s, target, effect, level, ticks);
        }
    }
    if kind == e::BEE
        && let Some(e) = s.entity_mut(id)
    {
        let age = e.body.age;
        if let Some(m) = e.mob_mut() {
            m.ai.stung = age + random_range(600..1200);
            (m.target, m.anger, m.changed) = (None, 0, true);
        }
    }
}

fn shoot(s: &mut Server, id: EntityId, shot: Shot, target: EntityId) {
    let (Some(b), Some(t)) = (s.body(id), s.body(target)) else { return };
    let (dim, mut from) = (b.dim, b.eye());
    from[1] -= 0.1;
    let half = t.ty().height * t.scale * 0.5;
    let to = [t.pos[0], t.pos[1] + half, t.pos[2]];
    let flat = (to[0] - from[0]).hypot(to[2] - from[2]);
    // arrows of the same archer differ, and are a bit better on higher difficulties
    let arrow = 2.0 + s.difficulty() as f32 * 0.11 + 0.57425 * (random_range(0.0..1.0) - random_range(0.0..1.0f32));
    // projectile, speed, how much to aim above, spread, damage, sound
    let (kind, speed, rise, spread, damage, sound) = match shot {
        Shot::Bow => (e::ARROW, 1.6, 0.2, 0.06, arrow, sound::ENTITY_SKELETON_SHOOT),
        Shot::Crossbow => (e::ARROW, 1.6, 0.2, 0.06, arrow, sound::ITEM_CROSSBOW_SHOOT),
        Shot::Trident => (e::TRIDENT, 1.6, 0.2, 0.06, 8.0, sound::ENTITY_DROWNED_SHOOT),
        Shot::Potion => (e::SPLASH_POTION, 0.75, 0.2, 0.06, 0.0, sound::ENTITY_WITCH_THROW),
        Shot::Fireballs => (e::SMALL_FIREBALL, 1.0, 0.0, 0.05, 5.0, sound::ENTITY_BLAZE_SHOOT),
        Shot::Ghast => (e::FIREBALL, 1.0, 0.0, 0.0, 6.0, sound::ENTITY_GHAST_SHOOT),
        Shot::Snowball => (e::SNOWBALL, 1.6, 0.2, 0.09, 0.0, sound::ENTITY_SNOW_GOLEM_SHOOT),
        Shot::IceBall => (e::SNOWBALL, 1.4, 0.2, 0.06, 2.0, sound::ENTITY_SNOW_GOLEM_SHOOT),
        Shot::Spit => (e::LLAMA_SPIT, 1.5, 0.2, 0.08, 1.0, sound::ENTITY_LLAMA_SPIT),
        Shot::Skull => (e::WITHER_SKULL, 1.0, 0.0, 0.0, 8.0, sound::ENTITY_WITHER_SHOOT),
        Shot::Bullet => (e::SHULKER_BULLET, 0.5, 0.0, 0.0, 4.0, sound::ENTITY_SHULKER_SHOOT),
        Shot::Wind => (e::BREEZE_WIND_CHARGE, 0.9, 0.0, 0.03, 1.0, sound::ENTITY_BREEZE_SHOOT),
    };
    let dir = physics::normalize([to[0] - from[0], to[1] - from[1] + flat * rise, to[2] - from[2]]);
    if shot == Shot::Ghast {
        (0..3).for_each(|i| from[i] += dir[i] * 3.0);
    }
    let vel: Vec3 = dir.map(|d| (d + random_range(-1.0..=1.0) * spread) * speed);
    cry(s, id, sound, if shot == Shot::Ghast { 5.0 } else { 1.0 });
    let mut item = ItemStack::EMPTY;
    if shot == Shot::Potion {
        // slowness when they are far, otherwise poison or harming
        let potion = match random_range(0..3) {
            _ if flat > 8.0 => "slowness",
            0 => "poison",
            _ => "harming",
        };
        let potion = gourd_data::id_of("potion", potion).unwrap_or(0) as i32;
        item = ItemStack::new(item::SPLASH_POTION, 1);
        item.set_component(gourd_data::component::POTION_CONTENTS, Packet::raw().bool(true).varint(potion).bool(false).varint(0).bool(false));
    }
    crate::combat::shoot_item(s, Some(id), kind, dim, from, vel, damage, item);
}

fn breed(s: &mut Server, a: EntityId, b: EntityId) {
    let (Some(one), Some(two)) = (s.entity(a), s.entity(b)) else { return };
    let (Some(ma), Some(mb)) = (one.mob(), two.mob()) else { return };
    if ma.love <= 0 || mb.love <= 0 {
        return;
    }
    let parent = if rand::random() { ma } else { mb };
    let (dim, pos, kind) = (one.body.dim, one.body.pos, one.body.kind);
    let child = if kind != two.body.kind { e::MULE } else { kind };
    let look = Look { sheared: false, color: mix(ma.look.color, mb.look.color), ..parent.look.clone() };
    let feeder = ma.fed_by.or(mb.fed_by);
    let (tame, owner) = (ma.tame && one.body.ty().supers.contains(&"TamableAnimal"), ma.owner);
    for id in [a, b] {
        if let Some(m) = s.mob_mut(id) {
            (m.love, m.age, m.fed_by) = (0, 6000, None);
        }
    }
    let born = spawn_with(s, dim, pos, child, |_, m| {
        if child != e::MULE {
            m.look = look;
        }
        (m.tame, m.owner, m.persistent) = (tame, owner, true);
        m.make_baby();
    });
    if let Some(p) = feeder {
        crate::progress::count(s, p, "animals_bred", 1);
        crate::progress::trigger(s, p, "bred_animals", Facts { entity: born, parents: Some((a, b)), ..Default::default() });
    }
    drop_xp(s, dim, pos, random_range(1..=7));
}
/// Wool colour of a lamb: the dyes mixed if there is a recipe for it, else one of the parents'.
fn mix(a: u8, b: u8) -> u8 {
    const MIXES: [(u8, u8, u8); 9] = [(0, 14, 6), (0, 11, 3), (0, 15, 8), (0, 8, 7), (0, 13, 5), (15, 0, 7), (11, 13, 9), (11, 14, 10), (4, 14, 1)];
    let (lo, hi) = (a.min(b), a.max(b));
    let made = MIXES.iter().find(|m| (m.0, m.1) == (lo, hi)).map(|m| m.2);
    made.unwrap_or(if rand::random() { a } else { b })
}

pub fn convert(s: &mut Server, id: EntityId, into: u16) -> Option<EntityId> {
    gifts::spill(s, id);
    super::dismount(s, id);
    for rider in s.body(id).map_or(vec![], |b| b.passengers.clone()) {
        super::dismount(s, rider);
    }
    let old = s.entity_mut(id)?;
    old.removed = true;
    let own = matches!(into, e::WITCH | e::ZOMBIFIED_PIGLIN);
    let (dim, pos, yaw, gear, leash) = (old.body.dim, old.body.pos, old.body.yaw, old.body.equipment.clone(), old.body.leash);
    let kept = ["drop_chances", "CanPickUpLoot"].map(|k| (k, old.body.nbt.get(k).cloned()));
    let m = old.mob()?;
    let (small, name, persistent, villager, age) = (m.small, m.name.clone(), m.persistent, m.villager.clone(), m.age);
    let healer = m.cure.and_then(|c| c.1);
    let new = spawn_with(s, dim, pos, into, |b, m| {
        (b.yaw, b.leash) = (yaw, leash);
        if !own {
            b.equipment = gear;
        }
        kept.into_iter().filter_map(|(k, v)| Some((k, v?))).for_each(|(k, v)| b.nbt.set(k, v));
        // villagers grow up, their undead cousins don't
        m.small = into != e::VILLAGER && (small || into == e::ZOMBIE_VILLAGER && age < 0);
        m.age = if into == e::VILLAGER && small { -24000 } else { 0 };
        (m.name, m.persistent) = (name, persistent);
        m.villager = if own { None } else { villager.or(m.villager.take()) };
        if let Some(v) = m.villager.as_mut().filter(|_| into != e::VILLAGER) {
            v.life.leave();
        }
    });
    if into == e::DROWNED {
        s.sound(dim, pos, sound::ENTITY_ZOMBIE_CONVERTED_TO_DROWNED, 5, 1.0, 1.0, None);
    }
    if let Some(new) = new.filter(|_| into == e::VILLAGER) {
        survival::add_effect(s, new, effect::NAUSEA, 0, 200);
        s.level_event(dim, crate::entity::block_pos(pos), 1027, 0, None);
        let healer = s.players.values().find(|p| Some(p.profile.uuid) == healer).map(|p| p.body.id);
        if let Some(p) = healer {
            let uuid = s.players[&p].profile.uuid;
            village::remember(s, new, uuid, village::Deed::Cured);
            crate::progress::trigger(s, p, "cured_zombie_villager", Facts { entity: Some(new), ..Default::default() });
        }
    }
    new
}

fn buck(s: &mut Server, id: EntityId) {
    let Some(e) = s.entity_mut(id) else { return };
    let Some(rider) = e.body.passengers.first().copied() else { return };
    let Some(m) = e.mob_mut() else { return };
    let tame = random_range(0..100) < m.temper && (!s.players.contains_key(&rider) || crate::plugins::hooks::tame(s, rider, id));
    let Some(m) = s.mob_mut(id) else { return };
    if tame {
        (m.tame, m.changed, m.persistent) = (true, true, true);
        let owner = s.players.get(&rider).map(|p| p.profile.uuid);
        if let Some(m) = s.mob_mut(id) {
            m.owner = owner;
        }
        event(s, id, 7);
        crate::progress::trigger(s, rider, "tame_animal", Facts { entity: Some(id), ..Default::default() });
    } else {
        m.temper += 5;
        super::dismount(s, rider);
        event(s, id, 6);
        cry(s, id, sound::ENTITY_HORSE_ANGRY, 1.0);
    }
}

/// Whose doing it is: the player itself, or the owner of a tame wolf if they are here. The first says whether it counts as a player's.
pub fn master(s: &Server, attacker: Option<EntityId>) -> (bool, Option<EntityId>) {
    let Some(a) = attacker else { return (false, None) };
    if s.players.contains_key(&a) {
        return (true, Some(a));
    }
    let wolf = s.body(a).is_some_and(|b| b.kind == e::WOLF);
    let Some(m) = s.mob(a).filter(|m| wolf && m.tame) else { return (false, None) };
    (true, s.players.values().find(|p| Some(p.profile.uuid) == m.owner).map(|p| p.body.id))
}
/// Called by `survival::hurt` after a mob lost health: it gets angry or runs.
pub fn on_hurt(s: &mut Server, id: EntityId, cause: Cause) {
    let by_player = cause.attacker.is_some_and(|a| s.players.contains_key(&a));
    if cause.attacker.is_some() {
        gifts::disturbed(s, id, by_player);
    }
    // creative players are not worth fighting
    let foe = cause.attacker.filter(|a| *a != id && s.players.get(a).is_none_or(|p| p.can_be_hurt()));
    let counts = master(s, cause.attacker).0;
    let owner = foe.and_then(|f| s.players.get(&f)).map(|p| p.profile.uuid);
    let universal = s.rules.universal_anger;
    let Some(e) = s.entity_mut(id) else { return };
    let (kind, dim, pos, age) = (e.body.kind, e.body.dim, e.body.pos, e.body.age);
    let (Some(d), Some(m)) = (def(kind), e.mob_mut()) else { return };
    m.ai.panic = 100;
    m.love = 0;
    m.idle = 0;
    if counts {
        m.hit_by_player = Some(age);
    }
    if m.sitting && kind != e::PARROT {
        (m.sitting, m.changed) = (false, true);
    }
    let Some(foe) = foe else { return };
    m.last_attacker = Some(foe);
    let own = m.tame && owner.is_some() && m.owner == owner;
    if let Some(group) = d.targets.iter().find_map(|t| if let Target::Revenge(g) = t { Some(*g) } else { None })
        && !own
    {
        let tame = m.tame;
        let rage_all = universal && by_player;
        if rage_all {
            rage(m)
        } else {
            anger(m, foe)
        }
        if group {
            for e in s.world_mut(dim).entities.values_mut() {
                let near = e.body.kind == kind && distance(e.body.pos, pos) < 20.0;
                if let Some(m) =
                    e.mob_mut().filter(|m| near && m.target.is_none() && m.tame == tame && m.alive() && m.owner.is_none_or(|o| Some(o) != owner))
                {
                    if rage_all { rage(m) } else { anger(m, foe) }
                }
            }
        }
    }
    // pets fight whoever their owner fights
    let (attacker, victim) = (s.players.get(&foe).map(|p| p.profile.uuid), id);
    if let Some(owner) = attacker {
        set_pets(s, dim, pos, owner, victim);
    }
    if kind == e::VILLAGER {
        event(s, id, 13);
        if let Some(uuid) = attacker {
            village::remember(s, id, uuid, village::Deed::Hurt);
        }
        for e in s.world_mut(dim).entities.values_mut() {
            if e.body.kind == e::IRON_GOLEM
                && distance(e.body.pos, pos) < 24.0
                && let Some(m) = e.mob_mut()
            {
                anger(m, foe);
            }
        }
    }
}
pub(super) fn anger(m: &mut super::Mob, foe: EntityId) {
    m.target = Some(foe);
    m.grudge = Some(foe);
    m.anger = random_range(400..800);
}
/// Angry at every player rather than the one who did it.
fn rage(m: &mut super::Mob) {
    (m.target, m.grudge, m.anger) = (None, None, random_range(400..800));
}
/// Those who were after a player let it be.
pub fn forgive(s: &mut Server, player: EntityId) {
    let Some((dim, pos)) = s.body(player).map(|b| (b.dim, b.pos)) else { return };
    let apart = |p: Vec3, i: usize| (p[i] - pos[i]).abs();
    let near = |p: Vec3| apart(p, 0).max(apart(p, 2)) <= 32.0 && apart(p, 1) <= 10.0;
    for x in s.world_mut(dim).entities.values_mut().filter(|x| near(x.body.pos)) {
        if let Some(m) = x.mob_mut().filter(|m| m.grudge == Some(player)) {
            (m.target, m.grudge, m.anger) = (None, None, 0);
        }
    }
}
/// Tame wolves near `pos` attack `foe`.
fn set_pets(s: &mut Server, dim: gourd_world::Dim, pos: Vec3, owner: uuid::Uuid, foe: EntityId) {
    if s.mob(foe).is_some_and(|m| m.owner == Some(owner)) || s.body(foe).is_some_and(|b| matches!(b.kind, e::CREEPER | e::GHAST)) {
        return;
    }
    for e in s.world_mut(dim).entities.values_mut() {
        let wolf = e.body.kind == e::WOLF && e.body.id != foe && distance(e.body.pos, pos) < 32.0;
        if let Some(m) = e.mob_mut().filter(|m| wolf && m.owner == Some(owner) && !m.sitting && !m.baby()) {
            anger(m, foe);
        }
    }
}

/// A mob ran out of health: animation, loot and experience. It disappears a second later.
/// `drops`: whether it leaves items and experience. `items` are those that a plugin has seen or chosen.
pub fn died(s: &mut Server, id: EntityId, cause: Cause, drops: bool, items: Option<Vec<ItemStack>>) {
    if crate::bosses::died(s, id) {
        return;
    }
    let by_player = master(s, cause.attacker).0;
    let loot = items.unwrap_or_else(|| if drops { loot(s, id, cause) } else { vec![] });
    let Some(entity) = s.entity_mut(id) else { return };
    let (b, Kind::Mob(m)) = (&mut entity.body, &mut entity.kind) else { return };
    if m.dying > 0 {
        return;
    }
    (m.dying, m.health, m.target) = (1, 0.0, None);
    b.meta.set(gourd_data::metadata::ENTITY_DATA_POSE, |p| p.varint(7));
    let (dim, pos, kind) = (b.dim, b.pos, b.kind);
    let (size, baby, small, villager) = (m.look.size, m.baby(), m.small, m.villager.is_some());
    let by_player = by_player || m.hit_by_player.is_some_and(|a| b.age - a < 100);
    // all of it is in the loot already
    b.gear.iter_mut().for_each(|i| *i = ItemStack::EMPTY);
    crate::cargo::unload(b);
    gifts::unload(b);
    let killer = cause.attacker.and_then(|a| s.players.get(&a)).map(|p| p.profile.uuid);
    raid::died(s, id, killer);
    if let Some(killer) = cause.attacker.filter(|a| s.players.contains_key(a)) {
        gifts::thank(s, dim, id, killer);
    }
    super::dismount(s, id);
    for p in s.body(id).map_or(vec![], |b| b.passengers.clone()) {
        super::dismount(s, p);
    }
    event(s, id, 3);

    let cube = matches!(kind, e::SLIME | e::MAGMA_CUBE);
    if cube && size > 1 {
        let half = 0.26 * size as f64 / 2.0;
        for i in 0..random_range(2..=4) {
            let p = [pos[0] + ((i % 2) as f64 - 0.5) * half * 2.0, pos[1] + 0.5, pos[2] + ((i / 2) as f64 - 0.5) * half * 2.0];
            spawn_with(s, dim, p, kind, |b, m| {
                m.look.size = size / 2;
                looks::resize(b, m);
                m.health = m.max;
            });
        }
    }
    if kind == e::VILLAGER
        && let Some(uuid) = cause.attacker.and_then(|a| s.players.get(&a)).map(|p| p.profile.uuid)
    {
        village::witness(s, dim, pos, uuid, village::Deed::Killed);
    }
    // villagers killed by zombies may come back
    if kind == e::VILLAGER
        && villager
        && cause.attacker.and_then(|a| s.body(a)).is_some_and(|a| a.ty().supers.contains(&"Zombie"))
        && random_range(0..2) < s.difficulty() - 1
    {
        convert(s, id, e::ZOMBIE_VILLAGER);
        return;
    }
    let base = def(kind).map_or(0, |d| d.xp) as i32;
    let worth = match kind {
        _ if baby && !small => 0,
        _ if cube => size,
        _ if base == 2 => random_range(1..=3),
        _ if small => base * 5 / 2,
        _ => base,
    };
    let taken = crate::devices::sculk::feed(s, dim, pos, worth);
    for i in loot {
        let r = || random_range(-0.1..0.1);
        s.drop_item(dim, pos, [r(), 0.2, r()], i, 10);
    }
    if by_player && s.rules.mob_drops && !taken && drops && (!baby || small) {
        drop_xp(s, dim, pos, worth);
    }
}

/// What a mob would leave now. Saddles, armour and what it picked up are only there with some luck.
pub fn loot(s: &mut Server, id: EntityId, cause: Cause) -> Vec<ItemStack> {
    let by_player = master(s, cause.attacker).0;
    crate::cargo::fill(s, id, None);
    let Some(crate::entity::Entity { body: b, kind: Kind::Mob(m), .. }) = s.entity(id) else { return vec![] };
    let (kind, size, baby, small, look) = (b.kind, m.look.size, m.baby(), m.small, m.look.clone());
    let by_player = by_player || m.hit_by_player.is_some_and(|a| b.age - a < 100);
    let on_fire = b.meta.get(gourd_data::metadata::ENTITY_DATA_SHARED_FLAGS_ID).and_then(|mut r| r.u8().ok()).unwrap_or(0) & 1 != 0;
    let gear: Vec<ItemStack> = b.gear.to_vec();
    let chances = b.nbt.get("drop_chances");
    let mut worn = vec![];
    for (slot, item) in b.equipment.iter().enumerate().filter(|i| !i.1.is_empty()) {
        // above 1 it always drops, and unharmed: something it was given or picked up
        let chance = chances.and_then(|c| c.f64(super::save::SLOTS[slot])).unwrap_or(0.085);
        if !(by_player || chance > 1.0) || rand::random::<f64>() >= chance {
            continue;
        }
        let mut item = item.clone();
        let max = stats::max_damage(&item);
        if max > 0 && chance <= 1.0 {
            // they didn't take care of their things
            item.set_damage(max - random_range(0..1 + random_range(0..(max - 3).max(1))));
        }
        worn.push(item);
    }
    let mut carried = gifts::carried(b);
    if baby && !small {
        return carried;
    }
    carried.extend(crate::cargo::carried(b));
    let captain = s.body(id).is_some_and(raid::is_captain);
    let tool = cause.attacker.and_then(|a| s.body(a)).map(|a| a.equipment[0].clone());
    let killer = cause.attacker.and_then(|a| s.body(a)).map(|a| a.kind);
    let ctx = crate::loot::Context {
        tool: tool.as_ref(),
        killed_by_player: by_player,
        on_fire,
        entity: Some(kind),
        killer,
        size,
        baby,
        captain,
        ..Default::default()
    };
    let mut loot = if s.rules.mob_drops { crate::loot::roll(gourd_data::entity_type(kind).loot, ctx) } else { vec![] };
    if kind == e::SHEEP && !look.sheared && s.rules.mob_drops {
        // the table asks for the colour, which loot contexts don't know
        loot.retain(|i| !gourd_data::in_tag("item", "wool", i.id));
        loot.push(ItemStack::new(super::interact::wool(look.color), 1));
    }
    if kind == e::WITHER && s.rules.mob_drops {
        loot.push(ItemStack::new(item::NETHER_STAR, 1));
    }
    loot.extend(carried);
    if s.rules.mob_drops {
        loot.extend(gear);
        loot.extend(worn);
    }
    loot
}

/// Lets a mob appear next to another, e.g. for spawn eggs used on a parent.
pub fn spawn_child(s: &mut Server, parent: EntityId) -> Option<EntityId> {
    let e = s.entity(parent)?;
    let (dim, pos, kind) = (e.body.dim, e.body.pos, e.body.kind);
    let look = e.mob()?.look.clone();
    let child = spawn_mob(s, dim, pos, kind)?;
    let m = s.mob_mut(child)?;
    m.look = look;
    if gourd_data::entity_type(kind).supers.contains(&"AgeableMob") {
        m.make_baby();
    } else {
        (m.small, m.changed) = (true, true);
    }
    m.persistent = true;
    Some(child)
}
