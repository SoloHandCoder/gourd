//! Open windows: chests, furnaces, crafting tables, and clicks in them.
//!
//! The server owns every item. A click runs on a [`View`] of the window, the result is stored, and then whatever the client
//! got wrong is sent again. The same comparison runs every tick, so changes by hoppers, furnaces, other players or plugins
//! reach everyone who has the window open.
mod click;
pub mod enchanting;
mod machines;
mod recipe_book;
mod stations;

pub use click::{armour_slot, take_from_bundle};
use machines::tick_machines;
pub use machines::{chunk_loaded, fill_cart, insert};
pub use stations::Kind;

use crate::blocks::{center, offset};
use crate::components::ItemExt;
use crate::entity::{EntityId, distance};
use crate::events::Event;
use crate::inventory::Inventory;
use crate::player::{GameMode, Player};
use crate::server::Server;
use crate::world::World;
use anyhow::{Result, ensure};
use click::{Drag, View, input};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{State, block, block_in_tag, component, flag, id_of, in_tag, info, menu, prop, prop_on, with};
use gourd_protocol::item::Components;
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text};
use gourd_world::{BlockEntity, BlockPos, Dim};
use stations::{Fx, Station};

/// Where the items of a window are.
#[derive(Clone, Debug)]
enum Source {
    /// Block entities, one after the other for double chests.
    Blocks(Vec<BlockPos>),
    EnderChest,
    /// An entity that carries them.
    Cargo(EntityId),
    /// Someone who trades; the items are in the window.
    Merchant(EntityId),
    /// Only in the window itself.
    Loose,
}

#[derive(Clone, Debug)]
pub struct Menu {
    /// Window number, 1-100.
    pub id: i32,
    pub kind: Kind,
    pub dim: Dim,
    /// The block it belongs to; meaningless for custom menus.
    pub pos: BlockPos,
    /// A plugin showed it, so the player needn't be near.
    anywhere: bool,
    source: Source,
    /// Slots after the ones of `source`.
    items: Vec<ItemStack>,
    station: Station,
    /// What the client believes its slots and data values are.
    remote: Vec<ItemStack>,
    data: Vec<i16>,
    state: i32,
    /// Number a plugin gave its menu.
    menu_id: u64,
    /// Spectators look without lifting the lid.
    lifts_lid: bool,
}

/// What a client believes about its inventory, and its half-finished clicks.
#[derive(Clone, Debug, Default)]
pub struct Sync {
    slots: Vec<ItemStack>,
    cursor: ItemStack,
    state: i32,
    last_window: i32,
    drag: Drag,
    bundle: Option<(usize, usize)>,
}

/// Stands for "the client has something else here"; never equal to a real item.
const WRONG: ItemStack = ItemStack { count: -1, id: 0, components: Components { added: vec![], removed: vec![] } };

fn same(a: &ItemStack, b: &ItemStack) -> bool {
    a == b || a.count == 0 && b.count == 0
}

// Containers in the world.

/// Window type of blocks that hold items but have no window.
const NO_MENU: u16 = u16::MAX;
/// Kind, window type, title and number of stored items of a block.
fn window(state: State) -> Option<(Kind, u16, &'static str, usize)> {
    let class = gourd_data::block_of(state).class;
    Some(match class {
        "ChestBlock" | "TrappedChestBlock" | "CopperChestBlock" | "WeatheringCopperChestBlock" => {
            (Kind::Chest, menu::GENERIC_9X3, "container.chest", 27)
        }
        "EnderChestBlock" => (Kind::Chest, menu::GENERIC_9X3, "container.enderchest", 0),
        "BarrelBlock" => (Kind::Chest, menu::GENERIC_9X3, "container.barrel", 27),
        "ShulkerBoxBlock" => (Kind::Shulker, menu::SHULKER_BOX, "container.shulkerBox", 27),
        "HopperBlock" => (Kind::Hopper, menu::HOPPER, "container.hopper", 5),
        "DispenserBlock" => (Kind::Dispenser, menu::GENERIC_3X3, "container.dispenser", 9),
        "DropperBlock" => (Kind::Dispenser, menu::GENERIC_3X3, "container.dropper", 9),
        "CraftingTableBlock" => (Kind::Crafting, menu::CRAFTING, "container.crafting", 0),
        "FurnaceBlock" => (Kind::Furnace("smelting"), menu::FURNACE, "container.furnace", 3),
        "BlastFurnaceBlock" => (Kind::Furnace("blasting"), menu::BLAST_FURNACE, "container.blast_furnace", 3),
        "SmokerBlock" => (Kind::Furnace("smoking"), menu::SMOKER, "container.smoker", 3),
        "BrewingStandBlock" => (Kind::Brewing, menu::BREWING_STAND, "container.brewing", 5),
        "AnvilBlock" => (Kind::Anvil, menu::ANVIL, "container.repair", 0),
        "GrindstoneBlock" => (Kind::Grindstone, menu::GRINDSTONE, "container.grindstone_title", 0),
        "StonecutterBlock" => (Kind::Stonecutter, menu::STONECUTTER, "container.stonecutter", 0),
        "SmithingTableBlock" => (Kind::Smithing, menu::SMITHING, "container.upgrade", 0),
        "EnchantingTableBlock" => (Kind::Enchanting, menu::ENCHANTMENT, "container.enchant", 0),
        "LoomBlock" => (Kind::Loom, menu::LOOM, "container.loom", 0),
        "CartographyTableBlock" => (Kind::Cartography, menu::CARTOGRAPHY_TABLE, "container.cartography_table", 0),
        "CrafterBlock" => (Kind::Crafter, menu::CRAFTER_3X3, "container.crafter", 9),
        "LecternBlock" => (Kind::Lectern, menu::LECTERN, "container.lectern", 1),
        "BeaconBlock" => (Kind::Beacon, menu::BEACON, "container.beacon", 0),
        "JukeboxBlock" => (Kind::Jukebox, NO_MENU, "", 1),
        "ChiseledBookShelfBlock" => (Kind::Bookshelf, NO_MENU, "", 6),
        "ShelfBlock" => (Kind::Shelf, NO_MENU, "", 3),
        "DecoratedPotBlock" => (Kind::Pot, NO_MENU, "", 1),
        _ => return None,
    })
}
fn is_chest(state: State) -> bool {
    gourd_data::block_of(state).class.contains("Chest") && prop(state, "type").is_some()
}

/// The block entity of a container block, created if it is missing. `None` if there is no container here.
pub fn block_entity(s: &mut Server, dim: Dim, pos: BlockPos) -> Option<&mut BlockEntity> {
    let state = s.block(dim, pos);
    let (.., size) = window(state).filter(|w| w.3 > 0)?;
    let kind = gourd_data::block_entity_of(state)?;
    let c = s.world_mut(dim).chunk_at_mut(pos)?;
    let missing = !c.block_entities.contains_key(&pos);
    c.dirty |= missing;
    let be = c.block_entities.entry(pos).or_insert_with(|| BlockEntity::new(kind, size));
    be.items.resize(size.max(be.items.len()), ItemStack::EMPTY);
    if missing {
        machines::watch(s, dim, pos, state);
        return s.world_mut(dim).chunk_at_mut(pos)?.block_entities.get_mut(&pos);
    }
    s.world_mut(dim).chunk_at_mut(pos)?.block_entities.get_mut(&pos)
}

/// Both halves of a double chest, in the order of its window, or just this block.
fn halves(s: &Server, dim: Dim, pos: BlockPos) -> Vec<BlockPos> {
    let state = s.block(dim, pos);
    let (Some(kind @ ("left" | "right")), Some(facing), true) = (prop(state, "type"), prop(state, "facing"), is_chest(state)) else {
        return vec![pos];
    };
    // the partner of a left half is clockwise of where the chest faces
    let clockwise = match facing {
        "north" => 5,
        "east" => 3,
        "south" => 4,
        _ => 2,
    };
    let other = offset(pos, if kind == "left" { clockwise } else { clockwise ^ 1 });
    let o = s.block(dim, other);
    let partner = if kind == "left" { "right" } else { "left" };
    if info(o).block != info(state).block || prop(o, "type") != Some(partner) || prop(o, "facing") != Some(facing) {
        return vec![pos];
    }
    if kind == "right" { vec![pos, other] } else { vec![other, pos] }
}

/// Every slot of the container at a position, across both halves of a double chest. Empty if there is none.
pub fn slots(s: &mut Server, dim: Dim, pos: BlockPos) -> Vec<(BlockPos, usize)> {
    let mut out = vec![];
    for p in halves(s, dim, pos) {
        fill_loot(s, dim, p);
        let n = block_entity(s, dim, p).map_or(0, |b| b.items.len());
        out.extend((0..n).map(|i| (p, i)));
    }
    out
}
pub fn item_at(s: &Server, dim: Dim, (pos, i): (BlockPos, usize)) -> &ItemStack {
    const NONE: &ItemStack = &ItemStack::EMPTY;
    s.world(dim).chunk_at(pos).and_then(|c| c.block_entities.get(&pos)?.items.get(i)).unwrap_or(NONE)
}
/// The way to change a stored item, for hoppers, droppers and the like.
pub fn set_item(s: &mut Server, dim: Dim, (pos, i): (BlockPos, usize), item: ItemStack) {
    let Some(c) = s.world_mut(dim).chunk_at_mut(pos) else { return };
    let Some(be) = c.block_entities.get_mut(&pos).filter(|b| i < b.items.len()) else { return };
    // cooking starts over with a different item
    if i == 0 && be.nbt.get("cooking_time_spent").is_some() && be.items[0].id != item.id {
        be.nbt.set("cooking_time_spent", 0);
    }
    if i == 3 && be.nbt.get("BrewTime").is_some() && be.items[3].id != item.id {
        be.nbt.set("BrewTime", 0);
    }
    be.items[i] = if item.is_empty() { ItemStack::EMPTY } else { item };
    c.dirty = true;
    crate::devices::slot_changed(s, dim, pos, i);
    crate::redstone::container_changed(s, dim, pos);
}
/// Does the block at a position hold items?
pub fn is_storage(s: &Server, dim: Dim, pos: BlockPos) -> bool {
    window(s.block(dim, pos)).is_some_and(|w| w.3 > 0)
}
/// Comparator strength of the container at a position, `None` if it is none.
pub fn signal(s: &mut Server, dim: Dim, pos: BlockPos) -> Option<u8> {
    let slots = slots(s, dim, pos);
    let fill = |s: &ItemStack| if s.is_empty() { 0.0 } else { s.count as f32 / s.max_stack().max(1) as f32 };
    let sum: f32 = slots.iter().map(|p| fill(item_at(s, dim, *p))).sum();
    (!slots.is_empty()).then(|| if sum > 0.0 { 1 + (sum / slots.len() as f32 * 14.0) as u8 } else { 0 })
}

/// Rolls the loot of a chest nobody opened yet, and tells the name of its loot table.
pub fn fill_loot(s: &mut Server, dim: Dim, pos: BlockPos) -> Option<String> {
    let c = s.world_mut(dim).chunk_at_mut(pos)?;
    let be = c.block_entities.get_mut(&pos)?;
    let table = gourd_data::strip_ns(be.nbt.str("LootTable")?).to_owned();
    let seed = be.nbt.i64("LootTableSeed").unwrap_or(0);
    if let Nbt::Compound(n) = &mut be.nbt {
        n.retain(|(k, _)| k != "LootTable" && k != "LootTableSeed");
    }
    c.dirty = true;
    let mut loot = crate::loot::with_seed(seed, || crate::loot::roll(&table, Default::default()));
    crate::maps::explore(s, dim, pos, &mut loot);
    let slots = &mut block_entity(s, dim, pos)?.items;
    crate::loot::with_seed(seed, || scatter(slots, loot));
    Some(table)
}
/// Spreads loot over the empty slots.
pub fn scatter(slots: &mut [ItemStack], mut loot: Vec<ItemStack>) {
    let mut free: Vec<usize> = (0..slots.len()).filter(|i| slots[*i].is_empty()).collect();
    use rand::seq::SliceRandom;
    free.shuffle(&mut crate::loot::Dice);
    // break up stacks while there is room, so loot looks scattered
    for i in 0..loot.len() {
        if loot[i].count > 1 && loot.len() < free.len() {
            let n = rand::Rng::random_range(&mut crate::loot::Dice, 1..=loot[i].count / 2);
            let half = loot[i].take(n);
            loot.push(half);
        }
    }
    for (i, item) in free.into_iter().zip(loot) {
        slots[i] = item;
    }
}

/// Before a block with a block entity is replaced: its items fall out.
pub fn block_removed(s: &mut Server, dim: Dim, pos: BlockPos, be: &BlockEntity) {
    let mut items = be.items.clone();
    if let Some(table) = be.nbt.str("LootTable") {
        let mut loot = crate::loot::roll(gourd_data::strip_ns(table), Default::default());
        crate::maps::explore(s, dim, pos, &mut loot);
        items.extend(loot);
    }
    crate::xp::spawn(s, dim, center(pos), machines::xp_of(be).0);
    match gourd_data::name_of("block_entity_type", be.kind) {
        // these keep theirs, see `keep_contents`
        "shulker_box" => return,
        "trapped_chest" => crate::redstone::chest_viewers(s, dim, pos, 0),
        _ => {}
    }
    for item in items {
        let r = |a: f64| rand::random::<f64>() * a;
        let at = [pos.0 as f64 + 0.125 + r(0.75), pos.1 as f64 + r(0.75), pos.2 as f64 + 0.125 + r(0.75)];
        s.drop_item(dim, at, [r(0.1) - 0.05, 0.2, r(0.1) - 0.05], item, 10);
    }
}
/// Whether the block entity stays when one block replaces another (weathering and waxing copper chests).
pub fn same_container(old: State, new: State) -> bool {
    [old, new].iter().all(|s| gourd_data::block_of(*s).class.contains("CopperChest"))
}

/// Puts what a block holds into the item made from it.
pub fn keep_contents(s: &Server, dim: Dim, pos: BlockPos, item: &mut ItemStack) {
    if let Some(b) = crate::devices::entity(s, dim, pos) {
        crate::devices::copy_all(b, item);
    }
}
/// The reverse, once the item was placed.
pub fn placed(s: &mut Server, dim: Dim, pos: BlockPos, item: &ItemStack) {
    crate::devices::placed(s, dim, pos, item);
}
/// Creative players get filled shulker boxes and inhabited bee hives back, other blocks drop nothing for them.
pub fn creative_break(s: &mut Server, dim: Dim, pos: BlockPos, state: State) {
    let b = gourd_data::block_of(state);
    let mut item = ItemStack::new(b.item, 1);
    crate::devices::picked(s, dim, pos, &mut item);
    let special = match b.class {
        "ShulkerBoxBlock" => !item.contents().is_empty(),
        "BeehiveBlock" => item.component(component::BEES).is_some(),
        _ => false,
    };
    if special {
        s.drop_item(dim, center(pos), [0.0, 0.1, 0.0], item, 10);
    }
}

// Opening and closing.

/// Opens the window of a block, if it has one.
pub fn open_block(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos) -> bool {
    let state = s.block(dim, pos);
    let Some((kind, mut ty, title, size)) = window(state).filter(|w| w.1 != NO_MENU) else { return false };
    let (above, class) = (s.block(dim, offset(pos, 1)), gourd_data::block_of(state).class);
    let blocked = |s: &Server, p: BlockPos| info(s.block(dim, offset(p, 1))).is(flag::REDSTONE_CONDUCTOR);
    let Some(p) = s.players.get(&id) else { return true };
    let spectator = p.gamemode == GameMode::Spectator;
    if spectator && size == 0 {
        return true;
    }
    let used = class != "LecternBlock" || prop_on(state, "has_book");
    if used && (!crate::plugins::hooks::open_container(s, id, dim, pos, None) || s.block(dim, pos) != state || !s.players.contains_key(&id)) {
        return true;
    }
    let mut title = Nbt::from_json(&Text::translate(title, []).0);
    let source = match class {
        "EnderChestBlock" => {
            if info(above).is(flag::REDSTONE_CONDUCTOR) {
                return true;
            }
            Source::EnderChest
        }
        "LecternBlock" if !prop_on(state, "has_book") => return place_book(s, id, dim, pos, state),
        _ if size == 0 => {
            if let Some(name) = crate::devices::entity(s, dim, pos).and_then(|b| b.nbt.get("CustomName")) {
                title = name.clone();
            }
            Source::Loose
        }
        _ => {
            let halves = halves(s, dim, pos);
            if is_chest(state) && halves.iter().any(|p| blocked(s, *p)) {
                return true;
            }
            if halves.len() == 2 {
                ty = menu::GENERIC_9X6;
                title = Nbt::from_json(&Text::translate("container.chestDouble", []).0);
            }
            let mut named = false;
            for p in &halves {
                if let Some(table) = (!spectator).then(|| fill_loot(s, dim, *p)).flatten() {
                    let f = crate::progress::Facts { name: &table, ..Default::default() };
                    crate::progress::trigger(s, id, "player_generates_container_loot", f);
                }
                let Some(be) = block_entity(s, dim, *p) else { return true };
                if let Some(name) = be.nbt.get("CustomName").filter(|_| !named) {
                    (title, named) = (name.clone(), true);
                }
            }
            Source::Blocks(halves)
        }
    };
    let mut station = Station { seed: s.players[&id].enchant_seed, ..Default::default() };
    if kind == Kind::Crafter {
        station.disabled = disabled_slots(s, dim, pos);
    }
    let below = offset(pos, 0);
    if ty == menu::GENERIC_9X3 && block_in_tag(state, "jukebox_containers") && info(s.block(dim, below)).block == block::JUKEBOX {
        (ty, station.playlist) = (menu::JUKEBOX, Some(below));
    }
    open(s, id, kind, ty, title, (dim, pos), source, station, vec![ItemStack::EMPTY; kind.loose()], 0);
    true
}

#[allow(clippy::too_many_arguments)]
fn open(
    s: &mut Server,
    id: EntityId,
    kind: Kind,
    ty: u16,
    title: Nbt,
    (dim, pos): (Dim, BlockPos),
    source: Source,
    station: Station,
    items: Vec<ItemStack>,
    menu_id: u64,
) {
    finish(s, id);
    let mount = match source {
        Source::Cargo(e) if kind == Kind::Mount => s.body(e).map(|b| (e, crate::cargo::columns(b))),
        _ => None,
    };
    let state = s.block(dim, pos);
    let Some(p) = s.players.get_mut(&id) else { return };
    let window = p.sync.last_window % 100 + 1;
    // plugins can show an ender chest where there is none
    let anywhere = matches!(source, Source::EnderChest) && gourd_data::block_of(state).class != "EnderChestBlock";
    let lidless = anywhere || matches!(kind, Kind::Custom | Kind::Merchant) || matches!(source, Source::Cargo(_));
    let lifts_lid = p.gamemode != GameMode::Spectator && !lidless;
    p.sync.last_window = window;
    p.menu = Some(Menu { id: window, kind, dim, pos, anywhere, source, items, station, remote: vec![], data: vec![], state: 0, menu_id, lifts_lid });
    p.send(match mount {
        Some((e, columns)) => Packet::new(s2c::MOUNT_SCREEN_OPEN).varint(window).varint(columns as i32).i32(e),
        None => Packet::new(s2c::OPEN_SCREEN).varint(window).varint(ty as i32).nbt(&title),
    });
    // results depend on what is already inside
    if let Some(mut v) = view(s, id) {
        v.refresh();
        store(s, id, v);
    }
    send_all(s, id);
    lids(s, id, true);
}

/// Opens a chest-like menu for a plugin. Its items can't be taken; clicks arrive as [`Event::MenuClick`] with `menu_id`.
pub fn open_custom(s: &mut Server, player: EntityId, title: Text, rows: u8, mut items: Vec<ItemStack>, menu_id: u64) {
    let Some(p) = s.players.get(&player) else { return };
    let rows = rows.clamp(1, 6);
    items.resize(rows as usize * 9, ItemStack::EMPTY);
    let ty = menu::GENERIC_9X1 + rows as u16 - 1;
    let at = (p.body.dim, p.body.block_pos());
    open(s, player, Kind::Custom, ty, title.to_nbt(), at, Source::Loose, Station::default(), items, menu_id);
}
/// Shows a player their ender chest wherever they are.
pub fn open_ender(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let (at, title) = ((p.body.dim, p.body.block_pos()), Text::translate("container.enderchest", []).to_nbt());
    open(s, id, Kind::Chest, menu::GENERIC_9X3, title, at, Source::EnderChest, Station::default(), vec![], 0);
}
/// Opens a block for a player who may be far away. False if it has no window with items.
pub fn open_remote(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos) -> bool {
    let state = s.block(dim, pos);
    if window(state).is_none_or(|w| w.1 == NO_MENU || w.3 == 0) || prop(state, "has_book") == Some("false") {
        return false;
    }
    open_block(s, id, dim, pos);
    if let Some(m) = s.players.get_mut(&id).and_then(|p| p.menu.as_mut()).filter(|m| (m.dim, m.pos) == (dim, pos)) {
        m.anywhere = true;
    }
    true
}
/// The window of this cart, boat or animal stays open wherever the player goes.
pub fn from_anywhere(s: &mut Server, player: EntityId, id: EntityId) {
    let menu = s.players.get_mut(&player).and_then(|p| p.menu.as_mut());
    if let Some(m) = menu.filter(|m| matches!(m.source, Source::Cargo(e) if e == id)) {
        m.anywhere = true;
    }
}
/// Opens the window of a cart, boat or animal.
pub fn open_cargo(s: &mut Server, player: EntityId, id: EntityId) {
    let Some(entity) = s.entity(id) else { return };
    let b = &entity.body;
    let (kind, ty) = match b.kind {
        _ if !crate::cargo::is_container(b) => (Kind::Mount, NO_MENU),
        gourd_data::entity::HOPPER_MINECART => (Kind::Hopper, menu::HOPPER),
        _ => (Kind::Chest, menu::GENERIC_9X3),
    };
    let title = b.nbt.get("CustomName").cloned();
    let title = title.unwrap_or_else(|| Text::translate(&format!("entity.minecraft.{}", b.ty().name), []).to_nbt());
    let (at, station) = ((b.dim, b.block_pos()), Station { mount: b.kind, ..Default::default() });
    open(s, player, kind, ty, title, at, Source::Cargo(id), station, vec![], 0);
}
/// Opens a trading window and tells its number.
pub fn open_merchant(s: &mut Server, player: EntityId, merchant: EntityId, title: &Text) -> Option<i32> {
    let at = s.body(merchant).map(|b| (b.dim, b.block_pos()))?;
    let items = vec![ItemStack::EMPTY; Kind::Merchant.loose()];
    open(s, player, Kind::Merchant, menu::MERCHANT, title.to_nbt(), at, Source::Merchant(merchant), Station::default(), items, 0);
    s.players.get(&player)?.menu.as_ref().map(|m| m.id)
}
/// Who a player trades with, and in which window.
pub fn merchant(p: &Player) -> Option<(EntityId, i32)> {
    let m = p.menu.as_ref()?;
    if let Source::Merchant(e) = m.source { Some((e, m.id)) } else { None }
}
/// The player picked an offer from the list.
pub fn select_trade(s: &mut Server, id: EntityId, i: i32) {
    if let (Ok(i), true) = (usize::try_from(i), s.players.get(&id).is_some_and(|p| merchant(p).is_some())) {
        act(s, id, |v| v.pick_trade(i));
    }
}
/// Changes an item in the custom menu a player has open.
pub fn set_custom_slot(s: &mut Server, player: EntityId, slot: usize, item: ItemStack) {
    let menu = s.players.get_mut(&player).and_then(|p| p.menu.as_mut()).filter(|m| m.kind == Kind::Custom);
    if let Some(to) = menu.and_then(|m| m.items.get_mut(slot)) {
        *to = item;
        sync(s, player);
    }
}
/// The number of the custom menu a player has open.
pub fn custom_menu(s: &Server, player: EntityId) -> Option<u64> {
    s.players.get(&player)?.menu.as_ref().filter(|m| m.kind == Kind::Custom).map(|m| m.menu_id)
}

/// Closes whatever window the player has open and returns loose items.
pub fn close(s: &mut Server, id: EntityId) {
    if let Some(p) = s.players.get(&id)
        && let Some(m) = &p.menu
    {
        p.send(Packet::new(s2c::CONTAINER_CLOSE).varint(m.id));
    }
    finish(s, id);
}
/// The window is gone on the client: gives back the cursor and everything that was only in the window.
fn finish(s: &mut Server, id: EntityId) {
    lids(s, id, false);
    let Some(p) = s.players.get_mut(&id) else { return };
    p.sync.drag = Drag::default();
    let mut loose = vec![std::mem::take(&mut p.inventory.cursor)];
    loose.extend(p.inventory.slots[1..5].iter_mut().map(std::mem::take));
    p.inventory.slots[0] = ItemStack::EMPTY;
    let menu = p.menu.take();
    let block = menu
        .as_ref()
        .filter(|m| !matches!(m.kind, Kind::Custom | Kind::Merchant) && !m.nowhere())
        .map(|m| (m.dim, m.pos, if let Source::Cargo(e) = m.source { Some(e) } else { None }));
    let custom = menu.as_ref().filter(|m| m.kind == Kind::Custom).map(|m| m.menu_id);
    if let Some(m) = menu
        && m.kind.loose() > 0
    {
        if m.kind == Kind::Beacon {
            // payments are thrown out
            for i in m.items {
                s.drop_from_player(id, i);
            }
            hand_back(s, id, loose);
            return block.into_iter().for_each(|(dim, pos, e)| crate::plugins::hooks::close_container(s, id, dim, pos, e));
        }
        let result = m.kind.result();
        loose.extend(m.items.into_iter().enumerate().filter(|(i, _)| m.kind != Kind::Crafter && Some(*i) != result).map(|i| i.1));
    }
    hand_back(s, id, loose);
    if let Some(menu) = custom {
        s.fire(&mut Event::MenuClose { player: id, menu });
    }
    if let Some((dim, pos, e)) = block {
        crate::plugins::hooks::close_container(s, id, dim, pos, e);
    }
}
fn hand_back(s: &mut Server, id: EntityId, loose: Vec<ItemStack>) {
    for item in loose.into_iter().filter(|i| !i.is_empty()) {
        let Some(p) = s.players.get_mut(&id) else { return };
        let rest = if p.dead { item } else { p.inventory.add(item) };
        s.drop_from_player(id, rest);
    }
    sync(s, id);
}

/// Moves lids and plays sounds after a player opened, or before they close, a window.
fn lids(s: &mut Server, id: EntityId, opened: bool) {
    let Some(m) = s.players.get(&id).and_then(|p| p.menu.as_ref()).filter(|m| m.lifts_lid) else { return };
    let positions = m.lids();
    let dim = m.dim;
    let open = s.players.values().filter_map(|p| p.menu.as_ref());
    let watching = open.filter(|m| m.lifts_lid && m.dim == dim && m.lids().contains(&positions[0])).count() as i32;
    let count = if opened { watching } else { watching - 1 };
    let moved = opened && count == 1 || !opened && count == 0;
    if moved {
        crate::devices::vibration::emit(
            s,
            dim,
            if opened { gourd_data::game_event::CONTAINER_OPEN } else { gourd_data::game_event::CONTAINER_CLOSE },
            center(positions[0]),
            Some(id),
        );
    }
    for (i, pos) in positions.iter().enumerate() {
        let state = s.block(dim, *pos);
        let b = gourd_data::block_of(state);
        let sound = match b.class {
            "BarrelBlock" => "barrel",
            "ShulkerBoxBlock" => "shulker_box",
            "EnderChestBlock" => "ender_chest",
            c if c.contains("CopperChest") => match b.name.trim_start_matches("waxed_") {
                "weathered_copper_chest" => "copper_chest_weathered",
                "oxidized_copper_chest" => "copper_chest_oxidized",
                _ => "copper_chest",
            },
            _ if is_chest(state) => "chest",
            _ => continue,
        };
        if b.class == "TrappedChestBlock" {
            crate::redstone::chest_viewers(s, dim, *pos, count as usize);
        }
        if b.class == "BarrelBlock" {
            if moved {
                s.set_block(dim, *pos, with(state, "open", if opened { "true" } else { "false" }));
            }
        } else {
            let event = Packet::new(s2c::BLOCK_EVENT).pos(*pos).u8(1).u8(count.min(255) as u8).varint(b.id as i32);
            s.broadcast_near(dim, center(*pos), 64.0, event, None);
        }
        if moved && i == 0 {
            let name = format!("block.{sound}.{}", if opened { "open" } else { "close" });
            if let Some(n) = id_of("sound_event", &name) {
                s.sound(dim, center(*pos), n, 4, 0.5, 0.9 + rand::random::<f32>() * 0.1, None);
            }
        }
    }
}

/// What a window shows.
pub enum Holds {
    /// What is in a block, or two for a double chest.
    Blocks(BlockPos),
    Ender,
    /// What a cart, boat or animal carries.
    Cargo(EntityId),
    Nothing,
}
impl Menu {
    /// An ender chest without a block.
    fn nowhere(&self) -> bool {
        self.anywhere && matches!(self.source, Source::EnderChest)
    }
    pub fn holds(&self) -> Holds {
        match self.source {
            Source::Blocks(_) => Holds::Blocks(self.pos),
            Source::EnderChest => Holds::Ender,
            Source::Cargo(e) => Holds::Cargo(e),
            Source::Merchant(_) | Source::Loose => Holds::Nothing,
        }
    }
    /// Items that lie in the window itself.
    pub fn loose(&self) -> &[ItemStack] {
        &self.items
    }
    fn lids(&self) -> Vec<BlockPos> {
        match &self.source {
            Source::Blocks(b) => b.clone(),
            _ => vec![self.pos],
        }
    }
    /// Items of the window's own slots; `None` if a block is gone.
    fn own<'a>(&'a self, worlds: &'a [World; 3], ender: &'a [ItemStack]) -> Option<Vec<&'a ItemStack>> {
        let mut out = vec![];
        match &self.source {
            Source::Blocks(list) => {
                for pos in list {
                    out.extend(&worlds[self.dim as usize].chunk_at(*pos)?.block_entities.get(pos)?.items);
                }
            }
            Source::EnderChest => out.extend(ender),
            Source::Cargo(e) => {
                let b = &worlds[self.dim as usize].entities.get(e).filter(|e| !e.removed)?.body;
                if self.kind == Kind::Mount {
                    out.extend([&b.gear[1], &b.gear[0]]);
                }
                out.extend(&b.cargo);
            }
            Source::Merchant(_) | Source::Loose => {}
        }
        out.extend(&self.items);
        Some(out)
    }
    /// The client's number for one of the window's own slots.
    fn slot_number(&self, i: usize) -> usize {
        if self.kind == Kind::Crafter && i == 9 { 45 } else { i }
    }
    /// The client's number for a player slot, if this window shows it.
    fn player_slot(&self, own: usize, i: usize) -> Option<usize> {
        match self.kind {
            Kind::Lectern => None,
            _ if !(9..45).contains(&i) => None,
            Kind::Crafter => Some(i),
            _ => Some(own + i - 9),
        }
    }
    /// Progress bars, costs and the like.
    fn data(&self, worlds: &[World; 3]) -> Vec<i16> {
        let be = || worlds[self.dim as usize].chunk_at(self.pos)?.block_entities.get(&self.pos);
        let nbt = |keys: &[&str]| keys.iter().map(|k| be().and_then(|b| b.nbt.i64(k)).unwrap_or(0) as i16).collect();
        let st = &self.station;
        match self.kind {
            Kind::Furnace(_) => nbt(&["lit_time_remaining", "lit_total_time", "cooking_time_spent", "cooking_total_time"]),
            Kind::Brewing => nbt(&["BrewTime", "Fuel", "total_brew_time", "total_fuel"]),
            Kind::Lectern => nbt(&["Page"]),
            Kind::Beacon => be().map_or(vec![0; 3], crate::devices::beacon::data),
            Kind::Chest => {
                let jukebox = st.playlist.map(|p| worlds[self.dim as usize].chunk_at(p).and_then(|c| c.block_entities.get(&p)));
                jukebox.map(|b| b.map_or(-1, crate::devices::jukebox::position) as i16).into_iter().collect()
            }
            Kind::Anvil => vec![st.cost as i16],
            Kind::Stonecutter | Kind::Loom => vec![st.selected as i16],
            Kind::Smithing => vec![(self.items[3].is_empty() && self.items[..3].iter().all(|i| !i.is_empty())) as i16],
            Kind::Enchanting => {
                let o = &st.offers;
                let of = |f: fn(&enchanting::Offer) -> i32| o.iter().map(move |o| f(o) as i16);
                of(|o| o.cost).chain([st.seed as i16]).chain(of(|o| o.clue)).chain(of(|o| o.level)).collect()
            }
            Kind::Crafter => (0..9).map(|i| (st.disabled >> i & 1) as i16).chain([0]).collect(),
            _ => vec![],
        }
    }
}

/// Can the player still use the open window?
fn valid(s: &Server, p: &Player) -> bool {
    let Some(m) = &p.menu else { return true };
    if m.kind == Kind::Custom {
        return !p.dead;
    }
    if let Source::Merchant(e) = m.source {
        let near = |b: &crate::entity::Body| b.dim == p.body.dim && distance(b.pos, p.body.pos) < 8.0;
        return !p.dead && s.body(e).is_some_and(near) && s.mob(e).is_some_and(|m| m.alive() && m.villager.is_some());
    }
    if let Source::Cargo(e) = m.source {
        let Some(e) = s.world(m.dim).entities.get(&e).filter(|e| !e.removed && !p.dead && (m.anywhere || p.body.dim == m.dim)) else { return false };
        // a chest was put on or taken off
        let same = m.own(&s.worlds, &p.ender_chest).is_some_and(|own| own.len() == m.remote.len());
        let alive = e.mob().is_none_or(|m| m.alive());
        return same && alive && (m.anywhere || crate::combat::within(p, &crate::physics::body_box(&e.body), 4.0));
    }
    let same_block = m.nowhere() || window(s.block(m.dim, m.pos)).is_some_and(|w| w.0 == m.kind);
    let here = m.anywhere || p.body.dim == m.dim && distance(p.body.eye(), center(m.pos)) <= 9.0;
    same_block && here && !p.dead && m.own(&s.worlds, &p.ender_chest).is_some()
}

// Clicks.

fn view(s: &mut Server, id: EntityId) -> Option<View> {
    let shelves = s.players.get(&id)?.menu.as_ref().filter(|m| m.kind == Kind::Enchanting).map(|m| (m.dim, m.pos)).map(|(d, p)| shelves(s, d, p));
    let maps = crate::maps::known(s, id);
    let p = s.players.get(&id)?;
    let mut v = match &p.menu {
        Some(m) => {
            let own = m.own(&s.worlds, &p.ender_chest)?.into_iter().cloned().collect();
            View { station: m.station.clone(), ..View::new(m.kind, own, p.inventory.slots.clone()) }
        }
        None => View::new(Kind::Inventory, vec![], p.inventory.slots.clone()),
    };
    v.station.shelves = shelves.unwrap_or(0);
    v.cursor = p.inventory.cursor.clone();
    v.drag = p.sync.drag.clone();
    v.bundle = p.sync.bundle;
    v.creative = p.creative();
    v.levels = p.vitals.xp_level;
    v.maps = maps;
    v.known = s.rules.limited_crafting.then(|| p.progress.recipes.known.clone());
    if let Some((e, _)) = merchant(p) {
        // they change with time and by trading
        v.station.trades = s.mob(e).and_then(|m| m.villager.as_ref()).map_or(vec![], |m| crate::mobs::trade::priced(&m.offers));
        v.refresh();
    }
    Some(v)
}

/// Stores a changed view and carries out what it did.
fn store(s: &mut Server, id: EntityId, v: View) {
    let Some(p) = s.players.get_mut(&id) else { return };
    p.inventory.slots = v.inv;
    p.inventory.cursor = v.cursor;
    p.sync.drag = v.drag;
    p.sync.bundle = v.bundle;
    let mut at = (p.body.dim, p.body.block_pos());
    let mut stored = vec![];
    if let Some(m) = &mut p.menu {
        at = (m.dim, m.pos);
        p.enchant_seed = if m.kind == Kind::Enchanting { v.station.seed } else { p.enchant_seed };
        m.station = v.station;
        let mut own = v.own;
        m.items = own.split_off(own.len() - m.items.len());
        match &m.source {
            Source::Blocks(list) => {
                // the same slots as in `Menu::own`
                let slots = |p: &BlockPos| s.worlds[m.dim as usize].chunk_at(*p).and_then(|c| c.block_entities.get(p)).map_or(0, |b| b.items.len());
                stored = list.iter().flat_map(|p| (0..slots(p)).map(move |i| (*p, i))).zip(own).collect();
            }
            Source::EnderChest => p.ender_chest = own,
            Source::Cargo(e) => {
                let animal = m.kind == Kind::Mount;
                if let Some(e) = s.worlds[m.dim as usize].entities.get_mut(e) {
                    let b = &mut e.body;
                    // the same slots as in `Menu::own`
                    let worn = if animal { b.gear.iter_mut().rev().collect() } else { vec![] };
                    for (slot, item) in worn.into_iter().chain(&mut b.cargo).zip(own) {
                        *slot = if item.is_empty() { ItemStack::EMPTY } else { item };
                    }
                }
            }
            Source::Merchant(_) | Source::Loose => {}
        }
    }
    if v.levels != p.vitals.xp_level {
        p.vitals.xp_level = v.levels.max(0);
        crate::survival::send_all(s, id);
    }
    for (slot, item) in stored {
        if !same(item_at(s, at.0, slot), &item) {
            set_item(s, at.0, slot, item);
        }
    }
    for item in v.drops {
        let item = crate::maps::finished(s, item);
        if s.allowed(Event::DropItem { player: id, item: item.clone(), cancelled: false }) {
            s.throw_item(id, item);
        } else {
            s.give(id, item);
        }
    }
    let (dim, pos) = at;
    for fx in v.fx {
        match fx {
            Fx::Smelted(item) => {
                let (xp, recipes) = machines::take_xp(s, dim, pos);
                crate::survival::add_xp(s, id, xp);
                crate::progress::made(s, id, None, &item, &[]);
                recipes.into_iter().for_each(|r| crate::progress::used_recipe(s, id, r, &[]));
            }
            Fx::Made { recipe, item, from } => crate::progress::made(s, id, recipe, &item, &from),
            Fx::Enchanted(item, levels) => {
                crate::progress::count(s, id, "enchant_item", 1);
                let f = crate::progress::Facts { item: Some(&item), number: levels as i64, ..Default::default() };
                crate::progress::trigger(s, id, "enchanted_item", f);
                crate::plugins::hooks::enchant(s, id, &item, levels);
            }
            Fx::Brewed(potion) => {
                let name = gourd_data::name_of("potion", potion);
                crate::progress::trigger(s, id, "brewed_potion", crate::progress::Facts { name, ..Default::default() });
            }
            Fx::Traded(i) => {
                if let Some((e, _)) = s.players.get(&id).and_then(merchant) {
                    crate::mobs::trade::sold(s, id, e, i);
                }
            }
            Fx::Xp(n) => crate::survival::add_xp(s, id, n),
            Fx::Sound(n) => s.sound(dim, center(pos), n, 4, 1.0, 1.0, None),
            Fx::Event(e) => s.level_event(dim, pos, e, 0, None),
            Fx::AnvilUsed => {
                let state = s.block(dim, pos);
                let worse = match info(state).block {
                    block::ANVIL => Some("chipped_anvil"),
                    block::CHIPPED_ANVIL => Some("damaged_anvil"),
                    _ => None,
                };
                let wears = !s.players.get(&id).is_some_and(Player::creative) && rand::random::<f32>() < 0.12;
                if wears {
                    let new =
                        worse.and_then(gourd_data::block_by_name).map_or(0, |b| with(b.default, "facing", prop(state, "facing").unwrap_or("north")));
                    s.set_block(dim, pos, new);
                }
                s.level_event(dim, pos, if wears && worse.is_none() { 1029 } else { 1030 }, 0, None);
            }
        }
    }
    crate::maps::finish(s, id);
    s.held_item_changed(id);
}

/// The beacon whose window a player has open.
pub fn beacon_window(s: &mut Server, id: EntityId) -> Option<(Dim, BlockPos)> {
    let m = s.players.get(&id)?.menu.as_ref().filter(|m| m.kind == Kind::Beacon)?;
    let at = (m.dim, m.pos);
    usable(s, id).then_some(at)
}
/// Takes the ingot or gem out of a beacon window; false if there is none.
pub fn pay_beacon(s: &mut Server, id: EntityId) -> bool {
    let Some(m) = s.players.get_mut(&id).and_then(|p| p.menu.as_mut()).filter(|m| m.kind == Kind::Beacon) else { return false };
    let paid = !m.items[0].take(1).is_empty();
    sync(s, id);
    paid
}

/// Bookshelves that reach an enchanting table.
fn shelves(s: &Server, dim: Dim, (x, y, z): BlockPos) -> i32 {
    let mut n = 0;
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            for dy in 0..=1 {
                let edge = dx.abs() == 2 || dz.abs() == 2;
                let shelf = s.block(dim, (x + dx, y + dy, z + dz));
                let between = s.block(dim, (x + dx / 2, y + dy, z + dz / 2));
                n += (edge && block_in_tag(shelf, "enchantment_power_provider") && block_in_tag(between, "enchantment_power_transmitter")) as i32;
            }
        }
    }
    n
}
fn disabled_slots(s: &mut Server, dim: Dim, pos: BlockPos) -> u16 {
    match block_entity(s, dim, pos).and_then(|b| b.nbt.get("disabled_slots")) {
        Some(Nbt::IntArray(a)) => a.iter().filter(|i| (0..9).contains(*i)).fold(0, |b, i| b | 1 << i),
        _ => 0,
    }
}

/// What a client claims to have in a slot: item, count, and whether it has components. Values of components are only hashed,
/// so stacks with any are simply sent again.
struct Claim(Option<(u16, i32, bool)>);
impl Claim {
    fn read(r: &mut Reader) -> Result<Self> {
        if !r.bool()? {
            return Ok(Self(None));
        }
        let (id, count) = (r.varint()?, r.varint()?);
        let added = r.len(256)?;
        for _ in 0..added {
            r.varint()?;
            r.i32()?;
        }
        let removed = r.len(256)?;
        for _ in 0..removed {
            r.varint()?;
        }
        Ok(Self(Some((u16::try_from(id)?, count, added + removed > 0))))
    }
    fn matches(&self, s: &ItemStack) -> bool {
        match self.0 {
            None => s.is_empty(),
            Some((id, count, special)) => {
                !special && s.id == id && s.count == count && s.components.added.is_empty() && s.components.removed.is_empty()
            }
        }
    }
    /// The client's belief about a slot that really holds `s`.
    fn belief(&self, s: &ItemStack) -> ItemStack {
        if self.matches(s) { s.clone() } else { WRONG }
    }
}

/// Container packets from the client; `packet` is a `play_c2s` id.
pub fn packet(s: &mut Server, id: EntityId, packet: i32, r: &mut Reader) -> Result<()> {
    let Some(p) = s.players.get(&id) else { return Ok(()) };
    let current = p.menu.as_ref().map_or(0, |m| m.id);
    if packet == c2s::RENAME_ITEM {
        let name: String = r.string(32767)?.chars().filter(|c| *c >= ' ' && *c != '\u{a7}' && *c != '\u{7f}').collect();
        if name.chars().count() <= 50 && p.menu.as_ref().is_some_and(|m| m.kind == Kind::Anvil) {
            act(s, id, |v| v.station.name = Some(name));
        }
        return Ok(());
    }
    if packet == c2s::BUNDLE_ITEM_SELECTED {
        let (slot, i) = (r.varint()?, r.varint()?);
        if let Some(p) = s.players.get_mut(&id) {
            p.sync.bundle = usize::try_from(slot).ok().zip(usize::try_from(i).ok());
        }
        return Ok(());
    }
    if packet == c2s::CONTAINER_SLOT_STATE_CHANGED {
        let (slot, window, on) = (r.varint()?, r.varint()?, r.bool()?);
        if window == current && (0..9).contains(&slot) {
            toggle_slot(s, id, slot as usize, on);
        }
        return Ok(());
    }
    let window = r.varint()?;
    match packet {
        c2s::CONTAINER_CLOSE => {
            if window == current || window == 0 {
                finish(s, id);
            }
        }
        c2s::CONTAINER_CLICK => {
            let (state, slot, button, input) = (r.varint()?, r.i16()? as i32, r.i8()? as i32, r.varint()?);
            let mut claims = vec![];
            for _ in 0..r.len(128)? {
                claims.push((r.i16()? as usize, Claim::read(r)?));
            }
            let cursor = Claim::read(r)?;
            ensure!((0..=6).contains(&input), "bad click");
            if window == current {
                clicked(s, id, state, (slot, button, input), claims, cursor);
            }
        }
        c2s::CONTAINER_BUTTON_CLICK => {
            let n = r.varint()?;
            if window == current && usable(s, id) {
                if s.players[&id].menu.as_ref().is_some_and(|m| m.kind == Kind::Lectern) {
                    lectern_button(s, id, n);
                } else {
                    act(s, id, |v| {
                        v.button(n);
                    });
                }
            }
        }
        c2s::PLACE_RECIPE => {
            let (recipe, all) = (r.varint()?, r.bool()?);
            if window == current && usable(s, id) {
                recipe_book::place(s, id, recipe, all);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Closes the window if it can't be used any more; false if clicks must be ignored.
fn usable(s: &mut Server, id: EntityId) -> bool {
    let Some(p) = s.players.get(&id) else { return false };
    if !valid(s, p) {
        close(s, id);
        return false;
    }
    p.gamemode != GameMode::Spectator && !p.dead
}

/// Changes the open window and sends the result.
fn act(s: &mut Server, id: EntityId, f: impl FnOnce(&mut View)) {
    if !usable(s, id) {
        return;
    }
    if let Some(mut v) = view(s, id) {
        f(&mut v);
        v.refresh();
        store(s, id, v);
        sync(s, id);
    }
}

fn clicked(s: &mut Server, id: EntityId, state: i32, (slot, button, input): (i32, i32, i32), claims: Vec<(usize, Claim)>, cursor: Claim) {
    if !usable(s, id) {
        return send_all(s, id);
    }
    if let Some((menu, slots)) = s.players[&id].menu.as_ref().filter(|m| m.kind == Kind::Custom).map(|m| (m.menu_id, m.items.len() + 36)) {
        if matches!(input, input::PICKUP | input::QUICK_MOVE | input::CLONE) && (0..slots as i32).contains(&slot) {
            s.fire(&mut Event::MenuClick { player: id, menu, slot, button });
        }
        return send_all(s, id);
    }
    let Some(mut v) = view(s, id) else { return };
    v.click(slot, button, input);
    let len = v.len();
    let beliefs: Vec<_> = claims.iter().filter(|c| c.0 < len).map(|(i, c)| (*i, c.belief(v.slot(*i)))).collect();
    let held = cursor.belief(&v.cursor);
    store(s, id, v);
    let Some(p) = s.players.get_mut(&id) else { return };
    p.sync.cursor = held;
    let known = match &mut p.menu {
        Some(m) => {
            let own = m.remote.len();
            for (i, belief) in beliefs {
                match (0..own).find(|o| m.slot_number(*o) == i) {
                    Some(o) => m.remote[o] = belief,
                    None => {
                        if let Some(n) = (9..45).find(|n| m.player_slot(own, *n) == Some(i)) {
                            p.sync.slots[n] = belief;
                        }
                    }
                }
            }
            m.state
        }
        None => {
            beliefs.into_iter().for_each(|(i, belief)| p.sync.slots[i] = belief);
            p.sync.state
        }
    };
    if state == known { sync(s, id) } else { send_all(s, id) }
}

fn toggle_slot(s: &mut Server, id: EntityId, slot: usize, on: bool) {
    if !usable(s, id) {
        return;
    }
    let Some(m) = s.players.get_mut(&id).and_then(|p| p.menu.as_mut()).filter(|m| m.kind == Kind::Crafter) else { return };
    let (dim, pos) = (m.dim, m.pos);
    let Some(be) = block_entity(s, dim, pos).filter(|b| b.items[slot].is_empty()) else { return };
    let mut off: Vec<i32> = if let Some(Nbt::IntArray(a)) = be.nbt.get("disabled_slots") { a.clone() } else { vec![] };
    off.retain(|i| *i != slot as i32);
    if !on {
        off.push(slot as i32);
    }
    be.nbt.set("disabled_slots", off);
    let bits = disabled_slots(s, dim, pos);
    for m in s.players.values_mut().filter_map(|p| p.menu.as_mut()).filter(|m| m.dim == dim && m.pos == pos) {
        m.station.disabled = bits;
    }
}

fn place_book(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos, state: State) -> bool {
    let Some(p) = s.players.get_mut(&id) else { return true };
    let slot = p.inventory.hand_slot(0);
    if p.gamemode == GameMode::Spectator || !in_tag("item", "lectern_books", p.inventory.slots[slot].id) {
        return false;
    }
    let mut left = p.inventory.slots[slot].clone();
    let book = if p.creative() { ItemStack { count: 1, ..left.clone() } } else { left.take(1) };
    s.set_slot(id, slot, left);
    s.set_block(dim, pos, with(state, "has_book", "true"));
    if let Some(be) = block_entity(s, dim, pos) {
        be.nbt.set("Page", 0);
    }
    set_item(s, dim, (pos, 0), book);
    s.sound(dim, center(pos), gourd_data::sound::ITEM_BOOK_PUT, 4, 1.0, 1.0, None);
    true
}
/// 1 back, 2 forward, 3 take the book, 100 and up jump to a page.
fn lectern_button(s: &mut Server, id: EntityId, n: i32) {
    let Some((dim, pos)) = s.players.get(&id).and_then(|p| p.menu.as_ref()).map(|m| (m.dim, m.pos)) else { return };
    if n == 3 {
        let book = item_at(s, dim, (pos, 0)).clone();
        if s.players[&id].gamemode != GameMode::Adventure && !book.is_empty() {
            set_item(s, dim, (pos, 0), ItemStack::EMPTY);
            let state = s.block(dim, pos);
            s.set_block(dim, pos, with(with(state, "has_book", "false"), "powered", "false"));
            close(s, id);
            s.give(id, book);
        }
        return;
    }
    let pages = pages(item_at(s, dim, (pos, 0)));
    let Some(be) = block_entity(s, dim, pos) else { return };
    let page = be.nbt.i64("Page").unwrap_or(0);
    let page = match n {
        1 => page - 1,
        2 => page + 1,
        100.. => (n - 100) as i64,
        _ => return,
    };
    let new = page.clamp(0, (pages - 1).max(0));
    if be.nbt.i64("Page").unwrap_or(0) != new {
        be.nbt.set("Page", new as i32);
        crate::redstone::page_turned(s, dim, pos);
        crate::redstone::container_changed(s, dim, pos);
    }
}
fn pages(book: &ItemStack) -> i64 {
    let content = book.data(component::WRITTEN_BOOK_CONTENT).or(book.data(component::WRITABLE_BOOK_CONTENT));
    content.and_then(|c| c.get("pages").map(|p| p.as_list().len())).unwrap_or(0) as i64
}
/// Comparator strength of a lectern with a book: how far it is read.
pub fn lectern_output(b: &BlockEntity) -> i32 {
    let pages = b.items.first().map_or(0, pages);
    let read = if pages > 1 { b.nbt.i64("Page").unwrap_or(0) as f32 / (pages - 1) as f32 } else { 1.0 };
    (read * 14.0) as i32 + 1
}

// Telling the client.

/// Sends the whole window, and the player's own slots.
pub fn send_all(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    let Inventory { slots, cursor, .. } = &p.inventory;
    p.sync.state = (p.sync.state + 1) & 0x7FFF;
    let content = |window: i32, state: i32| Packet::new(s2c::CONTAINER_SET_CONTENT).varint(window).varint(state);
    p.conn.send(content(0, p.sync.state).list(slots.iter(), |k, i| k.item(i)).item(cursor));
    p.sync.slots = slots.clone();
    p.sync.cursor = cursor.clone();
    let Some(m) = &p.menu else { return };
    let Some(own) = m.own(&s.worlds, &p.ender_chest) else { return };
    let mut all: Vec<&ItemStack> = own.clone();
    if m.kind != Kind::Lectern {
        // the crafter's result comes after the player's slots
        let at = if m.kind == Kind::Crafter { 9 } else { own.len() };
        all.splice(at..at, &slots[9..45]);
    }
    let state = (m.state + 1) & 0x7FFF;
    p.conn.send(content(m.id, state).list(all.into_iter(), |k, i| k.item(i)).item(cursor));
    let remote = own.into_iter().cloned().collect();
    let data = m.data(&s.worlds);
    for (i, v) in data.iter().enumerate() {
        p.conn.send(Packet::new(s2c::CONTAINER_SET_DATA).varint(m.id).i16(i as i16).i16(*v));
    }
    if let Some(m) = &mut p.menu {
        (m.remote, m.data, m.state) = (remote, data, state);
    }
}

/// Sends every slot and value the client has wrong.
pub fn sync(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get_mut(&id) else { return };
    if p.sync.slots.len() != p.inventory.slots.len() {
        return; // still joining
    }
    let differs = |a: &[&ItemStack], b: &[ItemStack]| -> Vec<usize> { (0..a.len()).filter(|i| b.get(*i).is_none_or(|b| !same(a[*i], b))).collect() };
    let slot = |window: i32, state: i32, i: usize, item: &ItemStack| {
        Packet::new(s2c::CONTAINER_SET_SLOT).varint(window).varint(state).i16(i as i16).item(item)
    };
    let mut own_len = 0;
    if let Some(m) = &p.menu {
        let Some(own) = m.own(&s.worlds, &p.ender_chest) else { return };
        own_len = own.len();
        let mut state = m.state;
        let changed: Vec<_> = differs(&own, &m.remote).into_iter().map(|i| (i, own[i].clone())).collect();
        for (i, item) in &changed {
            state = (state + 1) & 0x7FFF;
            p.conn.send(slot(m.id, state, m.slot_number(*i), item));
        }
        let data = m.data(&s.worlds);
        for (i, v) in data.iter().enumerate().filter(|(i, v)| m.data.get(*i) != Some(v)) {
            p.conn.send(Packet::new(s2c::CONTAINER_SET_DATA).varint(m.id).i16(i as i16).i16(*v));
        }
        if let Some(m) = &mut p.menu {
            m.remote.resize(own_len, ItemStack::EMPTY);
            changed.into_iter().for_each(|(i, item)| m.remote[i] = item);
            (m.state, m.data) = (state, data);
        }
    }
    let mut changed = false;
    for i in 0..p.inventory.slots.len() {
        let item = &p.inventory.slots[i];
        if same(item, &p.sync.slots[i]) {
            continue;
        }
        changed = true;
        match p.menu.as_mut().and_then(|m| Some((m.player_slot(own_len, i)?, m))) {
            Some((n, m)) => {
                m.state = (m.state + 1) & 0x7FFF;
                p.conn.send(slot(m.id, m.state, n, item));
            }
            None => {
                p.sync.state = (p.sync.state + 1) & 0x7FFF;
                p.conn.send(slot(0, p.sync.state, i, item));
            }
        }
        p.sync.slots[i] = item.clone();
    }
    if !same(&p.inventory.cursor, &p.sync.cursor) {
        p.conn.send(Packet::new(s2c::SET_CURSOR_ITEM).item(&p.inventory.cursor));
        p.sync.cursor = p.inventory.cursor.clone();
    }
    if changed {
        s.held_item_changed(id);
    }
}

/// The client changed one of its slots by itself (creative inventory).
pub(crate) fn client_set(s: &mut Server, id: EntityId, slot: usize) {
    let Some(p) = s.players.get_mut(&id) else { return };
    if (1..5).contains(&slot) {
        p.inventory.slots[0] = crate::crafting::craft(&p.inventory.slots[1..5], 2);
    }
    if let Some(known) = p.sync.slots.get_mut(slot) {
        *known = p.inventory.slots[slot].clone();
    }
}

/// Furnaces, hoppers, brewing stands; then everybody's windows.
pub fn tick(s: &mut Server) {
    tick_machines(s);
    let ids: Vec<EntityId> = s.players.keys().copied().collect();
    for id in ids {
        s.contained(crate::contain::Culprit::Player(id), |s| {
            if s.players.get(&id).is_some_and(|p| !valid(s, p)) {
                close(s, id);
            }
            sync(s, id);
        });
    }
}
