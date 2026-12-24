use bytes::Bytes;
use gourd_bot::{Bot, TestServer};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{block, block_of, entity, item, prop_on};
use gourd_protocol::{ItemStack, Reader};
use gourd_world::{BlockPos, Dim};
use std::collections::BTreeSet;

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
