//! Conditions of criteria, looked up in the data as they are needed. Whatever isn't known here counts as not met.
use crate::components::ItemExt;
use crate::entity::{Body, EntityId, Vec3, block_pos, distance};
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::{State, block_in_tag, block_of, id_of, in_tag, info, name_of, prop, prop_on, strip_ns};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::{BlockPos, Dim};
use serde_json::Value;

/// What happened, as far as conditions may ask about it. Which fields matter depends on the trigger.
#[derive(Clone, Default)]
pub struct Facts<'a> {
    pub item: Option<&'a ItemStack>,
    /// Ingredients of a recipe, or what a fishing rod caught.
    pub items: Option<&'a [ItemStack]>,
    /// The other entity: killed, tamed, traded with, born...
    pub entity: Option<EntityId>,
    /// Copy of the other entity if it may be gone already.
    pub body: Option<&'a Body>,
    pub parents: Option<(EntityId, EntityId)>,
    /// Shot with one arrow, struck by the same lightning, or standing by.
    pub victims: &'a [EntityId],
    pub blow: Option<Blow>,
    /// Where it happened. `location` conditions look at this block.
    pub pos: Option<BlockPos>,
    pub block: State,
    /// Where a fall, a ride or a journey began.
    pub from: Option<Vec3>,
    /// Dimension left and entered.
    pub dims: Option<(Dim, Dim)>,
    /// The one number about it: levels, count, ticks, strength, durability left...
    pub number: i64,
    /// Recipe, loot table or potion.
    pub name: &'a str,
}
#[derive(Clone, Copy)]
pub struct Blow {
    pub cause: Cause,
    /// Before and after armour.
    pub dealt: f32,
    pub taken: f32,
    pub blocked: bool,
}

/// An entity that may be gone.
#[derive(Clone, Copy)]
enum Who<'a> {
    Id(EntityId),
    Gone(&'a Body),
}
/// Who and where a condition is about.
#[derive(Clone, Copy)]
struct Scene<'a> {
    s: &'a Server,
    player: &'a Body,
    this: Option<Who<'a>>,
    pos: Option<BlockPos>,
    f: &'a Facts<'a>,
}

fn entries(v: &Value) -> impl Iterator<Item = (&str, &Value)> {
    v.as_object().into_iter().flatten().map(|(k, v)| (strip_ns(k), v))
}
/// A number or `{min, max}`, as numbers or text; missing means any.
pub fn within(range: &Value, n: f64) -> bool {
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse().ok());
    match range {
        Value::Null => true,
        Value::Object(_) => number(&range["min"]).is_none_or(|m| n >= m) && number(&range["max"]).is_none_or(|m| n <= m),
        v => number(v) == Some(n),
    }
}
/// Is an id named by a name, a `#tag` or a list?
fn listed(registry: &str, list: &Value, id: u16) -> bool {
    match list {
        Value::Null => true,
        Value::String(s) if s.starts_with('#') => in_tag(registry, s, id),
        Value::String(s) => id_of(registry, s) == Some(id),
        Value::Array(a) => a.iter().any(|v| listed(registry, v, id)),
        _ => false,
    }
}
fn named(list: &Value, name: &str) -> bool {
    match list {
        Value::String(s) => strip_ns(s) == strip_ns(name),
        Value::Array(a) => a.iter().any(|v| named(v, name)),
        _ => false,
    }
}

/// Are all conditions of a criterion met?
pub fn met(s: &Server, player: EntityId, conditions: &Value, f: &Facts) -> bool {
    let Some(p) = s.players.get(&player) else { return false };
    let scene = Scene { s, player: &p.body, this: Some(Who::Id(player)), pos: f.pos.or(Some(p.body.block_pos())), f };
    let other = f.body.map(Who::Gone).or(f.entity.map(Who::Id));
    let about = |id: EntityId, c: &Value| condition(c, &Scene { this: Some(Who::Id(id)), ..scene });
    entries(conditions).all(|(key, v)| match key {
        "player" => condition(v, &scene),
        "location" => condition(v, &scene),
        "entity" | "villager" | "zombie" | "child" | "projectile" | "lightning" | "source" | "cause" => {
            other.is_some() && condition(v, &Scene { this: other, ..scene })
        }
        // which of the parents is asked about first doesn't matter
        "parent" | "partner" => {
            let (one, two) = (&conditions["parent"], &conditions["partner"]);
            let fits = |a, b| (one.is_null() || about(a, one)) && (two.is_null() || about(b, two));
            f.parents.is_some_and(|(a, b)| fits(a, b) || fits(b, a))
        }
        "bystander" => f.victims.iter().any(|b| about(*b, v)),
        "victims" => {
            let mut left = f.victims.to_vec();
            v.as_array().into_iter().flatten().all(|c| left.iter().position(|id| about(*id, c)).map(|i| left.swap_remove(i)).is_some())
        }
        "unique_entity_types" => {
            let mut kinds: Vec<u16> = f.victims.iter().filter_map(|id| Some(s.body(*id)?.kind)).collect();
            kinds.sort();
            kinds.dedup();
            within(v, kinds.len() as f64)
        }
        "item" => match f.items {
            Some(items) => items.iter().any(|i| item(i, v)),
            None => f.item.is_some_and(|i| item(i, v)),
        },
        "fired_from_weapon" | "rod" => f.item.is_some_and(|i| item(i, v)),
        "ingredients" => {
            let mut left: Vec<&ItemStack> = f.items.unwrap_or(&[]).iter().collect();
            v.as_array().into_iter().flatten().all(|c| left.iter().position(|i| item(i, c)).map(|i| left.swap_remove(i)).is_some())
        }
        "items" => match v.as_array().map_or(&[][..], |a| a) {
            [one] => f.item.is_some_and(|i| item(i, one)),
            all => all.iter().all(|c| p.inventory.slots[5..].iter().any(|i| !i.is_empty() && item(i, c))),
        },
        "slots" => {
            let own = &p.inventory.slots[5..];
            let used = own.iter().filter(|i| !i.is_empty()).count();
            let full = own.iter().filter(|i| !i.is_empty() && i.count >= i.max_stack()).count();
            within(&v["occupied"], used as f64) && within(&v["empty"], (own.len() - used) as f64) && within(&v["full"], full as f64)
        }
        "damage" => f.blow.is_some_and(|b| {
            within(&v["dealt"], b.dealt as f64)
                && within(&v["taken"], b.taken as f64)
                && v["blocked"].as_bool().is_none_or(|w| w == b.blocked)
                && (v["type"].is_null() || damage(&v["type"], b.cause, &scene))
                && (v["source_entity"].is_null() || b.cause.attacker.is_some_and(|a| entity(&v["source_entity"], Who::Id(a), &scene)))
        }),
        "killing_blow" => f.blow.is_some_and(|b| damage(v, b.cause, &scene)),
        "blocks" => listed("block", v, block_of(f.block).id),
        "state" => properties(v, f.block),
        "start_position" => f.from.is_some_and(|at| location(v, p.body.dim, at, &scene)),
        "distance" => f.from.map_or(within(v, f.number as f64), |at| apart(v, at, p.body.pos)),
        "from" | "to" => f.dims.is_some_and(|d| named(v, if key == "from" { d.0 } else { d.1 }.name())),
        "level" | "levels" | "count" | "signal_strength" | "num_bees_inside" | "duration" | "durability" => within(v, f.number as f64),
        "delta" => f.item.is_some_and(|i| within(v, (f.number - (i.max_damage() - i.damage()) as i64) as f64)),
        "recipes" | "loot_tables" | "potion" => named(v, f.name),
        "effects" => effects(v, &p.body),
        _ => false,
    })
}

fn condition(c: &Value, at: &Scene) -> bool {
    let all = |list: &Value, any: bool| {
        let mut list = list.as_array().into_iter().flatten();
        if any { list.any(|c| condition(c, at)) } else { list.all(|c| condition(c, at)) }
    };
    match c["type"].as_str().map_or("", strip_ns) {
        "entity_properties" => at.this.is_some_and(|w| c["entity"] == "this" && entity(&c["predicate"], w, at)),
        "inverted" => !condition(&c["term"], at),
        "all_of" => all(&c["terms"], false),
        "any_of" => all(&c["terms"], true),
        "match_tool" => at.f.item.is_some_and(|i| item(i, &c["predicate"])),
        "match_block" => at.pos.is_some_and(|p| {
            let state = at.s.block(at.player.dim, p);
            listed("block", &c["blocks"], block_of(state).id) && properties(&c["state"], state)
        }),
        "location_check" => at.pos.is_some_and(|p| {
            let off = |k: &str| c[k].as_i64().unwrap_or(0) as f64 + 0.5;
            location(&c["predicate"], at.player.dim, [p.0 as f64 + off("offsetX"), p.1 as f64 + off("offsetY"), p.2 as f64 + off("offsetZ")], at)
        }),
        _ => false,
    }
}
/// State properties: exact values or ranges.
pub fn properties(want: &Value, state: State) -> bool {
    entries(want).all(|(k, v)| {
        prop(state, k).is_some_and(|have| match v {
            Value::String(s) => s == have,
            Value::Object(_) => have.parse().is_ok_and(|n| within(v, n)),
            v => v.to_string() == have,
        })
    })
}
fn apart(v: &Value, a: Vec3, b: Vec3) -> bool {
    let d: Vec3 = std::array::from_fn(|i| (a[i] - b[i]).abs());
    let axes = ["x", "y", "z"].iter().zip(d).all(|(k, d)| within(&v[k], d));
    axes && within(&v["horizontal"], d[0].hypot(d[2])) && within(&v["absolute"], distance(a, b))
}

/// Does a stack match an item predicate?
pub fn item(i: &ItemStack, want: &Value) -> bool {
    entries(want).all(|(key, v)| match key {
        "items" => !i.is_empty() && listed("item", v, i.id),
        "count" => within(v, i.count as f64),
        "components" => entries(v).all(|(name, v)| {
            let Some(id) = id_of("data_component_type", name) else { return false };
            let wire = |n: &Nbt| gourd_protocol::component::from_nbt(id, n);
            let have = i.data(id).as_ref().and_then(wire);
            have.is_some() && have == wire(&Nbt::from_json(v))
        }),
        "predicates" => entries(v).all(|(name, v)| match name {
            "enchantments" | "stored_enchantments" => {
                let have = i.enchants();
                v.as_array().into_iter().flatten().all(|w| {
                    let fits = |(e, level): &(u16, i32)| listed("enchantment", &w["enchantments"], *e) && within(&w["levels"], *level as f64);
                    have.iter().any(fits)
                })
            }
            "damage" => within(&v["damage"], i.damage() as f64) && within(&v["durability"], (i.max_damage() - i.damage()) as f64),
            // the rest is only ever used to ask whether the component is there
            _ => id_of("data_component_type", name).is_some_and(|id| i.has(id)) && v.as_object().is_some_and(|o| o.is_empty()),
        }),
        _ => false,
    })
}

fn damage(v: &Value, cause: Cause, at: &Scene) -> bool {
    let who = |v: &Value, id: Option<EntityId>| v.is_null() || id.is_some_and(|id| entity(v, Who::Id(id), at));
    let tags =
        v["tags"].as_array().into_iter().flatten().all(|t| cause.is(t["id"].as_str().unwrap_or("")) == t["expected"].as_bool().unwrap_or(true));
    let direct = v["is_direct"].as_bool().is_none_or(|d| d == (cause.direct == cause.attacker));
    tags && direct && who(&v["direct_entity"], cause.direct) && who(&v["source_entity"], cause.attacker)
}

fn location(v: &Value, dim: Dim, at: Vec3, scene: &Scene) -> bool {
    let w = scene.s.world(dim);
    let p = block_pos(at);
    entries(v).all(|(key, v)| match key {
        "position" => ["x", "y", "z"].iter().zip(at).all(|(k, c)| within(&v[k], c)),
        "dimension" => named(v, dim.name()),
        "biomes" => w.chunk_at(p).is_some_and(|c| listed("worldgen/biome", v, c.biome(p.0, p.1, p.2))),
        "structures" => scene.s.in_structure(dim, p, v),
        "smokey" => v.as_bool() == Some(smokey(|q| w.get(q), p)),
        "light" => within(&v["light"], crate::blocks::shape::raw_light(w, p) as f64),
        "can_see_sky" => v.as_bool() == w.chunk_at(p).map(|c| c.light(p.0, p.1, p.2).0 == 15),
        "block" => {
            let state = w.get(p);
            entries(v).all(|(k, v)| match k {
                "blocks" => listed("block", v, block_of(state).id),
                "state" => properties(v, state),
                _ => false,
            })
        }
        "fluid" => {
            let kind = match info(w.get(p)) {
                i if i.fluid_kind() == 0 => "empty",
                i => [["flowing_water", "water"], ["flowing_lava", "lava"]][i.fluid_kind() as usize - 1][i.fluid_source() as usize],
            };
            entries(v).all(|(k, v)| k == "fluids" && listed("fluid", v, id_of("fluid", kind).unwrap_or(0)))
        }
        _ => false,
    })
}
/// Does a campfire below calm bees at this place?
fn smokey(get: impl Fn(BlockPos) -> State, (x, y, z): BlockPos) -> bool {
    let lit = |s| block_in_tag(s, "campfires") && prop_on(s, "lit");
    for d in 1..=5 {
        let s = get((x, y - d, z));
        if lit(s) {
            return true;
        }
        let post = |b: &gourd_data::Aabb| b.min[0] < 0.625 && b.max[0] > 0.375 && b.min[2] < 0.625 && b.max[2] > 0.375;
        if gourd_data::shape(info(s).collision).iter().any(post) {
            return lit(get((x, y - d - 1, z)));
        }
    }
    false
}

fn effects(v: &Value, b: &Body) -> bool {
    entries(v).all(|(name, v)| {
        let id = id_of("mob_effect", name);
        b.living.effects.iter().any(|e| {
            let shown = v["visible"].as_bool().is_none_or(|w| w) && v["ambient"].as_bool().is_none_or(|w| !w);
            Some(e.id) == id && shown && within(&v["amplifier"], e.level as f64) && within(&v["duration"], e.ticks as f64)
        })
    })
}

fn entity(v: &Value, who: Who, at: &Scene) -> bool {
    let s = at.s;
    let id = if let Who::Id(id) = who { Some(id) } else { None };
    let b = match who {
        Who::Gone(b) => b,
        Who::Id(id) => match s.body(id) {
            Some(b) => b,
            None => return false,
        },
    };
    let mob = id.and_then(|id| s.mob(id));
    let player = id.and_then(|id| s.players.get(&id));
    let is = |v: &Value, id: Option<EntityId>| id.is_some_and(|id| entity(v, Who::Id(id), at));
    entries(v).all(|(key, v)| match key {
        "entity_type" => listed("entity_type", v, b.kind),
        "location" => location(v, b.dim, b.pos, at),
        "stepping_on" => b.on_ground && location(v, b.dim, [b.pos[0], b.pos[1] - 1e-5, b.pos[2]], at),
        "distance" => apart(v, at.player.pos, b.pos),
        "movement" => {
            let m = player.map_or(b.vel, |p| p.vitals.last_step).map(|c| c * 20.0);
            let (flat, all) = (m[0].hypot(m[2]), distance(m, [0.0; 3]));
            let axes = ["x", "y", "z"].iter().zip(m).all(|(k, c)| within(&v[k], c));
            axes && within(&v["speed"], all)
                && within(&v["horizontal_speed"], flat)
                && within(&v["vertical_speed"], m[1].abs())
                && within(&v["fall_distance"], b.fall_distance)
        }
        "effects" => effects(v, b),
        "flags" => entries(v).all(|(flag, want)| {
            let has = match flag {
                "is_on_ground" => b.on_ground,
                "is_on_fire" => b.living.fire > 0,
                "is_sneaking" => player.is_some_and(|p| p.sneaking),
                "is_sprinting" => player.is_some_and(|p| p.sprinting),
                "is_swimming" => player.is_some_and(|p| p.sprinting) && crate::survival::submerged(s.world(b.dim), b.eye(), 1),
                "is_flying" => player.is_some_and(|p| p.flying || p.vitals.gliding.is_some()),
                "is_fall_flying" => player.is_some_and(|p| p.vitals.gliding.is_some()),
                "is_baby" => mob.is_some_and(|m| m.baby()),
                "is_in_water" => info(s.block(b.dim, b.block_pos())).fluid_kind() == 1,
                _ => return false,
            };
            want.as_bool() == Some(has)
        }),
        "equipment" => entries(v).all(|(slot, v)| {
            let worn = match slot {
                "body" => Some(&b.gear[0]),
                "saddle" => Some(&b.gear[1]),
                _ => crate::stats::slot_index(slot).map(|i| &b.equipment[i]),
            };
            worn.is_some_and(|i| item(i, v))
        }),
        "periodic_tick" => v.as_u64().is_some_and(|n| b.age as u64 % n.max(1) == 0),
        "vehicle" => is(v, b.vehicle),
        "passenger" => b.passengers.iter().any(|p| is(v, Some(*p))),
        "targeted_entity" => is(v, mob.and_then(|m| m.target)),
        "components" => entries(v).all(|(name, want)| {
            let registry = name.replace('/', "_");
            let variant = mob.map(|m| name_of(&registry, m.look.variant as u16));
            name.ends_with("/variant") && variant.is_some_and(|v| !v.is_empty() && named(want, v))
        }),
        "type_specific/lightning" => entries(v).all(|(k, v)| k == "blocks_set_on_fire" && within(v, at.f.number as f64)),
        "type_specific/fishing_hook" => entries(v).all(|(k, v)| k == "in_open_water" && v.as_bool() == Some(at.f.number != 0)),
        "type_specific/raider" => {
            let bit = |k: &str, has: bool| v[k].as_bool().is_none_or(|w| w == has);
            bit("has_raid", crate::mobs::raid::in_raid(b)) && bit("is_captain", crate::mobs::raid::is_captain(b))
        }
        "type_specific/cube_mob" => mob.is_some_and(|m| within(&v["size"], m.look.size as f64)),
        "type_specific/sheep" => mob.is_some_and(|m| v["sheared"].as_bool().is_none_or(|w| w == m.look.sheared)),
        "type_specific/player" => player.is_some_and(|p| {
            entries(v).all(|(k, v)| match k {
                "level" => within(v, p.vitals.xp_level as f64),
                "food" => within(&v["level"], p.vitals.food as f64) && within(&v["saturation"], p.vitals.saturation as f64),
                "gamemode" => v.as_array().is_some_and(|a| a.iter().any(|m| m == p.gamemode.name())),
                "recipes" => entries(v).all(|(r, want)| want.as_bool() == Some(p.progress.recipes.known.contains(r))),
                "advancements" => entries(v).all(|(a, want)| p.progress.fits(a, want)),
                "stats" => v.as_array().into_iter().flatten().all(|w| {
                    let name = |k: &str| strip_ns(w[k].as_str().unwrap_or(""));
                    let have = super::Stat::named(name("type"), name("stat")).map(|st| p.progress.stats.get(st));
                    have.is_some_and(|n| within(&w["value"], n as f64))
                }),
                "looking_at" => is(v, looking_at(s, b)),
                _ => false,
            })
        }),
        _ => false,
    })
}

/// The entity in someone's sight, up to 100 blocks away.
fn looking_at(s: &Server, b: &Body) -> Option<EntityId> {
    let (from, dir) = (b.eye(), b.look().map(|c| c * 100.0));
    let (_, id) = crate::projectile::first_hit(s, b.dim, from, dir, |e| e == b.id)?;
    let seen = s.body(id)?;
    crate::physics::clear(s.world(b.dim), from, seen.eye()).then_some(id)
}

impl Server {
    /// Is this place inside one of these structures (a name, a `#tag` or a list)?
    pub fn in_structure(&self, dim: Dim, pos: BlockPos, which: &Value) -> bool {
        let Some(c) = self.world(dim).chunk_at(pos) else { return false };
        let wanted: Vec<String> = match which {
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(|n| n.replace("minecraft:", "")).collect(),
            v => v.as_str().map(|n| n.replace("minecraft:", "")).into_iter().collect(),
        };
        c.structures.iter().any(|s| s.has(pos) && s.names.iter().any(|n| wanted.contains(n)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{item as it, state};
    use serde_json::json;

    #[test]
    fn numbers() {
        assert!(within(&Value::Null, 5.0) && within(&json!(5), 5.0) && !within(&json!(5), 4.0));
        assert!(within(&json!({"min": 2}), 2.0) && !within(&json!({"min": 2, "max": 3}), 3.5) && within(&json!({"max": "3"}), 1.0));
    }
    #[test]
    fn items() {
        let mut shears = ItemStack::new(it::SHEARS, 1);
        let silky = json!({"predicates": {"minecraft:enchantments": [{"enchantments": "minecraft:silk_touch", "levels": {"min": 1}}]}});
        assert!(item(&shears, &json!({"items": "minecraft:shears"})) && !item(&shears, &silky));
        shears.set_enchants(&vec![(gourd_data::enchantment::SILK_TOUCH, 1)]);
        assert!(item(&shears, &silky));
        assert!(item(&shears, &json!({"items": ["minecraft:stick", "minecraft:shears"], "count": 1})));
        assert!(item(&ItemStack::new(it::OAK_LOG, 3), &json!({"items": "#minecraft:logs", "count": {"min": 2}})));
        let disc = json!({"predicates": {"minecraft:jukebox_playable": {}}});
        assert!(item(&ItemStack::new(it::MUSIC_DISC_CAT, 1), &disc) && !item(&shears, &disc));
        let new = json!({"components": {"minecraft:damage": 0}, "items": "minecraft:wolf_armor"});
        let mut armor = ItemStack::new(it::WOLF_ARMOR, 1);
        assert!(item(&armor, &new));
        armor.set_damage(3);
        assert!(!item(&armor, &new));
    }
    #[test]
    fn blocks() {
        let s = gourd_data::with(state::RESPAWN_ANCHOR, "charges", "4");
        assert!(
            properties(&json!({"charges": 4}), s) && properties(&json!({"charges": {"min": "2"}}), s) && !properties(&json!({"charges": "1"}), s)
        );
        let fire = gourd_data::with(state::CAMPFIRE, "lit", "true");
        let at = |y| move |p: BlockPos| if p.1 == y { fire } else { 0 };
        assert!(smokey(at(-5), (0, 0, 0)) && !smokey(at(-6), (0, 0, 0)));
        assert!(!smokey(|p| if p.1 == -1 { state::STONE } else { at(-3)(p) }, (0, 0, 0)));
    }
}
