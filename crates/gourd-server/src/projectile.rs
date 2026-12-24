//! Things that fly: arrows, tridents, thrown items, potions, fireballs, fireworks and fishing bobbers.
use crate::effects::{self, Effect};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::events::Event;
use crate::physics::{body_box, raycast_solid};
use crate::server::Server;
use crate::stats::{Hit, enchant, enchant_bonus};
use crate::survival::{Cause, add_effect, hurt, ignite, knockback, submerged};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{Aabb, State, block_of, component, damage_type, effect, enchantment, entity, info, item, metadata, sound};
use gourd_protocol::{ItemStack, Nbt, Packet};
use gourd_world::{BlockPos, Dim};

/// Who may collect a stuck arrow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pickup {
    #[default]
    Never,
    Creative,
    Always,
}

#[derive(Clone, Debug, Default)]
pub struct Projectile {
    pub owner: Option<EntityId>,
    /// Base damage; arrows multiply it by their speed.
    pub damage: f32,
    /// What it looks like, contains (potions) or becomes when picked up.
    pub item: ItemStack,
    /// Bow, crossbow or trident with the enchantments that count on a hit.
    pub weapon: ItemStack,
    pub pickup: Pickup,
    pub crit: bool,
    pub knockback: f64,
    pub flame: bool,
    /// How many targets an arrow passes through.
    pub pierce: i32,
    pub loyalty: i32,
    /// Constant acceleration of fireballs.
    pub accel: Vec3,
    /// Player pulled by a firework.
    pub attached: Option<EntityId>,
    /// Ticks until a firework goes off, or a bobber's countdowns.
    pub fuse: u32,
    pub(crate) hit: Vec<EntityId>,
    /// Block an arrow sticks in and for how long.
    pub(crate) stuck: Option<(BlockPos, State, u32)>,
    /// A trident on its way back, or one that already hit.
    pub(crate) spent: bool,
    pub(crate) fishing: Fishing,
}
/// State of a fishing bobber: waits, then a fish approaches, then it bites.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Fishing {
    wait: i32,
    approach: i32,
    bite: i32,
    angle: f64,
    hooked: Option<EntityId>,
    in_water: bool,
}

fn is_arrow(kind: u16) -> bool {
    matches!(kind, entity::ARROW | entity::SPECTRAL_ARROW | entity::TRIDENT)
}
fn is_fireball(kind: u16) -> bool {
    matches!(
        kind,
        entity::FIREBALL | entity::SMALL_FIREBALL | entity::WITHER_SKULL | entity::DRAGON_FIREBALL | entity::WIND_CHARGE | entity::BREEZE_WIND_CHARGE
    )
}
fn default_item(kind: u16) -> u16 {
    match kind {
        entity::ARROW => item::ARROW,
        entity::SPECTRAL_ARROW => item::SPECTRAL_ARROW,
        entity::TRIDENT => item::TRIDENT,
        entity::SNOWBALL => item::SNOWBALL,
        entity::EGG => item::EGG,
        entity::ENDER_PEARL => item::ENDER_PEARL,
        entity::EXPERIENCE_BOTTLE => item::EXPERIENCE_BOTTLE,
        entity::SPLASH_POTION => item::SPLASH_POTION,
        entity::LINGERING_POTION => item::LINGERING_POTION,
        entity::FIREBALL | entity::SMALL_FIREBALL => item::FIRE_CHARGE,
        entity::FIREWORK_ROCKET => item::FIREWORK_ROCKET,
        _ => 0,
    }
}

/// Adds a projectile to the world.
pub fn spawn(s: &mut Server, kind: u16, dim: Dim, pos: Vec3, vel: Vec3, mut p: Projectile) -> EntityId {
    if p.item.is_empty() && default_item(kind) != 0 {
        p.item = ItemStack::new(default_item(kind), 1);
    }
    let mut b = Body::new(kind, dim, pos);
    b.vel = vel;
    if let Some(o) = p.owner.and_then(|o| s.body(o)) {
        b.nbt.set("Owner", crate::mobs::save::from_uuid(o.uuid));
    }
    aim(&mut b, vel, 1.0);
    if kind == entity::FIREWORK_ROCKET {
        p.fuse = crate::using::rocket_life(&p.item);
        s.sound(dim, pos, sound::ENTITY_FIREWORK_ROCKET_LAUNCH, 8, 3.0, 1.0, None);
    }
    dress(&mut b, &p);
    crate::devices::vibration::emit(s, dim, gourd_data::game_event::PROJECTILE_SHOOT, pos, p.owner);
    let owner = p.owner;
    let id = s.spawn(b, Kind::Projectile(Box::new(p)));
    if !crate::plugins::hooks::shoot(s, id, owner)
        && let Some(e) = s.entity_mut(id)
    {
        e.removed = true;
    }
    id
}
impl Projectile {
    /// Something lying around that a player may still want back?
    pub(crate) fn collectable(&self, kind: u16) -> bool {
        is_arrow(kind) && self.pickup == Pickup::Always
    }
}
/// Makes an entity of a projectile's kind that was made from data fly like others; `None` for other kinds.
pub(crate) fn from_nbt(b: &mut Body) -> Option<Projectile> {
    let wind = matches!(b.kind, entity::WIND_CHARGE | entity::BREEZE_WIND_CHARGE | entity::DRAGON_FIREBALL | entity::WITHER_SKULL);
    if default_item(b.kind) == 0 && !wind {
        return None;
    }
    let n = &b.nbt;
    let saved = ["item", "Item", "FireworksItem"].iter().find_map(|k| n.get(k)).map(ItemStack::from_nbt);
    let item = saved.filter(|i| !i.is_empty()).unwrap_or_else(|| if wind { ItemStack::EMPTY } else { ItemStack::new(default_item(b.kind), 1) });
    let fuse = match (b.kind, n.i64("LifeTime")) {
        (entity::FIREWORK_ROCKET, Some(t)) => (t - n.i64("Life").unwrap_or(0)).clamp(0, i32::MAX as i64) as u32,
        (entity::FIREWORK_ROCKET, None) => crate::using::rocket_life(&item),
        _ => 0,
    };
    let trident = b.kind == entity::TRIDENT;
    let weapon = if trident { item.clone() } else { n.get("weapon").map_or(ItemStack::EMPTY, ItemStack::from_nbt) };
    let state = n.get("inBlockState").and_then(crate::commands::args::state).filter(|_| n.i64("inGround") == Some(1));
    let stuck = state.map(|state| {
        let (yaw, pitch) = ((b.yaw as f64).to_radians(), (b.pitch as f64).to_radians());
        let ahead = [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()];
        let at = block_pos(std::array::from_fn(|i| b.pos[i] + ahead[i] * 0.1));
        (at, state, n.i64("life").unwrap_or(0).max(0) as u32)
    });
    let power = n.f64("acceleration_power").unwrap_or(0.1);
    let speed = b.vel.iter().map(|v| v * v).sum::<f64>().sqrt();
    let thrown = matches!(b.kind, entity::ARROW | entity::SPECTRAL_ARROW | entity::TRIDENT)
        || speed < 1e-7
        || !(wind || matches!(b.kind, entity::FIREBALL | entity::SMALL_FIREBALL));
    let p = Projectile {
        damage: if trident { 8.0 } else { n.f64("damage").unwrap_or(2.0) as f32 },
        crit: n.i64("crit") == Some(1),
        pickup: match n.i64("pickup") {
            Some(1) => Pickup::Always,
            Some(2) => Pickup::Creative,
            _ => Pickup::Never,
        },
        accel: if thrown { [0.0; 3] } else { b.vel.map(|v| v / speed * power) },
        pierce: n.i64("PierceLevel").unwrap_or(0) as i32,
        knockback: enchant(&weapon, enchantment::PUNCH) as f64,
        flame: enchant(&weapon, enchantment::FLAME) > 0,
        loyalty: if trident { enchant(&weapon, enchantment::LOYALTY) } else { 0 },
        spent: n.i64("DealtDamage") == Some(1),
        weapon,
        stuck,
        item,
        fuse,
        ..Default::default()
    };
    aim(b, b.vel, 1.0);
    dress(b, &p);
    if p.stuck.is_some() {
        b.meta.set(metadata::ABSTRACT_ARROW_IN_GROUND, |m| m.bool(true));
    }
    Some(p)
}
/// The inverse of `from_nbt`, for saving.
pub(crate) fn save(b: &Body, p: &Projectile, n: &mut Nbt) {
    match b.kind {
        k if is_arrow(k) => {
            let pickup = match p.pickup {
                Pickup::Never => 0i8,
                Pickup::Always => 1,
                Pickup::Creative => 2,
            };
            n.set("pickup", pickup);
            if k != entity::TRIDENT {
                n.set("damage", p.damage as f64);
            }
            n.set("crit", p.crit);
            n.set("PierceLevel", p.pierce as i8);
            n.set("item", p.item.to_nbt());
            if !p.weapon.is_empty() {
                n.set("weapon", p.weapon.to_nbt());
            }
            n.set("inGround", p.stuck.is_some());
            match p.stuck {
                Some((_, state, ticks)) => {
                    n.set("inBlockState", gourd_world::anvil::state_nbt(state));
                    n.set("life", ticks as i16);
                }
                None => n.remove("inBlockState"),
            }
            if k == entity::TRIDENT {
                n.set("DealtDamage", p.spent);
            }
        }
        entity::FIREWORK_ROCKET => {
            n.set("FireworksItem", p.item.to_nbt());
            n.set("Life", 0);
            n.set("LifeTime", p.fuse as i32);
        }
        _ => {
            if !p.item.is_empty() {
                n.set("Item", p.item.to_nbt());
            }
            if is_fireball(b.kind) && p.accel != [0.0; 3] {
                n.set("acceleration_power", p.accel.iter().map(|a| a * a).sum::<f64>().sqrt());
            }
        }
    }
}
/// Shows clients what a projectile looks like.
fn dress(b: &mut Body, p: &Projectile) {
    b.data = p.owner.unwrap_or(0);
    let i = &p.item;
    match b.kind {
        entity::ARROW | entity::SPECTRAL_ARROW => {
            b.meta.set(metadata::ABSTRACT_ARROW_ID_FLAGS, |m| m.u8(p.crit as u8));
            b.meta.set(metadata::ABSTRACT_ARROW_PIERCE_LEVEL, |m| m.u8(p.pierce as u8));
            if b.kind == entity::ARROW && i.component(component::POTION_CONTENTS).is_some() {
                b.meta.set(metadata::ARROW_ID_EFFECT_COLOR, |m| m.varint(effects::potion_contents(i).0 | 0xFF << 24));
            }
        }
        entity::TRIDENT => {
            b.meta.set(metadata::THROWN_TRIDENT_ID_LOYALTY, |m| m.u8(p.loyalty as u8));
            b.meta.set(metadata::THROWN_TRIDENT_ID_FOIL, |m| m.bool(!crate::stats::enchantments(i).is_empty()));
        }
        entity::FIREBALL | entity::SMALL_FIREBALL => b.meta.set(metadata::FIREBALL_DATA_ITEM_STACK, |m| m.item(i)),
        entity::FIREWORK_ROCKET => {
            b.meta.set(metadata::FIREWORK_ROCKET_ENTITY_DATA_ID_FIREWORKS_ITEM, |m| m.item(i));
            b.meta.set(metadata::FIREWORK_ROCKET_ENTITY_DATA_ATTACHED_TO_TARGET, |m| m.varint(p.attached.map_or(0, |a| a + 1)));
        }
        _ if !i.is_empty() => b.meta.set(metadata::THROWABLE_ITEM_PROJECTILE_DATA_ITEM_STACK, |m| m.item(i)),
        _ => {}
    }
    if p.flame {
        b.living.fire = 2000;
        b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 0, true);
    }
}
/// Turns a projectile along its flight, `share` of the way.
fn aim(b: &mut Body, v: Vec3, share: f32) {
    let flat = v[0].hypot(v[2]);
    if flat < 1e-7 && v[1].abs() < 1e-7 {
        return;
    }
    let (yaw, pitch) = (v[0].atan2(v[2]).to_degrees() as f32, v[1].atan2(flat).to_degrees() as f32);
    let turn = (yaw - b.yaw + 540.0).rem_euclid(360.0) - 180.0;
    b.yaw += turn * share;
    b.pitch += (pitch - b.pitch) * share;
    b.head_yaw = b.yaw;
}

/// Players and mobs within `range` of a point, with their positions.
pub fn living_near(s: &Server, dim: Dim, pos: Vec3, range: f64) -> Vec<(EntityId, Vec3)> {
    let players = s.players.values().filter(|p| !p.dead && p.gamemode != crate::player::GameMode::Spectator).map(|p| &p.body);
    let mobs = s.world(dim).entities.values().filter(|e| matches!(e.kind, Kind::Mob(_)) && !e.removed).map(|e| &e.body);
    players.chain(mobs).filter(|b| b.dim == dim && distance(b.pos, pos) <= range).map(|b| (b.id, b.pos)).collect()
}
/// Where a ray enters a box, as a share of its length.
fn ray_box(from: Vec3, dir: Vec3, b: &Aabb) -> Option<f64> {
    let (mut enter, mut exit) = (0.0f64, 1.0f64);
    for i in 0..3 {
        if dir[i].abs() < 1e-12 {
            if from[i] < b.min[i] || from[i] > b.max[i] {
                return None;
            }
            continue;
        }
        let (a, c) = ((b.min[i] - from[i]) / dir[i], (b.max[i] - from[i]) / dir[i]);
        enter = enter.max(a.min(c));
        exit = exit.min(a.max(c));
    }
    (enter <= exit).then_some(enter)
}
/// Everybody alive on a path, the closest first, and how far along it they are.
pub fn all_hits(s: &Server, dim: Dim, from: Vec3, step: Vec3, margin: f64, skip: impl Fn(EntityId) -> bool) -> Vec<(f64, EntityId)> {
    let players = s.players.values().filter(|p| !p.dead && p.gamemode != crate::player::GameMode::Spectator).map(|p| &p.body);
    let living = |e: &&crate::entity::Entity| !e.removed && e.body.kind != entity::ENDER_DRAGON && e.mob().is_some_and(crate::mobs::Mob::alive);
    let others = s.world(dim).entities.values().filter(living).map(|e| &e.body);
    let len = distance(step, [0.0; 3]);
    let near = players.chain(others).filter(|b| b.dim == dim && !skip(b.id) && distance(b.pos, from) <= len + b.ty().height + b.ty().width + 3.0);
    let hit = |a: Aabb| ray_box(from, step, &Aabb { min: a.min.map(|c| c - margin), max: a.max.map(|c| c + margin) });
    let mut all: Vec<(f64, EntityId)> = near.filter_map(|b| Some((hit(body_box(b))?, b.id))).collect();
    all.extend(crate::bosses::parts(s, dim).filter(|p| !skip(p.0)).filter_map(|(id, _, a)| Some((hit(a)?, id))));
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = vec![];
    all.retain(|h| {
        !seen.contains(&h.1) && {
            seen.push(h.1);
            true
        }
    });
    all
}
/// First living entity (or other projectile target) on a path.
pub fn first_hit(s: &Server, dim: Dim, from: Vec3, step: Vec3, skip: impl Fn(EntityId) -> bool) -> Option<(f64, EntityId)> {
    let players = s.players.values().filter(|p| !p.dead && p.gamemode != crate::player::GameMode::Spectator).map(|p| &p.body);
    let target = |e: &&crate::entity::Entity| {
        (matches!(e.kind, Kind::Mob(_) | Kind::Crystal(_)) || crate::devices::hanging::breakable(&e.kind)) && e.body.kind != entity::ENDER_DRAGON
    };
    let others = s.world(dim).entities.values().filter(|e| !e.removed).filter(target).map(|e| &e.body);
    let mut best: Option<(f64, EntityId)> = None;
    let len = distance(step, [0.0; 3]);
    for b in players.chain(others) {
        if b.dim != dim || distance(b.pos, from) > len + b.ty().height + b.ty().width + 3.0 || skip(b.id) {
            continue;
        }
        let a = body_box(b);
        let a = Aabb { min: a.min.map(|c| c - 0.3), max: a.max.map(|c| c + 0.3) };
        if let Some(t) = ray_box(from, step, &a).filter(|t| best.is_none_or(|b| *t < b.0)) {
            best = Some((t, b.id));
        }
    }
    for (id, _, a) in crate::bosses::parts(s, dim).filter(|p| !skip(p.0)) {
        if let Some(t) = ray_box(from, step, &a).filter(|t| best.is_none_or(|b| *t < b.0)) {
            best = Some((t, id));
        }
    }
    best
}

pub fn tick(s: &mut Server) {
    for d in Dim::ALL {
        let list = s.world(d).entities.iter().filter(|(_, e)| matches!(e.kind, Kind::Projectile(_)) && !e.removed);
        let ids: Vec<EntityId> = list.map(|(i, _)| *i).collect();
        for id in ids {
            s.contained(crate::contain::Culprit::Entity(id), |s| tick_one(s, d, id));
        }
    }
}
/// Writes a projectile's state back.
fn store(s: &mut Server, dim: Dim, id: EntityId, p: Projectile) {
    if let Some(e) = s.world_mut(dim).entities.get_mut(&id) {
        e.kind = Kind::Projectile(Box::new(p));
    }
}
fn remove(s: &mut Server, dim: Dim, id: EntityId) {
    if let Some(e) = s.world_mut(dim).entities.get_mut(&id) {
        e.removed = true;
    }
}

fn tick_one(s: &mut Server, dim: Dim, id: EntityId) {
    let Some(e) = s.world(dim).entities.get(&id) else { return };
    let Kind::Projectile(p) = &e.kind else { return };
    let mut p = (**p).clone();
    let (kind, blue) = (e.body.kind, crate::bosses::dangerous(&e.body));
    // a loyal trident waits for its owner
    let old = e.body.age > 6000 && p.loyalty == 0;
    if e.body.pos[1] < (dim.min_y() - 64) as f64 || old {
        return remove(s, dim, id);
    }
    if !s.world(dim).loaded(e.body.block_pos()) {
        // what somebody may want back waits at the edge for its chunk
        if kind != entity::TRIDENT && !p.collectable(kind) {
            remove(s, dim, id);
        }
        return;
    }
    // whoever threw it may have left and come back since
    if kind == entity::TRIDENT
        && p.owner.is_none_or(|o| s.body(o).is_none())
        && let Some(uuid) = s.body(id).and_then(owner)
    {
        p.owner = s.players.values().find(|p| p.profile.uuid == uuid).map(|p| p.body.id);
    }
    match kind {
        entity::FISHING_BOBBER => return tick_bobber(s, dim, id, p),
        entity::FIREWORK_ROCKET => return tick_firework(s, dim, id, p),
        _ => {}
    }
    if p.loyalty > 0 && (p.spent || p.stuck.is_some_and(|k| k.2 > 4)) && return_trident(s, dim, id, &mut p) {
        return store(s, dim, id, p);
    }
    if let Some((at, state, ticks)) = p.stuck {
        if s.block(dim, at) != state {
            p.stuck = None;
            let b = s.body_mut(id).unwrap();
            b.vel = b.vel.map(|_| (rand::random::<f64>() - 0.5) * 0.1);
            b.meta.set(metadata::ABSTRACT_ARROW_IN_GROUND, |m| m.bool(false));
        } else {
            p.stuck = Some((at, state, ticks + 1));
            if ticks > 1200 && (p.pickup != Pickup::Always || kind != entity::TRIDENT) {
                return remove(s, dim, id);
            }
            if ticks > 7 && collect(s, dim, id, &p) {
                return remove(s, dim, id);
            }
        }
        return store(s, dim, id, p);
    }
    let (gravity, drag) = match kind {
        entity::EXPERIENCE_BOTTLE => (0.07, 0.99),
        entity::SPLASH_POTION | entity::LINGERING_POTION => (0.05, 0.99),
        entity::LLAMA_SPIT => (0.06, 0.99),
        k if is_arrow(k) => (0.05, 0.99),
        entity::SHULKER_BULLET => (0.0, 1.0),
        k if is_fireball(k) => (
            0.0,
            if p.accel == [0.0; 3] {
                1.0
            } else if blue {
                0.73
            } else {
                0.95
            },
        ),
        _ => (0.03, 0.99),
    };
    let w = s.world(dim);
    let b = &w.entities[&id].body;
    let gravity = if b.marked(crate::entity::mark::NO_GRAVITY) { 0.0 } else { gravity };
    let (from, age) = (b.pos, b.age);
    let wet = submerged(w, from, 1);
    let drag = if !wet || kind == entity::TRIDENT {
        drag
    } else if is_arrow(kind) {
        0.6
    } else {
        0.8
    };
    let accel = p.accel;
    let slow = |v: Vec3| [(v[0] + accel[0]) * drag, (v[1] + accel[1]) * drag - gravity, (v[2] + accel[2]) * drag];
    // arrows move before they slow down, everything else after
    let vel = if is_arrow(kind) { b.vel } else { slow(b.vel) };
    let block = raycast_solid(w, from, vel);
    let reach = block.map_or(1.0, |(_, _, at)| distance(at, from) / distance(vel, [0.0; 3]).max(1e-9));
    // the shooter can only be hit by what comes back
    let skip = |e: EntityId| p.hit.contains(&e) || p.spent || p.owner == Some(e) && (age < 5 || kind == entity::DRAGON_FIREBALL);
    let target = first_hit(s, dim, from, vel, skip).filter(|t| t.0 <= reach);
    let share = target.map_or(reach, |t| t.0);
    let b = s.body_mut(id).unwrap();
    b.pos = std::array::from_fn(|i| from[i] + vel[i] * share);
    b.vel = vel;
    aim(b, vel, 0.5);
    if wet && b.living.fire > 0 {
        b.living.fire = 0;
        p.flame = false;
        b.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 0, false);
    }
    store(s, dim, id, p.clone());
    if let Some(pos) = target.map(|_| s.body(id).map_or(from, |b| b.pos)).or(block.map(|b| b.2)) {
        s.fire(&mut Event::ProjectileHit { projectile: id, shooter: p.owner, pos, target: target.map(|t| t.1) });
        if s.world(dim).entities.get(&id).is_none_or(|e| e.removed) {
            return; // by a plugin
        }
    }
    let alive = if let Some((_, t)) = target {
        hit_entity(s, dim, id, &mut p, t)
    } else if let Some((at, face, point)) = block {
        hit_block(s, dim, id, &mut p, at, face, point)
    } else {
        true
    };
    if !alive {
        return remove(s, dim, id);
    }
    if let Some(b) = s.body_mut(id).filter(|_| is_arrow(kind) && p.stuck.is_none()) {
        b.vel = slow(b.vel);
    }
    store(s, dim, id, p);
}

/// Hits a player or mob. Returns whether the projectile flies on.
fn hit_entity(s: &mut Server, dim: Dim, id: EntityId, p: &mut Projectile, target: EntityId) -> bool {
    let Some(b) = s.body(id) else { return false };
    let (kind, pos, vel) = (b.kind, b.pos, b.vel);
    let Some(victim) = s.body(target).map(|b| b.kind) else { return true };
    let cause = |k: u16| Cause { kind: k, attacker: p.owner, direct: Some(id), at: None };
    let blows_up = is_fireball(kind) || kind == entity::FIREWORK_ROCKET;
    if !blows_up && crate::bosses::crystal::strike(s, target, cause(damage_type::ARROW)) {
        return false;
    }
    match kind {
        entity::ARROW | entity::SPECTRAL_ARROW | entity::TRIDENT => {
            let trident = kind == entity::TRIDENT;
            let ty = if trident { damage_type::TRIDENT } else { damage_type::ARROW };
            let hit = Hit { damage_type: Some(ty), target: Some(victim), direct: Some(kind) };
            let base = p.damage + enchant_bonus(&p.weapon, 0, "damage", hit) as f32;
            let mut damage = if trident { base } else { (distance(vel, [0.0; 3]) as f32 * base).ceil() };
            if p.crit {
                damage += rand::random_range(0..damage as i32 / 2 + 2) as f32;
            }
            p.hit.push(target);
            if !hurt(s, target, damage, cause(ty)) {
                // bounces off
                let b = s.body_mut(id).unwrap();
                b.vel = b.vel.map(|v| v * -0.1);
                p.hit.clear();
                p.spent = trident;
                return trident || distance(vel, [0.0; 3]) > 0.2;
            }
            if p.flame {
                ignite(s, target, 100);
            }
            let dead = |s: &Server, t: EntityId| crate::survival::health(s, t).is_none_or(|h| h <= 0.0);
            if let Some(o) = p.owner.filter(|o| !trident && s.players.contains_key(o) && dead(s, target)) {
                let victims: Vec<EntityId> = p.hit.iter().copied().filter(|t| dead(s, *t)).collect();
                crate::progress::arrow_kills(s, o, &p.weapon, &victims);
            }
            if p.knockback > 0.0 {
                knockback(s, target, p.knockback * 0.6, vel[0], vel[2]);
            }
            for e in effects::potion_contents(&p.item).1 {
                let ticks = if effects::instant(e.id) { e.ticks } else { (e.ticks / 8).max(1) };
                effects::add(s, target, Effect { ticks, ..e });
            }
            if kind == entity::SPECTRAL_ARROW {
                add_effect(s, target, effect::GLOWING, 0, 200);
            }
            let noise = if trident { sound::ITEM_TRIDENT_HIT } else { sound::ENTITY_ARROW_HIT };
            s.sound(dim, pos, noise, 7, 1.0, 1.2 / (rand::random::<f32>() * 0.2 + 0.9), None);
            if let Some(o) = p.owner.and_then(|o| s.players.get(&o)).filter(|_| s.players.contains_key(&target) && p.owner != Some(target)) {
                o.send(Packet::new(s2c::GAME_EVENT).u8(6).f32(0.0));
            }
            if trident {
                p.spent = true;
                let b = s.body_mut(id).unwrap();
                b.vel = [vel[0] * -0.01, vel[1] * -0.1, vel[2] * -0.01];
                if enchant(&p.weapon, enchantment::CHANNELING) > 0 && s.weather.thundering() {
                    let at = s.body(target).map_or(pos, |b| b.pos);
                    if s.rains_on(dim, block_pos([at[0], at[1] + 1.0, at[2]])) {
                        let struck = crate::weather::lightning(s, dim, at);
                        if let Some(o) = p.owner {
                            crate::progress::struck(s, o, &struck);
                        }
                    }
                }
                return true;
            }
            if p.pierce == 0
                && let Some(b) = s.body_mut(target)
            {
                let n = b.meta.get(metadata::LIVING_ENTITY_DATA_ARROW_COUNT_ID).and_then(|mut r| r.varint().ok()).unwrap_or(0);
                b.meta.set(metadata::LIVING_ENTITY_DATA_ARROW_COUNT_ID, |m| m.varint(n + 1));
            }
            p.hit.len() as i32 <= p.pierce
        }
        entity::SNOWBALL => {
            hurt(s, target, if victim == entity::BLAZE { 3.0 } else { p.damage }, cause(damage_type::THROWN));
            s.entity_event(id, 3);
            false
        }
        entity::SMALL_FIREBALL => {
            ignite(s, target, 100);
            hurt(s, target, if p.damage > 0.0 { p.damage } else { 5.0 }, cause(damage_type::FIREBALL));
            false
        }
        entity::WITHER_SKULL => {
            hurt(s, target, if p.damage > 0.0 { p.damage } else { 8.0 }, cause(damage_type::WITHER_SKULL));
            let seconds = [0, 0, 10, 40][s.difficulty() as usize & 3];
            add_effect(s, target, effect::WITHER, 1, seconds * 20);
            // killing feeds the wither
            if crate::survival::health(s, target).is_some_and(|h| h <= 0.0) {
                p.owner.into_iter().for_each(|o| crate::survival::heal(s, o, 5.0));
            }
            burst(s, dim, id, p, pos)
        }
        entity::FIREBALL => {
            hurt(s, target, if p.damage > 0.0 { p.damage } else { 6.0 }, cause(damage_type::FIREBALL));
            burst(s, dim, id, p, pos)
        }
        entity::WIND_CHARGE | entity::BREEZE_WIND_CHARGE => {
            hurt(s, target, 1.0, cause(damage_type::WIND_CHARGE));
            burst(s, dim, id, p, pos)
        }
        entity::LLAMA_SPIT => {
            hurt(s, target, 1.0, cause(damage_type::SPIT));
            false
        }
        entity::SHULKER_BULLET => {
            if hurt(s, target, 4.0, cause(damage_type::MOB_PROJECTILE)) {
                add_effect(s, target, effect::LEVITATION, 0, 200);
            }
            false
        }
        entity::EGG => {
            hurt(s, target, 0.0, cause(damage_type::THROWN));
            burst(s, dim, id, p, pos)
        }
        _ => {
            if p.damage > 0.0 {
                hurt(s, target, p.damage, cause(damage_type::MOB_PROJECTILE));
            }
            burst(s, dim, id, p, pos)
        }
    }
}

fn hit_block(s: &mut Server, dim: Dim, id: EntityId, p: &mut Projectile, at: BlockPos, face: usize, point: Vec3) -> bool {
    let Some(b) = s.body_mut(id) else { return false };
    let (kind, vel) = (b.kind, b.vel);
    let out = crate::blocks::FACES[face];
    crate::redstone::projectile_hit(s, dim, at, face, point, id);
    crate::devices::projectile_hit(s, dim, at, face, id, p);
    if let Some(o) = p.owner.filter(|_| gourd_data::block_of(s.block(dim, at)).name == "target") {
        let power = gourd_data::prop(s.block(dim, at), "power").and_then(|p| p.parse().ok()).unwrap_or(0);
        crate::progress::count(s, o, "target_hit", 1);
        let f = crate::progress::Facts { entity: Some(id), pos: Some(at), number: power, ..Default::default() };
        crate::progress::trigger(s, o, "target_hit", f);
    }
    let Some(b) = s.body_mut(id) else { return false };
    if is_arrow(kind) {
        let len = distance(vel, [0.0; 3]).max(1e-9);
        // sits a little in front of the surface it hit
        b.pos = std::array::from_fn(|i| point[i] - vel[i] / len * 0.05);
        b.vel = [0.0; 3];
        b.on_ground = true;
        b.meta.set(metadata::ABSTRACT_ARROW_IN_GROUND, |m| m.bool(true));
        b.meta.set(metadata::ABSTRACT_ARROW_ID_FLAGS, |m| m.u8(0));
        let pos = b.pos;
        p.crit = false;
        p.pierce = 0;
        p.hit.clear();
        p.stuck = Some((at, s.block(dim, at), 0));
        let noise = if kind == entity::TRIDENT { sound::ITEM_TRIDENT_HIT_GROUND } else { sound::ENTITY_ARROW_HIT };
        s.sound(dim, pos, noise, 7, 1.0, 1.2 / (rand::random::<f32>() * 0.2 + 0.9), None);
        let state = s.block(dim, at);
        if p.flame && block_of(state).name == "tnt" {
            s.set_block(dim, at, 0);
            crate::combat::prime_tnt(s, dim, at, 80, p.owner);
            return false;
        }
        return true;
    }
    let pos = [point[0] + out.0 as f64 * 0.05, point[1] + out.1 as f64 * 0.05, point[2] + out.2 as f64 * 0.05];
    match kind {
        entity::SNOWBALL => {
            s.entity_event(id, 3);
            false
        }
        entity::SMALL_FIREBALL => {
            let next = crate::blocks::offset(at, face);
            let tamed = p.owner.is_some_and(|o| s.mob(o).is_some()) && !s.rules.mob_griefing;
            if s.block(dim, next) == 0 && !tamed {
                s.set_block(dim, next, gourd_data::state::FIRE);
            }
            false
        }
        entity::LLAMA_SPIT | entity::SHULKER_BULLET => false,
        _ => burst(s, dim, id, p, pos),
    }
}

/// What thrown items and fireballs do where they break. Always ends the projectile.
fn burst(s: &mut Server, dim: Dim, id: EntityId, p: &Projectile, pos: Vec3) -> bool {
    let kind = s.body(id).map_or(0, |b| b.kind);
    match kind {
        entity::EGG => {
            s.entity_event(id, 3);
            if rand::random_range(0..8) == 0 {
                for _ in 0..if rand::random_range(0..32) == 0 { 4 } else { 1 } {
                    crate::mobs::spawn_mob(s, dim, pos, entity::CHICKEN);
                }
            }
        }
        entity::ENDER_PEARL => {
            if let Some(o) = p.owner.filter(|o| s.players.get(o).is_some_and(|o| !o.dead && !o.credits)) {
                crate::sleep::wake(s, o);
                let Some((yaw, pitch)) = s.players.get(&o).map(|p| (p.body.yaw, p.body.pitch)) else { return false };
                if !crate::plugins::hooks::send_to(s, o, (dim, pos, yaw, pitch)) {
                    return false;
                }
                hurt(s, o, 5.0, Cause::new(damage_type::ENDER_PEARL));
                s.sound(dim, pos, sound::ENTITY_PLAYER_TELEPORT, 7, 1.0, 1.0, None);
            }
        }
        entity::EXPERIENCE_BOTTLE => {
            s.level_event(dim, block_pos(pos), 2002, -13083194, None);
            crate::xp::spawn(s, dim, pos, 3 + rand::random_range(0..5) + rand::random_range(0..5));
        }
        entity::SPLASH_POTION | entity::LINGERING_POTION => splash(s, dim, p, pos),
        entity::FIREBALL => crate::combat::explode(s, dim, pos, 1.0, true, Some(id)),
        entity::DRAGON_FIREBALL => crate::bosses::breath::splash(s, dim, pos, p.owner),
        entity::WITHER_SKULL => crate::combat::explode(s, dim, pos, 1.0, false, Some(id)),
        entity::WIND_CHARGE | entity::BREEZE_WIND_CHARGE => {
            crate::combat::gust(s, dim, pos, if kind == entity::WIND_CHARGE { 1.2 } else { 3.0 }, Some(id));
        }
        _ => {}
    }
    false
}
fn splash(s: &mut Server, dim: Dim, p: &Projectile, pos: Vec3) {
    let (color, list) = effects::potion_contents(&p.item);
    let instant = list.iter().any(|e| effects::instant(e.id));
    s.level_event(dim, block_pos(pos), if instant { 2007 } else { 2002 }, color, None);
    if list.is_empty() {
        // water puts out fires
        let c = block_pos(pos);
        for f in 0..6 {
            let at = crate::blocks::offset(c, f);
            if gourd_data::block_in_tag(s.block(dim, at), "fire") {
                s.set_block(dim, at, 0);
            }
        }
    }
    let lingering = p.item.id == item::LINGERING_POTION;
    for (t, at) in living_near(s, dim, pos, 4.5) {
        let far = distance(at, pos);
        if far >= 4.0 || (at[1] - pos[1]).abs() > 2.5 {
            continue;
        }
        let scale = 1.0 - far / 4.0;
        for e in &list {
            if effects::instant(e.id) {
                let cause = Cause { kind: damage_type::INDIRECT_MAGIC, attacker: p.owner, direct: None, at: None };
                effects::apply_instant(s, t, *e, scale as f32, cause);
            } else {
                let ticks = (e.ticks as f64 * scale * if lingering { 0.25 } else { 1.0 } + 0.5) as i32;
                if ticks >= 20 {
                    effects::add(s, t, Effect { ticks, ..*e });
                }
            }
        }
    }
}

/// Who shot it, also when they aren't here.
fn owner(b: &Body) -> Option<uuid::Uuid> {
    b.nbt.get("Owner").and_then(crate::mobs::save::uuid)
}
/// Gives a stuck arrow to a player standing on it.
fn collect(s: &mut Server, dim: Dim, id: EntityId, p: &Projectile) -> bool {
    let Some(pos) = s.body(id).map(|b| b.pos) else { return false };
    let owner = s.body(id).and_then(owner);
    let allowed = |q: &crate::player::Player| match p.pickup {
        Pickup::Always => p.item.id != item::TRIDENT || owner.is_none_or(|o| o == q.profile.uuid),
        Pickup::Creative => q.creative(),
        Pickup::Never => false,
    };
    let near = |q: &&crate::player::Player| q.body.dim == dim && !q.dead && crate::xp::touches(&q.body, pos);
    let Some(q) = s.players.values().filter(near).find(|q| allowed(q)).map(|q| q.body.id) else { return false };
    if !s.players[&q].creative() {
        let inventory = &mut s.players.get_mut(&q).unwrap().inventory;
        if !inventory.add(p.item.clone()).is_empty() {
            return false;
        }
        s.send_inventory(q);
        crate::progress::award(s, q, crate::progress::Stat::new(crate::progress::Kind::PickedUp, p.item.id), 1);
    }
    s.broadcast_near_of(q, dim, pos, 64.0, Packet::new(s2c::TAKE_ITEM_ENTITY).varint(id).varint(q).varint(1), None);
    true
}
/// Loyalty: flies back to its owner. False if there is nobody to return to.
fn return_trident(s: &mut Server, dim: Dim, id: EntityId, p: &mut Projectile) -> bool {
    let Some(o) = p.owner.and_then(|o| s.players.get(&o)).filter(|o| o.body.dim == dim && !o.dead) else { return false };
    let eye = o.body.eye();
    p.spent = true;
    let b = s.body_mut(id).unwrap();
    if p.stuck.take().is_some() {
        b.meta.set(metadata::ABSTRACT_ARROW_IN_GROUND, |m| m.bool(false));
    }
    let to: Vec3 = std::array::from_fn(|i| eye[i] - b.pos[i]);
    let len = distance(to, [0.0; 3]).max(1e-6);
    let pull = 0.05 * p.loyalty as f64;
    b.vel = std::array::from_fn(|i| b.vel[i] * 0.95 + to[i] / len * pull);
    b.pos = std::array::from_fn(|i| b.pos[i] + b.vel[i]);
    let v = b.vel;
    aim(b, v, 1.0);
    if len < 1.5 && collect(s, dim, id, p) {
        remove(s, dim, id);
    }
    true
}

fn tick_firework(s: &mut Server, dim: Dim, id: EntityId, mut p: Projectile) {
    if let Some(a) = p.attached {
        let Some(at) = s.players.get(&a).filter(|a| a.vitals.gliding.is_some() && a.body.dim == dim).map(|a| a.body.pos) else {
            return remove(s, dim, id);
        };
        s.body_mut(id).unwrap().pos = at;
    } else {
        let mut b = s.body(id).unwrap().clone();
        b.vel = [b.vel[0] * 1.15, b.vel[1] + 0.04, b.vel[2] * 1.15];
        let v = b.vel;
        let hit = crate::physics::move_body(s.world(dim), &mut b, 0.0);
        b.vel = v;
        aim(&mut b, v, 0.2);
        *s.body_mut(id).unwrap() = b;
        if (hit.x || hit.y || hit.z) && stars(&p.item) > 0 {
            p.fuse = 0;
        }
    }
    if p.fuse == 0 {
        firework_bang(s, dim, id, &p);
        return remove(s, dim, id);
    }
    p.fuse -= 1;
    store(s, dim, id, p);
}
/// Number of stars in a rocket.
fn stars(i: &ItemStack) -> usize {
    let read = |b: &[u8]| {
        let mut r = gourd_protocol::Reader::new(b);
        r.varint()?;
        r.len(256)
    };
    i.component(component::FIREWORKS).and_then(|b| read(b).ok()).unwrap_or(0)
}
fn firework_bang(s: &mut Server, dim: Dim, id: EntityId, p: &Projectile) {
    s.entity_event(id, 17);
    let n = stars(&p.item);
    if n == 0 {
        return;
    }
    let pos = s.body(id).unwrap().pos;
    let damage = 5.0 + 2.0 * n as f32;
    let cause = Cause { kind: damage_type::FIREWORKS, attacker: p.owner, direct: Some(id), at: None };
    for (t, at) in living_near(s, dim, pos, 5.0) {
        let to = std::array::from_fn(|i| at[i] - pos[i] + if i == 1 { 0.9 } else { 0.0 });
        if raycast_solid(s.world(dim), pos, to).is_none() {
            hurt(s, t, if p.attached == Some(t) { damage } else { damage * ((5.0 - distance(at, pos)) / 5.0).sqrt() as f32 }, cause);
        }
    }
}

/// Casts a fishing rod, or reels in what is on it.
pub fn use_fishing_rod(s: &mut Server, id: EntityId, hand: i32) {
    let Some(p) = s.players.get_mut(&id) else { return };
    if let Some(hook) = p.vitals.fishing.take()
        && s.body(hook).is_some()
    {
        let wear = reel(s, id, hook);
        s.wear_equipment(id, hand as usize, wear);
        crate::progress::used(s, id, item::FISHING_ROD);
        return play_near(s, id, sound::ENTITY_FISHING_BOBBER_RETRIEVE, 1.0);
    }
    let b = &s.players[&id].body;
    let (eye, dim) = (b.eye(), b.dim);
    let (yaw, pitch) = ((b.yaw as f64).to_radians(), (b.pitch as f64).to_radians());
    let flat = [-yaw.sin(), yaw.cos()];
    let pos = [eye[0] + flat[0] * 0.3, eye[1], eye[2] + flat[1] * 0.3];
    let up = (-pitch.tan()).clamp(-5.0, 5.0);
    let len = (1.0 + up * up).sqrt();
    let scale = 0.6 / len + 0.5;
    let r = || (rand::random::<f64>() - rand::random::<f64>()) * 0.0103365 + 1.0;
    let vel = [flat[0] * scale * r(), up * scale * r(), flat[1] * scale * r()];
    let rod = s.players[&id].inventory.slots[s.players[&id].inventory.hand_slot(hand)].clone();
    let hook = spawn(s, entity::FISHING_BOBBER, dim, pos, vel, Projectile { owner: Some(id), weapon: rod, ..Default::default() });
    let Some(p) = s.players.get_mut(&id) else { return };
    p.vitals.fishing = Some(hook);
    crate::progress::used(s, id, item::FISHING_ROD);
    play_near(s, id, sound::ENTITY_FISHING_BOBBER_THROW, 0.5);
}
fn play_near(s: &Server, id: EntityId, sound: u16, volume: f32) {
    if let Some(b) = s.body(id) {
        s.sound(b.dim, b.pos, sound, 6, volume, 0.4 / (rand::random::<f32>() * 0.4 + 0.8), None);
    }
}
/// Pulls in the hook. Returns the durability the rod loses.
fn reel(s: &mut Server, id: EntityId, hook: EntityId) -> i32 {
    let dim = s.players[&id].body.dim;
    let Some(e) = s.world(dim).entities.get(&hook) else { return 0 };
    let Kind::Projectile(p) = &e.kind else { return 0 };
    let (f, rod, from, ground) = (p.fishing, p.weapon.clone(), e.body.pos, e.body.on_ground);
    let me = s.players[&id].body.pos;
    let to: Vec3 = std::array::from_fn(|i| me[i] - from[i]);
    remove(s, dim, hook);
    if let Some(h) = f.hooked {
        if let Some(b) = s.body_mut(h) {
            b.vel = std::array::from_fn(|i| b.vel[i] + to[i] * 0.1);
            b.push = true;
        }
        let item = s.entity(h).and_then(|e| if let Kind::Item(i) = &e.kind { Some(i.item.clone()) } else { None });
        crate::progress::fished(s, id, &rod, Some(h), item.as_slice(), false);
        return if s.players.contains_key(&h) || crate::survival::is_living(s, h) { 5 } else { 3 };
    }
    if f.bite > 0 {
        let luck = effects::luck(&s.players[&id].body) + enchant(&rod, enchantment::LUCK_OF_THE_SEA) as f32;
        let mut caught = crate::loot::roll("gameplay/fishing", crate::loot::Context { tool: Some(&rod), luck, ..Default::default() });
        crate::maps::explore(s, dim, block_pos(from), &mut caught);
        caught.retain(|i| crate::plugins::hooks::fish(s, id, i));
        if !s.players.contains_key(&id) {
            return 1;
        }
        crate::progress::fished(s, id, &rod, None, &caught, true);
        for i in caught {
            let lift = distance(to, [0.0; 3]).sqrt() * 0.08;
            s.drop_item(dim, from, [to[0] * 0.1, to[1] * 0.1 + lift, to[2] * 0.1], i, 10);
        }
        crate::xp::spawn(s, dim, me, rand::random_range(1..=6));
        return 1;
    }
    if ground { 2 } else { 0 }
}
fn tick_bobber(s: &mut Server, dim: Dim, id: EntityId, mut p: Projectile) {
    let pos = s.body(id).unwrap().pos;
    let rod = |o: &crate::player::Player| (0..2).any(|h| o.inventory.slots[o.inventory.hand_slot(h)].id == item::FISHING_ROD);
    let owner = p.owner.and_then(|o| s.players.get(&o));
    if owner.is_none_or(|o| o.dead || !rod(o) || o.body.dim != dim || o.vitals.fishing != Some(id) || distance(o.body.pos, pos) > 32.0) {
        return remove(s, dim, id);
    }
    let mut b = s.body(id).unwrap().clone();
    let f = &mut p.fishing;
    if let Some(h) = f.hooked {
        match s.body(h) {
            Some(t) if t.dim == dim => b.pos = [t.pos[0], t.pos[1] + t.ty().height * 0.8, t.pos[2]],
            _ => {
                f.hooked = None;
                b.meta.set(metadata::FISHING_HOOK_DATA_HOOKED_ENTITY, |m| m.varint(0));
            }
        }
        *s.body_mut(id).unwrap() = b;
        return store(s, dim, id, p);
    }
    let at = block_pos(b.pos);
    let i = info(s.block(dim, at));
    let depth = if i.fluid_kind() == 1 { i.fluid_amount() as f64 / 9.0 } else { 0.0 };
    if depth > 0.0 {
        if !f.in_water {
            f.in_water = true;
            b.vel = [b.vel[0] * 0.3, b.vel[1] * 0.2, b.vel[2] * 0.3];
        }
        let off = b.pos[1] + b.vel[1] - at.1 as f64 - depth;
        b.vel = [b.vel[0] * 0.9, b.vel[1] - off * rand::random::<f64>() * 0.2, b.vel[2] * 0.9];
        if f.bite > 0 {
            b.vel[1] -= 0.1 * rand::random::<f64>() * rand::random::<f64>();
        }
        wait_for_fish(s, dim, b.pos, &p.weapon, &mut p.fishing);
        let biting = p.fishing.bite > 0;
        b.meta.set(metadata::FISHING_HOOK_DATA_BITING, |m| m.bool(biting));
    } else {
        b.vel[1] -= 0.03;
        if !f.in_water
            && let Some((_, t)) = first_hit(s, dim, b.pos, b.vel, |e| p.owner == Some(e))
        {
            p.fishing.hooked = Some(t);
            b.meta.set(metadata::FISHING_HOOK_DATA_HOOKED_ENTITY, |m| m.varint(t + 1));
        }
    }
    let hit = crate::physics::move_body(s.world(dim), &mut b, 0.0);
    if !p.fishing.in_water && (b.on_ground || hit.x || hit.z) {
        b.vel = [0.0; 3];
    }
    b.vel = b.vel.map(|v| v * 0.92);
    *s.body_mut(id).unwrap() = b;
    store(s, dim, id, p);
}
fn wait_for_fish(s: &Server, dim: Dim, pos: Vec3, rod: &ItemStack, f: &mut Fishing) {
    let speed = 1 + (rand::random::<f32>() < 0.25 && s.rains_on(dim, block_pos([pos[0], pos[1] + 1.0, pos[2]]))) as i32;
    let bubbles = |kind: u16, at: Vec3, spread: f32, n: i32| {
        let k = Packet::new(s2c::LEVEL_PARTICLES).varint(kind as i32).bool(false).bool(false).f64(at[0]).f64(at[1]).f64(at[2]);
        let k = k.f32(spread).f32(0.0).f32(spread).f32(0.2).f32(0.2).f32(0.2).varint(n).varint(0);
        s.broadcast_near(dim, at, 32.0, k, None);
    };
    let surface = pos[1].floor() + 1.0;
    if f.bite > 0 {
        f.bite -= 1;
    } else if f.approach > 0 {
        f.approach -= speed;
        if f.approach > 0 {
            f.angle += (rand::random::<f64>() - rand::random::<f64>()) * 0.16;
            let d = f.approach as f64 * 0.1;
            let at = [pos[0] + f.angle.sin() * d, surface, pos[2] + f.angle.cos() * d];
            if info(s.block(dim, block_pos([at[0], at[1] - 1.0, at[2]]))).fluid_kind() == 1 {
                bubbles(gourd_data::particle::FISHING, at, 0.05, 2);
            }
        } else {
            s.sound(dim, pos, sound::ENTITY_FISHING_BOBBER_SPLASH, 6, 0.25, crate::survival::pitch(), None);
            bubbles(gourd_data::particle::BUBBLE, [pos[0], surface, pos[2]], 0.25, 6);
            bubbles(gourd_data::particle::FISHING, [pos[0], surface, pos[2]], 0.25, 6);
            f.bite = rand::random_range(20..=40);
        }
    } else if f.wait > 0 {
        f.wait -= speed;
        if f.wait <= 0 {
            f.angle = rand::random::<f64>() * std::f64::consts::TAU;
            f.approach = rand::random_range(20..=80);
        }
    } else {
        f.wait = (rand::random_range(100..=600) - 100 * enchant(rod, enchantment::LURE)).max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rays_hit_boxes() {
        let b = Aabb { min: [2.0, 0.0, -1.0], max: [3.0, 2.0, 1.0] };
        assert_eq!(ray_box([0.0, 1.0, 0.0], [4.0, 0.0, 0.0], &b), Some(0.5));
        assert_eq!(ray_box([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], &b), None);
        assert_eq!(ray_box([0.0, 5.0, 0.0], [4.0, 0.0, 0.0], &b), None);
        assert_eq!(ray_box([2.5, 1.0, 0.0], [0.0, 0.1, 0.0], &b), Some(0.0));
    }
}
