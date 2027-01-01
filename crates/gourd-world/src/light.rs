//! Sky and block light.
//!
//! Light is the largest solution of "a cell is as bright as its brightest neighbour minus the cell's cost", with emitting
//! blocks and columns open to the sky as fixed sources. Changes reach at most 15 blocks, so every update works on a
//! [`Grid`] of 3x3 chunks around the chunk that changed. Removing light first darkens everything that may have depended on
//! it and remembers brighter cells at the rim, which then spread again.
use crate::chunk::{Cells, Light};
use crate::{BlockPos, Chunk, ChunkPos};
use gourd_data::fast::HashMap;
use gourd_data::{State, flag, info, shape};
use std::sync::LazyLock;

/// What light needs to know about a block state.
#[derive(Clone, Copy, PartialEq)]
struct Optics {
    /// Light lost on entering, at least 1.
    cost: u8,
    emission: u8,
    /// Lets the sky through undimmed.
    clear: bool,
    /// Index into `Tables::faces` for partial shapes that block light at some faces, 0 for none.
    shape: u16,
}
/// Which of the 16x16 points of each face (down up north south west east) are covered.
type Faces = [[u64; 4]; 6];
struct Tables {
    states: Vec<Optics>,
    faces: Vec<Faces>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut t = Tables { states: vec![], faces: vec![[[0; 4]; 6]] };
    let mut seen: HashMap<u16, u16> = [(0, 0)].into_iter().collect();
    for s in 0..gourd_data::state_count() as State {
        let i = info(s);
        let mut index = 0;
        if i.is(flag::SHAPE_OCCLUDES_LIGHT) && i.is(flag::CAN_OCCLUDE) && !shape(i.occlusion).is_empty() {
            index = *seen.entry(i.occlusion + 1).or_insert_with(|| {
                t.faces.push(cover(i.occlusion));
                t.faces.len() as u16 - 1
            });
        }
        t.states.push(Optics { cost: i.dampening.max(1), emission: i.light, clear: i.dampening == 0, shape: index });
    }
    t
});

fn cover(id: u16) -> Faces {
    let mut out = [[0; 4]; 6];
    for (face, bits) in out.iter_mut().enumerate() {
        let (axis, positive) = ([1, 1, 2, 2, 0, 0][face], face % 2 == 1);
        let (u, v) = ([1, 0, 0][axis], [2, 2, 1][axis]);
        for b in shape(id).iter().filter(|b| if positive { b.max[axis] >= 1.0 - 1e-6 } else { b.min[axis] <= 1e-6 }) {
            for i in 0..256 {
                let inside = |axis: usize, c: usize| (b.min[axis]..b.max[axis]).contains(&((c as f64 + 0.5) / 16.0));
                if inside(u, i & 15) && inside(v, i >> 4) {
                    bits[i / 64] |= 1 << (i % 64);
                }
            }
        }
    }
    out
}

impl Tables {
    #[inline]
    fn of(&self, s: State) -> Optics {
        self.states[s as usize]
    }
    /// Do the touching faces of two blocks together leave no gap? `face` is seen from the first one.
    #[inline]
    fn sealed(&self, from: Optics, to: Optics, face: usize) -> bool {
        (from.shape | to.shape) != 0 && {
            let (a, b) = (&self.faces[from.shape as usize][face], &self.faces[to.shape as usize][face ^ 1]);
            (0..4).all(|i| a[i] | b[i] == !0)
        }
    }
}

/// A changed block whose light must be updated.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pos: BlockPos,
    /// Not just the emission changed.
    sky: bool,
}
impl Change {
    /// `None` if the two states are the same to light.
    pub fn new(pos: BlockPos, old: State, new: State) -> Option<Change> {
        let (a, b) = (TABLES.of(old), TABLES.of(new));
        (a != b).then(|| Change { pos, sky: a != Optics { emission: a.emission, ..b } })
    }
}

const SKY: usize = 0;
const BLOCK: usize = 1;

/// Cell in a grid: `y << 12 | z << 6 | x` with x and z in 0..48 and y counted from the bottom of the world.
type Cell = u32;
fn cell(x: i32, y: i32, z: i32) -> Cell {
    (y << 12 | z << 6 | x) as Cell
}

/// 3x3 chunks, of which only the middle one must exist.
struct Grid<'a> {
    chunks: [Option<&'a mut Chunk>; 9],
    height: i32,
    /// Cells to spread light from, by level.
    up: [Vec<Cell>; 16],
    /// Darkened cells and the level they had.
    down: Vec<(Cell, u8)>,
    /// Sources to light again after darkening.
    sources: Vec<(Cell, u8)>,
}

impl<'a> Grid<'a> {
    fn new(chunks: [Option<&'a mut Chunk>; 9]) -> Self {
        let height = chunks[4].as_ref().map_or(0, |c| c.dim.height());
        Self { chunks, height, up: Default::default(), down: vec![], sources: vec![] }
    }
    #[inline]
    fn step(&self, c: Cell, face: usize) -> Option<Cell> {
        let (x, y, z) = (c & 63, c >> 12, c >> 6 & 63);
        let ok = match face {
            0 => y > 0,
            1 => (y as i32) < self.height - 1,
            2 => z > 0,
            3 => z < 47,
            4 => x > 0,
            _ => x < 47,
        };
        ok.then(|| c.wrapping_add_signed([-4096, 4096, -64, 64, -1, 1][face]))
    }
    #[inline]
    fn chunk(&self, c: Cell) -> Option<&Chunk> {
        self.chunks[((c >> 4 & 3) + (c >> 10 & 3) * 3) as usize].as_deref()
    }
    #[inline]
    fn index(c: Cell) -> usize {
        ((c >> 12 & 15) << 8 | (c >> 6 & 15) << 4 | c & 15) as usize
    }
    /// Light level and optics, `None` in chunks that are not there.
    #[inline]
    fn look(&self, layer: usize, c: Cell) -> Option<(u8, Optics)> {
        let chunk = self.chunk(c)?;
        let (s, i) = ((c >> 16) as usize, Self::index(c));
        Some((chunk.layer(layer)[s + 1].get(i), TABLES.of(chunk.sections[s].states.get(i))))
    }
    #[inline]
    fn optics(&self, c: Cell) -> Optics {
        self.chunk(c).map_or(TABLES.of(0), |k| TABLES.of(k.sections[(c >> 16) as usize].states.get(Self::index(c))))
    }
    /// 0 in chunks that are not there.
    #[inline]
    fn level(&self, layer: usize, c: Cell) -> u8 {
        self.chunk(c).map_or(0, |k| k.layer(layer)[(c >> 16) as usize + 1].get(Self::index(c)))
    }
    fn set(&mut self, layer: usize, c: Cell, v: u8) {
        if let Some(chunk) = &mut self.chunks[((c >> 4 & 3) + (c >> 10 & 3) * 3) as usize] {
            let s = (c >> 16) as usize + 1;
            chunk.light_changed[layer] |= 1 << s;
            chunk.layer_mut(layer)[s].set(Self::index(c), v);
        }
    }
    /// Lowest y (from the world's bottom) of the open sky in a column.
    fn open(&self, c: Cell) -> i32 {
        self.chunk(c).map_or(i32::MAX, |k| k.sky_open[Self::index(c) & 255] as i32)
    }
    fn is_open(&self, c: Cell) -> bool {
        (c >> 12) as i32 >= self.open(c)
    }

    fn darken(&mut self, layer: usize, c: Cell) {
        let v = self.level(layer, c);
        self.set(layer, c, 0);
        self.down.push((c, v));
    }
    /// Works off all queues.
    fn run(&mut self, layer: usize) {
        while let Some((c, old)) = self.down.pop() {
            for face in 0..6 {
                let Some(n) = self.step(c, face) else { continue };
                let v = self.level(layer, n);
                if v == 0 {
                    continue;
                }
                if v >= old {
                    self.up[v as usize].push(n);
                    continue;
                }
                self.set(layer, n, 0);
                self.down.push((n, v));
                if layer == BLOCK {
                    let emission = self.optics(n).emission;
                    if emission > 0 {
                        self.sources.push((n, emission));
                    }
                }
            }
        }
        for (c, v) in std::mem::take(&mut self.sources) {
            // a column can be opened and closed again within one batch
            if (layer == BLOCK || self.is_open(c)) && self.level(layer, c) < v {
                self.set(layer, c, v);
                self.up[v as usize].push(c);
            }
        }
        for level in (2..16u8).rev() {
            while let Some(c) = self.up[level as usize].pop() {
                let Some((v, from)) = self.look(layer, c) else { continue };
                if v != level {
                    continue;
                }
                for face in 0..6 {
                    let Some(n) = self.step(c, face) else { continue };
                    // looking at the block is only worth it where light could get brighter
                    let Some(chunk) = self.chunk(n) else { continue };
                    let v = chunk.layer(layer)[(n >> 16) as usize + 1].get(Self::index(n));
                    if v + 1 >= level {
                        continue;
                    }
                    let to = self.optics(n);
                    let new = level.saturating_sub(to.cost);
                    if new > v && !TABLES.sealed(from, to, face) {
                        self.set(layer, n, new);
                        self.up[new as usize].push(n);
                    }
                }
            }
        }
        self.up[1].clear();
    }

    /// Accounts for changed blocks in the middle chunk.
    fn blocks_changed(&mut self, sky: bool, changed: &[(Cell, bool)]) {
        for &(c, _) in changed {
            self.darken(BLOCK, c);
            if let Some((_, o)) = self.look(BLOCK, c)
                && o.emission > 0
            {
                self.sources.push((c, o.emission));
            }
        }
        self.run(BLOCK);
        if !sky {
            return;
        }
        for &(c, _) in changed.iter().filter(|c| c.1) {
            let (x, y, z) = ((c & 63) as i32, (c >> 12) as i32, (c >> 6 & 63) as i32);
            let old = self.open(c);
            if y + 1 >= old
                && let Some(chunk) = &mut self.chunks[4]
            {
                let new = open_below(chunk, x & 15, z & 15, old.max(y + 1));
                chunk.sky_open[Self::index(c) & 255] = new as i16;
                for y in old..new {
                    self.darken(SKY, cell(x, y, z));
                }
                self.sources.extend((new..old).map(|y| (cell(x, y, z), 15)));
            }
            self.darken(SKY, c);
            self.sources.push((c, 15)); // only counts under the open sky
        }
        self.run(SKY);
    }

    /// Lets light flow between the middle chunk and its neighbours, and removes light that came from blocks that
    /// changed while one of them was not loaded.
    fn join(&mut self, sky: bool) {
        for layer in if sky { SKY..BLOCK + 1 } else { BLOCK..BLOCK + 1 } {
            for face in 2..6 {
                let side = [1, 7, 3, 5][face - 2];
                for s in 0..self.height / 16 {
                    let (Some(a), Some(b)) = (&self.chunks[4], &self.chunks[side]) else { continue };
                    match (&a.layer(layer)[s as usize + 1], &b.layer(layer)[s as usize + 1]) {
                        (Light::Uniform(a), Light::Uniform(b)) if a == b && (*a == 0 || layer == SKY && *a == 15) => continue,
                        _ => {}
                    }
                    for i in 0..256 {
                        let (y, t) = (s * 16 + (i >> 4), 16 + (i & 15));
                        let a = [cell(t, y, 16), cell(t, y, 31), cell(16, y, t), cell(31, y, t)][face - 2];
                        let Some(b) = self.step(a, face) else { continue };
                        let (va, vb) = (self.level(layer, a), self.level(layer, b));
                        for (c, v, other) in [(a, va, vb), (b, vb, va)] {
                            if v > other + 1 {
                                self.up[v as usize].push(c);
                            }
                            if v > 0 && !self.justified(layer, c, v) {
                                self.darken(layer, c);
                            }
                        }
                    }
                }
            }
            self.run(layer);
        }
    }
    /// Does a source or a neighbour explain this light level?
    fn justified(&self, layer: usize, c: Cell, v: u8) -> bool {
        if layer == SKY && self.is_open(c) {
            return true;
        }
        let Some((_, to)) = self.look(layer, c) else { return true };
        layer == BLOCK && to.emission >= v
            || (0..6).any(|face| {
                let Some(n) = self.step(c, face) else { return false };
                self.look(layer, n).is_some_and(|(nv, from)| nv >= v + to.cost && !TABLES.sealed(from, to, face ^ 1))
            })
    }
}

/// Follows the open sky down from `y`, which must be open itself. Heights count from the bottom of the world.
fn open_below(c: &Chunk, x: i32, z: i32, mut y: i32) -> i32 {
    let state = |y: i32| c.sections.get((y >> 4) as usize).map_or(0, |s| s.states.get(((y & 15) << 8 | z << 4 | x) as usize));
    let mut above = TABLES.of(state(y));
    while y > 0 {
        if y & 15 == 0 && matches!(c.sections[(y >> 4) as usize - 1].states, Cells::Uniform(0)) {
            y -= 16;
            above = TABLES.of(0);
            continue;
        }
        let below = TABLES.of(state(y - 1));
        if !below.clear || TABLES.sealed(above, below, 0) {
            break;
        }
        above = below;
        y -= 1;
    }
    y
}

/// Readies a chunk for the world, on the thread that loaded it: finds the open sky, and computes its light from scratch
/// unless it is known. Neighbours join in later, see [`join`].
pub fn prepare(c: &mut Chunk) {
    let (sky, height) = (c.dim.has_sky(), c.dim.height());
    if sky {
        for i in 0..256 {
            c.sky_open[i] = open_below(c, i as i32 & 15, i as i32 >> 4, height) as i16;
        }
    }
    if c.lit {
        return;
    }
    let (low, high) = (*c.sky_open.iter().min().unwrap() as i32, *c.sky_open.iter().max().unwrap() as i32);
    let open = c.sky_open.clone();
    for (s, l) in c.sky_light.iter_mut().enumerate() {
        let base = s as i32 * 16 - 16;
        *l = Light::Uniform(if sky && base >= high { 15 } else { 0 });
        if sky && base >= 0 && base < high && base + 16 > low {
            for i in 0..4096 {
                if base + (i as i32 >> 8) >= open[i & 255] as i32 {
                    l.set(i, 15);
                }
            }
        }
    }
    c.block_light.fill(Light::Uniform(0));
    let mut emitters = vec![];
    for (s, section) in c.sections.iter().enumerate() {
        let mut check = |i: usize, state: State| {
            let e = TABLES.of(state).emission;
            if e > 0 {
                emitters.push((cell(16 + (i as i32 & 15), s as i32 * 16 + (i as i32 >> 8), 16 + (i as i32 >> 4 & 15)), e));
            }
        };
        if section.states.may_have(|v| TABLES.of(v).emission > 0) {
            section.states.iter().enumerate().for_each(|(i, v)| check(i, v));
        }
    }
    let mut g = Grid::new([None, None, None, None, Some(c), None, None, None, None]);
    g.sources = emitters;
    g.run(BLOCK);
    if sky {
        for i in 0..256i32 {
            let (x, z, own) = (i & 15, i >> 4, open[i as usize] as i32);
            let next = [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)].into_iter().filter(|(x, z)| (0..16).contains(x) && (0..16).contains(z));
            let top = next.map(|(x, z)| open[(z << 4 | x) as usize] as i32).max().unwrap_or(0).max(own + 1).min(height);
            g.up[15].extend((own..top).map(|y| cell(16 + x, y, 16 + z)));
        }
        g.run(SKY);
    }
    for l in c.sky_light.iter_mut().chain(&mut c.block_light) {
        l.compact();
    }
    c.light_changed = [0; 2];
    c.lit = true;
    c.dirty = true;
}

fn neighbourhood(chunks: &mut HashMap<ChunkPos, Chunk>, (x, z): ChunkPos) -> Option<Grid<'_>> {
    let keys: [ChunkPos; 9] = std::array::from_fn(|i| (x + i as i32 % 3 - 1, z + i as i32 / 3 - 1));
    let g = Grid::new(chunks.get_disjoint_mut(keys.each_ref()));
    g.chunks[4].is_some().then_some(g)
}
fn changed_chunks(g: Grid) -> impl Iterator<Item = ChunkPos> {
    g.chunks.into_iter().flatten().filter(|c| c.light_changed != [0; 2]).map(|c| {
        c.dirty = true;
        c.pos
    })
}

/// Call after adding a chunk that went through [`prepare`]. Returns the chunks whose light changed.
pub fn join(chunks: &mut HashMap<ChunkPos, Chunk>, pos: ChunkPos) -> Vec<ChunkPos> {
    let Some(mut g) = neighbourhood(chunks, pos) else { return vec![] };
    let sky = g.chunks[4].as_ref().is_some_and(|c| c.dim.has_sky());
    g.join(sky);
    changed_chunks(g).collect()
}
/// Updates light after blocks in one chunk changed. Returns the chunks whose light changed.
pub fn blocks_changed(chunks: &mut HashMap<ChunkPos, Chunk>, pos: ChunkPos, blocks: &[Change]) -> Vec<ChunkPos> {
    let Some(mut g) = neighbourhood(chunks, pos) else { return vec![] };
    let Some((dim, height)) = g.chunks[4].as_ref().map(|c| (c.dim, c.dim.height())) else { return vec![] };
    let blocks = blocks.iter().map(|b| (b.pos, b.pos.1 - dim.min_y(), b.sky)).filter(|b| (0..height).contains(&b.1));
    let mut cells: Vec<(Cell, bool)> = blocks.map(|(p, y, sky)| (cell(16 + (p.0 & 15), y, 16 + (p.2 & 15)), sky)).collect();
    cells.sort_unstable_by_key(|c| (c.0, !c.1));
    cells.dedup_by_key(|c| c.0);
    g.blocks_changed(dim.has_sky(), &cells);
    changed_chunks(g).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dim;
    use gourd_data::state;
    use std::time::Instant;

    type World = HashMap<ChunkPos, Chunk>;

    /// Sets blocks in one chunk and updates light.
    fn change(w: &mut World, blocks: &[(BlockPos, State)]) {
        let pos = (blocks[0].0.0 >> 4, blocks[0].0.2 >> 4);
        let c = w.get_mut(&pos).unwrap();
        let list: Vec<Change> = blocks.iter().filter_map(|&(p, s)| Change::new(p, c.set(p.0, p.1, p.2, s), s)).collect();
        blocks_changed(w, pos, &list);
    }

    /// Deterministic noise.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: i32) -> i32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) % n as u64) as i32
        }
    }
    fn palette() -> Vec<State> {
        let s = |t: &str| gourd_data::parse_state(t).unwrap();
        vec![
            0,
            0,
            0,
            state::STONE,
            state::STONE,
            state::TORCH,
            state::WATER,
            state::GLASS,
            state::OAK_LEAVES,
            s("oak_slab[type=bottom]"),
            s("oak_slab[type=top]"),
            s("oak_stairs[facing=north]"),
            s("oak_stairs[half=top]"),
            s("redstone_lamp[lit=true]"),
            s("lava"),
        ]
    }
    /// Hilly stone with caves and random blocks, 3x3 chunks.
    fn random_world(r: &mut Rng) -> World {
        let p = palette();
        let mut w = World::default();
        for i in 0..9 {
            let mut c = Chunk::new(Dim::Overworld, (i % 3 - 1, i / 3 - 1));
            for xz in 0..256 {
                let (x, z) = (xz & 15, xz >> 4);
                let h = -50 + (x + z) / 4 + r.next(3) + i;
                for y in -64..h {
                    c.set(x, y, z, state::STONE);
                }
            }
            for _ in 0..40 {
                let (x, y, z) = (r.next(16), -62 + r.next(24), r.next(16));
                for d in 0..60 {
                    c.set((x + d % 5) & 15, y + d / 20, (z + d / 4 % 5) & 15, 0);
                }
            }
            for _ in 0..300 {
                c.set(r.next(16), -63 + r.next(34), r.next(16), p[r.next(p.len() as i32) as usize]);
            }
            w.insert(c.pos, c);
        }
        w
    }
    /// The definition of light, applied until nothing changes.
    fn brute_force(w: &World, sky: bool) -> HashMap<BlockPos, u8> {
        let at = |p: BlockPos| w.get(&(p.0 >> 4, p.2 >> 4)).map(|c| c.get(p.0, p.1, p.2));
        let covered = |s: State, face: usize, u: f64, v: f64| {
            let (i, axis) = (info(s), [1, 1, 2, 2, 0, 0][face]);
            let mut point = [u, u, u];
            point[if axis == 2 { 1 } else { 2 }] = v;
            point[axis] = if face % 2 == 1 { 1.0 } else { 0.0 };
            i.is(flag::SHAPE_OCCLUDES_LIGHT)
                && i.is(flag::CAN_OCCLUDE)
                && shape(i.occlusion).iter().any(|b| (0..3).all(|a| b.min[a] <= point[a] && point[a] <= b.max[a]))
        };
        let sealed = |a: State, b: State, face: usize| {
            let grid = (0..64).map(|i| ((i % 8) as f64 / 8.0 + 0.03, (i / 8) as f64 / 8.0 + 0.03));
            grid.into_iter().all(|(u, v)| covered(a, face, u, v) || covered(b, face ^ 1, u, v))
        };
        let mut light: HashMap<BlockPos, u8> = HashMap::default();
        let mut todo = vec![];
        for c in w.values() {
            for xz in 0..256 {
                let (x, z) = (c.pos.0 * 16 + (xz & 15), c.pos.1 * 16 + (xz >> 4));
                let (mut open, mut above) = (true, 0);
                for y in (-64..320).rev() {
                    let s = c.get(x, y, z);
                    open &= info(s).dampening == 0 && !sealed(above, s, 0);
                    above = s;
                    let v = if !sky { info(s).light } else { open as u8 * 15 };
                    // everything high up is plain sky
                    if v > 0 && y < 0 {
                        light.insert((x, y, z), v);
                        todo.push((x, y, z));
                    }
                }
            }
        }
        while let Some(p) = todo.pop() {
            for (face, d) in [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)].into_iter().enumerate() {
                let n = (p.0 + d.0, p.1 + d.1, p.2 + d.2);
                let Some(s) = at(n).filter(|_| (-64..0).contains(&n.1)) else { continue };
                let v = light[&p].saturating_sub(info(s).dampening.max(1));
                if v > light.get(&n).copied().unwrap_or(0) && !sealed(at(p).unwrap(), s, face) {
                    light.insert(n, v);
                    todo.push(n);
                }
            }
        }
        light
    }
    #[track_caller]
    fn check(w: &World) {
        let (sky, block) = (brute_force(w, true), brute_force(w, false));
        for c in w.values() {
            for i in 0..256 * 64 {
                let p = (c.pos.0 * 16 + (i & 15), (i >> 8) - 64, c.pos.1 * 16 + (i >> 4 & 15));
                let want = (sky.get(&p).copied().unwrap_or(0), block.get(&p).copied().unwrap_or(0));
                assert_eq!(c.light(p.0, p.1, p.2), want, "at {p:?}, {}", gourd_data::state_string(c.get(p.0, p.1, p.2)));
            }
        }
    }
    fn load(w: World) -> World {
        let mut out = World::default();
        for mut c in w.into_values() {
            prepare(&mut c);
            let pos = c.pos;
            out.insert(pos, c);
            join(&mut out, pos);
        }
        out
    }

    #[test]
    fn matches_brute_force() {
        let mut r = Rng(1);
        let p = palette();
        for _ in 0..2 {
            let mut w = load(random_world(&mut r));
            check(&w);
            for batch in [1, 5, 200, 2000] {
                // all blocks are set before any light is updated, as in a tick
                let mut changed: HashMap<ChunkPos, Vec<Change>> = HashMap::default();
                for _ in 0..batch {
                    let b = (r.next(48) - 16, -63 + r.next(36), r.next(48) - 16);
                    let c = w.get_mut(&(b.0 >> 4, b.2 >> 4)).unwrap();
                    let new = p[r.next(p.len() as i32) as usize];
                    let old = c.set(b.0, b.1, b.2, new);
                    changed.entry(c.pos).or_default().extend(Change::new(b, old, new));
                }
                for (pos, list) in changed {
                    blocks_changed(&mut w, pos, &list);
                }
                check(&w);
            }
        }
    }

    #[test]
    fn changes_next_to_an_unloaded_chunk() {
        let mut r = Rng(7);
        let mut w = load(random_world(&mut r));
        change(&mut w, &[((14, -40, 5), 0), ((15, -40, 5), state::TORCH)]);
        change(&mut w, &[((16, -40, 5), 0), ((17, -40, 5), 0)]);
        // the neighbour keeps the torch light while it is away
        let mut away = w.remove(&(1, 0)).unwrap();
        change(&mut w, &[((15, -40, 5), 0)]);
        assert_eq!(away.light(16, -40, 5).1, 13);
        prepare(&mut away);
        w.insert((1, 0), away);
        assert!(join(&mut w, (1, 0)).contains(&(1, 0)));
        check(&w);
    }

    #[test]
    fn nether_has_no_sky() {
        let mut c = Chunk::new(Dim::Nether, (0, 0));
        c.set(3, 40, 3, state::GLOWSTONE);
        prepare(&mut c);
        assert_eq!(c.light(3, 40, 5), (0, 13));
        assert_eq!(c.light(3, 250, 5), (0, 0));
    }

    /// `cargo test --release -p gourd-world light::tests::speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn speed() {
        let mut r = Rng(3);
        let world = random_world(&mut r);
        let t = Instant::now();
        let mut out = World::default();
        for (p, mut c) in world {
            prepare(&mut c);
            out.insert(p, c);
        }
        println!("prepare: {:?} per chunk", t.elapsed() / 9);
        let t = Instant::now();
        for p in out.keys().copied().collect::<Vec<_>>() {
            join(&mut out, p);
        }
        println!("join: {:?} per chunk", t.elapsed() / 9);
        let mut toggle = |name: &str, y: i32, s: State| {
            let t = Instant::now();
            for i in 0..1000 {
                change(&mut out, &[((8, y, 8), if i % 2 == 0 { s } else { 0 })]);
            }
            println!("{name}: {:?} per change", t.elapsed() / 1000);
        };
        toggle("torch in the open", 100, state::TORCH);
        toggle("stone in the open", 100, state::STONE);
        toggle("torch near the ground", -45, state::TORCH);
        let blocks: Vec<BlockPos> = (0..16 * 256).map(|i| (i & 15, 60 + (i >> 8), i >> 4 & 15)).collect();
        let t = Instant::now();
        for s in [state::STONE, 0, state::GLOWSTONE, 0] {
            change(&mut out, &blocks.iter().map(|b| (*b, s)).collect::<Vec<_>>());
        }
        println!("whole section at once: {:?}", t.elapsed() / 4);
    }
}
