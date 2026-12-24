//! Portals of every kind: noticing who stands in one, waiting, and moving things to the other side.
//!
//! [`tick`] looks at every entity. Whoever has waited long enough gets a [`Way`] from `nether` or `end`. Finding it may
//! take a few ticks while chunks are loaded in the background. The trip is booked then, as most portals are easily left:
//! things stop where they are, and players can't be hurt by what is behind the portal.
mod end;
mod nether;

pub use end::{Eye, chunk_loaded, credits_done, gateway_tick, place_gateway, throw_eye};
pub use nether::random_tick;

use crate::entity::{Body, EntityId, Vec3};
use crate::player::GameMode;
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::{HashMap, HashSet};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block, entity, info};
use gourd_protocol::Packet;
use gourd_world::{BlockPos, Chunk, ChunkPos, Dim};
use std::sync::{Arc, mpsc};

/// How long the area around a used portal stays loaded.
const HOLD: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Portal {
    Nether,
    End,
    Gateway,
}

/// What a body has to do with portals.
#[derive(Clone, Debug, Default)]
pub struct Contact {
    /// Ticks until it can use a portal again; starts over while it stays inside one.
    pub cooldown: i32,
    /// The portal it is in or left a moment ago.
    inside: Option<(Portal, BlockPos)>,
    time: i32,
    /// Position in the last tick.
    last: Option<Vec3>,
    /// On its way as soon as the chunks there are loaded, from this position.
    booked: Option<(Portal, BlockPos, Vec3)>,
}

impl Contact {
    pub fn leaving(&self) -> bool {
        self.booked.is_some()
    }
    /// For whoever got somewhere else in the meantime.
    pub fn stay(&mut self) {
        self.booked = None;
    }
}

/// Where a portal leads.
struct Way {
    dim: Dim,
    pos: Vec3,
    look: Look,
    sound: bool,
}
enum Look {
    /// Turned by this much, together with its velocity.
    Turned(f32),
    Towards(f32, Option<f32>),
}
enum Search {
    /// Chunks are on their way, ask again next tick.
    Wait,
    Nowhere,
    Found(Way),
}

enum Found {
    /// Nether portal blocks of chunks that are not loaded.
    Portals(Dim, ChunkPos, Vec<BlockPos>),
    /// Where the eye of a player should fly.
    Stronghold(EntityId, i32, Option<BlockPos>),
}

pub struct Portals {
    /// Chunks whose portals are being looked up.
    scanning: HashSet<(Dim, ChunkPos)>,
    /// Players waiting for the way to a stronghold.
    asking: HashSet<EntityId>,
    /// End gateways that can't be used until a tick.
    resting: HashMap<(Dim, BlockPos), u64>,
    tx: mpsc::Sender<Found>,
    rx: mpsc::Receiver<Found>,
}
impl Default for Portals {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { scanning: HashSet::default(), asking: HashSet::default(), resting: HashMap::default(), tx, rx }
    }
}

pub fn is_nether_portal(s: State) -> bool {
    info(s).block == block::NETHER_PORTAL
}
/// All nether portal blocks of a chunk.
pub fn scan(c: &Chunk) -> Vec<BlockPos> {
    let mut out = vec![];
    for (i, s) in c.sections.iter().enumerate() {
        if !s.states.may_have(is_nether_portal) {
            continue;
        }
        for (j, _) in s.states.iter().enumerate().filter(|(_, s)| is_nether_portal(*s)) {
            let (x, y, z) = (j as i32 & 15, j as i32 >> 8, j as i32 >> 4 & 15);
            out.push((c.pos.0 * 16 + x, c.dim.min_y() + i as i32 * 16 + y, c.pos.1 * 16 + z));
        }
    }
    out
}

impl Server {
    /// Gets the arrival in the End ready before anyone jumps.
    pub fn prepare_end(&mut self) {
        end::prepare(self);
    }
    /// Keeps the chunks around `center` loaded for a while, loading what is missing. True once all are there.
    pub fn hold_chunks(&mut self, dim: Dim, center: ChunkPos, radius: i32, ticks: u64) -> bool {
        let until = self.tick + ticks;
        let mut all = true;
        for c in crate::chunks::area(center, radius) {
            let w = self.world_mut(dim);
            let held = w.held.entry(c).or_default();
            *held = until.max(*held);
            if !w.chunks.contains_key(&c) {
                all = false;
                self.request_chunk(dim, c);
            }
        }
        all
    }
    /// Changes a block without telling its neighbours, for structures that would break half built.
    pub fn set_quietly(&mut self, dim: Dim, p: BlockPos, state: State) {
        let old = self.world_mut(dim).set_raw(p, state);
        if info(old).block != info(state).block
            && let Some(c) = self.world_mut(dim).chunk_at_mut(p)
        {
            c.block_entities.remove(&p);
            if let Some(k) = gourd_data::block_entity_of(state) {
                c.block_entities.insert(p, gourd_world::BlockEntity::new(k, 0));
            }
        }
        crate::light::block_changed(self, dim, p, old, state);
    }
}

/// The portal a body touches, also between where it was and is.
fn touched(w: &World, b: &Body) -> Option<(Portal, BlockPos)> {
    let from = b.portal.last.unwrap_or(b.pos);
    if from == b.pos && crate::physics::is_plain(w, b) {
        return None;
    }
    let now = crate::physics::body_box(b);
    let step: Vec3 = std::array::from_fn(|i| from[i] - b.pos[i]);
    let far = step.iter().fold(0.0f64, |m, c| m.max(c.abs()));
    let steps = if far < 10.0 { (far / 0.4) as i32 } else { 0 };
    (0..=steps).find_map(|i| {
        let back = if steps == 0 { [0.0; 3] } else { step.map(|c| c * i as f64 / (steps + 1) as f64) };
        let lo: Vec3 = std::array::from_fn(|a| now.min[a] + back[a] + 1e-5);
        let hi: Vec3 = std::array::from_fn(|a| now.max[a] + back[a] - 1e-5);
        let (l, h) = (crate::entity::block_pos(lo), crate::entity::block_pos(hi));
        (l.0..=h.0).flat_map(|x| (l.2..=h.2).map(move |z| (x, z))).find_map(|(x, z)| {
            let c = w.chunks.get(&(x >> 4, z >> 4))?;
            (l.1..=h.1).find_map(|y| {
                let kind = match c.get(x, y, z) {
                    0 => return None,
                    s => match info(s).block {
                        block::NETHER_PORTAL => Portal::Nether,
                        // a thin layer in the upper half
                        block::END_PORTAL if hi[1] > y as f64 + 0.375 && lo[1] < y as f64 + 0.75 => Portal::End,
                        block::END_GATEWAY => Portal::Gateway,
                        _ => return None,
                    },
                };
                Some((kind, (x, y, z)))
            })
        })
    })
}

/// Cooldown after travelling.
fn delay(s: &Server, b: &Body) -> i32 {
    let player = b.kind == entity::PLAYER || b.passengers.first().is_some_and(|p| s.players.contains_key(p));
    let projectile = b.ty().supers.contains(&"Projectile");
    let vehicle = b.ty().supers.contains(&"VehicleEntity");
    if projectile {
        2
    } else if player || vehicle {
        10
    } else {
        300
    }
}

/// Updates the contact of a body and tells whether it wants to travel now.
fn contact(w: &World, b: &mut Body, resting: &HashMap<(Dim, BlockPos), u64>, wait: i32) -> Option<(Portal, BlockPos)> {
    if let Some((kind, p, from)) = b.portal.booked {
        if b.kind != entity::PLAYER {
            b.pos = from;
        }
        return Some((kind, p));
    }
    let hit = touched(w, b).filter(|(k, p)| *k != Portal::Gateway || !resting.contains_key(&(w.dim, *p)));
    b.portal.last = Some(b.pos);
    let c = &mut b.portal;
    c.cooldown = (c.cooldown - 1).max(0);
    let Some((kind, p)) = hit else {
        c.time -= 4;
        if c.time <= 0 {
            (c.inside, c.time) = (None, 0);
        }
        return None;
    };
    if c.cooldown > 0 {
        // -1 asks for a new cooldown
        c.cooldown = -1;
        return None;
    }
    if c.inside.is_none_or(|(k, _)| k != kind) {
        c.time = 0;
    }
    c.inside = Some((kind, p));
    let wait = if kind == Portal::Nether { wait } else { 0 };
    if c.time < wait {
        c.time += 1;
        return None;
    }
    Some((kind, p))
}

pub fn tick(s: &mut Server) {
    while let Ok(f) = s.portals.rx.try_recv() {
        match f {
            Found::Portals(dim, c, list) => {
                s.portals.scanning.remove(&(dim, c));
                // what happened since it was loaded counts more
                s.world_mut(dim).portals.entry(c).or_insert(list);
            }
            Found::Stronghold(id, hand, to) => {
                s.portals.asking.remove(&id);
                if let Some(to) = to {
                    end::launch_eye(s, id, hand, to);
                }
            }
        }
    }
    let now = s.tick;
    s.portals.resting.retain(|_, t| *t > now);
    if now % 100 == 0 {
        s.worlds.iter_mut().for_each(|w| w.held.retain(|_, t| *t > now));
    }
    end::tick_eyes(s);

    let mut due = vec![];
    let mut again = vec![];
    let mut soon = vec![];
    for w in &mut s.worlds {
        let resting = &s.portals.resting;
        let felt = w.ask(|w, id, e| {
            let hit = usable(&e.body).then(|| contact(w, &mut e.body, resting, 0))?;
            let rests = e.body.portal.cooldown < 0;
            (hit.is_some() || rests).then_some((id, hit, rests))
        });
        for (id, hit, rests) in felt {
            due.extend(hit.map(|p| (id, p)));
            again.extend(rests.then_some(id));
        }
    }
    let (slow, fast) = (s.rules.players_nether_portal_default_delay, s.rules.players_nether_portal_creative_delay);
    for (id, p) in &mut s.players {
        if p.dead || p.credits || p.vitals.sleeping.is_some() || p.teleport.is_some() || !usable(&p.body) {
            continue;
        }
        let wait = if p.invulnerable() { fast } else { slow };
        due.extend(contact(&s.worlds[p.body.dim as usize], &mut p.body, &s.portals.resting, wait).map(|p| (*id, p)));
        if p.body.portal.cooldown < 0 {
            again.push(*id);
        }
        if let Some((Portal::Nether, at)) = p.body.portal.inside
            && p.body.portal.time % 10 == 1
        {
            soon.push((*id, at));
        }
    }
    for id in again {
        rest(s, id);
    }
    // have everything ready when the time is up
    for (id, at) in soon {
        nether::prepare(s, id, at);
    }
    for (id, (kind, at)) in due {
        enter(s, id, kind, at);
    }
}
fn usable(b: &Body) -> bool {
    b.vehicle.is_none() && !matches!(b.kind, entity::FISHING_BOBBER | entity::WITHER | entity::ENDER_DRAGON)
}
fn rest(s: &mut Server, id: EntityId) {
    let Some(d) = s.body(id).map(|b| delay(s, b)) else { return };
    if let Some(b) = s.body_mut(id) {
        b.portal.cooldown = d;
    }
}

fn enter(s: &mut Server, id: EntityId, kind: Portal, at: BlockPos) {
    // an earlier traveller may have taken this one along
    let Some(b) = s.body(id).filter(|b| b.vehicle.is_none()) else { return };
    let dim = b.dim;
    if s.players.contains_key(&id) {
        // it may be gone before anyone else sees it in there
        let f = crate::progress::Facts { block: s.block(dim, at), ..Default::default() };
        crate::progress::trigger(s, id, "enter_block", f);
    }
    let way = match kind {
        Portal::Nether => nether::way(s, id, at),
        Portal::End => end::way(s, id),
        Portal::Gateway => end::gateway_way(s, id, at),
    };
    if matches!(way, Search::Wait) {
        // one can still walk out of a nether portal
        let player = s.players.contains_key(&id);
        if let Some(b) = s.body_mut(id).filter(|_| !player || kind != Portal::Nether) {
            b.portal.booked.get_or_insert((kind, at, b.pos));
        }
        return;
    }
    rest(s, id);
    if let Some(b) = s.body_mut(id) {
        (b.portal.inside, b.portal.time, b.portal.booked) = (None, 0, None);
    }
    if let Search::Found(way) = way
        && may_enter(s, id, dim, way.dim)
    {
        go(s, id, &way);
    }
}
fn may_enter(s: &Server, id: EntityId, from: Dim, to: Dim) -> bool {
    if to == Dim::Nether && from != to && !s.rules.allow_entering_nether_using_portals {
        return false;
    }
    // passengers must not miss the credits
    let riders = s.body(id).map_or(&[][..], |b| &b.passengers);
    !(from == Dim::End && to == Dim::Overworld && riders.iter().any(|r| s.players.get(r).is_some_and(|p| !p.seen_credits)))
}

/// Moves anything through a portal, along with its passengers.
fn go(s: &mut Server, id: EntityId, way: &Way) {
    let Some(b) = s.body_mut(id) else { return };
    let riders = std::mem::take(&mut b.passengers);
    for r in &riders {
        // players get off in `Server::teleport`
        if !s.players.contains_key(r)
            && let Some(b) = s.body_mut(*r)
        {
            b.vehicle = None;
        }
        go(s, *r, way);
        rest(s, *r);
    }
    let Some(b) = s.body_mut(id) else { return };
    match way.look {
        Look::Turned(a) => {
            b.yaw += a;
            b.head_yaw += a;
            let (sin, cos) = (a as f64).to_radians().sin_cos();
            b.vel = [b.vel[0] * cos - b.vel[2] * sin, b.vel[1], b.vel[2] * cos + b.vel[0] * sin];
        }
        Look::Towards(yaw, pitch) => {
            (b.yaw, b.head_yaw) = (yaw, yaw);
            b.pitch = pitch.unwrap_or(b.pitch);
        }
    }
    b.portal.last = None;
    let (yaw, pitch) = (b.yaw, b.pitch);
    if s.players.contains_key(&id) {
        if !crate::plugins::hooks::send_to(s, id, (way.dim, way.pos, yaw, pitch)) {
            // not again before they left the portal
            s.players.get_mut(&id).into_iter().for_each(|p| p.body.portal.stay());
        } else if let Some(p) = s.players.get(&id).filter(|_| way.sound) {
            p.send(Packet::new(s2c::LEVEL_EVENT).i32(1032).pos((0, 0, 0)).i32(0).bool(false));
        }
    } else {
        s.move_across(id, way.dim, way.pos);
    }
    for r in riders {
        if let Some(b) = s.body_mut(r) {
            b.vehicle = Some(id);
            s.body_mut(id).unwrap().passengers.push(r);
        }
    }
}

impl Server {
    /// Moves an entity that is not a player to any dimension.
    pub fn move_across(&mut self, id: EntityId, dim: Dim, pos: Vec3) {
        let Some(w) = self.worlds.iter_mut().find(|w| w.entities.contains_key(&id)) else { return };
        let mut e = w.entities.remove(&id).unwrap();
        e.body.dim = dim;
        e.body.pos = pos;
        e.body.fall_distance = 0.0;
        if let Some(m) = e.mob_mut() {
            // paths and enemies stay behind
            (m.ai, m.target) = Default::default();
        }
        self.world_mut(dim).entities.insert(id, e);
    }
}

fn spectator(s: &Server, id: EntityId) -> bool {
    s.players.get(&id).is_some_and(|p| p.gamemode == GameMode::Spectator)
}
/// Runs `f` in the background with the storage; the world folder must not stay open after the server stops.
fn background(s: &Server, f: impl FnOnce(Arc<dyn gourd_world::Storage>, mpsc::Sender<Found>) + Send + 'static) {
    let (storage, tx) = (Arc::downgrade(&s.storage), s.portals.tx.clone());
    crate::jobs::slow(move || {
        if let Some(storage) = storage.upgrade() {
            f(storage, tx);
        }
    });
}

#[cfg(test)]
mod tests;
