//! Desert and jungle temples and swamp huts.
use crate::data::state_named;
use crate::kit::{Frame, Pen, oriented, resident};
use crate::region::{Dir, HORIZONTAL, Height, step};
use crate::rng::Rng;
use crate::sketch::Sketch;
use crate::structure::{Context, Part, Piece, Plan, Site};
use crate::template::{Bounds, Place};
use gourd_data::{State, block_entity, state, with};
use gourd_protocol::compound;
use gourd_world::chunk::BlockEntity;
use gourd_world::{BlockPos, ChunkPos};
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq)]
pub enum Temple {
    Desert,
    Jungle,
    Hut,
}

impl Plan for Temple {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (kind, size) = match self {
            Temple::Desert => ("tedp", [21, 15, 21]),
            Temple::Jungle => ("tejp", [12, 10, 15]),
            Temple::Hut => ("tesh", [7, 7, 9]),
        };
        let (at, (mx, mz)) = ((c.chunk.0 * 16, 64, c.chunk.1 * 16), c.middle());
        if !c.fits((mx, c.surface(mx, mz) - 1, mz)) {
            return None;
        }
        if *self != Temple::Hut && c.lowest(at.0, at.2, [size[0], size[2]]) < c.t.heights.sea {
            return None;
        }
        let facing = HORIZONTAL[r.int(4) as usize];
        let b = oriented((0, 0, 0), [0; 3], size, facing);
        let bounds = b.shift((at.0 - b.min[0], at.1, at.2 - b.min[2]));
        Some(vec![Piece { kind, bounds, part: Box::new(Drawn { temple: *self, home: c.chunk, bounds, facing, height: OnceLock::new() }) }])
    }
}

struct Drawn {
    temple: Temple,
    home: ChunkPos,
    bounds: Bounds,
    facing: Dir,
    height: OnceLock<i32>,
}

impl Drawn {
    /// The desert temple stands on the lowest ground or sinks into it, the others on the average.
    fn find_height(&self, w: &Site) -> i32 {
        let (s, b) = (Sketch::new(w.t), self.bounds);
        let ground = (b.min[0]..=b.max[0]).flat_map(|x| (b.min[2]..=b.max[2]).map(move |z| (x, z)));
        let ground = ground.map(|(x, z)| s.height(Height::MotionNoLeaves, x, z));
        if self.temple == Temple::Desert {
            ground.min().unwrap_or(64) - w.random_of(self.home).int(3)
        } else {
            ground.sum::<i32>() / ((b.max[0] - b.min[0] + 1) * (b.max[2] - b.min[2] + 1))
        }
    }
}

impl Part for Drawn {
    fn build(&self, w: &mut Site, r: &mut Rng) {
        let y = *self.height.get_or_init(|| self.find_height(w));
        let bounds = self.bounds.shift((0, y - self.bounds.min[1], 0));
        let mut p = Pen::new(w, Frame::new(bounds, self.facing));
        match self.temple {
            Temple::Desert => {
                r.int(3);
                pyramid(&mut p, r);
                cellar(&mut p);
            }
            Temple::Jungle => overgrown_temple(&mut p, r),
            Temple::Hut => hut(&mut p),
        }
    }
}

fn facing(s: State, d: &str) -> State {
    with(s, "facing", d)
}

/// The same box on the other side of the desert temple.
fn mirrored(b: [i32; 6]) -> [i32; 6] {
    [20 - b[3], b[1], b[2], 20 - b[0], b[4], b[5]]
}

fn pyramid(p: &mut Pen, r: &mut Rng) {
    const STONE: State = state::SANDSTONE;
    const CUT: State = state::CUT_SANDSTONE;
    const SIGN: State = state::CHISELED_SANDSTONE;
    const ORANGE: State = state::ORANGE_TERRACOTTA;
    const AIR: State = state::AIR;
    let stairs = |d: &str| facing(state::SANDSTONE_STAIRS, d);
    let both = |p: &mut Pen, b: [i32; 6], s: State| {
        p.fill(b, s);
        p.fill(mirrored(b), s);
    };
    let dot = |x: i32, y: i32, z: i32| [x, y, z, x, y, z];
    p.fill([0, -4, 0, 20, 0, 20], STONE);
    for i in 1..=9 {
        p.fill([i, i, i, 20 - i, i, 20 - i], STONE);
        p.fill([i + 1, i, i + 1, 19 - i, i, 19 - i], AIR);
    }
    for i in 0..441 {
        p.pillar(i / 21, -5, i % 21, STONE);
    }
    // towers
    for b in [[0, 0, 0, 4, 9, 4], [16, 0, 0, 20, 9, 4]] {
        p.hollow(b, STONE, AIR);
        let x = b[0];
        p.fill([x + 1, 10, 1, x + 3, 10, 3], STONE);
        for (dx, z, d) in [(2, 0, "north"), (2, 4, "south"), (0, 2, "east"), (4, 2, "west")] {
            p.put(x + dx, 10, z, stairs(d));
        }
    }
    // entrance
    p.hollow([8, 0, 0, 12, 4, 4], STONE, AIR);
    p.fill([9, 1, 0, 11, 3, 4], AIR);
    p.fill([9, 1, 1, 11, 3, 1], CUT);
    p.fill([10, 1, 1, 10, 2, 1], AIR);
    for b in [[4, 1, 1, 8, 3, 3], [12, 1, 1, 16, 3, 3]] {
        p.hollow(b, STONE, AIR);
        p.fill([b[0], 1, 2, b[3], 2, 2], AIR);
    }
    p.fill([5, 4, 5, 15, 4, 15], STONE);
    p.fill([9, 4, 9, 11, 4, 11], AIR);
    for (b, s) in [
        ([8, 1, 8, 8, 3, 8], CUT),
        ([8, 1, 12, 8, 3, 12], CUT),
        ([1, 1, 5, 4, 4, 11], STONE),
        ([6, 7, 9, 6, 7, 11], STONE),
        ([5, 5, 9, 5, 7, 11], CUT),
        ([5, 5, 10, 5, 6, 10], AIR),
        (dot(6, 6, 10), AIR),
        ([2, 4, 4, 2, 6, 4], AIR),
        (dot(2, 4, 5), stairs("north")),
        (dot(2, 3, 4), stairs("north")),
        ([1, 1, 3, 2, 2, 3], STONE),
        (dot(1, 1, 2), STONE),
        (dot(1, 2, 2), state::SANDSTONE_SLAB),
        ([4, 3, 5, 4, 3, 17], STONE),
    ] {
        both(p, b, s);
    }
    p.fill([3, 1, 5, 4, 2, 16], AIR);
    p.fill([15, 1, 5, 16, 2, 16], AIR);
    p.put(2, 1, 2, stairs("west"));
    p.put(18, 1, 2, stairs("east"));
    for z in (5..=17).step_by(2) {
        both(p, dot(4, 1, z), CUT);
        both(p, dot(4, 2, z), SIGN);
    }
    // the sun on the floor
    const SUN: [(i32, i32); 6] = [(10, 7), (10, 8), (9, 9), (8, 10), (7, 10), (9, 11)];
    for (x, z) in SUN {
        both(p, dot(x, 0, z), ORANGE);
    }
    p.fill([10, 0, 12, 10, 0, 13], ORANGE);
    p.put(10, 0, 10, state::BLUE_TERRACOTTA);
    // signs on the outside of the towers, from below
    for (y, row) in ["cOc", "cOc", "OHO", "cOc", "OHO", "OOO", "ccc"].iter().enumerate() {
        for (i, c) in row.bytes().enumerate() {
            let s = [CUT, ORANGE, SIGN][match c {
                b'c' => 0,
                b'O' => 1,
                _ => 2,
            }];
            let (i, y) = (i as i32 + 1, y as i32 + 2);
            both(p, dot(0, y, i), s);
            both(p, dot(i, y, 0), s);
        }
    }
    p.fill([8, 4, 0, 12, 6, 0], CUT);
    both(p, dot(8, 6, 0), AIR);
    both(p, dot(9, 5, 0), ORANGE);
    p.put(10, 5, 0, SIGN);
    // treasure room with its trap
    for (y0, y1, s) in [(-14, -11, CUT), (-10, -10, SIGN), (-9, -9, CUT), (-8, -1, STONE)] {
        p.fill([8, y0, 8, 12, y1, 12], s);
    }
    p.fill([9, -11, 9, 11, -1, 11], AIR);
    p.put(10, -11, 10, state::STONE_PRESSURE_PLATE);
    p.fill([9, -13, 9, 11, -13, 11], state::TNT);
    for d in HORIZONTAL {
        let (x, _, z) = step((10, 0, 10), d, 2);
        p.fill([x, -11, z, x, -10, z], AIR);
        let (x, _, z) = step((10, 0, 10), d, 3);
        p.put(x, -10, z, SIGN);
        p.put(x, -11, z, CUT);
    }
    for d in HORIZONTAL {
        let (x, _, z) = step((10, 0, 10), d, 2);
        p.chest(x, -11, z, r, "chests/desert_pyramid");
    }
}

/// The buried room with things to brush out of the sand.
fn cellar(p: &mut Pen) {
    const CUT: State = state::CUT_SANDSTONE;
    const SIGN: State = state::CHISELED_SANDSTONE;
    const ORANGE: State = state::ORANGE_TERRACOTTA;
    let (stone, sand) = (state::SANDSTONE, state::SAND);
    let mut chance = p.w.t.region_random((p.w.clip.min[0] >> 4, p.w.clip.min[2] >> 4));
    for (x, y) in [(13, -1), (14, -2), (15, -3)] {
        p.put(x, y, 17, facing(state::SANDSTONE_STAIRS, "west"));
    }
    let [a, b] = if chance.bool() { [sand, stone] } else { [stone, sand] };
    let rubble =
        [(12..=16, 0, sand), (14..=14, -1, sand), (15..=15, -1, a), (16..=16, -1, b), (15..=15, -2, sand), (16..=16, -2, stone), (16..=16, -3, sand)];
    for (xs, y, s) in rubble {
        xs.for_each(|x| p.put(x, y, 17, s));
    }
    // the middle of the room is at 16, -4, 13
    for (y, s) in [(-3, CUT), (-2, SIGN), (-1, CUT)] {
        p.fill_solid([13, y, 10, 13, y, 15], s);
        p.fill_solid([19, y, 10, 19, y, 15], s);
        p.fill_solid([13, y, 10, 19, y, 11], s);
        p.fill_solid([13, y, 16, 19, y, 16], s);
    }
    for x in 14..=18 {
        for z in 11..=15 {
            let s = if chance.float() < 0.33 { stone } else { sand };
            p.put(x, 0, z, s);
        }
    }
    p.put(16, -4, 13, state::BLUE_TERRACOTTA);
    for (x, z) in [(17, 12), (17, 14), (15, 12), (15, 14), (18, 13), (14, 13), (16, 15), (16, 11), (19, 13), (13, 13), (16, 16), (16, 10)] {
        p.put(x, -4, z, ORANGE);
    }
    for (x, z) in [(20, 13), (12, 13), (16, 9)] {
        p.put(x, -3, z, CUT);
        p.put(x, -2, z, SIGN);
    }
    let seed = p.w.t.seed;
    let random = |q: BlockPos| Rng::legacy(seed).positional().at(q.0, q.1, q.2);
    let mut r = random(p.at(14, 0, 11));
    let (x, z) = (r.range(14, 18), r.range(11, 15));
    hide(p, (x, 0, z));
    let mut spots: Vec<[i32; 3]> = vec![];
    let doors = [(19, 13), (13, 13), (16, 16), (16, 10)].into_iter().flat_map(|(x, z)| [(x, -3, z), (x, -2, z)]);
    let room = (0..75).map(|i| (14 + i % 5, -3 + i / 25, 11 + i / 5 % 5));
    for (x, y, z) in room.chain(doors) {
        let q = p.at(x, y, z);
        spots.push([q.1, q.2, q.0]);
    }
    spots.sort_unstable();
    let b = p.f.bounds;
    let mid = [0, 1, 2].map(|a| b.min[a] + (b.max[a] - b.min[a] + 1) / 2);
    let mut r = random((mid[0], mid[1], mid[2]));
    r.shuffle(&mut spots);
    let count = 5 + r.int(3) as usize;
    for (i, [y, z, x]) in spots.into_iter().enumerate() {
        if i < count {
            hide_at(p.w, (x, y, z));
        } else {
            p.w.set((x, y, z), sand);
        }
    }
}

fn hide(p: &mut Pen, (x, y, z): BlockPos) {
    let q = p.at(x, y, z);
    hide_at(p.w, q);
}
fn hide_at(w: &mut Site, p: BlockPos) {
    if w.set(p, state::SUSPICIOUS_SAND) {
        let mut be = BlockEntity::new(block_entity::BRUSHABLE_BLOCK, 0);
        let packed = (p.0 as i64 & 0x3FFFFFF) << 38 | (p.2 as i64 & 0x3FFFFFF) << 12 | p.1 as i64 & 0xFFF;
        be.nbt = compound! { "LootTable" => "minecraft:archaeology/desert_pyramid", "LootTableSeed" => packed };
        w.set_entity(p, be);
    }
}

fn wall(p: &mut Pen, r: &mut Rng, boxes: &[[i32; 6]]) {
    for b in boxes {
        p.mix(*b, false, r, |r, _| if r.float() < 0.4 { state::COBBLESTONE } else { state::MOSSY_COBBLESTONE });
    }
}

fn overgrown_temple(p: &mut Pen, r: &mut Rng) {
    const MOSSY: State = state::MOSSY_COBBLESTONE;
    let on = |s: State, sides: &[(&str, &str)]| sides.iter().fold(s, |s, (k, v)| with(s, k, v));
    let stairs = |d: &str| facing(state::COBBLESTONE_STAIRS, d);
    let post = |x: i32, y0: i32, y1: i32, z: i32| [x, y0, z, x, y1, z];
    wall(
        p,
        r,
        &[
            [0, -4, 0, 11, 0, 14],
            [2, 1, 2, 9, 2, 2],
            [2, 1, 12, 9, 2, 12],
            [2, 1, 3, 2, 2, 11],
            [9, 1, 3, 9, 2, 11],
            [1, 3, 1, 10, 6, 1],
            [1, 3, 13, 10, 6, 13],
            [1, 3, 2, 1, 6, 12],
            [10, 3, 2, 10, 6, 12],
            [2, 3, 2, 9, 3, 12],
            [2, 6, 2, 9, 6, 12],
            [3, 7, 3, 8, 7, 11],
            [4, 8, 4, 7, 8, 10],
        ],
    );
    for b in [
        [3, 1, 3, 8, 2, 11],
        [4, 3, 6, 7, 3, 9],
        [2, 4, 2, 9, 5, 12],
        [4, 6, 5, 7, 6, 9],
        [5, 7, 6, 6, 7, 8],
        [5, 1, 2, 6, 2, 2],
        [5, 2, 12, 6, 2, 12],
        [5, 5, 1, 6, 5, 1],
        [5, 5, 13, 6, 5, 13],
    ] {
        p.fill(b, state::AIR);
    }
    for (x, z) in [(1, 5), (10, 5), (1, 9), (10, 9)] {
        p.put(x, 5, z, state::AIR);
    }
    for z in [0, 14] {
        wall(p, r, &[2, 4, 7, 9].map(|x| post(x, 4, 5, z)));
    }
    wall(p, r, &[[5, 6, 0, 6, 6, 0]]);
    for x in [0, 11] {
        wall(p, r, &[2, 4, 6, 8, 10, 12].map(|z| post(x, 4, 5, z)));
        wall(p, r, &[5, 9].map(|z| post(x, 6, 6, z)));
    }
    wall(p, r, &[(2, 2), (9, 2), (2, 12), (9, 12)].map(|(x, z)| post(x, 7, 9, z)));
    wall(p, r, &[(4, 4), (7, 4), (4, 10), (7, 10)].map(|(x, z)| post(x, 9, 9, z)));
    wall(p, r, &[[5, 9, 7, 6, 9, 7]]);
    for (b, d) in [([5, 9, 6, 6, 9, 6], "north"), ([5, 9, 8, 6, 9, 8], "south"), ([4, 0, 0, 7, 0, 0], "north")] {
        p.fill(b, stairs(d));
    }
    for x in [4, 7] {
        (0..3).for_each(|i| p.put(x, 1 + i, 8 + i, stairs("north")));
    }
    wall(p, r, &[post(4, 1, 1, 9), post(7, 1, 1, 9), [4, 1, 10, 7, 2, 10], [5, 4, 5, 6, 4, 5]]);
    p.put(4, 4, 5, stairs("east"));
    p.put(7, 4, 5, stairs("west"));
    for i in 0..4 {
        p.fill([5, -i, 6 + i, 6, -i, 6 + i], stairs("south"));
        p.fill([5, -i, 7 + i, 6, -i, 9 + i], state::AIR);
    }
    for b in [[1, -3, 12, 10, -1, 13], [1, -3, 1, 3, -1, 13], [1, -3, 1, 9, -1, 5]] {
        p.fill(b, state::AIR);
    }
    (1..=13).step_by(2).for_each(|z| wall(p, r, &[post(1, -3, -2, z)]));
    (2..=12).step_by(2).for_each(|z| wall(p, r, &[[1, -1, z, 3, -1, z]]));
    wall(p, r, &[[2, -2, 1, 5, -2, 1], [7, -2, 1, 9, -2, 1], post(6, -3, -3, 1), post(6, -1, -1, 1)]);

    // two traps: a wire across the way that fires arrows
    let hook = |d: &str| with(facing(state::TRIPWIRE_HOOK, d), "attached", "true");
    let wire = |a: &str, b: &str| on(state::TRIPWIRE, &[(a, "true"), (b, "true"), ("attached", "true")]);
    let dust = |sides: &[(&str, &str)]| on(state::REDSTONE_WIRE, sides);
    let along = dust(&[("north", "side"), ("south", "side")]);
    p.put(1, -3, 8, hook("east"));
    p.put(4, -3, 8, hook("west"));
    p.fill([2, -3, 8, 3, -3, 8], wire("east", "west"));
    p.fill([5, -3, 2, 5, -3, 7], along);
    p.put(5, -3, 1, dust(&[("north", "side"), ("west", "side")]));
    p.put(4, -3, 1, dust(&[("east", "side"), ("west", "side")]));
    p.put(3, -3, 1, MOSSY);
    p.dispenser(3, -2, 1, "north", r, "chests/jungle_temple_dispenser");
    p.put(3, -2, 2, with(state::VINE, "south", "true"));
    p.put(7, -3, 1, hook("north"));
    p.put(7, -3, 5, hook("south"));
    p.fill([7, -3, 2, 7, -3, 4], wire("north", "south"));
    p.put(8, -3, 6, dust(&[("east", "side"), ("west", "side")]));
    p.put(9, -3, 6, dust(&[("west", "side"), ("south", "side")]));
    p.put(9, -3, 5, dust(&[("north", "side"), ("south", "up")]));
    p.put(9, -3, 4, MOSSY);
    p.put(9, -2, 4, along);
    p.dispenser(9, -2, 3, "west", r, "chests/jungle_temple_dispenser");
    p.fill([8, -2, 3, 8, -1, 3], with(state::VINE, "east", "true"));
    p.chest(8, -3, 3, r, "chests/jungle_temple");
    for (x, y, z) in [(9, -3, 2), (8, -3, 1), (4, -3, 5), (5, -2, 5), (5, -1, 5), (6, -3, 5), (7, -2, 5), (7, -1, 5), (8, -3, 5)] {
        p.put(x, y, z, MOSSY);
    }
    wall(p, r, &[[9, -1, 1, 9, -1, 5]]);

    // levers in the right order open the way to the second chest
    p.fill([8, -3, 8, 10, -1, 10], state::AIR);
    p.fill([8, -2, 11, 10, -2, 11], state::CHISELED_STONE_BRICKS);
    p.fill([8, -2, 12, 10, -2, 12], facing(state_named("lever"), "north"));
    wall(p, r, &[[8, -3, 8, 8, -3, 10], [10, -3, 8, 10, -3, 10]]);
    p.put(10, -2, 9, MOSSY);
    p.fill([8, -2, 9, 8, -2, 10], along);
    p.put(10, -1, 9, dust(&[("north", "side"), ("south", "side"), ("east", "side"), ("west", "side")]));
    p.put(9, -2, 8, facing(state::STICKY_PISTON, "up"));
    p.put(10, -2, 8, facing(state::STICKY_PISTON, "west"));
    p.put(10, -1, 8, facing(state::STICKY_PISTON, "west"));
    p.put(10, -2, 10, facing(state::REPEATER, "north"));
    p.chest(9, -3, 10, r, "chests/jungle_temple");
}

fn hut(p: &mut Pen) {
    let (planks, log, fence) = (state::SPRUCE_PLANKS, state::OAK_LOG, state::OAK_FENCE);
    for b in
        [[1, 1, 1, 5, 1, 7], [1, 4, 2, 5, 4, 7], [2, 1, 0, 4, 1, 0], [2, 2, 2, 3, 3, 2], [1, 2, 3, 1, 3, 6], [5, 2, 3, 5, 3, 6], [2, 2, 7, 4, 3, 7]]
    {
        p.fill(b, planks);
    }
    let legs = [(1, 2), (5, 2), (1, 7), (5, 7)];
    for (x, z) in legs {
        p.fill([x, 0, z, x, 3, z], log);
    }
    for (x, y, z, s) in [
        (2, 3, 2, fence),
        (3, 3, 7, fence),
        (1, 3, 4, state::AIR),
        (5, 3, 4, state::AIR),
        (5, 3, 5, state::AIR),
        (1, 3, 5, state::POTTED_RED_MUSHROOM),
        (3, 2, 6, state::CRAFTING_TABLE),
        (4, 2, 6, state::CAULDRON),
        (1, 2, 1, fence),
        (5, 2, 1, fence),
    ] {
        p.put(x, y, z, s);
    }
    let roof = |d: &str, shape: &str| with(facing(state::SPRUCE_STAIRS, d), "shape", shape);
    for (b, d) in [([0, 4, 1, 6, 4, 1], "north"), ([0, 4, 2, 0, 4, 7], "east"), ([6, 4, 2, 6, 4, 7], "west"), ([0, 4, 8, 6, 4, 8], "south")] {
        p.fill(b, roof(d, "straight"));
    }
    for (x, z, d, shape) in
        [(0, 1, "north", "outer_right"), (6, 1, "north", "outer_left"), (0, 8, "south", "outer_left"), (6, 8, "south", "outer_right")]
    {
        p.put(x, 4, z, roof(d, shape));
    }
    for (x, z) in legs {
        p.pillar(x, -1, z, log);
    }
    let home = p.at(2, 2, 5);
    if p.w.clip.has(home) {
        let mut cat = resident("cat", home);
        cat.set("variant", "minecraft:all_black".to_string());
        p.w.add_mob(home, resident("witch", home));
        p.w.add_mob(home, cat);
    }
}
