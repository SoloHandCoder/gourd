//! Tools for structures that are drawn block by block, in coordinates of their own that turn with the piece.
use crate::region::{Dir, EAST, HORIZONTAL, Height, NORTH, SOUTH, UP, WEST, clockwise, step};
use crate::rng::Rng;
use crate::structure::Site;
use crate::template::{Bounds, Flip, Place, flip_state, turn_state};
use gourd_data::{State, block_entity, block_of, flag, info, state, with};
use gourd_protocol::{Nbt, compound};
use gourd_world::BlockEntity;
use gourd_world::BlockPos;

/// Where a piece is: x goes across, y up, and z away from the entrance towards `facing`.
/// Without a direction, coordinates are those of the world.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub bounds: Bounds,
    pub facing: Option<Dir>,
}

impl Frame {
    pub fn new(bounds: Bounds, facing: Dir) -> Self {
        Self { bounds, facing: Some(facing) }
    }
    pub fn plain(bounds: Bounds) -> Self {
        Self { bounds, facing: None }
    }
    pub fn at(&self, x: i32, y: i32, z: i32) -> BlockPos {
        let (a, b) = (self.bounds.min, self.bounds.max);
        match self.facing {
            Some(NORTH) => (a[0] + x, a[1] + y, b[2] - z),
            Some(SOUTH) => (a[0] + x, a[1] + y, a[2] + z),
            Some(WEST) => (b[0] - z, a[1] + y, a[2] + x),
            Some(_) => (a[0] + z, a[1] + y, a[2] + x),
            None => (x, y, z),
        }
    }
    /// Blocks are drawn as if the piece faced north.
    pub fn state(&self, s: State) -> State {
        if block_of(s).props.is_empty() {
            return s;
        }
        match self.facing {
            Some(SOUTH) => flip_state(s, Flip::NorthSouth),
            Some(WEST) => turn_state(flip_state(s, Flip::NorthSouth), 1),
            Some(EAST) => turn_state(s, 1),
            _ => s,
        }
    }
}

/// The box of a piece whose entrance is at `foot`, moved by `off` in its own directions.
pub fn oriented(foot: BlockPos, off: [i32; 3], size: [i32; 3], facing: Dir) -> Bounds {
    let ([ox, oy, oz], [w, h, d]) = (off, size);
    let (x, y, z) = foot;
    let y = [y + oy, y + oy + h - 1];
    let (x, z) = match facing {
        NORTH => ([x + ox, x + ox + w - 1], [z - d + 1 + oz, z + oz]),
        SOUTH => ([x + ox, x + ox + w - 1], [z + oz, z + oz + d - 1]),
        WEST => ([x - d + 1 + oz, x + oz], [z + ox, z + ox + w - 1]),
        _ => ([x + oz, x + oz + d - 1], [z + ox, z + ox + w - 1]),
    };
    Bounds { min: [x[0], y[0], z[0]], max: [x[1], y[1], z[1]] }
}

/// The first piece in the way of a box.
pub fn collision<'a>(pieces: impl IntoIterator<Item = &'a Bounds>, b: &Bounds) -> Option<&'a Bounds> {
    pieces.into_iter().find(|p| p.touches(b))
}

/// How far to move a structure to end up at a random height below the sea.
pub fn sink(all: Bounds, sea: i32, min: i32, r: &mut Rng, offset: i32) -> i32 {
    let top = sea - offset;
    let mut y = all.height() + min + 1;
    if y < top {
        y += r.int(top - y);
    }
    y - all.max[1]
}

/// How far to move a structure to end up at a random height between two others.
pub fn lift(all: Bounds, low: i32, high: i32, r: &mut Rng) -> i32 {
    let space = high - low + 1 - all.height();
    low + if space > 1 { r.int(space) } else { 0 } - all.min[1]
}

/// Draws a piece into a chunk.
pub struct Pen<'p, 's> {
    pub w: &'p mut Site<'s>,
    pub f: Frame,
    /// Blocks that are never replaced.
    pub keep: &'static [State],
}

impl<'p, 's> Pen<'p, 's> {
    pub fn new(w: &'p mut Site<'s>, f: Frame) -> Self {
        Self { w, f, keep: &[] }
    }
    pub fn at(&self, x: i32, y: i32, z: i32) -> BlockPos {
        self.f.at(x, y, z)
    }
    /// Air outside of the chunk.
    pub fn get(&self, x: i32, y: i32, z: i32) -> State {
        self.w.get(self.at(x, y, z))
    }
    pub fn is_air(&self, x: i32, y: i32, z: i32) -> bool {
        info(self.get(x, y, z)).is(flag::AIR)
    }
    fn put_turned(&mut self, p: BlockPos, s: State) {
        if !self.w.clip.has(p) || !self.keep.is_empty() && self.keep.iter().any(|k| info(*k).block == info(self.w.get(p)).block) {
            return;
        }
        self.w.set(p, s);
        if info(s).fluid != 0 {
            self.w.flows.push(p);
        }
        if crate::connect::connects(s) {
            self.w.join(p);
        }
    }
    pub fn put(&mut self, x: i32, y: i32, z: i32, s: State) {
        let s = self.f.state(s);
        self.put_turned(self.at(x, y, z), s);
    }
    pub fn each(&mut self, b: [i32; 6], mut f: impl FnMut(&mut Self, i32, i32, i32, bool)) {
        let [x0, y0, z0, x1, y1, z1] = b;
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let edge = y == y0 || y == y1 || x == x0 || x == x1 || z == z0 || z == z1;
                    f(self, x, y, z, edge);
                }
            }
        }
    }
    /// The parts of a box that lie in this chunk; for boxes that take no random numbers.
    fn cut(&self, b: [i32; 6]) -> Bounds {
        Bounds::of(self.at(b[0], b[1], b[2]), self.at(b[3], b[4], b[5])).cut(&self.w.clip)
    }
    /// Fills a box: x, y, z of two corners.
    pub fn fill(&mut self, b: [i32; 6], s: State) {
        let s = self.f.state(s);
        let c = self.cut(b);
        for y in c.min[1]..=c.max[1] {
            for x in c.min[0]..=c.max[0] {
                for z in c.min[2]..=c.max[2] {
                    self.put_turned((x, y, z), s);
                }
            }
        }
    }
    /// Every block of a box that lies in this chunk.
    pub fn each_here(&mut self, b: [i32; 6], mut f: impl FnMut(&mut Site, BlockPos)) {
        let c = self.cut(b);
        for y in c.min[1]..=c.max[1] {
            for x in c.min[0]..=c.max[0] {
                for z in c.min[2]..=c.max[2] {
                    f(self.w, (x, y, z));
                }
            }
        }
    }
    pub fn air(&mut self, b: [i32; 6]) {
        self.fill(b, state::CAVE_AIR);
    }
    pub fn hollow(&mut self, b: [i32; 6], edge: State, inner: State) {
        self.fill(b, edge);
        if b[3] - b[0] > 1 && b[4] - b[1] > 1 && b[5] - b[2] > 1 {
            self.fill([b[0] + 1, b[1] + 1, b[2] + 1, b[3] - 1, b[4] - 1, b[5] - 1], inner);
        }
    }
    /// Replaces only what isn't air.
    pub fn fill_solid(&mut self, b: [i32; 6], s: State) {
        self.each(b, |p, x, y, z, _| {
            if !p.is_air(x, y, z) {
                p.put(x, y, z, s);
            }
        });
    }
    /// Fills a box with blocks that are picked one by one, given whether they are on the outside.
    pub fn mix(&mut self, b: [i32; 6], skip_air: bool, r: &mut Rng, pick: fn(&mut Rng, bool) -> State) {
        self.each(b, |p, x, y, z, edge| {
            if !skip_air || !p.is_air(x, y, z) {
                let s = pick(r, edge);
                p.put(x, y, z, s);
            }
        });
    }
    pub fn maybe_fill(&mut self, b: [i32; 6], chance: f32, r: &mut Rng, [edge_state, inner]: [State; 2], under_ground: bool) {
        self.each(b, |p, x, y, z, edge| {
            if r.float() <= chance && (!under_ground || p.buried(x, y, z)) {
                p.put(x, y, z, if edge { edge_state } else { inner });
            }
        });
    }
    pub fn maybe(&mut self, x: i32, y: i32, z: i32, chance: f32, r: &mut Rng, s: State) {
        if r.float() < chance {
            self.put(x, y, z, s);
        }
    }
    /// Whether the block above is below the ground.
    pub fn buried(&self, x: i32, y: i32, z: i32) -> bool {
        let p = self.at(x, y + 1, z);
        self.w.clip.has(p) && p.1 < self.w.height(Height::FloorBase, p.0, p.2)
    }
    /// A dome over a box.
    pub fn dome(&mut self, b: [i32; 6], s: State) {
        let size = [0, 1, 2].map(|a| (b[a + 3] - b[a] + 1) as f32);
        let (cx, cz) = (b[0] as f32 + size[0] / 2.0, b[2] as f32 + size[2] / 2.0);
        self.each(b, |p, x, y, z, _| {
            let (dx, dy, dz) = ((x as f32 - cx) / (size[0] * 0.5), (y - b[1]) as f32 / size[1], (z as f32 - cz) / (size[2] * 0.5));
            if dx * dx + dy * dy + dz * dz <= 1.05 {
                p.put(x, y, z, s);
            }
        });
    }
    /// A pillar down to the ground.
    pub fn pillar(&mut self, x: i32, y: i32, z: i32, s: State) {
        let mut p = self.at(x, y, z);
        while self.w.clip.has(p) && soft(self.w.get(p)) && p.1 > self.w.clip.min[1] + 1 {
            self.w.set(p, s);
            p.1 -= 1;
        }
    }
    pub fn chest(&mut self, x: i32, y: i32, z: i32, r: &mut Rng, loot: &str) -> bool {
        self.chest_at(self.at(x, y, z), r, loot, None)
    }
    /// A chest that turns away from walls unless it is told how to stand.
    pub fn chest_at(&mut self, p: BlockPos, r: &mut Rng, loot: &str, look: Option<State>) -> bool {
        if !self.w.clip.has(p) || info(self.w.get(p)).block == info(state::CHEST).block {
            return false;
        }
        let s = look.unwrap_or_else(|| reorient(self.w, p));
        self.w.set(p, s);
        self.w.set_entity(p, container(block_entity::CHEST, loot, r));
        true
    }
    pub fn dispenser(&mut self, x: i32, y: i32, z: i32, facing: &str, r: &mut Rng, loot: &str) -> bool {
        let p = self.at(x, y, z);
        if !self.w.clip.has(p) || info(self.w.get(p)).block == info(state::DISPENSER).block {
            return false;
        }
        self.put(x, y, z, with(state::DISPENSER, "facing", facing));
        self.w.set_entity(p, container(block_entity::DISPENSER, loot, r));
        true
    }
    pub fn spawner(&mut self, p: BlockPos, mob: &str) {
        self.w.set(p, state::SPAWNER);
        self.w.set_entity(p, spawner(mob));
    }
}

/// Air, fluids and the like.
pub fn soft(s: State) -> bool {
    let i = info(s);
    i.is(flag::AIR) || liquid(s) || [state::GLOW_LICHEN, state::SEAGRASS, state::TALL_SEAGRASS].iter().any(|b| info(*b).block == i.block)
}
pub fn liquid(s: State) -> bool {
    matches!(block_of(s).class, "LiquidBlock" | "BubbleColumnBlock")
}

/// A container that is filled when it is opened.
pub fn container(kind: u16, loot: &str, r: &mut Rng) -> BlockEntity {
    let mut be = BlockEntity::new(kind, if kind == block_entity::CHEST || kind == block_entity::BARREL { 27 } else { 9 });
    be.nbt = compound! { "LootTable" => format!("minecraft:{loot}"), "LootTableSeed" => r.long() };
    be
}

pub fn spawner(mob: &str) -> BlockEntity {
    let mut be = BlockEntity::new(block_entity::MOB_SPAWNER, 0);
    let short = |v: i16| Nbt::Short(v);
    be.nbt = Nbt::Compound(vec![
        ("SpawnData".into(), compound! { "entity" => compound! { "id" => format!("minecraft:{mob}") } }),
        ("SpawnPotentials".into(), Nbt::List(vec![])),
        ("Delay".into(), short(20)),
        ("MinSpawnDelay".into(), short(200)),
        ("MaxSpawnDelay".into(), short(800)),
        ("SpawnCount".into(), short(4)),
        ("MaxNearbyEntities".into(), short(6)),
        ("RequiredPlayerRange".into(), short(16)),
        ("SpawnRange".into(), short(4)),
    ]);
    be
}

/// Entity data with a position in the middle of a block.
pub fn mob(kind: &str, (x, y, z): BlockPos) -> Nbt {
    let pos = [x as f64 + 0.5, y as f64, z as f64 + 0.5].map(Nbt::Double).to_vec();
    compound! { "id" => format!("minecraft:{kind}"), "Pos" => pos }
}

/// A mob that never disappears.
pub fn resident(kind: &str, p: BlockPos) -> Nbt {
    let mut m = mob(kind, p);
    m.set("PersistenceRequired", Nbt::Byte(1));
    m
}

/// Whether a block hides everything behind it.
pub fn opaque(s: State) -> bool {
    let i = info(s);
    i.is(flag::CAN_OCCLUDE) && i.occlusion == info(state::STONE).occlusion
}

/// A chest that turns away from walls.
pub fn reorient(w: &impl Place, p: BlockPos) -> State {
    let solid = |d: Dir| opaque(w.get(step(p, d, 1)));
    let facing = |d: Dir| with(state::CHEST, "facing", crate::region::NAMES[d]);
    if HORIZONTAL.iter().any(|d| info(w.get(step(p, *d, 1))).block == info(state::CHEST).block) {
        return state::CHEST;
    }
    let walls: Vec<Dir> = HORIZONTAL.into_iter().filter(|d| solid(*d)).collect();
    if let [wall] = walls[..] {
        return facing(wall ^ 1);
    }
    let mut d = NORTH;
    for next in [|d: Dir| d ^ 1, clockwise, |d: Dir| d ^ 1] {
        if solid(d) {
            d = next(d);
        }
    }
    facing(d)
}

/// A fence or bars with these connections.
pub fn joined(s: State, sides: &[&str]) -> State {
    sides.iter().fold(s, |s, side| with(s, side, "true"))
}

pub fn sturdy_top(s: State) -> bool {
    info(s).face_sturdy(UP)
}
