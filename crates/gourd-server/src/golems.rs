//! Golems built from blocks with a pumpkin on top.
use crate::blocks::shape::facing;
use crate::server::Server;
use gourd_data::{block, block_in_tag, block_of, entity, info, metadata as md, parse_state};
use gourd_world::{BlockPos, Dim};

/// The blocks below a head that make a golem, and which. It will stand in the last one.
fn body(s: &Server, dim: Dim, (x, y, z): BlockPos) -> Option<(Vec<BlockPos>, u16)> {
    let at = |p| info(s.block(dim, p)).block;
    let (chest, legs) = ((x, y - 1, z), (x, y - 2, z));
    let two = |b| at(chest) == b && at(legs) == b;
    if two(block::SNOW_BLOCK) {
        return Some((vec![chest, legs], entity::SNOW_GOLEM));
    }
    if two(block::IRON_BLOCK) {
        let empty = |p| crate::blocks::shape::is_air(s.block(dim, p));
        let arms = [(1, 0), (0, 1)].map(|(dx, dz)| [-1, 1].map(|i| (x + dx * i, y - 1, z + dz * i)));
        let fits = |(x, y, z): BlockPos| at((x, y, z)) == block::IRON_BLOCK && empty((x, y + 1, z)) && empty((x, y - 1, z));
        let [a, b] = arms.into_iter().find(|arms| arms.iter().all(|p| fits(*p)))?;
        return Some((vec![a, b, chest, legs], entity::IRON_GOLEM));
    }
    block_in_tag(s.block(dim, chest), "copper").then(|| (vec![chest], entity::COPPER_GOLEM))
}
/// Would a pumpkin here become a golem?
pub fn wants_head(s: &Server, dim: Dim, head: BlockPos) -> bool {
    body(s, dim, head).is_some()
}
/// A pumpkin with a face appeared: is there a body below it?
pub fn pumpkin_placed(s: &mut Server, dim: Dim, head: BlockPos) {
    let Some((mut blocks, kind)) = body(s, dim, head) else { return };
    let (below, look) = ((head.0, head.1 - 1, head.2), crate::blocks::FACE_NAMES[facing(s.block(dim, head))]);
    let copper = s.block(dim, below);
    // copper golems stand on what becomes their chest
    blocks.insert(if kind == entity::COPPER_GOLEM { blocks.len() } else { 0 }, head);
    for p in &blocks {
        let old = s.block(dim, *p);
        s.set_block(dim, *p, 0);
        s.level_event(dim, *p, 2001, old as i32, None);
    }
    let Some((x, y, z)) = blocks.last() else { return };
    if let Some(id) = crate::mobs::spawn_mob(s, dim, [*x as f64 + 0.5, *y as f64 + 0.05, *z as f64 + 0.5], kind) {
        match s.body_mut(id) {
            Some(b) if kind == entity::IRON_GOLEM => {
                b.nbt.set("PlayerCreated", true);
                b.meta.set(md::IRON_GOLEM_DATA_FLAGS_ID, |k| k.u8(1));
            }
            Some(b) if kind == entity::COPPER_GOLEM => crate::devices::golem::set_age(b, crate::devices::golem::age_of(copper)),
            _ => {}
        }
        crate::progress::summoned(s, id, 5.0);
    }
    if kind == entity::COPPER_GOLEM
        && let Some(chest) = parse_state(&format!("{}_chest[facing={look}]", block_of(copper).name.trim_end_matches("_block")))
    {
        s.set_block(dim, below, chest);
    }
}
