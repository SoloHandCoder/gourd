//! Raids, patrols and wandering traders, tick by tick on the test thread.
#![allow(dead_code)]
use gourd_bot::{Bot, test_config};
use gourd_data::{block_by_name, damage_type, effect, entity as e, item, with};
use gourd_protocol::ItemStack;
use gourd_server::entity::{EntityId, Vec3, distance};
use gourd_server::mobs::raid::{self, Raids, Status};
use gourd_server::mobs::{self, Mob};
use gourd_server::progress::TREE;
use gourd_server::server::Server;
use gourd_server::survival::{self, Cause};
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
    fn done(&self, name: &str) -> bool {
        self.s.players[&self.me].progress.is_done(TREE.find(name).unwrap())
    }
    fn slay(&mut self, id: EntityId) {
        survival::hurt(&mut self.s, id, 1000.0, Cause::by(damage_type::PLAYER_ATTACK, self.me));
    }
    /// A villager with a bed of its own: a village. The player looks on in creative mode.
    fn village(&mut self) -> (EntityId, BlockPos) {
        self.s.set_gamemode(self.me, gourd_server::player::GameMode::Creative);
        let me = self.pos(self.me);
        let (x, z) = (me[0] as i32 + 4, me[2] as i32 + 4);
        let facing = with(block_by_name("red_bed").unwrap().default, "facing", "south");
        self.s.world_mut(D).set_raw((x, -60, z), with(facing, "part", "foot"));
        self.s.world_mut(D).set_raw((x, -60, z + 1), with(facing, "part", "head"));
        let v = self.spawn(e::VILLAGER, me[0] + 2.0, me[2] + 2.0);
        assert!(self.until(1500, |s| s.mob(v).unwrap().villager.as_ref().unwrap().life.bed.is_some()));
        (v, (x, -60, z + 1))
    }
}

#[test]
fn a_bad_omen_brings_a_raid_that_can_be_won() {
    let dir = std::env::temp_dir().join(format!("gourd-raids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut t = Sim::new(|c| (c.difficulty, c.world_dir) = ("easy".into(), dir.to_string_lossy().into_owned()));
    // no omen matters away from villages
    survival::add_effect(&mut t.s, t.me, effect::BAD_OMEN, 0, 100_000);
    t.ticks(50);
    assert!(gourd_server::effects::has(t.s.body(t.me).unwrap(), effect::BAD_OMEN) && t.s.raids.list.is_empty());
    let (villager, bed) = t.village();
    // nobody shall die before the end
    t.s.entity_mut(villager).unwrap().body.nbt.set("Invulnerable", true);
    let me = t.me;
    assert!(t.until(20, |s| gourd_server::effects::has(s.body(me).unwrap(), effect::RAID_OMEN)));
    assert!(!gourd_server::effects::has(t.s.body(t.me).unwrap(), effect::BAD_OMEN));
    assert!(t.until(620, |s| !s.raids.list.is_empty()), "the raid starts when the second omen ends");
    let r = &t.s.raids.list[0];
    assert_eq!((r.center, r.omen, r.groups, r.waves), (bed, 1, 3, 0));
    // the bar is there and kept by a restart, with everything else
    t.s.raids.save(&*t.s.storage, 5).unwrap();
    let again = Raids::load(&*t.s.storage);
    assert_eq!((again.list.len(), again.list[0].center, again.list[0].pause > 200), (1, bed, true));

    for wave in 1..=3 {
        assert!(t.until(400, |s| s.raids.list[0].waves == wave), "wave {wave}");
        let members = t.s.raids.list[0].members.clone();
        assert!(members.len() >= [0, 4, 5, 4][wave as usize], "{}", members.len());
        assert_eq!(members.iter().filter(|m| raid::is_captain(t.s.body(**m).unwrap())).count(), 1, "one of them carries the banner");
        // they come closer
        let far = |s: &Server, m: EntityId| distance(s.body(m).unwrap().pos, [bed.0 as f64, FLOOR, bed.2 as f64]);
        let sum = |s: &Server| members.iter().filter(|m| s.body(**m).is_some()).map(|m| far(s, *m)).sum::<f64>();
        let before = sum(&t.s);
        t.ticks(200);
        if before > 15.0 * members.len() as f64 {
            assert!(sum(&t.s) < before, "{before} {}", sum(&t.s));
        }
        let all = t.s.raids.list[0].members.clone();
        all.into_iter().for_each(|m| t.slay(m));
    }
    assert!(t.until(100, |s| s.raids.list[0].status == Status::Victory));
    assert!(t.done("adventure/hero_of_the_village") && t.done("adventure/voluntary_exile"));
    assert!(gourd_server::effects::has(t.s.body(t.me).unwrap(), effect::HERO_OF_THE_VILLAGE));
    assert!(t.until(700, |s| s.raids.list.is_empty()), "and the bar goes away");
    drop(t);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_raid_is_lost_with_the_last_villager() {
    let mut t = Sim::new(|c| c.difficulty = "easy".into());
    let (villager, bed) = t.village();
    t.s.entity_mut(villager).unwrap().body.nbt.set("Invulnerable", true);
    raid::begin(&mut t.s, t.me, D, bed, 9);
    assert_eq!(t.s.raids.list[0].omen, 5, "the strongest there is");
    assert!(t.until(400, |s| s.raids.list[0].waves == 1));
    t.s.entity_mut(villager).unwrap().removed = true;
    assert!(t.until(100, |s| s.raids.list[0].status == Status::Loss));
    let members = t.s.raids.list[0].members.clone();
    assert!(t.until(700, |s| s.raids.list.is_empty()));
    assert!(members.iter().filter_map(|m| t.s.body(*m)).all(|b| !raid::in_raid(b)), "they are ordinary illagers again");
    // the rule forbids the next one, and ends one going on
    t.village();
    raid::begin(&mut t.s, t.me, D, bed, 1);
    assert_eq!(t.s.raids.list.len(), 1);
    t.s.rules.raids = false;
    t.ticks(2);
    raid::begin(&mut t.s, t.me, D, bed, 1);
    assert!(t.s.raids.list.is_empty());
}

#[test]
fn captains_lead_patrols_and_drop_ominous_bottles() {
    let mut t = Sim::new(|_| {});
    t.s.set_gamemode(t.me, gourd_server::player::GameMode::Creative);
    let at = t.s.body(t.me).unwrap().block_pos();
    let mut members = vec![];
    for _ in 0..50 {
        members = raid::patrol(&mut t.s, at);
        if members.len() > 2 {
            break;
        }
    }
    assert!(members.len() > 2);
    let captain = members[0];
    assert!(raid::is_captain(t.s.body(captain).unwrap()) && !raid::is_captain(t.s.body(members[1]).unwrap()));
    // through the loaded part of the world
    t.s.body_mut(captain).unwrap().nbt.set("patrol_target", gourd_protocol::Nbt::IntArray(vec![at.0, at.1, at.2]));
    let start = t.pos(captain);
    t.ticks(600);
    let there = t.pos(captain);
    assert!(distance(start, there) > 8.0, "they are on their way");
    assert!(distance(t.pos(members[1]), there) < 24.0, "together");
    // what it is survives saving
    let n = mobs::describe(t.s.entity(captain).unwrap());
    assert!(n.i64("PatrolLeader") == Some(1) && n.get("patrol_target").is_some());
    t.slay(captain);
    assert!(t.done("adventure/voluntary_exile"));
    let dropped =
        |s: &Server, id: u16| s.world(D).entities.values().any(|e| matches!(&e.kind, gourd_server::entity::Kind::Item(i) if i.item.id == id));
    assert!(dropped(&t.s, item::OMINOUS_BOTTLE) && dropped(&t.s, item::WHITE_BANNER));
    // near a village there are none
    t.village();
    assert!((0..20).all(|_| raid::patrol(&mut t.s, at).is_empty()));
}

#[test]
fn the_wandering_trader_stays_for_two_days() {
    let mut t = Sim::new(|_| {});
    t.s.set_gamemode(t.me, gourd_server::player::GameMode::Creative);
    let at = t.s.body(t.me).unwrap().block_pos();
    let trader = (0..50).find_map(|_| raid::visit(&mut t.s, at)).unwrap();
    let llamas: Vec<EntityId> = t.s.world(D).entities.values().filter(|e| e.body.kind == e::TRADER_LLAMA).map(|e| e.body.id).collect();
    assert!(!llamas.is_empty() && llamas.iter().all(|l| t.s.body(*l).unwrap().leash.unwrap().holder == trader));
    t.ticks(40);
    let left = t.s.body(trader).unwrap().nbt.i64("DespawnDelay").unwrap();
    assert!((47900..48000).contains(&left), "{left}");
    // it hides at night
    t.s.day_time = 18000;
    t.ticks(40);
    assert!(gourd_server::effects::has(t.s.body(trader).unwrap(), effect::INVISIBILITY));
    t.s.day_time = 6000;
    t.ticks(40);
    assert!(!gourd_server::effects::has(t.s.body(trader).unwrap(), effect::INVISIBILITY));
    // and leaves with its llamas, without leaving a lead
    t.s.body_mut(trader).unwrap().nbt.set("DespawnDelay", 30);
    t.ticks(80);
    assert_eq!((t.count(e::WANDERING_TRADER), t.count(e::TRADER_LLAMA), t.count(e::ITEM)), (0, 0, 0));
}
