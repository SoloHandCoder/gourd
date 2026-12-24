//! Trees: trunk shapes, crowns, roots and what grows on them.
use crate::blocks::{Pick, Set, survives};
use crate::features::{Feature, Made, is_double_plant};
use crate::placement::{Loader, Placed};
use crate::providers::{IntP, float};
use crate::region::*;
use crate::rng::{Rng, cos, sin};
use gourd_data::fast::HashSet;
use gourd_data::{State, block_entity, flag, info, prop, prop_int, prop_on, state, with};
use gourd_protocol::Nbt;
use gourd_world::BlockPos;
use gourd_world::chunk::BlockEntity;
use serde_json::Value;
use std::sync::Arc;

pub fn parse(j: &Value, l: &Loader) -> Made {
    let decorators = |k: &str| j[k].as_array().map_or(Some(vec![]), |a| a.iter().map(|d| Decorator::parse(d, l)).collect::<Option<Vec<_>>>());
    let trunk = Pick::parse(&j["trunk_provider"], l.heights);
    match j["type"].as_str()? {
        "tree" => Some(Arc::new(Tree {
            log: trunk?,
            leaves: Pick::parse(&j["foliage_provider"], l.heights)?,
            soil: Pick::parse(&j["below_trunk_provider"], l.heights)?,
            trunk: Trunk::parse(&j["trunk_placer"])?,
            crown: Crown::parse(&j["foliage_placer"])?,
            roots: if j["root_placer"].is_null() { None } else { Some(Mangrove::parse(&j["root_placer"], l)?) },
            size: Size::parse(&j["minimum_size"]),
            through_vines: j["ignore_vines"] == true,
            decorators: decorators("decorators")?,
        })),
        "fallen_tree" => Some(Arc::new(Fallen {
            log: trunk?,
            length: IntP::parse(&j["log_length"])?,
            stump: decorators("stump_decorators")?,
            lying: decorators("log_decorators")?,
        })),
        _ => None,
    }
}

/// May a tree replace this?
fn soft(w: &Region, p: BlockPos) -> bool {
    let s = w.get(p);
    info(s).is(flag::AIR) || gourd_data::block_in_tag(s, "replaceable_by_trees")
}

/// How much room a tree needs at each height.
struct Size {
    limit: i32,
    upper_limit: Option<i32>,
    sizes: [i32; 3],
    /// A tree may be cut down to this height.
    clipped: Option<i32>,
}

impl Size {
    fn parse(j: &Value) -> Self {
        let int = |k: &str, d: i32| j[k].as_i64().map_or(d, |v| v as i32);
        let three = j["type"] == "three_layers_feature_size";
        Self {
            limit: int("limit", 1),
            upper_limit: three.then(|| int("upper_limit", 1)),
            sizes: [int("lower_size", 0), int("middle_size", 1), int("upper_size", 1)],
            clipped: j["min_clipped_height"].as_i64().map(|v| v as i32),
        }
    }
    fn at(&self, height: i32, y: i32) -> i32 {
        if y < self.limit {
            self.sizes[0]
        } else if self.upper_limit.is_some_and(|u| y < height - u) {
            self.sizes[1]
        } else {
            self.sizes[2]
        }
    }
}

struct Tree {
    log: Pick,
    leaves: Pick,
    soil: Pick,
    trunk: Trunk,
    crown: Crown,
    roots: Option<Mangrove>,
    size: Size,
    through_vines: bool,
    decorators: Vec<Decorator>,
}

/// Where a crown sits.
struct Top {
    pos: BlockPos,
    radius: i32,
    wide: bool,
}

fn top(pos: BlockPos) -> Top {
    Top { pos, radius: 0, wide: false }
}

/// A tree while it is built.
struct Site<'a, 'b> {
    t: &'a Tree,
    w: &'a mut Region<'b>,
    r: &'a mut Rng,
    logs: PosSet,
    leaves: PosSet,
}

impl Site<'_, '_> {
    fn soil(&mut self, p: BlockPos) {
        if let Some(s) = self.t.soil.optional(self.w, self.r, p) {
            self.logs.insert(p);
            self.w.set(p, s);
        }
    }
    fn valid(&self, p: BlockPos) -> bool {
        soft(self.w, p) || self.t.trunk.through.as_ref().is_some_and(|t| t.has(self.w.get(p)))
    }
    fn free(&self, p: BlockPos) -> bool {
        self.valid(p) || self.w.tag(p, "logs")
    }
    fn log(&mut self, p: BlockPos) -> bool {
        self.log_along(p, None)
    }
    fn log_along(&mut self, p: BlockPos, axis: Option<&str>) -> bool {
        if !self.valid(p) {
            return false;
        }
        let s = self.t.log.get(self.w, self.r, p);
        self.logs.insert(p);
        self.w.set(p, axis.map_or(s, |a| with(s, "axis", a)));
        true
    }
    fn leaf(&mut self, p: BlockPos) -> bool {
        if prop_on(self.w.get(p), "persistent") || !soft(self.w, p) {
            return false;
        }
        let s = self.t.leaves.get(self.w, self.r, p);
        let s = with(s, "waterlogged", if self.w.water_source(p) { "true" } else { "false" });
        self.leaves.insert(p);
        self.w.set(p, s);
        true
    }
}

struct Trunk {
    shape: Shape,
    base: i32,
    rand: [i32; 2],
    through: Option<Set>,
}

enum Shape {
    Straight(IntP),
    Forking,
    Giant,
    MegaJungle,
    DarkOak,
    Fancy,
    Bending { leaves_from: i32, length: IntP },
    Branching { steps: IntP, chance: f32, length: IntP },
    Cherry { count: IntP, length: IntP, start: (i32, i32), end: IntP },
    Poplar { above: IntP, count: IntP },
}

impl Trunk {
    fn parse(j: &Value) -> Option<Self> {
        let num = |k: &str| j[k].as_i64().map(|v| v as i32);
        let int = |k: &str| IntP::parse(&j[k]);
        let shape = match j["type"].as_str()? {
            "straight_trunk_placer" => Shape::Straight(if j["trunk_width"].is_null() { IntP::Const(1) } else { int("trunk_width")? }),
            "forking_trunk_placer" => Shape::Forking,
            "giant_trunk_placer" => Shape::Giant,
            "mega_jungle_trunk_placer" => Shape::MegaJungle,
            "dark_oak_trunk_placer" => Shape::DarkOak,
            "fancy_trunk_placer" => Shape::Fancy,
            "bending_trunk_placer" => Shape::Bending { leaves_from: num("min_height_for_leaves").unwrap_or(1), length: int("bend_length")? },
            "upwards_branching_trunk_placer" => Shape::Branching {
                steps: int("extra_branch_steps")?,
                chance: float(&j["place_branch_per_log_probability"]),
                length: int("extra_branch_length")?,
            },
            "cherry_trunk_placer" => {
                let s = &j["branch_start_offset_from_top"];
                Shape::Cherry {
                    count: int("branch_count")?,
                    length: int("branch_horizontal_length")?,
                    start: (s["min_inclusive"].as_i64()? as i32, s["max_inclusive"].as_i64()? as i32),
                    end: int("branch_end_offset_from_top")?,
                }
            }
            "poplar_trunk_placer" => Shape::Poplar { above: int("trunk_height_above_branches")?, count: int("branch_amount")? },
            _ => return None,
        };
        let through = if j["can_grow_through"].is_null() { None } else { Some(Set::parse(&j["can_grow_through"])?) };
        Some(Self { shape, base: num("base_height")?, rand: [num("height_rand_a")?, num("height_rand_b")?], through })
    }

    fn build(&self, s: &mut Site, p: BlockPos, height: i32) -> Vec<Top> {
        match &self.shape {
            Shape::Straight(width) => {
                let n = width.get(s.r);
                let corner = add(p, -((n - 1) / 2), 0, -((n - 1) / 2));
                let square = |y: i32| (0..n).flat_map(move |z| (0..n).map(move |x| add(corner, x, y, z)));
                square(-1).for_each(|q| s.soil(q));
                for y in 0..height {
                    square(y).for_each(|q| {
                        s.log(q);
                    });
                }
                vec![Top { wide: n == 2, ..top(add(corner, 0, height, 0)) }]
            }
            Shape::Forking => forking(s, p, height),
            Shape::Giant => giant(s, p, height),
            Shape::MegaJungle => {
                let mut tops = giant(s, p, height);
                let mut y = height - 2 - s.r.int(4);
                while y > height / 2 {
                    let angle = s.r.float() * std::f32::consts::TAU;
                    let at = |b: i32| ((1.5 + cos(angle) * b as f32) as i32, (1.5 + sin(angle) * b as f32) as i32);
                    for b in 0..5 {
                        let (x, z) = at(b);
                        s.log(add(p, x, y - 3 + b / 2, z));
                    }
                    let (x, z) = at(4);
                    tops.push(Top { radius: -2, ..top(add(p, x, y, z)) });
                    y -= 2 + s.r.int(4);
                }
                tops
            }
            Shape::DarkOak => dark_oak(s, p, height),
            Shape::Fancy => fancy(s, p, height),
            Shape::Bending { leaves_from, length } => {
                let d = random_horizontal(s.r);
                s.soil(below(p));
                let mut tops = vec![];
                let mut q = p;
                for i in 0..height {
                    if i + 1 >= height - 1 + s.r.int(2) {
                        q = step(q, d, 1);
                    }
                    s.log(q);
                    if i >= *leaves_from {
                        tops.push(top(q));
                    }
                    q = above(q);
                }
                for _ in 0..=length.get(s.r) {
                    s.log(q);
                    tops.push(top(q));
                    q = step(q, d, 1);
                }
                tops
            }
            Shape::Branching { steps, chance, length } => {
                let mut tops = vec![];
                for y in 0..height {
                    let q = add(p, 0, y, 0);
                    if s.log(q) && y < height - 1 && s.r.float() < *chance {
                        let d = random_horizontal(s.r);
                        let first = length.get(s.r);
                        let from = (first - length.get(s.r) - 1).max(0);
                        let mut left = steps.get(s.r);
                        let (mut b, mut end, mut i) = (q, y + from, from);
                        while i < height && left > 0 {
                            if i >= 1 {
                                b = (b.0 + STEP[d].0, q.1 + i, b.2 + STEP[d].2);
                                end = y + i + s.log(b) as i32;
                                tops.push(top(b));
                            }
                            i += 1;
                            left -= 1;
                        }
                        if end - y > 1 {
                            tops.push(top((b.0, p.1 + end, b.2)));
                            tops.push(top((b.0, p.1 + end - 2, b.2)));
                        }
                    }
                    if y == height - 1 {
                        tops.push(top(above(q)));
                    }
                }
                tops
            }
            Shape::Cherry { count, length, start, end } => {
                s.soil(below(p));
                let first = (height - 1 + s.r.range(start.0, start.1)).max(0);
                let mut second = (height - 1 + s.r.range(start.0, start.1 - 1)).max(0);
                second += (second >= first) as i32;
                let n = count.get(s.r);
                let trunk = match n {
                    3 => height,
                    2 => first.max(second) + 1,
                    _ => first + 1,
                };
                for y in 0..trunk {
                    s.log(add(p, 0, y, 0));
                }
                let mut tops = vec![];
                if n == 3 {
                    tops.push(top(add(p, 0, trunk, 0)));
                }
                let d = random_horizontal(s.r);
                let sides = [(d, first), (d ^ 1, second)];
                for (d, from) in &sides[..if n >= 2 { 2 } else { 1 }] {
                    let to = height - 1 + end.get(s.r);
                    let longer = *from < trunk - 1 || to < *from;
                    let goal = add(step(p, *d, length.get(s.r) + longer as i32), 0, to, 0);
                    let mut q = add(p, 0, *from, 0);
                    for _ in 0..1 + longer as i32 {
                        q = step(q, *d, 1);
                        s.log_along(q, Some(axis(*d)));
                    }
                    let vertical = if goal.1 > q.1 { UP } else { DOWN };
                    loop {
                        let far = manhattan(q, goal);
                        if far == 0 {
                            break;
                        }
                        let up = s.r.float() < (goal.1 - q.1).abs() as f32 / far as f32;
                        q = step(q, if up { vertical } else { *d }, 1);
                        s.log_along(q, if up { None } else { Some(axis(*d)) });
                    }
                    tops.push(top(above(goal)));
                }
                tops
            }
            Shape::Poplar { above: over, count } => {
                s.soil(below(p));
                let crown = height - over.get(s.r);
                for y in 0..height {
                    let q = add(p, 0, y, 0);
                    s.log(q);
                    let mut dirs = [DOWN, UP, NORTH, SOUTH, WEST, EAST];
                    s.r.shuffle(&mut dirs);
                    if y == crown - 1 {
                        let n = count.get(s.r) as usize;
                        for d in dirs.into_iter().filter(|d| *d > 1).take(n) {
                            s.log_along(step(q, d, 1), Some(axis(d)));
                        }
                    }
                }
                vec![top(add(p, 0, crown, 0))]
            }
        }
    }
}

fn four_soils(s: &mut Site, p: BlockPos) {
    for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        s.soil(add(p, x, -1, z));
    }
}

fn giant(s: &mut Site, p: BlockPos, height: i32) -> Vec<Top> {
    four_soils(s, p);
    for y in 0..height {
        for (x, z) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
            if (x, z) == (0, 0) || y < height - 1 {
                s.log(add(p, x, y, z));
            }
        }
    }
    vec![Top { wide: true, ..top(add(p, 0, height, 0)) }]
}

fn forking(s: &mut Site, p: BlockPos, height: i32) -> Vec<Top> {
    s.soil(below(p));
    let mut tops = vec![];
    let lean = random_horizontal(s.r);
    let from = height - s.r.int(4) - 1;
    let mut left = 3 - s.r.int(3);
    let mut q = p;
    let mut end = None;
    for y in 0..height {
        if y >= from && left > 0 {
            q = step(q, lean, 1);
            left -= 1;
        }
        q.1 = p.1 + y;
        if s.log(q) {
            end = Some(q.1 + 1);
        }
    }
    if let Some(y) = end {
        tops.push(Top { radius: 1, ..top((q.0, y, q.2)) });
    }
    let branch = random_horizontal(s.r);
    if branch != lean {
        let start = from - s.r.int(2) - 1;
        let steps = 1 + s.r.int(3);
        let (mut q, mut end) = (p, None);
        for y in start..height.min(start + steps) {
            if y >= 1 {
                q = step(q, branch, 1);
                q.1 = p.1 + y;
                if s.log(q) {
                    end = Some(q.1 + 1);
                }
            }
        }
        if let Some(y) = end {
            tops.push(top((q.0, y, q.2)));
        }
    }
    tops
}

fn dark_oak(s: &mut Site, p: BlockPos, height: i32) -> Vec<Top> {
    four_soils(s, p);
    let lean = random_horizontal(s.r);
    let from = height - s.r.int(4);
    let mut left = 2 - s.r.int(3);
    let mut q = p;
    let end = p.1 + height - 1;
    for y in 0..height {
        if y >= from && left > 0 {
            q = step(q, lean, 1);
            left -= 1;
        }
        q.1 = p.1 + y;
        if s.w.is_air(q) || s.w.tag(q, "leaves") {
            for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                s.log(add(q, x, 0, z));
            }
        }
    }
    let mut tops = vec![Top { wide: true, ..top((q.0, end, q.2)) }];
    for x in -1..=2 {
        for z in -1..=2 {
            if ((0..=1).contains(&x) && (0..=1).contains(&z)) || s.r.int(3) > 0 {
                continue;
            }
            for y in 0..s.r.int(3) + 2 {
                s.log((p.0 + x, end - y - 1, p.2 + z));
            }
            tops.push(top((p.0 + x, end, p.2 + z)));
        }
    }
    tops
}

/// A straight line of logs, or a check whether one would fit.
fn limb(s: &mut Site, a: BlockPos, b: BlockPos, place: bool) -> bool {
    if !place && a == b {
        return true;
    }
    let d = (b.0 - a.0, b.1 - a.1, b.2 - a.2);
    let n = d.0.abs().max(d.1.abs()).max(d.2.abs());
    let part = |d: i32, i: i32| (0.5 + i as f32 * (d as f32 / n as f32)).floor() as i32;
    for i in 0..=n {
        let q = add(a, part(d.0, i), part(d.1, i), part(d.2, i));
        if place {
            let (x, z) = ((q.0 - a.0).abs(), (q.2 - a.2).abs());
            let along = match x.max(z) {
                0 => "y",
                m if m == x => "x",
                _ => "z",
            };
            s.log_along(q, Some(along));
        } else if !s.free(q) {
            return false;
        }
    }
    true
}

fn fancy(s: &mut Site, p: BlockPos, height: i32) -> Vec<Top> {
    let height = height + 2;
    let trunk = (height as f64 * 0.618).floor() as i32;
    s.soil(below(p));
    let trunk_top = p.1 + trunk;
    let mut y = height - 5;
    let mut crowns = vec![(add(p, 0, y, 0), trunk_top)];
    while y >= 0 {
        let radius = height as f32 / 2.0;
        let away = radius - y as f32;
        let shape = if (y as f32) < height as f32 * 0.3 {
            -1.0
        } else if away == 0.0 {
            radius * 0.5
        } else if away.abs() >= radius {
            0.0
        } else {
            (radius * radius - away * away).sqrt() * 0.5
        };
        if shape >= 0.0 {
            let far = shape as f64 * (s.r.float() as f64 + 0.328);
            let angle = (s.r.float() * 2.0) as f64 * std::f64::consts::PI;
            let (x, z) = ((far * angle.sin() + 0.5).floor() as i32, (far * angle.cos() + 0.5).floor() as i32);
            let start = add(p, x, y - 1, z);
            if limb(s, start, add(start, 0, 5, 0), false) {
                let branch = start.1 as f64 - ((x * x + z * z) as f64).sqrt() * 0.381;
                let base = (p.0, if branch > trunk_top as f64 { trunk_top } else { branch as i32 }, p.2);
                if limb(s, base, start, false) {
                    crowns.push((start, base.1));
                }
            }
        }
        y -= 1;
    }
    limb(s, p, add(p, 0, trunk, 0), true);
    crowns.retain(|(_, base)| (base - p.1) as f64 >= height as f64 * 0.2);
    for (c, base) in &crowns {
        let from = (p.0, *base, p.2);
        if from != *c {
            limb(s, from, *c, true);
        }
    }
    crowns.into_iter().map(|c| top(c.0)).collect()
}

struct Crown {
    shape: Leaves,
    radius: IntP,
    offset: IntP,
    /// Height, or the bare part of the trunk for spruces.
    height: IntP,
}

enum Leaves {
    Blob,
    Fancy,
    Bush,
    Acacia,
    Spruce,
    Pine,
    MegaPine,
    Jungle,
    DarkOak,
    Spread(i32),
    Cherry { wide_holes: f32, corner_holes: f32, hanging: f32, longer: f32 },
    Poplar(f32),
}

impl Crown {
    fn parse(j: &Value) -> Option<Self> {
        let (shape, height) = match j["type"].as_str()? {
            "blob_foliage_placer" => (Leaves::Blob, "height"),
            "fancy_foliage_placer" => (Leaves::Fancy, "height"),
            "bush_foliage_placer" => (Leaves::Bush, "height"),
            "acacia_foliage_placer" => (Leaves::Acacia, ""),
            "spruce_foliage_placer" => (Leaves::Spruce, "trunk_height"),
            "pine_foliage_placer" => (Leaves::Pine, "height"),
            "mega_pine_foliage_placer" => (Leaves::MegaPine, "crown_height"),
            "jungle_foliage_placer" => (Leaves::Jungle, "height"),
            "dark_oak_foliage_placer" => (Leaves::DarkOak, ""),
            "random_spread_foliage_placer" => (Leaves::Spread(j["leaf_placement_attempts"].as_i64()? as i32), "foliage_height"),
            "cherry_foliage_placer" => (
                Leaves::Cherry {
                    wide_holes: float(&j["wide_bottom_layer_hole_chance"]),
                    corner_holes: float(&j["corner_hole_chance"]),
                    hanging: float(&j["hanging_leaves_chance"]),
                    longer: float(&j["hanging_leaves_extension_chance"]),
                },
                "height",
            ),
            "poplar_foliage_placer" => (Leaves::Poplar(float(&j["side_hole_chance"])), "height"),
            _ => return None,
        };
        let height = if height.is_empty() { IntP::Const(0) } else { IntP::parse(&j[height])? };
        Some(Self { shape, radius: IntP::parse(&j["radius"])?, offset: IntP::parse(&j["offset"])?, height })
    }
    fn height(&self, r: &mut Rng, tree: i32) -> i32 {
        match self.shape {
            Leaves::Spruce => 4.max(tree - self.height.get(r)),
            Leaves::DarkOak => 4,
            Leaves::Acacia => 0,
            _ => self.height.get(r),
        }
    }
    fn radius(&self, r: &mut Rng, trunk: i32) -> i32 {
        let n = self.radius.get(r);
        if matches!(self.shape, Leaves::Pine) { n + r.int((trunk + 1).max(1)) } else { n }
    }

    /// Is this place of a row left empty?
    fn skips(&self, r: &mut Rng, (dx, y, dz): BlockPos, n: i32, wide: bool) -> bool {
        let near = |d: i32| if wide { d.abs().min((d - 1).abs()) } else { d.abs() };
        let (x, z) = (near(dx), near(dz));
        let corner = x == n && z == n;
        match self.shape {
            Leaves::Blob => corner && (r.int(2) == 0 || y == 0),
            Leaves::Bush => corner && r.int(2) == 0,
            Leaves::Fancy => (x as f32 + 0.5).powi(2) + (z as f32 + 0.5).powi(2) > (n * n) as f32,
            Leaves::Acacia if y == 0 => (x > 1 || z > 1) && x != 0 && z != 0,
            Leaves::Acacia | Leaves::Spruce | Leaves::Pine => corner && n > 0,
            Leaves::MegaPine | Leaves::Jungle => x + z >= 7 || x * x + z * z > n * n,
            Leaves::DarkOak => {
                if y == 0 && wide && (dx == -n || dx >= n) && (dz == -n || dz >= n) {
                    return true;
                }
                match y {
                    -1 if !wide => corner,
                    1 => x + z > n * 2 - 2,
                    _ => false,
                }
            }
            Leaves::Cherry { wide_holes, corner_holes, .. } => {
                if y == -1 && (x == n || z == n) && r.float() < wide_holes {
                    return true;
                }
                if n > 2 { corner || x + z > n * 2 - 2 && r.float() < corner_holes } else { corner && r.float() < corner_holes }
            }
            Leaves::Spread(_) | Leaves::Poplar(_) => false,
        }
    }
    fn row(&self, s: &mut Site, p: BlockPos, n: i32, y: i32, wide: bool) {
        for x in -n..=n + wide as i32 {
            for z in -n..=n + wide as i32 {
                if !self.skips(s.r, (x, y, z), n, wide) {
                    s.leaf(add(p, x, y, z));
                }
            }
        }
    }

    fn build(&self, s: &mut Site, t: &Top, height: i32, leaf: i32) {
        let off = self.offset.get(s.r);
        let (p, wide) = (t.pos, t.wide);
        let radius = leaf + t.radius;
        match self.shape {
            Leaves::Blob => (off - height..=off).rev().for_each(|y| self.row(s, p, (radius - 1 - y / 2).max(0), y, wide)),
            Leaves::Bush => (off - height..=off).rev().for_each(|y| self.row(s, p, radius - 1 - y, y, wide)),
            Leaves::Fancy => {
                for y in (off - height..=off).rev() {
                    self.row(s, p, leaf + (y != off && y != off - height) as i32, y, wide);
                }
            }
            Leaves::Acacia => {
                let p = add(p, 0, off, 0);
                self.row(s, p, radius, -1 - height, wide);
                self.row(s, p, leaf - 1, -height, wide);
                self.row(s, p, radius - 1, 0, wide);
            }
            Leaves::Spruce => {
                let mut n = s.r.int(2);
                let (mut max, mut min) = (1, 0);
                for y in (-height..=off).rev() {
                    self.row(s, p, n, y, wide);
                    if n >= max {
                        n = min;
                        min = 1;
                        max = (max + 1).min(radius);
                    } else {
                        n += 1;
                    }
                }
            }
            Leaves::Pine => {
                let mut n = 0;
                for y in (off - height..=off).rev() {
                    self.row(s, p, n, y, wide);
                    if n >= 1 && y == off - height + 1 {
                        n -= 1;
                    } else if n < radius {
                        n += 1;
                    }
                }
            }
            Leaves::MegaPine => {
                let mut last = 0;
                for by in p.1 - height + off..=p.1 + off {
                    let y = p.1 - by;
                    let n = radius + (y as f32 / height as f32 * 3.5).floor() as i32;
                    let jagged = y > 0 && n == last && by & 1 == 0;
                    self.row(s, (p.0, by, p.2), n + jagged as i32, 0, wide);
                    last = n;
                }
            }
            Leaves::Jungle => {
                let height = if wide { height } else { 1 + s.r.int(2) };
                (off - height..=off).rev().for_each(|y| self.row(s, p, radius + 1 - y, y, wide));
            }
            Leaves::DarkOak => {
                let p = add(p, 0, off, 0);
                self.row(s, p, leaf + 2, -1, wide);
                self.row(s, p, leaf + if wide { 3 } else { 1 }, 0, wide);
                if wide {
                    self.row(s, p, leaf + 2, 1, wide);
                    if s.r.bool() {
                        self.row(s, p, leaf, 2, wide);
                    }
                }
            }
            Leaves::Spread(tries) => {
                for _ in 0..tries {
                    let mut d = |n: i32| s.r.int(n) - s.r.int(n);
                    let (x, y, z) = (d(leaf), d(height), d(leaf));
                    s.leaf(add(p, x, y, z));
                }
            }
            Leaves::Cherry { hanging, longer, .. } => {
                let p = add(p, 0, off, 0);
                let n = radius - 1;
                self.row(s, p, n - 2, height - 3, wide);
                self.row(s, p, n - 1, height - 4, wide);
                (0..=height - 5).rev().for_each(|y| self.row(s, p, n, y, wide));
                for (n, y) in [(n, -1), (n - 1, -2)] {
                    self.row(s, p, n, y, wide);
                    hang(s, p, n, y, wide, [hanging, longer]);
                }
            }
            Leaves::Poplar(holes) => {
                let p = add(p, 0, off, 0);
                let n = radius - 1;
                let flip = s.r.bool();
                let mut row = |n: i32, y: i32| rhombus(s, p, n, y, wide, height, flip, holes);
                row(n - 2, height - 1);
                row(n - 1, height - 2);
                row(n - 1, height - 3);
                (1..=height - 4).rev().for_each(|y| row(n, y));
                // branches inside the thick part
                for x in -n..=n + wide as i32 {
                    for z in -n..=n + wide as i32 {
                        let (ax, az) = (x.abs(), z.abs());
                        if (az == 0 && n - ax >= 4 || ax == 0 && n - az >= 4) && ax + az <= n * 2 - (cut(x, z, n, false, flip) + 2) {
                            let q = add(p, x, height - 4, z);
                            if s.w.get(q) == s.t.leaves.get(s.w, s.r, q) {
                                let log = with(s.t.log.get(s.w, s.r, q), "axis", if az == 0 { "x" } else { "z" });
                                s.leaves.insert(q);
                                s.w.set(q, log);
                            }
                        }
                    }
                }
                let mut row = |n: i32, y: i32| rhombus(s, p, n, y, wide, height, flip, holes);
                row(n - 1, 0);
                row((n - 2).clamp(1, 2), -1);
            }
        }
    }
}

/// Leaves that hang down from the edge of a row.
fn hang(s: &mut Site, p: BlockPos, n: i32, y: i32, wide: bool, chances: [f32; 2]) {
    let wide = wide as i32;
    let trunk = below(p);
    for along in HORIZONTAL {
        let out = clockwise(along);
        let far = if matches!(out, SOUTH | EAST) { n + wide } else { n };
        let mut q = step(step(add(p, 0, y - 1, 0), out, far), along, -n);
        for _ in -n..n + wide {
            if s.leaves.has(above(q)) {
                let mut leaf = q;
                for c in chances {
                    if manhattan(leaf, trunk) >= 7 || s.r.float() > c || !s.leaf(leaf) {
                        break;
                    }
                    leaf = below(leaf);
                }
            }
            q = step(q, along, 1);
        }
    }
}

/// How much of the corners of a poplar row is missing.
fn cut(x: i32, z: i32, n: i32, partial: bool, flip: bool) -> i32 {
    let small = if flip { x > 0 && z > 0 || z < 0 && x < 0 } else { x > 0 && z < 0 || z > 0 && x < 0 };
    if small { n - 1 } else { n + partial as i32 }
}

#[allow(clippy::too_many_arguments)]
fn rhombus(s: &mut Site, p: BlockPos, n: i32, y: i32, wide: bool, height: i32, flip: bool, holes: f32) {
    let partial = y == height - 1 || y == height - 2;
    for x in -n..=n + wide as i32 {
        for z in -n..=n + wide as i32 {
            let (ax, az) = (x.abs(), z.abs());
            if partial && (ax == n || az == n) {
                continue;
            }
            let hole = (s.r.float() <= holes) as i32;
            if ax + az <= n * 2 - (cut(x, z, n, partial, flip) + hole) {
                s.leaf(add(p, x, y, z));
            }
        }
    }
}

/// Mangrove roots.
struct Mangrove {
    offset: IntP,
    root: Pick,
    above: Option<(Pick, f32)>,
    through: Set,
    muddy_in: Set,
    muddy: Pick,
    width: i32,
    length: i32,
    skew: f32,
}

impl Mangrove {
    fn parse(j: &Value, l: &Loader) -> Option<Self> {
        let (m, a) = (&j["mangrove_root_placement"], &j["above_root_placement"]);
        let above =
            if a.is_null() { None } else { Some((Pick::parse(&a["above_root_provider"], l.heights)?, float(&a["above_root_placement_chance"]))) };
        Some(Self {
            offset: IntP::parse(&j["trunk_offset_y"])?,
            root: Pick::parse(&j["root_provider"], l.heights)?,
            above,
            through: Set::parse(&m["can_grow_through"])?,
            muddy_in: Set::parse(&m["muddy_roots_in"])?,
            muddy: Pick::parse(&m["muddy_roots_provider"], l.heights)?,
            width: m["max_root_width"].as_i64()? as i32,
            length: m["max_root_length"].as_i64()? as i32,
            skew: float(&m["random_skew_chance"]),
        })
    }
    fn fits(&self, w: &Region, p: BlockPos) -> bool {
        soft(w, p) || self.through.has(w.get(p))
    }
    fn trace(&self, w: &Region, r: &mut Rng, p: BlockPos, d: Dir, from: BlockPos, out: &mut Vec<BlockPos>, depth: i32) -> bool {
        if depth == self.length || out.len() as i32 > self.length {
            return false;
        }
        let (down, side) = (below(p), step(p, d, 1));
        let far = manhattan(p, from);
        let next = if far > self.width - 3 && far <= self.width {
            if r.float() < self.skew { vec![down, below(side)] } else { vec![down] }
        } else if far > self.width || r.float() < self.skew {
            vec![down]
        } else {
            vec![if r.bool() { side } else { down }]
        };
        for q in next {
            if self.fits(w, q) {
                out.push(q);
                if !self.trace(w, r, q, d, from, out, depth + 1) {
                    return false;
                }
            }
        }
        true
    }
    /// Places the roots; fails when they don't reach the ground.
    fn build(&self, w: &mut Region, r: &mut Rng, p: BlockPos, trunk: BlockPos, roots: &mut PosSet) -> bool {
        if !(p.1..trunk.1).all(|y| self.fits(w, (p.0, y, p.2))) {
            return false;
        }
        let mut all = vec![below(trunk)];
        for d in HORIZONTAL {
            let start = step(trunk, d, 1);
            let mut found = vec![];
            if !self.trace(w, r, start, d, trunk, &mut found, 0) {
                return false;
            }
            all.extend(found);
            all.push(start);
        }
        let mut put = |w: &mut Region, q: BlockPos, s: State| {
            let s = with(s, "waterlogged", if w.water(q) { "true" } else { "false" });
            roots.insert(q);
            w.set(q, s);
        };
        for q in all {
            if self.muddy_in.has(w.get(q)) {
                let s = self.muddy.get(w, r, q);
                put(w, q, s);
            } else if self.fits(w, q) {
                let s = self.root.get(w, r, q);
                put(w, q, s);
                if let Some((block, chance)) = &self.above
                    && r.float() < *chance
                    && w.is_air(above(q))
                {
                    let s = block.get(w, r, above(q));
                    put(w, above(q), s);
                }
            }
        }
        true
    }
}

impl Feature for Tree {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        let height = self.trunk.base + r.int(self.trunk.rand[0] + 1) + r.int(self.trunk.rand[1] + 1);
        let crown = self.crown.height(r, height);
        let leaf = self.crown.radius(r, height - crown);
        let trunk = self.roots.as_ref().map_or(p, |m| add(p, 0, m.offset.get(r), 0));
        if p.1.min(trunk.1) < w.min + 1 || p.1.max(trunk.1) + height + 1 > w.end {
            return false;
        }
        let mut s = Site { t: self, w, r, logs: PosSet::default(), leaves: PosSet::default() };
        let blocked = (0..=height + 1).find(|y| {
            let n = self.size.at(height, *y);
            !(-n..=n).all(|x| {
                (-n..=n).all(|z| {
                    let q = add(trunk, x, *y, z);
                    s.free(q) && (self.through_vines || !s.w.is(q, info(state::VINE).block))
                })
            })
        });
        let room = blocked.map_or(height, |y| y - 2);
        if room < height && !self.size.clipped.is_some_and(|c| room >= c) {
            return false;
        }
        let mut roots = PosSet::default();
        if let Some(m) = &self.roots
            && !m.build(s.w, s.r, p, trunk, &mut roots)
        {
            return false;
        }
        for t in self.trunk.build(&mut s, trunk, room) {
            self.crown.build(&mut s, &t, crown, leaf);
        }
        let (logs, leaves) = (s.logs, s.leaves);
        if logs.is_empty() && leaves.is_empty() {
            return false;
        }
        let grown = Grown::new(&logs, &leaves, &roots);
        w.record = Some(vec![]);
        for d in &self.decorators {
            d.place(w, r, &grown);
        }
        let added = w.record.take().unwrap_or_default();
        settle(w, &grown, &added);
        true
    }
}

/// Writes the distance to the trunk into the leaves, without it they would wither, and lets plants around the tree react to it.
fn settle(w: &mut Region, g: &Grown, added: &[BlockPos]) {
    let solid = || g.logs.iter().chain(&g.roots).chain(added).copied();
    let bound = |f: fn(&BlockPos) -> i32| {
        let all = solid().chain(g.leaves.iter().copied());
        all.fold((i32::MAX, i32::MIN), |(lo, hi), p| (lo.min(f(&p)), hi.max(f(&p))))
    };
    let (x, y, z) = (bound(|p| p.0), bound(|p| p.1), bound(|p| p.2));
    let inside = |p: BlockPos| (x.0..=x.1).contains(&p.0) && (y.0..=y.1).contains(&p.1) && (z.0..=z.1).contains(&p.2);
    let mut seen: HashSet<BlockPos> = solid().collect();
    let mut edge = g.logs.clone();
    for distance in 1..7 {
        let mut next = vec![];
        for p in edge {
            for d in 0..6 {
                let q = step(p, d, 1);
                if !inside(q) || seen.contains(&q) {
                    continue;
                }
                let s = w.get(q);
                if prop(s, "distance").is_some() && prop_int(s, "distance") >= distance {
                    w.set(q, with(s, "distance", &distance.to_string()));
                    seen.insert(q);
                    next.push(q);
                }
            }
        }
        edge = next;
    }
    seen.extend(&g.leaves);
    for p in solid().chain(g.leaves.iter().copied()) {
        for d in 0..6 {
            let q = step(p, d, 1);
            if !seen.contains(&q) {
                reshape(w, p, d);
                reshape(w, q, d ^ 1);
            }
        }
    }
}

/// What a plant does when the block in direction `d` changed.
fn reshape(w: &mut Region, p: BlockPos, d: Dir) {
    let s = w.get(p);
    if info(s).is(flag::AIR) || info(s).collision != 0 || info(s).block == info(state::WATER).block {
        return;
    }
    if info(s).block != info(state::VINE).block {
        let half = is_double_plant(s).then(|| prop(s, "half")).flatten();
        let headless = half == Some("lower") && !w.is(above(p), info(s).block);
        if headless || !survives(w, s, p) {
            w.set(p, if w.water(p) { state::WATER } else { state::AIR });
        }
        return;
    }
    if d == DOWN {
        return;
    }
    let over = w.get(above(p));
    let hangs = |f: Dir| info(over).block == info(s).block && prop_on(over, NAMES[f]);
    let mut new = s;
    for f in [UP, NORTH, EAST, SOUTH, WEST] {
        if prop_on(s, NAMES[f]) && !w.clings(step(p, f, 1), f ^ 1) && !(f != UP && hangs(f)) {
            new = with(new, NAMES[f], "false");
        }
    }
    let holds = [UP, NORTH, EAST, SOUTH, WEST].iter().any(|f| prop_on(new, NAMES[*f]));
    w.set(p, if holds { new } else { state::AIR });
}

/// A finished tree for the decorators; lists are ordered from the bottom up.
struct Grown {
    logs: Vec<BlockPos>,
    leaves: Vec<BlockPos>,
    roots: Vec<BlockPos>,
}

impl Grown {
    fn new(logs: &PosSet, leaves: &PosSet, roots: &PosSet) -> Self {
        let sorted = |s: &PosSet| {
            let mut v = s.list();
            v.sort_by_key(|p| p.1);
            v
        };
        Self { logs: sorted(logs), leaves: sorted(leaves), roots: sorted(roots) }
    }
    /// The lowest parts, which stand on the ground.
    fn foot(&self) -> Vec<BlockPos> {
        let v: Vec<BlockPos> = match (self.roots.first(), self.logs.first()) {
            (None, _) => self.logs.clone(),
            (Some(r), Some(l)) if r.1 == l.1 => self.logs.iter().chain(&self.roots).copied().collect(),
            _ => self.roots.clone(),
        };
        let y = v.first().map_or(0, |p| p.1);
        v.into_iter().filter(|p| p.1 == y).collect()
    }
}

enum Decorator {
    Ground { tries: i32, radius: i32, height: i32, block: Pick },
    Shelf(f32),
    Beehive(f32),
    TrunkVine,
    LeafVine(f32),
    OnLeaves { chance: f32, xz: i32, y: i32, block: Pick, room: i32, dirs: Vec<Dir> },
    OnLogs { chance: f32, block: Pick, dirs: Vec<Dir> },
    Cocoa(f32),
    Soil(Pick),
    Heart(f32),
    Moss { leaves: f32, trunk: f32, ground: f32, patch: Arc<Placed> },
}

fn shuffled(v: &[BlockPos], r: &mut Rng) -> Vec<BlockPos> {
    let mut v = v.to_vec();
    r.shuffle(&mut v);
    v
}

impl Decorator {
    fn parse(j: &Value, l: &Loader) -> Option<Self> {
        let int = |k: &str, d: i32| j[k].as_i64().map_or(d, |v| v as i32);
        let chance = float(&j["probability"]);
        let pick = |k: &str| Pick::parse(&j[k], l.heights);
        let dirs = || j["directions"].as_array()?.iter().map(|d| dir_of(d.as_str()?)).collect::<Option<Vec<_>>>();
        Some(match j["type"].as_str()? {
            "place_on_ground" => {
                Self::Ground { tries: int("tries", 128), radius: int("radius", 2), height: int("height", 1), block: pick("block_state_provider")? }
            }
            "shelf_mushroom" => Self::Shelf(chance),
            "beehive" => Self::Beehive(chance),
            "trunk_vine" => Self::TrunkVine,
            "leave_vine" => Self::LeafVine(chance),
            "attached_to_leaves" => Self::OnLeaves {
                chance,
                xz: int("exclusion_radius_xz", 0),
                y: int("exclusion_radius_y", 0),
                block: pick("block_provider")?,
                room: int("required_empty_blocks", 1),
                dirs: dirs()?,
            },
            "attached_to_logs" => Self::OnLogs { chance, block: pick("block_provider")?, dirs: dirs()? },
            "cocoa" => Self::Cocoa(chance),
            "alter_ground" => Self::Soil(pick("provider")?),
            "creaking_heart" => Self::Heart(chance),
            "pale_moss" => Self::Moss {
                leaves: float(&j["leaves_probability"]),
                trunk: float(&j["trunk_probability"]),
                ground: float(&j["ground_probability"]),
                patch: l.placed(&"pale_moss_patch".into())?,
            },
            _ => return None,
        })
    }

    fn place(&self, w: &mut Region, r: &mut Rng, g: &Grown) {
        match self {
            Self::Ground { tries, radius, height, block } => {
                let foot = g.foot();
                let (Some(x0), Some(x1)) = (foot.iter().map(|p| p.0).min(), foot.iter().map(|p| p.0).max()) else { return };
                let (z0, z1) = foot.iter().fold((i32::MAX, i32::MIN), |a, p| (a.0.min(p.2), a.1.max(p.2)));
                let y = foot[0].1;
                for _ in 0..*tries {
                    let x = r.range(x0 - radius, x1 + radius);
                    let y = r.range(y - height, y + height);
                    let q = (x, y + 1, r.range(z0 - radius, z1 + radius));
                    let ground = below(q);
                    if (w.is_air(q) || w.is(q, info(state::VINE).block)) && w.opaque(ground) && w.height(Height::MotionNoLeaves, q.0, q.2) <= q.1 {
                        let s = block.get(w, r, q);
                        w.set(q, s);
                    }
                }
            }
            Self::Shelf(chance) => shelf_mushrooms(*chance, w, r, g),
            Self::Beehive(chance) => beehive(*chance, w, r, g),
            Self::TrunkVine => {
                for p in &g.logs {
                    for d in [WEST, EAST, NORTH, SOUTH] {
                        let q = step(*p, d, 1);
                        if r.int(3) > 0 && w.is_air(q) {
                            w.set(q, with(state::VINE, NAMES[d ^ 1], "true"));
                        }
                    }
                }
            }
            Self::LeafVine(chance) => {
                for p in &g.leaves {
                    for d in [WEST, EAST, NORTH, SOUTH] {
                        let q = step(*p, d, 1);
                        if r.float() < *chance && w.is_air(q) {
                            let vine = with(state::VINE, NAMES[d ^ 1], "true");
                            w.set(q, vine);
                            for i in 1..=4 {
                                if !w.is_air(add(q, 0, -i, 0)) {
                                    break;
                                }
                                w.set(add(q, 0, -i, 0), vine);
                            }
                        }
                    }
                }
            }
            Self::OnLeaves { chance, xz, y, block, room, dirs } => {
                let mut taken: HashSet<BlockPos> = HashSet::default();
                for p in shuffled(&g.leaves, r) {
                    let d = dirs[r.int(dirs.len() as i32) as usize];
                    let q = step(p, d, 1);
                    if taken.contains(&q) || r.float() >= *chance || !(1..=*room).all(|i| w.is_air(step(p, d, i))) {
                        continue;
                    }
                    for dx in -xz..=*xz {
                        for dy in -y..=*y {
                            for dz in -xz..=*xz {
                                taken.insert(add(q, dx, dy, dz));
                            }
                        }
                    }
                    let s = block.get(w, r, q);
                    w.set(q, s);
                }
            }
            Self::OnLogs { chance, block, dirs } => {
                for p in shuffled(&g.logs, r) {
                    let q = step(p, dirs[r.int(dirs.len() as i32) as usize], 1);
                    if r.float() <= *chance && w.is_air(q) {
                        let s = block.get(w, r, q);
                        w.set(q, s);
                    }
                }
            }
            Self::Cocoa(chance) => {
                if r.float() >= *chance {
                    return;
                }
                for p in g.logs.iter().filter(|p| p.1 - g.logs[0].1 <= 2) {
                    for d in HORIZONTAL {
                        let q = step(*p, d ^ 1, 1);
                        if r.float() <= 0.25 && w.is_air(q) {
                            let age = r.int(3).to_string();
                            w.set(q, with(with(state::COCOA, "age", &age), "facing", NAMES[d]));
                        }
                    }
                }
            }
            Self::Soil(block) => {
                let circle = |w: &mut Region, r: &mut Rng, p: BlockPos| {
                    for x in -2..=2i32 {
                        for z in -2..=2i32 {
                            if x.abs() == 2 && z.abs() == 2 {
                                continue;
                            }
                            for y in (-3..=2).rev() {
                                let q = add(p, x, y, z);
                                if let Some(s) = block.optional(w, r, q) {
                                    w.set(q, s);
                                    break;
                                }
                                if y < 0 && !w.is_air(q) {
                                    break;
                                }
                            }
                        }
                    }
                };
                for p in g.foot() {
                    for (x, z) in [(-1, -1), (2, -1), (-1, 2), (2, 2)] {
                        circle(w, r, add(p, x, 0, z));
                    }
                    for _ in 0..5 {
                        let n = r.int(64);
                        let (x, z) = (n % 8, n / 8);
                        if x == 0 || x == 7 || z == 0 || z == 7 {
                            circle(w, r, add(p, x - 3, 0, z - 3));
                        }
                    }
                }
            }
            Self::Heart(chance) => {
                if g.logs.is_empty() || r.float() >= *chance {
                    return;
                }
                let spot = shuffled(&g.logs, r).into_iter().find(|p| (0..6).all(|d| w.tag(step(*p, d, 1), "logs")));
                if let Some(p) = spot {
                    w.set(p, with(with(state::CREAKING_HEART, "creaking_heart_state", "dormant"), "natural", "true"));
                }
            }
            Self::Moss { leaves, trunk, ground, patch } => {
                let logs = shuffled(&g.logs, r);
                let Some(lowest) = logs.iter().copied().reduce(|a, b| if b.1 < a.1 { b } else { a }) else { return };
                if r.float() < *ground {
                    patch.place(w, r, above(lowest));
                }
                for (list, chance) in [(&g.logs, trunk), (&g.leaves, leaves)] {
                    for p in list {
                        let mut q = below(*p);
                        if r.float() >= *chance || !w.is_air(q) {
                            continue;
                        }
                        while w.is_air(below(q)) && (r.float() as f64) >= 0.5 {
                            w.set(q, with(state::PALE_HANGING_MOSS, "tip", "false"));
                            q = below(q);
                        }
                        w.set(q, with(state::PALE_HANGING_MOSS, "tip", "true"));
                    }
                }
            }
        }
    }
}

fn beehive(chance: f32, w: &mut Region, r: &mut Rng, g: &Grown) {
    let (Some(first), Some(last)) = (g.logs.first(), g.logs.last()) else { return };
    if r.float() >= chance {
        return;
    }
    let y = match g.leaves.first() {
        Some(leaf) => (leaf.1 - 1).max(first.1 + 1),
        None => (first.1 + 1 + r.int(3)).min(last.1),
    };
    let mut spots: Vec<BlockPos> = g.logs.iter().filter(|p| p.1 == y).flat_map(|p| [EAST, SOUTH, WEST].map(|d| step(*p, d, 1))).collect();
    r.shuffle(&mut spots);
    let Some(p) = spots.into_iter().find(|p| w.is_air(*p) && w.is_air(step(*p, SOUTH, 1))) else { return };
    w.set(p, with(state::BEE_NEST, "facing", "south"));
    let bees = (0..2 + r.int(2))
        .map(|_| {
            Nbt::Compound(vec![
                ("entity_data".into(), Nbt::Compound(vec![("id".into(), Nbt::String("minecraft:bee".into()))])),
                ("ticks_in_hive".into(), Nbt::Int(r.int(599))),
                ("min_ticks_in_hive".into(), Nbt::Int(600)),
            ])
        })
        .collect();
    let mut be = BlockEntity::new(block_entity::BEEHIVE, 0);
    be.nbt = Nbt::Compound(vec![("bees".into(), Nbt::List(bees))]);
    w.set_entity(p, be);
}

fn shelf_mushrooms(chance: f32, w: &mut Region, r: &mut Rng, g: &Grown) {
    if r.float() >= chance || g.logs.is_empty() {
        return;
    }
    let block = info(state::SHELF_MUSHROOM).block;
    let water = info(state::WATER).block;
    let (first, last) = (g.logs[0], g.logs[g.logs.len() - 1]);
    let lying = first.1 == last.1;
    let dirs = if !lying {
        let d = random_horizontal(r);
        [d, clockwise(d)]
    } else if first.0 != last.0 {
        [NORTH, SOUTH]
    } else {
        [EAST, WEST]
    };
    for p in g.logs.iter().filter(|p| lying || (1..=4).contains(&(p.1 - first.1))) {
        for d in dirs {
            if r.float() > 0.25 {
                continue;
            }
            let q = step(*p, d, 1);
            if !info(w.get(q)).is(flag::REPLACEABLE) || w.is(q, water) || HORIZONTAL.iter().any(|d| w.is(step(q, *d, 1), water)) {
                continue;
            }
            let beside = |p: BlockPos| HORIZONTAL.iter().any(|d| w.is(step(p, *d, 1), block));
            if if lying { beside(q) || beside(*p) } else { w.is(below(q), block) } {
                continue;
            }
            let age = r.int(2).to_string();
            w.set(q, with(with(state::SHELF_MUSHROOM, "age", &age), "facing", NAMES[d]));
            if !lying {
                break;
            }
        }
    }
}

/// A stump with its trunk lying next to it.
struct Fallen {
    log: Pick,
    length: IntP,
    stump: Vec<Decorator>,
    lying: Vec<Decorator>,
}

impl Fallen {
    fn logs(&self, w: &mut Region, r: &mut Rng, at: impl Iterator<Item = BlockPos>, along: Option<Dir>, decorators: &[Decorator]) {
        let mut set = PosSet::default();
        for p in at {
            let s = self.log.get(w, r, p);
            w.set(p, along.map_or(s, |d| with(s, "axis", axis(d))));
            set.insert(p);
        }
        let none = PosSet::default();
        let g = Grown::new(&set, &none, &none);
        for d in decorators {
            d.place(w, r, &g);
        }
    }
}

impl Feature for Fallen {
    fn place(&self, w: &mut Region, r: &mut Rng, p: BlockPos) -> bool {
        self.logs(w, r, [p].into_iter(), None, &self.stump);
        let d = random_horizontal(r);
        let length = self.length.get(r) - 2;
        let mut start = above(step(p, d, 2 + r.int(2)));
        let grounded = |w: &Region, p: BlockPos| w.sturdy(below(p), UP);
        for _ in 0..6 {
            if soft(w, start) && grounded(w, start) {
                break;
            }
            start = below(start);
        }
        let mut gap = 0;
        for i in 0..length {
            let q = step(start, d, i);
            gap = if grounded(w, q) { 0 } else { gap + 1 };
            if !soft(w, q) || gap > 2 {
                return true;
            }
        }
        self.logs(w, r, (0..length).map(|i| step(start, d, i)), Some(d), &self.lying);
        true
    }
}
