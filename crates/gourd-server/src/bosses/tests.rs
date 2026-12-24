use super::*;
use crate::config::Config;
use crate::survival::{health, hurt, set_health};
use gourd_data::{block, block_in_tag, damage_type, info, item, metadata as md, state};
use gourd_world::Dim::{End, Overworld};

fn server() -> Server {
    let c = Config {
        address: "127.0.0.1:0".into(),
        online_mode: false,
        world_dir: String::new(),
        plugin_dir: String::new(),
        world_type: "flat".into(),
        spawn_mobs: false,
        ..Config::default()
    };
    let mut s = Server::start(c).unwrap();
    for d in [Overworld, End] {
        for c in crate::chunks::area((0, 0), 5) {
            s.load_chunk_now(d, c);
            s.world_mut(d).held.insert(c, u64::MAX);
        }
    }
    s
}
fn run(s: &mut Server, ticks: usize) {
    (0..ticks).for_each(|_| s.tick());
}
fn dragon(s: &mut Server) -> EntityId {
    crate::mobs::spawn_mob(s, End, [0.0, 128.0, 0.0], entity::ENDER_DRAGON).unwrap()
}
/// A living thing in place of a player.
fn anyone(s: &mut Server, dim: Dim, pos: Vec3) -> EntityId {
    crate::mobs::spawn_mob(s, dim, pos, entity::IRON_GOLEM).unwrap()
}
fn phase(s: &Server, id: EntityId) -> i32 {
    s.body(id).unwrap().meta.get(md::ENDER_DRAGON_DATA_PHASE).unwrap().varint().unwrap()
}

#[test]
fn crystals_explode_together() {
    let mut s = server();
    let list: Vec<_> = [20.5, 23.5, 35.5].map(|x| crystal::spawn(&mut s, Overworld, [x, -60.0, 0.5], Default::default())).into();
    let pig = crate::mobs::spawn_mob(&mut s, Overworld, [22.0, -60.0, 0.5], entity::PIG).unwrap();
    assert!(crystal::strike(&mut s, list[0], Cause::new(damage_type::ARROW)));
    assert!(s.entity(list[1]).unwrap().removed && health(&s, pig).unwrap() <= 0.0);
    assert!(s.entity(list[2]).is_some_and(|e| !e.removed), "crystals hit by an explosion don't explode themselves");
}

#[test]
fn the_dragon_circles_and_dies() {
    let mut s = server();
    let id = dragon(&mut s);
    let next = Body::new(entity::PIG, End, [0.0; 3]).id;
    assert!(next >= id + IDS, "clients use the ids after the dragon for its parts");
    // it keeps moving within the island
    let mut far: f64 = 0.0;
    for _ in 0..600 {
        s.tick();
        let p = s.body(id).unwrap().pos;
        far = far.max(p[0].hypot(p[2]));
        assert!(p[0].hypot(p[2]) < 150.0 && (-20.0..200.0).contains(&p[1]), "{p:?}");
    }
    assert!(far > 15.0, "{far}");
    let (dragon, part) = target_of(&s, id + 1);
    assert!(dragon == id && part.unwrap().0 == 0);
    // explosions hurt it, everyone but players doesn't
    let golem = anyone(&mut s, End, [40.0, 70.0, 0.0]);
    assert!(!hurt(&mut s, id, 20.0, Cause::by(damage_type::MOB_ATTACK, golem)));
    let before = health(&s, id).unwrap();
    aim(&mut s, id, 0);
    assert!(hurt(&mut s, id, 20.0, Cause::new(damage_type::EXPLOSION)));
    assert_eq!(health(&s, id), Some(before - 20.0));
    run(&mut s, 20);
    aim(&mut s, id, 2);
    let before = health(&s, id).unwrap();
    assert!(hurt(&mut s, id, 20.0, Cause::new(damage_type::EXPLOSION)));
    assert_eq!(health(&s, id), Some(before - 6.0), "the body takes a quarter and one more");
    // the last hit sends it to the portal first
    set_health(&mut s, id, 1.0);
    run(&mut s, 20);
    // sitting or near the portal it would die at once
    for _ in 0..5000 {
        if phase(&s, id) == 0 {
            break;
        }
        s.tick();
    }
    s.body_mut(id).unwrap().pos = [40.0, 90.0, 0.0];
    aim(&mut s, id, 0);
    hurt(&mut s, id, 100.0, Cause::new(damage_type::EXPLOSION));
    run(&mut s, 1);
    assert_eq!((health(&s, id), phase(&s, id)), (Some(1.0), 9));
    for _ in 0..3000 {
        s.tick();
        if s.body(id).is_none() {
            break;
        }
    }
    assert!(s.body(id).is_none(), "it dies in the end");
    let xp: i32 = s.world(End).entities.values().map(|e| if let crate::entity::Kind::Xp { value, count } = e.kind { value * count } else { 0 }).sum();
    assert_eq!(xp, 500);
}

#[test]
fn crystals_heal_the_dragon() {
    let mut s = server();
    let id = dragon(&mut s);
    set_health(&mut s, id, 100.0);
    let list: Vec<_> = (0..8)
        .map(|i| {
            let a = i as f64 * std::f64::consts::FRAC_PI_4;
            crystal::spawn(&mut s, End, [a.cos() * 40.0, 80.0, a.sin() * 40.0], Default::default())
        })
        .collect();
    run(&mut s, 200);
    let healed = health(&s, id).unwrap();
    assert!(healed > 101.0, "{healed}");
    for c in list {
        crystal::strike(&mut s, c, Cause::new(damage_type::ARROW));
    }
    run(&mut s, 5);
    assert!(health(&s, id).unwrap() < healed);
}

#[test]
fn dragons_are_saved() {
    let mut s = server();
    let id = dragon(&mut s);
    run(&mut s, 5);
    set_health(&mut s, id, 50.0);
    if let Some(Boss::Dragon(d)) = boss_mut(&mut s, id) {
        d.load(&gourd_protocol::compound! { "DragonPhase" => 6, "sitting_damage_received" => 3.0f32 });
    }
    crystal::spawn(&mut s, End, [0.5, 90.0, 0.5], crystal::Crystal { beam: Some((1, 2, 3)), bottom: false, safe: true, by: None });
    let at = s.body(id).unwrap().chunk();
    let saved = s.chunk_entities(End, at);
    let n = saved.iter().find(|n| n.str("id") == Some("minecraft:ender_dragon")).unwrap();
    assert_eq!((n.i64("DragonPhase"), n.f64("Health"), n.f64("sitting_damage_received")), (Some(6), Some(50.0), Some(3.0)));
    let crystals = s.chunk_entities(End, (0, 0));
    let c = crystals.iter().find(|n| n.str("id") == Some("minecraft:end_crystal")).unwrap();
    let again = crate::mobs::spawn_nbt(&mut s, Overworld, c).unwrap();
    let crate::entity::Kind::Crystal(c) = &s.entity(again).unwrap().kind else { panic!() };
    assert!(c.beam == Some((1, 2, 3)) && !c.bottom && c.safe);
}

#[test]
fn a_wither_is_built_and_born() {
    let mut s = server();
    for p in [(0, -60, 0), (-1, -59, 0), (0, -59, 0), (1, -59, 0)] {
        s.set_block(Overworld, p, state::SOUL_SAND);
    }
    for x in [-1, 1] {
        s.set_block(Overworld, (x, -58, 0), state::WITHER_SKELETON_SKULL);
        assert!(!skull_placed(&mut s, Overworld, (x, -58, 0)));
    }
    s.set_block(Overworld, (0, -58, 0), state::WITHER_SKELETON_SKULL);
    assert!(skull_placed(&mut s, Overworld, (0, -58, 0)));
    assert_eq!(s.block(Overworld, (0, -60, 0)), 0);
    let id = s.world(Overworld).entities.values().find(|e| e.body.kind == entity::WITHER).unwrap().body.id;
    assert_eq!(health(&s, id), Some(100.0));
    assert!(!hurt(&mut s, id, 50.0, Cause::new(damage_type::MAGIC)), "it is protected while it grows");
    run(&mut s, 218);
    assert_eq!(s.block(Overworld, (0, -61, 0)), state::GRASS_BLOCK);
    run(&mut s, 2);
    assert!(s.block(Overworld, (0, -61, 0)) == 0, "born with an explosion");
    assert!(health(&s, id).unwrap() > 290.0);
    // armour against arrows below half of its health
    let arrow = crate::combat::shoot(&mut s, None, entity::ARROW, Overworld, [50.0, 0.0, 50.0], [0.0; 3], 1.0);
    let shot = Cause { kind: damage_type::ARROW, attacker: None, direct: arrow, at: None };
    assert!(hurt(&mut s, id, 5.0, shot));
    set_health(&mut s, id, 140.0);
    run(&mut s, 12);
    assert!(!hurt(&mut s, id, 5.0, shot));
    // it breaks out of walls
    let still = s.body(id).unwrap().pos;
    let p = s.body(id).unwrap().block_pos();
    let wall = (p.0 + 1, p.1 + 1, p.2);
    s.set_block(Overworld, wall, state::OBSIDIAN);
    assert!(hurt(&mut s, id, 5.0, Cause::new(damage_type::GENERIC)));
    for _ in 0..25 {
        s.body_mut(id).unwrap().pos = still;
        s.tick();
    }
    assert!(!block_in_tag(state::OBSIDIAN, "wither_immune") && s.block(Overworld, wall) == 0);
    // and shoots at whoever is near
    let at = s.body(id).unwrap().pos;
    let golem = anyone(&mut s, Overworld, [at[0] + 8.0, -60.0, at[2]]);
    for _ in 0..400 {
        s.tick();
        if health(&s, golem).is_none_or(|h| h < 100.0) {
            break;
        }
    }
    assert!(health(&s, golem).is_none_or(|h| h < 100.0));
    hurt(&mut s, id, 1000.0, Cause::new(damage_type::GENERIC_KILL));
    let star = |e: &crate::entity::Entity| matches!(&e.kind, crate::entity::Kind::Item(i) if i.item.id == item::NETHER_STAR);
    assert!(s.world(Overworld).entities.values().any(star));
    run(&mut s, 25);
    assert!(s.body(id).is_none() && s.bosses.bars.is_empty());
}

#[test]
fn pillars_stand_where_vanilla_puts_them() {
    let list = fight::spikes(0);
    assert_eq!(list.len(), 10);
    let mut heights: Vec<i32> = list.iter().map(|s| s.height).collect();
    heights.sort();
    assert_eq!(heights, (0..10).map(|i| 76 + i * 3).collect::<Vec<_>>());
    assert!(list[0].x == 42 && list[0].z == 0 && info(state::BEDROCK).block == block::BEDROCK);
}
