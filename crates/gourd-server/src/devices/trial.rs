//! Trial spawners, what drops from the ceiling while they are ominous, and vaults.
use super::{center, entity, entity_mut, show, vibration};
use crate::blocks::usage;
use crate::effects;
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::mobs::save::{from_uuid, uuid};
use crate::physics;
use crate::player::{GameMode, Player};
use crate::server::Server;
use ::uuid::Uuid;
use gourd_data::fast::HashMap;
use gourd_data::{
    Aabb, DEVICES, DISPENSE_BEHAVIORS, State, block, effect, entity as e, game_event as g, id_of, info, item, metadata as md, prop, prop_on, sound,
    strip_ns, with,
};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{BlockEntity, BlockPos, Dim};
use rand::random_range;
use std::sync::LazyLock;

fn list(n: Option<&Nbt>) -> Vec<Uuid> {
    n.map_or(vec![], |l| l.as_list().iter().filter_map(uuid).collect())
}
fn from_list(l: &[Uuid]) -> Nbt {
    Nbt::List(l.iter().map(|u| from_uuid(*u)).collect())
}
/// Picks from `[{data, weight}]`.
fn choose(options: &[Nbt]) -> Option<&Nbt> {
    let weight = |o: &Nbt| o.i64("weight").unwrap_or(1).max(0);
    let mut n = random_range(0..options.iter().map(weight).sum::<i64>().max(1));
    let chosen = options.iter().find(|o| {
        n -= weight(o);
        n < 0
    });
    chosen?.get("data")
}
fn roll(table: &str, ctx: crate::loot::Context) -> Vec<ItemStack> {
    crate::loot::roll(strip_ns(table), ctx).into_iter().filter(|i| !i.is_empty()).collect()
}
/// Throws something out of the top of a block.
fn eject(s: &mut Server, dim: Dim, p: BlockPos, item: ItemStack) {
    let r = || (rand::random::<f64>() - rand::random::<f64>()) * 0.0172275 * 2.0;
    s.drop_item(dim, [p.0 as f64 + 0.5, p.1 as f64 + 1.075, p.2 as f64 + 0.5], [r(), 0.25 + r(), r()], item, 10);
}
/// Is nothing between the middle of a block and a point?
fn sees(s: &Server, dim: Dim, p: BlockPos, to: Vec3) -> bool {
    let c = center(p);
    physics::raycast_solid(s.world(dim), to, std::array::from_fn(|i| c[i] - to[i])).is_none_or(|h| h.0 == p)
}
fn block_distance(a: BlockPos, b: BlockPos) -> f64 {
    distance(center(a), center(b))
}
fn players(s: &Server, dim: Dim, p: BlockPos, range: f64, creative: bool) -> impl Iterator<Item = &Player> {
    let there = move |o: &&Player| {
        o.body.dim == dim
            && o.gamemode != GameMode::Spectator
            && (creative || !o.creative())
            && !o.dead
            && block_distance(o.body.block_pos(), p) < range
    };
    s.players.values().filter(there)
}

// ---- trial spawners ----

static CONFIGS: LazyLock<HashMap<String, Nbt>> = LazyLock::new(|| {
    let all = DEVICES["trial_spawner"].as_object();
    all.into_iter().flatten().map(|(k, v)| (k.clone(), Nbt::from_json(v))).collect()
});
static EMPTY: Nbt = Nbt::Compound(vec![]);

/// What a spawner does in its current mood: vanilla's registry entry, or one of its own.
fn config(b: &BlockEntity, ominous: bool) -> &Nbt {
    match b.nbt.get(if ominous { "ominous_config" } else { "normal_config" }) {
        Some(Nbt::String(n)) => CONFIGS.get(strip_ns(n)).unwrap_or(&EMPTY),
        Some(n) => n,
        None => &EMPTY,
    }
}
fn potentials(c: &Nbt) -> &[Nbt] {
    c.get("spawn_potentials").map_or(&[], Nbt::as_list)
}
/// How many mobs for this many players.
fn amount(c: &Nbt, key: &str, (base, each): (f64, f64), players: usize) -> i64 {
    let more = c.f64(&format!("{key}_added_per_player")).unwrap_or(each);
    (c.f64(key).unwrap_or(base) + more * players.saturating_sub(1) as f64) as i64
}

#[derive(Clone, PartialEq)]
struct Trial {
    players: Vec<Uuid>,
    mobs: Vec<Uuid>,
    cooldown_ends: i64,
    next: i64,
    spawned: i64,
}
impl Trial {
    fn read(n: &Nbt) -> Self {
        let int = |k| n.i64(k).unwrap_or(0);
        Self {
            players: list(n.get("registered_players")),
            mobs: list(n.get("current_mobs")),
            cooldown_ends: int("cooldown_ends_at"),
            next: int("next_mob_spawns_at"),
            spawned: int("total_mobs_spawned"),
        }
    }
    fn write(&self, n: &mut Nbt) {
        n.set("registered_players", from_list(&self.players));
        n.set("current_mobs", from_list(&self.mobs));
        n.set("cooldown_ends_at", self.cooldown_ends);
        n.set("next_mob_spawns_at", self.next);
        n.set("total_mobs_spawned", self.spawned as i32);
    }
    fn forget(&mut self) {
        (self.players, self.cooldown_ends, self.next, self.spawned) = (vec![], 0, 0, 0);
    }
}

/// Gives a trial spawner another mob, as spawn eggs do.
pub fn set_mob(s: &mut Server, dim: Dim, p: BlockPos, kind: u16) {
    let entry = compound! { "data" => compound! { "entity" => compound! { "id" => format!("minecraft:{}", gourd_data::entity_type(kind).name) } }, "weight" => 1 };
    let Some(b) = entity_mut(s, dim, p) else { return };
    for (key, ominous) in [("normal_config", false), ("ominous_config", true)] {
        let mut c = config(b, ominous).clone();
        c.set("spawn_potentials", vec![entry.clone()]);
        b.nbt.set(key, c);
    }
    for k in ["spawn_data", "registered_players", "current_mobs", "cooldown_ends_at", "next_mob_spawns_at", "total_mobs_spawned"] {
        b.nbt.remove(k);
    }
    let st = s.block(dim, p);
    s.set_block(dim, p, with(st, "trial_spawner_state", "inactive"));
    show(s, dim, p);
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let Some(b) = entity(s, dim, p) else { return };
    let phase = prop(st, "trial_spawner_state").unwrap_or("");
    let (now, before) = (s.game_time as i64, Trial::read(&b.nbt));
    let (length, range) = (b.nbt.i64("target_cooldown_length").unwrap_or(36000), b.nbt.f64("required_player_range").unwrap_or(14.0));
    let mut t = before.clone();
    let mut ominous = prop_on(st, "ominous");
    if !t.mobs.is_empty() {
        let here = |b: &Body| block_distance(b.block_pos(), p) <= 47.0;
        let there: Vec<Uuid> = s
            .world(dim)
            .entities
            .values()
            .filter(|e| !e.removed && t.mobs.contains(&e.body.uuid))
            .filter(|e| e.mob().is_some_and(|m| m.alive()) && here(&e.body))
            .map(|e| e.body.uuid)
            .collect();
        if there.len() < t.mobs.len() {
            t.mobs = there;
            t.next = now + config(b, ominous).i64("ticks_between_spawn").unwrap_or(40);
        }
    }
    let works = s.rules.spawner_blocks_work && s.difficulty() != 0 && s.rules.spawn_mobs;
    let known = prepare(s, dim, p, ominous);
    let next = match phase {
        "inactive" if known => "waiting_for_players",
        "waiting_for_players" | "active" if !works => {
            t.forget();
            "waiting_for_players"
        }
        "waiting_for_players" | "active" if !known => "inactive",
        "waiting_for_players" => {
            ominous = detect(s, dim, p, &mut t, range, ominous, false);
            if t.players.is_empty() { phase } else { "active" }
        }
        "active" => {
            ominous = detect(s, dim, p, &mut t, range, ominous, false);
            if ominous {
                rain(s, dim, p, &mut t, range);
            }
            fight(s, dim, p, &mut t, ominous, length)
        }
        "waiting_for_reward_ejection" if now >= t.cooldown_ends - length + 40 => {
            s.block_sound(dim, p, sound::BLOCK_TRIAL_SPAWNER_OPEN_SHUTTER, 1.0, 1.0, None);
            "ejecting_reward"
        }
        "ejecting_reward" if (now - t.cooldown_ends + length) % 30 == 0 => reward(s, dim, p, &mut t, ominous),
        "cooldown" => {
            ominous = detect(s, dim, p, &mut t, range, ominous, true);
            if !t.players.is_empty() {
                (t.spawned, t.next) = (0, 0);
                "active"
            } else if now >= t.cooldown_ends {
                ominous = false;
                t.forget();
                t.mobs.clear();
                if let Some(b) = entity_mut(s, dim, p) {
                    b.nbt.remove("spawn_data");
                }
                "waiting_for_players"
            } else {
                phase
            }
        }
        _ => phase,
    };
    if t != before
        && let Some(b) = entity_mut(s, dim, p)
    {
        t.write(&mut b.nbt);
        if t.next != before.next {
            show(s, dim, p);
        }
    }
    let new = with(with(st, "trial_spawner_state", next), "ominous", if ominous { "true" } else { "false" });
    if new != st && info(s.block(dim, p)).block == block::TRIAL_SPAWNER {
        s.set_block(dim, p, new);
        show(s, dim, p);
    }
}
/// Chooses the next mob if there is none yet. False if this spawner has nothing to spawn.
fn prepare(s: &mut Server, dim: Dim, p: BlockPos, ominous: bool) -> bool {
    let Some(b) = entity(s, dim, p) else { return false };
    if let Some(d) = b.nbt.get("spawn_data") {
        return d.get("entity").is_some_and(|e| e.str("id").is_some());
    }
    let chosen = choose(potentials(config(b, ominous))).cloned();
    let known = chosen.is_some();
    if let (Some(d), Some(b)) = (chosen, entity_mut(s, dim, p)) {
        b.nbt.set("spawn_data", d);
        show(s, dim, p);
    }
    known
}
/// Looks for new players once a second. Someone with an omen makes the spawner ominous.
fn detect(s: &mut Server, dim: Dim, p: BlockPos, t: &mut Trial, range: f64, ominous: bool, cooling: bool) -> bool {
    let phase = (p.0 as i64 * 31 + p.1 as i64 * 7 + p.2 as i64).rem_euclid(20);
    if (s.game_time as i64 + phase) % 20 != 0 || cooling && ominous {
        return ominous;
    }
    let near: Vec<(EntityId, Uuid, bool)> =
        players(s, dim, p, range, false).map(|o| (o.body.id, o.body.uuid, sees(s, dim, p, o.body.eye()))).collect();
    let has = |o: &&(EntityId, Uuid, bool), what| o.2 && s.players.get(&o.0).is_some_and(|p| effects::has(&p.body, what));
    let omen = near.iter().find(|o| has(o, effect::TRIAL_OMEN)).or(near.iter().find(|o| has(o, effect::BAD_OMEN))).map(|o| o.0);
    let turned = omen.filter(|_| !ominous);
    if let Some(player) = turned {
        let body = &s.players[&player].body;
        let eye = block_pos(body.eye());
        if let Some(level) = effects::level(body, effect::BAD_OMEN).filter(|_| !effects::has(body, effect::TRIAL_OMEN)) {
            effects::clear(s, player, Some(effect::BAD_OMEN));
            crate::survival::add_effect(s, player, effect::TRIAL_OMEN, 0, 18000 * (level + 1));
        }
        s.level_event(dim, eye, 3020, 0, None);
        s.level_event(dim, p, 3020, 1, None);
        restart(s, dim, p, t);
    }
    if cooling && turned.is_none() {
        return ominous;
    }
    let (count, first) = (t.players.len(), t.players.is_empty());
    for (_, id, seen) in near {
        if (seen || !first) && !t.players.contains(&id) {
            t.players.push(id);
        }
    }
    if t.players.len() > count {
        t.next = t.next.max(s.game_time as i64 + 40);
        if turned.is_none() {
            s.level_event(dim, p, if ominous { 3019 } else { 3013 }, t.players.len() as i32, None);
        }
    }
    ominous || turned.is_some()
}
/// The fight begins anew, with stronger mobs.
fn restart(s: &mut Server, dim: Dim, p: BlockPos, t: &mut Trial) {
    let gone: Vec<EntityId> = s.world(dim).entities.values().filter(|e| t.mobs.contains(&e.body.uuid)).map(|e| e.body.id).collect();
    for id in gone {
        if let Some(e) = s.entity_mut(id) {
            e.removed = true;
            let at = e.body.block_pos();
            s.level_event(dim, at, 3012, 0, None);
        }
    }
    let now = s.game_time as i64;
    let Some(b) = entity_mut(s, dim, p) else { return };
    let c = config(b, true);
    let (wait, others) = (c.i64("ticks_between_spawn").unwrap_or(40), !potentials(c).is_empty());
    if others {
        b.nbt.remove("spawn_data");
    }
    t.mobs.clear();
    (t.spawned, t.next, t.cooldown_ends) = (0, now + wait, now + 160);
}
fn fight(s: &mut Server, dim: Dim, p: BlockPos, t: &mut Trial, ominous: bool, length: i64) -> &'static str {
    let now = s.game_time as i64;
    // becoming ominous drops the mob that was next
    if !prepare(s, dim, p, ominous) {
        return "inactive";
    }
    let Some(b) = entity(s, dim, p) else { return "inactive" };
    let c = config(b, ominous);
    let (total, most) = (amount(c, "total_mobs", (6.0, 2.0), t.players.len()), amount(c, "simultaneous_mobs", (2.0, 1.0), t.players.len()));
    if t.spawned >= total {
        if t.mobs.is_empty() {
            (t.cooldown_ends, t.spawned, t.next) = (now + length, 0, 0);
            return "waiting_for_reward_ejection";
        }
    } else if now >= t.next && (t.mobs.len() as i64) < most {
        let (range, wait) = (c.f64("spawn_range").unwrap_or(4.0), c.i64("ticks_between_spawn").unwrap_or(40));
        let (data, after) = (b.nbt.get("spawn_data").cloned().unwrap_or(compound! {}), choose(potentials(c)).cloned());
        if let Some(id) = spawn(s, dim, p, &data, range, ominous) {
            t.mobs.push(id);
            t.spawned += 1;
            t.next = now + wait;
            if let (Some(d), Some(b)) = (after, entity_mut(s, dim, p)) {
                b.nbt.set("spawn_data", d);
                show(s, dim, p);
            }
        }
    }
    "active"
}
/// Tries one place for a mob.
fn spawn(s: &mut Server, dim: Dim, p: BlockPos, data: &Nbt, range: f64, ominous: bool) -> Option<Uuid> {
    let mut n = data.get("entity")?.clone();
    let kind = id_of("entity_type", n.str("id")?)?;
    let off = || (rand::random::<f64>() - rand::random::<f64>()) * range;
    let at = [p.0 as f64 + off() + 0.5, (p.1 + random_range(-1..=1)) as f64, p.2 as f64 + off() + 0.5];
    let (half, high) = (gourd_data::entity_type(kind).width / 2.0, gourd_data::entity_type(kind).height);
    let area = Aabb { min: [at[0] - half, at[1], at[2] - half], max: [at[0] + half, at[1] + high, at[2] + half] };
    if !physics::is_free(s.world(dim), area) || !sees(s, dim, p, at) {
        return None;
    }
    let plain = matches!(&n, Nbt::Compound(c) if c.len() == 1);
    n.set("Pos", Nbt::List(at.map(Nbt::Double).to_vec()));
    let id = if plain { crate::mobs::spawn_mob(s, dim, at, kind)? } else { crate::mobs::spawn_nbt(s, dim, &n)? };
    if let Some(m) = s.mob_mut(id) {
        m.persistent = true;
    }
    if let Some(table) = data.get("equipment").and_then(|e| e.str("loot_table")) {
        for i in roll(table, Default::default()) {
            let slot = crate::stats::component(&i, "equippable")["slot"].as_str().and_then(crate::stats::slot_index).unwrap_or(0);
            if let Some(b) = s.body_mut(id) {
                b.equipment[slot] = i;
            }
        }
    }
    s.level_event(dim, p, 3011, ominous as i32, None);
    s.level_event(dim, block_pos(at), 3012, ominous as i32, None);
    vibration::emit(s, dim, g::ENTITY_PLACE, at, Some(id));
    s.body(id).map(|b| b.uuid)
}
/// One player after the other gets something.
fn reward(s: &mut Server, dim: Dim, p: BlockPos, t: &mut Trial, ominous: bool) -> &'static str {
    let Some(b) = entity(s, dim, p) else { return "cooldown" };
    if t.players.pop().is_none() {
        s.block_sound(dim, p, sound::BLOCK_TRIAL_SPAWNER_CLOSE_SHUTTER, 1.0, 1.0, None);
        if let Some(b) = entity_mut(s, dim, p) {
            b.nbt.remove("ejecting_loot_table");
        }
        return "cooldown";
    }
    // everyone gets the same kind
    let table = b.nbt.str("ejecting_loot_table").map(str::to_owned).or_else(|| match config(b, ominous).get("loot_tables_to_eject") {
        Some(l) => choose(l.as_list())?.as_str().map(str::to_owned),
        None => Some(["minecraft:spawners/trial_chamber/consumables", "minecraft:spawners/trial_chamber/key"][random_range(0..2)].into()),
    });
    if let Some(table) = table {
        let items = roll(&table, Default::default());
        if !items.is_empty() {
            s.level_event(dim, p, 3014, 0, None);
        }
        items.into_iter().for_each(|i| eject(s, dim, p, i));
        if let Some(b) = entity_mut(s, dim, p) {
            b.nbt.set("ejecting_loot_table", table);
        }
    }
    "ejecting_reward"
}

// ---- ominous item spawners ----

const DELAY: &str = "spawn_item_after_ticks";

/// Now and then something hangs above a player or mob, and falls.
fn rain(s: &mut Server, dim: Dim, p: BlockPos, t: &mut Trial, range: f64) {
    let now = s.game_time as i64;
    if now < t.cooldown_ends {
        return;
    }
    let near = |b: &Body| distance(b.pos, center(p)) <= range;
    let mut above: Vec<(Vec3, f64)> = players(s, dim, p, range + 2.0, false)
        .filter(|o| t.players.contains(&o.body.uuid) && near(&o.body))
        .map(|o| (o.body.pos, o.body.ty().height))
        .collect();
    if above.is_empty() {
        return;
    }
    if rand::random() {
        let mobs = s.world(dim).entities.values().filter(|e| t.mobs.contains(&e.body.uuid) && near(&e.body));
        above = mobs.map(|e| (e.body.pos, e.body.ty().height)).collect();
    }
    if above.is_empty() {
        return;
    }
    let (from, height) = above[random_range(0..above.len())];
    let up = height + 2.0 + random_range(0..4) as f64;
    let top = physics::raycast_solid(s.world(dim), from, [0.0, up, 0.0]).map_or(block_pos([from[0], from[1] + up, from[2]]), |h| h.0);
    let at = center((top.0, top.1 - 1, top.2));
    if !gourd_data::shape(info(s.block(dim, block_pos(at))).collision).is_empty() {
        return;
    }
    let Some(b) = entity(s, dim, p) else { return };
    let table = config(b, true).str("items_to_drop_when_ominous").unwrap_or("spawners/trial_chamber/items_to_drop_when_ominous").to_owned();
    let options = s.world_mut(dim).devices.ominous.entry(p).or_insert_with(|| roll(&table, Default::default()));
    let mut n = random_range(0..options.iter().map(|i| i.count).sum::<i32>().max(1));
    let chosen = options.iter().find(|i| {
        n -= i.count;
        n < 0
    });
    let Some(item) = chosen.map(|i| ItemStack { count: 1, ..i.clone() }) else { return };
    let mut b = Body::new(e::OMINOUS_ITEM_SPAWNER, dim, at);
    b.nbt = compound! { "id" => "minecraft:ominous_item_spawner", "item" => item.to_nbt(), DELAY => random_range(60..=120i64) };
    s.spawn(b, Kind::Other);
    s.block_sound(dim, block_pos(at), sound::BLOCK_TRIAL_SPAWNER_SPAWN_ITEM_BEGIN, 1.0, crate::survival::pitch(), None);
    t.cooldown_ends = now + 160;
}
/// Lets the items that hang in the air fall when their time has come.
pub fn omens(s: &mut Server, dim: Dim) {
    if s.world(dim).devices.omens.is_empty() {
        return;
    }
    let mut omens = std::mem::take(&mut s.world_mut(dim).devices.omens);
    omens.retain(|id, spent| {
        let Some(b) = s.entity_mut(*id).filter(|e| !e.removed).map(|e| &mut e.body) else { return false };
        let (pos, item) = (b.pos, b.nbt.get("item").map_or(ItemStack::EMPTY, ItemStack::from_nbt));
        let left = b.nbt.i64(DELAY).unwrap_or(0) - *spent as i64;
        if *spent == 0 {
            b.meta.set(md::OMINOUS_ITEM_SPAWNER_DATA_ITEM, |k| k.item(&item));
        }
        *spent += 1;
        if left == 36 {
            s.sound(dim, pos, sound::BLOCK_TRIAL_SPAWNER_ABOUT_TO_SPAWN_ITEM, 6, 1.0, 1.0, None);
        }
        if left > 0 {
            return true;
        }
        if let Some(e) = s.entity_mut(*id) {
            e.removed = true;
        }
        fall(s, dim, pos, item);
        s.level_event(dim, block_pos(pos), 3021, 1, None);
        vibration::emit(s, dim, g::ENTITY_PLACE, pos, Some(*id));
        false
    });
    s.world_mut(dim).devices.omens.extend(omens);
}
fn fall(s: &mut Server, dim: Dim, pos: Vec3, item: ItemStack) {
    let name = strip_ns(crate::stats::component(&item, "dispense_behavior").as_str().unwrap_or("default"));
    let shot = DISPENSE_BEHAVIORS[name].as_array().into_iter().flatten().find(|b| b["type"].as_str().map(strip_ns) == Some("shoot_projectile"));
    let kind = match item.id {
        item::FIRE_CHARGE => Some(e::SMALL_FIREBALL),
        item::TIPPED_ARROW => Some(e::ARROW),
        _ => id_of("entity_type", item.name()),
    };
    if let (Some(how), Some(kind)) = (shot, kind) {
        let speed = how["power"].as_f64().unwrap_or(1.1);
        let damage = if kind == e::ARROW { 2.0 } else { 0.0 };
        crate::combat::shoot_item(s, None, kind, dim, pos, [0.0, -speed, 0.0], damage, item);
    } else if !item.is_empty() {
        s.drop_item(dim, pos, [0.0; 3], item, 10);
    }
}

// ---- vaults ----

fn vault_config(b: &BlockEntity) -> (String, f64, f64, ItemStack) {
    let c = b.nbt.get("config").unwrap_or(&EMPTY);
    (
        c.str("loot_table").unwrap_or("chests/trial_chambers/reward").to_owned(),
        c.f64("activation_range").unwrap_or(4.0),
        c.f64("deactivation_range").unwrap_or(4.5),
        c.get("key_item").map_or(ItemStack::new(item::TRIAL_KEY, 1), ItemStack::from_nbt),
    )
}
/// Changes one of the compounds a vault consists of.
fn part(s: &mut Server, dim: Dim, p: BlockPos, name: &str, change: impl FnOnce(&mut Nbt)) {
    let Some(b) = entity_mut(s, dim, p) else { return };
    let mut n = b.nbt.get(name).cloned().unwrap_or(compound! {});
    change(&mut n);
    b.nbt.set(name, n);
}
fn display(s: &mut Server, dim: Dim, p: BlockPos, item: &ItemStack) {
    part(s, dim, p, "shared_data", |n| {
        n.remove("display_item");
        if !item.is_empty() {
            n.set("display_item", item.to_nbt());
        }
    });
    show(s, dim, p);
}
fn rewarded(b: &BlockEntity) -> Vec<Uuid> {
    list(b.nbt.get("server_data").and_then(|d| d.get("rewarded_players")))
}
fn to_eject(b: &BlockEntity) -> Vec<Nbt> {
    b.nbt.get("server_data").and_then(|d| d.get("items_to_eject")).map_or(vec![], |l| l.as_list().to_vec())
}
/// Players the vault still has something for. Returns whether there are any.
fn connect(s: &mut Server, dim: Dim, p: BlockPos, range: f64) -> bool {
    let Some(b) = entity(s, dim, p) else { return false };
    let had = rewarded(b);
    let old = list(b.nbt.get("shared_data").and_then(|d| d.get("connected_players")));
    let mut now: Vec<Uuid> = players(s, dim, p, range, true).map(|o| o.body.uuid).filter(|u| !had.contains(u)).collect();
    now.sort();
    if now != old {
        part(s, dim, p, "shared_data", |n| n.set("connected_players", from_list(&now)));
        show(s, dim, p);
    }
    !now.is_empty()
}
fn glimpse(s: &mut Server, dim: Dim, p: BlockPos, b: &(String, f64, f64, ItemStack)) {
    let table = entity(s, dim, p).and_then(|b| b.nbt.get("config")?.str("override_loot_table_to_display").map(str::to_owned));
    let items = roll(table.as_deref().unwrap_or(&b.0), Default::default());
    let shown = if items.is_empty() { ItemStack::EMPTY } else { items[random_range(0..items.len())].clone() };
    display(s, dim, p, &shown);
}
pub fn vault(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let Some(b) = entity(s, dim, p) else { return };
    let phase = prop(st, "vault_state").unwrap_or("");
    let now = s.game_time as i64;
    let resumes = b.nbt.get("server_data").and_then(|d| d.i64("state_updating_resumes_at")).unwrap_or(0);
    if now < resumes && !(phase == "active" && now % 20 == 0) {
        return;
    }
    let c = vault_config(b);
    let mut items = to_eject(b);
    if phase == "active" && now % 20 == 0 {
        glimpse(s, dim, p, &c);
    }
    if now < resumes {
        return;
    }
    let wake = |s: &mut Server, range| if connect(s, dim, p, range) { "active" } else { "inactive" };
    let next = match phase {
        "inactive" => wake(s, c.1),
        "active" => wake(s, c.2),
        "unlocking" => "ejecting",
        _ if items.is_empty() => {
            part(s, dim, p, "server_data", |n| n.set("total_ejections_needed", 0));
            wake(s, c.2)
        }
        _ => {
            let total = entity(s, dim, p).and_then(|b| b.nbt.get("server_data")?.i64("total_ejections_needed")).unwrap_or(1);
            let progress = if total <= 1 { 1.0 } else { 1.0 - (items.len() as f32 - 1.0) / (total as f32 - 1.0) };
            let item = items.pop().map_or(ItemStack::EMPTY, |i| ItemStack::from_nbt(&i));
            eject(s, dim, p, item);
            s.level_event(dim, p, 3017, 0, None);
            s.block_sound(dim, p, sound::BLOCK_VAULT_EJECT_ITEM, 1.0, 0.8 + 0.4 * progress, None);
            let shown = items.last().map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            part(s, dim, p, "server_data", |n| n.set("items_to_eject", items));
            display(s, dim, p, &shown);
            "ejecting"
        }
    };
    part(s, dim, p, "server_data", |n| n.set("state_updating_resumes_at", now + 20));
    if next == phase {
        return;
    }
    let ominous = prop_on(st, "ominous") as i32;
    if phase == "ejecting" {
        s.block_sound(dim, p, sound::BLOCK_VAULT_CLOSE_SHUTTER, 1.0, 1.0, None);
    }
    s.set_block(dim, p, with(st, "vault_state", next));
    match next {
        "inactive" => {
            display(s, dim, p, &ItemStack::EMPTY);
            s.level_event(dim, p, 3016, ominous, None);
        }
        "active" => {
            glimpse(s, dim, p, &c);
            s.level_event(dim, p, 3015, ominous, None);
        }
        _ => s.block_sound(dim, p, sound::BLOCK_VAULT_OPEN_SHUTTER, 1.0, 1.0, None),
    }
}
/// Right click on a vault. Every player can open it once.
pub fn unlock(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State) -> bool {
    let held = usage::held(s, id, hand);
    if held.is_empty() || prop(st, "vault_state") != Some("active") {
        return false;
    }
    let (Some(b), Some(player)) = (entity(s, dim, p), s.players.get(&id)) else { return false };
    let (uuid, luck, creative) = (player.body.uuid, effects::luck(&player.body), player.creative());
    let (table, _, range, key) = vault_config(b);
    if held.id != key.id || held.components != key.components || held.count < key.count || key.is_empty() {
        s.block_sound(dim, p, sound::BLOCK_VAULT_INSERT_ITEM_FAIL, 1.0, 1.0, None);
        return true;
    }
    let mut had = rewarded(b);
    if had.contains(&uuid) {
        s.block_sound(dim, p, sound::BLOCK_VAULT_REJECT_REWARDED_PLAYER, 1.0, 1.0, None);
        return true;
    }
    let items = roll(&table, crate::loot::Context { tool: Some(&held), luck, ..Default::default() });
    let Some(first) = items.last().cloned() else { return true };
    if !creative {
        let mut rest = held;
        rest.take(key.count);
        usage::set_held(s, id, hand, rest);
    }
    had.push(uuid);
    if had.len() > 128 {
        had.remove(0);
    }
    let resumes = s.game_time as i64 + 14;
    part(s, dim, p, "server_data", |n| {
        n.set("rewarded_players", from_list(&had));
        n.set("total_ejections_needed", items.len() as i32);
        n.set("items_to_eject", items.iter().map(ItemStack::to_nbt).collect::<Vec<_>>());
        n.set("state_updating_resumes_at", resumes);
    });
    display(s, dim, p, &first);
    connect(s, dim, p, range);
    s.set_block(dim, p, with(st, "vault_state", "unlocking"));
    s.block_sound(dim, p, sound::BLOCK_VAULT_INSERT_ITEM, 1.0, 1.0, None);
    true
}
