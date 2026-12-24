//! Containers that work by themselves: furnaces, brewing stands and hoppers.
use super::click::View;
use super::stations::{Kind, Station};
use super::{block_entity, disabled_slots, fill_loot, item_at, set_item, slots, window};
use crate::blocks::offset;
use crate::cargo::{self, Nearby};
use crate::components::ItemExt;
use crate::contain::Culprit;
use crate::crafting;
use crate::entity::{EntityId, Kind as EntityKind};
use crate::server::Server;
use gourd_data::{State, block_in_tag, component, flag, in_tag, info, item, metadata, prop, prop_on, with};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::{BlockEntity, BlockPos, ChunkPos, Dim};

const HOPPER_DELAY: i32 = 8;
const BREW_TICKS: i32 = 400;
const BREW_FUEL: i32 = 20;

fn works(state: State) -> bool {
    matches!(gourd_data::block_of(state).class, "FurnaceBlock" | "BlastFurnaceBlock" | "SmokerBlock" | "BrewingStandBlock" | "HopperBlock")
}
/// Starts ticking a block if it is a machine.
pub fn watch(s: &mut Server, dim: Dim, pos: BlockPos, state: State) {
    if works(state) {
        let list = s.world_mut(dim).machines.entry((pos.0 >> 4, pos.2 >> 4)).or_default();
        if !list.contains(&pos) {
            list.push(pos);
        }
    }
}
/// Finds the machines of a chunk that just arrived.
pub fn chunk_loaded(s: &mut Server, dim: Dim, pos: ChunkPos) {
    let Some(c) = s.world(dim).chunks.get(&pos) else { return };
    let found: Vec<BlockPos> = c.block_entities.keys().filter(|p| works(c.get(p.0, p.1, p.2))).copied().collect();
    if !found.is_empty() {
        s.world_mut(dim).machines.insert(pos, found);
    }
}

pub fn tick_machines(s: &mut Server) {
    for dim in Dim::ALL {
        let w = s.world_mut(dim);
        let chunks = &w.chunks;
        w.machines.retain(|c, list| {
            let Some(c) = chunks.get(c) else { return false };
            list.retain(|p| works(c.get(p.0, p.1, p.2)));
            !list.is_empty()
        });
        let all: Vec<BlockPos> = w.machines.values().flatten().copied().collect();
        let mut items = None;
        for pos in all {
            s.contained(Culprit::Block(dim, pos), |s| {
                let state = s.block(dim, pos);
                match window(state).map(|w| w.0) {
                    Some(Kind::Furnace(kind)) => furnace(s, dim, pos, state, kind),
                    Some(Kind::Brewing) => brew(s, dim, pos, state),
                    Some(Kind::Hopper) => hopper(s, dim, pos, state, &mut items),
                    _ => {}
                }
            });
        }
    }
}

/// Reads numbers of a block entity.
fn numbers<const N: usize>(s: &mut Server, dim: Dim, pos: BlockPos, keys: [&str; N]) -> Option<[i32; N]> {
    let be = block_entity(s, dim, pos)?;
    Some(keys.map(|k| be.nbt.i64(k).unwrap_or(0) as i32))
}
fn save<const N: usize>(s: &mut Server, dim: Dim, pos: BlockPos, keys: [&str; N], old: [i32; N], new: [i32; N]) {
    if old == new {
        return;
    }
    let Some(be) = block_entity(s, dim, pos) else { return };
    keys.iter().zip(new).for_each(|(k, v)| be.nbt.set(k, v));
    if let Some(c) = s.world_mut(dim).chunk_at_mut(pos) {
        c.dirty = true;
    }
}

fn furnace(s: &mut Server, dim: Dim, pos: BlockPos, state: State, kind: &str) {
    const KEYS: [&str; 4] = ["lit_time_remaining", "lit_total_time", "cooking_time_spent", "cooking_total_time"];
    let Some(old) = numbers(s, dim, pos, KEYS) else { return };
    let [mut burn, mut burn_total, mut cooked, mut cook_total] = old;
    burn = (burn - 1).max(0);
    let input = item_at(s, dim, (pos, 0)).clone();
    let output = item_at(s, dim, (pos, 2)).clone();
    let recipe = crafting::cooking(kind, &input)
        .filter(|r| output.is_empty() || output.stacks_with(&r.result) && output.count + r.result.count <= output.max_stack());
    let speed = if kind == "smelting" { 1 } else { 2 };
    if let Some(r) = recipe {
        cook_total = (r.time + speed - 1) / speed;
        if burn == 0 {
            let mut fuel = item_at(s, dim, (pos, 1)).clone();
            burn = crafting::burn_time(&fuel) / speed;
            if burn > 0 {
                burn_total = burn;
                let rest = crafting::remainder(&fuel.take(1));
                set_item(s, dim, (pos, 1), if fuel.is_empty() { rest } else { fuel });
            }
        }
        if burn > 0 {
            cooked += 1;
            if cooked >= cook_total {
                cooked = 0;
                smelt(s, dim, pos, r, input, output);
            }
        }
    } else {
        cooked = if burn > 0 { 0 } else { cooked };
    }
    if burn == 0 && cooked > 0 {
        cooked = (cooked - 2).max(0);
    }
    save(s, dim, pos, KEYS, old, [burn, burn_total, cooked, cook_total]);
    if prop_on(state, "lit") != (burn > 0) {
        s.set_block(dim, pos, with(state, "lit", if burn > 0 { "true" } else { "false" }));
    }
}
fn smelt(s: &mut Server, dim: Dim, pos: BlockPos, r: &crafting::Cooking, mut input: ItemStack, output: ItemStack) {
    let made = ItemStack { count: output.count.max(0) + r.result.count, ..r.result.clone() };
    set_item(s, dim, (pos, 2), made);
    if input.id == item::WET_SPONGE && item_at(s, dim, (pos, 1)).id == item::BUCKET {
        set_item(s, dim, (pos, 1), ItemStack::new(item::WATER_BUCKET, 1));
    }
    input.take(1);
    // set directly: using up the last item is no change of recipe
    let Some(be) = block_entity(s, dim, pos) else { return };
    be.items[0] = input;
    let mut used = be.nbt.get("RecipesUsed").cloned().unwrap_or(Nbt::Compound(vec![]));
    let name = format!("minecraft:{}", r.name);
    used.set(&name, used.i64(&name).unwrap_or(0) as i32 + 1);
    be.nbt.set("RecipesUsed", used);
}
/// Experience for everything a furnace made since the last time, and the names of the recipes.
pub fn take_xp(s: &mut Server, dim: Dim, pos: BlockPos) -> (i32, Vec<&'static str>) {
    let Some(be) = block_entity(s, dim, pos) else { return (0, vec![]) };
    let out = xp_of(be);
    if !out.1.is_empty() {
        be.nbt.set("RecipesUsed", Nbt::Compound(vec![]));
    }
    out
}
pub fn xp_of(be: &BlockEntity) -> (i32, Vec<&'static str>) {
    let Some(Nbt::Compound(used)) = be.nbt.get("RecipesUsed") else { return (0, vec![]) };
    let (mut points, mut names) = (0, vec![]);
    for (name, n) in used {
        let Some(r) = crafting::ALL.cooking.iter().find(|r| r.name == gourd_data::strip_ns(name)) else { continue };
        let xp = r.xp * n.as_i64().unwrap_or(0) as f32;
        points += xp as i32 + (rand::random::<f32>() < xp.fract()) as i32;
        names.push(r.name);
    }
    (points, names)
}

fn brew(s: &mut Server, dim: Dim, pos: BlockPos, state: State) {
    const KEYS: [&str; 4] = ["BrewTime", "Fuel", "total_brew_time", "total_fuel"];
    let Some(old) = numbers(s, dim, pos, KEYS) else { return };
    let [mut left, mut fuel, ..] = old;
    let mut powder = item_at(s, dim, (pos, 4)).clone();
    if fuel <= 0 && !powder.is_empty() && powder.has(component::BREWING_FUEL) {
        fuel = BREW_FUEL;
        powder.take(1);
        set_item(s, dim, (pos, 4), powder);
    }
    let reagent = item_at(s, dim, (pos, 3)).clone();
    let bottles: Vec<ItemStack> = (0..3).map(|i| item_at(s, dim, (pos, i)).clone()).collect();
    let results: Vec<_> = bottles.iter().map(|b| crafting::brew(b, &reagent)).collect();
    let can_brew = results.iter().any(Option::is_some);
    if left > 0 {
        left -= 1;
        if !can_brew {
            left = 0;
        } else if left == 0 {
            for (i, r) in results.into_iter().enumerate() {
                if let Some(r) = r {
                    set_item(s, dim, (pos, i), r);
                }
            }
            let mut rest = reagent;
            let used = crafting::remainder(&rest.take(1));
            if rest.is_empty() {
                rest = used;
            } else if !used.is_empty() {
                s.drop_item(dim, crate::blocks::center(pos), [0.0, 0.1, 0.0], used, 10);
            }
            set_item(s, dim, (pos, 3), rest);
            s.level_event(dim, pos, 1035, 0, None);
        }
    } else if can_brew && fuel > 0 {
        fuel -= 1;
        left = BREW_TICKS;
    }
    save(s, dim, pos, KEYS, old, [left, fuel, BREW_TICKS, BREW_FUEL]);
    let mut shown = state;
    for (i, b) in bottles.iter().enumerate() {
        shown = with(shown, &format!("has_bottle_{i}"), if b.is_empty() { "false" } else { "true" });
    }
    if shown != state {
        s.set_block(dim, pos, shown);
    }
}

/// Slots of the container at `pos` that can be used through one of its faces, with whether an item may go in or out there.
fn side(s: &mut Server, dim: Dim, pos: BlockPos, face: usize, inserting: bool) -> Vec<(BlockPos, usize)> {
    let all = slots(s, dim, pos);
    let Some((kind, ..)) = window(s.block(dim, pos)) else { return vec![] };
    let allowed: &[usize] = match (kind, face) {
        (Kind::Lectern, _) => &[],
        (Kind::Furnace(_), 0) => &[2, 1],
        (Kind::Furnace(_), 1) => &[0],
        (Kind::Furnace(_), _) => &[1],
        (Kind::Brewing, 0) if inserting => &[],
        (Kind::Brewing, 0) => &[0, 1, 2, 3],
        (Kind::Brewing, 1) => &[3],
        (Kind::Brewing, _) => &[0, 1, 2, 4],
        _ => return all,
    };
    allowed.iter().filter_map(|i| all.get(*i).copied()).collect()
}
/// Puts as much as possible of an item into the container at `pos`, through one of its faces. Returns the rest.
pub fn insert(s: &mut Server, dim: Dim, pos: BlockPos, face: usize, mut item: ItemStack) -> ItemStack {
    let mut targets = side(s, dim, pos, face, true);
    let Some((kind, ..)) = window(s.block(dim, pos)) else { return item };
    let mut rules = View::new(kind, vec![ItemStack::EMPTY; targets.len().max(9)], vec![]);
    if kind == Kind::Crafter {
        rules.station = Station { disabled: disabled_slots(s, dim, pos), ..Default::default() };
        // spreads items evenly
        targets.sort_by_key(|t| item_at(s, dim, *t).count);
    }
    for t in targets {
        let there = item_at(s, dim, t).clone();
        if item.is_empty() || !rules.kind.accepts(t.1, &item, &rules.station) || !there.is_empty() && !there.stacks_with(&item) {
            continue;
        }
        let room = kind.limit(t.1, &item).min(item.max_stack()) - there.count.max(0);
        if room > 0 {
            let mut put = item.take(room);
            put.count += there.count.max(0);
            set_item(s, dim, t, put);
        }
    }
    item
}

fn hopper(s: &mut Server, dim: Dim, pos: BlockPos, state: State, items: &mut Option<Nearby>) {
    let Some(old) = numbers(s, dim, pos, ["TransferCooldown"]) else { return };
    let wait = (old[0] - 1).max(0);
    let moved = wait == 0 && prop_on(state, "enabled") && {
        fill_loot(s, dim, pos);
        let pushed = push(s, dim, pos, state, items);
        pull(s, dim, pos, items) || pushed
    };
    save(s, dim, pos, ["TransferCooldown"], old, [if moved { HOPPER_DELAY } else { wait }]);
}
/// Moves one item from a hopper to where it points.
fn push(s: &mut Server, dim: Dim, pos: BlockPos, state: State, near: &mut Option<Nearby>) -> bool {
    let Some(face) = prop(state, "facing").and_then(|f| crate::blocks::FACE_NAMES.iter().position(|n| *n == f)) else { return false };
    let to = offset(pos, face);
    let full = (0..5).map(|i| (pos, i)).filter(|i| !item_at(s, dim, *i).is_empty()).collect::<Vec<_>>();
    if full.is_empty() {
        return false;
    }
    if window(s.block(dim, to)).is_none_or(|w| w.3 == 0) {
        let w = s.world(dim);
        let Some(cart) = near.get_or_insert_with(|| Nearby::new(w)).cart(w, crate::blocks::center(to)) else { return false };
        for from in full {
            let mut item = item_at(s, dim, from).clone();
            let one = item.take(1);
            if cargo::insert(s, cart, one).is_empty() {
                set_item(s, dim, from, item);
                return true;
            }
        }
        return false;
    }
    let next_hopper = window(s.block(dim, to)).is_some_and(|w| w.0 == Kind::Hopper);
    let was_empty = next_hopper && (0..5).all(|i| item_at(s, dim, (to, i)).is_empty());
    for from in full {
        let mut item = item_at(s, dim, from).clone();
        let one = item.take(1);
        if insert(s, dim, to, face ^ 1, one).is_empty() {
            set_item(s, dim, from, item);
            if was_empty && let Some(be) = block_entity(s, dim, to) {
                be.nbt.set("TransferCooldown", HOPPER_DELAY);
            }
            return true;
        }
    }
    false
}
/// Where a hopper puts what it finds.
#[derive(Clone, Copy)]
enum Into {
    Block(BlockPos),
    Cart(EntityId),
}
fn put(s: &mut Server, dim: Dim, into: Into, item: ItemStack) -> ItemStack {
    match into {
        Into::Block(p) => insert(s, dim, p, 1, item),
        Into::Cart(id) => cargo::insert(s, id, item),
    }
}
/// Takes one item from the container at `above`; `None` if there is no container.
fn take(s: &mut Server, dim: Dim, above: BlockPos, into: Into, room: bool, near: &mut Option<Nearby>) -> Option<bool> {
    let Some((kind, ..)) = window(s.block(dim, above)).filter(|w| w.3 > 0) else {
        let w = s.world(dim);
        let cart = near.get_or_insert_with(|| Nearby::new(w)).cart(w, crate::blocks::center(above));
        let cart = cart.filter(|c| !matches!(into, Into::Cart(id) if id == *c))?;
        return Some(cargo::hand_over(s, cart, |s, one| put(s, dim, into, one).is_empty()));
    };
    if !crate::devices::may_take(kind, room) {
        return Some(false);
    }
    for from in side(s, dim, above, 0, false) {
        let mut item = item_at(s, dim, from).clone();
        let allowed = match (kind, from.1) {
            (Kind::Furnace(_), 1) => in_tag("item", "furnace_fuel_bottom_takeable", item.id),
            (Kind::Brewing, 3) => item.id == item::GLASS_BOTTLE,
            _ => true,
        };
        if item.is_empty() || !allowed {
            continue;
        }
        let one = item.take(1);
        if put(s, dim, into, one).is_empty() {
            set_item(s, dim, from, item);
            return Some(true);
        }
    }
    Some(false)
}
/// Picks up the first of these dropped stacks that there is room for.
fn pick(s: &mut Server, dim: Dim, into: Into, ids: Vec<EntityId>) -> bool {
    for id in ids {
        let Some(e) = s.world(dim).entities.get(&id).filter(|e| !e.removed) else { continue };
        let EntityKind::Item(it) = &e.kind else { continue };
        let before = it.item.count;
        let rest = put(s, dim, into, it.item.clone());
        if rest.count == before {
            continue;
        }
        if let Some(e) = s.world_mut(dim).entities.get_mut(&id) {
            e.removed = rest.is_empty();
            e.body.meta.set(metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&rest));
            if let EntityKind::Item(it) = &mut e.kind {
                it.item = rest;
            }
        }
        return true;
    }
    false
}
/// Takes one item from the container above, or a dropped stack.
fn pull(s: &mut Server, dim: Dim, pos: BlockPos, near: &mut Option<Nearby>) -> bool {
    let above = offset(pos, 1);
    let full = |c: &ItemStack| !c.is_empty() && c.count >= c.max_stack();
    if (0..5).all(|i| full(item_at(s, dim, (pos, i)))) {
        return false;
    }
    let room = (0..5).any(|i| item_at(s, dim, (pos, i)).is_empty());
    if let Some(moved) = take(s, dim, above, Into::Block(pos), room, near) {
        return moved;
    }
    let lid = s.block(dim, above);
    let covered = info(lid).is(flag::FULL_COLLISION) && !block_in_tag(lid, "does_not_block_hoppers");
    let map = &near.get_or_insert_with(|| Nearby::new(s.world(dim))).items;
    let ids = [Some(pos), (!covered).then_some(above)].into_iter().flatten().filter_map(|p| map.get(&p)).flatten().copied().collect();
    pick(s, dim, Into::Block(pos), ids)
}
/// A hopper minecart takes something from above it, or what it touches.
pub fn fill_cart(s: &mut Server, dim: Dim, id: EntityId, at: crate::entity::Vec3, near: &mut Option<Nearby>) {
    let above = crate::entity::block_pos([at[0], at[1] + 1.5, at[2]]);
    let room = s.body(id).is_some_and(|b| b.cargo.iter().any(ItemStack::is_empty));
    let taken = take(s, dim, above, Into::Cart(id), room, near);
    if taken == Some(true) {
        return;
    }
    let (x, y, z) = crate::entity::block_pos(at);
    let cells = (-1..=1).flat_map(|dx| (-1..=2).flat_map(move |dy| (-1..=1).map(move |dz| (x + dx, y + dy, z + dz))));
    // the space above it, unless that is a container, and everything it runs into
    let reaches = |p: crate::entity::Vec3| {
        let side = (p[0] - at[0]).abs().max((p[2] - at[2]).abs());
        let up = p[1] - at[1];
        side < 0.865 && (-0.25..0.7).contains(&up) || taken.is_none() && side < 0.625 && (0.45..2.0).contains(&up)
    };
    let w = s.world(dim);
    let items = &near.get_or_insert_with(|| Nearby::new(w)).items;
    let ids = cells.filter_map(|c| items.get(&c)).flatten().filter(|i| w.entities.get(i).is_some_and(|e| reaches(e.body.pos))).copied().collect();
    pick(s, dim, Into::Cart(id), ids);
}
