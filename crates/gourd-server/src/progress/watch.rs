//! Achievements nobody announces, found by watching players from tick to tick, and helpers for events with more to them
//! than one trigger.
use super::{Blow, Facts, Kind, Stat, award, count, same, trigger, used};
use crate::entity::{Body, EntityId, Vec3, distance};
use crate::server::Server;
use crate::survival::{Cause, submerged};
use gourd_data::{State, block_in_tag, block_of, effect, entity as e, in_tag, info};
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};

/// What was seen of a player last tick.
#[derive(Default)]
pub struct Watched {
    /// Empty at first, so that everything a joining player has counts as new.
    items: Vec<ItemStack>,
    /// The vehicle, and where the player was on it.
    ride: Option<(EntityId, Vec3)>,
    /// Where a ride through lava began.
    lava: Option<Vec3>,
    /// Where the player began to float, and the tick.
    float: Option<(Vec3, u32)>,
    /// Where a fall began.
    fall: Option<Vec3>,
    /// Where the player was when an explosion threw them, and what exploded.
    blast: Option<(Vec3, Option<Box<Body>>)>,
    /// Where the player left the overworld for the nether.
    nether: Option<Vec3>,
}
impl Watched {
    pub fn forget_items(&mut self) {
        self.items.clear();
    }
}

fn cm(distance: f64) -> i32 {
    (distance * 100.0).round().clamp(0.0, 1e6) as i32
}

pub fn tick(s: &mut Server, id: EntityId) {
    time(s, id);
    let Some(p) = s.players.get(&id).filter(|p| !p.dead) else { return };
    let age = p.body.age;
    trigger(s, id, "tick", Facts::default());
    items(s, id);
    floating(s, id);
    falling(s, id);
    riding(s, id);
    if age.is_multiple_of(20) {
        trigger(s, id, "location", Facts::default());
    }
    let Some(p) = s.players.get(&id) else { return };
    if p.progress.waits_for("enter_block") {
        for state in touched(s, &p.body) {
            trigger(s, id, "enter_block", Facts { block: state, ..Default::default() });
        }
    }
    let Some(p) = s.players.get(&id) else { return };
    if let Some(u) = p.vitals.using.filter(|_| p.progress.waits_for("using_item")) {
        let i = p.inventory.slots[p.inventory.hand_slot(u.hand)].clone();
        trigger(s, id, "using_item", Facts { item: Some(&i), number: u.ticks as i64, ..Default::default() });
    }
}

fn time(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let ticks = [
        ("play_time", true),
        ("total_world_time", true),
        ("time_since_death", !p.dead),
        ("sneak_time", !p.dead && p.sneaking),
        ("time_since_rest", !p.dead && p.vitals.sleeping.is_none()),
    ];
    for (stat, _) in ticks.into_iter().filter(|t| t.1) {
        count(s, id, stat, 1);
    }
}

/// New items in the inventory. The crafting grid does not count.
fn items(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let (now, seen) = (&p.inventory.slots, &mut p.progress.watched.items);
    seen.resize(now.len(), ItemStack::EMPTY);
    let mut new = vec![];
    for (now, seen) in now.iter().zip(seen).skip(5) {
        if !same(now, seen) {
            seen.clone_from(now);
            if !now.is_empty() {
                new.push(now.clone());
            }
        }
    }
    for i in new {
        trigger(s, id, "inventory_changed", Facts { item: Some(&i), ..Default::default() });
    }
}

fn floating(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let (floats, pos, age) = (crate::effects::has(&p.body, effect::LEVITATION), p.body.pos, p.body.age);
    let start = &mut p.progress.watched.float;
    if !floats {
        *start = None;
        return;
    }
    let (from, since) = *start.get_or_insert((pos, age));
    trigger(s, id, "levitation", Facts { from: Some(from), number: (age - since) as i64, ..Default::default() });
}

fn falling(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let (falls, pos, w) = (p.body.fall_distance > 0.0, p.body.pos, &mut p.progress.watched);
    if falls && w.fall.is_none() {
        w.fall = Some(pos);
        if let Some((from, cause)) = w.blast.take().filter(|b| b.0[1] <= pos[1]) {
            trigger(s, id, "fall_after_explosion", Facts { from: Some(from), body: cause.as_deref(), ..Default::default() });
        }
    } else if !falls && let Some(from) = w.fall.take() {
        w.blast = None;
        trigger(s, id, "fall_from_height", Facts { from: Some(from), ..Default::default() });
    }
}
/// An explosion pushes a player.
pub fn blasted(s: &mut Server, id: EntityId, by: Option<EntityId>) {
    let cause = by.and_then(|b| s.body(b)).map(|b| Box::new(b.clone()));
    if let Some(p) = s.players.get_mut(&id) {
        p.progress.watched.blast = Some((p.body.pos, cause));
        p.progress.watched.fall = None;
    }
}

fn riding(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let (pos, dim) = (p.body.pos, p.body.dim);
    let last = std::mem::replace(&mut p.progress.watched.ride, p.body.vehicle.map(|v| (v, pos)));
    let Some(vehicle) = p.body.vehicle else {
        p.progress.watched.lava = None;
        return;
    };
    let Some(b) = s.body(vehicle) else { return };
    let ty = b.ty();
    let stat = match b.kind {
        e::PIG => "pig_one_cm",
        e::STRIDER => "strider_one_cm",
        e::HAPPY_GHAST => "happy_ghast_one_cm",
        _ if ty.name.contains("minecart") => "minecart_one_cm",
        _ if ty.name.ends_with("boat") || ty.name.ends_with("raft") => "boat_one_cm",
        _ if ty.name.contains("nautilus") => "nautilus_one_cm",
        _ => "horse_one_cm",
    };
    let hot = info(s.block(dim, b.block_pos())).fluid_kind() == 2;
    if let Some((_, from)) = last.filter(|l| l.0 == vehicle) {
        count(s, id, stat, cm(distance(from, pos)));
    }
    let Some(p) = s.players.get_mut(&id) else { return };
    if !hot {
        p.progress.watched.lava = None;
        return;
    }
    let from = *p.progress.watched.lava.get_or_insert(pos);
    trigger(s, id, "ride_entity_in_lava", Facts { from: Some(from), ..Default::default() });
}

/// Different blocks a body is in.
fn touched(s: &Server, b: &Body) -> Vec<State> {
    let mut out = vec![];
    in_blocks(b, |p| {
        let state = s.block(b.dim, p);
        if state != 0 && !out.contains(&state) {
            out.push(state);
        }
    });
    out
}
fn in_blocks(b: &Body, mut f: impl FnMut(BlockPos)) {
    let area = crate::physics::body_box(b);
    let (lo, hi) = (crate::entity::block_pos(area.min.map(|c| c + 1e-5)), crate::entity::block_pos(area.max.map(|c| c - 1e-5)));
    for x in lo.0..=hi.0 {
        for y in lo.1..=hi.1 {
            (lo.2..=hi.2).for_each(|z| f((x, y, z)));
        }
    }
}

/// A player moved by itself.
pub fn moved(s: &mut Server, id: EntityId, from: Vec3, to: Vec3, jumped: bool) {
    let Some(p) = s.players.get(&id).filter(|p| p.body.vehicle.is_none()) else { return };
    let (b, w) = (&p.body, s.world(p.body.dim));
    let (flat, all) = (cm((to[0] - from[0]).hypot(to[2] - from[2])), cm(distance(from, to)));
    let under = submerged(w, b.eye(), 1);
    let state = w.get(b.block_pos());
    let (stat, amount) = match () {
        _ if p.vitals.sleeping.is_some() => ("", 0),
        _ if under && p.sprinting => ("swim_one_cm", all),
        _ if under => ("walk_under_water_one_cm", all),
        _ if info(state).fluid_kind() == 1 => ("walk_on_water_one_cm", flat),
        _ if block_in_tag(state, "climbable") => ("climb_one_cm", if to[1] > from[1] { cm(to[1] - from[1]) } else { 0 }),
        _ if b.on_ground && p.sprinting => ("sprint_one_cm", flat),
        _ if b.on_ground && p.sneaking => ("crouch_one_cm", flat),
        _ if b.on_ground => ("walk_one_cm", flat),
        _ if p.vitals.gliding.is_some() => ("aviate_one_cm", all),
        _ => ("fly_one_cm", if flat > 25 { flat } else { 0 }),
    };
    // pressed against the side of honey while falling
    let mut honey = None;
    if !b.on_ground && to[1] - from[1] < -0.08 {
        in_blocks(b, |q| {
            let (x, z) = ((q.0 as f64 + 0.5 - to[0]).abs(), (q.2 as f64 + 0.5 - to[2]).abs());
            let state = w.get(q);
            if block_of(state).name == "honey_block" && to[1] <= q.1 as f64 + 0.9375 && x.max(z) + 1e-7 > 0.4375 + b.ty().width / 2.0 {
                honey = Some(state);
            }
        });
    }
    if amount > 0 {
        count(s, id, stat, amount);
    }
    if jumped {
        count(s, id, "jump", 1);
    }
    if let Some(block) = honey {
        trigger(s, id, "slide_down_block", Facts { block, ..Default::default() });
    }
}
/// A player hits the ground.
pub fn landed(s: &mut Server, id: EntityId, fell: f64) {
    if fell >= 2.0 {
        count(s, id, "fall_one_cm", cm(fell));
    }
}

/// A player went from one dimension to another; `left` is where it was before.
pub fn changed_dim(s: &mut Server, id: EntityId, from: Dim, to: Dim, left: Vec3) {
    trigger(s, id, "changed_dimension", Facts { dims: Some((from, to)), ..Default::default() });
    let Some(p) = s.players.get_mut(&id) else { return };
    let nether = &mut p.progress.watched.nether;
    match (from, to) {
        (Dim::Overworld, Dim::Nether) => *nether = Some(left),
        (Dim::Nether, Dim::Overworld) => {
            if let Some(from) = nether.take() {
                trigger(s, id, "nether_travel", Facts { from: Some(from), ..Default::default() });
            }
        }
        _ => {}
    }
}

/// Something was built or called into the world; whoever is within `range` of it did that.
pub fn summoned(s: &mut Server, new: EntityId, range: f64) {
    let Some((dim, area)) = s.body(new).map(|b| (b.dim, crate::physics::body_box(b))) else { return };
    let near = |b: &Body| {
        let own = crate::physics::body_box(b);
        b.dim == dim && (0..3).all(|i| own.min[i] < area.max[i] + range && own.max[i] > area.min[i] - range)
    };
    let players: Vec<_> = s.players.iter().filter(|(_, p)| near(&p.body)).map(|(id, _)| *id).collect();
    for p in players {
        trigger(s, p, "summoned_entity", Facts { entity: Some(new), ..Default::default() });
    }
}

/// An item did something to a block. `held` is what it was before.
pub fn used_on(s: &mut Server, id: EntityId, held: &ItemStack, at: BlockPos) {
    if held.is_empty() {
        return;
    }
    used(s, id, held.id);
    let block = s.players.get(&id).map_or(0, |p| s.block(p.body.dim, at));
    trigger(s, id, "item_used_on_block", Facts { item: Some(held), pos: Some(at), block, ..Default::default() });
}
/// A block did something by itself when it was clicked.
pub fn clicked(s: &mut Server, id: EntityId, at: BlockPos, block: State) {
    let f = Facts { pos: Some(at), block, ..Default::default() };
    trigger(s, id, "default_block_use", f.clone());
    trigger(s, id, "any_block_use", f);
    let b = block_of(block);
    let stat = match b.name {
        "crafting_table" | "furnace" | "blast_furnace" | "smoker" | "lectern" | "cartography_table" | "loom" | "stonecutter" | "grindstone"
        | "smithing_table" | "beacon" => format!("interact_with_{}", b.name),
        "brewing_stand" => "interact_with_brewingstand".into(),
        "dropper" | "hopper" | "dispenser" => format!("inspect_{}", b.name),
        "trapped_chest" => "trigger_trapped_chest".into(),
        "ender_chest" => "open_enderchest".into(),
        "barrel" => "open_barrel".into(),
        "note_block" => "tune_noteblock".into(),
        "bell" => "bell_ring".into(),
        n if n.ends_with("anvil") => "interact_with_anvil".into(),
        n if n.ends_with("shulker_box") => "open_shulker_box".into(),
        n if n.ends_with("chest") => "open_chest".into(),
        _ => return,
    };
    count(s, id, &stat, 1);
}
/// A player placed a block, or poured one out of a bucket.
pub fn placed(s: &mut Server, id: EntityId, item: &ItemStack, at: BlockPos) {
    let block = s.players.get(&id).map_or(0, |p| s.block(p.body.dim, at));
    trigger(s, id, "placed_block", Facts { item: Some(item), pos: Some(at), block, ..Default::default() });
}
/// A player broke a block and could harvest it.
pub fn harvested(s: &mut Server, id: EntityId, at: BlockPos, block: State, tool: &ItemStack) {
    award(s, id, Stat::new(Kind::Mined, block_of(block).id), 1);
    if block_in_tag(block, "beehives") {
        let dim = s.players[&id].body.dim;
        let nbt = s.world(dim).chunk_at(at).and_then(|c| c.block_entities.get(&at)).and_then(|b| b.nbt.get("bees"));
        let bees = nbt.map_or(0, |b| b.as_list().len());
        trigger(s, id, "bee_nest_destroyed", Facts { item: Some(tool), pos: Some(at), block, number: bees as i64, ..Default::default() });
    }
}
/// Something was made by a player: `from` are the ingredients.
pub fn made(s: &mut Server, id: EntityId, recipe: Option<&str>, item: &ItemStack, from: &[ItemStack]) {
    award(s, id, Stat::new(Kind::Crafted, item.id), item.count);
    if let Some(name) = recipe {
        used_recipe(s, id, name, from);
    }
    crate::plugins::hooks::craft(s, id, item);
}
/// Whoever uses a recipe knows it from then on.
pub fn used_recipe(s: &mut Server, id: EntityId, name: &str, from: &[ItemStack]) {
    super::recipes::unlock(s, id, [name]);
    trigger(s, id, "recipe_crafted", Facts { name, items: Some(from), ..Default::default() });
}

/// Numbers of one hit.
pub struct Harm {
    /// Health the target had less afterwards.
    pub lost: f32,
    pub dealt: f32,
    pub taken: f32,
    /// Part of `taken` that only cost absorption.
    pub absorbed: f32,
    pub blocked: bool,
}
fn tenths(f: f32) -> i32 {
    (f * 10.0).round().min(1e8) as i32
}
/// The resistance effect took away some damage.
pub fn resisted(s: &mut Server, target: EntityId, cause: Cause, amount: f32) {
    if s.players.contains_key(&target) {
        count(s, target, "damage_resisted", tenths(amount));
    } else if let Some(a) = cause.attacker {
        count(s, a, "damage_dealt_resisted", tenths(amount));
    }
}
/// Something living was hurt, or a shield saved it.
pub fn hurt(s: &mut Server, target: EntityId, cause: Cause, h: Harm) {
    let blow = Some(Blow { cause, dealt: h.dealt, taken: h.taken, blocked: h.blocked });
    if s.players.contains_key(&target) {
        if h.blocked {
            count(s, target, "damage_blocked_by_shield", tenths(h.dealt));
        }
        count(s, target, "damage_taken", tenths(h.taken - h.absorbed));
        count(s, target, "damage_absorbed", tenths(h.absorbed));
        trigger(s, target, "entity_hurt_player", Facts { blow, entity: cause.attacker, ..Default::default() });
    }
    if let Some(a) = cause.attacker.filter(|a| *a != target && s.players.contains_key(a)) {
        if cause.direct == Some(a) {
            count(s, a, "damage_dealt", tenths(h.lost));
        }
        count(s, a, "damage_dealt_absorbed", tenths(h.absorbed));
        trigger(s, a, "player_hurt_entity", Facts { blow, entity: Some(target), ..Default::default() });
    }
}
/// Something living died.
pub fn killed(s: &mut Server, victim: EntityId, cause: Cause) {
    let Some(kind) = s.body(victim).map(|b| b.kind) else { return };
    let blow = Some(Blow { cause, dealt: 0.0, taken: 0.0, blocked: false });
    if s.players.contains_key(&victim) {
        count(s, victim, "deaths", 1);
        for timer in ["time_since_death", "time_since_rest"] {
            reset(s, victim, timer);
        }
        if let Some(k) = cause.attacker.filter(|a| *a != victim).and_then(|a| s.body(a)).map(|b| b.kind) {
            award(s, victim, Stat::new(Kind::KilledBy, k), 1);
            trigger(s, victim, "entity_killed_player", Facts { blow, entity: cause.attacker, ..Default::default() });
        }
    }
    let Some(killer) = cause.attacker.filter(|a| *a != victim && s.players.contains_key(a)) else { return };
    award(s, killer, Stat::new(Kind::Killed, kind), 1);
    count(s, killer, if kind == e::PLAYER { "player_kills" } else { "mob_kills" }, 1);
    trigger(s, killer, "player_killed_entity", Facts { blow, entity: Some(victim), ..Default::default() });
    let near = |s: &Server| {
        let b = s.body(victim)?;
        let (x, y, z) = b.block_pos();
        let cells = (-8..=8).flat_map(|dx| (-8..=8).flat_map(move |dy| (-8..=8).map(move |dz| (x + dx, y + dy, z + dz))));
        let w = s.world(b.dim);
        cells.into_iter().find(|p| block_of(w.get(*p)).name == "sculk_catalyst" && distance(crate::blocks::center(*p), b.pos) <= 8.0)
    };
    if s.players[&killer].progress.waits_for("kill_mob_near_sculk_catalyst") && kind != e::PLAYER && near(s).is_some() {
        trigger(s, killer, "kill_mob_near_sculk_catalyst", Facts { blow, entity: Some(victim), ..Default::default() });
    }
}
pub fn reset(s: &mut Server, id: EntityId, stat: &str) {
    if let Some(p) = s.players.get_mut(&id) {
        p.progress.stats.set(Stat::custom(stat), 0);
    }
}

/// An arrow killed some of those it went through. They must still have bodies.
pub fn arrow_kills(s: &mut Server, shooter: EntityId, weapon: &ItemStack, victims: &[EntityId]) {
    trigger(s, shooter, "killed_by_arrow", Facts { item: Some(weapon), victims, ..Default::default() });
}
/// A bolt called by a trident hit these.
pub fn struck(s: &mut Server, thrower: EntityId, victims: &[EntityId]) {
    trigger(s, thrower, "channeled_lightning", Facts { victims, ..Default::default() });
}
/// Lightning struck nearby: `fires` blocks burn, `spared` were close but unhurt.
pub fn bolt(s: &mut Server, dim: Dim, pos: Vec3, fires: i64, spared: &[EntityId]) {
    let near: Vec<EntityId> = s.players.values().filter(|p| p.body.dim == dim && distance(p.body.pos, pos) < 256.0).map(|p| p.body.id).collect();
    let body = Body::new(e::LIGHTNING_BOLT, dim, pos);
    for id in near {
        trigger(s, id, "lightning_strike", Facts { body: Some(&body), victims: spared, number: fires, ..Default::default() });
    }
}

/// A line was pulled in: `caught` are the items on it, `open` whether it was in open water.
pub fn fished(s: &mut Server, id: EntityId, rod: &ItemStack, hooked: Option<EntityId>, caught: &[ItemStack], open: bool) {
    let fish = caught.iter().filter(|i| in_tag("item", "fishes", i.id)).count();
    count(s, id, "fish_caught", fish as i32);
    // the hook itself is gone, its place in the water is told by the number
    let hook = Body::new(e::FISHING_BOBBER, s.players[&id].body.dim, s.players[&id].body.pos);
    let f = Facts { item: Some(rod), items: Some(caught), number: open as i64, ..Default::default() };
    match hooked {
        Some(h) => trigger(s, id, "fishing_rod_hooked", Facts { entity: Some(h), ..f }),
        None => trigger(s, id, "fishing_rod_hooked", Facts { body: Some(&hook), ..f }),
    }
}

/// Someone got on a vehicle; everybody on it may have achieved something.
pub fn mounted(s: &mut Server, vehicle: EntityId) {
    for id in s.body(vehicle).map_or(vec![], |b| b.passengers.clone()) {
        trigger(s, id, "started_riding", Facts::default());
    }
}
