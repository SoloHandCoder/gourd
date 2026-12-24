//! Prefabricated pieces of structures and how they are put into the world.
use crate::blocks::Set;
use crate::data::{WG, state_of};
use crate::features::Rule;
use crate::providers::{IntP, float};
use crate::region::{DOWN, Dir, EAST, NAMES, NORTH, Region, SOUTH, STEP, UP, WEST, add, clockwise, dir_of};
use crate::rng::{Rng, position_seed};
use gourd_data::fast::HashMap;
use gourd_data::{State, block_of, flag, info, prop, state, strip_ns, with};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::BlockPos;
use gourd_world::chunk::BlockEntity;
use serde_json::Value;
use std::io::Read;
use std::sync::{Arc, LazyLock, Mutex};

/// Where structures are built.
pub trait Place {
    fn get(&self, p: BlockPos) -> State;
    fn set(&mut self, p: BlockPos, s: State) -> bool;
    /// First free block of the bare terrain.
    fn ground(&self, x: i32, z: i32) -> i32;
    fn set_entity(&mut self, p: BlockPos, be: BlockEntity);
    fn add_mob(&mut self, p: BlockPos, mob: Nbt);
    /// The block should connect to its neighbours when everything is built.
    fn join(&mut self, _: BlockPos) {}
}

impl Place for Region<'_> {
    fn get(&self, p: BlockPos) -> State {
        Region::get(self, p)
    }
    fn set(&mut self, p: BlockPos, s: State) -> bool {
        Region::set(self, p, s)
    }
    fn ground(&self, x: i32, z: i32) -> i32 {
        self.height(crate::region::Height::SurfaceBase, x, z)
    }
    fn set_entity(&mut self, p: BlockPos, be: BlockEntity) {
        Region::set_entity(self, p, be)
    }
    fn add_mob(&mut self, _: BlockPos, mob: Nbt) {
        self.mobs.push(mob);
    }
}

/// Clockwise quarter turns around the origin.
pub type Turn = i32;

/// Where a template goes and how it is turned.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub at: BlockPos,
    pub turn: Turn,
    pub flip: Flip,
    /// Turns are around this place of the template.
    pub pivot: BlockPos,
}

impl Pose {
    pub fn new(at: BlockPos, turn: Turn) -> Self {
        Self { at, turn, flip: Flip::None, pivot: (0, 0, 0) }
    }
    pub fn around(self, pivot: BlockPos) -> Self {
        Self { pivot, ..self }
    }
    /// From places in the template to those in the world.
    pub fn to(&self, (x, y, z): BlockPos) -> BlockPos {
        let (x, z) = match self.flip {
            Flip::None => (x, z),
            Flip::NorthSouth => (x, -z),
            Flip::WestEast => (-x, z),
        };
        let (px, _, pz) = self.pivot;
        let q = turn((x - px, y, z - pz), self.turn);
        add(self.at, q.0 + px, q.1, q.2 + pz)
    }
    pub fn state(&self, s: State) -> State {
        turn_state(flip_state(s, self.flip), self.turn)
    }
    pub fn bounds(&self, [x, y, z]: [i32; 3]) -> Bounds {
        Bounds::of(self.to((0, 0, 0)), self.to((x - 1, y - 1, z - 1)))
    }
}

pub fn turn(p: BlockPos, t: Turn) -> BlockPos {
    match t & 3 {
        0 => p,
        1 => (-p.2, p.1, p.0),
        2 => (-p.0, p.1, -p.2),
        _ => (p.2, p.1, -p.0),
    }
}
pub fn turn_dir(d: Dir, t: Turn) -> Dir {
    (0..t & 3).fold(d, |d, _| clockwise(d))
}

/// A block as it looks after turning the building it is part of.
pub fn turn_state(s: State, t: Turn) -> State {
    const SLOPES: [&str; 4] = ["ascending_north", "ascending_east", "ascending_south", "ascending_west"];
    const CURVES: [&str; 4] = ["north_east", "south_east", "south_west", "north_west"];
    let t = t & 3;
    if t == 0 || block_of(s).props.is_empty() {
        return s;
    }
    let mut out = s;
    if let Some(d) = prop(s, "facing").and_then(dir_of) {
        out = with(out, "facing", NAMES[turn_dir(d, t)]);
    }
    if let (1 | 3, Some(a @ ("x" | "z"))) = (t, prop(s, "axis")) {
        out = with(out, "axis", if a == "x" { "z" } else { "x" });
    }
    if let Some(r) = prop(s, "rotation").and_then(|r| r.parse::<i32>().ok()) {
        out = with(out, "rotation", &((r + 4 * t) & 15).to_string());
    }
    if let Some((front, top)) = prop(s, "orientation").and_then(|o| o.split_once('_')) {
        let side = |n: &'static str| dir_of(n).map_or(n, |d| NAMES[turn_dir(d, t)]);
        out = with(out, "orientation", &format!("{}_{}", side(front), side(top)));
    }
    if let Some(shape) = prop(s, "shape") {
        let next = |list: &[&'static str; 4]| list.iter().position(|n| *n == shape).map(|i| list[(i + t as usize) & 3]);
        let straight = ["north_south", "east_west"].iter().position(|n| *n == shape).map(|i| ["north_south", "east_west"][(i + t as usize) & 1]);
        if let Some(n) = straight.or_else(|| next(&SLOPES)).or_else(|| next(&CURVES)) {
            out = with(out, "shape", n);
        }
    }
    if prop(s, "north").is_some() {
        for d in [NORTH, EAST, SOUTH, WEST] {
            out = with(out, NAMES[turn_dir(d, t)], prop(s, NAMES[d]).unwrap_or_default());
        }
    }
    out
}

/// Mirrors along one of the horizontal axes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Flip {
    None,
    NorthSouth,
    WestEast,
}

/// A block as it looks in a mirrored building.
pub fn flip_state(s: State, f: Flip) -> State {
    if f == Flip::None || block_of(s).props.is_empty() {
        return s;
    }
    let [a, b] = if f == Flip::NorthSouth { [NORTH, SOUTH] } else { [WEST, EAST] };
    let facing = prop(s, "facing").and_then(dir_of);
    let turned = facing.is_some_and(|d| d == a || d == b);
    let mut out = s;
    if let (Some(d), true) = (facing, turned) {
        out = with(out, "facing", NAMES[d ^ 1]);
    }
    if let Some(h) = prop(s, "hinge") {
        out = with(out, "hinge", if h == "left" { "right" } else { "left" });
    }
    if let Some(r) = prop(s, "rotation").and_then(|r| r.parse::<i32>().ok()) {
        out = with(out, "rotation", &((if f == Flip::NorthSouth { 24 } else { 16 } - r) & 15).to_string());
    }
    if let Some(shape) = prop(s, "shape") {
        let stairs = facing.is_some();
        let swaps: &[(&str, &str)] = match (stairs, f) {
            (true, _) if !turned => &[],
            // inner corners come out wrong in the original as well
            (true, Flip::WestEast) => &[("outer_left", "outer_right")],
            (true, _) => &[("outer_left", "outer_right"), ("inner_left", "inner_right")],
            (_, Flip::NorthSouth) => &[("ascending_north", "ascending_south"), ("south_east", "north_east"), ("south_west", "north_west")],
            _ => &[("ascending_east", "ascending_west"), ("south_east", "south_west"), ("north_west", "north_east")],
        };
        if let Some(n) = swaps.iter().find_map(|(a, b)| {
            if shape == *a {
                Some(b)
            } else if shape == *b {
                Some(a)
            } else {
                None
            }
        }) {
            out = with(out, "shape", n);
        }
    }
    if let (Some(x), Some(y)) = (prop(s, NAMES[a]), prop(s, NAMES[b])) {
        out = with(with(out, NAMES[a], y), NAMES[b], x);
    }
    out
}

/// A box of blocks, both corners included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

impl Bounds {
    pub fn of(a: BlockPos, b: BlockPos) -> Self {
        let (a, b) = ([a.0, a.1, a.2], [b.0, b.1, b.2]);
        Self { min: std::array::from_fn(|i| a[i].min(b[i])), max: std::array::from_fn(|i| a[i].max(b[i])) }
    }
    pub fn shift(self, (x, y, z): BlockPos) -> Self {
        let d = [x, y, z];
        Self { min: std::array::from_fn(|i| self.min[i] + d[i]), max: std::array::from_fn(|i| self.max[i] + d[i]) }
    }
    pub fn has(&self, p: BlockPos) -> bool {
        self.contains(&Bounds::of(p, p))
    }
    pub fn contains(&self, o: &Bounds) -> bool {
        (0..3).all(|i| self.min[i] <= o.min[i] && self.max[i] >= o.max[i])
    }
    pub fn touches(&self, o: &Bounds) -> bool {
        (0..3).all(|i| self.min[i] <= o.max[i] && self.max[i] >= o.min[i])
    }
    pub fn join(&self, o: &Bounds) -> Self {
        Self { min: std::array::from_fn(|i| self.min[i].min(o.min[i])), max: std::array::from_fn(|i| self.max[i].max(o.max[i])) }
    }
    /// The common part.
    pub fn cut(&self, o: &Bounds) -> Self {
        Self { min: std::array::from_fn(|i| self.min[i].max(o.min[i])), max: std::array::from_fn(|i| self.max[i].min(o.max[i])) }
    }
    pub fn grow(&self, n: i32) -> Self {
        Self { min: self.min.map(|v| v - n), max: self.max.map(|v| v + n) }
    }
    pub fn height(&self) -> i32 {
        self.max[1] - self.min[1] + 1
    }
}

/// Where another piece can be attached.
#[derive(Clone, Debug)]
pub struct Joint {
    pub at: BlockPos,
    pub front: Dir,
    pub top: Dir,
    /// The other piece may be turned freely around the connection.
    pub rolls: bool,
    /// `None` fits everything.
    pub name: Option<String>,
    pub target: String,
    pub pool: String,
    /// Whose children are placed first, and which joints are tried first.
    pub place_first: i32,
    pub pick_first: i32,
}

struct Extra {
    kind: u16,
    nbt: Nbt,
    /// What a joint turns into, nothing for a hole.
    becomes: Option<State>,
}

struct Mob {
    pos: [f64; 3],
    at: BlockPos,
    nbt: Nbt,
}

pub struct Template {
    pub size: [i32; 3],
    palettes: Vec<Vec<State>>,
    /// Full blocks, then others, then those with extra data.
    blocks: Vec<(BlockPos, u16, Option<u16>)>,
    extra: Vec<Extra>,
    pub joints: Vec<Joint>,
    /// Places with a name, where the code of a structure adds something.
    pub marks: Vec<(BlockPos, String)>,
    mobs: Vec<Mob>,
}

struct Library {
    states: Vec<State>,
    raw: HashMap<String, Nbt>,
}

static LIBRARY: LazyLock<Library> = LazyLock::new(|| {
    let mut b = vec![];
    flate2::read::GzDecoder::new(&include_bytes!("../../../data/structures.nbt.gz")[..]).read_to_end(&mut b).expect("structures.nbt.gz");
    let root = Nbt::read_file(&b).expect("structures.nbt.gz");
    let states = root.get("states").map_or(&[][..], |s| s.as_list());
    let states = states.iter().map(|s| s.as_str().and_then(gourd_data::parse_state).unwrap_or(state::AIR)).collect();
    let raw = match root {
        Nbt::Compound(c) => c.into_iter().find(|e| e.0 == "templates"),
        _ => None,
    };
    let raw = if let Some((_, Nbt::Compound(c))) = raw { c.into_iter().collect() } else { HashMap::default() };
    Library { states, raw }
});

fn three(v: Option<&Nbt>) -> [f64; 3] {
    let l = v.map_or(&[][..], |v| v.as_list());
    std::array::from_fn(|i| l.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0))
}

impl Template {
    pub fn get(name: &str) -> Option<Arc<Template>> {
        static LOADED: LazyLock<Mutex<HashMap<String, Arc<Template>>>> = LazyLock::new(Mutex::default);
        let mut m = LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = m.get(name) {
            return Some(t.clone());
        }
        let t = Arc::new(match LIBRARY.raw.get(name) {
            Some(raw) => Self::read(raw)?,
            // one wall of ancient cities doesn't exist in the original either, but takes part in the draw
            None => Self { size: [0; 3], palettes: vec![], blocks: vec![], extra: vec![], joints: vec![], marks: vec![], mobs: vec![] },
        });
        m.insert(name.into(), t.clone());
        Some(t)
    }

    /// One that really exists.
    pub fn known(name: &str) -> Option<Arc<Template>> {
        LIBRARY.raw.contains_key(name).then(|| Self::get(name))?
    }

    fn read(j: &Nbt) -> Option<Self> {
        let Some(Nbt::IntArray(size)) = j.get("size") else { return None };
        let size: [i32; 3] = size.as_slice().try_into().ok()?;
        let palettes: Vec<Vec<State>> = j
            .get("palettes")?
            .as_list()
            .iter()
            .map(|p| if let Nbt::IntArray(p) = p { p.iter().map(|s| LIBRARY.states[*s as usize]).collect() } else { vec![] })
            .collect();
        let place = |i: i32| (i / size[2] % size[0], i / size[2] / size[0], i % size[2]);
        let (mut extra, mut joints, mut marks, mut spots) = (vec![], vec![], vec![], HashMap::default());
        for e in j.get("extra").map_or(&[][..], |e| e.as_list()) {
            let nbt = e.get("nbt")?;
            let text = |k: &str| strip_ns(nbt.str(k).unwrap_or("empty")).to_string();
            let int = |k: &str| nbt.i64(k).unwrap_or(0) as i32;
            spots.insert(e.i64("at")? as i32, extra.len() as u16);
            let mut kept = nbt.clone();
            if let Nbt::Compound(c) = &mut kept {
                c.retain(|(k, _)| k != "id");
            }
            let becomes = nbt.str("final_state").unwrap_or("air");
            let becomes = if strip_ns(becomes).starts_with("structure_void") { None } else { gourd_data::parse_state(becomes) };
            extra.push(Extra { kind: gourd_data::id_of("block_entity_type", strip_ns(nbt.str("id")?))?, nbt: kept, becomes });
            if nbt.str("mode") == Some("DATA") {
                marks.push((place(e.i64("at")? as i32), nbt.str("metadata").unwrap_or_default().to_string()));
            }
            if extra.last()?.kind == gourd_data::block_entity::JIGSAW {
                joints.push((
                    e.i64("at")? as i32,
                    text("name"),
                    text("target"),
                    text("pool"),
                    int("placement_priority"),
                    int("selection_priority"),
                    { nbt.str("joint").map(|j| j == "rollable") },
                ));
            }
        }
        let Some(Nbt::ByteArray(runs)) = j.get("blocks") else { return None };
        let mut bytes = runs.iter().copied();
        let mut next = || {
            let (mut v, mut shift) = (0i32, 0);
            loop {
                let b = bytes.next()?;
                v |= ((b & 127) as i32) << shift;
                shift += 7;
                if b < 128 {
                    return Some(v);
                }
            }
        };
        let mut blocks = vec![];
        let mut i = 0;
        while let (Some(s), Some(n)) = (next(), next()) {
            if s > 0 {
                blocks.extend((i..i + n).map(|i| (place(i), s as u16 - 1, spots.get(&i).copied())));
            }
            i += n;
        }
        let first = palettes.first()?;
        blocks.sort_by_key(|b| if b.2.is_some() { 2 } else { !info(first[b.1 as usize]).is(flag::FULL_COLLISION) as u8 });
        let look = |p: BlockPos| blocks.iter().find(|b| b.0 == p).map(|b| first[b.1 as usize]);
        let joints = joints
            .into_iter()
            .filter_map(|(i, name, target, pool, place_first, pick_first, rolls)| {
                let (front, top) = prop(look(place(i))?, "orientation")?.split_once('_')?;
                let (front, top) = (dir_of(front)?, dir_of(top)?);
                let rolls = rolls.unwrap_or(front < NORTH);
                Some(Joint { at: place(i), front, top, rolls, name: Some(name), target, pool, place_first, pick_first })
            })
            .collect();
        let mobs = j.get("entities").map_or(&[][..], |e| e.as_list()).iter();
        let mobs = mobs
            .filter_map(|e| {
                let at = three(e.get("at")).map(|v| v as i32);
                Some(Mob { pos: three(e.get("pos")), at: (at[0], at[1], at[2]), nbt: e.get("nbt")?.clone() })
            })
            .collect();
        Some(Self { size, palettes, blocks, extra, joints, marks, mobs })
    }

    /// The place it takes when its first corner is put at `at`.
    pub fn bounds(&self, at: BlockPos, t: Turn) -> Bounds {
        Pose::new(at, t).bounds(self.size)
    }

    pub fn place(&self, w: &mut impl Place, r: &mut Rng, pose: Pose, o: &Options) {
        let at = pose.at;
        if self.blocks.is_empty() {
            return;
        }
        // features draw from the same numbers everywhere, structures from the position
        let version = if o.shared { r.int(self.palettes.len() as i32) } else { at_random(at).int(self.palettes.len() as i32) };
        let palette = &self.palettes[version as usize];
        let whole = o.steps.iter().any(|p| matches!(p, Process::Capped(..)));
        let mut items: Vec<(BlockPos, Item)> = vec![];
        for (rel, s, extra) in &self.blocks {
            let p = pose.to(*rel);
            if !whole && !o.clip.has(p) {
                continue;
            }
            let data = extra.map_or(Data::None, Data::Extra);
            let mut item = Some(Item { at: p, state: palette[*s as usize], data });
            for step in o.steps {
                item = item.and_then(|i| self.process(step, w, r, i, *rel, o));
            }
            items.extend(item.map(|i| (*rel, i)));
        }
        for step in o.steps {
            if let Process::Capped(inner, limit) = step
                && !items.is_empty()
            {
                let mut r = Rng::legacy(o.seed).positional().at(at.0, at.1, at.2);
                let most = limit.get(&mut r).min(items.len() as i32);
                if most < 1 {
                    continue;
                }
                let mut order: Vec<usize> = (0..items.len()).collect();
                r.shuffle(&mut order);
                let mut done = 0;
                for i in order {
                    if done >= most {
                        break;
                    }
                    let (rel, old) = items[i].clone();
                    if let Some(new) = self.process(inner, w, &mut r, old.clone(), rel, o)
                        && new != old
                    {
                        items[i].1 = new;
                        done += 1;
                    }
                }
            }
        }
        let mut turned: HashMap<State, State> = HashMap::default();
        let (mut dry, mut locked) = (vec![], vec![]);
        for (_, i) in items {
            if !o.clip.has(i.at) {
                continue;
            }
            let was = info(w.get(i.at));
            let mut s = *turned.entry(i.state).or_insert_with(|| pose.state(i.state));
            if o.water {
                if info(s).fluid_source() && info(s).fluid_kind() != 0 {
                    locked.push(i.at);
                } else if prop(s, "waterlogged").is_some() {
                    if was.fluid_kind() == 1 && was.fluid_source() {
                        s = with(s, "waterlogged", "true");
                    } else {
                        dry.push(i.at);
                    }
                }
            }
            if !w.set(i.at, s) {
                continue;
            }
            if !o.known && crate::connect::connects(s) {
                w.join(i.at);
            }
            let (kind, mut nbt) = match i.data {
                Data::None => continue,
                Data::Extra(e) => (self.extra[e as usize].kind, self.extra[e as usize].nbt.clone()),
                Data::Own(n) => (gourd_data::block_entity::BRUSHABLE_BLOCK, n),
            };
            let (slots, loot) = slots(kind);
            if loot {
                let seed = r.long();
                if nbt.get("LootTable").is_some() {
                    nbt.set("LootTableSeed", Nbt::Long(seed));
                }
            }
            let mut be = BlockEntity::new(kind, slots);
            be.items = items_of(&nbt, slots);
            if let Nbt::Compound(c) = &mut nbt {
                c.retain(|(k, _)| k != "Items");
            }
            be.nbt = nbt;
            w.set_entity(i.at, be);
        }
        // water runs into everything that can hold it
        let mut more = o.water;
        while more {
            more = false;
            dry.retain(|p| {
                let wet = [UP, NORTH, EAST, SOUTH, WEST].iter().any(|d| {
                    let q = add(*p, STEP[*d].0, STEP[*d].1, STEP[*d].2);
                    let i = info(w.get(q));
                    i.fluid_kind() == 1 && i.fluid_source() && !locked.contains(&q)
                });
                if wet {
                    let s = with(w.get(*p), "waterlogged", "true");
                    w.set(*p, s);
                    more = true;
                }
                !wet
            });
        }
        for m in self.mobs.iter().filter(|_| o.mobs) {
            let block = pose.to(m.at);
            if o.clip.has(block) {
                w.add_mob(block, m.turned(&pose, block));
            }
        }
    }

    fn process(&self, step: &Process, w: &impl Place, r: &mut Rng, mut i: Item, rel: BlockPos, o: &Options) -> Option<Item> {
        match step {
            Process::Skip(s) => return (!s.has(i.state)).then_some(i),
            Process::Joints => {
                if let (Data::Extra(e), true) = (&i.data, info(i.state).block == info(state::JIGSAW).block) {
                    i.state = self.extra[*e as usize].becomes?;
                    i.data = Data::None;
                }
            }
            Process::Rules(rules) => {
                let mut r = at_random(i.at);
                let hit = rules.iter().find(|c| {
                    c.input.check(i.state, i.at.1, &mut r)
                        && (matches!(c.there, Rule::Always) || c.there.check(w.get(i.at), i.at.1, &mut r))
                        && c.distance.as_ref().is_none_or(|d| d.check(i.at, o.center, &mut r))
                });
                if let Some(c) = hit {
                    i.state = c.output;
                    if let Some(loot) = &c.loot {
                        let mut nbt = if let Data::Extra(e) = i.data { self.extra[e as usize].nbt.clone() } else { Nbt::Compound(vec![]) };
                        nbt.set("LootTable", format!("minecraft:{loot}"));
                        nbt.set("LootTableSeed", Nbt::Long(r.long()));
                        i.data = Data::Own(nbt);
                    }
                }
            }
            Process::Rot(what, integrity) => {
                let mut roll = || if o.shared { r.float() } else { at_random(i.at).float() };
                if what.as_ref().is_none_or(|w| w.has(i.state)) && roll() > *integrity {
                    return None;
                }
            }
            Process::Protect(s) => return (!s.has(w.get(i.at))).then_some(i),
            Process::Settle(offset) => i.at.1 = w.ground(i.at.0, i.at.2) + offset + rel.1,
            Process::Capped(..) => {}
            Process::Own(f) => i.state = f(&mut at_random(i.at), i.state, w.get(i.at)),
        }
        Some(i)
    }
}

impl Mob {
    /// Mirrored buildings have no mobs.
    fn turned(&self, pose: &Pose, block: BlockPos) -> Nbt {
        let ([x, y, z], origin, t) = (self.pos, pose.at, pose.turn);
        let (px, pz) = (pose.pivot.0 as f64, pose.pivot.2 as f64);
        let (x, z) = (x - px, z - pz);
        // turning is about the middle of a block
        let (x, z) = match t & 3 {
            0 => (x, z),
            1 => (1.0 - z, x),
            2 => (1.0 - x, 1.0 - z),
            _ => (z, 1.0 - x),
        };
        let (x, z) = (x + px, z + pz);
        let mut nbt = self.nbt.clone();
        let at = [origin.0 as f64 + x, origin.1 as f64 + y, origin.2 as f64 + z];
        nbt.set("Pos", Nbt::List(at.map(Nbt::Double).to_vec()));
        let old = nbt.get("Rotation").map_or([0.0; 2], |r| std::array::from_fn(|i| r.as_list().get(i).and_then(|v| v.as_f64()).unwrap_or(0.0)));
        nbt.set("Rotation", Nbt::List(vec![Nbt::Float((old[0] + 90.0 * (t & 3) as f64) as f32), Nbt::Float(old[1] as f32)]));
        if nbt.get("block_pos").is_some() {
            nbt.set("block_pos", Nbt::IntArray(vec![block.0, block.1, block.2]));
        }
        nbt
    }
}

/// Slots of a container and whether it can be filled from a loot table.
fn slots(kind: u16) -> (usize, bool) {
    use gourd_data::block_entity as be;
    match kind {
        be::CHEST | be::TRAPPED_CHEST | be::BARREL | be::SHULKER_BOX => (27, true),
        be::DISPENSER | be::DROPPER | be::CRAFTER => (9, true),
        be::HOPPER => (5, true),
        be::DECORATED_POT => (1, true),
        be::FURNACE | be::SMOKER | be::BLAST_FURNACE => (3, false),
        be::BREWING_STAND => (5, false),
        be::CAMPFIRE => (4, false),
        _ => (0, false),
    }
}

/// Whether a block entity rolls its items when it is opened.
pub fn has_loot(kind: u16) -> bool {
    slots(kind).1
}

fn items_of(nbt: &Nbt, slots: usize) -> Vec<ItemStack> {
    let mut out = vec![ItemStack::EMPTY; slots];
    for i in nbt.get("Items").map_or(&[][..], |l| l.as_list()) {
        let slot = i.i64("Slot").unwrap_or(0) as usize;
        if let (Some(id), Some(to)) = (i.str("id").and_then(|n| gourd_data::id_of("item", strip_ns(n))), out.get_mut(slot)) {
            *to = ItemStack::new(id, i.i64("count").unwrap_or(1) as i32);
        }
    }
    out
}

fn at_random(p: BlockPos) -> Rng {
    Rng::legacy(position_seed(p.0, p.1, p.2))
}

#[derive(Clone, PartialEq)]
enum Data {
    None,
    Extra(u16),
    Own(Nbt),
}
#[derive(Clone, PartialEq)]
struct Item {
    at: BlockPos,
    state: State,
    data: Data,
}

#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub steps: &'a [Process],
    /// Nothing is built outside.
    pub clip: Bounds,
    /// Whether things stand in water when they are built there.
    pub water: bool,
    /// Middle of the first piece, some rules depend on the distance.
    pub center: BlockPos,
    /// Take random numbers from the generator that is passed in.
    pub shared: bool,
    pub seed: i64,
    /// All blocks are already connected to each other like they should be.
    pub known: bool,
    /// Whether to add the mobs that were saved with it.
    pub mobs: bool,
}

/// Changes blocks while a template is placed.
pub enum Process {
    Skip(Set),
    Joints,
    Rules(Vec<Change>),
    Rot(Option<Set>, f32),
    Protect(Set),
    Capped(Box<Process>, IntP),
    /// Follows the ground, for streets.
    Settle(i32),
    /// Anything else.
    Own(Box<dyn Fn(&mut Rng, State, State) -> State + Send + Sync>),
}

pub struct Change {
    input: Rule,
    there: Rule,
    distance: Option<Distance>,
    output: State,
    loot: Option<String>,
}

/// A chance that grows with the distance along an axis.
struct Distance {
    axis: Dir,
    chance: [f32; 2],
    range: [i32; 2],
}

impl Distance {
    fn check(&self, p: BlockPos, center: BlockPos, r: &mut Rng) -> bool {
        let d = match self.axis {
            DOWN => p.1 - center.1,
            NORTH => p.2 - center.2,
            _ => p.0 - center.0,
        };
        let f = (d.abs() - self.range[0]) as f32 / (self.range[1] - self.range[0]) as f32;
        let f = f.clamp(0.0, 1.0);
        r.float() <= self.chance[0] + f * (self.chance[1] - self.chance[0])
    }
}

impl Process {
    /// A list given by name or in full.
    pub fn list(j: &Value) -> Option<Vec<Process>> {
        match j {
            Value::Null => Some(vec![]),
            Value::String(n) if WG["processor_list"][n].is_null() => Some(vec![]),
            Value::String(n) => Self::list(&WG["processor_list"][n]),
            Value::Array(a) => a.iter().map(Self::parse).collect(),
            _ => Self::list(&j["processors"]),
        }
    }
    fn parse(j: &Value) -> Option<Process> {
        Some(match j["processor_type"].as_str()? {
            "rule" => Process::Rules(j["rules"].as_array()?.iter().map(Change::parse).collect::<Option<_>>()?),
            "block_rot" => {
                let what = &j["rottable_blocks"];
                Process::Rot(if what.is_null() { None } else { Some(Set::parse(what)?) }, float(&j["integrity"]))
            }
            "protected_blocks" => Process::Protect(Set::parse(&j["value"])?),
            "capped" => Process::Capped(Box::new(Self::parse(&j["delegate"])?), IntP::parse(&j["limit"])?),
            _ => return None,
        })
    }
}

impl Change {
    /// Replaces a block, sometimes or always.
    pub fn simple(from: State, chance: f32, output: State) -> Self {
        let input = if chance < 1.0 { Rule::Random(Set::of(&[from]), chance) } else { Rule::Set(Set::of(&[from])) };
        Self { input, there: Rule::Always, distance: None, output, loot: None }
    }
    pub fn with_loot(self, table: &str) -> Self {
        Self { loot: Some(table.into()), ..self }
    }
    fn parse(j: &Value) -> Option<Self> {
        let d = &j["position_predicate"];
        let distance = match d["predicate_type"].as_str() {
            None | Some("always_true") => None,
            Some("axis_aligned_linear_pos") => {
                let axis = ["y", "z", "x"].iter().position(|a| d["axis"] == *a).unwrap_or(0) * 2;
                let int = |k: &str| d[k].as_i64().unwrap_or(0) as i32;
                Some(Distance { axis, chance: [float(&d["min_chance"]), float(&d["max_chance"])], range: [int("min_dist"), int("max_dist")] })
            }
            _ => return None,
        };
        Some(Self {
            input: Rule::parse(&j["input_predicate"])?,
            there: Rule::parse(&j["location_predicate"])?,
            distance,
            output: state_of(&j["output_state"])?,
            loot: j["block_entity_modifier"]["loot_table"].as_str().map(|s| s.into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_loads() {
        assert!(LIBRARY.raw.len() > 1000);
        for (name, raw) in &LIBRARY.raw {
            assert!(Template::read(raw).is_some(), "{name}");
        }
        for name in WG["processor_list"].as_object().unwrap().keys() {
            assert!(Process::list(&name.as_str().into()).is_some(), "{name}");
        }
    }

    #[test]
    fn turning_four_times_changes_nothing() {
        for s in 0..gourd_data::state_count() as State {
            assert_eq!((0..4).fold(s, |s, _| turn_state(s, 1)), s, "{}", gourd_data::state_string(s));
            assert_eq!(turn_state(turn_state(s, 1), 1), turn_state(s, 2), "{}", gourd_data::state_string(s));
        }
    }
}
