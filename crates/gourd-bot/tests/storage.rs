//! Worlds survive a restart, and light is right for players.
use gourd_bot::{Bot, TestServer};
use gourd_data::{block_entity, item, packet::play_s2c as s2c, state};
use gourd_protocol::{ItemStack, Reader};
use gourd_server::{Config, Server};
use gourd_world::{BlockEntity, BlockPos, Dim};
use std::path::PathBuf;

struct World(PathBuf);
impl World {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("gourd-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Self(d)
    }
    fn config(&self) -> impl FnOnce(&mut Config) + use<> {
        let dir = self.0.to_string_lossy().into_owned();
        |c| c.world_dir = dir
    }
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads an item without components: id and count.
fn item(r: &mut Reader) -> (i32, i32) {
    let n = r.varint().unwrap();
    if n == 0 {
        return (0, 0);
    }
    let id = r.varint().unwrap();
    assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (0, 0));
    (id, n)
}

#[test]
fn everything_is_there_after_a_restart() {
    let w = World::new("restart");
    let chest: BlockPos = (-3, -60, -3);
    let mut s = TestServer::with(w.config(), |s: &mut Server| {
        s.load_chunk_now(Dim::Overworld, (-1, -1));
        s.set_block(Dim::Overworld, chest, state::CHEST);
        let mut be = BlockEntity::new(block_entity::CHEST, 27);
        be.items[4] = ItemStack::new(item::APPLE, 7);
        s.world_mut(Dim::Overworld).chunk_at_mut(chest).unwrap().block_entities.insert(chest, be);
        s.set_block(Dim::Overworld, (3, -60, 3), state::REPEATER);
        s.schedule_tick(Dim::Overworld, (3, -60, 3), 5000);
        s.day_time = 9000;
        s.rules.respawn_radius = 0; // Alice builds around the spawn
        s.spawn = (2, -60, 0);
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.wait(s2c::LEVEL_CHUNK_WITH_LIGHT).unwrap();
    a.creative_set(37, ItemStack::new(item::STONE, 12));
    a.creative_set(36, ItemStack::new(item::TORCH, 1));
    a.click_block((1, -61, 2), 1);
    a.wait_block((1, -60, 2)).unwrap();
    a.move_to([3.5, -60.0, 1.5], true);
    a.idle(200).unwrap();
    s.stop();

    // the seed of an existing world does not change
    let config = w.config();
    let change = |c: &mut Config| {
        config(c);
        c.seed = "2".into();
        c.world_type = "normal".into();
    };
    let s = TestServer::with(change, move |s: &mut Server| {
        assert_eq!((s.seed, s.spawn), (1, (2, -60, 0)));
        assert_eq!(s.config.world_type, "flat");
        assert!((9000..9400).contains(&s.day_time), "{}", s.day_time);
        s.load_chunk_now(Dim::Overworld, (-1, -1));
        let c = s.world(Dim::Overworld).chunk_at(chest).unwrap();
        assert_eq!(c.get(chest.0, chest.1, chest.2), state::CHEST);
        assert_eq!(c.block_entities[&chest].items[4], ItemStack::new(item::APPLE, 7));
        let w = s.world(Dim::Overworld);
        assert_eq!(w.get((1, -60, 2)), state::TORCH);
        assert_eq!(w.chunk_at((0, 0, 0)).unwrap().light(1, -60, 4), (15, 12));
        let due: Vec<_> = w.ticks.iter().flat_map(|(due, l)| l.iter().map(move |t| (*due, t.0))).collect();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1, (3, -60, 3));
        assert!((4000..=5000).contains(&(due[0].0 - s.game_time)));
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let items = a
        .wait_for(|id, d| {
            let mut r = Reader::new(d);
            (id == s2c::CONTAINER_SET_CONTENT).then(|| {
                r.varint().unwrap();
                r.varint().unwrap();
                (0..r.varint().unwrap()).map(|_| item(&mut r)).collect::<Vec<_>>()
            })
        })
        .unwrap();
    assert_eq!(items[37], (item::STONE as i32, 12));
    assert_eq!((a.pos[0], a.pos[2]), (3.5, 1.5));
}

#[test]
fn one_server_per_world() {
    let w = World::new("lock");
    let mut config = Config { address: "127.0.0.1:0".into(), online_mode: false, world_type: "flat".into(), ..Config::default() };
    w.config()(&mut config);
    let s = TestServer::start(w.config());
    assert!(Server::start(config).err().unwrap().to_string().contains("locked"));
    drop(s);
    // chunks without a level.dat are not a new world
    for f in ["level.dat", "level.dat_old"] {
        let _ = std::fs::remove_file(w.0.join(f));
    }
    let mut config = Config { address: "127.0.0.1:0".into(), ..Config::default() };
    w.config()(&mut config);
    assert!(Server::start(config).err().unwrap().to_string().contains("no level.dat"));
}

#[test]
fn clients_get_light_changes() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.wait(s2c::LEVEL_CHUNK_WITH_LIGHT).unwrap();
    a.idle(500).unwrap();
    a.creative_set(36, ItemStack::new(item::TORCH, 1));
    a.click_block((2, -61, 2), 1);
    let level = a
        .wait_for(|id, d| {
            let mut r = Reader::new(d);
            if id != s2c::LIGHT_UPDATE || (r.varint().unwrap(), r.varint().unwrap()) != (0, 0) {
                return None;
            }
            let masks: Vec<Vec<u8>> = (0..4).map(|_| r.byte_array(1000).unwrap().to_vec()).collect();
            assert_eq!(masks[0], [] as [u8; 0], "the sky did not change");
            assert_eq!(masks[1], [0b110]); // the lowest two sections of the world, after the one below it
            assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (0, 2));
            let light = r.byte_array(2048).unwrap();
            let at = |x: usize, y: usize, z: usize| light[(y << 8 | z << 4 | x) / 2] >> (x % 2 * 4) & 15;
            Some([at(2, 4, 2), at(5, 4, 2), at(2, 2, 2)])
        })
        .unwrap();
    assert_eq!(level, [14, 11, 0]);
}
