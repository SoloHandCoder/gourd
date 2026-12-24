//! Terrain of a dimension without decoration: shape, fluids, caves, surface and biomes.
use crate::aquifer::{Aquifer, Config, SOLID, Sea};
use crate::biome::{self, Climate, biome_id};
use crate::carver::{self, Carver, Mask};
use crate::data::WG;
use crate::density::{Graph, Id, Scratch, Vol};
use crate::material::{Material, Painter};
use crate::noise::Stack;
use crate::providers::Heights;
use crate::rng::{Positional, Rng};
use crate::structure::{Beard, Extras};
use gourd_data::{BIOMES, State, info, state, strip_ns};
use gourd_world::chunk::Cells;
use gourd_world::{BlockPos, ChunkPos, Dim};
use rayon::prelude::*;
use std::sync::Arc;

enum Biomes {
    Climate(Climate),
    /// Picks by distance from the centre and the island noise.
    End {
        islands: Id,
        ids: [u16; 5],
    },
}

pub struct Terrain {
    pub dim: Dim,
    pub seed: i64,
    pub graph: Graph,
    pub heights: Heights,
    pub sea: Sea,
    density: Id,
    /// temperature, vegetation, continents, erosion, ridges
    climate: [Id; 5],
    depth: Id,
    biomes: Biomes,
    zoom: i64,
    aquifer: Option<Config>,
    material: Material,
    carvers: Vec<Carver>,
    pillars: [Arc<Stack>; 3],
    icebergs: [Arc<Stack>; 3],
    random: Positional,
}

/// A generated chunk before decoration.
pub struct Base {
    pub pos: ChunkPos,
    pub states: Vec<Arc<Cells>>,
    pub biomes: Vec<Cells>,
    /// First free y above the highest block and above the highest solid block, by `z << 4 | x`.
    pub surface: [i16; 256],
    pub floor: [i16; 256],
    /// The same above the highest block that stops movement or is a fluid.
    pub motion: [i16; 256],
    /// Every biome that occurs in the chunk.
    pub kinds: Vec<u16>,
    /// Fluids that should start flowing.
    pub flows: Vec<(i32, i32, i32)>,
    /// What came with structures; the heights above don't know about them.
    pub extras: Extras,
}

/// Whether a block counts for the ocean floor height.
pub fn blocks_motion(s: State) -> bool {
    gourd_data::block_in_tag(s, "blocks_motion_in_heightmap")
}

pub fn motion_blocking(s: State) -> bool {
    info(s).fluid != 0 || blocks_motion(s)
}

impl Terrain {
    pub fn new(dim: Dim, seed: i64) -> Self {
        let j = &WG["noise_settings"][["overworld", "nether", "end"][dim as usize]];
        let mut g = Graph::new(seed, j["legacy_random_source"] == true);
        let int = |v: &serde_json::Value| v.as_i64().unwrap() as i32;
        let (min, height) = (int(&j["noise"]["min_y"]), int(&j["noise"]["height"]));
        let heights = Heights { min, max: min + height - 1, sea: int(&j["sea_level"]) };
        let router = &j["noise_router"];
        let mut f = |k: &str| if router[k].is_null() { g.compile(&0.into()) } else { g.compile(&router[k]) };
        let density = f("final_density");
        let climate = ["temperature", "vegetation", "continents", "erosion", "ridges"].map(&mut f);
        let depth = f("depth");
        let level = f("chunk_surface_level");
        let aquifer = j["aquifers"].is_object().then(|| Config::new(&j["aquifers"], &mut g));
        let material = Material::new(&j["material_rule"], level, heights, &mut g);
        let biomes = match dim {
            Dim::Overworld => Biomes::Climate(Climate::new("overworld")),
            Dim::Nether => Biomes::Climate(Climate::new("nether")),
            Dim::End => Biomes::End {
                islands: climate[3],
                ids: ["the_end", "end_highlands", "end_midlands", "small_end_islands", "end_barrens"].map(biome_id),
            },
        };
        // every biome of a dimension has the same carvers
        let sample = ["plains", "nether_wastes", "the_end"][dim as usize];
        let carvers = &BIOMES[sample]["carvers"];
        let carvers = match carvers.as_str() {
            Some(c) => vec![c],
            None => carvers.as_array().map_or(vec![], |a| a.iter().filter_map(|c| c.as_str()).collect()),
        };
        Self {
            dim,
            seed,
            heights,
            sea: Sea { level: heights.sea, fluid: crate::data::state_of(&j["default_fluid"]).unwrap_or(state::AIR) },
            density,
            climate,
            depth,
            biomes,
            zoom: biome::zoom_seed(seed),
            aquifer,
            material,
            carvers: carvers.into_iter().filter_map(|c| Carver::load(strip_ns(c), heights)).collect(),
            pillars: ["badlands_surface", "badlands_pillar", "badlands_pillar_roof"].map(|n| g.noise(n)),
            icebergs: ["iceberg_surface", "iceberg_pillar", "iceberg_pillar_roof"].map(|n| g.noise(n)),
            random: g.random,
            graph: g,
        }
    }

    /// Random numbers that don't belong to a feature, for a chunk that is being decorated.
    pub fn region_random(&self, chunk: ChunkPos) -> Rng {
        self.graph.random.id("worldgen_region_random").positional().at(chunk.0 * 16, 0, chunk.1 * 16)
    }
    /// Biomes the dimension can have, in the order their features are numbered.
    pub fn possible_biomes(&self) -> Vec<u16> {
        match &self.biomes {
            Biomes::Climate(c) => c.biomes.clone(),
            Biomes::End { ids, .. } => ids.to_vec(),
        }
    }
    /// The nearest of some biomes, looking every 32 blocks and every 64 blocks of height.
    pub fn find_biome(&self, wanted: &[u16], from: BlockPos, radius: i32) -> Option<(u16, BlockPos)> {
        const STEP: i32 = 32;
        const RISE: i32 = 64;
        if !self.possible_biomes().iter().any(|b| wanted.contains(b)) {
            return None;
        }
        let (bottom, top) = (self.dim.min_y(), self.dim.min_y() + self.dim.sections() as i32 * 16);
        let y = from.1.clamp(bottom, top - 1);
        let below = (y - bottom) / RISE;
        let height = (below + (top - 1 - y) / RISE + 1) as usize;
        let y0 = (y - below * RISE) & !3;
        let search = |ring: i32| {
            // two whole sides of a square and what is left of the others
            let (far, long, short) = (ring * STEP, (ring * 2 + 1) as usize, (ring * 2 - 1).max(0) as usize);
            let side = |x: i32, z: i32, nx: usize, nz: usize| Vol {
                size: [nx, height, nz],
                min: [(from.0 + x) & !3, y0, (from.2 + z) & !3],
                step: [STEP, RISE, STEP],
            };
            let mut sides = vec![side(-far, -far, long, 1)];
            if ring > 0 {
                sides.push(side(-far, far, long, 1));
                sides.push(side(-far, STEP - far, 1, short));
                sides.push(side(far, STEP - far, 1, short));
            }
            let mut best: Option<(i64, u16, BlockPos)> = None;
            for v in &sides {
                let cells = self.cells(v, &mut Scratch::default());
                for (i, b) in cells.iter().enumerate().filter(|(_, b)| wanted.contains(b)) {
                    let (iy, column) = (i % height, i / height);
                    let p = (v.x(column / v.size[2]), v.y(iy), v.z(column % v.size[2]));
                    let d = |a: i32, b: i32| (a as i64 - b as i64).pow(2);
                    let d = d(p.0, from.0) + d(p.1, from.1) + d(p.2, from.2);
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, *b, p));
                    }
                }
            }
            best.map(|(_, b, p)| (b, p))
        };
        // commands in functions have to wait for the answer, and a biome that isn't there takes the longest; nearby ones
        // are found before other threads are awake
        const NEAR: i32 = 8;
        let rings = radius / STEP;
        (0..=rings.min(NEAR)).find_map(search).or_else(|| (NEAR + 1..rings + 1).into_par_iter().with_max_len(1).find_map_first(search))
    }
    /// The climate of a column: temperature, vegetation, continents, erosion, ridges.
    pub fn climate(&self, x: i32, z: i32, s: &mut Scratch) -> [f32; 5] {
        self.climate.map(|c| self.graph.at(c, [x, 0, z], s))
    }

    /// Biome of the 4x4x4 cell a block is in.
    pub fn biome_at(&self, (x, y, z): (i32, i32, i32)) -> u16 {
        self.cells(&Vol { size: [1; 3], min: [x & !3, y & !3, z & !3], step: [4; 3] }, &mut Scratch::default())[0]
    }
    /// Biomes of a square of 4x4 cells at height 0, by z, then x.
    pub fn biome_map(&self, [x, z]: [i32; 2], size: usize) -> Vec<u16> {
        let v = Vol { size: [size, 1, size], min: [x * 4, 0, z * 4], step: [4; 3] };
        let cells = self.cells(&v, &mut Scratch::default());
        (0..size * size).map(|i| cells[(i % size) * size + i / size]).collect()
    }
    /// What fills a column that nothing has been built on; `SOLID` for all kinds of ground.
    pub fn column_at(&self, x: i32, z: i32, s: &mut Scratch) -> Vec<State> {
        let min = self.heights.min;
        let height = (self.heights.max - min + 1) as usize;
        let v = Vol::blocks([1, height, 1], [x, min, z]);
        let density = self.graph.sample(self.density, &v, s);
        let mut aquifer = Aquifer::new(&self.graph, self.aquifer.as_ref(), self.sea, &v, s);
        density.iter().enumerate().map(|(y, d)| aquifer.at(x, min + y as i32, z, *d as f64, s)).collect()
    }
    /// First free y above such a column, and above its ground.
    pub fn tops_at(&self, x: i32, z: i32, s: &mut Scratch) -> [i32; 2] {
        let c = self.column_at(x, z, s);
        let top = |test: fn(State) -> bool| c.iter().rposition(|b| test(*b)).map_or(self.heights.min, |y| self.heights.min + y as i32 + 1);
        [top(|b| b != state::AIR), top(|b| b == SOLID)]
    }

    /// Biomes of 4x4x4 cells ordered x, z, y.
    pub(crate) fn cells(&self, v: &Vol, s: &mut Scratch) -> Vec<u16> {
        let mut out = Vec::with_capacity(v.len());
        match &self.biomes {
            Biomes::Climate(c) => {
                let flat = Vol { size: [v.size[0], 1, v.size[2]], min: [v.min[0], 0, v.min[2]], step: v.step };
                let maps = self.climate.map(|c| self.graph.sample(c, &flat, s));
                let depth = self.graph.sample(self.depth, v, s);
                for i in 0..flat.len() {
                    let d = &depth[i * v.size[1]..][..v.size[1]];
                    c.column(std::array::from_fn(|a| maps[a][i]), d.iter().copied(), |b| out.push(b));
                }
            }
            Biomes::End { islands, ids } => {
                for x in 0..v.size[0] {
                    for z in 0..v.size[2] {
                        let (cx, cz) = ((v.x(x) >> 4) as i64, (v.z(z) >> 4) as i64);
                        let b = if cx * cx + cz * cz <= 4096 {
                            0
                        } else {
                            let h = self.graph.at(*islands, [(cx as i32 * 2 + 1) * 8, 0, (cz as i32 * 2 + 1) * 8], s);
                            match h {
                                h if h > 0.25 => 1,
                                h if h >= -0.0625 => 2,
                                h if h < -0.21875 => 3,
                                _ => 4,
                            }
                        };
                        out.resize(out.len() + v.size[1], ids[b]);
                    }
                }
            }
        }
        out
    }

    /// Per block biomes of the sections of a chunk.
    pub(crate) fn biomes(&self, (cx, cz): ChunkPos, s: &mut Scratch) -> Vec<Cells> {
        let n = self.dim.sections();
        let v = Vol { size: [6, n * 4 + 2, 6], min: [cx * 16 - 4, self.dim.min_y() - 4, cz * 16 - 4], step: [4; 3] };
        let cells = self.cells(&v, s);
        let first = cells[0];
        if cells.iter().all(|c| *c == first) {
            return vec![Cells::Uniform(first); n];
        }
        let mut wobbles: Vec<Option<[f64; 3]>> = vec![None; cells.len()];
        let mut out = vec![];
        for section in 0..n {
            // corner of the cell group whose centres surround a block
            let mut dense = Box::new([0u16; 4096]);
            let mut uniform = true;
            for qx in 0..5usize {
                for qz in 0..5usize {
                    for qy in 0..5usize {
                        let corner = |i: usize| v.index(qx + (i >> 2 & 1), section * 4 + qy + (i >> 1 & 1), qz + (i & 1));
                        let b = cells[corner(0)];
                        let same = (1..8).all(|i| cells[corner(i)] == b);
                        let span = |q: usize| (q * 4).saturating_sub(2)..(q * 4 + 2).min(16);
                        for x in span(qx) {
                            for z in span(qz) {
                                for y in span(qy) {
                                    let mut b = b;
                                    if !same {
                                        let f = [x, y, z].map(|c| ((c + 2) & 3) as f64 / 4.0);
                                        let mut best = f64::INFINITY;
                                        for i in 0..8 {
                                            let at = corner(i);
                                            let w = *wobbles[at].get_or_insert_with(|| {
                                                let (ix, iy, iz) = (qx + (i >> 2 & 1), section * 4 + qy + (i >> 1 & 1), qz + (i & 1));
                                                biome::wobble(self.zoom, v.x(ix) >> 2, v.y(iy) >> 2, v.z(iz) >> 2)
                                            });
                                            let d = (f[0] - (i >> 2 & 1) as f64 + w[0]).powi(2)
                                                + (f[1] - (i >> 1 & 1) as f64 + w[1]).powi(2)
                                                + (f[2] - (i & 1) as f64 + w[2]).powi(2);
                                            if d < best {
                                                best = d;
                                                b = cells[at];
                                            }
                                        }
                                    }
                                    dense[y << 8 | z << 4 | x] = b;
                                    uniform &= b == dense[0];
                                }
                            }
                        }
                    }
                }
            }
            out.push(if uniform && dense.iter().all(|b| *b == dense[0]) { Cells::Uniform(dense[0]) } else { Cells::Dense(dense) });
        }
        out
    }

    fn mask(&self, pos: ChunkPos) -> Mask {
        let mut m = Mask::new(self.heights, pos);
        let mut r = Rng::legacy(0);
        for sx in pos.0 - carver::RANGE..=pos.0 + carver::RANGE {
            for sz in pos.1 - carver::RANGE..=pos.1 + carver::RANGE {
                for (i, c) in self.carvers.iter().enumerate() {
                    r.set_large_feature_seed(self.seed.wrapping_add(i as i64), sx, sz);
                    c.carve(&mut r, (sx, sz), &mut m);
                }
            }
        }
        m
    }

    pub fn base(&self, pos: ChunkPos, beard: Option<&Beard>) -> Base {
        let s = &mut Scratch::default();
        let biomes = self.biomes(pos, s);
        let mut kinds: Vec<u16> = vec![];
        for b in &biomes {
            match b {
                Cells::Uniform(b) => kinds.push(*b),
                b => kinds.extend(b.iter()),
            }
            kinds.sort_unstable();
            kinds.dedup();
        }
        let (x0, z0) = (pos.0 * 16, pos.1 * 16);
        let min = self.heights.min;
        let height = (self.heights.max - min + 1) as usize;
        let v = Vol::blocks([16, height, 16], [x0, min, z0]);
        let mut density = self.graph.sample(self.density, &v, s);
        if let Some(b) = beard {
            let d = std::rc::Rc::make_mut(&mut density);
            for x in 0..16 {
                for z in 0..16 {
                    let (bx, bz) = (x0 + x as i32, z0 + z as i32);
                    for y in b.reach.min[1].max(min)..=b.reach.max[1].min(self.heights.max) {
                        d[v.index(x, (y - min) as usize, z)] += b.at(bx, y, bz);
                    }
                }
            }
        }
        let mut aquifer = Aquifer::new(&self.graph, self.aquifer.as_ref(), self.sea, &v, s);
        let mask = self.mask(pos);

        // topmost index with anything in it, for every column
        let mut tops = [-1i32; 256];
        for x in 0..16 {
            for z in 0..16 {
                let d = &density[v.index(x, 0, z)..][..height];
                let top = (0..height).rev().find(|&y| aquifer.at(x0 + x as i32, min + y as i32, z0 + z as i32, d[y] as f64, s) != state::AIR);
                tops[x << 4 | z] = top.map_or(-1, |t| t as i32);
            }
        }
        let highest = (*tops.iter().max().unwrap() + 1).max(1) as usize;
        let volume = Vol::blocks([16, highest, 16], v.min);
        let biome_at = |x: i32, y: i32, z: i32| {
            let y = (y - self.dim.min_y()).clamp(0, self.dim.height() - 1);
            biomes[(y >> 4) as usize].get(((y & 15) << 8 | (z & 15) << 4 | x & 15) as usize)
        };
        let rule = self.material.rule.prune(&kinds);
        // the painter only shares the memory of volumes with the aquifer
        let mut paint_scratch = Scratch::default();
        let mut p = Painter::new(&self.material, &self.graph, &mut paint_scratch, rule, volume, &biome_at);
        let base_y = (min - self.dim.min_y()) as usize;
        let mut blocks = vec![state::AIR; self.dim.sections() * 4096];
        let mut flows = vec![];
        let (badlands, frozen, deep_frozen) =
            (gourd_data::biome::ERODED_BADLANDS, gourd_data::biome::FROZEN_OCEAN, gourd_data::biome::DEEP_FROZEN_OCEAN);
        let mut column = vec![(state::AIR, false); height];
        for x in 0..16usize {
            for z in 0..16usize {
                let (bx, bz) = (x0 + x as i32, z0 + z as i32);
                let mut top = tops[x << 4 | z];
                let d = &density[v.index(x, 0, z)..][..height];
                column.fill((state::AIR, false));
                for y in 0..=top {
                    let c = aquifer.at(bx, min + y, bz, d[y as usize] as f64, s);
                    column[y as usize] = (c, c != state::AIR && c != SOLID && aquifer.flowing);
                }
                let t = |x: usize, z: usize| tops[x << 4 | z];
                let gradient = (t((x + 1).min(15), z) - t(x.saturating_sub(1), z), t(x, (z + 1).min(15)) - t(x, z.saturating_sub(1)));
                let start = min + top + 1;
                let surface = biome_at(bx, start, bz);
                if surface == badlands {
                    top = self.raise_badlands(&mut column, top, bx, bz);
                }
                p.column(bx, bz, gradient);
                let at = |y: i32| (y as usize + base_y) << 8 | z << 4 | x;
                let (mut depth, mut water, mut ceiling, mut opened) = (0, i32::MIN, i32::MAX, false);
                for y in (0..=top).rev() {
                    let by = min + y;
                    let carved = mask.any && mask.get(x, by, z);
                    let (c, flowing) = column[y as usize];
                    if c == state::AIR {
                        (depth, water) = (0, i32::MIN);
                        opened &= carved;
                        continue;
                    }
                    if c != SOLID {
                        if water == i32::MIN {
                            water = by + 1;
                        }
                        blocks[at(y)] = c;
                        if flowing {
                            flows.push((bx, by, bz));
                        }
                        opened &= carved;
                        continue;
                    }
                    if y <= ceiling {
                        ceiling = (0..y).rev().find(|i| column[*i as usize].0 != SOLID).map_or(-32512, |i| i + 1);
                    }
                    depth += 1;
                    let mut b = p.block(by, depth, y - ceiling + 1, water);
                    if carved && !b.is_some_and(|b| gourd_data::block_in_tag(b, "uncarvable")) {
                        let c = aquifer.at(bx, by, bz, 0.0, s);
                        if c != SOLID {
                            opened |= depth == 1;
                            blocks[at(y)] = c;
                            if c != state::AIR && aquifer.flowing {
                                flows.push((bx, by, bz));
                            }
                            continue;
                        }
                    }
                    if opened {
                        if b == Some(state::DIRT) {
                            b = p.block(by, 1, y - ceiling + 1, water);
                        }
                        opened = false;
                    }
                    if let Some(b) = b {
                        blocks[at(y)] = b;
                    }
                }
                if surface == frozen || surface == deep_frozen {
                    let min_surface = p.min_surface;
                    self.icebergs(surface, min_surface, bx, bz, start, |y, b| {
                        if y < min || y > self.heights.max || b.is_some() && mask.get(x, y, z) {
                            return state::AIR;
                        }
                        let i = at(y - min);
                        if let Some(b) = b {
                            blocks[i] = b;
                        }
                        blocks[i]
                    });
                }
            }
        }

        let mut surface = [self.dim.min_y() as i16; 256];
        let mut floor = surface;
        let mut motion = surface;
        for i in 0..256 {
            let mut y = self.dim.height();
            let (mut seen, mut stopped) = (false, false);
            while y > 0 {
                let b = blocks[((y - 1) as usize) << 8 | i];
                if b != state::AIR {
                    if !seen {
                        surface[i] = (y + self.dim.min_y()) as i16;
                        seen = true;
                    }
                    if !stopped && motion_blocking(b) {
                        motion[i] = (y + self.dim.min_y()) as i16;
                        stopped = true;
                    }
                    if info(b).fluid == 0 || blocks_motion(b) {
                        floor[i] = (y + self.dim.min_y()) as i16;
                        break;
                    }
                }
                y -= 1;
            }
        }
        let states = blocks
            .chunks_exact(4096)
            .map(|c| Arc::new(if c.iter().all(|b| *b == c[0]) { Cells::Uniform(c[0]) } else { Cells::Dense(Box::new(c.try_into().unwrap())) }))
            .collect();
        Base { pos, states, biomes, surface, floor, motion, kinds, flows, extras: Extras::default() }
    }

    /// Hoodoos: thin pillars standing on eroded badlands. Returns the new top.
    fn raise_badlands(&self, column: &mut [(State, bool)], top: i32, x: i32, z: i32) -> i32 {
        let (fx, fz) = (x as f64, z as f64);
        let [surface, pillar, roof] = &self.pillars;
        let height = ((surface.get(fx, 0.0, fz) as f64) * 8.25).abs().min((pillar.get(fx * 0.2, 0.0, fz * 0.2) * 15.0) as f64);
        if height <= 0.0 {
            return top;
        }
        let limit = (roof.get(fx * 0.75, 0.0, fz * 0.75) as f64 * 1.5).abs();
        let end = 64.0 + (height * height * 2.5).min((limit * 50.0).ceil() + 24.0);
        let start = (end.floor() as i32 - self.heights.min).min(column.len() as i32 - 1);
        if top + 1 > start {
            return top;
        }
        for y in (0..=start).rev() {
            match column[y as usize].0 {
                SOLID => break,
                state::WATER => return top,
                _ => {}
            }
        }
        for y in (0..=start).rev() {
            if column[y as usize].0 != state::AIR {
                break;
            }
            column[y as usize] = (SOLID, false);
        }
        start.max(top)
    }

    /// Icebergs in a frozen ocean column. `edit` reads a block, or writes one when given.
    fn icebergs(&self, biome: u16, min_surface: i32, x: i32, z: i32, height: i32, mut edit: impl FnMut(i32, Option<State>) -> State) {
        let (fx, fz) = (x as f64, z as f64);
        let sea = self.heights.sea;
        let [surface, pillar, roof] = &self.icebergs;
        let size = ((surface.get(fx, 0.0, fz) as f64) * 8.25).abs().min((pillar.get(fx * 1.28, 0.0, fz * 1.28) * 15.0) as f64);
        if size <= 1.8 {
            return;
        }
        let limit = (roof.get(fx * 1.17, 0.0, fz * 1.17) as f64 * 1.5).abs();
        let mut top = (size * size * 1.2).min((limit * 40.0).ceil() + 14.0);
        if biome::temperature(biome, x, sea, z, sea) > 0.1 {
            top -= 2.0;
        }
        if top <= 2.0 {
            return;
        }
        let bottom = (sea as f64 - top - 7.0) as i32;
        let top = (top + sea as f64) as i32;
        let mut r = self.random.at(x, 0, z);
        let snow = 2 + r.int(4);
        let snow_from = sea + 18 + r.int(10);
        let mut depth = 0;
        for y in (min_surface..=height.max(top + 1)).rev() {
            let b = edit(y, None);
            let place = b == state::AIR && y < top && r.double() > 0.01 || b == state::WATER && y > bottom && y < sea && r.double() > 0.15;
            if place {
                if depth <= snow && y > snow_from {
                    edit(y, Some(state::SNOW_BLOCK));
                    depth += 1;
                } else {
                    edit(y, Some(state::PACKED_ICE));
                }
            }
        }
    }
}

impl Base {
    pub fn biome(&self, min_y: i32, x: i32, y: i32, z: i32) -> u16 {
        let y = (y - min_y).clamp(0, self.biomes.len() as i32 * 16 - 1);
        self.biomes[(y >> 4) as usize].get(((y & 15) << 8 | (z & 15) << 4 | x & 15) as usize)
    }
}
