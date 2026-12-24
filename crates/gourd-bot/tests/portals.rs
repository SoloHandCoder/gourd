use gourd_bot::{Bot, TestServer};
use gourd_data::item;
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_protocol::{ItemStack, Packet, Reader};

/// Name of the dimension in a respawn packet.
fn dimension(d: &[u8]) -> String {
    let mut r = Reader::new(d);
    r.varint().unwrap();
    r.string(100).unwrap().trim_start_matches("minecraft:").to_owned()
}
/// Waits until the server moved the bot to a dimension, and that everything a client needs came along.
fn arrive(b: &mut Bot, dim: &str) {
    let d = b.wait(s2c::RESPAWN).unwrap();
    assert_eq!(dimension(&d), dim);
    b.log.clear();
    b.wait(s2c::PLAYER_POSITION).unwrap();
    b.send(Packet::new(c2s::PLAYER_LOADED));
    b.wait(s2c::LEVEL_CHUNK_WITH_LIGHT).unwrap();
    let seen = |b: &Bot, id: i32| b.log.iter().any(|p| p.0 == id);
    for id in [s2c::PLAYER_ABILITIES, s2c::CONTAINER_SET_CONTENT, s2c::SET_HEALTH, s2c::SET_EXPERIENCE, s2c::SET_TIME, s2c::CHANGE_DIFFICULTY] {
        if !seen(b, id) {
            b.wait(id).unwrap();
        }
    }
}
fn commands(b: &mut Bot, list: &[&str]) {
    list.iter().for_each(|c| b.command(c));
    b.command("say ready");
    b.wait_message("ready").unwrap();
}

#[test]
fn through_the_nether_and_back() {
    let s = TestServer::start(|_| {});
    let mut b = Bot::join(s.addr, "Walker").unwrap();
    commands(&mut b, &["tp 10 -60 10", "fill 12 -60 10 15 -56 10 obsidian", "fill 13 -59 10 14 -57 10 air"]);
    b.creative_set(36, ItemStack::new(item::FLINT_AND_STEEL, 1));
    b.click_block((13, -60, 10), 1);
    b.move_to([14.0, -59.0, 10.5], true);
    arrive(&mut b, "the_nether");
    let there = b.pos;
    assert!((there[0] - 1.75).abs() < 17.0 && (there[2] - 1.3).abs() < 17.0, "{there:?}");
    // out of the portal, and in again; it needs a moment
    b.move_to([there[0], there[1], there[2] + 1.5], true);
    b.idle(700).unwrap();
    b.move_to(there, true);
    arrive(&mut b, "overworld");
    assert!((b.pos[0] - 14.0).abs() < 1.1 && (b.pos[2] - 10.5).abs() < 0.6 && b.pos[1] == -59.0, "{:?}", b.pos);
    // the way there again leads to the same portal
    let back = b.pos;
    b.move_to([back[0], back[1], back[2] + 1.5], true);
    b.idle(700).unwrap();
    b.move_to(back, true);
    arrive(&mut b, "the_nether");
    assert!((0..3).all(|i| (b.pos[i] - there[i]).abs() < 1.1), "{there:?} {:?}", b.pos);
}

#[test]
fn to_the_end_and_home() {
    let s = TestServer::start(|_| {});
    let mut b = Bot::join(s.addr, "Hero").unwrap();
    let ring = |facing: &str, from: (i32, i32), to: (i32, i32)| {
        format!("fill {} -60 {} {} -60 {} end_portal_frame[eye=true,facing={facing}]", from.0, from.1, to.0, to.1)
    };
    let sides = [ring("south", (9, 8), (11, 8)), ring("north", (9, 12), (11, 12)), ring("east", (8, 9), (8, 11)), ring("west", (12, 9), (12, 11))];
    commands(&mut b, &["tp 10 -58 10", "fill 9 -61 9 11 -61 11 stone"]);
    commands(&mut b, &sides.each_ref().map(|s| &s[..]));
    commands(&mut b, &["setblock 10 -60 8 end_portal_frame[eye=false,facing=south]"]);
    b.creative_set(36, ItemStack::new(item::ENDER_EYE, 1));
    b.click_at((10, -60, 8), 1, [0.5, 0.8, 0.5]);
    b.move_to([10.5, -59.5, 10.5], false);
    arrive(&mut b, "the_end");
    assert_eq!(b.pos, [100.5, 49.0, 0.5]);
    b.move_to([102.5, 49.0, 0.5], true);
    b.idle(700).unwrap();
    // the first time home there are credits
    commands(&mut b, &["setblock 100 49 0 end_portal"]);
    b.move_to([100.5, 49.0, 0.5], true);
    b.wait_for(|id, d| (id == s2c::GAME_EVENT && d[0] == 4).then_some(())).unwrap();
    b.send(Packet::new(c2s::CLIENT_COMMAND).varint(0));
    arrive(&mut b, "overworld");
    assert!(b.pos[0].abs() < 20.0 && b.pos[1] == -60.0, "{:?}", b.pos);
    b.log.clear();
    commands(&mut b, &["setblock 0 -60 5 end_portal"]);
    b.idle(700).unwrap();
    b.move_to([0.5, -60.0, 5.5], true);
    arrive(&mut b, "the_end");
    b.move_to([102.5, 49.0, 0.5], true);
    b.idle(700).unwrap();
    commands(&mut b, &["setblock 100 49 0 end_portal"]);
    b.move_to([100.5, 49.0, 0.5], true);
    arrive(&mut b, "overworld");
}
