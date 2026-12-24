use gourd_bot::{Bot, TestServer, mock_services};
use gourd_data::packet::{play_c2s, play_s2c as s2c};
use gourd_protocol::{Nbt, Packet, Reader};
use gourd_server::commands::{ArgKind, Source};
use gourd_server::crypto;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

/// A node of the command tree as the client gets it.
#[derive(Debug)]
struct Node {
    flags: u8,
    children: Vec<usize>,
    redirect: Option<usize>,
    name: String,
    parser: String,
}
struct Tree(Vec<Node>, usize);
impl Tree {
    fn read(d: &[u8]) -> Tree {
        let mut r = Reader::new(d);
        let n = r.varint().unwrap();
        let nodes = (0..n).map(|_| {
            let flags = r.u8().unwrap();
            let count = r.varint().unwrap();
            let children = (0..count).map(|_| r.varint().unwrap() as usize).collect();
            let redirect = (flags & 8 != 0).then(|| r.varint().unwrap() as usize);
            let name = if flags & 3 > 0 { r.string(32767).unwrap().to_owned() } else { String::new() };
            let mut parser = String::new();
            if flags & 3 == 2 {
                parser = gourd_data::name_of("command_argument_type", r.varint().unwrap() as u16).to_owned();
                match parser.as_str() {
                    "integer" | "float" => {
                        let f = r.u8().unwrap();
                        (0..f.count_ones()).for_each(|_| assert!(r.i32().is_ok()));
                    }
                    "double" => {
                        let f = r.u8().unwrap();
                        (0..f.count_ones()).for_each(|_| assert!(r.f64().is_ok()));
                    }
                    "time" => {
                        let f = r.u8().unwrap();
                        (0..f.count_ones()).for_each(|_| assert!(r.i32().is_ok()));
                    }
                    "entity" => assert!(r.u8().unwrap() < 4),
                    "score_holder" => assert!(r.u8().unwrap() < 2),
                    "vec2" | "vec3" => drop(r.bool().unwrap()),
                    "loot_table" | "loot_modifier" | "loot_predicate" | "slot_source" | "context_int_provider" | "context_float_provider" => {
                        assert!(r.varint().unwrap() < gourd_data::registry("context_key_set").len() as i32)
                    }
                    "resource" | "resource_or_tag" | "resource_key" | "resource_or_tag_key" => {
                        let registry = gourd_data::strip_ns(r.string(100).unwrap()).to_owned();
                        assert!(registry.starts_with("worldgen/") || !gourd_data::registry(&registry).is_empty(), "{registry}");
                    }
                    _ => {}
                }
            }
            if flags & 16 != 0 {
                assert_eq!(gourd_data::name_of("command_suggestion_type", r.varint().unwrap() as u16), "ask_server");
            }
            Node { flags, children, redirect, name, parser }
        });
        let nodes: Vec<Node> = nodes.collect();
        let root = r.varint().unwrap() as usize;
        assert!(r.data.is_empty() && nodes[root].flags & 3 == 0);
        for n in &nodes {
            assert!(n.children.iter().chain(&n.redirect).all(|c| *c < nodes.len()));
            // siblings must have different names, the client drops the others
            let mut names: Vec<_> = n.children.iter().map(|c| &nodes[*c].name).collect();
            names.sort();
            names.dedup();
            assert_eq!(names.len(), n.children.len(), "{n:?}");
        }
        Tree(nodes, root)
    }
    fn get(&self, path: &str) -> Option<&Node> {
        path.split(' ').try_fold(&self.0[self.1], |n, name| {
            let n = n.redirect.map_or(n, |r| &self.0[r]);
            n.children.iter().map(|c| &self.0[*c]).find(|c| c.name == name)
        })
    }
}
fn last_tree(b: &Bot) -> Tree {
    Tree::read(&b.log.iter().rev().find(|p| p.0 == s2c::COMMANDS).unwrap().1)
}

fn suggest(b: &mut Bot, text: &str) -> (i32, i32, Vec<String>) {
    b.send(Packet::new(play_c2s::COMMAND_SUGGESTION).varint(7).string(text));
    let d = b.wait(s2c::COMMAND_SUGGESTIONS).unwrap();
    let mut r = Reader::new(&d);
    assert_eq!(r.varint().unwrap(), 7);
    let (start, len, n) = (r.varint().unwrap(), r.varint().unwrap(), r.varint().unwrap());
    (start, len, (0..n).map(|_| (r.string(300).unwrap().to_owned(), r.bool().unwrap()).0).collect())
}

/// Nobody else may do anything special.
fn with_operator_alice() -> TestServer {
    TestServer::with(
        |c| c.default_op_level = 0,
        |s| {
            let alice = gourd_server::auth::offline_profile("Alice");
            s.access.ops.push(gourd_server::access::Op { user: (&alice).into(), level: 4, bypasses_player_limit: false });
        },
    )
}

#[test]
fn commands_do_their_work() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    a.wait_message("Bob").unwrap();
    // block updates are only sent for chunks Bob already has
    b.wait_for(|id, d| (id == s2c::LEVEL_CHUNK_WITH_LIGHT && d.starts_with(&[0; 8])).then_some(())).unwrap();

    a.command("setblock 2 -60 2 oak_log[axis=x]");
    let log = b.wait_block((2, -60, 2)).unwrap();
    assert_eq!(gourd_data::prop(log, "axis"), Some("x"));
    a.command("fill 0 -60 4 2 -60 6 stone outline");
    a.wait_message("Successfully filled 9 block").unwrap();
    a.command("fill 0 -60 4 2 -60 6 glass replace stone");
    a.wait_message("Successfully filled 9 block").unwrap();
    a.command("clone 0 -60 4 2 -60 6 0 -58 4");
    a.wait_message("Successfully cloned 9 block").unwrap();
    a.command("setblock 0 -58 4 glass");
    a.wait_message("Could not set the block").unwrap();
    a.command("fill 0 -60 0 1000 0 1000 stone");
    a.wait_message("Too many blocks").unwrap();
    a.command("setblock 100000 0 0 stone");
    a.wait_message("not loaded").unwrap();

    a.command("give Bob diamond_sword[damage=3,custom_name=\"Pointy\"] 2");
    let slot = b.wait_for(|id, d| (id == s2c::CONTAINER_SET_SLOT || id == s2c::CONTAINER_SET_CONTENT).then(|| d.clone())).unwrap();
    assert!(slot.windows(6).any(|w| w == b"Pointy"));
    a.command("clear Bob diamond_sword 0");
    a.wait_message("Found 2").unwrap();
    a.command("clear @a[name=Bob] diamond_sword 1");
    a.wait_message("Removed 1").unwrap();
    a.command("clear Bob");
    a.wait_message("Removed 1").unwrap();

    a.command("tp Bob 5 -60 5 90 0");
    b.wait(s2c::PLAYER_POSITION).unwrap();
    assert_eq!(b.pos, [5.5, -60.0, 5.5]);
    a.command("tp @s Bob");
    a.wait(s2c::PLAYER_POSITION).unwrap();
    assert_eq!(a.pos, b.pos);
    a.command("tp ~ ~2 ~");
    a.wait(s2c::PLAYER_POSITION).unwrap();
    assert_eq!(a.pos, [5.5, -58.0, 5.5]);

    a.command("time set noon");
    a.wait_message("noon").unwrap();
    a.command("gamerule advance_time false");
    a.wait_message("advance_time is now set to false").unwrap();
    a.command("time query day repetition");
    a.wait_message("0").unwrap();
    a.command("gamerule random_tick_speed -1");
    a.wait_message("must not be less than").unwrap();
    a.command("difficulty hard");
    b.wait(s2c::CHANGE_DIFFICULTY).unwrap();

    a.command("title Bob title {text:\"Hi\",color:gold}");
    let t = b.wait(s2c::SET_TITLE_TEXT).unwrap();
    assert!(format!("{:?}", Nbt::read_network(&mut Reader::new(&t)).unwrap()).contains("gold"));
    a.command("tellraw @a [\"one \",{\"text\":\"two\",\"bold\":true}]");
    b.wait_message("two").unwrap();
    a.command("playsound entity.pig.ambient master @a");
    b.wait(s2c::SOUND).unwrap();
    a.command("particle flame ~ ~ ~ 1 1 1 0 10");
    b.wait(s2c::LEVEL_PARTICLES).unwrap();
    a.command("msg Bob psst");
    b.wait_message("Alice whispers to you: psst").unwrap();
    a.command("xp set Bob 5 levels");
    b.wait(s2c::SET_EXPERIENCE).unwrap();
    a.command("list");
    a.wait_message("There are 2 of a max of").unwrap();
    a.command("kick Bob be nice");
    assert!(b.idle(3000).unwrap_err().to_string().contains("be nice"));
}

#[test]
fn errors_point_at_the_mistake() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    for (line, message, at) in [
        ("give Alice nothing", "Unknown item", "ive Alice "),
        ("give Alice stone x", "Expected integer", "ice stone "),
        ("gamemode", "Unknown or incomplete command", "gamemode"),
        ("time set noon now", "Incorrect argument", "set noon "),
        ("tp Alice 1 2", "Incorrect argument", "p Alice 1 "),
    ] {
        a.command(line);
        a.wait_message(message).unwrap();
        a.wait_message(at).unwrap();
    }
    a.command("nope");
    a.wait_message("Unknown or incomplete command").unwrap();
    a.command("kill Nobody");
    a.wait_message("No player was found").unwrap();
    // hostile input must do no harm
    for line in ["give @a[", "tellraw @a {", "tp ^ ^", "fill ~ ~ ~ ~ ~ ~ é", "\u{1F600} \u{1F600}", "execute", " ", ""] {
        a.command(line);
    }
    let (_, _, found) = suggest(&mut a, "/\u{1F600} \u{1F600}");
    assert!(found.is_empty());
}

#[test]
fn permissions_tree_and_suggestions() {
    let s = with_operator_alice();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    a.wait_message("Bob").unwrap();
    b.idle(200).unwrap();

    let (ops, all) = (last_tree(&a), last_tree(&b));
    assert!(all.get("help").is_some() && all.get("msg targets message").is_some() && all.get("gamemode").is_none());
    let count = ops.get("give targets item count").unwrap();
    assert_eq!((count.parser.as_str(), count.flags & 4), ("integer", 4));
    // the item is where the command may already end
    assert!(ops.get("give targets item").unwrap().flags & 4 != 0 && ops.get("give targets").unwrap().flags & 4 == 0);
    assert!(ops.get("tp").unwrap().redirect.is_some() && ops.get("tp targets location").is_some());
    let level = |b: &Bot| b.log.iter().rev().find(|p| p.0 == s2c::ENTITY_EVENT && p.1[4] >= 24).unwrap().1[4];
    assert_eq!((level(&a), level(&b)), (28, 24));

    b.command("gamemode creative");
    b.wait_message("Unknown or incomplete command").unwrap();
    b.command("msg @a hi");
    b.wait_message("selector").unwrap();
    a.command("op Bob 2");
    let t = b.wait(s2c::COMMANDS).unwrap();
    assert!(Tree::read(&t).get("gamemode").is_some() && Tree::read(&t).get("op").is_none());
    b.command("seed");
    b.wait_message("Seed").unwrap();

    assert_eq!(suggest(&mut a, "/deop b"), (6, 1, vec!["Bob".into()]));
    assert_eq!(suggest(&mut a, "/gamem").2, ["gamemode"]);
    assert_eq!(suggest(&mut a, "/give Bob diamond_sw"), (10, 10, vec!["minecraft:diamond_sword".into()]));
    assert!(suggest(&mut a, "/tp ").2.contains(&"@a".into()));
    a.command("deop Bob");
    let t = b.wait(s2c::COMMANDS).unwrap();
    assert!(Tree::read(&t).get("gamemode").is_none());
}

/// What operators choose in menus instead of typing it, and that the client stays aware of its rights.
#[test]
fn menus_of_operators() {
    let s = with_operator_alice();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    a.wait_message("Bob").unwrap();
    let mode = |m: i32| Packet::new(play_c2s::CHANGE_GAME_MODE).varint(m);
    let changed = |b: &mut Bot, m: i32| {
        let wanted = [&[3][..], &(m as f32).to_be_bytes()].concat();
        b.wait_for(|id, d| (id == s2c::GAME_EVENT && *d == wanted).then_some(())).unwrap();
    };
    // Bob may not, and gets no answer
    b.log.clear();
    b.send(mode(3));
    b.send(Packet::new(play_c2s::CHANGE_DIFFICULTY).varint(0));
    b.send(Packet::new(play_c2s::CLIENT_COMMAND).varint(2));
    b.idle(300).unwrap();
    assert!(!b.log.iter().any(|(id, d)| *id == s2c::GAME_RULE_VALUES || *id == s2c::GAME_EVENT && d[0] == 3));

    a.send(mode(3));
    changed(&mut a, 3);
    // spectators go to others and look through their eyes
    let bob = gourd_server::auth::offline_profile("Bob").uuid;
    a.send(Packet::new(play_c2s::TELEPORT_TO_ENTITY).uuid(bob));
    a.wait(s2c::PLAYER_POSITION).unwrap();
    a.send(Packet::new(play_c2s::SPECTATOR_ACTION).varint(b.entity_id + 1));
    let d = a.wait(s2c::SET_CAMERA).unwrap();
    assert_eq!(Reader::new(&d).varint().unwrap(), b.entity_id);
    a.send(mode(1));
    changed(&mut a, 1);
    a.send(mode(77));

    a.send(Packet::new(play_c2s::CHANGE_DIFFICULTY).varint(3));
    assert_eq!(b.wait(s2c::CHANGE_DIFFICULTY).unwrap()[0], 3);
    let rule = gourd_data::id_of("game_rule", "keep_inventory").unwrap() as i32;
    a.send(Packet::new(play_c2s::SET_GAME_RULE).varint(1).varint(rule).string("true"));
    a.wait_message("keep_inventory").unwrap();
    a.send(Packet::new(play_c2s::CLIENT_COMMAND).varint(2));
    let d = a.wait(s2c::GAME_RULE_VALUES).unwrap();
    let mut r = Reader::new(&d);
    let all: Vec<_> = (0..r.varint().unwrap()).map(|_| [0; 2].map(|_| r.string(100).unwrap().to_owned())).collect();
    assert!(all.contains(&["minecraft:keep_inventory".into(), "true".into()]) && r.data.is_empty());

    // a client that made its player anew is told again what it may do
    let level = |b: &mut Bot| b.wait_for(|id, d| (id == s2c::ENTITY_EVENT && d[4] >= 24).then(|| d[4])).unwrap();
    a.log.clear();
    a.command("execute in the_nether run tp @s 0 100 0");
    a.wait(s2c::RESPAWN).unwrap();
    assert_eq!(level(&mut a), 28);
    a.command("op Alice");
    a.wait_message("Nothing changed").unwrap();
}

#[test]
fn execute_goes_on_in_the_tree() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.idle(200).unwrap();
    let t = last_tree(&a);
    // after a part the client goes on at `execute`, after `run` at any command
    for path in [
        "execute as targets at targets run give targets item count",
        "execute if score target targetObjective matches range as targets",
        "execute store result score targets objective run data get entity target path",
        "execute positioned pos rotated rot anchored anchor in dimension on vehicle run execute align axes",
    ] {
        assert!(t.get(path).is_some(), "{path}");
    }
    let runs = |p: &str| t.get(p).unwrap().flags & 4 != 0;
    assert!(runs("execute if entity entities") && !runs("execute as targets") && !runs("execute run"));
    let mut found = |line: &str| suggest(&mut a, line).2;
    assert_eq!(found("/execute as @a at @s run give Alice diamond_sw"), ["minecraft:diamond_sword"]);
    assert!(found("/execute as @a at @s ").contains(&"facing".into()));
    assert_eq!(found("/execute if blo"), ["block", "blocks"]);
    assert_eq!(found("/execute as @s run execute as @s run gamem"), ["gamemode"]);
    assert_eq!(found("/execute in the_n"), ["minecraft:the_nether"]);
    a.command("scoreboard objectives add kills dummy");
    a.command("scoreboard players set Alice kills 3");
    assert_eq!(suggest(&mut a, "/execute if score Alice ki").2, ["kills"]);
    a.command("execute as @a[scores={kills=3}] run say I am @s");
    a.wait_message("I am Alice").unwrap();
}

#[test]
fn scores_bars_and_border_for_everyone() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    for line in [
        "scoreboard objectives add deaths deathCount {text:\"Deaths\"}",
        "scoreboard objectives add fell minecraft.custom:minecraft.deaths",
        "scoreboard objectives setdisplay sidebar deaths",
        "bossbar add x:bar \"The Bar\"",
        "bossbar set x:bar players @a",
        "team add red",
        "team modify red color red",
        "team join red Alice",
        "worldborder set 500",
    ] {
        a.command(line);
    }
    let bar = a.wait(s2c::BOSS_EVENT).unwrap();
    assert!(bar[16] == 0 && bar.windows(7).any(|w| w == b"The Bar"));
    a.command("bossbar set x:bar value 25");
    let bar = a.wait(s2c::BOSS_EVENT).unwrap();
    assert_eq!((bar[16], &bar[17..]), (2, &0.25f32.to_be_bytes()[..]));
    a.command("worldborder get");
    a.wait_message("currently 500 block").unwrap();
    a.command("kill Alice");
    a.wait_for(|id, d| (id == s2c::SET_SCORE && d.starts_with(b"\x05Alice\x06deaths\x01")).then_some(())).unwrap();
    a.command("scoreboard players get Alice fell");
    a.wait_message("Alice has 1 [fell]").unwrap();

    // who comes later hears about all of it
    let b = Bot::join(s.addr, "Bob").unwrap();
    let mut b = b;
    b.idle(300).unwrap();
    let has = |id: i32, part: &[u8]| b.log.iter().any(|p| p.0 == id && p.1.windows(part.len()).any(|w| w == part));
    assert!(has(s2c::SET_OBJECTIVE, b"deaths") && !has(s2c::SET_OBJECTIVE, b"fell"));
    assert!(has(s2c::SET_DISPLAY_OBJECTIVE, b"\x01\x06deaths") && has(s2c::SET_SCORE, b"Alice"));
    assert!(has(s2c::SET_PLAYER_TEAM, b"red") && has(s2c::INITIALIZE_BORDER, &500f64.to_be_bytes()));
    assert!(!has(s2c::BOSS_EVENT, b"The Bar"));
}

#[test]
fn command_blocks_are_for_operators() {
    let s = with_operator_alice();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    a.wait_message("Bob").unwrap();
    b.wait_for(|id, d| (id == s2c::LEVEL_CHUNK_WITH_LIGHT && d.starts_with(&[0; 8])).then_some(())).unwrap();
    a.command("setblock 2 -60 2 command_block");
    b.wait_block((2, -60, 2)).unwrap();
    let edit = |b: &mut Bot, line: &str| {
        let p = Packet::new(play_c2s::SET_COMMAND_BLOCK).pos((2, -60, 2)).string(line);
        b.send(p.varint(2).u8(1 | 4)); // impulse, tracks output, needs no redstone
    };
    edit(&mut b, "say from Bob");
    b.idle(300).unwrap();
    edit(&mut a, "say from Alice");
    a.wait_message("from Alice").unwrap();
    assert!(!b.log.iter().any(|p| p.0 == s2c::SYSTEM_CHAT && p.1.windows(8).any(|w| w == b"from Bob")));
}

#[test]
fn bans_and_whitelist() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    a.command("ban Bob griefing");
    assert!(b.idle(3000).unwrap_err().to_string().contains("banned"));
    a.wait_message("Banned Bob").unwrap();
    let refused = |name| Bot::join(s.addr, name).err().unwrap().to_string();
    assert!(refused("Bob").contains("griefing"));
    a.command("banlist");
    a.wait_message("Bob was banned by Alice: griefing").unwrap();
    a.command("pardon Bob");
    a.wait_message("Unbanned").unwrap();
    drop(Bot::join(s.addr, "Bob").unwrap());

    a.command("whitelist add Alice");
    a.command("whitelist on");
    a.wait_message("now turned on").unwrap();
    assert!(refused("Bob").contains("not_whitelisted"));
    a.command("whitelist add Bob");
    a.wait_message("Added Bob").unwrap();
    Bot::join(s.addr, "Bob").unwrap();
    a.command("ban-ip 127.0.0.1");
    assert!(a.idle(3000).unwrap_err().to_string().contains("ip_banned"));
    assert!(refused("Alice").contains("banned_ip"));
}

#[test]
fn commands_of_plugins() {
    let (tx, rx) = std::sync::mpsc::sync_channel(20);
    let s = TestServer::with(
        |_| {},
        |s| {
            let opt = |k| ArgKind::Optional(Box::new(k));
            let handler = Arc::new(move |s: &mut gourd_server::Server, src: Source, args: Vec<String>| {
                s.reply(src, "ran");
                tx.send(args).unwrap();
            });
            let c = &mut s.commands;
            let args = vec![
                ("who".into(), ArgKind::Player),
                ("what".into(), opt(ArgKind::Choice(vec!["slow".into(), "fast".into()]))),
                ("why".into(), opt(ArgKind::Text)),
            ];
            c.register_dynamic("launch".into(), "Launches a player".into(), 0, args, handler.clone());
            c.register_dynamic("heal".into(), "Heals".into(), 0, vec![("player".into(), opt(ArgKind::Player))], handler.clone());
            c.register_dynamic("gone".into(), String::new(), 0, vec![], handler.clone());
            c.unregister("gone");
            let wrong = vec![("a".into(), opt(ArgKind::Int)), ("b".into(), ArgKind::Int)];
            c.register_dynamic("wrong".into(), String::new(), 0, wrong, handler);
        },
    );
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.idle(200).unwrap();
    let t = last_tree(&a);
    assert!(t.get("gone").is_none() && t.get("wrong").is_none());
    let runs = |p| t.get(p).unwrap().flags & 4 != 0;
    assert!(runs("heal") && runs("heal player") && !runs("launch") && runs("launch who") && runs("launch who fast") && runs("launch who slow why"));
    let mut run = |line: &str| {
        a.command(line);
        rx.recv_timeout(Duration::from_secs(5)).unwrap()
    };
    assert_eq!(run("heal"), [""; 0]);
    assert_eq!(run("heal alice"), ["Alice"]);
    assert_eq!(run("launch @p"), ["Alice"]);
    assert_eq!(run("launch Alice fast because I can"), ["Alice", "fast", "because I can"]);
    a.command("launch Alice sideways");
    a.wait_message("Incorrect argument").unwrap();
    a.command("help launch");
    a.wait_message("/launch <who>").unwrap();
}

#[test]
fn wrong_entities_are_refused() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("summon item");
    a.wait_message("Unable to summon entity").unwrap();
    a.command("kill @e[type=!player]");
    a.wait_message("No entity was found").unwrap();
}

#[test]
fn online_mode() {
    let (url, sessions) = mock_services();
    let s = TestServer::start(|c| {
        c.online_mode = true;
        c.prevent_proxy_connections = true;
        c.discovery_url = url;
    });
    let mut a = Bot::join_as(s.addr, "Tester", |id| sessions.send(id.into()).unwrap()).unwrap();
    // name, id and skin come from the service, over the encrypted connection
    let info = a.log.iter().find(|p| p.0 == s2c::PLAYER_INFO_UPDATE).unwrap().1.clone();
    assert!(info.windows(8).any(|w| w == b"c2tpbg==") && info.windows(4).any(|w| w == [0x06, 0x9a, 0x79, 0xf4]));
    a.command("op notch");
    a.wait_message("Made Notch a server operator").unwrap();
    a.command("op missing");
    a.wait_message("That player does not exist").unwrap();
    let e = Bot::join_as(s.addr, "Tester", |_| sessions.send("another".into()).unwrap()).err().unwrap();
    assert!(e.to_string().contains("unverified_username"), "{e}");
    // someone in the middle who swaps the key fails the signature check
    let x = crypto::KeyExchange::new();
    let (key, signature, _) = crypto::answer(&crypto::KeyExchange::new().public_key(), x.salt, "Tester", gourd_data::PROTOCOL).unwrap();
    assert!(x.finish(&key, "Tester", &signature, gourd_data::PROTOCOL).is_err());
}

#[test]
fn floods_are_kicked() {
    let s = TestServer::start(|c| c.max_packets_per_second = 100);
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.idle(1000).unwrap();
    for _ in 0..2000 {
        a.use_item();
    }
    assert!(a.idle(5000).is_err());
    Bot::join(s.addr, "Bob").unwrap();
}

#[test]
fn status_and_remote_console() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let s = TestServer::start(|c| {
        c.rcon_address = format!("127.0.0.1:{port}");
        c.rcon_password = "secret".into();
    });
    let _a = Bot::join(s.addr, "Alice").unwrap();
    let status = Bot::status(s.addr).unwrap();
    let v: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!((&v["players"]["online"], &v["players"]["sample"][0]["name"]), (&1.into(), &"Alice".into()));
    assert_eq!(v["version"]["protocol"], gourd_data::PROTOCOL);

    let mut ask = {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        move |id: i32, kind: i32, text: &str| -> (i32, String) {
            let mut out = (text.len() as i32 + 10).to_le_bytes().to_vec();
            out.extend(id.to_le_bytes().into_iter().chain(kind.to_le_bytes()).chain(text.bytes()).chain([0, 0]));
            sock.write_all(&out).unwrap();
            let mut n = [0; 4];
            sock.read_exact(&mut n).unwrap();
            let mut b = vec![0; i32::from_le_bytes(n) as usize];
            sock.read_exact(&mut b).unwrap();
            (i32::from_le_bytes(b[..4].try_into().unwrap()), String::from_utf8(b[8..b.len() - 2].to_vec()).unwrap())
        }
    };
    assert_eq!(ask(5, 3, "secret").0, 5);
    assert_eq!(ask(6, 2, "list"), (6, "There are 1 of a max of 20 players online: Alice".into()));
    assert!(ask(7, 2, "op Alice 1").1.contains("operator"));
}
