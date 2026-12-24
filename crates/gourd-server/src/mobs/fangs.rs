//! The jaws evokers let come out of the ground.
use super::acts::cry;
use crate::entity::{Body, EntityId, Kind, distance};
use crate::physics;
use crate::server::Server;
use crate::survival::{Cause, hurt};
use gourd_data::{damage_type, entity as e, packet::play_s2c as s2c, sound};
use gourd_protocol::Packet;

/// A line of fangs towards the target, or a circle when it is close.
pub(super) fn summon(s: &mut Server, id: EntityId, target: EntityId) {
    let (Some(b), Some(t)) = (s.body(id), s.body(target)) else { return };
    let (dim, from, to) = (b.dim, b.pos, t.pos);
    let angle = (to[2] - from[2]).atan2(to[0] - from[0]);
    let spots: Vec<(f64, f64)> = if distance(from, to) < 3.0 {
        (0..5)
            .map(|i| (angle + i as f64 * std::f64::consts::TAU / 5.0, 1.5))
            .chain((0..8).map(|i| (angle + i as f64 * std::f64::consts::FRAC_PI_4, 2.5)))
            .collect()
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

pub fn tick(s: &mut Server) {
    let mut bites = vec![];
    for entity in s.worlds.iter_mut().flat_map(|w| w.entities.values_mut()) {
        let Kind::Fangs(owner) = entity.kind else { continue };
        let b = &entity.body;
        if b.age == 8 {
            bites.push((b.id, owner, b.dim, b.pos));
        }
        entity.removed |= b.age > 22;
    }
    for (id, owner, dim, pos) in bites {
        s.send_watchers(id, Packet::new(s2c::ENTITY_EVENT).i32(id).u8(4), false);
        s.sound(dim, pos, sound::ENTITY_EVOKER_FANGS_ATTACK, 5, 1.0, 1.0, None);
        let players = s.players.values().map(|p| &p.body);
        let hit = players.chain(s.world(dim).entities.values().filter(|e| e.mob().is_some()).map(|e| &e.body));
        let hit = hit.filter(|b| b.id != owner && b.dim == dim && distance(b.pos, pos) < 0.9).map(|b| b.id);
        for target in hit.collect::<Vec<_>>() {
            hurt(s, target, 6.0, Cause { kind: damage_type::INDIRECT_MAGIC, attacker: Some(owner), direct: Some(id), at: None });
        }
    }
}
