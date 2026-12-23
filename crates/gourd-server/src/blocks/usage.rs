//! Right clicks: on blocks that do something, and with items that change blocks.
use super::family::{Family, family, tagged};
use super::place::Placing;
use super::shape::*;
use super::{center, fire, grow, offset, random, roll, signs};
use crate::entity::EntityId;
use crate::inventory::HOTBAR;
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block, block_entity, block_of, flag, id_of, in_tag, info, item, item_components, prop, prop_int, prop_on, sound, state};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::{BlockEntity, BlockPos, Dim};
use std::collections::HashMap;
use std::sync::LazyLock;

// ---- items in hands ----

pub fn held(s: &Server, id: EntityId, hand: i32) -> ItemStack {
    s.players.get(&id).map_or(ItemStack::EMPTY, |p| p.inventory.slots[p.inventory.hand_slot(hand)].clone())
}
fn creative(s: &Server, id: EntityId) -> bool {
    s.players.get(&id).is_some_and(|p| p.creative())
}
fn set_held(s: &mut Server, id: EntityId, hand: i32, item: ItemStack) {
    if let Some(p) = s.players.get(&id) {
        s.set_slot(id, p.inventory.hand_slot(hand), item);
    }
}
/// Takes one item, except in creative mode.
pub fn consume(s: &mut Server, id: EntityId, hand: i32) {
    if !creative(s, id) {
        let mut left = held(s, id, hand);
        left.take(1);
        set_held(s, id, hand, left);
    }
}
/// Uses up one point of durability.
fn wear(s: &mut Server, id: EntityId, hand: i32) {
    let mut i = held(s, id, hand);
    let max = item_components(i.id)["max_damage"].as_i64().unwrap_or(0) as i32;
    if creative(s, id) || max == 0 {
        return;
    }
    i.set_damage(i.damage() + 1);
    set_held(s, id, hand, if i.damage() >= max { ItemStack::EMPTY } else { i });
}
/// Turns one held item into another: an empty bucket into a full one...
fn exchange(s: &mut Server, id: EntityId, hand: i32, to: ItemStack) {
    if creative(s, id) {
        let has = s.players.get(&id).is_some_and(|p| p.inventory.slots.iter().any(|i| i.stacks_with(&to)));
        if !has && to.id != item::BUCKET && to.id != item::GLASS_BOTTLE {
            s.give(id, to);
        }
        return;
    }
    let mut left = held(s, id, hand);
    left.take(1);
    if left.is_empty() {
        set_held(s, id, hand, to);
    } else {
        set_held(s, id, hand, left);
        s.give(id, to);
    }
}
fn water_bottle() -> ItemStack {
    let mut i = ItemStack::new(item::POTION, 1);
    if let (Some(c), Some(water)) = (id_of("data_component_type", "potion_contents"), id_of("potion", "water")) {
        // no colour, no extra effects, no name
        i.set_component(c, Packet::raw().bool(true).varint(water as i32).bool(false).varint(0).bool(false));
    }
    i
}
fn is_water_bottle(i: &ItemStack) -> bool {
    i.id == item::POTION && *i.component_or_empty("potion_contents") == *water_bottle().component_or_empty("potion_contents")
}
trait Raw {
    fn component_or_empty(&self, name: &str) -> &[u8];
}
impl Raw for ItemStack {
    fn component_or_empty(&self, name: &str) -> &[u8] {
        id_of("data_component_type", name).and_then(|c| self.component(c)).unwrap_or(&[])
    }
}
fn entity_at(s: &mut Server, dim: Dim, p: BlockPos, kind: u16, slots: usize) -> Option<&mut BlockEntity> {
    let w = s.world_mut(dim);
    w.changed.insert(p);
    let c = w.chunk_at_mut(p)?;
    c.dirty = true;
    let e = c.block_entities.entry(p).or_insert_with(|| BlockEntity::new(kind, slots));
    e.items.resize(slots.max(e.items.len()), ItemStack::EMPTY);
    Some(e)
}
fn sound_all(s: &Server, dim: Dim, p: BlockPos, id: u16) {
    s.block_sound(dim, p, id, 1.0, 1.0, None);
}

// ---- blocks ----

/// Right click on a block with whatever is in `hand`. True if the block did something.
pub fn use_on(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, face: usize, cursor: [f32; 3]) -> bool {
    let st = s.block(dim, p);
    let Some(pl) = s.players.get(&id) else { return false };
    let may_build = pl.gamemode != GameMode::Adventure;
    let held = held(s, id, hand);
    if may_build && with_item(s, id, hand, dim, p, st, face, cursor, &held) {
        return true;
    }
    // what follows ignores the item, so only one hand gets to do it
    hand == 0
        && (crate::redstone::use_block(s, id, dim, p, st)
            || crate::sleep::use_bed(s, id, dim, p)
            || crate::containers::open_block(s, id, dim, p)
            || bare(s, id, dim, p, st, cursor, may_build))
}

/// Blocks that want a certain item.
#[allow(clippy::too_many_arguments)]
fn with_item(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State, face: usize, cursor: [f32; 3], held: &ItemStack) -> bool {
    let b = block_of(st);
    let empty = held.is_empty();
    match b.class {
        _ if signs::is_sign(st) => return !signs::chains(s, id, hand, st, face) && signs::use_on(s, id, hand, dim, p, st),
        "CauldronBlock" | "LayeredCauldronBlock" | "LavaCauldronBlock" => return !empty && cauldron(s, id, hand, dim, p, st, held),
        "CandleBlock" => return empty && hand == 0 && fire::extinguish(s, dim, p),
        "CandleCakeBlock" => return empty && hand == 0 && cursor[1] > 0.5 && fire::extinguish(s, dim, p),
        "CakeBlock" if !empty && in_tag("item", "candles", held.id) && prop_int(st, "bites") == 0 => {
            let Some(cake) = gourd_data::block_by_name(&format!("{}_cake", held.name())) else { return false };
            consume(s, id, hand);
            s.set_block(dim, p, cake.default);
            sound_all(s, dim, p, sound::BLOCK_CAKE_ADD_CANDLE);
        }
        "ComposterBlock" if prop_int(st, "level") < 8 => {
            let Some(odds) = compost_odds(held) else { return false };
            let level = prop_int(st, "level");
            if level < 7 {
                let rises = level == 0 || random() < odds;
                if rises {
                    s.set_block(dim, p, set_int(st, "level", level + 1));
                    if level == 6 {
                        s.schedule_tick(dim, p, 20);
                    }
                }
                s.level_event(dim, p, 1500, rises as i32, None);
                consume(s, id, hand);
            }
        }
        "FlowerPotBlock" => {
            let potted = || gourd_data::block_by_name(&format!("potted_{}", held.name().replace("azalea", "azalea_bush")));
            let Some(potted) = (!empty).then(potted).flatten() else { return false };
            if is(st, block::FLOWER_POT) {
                s.set_block(dim, p, potted.default);
                consume(s, id, hand);
            }
        }
        "JukeboxBlock" if !prop_on(st, "has_record") => {
            let song = item_components(held.id)["jukebox_playable"].as_str().filter(|_| !empty);
            let Some(song) = song.and_then(|n| id_of("jukebox_song", gourd_data::strip_ns(n))) else { return false };
            if let Some(e) = entity_at(s, dim, p, block_entity::JUKEBOX, 1) {
                e.items[0] = ItemStack { count: 1, ..held.clone() };
            }
            s.set_block(dim, p, set_bool(st, "has_record", true));
            s.level_event(dim, p, 1010, song as i32, None);
            consume(s, id, hand);
        }
        "RespawnAnchorBlock" if held.id == item::GLOWSTONE && !empty && prop_int(st, "charges") < 4 => {
            s.set_block(dim, p, set_int(st, "charges", prop_int(st, "charges") + 1));
            sound_all(s, dim, p, sound::BLOCK_RESPAWN_ANCHOR_CHARGE);
            consume(s, id, hand);
        }
        "PumpkinBlock" if held.id == item::SHEARS && !empty => {
            let f = if face >= 2 { face } else { opposite(heading(s, id)) };
            loot(s, dim, p, st, "carve/pumpkin", held);
            sound_all(s, dim, p, sound::BLOCK_PUMPKIN_CARVE);
            s.set_block(dim, p, set_facing(state::CARVED_PUMPKIN, f));
            wear(s, id, hand);
        }
        "BeehiveBlock" if prop_int(st, "honey_level") >= 5 && !empty => {
            match held.id {
                item::SHEARS => {
                    loot(s, dim, p, st, "harvest/beehive", held);
                    sound_all(s, dim, p, sound::BLOCK_BEEHIVE_SHEAR);
                    wear(s, id, hand);
                }
                item::GLASS_BOTTLE => {
                    s.block_sound(dim, p, sound::ITEM_BOTTLE_FILL, 1.0, 1.0, Some(id));
                    exchange(s, id, hand, ItemStack::new(item::HONEY_BOTTLE, 1));
                }
                _ => return false,
            }
            s.set_block(dim, p, set_int(st, "honey_level", 0));
        }
        "ChiseledBookShelfBlock" => return bookshelf(s, id, hand, dim, p, st, face, cursor, held),
        "ShelfBlock" if hand == 0 => return shelf(s, id, dim, p, st, face, cursor, held),
        "DecoratedPotBlock" if !empty => {
            let Some(e) = entity_at(s, dim, p, block_entity::DECORATED_POT, 1) else { return false };
            let inside = &mut e.items[0];
            if !inside.is_empty() && (!inside.stacks_with(held) || inside.count >= inside.max_stack()) {
                return false;
            }
            let n = if inside.is_empty() { 1 } else { inside.count + 1 };
            *inside = ItemStack { count: n, ..held.clone() };
            let full = n as f32 / held.max_stack() as f32;
            s.block_sound(dim, p, sound::BLOCK_DECORATED_POT_INSERT, 1.0, 0.7 + 0.5 * full, None);
            wobble(s, dim, p, 0);
            consume(s, id, hand);
        }
        "CampfireBlock" => {
            let Some((_, time)) = CAMPFIRE_RECIPES.get(&held.id).filter(|_| !empty) else { return false };
            let now = s.game_time as i64;
            let Some(e) = entity_at(s, dim, p, block_entity::CAMPFIRE, 4) else { return false };
            let Some(slot) = e.items.iter().position(|i| i.is_empty()) else { return false };
            e.items[slot] = ItemStack { count: 1, ..held.clone() };
            e.nbt.set(CAMPFIRE_DUE[slot], now + *time as i64);
            show_items(e);
            s.schedule_tick(dim, p, *time as u64);
            consume(s, id, hand);
        }
        "RedStoneOreBlock" => {
            light_ore(s, dim, p, st);
            // blocks can still be placed against it
            return empty || gourd_data::block_for_item(held.id).is_none();
        }
        "SweetBerryBushBlock" if held.id == item::BONE_MEAL && !empty && prop_int(st, "age") < 3 => return false,
        "CopperGolemStatueBlock" | "WeatheringCopperGolemStatueBlock" if !in_tag("item", "axes", held.id) || empty => {
            let poses = ["standing", "sitting", "running", "star"];
            let now = prop(st, "copper_golem_pose").unwrap_or("");
            let next = poses[(poses.iter().position(|p| *p == now).unwrap_or(3) + 1) % 4];
            s.set_block(dim, p, gourd_data::with(st, "copper_golem_pose", next));
            sound_all(s, dim, p, sound::ENTITY_COPPER_GOLEM_BECOME_STATUE);
        }
        _ => return false,
    }
    true
}

/// What blocks do whatever the player holds.
fn bare(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, st: State, cursor: [f32; 3], may_build: bool) -> bool {
    match family(st) {
        Family::Door | Family::Trapdoor if gourd_data::opens_by_hand(st) => return open(s, dim, p, st, Some(id)),
        Family::Gate => {
            // gates open away from the player
            let ahead = heading(s, id);
            let st = if !prop_on(st, "open") && facing(st) == opposite(ahead) { set_facing(st, ahead) } else { st };
            return open(s, dim, p, st, Some(id));
        }
        Family::SweetBerries if prop_int(st, "age") > 1 => {
            loot(s, dim, p, st, "harvest/sweet_berry_bush", &ItemStack::EMPTY);
            s.block_sound(dim, p, sound::BLOCK_SWEET_BERRY_BUSH_PICK_BERRIES, 1.0, 0.8 + random() * 0.4, None);
            s.set_block(dim, p, set_int(st, "age", 1));
            return true;
        }
        Family::Vines | Family::VinesBody if prop_on(st, "berries") => {
            loot(s, dim, p, st, "harvest/cave_vine", &ItemStack::EMPTY);
            s.block_sound(dim, p, sound::BLOCK_CAVE_VINES_PICK_BERRIES, 1.0, 0.8 + random() * 0.4, None);
            s.set_block(dim, p, set_bool(st, "berries", false));
            return true;
        }
        _ => {}
    }
    match block_of(st).class {
        "CakeBlock" => {
            if !eat_cake(s, id) {
                return false;
            }
            let bites = prop_int(st, "bites");
            s.set_block(dim, p, if bites < 6 { set_int(st, "bites", bites + 1) } else { 0 });
        }
        "CandleCakeBlock" => {
            if !eat_cake(s, id) {
                return false;
            }
            crate::loot::drop_block(s, dim, p, st);
            s.set_block(dim, p, set_int(state::CAKE, "bites", 1));
        }
        "ComposterBlock" if prop_int(st, "level") == 8 => {
            let at = [p.0 as f64 + 0.15 + random() as f64 * 0.7, p.1 as f64 + 1.01, p.2 as f64 + 0.15 + random() as f64 * 0.7];
            s.drop_item(dim, at, [0.0, 0.2, 0.0], ItemStack::new(item::BONE_MEAL, 1), 10);
            s.set_block(dim, p, set_int(st, "level", 0));
            sound_all(s, dim, p, sound::BLOCK_COMPOSTER_EMPTY);
        }
        "FlowerPotBlock" if !is(st, block::FLOWER_POT) && may_build => {
            let plant = block_of(st).name.trim_start_matches("potted_").replace("azalea_bush", "azalea");
            if let Some(i) = id_of("item", &plant) {
                s.give(id, ItemStack::new(i, 1));
            }
            s.set_block(dim, p, state::FLOWER_POT);
        }
        "JukeboxBlock" if prop_on(st, "has_record") => {
            let disc = entity_at(s, dim, p, block_entity::JUKEBOX, 1).map(|e| std::mem::take(&mut e.items[0]));
            s.set_block(dim, p, set_bool(st, "has_record", false));
            s.level_event(dim, p, 1011, 0, None);
            if let Some(d) = disc {
                grow::pop(s, dim, offset(p, UP), d);
            }
        }
        "RespawnAnchorBlock" if prop_int(st, "charges") > 0 => {
            if dim != Dim::Nether {
                s.set_block(dim, p, 0);
                crate::combat::explode(s, dim, center(p), 5.0, true, None);
            }
        }
        "DragonEggBlock" => {
            for _ in 0..1000 {
                let q = (p.0 + roll(16) - roll(16), p.1 + roll(8) - roll(8), p.2 + roll(16) - roll(16));
                if s.world(dim).loaded(q) && s.world(dim).in_height(q.1) && is_air(s.block(dim, q)) {
                    s.set_block(dim, p, 0);
                    s.set_block(dim, q, st);
                    break;
                }
            }
        }
        "DecoratedPotBlock" => {
            sound_all(s, dim, p, sound::BLOCK_DECORATED_POT_INSERT_FAIL);
            wobble(s, dim, p, 1);
        }
        "LightBlock" if s.players[&id].op_level >= 2 && creative(s, id) && held(s, id, 0).id == item::LIGHT => {
            s.set_block(dim, p, set_int(st, "level", (prop_int(st, "level") + 1) % 16));
        }
        "BellBlock" => return ring(s, id, dim, p, st, cursor),
        _ => return false,
    }
    true
}

/// Opens or closes a door, trapdoor or gate. The other half of a door follows by itself.
pub fn open(s: &mut Server, dim: Dim, p: BlockPos, st: State, by: Option<EntityId>) -> bool {
    let now = !prop_on(st, "open");
    s.set_block(dim, p, set_bool(st, "open", now));
    if let Some((close, open)) = gourd_data::open_sounds(st) {
        s.block_sound(dim, p, if now { open } else { close }, 1.0, 0.9 + random() * 0.1, by);
    }
    true
}
fn heading(s: &Server, id: EntityId) -> usize {
    let yaw = s.players.get(&id).map_or(0.0, |p| p.body.yaw);
    [SOUTH, WEST, NORTH, EAST][(yaw as f64 / 90.0 + 0.5).floor() as i64 as usize & 3]
}
/// Redstone ore glows when touched.
pub fn light_ore(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if tagged!(st, "redstone_ores") && !prop_on(st, "lit") {
        s.set_block(dim, p, set_bool(st, "lit", true));
    }
}
fn loot(s: &mut Server, dim: Dim, p: BlockPos, st: State, table: &str, tool: &ItemStack) {
    let drops = crate::loot::roll(table, crate::loot::Context { tool: Some(tool), block: st, ..Default::default() });
    for i in drops {
        grow::pop(s, dim, p, i);
    }
}
fn eat_cake(s: &mut Server, id: EntityId) -> bool {
    let Some(p) = s.players.get_mut(&id) else { return false };
    if p.vitals.food >= 20 && !p.creative() {
        return false;
    }
    p.vitals.food = (p.vitals.food + 2).min(20);
    p.vitals.saturation = (p.vitals.saturation + 0.4).min(p.vitals.food as f32);
    crate::survival::send_all(s, id);
    true
}
fn block_event(s: &Server, dim: Dim, p: BlockPos, a: u8, b: u8) {
    let kind = info(s.block(dim, p)).block;
    s.broadcast_near(dim, center(p), 64.0, Packet::new(s2c::BLOCK_EVENT).pos(p).u8(a).u8(b).varint(kind as i32), None);
}
fn wobble(s: &Server, dim: Dim, p: BlockPos, style: u8) {
    block_event(s, dim, p, 1, style);
}
fn ring(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, st: State, cursor: [f32; 3]) -> bool {
    let Some(pl) = s.players.get(&id) else { return false };
    // the side towards the player; the bell only swings along its open sides
    let d = [pl.body.pos[0] - center(p)[0], pl.body.pos[2] - center(p)[2]];
    let f = if d[0].abs() > d[1].abs() {
        if d[0] > 0.0 { EAST } else { WEST }
    } else if d[1] > 0.0 {
        SOUTH
    } else {
        NORTH
    };
    let along = same_axis(f, facing(st));
    let swings = match prop(st, "attachment") {
        Some("floor") => along,
        Some("ceiling") => true,
        _ => !along,
    };
    if !swings || cursor[1] > 0.8125 {
        return false;
    }
    block_event(s, dim, p, 1, f as u8);
    s.block_sound(dim, p, sound::BLOCK_BELL_USE, 2.0, 1.0, None);
    true
}

/// Chance of a composter layer, or `None` for items that don't rot.
fn compost_odds(i: &ItemStack) -> Option<f32> {
    if i.is_empty() {
        return None;
    }
    let kind = item_components(i.id)["compostable"]["layers"].as_str()?;
    Some(match kind.rsplit('/').next()? {
        "low" => 0.3,
        "low_medium" => 0.5,
        "medium" => 0.65,
        "medium_high" => 0.85,
        _ => 1.0,
    })
}

/// Column and row of a click on the front of a block with `cols` x `rows` slots.
fn slot_at(st: State, face: usize, c: [f32; 3], cols: i32, rows: i32) -> Option<usize> {
    let across = match face {
        NORTH => 1.0 - c[0],
        SOUTH => c[0],
        WEST => c[2],
        EAST => 1.0 - c[2],
        _ => return None,
    };
    let part = |v: f32, n: i32| ((v * n as f32) as i32).clamp(0, n - 1);
    (face == facing(st)).then(|| (part(across, cols) + part(1.0 - c[1], rows) * cols) as usize)
}
#[allow(clippy::too_many_arguments)]
fn bookshelf(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State, face: usize, cursor: [f32; 3], held: &ItemStack) -> bool {
    let Some(slot) = slot_at(st, face, cursor, 3, 2) else { return false };
    let name = format!("slot_{slot}_occupied");
    let full = prop_on(st, &name);
    let book = !held.is_empty() && in_tag("item", "bookshelf_books", held.id);
    if !full && !book {
        return hand == 0;
    }
    if full && hand != 0 {
        return false;
    }
    let Some(e) = entity_at(s, dim, p, block_entity::CHISELED_BOOKSHELF, 6) else { return false };
    e.nbt.set("last_interacted_slot", slot as i32);
    let magic = |i: &ItemStack| i.id == item::ENCHANTED_BOOK;
    if full {
        let taken = std::mem::take(&mut e.items[slot]);
        sound_all(s, dim, p, if magic(&taken) { sound::BLOCK_CHISELED_BOOKSHELF_PICKUP_ENCHANTED } else { sound::BLOCK_CHISELED_BOOKSHELF_PICKUP });
        s.give(id, taken);
    } else {
        e.items[slot] = ItemStack { count: 1, ..held.clone() };
        sound_all(s, dim, p, if magic(held) { sound::BLOCK_CHISELED_BOOKSHELF_INSERT_ENCHANTED } else { sound::BLOCK_CHISELED_BOOKSHELF_INSERT });
        consume(s, id, hand);
    }
    s.set_block(dim, p, set_bool(st, &name, !full));
    true
}
#[allow(clippy::too_many_arguments)]
fn shelf(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, st: State, face: usize, cursor: [f32; 3], held: &ItemStack) -> bool {
    let Some(slot) = slot_at(st, face, cursor, 3, 1) else { return false };
    let Some(e) = entity_at(s, dim, p, block_entity::SHELF, 3) else { return false };
    if held.is_empty() && e.items[slot].is_empty() {
        return false;
    }
    let old = std::mem::replace(&mut e.items[slot], held.clone());
    show_items(e);
    let sound = match (held.is_empty(), old.is_empty()) {
        (true, _) => sound::BLOCK_SHELF_TAKE_ITEM,
        (_, true) => sound::BLOCK_SHELF_PLACE_ITEM,
        _ => sound::BLOCK_SHELF_SINGLE_SWAP,
    };
    sound_all(s, dim, p, sound);
    set_held(s, id, 0, old);
    true
}
/// Copies the items to where clients look for them.
fn show_items(e: &mut BlockEntity) {
    let list: Vec<gourd_protocol::Nbt> = e
        .items
        .iter()
        .enumerate()
        .filter(|(_, i)| !i.is_empty())
        .map(|(n, i)| gourd_protocol::compound! { "Slot" => n as i8, "id" => format!("minecraft:{}", i.name()), "count" => i.count })
        .collect();
    e.nbt.set("Items", list);
}

/// Game time at which the food in each campfire slot is done.
const CAMPFIRE_DUE: [&str; 4] = ["gourd:due0", "gourd:due1", "gourd:due2", "gourd:due3"];
/// Input item -> (result, ticks).
static CAMPFIRE_RECIPES: LazyLock<HashMap<u16, (u16, i32)>> = LazyLock::new(|| {
    let recipes: HashMap<String, serde_json::Value> = serde_json::from_str(include_str!("../../../../data/recipes.json")).unwrap_or_default();
    let mut out = HashMap::new();
    for r in recipes.values().filter(|r| r["type"].as_str() == Some("minecraft:campfire_cooking")) {
        let one = |v: &serde_json::Value| v.as_str().map(str::to_owned);
        let inputs =
            r["ingredient"].as_array().map_or_else(|| one(&r["ingredient"]).into_iter().collect(), |a| a.iter().filter_map(one).collect::<Vec<_>>());
        let Some(result) = r["result"]["id"].as_str().and_then(|n| id_of("item", gourd_data::strip_ns(n))) else { continue };
        let time = r["cookingtime"].as_i64().unwrap_or(100) as i32;
        for i in inputs.iter().filter_map(|n| id_of("item", gourd_data::strip_ns(n))) {
            out.insert(i, (result, time));
        }
    }
    out
});
/// Hands out what is done on a campfire.
pub fn campfire_tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let now = s.game_time as i64;
    let Some(e) = entity_at(s, dim, p, block_entity::CAMPFIRE, 4) else { return };
    let (mut done, mut next) = (vec![], None::<i64>);
    for (i, key) in CAMPFIRE_DUE.iter().enumerate().filter(|(i, _)| !e.items[*i].is_empty()).collect::<Vec<_>>() {
        // food on a campfire that went out waits
        let due = if prop_on(st, "lit") { e.nbt.i64(key).unwrap_or(0) } else { now + 20 };
        if due <= now {
            done.push(std::mem::take(&mut e.items[i]));
        } else {
            next = Some(next.map_or(due, |n| n.min(due)));
        }
    }
    show_items(e);
    for i in done {
        let (to, _) = CAMPFIRE_RECIPES.get(&i.id).copied().unwrap_or((i.id, 0));
        grow::pop(s, dim, p, ItemStack::new(to, 1));
    }
    if let Some(n) = next {
        s.schedule_tick(dim, p, (n - now) as u64);
    }
}

fn cauldron(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State, held: &ItemStack) -> bool {
    let level = prop_int(st, "level");
    let water = is(st, block::WATER_CAULDRON);
    let drowned = info(s.block(dim, offset(p, UP))).fluid_kind() == 1;
    let lower = |by: i32| if level - by > 0 { set_int(st, "level", level - by) } else { state::CAULDRON };
    let bucket = |i: u16| ItemStack::new(i, 1);
    let (new, item, sound) = match held.id {
        item::WATER_BUCKET => (set_int(state::WATER_CAULDRON, "level", 3), bucket(item::BUCKET), sound::ITEM_BUCKET_EMPTY),
        item::LAVA_BUCKET | item::POWDER_SNOW_BUCKET if drowned => return true,
        item::LAVA_BUCKET => (state::LAVA_CAULDRON, bucket(item::BUCKET), sound::ITEM_BUCKET_EMPTY_LAVA),
        item::POWDER_SNOW_BUCKET => (set_int(state::POWDER_SNOW_CAULDRON, "level", 3), bucket(item::BUCKET), sound::ITEM_BUCKET_EMPTY_POWDER_SNOW),
        item::BUCKET if is(st, block::LAVA_CAULDRON) => (state::CAULDRON, bucket(item::LAVA_BUCKET), sound::ITEM_BUCKET_FILL_LAVA),
        item::BUCKET if level == 3 && water => (state::CAULDRON, bucket(item::WATER_BUCKET), sound::ITEM_BUCKET_FILL),
        item::BUCKET if level == 3 => (state::CAULDRON, bucket(item::POWDER_SNOW_BUCKET), sound::ITEM_BUCKET_FILL_POWDER_SNOW),
        item::GLASS_BOTTLE if water => (lower(1), water_bottle(), sound::ITEM_BOTTLE_FILL),
        _ if is_water_bottle(held) && is(st, block::CAULDRON) => {
            (set_int(state::WATER_CAULDRON, "level", 1), bucket(item::GLASS_BOTTLE), sound::ITEM_BOTTLE_EMPTY)
        }
        _ if is_water_bottle(held) && water && level < 3 => (set_int(st, "level", level + 1), bucket(item::GLASS_BOTTLE), sound::ITEM_BOTTLE_EMPTY),
        _ if !water => return false,
        // washing colours off
        i if in_tag("item", "shulker_boxes", i) && i != item::SHULKER_BOX => {
            set_held(s, id, hand, ItemStack { id: item::SHULKER_BOX, ..held.clone() });
            s.set_block(dim, p, lower(1));
            return true;
        }
        _ => {
            let Some(c) = id_of("data_component_type", "dyed_color").filter(|c| held.component(*c).is_some()) else { return false };
            let mut clean = held.clone();
            clean.clear_component(c);
            set_held(s, id, hand, clean);
            s.set_block(dim, p, lower(1));
            return true;
        }
    };
    s.set_block(dim, p, new);
    exchange(s, id, hand, item);
    sound_all(s, dim, p, sound);
    true
}

// ---- items on blocks ----

/// Tools, bone meal, fire... used on a block that did nothing by itself.
pub fn item_on_block(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, face: usize) -> bool {
    let held = held(s, id, hand);
    if held.is_empty() || s.players.get(&id).is_none_or(|p| p.gamemode == GameMode::Adventure) {
        return false;
    }
    let st = s.block(dim, p);
    match held.id {
        item::BONE_MEAL => {
            let done = grow::bonemeal(s, dim, p, face);
            if done {
                consume(s, id, hand);
            }
            done
        }
        item::FLINT_AND_STEEL | item::FIRE_CHARGE => {
            let lightable = tagged!(st, "campfires") || tagged!(st, "candles") || tagged!(st, "candle_cakes");
            if lightable && !prop_on(st, "lit") && !prop_on(st, "waterlogged") {
                s.set_block(dim, p, set_bool(st, "lit", true));
            } else if !fire::ignite(s, dim, offset(p, face)) {
                return false;
            }
            if held.id == item::FIRE_CHARGE {
                s.block_sound(dim, p, sound::ITEM_FIRECHARGE_USE, 1.0, (random() - random()) * 0.2 + 1.0, None);
                consume(s, id, hand);
            } else {
                s.block_sound(dim, offset(p, face), sound::ITEM_FLINTANDSTEEL_USE, 1.0, 0.8 + random() * 0.4, Some(id));
                wear(s, id, hand);
            }
            true
        }
        item::SHEARS => {
            // stops kelp and vines from growing
            if family(st) != Family::Vines || prop_int(st, "age") >= 25 {
                return false;
            }
            s.set_block(dim, p, set_int(st, "age", 25));
            s.block_sound(dim, p, sound::BLOCK_GROWING_PLANT_CROP, 1.0, 1.0, Some(id));
            wear(s, id, hand);
            true
        }
        item::HONEYCOMB => transform(s, id, hand, dim, p, st, face, "honeycomb"),
        item::ENDER_EYE if is(st, block::END_PORTAL_FRAME) && !prop_on(st, "eye") => {
            s.set_block(dim, p, set_bool(st, "eye", true));
            s.level_event(dim, p, 1503, 0, None);
            consume(s, id, hand);
            end_portal(s, dim, p);
            true
        }
        i if in_tag("item", "axes", i) => {
            let p1 = &s.players[&id];
            // a shield in the other hand is for blocking
            if hand == 0 && !p1.sneaking && p1.inventory.slots[p1.inventory.hand_slot(1)].id == item::SHIELD {
                return false;
            }
            transform(s, id, hand, dim, p, st, face, "axe")
        }
        i if in_tag("item", "hoes", i) => transform(s, id, hand, dim, p, st, face, "hoe"),
        i if in_tag("item", "shovels", i) => {
            if tagged!(st, "campfires") && face != DOWN && fire::extinguish(s, dim, p) {
                wear(s, id, hand);
                return true;
            }
            transform(s, id, hand, dim, p, st, face, "shovel")
        }
        _ => false,
    }
}
#[allow(clippy::too_many_arguments)]
fn transform(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State, face: usize, tool: &str) -> bool {
    let above = s.block(dim, offset(p, UP));
    let fits =
        |t: &&gourd_data::Transform| t.blocks.contains_key(&info(st).block) && !(t.need_air && !is_air(above)) && !(t.not_below && face == DOWN);
    let Some(t) = gourd_data::transforms(tool).iter().find(fits) else { return false };
    let event = match &*t.particle {
        "wax_on" => 3003,
        "wax_off" => 3004,
        "scrape" => 3005,
        _ => 0,
    };
    let partner = (family(st) == Family::Chest && prop(st, "type") != Some("single")).then(|| offset(p, chest_partner(st)));
    super::replace_kind(s, dim, p, st, t.blocks[&info(st).block]);
    if event != 0 {
        s.level_event(dim, p, event, 0, None);
        if let Some(q) = partner {
            s.level_event(dim, q, event, 0, None);
        }
    }
    s.block_sound(dim, p, t.sound, 1.0, 1.0, Some(id));
    if !t.loot.is_empty() {
        let tool = held(s, id, hand);
        for i in crate::loot::roll(&t.loot, crate::loot::Context { tool: Some(&tool), block: st, ..Default::default() }) {
            grow::pop(s, dim, offset(p, face), i);
        }
    }
    if tool == "honeycomb" {
        consume(s, id, hand)
    } else {
        wear(s, id, hand)
    }
    true
}
/// Opens the portal when the last of the twelve eyes is in.
fn end_portal(s: &mut Server, dim: Dim, p: BlockPos) {
    let w = s.world(dim);
    for (cx, cz) in (-3..=3).flat_map(|x| (-3..=3).map(move |z| (p.0 + x, p.2 + z))) {
        let ring = [(NORTH, 0, 2), (SOUTH, 0, -2), (WEST, 2, 0), (EAST, -2, 0)];
        let complete = ring.iter().all(|(f, x, z)| {
            (-1..=1).all(|i| {
                let q = if *x == 0 { (cx + i, p.1, cz + z) } else { (cx + x, p.1, cz + i) };
                let st = w.get(q);
                is(st, block::END_PORTAL_FRAME) && prop_on(st, "eye") && facing(st) == *f
            })
        });
        if complete {
            for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
                s.set_block(dim, (cx + x, p.1, cz + z), state::END_PORTAL);
            }
            return s.level_event(dim, (cx, p.1, cz), 1038, 0, None);
        }
    }
}

// ---- buckets, bottles and water plants, which look for the water themselves ----

/// First block on the player's line of sight, counting fluid sources if wanted.
fn target(s: &Server, id: EntityId, fluids: bool) -> Option<(Dim, BlockPos, usize)> {
    let p = s.players.get(&id)?;
    let (dim, eye, look) = (p.body.dim, p.body.eye(), p.body.look());
    let w = s.world(dim);
    let reach = if p.creative() { 5.0 } else { 4.5 };
    // walk from block border to block border
    let mut q = crate::entity::block_pos(eye);
    let mut face = opposite(DOWN);
    let mut t = 0.0;
    while t <= reach {
        let st = w.get(q);
        let i = info(st);
        if fluids && i.fluid != 0 && i.fluid_source() || is(st, block::POWDER_SNOW) {
            return Some((dim, q, face));
        }
        if !is_air(st) && i.outline != 0 {
            let o = [eye[0] - q.0 as f64, eye[1] - q.1 as f64, eye[2] - q.2 as f64];
            let hit = gourd_data::shape(i.outline).iter().filter_map(|b| crossing(o, look, b)).min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((d, f)) = hit
                && d <= reach
            {
                return Some((dim, q, f));
            }
        }
        let borders = [(q.1, look[1], eye[1], DOWN), (q.2, look[2], eye[2], NORTH), (q.0, look[0], eye[0], WEST)];
        let next = borders.iter().map(|(b, v, e, f)| {
            let edge = if *v > 0.0 { b + 1 } else { *b } as f64;
            (if v.abs() < 1e-9 { f64::INFINITY } else { (edge - e) / v }, if *v > 0.0 { f + 1 } else { *f })
        });
        let (d, f) = next.min_by(|a, b| a.0.total_cmp(&b.0))?;
        (t, q, face) = (d, offset(q, f), opposite(f));
    }
    None
}
/// Where a ray enters a box: distance and face.
fn crossing(o: [f64; 3], v: [f64; 3], b: &gourd_data::Aabb) -> Option<(f64, usize)> {
    let (mut from, mut to, mut face) = (0.0, f64::INFINITY, UP);
    for (a, neg) in [(1, DOWN), (2, NORTH), (0, WEST)] {
        if v[a].abs() < 1e-9 {
            if o[a] < b.min[a] || o[a] > b.max[a] {
                return None;
            }
            continue;
        }
        let (near, far) = if v[a] > 0.0 { (b.min[a], b.max[a]) } else { (b.max[a], b.min[a]) };
        let (n, f) = ((near - o[a]) / v[a], (far - o[a]) / v[a]);
        if n > from {
            (from, face) = (n, if v[a] > 0.0 { neg } else { neg + 1 });
        }
        to = f64::min(to, f);
    }
    (from <= to).then_some((from, face))
}

/// Items that act where the player looks. True if the click is used up.
pub fn item_in_air(s: &mut Server, id: EntityId, hand: i32) -> bool {
    let held = held(s, id, hand);
    let Some(gamemode) = s.players.get(&id).map(|p| p.gamemode) else { return false };
    if held.is_empty() || !matches!(gamemode, GameMode::Survival | GameMode::Creative) {
        return false;
    }
    match held.id {
        item::BUCKET => {
            let Some((dim, p, _)) = target(s, id, true) else { return false };
            fill_bucket(s, id, hand, dim, p)
        }
        item::GLASS_BOTTLE => {
            let Some((dim, p, _)) = target(s, id, true) else { return false };
            if info(s.block(dim, p)).fluid_kind() != 1 {
                return false;
            }
            s.block_sound(dim, p, sound::ITEM_BOTTLE_FILL, 1.0, 1.0, Some(id));
            exchange(s, id, hand, water_bottle());
            true
        }
        item::LILY_PAD | item::FROGSPAWN => {
            let Some((dim, p, _)) = target(s, id, true) else { return false };
            let (w, q) = (s.world(dim), offset(p, UP));
            let st = if held.id == item::LILY_PAD { state::LILY_PAD } else { state::FROGSPAWN };
            if !is_air(w.get(q)) || !can_survive(w, q, st) {
                s.resend(id, q);
                return false;
            }
            s.set_block(dim, q, st);
            place_sound(s, dim, q, st, None);
            consume(s, id, hand);
            true
        }
        _ => {
            let name = held.name();
            if !name.ends_with("_bucket") || matches!(held.id, item::MILK_BUCKET | item::POWDER_SNOW_BUCKET) {
                return false;
            }
            let Some((dim, p, face)) = target(s, id, false) else { return false };
            pour(s, id, hand, dim, p, face, &held)
        }
    }
}
fn fill_bucket(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos) -> bool {
    let st = s.block(dim, p);
    let i = info(st);
    let (left, full, sound) = if is(st, block::POWDER_SNOW) {
        s.level_event(dim, p, 2001, st as i32, Some(id));
        (0, item::POWDER_SNOW_BUCKET, sound::ITEM_BUCKET_FILL_POWDER_SNOW)
    } else if !i.fluid_source() {
        return false;
    } else if prop_on(st, "waterlogged") {
        (set_bool(st, "waterlogged", false), item::WATER_BUCKET, sound::ITEM_BUCKET_FILL)
    } else if family(st) == Family::BubbleColumn || st == state::WATER {
        (0, item::WATER_BUCKET, sound::ITEM_BUCKET_FILL)
    } else if st == state::LAVA {
        (0, item::LAVA_BUCKET, sound::ITEM_BUCKET_FILL_LAVA)
    } else {
        return false;
    };
    s.set_block(dim, p, left);
    s.block_sound(dim, p, sound, 1.0, 1.0, Some(id));
    exchange(s, id, hand, ItemStack::new(full, 1));
    // things that only live in water may have lost it
    if left != 0 && !can_survive(s.world(dim), p, left) {
        s.destroy_block(dim, p, true);
    }
    true
}
fn pour(s: &mut Server, id: EntityId, hand: i32, dim: Dim, clicked: BlockPos, face: usize, held: &ItemStack) -> bool {
    let lava = held.id == item::LAVA_BUCKET;
    let fits = |st: State| {
        let i = info(st);
        is_air(st)
            || i.is(flag::REPLACEABLE)
            || !i.is(flag::SOLID) && i.collision == 0 && !crate::fluids::is_container(st)
            || !lava && crate::fluids::takes_water(st)
    };
    let sneaking = s.players[&id].sneaking;
    // into the clicked block if it can hold water, else in front of it
    let st = s.block(dim, clicked);
    let into = !lava && crate::fluids::takes_water(st) && !sneaking || is_air(st) || info(st).is(flag::REPLACEABLE);
    let p = if into { clicked } else { offset(clicked, face) };
    let w = s.world(dim);
    let st = w.get(p);
    if !w.in_height(p.1) || !w.loaded(p) || !fits(st) && family(st) != Family::Liquid {
        s.resend(id, p);
        return false;
    }
    if !lava && s.evaporates(dim) {
        s.block_sound(dim, p, sound::BLOCK_FIRE_EXTINGUISH, 0.5, 2.6 + (random() - random()) * 0.8, None);
        s.level_event(dim, p, 1501, 0, None);
    } else if !lava && crate::fluids::takes_water(st) {
        s.set_block(dim, p, set_bool(st, "waterlogged", true));
        fire::extinguish(s, dim, p);
    } else {
        if !is_air(st) && family(st) != Family::Liquid {
            s.destroy_block(dim, p, true);
        }
        s.set_block(dim, p, if lava { state::LAVA } else { state::WATER });
        // a source that was already there still counts as poured
        crate::fluids::schedule(s, dim, p);
    }
    let fish = held.name().trim_end_matches("_bucket");
    let sound = match held.id {
        item::LAVA_BUCKET => sound::ITEM_BUCKET_EMPTY_LAVA,
        item::WATER_BUCKET => sound::ITEM_BUCKET_EMPTY,
        item::AXOLOTL_BUCKET => sound::ITEM_BUCKET_EMPTY_AXOLOTL,
        item::TADPOLE_BUCKET => sound::ITEM_BUCKET_EMPTY_TADPOLE,
        _ => sound::ITEM_BUCKET_EMPTY_FISH,
    };
    if !matches!(held.id, item::LAVA_BUCKET | item::WATER_BUCKET)
        && let Some(kind) = id_of("entity_type", fish)
    {
        crate::mobs::spawn_mob(s, dim, [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5], kind);
    }
    s.block_sound(dim, p, sound, 1.0, 1.0, Some(id));
    exchange(s, id, hand, ItemStack::new(item::BUCKET, 1));
    true
}

// ---- placing, picking ----

/// Sound of placing a block, for everyone but the one who placed it.
pub fn place_sound(s: &Server, dim: Dim, p: BlockPos, st: State, except: Option<i32>) {
    let set = gourd_data::sounds(st);
    if let Some(sound) = set.place {
        s.block_sound(dim, p, sound, (set.volume + 1.0) / 2.0, set.pitch * 0.8, except);
    }
}
/// Finds where and how `item` would be placed.
pub fn placement(s: &Server, id: EntityId, block: &gourd_data::Block, clicked: BlockPos, face: usize, cursor: [f32; 3]) -> Option<(BlockPos, State)> {
    let at = Placing::new(s, id, block, clicked, face, cursor)?;
    let dim = s.players.get(&id)?.body.dim;
    let mut power = crate::redstone::power_at(s, dim, at.pos) > 0;
    if family(block.default) == Family::Door {
        power |= crate::redstone::power_at(s, dim, offset(at.pos, UP)) > 0;
    }
    Some((at.pos, at.state(block, power)?))
}
/// After a player placed a block: the other half, sign editor, sounds.
pub fn placed(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, st: State) {
    place_sound(s, dim, p, st, Some(id));
    let above = offset(p, UP);
    match family(st) {
        Family::MossyCarpet if is_air(s.block(dim, above)) => {
            let top = grow::moss_topper(s.world(dim), above, st, 0.5);
            if top != 0 {
                s.set_block(dim, above, top);
            }
        }
        _ if signs::is_sign(st) => signs::open(s, id, dim, p, true),
        _ => {}
    }
}
/// Puts a placed block together with its second half, which must exist before neighbours hear about the first.
pub fn put(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let (q, other) = match family(st) {
        Family::Door => (offset(p, UP), gourd_data::with(st, "half", "upper")),
        Family::Bed => (offset(p, facing(st)), gourd_data::with(st, "part", "head")),
        Family::DoublePlant | Family::SmallDripleaf => {
            let q = offset(p, UP);
            (q, set_bool(gourd_data::with(st, "half", "upper"), "waterlogged", water_source(s.block(dim, q))))
        }
        _ => {
            s.set_block(dim, p, st);
            return;
        }
    };
    let old = s.world_mut(dim).set_raw(q, other);
    s.set_block(dim, p, st);
    super::block_changed(s, dim, q, old, other);
}

/// Middle click: puts the block's item into the player's hand.
pub fn pick_block(s: &mut Server, id: EntityId, p: BlockPos) {
    let Some(pl) = s.players.get(&id) else { return };
    let (dim, near) = (pl.body.dim, crate::entity::distance(pl.body.eye(), center(p)) < 8.0);
    let b = block_of(s.block(dim, p));
    let id_item = match b.id {
        // blocks whose name differs from what they are made with
        block::WATER_CAULDRON | block::LAVA_CAULDRON | block::POWDER_SNOW_CAULDRON => item::CAULDRON,
        _ if b.item != 0 => b.item,
        _ => id_of("item", b.name.trim_start_matches("potted_")).unwrap_or(0),
    };
    if !near || id_item == 0 {
        return;
    }
    give_picked(s, id, ItemStack::new(id_item, 1));
}
/// Selects an item in the inventory, or adds it in creative mode.
pub fn give_picked(s: &mut Server, id: EntityId, item: ItemStack) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let creative = p.creative();
    let inv = &mut p.inventory;
    let found = (HOTBAR..HOTBAR + 9).chain(9..HOTBAR).find(|i| inv.slots[*i].stacks_with(&item) && !inv.slots[*i].is_empty());
    // the first empty hotbar slot from the selected one on, or the selected one
    let free = (0..9).map(|i| (inv.selected + i) % 9).find(|i| inv.slots[HOTBAR + i].is_empty()).unwrap_or(inv.selected);
    match found {
        Some(i) if i >= HOTBAR => inv.selected = i - HOTBAR,
        Some(i) => {
            inv.slots.swap(i, HOTBAR + free);
            inv.selected = free;
        }
        None if creative => {
            let old = std::mem::replace(&mut inv.slots[HOTBAR + free], item);
            if let Some(empty) = (9..HOTBAR).find(|i| inv.slots[*i].is_empty()) {
                inv.slots[empty] = old;
            }
            inv.selected = free;
        }
        None => return,
    }
    p.send(Packet::new(s2c::SET_HELD_SLOT).varint(p.inventory.selected as i32));
    s.send_inventory(id);
}
