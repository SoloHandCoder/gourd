//! Trees, huge mushrooms and huge fungi grown by players.
//!
//! A plant is drawn on a [`Canvas`] first and only put into the world if it fits.
use super::family::tagged;
use super::shape::*;
use super::{offset, random, roll};
use crate::server::Server;
use crate::world::World;
use gourd_data::{State, block, flag, info, state, with};
use gourd_world::{BlockPos, Dim};
use std::collections::BTreeMap;

struct Canvas<'a> {
    w: &'a World,
    log: State,
    leaf: State,
    wood: BTreeMap<BlockPos, State>,
    leaves: BTreeMap<BlockPos, State>,
}

fn add(p: BlockPos, x: i32, y: i32, z: i32) -> BlockPos {
    (p.0 + x, p.1 + y, p.2 + z)
}
fn between(a: i32, b: i32) -> i32 {
    rand::random_range(a..=b)
}
fn chance(p: f32) -> bool {
    random() < p
}
fn side() -> usize {
    SIDES[roll(4) as usize]
}

impl<'a> Canvas<'a> {
    fn new(w: &'a World, kind: &str) -> Self {
        let find = |n: String| gourd_data::block_by_name(&n).map_or(0, |b| b.default);
        let (log, leaf) = (find(format!("{kind}_log")), find(format!("{kind}_leaves")));
        Self { w, log, leaf, wood: BTreeMap::new(), leaves: BTreeMap::new() }
    }
    fn free(&self, p: BlockPos) -> bool {
        let s = self.w.get(p);
        self.w.in_height(p.1) && (is_air(s) || tagged!(s, "replaceable_by_trees") || tagged!(s, "leaves"))
    }
    /// A log; false if something is in the way.
    fn log(&mut self, p: BlockPos) -> bool {
        self.beam(p, "y")
    }
    fn beam(&mut self, p: BlockPos, axis: &str) -> bool {
        let ok = self.free(p) || tagged!(self.w.get(p), "logs");
        if ok {
            self.wood.insert(p, with(self.log, "axis", axis));
        }
        ok
    }
    fn trunk(&mut self, p: BlockPos, height: i32) {
        (0..height).for_each(|y| _ = self.log(add(p, 0, y, 0)));
    }
    fn wide_trunk(&mut self, p: BlockPos, height: i32) {
        for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            self.trunk(add(p, x, 0, z), height);
        }
    }
    fn leaf(&mut self, p: BlockPos) {
        if self.free(p) {
            self.leaves.insert(p, self.leaf);
        }
    }
    /// A square layer of leaves. `skip` gets the distances from the centre; `wide` layers surround a 2x2 trunk.
    fn layer(&mut self, c: BlockPos, r: i32, wide: bool, mut skip: impl FnMut(i32, i32) -> bool) {
        let w = wide as i32;
        for x in -r..=r + w {
            for z in -r..=r + w {
                let far = |v: i32| if v > 0 { v - w } else { -v };
                if !skip(far(x), far(z)) {
                    self.leaf(add(c, x, 0, z));
                }
            }
        }
    }
    /// The round crown of oaks, birches and jungle trees: four layers down from `top`.
    fn blob(&mut self, top: BlockPos) {
        for y in 0..4 {
            let r = if y < 2 { 1 } else { 2 };
            self.layer(add(top, 0, -y, 0), r, false, |x, z| x == r && z == r && (y == 0 || chance(0.5)));
        }
    }
    /// Is there room for the trunk and the space around it?
    fn fits(&self, p: BlockPos, height: i32, wide: bool) -> bool {
        let w = wide as i32;
        self.w.in_height(p.1 + height + 1)
            && (1..=height + 1).all(|y| {
                let r = if y < 2 {
                    0
                } else if wide {
                    1
                } else {
                    1 + (y > height / 2) as i32
                };
                (-r..=r + w).all(|x| (-r..=r + w).all(|z| self.free(add(p, x, y, z)) || tagged!(self.w.get(add(p, x, y, z)), "logs")))
            })
    }
    /// Puts everything into the world, with leaf distances already right.
    fn place(self) -> Vec<(BlockPos, State)> {
        let Canvas { w, wood, mut leaves, .. } = self;
        leaves.retain(|p, _| !wood.contains_key(p));
        let mut edge: Vec<BlockPos> = wood.keys().copied().collect();
        let mut done = gourd_data::fast::HashSet::default();
        for d in 1..7 {
            let mut next = vec![];
            for n in edge.iter().flat_map(|p| (0..6).map(|f| offset(*p, f))) {
                if let Some(s) = leaves.get_mut(&n)
                    && done.insert(n)
                {
                    *s = set_int(*s, "distance", d);
                    next.push(n);
                }
            }
            edge = next;
        }
        let wet = |(p, s): (BlockPos, State)| (p, set_bool(s, "waterlogged", water_source(w.get(p))));
        wood.into_iter().chain(leaves).map(wet).collect()
    }
}

/// Corner of a 2x2 square of the same sapling that includes `p`.
fn square(w: &World, p: BlockPos, s: State) -> Option<BlockPos> {
    let same = |q| same_block(w.get(q), s);
    [(0, 0), (-1, 0), (0, -1), (-1, -1)]
        .into_iter()
        .map(|(x, z)| add(p, x, 0, z))
        .find(|c| [(0, 0), (1, 0), (0, 1), (1, 1)].iter().all(|(x, z)| same(add(*c, *x, 0, *z))))
}

/// Can this sapling become a tree at all here? Dark oaks need four.
pub fn can_grow(w: &World, p: BlockPos, s: State) -> bool {
    !matches!(info(s).block, block::DARK_OAK_SAPLING | block::PALE_OAK_SAPLING) || square(w, p, s).is_some()
}

/// Turns a sapling (or azalea, or propagule) into a tree. False if there is no room.
pub fn grow(s: &mut Server, dim: Dim, p: BlockPos, sapling: State) -> bool {
    if !crate::plugins::hooks::grow(s, dim, p, sapling) || s.block(dim, p) != sapling {
        return false;
    }
    let w = s.world(dim);
    let big = square(w, p, sapling);
    let kind = match info(sapling).block {
        block::MANGROVE_PROPAGULE => "mangrove",
        block::AZALEA | block::FLOWERING_AZALEA => "azalea",
        _ => gourd_data::block_of(sapling).name.trim_end_matches("_sapling"),
    };
    let wide = big.is_some() && matches!(kind, "dark_oak" | "pale_oak" | "spruce" | "jungle");
    let base = big.filter(|_| wide).unwrap_or(p);
    let feet: Vec<BlockPos> = if wide { [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(x, z)| add(base, *x, 0, *z)).collect() } else { vec![base] };
    // the saplings make room without being "broken"
    let before: Vec<State> = feet.iter().map(|f| s.block(dim, *f)).collect();
    for (f, old) in feet.iter().zip(&before) {
        s.world_mut(dim).set_raw(*f, fluid_of(*old));
    }
    let w = s.world(dim);
    let tree = match (kind, big) {
        ("dark_oak" | "pale_oak", Some(c)) => dark_oak(w, kind, c),
        ("dark_oak" | "pale_oak", None) => None,
        ("spruce", Some(c)) => mega_spruce(w, c),
        ("jungle", Some(c)) => mega_jungle(w, c),
        ("spruce", _) => spruce(w, p),
        ("oak", _) if roll(10) == 0 => fancy_oak(w, p),
        ("oak", _) => round(w, kind, p, between(4, 6)),
        ("birch", _) => round(w, kind, p, between(5, 7)),
        ("jungle", _) => round(w, kind, p, between(4, 12)),
        ("acacia", _) => acacia(w, p),
        ("cherry", _) => cherry(w, p),
        ("mangrove", _) => mangrove(w, p),
        ("azalea", _) => azalea(w, p),
        ("poplar", _) => poplar(w, p),
        // a sapling from a data pack or an update: some tree is better than none
        _ => round(w, kind, p, between(4, 6)),
    };
    let Some(mut blocks) = tree.map(Canvas::place) else {
        for (f, old) in feet.iter().zip(before) {
            s.world_mut(dim).set_raw(*f, old);
        }
        return false;
    };
    for f in &feet {
        let below = offset(*f, DOWN);
        if !tagged!(s.block(dim, below), "cannot_replace_below_tree_trunk") && kind != "mangrove" {
            blocks.push((below, if kind == "azalea" { state::ROOTED_DIRT } else { state::DIRT }));
        }
    }
    put(s, dim, blocks);
    if kind == "spruce" && wide {
        podzol(s, dim, base);
    }
    true
}

fn put(s: &mut Server, dim: Dim, blocks: Vec<(BlockPos, State)>) {
    for (p, st) in blocks {
        s.set_block(dim, p, st);
    }
}
/// Mega spruces turn the ground around them to podzol.
fn podzol(s: &mut Server, dim: Dim, base: BlockPos) {
    let mut spots = vec![(-1, -1), (2, -1), (-1, 2), (2, 2)];
    spots.extend((0..5).filter_map(|_| {
        let (x, z) = (roll(8), roll(8));
        (x == 0 || x == 7 || z == 0 || z == 7).then_some((x - 3, z - 3))
    }));
    for (cx, cz) in spots {
        for (x, z) in (-2i32..=2).flat_map(|x| (-2i32..=2).map(move |z| (x, z))).filter(|(x, z)| x.abs() != 2 || z.abs() != 2) {
            let ground =
                (-3..=2).rev().map(|y| add(base, cx + x, y, cz + z)).find(|q| tagged!(s.block(dim, *q), "dirt") || !is_air(s.block(dim, *q)));
            if let Some(q) = ground.filter(|q| tagged!(s.block(dim, *q), "beneath_tree_podzol_replaceable")) {
                s.set_block(dim, q, state::PODZOL);
            }
        }
    }
}

fn round<'a>(w: &'a World, kind: &str, p: BlockPos, height: i32) -> Option<Canvas<'a>> {
    let mut c = Canvas::new(w, kind);
    c.fits(p, height, false).then(|| {
        c.trunk(p, height);
        c.blob(add(p, 0, height, 0));
        c
    })
}
fn fancy_oak(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "oak");
    let height = between(5, 14);
    if !(0..height).all(|y| c.free(add(p, 0, y, 0)) || y == 0) {
        return None;
    }
    c.trunk(p, height - 1);
    let mut tufts = vec![add(p, 0, height - 2, 0)];
    // branches leave the trunk in the upper part, longest in the middle
    for y in (height * 3 / 10).max(2)..height - 3 {
        let half = height as f32 / 2.0;
        let reach = (half * half - (half - y as f32).powi(2)).max(0.0).sqrt() / 2.0;
        let (angle, len) = (random() * std::f32::consts::TAU, reach * (random() + 0.328));
        if len < 1.5 {
            continue;
        }
        let end = add(p, (angle.cos() * len).round() as i32, y, (angle.sin() * len).round() as i32);
        let start = add(p, 0, (y - (len * 0.4) as i32).max(1), 0);
        let steps = (end.0 - start.0).abs().max((end.2 - start.2).abs()).max(end.1 - start.1).max(1);
        let axis = if (end.0 - p.0).abs() >= (end.2 - p.2).abs() { "x" } else { "z" };
        for i in 1..=steps {
            let at = |a: i32, b: i32| a + ((b - a) as f32 * i as f32 / steps as f32).round() as i32;
            c.beam((at(start.0, end.0), at(start.1, end.1), at(start.2, end.2)), axis);
        }
        tufts.push(end);
    }
    for t in tufts {
        for y in 0..4 {
            let r = if y == 0 || y == 3 { 1.5f32 } else { 2.6 };
            c.layer(add(t, 0, y, 0), 2, false, |x, z| (x * x + z * z) as f32 > r * r);
        }
    }
    Some(c)
}
fn spruce(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "spruce");
    let height = between(5, 7) + roll(2);
    if !c.fits(p, height, false) {
        return None;
    }
    c.trunk(p, height);
    let (widest, top) = (between(2, 3), roll(3));
    let (mut r, mut limit, mut low) = (roll(2), 1, 0);
    let lowest = between(1, 2).min(height - 4);
    for y in (lowest..=height + top).rev() {
        c.layer(add(p, 0, y, 0), r, false, |x, z| x == r && z == r && r > 0);
        if r >= limit {
            (r, low, limit) = (low, 1, (limit + 1).min(widest));
        } else {
            r += 1;
        }
    }
    // the tip above the trunk is narrow and may be floating: vanilla trees do that too
    Some(c)
}
fn mega_spruce(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "spruce");
    let height = between(13, 15) + roll(15);
    if !c.fits(p, height, true) {
        return None;
    }
    c.wide_trunk(p, height);
    let crown = if chance(0.5) { between(13, 17) } else { between(3, 7) };
    let mut last = 0;
    for down in 0..=crown {
        let y = height - down;
        let smooth = (down as f32 / crown as f32 * 3.5) as i32;
        let r = if down > 0 && smooth == last && (p.1 + y) & 1 == 0 { smooth + 1 } else { smooth };
        c.layer(add(p, 0, y, 0), r, true, |x, z| x + z >= 7 || x * x + z * z > r * r);
        last = smooth;
    }
    Some(c)
}
fn mega_jungle(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "jungle");
    let height = between(10, 12) + roll(20);
    if !c.fits(p, height, true) {
        return None;
    }
    c.wide_trunk(p, height);
    let crown = |c: &mut Canvas, at: BlockPos, r: i32, layers: i32, wide: bool| {
        for down in 0..=layers {
            let r = r + down;
            c.layer(add(at, 0, -down, 0), r, wide, |x, z| x + z >= 7 || x * x + z * z > r * r);
        }
    };
    crown(&mut c, add(p, 0, height, 0), 3, 2, true);
    let mut y = height - 2 - roll(4);
    while y > height / 2 {
        let angle = random() * std::f32::consts::TAU;
        let at = |i: i32| ((1.5 + angle.cos() * i as f32) as i32, (1.5 + angle.sin() * i as f32) as i32);
        for i in 0..5 {
            c.log(add(p, at(i).0, y - 3 + i / 2, at(i).1));
        }
        crown(&mut c, add(p, at(4).0, y, at(4).1), 1, 1 + roll(2), false);
        y -= 2 + roll(4);
    }
    // vines on the trunk
    for y in 1..height {
        for f in SIDES {
            for q in [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, z)| offset(add(p, x, y, z), f)) {
                if !c.wood.contains_key(&q) && is_air(w.get(q)) && roll(3) > 0 {
                    c.wood.entry(q).or_insert(set_bool(state::VINE, super::FACE_NAMES[opposite(f)], true));
                }
            }
        }
    }
    Some(c)
}
fn acacia(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "acacia");
    let height = between(5, 7) + roll(3);
    if !c.fits(p, height, false) {
        return None;
    }
    let lean = side();
    let crown = |c: &mut Canvas, at: BlockPos, r: i32| {
        c.layer(offset(at, DOWN), r, false, |x, z| x == r && z == r && r > 0);
        c.layer(at, r - 1, false, |x, z| (x > 1 || z > 1) && x != 0 && z != 0);
    };
    let bend = height - roll(4) - 1;
    let (mut q, mut steps) = (p, 3 - roll(3));
    for y in 0..height {
        if y >= bend && steps > 0 {
            q = offset(q, lean);
            steps -= 1;
        }
        q.1 = p.1 + y;
        c.log(q);
    }
    crown(&mut c, offset(q, UP), 3);
    let other = side();
    if other != lean {
        let from = bend - roll(2) - 1;
        let mut q = p;
        for y in (from..height).take(1 + roll(3) as usize).filter(|y| *y >= 1) {
            q = offset(q, other);
            q.1 = p.1 + y;
            c.log(q);
        }
        if q != p {
            crown(&mut c, offset(q, UP), 2);
        }
    }
    Some(c)
}
fn dark_oak<'a>(w: &'a World, kind: &str, p: BlockPos) -> Option<Canvas<'a>> {
    let mut c = Canvas::new(w, kind);
    let height = between(6, 8) + roll(2);
    if !c.fits(p, height, true) {
        return None;
    }
    let (lean, bend) = (side(), height - roll(4));
    let (mut q, mut steps) = (p, 2 - roll(3));
    for y in 0..height {
        if y >= bend && steps > 0 {
            q = offset(q, lean);
            steps -= 1;
        }
        q.1 = p.1 + y;
        for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            c.log(add(q, x, 0, z));
        }
    }
    let corner = |r: i32| move |x: i32, z: i32| x == r && z == r;
    c.layer(offset(q, DOWN), 2, true, |_, _| false);
    c.layer(q, 3, true, corner(3));
    c.layer(offset(q, UP), 2, true, |x, z| x + z > 2);
    if chance(0.5) {
        c.layer(add(q, 0, 2, 0), 0, true, |_, _| false);
    }
    // short stubs around the top carry their own leaves
    for (x, z) in (-1..=2).flat_map(|x| (-1..=2).map(move |z| (x, z))).filter(|(x, z)| !(0..2).contains(x) || !(0..2).contains(z)) {
        if roll(3) > 0 {
            continue;
        }
        for y in 0..roll(3) + 2 {
            c.log((p.0 + x, q.1 - 1 - y, p.2 + z));
        }
        let top = (p.0 + x, q.1, p.2 + z);
        c.layer(offset(top, DOWN), 2, false, corner(2));
        c.layer(top, 1, false, |_, _| false);
    }
    Some(c)
}
fn cherry(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "cherry");
    let height = between(7, 8);
    if !c.fits(p, height, false) {
        return None;
    }
    let branches = between(1, 3);
    let starts = [height - 1 - between(3, 4), height - 1 - between(3, 4)];
    c.trunk(p, if branches == 3 { height } else { starts[0].max(if branches == 2 { starts[1] } else { 0 }) + 1 });
    let mut tops = if branches == 3 { vec![add(p, 0, height, 0)] } else { vec![] };
    let dir = side();
    for (f, start) in [(dir, starts[0]), (opposite(dir), starts[1])].into_iter().take(branches.min(2) as usize) {
        let axis = if f < 4 { "z" } else { "x" };
        let (mut q, len, end) = (add(p, 0, start, 0), between(2, 4) + 1, height - 1 - roll(2));
        for _ in 0..2 {
            q = offset(q, f);
            c.beam(q, axis);
        }
        let mut out = len - 2;
        while out > 0 || q.1 < p.1 + end {
            let up = p.1 + end - q.1;
            if roll(up.max(0) + out.max(0)) < up {
                q = offset(q, UP);
                c.log(q);
            } else {
                q = offset(q, f);
                out -= 1;
                c.beam(q, axis);
            }
        }
        tops.push(offset(q, UP));
    }
    for t in tops {
        for (y, r) in [(2, 1), (1, 2), (0, 3), (-1, 3), (-2, 2)] {
            c.layer(add(t, 0, y, 0), r, false, |x, z| match r {
                3 => x == 3 && z == 3 || x + z > 4 && chance(0.25) || y == -1 && (x == 3 || z == 3) && chance(0.25),
                _ => x == r && z == r && chance(0.25),
            });
        }
        // petals hanging from the edge
        for (x, z) in (-3..=3).flat_map(|x| (-3..=3).map(move |z| (x, z))) {
            let q = add(t, x, -2, z);
            if c.leaves.contains_key(&offset(q, UP)) && !c.leaves.contains_key(&q) && chance(0.17) {
                c.leaf(q);
                if chance(0.33) {
                    c.leaf(offset(q, DOWN));
                }
            }
        }
    }
    Some(c)
}
fn mangrove(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "mangrove");
    let tall = chance(0.85);
    let (height, lift) = (if tall { between(4, 5) + roll(10) } else { between(2, 3) + roll(5) }, if tall { between(3, 7) } else { between(1, 3) });
    let foot = add(p, 0, lift, 0);
    if !(1..=height + 2).all(|y| c.free(add(foot, 0, y, 0))) {
        return None;
    }
    // stilt roots: down from the foot, bending outwards
    let open = |q: BlockPos| {
        let s = w.get(q);
        is_air(s) || info(s).fluid_kind() == 1 || tagged!(s, "mangrove_roots_can_grow_through")
    };
    let mut root = |q: BlockPos| {
        let muddy = matches!(info(w.get(q)).block, block::MUD | block::MUDDY_MANGROVE_ROOTS);
        c.wood.insert(q, if muddy { state::MUDDY_MANGROVE_ROOTS } else { state::MANGROVE_ROOTS });
    };
    for y in 0..lift {
        root(add(p, 0, y, 0));
    }
    for f in SIDES {
        let mut q = offset(offset(foot, DOWN), f);
        for _ in 0..15 {
            if !open(q) {
                break;
            }
            root(q);
            q = if roll(5) == 0 && open(offset(q, f)) { offset(q, f) } else { offset(q, DOWN) };
        }
    }
    c.trunk(foot, height);
    let mut tops = vec![add(foot, 0, height, 0)];
    for y in 1..height {
        if chance(0.5) {
            let f = side();
            let mut q = add(foot, 0, y, 0);
            for i in 0..between(1, 4) {
                q = offset(q, f);
                if i % 2 == 1 {
                    q = offset(q, UP);
                }
                c.log(q);
            }
            tops.push(offset(q, UP));
        }
    }
    for t in tops {
        for _ in 0..70 {
            let y = roll(2) - roll(2);
            c.leaf(add(t, roll(3) - roll(3), y, roll(3) - roll(3)));
        }
        c.leaf(t);
    }
    let ripe = c.leaves.keys().map(|q| offset(*q, DOWN)).filter(|q| is_air(w.get(*q)) && is_air(w.get(offset(*q, DOWN))) && chance(0.14));
    let ripe: Vec<_> = ripe.filter(|q| !c.leaves.contains_key(q) && !c.wood.contains_key(q)).collect();
    for q in ripe {
        c.leaves.insert(q, set_int(set_bool(state::MANGROVE_PROPAGULE, "hanging", true), "age", roll(5)));
    }
    Some(c)
}
fn azalea(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "oak");
    c.leaf = state::AZALEA_LEAVES;
    let (height, f) = (between(4, 6), side());
    if !c.fits(p, height, false) {
        return None;
    }
    let mut q = p;
    let mut tops = vec![];
    for y in 0..height {
        if y == height - 1 && chance(0.5) {
            q = offset(q, f);
        }
        q.1 = p.1 + y;
        c.log(q);
        if y >= 3 {
            tops.push(q);
        }
    }
    q = offset(q, UP);
    for _ in 0..=between(1, 2) {
        c.log(q);
        tops.push(q);
        q = offset(q, f);
    }
    for t in tops {
        for _ in 0..50 {
            c.leaf = if roll(4) == 0 { state::FLOWERING_AZALEA_LEAVES } else { state::AZALEA_LEAVES };
            c.leaf(add(t, roll(3) - roll(3), roll(2) - roll(2), roll(3) - roll(3)));
        }
    }
    Some(c)
}
/// Tall and slender, in one of three colours.
fn poplar(w: &World, p: BlockPos) -> Option<Canvas<'_>> {
    let mut c = Canvas::new(w, "poplar");
    c.leaf = [state::RED_POPLAR_LEAVES, state::ORANGE_POPLAR_LEAVES, state::YELLOW_POPLAR_LEAVES][roll(3) as usize];
    let height = between(7, 11);
    if !c.fits(p, height, false) {
        return None;
    }
    c.trunk(p, height);
    let crown = height - 4;
    let first = roll(4);
    for i in 0..between(1, 4) {
        let f = SIDES[((first + i) % 4) as usize];
        c.beam(offset(add(p, 0, crown - 1, 0), f), if f < 4 { "z" } else { "x" });
    }
    let (layers, r) = (between(5, 6), if roll(6) == 0 { 3 } else { 2 });
    for y in -1..layers {
        let r = match layers - y {
            1 => r - 2,
            2 | 3 => r - 1,
            _ if y < 1 => r - 1,
            _ => r,
        };
        c.layer(add(p, 0, crown + y, 0), r, false, |x, z| x + z > r + 1 || x + z > r && chance(0.15) || x + z > r && r < 2);
    }
    Some(c)
}

/// A huge mushroom in place of a small one.
pub fn grow_mushroom(s: &mut Server, dim: Dim, p: BlockPos, small: State) -> bool {
    let red = is(small, block::RED_MUSHROOM);
    let w = s.world(dim);
    let height = between(4, 6) * if roll(12) == 0 { 2 } else { 1 };
    let ground = w.get(offset(p, DOWN));
    let allowed = if red { tagged!(ground, "huge_red_mushroom_can_place_on") } else { tagged!(ground, "huge_brown_mushroom_can_place_on") };
    let free = |q: BlockPos| is_air(w.get(q)) || tagged!(w.get(q), "leaves") || q == p;
    let reach = |y: i32| {
        if red {
            if (height - 3..=height).contains(&y) { 2 } else { 0 }
        } else if y <= 3 {
            0
        } else {
            3
        }
    };
    let fits = w.in_height(p.1 + height + 1)
        && (0..=height).all(|y| {
            let r = reach(y);
            (-r..=r).all(|x| (-r..=r).all(|z| free(add(p, x, y, z))))
        });
    if !allowed || !fits {
        return false;
    }
    let mut blocks = vec![];
    let cap = if red { state::RED_MUSHROOM_BLOCK } else { state::BROWN_MUSHROOM_BLOCK };
    // the outside of the cap shows skin, the inside pores
    let mut piece = |x: i32, y: i32, z: i32, r: i32| {
        let sides = [(WEST, x < 0), (EAST, x > 0), (NORTH, z < 0), (SOUTH, z > 0)];
        let edge = |f: usize| match f {
            WEST | EAST => x.abs() >= r - (z.abs() == r) as i32,
            _ => z.abs() >= r - (x.abs() == r) as i32,
        };
        let st = sides.iter().fold(set_bool(cap, "down", false), |st, (f, on)| set_bool(st, super::FACE_NAMES[*f], *on && edge(*f)));
        blocks.push((add(p, x, y, z), st));
    };
    if red {
        for y in height - 3..=height {
            let r = if y < height { 2 } else { 1 };
            for (x, z) in (-r..=r).flat_map(|x: i32| (-r..=r).map(move |z: i32| (x, z))) {
                // below the top only the ring without corners
                if y == height || (x.abs() == r) != (z.abs() == r) {
                    piece(x, y, z, r);
                }
            }
        }
        for (_, st) in &mut blocks {
            *st = set_bool(*st, "up", true);
        }
        blocks.iter_mut().filter(|(q, _)| q.1 < p.1 + height - 1).for_each(|(_, st)| *st = set_bool(*st, "up", false));
    } else {
        for (x, z) in (-3..=3i32).flat_map(|x| (-3..=3i32).map(move |z| (x, z))).filter(|(x, z)| x.abs() != 3 || z.abs() != 3) {
            piece(x, height, z, 3);
        }
    }
    let stem = set_bool(set_bool(state::MUSHROOM_STEM, "up", false), "down", false);
    blocks.extend((0..height).map(|y| (add(p, 0, y, 0), stem)));
    s.world_mut(dim).set_raw(p, 0);
    for (q, st) in blocks {
        // no shape updates among the pieces: they would hide the sides that touch
        let old = s.world_mut(dim).set_raw(q, st);
        crate::light::block_changed(s, dim, q, old, st);
    }
    true
}

/// A huge crimson or warped fungus.
pub fn grow_fungus(s: &mut Server, dim: Dim, p: BlockPos, small: State) -> bool {
    let crimson = is(small, block::CRIMSON_FUNGUS);
    let (stem, hat) = if crimson { (state::CRIMSON_STEM, state::NETHER_WART_BLOCK) } else { (state::WARPED_STEM, state::WARPED_WART_BLOCK) };
    let height = between(4, 13) * if roll(12) == 0 { 2 } else { 1 };
    let w = s.world(dim);
    let free =
        |q: BlockPos| w.in_height(q.1) && (q == p || info(w.get(q)).is(flag::AIR | flag::REPLACEABLE) || tagged!(w.get(q), "replaceable_by_trees"));
    if !w.in_height(p.1 + height + 1) {
        return false;
    }
    let mut blocks = BTreeMap::new();
    let depth = (roll(1 + height / 3) + 5).min(height);
    for y in height - depth..=height {
        let r = if y < height - roll(3) { 2 } else { 1 } + (depth > 8 && y < height - depth + 4) as i32;
        for (x, z) in (-r..=r).flat_map(|x: i32| (-r..=r).map(move |z: i32| (x, z))) {
            let (corner, inside) = (x.abs() == r && z.abs() == r, x.abs() != r && z.abs() != r && y != height);
            let q = add(p, x, y, z);
            let part = |solid: f32, light: f32| {
                if chance(light) {
                    state::SHROOMLIGHT
                } else if chance(solid) {
                    hat
                } else {
                    0
                }
            };
            let st = if inside {
                part(0.2, 0.1)
            } else if corner {
                part(0.7, 0.01)
            } else {
                part(0.98, 0.0005)
            };
            // the lowest rows only hang down at the edge
            let hanging = y < height - depth + 3 && (inside || !chance(0.6));
            if st != 0 && !hanging && free(q) {
                blocks.insert(q, st);
            }
        }
    }
    for y in 0..height {
        if free(add(p, 0, y, 0)) {
            blocks.insert(add(p, 0, y, 0), stem);
        }
    }
    s.world_mut(dim).set_raw(p, 0);
    put(s, dim, blocks.into_iter().collect());
    true
}
