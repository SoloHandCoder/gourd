//! Pistons. Clients get a block event and animate on their own; the server moves the blocks as `moving_piston`
//! for two ticks, pushes entities along, and then puts the real blocks down.
use super::signal::{DOWN, Kind, UP, facts, opposite, signal};
use super::{around, block_event, queue, removed, schedule, set};
use crate::blocks::{FACE_NAMES, center, offset};
use crate::entity::{EntityId, Vec3};
use crate::physics::{body_box, overlaps};
use crate::server::Server;
use crate::world::World;
use gourd_data::{Aabb, State, block, block_entity, block_of, flag, info, prop, prop_on, shape, sound, state, with};
use gourd_protocol::{Nbt, compound};
use gourd_world::{BlockEntity, BlockPos, Dim};

/// Most blocks a piston can move.
const MAX_PUSH: usize = 12;

// events sent to clients
const EXTEND: u8 = 0;
const RETRACT: u8 = 1;
/// Retract while the block in front is still on its way out: a sticky piston leaves it there.
const DROP: u8 = 2;

/// A block on its way, stored at its destination.
#[derive(Clone, Debug)]
pub struct Moving {
    /// What is moving.
    state: State,
    /// Where the piston points.
    dir: usize,
    extending: bool,
    /// This is the piston itself: its head when extending, its base when retracting.
    source: bool,
    progress: f64,
    last_progress: f64,
    ticked: u64,
    /// Creation order; blocks tick and land in that order.
    seq: u64,
}
impl Moving {
    /// Direction of the movement.
    fn heading(&self) -> usize {
        if self.extending { self.dir } else { opposite(self.dir) }
    }
    /// Offset from the destination at a given progress.
    fn shift(&self, progress: f64) -> Vec3 {
        direction(self.dir).map(|c| c * if self.extending { progress - 1.0 } else { 1.0 - progress })
    }
    fn head(&self, short: bool) -> State {
        let kind = if info(self.state).block == block::STICKY_PISTON { "sticky" } else { "normal" };
        let s = with(with(state::PISTON_HEAD, "facing", FACE_NAMES[self.dir]), "type", kind);
        set(s, "short", short)
    }
    fn save(&self) -> Nbt {
        let name = format!("minecraft:{}", block_of(self.state).name);
        let props = block_of(self.state).props.iter().map(|p| (p.name.to_owned(), Nbt::from(prop(self.state, p.name).unwrap_or(""))));
        let mut moved = compound! { "Name" => name };
        if !block_of(self.state).props.is_empty() {
            moved.set("Properties", Nbt::Compound(props.collect()));
        }
        compound! {
            "blockState" => moved, "facing" => self.dir as i32, "progress" => self.last_progress as f32,
            "extending" => self.extending, "source" => self.source,
        }
    }
    pub fn load(n: &Nbt) -> Option<Moving> {
        let moved = n.get("blockState")?;
        let mut state = gourd_data::block_by_name(moved.str("Name")?)?.default;
        if let Some(Nbt::Compound(props)) = moved.get("Properties") {
            state = props.iter().fold(state, |s, (k, v)| with(s, k, v.as_str().unwrap_or("")));
        }
        let progress = n.f64("progress").unwrap_or(0.0);
        let on = |k: &str| n.i64(k).unwrap_or(0) != 0;
        let dir = n.i64("facing").unwrap_or(0).clamp(0, 5) as usize;
        Some(Moving { state, dir, extending: on("extending"), source: on("source"), progress, last_progress: progress, ticked: 0, seq: 0 })
    }
}
fn direction(d: usize) -> Vec3 {
    let f = crate::blocks::FACES[d];
    [f.0 as f64, f.1 as f64, f.2 as f64]
}
fn moved(b: &Aabb, by: Vec3) -> Aabb {
    Aabb { min: std::array::from_fn(|i| b.min[i] + by[i]), max: std::array::from_fn(|i| b.max[i] + by[i]) }
}
fn corner(p: BlockPos) -> Vec3 {
    [p.0 as f64, p.1 as f64, p.2 as f64]
}

/// Is `base` the extended piston this head belongs to?
pub fn fits(head: State, base: State) -> bool {
    let want = if prop(head, "type") == Some("sticky") { block::STICKY_PISTON } else { block::PISTON };
    info(base).block == want && prop_on(base, "extended") && facts(base).facing == facts(head).facing
}

/// Pistons are also powered through the block above them (quasi-connectivity).
fn is_powered(w: &World, p: BlockPos, facing: usize) -> bool {
    let above = offset(p, UP);
    (0..6).any(|d| d != facing && signal(w, offset(p, d), d) > 0)
        || signal(w, p, DOWN) > 0
        || (0..6).any(|d| d != DOWN && signal(w, offset(above, d), d) > 0)
}

/// Extends or retracts if the power asks for it.
pub fn check(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let dir = facts(st).facing as usize;
    let w = s.world(dim);
    match (is_powered(w, p, dir), prop_on(st, "extended")) {
        (true, false) => {
            if resolve(w, p, dir, true).is_some() {
                block_event(s, dim, p, EXTEND, dir as u8);
            }
        }
        (false, true) => {
            let r = &w.redstone;
            let front = r.moving.get(&offset(offset(p, dir), dir));
            let leaving = front.is_some_and(|m| m.dir == dir && m.extending && (m.progress < 0.5 || m.ticked == s.game_time || r.handling));
            block_event(s, dim, p, if leaving { DROP } else { RETRACT }, dir as u8);
        }
        _ => {}
    }
}
/// Runs a queued event. False if it no longer applies, so clients shouldn't see it.
pub fn act(s: &mut Server, dim: Dim, p: BlockPos, st: State, event: u8, param: u8) -> bool {
    let dir = facts(st).facing as usize;
    let sticky = info(st).block == block::STICKY_PISTON;
    let extended = set(st, "extended", true);
    let on = is_powered(s.world(dim), p, dir);
    let arm = offset(p, dir);
    if event == EXTEND {
        if !on || !move_blocks(s, dim, p, dir, true, sticky) {
            return false;
        }
        s.set_block(dim, p, extended);
        s.sound(dim, center(p), sound::BLOCK_PISTON_EXTEND, 4, 0.5, rand::random::<f32>() * 0.25 + 0.6, None);
        return true;
    }
    if on {
        super::quiet(s, dim, p, extended);
        return false;
    }
    if s.world(dim).redstone.moving.contains_key(&arm) {
        finish(s, dim, arm);
    }
    let base = with(block_of(st).default, "facing", FACE_NAMES[param as usize % 6]);
    let shell = moving_state(dir, sticky);
    put(s, dim, p, shell);
    start(s, dim, p, base, dir, false, true);
    around(s, dim, p, block::MOVING_PISTON, None);
    let mut pulled = false;
    if sticky {
        let two = offset(arm, dir);
        let w = s.world(dim);
        if w.redstone.moving.get(&two).is_some_and(|m| m.dir == dir && m.extending) {
            finish(s, dim, two);
        } else {
            let front = w.get(two);
            let pullable = block_of(front).push == "push_pull" || facts(front).kind == Kind::Piston;
            if event == RETRACT && !info(front).is(flag::AIR) && pullable && pushable(w, front, two, opposite(dir), false, dir) {
                move_blocks(s, dim, p, dir, false, sticky);
                pulled = true;
            }
        }
    }
    if !pulled {
        s.set_block(dim, arm, 0);
    }
    s.sound(dim, center(p), sound::BLOCK_PISTON_CONTRACT, 4, 0.5, rand::random::<f32>() * 0.15 + 0.6, None);
    true
}

fn moving_state(dir: usize, sticky: bool) -> State {
    with(with(state::MOVING_PISTON, "facing", FACE_NAMES[dir]), "type", if sticky { "sticky" } else { "normal" })
}
/// Changes a block while the move is in progress: no power updates yet.
fn put(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    s.world_mut(dim).redstone.silent = true;
    s.set_block(dim, p, st);
    s.world_mut(dim).redstone.silent = false;
}
fn start(s: &mut Server, dim: Dim, p: BlockPos, state: State, dir: usize, extending: bool, source: bool) {
    let w = s.world_mut(dim);
    let seq = w.redstone.moving.values().map(|m| m.seq + 1).max().unwrap_or(0);
    let m = Moving { state, dir, extending, source, progress: 0.0, last_progress: 0.0, ticked: 0, seq };
    if let Some(c) = w.chunk_at_mut(p) {
        c.block_entities.insert(p, BlockEntity { kind: block_entity::PISTON, items: vec![], nbt: m.save() });
    }
    w.redstone.moving.insert(p, m);
}

// ---- which blocks move ----

fn pushable(w: &World, st: State, p: BlockPos, dir: usize, may_break: bool, from: usize) -> bool {
    if !w.in_height(p.1) || !w.loaded(p) {
        return false;
    }
    if info(st).is(flag::AIR) {
        return true;
    }
    if !w.in_height(offset(p, dir).1) {
        return false;
    }
    let b = block_of(st);
    if facts(st).kind == Kind::Piston {
        if prop_on(st, "extended") {
            return false;
        }
    } else {
        if b.hardness == -1.0 {
            return false;
        }
        match b.push {
            "immoveable" => return false,
            "popped" => return may_break,
            "push" => return dir == from,
            _ => {}
        }
    }
    !info(st).is(flag::BLOCK_ENTITY)
}
fn is_sticky(st: State) -> bool {
    matches!(info(st).block, block::SLIME_BLOCK | block::HONEY_BLOCK)
}
fn sticks(a: State, b: State) -> bool {
    (is_sticky(a) || is_sticky(b)) && !(is_sticky(a) && is_sticky(b) && info(a).block != info(b).block)
}

struct Plan<'a> {
    w: &'a World,
    piston: BlockPos,
    /// Direction of the movement.
    dir: usize,
    push: Vec<BlockPos>,
    destroy: Vec<BlockPos>,
}
/// Works out what moves and what breaks, or `None` if something is in the way.
fn resolve(w: &World, piston: BlockPos, facing: usize, extending: bool) -> Option<Plan<'_>> {
    let front = offset(piston, facing);
    let (dir, first) = if extending { (facing, front) } else { (opposite(facing), offset(front, facing)) };
    let mut plan = Plan { w, piston, dir, push: vec![], destroy: vec![] };
    let st = w.get(first);
    if !pushable(w, st, first, dir, false, facing) {
        if extending && block_of(st).push == "popped" && w.loaded(first) {
            plan.destroy.push(first);
            return Some(plan);
        }
        return None;
    }
    plan.add_line(first, dir)?;
    let mut i = 0;
    while let Some(&p) = plan.push.get(i) {
        plan.add_branches(p)?;
        i += 1;
    }
    Some(plan)
}
impl Plan<'_> {
    /// Adds a block, what sticks to its back, and everything in front of it.
    fn add_line(&mut self, first: BlockPos, from: usize) -> Option<()> {
        let w = self.w;
        let mut st = w.get(first);
        if info(st).is(flag::AIR) || !pushable(w, st, first, self.dir, false, from) || first == self.piston || self.push.contains(&first) {
            return Some(());
        }
        let back = opposite(self.dir);
        let mut line = vec![first];
        if self.push.len() + 1 > MAX_PUSH {
            return None;
        }
        while is_sticky(st) {
            let p = offset(line[line.len() - 1], back);
            let next = w.get(p);
            if info(next).is(flag::AIR) || !sticks(st, next) || !pushable(w, next, p, self.dir, false, back) || p == self.piston {
                break;
            }
            line.push(p);
            st = next;
            if self.push.len() + line.len() > MAX_PUSH {
                return None;
            }
        }
        let mut added = line.len();
        self.push.extend(line.into_iter().rev());
        let mut p = first;
        loop {
            p = offset(p, self.dir);
            if let Some(hit) = self.push.iter().position(|q| *q == p) {
                // ran into blocks that move already: they have to come after this line
                let len = self.push.len();
                self.push[hit..].rotate_right(added);
                debug_assert_eq!(len, self.push.len());
                for i in 0..=hit + added {
                    let q = self.push[i];
                    self.add_branches(q)?;
                }
                return Some(());
            }
            let st = w.get(p);
            if info(st).is(flag::AIR) && w.in_height(p.1) && w.loaded(p) {
                return Some(());
            }
            if !pushable(w, st, p, self.dir, true, self.dir) || p == self.piston {
                return None;
            }
            if block_of(st).push == "popped" {
                self.destroy.push(p);
                return Some(());
            }
            if self.push.len() >= MAX_PUSH {
                return None;
            }
            self.push.push(p);
            added += 1;
        }
    }
    /// What sticks to the sides of slime and honey.
    fn add_branches(&mut self, p: BlockPos) -> Option<()> {
        let st = self.w.get(p);
        if is_sticky(st) {
            let ahead = self.dir >> 1;
            for d in (0..6).filter(|d| d >> 1 != ahead) {
                let q = offset(p, d);
                if sticks(self.w.get(q), st) {
                    self.add_line(q, d)?;
                }
            }
        }
        Some(())
    }
}

fn move_blocks(s: &mut Server, dim: Dim, p: BlockPos, facing: usize, extending: bool, sticky: bool) -> bool {
    let arm = offset(p, facing);
    if !extending && facts(s.block(dim, arm)).kind == Kind::PistonHead {
        put(s, dim, arm, 0);
    }
    let Some(plan) = resolve(s.world(dim), p, facing, extending) else { return false };
    let (push, destroy, dir) = (plan.push, plan.destroy, plan.dir);
    let states: Vec<State> = push.iter().map(|q| s.block(dim, *q)).collect();
    let mut broken = vec![];
    for &q in destroy.iter().rev() {
        let st = s.block(dim, q);
        crate::loot::drop_block(s, dim, q, st);
        put(s, dim, q, 0);
        broken.push((q, st));
    }
    let mut left = push.clone();
    for (&q, &st) in push.iter().zip(&states).rev() {
        let to = offset(q, dir);
        left.retain(|l| *l != to);
        put(s, dim, to, moving_state(facing, false));
        start(s, dim, to, st, facing, extending, false);
    }
    if extending {
        left.retain(|l| *l != arm);
        let shell = moving_state(facing, sticky);
        let head = with(with(state::PISTON_HEAD, "facing", FACE_NAMES[facing]), "type", if sticky { "sticky" } else { "normal" });
        put(s, dim, arm, shell);
        start(s, dim, arm, head, facing, true, true);
    }
    for q in left {
        put(s, dim, q, 0);
    }
    // everything is in place, now tell the neighbours
    for (q, st) in broken {
        removed(s, dim, q, st);
        around(s, dim, q, info(st).block, None);
    }
    for (q, st) in push.iter().zip(&states).rev() {
        around(s, dim, *q, info(*st).block, None);
    }
    if extending {
        around(s, dim, arm, block::PISTON_HEAD, None);
    }
    true
}

// ---- blocks on their way ----

/// Ends a movement early, because the piston changed its mind.
fn finish(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(m) = s.world_mut(dim).redstone.moving.remove(&p) else { return };
    if m.last_progress < 1.0 {
        land(s, dim, p, if m.source { 0 } else { m.state });
    }
}
fn land(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if facts(s.block(dim, p)).kind != Kind::MovingPiston {
        return;
    }
    let st = set(st, "waterlogged", false);
    s.set_block(dim, p, st);
    let now = s.block(dim, p);
    if facts(now).kind == Kind::Observer && facts(now).power == 0 {
        schedule(s, dim, p, 2, 0); // having moved counts as a change
    }
    queue(s, dim, vec![p], info(st).block);
}

pub fn tick(s: &mut Server, dim: Dim) {
    if s.world(dim).redstone.moving.is_empty() {
        return;
    }
    let mut all: Vec<(u64, BlockPos)> = s.world(dim).redstone.moving.iter().map(|(p, m)| (m.seq, *p)).collect();
    all.sort_unstable();
    for (_, p) in all {
        let now = s.game_time;
        let w = s.world_mut(dim);
        if !w.loaded(p) {
            w.redstone.moving.remove(&p); // saved with its chunk
            continue;
        }
        let Some(m) = w.redstone.moving.get_mut(&p) else { continue };
        m.ticked = now;
        m.last_progress = m.progress;
        if m.last_progress >= 1.0 {
            let st = m.state;
            w.redstone.moving.remove(&p);
            land(s, dim, p, st);
            continue;
        }
        let m = m.clone();
        push_entities(s, dim, p, &m);
        let w = s.world_mut(dim);
        let Some(m) = w.redstone.moving.get_mut(&p) else { continue };
        m.progress = (m.progress + 0.5).min(1.0);
        let progress = m.last_progress as f32;
        if let Some(b) = w.chunk_at_mut(p).and_then(|c| c.block_entities.get_mut(&p)) {
            b.nbt.set("progress", progress);
        }
    }
}

/// `b` and the space it sweeps through when moving by `d` along `dir`.
fn swept(b: Aabb, dir: usize, d: f64) -> Aabb {
    let by = direction(dir).map(|c| c * d);
    Aabb { min: std::array::from_fn(|i| b.min[i] + by[i].min(0.0)), max: std::array::from_fn(|i| b.max[i] + by[i].max(0.0)) }
}
/// How far `b` has to move along `dir` to be out of `a`.
fn way_out(a: &Aabb, dir: usize, b: &Aabb) -> f64 {
    let i = axis(dir);
    if direction(dir)[i] > 0.0 { a.max[i] - b.min[i] } else { b.max[i] - a.min[i] }
}
fn axis(dir: usize) -> usize {
    [1, 2, 0][dir >> 1]
}

/// Pushes entities out of the way of a moving block. Players are left to their own client, which does the same.
fn push_entities(s: &mut Server, dim: Dim, p: BlockPos, m: &Moving) {
    const STEP: f64 = 0.5;
    let dir = m.heading();
    let st = if !m.extending && m.source { m.head(m.progress > 0.25) } else { m.state };
    let at: Vec3 = std::array::from_fn(|i| corner(p)[i] + m.shift(m.progress)[i]);
    let boxes: Vec<Aabb> = shape(info(st).collision).iter().map(|b| moved(b, at)).collect();
    let Some(top) = boxes.iter().map(|b| b.max[1]).reduce(f64::max) else { return };
    let paths: Vec<Aabb> = boxes.iter().map(|b| swept(*b, dir, STEP)).collect();
    let carries = info(m.state).block == block::HONEY_BLOCK && dir > UP;
    let on_top = Aabb { min: [at[0], top, at[2]], max: [at[0] + 1.0, top + 0.5, at[2] + 1.0] };
    let mut pushes: Vec<(EntityId, f64)> = vec![];
    let bounce = info(m.state).block == block::SLIME_BLOCK;
    for (id, e) in &mut s.world_mut(dim).entities {
        let b = body_box(&e.body);
        if e.removed || e.body.vehicle.is_some() {
            continue;
        }
        let d = paths.iter().filter(|a| overlaps(a, &b)).map(|a| way_out(a, dir, &b)).fold(0.0, f64::max);
        if d > 0.0 {
            if bounce {
                e.body.vel[axis(dir)] = direction(dir)[axis(dir)];
            }
            pushes.push((*id, d.min(STEP) + 0.01));
        } else if carries && e.body.on_ground && overlaps(&Aabb { min: [on_top.min[0], top - 0.01, on_top.min[2]], ..on_top }, &b) {
            pushes.push((*id, STEP));
        }
    }
    for (id, d) in pushes {
        push(s.world_mut(dim), id, dir, d);
        if !m.extending && m.source {
            push_out_of_base(s.world_mut(dim), p, id, dir, STEP);
        }
    }
}
/// Moves an entity without touching its own motion.
fn push(w: &mut World, id: EntityId, dir: usize, d: f64) {
    let Some(mut e) = w.entities.remove(&id) else { return };
    let (vel, ground, fallen) = (e.body.vel, e.body.on_ground, e.body.fall_distance);
    e.body.vel = direction(dir).map(|c| c * d);
    w.redstone.pushing = Some(dir);
    crate::physics::move_body(w, &mut e.body, 0.0);
    w.redstone.pushing = None;
    (e.body.vel, e.body.on_ground, e.body.fall_distance) = (vel, ground || dir == UP, fallen);
    w.entities.insert(id, e);
}
/// The retracting head must not drag entities into the piston.
fn push_out_of_base(w: &mut World, p: BlockPos, id: EntityId, dir: usize, step: f64) {
    let Some(e) = w.entities.get(&id) else { return };
    let (b, min) = (body_box(&e.body), corner(p));
    let base = Aabb { min, max: min.map(|c| c + 1.0) };
    if overlaps(&b, &base) {
        let d = way_out(&base, opposite(dir), &b) + 0.01;
        if d <= 1.0 {
            push(w, id, opposite(dir), d.min(step) + 0.01);
        }
    }
}

/// Collision boxes of the block moving to `p`, in world coordinates. Used by `physics`.
pub fn boxes(w: &World, p: BlockPos) -> Vec<Aabb> {
    let Some(m) = w.redstone.moving.get(&p) else { return vec![] };
    let local = |st: State, by: Vec3| {
        shape(info(st).collision).iter().map(move |b| moved(b, std::array::from_fn(|i| corner(p)[i] + by[i]))).collect::<Vec<_>>()
    };
    // a retracting piston's base stands still
    let mut out = if !m.extending && m.source { local(set(m.state, "extended", true), [0.0; 3]) } else { vec![] };
    if m.progress >= 1.0 || w.redstone.pushing != Some(m.heading()) {
        let st = if m.source { m.head(m.extending != (1.0 - m.progress < 0.25)) } else { m.state };
        out.extend(local(st, m.shift(m.progress)));
    }
    out
}
