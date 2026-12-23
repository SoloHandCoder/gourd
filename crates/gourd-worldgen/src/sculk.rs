//! Sculk spreading from a point in the deep dark.
use crate::features::{Feature, with_face};
use crate::region::*;
use crate::rng::Rng;
use gourd_data::{State, block_in_tag, flag, info, prop_on, state, with};
use gourd_world::BlockPos;

const REPLACEABLE: &str = "sculk_replaceable_world_gen";

pub struct Patch {
    pub charges: i32,
    pub charge: i32,
    pub attempts: i32,
    pub growth_rounds: i32,
    pub spread_rounds: i32,
}

/// A bit of energy that wanders over sculk and turns blocks into it.
struct Charge {
    pos: BlockPos,
    left: i32,
    waits: bool,
    /// May still cross a block that isn't sculk.
    fresh: bool,
    faces: Option<Vec<Dir>>,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Sculk,
    Vein,
    Other,
}

fn kind(s: State) -> Kind {
    match info(s).block {
        b if b == info(state::SCULK).block => Kind::Sculk,
        b if b == info(state::SCULK_VEIN).block => Kind::Vein,
        _ => Kind::Other,
    }
}
fn has_face(s: State, d: Dir) -> bool {
    kind(s) == Kind::Vein && prop_on(s, NAMES[d])
}

/// Can a vein grow into `p` to cover the block in direction `face`?
fn fits(w: &Region, from: BlockPos, p: BlockPos, face: Dir) -> bool {
    let against = w.get(step(p, face, 1));
    if kind(against) == Kind::Sculk || info(against).block == info(state::SCULK_CATALYST).block {
        return false;
    }
    if manhattan(from, p) == 2 && w.sturdy(step(from, face ^ 1, 1), face) {
        return false;
    }
    let old = w.get(p);
    let i = info(old);
    if i.fluid != 0 && !w.water_source(p) || block_in_tag(old, "fire") {
        return false;
    }
    i.is(flag::REPLACEABLE) || i.is(flag::AIR) || kind(old) == Kind::Vein
}

/// Covers everything next to `p` that can be reached from its faces. `s` is what is at `p`.
fn cover(w: &mut Region, s: State, p: BlockPos, stay: bool) -> bool {
    let vein = kind(s) == Kind::Vein;
    let mut any = false;
    for face in (0..6).filter(|f| !vein || has_face(s, *f)) {
        for d in (0..6).filter(|d| d / 2 != face / 2 && !(vein && has_face(s, *d))) {
            let next = step(p, d, 1);
            let spots = [(p, d), (next, face), (step(next, face, 1), d ^ 1)];
            let to = spots[..if stay { 1 } else { 3 }]
                .iter()
                .filter(|(q, f)| fits(w, p, *q, *f))
                .find_map(|(q, f)| with_face(w, state::SCULK_VEIN, *q, *f).map(|s| (*q, s)));
            if let Some((q, s)) = to {
                any |= w.set(q, s);
            }
        }
    }
    any
}

/// A vein that was left loses the faces that lie on sculk.
fn leave(w: &mut Region, mut s: State, p: BlockPos) {
    if kind(s) != Kind::Vein {
        return;
    }
    for d in 0..6 {
        if has_face(s, d) && kind(w.get(step(p, d, 1))) == Kind::Sculk {
            s = with(s, NAMES[d], "false");
        }
    }
    if !(0..6).any(|d| has_face(s, d)) {
        s = if info(w.get(p)).fluid != 0 { state::WATER } else { state::AIR };
    }
    w.set(p, s);
}

fn convert(w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
    let s = w.get(p);
    let mut dirs = [DOWN, UP, NORTH, SOUTH, WEST, EAST];
    r.shuffle(&mut dirs);
    let Some(d) = dirs.into_iter().find(|d| has_face(s, *d) && w.tag(step(p, *d, 1), REPLACEABLE)) else { return false };
    let q = step(p, d, 1);
    w.set(q, state::SCULK);
    cover(w, state::SCULK, q, false);
    for side in (0..6).filter(|s| *s != d ^ 1) {
        let n = step(q, side, 1);
        leave(w, w.get(n), n);
    }
    true
}

/// Lets charge seep away, sometimes growing a sensor or shrieker.
fn decay(w: &mut Region, r: &mut Rng, p: BlockPos, start: BlockPos, left: i32) -> i32 {
    if left == 0 || r.int(5) != 0 {
        return left;
    }
    let top = above(p);
    let open = w.is_air(top) || w.is(top, info(state::WATER).block) && w.water_source(top);
    let crowded = |w: &Region| {
        let around = (-4..=4).flat_map(|x| (0..=2).flat_map(move |y| (-4..=4).map(move |z| add(p, x, y, z))));
        around.filter(|q| w.tag(*q, "sculk_growth_inhibitors")).count() > 2
    };
    if p != start && open && !crowded(w) {
        if r.int(50) < left {
            let s = if r.int(11) == 0 { with(state::SCULK_SHRIEKER, "can_summon", "true") } else { state::SCULK_SENSOR };
            w.set(top, if w.is_air(top) { s } else { with(s, "waterlogged", "true") });
        }
        return (left - 50).max(0);
    }
    if r.int(10) != 0 {
        return left;
    }
    if p == start {
        return left - 1;
    }
    let far = ((p.0 - start.0).pow(2) + (p.1 - start.1).pow(2) + (p.2 - start.2).pow(2)) as f64;
    let share = ((far.sqrt() as f32 - 1.0).powi(2) / 529.0).min(1.0);
    left - ((left as f32 * share * 0.5) as i32).max(1)
}

/// The next place for a charge.
fn wander(w: &Region, r: &mut Rng, p: BlockPos, start: BlockPos) -> Option<BlockPos> {
    let mut around: Vec<BlockPos> = (-1..=1)
        .flat_map(|z| (-1..=1).flat_map(move |y| (-1..=1).map(move |x| (x, y, z))))
        .filter(|&(x, y, z): &BlockPos| (x == 0 || y == 0 || z == 0) && (x, y, z) != (0, 0, 0))
        .collect();
    r.shuffle(&mut around);
    let mut best = None;
    for (x, y, z) in around {
        let q = add(p, x, y, z);
        if (q.0 - start.0).pow(2) + (q.2 - start.2).pow(2) > 144 {
            continue;
        }
        let s = w.get(q);
        if kind(s) == Kind::Other {
            continue;
        }
        let free = |delta: i32, down: Dir| {
            let d = if delta < 0 { down } else { down ^ 1 };
            !w.sturdy(step(p, d, 1), d ^ 1)
        };
        let passable = x.abs() + y.abs() + z.abs() == 1
            || match (x, y) {
                (0, _) => free(y, DOWN) || free(z, NORTH),
                (_, 0) => free(x, WEST) || free(z, NORTH),
                _ => free(x, WEST) || free(y, DOWN),
            };
        if passable {
            best = Some(q);
            if (0..6).any(|d| has_face(s, d) && w.tag(step(q, d, 1), "sculk_replaceable")) {
                break;
            }
        }
    }
    best
}

impl Charge {
    fn act(&mut self, w: &mut Region, r: &mut Rng, start: BlockPos, spread: bool) {
        if std::mem::take(&mut self.waits) {
            return;
        }
        let mut s = w.get(self.pos);
        let mut k = kind(s);
        if spread {
            let grown = match (&self.faces, k) {
                (None, Kind::Other) => cover(w, s, self.pos, true),
                (Some(f), Kind::Other) if !f.is_empty() => {
                    (info(s).is(flag::AIR) || info(s).fluid_kind() == 1 && info(s).fluid_source()) && regrow(w, s, self.pos, f)
                }
                _ => cover(w, s, self.pos, false),
            };
            if grown && k != Kind::Sculk {
                s = w.get(self.pos);
                k = kind(s);
            }
        }
        self.left = match k {
            Kind::Sculk => decay(w, r, self.pos, start, self.left),
            Kind::Vein if spread && convert(w, r, self.pos) => self.left - 1,
            Kind::Vein if r.int(5) == 0 => self.left / 2,
            Kind::Other if !self.fresh => 0,
            _ => self.left,
        };
        leave(w, s, self.pos);
        if self.left <= 0 {
            return;
        }
        let Some(next) = wander(w, r, self.pos, start) else {
            self.left = 0;
            return;
        };
        self.pos = next;
        let s = w.get(next);
        self.faces = Some((0..6).filter(|d| has_face(s, *d)).collect());
        self.fresh = k != Kind::Other;
        self.waits = true;
    }
}

fn regrow(w: &mut Region, old: State, p: BlockPos, faces: &[Dir]) -> bool {
    let mut s = state::SCULK_VEIN;
    for d in faces {
        if w.clings(step(p, *d, 1), d ^ 1) {
            s = with(s, NAMES[*d], "true");
        }
    }
    if s == state::SCULK_VEIN {
        return false;
    }
    w.set(p, if info(old).fluid != 0 { with(s, "waterlogged", "true") } else { s })
}

impl Feature for Patch {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let s = w.get(p);
        let open = info(s).is(flag::AIR) || info(s).block == info(state::WATER).block && w.water_source(p);
        let near_rock = |w: &Region| (0..6).any(|d| info(w.get(step(p, d, 1))).is(flag::FULL_COLLISION));
        if kind(s) == Kind::Other && !(open && near_rock(w)) {
            return false;
        }
        for round in 0..self.spread_rounds + self.growth_rounds {
            let mut charges: Vec<Charge> =
                (0..self.charges.min(32)).map(|_| Charge { pos: p, left: self.charge, waits: false, fresh: true, faces: None }).collect();
            for _ in 0..self.attempts {
                for c in &mut charges {
                    c.act(w, r, p, round < self.spread_rounds);
                }
                charges.retain(|c| c.left > 0);
            }
        }
        true
    }
}
