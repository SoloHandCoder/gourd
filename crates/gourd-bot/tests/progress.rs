//! Advancements, statistics and maps. The tests tick the server themselves and see what a client gets.
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{block, component, item};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader};
use gourd_server::{Config, Server};
use gourd_server::progress::{Kind, Stat, TREE};
use gourd_world::Dim;
use std::path::PathBuf;
use std::time::Duration;

const W: Dim = Dim::Overworld;

/// A folder for a world, gone after the test.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gourd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
    fn config(&self) -> Config {
        let mut c = TestServer::config();
        c.gamemode = "survival".into();
        c.world_dir = self.0.to_string_lossy().into_owned();
        c
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Rig {
    s: Server,
    bot: Bot,
}
impl Rig {
    fn new(config: Config) -> Rig {
        let mut s = Server::start(config).unwrap();
        let addr = s.addr;
        let t = std::thread::spawn(move || Bot::join(addr, "Ann").unwrap());
        while !t.is_finished() {
            s.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut r = Rig { s, bot: t.join().unwrap() };
        r.settle();
        r
    }
    fn survival() -> Rig {
        let mut c = TestServer::config();
        c.gamemode = "survival".into();
        Self::new(c)
    }
    /// Lets packets reach the server and the answers come back, and returns everything received.
    fn settle(&mut self) -> Vec<(i32, bytes::Bytes)> {
        for _ in 0..2 {
            self.bot.send(Packet::new(c2s::PING_REQUEST).i64(0));
            let before = self.bot.log.len();
            for tries in 0.. {
                assert!(tries < 2000, "no answer");
                self.s.tick();
                self.bot.idle(3).unwrap();
                if self.bot.log[before..].iter().any(|p| p.0 == s2c::PONG_RESPONSE) {
                    break;
                }
            }
        }
        std::mem::take(&mut self.bot.log)
    }
    fn hold(&mut self, item: ItemStack) {
        let slot = self.s.players[&self.bot.entity_id].inventory.hand_slot(0);
        self.s.set_slot(self.bot.entity_id, slot, item);
    }
    fn stat(&self, kind: Kind, value: u16) -> i32 {
        self.s.players[&self.bot.entity_id].progress.stats.get(Stat::new(kind, value))
    }
    fn done(&self, name: &str) -> bool {
        self.s.players[&self.bot.entity_id].progress.is_done(TREE.find(name).unwrap())
    }
}

/// An advancement packet: is it the first, which advancements are new, whose progress it has.
#[derive(Debug, Default)]
struct News {
    first: bool,
    added: Vec<String>,
    removed: Vec<String>,
    met: Vec<(String, usize)>,
}
fn news(packets: &[(i32, bytes::Bytes)]) -> Vec<News> {
    let read = |d: &bytes::Bytes| {
        let mut r = Reader::new(d);
        let id = |r: &mut Reader| r.string(200).unwrap().to_owned();
        let mut n = News { first: r.bool().unwrap(), ..Default::default() };
        for _ in 0..r.varint().unwrap() {
            n.added.push(id(&mut r));
            r.option(|r| r.string(200).map(drop)).unwrap();
            if r.bool().unwrap() {
                (0..2).for_each(|_| assert!(Nbt::read_network(&mut r).unwrap().is_some()));
                // icons in the tests' part of the tree have no components
                assert!(r.varint().unwrap() > 0 && r.varint().unwrap() > 0);
                assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (0, 0));
                assert!((0..3).contains(&r.varint().unwrap()));
                if r.i32().unwrap() & 1 != 0 {
                    id(&mut r);
                }
                assert!(r.f32().unwrap() >= 0.0 && r.f32().unwrap() >= 0.0);
            }
            for _ in 0..r.varint().unwrap() {
                (0..r.varint().unwrap()).for_each(|_| drop(id(&mut r)));
            }
            r.bool().unwrap();
        }
        n.removed = (0..r.varint().unwrap()).map(|_| id(&mut r)).collect();
        for _ in 0..r.varint().unwrap() {
            let name = id(&mut r);
            let mut met = 0;
            for _ in 0..r.varint().unwrap() {
                id(&mut r);
                met += r.option(|r| r.i64()).unwrap().is_some() as usize;
            }
            n.met.push((name, met));
        }
        r.bool().unwrap();
        assert!(r.data.is_empty());
        n
    };
    packets.iter().filter(|p| p.0 == s2c::UPDATE_ADVANCEMENTS).map(|p| read(&p.1)).collect()
}
fn messages(packets: &[(i32, bytes::Bytes)]) -> String {
    let texts = packets.iter().filter(|p| p.0 == s2c::SYSTEM_CHAT).map(|p| Nbt::read_network(&mut Reader::new(&p.1)));
    texts.map(|t| format!("{t:?}\n")).collect()
}

#[test]
fn an_advancement_from_the_item_to_the_file() {
    let dir = Folder::new("advancements");
    let mut r = Rig::new(dir.config());
    r.hold(ItemStack::new(item::CRAFTING_TABLE, 1));
    let got = r.settle();
    let n = news(&got);
    assert!(n.iter().all(|n| !n.first && n.removed.is_empty()));
    assert!(n.iter().any(|n| n.added.contains(&"minecraft:story/mine_stone".into()) && n.met.contains(&("minecraft:story/root".into(), 1))), "{n:?}");
    assert!(!messages(&got).contains("chat.type.advancement"), "the root is not announced");
    // getting stone announces the next one and teaches recipes
    r.hold(ItemStack::new(item::COBBLESTONE, 1));
    let got = r.settle();
    assert!(messages(&got).contains("chat.type.advancement.task") && messages(&got).contains("advancements.story.mine_stone.title"));
    assert!(r.done("story/mine_stone") && !r.done("story/upgrade_tools"));
    assert!(got.iter().any(|p| p.0 == s2c::RECIPE_BOOK_ADD));
    let book = &r.s.players[&r.bot.entity_id].progress.recipes;
    assert!(book.known.contains("furnace") && !book.known.contains("chest"));

    // choosing a tab, and closing the screen
    r.bot.send(Packet::new(c2s::SEEN_ADVANCEMENTS).varint(0).string("minecraft:story/root"));
    let got = r.settle();
    let tab = got.iter().find(|p| p.0 == s2c::SELECT_ADVANCEMENTS_TAB).expect("the tab is confirmed");
    assert_eq!(Reader::new(&tab.1).option(|r| r.string(100).map(str::to_owned)).unwrap().unwrap(), "minecraft:story/root");
    r.bot.send(Packet::new(c2s::SEEN_ADVANCEMENTS).varint(1));
    r.settle();
    let uuid = r.s.players[&r.bot.entity_id].profile.uuid;
    r.s.save_all();
    drop(r);
    let file = dir.0.join(format!("players/advancements/{uuid}.json"));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(saved["minecraft:story/mine_stone"]["done"], true);
    assert!(saved["minecraft:story/mine_stone"]["criteria"]["get_stone"].is_string());

    let mut r = Rig::new(dir.config());
    r.settle();
    assert!(r.done("story/mine_stone"));
    assert!(r.s.players[&r.bot.entity_id].progress.recipes.known.contains("furnace"));
}

#[test]
fn the_command() {
    let mut r = Rig::survival();
    let mut run = |line: &str| {
        let out = r.s.run_captured(line);
        (out.trim().to_owned(), r.settle())
    };
    let out = run("advancement grant Ann only story/iron_tools").0;
    assert!(out.starts_with("Granted the advancement ") && out.ends_with(" to Ann"), "{out}");
    assert!(run("advancement grant Ann only story/iron_tools").0.contains("already have it"));
    assert!(run("advancement grant Ann until story/iron_tools").0.starts_with("Granted 5 advancements to Ann"));
    assert!(run("advancement revoke Ann from story/upgrade_tools").0.starts_with("Revoked "));
    assert!(run("advancement grant Ann only minecraft:adventure/adventuring_time minecraft:desert").0.starts_with("Granted criterion 'minecraft:desert'"));
    assert!(run("advancement grant Ann only story/root nonsense").0.contains("does not contain the criterion 'nonsense'"));
    assert!(run("advancement grant Ann only story/nonsense").0.contains("Unknown advancement"));
    assert!(run("give @a[advancements={story/mine_stone=true,adventure/adventuring_time={minecraft:desert=true}}] stone").0.starts_with("Gave 1"));
    assert!(!run("give @a[advancements={story/iron_tools=true}] stone").0.starts_with("Gave 1"));
    let (out, got) = run("advancement grant Ann everything");
    assert!(out.contains(&format!("{} advancements to Ann", TREE.all.len())), "{out}");
    assert!(got.iter().any(|p| p.0 == s2c::UPDATE_ADVANCEMENTS));
    assert!(run("advancement revoke Ann everything").0.starts_with("Revoked"));
    assert!(!r.done("story/root") && !r.done("adventure/root"));
}

#[test]
fn statistics() {
    let mut r = Rig::survival();
    let (x, y, z) = (2, -61, 2);
    r.hold(ItemStack::new(item::DIAMOND_SHOVEL, 1));
    r.s.set_block(W, (x, y, z), gourd_data::state::SAND);
    r.settle();
    r.bot.dig(0, (x, y, z), 1);
    (0..40).for_each(|_| r.s.tick());
    r.bot.dig(3, (x, y, z), 1);
    (0..20).for_each(|_| r.s.tick());
    r.settle();
    assert_eq!((r.stat(Kind::Mined, block::SAND), r.stat(Kind::Used, item::DIAMOND_SHOVEL)), (1, 1));
    // drop it: thrown out once, counted by the item and as an event
    r.bot.dig(5, (0, 0, 0), 0);
    r.settle();
    let custom = |n: &str| Stat::custom(n);
    let get = |r: &Rig, s| r.s.players[&r.bot.entity_id].progress.stats.get(s);
    assert_eq!((r.stat(Kind::Dropped, item::DIAMOND_SHOVEL), get(&r, custom("drop"))), (1, 1));
    assert!(get(&r, custom("play_time")) > 60);
    r.settle();
    r.bot.send(Packet::new(c2s::CLIENT_COMMAND).varint(1));
    let got = r.settle();
    let d = &got.iter().find(|p| p.0 == s2c::AWARD_STATS).expect("statistics").1;
    let mut p = Reader::new(d);
    let list: Vec<[i32; 3]> = (0..p.varint().unwrap()).map(|_| [p.varint().unwrap(), p.varint().unwrap(), p.varint().unwrap()]).collect();
    assert!(p.data.is_empty() && list.contains(&[Kind::Mined as i32, block::SAND as i32, 1]), "{list:?}");
    let json = r.s.players[&r.bot.entity_id].progress.stats.to_json();
    assert_eq!(json["stats"]["minecraft:mined"]["minecraft:sand"], 1);
}

/// Fields of a map packet: id, scale, locked, number of markers, patch size.
fn map_packet(d: &[u8]) -> (i32, u8, bool, Option<i32>, (u8, u8, usize)) {
    let mut r = Reader::new(d);
    let (id, scale, locked) = (r.varint().unwrap(), r.u8().unwrap(), r.bool().unwrap());
    let marks = r.option(|r| {
        let n = r.varint()?;
        for _ in 0..n {
            r.varint()?;
            r.take(3)?;
            r.option(|r| Nbt::read_network(r).map(drop))?;
        }
        Ok(n)
    });
    let w = r.u8().unwrap();
    let patch = if w == 0 {
        (0, 0, 0)
    } else {
        let h = r.u8().unwrap();
        r.take(2).unwrap();
        (w, h, r.byte_array(16384).unwrap().len())
    };
    assert!(r.data.is_empty());
    (id, scale, locked, marks.unwrap(), patch)
}

#[test]
fn drawing_scaling_and_locking_a_map() {
    let dir = Folder::new("maps");
    let mut r = Rig::new(dir.config());
    let me = r.bot.entity_id;
    r.hold(ItemStack::new(item::MAP, 1));
    r.settle();
    r.bot.use_item();
    let got = r.settle();
    let held = |r: &Rig| r.s.players[&r.bot.entity_id].inventory.held().clone();
    let map = held(&r);
    assert_eq!((map.id, map.varint_component(component::MAP_ID)), (item::FILLED_MAP, Some(0)));
    let first = map_packet(&got.iter().find(|p| p.0 == s2c::MAP_ITEM_DATA).expect("the map is sent").1);
    assert_eq!(first, (0, 0, false, Some(1), (128, 128, 16384)));
    (0..40).for_each(|_| r.s.tick());
    r.settle();
    r.settle();
    let quiet = r.settle();
    assert!(quiet.iter().all(|p| p.0 != s2c::MAP_ITEM_DATA), "nothing changes any more");

    // the table makes a wider map, which gets its own picture
    r.s.set_block(W, (1, -60, 1), gourd_data::block_by_name("cartography_table").unwrap().default);
    r.bot.click_block((1, -60, 1), 1);
    let got = r.settle();
    let window = Reader::new(&got.iter().find(|p| p.0 == s2c::OPEN_SCREEN).expect("a window").1).varint().unwrap();
    r.s.set_slot(me, 9, ItemStack::new(item::PAPER, 1));
    r.s.set_slot(me, 10, ItemStack::new(item::GLASS_PANE, 1));
    // window slots: 0-2 of the table, 3-29 the inventory, 30-38 the hotbar
    let click = |r: &mut Rig, slot: i16| {
        r.bot.send(Packet::new(c2s::CONTAINER_CLICK).varint(window).varint(0).i16(slot).u8(0).varint(1).varint(0).bool(false));
        r.settle();
    };
    let slot = 30 + r.s.players[&me].inventory.selected as i16;
    for s in [slot, 3, 2] {
        click(&mut r, s);
    }
    let maps = |r: &Rig| -> Vec<Option<i32>> {
        let all = &r.s.players[&r.bot.entity_id].inventory.slots;
        all.iter().filter(|i| i.id == item::FILLED_MAP).map(|i| i.varint_component(component::MAP_ID)).collect()
    };
    assert_eq!(maps(&r), [Some(1)]);
    let at = r.s.players[&me].inventory.slots.iter().position(|i| i.id == item::FILLED_MAP).unwrap() as i16;
    for s in [at - 6, 4, 2] {
        click(&mut r, s);
    }
    assert_eq!(maps(&r), [Some(2)]);
    r.s.save_all();
    let read = |id: i32| r.s.storage.read_file(&format!("data/minecraft/maps/{id}.dat")).unwrap().unwrap().get("data").unwrap().clone();
    let state = |id| (read(id).i64("scale"), read(id).i64("locked"), read(id).i64("xCenter"));
    assert_eq!([state(0), state(1), state(2)], [(Some(0), Some(0), Some(0)), (Some(1), Some(0), Some(64)), (Some(1), Some(1), Some(64))]);
    let Some(Nbt::ByteArray(colors)) = read(0).get("colors").cloned() else { panic!() };
    // grass everywhere near the player
    assert!(colors[64 * 128 + 60] / 4 == 1, "{}", colors[64 * 128 + 60]);
    assert!(dir.0.join("data/minecraft/maps/last_id.dat").exists());
}

#[test]
fn banners_on_maps() {
    let mut r = Rig::survival();
    r.hold(ItemStack::new(item::MAP, 1));
    r.settle();
    r.bot.use_item();
    r.settle();
    let banner = gourd_data::block_by_name("red_banner").unwrap().default;
    r.s.set_block(W, (1, -60, 1), banner);
    r.settle();
    let marks = |r: &mut Rig| {
        r.bot.click_block((1, -60, 1), 1);
        (0..6).for_each(|_| r.s.tick());
        let got = r.settle();
        got.iter().filter(|p| p.0 == s2c::MAP_ITEM_DATA).filter_map(|p| map_packet(&p.1).3).next_back()
    };
    assert_eq!((marks(&mut r), marks(&mut r)), (Some(2), Some(1)));
}
