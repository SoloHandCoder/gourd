//! Game events and those who hear them.
//!
//! The rest of the server calls [`emit`] when something happens that makes a noise in vanilla's sense. Sculk sensors and
//! shriekers listen as long as they are loaded; mobs call [`listen`] once and then ask for [`heard`] every tick.
use super::{center, sculk};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::mobs::save::{from_uuid, uuid};
use crate::physics;
use crate::player::GameMode;
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::HashMap;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block_in_tag, game_event as g, id_of, in_tag, info, name_of, particle};
use gourd_protocol::{Nbt, Packet, compound};
use gourd_world::{BlockPos, Dim};

/// The largest range of any listener.
const FARTHEST: f64 = 16.0;

/// Something that was heard, or is on its way to the listener.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vibration {
    /// `gourd_data::game_event` id.
    pub event: u16,
    pub pos: Vec3,
    pub distance: f64,
    pub source: Option<EntityId>,
}
/// Takes one vibration at a time: the closest of a tick, which then needs a tick per block to arrive.
#[derive(Clone, Debug, Default)]
pub struct Listener {
    candidate: Option<(Vibration, u64)>,
    current: Option<Vibration>,
    delay: u32,
}
impl Listener {
    fn offer(&mut self, v: Vibration, now: u64) {
        let better = |old: &Vibration| v.distance < old.distance || v.distance == old.distance && frequency(v.event) > frequency(old.event);
        if self.candidate.is_none_or(|(old, at)| at == now && better(&old)) {
            self.candidate = Some((v, now));
        }
    }
    /// What sets off this tick, and what arrives.
    fn tick(&mut self, now: u64) -> (Option<Vibration>, Option<Vibration>) {
        let mut left = None;
        if self.current.is_none()
            && let Some((v, _)) = self.candidate.take_if(|c| c.1 < now)
        {
            (self.current, self.delay, left) = (Some(v), v.distance as u32, Some(v));
        }
        self.delay = self.delay.saturating_sub(1);
        (left, if self.delay == 0 { self.current.take() } else { None })
    }
    /// The way vanilla stores it.
    pub fn to_nbt(&self, s: &Server) -> Nbt {
        let entry = |v: &Vibration| {
            let mut n = compound! {
                "game_event" => format!("minecraft:{}", name_of("game_event", v.event)),
                "distance" => v.distance as f32,
                "pos" => Nbt::List(v.pos.map(Nbt::Double).to_vec()),
            };
            if let Some(b) = v.source.and_then(|i| s.body(i)) {
                n.set("source", from_uuid(b.uuid));
            }
            n
        };
        let mut selector = compound! { "tick" => self.candidate.map_or(-1, |c| c.1 as i64) };
        if let Some((v, _)) = &self.candidate {
            selector.set("event", entry(v));
        }
        let mut n = compound! { "selector" => selector, "event_delay" => self.delay as i32 };
        if let Some(v) = &self.current {
            n.set("event", entry(v));
        }
        n
    }
    pub fn from_nbt(n: &Nbt, s: &Server) -> Self {
        let read = |n: &Nbt| {
            let pos: Vec<f64> = n.get("pos")?.as_list().iter().filter_map(Nbt::as_f64).collect();
            let source = n.get("source").and_then(uuid);
            Some(Vibration {
                event: id_of("game_event", n.str("game_event")?)?,
                pos: pos.try_into().ok()?,
                distance: n.f64("distance")?,
                source: source.and_then(|u| s.players.values().find(|p| p.profile.uuid == u)).map(|p| p.body.id),
            })
        };
        Self { candidate: None, current: n.get("event").and_then(read), delay: n.i64("event_delay").unwrap_or(0).clamp(0, 64) as u32 }
    }
}

/// How a sensor tells events apart, 1-15. 0 for those that aren't vibrations.
pub fn frequency(event: u16) -> u8 {
    if (g::RESONATE_1..g::RESONATE_1 + 15).contains(&event) {
        return (event - g::RESONATE_1) as u8 + 1;
    }
    match event {
        g::STEP | g::SWIM | g::FLAP => 1,
        g::PROJECTILE_LAND | g::HIT_GROUND | g::SPLASH | g::BOUNCE => 2,
        g::ITEM_INTERACT_FINISH | g::PROJECTILE_SHOOT | g::INSTRUMENT_PLAY => 3,
        g::ENTITY_ACTION | g::ELYTRA_GLIDE | g::UNEQUIP => 4,
        g::ENTITY_DISMOUNT | g::EQUIP => 5,
        g::ENTITY_INTERACT | g::SHEAR | g::ENTITY_MOUNT => 6,
        g::ENTITY_DAMAGE => 7,
        g::DRINK | g::EAT => 8,
        g::CONTAINER_CLOSE | g::BLOCK_CLOSE | g::BLOCK_DEACTIVATE | g::BLOCK_DETACH => 9,
        g::CONTAINER_OPEN | g::BLOCK_OPEN | g::BLOCK_ACTIVATE | g::BLOCK_ATTACH | g::PRIME_FUSE | g::NOTE_BLOCK_PLAY => 10,
        g::BLOCK_CHANGE => 11,
        g::BLOCK_DESTROY | g::FLUID_PICKUP => 12,
        g::BLOCK_PLACE | g::FLUID_PLACE => 13,
        g::ENTITY_PLACE | g::LIGHTNING_STRIKE | g::TELEPORT => 14,
        g::ENTITY_DIE | g::EXPLODE => 15,
        _ => 0,
    }
}

/// A mob that hears.
struct Hearing {
    range: f64,
    /// `game_event` tag of what it listens to.
    tag: &'static str,
    listener: Listener,
    arrived: Option<Vibration>,
}
/// Everyone who listens in a world, and how those who can be heard moved.
#[derive(Default)]
pub struct Ears {
    pub(super) blocks: HashMap<BlockPos, Listener>,
    mobs: HashMap<EntityId, Hearing>,
    steps: HashMap<EntityId, Steps>,
}
impl Ears {
    pub(super) fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.mobs.is_empty()
    }
}

/// Lets a mob listen from now on, until it is gone.
pub fn listen(s: &mut Server, dim: Dim, id: EntityId, range: f64, tag: &'static str) {
    let hearing = Hearing { range: range.min(FARTHEST), tag, listener: Listener::default(), arrived: None };
    s.world_mut(dim).devices.ears.mobs.insert(id, hearing);
}
/// What reached a mob this tick.
pub fn heard(s: &mut Server, dim: Dim, id: EntityId) -> Option<Vibration> {
    s.world_mut(dim).devices.ears.mobs.get_mut(&id)?.arrived.take()
}

/// Where a vibration of an entity starts.
pub fn place(s: &Server, id: EntityId) -> Vec3 {
    s.body(id).map_or([0.0; 3], |b| b.pos)
}
/// Something happened at `pos`, caused by `source`.
pub fn emit(s: &mut Server, dim: Dim, event: u16, pos: Vec3, source: Option<EntityId>) {
    emit_on(s, dim, event, pos, source, 0);
}
/// The same with the block it happened to: wool swallows the sound.
pub fn emit_on(s: &mut Server, dim: Dim, event: u16, pos: Vec3, source: Option<EntityId>, state: State) {
    let w = s.world(dim);
    let source = source.or(s.actor);
    if let Some(p) = source.filter(|i| {
        s.players.get(i).is_some_and(|p| p.sneaking && p.gamemode != GameMode::Spectator) && in_tag("game_event", "ignore_vibrations_sneaking", event)
    }) {
        let sensor = |q: &BlockPos| sculk::is_sensor(w.get(*q)) && distance(center(*q), pos) <= sculk::range(w.get(*q));
        let warden = |i: &EntityId| w.entities.get(i).is_some_and(|e| distance(e.body.eye(), pos) <= 16.0);
        if w.devices.ears.blocks.keys().any(sensor) || w.devices.wardens.keys().any(warden) {
            crate::progress::trigger(s, p, "avoid_vibration", Default::default());
        }
        return;
    }
    if w.devices.ears.is_empty() || state != 0 && block_in_tag(state, "dampens_vibrations") || source.is_some_and(|i| silent(s, i, event)) {
        return;
    }
    let near = |at: Vec3, range: f64| Some(distance(at, pos)).filter(|d| *d <= range);
    let ears = &w.devices.ears;
    let mut blocks = vec![];
    for (p, _) in ears.blocks.iter().filter(|(_, l)| l.current.is_none()) {
        let st = w.get(*p);
        let Some(d) = near(center(*p), sculk::range(st)) else { continue };
        if sculk::hears(s, dim, *p, st, event, pos, source) && !occluded(w, pos, center(*p)) {
            blocks.push((*p, d));
        }
    }
    let mut mobs = vec![];
    for (id, h) in ears.mobs.iter().filter(|(id, h)| h.listener.current.is_none() && Some(**id) != source) {
        let Some(b) = w.entities.get(id).map(|e| &e.body) else { continue };
        let Some(d) = near(b.eye(), h.range).filter(|_| in_tag("game_event", h.tag, event)) else { continue };
        if !occluded(w, pos, b.eye()) {
            mobs.push((*id, d));
        }
    }
    let now = s.tick;
    let ears = &mut s.world_mut(dim).devices.ears;
    let v = |distance| Vibration { event, pos, distance, source };
    for (p, d) in blocks {
        ears.blocks.entry(p).and_modify(|l| l.offer(v(d), now));
    }
    for (id, d) in mobs {
        ears.mobs.entry(id).and_modify(|h| h.listener.offer(v(d), now));
    }
}
/// A sensor that is stepped on feels it, however quiet.
pub(super) fn force(s: &mut Server, dim: Dim, p: BlockPos, event: u16, pos: Vec3, source: EntityId) {
    let now = s.tick;
    if let Some(l) = s.world_mut(dim).devices.ears.blocks.get_mut(&p).filter(|l| l.current.is_none()) {
        l.offer(Vibration { event, pos, distance: distance(pos, center(p)), source: Some(source) }, now);
    }
}
fn silent(s: &Server, id: EntityId, event: u16) -> bool {
    if let Some(p) = s.players.get(&id) {
        return p.gamemode == GameMode::Spectator || p.sneaking && in_tag("game_event", "ignore_vibrations_sneaking", event);
    }
    s.entity(id).is_some_and(|e| match &e.kind {
        Kind::Item(i) => in_tag("item", "dampens_vibrations", i.item.id),
        _ => e.body.kind == gourd_data::entity::WARDEN,
    })
}
/// Is there wool in between, whichever side of the source it comes from?
fn occluded(w: &World, from: Vec3, to: Vec3) -> bool {
    let (from, to) = (center(block_pos(from)), center(block_pos(to)));
    let cube = info(gourd_data::state::STONE).collision;
    (0..6).all(|face| {
        let out = crate::blocks::FACES[face];
        let from = [from[0] + out.0 as f64 * 1e-5, from[1] + out.1 as f64 * 1e-5, from[2] + out.2 as f64 * 1e-5];
        let dir = std::array::from_fn(|i| to[i] - from[i]);
        physics::cast(w, from, dir, |s| if block_in_tag(s, "occludes_vibration_signals") { cube } else { 0 }).is_some()
    })
}

pub fn tick(s: &mut Server, dim: Dim) {
    if s.world(dim).devices.ears.is_empty() {
        return;
    }
    footsteps(s, dim);
    let now = s.tick;
    let w = s.world_mut(dim);
    let ears = &mut w.devices.ears;
    let entities = &w.entities;
    ears.mobs.retain(|id, _| entities.get(id).is_some_and(|e| !e.removed));
    let (mut left, mut arrived) = (vec![], vec![]);
    for (id, h) in &mut ears.mobs {
        let (v, there) = h.listener.tick(now);
        left.extend(v.map(|v| (v, Ok(*id))));
        h.arrived = there.or(h.arrived);
    }
    let mut changed = vec![];
    for (p, l) in &mut ears.blocks {
        let (v, there) = l.tick(now);
        if v.is_some() || there.is_some() {
            changed.push(*p);
        }
        left.extend(v.map(|v| (v, Err(*p))));
        arrived.extend(there.map(|v| (*p, v)));
    }
    for (v, to) in left {
        wave(s, dim, &v, to);
    }
    for p in changed {
        let Some(n) = s.world(dim).devices.ears.blocks.get(&p).map(|l| l.to_nbt(s)) else { continue };
        if let Some(b) = super::entity_mut(s, dim, p) {
            b.nbt.set("listener", n);
        }
    }
    for (p, v) in arrived {
        sculk::felt(s, dim, p, v);
    }
}
/// Shows a vibration travelling.
fn wave(s: &Server, dim: Dim, v: &Vibration, to: Result<EntityId, BlockPos>) {
    let k = Packet::raw().varint(particle::VIBRATION as i32);
    let k = match to {
        Err(p) => k.varint(0).pos(p),
        Ok(id) => k.varint(1).varint(id).f32(s.body(id).map_or(0.0, |b| b.ty().eye as f32)),
    };
    let what = k.varint(v.distance as i32).buf;
    let k = Packet::new(s2c::LEVEL_PARTICLES).bytes(&what).bool(false).bool(false).f64(v.pos[0]).f64(v.pos[1]).f64(v.pos[2]);
    s.broadcast_near(dim, v.pos, 32.0, k.f32(0.0).f32(0.0).f32(0.0).f32(0.0).f32(0.0).f32(0.0).varint(1).varint(0), None);
}

// ---- noises of moving ----

/// How an entity moved since the last look.
#[derive(Clone, Copy)]
struct Steps {
    pos: Vec3,
    walked: f64,
    ground: bool,
    wet: bool,
    /// Highest point since it left the ground.
    top: f64,
}
/// Steps, splashes and falls of everything that could be heard.
fn footsteps(s: &mut Server, dim: Dim) {
    let w = s.world(dim);
    let ears: Vec<Vec3> = {
        let mobs = w.devices.ears.mobs.keys().filter_map(|id| w.entities.get(id)).map(|e| e.body.pos);
        w.devices.ears.blocks.keys().map(|p| center(*p)).chain(mobs).collect()
    };
    let players = s.players.values().filter(|p| p.body.dim == dim && !p.dead && p.gamemode != GameMode::Spectator).map(|p| (&p.body, true));
    let others = w.entities.values().filter(|e| !e.removed).filter_map(|e| match e.kind {
        Kind::Mob(_) => Some((&e.body, e.body.kind != gourd_data::entity::ARMOR_STAND)),
        Kind::Item(_) | Kind::Vehicle(_) => Some((&e.body, false)),
        _ => None,
    });
    let mut noises = vec![];
    let mut steps = HashMap::default();
    let audible = |b: &Body| ears.iter().any(|e| distance(*e, b.pos) <= FARTHEST + 2.0);
    for (b, walks) in players.chain(others).filter(|(b, _)| audible(b)) {
        let wet = info(w.get(b.block_pos())).fluid_kind() == 1;
        let new = Steps { pos: b.pos, walked: 0.0, ground: b.on_ground, wet, top: b.pos[1] };
        let mut t = w.devices.ears.steps.get(&b.id).copied().unwrap_or(new);
        let far = (b.pos[0] - t.pos[0]).hypot(b.pos[2] - t.pos[2]);
        // the rest are teleports
        if far < 4.0 && b.vehicle.is_none() {
            let below = block_pos([b.pos[0], b.pos[1] - 0.2, b.pos[2]]);
            t.walked += far * 0.6;
            t.top = t.top.max(b.pos[1]);
            let mut noise = |event| noises.push((b.id, event, b.pos, below, far > 0.0 && b.on_ground));
            if walks && t.walked >= 1.0 {
                t.walked = 0.0;
                if wet {
                    noise(g::SWIM)
                } else if b.on_ground {
                    noise(g::STEP)
                }
            } else if walks && far > 0.0 && b.on_ground && sculk::is_plate(w.get(below)) {
                noise(u16::MAX);
            }
            if b.on_ground && !t.ground && t.top > b.pos[1] + 0.1 {
                noise(g::HIT_GROUND);
            }
            if wet && !t.wet {
                noise(g::SPLASH);
            }
        } else {
            t.walked = 0.0;
        }
        if b.on_ground || wet || far >= 4.0 {
            t.top = b.pos[1];
        }
        (t.pos, t.ground, t.wet) = (b.pos, b.on_ground, wet);
        steps.insert(b.id, t);
    }
    s.world_mut(dim).devices.ears.steps = steps;
    for (id, event, pos, below, trod) in noises {
        let st = s.block(dim, below);
        if trod && sculk::is_plate(st) {
            sculk::trodden(s, dim, below, st, id, pos);
        }
        if event != u16::MAX {
            emit_on(s, dim, event, pos, Some(id), if matches!(event, g::STEP | g::HIT_GROUND) { st } else { 0 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_first_and_one_tick_per_block() {
        let mut l = Listener::default();
        let v = |event, distance| Vibration { event, pos: [0.0; 3], distance, source: None };
        l.offer(v(g::STEP, 5.2), 1);
        l.offer(v(g::EXPLODE, 3.4), 1);
        l.offer(v(g::EAT, 3.4), 1);
        assert_eq!(l.tick(1), (None, None));
        assert_eq!(l.tick(2).0.map(|v| v.event), Some(g::EXPLODE));
        assert_eq!(l.tick(3), (None, None));
        assert_eq!(l.tick(4).1.map(|v| v.event), Some(g::EXPLODE));
        assert!(l.current.is_none());
    }
    #[test]
    fn every_vibration_has_a_frequency() {
        for e in gourd_data::tag("game_event", "vibrations") {
            assert!((1..=15).contains(&frequency(*e)), "{}", name_of("game_event", *e));
        }
    }
}
