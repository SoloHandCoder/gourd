//! The server ticks as fast as it can here: a whole dragon fight takes minutes otherwise.
use gourd_bot::{Bot, test_config};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{block, damage_type, entity, info, item, state};
use gourd_protocol::{ItemStack, Reader};
use gourd_server::Server;
use gourd_server::entity::Kind;
use gourd_server::progress::TREE;
use gourd_server::survival::{Cause, hurt};
use gourd_world::Dim::End;
use std::time::Duration;

/// Ticks until `done`, at most `limit` times.
#[track_caller]
fn until(s: &mut Server, limit: usize, mut done: impl FnMut(&mut Server) -> bool) {
    for _ in 0..limit {
        if done(s) {
            return;
        }
        s.tick();
        std::thread::sleep(Duration::from_micros(300));
    }
    panic!("it never happened");
}
fn dragon(s: &Server) -> Option<i32> {
    s.world(End).entities.values().find(|e| e.body.kind == entity::ENDER_DRAGON && !e.removed).map(|e| e.body.id)
}
fn count(s: &Server, kind: u16) -> usize {
    s.world(End).chunks.values().map(|c| c.block_entities.values().filter(|b| b.kind == kind).count()).sum()
}

#[test]
fn the_whole_fight() {
    let mut s = Server::start(test_config()).unwrap();
    let addr = s.addr;
    let bot = std::thread::spawn(move || {
        let mut b = Bot::join(addr, "Slayer").unwrap();
        b.creative_set(36, ItemStack::new(item::END_CRYSTAL, 1));
        let mut bars = vec![];
        // until the server goes away
        while let Ok((id, d)) = b.read(Duration::from_secs(60)) {
            if id == s2c::BOSS_EVENT {
                let mut r = Reader::new(&d);
                r.take(16).unwrap();
                bars.push(r.varint().unwrap());
            }
        }
        bars
    });
    until(&mut s, 20000, |s| s.players.len() == 1);
    let player = *s.players.keys().next().unwrap();
    until(&mut s, 20000, |s| s.players[&player].inventory.held().id == item::END_CRYSTAL);
    s.change_dim(player, End, [100.5, 49.0, 0.5]);
    s.players.get_mut(&player).unwrap().flying = true;
    until(&mut s, 40000, |s| dragon(s).is_some());
    let first = dragon(&s).unwrap();
    assert_eq!(count(&s, gourd_data::block_entity::END_PORTAL), 0, "the way home is closed");
    until(&mut s, 100, |s| s.bossbars.custom().is_empty() && s.tick % 40 == 0);

    let done = |s: &Server, a: &str| s.players[&player].progress.is_done(TREE.find(a).unwrap());
    assert!(done(&s, "end/root") && !done(&s, "end/kill_dragon"));
    hurt(&mut s, first, 1000.0, Cause::by(damage_type::PLAYER_ATTACK, player));
    assert!(done(&s, "end/kill_dragon"));
    hurt(&mut s, first, 1e6, Cause::new(damage_type::GENERIC_KILL));
    until(&mut s, 400, |s| dragon(s).is_none());
    assert_eq!(count(&s, gourd_data::block_entity::END_PORTAL), 20);
    assert_eq!(count(&s, gourd_data::block_entity::END_GATEWAY), 1);
    let egg = (0..100).find(|y| info(s.block(End, (0, *y, 0))).block == block::DRAGON_EGG).expect("a dragon egg");
    let rim = egg - 4;
    assert_eq!(s.block(End, (3, rim, 0)), state::BEDROCK);
    let xp = |s: &Server| s.world(End).entities.values().map(|e| if let Kind::Xp { value, count } = e.kind { value * count } else { 0 }).sum::<i32>();
    assert!(xp(&s) > 11000, "{}", xp(&s));

    // four crystals bring it back, along with the pillars
    let p = s.players.get_mut(&player).unwrap();
    p.body.pos = [0.5, rim as f64 + 2.0, 0.5];
    for (x, z) in [(3, 0), (-3, 0), (0, 3), (0, -3)] {
        s.use_item_on(player, 0, (x, rim, z), 1, [0.5; 3], 1);
    }
    s.players.get_mut(&player).unwrap().body.pos = [100.5, 80.0, 0.5];
    s.tick();
    assert_eq!(count(&s, gourd_data::block_entity::END_PORTAL), 0);
    until(&mut s, 1000, |s| dragon(s).is_some());
    assert!(done(&s, "end/respawn_dragon"));
    let crystals = s.world(End).entities.values().filter(|e| matches!(e.kind, Kind::Crystal(_)) && !e.removed).count();
    assert_eq!(crystals, 10, "one on every pillar");
    let second = dragon(&s).unwrap();
    hurt(&mut s, second, 1e6, Cause::new(damage_type::GENERIC_KILL));
    until(&mut s, 400, |s| dragon(s).is_none());
    assert_eq!(count(&s, gourd_data::block_entity::END_GATEWAY), 2);
    until(&mut s, 60, |s| s.tick % 40 == 0);

    // things built next to the player count as well
    let at = |x: i32, y: i32| (100 + x, 90 + y, 0);
    s.players.get_mut(&player).unwrap().body.pos = [100.5, 90.0, 2.5];
    for p in [at(0, 0), at(0, 1), at(-1, 1), at(1, 1)] {
        s.set_block(End, p, state::IRON_BLOCK);
    }
    s.set_block(End, at(0, 2), state::CARVED_PUMPKIN);
    assert!(done(&s, "adventure/summon_iron_golem") && s.block(End, at(1, 1)) == 0);
    s.set_block(End, at(4, 0), state::WAXED_EXPOSED_COPPER);
    s.set_block(End, at(4, 1), state::CARVED_PUMPKIN);
    assert_eq!(info(s.block(End, at(4, 0))).block, block::WAXED_EXPOSED_COPPER_CHEST);
    for p in [at(0, 0), at(0, 1), at(-1, 1), at(1, 1)] {
        s.set_block(End, p, state::SOUL_SAND);
    }
    for x in -1..=1 {
        s.set_block(End, at(x, 2), state::WITHER_SKELETON_SKULL);
    }
    assert!(gourd_server::bosses::skull_placed(&mut s, End, at(0, 2)) && done(&s, "nether/summon_wither"));
    drop(s);
    let bars = bot.join().unwrap();
    assert!(bars.contains(&0) && bars.contains(&2) && bars.contains(&1), "shown, updated and hidden: {bars:?}");
}
