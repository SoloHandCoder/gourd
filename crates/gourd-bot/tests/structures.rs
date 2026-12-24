use bytes::Bytes;
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{block, block_entity, block_of, entity, item, prop, prop_on};
use gourd_protocol::{ItemStack, Reader};
use gourd_server::Server;
use gourd_server::entity::Kind;
use gourd_world::{BlockPos, Dim};
use std::collections::BTreeSet;
use std::time::Duration;

fn chunk(p: BlockPos) -> (i32, i32) {
    (p.0 >> 4, p.2 >> 4)
}
fn mentions(d: &Bytes, text: &str) -> bool {
    d.windows(text.len()).any(|w| w == text.as_bytes())
}

/// Follows a thrown eye of ender to a stronghold, and through its portal into the End.
#[test]
fn to_the_end_through_a_stronghold() {
    let mut frames: Vec<(BlockPos, bool)> = vec![];
    let mut target = (0, 0, 0);
    let set = |c: &mut gourd_server::config::Config| (c.world_type, c.seed) = ("normal".into(), "12345".into());
    let s = TestServer::with(set, |s| {
        target = s.generator.locate(Dim::Overworld, "#eye_of_ender_located", (-1700, 0, 1900), 100).unwrap();
        let (x, z) = chunk(target);
        for at in (-7..=7).flat_map(|dx| (-7..=7).map(move |dz| (x + dx, z + dz))) {
            // most chunks around it have nothing of it
            if !s.generator.structures(Dim::Overworld, at).iter().any(|s| s.names[0] == "stronghold") {
                continue;
            }
            let c = s.generator.generate(Dim::Overworld, at);
            let places = (0..256).flat_map(|i| (-64..80).map(move |y| (at.0 * 16 + (i & 15), y, at.1 * 16 + (i >> 4))));
            let found = places.map(|p| (p, c.get(p.0, p.1, p.2))).filter(|(_, s)| block_of(*s).id == block::END_PORTAL_FRAME);
            frames.extend(found.map(|(p, s)| (p, prop_on(s, "eye"))));
        }
    });
    assert_eq!(frames.len(), 12);

    let mut b = Bot::join(s.addr, "Seeker").unwrap();
    b.command(&format!("tp {} 200 {}", target.0 + 300, target.2 - 400));
    b.wait(s2c::PLAYER_POSITION).unwrap();
    b.creative_set(36, ItemStack::new(item::ENDER_EYE, 1));
    b.use_item();
    let eye = b
        .wait_for(|id, d| {
            let mut r = Reader::new(d);
            let e = (id == s2c::ADD_ENTITY).then(|| r.varint().unwrap())?;
            (0..2).for_each(|_| _ = r.i64().unwrap());
            (r.varint().unwrap() == entity::EYE_OF_ENDER as i32).then_some(e)
        })
        .unwrap();
    let (mut dx, mut dz) = (0.0, 0.0);
    while f64::hypot(dx, dz) < 1.0 {
        let step = b.wait_for(|id, d| {
            let mut r = Reader::new(d);
            (id == s2c::MOVE_ENTITY_POS && r.varint().unwrap() == eye).then(|| {
                r.varint().unwrap(); // flags
                [0; 3].map(|_| r.i16().unwrap() as f64 / 4096.0)
            })
        });
        let [x, _, z] = step.unwrap();
        (dx, dz) = (dx + x, dz + z);
    }
    let along = (dx * -300.0 + dz * 400.0) / (f64::hypot(dx, dz) * 500.0);
    assert!(along > 0.99, "flies to {dx} {dz}");

    let middle = |f: fn(BlockPos) -> i32| frames.iter().map(|p| f(p.0)).sum::<i32>() as f64 / 12.0 + 0.5;
    let (x, y, z) = (middle(|p| p.0), frames[0].0.1 as f64, middle(|p| p.2));
    let mut wanted: BTreeSet<_> = frames.iter().map(|p| chunk(p.0)).collect();
    b.log.clear();
    b.command(&format!("tp {x} {} {z}", y + 1.5));
    while !wanted.is_empty() {
        let d = b.wait(s2c::LEVEL_CHUNK_WITH_LIGHT).unwrap();
        let mut r = Reader::new(&d);
        wanted.remove(&(r.i32().unwrap(), r.i32().unwrap()));
    }
    // being here is an advancement
    if !b.log.iter().any(|(id, d)| *id == s2c::UPDATE_ADVANCEMENTS && mentions(d, "story/follow_ender_eye")) {
        b.wait_for(|id, d| (id == s2c::UPDATE_ADVANCEMENTS && mentions(d, "story/follow_ender_eye")).then_some(())).unwrap();
    }
    for (p, _) in frames.iter().filter(|p| !p.1) {
        b.creative_set(36, ItemStack::new(item::ENDER_EYE, 1));
        b.click_at(*p, 1, [0.5, 0.8, 0.5]);
    }
    b.move_to([x, y + 0.5, z], false);
    let d = b.wait(s2c::RESPAWN).unwrap();
    assert!(mentions(&d, "the_end"));
}

/// Spawners, trial spawners and vaults do what the structures around them say.
#[test]
fn devices_of_structures() {
    const W: Dim = Dim::Overworld;
    let mut c = TestServer::config();
    (c.world_type, c.seed, c.gamemode) = ("normal".into(), "12345".into(), "survival".into());
    let mut s = Server::start(c).unwrap();
    // a mineshaft and trial chambers
    let chunks: Vec<_> = (-5..=5).flat_map(|x| (9..=19).map(move |z| (x, z))).map(|p| s.generator.generate(W, p)).collect();
    let get = |p: BlockPos| chunks.iter().find(|c| c.pos == chunk(p)).map_or(1, |c| c.get(p.0, p.1, p.2));
    let mut all: Vec<_> = chunks.iter().flat_map(|c| &c.block_entities).map(|(p, b)| (*p, b.kind, format!("{:?}", b.nbt))).collect();
    all.sort();
    // a device of a kind, and room for a player in front of it
    let find = |kind: u16, about: &str| {
        let fits = |p: BlockPos| {
            let sides = [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().filter(|(x, z)| get((p.0 + x, p.1, p.2 + z)) == 0);
            sides
                .flat_map(|(x, z)| (0..3).map(move |down| (p.0 + 2 * x, p.1 - down, p.2 + 2 * z)))
                .find(|&(x, y, z)| (y..=p.1.max(y + 1)).all(|y| get((x, y, z)) == 0) && get((x, y - 1, z)) != 0)
        };
        let good = all.iter().filter(|b| b.1 == kind && b.2.contains(about)).find_map(|b| Some((b.0, fits(b.0)?)));
        good.unwrap_or_else(|| panic!("no {about}"))
    };
    let addr = s.addr;
    let t = std::thread::spawn(move || Bot::join(addr, "Raider").unwrap());
    while !t.is_finished() {
        s.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut b = t.join().unwrap();
    let me = b.entity_id;
    fn until(s: &mut Server, b: &mut Bot, what: &str, mut done: impl FnMut(&Server) -> bool) {
        for _ in 0..4000 {
            if done(s) {
                return;
            }
            s.tick();
            b.idle(1).unwrap();
        }
        panic!("{what}");
    }
    let go = |s: &mut Server, b: &mut Bot, (x, y, z): BlockPos| {
        b.command(&format!("tp {x} {y} {z}"));
        until(s, b, "on the way", |s| s.block(W, (x, y - 1, z)) != 0 && s.players[&me].body.block_pos() == (x, y, z));
    };
    let mobs = |s: &Server, kind: u16| s.world(W).entities.values().any(|e| e.body.kind == kind);

    let (p, at) = find(block_entity::VAULT, "chests/trial_chambers/reward\"");
    go(&mut s, &mut b, at);
    until(&mut s, &mut b, "vault wakes up", |s| prop(s.block(W, p), "vault_state") == Some("active"));
    s.set_slot(me, 36, ItemStack::new(item::TRIAL_KEY, 1));
    b.click_block(p, 2);
    until(&mut s, &mut b, "vault opens", |s| s.players[&me].inventory.slots[36].is_empty());
    until(&mut s, &mut b, "reward", |s| s.world(W).entities.values().any(|e| matches!(e.kind, Kind::Item(_))));

    let (p, at) = find(block_entity::TRIAL_SPAWNER, "melee/spider/normal");
    go(&mut s, &mut b, at);
    until(&mut s, &mut b, "trial", |s| prop(s.block(W, p), "trial_spawner_state") == Some("active"));
    until(&mut s, &mut b, "spider", |s| mobs(s, entity::SPIDER));

    let spawner = all.iter().find(|b| b.1 == block_entity::MOB_SPAWNER && b.2.contains("cave_spider")).unwrap().0;
    b.command("gamemode creative");
    b.command(&format!("tp {} {} {}", spawner.0, spawner.1 + 3, spawner.2));
    until(&mut s, &mut b, "cave spider", |s| mobs(s, entity::CAVE_SPIDER));
}
