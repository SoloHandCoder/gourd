//! Conduits in their frame of prismarine.
use super::{entity, entity_mut, show};
use crate::blocks::center;
use crate::effects::{self, Effect};
use crate::entity::{EntityId, distance};
use crate::server::Server;
use crate::survival::{Cause, hurt};
use gourd_data::{block_in_tag, damage_type, effect, info, sound};
use gourd_protocol::Nbt;
use gourd_world::{BlockPos, Dim};

/// Frame blocks for a conduit that also attacks.
const HUNTING: usize = 42;

/// Number of frame blocks around a conduit, `None` if it is not surrounded by water.
fn frame(s: &Server, dim: Dim, p: BlockPos) -> Option<usize> {
    let w = s.world(dim);
    let cube = |r: i32| (-r..=r).flat_map(move |x| (-r..=r).flat_map(move |y| (-r..=r).map(move |z| (x, y, z))));
    let at = |(x, y, z): BlockPos| w.get((p.0 + x, p.1 + y, p.2 + z));
    // three rings around it, one in each plane
    let ring = |(x, y, z): &BlockPos| {
        let far = [x, y, z].map(|c| c.abs() == 2);
        x == &0 && (far[1] || far[2]) || y == &0 && (far[0] || far[2]) || z == &0 && (far[0] || far[1])
    };
    let wet = cube(1).all(|q| info(at(q)).fluid_kind() == 1);
    wet.then(|| cube(2).filter(ring).filter(|q| block_in_tag(at(*q), "conduit_effect_block")).count())
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos) {
    // everything happens on these ticks, but not all conduits need to be looked at on the same one
    let now = s.game_time;
    if !now.is_multiple_of(40) {
        return;
    }
    let blocks = frame(s, dim, p).filter(|n| *n >= 16).unwrap_or(0);
    let Some(b) = entity(s, dim, p) else { return };
    let was = s.world(dim).devices.active.contains(&p);
    let target = b.nbt.get("Target").cloned();
    if was != (blocks > 0) {
        s.block_sound(dim, p, if was { sound::BLOCK_CONDUIT_DEACTIVATE } else { sound::BLOCK_CONDUIT_ACTIVATE }, 1.0, 1.0, None);
        let active = &mut s.world_mut(dim).devices.active;
        if was {
            active.remove(&p)
        } else {
            active.insert(p)
        };
    }
    if blocks == 0 {
        return;
    }
    let ambient = if now.is_multiple_of(80) { sound::BLOCK_CONDUIT_AMBIENT } else { sound::BLOCK_CONDUIT_AMBIENT_SHORT };
    s.block_sound(dim, p, ambient, 1.0, 1.0, None);
    let (range, c) = ((blocks / 7 * 16) as f64, center(p));
    let near = s.players.values().filter(|a| !a.dead && a.body.dim == dim && distance(a.body.pos, c) < range);
    let ids: Vec<EntityId> = near.map(|a| a.body.id).filter(|id| crate::using::wet(s, *id)).collect();
    for id in ids {
        effects::add(s, id, Effect::new(effect::CONDUIT_POWER, 0, 260));
    }
    let target = if blocks >= HUNTING { hunt(s, dim, p, target.as_ref()) } else { None };
    let id = target.and_then(|t| s.body(t)).map(|b| b.uuid.as_u128());
    let saved: Option<Nbt> = id.map(|id| (0..4).map(|i| (id >> (96 - i * 32)) as i32).collect::<Vec<_>>().into());
    if entity(s, dim, p).is_some_and(|b| b.nbt.get("Target") != saved.as_ref())
        && let Some(b) = entity_mut(s, dim, p)
    {
        match saved {
            Some(t) => b.nbt.set("Target", t),
            None => b.nbt.remove("Target"),
        }
        show(s, dim, p);
    }
    if let Some(t) = target {
        if let Some(at) = s.body(t).map(|b| b.pos) {
            s.sound(dim, at, sound::BLOCK_CONDUIT_ATTACK_TARGET, 4, 1.0, 1.0, None);
        }
        hurt(s, t, 4.0, Cause::new(damage_type::MAGIC));
    }
}
/// The monster to attack: the last one while it is alive and close, or a random new one.
fn hunt(s: &Server, dim: Dim, p: BlockPos, old: Option<&Nbt>) -> Option<EntityId> {
    let c = center(p);
    let old = match old {
        Some(Nbt::IntArray(a)) if a.len() == 4 => Some(a.iter().fold(0u128, |id, v| id << 32 | *v as u32 as u128)),
        _ => None,
    };
    let monster = |e: &&crate::entity::Entity| {
        !e.removed && gourd_data::entity_type(e.body.kind).category == "monster" && crate::survival::health(s, e.body.id).is_some_and(|h| h > 0.0)
    };
    let mut near = s.world(dim).entities.values().filter(monster).filter(|e| distance(e.body.pos, c) < 9.0);
    if let Some(old) = old {
        return near.find(|e| e.body.uuid.as_u128() == old).map(|e| e.body.id);
    }
    let all: Vec<EntityId> = near.filter(|e| info(s.block(dim, e.body.block_pos())).fluid_kind() == 1).map(|e| e.body.id).collect();
    (!all.is_empty()).then(|| all[rand::random_range(0..all.len())])
}
