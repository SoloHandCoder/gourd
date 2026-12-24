//! Evaluates the game's density function graphs.
//!
//! Functions are compiled into an arena of nodes, equal subgraphs share a node. Whole volumes are evaluated at a time;
//! parts that do not depend on y are evaluated once per column.
use crate::data::WG;
use crate::noise::{Blended, Simplex, Stack};
use crate::rng::{Positional, Rng};
use gourd_data::fast::HashMap;
use serde_json::Value;
use std::rc::Rc;
use std::sync::Arc;

/// A regular grid of sample points. Values are ordered x, z, y with y changing fastest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Vol {
    pub size: [usize; 3],
    pub min: [i32; 3],
    pub step: [i32; 3],
}

impl Vol {
    pub fn blocks(size: [usize; 3], min: [i32; 3]) -> Self {
        Self { size, min, step: [1; 3] }
    }
    #[inline]
    pub fn x(&self, i: usize) -> i32 {
        self.min[0] + i as i32 * self.step[0]
    }
    #[inline]
    pub fn y(&self, i: usize) -> i32 {
        self.min[1] + i as i32 * self.step[1]
    }
    #[inline]
    pub fn z(&self, i: usize) -> i32 {
        self.min[2] + i as i32 * self.step[2]
    }
    pub fn len(&self) -> usize {
        self.size[0] * self.size[1] * self.size[2]
    }
    #[inline]
    pub fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (x * self.size[2] + z) * self.size[1] + y
    }
    /// The same columns with a single sample at y 0.
    fn flat(&self) -> Self {
        Self { size: [self.size[0], 1, self.size[2]], min: [self.min[0], 0, self.min[2]], step: [self.step[0], 1, self.step[2]] }
    }
    /// Index of a block position if it is one of the samples.
    fn find(&self, p: [i32; 3]) -> Option<usize> {
        let mut i = [0; 3];
        for a in 0..3 {
            let d = p[a] - self.min[a];
            if d < 0 || d % self.step[a] != 0 || (d / self.step[a]) as usize >= self.size[a] {
                return None;
            }
            i[a] = (d / self.step[a]) as usize;
        }
        Some(self.index(i[0], i[1], i[2]))
    }
}

pub type Id = u32;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
}
#[derive(Clone, Copy, Debug)]
enum Un {
    Abs,
    Square,
    Cube,
    Negate,
    Squeeze,
    /// Scales negative values.
    Leaky(f32),
    Clamp(f32, f32),
}

struct Spline {
    /// Index into the coordinate list of the node.
    coord: usize,
    at: Vec<f32>,
    values: Vec<SplineValue>,
    slope: Vec<f32>,
}
enum SplineValue {
    Const(f32),
    Spline(Spline),
}

enum Node {
    Const(f32),
    Gradient {
        axis: usize,
        from: i32,
        lo: i32,
        hi: i32,
        value: f32,
        factor: f32,
    },
    Noise {
        noise: Arc<Stack>,
        xz: f64,
        y: f64,
    },
    /// Horizontal coordinates moved by two other functions.
    Shifted {
        noise: Arc<Stack>,
        xz: f64,
        y: f64,
        dx: Id,
        dz: Id,
    },
    /// Samples (x, 0, z) or (z, x, 0), a quarter as dense and four times as large.
    Shift {
        noise: Arc<Stack>,
        swapped: bool,
    },
    Blended(Blended),
    EndIslands(Simplex),
    Distance([i32; 3]),
    Bin(Bin, Id, Id),
    Un(Un, Id),
    Lerp(Id, Id, Id),
    Range {
        input: Id,
        lo: f32,
        hi: f32,
        inside: Id,
        outside: Id,
    },
    Select {
        input: Id,
        limits: Vec<f32>,
        cases: Vec<Id>,
    },
    Spline {
        coords: Vec<Id>,
        spline: Spline,
    },
    TopSurface {
        density: Id,
        upper: Id,
        lower: i32,
        cell: i32,
    },
    Upscale {
        input: Id,
        cell: [i32; 3],
    },
    Slice {
        axis: usize,
        at: i32,
        input: Id,
    },
}

const X: u8 = 1;
const Y: u8 = 2;
const Z: u8 = 4;

struct Entry {
    node: Node,
    axes: u8,
    /// Worth remembering results of.
    cached: bool,
}

/// Compiles density functions for one dimension and seed.
pub struct Graph {
    nodes: Vec<Entry>,
    ids: HashMap<String, Id>,
    noises: HashMap<String, Arc<Stack>>,
    pub random: Positional,
    seed: i64,
    legacy: bool,
}

const NOWHERE: ([i32; 3], f32) = ([i32::MIN; 3], 0.0);
type Memo = Vec<(Vol, Rc<Vec<f32>>)>;

/// Remembers results while one chunk is generated.
#[derive(Default)]
pub struct Scratch {
    volumes: HashMap<Id, Memo>,
    /// The last single point of every function.
    points: Vec<([i32; 3], f32)>,
    /// Where single points are being asked for.
    bounds: Option<Vol>,
    corners: Vec<Option<Corners>>,
}

/// The corners of cells that single points are interpolated between. Those not needed yet are NaN.
struct Corners {
    /// The first corner, in cells.
    min: [i32; 3],
    size: [i32; 3],
    values: Vec<f32>,
}
impl Corners {
    /// Index of the lowest corner of a cell, if the grid has all of them.
    fn find(&self, c: [i32; 3]) -> Option<usize> {
        let o: [i32; 3] = std::array::from_fn(|a| c[a] - self.min[a]);
        (0..3).all(|a| o[a] >= 0 && o[a] + 1 < self.size[a]).then(|| ((o[0] * self.size[2] + o[2]) * self.size[1] + o[1]) as usize)
    }
}
/// The entry of a function in a list that grows as needed.
fn slot<T: Clone>(list: &mut Vec<T>, id: Id, empty: T) -> &mut T {
    if list.len() <= id as usize {
        list.resize(id as usize + 1, empty);
    }
    &mut list[id as usize]
}

fn num(j: &Value) -> f32 {
    j.as_f64().unwrap_or_default() as f32
}

impl Graph {
    pub fn new(seed: i64, legacy: bool) -> Self {
        let random = if legacy { Rng::legacy(seed) } else { Rng::xoro(seed) }.positional();
        Self { nodes: vec![], ids: HashMap::default(), noises: HashMap::default(), random, seed, legacy }
    }
    pub fn noise(&mut self, name: &str) -> Arc<Stack> {
        if let Some(n) = self.noises.get(name) {
            return n.clone();
        }
        let j = &WG["noise"][name];
        assert!(j.is_object(), "unknown noise {name}");
        let s = match name {
            "nether/temperature" => Stack::legacy(j, &mut Rng::legacy(self.seed)),
            "nether/vegetation" => Stack::legacy(j, &mut Rng::legacy(self.seed.wrapping_add(1))),
            _ => Stack::normal(j, &mut self.random.id(name)),
        };
        self.noises.entry(name.into()).or_insert(Arc::new(s)).clone()
    }

    fn push(&mut self, node: Node, axes: u8) -> Id {
        self.nodes.push(Entry { node, axes, cached: false });
        self.nodes.len() as Id - 1
    }
    fn axes(&self, id: Id) -> u8 {
        self.nodes[id as usize].axes
    }
    fn constant(&self, id: Id) -> Option<f32> {
        if let Node::Const(v) = self.nodes[id as usize].node { Some(v) } else { None }
    }

    /// Compiles a function given as a number, a name or an object.
    pub fn compile(&mut self, j: &Value) -> Id {
        let key = j.to_string();
        if let Some(&id) = self.ids.get(&key) {
            // shared by several users
            let e = &mut self.nodes[id as usize];
            e.cached |= !matches!(e.node, Node::Const(_) | Node::Gradient { .. });
            return id;
        }
        let id = match j {
            Value::String(name) => {
                let f = &WG["density_function"][name.as_str()];
                assert!(!f.is_null(), "unknown density function {name}");
                self.compile(f)
            }
            Value::Object(_) => self.object(j),
            _ => self.push(Node::Const(num(j)), 0),
        };
        self.ids.insert(key, id);
        id
    }

    fn object(&mut self, j: &Value) -> Id {
        let f64_of = |k: &str| j[k].as_f64().unwrap_or(0.0);
        let int = |v: &Value| v.as_i64().unwrap_or(0) as i32;
        let axis = |v: &Value| ["x", "y", "z"].iter().position(|a| v == a).unwrap_or(1);
        let ty = j["type"].as_str().unwrap_or_default();
        match ty {
            "cache" => {
                let id = self.compile(&j["input"]);
                let e = &mut self.nodes[id as usize];
                e.cached = !matches!(e.node, Node::Const(_));
                id
            }
            // Only matter next to chunks from old versions.
            "blend_density" => self.compile(&j["input"]),
            "blend_alpha" => self.push(Node::Const(1.0), 0),
            "blend_offset" | "beardifier" => self.push(Node::Const(0.0), 0),
            "gradient" => {
                let axis = axis(&j["axis"]);
                let (from, to) = (int(&j["from_coordinate"]), int(&j["to_coordinate"]));
                let (a, b) = (num(&j["from_value"]), num(&j["to_value"]));
                let node = Node::Gradient { axis, from, lo: from.min(to), hi: from.max(to), value: a, factor: (b - a) / (to - from) as f32 };
                self.push(node, 1 << axis)
            }
            "noise" => {
                let noise = self.noise(j["noise"].as_str().unwrap());
                let (xz, y) = (f64_of("xz_scale"), f64_of("y_scale"));
                let axes = if xz != 0.0 { X | Z } else { 0 } | if y != 0.0 { Y } else { 0 };
                if j["shift_x"].is_null() && j["shift_z"].is_null() {
                    return self.push(Node::Noise { noise, xz, y }, axes);
                }
                let (dx, dz) = (self.compile(&j["shift_x"]), self.compile(&j["shift_z"]));
                let axes = axes | self.axes(dx) | self.axes(dz);
                self.push(Node::Shifted { noise, xz, y, dx, dz }, axes)
            }
            "shift_a" | "shift_b" => {
                let noise = self.noise(j["noise"].as_str().unwrap());
                self.push(Node::Shift { noise, swapped: ty == "shift_b" }, X | Z)
            }
            "old_blended_noise" => {
                let mut r = if self.legacy { Rng::legacy(self.seed) } else { self.random.id("terrain") };
                self.push(Node::Blended(Blended::new(j, &mut r)), X | Y | Z)
            }
            "end_outer_islands" => {
                let mut r = Rng::legacy(self.seed);
                r.skip(17292);
                self.push(Node::EndIslands(Simplex::new(&mut r)), X | Z)
            }
            "distance_to_point" => {
                let p = &j["point"];
                self.push(Node::Distance([int(&p[0]), int(&p[1]), int(&p[2])]), X | Y | Z)
            }
            "add" | "sub" | "mul" | "div" | "min" | "max" => {
                let op = match ty {
                    "add" => Bin::Add,
                    "sub" => Bin::Sub,
                    "mul" => Bin::Mul,
                    "div" => Bin::Div,
                    "min" => Bin::Min,
                    _ => Bin::Max,
                };
                let (a, b) = (self.compile(&j["left"]), self.compile(&j["right"]));
                if op == Bin::Add && self.constant(b) == Some(0.0) {
                    return a;
                }
                let axes = self.axes(a) | self.axes(b);
                self.push(Node::Bin(op, a, b), axes)
            }
            "abs" | "square" | "cube" | "negate" | "squeeze" | "half_negative" | "quarter_negative" | "clamp" => {
                let op = match ty {
                    "abs" => Un::Abs,
                    "square" => Un::Square,
                    "cube" => Un::Cube,
                    "negate" => Un::Negate,
                    "squeeze" => Un::Squeeze,
                    "half_negative" => Un::Leaky(0.5),
                    "quarter_negative" => Un::Leaky(0.25),
                    _ => Un::Clamp(num(&j["min"]), num(&j["max"])),
                };
                let a = self.compile(&j["input"]);
                self.push(Node::Un(op, a), self.axes(a))
            }
            "lerp" => {
                let [t, a, b] = ["alpha", "first", "second"].map(|k| self.compile(&j[k]));
                match self.constant(t) {
                    Some(0.0) => a,
                    Some(1.0) => b,
                    _ => self.push(Node::Lerp(t, a, b), self.axes(t) | self.axes(a) | self.axes(b)),
                }
            }
            "range_choice" => {
                let [input, inside, outside] = ["input", "when_in_range", "when_out_of_range"].map(|k| self.compile(&j[k]));
                let axes = self.axes(input) | self.axes(inside) | self.axes(outside);
                self.push(Node::Range { input, lo: num(&j["min_inclusive"]), hi: num(&j["max_exclusive"]), inside, outside }, axes)
            }
            "interval_select" => {
                let input = self.compile(&j["input"]);
                let cases: Vec<Id> = j["functions"].as_array().unwrap().iter().map(|f| self.compile(f)).collect();
                let axes = cases.iter().fold(self.axes(input), |a, c| a | self.axes(*c));
                let limits = j["thresholds"].as_array().unwrap().iter().map(num).collect();
                self.push(Node::Select { input, limits, cases }, axes)
            }
            "spline" => {
                let mut coords = vec![];
                let spline = self.spline(&j["spline"], &mut coords);
                let axes = coords.iter().fold(0, |a, c| a | self.axes(*c));
                match spline {
                    SplineValue::Const(v) => self.push(Node::Const(v), 0),
                    SplineValue::Spline(spline) => self.push(Node::Spline { coords, spline }, axes),
                }
            }
            "find_top_surface" => {
                let (density, upper) = (self.compile(&j["density"]), self.compile(&j["upper_bound"]));
                let axes = (self.axes(density) | self.axes(upper)) & !Y;
                self.push(Node::TopSurface { density, upper, lower: int(&j["lower_bound"]), cell: int(&j["cell_height"]) }, axes)
            }
            "upscale" => {
                let input = self.compile(&j["input"]);
                let cell = ["x", "y", "z"].map(|a| {
                    assert!(j[a]["mode"] == "interpolate_linear", "unsupported upscale mode");
                    int(&j[a]["cell_size"])
                });
                self.push(Node::Upscale { input, cell }, self.axes(input))
            }
            "slice" => {
                let input = self.compile(&j["input"]);
                let axis = axis(&j["axis"]);
                self.push(Node::Slice { axis, at: int(&j["coordinate"]), input }, self.axes(input) & !(1 << axis))
            }
            _ => panic!("unsupported density function {ty}"),
        }
    }
    fn spline(&mut self, j: &Value, coords: &mut Vec<Id>) -> SplineValue {
        let Some(points) = j["points"].as_array() else { return SplineValue::Const(num(j)) };
        let id = self.compile(&j["coordinate"]);
        let coord = coords.iter().position(|c| *c == id).unwrap_or_else(|| {
            coords.push(id);
            coords.len() - 1
        });
        SplineValue::Spline(Spline {
            coord,
            at: points.iter().map(|p| num(&p["location"])).collect(),
            slope: points.iter().map(|p| num(&p["derivative"])).collect(),
            values: points.iter().map(|p| self.spline(&p["value"], coords)).collect(),
        })
    }

    /// Evaluates a function over a volume.
    pub fn sample(&self, id: Id, v: &Vol, s: &mut Scratch) -> Rc<Vec<f32>> {
        let e = &self.nodes[id as usize];
        if e.cached
            && let Some((_, r)) = s.volumes.get(&id).and_then(|m| m.iter().find(|(k, _)| k == v))
        {
            return r.clone();
        }
        let r = if e.axes & Y == 0 && v.size[1] > 1 {
            let flat = self.sample(id, &v.flat(), s);
            let mut out = Vec::with_capacity(v.len());
            flat.iter().for_each(|x| out.resize(out.len() + v.size[1], *x));
            Rc::new(out)
        } else {
            Rc::new(self.eval(&e.node, v, s))
        };
        if e.cached {
            s.volumes.entry(id).or_default().push((*v, r.clone()));
        }
        r
    }
    /// Like `sample`, but the result can be changed in place.
    fn owned(&self, id: Id, v: &Vol, s: &mut Scratch) -> Vec<f32> {
        Rc::try_unwrap(self.sample(id, v, s)).unwrap_or_else(|r| (*r).clone())
    }

    fn eval(&self, node: &Node, v: &Vol, s: &mut Scratch) -> Vec<f32> {
        match node {
            Node::Const(c) => vec![*c; v.len()],
            Node::Gradient { axis, .. } => {
                let mut out = Vec::with_capacity(v.len());
                let line: Vec<f32> = (0..v.size[*axis]).map(|i| gradient(node, v.min[*axis] + i as i32 * v.step[*axis])).collect();
                for x in 0..v.size[0] {
                    for z in 0..v.size[2] {
                        match axis {
                            0 => out.resize(out.len() + v.size[1], line[x]),
                            1 => out.extend_from_slice(&line),
                            _ => out.resize(out.len() + v.size[1], line[z]),
                        }
                    }
                }
                out
            }
            Node::Noise { noise, xz, y } => {
                let mut out = vec![0.0; v.len()];
                noise.add(&mut out, v, *xz, *y, 1.0);
                out
            }
            Node::Blended(b) => {
                let mut out = vec![0.0; v.len()];
                b.fill(&mut out, v);
                out
            }
            Node::Bin(op, a, b) => {
                if let Some(c) = self.constant(*b) {
                    let mut out = self.owned(*a, v, s);
                    match op {
                        Bin::Add => out.iter_mut().for_each(|x| *x += c),
                        Bin::Sub => out.iter_mut().for_each(|x| *x -= c),
                        Bin::Mul => out.iter_mut().for_each(|x| *x *= c),
                        _ => out.iter_mut().for_each(|x| *x = binary(*op, *x, c)),
                    }
                    return out;
                }
                let mut out = self.owned(*a, v, s);
                let r = self.sample(*b, v, s);
                let pairs = out.iter_mut().zip(r.iter());
                match op {
                    Bin::Add => pairs.for_each(|(x, y)| *x += y),
                    Bin::Sub => pairs.for_each(|(x, y)| *x -= y),
                    Bin::Mul => pairs.for_each(|(x, y)| *x *= y),
                    Bin::Div => pairs.for_each(|(x, y)| *x /= y),
                    Bin::Min => pairs.for_each(|(x, y)| *x = if *y < *x { *y } else { *x }),
                    Bin::Max => pairs.for_each(|(x, y)| *x = if *y > *x { *y } else { *x }),
                }
                out
            }
            Node::Un(op, a) => {
                let mut out = self.owned(*a, v, s);
                match *op {
                    Un::Abs => out.iter_mut().for_each(|x| *x = x.abs()),
                    Un::Clamp(lo, hi) => out.iter_mut().for_each(|x| *x = x.clamp(lo, hi)),
                    op => out.iter_mut().for_each(|x| *x = unary(op, *x)),
                }
                out
            }
            Node::Lerp(t, a, b) => {
                let mut out = self.owned(*t, v, s);
                // skip what is hidden everywhere
                let (use_a, use_b) = (out.iter().any(|t| *t != 1.0), out.iter().any(|t| *t != 0.0));
                let a = if use_a { self.sample(*a, v, s) } else { Rc::new(vec![0.0; out.len()]) };
                let b = if use_b { self.sample(*b, v, s) } else { Rc::new(vec![0.0; out.len()]) };
                for ((t, a), b) in out.iter_mut().zip(a.iter()).zip(b.iter()) {
                    *t = lerp(*t, *a, *b);
                }
                out
            }
            Node::Range { input, lo, hi, inside, outside } => {
                let r = self.range_by_height(*input, *lo, *hi, [*outside, *inside], v, s);
                r.unwrap_or_else(|| {
                    let input = self.sample(*input, v, s);
                    let pick: Vec<u8> = input.iter().map(|x| (*x >= *lo && *x < *hi) as u8).collect();
                    self.select(&pick, &[*outside, *inside], v, s)
                })
            }
            Node::Select { input, limits, cases } => {
                let input = self.sample(*input, v, s);
                let pick: Vec<u8> = input.iter().map(|x| limits.iter().position(|l| x < l).unwrap_or(limits.len()) as u8).collect();
                self.select(&pick, cases, v, s)
            }
            Node::Spline { coords, spline } => {
                let c: Vec<_> = coords.iter().map(|c| self.sample(*c, v, s)).collect();
                (0..v.len()).map(|i| spline.at(&|k| c[k][i])).collect()
            }
            Node::Upscale { input, cell } => self.upscale(*input, *cell, v, s),
            Node::Slice { axis, at, input } => {
                let mut thin = *v;
                (thin.size[*axis], thin.min[*axis], thin.step[*axis]) = (1, *at, 1);
                let r = self.sample(*input, &thin, s);
                let mut out = Vec::with_capacity(v.len());
                for x in 0..v.size[0] {
                    for z in 0..v.size[2] {
                        for y in 0..v.size[1] {
                            let mut i = [x, y, z];
                            i[*axis] = 0;
                            out.push(r[thin.index(i[0], i[1], i[2])]);
                        }
                    }
                }
                out
            }
            Node::TopSurface { density, upper, lower, cell } => {
                let upper = self.sample(*upper, v, s);
                self.points(v, |i, p| self.top_surface(*density, upper[i], *lower, *cell, p, s))
            }
            Node::Shifted { dx, dz, .. } => {
                let (dx, dz) = (self.sample(*dx, v, s), self.sample(*dz, v, s));
                self.points(v, |i, p| shifted(node, p, dx[i], dz[i]))
            }
            Node::Shift { .. } | Node::EndIslands(_) | Node::Distance(_) => self.points(v, |_, p| self.eval_at(node, p, s)),
        }
    }
    fn points(&self, v: &Vol, mut f: impl FnMut(usize, [i32; 3]) -> f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len());
        for x in 0..v.size[0] {
            for z in 0..v.size[2] {
                for y in 0..v.size[1] {
                    out.push(f(out.len(), [v.x(x), v.y(y), v.z(z)]));
                }
            }
        }
        out
    }
    /// Takes every sample from the case picked for it.
    fn select(&self, pick: &[u8], cases: &[Id], v: &Vol, s: &mut Scratch) -> Vec<f32> {
        let mut out = vec![0.0; pick.len()];
        for (c, &id) in cases.iter().enumerate() {
            let n = pick.iter().filter(|p| **p as usize == c).count();
            if n == pick.len() {
                return self.owned(id, v, s);
            }
            if n == 0 {
                continue;
            }
            // sampling single points costs about twice as much as a volume
            if n * 3 < pick.len() && self.axes(id) & Y != 0 {
                let outer = s.bounds.replace(*v);
                let mut i = 0;
                for x in 0..v.size[0] {
                    for z in 0..v.size[2] {
                        for y in 0..v.size[1] {
                            if pick[i] as usize == c {
                                out[i] = self.at(id, [v.x(x), v.y(y), v.z(z)], s);
                            }
                            i += 1;
                        }
                    }
                }
                s.bounds = outer;
            } else {
                let r = self.sample(id, v, s);
                for ((o, p), r) in out.iter_mut().zip(pick).zip(r.iter()) {
                    if *p as usize == c {
                        *o = *r;
                    }
                }
            }
        }
        out
    }
    /// A range choice that depends on y alone: evaluates each side only at its own heights.
    fn range_by_height(&self, input: Id, lo: f32, hi: f32, cases: [Id; 2], v: &Vol, s: &mut Scratch) -> Option<Vec<f32>> {
        if self.axes(input) != Y {
            return None;
        }
        let inside: Vec<bool> = (0..v.size[1]).map(|y| self.at(input, [0, v.y(y), 0], s)).map(|x| x >= lo && x < hi).collect();
        let mut out = vec![0.0; v.len()];
        let mut start = 0;
        while start < inside.len() {
            let n = inside[start..].iter().take_while(|i| **i == inside[start]).count();
            let mut part = *v;
            part.size[1] = n;
            part.min[1] = v.y(start);
            let r = self.sample(cases[inside[start] as usize], &part, s);
            for (o, r) in out.chunks_exact_mut(v.size[1]).zip(r.chunks_exact(n)) {
                o[start..start + n].copy_from_slice(r);
            }
            start += n;
        }
        Some(out)
    }

    /// Samples the corners of cells and interpolates between them.
    fn upscale(&self, input: Id, cell: [i32; 3], v: &Vol, s: &mut Scratch) -> Vec<f32> {
        if (0..3).all(|a| cell[a] == 1 || (v.size[a] == 1 || v.step[a] % cell[a] == 0) && v.min[a].rem_euclid(cell[a]) == 0) {
            return self.owned(input, v, s);
        }
        let mut grid = *v;
        for a in 0..3 {
            let first = v.min[a].div_euclid(cell[a]);
            let end = v.min[a] + (v.size[a] as i32 - 1) * v.step[a];
            // the far corner is not needed when the last sample sits on a corner
            let last = end.div_euclid(cell[a]) + (end.rem_euclid(cell[a]) != 0) as i32;
            (grid.min[a], grid.step[a], grid.size[a]) = (first * cell[a], cell[a], (last - first + 1) as usize);
        }
        let g = self.sample(input, &grid, s);
        let locate = |a: usize, i: usize| {
            let d = v.min[a] + i as i32 * v.step[a] - grid.min[a];
            let (c, t) = ((d / cell[a]) as usize, d % cell[a]);
            (c, (c + 1).min(grid.size[a] - 1), t)
        };
        let ys: Vec<_> = (0..v.size[1]).map(|y| locate(1, y)).collect();
        let inverse = 1.0 / cell[1] as f32;
        let mut out = Vec::with_capacity(v.len());
        let ny = grid.size[1];
        let (mut near, mut far, mut column) = (vec![0.0; ny], vec![0.0; ny], vec![0.0; ny]);
        for x in 0..v.size[0] {
            let (x0, x1, t) = locate(0, x);
            let tx = t as f32 / cell[0] as f32;
            for z in 0..v.size[2] {
                let (z0, z1, t) = locate(2, z);
                let tz = t as f32 / cell[2] as f32;
                for (z, line) in [(z0, &mut near), (z1, &mut far)] {
                    let (a, b) = (&g[grid.index(x0, 0, z)..][..ny], &g[grid.index(x1, 0, z)..][..ny]);
                    for y in 0..ny {
                        line[y] = a[y] * (1.0 - tx) + b[y] * tx;
                    }
                }
                for y in 0..ny {
                    column[y] = near[y] * (1.0 - tz) + far[y] * tz;
                }
                out.extend(ys.iter().map(|&(y0, y1, t)| column[y0] + (column[y1] - column[y0]) * inverse * t as f32));
            }
        }
        out
    }

    /// `upscale` for a single point. Others close by need the same corners.
    fn between(&self, input: Id, cell: [i32; 3], p: [i32; 3], s: &mut Scratch) -> f32 {
        let t: [i32; 3] = std::array::from_fn(|a| p[a].rem_euclid(cell[a]));
        let low: [i32; 3] = std::array::from_fn(|a| p[a].div_euclid(cell[a]));
        while s.corners.len() <= input as usize {
            s.corners.push(None);
        }
        let known = |s: &Scratch| s.corners[input as usize].as_ref().and_then(|c| c.find(low));
        let mut first = known(s);
        if first.is_none()
            && let Some(v) = &s.bounds
        {
            let min: [i32; 3] = std::array::from_fn(|a| v.min[a].div_euclid(cell[a]));
            let size: [i32; 3] = std::array::from_fn(|a| (v.min[a] + (v.size[a] as i32 - 1) * v.step[a]).div_euclid(cell[a]) - min[a] + 2);
            s.corners[input as usize] = Some(Corners { min, size, values: vec![f32::NAN; size.iter().product::<i32>() as usize] });
            first = known(s);
        }
        // bits: x, y, z
        let mut corner = |i: usize| {
            let up: [i32; 3] = std::array::from_fn(|a| (i >> a & 1 == 1 && t[a] != 0) as i32);
            let place = first.map(|first| {
                let c = s.corners[input as usize].as_ref().unwrap();
                first + ((up[0] * c.size[2] + up[2]) * c.size[1] + up[1]) as usize
            });
            if let Some(v) = place.map(|i| s.corners[input as usize].as_ref().unwrap().values[i])
                && !v.is_nan()
            {
                return v;
            }
            let v = self.at(input, std::array::from_fn(|a| (low[a] + up[a]) * cell[a]), s);
            if let (Some(i), Some(c)) = (place, &mut s.corners[input as usize]) {
                c.values[i] = v;
            }
            v
        };
        let mix = |a: f32, b: f32, t: f32| a * (1.0 - t) + b * t;
        let (tx, tz) = (t[0] as f32 / cell[0] as f32, t[2] as f32 / cell[2] as f32);
        let mut level = |y: usize| {
            let (near, far) = (mix(corner(y), corner(y | 1), tx), mix(corner(y | 4), corner(y | 5), tx));
            mix(near, far, tz)
        };
        let (y0, y1) = (level(0), level(2));
        y0 + (y1 - y0) * (1.0 / cell[1] as f32) * t[1] as f32
    }

    fn top_surface(&self, density: Id, upper: f32, lower: i32, cell: i32, p: [i32; 3], s: &mut Scratch) -> f32 {
        let mut y = (upper / cell as f32).floor() as i32 * cell;
        while y > lower {
            if self.at(density, [p[0], y, p[2]], s) > 0.0 {
                return y as f32;
            }
            y -= cell;
        }
        lower as f32
    }

    /// Evaluates a function at one block.
    pub fn at(&self, id: Id, mut p: [i32; 3], s: &mut Scratch) -> f32 {
        let e = &self.nodes[id as usize];
        if !e.cached {
            return self.eval_at(&e.node, p, s);
        }
        if e.axes & Y == 0 {
            p[1] = 0;
        }
        let (q, v) = *slot(&mut s.points, id, NOWHERE);
        if q == p {
            return v;
        }
        let found = s.volumes.get(&id).and_then(|m| m.iter().find_map(|(v, r)| v.find(p).map(|i| r[i])));
        let r = found.unwrap_or_else(|| self.eval_at(&e.node, p, s));
        s.points[id as usize] = (p, r);
        r
    }
    fn eval_at(&self, node: &Node, p: [i32; 3], s: &mut Scratch) -> f32 {
        let [x, y, z] = p.map(|c| c as f64);
        match node {
            Node::Const(c) => *c,
            Node::Gradient { axis, .. } => gradient(node, p[*axis]),
            Node::Noise { noise, xz, y: ys } => noise.get(x * xz, y * ys, z * xz),
            Node::Shifted { dx, dz, .. } => {
                let (dx, dz) = (self.at(*dx, p, s), self.at(*dz, p, s));
                shifted(node, p, dx, dz)
            }
            Node::Shift { noise, swapped: false } => noise.get(x * 0.25, 0.0, z * 0.25) * 4.0,
            Node::Shift { noise, swapped: true } => noise.get(z * 0.25, x * 0.25, 0.0) * 4.0,
            Node::Blended(b) => {
                let mut out = [0.0];
                b.fill(&mut out, &Vol::blocks([1; 3], p));
                out[0]
            }
            Node::EndIslands(n) => (end_island(n, p[0] / 8, p[2] / 8) - 8.0) / 128.0,
            Node::Distance(q) => {
                let d = [0, 1, 2].map(|a| (q[a] - p[a]) as f32);
                (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
            }
            Node::Bin(op, a, b) => {
                let a = self.at(*a, p, s);
                if *op == Bin::Mul && a == 0.0 { 0.0 } else { binary(*op, a, self.at(*b, p, s)) }
            }
            Node::Un(op, a) => unary(*op, self.at(*a, p, s)),
            Node::Lerp(t, a, b) => match self.at(*t, p, s) {
                0.0 => self.at(*a, p, s),
                1.0 => self.at(*b, p, s),
                t => lerp(t, self.at(*a, p, s), self.at(*b, p, s)),
            },
            Node::Range { input, lo, hi, inside, outside } => {
                let i = self.at(*input, p, s);
                self.at(if i >= *lo && i < *hi { *inside } else { *outside }, p, s)
            }
            Node::Select { input, limits, cases } => {
                let i = self.at(*input, p, s);
                self.at(cases[limits.iter().position(|l| i < *l).unwrap_or(limits.len())], p, s)
            }
            Node::Spline { coords, spline } => {
                let mut c = [0.0; 8];
                for (o, id) in c.iter_mut().zip(coords) {
                    *o = self.at(*id, p, s);
                }
                spline.at(&|k| c[k])
            }
            Node::TopSurface { density, upper, lower, cell } => {
                let u = self.at(*upper, p, s);
                self.top_surface(*density, u, *lower, *cell, p, s)
            }
            Node::Upscale { input, cell } => self.between(*input, *cell, p, s),
            Node::Slice { axis, at, input } => {
                let mut p = p;
                p[*axis] = *at;
                self.at(*input, p, s)
            }
        }
    }
}

fn shifted(node: &Node, p: [i32; 3], dx: f32, dz: f32) -> f32 {
    let Node::Shifted { noise, xz, y, .. } = node else { unreachable!() };
    noise.get(p[0] as f64 * xz + dx as f64, p[1] as f64 * y, p[2] as f64 * xz + dz as f64)
}
fn gradient(node: &Node, c: i32) -> f32 {
    let Node::Gradient { from, lo, hi, value, factor, .. } = *node else { unreachable!() };
    value + (c.clamp(lo, hi) - from) as f32 * factor
}
#[inline]
fn lerp(t: f32, a: f32, b: f32) -> f32 {
    if t == 0.0 {
        a
    } else if t == 1.0 {
        b
    } else {
        a + t * (b - a)
    }
}
#[inline]
fn binary(op: Bin, a: f32, b: f32) -> f32 {
    match op {
        Bin::Add => a + b,
        Bin::Sub => a - b,
        Bin::Mul => a * b,
        Bin::Div => a / b,
        Bin::Min => a.min(b),
        Bin::Max => a.max(b),
    }
}
#[inline]
fn unary(op: Un, x: f32) -> f32 {
    match op {
        Un::Abs => x.abs(),
        Un::Square => x * x,
        Un::Cube => x * x * x,
        Un::Negate => -x,
        Un::Squeeze => {
            let c = x.clamp(-1.0, 1.0);
            c / 2.0 - c * c * c / 24.0
        }
        Un::Leaky(f) => {
            if x > 0.0 {
                x
            } else {
                x * f
            }
        }
        Un::Clamp(lo, hi) => x.clamp(lo, hi),
    }
}

impl Spline {
    fn at(&self, coord: &impl Fn(usize) -> f32) -> f32 {
        let value = |i: usize| match &self.values[i] {
            SplineValue::Const(v) => *v,
            SplineValue::Spline(s) => s.at(coord),
        };
        let x = coord(self.coord);
        let last = self.at.len() - 1;
        let extend = |i: usize| if self.slope[i] == 0.0 { value(i) } else { value(i) + self.slope[i] * (x - self.at[i]) };
        if x <= self.at[0] {
            return extend(0);
        }
        if x >= self.at[last] {
            return extend(last);
        }
        let j = (1..last).find(|&i| x < self.at[i]).unwrap_or(last);
        let i = j - 1;
        let (a, b) = (value(i), value(j));
        let dx = self.at[j] - self.at[i];
        let t = (x - self.at[i]) / dx;
        let (p, q) = (self.slope[i] * dx - (b - a), -self.slope[j] * dx + (b - a));
        a + t * (b - a) + t * (1.0 - t) * (p + t * (q - p))
    }
}

/// Height contribution of the islands around a point given in eighths of blocks.
fn end_island(noise: &Simplex, x: i32, z: i32) -> f32 {
    let (cx, cz, sx, sz) = (x / 2, z / 2, x % 2, z % 2);
    let mut best = -100f32;
    for dx in -12..=12 {
        for dz in -12..=12 {
            let (tx, tz) = ((cx + dx) as i64, (cz + dz) as i64);
            if tx * tx + tz * tz > 4096 && noise.get(tx as f64, tz as f64) < -0.9 {
                let size = ((tx as f32).abs() * 3439.0 + (tz as f32).abs() * 147.0) % 13.0 + 9.0;
                let (ox, oz) = ((sx - dx * 2) as f32, (sz - dz * 2) as f32);
                best = best.max((100.0 - (ox * ox + oz * oz).sqrt() * size).clamp(-100.0, 80.0));
            }
        }
    }
    best
}
