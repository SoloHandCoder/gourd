//! The way to the End and back, end gateways, and eyes of ender.
use super::{Contact, Found, HOLD, Look, Search, Way, background, spectator};
use crate::blocks::{roll, usage};
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::server::Server;
use crate::world::World;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{block, block_entity, entity, flag, info, item, metadata, sound, state};
use gourd_protocol::{ItemStack, Nbt, Packet};
use gourd_world::{BlockPos, Chunk, ChunkPos, Dim};

/// Where everyone arrives; the platform is right below.
const ARRIVAL: BlockPos = (100, 50, 0);
/// Ticks a gateway needs after someone used it.
const REST: u64 = 40;
/// A new gateway shows a beam for this long, and all of them again every so often.
const NEW: i64 = 200;
const BEAM: u64 = 2400;

fn chunk_of(p: BlockPos) -> ChunkPos {
    (p.0 >> 4, p.2 >> 4)
}

pub(super) fn way(s: &mut Server, id: EntityId) -> Search {
    let Some(dim) = s.body(id).map(|b| b.dim) else { return Search::Nowhere };
    if dim == Dim::End { back(s, id) } else { arrive(s, id) }
}
pub(super) fn prepare(s: &mut Server) -> bool {
    s.hold_chunks(Dim::End, chunk_of(ARRIVAL), 1, HOLD)
}
fn arrive(s: &mut Server, id: EntityId) -> Search {
    if !prepare(s) {
        return Search::Wait;
    }
    if !spectator(s, id) {
        platform(s);
    }
    let [x, y, z] = [ARRIVAL.0 as f64 + 0.5, ARRIVAL.1 as f64, ARRIVAL.2 as f64 + 0.5];
    let y = if s.players.contains_key(&id) { y - 1.0 } else { y };
    Search::Found(Way { dim: Dim::End, pos: [x, y, z], look: Look::Towards(90.0, None), sound: true })
}
/// Five by five blocks of obsidian with three blocks of air.
fn platform(s: &mut Server) {
    for (x, z) in (-2..=2).flat_map(|x| (-2..=2).map(move |z| (x, z))) {
        for y in -2..2 {
            let p = (ARRIVAL.0 + x, ARRIVAL.1 + y, ARRIVAL.2 + z);
            let want = if y == -2 { state::OBSIDIAN } else { state::AIR };
            if s.block(Dim::End, p) != want {
                s.destroy_block(Dim::End, p, true);
                s.set_block(Dim::End, p, want);
            }
        }
    }
}
/// To the spawn point, but the first time after the credits.
fn back(s: &mut Server, id: EntityId) -> Search {
    let (dim, chunk) = match s.players.get(&id).and_then(|p| p.vitals.respawn) {
        Some(r) => (r.dim, chunk_of(r.pos)),
        None => (Dim::Overworld, chunk_of(s.spawn)),
    };
    let home = chunk_of(s.spawn);
    // the spawn point is the way out if the bed is gone
    if !(s.hold_chunks(dim, chunk, 1, HOLD) & s.hold_chunks(Dim::Overworld, home, 1, HOLD)) {
        return Search::Wait;
    }
    if let Some(p) = s.players.get_mut(&id) {
        if !p.seen_credits {
            p.seen_credits = true;
            p.credits = true;
            p.send(Packet::new(s2c::GAME_EVENT).u8(4).f32(0.0));
            return Search::Nowhere;
        }
        let (dim, pos, missing) = crate::survival::respawn_point(s, id);
        if missing {
            s.players[&id].send(Packet::new(s2c::GAME_EVENT).u8(0).f32(0.0));
        }
        return Search::Found(Way { dim, pos, look: Look::Towards(0.0, Some(0.0)), sound: false });
    }
    let (x, y, z) = s.spawn;
    let pos = [x as f64 + 0.5, y as f64, z as f64 + 0.5];
    Search::Found(Way { dim: Dim::Overworld, pos, look: Look::Turned(0.0), sound: true })
}
/// The player closed the credits.
pub fn credits_done(s: &mut Server, id: EntityId) {
    let (dim, pos, missing) = crate::survival::respawn_point(s, id);
    let Some(p) = s.players.get_mut(&id) else { return };
    p.credits = false;
    p.body.portal = Contact::default();
    (p.body.yaw, p.body.pitch) = (0.0, 0.0);
    if missing {
        p.send(Packet::new(s2c::GAME_EVENT).u8(0).f32(0.0));
    }
    s.change_dim(id, dim, pos);
}

// ---- gateways ----

fn exit_of(s: &Server, dim: Dim, at: BlockPos) -> Option<(Option<BlockPos>, bool)> {
    let be = s.world(dim).chunk_at(at)?.block_entities.get(&at)?;
    let exit = match be.nbt.get("exit_portal") {
        Some(Nbt::IntArray(p)) if p.len() == 3 => Some((p[0], p[1], p[2])),
        _ => None,
    };
    Some((exit, be.nbt.i64("ExactTeleport") == Some(1)))
}
/// Builds a gateway around `p`. Without an exit it looks for one when it is first used.
pub fn place_gateway(s: &mut Server, dim: Dim, p: BlockPos, exit: Option<BlockPos>) {
    for (x, y, z) in (-1..=1i32).flat_map(|x| (-2..=2i32).flat_map(move |y| (-1..=1i32).map(move |z| (x, y, z)))) {
        let middle = x == 0 && z == 0;
        let rock = if y.abs() == 2 { middle } else { y != 0 && (x == 0 || z == 0) };
        let st = match (middle && y == 0, rock) {
            (true, _) => state::END_GATEWAY,
            (_, true) => state::BEDROCK,
            _ => state::AIR,
        };
        s.set_block(dim, (p.0 + x, p.1 + y, p.2 + z), st);
    }
    set_exit(s, dim, p, exit);
    s.schedule_tick(dim, p, NEW as u64);
}
fn set_exit(s: &mut Server, dim: Dim, p: BlockPos, exit: Option<BlockPos>) {
    let w = s.world_mut(dim);
    let Some(be) = w.chunk_at_mut(p).and_then(|c| c.block_entities.get_mut(&p)) else { return };
    if be.nbt.i64("Age").is_none() {
        be.nbt.set("Age", 0i64);
    }
    if let Some((x, y, z)) = exit {
        be.nbt.set("exit_portal", vec![x, y, z]);
    }
    w.changed.insert(p);
}
fn fire_beam(s: &mut Server, dim: Dim, p: BlockPos) {
    s.portals.resting.insert((dim, p), s.tick + REST);
    crate::redstone::block_event(s, dim, p, 1, 0);
}
/// The scheduled tick of a gateway: it gets old, then lights its beam from time to time.
pub fn gateway_tick(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(be) = s.world_mut(dim).chunk_at_mut(p).and_then(|c| c.block_entities.get_mut(&p)) else { return };
    let age = be.nbt.i64("Age").unwrap_or(0);
    be.nbt.set("Age", if age < NEW { NEW } else { age + BEAM as i64 });
    if age >= NEW {
        fire_beam(s, dim, p);
    }
    s.schedule_tick(dim, p, BEAM);
}

/// Gateways of loaded chunks age too.
pub fn chunk_loaded(s: &mut Server, dim: Dim, pos: ChunkPos) {
    let Some(c) = s.world(dim).chunks.get(&pos) else { return };
    let gateways: Vec<BlockPos> = c.block_entities.iter().filter(|(_, b)| b.kind == block_entity::END_GATEWAY).map(|(p, _)| *p).collect();
    for p in gateways {
        s.schedule_tick(dim, p, NEW as u64);
    }
}

pub(super) fn gateway_way(s: &mut Server, id: EntityId, at: BlockPos) -> Search {
    let Some(dim) = s.body(id).map(|b| b.dim) else { return Search::Nowhere };
    let Some((exit, exact)) = exit_of(s, dim, at) else { return Search::Nowhere };
    let exit = match exit {
        Some(e) => e,
        None if dim != Dim::End => return Search::Nowhere,
        None => {
            let Some(e) = find_exit(s, at) else { return Search::Wait };
            place_gateway(s, dim, e, Some(at));
            set_exit(s, dim, at, Some(e));
            e
        }
    };
    if !s.hold_chunks(dim, chunk_of(exit), 1, HOLD) {
        return Search::Wait;
    }
    let to = if exact {
        exit
    } else {
        let (x, y, z) = tallest(s.world(dim), (exit.0, exit.1 + 2, exit.2), 5, false);
        (x, y + 1, z)
    };
    fire_beam(s, dim, at);
    let pos = [to.0 as f64 + 0.5, to.1 as f64, to.2 as f64 + 0.5];
    Search::Found(Way { dim, pos, look: Look::Turned(0.0), sound: false })
}
/// A place on the outer islands for the other end of a gateway, `None` while chunks are loading.
fn find_exit(s: &mut Server, from: BlockPos) -> Option<BlockPos> {
    const STEPS: i32 = 16;
    let len = (from.0 as f64).hypot(from.2 as f64).max(1.0);
    let dir = [from.0 as f64 / len, from.2 as f64 / len];
    // point 0 is 1024 blocks out, the others are a chunk apart
    let point = |i: i32| dir.map(|d| d * (1024.0 + 16.0 * i as f64));
    let chunk = |i: i32| {
        let [x, z] = point(i);
        ((x / 16.0).floor() as i32, (z / 16.0).floor() as i32)
    };
    let mut loaded = true;
    for i in -STEPS..=STEPS {
        loaded &= s.hold_chunks(Dim::End, chunk(i), 0, HOLD);
    }
    if !loaded {
        return None;
    }
    let empty = |i: i32| s.world(Dim::End).chunks.get(&chunk(i)).is_none_or(is_empty);
    let mut i = 0;
    while i > -STEPS && !empty(i) {
        i -= 1;
    }
    let start = i;
    while i < start + STEPS && empty(i) {
        i += 1;
    }
    let (c, [x, z]) = (chunk(i), point(i));
    if !s.hold_chunks(Dim::End, c, 2, HOLD) {
        return None;
    }
    let ground = s.world(Dim::End).chunks.get(&c).and_then(landing).unwrap_or_else(|| {
        let p = ((x + 0.5).floor() as i32, 75, (z + 0.5).floor() as i32);
        island(s, p);
        p
    });
    let (x, y, z) = tallest(s.world(Dim::End), ground, 16, true);
    Some((x, y + 10, z))
}
fn is_empty(c: &Chunk) -> bool {
    c.sections.iter().all(|s| matches!(s.states, gourd_world::chunk::Cells::Uniform(0)))
}
/// End stone with space above in a chunk, as near to the middle of the End as possible.
fn landing(c: &Chunk) -> Option<BlockPos> {
    let full = |x, y, z| info(c.get(x, y, z)).is(flag::FULL_COLLISION);
    let (x0, z0) = (c.pos.0 * 16, c.pos.1 * 16);
    let all = (0..256).flat_map(|i| (30..255).map(move |y| (x0 + (i & 15), y, z0 + (i >> 4))));
    all.filter(|&(x, y, z)| c.get(x, y, z) == state::END_STONE && !full(x, y + 1, z) && !full(x, y + 2, z))
        .min_by_key(|&(x, y, z)| [x, y, z].map(|c| (2 * c as i64 + 1).pow(2)).iter().sum::<i64>())
}
/// The highest full block within `radius`, or the middle itself.
fn tallest(w: &World, around: BlockPos, radius: i32, bedrock: bool) -> BlockPos {
    let solid = |s| info(s).is(flag::FULL_COLLISION) && (bedrock || info(s).block != block::BEDROCK);
    let mut best: Option<BlockPos> = None;
    for (dx, dz) in (-radius..=radius).flat_map(|x| (-radius..=radius).map(move |z| (x, z))).filter(|d| bedrock || *d != (0, 0)) {
        let (x, z) = (around.0 + dx, around.2 + dz);
        let Some(c) = w.chunk_at((x, 0, z)) else { continue };
        let y = c.height(x, z, solid) - 1;
        if y > best.map_or(w.dim.min_y(), |b| b.1) {
            best = Some((x, y, z));
        }
    }
    best.unwrap_or(around)
}
/// A small floating island, thinner towards the bottom.
fn island(s: &mut Server, p: BlockPos) {
    let mut size = roll(3) as f64 + 4.0;
    let mut y = 0;
    while size > 0.5 {
        let r = size.ceil() as i32;
        for (x, z) in (-r..=r).flat_map(|x| (-r..=r).map(move |z| (x, z))) {
            if (x * x + z * z) as f64 <= (size + 1.0).powi(2) {
                s.set_block(Dim::End, (p.0 + x, p.1 + y, p.2 + z), state::END_STONE);
            }
        }
        size -= roll(2) as f64 + 0.5;
        y -= 1;
    }
}

// ---- eyes of ender ----

/// A thrown eye of ender.
#[derive(Clone, Debug)]
pub struct Eye {
    target: Vec3,
    age: i32,
    item: ItemStack,
    /// Falls down as an item instead of breaking.
    survives: bool,
}

/// Right click with an eye of ender in the air. The way is looked up in the background.
pub fn throw_eye(s: &mut Server, id: EntityId, hand: i32) {
    let Some(b) = s.players.get(&id).map(|p| &p.body) else { return };
    let looking_at = crate::physics::raycast(s.world(b.dim), b.eye(), b.look().map(|c| c * 5.0));
    if looking_at.is_some_and(|(p, _, _)| info(s.block(b.dim, p)).block == block::END_PORTAL_FRAME) {
        return;
    }
    let from = b.block_pos();
    if b.dim != Dim::Overworld || !s.portals.asking.insert(id) {
        return;
    }
    let generator = s.generator.clone();
    background(s, move |_, tx| {
        let _ = tx.send(Found::Stronghold(id, hand, generator.locate(Dim::Overworld, "#eye_of_ender_located", from, 100)));
    });
}
pub(super) fn launch_eye(s: &mut Server, id: EntityId, hand: i32, to: BlockPos) {
    let item = usage::held(s, id, hand);
    let Some(p) = s.players.get(&id).filter(|p| !p.dead && p.body.dim == Dim::Overworld) else { return };
    if item.id != item::ENDER_EYE {
        return;
    }
    let [x, y, z] = p.body.pos;
    let pos = [x, y + p.body.ty().height / 2.0, z];
    let to = [to.0 as f64, to.1 as f64, to.2 as f64];
    let flat = (to[0] - x).hypot(to[2] - z);
    let target = if flat > 12.0 { [x + (to[0] - x) / flat * 12.0, pos[1] + 8.0, z + (to[2] - z) / flat * 12.0] } else { to };
    let mut body = Body::new(entity::EYE_OF_ENDER, Dim::Overworld, pos);
    let one = ItemStack { count: 1, ..item };
    body.meta.set(metadata::EYE_OF_ENDER_DATA_ITEM_STACK, |m| m.item(&one));
    s.spawn(body, Kind::Eye(Eye { target, age: 0, item: one, survives: roll(5) > 0 }));
    s.sound(Dim::Overworld, [x, y, z], sound::ENTITY_ENDER_EYE_LAUNCH, 6, 1.0, 0.33 + crate::blocks::random() * 0.17, None);
    usage::consume(s, id, hand);
    crate::progress::used(s, id, item::ENDER_EYE);
    crate::progress::trigger(s, id, "used_ender_eye", crate::progress::Facts { number: flat as i64, ..Default::default() });
}
pub(super) fn tick_eyes(s: &mut Server) {
    for dim in Dim::ALL {
        let mut done = vec![];
        for e in s.world_mut(dim).entities.values_mut() {
            let Kind::Eye(eye) = &mut e.kind else { continue };
            let b = &mut e.body;
            let old = b.vel;
            b.pos = std::array::from_fn(|i| b.pos[i] + old[i]);
            let d = [eye.target[0] - b.pos[0], eye.target[2] - b.pos[2]];
            let flat = d[0].hypot(d[1]);
            let speed = old[0].hypot(old[2]);
            let mut wanted = speed + (flat - speed) * 0.0025;
            let mut up = old[1];
            if flat < 1.0 {
                wanted *= 0.8;
                up *= 0.8;
            }
            let climb = if b.pos[1] - old[1] < eye.target[1] { 1.0 } else { -1.0 };
            let share = wanted / flat.max(1e-6);
            b.vel = [d[0] * share, up + (climb - up) * 0.015, d[1] * share];
            eye.age += 1;
            if eye.age > 80 {
                e.removed = true;
                done.push((b.pos, eye.survives.then(|| eye.item.clone())));
            }
        }
        for (pos, item) in done {
            s.sound(dim, pos, sound::ENTITY_ENDER_EYE_DEATH, 6, 1.0, 1.0, None);
            match item {
                Some(i) => _ = s.drop_item(dim, pos, [0.0, 0.2, 0.0], i, 10),
                None => s.level_event(dim, crate::entity::block_pos(pos), 2003, 0, None),
            }
        }
    }
}
