//! Questions about blocks and choices of blocks, as the data describes them.
use crate::data::{WG, state_of};
use crate::noise::Stack;
use crate::providers::{IntP, Weighted, anchor, float};
use crate::region::*;
use crate::rng::Rng;
use gourd_data::{State, block_by_name, block_in_tag, block_of, flag, info, prop, prop_on, tag, with};
use gourd_world::BlockPos;
use serde_json::Value;
use std::sync::Arc;

/// A set of blocks: a name, `#tag` or a list of those.
#[derive(Clone, Debug)]
pub struct Set(Box<[bool]>);

impl Set {
    pub fn parse(j: &Value) -> Option<Self> {
        let mut s = Set(vec![false; gourd_data::blocks().len()].into());
        match j {
            Value::Array(a) => a.iter().try_for_each(|j| s.name(j.as_str()?))?,
            j => s.name(j.as_str()?)?,
        }
        Some(s)
    }
    fn name(&mut self, n: &str) -> Option<()> {
        match n.strip_prefix('#') {
            Some(t) => tag("block", t).iter().for_each(|b| self.0[*b as usize] = true),
            None => self.0[block_by_name(n)?.id as usize] = true,
        }
        Some(())
    }
    pub fn tag(t: &str) -> Self {
        let mut s = Set(vec![false; gourd_data::blocks().len()].into());
        s.name(&format!("#{t}"));
        s
    }
    pub fn of(blocks: &[State]) -> Self {
        let mut s = Set(vec![false; gourd_data::blocks().len()].into());
        blocks.iter().for_each(|b| s.0[info(*b).block as usize] = true);
        s
    }
    #[inline]
    pub fn has(&self, s: State) -> bool {
        self.0[info(s).block as usize]
    }
}

#[derive(Clone, Debug)]
pub enum Test {
    True,
    Blocks(BlockPos, Set),
    /// 0 empty, 1 water, 2 lava; whether only sources count.
    Fluid(BlockPos, u8, bool),
    Any(Vec<Test>),
    All(Vec<Test>),
    Not(Box<Test>),
    Flag(BlockPos, u16),
    Sturdy(BlockPos, Dir),
    Survives(BlockPos, State),
    Inside(BlockPos),
    Below(Height),
    Between(i32, i32),
    Biomes(Vec<u16>),
    Volume(BlockPos, BlockPos, Box<Test>),
}

fn pos_of(j: &Value) -> BlockPos {
    let v = |i: usize| j[i].as_i64().unwrap_or(0) as i32;
    (v(0), v(1), v(2))
}

impl Test {
    pub fn parse(j: &Value, h: crate::providers::Heights) -> Option<Self> {
        let at = pos_of(&j["offset"]);
        let list = || j["predicates"].as_array()?.iter().map(|p| Self::parse(p, h)).collect::<Option<Vec<_>>>();
        Some(match j["type"].as_str()? {
            // nothing lives in fresh terrain
            "true" | "unobstructed" => Test::True,
            "matching_blocks" => Test::Blocks(at, Set::parse(&j["blocks"])?),
            "matching_block_tag" => Test::Blocks(at, Set::tag(j["tag"].as_str()?)),
            "matching_fluids" => {
                let kind = ["empty", "water", "lava"].iter().position(|f| j["fluids"] == *f)? as u8;
                Test::Fluid(at, kind, j["state"]["source"] == "true" || kind == 2 && j["state"].is_null())
            }
            "any_of" => Test::Any(list()?),
            "all_of" => Test::All(list()?),
            "not" => Test::Not(Box::new(Self::parse(&j["predicate"], h)?)),
            "solid" => Test::Flag(at, flag::SOLID),
            "replaceable" => Test::Flag(at, flag::REPLACEABLE),
            "has_sturdy_face" => Test::Sturdy(at, dir_of(j["direction"].as_str()?)?),
            "would_survive" => Test::Survives(at, state_of(&j["state"])?),
            "inside_world_bounds" => Test::Inside(at),
            "below_heightmap" => Test::Below(Height::parse(j["heightmap"].as_str()?)?),
            "height_range" => {
                let get = |k: &str, d| if j[k].is_null() { Some(d) } else { anchor(&j[k], h) };
                Test::Between(get("min_inclusive", i32::MIN)?, get("max_inclusive", i32::MAX)?)
            }
            "matching_biomes" => {
                let names = match &j["biomes"] {
                    Value::Array(a) => a.iter().map(|b| b.as_str()).collect::<Option<Vec<_>>>()?,
                    b => vec![b.as_str()?],
                };
                Test::Biomes(
                    names
                        .into_iter()
                        .flat_map(|n| match n.strip_prefix('#') {
                            Some(t) => tag("worldgen/biome", t).to_vec(),
                            None => vec![crate::biome::biome_id(n)],
                        })
                        .collect(),
                )
            }
            "volume_match" => Test::Volume(pos_of(&j["min"]), pos_of(&j["max"]), Box::new(Self::parse(&j["match"], h)?)),
            _ => return None,
        })
    }
    pub fn check(&self, w: &Region, p: BlockPos) -> bool {
        let to = |o: &BlockPos| add(p, o.0, o.1, o.2);
        match self {
            Test::True => true,
            Test::Blocks(o, s) => s.has(w.get(to(o))),
            Test::Fluid(o, kind, source) => {
                let i = info(w.get(to(o)));
                i.fluid_kind() == *kind && (!source || i.fluid_source())
            }
            Test::Any(v) => v.iter().any(|t| t.check(w, p)),
            Test::All(v) => v.iter().all(|t| t.check(w, p)),
            Test::Not(t) => !t.check(w, p),
            Test::Flag(o, f) => info(w.get(to(o))).is(*f),
            Test::Sturdy(o, d) => w.sturdy(to(o), *d),
            Test::Survives(o, s) => survives(w, *s, to(o)),
            Test::Inside(o) => (w.min..w.end).contains(&(p.1 + o.1)),
            Test::Below(h) => p.1 < w.height(*h, p.0, p.2),
            Test::Between(lo, hi) => (*lo..=*hi).contains(&p.1),
            Test::Biomes(b) => b.contains(&w.biome(p)),
            Test::Volume(lo, hi, t) => (lo.0..=hi.0).all(|x| (lo.1..=hi.1).all(|y| (lo.2..=hi.2).all(|z| t.check(w, add(p, x, y, z))))),
        }
    }
}

/// Can this block stay here?
pub fn survives(w: &Region, s: State, p: BlockPos) -> bool {
    let b = block_of(s);
    let under = below(p);
    let ground = w.get(under);
    let on = |t: &str| block_in_tag(ground, t);
    let center = |s: State, face: Dir| info(s).sturdy >> (6 + face) & 1 != 0;
    let facing = || prop(s, "facing").and_then(dir_of).unwrap_or(UP);
    match b.class {
        "DoublePlantBlock" | "TallFlowerBlock" | "TallSeagrassBlock" | "SmallDripleafBlock" | "PitcherCropBlock"
            if prop(s, "half") == Some("upper") =>
        {
            block_of(ground).id == b.id && prop(ground, "half") == Some("lower")
        }
        "SmallDripleafBlock" => on("supports_small_dripleaf") || w.water_source(p) && on("supports_vegetation"),
        "TallSeagrassBlock" => info(ground).face_sturdy(UP) && !on("cannot_support_seagrass") && info(w.get(p)).fluid_amount() == 8 && w.water(p),
        "SeagrassBlock" => info(ground).face_sturdy(UP) && !on("cannot_support_seagrass"),
        "SaplingBlock"
        | "TallGrassBlock"
        | "FlowerBlock"
        | "EyeblossomBlock"
        | "BushBlock"
        | "DoublePlantBlock"
        | "TallFlowerBlock"
        | "FlowerBedBlock"
        | "SweetBerryBushBlock"
        | "FireflyBushBlock" => on("supports_vegetation"),
        "WitherRoseBlock" => on("supports_wither_rose"),
        "AzaleaBlock" => on("supports_azalea"),
        "DryVegetationBlock" | "ShortDryGrassBlock" | "TallDryGrassBlock" => on("supports_dry_vegetation"),
        "NetherFungusBlock" => on(if b.name.starts_with("crimson") { "supports_crimson_fungus" } else { "supports_warped_fungus" }),
        "NetherRootsBlock" => on(if b.name.starts_with("crimson") { "supports_crimson_roots" } else { "supports_warped_roots" }),
        "NetherSproutsBlock" => on("supports_nether_sprouts"),
        "NetherWartBlock" => on("supports_nether_wart"),
        "MangrovePropaguleBlock" => {
            if prop_on(s, "hanging") {
                block_in_tag(w.get(above(p)), "supports_hanging_mangrove_propagule")
            } else {
                on("supports_mangrove_propagule")
            }
        }
        "LilyPadBlock" => info(w.get(p)).fluid == 0 && (on("supports_lily_pad") || info(ground).fluid_kind() == 1 && info(ground).fluid_source()),
        "MushroomBlock" => center(ground, UP),
        "BambooStalkBlock" | "BambooSaplingBlock" => on("supports_bamboo"),
        "CactusBlock" => {
            HORIZONTAL.iter().all(|d| {
                let n = info(w.get(step(p, *d, 1)));
                !n.is(flag::SOLID) && n.fluid_kind() != 2
            }) && on("supports_cactus")
                && info(w.get(above(p))).fluid == 0
        }
        "CactusFlowerBlock" => on("support_override_cactus_flower") || center(ground, UP),
        "SugarCaneBlock" => {
            block_of(ground).id == b.id
                || on("supports_sugar_cane")
                    && HORIZONTAL.iter().any(|d| {
                        let n = w.get(step(under, *d, 1));
                        info(n).fluid_kind() == 1 || block_in_tag(n, "supports_sugar_cane_adjacently")
                    })
        }
        "BigDripleafBlock" => block_of(ground).class.starts_with("BigDripleaf") || on("supports_big_dripleaf"),
        "BigDripleafStemBlock" => {
            (block_of(ground).id == b.id || on("supports_big_dripleaf")) && block_of(w.get(above(p))).class.starts_with("BigDripleaf")
        }
        "SporeBlossomBlock" => center(w.get(above(p)), DOWN) && !w.water(p),
        "HangingRootsBlock" => w.sturdy(above(p), DOWN),
        "LeafLitterBlock" | "CoralPlantBlock" | "BaseCoralPlantBlock" | "CoralFanBlock" | "BaseCoralFanBlock" => info(ground).face_sturdy(UP),
        "FireBlock" => {
            info(ground).face_sturdy(UP) || (0..6).any(|d| block_in_tag(w.get(step(p, d, 1)), "logs") || block_in_tag(w.get(step(p, d, 1)), "leaves"))
        }
        "SoulFireBlock" => on("soul_fire_base_blocks"),
        "CarpetBlock" => !info(ground).is(flag::AIR),
        "MossyCarpetBlock" => {
            if prop_on(s, "bottom") {
                !info(ground).is(flag::AIR)
            } else {
                block_of(ground).id == b.id && prop_on(ground, "bottom")
            }
        }
        "SnowLayerBlock" => {
            !on("cannot_support_snow_layer")
                && (on("support_override_snow_layer")
                    || info(ground).face_sturdy(UP)
                    || block_of(ground).id == b.id && prop(ground, "layers") == Some("8"))
        }
        "SeaPickleBlock" => info(ground).collision != 0 || info(ground).face_sturdy(UP),
        "CoralWallFanBlock" | "BaseCoralWallFanBlock" | "ShelfMushroomBlock" | "LadderBlock" => {
            let f = facing();
            w.sturdy(step(p, f ^ 1, 1), f)
        }
        "AmethystClusterBlock" => {
            let f = facing();
            w.sturdy(step(p, f ^ 1, 1), f)
        }
        "PointedDripstoneBlock" | "IcicleBlock" | "SulfurSpikeBlock" => {
            let tip = prop(s, "vertical_direction").and_then(dir_of).unwrap_or(UP);
            let behind = w.get(step(p, tip ^ 1, 1));
            info(behind).face_sturdy(tip) || block_of(behind).id == b.id && prop(behind, "vertical_direction") == prop(s, "vertical_direction")
        }
        "KelpBlock" | "KelpPlantBlock" => !on("cannot_support_kelp") && (block_of(ground).class.starts_with("Kelp") || info(ground).face_sturdy(UP)),
        "TwistingVinesBlock" | "TwistingVinesPlantBlock" => block_of(ground).class.starts_with("TwistingVines") || info(ground).face_sturdy(UP),
        "WeepingVinesBlock" | "WeepingVinesPlantBlock" | "CaveVinesBlock" | "CaveVinesPlantBlock" => {
            let top = w.get(above(p));
            block_of(top).class[..5] == b.class[..5] || info(top).face_sturdy(DOWN)
        }
        "HangingMossBlock" => block_of(w.get(above(p))).id == b.id || w.sturdy(above(p), DOWN),
        "ChorusFlowerBlock" | "ChorusPlantBlock" => {
            on("supports_chorus_plant") || on("supports_chorus_flower") || block_of(ground).class == "ChorusPlantBlock"
        }
        "CocoaBlock" => block_in_tag(w.get(step(p, facing(), 1)), "supports_cocoa"),
        "CropBlock" | "CarrotBlock" | "PotatoBlock" | "BeetrootBlock" | "TorchflowerCropBlock" | "PitcherCropBlock" => on("supports_crops"),
        "StemBlock" | "AttachedStemBlock" => on("supports_stem_crops"),
        _ => true,
    }
}

/// Chooses the block to place.
#[derive(Clone, Debug)]
pub enum Pick {
    One(State),
    Weighted(Weighted<Pick>),
    Of(Vec<State>),
    Rotated(Box<Pick>, Option<Dir>),
    Int(Box<Pick>, String, IntP),
    Rules(Vec<(Test, Pick)>, Option<Box<Pick>>),
    Noise(Arc<Stack>, f64, Vec<State>),
    DualNoise {
        fast: Arc<Stack>,
        scale: f64,
        slow: Arc<Stack>,
        slow_scale: f64,
        variety: [f64; 2],
        states: Vec<State>,
    },
    Threshold {
        noise: Arc<Stack>,
        scale: f64,
        threshold: f32,
        chance: f32,
        default: State,
        low: Vec<State>,
        high: Vec<State>,
    },
    /// Takes over the properties of the block it replaces.
    Copy(Box<Pick>),
}

impl Pick {
    pub fn parse(j: &Value, h: crate::providers::Heights) -> Option<Self> {
        if let Some(n) = j.as_str() {
            let named = &WG["block_state_provider"][n];
            return if named.is_null() { Some(Pick::One(state_of(j)?)) } else { Self::parse(named, h) };
        }
        let Some(ty) = j["type"].as_str() else { return Some(Pick::One(state_of(j)?)) };
        let source = |k: &str| Some(Box::new(Self::parse(&j[k], h)?));
        let states = |k: &str| j[k].as_array()?.iter().map(state_of).collect::<Option<Vec<_>>>();
        let noise = |k: &str| Some(Arc::new(Stack::normal(&j[k], &mut Rng::legacy(j["seed"].as_i64()?))));
        let scale = |k: &str| float(&j[k]) as f64;
        Some(match ty {
            "simple" => Pick::One(state_of(&j["state"])?),
            "weighted" => Pick::Weighted(Weighted::parse(&j["entries"], |j| Self::parse(j, h))?),
            "random_block" => {
                let set = Set::parse(&j["blocks"])?;
                let names = match j["blocks"].as_str().and_then(|b| b.strip_prefix('#')) {
                    Some(t) => tag("block", t).to_vec(),
                    None => (0..set.0.len() as u16).filter(|b| set.0[*b as usize]).collect(),
                };
                Pick::Of(names.into_iter().map(|b| gourd_data::block(b).default).collect())
            }
            "rotated" => Pick::Rotated(source("state")?, j["direction"].as_str().and_then(dir_of)),
            "randomized_int" => Pick::Int(source("source")?, j["property"].as_str()?.into(), IntP::parse(&j["values"])?),
            "rule_based" => {
                let rules = j["rules"].as_array()?.iter();
                let rules = rules.map(|r| Some((Test::parse(&r["if_true"], h)?, Self::parse(&r["then"], h)?))).collect::<Option<_>>()?;
                Pick::Rules(rules, if j["fallback"].is_null() { None } else { source("fallback") })
            }
            "noise" => Pick::Noise(noise("noise")?, scale("scale"), states("states")?),
            "dual_noise" => Pick::DualNoise {
                fast: noise("noise")?,
                scale: scale("scale"),
                slow: noise("slow_noise")?,
                slow_scale: scale("slow_scale"),
                variety: [j["variety"][0].as_f64()?, j["variety"][1].as_f64()?],
                states: states("states")?,
            },
            "noise_threshold" => Pick::Threshold {
                noise: noise("noise")?,
                scale: scale("scale"),
                threshold: float(&j["threshold"]),
                chance: float(&j["high_chance"]),
                default: state_of(&j["default_state"])?,
                low: states("low_states")?,
                high: states("high_states")?,
            },
            "copy_properties" => Pick::Copy(source("source")?),
            _ => return None,
        })
    }
    /// `None` when no rule applies.
    pub fn optional(&self, w: &Region, r: &mut Rng, p: BlockPos) -> Option<State> {
        let value = |n: &Stack, s: f64, p: BlockPos| n.get(p.0 as f64 * s, p.1 as f64 * s, p.2 as f64 * s);
        let nth = |v: &[State], n: f32| v[(((1.0 + n) / 2.0).clamp(0.0, 0.9999) * v.len() as f32) as usize];
        let any = |v: &[State], r: &mut Rng| v[r.int(v.len() as i32) as usize];
        Some(match self {
            Pick::One(s) => *s,
            Pick::Weighted(v) => v.pick(r).optional(w, r, p)?,
            Pick::Of(v) => any(v, r),
            Pick::Rotated(s, d) => {
                let d = d.unwrap_or_else(|| r.int(6) as usize);
                let s = s.get(w, r, p);
                with(with(s, "axis", axis(d)), "facing", NAMES[d])
            }
            Pick::Int(s, name, v) => {
                let s = s.get(w, r, p);
                if prop(s, name).is_none() { s } else { with(s, name, &v.get(r).to_string()) }
            }
            Pick::Rules(rules, fallback) => {
                for (t, s) in rules {
                    if t.check(w, p)
                        && let Some(s) = s.optional(w, r, p)
                    {
                        return Some(s);
                    }
                }
                return fallback.as_ref()?.optional(w, r, p);
            }
            Pick::Noise(n, scale, v) => nth(v, value(n, *scale, p)),
            Pick::DualNoise { fast, scale, slow, slow_scale, variety, states } => {
                let t = (value(slow, *slow_scale, p) as f64 + 1.0) / 2.0;
                let n = (variety[0] + t.clamp(0.0, 1.0) * (variety[1] + 1.0 - variety[0])) as i32;
                let some: Vec<State> = (0..n).map(|i| nth(states, value(slow, *slow_scale, add(p, i * 54545, 0, i * 34234)))).collect();
                nth(&some, value(fast, *scale, p))
            }
            Pick::Threshold { noise, scale, threshold, chance, default, low, high } => {
                if value(noise, *scale, p) < *threshold {
                    any(low, r)
                } else if r.float() < *chance {
                    any(high, r)
                } else {
                    *default
                }
            }
            Pick::Copy(s) => {
                let (s, old) = (s.get(w, r, p), w.get(p));
                block_of(old).props.iter().fold(s, |s, q| prop(old, q.name).map_or(s, |v| with(s, q.name, v)))
            }
        })
    }
    pub fn get(&self, w: &Region, r: &mut Rng, p: BlockPos) -> State {
        self.optional(w, r, p).unwrap_or_else(|| w.get(p))
    }
}
