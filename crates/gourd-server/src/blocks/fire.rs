//! Fire: burning, spreading, lava lighting things, and nether portals.
use super::family::{Family, family, tagged};
use super::shape::*;
use super::{FACE_NAMES, offset, roll};
use crate::entity::EntityId;
use crate::plugins::hooks;
use crate::server::Server;
use crate::world::World;
use gourd_data::{State, block, fire_odds, flag, info, prop, prop_int, prop_on, sound, state, with};
use gourd_world::{BlockPos, Dim};

/// (ignite, burn) odds; wet blocks don't burn.
fn odds(s: State) -> (i32, i32) {
    let (a, b) = if prop_on(s, "waterlogged") { (0, 0) } else { fire_odds(s) };
    (a as i32, b as i32)
}
fn near_fuel(w: &World, p: BlockPos) -> bool {
    (0..6).any(|f| odds(w.get(offset(p, f))).0 > 0)
}
/// The fire that would burn at `p`: soul fire, on the ground or on the sides of what burns.
pub fn state_at(w: &World, p: BlockPos) -> State {
    let below = w.get(offset(p, DOWN));
    if tagged!(below, "soul_fire_base_blocks") {
        return state::SOUL_FIRE;
    }
    if odds(below).0 > 0 || info(below).face_sturdy(UP) {
        return state::FIRE;
    }
    (1..6).fold(state::FIRE, |s, f| set_bool(s, FACE_NAMES[f], odds(w.get(offset(p, f))).0 > 0))
}
fn aged(w: &World, p: BlockPos, age: i32) -> State {
    set_int(state_at(w, p), "age", age.min(15))
}

/// Lights a fire if possible, with the flint and steel or fire charge check done by the caller.
pub fn ignite(s: &mut Server, dim: Dim, p: BlockPos, by: Option<EntityId>) -> bool {
    let w = s.world(dim);
    let st = state_at(w, p);
    let ok = is_air(w.get(p)) && w.in_height(p.1) && (can_survive(w, p, st) || portal_frame(w, p).is_some());
    ok && catch(s, dim, p, st, by)
}
/// Fire appears, unless a plugin minds.
fn catch(s: &mut Server, dim: Dim, p: BlockPos, fire: State, by: Option<EntityId>) -> bool {
    let ok = hooks::ignite(s, dim, p, by);
    if ok {
        s.set_block(dim, p, fire);
    }
    ok
}

pub fn appeared(s: &mut Server, dim: Dim, p: BlockPos) {
    if light_portal(s, dim, p) {
        return;
    }
    if can_survive(s.world(dim), p, s.block(dim, p)) {
        s.schedule_tick(dim, p, 30 + roll(10) as u64);
    } else {
        s.set_block(dim, p, 0);
    }
}

fn burn(s: &mut Server, dim: Dim, p: BlockPos, chance: i32, age: i32) {
    let old = s.block(dim, p);
    if roll(chance) >= odds(old).1 {
        return;
    }
    if !hooks::burn(s, dim, p) || s.block(dim, p) != old {
        return;
    }
    let new = if roll(age + 10) < 5 { aged(s.world(dim), p, age + roll(5) / 4) } else { 0 };
    s.set_block(dim, p, new);
    if is(old, block::TNT) {
        crate::redstone::prime_tnt(s, dim, p, 80, None);
    }
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    s.schedule_tick(dim, p, 30 + roll(10) as u64);
    let w = s.world(dim);
    if !can_survive(w, p, st) {
        s.set_block(dim, p, 0);
        return;
    }
    let below = w.get(offset(p, DOWN));
    let forever = match dim {
        Dim::Overworld => tagged!(below, "infiniburn_overworld"),
        Dim::Nether => tagged!(below, "infiniburn_nether"),
        Dim::End => tagged!(below, "infiniburn_end"),
    };
    let age = prop_int(st, "age");
    let goes_out = if near_fuel(w, p) { age == 15 && roll(4) == 0 && odds(below).0 == 0 } else { !info(below).face_sturdy(UP) || age > 3 };
    if !forever && goes_out {
        s.set_block(dim, p, 0);
        return;
    }
    let older = (age + roll(3) / 2).min(15);
    if older != age {
        // only the age: neighbours have nothing to react to
        s.world_mut(dim).set_raw(p, set_int(st, "age", older));
    }
    if !forever && !near_fuel(s.world(dim), p) {
        return;
    }
    let reach = s.rules.fire_spread_radius_around_player as f64;
    let near = |q: &crate::player::Player| q.body.dim == dim && crate::entity::distance(q.body.pos, super::center(p)) <= reach;
    if reach == 0.0 || reach > 0.0 && !s.players.values().any(near) {
        return;
    }
    for f in 0..6 {
        burn(s, dim, offset(p, f), if f < 2 { 250 } else { 300 }, age);
    }
    let difficulty = s.difficulty();
    for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        for y in (-1..=4).filter(|y| (x, *y, z) != (0, 0, 0)) {
            let (q, w) = ((p.0 + x, p.1 + y, p.2 + z), s.world(dim));
            if !is_air(w.get(q)) {
                continue;
            }
            let fuel = (0..6).map(|f| odds(w.get(offset(q, f))).0).max().unwrap_or(0);
            let odds = (fuel + 40 + difficulty * 7) / (age + 30);
            if fuel > 0 && odds > 0 && roll(100 * y.max(1)) <= odds {
                let new = aged(w, q, age + roll(5) / 4);
                catch(s, dim, q, new, None);
            }
        }
    }
}

/// Lava sets things around it on fire.
pub fn lava_tick(s: &mut Server, dim: Dim, p: BlockPos) {
    let flammable = |w: &World, q: BlockPos| info(w.get(q)).is(flag::LAVA_IGNITES);
    let step = |q: BlockPos, y: i32| (q.0 + roll(3) - 1, q.1 + y, q.2 + roll(3) - 1);
    let passes = roll(3);
    if passes == 0 {
        for _ in 0..3 {
            let (q, w) = (step(p, 0), s.world(dim));
            let above = offset(q, UP);
            if w.loaded(q) && is_air(w.get(above)) && flammable(w, q) {
                let fire = state_at(w, above);
                catch(s, dim, above, fire, None);
            }
        }
        return;
    }
    let mut q = p;
    for _ in 0..passes {
        q = step(q, 1);
        let w = s.world(dim);
        let here = w.get(q);
        if !w.loaded(q) || tagged!(here, "blocks_lava_fire_spread") {
            return;
        }
        if is_air(here) && (0..6).any(|f| flammable(w, offset(q, f))) {
            let fire = state_at(w, q);
            catch(s, dim, q, fire, None);
            return;
        }
    }
}

/// Inner blocks of an obsidian frame around `p` and the axis it runs along.
fn portal_frame(w: &World, p: BlockPos) -> Option<(Vec<BlockPos>, &'static str)> {
    if w.dim == Dim::End {
        return None;
    }
    [("x", WEST), ("z", NORTH)]
        .into_iter()
        .find_map(|(axis, f)| frame_along(w, p, f).filter(|i| i.iter().any(|q| !is(w.get(*q), block::NETHER_PORTAL))).map(|i| (i, axis)))
}
fn frame_along(w: &World, p: BlockPos, f: usize) -> Option<Vec<BlockPos>> {
    let open = |q| is_air(w.get(q)) || tagged!(w.get(q), "fire") || is(w.get(q), block::NETHER_PORTAL);
    let wall = |q| is(w.get(q), block::OBSIDIAN);
    if !open(p) {
        return None;
    }
    let mut corner = p;
    for _ in 0..21 {
        if !open(offset(corner, DOWN)) {
            break;
        }
        corner = offset(corner, DOWN);
    }
    for _ in 0..21 {
        if !open(offset(corner, f)) {
            break;
        }
        corner = offset(corner, f);
    }
    let at = |i: i32, y: i32| {
        let o = super::FACES[opposite(f)];
        (corner.0 + o.0 * i, corner.1 + y, corner.2 + o.2 * i)
    };
    let width = (0..=21).find(|i| !open(at(*i, 0)))?;
    let height = (0..=21).find(|y| !open(at(0, *y)))?;
    let good = (2..=21).contains(&width)
        && (3..=21).contains(&height)
        && (0..width).all(|i| wall(at(i, -1)) && wall(at(i, height)))
        && (0..height).all(|y| wall(at(-1, y)) && wall(at(width, y)) && (0..width).all(|i| open(at(i, y))));
    good.then(|| (0..width).flat_map(|i| (0..height).map(move |y| (i, y))).map(|(i, y)| at(i, y)).collect())
}
/// Fills a frame around new fire with portal blocks.
pub fn light_portal(s: &mut Server, dim: Dim, p: BlockPos) -> bool {
    let Some((inner, axis)) = portal_frame(s.world(dim), p) else { return false };
    for q in inner {
        // without updates, or the first block would break for lack of the others
        s.set_quietly(dim, q, with(state::NETHER_PORTAL, "axis", axis));
    }
    true
}
pub fn portal_intact(w: &World, p: BlockPos, s: State) -> bool {
    frame_along(w, p, if prop(s, "axis") == Some("x") { WEST } else { NORTH }).is_some()
}

/// Puts out the fire of candles, campfires and fire blocks. False if nothing burned.
pub fn extinguish(s: &mut Server, dim: Dim, p: BlockPos) -> bool {
    let st = s.block(dim, p);
    match family(st) {
        Family::Fire | Family::SoulFire => {
            s.set_block(dim, p, 0);
            s.level_event(dim, p, 1009, 0, None);
        }
        _ if !prop_on(st, "lit") => return false,
        _ if tagged!(st, "campfires") => {
            s.set_block(dim, p, set_bool(st, "lit", false));
            s.level_event(dim, p, 1009, 0, None);
        }
        _ if tagged!(st, "candles") || tagged!(st, "candle_cakes") => {
            s.set_block(dim, p, set_bool(st, "lit", false));
            s.block_sound(dim, p, sound::BLOCK_CANDLE_EXTINGUISH, 1.0, 1.0, None);
        }
        _ => return false,
    }
    true
}
