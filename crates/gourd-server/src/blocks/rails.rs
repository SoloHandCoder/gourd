//! Rails joining up with their neighbours.
use super::family::{Family, family};
use super::shape::*;
use super::{FACE_NAMES, offset};
use crate::server::Server;
use crate::world::World;
use gourd_data::{State, block, prop, with};
use gourd_world::{BlockPos, Dim};

/// The two ends of a rail shape: face, and whether it climbs there.
fn ends(shape: &str) -> [(usize, bool); 2] {
    let face = |n: &str| FACE_NAMES.iter().position(|f| *f == n).unwrap_or(NORTH);
    match shape.split_once('_') {
        Some(("ascending", up)) => [(face(up), true), (opposite(face(up)), false)],
        Some((a, b)) => [(face(a), false), (face(b), false)],
        None => [(NORTH, false), (SOUTH, false)],
    }
}
fn is_rail(w: &World, p: BlockPos) -> bool {
    family(w.get(p)) == Family::Rail
}
/// Only plain rails can curve.
fn curves(s: State) -> bool {
    is(s, block::RAIL)
}

struct Rail {
    pos: BlockPos,
    state: State,
    /// Columns this rail leads to, with the height of the rail there once `clean`ed.
    ends: Vec<BlockPos>,
}
impl Rail {
    fn at(w: &World, p: BlockPos) -> Option<Rail> {
        // a rail one higher or lower counts as the same neighbour
        let pos = [p, offset(p, UP), offset(p, DOWN)].into_iter().find(|p| is_rail(w, *p))?;
        let state = w.get(pos);
        let ends = ends(prop(state, "shape").unwrap_or("")).map(|(f, up)| if up { offset(offset(pos, f), UP) } else { offset(pos, f) });
        Some(Rail { pos, state, ends: ends.into() })
    }
    fn leads_to(&self, p: BlockPos) -> bool {
        self.ends.iter().any(|e| (e.0, e.2) == (p.0, p.2))
    }
    /// Forgets ends where no rail leads back.
    fn clean(mut self, w: &World) -> Rail {
        let me = self.pos;
        self.ends = self.ends.iter().filter_map(|e| Rail::at(w, *e)).filter(|r| r.leads_to(me)).map(|r| r.pos).collect();
        self
    }
    /// Is there a rail next to `from` that has an end left for it?
    fn open(w: &World, from: BlockPos, f: usize) -> bool {
        Rail::at(w, offset(from, f)).is_some_and(|r| {
            let r = r.clean(w);
            r.leads_to(from) || r.ends.len() < 2
        })
    }
}

/// Shape for a rail that should lead to the given sides; `old` is kept when nothing decides it.
fn shape_for(w: &World, p: BlockPos, curve: bool, open: [bool; 4], powered: bool, old: &'static str) -> &'static str {
    let [n, e, s, west] = open;
    let (ns, ew) = (n || s, e || west);
    let mut shape = match (ns, ew) {
        (true, false) => "north_south",
        (false, true) => "east_west",
        _ => old,
    };
    if curve && ns && ew {
        let corners = [(s && e, "south_east"), (s && west, "south_west"), (n && e, "north_east"), (n && west, "north_west")];
        let hit: Vec<_> = corners.iter().filter(|c| c.0).collect();
        // at a junction power flips the switch
        if let Some(c) = if powered { hit.last() } else { hit.first() } {
            shape = c.1;
        }
    }
    let up = |f: usize| is_rail(w, offset(offset(p, f), UP));
    match shape {
        "north_south" if up(SOUTH) => "ascending_south",
        "north_south" if up(NORTH) => "ascending_north",
        "east_west" if up(WEST) => "ascending_west",
        "east_west" if up(EAST) => "ascending_east",
        s => s,
    }
}

/// Turns the rail towards its neighbours, and them towards it.
fn connect(s: &mut Server, dim: Dim, p: BlockPos, st: State, first: bool) {
    let powered = crate::redstone::power_at(s, dim, p) > 0;
    let w = s.world(dim);
    let open = SIDES.map(|f| Rail::open(w, p, f));
    let shape = shape_for(w, p, curves(st), open, powered, prop(st, "shape").unwrap_or("north_south"));
    let new = with(st, "shape", shape);
    if new == st && !first {
        return;
    }
    s.set_block(dim, p, new);
    let Some(me) = Rail::at(s.world(dim), p) else { return };
    for e in me.ends {
        let w = s.world(dim);
        let Some(r) = Rail::at(w, e).map(|r| r.clean(w)) else { continue };
        if !r.leads_to(p) && r.ends.len() >= 2 {
            continue;
        }
        let toward = SIDES.map(|f| {
            let c = offset(r.pos, f);
            (c.0, c.2) == (p.0, p.2) || r.leads_to(c)
        });
        // straight rails with neighbours on both axes prefer east-west
        let old = if toward[1] || toward[3] { "east_west" } else { "north_south" };
        let shape = shape_for(w, r.pos, curves(r.state), toward, false, old);
        s.set_block(dim, r.pos, with(r.state, "shape", shape));
    }
}

pub fn placed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    connect(s, dim, p, st, true);
}
/// Removes a rail that lost its support, and lets junctions react to power.
pub fn neighbour_changed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let w = s.world(dim);
    let climbs = ends(prop(st, "shape").unwrap_or("")).into_iter().find(|e| e.1);
    let held = |q| gourd_data::info(w.get(q)).sturdy >> (12 + UP) & 1 != 0;
    if !can_survive(w, p, st) || climbs.is_some_and(|(f, _)| !held(offset(p, f))) {
        return s.destroy_block(dim, p, true);
    }
    let around = SIDES.iter().filter(|&&f| Rail::at(w, offset(p, f)).is_some()).count();
    if curves(st) && around == 3 {
        connect(s, dim, p, st, false);
    }
}
