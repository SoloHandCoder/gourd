//! The surface rules: which block solid terrain is made of.
use crate::biome;
use crate::data::{WG, state_of};
use crate::density::{Graph, Id, Scratch, Vol};
use crate::noise::Stack;
use crate::providers::{Heights, anchor, float};
use crate::rng::{Positional, Rng};
use gourd_data::{State, state};
use serde_json::Value;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub enum Rule {
    Nothing,
    Block(State),
    Sequence(Vec<Rule>),
    If(Cond, Box<Rule>),
    Bandlands,
    Vein(Arc<Vein>),
}
pub struct Vein {
    ore: State,
    raw: State,
    filler: State,
    raw_chance: f32,
    density: Id,
    richness: Id,
    gap: Id,
    slot: usize,
}
#[derive(Clone)]
pub enum Cond {
    Const(bool),
    AboveSurface,
    Biome(Arc<Vec<bool>>),
    Hole,
    Noise { slot: usize, lo: f64, hi: f64, volume: bool },
    Not(Box<Cond>),
    Steep,
    Depth { ceiling: bool, offset: i32, add_depth: bool, secondary: i32 },
    Cold,
    Gradient { random: Positional, full: i32, none: i32 },
    Water { offset: i32, multiplier: i32, add_depth: bool },
    Above { y: i32, multiplier: i32, add_depth: bool },
}

/// Compiled surface rules of a dimension.
pub struct Material {
    pub rule: Rule,
    noises: Vec<(&'static str, bool, Arc<Stack>)>,
    /// Density functions used by veins.
    veins: usize,
    surface: Arc<Stack>,
    secondary: Arc<Stack>,
    band_offset: Arc<Stack>,
    bands: Vec<State>,
    level: Id,
    random: Positional,
    ore: Positional,
    pub heights: Heights,
}

impl Material {
    pub fn new(rule: &'static Value, level: Id, heights: Heights, g: &mut Graph) -> Self {
        let mut m = Self {
            rule: Rule::Nothing,
            noises: vec![],
            veins: 0,
            surface: g.noise("surface"),
            secondary: g.noise("surface_secondary"),
            band_offset: g.noise("clay_bands_offset"),
            bands: bands(&mut g.random.id("clay_bands")),
            level,
            random: g.random,
            ore: g.random.id("ore").positional(),
            heights,
        };
        m.rule = m.compile(rule, g);
        m
    }
    fn compile(&mut self, j: &'static Value, g: &mut Graph) -> Rule {
        if let Some(name) = j.as_str() {
            return self.compile(&WG["material_rule"][name], g);
        }
        match j["type"].as_str().unwrap_or_default() {
            "block" => state_of(&j["result_state"]).map_or(Rule::Nothing, Rule::Block),
            "sequence" => Rule::Sequence(j["sequence"].as_array().unwrap().iter().map(|r| self.compile(r, g)).collect()),
            "condition" => Rule::If(self.condition(&j["if_true"], g), Box::new(self.compile(&j["then_run"], g))),
            "bandlands" => Rule::Bandlands,
            "ore_vein" => {
                let b = |k: &str| state_of(&j[k]).unwrap_or(state::STONE);
                self.veins += 1;
                Rule::Vein(Arc::new(Vein {
                    ore: b("ore_block"),
                    raw: b("raw_ore_block"),
                    filler: b("filler_block"),
                    raw_chance: float(&j["raw_ore_chance"]),
                    density: g.compile(&j["density"]),
                    richness: g.compile(&j["richness"]),
                    gap: g.compile(&j["filler_gap"]),
                    slot: self.veins - 1,
                }))
            }
            t => {
                tracing::trace!("unknown material rule {t}");
                Rule::Nothing
            }
        }
    }
    fn condition(&mut self, j: &'static Value, g: &mut Graph) -> Cond {
        if let Some(name) = j.as_str() {
            return self.condition(&WG["material_condition"][name], g);
        }
        let int = |k: &str| j[k].as_i64().unwrap_or(0) as i32;
        let on = |k: &str| j[k] == true;
        match j["type"].as_str().unwrap_or_default() {
            "above_preliminary_surface" => Cond::AboveSurface,
            "biome" => {
                let mut set = vec![false; gourd_data::registry("worldgen/biome").len()];
                let names = &j["biome_is"];
                for n in names.as_array().map_or(vec![names], |a| a.iter().collect()) {
                    let n = n.as_str().unwrap_or_default();
                    match n.strip_prefix('#') {
                        Some(tag) => gourd_data::tag("worldgen/biome", tag).iter().for_each(|b| set[*b as usize] = true),
                        None => set[biome::biome_id(n) as usize] = true,
                    }
                }
                Cond::Biome(Arc::new(set))
            }
            "hole" => Cond::Hole,
            "noise_threshold" => {
                let name = j["noise"].as_str().unwrap();
                let volume = on("is_3d");
                let slot = self.noises.iter().position(|n| n.0 == name && n.1 == volume).unwrap_or_else(|| {
                    self.noises.push((name, volume, g.noise(name)));
                    self.noises.len() - 1
                });
                let f = |k: &str| j[k].as_f64().unwrap_or(0.0);
                Cond::Noise { slot, lo: f("min_threshold"), hi: f("max_threshold"), volume }
            }
            "not" => Cond::Not(Box::new(self.condition(&j["invert"], g))),
            "steep" => Cond::Steep,
            "stone_depth" => Cond::Depth {
                ceiling: j["surface_type"] == "ceiling",
                offset: int("offset"),
                add_depth: on("add_surface_depth"),
                secondary: int("secondary_depth_range"),
            },
            "temperature" => Cond::Cold,
            "vertical_gradient" => Cond::Gradient {
                random: g.random.id(j["random_name"].as_str().unwrap()).positional(),
                full: anchor(&j["true_at_and_below"], self.heights).unwrap(),
                none: anchor(&j["false_at_and_above"], self.heights).unwrap(),
            },
            "water" => Cond::Water { offset: int("offset"), multiplier: int("surface_depth_multiplier"), add_depth: on("add_stone_depth") },
            "y_above" => Cond::Above {
                y: anchor(&j["anchor"], self.heights).unwrap(),
                multiplier: int("surface_depth_multiplier"),
                add_depth: on("add_stone_depth"),
            },
            t => {
                tracing::trace!("unknown material condition {t}");
                Cond::Const(false)
            }
        }
    }
}

fn bands(r: &mut Rng) -> Vec<State> {
    let mut b = vec![state::TERRACOTTA; 192];
    let mut i = 0;
    while i < b.len() {
        i += r.int(5) as usize + 1;
        if i < b.len() {
            b[i] = state::ORANGE_TERRACOTTA;
        }
        i += 1;
    }
    for (base, s) in [(1, state::YELLOW_TERRACOTTA), (2, state::BROWN_TERRACOTTA), (1, state::RED_TERRACOTTA)] {
        for _ in 0..r.range(6, 15) {
            let width = base + r.int(3) as usize;
            let start = r.int(b.len() as i32) as usize;
            let end = (start + width).min(b.len());
            b[start..end].fill(s);
        }
    }
    let count = r.range(9, 15);
    let (mut i, mut at) = (0, 0usize);
    while i < count && at < b.len() {
        b[at] = state::WHITE_TERRACOTTA;
        if at > 1 && r.bool() {
            b[at - 1] = state::LIGHT_GRAY_TERRACOTTA;
        }
        if at + 1 < b.len() && r.bool() {
            b[at + 1] = state::LIGHT_GRAY_TERRACOTTA;
        }
        i += 1;
        at += r.int(16) as usize + 4;
    }
    b
}

impl Rule {
    /// The same rule with conditions on biomes that cannot occur, or occur alone, resolved.
    pub fn prune(&self, biomes: &[u16]) -> Rule {
        match self {
            Rule::Sequence(v) => {
                let mut out = vec![];
                for r in v {
                    match r.prune(biomes) {
                        Rule::Nothing => {}
                        Rule::Sequence(s) => out.extend(s),
                        b @ Rule::Block(_) => {
                            out.push(b);
                            break;
                        }
                        r => out.push(r),
                    }
                }
                Rule::Sequence(out)
            }
            Rule::If(c, r) => match c.prune(biomes) {
                Cond::Const(false) => Rule::Nothing,
                Cond::Const(true) => r.prune(biomes),
                c => match r.prune(biomes) {
                    Rule::Nothing => Rule::Nothing,
                    r => Rule::If(c, Box::new(r)),
                },
            },
            r => r.clone(),
        }
    }
}
impl Cond {
    fn prune(&self, biomes: &[u16]) -> Cond {
        match self {
            Cond::Biome(set) => match biomes.iter().filter(|b| set[**b as usize]).count() {
                0 => Cond::Const(false),
                n if n == biomes.len() => Cond::Const(true),
                _ => self.clone(),
            },
            Cond::Not(c) => match c.prune(biomes) {
                Cond::Const(b) => Cond::Const(!b),
                c => Cond::Not(Box::new(c)),
            },
            c => c.clone(),
        }
    }
}

/// Evaluates rules block by block, from the top of a column to the bottom.
pub struct Painter<'a> {
    pub m: &'a Material,
    pub g: &'a Graph,
    pub s: &'a mut Scratch,
    pub rule: Rule,
    pub biome: &'a dyn Fn(i32, i32, i32) -> u16,
    pub volume: Vol,
    level: Rc<Vec<f32>>,
    veins: Vec<Option<(Rc<Vec<f32>>, Rc<Vec<f32>>)>>,
    noise: Vec<Option<f64>>,
    second: Option<f64>,
    pub min_surface: i32,
    depth: i32,
    gradient: (i32, i32),
    x: i32,
    y: i32,
    z: i32,
    above: i32,
    below: i32,
    water: i32,
    here: Option<u16>,
}

impl<'a> Painter<'a> {
    pub fn new(m: &'a Material, g: &'a Graph, s: &'a mut Scratch, rule: Rule, volume: Vol, biome: &'a dyn Fn(i32, i32, i32) -> u16) -> Self {
        let flat = Vol { size: [16, 1, 16], min: [volume.min[0], 0, volume.min[2]], step: [1; 3] };
        let level = g.sample(m.level, &flat, s);
        Self {
            m,
            g,
            s,
            rule,
            biome,
            volume,
            level,
            veins: vec![None; m.veins],
            noise: vec![None; m.noises.len()],
            second: None,
            min_surface: 0,
            depth: 0,
            gradient: (0, 0),
            x: 0,
            y: 0,
            z: 0,
            above: 0,
            below: 0,
            water: 0,
            here: None,
        }
    }
    pub fn column(&mut self, x: i32, z: i32, gradient: (i32, i32)) {
        (self.x, self.z, self.gradient) = (x, z, gradient);
        let n = self.m.surface.get(x as f64, 0.0, z as f64) as f64;
        self.depth = (n * 2.75 + 3.0 + self.m.random.at(x, 0, z).double() * 0.25) as i32;
        let level = self.level[((x & 15) << 4 | z & 15) as usize];
        self.min_surface = level.floor() as i32 + self.depth - 8;
        self.second = None;
        self.noise.fill(None);
    }
    /// `above` and `below` count solid blocks up to and including this one, `water` is the height of fluid above.
    pub fn block(&mut self, y: i32, above: i32, below: i32, water: i32) -> Option<State> {
        if y != self.y {
            self.here = None;
            for (v, n) in self.noise.iter_mut().zip(&self.m.noises) {
                if n.1 {
                    *v = None;
                }
            }
        }
        (self.y, self.above, self.below, self.water) = (y, above, below, water);
        let rule = std::mem::replace(&mut self.rule, Rule::Nothing);
        let r = self.apply(&rule);
        self.rule = rule;
        r
    }
    fn apply(&mut self, r: &Rule) -> Option<State> {
        match r {
            Rule::Nothing => None,
            Rule::Block(s) => Some(*s),
            Rule::Sequence(v) => v.iter().find_map(|r| self.apply(r)),
            Rule::If(c, r) => {
                if self.test(c) {
                    self.apply(r)
                } else {
                    None
                }
            }
            Rule::Bandlands => {
                let n = self.m.band_offset.get(self.x as f64, 0.0, self.z as f64) * 4.0;
                let i = self.y + (n + 0.5).floor() as i32;
                Some(self.m.bands[i.rem_euclid(192) as usize])
            }
            Rule::Vein(v) => self.vein(v),
        }
    }
    fn vein(&mut self, v: &Vein) -> Option<State> {
        let (g, volume) = (self.g, &self.volume);
        // badlands pillars rise above the volume, where no vein reaches
        if self.y - volume.min[1] >= volume.size[1] as i32 {
            return None;
        }
        let i = volume.index((self.x & 15) as usize, (self.y - volume.min[1]) as usize, (self.z & 15) as usize);
        let s = &mut *self.s;
        let (density, richness) = self.veins[v.slot].get_or_insert_with(|| (g.sample(v.density, volume, s), g.sample(v.richness, volume, s)));
        let (density, richness) = (density[i], richness[i]);
        if density <= 0.0 {
            return None;
        }
        let mut r = self.m.ore.at(self.x, self.y, self.z);
        if r.float() > density {
            return None;
        }
        if r.float() < richness && self.g.at(v.gap, [self.x, self.y, self.z], self.s) < 0.0 {
            return Some(if r.float() < v.raw_chance { v.raw } else { v.ore });
        }
        Some(v.filler)
    }
    fn biome(&mut self) -> u16 {
        *self.here.get_or_insert_with(|| (self.biome)(self.x, self.y, self.z))
    }
    fn test(&mut self, c: &Cond) -> bool {
        match c {
            Cond::Const(b) => *b,
            Cond::AboveSurface => self.y >= self.min_surface,
            Cond::Biome(set) => set[self.biome() as usize],
            Cond::Hole => self.depth <= 0,
            Cond::Noise { slot, lo, hi, volume } => {
                let (x, y, z) = (self.x as f64, if *volume { self.y as f64 } else { 0.0 }, self.z as f64);
                let v = *self.noise[*slot].get_or_insert_with(|| self.m.noises[*slot].2.get(x, y, z) as f64);
                v >= *lo && v <= *hi
            }
            Cond::Not(c) => !self.test(c),
            Cond::Steep => self.gradient.0 <= -4 || self.gradient.1 >= 4,
            Cond::Depth { ceiling, offset, add_depth, secondary } => {
                let depth = if *ceiling { self.below } else { self.above };
                let mut limit = 1 + offset + if *add_depth { self.depth } else { 0 };
                if *secondary != 0 {
                    let (x, z) = (self.x as f64, self.z as f64);
                    let n = *self.second.get_or_insert_with(|| self.m.secondary.get(x, 0.0, z) as f64);
                    limit += ((n + 1.0) / 2.0 * *secondary as f64) as i32;
                }
                depth <= limit
            }
            Cond::Cold => biome::cold(self.biome(), self.x, self.y, self.z, self.m.heights.sea),
            Cond::Gradient { random, full, none } => {
                if self.y <= *full || self.y >= *none {
                    return self.y <= *full;
                }
                let chance = 1.0 - (self.y - full) as f64 / (none - full) as f64;
                (random.at(self.x, self.y, self.z).float() as f64) < chance
            }
            Cond::Water { offset, multiplier, add_depth } => {
                self.water == i32::MIN || self.y + if *add_depth { self.above } else { 0 } >= self.water + offset + self.depth * multiplier
            }
            Cond::Above { y, multiplier, add_depth } => self.y + if *add_depth { self.above } else { 0 } >= y + self.depth * multiplier,
        }
    }
}
