//! Loot tables: what blocks, mobs and chests give.
use crate::components::ItemExt;
use crate::entity::EntityId;
use crate::mining::can_harvest;
use crate::predicate::number;
use crate::server::Server;
use crate::stats::{enchant, enchantments, level_value, max_damage, set_enchantments};
use gourd_data::{ENCHANTMENTS, LOOT_TABLES, RECIPES, State, block_in_tag, block_of, component, enchantment, id_of, in_tag, item, prop, strip_ns};
use gourd_protocol::{ItemStack, Nbt, Packet};
use gourd_world::{BlockPos, Dim};
use rand::rngs::SmallRng;
use rand::{Rng, RngCore, SeedableRng};
use serde_json::Value;
use std::cell::RefCell;

thread_local! {
    /// Set while loot with a seed of its own is rolled.
    static SEEDED: RefCell<Option<SmallRng>> = const { RefCell::new(None) };
}
/// Where loot gets its random numbers from.
pub struct Dice;
impl RngCore for Dice {
    fn next_u32(&mut self) -> u32 {
        SEEDED.with_borrow_mut(|s| s.as_mut().map(RngCore::next_u32)).unwrap_or_else(|| rand::rng().next_u32())
    }
    fn next_u64(&mut self) -> u64 {
        SEEDED.with_borrow_mut(|s| s.as_mut().map(RngCore::next_u64)).unwrap_or_else(|| rand::rng().next_u64())
    }
    fn fill_bytes(&mut self, to: &mut [u8]) {
        if SEEDED.with_borrow_mut(|s| s.as_mut().map(|s| s.fill_bytes(to))).is_none() {
            rand::rng().fill_bytes(to);
        }
    }
}
/// Rolls loot with a seed: the same one always gives the same. 0 means none, as in vanilla.
/// The numbers are not vanilla's, so a seed gives other things than there.
pub fn with_seed<T>(seed: i64, roll: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SEEDED.set(None);
        }
    }
    let _reset = Reset;
    SEEDED.set((seed != 0).then(|| SmallRng::seed_from_u64(seed as u64)));
    roll()
}

/// Drops for a block a player broke; called while the block is still there. `decided` is what a plugin knows about them already.
pub fn block_broken(s: &mut Server, player: EntityId, dim: Dim, pos: BlockPos, state: State, decided: (Option<Vec<ItemStack>>, Option<i32>)) {
    let Some(p) = s.players.get(&player) else { return };
    let tool = p.inventory.held().clone();
    if !p.creative() && can_harvest(&tool, state) {
        crate::progress::harvested(s, player, pos, state, &tool);
    }
    let drops = decided.0.unwrap_or_else(|| player_drops(s, player, dim, pos, state));
    let points = decided.1.unwrap_or_else(|| player_xp(s, player, state));
    for i in drops {
        s.pop_item(dim, pos, i);
    }
    crate::xp::spawn(s, dim, crate::blocks::center(pos), points);
}
/// What a block gives a player with the tool in their hand.
pub fn player_drops(s: &mut Server, player: EntityId, dim: Dim, pos: BlockPos, state: State) -> Vec<ItemStack> {
    let Some(p) = s.players.get(&player).filter(|p| harvests(s, p, state)) else { return vec![] };
    let (tool, luck) = (p.inventory.held().clone(), crate::effects::luck(&p.body));
    roll_block(s, dim, pos, state, Context { tool: Some(&tool), block: state, luck, ..Default::default() })
}
/// What a block gives with a tool, whoever uses it.
pub fn with_tool(s: &mut Server, dim: Dim, pos: BlockPos, state: State, tool: &ItemStack) -> Vec<ItemStack> {
    if !can_harvest(tool, state) {
        return vec![];
    }
    roll_block(s, dim, pos, state, Context { tool: Some(tool), block: state, ..Default::default() })
}
pub fn player_xp(s: &Server, player: EntityId, state: State) -> i32 {
    let gives = s.players.get(&player).is_some_and(|p| harvests(s, p, state) && enchant(p.inventory.held(), enchantment::SILK_TOUCH) == 0);
    if gives { ore_xp(state) } else { 0 }
}
fn harvests(s: &Server, p: &crate::player::Player, state: State) -> bool {
    s.rules.block_drops && !p.creative() && can_harvest(p.inventory.held(), state)
}
fn ore_xp(state: State) -> i32 {
    let range = match block_of(state).name {
        "coal_ore" | "deepslate_coal_ore" => 0..=2,
        "nether_gold_ore" => 0..=1,
        "lapis_ore" | "deepslate_lapis_ore" | "nether_quartz_ore" => 2..=5,
        "diamond_ore" | "deepslate_diamond_ore" | "emerald_ore" | "deepslate_emerald_ore" => 3..=7,
        "redstone_ore" | "deepslate_redstone_ore" => 1..=5,
        "spawner" => 15..=43,
        "sculk_sensor" | "calibrated_sculk_sensor" | "sculk_shrieker" | "sculk_catalyst" => 5..=5,
        "sculk" => 1..=1,
        _ => return 0,
    };
    Dice.random_range(range)
}

/// What a loot table is rolled with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// Tool that broke the block or weapon that killed the mob.
    pub tool: Option<&'a ItemStack>,
    pub block: State,
    pub killed_by_player: bool,
    pub on_fire: bool,
    pub luck: f32,
    /// Power of the explosion that destroyed the block, if some drops should be lost.
    pub explosion: Option<f32>,
    /// `gourd_data::entity` types of the victim and its killer, and the victim's size (slimes) or age (babies).
    pub entity: Option<u16>,
    pub killer: Option<u16>,
    pub size: i32,
    pub baby: bool,
    /// It led a patrol or a wave of a raid.
    pub captain: bool,
    /// Data of the broken block.
    pub data: Option<&'a gourd_world::BlockEntity>,
    /// Where it happens, if data packs may ask about that.
    pub place: Option<Place<'a>>,
}
/// The world around a roll or a condition.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub s: &'a Server,
    pub this: Option<&'a crate::entity::Body>,
    pub killer: Option<&'a crate::entity::Body>,
    pub dim: Dim,
    pub pos: crate::entity::Vec3,
}
impl std::fmt::Debug for Place<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:?} {:?}", self.dim, self.pos)
    }
}
impl Context<'_> {
    fn level(&self, name: &Value) -> i32 {
        let id = name.as_str().and_then(|n| id_of("enchantment", n));
        self.tool.zip(id).map_or(0, |(t, id)| enchant(t, id))
    }
}

/// How often one table may roll, tables inside it included, and how many stacks can come out. Data packs and `/loot` can ask for billions.
const MOST: usize = 10_000;

/// Rolls a loot table (`blocks/stone`, `entities/zombie`, `chests/simple_dungeon`).
pub fn roll(table: &str, ctx: Context) -> Vec<ItemStack> {
    roll_inline(&Value::String(table.into()), ctx)
}
/// The same for a table that may also be written out.
pub fn roll_inline(table: &Value, ctx: Context) -> Vec<ItemStack> {
    let mut out = vec![];
    roll_table(named(table, "loot_tables", &ctx), &ctx, &mut out, 0, &mut MOST.clone());
    // stacks bigger than allowed are split
    let mut split = vec![];
    for mut i in out {
        while !i.is_empty() && split.len() < MOST {
            let max = i.max_stack();
            split.push(i.take(max));
        }
    }
    split
}
/// A table or modifier by its name, those of data packs first.
fn named<'a>(v: &'a Value, list: &str, ctx: &Context<'a>) -> &'a Value {
    let Some(name) = v.as_str() else { return v };
    match ctx.place.and_then(|p| p.s.functions.json(list, name)) {
        Some(own) => own,
        None if list == "loot_tables" => &LOOT_TABLES[strip_ns(name)],
        None => &Value::Null,
    }
}
/// Whether there is a table with this name.
pub fn exists(s: &Server, table: &str) -> bool {
    s.functions.json("loot_tables", table).is_some() || LOOT_TABLES.get(strip_ns(table)).is_some()
}
/// Drops a block's loot without a player (explosions, water, lost support).
pub fn drop_block(s: &mut Server, dim: Dim, pos: BlockPos, state: State) {
    if s.rules.block_drops {
        for i in roll_block(s, dim, pos, state, Context { block: state, ..Default::default() }) {
            s.pop_item(dim, pos, i);
        }
    }
}
fn roll_block(s: &mut Server, dim: Dim, pos: BlockPos, state: State, ctx: Context) -> Vec<ItemStack> {
    let table = block_of(state).loot;
    if table.is_empty() {
        return vec![];
    }
    let data = crate::devices::entity(s, dim, pos).cloned();
    roll(table, Context { data: data.as_ref(), ..ctx })
}

/// Conditions and modifiers are written as one object or a list.
fn each(v: &Value) -> impl Iterator<Item = &Value> {
    let (one, many) = match v {
        Value::Null => (None, None),
        Value::Array(a) => (None, Some(a.iter())),
        _ => (Some(v), None),
    };
    one.into_iter().chain(many.into_iter().flatten())
}
fn kind(v: &Value) -> &str {
    strip_ns(v["type"].as_str().unwrap_or(""))
}

fn roll_table<'a>(table: &'a Value, ctx: &Context<'a>, out: &mut Vec<ItemStack>, depth: u8, left: &mut usize) {
    if depth > 8 {
        return;
    }
    let start = out.len();
    for pool in table["pools"].as_array().into_iter().flatten() {
        if !holds(&pool["condition"], ctx) {
            continue;
        }
        let first = out.len();
        let rolls = number(&pool["rolls"], ctx) + (number(&pool["bonus_rolls"], ctx) * ctx.luck as f64).floor();
        for _ in 0..rolls.round() as i32 {
            if *left == 0 {
                break;
            }
            *left -= 1;
            let mut choices = vec![];
            for e in pool["entries"].as_array().into_iter().flatten() {
                expand(e, ctx, &mut choices);
            }
            let total = choices.iter().fold(0i32, |t, c| t.saturating_add(c.0));
            if total <= 0 {
                continue;
            }
            let mut pick = Dice.random_range(0..total);
            let chosen = choices.iter().find(|c| {
                pick -= c.0;
                pick < 0
            });
            if let Some((_, entry, only)) = chosen {
                give(entry, *only, ctx, out, depth, left);
            }
        }
        modify(&pool["modifier"], ctx, out, first);
    }
    modify(&table["modifier"], ctx, out, start);
}
/// Collects the entries that can be picked: (weight, entry, item of an expanded tag).
fn expand<'a>(e: &'a Value, ctx: &Context, out: &mut Vec<(i32, &'a Value, Option<u16>)>) -> bool {
    if !holds(&e["condition"], ctx) {
        return false;
    }
    let children = || e["children"].as_array().into_iter().flatten();
    match kind(e) {
        "alternatives" => children().any(|c| expand(c, ctx, out)),
        "group" => {
            children().for_each(|c| {
                expand(c, ctx, out);
            });
            true
        }
        "sequence" => children().all(|c| expand(c, ctx, out)),
        t => {
            let n = |k: &str, d: f64| e[k].as_f64().unwrap_or(d);
            let weight = (n("weight", 1.0) + n("quality", 0.0) * ctx.luck as f64).floor().max(0.0) as i32;
            if t == "tag" && e["expand"] == true {
                let all = gourd_data::tag("item", e["items"].as_str().or(e["name"].as_str()).unwrap_or(""));
                out.extend(all.iter().map(|i| (weight, e, Some(*i))));
            } else {
                out.push((weight, e, None));
            }
            true
        }
    }
}
fn give<'a>(e: &'a Value, only: Option<u16>, ctx: &Context<'a>, out: &mut Vec<ItemStack>, depth: u8, left: &mut usize) {
    let start = out.len();
    match kind(e) {
        "item" => {
            if let Some(id) = e["name"].as_str().and_then(|n| id_of("item", n)) {
                out.push(ItemStack::new(id, 1));
            }
        }
        "tag" => match only {
            Some(i) => out.push(ItemStack::new(i, 1)),
            None => out.extend(gourd_data::tag("item", e["items"].as_str().unwrap_or("")).iter().map(|i| ItemStack::new(*i, 1))),
        },
        "loot_table" => roll_table(named(&e["value"], "loot_tables", ctx), ctx, out, depth + 1, left),
        "dynamic" if e["name"] == "minecraft:sherds" => out.extend(ctx.data.map(crate::devices::sherds).unwrap_or_default()),
        _ => {} // empty
    }
    modify(&e["modifier"], ctx, out, start);
}

/// Does an item, block or entity id match a name, a `#tag` or a list of them?
fn listed(registry: &str, list: &Value, id: u16) -> bool {
    match list {
        Value::String(s) if s.starts_with('#') => in_tag(registry, s, id),
        Value::String(s) => id_of(registry, s) == Some(id),
        Value::Array(a) => a.iter().any(|v| listed(registry, v, id)),
        _ => true,
    }
}
fn holds(conditions: &Value, ctx: &Context) -> bool {
    each(conditions).all(|c| condition(c, ctx))
}
pub(crate) fn condition(c: &Value, ctx: &Context) -> bool {
    if let Some(name) = c.as_str() {
        if let Some(p) = ctx.place.and_then(|p| p.s.functions.json("predicates", name)) {
            return crate::predicate::test(p, ctx);
        }
        return match strip_ns(name) {
            "tool/can_silk_touch" => ctx.tool.is_some_and(|t| enchant(t, enchantment::SILK_TOUCH) > 0),
            "tool/can_shear" => ctx.tool.is_some_and(|t| t.id == item::SHEARS),
            _ => false,
        };
    }
    if let Some(known) = ctx.place.and_then(|p| crate::predicate::condition(c, ctx, &p)) {
        return known;
    }
    let chance = |p: f64| Dice.random::<f64>() < p;
    match kind(c) {
        "survives_explosion" => ctx.explosion.is_none_or(|p| chance(1.0 / p as f64)),
        "match_block" => {
            let blocks = &c["blocks"];
            let same =
                blocks.as_str().is_none_or(|b| if b.starts_with('#') { block_in_tag(ctx.block, b) } else { block_of(ctx.block).name == strip_ns(b) });
            same && c["state"].as_object().into_iter().flatten().all(|(k, v)| matches_property(ctx.block, k, v))
        }
        "table_bonus" => {
            let list = c["chances"].as_array().map_or(&[][..], |a| a);
            let level = (ctx.level(&c["enchantment"]) as usize).min(list.len().saturating_sub(1));
            chance(list.get(level).and_then(Value::as_f64).unwrap_or(0.0))
        }
        "any_of" => each(&c["terms"]).any(|t| condition(t, ctx)),
        "all_of" => each(&c["terms"]).all(|t| condition(t, ctx)),
        "inverted" => !holds(&c["term"], ctx),
        "match_tool" => ctx.tool.is_some_and(|t| crate::predicate::item(&c["predicate"], t)),
        "random_chance" => chance(number(&c["chance"], ctx)),
        "random_chance_with_enchanted_bonus" => match ctx.level(&c["enchantment"]) {
            0 => chance(c["unenchanted_chance"].as_f64().unwrap_or(0.0)),
            l => chance(level_value(&c["enchanted_chance"], l)),
        },
        "killed_by_player" => ctx.killed_by_player,
        "entity_properties" => entity_matches(&c["predicate"], c["entity"].as_str().unwrap_or("this") == "this", ctx),
        // conditions about places only pick between biome variants or guard the other half of tall plants
        "location_check" => c["predicate"]["block"].is_object(),
        _ => false,
    }
}
pub(crate) fn matches_property(state: State, name: &str, want: &Value) -> bool {
    let Some(have) = prop(state, name) else { return false };
    match want {
        Value::String(s) => s == have,
        Value::Object(_) => have.parse::<i64>().is_ok_and(|n| {
            let bound = |k: &str, d| want[k].as_str().and_then(|v| v.parse().ok()).or(want[k].as_i64()).unwrap_or(d);
            (bound("min", i64::MIN)..=bound("max", i64::MAX)).contains(&n)
        }),
        v => v.to_string() == have,
    }
}
fn has_enchantment(t: &ItemStack, want: &Value) -> bool {
    let min = want["levels"]["min"].as_i64().or(want["levels"].as_i64()).unwrap_or(1) as i32;
    enchantments(t).iter().any(|(e, l)| *l >= min && listed("enchantment", &want["enchantments"], *e))
}
fn entity_matches(p: &Value, this: bool, ctx: &Context) -> bool {
    let kind = if this { ctx.entity } else { ctx.killer };
    p.as_object().into_iter().flatten().all(|(key, v)| match strip_ns(key) {
        "entity_type" => kind.is_some_and(|k| listed("entity_type", v, k)),
        "flags" => v.as_object().into_iter().flatten().all(|(flag, want)| {
            let has = match flag.as_str() {
                "is_on_fire" => ctx.on_fire,
                "is_baby" => ctx.baby,
                _ => false,
            };
            *want == has
        }),
        "equipment" => {
            let e = &v["mainhand"]["predicates"]["minecraft:enchantments"];
            ctx.tool.is_some_and(|t| e.as_array().into_iter().flatten().all(|e| has_enchantment(t, e)))
        }
        "type_specific/raider" => this && v["is_captain"].as_bool().is_none_or(|w| w == ctx.captain),
        "type_specific/cube_mob" => {
            let n = |k: &str, d| v["size"][k].as_i64().unwrap_or(d);
            (n("min", 0)..=n("max", 255)).contains(&(ctx.size as i64))
        }
        _ => false,
    })
}

/// Applies item modifiers, given by name or written out, to one item.
pub fn modified(modifier: &Value, ctx: Context, item: ItemStack) -> ItemStack {
    let mut out = vec![item];
    modify(modifier, &ctx, &mut out, 0);
    out.pop().unwrap_or(ItemStack::EMPTY)
}
/// Applies modifiers to the items from `start` on.
fn modify<'a>(modifiers: &'a Value, ctx: &Context<'a>, out: &mut Vec<ItemStack>, start: usize) {
    let modifiers = named(modifiers, "modifiers", ctx);
    for m in each(modifiers).map(|m| named(m, "modifiers", ctx)).filter(|m| holds(&m["condition"], ctx)) {
        for i in &mut out[start..] {
            change(m, ctx, i);
        }
    }
    let mut n = 0;
    out.retain(|i| {
        n += 1;
        n <= start || !i.is_empty()
    });
}
fn change<'a>(m: &'a Value, ctx: &Context<'a>, i: &mut ItemStack) {
    let mut rng = Dice;
    match kind(m) {
        "set_count" => {
            let n = number(&m["count"], ctx).round() as i32;
            i.count = n.saturating_add(if m["add"] == true { i.count } else { 0 }).min(MOST as i32);
        }
        "explosion_decay" => {
            if let Some(p) = ctx.explosion {
                i.count = (0..i.count).filter(|_| rng.random::<f32>() <= 1.0 / p).count() as i32;
            }
        }
        "apply_bonus" => {
            let (level, p) = (ctx.level(&m["enchantment"]), &m["parameters"]);
            match strip_ns(m["formula"].as_str().unwrap_or("")) {
                "ore_drops" if level > 0 => i.count *= rng.random_range(0..level + 2).max(1),
                "binomial_with_bonus_count" => {
                    let n = level + p["extra"].as_i64().unwrap_or(0) as i32;
                    let chance = p["probability"].as_f64().unwrap_or(0.0);
                    i.count += (0..n.min(MOST as i32)).filter(|_| rng.random::<f64>() < chance).count() as i32;
                }
                "uniform_bonus_count" => i.count += rng.random_range(0..=p["bonusMultiplier"].as_i64().unwrap_or(1).clamp(0, 1000) as i32 * level),
                _ => {}
            }
        }
        "enchanted_count_increase" => {
            let level = ctx.level(&m["enchantment"]);
            if level > 0 {
                i.count = i.count.saturating_add((level as f64 * number(&m["count"], ctx)).round() as i32);
                if let Some(limit) = m["limit"].as_i64().filter(|l| *l > 0) {
                    i.count = i.count.min(limit as i32);
                }
            }
        }
        "limit_count" => {
            let n = |k: &str, d| m["limit"][k].as_i64().unwrap_or(d) as i32;
            i.count = i.count.max(n("min", i32::MIN as i64)).min(n("max", i32::MAX as i64));
        }
        "furnace_smelt" => {
            if let Some(id) = smelted(i.id) {
                i.id = id;
            }
        }
        "set_damage" => {
            let left = number(&m["damage"], ctx).clamp(0.0, 1.0);
            i.set_damage(((1.0 - left) * max_damage(i) as f64) as i32);
        }
        "set_potion" => {
            if let Some(p) = m["id"].as_str().and_then(|n| id_of("potion", n)) {
                i.set_component(component::POTION_CONTENTS, potion(p));
            }
        }
        "set_ominous_bottle_amplifier" => {
            i.set_component(component::OMINOUS_BOTTLE_AMPLIFIER, Packet::raw().varint(number(&m["amplifier"], ctx) as i32))
        }
        "set_stew_effect" => {
            let list: Vec<&Value> = m["effects"].as_array().into_iter().flatten().collect();
            if !list.is_empty() {
                let e = list[rng.random_range(0..list.len())];
                let id = e["type"].as_str().and_then(|n| id_of("mob_effect", n)).unwrap_or(0);
                let ticks = (number(&e["duration"], ctx) as i32).saturating_mul(20);
                i.set_component(component::SUSPICIOUS_STEW_EFFECTS, Packet::raw().varint(1).varint(id as i32).varint(ticks));
            }
        }
        "set_enchantments" => {
            let of = |(k, v): (&String, &Value)| Some((id_of("enchantment", k)?, number(v, ctx) as i32));
            put_enchantments(i, m["enchantments"].as_object().into_iter().flatten().filter_map(of).collect());
        }
        "enchant_randomly" => {
            let mut options = options(&m["options"]);
            if i.id != item::BOOK {
                options.retain(|e| supports(*e, i.id));
            }
            if !options.is_empty() {
                let e = options[rng.random_range(0..options.len())];
                let max = data(e)["max_level"].as_i64().unwrap_or(1) as i32;
                put_enchantments(i, vec![(e, rng.random_range(1..=max))]);
            }
        }
        "enchant_with_levels" => {
            let list = select_enchantments(i, number(&m["levels"], ctx) as i32, &options(&m["options"]));
            put_enchantments(i, list);
        }
        "copy_components" => {
            let names = m["include"].as_array().into_iter().flatten().filter_map(Value::as_str);
            for c in names.filter_map(|n| id_of("data_component_type", n)) {
                ctx.data.iter().for_each(|b| crate::devices::copy_to_item(b, c, i));
            }
        }
        "copy_state" => {
            let names = m["properties"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let kept = names.filter_map(|n| Some((n.to_owned(), prop(ctx.block, n)?.into()))).collect();
            i.set_data(component::BLOCK_STATE, gourd_protocol::Nbt::Compound(kept));
        }
        // needs the world: `maps::explore` does the rest
        "exploration_map" => crate::maps::mark_explorer(i, m),
        "discard" => i.count = 0,
        "sequence" => each(&m["modifiers"]).filter(|m| holds(&m["condition"], ctx)).for_each(|m| change(m, ctx, i)),
        "filtered" => {
            let next = if crate::predicate::item(&m["item_filter"], i) { &m["on_pass"] } else { &m["on_fail"] };
            each(next).filter(|m| holds(&m["condition"], ctx)).for_each(|m| change(m, ctx, i));
        }
        "set_item" => i.id = m["item"].as_str().and_then(|n| id_of("item", n)).unwrap_or(i.id),
        "set_components" => {
            for (k, v) in m["components"].as_object().into_iter().flatten() {
                match (k.strip_prefix('!'), id_of("data_component_type", k.trim_start_matches('!'))) {
                    (Some(_), Some(id)) => {
                        i.clear_component(id);
                        i.components.removed.push(id);
                    }
                    (None, Some(id)) => i.set_data(id, Nbt::from_json(v)),
                    _ => {}
                }
            }
        }
        "set_custom_data" => {
            let tag = match &m["tag"] {
                Value::String(line) => crate::commands::args::Cursor { line, at: 0 }.compound().ok(),
                v => Some(Nbt::from_json(v)),
            };
            if let Some(tag) = tag {
                let mut data = i.data(component::CUSTOM_DATA).unwrap_or(Nbt::Compound(vec![]));
                crate::commands::nbt::merge(&mut data, &tag);
                i.set_data(component::CUSTOM_DATA, data);
            }
        }
        "set_name" => {
            if let Ok(t) = crate::commands::args::text_component(&m["name"]) {
                let own = m["target"] == "item_name";
                i.set_data(if own { component::ITEM_NAME } else { component::CUSTOM_NAME }, t.to_nbt());
            }
        }
        "set_lore" => {
            let new = m["lore"].as_array().into_iter().flatten().filter_map(|t| crate::commands::args::text_component(t).ok()).map(|t| t.to_nbt());
            let old = i.data(component::LORE).map_or(vec![], |l| l.as_list().to_vec());
            let all: Vec<Nbt> = match m["mode"].as_str() {
                Some("append") => old.into_iter().chain(new).collect(),
                Some("insert") => {
                    let at = (m["offset"].as_u64().unwrap_or(0) as usize).min(old.len());
                    old[..at].iter().cloned().chain(new).chain(old[at..].iter().cloned()).collect()
                }
                _ => new.collect(),
            };
            i.set_data(component::LORE, all.into());
        }
        "copy_name" => {
            let from =
                ctx.place.and_then(|p| if m["source"] == "this" { p.this } else { p.killer }.map(|b| crate::survival::display_name(p.s, b.id)));
            if let Some(name) = from {
                i.set_data(component::CUSTOM_NAME, name.to_nbt());
            }
        }
        _ => {}
    }
}

/// Wire form of the `potion_contents` component of a plain potion.
pub fn potion(id: u16) -> Packet {
    Packet::raw().bool(true).varint(id as i32).bool(false).varint(0).bool(false)
}
/// Result of smelting an item in a furnace.
pub fn smelted(id: u16) -> Option<u16> {
    let recipes = RECIPES.as_object()?.values();
    let mut found = recipes.filter(|r| r["type"] == "minecraft:smelting" && listed("item", &r["ingredient"], id));
    found.next().and_then(|r| id_of("item", r["result"]["id"].as_str()?))
}

fn data(e: u16) -> &'static Value {
    &ENCHANTMENTS[gourd_data::name_of("enchantment", e)]
}
fn supports(e: u16, item: u16) -> bool {
    listed("item", &data(e)["supported_items"], item)
}
/// Enchantment ids of a name, tag or list; everything when missing.
fn options(v: &Value) -> Vec<u16> {
    (0..gourd_data::registry("enchantment").len() as u16).filter(|e| listed("enchantment", v, *e)).collect()
}
fn put_enchantments(i: &mut ItemStack, list: Vec<(u16, i32)>) {
    if list.is_empty() {
        return;
    }
    if i.id == item::BOOK {
        i.id = item::ENCHANTED_BOOK;
    }
    if i.id == item::ENCHANTED_BOOK {
        i.set_component(component::STORED_ENCHANTMENTS, Packet::raw().list(list.iter(), |p, (e, l)| p.varint(*e as i32).varint(*l)));
    } else {
        set_enchantments(i, &list);
    }
}
/// Picks enchantments the way an enchanting table does for a number of levels.
pub fn select_enchantments(i: &ItemStack, levels: i32, options: &[u16]) -> Vec<(u16, i32)> {
    let mut rng = Dice;
    let ability = crate::stats::component(i, "enchantable")["value"].as_i64().unwrap_or(0) as i32;
    if ability <= 0 {
        return vec![];
    }
    let bonus = 1.0 + (rng.random::<f32>() + rng.random::<f32>() - 1.0) * 0.15;
    let mut power = levels + 1 + rng.random_range(0..ability / 4 + 1) + rng.random_range(0..ability / 4 + 1);
    power = ((power as f32 * bonus).round() as i32).max(1);
    // highest level of each enchantment whose cost range contains the power
    let mut pool: Vec<(u16, i32, i32)> = vec![];
    for &e in
        options.iter().filter(|e| i.id == item::BOOK || listed("item", data(**e).get("primary_items").unwrap_or(&data(**e)["supported_items"]), i.id))
    {
        let d = data(e);
        let level = (1..=d["max_level"].as_i64().unwrap_or(1) as i32).rev().find(|l| {
            let cost = |k: &str| d[k]["base"].as_i64().unwrap_or(0) as i32 + d[k]["per_level_above_first"].as_i64().unwrap_or(0) as i32 * (l - 1);
            (cost("min_cost")..=cost("max_cost")).contains(&power)
        });
        pool.extend(level.map(|l| (e, l, d["weight"].as_i64().unwrap_or(1) as i32)));
    }
    let mut out: Vec<(u16, i32)> = vec![];
    while !pool.is_empty() {
        let mut pick = rng.random_range(0..pool.iter().map(|p| p.2).sum::<i32>());
        let at = pool.iter().position(|p| {
            pick -= p.2;
            pick < 0
        });
        let (e, level, _) = pool[at.unwrap_or(0)];
        out.push((e, level));
        let excluded = |a: u16, b: u16| data(a)["exclusive_set"].is_string() && listed("enchantment", &data(a)["exclusive_set"], b);
        pool.retain(|p| p.0 != e && !excluded(e, p.0) && !excluded(p.0, e));
        if rng.random_range(0..50) > power {
            break;
        }
        power /= 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::state;

    fn names(v: &[ItemStack]) -> Vec<(&str, i32)> {
        v.iter().map(|i| (i.name(), i.count)).collect()
    }
    fn tool(id: u16, list: &[(u16, i32)]) -> ItemStack {
        let mut t = ItemStack::new(id, 1);
        set_enchantments(&mut t, list);
        t
    }
    #[test]
    fn blocks() {
        let ctx = Context { block: state::STONE, ..Default::default() };
        assert_eq!(names(&roll("blocks/stone", ctx)), [("cobblestone", 1)]);
        let silk = tool(item::DIAMOND_PICKAXE, &[(enchantment::SILK_TOUCH, 1)]);
        assert_eq!(names(&roll("blocks/stone", Context { tool: Some(&silk), ..ctx })), [("stone", 1)]);
        let fortune = tool(item::DIAMOND_PICKAXE, &[(enchantment::FORTUNE, 3)]);
        let diamonds = |t: &ItemStack| (0..400).map(|_| roll("blocks/diamond_ore", Context { tool: Some(t), ..ctx })[0].count).sum::<i32>();
        assert_eq!(diamonds(&tool(item::IRON_PICKAXE, &[])), 400);
        assert!((700..1100).contains(&diamonds(&fortune)), "about 2.2 each");
        let grown = gourd_data::with(state::WHEAT, "age", "7");
        let wheat = roll("blocks/wheat", Context { block: grown, ..Default::default() });
        assert_eq!(names(&wheat)[0], ("wheat", 1));
        assert_eq!(names(&roll("blocks/wheat", Context { block: state::WHEAT, ..Default::default() })), [("wheat_seeds", 1)]);
        let slab = gourd_data::with(state::STONE_SLAB, "type", "double");
        assert_eq!(names(&roll("blocks/stone_slab", Context { block: slab, ..Default::default() })), [("stone_slab", 2)]);
        let shears = ItemStack::new(item::SHEARS, 1);
        assert_eq!(names(&roll("blocks/oak_leaves", Context { tool: Some(&shears), block: state::OAK_LEAVES, ..ctx }))[0], ("oak_leaves", 1));
    }
    #[test]
    fn mobs() {
        let burnt = Context { on_fire: true, entity: Some(gourd_data::entity::COW), ..Default::default() };
        let all: Vec<_> = (0..50).flat_map(|_| roll("entities/cow", burnt)).collect();
        assert!(all.iter().any(|i| i.id == item::COOKED_BEEF) && all.iter().all(|i| i.id != item::BEEF));
        let rare = |by| {
            (0..3000).flat_map(|_| roll("entities/zombie", Context { killed_by_player: by, ..Default::default() })).any(|i| i.id == item::IRON_INGOT)
        };
        assert!(rare(true) && !rare(false));
    }
    /// A table that asks for billions neither takes for ever nor fills the memory.
    #[test]
    fn absurd_tables() {
        let stone = |rolls: i32, count: i32| {
            let count = serde_json::json!({"type": "set_count", "count": count, "add": true});
            serde_json::json!({"pools": [{"rolls": rolls, "entries": [{"type": "item", "name": "stone", "modifier": count}]}]})
        };
        assert_eq!(roll_inline(&stone(i32::MAX, 0), Context::default()).len(), MOST);
        assert!(roll_inline(&stone(1, i32::MAX), Context::default()).len() <= MOST);
        let inner = serde_json::json!({"type": "loot_table", "value": stone(i32::MAX, i32::MAX), "weight": i32::MAX});
        let outer = serde_json::json!({"pools": [{"rolls": i32::MAX, "entries": [inner, inner]}]});
        assert!(roll_inline(&outer, Context::default()).len() <= MOST);
    }
    /// Every table of the game can be rolled, and chests are rarely empty.
    #[test]
    fn everything_rolls() {
        for name in LOOT_TABLES.as_object().unwrap().keys() {
            for i in (0..5).flat_map(|_| roll(name, Context { luck: 1.0, killed_by_player: true, ..Default::default() })) {
                assert!(!i.is_empty() && i.count <= i.max_stack(), "{name}: {i:?}");
            }
        }
        assert!((0..20).map(|_| roll("chests/simple_dungeon", Context::default()).len()).sum::<usize>() > 100);
        let book = select_enchantments(&ItemStack::new(item::DIAMOND_SWORD, 1), 30, &options(&Value::Null));
        assert!(!book.is_empty() && book.iter().all(|(e, _)| supports(*e, item::DIAMOND_SWORD)));
    }
}
