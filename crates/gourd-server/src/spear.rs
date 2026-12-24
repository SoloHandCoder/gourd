//! Spears: thrusts through everybody in line, and charges with the point held forward.
use crate::entity::{Body, EntityId, Vec3, distance};
use crate::physics::{body_box, raycast_solid};
use crate::server::Server;
use crate::stats::{Hit, component, enchant_bonus};
use crate::survival::{Cause, hurt};
use crate::using::Using;
use gourd_data::{damage_type, entity, id_of, in_tag, sound};
use gourd_protocol::ItemStack;
use serde_json::Value;

/// Everybody the point of a spear reaches, and nothing behind walls.
fn in_line(s: &Server, attacker: EntityId, weapon: &ItemStack) -> Vec<EntityId> {
    let Some(p) = s.players.get(&attacker) else { return vec![] };
    let range = component(weapon, "attack_range");
    let number = |k: &str, or: f64| range[k].as_f64().unwrap_or(or);
    let creative = p.gamemode == crate::player::GameMode::Creative;
    let (near, far) = if creative {
        (number("min_creative_reach", 0.0), number("max_creative_reach", 5.0))
    } else {
        (number("min_reach", 0.0), number("max_reach", 3.0))
    };
    let (dim, eye, look) = (p.body.dim, p.body.eye(), p.body.look());
    let step: Vec3 = look.map(|c| c * far);
    let wall = raycast_solid(s.world(dim), eye, step).map_or(1.0, |(_, _, at)| distance(at, eye) / far);
    let mut hits = crate::projectile::all_hits(s, dim, eye, step, number("hitbox_margin", 0.0), |e| e == attacker);
    // too close is as bad as too far: the point must be able to reach them
    hits.retain(|h| h.0 < wall && s.body(h.1).is_none_or(|b| farthest(b, eye) >= near));
    hits.into_iter().map(|h| h.1).collect()
}
fn farthest(b: &Body, from: Vec3) -> f64 {
    let a = body_box(b);
    let d: Vec3 = std::array::from_fn(|i| (from[i] - a.min[i]).abs().max((from[i] - a.max[i]).abs()));
    distance(d, [0.0; 3])
}

/// Thrust with a spear: hits everybody in line.
pub fn stab(s: &mut Server, attacker: EntityId) {
    let Some(p) = s.players.get(&attacker) else { return };
    let (weapon, swing) = (p.inventory.held().clone(), p.vitals.swing);
    if !component(&weapon, "piercing_weapon").is_object() {
        return;
    }
    for target in in_line(s, attacker, &weapon) {
        // one thrust, however many it hits
        if let Some(p) = s.players.get_mut(&attacker) {
            p.vitals.swing = swing;
        }
        crate::combat::player_attack(s, attacker, target);
    }
    if let Some(p) = s.players.get_mut(&attacker) {
        p.vitals.swing = 0;
    }
}

/// Blocks per second.
fn speed(s: &Server, id: EntityId) -> Vec3 {
    let Some(b) = s.body(id) else { return [0.0; 3] };
    let ridden = b.vehicle.and_then(|v| s.body(v)).map_or(b.vel, |v| v.vel);
    s.players.get(&id).map_or(ridden, |p| p.vitals.last_step).map(|c| c * 20.0)
}
/// Every tick while the point is held forward.
pub fn charge(s: &mut Server, id: EntityId, using: Using) {
    let Some(p) = s.players.get(&id).filter(|p| !p.dead) else { return };
    let weapon = p.inventory.slots[p.inventory.hand_slot(using.hand)].clone();
    let k = component(&weapon, "kinetic_weapon");
    let delay = k["delay_ticks"].as_u64().unwrap_or(0) as u32;
    if !k.is_object() || using.ticks < delay {
        return;
    }
    let (used, look, pause) = (using.ticks - delay, p.body.look(), k["contact_cooldown_ticks"].as_u64().unwrap_or(10));
    let along = |v: Vec3| v.iter().zip(look).map(|(a, b)| a * b).sum::<f64>();
    let own = along(speed(s, id));
    let kind = component(&weapon, "damage_type").as_str().and_then(|n| id_of("damage_type", n)).unwrap_or(damage_type::PLAYER_ATTACK);
    let mut hit_any = false;
    for target in in_line(s, id, &weapon) {
        let now = s.tick;
        let Some(p) = s.players.get_mut(&id) else { return };
        let last = p.vitals.stabbed.iter_mut().find(|t| t.0 == target);
        match last {
            Some(t) if now < t.1 + pause => continue,
            Some(t) => t.1 = now,
            None => p.vitals.stabbed.push((target, now)),
        }
        if s.players.contains_key(&target) && !s.config.pvp {
            continue;
        }
        let relative = (own - along(speed(s, target))).max(0.0);
        let meets = |c: &Value| {
            let least = |k: &str| c[k].as_f64().unwrap_or(0.0);
            c.is_object()
                && used as u64 <= c["max_duration_ticks"].as_u64().unwrap_or(0)
                && own >= least("min_speed")
                && relative >= least("min_relative_speed")
        };
        let (wound, push, unseat) = (meets(&k["damage_conditions"]), meets(&k["knockback_conditions"]), meets(&k["dismount_conditions"]));
        if !wound && !push && !unseat {
            continue;
        }
        let what = s.body(target).map(|b| b.kind);
        let bonus = enchant_bonus(&weapon, 0, "damage", Hit { damage_type: Some(kind), target: what, direct: Some(entity::PLAYER) });
        let amount = 1.0 + (relative * k["damage_multiplier"].as_f64().unwrap_or(1.0)).floor() + bonus;
        let wounded = wound && hurt(s, target, amount as f32, Cause::by(kind, id));
        if push {
            crate::survival::knockback(s, target, 0.4, look[0], look[2]);
        }
        let seated =
            unseat && s.body(target).is_some_and(|b| b.vehicle.is_some() && !in_tag("entity_type", "cannot_be_dismounted_by_item_usage", b.kind));
        if seated {
            crate::mobs::dismount(s, target);
        }
        if wounded {
            crate::combat::burden(s, target, &weapon);
            s.wear_equipment(id, using.hand as usize & 1, 1);
        }
        hit_any |= wounded || push || seated;
    }
    if hit_any {
        s.entity_event(id, 2);
        let Some(p) = s.players.get(&id) else { return };
        let noise = k["hit_sound"].as_str().and_then(|n| id_of("sound_event", n)).unwrap_or(sound::ITEM_SPEAR_HIT);
        s.sound(p.body.dim, p.body.pos, noise, 7, 1.0, 1.0, None);
        let count = p.vitals.stabbed.iter().filter(|t| s.players.contains_key(&t.0) || s.mob(t.0).is_some()).count();
        crate::progress::trigger(s, id, "spear_mobs", crate::progress::Facts { number: count as i64, ..Default::default() });
    }
}
