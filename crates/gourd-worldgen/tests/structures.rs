//! Facts about the structures of seed 12345, as the original game has them.
use gourd_data::{block, block_of, state};
use gourd_protocol::Nbt;
use gourd_world::{Chunk, ChunkPos, Dim, Generator};
use gourd_worldgen::NormalGenerator;
use std::sync::LazyLock;

static WORLD: LazyLock<NormalGenerator> = LazyLock::new(|| NormalGenerator::new(12345));

fn area(g: &NormalGenerator, dim: Dim, (x, z): ChunkPos, reach: i32) -> Vec<Chunk> {
    (-reach..=reach).flat_map(|dx| (-reach..=reach).map(move |dz| (x + dx, z + dz))).map(|p| g.generate(dim, p)).collect()
}
fn blocks(c: &Chunk) -> impl Iterator<Item = u16> {
    c.sections.iter().flat_map(|s| (0..4096).map(|i| s.states.get(i)))
}
fn count(list: &[Chunk], block: u16) -> usize {
    list.iter().flat_map(blocks).filter(|s| block_of(*s).id == block).count()
}
fn loot(list: &[Chunk], table: &str) -> usize {
    list.iter().flat_map(|c| c.block_entities.values()).filter(|b| b.nbt.str("LootTable") == Some(table)).count()
}
fn mobs(list: &[Chunk], kind: &str) -> usize {
    list.iter().flat_map(|c| &c.entities).filter(|n| n.str("id") == Some(&format!("minecraft:{kind}"))).count()
}

#[test]
fn places() {
    // name, where to look from, where it is (in chunks)
    for (dim, name, from, at) in [
        (Dim::Overworld, "village_plains", (0, -40), (-9, -52)),
        (Dim::Overworld, "#village", (80, 70), (91, 75)),
        (Dim::Overworld, "pillager_outpost", (17, -58), (17, -60)),
        (Dim::Overworld, "jungle_pyramid", (-90, 0), (-95, 2)),
        (Dim::Overworld, "minecraft:desert_pyramid", (-220, -310), (-224, -313)),
        (Dim::Overworld, "swamp_hut", (-120, -100), (-126, -106)),
        (Dim::Overworld, "mansion", (280, 440), (291, 441)),
        (Dim::Overworld, "monument", (100, -80), (110, -85)),
        (Dim::Overworld, "ancient_city", (0, 0), (11, -11)),
        (Dim::Overworld, "trial_chambers", (0, 13), (0, 14)),
        (Dim::Overworld, "igloo", (40, 40), (36, 41)),
        (Dim::Overworld, "buried_treasure", (47, 26), (47, 25)),
        (Dim::Overworld, "stronghold", (0, 0), (-35, -103)),
        (Dim::Overworld, "stronghold", (200, 250), (182, 310)),
        (Dim::Nether, "fortress", (-40, 0), (-42, 1)),
        (Dim::Nether, "bastion_remnant", (-20, 8), (-21, 8)),
        (Dim::End, "end_city", (60, 20), (62, 24)),
    ] {
        let found = WORLD.locate(dim, name, (from.0 * 16, 0, from.1 * 16), 100).map(|p| (p.0 >> 4, p.2 >> 4));
        assert_eq!(found, Some(at), "{name}");
    }
    assert_eq!(WORLD.locate(Dim::Overworld, "end_city", (0, 0, 0), 100), None);
    // maps that must not lead to the same place twice
    let next = WORLD.locate_except(Dim::Overworld, "ancient_city", (0, 0, 0), 100, &|p| p == (11 * 16, 0, -11 * 16));
    assert!(next.is_some_and(|p| p != (11 * 16, 0, -11 * 16)));
}

#[test]
fn village() {
    let v = area(&WORLD, Dim::Overworld, (-9, -52), 3);
    assert!(mobs(&v, "villager") > 3 && count(&v, block::BELL) > 0, "{} {}", mobs(&v, "villager"), count(&v, block::BELL));
    let one = v.iter().find(|c| c.pos == (-9, -52)).unwrap();
    assert!(one.structures.is_empty() && WORLD.structures(Dim::Overworld, one.pos).iter().any(|s| s.names[0] == "village_plains"));
}

#[test]
fn inventory_of_buildings() {
    let fortress = area(&WORLD, Dim::Nether, (-42, 1), 3);
    assert!(count(&fortress, block::NETHER_BRICKS) > 1000);
    let areas = WORLD.structures(Dim::Nether, (-42, 1));
    let s = areas.iter().find(|s| s.names[0] == "fortress").unwrap();
    let own = s.spawns("monster", s.pieces[0][0], state::AIR).unwrap();
    assert!(own.iter().any(|m| m.kind == gourd_data::entity::WITHER_SKELETON) && s.spawns("creature", s.pieces[0][0], state::AIR).is_none());

    let temple = area(&WORLD, Dim::Overworld, (-224, -313), 1);
    assert_eq!((loot(&temple, "minecraft:chests/desert_pyramid"), count(&temple, block::TNT)), (4, 9));
    let suspicious = loot(&temple, "minecraft:archaeology/desert_pyramid");
    assert!((6..=8).contains(&suspicious), "{suspicious}");

    let hut = area(&WORLD, Dim::Overworld, (-126, -106), 1);
    assert_eq!((mobs(&hut, "witch"), mobs(&hut, "cat")), (1, 1));

    let monument = area(&WORLD, Dim::Overworld, (110, -85), 3);
    assert_eq!((mobs(&monument, "elder_guardian"), count(&monument, block::GOLD_BLOCK)), (3, 8));

    let city = area(&WORLD, Dim::End, (62, 24), 2);
    assert!(count(&city, block::PURPUR_BLOCK) > 100 && mobs(&city, "shulker") > 0);
}

#[test]
fn strongholds_have_a_portal() {
    let s = area(&WORLD, Dim::Overworld, (-105, 124), 7);
    assert_eq!(count(&s, block::END_PORTAL_FRAME), 12);
    assert!(loot(&s, "minecraft:chests/stronghold_corridor") > 0);
    assert_eq!(
        s.iter()
            .flat_map(|c| c.block_entities.values())
            .filter(|b| b.nbt.get("SpawnData").map(|d| format!("{d:?}")).is_some_and(|d| d.contains("silverfish")))
            .count(),
        1
    );
}

/// Whichever chunk of a building comes first, it looks the same.
#[test]
fn order_does_not_matter() {
    let sorted = |c: &Chunk| {
        let mut e: Vec<_> = c.block_entities.iter().map(|(p, b)| (*p, format!("{:?}", b.nbt))).collect();
        e.sort();
        let mobs: Vec<Nbt> = c.entities.clone();
        (blocks(c).collect::<Vec<_>>(), e, format!("{mobs:?}"))
    };
    for (dim, at) in [(Dim::Overworld, (-9, -52)), (Dim::Overworld, (-224, -313)), (Dim::Nether, (-21, 8)), (Dim::Overworld, (1, 0))] {
        let other = NormalGenerator::new(12345);
        let mut there: Vec<ChunkPos> = (-1..=1).flat_map(|x| (-1..=1).map(move |z| (at.0 + x, at.1 + z))).collect();
        there.reverse();
        let mut again: Vec<Chunk> = there.iter().map(|p| other.generate(dim, *p)).collect();
        again.reverse();
        for (a, b) in area(&WORLD, dim, at, 1).iter().zip(&again) {
            assert!(sorted(a) == sorted(b), "{:?} {:?} differs", dim, a.pos);
        }
    }
}
