//! Shelves, chiselled bookshelves and decorated pots, and what items remember of the block they were.
use super::{block_event, entity, entity_mut, particles, show};
use crate::blocks::offset;
use crate::blocks::shape::{facing, set_bool};
use crate::blocks::usage::{consume, held, set_held, slot_at};
use crate::components::ItemExt;
use crate::containers::{item_at, set_item};
use crate::entity::EntityId;
use crate::inventory::HOTBAR;
use crate::server::Server;
use gourd_data::{State, block_entity as be, block_in_tag, component, id_of, in_tag, item, particle, prop, prop_on, sound, with};
use gourd_protocol::ItemStack;
use gourd_world::{BlockEntity, BlockPos, Dim};

// ---- chiselled bookshelves ----

#[allow(clippy::too_many_arguments)]
pub fn bookshelf(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State, face: usize, cursor: [f32; 3]) -> bool {
    let Some(slot) = slot_at(st, face, cursor, 3, 2) else { return false };
    let held = held(s, id, hand);
    let full = prop_on(st, &format!("slot_{slot}_occupied"));
    let book = !held.is_empty() && in_tag("item", "bookshelf_books", held.id);
    if full && hand != 0 || !full && !book {
        return hand == 0 && !full;
    }
    crate::containers::slots(s, dim, p);
    let magic = |i: &ItemStack| i.id == item::ENCHANTED_BOOK;
    let sound = if full {
        let taken = item_at(s, dim, (p, slot)).clone();
        let sound = if magic(&taken) { sound::BLOCK_CHISELED_BOOKSHELF_PICKUP_ENCHANTED } else { sound::BLOCK_CHISELED_BOOKSHELF_PICKUP };
        set_item(s, dim, (p, slot), ItemStack::EMPTY);
        s.give(id, taken);
        sound
    } else {
        let sound = if magic(&held) { sound::BLOCK_CHISELED_BOOKSHELF_INSERT_ENCHANTED } else { sound::BLOCK_CHISELED_BOOKSHELF_INSERT };
        set_item(s, dim, (p, slot), ItemStack { count: 1, ..held });
        consume(s, id, hand);
        sound
    };
    s.block_sound(dim, p, sound, 1.0, 1.0, None);
    true
}
/// The books one sees are part of the block state.
pub fn book_moved(s: &mut Server, dim: Dim, p: BlockPos, slot: usize) {
    let full = !item_at(s, dim, (p, slot)).is_empty();
    if let Some(b) = entity_mut(s, dim, p) {
        b.nbt.set("last_interacted_slot", slot as i32);
    }
    let st = s.block(dim, p);
    s.set_block(dim, p, set_bool(st, &format!("slot_{slot}_occupied"), full));
}

// ---- shelves ----

pub fn shelf(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, st: State, face: usize, cursor: [f32; 3]) -> bool {
    let Some(slot) = slot_at(st, face, cursor, 3, 1) else { return false };
    if prop_on(st, "powered") {
        swap_hotbar(s, id, dim, p);
        return true;
    }
    crate::containers::slots(s, dim, p);
    let (held, old) = (held(s, id, 0), item_at(s, dim, (p, slot)).clone());
    if held.is_empty() && old.is_empty() {
        return false;
    }
    let sound = match (held.is_empty(), old.is_empty()) {
        (true, _) => sound::BLOCK_SHELF_TAKE_ITEM,
        (_, true) => sound::BLOCK_SHELF_PLACE_ITEM,
        _ => sound::BLOCK_SHELF_SINGLE_SWAP,
    };
    s.block_sound(dim, p, sound, 1.0, 1.0, None);
    if !(old.is_empty() && s.players[&id].creative()) {
        set_held(s, id, 0, old);
    }
    set_item(s, dim, (p, slot), held);
    true
}
/// A powered row of shelves trades places with as much of the hotbar, counted from its right end.
fn swap_hotbar(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos) {
    let row = chain(s, dim, p);
    let mut any = false;
    for (n, q) in row.iter().enumerate() {
        crate::containers::slots(s, dim, *q);
        for i in 0..3 {
            let own = HOTBAR + 9 - (row.len() - n) * 3 + i;
            let (mine, theirs) = (s.players[&id].inventory.slots[own].clone(), item_at(s, dim, (*q, i)).clone());
            if !mine.is_empty() || !theirs.is_empty() {
                s.set_slot(id, own, theirs);
                set_item(s, dim, (*q, i), mine);
                any = true;
            }
        }
    }
    if any {
        s.block_sound(dim, p, sound::BLOCK_SHELF_MULTI_SWAP, 1.0, 1.0, None);
    }
}

/// Is a shelf joined to the ones at its left and right, as seen by who looks at it?
fn links(st: State) -> (bool, bool) {
    match prop(st, "side_chain") {
        Some("left") => (false, true),
        Some("center") => (true, true),
        Some("right") => (true, false),
        _ => (false, false),
    }
}
fn link(s: &mut Server, dim: Dim, p: BlockPos, left: bool, right: bool) {
    let part = match (left, right) {
        (false, true) => "left",
        (true, true) => "center",
        (true, false) => "right",
        _ => "unconnected",
    };
    let st = s.block(dim, p);
    s.set_block(dim, p, with(st, "side_chain", part));
}
fn left_of(p: BlockPos, st: State) -> BlockPos {
    offset(p, [0, 1, 5, 4, 2, 3][facing(st)])
}
fn right_of(p: BlockPos, st: State) -> BlockPos {
    offset(p, [0, 1, 4, 5, 3, 2][facing(st)])
}
/// The shelf at `q`, if it could be in one row with `st`.
fn partner(s: &Server, dim: Dim, q: BlockPos, st: State) -> Option<State> {
    let o = s.block(dim, q);
    (block_in_tag(o, "wooden_shelves") && prop_on(o, "powered") && facing(o) == facing(st)).then_some(o)
}
/// All shelves joined to a powered one, from left to right; at most three.
fn chain(s: &Server, dim: Dim, p: BlockPos) -> Vec<BlockPos> {
    let st = s.block(dim, p);
    let mut out = vec![p];
    let (mut q, mut o) = (p, st);
    while links(o).0
        && out.len() < 3
        && let Some(next) = partner(s, dim, left_of(q, st), st)
    {
        (q, o) = (left_of(q, st), next);
        out.insert(0, q);
    }
    (q, o) = (p, st);
    while links(o).1
        && out.len() < 3
        && let Some(next) = partner(s, dim, right_of(q, st), st)
    {
        (q, o) = (right_of(q, st), next);
        out.push(q);
    }
    out
}
/// Follows the redstone signal: powered shelves join their neighbours.
pub fn shelf_power(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let on = crate::redstone::power_at(s, dim, p) > 0;
    if on == prop_on(st, "powered") {
        return;
    }
    s.set_block(dim, p, with(set_bool(st, "powered", on), "side_chain", "unconnected"));
    s.block_sound(dim, p, if on { sound::BLOCK_SHELF_ACTIVATE } else { sound::BLOCK_SHELF_DEACTIVATE }, 1.0, 1.0, None);
    if on { join(s, dim, p, st) } else { leave(s, dim, p, st) }
}
/// Joins the rows to both sides of a freshly powered shelf, as far as the result isn't longer than three.
pub fn join(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let (left, right) = (left_of(p, st), right_of(p, st));
    let row = |s: &Server, q: BlockPos| partner(s, dim, q, st).map_or(0, |_| chain(s, dim, q).len());
    let (l, r) = (row(s, left), row(s, right));
    let with_left = (1..=2).contains(&l);
    let with_right = r > 0 && r + 1 + if with_left { l } else { 0 } <= 3;
    if with_left {
        let far = links(s.block(dim, left)).0;
        link(s, dim, left, far, true);
    }
    if with_right {
        let far = links(s.block(dim, right)).1;
        link(s, dim, right, true, far);
    }
    link(s, dim, p, with_left, with_right);
}
/// Cuts a shelf that is unpowered or gone out of its row.
pub fn leave(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let (left, right) = (left_of(p, st), right_of(p, st));
    if let Some((true, far)) = partner(s, dim, right, st).map(links) {
        link(s, dim, right, false, far);
    }
    if let Some((far, true)) = partner(s, dim, left, st).map(links) {
        link(s, dim, left, far, false);
    }
}

// ---- decorated pots ----

pub fn pot(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos) -> bool {
    let held = held(s, id, hand);
    crate::containers::slots(s, dim, p);
    let inside = item_at(s, dim, (p, 0)).clone();
    if held.is_empty() || !inside.is_empty() && (!inside.stacks_with(&held) || inside.count >= inside.max_stack()) {
        return false;
    }
    let count = inside.count.max(0) + 1;
    let full = count as f32 / held.max_stack() as f32;
    set_item(s, dim, (p, 0), ItemStack { count, ..held });
    consume(s, id, hand);
    s.block_sound(dim, p, sound::BLOCK_DECORATED_POT_INSERT, 1.0, 0.7 + 0.5 * full, None);
    particles(s, dim, particle::DUST_PLUME, [p.0 as f64 + 0.5, p.1 as f64 + 1.2, p.2 as f64 + 0.5], [0.0; 3], 0.0, 7);
    block_event(s, dim, p, 1, 0);
    true
}
/// Breaks a pot into its sherds. Its loot table looks at `cracked`.
pub fn shatter(s: &mut Server, dim: Dim, p: BlockPos) {
    let st = s.block(dim, p);
    s.set_block(dim, p, set_bool(st, "cracked", true));
    s.destroy_block(dim, p, true);
}
/// A player breaks a pot: tools smash it to pieces. Returns its state.
pub fn crack(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, st: State) -> State {
    let tool = s.players[&id].inventory.held();
    let gentle = |e: &(u16, i32)| in_tag("enchantment", "prevents_decorated_pot_shattering", e.0);
    let smashes = !tool.is_empty() && in_tag("item", "breaks_decorated_pots", tool.id) && !tool.enchants().iter().any(gentle);
    if gourd_data::info(st).block != gourd_data::block::DECORATED_POT || !smashes {
        return st;
    }
    let st = set_bool(st, "cracked", true);
    s.set_block(dim, p, st);
    st
}
/// The four sides of a pot; plain ones are bricks.
pub fn sherds(b: &BlockEntity) -> Vec<ItemStack> {
    let side = |k| b.nbt.get("sherds").and_then(|s| s.get(k)).map(ItemStack::from_nbt).filter(|i| !i.is_empty());
    ["left", "back", "front", "right"].map(|k| side(k).unwrap_or(ItemStack::new(item::BRICK, 1))).into()
}

// ---- items made from blocks ----

/// Components kept in block entities, with their names there.
const KEPT: [(u16, &str); 7] = [
    (component::BANNER_PATTERNS, "patterns"),
    (component::POT_DECORATIONS, "sherds"),
    (component::PROFILE, "profile"),
    (component::NOTE_BLOCK_SOUND, "note_block_sound"),
    (component::BEES, "bees"),
    (component::LOCK, "lock"),
    (component::CUSTOM_NAME, "CustomName"),
];
fn key(b: &BlockEntity, c: u16) -> Option<&'static str> {
    match (b.kind, c) {
        (be::SKULL, component::CUSTOM_NAME) => Some("custom_name"),
        _ => KEPT.iter().find(|k| k.0 == c).map(|k| k.1),
    }
}
/// Copies a component from a block to an item made from it.
pub fn copy_to_item(b: &BlockEntity, c: u16, i: &mut ItemStack) {
    if c == component::CONTAINER {
        if b.items.iter().any(|i| !i.is_empty()) {
            i.set_contents(&b.items);
        }
    } else if let Some(v) = key(b, c).and_then(|k| b.nbt.get(k)) {
        i.set_data(c, v.clone());
    }
}
/// Everything at once, for creative players and picking.
pub fn copy_all(b: &BlockEntity, i: &mut ItemStack) {
    KEPT.iter().for_each(|(c, _)| copy_to_item(b, *c, i));
    if b.kind == be::SHULKER_BOX {
        copy_to_item(b, component::CONTAINER, i);
    }
}
/// A block was placed from an item: the reverse of [`copy_to_item`].
pub fn placed(s: &mut Server, dim: Dim, p: BlockPos, i: &ItemStack) {
    let st = s.block(dim, p);
    if !gourd_data::info(st).is(gourd_data::flag::BLOCK_ENTITY) {
        return;
    }
    // makes sure there are slots
    let slots = crate::containers::slots(s, dim, p);
    if i.components.added.is_empty() {
        return;
    }
    let data: Vec<_> = KEPT.iter().filter_map(|(c, _)| Some((*c, i.data(*c)?))).collect();
    let Some(b) = entity_mut(s, dim, p) else { return };
    // whatever a command or creative player put into the item
    if let Some(gourd_protocol::Nbt::Compound(raw)) = i.data(component::BLOCK_ENTITY_DATA) {
        let same = raw.iter().any(|(k, v)| k == "id" && v.as_str().and_then(|n| id_of("block_entity_type", n)) == Some(b.kind));
        if same {
            let mut n = b.to_nbt(p);
            raw.into_iter().filter(|(k, _)| k != "id").for_each(|(k, v)| n.set(&k, v));
            if let Some((_, new)) = BlockEntity::from_nbt(n) {
                *b = new;
                b.items.resize(slots.len().max(b.items.len()), ItemStack::EMPTY);
            }
        }
    }
    for (c, v) in data {
        if let Some(k) = key(b, c) {
            b.nbt.set(k, v);
        }
    }
    for ((_, n), item) in slots.into_iter().zip(i.contents()) {
        if let Some(to) = b.items.get_mut(n) {
            *to = item;
        }
    }
    show(s, dim, p);
}
/// The state an item asks for: honey in a hive, the pose of a statue.
pub fn with_item_state(st: State, i: &ItemStack) -> State {
    let Some(gourd_protocol::Nbt::Compound(props)) = i.data(component::BLOCK_STATE) else { return st };
    props.iter().fold(st, |st, (k, v)| match v.as_str() {
        Some(v) if prop(st, k).is_some() => with(st, k, v),
        _ => st,
    })
}
/// Middle click on a block with its data.
pub fn picked(s: &Server, dim: Dim, p: BlockPos, i: &mut ItemStack) {
    if let Some(b) = entity(s, dim, p) {
        copy_all(b, i);
    }
}
