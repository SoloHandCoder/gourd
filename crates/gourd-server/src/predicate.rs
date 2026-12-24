//! Conditions and computed numbers of data packs, for `/execute if predicate`, selectors, item filters and loot.
//!
//! They stay the JSON they were read as. Whatever is unknown or has nothing to look at does not hold.
use crate::components::{ItemExt, holder_set};
use crate::entity::{Body, Vec3, block_pos, distance};
use crate::loot::{Context, Place};
use crate::progress::Stat;
use crate::server::Server;
use gourd_data::{id_of, strip_ns};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::{BlockPos, Dim};
use rand::Rng;
use serde_json::Value;

/// References deeper than this are taken for loops.
const DEEPEST: usize = 32;
/// Those that branch into many are cut off after this much work.
const MOST_WORK: usize = 100_000;
thread_local!(static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
thread_local!(static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
fn deeper<T: Default>(f: impl FnOnce() -> T) -> T {
    let depth = DEPTH.get();
    let work = if depth == 0 { 0 } else { WORK.get() + 1 };
    WORK.set(work);
    if depth >= DEEPEST || work > MOST_WORK {
        return T::default();
    }
    DEPTH.set(depth + 1);
    let out = f();
    DEPTH.set(depth);
    out
}

/// Conditions as they are asked for in the world: something may be there, but nothing has been broken or killed.
pub fn scene<'a>(s: &'a Server, this: Option<&'a Body>, dim: Dim, pos: Vec3) -> Context<'a> {
    Context { place: Some(Place { s, this, killer: None, dim, pos }), ..Default::default() }
}
/// A predicate by name, written out, or a list of them which all have to hold.
pub fn test(p: &Value, c: &Context) -> bool {
    deeper(|| match p {
        Value::String(name) => match c.place.and_then(|w| w.s.functions.json("predicates", name)) {
            Some(p) => test(p, c),
            None => crate::loot::condition(p, c),
        },
        Value::Array(all) => all.iter().all(|p| test(p, c)),
        Value::Object(_) => crate::loot::condition(p, c),
        _ => false,
    })
}
/// For selectors: a predicate about an entity where it is.
pub fn entity(s: &Server, p: &Value, b: &Body) -> bool {
    test(p, &scene(s, Some(b), b.dim, b.pos))
}

/// Conditions that look at the world; `None` for those loot tables know themselves.
pub fn condition(p: &Value, c: &Context, w: &Place) -> Option<bool> {
    let who = |key: &str| match p[key].as_str() {
        Some("this") => w.this,
        Some("attacker" | "direct_attacker" | "attacking_player" | "killer") => w.killer,
        _ => None,
    };
    Some(match strip_ns(p["type"].as_str()?) {
        "inverted" => !test(&p["term"], c),
        "any_of" => list(&p["terms"]).any(|t| test(t, c)),
        "all_of" => list(&p["terms"]).all(|t| test(t, c)),
        "entity_properties" => match who("entity") {
            Some(b) => body(w.s, &p["predicate"], b, w.pos),
            None => return c.entity.is_none().then_some(false),
        },
        "entity_scores" => {
            let name = w.s.score_name(who("entity")?.id);
            p["scores"].as_object()?.iter().all(|(o, r)| w.s.scoreboard.get(&name, o).is_some_and(|v| within(r, v as f64, c)))
        }
        "location_check" => {
            let at = |k: &str| p[k].as_f64().unwrap_or(0.0);
            location(w.s, &p["predicate"], w.dim, [w.pos[0] + at("offsetX"), w.pos[1] + at("offsetY"), w.pos[2] + at("offsetZ")])
        }
        "weather_check" => {
            let is = |k: &str, now: bool| p[k].as_bool().is_none_or(|b| b == now);
            is("raining", w.s.weather.raining()) && is("thundering", w.s.weather.thundering())
        }
        "time_check" => {
            let time = w.s.day_time as i64;
            within(&p["value"], p["period"].as_i64().filter(|p| *p > 0).map_or(time, |p| time % p) as f64, c)
        }
        "int_value_check" | "float_value_check" => within(&p["test"], number(&p["value"], c), c),
        "random_chance" => crate::loot::Dice.random::<f64>() < number(&p["chance"], c),
        "match_block" if c.block == 0 => {
            let at = block_pos(w.pos);
            block(w.s, p, w.dim, at)
        }
        _ => return None,
    })
}
fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
/// `5`, or `{min:..,max:..}` where the ends may be computed.
fn within(r: &Value, n: f64, c: &Context) -> bool {
    match r {
        Value::Object(o) if !o.contains_key("type") => {
            r.get("min").is_none_or(|m| n >= number(m, c)) && r.get("max").is_none_or(|m| n <= number(m, c))
        }
        r => n == number(r, c),
    }
}
/// The same with plain numbers; nothing at all holds for every number.
pub fn in_range(r: &Value, n: f64) -> bool {
    match r {
        Value::Null => true,
        Value::Object(_) => r["min"].as_f64().is_none_or(|m| n >= m) && r["max"].as_f64().is_none_or(|m| n <= m),
        r => r.as_f64() == Some(n),
    }
}

/// Value of a number provider: a plain number, or something computed from scores, stored data and other numbers.
pub fn number(v: &Value, c: &Context) -> f64 {
    if let Some(n) = v.as_f64() {
        return n;
    }
    if !v.is_object() {
        return 0.0;
    }
    deeper(|| compute(v, c).filter(|n| n.is_finite()).unwrap_or(0.0))
}
fn compute(v: &Value, c: &Context) -> Option<f64> {
    let of = |k: &str| number(&v[k], c);
    let inputs = || list(&v["inputs"]).map(|i| number(i, c));
    let w = c.place;
    Some(match strip_ns(v["type"].as_str().unwrap_or("uniform")) {
        "constant" => v["value"].as_f64()?,
        "abs" => of("input").abs(),
        "ceil" => of("input").ceil(),
        "floor" => of("input").floor(),
        "round" => (of("input") + 0.5).floor(),
        "truncate" | "from_float" => of("input").trunc(),
        "from_int" => of("input"),
        "negate" => -of("input"),
        "sin" => of("input").sin(),
        "cos" => of("input").cos(),
        "sqrt" => of("input").sqrt(),
        "sub" => of("left") - of("right"),
        "div" => of("left") / of("right"),
        "mod" => of("left") % of("right"),
        "floor_div" => (of("left") / of("right")).floor(),
        "floor_mod" => of("left") - (of("left") / of("right")).floor() * of("right"),
        "pow" => of("base").powf(of("exponent")),
        "add" => inputs().sum(),
        "mul" => inputs().product(),
        "avg" => inputs().sum::<f64>() / inputs().count() as f64,
        "min" => inputs().reduce(f64::min)?,
        "max" => inputs().reduce(f64::max)?,
        "length" => inputs().map(|i| i * i).sum::<f64>().sqrt(),
        "conditional" => {
            if test(&v["condition"], c) {
                of("on_true")
            } else {
                of("on_false")
            }
        }
        "number_dispatcher" => match list(&v["cases"]).find(|k| test(&k["condition"], c)) {
            Some(k) => number(&k["value"], c),
            None => of("default"),
        },
        "weighted_list" => {
            let weight = |e: &Value| e["weight"].as_f64().unwrap_or(1.0);
            let mut pick = crate::loot::Dice.random::<f64>() * list(&v["distribution"]).map(weight).sum::<f64>();
            let hit = list(&v["distribution"]).find(|e| {
                pick -= weight(e);
                pick < 0.0
            });
            number(&hit?["data"], c)
        }
        "score" => {
            let name = match &v["target"] {
                Value::Object(t) if t.contains_key("name") => t["name"].as_str()?.to_owned(),
                t => {
                    let w = w?;
                    let who = if t.as_str().or(t["target"].as_str()) == Some("this") { w.this } else { w.killer };
                    w.s.score_name(who?.id)
                }
            };
            w?.s.scoreboard.get(&name, v["score"].as_str()?).map_or_else(|| of("fallback"), |n| n as f64)
        }
        "storage" => {
            let found = w.and_then(|w| w.s.storages.number(v["storage"].as_str()?, v["path"].as_str()?));
            found.unwrap_or_else(|| of("fallback"))
        }
        "enchantment_level" => crate::stats::level_value(&v["amount"], 0),
        "binomial" => {
            let p = of("p");
            (0..of("n").min(1e5) as i32).filter(|_| crate::loot::Dice.random::<f64>() < p).count() as f64
        }
        "uniform" => {
            let (min, max) = (of("min"), of("max"));
            if v["min"].is_f64() || v["max"].is_f64() || max.fract() != 0.0 || min.fract() != 0.0 {
                min + crate::loot::Dice.random::<f64>() * (max - min)
            } else {
                crate::loot::Dice.random_range(min as i64..=(max as i64).max(min as i64)) as f64
            }
        }
        _ => return None,
    })
}

/// Properties of an entity; `from` is where distances are measured from.
fn body(s: &Server, p: &Value, b: &Body, from: Vec3) -> bool {
    let player = s.players.get(&b.id);
    let mob = s.mob(b.id);
    let Some(all) = p.as_object() else { return p.is_null() };
    deeper(|| {
        all.iter().all(|(key, v)| {
            let bools = |f: &dyn Fn(&str) -> bool| v.as_object().into_iter().flatten().all(|(k, want)| *want == f(k));
            match strip_ns(key) {
                "entity_type" => holder_set("entity_type", v).contains(&b.kind),
                "location" => location(s, v, b.dim, b.pos),
                "stepping_on" => b.on_ground && location(s, v, b.dim, [b.pos[0], b.pos[1] - 0.2, b.pos[2]]),
                "movement_affected_by" => location(s, v, b.dim, [b.pos[0], b.pos[1] - 0.5, b.pos[2]]),
                "distance" => {
                    let d: Vec3 = std::array::from_fn(|i| (b.pos[i] - from[i]).abs());
                    in_range(&v["x"], d[0])
                        && in_range(&v["y"], d[1])
                        && in_range(&v["z"], d[2])
                        && in_range(&v["horizontal"], d[0].hypot(d[2]))
                        && in_range(&v["absolute"], distance(b.pos, from))
                }
                "movement" => {
                    let m = b.vel.map(|v| v * 20.0);
                    in_range(&v["x"], m[0])
                        && in_range(&v["y"], m[1])
                        && in_range(&v["z"], m[2])
                        && in_range(&v["speed"], distance(m, [0.0; 3]))
                        && in_range(&v["horizontal_speed"], m[0].hypot(m[2]))
                        && in_range(&v["vertical_speed"], m[1].abs())
                        && in_range(&v["fall_distance"], b.fall_distance)
                }
                "effects" => v.as_object().into_iter().flatten().all(|(e, want)| {
                    let have = b.living.effects.iter().find(|h| id_of("mob_effect", e) == Some(h.id));
                    have.is_some_and(|h| in_range(&want["amplifier"], h.level as f64) && in_range(&want["duration"], h.ticks as f64))
                }),
                "nbt" => snbt(v).zip(crate::commands::entity_nbt(s, b.id)).is_some_and(|(p, n)| crate::commands::nbt::matches(&p, &n)),
                "flags" => bools(&|k| match k {
                    "is_on_ground" => b.on_ground,
                    "is_on_fire" => b.living.fire > 0,
                    "is_sneaking" => player.is_some_and(|p| p.sneaking),
                    "is_sprinting" => player.is_some_and(|p| p.sprinting),
                    "is_flying" => player.is_some_and(|p| p.flying),
                    "is_baby" => mob.is_some_and(|m| m.baby()),
                    "is_in_water" => gourd_data::info(s.block(b.dim, block_pos(b.pos))).fluid_kind() == 1,
                    _ => false,
                }),
                "equipment" => v.as_object().into_iter().flatten().all(|(slot, want)| {
                    let i = ["mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle"].iter().position(|n| n == slot);
                    i.is_some_and(|i| item(want, if i < 6 { &b.equipment[i] } else { &b.gear[i - 6] }))
                }),
                "periodic_tick" => v.as_u64().is_some_and(|n| n > 0 && b.age as u64 % n == 0),
                "vehicle" => b.vehicle.and_then(|v| s.body(v)).is_some_and(|o| body(s, v, o, from)),
                "passenger" => b.passengers.iter().filter_map(|p| s.body(*p)).any(|o| body(s, v, o, from)),
                "targeted_entity" => mob.and_then(|m| s.body(m.target?)).is_some_and(|o| body(s, v, o, from)),
                "team" => v.as_str() == s.scoreboard.team_of(&s.score_name(b.id)).map(|t| t.0),
                "slots" => v.as_object().into_iter().flatten().all(|(slots, want)| {
                    let slots = crate::commands::args::slots(slots).unwrap_or_default();
                    slots.into_iter().any(|i| crate::commands::entity_slot(s, b.id, i).is_some_and(|i| item(want, i)))
                }),
                "entity_tags" => {
                    let has = |t: &Value| b.tags().any(|x| Some(x) == t.as_str());
                    (v["any_of"].is_null() || list(&v["any_of"]).any(has)) && list(&v["all_of"]).all(has) && !list(&v["none_of"]).any(has)
                }
                "type_specific/player" => player.is_some_and(|p| {
                    let modes = &v["gamemode"];
                    let input = |k: &str| {
                        let bit = ["forward", "backward", "left", "right", "jump", "sneak", "sprint"].iter().position(|n| *n == k);
                        bit.is_some_and(|b| p.input >> b & 1 != 0)
                    };
                    in_range(&v["level"], p.vitals.xp_level as f64)
                        && in_range(&v["food"]["level"], p.vitals.food as f64)
                        && in_range(&v["food"]["saturation"], p.vitals.saturation as f64)
                        && (modes.is_null() || *modes == p.gamemode.name() || list(modes).any(|m| *m == p.gamemode.name()))
                        && v["input"].as_object().into_iter().flatten().all(|(k, want)| *want == input(k))
                        && v["advancements"].as_object().into_iter().flatten().all(|(a, want)| p.progress.fits(strip_ns(a), want))
                        && v["recipes"]
                            .as_object()
                            .into_iter()
                            .flatten()
                            .all(|(r, want)| p.progress.recipes.known.contains(strip_ns(r)) == (want == true))
                        && list(&v["stats"]).all(|t| {
                            let name = |k: &str| strip_ns(t[k].as_str().unwrap_or(""));
                            Stat::named(name("type"), name("stat")).is_some_and(|k| in_range(&t["value"], p.progress.stats.get(k) as f64))
                        })
                        && v["looking_at"].is_null()
                }),
                "type_specific/cube_mob" => mob.is_some_and(|m| in_range(&v["size"], m.look.size as f64)),
                "type_specific/sheep" => mob.is_some_and(|m| v["sheared"].as_bool().is_none_or(|w| w == m.look.sheared)),
                _ => false,
            }
        })
    })
}
fn location(s: &Server, p: &Value, dim: Dim, pos: Vec3) -> bool {
    let at = block_pos(pos);
    let w = s.world(dim);
    let position = &p["position"];
    let here = in_range(&position["x"], pos[0]) && in_range(&position["y"], pos[1]) && in_range(&position["z"], pos[2]);
    here && p.as_object().into_iter().flatten().all(|(key, v)| match key.as_str() {
        "position" => true,
        "dimension" => v.as_str().map(strip_ns) == Some(dim.name()),
        "biomes" => w.chunk_at(at).is_some_and(|c| holder_set("worldgen/biome", v).contains(&c.biome(at.0, at.1, at.2))),
        "light" => w.loaded(at) && in_range(&v["light"], s.light_at(dim, at) as f64),
        "block" => block(s, v, dim, at),
        "fluid" => {
            let st = s.block(dim, at);
            let state = v["state"].as_object().into_iter().flatten();
            w.loaded(at)
                && (v["fluids"].is_null() || holder_set("fluid", &v["fluids"]).contains(&fluid(st)))
                && state.into_iter().all(|(k, v)| fluid_property(st, k, v))
        }
        "can_see_sky" => v.as_bool() == Some(w.chunk_at(at).is_some_and(|c| c.light(at.0, at.1, at.2).0 == 15)),
        _ => false,
    })
}
/// The fluid in a block. Flowing ones are the same fluid with other properties.
pub(crate) fn fluid(st: gourd_data::State) -> u16 {
    let name = ["empty", "water", "lava"].get(gourd_data::info(st).fluid_kind() as usize).copied().unwrap_or("empty");
    id_of("fluid", name).unwrap_or(0)
}
pub(crate) fn fluid_property(st: gourd_data::State, name: &str, want: &Value) -> bool {
    let i = gourd_data::info(st);
    if i.fluid_kind() == 0 {
        return false;
    }
    // the block counts down from the source, 8 and more is falling
    let level = gourd_data::prop(st, "level").and_then(|l| l.parse::<i64>().ok()).filter(|_| !i.fluid_source()).unwrap_or(0);
    let is = |have: &str| want.as_str().map_or_else(|| want.to_string() == have, |w| w == have);
    match name {
        "source" => is(if i.fluid_source() { "true" } else { "false" }),
        "level" => {
            let have = if level >= 8 { 8 } else { 8 - level };
            let bound = |k: &str, or| want[k].as_str().and_then(|v| v.parse().ok()).or(want[k].as_i64()).unwrap_or(or);
            if want.is_object() { (bound("min", i64::MIN)..=bound("max", i64::MAX)).contains(&have) } else { is(&have.to_string()) }
        }
        _ => false,
    }
}
fn block(s: &Server, p: &Value, dim: Dim, at: BlockPos) -> bool {
    let state = s.block(dim, at);
    let states = p["state"].as_object().into_iter().flatten();
    s.world(dim).loaded(at)
        && (p["blocks"].is_null() || holder_set("block", &p["blocks"]).contains(&gourd_data::info(state).block))
        && states.into_iter().all(|(k, v)| crate::loot::matches_property(state, k, v))
        && (p["nbt"].is_null()
            || snbt(&p["nbt"]).zip(crate::commands::block_nbt(s, dim, at)).is_some_and(|(p, n)| crate::commands::nbt::matches(&p, &n)))
}
/// NBT written out as JSON or in its own text form.
fn snbt(v: &Value) -> Option<Nbt> {
    match v {
        Value::String(line) => crate::commands::args::Cursor { line, at: 0 }.compound().ok(),
        v => Some(Nbt::from_json(v)),
    }
}

/// An item predicate.
pub fn item(p: &Value, i: &ItemStack) -> bool {
    let exact = |(k, v): (&String, &Value)| id_of("data_component_type", k).is_some_and(|c| i.data(c).is_some_and(|d| d.to_json() == *v));
    (p["items"].is_null() || holder_set("item", &p["items"]).contains(&i.id))
        && in_range(&p["count"], i.count as f64)
        && p["components"].as_object().into_iter().flatten().all(exact)
        && p["predicates"].as_object().into_iter().flatten().all(|(k, v)| component(strip_ns(k), v, i))
}
/// One of the predicates about item components, by the name of its type.
pub fn component(kind: &str, p: &Value, i: &ItemStack) -> bool {
    let Some(id) = id_of("data_component_type", kind) else { return false };
    let Some(have) = i.data(id) else { return false };
    let named = |v: &Value, key: &str, have: Option<&Value>| v[key].is_null() || have == Some(&v[key]);
    let text = |n: &Nbt, k: &str| n.str(k).map(Value::from);
    match kind {
        "damage" => {
            let damage = i.damage();
            in_range(&p["damage"], damage as f64) && in_range(&p["durability"], (i.max_damage() - damage) as f64)
        }
        "enchantments" | "stored_enchantments" => {
            let Nbt::Compound(all) = &have else { return false };
            let all: Vec<(u16, f64)> = all.iter().filter_map(|(k, v)| Some((id_of("enchantment", k)?, v.as_f64()?))).collect();
            let has = |want: &Value| {
                let which = |e: u16| want["enchantments"].is_null() || holder_set("enchantment", &want["enchantments"]).contains(&e);
                all.iter().any(|(e, l)| which(*e) && in_range(&want["levels"], *l))
            };
            p.as_array().map_or_else(|| has(p), |l| l.iter().all(has))
        }
        "potion_contents" => {
            let potion = have.as_str().or(have.str("potion")).and_then(|n| id_of("potion", n));
            let wanted = if p.is_object() { &p["potions"] } else { p };
            wanted.is_null() || potion.is_some_and(|o| holder_set("potion", wanted).contains(&o))
        }
        "custom_data" => snbt(p).is_some_and(|p| crate::commands::nbt::matches(&p, &have)),
        "container" | "bundle_contents" => {
            let items: Vec<ItemStack> =
                have.as_list().iter().map(|e| ItemStack::from_nbt(e.get("item").unwrap_or(e))).filter(|i| !i.is_empty()).collect();
            collection(&p["items"], &items, &|p, i| item(p, i))
        }
        "firework_explosion" => firework(p, &have),
        "fireworks" => {
            in_range(&p["flight_duration"], have.f64("flight_duration").unwrap_or(1.0))
                && collection(&p["explosions"], have.get("explosions").map_or(&[], Nbt::as_list), &firework)
        }
        "writable_book_content" | "written_book_content" => {
            let page = |p: &Value, n: &Nbt| Some(n.get("raw").unwrap_or(n).to_json()) == Some(p.clone());
            collection(&p["pages"], have.get("pages").map_or(&[], Nbt::as_list), &page)
                && named(p, "author", text(&have, "author").as_ref())
                && named(p, "title", have.get("title").map(|t| t.get("raw").unwrap_or(t).to_json()).as_ref())
                && in_range(&p["generation"], have.f64("generation").unwrap_or(0.0))
        }
        "attribute_modifiers" => {
            let one = |p: &Value, n: &Nbt| {
                let attribute = n.str("type").and_then(|t| id_of("attribute", t));
                (p["attribute"].is_null() || attribute.is_some_and(|a| holder_set("attribute", &p["attribute"]).contains(&a)))
                    && p["id"].as_str().is_none_or(|id| n.str("id").map(strip_ns) == Some(strip_ns(id)))
                    && in_range(&p["amount"], n.f64("amount").unwrap_or(0.0))
                    && named(p, "operation", text(n, "operation").as_ref())
                    && named(p, "slot", Some(&n.str("slot").unwrap_or("any").into()))
            };
            collection(&p["modifiers"], have.as_list(), &one)
        }
        "trim" => ["material", "pattern"].iter().all(|k| {
            let own = have.str(k).and_then(|n| id_of(&format!("trim_{k}"), n));
            p[*k].is_null() || own.is_some_and(|o| holder_set(&format!("trim_{k}"), &p[*k]).contains(&o))
        }),
        "jukebox_playable" => {
            let song = have.as_str().and_then(|n| id_of("jukebox_song", n));
            p["song"].is_null() || song.is_some_and(|o| holder_set("jukebox_song", &p["song"]).contains(&o))
        }
        "villager/variant" => have.as_str().and_then(|n| id_of("villager_type", n)).is_some_and(|o| holder_set("villager_type", p).contains(&o)),
        _ => true,
    }
}
fn firework(p: &Value, n: &Nbt) -> bool {
    let flag = |want: &str, key: &str| p[want].as_bool().is_none_or(|w| w == (n.i64(key).unwrap_or(0) != 0));
    p["shape"].as_str().is_none_or(|s| n.str("shape") == Some(s)) && flag("has_twinkle", "has_twinkle") && flag("has_trail", "has_trail")
}
/// `{contains:[...],count:[{test:...,count:...}],size:...}`
fn collection<T>(p: &Value, all: &[T], fits: &dyn Fn(&Value, &T) -> bool) -> bool {
    let times = |c: &Value| in_range(&c["count"], all.iter().filter(|i| fits(&c["test"], i)).count() as f64);
    in_range(&p["size"], all.len() as f64) && list(&p["contains"]).all(|t| all.iter().any(|i| fits(t, i))) && list(&p["count"]).all(times)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers() {
        let c = Context::default();
        let n = |v: Value| number(&v, &c);
        assert_eq!(n(json!({"type":"add","inputs":[1,{"type":"mul","inputs":[2,3]},{"type":"negate","input":4}]})), 3.0);
        assert_eq!(n(json!({"type":"minecraft:floor_div","left":-7,"right":2})), -4.0);
        assert_eq!(n(json!({"type":"div","left":1,"right":0})), 0.0);
        assert_eq!(n(json!({"type":"number_dispatcher","cases":[{"condition":{"type":"any_of","terms":[]},"value":1}],"default":9})), 9.0);
        assert!((3.0..=5.0).contains(&n(json!({"type":"uniform","min":3,"max":5}))));
    }
    #[test]
    fn items() {
        let mut i = ItemStack::new(gourd_data::item::DIAMOND_SWORD, 1);
        crate::stats::set_enchantments(&mut i, &[(gourd_data::enchantment::SHARPNESS, 3)]);
        i.set_damage(10);
        let p = json!({"items":"#minecraft:swords","predicates":{"minecraft:enchantments":[{"enchantments":"sharpness","levels":{"min":2}}],"damage":{"damage":10}}});
        assert!(item(&p, &i));
        assert!(!item(&json!({"items":["stick","bow"]}), &i) && !item(&json!({"predicates":{"damage":{"damage":{"max":9}}}}), &i));
        let mut book = ItemStack::new(gourd_data::item::SHULKER_BOX, 1);
        book.set_contents(&[i.clone(), i]);
        assert!(component("container", &json!({"items":{"size":2,"count":[{"test":{"items":"diamond_sword"},"count":2}]}}), &book));
    }
    #[test]
    fn fluids() {
        use gourd_data::{state, with};
        let (still, thin, falling) = (state::WATER, with(state::WATER, "level", "7"), with(state::WATER, "level", "8"));
        let water = id_of("fluid", "water").unwrap();
        assert!([still, thin, falling].iter().all(|s| fluid(*s) == water) && fluid(0) != water && fluid(state::LAVA) != water);
        let is = |st, k: &str, v: Value| fluid_property(st, k, &v);
        assert!(is(still, "source", json!("true")) && is(thin, "source", json!(false)) && !is(0, "source", json!("false")));
        assert!(is(still, "level", json!(8)) && is(thin, "level", json!("1")) && is(falling, "level", json!({"min": "8"})));
        assert!(!is(thin, "level", json!({"min": 2})) && !is(thin, "falling", json!(true)));
    }
}
