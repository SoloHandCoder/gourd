//! A* over the block grid for things that walk.
use crate::world::World;
use gourd_data::fast::HashMap;
use gourd_data::{State, block_in_tag, block_of, flag, info, shape};
use gourd_world::{BlockPos, Chunk, ChunkPos};
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::LazyLock;

/// What a block means to someone walking through or on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Open,
    /// Can be walked through but has a floor: slabs, carpets, snow layers.
    Low,
    Solid,
    /// Fences and walls, higher than anyone jumps.
    Tall,
    /// Closed door that villagers open.
    Door,
    Water,
    Lava,
    /// Passable but hurts: fire, berry bushes.
    Danger,
    /// Solid but hurts to stand on or next to: cactus, magma, campfires.
    Hot,
}

static SPACES: LazyLock<Vec<Space>> = LazyLock::new(|| {
    (0..gourd_data::state_count() as State)
        .map(|s| {
            let i = info(s);
            let top = shape(i.collision).iter().map(|b| b.max[1]).fold(0.0, f64::max);
            match block_of(s).name {
                "cactus" | "magma_block" | "campfire" | "soul_campfire" => return Space::Hot,
                "sweet_berry_bush" | "powder_snow" | "wither_rose" | "cobweb" => return Space::Danger,
                _ if block_in_tag(s, "fire") => return Space::Danger,
                _ if block_in_tag(s, "mob_interactable_doors") && gourd_data::prop(s, "open") == Some("false") => return Space::Door,
                _ if block_in_tag(s, "doors") && gourd_data::prop(s, "open") == Some("true") => return Space::Open,
                _ => {}
            }
            match i.fluid_kind() {
                1 if !i.is(flag::FULL_COLLISION) && top == 0.0 => Space::Water,
                2 => Space::Lava,
                _ if top == 0.0 => Space::Open,
                _ if top > 1.0 => Space::Tall,
                _ if top <= 0.5 => Space::Low,
                _ => Space::Solid,
            }
        })
        .collect()
});
pub fn space(s: State) -> Space {
    SPACES[s as usize]
}

/// Reads blocks, remembering the last chunk.
pub struct View<'a> {
    world: &'a World,
    last: Cell<Option<(ChunkPos, Option<&'a Chunk>)>>,
}
impl<'a> View<'a> {
    pub fn new(world: &'a World) -> Self {
        Self { world, last: Cell::new(None) }
    }
    pub fn state(&self, (x, y, z): BlockPos) -> State {
        let c = (x >> 4, z >> 4);
        let chunk = match self.last.get() {
            Some((p, chunk)) if p == c => chunk,
            _ => {
                let chunk = self.world.chunks.get(&c);
                self.last.set(Some((c, chunk)));
                chunk
            }
        };
        // never walk into unloaded land
        chunk.map_or(gourd_data::state::BEDROCK, |c| c.get(x, y, z))
    }
    pub fn space(&self, p: BlockPos) -> Space {
        space(self.state(p))
    }
}

/// Who is walking.
#[derive(Clone, Copy, Debug)]
pub struct Walker {
    /// Blocks it occupies.
    pub width: i32,
    pub height: i32,
    /// How far it dares to drop.
    pub drop: i32,
    pub swims: bool,
    pub doors: bool,
    /// Lava is home (striders, magma cubes) or at least harmless.
    pub lava: bool,
}

/// Cost of standing at `p`, `None` if impossible. `p` is the corner with the lowest coordinates.
fn stand(v: &View, w: &Walker, p: BlockPos) -> Option<f64> {
    let (mut cost, mut floor) = (1.0f64, false);
    for x in p.0..p.0 + w.width {
        for z in p.2..p.2 + w.width {
            for y in p.1..p.1 + w.height {
                match v.space((x, y, z)) {
                    Space::Open => {}
                    Space::Low if y == p.1 => floor = true,
                    Space::Low | Space::Solid | Space::Tall | Space::Hot => return None,
                    Space::Door if !w.doors => return None,
                    Space::Door => {}
                    Space::Water => {
                        floor = true;
                        cost = cost.max(if w.swims { 1.0 } else { 9.0 });
                    }
                    Space::Lava if !w.lava => return None,
                    Space::Lava => floor = true,
                    Space::Danger => cost = cost.max(17.0),
                }
            }
            match v.space((x, p.1 - 1, z)) {
                Space::Solid | Space::Tall | Space::Low | Space::Door => floor = true,
                Space::Hot if w.lava => floor = true,
                Space::Hot => {
                    floor = true;
                    cost = cost.max(17.0);
                }
                Space::Water if w.swims => floor = true,
                _ => {}
            }
        }
    }
    floor.then_some(cost)
}
/// Can the body be at `p` at all, floor or not?
fn free(v: &View, w: &Walker, p: BlockPos) -> bool {
    (p.0..p.0 + w.width).all(|x| {
        (p.2..p.2 + w.width).all(|z| {
            (p.1..p.1 + w.height).all(|y| match v.space((x, y, z)) {
                Space::Open | Space::Water | Space::Danger => true,
                Space::Low => y == p.1,
                Space::Lava => w.lava,
                Space::Door => w.doors,
                _ => false,
            })
        })
    })
}
/// Where someone at `from` ends up when walking to the column of `to`: up a step, level, or down.
fn step(v: &View, w: &Walker, from: BlockPos, to: BlockPos) -> Option<(BlockPos, f64)> {
    if let Some(c) = stand(v, w, to) {
        return Some((to, c));
    }
    if free(v, w, to) {
        for d in 1..=w.drop {
            let p = (to.0, to.1 - d, to.2);
            if let Some(c) = stand(v, w, p) {
                return Some((p, c + d as f64 * 0.5));
            }
            if !free(v, w, p) {
                break;
            }
        }
        return None;
    }
    // a jump needs head room here and a floor that is not a fence
    let up = (to.0, to.1 + 1, to.2);
    let fence = (to.0..to.0 + w.width).any(|x| (to.2..to.2 + w.width).any(|z| v.space((x, to.1, z)) == Space::Tall));
    let c = stand(v, w, up)?;
    (!fence && free(v, w, (from.0, from.1 + 1, from.2))).then_some((up, c + 0.5))
}

fn estimate(a: BlockPos, b: BlockPos) -> f64 {
    let (x, y, z) = ((a.0 - b.0).abs() as f64, (a.1 - b.1).abs() as f64, (a.2 - b.2).abs() as f64);
    x.max(z) + 0.4142 * x.min(z) + y * 0.5
}

const DIRS: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];

/// Path from `from` (exclusive) to `to`, or to the closest place that can be reached.
/// Stops within `near` blocks. `budget` is the number of nodes that may be visited, and is reduced by the work done.
pub fn find(v: &View, w: &Walker, from: BlockPos, to: BlockPos, near: f64, budget: &mut usize) -> Vec<BlockPos> {
    let mut start = from;
    // falling or standing on the edge of a block
    while stand(v, w, start).is_none() && from.1 - start.1 < 4 && free(v, w, (start.0, start.1 - 1, start.2)) {
        start.1 -= 1;
    }
    let mut open = BinaryHeap::new();
    // position -> (cost so far, came from)
    let mut seen: HashMap<BlockPos, (f64, BlockPos)> = HashMap::default();
    let key = |f: f64| Reverse((f * 1024.0) as u64);
    open.push((key(estimate(start, to)), start));
    seen.insert(start, (0.0, start));
    let mut best = (estimate(start, to), start);
    let mut left = (*budget).min(400);
    while let Some((_, p)) = open.pop() {
        if left == 0 {
            break;
        }
        left -= 1;
        *budget -= 1;
        let h = estimate(p, to);
        if h < best.0 {
            best = (h, p);
        }
        if h <= near {
            break;
        }
        let g = seen[&p].0;
        let mut side = [false; 4];
        for (i, (dx, dz)) in DIRS.into_iter().enumerate() {
            let to_col = (p.0 + dx, p.1, p.2 + dz);
            if i >= 4 {
                // no cutting corners
                let (a, b) = (if dx > 0 { 0 } else { 1 }, if dz > 0 { 2 } else { 3 });
                if !side[a] || !side[b] {
                    continue;
                }
            }
            let Some((n, cost)) = step(v, w, p, to_col) else { continue };
            if i < 4 {
                side[i] = n.1 <= p.1;
            } else if n.1 != p.1 {
                continue;
            }
            let g = g + cost * if i < 4 { 1.0 } else { std::f64::consts::SQRT_2 };
            if seen.get(&n).is_none_or(|s| g < s.0) {
                seen.insert(n, (g, p));
                open.push((key(g + estimate(n, to)), n));
            }
        }
    }
    let mut out = vec![];
    let mut p = best.1;
    while p != start {
        out.push(p);
        p = seen[&p].1;
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::state;
    use gourd_world::{Dim, Flat, Generator};

    const COW: Walker = Walker { width: 1, height: 2, drop: 3, swims: false, doors: false, lava: false };

    fn world() -> World {
        let mut w = World::new(Dim::Overworld);
        for x in -2..2 {
            for z in -2..2 {
                w.chunks.insert((x, z), Flat.generate(Dim::Overworld, (x, z)));
            }
        }
        w
    }
    fn path(w: &World, walker: Walker, to: BlockPos) -> Vec<BlockPos> {
        find(&View::new(w), &walker, (0, -60, 0), to, 0.5, &mut 5000)
    }

    #[test]
    fn walks_around_walls_and_up_steps() {
        let mut w = world();
        assert_eq!(path(&w, COW, (3, -60, 0)), [(1, -60, 0), (2, -60, 0), (3, -60, 0)]);
        // a fence with a gap at z = 4
        (-8..=8).filter(|z| *z != 4).for_each(|z| _ = w.set_raw((2, -60, z), state::OAK_FENCE));
        let p = path(&w, COW, (4, -60, 0));
        assert!(p.contains(&(2, -60, 4)) && p.last() == Some(&(4, -60, 0)), "{p:?}");
        // a stone step in the fence is the shorter way
        w.set_raw((2, -60, 0), state::STONE);
        assert!(path(&w, COW, (4, -60, 0)).contains(&(2, -59, 0)));
    }
    #[test]
    fn avoids_danger_and_cliffs() {
        let mut w = world();
        (-1..=1).for_each(|z| _ = w.set_raw((2, -60, z), state::FIRE));
        let p = path(&w, COW, (4, -60, 0));
        assert!(p.last() == Some(&(4, -60, 0)) && !p.iter().any(|p| p.0 == 2 && p.2.abs() < 2), "{p:?}");
        // on top of a pillar there is no way down
        (-60..-50).for_each(|y| _ = w.set_raw((0, y, 0), state::STONE));
        assert!(find(&View::new(&w), &COW, (0, -50, 0), (5, -60, 0), 0.5, &mut 5000).is_empty());
    }
    #[test]
    fn doors_and_wide_bodies() {
        let mut w = world();
        (-8..=8).filter(|z| *z != 0).for_each(|z| _ = (w.set_raw((2, -60, z), state::BRICKS), w.set_raw((2, -59, z), state::BRICKS)));
        w.set_raw((2, -60, 0), state::OAK_DOOR);
        w.set_raw((2, -59, 0), gourd_data::with(state::OAK_DOOR, "half", "upper"));
        let end = (4, -60, 0);
        assert_eq!(path(&w, Walker { doors: true, ..COW }, end).len(), 4);
        assert!(path(&w, COW, end).len() > 10);
        (0..2).for_each(|y| _ = w.set_raw((2, -60 + y, 0), 0));
        assert!(path(&w, Walker { width: 2, ..COW }, end).len() > 10);
    }
}
