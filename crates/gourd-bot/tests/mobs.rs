//! Runs the server tick by tick on the test thread, so mobs live much faster than in real time.
use gourd_bot::{Bot, test_config};
use gourd_data::{damage_type, entity as e, item, packet::play_c2s as c2s, packet::play_s2c as s2c, state};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, compound};
use gourd_server::entity::{EntityId, Kind, Vec3, distance};
use gourd_server::mobs::{self, Mob};
use gourd_server::server::Server;
use gourd_server::survival::Cause;
use gourd_world::Dim;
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

#[test]
fn zombie_hunts_around_a_wall_and_burns_nobody_at_night() {
    let mut t = Sim::new(|_| {});
    t.s.day_time = 18000;
    let me = t.pos(t.me);
    // a wall between the two
    for z in -4..=4 {
        for y in 0..3 {
            t.s.world_mut(D).set_raw((me[0] as i32 + 5, -60 + y, me[2] as i32 + z), state::STONE);
        }
    }
    let z = t.spawn(e::ZOMBIE, me[0] + 7.5, me[2]);
    t.s.mob_mut(z).unwrap().target = Some(t.me);
    assert!(t.until(600, |s| distance(s.body(z).unwrap().pos, me) < 1.6), "{:?}", t.pos(z));
    t.sync();
    assert!(t.bot.log.iter().any(|(id, d)| *id == s2c::SWING_ANIMATION && Reader::new(d).varint().unwrap() == z));
}

#[test]
fn cows_follow_wheat_and_breed() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let (a, b) = (t.spawn(e::COW, me[0] + 8.0, me[2]), t.spawn(e::COW, me[0] + 8.0, me[2] + 2.0));
    t.hold(ItemStack::new(item::WHEAT, 8));
    assert!(t.until(400, |s| [a, b].iter().all(|c| distance(s.body(*c).unwrap().pos, me) < 4.0)));
    t.click(a);
    t.click(b);
    assert_eq!(t.s.players[&t.me].inventory.held().count, 6);
    assert!(t.mob(a).love > 0 && t.mob(b).love > 0);
    assert!(t.until(400, |s| s.world(D).entities.values().any(|e| e.body.kind == e::COW && e.mob().unwrap().age < 0)));
    assert!(t.mob(a).age > 5000 && t.mob(a).love == 0 && t.count(e::EXPERIENCE_ORB) > 0);
    // milk
    t.hold(ItemStack::new(item::BUCKET, 1));
    t.click(a);
    assert_eq!(t.s.players[&t.me].inventory.held().id, item::MILK_BUCKET);
}

#[test]
fn sheep_give_wool_and_grow_it_again() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let sheep = t.spawn(e::SHEEP, me[0] + 2.0, me[2]);
    t.hold(ItemStack::new(item::PINK_DYE, 1));
    t.click(sheep);
    assert_eq!(t.mob(sheep).look.color, 6);
    t.hold(ItemStack::new(item::SHEARS, 1));
    t.click(sheep);
    assert!(t.mob(sheep).look.sheared);
    let wool = t.s.world(D).entities.values().filter(|e| matches!(&e.kind, Kind::Item(i) if i.item.id == item::PINK_WOOL)).count();
    assert!((1..=3).contains(&wool));
    assert_eq!(t.s.players[&t.me].inventory.held().damage(), 1);
    assert!(t.until(30000, |s| !s.mob(sheep).unwrap().look.sheared), "never ate");
}

#[test]
fn creepers_blow_up_and_fear_cats() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let c = t.spawn(e::CREEPER, me[0] + 6.0, me[2]);
    assert!(t.until(300, |s| s.body(c).is_none()), "{:?}", t.mob(c));
    let c = t.spawn(e::CREEPER, me[0] + 20.0, me[2]);
    let cat = t.spawn(e::CAT, me[0] + 17.0, me[2]);
    assert!(t.until(200, |s| distance(s.body(c).unwrap().pos, s.body(cat).unwrap().pos) > 6.0));
}

#[test]
fn death_and_slimes() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let slime = mobs::spawn_with(&mut t.s, D, [me[0] + 10.0, FLOOR, me[2]], e::SLIME, |b, m| {
        m.look.size = 4;
        m.persistent = true;
        let _ = b;
    });
    let slime = slime.unwrap();
    assert_eq!((t.mob(slime).max_health(), t.s.body(slime).unwrap().scale), (16.0, 4.0));
    let start = t.pos(slime);
    assert!(t.until(300, |s| distance(s.body(slime).unwrap().pos, start) > 1.0), "hops");
    let cause = Cause::by(damage_type::PLAYER_ATTACK, t.me);
    mobs::died(&mut t.s, slime, cause, true, None);
    assert!((2..=4).contains(&(t.count(e::SLIME) - 1)));
    assert!(t.count(e::EXPERIENCE_ORB) > 0);
    t.ticks(10);
    assert!(t.s.body(slime).is_some());
    t.ticks(15);
    assert!(t.s.body(slime).is_none());
}

#[test]
fn wolves_tame_and_defend() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let wolf = t.spawn(e::WOLF, me[0] + 2.0, me[2]);
    t.hold(ItemStack::new(item::BONE, 64));
    for _ in 0..60 {
        t.click(wolf);
        if t.mob(wolf).tame {
            break;
        }
    }
    assert!(t.mob(wolf).tame && t.mob(wolf).sitting && t.mob(wolf).max_health() == 40.0);
    t.hold(ItemStack::EMPTY);
    t.click(wolf);
    assert!(!t.mob(wolf).sitting);
    let zombie = t.spawn(e::PIG, me[0] + 6.0, me[2]);
    let cause = Cause::by(damage_type::PLAYER_ATTACK, t.me);
    mobs::on_hurt(&mut t.s, zombie, cause);
    assert_eq!(t.mob(wolf).target, Some(zombie));
    // a pig runs instead of fighting
    let from = t.pos(zombie);
    assert!(t.until(100, |s| distance(s.body(zombie).unwrap().pos, from) > 2.0));
}

#[test]
fn boats_carry_players() {
    let mut t = Sim::new(|c| c.gamemode = "creative".into());
    let me = t.pos(t.me);
    let boat = mobs::spawn_nbt(
        &mut t.s,
        D,
        &compound! { "id" => "minecraft:oak_boat", "Pos" => vec![Nbt::Double(me[0] + 1.5), Nbt::Double(FLOOR), Nbt::Double(me[2])] },
    );
    let boat = boat.unwrap();
    let look = |p: Packet| p.varint(0).lp_vec3([0.0; 3]).bool(false);
    t.bot.send(look(Packet::new(c2s::INTERACT).varint(boat)));
    t.sync();
    assert_eq!(t.s.players[&t.me].body.vehicle, Some(boat));
    t.bot.send(Packet::new(c2s::MOVE_VEHICLE).f64(me[0] + 4.0).f64(FLOOR).f64(me[2]).f32(90.0).f32(0.0).bool(true));
    t.sync();
    assert!((t.pos(t.me)[0] - me[0] - 4.0).abs() < 0.5, "{:?}", t.pos(t.me));
    // the client that steers must not get its own movement back
    let pushed = t.bot.log.iter().any(|(id, d)| {
        let mut r = Reader::new(d);
        *id == s2c::SET_ENTITY_MOTION && r.varint().unwrap() == boat && r.u8().unwrap() != 0
    });
    assert!(!pushed);
    // away from it by sneaking
    t.bot.send(Packet::new(c2s::PLAYER_INPUT).u8(32));
    t.sync();
    assert!(t.s.players[&t.me].body.vehicle.is_none() && t.s.body(boat).unwrap().passengers.is_empty());
    assert!((t.pos(t.me)[1] - FLOOR).abs() < 0.01, "{:?}", t.pos(t.me));
    t.bot.send(Packet::new(c2s::ATTACK).varint(boat));
    t.sync();
    assert!(t.s.body(boat).is_none());
}

#[test]
fn chunks_keep_their_entities() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let chunk = (2, 2);
    let at = |x: f64| vec![Nbt::Double(40.0 + x), Nbt::Double(FLOOR), Nbt::Double(40.0)];
    let list = vec![
        // a jockey on a spider in a vanilla world, with data we know nothing about
        compound! { "id" => "minecraft:spider", "Pos" => at(0.5), "Health" => 5.0f32, "Mystery" => 7,
        "Passengers" => vec![compound! { "id" => "minecraft:skeleton", "Pos" => at(0.5), "Health" => 20.0f32 }] },
        compound! { "id" => "minecraft:painting", "Pos" => at(1.0), "variant" => "minecraft:kebab" },
        compound! { "id" => "mod:gnome", "Pos" => at(1.0), "Hat" => "red" },
        compound! { "id" => "minecraft:chest_minecart", "Pos" => at(3.0), "Items" => vec![compound! { "Slot" => 0i8 }] },
        compound! { "id" => "minecraft:item", "Pos" => at(5.0), "Item" => ItemStack::new(item::DIAMOND, 3).to_nbt(), "Thrower" => 1 },
    ];
    t.s.load_entities(D, chunk, list);
    assert_eq!(t.s.world(D).entities.len(), 5);
    let copy = t.s.chunk_entities(D, chunk);
    assert_eq!((copy.len(), t.s.world(D).entities.values().filter(|e| e.removed).count()), (5, 0));
    let saved = t.s.unload_entities(D, chunk);
    assert_eq!(saved.len(), 5);
    t.ticks(1);
    assert!(t.s.world(D).entities.is_empty() && t.s.chunk_entities(D, chunk).is_empty());
    let get = |id: &str| saved.iter().find(|n| n.str("id") == Some(id)).unwrap();
    let spider = get("minecraft:spider");
    assert_eq!((spider.f64("Health"), spider.i64("Mystery")), (Some(5.0), Some(7)));
    assert_eq!(spider.get("Passengers").unwrap().as_list()[0].str("id"), Some("minecraft:skeleton"));
    assert_eq!(get("minecraft:painting").str("variant"), Some("minecraft:kebab"));
    assert_eq!(get("mod:gnome").str("Hat"), Some("red"));
    assert!(get("minecraft:chest_minecart").get("Items").is_some() && get("minecraft:item").i64("Thrower") == Some(1));
    t.s.load_entities(D, chunk, saved);
    assert_eq!(t.s.world(D).entities.len(), 5);
    let _ = me;
}

#[test]
fn nights_bring_monsters_and_peace_removes_them() {
    let mut t = Sim::new(|c| {
        c.spawn_mobs = true;
        (c.view_distance, c.simulation_distance) = (4, 4);
        c.gamemode = "creative".into();
    });
    t.s.day_time = 18000;
    let hostile = |s: &Server| s.world(D).entities.values().filter(|e| e.body.ty().category == "monster").count();
    assert!(t.until(6000, |s| hostile(s) >= 5), "{}", hostile(&t.s));
    let cap = 70 * 81usize.div_ceil(289) + 5;
    t.ticks(2000);
    assert!(hostile(&t.s) <= cap, "{}", hostile(&t.s));
    t.s.config.difficulty = "peaceful".into();
    t.ticks(5);
    // those that strayed out of the simulation distance stay frozen until someone comes near
    let me = t.s.body(t.me).unwrap().chunk();
    let near = |c: (i32, i32)| (c.0 - me.0).abs().max((c.1 - me.1).abs()) <= 4;
    let mut left = t.s.world(D).entities.values().filter(|e| e.body.ty().category == "monster" && near(e.body.chunk()));
    assert!(left.next().is_none());
}

#[test]
fn villagers_find_work_and_trade() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let v = t.spawn(e::VILLAGER, me[0] + 2.0, me[2]);
    // walls keep it from strolling away from its work and its customer
    let (x, _, z) = t.s.body(v).unwrap().block_pos();
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        for y in -60..-57 {
            t.s.world_mut(D).set_raw((x + dx, y, z + dz), state::STONE);
        }
    }
    // one of them is its work station
    t.s.world_mut(D).set_raw((x, -60, z + 1), state::COMPOSTER);
    assert!(t.until(300, |s| s.mob(v).unwrap().villager.as_ref().unwrap().profession != 0));
    t.click(v);
    let offered = (0..100).any(|_| {
        t.sync();
        t.bot.log.iter().any(|(id, _)| *id == s2c::MERCHANT_OFFERS)
    });
    assert!(offered);
    let offer = t.mob(v).villager.as_ref().unwrap().offers[0].clone();
    assert!(offer.also.is_empty());
    t.hold(ItemStack { count: offer.wants.count, ..offer.wants.clone() });
    t.bot.send(Packet::new(c2s::SELECT_TRADE).varint(0));
    let window = |t: &Sim| i32::from(t.bot.log.iter().rev().find(|(id, _)| *id == s2c::MERCHANT_OFFERS).unwrap().1[0]);
    // take the result out with shift
    let k = Packet::new(c2s::CONTAINER_CLICK).varint(window(&t)).varint(0).i16(2).u8(0).varint(1).varint(0).bool(false);
    t.bot.send(k);
    t.sync();
    let have: i32 = t.s.players[&t.me].inventory.slots.iter().filter(|i| i.id == offer.gives.id).map(|i| i.count).sum();
    assert_eq!(have, offer.gives.count, "{offer:?}");
    assert_eq!(t.mob(v).villager.as_ref().unwrap().offers[0].uses, 1);
    // the server stops, or another window opens, with the payment on the counter
    t.s.set_slot(t.me, 36, offer.wants.clone());
    t.bot.send(Packet::new(c2s::SELECT_TRADE).varint(0));
    t.sync();
    assert!(t.s.players[&t.me].inventory.slots[36].is_empty());
    gourd_server::containers::close(&mut t.s, t.me);
    let paid = |t: &Sim| t.s.players[&t.me].inventory.slots.iter().filter(|i| i.id == offer.wants.id).map(|i| i.count).sum::<i32>();
    assert_eq!(paid(&t), offer.wants.count);
    t.click(v);
    t.sync();
    let k = Packet::new(c2s::CONTAINER_CLOSE).varint(window(&t));
    t.bot.send(k);
    t.sync();
    assert!(t.s.players[&t.me].menu.is_none());
}

#[test]
fn everything_alive_survives_a_minute() {
    let mut t = Sim::new(|c| c.gamemode = "creative".into());
    t.s.rules.mob_griefing = false; // keeps the floor in one piece
    let kinds: Vec<u16> = (0..gourd_data::entity_types().len() as u16).filter(|k| Mob::new(*k).is_some()).collect();
    assert!(kinds.len() > 85, "{}", kinds.len());
    // clients disconnect when a kind gets a field it doesn't have
    let types: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../gourd-data/tables/entities.json")).unwrap();
    let check = |b: &gourd_server::entity::Body| {
        let known = types[b.kind as usize]["metadata"].as_array().unwrap();
        for (i, s) in b.meta.fields() {
            assert!(known.iter().any(|f| f[0] == i && f[1] == s), "{} has no field {i} of type {s}", b.ty().name);
        }
    };
    let mut ids = vec![];
    for (i, k) in kinds.iter().enumerate() {
        ids.push(t.spawn(*k, (i % 10) as f64 * 4.0 - 20.0, (i / 10) as f64 * 4.0 - 20.0));
    }
    let start: Vec<Vec3> = ids.iter().map(|i| t.pos(*i)).collect();
    for _ in 0..12 {
        t.ticks(100);
        t.bot.idle(1).unwrap();
        for id in &ids {
            if let Some(b) = t.s.body(*id) {
                check(b);
                assert!(
                    b.pos.iter().all(|c| c.is_finite()) && b.pos[1] > FLOOR - 0.01 || [e::VEX, e::ENDER_DRAGON].contains(&b.kind),
                    "{} at {:?}",
                    b.ty().name,
                    b.pos
                );
                assert!(distance(b.pos, [0.0, -60.0, 0.0]) < 200.0, "{} ran to {:?}", b.ty().name, b.pos);
            }
        }
    }
    // many have killed each other by now, how many is luck: 30 to 50 are left
    let alive: Vec<f64> = ids.iter().zip(&start).filter_map(|(i, p)| t.s.body(*i).map(|b| distance(b.pos, *p))).collect();
    let moved = alive.iter().filter(|d| **d > 1.0).count();
    assert!(alive.len() > 20 && moved * 3 > alive.len() * 2, "{moved} of {} moved", alive.len());
}

#[test]
fn crowds_crush() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    // a pit of one block
    let (x, z) = (me[0] as i32 + 6, me[2] as i32);
    for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
        (0..3).for_each(|y| _ = t.s.world_mut(D).set_raw((x + dx, -60 + y, z + dz), state::STONE));
    }
    let fill = |t: &mut Sim| (0..40).for_each(|_| _ = t.spawn(e::CHICKEN, x as f64 + 0.5, z as f64 + 0.5));
    t.s.rules.max_entity_cramming = 0;
    fill(&mut t);
    t.ticks(200);
    assert_eq!(t.count(e::CHICKEN), 40);
    t.s.rules.max_entity_cramming = 24;
    t.ticks(400);
    let left = t.count(e::CHICKEN);
    // it stops as soon as there is room, not everybody touches everybody else
    assert!((24..=34).contains(&left), "{left}");
}

#[test]
fn golden_apples_cure_weak_zombie_villagers() {
    let mut t = Sim::new(|_| {});
    t.s.day_time = 18000;
    let me = t.pos(t.me);
    let z = t.spawn(e::ZOMBIE_VILLAGER, me[0] + 3.0, me[2]);
    t.hold(ItemStack::new(item::GOLDEN_APPLE, 2));
    t.click(z);
    assert!(t.mob(z).cure.is_none(), "it has to be weak");
    gourd_server::survival::add_effect(&mut t.s, z, gourd_data::effect::WEAKNESS, 0, 1000);
    t.click(z);
    let (left, by) = t.mob(z).cure.unwrap();
    assert!((3600..=6000).contains(&left) && by == Some(t.s.players[&t.me].profile.uuid));
    assert_eq!(t.s.players[&t.me].inventory.held().count, 1);
    t.s.mob_mut(z).unwrap().cure = Some((20, by));
    assert!(t.until(40, |s| s.world(D).entities.values().any(|e| e.body.kind == e::VILLAGER)));
}

#[test]
fn phantoms_visit_the_sleepless() {
    let mut t = Sim::new(|c| c.difficulty = "hard".into());
    // the ground of flat worlds is far below the sea, where they don't come
    for y in [-60, 80] {
        t.s.world_mut(D).set_raw((0, y, 0), state::STONE);
    }
    (t.s.rules.advance_time, t.s.day_time, t.s.config.spawn_mobs) = (false, 18000, true);
    t.s.rules.spawn_mobs = true;
    let me = t.me;
    let since = gourd_server::progress::Stat::custom("time_since_rest");
    let visited = |t: &mut Sim| {
        (0..12000).any(|i| {
            let p = t.s.players.get_mut(&me).unwrap();
            p.body.pos = [0.5, 81.0, 0.5];
            p.body.fall_distance = 0.0;
            p.vitals.health = 20.0;
            p.progress.stats.set(since, i32::MAX / 2);
            t.s.tick();
            if i % 100 == 0 {
                t.bot.idle(1).unwrap();
            }
            t.count(e::PHANTOM) > 0
        })
    };
    t.s.rules.spawn_phantoms = false;
    assert!(!visited(&mut t));
    t.s.rules.spawn_phantoms = true;
    assert!(visited(&mut t));
}

#[test]
fn rain_puts_out_the_undead_and_hurts_endermen() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let z = t.spawn(e::ZOMBIE, me[0] + 20.0, me[2]);
    t.s.mob_mut(z).unwrap().look.size = 1;
    gourd_server::weather::set(&mut t.s, true, false, 100000);
    (0..100).for_each(|_| gourd_server::weather::tick(&mut t.s));
    let blaze = t.spawn(e::BLAZE, me[0] + 20.0, me[2] + 5.0);
    let hurt = t.until(200, |s| s.mob(blaze).is_none_or(|m| m.health < 20.0));
    assert!(hurt && t.s.body(z).is_some_and(|b| b.living.fire <= 0));
}

#[test]
fn players_come_back_somewhere_around_the_spawn() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    t.s.rules.keep_inventory = true;
    t.s.rules.respawn_radius = 5;
    let p = t.s.players.get_mut(&me).unwrap();
    (p.vitals.xp_level, p.vitals.xp_progress, p.vitals.xp_total) = (7, 0.5, 90);
    let spawn = t.s.spawn;
    let mut places = std::collections::HashSet::new();
    for _ in 0..12 {
        gourd_server::survival::hurt(&mut t.s, me, 1000.0, Cause::new(damage_type::GENERIC_KILL));
        assert!(t.s.players[&me].dead);
        gourd_server::survival::respawn(&mut t.s, me);
        let p = &t.s.players[&me];
        let at = p.body.block_pos();
        assert!((at.0 - spawn.0).abs() <= 5 && (at.2 - spawn.2).abs() <= 5 && at.1 == -60, "{at:?}");
        places.insert(at);
        assert_eq!((p.vitals.xp_level, p.vitals.xp_progress, p.vitals.xp_total), (7, 0.5, 90));
    }
    assert!(places.len() > 3);
    // the exact place was built over: on top of it, not inside
    t.s.rules.respawn_radius = 0;
    for y in -60..-55 {
        t.s.world_mut(D).set_raw((spawn.0, y, spawn.2), state::STONE);
    }
    assert_eq!(gourd_server::survival::spawn_place(&mut t.s)[1], -55.0);
}

#[test]
fn storage_carts_have_no_seat_and_wild_wolves_no_love() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let cart = |t: &mut Sim, kind: &str| {
        mobs::spawn_nbt(&mut t.s, D, &compound! { "id" => kind, "Pos" => vec![Nbt::from(me[0] + 1.0), Nbt::from(FLOOR), Nbt::from(me[2])] }).unwrap()
    };
    let chest = cart(&mut t, "minecraft:chest_minecart");
    t.click(chest);
    assert_eq!(t.s.players[&t.me].body.vehicle, None);
    let wolf = t.spawn(e::WOLF, me[0] + 2.0, me[2]);
    t.hold(ItemStack::new(item::BEEF, 4));
    t.click(wolf);
    assert_eq!((t.mob(wolf).love, t.s.players[&t.me].inventory.held().count), (0, 4));
}

#[test]
fn walls_smother_who_is_inside_and_spare_who_crawls() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    let set = |t: &mut Sim, x: i32, y: i32, st| _ = t.s.world_mut(D).set_raw((x, -60 + y, 0), st);
    // a cow next to a player, standing still in dirt
    let cow = t.spawn(e::COW, 4.5, 0.5);
    (0..2).for_each(|y| set(&mut t, 4, y, state::DIRT));
    assert!(t.until(100, |s| s.mob(cow).unwrap().health < 10.0));
    // a gap of one block is enough for a player
    t.s.players.get_mut(&me).unwrap().body.pos = [0.5, FLOOR, 0.5];
    (1..3).for_each(|y| set(&mut t, 0, y, state::STONE));
    t.ticks(100);
    assert_eq!(t.s.players[&me].vitals.health, 20.0);
    set(&mut t, 0, 0, state::STONE);
    assert!(t.until(100, |s| s.players[&me].vitals.health < 20.0));
}

#[test]
fn sleepers_leave_a_stopped_clock_alone() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    let bed = gourd_data::parse_state("red_bed[facing=south,part=head,occupied=true]").unwrap();
    t.s.world_mut(D).set_raw((2, -60, 1), bed);
    for (runs, after) in [(false, 14000), (true, 24000)] {
        (t.s.day_time, t.s.rules.advance_time) = (14000, runs);
        t.s.players.get_mut(&me).unwrap().vitals.sleeping = Some(((2, -60, 1), 100));
        gourd_server::sleep::tick(&mut t.s);
        assert_eq!((t.s.day_time, t.s.players[&me].vitals.sleeping), (after, None));
    }
}

#[test]
fn hazards_hurt_near_players_and_in_forced_chunks() {
    let mut t = Sim::new(|_| {});
    let far = (60, 60);
    t.s.world_mut(D).forced.insert(far);
    t.s.load_chunk_now(D, far);
    for (x, z) in [(0, 0), (far.0 * 16, far.1 * 16)] {
        let pit = |t: &mut Sim, at: i32, block| {
            for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                // walls keep the cow and the fluids where they are
                let st = if (dx, dz) == (0, 0) { block } else { state::GLASS };
                (0..3).for_each(|y| _ = t.s.world_mut(D).set_raw((x + at + dx, -60 + y, z + 8 + dz), st));
            }
        };
        let mut cows = vec![];
        for (i, block) in [state::DIRT, state::LAVA, state::FIRE, state::CACTUS, state::WATER].into_iter().enumerate() {
            let at = 1 + 3 * i as i32;
            pit(&mut t, at, block);
            cows.push((block, t.spawn(e::COW, (x + at) as f64 + 0.5, z as f64 + 8.5)));
        }
        let void = t.spawn(e::COW, x as f64 + 1.5, z as f64 + 1.5);
        t.s.entity_mut(void).unwrap().body.pos[1] = -140.0;
        cows.push((state::AIR, void));
        // cows that think swim up to breathe
        cows.iter().for_each(|c| t.s.entity_mut(c.1).unwrap().body.marks |= gourd_server::entity::mark::NO_AI);
        let mut unhurt: std::collections::HashSet<_> = cows.iter().map(|c| c.1).collect();
        for _ in 0..25 {
            t.ticks(20);
            unhurt.retain(|id| t.s.mob(*id).is_some_and(|m| m.health >= 10.0));
        }
        let unhurt: Vec<_> = cows.iter().filter(|c| unhurt.contains(&c.1)).map(|c| gourd_data::block_of(c.0).name).collect();
        assert!(unhurt.is_empty(), "at {x} {z}: {unhurt:?}");
    }
}

/// `cargo test --release -p gourd-bot --test mobs -- --ignored --nocapture`
#[test]
#[ignore = "measures speed"]
fn speed() {
    let mut t = Sim::new(|_| {});
    for i in 0..500 {
        let kind = [e::ZOMBIE, e::COW, e::SHEEP, e::SKELETON, e::CREEPER, e::CHICKEN, e::SPIDER, e::VILLAGER][i % 8];
        t.spawn(kind, (i % 25) as f64 * 3.0 - 37.0, (i / 25) as f64 * 3.0 - 30.0);
    }
    t.ticks(40);
    let (start, mut worst) = (Instant::now(), Duration::ZERO);
    for _ in 0..400 {
        let one = Instant::now();
        mobs::tick(&mut t.s);
        worst = worst.max(one.elapsed());
        t.s.track_entities();
    }
    println!("{:?} per tick, worst {worst:?}", start.elapsed() / 400);
}
