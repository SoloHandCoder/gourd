use super::*;
use crate::Config;
use crate::entity::{Body, Kind as EntityKind};
use gourd_data::{entity, item, parse_state, state, state_string};
use gourd_protocol::ItemStack;
use gourd_world::BlockEntity;

const O: Dim = Dim::Overworld;
/// First free layer of the flat world.
const Y: i32 = -60;

struct Test(Server);
impl std::ops::Deref for Test {
    type Target = Server;
    fn deref(&self) -> &Server {
        &self.0
    }
}
impl std::ops::DerefMut for Test {
    fn deref_mut(&mut self) -> &mut Server {
        &mut self.0
    }
}
/// Heights are relative to the ground.
impl Test {
    fn new() -> Self {
        let config = Config {
            address: "127.0.0.1:0".into(),
            online_mode: false,
            world_type: "flat".into(),
            // animals of new chunks would step on plates and tripwires
            spawn_mobs: false,
            world_dir: String::new(),
            plugin_dir: String::new(),
            ..Config::default()
        };
        let mut s = Server::start(config).unwrap();
        for x in -1..=1 {
            for z in -1..=1 {
                s.load_chunk_now(O, (x, z));
            }
        }
        Test(s)
    }
    fn put(&mut self, x: i32, y: i32, z: i32, st: &str) {
        let st = parse_state(st).unwrap_or_else(|| panic!("{st}"));
        self.set_block(O, (x, Y + y, z), st);
    }
    fn at(&self, x: i32, y: i32, z: i32) -> State {
        self.block(O, (x, Y + y, z))
    }
    fn name(&self, x: i32, y: i32, z: i32) -> &'static str {
        block_of(self.at(x, y, z)).name
    }
    fn is(&self, x: i32, y: i32, z: i32, name: &str) -> bool {
        prop_on(self.at(x, y, z), name)
    }
    fn power(&self, x: i32, y: i32, z: i32) -> u8 {
        facts(self.at(x, y, z)).power
    }
    fn wait(&mut self, ticks: u32) {
        (0..ticks).for_each(|_| self.0.tick());
    }
    /// Flips a lever or presses a button as a player would.
    fn lever(&mut self, x: i32, y: i32, z: i32, on: bool) {
        let p = (x, Y + y, z);
        let st = self.block(O, p);
        self.set_block(O, p, set(st, "powered", on));
        around(&mut self.0, O, offset(p, opposite(facts(st).facing as usize)), info(st).block, None);
    }
    fn fill(&mut self, x: i32, y: i32, z: i32, kind: u16, items: Vec<ItemStack>) {
        let p = (x, Y + y, z);
        self.world_mut(O).chunk_at_mut(p).unwrap().block_entities.insert(p, BlockEntity { kind, items, nbt: gourd_protocol::Nbt::Compound(vec![]) });
    }
    fn entity(&mut self, kind: u16, x: f64, y: f64, z: f64) -> EntityId {
        self.0.spawn(Body::new(kind, O, [x, Y as f64 + y, z]), EntityKind::Other)
    }
    fn count(&self, kind: u16) -> usize {
        self.world(O).entities.values().filter(|e| e.body.kind == kind).count()
    }
}

#[test]
fn wire_line_and_lamp() {
    let mut t = Test::new();
    for x in 1..=16 {
        t.put(x, 0, 0, "redstone_wire");
    }
    t.put(0, 0, 0, "lever[face=floor]");
    t.put(15, 0, 1, "redstone_lamp");
    t.put(15, 0, -1, "redstone_lamp");
    assert_eq!(prop(t.at(3, 0, 0), "north"), Some("none"));
    assert_eq!(prop(t.at(3, 0, 0), "east"), Some("side"));
    t.lever(0, 0, 0, true);
    assert_eq!((1..=16).map(|x| t.power(x, 0, 0)).collect::<Vec<_>>(), (0..=15).rev().collect::<Vec<_>>());
    assert!(!t.is(15, 0, 1, "lit"), "wire passing by does not power");
    t.put(16, 0, 0, "air");
    t.put(15, 0, 0, "redstone_lamp");
    assert!(t.is(15, 0, 0, "lit"));
    t.lever(0, 0, 0, false);
    assert!((1..15).all(|x| t.power(x, 0, 0) == 0));
    t.wait(3);
    assert!(t.is(15, 0, 0, "lit"));
    t.wait(1);
    assert!(!t.is(15, 0, 0, "lit"));
}

#[test]
fn wire_slopes() {
    let mut t = Test::new();
    for (x, top) in [(1, "stone"), (4, "glass")] {
        t.put(x, 0, 0, "redstone_wire");
        t.put(x + 1, 0, 0, top);
        t.put(x + 1, 1, 0, "redstone_wire");
    }
    assert_eq!(prop(t.at(1, 0, 0), "east"), Some("up"));
    t.put(0, 0, 0, "redstone_block");
    assert_eq!((t.power(1, 0, 0), t.power(2, 1, 0)), (15, 14));
    // power climbs glass but does not come down
    t.put(4, 0, 1, "redstone_block");
    assert_eq!(t.power(5, 1, 0), 14);
    t.put(4, 0, 1, "air");
    t.put(5, 1, 1, "redstone_block");
    assert_eq!((t.power(5, 1, 0), t.power(4, 0, 0)), (15, 0));
    // a block on top cuts the slope
    t.put(1, 1, 0, "stone");
    assert_eq!((t.power(2, 1, 0), prop(t.at(1, 0, 0), "east")), (0, Some("side")));
}

/// Random mazes must end up exactly where updating wire by wire would settle.
#[test]
fn wire_matches_simple_model() {
    use rand::{Rng, SeedableRng};
    let mut t = Test::new();
    let mut r = rand::rngs::StdRng::seed_from_u64(7);
    let blocks = ["air", "stone", "glass", "redstone_wire", "redstone_wire", "redstone_wire", "redstone_block", "stone_slab[type=top]"];
    for step in 0..1500 {
        let (x, y, z) = (r.random_range(0..6), r.random_range(0..4), r.random_range(0..6));
        let b = blocks[r.random_range(0..blocks.len())];
        if t.name(x, y, z) != b {
            t.put(x, y, z, b);
        }
        if step % 10 != 0 {
            continue;
        }
        let w = t.world(O);
        let cells = || (0..6).flat_map(|x| (0..4).flat_map(move |y| (0..6).map(move |z| (x, Y + y, z))));
        let wires: Vec<_> = cells().filter(|p| facts(w.get(*p)).kind == Kind::Wire).collect();
        let solid = |p| signal::conductor(w.get(p));
        let mut power: HashMap<BlockPos, u8> = wires.iter().map(|p| (*p, signal::best_without_wires(w, *p))).collect();
        for _ in 0..16 {
            for &p in &wires {
                let mut best = power[&p];
                for d in 2..6 {
                    let n = offset(p, d);
                    let slope = if !solid(n) { Some(offset(n, DOWN)) } else { (!solid(offset(p, UP))).then(|| offset(n, UP)) };
                    for q in [Some(n), slope].into_iter().flatten() {
                        best = best.max(power.get(&q).copied().unwrap_or(0).saturating_sub(1));
                    }
                }
                power.insert(p, best);
            }
        }
        for p in wires {
            assert_eq!(facts(w.get(p)).power, power[&p], "step {step} at {p:?}");
        }
    }
}

#[test]
fn torches_invert_and_burn_out() {
    let mut t = Test::new();
    t.put(1, 0, 0, "stone");
    t.put(2, 0, 0, "redstone_wall_torch[facing=east]");
    t.put(0, 0, 0, "lever[face=wall,facing=west]");
    t.lever(0, 0, 0, true);
    t.wait(1);
    assert!(t.is(2, 0, 0, "lit"));
    t.wait(1);
    assert!(!t.is(2, 0, 0, "lit"));
    t.lever(0, 0, 0, false);
    t.wait(2);
    assert!(t.is(2, 0, 0, "lit"));
    // a torch powering its own block through wire on top flickers and burns out
    t.put(5, 0, 5, "stone");
    t.put(5, 1, 5, "redstone_wire");
    t.put(6, 1, 5, "stone");
    t.put(6, 0, 5, "redstone_wall_torch[facing=east]");
    let mut flips = 0;
    let mut was = true;
    for _ in 0..100 {
        t.wait(1);
        flips += (t.is(6, 0, 5, "lit") != was) as u32;
        was = t.is(6, 0, 5, "lit");
    }
    assert_eq!((flips, was), (15, false), "eight times off, then burnt out");
}

#[test]
fn repeater_delay_and_lock() {
    let mut t = Test::new();
    t.put(0, 0, 0, "lever[face=floor]");
    // facing is towards the input
    t.put(1, 0, 0, "repeater[facing=west,delay=4]");
    t.put(2, 0, 0, "redstone_wire");
    t.lever(0, 0, 0, true);
    t.wait(7);
    assert_eq!(t.power(2, 0, 0), 0);
    t.wait(1);
    assert_eq!(t.power(2, 0, 0), 15);
    // a repeater into its side locks it
    t.put(1, 0, 2, "redstone_block");
    t.put(1, 0, 1, "repeater[facing=south]");
    t.wait(3);
    assert!(t.is(1, 0, 0, "locked"));
    t.lever(0, 0, 0, false);
    t.wait(20);
    assert_eq!(t.power(2, 0, 0), 15);
    t.put(1, 0, 2, "air");
    t.wait(2 + 8);
    assert!(!t.is(1, 0, 0, "locked"));
    assert_eq!(t.power(2, 0, 0), 0);
    // a short pulse comes out as long as the delay
    t.lever(0, 0, 0, true);
    t.wait(1);
    t.lever(0, 0, 0, false);
    let on = (0..30).filter(|_| {
        t.wait(1);
        t.power(2, 0, 0) == 15
    });
    assert_eq!(on.count(), 8);
}

#[test]
fn repeater_clock_keeps_going() {
    let mut t = Test::new();
    t.put(1, 0, 0, "repeater[facing=west]");
    t.put(2, 0, 0, "redstone_wire");
    t.put(2, 0, 1, "redstone_wire");
    t.put(1, 0, 1, "repeater[facing=east]");
    t.put(0, 0, 1, "redstone_wire");
    t.put(0, 0, 0, "redstone_wire");
    t.put(-1, 0, 0, "lever[face=floor]");
    t.lever(-1, 0, 0, true);
    t.wait(1);
    t.lever(-1, 0, 0, false);
    let mut seen = vec![];
    for _ in 0..40 {
        t.wait(1);
        seen.push(t.power(2, 0, 0) > 0);
    }
    assert!((4..40).all(|i| seen[i] == seen[i - 4]), "period of 4 ticks: {seen:?}");
    assert!(seen[30..].contains(&true) && seen[30..].contains(&false));
}

#[test]
fn comparators() {
    let mut t = Test::new();
    t.put(1, 0, 0, "comparator[facing=west]");
    t.put(2, 0, 0, "redstone_wire");
    t.put(0, 0, 0, "cake[bites=2]");
    t.wait(2);
    assert_eq!(t.power(2, 0, 0), 10);
    t.put(0, 0, 0, "composter[level=8]");
    t.wait(2);
    assert_eq!(t.power(2, 0, 0), 8);
    // side input: 15 at the block, 13 two wires on
    t.put(1, 0, 4, "redstone_block");
    for z in 1..4 {
        t.put(1, 0, z, "redstone_wire");
    }
    t.wait(2);
    assert_eq!((t.power(1, 0, 1), t.power(2, 0, 0)), (13, 0));
    t.put(0, 0, 0, "redstone_block");
    t.wait(2);
    assert_eq!(t.power(2, 0, 0), 15);
    t.put(1, 0, 0, "comparator[facing=west,mode=subtract]");
    t.wait(2);
    assert_eq!(t.power(2, 0, 0), 2);
    // containers, through a solid block, noticed without any block update
    t.put(1, 0, 1, "air");
    t.put(0, 0, 0, "stone");
    t.put(-1, 0, 0, "barrel");
    let mut items = vec![ItemStack::EMPTY; 27];
    items[0] = ItemStack::new(item::STONE, 64);
    t.fill(-1, 0, 0, gourd_data::block_entity::BARREL, items.clone());
    t.wait(4);
    assert_eq!(t.power(2, 0, 0), 1);
    items.fill(ItemStack::new(item::STONE, 64));
    t.fill(-1, 0, 0, gourd_data::block_entity::BARREL, items);
    t.wait(4);
    assert_eq!(t.power(2, 0, 0), 15);
}

#[test]
fn observer_pulse_and_clock() {
    let mut t = Test::new();
    t.put(1, 0, 0, "observer[facing=west]");
    t.put(2, 0, 0, "redstone_wire");
    t.wait(5);
    t.put(0, 0, 0, "stone");
    let pulse: Vec<bool> = (0..6)
        .map(|_| {
            t.wait(1);
            t.power(2, 0, 0) == 15
        })
        .collect();
    assert_eq!(pulse, [false, true, true, false, false, false]);
    // two observers watching each other never stop
    t.put(5, 0, 0, "observer[facing=east]");
    t.put(6, 0, 0, "observer[facing=west]");
    t.wait(50);
    let on = (0..42).filter(|_| {
        t.wait(1);
        t.is(5, 0, 0, "powered")
    });
    assert_eq!(on.count(), 14, "on for 2 of 6 ticks");
}

#[test]
fn flip_flops() {
    let mut t = Test::new();
    // a copper bulb changes on every button press
    t.put(0, 0, 0, "waxed_copper_bulb");
    t.put(1, 0, 0, "stone_button[face=wall,facing=east]");
    for want in [true, false, true] {
        let st = t.at(1, 0, 0);
        sensors::press_button(&mut t, O, (1, Y, 0), st, None);
        assert_eq!(t.is(0, 0, 0, "lit"), want);
        t.wait(19);
        assert!(t.is(1, 0, 0, "powered"));
        t.wait(1);
        assert!(!t.is(1, 0, 0, "powered"));
    }
    // a sticky piston drops its block on a short pulse and takes it back on the next
    t.put(5, 0, 0, "sticky_piston[facing=east]");
    t.put(6, 0, 0, "stone");
    t.put(4, 0, 0, "observer[facing=west]");
    t.wait(10);
    for (i, want) in [7, 6, 7].into_iter().enumerate() {
        t.put(3, 0, 0, if i % 2 == 0 { "dirt" } else { "air" });
        t.wait(12);
        assert_eq!(t.name(want, 0, 0), "stone", "press {i}");
        assert_eq!(t.name(13 - want, 0, 0), "air");
        assert!(!t.is(5, 0, 0, "extended"));
    }
}

#[test]
fn piston_door() {
    let mut t = Test::new();
    // two sticky pistons on each side of a 2x2 opening
    for y in 0..2 {
        t.put(0, y, 0, "sticky_piston[facing=east]");
        t.put(1, y, 0, "oak_planks");
        t.put(5, y, 0, "sticky_piston[facing=west]");
        t.put(4, y, 0, "oak_planks");
    }
    let closed = |t: &Test| (0..2).all(|y| t.name(2, y, 0) == "oak_planks" && t.name(3, y, 0) == "oak_planks");
    let row = |t: &Test| (0..2).map(|y| (0..6).map(|x| t.name(x, y, 0)).collect()).collect::<Vec<Vec<_>>>();
    for on in [true, false, true, false] {
        for y in 0..2 {
            for x in [-1, 6] {
                t.put(x, y, 0, if on { "redstone_block" } else { "air" });
            }
        }
        t.wait(1);
        assert_eq!(t.name(1, 0, 0), "moving_piston");
        t.wait(2);
        assert_eq!(closed(&t), on, "{:?}", row(&t));
    }
    assert!((0..2).all(|y| t.name(2, y, 0) == "air" && t.name(1, y, 0) == "oak_planks" && !t.is(0, y, 0, "extended")));
    assert!(t.world(O).redstone.moving.is_empty());
}

#[test]
fn piston_rules() {
    let mut t = Test::new();
    // twelve blocks move, thirteen don't
    for (z, n) in [(0, 12), (2, 13)] {
        t.put(0, 0, z, "piston[facing=east]");
        for x in 1..=n {
            t.put(x, 0, z, "stone");
        }
        t.put(0, 1, z, "redstone_block");
        t.wait(4);
        assert_eq!(t.is(0, 0, z, "extended"), n == 12);
        assert_eq!(t.name(n + 1, 0, z), if n == 12 { "stone" } else { "air" });
    }
    assert_eq!(state_string(t.at(1, 0, 0)), "minecraft:piston_head[facing=east,short=false,type=normal]");
    // breaking the head takes the base along
    t.put(1, 0, 0, "air");
    assert_eq!(t.name(0, 0, 0), "air");
    // obsidian and containers stay, plants break
    for (z, b, moves) in [(4, "obsidian", false), (6, "barrel", false), (8, "poppy", true)] {
        t.put(0, 0, z, "piston[facing=east]");
        t.put(1, 0, z, b);
        t.put(0, 1, z, "redstone_block");
        t.wait(4);
        assert_eq!(t.is(0, 0, z, "extended"), moves, "{b}");
    }
    // quasi-connectivity: power next to the space above, but only noticed on an update
    t.put(0, 0, 10, "piston[facing=up]");
    t.put(1, 1, 10, "redstone_block");
    t.wait(4);
    assert!(!t.is(0, 0, 10, "extended"));
    t.put(1, 0, 10, "stone");
    t.wait(4);
    assert!(t.is(0, 0, 10, "extended"));
}

#[test]
fn slime_and_honey() {
    let mut t = Test::new();
    t.put(0, 1, 0, "sticky_piston[facing=east]");
    t.put(1, 1, 0, "slime_block");
    t.put(1, 2, 0, "stone");
    t.put(1, 1, 1, "honey_block");
    t.put(1, 1, -1, "slime_block");
    t.put(1, 1, -2, "dirt");
    t.put(-1, 1, 0, "redstone_block");
    t.wait(4);
    assert_eq!([t.name(2, 1, 0), t.name(2, 2, 0), t.name(2, 1, -1), t.name(2, 1, -2)], ["slime_block", "stone", "slime_block", "dirt"]);
    assert_eq!(t.name(1, 1, 1), "honey_block", "slime and honey don't stick to each other");
    t.put(-1, 1, 0, "air");
    t.wait(4);
    assert_eq!([t.name(1, 1, 0), t.name(1, 2, 0), t.name(1, 1, -2)], ["slime_block", "stone", "dirt"]);
}

/// The classic two-way engine: moves on its own after a nudge.
#[test]
fn flying_machine() {
    let mut t = Test::new();
    t.put(0, 3, 0, "observer[facing=west]");
    t.put(1, 3, 0, "sticky_piston[facing=east]");
    t.put(2, 3, 0, "slime_block");
    t.put(0, 3, 1, "slime_block");
    t.put(1, 3, 1, "slime_block");
    t.put(2, 3, 1, "piston[facing=west]");
    t.put(3, 3, 1, "observer[facing=east]");
    t.wait(20);
    let find = |t: &Test, name: &str| (-8..16).filter(|x| (0..2).any(|z| t.name(*x, 3, z) == name)).collect::<Vec<_>>();
    let before = find(&t, "observer");
    t.put(4, 3, 1, "stone");
    t.put(4, 3, 1, "air");
    t.wait(60);
    let after = find(&t, "observer");
    assert_eq!(after.len(), before.len(), "nothing lost: {before:?} {after:?}");
    assert_ne!(before, after);
}

#[test]
fn pistons_push_entities() {
    let mut t = Test::new();
    t.put(0, 0, 0, "piston[facing=east]");
    let pig = t.entity(entity::PIG, 1.6, 0.0, 0.5);
    let up = t.entity(entity::PIG, 5.5, 1.0, 0.5);
    t.put(5, 0, 0, "piston[facing=up]");
    t.put(-1, 0, 0, "redstone_block");
    t.put(6, 0, 0, "redstone_block");
    t.wait(5);
    let pos = |t: &Test, id| t.body(id).unwrap().pos;
    // the face stops at x = 2, the pig is 0.9 wide
    assert!((pos(&t, pig)[0] - 2.45).abs() < 0.05, "{:?}", pos(&t, pig));
    assert!((pos(&t, up)[1] - (Y as f64 + 2.0)).abs() < 0.05, "{:?}", pos(&t, up));
}

#[test]
fn doors_gates_rails_hopper() {
    let mut t = Test::new();
    t.put(1, 0, 0, "iron_door[half=lower]");
    t.put(1, 1, 0, "iron_door[half=upper]");
    t.put(1, 0, 2, "oak_trapdoor");
    t.put(1, 0, 4, "oak_fence_gate");
    t.put(1, 0, 6, "hopper");
    for z in [0, 2, 4, 6] {
        t.put(0, 0, z, "redstone_block");
    }
    assert!(t.is(1, 0, 0, "open") && t.is(1, 1, 0, "open") && t.is(1, 0, 2, "open") && t.is(1, 0, 4, "open") && !t.is(1, 0, 6, "enabled"));
    t.put(0, 0, 0, "air");
    assert!(!t.is(1, 0, 0, "open") && !t.is(1, 1, 0, "open"));
    // power reaches eight rails past the powered one
    for x in 0..12 {
        t.put(x, 0, 10, "powered_rail[shape=east_west]");
    }
    t.put(0, 0, 11, "redstone_block");
    assert_eq!((0..12).filter(|x| t.is(*x, 0, 10, "powered")).count(), 9);
    t.put(0, 0, 11, "air");
    assert_eq!((0..12).filter(|x| t.is(*x, 0, 10, "powered")).count(), 0);
}

#[test]
fn plates_and_tripwire() {
    let mut t = Test::new();
    t.put(0, 0, 0, "oak_pressure_plate");
    t.put(2, 0, 0, "stone_pressure_plate");
    t.put(4, 0, 0, "light_weighted_pressure_plate");
    t.put(0, 0, 1, "redstone_wire");
    let drop = |t: &mut Test, x: f64| t.0.drop_item(O, [x, Y as f64, 0.5], [0.0; 3], ItemStack::new(item::STONE, 1), 1000).unwrap();
    let ids = [drop(&mut t, 0.5), drop(&mut t, 2.5), drop(&mut t, 4.4), drop(&mut t, 4.6)];
    t.wait(1);
    assert_eq!([t.power(0, 0, 0), t.power(2, 0, 0), t.power(4, 0, 0), t.power(0, 0, 1)], [15, 0, 2, 15]);
    for id in ids {
        t.world_mut(O).entities.get_mut(&id).unwrap().removed = true;
    }
    t.wait(22);
    assert_eq!([t.power(0, 0, 0), t.power(4, 0, 0), t.power(0, 0, 1)], [0, 0, 0]);

    t.put(-1, 1, 5, "stone");
    t.put(6, 1, 5, "stone");
    t.put(0, 1, 5, "tripwire_hook[facing=east]");
    t.put(5, 1, 5, "tripwire_hook[facing=west]");
    for x in 1..5 {
        t.put(x, 1, 5, "tripwire");
    }
    t.put(-2, 1, 5, "redstone_wire");
    t.wait(11);
    assert!(t.is(0, 1, 5, "attached") && t.is(5, 1, 5, "attached") && t.is(3, 1, 5, "attached") && t.is(3, 1, 5, "west"));
    let pig = t.entity(entity::PIG, 2.5, 1.0, 5.5);
    t.wait(2);
    assert!(t.is(0, 1, 5, "powered") && t.is(5, 1, 5, "powered"));
    assert_eq!(t.power(-2, 1, 5), 15, "through the block it hangs on");
    t.world_mut(O).entities.get_mut(&pig).unwrap().removed = true;
    t.wait(25);
    assert!(!t.is(0, 1, 5, "powered"));
    t.put(2, 1, 5, "air");
    assert!(t.is(0, 1, 5, "powered"), "cutting the line gives a pulse");
    t.wait(11);
    assert!(!t.is(0, 1, 5, "attached") && !t.is(5, 1, 5, "attached"));
}

#[test]
fn tnt_and_dispensers() {
    let mut t = Test::new();
    t.put(0, 0, 0, "tnt");
    t.put(1, 0, 0, "redstone_block");
    assert_eq!((t.name(0, 0, 0), t.count(entity::TNT)), ("air", 1));
    t.wait(79);
    assert_eq!(t.count(entity::TNT), 1);
    t.wait(1);
    assert_eq!(t.count(entity::TNT), 0);

    let be = gourd_data::block_entity::DISPENSER;
    let slots = |i: ItemStack| {
        let mut v = vec![ItemStack::EMPTY; 9];
        v[4] = i;
        v
    };
    let content = |t: &Test, x, z| signal::block_entity(t.world(O), (x, Y, z)).unwrap().items.iter().find(|i| !i.is_empty()).cloned();
    let fire = |t: &mut Test, z: i32| {
        t.put(4, 0, z, "redstone_block");
        t.wait(4);
        t.put(4, 0, z, "air");
    };
    t.put(5, 0, 0, "dispenser[facing=east]");
    t.fill(5, 0, 0, be, slots(ItemStack::new(item::WATER_BUCKET, 1)));
    fire(&mut t, 0);
    assert_eq!((t.at(6, 0, 0), content(&t, 5, 0).unwrap().id), (state::WATER, item::BUCKET));
    fire(&mut t, 0);
    assert_eq!((t.at(6, 0, 0), content(&t, 5, 0).unwrap().id), (0, item::WATER_BUCKET));

    t.put(5, 0, 3, "dispenser[facing=east]");
    t.fill(5, 0, 3, be, slots(ItemStack::new(item::FLINT_AND_STEEL, 1)));
    t.put(6, 0, 3, "tnt");
    fire(&mut t, 3);
    assert_eq!((t.name(6, 0, 3), t.count(entity::TNT), content(&t, 5, 3).unwrap().damage()), ("air", 1, 1));

    // droppers fill containers, dispensers throw plain items out
    t.put(5, 0, 6, "dropper[facing=east]");
    t.fill(5, 0, 6, gourd_data::block_entity::DROPPER, slots(ItemStack::new(item::STONE, 2)));
    t.put(6, 0, 6, "barrel");
    t.fill(6, 0, 6, gourd_data::block_entity::BARREL, vec![ItemStack::EMPTY; 27]);
    fire(&mut t, 6);
    assert_eq!((content(&t, 5, 6).unwrap().count, content(&t, 6, 6).unwrap().count), (1, 1));
    t.put(6, 0, 6, "air");
    fire(&mut t, 6);
    // one from the broken barrel, one from the dropper; they may have merged
    let stone =
        |e: &crate::entity::Entity| if let crate::entity::Kind::Item(i) = &e.kind { i.item.count * (i.item.id == item::STONE) as i32 } else { 0 };
    let stones: i32 = t.world(O).entities.values().filter(|e| !e.removed).map(stone).sum();
    assert_eq!((content(&t, 5, 6), stones), (None, 2));
    assert!(!t.is(5, 0, 6, "triggered"));
}

#[test]
fn notes_daylight_target() {
    let mut t = Test::new();
    t.put(0, 0, 0, "note_block");
    assert_eq!(prop(t.at(0, 0, 0), "instrument"), Some("harp"));
    t.put(0, 1, 5, "note_block");
    t.put(0, 0, 5, "glass");
    assert_eq!(prop(t.at(0, 1, 5), "instrument"), Some("hat"));
    t.put(3, 0, 0, "daylight_detector");
    t.0.day_time = 6000 - 1;
    t.wait(20);
    assert_eq!(t.power(3, 0, 0), 15);
    t.0.day_time = 18000;
    t.wait(20);
    assert_eq!(t.power(3, 0, 0), 0);
    assert_eq!((sky_darken(6000), sky_darken(18000), sky_darken(0)), (0, 11, 0));

    t.put(6, 0, 0, "target");
    let arrow = t.entity(entity::ARROW, 6.5, 3.0, 0.5);
    projectile_hit(&mut t, O, (6, Y, 0), 1, [6.5, Y as f64 + 1.0, 0.5], arrow);
    assert_eq!(t.power(6, 0, 0), 15);
    t.wait(20);
    assert_eq!(t.power(6, 0, 0), 0);
}

/// A big wire field must stay cheap to switch.
#[test]
fn wire_field_is_fast() {
    let mut t = Test::new();
    for x in 0..16 {
        for z in 0..16 {
            t.put(x, 0, z, "redstone_wire");
        }
    }
    // the fastest one, as other programs may slow the rest down
    let switch = |_| {
        let start = std::time::Instant::now();
        t.put(8, 1, 8, "redstone_block");
        t.put(8, 1, 8, "air");
        start.elapsed() / 2
    };
    let each = (0..20).map(switch).min().unwrap();
    println!("{each:?} per switch of a 16x16 wire field");
    assert!(each.as_millis() < 20, "{each:?} per switch");
}

/// A chunk saved while a block is moving finishes the move after loading.
#[test]
fn moving_blocks_survive_reload() {
    let mut t = Test::new();
    t.put(0, 0, 0, "piston[facing=east]");
    t.put(1, 0, 0, "oak_log[axis=x]");
    t.put(0, 1, 0, "redstone_block");
    t.wait(1);
    assert_eq!(t.name(2, 0, 0), "moving_piston");
    let w = t.world_mut(O);
    let nbt = &w.chunk_at((2, Y, 0)).unwrap().block_entities[&(2, Y, 0)].nbt;
    assert_eq!(nbt.get("blockState").and_then(|b| b.str("id")), Some("minecraft:oak_log"), "what clients read");
    w.redstone.moving.clear();
    t.wait(24);
    assert_eq!(state_string(t.at(2, 0, 0)), "minecraft:oak_log[axis=x]");
    assert_eq!(t.name(1, 0, 0), "piston_head");
}
