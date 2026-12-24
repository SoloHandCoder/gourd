//! Abandoned mineshafts.
use crate::kit::{Frame, Pen, collision, liquid, mob, oriented, sink, soft, sturdy_top};
use crate::region::{DOWN, Dir, EAST, NORTH, SOUTH, WEST, step};
use crate::rng::Rng;
use crate::structure::{Context, Part, Piece, Plan, Site};
use crate::template::{Bounds, Place};
use gourd_data::{State, block_in_tag, block_of, flag, info, state, with};
use gourd_protocol::Nbt;
use gourd_world::BlockPos;

struct Wood {
    log: State,
    planks: State,
    fence: State,
    keep: [State; 4],
}
static OAK: Wood = wood(state::OAK_LOG, state::OAK_PLANKS, state::OAK_FENCE);
static DARK_OAK: Wood = wood(state::DARK_OAK_LOG, state::DARK_OAK_PLANKS, state::DARK_OAK_FENCE);

const fn wood(log: State, planks: State, fence: State) -> Wood {
    Wood { log, planks, fence, keep: [planks, log, fence, state::IRON_CHAIN] }
}

/// Digs near the surface of badlands, or anywhere below the sea.
pub struct Mineshaft {
    pub mesa: bool,
}

#[derive(Clone, Debug)]
enum What {
    /// The room everything starts from, with the openings of its corridors.
    Room(Vec<Bounds>),
    Corridor {
        rails: bool,
        spiders: bool,
        sections: i32,
    },
    Crossing,
    Stairs,
}

struct Shaft {
    frame: Frame,
    what: What,
    wood: &'static Wood,
}

#[derive(Default)]
struct Digger {
    parts: Vec<(Frame, What)>,
}

impl Digger {
    fn free(&self, b: &Bounds) -> bool {
        collision(self.parts.iter().map(|p| &p.0.bounds), b).is_none()
    }

    fn dig(&mut self, r: &mut Rng, foot: BlockPos, d: Dir, depth: i32) -> Option<Bounds> {
        let start = self.parts[0].0.bounds.min;
        if depth > 8 || (foot.0 - start[0]).abs() > 80 || (foot.2 - start[2]).abs() > 80 {
            return None;
        }
        let (bounds, what) = match r.int(100) {
            80.. => {
                let height = if r.int(4) == 0 { 7 } else { 3 };
                (Some(oriented(foot, [-1, 0, 0], [5, height, 5], d)).filter(|b| self.free(b))?, What::Crossing)
            }
            70.. => (Some(oriented(foot, [0, -5, 0], [3, 8, 9], d)).filter(|b| self.free(b))?, What::Stairs),
            _ => {
                let longest = r.int(3) + 2;
                let (n, b) = (1..=longest).rev().map(|n| (n, oriented(foot, [0; 3], [3, 3, n * 5], d))).find(|(_, b)| self.free(b))?;
                let rails = r.int(3) == 0;
                (b, What::Corridor { rails, spiders: !rails && r.int(23) == 0, sections: n })
            }
        };
        self.parts.push((Frame::new(bounds, d), what.clone()));
        self.branch(r, bounds, d, &what, depth + 1);
        Some(bounds)
    }

    fn branch(&mut self, r: &mut Rng, b: Bounds, d: Dir, what: &What, depth: i32) {
        let ([x0, y0, z0], [x1, _, z1]) = (b.min, b.max);
        match what {
            What::Room(_) => {}
            What::Corridor { .. } => {
                // the end of the corridor goes on or turns
                let end = r.int(4);
                let (near_x, near_z) = (if d == EAST { x1 - 3 } else { x0 }, if d == SOUTH { z1 - 3 } else { z0 });
                let ahead = [(x0, z0 - 1), (x0, z1 + 1), (x0 - 1, z0), (x1 + 1, z0)][d - NORTH];
                let ((x, z), to) = match (d, end) {
                    (_, 0 | 1) => (ahead, d),
                    (NORTH | SOUTH, 2) => ((x0 - 1, near_z), WEST),
                    (NORTH | SOUTH, _) => ((x1 + 1, near_z), EAST),
                    (_, 2) => ((near_x, z0 - 1), NORTH),
                    _ => ((near_x, z1 + 1), SOUTH),
                };
                let y = y0 - 1 + r.int(3);
                self.dig(r, (x, y, z), to, depth);
                if depth >= 8 {
                    return;
                }
                let along_z = d == NORTH || d == SOUTH;
                let (from, to) = if along_z { (z0, z1) } else { (x0, x1) };
                for at in (from + 3..=to - 3).step_by(5) {
                    let (foot, to) = match (r.int(5), along_z) {
                        (0, false) => ((at, y0, z0 - 1), NORTH),
                        (1, false) => ((at, y0, z1 + 1), SOUTH),
                        (0, true) => ((x0 - 1, y0, at), WEST),
                        (1, true) => ((x1 + 1, y0, at), EAST),
                        _ => continue,
                    };
                    self.dig(r, foot, to, depth + 1);
                }
            }
            What::Crossing => {
                let exit = |to: Dir, y: i32| match to {
                    NORTH => (x0 + 1, y, z0 - 1),
                    SOUTH => (x0 + 1, y, z1 + 1),
                    WEST => (x0 - 1, y, z0 + 1),
                    _ => (x1 + 1, y, z0 + 1),
                };
                let order = match d {
                    NORTH | SOUTH => [d, WEST, EAST],
                    _ => [NORTH, SOUTH, d],
                };
                for to in order {
                    self.dig(r, exit(to, y0), to, depth);
                }
                if b.height() > 3 {
                    for to in [NORTH, WEST, EAST, SOUTH] {
                        if r.bool() {
                            self.dig(r, exit(to, y0 + 4), to, depth);
                        }
                    }
                }
            }
            What::Stairs => {
                let (x, z) = [(x0, z0 - 1), (x0, z1 + 1), (x0 - 1, z0), (x1 + 1, z0)][d - NORTH];
                self.dig(r, (x, y0, z), d, depth);
            }
        }
    }

    /// Corridors on all sides of the first room.
    fn open(&mut self, r: &mut Rng) {
        let b = self.parts[0].0.bounds;
        let ([x0, y0, z0], [x1, _, z1]) = (b.min, b.max);
        let space = (b.height() - 4).max(1);
        let mut doors = vec![];
        for d in [NORTH, SOUTH, WEST, EAST] {
            let along_x = d == NORTH || d == SOUTH;
            let span = if along_x { x1 - x0 + 1 } else { z1 - z0 + 1 };
            let mut at = 0;
            while at < span {
                at += r.int(span);
                if at + 3 > span {
                    break;
                }
                let y = y0 + r.int(space) + 1;
                let foot = match d {
                    NORTH => (x0 + at, y, z0 - 1),
                    SOUTH => (x0 + at, y, z1 + 1),
                    WEST => (x0 - 1, y, z0 + at),
                    _ => (x1 + 1, y, z0 + at),
                };
                if let Some(mut c) = self.dig(r, foot, d, 0) {
                    let (axis, from, to) = match d {
                        NORTH => (2, z0, z0 + 1),
                        SOUTH => (2, z1 - 1, z1),
                        WEST => (0, x0, x0 + 1),
                        _ => (0, x1 - 1, x1),
                    };
                    (c.min[axis], c.max[axis]) = (from, to);
                    doors.push(c);
                }
                at += 4;
            }
        }
        self.parts[0].1 = What::Room(doors);
    }
}

impl Plan for Mineshaft {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        r.double();
        let (x, z) = (c.chunk.0 * 16 + 2, c.chunk.1 * 16 + 2);
        let (x1, y1, z1) = (x + 7 + r.int(6), 54 + r.int(6), z + 7 + r.int(6));
        let mut digger = Digger::default();
        digger.parts.push((Frame::plain(Bounds { min: [x, 50, z], max: [x1, y1, z1] }), What::Room(vec![])));
        digger.open(r);
        let all = digger.parts.iter().map(|p| p.0.bounds).reduce(|a, b| a.join(&b))?;
        let sea = c.t.heights.sea;
        let up = if self.mesa {
            let [x, y, z] = [0, 1, 2].map(|a| all.min[a] + (all.max[a] - all.min[a] + 1) / 2);
            let ground = c.surface(x, z);
            (if ground <= sea { sea } else { r.range(sea, ground) }) - y
        } else {
            sink(all, sea, c.t.heights.min, r, 10)
        };
        if !c.fits((c.chunk.0 * 16 + 8, 50 + up, c.chunk.1 * 16)) {
            return None;
        }
        let wood = if self.mesa { &DARK_OAK } else { &OAK };
        let pieces = digger.parts.into_iter().map(|(mut frame, mut what)| {
            frame.bounds = frame.bounds.shift((0, up, 0));
            let kind = match &mut what {
                What::Room(doors) => {
                    doors.iter_mut().for_each(|d| *d = d.shift((0, up, 0)));
                    "msroom"
                }
                What::Corridor { .. } => "mscorridor",
                What::Crossing => "mscrossing",
                What::Stairs => "msstairs",
            };
            // crossings are drawn in the coordinates of the world
            if let What::Crossing = what {
                frame.facing = None;
            }
            Piece { kind, bounds: frame.bounds, part: Box::new(Shaft { frame, what, wood }) }
        });
        Some(pieces.collect())
    }
}

impl Part for Shaft {
    fn build(&self, w: &mut Site, r: &mut Rng) {
        if self.flooded(w) {
            return;
        }
        let mut p = Pen::new(w, self.frame);
        p.keep = &self.wood.keep;
        let ([x0, y0, z0], [x1, y1, z1]) = (self.frame.bounds.min, self.frame.bounds.max);
        match &self.what {
            What::Room(doors) => {
                p.air([x0, y0 + 1, z0, x1, y1.min(y0 + 3), z1]);
                for d in doors {
                    p.air([d.min[0], d.max[1] - 2, d.min[2], d.max[0], d.max[1], d.max[2]]);
                }
                p.dome([x0, y0 + 4, z0, x1, y1, z1], state::CAVE_AIR);
            }
            What::Stairs => {
                p.air([0, 5, 0, 2, 7, 1]);
                p.air([0, 0, 7, 2, 2, 8]);
                for i in 0..5 {
                    p.air([0, 5 - i - (i < 4) as i32, 2 + i, 2, 7 - i, 2 + i]);
                }
            }
            What::Crossing => {
                let floors: &[(i32, i32)] = if y1 - y0 > 2 { &[(y0, y0 + 2), (y1 - 2, y1)] } else { &[(y0, y1)] };
                for (a, b) in floors {
                    p.air([x0 + 1, *a, z0, x1 - 1, *b, z1]);
                    p.air([x0, *a, z0 + 1, x1, *b, z1 - 1]);
                }
                if floors.len() > 1 {
                    p.air([x0 + 1, y0 + 3, z0 + 1, x1 - 1, y0 + 3, z1 - 1]);
                }
                for (x, z) in [(x0 + 1, z0 + 1), (x0 + 1, z1 - 1), (x1 - 1, z0 + 1), (x1 - 1, z1 - 1)] {
                    if !p.is_air(x, y1 + 1, z) {
                        p.fill([x, y0, z, x, y1, z], self.wood.planks);
                    }
                }
                for x in x0..=x1 {
                    for z in z0..=z1 {
                        self.floor(&mut p, x, y0 - 1, z);
                    }
                }
            }
            What::Corridor { rails, spiders, sections } => self.corridor(&mut p, r, *rails, *spiders, *sections),
        }
    }
}

impl Shaft {
    /// Nothing is built where it would let in water or lava.
    fn flooded(&self, w: &Site) -> bool {
        let b = self.frame.bounds.grow(1).cut(&w.clip);
        let middle: [i32; 3] = std::array::from_fn(|a| (b.min[a] + b.max[a]) / 2);
        let deep = gourd_data::tag("worldgen/biome", "mineshaft_blocking");
        if deep.contains(&w.biome((middle[0], middle[1], middle[2]))) {
            return true;
        }
        let ([x0, y0, z0], [x1, y1, z1]) = (b.min, b.max);
        let wet = |x, y, z| liquid(w.get((x, y, z)));
        (x0..=x1).any(|x| (z0..=z1).any(|z| wet(x, y0, z) || wet(x, y1, z)) || (y0..=y1).any(|y| wet(x, y, z0) || wet(x, y, z1)))
            || (z0..=z1).any(|z| (y0..=y1).any(|y| wet(x0, y, z) || wet(x1, y, z)))
    }

    /// Planks where there is no floor to walk on.
    fn floor(&self, p: &mut Pen, x: i32, y: i32, z: i32) {
        let at = p.at(x, y, z);
        if p.buried(x, y, z) && !sturdy_top(p.w.get(at)) {
            p.w.set(at, self.wood.planks);
        }
    }

    fn corridor(&self, p: &mut Pen, r: &mut Rng, rails: bool, spiders: bool, sections: i32) {
        let end = sections * 5 - 1;
        p.air([0, 0, 0, 2, 1, end]);
        p.maybe_fill([0, 2, 0, 2, 2, end], 0.8, r, [state::CAVE_AIR; 2], false);
        if spiders {
            p.maybe_fill([0, 0, 0, 2, 1, end], 0.6, r, [state::COBWEB, state::CAVE_AIR], true);
        }
        // one chunk is responsible for the spawner
        let mut nest = spiders && p.w.clip.has(p.at(1, 0, end / 2));
        for s in 0..sections {
            let z = 2 + s * 5;
            self.support(p, r, z);
            for (chance, dz) in [(0.1, -1), (0.1, 1), (0.05, -2), (0.05, 2)] {
                for x in [0, 2] {
                    if p.buried(x, 2, z + dz) && r.float() < chance && web_holds(p, x, 2, z + dz) {
                        p.put(x, 2, z + dz, state::COBWEB);
                    }
                }
            }
            if r.int(100) == 0 {
                self.cart(p, r, 2, z - 1);
            }
            if r.int(100) == 0 {
                self.cart(p, r, 0, z + 1);
            }
            if nest {
                let z = z - 1 + r.int(3);
                if p.w.clip.has(p.at(1, 0, z)) && p.buried(1, 0, z) {
                    nest = false;
                    p.spawner(p.at(1, 0, z), "cave_spider");
                }
            }
        }
        for x in 0..=2 {
            for z in 0..=end {
                self.floor(p, x, -1, z);
            }
        }
        for z in [2, end - 2].into_iter().take(sections.min(2) as usize) {
            for x in [0, 2] {
                if info(p.get(x, -1, z)).block == info(self.wood.planks).block {
                    self.prop_up(p, x, -1, z);
                }
            }
        }
        if rails {
            let rail = with(state::RAIL, "shape", "north_south");
            for z in 0..=end {
                let floor = p.at(1, -1, z);
                if p.w.clip.has(floor) && crate::kit::opaque(p.w.get(floor)) {
                    let chance = if p.buried(1, 0, z) { 0.7 } else { 0.9 };
                    p.maybe(1, 0, z, chance, r, rail);
                }
            }
        }
    }

    /// Two posts and a beam, if there is a ceiling to hold.
    fn support(&self, p: &mut Pen, r: &mut Rng, z: i32) {
        if (0..=2).any(|x| p.is_air(x, 3, z)) {
            return;
        }
        p.fill([0, 0, z, 0, 1, z], with(self.wood.fence, "west", "true"));
        p.fill([2, 0, z, 2, 1, z], with(self.wood.fence, "east", "true"));
        if r.int(4) == 0 {
            p.put(0, 2, z, self.wood.planks);
            p.put(2, 2, z, self.wood.planks);
        } else {
            p.fill([0, 2, z, 2, 2, z], self.wood.planks);
            p.maybe(1, 2, z - 1, 0.05, r, with(state::WALL_TORCH, "facing", "south"));
            p.maybe(1, 2, z + 1, 0.05, r, with(state::WALL_TORCH, "facing", "north"));
        }
    }

    /// A minecart with a chest on a piece of rail.
    fn cart(&self, p: &mut Pen, r: &mut Rng, x: i32, z: i32) {
        let at = p.at(x, 0, z);
        let air = |p: &Pen, q: BlockPos| info(p.w.get(q)).is(flag::AIR);
        if !p.w.clip.has(at) || !air(p, at) || air(p, step(at, DOWN, 1)) {
            return;
        }
        let shape = if r.bool() { "north_south" } else { "east_west" };
        p.put(x, 0, z, with(state::RAIL, "shape", shape));
        let mut cart = mob("chest_minecart", at);
        cart.set("Pos", [at.0, at.1, at.2].map(|v| Nbt::Double(v as f64 + 0.5)).to_vec());
        cart.set("LootTable", "minecraft:chests/abandoned_mineshaft");
        cart.set("LootTableSeed", r.long());
        p.w.add_mob(at, cart);
    }

    /// Holds a corridor over a cave with a post, or hangs it on chains.
    fn prop_up(&self, p: &mut Pen, x: i32, y: i32, z: i32) {
        let (x, y, z) = p.at(x, y, z);
        let (low, high) = (p.w.clip.min[1], p.w.clip.max[1]);
        let (mut down, mut up) = (true, true);
        let mut n = 1;
        while down || up {
            if down {
                let b = p.w.get((x, y - n, z));
                let empty = soft(b) && info(b).block != info(state::LAVA).block;
                if !empty && sturdy_top(b) {
                    (y - n + 1..y).for_each(|y| {
                        p.w.set((x, y, z), self.wood.log);
                    });
                    return;
                }
                down = n <= 20 && empty && y - n > low;
            }
            if up {
                let b = p.w.get((x, y + n, z));
                let empty = soft(b);
                if !empty && holds_chain(b) {
                    p.w.set((x, y + 1, z), self.wood.fence);
                    (y + 2..y + n).for_each(|y| {
                        p.w.set((x, y, z), state::IRON_CHAIN);
                    });
                    return;
                }
                up = n <= 50 && empty && y + n < high;
            }
            n += 1;
        }
    }
}

fn holds_chain(b: State) -> bool {
    let center = info(b).sturdy >> 6 + DOWN & 1 != 0 && !block_in_tag(b, "unstable_bottom_center");
    center && !matches!(block_of(b).class, "SandBlock" | "ColoredFallingBlock" | "ConcretePowderBlock" | "BrushableBlock" | "FallingBlock")
}

fn web_holds(p: &Pen, x: i32, y: i32, z: i32) -> bool {
    let at = p.at(x, y, z);
    let holds = |d: Dir| {
        let q = step(at, d, 1);
        p.w.clip.has(q) && info(p.w.get(q)).face_sturdy(d ^ 1)
    };
    (0..6).filter(|d| holds(*d)).count() >= 2
}
