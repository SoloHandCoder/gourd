//! Windows, seen from both sides: these tests tick the server themselves, so they can look at its state between packets.
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{State, block_by_name, component, item::*, menu, prop, prop_on, with};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text};
use gourd_server::components::ItemExt;
use gourd_server::crafting::{SHOWN, Shown};
use gourd_server::{Server, containers};
use gourd_world::{BlockPos, Dim};
use rand::{Rng, SeedableRng};
use std::time::{Duration, Instant};

const PICKUP: i32 = 0;
const QUICK_MOVE: i32 = 1;
const AT: BlockPos = (1, -60, 1);
const W: Dim = Dim::Overworld;

/// A bot with the window it sees.
struct Client {
    bot: Bot,
    window: i32,
    ty: i32,
    state: i32,
    slots: Vec<ItemStack>,
    cursor: ItemStack,
    data: Vec<i16>,
    ponged: bool,
}
struct Rig {
    s: Server,
    clients: Vec<Client>,
}

impl Rig {
    fn new(gamemode: &str, names: &[&str]) -> Rig {
        let mut c = TestServer::config();
        c.gamemode = gamemode.into();
        let mut s = Server::start(c).unwrap();
        let mut clients = vec![];
        for n in names {
            let (addr, name) = (s.addr, n.to_string());
            let t = std::thread::spawn(move || Bot::join(addr, &name).unwrap());
            while !t.is_finished() {
                s.tick();
                std::thread::sleep(Duration::from_millis(2));
            }
            let bot = t.join().unwrap();
            clients.push(Client { bot, window: 0, ty: -1, state: 0, slots: vec![], cursor: ItemStack::EMPTY, data: vec![0; 10], ponged: false });
        }
        let mut r = Rig { s, clients };
        r.settle();
        r
    }
    fn id(&self, i: usize) -> i32 {
        self.clients[i].bot.entity_id
    }
    /// Lets packets reach the server and the answers come back: the second pong comes after everything the first one caused.
    fn settle(&mut self) {
        for _ in 0..2 {
            for c in &mut self.clients {
                c.bot.send(Packet::new(c2s::PING_REQUEST).i64(0));
                c.ponged = false;
            }
            let end = Instant::now() + Duration::from_secs(5);
            std::thread::sleep(Duration::from_millis(5));
            while self.clients.iter().any(|c| !c.ponged) {
                assert!(Instant::now() < end, "no answer");
                self.s.tick();
                self.clients.iter_mut().for_each(Client::read);
            }
        }
    }
    fn block(&mut self, pos: BlockPos, name: &str, props: &[(&str, &str)]) {
        let state: State = props.iter().fold(block_by_name(name).unwrap().default, |s, (k, v)| with(s, k, v));
        self.s.set_block(W, pos, state);
    }
    fn open(&mut self, i: usize, pos: BlockPos) {
        self.clients[i].bot.click_block(pos, 1);
        self.settle();
    }
    /// A click that predicts nothing, so the server has to send every change.
    fn click(&mut self, i: usize, slot: i16, button: u8, input: i32) {
        let c = &mut self.clients[i];
        c.bot.send(Packet::new(c2s::CONTAINER_CLICK).varint(c.window).varint(c.state).i16(slot).u8(button).varint(input).varint(0).bool(false));
        self.settle();
    }
    fn close(&mut self, i: usize) {
        let c = &mut self.clients[i];
        c.bot.send(Packet::new(c2s::CONTAINER_CLOSE).varint(c.window));
        c.window = 0;
        self.settle();
    }
    fn give(&mut self, i: usize, slot: usize, id: u16, n: i32) {
        let p = self.id(i);
        self.s.set_slot(p, slot, ItemStack::new(id, n));
        self.settle();
    }
    fn inv(&self, i: usize) -> &[ItemStack] {
        &self.s.players[&self.id(i)].inventory.slots
    }
    fn stored(&self, pos: BlockPos, i: usize) -> (u16, i32) {
        let s = containers::item_at(&self.s, W, (pos, i));
        (s.id, s.count)
    }
    fn dropped(&self) -> i32 {
        let items = self.s.world(W).entities.values().filter(|e| !e.removed);
        items.map(|e| if let gourd_server::entity::Kind::Item(i) = &e.kind { i.item.count } else { 0 }).sum()
    }
}

/// Items without components are all these tests look at.
fn item(r: &mut Reader) -> ItemStack {
    let count = r.varint().unwrap();
    if count == 0 {
        return ItemStack::EMPTY;
    }
    let id = r.varint().unwrap() as u16;
    assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (0, 0));
    ItemStack::new(id, count)
}

impl Client {
    fn read(&mut self) {
        self.bot.idle(5).unwrap();
        for (id, d) in std::mem::take(&mut self.bot.log) {
            let mut r = Reader::new(&d);
            match id {
                s2c::PONG_RESPONSE => self.ponged = true,
                s2c::OPEN_SCREEN => (self.window, self.ty) = (r.varint().unwrap(), r.varint().unwrap()),
                s2c::CONTAINER_CLOSE => self.window = 0,
                s2c::CONTAINER_SET_CONTENT if r.varint().unwrap() == self.window => {
                    self.state = r.varint().unwrap();
                    self.slots = (0..r.varint().unwrap()).map(|_| item(&mut r)).collect();
                    self.cursor = item(&mut r);
                    assert!(r.data.is_empty());
                }
                s2c::CONTAINER_SET_SLOT if r.varint().unwrap() == self.window => {
                    self.state = r.varint().unwrap();
                    let i = r.i16().unwrap() as usize;
                    self.slots.resize(self.slots.len().max(i + 1), ItemStack::EMPTY);
                    self.slots[i] = item(&mut r);
                }
                s2c::CONTAINER_SET_DATA => {
                    r.varint().unwrap();
                    let i = r.i16().unwrap() as usize;
                    self.data[i] = r.i16().unwrap();
                }
                s2c::SET_CURSOR_ITEM => self.cursor = item(&mut r),
                _ => {}
            }
        }
    }
    fn sees(&self, i: usize) -> (u16, i32) {
        (self.slots[i].id, self.slots[i].count)
    }
}

#[test]
fn shared_chest() {
    let mut r = Rig::new("survival", &["Ann", "Ben"]);
    r.block(AT, "chest", &[("facing", "north")]);
    r.give(0, 36, STONE, 10);
    r.open(0, AT);
    r.open(1, AT);
    assert_eq!((r.clients[0].ty, r.clients[0].slots.len()), (menu::GENERIC_9X3 as i32, 63));
    // first hotbar slot, left click, then right click into the chest
    r.click(0, 54, 0, PICKUP);
    assert_eq!(r.clients[0].cursor.count, 10);
    r.click(0, 5, 1, PICKUP);
    assert_eq!((r.clients[0].sees(5), r.clients[0].cursor.count), ((STONE, 1), 9));
    assert_eq!(r.clients[1].sees(5), (STONE, 1), "the other viewer sees it");
    r.click(1, 5, 0, QUICK_MOVE);
    assert_eq!((r.clients[1].sees(5).1, r.inv(1)[44].count), (0, 1));
    assert_eq!(r.clients[0].sees(5).1, 0);

    // closing gives the cursor back
    r.close(0);
    assert_eq!(r.inv(0)[36].count, 9);
    // leaving with something on the cursor is no problem either
    r.click(1, 62, 0, PICKUP);
    assert_eq!(r.clients[1].cursor.count, 1);
    r.clients.pop();
    r.settle();
    assert_eq!(r.s.players.len(), 1);
}

#[test]
fn double_chest_breaks_and_spills() {
    let mut r = Rig::new("survival", &["Ann"]);
    let left = (AT.0 + 1, AT.1, AT.2);
    r.block(AT, "chest", &[("facing", "north"), ("type", "left")]);
    r.block(left, "chest", &[("facing", "north"), ("type", "right")]);
    r.give(0, 36, DIRT, 64);
    r.give(0, 37, STONE, 5);
    r.open(0, AT);
    assert_eq!((r.clients[0].ty, r.clients[0].slots.len()), (menu::GENERIC_9X6 as i32, 90));
    r.click(0, 81, 0, QUICK_MOVE);
    r.click(0, 82, 0, PICKUP);
    r.click(0, 53, 0, PICKUP);
    assert_eq!([r.stored(left, 0), r.stored(AT, 26)], [(DIRT, 64), (STONE, 5)]);
    r.s.set_block(W, AT, 0);
    assert_eq!(r.dropped(), 5);
    r.settle();
    assert_eq!((r.clients[0].window, r.stored(left, 0)), (0, (DIRT, 64)), "the window closes with the block");
}

#[test]
fn lies_are_corrected() {
    let mut r = Rig::new("survival", &["Ann"]);
    r.block(AT, "barrel", &[]);
    r.give(0, 36, STONE, 3);
    r.open(0, AT);
    assert!(prop_on(r.s.block(W, AT), "open"));
    // claims to have put 64 diamonds into the barrel and to hold some more
    let c = &mut r.clients[0];
    let diamonds = |p: Packet| p.bool(true).varint(DIAMOND as i32).varint(64).varint(0).varint(0);
    let k = Packet::new(c2s::CONTAINER_CLICK).varint(c.window).varint(c.state).i16(54).u8(0).varint(QUICK_MOVE).varint(1).i16(3);
    c.slots[3] = ItemStack::new(DIAMOND, 64);
    c.cursor = ItemStack::new(DIAMOND, 64);
    c.bot.send(diamonds(diamonds(k)));
    r.settle();
    let c = &r.clients[0];
    assert_eq!((c.sees(0), c.sees(3).1, c.sees(54).1, c.cursor.count), ((STONE, 3), 0, 0, 0));
    r.close(0);
    assert!(!prop_on(r.s.block(W, AT), "open"));
    // clicks in a window that is not open, on slots that don't exist
    r.clients[0].window = 77;
    r.click(0, 0, 0, PICKUP);
    r.clients[0].window = 0;
    for slot in [-5, 46, 1000] {
        r.click(0, slot, 0, PICKUP);
    }
    assert!(r.inv(0).iter().all(ItemStack::is_empty));
}

#[test]
fn crafting_and_recipe_book() {
    let mut r = Rig::new("survival", &["Ann"]);
    r.give(0, 36, OAK_LOG, 3);
    r.click(0, 36, 0, PICKUP);
    r.click(0, 1, 0, PICKUP);
    assert_eq!(r.clients[0].sees(0), (OAK_PLANKS, 4));
    r.click(0, 0, 0, QUICK_MOVE);
    assert_eq!((r.inv(0)[44].count, r.inv(0)[1].count), (12, 0));

    r.block(AT, "crafting_table", &[]);
    r.open(0, AT);
    let chest = SHOWN.iter().position(|s| matches!(s, Shown::Crafting(r) if r.name == "chest")).unwrap() as i32;
    let id = r.id(0);
    gourd_server::progress::recipes::unlock(&mut r.s, id, ["chest"]);
    for recipe in [chest, 1_000_000] {
        let c = &mut r.clients[0];
        c.bot.send(Packet::new(c2s::PLACE_RECIPE).varint(c.window).varint(recipe).bool(false));
        r.settle();
    }
    assert_eq!(r.clients[0].sees(0), (CHEST, 1));
    r.click(0, 0, 0, PICKUP);
    assert_eq!((r.clients[0].cursor.id, r.inv(0)[44].count), (CHEST, 4));
    r.close(0);
    assert_eq!(r.inv(0).iter().filter(|i| i.id == CHEST).count(), 1);
}

#[test]
fn furnace_cooks_and_hoppers_move() {
    let mut r = Rig::new("survival", &["Ann"]);
    let (top, bottom) = ((AT.0, AT.1 + 1, AT.2), (AT.0, AT.1 - 1, AT.2));
    r.block(bottom, "hopper", &[]);
    r.block(AT, "furnace", &[]);
    r.block(top, "hopper", &[]);
    containers::set_item(&mut r.s, W, (top, 0), ItemStack::new(RAW_IRON, 2));
    r.give(0, 36, COAL, 1);
    r.open(0, AT);
    r.click(0, 30, 0, QUICK_MOVE);
    assert!(prop_on(r.s.block(W, AT), "lit"));
    assert_eq!(r.stored(AT, 1).1, 0);
    (0..100).for_each(|_| r.s.tick());
    r.settle();
    let d = &r.clients[0].data;
    assert!(d[0] > 1400 && d[1] == 1600 && (90..120).contains(&d[2]) && d[3] == 200, "{d:?}");
    (0..320).for_each(|_| r.s.tick());
    assert_eq!((r.stored(AT, 2).1, r.stored(bottom, 0)), (0, (IRON_INGOT, 2)));

    // a powered hopper stands still, a free one picks up items
    let egg = [AT.0 as f64 + 0.5, top.1 as f64 + 1.0, AT.2 as f64 + 0.5];
    r.block(top, "hopper", &[("enabled", "false")]);
    r.s.drop_item(W, egg, [0.0; 3], ItemStack::new(EGG, 5), 1000);
    (0..20).for_each(|_| r.s.tick());
    assert_eq!(r.dropped(), 5);
    r.block(top, "hopper", &[]);
    (0..20).for_each(|_| r.s.tick());
    // some of them are in the furnace already
    assert_eq!((r.dropped(), r.stored(top, 0).1 + r.stored(AT, 0).1), (0, 5));
}

#[test]
fn brewing() {
    let mut r = Rig::new("survival", &[]);
    r.block(AT, "brewing_stand", &[]);
    let mut water = ItemStack::new(POTION, 1);
    water.set_data(component::POTION_CONTENTS, Nbt::Compound(vec![("potion".into(), "minecraft:water".into())]));
    for (i, item) in [(0, water), (3, ItemStack::new(NETHER_WART, 2)), (4, ItemStack::new(BLAZE_POWDER, 1))] {
        containers::set_item(&mut r.s, W, (AT, i), item);
    }
    (0..410).for_each(|_| r.s.tick());
    assert_eq!(prop(r.s.block(W, AT), "has_bottle_0"), Some("true"));
    let potion = containers::item_at(&r.s, W, (AT, 0)).data(component::POTION_CONTENTS);
    assert_eq!(potion.unwrap().str("potion"), Some("minecraft:awkward"));
    assert_eq!((r.stored(AT, 3), r.stored(AT, 4).1), ((NETHER_WART, 1), 0));
}

#[test]
fn shulker_boxes_keep_items_and_ender_chests_are_private() {
    let mut r = Rig::new("creative", &["Ann", "Ben"]);
    r.block(AT, "shulker_box", &[]);
    r.give(0, 36, DIAMOND, 7);
    r.open(0, AT);
    r.click(0, 54, 0, QUICK_MOVE);
    r.close(0);
    let mut item = ItemStack::new(SHULKER_BOX, 1);
    containers::keep_contents(&r.s, W, AT, &mut item);
    r.s.set_block(W, AT, 0);
    assert_eq!(r.dropped(), 0);
    r.block(AT, "shulker_box", &[]);
    containers::placed(&mut r.s, W, AT, &item);
    assert_eq!(r.stored(AT, 0), (DIAMOND, 7));

    r.block(AT, "ender_chest", &[]);
    r.give(0, 36, EGG, 3);
    r.open(0, AT);
    r.open(1, AT);
    r.click(0, 54, 0, QUICK_MOVE);
    assert_eq!((r.clients[0].sees(0), r.clients[1].sees(0).1), ((EGG, 3), 0));
    assert_eq!(r.s.players[&r.id(0)].ender_chest[0].count, 3);
}

#[test]
fn custom_menus_are_read_only() {
    let mut r = Rig::new("creative", &["Ann"]);
    let id = r.id(0);
    r.give(0, 36, STONE, 3);
    containers::open_custom(&mut r.s, id, Text::plain("Shop"), 2, vec![ItemStack::new(DIAMOND, 1)], 42);
    r.settle();
    assert_eq!((r.clients[0].ty, r.clients[0].slots.len()), (menu::GENERIC_9X2 as i32, 54));
    assert_eq!(containers::custom_menu(&r.s, id), Some(42));
    for (button, input) in [(0, 0), (1, 0), (0, 1), (0, 2), (2, 3), (1, 4), (0, 6)] {
        r.click(0, 0, button, input);
        r.click(0, 45, button, input);
    }
    assert_eq!((r.clients[0].sees(0), r.clients[0].cursor.count, r.inv(0)[36].count), ((DIAMOND, 1), 0, 3));
    containers::set_custom_slot(&mut r.s, id, 17, ItemStack::new(EGG, 2));
    r.settle();
    assert_eq!(r.clients[0].sees(17), (EGG, 2));
    r.close(0);
    assert_eq!(r.inv(0).iter().map(|i| i.count).sum::<i32>(), 3);
}

/// Every window opens, shrugs off buttons it doesn't know, and closes without losing anything.
#[test]
fn every_window_survives_nonsense() {
    let mut r = Rig::new("survival", &["Ann"]);
    let names = "trapped_chest copper_chest dispenser dropper blast_furnace smoker anvil grindstone stonecutter smithing_table \
                 enchanting_table loom cartography_table crafter hopper";
    for name in names.split_whitespace() {
        r.block(AT, name, &[]);
        r.give(0, 36, COBBLESTONE, 40);
        r.open(0, AT);
        assert_ne!(r.clients[0].window, 0, "{name}");
        let hotbar = if name == "crafter" { 36 } else { r.clients[0].slots.len() as i16 - 9 };
        r.click(0, hotbar, 0, PICKUP);
        assert_eq!(r.clients[0].cursor.count, 40, "{name}");
        r.click(0, 0, 0, PICKUP);
        let c = &mut r.clients[0];
        for n in [-1, 0, 5, 1000] {
            c.bot.send(Packet::new(c2s::CONTAINER_BUTTON_CLICK).varint(c.window).varint(n));
        }
        c.bot.send(Packet::new(c2s::RENAME_ITEM).string(&"x".repeat(60)));
        c.bot.send(Packet::new(c2s::PLACE_RECIPE).varint(c.window).varint(3).bool(true));
        c.bot.send(Packet::new(c2s::CONTAINER_SLOT_STATE_CHANGED).varint(8).varint(c.window).bool(false));
        r.settle();
        r.close(0);
        r.s.set_block(W, AT, 0);
        let held: i32 = r.inv(0).iter().map(|i| i.count).sum();
        assert_eq!(held + r.dropped(), 40, "{name}");
        let id = r.id(0);
        r.s.players.get_mut(&id).unwrap().inventory.slots.fill(ItemStack::EMPTY);
        r.s.world_mut(W).entities.clear();
    }
}

/// Two players click wildly in one window until its block goes away. Nothing may be lost or doubled.
#[test]
fn nothing_is_lost_when_blocks_break() {
    let mut r = Rig::new("survival", &["Ann", "Ben"]);
    let ids = [DIRT, EGG, MUSIC_DISC_13, ENDER_PEARL];
    let left = (AT.0 + 1, AT.1, AT.2);
    let everything = |r: &Rig| {
        ids.map(|id| {
            let mut n = 0;
            let mut add = |i: &ItemStack| n += if i.id == id { i.count } else { 0 };
            for p in r.s.players.values() {
                p.inventory.slots.iter().chain([&p.inventory.cursor]).for_each(&mut add);
                p.menu.iter().flat_map(|m| m.loose()).for_each(&mut add);
            }
            let w = r.s.world(W);
            [AT, left].iter().flat_map(|p| w.chunk_at(*p)?.block_entities.get(p)).flat_map(|b| &b.items).for_each(&mut add);
            for e in w.entities.values().filter(|e| !e.removed) {
                if let gourd_server::entity::Kind::Item(i) = &e.kind {
                    add(&i.item);
                }
            }
            n
        })
    };
    let names = "chest double trapped_chest copper_chest barrel hopper dispenser dropper furnace smoker blast_furnace brewing_stand crafting_table \
                 anvil grindstone stonecutter smithing_table enchanting_table loom cartography_table crafter beacon";
    let mut dice = rand::rngs::StdRng::seed_from_u64(7);
    for (round, name) in names.split_whitespace().enumerate() {
        r.s.world_mut(W).entities.clear();
        if name == "double" {
            r.block(AT, "chest", &[("facing", "north"), ("type", "left")]);
            r.block(left, "chest", &[("facing", "north"), ("type", "right")]);
        } else {
            r.block(AT, name, &[]);
        }
        for i in 0..2 {
            let p = r.id(i);
            for slot in 0..46 {
                let n = if (9..45).contains(&slot) { [60, 9, 1, 15, 0][slot % 5] } else { 0 };
                r.s.set_slot(p, slot, if n > 0 { ItemStack::new(ids[slot % 5 % 4], n) } else { ItemStack::EMPTY });
            }
            r.open(i, AT);
            assert_ne!(r.clients[i].window, 0, "{name}");
        }
        let before = everything(&r);
        for step in 0..8 {
            for i in 0..2 {
                let c = &mut r.clients[i];
                for _ in 0..8 {
                    let slot = if dice.random_bool(0.1) { -999 } else { dice.random_range(-1..c.slots.len() as i16 + 1) };
                    let k = Packet::new(c2s::CONTAINER_CLICK).varint(c.window).varint(c.state).i16(slot);
                    c.bot.send(k.u8(dice.random_range(0..10)).varint(dice.random_range(0..7)).varint(0).bool(false));
                }
            }
            if step == 5 {
                // in the middle of their clicks
                r.s.tick();
                r.s.set_block(W, AT, if round % 2 == 0 { 0 } else { gourd_data::state::STONE });
            }
            r.settle();
            assert_eq!(everything(&r), before, "{name}, step {step}");
        }
        assert!(r.s.players.values().all(|p| p.menu.is_none()), "{name}");
        r.s.set_block(W, AT, 0);
        r.s.set_block(W, left, 0);
    }
}

#[test]
fn loot_is_rolled_once() {
    let mut r = Rig::new("survival", &["Ann", "Ben"]);
    let loot = |r: &mut Rig| {
        r.block(AT, "chest", &[]);
        let c = containers::block_entity(&mut r.s, W, AT).unwrap();
        c.nbt.set("LootTable", "minecraft:chests/simple_dungeon");
        c.nbt.set("LootTableSeed", 5i64);
    };
    loot(&mut r);
    let count = |r: &Rig| (0..27).map(|i| r.stored(AT, i).1).sum::<i32>();
    let open = |r: &mut Rig, i: usize| {
        let p = r.id(i);
        containers::open_block(&mut r.s, p, W, AT);
    };
    open(&mut r, 0);
    let first = count(&r);
    assert!(first > 0);
    open(&mut r, 1);
    assert_eq!(count(&r), first);
    r.s.set_block(W, AT, 0);
    assert_eq!(r.dropped(), first);
    // nobody opened this one
    r.s.world_mut(W).entities.clear();
    loot(&mut r);
    r.s.set_block(W, AT, 0);
    assert!(r.dropped() > 0);
}

#[test]
fn furnaces_give_back_their_experience() {
    let mut r = Rig::new("survival", &[]);
    r.block(AT, "furnace", &[]);
    let used = Nbt::Compound(vec![("minecraft:iron_ingot_from_smelting_raw_iron".into(), Nbt::Int(10))]);
    containers::block_entity(&mut r.s, W, AT).unwrap().nbt.set("RecipesUsed", used);
    r.s.set_block(W, AT, 0);
    let orbs =
        r.s.world(W).entities.values().filter_map(|e| if let gourd_server::entity::Kind::Xp { value, .. } = e.kind { Some(value) } else { None });
    assert_eq!(orbs.sum::<i32>(), 7);
}

/// Whoever dies of a drink must not drop it again.
#[test]
fn deadly_drinks_are_used_up() {
    let mut r = Rig::new("survival", &["Ann"]);
    let id = r.id(0);
    let mut drink = ItemStack::new(POTION, 1);
    drink.set_data(component::POTION_CONTENTS, Nbt::Compound(vec![("potion".into(), "minecraft:strong_harming".into())]));
    r.s.set_slot(id, 36, drink);
    r.s.players.get_mut(&id).unwrap().vitals.health = 2.0;
    r.clients[0].bot.use_item();
    std::thread::sleep(Duration::from_millis(50));
    (0..60).for_each(|_| r.s.tick());
    assert!(r.s.players[&id].dead);
    let left: Vec<_> =
        r.s.world(W)
            .entities
            .values()
            .filter_map(|e| if let gourd_server::entity::Kind::Item(i) = &e.kind { Some(i.item.id) } else { None })
            .collect();
    assert_eq!(left, [GLASS_BOTTLE]);
}
