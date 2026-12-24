//! The ender dragon: how it flies, what it does, and its many hitboxes.
//!
//! It flies backwards from the point of view of its angles: with a yaw of 0 it moves towards negative z.
use super::breath::{Cloud, breathe};
use super::{crystal, fight, grow, nearest_player, top, victims};
use crate::blocks::roll;
use crate::entity::{Body, Entity, EntityId, Vec3, distance};
use crate::physics::{length, normalize, overlaps};
use crate::server::Server;
use crate::survival::{Cause, health, hurt, set_health};
use gourd_data::{Aabb, block_in_tag, damage_type, entity, metadata as md};
use gourd_protocol::Nbt;
use gourd_world::{BlockPos, Dim};
use std::collections::VecDeque;

/// Width and height of head, neck, body, three pieces of tail and both wings. Clients count their entity ids on from the
/// dragon's own.
const PARTS: [(f64, f64); 8] = [(1.0, 1.0), (3.0, 3.0), (5.0, 3.0), (2.0, 2.0), (2.0, 2.0), (2.0, 2.0), (4.0, 2.0), (4.0, 2.0)];
const HEAD: usize = 0;
const NECK: usize = 1;
const BODY: usize = 2;
/// Entity ids a dragon takes up.
pub const IDS: i32 = 9;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    /// Circles around the pillars.
    #[default]
    Holding,
    /// Follows someone to throw a fireball.
    Strafing,
    Approaching,
    Landing,
    TakingOff,
    /// Sits on the exit portal: breathes, looks around, roars.
    Flaming,
    Scanning,
    Roaring,
    Charging,
    Dying,
    Hovering,
}
const PHASES: [Phase; 11] = [
    Phase::Holding,
    Phase::Strafing,
    Phase::Approaching,
    Phase::Landing,
    Phase::TakingOff,
    Phase::Flaming,
    Phase::Scanning,
    Phase::Roaring,
    Phase::Charging,
    Phase::Dying,
    Phase::Hovering,
];
impl Phase {
    fn sits(self) -> bool {
        matches!(self, Phase::Flaming | Phase::Scanning | Phase::Roaring | Phase::Hovering)
    }
    /// How steeply it climbs and dives.
    fn climb(self) -> f64 {
        match self {
            Phase::Landing => 1.5,
            Phase::Charging | Phase::Dying => 3.0,
            Phase::Hovering => 1.0,
            _ => 0.6,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Dragon {
    phase: Phase,
    /// Decided while others were acting.
    next: Option<Phase>,
    /// Ticks in this phase.
    time: i32,
    goal: Option<Vec3>,
    /// Points still to visit.
    path: Option<VecDeque<BlockPos>>,
    prey: Option<EntityId>,
    clockwise: bool,
    /// Ticks a fireball has been charging.
    charge: i32,
    /// Ticks since it reached whom it charged at.
    passed: i32,
    flames: i32,
    flame: Option<EntityId>,
    crystal: Option<EntityId>,
    /// Damage taken while sitting.
    seated: f32,
    death: i32,
    /// The death was already announced.
    pub(super) mourned: bool,
    pos: Vec3,
    vel: Vec3,
    yaw: f32,
    turn: f32,
    /// Height and yaw of the last ticks, newest first.
    history: VecDeque<(f64, f32)>,
    in_wall: bool,
    /// Middle of the bottom of every part.
    parts: [Vec3; 8],
    /// Part that will be hit next.
    aimed: Option<usize>,
}
impl Default for Dragon {
    fn default() -> Self {
        Self {
            phase: Phase::Holding,
            next: None,
            time: 0,
            goal: None,
            path: None,
            prey: None,
            clockwise: false,
            charge: 0,
            passed: 0,
            flames: 0,
            flame: None,
            crystal: None,
            seated: 0.0,
            death: 0,
            mourned: false,
            pos: [0.0; 3],
            vel: [0.0; 3],
            yaw: 0.0,
            turn: 0.0,
            history: VecDeque::new(),
            in_wall: false,
            parts: [[0.0, -1e4, 0.0]; 8],
            aimed: None,
        }
    }
}

fn wrap(d: f32) -> f32 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}
/// Where the dragon flies with this yaw.
fn ahead(yaw: f32) -> Vec3 {
    let (sin, cos) = (yaw as f64).to_radians().sin_cos();
    [sin, 0.0, -cos]
}
fn part_box(at: Vec3, (w, h): (f64, f64)) -> Aabb {
    Aabb { min: [at[0] - w / 2.0, at[1], at[2] - w / 2.0], max: [at[0] + w / 2.0, at[1] + h, at[2] + w / 2.0] }
}

// ---- hitboxes for everyone else ----

fn dragon_of(e: &Entity) -> Option<&Dragon> {
    match e.mob()?.boss.as_deref()? {
        super::Boss::Dragon(d) => Some(d),
        _ => None,
    }
}
/// The parts of all dragons in a dimension: (dragon, part, hitbox).
pub fn parts(s: &Server, dim: Dim) -> impl Iterator<Item = (EntityId, usize, Aabb)> {
    let dragons = s.world(dim).entities.values().filter(|e| e.body.kind == entity::ENDER_DRAGON && !e.removed);
    dragons.filter_map(|e| Some((e.body.id, dragon_of(e)?))).flat_map(|(id, d)| (0..8).map(move |i| (id, i, part_box(d.parts[i], PARTS[i]))))
}
/// Which entity a client means by an id: parts of a dragon have their own. With the hitbox of the part.
pub fn target_of(s: &Server, id: EntityId) -> (EntityId, Option<(usize, Aabb)>) {
    let found = Dim::ALL.into_iter().flat_map(|d| parts(s, d)).find(|(dragon, i, _)| dragon + 1 + *i as i32 == id);
    found.map_or((id, None), |(dragon, i, area)| (dragon, Some((i, area))))
}
/// Decides which part of a dragon the next damage goes to.
pub fn aim(s: &mut Server, id: EntityId, part: usize) {
    if let Some(super::Boss::Dragon(d)) = super::boss_mut(s, id) {
        d.aimed = Some(part);
    }
}

/// A crystal is gone: it hurts if the dragon was healing from it, and makes it angry.
pub(super) fn crystal_destroyed(s: &mut Server, id: EntityId, cause: Cause) {
    let Some(pos) = s.body(id).map(|b| b.pos) else { return };
    let by = cause.attacker.filter(|a| s.players.contains_key(a));
    let player = by.or(nearest_player(s, Dim::End, pos, 64.0).map(|p| p.0));
    let dragons: Vec<EntityId> = s.world(Dim::End).entities.values().filter(|e| dragon_of(e).is_some() && !e.removed).map(|e| e.body.id).collect();
    for dragon in dragons {
        let Some(super::Boss::Dragon(d)) = super::boss_mut(s, dragon) else { continue };
        let healing = d.crystal == Some(id);
        if d.phase == Phase::Holding && d.next.is_none() && player.is_some() {
            (d.next, d.prey) = (Some(Phase::Strafing), player);
        }
        if healing {
            d.aimed = Some(HEAD);
            let kind = if player.is_some() { damage_type::PLAYER_EXPLOSION } else { damage_type::EXPLOSION };
            hurt(s, dragon, 10.0, Cause { kind, attacker: player, direct: Some(id), at: None });
        }
    }
}

/// 24 points in three rings around the middle, and which of them are connected.
const LINKS: [u32; 24] = [
    6146, 8197, 8202, 16404, 32808, 32848, 65696, 131392, 131712, 263424, 526848, 525313, 1581057, 3166214, 2138120, 6373424, 4358208, 12910976,
    9044480, 9706496, 15216640, 13688832, 11763712, 8257536,
];
fn nodes(s: &Server, dim: Dim) -> [BlockPos; 24] {
    std::array::from_fn(|i| {
        let (radius, i, count, up) = match i {
            0..12 => (60.0, i, 12, 5),
            12..20 => (40.0, i - 12, 8, 15),
            _ => (20.0, i - 20, 4, 5),
        };
        let angle = std::f64::consts::TAU * i as f64 / count as f64;
        let (x, z) = ((radius * angle.cos()).floor() as i32, (radius * angle.sin()).floor() as i32);
        (x, (top(s, dim, x, z) + up).max(73), z)
    })
}
fn far(a: BlockPos, b: BlockPos) -> f64 {
    distance([a.0 as f64, a.1 as f64, a.2 as f64], [b.0 as f64, b.1 as f64, b.2 as f64])
}
/// The outer ring is only used while there are crystals.
fn nearest_node(nodes: &[BlockPos; 24], from: usize, p: Vec3) -> usize {
    let p = crate::entity::block_pos(p);
    (from..24).min_by(|a, b| far(nodes[*a], p).total_cmp(&far(nodes[*b], p))).unwrap_or(from)
}
/// The way between two points without the first one; as close as possible if there is none.
fn route(nodes: &[BlockPos; 24], min: usize, from: usize, to: usize) -> Option<VecDeque<BlockPos>> {
    let mut cost = [f64::INFINITY; 24];
    let mut back = [from; 24];
    let mut open: u32 = 1 << from;
    let mut done: u32 = 0;
    cost[from] = 0.0;
    let left = |i: usize| far(nodes[i], nodes[to]);
    while let Some(i) = (0..24).filter(|i| open >> i & 1 == 1).min_by(|a, b| (cost[*a] + left(*a)).total_cmp(&(cost[*b] + left(*b)))) {
        (open, done) = (open & !(1 << i), done | 1 << i);
        if i == to {
            break;
        }
        for j in (min..24).filter(|j| LINKS[i] >> j & 1 == 1 && done >> j & 1 == 0) {
            let c = cost[i] + far(nodes[i], nodes[j]);
            if c < cost[j] {
                (cost[j], back[j]) = (c, i);
                open |= 1 << j;
            }
        }
    }
    let end = (0..24).filter(|i| done >> i & 1 == 1).min_by(|a, b| left(*a).total_cmp(&left(*b)))?;
    if end == from && from != to {
        return None;
    }
    let mut out = VecDeque::new();
    let mut i = end;
    while i != from {
        out.push_front(nodes[i]);
        i = back[i];
    }
    Some(out)
}

impl Dragon {
    pub fn save(&self, n: &mut Nbt) {
        n.set("DragonPhase", self.next.unwrap_or(self.phase) as i32);
        n.set("DragonDeathTime", self.death);
        n.set("sitting_damage_received", self.seated);
    }
    pub fn load(&mut self, n: &Nbt) {
        self.phase = n.i64("DragonPhase").and_then(|p| PHASES.get(p as usize)).copied().unwrap_or(Phase::Hovering);
        self.death = n.i64("DragonDeathTime").unwrap_or(0) as i32;
        self.seated = n.f64("sitting_damage_received").unwrap_or(0.0) as f32;
    }

    /// What is left of a hit, and whether it bounced off burning.
    pub(super) fn shield(&mut self, amount: f32, cause: Cause, by_player: bool, projectile: Option<Vec3>) -> Option<(f32, bool)> {
        let aimed = self.aimed.take();
        if cause.is("bypasses_invulnerability") {
            return Some((amount, false));
        }
        if self.phase == Phase::Dying || self.next == Some(Phase::Dying) || !by_player && !cause.is("always_hurts_ender_dragons") {
            return None;
        }
        if self.phase.sits() && cause.is("cannot_hurt_perching_ender_dragon") {
            return Some((0.0, true));
        }
        let part = aimed.or_else(|| {
            let hit = projectile?;
            let gap = |i: &usize| {
                let b = part_box(self.parts[*i], PARTS[*i]);
                distance(hit, std::array::from_fn(|k| hit[k].clamp(b.min[k], b.max[k])))
            };
            (0..8).min_by(|a, b| gap(a).total_cmp(&gap(b)))
        });
        let amount = if matches!(part, Some(HEAD | NECK)) { amount } else { amount / 4.0 + amount.min(1.0) };
        (amount >= 0.01).then_some((amount, false))
    }
    /// Lost health. It doesn't die in the air but flies to the portal first.
    /// Also tells whether this hit decided the fight.
    pub(super) fn struck(&mut self, old: f32, left: f32, cause: Cause) -> (f32, bool) {
        if self.phase.sits() {
            self.seated += old - left.max(0.0);
            if self.seated > 50.0 && left > 0.0 {
                self.seated = 0.0;
                self.next = Some(Phase::TakingOff);
            }
            return (left, false);
        }
        if left > 0.0 || cause.is("bypasses_invulnerability") {
            return (left, false);
        }
        let first = self.phase != Phase::Dying && self.next.replace(Phase::Dying) != Some(Phase::Dying);
        (1.0, first)
    }

    pub(super) fn tick(&mut self, s: &mut Server, id: EntityId) {
        let Some(b) = s.body(id) else { return };
        (self.pos, self.vel, self.yaw) = (b.pos, b.vel, wrap(b.yaw));
        let still = b.marked(crate::entity::mark::NO_AI);
        let (dim, max) = (b.dim, s.mob(id).map_or(200.0, |m| m.max));
        let Some(h) = health(s, id) else { return };
        fight::update(s, id, h, max);
        if h <= 0.0 {
            self.die(s, id, dim);
        } else if !still {
            self.heal(s, id, dim, h, max);
            self.history.push_front((self.pos[1], self.yaw));
            self.history.truncate(64);
            if let Some(p) = self.next.take() {
                self.enter(s, p);
            }
            let before = self.phase;
            self.think(s, id, dim);
            if self.phase != before {
                self.think(s, id, dim);
            }
            self.fly();
            self.stretch();
            self.fight(s, id, dim);
            self.crash(s, dim);
        }
        let (pos, vel, yaw, phase) = (self.pos, self.vel, self.yaw, self.phase);
        let h = health(s, id).unwrap_or(0.0);
        if let Some(b) = s.body_mut(id) {
            (b.pos, b.vel, b.yaw, b.head_yaw, b.fall_distance) = (pos, vel, yaw, yaw, 0.0);
            b.meta.set(md::ENDER_DRAGON_DATA_PHASE, |p| p.varint(phase as i32));
            b.meta.set(md::LIVING_ENTITY_DATA_HEALTH_ID, |p| p.f32(h));
        }
    }

    fn heal(&mut self, s: &mut Server, id: EntityId, dim: Dim, h: f32, max: f32) {
        let age = s.body(id).map_or(0, |b| b.age);
        self.crystal = self.crystal.filter(|c| s.entity(*c).is_some_and(|e| !e.removed));
        if self.crystal.is_some() && age % 10 == 0 && h < max {
            set_health(s, id, h + 1.0);
        }
        if roll(10) == 0 {
            let p = self.pos;
            let reach = Aabb { min: [p[0] - 40.0, p[1] - 32.0, p[2] - 40.0], max: [p[0] + 40.0, p[1] + 40.0, p[2] + 40.0] };
            let near = crystal::all(s, dim).filter(|b| overlaps(&crate::physics::body_box(b), &reach));
            self.crystal = near.min_by(|a, b| distance(a.pos, p).total_cmp(&distance(b.pos, p))).map(|b| b.id);
        }
    }

    fn enter(&mut self, s: &mut Server, p: Phase) {
        if let Some(f) = self.flame.take() {
            super::remove(s, f);
        }
        if p == Phase::Flaming {
            self.flames += 1;
        }
        (self.phase, self.time, self.goal, self.path) = (p, 0, None, None);
        (self.charge, self.passed) = (0, 0);
    }

    fn think(&mut self, s: &mut Server, id: EntityId, dim: Dim) {
        self.time += 1;
        let perch = fight::perch(s, dim);
        let landing = [0.5, perch.1 as f64, 0.5];
        // reached, or hopelessly far away
        let arrived = self.goal.is_none_or(|g| !(10.0..=150.0).contains(&distance(g, self.pos)));
        match self.phase {
            Phase::Holding if arrived => self.circle(s, dim, landing),
            Phase::Strafing => self.strafe(s, id, dim, arrived),
            Phase::Approaching if arrived => {
                if self.path.as_ref().is_none_or(VecDeque::is_empty) {
                    let nodes = nodes(s, dim);
                    let min = self.inner(s, dim);
                    // come from behind whoever waits there
                    let from = match nearest_player(s, dim, landing, 128.0) {
                        Some((_, p)) => {
                            let d = normalize([p[0], 0.0, p[2]]);
                            [d[0] * -40.0, 105.0, d[2] * -40.0]
                        }
                        None => [40.0, landing[1], 0.0],
                    };
                    self.path = route(&nodes, min, nearest_node(&nodes, min, self.pos), nearest_node(&nodes, min, from));
                    self.path.iter_mut().for_each(|p| p.push_back(perch));
                }
                self.advance();
                if self.path.as_ref().is_some_and(VecDeque::is_empty) {
                    self.enter(s, Phase::Landing);
                }
            }
            Phase::Landing => {
                self.goal = self.goal.or(Some(landing));
                if distance(landing, self.pos) < 1.0 {
                    self.flames = 0;
                    self.enter(s, Phase::Scanning);
                }
            }
            Phase::TakingOff => {
                if self.path.is_none() {
                    let nodes = nodes(s, dim);
                    let min = self.inner(s, dim);
                    let to = ahead(self.yaw).map(|c| c * 28.0);
                    let to = nearest_node(&nodes, min, [to[0], 105.0, to[2]]);
                    let to = if min == 0 { to % 12 } else { (to - 12) % 8 + 12 };
                    self.path = route(&nodes, min, nearest_node(&nodes, min, self.pos), to);
                    self.advance();
                } else if distance(landing, self.pos) > 10.0 {
                    self.enter(s, Phase::Holding);
                }
            }
            Phase::Scanning => self.scan(s, dim),
            Phase::Roaring if self.time > 40 => self.enter(s, Phase::Flaming),
            Phase::Flaming if self.time >= 200 => {
                self.enter(s, if self.flames >= 4 { Phase::TakingOff } else { Phase::Scanning });
            }
            Phase::Flaming if self.time == 10 => self.breathe(s, id, dim),
            Phase::Charging => {
                if self.goal.is_none() || self.passed > 10 {
                    self.enter(s, Phase::Holding);
                } else if self.passed > 0 || arrived {
                    self.passed += 1;
                }
            }
            Phase::Dying => {
                self.goal = self.goal.or(Some(landing));
                if self.goal.is_some_and(|g| !(10.0..=150.0).contains(&distance(g, self.pos))) {
                    set_health(s, id, 0.0);
                }
            }
            Phase::Hovering => self.goal = self.goal.or(Some(self.pos)),
            _ => {}
        }
    }
    /// First node in use: without crystals it stays close to the middle.
    fn inner(&self, s: &Server, dim: Dim) -> usize {
        if dim == Dim::End && s.bosses.fight.crystals > 0 { 0 } else { 12 }
    }
    /// Heads for the next point of the path, somewhat above it.
    fn advance(&mut self) {
        if let Some((x, y, z)) = self.path.as_mut().and_then(VecDeque::pop_front) {
            self.goal = Some([x as f64, y as f64 + rand::random::<f64>() * 20.0, z as f64]);
        }
    }
    /// On to a neighbouring point of the ring.
    fn go_round(&mut self, s: &Server, dim: Dim, outer: bool) {
        if self.path.as_ref().is_none_or(VecDeque::is_empty) {
            let nodes = nodes(s, dim);
            let min = self.inner(s, dim);
            let from = nearest_node(&nodes, min, self.pos);
            let mut to = from as i32;
            if roll(8) == 0 {
                self.clockwise = !self.clockwise;
                to += 6;
            }
            to += if self.clockwise { 1 } else { -1 };
            to = if outer { to.rem_euclid(12) } else { (to - 12).rem_euclid(8) + 12 };
            self.path = route(&nodes, min, from, to as usize);
        }
        self.advance();
    }
    fn circle(&mut self, s: &mut Server, dim: Dim, landing: Vec3) {
        if self.path.as_ref().is_some_and(VecDeque::is_empty) {
            let crystals = if dim == Dim::End { s.bosses.fight.crystals as i32 } else { 0 };
            if roll(crystals + 3) == 0 {
                return self.enter(s, Phase::Approaching);
            }
            if let Some((prey, at)) = nearest_player(s, dim, landing, 1000.0) {
                let far = distance(at, landing).powi(2) / 512.0;
                if roll(far as i32 + 2) == 0 || roll(crystals + 2) == 0 {
                    self.enter(s, Phase::Strafing);
                    self.prey = Some(prey);
                    return;
                }
            }
        }
        self.go_round(s, dim, dim == Dim::End);
    }
    fn strafe(&mut self, s: &mut Server, id: EntityId, dim: Dim, arrived: bool) {
        let prey = self.prey.filter(|p| s.players.get(p).is_some_and(|p| p.can_be_hurt() && !p.dead && p.body.dim == dim));
        let Some(b) = prey.and_then(|p| s.body(p)) else { return self.enter(s, Phase::Holding) };
        let (at, eye, half) = (b.pos, b.eye(), b.ty().height / 2.0);
        let flat = (at[0] - self.pos[0]).hypot(at[2] - self.pos[2]);
        let above = [at[0], at[1] + (flat / 80.0 - 0.6).min(10.0), at[2]];
        if self.path.is_none() {
            let nodes = nodes(s, dim);
            let min = self.inner(s, dim);
            self.path = route(&nodes, min, nearest_node(&nodes, min, self.pos), nearest_node(&nodes, min, at));
            self.path.get_or_insert_default().push_back(crate::entity::block_pos(above));
            self.advance();
        } else if self.path.as_ref().is_some_and(VecDeque::is_empty) {
            self.goal = Some(above);
            if arrived {
                self.go_round(s, dim, self.inner(s, dim) == 0);
            }
        } else if arrived {
            self.advance();
        }
        let my_eye = s.body(id).map_or(self.pos, Body::eye);
        if distance(at, self.pos) > 64.0 || !crate::physics::clear(s.world(dim), my_eye, eye) {
            self.charge = (self.charge - 1).max(0);
            return;
        }
        self.charge += 1;
        let (to, dir) = (normalize([at[0] - self.pos[0], 0.0, at[2] - self.pos[2]]), ahead(self.yaw));
        let angle = (to[0] * dir[0] + to[2] * dir[2]).clamp(-1.0, 1.0).acos().to_degrees();
        if self.charge >= 5 && angle < 9.5 {
            let head = self.parts[HEAD];
            let from = [head[0] + dir[0], head[1] + 1.0, head[2] + dir[2]];
            let way = normalize([at[0] - from[0], at[1] + half - from[1], at[2] - from[2]]);
            s.level_event(dim, crate::entity::block_pos(self.pos), 1017, 0, None);
            crate::combat::shoot(s, Some(id), entity::DRAGON_FIREBALL, dim, from, way.map(|c| c * 0.1), 0.0);
            self.enter(s, Phase::Holding);
        }
    }
    fn scan(&mut self, s: &mut Server, dim: Dim) {
        let near = nearest_player(s, dim, self.pos, 20.0).filter(|(_, p)| (p[1] - self.pos[1]).abs() <= 10.0);
        let Some((_, at)) = near else {
            if self.time >= 100 {
                let far = nearest_player(s, dim, self.pos, 150.0);
                self.enter(s, if far.is_some() { Phase::Charging } else { Phase::TakingOff });
                self.goal = far.map(|p| p.1);
            }
            return;
        };
        if self.time > 25 {
            return self.enter(s, Phase::Roaring);
        }
        let (to, dir) = (normalize([at[0] - self.pos[0], 0.0, at[2] - self.pos[2]]), ahead(self.yaw));
        if (to[0] * dir[0] + to[2] * dir[2]).clamp(-1.0, 1.0).acos().to_degrees() > 9.5 {
            let d = [at[0] - self.parts[HEAD][0], at[2] - self.parts[HEAD][2]];
            let off = wrap(180.0 - d[0].atan2(d[1]).to_degrees() as f32 - self.yaw).clamp(-100.0, 100.0);
            let far = d[0].hypot(d[1]) as f32 + 1.0;
            self.turn = self.turn * 0.8 + off * 0.7 / far.min(40.0) / far;
            self.yaw += self.turn;
        }
    }
    fn breathe(&mut self, s: &mut Server, id: EntityId, dim: Dim) {
        let head = self.parts[HEAD];
        let out = normalize([head[0] - self.pos[0], 0.0, head[2] - self.pos[2]]);
        let (x, z) = (head[0] + out[0] * 2.5, head[2] + out[2] * 2.5);
        let start = (head[1] + 0.5).floor() as i32;
        let ground = (0..=start).rev().find(|y| s.block(dim, (x.floor() as i32, *y, z.floor() as i32)) != 0).unwrap_or(start);
        let cloud = Cloud { radius: 5.0, wait: 20, lasts: 200, ..Default::default() };
        self.flame = Some(breathe(s, dim, [x, ground as f64 + 1.0, z], Some(id), 0, cloud));
    }

    fn fly(&mut self) {
        let Some(goal) = self.goal.filter(|_| !self.phase.sits() || self.phase == Phase::Hovering) else { return };
        let to: Vec3 = std::array::from_fn(|i| goal[i] - self.pos[i]);
        let flat = to[0].hypot(to[2]);
        let climb = self.phase.climb();
        let rise = if flat > 0.0 { (to[1] / flat).clamp(-climb, climb) } else { to[1] };
        self.vel[1] += rise * 0.1;
        let heading = |yaw: f32, vy: f64| normalize([ahead(yaw)[0], vy, ahead(yaw)[2]]);
        let dir = heading(self.yaw, self.vel[1]);
        let dot = |a: Vec3, b: Vec3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let straight = ((dot(dir, normalize(to)) + 0.5) / 1.5).max(0.0);
        if to[0].abs() > 1e-5 || to[2].abs() > 1e-5 {
            let off = wrap(180.0 - to[0].atan2(to[2]).to_degrees() as f32 - self.yaw).clamp(-50.0, 50.0);
            let speed = self.vel[0].hypot(self.vel[2]) as f32 + 1.0;
            // the faster, the wider the turns
            let agility = if self.phase == Phase::Landing { speed.min(40.0) / speed } else { 0.7 / speed.min(40.0) / speed };
            self.turn = self.turn * 0.8 + off * agility;
            self.yaw = wrap(self.yaw + self.turn * 0.1);
        }
        let near = 2.0 / (dot(to, to) + 1.0);
        let push = 0.06 * (straight * near + 1.0 - near);
        let a = ahead(self.yaw);
        self.vel = [self.vel[0] + a[0] * push, self.vel[1], self.vel[2] + a[2] * push];
        let share = if self.in_wall { 0.8 } else { 1.0 };
        (0..3).for_each(|i| self.pos[i] += self.vel[i] * share);
        let drag = if length(self.vel) > 0.0 { 0.8 + 0.15 * (dot(normalize(self.vel), dir) + 1.0) / 2.0 } else { 0.8 };
        self.vel = [self.vel[0] * drag, self.vel[1] * 0.91, self.vel[2] * drag];
    }
    /// Puts all parts in place; neck and tail follow the flight of the last ticks.
    fn stretch(&mut self) {
        let was = |i: usize| self.history.get(i).or(self.history.back()).copied().unwrap_or((self.pos[1], self.yaw));
        let tilt = ((was(5).0 - was(10).0) * 10.0).to_radians();
        let (up, flat) = tilt.sin_cos();
        let dir = ahead(self.yaw);
        let neck = ahead(self.yaw - self.turn * 0.01);
        let head = if self.phase.sits() { -1.0 } else { was(5).0 - was(0).0 };
        let forward = |d: Vec3, by: f64, y: f64| [d[0] * by, y, d[2] * by];
        let offsets = std::array::from_fn(|i| match i {
            HEAD => forward(neck, 6.5 * flat, head + up * 6.5),
            NECK => forward(neck, 5.5 * flat, head + up * 5.5),
            BODY => forward(dir, 0.5, 0.0),
            3..6 => {
                let old = was(12 + (i - 3) * 2);
                let bend = ahead(self.yaw + wrap(old.1 - was(5).1));
                let far = (i - 2) as f64 * 2.0;
                let y = old.0 - was(5).0 - (far + 1.5) * up + 1.5;
                [-(dir[0] * 1.5 + bend[0] * far) * flat, y, -(dir[2] * 1.5 + bend[2] * far) * flat]
            }
            // wings stick out sideways
            6 => [-dir[2] * 4.5, 2.0, dir[0] * 4.5],
            _ => [dir[2] * 4.5, 2.0, -dir[0] * 4.5],
        });
        self.parts = offsets.map(|o: Vec3| std::array::from_fn(|k| self.pos[k] + o[k]));
    }
    fn area(&self, part: usize) -> Aabb {
        part_box(self.parts[part], PARTS[part])
    }

    /// Wings throw everyone aside, head and neck bite.
    fn fight(&mut self, s: &mut Server, id: EntityId, dim: Dim) {
        if s.body(id).is_none_or(|b| b.living.hurt_time > 10) {
            return;
        }
        let near = victims(s, dim, self.pos, 24.0, id);
        let cause = Cause::by(damage_type::MOB_ATTACK, id);
        for wing in [6, 7] {
            let mut area = grow(&self.area(wing), [4.0, 2.0, 4.0]);
            (area.min[1], area.max[1]) = (area.min[1] - 2.0, area.max[1] - 2.0);
            for (v, _) in near.iter().filter(|v| overlaps(&v.1, &area)) {
                let middle = self.parts[BODY];
                if let Some(b) = s.body_mut(*v) {
                    let d = [b.pos[0] - middle[0], b.pos[2] - middle[2]];
                    let far = (d[0] * d[0] + d[1] * d[1]).max(0.1);
                    b.vel = [b.vel[0] + d[0] / far * 4.0, b.vel[1] + 0.2, b.vel[2] + d[1] / far * 4.0];
                    b.push = true;
                }
                if !self.phase.sits() {
                    hurt(s, *v, 5.0, cause);
                }
            }
        }
        for part in [HEAD, NECK] {
            let area = grow(&self.area(part), [1.0; 3]);
            for (v, _) in near.iter().filter(|v| overlaps(&v.1, &area)) {
                hurt(s, *v, 10.0, cause);
            }
        }
    }
    /// Flies through blocks: most break, the others slow it down.
    fn crash(&mut self, s: &mut Server, dim: Dim) {
        self.in_wall = false;
        for part in [HEAD, NECK, BODY] {
            let a = self.area(part);
            let (lo, hi) = (crate::entity::block_pos(a.min), crate::entity::block_pos(a.max));
            let mut broken = false;
            for (x, y, z) in (lo.0..=hi.0).flat_map(|x| (lo.1..=hi.1).flat_map(move |y| (lo.2..=hi.2).map(move |z| (x, y, z)))) {
                let st = s.block(dim, (x, y, z));
                if super::is_air(st) || block_in_tag(st, "dragon_transparent") {
                    continue;
                }
                if s.rules.mob_griefing && !block_in_tag(st, "dragon_immune") {
                    s.set_block(dim, (x, y, z), 0);
                    broken = true;
                } else {
                    self.in_wall = true;
                }
            }
            if broken {
                let any = |a: i32, b: i32| a + roll(b - a + 1);
                s.level_event(dim, (any(lo.0, hi.0), any(lo.1, hi.1), any(lo.2, hi.2)), 2008, 0, None);
            }
        }
    }

    fn die(&mut self, s: &mut Server, id: EntityId, dim: Dim) {
        self.death += 1;
        self.vel = [0.0; 3];
        self.pos[1] += 0.1;
        self.parts.iter_mut().for_each(|p| p[1] += 0.1);
        if self.death == 1 {
            s.global_event(dim, crate::entity::block_pos(self.pos), 1028);
            if let Some(f) = self.flame.take() {
                super::remove(s, f);
            }
            if !self.mourned {
                let killer = s.body(id).and_then(|b| b.living.last_attacker).map(|a| a.0);
                s.fire(&mut crate::events::Event::Death { entity: id, killer });
            }
        }
        let first = s.body(id).is_some_and(|b| s.bosses.fight.is_dragon(b)) && !s.bosses.fight.previously;
        let xp = if first { 12000 } else { 500 };
        if s.rules.mob_drops {
            if self.death > 150 && self.death % 5 == 0 {
                crate::xp::spawn(s, dim, self.pos, xp * 8 / 100);
            }
            if self.death == 200 {
                crate::xp::spawn(s, dim, self.pos, xp / 5);
            }
        }
        if self.death >= 200 {
            fight::killed(s, id);
            super::remove(s, id);
        }
    }
}
