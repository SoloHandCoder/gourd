//! Creaking hearts: the creaking that walks around one at night can only be harmed through it.
use super::{center, entity, entity_mut, vibration};
use crate::blocks::{FACE_NAMES, offset};
use crate::entity::{Body, EntityId, distance};
use crate::mobs::save::{from_uuid, uuid};
use crate::physics;
use crate::server::Server;
use crate::survival::Cause;
use crate::world::World;
use ::uuid::Uuid;
use gourd_data::{Aabb, State, block, block_in_tag, entity as e, game_event as g, info, metadata as md, particle, prop, prop_on, sound, state, with};
use gourd_protocol::Nbt;
use gourd_world::{BlockPos, Dim};
use rand::random_range;
use rand::seq::SliceRandom;

/// What a heart remembers besides its block entity.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heart {
    /// Ticks it still groans after its creaking was hit.
    pain: u32,
    /// Ticks it has been looking for its creaking after loading.
    missing: u32,
    /// Looks in a row at which a player's head was inside the creaking.
    stuck: u32,
    pub output: u8,
}
const PAIN: u32 = 100;

fn active(s: &Server, dim: Dim) -> bool {
    dim == Dim::Overworld && (12600..23401).contains(&(s.day_time % 24000))
}
fn has_logs(w: &World, p: BlockPos, st: State) -> bool {
    let axis = prop(st, "axis").unwrap_or("y");
    let first = match axis {
        "x" => 4,
        "z" => 2,
        _ => 0,
    };
    let fits = |s: State| block_in_tag(s, "pale_oak_logs") && prop(s, "axis").is_none_or(|a| a == axis);
    [first, first + 1].iter().all(|f| fits(w.get(offset(p, *f))))
}
/// A heart takes root between two pale oak logs.
pub fn neighbour_changed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if prop(st, "creaking_heart_state") == Some("uprooted") && has_logs(s.world(dim), p, st) {
        let to = if active(s, dim) { "awake" } else { "dormant" };
        s.set_block(dim, p, with(st, "creaking_heart_state", to));
    }
}
fn home(b: &Body) -> Option<BlockPos> {
    match b.nbt.get("home_pos") {
        Some(Nbt::IntArray(v)) if v.len() == 3 => Some((v[0], v[1], v[2])),
        _ => None,
    }
}
fn protector(s: &Server, dim: Dim, id: Option<Uuid>) -> Option<EntityId> {
    let id = id?;
    s.world(dim).entities.values().find(|e| e.body.uuid == id && !e.removed && e.body.kind == e::CREAKING).map(|e| e.body.id)
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let phase = prop(st, "creaking_heart_state").unwrap_or("");
    let saved = entity(s, dim, p).and_then(|b| b.nbt.get("creaking")).and_then(uuid);
    let mut heart = s.world(dim).devices.hearts.get(&p).copied().unwrap_or_default();
    let turn = (s.tick as i64 + p.0 as i64 + p.2 as i64).rem_euclid(20) == 0;
    if phase == "uprooted" || !turn && saved.is_none() && heart.pain == 0 {
        return;
    }
    let own = protector(s, dim, saved);
    let at = center(p);
    let far = own.and_then(|c| s.body(c)).map(|b| distance(b.pos, [at[0], at[1] - 0.5, at[2]]));
    heart.output = far.map_or(0, |d| 15 - (d.min(32.0) / 32.0 * 15.0) as u8);
    if heart.pain > 0 {
        if let Some(b) = own.and_then(|c| s.body(c)).filter(|_| heart.pain.is_multiple_of(10)) {
            let way = 0.2 + 0.8 * (PAIN - heart.pain) as f64 / PAIN as f64;
            let from = [b.pos[0], b.pos[1] + 1.35, b.pos[2]];
            let to = std::array::from_fn(|i| from[i] + (at[i] - from[i]) * way);
            s.sound(dim, to, sound::BLOCK_CREAKING_HEART_HURT, 4, heart.pain as f32 / 200.0 + 0.5, 1.0, None);
        }
        heart.pain -= 1;
    }
    heart.missing = if saved.is_some() && own.is_none() { heart.missing + 1 } else { 0 };
    if heart.missing > 30 {
        forget(s, dim, p);
    }
    s.world_mut(dim).devices.hearts.insert(p, heart);
    if !turn {
        return;
    }
    let night = active(s, dim);
    let next = match night {
        _ if saved.is_none() && !has_logs(s.world(dim), p, st) => "uprooted",
        true => "awake",
        false => "dormant",
    };
    if next != phase {
        s.set_block(dim, p, with(st, "creaking_heart_state", next));
    }
    let holds = own.and_then(|c| s.body(c)).map(physics::body_box).is_some_and(|a| {
        let inside = |v: crate::entity::Vec3| (0..3).all(|i| (a.min[i]..a.max[i]).contains(&v[i]));
        s.players.values().any(|p| p.body.dim == dim && !p.dead && inside(p.body.eye()))
    });
    heart.stuck = if holds { heart.stuck + 1 } else { 0 };
    s.world_mut(dim).devices.hearts.insert(p, heart);
    if let Some(c) = own {
        let bound = !s.mob(c).is_some_and(|m| m.persistent);
        if !night && bound || far.is_some_and(|d| d > 34.0) || heart.stuck > 4 {
            crumble(s, c);
            forget(s, dim, p);
        }
    } else if saved.is_none() && next == "awake" && s.difficulty() != 0 && s.rules.spawn_mobs && s.rules.spawn_monsters {
        let near = s.players.values().any(|o| o.body.dim == dim && !o.dead && o.can_be_hurt() && distance(o.body.pos, at) < 32.0);
        if near {
            guard(s, dim, p);
        }
    }
}
fn forget(s: &mut Server, dim: Dim, p: BlockPos) {
    if let Some(b) = entity_mut(s, dim, p) {
        b.nbt.remove("creaking");
    }
}
/// Calls a creaking onto solid ground nearby.
fn guard(s: &mut Server, dim: Dim, p: BlockPos) {
    let ty = gourd_data::entity_type(e::CREAKING);
    for _ in 0..5 {
        let (x, z) = (p.0 + random_range(-16..=16), p.2 + random_range(-16..=16));
        let w = s.world(dim);
        let (mid, half) = ([x as f64 + 0.5, z as f64 + 0.5], ty.width / 2.0);
        let stands = |y: &i32| {
            let ground = w.get((x, y - 1, z));
            let area = Aabb { min: [mid[0] - half, *y as f64, mid[1] - half], max: [mid[0] + half, *y as f64 + ty.height, mid[1] + half] };
            info(ground).face_sturdy(1) && !block_in_tag(ground, "leaves") && physics::is_free(w, area)
        };
        let Some(y) = (p.1 - 8..=p.1 + 8).rev().find(stands) else { continue };
        let pos = [mid[0], y as f64, mid[1]];
        let bind = |b: &mut Body, _: &mut crate::mobs::Mob| {
            b.nbt.set("home_pos", vec![p.0, p.1, p.2]);
            show_home(b);
        };
        let Some(c) = crate::mobs::spawn_with(s, dim, pos, e::CREAKING, bind) else { return };
        let id = s.body(c).map(|b| b.uuid);
        if let (Some(id), Some(b)) = (id, entity_mut(s, dim, p)) {
            b.nbt.set("creaking", from_uuid(id));
        }
        s.entity_event(c, 60);
        s.sound(dim, pos, sound::ENTITY_CREAKING_SPAWN, 5, 1.0, 1.0, None);
        s.block_sound(dim, p, sound::BLOCK_CREAKING_HEART_SPAWN, 1.0, 1.0, None);
        vibration::emit(s, dim, g::ENTITY_PLACE, pos, Some(c));
        return;
    }
}
/// Tells clients about the heart a creaking belongs to.
pub fn show_home(b: &mut Body) {
    if let Some(p) = home(b) {
        b.meta.set(md::CREAKING_HOME_POS, |k| k.bool(true).pos(p));
    }
}
/// A creaking falls to pieces.
fn crumble(s: &mut Server, id: EntityId) {
    let Some(e) = s.entity_mut(id) else { return };
    e.removed = true;
    let (dim, pos) = (e.body.dim, e.body.pos);
    let at = [pos[0], pos[1] + 1.35, pos[2]];
    super::block_particles(s, dim, state::PALE_OAK_WOOD, at, [0.27, 0.8, 0.27], 0.0, 100);
    super::block_particles(s, dim, state::CREAKING_HEART, at, [0.27, 0.8, 0.27], 0.0, 10);
    s.sound(dim, pos, sound::ENTITY_CREAKING_DEATH, 5, 1.0, 1.0, None);
}
/// The heart was broken or blown up.
pub fn broken(s: &mut Server, dim: Dim, p: BlockPos, st: State, creaking: Option<&Nbt>) {
    s.world_mut(dim).devices.hearts.remove(&p);
    if let Some(c) = protector(s, dim, creaking.and_then(uuid)) {
        crumble(s, c);
    }
    let pays = s.actor.and_then(|a| s.players.get(&a)).is_some_and(|p| !p.creative());
    if pays && prop_on(st, "natural") {
        crate::xp::spawn(s, dim, center(p), random_range(20..=24));
    }
}
/// Hits on a creaking with a heart only hurt the heart. `None` for all other mobs.
pub fn struck(s: &mut Server, id: EntityId, cause: Cause) -> Option<bool> {
    let b = s.body(id)?;
    let (dim, pos, p) = (b.dim, b.pos, home(b)?);
    if cause.is("bypasses_invulnerability") {
        return None;
    }
    let player = cause.attacker.filter(|a| s.players.contains_key(a));
    if player.is_none() && cause.direct.is_none() {
        return Some(false);
    }
    s.entity_event(id, 66);
    s.sound(dim, pos, sound::ENTITY_CREAKING_SWAY, 5, 1.0, 1.0, None);
    let own = entity(s, dim, p).and_then(|b| b.nbt.get("creaking")).and_then(uuid);
    let mut heart = s.world(dim).devices.hearts.get(&p).copied().unwrap_or_default();
    if player.is_some() && heart.pain == 0 && protector(s, dim, own) == Some(id) {
        heart.pain = PAIN;
        s.world_mut(dim).devices.hearts.insert(p, heart);
        super::particles(s, dim, particle::PALE_OAK_LEAVES, center(p), [0.4; 3], 0.0, 20);
        if prop(s.block(dim, p), "creaking_heart_state") == Some("awake") {
            (0..random_range(2..=3)).for_each(|_| resin(s, dim, p));
        }
    }
    Some(true)
}
/// Lets resin come out of the logs around a heart.
fn resin(s: &mut Server, dim: Dim, p: BlockPos) {
    let mut logs = vec![p];
    let mut i = 0;
    while i < logs.len() && i < 64 {
        let at = logs[i];
        i += 1;
        let mut faces: Vec<usize> = (0..6).collect();
        faces.shuffle(&mut rand::rng());
        for f in faces {
            let q = offset(at, f);
            let st = s.block(dim, q);
            if block_in_tag(st, "pale_oak_logs") {
                let far = (q.0 - p.0).abs() + (q.1 - p.1).abs() + (q.2 - p.2).abs();
                if far <= 2 && !logs.contains(&q) {
                    logs.push(q);
                }
                continue;
            }
            if at == p {
                continue;
            }
            let side = FACE_NAMES[f ^ 1];
            let clump = match st {
                0 => (0..6).fold(state::RESIN_CLUMP, |c, f| with(c, FACE_NAMES[f], "false")),
                _ if info(st).block == block::RESIN_CLUMP && !prop_on(st, side) => st,
                _ => continue,
            };
            s.set_block(dim, q, with(clump, side, "true"));
            s.block_sound(dim, q, sound::BLOCK_RESIN_PLACE, 1.0, 1.0, None);
            return;
        }
    }
}
