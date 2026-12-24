//! One broken entity, player or block must not end the server, and nothing else may get lost because of it.
use gourd_bot::{Bot, test_config};
use gourd_data::{entity, item, state};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_server::entity::EntityId;
use gourd_server::{Config, Server, mobs};
use gourd_world::Dim;
use std::sync::atomic::Ordering;
use std::time::Duration;

const W: Dim = Dim::Overworld;
/// No such entity type or item: whatever asks about it panics.
const BROKEN: u16 = 60_000;

fn start(change: impl FnOnce(&mut Config)) -> Server {
    let mut c = test_config();
    change(&mut c);
    let mut s = Server::start(c).unwrap();
    s.faults.strict = false;
    s
}
fn join(s: &mut Server, name: &'static str) -> Bot {
    let addr = s.addr;
    let j = std::thread::spawn(move || Bot::join(addr, name).unwrap());
    while !j.is_finished() {
        s.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    j.join().unwrap()
}
fn cow(s: &mut Server, x: f64) -> EntityId {
    mobs::spawn_mob(s, W, [x, -60.0, 3.0], entity::COW).unwrap()
}
fn cart(s: &mut Server, x: f64) -> EntityId {
    let pos: Vec<Nbt> = [x, -60.0, -3.5].map(Nbt::from).to_vec();
    mobs::spawn_nbt(s, W, &compound! { "id" => "minecart", "Pos" => pos }).unwrap()
}
fn alive(s: &Server, id: EntityId) -> bool {
    s.entity(id).is_some_and(|e| !e.removed)
}

#[test]
fn a_broken_entity_is_removed_and_the_others_live_on() {
    let mut s = start(|_| {});
    let bot = join(&mut s, "Tester");
    let cows: Vec<_> = (0..5).map(|i| cow(&mut s, i as f64 * 2.0)).collect();
    let (good_cart, bad_cart) = (cart(&mut s, 1.5), cart(&mut s, 4.5));
    let gold = s.drop_item(W, [6.5, -60.0, -6.5], [0.0; 3], ItemStack::new(item::GOLD_INGOT, 3), 1000).unwrap();
    let bad_gold = s.drop_item(W, [9.5, -60.0, -6.5], [0.0; 3], ItemStack::new(item::GOLD_INGOT, 3), 1000).unwrap();
    for id in [cows[2], bad_cart, bad_gold] {
        s.body_mut(id).unwrap().kind = BROKEN;
    }
    for _ in 0..10 {
        s.tick();
    }
    let left: Vec<bool> = cows.iter().chain([&good_cart, &bad_cart, &gold, &bad_gold]).map(|id| alive(&s, *id)).collect();
    assert_eq!(left, [true, true, false, true, true, true, false, true, false]);
    assert!(s.players.contains_key(&bot.entity_id));
    // everything goes on: time, and what is new
    let (time, new) = (s.game_time, cow(&mut s, 12.0));
    (0..20).for_each(|_| s.tick());
    assert!(s.game_time == time + 20 && s.body(new).unwrap().age >= 19);
}

#[test]
fn one_mistake_is_forgiven() {
    let mut s = start(|_| {});
    let _bot = join(&mut s, "Tester");
    let c = cow(&mut s, 2.0);
    s.body_mut(c).unwrap().kind = BROKEN;
    s.tick();
    s.tick();
    assert!(alive(&s, c));
    s.body_mut(c).unwrap().kind = entity::COW;
    (0..50).for_each(|_| s.tick());
    assert!(alive(&s, c));
}

#[test]
fn a_broken_player_is_disconnected() {
    let mut s = start(|_| {});
    let (a, b) = (join(&mut s, "Tester"), join(&mut s, "Other"));
    s.players.get_mut(&a.entity_id).unwrap().body.kind = BROKEN;
    (0..10).for_each(|_| s.tick());
    assert!(!s.players.contains_key(&a.entity_id) && s.players.contains_key(&b.entity_id));
    assert!(s.conns.len() == 1);
    join(&mut s, "Tester");
}

#[test]
fn a_broken_block_stands_still_and_the_others_work() {
    let mut s = start(|_| {});
    let _bot = join(&mut s, "Tester");
    let at = |x| (x, -60, 5);
    for x in 0..3 {
        s.set_block(W, at(x), state::FURNACE);
        let be = s.world_mut(W).chunk_at_mut(at(x)).unwrap().block_entities.get_mut(&at(x)).unwrap();
        be.items = vec![ItemStack::new(item::RAW_IRON, 1), ItemStack::new(item::COAL, 1), ItemStack::EMPTY];
        if x == 1 {
            be.items[1] = ItemStack::new(BROKEN, 1);
        }
    }
    (0..210).for_each(|_| s.tick());
    let out = |s: &Server, x| s.world(W).chunk_at(at(x)).unwrap().block_entities[&at(x)].items[2].id;
    assert_eq!([out(&s, 0), out(&s, 1), out(&s, 2)], [item::IRON_INGOT, 0, item::IRON_INGOT]);
    // neighbours are still told about changes, also around the broken one
    s.set_block(W, (1, -60, 6), state::STONE);
    s.set_block(W, (1, -59, 6), state::TORCH);
    s.set_block(W, (1, -60, 6), 0);
    assert_eq!(s.block(W, (1, -59, 6)), 0);
}

#[test]
fn a_server_with_something_broken_saves_the_rest() {
    let dir = std::env::temp_dir().join(format!("gourd-test-{}-contain", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = |c: &mut Config| c.world_dir = dir.to_string_lossy().into_owned();
    let mut s = start(config);
    let (a, b) = (join(&mut s, "Tester"), join(&mut s, "Other"));
    s.set_slot(b.entity_id, 36, ItemStack::new(item::DIAMOND, 5));
    s.set_block(W, (3, -60, 3), state::GOLD_BLOCK);
    let (good, bad) = (cow(&mut s, 2.0), cow(&mut s, 4.0));
    let uuid = s.body(good).unwrap().uuid;
    // broken just now, so nothing has noticed before everything is saved
    s.body_mut(bad).unwrap().kind = BROKEN;
    let i = &mut s.players.get_mut(&a.entity_id).unwrap().inventory;
    (i.selected, i.slots) = (1000, vec![]);
    s.stop.store(true, Ordering::Relaxed);
    s.run();
    let mut s = start(config);
    let b = join(&mut s, "Other");
    assert_eq!(s.players[&b.entity_id].inventory.slots[36], ItemStack::new(item::DIAMOND, 5));
    assert_eq!(s.block(W, (3, -60, 3)), state::GOLD_BLOCK);
    assert!(s.world(W).entities.values().any(|e| e.body.uuid == uuid));
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn passwords_stay_out_of_the_log() {
    let mut s = start(|_| {});
    let nothing = std::sync::Arc::new(|_: &mut Server, _, _| {});
    s.commands.register_dynamic("login".into(), String::new(), 0, vec![], nothing);
    s.commands.alias_dynamic("login", "l".into());
    let shown = |line: &str| s.commands.loggable(line);
    for (line, expected) in [
        ("login hunter2", "login ..."),
        ("l hunter2", "l ..."),
        ("login", "login"),
        ("lgoin hunter2 hunter2", "lgoin ..."),
        ("execute as @s run login hunter2", "execute as @s run login ..."),
        ("give @s stone 3", "give @s stone 3"),
        ("plugin reload bank", "plugin reload bank"),
    ] {
        assert_eq!(shown(line), expected);
    }
}
