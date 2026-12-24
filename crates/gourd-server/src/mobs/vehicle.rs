//! Boats, minecarts and riding in general.
use super::Mob;
use super::ai::{forward, yaw_to};
use super::senses::Snap;
use crate::contain::{Culprit, survives};
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::physics::{self, Travel, body_box};
use crate::plugins::hooks;
use crate::server::Server;
use crate::stats::attribute;
use crate::survival::Cause;
use crate::world::World;
use gourd_data::{Aabb, State, attribute as attr, block_in_tag, block_of, entity as e, flag, id_of, info, item, metadata as md, prop, state};
use gourd_protocol::{ItemStack, Nbt, Packet};
use gourd_world::{BlockPos, Dim};

#[derive(Clone, Debug, Default)]
pub struct Vehicle {
    /// Damage taken, heals over time; breaks above 40.
    pub damage: f32,
    pub rocking: i32,
}
pub fn is_vehicle(kind: u16) -> bool {
    is_boat(kind) || gourd_data::entity_type(kind).supers.contains(&"AbstractMinecart")
}
fn is_boat(kind: u16) -> bool {
    gourd_data::entity_type(kind).supers.contains(&"AbstractBoat")
}

/// Does the rider hold the reins? Such mobs are moved by the client of the rider.
pub(super) fn steerable(b: &Body, m: &Mob, rider: Option<&Snap>) -> bool {
    let holds = |i: u16| rider.is_some_and(|r| r.held.contains(&i));
    match b.kind {
        e::PIG => !b.gear[1].is_empty() && holds(item::CARROT_ON_A_STICK),
        e::STRIDER => !b.gear[1].is_empty() && holds(item::WARPED_FUNGUS_ON_A_STICK),
        e::HAPPY_GHAST => !b.gear[0].is_empty(),
        _ => !b.gear[1].is_empty() && m.alive(),
    }
}
/// How high above a vehicle's feet its passengers sit.
fn seat(b: &Body) -> f64 {
    let h = b.ty().height * b.scale;
    match b.kind {
        k if is_vehicle(k) => 0.1875,
        e::HORSE | e::DONKEY | e::MULE | e::SKELETON_HORSE | e::ZOMBIE_HORSE => h - 0.16,
        e::HAPPY_GHAST => h,
        _ => h * 0.9,
    }
}

/// Puts someone on a vehicle or animal.
pub fn mount(s: &mut Server, rider: EntityId, vehicle: EntityId) -> bool {
    let Some(b) = s.body(rider).filter(|b| rider != vehicle && b.vehicle.is_none() && !b.passengers.contains(&vehicle)) else { return false };
    let dim = b.dim;
    // players take the front seat
    let front = s.players.contains_key(&rider);
    let Some(v) = s.body_mut(vehicle).filter(|v| v.dim == dim) else { return false };
    let room = match v.kind {
        e::CAMEL | e::CAMEL_HUSK => 2,
        e::HAPPY_GHAST => 4,
        k if is_boat(k) => 2 - v.ty().name.contains("chest") as usize,
        _ => 1,
    };
    if v.passengers.len() >= room {
        return false;
    }
    if !hooks::mount(s, rider, vehicle) || s.body(rider).is_none_or(|b| b.vehicle.is_some() || b.dim != dim) {
        return false;
    }
    let Some(v) = s.body_mut(vehicle).filter(|v| v.passengers.len() < room) else { return false };
    let first_player = v.passengers.first().copied();
    let at = if front && first_player.is_none_or(|p| !s.players.contains_key(&p)) { 0 } else { usize::MAX };
    let Some(v) = s.body_mut(vehicle) else { return false };
    v.passengers.insert(at.min(v.passengers.len()), rider);
    if let Some(b) = s.body_mut(rider) {
        b.vehicle = Some(vehicle);
        b.vel = [0.0; 3];
    }
    if let (Some(p), Some(v)) = (s.players.get(&rider), s.entity(vehicle))
        && v.mob().is_some()
    {
        // the client moves the animal and has to know how fast it is
        let list = ["movement_speed", "jump_strength", "max_health"].map(|a| (id_of("attribute", a).unwrap_or(0), v.body.attribute(a)));
        let k = Packet::new(gourd_data::packet::play_s2c::UPDATE_ATTRIBUTES).varint(vehicle);
        p.send(k.list(list.into_iter(), |p, (id, v)| p.varint(id as i32).f64(v).varint(0)));
    }
    crate::progress::mounted(s, vehicle);
    true
}

/// Vanilla keeps what a player rode in the player's file, not in the world. Brings it back.
pub fn restore(s: &mut Server, rider: EntityId) {
    let Some(p) = s.players.get_mut(&rider) else { return };
    // so are pearls in the air
    let pearls = p.saved.get("ender_pearls").cloned();
    p.saved.remove("ender_pearls");
    for n in pearls.as_ref().map_or(&[][..], Nbt::as_list) {
        let dim = Dim::ALL.into_iter().find(|d| n.str("ender_pearl_dimension").map(gourd_data::strip_ns) == Some(d.name()));
        super::spawn_nbt(s, dim.unwrap_or(Dim::Overworld), n);
    }
    let Some(p) = s.players.get_mut(&rider) else { return };
    let Some(root) = p.saved.get("RootVehicle").cloned() else { return };
    p.saved.remove("RootVehicle");
    let dim = p.body.dim;
    let Some(n) = root.get("Entity") else { return };
    // after a crash it can already be in the world
    let there = n.get("UUID").and_then(super::save::uuid);
    let there = s.world(dim).entities.values().find(|e| Some(e.body.uuid) == there && !e.removed).map(|e| e.body.id);
    let Some(vehicle) = there.or_else(|| super::spawn_nbt(s, dim, n)) else {
        // not something we know, so vanilla may have it back
        if let Some(p) = s.players.get_mut(&rider) {
            p.saved.set("RootVehicle", root);
        }
        return;
    };
    let seat = root.get("Attach").and_then(super::save::uuid);
    let seat = s.world(dim).entities.values().find(|e| Some(e.body.uuid) == seat).map_or(vehicle, |e| e.body.id);
    mount(s, rider, seat);
}

/// Takes someone off whatever they ride and puts them next to it.
pub fn dismount(s: &mut Server, rider: EntityId) {
    if let Some(v) = s.body(rider).and_then(|b| b.vehicle) {
        hooks::dismount(s, rider, v);
    }
    get_off(s, rider);
}
fn get_off(s: &mut Server, rider: EntityId) {
    let Some(b) = s.body_mut(rider) else { return };
    let Some(vehicle) = b.vehicle else { return };
    let (mut to, half, height) = (b.pos, b.ty().width / 2.0, b.ty().height);
    if let Some(v) = s.body_mut(vehicle) {
        v.passengers.retain(|p| *p != rider);
        let (pos, yaw, dim) = (v.pos, v.yaw, v.dim);
        let (reach, top) = (v.ty().width * v.scale / 2.0 + half + 0.1, v.ty().height * v.scale);
        let w = s.world(dim);
        let empty = |p: Vec3, from: f64, to: f64| {
            physics::is_free(w, Aabb { min: [p[0] - half, p[1] + from, p[2] - half], max: [p[0] + half, p[1] + to, p[2] + half] })
        };
        // left, right, behind, in front; level or one up; else on top
        let sides = [90.0f32, -90.0, 180.0, 0.0].map(|a| forward(yaw + a));
        let mut spots = sides.into_iter().flat_map(|d| [0.0, 1.0].map(|up| [pos[0] + d[0] * reach, pos[1] + up, pos[2] + d[2] * reach]));
        to = spots.find(|p| empty(*p, 1e-3, height) && !empty(*p, -1.0, 0.0)).unwrap_or([pos[0], pos[1] + top, pos[2]]);
    }
    if let Some(p) = s.players.get(&rider) {
        let (yaw, pitch) = (p.body.yaw, p.body.pitch);
        s.teleport(rider, to, yaw, pitch);
    } else if let Some(b) = s.body_mut(rider) {
        b.vehicle = None;
        b.pos = to;
    }
}

/// `MOVE_VEHICLE`: the rider's client moved what it steers.
pub fn move_vehicle(s: &mut Server, player: EntityId, pos: Vec3, yaw: f32, pitch: f32, on_ground: bool) {
    let Some(p) = s.players.get(&player) else { return };
    let Some(v) = p.body.vehicle.and_then(|v| s.entity(v)) else { return };
    let b = &v.body;
    let steers = b.passengers.first() == Some(&player)
        && match &v.kind {
            Kind::Vehicle(_) => is_boat(b.kind),
            Kind::Mob(m) => steerable(b, m, Some(&Snap::of(&p.body))),
            _ => false,
        };
    let sane = pos.iter().all(|c| c.is_finite() && c.abs() < 3.2E7) && yaw.is_finite() && pitch.is_finite();
    let id = b.id;
    let from = b.pos;
    let may = steers && sane && crate::guard::vehicle_moves(s, player, id, pos);
    if !may || from != pos && !hooks::ride_move(s, player, id, from, pos) {
        let (Some(p), Some(b)) = (s.players.get(&player), s.body(id)) else { return };
        let k = Packet::new(gourd_data::packet::play_s2c::MOVE_VEHICLE);
        return p.send(b.pos.into_iter().fold(k, Packet::f64).f32(b.yaw).f32(b.pitch));
    }
    let living = crate::survival::is_living(s, id);
    let from = s.body(id).map_or(pos, |b| b.pos);
    if let Some(p) = s.players.get_mut(&player) {
        p.vitals.last_step = std::array::from_fn(|i| pos[i] - from[i]);
    }
    let Some(b) = s.body_mut(id) else { return };
    // velocity would be sent back to the rider's client, which adds it to its own
    b.vel = [0.0; 3];
    let falls = living && b.kind != e::HAPPY_GHAST;
    b.fall_distance = if falls { b.fall_distance + (b.pos[1] - pos[1]).max(0.0) } else { 0.0 };
    (b.pos, b.yaw, b.head_yaw, b.pitch, b.on_ground) = (pos, yaw, yaw, pitch.clamp(-90.0, 90.0), on_ground);
    if on_ground && b.fall_distance > 0.0 {
        // whoever sits on it feels the landing too
        let (fallen, riders) = (b.fall_distance, b.passengers.clone());
        crate::survival::land(s, id);
        for r in riders {
            if let Some(b) = s.body_mut(r) {
                b.fall_distance = fallen;
            }
            crate::survival::land(s, r);
        }
    }
}
pub fn paddle(s: &mut Server, player: EntityId, left: bool, right: bool) {
    if let Some(b) = s.players.get(&player).and_then(|p| p.body.vehicle).and_then(|v| s.body_mut(v)).filter(|b| is_boat(b.kind)) {
        b.meta.set(md::ABSTRACT_BOAT_DATA_ID_PADDLE_LEFT, |p| p.bool(left));
        b.meta.set(md::ABSTRACT_BOAT_DATA_ID_PADDLE_RIGHT, |p| p.bool(right));
    }
}

/// A player hits a boat or minecart. False if `target` is something else.
pub fn attack(s: &mut Server, player: EntityId, target: EntityId) -> bool {
    let Some(p) = s.players.get(&player) else { return false };
    let (creative, dim, eye) = (p.creative(), p.body.dim, p.body.eye());
    let may = !p.dead && p.gamemode != crate::player::GameMode::Spectator;
    let charge = crate::combat::charge(p.vitals.swing, attribute(&p.body, attr::ATTACK_SPEED));
    let damage = attribute(&p.body, attr::ATTACK_DAMAGE) as f32 * (0.2 + charge * charge * 0.8);
    let Some(entity) = s.entity(target).filter(|e| matches!(e.kind, Kind::Vehicle(_))) else { return false };
    if may && entity.body.dim == dim && distance(eye, entity.body.pos) <= 7.0 {
        s.players.get_mut(&player).unwrap().vitals.swing = 0;
        let cause = Cause::by(gourd_data::damage_type::PLAYER_ATTACK, player);
        if let Some(damage) = crate::survival::ask_damage(s, target, damage, cause).filter(|d| *d > 0.0) {
            hurt(s, target, damage, creative);
        }
    }
    true
}
pub fn is_one(s: &Server, id: EntityId) -> bool {
    s.entity(id).is_some_and(|e| matches!(e.kind, Kind::Vehicle(_)))
}
/// Damages a boat or minecart until it breaks and drops itself and what it carries. In creative mode it is just gone.
pub fn hurt(s: &mut Server, id: EntityId, damage: f32, creative: bool) {
    let Some(entity) = s.entity_mut(id).filter(|e| !e.removed) else { return };
    let Kind::Vehicle(v) = &mut entity.kind else { return };
    v.damage += damage * 10.0;
    v.rocking = 10;
    let broken = v.damage > 40.0;
    if !creative && !broken {
        return;
    }
    entity.removed = true;
    let (dim, pos, kind) = (entity.body.dim, entity.body.pos, entity.body.kind);
    for p in entity.body.passengers.clone() {
        dismount(s, p);
    }
    if !s.rules.entity_drops {
        return;
    }
    crate::cargo::spill(s, id);
    if let Some(i) = id_of("item", gourd_data::entity_type(kind).name).filter(|_| !creative) {
        s.drop_item(dim, pos, [0.0, 0.1, 0.0], ItemStack::new(i, 1), 10);
    }
}

/// Puts a boat or minecart into the world.
pub fn place(s: &mut Server, dim: gourd_world::Dim, pos: Vec3, yaw: f32, kind: u16) -> EntityId {
    let mut b = Body::new(kind, dim, pos);
    b.yaw = yaw;
    s.spawn(b, Kind::Vehicle(Vehicle::default()))
}

pub fn tick(s: &mut Server) {
    // riders that want to get off, or whose vehicle is gone
    let off = s.players.values().filter(|p| p.body.vehicle.is_some_and(|v| p.sneaking || p.dead || s.body(v).is_none_or(|v| v.dim != p.body.dim)));
    for id in off.map(|p| p.body.id).collect::<Vec<_>>() {
        // those who only want to can be refused
        let wants = |p: &&crate::player::Player| !p.dead && p.body.vehicle.and_then(|v| s.body(v)).is_some_and(|v| v.dim == p.body.dim);
        match s.players.get(&id).filter(wants).and_then(|p| p.body.vehicle) {
            Some(v) => s.contained(Culprit::Player(id), |s| {
                if hooks::dismount(s, id, v) {
                    get_off(s, id);
                }
            }),
            None => dismount(s, id),
        }
    }
    let watched = hooks::hears(s, gourd_plugin_types::EventKind::RideMove);
    let mut rolled = vec![];
    let mut boarding = vec![];
    for i in 0..s.worlds.len() {
        let mut carts = vec![];
        let w = &mut s.worlds[i];
        let ids: Vec<EntityId> = w.entities.values().filter(|e| matches!(e.kind, Kind::Vehicle(_)) && !e.removed).map(|e| e.body.id).collect();
        for id in ids {
            let ok = survives(|| {
                w.with_entity(id, |w, entity| {
                    let b = &mut entity.body;
                    if matches!(b.kind, e::MINECART | e::HOPPER_MINECART) {
                        carts.push(id);
                    }
                    if let Kind::Vehicle(v) = &mut entity.kind {
                        v.rocking = (v.rocking - 1).max(0);
                        v.damage = (v.damage - 1.0).max(0.0);
                        b.meta.set(md::VEHICLE_ENTITY_DATA_ID_HURT, |p| p.varint(v.rocking));
                        b.meta.set(md::VEHICLE_ENTITY_DATA_ID_DAMAGE, |p| p.f32(v.damage));
                    }
                    let driver = b.passengers.first().and_then(|p| s.players.get(p));
                    if w.chunks.contains_key(&b.chunk()) {
                        match is_boat(b.kind) {
                            true if driver.is_some() => {} // moved by the client
                            true => drift(w, b),
                            false => {
                                let from = b.pos;
                                roll(w, b, driver.filter(|p| p.input & 1 != 0).map(|p| forward(p.body.yaw)));
                                rolled.extend(driver.filter(|_| watched && from != b.pos).map(|p| (p.body.id, id, from, b.pos)));
                            }
                        }
                    }
                    // animals and monsters that touch it get in
                    let moving = is_boat(b.kind) || b.kind == e::MINECART && b.vel[0].hypot(b.vel[2]) > 0.1;
                    if moving && b.passengers.is_empty() && (b.age + id as u32).is_multiple_of(5) {
                        let fits = |o: &&crate::entity::Entity| {
                            let t = o.body.ty();
                            let near = distance(o.body.pos, b.pos) < 0.9 && o.body.vehicle.is_none();
                            near && o.mob().is_some_and(Mob::alive) && t.width < 1.3 && !t.category.contains("water") && t.name != "iron_golem"
                        };
                        boarding.extend(w.entities.values().find(fits).map(|o| (o.body.id, id)));
                    }
                    entity.removed |= b.pos[1] < (w.dim.min_y() - 64) as f64;
                });
            });
            if !ok {
                w.faulty.push(id);
            }
        }
        seat_passengers(s, i);
        let dim = s.worlds[i].dim;
        crate::cargo::tick_carts(s, dim, &carts);
    }
    for (rider, cart, from, to) in rolled {
        s.contained(Culprit::Player(rider), |s| {
            if !hooks::ride_move(s, rider, cart, from, to)
                && let Some(b) = s.body_mut(cart)
            {
                (b.pos, b.vel) = (from, [0.0; 3]);
            }
        });
    }
    for (rider, vehicle) in boarding {
        mount(s, rider, vehicle);
    }
}
fn seat_passengers(s: &mut Server, world: usize) {
    let mut seats = vec![];
    for b in s.worlds[world].entities.values().map(|e| &e.body).filter(|b| !b.passengers.is_empty()) {
        for (i, p) in b.passengers.iter().enumerate() {
            let back = if b.passengers.len() > 1 { 0.2 - 0.8 * i as f64 } else { 0.0 };
            let d = forward(b.yaw);
            seats.push((b.id, *p, [b.pos[0] + d[0] * back, b.pos[1] + seat(b), b.pos[2] + d[2] * back]));
        }
    }
    // whoever rode something that is gone now has to walk
    let w = &s.worlds[world];
    let lost = |e: &&crate::entity::Entity| e.body.vehicle.is_some_and(|v| w.entities.get(&v).is_none_or(|v| v.removed));
    let lost: Vec<EntityId> = w.entities.values().filter(lost).map(|e| e.body.id).collect();
    for id in lost {
        dismount(s, id);
    }
    for (vehicle, rider, mut pos) in seats {
        if s.players.contains_key(&rider) {
            pos[1] -= 0.6;
        }
        match s.body_mut(rider).filter(|r| r.vehicle == Some(vehicle)) {
            Some(b) => (b.pos, b.fall_distance) = (pos, 0.0),
            None => {
                if let Some(v) = s.body_mut(vehicle) {
                    v.passengers.retain(|p| *p != rider);
                }
            }
        }
    }
}

/// A boat nobody steers.
fn drift(w: &World, b: &mut Body) {
    let m = physics::medium(w, b);
    if m.water > 0.0 {
        b.vel[1] = (b.vel[1] + (m.water - 0.35).clamp(-0.05, 0.05)) * 0.75;
        b.vel = [(b.vel[0] + m.flow[0] * 0.01) * 0.9, b.vel[1], (b.vel[2] + m.flow[2] * 0.01) * 0.9];
        physics::move_body(w, b, 0.0);
    } else if !b.on_ground || b.vel[0] != 0.0 || b.vel[2] != 0.0 || b.age.is_multiple_of(10) {
        physics::travel(w, b, &m, Travel { gravity: 0.04, step: 0.0, ..Travel::default() });
    }
    b.fall_distance = 0.0;
}

/// The two ends of a rail, relative to its block; -1 in the middle where it goes down.
fn ends(shape: &str) -> [[i32; 3]; 2] {
    match shape {
        "east_west" => [[-1, 0, 0], [1, 0, 0]],
        "ascending_east" => [[-1, -1, 0], [1, 0, 0]],
        "ascending_west" => [[-1, 0, 0], [1, -1, 0]],
        "ascending_north" => [[0, 0, -1], [0, -1, 1]],
        "ascending_south" => [[0, -1, -1], [0, 0, 1]],
        "south_east" => [[0, 0, 1], [1, 0, 0]],
        "south_west" => [[0, 0, 1], [-1, 0, 0]],
        "north_west" => [[0, 0, -1], [-1, 0, 0]],
        "north_east" => [[0, 0, -1], [1, 0, 0]],
        _ => [[0, 0, -1], [0, 0, 1]],
    }
}
fn is_rail(s: State) -> bool {
    block_in_tag(s, "rails")
}
/// Height of the track at a horizontal position in or next to block `at`.
fn track_height(w: &World, at: BlockPos, x: f64, z: f64) -> Option<f64> {
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    let y = [at.1, at.1 + 1, at.1 - 1].into_iter().find(|y| is_rail(w.get((bx, *y, bz))))?;
    let (fx, fz) = (x - bx as f64, z - bz as f64);
    let rise = match prop(w.get((bx, y, bz)), "shape")? {
        "ascending_east" => fx,
        "ascending_west" => 1.0 - fx,
        "ascending_north" => 1.0 - fz,
        "ascending_south" => fz,
        _ => 0.0,
    };
    Some(y as f64 + 0.0625 + rise)
}

/// Minecart physics; `push` is where a rider presses forward to.
fn roll(w: &World, b: &mut Body, push: Option<Vec3>) {
    const MAX: f64 = 0.4;
    b.fall_distance = 0.0;
    let mut at = b.block_pos();
    if is_rail(w.get((at.0, at.1 - 1, at.2))) {
        at.1 -= 1;
    }
    let rail = w.get(at);
    if !is_rail(rail) {
        b.vel = [b.vel[0].clamp(-MAX, MAX), b.vel[1] - 0.04, b.vel[2].clamp(-MAX, MAX)];
        physics::move_body(w, b, 0.0);
        b.fall_distance = 0.0;
        let f = if b.on_ground { 0.5 } else { 0.95 };
        b.vel = [b.vel[0] * f, b.vel[1] * 0.95, b.vel[2] * f];
        return;
    }
    let [a, c] = ends(prop(rail, "shape").unwrap_or("north_south"));
    let booster = block_of(rail).name == "powered_rail";
    let powered = gourd_data::prop_on(rail, "powered");
    // gravity on slopes
    for end in [a, c].iter().filter(|e| e[1] < 0) {
        b.vel[0] += end[0] as f64 * 0.0078125;
        b.vel[2] += end[2] as f64 * 0.0078125;
    }
    if let Some(d) = push.filter(|_| b.vel[0].hypot(b.vel[2]) < 0.1) {
        b.vel[0] += d[0] * 0.001;
        b.vel[2] += d[2] * 0.001;
    }
    // only movement along the rail is left
    let mut speed = b.vel[0].hypot(b.vel[2]).min(2.0);
    if booster && !powered {
        speed = if speed < 0.03 { 0.0 } else { speed * 0.5 };
    }
    let line = [(c[0] - a[0]) as f64 * 0.5, (c[2] - a[2]) as f64 * 0.5];
    let len = line[0].hypot(line[1]);
    let sign = if line[0] * b.vel[0] + line[1] * b.vel[2] < 0.0 { -1.0 } else { 1.0 };
    let dir = line.map(|l| l / len * sign);
    // snap to the line between the ends
    let start = [at.0 as f64 + 0.5 + a[0] as f64 * 0.5, at.2 as f64 + 0.5 + a[2] as f64 * 0.5];
    let along = ((b.pos[0] - start[0]) * line[0] + (b.pos[2] - start[1]) * line[1]) / (len * len);
    let step = speed.min(MAX) * if b.passengers.is_empty() { 1.0 } else { 0.75 };
    let to: [f64; 2] = std::array::from_fn(|i| start[i] + line[i] * along + dir[i] * step);
    let y = track_height(w, at, to[0], to[1]);
    let own = body_box(b);
    let shift = [dir[0] * step, dir[1] * step];
    let ahead = Aabb {
        min: [own.min[0] + shift[0], own.min[1] + 0.51, own.min[2] + shift[1]],
        max: [own.max[0] + shift[0], own.max[1], own.max[2] + shift[1]],
    };
    if y.is_none() && !physics::is_free(w, ahead) {
        // the track ends at a wall
        speed = 0.0;
    } else {
        b.pos = [to[0], y.unwrap_or(b.pos[1]), to[1]];
    }
    b.on_ground = true;
    b.vel = [dir[0] * speed, 0.0, dir[1] * speed];
    // round the corner
    let now = b.block_pos();
    if (now.0, now.2) != (at.0, at.2) {
        b.vel = [speed * (now.0 - at.0) as f64, 0.0, speed * (now.2 - at.2) as f64];
    }
    let drag = match () {
        // the fuller, the sooner it stops
        _ if !b.cargo.is_empty() => 0.98 + (15 - crate::redstone::fullness(b.cargo.iter()) as i32) as f64 * 0.001,
        _ if b.passengers.is_empty() => 0.96,
        _ => 0.997,
    };
    b.vel = b.vel.map(|v| v * drag);
    if booster && powered {
        if speed > 0.01 {
            let boost = 1.0 + 0.06 / speed;
            b.vel = b.vel.map(|v| v * boost);
        } else {
            // a block at one end pushes a standing cart off
            for (end, sign) in [(a, 1.0), (c, -1.0)] {
                if info(w.get((at.0 + end[0], at.1, at.2 + end[2]))).is(flag::FULL_COLLISION) {
                    b.vel = [line[0] * sign * 0.04, 0.0, line[1] * sign * 0.04];
                }
            }
        }
    }
    if speed > 0.01 {
        // carts are modelled sideways
        b.yaw = yaw_to([0.0; 3], b.vel) + 90.0;
    }
}

/// Right click with a boat, on water or land.
pub fn launch(s: &mut Server, player: EntityId, kind: u16) -> bool {
    let Some(p) = s.players.get(&player) else { return false };
    let (dim, eye, look, yaw) = (p.body.dim, p.body.eye(), p.body.look(), p.body.yaw);
    // the surface of a fluid counts as a block
    let solid = |st: State| info(if info(st).fluid_source() { state::STONE } else { st }).outline;
    let w = s.world(dim);
    let Some((_, _, at)) = physics::cast(w, eye, look.map(|c| c * 5.0), solid) else { return false };
    let half = gourd_data::entity_type(kind).width / 2.0;
    if !physics::is_free(w, Aabb { min: [at[0] - half, at[1] + 0.01, at[2] - half], max: [at[0] + half, at[1] + 0.56, at[2] + half] }) {
        return false;
    }
    place(s, dim, at, yaw, kind);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{parse_state, state};
    use gourd_world::{Dim, Flat, Generator};

    #[test]
    fn minecart_rides_track() {
        let mut w = World::new(Dim::Overworld);
        for x in -1..3 {
            for z in -1..3 {
                w.chunks.insert((x, z), Flat.generate(Dim::Overworld, (x, z)));
            }
        }
        let rail = |s: &str| parse_state(&format!("rail[shape={s}]")).unwrap();
        // east along x, a corner to the south, then up a slope
        (0..10).for_each(|x| _ = w.set_raw((x, -60, 0), parse_state("powered_rail[shape=east_west,powered=true]").unwrap()));
        w.set_raw((10, -60, 0), rail("south_west"));
        (1..8).for_each(|z| _ = w.set_raw((10, -60, z), rail("north_south")));
        w.set_raw((10, -60, 8), rail("ascending_south"));
        (9..30).for_each(|z| _ = (w.set_raw((10, -60, z), state::STONE), w.set_raw((10, -59, z), rail("north_south"))));
        let mut b = Body::new(e::MINECART, Dim::Overworld, [0.5, -60.0, 0.5]);
        b.vel = [0.1, 0.0, 0.0];
        for _ in 0..80 {
            roll(&w, &mut b, None);
        }
        assert!((b.pos[0] - 10.5).abs() < 0.01 && b.pos[2] > 9.0, "{:?} {:?}", b.pos, b.vel);
        assert!((b.pos[1] + 58.9375).abs() < 0.01, "{:?}", b.pos);
    }
}
