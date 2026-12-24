//! Changing blocks, neighbour updates, scheduled and random ticks.
//!
//! `family` groups blocks by behaviour, `shape` holds the rules for staying and connecting, the other modules are
//! what blocks do over time (`grow`, `fire`, `falling`, `trees`) and with players (`place`, `usage`, `signs`).
pub mod falling;
pub mod family;
pub mod fire;
pub mod grow;
pub mod place;

pub mod rails;
pub mod shape;
pub mod signs;
#[cfg(test)]
mod tests;

pub mod trees;
pub mod usage;

use crate::contain::Culprit;
use crate::entity::EntityId;
use crate::near::{Nearby, pieces};
use crate::server::Server;
use crate::world::World;
use family::{Family, family, tagged};
use gourd_data::{State, block, flag, info, prop_int, prop_on, sound, state};
use gourd_world::{BlockPos, ChunkPos, Dim};
use shape::*;
use std::collections::VecDeque;

/// Offsets of the six faces: down up north south west east.
pub const FACES: [BlockPos; 6] = [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
pub const FACE_NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

/// Neighbour updates one change may cause before the rest is dropped, so no contraption can hang the server.
const MAX_UPDATES: u32 = 200_000;
/// Scheduled ticks processed per dimension and game tick; the rest waits.
const MAX_TICKS: usize = 65_536;

pub fn offset(p: BlockPos, face: usize) -> BlockPos {
    let f = FACES[face];
    (p.0 + f.0, p.1 + f.1, p.2 + f.2)
}
pub fn center(p: BlockPos) -> crate::entity::Vec3 {
    [p.0 as f64 + 0.5, p.1 as f64 + 0.5, p.2 as f64 + 0.5]
}
/// 0 to 1, for sound pitches and chances.
pub fn random() -> f32 {
    rand::random()
}
/// 0 to n - 1.
pub fn roll(n: i32) -> i32 {
    rand::random_range(0..n.max(1))
}

/// Most sections a dimension has.
const SECTIONS: usize = 24;

/// Book-keeping of a world's block updates.
#[derive(Default)]
pub struct Updates {
    /// Blocks to tell about a neighbour: (block, face of it that changed).
    queue: VecDeque<(BlockPos, usize)>,
    running: bool,
    /// Randomly ticking blocks per section of the chunks near players.
    random: Nearby<[u16; SECTIONS]>,
}
impl Updates {
    /// Whatever was going on was interrupted.
    pub fn reset(&mut self) {
        self.queue.clear();
        self.running = false;
    }
    /// The blocks of a chunk are not the ones that were counted.
    pub fn forget(&mut self, c: ChunkPos) {
        self.random.forget(c);
    }
    pub fn count_random(&mut self, p: BlockPos, dim: Dim, old: State, new: State) {
        let (a, b) = (info(old).is(flag::RANDOM_TICKS), info(new).is(flag::RANDOM_TICKS));
        if a != b
            && let Some(counts) = self.random.known.get_mut(&(p.0 >> 4, p.2 >> 4))
            && let Some(n) = counts.get_mut(((p.1 - dim.min_y()) >> 4) as usize)
        {
            *n = if b { *n + 1 } else { n.saturating_sub(1) };
        }
    }
}

impl Server {
    pub fn block(&self, dim: Dim, p: BlockPos) -> State {
        self.world(dim).get(p)
    }
    /// The way to change a block: updates clients, light, block entities and neighbours. Returns the old state.
    pub fn set_block(&mut self, dim: Dim, p: BlockPos, state: State) -> State {
        let old = self.world_mut(dim).set_raw(p, state);
        if old != state {
            if !same_block(old, state) && !crate::containers::same_container(old, state) {
                if let Some(be) = self.world_mut(dim).chunk_at_mut(p).and_then(|c| c.block_entities.remove(&p)) {
                    crate::containers::block_removed(self, dim, p, &be);
                    crate::devices::removed(self, dim, p, old, &be);
                }
                // clients draw chests, beds, heads... only where there is a block entity, and machines need theirs too
                if crate::containers::block_entity(self, dim, p).is_none()
                    && let Some(k) = gourd_data::block_entity_of(state)
                    && let Some(c) = self.world_mut(dim).chunk_at_mut(p)
                {
                    c.block_entities.insert(p, gourd_world::BlockEntity::new(k, 0));
                }
            }
            block_changed(self, dim, p, old, state);
            crate::devices::switched(self, dim, p, old, state);
        }
        old
    }
    /// Removes a block with particles and sound, dropping its loot if wanted. Water inside it stays.
    pub fn destroy_block(&mut self, dim: Dim, p: BlockPos, drop: bool) {
        let s = self.block(dim, p);
        if is_air(s) {
            return;
        }
        if family(s) != Family::Fire && family(s) != Family::SoulFire {
            self.level_event(dim, p, 2001, s as i32, None);
        }
        if drop {
            crate::loot::drop_block(self, dim, p, s);
        }
        self.set_block(dim, p, fluid_of(s));
        crate::devices::vibration::emit_on(self, dim, gourd_data::game_event::BLOCK_DESTROY, center(p), None, s);
    }
    /// Asks for `scheduled_tick` in `delay` ticks, unless one is already waiting for this block.
    pub fn schedule_tick(&mut self, dim: Dim, p: BlockPos, delay: u64) {
        let due = self.game_time + delay.max(1);
        let w = self.world_mut(dim);
        let block = gourd_data::info(w.get(p)).block;
        if w.scheduled.insert((p, block)) {
            w.ticks.entry(due).or_default().push((p, block));
            if let Some(c) = w.chunk_at_mut(p) {
                c.dirty = true; // the block may stay as it is until then
            }
        }
    }
    /// Plays a block sound at the centre of a block for everyone except `except`.
    pub fn block_sound(&self, dim: Dim, p: BlockPos, sound: u16, volume: f32, pitch: f32, except: Option<i32>) {
        self.sound(dim, center(p), sound, 4, volume, pitch, except);
    }
    /// Is water turned to steam here?
    pub fn evaporates(&self, dim: Dim) -> bool {
        dim == Dim::Nether
    }
    /// How much the time of day and the weather darken the sky, 0-11.
    pub fn sky_darken(&self) -> u8 {
        let light = 15.0 - crate::mobs::sky_darkness(self.day_time) as f32;
        (15.0 - self.weather.dim(light)) as u8
    }
    /// Light including the time of day, 0-15.
    pub fn light_at(&self, dim: Dim, p: BlockPos) -> u8 {
        self.world(dim).chunk_at(p).map_or(0, |c| {
            let (sky, block) = c.light(p.0, p.1, p.2);
            sky.saturating_sub(self.sky_darken()).max(block)
        })
    }
}

/// Called after every change: reactions of the block itself, then of everything around it.
pub fn block_changed(s: &mut Server, dim: Dim, p: BlockPos, old: State, new: State) {
    crate::light::block_changed(s, dim, p, old, new);
    if !same_block(old, new) {
        appeared(s, dim, p, new);
    } else if info(new).fluid != 0 {
        crate::fluids::schedule(s, dim, p);
    }
    crate::redstone::block_changed(s, dim, p, old, new);
    let w = s.world_mut(dim);
    // the order matters little, but sides first keeps multi-block structures from dropping twice
    w.updates.queue.extend([WEST, EAST, NORTH, SOUTH, DOWN, UP].map(|f| (offset(p, f), opposite(f))));
    if !std::mem::replace(&mut w.updates.running, true) {
        run_updates(s, dim);
    }
}

fn run_updates(s: &mut Server, dim: Dim) {
    let mut left = MAX_UPDATES;
    while let Some((p, face)) = s.world_mut(dim).updates.queue.pop_front() {
        left -= 1;
        if left == 0 {
            tracing::warn!("too many block updates around {p:?}, dropping the rest");
            s.world_mut(dim).updates.queue.clear();
            break;
        }
        let w = s.world(dim);
        let st = w.get(p);
        if is_air(st) {
            continue;
        }
        if info(st).fluid != 0 {
            crate::fluids::schedule(s, dim, p);
        }
        neighbour_changed(s, dim, p, st);
        let w = s.world(dim);
        if w.get(p) != st {
            continue;
        }
        let n = w.get(offset(p, face));
        let (new, delay) = update(w, p, st, face, n);
        if delay > 0 {
            s.schedule_tick(dim, p, delay);
        }
        if new == st {
            continue;
        }
        if new == 0 {
            s.destroy_block(dim, p, true);
        } else {
            s.set_block(dim, p, new);
        }
    }
    s.world_mut(dim).updates.running = false;
}

/// Something next to a block that reacts beyond its shape.
fn neighbour_changed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    crate::devices::neighbour_changed(s, dim, p, st);
    match family(st) {
        Family::Rail => rails::neighbour_changed(s, dim, p, st),
        Family::Sponge => soak(s, dim, p),
        _ => {}
    }
}

/// A block of another kind now is at `p`.
fn appeared(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if info(st).fluid != 0 {
        crate::fluids::schedule(s, dim, p);
    }
    crate::devices::appeared(s, dim, p, st);
    if matches!(info(st).block, block::CARVED_PUMPKIN | block::JACK_O_LANTERN) {
        crate::golems::pumpkin_placed(s, dim, p);
    }
    match family(st) {
        Family::Falling => s.schedule_tick(dim, p, if is(st, block::DRAGON_EGG) { 5 } else { 2 }),
        Family::ConcretePowder => s.schedule_tick(dim, p, 2),
        Family::Fire => fire::appeared(s, dim, p),
        Family::SoulFire => _ = fire::light_portal(s, dim, p),
        Family::Scaffolding => s.schedule_tick(dim, p, 1),
        Family::Leaves => s.schedule_tick(dim, p, 1),
        Family::Rail => rails::placed(s, dim, p, st),
        Family::Sponge => soak(s, dim, p),
        Family::WetSponge if s.evaporates(dim) => {
            s.set_block(dim, p, state::SPONGE);
            s.level_event(dim, p, 2009, 0, None);
            s.block_sound(dim, p, sound::BLOCK_WET_SPONGE_DRIES, 1.0, 0.7 + random() * 0.14, None);
        }
        Family::Coral | Family::CoralWall | Family::CoralBlock if !coral_wet(s.world(dim), p, st) => s.schedule_tick(dim, p, 60 + roll(40) as u64),
        Family::CrackingIce => s.schedule_tick(dim, p, 60 + roll(61) as u64),
        Family::Frogspawn => s.schedule_tick(dim, p, 3600 + roll(8400) as u64),
        Family::SnifferEgg => s.schedule_tick(dim, p, 8000 + roll(300) as u64),
        Family::Magma => s.schedule_tick(dim, p, 20),
        _ => {}
    }
}

/// A sponge takes up to 64 blocks of water within 6 steps.
fn soak(s: &mut Server, dim: Dim, p: BlockPos) {
    let mut queue = VecDeque::from([(p, 0)]);
    let mut seen: gourd_data::fast::HashSet<BlockPos> = [p].into_iter().collect();
    let mut taken = 0;
    while let Some((q, depth)) = queue.pop_front() {
        for f in 0..6 {
            let n = offset(q, f);
            let st = s.block(dim, n);
            if taken > 64 || info(st).fluid_kind() != 1 || !seen.insert(n) {
                continue;
            }
            match family(st) {
                Family::Liquid | Family::BubbleColumn => _ = s.set_block(dim, n, 0),
                _ if prop_on(st, "waterlogged") => _ = s.set_block(dim, n, set_bool(st, "waterlogged", false)),
                Family::Seagrass | Family::TallSeagrass | Family::Vines | Family::VinesBody => {
                    crate::loot::drop_block(s, dim, n, st);
                    s.set_block(dim, n, 0);
                }
                _ => continue,
            }
            taken += 1;
            if depth < 6 {
                queue.push_back((n, depth + 1));
            }
        }
    }
    if taken > 0 {
        s.set_block(dim, p, state::WET_SPONGE);
        s.block_sound(dim, p, sound::BLOCK_SPONGE_ABSORB, 1.0, 1.0, None);
    }
}

/// Runs due scheduled ticks and random ticks.
pub fn tick(s: &mut Server) {
    for dim in Dim::ALL {
        let now = s.game_time;
        let mut due = vec![];
        let w = s.world_mut(dim);
        while due.len() < MAX_TICKS
            && let Some(e) = w.ticks.first_entry()
            && *e.key() <= now
        {
            due.extend(e.remove());
        }
        for (p, b) in due {
            s.world_mut(dim).scheduled.remove(&(p, b));
            s.contained(Culprit::Block(dim, p), |s| {
                let w = s.world(dim);
                let st = w.get(p);
                // a tick belongs to the block it was scheduled for
                if info(st).block == b && w.loaded(p) && !crate::redstone::scheduled_tick(s, dim, p, st) {
                    scheduled_tick(s, dim, p, st);
                }
            });
        }
        random_ticks(s, dim);
    }
    falling::tick(s);
}

fn scheduled_tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    match family(st) {
        Family::Falling | Family::ConcretePowder => falling::try_fall(s, dim, p, st),
        Family::Leaves => {
            let new = update_leaves(s.world(dim), p, st);
            s.set_block(dim, p, new);
        }
        Family::Fire => fire::tick(s, dim, p, st),
        Family::Scaffolding => {
            let new = scaffolding_state(s.world(dim), p, st);
            match (prop_int(new, "distance"), prop_int(st, "distance")) {
                (7, 7) => _ = falling::fall(s, dim, p, new),
                (7, _) => s.destroy_block(dim, p, true),
                _ => _ = s.set_block(dim, p, new),
            }
        }
        Family::Speleothem => {
            if gourd_data::prop(st, "vertical_direction") == Some("up") {
                if !can_survive(s.world(dim), p, st) {
                    s.destroy_block(dim, p, true);
                }
            } else if !can_survive(s.world(dim), p, st) {
                falling::drop_stalactite(s, dim, p, st);
            }
        }
        Family::Farmland | Family::Path if !can_survive(s.world(dim), p, st) => _ = s.set_block(dim, p, state::DIRT),
        Family::Magma | Family::BubbleColumn => crate::fluids::update_bubbles(s, dim, p),
        Family::Coral | Family::CoralWall | Family::CoralBlock if !coral_wet(s.world(dim), p, st) => {
            let dead = gourd_data::block_by_name(&format!("dead_{}", gourd_data::block_of(st).name));
            if let Some(b) = dead {
                s.set_block(dim, p, set_bool(with_properties_of(b.default, st), "waterlogged", false));
            }
        }
        Family::Plain if is(st, block::END_GATEWAY) => crate::portals::gateway_tick(s, dim, p),
        Family::CrackingIce => crack(s, dim, p, st),
        Family::Frogspawn | Family::SnifferEgg => grow::hatch(s, dim, p, st),
        Family::Plain if is(st, block::COMPOSTER) && prop_int(st, "level") == 7 => {
            s.set_block(dim, p, set_int(st, "level", 8));
            s.block_sound(dim, p, sound::BLOCK_COMPOSTER_READY, 1.0, 1.0, None);
        }
        _ if !can_survive(s.world(dim), p, st) => s.destroy_block(dim, p, true),
        _ => {}
    }
}

/// Frosted and brittle ice get more cracks and melt.
fn crack(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let neighbours = (0..6).filter(|&f| same_block(w.get(offset(p, f)), st)).count();
    let bright = s.light_at(dim, p) as i32 > 11 - prop_int(st, "age") - info(st).dampening as i32;
    if (roll(3) == 0 || neighbours < 4) && bright {
        if prop_int(st, "age") == 3 {
            return melt(s, dim, p);
        }
        s.set_block(dim, p, set_int(st, "age", prop_int(st, "age") + 1));
    }
    s.schedule_tick(dim, p, 20 + roll(21) as u64);
}
pub fn melt(s: &mut Server, dim: Dim, p: BlockPos) {
    let to = if s.evaporates(dim) { 0 } else { state::WATER };
    s.set_block(dim, p, to);
}

/// Picks random blocks in the chunks around players and lets them grow, spread, melt...
fn random_ticks(s: &mut Server, dim: Dim) {
    let range = s.config.simulation_distance;
    let centers: Vec<ChunkPos> = s.players.values().filter(|p| p.body.dim == dim).map(|p| p.body.chunk()).collect();
    tick_chunks(s, dim, centers, range);
}
fn tick_chunks(s: &mut Server, dim: Dim, centers: Vec<ChunkPos>, range: i32) {
    let speed = s.rules.random_tick_speed.clamp(0, 4096);
    let check = s.game_time.is_multiple_of(100);
    let World { chunks, updates: Updates { random, .. }, .. } = s.world_mut(dim);
    let new = random.update(centers.into_iter(), range, check, chunks, count_random_blocks);
    random.known.extend(new);
    let mut all: Vec<_> = random.known.iter().collect();
    let picked = pieces(&mut all, 1024, |all| {
        let mut picked = vec![];
        let mut seed: u64 = rand::random::<u64>() | 1;
        // xorshift: much faster than a cryptographic generator
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as usize & 4095
        };
        for (c, counts) in all {
            for (i, n) in counts.iter().enumerate().filter(|(_, n)| **n > 0) {
                for _ in 0..speed {
                    // whether a random block is one that ticks is known without looking; most sections stay untouched
                    if next() >= *n as usize {
                        continue;
                    }
                    let Some(section) = chunks.get(c).and_then(|c| c.sections.get(i)) else { break };
                    let found = (0..1 << 16).map(|_| next()).map(|at| (at, section.states.get(at))).find(|(_, st)| info(*st).is(flag::RANDOM_TICKS));
                    let Some((at, st)) = found else { break };
                    let (x, y, z) = ((at & 15) as i32, (at >> 8) as i32, (at >> 4 & 15) as i32);
                    picked.push(((c.0 * 16 + x, dim.min_y() + i as i32 * 16 + y, c.1 * 16 + z), st));
                }
            }
        }
        picked
    });
    // one place in every chunk about every 48 ticks
    if dim == Dim::Overworld && speed > 0 {
        let every = (48 / speed).max(1) as usize;
        let start = rand::random_range(0..every);
        for c in s.world(dim).updates.random.known.keys().skip(start).step_by(every).copied().collect::<Vec<_>>() {
            crate::weather::precipitation(s, dim, c);
        }
    }
    for (p, st) in picked {
        if s.block(dim, p) == st {
            random_tick(s, dim, p, st);
        }
    }
}
fn count_random_blocks(c: &gourd_world::Chunk) -> [u16; SECTIONS] {
    let ticks = |v| info(v).is(flag::RANDOM_TICKS);
    let count = |c: &gourd_world::chunk::Cells| if c.may_have(ticks) { c.columns(ticks).iter().map(|n| *n as u16).sum() } else { 0 };
    std::array::from_fn(|i| c.sections.get(i).map_or(0, |s| count(&s.states)))
}
fn random_tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if gourd_data::oxidized(info(st).block).is_some() {
        return oxidize(s, dim, p, st);
    }
    match family(st) {
        Family::Liquid => fire::lava_tick(s, dim, p),
        Family::Leaves => {
            if prop_int(st, "distance") == 7 && !prop_on(st, "persistent") && crate::plugins::hooks::decay(s, dim, p) {
                crate::loot::drop_block(s, dim, p, st);
                s.set_block(dim, p, fluid_of(st));
            }
        }
        Family::Ice => {
            if block_light(s, dim, p) as i32 > 11 - info(st).dampening as i32 {
                melt(s, dim, p);
            }
        }
        Family::Snow => {
            if block_light(s, dim, p) > 11 {
                crate::loot::drop_block(s, dim, p, st);
                s.set_block(dim, p, 0);
            }
        }
        Family::Plain if prop_on(st, "lit") && tagged!(st, "redstone_ores") => _ = s.set_block(dim, p, set_bool(st, "lit", false)),
        Family::Portal => crate::portals::random_tick(s, dim, p),
        _ => grow::random_tick(s, dim, p, st),
    }
}
fn block_light(s: &Server, dim: Dim, p: BlockPos) -> u8 {
    s.world(dim).chunk_at(p).map_or(0, |c| c.light(p.0, p.1, p.2).1)
}

/// Copper ages in patches: slower next to younger copper, never ahead of it by more than a stage.
fn oxidize(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let half = gourd_data::prop(st, "half") == Some("upper") && family(st) == Family::Door;
    if random() >= 0.05688889 || half || family(st) == Family::Chest && gourd_data::prop(st, "type") == Some("right") {
        return;
    }
    let stage = |mut b: u16| {
        let mut left = 3;
        while let Some(n) = gourd_data::oxidized(b) {
            left -= 1;
            b = n;
        }
        left
    };
    let copper =
        |s: State| gourd_data::oxidized(info(s).block).is_some() || tagged!(s, "copper") || gourd_data::block_of(s).name.starts_with("oxidized_");
    let (w, own) = (s.world(dim), stage(info(st).block));
    let (mut same, mut older) = (0, 0);
    for x in -4i32..=4 {
        for y in -4i32..=4 {
            for z in -4i32..=4 {
                if (x, y, z) == (0, 0, 0) || x.abs() + y.abs() + z.abs() > 4 {
                    continue;
                }
                let n = w.get((p.0 + x, p.1 + y, p.2 + z));
                if n == 0 || !copper(n) || gourd_data::block_of(n).name.starts_with("waxed_") {
                    continue;
                }
                match stage(info(n).block) {
                    a if a < own => return,
                    a if a > own => older += 1,
                    _ => same += 1,
                }
            }
        }
    }
    let share = (older + 1) as f32 / (older + same + 1) as f32;
    if random() < share * share * if own == 0 { 0.75 } else { 1.0 }
        && let Some(next) = gourd_data::oxidized(info(st).block)
    {
        replace_kind(s, dim, p, st, next);
    }
}
/// Someone stands at `pos`, after falling `fell` blocks: farmland gets trampled, redstone ore glows.
pub fn stepped_on(s: &mut Server, id: EntityId, dim: Dim, pos: crate::entity::Vec3, fell: f64) {
    let p = crate::entity::block_pos([pos[0], pos[1] - 0.2, pos[2]]);
    let st = s.block(dim, p);
    if fell > 0.5 {
        grow::trample(s, id, dim, p, fell);
    }
    usage::light_ore(s, dim, p, st);
}
/// Swaps a block for a related one, keeping its properties and block entity.
pub fn replace_kind(s: &mut Server, dim: Dim, p: BlockPos, old: State, to: u16) {
    let kept = s.world_mut(dim).chunk_at_mut(p).and_then(|c| c.block_entities.remove(&p));
    s.set_block(dim, p, with_properties_of(gourd_data::block(to).default, old));
    if let Some(e) = kept
        && let Some(c) = s.world_mut(dim).chunk_at_mut(p)
    {
        c.block_entities.insert(p, e);
    }
}
