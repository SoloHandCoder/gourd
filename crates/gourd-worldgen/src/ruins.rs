//! Structures that consist of one or a few saved buildings: shipwrecks, ocean ruins, igloos, nether fossils; and buried treasure.
use crate::blocks::Set;
use crate::kit::{container, liquid, reorient, resident};
use crate::providers::{HeightP, IntP, float};
use crate::region::{Height, UP, add, step};
use crate::rng::Rng;
use crate::sketch::{Drawing, Sketch};
use crate::structure::{Context, Part, Piece, Plan, Site};
use crate::template::{Bounds, Change, Options, Place, Pose, Process, Template, turn};
use crate::terrain::Terrain;
use gourd_data::{State, block_entity, block_in_tag, flag, info, state, with};
use gourd_world::BlockPos;
use serde_json::Value;
use std::sync::{Arc, OnceLock};

type Level = Box<dyn Fn(&Sketch, &mut Rng) -> i32 + Send + Sync>;
type Mark = Box<dyn Fn(&mut Site, &mut Rng, BlockPos, &str) + Send + Sync>;

/// A saved building.
pub struct Prefab {
    pub template: Arc<Template>,
    pub pose: Pose,
    pub steps: Arc<Vec<Process>>,
    pub water: bool,
    pub mobs: bool,
    /// Finds the height when it depends on the ground around.
    level: Option<Level>,
    found: OnceLock<i32>,
    /// What to do at the marked places.
    mark: Option<Mark>,
    /// Last changes.
    after: Option<fn(&mut Site, Pose)>,
}

impl Prefab {
    pub fn new(template: Arc<Template>, pose: Pose, steps: &Arc<Vec<Process>>) -> Self {
        Self { template, pose, steps: steps.clone(), water: true, mobs: true, level: None, found: OnceLock::new(), mark: None, after: None }
    }
    pub fn level(self, f: impl Fn(&Sketch, &mut Rng) -> i32 + Send + Sync + 'static) -> Self {
        Self { level: Some(Box::new(f)), ..self }
    }
    pub fn mark(self, f: impl Fn(&mut Site, &mut Rng, BlockPos, &str) + Send + Sync + 'static) -> Self {
        Self { mark: Some(Box::new(f)), ..self }
    }
    pub fn bounds(&self) -> Bounds {
        self.pose.bounds(self.template.size)
    }
    pub fn piece(self, kind: &'static str) -> Piece {
        Piece { kind, bounds: self.bounds(), part: Box::new(self) }
    }
    /// Where it really is.
    pub fn settled(&self, w: &Site) -> Pose {
        let mut pose = self.pose;
        if let Some(f) = &self.level {
            let chunk = (pose.at.0 >> 4, pose.at.2 >> 4);
            pose.at.1 = *self.found.get_or_init(|| f(&Sketch::new(w.t), &mut w.random_of(chunk)));
        }
        pose
    }
}

impl Part for Prefab {
    fn build(&self, w: &mut Site, r: &mut Rng) {
        let pose = self.settled(w);
        let o = Options {
            steps: &self.steps,
            clip: w.clip,
            water: self.water,
            center: w.center,
            shared: false,
            seed: w.t.seed,
            known: false,
            mobs: self.mobs,
        };
        self.template.place(w, r, pose, &o);
        for (p, name) in &self.template.marks {
            let p = pose.to(*p);
            if let (true, Some(f)) = (w.clip.has(p), &self.mark) {
                f(w, r, p, name);
            }
        }
        if let Some(f) = self.after {
            f(w, pose);
        }
    }
}

pub fn get(name: String) -> Option<Arc<Template>> {
    Template::get(&name)
}

/// Leaves out what only exists in the editor, and maybe the air.
pub fn skip(air: bool) -> Process {
    Process::Skip(if air { Set::of(&[state::STRUCTURE_BLOCK, state::AIR]) } else { Set::of(&[state::STRUCTURE_BLOCK]) })
}

/// Something that is drawn as a whole because it needs to see everything around it.
pub struct Whole<F> {
    pub draw: F,
    /// The chunk the original game builds it in.
    pub home: (i32, i32),
    pub drawing: OnceLock<Drawing>,
    /// How far it can change things outside of its box.
    pub reach: i32,
}

impl<F: Fn(&mut Sketch, &mut Rng) + Send + Sync + 'static> Whole<F> {
    pub fn piece(kind: &'static str, bounds: Bounds, reach: i32, draw: F) -> Piece {
        let home = ((bounds.min[0] + (bounds.max[0] - bounds.min[0] + 1) / 2) >> 4, (bounds.min[2] + (bounds.max[2] - bounds.min[2] + 1) / 2) >> 4);
        Piece { kind, bounds, part: Box::new(Self { draw, home, drawing: OnceLock::new(), reach }) }
    }
}

impl<F: Fn(&mut Sketch, &mut Rng) + Send + Sync> Part for Whole<F> {
    fn reach(&self) -> i32 {
        self.reach
    }
    fn build(&self, w: &mut Site, _: &mut Rng) {
        let (t, mut r): (&Terrain, _) = (w.t, w.random_of(self.home));
        let drawing = self.drawing.get_or_init(|| {
            let mut s = Sketch::new(t);
            (self.draw)(&mut s, &mut r);
            s.finish()
        });
        drawing.copy(w);
    }
}

pub struct Treasure;

impl Plan for Treasure {
    fn lay_out(&self, c: &Context, _: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = c.middle();
        if !c.fits((x, c.floor(x, z) - 1, z)) {
            return None;
        }
        let p = (x + 1, 90, z + 1);
        Some(vec![Whole::piece("btp", Bounds::of(p, p), 1, move |w, r| bury(w, r, p))])
    }
}

fn bury(w: &mut Sketch, r: &mut Rng, mut p: BlockPos) {
    let stone = Set::of(&[state::SANDSTONE, state::STONE, state::ANDESITE, state::GRANITE, state::DIORITE]);
    let open = |s: State| info(s).is(flag::AIR) || liquid(s);
    p.1 = w.height(Height::FloorBase, p.0, p.2);
    while !stone.has(w.get(add(p, 0, -1, 0))) {
        p.1 -= 1;
        if p.1 <= w.clip.min[1] {
            return;
        }
    }
    let (here, hard) = (w.get(p), w.get(add(p, 0, -1, 0)));
    let soft = if open(here) { state::SAND } else { here };
    for d in 0..6 {
        let q = step(p, d, 1);
        if open(w.get(q)) {
            let hangs = d != UP && open(w.get(add(q, 0, -1, 0)));
            w.set(q, if hangs { hard } else { soft });
        }
    }
    let chest = reorient(w, p);
    w.set(p, chest);
    w.set_entity(p, container(block_entity::CHEST, "chests/buried_treasure", r));
}

pub struct Shipwreck {
    pub beached: bool,
}

impl Plan for Shipwreck {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        const WAYS: [&str; 3] = ["upsidedown", "sideways", "rightsideup"];
        const PARTS: [&str; 3] = ["full", "fronthalf", "backhalf"];
        let (x, z) = c.middle();
        let y = if self.beached { c.surface(x, z) } else { c.floor(x, z) };
        if !c.fits((x, y - 1, z)) {
            return None;
        }
        // ships that were thrown on land never lie upside down, and only some of them rot
        let named = |ways: &[&str], end: &str| -> Vec<String> {
            let hulls = ways.iter().flat_map(|w| PARTS.map(|p| format!("{w}_{p}{end}")));
            std::iter::once(format!("with_mast{end}")).chain(hulls).collect()
        };
        let mut names = named(if self.beached { &WAYS[1..] } else { &WAYS }, "");
        names.extend(named(if self.beached { &WAYS[2..] } else { &WAYS }, "_degraded"));
        let turns = r.int(4);
        let template = get(format!("shipwreck/{}", names[r.int(names.len() as i32) as usize]))?;
        let at = (c.chunk.0 * 16, 90, c.chunk.1 * 16);
        let pose = Pose::new(at, turns).around((4, 0, 15));
        let (size, beached) = (template.size, self.beached);
        let ship = Prefab::new(template, pose, &Arc::new(vec![skip(true)])).mark(|w, r, p, name| {
            let table = match name {
                "map_chest" => "chests/shipwreck_map",
                "treasure_chest" => "chests/shipwreck_treasure",
                "supply_chest" => "chests/shipwreck_supply",
                _ => return,
            };
            w.loot(add(p, 0, -1, 0), table, r);
        });
        let ship = ship.level(move |w, r| {
            let kind = if beached { Height::SurfaceBase } else { Height::FloorBase };
            let ground = (0..size[0] * size[2]).map(|i| w.height(kind, at.0 + i % size[0], at.2 + i / size[0]));
            if beached { ground.min().unwrap_or(at.1) - size[1] / 2 - r.int(3) } else { ground.sum::<i32>() / (size[0] * size[2]).max(1) }
        });
        Some(vec![ship.piece("shipwreck")])
    }
}

pub struct OceanRuin {
    warm: bool,
    large: f32,
    cluster: f32,
    /// Hides treasure in the ground.
    dig: [Arc<Vec<Process>>; 4],
}

impl OceanRuin {
    pub fn parse(j: &Value) -> Option<Self> {
        let warm = j["biome_temp"] == "warm";
        let steps = |integrity: f32| {
            let (from, to, table) = if warm {
                (state::SAND, state::SUSPICIOUS_SAND, "archaeology/ocean_ruin_warm")
            } else {
                (state::GRAVEL, state::SUSPICIOUS_GRAVEL, "archaeology/ocean_ruin_cold")
            };
            let hide = Process::Rules(vec![Change::simple(from, 1.0, to).with_loot(table)]);
            Arc::new(vec![Process::Rot(None, integrity), skip(true), Process::Capped(Box::new(hide), IntP::Const(5))])
        };
        Some(Self { warm, large: float(&j["large_probability"]), cluster: float(&j["cluster_probability"]), dig: [0.9, 0.8, 0.7, 0.5].map(steps) })
    }
    fn add(&self, out: &mut Vec<Piece>, r: &mut Rng, at: BlockPos, turns: i32, large: bool) -> Option<()> {
        let steps = |i: usize| &self.dig[i];
        let own = steps(!large as usize);
        let prefix = if large { "big_" } else { "" };
        let names = if self.warm {
            vec![(format!("{prefix}warm_{}", if large { 4 + r.int(4) } else { 1 + r.int(8) }), own)]
        } else {
            let i = if large { [1, 2, 3, 8][r.int(4) as usize] } else { 1 + r.int(8) };
            [("brick", own), ("cracked", steps(2)), ("mossy", steps(3))].map(|(n, s)| (format!("{prefix}{n}_{i}"), s)).into()
        };
        for (name, steps) in names {
            let template = get(format!("underwater_ruin/{name}"))?;
            let pose = Pose::new(at, turns);
            let area = pose.bounds([template.size[0], 1, template.size[2]]);
            let ruin = Prefab::new(template, pose, steps);
            let ruin = ruin.level(move |w, _| lay_down(w, at, area)).mark(move |w, r, p, name| match name {
                "chest" => {
                    let wet = info(w.get(p)).fluid_kind() == 1;
                    w.set(p, if wet { with(state::CHEST, "waterlogged", "true") } else { with(state::CHEST, "waterlogged", "false") });
                    let table = if large { "chests/underwater_ruin_big" } else { "chests/underwater_ruin_small" };
                    w.set_entity(p, container(block_entity::CHEST, table, r));
                }
                "drowned" => {
                    let mut mob = resident("drowned", p);
                    mob.set("Pos", [p.0, p.1, p.2].map(|v| gourd_protocol::Nbt::Double(v as f64)).to_vec());
                    w.add_mob(p, mob);
                    w.set(p, if p.1 > w.t.heights.sea { state::AIR } else { state::WATER });
                }
                _ => {}
            });
            out.push(ruin.piece("orp"));
        }
        Some(())
    }
}

/// Puts a ruin on the ground, or into a hole when most of it would hang over one.
fn lay_down(w: &Sketch, at: BlockPos, area: Bounds) -> i32 {
    let y = w.height(Height::FloorBase, at.0, at.2);
    let (mut deepest, mut hanging) = (512, 0);
    for x in area.min[0]..=area.max[0] {
        for z in area.min[2]..=area.max[2] {
            let mut floor = y - 1;
            let open = |s: State| info(s).is(flag::AIR) || info(s).fluid_kind() == 1 || block_in_tag(s, "ice");
            while floor > w.clip.min[1] + 1 && open(w.get((x, floor, z))) {
                floor -= 1;
            }
            deepest = deepest.min(floor);
            hanging += (floor < y - 3) as i32;
        }
    }
    if y - 1 - deepest > 2 && hanging > area.max[0] - area.min[0] - 2 { deepest + 1 } else { y }
}

impl Plan for OceanRuin {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = c.middle();
        if !c.fits((x, c.floor(x, z) - 1, z)) {
            return None;
        }
        let at = (c.chunk.0 * 16, 90, c.chunk.1 * 16);
        let turns = r.int(4);
        let large = r.float() <= self.large;
        let mut out = vec![];
        self.add(&mut out, r, at, turns, large)?;
        if large && r.float() <= self.cluster {
            let q = turn((15, 0, 15), turns);
            let main = Bounds::of(at, add(at, q.0, 0, q.2));
            // places around the main ruin: offset and how much it varies, across and along
            const AROUND: [[i32; 6]; 8] = [
                [-16, 1, 8, 16, 1, 7],
                [-16, 1, 8, 0, 1, 7],
                [-16, 1, 8, -16, 4, 8],
                [0, 1, 7, 16, 1, 7],
                [0, 1, 7, -16, 4, 6],
                [16, 1, 7, 16, 3, 8],
                [16, 1, 7, 0, 1, 7],
                [16, 1, 7, -16, 4, 8],
            ];
            let mut spots: Vec<BlockPos> = AROUND
                .iter()
                .map(|[x, x0, x1, z, z0, z1]| {
                    let x = main.min[0] + x + r.range(*x0, *x1);
                    (x, 90, main.min[2] + z + r.range(*z0, *z1))
                })
                .collect();
            for _ in 0..r.range(4, 8) {
                let p = spots.remove(r.int(spots.len() as i32) as usize);
                let turns = r.int(4);
                let q = turn((5, 0, 6), turns);
                if !Bounds::of(p, add(p, q.0, 0, q.2)).touches(&main) {
                    self.add(&mut out, r, p, turns, false)?;
                }
            }
        }
        Some(out)
    }
}

pub struct Igloo;

impl Plan for Igloo {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = c.middle();
        if !c.fits((x, c.surface(x, z) - 1, z)) {
            return None;
        }
        let at = (c.chunk.0 * 16, 90, c.chunk.1 * 16);
        let turns = r.int(4);
        let steps = Arc::new(vec![skip(false)]);
        let mut out = vec![];
        let mut add_piece = |name: &str, off: BlockPos, pivot: BlockPos, depth: i32| {
            let p = add(at, off.0, off.1 - depth, off.2);
            let pose = Pose::new(p, turns).around(pivot);
            let entrance = pose.to((3 - off.0, 0, -off.2));
            let mut part = Prefab::new(get(format!("igloo/{name}"))?, pose, &steps)
                .level(move |w, _| p.1 + w.height(Height::SurfaceBase, entrance.0, entrance.2) - 91)
                .mark(|w, r, p, name| {
                    if name == "chest" {
                        w.set(p, state::AIR);
                        w.loot(add(p, 0, -1, 0), "chests/igloo_chest", r);
                    }
                });
            part.water = false;
            part.after = (name == "top").then_some(close_floor);
            out.push(part.piece("iglu"));
            Some(())
        };
        if r.double() < 0.5 {
            let depth = r.int(8) + 4;
            add_piece("bottom", (0, -3, -2), (3, 6, 7), depth * 3)?;
            for i in 0..depth - 1 {
                add_piece("middle", (2, -3, 4), (1, 3, 1), i * 3)?;
            }
        }
        add_piece("top", (0, 0, 0), (3, 5, 5), 0)?;
        Some(out)
    }
}

/// The trap door is only there when it leads somewhere.
fn close_floor(w: &mut Site, pose: Pose) {
    let p = pose.to((3, 0, 5));
    let below = w.get(add(p, 0, -1, 0));
    if w.clip.has(p) && !info(below).is(flag::AIR) && info(below).block != info(state::LADDER).block {
        w.set(p, state::SNOW_BLOCK);
    }
}

pub struct NetherFossil {
    pub height: HeightP,
}

impl Plan for NetherFossil {
    fn lay_out(&self, c: &Context, r: &mut Rng) -> Option<Vec<Piece>> {
        let (x, z) = (c.chunk.0 * 16 + r.int(16), c.chunk.1 * 16 + r.int(16));
        let (min, sea) = (c.t.heights.min, c.t.heights.sea);
        let mut y = self.height.get(r);
        let column = c.column(x, z);
        let at = |y: i32| column.get((y - min) as usize).copied().unwrap_or(state::AIR);
        while y > sea {
            y -= 1;
            if at(y + 1) == state::AIR && info(at(y)).is(flag::SOLID) {
                break;
            }
        }
        if y <= sea || !c.fits((x, y, z)) {
            return None;
        }
        let turns = r.int(4);
        let template = get(format!("nether_fossils/fossil_{}", 1 + r.int(14)))?;
        let pose = Pose::new((x, y, z), turns);
        let bounds = pose.bounds(template.size);
        Some(vec![Whole::piece("nefos", bounds, 0, move |w, r| {
            let o = Options {
                steps: &[skip(true)],
                clip: w.clip,
                water: true,
                center: pose.at,
                shared: false,
                seed: w.t.seed,
                known: false,
                mobs: false,
            };
            template.place(w, r, pose, &o);
            let size = [0, 1, 2].map(|a| bounds.max[a] - bounds.min[a] + 1);
            let mid = [0, 1, 2].map(|a| bounds.min[a] + size[a] / 2);
            let mut r = Rng::legacy(w.t.seed).positional().at(mid[0], mid[1], mid[2]);
            if r.float() < 0.5 {
                let x = bounds.min[0] + r.int(size[0]);
                let p = (x, bounds.min[1], bounds.min[2] + r.int(size[2]));
                if info(w.get(p)).is(flag::AIR) {
                    w.set(p, Pose::new(p, r.int(4)).state(state::DRIED_GHAST));
                }
            }
        })])
    }
}
