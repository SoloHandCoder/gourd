//! Golems built from blocks with a pumpkin on top.
use crate::blocks::shape::facing;
use crate::server::Server;
use gourd_data::{block, block_in_tag, block_of, entity, info, parse_state};
use gourd_world::{BlockPos, Dim};

/// A pumpkin with a face appeared: is there a body below it?
pub fn pumpkin_placed(s: &mut Server, dim: Dim, head: BlockPos) {
    let (x, y, z) = head;
    let at = |s: &Server, p| info(s.block(dim, p)).block;
    let below = s.block(dim, (x, y - 1, z));
    let two = |s: &Server, b| at(s, (x, y - 1, z)) == b && at(s, (x, y - 2, z)) == b;
    if two(s, block::SNOW_BLOCK) {
        build(s, dim, &[head, (x, y - 1, z), (x, y - 2, z)], entity::SNOW_GOLEM);
    } else if two(s, block::IRON_BLOCK) {
        let empty = |s: &Server, p| crate::blocks::shape::is_air(s.block(dim, p));
        let arms = [(1, 0), (0, 1)].map(|(dx, dz)| [-1, 1].map(|i| (x + dx * i, y - 1, z + dz * i)));
        let fits = |s: &Server, (x, y, z): BlockPos| at(s, (x, y, z)) == block::IRON_BLOCK && empty(s, (x, y + 1, z)) && empty(s, (x, y - 1, z));
        if let Some([a, b]) = arms.into_iter().find(|arms| arms.iter().all(|p| fits(s, *p))) {
            build(s, dim, &[head, a, b, (x, y - 1, z), (x, y - 2, z)], entity::IRON_GOLEM);
        }
    } else if block_in_tag(below, "copper") {
        let chest = block_of(below).name.trim_end_matches("_block").to_owned();
        let look = crate::blocks::FACE_NAMES[facing(s.block(dim, head))];
        build(s, dim, &[(x, y - 1, z), head], entity::COPPER_GOLEM);
        if let Some(chest) = parse_state(&format!("{chest}_chest[facing={look}]")) {
            s.set_block(dim, (x, y - 1, z), chest);
        }
    }
}
/// Turns blocks into a golem that stands in the last of them.
fn build(s: &mut Server, dim: Dim, blocks: &[BlockPos], kind: u16) {
    for p in blocks {
        let old = s.block(dim, *p);
        s.set_block(dim, *p, 0);
        s.level_event(dim, *p, 2001, old as i32, None);
    }
    let Some((x, y, z)) = blocks.last() else { return };
    if let Some(id) = crate::mobs::spawn_mob(s, dim, [*x as f64 + 0.5, *y as f64 + 0.05, *z as f64 + 0.5], kind) {
        crate::progress::summoned(s, id, 5.0);
    }
}
