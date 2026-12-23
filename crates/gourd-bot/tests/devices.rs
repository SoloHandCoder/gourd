//! Beacons, jukeboxes, crafters and other blocks that act by themselves. The tests tick the server, so time runs as fast as it can.
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{State, block_by_name, component, effect, item::*, menu, prop, prop_on, with};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, compound};
use gourd_server::components::ItemExt;
use gourd_server::entity::Kind;
use gourd_server::{Server, containers, devices};
use gourd_world::{BlockPos, Dim};
use std::time::{Duration, Instant};

const W: Dim = Dim::Overworld;
const AT: BlockPos = (2, -60, 2);

struct Rig {
    s: Server,
    bot: Bot,
    log: Vec<(i32, Vec<u8>)>,
}
impl Rig {
    fn new(gamemode: &str) -> Rig {
        let mut c = TestServer::config();
        c.gamemode = gamemode.into();
        let mut s = Server::start(c).unwrap();
        let addr = s.addr;
        let t = std::thread::spawn(move || Bot::join(addr, "Tester").unwrap());
        while !t.is_finished() {
            s.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut r = Rig { s, bot: t.join().unwrap(), log: vec![] };
        r.settle();
        r
    }
    fn id(&self) -> i32 {
        self.bot.entity_id
    }
    /// Lets packets reach the server and the answers come back.
    fn settle(&mut self) {
        for _ in 0..2 {
            self.bot.send(Packet::new(c2s::PING_REQUEST).i64(0));
            let end = Instant::now() + Duration::from_secs(5);
            let mut ponged = false;
            while !ponged {
                assert!(Instant::now() < end, "no answer");
                self.s.tick();
                self.bot.idle(5).unwrap();
                for (id, d) in std::mem::take(&mut self.bot.log) {
                    ponged |= id == s2c::PONG_RESPONSE;
                    self.log.push((id, d.to_vec()));
                }
            }
        }
    }
    fn ticks(&mut self, n: usize) {
        (0..n).for_each(|_| self.s.tick());
    }
    fn set(&mut self, p: BlockPos, name: &str, props: &[(&str, &str)]) {
        let st = props.iter().fold(block_by_name(name).unwrap().default, |s, (k, v)| with(s, k, v));
        self.s.set_block(W, p, st);
    }
    fn at(&self, p: BlockPos) -> State {
        self.s.block(W, p)
    }
    fn hold(&mut self, item: ItemStack) {
        let id = self.id();
        self.s.set_slot(id, 36, item);
        self.settle();
    }
    fn held(&self) -> &ItemStack {
        &self.s.players[&self.id()].inventory.slots[36]
    }
    fn click(&mut self, p: BlockPos, face: i32) {
        self.bot.click_block(p, face);
        self.settle();
    }
    fn stored(&self, p: BlockPos, i: usize) -> (u16, i32) {
        let s = containers::item_at(&self.s, W, (p, i));
        (s.id, s.count)
    }
    fn nbt(&self, p: BlockPos, key: &str) -> Option<Nbt> {
        devices::entity(&self.s, W, p)?.nbt.get(key).cloned()
    }
    fn drops(&self) -> Vec<ItemStack> {
        let all = self.s.world(W).entities.values().filter(|e| !e.removed);
        all.filter_map(|e| if let Kind::Item(i) = &e.kind { Some(i.item.clone()) } else { None }).collect()
    }
    /// Level events since the last look: (event, data).
    fn events(&mut self) -> Vec<(i32, i32)> {
        self.settle();
        let all = std::mem::take(&mut self.log).into_iter().filter(|p| p.0 == s2c::LEVEL_EVENT);
        all.map(|(_, d)| {
            let mut r = Reader::new(&d);
            let event = r.i32().unwrap();
            r.pos().unwrap();
            (event, r.i32().unwrap())
        })
        .collect()
    }
}

#[test]
fn beacon() {
    let mut r = Rig::new("survival");
    for x in -1..=1 {
        for z in -1..=1 {
            r.set((AT.0 + x, AT.1, AT.2 + z), "iron_block", &[]);
        }
    }
    let p = (AT.0, AT.1 + 1, AT.2);
    r.set(p, "beacon", &[]);
    r.ticks(81);
    assert_eq!(r.nbt(p, "Levels"), Some(Nbt::Int(1)));
    r.hold(ItemStack::new(IRON_INGOT, 1));
    r.log.clear();
    r.click(p, 1);
    let (_, d) = r.log.iter().find(|p| p.0 == s2c::OPEN_SCREEN).expect("beacon window");
    let mut k = Reader::new(d);
    let window = k.varint().unwrap();
    assert_eq!(k.varint().unwrap(), menu::BEACON as i32);
    // shift click: the ingot goes into the payment slot
    let slot = 1 + 27;
    r.bot.send(Packet::new(c2s::CONTAINER_CLICK).varint(window).varint(0).i16(slot).u8(0).varint(1).varint(0).bool(false));
    r.settle();
    assert!(r.held().is_empty());
    // jump boost needs two levels
    let choose = |e: u16| Packet::new(c2s::SET_BEACON).bool(true).varint(e as i32).bool(false);
    r.bot.send(choose(effect::JUMP_BOOST));
    r.settle();
    assert_eq!(r.nbt(p, "primary_effect"), None);
    r.bot.send(choose(effect::HASTE));
    r.settle();
    assert_eq!(r.nbt(p, "primary_effect"), Some("minecraft:haste".into()));
    r.bot.send(Packet::new(c2s::CONTAINER_CLOSE).varint(window));
    r.settle();
    assert!(r.drops().is_empty() && r.held().is_empty(), "the ingot is used up");
    r.ticks(80);
    assert!(gourd_server::effects::has(&r.s.players[&r.id()].body, effect::HASTE));
    // a solid block in the way turns it off
    r.set((p.0, p.1 + 3, p.2), "stone", &[]);
    r.ticks(80);
    assert_eq!(r.nbt(p, "Levels"), Some(Nbt::Int(0)));
}

#[test]
fn jukebox() {
    let mut r = Rig::new("survival");
    r.set(AT, "jukebox", &[]);
    r.set((3, -60, 2), "redstone_lamp", &[]);
    r.hold(ItemStack::new(MUSIC_DISC_11, 1));
    r.events();
    r.click(AT, 1);
    let song = gourd_data::id_of("jukebox_song", "11").unwrap() as i32;
    assert!(r.events().contains(&(1010, song)));
    assert!(r.held().is_empty() && prop_on(r.at(AT), "has_record"));
    assert!(prop_on(r.at((3, -60, 2)), "lit"), "a playing jukebox gives power");
    // "11" lasts 71 seconds, and a second passes before the end counts
    r.ticks(72 * 20);
    assert!(r.nbt(AT, "ticks_since_song_started").is_none());
    r.ticks(5);
    assert!(!prop_on(r.at((3, -60, 2)), "lit"));
    assert!(r.events().contains(&(1011, 0)));
    r.click(AT, 1);
    assert!(!prop_on(r.at(AT), "has_record"));
    assert_eq!(r.drops().len(), 1);
    // hoppers feed it
    r.set((2, -59, 2), "hopper", &[("facing", "down")]);
    containers::slots(&mut r.s, W, (2, -59, 2));
    containers::set_item(&mut r.s, W, ((2, -59, 2), 0), ItemStack::new(DIRT, 1));
    containers::set_item(&mut r.s, W, ((2, -59, 2), 1), ItemStack::new(MUSIC_DISC_CAT, 1));
    r.ticks(10);
    assert_eq!((r.stored(AT, 0), r.stored((2, -59, 2), 0)), ((MUSIC_DISC_CAT, 1), (DIRT, 1)));
    assert!(r.nbt(AT, "ticks_since_song_started").is_some());
}

#[test]
fn jukebox_with_a_chest_on_top() {
    let mut r = Rig::new("survival");
    let chest = (2, -59, 2);
    r.set(AT, "jukebox", &[]);
    r.set(chest, "chest", &[]);
    assert!(prop_on(r.at(AT), "playlist_mode"));
    containers::slots(&mut r.s, W, chest);
    containers::set_item(&mut r.s, W, (chest, 3), ItemStack::new(MUSIC_DISC_11, 1));
    containers::set_item(&mut r.s, W, (chest, 5), ItemStack::new(MUSIC_DISC_CAT, 1));
    r.ticks(2);
    assert_eq!((r.stored(AT, 0).0, r.stored(chest, 3)), (MUSIC_DISC_11, (0, 0)));
    r.ticks(73 * 20);
    assert_eq!((r.stored(AT, 0).0, r.stored(chest, 5).0), (MUSIC_DISC_CAT, MUSIC_DISC_11));
    r.hold(ItemStack::EMPTY);
    r.log.clear();
    r.click(chest, 1);
    let (_, d) = r.log.iter().find(|p| p.0 == s2c::OPEN_SCREEN).expect("window");
    let mut k = Reader::new(d);
    k.varint().unwrap();
    assert_eq!(k.varint().unwrap(), menu::JUKEBOX as i32);
}

#[test]
fn crafter() {
    let mut r = Rig::new("survival");
    r.set(AT, "crafter", &[("orientation", "east_up")]);
    r.set((3, -60, 2), "chest", &[]);
    containers::slots(&mut r.s, W, AT);
    containers::set_item(&mut r.s, W, (AT, 4), ItemStack::new(OAK_LOG, 2));
    r.set((1, -60, 2), "redstone_block", &[]);
    assert!(prop_on(r.at(AT), "triggered"));
    r.ticks(5);
    assert_eq!((r.stored(AT, 4), r.stored((3, -60, 2), 0)), ((OAK_LOG, 1), (OAK_PLANKS, 4)));
    assert!(prop_on(r.at(AT), "crafting"));
    r.ticks(7);
    assert!(!prop_on(r.at(AT), "crafting"));
    assert_eq!(r.stored(AT, 4), (OAK_LOG, 1), "one item per pulse");
    // without a container the result flies out, and an empty crafter only clicks
    r.set((3, -60, 2), "air", &[]);
    for expected in [(1049, 0), (1050, 0)] {
        r.set((1, -60, 2), "air", &[]);
        r.ticks(1);
        r.events();
        r.set((1, -60, 2), "redstone_block", &[]);
        r.ticks(5);
        assert!(r.events().contains(&expected), "{expected:?}");
    }
    assert!(r.drops().iter().any(|i| i.id == OAK_PLANKS));
}

#[test]
fn campfire() {
    let mut r = Rig::new("survival");
    r.set(AT, "campfire", &[]);
    r.hold(ItemStack::new(BEEF, 2));
    r.click(AT, 1);
    assert_eq!((r.stored(AT, 0), r.held().count), ((BEEF, 1), 1));
    assert!(matches!(r.nbt(AT, "CookingTotalTimes"), Some(Nbt::IntArray(a)) if a == [600, 0, 0, 0]));
    r.ticks(601);
    assert!(r.drops().iter().any(|i| i.id == COOKED_BEEF));
    assert_eq!(r.stored(AT, 0).1, 0);
}

#[test]
fn bookshelf_shelf_and_pot() {
    let mut r = Rig::new("survival");
    r.set(AT, "chiseled_bookshelf", &[("facing", "north")]);
    containers::slots(&mut r.s, W, AT);
    // a hopper fills it like a player does
    let rest = containers::insert(&mut r.s, W, AT, 1, ItemStack::new(BOOK, 2));
    assert!(rest.is_empty() && prop_on(r.at(AT), "slot_0_occupied") && prop_on(r.at(AT), "slot_1_occupied"));
    assert_eq!(r.nbt(AT, "last_interacted_slot"), Some(Nbt::Int(1)));
    assert_eq!(containers::insert(&mut r.s, W, AT, 1, ItemStack::new(DIRT, 1)).count, 1);

    // three powered shelves in a row swap the whole hotbar
    for x in 4..=6 {
        r.set((x, -60, 2), "oak_shelf", &[("facing", "north")]);
        r.set((x, -61, 2), "redstone_block", &[]);
    }
    let parts: Vec<_> = (4..=6).map(|x| prop(r.at((x, -60, 2)), "side_chain").unwrap()).collect();
    assert_eq!(parts, ["right", "center", "left"], "seen from the north");
    r.hold(ItemStack::new(STICK, 3));
    r.bot.click_at((5, -60, 2), 2, [0.5, 0.5, 0.0]);
    r.settle();
    assert!(r.held().is_empty());
    assert_eq!(r.stored((6, -60, 2), 0), (STICK, 3), "the first slot is on the left");
    r.set((5, -61, 2), "stone", &[]);
    assert!((4..=6).all(|x| prop(r.at((x, -60, 2)), "side_chain") == Some("unconnected")));

    // pots stack one kind of item and remember their sherds
    let pot = (0, -60, 3);
    let sherds = compound! { "front" => compound! { "id" => "minecraft:heart_pottery_sherd" } };
    let mut i = ItemStack::new(DECORATED_POT, 1);
    i.set_data(component::POT_DECORATIONS, sherds);
    r.hold(i);
    r.click((0, -61, 3), 1);
    assert_eq!(gourd_data::block_of(r.at(pot)).name, "decorated_pot");
    r.hold(ItemStack::new(DIAMOND, 2));
    r.click(pot, 1);
    r.click(pot, 1);
    assert_eq!(r.stored(pot, 0), (DIAMOND, 2));
    r.s.destroy_block(W, pot, true);
    let drops = r.drops();
    let kept = drops.iter().find(|i| i.id == DECORATED_POT).expect("the pot drops").data(component::POT_DECORATIONS).unwrap();
    assert_eq!(ItemStack::from_nbt(kept.get("front").unwrap()).id, HEART_POTTERY_SHERD);
    // smashed with a tool it falls apart
    r.set(pot, "decorated_pot", &[]);
    r.hold(ItemStack::new(IRON_PICKAXE, 1));
    let id = r.id();
    r.s.break_block(id, pot);
    assert_eq!(r.drops().iter().filter(|i| i.id == BRICK).map(|i| i.count).sum::<i32>(), 4);
}

#[test]
fn banners_and_heads_keep_their_data() {
    let mut r = Rig::new("creative");
    let mut banner = ItemStack::new(RED_BANNER, 1);
    banner.set_data(component::BANNER_PATTERNS, vec![compound! { "pattern" => "minecraft:creeper", "color" => "black" }].into());
    r.hold(banner.clone());
    r.click((AT.0, -61, AT.2), 1);
    assert_eq!(r.nbt(AT, "patterns").unwrap().as_list().len(), 1);
    r.s.destroy_block(W, AT, true);
    assert_eq!(r.drops()[0].component(component::BANNER_PATTERNS), banner.component(component::BANNER_PATTERNS));

    let mut head = ItemStack::new(PLAYER_HEAD, 1);
    head.set_data(component::PROFILE, compound! { "name" => "Notch" });
    r.hold(head.clone());
    r.click((AT.0, -61, AT.2), 1);
    assert_eq!(r.nbt(AT, "profile").and_then(|p| p.str("name").map(str::to_owned)).as_deref(), Some("Notch"));
    // the middle mouse button gives the same head again
    r.hold(ItemStack::EMPTY);
    r.bot.send(Packet::new(c2s::PICK_ITEM_FROM_BLOCK).pos(AT).bool(true));
    r.settle();
    assert_eq!(r.held(), &head);
}

#[test]
fn lectern_pages() {
    let mut r = Rig::new("survival");
    r.set(AT, "lectern", &[]);
    r.set((3, -60, 2), "comparator", &[("facing", "west")]);
    let mut book = ItemStack::new(WRITABLE_BOOK, 1);
    let page = |t: &str| compound! { "raw" => t };
    book.set_data(component::WRITABLE_BOOK_CONTENT, compound! { "pages" => vec![page("a"), page("b"), page("c")] });
    r.hold(book);
    r.click(AT, 1);
    r.log.clear();
    r.click(AT, 1);
    let window = Reader::new(&r.log.iter().find(|p| p.0 == s2c::OPEN_SCREEN).expect("window").1).varint().unwrap();
    r.bot.send(Packet::new(c2s::CONTAINER_BUTTON_CLICK).varint(window).varint(2));
    assert!(r.events().contains(&(1043, 0)));
    assert!(!prop_on(r.at(AT), "powered"), "the pulse is short");
    assert_eq!(r.nbt((3, -60, 2), "OutputSignal"), Some(Nbt::Int(8)));
}

#[test]
fn conduit() {
    let mut r = Rig::new("survival");
    let c = (3, -55, 3);
    for x in -2i32..=2 {
        for y in -2i32..=2 {
            for z in -2i32..=2 {
                // one ring around the vertical axis
                let ring = y == 0 && (x.abs() == 2 || z.abs() == 2);
                r.set((c.0 + x, c.1 + y, c.2 + z), if ring { "prismarine" } else { "water" }, &[]);
            }
        }
    }
    r.set(c, "conduit", &[("waterlogged", "true")]);
    let id = r.id();
    r.s.teleport(id, [c.0 as f64 + 0.5, c.1 as f64 + 1.0, c.2 as f64 + 0.5], 0.0, 0.0);
    r.ticks(41);
    assert!(gourd_server::effects::has(&r.s.players[&id].body, effect::CONDUIT_POWER));
}

#[test]
fn books_and_horns() {
    let mut r = Rig::new("survival");
    r.hold(ItemStack::new(WRITABLE_BOOK, 1));
    let edit =
        |title: Option<&str>| Packet::new(c2s::EDIT_BOOK).varint(0).list(["one", "two"].iter(), |p, t| p.string(t)).option(title, |p, t| p.string(t));
    r.bot.send(edit(None));
    r.settle();
    assert_eq!(r.held().data(component::WRITABLE_BOOK_CONTENT).unwrap().get("pages").unwrap().as_list().len(), 2);
    r.bot.send(edit(Some("Tale")));
    r.settle();
    let content = r.held().data(component::WRITTEN_BOOK_CONTENT).unwrap();
    assert_eq!((r.held().id, content.str("author")), (WRITTEN_BOOK, Some("Tester")));
    r.log.clear();
    r.bot.use_item();
    r.settle();
    assert!(r.log.iter().any(|p| p.0 == s2c::OPEN_BOOK));

    r.hold(ItemStack::new(GOAT_HORN, 1));
    r.bot.use_item();
    r.settle();
    assert!(r.log.iter().any(|p| p.0 == s2c::COOLDOWN));
    r.ticks(141);
    assert!(r.s.players[&r.id()].vitals.using.is_none());

    // a compass follows a lodestone until that is gone
    r.set(AT, "lodestone", &[]);
    r.hold(ItemStack::new(COMPASS, 1));
    r.click(AT, 1);
    let target = |r: &Rig| r.held().data(component::LODESTONE_TRACKER).unwrap().get("target").cloned();
    assert_eq!(target(&r).unwrap().get("pos"), Some(&vec![AT.0, AT.1, AT.2].into()));
    r.set(AT, "stone", &[]);
    r.ticks(20);
    assert_eq!(target(&r), None);

    let mut bundle = ItemStack::new(BUNDLE, 1);
    bundle.set_data(component::BUNDLE_CONTENTS, vec![compound! { "id" => "minecraft:dirt", "count" => 5 }].into());
    r.hold(bundle);
    r.bot.use_item();
    r.settle();
    assert!(r.drops().iter().any(|i| (i.id, i.count) == (DIRT, 5)));
}

#[test]
fn brushing() {
    let mut r = Rig::new("survival");
    r.set(AT, "suspicious_sand", &[]);
    let table = compound! { "id" => "minecraft:brushable_block", "x" => AT.0, "y" => AT.1, "z" => AT.2, "LootTable" => "minecraft:archaeology/desert_pyramid" };
    let be = gourd_world::BlockEntity::from_nbt(table).unwrap().1;
    r.s.world_mut(W).chunk_at_mut(AT).unwrap().block_entities.insert(AT, be);
    r.hold(ItemStack::new(BRUSH, 1));
    let id = r.id();
    r.s.teleport(id, [2.5, -60.0, 4.5], 180.0, 35.0);
    r.settle();
    r.click(AT, 3);
    r.ticks(50);
    assert_eq!(prop(r.at(AT), "dusted"), Some("2"));
    assert!(r.nbt(AT, "item").is_some());
    r.ticks(60);
    assert_eq!(gourd_data::block_of(r.at(AT)).name, "sand");
    assert_eq!(r.held().damage(), 1);
    let found = r.s.players[&r.id()].inventory.slots.iter().filter(|i| !i.is_empty()).count() - 1 + r.drops().len();
    assert_eq!(found, 1, "on the ground or already picked up");
}
