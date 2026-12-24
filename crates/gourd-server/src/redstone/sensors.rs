//! Things that notice the world: buttons, pressure plates, tripwires, detector rails, daylight detectors and targets.
use super::signal::{DOWN, Kind, UP, facts, opposite};
use super::{around, queue, quiet, schedule, set, set_sound, set_sound_except, waiting};
use crate::blocks::{FACE_NAMES, center, offset};
use crate::entity::{Body, EntityId, Vec3};
use crate::physics::{body_box, overlaps};
use crate::player::GameMode;
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::HashSet;
use gourd_data::{Aabb, State, block, block_of, entity, info, prop, prop_on, shape, sound, with};
use gourd_world::{BlockPos, Dim};

/// Bodies that can set off a sensor.
fn bodies(s: &Server, dim: Dim) -> impl Iterator<Item = &Body> {
    let ignored = |b: &Body| {
        use entity::*;
        matches!(b.kind, BAT | MARKER | INTERACTION | ITEM_DISPLAY | BLOCK_DISPLAY | TEXT_DISPLAY | OMINOUS_ITEM_SPAWNER)
    };
    let players = s.players.values().filter(move |p| p.body.dim == dim && !p.dead && p.gamemode != GameMode::Spectator).map(|p| &p.body);
    players.chain(s.world(dim).entities.values().filter(move |e| !e.removed && !ignored(&e.body)).map(|e| &e.body))
}
fn is_a(b: &Body, class: &str) -> bool {
    b.ty().supers.contains(&class)
}
fn at(p: BlockPos, b: Aabb) -> Aabb {
    let o = [p.0 as f64, p.1 as f64, p.2 as f64];
    Aabb { min: std::array::from_fn(|i| b.min[i] + o[i]), max: std::array::from_fn(|i| b.max[i] + o[i]) }
}
/// Bounds of a state's outline.
fn outline(p: BlockPos, st: State) -> Aabb {
    let grow =
        |a: Aabb, b: &Aabb| Aabb { min: std::array::from_fn(|i| a.min[i].min(b.min[i])), max: std::array::from_fn(|i| a.max[i].max(b.max[i])) };
    let none = Aabb { min: [1.0; 3], max: [0.0; 3] };
    at(p, shape(info(st).outline).iter().fold(none, grow))
}
fn is_wooden_button(st: State) -> bool {
    let n = block_of(st).name;
    !n.starts_with("stone") && !n.starts_with("polished_blackstone")
}

pub fn tick(s: &mut Server, dim: Dim) {
    let w = s.world(dim);
    let idle_at = |b: &Body, touched: &mut Vec<BlockPos>| {
        if crate::physics::is_plain(w, b) {
            return;
        }
        let area = body_box(b);
        let lo = area.min.map(|c| (c + 1e-5).floor() as i32);
        let hi = area.max.map(|c| (c - 1e-5).floor() as i32);
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    let p = (x, y, z);
                    let f = facts(w.get(p));
                    let idle = match f.kind {
                        Kind::Plate | Kind::Button | Kind::DetectorRail => f.power == 0,
                        Kind::Tripwire => !prop_on(w.get(p), "powered"),
                        _ => false,
                    };
                    if idle && !touched.contains(&p) {
                        touched.push(p);
                    }
                }
            }
        }
    };
    let mut all: Vec<&Body> = bodies(s, dim).collect();
    let mut touched = crate::near::pieces(&mut all, 256, |all| {
        let mut touched = vec![];
        all.iter().for_each(|b| idle_at(b, &mut touched));
        touched
    });
    let mut seen = HashSet::default();
    touched.retain(|p| seen.insert(*p));
    for p in touched {
        let st = s.block(dim, p);
        match facts(st).kind {
            Kind::Button if !is_wooden_button(st) => {}
            Kind::Tripwire if waiting(s, dim, p) => {}
            Kind::Plate | Kind::Button | Kind::DetectorRail | Kind::Tripwire => recheck(s, dim, p, st),
            _ => {}
        }
    }
    if s.game_time.is_multiple_of(20) && dim.has_sky() {
        let detectors: Vec<_> = s.world(dim).redstone.daylight.iter().copied().collect();
        detectors.into_iter().for_each(|p| update_daylight(s, dim, p));
    }
}

/// Looks again at who is touching a sensor: something just did, or its scheduled tick is due.
pub fn recheck(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    match facts(st).kind {
        Kind::Plate => check_plate(s, dim, p, st),
        Kind::Button => check_button(s, dim, p, st),
        Kind::Tripwire => check_tripwire(s, dim, p, st),
        Kind::Hook => update_hook(s, dim, p, st, false, true, None),
        Kind::DetectorRail => check_rail(s, dim, p, st),
        _ => {}
    }
}

fn press_time(st: State) -> u64 {
    if is_wooden_button(st) { 30 } else { 20 }
}
fn set_button(s: &mut Server, dim: Dim, p: BlockPos, st: State, on: bool, by: Option<EntityId>) {
    s.set_block(dim, p, set(st, "powered", on));
    around(s, dim, offset(p, opposite(facts(st).facing as usize)), info(st).block, None);
    set_sound_except(s, dim, p, st, if on { "button.click_on" } else { "button.click_off" }, by);
}
pub fn press_button(s: &mut Server, dim: Dim, p: BlockPos, st: State, by: Option<EntityId>) {
    set_button(s, dim, p, st, true, by);
    schedule(s, dim, p, press_time(st), 0);
}
fn check_button(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let area = outline(p, st);
    let on = is_wooden_button(st) && bodies(s, dim).any(|b| is_a(b, "AbstractArrow") && overlaps(&body_box(b), &area));
    if on != prop_on(st, "powered") {
        set_button(s, dim, p, st, on, None);
    }
    if on {
        schedule(s, dim, p, press_time(st), 0);
    }
}

fn check_plate(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let b = block_of(st);
    let area = at(p, Aabb { min: [0.0625, 0.0, 0.0625], max: [0.9375, 0.25, 0.9375] });
    let living_only = !is_wooden_button(st);
    let on = bodies(s, dim).filter(|b| (!living_only || is_a(b, "LivingEntity")) && overlaps(&body_box(b), &area)).map(|b| b.id);
    let (mut on, old) = (on.collect::<Vec<_>>(), facts(st).power);
    if old == 0 {
        on.retain(|e| crate::plugins::hooks::step_on(s, *e, dim, p));
        if s.block(dim, p) != st {
            return;
        }
    }
    let count = on.len();
    let max = match b.id {
        block::LIGHT_WEIGHTED_PRESSURE_PLATE => Some(15),
        block::HEAVY_WEIGHTED_PRESSURE_PLATE => Some(150),
        _ => None,
    };
    let (new, next) = match max {
        Some(max) => {
            let power = (count.min(max) * 15).div_ceil(max);
            (power as u8, with(st, "power", &power.to_string()))
        }
        None => (if count > 0 { 15 } else { 0 }, set(st, "powered", count > 0)),
    };
    if old != new {
        quiet(s, dim, p, next);
        around(s, dim, p, b.id, None);
        around(s, dim, offset(p, DOWN), b.id, None);
    }
    if (old > 0) != (new > 0) {
        set_sound(s, dim, p, st, if new > 0 { "pressure_plate.click_on" } else { "pressure_plate.click_off" });
    }
    if new > 0 {
        schedule(s, dim, p, if max.is_some() { 10 } else { 20 }, 0);
    }
}

fn check_rail(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let area = at(p, Aabb { min: [0.2, 0.0, 0.2], max: [0.8; 3] });
    let on = bodies(s, dim).any(|b| is_a(b, "AbstractMinecart") && overlaps(&body_box(b), &area));
    if on != prop_on(st, "powered") {
        let id = info(st).block;
        s.set_block(dim, p, set(st, "powered", on));
        // the rails it connects to, which can be one higher or lower
        let ends = if matches!(prop(st, "shape"), Some("north_south" | "ascending_north" | "ascending_south")) { [2, 3] } else { [4, 5] };
        let rails = ends.into_iter().flat_map(|d| [offset(p, d), offset(offset(p, d), UP), offset(offset(p, d), DOWN)]).collect();
        queue(s, dim, rails, id);
        around(s, dim, offset(p, DOWN), id, None);
    }
    if on {
        schedule(s, dim, p, 20, 0);
    }
}

// ---- tripwire ----

/// Longest distance between two hooks.
const WIRE_RANGE: i32 = 42;

fn step(p: BlockPos, d: usize, n: i32) -> BlockPos {
    let f = crate::blocks::FACES[d];
    (p.0 + f.0 * n, p.1 + f.1 * n, p.2 + f.2 * n)
}
/// A tripwire state joined (or not) to what is on one side of it.
pub fn tripwire_side(w: &World, p: BlockPos, st: State, side: usize) -> State {
    let f = facts(w.get(offset(p, side)));
    set(st, FACE_NAMES[side], f.kind == Kind::Tripwire || f.kind == Kind::Hook && f.facing as usize == opposite(side))
}
pub fn tripwire_placed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if facts(st).kind == Kind::Hook {
        return update_hook(s, dim, p, st, false, false, None);
    }
    let joined = (2..6).fold(st, |st, d| tripwire_side(s.world(dim), p, st, d));
    quiet(s, dim, p, joined);
    update_line(s, dim, p, joined);
}
pub fn tripwire_removed(s: &mut Server, dim: Dim, p: BlockPos, old: State) {
    if facts(old).kind == Kind::Tripwire {
        // counts as a tug on the line, unless it was disarmed with shears
        return update_line(s, dim, p, set(old, "powered", true));
    }
    if prop_on(old, "attached") || prop_on(old, "powered") {
        update_hook(s, dim, p, old, true, false, None);
    }
    if prop_on(old, "powered") {
        notify_hook(s, dim, p, old);
    }
}
fn check_tripwire(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let area = outline(p, st);
    let was = prop_on(st, "powered");
    let on = bodies(s, dim).any(|b| overlaps(&body_box(b), &area));
    if on != was {
        let st = set(st, "powered", on);
        s.set_block(dim, p, st);
        update_line(s, dim, p, st);
    }
    if on || was {
        schedule(s, dim, p, if on { 10 } else { 1 }, 0);
    }
}
/// Finds the hooks a piece of tripwire belongs to and updates them; `st` is what counts for the piece itself.
fn update_line(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    for d in [3, 4] {
        for n in 1..WIRE_RANGE {
            let q = step(p, d, n);
            let o = s.block(dim, q);
            let f = facts(o);
            if f.kind == Kind::Hook && f.facing as usize == opposite(d) {
                update_hook(s, dim, q, o, false, true, Some((n, st)));
            }
            if f.kind != Kind::Tripwire {
                break;
            }
        }
    }
}
fn notify_hook(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    around(s, dim, p, block::TRIPWIRE_HOOK, None);
    around(s, dim, offset(p, opposite(facts(st).facing as usize)), block::TRIPWIRE_HOOK, None);
}
/// Works out whether a hook has a partner and whether something stands in the line, and updates both ends.
fn update_hook(s: &mut Server, dim: Dim, p: BlockPos, st: State, gone: bool, notify: bool, changed: Option<(i32, State)>) {
    let facing = facts(st).facing as usize;
    let (was_attached, was_powered) = (prop_on(st, "attached"), prop_on(st, "powered"));
    let (mut attached, mut powered, mut partner) = (!gone, false, 0);
    let mut wires = vec![];
    for n in 1..WIRE_RANGE {
        let q = step(p, facing, n);
        let mut o = s.block(dim, q);
        let f = facts(o);
        if f.kind == Kind::Hook {
            if f.facing as usize == opposite(facing) {
                partner = n;
            }
            break;
        }
        let here = changed.filter(|c| c.0 == n);
        if f.kind != Kind::Tripwire && here.is_none() {
            attached = false;
            continue;
        }
        let armed;
        if let Some((_, st)) = here {
            o = st;
            armed = !prop_on(o, "disarmed");
            attached &= armed;
            schedule(s, dim, p, 10, 0);
        } else {
            armed = !prop_on(o, "disarmed");
        }
        powered |= armed && prop_on(o, "powered");
        wires.push((q, o));
    }
    attached &= partner > 1;
    powered &= attached;
    let state = set(set(st, "attached", attached), "powered", powered);
    let click = |s: &Server, p| {
        use sound::*;
        let (id, pitch) = match () {
            _ if powered && !was_powered => (BLOCK_TRIPWIRE_CLICK_ON, 0.6),
            _ if !powered && was_powered => (BLOCK_TRIPWIRE_CLICK_OFF, 0.5),
            _ if attached && !was_attached => (BLOCK_TRIPWIRE_ATTACH, 0.7),
            _ if !attached && was_attached => (BLOCK_TRIPWIRE_DETACH, 1.2 / (rand::random::<f32>() * 0.2 + 0.9)),
            _ => return,
        };
        s.sound(dim, center(p), id, 4, 0.4, pitch, None);
    };
    if partner > 0 {
        let q = step(p, facing, partner);
        let other = with(state, "facing", FACE_NAMES[opposite(facing)]);
        s.set_block(dim, q, other);
        notify_hook(s, dim, q, other);
        click(s, q);
    }
    click(s, p);
    if !gone {
        if facts(s.block(dim, p)).kind != Kind::Hook {
            return;
        }
        s.set_block(dim, p, state);
        if notify {
            notify_hook(s, dim, p, state);
        }
    }
    if was_attached != attached {
        for (q, o) in wires {
            if facts(s.block(dim, q)).kind == Kind::Tripwire {
                s.set_block(dim, q, set(o, "attached", attached));
            }
        }
    }
}

// ---- light and projectiles ----

/// How much weaker than at noon the sky light is, 0-11.
pub fn sky_darken(day_time: u64) -> u8 {
    // brightness is 1 during the day and 4/15 at night, with straight lines between
    let t = (day_time % 24000) as f32;
    let night = 4.0 / 15.0;
    let level = match t {
        t if (13670.0..=22330.0).contains(&t) => night,
        t if (11867.0..13670.0).contains(&t) => 1.0 - (t - 11867.0) / (13670.0 - 11867.0) * (1.0 - night),
        t if !(133.0..=22330.0).contains(&t) => night + (if t < 133.0 { t + 24000.0 } else { t } - 22330.0) / (24133.0 - 22330.0) * (1.0 - night),
        _ => 1.0,
    };
    (15.0 - 15.0 * level + 1e-3) as u8
}
/// Angle of the sun in radians, 0 at noon. It follows a slight ease in and out over the day.
fn sun_angle(day_time: u64) -> f32 {
    let x = ((day_time + 18000) % 24000) as f32 / 24000.0;
    let bezier = |a: f32, b: f32, t: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t;
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if bezier(0.362, 0.638, mid) < x { lo = mid } else { hi = mid }
    }
    bezier(0.241, 0.759, lo) * std::f32::consts::TAU
}
pub fn update_daylight(s: &mut Server, dim: Dim, p: BlockPos) {
    use std::f32::consts::{PI, TAU};
    let Some(c) = s.world(dim).chunk_at(p) else { return };
    let st = c.get(p.0, p.1, p.2);
    if facts(st).kind != Kind::Daylight {
        return;
    }
    let mut light = c.light(p.0, p.1, p.2).0.saturating_sub(s.sky_darken()) as i32;
    if prop_on(st, "inverted") {
        light = 15 - light;
    } else {
        // weaker the lower the sun is
        let a = sun_angle(s.day_time);
        let a = a + (if a < PI { 0.0 } else { TAU } - a) * 0.2;
        light = (light as f32 * a.cos()).round() as i32;
    }
    s.set_block(dim, p, with(st, "power", &light.clamp(0, 15).to_string()));
}

/// A projectile hit a block at `point`: targets give power, wooden buttons are pressed by arrows on their own.
pub fn projectile_hit(s: &mut Server, dim: Dim, p: BlockPos, face: usize, point: Vec3, projectile: EntityId) {
    let st = s.block(dim, p);
    let arrow = s.body(projectile).is_some_and(|b| is_a(b, "AbstractArrow"));
    if facts(st).kind != Kind::Target || waiting(s, dim, p) {
        return;
    }
    let off = |axis: usize| (point[axis] - point[axis].floor() - 0.5).abs();
    let skip = [1, 1, 2, 2, 0, 0][face.min(5)];
    let d = (0..3).filter(|a| *a != skip).map(off).fold(0.0, f64::max);
    let power = (15.0 * ((0.5 - d) / 0.5).clamp(0.0, 1.0)).ceil().max(1.0) as i32;
    s.set_block(dim, p, with(st, "power", &power.to_string()));
    schedule(s, dim, p, if arrow { 20 } else { 8 }, 0);
}
