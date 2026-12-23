//! What mobs do to others, carried out after all of them decided.
use super::table::{Shot, Target, def};
use super::{Look, looks, orbs, spawn_mob, spawn_with};
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::physics;
use crate::server::Server;
use crate::survival::{self, Cause, hurt};
use gourd_data::{damage_type, effect, entity as e, item, packet::play_s2c as s2c, sound, state};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::BlockPos;
use rand::random_range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// Melee hit.
    Hit(EntityId),
    /// The environment hurts the mob itself.
    Hurt(u16, f32),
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
        if s.body(id).is_some() {
            act(s, id, a);
        }
    }
}

fn act(s: &mut Server, id: EntityId, a: Act) {
    let Some(b) = s.body(id) else { return };
    let (dim, pos, kind) = (b.dim, b.pos, b.kind);
    match a {
        Act::Hit(t) => hit(s, id, t),
        Act::Hurt(kind, amount) => drop(hurt(s, id, amount, Cause::new(kind))),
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
        Act::Fangs(t) => fangs(s, id, t),
        Act::SummonVexes => {
            s.sound(dim, pos, sound::ENTITY_EVOKER_CAST_SPELL, 5, 1.0, 1.0, None);
            let target = s.mob(id).and_then(|m| m.target);
            for _ in 0..3 {
                let p = [pos[0] + random_range(-2.0..2.0), pos[1] + 1.0, pos[2] + random_range(-2.0..2.0)];
                spawn_with(s, dim, p, e::VEX, |_, m| m.target = target);
            }
        }
        Act::Breed(with) => breed(s, id, with),
        Act::Event(n) => event(s, id, n),
        Act::Sound(sound, volume) => cry(s, id, sound, volume),
        Act::EatGrass => {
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
        Act::Convert(into) => convert(s, id, into),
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
    let (kind, damage) = (b.kind, b.attribute("attack_damage") as f32);
    let kind_of = if kind == e::BEE { damage_type::STING } else { damage_type::MOB_ATTACK };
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
    if matches!(kind, e::IRON_GOLEM | e::HOGLIN | e::ZOGLIN)
        && let Some(t) = s.body_mut(target)
    {
        t.vel[1] += 0.4;
        t.push = true;
    }
    if matches!(kind, e::SLIME | e::MAGMA_CUBE) {
        cry(s, id, sound::ENTITY_SLIME_ATTACK, 1.0);
    }
    if let Some((effect, level, ticks)) = def(kind).and_then(|d| d.hit_effect) {
        survival::add_effect(s, target, effect, level, ticks);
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
    // projectile, speed, how much to aim above, spread, damage, sound
    let (kind, speed, rise, spread, damage, sound) = match shot {
        Shot::Bow => (e::ARROW, 1.6, 0.2, 0.06, 2.0, sound::ENTITY_SKELETON_SHOOT),
        Shot::Crossbow => (e::ARROW, 1.6, 0.2, 0.06, 2.0, sound::ITEM_CROSSBOW_SHOOT),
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
    let made = crate::combat::shoot(s, Some(id), kind, dim, from, vel, damage);
    if shot == Shot::Potion
        && let Some(p) = made.and_then(|p| s.body_mut(p))
    {
        // poison from afar, slowness when they run, otherwise harming
        let potion = if flat > 8.0 {
            "slowness"
        } else if random_range(0..3) == 0 {
            "poison"
        } else {
            "harming"
        };
        let mut i = ItemStack::new(item::SPLASH_POTION, 1);
        let id = gourd_data::id_of("potion", potion).unwrap_or(0);
        i.set_component(gourd_data::component::POTION_CONTENTS, Packet::raw().bool(true).varint(id as i32).bool(false).varint(0).bool(false));
        p.meta.set(gourd_data::metadata::THROWABLE_ITEM_PROJECTILE_DATA_ITEM_STACK, |k| k.item(&i));
    }
}

/// A line of fangs towards the target, or a circle when it is close.
fn fangs(s: &mut Server, id: EntityId, target: EntityId) {
    let (Some(b), Some(t)) = (s.body(id), s.body(target)) else { return };
    let (dim, from, to) = (b.dim, b.pos, t.pos);
    let angle = (to[2] - from[2]).atan2(to[0] - from[0]);
    let spots: Vec<(f64, f64)> = if distance(from, to) < 3.0 {
        (0..5).map(|i| (angle + i as f64 * 1.2566, 1.5)).chain((0..8).map(|i| (angle + i as f64 * 0.7854, 2.5))).collect()
    } else {
        (0..16).map(|i| (angle, 1.25 * (i + 1) as f64)).collect()
    };
    cry(s, id, sound::ENTITY_EVOKER_CAST_SPELL, 1.0);
    for (a, d) in spots {
        let (x, z) = (from[0] + a.cos() * d, from[2] + a.sin() * d);
        let w = s.world(dim);
        let floor = (-3..=3).map(|y| (from[1].max(to[1]).floor() as i32 - y, y)).find_map(|(y, _)| {
            let p = (x.floor() as i32, y, z.floor() as i32);
            (!physics::is_free(w, gourd_data::Aabb { min: [x - 0.1, y as f64 - 0.9, z - 0.1], max: [x + 0.1, y as f64 - 0.01, z + 0.1] })
                && w.get(p) == 0)
                .then_some(y)
        });
        if let Some(y) = floor {
            let mut fang = Body::new(e::EVOKER_FANGS, dim, [x, y as f64, z]);
            fang.yaw = a.to_degrees() as f32;
            s.spawn(fang, Kind::Fangs(id));
        }
    }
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
    let (tame, owner) = (ma.tame && one.body.ty().supers.contains(&"TamableAnimal"), ma.owner);
    for id in [a, b] {
        if let Some(m) = s.mob_mut(id) {
            (m.love, m.age) = (0, 6000);
        }
    }
    spawn_with(s, dim, pos, child, |_, m| {
        if child != e::MULE {
            m.look = look;
        }
        (m.tame, m.owner, m.persistent) = (tame, owner, true);
        m.make_baby();
    });
    orbs::drop_xp(s, dim, pos, random_range(1..=7));
}
/// Wool colour of a lamb: the dyes mixed if there is a recipe for it, else one of the parents'.
fn mix(a: u8, b: u8) -> u8 {
    const MIXES: [(u8, u8, u8); 9] = [(0, 14, 6), (0, 11, 3), (0, 15, 8), (0, 8, 7), (0, 13, 5), (15, 0, 7), (11, 13, 9), (11, 14, 10), (4, 14, 1)];
    let (lo, hi) = (a.min(b), a.max(b));
    let made = MIXES.iter().find(|m| (m.0, m.1) == (lo, hi)).map(|m| m.2);
    made.unwrap_or(if rand::random() { a } else { b })
}

pub fn convert(s: &mut Server, id: EntityId, into: u16) {
    let Some(old) = s.entity_mut(id) else { return };
    old.removed = true;
    let (dim, pos, yaw, gear) = (old.body.dim, old.body.pos, old.body.yaw, old.body.equipment.clone());
    let Some(m) = old.mob() else { return };
    let (small, name, persistent, villager, age) = (m.small, m.name.clone(), m.persistent, m.villager.clone(), m.age);
    spawn_with(s, dim, pos, into, |b, m| {
        (b.yaw, b.equipment) = (yaw, gear);
        (m.small, m.name, m.persistent) = (small || into == e::ZOMBIE_VILLAGER && age < 0, name, persistent);
        m.villager = villager.or(m.villager.take());
        if into == e::VILLAGER {
            m.age = if small { -24000 } else { 0 };
        }
    });
    if into == e::DROWNED {
        s.sound(dim, pos, sound::ENTITY_ZOMBIE_CONVERTED_TO_DROWNED, 5, 1.0, 1.0, None);
    }
}

fn buck(s: &mut Server, id: EntityId) {
    let Some(e) = s.entity_mut(id) else { return };
    let Some(rider) = e.body.passengers.first().copied() else { return };
    let Some(m) = e.mob_mut() else { return };
    if random_range(0..100) < m.temper {
        (m.tame, m.changed, m.persistent) = (true, true, true);
        let owner = s.players.get(&rider).map(|p| p.profile.uuid);
        if let Some(m) = s.mob_mut(id) {
            m.owner = owner;
        }
        event(s, id, 7);
    } else {
        m.temper += 5;
        super::dismount(s, rider);
        event(s, id, 6);
        cry(s, id, sound::ENTITY_HORSE_ANGRY, 1.0);
    }
}

/// Called by `survival::hurt` after a mob lost health: it gets angry or runs.
pub fn on_hurt(s: &mut Server, id: EntityId, cause: Cause) {
    let by_player = cause.attacker.is_some_and(|a| s.players.contains_key(&a));
    // creative players are not worth fighting
    let foe = cause.attacker.filter(|a| *a != id && s.players.get(a).is_none_or(|p| p.can_be_hurt()));
    let owner = foe.and_then(|f| s.players.get(&f)).map(|p| p.profile.uuid);
    let Some(e) = s.entity_mut(id) else { return };
    let (kind, dim, pos, age) = (e.body.kind, e.body.dim, e.body.pos, e.body.age);
    let (Some(d), Some(m)) = (def(kind), e.mob_mut()) else { return };
    m.ai.panic = 100;
    m.love = 0;
    m.idle = 0;
    if by_player {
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
        anger(m, foe);
        if group {
            for e in s.world_mut(dim).entities.values_mut() {
                let near = e.body.kind == kind && distance(e.body.pos, pos) < 20.0;
                if let Some(m) =
                    e.mob_mut().filter(|m| near && m.target.is_none() && m.tame == tame && m.alive() && m.owner.is_none_or(|o| Some(o) != owner))
                {
                    anger(m, foe);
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
fn anger(m: &mut super::Mob, foe: EntityId) {
    m.target = Some(foe);
    m.anger = random_range(400..800);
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
pub fn died(s: &mut Server, id: EntityId, cause: Cause) {
    let by_player = cause.attacker.is_some_and(|a| s.players.contains_key(&a));
    let Some(entity) = s.entity_mut(id) else { return };
    let (b, Kind::Mob(m)) = (&mut entity.body, &mut entity.kind) else { return };
    if m.dying > 0 {
        return;
    }
    (m.dying, m.health, m.target) = (1, 0.0, None);
    b.meta.set(gourd_data::metadata::ENTITY_DATA_POSE, |p| p.varint(7));
    let (dim, pos, kind) = (b.dim, b.pos, b.kind);
    let (size, baby, small, look, villager) = (m.look.size, m.baby(), m.small, m.look.clone(), m.villager.is_some());
    let by_player = by_player || m.hit_by_player.is_some_and(|a| b.age - a < 100);
    let on_fire = b.meta.get(gourd_data::metadata::ENTITY_DATA_SHARED_FLAGS_ID).and_then(|mut r| r.u8().ok()).unwrap_or(0) & 1 != 0;
    // saddles, armour and what it picked up
    let gear: Vec<ItemStack> = b.gear.iter().cloned().collect();
    let worn: Vec<ItemStack> = b.equipment.iter().filter(|i| !i.is_empty() && by_player && random_range(0..1000) < 85).cloned().collect();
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
    // villagers killed by zombies may come back
    if kind == e::VILLAGER
        && villager
        && cause.attacker.and_then(|a| s.body(a)).is_some_and(|a| a.ty().supers.contains(&"Zombie"))
        && random_range(0..2) < s.difficulty() - 1
    {
        return convert(s, id, e::ZOMBIE_VILLAGER);
    }
    if baby && !small {
        return;
    }
    let tool = cause.attacker.and_then(|a| s.body(a)).map(|a| a.equipment[0].clone());
    let ctx = crate::loot::Context { tool: tool.as_ref(), killed_by_player: by_player, on_fire, ..Default::default() };
    let mut loot = vec![];
    match kind {
        e::SLIME if size > 1 => {}
        e::MAGMA_CUBE if size == 1 => {}
        _ => loot = crate::loot::roll(gourd_data::entity_type(kind).loot, ctx),
    }
    if kind == e::SHEEP && !look.sheared {
        // the table asks for the colour, which loot contexts don't know
        loot.retain(|i| !gourd_data::in_tag("item", "wool", i.id));
        loot.push(ItemStack::new(super::interact::wool(look.color), 1));
    }
    loot.extend(gear);
    loot.extend(worn);
    for i in loot {
        let r = || random_range(-0.1..0.1);
        s.drop_item(dim, pos, [r(), 0.2, r()], i, 10);
    }
    if by_player {
        let base = def(kind).map_or(0, |d| d.xp) as i32;
        let amount = match kind {
            _ if cube => size,
            _ if base == 2 => random_range(1..=3),
            _ if small => base * 5 / 2,
            _ => base,
        };
        orbs::drop_xp(s, dim, pos, amount);
    }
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
