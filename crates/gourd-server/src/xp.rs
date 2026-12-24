//! Experience orbs.
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::server::Server;
use crate::stats::{enchant, max_damage};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{enchantment, entity, metadata, sound};
use gourd_protocol::Packet;
use gourd_world::Dim;

/// Orb sizes, biggest first.
const SIZES: [i32; 11] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1];

/// Drops `points` as a few orbs.
pub fn spawn(s: &mut Server, dim: Dim, pos: Vec3, mut points: i32) {
    while points > 0 {
        let value = SIZES.into_iter().find(|v| *v <= points).unwrap_or(1);
        points -= value;
        let r = || (rand::random::<f64>() - 0.5) * 0.4;
        let mut b = Body::new(entity::EXPERIENCE_ORB, dim, pos);
        b.vel = [r(), rand::random::<f64>() * 0.4, r()];
        b.meta.set(metadata::EXPERIENCE_ORB_DATA_VALUE, |p| p.varint(value));
        s.spawn(b, Kind::Xp { value, count: 1 });
    }
}

pub fn tick(s: &mut Server) {
    for d in Dim::ALL {
        let orbs: Vec<EntityId> =
            s.world(d).entities.iter().filter(|(_, e)| matches!(e.kind, Kind::Xp { .. }) && !e.removed).map(|(i, _)| *i).collect();
        for &id in &orbs {
            s.contained(crate::contain::Culprit::Entity(id), |s| tick_orb(s, d, id));
        }
        if s.tick % 20 == 0 {
            merge(s, d, &orbs);
        }
    }
}
fn tick_orb(s: &mut Server, dim: Dim, id: EntityId) {
    let near = {
        let Some(b) = s.world(dim).entities.get(&id).map(|e| &e.body) else { return };
        let dist = |p: &crate::player::Player| crate::entity::distance(p.body.pos, b.pos);
        let players = s.players.values().filter(|p| p.body.dim == dim && !p.dead && p.gamemode != crate::player::GameMode::Spectator);
        players.map(|p| (p.body.id, dist(p), p.body.eye())).filter(|p| p.1 < 8.0).min_by(|a, b| a.1.total_cmp(&b.1))
    };
    let wi = dim as usize;
    let mut b = s.worlds[wi].entities[&id].body.clone();
    let wet = crate::survival::submerged(&s.worlds[wi], b.pos, 1);
    if wet {
        b.vel = [b.vel[0] * 0.99, (b.vel[1] + 5e-4).min(0.06), b.vel[2] * 0.99];
    } else {
        b.vel[1] -= 0.03;
    }
    if let Some((_, _, eye)) = near {
        let to = [eye[0] - b.pos[0], eye[1] - 0.81 - b.pos[1], eye[2] - b.pos[2]];
        let len = crate::entity::distance(to, [0.0; 3]);
        if len > 0.01 {
            let pull = (1.0 - len / 8.0).max(0.0).powi(2) * 0.1;
            (0..3).for_each(|i| b.vel[i] += to[i] / len * pull);
        }
    }
    let falling = b.vel[1];
    crate::physics::move_body(&s.worlds[wi], &mut b, 0.0);
    let friction = if b.on_ground { 0.6 * 0.98 } else { 0.98 };
    b.vel = [b.vel[0] * friction, if b.on_ground { -falling * 0.4 } else { b.vel[1] * 0.98 }, b.vel[2] * friction];
    let old = b.age > 6000 || b.pos[1] < (dim.min_y() - 64) as f64;
    let at = b.pos;
    let Some(e) = s.worlds[wi].entities.get_mut(&id) else { return };
    e.body = b;
    e.removed |= old;
    if let Some((player, ..)) = near
        && s.tick % 2 == 0
        && touches(&s.players[&player].body, at)
    {
        pick_up(s, player, id);
    }
}
/// Is something within pickup range of a player?
pub fn touches(player: &Body, at: Vec3) -> bool {
    let (dx, dy, dz) = (at[0] - player.pos[0], at[1] - player.pos[1], at[2] - player.pos[2]);
    dx.abs() < 1.43 && dz.abs() < 1.43 && (-0.75..2.3).contains(&dy)
}
fn pick_up(s: &mut Server, player: EntityId, id: EntityId) {
    let Some(e) = s.worlds.iter_mut().find_map(|w| w.entities.get_mut(&id)) else { return };
    let Kind::Xp { value, count } = &mut e.kind else { return };
    let value = *value;
    *count -= 1;
    e.removed = *count <= 0;
    let (dim, pos) = (e.body.dim, e.body.pos);
    s.broadcast_near_of(player, dim, pos, 64.0, Packet::new(s2c::TAKE_ITEM_ENTITY).varint(id).varint(player).varint(1), None);
    s.sound(dim, pos, sound::ENTITY_EXPERIENCE_ORB_PICKUP, 7, 0.1, (rand::random::<f32>() - rand::random::<f32>()) * 0.35 + 0.9, None);
    let left = mend(s, player, value);
    if left > 0 {
        crate::survival::add_xp(s, player, left);
    }
}
/// Mending: repairs a random damaged item with the points, two durability each. Returns unused points.
fn mend(s: &mut Server, id: EntityId, points: i32) -> i32 {
    let p = &s.players[&id];
    let slots = [p.inventory.hand_slot(0), crate::inventory::OFFHAND, 5, 6, 7, 8];
    let damaged = |i: &usize| {
        let item = &p.inventory.slots[*i];
        !item.is_empty() && item.damage() > 0 && max_damage(item) > 0 && enchant(item, enchantment::MENDING) > 0
    };
    let list: Vec<usize> = slots.into_iter().filter(damaged).collect();
    if list.is_empty() {
        return points;
    }
    let slot = list[rand::random_range(0..list.len())];
    let mut item = p.inventory.slots[slot].clone();
    let fixed = (points * 2).min(item.damage());
    item.set_damage(item.damage() - fixed);
    s.set_slot(id, slot, item);
    points - (fixed + 1) / 2
}
/// Joins equal orbs lying together so big piles stay cheap.
fn merge(s: &mut Server, dim: Dim, orbs: &[EntityId]) {
    let w = s.world_mut(dim);
    let mut seen = gourd_data::fast::HashMap::default();
    for id in orbs {
        let Some(e) = w.entities.get(id).filter(|e| !e.removed) else { continue };
        let Kind::Xp { value, count } = e.kind else { continue };
        let key = (e.body.block_pos(), value);
        match seen.get(&key) {
            None => {
                seen.insert(key, *id);
            }
            Some(first) => {
                w.entities.get_mut(id).unwrap().removed = true;
                if let Kind::Xp { count: c, .. } = &mut w.entities.get_mut(first).unwrap().kind {
                    *c += count;
                }
            }
        }
    }
}
