use super::*;
use crate::config::Config;
use crate::effects;
use crate::stats::set_enchantments;
use crate::survival::{Cause, health};
use gourd_data::{damage_type, effect, enchantment, entity as e, item, state};
use gourd_protocol::{ItemStack, compound};

const D: Dim = Dim::Overworld;

/// A flat world without players, with the feet of everybody at y = -60.
fn world() -> Server {
    let c = Config {
        address: "127.0.0.1:0".into(),
        online_mode: false,
        world_type: "flat".into(),
        world_dir: String::new(),
        plugin_dir: String::new(),
        spawn_mobs: false,
        ..Config::default()
    };
    let mut s = Server::start(c).unwrap();
    s.load_chunk_now(D, (0, 0));
    s
}
fn mob(s: &mut Server, kind: u16, x: f64) -> EntityId {
    spawn_with(s, D, [x, -60.0, 8.0], kind, |b, m| {
        b.equipment = Default::default();
        (m.age, m.small) = (0, false);
    })
    .unwrap()
}
fn act(s: &mut Server, id: EntityId, a: Act) {
    acts::run(s, vec![(id, a)]);
}
/// Items on the ground.
fn items(s: &Server, id: u16) -> i32 {
    s.world(D)
        .entities
        .values()
        .filter_map(|e| if let Kind::Item(i) = &e.kind { Some(&i.item) } else { None })
        .filter(|i| i.id == id)
        .map(|i| i.count)
        .sum()
}

#[test]
fn mobs_hit_with_what_they_hold() {
    let mut s = world();
    let mut hit = |change: &dyn Fn(&mut Body)| {
        let (zombie, horse) = (mob(&mut s, e::ZOMBIE, 4.0), mob(&mut s, e::RAVAGER, 5.0));
        change(&mut s.entity_mut(zombie).unwrap().body);
        act(&mut s, zombie, Act::Hit(horse));
        (100.0 - health(&s, horse).unwrap(), s.body(horse).unwrap().living.fire)
    };
    assert_eq!(hit(&|_| {}), (3.0, 0));
    // an iron sword adds 5
    assert_eq!(hit(&|b| b.equipment[0] = ItemStack::new(item::IRON_SWORD, 1)), (8.0, 0));
    let mut magic = ItemStack::new(item::IRON_SWORD, 1);
    set_enchantments(&mut magic, &[(enchantment::SHARPNESS, 1), (enchantment::FIRE_ASPECT, 1)]);
    assert_eq!(hit(&|b| b.equipment[0] = magic.clone()), (9.0, 80));
    assert_eq!(hit(&|b| b.living.effects.push(effects::Effect::new(effect::STRENGTH, 0, 100))).0, 6.0);
}

#[test]
fn golems_hit_differently_hard() {
    let mut s = world();
    let golem = mob(&mut s, e::IRON_GOLEM, 4.0);
    let mut seen = std::collections::HashSet::new();
    for _ in 0..60 {
        let v = mob(&mut s, e::RAVAGER, 5.0);
        act(&mut s, golem, Act::Hit(v));
        let lost = 100.0 - health(&s, v).unwrap();
        assert!((7.5..=21.5).contains(&lost), "{lost}");
        seen.insert(lost as i32);
        s.entity_mut(v).unwrap().removed = true;
    }
    assert!(seen.len() > 5);
}

#[test]
fn the_dead_do_nothing_more() {
    let mut s = world();
    let (zombie, cow) = (mob(&mut s, e::ZOMBIE, 4.0), mob(&mut s, e::COW, 5.0));
    // killed by an earlier act of the same tick
    let kill = Act::Hurt(damage_type::GENERIC, 1000.0);
    acts::run(&mut s, vec![(zombie, kill), (zombie, Act::Hit(cow)), (zombie, Act::Convert(e::DROWNED))]);
    assert_eq!(health(&s, cow), Some(10.0));
    assert!(!s.world(D).entities.values().any(|e| e.body.kind == e::DROWNED));
    act(&mut s, zombie, Act::Vanish);
    assert!(s.entity(zombie).unwrap().removed);
}

#[test]
fn riders_walk_when_their_mount_is_gone() {
    let mut s = world();
    let (spider, skeleton) = (mob(&mut s, e::SPIDER, 4.0), mob(&mut s, e::SKELETON, 4.0));
    assert!(mount(&mut s, skeleton, spider));
    s.world_mut(D).entities.remove(&spider);
    vehicle::tick(&mut s);
    assert_eq!(s.body(skeleton).unwrap().vehicle, None);
    // whoever turns into something else gets off first
    let (spider, skeleton) = (mob(&mut s, e::SPIDER, 9.0), mob(&mut s, e::SKELETON, 9.0));
    assert!(mount(&mut s, skeleton, spider));
    act(&mut s, skeleton, Act::Convert(e::STRAY));
    assert!(s.body(spider).unwrap().passengers.is_empty());
}

#[test]
fn broken_carts_drop_their_cargo() {
    let mut s = world();
    let cart = |s: &mut Server| {
        let id = vehicle::place(s, D, [8.0, -60.0, 8.0], 0.0, e::CHEST_MINECART);
        let goods = compound! { "id" => "minecraft:diamond", "count" => 5, "Slot" => 0i8 };
        let b = s.body_mut(id).unwrap();
        b.nbt.set("Items", vec![goods]);
        crate::cargo::load(b);
        id
    };
    let id = cart(&mut s);
    vehicle::hurt(&mut s, id, 3.0, false);
    assert!(!s.entity(id).unwrap().removed);
    vehicle::hurt(&mut s, id, 3.0, false);
    assert!(s.entity(id).unwrap().removed);
    assert_eq!((items(&s, item::DIAMOND), items(&s, item::CHEST_MINECART)), (5, 1));
    // explosions break them too, and the rule keeps the ground clean
    s.rules.entity_drops = false;
    let id = cart(&mut s);
    crate::combat::explode(&mut s, D, [8.0, -59.5, 9.5], 3.0, false, None);
    assert!(s.entity(id).unwrap().removed);
    assert!(items(&s, item::CHEST_MINECART) <= 1);
}

#[test]
fn explosions_spare_nether_stars() {
    let mut s = world();
    for i in [item::NETHER_STAR, item::DIAMOND] {
        s.drop_item(D, [8.0, -60.0, 8.0], [0.0; 3], ItemStack::new(i, 1), 10);
    }
    crate::combat::explode(&mut s, D, [8.0, -59.0, 9.0], 4.0, false, None);
    s.worlds[0].entities.retain(|_, e| !e.removed);
    assert_eq!((items(&s, item::NETHER_STAR), items(&s, item::DIAMOND)), (1, 0));
}

#[test]
fn zombie_villagers_are_cured() {
    let mut s = world();
    let id = mob(&mut s, e::ZOMBIE_VILLAGER, 8.0);
    let m = s.mob_mut(id).unwrap();
    (m.small, m.cure) = (true, Some((1, None)));
    let v = m.villager.as_mut().unwrap();
    (v.profession, v.level, v.xp) = (5, 3, 80);
    // it survives saving
    let n = describe(s.entity(id).unwrap());
    assert_eq!(n.i64("ConversionTime"), Some(1));
    act(&mut s, id, Act::Convert(e::VILLAGER));
    let cured = s.world(D).entities.values().find(|e| e.body.kind == e::VILLAGER).unwrap();
    let (m, v) = (cured.mob().unwrap(), cured.mob().unwrap().villager.as_ref().unwrap());
    assert_eq!((m.small, m.age, v.profession, v.level, v.xp), (false, -24000, 5, 3, 80));
    assert!(effects::has(&cured.body, effect::NAUSEA) && s.entity(id).unwrap().removed);
}

#[test]
fn villagers_restock_by_their_own_clock() {
    let mut s = world();
    let id = mob(&mut s, e::VILLAGER, 8.0);
    let v = s.mob_mut(id).unwrap().villager.as_mut().unwrap();
    let goods = |n| ItemStack::new(n, 1);
    let (wants, gives) = (goods(item::EMERALD), goods(item::BREAD));
    v.offers.push(trade::Offer { wants, gives, uses: 3, max_uses: 4, xp: 1, factor: 0.0, ..Default::default() });
    (v.restocked, v.life.restocks, v.life.settled, v.life.job) = (1000, 2, true, Some((8, -60, 8)));
    s.set_block(D, (8, -60, 8), gourd_data::block_by_name("composter").unwrap().default);
    s.game_time = 5000;
    let uses = |s: &Server| s.mob(id).unwrap().villager.as_ref().unwrap().offers[0].uses;
    village::work(&mut s, id);
    assert_eq!(uses(&s), 3, "twice a day is enough");
    s.game_time = 13001;
    village::work(&mut s, id);
    assert_eq!(uses(&s), 0);
}

/// Mobs that don't move, in blocks and places that kill, without any player.
#[test]
fn standing_still_is_deadly() {
    for (what, kind, block, y) in [
        ("dirt", e::COW, state::DIRT, -60),
        ("lava", e::COW, state::LAVA, -60),
        ("fire", e::COW, state::FIRE, -60),
        ("cactus", e::COW, state::CACTUS, -60),
        ("water", e::COW, state::WATER, -60),
        ("magma", e::COW, state::MAGMA_BLOCK, -61),
        ("void", e::COW, state::AIR, -200),
    ] {
        let mut s = world();
        let id = mob(&mut s, kind, 8.5);
        s.entity_mut(id).unwrap().body.pos = [8.5, y.min(-60) as f64, 8.5];
        if y == -61 {
            s.entity_mut(id).unwrap().body.pos[1] = -60.0;
            s.entity_mut(id).unwrap().body.on_ground = true;
        }
        if y > -100 {
            for up in 0..if y == -61 { 1 } else { 3 } {
                s.world_mut(D).set_raw((8, y + up, 8), block);
            }
        }
        // drowning takes the longest: 15 seconds until the first damage
        for _ in 0..600 {
            crate::survival::tick(&mut s);
        }
        assert!(s.entity(id).is_none_or(|e| !e.mob().unwrap().alive()), "{what}: {:?}", health(&s, id));
    }
}

#[test]
fn frost_walkers_stand_on_magma() {
    let mut s = world();
    let id = mob(&mut s, e::ZOMBIE, 8.0);
    let mut boots = ItemStack::new(item::IRON_BOOTS, 1);
    set_enchantments(&mut boots, &[(enchantment::FROST_WALKER, 1)]);
    s.body_mut(id).unwrap().equipment[2] = boots;
    assert!(!crate::survival::hurt(&mut s, id, 1.0, Cause::new(damage_type::HOT_FLOOR)));
    assert!(crate::survival::hurt(&mut s, id, 1.0, Cause::new(damage_type::LAVA)));
}

#[test]
fn nothing_worn_drops_without_mob_drops() {
    let mut s = world();
    s.rules.mob_drops = false;
    let id = mob(&mut s, e::PIG, 8.0);
    s.body_mut(id).unwrap().gear[1] = ItemStack::new(item::SADDLE, 1);
    died(&mut s, id, Cause::new(damage_type::GENERIC), true, None);
    assert_eq!(items(&s, item::SADDLE), 0);
}

#[test]
fn storms_dim_the_sky() {
    let mut s = world();
    s.day_time = 6000;
    assert_eq!(s.sky_darken(), 0);
    crate::weather::set(&mut s, true, false, 10000);
    (0..100).for_each(|_| crate::weather::tick(&mut s));
    assert_eq!(s.sky_darken(), 3);
    crate::weather::set(&mut s, true, true, 10000);
    (0..100).for_each(|_| crate::weather::tick(&mut s));
    assert_eq!(s.sky_darken(), 5);
}
