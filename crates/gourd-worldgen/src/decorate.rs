//! Puts features on the terrain. Each chunk decorates the 3x3 chunks around it on its own, and a finished chunk is the sum of
//! what its neighbours did to it, so the result does not depend on the order in which chunks are made.
use crate::biome;
use crate::data::WG;
use crate::features::is_double_plant;
use crate::placement::{Loader, Placed};
use crate::region::{Diff, Region, UP, above, below};
use crate::rng::Rng;
use crate::terrain::{Base, Terrain, motion_blocking};
use gourd_data::{BIOMES, State, block_in_tag, block_of, flag, info, prop, state, strip_ns, with};
use gourd_world::chunk::Cells;
use gourd_world::{BlockPos, Chunk, Section};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// All features of a dimension.
pub struct Decorations {
    /// Per step, in the order they are placed.
    steps: Vec<Vec<Option<Arc<Placed>>>>,
    /// Per biome id: numbers of its features in every step.
    biomes: HashMap<u16, Vec<Vec<usize>>>,
}

/// Runs after everything else, on the finished chunk.
const LAST: &str = "freeze_top_layer";

fn feature_names(biome: u16) -> Vec<Vec<&'static str>> {
    let name = gourd_data::name_of("worldgen/biome", biome);
    let steps = BIOMES[name]["features"].as_array();
    steps
        .map(|s| {
            s.iter()
                .map(|s| match s.as_str() {
                    Some(one) => vec![strip_ns(one)],
                    None => s.as_array().map_or(vec![], |a| a.iter().filter_map(|f| f.as_str()).map(strip_ns).collect()),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Orders features so that every biome's own order is kept. A node is (step, number of first appearance).
fn sort(biomes: &[Vec<Vec<&'static str>>]) -> Vec<Vec<&'static str>> {
    type Node = (usize, usize);
    let mut numbers: HashMap<&str, usize> = HashMap::new();
    let mut names = vec![];
    let mut next: BTreeMap<Node, BTreeSet<Node>> = BTreeMap::new();
    for steps in biomes {
        let mut flat = vec![];
        for (step, features) in steps.iter().enumerate() {
            for f in features {
                let n = *numbers.entry(f).or_insert_with(|| {
                    names.push(*f);
                    names.len() - 1
                });
                flat.push((step, n));
            }
        }
        for (i, node) in flat.iter().enumerate() {
            next.entry(*node).or_default().extend(flat.get(i + 1));
        }
    }
    fn visit(n: Node, next: &BTreeMap<Node, BTreeSet<Node>>, seen: &mut BTreeSet<Node>, out: &mut Vec<Node>) {
        if seen.insert(n) {
            next[&n].iter().for_each(|c| visit(*c, next, seen, out));
            out.push(n);
        }
    }
    let (mut seen, mut out) = (BTreeSet::new(), vec![]);
    next.keys().for_each(|n| visit(*n, &next, &mut seen, &mut out));
    let steps = biomes.iter().map(|b| b.len()).max().unwrap_or(0);
    (0..steps).map(|s| out.iter().rev().filter(|n| n.0 == s).map(|n| names[n.1]).collect()).collect()
}

impl Decorations {
    pub fn new(t: &Terrain) -> Self {
        let ids = t.possible_biomes();
        let features: Vec<_> = ids.iter().map(|b| feature_names(*b)).collect();
        let order = sort(&features);
        let count = gourd_data::registry("worldgen/biome").len();
        let steps = order
            .iter()
            .map(|names| {
                names
                    .iter()
                    .map(|name| {
                        let mut has = vec![false; count];
                        for (id, f) in ids.iter().zip(&features) {
                            has[*id as usize] = f.iter().flatten().any(|f| f == name);
                        }
                        let l = Loader { heights: t.heights, seed: t.seed, biomes: Some(has.into()) };
                        let placed = if *name == LAST { None } else { l.placed(&(*name).into()) };
                        if placed.is_none() && *name != LAST {
                            tracing::trace!("skipping feature {name}, known: {}", !WG["placed_feature"][name].is_null());
                        }
                        placed
                    })
                    .collect()
            })
            .collect();
        let number = |step: usize, name: &str| order[step].iter().position(|n| *n == name);
        let biomes = ids
            .iter()
            .zip(&features)
            .map(|(id, f)| (*id, f.iter().enumerate().map(|(s, f)| f.iter().filter_map(|f| number(s, f)).collect()).collect()))
            .collect();
        Self { steps, biomes }
    }

    /// Features that can't be built.
    #[cfg(test)]
    pub fn missing(&self, t: &Terrain) -> Vec<&'static str> {
        let features: Vec<_> = t.possible_biomes().iter().map(|b| feature_names(*b)).collect();
        let order = sort(&features);
        order.iter().zip(&self.steps).flat_map(|(n, p)| n.iter().zip(p).filter(|e| e.1.is_none() && *e.0 != LAST).map(|e| *e.0)).collect()
    }

    /// Decorates the middle chunk. `bases` are ordered by z, then x.
    pub fn run(&self, t: &Terrain, bases: &[Arc<Base>; 9]) -> [Diff; 9] {
        let center = bases[4].pos;
        let origin = (center.0 * 16, t.heights.min, center.1 * 16);
        let random = t.graph.random.id("worldgen_region_random").positional().at(origin.0, 0, origin.2);
        let mut w = Region::new(center, t.heights, t.dim.min_y(), bases, random);
        let mut r = Rng::decoration();
        let seed = r.set_decoration_seed(t.seed, origin.0, origin.2);
        let mut kinds: Vec<u16> = bases.iter().flat_map(|b| b.kinds.iter().copied()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let built = &bases[4].extras.features;
        for (step, features) in self.steps.iter().enumerate() {
            for (_, index, features) in built.iter().filter(|b| b.0 == step) {
                r.set_feature_seed(seed, *index, step);
                for (f, p) in features {
                    f.place(&mut w, &mut r, *p);
                }
            }
            let mut wanted = vec![false; features.len()];
            for b in &kinds {
                if let Some(s) = self.biomes.get(b).and_then(|b| b.get(step)) {
                    s.iter().for_each(|n| wanted[*n] = true);
                }
            }
            for (n, f) in features.iter().enumerate() {
                if let (true, Some(f)) = (wanted[n], f) {
                    r.set_feature_seed(seed, n, step);
                    f.place(&mut w, &mut r, origin);
                }
            }
        }
        w.finish()
    }
}

/// Neighbours in the order their changes are applied.
pub const AROUND: [(i32, i32); 8] = [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)];

/// Adds the changes of the chunk itself and of its neighbours to the bare terrain.
pub fn finish(t: &Terrain, base: &Base, own: &Diff, others: [&Diff; 8]) -> Chunk {
    let mut c = Chunk::new(t.dim, base.pos);
    let mut cells: Vec<Cells> = base.states.iter().map(|s| (**s).clone()).collect();
    let split = |i: u32| ((i >> 12) as usize, (i & 4095) as usize);
    for (i, s) in &own.blocks {
        let (section, i) = split(*i);
        cells[section].set(i, *s);
    }
    let mut touched = vec![];
    for d in others {
        for (at, new) in &d.blocks {
            let (section, i) = split(*at);
            let (now, bare) = (cells[section].get(i), base.states[section].get(i));
            // where two chunks built at the same place, trunks win over plants and leaves
            let solid = info(*new).is(flag::SOLID) && !block_in_tag(*new, "leaves");
            let soft = info(now).is(flag::REPLACEABLE) || info(now).collision == 0 || block_in_tag(now, "leaves");
            if now == bare || solid && soft {
                cells[section].set(i, *new);
                touched.push(*at);
            }
        }
    }
    c.sections = cells.into_iter().zip(&base.biomes).map(|(states, b)| Section { states, biomes: b.clone() }).collect();
    let (x0, z0, min) = (base.pos.0 * 16, base.pos.1 * 16, t.dim.min_y());
    let place = |at: u32| (x0 + (at & 15) as i32, min + (at >> 8) as i32, z0 + (at >> 4 & 15) as i32);
    for at in touched {
        repair(&mut c, place(at));
    }
    for (p, be) in &base.extras.entities {
        let i = |c: &Cells| c.get(((p.1 & 15) << 8 | (p.2 & 15) << 4 | p.0 & 15) as usize);
        let section = ((p.1 - min) >> 4) as usize;
        if i(&c.sections[section].states) == i(&base.states[section]) {
            c.block_entities.insert(*p, be.clone());
        }
    }
    for d in std::iter::once(own).chain(others) {
        for ((x, y, z), be) in &d.entities {
            // a neighbour may have built over it
            if block_entity_fits(c.get(*x, *y, *z), be.kind) {
                c.block_entities.insert((*x, *y, *z), be.clone());
            }
        }
    }
    c.entities = base.extras.mobs.iter().chain(&own.mobs).cloned().collect();
    let flows = std::iter::once(own).chain(others).flat_map(|d| &d.flows);
    c.flows = base.flows.iter().chain(flows).copied().filter(|(x, y, z)| info(c.get(*x, *y, *z)).fluid_source()).collect();
    if t.dim == gourd_world::Dim::Overworld {
        freeze(&mut c, t.heights.sea);
    }
    c
}

fn block_entity_fits(s: State, kind: u16) -> bool {
    use gourd_data::block_entity as be;
    match block_of(s).name {
        "chest" => kind == be::CHEST,
        "spawner" => kind == be::MOB_SPAWNER,
        "bee_nest" => kind == be::BEEHIVE,
        "end_gateway" => kind == be::END_GATEWAY,
        _ => false,
    }
}

/// Removes plants that lost their ground or their other half where the work of two chunks met.
fn repair(c: &mut Chunk, p: BlockPos) {
    let get = |c: &Chunk, p: BlockPos| c.get(p.0, p.1, p.2);
    let mut q = p;
    loop {
        let s = get(c, q);
        let half = is_double_plant(s).then(|| prop(s, "half"));
        let broken = match half {
            Some(Some("lower")) => block_of(get(c, above(q))).id != block_of(s).id,
            Some(_) => block_of(get(c, below(q))).id != block_of(s).id,
            None => false,
        };
        let plant = info(s).collision == 0 && !info(s).is(flag::AIR) && !matches!(block_of(s).class, "LiquidBlock");
        let hovering = plant && info(get(c, below(q))).is(flag::AIR) && grows_from_ground(s);
        if !broken && !hovering {
            if q == p {
                q = above(p);
                continue;
            }
            return;
        }
        let new = if info(s).fluid_kind() == 1 { state::WATER } else { state::AIR };
        c.set(q.0, q.1, q.2, new);
        q = above(q);
    }
}

fn grows_from_ground(s: State) -> bool {
    matches!(
        block_of(s).class,
        "TallGrassBlock"
            | "FlowerBlock"
            | "DoublePlantBlock"
            | "TallFlowerBlock"
            | "FlowerBedBlock"
            | "LeafLitterBlock"
            | "MushroomBlock"
            | "BushBlock"
            | "SweetBerryBushBlock"
            | "FireflyBushBlock"
            | "SugarCaneBlock"
            | "DryVegetationBlock"
            | "ShortDryGrassBlock"
            | "TallDryGrassBlock"
            | "NetherRootsBlock"
            | "NetherSproutsBlock"
            | "NetherFungusBlock"
            | "SeagrassBlock"
            | "TallSeagrassBlock"
            | "EyeblossomBlock"
    )
}

/// Ice on cold water and snow on cold ground.
fn freeze(c: &mut Chunk, sea: i32) {
    let snow = block_of(state::SNOW).id;
    let (x0, z0) = (c.pos.0 * 16, c.pos.1 * 16);
    for i in 0..256 {
        let (x, z) = (x0 + (i & 15), z0 + (i >> 4));
        let y = c.height(x, z, motion_blocking);
        let biome = c.biome(x, y, z);
        if biome::info(biome).temperature > 1.5 {
            continue;
        }
        let ground = c.get(x, y - 1, z);
        if block_of(ground).name == "water" && info(ground).fluid_source() && biome::cold(biome, x, y - 1, z, sea) {
            c.set(x, y - 1, z, state::ICE);
        }
        let here = c.get(x, y, z);
        if biome::info(biome).precipitation && biome::cold(biome, x, y, z, sea) && (info(here).is(flag::AIR) || info(here).block == snow) {
            let ground = c.get(x, y - 1, z);
            let holds = !block_in_tag(ground, "cannot_support_snow_layer")
                && (block_in_tag(ground, "support_override_snow_layer") || info(ground).face_sturdy(UP));
            if holds {
                c.set(x, y, z, state::SNOW);
                c.set(x, y - 1, z, with(ground, "snowy", "true"));
            }
        }
    }
}
