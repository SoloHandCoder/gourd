//! Torches, repeaters, comparators and observers: things that pass a signal on after a delay.
use super::signal::{DOWN, Kind, analog, clockwise, comparator_output, conductor, direct, facts, opposite, signal};
use super::{add_block_entity, in_front, queue, quiet, schedule, set, ticks_now};
use crate::blocks::{center, offset};
use crate::entity::EntityId;
use crate::server::Server;
use crate::world::World;
use gourd_data::{State, block, flag, info, prop, prop_int, prop_on, sound, with};
use gourd_world::{BlockPos, Dim};

// ---- torches ----

/// A torch that switches off this often within `BURNOUT_WINDOW` ticks burns out.
const BURNOUT_COUNT: usize = 8;
const BURNOUT_WINDOW: u64 = 60;
const BURNOUT_REST: u64 = 160;

fn torch_input(w: &World, p: BlockPos, st: State) -> bool {
    let f = facts(st);
    let d = if f.kind == Kind::WallTorch { opposite(f.facing as usize) } else { DOWN };
    signal(w, offset(p, d), d) > 0
}
pub fn check_torch(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if prop_on(st, "lit") == torch_input(s.world(dim), p, st) && !ticks_now(s, dim, p) {
        schedule(s, dim, p, 2, 0);
    }
}
pub fn tick_torch(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let now = s.game_time;
    let input = torch_input(s.world(dim), p, st);
    let toggles = &mut s.world_mut(dim).redstone.toggles;
    while toggles.front().is_some_and(|t| now - t.1 > BURNOUT_WINDOW) {
        toggles.pop_front();
    }
    let burnt = |s: &Server| s.world(dim).redstone.toggles.iter().filter(|t| t.0 == p).count() >= BURNOUT_COUNT;
    if prop_on(st, "lit") {
        if input {
            s.set_block(dim, p, set(st, "lit", false));
            s.world_mut(dim).redstone.toggles.push_back((p, now));
            if burnt(s) {
                s.level_event(dim, p, 1502, 0, None);
                schedule(s, dim, p, BURNOUT_REST, 0);
            }
        }
    } else if !input && !burnt(s) {
        s.set_block(dim, p, set(st, "lit", true));
    }
}

// ---- repeaters and comparators ----

fn is_diode(s: State) -> bool {
    matches!(facts(s).kind, Kind::Repeater | Kind::Comparator)
}
/// Power arriving at the back.
fn input(w: &World, p: BlockPos, facing: usize) -> u8 {
    let q = offset(p, facing);
    let f = facts(w.get(q));
    signal(w, q, facing).max(if f.kind == Kind::Wire { f.power } else { 0 })
}
/// Power arriving at the sides; repeaters only listen to other repeaters and comparators there.
fn side_input(w: &World, p: BlockPos, facing: usize, diodes_only: bool) -> u8 {
    let cw = clockwise(facing);
    [cw, opposite(cw)]
        .into_iter()
        .map(|d| {
            let q = offset(p, d);
            let st = w.get(q);
            match facts(st).kind {
                Kind::Repeater | Kind::Comparator => direct(w, q, d, true),
                _ if diodes_only => 0,
                Kind::Wire => facts(st).power,
                _ if info(st).block == block::REDSTONE_BLOCK => 15,
                _ => direct(w, q, d, true),
            }
        })
        .max()
        .unwrap_or(0)
}
pub fn locked(w: &World, p: BlockPos, st: State) -> bool {
    side_input(w, p, facts(st).facing as usize, true) > 0
}
/// Does this one feed the side or back of another? Then it goes first, so chains switch in order.
fn feeds_diode(w: &World, p: BlockPos, st: State) -> bool {
    let out = opposite(facts(st).facing as usize);
    let next = w.get(offset(p, out));
    is_diode(next) && facts(next).facing as usize != out
}

pub fn placed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world_mut(dim);
    if facts(st).kind == Kind::Comparator {
        w.redstone.comparators.insert(p);
        add_block_entity(w, p, gourd_data::block_entity::COMPARATOR);
        if turns_on(w, p, st) {
            schedule(s, dim, p, 1, 0);
        }
    } else {
        let on = input(w, p, facts(st).facing as usize) > 0;
        let lock = set(st, "locked", locked(w, p, st));
        if lock != st {
            quiet(s, dim, p, lock);
        }
        if on {
            schedule(s, dim, p, 1, 0);
        }
    }
}

pub fn check_repeater(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let on = prop_on(st, "powered");
    if locked(w, p, st) || on == (input(w, p, facts(st).facing as usize) > 0) || ticks_now(s, dim, p) {
        return;
    }
    let priority = match () {
        _ if feeds_diode(w, p, st) => -3,
        _ if on => -2,
        _ => -1,
    };
    schedule(s, dim, p, prop_int(st, "delay") as u64 * 2, priority);
}
pub fn tick_repeater(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    if locked(w, p, st) {
        return;
    }
    let on = prop_on(st, "powered");
    let want = input(w, p, facts(st).facing as usize) > 0;
    if on && !want {
        quiet(s, dim, p, set(st, "powered", false));
    } else if !on {
        // even when the input is gone by now: short pulses come out as long as the delay
        quiet(s, dim, p, set(st, "powered", true));
        if !want {
            schedule(s, dim, p, prop_int(st, "delay") as u64 * 2, -2);
        }
    }
}

/// The back of a comparator also reads containers, right behind it or behind one solid block.
fn comparator_input(w: &World, p: BlockPos, facing: usize) -> u8 {
    let plain = input(w, p, facing);
    let q = offset(p, facing);
    let st = w.get(q);
    if info(st).is(flag::ANALOG_OUTPUT) {
        return analog(w, q, st, opposite(facing));
    }
    if plain < 15 && conductor(st) {
        let q = offset(q, facing);
        let st = w.get(q);
        let frame = crate::devices::hanging::output(w, q, facing);
        let block = info(st).is(flag::ANALOG_OUTPUT).then(|| analog(w, q, st, opposite(facing)));
        return block.max(frame).unwrap_or(plain);
    }
    plain
}
fn inputs(w: &World, p: BlockPos, st: State) -> (u8, u8) {
    let facing = facts(st).facing as usize;
    (comparator_input(w, p, facing), side_input(w, p, facing, false))
}
fn subtracts(st: State) -> bool {
    prop(st, "mode") == Some("subtract")
}
fn output(w: &World, p: BlockPos, st: State) -> u8 {
    match inputs(w, p, st) {
        (back, side) if side > back => 0,
        (back, side) if subtracts(st) => back - side,
        (back, _) => back,
    }
}
fn turns_on(w: &World, p: BlockPos, st: State) -> bool {
    let (back, side) = inputs(w, p, st);
    back > 0 && (back > side || back == side && !subtracts(st))
}
pub fn check_comparator(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    if ticks_now(s, dim, p) || output(w, p, st) == comparator_output(w, p) && prop_on(st, "powered") == turns_on(w, p, st) {
        return;
    }
    let priority = if feeds_diode(w, p, st) { -1 } else { 0 };
    schedule(s, dim, p, 2, priority);
}
pub fn refresh(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world_mut(dim);
    let (old, new, on) = (comparator_output(w, p), output(w, p, st), turns_on(w, p, st));
    add_block_entity(w, p, gourd_data::block_entity::COMPARATOR);
    if old != new
        && let Some(c) = w.chunk_at_mut(p)
        && let Some(b) = c.block_entities.get_mut(&p)
    {
        b.nbt.set("OutputSignal", new as i32);
        c.dirty = true;
    }
    if old != new || !subtracts(st) {
        if on != prop_on(st, "powered") {
            quiet(s, dim, p, set(st, "powered", on));
        }
        in_front(s, dim, p, st);
    }
}
pub fn toggle_mode(s: &mut Server, dim: Dim, p: BlockPos, st: State, by: Option<EntityId>) {
    let st = with(st, "mode", if subtracts(st) { "compare" } else { "subtract" });
    s.sound(dim, center(p), sound::BLOCK_COMPARATOR_CLICK, 4, 0.3, if subtracts(st) { 0.55 } else { 0.5 }, by);
    quiet(s, dim, p, st);
    refresh(s, dim, p, st);
}
/// Containers change without block updates, so look at what comparators read once per tick.
pub fn poll_comparators(s: &mut Server, dim: Dim) {
    let w = s.world(dim);
    let reads_block = |p: &&BlockPos| {
        let st = w.get(**p);
        let f = facts(st);
        if f.kind != Kind::Comparator {
            return false;
        }
        let q = offset(**p, f.facing as usize);
        let analog = |q| info(w.get(q)).is(flag::ANALOG_OUTPUT) || crate::devices::hanging::output(w, q, f.facing as usize).is_some();
        (analog(q) || conductor(w.get(q)) && analog(offset(q, f.facing as usize))) && output(w, **p, st) != comparator_output(w, **p)
    };
    let stale: Vec<BlockPos> = w.redstone.comparators.iter().filter(reads_block).copied().collect();
    if !stale.is_empty() {
        queue(s, dim, stale, block::AIR);
    }
}

// ---- observers ----

pub fn tick_observer(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let on = !prop_on(st, "powered");
    let st = set(st, "powered", on);
    quiet(s, dim, p, st);
    if on {
        schedule(s, dim, p, 2, 0);
    }
    in_front(s, dim, p, st);
}
