//! Experience orbs, and evoker fangs because they are just as simple.
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::physics;
use crate::server::Server;
use crate::survival::{Cause, hurt};
use gourd_data::{damage_type, entity as e, metadata as md, packet::play_s2c as s2c, sound};
use gourd_protocol::Packet;
use gourd_world::Dim;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orb {
    pub value: i32,
    /// Merged orbs of the same value.
    pub count: i32,
}

/// Drops experience, split into orbs like vanilla.
pub fn drop_xp(s: &mut Server, dim: Dim, pos: Vec3, mut amount: i32) {
    const SIZES: [i32; 11] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1];
    while amount > 0 {
        let value = SIZES.into_iter().find(|v| *v <= amount).unwrap_or(1);
        amount -= value;
        let r = || rand::random_range(-0.2..0.2);
        spawn_orb(s, dim, pos, [r(), rand::random_range(0.1..0.4), r()], Orb { value, count: 1 });
    }
}
pub fn spawn_orb(s: &mut Server, dim: Dim, pos: Vec3, vel: Vec3, orb: Orb) -> EntityId {
    let mut b = Body::new(e::EXPERIENCE_ORB, dim, pos);
    b.vel = vel;
    b.meta.set(md::EXPERIENCE_ORB_DATA_VALUE, |p| p.varint(orb.value));
    s.spawn(b, Kind::Orb(orb))
}

pub fn tick(s: &mut Server) {
    let mut taken = vec![];
    let mut bites = vec![];
    for w in &mut s.worlds {
        let ids: Vec<EntityId> =
            w.entities.iter().filter(|(_, e)| matches!(e.kind, Kind::Orb(_) | Kind::Fangs(_)) && !e.removed).map(|e| *e.0).collect();
        for id in ids {
            let mut entity = w.entities.remove(&id).expect("listed above");
            let b = &mut entity.body;
            match entity.kind {
                Kind::Fangs(owner) => {
                    if b.age == 8 {
                        bites.push((id, owner, b.dim, b.pos));
                    }
                    entity.removed = b.age > 22;
                }
                Kind::Orb(orb) if w.chunks.contains_key(&b.chunk()) => {
                    let players = s.players.values().filter(|p| p.body.dim == b.dim && !p.dead && p.gamemode != crate::player::GameMode::Spectator);
                    let near = players.map(|p| (distance(p.body.pos, b.pos), p)).filter(|p| p.0 < 8.0).min_by(|a, b| a.0.total_cmp(&b.0));
                    if let Some((d, p)) = near {
                        let to = [p.body.pos[0], p.body.pos[1] + 0.8, p.body.pos[2]];
                        let pull = (1.0 - d / 8.0).powi(2) * 0.1;
                        let dir = physics::normalize(std::array::from_fn(|i| to[i] - b.pos[i]));
                        (0..3).for_each(|i| b.vel[i] += dir[i] * pull);
                        if d < 1.4 && b.age > 10 && s.tick.is_multiple_of(2) && !taken.iter().any(|t: &(_, _, _)| t.0 == p.body.id) {
                            taken.push((p.body.id, id, orb.value * orb.count));
                            entity.removed = true;
                        }
                    }
                    let m = physics::medium(w, b);
                    b.vel[1] = if m.water > 0.0 { (b.vel[1] + 0.005).min(0.06) } else { b.vel[1] - 0.03 };
                    let falls = b.vel[1];
                    physics::move_body(w, b, 0.0);
                    let f = if b.on_ground { 0.588 } else { 0.98 };
                    b.vel = [b.vel[0] * f, if b.on_ground { -falls * 0.4 } else { b.vel[1] * 0.98 }, b.vel[2] * f];
                    entity.removed |= b.age > 6000 || m.lava > 0.0;
                }
                _ => {}
            }
            w.entities.insert(id, entity);
        }
    }
    for (player, orb, points) in taken {
        s.send_watchers(orb, Packet::new(s2c::TAKE_ITEM_ENTITY).varint(orb).varint(player).varint(1), false);
        let Some(b) = s.body(player) else { continue };
        s.sound(b.dim, b.pos, sound::ENTITY_EXPERIENCE_ORB_PICKUP, 7, 0.1, rand::random_range(0.55..1.25), None);
        crate::survival::add_xp(s, player, points);
    }
    for (id, owner, dim, pos) in bites {
        s.send_watchers(id, Packet::new(s2c::ENTITY_EVENT).i32(id).u8(4), false);
        s.sound(dim, pos, sound::ENTITY_EVOKER_FANGS_ATTACK, 5, 1.0, 1.0, None);
        let players = s.players.values().map(|p| &p.body);
        let hit = players.chain(s.world(dim).entities.values().filter(|e| e.mob().is_some()).map(|e| &e.body));
        let hit = hit.filter(|b| b.id != owner && b.dim == dim && distance(b.pos, pos) < 0.9).map(|b| b.id);
        for target in hit.collect::<Vec<_>>() {
            hurt(s, target, 6.0, Cause { kind: damage_type::INDIRECT_MAGIC, attacker: Some(owner), direct: Some(id) });
        }
    }
}
