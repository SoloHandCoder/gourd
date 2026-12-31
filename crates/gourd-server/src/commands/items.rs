//! Commands about items: `/item`, `/loot`, `/give`, `/clear`, `/enchant`, `/recipe`; and access to slots by vanilla's numbers.
use super::args::slots;
use super::{Commands, Ctx, Outcome, functions::full, item_name};
use crate::entity::{EntityId, Kind, Vec3};
use crate::inventory::OFFHAND;
use crate::loot::{self, Context};
use crate::player::Player;
use crate::progress::recipes;
use crate::server::Server;
use crate::survival;
use gourd_data::component;
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_world::{BlockPos, Dim};
use serde_json::Value as Json;

/// Where a slot number is in a player's inventory.
fn player_slot(p: &Player, slot: i32) -> Option<usize> {
    Some(match slot {
        0..9 => 36 + slot as usize,
        9..36 => slot as usize,
        98 => p.inventory.hand_slot(0),
        99 => OFFHAND,
        100..104 => 8 - (slot - 100) as usize,
        500..504 => slot as usize - 499,
        _ => return None,
    })
}
/// The same for the equipment of mobs.
fn gear_slot(slot: i32) -> Option<usize> {
    Some(match slot {
        98..=103 => slot as usize - 98,
        105 | 106 => slot as usize - 99,
        _ => return None,
    })
}
/// What an entity has in a slot; `None` if it has no such slot.
pub fn entity_slot(s: &Server, id: EntityId, slot: i32) -> Option<&ItemStack> {
    if let Some(p) = s.players.get(&id) {
        return match slot {
            499 => Some(&p.inventory.cursor),
            200..227 => p.ender_chest.get(slot as usize - 200),
            _ => p.inventory.slots.get(player_slot(p, slot)?),
        };
    }
    let e = s.entity(id)?;
    match &e.kind {
        Kind::Item(i) if slot == 0 => Some(&i.item),
        Kind::Mob(_) => e.body.equipment.get(gear_slot(slot)?),
        _ => None,
    }
}
/// False if there is no such slot, or nothing changed.
pub fn set_entity_slot(s: &mut Server, id: EntityId, slot: i32, item: ItemStack) -> bool {
    if entity_slot(s, id, slot).is_none_or(|old| *old == item) {
        return false;
    }
    if let Some(p) = s.players.get_mut(&id) {
        match slot {
            499 => p.inventory.cursor = item,
            200..227 => p.ender_chest[slot as usize - 200] = item,
            _ => {
                let Some(i) = player_slot(p, slot) else { return false };
                s.set_slot(id, i, item);
                return true;
            }
        }
        s.send_inventory(id);
        return true;
    }
    let Some(e) = s.entity_mut(id) else { return false };
    match &mut e.kind {
        Kind::Item(i) => {
            e.body.meta.set(gourd_data::metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&item));
            i.item = item;
        }
        _ => {
            let Some(i) = gear_slot(slot) else { return false };
            e.body.equipment[i] = item;
        }
    }
    true
}

/// Something with slots.
#[derive(Clone, Copy)]
enum Holder {
    Block(Dim, BlockPos),
    Entity(EntityId),
}
impl Holder {
    fn slots(self, s: &mut Server, wanted: &[i32]) -> Vec<i32> {
        let size = if let Holder::Block(dim, p) = self { crate::containers::slots(s, dim, p).len() as i32 } else { 0 };
        wanted
            .iter()
            .copied()
            .filter(|i| match self {
                Holder::Block(..) => (0..size).contains(i),
                Holder::Entity(id) => entity_slot(s, id, *i).is_some(),
            })
            .collect()
    }
    fn get(self, s: &mut Server, slot: i32) -> ItemStack {
        match self {
            Holder::Entity(id) => entity_slot(s, id, slot).cloned().unwrap_or(ItemStack::EMPTY),
            Holder::Block(dim, p) => match crate::containers::slots(s, dim, p).get(slot as usize) {
                Some(at) => crate::containers::item_at(s, dim, *at).clone(),
                None => ItemStack::EMPTY,
            },
        }
    }
    fn set(self, s: &mut Server, slot: i32, item: ItemStack) -> bool {
        match self {
            Holder::Entity(id) => set_entity_slot(s, id, slot, item),
            Holder::Block(dim, p) => {
                let Some(&at) = crate::containers::slots(s, dim, p).get(slot as usize) else { return false };
                let new = *crate::containers::item_at(s, dim, at) != item;
                if new {
                    crate::containers::set_item(s, dim, at, item);
                }
                new
            }
        }
    }
}
/// The holders behind `<name>Pos` or `<name>`; `side` is the part of a message key for blocks without slots.
fn holders(c: &mut Ctx, name: &str, side: &str) -> Result<Vec<Holder>, Text> {
    let pos = format!("{name}Pos");
    if !c.has(&pos) {
        return Ok(c.targets(name)?.into_iter().map(Holder::Entity).collect());
    }
    let (p, dim) = (c.loaded_pos(&pos)?, c.origin().dim);
    if crate::containers::slots(c.s, dim, p).is_empty() {
        return Err(tr!(&format!("commands.item.{side}.not_a_container"), p.0, p.1, p.2));
    }
    Ok(vec![Holder::Block(dim, p)])
}
/// Slot numbers of an argument, and its name.
fn wanted<'a>(c: &Ctx<'a>, name: &str, side: &str) -> Result<(Vec<i32>, &'a str), Text> {
    // TODO: slot sources written out as data
    let text = c.json(name).and_then(Json::as_str).ok_or_else(|| tr!(&format!("commands.item.{side}.no_such_slot.unnamed")))?;
    slots(text).map(|s| (s, text)).ok_or_else(|| tr!("slot.unknown", text))
}
/// How many items the slots have that fit, for `/execute if items`.
pub(super) fn count(c: &mut Ctx) -> Outcome {
    let (from, (slots, _)) = (if c.has("pos") { "" } else { "entities" }, wanted(c, "slots", "source")?);
    let all: Vec<Holder> = if from.is_empty() {
        vec![Holder::Block(c.origin().dim, c.loaded_pos("pos")?)]
    } else {
        c.found("entities").into_iter().map(Holder::Entity).collect()
    };
    let Some(f) = c.item_filter("item_predicate") else { return Ok(0) };
    let mut n = 0;
    for h in all {
        for i in h.slots(c.s, &slots) {
            let item = h.get(c.s, i);
            n += if f.matches(&item) { item.count } else { 0 };
        }
    }
    Ok(n)
}

/// What loot tables may know about where a command runs.
fn scene<'a>(c: &'a Ctx, pos: Vec3) -> Context<'a> {
    let o = c.origin();
    crate::predicate::scene(c.s, o.entity.and_then(|e| c.s.body(e)), o.dim, pos)
}
fn modify(c: &Ctx, name: &str, item: ItemStack) -> Result<ItemStack, Text> {
    let Some(m) = c.json(name) else { return Ok(item) };
    if let Some(n) = m.as_str().filter(|n| c.s.functions.json("modifiers", n).is_none()) {
        return Err(tr!("argument.resource_or_id.no_such_element", full(n), "minecraft:item_modifier"));
    }
    let mut new = loot::modified(m, scene(c, c.origin().pos), item);
    new.count = new.count.min(new.max_stack());
    Ok(new)
}

pub(super) fn register(c: &mut Commands) {
    let mut b = c.add("item", 2, "Changes items in blocks and entities");
    for to in ["block <targetPos:pos>", "entity <target:entities>"] {
        let to = format!("{to} <slots:slots>");
        b = b.on(&format!("modify {to} <modifier:modifier>"), |c| {
            let (slots, name) = wanted(c, "slots", "target")?;
            let (mut changed, mut any) = (vec![], false);
            for h in holders(c, "target", "target")? {
                let mut n = 0;
                for i in h.slots(c.s, &slots) {
                    any = true;
                    let old = h.get(c.s, i);
                    if old.is_empty() {
                        continue;
                    }
                    let new = modify(c, "modifier", old)?;
                    n += h.set(c.s, i, new) as i32;
                }
                changed.push((h, n));
            }
            if !any {
                return Err(tr!("commands.item.target.no_such_slot", name));
            }
            report(c, "modify", changed, None)
        });
        for how in ["fill", "override", "replace"] {
            b = b
                .on(&format!("{how} {to} with <item:item> [count:int(1..99)]"), move |c| {
                    let Some(item) = c.item("item") else { return Ok(0) };
                    let (count, max) = (c.int("count").unwrap_or(1), item.max_stack());
                    if count > max {
                        return Err(tr!("arguments.item.overstacked", item_name(item), max));
                    }
                    // "with air" is how one empties a slot
                    let item = if item.is_empty() { ItemStack::EMPTY } else { ItemStack { count, ..item.clone() } };
                    set(c, how, vec![item.clone()], Some(item))
                })
                .on(&format!("{how} {to} from block <sourcePos:pos> <sourceSlots:slots> [modifier:modifier]"), move |c| copy(c, how))
                .on(&format!("{how} {to} from entity <source:entities> <sourceSlots:slots> [modifier:modifier]"), move |c| copy(c, how));
        }
    }

    let mut b = c.add("loot", 2, "Makes items from loot tables");
    let targets = [
        "give <players:players>",
        "insert <targetPos:pos>",
        "replace block <targetPos:pos> <slot:slot>",
        "replace block <targetPos:pos> <slot:slot> <count:int(0..)>",
        "replace entity <entities:entities> <slot:slot>",
        "replace entity <entities:entities> <slot:slot> <count:int(0..)>",
        "spawn <spawnPos:vec3>",
    ];
    for to in targets {
        for tool in ["", " <hand:mainhand|offhand>", " <tool:item>"] {
            b = b
                .on(&format!("{to} fish <loot_table:loot_table(fishing)> <pos:pos>{tool}"), |c| {
                    let p = c.loaded_pos("pos")?;
                    let tool = tool_of(c)?;
                    let ctx = Context { tool: Some(&tool), ..scene(c, [p.0 as f64 + 0.5, p.1 as f64 + 0.5, p.2 as f64 + 0.5]) };
                    let items = rolled(c, ctx)?;
                    drop_all(c, items, None)
                })
                .on(&format!("{to} mine <pos:pos>{tool}"), |c| {
                    let (p, dim) = (c.loaded_pos("pos")?, c.origin().dim);
                    let (tool, st) = (tool_of(c)?, c.s.block(dim, p));
                    let table = gourd_data::block_of(st).loot;
                    if table.is_empty() {
                        let name = tr!(&format!("block.minecraft.{}", gourd_data::block_of(st).name));
                        return Err(tr!("commands.drop.no_loot_table.block", name));
                    }
                    let at = scene(c, [p.0 as f64 + 0.5, p.1 as f64 + 0.5, p.2 as f64 + 0.5]);
                    let mut items = loot::roll(table, Context { tool: Some(&tool), block: st, ..at });
                    items.iter_mut().for_each(|i| crate::containers::keep_contents(c.s, dim, p, i));
                    drop_all(c, items, Some(table))
                });
        }
        b = b
            .on(&format!("{to} loot <loot_table:loot_table>"), |c| {
                let items = rolled(c, scene(c, c.origin().pos))?;
                drop_all(c, items, None)
            })
            .on(&format!("{to} kill <target:entity>"), |c| {
                let (id, o) = (c.target("target")?, c.origin());
                let Some(b) = c.s.body(id) else { return Ok(0) };
                let table = if c.s.players.contains_key(&id) { "" } else { b.ty().loot };
                if table.is_empty() {
                    return Err(tr!("commands.drop.no_loot_table.entity", c.name(id)));
                }
                let killer = o.entity.and_then(|e| c.s.body(e));
                let look = c.s.mob(id).map(|m| (m.look.size, m.baby()));
                let mut ctx = crate::predicate::scene(c.s, Some(b), o.dim, o.pos);
                if let Some(p) = &mut ctx.place {
                    p.killer = killer;
                }
                let ctx = Context {
                    entity: Some(b.kind),
                    killer: killer.map(|k| k.kind),
                    killed_by_player: killer.is_some_and(|k| k.kind == gourd_data::entity::PLAYER),
                    on_fire: b.living.fire > 0,
                    size: look.map_or(0, |l| l.0),
                    baby: look.is_some_and(|l| l.1),
                    ..ctx
                };
                let items = loot::roll(table, ctx);
                drop_all(c, items, Some(table))
            });
    }

    c.add("give", 2, "Gives items to players").on("<targets:players> <item:item> [count:int(1..)]", |c| {
        let targets = c.targets("targets")?;
        let Some(item) = c.item("item") else { return Ok(0) };
        let (count, stack) = (c.int("count").unwrap_or(1), item.max_stack().max(1));
        if count > stack * 100 {
            return Err(tr!("commands.give.failed.toomanyitems", stack * 100, item_name(item)));
        }
        for &id in &targets {
            let mut left = if item.is_empty() { 0 } else { count };
            while left > 0 {
                let n = left.min(stack);
                c.s.give(id, ItemStack { count: n, ..item.clone() });
                left -= n;
            }
        }
        let (many, who) = c.who(&targets);
        c.done(tr!(&format!("commands.give.success.{many}"), count, item_name(item), who), targets.len())
    });
    c.add("clear", 2, "Removes items from inventories").on("[targets:players] [item:items] [maxCount:int(0..)]", clear);
    c.add("enchant", 2, "Enchants the item in hand").on("<targets:entities> <enchantment:enchantment> [level:int(0..)]", enchant);
    c.add("recipe", 2, "Unlocks recipes")
        .on("give <targets:players> <all:=*>", |c| recipe(c, true))
        .on("give <targets:players> <recipe:id@recipes>", |c| recipe(c, true))
        .on("take <targets:players> <all:=*>", |c| recipe(c, false))
        .on("take <targets:players> <recipe:id@recipes>", |c| recipe(c, false));
}

fn copy(c: &mut Ctx, how: &str) -> Outcome {
    let (slots, name) = wanted(c, "sourceSlots", "source")?;
    let mut items = vec![];
    for h in holders(c, "source", "source")? {
        for i in h.slots(c.s, &slots) {
            let item = h.get(c.s, i);
            items.push(if item.is_empty() { item } else { modify(c, "modifier", item)? });
        }
    }
    if items.is_empty() && how != "override" {
        return Err(tr!("commands.item.source.no_such_slot", name));
    }
    set(c, how, items, None)
}
/// Puts items into the target slots: `replace` as long as there are any, `override` empties the other slots, `fill` starts
/// over with the first item.
fn set(c: &mut Ctx, how: &str, items: Vec<ItemStack>, known: Option<ItemStack>) -> Outcome {
    let (slots, name) = wanted(c, "slots", "target")?;
    let (mut changed, mut any) = (vec![], false);
    for h in holders(c, "target", "target")? {
        let mut n = 0;
        for (k, i) in h.slots(c.s, &slots).into_iter().enumerate() {
            any = true;
            let item = match how {
                "fill" => items.get(k % items.len().max(1)).cloned(),
                "override" => Some(items.get(k).cloned().unwrap_or(ItemStack::EMPTY)),
                _ => items.get(k).cloned(),
            };
            n += item.is_some_and(|item| h.set(c.s, i, item)) as i32;
        }
        changed.push((h, n));
    }
    if !any {
        return Err(tr!("commands.item.target.no_such_slot", name));
    }
    report(c, "replace", changed, known)
}
fn report(c: &mut Ctx, what: &str, mut changed: Vec<(Holder, i32)>, known: Option<ItemStack>) -> Outcome {
    let known = known.map(|i| item_name(&i));
    changed.retain(|h| h.1 > 0);
    let n: i32 = changed.iter().map(|h| h.1).sum();
    if n == 0 {
        return Err(match known {
            Some(i) => tr!("commands.item.target.failed.known_item", i),
            None => tr!("commands.item.target.failed"),
        });
    }
    let suffix = if known.is_some() { ".known_item" } else { "" };
    let (key, mut with): (String, Vec<Text>) = match changed[..] {
        [(Holder::Block(_, p), _)] => (format!("block.{what}.success"), vec![n.into(), p.0.into(), p.1.into(), p.2.into()]),
        [(Holder::Entity(id), _)] => (format!("entity.{what}.success.single"), vec![n.into(), c.name(id)]),
        _ => (format!("entity.{what}.success.multiple"), vec![changed.len().into()]),
    };
    with.extend(known);
    c.done(Text::translate(&format!("commands.item.{key}{suffix}"), with), n)
}

/// The tool of `/loot fish` and `/loot mine`.
fn tool_of(c: &Ctx) -> Result<ItemStack, Text> {
    let Some(hand) = c.word("hand") else { return Ok(c.item("tool").cloned().unwrap_or(ItemStack::EMPTY)) };
    let id = c.entity()?;
    let slot = if hand == "mainhand" { 98 } else { 99 };
    entity_slot(c.s, id, slot).cloned().ok_or_else(|| tr!("commands.drop.no_held_items", c.name(id)))
}
fn rolled(c: &Ctx, ctx: Context) -> Result<Vec<ItemStack>, Text> {
    let Some(table) = c.json("loot_table") else { return Ok(vec![]) };
    if let Some(name) = table.as_str().filter(|t| !loot::exists(c.s, t)) {
        return Err(tr!("argument.resource_or_id.no_such_element", full(name), "minecraft:loot_table"));
    }
    Ok(loot::roll_inline(table, ctx))
}
fn recipe(c: &mut Ctx, give: bool) -> Outcome {
    let targets = c.targets("targets")?;
    let all = gourd_data::RECIPES.as_object();
    let names: Vec<&str> = if c.has("all") {
        all.into_iter().flat_map(|r| r.keys()).map(String::as_str).collect()
    } else {
        let name = c.str("recipe");
        all.and_then(|r| r.get_key_value(name))
            .map(|r| vec![r.0.as_str()])
            .ok_or_else(|| tr!("argument.resource.not_found", full(name), "minecraft:recipe"))?
    };
    let (word, change): (_, fn(&mut crate::Server, EntityId, Vec<&str>) -> usize) =
        if give { ("give", |s, id, n| recipes::unlock(s, id, n)) } else { ("take", |s, id, n| recipes::lock(s, id, n)) };
    let changed: usize = targets.iter().map(|id| change(c.s, *id, names.clone())).sum();
    if changed == 0 {
        return Err(tr!(&format!("commands.recipe.{word}.failed")));
    }
    let (many, who) = c.who(&targets);
    c.done(tr!(&format!("commands.recipe.{word}.success.{many}"), names.len(), who), changed)
}

/// Puts rolled items where the command wants them.
fn drop_all(c: &mut Ctx, mut items: Vec<ItemStack>, table: Option<&str>) -> Outcome {
    let (mut used, dim, here) = (vec![], c.origin().dim, crate::entity::block_pos(c.origin().pos));
    crate::maps::explore(c.s, dim, here, &mut items);
    if c.has("players") {
        let players = c.targets("players")?;
        for i in items {
            for &p in &players {
                c.s.give(p, i.clone());
            }
            used.push(i);
        }
    } else if let Some(pos) = c.vec3("spawnPos") {
        for i in items {
            c.s.drop_item(dim, pos, [0.0, 0.2, 0.0], i.clone(), 10);
            used.push(i);
        }
    } else if c.has("slot") {
        let first = c.int("slot").unwrap_or(0);
        let all = if c.has("entities") { c.targets("entities")?.into_iter().map(Holder::Entity).collect() } else { holders(c, "target", "target")? };
        let count = c.int("count").unwrap_or(items.len() as i32);
        for h in all {
            if h.slots(c.s, &[first]).is_empty() && matches!(h, Holder::Block(..)) {
                return Err(tr!("commands.item.target.no_such_slot", first));
            }
            for (k, slot) in (first..first.saturating_add(count.min(1000))).enumerate() {
                let item = items.get(k).cloned().unwrap_or(ItemStack::EMPTY);
                if h.set(c.s, slot, item.clone()) {
                    used.push(item);
                }
            }
        }
    } else {
        for h in holders(c, "target", "target")? {
            for i in &items {
                let mut left = i.clone();
                for slot in h.slots(c.s, &(0..200).collect::<Vec<_>>()) {
                    let mut there = h.get(c.s, slot);
                    if there.is_empty() {
                        h.set(c.s, slot, std::mem::replace(&mut left, ItemStack::EMPTY));
                    } else if there.stacks_with(&left) && there.count < there.max_stack() {
                        there.count += left.take(there.max_stack() - there.count).count;
                        h.set(c.s, slot, there);
                    }
                    if left.is_empty() {
                        break;
                    }
                }
                if left.count < i.count {
                    used.push(i.clone());
                }
            }
        }
    }
    let table = table.map(full);
    let (key, mut with): (_, Vec<Text>) = match &used[..] {
        [one] => ("single", vec![one.count.into(), item_name(one)]),
        _ => ("multiple", vec![used.len().into()]),
    };
    let suffix = if table.is_some() { "_with_table" } else { "" };
    with.extend(table.map(Text::from));
    c.tell(Text::translate(&format!("commands.drop.success.{key}{suffix}"), with), used.len())
}

fn clear(c: &mut Ctx) -> Outcome {
    let targets = c.targets("targets")?;
    let (filter, max) = (c.item_filter("item"), c.int("maxCount").unwrap_or(i32::MAX));
    let (mut total, mut found) = (0, vec![]);
    for &id in &targets {
        let Some(p) = c.s.players.get_mut(&id) else { continue };
        let mut left = if max == 0 { i32::MAX } else { max };
        let inv = &mut p.inventory;
        let before = total;
        for stack in inv.slots.iter_mut().chain([&mut inv.cursor]) {
            if stack.is_empty() || filter.is_some_and(|f| !f.matches(stack)) {
                continue;
            }
            // a maximum of 0 only counts
            let n = if max == 0 { stack.count } else { stack.take(left).count };
            left -= n;
            total += n;
        }
        if total > before {
            found.push(id);
            if max != 0 {
                c.s.send_inventory(id);
            }
        }
    }
    let (many, who) = c.who(if total == 0 { &targets } else { &found });
    match (total, max) {
        (0, _) => Err(tr!(&format!("clear.failed.{many}"), who)),
        (n, 0) => c.done(tr!(&format!("commands.clear.test.{many}"), n, who), n),
        (n, _) => c.done(tr!(&format!("commands.clear.success.{many}"), n, who), n),
    }
}

fn enchant(c: &mut Ctx) -> Outcome {
    let (targets, enchantment, level) = (c.targets("targets")?, c.id("enchantment").unwrap_or(0), c.int("level").unwrap_or(1));
    let name = gourd_data::name_of("enchantment", enchantment);
    let of = |id: u16| &gourd_data::ENCHANTMENTS[gourd_data::name_of("enchantment", id)];
    let info = of(enchantment);
    let max = info["max_level"].as_i64().unwrap_or(1) as i32;
    if level > max {
        return Err(tr!("commands.enchant.failed.level", level, max));
    }
    let lists = |v: &Json, registry: &str, id: u16| {
        let one = |t: &str| {
            if t.starts_with('#') { gourd_data::in_tag(registry, t, id) } else { gourd_data::strip_ns(t) == gourd_data::name_of(registry, id) }
        };
        v.as_str().is_some_and(one) || v.as_array().into_iter().flatten().any(|t| t.as_str().is_some_and(one))
    };
    let excludes = |a: u16, b: u16| lists(&of(a)["exclusive_set"], "enchantment", b);
    let mut done = vec![];
    for &id in &targets {
        let alone = targets.len() == 1;
        if !survival::is_living(c.s, id) {
            if alone {
                return Err(tr!("commands.enchant.failed.entity", c.name(id)));
            }
            continue;
        }
        let mut item = entity_slot(c.s, id, 98).cloned().unwrap_or(ItemStack::EMPTY);
        if item.is_empty() {
            if alone {
                return Err(tr!("commands.enchant.failed.itemless", c.name(id)));
            }
            continue;
        }
        let mut all: Vec<(u16, i32)> = crate::stats::enchantments(&item);
        if !lists(&info["supported_items"], "item", item.id) || all.iter().any(|e| excludes(enchantment, e.0) || excludes(e.0, enchantment)) {
            if alone {
                return Err(tr!("commands.enchant.failed.incompatible", item_name(&item)));
            }
            continue;
        }
        match all.iter_mut().find(|e| e.0 == enchantment) {
            Some(e) => e.1 = e.1.max(level),
            None => all.push((enchantment, level)),
        }
        all.retain(|e| e.1 > 0);
        item.set_component(component::ENCHANTMENTS, Packet::raw().list(all.into_iter(), |p, (e, l)| p.varint(e as i32).varint(l)));
        set_entity_slot(c.s, id, 98, item);
        done.push(id);
    }
    if done.is_empty() {
        return Err(tr!("commands.enchant.failed"));
    }
    let (many, who) = c.who(&done);
    let mut shown = tr!(&format!("enchantment.minecraft.{name}"));
    if max > 1 {
        shown = shown.append(" ".into()).append(tr!(&format!("enchantment.level.{level}")));
    }
    c.done(tr!(&format!("commands.enchant.success.{many}"), shown, who), done.len())
}
