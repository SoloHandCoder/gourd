//! Bee hives, and what bees do between them and the flowers.
use super::{center, entity, entity_mut, vibration};
use crate::blocks::offset;
use crate::entity::{EntityId, Vec3, distance};
use crate::mobs::save::save;
use crate::server::Server;
use crate::world::World;
use gourd_data::{
    State, block_entity as be, block_in_tag, block_of, enchantment, game_event as g, info, metadata as md, prop, prop_int, prop_on, sound, with,
};
use gourd_protocol::{Nbt, compound};
use gourd_world::{BlockEntity, BlockPos, Dim};
use rand::random_range;

const ROOM: usize = 3;
/// Bees think this often.
const TURN: u32 = 10;
/// Ticks on a flower until a bee has its nectar.
const VISIT: u32 = 400;
/// Tags that belong to the place and moment, not to the bee.
const FORGOTTEN: [&str; 23] = [
    "Air",
    "drop_chances",
    "equipment",
    "Brain",
    "CanPickUpLoot",
    "DeathTime",
    "fall_distance",
    "FallFlying",
    "Fire",
    "HurtTime",
    "LeftHanded",
    "Motion",
    "NoGravity",
    "OnGround",
    "PortalCooldown",
    "Pos",
    "Rotation",
    "sleeping_pos",
    "CannotEnterHiveTicks",
    "hive_pos",
    "Passengers",
    "leash",
    "UUID",
];

/// What a bee has in mind.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bee {
    hive: Option<BlockPos>,
    flower: Option<BlockPos>,
    /// Ticks spent on the flower.
    visited: u32,
    /// Ticks before it goes home, looks for flowers, or looks for a hive again.
    out: u32,
    rest: u32,
    search: u32,
}
fn read_pos(n: &Nbt, key: &str) -> Option<BlockPos> {
    let Some(Nbt::IntArray(v)) = n.get(key) else { return None };
    let &[x, y, z] = &v[..] else { return None };
    Some((x, y, z))
}
impl Bee {
    pub fn read(n: &Nbt) -> Self {
        let out = n.i64("CannotEnterHiveTicks").unwrap_or(0).clamp(0, 12000) as u32;
        Self { hive: read_pos(n, "hive_pos"), flower: read_pos(n, "flower_pos"), out, ..Self::default() }
    }
}
fn bees(b: &BlockEntity) -> &[Nbt] {
    b.nbt.get("bees").map_or(&[], Nbt::as_list)
}
fn resting_time(s: &Server) -> bool {
    s.weather.rain || (12542..23460).contains(&(s.day_time % 24000))
}
/// Smoke of a campfire up to five blocks below calms bees.
fn smoky(w: &World, p: BlockPos) -> bool {
    let lit = |p| block_of(w.get(p)).class == "CampfireBlock" && prop_on(w.get(p), "lit");
    for i in 1..=5 {
        let q = (p.0, p.1 - i, p.2);
        if lit(q) {
            return true;
        }
        if info(w.get(q)).is(gourd_data::flag::FULL_COLLISION) {
            return lit(offset(q, 0));
        }
    }
    false
}

/// Lets bees out. In an `emergency` all of them, by night and through walls; otherwise those whose time is up.
fn release(s: &mut Server, dim: Dim, p: BlockPos, st: State, stored: &mut Vec<Nbt>, emergency: bool) -> Vec<EntityId> {
    let face = prop(st, "facing").and_then(|f| crate::blocks::FACE_NAMES.iter().position(|n| *n == f)).unwrap_or(2);
    let front = offset(p, face);
    let blocked = !gourd_data::shape(info(s.block(dim, front)).collision).is_empty();
    let mut free = vec![];
    if !emergency && (blocked || resting_time(s)) {
        return free;
    }
    let flower = entity(s, dim, p).and_then(|b| read_pos(&b.nbt, "flower_pos"));
    stored.retain(|b| {
        let int = |k| b.i64(k).unwrap_or(0);
        if !emergency && int("ticks_in_hive") <= int("min_ticks_in_hive") {
            return true;
        }
        let mut n = b.get("entity_data").cloned().unwrap_or(compound! {});
        FORGOTTEN.iter().for_each(|k| {
            n.remove(k);
        });
        if n.str("id").is_none() {
            n.set("id", "minecraft:bee");
        }
        let nectar = n.i64("HasNectar") == Some(1);
        if !emergency && nectar {
            n.set("HasNectar", false);
        }
        let out = if blocked { 0.0 } else { 0.9 };
        let (c, f) = (center(p), crate::blocks::FACES[face]);
        n.set("Pos", Nbt::List([c[0] + f.0 as f64 * out, c[1] - 0.3, c[2] + f.2 as f64 * out].map(Nbt::Double).to_vec()));
        n.set("hive_pos", vec![p.0, p.1, p.2]);
        if n.get("flower_pos").is_none()
            && let Some(q) = flower.filter(|_| rand::random::<f32>() < 0.9)
        {
            n.set("flower_pos", vec![q.0, q.1, q.2]);
        }
        // children grow up and parents rest inside as well
        let age = n.i64("Age").unwrap_or(0);
        n.set("Age", (age - age.signum() * int("ticks_in_hive").min(age.abs())) as i32);
        let Some(id) = crate::mobs::spawn_nbt(s, dim, &n) else { return false };
        free.push(id);
        if !emergency && nectar {
            let st = s.block(dim, p);
            let honey = prop_int(st, "honey_level");
            let more = if random_range(0..100) == 0 { 2 } else { 1 };
            if honey < 5 {
                s.set_block(dim, p, with(st, "honey_level", &(honey + more).min(5).to_string()));
            }
        }
        s.block_sound(dim, p, sound::BLOCK_BEEHIVE_EXIT, 1.0, 1.0, None);
        vibration::emit(s, dim, g::BLOCK_CHANGE, center(p), Some(id));
        false
    });
    free
}
/// Everyone out! They blame `player` if they are close.
fn empty(s: &mut Server, dim: Dim, p: BlockPos, st: State, mut stored: Vec<Nbt>, player: Option<EntityId>) {
    let calm = smoky(s.world(dim), p);
    for id in release(s, dim, p, st, &mut stored, true) {
        let Some(pos) = s.body(id).map(|b| b.pos) else { continue };
        let guilty = player.filter(|p| s.players.get(p).is_some_and(|p| p.can_be_hurt() && distance(p.body.pos, pos) <= 4.0));
        if calm {
            if let Some(b) = s.world_mut(dim).devices.bees.get_mut(&id) {
                b.out = 400;
            }
        } else if let (Some(t), Some(m)) = (guilty, s.mob_mut(id)) {
            (m.target, m.grudge, m.anger) = (Some(t), Some(t), random_range(400..800));
        }
    }
}
/// Bees around a hive look for someone to blame.
fn anger(s: &mut Server, dim: Dim, p: BlockPos) {
    let c = center(p);
    let near = |a: Vec3| (a[0] - c[0]).abs() < 8.5 && (a[1] - c[1]).abs() < 6.5 && (a[2] - c[2]).abs() < 8.5;
    let players: Vec<EntityId> = s.players.values().filter(|p| p.body.dim == dim && p.can_be_hurt() && near(p.body.pos)).map(|p| p.body.id).collect();
    if players.is_empty() {
        return;
    }
    let bees: Vec<EntityId> = s.world(dim).devices.bees.keys().copied().filter(|b| s.body(*b).is_some_and(|b| near(b.pos))).collect();
    for id in bees {
        if let Some(m) = s.mob_mut(id).filter(|m| m.target.is_none()) {
            let foe = Some(players[random_range(0..players.len())]);
            (m.target, m.grudge, m.anger) = (foe, foe, random_range(400..800));
        }
    }
}
/// Honey or combs were taken out, by a player or a dispenser.
pub fn harvested(s: &mut Server, dim: Dim, p: BlockPos, player: Option<EntityId>) {
    if smoky(s.world(dim), p) {
        return;
    }
    let st = s.block(dim, p);
    let Some(b) = entity_mut(s, dim, p) else { return };
    let stored = bees(b).to_vec();
    if stored.is_empty() {
        return;
    }
    b.nbt.set("bees", Vec::<Nbt>::new());
    anger(s, dim, p);
    empty(s, dim, p, st, stored, player);
}
/// The hive is gone. Bees stay in the item when it was taken with silk touch.
pub fn broken(s: &mut Server, dim: Dim, p: BlockPos, st: State, b: &BlockEntity) {
    let player = s.actor.and_then(|a| s.players.get(&a));
    if player.is_some_and(|p| p.creative() || crate::stats::enchant(p.inventory.held(), enchantment::SILK_TOUCH) > 0) {
        return;
    }
    let player = player.map(|p| p.body.id);
    empty(s, dim, p, st, bees(b).to_vec(), player);
    anger(s, dim, p);
}
/// Fire next to a hive drives them out.
pub fn neighbour_changed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if !(0..6).any(|f| block_in_tag(s.block(dim, offset(p, f)), "fire")) {
        return;
    }
    let Some(b) = entity_mut(s, dim, p).filter(|b| !bees(b).is_empty()) else { return };
    let stored = bees(b).to_vec();
    b.nbt.set("bees", Vec::<Nbt>::new());
    empty(s, dim, p, st, stored, None);
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    // the time inside counts in steps, so chunks aren't saved all the time
    const STEP: i64 = 20;
    if !(s.tick as i64).wrapping_add(p.0 as i64 + p.2 as i64).rem_euclid(STEP).eq(&0) {
        return;
    }
    let Some(b) = entity_mut(s, dim, p).filter(|b| !bees(b).is_empty()) else { return };
    let mut stored = bees(b).to_vec();
    for b in &mut stored {
        let t = b.i64("ticks_in_hive").unwrap_or(0) + STEP;
        b.set("ticks_in_hive", t as i32);
    }
    release(s, dim, p, st, &mut stored, false);
    if !stored.is_empty() && random_range(0..10) == 0 {
        s.block_sound(dim, p, sound::BLOCK_BEEHIVE_WORK, 1.0, 1.0, None);
    }
    if let Some(b) = entity_mut(s, dim, p) {
        b.nbt.set("bees", stored);
    }
}
/// A bee goes inside. False if there is no room.
fn enter(s: &mut Server, dim: Dim, p: BlockPos, id: EntityId) -> bool {
    let Some(mut n) = s.entity(id).filter(|e| !e.removed).and_then(save) else { return false };
    let flower = read_pos(&n, "flower_pos");
    FORGOTTEN.iter().for_each(|k| {
        n.remove(k);
    });
    let least = if n.i64("HasNectar") == Some(1) { 2400 } else { 600 };
    let Some(b) = entity_mut(s, dim, p).filter(|b| b.kind == be::BEEHIVE && bees(b).len() < ROOM) else { return false };
    let mut all = bees(b).to_vec();
    all.push(compound! { "entity_data" => n, "ticks_in_hive" => 0, "min_ticks_in_hive" => least });
    b.nbt.set("bees", all);
    if let Some(q) = flower {
        b.nbt.set("flower_pos", vec![q.0, q.1, q.2]);
    }
    super::leash::untie_if_tied(s, id);
    s.block_sound(dim, p, sound::BLOCK_BEEHIVE_ENTER, 1.0, 1.0, None);
    vibration::emit(s, dim, g::BLOCK_CHANGE, center(p), Some(id));
    if let Some(e) = s.entity_mut(id) {
        e.removed = true;
    }
    true
}

// ---- bees ----

fn open_hive(w: &World, p: BlockPos) -> bool {
    let hive = w.chunk_at(p).and_then(|c| c.block_entities.get(&p));
    hive.is_some_and(|b| b.kind == be::BEEHIVE && bees(b).len() < ROOM)
}
fn find_hive(w: &World, at: Vec3) -> Option<BlockPos> {
    let c = (at[0].floor() as i32 >> 4, at[2].floor() as i32 >> 4);
    let chunks = crate::chunks::area(c, 2);
    let near = |p: &BlockPos| distance(center(*p), at);
    let all = chunks.into_iter().filter_map(|c| w.chunks.get(&c)).flat_map(|c| c.block_entities.iter()).filter(|(_, b)| b.kind == be::BEEHIVE);
    let all = all.map(|(p, _)| *p).filter(|p| near(p) < 20.0 && open_hive(w, *p));
    all.min_by(|a, b| near(a).total_cmp(&near(b)))
}
fn is_flower(st: State) -> bool {
    block_in_tag(st, "bee_attractive") && !prop_on(st, "waterlogged") && prop(st, "half") != Some("lower")
}
fn find_flower(w: &World, (x, y, z): BlockPos) -> Option<BlockPos> {
    let all = (-5..=5).flat_map(|a| (-5..=5).flat_map(move |b| (-5..=5).map(move |c| (a, b, c))));
    let all = all.filter(|(a, b, c)| is_flower(w.get((x + a, y + b, z + c))));
    all.min_by_key(|(a, b, c)| a * a + b * b + c * c).map(|(a, b, c)| (x + a, y + b, z + c))
}
/// Sends bees to flowers and home again.
pub fn work(s: &mut Server, dim: Dim) {
    let now = s.tick as u32;
    let ids: Vec<EntityId> = s.world(dim).devices.bees.keys().copied().filter(|id| now.wrapping_add(*id as u32).is_multiple_of(TURN)).collect();
    let home = resting_time(s);
    for id in ids {
        let Some(mut bee) = s.world(dim).devices.bees.get(&id).copied() else { continue };
        let Some((e, m)) = s.world(dim).entities.get(&id).filter(|e| !e.removed).and_then(|e| Some((e, e.mob()?))) else {
            s.world_mut(dim).devices.bees.remove(&id);
            continue;
        };
        let busy = !m.alive() || m.target.is_some() || m.ai.panic > 0 || m.love > 0 || m.ai.stung > 0 || e.body.vehicle.is_some();
        let (pos, nectar) = (e.body.pos, e.body.nbt.i64("HasNectar") == Some(1));
        for left in [&mut bee.out, &mut bee.rest, &mut bee.search] {
            *left = left.saturating_sub(TURN);
        }
        let w = s.world(dim);
        let mut errand = None;
        let (mut enters, mut done) = (None, false);
        // a hive in a chunk that isn't loaded may still be there
        if bee.search == 0 && !bee.hive.is_some_and(|h| !w.loaded(h) || open_hive(w, h)) {
            bee.hive = find_hive(w, pos);
            bee.search = 200;
        }
        if busy {
        } else if (home || nectar) && bee.out == 0 {
            if let Some(h) = bee.hive.filter(|h| open_hive(w, *h)) {
                if distance(center(h), pos) < 2.0 { enters = Some(h) } else { errand = Some(center(h)) }
            }
        } else if !nectar && !home && bee.rest == 0 {
            bee.flower = bee.flower.filter(|f| !w.loaded(*f) || is_flower(w.get(*f)));
            if bee.flower.is_none() {
                bee.flower = find_flower(w, crate::entity::block_pos(pos));
                bee.rest = if bee.flower.is_none() { random_range(40..100) } else { 0 };
            }
            if let Some(f) = bee.flower {
                let c = center(f);
                errand = Some([c[0], c[1] + 0.2, c[2]]);
                if distance(c, pos) < 1.5 {
                    bee.visited += TURN;
                    done = bee.visited >= VISIT;
                } else if distance(c, pos) > 32.0 {
                    bee.flower = None;
                }
            }
        }
        if done {
            (bee.visited, bee.rest) = (0, 200);
            s.entity_event(id, 0);
        }
        if nectar && !busy {
            pollinate(s, dim, pos);
        }
        let as_nbt = |p: BlockPos| vec![p.0, p.1, p.2];
        if let Some(b) = s.body_mut(id) {
            if let Some(h) = bee.hive {
                b.nbt.set("hive_pos", as_nbt(h));
            }
            if let Some(f) = bee.flower {
                b.nbt.set("flower_pos", as_nbt(f));
            }
            b.nbt.set("CannotEnterHiveTicks", bee.out as i32);
            if done {
                b.nbt.set("HasNectar", true);
            }
            let has = nectar || done;
            b.meta.set_bit(md::BEE_DATA_FLAGS_ID, 3, has);
        }
        if let Some(m) = s.mob_mut(id) {
            m.ai.errand = errand;
        }
        if let Some(b) = s.world_mut(dim).devices.bees.get_mut(&id) {
            *b = bee;
        }
        if let Some(h) = enters {
            enter(s, dim, h, id);
        }
    }
}
/// Pollen makes the plants below grow.
fn pollinate(s: &mut Server, dim: Dim, pos: Vec3) {
    if random_range(0..30 / TURN as i32) != 0 {
        return;
    }
    let p = crate::entity::block_pos(pos);
    for q in [offset(p, 0), offset(offset(p, 0), 0)] {
        let st = s.block(dim, q);
        let Some(age) = prop(st, "age").and_then(|a| a.parse::<i32>().ok()).filter(|_| block_in_tag(st, "bee_growables")) else { continue };
        let older = block_of(st).props.iter().find(|p| p.name == "age").is_some_and(|p| p.values.iter().any(|v| *v == (age + 1).to_string()));
        if older {
            s.set_block(dim, q, with(st, "age", &(age + 1).to_string()));
            s.level_event(dim, q, 2011, 15, None);
            return;
        }
    }
}
