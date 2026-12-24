//! What clients must not be able to do: break the server, or cheat.
use gourd_bot::{Bot, TestServer, test_config};
use gourd_data::packet::play_c2s as c2s;
use gourd_data::{entity, item, state};
use gourd_protocol::{ItemStack, Packet};
use gourd_server::commands::{Source, run};
use gourd_server::player::GameMode;
use gourd_server::{Config, Server};
use gourd_world::{BlockPos, Dim};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

/// Repeatable random numbers.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
    fn int(&mut self) -> i32 {
        match self.below(12) {
            0 => self.pick(&[i32::MIN, i32::MAX, -1, 255, 256, 65535, 65536, -999, i32::MIN + 1, 1 << 20]),
            1 => self.next() as i32,
            2 | 3 => self.below(64) as i32,
            _ => self.below(8) as i32,
        }
    }
    fn float(&mut self) -> f64 {
        match self.below(10) {
            0 => self.pick(&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e300, -1e300, 3e7, -3.1e7, 2.2e9, -0.0, 1e-320]),
            1 => f64::from_bits(self.next()),
            _ => self.below(4000) as f64 / 1000.0 - 1.0,
        }
    }
    fn text(&mut self, max: usize) -> String {
        const PARTS: [&str; 24] = [
            "a",
            "§k",
            "&c",
            "\n",
            "\0",
            "é",
            "😀",
            "{",
            "[",
            "\"",
            "'",
            "\\",
            " ",
            "@e",
            "@a[",
            "~",
            "^",
            "-1",
            "99999999999",
            "=",
            ",",
            "minecraft:",
            "%s",
            "%99$s",
        ];
        let n = if self.one_in(20) { max } else { self.below(8) };
        let mut s = String::new();
        (0..n).for_each(|_| s += self.pick(&PARTS));
        while s.encode_utf16().count() > max {
            s.pop();
        }
        s
    }
    fn command(&mut self) -> String {
        const WORDS: [&str; 34] = [
            "msg",
            "me",
            "help",
            "list",
            "trigger",
            "give",
            "tp",
            "gamemode",
            "execute",
            "as",
            "run",
            "data",
            "get",
            "entity",
            "@s",
            "@e[limit=1]",
            "~ ~ ~",
            "summon",
            "pig",
            "stone",
            "effect",
            "teammsg",
            "random",
            "value",
            "1..5",
            "scoreboard",
            "tellraw",
            "{text:a}",
            "title",
            "fill",
            "say",
            "{a:[[[[",
            "seed",
            "0 0 0",
        ];
        match self.below(6) {
            0 => self.text(200),
            1 => format!("tellraw @s {}", self.pick(&["[", "{a:", "[[", "{\"extra\":["]).repeat(4000)),
            2 => format!("data get entity @s {}", self.pick(&["a[", "[{", "a.", "\"\"."]).repeat(4000)),
            _ => (0..1 + self.below(8)).map(|_| self.pick(&WORDS)).collect::<Vec<_>>().join(" "),
        }
    }
}

/// What the packets are aimed at.
struct Aim {
    pos: (i32, i32, i32),
    feet: [f64; 3],
    entities: Vec<i32>,
    window: i32,
    teleport: i32,
}

fn block(d: &mut Dice, a: &Aim) -> (i32, i32, i32) {
    match d.below(30) {
        0 => d.pick(&[(i32::MAX >> 6, 2047, i32::MIN >> 6), (0, -2048, 0), (30_000_000, 0, 30_000_000), (0, 320, 0), (0, -64, 0)]),
        _ => (a.pos.0 + d.below(7) as i32 - 3, a.pos.1 + d.below(6) as i32 - 2, a.pos.2 + d.below(7) as i32 - 3),
    }
}
fn entity(d: &mut Dice, a: &Aim) -> i32 {
    if a.entities.is_empty() || d.one_in(10) { d.int() } else { a.entities[d.below(a.entities.len())] }
}
fn place(d: &mut Dice, a: &Aim, p: Packet) -> Packet {
    (0..3).fold(p, |p, i| {
        let v = if d.one_in(12) { d.float() * 1e6 } else { a.feet[i] + d.float() * 0.3 };
        p.f64(v)
    })
}
fn item(d: &mut Dice, p: Packet) -> Packet {
    let items = gourd_data::registry("item").len();
    let count = if d.one_in(10) { d.int() } else { 1 + d.below(64) as i32 };
    let added = if d.one_in(3) { d.below(5) } else { 0 };
    let mut p = p.varint(count).varint(d.below(items) as i32).varint(added as i32).varint(0);
    let kinds = gourd_data::registry("data_component_type").len();
    for _ in 0..added {
        let mut value = Packet::raw();
        for _ in 0..d.below(6) {
            value = match d.below(6) {
                0 => value.f32(d.float() as f32),
                1 => value.string(&d.text(12)),
                2 => value.nbt(&gourd_protocol::compound! { "id" => "minecraft:pig", "text" => d.text(8), "Health" => d.float(), "Age" => d.int() }),
                3 => value.u8(d.next() as u8),
                _ => value.varint(d.int()),
            };
        }
        p = p.varint(d.below(kinds) as i32).byte_array(&value.buf);
    }
    p
}
fn window(d: &mut Dice, a: &Aim) -> i32 {
    if d.one_in(15) { d.int() } else { a.window }
}

/// A packet that is well formed most of the time, with values nobody would send.
fn packet(d: &mut Dice, a: &Aim) -> Vec<u8> {
    // mostly what does the most, and windows while one is open
    const HANDS: [i32; 6] = [c2s::USE_ITEM_ON, c2s::USE_ITEM, c2s::INTERACT, c2s::ATTACK, c2s::PLAYER_ACTION, c2s::SET_CREATIVE_MODE_SLOT];
    const WINDOWS: [i32; 8] = [
        c2s::CONTAINER_CLICK,
        c2s::CONTAINER_CLICK,
        c2s::CONTAINER_CLICK,
        c2s::CONTAINER_BUTTON_CLICK,
        c2s::RENAME_ITEM,
        c2s::PLACE_RECIPE,
        c2s::SELECT_TRADE,
        c2s::SET_BEACON,
    ];
    let id = match d.below(40) {
        0 => d.int(),
        1..12 => d.pick(&HANDS),
        12..28 if a.window != 0 => d.pick(&WINDOWS),
        _ => d.below(69) as i32,
    };
    let p = Packet::new(id);
    let p = match id {
        c2s::ACCEPT_TELEPORTATION => p.varint(if d.one_in(3) { d.int() } else { a.teleport }).bytes(&[0; 32]),
        c2s::ATTACK | c2s::PICK_ITEM_FROM_ENTITY => p.varint(entity(d, a)),
        c2s::MOVE_PLAYER_POS => place(d, a, p).u8(d.next() as u8),
        c2s::MOVE_PLAYER_POS_ROT => place(d, a, p).f32(d.float() as f32 * 90.0).f32(d.float() as f32 * 90.0).u8(d.next() as u8),
        c2s::MOVE_PLAYER_ROT => p.f32(d.float() as f32 * 90.0).f32(d.float() as f32 * 90.0).u8(d.next() as u8),
        c2s::MOVE_PLAYER_STATUS_ONLY | c2s::PLAYER_ABILITIES | c2s::PLAYER_INPUT => p.u8(d.next() as u8),
        c2s::MOVE_VEHICLE => place(d, a, p).f32(d.float() as f32 * 90.0).f32(d.float() as f32).bool(d.one_in(2)),
        c2s::PADDLE_BOAT => p.bool(d.one_in(2)).bool(d.one_in(2)),
        c2s::CHAT => p.string(&d.text(256)).bytes(&[0; 24]),
        c2s::CHAT_COMMAND | c2s::CHAT_COMMAND_SIGNED => p.string(&d.command()),
        c2s::COMMAND_SUGGESTION => p.varint(d.int()).string(&d.command()),
        c2s::CLIENT_COMMAND => p.varint(d.below(3) as i32),
        c2s::CHUNK_BATCH_RECEIVED => p.f32(d.float() as f32),
        c2s::CUSTOM_PAYLOAD => p.string(d.pick(&["minecraft:brand", "minecraft:register", "minecraft:unregister", "x:y"])).string(&d.text(300)),
        c2s::CONTAINER_BUTTON_CLICK => p.varint(window(d, a)).varint(d.int()),
        c2s::CONTAINER_CLICK => {
            let slot = if d.one_in(10) { d.int() as i16 } else { d.below(90) as i16 - 1 };
            let p = p.varint(window(d, a)).varint(d.int()).i16(slot).i8(if d.one_in(8) { d.next() as i8 } else { d.below(10) as i8 });
            p.varint(d.below(7) as i32).varint(0).bool(false)
        }
        c2s::CONTAINER_CLOSE => p.varint(window(d, a)),
        c2s::CONTAINER_SLOT_STATE_CHANGED => p.varint(d.int()).varint(window(d, a)).bool(d.one_in(2)),
        c2s::BUNDLE_ITEM_SELECTED => p.varint(d.below(50) as i32).varint(d.int()),
        c2s::EDIT_BOOK => {
            let p = p.varint(d.below(9) as i32).varint(2).string(&d.text(1024)).string(&d.text(1024));
            if d.one_in(2) { p.bool(false) } else { p.bool(true).string(&d.text(32)) }
        }
        c2s::INTERACT => p.varint(entity(d, a)).varint(d.int()).lp_vec3([d.float(), d.float(), d.float()]).bool(false),
        c2s::PICK_ITEM_FROM_BLOCK => p.pos(block(d, a)).bool(true),
        c2s::PLACE_RECIPE => p.varint(window(d, a)).varint(d.below(1500) as i32).bool(d.one_in(2)),
        c2s::PLAYER_ACTION => {
            let action = if d.one_in(20) { d.int() } else { d.below(10) as i32 };
            p.varint(action).pos(block(d, a)).u8(d.next() as u8).varint(d.int())
        }
        c2s::PLAYER_COMMAND => p.varint(d.int()).varint(d.below(8) as i32).varint(d.int()),
        c2s::RECIPE_BOOK_CHANGE_SETTINGS => p.varint(d.int()).bool(true).bool(false),
        c2s::RECIPE_BOOK_SEEN_RECIPE | c2s::SELECT_TRADE => p.varint(d.int()),
        c2s::RENAME_ITEM => p.string(&d.text(60)),
        c2s::SEEN_ADVANCEMENTS => p.varint(0).string(&d.text(30)),
        c2s::SET_BEACON => p.bool(true).varint(d.int()).bool(true).varint(d.int()),
        c2s::SET_CARRIED_ITEM => p.u16(if d.one_in(20) { d.next() as u16 } else { d.below(9) as u16 }),
        c2s::SET_COMMAND_BLOCK => p.pos(block(d, a)).string(&d.command()).varint(d.int()).u8(d.next() as u8),
        c2s::SET_COMMAND_MINECART => p.varint(entity(d, a)).string(&d.command()).bool(true),
        c2s::SET_CREATIVE_MODE_SLOT => {
            let slot = if d.one_in(8) { d.int() as i16 } else { d.pick(&[36, 37, 38, 45, 5, 6, 7, 8, 9, 1, 2, 3, 4]) };
            item(d, p.i16(slot))
        }
        c2s::SIGN_UPDATE => (0..4).fold(p.pos(block(d, a)), |p, _| p.string(&d.text(384))).varint(d.int()),
        c2s::USE_ITEM_ON => {
            let p = p.varint(d.pick(&[0, 0, 0, 1, 1, 7])).pos(block(d, a)).varint(d.int());
            p.f32(d.float() as f32 / 3.0).f32(d.float() as f32 / 3.0).f32(d.float() as f32 / 3.0).bool(d.one_in(2)).bool(false).varint(d.int())
        }
        c2s::USE_ITEM => p.varint(d.pick(&[0, 0, 1, -1])).varint(d.int()).f32(d.float() as f32 * 90.0).f32(d.float() as f32 * 90.0),
        _ => (0..d.below(5)).fold(p, |p, _| p.varint(d.int())),
    };
    let mut b = p.buf;
    // now and then cut it short or change some bytes
    match d.below(12) {
        0 => b.truncate(d.below(b.len() + 1)),
        1 => {
            for _ in 0..1 + d.below(4) {
                let i = d.below(b.len());
                b[i] = d.next() as u8;
            }
        }
        _ => {}
    }
    b
}

/// Lets a bot join a server that is ticked from here.
fn join(s: &mut Server, name: &'static str) -> Bot {
    let addr = s.addr;
    let bot = std::thread::spawn(move || Bot::join(addr, name).unwrap());
    while !bot.is_finished() {
        s.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    bot.join().unwrap()
}
fn server_with_bot(config: Config) -> (Server, Bot, i32) {
    let mut s = Server::start(config).unwrap();
    let bot = join(&mut s, "Tester");
    let id = bot.entity_id;
    (s, bot, id)
}

/// Blocks that do something when they are used.
fn useful_blocks() -> Vec<u16> {
    const NAMES: [&str; 40] = [
        "chest",
        "barrel",
        "furnace",
        "smoker",
        "anvil",
        "table",
        "grindstone",
        "loom",
        "stonecutter",
        "beacon",
        "brewing",
        "hopper",
        "dropper",
        "dispenser",
        "crafter",
        "lectern",
        "shelf",
        "bed",
        "sign",
        "door",
        "lever",
        "button",
        "cauldron",
        "composter",
        "cake",
        "candle",
        "campfire",
        "jukebox",
        "note_block",
        "comparator",
        "repeater",
        "respawn_anchor",
        "bell",
        "pot",
        "beehive",
        "shulker_box",
        "command_block",
        "structure_block",
        "tnt",
        "copper",
    ];
    let about = |s: &u16| NAMES.iter().any(|n| gourd_data::block_of(*s).name.contains(n));
    (0..gourd_data::state_count() as u16).filter(about).collect()
}
/// Puts the player somewhere else: other blocks, animals, items and game mode.
fn scene(s: &mut Server, id: i32, d: &mut Dice, useful: &[u16]) {
    let modes = [
        GameMode::Creative,
        GameMode::Creative,
        GameMode::Survival,
        GameMode::Survival,
        GameMode::Survival,
        GameMode::Adventure,
        GameMode::Spectator,
    ];
    let mode = d.pick(&modes);
    run(s, Source::Console, "kill @e[type=!player]");
    send(s, id, Packet::new(c2s::CLIENT_COMMAND).varint(0));
    s.set_gamemode(id, mode);
    s.teleport(id, [0.5, 100.0, 0.5], 0.0, 0.0);
    let p = s.players.get_mut(&id).unwrap();
    let dim = p.body.dim;
    (p.vitals.health, p.vitals.xp_level) = (20.0, 30);
    let items = gourd_data::registry("item").len();
    p.inventory.slots.iter_mut().for_each(|i| *i = ItemStack::new(1 + d.below(items - 1) as u16, 1 + d.below(3) as i32));
    let mut places = vec![];
    for _ in 0..60 {
        let p = (d.below(7) as i32 - 3, 98 + d.below(6) as i32, d.below(7) as i32 - 3);
        let state = match d.below(6) {
            0 => 0,
            1 | 2 => d.below(gourd_data::state_count()) as u16,
            _ => d.pick(useful),
        };
        s.set_block(dim, p, state);
        places.push(p);
    }
    let old: Vec<i32> = s.world(dim).entities.keys().copied().collect();
    for i in 0..6 {
        let kind = gourd_data::name_of("entity_type", d.below(gourd_data::registry("entity_type").len()) as u16);
        let kind = [kind, "villager", "horse", kind, kind, "oak_boat"][i];
        let more = if i == 1 { " {VillagerData:{profession:\"minecraft:farmer\",level:3}}" } else { "" };
        run(s, Source::Console, &format!("summon {kind} {} 100 {}{more}", d.below(5) as i32 - 2, d.below(5) as i32 - 2));
    }
    match d.below(4) {
        0 | 1 => drop(places.iter().any(|p| gourd_server::containers::open_block(s, id, dim, *p) && s.players[&id].menu.is_some())),
        2 => {
            let new: Vec<i32> = s.world(dim).entities.keys().copied().filter(|e| !old.contains(e)).collect();
            new.iter().any(|e| gourd_server::mobs::mount(s, id, *e));
        }
        _ => {}
    }
}

/// Fuzzes for a number of rounds and returns the packets that caused a panic.
fn fuzz(seed: u64, rounds: usize, level: i32) -> Vec<String> {
    let (mut s, mut bot, mut id) = server_with_bot(Config { view_distance: 2, simulation_distance: 2, default_op_level: level, ..test_config() });
    // goes on reading, so that nothing piles up
    std::thread::spawn(move || while bot.read(Duration::from_secs(600)).is_ok() {});
    let mut d = Dice(seed);
    let mut bad = vec![];
    let useful = useful_blocks();
    for round in 0..rounds {
        if round % 40 == 0 {
            scene(&mut s, id, &mut d, &useful);
        }
        let mut sent = vec![];
        let r = catch_unwind(AssertUnwindSafe(|| {
            for _ in 0..1 + d.below(12) {
                let Some(p) = s.players.get(&id) else { return };
                let dim = p.body.dim;
                let aim = Aim {
                    pos: p.body.block_pos(),
                    feet: p.body.pos,
                    entities: s.world(dim).entities.keys().copied().collect(),
                    window: p.menu.as_ref().map_or(0, |m| m.id),
                    teleport: p.teleport.unwrap_or(0),
                };
                if d.one_in(2) {
                    let _ = s.handle_packet(id, &Packet::new(c2s::ACCEPT_TELEPORTATION).varint(aim.teleport).buf);
                }
                let b = packet(&mut d, &aim);
                sent.push(b.clone());
                let _ = s.handle_packet(id, &b);
            }
            s.tick();
        }));
        if r.is_err() {
            bad.push(format!("round {round}: {:?}", sent.iter().map(|b| (b[..].first().copied(), b.len())).collect::<Vec<_>>()));
        }
        if !s.players.contains_key(&id) {
            // thrown out for flooding or flying: that is fine, but there is nobody left to go on with
            let mut next = join(&mut s, "Tester");
            id = next.entity_id;
            std::thread::spawn(move || while next.read(Duration::from_secs(600)).is_ok() {});
        }
    }
    bad
}

#[test]
fn random_packets_cause_no_panic() {
    let rounds = std::env::var("FUZZ_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(1500);
    let seed = std::env::var("FUZZ_SEED").ok().and_then(|r| r.parse().ok()).unwrap_or(7);
    let bad = [4, 0].map(|level| fuzz(seed + level as u64, rounds, level)).concat();
    assert!(bad.is_empty(), "{} panics:\n{}", bad.len(), bad.join("\n"));
}

const W: Dim = Dim::Overworld;
const HOME: [f64; 3] = [0.5, -60.0, 0.5];

fn put(s: &mut Server, id: i32, pos: [f64; 3]) {
    s.teleport(id, pos, 0.0, 0.0);
    s.players.get_mut(&id).unwrap().teleport = None;
    s.tick();
}
/// A server with one player without any rights, standing on the ground.
fn cheater(mode: GameMode) -> (Server, Bot, i32) {
    let (mut s, bot, id) = server_with_bot(Config { default_op_level: 0, view_distance: 2, simulation_distance: 2, ..test_config() });
    s.set_gamemode(id, mode);
    put(&mut s, id, HOME);
    (s, bot, id)
}
/// Claims to be somewhere. True if the server believes it.
fn go(s: &mut Server, id: i32, to: [f64; 3]) -> bool {
    let p = Packet::new(c2s::MOVE_PLAYER_POS).f64(to[0]).f64(to[1]).f64(to[2]).u8((to[1] <= -60.0) as u8);
    s.handle_packet(id, &p.buf).unwrap();
    let p = s.players.get_mut(&id).unwrap();
    p.teleport = None;
    p.body.pos == to
}
fn send(s: &mut Server, id: i32, p: Packet) {
    let _ = s.handle_packet(id, &p.buf);
}
fn wall(s: &mut Server, x: i32) {
    for (y, z) in (-60..-55).flat_map(|y| (-4..5).map(move |z| (y, z))) {
        s.set_block(W, (x, y, z), state::STONE);
    }
}

#[test]
fn nobody_moves_through_walls_or_too_fast() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    assert!(!go(&mut s, id, [40.5, -60.0, 0.5]), "40 blocks at once");
    let far = (1..40).take_while(|i| go(&mut s, id, [0.5 + *i as f64 * 9.0, -60.0, 0.5])).count();
    assert!(far <= 3, "{far} jumps in one tick");
    put(&mut s, id, HOME);
    wall(&mut s, 3);
    assert!(go(&mut s, id, [2.6, -60.0, 0.5]) && !go(&mut s, id, [3.5, -60.0, 0.5]) && !go(&mut s, id, [4.5, -60.0, 0.5]));
    assert!(!go(&mut s, id, [2.6, -61.0, 0.5]) && !go(&mut s, id, [2.6, -63.0, 0.5]), "into the ground");
    s.set_gamemode(id, GameMode::Spectator);
    assert!(go(&mut s, id, [4.5, -60.0, 0.5]), "spectators may");
}

#[test]
fn normal_ways_are_open() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    // up some stairs made of slabs and blocks, and down again
    s.set_block(W, (2, -60, 0), state::STONE_SLAB);
    s.set_block(W, (3, -60, 0), state::STONE);
    let slab = gourd_data::info(state::STONE_SLAB);
    let top = -60.0 + gourd_data::shape(slab.collision).iter().map(|b| b.max[1]).fold(0.0, f64::max);
    let way = [[1.4, -60.0], [1.75, top], [2.4, top], [2.8, -59.0], [3.9, -59.0], [4.31, -59.0], [4.5, -59.08], [4.7, -59.23], [4.9, -60.0]];
    for [x, y] in way {
        assert!(go(&mut s, id, [x, y, 0.5]), "to {x} {y}");
        s.tick();
    }
    // a long fall, the way clients do it
    put(&mut s, id, [8.5, 100.0, 0.5]);
    let (mut y, mut v) = (100.0f64, 0.0);
    while y > -60.0 {
        v = (v - 0.08) * 0.98;
        y = (y + v).max(-60.0);
        assert!(go(&mut s, id, [8.5, y, 0.5]), "falling to {y}");
        s.tick();
    }
    s.tick();
    assert!(s.players[&id].dead, "a fall of 160 blocks");
}

/// Clients that hear of the new place first go back to what they rode.
#[test]
fn riders_get_off_before_they_are_moved() {
    use gourd_data::packet::play_s2c as s2c;
    let (mut s, mut bot, id) = cheater(GameMode::Survival);
    run(&mut s, Source::Console, "summon minecart 1 -60 1");
    let cart = *s.world(W).entities.keys().next().unwrap();
    assert!(gourd_server::mobs::mount(&mut s, id, cart));
    s.tick();
    s.tick();
    run(&mut s, Source::Console, "tp Tester 5.5 -60 5.5");
    s.tick();
    // sat down, then got off and only then was moved
    let empty = Packet::raw().varint(cart).varint(0).buf;
    bot.wait_for(|i, d| (i == s2c::SET_PASSENGERS && d[..] != empty[..]).then_some(())).unwrap();
    let first = bot.wait_for(|i, d| (i == s2c::PLAYER_POSITION || i == s2c::SET_PASSENGERS && d[..] == empty[..]).then_some(i)).unwrap();
    assert_eq!(first, s2c::SET_PASSENGERS);
}

/// Puts the player on something new at a place. Returns its id.
fn ride(s: &mut Server, id: i32, what: &str, at: [f64; 3]) -> i32 {
    let old: Vec<i32> = s.world(W).entities.keys().copied().collect();
    put(s, id, at);
    run(s, Source::Console, &format!("summon {what}"));
    let new = *s.world(W).entities.keys().find(|e| !old.contains(e)).unwrap();
    s.body_mut(new).unwrap().pos = at;
    assert!(gourd_server::mobs::mount(s, id, new));
    s.tick();
    new
}
/// Steers there. True if the server believes it.
fn steer(s: &mut Server, id: i32, vehicle: i32, to: [f64; 3], on_ground: bool) -> bool {
    let p = Packet::new(c2s::MOVE_VEHICLE).f64(to[0]).f64(to[1]).f64(to[2]).f32(0.0).f32(0.0).bool(on_ground);
    send(s, id, p);
    s.body(vehicle).unwrap().pos == to
}
const HORSE: &str = "horse 0 -60 0 {Tame:1b,equipment:{saddle:{id:saddle,count:1}}}";
const GHAST: &str = "happy_ghast 0 -60 0 {equipment:{body:{id:white_harness,count:1}}}";

#[test]
fn vehicles_obey_the_same_rules() {
    use gourd_data::packet::play_s2c as s2c;
    let (mut s, mut bot, id) = cheater(GameMode::Survival);
    wall(&mut s, 5);
    for what in [HORSE, "oak_boat 0 -60 0", "camel 0 -60 0 {Tame:1b,equipment:{saddle:{id:saddle,count:1}}}"] {
        let v = ride(&mut s, id, what, HOME);
        assert!(steer(&mut s, id, v, [2.5, -60.0, 0.5], true), "{what} walks");
        s.tick();
        bot.log.clear();
        assert!(!steer(&mut s, id, v, [4.6, -60.0, 0.5], true) && !steer(&mut s, id, v, [8.5, -60.0, 0.5], true), "{what} in a wall");
        bot.wait(s2c::MOVE_VEHICLE).unwrap();
        assert!(!steer(&mut s, id, v, [2.5, -60.0, 40.5], true), "{what} 40 blocks at once");
        let far = (1..40).take_while(|i| steer(&mut s, id, v, [2.5, -60.0, 0.5 - *i as f64 * 9.0], true)).count();
        assert!(far <= 3, "{what} jumped {far} times in one tick");
    }
    // up a block without jumping
    s.set_block(W, (0, -60, 2), state::STONE);
    let horse = ride(&mut s, id, HORSE, HOME);
    assert!(steer(&mut s, id, horse, [0.5, -59.0, 1.6], true), "a horse climbs a block");
}

#[test]
fn riders_fall_and_hover_like_everybody() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    let horse = ride(&mut s, id, HORSE, [0.5, -40.0, 0.5]);
    let before = gourd_server::survival::health(&s, horse).unwrap();
    for y in (-60..-40).rev() {
        assert!(steer(&mut s, id, horse, [0.5, y as f64, 0.5], y == -60));
        s.tick();
    }
    assert!(gourd_server::survival::health(&s, horse).unwrap() < before, "the horse");
    assert!(s.players[&id].vitals.health < 20.0, "the rider");
    s.players.get_mut(&id).unwrap().vitals.health = 20.0;
    let hover = |s: &mut Server, v: i32| {
        for i in 0..100 {
            if !s.players.contains_key(&id) {
                return false;
            }
            steer(s, id, v, [0.5 + (i % 2) as f64 * 0.1, -30.0, 0.5], false);
            s.tick();
        }
        true
    };
    let ghast = ride(&mut s, id, GHAST, [0.5, -30.0, 0.5]);
    assert!(hover(&mut s, ghast), "happy ghasts fly");
    // which could carry the boat
    run(&mut s, Source::Console, "kill @e[type=happy_ghast]");
    s.world_mut(W).entities.remove(&ghast);
    let boat = ride(&mut s, id, "oak_boat 0 -60 0", [0.5, -30.0, 0.5]);
    assert!(!hover(&mut s, boat), "boats don't");
}

#[test]
fn hovering_is_noticed() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    let hover = |s: &mut Server, y: f64| {
        put(s, id, [0.5, y, 0.5]);
        for i in 0..100 {
            if !s.players.contains_key(&id) {
                return false;
            }
            go(s, id, [0.5 + (i % 2) as f64 * 0.1, y, 0.5]);
            s.tick();
        }
        true
    };
    assert!(hover(&mut s, -60.0), "on the ground");
    s.set_gamemode(id, GameMode::Creative);
    assert!(hover(&mut s, -50.0), "creative");
    s.set_gamemode(id, GameMode::Survival);
    assert!(!hover(&mut s, -50.0), "in the air");
}

#[test]
fn the_dead_and_spectators_touch_nothing() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    run(&mut s, Source::Console, "gamerule keep_inventory true");
    let act = |s: &mut Server, action: i32| send(s, id, Packet::new(c2s::PLAYER_ACTION).varint(action).pos((0, 0, 0)).u8(0).varint(0));
    let held = |s: &Server| s.players[&id].inventory.held().count;
    s.players.get_mut(&id).unwrap().inventory.slots[36] = ItemStack::new(item::DIAMOND, 5);
    act(&mut s, 5);
    assert_eq!(held(&s), 4, "one is dropped");
    s.set_gamemode(id, GameMode::Spectator);
    [4, 5, 8].into_iter().for_each(|a| act(&mut s, a));
    assert_eq!(held(&s), 4, "as a spectator");
    s.set_gamemode(id, GameMode::Survival);
    gourd_server::survival::kill(&mut s, id);
    s.tick();
    assert!(s.players[&id].dead);
    [4, 5, 8].into_iter().for_each(|a| act(&mut s, a));
    send(&mut s, id, Packet::new(c2s::CONTAINER_CLICK).varint(0).varint(0).i16(36).i8(0).varint(0).varint(0).varint(0));
    assert_eq!(held(&s), 4, "while dead");
}

#[test]
fn clicks_need_a_sane_place() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    s.players.get_mut(&id).unwrap().inventory.slots[36] = ItemStack::new(item::FIREWORK_ROCKET, 9);
    let click = |s: &mut Server, pos: BlockPos, at: f32| {
        let p = Packet::new(c2s::USE_ITEM_ON).varint(0).pos(pos).varint(1).f32(at).f32(at).f32(at).bool(false).bool(false).varint(1);
        send(s, id, p);
        9 - s.players[&id].inventory.held().count
    };
    for at in [f32::NAN, f32::INFINITY, 1e9, -40.0] {
        assert_eq!(click(&mut s, (1, -61, 1), at), 0, "at {at}");
    }
    assert_eq!(click(&mut s, (0, -61, 9), 0.5), 0, "too far");
    assert_eq!(click(&mut s, (1, -61, 1), 0.5), 1);
    assert!(s.worlds.iter().flat_map(|w| w.entities.values()).all(|e| e.body.pos.iter().all(|c| c.abs() < 100.0)));
}

#[test]
fn animals_must_be_near() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    s.players.get_mut(&id).unwrap().inventory.slots[36] = ItemStack::new(item::BUCKET, 1);
    let mut milk = |dim: Dim, pos: [f64; 3]| {
        let body = gourd_server::entity::Body::new(entity::COW, dim, pos);
        let cow = s.spawn(body, gourd_server::entity::Kind::Mob(Box::new(gourd_server::mobs::Mob::new(entity::COW).unwrap())));
        send(&mut s, id, Packet::new(c2s::INTERACT).varint(cow).varint(0).lp_vec3([0.0; 3]).bool(false));
        s.players[&id].inventory.held().id == item::MILK_BUCKET
    };
    assert!(!milk(Dim::Nether, [0.5, -60.0, 1.5]), "in another dimension");
    assert!(!milk(W, [0.5, -60.0, 8.6]), "8 blocks away");
    assert!(milk(W, [0.5, -60.0, 2.5]));
}

#[test]
fn rights_are_needed() {
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    for c in ["gamemode creative", "execute as @s run gamemode creative", "op Tester", "give @s diamond", "minecraft:gamemode creative"] {
        send(&mut s, id, Packet::new(c2s::CHAT_COMMAND).string(c));
    }
    send(&mut s, id, Packet::new(c2s::SET_CREATIVE_MODE_SLOT).i16(36).varint(1).varint(item::DIAMOND as i32).varint(0).varint(0));
    send(&mut s, id, Packet::new(c2s::PLAYER_ABILITIES).u8(2));
    let p = &s.players[&id];
    assert!(p.gamemode == GameMode::Survival && p.op_level == 0 && !p.flying && p.inventory.slots.iter().all(|i| i.is_empty()));
}

#[test]
fn flooding_the_chat() {
    let chat = |s: &mut Server, id: i32, n: usize, text: &str| {
        (0..n).for_each(|_| send(s, id, Packet::new(c2s::CHAT).string(text).bytes(&[0; 24])));
        s.players.contains_key(&id)
    };
    let (mut s, _bot, id) = cheater(GameMode::Survival);
    assert!(chat(&mut s, id, 5, "hi") && !chat(&mut s, id, 20, "hi"));
    let bot = join(&mut s, "Tester");
    assert!(!chat(&mut s, bot.entity_id, 1, "hi\n[INFO] Tester was given operator rights"), "a forged line in the log");
    let bot = join(&mut s, "Tester");
    for _ in 0..50 {
        send(&mut s, bot.entity_id, Packet::new(c2s::CHAT_COMMAND).string("list"));
    }
    assert!(!s.players.contains_key(&bot.entity_id));
    let bot = join(&mut s, "Tester");
    s.players.get_mut(&bot.entity_id).unwrap().op_level = 4;
    assert!(chat(&mut s, bot.entity_id, 50, "hi"), "operators may");
}

/// A mistake somewhere in the server must not end it for everybody.
#[test]
fn a_panic_costs_one_player() {
    let (mut s, mut bot, id) = server_with_bot(test_config());
    let other_bot = join(&mut s, "Other");
    let other = other_bot.entity_id;
    // broken in a way that saving and leaving fail as well
    let i = &mut s.players.get_mut(&id).unwrap().inventory;
    (i.selected, i.slots) = (1000, vec![]);
    bot.chat("hi");
    bot.send(Packet::new(c2s::PLAYER_ACTION).varint(4).pos((0, 0, 0)).u8(0).varint(0));
    for _ in 0..2000 {
        if !s.players.contains_key(&id) {
            break;
        }
        let r = catch_unwind(AssertUnwindSafe(|| s.tick()));
        assert!(r.is_ok() || s.players.contains_key(&id));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!s.players.contains_key(&id) && s.players.contains_key(&other));
    (0..5).for_each(|_| s.tick());
    join(&mut s, "Tester");
}

#[test]
fn leaving_in_the_middle_of_something() {
    let dir = std::env::temp_dir().join(format!("gourd-test-{}-leaving", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut s, mut bot, mut id) = server_with_bot(Config { world_dir: dir.to_string_lossy().into_owned(), ..test_config() });
    let again = |s: &mut Server, bot: &mut Bot, id: &mut i32| {
        s.leave(*id);
        assert!(s.players.is_empty() && s.conns.is_empty());
        let left = |b: &gourd_server::entity::Body| b.passengers.contains(id) || b.vehicle == Some(*id);
        assert!(!s.worlds.iter().any(|w| w.entities.values().any(|e| left(&e.body))));
        (0..3).for_each(|_| s.tick());
        *bot = join(s, "Tester");
        *id = bot.entity_id;
        let p = &s.players[id];
        assert!(p.menu.is_none() && p.trade.is_none() && p.vitals.sleeping.is_none());
        s.set_gamemode(*id, GameMode::Survival);
        put(s, *id, HOME);
    };
    s.set_gamemode(id, GameMode::Survival);
    put(&mut s, id, HOME);
    // riding
    run(&mut s, Source::Console, "summon minecart 1 -60 1");
    let cart = *s.world(W).entities.keys().next().unwrap();
    assert!(gourd_server::mobs::mount(&mut s, id, cart));
    s.tick();
    again(&mut s, &mut bot, &mut id);
    // with items on the cursor from an open chest
    s.set_block(W, (2, -60, 0), state::CHEST);
    assert!(gourd_server::containers::open_block(&mut s, id, W, (2, -60, 0)));
    s.players.get_mut(&id).unwrap().inventory.cursor = ItemStack::new(item::DIAMOND, 7);
    again(&mut s, &mut bot, &mut id);
    let count = |s: &Server, id: i32| s.players[&id].inventory.slots.iter().filter(|i| i.id == item::DIAMOND).map(|i| i.count).sum::<i32>();
    let lying = |s: &Server| s.world(W).entities.values().filter(|e| e.body.kind == entity::ITEM).count();
    assert!(count(&s, id) == 7 || count(&s, id) == 0 && lying(&s) == 1, "{} {}", count(&s, id), lying(&s));
    // asleep
    run(&mut s, Source::Console, "time set 18000");
    run(&mut s, Source::Console, "setblock 0 -60 2 red_bed[part=foot,facing=south]");
    run(&mut s, Source::Console, "setblock 0 -60 3 red_bed[part=head,facing=south]");
    gourd_server::sleep::use_bed(&mut s, id, W, (0, -60, 2));
    assert!(s.players[&id].vitals.sleeping.is_some());
    s.tick();
    assert!(!go(&mut s, id, [5.0, -60.0, 0.5]), "walking in bed");
    again(&mut s, &mut bot, &mut id);
    // between dimensions
    s.change_dim(id, Dim::Nether, [0.5, 70.0, 0.5]);
    again(&mut s, &mut bot, &mut id);
    if s.players[&id].body.dim != W {
        s.change_dim(id, W, HOME);
    }
    // dead
    put(&mut s, id, HOME);
    gourd_server::survival::kill(&mut s, id);
    s.tick();
    assert!(s.players[&id].dead);
    s.leave(id);
    bot = join(&mut s, "Tester");
    id = bot.entity_id;
    send(&mut s, id, Packet::new(c2s::CLIENT_COMMAND).varint(0));
    s.tick();
    assert!(!s.players[&id].dead && s.players[&id].vitals.health > 0.0);
    drop((s, bot));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Broken bytes in every state before the game, and connections that never say anything.
#[test]
fn garbage_before_the_game() {
    let s = TestServer::start(|_| {});
    let hello = |next: i32| {
        let mut out = vec![];
        let p = Packet::new(0).varint(gourd_data::PROTOCOL).string("x").u16(1).varint(next);
        gourd_protocol::frame::encode(&p.buf, None, &mut out);
        out
    };
    let frame = |p: Packet| {
        let mut out = vec![];
        gourd_protocol::frame::encode(&p.buf, None, &mut out);
        out
    };
    let mut d = Dice(3);
    let mut all: Vec<Vec<u8>> = vec![
        vec![0xFF; 16],                        // a length that never ends
        vec![0xFF, 0xFF, 0xFF, 0xFF, 0x07, 0], // 2 GB
        vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 0], // negative
        vec![0; 64],                           // empty packets
        vec![0xFE, 0x01, 0xFA],                // a very old client
        hello(0),
        hello(7),
        hello(-1),
        [hello(1), frame(Packet::new(9))].concat(),
        [hello(1), vec![0xFF; 9]].concat(),
        [hello(2), frame(Packet::new(3))].concat(), // done before it began
        [hello(2), frame(Packet::new(1).varint(i32::MAX))].concat(),
        [hello(2), frame(Packet::new(0).varint(i32::MAX).bytes(b"abc"))].concat(),
        [hello(2), frame(Packet::new(0).string("a b\nc").u128(0))].concat(),
        [hello(2), frame(Packet::new(0).string("").u128(0))].concat(),
        [hello(2), frame(Packet::new(0).string("Name").u128(0)), vec![0xFF; 40]].concat(),
    ];
    for _ in 0..60 {
        let start = if d.one_in(2) { hello(1 + d.below(3) as i32) } else { vec![] };
        let noise = (0..d.below(80)).map(|_| d.next() as u8).collect();
        all.push([start, noise].concat());
    }
    let silent: Vec<TcpStream> = (0..100).map(|_| TcpStream::connect(s.addr).unwrap()).collect();
    for bytes in all {
        let mut c = TcpStream::connect(s.addr).unwrap();
        let _ = c.write_all(&bytes);
        let _ = c.shutdown(std::net::Shutdown::Write);
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        // whatever it answers, it hangs up
        let mut answer = vec![];
        let end = c.read_to_end(&mut answer);
        assert!(end.is_ok() || end.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset), "still open after {bytes:?}");
    }
    let mut b = Bot::join(s.addr, "Alice").unwrap();
    b.chat("fine");
    b.wait_message("fine").unwrap();
    drop(silent);
}

#[test]
fn full_servers_refuse() {
    let s = TestServer::start(|c| c.max_players = 1);
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let e = Bot::join(s.addr, "Bob").err().or_else(|| a.wait_message("Bob joined").err()).unwrap();
    assert!(e.to_string().contains("server_full"), "{e}");
    // somebody who is there already takes no second place
    Bot::join(s.addr, "Alice").unwrap();
}
