//! Damage between entities, projectiles, explosions.
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::events::Event;
use crate::physics::{body_box, raycast_solid};
use crate::projectile::{Pickup, Projectile, living_near};
use crate::server::Server;
use crate::stats::{Hit, attribute, component, enchant, enchant_bonus};
use crate::survival::{Cause, exhaust, hurt, ignite, knockback, submerged};
use crate::world::World;
use gourd_data::fast::HashSet;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{Aabb, attribute as attr, block_of, damage_type, effect, enchantment, entity, info, item, metadata, particle, sound, state};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::{BlockPos, Dim};

/// Strength of an attack `ticks` after the last one, 0-1.
pub fn charge(ticks: u32, attack_speed: f64) -> f32 {
    ((ticks as f64 + 0.5) * attack_speed / 20.0).clamp(0.0, 1.0) as f32
}

fn closest(area: &Aabb, to: Vec3) -> Vec3 {
    std::array::from_fn(|i| to[i].clamp(area.min[i], area.max[i]))
}
/// Can a player touch an entity with this box? With some slack for latency.
pub fn in_reach(p: &crate::player::Player, area: &Aabb) -> bool {
    let eye = p.body.eye();
    distance(eye, closest(area, eye)) <= attribute(&p.body, attr::ENTITY_INTERACTION_RANGE) + if p.creative() { 5.0 } else { 3.0 }
}

/// Is it close enough to keep using what it opened?
pub fn within(p: &crate::player::Player, area: &Aabb, extra: f64) -> bool {
    let eye = p.body.eye();
    distance(eye, closest(area, eye)) <= attribute(&p.body, attr::ENTITY_INTERACTION_RANGE) + extra
}

/// Left click on an entity.
pub fn player_attack(s: &mut Server, attacker: EntityId, target: EntityId) {
    let Some(p) = s.players.get(&attacker) else { return };
    let (target, part) = crate::bosses::target_of(s, target);
    let Some(t) = s.body(target) else { return };
    if p.dead || p.gamemode == crate::player::GameMode::Spectator || attacker == target || t.dim != p.body.dim {
        return;
    }
    let area = part.map_or_else(|| body_box(t), |p| p.1);
    if !in_reach(p, &area) {
        return;
    }
    if let Some((part, _)) = part {
        crate::bosses::aim(s, target, part);
    }
    let cause = Cause::by(damage_type::PLAYER_ATTACK, attacker);
    if crate::devices::hurt(s, target, 1.0, cause).is_some() || crate::bosses::crystal::strike(s, target, cause) {
        return;
    }
    if deflect(s, attacker, target) || !crate::survival::is_living(s, target) {
        return;
    }
    let p = &s.players[&attacker];
    let b = &p.body;
    let weapon = p.inventory.held().clone();
    let scale = charge(p.vitals.swing, attribute(b, attr::ATTACK_SPEED));
    let minimum = component(&weapon, "minimum_attack_charge").as_f64().unwrap_or(0.0) as f32;
    if scale < minimum {
        return;
    }
    let kind = component(&weapon, "damage_type").as_str().and_then(|n| gourd_data::id_of("damage_type", n)).unwrap_or(damage_type::PLAYER_ATTACK);
    let t = s.body(target).unwrap();
    let hit = Hit { damage_type: Some(kind), target: Some(t.kind), direct: Some(entity::PLAYER) };
    let (dim, pos, yaw) = (b.dim, b.pos, (b.yaw as f64).to_radians());
    let base = attribute(b, attr::ATTACK_DAMAGE).max(0.0) as f32 * (0.2 + scale * scale * 0.8);
    let extra = enchant_bonus(&weapon, 0, "damage", hit) as f32 * scale;
    let full = scale > 0.9;
    let falling = b.fall_distance > 0.0 && !b.on_ground && b.vehicle.is_none() && !p.flying && !submerged(s.world(dim), b.pos, 1);
    let climbing = gourd_data::block_in_tag(s.block(dim, b.block_pos()), "climbable");
    let (sprinting, on_ground) = (p.sprinting, b.on_ground);
    let crit = full && falling && !climbing && !sprinting && !crate::effects::has(b, effect::BLINDNESS);
    let smash = weapon.id == item::MACE && falling && b.fall_distance > 1.5;
    let fallen = b.fall_distance as f32;
    let dive = if smash { smash_damage(fallen) + enchant(&weapon, enchantment::DENSITY) as f32 * 0.5 * fallen } else { 0.0 };
    let slow = p.vitals.last_step[0].hypot(p.vitals.last_step[2]) < attribute(b, attr::MOVEMENT_SPEED) * 2.5;
    let sweep = full && !crit && !sprinting && on_ground && slow && gourd_data::in_tag("item", "swords", weapon.id);
    let ratio = attribute(b, attr::SWEEPING_DAMAGE_RATIO) as f32;
    let push = enchant_bonus(&weapon, 0, "knockback", hit) + if sprinting && full { 1.0 } else { 0.0 };
    let amount = (base + dive) * if crit { 1.5 } else { 1.0 } + extra;
    let before = crate::survival::health(s, target).unwrap_or(0.0);
    let mut reach = body_box(t);
    (0..3).for_each(|i| (reach.min[i], reach.max[i]) = (reach.min[i] - [1.0, 0.25, 1.0][i], reach.max[i] + [1.0, 0.25, 1.0][i]));
    let noise = |s: &Server, n: u16| s.sound(dim, pos, n, 7, 1.0, 1.0, None);
    s.players.get_mut(&attacker).unwrap().vitals.swing = 0;

    if amount <= 0.0 || !hurt(s, target, amount, Cause::by(if smash { damage_type::MACE_SMASH } else { kind }, attacker)) {
        return noise(s, sound::ENTITY_PLAYER_ATTACK_NODAMAGE);
    }
    if push > 0.0 {
        knockback(s, target, push * 0.5, -yaw.sin(), yaw.cos());
        if let Some(p) = s.players.get_mut(&attacker) {
            p.sprinting = false;
            p.body.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 3, false);
        }
    }
    if sprinting && full {
        noise(s, sound::ENTITY_PLAYER_ATTACK_KNOCKBACK);
    }
    if sweep {
        for (other, at) in living_near(s, dim, pos, 3.0) {
            let Some(b) = s.body(other).filter(|_| other != attacker && other != target && distance(at, pos) < 3.0) else { continue };
            let a = body_box(b);
            let near = (0..3).all(|i| a.min[i] < reach.max[i] && a.max[i] > reach.min[i]);
            let hit = Hit { target: Some(b.kind), ..hit };
            let damage = (1.0 + ratio * base + enchant_bonus(&weapon, 0, "damage", hit) as f32) * scale;
            if near && hurt(s, other, damage, Cause::by(kind, attacker)) {
                knockback(s, other, 0.4, -yaw.sin(), yaw.cos());
                burden(s, other, &weapon);
            }
        }
        noise(s, sound::ENTITY_PLAYER_ATTACK_SWEEP);
        let at = [pos[0] - yaw.sin(), pos[1] + 0.9, pos[2] + yaw.cos()];
        particles(s, dim, particle::SWEEP_ATTACK, at, [-yaw.sin() as f32, 0.0, yaw.cos() as f32], 0.0, 0);
    }
    let animate = |s: &Server, n: u8| s.send_watchers(target, Packet::new(s2c::ANIMATE).varint(target).u8(n), true);
    if crit {
        noise(s, sound::ENTITY_PLAYER_ATTACK_CRIT);
        animate(s, 1);
    } else if !sweep && !(sprinting && full) {
        noise(s, if full { sound::ENTITY_PLAYER_ATTACK_STRONG } else { sound::ENTITY_PLAYER_ATTACK_WEAK });
    }
    if extra > 0.0 && !smash {
        animate(s, 2);
    }
    if smash {
        noise(s, if on_ground { sound::ITEM_MACE_SMASH_GROUND } else { sound::ITEM_MACE_SMASH_AIR });
        if let Some(b) = s.body_mut(attacker) {
            b.fall_distance = 0.0;
            b.vel = [0.0, 0.01, 0.0];
            b.push = true;
        }
    }
    burden(s, target, &weapon);
    let dealt = before - crate::survival::health(s, target).unwrap_or(0.0);
    if dealt > 2.0
        && let Some(b) = s.body(target)
    {
        let at = [b.pos[0], b.pos[1] + b.ty().height * 0.5, b.pos[2]];
        particles(s, dim, particle::DAMAGE_INDICATOR, at, [0.1, 0.0, 0.1], 0.2, (dealt * 0.5) as i32);
    }
    let wear = component(&weapon, "weapon");
    if wear.is_object() {
        crate::progress::used(s, attacker, weapon.id);
        s.wear_equipment(attacker, 0, wear["item_damage_per_attack"].as_i64().unwrap_or(1) as i32);
    }
    exhaust(s, attacker, 0.1);
}
/// What the enchantments of a weapon do to somebody it hit: Fire Aspect and Bane of Arthropods.
pub fn burden(s: &mut Server, target: EntityId, weapon: &ItemStack) {
    let fire = enchant(weapon, enchantment::FIRE_ASPECT);
    if fire > 0 {
        ignite(s, target, fire * 80);
    }
    let bane = enchant(weapon, enchantment::BANE_OF_ARTHROPODS);
    if bane > 0 && s.body(target).is_some_and(|b| gourd_data::in_tag("entity_type", "arthropod", b.kind)) {
        crate::survival::add_effect(s, target, effect::SLOWNESS, 3, rand::random_range(30..=20 + bane * 10));
    }
}
/// Thrust with a spear: hits whatever is in line.
pub fn stab(s: &mut Server, attacker: EntityId) {
    let Some(p) = s.players.get(&attacker).filter(|p| component(p.inventory.held(), "piercing_weapon").is_object()) else { return };
    let (dim, eye, look) = (p.body.dim, p.body.eye(), p.body.look().map(|c| c * 4.5));
    let wall = raycast_solid(s.world(dim), eye, look).map_or(f64::INFINITY, |(_, _, at)| distance(at, eye) / 4.5);
    if let Some((_, target)) = crate::projectile::first_hit(s, dim, eye, look, |e| e == attacker).filter(|h| h.0 < wall) {
        player_attack(s, attacker, target);
        crate::progress::trigger(s, attacker, "spear_mobs", crate::progress::Facts { number: 1, ..Default::default() });
    }
}
/// Bonus of a falling mace.
fn smash_damage(fallen: f32) -> f32 {
    match fallen {
        ..=3.0 => 4.0 * fallen,
        ..=8.0 => 12.0 + 2.0 * (fallen - 3.0),
        _ => 22.0 + fallen - 8.0,
    }
}
/// Hits a fireball back where the player looks.
fn deflect(s: &mut Server, attacker: EntityId, target: EntityId) -> bool {
    let look = s.players[&attacker].body.look();
    let dim = s.players[&attacker].body.dim;
    let Some(e) = s.world_mut(dim).entities.get_mut(&target) else { return false };
    let Kind::Projectile(p) = &mut e.kind else { return false };
    if e.body.kind != entity::FIREBALL && e.body.kind != entity::WIND_CHARGE {
        return false;
    }
    p.owner = Some(attacker);
    p.accel = look.map(|c| c * 0.1);
    e.body.vel = look.map(|c| c * 0.5);
    e.body.push = true;
    true
}
fn particles(s: &Server, dim: Dim, kind: u16, at: Vec3, spread: [f32; 3], speed: f32, count: i32) {
    let k = Packet::new(s2c::LEVEL_PARTICLES).varint(kind as i32).bool(false).bool(false).f64(at[0]).f64(at[1]).f64(at[2]);
    let k = spread.into_iter().chain([speed; 3]).fold(k, |k, v| k.f32(v));
    s.broadcast_near(dim, at, 32.0, k.varint(count).varint(0), None);
}

pub fn tick(s: &mut Server) {
    crate::projectile::tick(s);
    let mut bangs = vec![];
    for w in &mut s.worlds {
        let ids: Vec<EntityId> = w.entities.iter().filter(|(_, e)| matches!(e.kind, Kind::Tnt { .. }) && !e.removed).map(|(i, _)| *i).collect();
        for id in ids {
            let mut b = w.entities[&id].body.clone();
            b.vel[1] -= 0.04;
            crate::physics::move_body(w, &mut b, 0.0);
            b.vel = b.vel.map(|v| v * 0.98);
            if b.on_ground {
                b.vel = [b.vel[0] * 0.7, b.vel[1] * -0.5, b.vel[2] * 0.7];
            }
            let e = w.entities.get_mut(&id).unwrap();
            let Kind::Tnt { fuse, .. } = &mut e.kind else { continue };
            *fuse -= 1;
            let left = *fuse;
            b.meta.set(metadata::PRIMED_TNT_DATA_FUSE_ID, |m| m.varint(left));
            if left <= 0 {
                e.removed = true;
                bangs.push((id, b.dim, [b.pos[0], b.pos[1] + 0.06, b.pos[2]]));
            }
            e.body = b;
        }
    }
    if !s.rules.tnt_explodes {
        return;
    }
    for (id, dim, pos) in bangs {
        explode(s, dim, pos, 4.0, false, Some(id));
    }
}
/// Replaces a TNT block by a lit one that goes off in `fuse` ticks (80 is normal), blamed on `owner`.
/// The caller removes the block.
pub fn prime_tnt(s: &mut Server, dim: Dim, pos: BlockPos, fuse: i32, owner: Option<EntityId>) -> EntityId {
    let at = [pos.0 as f64 + 0.5, pos.1 as f64, pos.2 as f64 + 0.5];
    let mut b = Body::new(entity::TNT, dim, at);
    let angle = rand::random::<f64>() * std::f64::consts::TAU;
    b.vel = [-angle.sin() * 0.02, 0.2, -angle.cos() * 0.02];
    b.meta.set(metadata::PRIMED_TNT_DATA_FUSE_ID, |m| m.varint(fuse));
    b.meta.set(metadata::PRIMED_TNT_DATA_BLOCK_STATE_ID, |m| m.varint(state::TNT as i32));
    s.sound(dim, at, sound::ENTITY_TNT_PRIMED, 4, 1.0, 1.0, None);
    crate::devices::vibration::emit(s, dim, gourd_data::game_event::PRIME_FUSE, at, owner);
    s.spawn(b, Kind::Tnt { fuse, owner })
}

/// Launches a projectile (`gourd_data::entity` id: arrow, snowball, egg, ender_pearl, small_fireball...).
/// Arrows multiply `damage` (2 for bows) by their speed.
pub fn shoot(s: &mut Server, owner: Option<EntityId>, kind: u16, dim: Dim, pos: Vec3, vel: Vec3, damage: f32) -> Option<EntityId> {
    shoot_item(s, owner, kind, dim, pos, vel, damage, ItemStack::EMPTY)
}
/// [`shoot`] with the item it is made of, which matters for potions, tipped arrows and fireworks.
#[allow(clippy::too_many_arguments)]
pub fn shoot_item(
    s: &mut Server,
    owner: Option<EntityId>,
    kind: u16,
    dim: Dim,
    pos: Vec3,
    vel: Vec3,
    damage: f32,
    item: ItemStack,
) -> Option<EntityId> {
    // skeletons keep their arrows
    let pickup = if owner.is_none_or(|o| s.players.contains_key(&o)) { Pickup::Always } else { Pickup::Never };
    let mut p = Projectile { owner, damage, pickup, item: ItemStack { count: 1, ..item }, ..Default::default() };
    if matches!(kind, entity::FIREBALL | entity::SMALL_FIREBALL | entity::WITHER_SKULL | entity::DRAGON_FIREBALL) {
        let len = distance(vel, [0.0; 3]).max(1e-9);
        p.accel = vel.map(|v| v / len * 0.1);
    }
    Some(crate::projectile::spawn(s, kind, dim, pos, vel, p))
}

/// Explosion with vanilla `power` (creeper 3, TNT 4).
pub fn explode(s: &mut Server, dim: Dim, pos: Vec3, power: f32, fire: bool, source: Option<EntityId>) {
    let blame = blame(s, dim, source);
    let kind = if blame.is_some_and(|b| s.players.contains_key(&b)) { damage_type::PLAYER_EXPLOSION } else { damage_type::EXPLOSION };
    explode_as(s, dim, pos, power, fire, source, kind);
}
/// Who is responsible: the shooter of a fireball, who lit the TNT, or the entity itself if it is alive.
fn blame(s: &Server, dim: Dim, source: Option<EntityId>) -> Option<EntityId> {
    let id = source?;
    match s.world(dim).entities.get(&id).map(|e| &e.kind) {
        Some(Kind::Projectile(p)) => p.owner,
        Some(Kind::Tnt { owner, .. }) => *owner,
        Some(Kind::Crystal(c)) => c.by,
        _ => Some(id),
    }
}
/// [`explode`] with another damage type, e.g. for beds in the nether.
pub fn explode_as(s: &mut Server, dim: Dim, pos: Vec3, power: f32, fire: bool, source: Option<EntityId>, damage: u16) {
    let mut e = Event::Explode { dim, pos, power, source, cancelled: false };
    s.fire(&mut e);
    let Event::Explode { power, cancelled: false, .. } = e else { return };
    let tnt = source.and_then(|i| s.world(dim).entities.get(&i)).is_some_and(|e| matches!(e.kind, Kind::Tnt { .. }));
    let missile = source.and_then(|i| s.world(dim).entities.get(&i)).is_some_and(|e| matches!(e.kind, Kind::Projectile(_)));
    let by_mob = !tnt && (missile || blame(s, dim, source).is_some_and(|b| s.mob(b).is_some()));
    let r = &s.rules;
    let decay = if tnt {
        r.tnt_explosion_drop_decay
    } else if by_mob {
        r.mob_explosion_drop_decay
    } else {
        r.block_explosion_drop_decay
    };
    let soft = source.and_then(|i| s.body(i)).is_some_and(crate::bosses::dangerous);
    let blocks = if by_mob && !s.rules.mob_griefing { Default::default() } else { blasted(s, dim, pos, power, soft) };
    let cause = Cause { kind: damage, attacker: blame(s, dim, source), direct: source, at: None };
    push_entities(s, dim, pos, power as f64, source, Some(cause), 1.0);
    crate::devices::vibration::emit(s, dim, gourd_data::game_event::EXPLODE, pos, cause.attacker);

    let mut drops: Vec<(BlockPos, ItemStack)> = vec![];
    for &p in &blocks {
        let state = s.block(dim, p);
        if state == 0 {
            continue;
        }
        let b = block_of(state);
        if b.name == "tnt" {
            s.set_block(dim, p, 0);
            prime_tnt(s, dim, p, rand::random_range(10..30), cause.attacker);
            continue;
        }
        let ctx =
            crate::loot::Context { block: state, explosion: decay.then_some(power), data: crate::devices::entity(s, dim, p), ..Default::default() };
        let dropped = if b.loot.is_empty() { vec![] } else { crate::loot::roll(b.loot, ctx) };
        s.set_block(dim, p, 0);
        for mut i in dropped {
            // few big stacks instead of hundreds of single items
            for (_, d) in &mut drops {
                let n = i.count.min((d.max_stack() - d.count).min(16));
                if n > 0 && d.stacks_with(&i) {
                    d.count += n;
                    i.take(n);
                }
            }
            if !i.is_empty() {
                drops.push((p, i));
            }
        }
    }
    for (p, i) in drops {
        s.pop_item(dim, p, i);
    }
    if fire {
        for &(x, y, z) in &blocks {
            if rand::random_range(0..3) == 0 && s.block(dim, (x, y, z)) == 0 && info(s.block(dim, (x, y - 1, z))).face_sturdy(1) {
                s.set_block(dim, (x, y, z), state::FIRE);
            }
        }
    }
    let boom = if power < 2.0 || blocks.is_empty() { particle::EXPLOSION } else { particle::EXPLOSION_EMITTER };
    show_explosion(s, dim, pos, power, blocks.len() as i32, boom, sound::ENTITY_GENERIC_EXPLODE);
}
fn show_explosion(s: &Server, dim: Dim, pos: Vec3, power: f32, blocks: i32, boom: u16, noise: u16) {
    let k = Packet::new(s2c::EXPLODE).f64(pos[0]).f64(pos[1]).f64(pos[2]).f32(power).i32(blocks);
    let k = k.bool(true).varint(boom as i32).bool(true).varint(noise as i32 + 1);
    let k = k.varint(2).varint(particle::POOF as i32).f32(0.5).f32(1.0).varint(1);
    s.broadcast_near(dim, pos, 64.0, k.varint(particle::SMOKE as i32).f32(1.0).f32(1.0).varint(1), None);
}
/// An explosion that hurts but leaves blocks alone.
pub fn blast(s: &mut Server, dim: Dim, pos: Vec3, power: f32, source: EntityId) {
    push_entities(s, dim, pos, power as f64, Some(source), Some(Cause::new(damage_type::EXPLOSION)), 1.0);
    show_explosion(s, dim, pos, power, 0, particle::EXPLOSION, sound::ENTITY_GENERIC_EXPLODE);
}
/// A wind charge: pushes, hurts nobody and leaves blocks alone.
pub fn gust(s: &mut Server, dim: Dim, pos: Vec3, power: f32, source: Option<EntityId>) {
    push_entities(s, dim, pos, power as f64, source, None, 1.22);
    show_explosion(s, dim, pos, power, 0, particle::GUST_EMITTER_SMALL, sound::ENTITY_WIND_CHARGE_WIND_BURST);
}

/// Blocks destroyed by an explosion: rays from the centre lose strength in whatever they pass.
/// With `soft` almost everything gives way.
fn blasted(s: &Server, dim: Dim, pos: Vec3, power: f32, soft: bool) -> Vec<BlockPos> {
    let w = s.world(dim);
    let mut out = HashSet::default();
    for (x, y, z) in (0..16).flat_map(|x| (0..16).flat_map(move |y| (0..16).map(move |z| (x, y, z)))) {
        if ![x, y, z].iter().any(|c| matches!(c, 0 | 15)) {
            continue;
        }
        let dir = [x, y, z].map(|c| c as f64 / 15.0 * 2.0 - 1.0);
        let len = distance(dir, [0.0; 3]);
        let mut left = power * (0.7 + rand::random::<f32>() * 0.6);
        let (mut at, mut last) = (pos, None);
        while left > 0.0 {
            let p = block_pos(at);
            if !w.in_height(p.1) {
                break;
            }
            // several steps are in the same block
            let state = match last {
                Some((q, state)) if q == p => state,
                _ => w.get(p),
            };
            last = Some((p, state));
            if state != 0 {
                let fluid = if info(state).fluid_kind() != 0 { 100.0 } else { 0.0 };
                let resistance = block_of(state).resistance.max(fluid);
                let weak = soft && !gourd_data::block_in_tag(state, "wither_immune");
                left -= (if weak { resistance.min(0.8) } else { resistance } + 0.3) * 0.3;
            }
            if left > 0.0 && state != 0 {
                out.insert(p);
            }
            (0..3).for_each(|i| at[i] += dir[i] / len * 0.3);
            left -= 0.225;
        }
    }
    out.into_iter().collect()
}
/// Share of a body with a clear line to a point.
fn exposure(w: &World, from: Vec3, a: &Aabb) -> f64 {
    let step: Vec3 = std::array::from_fn(|i| 1.0 / ((a.max[i] - a.min[i]) * 2.0 + 1.0));
    let (mut seen, mut all) = (0, 0);
    let count = step.map(|s| (1.0 / s) as i32);
    for (x, y, z) in (0..=count[0]).flat_map(|x| (0..=count[1]).flat_map(move |y| (0..=count[2]).map(move |z| (x, y, z)))) {
        let at: Vec3 = std::array::from_fn(|i| a.min[i] + (a.max[i] - a.min[i]) * ([x, y, z][i] as f64 * step[i]).min(1.0));
        all += 1;
        seen += raycast_solid(w, at, std::array::from_fn(|i| from[i] - at[i])).is_none() as i32;
    }
    seen as f64 / all as f64
}
fn push_entities(s: &mut Server, dim: Dim, pos: Vec3, power: f64, source: Option<EntityId>, cause: Option<Cause>, strength: f64) {
    let reach = power * 2.0;
    let players = s.players.values().filter(|p| !p.dead && p.gamemode != crate::player::GameMode::Spectator).map(|p| &p.body);
    let others = s.world(dim).entities.values().filter(|e| !e.removed && e.body.kind != entity::ENDER_DRAGON).map(|e| &e.body);
    let near = players.chain(others).filter(|b| b.dim == dim && Some(b.id) != source && distance(b.pos, pos) <= reach);
    let (mut near, w): (Vec<&Body>, _) = (near.collect(), s.world(dim));
    let list: Vec<(EntityId, f64, Vec3)> = crate::near::pieces(&mut near, 32, |near| {
        let hit = |b: &&Body| {
            let eye = if b.kind == entity::TNT { b.pos } else { b.eye() };
            let impact = (1.0 - distance(b.pos, pos) / reach) * exposure(w, pos, &body_box(b));
            let resist = attribute(b, attr::EXPLOSION_KNOCKBACK_RESISTANCE).clamp(0.0, 1.0);
            let to: Vec3 = std::array::from_fn(|i| eye[i] - pos[i]);
            let len = distance(to, [0.0; 3]).max(1e-6);
            (b.id, impact, to.map(|c| c / len * impact * (1.0 - resist) * strength))
        };
        near.iter().map(hit).collect()
    });
    let damage_at = |impact: f64| (impact * impact + impact) / 2.0 * 7.0 * reach + 1.0;
    if let Some(cause) = cause {
        // a dragon is hit at each of its parts
        let mid = |a: &Aabb| [(a.min[0] + a.max[0]) / 2.0, a.min[1], (a.min[2] + a.max[2]) / 2.0];
        let parts = crate::bosses::parts(s, dim).filter(|p| distance(mid(&p.2), pos) <= reach);
        let hits: Vec<_> = parts.map(|(id, part, a)| (id, part, (1.0 - distance(mid(&a), pos) / reach) * exposure(s.world(dim), pos, &a))).collect();
        for (id, part, impact) in hits {
            crate::bosses::aim(s, id, part);
            hurt(s, id, damage_at(impact) as f32, cause);
        }
    }
    for (id, impact, push) in list {
        if let Some(cause) = cause {
            let damage = damage_at(impact);
            if crate::devices::hurt(s, id, damage as f32, cause).is_some() || crate::bosses::crystal::strike(s, id, cause) {
                continue;
            }
            if crate::survival::is_living(s, id) {
                hurt(s, id, damage as f32, cause);
            } else if crate::mobs::is_vehicle(s, id) {
                crate::mobs::hurt_vehicle(s, id, damage as f32, false);
            } else if let Some(e) = s.world_mut(dim).entities.get_mut(&id)
                && match &e.kind {
                    Kind::Item(i) => !component(&i.item, "damage_resistant")["types"].as_str().is_some_and(|t| cause.is(t)),
                    Kind::Xp { .. } => true,
                    _ => false,
                }
                && damage >= 5.0
            {
                e.removed = true;
            }
        }
        if s.players.get(&id).is_some_and(|p| p.flying || p.dead) {
            continue;
        }
        if let Some(b) = s.body_mut(id).filter(|b| b.block.is_none()) {
            (0..3).for_each(|i| b.vel[i] += push[i]);
            b.push = true;
        }
        if s.players.contains_key(&id) {
            crate::progress::blasted(s, id, source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_strength() {
        assert!(charge(0, 4.0) < 0.2 && charge(5, 4.0) == 1.0);
        assert!(charge(5, 1.6) < 0.5 && charge(12, 1.6) == 1.0);
        assert_eq!((smash_damage(2.0), smash_damage(5.0), smash_damage(10.0)), (8.0, 16.0, 24.0));
    }
}
