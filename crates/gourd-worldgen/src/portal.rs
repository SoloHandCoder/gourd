//! Ruined portals.
use crate::biome;
use crate::blocks::Set;
use crate::data::state_named;
use crate::providers::float;
use crate::region::{HORIZONTAL, Height, NAMES, add, step};
use crate::rng::Rng;
use crate::ruins::{Whole, get, skip};
use crate::sketch::Sketch;
use crate::structure::{Context, Piece, Plan};
use crate::template::{Bounds, Change, Flip, Options, Place, Pose, Process, Template};
use gourd_data::{State, block_in_tag, block_of, flag, info, prop, state, with};
use gourd_world::BlockPos;
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    Land,
    Buried,
    OceanFloor,
    Mountain,
    Underground,
    Nether,
}

/// One of the ways a portal can look.
#[derive(Clone)]
struct Setup {
    spot: Spot,
    air: f32,
    moss: f32,
    overgrown: bool,
    vines: bool,
    can_be_cold: bool,
    blackstone: bool,
    weight: f32,
}

pub struct Portal {
    setups: Vec<Setup>,
}

impl Portal {
    pub fn parse(j: &Value) -> Option<Self> {
        let setup = |j: &Value| {
            Some(Setup {
                spot: match j["placement"].as_str()? {
                    "on_land_surface" => Spot::Land,
                    "partly_buried" => Spot::Buried,
                    "on_ocean_floor" => Spot::OceanFloor,
                    "in_mountain" => Spot::Mountain,
                    "underground" => Spot::Underground,
                    "in_nether" => Spot::Nether,
                    _ => return None,
                },
                air: float(&j["air_pocket_probability"]),
                moss: float(&j["mossiness"]),
                overgrown: j["overgrown"] == true,
                vines: j["vines"] == true,
                can_be_cold: j["can_be_cold"] == true,
                blackstone: j["replace_with_blackstone"] == true,
                weight: float(&j["weight"]),
            })
        };
        Some(Self { setups: j["setups"].as_array()?.iter().map(setup).collect::<Option<_>>()? })
    }
    fn pick(&self, r: &mut Rng) -> Option<&Setup> {
        if self.setups.len() == 1 {
            return self.setups.first();
        }
        let total: f32 = self.setups.iter().map(|s| s.weight).sum();
        let mut n = r.float();
        self.setups.iter().find(|s| {
            n -= s.weight / total;
            n < 0.0
        })
    }
}

impl Plan for Portal {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let setup = self.pick(r)?.clone();
        let air = setup.air == 1.0 || setup.air > 0.0 && r.float() < setup.air;
        let (kind, count) = if r.float() < 0.05 { ("giant_portal", 3) } else { ("portal", 10) };
        let template = get(format!("ruined_portal/{kind}_{}", 1 + r.int(count)))?;
        let turns = r.int(4);
        let flip = if r.float() < 0.5 { Flip::None } else { Flip::WestEast };
        let pivot = (template.size[0] / 2, 0, template.size[2] / 2);
        let mut pose = Pose { at: (c.chunk.0 * 16, 0, c.chunk.1 * 16), turn: turns, flip, pivot };
        let b = pose.bounds(template.size);
        pose.at.1 = find_height(c, r, setup.spot, air, &b);
        if !c.fits(pose.at) {
            return None;
        }
        let (x, y, z) = pose.at;
        let cold = setup.can_be_cold && biome::cold(c.t.biome_at(pose.at), x, y, z, c.t.heights.sea);
        let ruin = Ruin { template, pose, bounds: b.shift((0, y, 0)), setup, air, cold };
        Some(vec![Whole::piece("rupo", ruin.bounds, 16, move |w, r| ruin.draw(w, r))])
    }
}

/// Goes down until three corners stand on something.
fn find_height(c: &Context, r: &mut Rng, spot: Spot, air: bool, b: &Bounds) -> i32 {
    let mid = |a: usize| b.min[a] + (b.max[a] - b.min[a] + 1) / 2;
    let (x, z) = (mid(0), mid(2));
    let surface = if spot == Spot::OceanFloor { c.floor(x, z) } else { c.surface(x, z) } - 1;
    let lowest = c.t.dim.min_y() + 15;
    let roof = surface - b.height();
    let mut between = |lo: i32, hi: i32| if lo < hi { r.range(lo, hi) } else { hi };
    let mut y = match spot {
        Spot::Land | Spot::OceanFloor => surface,
        Spot::Mountain => between(70, roof),
        Spot::Underground => between(lowest, roof),
        Spot::Buried => roof + r.range(2, 8),
        Spot::Nether if air => r.range(32, 100),
        Spot::Nether if r.float() < 0.5 => r.range(27, 29),
        Spot::Nether => r.range(29, 100),
    };
    let corners = [(b.min[0], b.min[2]), (b.max[0], b.min[2]), (b.min[0], b.max[2]), (b.max[0], b.max[2])].map(|(x, z)| c.column(x, z));
    while y > lowest {
        let holds = |column: &&Vec<State>| {
            let s = column.get((y - c.t.heights.min) as usize).copied().unwrap_or(state::AIR);
            s != state::AIR && (spot != Spot::OceanFloor || info(s).fluid == 0)
        };
        if corners.iter().filter(holds).count() >= 3 {
            break;
        }
        y -= 1;
    }
    y
}

struct Ruin {
    template: Arc<Template>,
    pose: Pose,
    bounds: Bounds,
    setup: Setup,
    air: bool,
    cold: bool,
}

impl Ruin {
    fn draw(&self, w: &mut Sketch, r: &mut Rng) {
        let lava = match (self.setup.spot, self.cold) {
            (Spot::OceanFloor, _) => Change::simple(state::LAVA, 1.0, state::MAGMA_BLOCK),
            (_, true) => Change::simple(state::LAVA, 1.0, state::NETHERRACK),
            _ => Change::simple(state::LAVA, 0.2, state::MAGMA_BLOCK),
        };
        let mut rules = vec![Change::simple(state::GOLD_BLOCK, 0.3, state::AIR), lava];
        if !self.cold {
            rules.push(Change::simple(state::NETHERRACK, 0.07, state::MAGMA_BLOCK));
        }
        let moss = self.setup.moss;
        let mut steps = vec![
            skip(!self.air),
            Process::Rules(rules),
            Process::Own(Box::new(move |r, s, _| weather(r, s, moss))),
            Process::Protect(Set::tag("features_cannot_replace")),
            Process::Own(Box::new(|_, s, old| {
                let drowns = info(old).block == info(state::LAVA).block && !info(s).is(flag::FULL_COLLISION);
                if drowns { state::LAVA } else { s }
            })),
        ];
        if self.setup.blackstone {
            steps.push(Process::Own(Box::new(|_, s, _| blacken(s))));
        }
        let o = Options { steps: &steps, clip: w.clip, water: true, center: self.pose.at, shared: false, seed: w.t.seed, known: false, mobs: false };
        self.template.place(w, r, self.pose, &o);
        self.spread(w, r);
        let b = self.bounds;
        for x in b.min[0] + 1..b.max[0] {
            for z in b.min[2] + 1..b.max[2] {
                if w.get((x, b.min[1], z)) == state::NETHERRACK {
                    self.drip(w, r, (x, b.min[1] - 1, z));
                }
            }
        }
        if !self.setup.vines && !self.setup.overgrown {
            return;
        }
        for z in b.min[2]..=b.max[2] {
            for y in b.min[1]..=b.max[1] {
                for x in b.min[0]..=b.max[0] {
                    if self.setup.vines {
                        hang_vine(w, r, (x, y, z));
                    }
                    if self.setup.overgrown {
                        grow_leaves(w, r, (x, y, z));
                    }
                }
            }
        }
    }
    /// The nether leaks into the ground around.
    fn spread(&self, w: &mut Sketch, r: &mut Rng) {
        const CHANCE: [f32; 14] = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.9, 0.9, 0.8, 0.7, 0.6, 0.4, 0.2];
        let b = self.bounds;
        let size = |a: usize| b.max[a] - b.min[a] + 1;
        let (cx, cz) = (b.min[0] + size(0) / 2, b.min[2] + size(2) / 2);
        let more = r.int((8 - (size(0) + size(2)) / 2 / 2).max(1));
        let reach = CHANCE.len() as i32;
        for x in cx - reach..=cx + reach {
            for z in cz - reach..=cz + reach {
                let Some(chance) = CHANCE.get(((x - cx).abs() + (z - cz).abs() + more) as usize) else { continue };
                if r.double() >= *chance as f64 {
                    continue;
                }
                let kind = if self.setup.spot == Spot::OceanFloor { Height::FloorBase } else { Height::SurfaceBase };
                let ground = w.height(kind, x, z) - 1;
                let y = if matches!(self.setup.spot, Spot::Land | Spot::OceanFloor) { ground } else { ground.min(b.min[1]) };
                if (y - b.min[1]).abs() <= 3 && self.replaceable(w.get((x, y, z))) {
                    self.corrupt(w, r, (x, y, z));
                    if self.setup.overgrown {
                        grow_leaves(w, r, (x, y, z));
                    }
                    self.drip(w, r, (x, y - 1, z));
                }
            }
        }
    }
    fn replaceable(&self, s: State) -> bool {
        let lava = info(s).block == info(state::LAVA).block;
        s != state::AIR && s != state::OBSIDIAN && !block_in_tag(s, "features_cannot_replace") && (!lava || self.setup.spot == Spot::Nether)
    }
    fn corrupt(&self, w: &mut Sketch, r: &mut Rng, p: BlockPos) {
        if self.replaceable(w.get(p)) {
            let hot = !self.cold && r.float() < 0.07;
            w.set(p, if hot { state::MAGMA_BLOCK } else { state::NETHERRACK });
        }
    }
    fn drip(&self, w: &mut Sketch, r: &mut Rng, mut p: BlockPos) {
        self.corrupt(w, r, p);
        for _ in 0..8 {
            if r.float() >= 0.5 {
                break;
            }
            p.1 -= 1;
            self.corrupt(w, r, p);
        }
    }
}

fn hang_vine(w: &mut Sketch, r: &mut Rng, p: BlockPos) {
    let s = w.get(p);
    if info(s).is(flag::AIR) || info(s).block == info(state::VINE).block {
        return;
    }
    let d = HORIZONTAL[r.int(4) as usize];
    let q = step(p, d, 1);
    if info(w.get(q)).is(flag::AIR) && (info(s).face_sturdy(d) || info(s).is(flag::FULL_COLLISION)) {
        w.set(q, with(state::VINE, NAMES[d ^ 1], "true"));
    }
}

fn grow_leaves(w: &mut Sketch, r: &mut Rng, p: BlockPos) {
    let top = add(p, 0, 1, 0);
    if r.float() < 0.5 && w.get(p) == state::NETHERRACK && info(w.get(top)).is(flag::AIR) {
        w.set(top, with(state::JUNGLE_LEAVES, "persistent", "true"));
    }
}

/// The same shape made of another block.
fn remake(name: &str, like: State) -> State {
    block_of(like).props.iter().fold(state_named(name), |s, p| prop(like, p.name).map_or(s, |v| with(s, p.name, v)))
}

/// Cracks and moss.
fn weather(r: &mut Rng, s: State, moss: f32) -> State {
    let one = |r: &mut Rng, plain: [State; 2], mossy: [State; 2]| {
        let set = if r.float() < moss { mossy } else { plain };
        set[r.int(2) as usize]
    };
    match block_of(s).name {
        "stone_bricks" | "stone" | "chiseled_stone_bricks" => {
            if r.float() >= 0.5 {
                return s;
            }
            let mut stairs = |name: &str| {
                let facing = HORIZONTAL[r.int(4) as usize];
                with(with(state_named(name), "facing", NAMES[facing]), "half", ["top", "bottom"][r.int(2) as usize])
            };
            let plain = [state::CRACKED_STONE_BRICKS, stairs("stone_brick_stairs")];
            let mossy = [state::MOSSY_STONE_BRICKS, stairs("mossy_stone_brick_stairs")];
            one(r, plain, mossy)
        }
        "obsidian" if r.float() < 0.15 => state::CRYING_OBSIDIAN,
        _ if block_in_tag(s, "stairs") => {
            if r.float() >= 0.5 {
                return s;
            }
            let mossy = [remake("mossy_stone_brick_stairs", s), state::MOSSY_STONE_BRICK_SLAB];
            one(r, [state::STONE_SLAB, state::STONE_BRICK_SLAB], mossy)
        }
        _ if block_in_tag(s, "slabs") && r.float() < moss => remake("mossy_stone_brick_slab", s),
        _ if block_in_tag(s, "walls") && r.float() < moss => remake("mossy_stone_brick_wall", s),
        _ => s,
    }
}

/// What the portal is made of in the nether.
fn blacken(s: State) -> State {
    let name = block_of(s).name;
    let new = match name.strip_prefix("mossy_").unwrap_or(name) {
        "cobblestone" => "blackstone",
        "stone" => "polished_blackstone",
        "stone_bricks" => "polished_blackstone_bricks",
        "cobblestone_stairs" => "blackstone_stairs",
        "stone_stairs" => "polished_blackstone_stairs",
        "stone_brick_stairs" => "polished_blackstone_brick_stairs",
        "cobblestone_slab" => "blackstone_slab",
        "smooth_stone_slab" | "stone_slab" => "polished_blackstone_slab",
        "stone_brick_slab" => "polished_blackstone_brick_slab",
        "stone_brick_wall" => "polished_blackstone_brick_wall",
        "cobblestone_wall" => "blackstone_wall",
        "chiseled_stone_bricks" => "chiseled_polished_blackstone",
        "cracked_stone_bricks" => "cracked_polished_blackstone_bricks",
        "iron_bars" => "iron_chain",
        _ => return s,
    };
    // walls and bars start without connections
    ["facing", "half", "type"].iter().fold(state_named(new), |n, k| prop(s, k).map_or(n, |v| with(n, k, v)))
}
