//! What game rules change, tick by tick on the test thread.
#![allow(dead_code)]
use gourd_bot::{Bot, test_config};
use gourd_data::{block_by_name, damage_type, entity as e, id_of, packet::play_s2c as s2c, prop, state, with};
use gourd_protocol::ItemStack;
use gourd_server::entity::{EntityId, Kind, Vec3};
use gourd_server::mobs::{self, Mob};
use gourd_server::player::GameMode;
use gourd_server::projectile::{self, Projectile};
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
    fn set(&mut self, p: BlockPos, name: &str, props: &[(&str, &str)]) {
        let st = props.iter().fold(block_by_name(name).unwrap().default, |s, (k, v)| with(s, k, v));
        self.s.set_block(D, p, st);
    }
}

impl Sim {
    fn wounds(&mut self, id: EntityId) {
        survival::hurt(&mut self.s, id, 1.0, Cause::by(damage_type::PLAYER_ATTACK, self.me));
    }
    /// Blows up a cube of dirt and says how much of it is lost.
    fn lost(&mut self, source: Option<u16>) -> i32 {
        let cube = || (0..125).map(|i| (20 + i % 5, -35 + i / 5 % 5, 20 + i / 25));
        cube().for_each(|p| _ = self.s.set_block(D, p, state::DIRT));
        let at = [22.5, -32.5, 22.5];
        let source = source.map(|k| mobs::spawn_with(&mut self.s, D, at, k, |_, _| {}).unwrap());
        gourd_server::combat::explode(&mut self.s, D, at, 6.0, false, source);
        let gone = cube().filter(|p| self.s.block(D, *p) == 0).count() as i32;
        let mut dropped = 0;
        for e in self.s.world_mut(D).entities.values_mut().filter(|e| !e.removed) {
            if let Kind::Item(i) = &e.kind {
                dropped += i.item.count;
                e.removed = true;
            }
        }
        assert!(gone > 20, "{gone}");
        gone - dropped
    }
}

#[test]
fn explosions_lose_drops_by_their_kind() {
    let mut t = Sim::new(|_| {});
    assert!(t.lost(None) > 0 && t.lost(Some(e::CREEPER)) > 0);
    t.s.rules.block_explosion_drop_decay = false;
    assert!(t.lost(None) == 0 && t.lost(Some(e::CREEPER)) > 0);
    t.s.rules.mob_explosion_drop_decay = false;
    assert_eq!(t.lost(Some(e::CREEPER)), 0);
}

#[test]
fn pearls_and_grudges_end_with_the_player() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    for kept in [false, true] {
        (t.s.rules.ender_pearls_vanish_on_death, t.s.rules.forgive_dead_players) = (!kept, !kept);
        let mut p = Projectile::default();
        p.owner = Some(t.me);
        let pearl = projectile::spawn(&mut t.s, e::ENDER_PEARL, D, [me[0], 60.0, me[2]], [0.0; 3], p);
        let wolf = t.spawn(e::WOLF, me[0] + 3.0, me[2]);
        t.wounds(wolf);
        assert_eq!((t.mob(wolf).target, t.mob(wolf).anger > 0), (Some(t.me), true));
        survival::kill(&mut t.s, t.me);
        t.ticks(2);
        assert_eq!((t.s.body(pearl).is_some(), t.mob(wolf).anger > 0), (kept, kept));
        survival::respawn(&mut t.s, t.me);
        t.s.entity_mut(wolf).unwrap().removed = true;
        t.ticks(1);
    }
}

#[test]
fn anger_is_personal_unless_it_is_universal() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let wolf = t.spawn(e::WOLF, me[0] + 6.0, me[2]);
    // somebody who isn't there
    t.s.mob_mut(wolf).unwrap().anger = 5000;
    t.s.mob_mut(wolf).unwrap().grudge = Some(987_654);
    t.ticks(100);
    assert_eq!(t.mob(wolf).target, None);
    t.s.rules.universal_anger = true;
    t.wounds(wolf);
    assert_eq!((t.mob(wolf).target, t.mob(wolf).grudge, t.mob(wolf).anger > 0), (None, None, true));
    let me = t.me;
    assert!(t.until(100, |s| s.mob(wolf).unwrap().target == Some(me)), "any player will do");
}

#[test]
fn snow_piles_up_as_far_as_allowed() {
    let mut t = Sim::new(|_| {});
    let snowy = id_of("worldgen/biome", "snowy_plains").unwrap();
    let chunk = (1, 1);
    {
        let c = t.s.world_mut(D).chunk_at_mut((16, 0, 16)).unwrap();
        for i in 0..256 {
            (-64..0).for_each(|y| c.set_biome(i % 16, y, i / 16, snowy));
        }
    }
    let cauldron = (20, -60, 20);
    t.set(cauldron, "cauldron", &[]);
    t.set((24, -61, 24), "water", &[]);
    let fall = |t: &mut Sim| (0..40_000).for_each(|_| gourd_server::weather::precipitation(&mut t.s, D, chunk));
    // it freezes without rain, but nothing falls
    fall(&mut t);
    assert_eq!((t.s.block(D, (24, -61, 24)), t.s.block(D, (18, -60, 18))), (state::ICE, 0));
    t.s.weather.rain = true;
    t.s.weather.rain_time = 100_000;
    t.ticks(100);
    fall(&mut t);
    assert_eq!(t.s.block(D, (18, -60, 18)), state::SNOW, "one layer");
    assert_eq!(prop(t.s.block(D, cauldron), "level"), Some("3"));
    assert_eq!(gourd_data::block_of(t.s.block(D, cauldron)).name, "powder_snow_cauldron");
    t.s.rules.max_snow_accumulation_height = 3;
    fall(&mut t);
    assert_eq!(prop(t.s.block(D, (18, -60, 18)), "layers"), Some("3"));
    // and nowhere else
    assert_eq!(t.s.block(D, (40, -60, 40)), 0);
}

#[test]
fn movement_checks_can_be_switched_off() {
    let mut t = Sim::new(|_| {});
    let me = t.pos(t.me);
    let far = [me[0], me[1] + 3000.0, me[2]];
    assert!(!gourd_server::guard::player_moves(&mut t.s, t.me, far));
    t.s.rules.player_movement_check = false;
    assert!(gourd_server::guard::player_moves(&mut t.s, t.me, far));
}

#[test]
fn spectators_may_leave_no_trace() {
    let mut t = Sim::new(|_| {});
    t.s.rules.spectators_generate_chunks = false;
    t.s.set_gamemode(t.me, GameMode::Spectator);
    t.s.move_entity(t.me, [3000.0, 0.0, 3000.0]);
    (0..40).for_each(|_| t.sync());
    assert!(t.s.world(D).chunk_at((3000, 0, 3000)).is_none());
    t.s.rules.spectators_generate_chunks = true;
    assert!((0..500).any(|_| {
        t.sync();
        t.s.world(D).chunk_at((3000, 0, 3000)).is_some()
    }));
}

#[test]
fn clients_are_told_about_rules() {
    let mut t = Sim::new(|c| c.default_op_level = 4);
    let me = t.me;
    let told = |t: &mut Sim, command: &str, id: i32, start: &[u8]| {
        t.bot.command(command);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(3));
            t.s.tick();
        }
        t.bot.wait_for(|i, b| (i == id && b.starts_with(start)).then_some(())).unwrap();
    };
    told(&mut t, "gamerule limited_crafting true", s2c::GAME_EVENT, &[12, 0x3f, 0x80]);
    let mut event = me.to_be_bytes().to_vec();
    event.push(22);
    told(&mut t, "gamerule reduced_debug_info true", s2c::ENTITY_EVENT, &event);
    assert!(t.s.rules.limited_crafting && t.s.rules.reduced_debug_info);
}
