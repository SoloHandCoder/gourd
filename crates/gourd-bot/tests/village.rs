//! Villagers and those who attack them, tick by tick on the test thread.
#![allow(dead_code)]
use gourd_bot::{Bot, test_config};
use gourd_data::{block_by_name, effect, entity as e, id_of, item, with};
use gourd_protocol::{ItemStack, Nbt};
use gourd_server::entity::{EntityId, Vec3};
use gourd_server::mobs::trade::{Offer, Villager};
use gourd_server::mobs::village::{self, Deed, Life};
use gourd_server::mobs::{self, Mob};
use gourd_server::server::Server;
use gourd_server::survival::Cause;
use gourd_world::{BlockPos, Dim};
use std::time::Duration;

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
    fn bed(&mut self, (x, y, z): BlockPos) {
        let facing = with(block_by_name("red_bed").unwrap().default, "facing", "south");
        self.s.world_mut(D).set_raw((x, y, z), with(facing, "part", "foot"));
        self.s.world_mut(D).set_raw((x, y, z + 1), with(facing, "part", "head"));
    }
    fn villager(&self, id: EntityId) -> &Villager {
        self.mob(id).villager.as_ref().unwrap()
    }
    fn change(&mut self, id: EntityId, f: impl FnOnce(&mut Villager)) {
        f(self.s.mob_mut(id).unwrap().villager.as_mut().unwrap());
    }
}
fn job(name: &str) -> u16 {
    id_of("villager_profession", name).unwrap()
}
fn offer(price: i32, factor: f32) -> Offer {
    Offer { wants: ItemStack::new(item::EMERALD, price), gives: ItemStack::new(item::BREAD, 1), max_uses: 12, xp: 1, factor, ..Default::default() }
}

#[test]
fn one_work_station_feeds_one_villager() {
    let mut t = Sim::new(|_| {});
    t.s.day_time = 3000;
    let me = t.pos(t.me);
    let at = (me[0] as i32 + 5, -60, me[2] as i32 + 5);
    t.set(at, "loom", &[]);
    let ids = [t.spawn(e::VILLAGER, me[0] + 2.0, me[2] + 2.0), t.spawn(e::VILLAGER, me[0] + 3.0, me[2] + 1.0)];
    let employed = |s: &Server| ids.iter().filter(|i| s.mob(**i).unwrap().villager.as_ref().unwrap().profession == job("shepherd")).count();
    assert!(t.until(1500, |s| employed(s) == 1), "one walks there and learns the job");
    t.ticks(600);
    assert_eq!(employed(&t.s), 1);
    let worker = *ids.iter().find(|i| t.villager(**i).life.job == Some(at)).unwrap();
    // it is saved in vanilla's words
    let n = mobs::describe(t.s.entity(worker).unwrap());
    let site = n.get("Brain").unwrap().get("memories").unwrap().get("minecraft:job_site").unwrap().get("value").unwrap();
    assert_eq!((site.str("dimension"), site.get("pos")), (Some("minecraft:overworld"), Some(&Nbt::IntArray(vec![at.0, at.1, at.2]))));
    let back = Life::load(D, &n);
    assert!(back.settled && back.job == Some(at));
    // without the loom it is unemployed again, and with a new one somebody finds work
    t.set(at, "air", &[]);
    assert!(t.until(400, |s| employed(s) == 0));
    // they may have strolled far away by now
    ids.iter().enumerate().for_each(|(i, v)| t.s.body_mut(*v).unwrap().pos = [me[0] + 2.0 + i as f64, FLOOR, me[2] + 2.0]);
    t.set(at, "lectern", &[]);
    assert!(t.until(2500, |s| ids.iter().any(|i| s.mob(*i).unwrap().villager.as_ref().unwrap().profession == job("librarian"))));
    // who sold something stays what it is
    let one = *ids.iter().find(|i| t.villager(**i).profession != 0).unwrap();
    t.change(one, |v| v.xp = 5);
    t.set(at, "air", &[]);
    t.ticks(300);
    assert_eq!((t.villager(one).profession, t.villager(one).life.job), (job("librarian"), None));
}

#[test]
fn prices_follow_demand_and_opinions() {
    let mut o = offer(20, 0.2);
    o.uses = 12;
    o.settle();
    assert_eq!((o.uses, o.demand, o.price()), (0, 12, 64), "sold out");
    (0..2).for_each(|_| o.settle());
    assert_eq!((o.demand, o.price()), (-12, 20), "never below the usual price");

    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let uuid = t.s.players[&t.me].profile.uuid;
    let v = t.spawn(e::VILLAGER, me[0] + 1.5, me[2]);
    t.change(v, |v| {
        (v.profession, v.xp, v.offers) = (job("farmer"), 1, vec![offer(20, 0.05)]);
        v.life.remember(uuid, Deed::Cured);
    });
    assert_eq!(t.villager(v).life.opinion(uuid), 125);
    t.click(v);
    assert_eq!(t.villager(v).offers[0].price(), 14, "a discount of 125 * 0.05");
    // the window asks for that price and takes no more
    t.hold(ItemStack::new(item::EMERALD, 14));
    let own = |t: &Sim| t.s.players[&t.me].inventory.slots.iter().filter(|i| i.id == item::EMERALD).map(|i| i.count).sum::<i32>();
    assert_eq!(own(&t), 14);
    let me_id = t.me;
    gourd_server::containers::close(&mut t.s, me_id);
    // heroes pay less still, and those who hurt it more
    gourd_server::survival::add_effect(&mut t.s, me_id, effect::HERO_OF_THE_VILLAGE, 0, 1000);
    t.click(v);
    assert_eq!(t.villager(v).offers[0].price(), 8);
    gourd_server::containers::close(&mut t.s, me_id);
    gourd_server::survival::clear_effect(&mut t.s, me_id, None);
    t.change(v, |v| {
        v.life = Life::default();
        (0..4).for_each(|_| v.life.remember(uuid, Deed::Hurt));
    });
    t.click(v);
    assert_eq!(t.villager(v).offers[0].price(), 25);
    // all of it survives saving
    let n = mobs::describe(t.s.entity(v).unwrap());
    assert_eq!(n.get("Gossips").unwrap().as_list()[0].str("Type"), Some("minor_negative"));
    assert_eq!(Life::load(D, &n).opinion(uuid), -100);
}

#[test]
fn trading_counts_and_murder_is_remembered() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let (me_id, uuid) = (t.me, t.s.players[&t.me].profile.uuid);
    let (a, b) = (t.spawn(e::VILLAGER, me[0] + 2.0, me[2]), t.spawn(e::VILLAGER, me[0] + 3.0, me[2] + 1.0));
    t.change(a, |v| (v.profession, v.xp, v.offers) = (job("farmer"), 1, vec![offer(1, 0.05)]));
    mobs::trade::sold(&mut t.s, me_id, a, 0);
    assert_eq!(t.villager(a).life.opinion(uuid), 2);
    gourd_server::survival::hurt(&mut t.s, a, 1000.0, Cause::by(gourd_data::damage_type::PLAYER_ATTACK, me_id));
    assert_eq!(t.villager(b).life.opinion(uuid), -125);
    // golems take their side
    let golem = t.spawn(e::IRON_GOLEM, me[0] + 6.0, me[2]);
    t.s.mob_mut(golem).unwrap().target = None;
    village::think(&mut t.s, b);
    assert_eq!(t.mob(golem).target, Some(me_id));
}

#[test]
fn well_fed_villagers_with_a_free_bed_have_a_child() {
    let mut t = Sim::new(|_| {});
    // no night, no zombies
    (t.s.rules.advance_time, t.s.rules.spawn_mobs) = (false, false);
    let me = t.pos(t.me);
    let (x, z) = (me[0] as i32 + 4, me[2] as i32);
    let ids = [t.spawn(e::VILLAGER, me[0] + 3.0, me[2] + 1.5), t.spawn(e::VILLAGER, me[0] + 8.0, me[2] + 1.5)];
    let babies = |s: &Server| s.world(D).entities.values().filter(|x| x.body.kind == e::VILLAGER && x.mob().unwrap().age < 0).count();
    let carried =
        |s: &Server| ids.iter().map(|i| s.mob(*i).unwrap().villager.as_ref().unwrap().life.bag.iter().map(|b| b.count).sum::<i32>()).sum::<i32>();
    (0..2).for_each(|i| t.bed((x + 2 * i, -60, z - 5)));
    assert!(t.until(1500, |s| ids.iter().all(|i| s.mob(*i).unwrap().villager.as_ref().unwrap().life.bed.is_some())));
    // three each, and one on the ground for whoever comes first
    ids.iter().for_each(|i| t.change(*i, |v| v.life.bag = vec![ItemStack::new(item::BREAD, 3)]));
    let p = [me[0] + 6.0, FLOOR, me[2] - 2.0]; // out of the player's reach
    let loaf = t.s.drop_item(D, p, [0.0; 3], ItemStack::new(item::BREAD, 1), 0).unwrap();
    for _ in 0..20 {
        [ids[0], loaf].into_iter().filter_map(|i| Some(t.s.body_mut(i)?.pos = p)).for_each(drop);
        t.ticks(1);
    }
    assert_eq!(carried(&t.s), 7, "they pick it up");
    t.ticks(1500);
    assert_eq!((babies(&t.s), carried(&t.s)), (0, 7), "two beds are enough for two only");
    t.bed((x + 4, -60, z - 5));
    assert!(t.until(6000, |s| babies(s) == 1));
    let child = t.s.world(D).entities.values().find(|x| x.mob().is_some_and(|m| m.age < 0)).unwrap();
    assert!(child.mob().unwrap().villager.as_ref().unwrap().life.bed.is_some());
    assert_eq!(carried(&t.s), 1, "three loaves each");
    assert!(ids.iter().all(|i| t.mob(*i).age > 0));
}

#[test]
fn a_cured_villager_is_grateful() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let uuid = t.s.players[&t.me].profile.uuid;
    let z = t.spawn(e::ZOMBIE_VILLAGER, me[0] + 2.0, me[2]);
    t.change(z, |v| (v.profession, v.xp, v.level) = (job("cleric"), 20, 2));
    gourd_server::survival::add_effect(&mut t.s, z, effect::WEAKNESS, 0, 1000);
    t.hold(ItemStack::new(item::GOLDEN_APPLE, 1));
    t.click(z);
    assert!(t.mob(z).cure.is_some_and(|c| c.0 >= 3600));
    t.s.mob_mut(z).unwrap().cure = Some((5, Some(uuid)));
    assert!(t.until(20, |s| s.world(D).entities.values().any(|x| x.body.kind == e::VILLAGER)));
    let v = t.s.world(D).entities.values().find(|x| x.body.kind == e::VILLAGER).unwrap().body.id;
    assert_eq!((t.villager(v).life.opinion(uuid), t.villager(v).level), (125, 2));
    // it keeps its opinions if zombies get it again
    let n = mobs::describe(t.s.entity(v).unwrap());
    let mut undead = n.clone();
    undead.set("id", "minecraft:zombie_villager");
    let z = mobs::spawn_nbt(&mut t.s, D, &undead).unwrap();
    assert_eq!(t.villager(z).life.opinion(uuid), 125);
}
