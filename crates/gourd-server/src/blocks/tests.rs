use super::shape::*;
use super::*;
use crate::config::Config;
use gourd_data::{block_of, parse_state, state_string};
use gourd_world::Chunk;

const D: Dim = Dim::Overworld;

/// A server without network activity and a 9x9 chunk stone floor up to y = 63.
fn world() -> Server {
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
    s.worlds.iter_mut().for_each(|w| w.chunks.clear());
    for (x, z) in (-4..=4).flat_map(|x| (-4..=4).map(move |z| (x, z))) {
        let mut c = Chunk::new(D, (x, z));
        for i in 0..16 * 16 {
            (60..64).for_each(|y| _ = c.set(x * 16 + i % 16, y, z * 16 + i / 16, state::STONE));
        }
        s.world_mut(D).chunks.insert((x, z), c);
    }
    s
}
fn st(t: &str) -> State {
    parse_state(t).unwrap_or_else(|| panic!("no state {t}"))
}
fn run(s: &mut Server, ticks: u64) {
    for _ in 0..ticks {
        s.game_time += 1;
        tick(s);
        crate::fluids::tick(s);
        s.worlds.iter_mut().for_each(|w| w.entities.retain(|_, e| !e.removed));
    }
}
fn put(s: &mut Server, p: BlockPos, t: &str) {
    s.set_block(D, p, st(t));
}
#[track_caller]
fn expect(s: &Server, p: BlockPos, t: &str) {
    let have = s.block(D, p);
    let (name, props) = t.split_once('[').unwrap_or((t, ""));
    assert_eq!(block_of(have).name, name, "at {p:?}: {}", state_string(have));
    for (k, v) in props.trim_end_matches(']').split(',').filter_map(|p| p.split_once('=')) {
        assert_eq!(prop(have, k), Some(v), "{k} of {}", state_string(have));
    }
}
use gourd_data::prop;

#[test]
fn every_block_updates_quietly() {
    // no state may panic, or change for ever, whatever it is placed on
    let mut s = world();
    for b in gourd_data::blocks() {
        for below in [state::STONE, state::GRASS_BLOCK, state::WATER, 0] {
            s.set_block(D, (0, 63, 0), below);
            s.set_block(D, (0, 64, 0), b.default);
            s.set_block(D, (1, 64, 0), state::STONE);
            s.set_block(D, (1, 64, 0), 0);
            let here = s.block(D, (0, 64, 0));
            scheduled_tick(&mut s, D, (0, 64, 0), here);
            let here = s.block(D, (0, 64, 0));
            random_tick(&mut s, D, (0, 64, 0), here);
            for x in -9..=9 {
                for z in -9..=9 {
                    for y in 63..95 {
                        let f = if y == 63 { state::STONE } else { 0 };
                        s.world_mut(D).set_raw((x, y, z), f);
                    }
                }
            }
            s.world_mut(D).entities.clear();
        }
    }
}

#[test]
fn support_and_pairs() {
    let mut s = world();
    put(&mut s, (0, 64, 0), "torch");
    s.set_block(D, (0, 63, 0), 0);
    expect(&s, (0, 64, 0), "air");
    // both halves of a door go, and opening one opens the other
    usage::put(&mut s, D, (3, 64, 0), st("oak_door[facing=east]"));
    expect(&s, (3, 65, 0), "oak_door[half=upper,facing=east]");
    let lower = s.block(D, (3, 64, 0));
    usage::open(&mut s, D, (3, 64, 0), lower, None);
    expect(&s, (3, 65, 0), "oak_door[half=upper,open=true]");
    s.set_block(D, (3, 65, 0), 0);
    expect(&s, (3, 64, 0), "air");
    usage::put(&mut s, D, (6, 64, 0), st("red_bed[facing=east]"));
    expect(&s, (7, 64, 0), "red_bed[part=head]");
    s.set_block(D, (6, 64, 0), 0);
    expect(&s, (7, 64, 0), "air");
    // sugar cane falls from the bottom up
    put(&mut s, (9, 63, 0), "sand");
    put(&mut s, (10, 63, 0), "water");
    for y in 64..67 {
        put(&mut s, (9, y, 0), "sugar_cane");
    }
    s.set_block(D, (9, 64, 0), 0);
    run(&mut s, 5);
    expect(&s, (9, 66, 0), "air");
}

#[test]
fn block_entities() {
    let mut s = world();
    let p = (0, 64, 0);
    let kind = |s: &Server| s.world(D).chunk_at(p).unwrap().block_entities.get(&p).map(|e| e.kind);
    put(&mut s, p, "waxed_copper_chest");
    assert_eq!(kind(&s), Some(gourd_data::block_entity::CHEST));
    put(&mut s, p, "waxed_copper_chest[facing=east]");
    assert_eq!(kind(&s), Some(gourd_data::block_entity::CHEST));
    put(&mut s, p, "stone");
    assert_eq!(kind(&s), None);
}

#[test]
fn connections() {
    let mut s = world();
    for x in 0..3 {
        put(&mut s, (x, 64, 0), "oak_fence");
        put(&mut s, (x, 64, 3), "cobblestone_wall");
        let w = connect_all(s.world(D), (x, 64, 0), s.block(D, (x, 64, 0)));
        s.set_block(D, (x, 64, 0), w);
        let w = connect_all(s.world(D), (x, 64, 3), s.block(D, (x, 64, 3)));
        s.set_block(D, (x, 64, 3), w);
    }
    expect(&s, (1, 64, 0), "oak_fence[east=true,west=true,north=false]");
    expect(&s, (1, 64, 3), "cobblestone_wall[east=low,west=low,north=none,up=false]");
    put(&mut s, (1, 65, 3), "stone");
    expect(&s, (1, 64, 3), "cobblestone_wall[east=tall,west=tall]");
    s.set_block(D, (2, 64, 0), 0);
    expect(&s, (1, 64, 0), "oak_fence[east=false,west=true]");
    // stairs around a corner
    put(&mut s, (0, 64, 6), "oak_stairs[facing=east]");
    put(&mut s, (1, 64, 6), "oak_stairs[facing=south]");
    assert_ne!(prop(s.block(D, (0, 64, 6)), "shape"), Some("straight"));
    s.set_block(D, (1, 64, 6), 0);
    expect(&s, (0, 64, 6), "oak_stairs[shape=straight]");
    // rails: a line, a slope and a curve
    for p in [(0, 64, 10), (1, 64, 10), (1, 64, 11)] {
        put(&mut s, p, "rail");
    }
    expect(&s, (1, 64, 10), "rail[shape=south_west]");
    put(&mut s, (6, 64, 10), "rail[shape=east_west]");
    put(&mut s, (7, 64, 10), "stone");
    put(&mut s, (7, 65, 10), "rail[shape=east_west]");
    expect(&s, (6, 64, 10), "rail[shape=ascending_east]");
    s.set_block(D, (7, 64, 10), 0);
    expect(&s, (6, 64, 10), "air");
}

#[test]
fn falling_blocks() {
    let mut s = world();
    put(&mut s, (0, 70, 0), "sand");
    put(&mut s, (0, 71, 0), "sand");
    run(&mut s, 60);
    expect(&s, (0, 64, 0), "sand");
    expect(&s, (0, 65, 0), "sand");
    expect(&s, (0, 70, 0), "air");
    put(&mut s, (4, 64, 0), "water");
    put(&mut s, (4, 70, 0), "red_concrete_powder");
    run(&mut s, 60);
    expect(&s, (4, 64, 0), "red_concrete");
    // scaffolding holds six blocks to the side
    put(&mut s, (0, 64, 5), "scaffolding");
    for x in 1..=7 {
        put(&mut s, (x, 64, 5), "scaffolding");
        s.set_block(D, (x, 63, 5), 0);
        s.set_block(D, (x, 62, 5), 0);
    }
    run(&mut s, 20);
    expect(&s, (6, 64, 5), "scaffolding[distance=6]");
    expect(&s, (7, 64, 5), "air");
    assert!(s.world(D).entities.is_empty());
}

#[test]
fn water_and_lava() {
    let mut s = world();
    put(&mut s, (0, 64, 0), "water");
    run(&mut s, 60);
    expect(&s, (1, 64, 0), "water[level=1]");
    expect(&s, (7, 64, 0), "water[level=7]");
    expect(&s, (8, 64, 0), "air");
    expect(&s, (4, 64, 3), "water[level=7]");
    s.set_block(D, (0, 64, 0), 0);
    run(&mut s, 120);
    expect(&s, (1, 64, 0), "air");
    // two sources make a third
    put(&mut s, (0, 64, 0), "water");
    put(&mut s, (2, 64, 0), "water");
    run(&mut s, 20);
    expect(&s, (1, 64, 0), "water[level=0]");
    // it heads for the hole
    let mut s = world();
    s.set_block(D, (3, 63, 0), 0);
    put(&mut s, (0, 64, 0), "water");
    put(&mut s, (1, 64, 0), "torch");
    run(&mut s, 30);
    expect(&s, (1, 64, 0), "water[level=1]");
    expect(&s, (3, 63, 0), "water[level=8]");
    expect(&s, (-1, 64, 0), "air");
    // lava: four blocks far, and stone where it meets water
    put(&mut s, (30, 64, 0), "lava");
    run(&mut s, 200);
    expect(&s, (33, 64, 0), "lava[level=6]");
    expect(&s, (34, 64, 0), "air");
    put(&mut s, (30, 65, 0), "water");
    expect(&s, (30, 64, 0), "obsidian");
    // waterlogged blocks give water
    put(&mut s, (20, 64, 20), "oak_slab[type=bottom,waterlogged=true]");
    run(&mut s, 10);
    expect(&s, (21, 64, 20), "water[level=1]");
    put(&mut s, (40, 64, 40), "sponge");
    put(&mut s, (41, 64, 40), "water");
    expect(&s, (40, 64, 40), "wet_sponge");
    expect(&s, (41, 64, 40), "air");
}

#[test]
fn plants_grow() {
    let mut s = world();
    let ticks = |s: &mut Server, p, n| {
        for _ in 0..n {
            let here = s.block(D, p);
            random_tick(s, D, p, here);
        }
    };
    put(&mut s, (0, 63, 0), "farmland");
    put(&mut s, (0, 64, 0), "wheat");
    put(&mut s, (2, 63, 0), "water");
    ticks(&mut s, (0, 63, 0), 1);
    expect(&s, (0, 63, 0), "farmland[moisture=7]");
    ticks(&mut s, (0, 64, 0), 2000);
    expect(&s, (0, 64, 0), "wheat[age=7]");
    put(&mut s, (0, 63, 4), "farmland");
    put(&mut s, (0, 64, 4), "melon_stem");
    ticks(&mut s, (0, 64, 4), 2000);
    // no soil for the fruit
    expect(&s, (0, 64, 4), "melon_stem[age=7]");
    put(&mut s, (1, 63, 4), "dirt");
    ticks(&mut s, (0, 64, 4), 2000);
    expect(&s, (1, 64, 4), "melon");
    expect(&s, (0, 64, 4), "attached_melon_stem[facing=east]");
    s.set_block(D, (1, 64, 4), 0);
    expect(&s, (0, 64, 4), "melon_stem[age=7]");
    // grass spreads, and dies under stone
    put(&mut s, (0, 63, 10), "grass_block");
    put(&mut s, (1, 63, 10), "dirt");
    ticks(&mut s, (0, 63, 10), 500);
    expect(&s, (1, 63, 10), "grass_block");
    put(&mut s, (0, 64, 10), "stone");
    ticks(&mut s, (0, 63, 10), 1);
    expect(&s, (0, 63, 10), "dirt");
    put(&mut s, (0, 63, 14), "sand");
    put(&mut s, (0, 64, 14), "cactus");
    for y in 64..66 {
        ticks(&mut s, (0, y, 14), 40);
    }
    assert!(is(s.block(D, (0, 65, 14)), block::CACTUS) || is(s.block(D, (0, 65, 14)), block::CACTUS_FLOWER));
    // copper ages completely
    put(&mut s, (0, 64, 20), "cut_copper_stairs[facing=west]");
    ticks(&mut s, (0, 64, 20), 3000);
    expect(&s, (0, 64, 20), "oxidized_cut_copper_stairs[facing=west]");
}

#[test]
fn trees() {
    for kind in ["oak", "birch", "spruce", "jungle", "acacia", "cherry", "poplar"] {
        let mut s = world();
        put(&mut s, (0, 63, 0), "grass_block");
        put(&mut s, (0, 64, 0), &format!("{kind}_sapling[stage=1]"));
        let sapling = s.block(D, (0, 64, 0));
        assert!((0..20).any(|_| super::trees::grow(&mut s, D, (0, 64, 0), sapling)), "{kind}");
        expect(&s, (0, 64, 0), &format!("{kind}_log"));
        expect(&s, (0, 63, 0), "dirt");
        run(&mut s, 10);
        // every leaf knows its way to the trunk
        let all: Vec<_> = (-8..=8).flat_map(|x| (-8..=8).flat_map(move |z| (64..100).map(move |y| (x, y, z)))).collect();
        let leaves: Vec<_> = all.iter().map(|p| s.block(D, *p)).filter(|b| family(*b) == Family::Leaves).collect();
        assert!(leaves.len() > 20, "{kind}: {}", leaves.len());
        let far = leaves.iter().filter(|l| prop_int(**l, "distance") == 7).count();
        assert!(far * 5 < leaves.len(), "{kind}: {far} of {} leaves would decay", leaves.len());
    }
    for kind in ["dark_oak", "pale_oak", "spruce", "jungle"] {
        let mut s = world();
        for p in [(0, 64, 0), (1, 64, 0), (0, 64, 1), (1, 64, 1)] {
            put(&mut s, (p.0, 63, p.2), "dirt");
            put(&mut s, p, &format!("{kind}_sapling"));
        }
        let sapling = s.block(D, (1, 64, 1));
        assert!((0..20).any(|_| super::trees::grow(&mut s, D, (1, 64, 1), sapling)), "{kind}");
        // higher up the trunk may lean
        expect(&s, (0, 65, 0), &format!("{kind}_log"));
    }
    for (plant, ground, part) in [
        ("mangrove_propagule", "mud", "mangrove"),
        ("azalea", "dirt", "oak_log"),
        ("red_mushroom", "mycelium", "mushroom_stem"),
        ("brown_mushroom", "mycelium", "mushroom_stem"),
        ("crimson_fungus", "crimson_nylium", "crimson_stem"),
    ] {
        let mut s = world();
        put(&mut s, (0, 63, 0), ground);
        put(&mut s, (0, 64, 0), plant);
        assert!(
            (0..300).any(|_| {
                super::grow::bonemeal(&mut s, D, (0, 64, 0), UP);
                block_of(s.block(D, (0, 64, 0))).name.starts_with(part)
            }),
            "{plant}: {}",
            state_string(s.block(D, (0, 64, 0)))
        );
    }
}

#[test]
fn fire_and_portals() {
    let mut s = world();
    s.rules.fire_spread_radius_around_player = -1;
    // netherrack burns for ever, stone does not
    put(&mut s, (0, 63, 0), "netherrack");
    assert!(super::fire::ignite(&mut s, D, (0, 64, 0)) && super::fire::ignite(&mut s, D, (5, 64, 0)));
    run(&mut s, 1500);
    expect(&s, (0, 64, 0), "fire");
    expect(&s, (5, 64, 0), "air");
    for x in 0..5 {
        put(&mut s, (x, 64, 20), "oak_planks");
    }
    assert!(super::fire::ignite(&mut s, D, (0, 65, 20)));
    run(&mut s, 6000);
    let left = (0..5).filter(|x| is(s.block(D, (*x, 64, 20)), block::OAK_PLANKS)).count();
    assert!(left < 5, "{left} planks left");
    for x in 0..4 {
        for y in 0..5 {
            if x == 0 || x == 3 || y == 0 || y == 4 {
                put(&mut s, (x, 64 + y, -10), "obsidian");
            }
        }
    }
    assert!(super::fire::ignite(&mut s, D, (1, 65, -10)));
    for (x, y) in [(1, 65), (2, 65), (1, 67), (2, 67)] {
        expect(&s, (x, y, -10), "nether_portal[axis=x]");
    }
    s.set_block(D, (0, 66, -10), 0);
    expect(&s, (2, 67, -10), "air");
}

/// Prints how long the random ticks of 400 chunks take: `cargo test -p gourd-server random_tick_speed -- --nocapture`.
#[test]
fn random_tick_speed() {
    let mut s = world();
    for (x, z) in (-10..10).flat_map(|x| (-10..10).map(move |z| (x, z))) {
        let mut c = Chunk::new(D, (x, z));
        for i in 0..16 * 16 {
            (-64..63).for_each(|y| _ = c.set(x * 16 + i % 16, y, z * 16 + i / 16, state::STONE));
            c.set(x * 16 + i % 16, 63, z * 16 + i / 16, state::GRASS_BLOCK);
            c.set(x * 16 + i % 16, 70, z * 16 + i / 16, st("oak_leaves[distance=1]"));
        }
        s.world_mut(D).chunks.insert((x, z), c);
    }
    let near: Vec<_> = (-10..10).flat_map(|x| (-10..10).map(move |z| (x, z))).collect();
    tick_chunks(&mut s, D, &near);
    let start = std::time::Instant::now();
    for _ in 0..50 {
        s.game_time += 1;
        tick_chunks(&mut s, D, &near);
    }
    let each = start.elapsed() / 50;
    println!("400 chunks: {each:?} per tick");
    assert!(each.as_millis() < 20);
}
