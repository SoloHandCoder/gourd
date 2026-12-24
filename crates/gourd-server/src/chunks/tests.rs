//! What happens to things while chunks come and go.
use super::*;
use crate::config::Config;
use crate::entity::{Body, EntityId, Kind, Vec3};
use gourd_data::{entity, item, state};
use gourd_protocol::ItemStack;
use std::path::PathBuf;

const D: Dim = Dim::Overworld;
/// Far enough from the spawn to be unloaded.
const FAR: ChunkPos = (20, 20);
const AT: Vec3 = [328.5, -50.0, 328.5];

struct World(PathBuf);
impl World {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gourd-chunks-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
    fn start(&self) -> Server {
        let c = Config {
            address: "127.0.0.1:0".into(),
            online_mode: false,
            world_dir: self.0.to_string_lossy().into_owned(),
            plugin_dir: String::new(),
            world_type: "flat".into(),
            spawn_mobs: false,
            ..Config::default()
        };
        let mut s = Server::start(c).unwrap();
        s.load_chunk_now(D, FAR);
        s
    }
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn all(s: &Server, kind: u16) -> Vec<&crate::entity::Entity> {
    s.world(D).entities.values().filter(|e| e.body.kind == kind && !e.removed).collect()
}
fn autosave(s: &mut Server) {
    s.save_soon();
    for dim in Dim::ALL {
        s.save_chunks(dim, s.world(dim).chunks.keys().copied().collect(), false);
    }
}
/// Everything unloads and comes back.
fn away_and_back(s: &mut Server) {
    s.unload_chunks();
    assert!(!s.world(D).chunks.contains_key(&FAR));
    s.worlds.iter_mut().for_each(|w| w.entities.retain(|_, e| !e.removed));
    s.load_chunk_now(D, FAR);
}
fn remove(s: &mut Server, id: EntityId) {
    s.entity_mut(id).unwrap().removed = true;
}

#[test]
fn nothing_comes_back() {
    let w = World::new("gone");
    let mut s = w.start();
    let id = s.drop_item(D, AT, [0.0; 3], ItemStack::new(item::DIAMOND, 1), 0).unwrap();
    autosave(&mut s);
    assert!(!s.world(D).chunks[&FAR].dirty);
    // picked up, and nobody touches a block before the chunk goes
    remove(&mut s, id);
    away_and_back(&mut s);
    assert_eq!(all(&s, entity::ITEM).len(), 0);
    // the same when it came from the disk
    let _ = s.drop_item(D, AT, [0.0; 3], ItemStack::new(item::DIAMOND, 1), 0);
    away_and_back(&mut s);
    let id = all(&s, entity::ITEM)[0].body.id;
    remove(&mut s, id);
    away_and_back(&mut s);
    assert_eq!(all(&s, entity::ITEM).len(), 0);
}

#[test]
fn things_in_the_air_stay() {
    let w = World::new("air");
    let mut s = w.start();
    crate::blocks::falling::fall(&mut s, D, (328, -40, 328), gourd_data::with(state::ANVIL, "facing", "west"));
    let arrow = crate::projectile::Projectile { item: ItemStack::new(item::ARROW, 1), damage: 5.0, pierce: 2, ..Default::default() };
    crate::projectile::spawn(&mut s, entity::ARROW, D, AT, [0.3, 0.4, 0.0], arrow);
    s.spawn(Body::new(entity::TNT, D, AT), Kind::Tnt { fuse: 47, owner: None });
    away_and_back(&mut s);
    s.save_and_close();
    drop(s);
    let s = w.start();
    let Kind::Falling(f) = &all(&s, entity::FALLING_BLOCK)[0].kind else { panic!() };
    assert_eq!(gourd_data::prop(f.state, "facing"), Some("west"));
    let Kind::Projectile(p) = &all(&s, entity::ARROW)[0].kind else { panic!() };
    assert_eq!((p.damage, p.pierce, p.item.id, all(&s, entity::ARROW)[0].body.vel), (5.0, 2, item::ARROW, [0.3, 0.4, 0.0]));
    assert!(matches!(all(&s, entity::TNT)[0].kind, Kind::Tnt { fuse: 47, .. }));
}

/// Nothing falls out of the world or is forgotten where no chunk is loaded.
#[test]
fn borders_of_the_loaded_world() {
    let w = World::new("border");
    let mut s = w.start();
    // it would leave the only chunk there is
    let id = s.drop_item(D, [335.9, -59.9, 328.5], [0.9, 0.0, 0.0], ItemStack::new(item::DIAMOND, 1), 0).unwrap();
    for _ in 0..10 {
        crate::items::tick(&mut s);
    }
    assert_eq!(s.body(id).unwrap().chunk(), FAR);
    // a command put this one somewhere
    let lost = s.drop_item(D, [800.5, 100.0, 800.5], [0.0; 3], ItemStack::new(item::EMERALD, 1), 0).unwrap();
    for _ in 0..10 {
        crate::items::tick(&mut s);
    }
    assert_eq!(s.body(lost).unwrap().pos, [800.5, 100.0, 800.5]);
    s.save_and_close();
    drop(s);
    let mut s = w.start();
    s.load_chunk_now(D, (50, 50));
    assert_eq!(all(&s, entity::ITEM).len(), 2);
}

/// A crash between two saves leaves a mob in the chunk it left and in the one it went to.
#[test]
fn nobody_is_there_twice() {
    let w = World::new("twice");
    let mut s = w.start();
    s.load_chunk_now(D, (21, 20));
    let id = s.drop_item(D, AT, [0.0; 3], ItemStack::new(item::DIAMOND, 1), 0).unwrap();
    s.mark_entity_chunks(D);
    s.save_chunks(D, [FAR].into_iter().collect(), true);
    s.body_mut(id).unwrap().pos[0] += 16.0;
    s.mark_entity_chunks(D);
    s.save_chunks(D, [(21, 20)].into_iter().collect(), true);
    s.storage.flush().unwrap();
    s.worlds.iter_mut().for_each(|w| (w.entities.clear(), w.chunks.clear(), w.stored_entities.clear()).0);
    s.load_chunk_now(D, FAR);
    s.load_chunk_now(D, (21, 20));
    assert_eq!(all(&s, entity::ITEM).len(), 1);
}

#[test]
fn ticks_of_unchanged_blocks() {
    let w = World::new("ticks");
    let mut s = w.start();
    s.set_block(D, (328, -60, 328), state::REPEATER);
    autosave(&mut s);
    assert!(!s.world(D).chunks[&FAR].dirty);
    s.schedule_tick(D, (328, -60, 328), 50);
    away_and_back(&mut s);
    assert_eq!(s.world(D).ticks.values().flatten().count(), 1);
}

/// Nobody writes positions of passengers into commands.
#[test]
fn riders_come_along() {
    let w = World::new("riders");
    let mut s = w.start();
    let n = |id: &str, on: Vec<gourd_protocol::Nbt>| gourd_protocol::compound! { "id" => id, "NoAI" => true, "Passengers" => on };
    let mut cart = n("minecraft:minecart", vec![n("minecraft:pig", vec![n("minecraft:chicken", vec![])])]);
    cart.set("Pos", AT.map(gourd_protocol::Nbt::Double).to_vec());
    crate::mobs::spawn_nbt(&mut s, D, &cart).unwrap();
    away_and_back(&mut s);
    let [cart, pig, chicken] = [entity::MINECART, entity::PIG, entity::CHICKEN].map(|k| all(&s, k)[0]);
    assert_eq!((pig.body.vehicle, chicken.body.vehicle), (Some(cart.body.id), Some(pig.body.id)));
}
