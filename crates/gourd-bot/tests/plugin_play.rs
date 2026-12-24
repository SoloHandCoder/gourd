//! What plugins can do with chests, signs, drops, hidden players, suggestions and the rarer events. The tests tick the server
//! themselves, so they can look at its state between packets.
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{State, block_by_name, entity, item, state, with};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text};
use gourd_server::commands::Source;
use gourd_server::entity::Kind;
use gourd_server::player::GameMode;
use gourd_server::survival::Cause;
use gourd_server::{Server, blocks, containers, mobs, survival, weather};
use gourd_world::{BlockPos, Dim};
use std::time::{Duration, Instant};

mod wasm;
use wasm::Folder;

const W: Dim = Dim::Overworld;
const AT: BlockPos = (1, -60, 1);

struct Client {
    bot: Bot,
    chat: Vec<String>,
    /// Everything since the last [`Rig::clear`].
    log: Vec<(i32, Vec<u8>)>,
    /// Number and slots of the open window.
    window: (i32, usize),
    ponged: bool,
    kicked: bool,
}
struct Rig {
    s: Server,
    clients: Vec<Client>,
    _folder: Folder,
}
impl Rig {
    fn new(name: &str, gamemode: &str, players: &[&str]) -> Option<Rig> {
        let folder = Folder::new(name, &["play"])?;
        let mut c = TestServer::config();
        folder.config()(&mut c);
        c.gamemode = gamemode.into();
        let mut r = Rig { s: Server::start(c).unwrap(), clients: vec![], _folder: folder };
        players.iter().for_each(|p| r.join(p));
        // summoning needs the chunks around
        let end = Instant::now() + Duration::from_secs(20);
        while ![(20, 20), (20, -20), (-20, 20), (-20, -20)].iter().all(|(x, z)| r.s.world(W).loaded((*x, -60, *z))) {
            assert!(Instant::now() < end, "chunks are missing");
            r.step();
        }
        Some(r)
    }
    fn join(&mut self, name: &str) {
        let (addr, name) = (self.s.addr, name.to_string());
        let t = std::thread::spawn(move || Bot::join(addr, &name).unwrap());
        while !t.is_finished() {
            self.s.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut bot = t.join().unwrap();
        let log = std::mem::take(&mut bot.log).into_iter().map(|(i, d)| (i, d.to_vec())).collect();
        self.clients.push(Client { bot, chat: vec![], log, window: (0, 0), ponged: false, kicked: false });
        self.settle();
    }
    fn id(&self, i: usize) -> i32 {
        self.clients[i].bot.entity_id
    }
    fn step(&mut self) {
        self.s.tick();
        self.clients.iter_mut().filter(|c| !c.kicked).for_each(Client::read);
    }
    /// The second pong comes after everything the first one caused.
    fn settle(&mut self) {
        for _ in 0..2 {
            for c in &mut self.clients {
                c.bot.send(Packet::new(c2s::PING_REQUEST).i64(0));
                c.ponged = false;
            }
            let end = Instant::now() + Duration::from_secs(20);
            while self.clients.iter().any(|c| !c.ponged && !c.kicked) {
                assert!(Instant::now() < end, "no answer");
                self.step();
            }
        }
    }
    fn clear(&mut self) {
        self.settle();
        self.clients.iter_mut().for_each(|c| (c.log.clear(), c.chat.clear()).0);
    }
    fn heard(&self, i: usize, text: &str) -> bool {
        self.clients[i].chat.iter().any(|c| c.contains(text))
    }
    #[track_caller]
    fn say(&mut self, i: usize, text: &str) {
        for _ in 0..400 {
            if self.heard(i, text) {
                return;
            }
            self.step();
        }
        panic!("no {text:?}, only {:#?}", self.clients[i].chat);
    }
    /// A command of the first player and its answer.
    #[track_caller]
    fn ask(&mut self, command: &str, answer: &str) {
        self.clients[0].chat.clear();
        self.clients[0].bot.command(command);
        self.say(0, answer);
    }
    fn block(&mut self, pos: BlockPos, name: &str, props: &[(&str, &str)]) {
        let state: State = props.iter().fold(block_by_name(name).unwrap().default, |s, (k, v)| with(s, k, v));
        self.s.set_block(W, pos, state);
    }
    fn stored(&self, pos: BlockPos, slot: usize) -> (u16, i32) {
        let i = containers::item_at(&self.s, W, (pos, slot));
        (i.id, i.count)
    }
    /// How many of an item exist: carried, on the ground, in chests around, in ender chests.
    fn total(&self, id: u16, chests: &[BlockPos]) -> i32 {
        let on_ground = self.s.world(W).entities.values().filter(|e| !e.removed).filter_map(|e| match &e.kind {
            Kind::Item(i) => Some(&i.item),
            _ => None,
        });
        let carried = self.s.players.values().flat_map(|p| p.inventory.slots.iter().chain([&p.inventory.cursor]).chain(&p.ender_chest));
        let stored = chests.iter().flat_map(|c| (0..27).map(|i| containers::item_at(&self.s, W, (*c, i))));
        on_ground.chain(carried).chain(stored).filter(|i| i.id == id).map(|i| i.count).sum()
    }
    fn click(&mut self, i: usize, slot: i16, button: u8, input: i32) {
        let c = &mut self.clients[i];
        c.bot.send(Packet::new(c2s::CONTAINER_CLICK).varint(c.window.0).varint(0).i16(slot).u8(button).varint(input).varint(0).bool(false));
    }
    /// As the console.
    fn run(&mut self, command: &str) {
        gourd_server::commands::run(&mut self.s, Source::Console, command);
    }
    /// The newest entity after this.
    fn summon(&mut self, what: &str) -> i32 {
        self.run(&format!("summon {what}"));
        *self.s.world(W).entities.keys().max().expect("nothing was summoned")
    }
    fn give(&mut self, i: usize, slot: usize, id: u16, n: i32) {
        let p = self.id(i);
        self.s.set_slot(p, slot, ItemStack::new(id, n));
    }
}
impl Client {
    fn read(&mut self) {
        self.kicked = self.bot.idle(3).is_err();
        for (id, d) in std::mem::take(&mut self.bot.log) {
            let mut r = Reader::new(&d);
            match id {
                s2c::PONG_RESPONSE => self.ponged = true,
                s2c::SYSTEM_CHAT => self.chat.push(Text::from_nbt(&Nbt::read_network(&mut r).unwrap().unwrap()).to_plain()),
                s2c::OPEN_SCREEN => self.window = (r.varint().unwrap(), 0),
                s2c::CONTAINER_CLOSE => self.window = (0, 0),
                s2c::CONTAINER_SET_CONTENT if r.varint().unwrap() == self.window.0 => {
                    r.varint().unwrap();
                    self.window.1 = r.varint().unwrap() as usize;
                }
                _ => {}
            }
            self.log.push((id, d.to_vec()));
        }
    }
    /// Packets that contain these bytes.
    fn about(&self, bytes: &[u8]) -> Vec<i32> {
        self.log.iter().filter(|p| p.1.windows(bytes.len()).any(|w| w == bytes)).map(|p| p.0).collect()
    }
    /// Entities that appeared or moved, by id at the start of the packet.
    fn entity_packets(&self, entity: i32) -> usize {
        const ABOUT: [i32; 7] = [
            s2c::ADD_ENTITY,
            s2c::MOVE_ENTITY_POS,
            s2c::MOVE_ENTITY_POS_ROT,
            s2c::ROTATE_HEAD,
            s2c::SET_ENTITY_DATA,
            s2c::SET_EQUIPMENT,
            s2c::ENTITY_POSITION_SYNC,
        ];
        self.log.iter().filter(|p| ABOUT.contains(&p.0) && Reader::new(&p.1).varint().unwrap() == entity).count()
    }
    fn packets(&self, id: i32) -> impl Iterator<Item = Reader<'_>> {
        self.log.iter().filter(move |p| p.0 == id).map(|p| Reader::new(&p.1))
    }
}

#[test]
fn chests() {
    let Some(mut r) = Rig::new("chests", "survival", &["Alice", "Bob"]) else { return };
    r.ask("p chest", "chest ok");

    // the player sees what the plugin puts into the open chest, also into the other half
    r.block(AT, "chest", &[("facing", "north"), ("type", "left")]);
    r.block((2, -60, 1), "chest", &[("facing", "north"), ("type", "right")]);
    r.clients[0].bot.click_block(AT, 1);
    r.say(0, "~open chest");
    r.ask("p put 0 diamond 3", "put into 54");
    r.ask("p put 53 gold_ingot 64", "put into 54");
    let halves = [AT, (2, -60, 1)];
    let found: Vec<_> = halves.iter().flat_map(|c| [r.stored(*c, 0), r.stored(*c, 26)]).filter(|i| i.1 > 0).collect();
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(r.clients[0].window.1, 54 + 36);

    // taking and changing at the same time makes nothing out of nothing
    let bob = r.id(1);
    r.clients[1].bot.click_block((2, -60, 1), 1);
    r.settle();
    for round in 0..10 {
        r.click(0, 0, 0, round % 2);
        r.click(1, 0, 0, 1 - round % 2);
        r.settle();
        assert_eq!(r.total(item::DIAMOND, &halves), 3, "round {round}");
        assert_eq!(r.total(item::GOLD_INGOT, &halves), 64);
    }
    // an overwritten slot is gone, what is on the cursor stays
    let alice = r.id(0);
    r.s.players.get_mut(&alice).unwrap().inventory.cursor = ItemStack::new(item::EMERALD, 5);
    r.ask("p put 0 stone 1", "put into 54");
    containers::close(&mut r.s, alice);
    containers::close(&mut r.s, bob);
    r.settle();
    assert_eq!(r.total(item::EMERALD, &halves), 6, "one is in the ender chest");
    r.say(0, "~close chest");

    // from far away, and gone when the chest is
    r.clients[0].bot.command("p open");
    r.settle();
    r.s.teleport(alice, [40.0, -60.0, 1.0], 0.0, 0.0);
    r.settle();
    assert!(r.s.players[&alice].menu.is_some());
    r.s.set_block(W, AT, state::AIR);
    r.settle();
    assert!(r.s.players[&alice].menu.is_none());
    r.clients[0].bot.command("p put 0 diamond 1");
    r.settle();

    // ender chests: the own one opens anywhere, others only change
    r.ask("p ender", "open true");
    r.click(0, 26, 0, 1);
    r.settle();
    assert_eq!(r.total(item::EMERALD, &[]), 6);
    assert!(r.s.players[&alice].ender_chest[26].is_empty());
    containers::close(&mut r.s, alice);
    r.ask("p steal Bob", "open false");

    // carts, also from far away, and not twice when they break
    let before = r.total(item::DIAMOND, &[]);
    let cart = r.summon("chest_minecart 0 -60 2");
    r.ask("p cart", "cart true");
    r.say(0, "~open chest_minecart");
    r.ask("p put 0 diamond 9", "put into 27");
    r.click(0, 0, 0, 0);
    r.settle();
    assert!(r.s.players[&alice].menu.is_some());
    for _ in 0..20 {
        r.clients[1].bot.send(Packet::new(c2s::ATTACK).varint(cart));
        r.settle();
    }
    r.say(0, "~close chest_minecart");
    assert!(r.s.players[&alice].menu.is_none());
    assert_eq!(r.total(item::DIAMOND, &[]), 9 + before);
    r.s.world_mut(W).entities.values_mut().for_each(|e| e.removed = true);

    // refusing to open a chest
    r.block(AT, "barrel", &[]);
    r.s.teleport(alice, [0.5, -60.0, 0.5], 0.0, 0.0);
    r.ask("p stop open", "will stop");
    r.clients[0].bot.click_block(AT, 1);
    r.say(0, "~open barrel");
    r.settle();
    assert!(r.s.players[&alice].menu.is_none());
}

/// The lines of a sign as the server keeps them.
fn sign(r: &Rig, pos: BlockPos, front: bool) -> String {
    format!("{:?}", blocks::signs::read(&r.s, W, pos, front).unwrap().lines)
}
#[test]
fn signs() {
    let Some(mut r) = Rig::new("signs", "creative", &["Alice"]) else { return };
    let at = (4, -60, 8);
    r.s.teleport(r.id(0), [4.5, -60.0, 6.5], 0.0, 0.0);
    r.ask("p sign", "sign ok");
    let opened = r.clients[0].packets(s2c::OPEN_SIGN_EDITOR).next().map(|mut p| (p.pos().unwrap(), p.bool().unwrap()));
    assert_eq!(opened, Some((at, false)));
    let write = |r: &mut Rig, front: bool, lines: [&str; 4]| {
        let p = lines.iter().fold(Packet::new(c2s::SIGN_UPDATE).pos(at), |p, l| p.string(l));
        r.clients[0].bot.send(p.varint(front as i32));
        r.settle();
    };
    // typed colour codes stay text, also when a plugin changes another line
    write(&mut r, true, ["&cred", "\u{a7}cx", "b", ""]);
    r.say(0, r#"["red", "x", "b", ""] front true"#);
    r.ask("p again", "lines");
    let text = sign(&r, at, true);
    assert!(text.contains("&cred") && text.contains("dark_green") && !text.contains("&2"), "{text}");
    // a plugin decides what a line becomes
    r.ask("p sign", "sign ok");
    write(&mut r, false, ["shop", "&4x", "", ""]);
    let text = sign(&r, at, false);
    assert!(text.contains("[Shop]") && text.contains("dark_blue") && text.contains("&4x"), "{text}");
    r.ask("p stop sign", "will stop");
    r.ask("p sign", "sign ok");
    write(&mut r, true, ["no", "no", "no", "no"]);
    assert!(!sign(&r, at, true).contains("no"));
    // the sign is broken or the writer kicked while the plugin thinks
    r.ask("p kick sign", "will kick");
    r.ask("p sign", "sign ok");
    write(&mut r, true, ["bye", "", "", ""]);
    assert!(r.clients[0].kicked);
}

#[test]
fn drops() {
    let Some(mut r) = Rig::new("drops", "survival", &["Alice"]) else { return };
    let id = r.id(0);
    let points = |r: &Rig| {
        let orbs = r.s.world(W).entities.values().filter(|e| !e.removed);
        orbs.filter(|e| e.body.kind == entity::EXPERIENCE_ORB).count()
    };
    let dig = |r: &mut Rig, block: &str, tool: u16, what: &str| {
        r.ask(&format!("p drops {what}"), "drops set");
        r.block((2, -60, 2), block, &[]);
        r.give(0, 36, tool, 1);
        // everything on the ground is from this block
        r.s.world_mut(W).entities.values_mut().for_each(|e| e.removed = true);
        r.s.tick();
        assert!(r.s.break_block(id, (2, -60, 2)));
        let on_ground = r.s.world(W).entities.values().filter(|e| !e.removed);
        let mut items: Vec<_> = on_ground.filter_map(|e| if let Kind::Item(i) = &e.kind { Some((i.item.id, i.item.count)) } else { None }).collect();
        items.sort();
        (items, points(r) > 0)
    };
    let stone = |r: &mut Rig, what: &str| dig(r, "stone", item::IRON_PICKAXE, what);
    assert_eq!(stone(&mut r, "nothing"), (vec![(item::COBBLESTONE, 1)], false));
    assert_eq!(stone(&mut r, "look"), (vec![(item::COBBLESTONE, 1)], false));
    r.say(0, r#"~break stone ["1 cobblestone"] xp 0"#);
    assert_eq!(stone(&mut r, "none"), (vec![], false));
    let mut more = vec![(item::COBBLESTONE, 1), (item::DIAMOND, 2), (item::DIAMOND, 64), (item::DIAMOND, 64)];
    more.sort();
    assert_eq!(stone(&mut r, "more"), (more, true), "split into stacks");
    assert_eq!(stone(&mut r, "other"), (vec![(item::STICK, 1)], false));
    r.give(0, 36, 0, 0);
    // the wrong tool, creative mode and a block that is gone already
    assert_eq!(dig(&mut r, "stone", item::STICK, "look").0, vec![]);
    assert_eq!(dig(&mut r, "stone", item::STICK, "other").0, vec![(item::STICK, 1)]);
    assert_eq!(dig(&mut r, "diamond_ore", item::IRON_PICKAXE, "look"), (vec![(item::DIAMOND, 1)], true));
}

#[test]
fn death_drops() {
    let Some(mut r) = Rig::new("death", "survival", &["Alice"]) else { return };
    r.ask("p facts", "facts ok");
    r.ask("p states", "states ok");
    let ground = |r: &Rig| {
        let on_ground = r.s.world(W).entities.values().filter(|e| !e.removed);
        let mut items: Vec<_> = on_ground.filter_map(|e| if let Kind::Item(i) = &e.kind { Some((i.item.id, i.item.count)) } else { None }).collect();
        items.sort();
        items
    };
    let sorted = |mut l: Vec<(u16, i32)>| {
        l.sort();
        l
    };
    let pig = r.summon("pig 20 -60 20");
    survival::kill(&mut r.s, pig);
    assert_eq!(ground(&r), sorted(vec![(item::DIAMOND, 1), (item::STICK, 2)]));
    r.say(0, r#"now ["2 stick", "1 diamond"]"#);
    r.s.world_mut(W).entities.values_mut().for_each(|e| e.removed = true);
    r.s.tick();
    // so is what a donkey carries, together with its chest
    let donkey = r.summon(r#"donkey 20 -60 20 {Tame:1b,ChestedHorse:1b,Items:[{Slot:2b,id:"diamond",count:7}]}"#);
    survival::kill(&mut r.s, donkey);
    let (lying, count) = (ground(&r), |l: &[(u16, i32)], id| l.iter().filter(|i| i.0 == id).map(|i| i.1).sum::<i32>());
    assert_eq!((count(&lying, item::DIAMOND), count(&lying, item::CHEST)), (7, 1), "{lying:?}");
    r.say(0, "7 diamond");
    r.s.world_mut(W).entities.values_mut().for_each(|e| e.removed = true);
    r.s.tick();
    // what a player carries is there only once, whoever asks for it
    let id = r.id(0);
    r.give(0, 36, item::GOLD_INGOT, 5);
    r.give(0, 45, item::APPLE, 3);
    survival::kill(&mut r.s, id);
    assert_eq!(ground(&r), sorted(vec![(item::GOLD_INGOT, 5), (item::APPLE, 3), (item::EMERALD, 1)]));
    assert_eq!((r.total(item::GOLD_INGOT, &[]), r.total(item::APPLE, &[])), (5, 3));
    r.clients[0].bot.send(Packet::new(c2s::CLIENT_COMMAND).varint(0));
    r.settle();
    r.s.world_mut(W).entities.values_mut().for_each(|e| e.removed = true);
    r.run("gamerule keep_inventory true");
    r.give(0, 36, item::GOLD_INGOT, 5);
    survival::kill(&mut r.s, id);
    assert_eq!((ground(&r), r.total(item::GOLD_INGOT, &[])), (vec![], 5));
}

#[test]
fn hidden_players() {
    let Some(mut r) = Rig::new("hidden", "survival", &["Alice", "Bobby"]) else { return };
    let (alice, bob) = (r.id(0), r.id(1));
    let uuid = *r.s.players[&bob].profile.uuid.as_bytes();
    r.s.teleport(alice, [0.5, -60.0, 0.5], 0.0, 0.0);
    r.s.teleport(bob, [2.5, -60.0, 0.5], 0.0, 0.0);
    r.settle();
    assert!(r.clients[0].entity_packets(bob) > 0);
    let boat = r.summon("oak_boat 2.5 -60 3.5");
    r.settle();

    r.ask("p hide Bobby", "hidden");
    r.settle();
    let left = r.clients[0].packets(s2c::REMOVE_ENTITIES).any(|mut p| p.varint().unwrap() == 1 && p.varint().unwrap() == bob);
    assert!(left && r.clients[0].about(&uuid).contains(&s2c::PLAYER_INFO_REMOVE));
    r.ask("p sees Alice Bobby", "sees false");
    r.ask("p sees Bobby Alice", "sees true");

    // nothing they do gets through
    r.clear();
    let act = |r: &mut Rig| {
        r.clients[1].bot.move_to([3.5, -60.0, 0.5], true);
        r.clients[1].bot.send(Packet::new(c2s::PUNCH));
        r.clients[1].bot.dig(0, (3, -61, 1), 1);
        r.settle();
        r.s.set_gamemode(bob, GameMode::Creative);
        r.s.set_gamemode(bob, GameMode::Survival);
        r.s.drop_item(W, [3.5, -60.0, 0.5], [0.0; 3], ItemStack::new(item::DIAMOND, 1), 0);
        gourd_server::xp::spawn(&mut r.s, W, [3.5, -60.0, 0.5], 3);
        survival::hurt(&mut r.s, bob, 1.0, Cause::new(gourd_data::damage_type::GENERIC));
        mobs::mount(&mut r.s, bob, boat);
        // long enough for the list of latencies
        for _ in 0..65 {
            (0..10).for_each(|_| r.s.tick());
            r.clients.iter_mut().for_each(Client::read);
        }
        mobs::dismount(&mut r.s, bob);
        r.settle();
    };
    act(&mut r);
    assert!(r.s.players[&bob].inventory.slots.iter().any(|i| i.id == item::DIAMOND));
    let leaks = |r: &Rig, i: usize| -> Vec<i32> {
        let c = &r.clients[i];
        let mut found = c.about(&uuid);
        found.extend(c.entity_packets(bob).checked_sub(1).map(|_| s2c::ADD_ENTITY));
        found.extend(c.packets(s2c::SET_PASSENGERS).filter_map(|mut p| {
            p.varint().unwrap();
            (0..p.varint().unwrap()).any(|_| p.varint().unwrap() == bob).then_some(s2c::SET_PASSENGERS)
        }));
        let first = [s2c::HURT_ANIMATION, s2c::ANIMATE, s2c::ENTITY_EVENT, s2c::BLOCK_DESTRUCTION, s2c::DAMAGE_EVENT, s2c::UPDATE_ATTRIBUTES];
        found.extend(
            c.log
                .iter()
                .filter(|p| {
                    let mut n = Reader::new(&p.1);
                    let entity = if p.0 == s2c::ENTITY_EVENT { n.i32().unwrap() } else { n.varint().unwrap_or(0) };
                    first.contains(&p.0) && entity == bob
                })
                .map(|p| p.0),
        );
        found.extend(c.packets(s2c::TAKE_ITEM_ENTITY).filter_map(|mut p| {
            p.varint().unwrap();
            (p.varint().unwrap() == bob).then_some(s2c::TAKE_ITEM_ENTITY)
        }));
        found
    };
    assert_eq!(leaks(&r, 0), Vec::<i32>::new());
    assert!(!leaks(&r, 1).is_empty(), "the check works");
    // they can't be hit, clicked, listed or completed
    r.clear();
    let before = r.s.players[&bob].vitals.health;
    for _ in 0..3 {
        r.clients[0].bot.send(Packet::new(c2s::ATTACK).varint(bob));
        r.clients[0].bot.send(Packet::new(c2s::INTERACT).varint(bob).varint(0).lp_vec3([0.0; 3]).bool(false));
    }
    r.settle();
    assert!(r.s.players[&bob].vitals.health >= before);
    r.ask("list", "Alice");
    assert!(!r.heard(0, "Bobby"));
    assert_eq!(complete(&mut r, 0, "/tell Bo"), Vec::<String>::new());
    assert_eq!(complete(&mut r, 1, "/tell Bo"), ["Bobby"]);
    let status = r.s.addr;
    let status = std::thread::spawn(move || Bot::status(status).unwrap());
    while !status.is_finished() {
        r.step();
    }
    let status = status.join().unwrap();
    assert!(!status.contains("Bobby") && status.contains("Alice"), "{status}");

    // who joins later doesn't know either, unless they may
    r.clients[0].bot.command("p tab Bobby");
    r.join("Carol");
    assert_eq!(leaks(&r, 2), Vec::<i32>::new());
    r.ask("p show Bobby Carol", "shown");
    r.settle();
    assert!(r.clients[2].entity_packets(bob) > 0 && !r.clients[2].about(&uuid).is_empty() && !r.clients[2].about(b"Secret agent").is_empty());
    r.clear();
    act(&mut r);
    assert_eq!(leaks(&r, 0), Vec::<i32>::new());
    assert!(!leaks(&r, 2).is_empty());

    // everything is back, with the name the plugin gave them
    r.ask("p show Bobby", "shown");
    r.settle();
    assert!(r.clients[0].entity_packets(bob) > 0 && !r.clients[0].about(b"Secret agent").is_empty());
    // only from one, and until the plugin is gone
    r.ask("p hide Bobby Alice", "hidden");
    r.ask("p sees Alice Bobby", "sees false");
    r.ask("p sees Carol Bobby", "sees true");
    r.clear();
    r.clients[0].bot.command("p reload");
    r.settle();
    r.settle();
    assert!(r.clients[0].entity_packets(bob) > 0 && r.clients[0].about(&uuid).contains(&s2c::PLAYER_INFO_UPDATE));
    // a hidden player leaves without a trace
    r.ask("p hide Bobby", "hidden");
    r.clear();
    r.s.kick(bob, "bye".into());
    r.settle();
    assert_eq!(leaks(&r, 0), Vec::<i32>::new());
}
/// What the client gets for Tab.
fn complete(r: &mut Rig, i: usize, text: &str) -> Vec<String> {
    r.settle();
    r.clients[i].log.clear();
    r.clients[i].bot.send(Packet::new(c2s::COMMAND_SUGGESTION).varint(7).string(text));
    r.settle();
    let mut p = r.clients[i].packets(s2c::COMMAND_SUGGESTIONS).next().expect("an answer");
    assert_eq!(p.varint().unwrap(), 7);
    let (start, len) = (p.varint().unwrap() as usize, p.varint().unwrap() as usize);
    assert_eq!(start + len, text.len());
    (0..p.varint().unwrap()).map(|_| (p.string(1000).unwrap().to_string(), p.bool().unwrap()).0).collect()
}

#[test]
fn suggestions() {
    let Some(mut r) = Rig::new("suggestions", "creative", &["Alice"]) else { return };
    assert_eq!(complete(&mut r, 0, "/warp "), ["Arena", "shop", "spawn"]);
    assert_eq!(complete(&mut r, 0, "/warp S"), ["shop", "spawn"]);
    assert_eq!(complete(&mut r, 0, "/w2 a"), ["Arena"]);
    assert_eq!(complete(&mut r, 0, "/warp a b"), Vec::<String>::new());
    assert_eq!(complete(&mut r, 0, "/home go "), ["Alices_house"], "300 letters are too many");
    assert_eq!(complete(&mut r, 0, "/home go x f"), ["fast"]);
    assert_eq!(complete(&mut r, 0, "/home note one t"), Vec::<String>::new());
    assert!(complete(&mut r, 0, "/home ").contains(&"go".to_string()));
    assert_eq!(complete(&mut r, 0, "/home secret "), ["treasure"]);
    let id = r.id(0);
    r.s.players.get_mut(&id).unwrap().op_level = 0;
    assert_eq!(complete(&mut r, 0, "/home secret "), Vec::<String>::new());
    // a crash in there is a crash of the plugin only
    assert_eq!(complete(&mut r, 0, "/home crash "), Vec::<String>::new());
    complete(&mut r, 0, "/warp ");
}

/// Lets something happen, waits until the plugin says so, then again with the plugin refusing it.
#[track_caller]
fn happens(r: &mut Rig, event: &str, says: &str, mut f: impl FnMut(&mut Rig) -> bool) {
    r.clear();
    assert!(f(r), "{event} should work");
    r.say(0, &format!("~{event} {says}"));
    r.ask(&format!("p stop {event}"), "will stop");
    assert!(!f(r), "{event} was stopped");
    r.ask("p stop nothing", "will stop");
}
/// The same for events that can't be stopped.
#[track_caller]
fn tells(r: &mut Rig, says: &str, f: impl FnOnce(&mut Rig)) {
    r.clear();
    f(r);
    r.say(0, says);
}

#[test]
fn rare_events() {
    let Some(mut r) = Rig::new("rare", "survival", &["Alice"]) else { return };
    let id = r.id(0);
    r.ask("p before", "before false");
    let home = |r: &mut Rig| r.run("tp Alice 0.5 -60 0.5 0 0");
    home(&mut r);
    r.settle();

    // vehicles, and things that break when hit
    let boat = r.summon("oak_boat 2.5 -60 3.5");
    happens(&mut r, "mount", "oak_boat", |r| {
        mobs::dismount(&mut r.s, id);
        mobs::mount(&mut r.s, id, boat)
    });
    mobs::mount(&mut r.s, id, boat);
    r.settle();
    happens(&mut r, "ride", "oak_boat", |r| {
        let from = r.s.body(boat).unwrap().pos;
        let p = Packet::new(c2s::MOVE_VEHICLE).f64(from[0] + 0.2).f64(from[1]).f64(from[2]).f32(0.0).f32(0.0).bool(true);
        r.clients[0].bot.send(p);
        r.settle();
        r.s.body(boat).unwrap().pos[0] > from[0] + 0.1
    });
    tells(&mut r, "~dismount oak_boat", |r| mobs::dismount(&mut r.s, id));
    r.run("kill @e[type=oak_boat]");
    home(&mut r);
    for (kind, at) in [("oak_boat", "0.5 -60 2.5"), ("armor_stand", "0.5 -60 2.5"), ("minecart", "0.5 -60 2.5")] {
        r.settle();
        let mut target = r.summon(&format!("{kind} {at}"));
        happens(&mut r, "damage", kind, |r| {
            if r.s.body(target).is_none() {
                target = r.summon(&format!("{kind} {at}"));
            }
            for _ in 0..12 {
                r.s.players.get_mut(&id).unwrap().vitals.swing = 100;
                r.clients[0].bot.send(Packet::new(c2s::ATTACK).varint(target));
                r.settle();
            }
            r.s.entity(target).is_none_or(|e| e.removed)
        });
        r.run(&format!("kill @e[type={kind}]"));
    }

    // what players do
    r.give(0, 36, item::STONE, 2);
    happens(&mut r, "swap", "Alice", |r| {
        let old = r.s.players[&id].inventory.slots[45].id;
        r.clients[0].bot.dig(8, (0, 0, 0), 0);
        r.settle();
        r.s.players[&id].inventory.slots[45].id != old
    });
    happens(&mut r, "gamemode", "Creative", |r| {
        r.s.players.get_mut(&id).unwrap().gamemode = GameMode::Survival;
        r.run("gamemode creative Alice");
        r.s.players[&id].creative()
    });
    r.run("gamemode creative Alice");
    let mut n = 0;
    happens(&mut r, "creative", "diamond 36", |r| {
        n += 1;
        r.clients[0].bot.creative_set(36, ItemStack::new(item::DIAMOND, n));
        r.settle();
        r.s.players[&id].inventory.slots[36].count == n
    });
    r.run("gamemode survival Alice");
    happens(&mut r, "teleport", "overworld to overworld", |r| {
        let x = r.s.players[&id].body.pos[0];
        r.run("tp Alice ~1 ~ ~");
        r.s.players[&id].body.pos[0] != x
    });
    tells(&mut r, "~world overworld", |r| r.run("execute in minecraft:the_end run tp Alice 0 100 0"));
    home(&mut r);
    r.settle();
    tells(&mut r, "~sprint true", |r| r.clients[0].bot.send(Packet::new(c2s::PLAYER_COMMAND).varint(id).varint(1).varint(0)));
    tells(&mut r, "~jump Alice", |r| {
        let [x, y, z] = r.clients[0].bot.pos;
        r.clients[0].bot.jump_to([x, y, z], true);
        r.clients[0].bot.jump_to([x, y + 0.42, z], false);
        r.settle();
    });
    home(&mut r);

    // experience, food, health
    happens(&mut r, "xp", "5", |r| {
        let before = r.s.players[&id].vitals.xp_total;
        survival::add_xp(&mut r.s, id, 5);
        r.s.players[&id].vitals.xp_total > before
    });
    tells(&mut r, "~level 0 to 4", |r| r.run("xp set Alice 4 levels"));
    happens(&mut r, "food", "5 to 8", |r| {
        r.s.players.get_mut(&id).unwrap().vitals.food = 5;
        survival::eat(&mut r.s, id, 3, 0.0);
        r.s.players[&id].vitals.food == 8
    });
    happens(&mut r, "heal", "2", |r| {
        r.s.players.get_mut(&id).unwrap().vitals.health = 5.0;
        survival::heal(&mut r.s, id, 2.0);
        r.s.players[&id].vitals.health > 6.0
    });

    // the world
    happens(&mut r, "weather", "rain", |r| {
        r.s.weather.rain = false;
        r.run("weather rain");
        r.s.weather.rain
    });
    r.run("weather clear");
    happens(&mut r, "lightning", "overworld", |r| {
        r.s.world_mut(W).entities.retain(|_, e| e.body.kind != entity::LIGHTNING_BOLT);
        weather::lightning(&mut r.s, W, [30.0, -60.0, 30.0]);
        r.s.world(W).entities.values().any(|e| e.body.kind == entity::LIGHTNING_BOLT)
    });
    happens(&mut r, "ignite", "true", |r| {
        r.s.set_block(W, (20, -60, 20), state::AIR);
        blocks::fire::ignite(&mut r.s, W, (20, -60, 20), Some(id))
    });
    r.s.set_block(W, (20, -60, 20), state::AIR);
    r.block((20, -61, 20), "farmland", &[("moisture", "7")]);
    r.block((20, -59, 20), "glowstone", &[]);
    happens(&mut r, "grow", "wheat", |r| {
        r.block((20, -60, 20), "wheat", &[]);
        let young = r.s.block(W, (20, -60, 20));
        for _ in 0..300 {
            blocks::grow::random_tick(&mut r.s, W, (20, -60, 20), young);
        }
        r.s.block(W, (20, -60, 20)) != young
    });
    happens(&mut r, "item", "apple", |r| {
        let i = r.s.drop_item(W, [30.0, -60.0, 0.0], [0.0; 3], ItemStack::new(item::APPLE, 1), 0);
        r.s.tick();
        i.is_some_and(|i| r.s.entity(i).is_some_and(|e| !e.removed))
    });
    happens(&mut r, "step", "stone_pressure_plate", |r| {
        r.block((0, -60, 4), "stone_pressure_plate", &[]);
        r.run("tp Alice 0.5 -60 0.5 0 0");
        r.settle();
        r.clients[0].bot.move_to([0.5, -60.0, 4.5], true);
        r.settle();
        gourd_data::prop_on(r.s.block(W, (0, -60, 4)), "powered")
    });
    r.s.set_block(W, (0, -60, 4), state::AIR);
    home(&mut r);
    r.settle();
    happens(&mut r, "bucket", "water_bucket false", |r| {
        r.give(0, 36, item::WATER_BUCKET, 1);
        r.s.set_block(W, (2, -60, 2), state::AIR);
        r.settle();
        r.clients[0].bot.look(-45.0, 60.0);
        r.clients[0].bot.use_item();
        r.settle();
        r.s.players[&id].inventory.slots[36].id == item::BUCKET
    });
    r.s.set_block(W, (2, -60, 2), state::AIR);
    r.run("fill -9 -60 -9 9 -59 9 air");
    happens(&mut r, "shoot", "snowball", |r| {
        r.s.world_mut(W).entities.retain(|_, e| e.body.kind != entity::SNOWBALL);
        r.give(0, 36, item::SNOWBALL, 5);
        r.clients[0].bot.look(0.0, -60.0);
        r.clients[0].bot.use_item();
        r.settle();
        r.s.world(W).entities.values().any(|e| e.body.kind == entity::SNOWBALL && !e.removed)
    });
    r.run("kill @e[type=snowball]");
    let mut wolves = vec![];
    happens(&mut r, "tame", "wolf", |r| {
        wolves.push(r.summon("wolf 0.5 -60 2 {NoAI:1b}"));
        let wolf = *wolves.last().unwrap();
        r.give(0, 36, item::BONE, 64);
        for _ in 0..40 {
            r.s.interact_entity(id, wolf, 0, 0.5);
        }
        r.s.players[&id].inventory.slots[36].count < 64 && r.s.mob(wolf).is_some_and(|m| format!("{m:?}").contains("owner: Some"))
    });
    r.run("kill @e[type=wolf]");
    tells(&mut r, "~target zombie", |r| {
        r.run("time set midnight");
        r.summon("zombie 0.5 -60 5");
    });
    r.s.world_mut(W).entities.retain(|_, e| e.body.kind != entity::ZOMBIE);
    r.clear();

    // crafting, wear, beds
    tells(&mut r, "~craft oak_planks", |r| {
        r.give(0, 36, item::OAK_LOG, 1);
        [36, 1, 0].into_iter().for_each(|slot| r.click(0, slot, 0, 0));
    });
    containers::close(&mut r.s, id);
    tells(&mut r, "~worn wooden_hoe", |r| {
        r.run("item replace entity Alice hotbar.0 with wooden_hoe[damage=58]");
        r.block((-2, -61, 0), "dirt", &[]);
        r.clients[0].bot.click_block((-2, -61, 0), 1);
    });
    r.block((1, -60, 2), "red_bed", &[("facing", "south"), ("part", "foot")]);
    r.block((1, -60, 3), "red_bed", &[("facing", "south"), ("part", "head")]);
    happens(&mut r, "bed", "red_bed", |r| {
        gourd_server::sleep::use_bed(&mut r.s, id, W, (1, -60, 2));
        let lies = r.s.players[&id].vitals.sleeping.is_some();
        gourd_server::sleep::wake(&mut r.s, id);
        lies
    });
    tells(&mut r, "~advancement story/root", |r| r.run("advancement grant Alice only minecraft:story/root"));
    assert!(!r.clients[0].kicked);
}

#[test]
fn kicked_in_rare_events() {
    let Some(mut r) = Rig::new("kicks", "survival", &["Watcher"]) else { return };
    type Do = fn(&mut Rig, i32);
    let all: [(&str, Do); 16] = [
        ("mount", |r, id| {
            let boat = r.summon("oak_boat 2.5 -60 3.5");
            mobs::mount(&mut r.s, id, boat);
        }),
        ("dismount", |r, id| {
            let boat = r.summon("oak_boat 2.5 -60 3.5");
            mobs::mount(&mut r.s, id, boat);
            mobs::dismount(&mut r.s, id);
        }),
        ("swap", |r, _| r.clients.last_mut().unwrap().bot.dig(8, (0, 0, 0), 0)),
        ("teleport", |r, _| r.run("tp Victim 5 -60 5")),
        ("world", |r, _| r.run("execute in minecraft:the_end run tp Victim 0 100 0")),
        ("gamemode", |r, _| r.run("gamemode creative Victim")),
        ("xp", |r, id| survival::add_xp(&mut r.s, id, 5)),
        ("level", |r, _| r.run("xp set Victim 4 levels")),
        ("food", |r, id| {
            r.s.players.get_mut(&id).unwrap().vitals.food = 5;
            survival::eat(&mut r.s, id, 3, 0.0);
        }),
        ("heal", |r, id| {
            r.s.players.get_mut(&id).unwrap().vitals.health = 5.0;
            survival::heal(&mut r.s, id, 2.0);
        }),
        ("open", |r, _| {
            r.block((1, -60, 1), "chest", &[]);
            r.clients.last_mut().unwrap().bot.click_block((1, -60, 1), 1);
        }),
        ("close", |r, id| {
            containers::open_block(&mut r.s, id, W, (1, -60, 1));
            containers::close(&mut r.s, id);
        }),
        ("shoot", |r, _| {
            r.run("item replace entity Victim weapon.mainhand with ender_pearl 3");
            r.clients.last_mut().unwrap().bot.use_item();
        }),
        ("bucket", |r, _| {
            r.run("item replace entity Victim weapon.mainhand with water_bucket");
            let bot = &mut r.clients.last_mut().unwrap().bot;
            bot.look(0.0, 70.0);
            bot.use_item();
        }),
        ("craft", |r, id| {
            r.s.set_slot(id, 36, ItemStack::new(item::OAK_LOG, 3));
            let i = r.clients.len() - 1;
            [36, 1, 0].into_iter().for_each(|slot| r.click(i, slot, 0, 0));
        }),
        ("bed", |r, id| {
            r.run("time set midnight");
            r.block((1, -60, 2), "red_bed", &[("facing", "south"), ("part", "foot")]);
            r.block((1, -60, 3), "red_bed", &[("facing", "south"), ("part", "head")]);
            gourd_server::sleep::use_bed(&mut r.s, id, W, (1, -60, 2));
        }),
    ];
    for (event, f) in all {
        r.join("Victim");
        let id = r.id(1);
        r.run("tp Victim 0.5 -60 0.5 0 0");
        r.settle();
        r.ask(&format!("p kick {event}"), "will kick");
        f(&mut r, id);
        for _ in 0..200 {
            if r.clients[1].kicked {
                break;
            }
            r.step();
        }
        assert!(r.clients[1].kicked, "{event}");
        assert!(!r.s.players.contains_key(&id), "{event}");
        r.clients.pop();
        r.settle();
    }
}
