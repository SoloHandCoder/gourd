use gourd_bot::{Bot, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_data::{block, damage_type, entity, item, state};
use gourd_protocol::{ItemStack, Packet, Reader};
use gourd_server::Server;
use gourd_server::entity::{Body, Kind};
use gourd_server::mobs::Mob;
use gourd_world::Dim;

fn survival(setup: impl FnOnce(&mut Server)) -> TestServer {
    TestServer::with(|c| c.gamemode = "survival".into(), setup)
}
/// Joins in creative to pick up some items, then switches to survival.
fn equipped(s: &TestServer, name: &str, items: &[(i16, ItemStack)]) -> Bot {
    let mut b = Bot::join(s.addr, name).unwrap();
    b.command("gamemode creative");
    items.iter().for_each(|(slot, i)| b.creative_set(*slot, i.clone()));
    b.command("gamemode survival");
    b.wait_for(|id, d| (id == s2c::GAME_EVENT && d[0] == 3 && d[1..5] == [0; 4]).then_some(())).unwrap();
    b
}
fn stack(id: u16, n: i32) -> ItemStack {
    ItemStack::new(id, n)
}
/// Waits for a health packet that satisfies `f` (health, food).
fn wait_health(b: &mut Bot, f: impl Fn(f32, i32) -> bool) -> (f32, i32) {
    b.wait_for(|id, d| {
        let mut r = Reader::new(d);
        let v = (id == s2c::SET_HEALTH).then(|| (r.f32().unwrap(), r.varint().unwrap()))?;
        f(v.0, v.1).then_some(v)
    })
    .unwrap()
}
fn spawned(b: &mut Bot, kind: u16) -> i32 {
    b.wait_for(|id, d| {
        let mut r = Reader::new(d);
        let e = (id == s2c::ADD_ENTITY).then(|| r.varint().unwrap())?;
        r.take(16).unwrap();
        (r.varint().unwrap() == kind as i32).then_some(e)
    })
    .unwrap()
}
/// Waits until a slot holds an item and returns its stack size. Looks at the log first.
fn wait_item(b: &mut Bot, want: u16) -> i32 {
    let found = |id: i32, d: &[u8]| {
        let mut r = Reader::new(d);
        match id {
            s2c::CONTAINER_SET_SLOT => {
                r.varint().ok()?;
                r.varint().ok()?;
                r.i16().ok()?;
                let n = r.varint().ok()?;
                (n > 0 && r.varint().ok()? == want as i32).then_some(n)
            }
            s2c::CONTAINER_SET_CONTENT => {
                r.varint().ok()?;
                r.varint().ok()?;
                for _ in 0..r.varint().ok()? {
                    let n = r.varint().ok()?;
                    if n > 0 {
                        if r.varint().ok()? == want as i32 {
                            return Some(n);
                        }
                        // the only component in these tests is damage: an id and a number
                        for _ in 0..r.varint().ok()? * 2 + 1 {
                            r.varint().ok()?;
                        }
                    }
                }
                None
            }
            _ => None,
        }
    };
    let log = std::mem::take(&mut b.log);
    log.iter().find_map(|(id, d)| found(*id, d)).unwrap_or_else(|| b.wait_for(|id, d| found(id, d)).unwrap())
}
fn mob(s: &mut Server, kind: u16, pos: [f64; 3], health: f32) -> i32 {
    let mut m = Mob::new(kind).unwrap();
    m.health = health;
    s.spawn(Body::new(kind, Dim::Overworld, pos), Kind::Mob(Box::new(m)))
}

#[test]
fn falling_dying_and_respawning() {
    let s = survival(|_| {});
    let mut a = equipped(&s, "Alice", &[(36, stack(item::DIAMOND, 3))]);
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    // out of reach of the drops
    b.move_to([-14.5, -60.0, -14.5], true);
    // 8 blocks: 5 hearts gone
    a.move_to([0.5, -52.0, 0.5], false);
    a.move_to([0.5, -60.0, 0.5], true);
    assert_eq!(wait_health(&mut a, |h, _| h < 20.0).0, 15.0);
    a.idle(600).unwrap();
    a.move_to([0.5, -30.0, 0.5], false);
    a.move_to([0.5, -60.0, 0.5], true);
    a.wait(s2c::PLAYER_COMBAT_KILL).unwrap();
    b.wait_message("death.fell.accident.generic").unwrap();
    spawned(&mut b, entity::ITEM);
    a.log.clear();
    a.send(Packet::new(c2s::CLIENT_COMMAND).varint(0));
    a.wait(s2c::RESPAWN).unwrap();
    assert_eq!(wait_health(&mut a, |_, _| true), (20.0, 20));
    // they fly in all directions
    a.idle(1500).unwrap();
    for (x, z) in (-5..=5).flat_map(|x| (-5..=5).map(move |z| (x * 2, z * 2))) {
        a.move_to([x as f64 + 0.5, -60.0, z as f64 + 0.5], true);
        a.idle(60).unwrap();
    }
    assert_eq!(wait_item(&mut a, item::DIAMOND), 3);
}

#[test]
fn digging_takes_time_and_drops() {
    let s = survival(|s| {
        let w = s.world_mut(Dim::Overworld);
        w.set_raw((1, -60, 0), state::STONE);
        w.set_raw((0, -60, 1), state::STONE);
    });
    let mut a = equipped(&s, "Alice", &[(36, stack(item::IRON_PICKAXE, 1))]);
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    // out of reach of the drops
    b.move_to([-14.5, -60.0, -14.5], true);
    // 1.5 / 6 * 30 = 7.5 ticks
    a.dig(0, (1, -60, 0), 1);
    let crack = b.wait(s2c::BLOCK_DESTRUCTION).unwrap();
    assert_eq!(Reader::new(&crack).varint().unwrap(), a.entity_id);
    a.idle(400).unwrap();
    a.dig(3, (1, -60, 0), 1);
    assert_eq!(b.wait_block((1, -60, 0)).unwrap(), 0);
    a.move_to([1.2, -60.0, 0.5], true); // the item may pop off to the far side
    assert_eq!(wait_item(&mut a, item::COBBLESTONE), 1);
    // far too fast: nothing happens at first, the server finishes in its own time
    a.dig(0, (0, -60, 1), 1);
    a.dig(3, (0, -60, 1), 1);
    a.log.clear();
    a.idle(150).unwrap();
    assert!(!a.log.iter().any(|(id, _)| *id == s2c::BLOCK_UPDATE), "broke at once");
    assert_eq!(b.wait_block((0, -60, 1)).unwrap(), 0);
}

#[test]
fn eating_and_potions() {
    let s = survival(|_| {});
    let mut a = equipped(&s, "Alice", &[(36, stack(item::GOLDEN_APPLE, 2)), (37, stack(item::HONEY_BOTTLE, 1))]);
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    spawned(&mut b, entity::PLAYER);
    a.use_item();
    assert_eq!(wait_item(&mut a, item::GOLDEN_APPLE), 1);
    // they come after the item, as it has to be gone before an effect can kill
    a.idle(100).unwrap();
    let e = a.log.iter().filter(|p| p.0 == s2c::UPDATE_MOB_EFFECT).count();
    assert_eq!(e, 2, "regeneration and absorption");
    a.send(Packet::new(c2s::SET_CARRIED_ITEM).u16(1));
    a.use_item();
    assert_eq!(wait_item(&mut a, item::GLASS_BOTTLE), 1);
}

#[test]
fn fighting() {
    let s = survival(|s| {
        mob(s, entity::PIG, [2.5, -60.0, 0.5], 10.0);
    });
    let mut a = equipped(&s, "Alice", &[(36, stack(item::DIAMOND_SWORD, 1))]);
    let pig = a.wait_for(|_, _| Some(())).map(|_| spawned_or_logged(&mut a, entity::PIG)).unwrap();
    a.idle(700).unwrap();
    a.send(Packet::new(c2s::ATTACK).varint(pig));
    let d = a.wait(s2c::DAMAGE_EVENT).unwrap();
    let mut r = Reader::new(&d);
    assert_eq!([r.varint().unwrap(), r.varint().unwrap(), r.varint().unwrap()], [pig, damage_type::PLAYER_ATTACK as i32, a.entity_id + 1]);
    a.wait_for(|id, d| (id == s2c::SET_ENTITY_MOTION && Reader::new(d).varint().unwrap() == pig).then_some(())).unwrap();
}
fn spawned_or_logged(b: &mut Bot, kind: u16) -> i32 {
    let log = std::mem::take(&mut b.log);
    for (id, d) in &log {
        let mut r = Reader::new(d);
        if *id == s2c::ADD_ENTITY {
            let e = r.varint().unwrap();
            r.take(16).unwrap();
            if r.varint().unwrap() == kind as i32 {
                return e;
            }
        }
    }
    spawned(b, kind)
}

#[test]
fn players_fight_unless_pvp_is_off() {
    for pvp in [true, false] {
        let s = TestServer::with(
            |c| {
                c.gamemode = "survival".into();
                c.pvp = pvp;
            },
            |_| {},
        );
        let mut a = Bot::join(s.addr, "Alice").unwrap();
        let mut b = Bot::join(s.addr, "Bob").unwrap();
        spawned_or_logged(&mut a, entity::PLAYER);
        a.send(Packet::new(c2s::ATTACK).varint(b.entity_id));
        if pvp {
            assert!(wait_health(&mut b, |h, _| h < 20.0).0 >= 18.9);
        } else {
            b.log.clear();
            b.idle(300).unwrap();
            assert!(!b.log.iter().any(|(id, _)| *id == s2c::DAMAGE_EVENT));
        }
    }
}

#[test]
fn bows_shoot_and_arrows_stick() {
    let s = survival(|s| {
        s.world_mut(Dim::Overworld).set_raw((0, -59, 6), state::OAK_PLANKS);
        s.world_mut(Dim::Overworld).set_raw((0, -58, 6), state::OAK_PLANKS);
    });
    let mut a = equipped(&s, "Alice", &[(36, stack(item::BOW, 1)), (37, stack(item::ARROW, 5))]);
    a.use_item();
    a.idle(1200).unwrap();
    a.dig(6, (0, 0, 0), 0);
    let arrow = spawned(&mut a, entity::ARROW);
    // stuck in the planks: the in-ground flag is metadata 10
    a.wait_for(|id, d| {
        let mut r = Reader::new(d);
        (id == s2c::SET_ENTITY_DATA && r.varint().ok()? == arrow && r.data.windows(3).any(|w| w == [10, 8, 1])).then_some(())
    })
    .unwrap();
    a.move_to([0.5, -60.0, 5.2], true);
    a.wait_for(|id, d| (id == s2c::TAKE_ITEM_ENTITY && Reader::new(d).varint().unwrap() == arrow).then_some(())).unwrap();
}

#[test]
fn tnt_chains_and_hurts() {
    let s = survival(|s| {
        let w = s.world_mut(Dim::Overworld);
        w.set_raw((7, -60, 0), state::TNT);
        w.set_raw((5, -60, 1), state::DIRT);
        gourd_server::combat::prime_tnt(s, Dim::Overworld, (5, -60, 0), 40, None);
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    for _ in 0..2 {
        a.wait(s2c::EXPLODE).unwrap();
    }
    wait_health(&mut a, |h, _| h < 20.0);
}

#[test]
fn hazards() {
    let s = survival(|s| {
        s.world_mut(Dim::Overworld).set_raw((3, -60, 0), state::LAVA);
        s.world_mut(Dim::Overworld).set_raw((0, -60, 4), state::CACTUS);
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.move_to([0.5, -60.0, 3.76], true);
    let kind = |b: &mut Bot| {
        let d = b.wait(s2c::DAMAGE_EVENT).unwrap();
        let mut r = Reader::new(&d);
        r.varint().unwrap();
        r.varint().unwrap() as u16
    };
    assert_eq!(kind(&mut a), damage_type::CACTUS);
    a.move_to([0.5, -60.0, 0.5], true);
    a.idle(700).unwrap();
    a.move_to([3.5, -60.0, 0.5], true);
    a.log.clear();
    assert_eq!(kind(&mut a), damage_type::LAVA);
    a.move_to([0.5, -60.0, 0.5], true);
    a.log.clear();
    assert_eq!(kind(&mut a), damage_type::ON_FIRE);
}

#[test]
fn creative_players_are_safe() {
    let s = TestServer::with(
        |_| {},
        |s| {
            s.world_mut(Dim::Overworld).set_raw((3, -60, 0), state::LAVA);
        },
    );
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.idle(200).unwrap();
    a.move_to([3.5, -30.0, 0.5], false);
    a.move_to([3.5, -60.0, 0.5], true);
    a.log.clear();
    a.idle(500).unwrap();
    // the full health sent on joining may come late on a busy machine
    let hurt = |d: &[u8]| Reader::new(d).f32().unwrap() < 20.0;
    assert!(!a.log.iter().any(|(id, d)| *id == s2c::DAMAGE_EVENT || *id == s2c::SET_HEALTH && hurt(d)));
}

#[test]
fn sleeping_skips_the_night() {
    let s = survival(|s| {
        s.day_time = 14000;
        let bed = gourd_data::block(block::RED_BED).default;
        let bed = gourd_data::with(bed, "facing", "south");
        s.world_mut(Dim::Overworld).set_raw((2, -60, 0), gourd_data::with(bed, "part", "foot"));
        s.world_mut(Dim::Overworld).set_raw((2, -60, 1), gourd_data::with(bed, "part", "head"));
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.click_block((2, -60, 0), 1);
    a.wait_message("set_spawn").unwrap();
    a.idle(3000).unwrap();
    a.wait_for(|id, d| (id == s2c::ANIMATE && d[d.len() - 1] == 0).then_some(())).unwrap();
}

#[test]
fn killed_mobs_drop_loot_and_experience() {
    let s = survival(|s| {
        mob(s, entity::COW, [2.5, -60.0, 0.5], 4.0);
    });
    let mut a = equipped(&s, "Alice", &[(36, stack(item::DIAMOND_SWORD, 1))]);
    let cow = spawned_or_logged(&mut a, entity::COW);
    a.idle(700).unwrap();
    a.send(Packet::new(c2s::ATTACK).varint(cow));
    a.wait_for(|id, d| (id == s2c::ENTITY_EVENT && *d == [&cow.to_be_bytes()[..], &[3]].concat()).then_some(())).unwrap();
    a.idle(1500).unwrap();
    for x in 0..5 {
        a.move_to([1.5 + x as f64 * 0.5, -60.0, 0.5], true);
        a.idle(150).unwrap();
    }
    assert!((1..=3).contains(&wait_item(&mut a, item::BEEF)));
}

#[test]
fn thrown_items() {
    let s = survival(|_| {});
    let items = [(36, stack(item::ENDER_PEARL, 2)), (37, stack(item::EXPERIENCE_BOTTLE, 1)), (38, stack(item::FISHING_ROD, 1))];
    let mut a = equipped(&s, "Alice", &items);
    a.use_item();
    a.wait(s2c::COOLDOWN).unwrap();
    let d = a.wait(s2c::PLAYER_POSITION).unwrap();
    let mut r = Reader::new(&d);
    r.varint().unwrap();
    let to = [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()];
    assert!(to[2] > 5.0 && to[1] >= -60.1, "pearl went to {to:?}");
    assert_eq!(wait_health(&mut a, |h, _| h < 20.0).0, 15.0);
    a.move_to(to, true);
    a.send(Packet::new(c2s::SET_CARRIED_ITEM).u16(1));
    a.use_item();
    spawned(&mut a, entity::EXPERIENCE_ORB);
    a.send(Packet::new(c2s::SET_CARRIED_ITEM).u16(2));
    a.use_item();
    let hook = spawned(&mut a, entity::FISHING_BOBBER);
    a.idle(300).unwrap();
    a.use_item();
    a.wait_for(|id, d| {
        let mut r = Reader::new(d);
        (id == s2c::REMOVE_ENTITIES && (0..r.varint().ok()?).any(|_| r.varint().is_ok_and(|e| e == hook))).then_some(())
    })
    .unwrap();
}

#[test]
fn tnt_is_blamed_on_whoever_lit_it() {
    let mut owner = 0;
    let s = survival(|s| {
        owner = mob(s, entity::PIG, [0.5, -60.0, 14.5], 10.0);
        gourd_server::combat::prime_tnt(s, Dim::Overworld, (3, -60, 0), 40, Some(owner));
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let d = a.wait(s2c::DAMAGE_EVENT).unwrap();
    let mut r = Reader::new(&d);
    let fields = [r.varint().unwrap(), r.varint().unwrap(), r.varint().unwrap()];
    assert_eq!(fields, [a.entity_id, damage_type::EXPLOSION as i32, owner + 1]);
}

#[test]
fn sprinting_makes_hungry() {
    let s = survival(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.send(Packet::new(c2s::PLAYER_COMMAND).varint(a.entity_id).varint(1).varint(0));
    for i in 0..70 {
        a.move_to([0.5 + (i % 2) as f64 * 5.0, -60.0, 0.5], true);
        a.idle(10).unwrap();
    }
    a.idle(500).unwrap();
    let food = a.log.iter().filter(|p| p.0 == s2c::SET_HEALTH).map(|(_, d)| Reader::new(&d[4..]).varint().unwrap()).min();
    // 350 blocks cost 35 exhaustion: 5 points of saturation, then food
    assert!((16..20).contains(&food.unwrap()), "{food:?}");
}

#[test]
fn forced_spawn_points_need_no_bed() {
    use gourd_server::{sleep::respawn_place, survival::RespawnPoint};
    survival(|s| {
        let mut point = RespawnPoint { dim: Dim::Overworld, pos: (4, -60, 4), forced: false };
        assert_eq!(respawn_place(s, point), None);
        point.forced = true;
        assert_eq!(respawn_place(s, point).map(|p| p[0]), Some(4.5));
        s.world_mut(Dim::Overworld).set_raw((4, -59, 4), state::STONE);
        assert_eq!(respawn_place(s, point), None);
    });
}
