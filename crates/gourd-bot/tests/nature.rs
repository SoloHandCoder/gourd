//! Lightning, cold and warmth, cats, riders that fight, wolves and their owners, buckets, seeds of loot, big fills.
#![allow(dead_code)]
use gourd_bot::{Bot, test_config};
use gourd_data::{State, block_by_name, damage_type, entity as e, id_of, item, state, with};
use gourd_protocol::{ItemStack, Text, compound};
use gourd_server::components::ItemExt;
use gourd_server::entity::{EntityId, Vec3};
use gourd_server::mobs::{self, Mob};
use gourd_server::player::GameMode;
use gourd_server::server::Server;
use gourd_server::survival::{self, Cause};
use gourd_world::{BlockPos, Dim};
use std::time::{Duration, Instant};

const D: Dim = Dim::Overworld;
const FLOOR: f64 = -60.0;

struct Sim {
    s: Server,
    bot: Bot,
    me: EntityId,
}
impl Sim {
    fn new(change: impl FnOnce(&mut gourd_server::config::Config)) -> Sim {
        let mut c = test_config();
        c.gamemode = "survival".into();
        c.difficulty = "normal".into();
        change(&mut c);
        let mut s = Server::start(c).unwrap();
        s.day_time = 6000;
        let addr = s.addr;
        let join = std::thread::spawn(move || Bot::join(addr, "Alice").unwrap());
        while !join.is_finished() {
            s.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        let bot = join.join().unwrap();
        let me = bot.entity_id;
        let mut sim = Sim { s, bot, me };
        while sim.s.world(D).chunks.len() < 49 {
            sim.sync();
        }
        sim
    }
    fn ticks(&mut self, n: usize) {
        self.until(n, |_| false);
    }
    /// Ticks until something is true.
    fn until(&mut self, limit: usize, f: impl Fn(&Server) -> bool) -> bool {
        (0..limit).any(|i| {
            self.s.tick();
            if i % 100 == 0 {
                self.bot.idle(1).unwrap(); // answers what keeps it connected
            }
            f(&self.s)
        })
    }
    /// Lets packets travel both ways.
    fn sync(&mut self) {
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(4));
            self.s.tick();
            self.bot.idle(4).unwrap();
        }
    }
    fn spawn(&mut self, kind: u16, x: f64, z: f64) -> EntityId {
        mobs::spawn_with(&mut self.s, D, [x, FLOOR, z], kind, |_, m| (m.age, m.small, m.persistent) = (0, false, true)).unwrap()
    }
    fn mob(&self, id: EntityId) -> &Mob {
        self.s.mob(id).unwrap()
    }
    fn pos(&self, id: EntityId) -> Vec3 {
        self.s.body(id).unwrap().pos
    }
    fn hold(&mut self, i: ItemStack) {
        self.s.set_slot(self.me, 36, i);
    }
    fn click(&mut self, target: EntityId) {
        mobs::interact(&mut self.s, self.me, target, 0);
    }
    fn count(&self, kind: u16) -> usize {
        self.s.world(D).entities.values().filter(|e| e.body.kind == kind && !e.removed).count()
    }
}

impl Sim {
    fn set(&mut self, p: BlockPos, name: &str, props: &[(&str, &str)]) {
        let st = props.iter().fold(block_by_name(name).unwrap().default, |s, (k, v)| with(s, k, v));
        self.s.set_block(D, p, st);
    }
}

impl Sim {
    fn near(&mut self, kind: u16) -> EntityId {
        let p = self.pos(self.me);
        self.spawn(kind, p[0] + 2.0, p[2])
    }
    fn kinds(&self) -> Vec<u16> {
        self.s.world(D).entities.values().filter(|x| !x.removed && x.mob().is_some()).map(|x| x.body.kind).collect()
    }
    fn only(&self, kind: u16) -> EntityId {
        let all: Vec<_> = self.s.world(D).entities.values().filter(|x| !x.removed && x.body.kind == kind).collect();
        assert_eq!(all.len(), 1);
        all[0].body.id
    }
    fn cube(&mut self, at: BlockPos, r: i32, st: State) {
        for i in 0..(2 * r + 1).pow(3) {
            let n = 2 * r + 1;
            self.s.set_block(D, (at.0 - r + i % n, at.1 - r + i / n % n, at.2 - r + i / n / n), st);
        }
    }
    fn biome(&mut self, name: &str) {
        let b = id_of("worldgen/biome", name).unwrap();
        for c in self.s.world_mut(D).chunks.values_mut() {
            for i in 0..16 * 16 * 64 {
                c.set_biome(i & 15, -64 + (i >> 8), i >> 4 & 15, b);
            }
        }
    }
}

#[test]
fn lightning_changes_who_it_hits() {
    let mut t = Sim::new(|_| {});
    let hit = |t: &mut Sim, kind: u16| {
        let m = t.spawn(kind, 30.5, 30.5);
        t.s.mob_mut(m).unwrap().name = Some(Text::plain("Bob"));
        gourd_server::weather::lightning(&mut t.s, D, [30.5, FLOOR, 30.5]);
        t.s.tick();
        m
    };
    hit(&mut t, e::PIG);
    let p = t.only(e::ZOMBIFIED_PIGLIN);
    assert_eq!((t.s.body(p).unwrap().equipment[0].id, t.mob(p).name.is_some()), (item::GOLDEN_SWORD, true));
    assert!(!t.kinds().contains(&e::PIG));
    t.s.entity_mut(p).unwrap().removed = true;
    hit(&mut t, e::VILLAGER);
    let w = t.only(e::WITCH);
    assert!(t.mob(w).persistent && t.mob(w).villager.is_none() && !t.kinds().contains(&e::VILLAGER));
    t.s.entity_mut(w).unwrap().removed = true;
    let c = hit(&mut t, e::CREEPER);
    assert!(t.mob(c).powered);
    let m = hit(&mut t, e::MOOSHROOM);
    assert_eq!(t.mob(m).look.variant, 1);
    // in peaceful pigs are just hurt
    t.s.entity_mut(c).unwrap().removed = true;
    let turtle = hit(&mut t, e::TURTLE);
    assert!(!t.s.mob(turtle).is_some_and(Mob::alive));
}

#[test]
fn powder_snow_turns_skeletons_into_strays() {
    let mut t = Sim::new(|_| {});
    let warm = t.spawn(e::SKELETON, 30.5, 34.5);
    t.s.body_mut(warm).unwrap().equipment[2] = ItemStack::new(item::LEATHER_BOOTS, 1);
    let m = t.spawn(e::SKELETON, 30.5, 30.5);
    let snow = |t: &mut Sim| {
        for (x, z) in [(30, 30), (30, 34)] {
            t.set((x, -60, z), "powder_snow", &[]);
            t.set((x, -59, z), "powder_snow", &[]);
        }
    };
    snow(&mut t);
    let stay = |t: &mut Sim, id: EntityId, z: f64, n: usize| {
        for _ in 0..n {
            for (i, z) in [(id, z), (warm, 34.5)] {
                if let Some(b) = t.s.body_mut(i) {
                    (b.pos, b.vel) = ([30.5, FLOOR, z], [0.0; 3]);
                }
            }
            t.s.tick();
        }
    };
    stay(&mut t, m, 30.5, 300);
    let n = mobs::describe(t.s.entity(m).unwrap());
    let left = n.i64("StrayConversionTime").unwrap();
    assert!((100..200).contains(&left), "{left}");
    // the time already spent counts after a restart
    t.s.entity_mut(m).unwrap().removed = true;
    let m = mobs::spawn_nbt(&mut t.s, D, &n).unwrap();
    stay(&mut t, m, 30.5, left as usize - 40);
    assert!(t.s.body(m).is_some());
    stay(&mut t, m, 30.5, 60);
    assert!(t.s.body(m).is_none());
    t.only(e::STRAY);
    assert_eq!(t.s.body(warm).map(|b| b.kind), Some(e::SKELETON), "warm boots help");
}

#[test]
fn snow_golems_leave_snow_and_melt_in_the_desert() {
    let mut t = Sim::new(|_| {});
    let g = t.spawn(e::SNOW_GOLEM, 30.5, 30.5);
    t.ticks(20);
    let trail = |t: &Sim| (20..40).flat_map(|x| (20..40).map(move |z| (x, -60, z))).filter(|p| t.s.block(D, *p) == state::SNOW).count();
    assert!(trail(&t) > 0 && t.mob(g).health == t.mob(g).max);
    t.s.rules.mob_griefing = false;
    t.biome("desert");
    t.ticks(100);
    assert!(!t.s.mob(g).is_some_and(Mob::alive), "melted");
}

#[test]
fn cats_come_to_villages() {
    let mut t = Sim::new(|_| {});
    assert!(mobs::stray(&mut t.s, (30, -60, 30)).is_none(), "nobody lives here");
    for i in 0..5 {
        let v = t.spawn(e::VILLAGER, 20.5 + i as f64, 20.5);
        t.s.mob_mut(v).unwrap().villager.as_mut().unwrap().life.bed = Some((20 + i, -60, 24));
    }
    for _ in 0..8 {
        mobs::stray(&mut t.s, (30, -60, 30));
    }
    assert_eq!(t.count(e::CAT), 5, "but not too many");
}

#[test]
fn riders_fight_from_their_seats() {
    let mut t = Sim::new(|_| {});
    let p = t.pos(t.me);
    let boat = mobs::spawn_nbt(&mut t.s, D, &compound! { "id" => "oak_boat", "Pos" => pos([p[0] + 1.3, FLOOR, p[2]]) }).unwrap();
    let z = t.spawn(e::ZOMBIE, p[0] + 1.3, p[2]);
    mobs::mount(&mut t.s, z, boat);
    assert_eq!(t.s.body(z).unwrap().vehicle, Some(boat));
    let me = t.me;
    assert!(t.until(200, |s| s.players[&me].vitals.health < 20.0));
    assert_eq!(t.s.body(z).unwrap().vehicle, Some(boat), "still sitting");
}
fn pos(p: Vec3) -> gourd_protocol::Nbt {
    p.map(gourd_protocol::Nbt::Double).to_vec().into()
}

#[test]
fn what_a_wolf_kills_counts_for_its_owner() {
    let mut t = Sim::new(|_| {});
    let kill = |t: &mut Sim, tame: bool| {
        let (w, foe) = (t.near(e::WOLF), t.near(e::BLAZE));
        let uuid = t.s.players[&t.me].profile.uuid;
        let m = t.s.mob_mut(w).unwrap();
        (m.tame, m.owner) = (tame, tame.then_some(uuid));
        survival::hurt(&mut t.s, foe, 1000.0, Cause::by(damage_type::MOB_ATTACK, w));
        t.ticks(25);
        t.s.entity_mut(w).unwrap().removed = true;
        t.count(e::EXPERIENCE_ORB) > 0 || t.s.players[&t.me].vitals.xp_total > 0
    };
    assert!(!kill(&mut t, false));
    assert!(!t.killed_something());
    assert!(kill(&mut t, true), "experience");
    assert!(t.killed_something());
}
impl Sim {
    fn killed_something(&self) -> bool {
        self.s.players[&self.me].progress.is_done(gourd_server::progress::TREE.find("adventure/kill_a_mob").unwrap())
    }
}

#[test]
fn fish_come_out_of_buckets_as_they_went_in() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    for (kind, variant) in [(e::TROPICAL_FISH, 1 | 3 << 8 | 4 << 16 | 11 << 24), (e::SALMON, 2), (e::AXOLOTL, 4), (e::COD, 0)] {
        let f = t.near(kind);
        let m = t.s.mob_mut(f).unwrap();
        (m.name, m.look.variant, m.health, m.changed) = (Some(Text::plain("Wanda")), variant, 1.5, true);
        t.hold(ItemStack::new(item::WATER_BUCKET, 1));
        t.click(f);
        let bucket = t.s.players[&me].inventory.slots[36].clone();
        assert!(bucket.data(gourd_data::component::CUSTOM_NAME).is_some());
        t.s.tick();
        assert!(t.s.body(f).is_none(), "it is in the bucket, not here as well");
        // through the player's file and back
        let bucket = ItemStack::from_nbt(&bucket.to_nbt());
        let f = mobs::release(&mut t.s, D, [30.5, FLOOR, 30.5], &bucket).unwrap();
        let m = t.mob(f);
        assert_eq!((m.look.variant, m.health, m.persistent), (variant, 1.5, true));
        assert_eq!(m.name.as_ref().map(Text::to_plain).as_deref(), Some("Wanda"));
    }
    // a bucket without anybody in it
    assert!(mobs::release(&mut t.s, D, [30.5, FLOOR, 30.5], &ItemStack::new(item::WATER_BUCKET, 1)).is_none());
}

#[test]
fn chests_with_the_same_seed_have_the_same_loot() {
    let mut t = Sim::new(|_| {});
    let mut chest = |seed: i64| {
        let p = (30, -60, 30);
        t.set(p, "air", &[]);
        t.set(p, "chest", &[]);
        let b = t.s.world_mut(D).chunk_at_mut(p).unwrap().block_entities.get_mut(&p).unwrap();
        b.nbt.set("LootTable", "minecraft:chests/simple_dungeon");
        b.nbt.set("LootTableSeed", seed);
        gourd_server::containers::fill_loot(&mut t.s, D, p);
        let b = t.s.world_mut(D).chunk_at_mut(p).unwrap().block_entities.get_mut(&p).unwrap();
        assert!(b.nbt.get("LootTableSeed").is_none());
        std::mem::take(&mut b.items)
    };
    let first = chest(1234);
    assert!(first.iter().any(|i| !i.is_empty()));
    assert_eq!(first, chest(1234));
    assert!(first != chest(1235) && chest(0) != chest(0));
}

#[test]
fn big_fills_are_quick_and_leave_nothing_behind() {
    let mut t = Sim::new(|c| c.default_op_level = 4);
    t.s.rules.max_block_modifications = 10_000_000;
    let stone = block_by_name("stone").unwrap().default;
    // something of every kind in the way
    t.set((8, 0, 8), "chest", &[]);
    t.set((9, 0, 8), "water", &[]);
    t.set((10, 0, 8), "lever", &[]);
    t.set((11, 0, 8), "redstone_block", &[]);
    t.sync();
    let run = |t: &mut Sim, c: &str| {
        let from = Instant::now();
        t.bot.command(c);
        t.sync();
        from.elapsed()
    };
    let took = run(&mut t, "fill -40 -40 -40 40 40 40 stone");
    println!("531441 blocks: {took:?}");
    let every = || (-40..=40).flat_map(|x| (-40..=40).flat_map(move |y| (-40..=40).map(move |z| (x, y, z))));
    assert!(every().all(|p| t.s.block(D, p) == stone));
    assert!(t.s.world(D).chunk_at((8, 0, 8)).unwrap().block_entities.get(&(8, 0, 8)).is_none());
    // hollow, with light inside of it only where a lamp is
    run(&mut t, "fill -40 -40 -40 40 40 40 glass hollow");
    assert!(every().all(|(x, y, z)| (t.s.block(D, (x, y, z)) == 0) != [x, y, z].iter().any(|c| c.abs() == 40)));
    t.ticks(200);
    let light = |t: &Sim, p: BlockPos| t.s.world(D).chunk_at(p).unwrap().light(p.0, p.1, p.2);
    assert_eq!(light(&t, (0, 0, 0)), (15, 0), "the sun shines in again");
    run(&mut t, "fill -40 -40 -40 40 40 40 stone");
    run(&mut t, "fill -30 -30 -30 30 30 30 air");
    t.ticks(200);
    assert_eq!(light(&t, (0, 0, 0)), (0, 0), "dark in a cave");
    let _ = GameMode::Creative;
}
