//! Mobs that take, keep and return things; spears.
use gourd_bot::{Bot, test_config};
use gourd_data::{block_by_name, damage_type, effect, entity as e, item, packet};
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_server::entity::{EntityId, Kind, Vec3};
use gourd_server::mobs::{self, Mob};
use gourd_server::player::GameMode;
use gourd_server::progress::TREE;
use gourd_server::server::Server;
use gourd_server::survival::{self, Cause};
use gourd_world::Dim;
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
    /// How many of an item there are at all: in the pack, on the ground, and with mobs.
    fn all(&self, id: u16) -> i32 {
        let of = |i: &ItemStack| if i.id == id { i.count } else { 0 };
        let mine: i32 = self.s.players.values().flat_map(|p| &p.inventory.slots).map(of).sum();
        let others = self.s.world(D).entities.values().filter(|x| !x.removed).map(|x| match &x.kind {
            Kind::Item(i) => of(&i.item),
            Kind::Mob(_) => {
                let bag = x.body.nbt.get("Inventory").map_or(0, |l| l.as_list().iter().map(|i| of(&ItemStack::from_nbt(i))).sum::<i32>());
                bag + x.body.equipment.iter().chain(&x.body.gear).map(of).sum::<i32>()
            }
            _ => 0,
        });
        mine + others.sum::<i32>()
    }
    fn near(&mut self, kind: u16) -> EntityId {
        let p = self.pos(self.me);
        self.spawn(kind, p[0] + 2.0, p[2])
    }
    /// The mob as it would be after a restart.
    fn reload(&mut self, id: EntityId) -> EntityId {
        let saved = mobs::describe(self.s.entity(id).unwrap());
        self.s.entity_mut(id).unwrap().removed = true;
        self.s.tick();
        mobs::spawn_nbt(&mut self.s, D, &saved).unwrap()
    }
}

#[test]
fn piglins_barter_for_gold() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    let p = t.near(e::PIGLIN);
    t.s.entity_mut(p).unwrap().body.nbt.set("IsImmuneToZombification", true);
    t.hold(ItemStack::new(item::GOLD_INGOT, 3));
    t.click(p);
    assert_eq!((t.s.players[&me].inventory.slots[36].count, t.s.body(p).unwrap().equipment[1].id), (2, item::GOLD_INGOT));
    // one at a time, and it doesn't fight meanwhile
    t.click(p);
    assert_eq!(t.s.players[&me].inventory.slots[36].count, 2);
    t.ticks(60);
    assert_eq!(t.mob(p).target, None);
    assert!(t.count(e::ITEM) == 0 && t.until(80, |s| s.world(D).entities.values().any(|x| x.body.kind == e::ITEM)), "something in return");
    assert_eq!(t.all(item::GOLD_INGOT), 2, "it keeps the ingot");

    // hurt it, and there is nothing
    for x in t.s.world_mut(D).entities.values_mut().filter(|x| x.body.kind == e::ITEM) {
        x.removed = true;
    }
    t.click(p);
    survival::hurt(&mut t.s, p, 1.0, Cause::by(damage_type::PLAYER_ATTACK, me));
    let deal = t.s.body(p).unwrap().equipment[1].is_empty();
    assert!(deal && t.count(e::ITEM) == 0);
    t.click(p);
    assert_eq!(t.s.players[&me].inventory.slots[36].count, 1, "it doesn't trust the player for now");
}

#[test]
fn thrown_gold_distracts_piglins_and_comes_back_when_they_die() {
    let mut t = Sim::new(|_| {});
    let p = t.near(e::PIGLIN);
    t.s.entity_mut(p).unwrap().body.nbt.set("IsImmuneToZombification", true);
    let at = t.pos(p);
    let i = t.s.drop_item(D, at, [0.0; 3], ItemStack::new(item::GOLD_BLOCK, 2), 0).unwrap();
    if let Kind::Item(i) = &mut t.s.entity_mut(i).unwrap().kind {
        i.thrower = Some(t.me);
    }
    assert!(t.until(40, |s| s.body(p).unwrap().equipment[1].id == item::GOLD_BLOCK));
    assert!(t.done("nether/distract_piglin"));
    // saved while it looks at the gold
    let p = t.reload(p);
    assert_eq!(t.all(item::GOLD_BLOCK), 2);
    assert!(t.until(400, |s| s.body(p).unwrap().nbt.get("Inventory").is_some_and(|l| !l.as_list().is_empty())));
    let p = t.reload(p);
    assert_eq!(t.all(item::GOLD_BLOCK), 2);
    survival::hurt(&mut t.s, p, 1000.0, Cause::by(damage_type::PLAYER_ATTACK, t.me));
    t.ticks(30);
    assert!(t.s.body(p).is_none());
    assert_eq!(t.all(item::GOLD_BLOCK), 2, "none lost, none made");
}

#[test]
fn gold_armour_calms_piglins() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    t.s.set_slot(me, 8, ItemStack::new(item::GOLDEN_BOOTS, 1));
    let p = t.near(e::PIGLIN);
    t.s.entity_mut(p).unwrap().body.nbt.set("IsImmuneToZombification", true);
    t.ticks(60);
    assert_eq!(t.mob(p).target, None);
    t.s.set_slot(me, 8, ItemStack::EMPTY);
    assert!(t.until(60, |s| s.mob(p).unwrap().target == Some(me)));
}

#[test]
fn allays_fetch_what_they_were_shown() {
    let mut t = Sim::new(|_| {});
    let a = t.near(e::ALLAY);
    t.hold(ItemStack::new(item::CAKE, 1));
    t.click(a);
    assert_eq!((t.s.body(a).unwrap().equipment[0].id, t.all(item::CAKE)), (item::CAKE, 1));
    let me = t.pos(t.me);
    // same kind only
    t.s.drop_item(D, [me[0] + 8.0, FLOOR, me[2]], [0.0; 3], ItemStack::new(item::CAKE, 1), 0);
    t.s.drop_item(D, [me[0] + 8.0, FLOOR, me[2] + 1.0], [0.0; 3], ItemStack::new(item::DIRT, 1), 0);
    let carries = |s: &Server, a: EntityId| s.body(a).unwrap().nbt.get("Inventory").is_some_and(|l| !l.as_list().is_empty());
    assert!(t.until(400, |s| carries(s, a)), "picked up");
    let a = t.reload(a);
    assert!(carries(&t.s, a) && t.all(item::CAKE) == 2, "still has it after a restart");
    assert!(t.until(600, |s| s.players.values().any(|p| p.inventory.slots.iter().any(|i| i.id == item::CAKE))), "brought to the player");
    assert!(t.done("husbandry/allay_deliver_item_to_player"));
    assert_eq!((t.all(item::CAKE), t.all(item::DIRT)), (2, 1));

    // a note block goes first
    let block = (me[0] as i32 - 5, FLOOR as i32, me[2] as i32);
    t.s.set_block(D, block, block_by_name("note_block").unwrap().default);
    mobs::hear(&mut t.s, D, block);
    t.s.drop_item(D, [me[0] + 8.0, FLOOR, me[2]], [0.0; 3], ItemStack::new(item::CAKE, 1), 0);
    let done = TREE.find("husbandry/allay_deliver_cake_to_note_block").unwrap();
    assert!(t.until(900, |s| s.players.values().any(|p| p.progress.is_done(done))));
    assert_eq!(t.all(item::CAKE), 3);

    // its item back, with an empty hand, once
    t.hold(ItemStack::EMPTY);
    let cakes = t.all(item::CAKE);
    t.click(a);
    assert!(t.s.body(a).unwrap().equipment[0].is_empty());
    assert_eq!(t.all(item::CAKE), cakes);
}

#[test]
fn an_allay_keeps_things_when_its_player_leaves() {
    let mut t = Sim::new(|_| {});
    let a = t.near(e::ALLAY);
    t.hold(ItemStack::new(item::CAKE, 1));
    t.click(a);
    let at = t.pos(a);
    t.s.drop_item(D, at, [0.0; 3], ItemStack::new(item::CAKE, 5), 0);
    // away before it can hand them over
    t.s.kick(t.me, Text::plain("bye"));
    (0..100).for_each(|_| t.s.tick());
    assert_eq!(t.all(item::CAKE), 6);
}

#[test]
fn sulfur_cubes_swallow_and_give_back() {
    let mut t = Sim::new(|_| {});
    let c = t.near(e::SULFUR_CUBE);
    t.s.mob_mut(c).unwrap().look.size = 2;
    t.hold(ItemStack::new(item::TNT, 2));
    t.click(c);
    assert_eq!((t.s.body(c).unwrap().gear[0].id, t.all(item::TNT)), (item::TNT, 2));
    t.click(c);
    assert_eq!(t.all(item::TNT), 2, "not a second one");
    let c = t.reload(c);
    assert_eq!(t.all(item::TNT), 2);
    t.hold(ItemStack::new(item::SHEARS, 1));
    t.click(c);
    t.click(c);
    assert!(t.s.body(c).unwrap().gear[0].is_empty());
    assert_eq!((t.all(item::TNT), t.s.players[&t.me].inventory.slots[36].damage()), (1, 1));
    // picks it up again after a while; a light makes it go up
    assert!(t.until(200, |s| s.body(c).unwrap().gear[0].id == item::TNT));
    t.hold(ItemStack::new(item::FLINT_AND_STEEL, 1));
    t.s.players.get_mut(&t.me).unwrap().gamemode = GameMode::Creative;
    t.click(c);
    t.ticks(100);
    assert!(t.s.body(c).is_some());
    t.ticks(30);
    assert!(t.s.body(c).is_none() && t.all(item::TNT) == 0);
}

#[test]
fn feeding_a_cube_explosives_is_an_advancement() {
    let mut t = Sim::new(|_| {});
    let c = t.near(e::SULFUR_CUBE);
    t.s.mob_mut(c).unwrap().look.size = 2;
    t.hold(ItemStack::new(item::TNT, 1));
    interact(&mut t, c);
    assert!(t.done("husbandry/uh_oh"));
}
/// A click as the client sends it.
fn interact(t: &mut Sim, id: EntityId) {
    t.sync();
    t.bot.send(Packet::new(packet::play_c2s::INTERACT).varint(id).varint(0).lp_vec3([0.0; 3]).bool(false));
    t.sync();
}

#[test]
fn wolf_armour_wears_is_repaired_and_comes_off() {
    let mut t = Sim::new(|_| {});
    let (me, w) = (t.me, t.near(e::WOLF));
    let uuid = t.s.players[&me].profile.uuid;
    let m = t.s.mob_mut(w).unwrap();
    (m.tame, m.owner, m.sitting) = (true, Some(uuid), true);
    t.s.body_mut(w).unwrap().gear[0] = ItemStack::new(item::WOLF_ARMOR, 1);
    let health = t.mob(w).health;
    survival::hurt(&mut t.s, w, 4.5, Cause::new(damage_type::CACTUS));
    assert_eq!((t.mob(w).health, t.s.body(w).unwrap().gear[0].damage()), (health, 5));
    t.hold(ItemStack::new(item::ARMADILLO_SCUTE, 2));
    t.s.mob_mut(w).unwrap().sitting = true; // it got up when it was hurt
    interact(&mut t, w);
    assert_eq!((t.s.body(w).unwrap().gear[0].damage(), t.all(item::ARMADILLO_SCUTE)), (0, 1));
    assert!(t.done("husbandry/repair_wolf_armor"));
    t.hold(ItemStack::new(item::SHEARS, 1));
    t.s.mob_mut(w).unwrap().owner = Some(Default::default());
    t.click(w);
    assert!(!t.done("husbandry/remove_wolf_armor"), "somebody else's");
    t.s.mob_mut(w).unwrap().owner = Some(uuid);
    t.click(w);
    t.click(w);
    assert!(t.done("husbandry/remove_wolf_armor"));
    assert_eq!(t.all(item::WOLF_ARMOR), 1);
    // without it, it hurts
    t.ticks(25);
    survival::hurt(&mut t.s, w, 2.0, Cause::new(damage_type::CACTUS));
    assert!(t.mob(w).health < health);
}

#[test]
fn brushing_armadillos_and_shearing_saddles() {
    let mut t = Sim::new(|_| {});
    let a = t.near(e::ARMADILLO);
    t.hold(ItemStack::new(item::BRUSH, 1));
    interact(&mut t, a);
    assert!(t.done("adventure/brush_armadillo"));
    assert_eq!((t.all(item::ARMADILLO_SCUTE), t.s.players[&t.me].inventory.slots[36].damage()), (1, 16));
    let pig = t.near(e::PIG);
    t.s.body_mut(pig).unwrap().gear[1] = ItemStack::new(item::SADDLE, 1);
    t.hold(ItemStack::new(item::SHEARS, 1));
    t.click(pig);
    assert_eq!((t.all(item::SADDLE), t.s.body(pig).unwrap().gear[1].is_empty()), (1, true));
}

#[test]
fn axolotls_thank_who_helps_them() {
    let mut t = Sim::new(|_| {});
    let (a, foe) = (t.near(e::AXOLOTL), t.near(e::DROWNED));
    survival::add_effect(&mut t.s, t.me, effect::MINING_FATIGUE, 0, 500);
    t.s.mob_mut(a).unwrap().target = Some(foe);
    survival::hurt(&mut t.s, foe, 1000.0, Cause::by(damage_type::PLAYER_ATTACK, t.me));
    let me = t.s.body(t.me).unwrap();
    assert!(gourd_server::effects::has(me, effect::REGENERATION) && !gourd_server::effects::has(me, effect::MINING_FATIGUE));
    assert!(t.done("husbandry/kill_axolotl_target"));
}

#[test]
fn spears_go_through_everybody() {
    let mut t = Sim::new(|_| {});
    let me = t.me;
    let at = t.pos(me);
    let line: Vec<EntityId> = (0..5).map(|i| t.spawn(e::COW, at[0], at[2] + 2.6 + i as f64 * 0.2)).collect();
    let far = t.spawn(e::COW, at[0], at[2] + 9.0);
    let health = 100.0;
    for c in line.iter().chain([&far]) {
        let m = t.s.mob_mut(*c).unwrap();
        (m.health, m.max) = (health, health);
        t.s.body_mut(*c).unwrap().attributes.insert("max_health", health as f64);
    }
    let hurt = |t: &Sim, ids: &[EntityId]| ids.iter().filter(|c| t.mob(**c).health < health).count();
    let look = |t: &mut Sim, step: Vec3| {
        let p = t.s.players.get_mut(&me).unwrap();
        (p.body.yaw, p.body.pitch, p.vitals.last_step, p.vitals.still) = (0.0, 10.0, step, 0);
    };
    let place = |t: &mut Sim| {
        for (i, c) in line.iter().enumerate() {
            t.s.body_mut(*c).unwrap().pos = [at[0], FLOOR, at[2] + 2.6 + i as f64 * 0.2];
        }
    };
    t.hold(ItemStack::new(item::IRON_SPEAR, 1));
    // held still it does nothing
    gourd_server::using::start(&mut t.s, me, 0);
    for _ in 0..30 {
        look(&mut t, [0.0; 3]);
        t.s.tick();
    }
    assert_eq!(hurt(&t, &line), 0);
    gourd_server::using::stop(&mut t.s, me);
    // at a gallop it hits them all
    gourd_server::using::start(&mut t.s, me, 0);
    for _ in 0..30 {
        look(&mut t, [0.0, 0.0, 0.5]);
        place(&mut t);
        t.s.tick();
    }
    assert_eq!((hurt(&t, &line), hurt(&t, &[far])), (5, 0));
    assert!(t.done("adventure/spear_many_mobs"));
    gourd_server::using::stop(&mut t.s, me);

    // so does a thrust
    for c in &line {
        t.s.mob_mut(*c).unwrap().health = health;
    }
    t.ticks(30);
    place(&mut t);
    look(&mut t, [0.0; 3]);
    gourd_server::spear::stab(&mut t.s, me);
    assert_eq!(hurt(&t, &line), 5);
}
