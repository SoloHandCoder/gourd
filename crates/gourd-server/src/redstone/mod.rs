//! Redstone. Blocks tell each other about changes through a queue per world, so long chains never recurse.
//!
//! - `signal`: who powers what
//! - `wire`: wire networks
//! - `diode`: torches, repeaters, comparators, observers
//! - `sensors`: things that notice entities, light and projectiles
//! - `piston`, `dispense`, `tnt`
mod diode;
mod dispense;
mod piston;
mod sensors;
pub(crate) mod signal;
pub use signal::fullness;
#[cfg(test)]
mod tests;
mod tnt;
mod wire;

pub use crate::combat::prime_tnt;
pub use piston::{Moving, boxes as moving_boxes};
pub use sensors::{projectile_hit, sky_darken};
pub use signal::{opposite, signal as power_from};

use crate::blocks::{center, offset};
use crate::entity::EntityId;
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::{HashMap, HashSet};
use gourd_data::{Block, State, block, block_of, flag, id_of, info, prop, prop_int, prop_on, sound, with};
use gourd_world::{BlockPos, Dim};
use signal::{DOWN, Kind, UP, facts, powered};
use std::collections::VecDeque;

/// Redstone's own data of a world, in `World::redstone`.
#[derive(Default)]
pub struct Data {
    stack: Vec<Update>,
    /// Updates caused by the one that is running, in order.
    added: Vec<Update>,
    running: bool,
    /// Set while a piston rearranges blocks: neighbours hear about it when all are in place.
    silent: bool,
    /// Ticks this module asked for: due time and priority (lower runs first).
    ticks: HashMap<(BlockPos, u16), (u64, i8)>,
    events: VecDeque<BlockEvent>,
    /// Recent switch-offs of torches, for burnout.
    toggles: VecDeque<(BlockPos, u64)>,
    comparators: HashSet<BlockPos>,
    daylight: HashSet<BlockPos>,
    /// Blocks being moved by pistons, by the position they are moving to.
    moving: HashMap<BlockPos, Moving>,
    /// Direction in which a piston is pushing an entity right now; moving blocks don't stop it that way.
    pushing: Option<usize>,
    /// Block ticks or block events are running (not entities or players).
    handling: bool,
    /// How many players look into a trapped chest.
    viewers: HashMap<BlockPos, usize>,
}
impl Data {
    /// Whatever was going on was interrupted.
    pub fn reset(&mut self) {
        self.stack.clear();
        self.added.clear();
        (self.running, self.silent, self.handling, self.pushing) = (false, false, false, None);
    }
}
/// One block telling a neighbour that it changed. `from` is the block id that changed.
#[derive(Clone, Copy, Debug)]
struct Update {
    to: BlockPos,
    from: u16,
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct BlockEvent {
    pos: BlockPos,
    block: u16,
    a: u8,
    b: u8,
}
/// West, east, down, up, north, south.
const UPDATE_ORDER: [usize; 6] = [4, 5, 0, 1, 2, 3];
/// Stop runaway chains after this many updates.
const MAX_UPDATES: usize = 1_000_000;

// ---- hooks for the rest of the server ----

pub fn tick(s: &mut Server) {
    for dim in Dim::ALL {
        if s.world(dim).chunks.is_empty() {
            continue;
        }
        if s.game_time.is_multiple_of(20) {
            find_block_entities(s.world_mut(dim));
        }
        run_events(s, dim);
        diode::poll_comparators(s, dim);
        sensors::tick(s, dim);
        piston::tick(s, dim);
    }
}
/// A block changed: update power around it. Called by `Server::set_block`.
pub fn block_changed(s: &mut Server, dim: Dim, p: BlockPos, old: State, new: State) {
    let replaced = info(old).block != info(new).block;
    if replaced && facts(old).kind == Kind::MovingPiston {
        s.world_mut(dim).redstone.moving.remove(&p);
    }
    if !s.world(dim).redstone.silent {
        if replaced {
            removed(s, dim, p, old);
        }
        placed(s, dim, p, new, replaced);
        if info(s.block(dim, p)).block != info(new).block {
            return; // it did something at once, such as TNT
        }
        around(s, dim, p, info(old).block, None);
        if (info(old).flags | info(new).flags) & flag::ANALOG_OUTPUT != 0 {
            container_changed(s, dim, p);
        }
    }
    shapes(s, dim, p, old, new);
}
/// A scheduled tick is due. True if this was a redstone component.
pub fn scheduled_tick(s: &mut Server, dim: Dim, p: BlockPos, state: State) -> bool {
    let now = s.game_time;
    let r = &mut s.world_mut(dim).redstone;
    let key = (p, info(state).block);
    if r.ticks.get(&key).is_some_and(|t| t.0 <= now) {
        r.ticks.remove(&key);
    }
    r.handling = true;
    let done = run_tick(s, dim, p, state);
    s.world_mut(dim).redstone.handling = false;
    done
}
fn run_tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    match facts(st).kind {
        Kind::Torch | Kind::WallTorch => diode::tick_torch(s, dim, p, st),
        Kind::Repeater => diode::tick_repeater(s, dim, p, st),
        Kind::Comparator => diode::refresh(s, dim, p, st),
        Kind::Observer => diode::tick_observer(s, dim, p, st),
        Kind::Lamp => {
            if prop_on(st, "lit") && !powered(s.world(dim), p) {
                quiet(s, dim, p, with(st, "lit", "false"));
            }
        }
        Kind::Button | Kind::Plate | Kind::Tripwire | Kind::Hook | Kind::DetectorRail => sensors::recheck(s, dim, p, st),
        Kind::Target if facts(st).power > 0 => {
            s.set_block(dim, p, with(st, "power", "0"));
        }
        Kind::LightningRod if facts(st).power > 0 => {
            s.set_block(dim, p, with(st, "powered", "false"));
            around(s, dim, offset(p, opposite(facts(st).facing as usize)), info(st).block, None);
        }
        Kind::Target | Kind::LightningRod => {}
        Kind::Dispenser => dispense::dispense(s, dim, p, st),
        Kind::Command => crate::command_block::run(s, dim, p, st),
        Kind::Crafter => crate::devices::crafter::craft(s, dim, p, st),
        Kind::Lectern => unturn(s, dim, p, st),
        Kind::Sculk => return crate::devices::sculk::scheduled(s, dim, p, st),
        _ => return false,
    }
    true
}
/// Right click on levers, buttons, repeaters, comparators, note blocks... True if handled.
pub fn use_block(s: &mut Server, player: EntityId, dim: Dim, p: BlockPos, st: State) -> bool {
    let Some(pl) = s.players.get(&player) else { return false };
    let may_build = pl.gamemode != crate::player::GameMode::Adventure;
    let held = pl.inventory.held().clone();
    let me = Some(player);
    match facts(st).kind {
        Kind::Lever => {
            let on = !prop_on(st, "powered");
            s.set_block(dim, p, set(st, "powered", on));
            around(s, dim, offset(p, opposite(facts(st).facing as usize)), info(st).block, None);
            s.sound(dim, center(p), sound::BLOCK_LEVER_CLICK, 4, 0.3, if on { 0.6 } else { 0.5 }, None);
        }
        Kind::Button => {
            if !prop_on(st, "powered") {
                sensors::press_button(s, dim, p, st, me);
            }
        }
        Kind::Repeater if may_build => {
            s.set_block(dim, p, with(st, "delay", ["1", "2", "3", "4"][prop_int(st, "delay") as usize % 4]));
        }
        Kind::Comparator if may_build => diode::toggle_mode(s, dim, p, st, me),
        Kind::Wire if may_build => return wire::toggle(s, dim, p, st),
        Kind::Daylight if may_build => {
            let st = set(st, "inverted", !prop_on(st, "inverted"));
            quiet(s, dim, p, st);
            sensors::update_daylight(s, dim, p);
        }
        Kind::Note => {
            if gourd_data::in_tag("item", "noteblock_top_instruments", held.id) {
                return false;
            }
            let st = with(st, "note", &((prop_int(st, "note") + 1) % 25).to_string());
            s.set_block(dim, p, st);
            play_note(s, dim, p, st);
        }
        Kind::Tnt => return tnt::light(s, player, dim, p, &held),
        _ => return false,
    }
    true
}
/// Redstone signal (0-15) arriving at a position.
pub fn power_at(s: &Server, dim: Dim, p: BlockPos) -> u8 {
    signal::best(s.world(dim), p)
}
/// Left click: note blocks play.
pub fn punch(s: &mut Server, dim: Dim, p: BlockPos) {
    let st = s.block(dim, p);
    if facts(st).kind == Kind::Note {
        play_note(s, dim, p, st);
    }
}
/// The contents of a container changed. Comparators also look on their own once per tick, this only makes them react without delay.
pub fn container_changed(s: &mut Server, dim: Dim, p: BlockPos) {
    for d in 2..6 {
        let mut q = offset(p, d);
        if signal::conductor(s.block(dim, q)) {
            q = offset(q, d);
        }
        if facts(s.block(dim, q)).kind == Kind::Comparator {
            queue(s, dim, vec![q], block::AIR);
        }
    }
}
/// A block without states for it gives more or less power than before.
pub fn power_changed(s: &mut Server, dim: Dim, p: BlockPos) {
    let from = info(s.block(dim, p)).block;
    around(s, dim, p, from, None);
}
/// Someone turned a page: a short pulse.
pub fn page_turned(s: &mut Server, dim: Dim, p: BlockPos) {
    let st = s.block(dim, p);
    s.set_block(dim, p, set(st, "powered", true));
    around(s, dim, offset(p, DOWN), info(st).block, None);
    schedule(s, dim, p, 2, 0);
    s.level_event(dim, p, 1043, 0, None);
}
fn unturn(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    s.set_block(dim, p, set(st, "powered", false));
    around(s, dim, offset(p, DOWN), info(st).block, None);
}
/// How many players have a trapped chest open.
pub fn chest_viewers(s: &mut Server, dim: Dim, p: BlockPos, viewers: usize) {
    let old = s.world_mut(dim).redstone.viewers.insert(p, viewers).unwrap_or(0);
    if viewers == 0 {
        s.world_mut(dim).redstone.viewers.remove(&p);
    }
    if old != viewers {
        around(s, dim, p, block::TRAPPED_CHEST, None);
        around(s, dim, offset(p, DOWN), block::TRAPPED_CHEST, None);
    }
}

// ---- updates ----

/// Tells some positions that a neighbour changed and handles everything that follows from it.
fn queue(s: &mut Server, dim: Dim, to: Vec<BlockPos>, from: u16) {
    let r = &mut s.world_mut(dim).redstone;
    r.added.extend(to.into_iter().map(|to| Update { to, from }));
    if r.running {
        return;
    }
    r.running = true;
    let mut n = 0;
    loop {
        let r = &mut s.world_mut(dim).redstone;
        while let Some(u) = r.added.pop() {
            r.stack.push(u);
        }
        let Some(u) = r.stack.pop() else { break };
        n += 1;
        if n > MAX_UPDATES {
            tracing::error!("too many chained redstone updates near {:?}, skipping the rest", u.to);
            r.stack.clear();
            break;
        }
        neighbor_changed(s, dim, u.to, u.from);
    }
    s.world_mut(dim).redstone.running = false;
}
/// Updates the six neighbours of a position.
fn around(s: &mut Server, dim: Dim, p: BlockPos, from: u16, skip: Option<usize>) {
    let w = s.world(dim);
    let to: Vec<_> =
        UPDATE_ORDER.into_iter().filter(|d| Some(*d) != skip).map(|d| offset(p, d)).filter(|q| facts(w.get(*q)).kind != Kind::None).collect();
    if !to.is_empty() {
        queue(s, dim, to, from);
    }
}
/// A bool property.
fn set(st: State, name: &str, on: bool) -> State {
    with(st, name, if on { "true" } else { "false" })
}
/// Changes the state of a component without telling its neighbours (observers still see it).
fn quiet(s: &mut Server, dim: Dim, p: BlockPos, new: State) {
    let old = s.world_mut(dim).set_raw(p, new);
    if old != new {
        crate::light::block_changed(s, dim, p, old, new);
        placed(s, dim, p, new, false);
        shapes(s, dim, p, old, new);
        crate::devices::switched(s, dim, p, old, new);
    }
}
/// A tick for the block at `p`; components with a lower priority value go first when several are due.
pub(crate) fn schedule(s: &mut Server, dim: Dim, p: BlockPos, delay: u64, priority: i8) {
    let now = s.game_time;
    if waiting(s, dim, p) {
        return;
    }
    s.schedule_tick(dim, p, delay);
    let w = s.world_mut(dim);
    let key = (p, info(w.get(p)).block);
    let due = now + delay;
    let Some(list) = w.ticks.get_mut(&due).filter(|l| l.last() == Some(&key)) else { return };
    let ticks = &mut w.redstone.ticks;
    if priority < 0 {
        list.pop();
        let at = list.iter().position(|t| ticks.get(t).map_or(0, |t| t.1) > priority).unwrap_or(list.len());
        list.insert(at, key);
    }
    ticks.insert(key, (due, priority));
}
fn tick_due(s: &Server, dim: Dim, p: BlockPos) -> Option<u64> {
    let w = s.world(dim);
    w.redstone.ticks.get(&(p, info(w.get(p)).block)).map(|t| t.0)
}
/// Is a tick scheduled for later than right now?
fn waiting(s: &Server, dim: Dim, p: BlockPos) -> bool {
    tick_due(s, dim, p).is_some_and(|t| t > s.game_time)
}
/// Will this block still be ticked in the current round? Then it needs no new tick.
fn ticks_now(s: &Server, dim: Dim, p: BlockPos) -> bool {
    tick_due(s, dim, p) == Some(s.game_time)
}

/// What a new component (`replaced`) or a new state of one does right away.
fn placed(s: &mut Server, dim: Dim, p: BlockPos, st: State, replaced: bool) {
    let f = facts(st);
    let id = info(st).block;
    match f.kind {
        Kind::Wire if replaced => {
            let shaped = wire::placed_state(s.world(dim), p, st);
            if shaped != st {
                quiet(s, dim, p, shaped);
            }
            wire::update(s, dim, p);
            (0..6).for_each(|d| around(s, dim, offset(p, d), id, None));
        }
        Kind::Command if replaced => crate::command_block::power(s, dim, p, true),
        Kind::Torch | Kind::WallTorch => (0..6).for_each(|d| around(s, dim, offset(p, d), id, None)),
        Kind::Repeater | Kind::Comparator => {
            in_front(s, dim, p, st);
            if replaced {
                diode::placed(s, dim, p, st);
            }
        }
        Kind::Observer if replaced && f.power > 0 && !waiting(s, dim, p) => {
            let off = set(st, "powered", false);
            quiet(s, dim, p, off);
            in_front(s, dim, p, off);
        }
        Kind::Target if replaced && f.power > 0 && !waiting(s, dim, p) => quiet(s, dim, p, with(st, "power", "0")),
        Kind::Tripwire | Kind::Hook if replaced => sensors::tripwire_placed(s, dim, p, st),
        Kind::Daylight if replaced => {
            let w = s.world_mut(dim);
            w.redstone.daylight.insert(p);
            add_block_entity(w, p, gourd_data::block_entity::DAYLIGHT_DETECTOR);
        }
        Kind::Note if replaced => quiet(s, dim, p, with(st, "instrument", instrument(s.world(dim), p))),
        // these look at their surroundings as if a neighbour had changed
        Kind::Piston
        | Kind::Tnt
        | Kind::Lamp
        | Kind::Door
        | Kind::Trapdoor
        | Kind::Gate
        | Kind::Hopper
        | Kind::Bulb
        | Kind::PoweredRail
        | Kind::Skull
            if replaced =>
        {
            queue(s, dim, vec![p], block::AIR)
        }
        _ => {}
    }
}
/// The last words of a component that is gone.
/// Does this block take part in redstone at all?
pub fn reacts(st: State) -> bool {
    facts(st).kind != Kind::None
}
fn removed(s: &mut Server, dim: Dim, p: BlockPos, old: State) {
    let f = facts(old);
    let id = info(old).block;
    let facing = f.facing as usize;
    match f.kind {
        Kind::Wire | Kind::Torch | Kind::WallTorch => (0..6).for_each(|d| around(s, dim, offset(p, d), id, None)),
        Kind::Repeater | Kind::Comparator => in_front(s, dim, p, old),
        Kind::Observer if f.power > 0 => in_front(s, dim, p, old),
        Kind::Lever | Kind::Button | Kind::LightningRod if f.power > 0 => around(s, dim, offset(p, opposite(facing)), id, None),
        Kind::Plate | Kind::DetectorRail | Kind::Lectern if f.power > 0 => around(s, dim, offset(p, DOWN), id, None),
        Kind::PoweredRail | Kind::DetectorRail => {
            around(s, dim, offset(p, DOWN), id, None);
            if prop(old, "shape").is_some_and(|s| s.starts_with("ascending")) {
                around(s, dim, offset(p, UP), id, None);
            }
        }
        Kind::TrappedChest => chest_viewers(s, dim, p, 0),
        Kind::Tripwire | Kind::Hook => sensors::tripwire_removed(s, dim, p, old),
        Kind::Piston if prop_on(old, "extended") => {
            let q = offset(p, facing);
            let head = facts(s.block(dim, q));
            if head.kind == Kind::PistonHead && head.facing == f.facing {
                s.set_block(dim, q, 0);
            }
        }
        Kind::PistonHead => {
            let q = offset(p, opposite(facing));
            let base = s.block(dim, q);
            if piston::fits(old, base) {
                crate::loot::drop_block(s, dim, q, base);
                s.set_block(dim, q, 0);
            }
        }
        _ => {}
    }
}
/// Repeaters, comparators and observers power the block at their back and, through it, that block's neighbours.
fn in_front(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let facing = facts(st).facing as usize;
    let q = offset(p, opposite(facing));
    queue(s, dim, vec![q], info(st).block);
    around(s, dim, q, info(st).block, Some(facing));
}

/// A neighbour changed, so the signal may have as well.
fn neighbor_changed(s: &mut Server, dim: Dim, p: BlockPos, from: u16) {
    let w = s.world(dim);
    let st = w.get(p);
    let has = |name| prop_on(st, name);
    match facts(st).kind {
        Kind::Command => crate::command_block::power(s, dim, p, false),
        Kind::Wire => wire::update(s, dim, p),
        Kind::Torch | Kind::WallTorch => diode::check_torch(s, dim, p, st),
        Kind::Repeater => diode::check_repeater(s, dim, p, st),
        Kind::Comparator => diode::check_comparator(s, dim, p, st),
        Kind::Lamp => {
            let lit = has("lit");
            if lit != powered(w, p) {
                if lit {
                    schedule(s, dim, p, 4, 0);
                } else {
                    quiet(s, dim, p, set(st, "lit", true));
                }
            }
        }
        Kind::Door => {
            if info(st).block == from {
                return;
            }
            let q = offset(p, if prop(st, "half") == Some("lower") { UP } else { DOWN });
            let on = powered(w, p) || powered(w, q);
            if on != has("powered") {
                if on != has("open") {
                    set_sound(s, dim, p, st, if on { "door.open" } else { "door.close" });
                }
                for (p, half) in [(p, st), (q, s.block(dim, q))] {
                    if info(half).block == info(st).block {
                        quiet(s, dim, p, set(set(half, "powered", on), "open", on));
                    }
                }
            }
        }
        Kind::Trapdoor | Kind::Gate => {
            let on = powered(w, p);
            if on != has("powered") {
                if on != has("open") {
                    let what = match (facts(st).kind, on) {
                        (Kind::Gate, true) => "fence_gate.open",
                        (Kind::Gate, false) => "fence_gate.close",
                        (_, true) => "trapdoor.open",
                        (_, false) => "trapdoor.close",
                    };
                    set_sound(s, dim, p, st, what);
                }
                quiet(s, dim, p, set(set(st, "powered", on), "open", on));
            }
        }
        Kind::PoweredRail => {
            let on = powered(w, p) || rail_power(w, p, st, true, 0) || rail_power(w, p, st, false, 0);
            if on != has("powered") {
                s.set_block(dim, p, set(st, "powered", on));
                around(s, dim, offset(p, DOWN), info(st).block, None);
                if prop(st, "shape").is_some_and(|s| s.starts_with("ascending")) {
                    around(s, dim, offset(p, UP), info(st).block, None);
                }
            }
        }
        Kind::Piston => piston::check(s, dim, p, st),
        Kind::PistonHead => {
            let q = offset(p, opposite(facts(st).facing as usize));
            if piston::fits(st, w.get(q)) {
                queue(s, dim, vec![q], from);
            }
        }
        Kind::Tnt => {
            if powered(w, p) {
                prime_tnt(s, dim, p, tnt::FUSE, None);
                s.set_block(dim, p, 0);
            }
        }
        Kind::Dispenser => {
            let on = powered(w, p) || powered(w, offset(p, UP));
            if on != has("triggered") {
                if on {
                    schedule(s, dim, p, 4, 0);
                }
                quiet(s, dim, p, set(st, "triggered", on));
            }
        }
        Kind::Crafter => {
            let on = powered(w, p);
            if on != has("triggered") {
                if on {
                    schedule(s, dim, p, 4, 0);
                }
                let crafting = on && has("crafting");
                quiet(s, dim, p, set(set(st, "triggered", on), "crafting", crafting));
            }
        }
        Kind::Hopper => {
            let on = !powered(w, p);
            if on != has("enabled") {
                quiet(s, dim, p, set(st, "enabled", on));
            }
        }
        Kind::Note => {
            let on = powered(w, p);
            if on != has("powered") {
                if on {
                    play_note(s, dim, p, st);
                }
                s.set_block(dim, p, set(st, "powered", on));
            }
        }
        Kind::Bulb => {
            let on = powered(w, p);
            if on != has("powered") {
                let mut st = set(st, "powered", on);
                if on {
                    st = set(st, "lit", !has("lit"));
                    let id = if prop_on(st, "lit") { sound::BLOCK_COPPER_BULB_TURN_ON } else { sound::BLOCK_COPPER_BULB_TURN_OFF };
                    s.sound(dim, center(p), id, 4, 1.0, 1.0, None);
                }
                s.set_block(dim, p, st);
            }
        }
        Kind::Bell => {
            let on = powered(w, p);
            if on != has("powered") {
                if on {
                    block_event(s, dim, p, 1, facts(st).facing);
                    s.sound(dim, center(p), sound::BLOCK_BELL_USE, 4, 2.0, 1.0, None);
                }
                s.set_block(dim, p, set(st, "powered", on));
            }
        }
        Kind::Skull => {
            let on = powered(w, p);
            if on != has("powered") {
                quiet(s, dim, p, set(st, "powered", on));
            }
        }
        _ => {}
    }
}

/// Lets the blocks around a change adapt their shape. Observers react to exactly this.
fn shapes(s: &mut Server, dim: Dim, p: BlockPos, old: State, new: State) {
    for d in 0..6 {
        let q = offset(p, d);
        let side = opposite(d);
        let w = s.world(dim);
        let st = w.get(q);
        let f = facts(st);
        match f.kind {
            Kind::Observer if f.facing as usize == side && f.power == 0 => schedule(s, dim, q, 2, 0),
            Kind::Wire => wire::reshape(s, dim, q, side),
            Kind::Repeater if side > UP && side >> 1 != f.facing as usize >> 1 => {
                let locked = set(st, "locked", diode::locked(w, q, st));
                if locked != st {
                    quiet(s, dim, q, locked);
                }
            }
            Kind::Note if side <= UP => {
                let tuned = with(st, "instrument", instrument(w, q));
                if tuned != st {
                    quiet(s, dim, q, tuned);
                }
            }
            Kind::Tripwire if side > UP => {
                let joined = sensors::tripwire_side(w, q, st, side);
                if joined != st {
                    quiet(s, dim, q, joined);
                }
            }
            Kind::PistonHead if side == opposite(f.facing as usize) => {
                let base = facts(new);
                if !piston::fits(st, new) && !(base.kind == Kind::MovingPiston && base.facing == f.facing) {
                    s.set_block(dim, q, 0);
                }
            }
            _ => {}
        }
    }
    if facts(old).kind == Kind::Wire || facts(new).kind == Kind::Wire {
        wire::reshape_diagonals(s, dim, p);
    }
}

/// Does power reach a powered or activator rail along the track, at most 8 rails away?
fn rail_power(w: &World, p: BlockPos, st: State, forward: bool, depth: u8) -> bool {
    if depth >= 8 {
        return false;
    }
    let shape = prop(st, "shape").unwrap_or("");
    let along_x = matches!(shape, "east_west" | "ascending_east" | "ascending_west");
    // forward is south and west
    let dir = match (along_x, forward) {
        (true, true) => 4,
        (true, false) => 5,
        (false, true) => 3,
        (false, false) => 2,
    };
    let climbs = shape.strip_prefix("ascending_").is_some_and(|up| signal::face_of(up) == dir);
    let next = if climbs { offset(offset(p, dir), UP) } else { offset(p, dir) };
    let same = |q: BlockPos| {
        let o = w.get(q);
        info(o).block == info(st).block
            && matches!(prop(o, "shape"), Some("east_west" | "ascending_east" | "ascending_west")) == along_x
            && prop_on(o, "powered")
            && (powered(w, q) || rail_power(w, q, o, forward, depth + 1))
    };
    same(next) || !climbs && same(offset(next, DOWN))
}

// ---- block events, notes, sounds ----

/// Queues an action clients act out themselves: pistons, notes, bells.
pub(crate) fn block_event(s: &mut Server, dim: Dim, p: BlockPos, a: u8, b: u8) {
    let w = s.world_mut(dim);
    let e = BlockEvent { pos: p, block: info(w.get(p)).block, a, b };
    if !w.redstone.events.contains(&e) {
        w.redstone.events.push_back(e);
    }
}
fn run_events(s: &mut Server, dim: Dim) {
    s.world_mut(dim).redstone.handling = true;
    // a cap, as two pistons can keep triggering each other within a tick
    for _ in 0..65536 {
        let Some(e) = s.world_mut(dim).redstone.events.pop_front() else { break };
        let st = s.block(dim, e.pos);
        if info(st).block != e.block {
            continue;
        }
        let show = match facts(st).kind {
            Kind::Piston => piston::act(s, dim, e.pos, st, e.a, e.b),
            Kind::Note => note_sound(s, dim, e.pos, st),
            _ => true,
        };
        if show {
            let k = gourd_protocol::Packet::new(gourd_data::packet::play_s2c::BLOCK_EVENT).pos(e.pos).u8(e.a).u8(e.b).varint(e.block as i32);
            s.broadcast_near(dim, center(e.pos), 64.0, k, None);
        }
    }
    s.world_mut(dim).redstone.handling = false;
}

fn is_head_instrument(i: &str) -> bool {
    matches!(i, "zombie" | "skeleton" | "creeper" | "dragon" | "wither_skeleton" | "piglin" | "custom_head")
}
fn instrument(w: &World, p: BlockPos) -> &'static str {
    let above = gourd_data::instrument(w.get(offset(p, UP)));
    if is_head_instrument(above) {
        return above;
    }
    let below = gourd_data::instrument(w.get(offset(p, DOWN)));
    if is_head_instrument(below) { "harp" } else { below }
}
fn play_note(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if is_head_instrument(prop(st, "instrument").unwrap_or("")) || info(s.block(dim, offset(p, UP))).is(flag::AIR) {
        block_event(s, dim, p, 0, 0);
        crate::devices::vibration::emit(s, dim, gourd_data::game_event::NOTE_BLOCK_PLAY, center(p), None);
        crate::mobs::hear(s, dim, p);
    }
}
fn note_sound(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> bool {
    let name = prop(st, "instrument").unwrap_or("harp");
    let (sound, pitch) = match name {
        "dragon" => ("imitate.ender_dragon".to_owned(), 1.0),
        n if is_head_instrument(n) => (format!("imitate.{n}"), 1.0),
        n => (n.to_owned(), 2f32.powf((prop_int(st, "note") - 12) as f32 / 12.0)),
    };
    // player heads with a custom sound are not supported
    let Some(id) = id_of("sound_event", &format!("block.note_block.{sound}")) else { return false };
    s.sound(dim, center(p), id, 2, 3.0, pitch, None);
    true
}

/// Material part of sound names such as `block.wooden_door.open`.
fn material(b: &Block, what: &str) -> &'static str {
    let n = b.name;
    let stone = n.starts_with("stone") || n.starts_with("polished_blackstone");
    match () {
        _ if n.starts_with("bamboo") => "bamboo_wood_",
        _ if n.starts_with("cherry") => "cherry_wood_",
        _ if n.starts_with("crimson") || n.starts_with("warped") => "nether_wood_",
        _ if what.starts_with("fence_gate") => "",
        _ if stone => "stone_",
        _ if n.contains("weighted") => "metal_",
        _ if n.starts_with("iron") => "iron_",
        _ if b.class.contains("Copper") || n.contains("copper") => "copper_",
        _ => "wooden_",
    }
}
/// Plays the sound of a block's material, e.g. `button.click_on`.
fn set_sound(s: &Server, dim: Dim, p: BlockPos, st: State, what: &str) {
    set_sound_except(s, dim, p, st, what, None);
}
fn set_sound_except(s: &Server, dim: Dim, p: BlockPos, st: State, what: &str, except: Option<EntityId>) {
    if let Some(id) = id_of("sound_event", &format!("block.{}{what}", material(block_of(st), what))) {
        let pitch = if what.contains("click") { 1.0 } else { 0.9 + rand::random::<f32>() * 0.1 };
        s.sound(dim, center(p), id, 4, 1.0, pitch, except);
    }
}

fn add_block_entity(w: &mut World, p: BlockPos, kind: u16) {
    if let Some(c) = w.chunk_at_mut(p) {
        c.block_entities.entry(p).or_insert_with(|| gourd_world::BlockEntity::new(kind, 0));
    }
}
/// Picks up components of chunks that were loaded in the meantime, and forgets what is gone.
fn find_block_entities(w: &mut World) {
    use gourd_data::block_entity as be;
    let mut found = Data::default();
    for c in w.chunks.values() {
        for (p, b) in &c.block_entities {
            match b.kind {
                be::COMPARATOR => _ = found.comparators.insert(*p),
                be::DAYLIGHT_DETECTOR => _ = found.daylight.insert(*p),
                be::PISTON if !w.redstone.moving.contains_key(p) => {
                    if let Some(m) = Moving::load(&b.nbt) {
                        found.moving.insert(*p, m);
                    }
                }
                _ => {}
            }
        }
    }
    let r = &mut w.redstone;
    (r.comparators, r.daylight) = (found.comparators, found.daylight);
    r.moving.extend(found.moving);
}
