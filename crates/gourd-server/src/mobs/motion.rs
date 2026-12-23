//! Carries out what a mob wants to do: walking, swimming, flying, falling.
use super::Act;
use super::ai::{Brain, turn, yaw_to};
use super::table::Motion;
use crate::physics::{self, Travel};
use gourd_data::{damage_type, entity as e, flag, info, sound};

/// Cruising speed of flyers and swimmers in blocks per tick.
fn cruise(kind: u16) -> f64 {
    match kind {
        e::GHAST | e::HAPPY_GHAST | e::WITHER => 0.15,
        e::PHANTOM => 0.45,
        e::ENDER_DRAGON => 0.6,
        e::VEX => 0.3,
        e::BEE | e::ALLAY => 0.18,
        e::BAT | e::PARROT => 0.22,
        e::DOLPHIN => 0.35,
        e::SQUID | e::GLOW_SQUID | e::TURTLE => 0.1,
        e::GUARDIAN | e::ELDER_GUARDIAN | e::NAUTILUS | e::ZOMBIE_NAUTILUS => 0.2,
        e::DROWNED => 0.11,
        _ => 0.13,
    }
}

pub(super) fn tick(k: &mut Brain) {
    crowd(k);
    let (b, m) = (&mut *k.b, k.medium);
    let wet = m.water > 0.0;
    match k.def.motion {
        // shulkers hold on to their block
        Motion::Still => return,
        Motion::Fly => return glide(k),
        Motion::Swim | Motion::Amphibious if wet => return glide(k),
        _ => {}
    }
    // Nothing pushes it and it wants nothing: check the ground only now and then.
    let still = k.wish.dir == [0.0; 3] && !k.wish.jump && b.on_ground && b.vel[0] == 0.0 && b.vel[2] == 0.0;
    if still && !wet && m.lava == 0.0 && m.stuck.is_none() && !(b.age + b.id as u32).is_multiple_of(5) {
        return;
    }
    let speed = b.attribute("movement_speed") * if k.m.small { 1.5 } else { 1.0 };
    let hops = k.def.motion == Motion::Hop;
    let speed = if hops { 0.2 + 0.1 * k.m.look.size as f64 } else { speed };
    let mut t = Travel {
        input: k.wish.dir.map(|c| c * speed * k.wish.speed * 0.98),
        jump: k.wish.jump.then(|| b.attribute("jump_strength")),
        gravity: b.attribute("gravity"),
        step: b.attribute("step_height"),
        climbs: k.def.climbs,
        ..Travel::default()
    };
    if hops && k.b.kind == e::MAGMA_CUBE {
        t.jump = t.jump.map(|j| j + 0.1 * k.m.look.size as f64);
    }
    // the undead sink, everyone else keeps the head above water
    let floats = !k.def.breathes_water || k.def.motion == Motion::Hop;
    if floats && (m.water > 0.4 || m.lava > 0.0) && rand::random::<f32>() < 0.8 {
        t.jump = Some(0.42);
    }
    let b = &mut *k.b;
    if b.kind == e::RABBIT && b.on_ground && t.input != [0.0; 3] {
        t.jump = Some(0.35);
    }
    if b.kind == e::FROG && t.jump.is_some() {
        t.jump = Some(0.5);
    }
    // fish out of water
    if k.def.motion == Motion::Swim && b.on_ground && (b.age + b.id as u32).is_multiple_of(12) {
        t.jump = Some(0.4);
        b.vel[0] += rand::random_range(-0.1..0.1);
        b.vel[2] += rand::random_range(-0.1..0.1);
    }
    let fall = b.fall_distance;
    let hit = physics::travel(k.w, b, &m, t);
    match b.kind {
        // lava walkers
        e::STRIDER if m.lava > 0.0 => b.vel[1] = (b.vel[1] + 0.06).min(0.1),
        e::CHICKEN | e::BLAZE if !b.on_ground && b.vel[1] < 0.0 => b.vel[1] *= 0.6,
        _ => {}
    }
    if b.kind == e::BLAZE
        && let Some(t) = k.m.target.and_then(|t| k.s.get(t))
        && t.pos[1] + t.eye > b.pos[1] + b.ty().eye
    {
        b.vel[1] += (0.3 - b.vel[1]) * 0.3;
    }
    if b.on_ground && fall > 0.0 {
        b.fall_distance = 0.0;
        land(k, fall);
    }
    if hit.x || hit.z {
        // whatever is in the way: try to get over it
        k.b.vel[1] = if k.def.climbs { 0.2 } else { k.b.vel[1] };
    }
}

fn land(k: &mut Brain, fall: f64) {
    let below = k.b.block_pos();
    let ground = info(k.w.get((below.0, below.1 - 1, below.2)));
    let damage = (fall - k.b.attribute("safe_fall_distance")).ceil() * k.b.attribute("fall_damage_multiplier");
    if damage >= 1.0 && !k.def.no_fall_damage && k.medium.water == 0.0 && !ground.is(flag::AIR) {
        k.act(Act::Hurt(damage_type::FALL, damage as f32));
        k.act(Act::Sound(if damage > 4.0 { sound::ENTITY_GENERIC_BIG_FALL } else { sound::ENTITY_GENERIC_SMALL_FALL }, 1.0));
    }
    if k.def.motion == Motion::Hop && k.m.look.size > 1 {
        let s = if k.b.kind == e::MAGMA_CUBE { sound::ENTITY_MAGMA_CUBE_SQUISH } else { sound::ENTITY_SLIME_SQUISH };
        k.act(Act::Sound(s, 0.4 * k.m.look.size as f32));
    }
}

/// Free movement in three dimensions, for flyers and for swimmers in water.
fn glide(k: &mut Brain) {
    let b = &mut *k.b;
    let swims = k.def.motion != Motion::Fly;
    if k.m.dying > 0 {
        b.vel[1] -= 0.08;
    }
    match k.wish.to {
        Some(to) => {
            let d = std::array::from_fn(|i| to[i] - b.pos[i]);
            let dir = physics::normalize(d);
            let speed = (cruise(b.kind) * k.wish.speed).min(physics::length(d) * 0.5);
            (0..3).for_each(|i| b.vel[i] += (dir[i] * speed - b.vel[i]) * 0.15);
            if d[0].hypot(d[2]) > 0.3 {
                b.yaw = turn(b.yaw, yaw_to(b.pos, to), 15.0);
                if swims || b.kind == e::PHANTOM {
                    b.head_yaw = b.yaw;
                    let sign = if b.kind == e::PHANTOM { 1.0 } else { -1.0 };
                    b.pitch = turn(b.pitch, (sign * d[1].atan2(d[0].hypot(d[2])).to_degrees()) as f32, 10.0);
                }
            }
        }
        // birds and bats that rest come down, the rest hovers
        None if matches!(b.kind, e::PARROT | e::BAT | e::BEE) => {
            b.vel = [b.vel[0] * 0.8, (b.vel[1] - 0.02).max(-0.15), b.vel[2] * 0.8];
        }
        None => b.vel = b.vel.map(|v| v * 0.9),
    }
    if b.kind == e::VEX {
        // flies through walls
        (0..3).for_each(|i| b.pos[i] += b.vel[i]);
        return;
    }
    // fish must not swim up into the air
    if swims && k.medium.water < b.ty().height * b.scale * 0.6 && b.vel[1] > 0.0 && b.kind != e::DOLPHIN {
        b.vel[1] = -0.02;
    }
    b.fall_distance = 0.0;
    let hit = physics::move_body(k.w, b, if b.on_ground { 0.6 } else { 0.0 });
    b.fall_distance = 0.0;
    if hit.x || hit.z || hit.y && !b.on_ground {
        k.lose_point();
        // up the bank
        if swims && k.def.motion == Motion::Amphibious && (hit.x || hit.z) && k.medium.water < 1.0 {
            k.b.vel[1] = 0.3;
        }
    }
}

/// Bodies push each other apart.
fn crowd(k: &mut Brain) {
    if !k.each(2) || k.b.vehicle.is_some() || !k.b.passengers.is_empty() || k.b.kind == e::BAT {
        return;
    }
    let (pos, half, height) = (k.b.pos, k.b.ty().width * k.b.scale / 2.0, k.b.ty().height * k.b.scale);
    let mut push = [0.0; 2];
    for s in k.s.near(pos, half + 1.5) {
        let d = [pos[0] - s.pos[0], pos[2] - s.pos[2]];
        let gap = d[0].abs().max(d[1].abs());
        if s.id != k.b.id && gap < half + s.half && gap > 0.01 && pos[1] < s.pos[1] + s.height && s.pos[1] < pos[1] + height {
            let f = 0.1 * (1.0 / gap).min(1.0) / gap.sqrt().max(0.1);
            push = [push[0] + d[0] * f, push[1] + d[1] * f];
        }
    }
    k.b.vel[0] += push[0].clamp(-0.2, 0.2);
    k.b.vel[2] += push[1].clamp(-0.2, 0.2);
}
