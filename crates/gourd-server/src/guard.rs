//! What a client may do: how it moves and how much it says. The game itself trusts nobody.
use crate::entity::{Body, Entity, EntityId, Kind, Vec3};
use crate::physics::{block_boxes, body_box, clip, overlaps};
use crate::player::{GameMode, Player};
use crate::server::Server;
use crate::stats::attribute;
use crate::world::World;
use gourd_data::{Aabb, attribute as attr, block, effect, entity, flag, info};
use gourd_protocol::Text;
use std::time::Instant;

/// Ticks someone may hang in the air.
const MAX_FLOAT: u32 = 80;
/// Farthest a client may move something in one of its ticks, in blocks: walking, falling and riding, or gliding.
const MAX_STEP: (f64, f64) = (10.0, 17.4);
/// The fastest fall, in blocks per tick.
const FALL: f64 = 3.95;
/// Nobody fits through a gap lower than this, not even crawling.
const LOWEST: f64 = 0.6;
/// How far a movement may end from where the server thinks it does.
const SLACK: f64 = 0.25;

/// Counts up with every message and down with every tick.
#[derive(Default)]
pub struct Throttle(u32);
impl Throttle {
    /// What one message costs in ticks.
    const COST: u32 = 20;
    /// Counts a message. False if there were too many.
    pub fn allow(&mut self, limit: u32) -> bool {
        if self.0 >= limit {
            return false;
        }
        self.0 += Self::COST;
        true
    }
    fn tick(&mut self) {
        self.0 = self.0.saturating_sub(1);
    }
}

pub struct Guard {
    /// Where the player, or what it steers, was at the end of the last tick, and movements since then.
    start: Vec3,
    steps: u32,
    since: Instant,
    /// Speed the server gave the player, which wears off.
    pushed: f64,
    /// The last movement ended in the air without falling.
    floats: bool,
    afloat: u32,
    riding: Option<EntityId>,
    pub chat: Throttle,
    pub commands: Throttle,
    pub drops: Throttle,
    /// The latest question for completions: number and text. Only one is answered per tick.
    pub question: Option<(i32, String)>,
}
impl Default for Guard {
    fn default() -> Self {
        Self {
            start: [0.0; 3],
            steps: 0,
            since: Instant::now(),
            pushed: 0.0,
            floats: false,
            afloat: 0,
            riding: None,
            chat: Throttle::default(),
            commands: Throttle::default(),
            drops: Throttle::default(),
            question: None,
        }
    }
}
impl Guard {
    /// The server put the player, or what it steers, somewhere else.
    pub fn moved_to(&mut self, pos: Vec3) {
        self.start = pos;
        self.steps = 0;
        self.floats = false;
    }
    /// Counts a movement and says whether it is slow enough. `top` is the farthest for one tick.
    fn slow_enough(&mut self, to: Vec3, top: f64) -> bool {
        self.steps += 1;
        // several arrive at once if either side was held up, but never more than there was time for
        let ticks = (self.since.elapsed().as_millis() / 50).min(1200) as u32 + 2;
        let steps = self.steps.min(ticks.max(5)) as f64;
        let square: f64 = (0..3).map(|i| (to[i] - self.start[i]).powi(2)).sum();
        // while the server hangs somebody may fall for as long
        square <= (top * top * steps).max((FALL * ticks as f64).powi(2)) + self.pushed * self.pushed
    }
}

/// Would this movement end in blocks, or go through some if `path` counts? `height` is that of the lowest pose.
fn through_blocks(w: &World, b: &Body, to: Vec3, height: f64, step: f64, path: bool) -> bool {
    const SKIN: f64 = 1e-5;
    let half = b.ty().width * b.scale / 2.0 - SKIN;
    let at = |p: Vec3| Aabb { min: [p[0] - half, p[1] + SKIN, p[2] - half], max: [p[0] + half, p[1] + height - SKIN, p[2] + half] };
    let (old, new) = (at(b.pos), at(to));
    let d: Vec3 = std::array::from_fn(|i| to[i] - b.pos[i]);
    let mut area = Aabb { min: std::array::from_fn(|i| old.min[i].min(new.min[i])), max: std::array::from_fn(|i| old.max[i].max(new.max[i])) };
    area.max[1] += step;
    if odd_blocks(w, &area) {
        return false;
    }
    let boxes = block_boxes(w, area);
    if boxes.iter().any(|o| overlaps(o, &new) && !overlaps(o, &old)) {
        return true;
    }
    // whoever is stuck may get out
    if boxes.iter().any(|o| overlaps(o, &old)) {
        return false;
    }
    if !path {
        return false;
    }
    // the client only tells where it ended up, so any way there is fine
    let arrives = |lift: f64, order: [usize; 3]| {
        let mut b = old;
        let up = clip(&boxes, &mut b, 1, lift);
        for axis in order {
            clip(&boxes, &mut b, axis, if axis == 1 { d[1] - up } else { d[axis] });
        }
        (0..3).all(|i| (b.min[i] - new.min[i]).abs() <= if i == 1 { 2.0 * SLACK } else { SLACK })
    };
    let orders = [[1, 0, 2], [1, 2, 0], [0, 2, 1], [2, 0, 1], [0, 1, 2], [2, 1, 0]];
    !orders.into_iter().any(|o| arrives(0.0, o)) && !(step > 0.0 && orders[2..4].iter().any(|o| arrives(step, *o)))
}
/// Blocks whose shape depends on who touches them, when, or where exactly they are: the client knows better.
fn odd_blocks(w: &World, a: &Aabb) -> bool {
    use block::*;
    let (lo, hi) = (a.min.map(|c| c.floor() as i32), a.max.map(|c| c.floor() as i32));
    (lo[0] - 1..=hi[0] + 1).any(|x| {
        (lo[2] - 1..=hi[2] + 1).any(|z| {
            let Some(c) = w.chunk_at((x, 0, z)) else { return false };
            (lo[1] - 1..=hi[1])
                .any(|y| matches!(info(c.get(x, y, z)).block, MOVING_PISTON | SCAFFOLDING | BAMBOO | POINTED_DRIPSTONE | POWDER_SNOW | BIG_DRIPLEAF))
        })
    })
}
/// Is there nothing that could hold a body up at `pos`?
fn in_the_air(w: &World, b: &Body, pos: Vec3) -> bool {
    let a = body_box(b);
    let d: Vec3 = std::array::from_fn(|i| pos[i] - b.pos[i]);
    let a = Aabb { min: std::array::from_fn(|i| a.min[i] + d[i]), max: std::array::from_fn(|i| a.max[i] + d[i]) };
    let (lo, hi) = (a.min.map(|c| c - 0.0625), a.max.map(|c| c + 0.0625));
    let (lo, hi) = ([lo[0], lo[1] - 0.55, lo[2]].map(|c| c.floor() as i32), hi.map(|c| c.floor() as i32));
    let clear = (lo[0]..=hi[0])
        .all(|x| (lo[2]..=hi[2]).all(|z| w.chunk_at((x, 0, z)).is_some_and(|c| (lo[1]..=hi[1]).all(|y| info(c.get(x, y, z)).is(flag::AIR)))));
    let under = Aabb { min: [a.min[0], a.min[1] - 0.6, a.min[2]], max: a.max };
    let firm = |e: &Entity| matches!(e.kind, Kind::Vehicle(_)) || matches!(e.body.kind, entity::SHULKER | entity::HAPPY_GHAST);
    clear && !w.entities.values().any(|e| e.body.id != b.id && firm(e) && overlaps(&body_box(&e.body), &under))
}

fn may_float(p: &Player) -> bool {
    p.may_fly() || p.vitals.gliding.is_some() || p.vitals.spin > 0 || crate::effects::has(&p.body, effect::LEVITATION)
}

/// Checks a movement of a player to `to`. False if it must not happen.
pub fn player_moves(s: &mut Server, id: EntityId, to: Vec3) -> bool {
    let Some(p) = s.players.get_mut(&id) else { return false };
    let top = if p.vitals.gliding.is_some() { MAX_STEP.1 } else { MAX_STEP.0 };
    let top = top * p.fly_speed.max(p.walk_speed).max(1.0) as f64;
    let checked = s.rules.player_movement_check && (p.vitals.gliding.is_none() || s.rules.elytra_movement_check);
    if !p.guard.slow_enough(to, top) && checked {
        let d: Vec3 = std::array::from_fn(|i| to[i] - p.guard.start[i]);
        tracing::warn!("{} moved too quickly: {:.1} {:.1} {:.1} in {} steps", p.profile.name, d[0], d[1], d[2], p.guard.steps);
        return false;
    }
    let p = &s.players[&id];
    let w = s.world(p.body.dim);
    if p.gamemode != GameMode::Spectator && to != p.body.pos {
        let step = attribute(&p.body, attr::STEP_HEIGHT).clamp(0.0, 10.0);
        if through_blocks(w, &p.body, to, LOWEST * p.body.scale, step, !p.creative()) {
            tracing::debug!("{} moved into a block", p.profile.name);
            return false;
        }
    }
    let rises = to[1] - p.body.pos[1] >= -0.03125;
    let floats = rises && !s.config.allow_flight && !may_float(p) && in_the_air(w, &p.body, to);
    if let Some(p) = s.players.get_mut(&id) {
        p.guard.floats = floats;
    }
    true
}

/// The same for a boat or animal steered by a player.
pub fn vehicle_moves(s: &mut Server, player: EntityId, vehicle: EntityId, to: Vec3) -> bool {
    let Some(p) = s.players.get_mut(&player) else { return false };
    if p.guard.slow_enough(to, MAX_STEP.0) {
        let p = &s.players[&player];
        let Some(b) = s.body(vehicle) else { return false };
        let w = s.world(b.dim);
        let (living, height) = (crate::survival::is_living(s, vehicle), b.ty().height * b.scale);
        // young and lying animals are lower than the server thinks
        let height = if living { height.min(1.0) } else { height };
        let step = if living { attribute(b, attr::STEP_HEIGHT).clamp(0.0, 10.0) } else { 0.0 };
        if !through_blocks(w, b, to, height, step, true) {
            let free = s.config.allow_flight || may_float(p) || b.kind == entity::HAPPY_GHAST || b.marked(crate::entity::mark::NO_GRAVITY);
            let floats = !free && to[1] - b.pos[1] >= -0.03125 && in_the_air(w, b, to);
            if let Some(p) = s.players.get_mut(&player) {
                p.guard.floats = floats;
            }
            return true;
        }
    }
    false
}

/// Starts the next tick for everybody, answers completions and removes those who fly without being able to.
pub fn tick(s: &mut Server) {
    let ids: Vec<EntityId> = s.players.keys().copied().collect();
    for id in ids {
        let Some(p) = s.players.get(&id) else { continue };
        let steered = p.body.vehicle.and_then(|v| s.body(v)).map(|v| v.pos);
        let gravity = attribute(&p.body, attr::GRAVITY);
        let Some(p) = s.players.get_mut(&id) else { continue };
        let g = &mut p.guard;
        (g.start, g.steps, g.since) = (steered.unwrap_or(p.body.pos), 0, Instant::now());
        g.pushed = if p.body.push { p.body.vel.iter().map(|v| v * v).sum::<f64>().sqrt() } else { g.pushed * 0.98 };
        [&mut g.chat, &mut g.commands, &mut g.drops].into_iter().for_each(Throttle::tick);
        // passengers send no movements that could end it
        g.floats &= g.riding == p.body.vehicle;
        g.riding = p.body.vehicle;
        g.floats &= !p.dead && !p.credits && p.vitals.sleeping.is_none() && p.teleport.is_none();
        g.afloat = if g.floats { g.afloat + 1 } else { 0 };
        let most = if gravity < 1e-5 { f64::INFINITY } else { MAX_FLOAT as f64 * (0.08 / gravity).max(1.0) };
        let flies = g.afloat as f64 > most;
        if let Some((n, text)) = g.question.take() {
            crate::commands::suggest(s, id, n, &text);
        }
        if flies {
            s.kick(id, Text::translate("multiplayer.disconnect.flying", []));
        }
    }
}

/// How long it takes until somebody who writes too much is thrown out, in ticks.
pub const TALK_LIMIT: u32 = 200;
/// The same for things thrown out of the creative inventory, which are only ignored.
pub const DROP_LIMIT: u32 = 1480;

/// Characters that would break lines in the log or colour messages can't be typed.
pub fn typeable(text: &str) -> bool {
    text.chars().all(|c| c >= ' ' && c != '\u{7f}' && c != '§')
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::state;
    use gourd_world::{Chunk, Dim};

    fn world() -> World {
        let mut w = World::new(Dim::Overworld);
        w.chunks.insert((0, 0), Chunk::new(Dim::Overworld, (0, 0)));
        for x in 0..16 {
            for z in 0..16 {
                w.set_raw((x, 0, z), state::STONE);
            }
        }
        w
    }
    fn blocked(w: &World, from: Vec3, to: Vec3) -> bool {
        through_blocks(w, &Body::new(entity::PLAYER, Dim::Overworld, from), to, LOWEST, 0.6, true)
    }
    #[test]
    fn walls_stop_and_steps_do_not() {
        let mut w = world();
        let from = [5.5, 1.0, 5.5];
        assert!(!blocked(&w, from, [6.5, 1.0, 5.7]) && !blocked(&w, from, [5.5, 2.2, 5.5]));
        // into the ground, and through it into a cave
        assert!(blocked(&w, from, [5.5, 0.5, 5.5]) && blocked(&w, from, [5.5, -3.0, 5.5]));
        for y in 1..4 {
            for z in 0..16 {
                w.set_raw((7, y, z), state::STONE);
            }
        }
        assert!(blocked(&w, from, [7.5, 1.0, 5.5]) && blocked(&w, from, [8.5, 1.0, 5.5]) && !blocked(&w, from, [6.7, 1.0, 5.5]));
        // onto a slab, over it, and off a ledge
        w.set_raw((5, 1, 6), state::STONE_SLAB);
        assert!(!blocked(&w, from, [5.5, 1.5, 6.0]));
        assert!(!blocked(&w, [5.5, 1.0, 5.5], [5.5, 1.0, 7.5]));
        w.set_raw((5, 1, 5), state::STONE);
        assert!(!blocked(&w, [5.5, 2.0, 5.5], [4.4, 1.2, 5.5]));
        // stuck in a block: out is fine, into another is not
        assert!(!blocked(&w, [5.5, 1.0, 5.5], [5.5, 1.0, 4.5]) && blocked(&w, [6.5, 1.0, 5.5], [7.5, 1.0, 5.5]));
    }
    #[test]
    fn speed_depends_on_steps() {
        let mut g = Guard::default();
        assert!(g.slow_enough([9.0, 0.0, 0.0], 10.0) && !g.slow_enough([15.0, 0.0, 0.0], 10.0));
        for _ in 0..50 {
            g.slow_enough([0.0; 3], 10.0);
        }
        assert!(!g.slow_enough([30.0, 0.0, 0.0], 10.0));
    }
    #[test]
    fn talking_too_much() {
        let mut t = Throttle::default();
        assert_eq!((0..50).filter(|_| t.allow(TALK_LIMIT)).count(), 10);
        t.tick();
        assert!(t.allow(TALK_LIMIT));
    }
}
