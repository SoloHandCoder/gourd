//! Structures assembled from templates that are plugged together at their jigsaw blocks: villages, outposts, bastions...
use crate::blocks::Set;
use crate::data::WG;
use crate::placement::{Loader, Placed};
use crate::providers::{HeightP, Heights, Weighted};
use crate::region::{DOWN, SOUTH, STEP, add};
use crate::rng::Rng;
use crate::structure::{Context, Part, Piece, Plan, Site, Start, pools};
use crate::template::{Bounds, Joint, Options, Pose, Process, Template, Turn, turn};
use crate::terrain::Terrain;
use gourd_data::fast::HashMap;
use gourd_world::BlockPos;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// A piece of a pool.
enum Element {
    Empty,
    Single {
        template: Arc<Template>,
        steps: Vec<Process>,
    },
    /// Several templates on top of each other.
    List(Vec<Element>),
    Feature(Option<Arc<Placed>>),
}

struct PoolEntry {
    element: Element,
    /// Keeps its shape; otherwise it follows the ground.
    rigid: bool,
}

struct Pool {
    /// Entries repeated by weight.
    entries: Vec<Arc<PoolEntry>>,
    fallback: String,
    tallest: i32,
}

impl Element {
    fn parse(j: &[Value], l: &Loader) -> Option<Self> {
        Some(match j[0].as_str()? {
            "empty" => Element::Empty,
            "list" => Element::List(j[1].as_array()?.iter().map(|e| Self::parse(e.as_array()?, l)).collect::<Option<_>>()?),
            "feature" => Element::Feature(l.placed(&j[1])),
            kind @ ("single" | "legacy_single") => {
                let own = Process::list(&j[2])?;
                let skip = |names: &[&str]| Process::Skip(Set::parse(&names.to_vec().into()).unwrap());
                let mut steps = if kind == "single" { vec![skip(&["structure_block"])] } else { vec![] };
                steps.push(Process::Joints);
                steps.extend(own);
                if j[3] == "terrain_matching" {
                    steps.push(Process::Settle(-1));
                }
                if kind != "single" {
                    steps.push(skip(&["air", "structure_block"]));
                }
                Element::Single { template: Template::get(j[1].as_str()?)?, steps }
            }
            _ => return None,
        })
    }
    fn bounds(&self, at: BlockPos, t: Turn) -> Bounds {
        match self {
            Element::Single { template, .. } => template.bounds(at, t),
            Element::List(v) => {
                let all = v.iter().filter(|e| !matches!(e, Element::Empty)).map(|e| e.bounds(at, t));
                all.reduce(|a, b| a.join(&b)).unwrap_or(Bounds::of(at, at))
            }
            _ => Bounds::of(at, at),
        }
    }
    /// All connections in the order they are tried.
    fn joints(&self, at: BlockPos, t: Turn, r: &mut Rng) -> Vec<Joint> {
        match self {
            Element::Single { template, .. } => {
                let mut v: Vec<Joint> = template.joints.iter().map(|j| j.turned(at, t)).collect();
                r.shuffle(&mut v);
                v.sort_by_key(|j| -j.pick_first);
                v
            }
            Element::List(v) => v.first().map_or(vec![], |e| e.joints(at, t, r)),
            Element::Feature(_) => vec![Joint {
                at,
                front: DOWN,
                top: SOUTH,
                rolls: true,
                name: None,
                target: "empty".into(),
                pool: "empty".into(),
                place_first: 0,
                pick_first: 0,
            }],
            Element::Empty => vec![],
        }
    }
}

impl Joint {
    fn turned(&self, at: BlockPos, t: Turn) -> Joint {
        let face = |d: usize| if d < 2 { d } else { STEP.iter().position(|s| *s == turn(STEP[d], t)).unwrap_or(d) };
        let p = turn(self.at, t);
        Joint { at: add(at, p.0, p.1, p.2), front: face(self.front), top: face(self.top), ..self.clone() }
    }
    fn fits(&self, o: &Joint) -> bool {
        self.front == o.front ^ 1 && (self.rolls || self.top == o.top) && o.name.as_ref().is_none_or(|n| *n == self.target)
    }
    fn next(&self) -> BlockPos {
        let s = STEP[self.front];
        add(self.at, s.0, s.1, s.2)
    }
}

/// The pools of a dimension, loaded when they are needed.
pub struct Pools {
    loader: Loader,
    loaded: Mutex<HashMap<String, Option<Arc<Pool>>>>,
}

impl Pools {
    pub fn new(loader: Loader) -> Self {
        Self { loader, loaded: Mutex::default() }
    }
    fn get(&self, name: &str) -> Option<Arc<Pool>> {
        if let Some(p) = self.loaded.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
            return p.clone();
        }
        let p = self.load(name).map(Arc::new);
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).entry(name.into()).or_insert(p).clone()
    }
    fn load(&self, name: &str) -> Option<Pool> {
        let j = WG["template_pool"][name].as_array()?;
        let mut pool = Pool { entries: vec![], fallback: j[0].as_str()?.into(), tallest: 0 };
        for e in j[1].as_array()?.iter().filter_map(|e| e.as_array()) {
            let Some(element) = Element::parse(&e[1..], &self.loader) else {
                tracing::warn!("skipping {} in pool {name}", e[2]);
                continue;
            };
            if !matches!(element, Element::Empty) {
                pool.tallest = pool.tallest.max(element.bounds((0, 0, 0), 0).height());
            }
            let entry = Arc::new(PoolEntry { element, rigid: e[4] != "terrain_matching" });
            pool.entries.extend(std::iter::repeat_n(entry, e[0].as_u64().unwrap_or(1) as usize));
        }
        Some(pool)
    }
}

/// Gives names of pools another meaning, chosen once per structure.
enum Alias {
    Direct(String, String),
    Random(String, Weighted<String>),
    Group(Weighted<Vec<Alias>>),
}

impl Alias {
    fn parse(j: &Value) -> Option<Self> {
        let text = |k: &str| j[k].as_str().map(String::from);
        Some(match j["type"].as_str()? {
            "direct" => Alias::Direct(text("alias")?, text("target")?),
            "random" => Alias::Random(text("alias")?, Weighted::parse(&j["targets"], |t| t.as_str().map(String::from))?),
            "random_group" => Alias::Group(Weighted::parse(&j["groups"], |g| g.as_array()?.iter().map(Self::parse).collect())?),
            _ => return None,
        })
    }
    fn resolve<'a>(&'a self, r: &mut Rng, out: &mut HashMap<&'a str, &'a str>) {
        match self {
            Alias::Direct(a, t) => drop(out.insert(a, t)),
            Alias::Random(a, t) => drop(out.insert(a, t.pick(r))),
            Alias::Group(g) => g.pick(r).iter().for_each(|a| a.resolve(r, out)),
        }
    }
}

/// A structure made of pieces that are plugged together.
pub struct Jigsaw {
    pool: String,
    first_joint: Option<String>,
    depth: i32,
    height: HeightP,
    /// Start on the surface instead of at a fixed height.
    on_surface: bool,
    /// Leave room above low pieces for what may be put on them.
    roomy: bool,
    reach: i32,
    padding: i32,
    water: bool,
    aliases: Vec<Alias>,
    pools: Arc<Pools>,
}

impl Jigsaw {
    pub fn parse(j: &Value, h: Heights, pools: &Arc<Pools>) -> Option<Self> {
        Some(Self {
            pool: j["start_pool"].as_str()?.into(),
            first_joint: j["start_jigsaw_name"].as_str().map(String::from),
            depth: j["size"].as_i64()? as i32,
            height: HeightP::parse(&j["start_height"], h)?,
            on_surface: j["project_start_to_heightmap"].is_string(),
            roomy: j["use_expansion_hack"] == true,
            reach: j["max_distance_from_center"].as_i64()? as i32,
            padding: j["dimension_padding"].as_i64().unwrap_or(0) as i32,
            water: j["liquid_settings"] != "ignore_waterlogging",
            aliases: j["pool_aliases"].as_array().map_or(&[][..], |a| a).iter().map(Alias::parse).collect::<Option<_>>()?,
            pools: pools.clone(),
        })
    }
}

impl Jigsaw {
    /// Starts with any piece of a pool, with the given joint at `at`.
    pub fn by_hand(t: &Terrain, pool: &str, joint: &str, depth: i32, at: BlockPos, ground: Option<i32>, r: &mut Rng) -> Option<Start> {
        let j = Self {
            pool: pool.into(),
            first_joint: Some(joint.into()),
            depth,
            height: HeightP::Const(at.1),
            on_surface: false,
            roomy: false,
            reach: 128,
            padding: 0,
            water: true,
            aliases: vec![],
            pools: Arc::new(pools(t)),
        };
        Start::loose(j.pieces(j.assemble(&Context::free(t, (at.0 >> 4, at.2 >> 4), ground), r, at)?))
    }
    fn pieces(&self, laid: Vec<Laid>) -> Vec<Piece> {
        let piece = |laid: Laid| Piece { kind: "jigsaw", bounds: laid.bounds, part: Box::new(PoolPart { laid, water: self.water }) };
        laid.into_iter().map(piece).collect()
    }
}

/// Room for more pieces: inside a box, but outside of others.
struct Room {
    inside: Bounds,
    taken: Vec<Bounds>,
}

impl Room {
    fn fits(&self, b: &Bounds) -> bool {
        self.inside.contains(b) && !self.taken.iter().any(|t| t.touches(b))
    }
}

/// An element at its place.
struct Laid {
    entry: Arc<PoolEntry>,
    at: BlockPos,
    turn: Turn,
    bounds: Bounds,
    /// Height of the ground above the lowest block.
    ground: i32,
    /// Connections, the ground is raised or lowered to them.
    links: Vec<BlockPos>,
}

struct PoolPart {
    laid: Laid,
    water: bool,
}

impl Plan for Jigsaw {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let origin = (c.chunk.0 * 16, self.height.get(r), c.chunk.1 * 16);
        Some(self.pieces(self.assemble(c, r, origin)?))
    }
}

impl Part for PoolPart {
    fn build(&self, w: &mut Site, r: &mut Rng) {
        let l = &self.laid;
        l.entry.element.build(w, r, l.at, l.turn, self.water);
    }
    fn ground(&self) -> Option<i32> {
        self.laid.entry.rigid.then_some(self.laid.ground)
    }
    fn links(&self) -> &[BlockPos] {
        &self.laid.links
    }
}

impl Element {
    fn build(&self, w: &mut Site, r: &mut Rng, at: BlockPos, turn: Turn, water: bool) {
        match self {
            Element::Empty => {}
            Element::Single { template, steps } => {
                let o = Options { steps, clip: w.clip, water, center: w.center, shared: false, seed: w.t.seed, known: true, mobs: true };
                template.place(w, r, Pose::new(at, turn), &o)
            }
            Element::List(v) => v.iter().for_each(|e| e.build(w, r, at, turn, water)),
            Element::Feature(f) => w.features.extend(f.iter().map(|f| (f.clone(), at))),
        }
    }
}

impl Jigsaw {
    fn assemble(&self, c: &Context, r: &mut Rng, origin: BlockPos) -> Option<Vec<Laid>> {
        let (l, t) = (self, c.t);
        let mut names = HashMap::default();
        let mut alias_random = Rng::legacy(t.seed).positional().at(origin.0, origin.1, origin.2);
        l.aliases.iter().for_each(|a| a.resolve(&mut alias_random, &mut names));
        let pool = |name: &str| self.pools.get(names.get(name).unwrap_or(&name));

        let turn = r.int(4);
        let first = pool(&l.pool)?;
        if first.entries.is_empty() {
            return None;
        }
        let entry = first.entries[r.int(first.entries.len() as i32) as usize].clone();
        if matches!(entry.element, Element::Empty) {
            return None;
        }
        let anchor = match &l.first_joint {
            None => origin,
            Some(name) => entry.element.joints(origin, turn, r).iter().find(|j| j.name.as_ref() == Some(name))?.at,
        };
        let offset = (anchor.0 - origin.0, anchor.1 - origin.1, anchor.2 - origin.2);
        let start = (origin.0 - offset.0, origin.1 - offset.1, origin.2 - offset.2);
        let bounds = entry.element.bounds(start, turn);
        let (cx, cz) = ((bounds.max[0] + bounds.min[0]) / 2, (bounds.max[2] + bounds.min[2]) / 2);
        // look at the biome before the expensive part
        let bottom = if l.on_surface { origin.1 + c.surface(cx, cz) } else { start.1 };
        let cy = bottom + offset.1;
        if !c.fits((cx, cy, cz)) {
            return None;
        }
        let up = bottom - (bounds.min[1] + 1);
        let bounds = bounds.shift((0, up, 0));
        let (lowest, highest) = (t.dim.min_y(), t.dim.min_y() + t.dim.height() - 1);
        if l.padding > 0 && (bounds.min[1] < lowest + l.padding || bounds.max[1] > highest - l.padding) {
            return None;
        }
        let mut pieces = vec![Laid { entry, at: add(start, 0, up, 0), turn, bounds, ground: 1, links: vec![] }];
        if l.depth <= 0 {
            return Some(pieces);
        }
        let inside = Bounds {
            min: [cx - l.reach, (cy - l.reach).max(lowest + l.padding), cz - l.reach],
            max: [cx + l.reach, (cy + l.reach).min(highest - l.padding), cz + l.reach],
        };
        let mut queues: BTreeMap<i32, VecDeque<(usize, Rc<RefCell<Room>>, i32)>> = BTreeMap::new();
        queues.entry(0).or_default().push_back((0, Rc::new(RefCell::new(Room { inside, taken: vec![bounds] })), 0));
        while let Some(mut queue) = queues.last_entry() {
            let Some((source, outer, depth)) = queue.get_mut().pop_front() else {
                queue.remove();
                continue;
            };
            let Laid { ref entry, at, turn, bounds: source_box, ground, .. } = pieces[source];
            let source_rigid = entry.rigid;
            let bottom = source_box.min[1];
            let inner = Rc::new(RefCell::new(Room { inside: source_box, taken: vec![] }));
            for joint in entry.element.joints(at, turn, r) {
                let next = joint.next();
                let local = joint.at.1 - bottom;
                let Some(target) = pool(&joint.pool) else { continue };
                let Some(fallback) = self.pools.get(&target.fallback) else { continue };
                if target.entries.is_empty() && joint.pool != "empty" || fallback.entries.is_empty() && target.fallback != "empty" {
                    continue;
                }
                let room = if source_box.has(next) { &inner } else { &outer };
                let mut shuffled = |p: &Pool| {
                    let mut v = p.entries.clone();
                    r.shuffle(&mut v);
                    v
                };
                let mut options = if depth != l.depth { shuffled(&target) } else { vec![] };
                options.extend(shuffled(&fallback));
                let found = options.iter().take_while(|o| !matches!(o.element, Element::Empty)).find_map(|option| {
                    let mut turns = [0, 1, 2, 3];
                    r.shuffle(&mut turns);
                    turns.into_iter().find_map(|turn| {
                        let zero = (0, 0, 0);
                        let joints = option.element.joints(zero, turn, r);
                        let own = option.element.bounds(zero, turn);
                        let extra = if l.roomy && own.height() <= 16 {
                            let tallest = |j: &Joint| {
                                let Some(p) = pool(&j.pool).filter(|_| own.has(j.next())) else { return 0 };
                                p.tallest.max(self.pools.get(&p.fallback).map_or(0, |f| f.tallest))
                            };
                            joints.iter().map(tallest).max().unwrap_or(0)
                        } else {
                            0
                        };
                        joints.iter().filter(|j| joint.fits(j)).find_map(|j| {
                            let raw = add(next, -j.at.0, -j.at.1, -j.at.2);
                            let bounds = option.element.bounds(raw, turn);
                            let rise = local - j.at.1 + STEP[joint.front].1;
                            let y = if source_rigid && option.rigid { bottom + rise } else { c.surface(joint.at.0, joint.at.2) - j.at.1 };
                            let up = y - bounds.min[1];
                            let mut bounds = bounds.shift((0, up, 0));
                            if extra > 0 {
                                bounds.max[1] = bounds.max[1].max(bounds.min[1] + (extra + 1).max(bounds.max[1] - bounds.min[1]));
                            }
                            room.borrow().fits(&bounds).then_some((option.clone(), add(raw, 0, up, 0), turn, bounds, rise, j.at.1, y))
                        })
                    })
                });
                let Some((entry, at, turn, bounds, rise, other_local, y)) = found else { continue };
                room.borrow_mut().taken.push(bounds);
                let their_ground = if entry.rigid { ground - rise } else { 1 };
                let link_y = if source_rigid {
                    joint.at.1
                } else if entry.rigid {
                    y + other_local
                } else {
                    c.surface(joint.at.0, joint.at.2) + rise / 2
                };
                pieces[source].links.push((next.0, link_y - local + ground, next.2));
                let link = (joint.at.0, link_y - other_local + their_ground, joint.at.2);
                pieces.push(Laid { entry, at, turn, bounds, ground: their_ground, links: vec![link] });
                if depth < l.depth {
                    queues.entry(joint.place_first).or_default().push_back((pieces.len() - 1, room.clone(), depth + 1));
                }
            }
        }
        Some(pieces)
    }
}
