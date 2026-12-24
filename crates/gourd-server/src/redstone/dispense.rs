//! Dispensers and droppers. What an item does comes from its `dispense_behavior` component.
use super::signal::{DOWN, UP};
use super::{facts, tnt};
use crate::blocks::{center, offset};
use crate::entity::{Body, EntityId, Vec3};
use crate::server::Server;
use gourd_data::{
    DISPENSE_BEHAVIORS, State, block, block_in_tag, block_of, entity, flag, id_of, info, item, prop, prop_int, prop_on, sound, state, with,
};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::{BlockPos, Dim};
use rand::seq::IteratorRandom;
use serde_json::Value;

struct Source {
    dim: Dim,
    pos: BlockPos,
    /// Where it points.
    dir: usize,
    target: BlockPos,
}
enum Outcome {
    /// It worked; this goes back into the slot.
    Done(ItemStack),
    /// Not possible here, try the item's next behaviour.
    Pass,
    /// Not possible, and don't try anything else.
    Stop,
}
use Outcome::{Done, Pass, Stop};

fn less(mut i: ItemStack) -> Outcome {
    i.take(1);
    Done(i)
}

/// Fires a dispenser or dropper once.
pub fn dispense(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let dir = facts(st).facing as usize;
    let src = Source { dim, pos: p, dir, target: offset(p, dir) };
    // a trap nobody touched yet has its items still to come
    crate::containers::fill_loot(s, dim, p);
    let items = super::signal::block_entity(s.world(dim), p).map_or(&[][..], |b| &b.items);
    let Some(slot) = (0..items.len()).filter(|i| !items[*i].is_empty()).choose(&mut rand::rng()) else {
        return s.level_event(dim, p, 1001, 0, None);
    };
    let stack = items[slot].clone();
    let name = match info(st).block {
        block::DROPPER => "dropper",
        _ => gourd_data::strip_ns(gourd_data::item_components(stack.id)["dispense_behavior"].as_str().unwrap_or("default")),
    };
    for how in DISPENSE_BEHAVIORS[name].as_array().into_iter().flatten() {
        let kind = gourd_data::strip_ns(how["type"].as_str().unwrap_or(""));
        match run(s, &src, kind, how, stack.clone()) {
            Pass => continue,
            Stop => return,
            Done(rest) => {
                put(s, dim, p, slot, rest);
                success_effects(s, &src, kind, how);
                return;
            }
        }
    }
    s.level_event(dim, p, 1001, 0, None);
    s.level_event(dim, p, 2000, dir as i32, None);
}

fn success_effects(s: &Server, src: &Source, kind: &str, how: &Value) {
    let mouth = beyond(src, 0.5, [0.0; 3]);
    match kind {
        "insert_into_container" => return,
        "shoot_projectile" => {
            let custom = how["sound"]["sound"].as_str().and_then(|n| id_of("sound_event", n));
            let volume = how["sound"]["volume"].as_f64().unwrap_or(1.0) as f32;
            let pitch = &how["sound"]["pitch"];
            // either a number or a random range
            let from = |a: &str, b: &str| pitch[a].as_f64().or(pitch[b].as_f64());
            let pitch = match (from("min", "min_inclusive"), from("max", "max_exclusive")) {
                (Some(lo), Some(hi)) => lo + rand::random::<f64>() * (hi - lo),
                _ => pitch.as_f64().unwrap_or(1.2),
            };
            s.sound(src.dim, mouth, custom.unwrap_or(sound::BLOCK_DISPENSER_LAUNCH), 4, volume, pitch as f32, None);
        }
        "ignite" => s.sound(src.dim, center(src.target), sound::ITEM_FLINTANDSTEEL_USE, 4, 1.0, 0.8 + rand::random::<f32>() * 0.4, None),
        "fill_bottle" => s.sound(src.dim, mouth, sound::ITEM_BOTTLE_FILL, 4, 1.0, 1.0, None),
        _ => s.level_event(src.dim, src.pos, 1000, 0, None),
    }
    s.level_event(src.dim, src.pos, 2000, src.dir as i32, None);
}
fn beyond(src: &Source, distance: f64, add: Vec3) -> Vec3 {
    let (c, f) = (center(src.pos), direction(src.dir));
    std::array::from_fn(|i| c[i] + f[i] * distance + add[i])
}
fn direction(d: usize) -> Vec3 {
    let f = crate::blocks::FACES[d];
    [f.0 as f64, f.1 as f64, f.2 as f64]
}
/// Random value around `mid`, at most `spread` away, most often close to it.
fn triangle(mid: f64, spread: f64) -> f64 {
    mid + spread * (rand::random::<f64>() - rand::random::<f64>())
}

fn put(s: &mut Server, dim: Dim, p: BlockPos, slot: usize, item: ItemStack) {
    if let Some(c) = s.world_mut(dim).chunk_at_mut(p)
        && let Some(i) = c.block_entities.get_mut(&p).and_then(|b| b.items.get_mut(slot))
    {
        *i = item;
        c.dirty = true;
        super::container_changed(s, dim, p);
    }
}
/// Adds to the slots of a block, as far as it fits. Returns the rest.
fn insert(s: &mut Server, dim: Dim, p: BlockPos, slots: impl Iterator<Item = usize> + Clone, mut item: ItemStack) -> ItemStack {
    let Some(c) = s.world_mut(dim).chunk_at_mut(p) else { return item };
    let Some(b) = c.block_entities.get_mut(&p) else { return item };
    let before = item.count;
    for i in slots {
        let Some(slot) = b.items.get_mut(i) else { break };
        if slot.is_empty() {
            *slot = item.take(item.max_stack());
        } else if slot.stacks_with(&item) {
            let n = item.count.min(slot.max_stack() - slot.count).max(0);
            slot.count += n;
            item.take(n);
        }
        if item.is_empty() {
            break;
        }
    }
    if item.count != before {
        c.dirty = true;
        super::container_changed(s, dim, p);
    }
    item
}
/// One item turned into another (a filled bucket): the rest stays, the new one goes to a free slot or out of the front.
fn exchange(s: &mut Server, src: &Source, mut stack: ItemStack, new: ItemStack) -> Outcome {
    stack.take(1);
    if stack.is_empty() {
        return Done(new);
    }
    let rest = insert(s, src.dim, src.pos, 0..9, new);
    drop_item(s, src, rest);
    Done(stack)
}
fn drop_item(s: &mut Server, src: &Source, item: ItemStack) {
    let mut at = beyond(src, 0.7, [0.0; 3]);
    at[1] -= if src.dir <= UP { 0.125 } else { 0.15625 };
    let (f, speed) = (direction(src.dir), rand::random::<f64>() * 0.1 + 0.2);
    let spread = 0.0172275 * 6.0;
    s.drop_item(src.dim, at, [triangle(f[0] * speed, spread), triangle(0.2, spread), triangle(f[2] * speed, spread)], item, 10);
}

fn run(s: &mut Server, src: &Source, kind: &str, how: &Value, mut stack: ItemStack) -> Outcome {
    let (dim, target) = (src.dim, src.target);
    let st = s.block(dim, target);
    match kind {
        "drop_item" => {
            let one = stack.take(1);
            drop_item(s, src, one);
            Done(stack)
        }
        "insert_into_container" => {
            if !crate::containers::is_storage(s, dim, target)
                && let Some(cart) = crate::cargo::cart_at(s, dim, target)
            {
                let one = stack.take(1);
                return if crate::cargo::insert(s, cart, one).is_empty() { Done(stack) } else { Stop };
            }
            if !crate::containers::is_storage(s, dim, target) || block_of(st).class == "LecternBlock" {
                return Pass;
            }
            let one = stack.take(1);
            if crate::containers::insert(s, dim, target, src.dir ^ 1, one).is_empty() { Done(stack) } else { Stop }
        }
        "shoot_projectile" => {
            let name = match stack.name() {
                "fire_charge" => "small_fireball",
                "tipped_arrow" => "arrow",
                n if n.ends_with("_egg") => "egg",
                n => n,
            };
            let Some(kind) = id_of("entity_type", name) else { return Pass };
            let num = |k: &str| how[k].as_f64().unwrap_or(0.0);
            let add = std::array::from_fn(|i| how["offset"][i].as_f64().unwrap_or(0.0));
            let (spread, power) = (0.0172275 * num("uncertainty"), num("power"));
            let vel = direction(src.dir).map(|c| triangle(c, spread) * power);
            let damage = if name.ends_with("arrow") { 2.0 } else { 0.0 };
            let one = stack.take(1);
            crate::combat::shoot_item(s, None, kind, dim, beyond(src, num("scale"), add), vel, damage, one);
            Done(stack)
        }
        "empty_bucket" => empty_bucket(s, src, st, stack),
        "fill_bucket" => {
            let (filled, left) = match block_of(st).name {
                "water" if info(st).fluid_source() => (item::WATER_BUCKET, 0),
                "lava" if info(st).fluid_source() => (item::LAVA_BUCKET, 0),
                "powder_snow" => (item::POWDER_SNOW_BUCKET, 0),
                _ if prop_on(st, "waterlogged") => (item::WATER_BUCKET, with(st, "waterlogged", "false")),
                _ => return Pass,
            };
            s.set_block(dim, target, left);
            exchange(s, src, stack, ItemStack::new(filled, 1))
        }
        "fill_bottle" => {
            if prop_int(st, "honey_level") >= 5 {
                s.set_block(dim, target, with(st, "honey_level", "0"));
                crate::devices::hive::harvested(s, dim, target, None);
                exchange(s, src, stack, ItemStack::new(item::HONEY_BOTTLE, 1))
            } else if info(st).fluid_kind() == 1 {
                exchange(s, src, stack, water_bottle())
            } else {
                Pass
            }
        }
        "convert_to_mud" => {
            if !block_in_tag(st, "convertable_to_mud") || !is_water_bottle(&stack) {
                return Pass;
            }
            s.set_block(dim, target, state::MUD);
            exchange(s, src, stack, ItemStack::new(item::GLASS_BOTTLE, 1))
        }
        "ignite" => {
            let below = s.block(dim, offset(target, DOWN));
            if block_of(st).id == block::TNT {
                super::prime_tnt(s, dim, target, tnt::FUSE, None);
                s.set_block(dim, target, 0);
            } else if info(st).is(flag::AIR) && (info(below).face_sturdy(UP) || info(below).is(flag::LAVA_IGNITES)) {
                let fire = if block_in_tag(below, "soul_fire_base_blocks") { state::SOUL_FIRE } else { state::FIRE };
                s.set_block(dim, target, fire);
            } else if prop(st, "lit") == Some("false")
                && !prop_on(st, "waterlogged")
                && matches!(block_of(st).class, "CampfireBlock" | "CandleBlock" | "CandleCakeBlock")
            {
                s.set_block(dim, target, with(st, "lit", "true"));
            } else {
                return Pass;
            }
            crate::stats::wear(&mut stack, 1);
            Done(stack)
        }
        "grow_plant" => {
            if !crate::blocks::grow::bonemeal(s, dim, target, 1) {
                return Pass;
            }
            less(stack)
        }
        "spawn_mob" => {
            let id = gourd_data::item_components(stack.id)["entity_data"]["id"].as_str().and_then(|n| id_of("entity_type", n));
            let Some(kind) = id else { return Pass };
            let at = [target.0 as f64 + 0.5, target.1 as f64, target.2 as f64 + 0.5];
            if crate::mobs::spawn_mob(s, dim, at, kind).is_none() {
                return Pass;
            }
            less(stack)
        }
        "spawn_tnt" => {
            super::prime_tnt(s, dim, target, tnt::FUSE, None);
            less(stack)
        }
        "place_block" => {
            let Some(b) = gourd_data::block_for_item(stack.id) else { return Pass };
            if !info(st).is(flag::REPLACEABLE) && !info(st).is(flag::AIR) {
                return Pass;
            }
            let up = info(s.block(dim, offset(target, DOWN))).is(flag::AIR);
            let face = if up { src.dir } else { UP };
            s.set_block(dim, target, with(b.default, "facing", crate::blocks::FACE_NAMES[face]));
            crate::containers::placed(s, dim, target, &stack);
            less(stack)
        }
        "charge_respawn_anchor" => {
            let charges = prop_int(st, "charges");
            if block_of(st).id != block::RESPAWN_ANCHOR || charges >= 4 {
                return Pass;
            }
            s.set_block(dim, target, with(st, "charges", &(charges + 1).to_string()));
            s.sound(dim, center(target), sound::BLOCK_RESPAWN_ANCHOR_CHARGE, 4, 1.0, 1.0, None);
            less(stack)
        }
        "transform_block" if stack.id == item::HONEYCOMB => {
            let text = gourd_data::state_string(st);
            let Some(waxed) = gourd_data::parse_state(&format!("waxed_{}", gourd_data::strip_ns(&text))) else { return Pass };
            s.set_block(dim, target, waxed);
            s.level_event(dim, target, 3003, 0, None);
            less(stack)
        }
        "spawn_golem_from_carved_pumpkin" => {
            if st != 0 || !crate::golems::wants_head(s, dim, target) {
                return Pass;
            }
            s.set_block(dim, target, state::CARVED_PUMPKIN);
            less(stack)
        }
        "spawn_wither_from_wither_skeleton_skull" => {
            if st != 0 || !crate::bosses::wants_skull(s, dim, target) {
                return Pass;
            }
            // looks where the dispenser points
            let turn = [0, 0, 0, 8, 4, 12][src.dir];
            s.set_block(dim, target, with(state::WITHER_SKELETON_SKULL, "rotation", &turn.to_string()));
            crate::bosses::skull_placed(s, dim, target);
            less(stack)
        }
        "equip" => {
            let one = ItemStack { count: 1, ..stack.clone() };
            if equip(s, dim, target, one) { less(stack) } else { Pass }
        }
        "shear" => {
            if prop_int(st, "honey_level") >= 5 {
                crate::blocks::usage::cut_honeycomb(s, dim, target, st, &stack);
                s.set_block(dim, target, with(st, "honey_level", "0"));
                crate::devices::hive::harvested(s, dim, target, None);
            } else if !inside(s, dim, target).into_iter().any(|id| crate::devices::leash::cut(s, id) || crate::mobs::shear(s, id)) {
                return Pass;
            }
            crate::stats::wear(&mut stack, 1);
            Done(stack)
        }
        "place_armor_stand" => {
            let at = [target.0 as f64 + 0.5, target.1 as f64, target.2 as f64 + 0.5];
            let yaw = [0.0, 0.0, 180.0, 0.0, 90.0, -90.0][src.dir];
            if crate::devices::stand::put(s, dim, at, yaw, &stack) { less(stack) } else { Pass }
        }
        // boats, minecarts and brushing fall through to the next behaviour, mostly dropping the item
        _ => Pass,
    }
}
/// Entities other than players that reach into a block.
fn inside(s: &Server, dim: Dim, p: BlockPos) -> Vec<EntityId> {
    let hit = |b: &Body| crate::physics::overlaps(&crate::physics::body_box(b), &cell(p));
    let mut all: Vec<EntityId> = s.world(dim).entities.values().filter(|e| !e.removed && hit(&e.body)).map(|e| e.body.id).collect();
    all.sort();
    all
}
/// Puts something wearable on whoever stands in a block and has nothing there yet.
fn equip(s: &mut Server, dim: Dim, p: BlockPos, one: ItemStack) -> bool {
    let wearable = crate::stats::component(&one, "equippable");
    if wearable["dispensable"] == false {
        return false;
    }
    if let Some(slot @ 1..) = wearable["slot"].as_str().and_then(crate::stats::slot_index) {
        let own = [crate::inventory::HOTBAR, crate::inventory::OFFHAND, 8, 7, 6, 5][slot];
        let free = |p: &&crate::player::Player| {
            !p.dead && p.gamemode != crate::player::GameMode::Spectator && p.body.dim == dim && p.inventory.slots[own].is_empty()
        };
        let hit = |b: &Body| crate::physics::overlaps(&crate::physics::body_box(b), &cell(p));
        if let Some(id) = s.players.values().filter(free).find(|p| hit(&p.body)).map(|p| p.body.id) {
            s.set_slot(id, own, one);
            return true;
        }
    }
    inside(s, dim, p).into_iter().any(|id| crate::mobs::equip(s, id, &one))
}
fn cell(p: BlockPos) -> gourd_data::Aabb {
    let min = [p.0 as f64, p.1 as f64, p.2 as f64];
    gourd_data::Aabb { min, max: min.map(|c| c + 1.0) }
}
fn water_bottle() -> ItemStack {
    let mut b = ItemStack::new(item::POTION, 1);
    // potion contents: the potion, no custom colour, no extra effects, no custom name
    let water = id_of("potion", "water").unwrap_or(0) as i32;
    b.set_component(gourd_data::component::POTION_CONTENTS, Packet::raw().bool(true).varint(water).bool(false).varint(0).bool(false));
    b
}
fn is_water_bottle(i: &ItemStack) -> bool {
    i.component(gourd_data::component::POTION_CONTENTS).is_some_and(|c| water_bottle().component(gourd_data::component::POTION_CONTENTS) == Some(c))
}

fn empty_bucket(s: &mut Server, src: &Source, st: State, stack: ItemStack) -> Outcome {
    let (dim, target) = (src.dim, src.target);
    let free = info(st).is(flag::AIR) || info(st).is(flag::REPLACEABLE);
    let name = stack.name();
    let (fluid, sound) = match name {
        "lava_bucket" => (state::LAVA, sound::ITEM_BUCKET_EMPTY_LAVA),
        "powder_snow_bucket" => (state::POWDER_SNOW, sound::ITEM_BUCKET_EMPTY_POWDER_SNOW),
        _ => (state::WATER, sound::ITEM_BUCKET_EMPTY),
    };
    if fluid == state::WATER && prop(st, "waterlogged") == Some("false") {
        s.set_block(dim, target, with(st, "waterlogged", "true"));
    } else if !free {
        return Pass;
    } else if fluid == state::WATER && dim == Dim::Nether {
        s.sound(dim, center(target), gourd_data::sound::BLOCK_FIRE_EXTINGUISH, 4, 0.5, 2.6, None);
        return exchange(s, src, stack, ItemStack::new(item::BUCKET, 1));
    } else {
        if !info(st).is(flag::AIR) && info(st).fluid_kind() == 0 {
            crate::loot::drop_block(s, dim, target, st);
        }
        s.set_block(dim, target, fluid);
    }
    s.sound(dim, center(target), sound, 4, 1.0, 1.0, None);
    // buckets with an animal inside
    if fluid == state::WATER
        && let Some(kind) = name.strip_suffix("_bucket").filter(|n| *n != "water").and_then(|n| id_of("entity_type", n))
        && gourd_data::entity_type(kind).id != entity::PLAYER
    {
        crate::mobs::spawn_mob(s, dim, [target.0 as f64 + 0.5, target.1 as f64, target.2 as f64 + 0.5], kind);
    }
    exchange(s, src, stack, ItemStack::new(item::BUCKET, 1))
}
