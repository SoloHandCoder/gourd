//! Redstone wire: which way it points and how power spreads.
use super::signal::{DOWN, Kind, UP, best_without_wires, conductor, facts, opposite};
use super::{queue, quiet, shapes};
use crate::blocks::{FACE_NAMES, offset};
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::{HashMap, HashSet};
use gourd_data::{State, block, flag, info, prop, state, with};
use gourd_world::{BlockPos, Dim};
use std::collections::BinaryHeap;

const SIDES: [usize; 4] = [2, 3, 4, 5];

fn is_wire(w: &World, p: BlockPos) -> bool {
    facts(w.get(p)).kind == Kind::Wire
}

/// Wires that give their power (minus one) to a wire at `p`.
fn feeders(w: &World, p: BlockPos) -> impl Iterator<Item = BlockPos> + '_ {
    let open_above = !conductor(w.get(offset(p, UP)));
    SIDES.into_iter().flat_map(move |d| {
        let n = offset(p, d);
        let slope = match conductor(w.get(n)) {
            true if open_above => Some(offset(n, UP)),
            true => None,
            false => Some(offset(n, DOWN)),
        };
        [Some(n), slope].into_iter().flatten().filter(|q| is_wire(w, *q))
    })
}
/// Wires that take power from a wire at `p`. Not the reverse of `feeders`: on glass and slabs power goes up but not down.
fn receivers(w: &World, p: BlockPos) -> impl Iterator<Item = BlockPos> + '_ {
    let open_above = !conductor(w.get(offset(p, UP)));
    let solid_below = conductor(w.get(offset(p, DOWN)));
    SIDES.into_iter().flat_map(move |d| {
        let n = offset(p, d);
        let up = open_above.then(|| offset(n, UP));
        let down = (solid_below && !conductor(w.get(n))).then(|| offset(n, DOWN));
        [Some(n), up, down].into_iter().flatten().filter(|q| is_wire(w, *q))
    })
}

/// New powers of the wires that change when the wire at `start` is re-evaluated, in spreading order.
/// Works like light: wires that may have lived off a lost source go dark first, then what is left spreads again.
fn spread(w: &World, start: BlockPos) -> Vec<(BlockPos, u8)> {
    let mut new: HashMap<BlockPos, u8> = HashMap::default();
    let mut order = vec![];
    let old = |p: BlockPos| facts(w.get(p)).power;
    let target = |new: &HashMap<BlockPos, u8>, p: BlockPos| {
        let fed = feeders(w, p).map(|q| new.get(&q).copied().unwrap_or_else(|| old(q))).max().unwrap_or(0);
        best_without_wires(w, p).max(fed.saturating_sub(1))
    };
    let (now, want) = (old(start), target(&new, start));
    if now == want {
        return vec![];
    }
    let mut lit = BinaryHeap::new();
    if want > now {
        lit.push((want, start));
    } else {
        new.insert(start, 0);
        order.push(start);
        let mut i = 0;
        while let Some(&p) = order.get(i) {
            i += 1;
            for q in receivers(w, p) {
                let had = old(q);
                if had > 0 && had < old(p) && !new.contains_key(&q) {
                    new.insert(q, 0);
                    order.push(q);
                }
            }
        }
        lit.extend(order.iter().map(|p| (target(&new, *p), *p)));
    }
    while let Some((v, p)) = lit.pop() {
        if v <= new.get(&p).copied().unwrap_or_else(|| old(p)) {
            continue;
        }
        if new.insert(p, v).is_none() {
            order.push(p);
        }
        lit.extend(receivers(w, p).map(|q| (v - 1, q)));
    }
    order.into_iter().map(|p| (p, new[&p])).filter(|(p, v)| *v != old(*p)).collect()
}

/// Re-evaluates the network around a wire and updates everything it touches.
pub fn update(s: &mut Server, dim: Dim, start: BlockPos) {
    let changed = spread(s.world(dim), start);
    for &(p, v) in &changed {
        let w = s.world_mut(dim);
        let old = w.get(p);
        let new = with(old, "power", POWERS[v as usize]);
        w.set_raw(p, new);
        shapes(s, dim, p, old, new);
    }
    let w = s.world(dim);
    let mut seen = HashSet::default();
    let mut around = vec![];
    for (p, _) in changed {
        for a in std::iter::once(p).chain((0..6).map(|d| offset(p, d))) {
            for q in (0..6).map(|d| offset(a, d)) {
                // wires were settled together, only everything else still has to hear about it
                if !matches!(facts(w.get(q)).kind, Kind::None | Kind::Wire) && seen.insert(q) {
                    around.push(q);
                }
            }
        }
    }
    queue(s, dim, around, block::REDSTONE_WIRE);
}
const POWERS: [&str; 16] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15"];

fn connected(s: State, side: usize) -> bool {
    prop(s, FACE_NAMES[side]) != Some("none")
}
pub fn is_dot(s: State) -> bool {
    !SIDES.iter().any(|d| connected(s, *d))
}
pub fn is_cross(s: State) -> bool {
    SIDES.iter().all(|d| connected(s, *d))
}
/// The four-way shape with the power of `s`.
pub fn cross(s: State) -> State {
    SIDES.iter().fold(s, |s, d| with(s, FACE_NAMES[*d], "side"))
}
pub fn dot(s: State) -> State {
    SIDES.iter().fold(s, |s, d| with(s, FACE_NAMES[*d], "none"))
}

/// Does wire point at this block? `side` is `None` for blocks diagonally above or below.
fn attracts(s: State, side: Option<usize>) -> bool {
    let f = facts(s);
    match f.kind {
        Kind::Wire => true,
        Kind::Repeater => side.is_some_and(|d| d == f.facing as usize || d == opposite(f.facing as usize)),
        Kind::Observer => side == Some(f.facing as usize),
        _ => side.is_some() && info(s).is(flag::SIGNAL_SOURCE),
    }
}
fn side_shape(w: &World, p: BlockPos, side: usize) -> &'static str {
    let n = offset(p, side);
    let s = w.get(n);
    if !conductor(w.get(offset(p, UP))) {
        let holds_wire = info(s).face_sturdy(UP) || info(s).block == block::HOPPER || facts(s).kind == Kind::Trapdoor;
        if holds_wire && attracts(w.get(offset(n, UP)), None) {
            return if info(s).face_sturdy(opposite(side)) { "up" } else { "side" };
        }
    }
    if attracts(s, Some(side)) || !conductor(s) && attracts(w.get(offset(n, DOWN)), None) { "side" } else { "none" }
}
/// The wire state that fits its surroundings: a line is never one-sided, and a dot stays a dot until something connects.
pub fn connect(w: &World, p: BlockPos, s: State) -> State {
    let was_dot = is_dot(s);
    let mut s = SIDES.iter().fold(s, |s, d| with(s, FACE_NAMES[*d], side_shape(w, p, *d)));
    if was_dot && is_dot(s) {
        return s;
    }
    let on = SIDES.map(|d| connected(s, d));
    let (no_z, no_x) = (!on[0] && !on[1], !on[2] && !on[3]);
    for (i, d) in SIDES.into_iter().enumerate() {
        if !on[i] && if d < 4 { no_x } else { no_z } {
            s = with(s, FACE_NAMES[d], "side");
        }
    }
    s
}
/// The neighbour of a wire on `side` changed.
pub fn reshape(s: &mut Server, dim: Dim, p: BlockPos, side: usize) {
    let w = s.world(dim);
    let old = w.get(p);
    let new = match side {
        DOWN => old,
        UP => connect(w, p, old),
        _ => {
            let shape = side_shape(w, p, side);
            if (shape != "none") == connected(old, side) && !is_cross(old) { with(old, FACE_NAMES[side], shape) } else { connect(w, p, cross(old)) }
        }
    };
    if new != old {
        quiet(s, dim, p, new);
    }
}
/// Wires diagonally above and below a changed wire connect to it as well.
pub fn reshape_diagonals(s: &mut Server, dim: Dim, p: BlockPos) {
    for d in SIDES {
        let n = offset(p, d);
        for q in [offset(n, DOWN), offset(n, UP)] {
            if !is_wire(s.world(dim), n) && is_wire(s.world(dim), q) {
                reshape(s, dim, q, opposite(d));
            }
        }
    }
}

/// Right click: switches between dot and cross when nothing is connected.
pub fn toggle(s: &mut Server, dim: Dim, p: BlockPos, old: State) -> bool {
    if !is_cross(old) && !is_dot(old) {
        return false;
    }
    let new = connect(s.world(dim), p, if is_cross(old) { dot(old) } else { cross(old) });
    if new == old {
        return false;
    }
    s.set_block(dim, p, new);
    for d in SIDES {
        let n = offset(p, d);
        if connected(old, d) != connected(new, d) && conductor(s.block(dim, n)) {
            super::around(s, dim, n, block::REDSTONE_WIRE, Some(opposite(d)));
        }
    }
    true
}

/// What a freshly placed wire looks like.
pub fn placed_state(w: &World, p: BlockPos, s: State) -> State {
    debug_assert_eq!(info(s).block, info(state::REDSTONE_WIRE).block);
    connect(w, p, cross(s))
}
