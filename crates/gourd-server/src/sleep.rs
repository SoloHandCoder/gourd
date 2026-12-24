//! Beds: sleeping, skipping the night and waking up.
use crate::entity::{EntityId, Kind, Vec3};
use crate::server::Server;
use crate::survival::RespawnPoint;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{Aabb, block_in_tag, block_of, entity, info, metadata, prop, prop_on, shape, state, with};
use gourd_protocol::{Packet, Text};
use gourd_world::{BlockPos, Dim};

const DAY: u64 = 24000;

fn facing(state: u16) -> usize {
    crate::blocks::FACE_NAMES.iter().position(|f| Some(*f) == prop(state, "facing")).unwrap_or(2)
}
fn actionbar(s: &Server, id: EntityId, key: &str) {
    if let Some(p) = s.players.get(&id) {
        p.send(Packet::new(s2c::SYSTEM_CHAT).text(&Text::translate(key, [])).bool(true));
    }
}
/// Can players sleep now (night or thunderstorm)?
fn dark(s: &Server) -> bool {
    (12542..23460).contains(&(s.day_time % DAY)) || s.weather.thundering()
}

/// Right click on a bed: sets the respawn point and sleeps. False if the block is no bed.
pub fn use_bed(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos) -> bool {
    let bed = s.block(dim, pos);
    if !block_in_tag(bed, "beds") {
        return false;
    }
    let head = if prop(bed, "part") == Some("head") { pos } else { crate::blocks::offset(pos, facing(bed)) };
    let state = s.block(dim, head);
    if info(state).block != info(bed).block {
        return true;
    }
    if dim != Dim::Overworld {
        let foot = crate::blocks::offset(head, facing(state) ^ 1);
        s.set_block(dim, foot, state::AIR);
        s.set_block(dim, head, state::AIR);
        let at = crate::blocks::center(head);
        crate::combat::explode_as(s, dim, at, 5.0, true, None, gourd_data::damage_type::BAD_RESPAWN_POINT);
        return true;
    }
    let Some(p) = s.players.get(&id).filter(|p| p.vitals.sleeping.is_none() && !p.dead) else { return true };
    let (at, creative) = (p.body.pos, p.creative());
    let foot = crate::blocks::offset(head, facing(state) ^ 1);
    let close = |b: BlockPos| {
        let c = [b.0 as f64 + 0.5, b.1 as f64, b.2 as f64 + 0.5];
        (at[0] - c[0]).abs() <= 3.0 && (at[1] - c[1]).abs() <= 2.0 && (at[2] - c[2]).abs() <= 3.0
    };
    let above = |b: BlockPos| info(s.block(dim, (b.0, b.1 + 1, b.2))).is(gourd_data::flag::SUFFOCATING);
    if prop_on(state, "occupied") {
        actionbar(s, id, "block.minecraft.bed.occupied");
    } else if !close(head) && !close(foot) {
        actionbar(s, id, "block.minecraft.bed.too_far_away");
    } else if above(head) || above(foot) {
        actionbar(s, id, "block.minecraft.bed.obstructed");
    } else {
        let p = s.players.get_mut(&id).unwrap();
        let point = Some(RespawnPoint { dim, pos: head, forced: false });
        if p.vitals.respawn != point {
            p.vitals.respawn = point;
            p.message(Text::translate("block.minecraft.set_spawn", []));
        }
        if !dark(s) {
            actionbar(s, id, "block.minecraft.bed.no_sleep");
        } else if !creative && monsters_near(s, dim, head) {
            actionbar(s, id, "block.minecraft.bed.not_safe");
        } else if crate::plugins::hooks::enter_bed(s, id, dim, head) && s.block(dim, head) == state {
            lie_down(s, id, dim, head, state);
        }
    }
    true
}
fn monsters_near(s: &Server, dim: Dim, bed: BlockPos) -> bool {
    let c = [bed.0 as f64 + 0.5, bed.1 as f64, bed.2 as f64 + 0.5];
    s.world(dim).entities.values().any(|e| {
        let d = |i: usize| (e.body.pos[i] - c[i]).abs();
        matches!(e.kind, Kind::Mob(_)) && e.body.ty().category == "monster" && !e.removed && d(0) < 8.0 && d(1) < 5.0 && d(2) < 8.0
    })
}
fn lie_down(s: &mut Server, id: EntityId, dim: Dim, head: BlockPos, bed: u16) {
    s.set_block(dim, head, with(bed, "occupied", "true"));
    crate::progress::count(s, id, if block_of(bed).name.contains("straw") { "sleep_in_straw_bed" } else { "sleep_in_bed" }, 1);
    crate::progress::reset(s, id, "time_since_rest");
    let p = s.players.get_mut(&id).unwrap();
    p.vitals.sleeping = Some((head, 0));
    p.body.pos = [head.0 as f64 + 0.5, head.1 as f64 + 0.6875, head.2 as f64 + 0.5];
    p.body.fall_distance = 0.0;
    p.body.meta.set(metadata::ENTITY_DATA_POSE, |m| m.varint(2));
    p.body.meta.set(metadata::LIVING_ENTITY_SLEEPING_POS_ID, |m| m.bool(true).pos(head));
    announce(s);
    crate::progress::trigger(s, id, "slept_in_bed", Default::default());
}
/// "2/5 players sleeping"
fn announce(s: &Server) {
    let players = || s.players.values().filter(|p| p.body.dim == Dim::Overworld && p.gamemode != crate::player::GameMode::Spectator);
    let (all, asleep) = (players().count(), players().filter(|p| p.vitals.sleeping.is_some()).count());
    if all < 2 {
        return;
    }
    let text = if asleep == all {
        Text::translate("sleep.skipping_night", [])
    } else {
        Text::translate("sleep.players_sleeping", [asleep.to_string().into(), all.to_string().into()])
    };
    players().for_each(|p| p.send(Packet::new(s2c::SYSTEM_CHAT).text(&text).bool(true)));
}

/// Gets a player out of bed.
pub fn wake(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let Some((bed, _)) = p.vitals.sleeping.take() else { return };
    let dim = p.body.dim;
    p.body.meta.set(metadata::ENTITY_DATA_POSE, |m| m.varint(0));
    p.body.meta.set(metadata::LIVING_ENTITY_SLEEPING_POS_ID, |m| m.bool(false));
    let old = s.block(dim, bed);
    if block_in_tag(old, "beds") {
        s.set_block(dim, bed, with(old, "occupied", "false"));
    }
    let to = stand_up(s, dim, bed).unwrap_or([bed.0 as f64 + 0.5, bed.1 as f64 + 1.0, bed.2 as f64 + 0.5]);
    s.send_watchers(id, Packet::new(s2c::ANIMATE).varint(id).u8(0), true);
    s.move_entity(id, to);
    crate::plugins::hooks::leave_bed(s, id);
}

/// Where a player with this spawn point appears, `None` if the bed is gone or there is no space.
pub fn respawn_place(s: &mut Server, r: RespawnPoint) -> Option<Vec3> {
    if !r.forced {
        return stand_up(s, r.dim, r.pos);
    }
    s.load_chunk_now(r.dim, (r.pos.0 >> 4, r.pos.2 >> 4));
    let at = [r.pos.0 as f64 + 0.5, r.pos.1 as f64 + 0.1, r.pos.2 as f64 + 0.5];
    crate::physics::is_free(s.world(r.dim), player_box(at)).then_some(at)
}
fn player_box([x, y, z]: Vec3) -> Aabb {
    let ty = gourd_data::entity_type(entity::PLAYER);
    let h = ty.width / 2.0;
    Aabb { min: [x - h, y, z - h], max: [x + h, y + ty.height, z + h] }
}
/// A free place next to a bed, `None` if the bed is gone or walled in.
pub fn stand_up(s: &mut Server, dim: Dim, head: BlockPos) -> Option<Vec3> {
    s.load_chunk_now(dim, (head.0 >> 4, head.2 >> 4));
    let bed = s.block(dim, head);
    if !block_in_tag(bed, "beds") {
        return None;
    }
    let foot = crate::blocks::offset(head, facing(bed) ^ 1);
    let w = s.world(dim);
    let floor = |p: BlockPos| shape(info(w.get(p)).collision).iter().map(|b| b.max[1]).fold(f64::NEG_INFINITY, f64::max);
    let mut spots = vec![];
    for (bx, by, bz) in [head, foot] {
        for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)] {
            spots.extend([by, by - 1, by + 1].map(|y| (bx + dx, y, bz + dz)));
        }
    }
    spots.push((head.0, head.1 + 1, head.2));
    spots.into_iter().find_map(|p| {
        let below = floor((p.0, p.1 - 1, p.2));
        let y = if below.is_finite() { (p.1 - 1) as f64 + below } else { return None };
        let at = [p.0 as f64 + 0.5, y, p.2 as f64 + 0.5];
        let safe = info(w.get(p)).fluid_kind() != 2 && !block_in_tag(w.get(p), "fire");
        (safe && crate::physics::is_free(w, player_box(at))).then_some(at)
    })
}

/// Counts sleepers and skips the night once everybody slept for five seconds.
pub fn tick(s: &mut Server) {
    let mut up = vec![];
    for p in s.players.values_mut() {
        if let Some((bed, ticks)) = &mut p.vitals.sleeping {
            *ticks += 1;
            up.push((p.body.id, p.body.dim, *bed, *ticks));
        }
    }
    if up.is_empty() {
        return;
    }
    let night = dark(s);
    for (id, dim, bed, _) in &up {
        if !block_in_tag(s.block(*dim, *bed), "beds") || !night {
            wake(s, *id);
        }
    }
    let all = s.players.values().filter(|p| p.body.dim == Dim::Overworld && p.gamemode != crate::player::GameMode::Spectator).count();
    let needed = (all * s.rules.players_sleeping_percentage.max(0) as usize).div_ceil(100).max(1);
    if night && up.iter().filter(|u| u.3 >= 100).count() >= needed {
        if s.rules.advance_time {
            s.day_time = (s.day_time / DAY + 1) * DAY;
            s.broadcast(s.time_packet());
        }
        if s.rules.advance_weather {
            crate::weather::set(s, false, false, 0);
        }
        up.iter().for_each(|u| wake(s, u.0));
    }
}
