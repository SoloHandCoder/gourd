//! Broken and bad plugins: the server and the other plugins must not suffer.
use gourd_bot::{Bot, TestServer};
use gourd_data::{item, packet::play_c2s as c2s, packet::play_s2c as s2c, state};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};

mod wasm;
use wasm::Folder;

fn start(name: &str, plugins: &[&str]) -> Option<(Folder, TestServer, Bot)> {
    let f = Folder::new(name, plugins)?;
    let grant: toml::Table = "listen = [\"tcp:0\"]\nconnect = [\"127.0.0.1\"]".parse().unwrap();
    let s = TestServer::start(|c| {
        f.config()(c);
        c.plugins.insert("Hostile".into(), grant.into());
    });
    let a = Bot::join(s.addr, "Alice").unwrap();
    Some((f, s, a))
}
/// Runs a command and waits for a message, however long the plugin may block the server.
#[track_caller]
fn ask(b: &mut Bot, command: &str, answer: &str) {
    b.command(command);
    say(b, answer);
}
fn plain(packet: &[u8]) -> String {
    Text::from_nbt(&Nbt::read_network(&mut Reader::new(packet)).unwrap().unwrap()).to_plain()
}
#[track_caller]
fn say(b: &mut Bot, text: &str) {
    if b.wait_message(text).or_else(|_| b.wait_message(text)).is_err() {
        let chat = b.log.iter().filter(|p| p.0 == s2c::SYSTEM_CHAT).map(|p| plain(&p.1));
        panic!("no {text:?}; chat was {:#?}", chat.collect::<Vec<_>>());
    }
}
#[track_caller]
fn silent(b: &mut Bot, text: &str) {
    b.log.clear();
    b.idle(400).unwrap();
    assert!(!b.log.iter().any(|p| p.0 == s2c::SYSTEM_CHAT && String::from_utf8_lossy(&p.1).contains(text)), "{text} was said");
}
/// Item and count in a slot of the player's inventory, from the next packet that has all of it.
fn slot(b: &mut Bot, slot: usize) -> (u16, i32) {
    let d = b.wait(s2c::CONTAINER_SET_CONTENT).unwrap();
    let mut r = Reader::new(&d);
    let (_window, _state, n) = (r.varint().unwrap(), r.varint().unwrap(), r.varint().unwrap());
    let mut item = || match r.varint().unwrap() {
        0 => (0, 0),
        count => {
            let id = r.varint().unwrap();
            assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (0, 0), "only plain items");
            (id as u16, count)
        }
    };
    (0..n).map(|_| item()).nth(slot).unwrap()
}

#[test]
fn time_is_limited() {
    let Some((_f, _s, mut a)) = start("time", &["hostile", "other"]) else { return };
    // boxes that are nowhere, or everywhere
    ask(&mut a, "x sky", "sky done");
    ask(&mut a, "x strip", "strip done");
    // work of the server counts too
    for what in ["random", "disk"] {
        a.command(&format!("x {what}"));
        say(&mut a, "endless loop");
        ask(&mut a, "plugin reload hostile", "Reloaded Hostile");
    }
    // many calls that are each short enough
    a.command("x timers");
    say(&mut a, "all the time");
    ask(&mut a, "other", "other is here");
}

#[test]
fn memory_is_limited() {
    let Some((_f, _s, mut a)) = start("hoard", &["hostile", "raw", "other"]) else { return };
    a.command("x store");
    say(&mut a, "store done");
    for what in ["timers", "bars"] {
        a.command(&format!("raw {what}"));
        say(&mut a, "crashed and was turned off");
        ask(&mut a, "plugin reload raw", "Reloaded Raw");
    }
    ask(&mut a, "x reloads", "reloads done");
    a.log.clear();
    ask(&mut a, "other", "other is here");
    assert!(a.log.len() < 5000, "{}", a.log.len());
}

#[test]
fn broken_messages() {
    let Some((_f, _s, mut a)) = start("raw", &["raw", "other"]) else { return };
    for what in ["config", "player", "time", "timer0", "garbage"] {
        ask(&mut a, &format!("raw {what}"), &format!("{what} done"));
    }
    // some of the garbage is a worker, which can't work
    ask(&mut a, "plugin reload raw", "Reloaded Raw");
    for (what, why) in [("pointers", "bad request"), ("alloc", "calls itself")] {
        a.command(&format!("raw {what}"));
        say(&mut a, why);
        ask(&mut a, "plugin reload raw", "Reloaded Raw");
    }
    ask(&mut a, "other", "other is here");
}

#[test]
fn extreme_values() {
    let Some((f, s, mut a)) = start("extreme", &["hostile"]) else { return };
    ask(&mut a, "x u128", "u128 done");
    ask(&mut a, "x deep", "deep done");
    ask(&mut a, "gamemode survival", "");
    ask(&mut a, "x numbers", "numbers done");
    say(&mut a, "Alice died");
    drop((a, s));
    // what was saved can be read again
    let s = TestServer::start(f.config());
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    ask(&mut a, "plugins", "Hostile 0.1.0");
}

/// A crash takes a plugin out of the list, which must not skip the next one.
#[test]
fn crash_does_not_hide_an_event() {
    let Some((_f, s, mut a)) = start("skip", &["hostile", "probe"]) else { return };
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    ask(&mut b, "trap chat", "trap set");
    a.log.clear();
    b.chat("secret");
    say(&mut a, "Hostile crashed");
    silent(&mut a, "secret");
}

#[test]
fn nothing_is_left_behind() {
    let Some((_f, _s, mut a)) = start("left", &["hostile"]) else { return };
    ask(&mut a, "closing", "closing open");
    ask(&mut a, "plugin unload Hostile", "Unloaded Hostile");
    ask(&mut a, "ghost", "unknown.command");
    // a worker that fails at its end is no reason to stop the plugin
    ask(&mut a, "plugin load hostile", "Loaded Hostile");
    ask(&mut a, "worker panic", "worker stopped");
    silent(&mut a, "crashed");
    ask(&mut a, "x sky", "sky done");
}

#[test]
fn events_in_the_middle_of_an_action() {
    let Some((_f, _s, mut a)) = start("middle", &["hostile"]) else { return };
    a.command("gamemode survival");
    let place = |a: &mut Bot, pos: (i32, i32, i32)| {
        a.log.clear();
        a.click_block(pos, 1);
    };
    let give = |a: &mut Bot| {
        a.command("clear");
        a.command("give Alice stone 5");
        a.idle(200).unwrap();
    };
    // the client has put the block down and counted one item less by now
    give(&mut a);
    ask(&mut a, "trap cancel", "trap set");
    place(&mut a, (2, -61, 2));
    assert_eq!(slot(&mut a, 36), (item::STONE, 5));
    ask(&mut a, "trap click", "trap set");
    place(&mut a, (2, -61, 2));
    assert_eq!(slot(&mut a, 36), (item::STONE, 5));
    // another item isn't used up, and the stone that went away can't be placed
    ask(&mut a, "trap swap", "trap set");
    place(&mut a, (2, -61, 2));
    assert_eq!(a.wait_block((2, -60, 2)).unwrap(), state::AIR);
    a.command("trap none");
    a.command("give Alice dirt");
    a.idle(200).unwrap();
    ask(&mut a, "clear Alice diamond 0", "3");
    // an endless stack
    ask(&mut a, "trap refill", "trap set");
    give(&mut a);
    place(&mut a, (4, -61, 4));
    assert_eq!(a.wait_block((4, -60, 4)).unwrap(), state::STONE);
    ask(&mut a, "clear Alice stone 0", "4");
    // a plugin that breaks the block itself doesn't double the drops
    a.command("gamemode survival");
    a.command("give Alice diamond_pickaxe");
    ask(&mut a, "trap break", "trap set");
    a.command("effect give Alice haste 100 100");
    a.command("setblock 3 -60 0 short_grass");
    a.command("setblock 3 -60 0 torch");
    a.idle(200).unwrap();
    a.log.clear();
    a.dig(0, (3, -60, 0), 1);
    a.idle(500).unwrap();
    let items = a.log.iter().filter(|p| p.0 == s2c::ADD_ENTITY).count();
    assert_eq!(items, 1);
}

#[test]
fn drops_can_be_cancelled_everywhere() {
    let Some((_f, _s, mut a)) = start("drops", &["hostile"]) else { return };
    ask(&mut a, "trap drop", "trap set");
    a.log.clear();
    // creative: the client throws something out of its inventory
    a.creative_set(-1, ItemStack::new(item::STONE, 1));
    a.idle(300).unwrap();
    assert!(!a.log.iter().any(|p| p.0 == s2c::ADD_ENTITY));
    // survival: out of the window with Q
    a.command("gamemode survival");
    a.command("clear");
    a.command("give Alice stone 5");
    a.idle(200).unwrap();
    a.log.clear();
    a.send(Packet::new(c2s::CONTAINER_CLICK).varint(0).varint(0).i16(36).u8(1).varint(4).varint(0).bool(false));
    a.idle(300).unwrap();
    assert!(!a.log.iter().any(|p| p.0 == s2c::ADD_ENTITY));
    ask(&mut a, "clear Alice stone 0", "5");
}

/// A plugin that kills in one hit does so while the hit is still being worked out.
#[test]
fn killed_while_being_hurt() {
    let Some((_f, _s, mut a)) = start("onehit", &["hostile"]) else { return };
    a.command("gamemode survival");
    ask(&mut a, "trap kill", "trap set");
    a.command("damage Alice 1");
    say(&mut a, "Alice died");
    ask(&mut a, "data get entity Alice Health", "0.0f");
    a.send(Packet::new(c2s::CLIENT_COMMAND).varint(0));
    a.wait(s2c::RESPAWN).unwrap();
}

#[test]
fn worlds_apart() {
    let Some((_f, _s, mut a)) = start("ride", &["hostile"]) else { return };
    ask(&mut a, "mob", "cow rides false");
}

/// Many programs say "that was all" before they read the answer.
#[test]
fn answers_after_the_other_side_is_done() {
    let Some((_f, _s, mut a)) = start("echo", &["hostile"]) else { return };
    a.command("worker echo");
    let port = a.wait_for(|id, d| {
        let text = (id == s2c::SYSTEM_CHAT).then(|| plain(d))?;
        text.strip_prefix("port ")?.strip_suffix('!')?.parse::<u16>().ok()
    });
    let mut c = TcpStream::connect(("127.0.0.1", port.unwrap())).unwrap();
    let sent: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8).collect();
    let (mut w, copy) = (c.try_clone().unwrap(), sent.clone());
    let writer = std::thread::spawn(move || {
        w.write_all(&copy).unwrap();
        w.shutdown(Shutdown::Write).unwrap();
    });
    let mut got = vec![];
    c.read_to_end(&mut got).unwrap();
    writer.join().unwrap();
    assert!(got == sent, "{} of {} bytes", got.len(), sent.len());
}

#[test]
fn stopping_does_not_wait_for_the_web() {
    let Some((_f, mut s, mut a)) = start("slowweb", &["hostile"]) else { return };
    // takes the connection, but never answers
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    ask(&mut a, &format!("fetch {}", l.local_addr().unwrap().port()), "fetching");
    let _open = l.accept().unwrap();
    let start = Instant::now();
    s.stop();
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
}

/// The owner sees what is wrong with a file, and a bad new one doesn't take the good old one away.
#[test]
fn damaged_files() {
    let Some((f, _s, mut a)) = start("damaged", &["other"]) else { return };
    let good = std::fs::read(f.0.join("other.wasm")).unwrap();
    std::fs::write(f.0.join("other.wasm"), &good[..good.len() / 2]).unwrap();
    std::fs::write(f.0.join("text.wasm"), "hello").unwrap();
    a.command("plugin reload");
    say(&mut a, "Could not load other.wasm");
    say(&mut a, "Could not load text.wasm");
    ask(&mut a, "plugins", "text.wasm (off: not a working .wasm file");
    ask(&mut a, "other", "other is here");
    std::fs::remove_file(f.0.join("text.wasm")).unwrap();
    std::fs::write(f.0.join("other.wasm"), &good).unwrap();
    ask(&mut a, "plugin reload", "Reloaded 1 plugin");
    ask(&mut a, "plugins", "Plugins (1)");
}
