//! Beacons, jukeboxes, crafters and other blocks that act by themselves. The tests tick the server, so time runs as fast as it can.
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{State, block_by_name, component, effect, entity, item::*, menu, prop, prop_on, with};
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
    /// Entities of a kind.
    fn all(&self, kind: u16) -> Vec<i32> {
        let mut v: Vec<i32> = self.s.world(W).entities.values().filter(|e| !e.removed && e.body.kind == kind).map(|e| e.body.id).collect();
        v.sort();
        v
    }
    fn use_on(&mut self, entity: i32, height: f64) {
        self.bot.send(Packet::new(c2s::INTERACT).varint(entity).varint(0).lp_vec3([0.0, height, 0.0]).bool(false));
        self.settle();
    }
    fn attack(&mut self, entity: i32) {
        self.bot.send(Packet::new(c2s::ATTACK).varint(entity));
        self.settle();
    }
    fn shown(&self, frame: i32) -> (u16, u8) {
        let Kind::Hanging(h) = &self.s.world(W).entities[&frame].kind else { panic!("no frame") };
        (h.item.id, h.rotation)
    }
    /// Writes the entities to vanilla data and reads them back.
    fn reload(&mut self) {
        let list = self.s.unload_entities(W, (0, 0));
        self.s.load_entities(W, (0, 0), list);
        self.settle();
    }
    fn drops(&self) -> Vec<ItemStack> {
        let all = self.s.world(W).entities.values().filter(|e| !e.removed);
        all.filter_map(|e| if let Kind::Item(i) = &e.kind { Some(i.item.clone()) } else { None }).collect()
    }
    fn done(&self, advancement: &str) -> bool {
        self.s.players[&self.id()].progress.is_done(gourd_server::progress::TREE.find(advancement).unwrap())
    }
    /// Did it drop? The player may have picked it up already.
    fn got(&self, item: u16) -> bool {
        self.drops().iter().chain(&self.s.players[&self.id()].inventory.slots).any(|i| i.id == item)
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
    assert!(r.done("nether/create_beacon") && !r.done("nether/create_full_beacon"));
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
    // or it may be picked up into the empty hand below
    r.s.world_mut(W).entities.clear();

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

#[test]
fn item_frames() {
    let mut r = Rig::new("survival");
    r.set(AT, "stone", &[]);
    r.hold(ItemStack::new(ITEM_FRAME, 2));
    r.click(AT, 2);
    r.click(AT, 2);
    assert_eq!(r.held().count, 1, "only one fits");
    let frame = r.all(entity::ITEM_FRAME)[0];
    let spawn = r.log.iter().find(|p| p.0 == s2c::ADD_ENTITY && Reader::new(&p.1).varint().unwrap() == frame).unwrap();
    let mut k = Reader::new(&spawn.1);
    let _ = (k.varint(), k.u64(), k.u64(), k.varint());
    assert_eq!([k.f64().unwrap(), k.f64().unwrap(), k.f64().unwrap()], [2.0, -60.0, 1.0]);
    // a comparator behind the block sees how far the item is turned
    r.set((2, -60, 3), "comparator", &[("facing", "north")]);
    r.hold(ItemStack::new(DIAMOND, 3));
    r.use_on(frame, 0.3);
    assert_eq!((r.shown(frame), r.held().count), ((DIAMOND, 0), 2));
    r.use_on(frame, 0.3);
    r.use_on(frame, 0.3);
    r.ticks(5);
    assert_eq!((r.shown(frame), r.nbt((2, -60, 3), "OutputSignal")), ((DIAMOND, 2), Some(Nbt::Int(3))));
    r.reload();
    let frame = r.all(entity::ITEM_FRAME)[0];
    assert_eq!(r.shown(frame), (DIAMOND, 2));
    r.attack(frame);
    assert_eq!((r.shown(frame).0, r.drops().len()), (0, 1));
    // without its block it falls off
    r.set(AT, "air", &[]);
    r.ticks(101);
    assert!(r.all(entity::ITEM_FRAME).is_empty());
    assert!(r.got(ITEM_FRAME));
}

#[test]
fn paintings() {
    let mut r = Rig::new("survival");
    for x in 1..=2 {
        for y in -60..=-59 {
            r.set((x, y, 3), "stone", &[]);
        }
    }
    r.hold(ItemStack::new(PAINTING, 1));
    r.click((1, -60, 3), 2);
    let painting = r.all(entity::PAINTING)[0];
    let area = r.s.body(painting).unwrap().block.unwrap().1;
    assert!(area.min[0] >= 1.0 && area.max[0] <= 3.0 && area.min[1] >= -60.0 && area.max[1] <= -58.0, "{area:?}");
    r.reload();
    let painting = r.all(entity::PAINTING)[0];
    assert_eq!(r.s.body(painting).unwrap().block.unwrap().1, area);
    r.attack(painting);
    assert!(r.all(entity::PAINTING).is_empty());
    assert!(r.got(PAINTING));
}

#[test]
fn armor_stand() {
    let mut r = Rig::new("survival");
    r.hold(ItemStack::new(ARMOR_STAND, 1));
    r.click((2, -61, 2), 1);
    let stand = r.all(entity::ARMOR_STAND)[0];
    assert!(r.held().is_empty());
    r.hold(ItemStack::new(DIAMOND_HELMET, 1));
    r.use_on(stand, 1.0);
    assert_eq!(r.s.body(stand).unwrap().equipment[5].id, DIAMOND_HELMET);
    assert!(r.held().is_empty());
    r.use_on(stand, 1.7);
    assert_eq!(r.held().id, DIAMOND_HELMET);
    r.use_on(stand, 1.0);
    r.ticks(40);
    r.reload();
    let stand = r.all(entity::ARMOR_STAND)[0];
    assert_eq!(r.s.body(stand).unwrap().equipment[5].id, DIAMOND_HELMET);
    // two quick hits
    r.attack(stand);
    assert_eq!(r.all(entity::ARMOR_STAND).len(), 1);
    r.ticks(10);
    r.bot.send(Packet::new(c2s::ATTACK).varint(stand));
    r.attack(stand);
    assert!(r.all(entity::ARMOR_STAND).is_empty());
    let mut dropped: Vec<u16> = r.drops().iter().map(|i| i.id).collect();
    dropped.sort();
    let mut expected = [ARMOR_STAND, DIAMOND_HELMET];
    expected.sort();
    assert_eq!(dropped, expected);
}

#[test]
fn leads() {
    let mut r = Rig::new("survival");
    let me = r.id();
    let cow = gourd_server::mobs::spawn_mob(&mut r.s, W, [3.5, -60.0, 1.5], entity::COW).unwrap();
    r.settle();
    r.hold(ItemStack::new(LEAD, 1));
    r.use_on(cow, 0.5);
    let holder = |r: &Rig, id: i32| r.s.body(id).and_then(|b| b.leash).map(|l| l.holder);
    assert_eq!((holder(&r, cow), r.held().count), (Some(me), 0));
    let link = [cow.to_be_bytes(), me.to_be_bytes()].concat();
    assert!(r.log.iter().any(|p| p.0 == s2c::SET_ENTITY_LINK && p.1 == link));
    r.set(AT, "oak_fence", &[]);
    r.click(AT, 1);
    let knot = r.all(entity::LEASH_KNOT)[0];
    assert_eq!(holder(&r, cow), Some(knot));
    // the knot isn't saved, but comes back
    r.reload();
    r.ticks(3);
    let (cow, knot) = (r.all(entity::COW)[0], r.all(entity::LEASH_KNOT)[0]);
    assert_eq!(holder(&r, cow), Some(knot));
    // the animal can't leave
    r.s.body_mut(cow).unwrap().pos = [2.5, -60.0, 11.5];
    r.ticks(60);
    assert!(holder(&r, cow).is_some() && r.s.body(cow).unwrap().pos[2] < 10.5);
    r.set(AT, "air", &[]);
    r.ticks(102);
    assert!(holder(&r, cow).is_none() && r.all(entity::LEASH_KNOT).is_empty());
    assert!(r.got(LEAD));
}

#[test]
fn sculk_sensors() {
    let mut r = Rig::new("survival");
    let at = (6, -60, 2);
    r.set(at, "sculk_sensor", &[]);
    r.set((7, -60, 2), "redstone_lamp", &[]);
    r.set((6, -60, 3), "comparator", &[("facing", "north")]);
    r.ticks(5);
    let phase = |r: &Rig| prop(r.at(at), "sculk_sensor_phase").unwrap().to_owned();
    assert_eq!(phase(&r), "inactive");
    r.hold(ItemStack::new(STONE, 2));
    r.click((2, -61, 2), 1);
    r.ticks(8);
    assert_eq!((phase(&r).as_str(), r.nbt(at, "last_vibration_frequency")), ("active", Some(Nbt::Int(13))));
    assert!(prop_on(r.at((7, -60, 2)), "lit"));
    assert_eq!(r.nbt((6, -60, 3), "OutputSignal"), Some(Nbt::Int(13)));
    r.ticks(45);
    assert_eq!(phase(&r), "inactive");
    assert!(!prop_on(r.at((7, -60, 2)), "lit"));
    // wool in between swallows it
    for y in -60..=-57 {
        for z in -3..=7 {
            r.set((4, y, z), "white_wool", &[]);
        }
    }
    r.ticks(60);
    r.click((2, -60, 2), 1);
    r.ticks(8);
    assert_eq!(phase(&r), "inactive");
}

#[test]
fn sculk_shrieker() {
    let mut r = Rig::new("survival");
    let me = r.id();
    r.set(AT, "sculk_shrieker", &[("can_summon", "true")]);
    r.set((3, -60, 2), "sculk_sensor", &[]);
    r.set((2, -60, 4), "stone", &[]);
    let wake = |r: &mut Rig| {
        r.ticks(230);
        r.hold(ItemStack::new(FLINT_AND_STEEL, 1));
        r.hold(ItemStack::new(STONE, 1));
        r.click((2, -60, 4), 1);
        r.set((2, -59, 4), "air", &[]);
        r.ticks(10);
    };
    wake(&mut r);
    assert!(prop_on(r.at(AT), "shrieking"));
    assert_eq!(r.s.players[&me].warnings.level, 1);
    r.ticks(95);
    assert!(!prop_on(r.at(AT), "shrieking"));
    assert!(gourd_server::effects::has(&r.s.players[&me].body, effect::DARKNESS));
    for _ in 0..3 {
        wake(&mut r);
    }
    assert_eq!(r.s.players[&me].warnings.level, 4);
    r.ticks(95);
    assert_eq!(r.all(entity::WARDEN).len(), 1);
}

#[test]
fn sculk_spreads() {
    let mut r = Rig::new("creative");
    let me = r.id();
    r.set(AT, "sculk_catalyst", &[]);
    let cow = gourd_server::mobs::spawn_mob(&mut r.s, W, [4.5, -60.0, 2.5], entity::COW).unwrap();
    r.s.mob_mut(cow).unwrap().max = 1000.0;
    gourd_server::survival::hurt(&mut r.s, cow, 5000.0, gourd_server::survival::Cause::by(gourd_data::damage_type::PLAYER_ATTACK, me));
    assert!(prop_on(r.at(AT), "bloom"));
    assert!(r.all(entity::EXPERIENCE_ORB).is_empty());
    assert!(devices::sculk::feed(&mut r.s, W, [4.5, -60.0, 2.5], 300));
    r.ticks(1);
    assert!(!r.nbt(AT, "cursors").unwrap().as_list().is_empty());
    r.ticks(400);
    let near = |r: &Rig, name| {
        let all = (-4..=12).flat_map(|x| (-6..=10).flat_map(move |z| (-62..=-59).map(move |y| (x, y, z))));
        all.filter(|p| gourd_data::block_of(r.at(*p)).name == name).count()
    };
    assert!(near(&r, "sculk") >= 3, "{} sculk, {} veins", near(&r, "sculk"), near(&r, "sculk_vein"));
    assert!(!prop_on(r.at(AT), "bloom"));
}

#[test]
fn projectiles_hit_blocks() {
    let mut r = Rig::new("survival");
    r.set(AT, "decorated_pot", &[]);
    r.set((4, -60, 2), "campfire", &[("lit", "false")]);
    for (x, flame) in [(2.5, false), (4.5, true)] {
        let arrow = gourd_server::combat::shoot(&mut r.s, None, entity::ARROW, W, [x, -58.0, 2.5], [0.0, -1.0, 0.0], 2.0).unwrap();
        if let Kind::Projectile(p) = &mut r.s.entity_mut(arrow).unwrap().kind {
            p.flame = flame;
        }
    }
    r.ticks(10);
    assert!(prop_on(r.at((4, -60, 2)), "lit"));
    assert_eq!(r.at(AT), 0);
    assert_eq!(r.drops().iter().filter(|i| i.id == BRICK).map(|i| i.count).sum::<i32>(), 4);
}

#[test]
fn trial_spawners() {
    let mut r = Rig::new("survival");
    let me = r.id();
    r.set(AT, "trial_spawner", &[]);
    devices::trial::set_mob(&mut r.s, W, AT, entity::COW);
    let state = |r: &Rig| prop(r.at(AT), "trial_spawner_state").unwrap().to_owned();
    let mut killed = 0;
    for _ in 0..4000 {
        r.ticks(1);
        for cow in r.all(entity::COW) {
            if r.s.mob(cow).unwrap().health > 0.0 {
                killed += 1;
                gourd_server::survival::hurt(&mut r.s, cow, 5000.0, gourd_server::survival::Cause::new(gourd_data::damage_type::GENERIC));
            }
        }
        if state(&r) == "cooldown" {
            break;
        }
    }
    assert_eq!((state(&r).as_str(), killed), ("cooldown", 6));
    let prizes = |r: &Rig| r.drops().iter().filter(|i| !matches!(i.id, BEEF | LEATHER)).count();
    let got = prizes(&r) + r.s.players[&me].inventory.slots.iter().filter(|i| !matches!(i.id, BEEF | LEATHER) && !i.is_empty()).count();
    assert!(got > 0, "{:?}", r.drops());
    // an omen starts a harder fight even now
    gourd_server::survival::add_effect(&mut r.s, me, effect::BAD_OMEN, 0, 1000);
    r.ticks(21);
    assert!(prop_on(r.at(AT), "ominous") && gourd_server::effects::has(&r.s.players[&me].body, effect::TRIAL_OMEN));
    // things fall from above all the time
    let mut hung = false;
    for _ in 0..600 {
        r.ticks(1);
        hung |= !r.all(entity::OMINOUS_ITEM_SPAWNER).is_empty();
    }
    assert!(hung);
    assert_eq!((state(&r).as_str(), r.all(entity::COW).len()), ("active", 2));
}

#[test]
fn vaults() {
    let mut r = Rig::new("survival");
    r.set(AT, "vault", &[]);
    r.ticks(25);
    assert_eq!(prop(r.at(AT), "vault_state"), Some("active"));
    r.hold(ItemStack::new(TRIAL_KEY, 2));
    r.click(AT, 2);
    assert_eq!((prop(r.at(AT), "vault_state"), r.held().count), (Some("unlocking"), 1));
    r.ticks(600);
    assert!(!r.drops().is_empty() || r.s.players[&r.id()].inventory.slots.iter().filter(|i| !i.is_empty()).count() > 1);
    // once per player
    r.click(AT, 2);
    assert_eq!((prop(r.at(AT), "vault_state"), r.held().count), (Some("inactive"), 1));
}

#[test]
fn bees() {
    let mut r = Rig::new("survival");
    r.s.day_time = 1000;
    let hive = (6, -58, 6);
    r.set(hive, "beehive", &[]);
    r.set((9, -60, 6), "poppy", &[]);
    let bee = gourd_server::mobs::spawn_mob(&mut r.s, W, [7.5, -59.0, 4.5], entity::BEE).unwrap();
    r.s.mob_mut(bee).unwrap().age = 0;
    let inside = |r: &Rig| r.nbt(hive, "bees").map_or(0, |l| l.as_list().len());
    let ran = (0..3000).take_while(|_| {
        r.ticks(1);
        inside(&r) == 0
    });
    let ran = ran.count();
    let left: Vec<_> = r.all(entity::BEE).iter().map(|b| (r.s.body(*b).unwrap().pos, r.s.body(*b).unwrap().nbt.clone())).collect();
    assert!(ran < 3000 && left.is_empty(), "the bee never came home: {left:?}");
    let stored = r.nbt(hive, "bees").unwrap().as_list()[0].clone();
    assert_eq!(stored.get("entity_data").unwrap().i64("HasNectar"), Some(1));
    r.s.day_time = 1000;
    r.ticks(2460);
    // one time in a hundred it is two
    assert!(matches!(prop(r.at(hive), "honey_level"), Some("1" | "2")));
    assert_eq!(r.all(entity::BEE).len(), 1);
    // taking honey without smoke makes them angry
    r.set(hive, "beehive", &[("honey_level", "5")]);
    let bee = compound! { "entity_data" => compound! { "id" => "minecraft:bee" }, "ticks_in_hive" => 0, "min_ticks_in_hive" => 600 };
    devices::entity_mut(&mut r.s, W, hive).unwrap().nbt.set("bees", vec![bee]);
    let id = r.id();
    r.s.teleport(id, [6.5, -60.0, 4.5], 0.0, 0.0);
    r.settle();
    r.hold(ItemStack::new(SHEARS, 1));
    r.click(hive, 2);
    assert_eq!(inside(&r), 0);
    assert!(r.all(entity::BEE).iter().any(|b| r.s.mob(*b).unwrap().target == Some(id)));
}

#[test]
fn golems_and_statues() {
    let mut r = Rig::new("survival");
    for (p, b) in [((2, -60, 2), "iron_block"), ((2, -59, 2), "iron_block"), ((1, -59, 2), "iron_block"), ((3, -59, 2), "iron_block")] {
        r.set(p, b, &[]);
    }
    r.set((2, -58, 2), "carved_pumpkin", &[]);
    assert_eq!((r.all(entity::IRON_GOLEM).len(), r.at((2, -60, 2)), r.at((3, -59, 2))), (1, 0, 0));
    assert!(r.done("adventure/summon_iron_golem"));
    r.set((5, -60, 2), "exposed_copper", &[]);
    r.set((5, -59, 2), "carved_pumpkin", &[("facing", "east")]);
    assert_eq!(r.all(entity::COPPER_GOLEM).len(), 1);
    assert_eq!((gourd_data::block_of(r.at((5, -60, 2))).name, prop(r.at((5, -60, 2)), "facing")), ("exposed_copper_chest", Some("east")));
    let green = r.all(entity::COPPER_GOLEM)[0];
    assert_eq!(r.s.body(green).unwrap().nbt.str("weather_state"), Some("exposed"));
    // an old one freezes, an axe wakes the statue again
    let golem = r.all(entity::COPPER_GOLEM)[0];
    let b = r.s.body_mut(golem).unwrap();
    b.nbt.set("weather_state", "oxidized");
    for _ in 0..5000 {
        r.ticks(1);
        if r.all(entity::COPPER_GOLEM).is_empty() {
            break;
        }
    }
    assert!(r.all(entity::COPPER_GOLEM).is_empty());
    r.set(AT, "copper_golem_statue", &[]);
    r.hold(ItemStack::new(IRON_AXE, 1));
    r.click(AT, 1);
    assert_eq!((r.at(AT), r.all(entity::COPPER_GOLEM).len(), r.held().damage()), (0, 1, 1));
}

#[test]
fn creaking_heart() {
    let mut r = Rig::new("survival");
    r.s.day_time = 14000;
    let heart = (6, -59, 6);
    r.set((6, -60, 6), "pale_oak_log", &[]);
    r.set((6, -58, 6), "pale_oak_log", &[]);
    r.set(heart, "creaking_heart", &[]);
    assert_eq!(prop(r.at(heart), "creaking_heart_state"), Some("awake"));
    r.ticks(100);
    let Some(&creaking) = r.all(entity::CREAKING).first() else { panic!("no creaking: {:?}", devices::entity(&r.s, W, heart).unwrap().nbt) };
    let cause = gourd_server::survival::Cause::by(gourd_data::damage_type::PLAYER_ATTACK, r.id());
    gourd_server::survival::hurt(&mut r.s, creaking, 100.0, cause);
    assert!(r.s.mob(creaking).unwrap().alive());
    let clumps = (4..9).flat_map(|x| (-60..-56).flat_map(move |y| (4..9).map(move |z| (x, y, z))));
    assert!(clumps.filter(|p| gourd_data::block_of(r.at(*p)).name == "resin_clump").count() > 0);
    r.set(heart, "air", &[]);
    assert!(r.all(entity::CREAKING).is_empty());
}

#[test]
fn advancements_and_maps() {
    let mut r = Rig::new("survival");
    let me = r.id();
    r.set(AT, "crafter", &[("orientation", "east_up")]);
    containers::slots(&mut r.s, W, AT);
    let grid = [IRON_INGOT, IRON_INGOT, IRON_INGOT, IRON_INGOT, CRAFTING_TABLE, IRON_INGOT, REDSTONE, DROPPER, REDSTONE];
    for (i, item) in grid.into_iter().enumerate() {
        containers::set_item(&mut r.s, W, (AT, i), ItemStack::new(item, 1));
    }
    r.set((1, -60, 2), "redstone_block", &[]);
    r.ticks(5);
    assert!(r.done("adventure/crafters_crafting_crafters"));

    // sneaking past a sensor, once the crafter has landed
    r.ticks(40);
    let sensor = (6, -60, 2);
    r.set(sensor, "sculk_sensor", &[]);
    r.ticks(2);
    r.s.players.get_mut(&me).unwrap().sneaking = true;
    devices::vibration::emit(&mut r.s, W, gourd_data::game_event::STEP, [5.5, -60.0, 0.5], Some(me));
    assert!(r.done("adventure/avoid_vibration"));
    r.ticks(5);
    assert_eq!(prop(r.at(sensor), "sculk_sensor_phase"), Some("inactive"));
    r.s.players.get_mut(&me).unwrap().sneaking = false;

    // a map in a frame reaches players who don't hold it
    r.set((2, -60, 5), "stone", &[]);
    r.hold(ItemStack::new(ITEM_FRAME, 1));
    r.click((2, -60, 5), 2);
    let frame = r.all(entity::ITEM_FRAME)[0];
    r.hold(ItemStack::new(MAP, 1));
    assert!(gourd_server::maps::use_empty(&mut r.s, me, 0));
    assert_eq!(r.held().id, FILLED_MAP);
    r.ticks(40);
    r.settle();
    r.log.clear();
    r.use_on(frame, 0.3);
    assert!(r.held().is_empty());
    r.ticks(40);
    r.settle();
    let marks = r.log.iter().filter(|p| p.0 == s2c::MAP_ITEM_DATA).filter_map(|p| {
        let mut k = Reader::new(&p.1);
        let _ = (k.varint(), k.u8(), k.bool());
        k.bool().unwrap().then(|| (k.varint().unwrap(), k.varint().unwrap()))
    });
    let green = gourd_data::id_of("map_decoration_type", "frame").unwrap() as i32;
    assert_eq!(marks.last(), Some((1, green)), "only the frame is marked");
}

#[test]
fn dispensers_build() {
    let mut r = Rig::new("survival");
    let fire = |r: &mut Rig, p: BlockPos, item: u16| {
        r.set(p, "dispenser", &[("facing", "down")]);
        containers::slots(&mut r.s, W, p);
        containers::set_item(&mut r.s, W, (p, 0), ItemStack::new(item, 1));
        r.set((p.0, p.1 + 1, p.2), "redstone_block", &[]);
        r.ticks(6);
        r.set((p.0, p.1 + 1, p.2), "air", &[]);
        r.ticks(6);
    };
    r.set((6, -60, 6), "snow_block", &[]);
    r.set((6, -59, 6), "snow_block", &[]);
    fire(&mut r, (6, -57, 6), CARVED_PUMPKIN);
    assert_eq!((r.all(entity::SNOW_GOLEM).len(), r.at((6, -59, 6))), (1, 0));
    // without a body the pumpkin stays inside
    fire(&mut r, (9, -57, 9), CARVED_PUMPKIN);
    assert_eq!((r.stored((9, -57, 9), 0), r.at((9, -58, 9))), ((CARVED_PUMPKIN, 1), 0));
    for p in [(2, -60, 8), (1, -59, 8), (2, -59, 8), (3, -59, 8)] {
        r.set(p, "soul_sand", &[]);
    }
    for x in 1..=3 {
        assert!(r.all(entity::WITHER).is_empty());
        fire(&mut r, (x, -57, 8), WITHER_SKELETON_SKULL);
    }
    assert_eq!(r.all(entity::WITHER).len(), 1);
}

/// Fills a dispenser that points down and lets it work once.
fn dispense(r: &mut Rig, p: BlockPos, kind: &str, item: ItemStack) {
    r.set(p, kind, &[("facing", "down")]);
    containers::slots(&mut r.s, W, p);
    containers::set_item(&mut r.s, W, (p, 0), item);
    r.set((p.0, p.1 + 1, p.2), "redstone_block", &[]);
    r.ticks(6);
    r.set((p.0, p.1 + 1, p.2), "air", &[]);
    r.ticks(6);
}

#[test]
fn dispensers_keep_what_items_hold() {
    let mut r = Rig::new("survival");
    let p = (8, -58, 8);
    let below = (8, -59, 8);
    let mut full = ItemStack::new(SHULKER_BOX, 1);
    let inside = compound! { "slot" => 3, "item" => ItemStack::new(DIAMOND, 7).to_nbt() };
    full.set_data(component::CONTAINER, vec![inside].into());
    dispense(&mut r, p, "dispenser", full.clone());
    assert_eq!((r.stored(below, 3), r.stored(p, 0).1), ((DIAMOND, 7), 0));
    // a shulker box doesn't go into another one
    r.set(below, "air", &[]);
    r.set(below, "shulker_box", &[]);
    dispense(&mut r, p, "dropper", full.clone());
    assert_eq!((r.stored(p, 0), r.stored(below, 0).1), ((SHULKER_BOX, 1), 0));
    // slots of a brewing stand only take what belongs there
    r.set(below, "brewing_stand", &[]);
    dispense(&mut r, p, "dropper", ItemStack::new(DIRT, 1));
    assert_eq!((r.stored(p, 0), r.stored(below, 0).1), ((DIRT, 1), 0));
    // arrows keep their potion
    r.set(below, "air", &[]);
    let mut arrow = ItemStack::new(TIPPED_ARROW, 1);
    arrow.set_data(component::POTION_CONTENTS, compound! { "potion" => "minecraft:poison" });
    dispense(&mut r, p, "dispenser", arrow.clone());
    let shot = r.all(entity::ARROW)[0];
    let Kind::Projectile(shot) = &r.s.world(W).entities[&shot].kind else { panic!() };
    assert_eq!(shot.item, arrow);
}

#[test]
fn traps_have_their_loot() {
    let mut r = Rig::new("survival");
    r.set(AT, "dispenser", &[("facing", "up")]);
    containers::block_entity(&mut r.s, W, AT).unwrap().nbt.set("LootTable", "minecraft:chests/jungle_temple_dispenser");
    r.set((AT.0 + 1, AT.1, AT.2), "redstone_block", &[]);
    r.ticks(6);
    assert_eq!(r.all(entity::ARROW).len(), 1);
}

#[test]
fn dispensers_dress_shear_and_place_stands() {
    let mut r = Rig::new("survival");
    let p = (8, -58, 8);
    let at = [8.5, -60.0, 8.5];
    dispense(&mut r, (8, -59, 8), "dispenser", ItemStack::new(ARMOR_STAND, 1));
    let stand = r.all(entity::ARMOR_STAND)[0];
    r.set((8, -59, 8), "air", &[]);
    for _ in 0..2 {
        dispense(&mut r, p, "dispenser", ItemStack::new(DIAMOND_HELMET, 1));
    }
    assert_eq!(r.s.body(stand).unwrap().equipment[5].id, DIAMOND_HELMET);
    // the second one found the place taken and fell out
    assert_eq!(r.drops().iter().filter(|i| i.id == DIAMOND_HELMET).count(), 1);
    r.s.world_mut(W).entities.clear();

    // mobs that pick things up, and give everything back when they die
    let zombie = |r: &mut Rig, picks: bool| {
        let z = gourd_server::mobs::spawn_mob(&mut r.s, W, at, entity::ZOMBIE).unwrap();
        let b = r.s.body_mut(z).unwrap();
        b.equipment.fill(ItemStack::EMPTY);
        b.nbt.set("CanPickUpLoot", picks);
        z
    };
    zombie(&mut r, false);
    dispense(&mut r, p, "dispenser", ItemStack::new(IRON_HELMET, 1));
    assert_eq!(r.drops().iter().filter(|i| i.id == IRON_HELMET).count(), 1);
    r.s.world_mut(W).entities.clear();
    let z = zombie(&mut r, true);
    dispense(&mut r, p, "dispenser", ItemStack::new(IRON_HELMET, 1));
    assert_eq!(r.s.body(z).unwrap().equipment[5].id, IRON_HELMET);
    r.reload();
    let z = r.all(entity::ZOMBIE)[0];
    gourd_server::mobs::died(&mut r.s, z, gourd_server::survival::Cause::new(gourd_data::damage_type::GENERIC), true, None);
    assert_eq!(r.drops().iter().filter(|i| i.id == IRON_HELMET).count(), 1);
    r.s.world_mut(W).entities.clear();

    let sheep = gourd_server::mobs::spawn_with(&mut r.s, W, at, entity::SHEEP, |_, m| m.age = 0).unwrap();
    for _ in 0..2 {
        dispense(&mut r, p, "dispenser", ItemStack::new(SHEARS, 1));
    }
    assert!(r.s.mob(sheep).unwrap().look.sheared);
    let shears = containers::item_at(&r.s, W, (p, 0));
    assert_eq!((shears.id, shears.damage()), (SHEARS, 0), "nothing left to cut, and it stays inside");
    r.s.world_mut(W).entities.clear();

    // a shorn mooshroom is another animal, but still on its lead
    let me = r.id();
    let cow = gourd_server::mobs::spawn_with(&mut r.s, W, [3.5, -60.0, 1.5], entity::MOOSHROOM, |_, m| m.age = 0).unwrap();
    r.settle();
    r.hold(ItemStack::new(LEAD, 1));
    r.use_on(cow, 0.5);
    r.hold(ItemStack::EMPTY);
    assert!(gourd_server::mobs::shear(&mut r.s, cow));
    r.ticks(5);
    let cow = r.all(entity::COW)[0];
    assert_eq!(r.s.body(cow).unwrap().leash.map(|l| l.holder), Some(me));
    r.s.world_mut(W).entities.clear();

    r.set((8, -59, 8), "beehive", &[("honey_level", "5")]);
    dispense(&mut r, p, "dispenser", ItemStack::new(SHEARS, 1));
    assert_eq!(prop(r.at((8, -59, 8)), "honey_level"), Some("0"));
    assert_eq!(r.drops().iter().filter(|i| i.id == HONEYCOMB).map(|i| i.count).sum::<i32>(), 3);
    assert_eq!(containers::item_at(&r.s, W, (p, 0)).damage(), 1);
}

/// A trident that lies around while everybody is away is still there afterwards.
#[test]
fn tridents_stay_in_the_world() {
    use gourd_server::projectile::{self, Pickup, Projectile};
    let mut r = Rig::new("survival");
    let me = r.id();
    let mut shot = Projectile::default();
    (shot.owner, shot.item, shot.pickup) = (Some(me), ItemStack::new(TRIDENT, 1), Pickup::Always);
    projectile::spawn(&mut r.s, entity::TRIDENT, W, [12.5, -58.0, 12.5], [0.0, -0.5, 0.0], shot);
    r.ticks(20);
    r.reload();
    let t = r.all(entity::TRIDENT)[0];
    r.ticks(5);
    let p = r.s.body(t).unwrap().pos;
    r.s.teleport(me, p, 0.0, 0.0);
    r.settle();
    r.ticks(20);
    assert!(r.all(entity::TRIDENT).is_empty());
    assert_eq!(r.s.players[&me].inventory.slots.iter().filter(|i| i.id == TRIDENT).count(), 1);
}

#[test]
fn chest_minecarts_spill() {
    let mut r = Rig::new("survival");
    let cart = |extra: Nbt| {
        let mut n = extra;
        n.set("id", "minecraft:chest_minecart");
        n.set("Pos", Nbt::List([3.5, -60.0, 2.5].map(Nbt::Double).to_vec()));
        n
    };
    let mut item = ItemStack::new(DIAMOND, 7).to_nbt();
    item.set("Slot", Nbt::Byte(4));
    for (n, want) in [(cart(compound! { "Items" => vec![item] }), 7), (cart(compound! { "LootTable" => "minecraft:chests/abandoned_mineshaft" }), 1)]
    {
        gourd_server::mobs::spawn_nbt(&mut r.s, W, &n);
        let c = r.all(entity::CHEST_MINECART)[0];
        for _ in 0..20 {
            r.attack(c);
        }
        assert!(r.all(entity::CHEST_MINECART).is_empty());
        let got = r.drops().into_iter().chain(r.s.players[&r.id()].inventory.slots.iter().cloned());
        assert!(got.filter(|i| i.id != CHEST_MINECART).map(|i| i.count).sum::<i32>() >= want);
        r.s.world_mut(W).entities.clear();
        let id = r.id();
        r.s.players.get_mut(&id).unwrap().inventory.slots.fill(ItemStack::EMPTY);
    }
}
