//! Mobs that take things: piglins barter, allays fetch, sulfur cubes swallow.
//!
//! What they carry is in `Inventory` of their NBT, as vanilla saves it; what they hold is their equipment.
use super::{acts, spawn_with};
use crate::components::ItemExt;
use crate::entity::{Body, EntityId, Kind, Vec3, distance};
use crate::player::GameMode;
use crate::progress::{Facts, trigger};
use crate::server::Server;
use crate::stats::component;
use gourd_data::{component as comp, entity as e, id_of, in_tag, item, metadata as md, sound};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{BlockPos, Dim};
use rand::random_range;

/// Ticks a piglin looks at gold.
const ADMIRE: i32 = 119;
/// How far allays look for items.
const FETCH: f64 = 32.0;
/// Fuse and power of a sulfur cube with explosives in it.
const FUSE: i32 = 120;
const POWER: f32 = 3.0;

fn bag(b: &Body) -> Vec<ItemStack> {
    b.nbt.get("Inventory").map_or(&[][..], Nbt::as_list).iter().map(ItemStack::from_nbt).filter(|i| !i.is_empty()).collect()
}
fn set_bag(b: &mut Body, items: &[ItemStack]) {
    b.nbt.set("Inventory", items.iter().map(ItemStack::to_nbt).collect::<Vec<Nbt>>());
}
/// Puts a stack to others, up to `slots` of them. Returns what doesn't fit.
fn pack(items: &mut Vec<ItemStack>, mut new: ItemStack, slots: usize) -> ItemStack {
    for have in items.iter_mut() {
        if new.is_empty() || !have.stacks_with(&new) {
            continue;
        }
        have.count += new.take((have.max_stack() - have.count).max(0)).count;
    }
    if !new.is_empty() && items.len() < slots {
        items.push(std::mem::replace(&mut new, ItemStack::EMPTY));
    }
    new
}
/// It gives this back when it dies, unharmed.
fn keep_safe(b: &mut Body, slot: &str) {
    let mut chances = b.nbt.get("drop_chances").cloned().unwrap_or(Nbt::Compound(vec![]));
    chances.set(slot, 2.0f32);
    b.nbt.set("drop_chances", chances);
}
fn memory(b: &Body, key: &str) -> Option<Nbt> {
    b.nbt.get("Brain")?.get("memories")?.get(key)?.get("value").cloned()
}
fn remember(b: &mut Body, key: &str, value: Option<Nbt>) {
    let mut brain = b.nbt.get("Brain").cloned().unwrap_or(Nbt::Compound(vec![]));
    let mut all = brain.get("memories").cloned().unwrap_or(Nbt::Compound(vec![]));
    match value {
        Some(v) => all.set(key, compound! { "value" => v }),
        None => _ = all.remove(key),
    }
    brain.set("memories", all);
    b.nbt.set("Brain", brain);
}
/// Throws an item from the mob to a place.
fn toss(s: &mut Server, id: EntityId, item: ItemStack, to: Vec3) {
    let Some(b) = s.body(id) else { return };
    let (dim, from) = (b.dim, [b.pos[0], b.eye()[1] - 0.3, b.pos[2]]);
    let d = distance(from, to).max(0.01);
    let vel = std::array::from_fn(|i| (to[i] - from[i]) / d * 0.3);
    let thrown = s.drop_item(dim, from, vel, item, 10);
    if let Some(Kind::Item(i)) = thrown.and_then(|t| s.entity_mut(t)).map(|x| &mut x.kind) {
        i.thrower = Some(id);
    }
}
/// What it carries and gives back.
pub fn carried(b: &Body) -> Vec<ItemStack> {
    if matches!(b.kind, e::ALLAY | e::PIGLIN) { bag(b) } else { vec![] }
}
/// Takes that away.
pub fn unload(b: &mut Body) -> Vec<ItemStack> {
    let all = carried(b);
    if !all.is_empty() {
        b.nbt.remove("Inventory");
    }
    all
}
/// Lets go of everything it carries.
pub fn spill(s: &mut Server, id: EntityId) {
    let Some(b) = s.body_mut(id) else { return };
    let (dim, pos, items) = (b.dim, b.pos, unload(b));
    items.into_iter().for_each(|i| _ = s.drop_item(dim, pos, [0.0, 0.1, 0.0], i, 10));
}

/// A player clicks with something in hand. `Some(true)`: one of it was taken. `None` if this is about something else.
pub fn offer(s: &mut Server, id: EntityId, player: EntityId, hand: i32, held: &ItemStack) -> Option<bool> {
    let x = s.entity_mut(id)?;
    let (kind, dim, pos) = (x.body.kind, x.body.dim, x.body.pos);
    let (b, Kind::Mob(m)) = (&mut x.body, &mut x.kind) else { return None };
    let one = ItemStack { count: 1, ..held.clone() };
    match kind {
        e::PIGLIN if held.id == item::GOLD_INGOT && !m.baby() && m.ai.busy == 0 && m.ai.rest == 0 && b.equipment[1].is_empty() => {
            admire(s, id, one);
            Some(true)
        }
        e::ALLAY if held.id == item::AMETHYST_SHARD && dances(b) && b.nbt.i64("DuplicationCooldown").unwrap_or(0) == 0 => {
            rest_from_duplicating(b);
            spawn_with(s, dim, pos, e::ALLAY, |b, m| {
                m.persistent = true;
                rest_from_duplicating(b);
            });
            acts::event(s, id, 18);
            acts::cry(s, id, sound::BLOCK_AMETHYST_BLOCK_CHIME, 2.0);
            Some(true)
        }
        e::ALLAY if b.equipment[0].is_empty() && !held.is_empty() => {
            b.equipment[0] = one;
            keep_safe(b, "mainhand");
            let uuid = s.players.get(&player).map(|p| p.profile.uuid)?;
            remember(s.body_mut(id)?, "minecraft:liked_player", Some(super::save::from_uuid(uuid)));
            acts::cry(s, id, sound::ENTITY_ALLAY_ITEM_GIVEN, 2.0);
            Some(true)
        }
        e::ALLAY if held.is_empty() && hand == 0 && !b.equipment[0].is_empty() => {
            let back = std::mem::take(&mut b.equipment[0]);
            remember(b, "minecraft:liked_player", None);
            m.ai.errand = None;
            spill(s, id);
            acts::cry(s, id, sound::ENTITY_ALLAY_ITEM_TAKEN, 2.0);
            s.give(player, back);
            Some(false)
        }
        e::SULFUR_CUBE if m.baby() || m.look.size < 2 || m.ai.busy > 0 => None,
        e::SULFUR_CUBE if matches!(held.id, item::FLINT_AND_STEEL | item::FIRE_CHARGE) && explosive(&b.gear[0]) => {
            if !prime(s, id) {
                return None;
            }
            s.sound(dim, pos, sound::ITEM_FLINTANDSTEEL_USE, 5, 1.0, 1.0, None);
            if held.id == item::FLINT_AND_STEEL {
                s.wear_equipment(player, hand as usize & 1, 1);
            }
            Some(held.id == item::FIRE_CHARGE)
        }
        e::SULFUR_CUBE if in_tag("item", "sulfur_cube_swallowable", held.id) && b.gear[0].id != held.id => {
            let old = std::mem::take(&mut b.gear[0]);
            swallow(s, id, one);
            s.drop_item(dim, [pos[0], pos[1] + 1.0, pos[2]], [0.0, 0.1, 0.0], old, 10);
            Some(true)
        }
        _ => None,
    }
}

// ---- sulfur cubes

fn explosive(i: &ItemStack) -> bool {
    !i.is_empty() && in_tag("item", "sulfur_cube_archetype/explosive", i.id)
}
fn swallow(s: &mut Server, id: EntityId, one: ItemStack) {
    if let Some(x) = s.entity_mut(id) {
        x.body.gear[0] = one;
        x.body.vel = [0.0; 3];
        if let Some(m) = x.mob_mut() {
            (m.persistent, m.target) = (true, None);
        }
    }
    acts::cry(s, id, sound::ENTITY_SULFUR_CUBE_ABSORB, 1.0);
}
/// Lights the fuse of a cube with explosives in it.
fn prime(s: &mut Server, id: EntityId) -> bool {
    if !s.rules.tnt_explodes {
        return false;
    }
    let Some(x) = s.entity_mut(id) else { return false };
    x.body.nbt.set("fuse", FUSE);
    x.body.meta.set(md::SULFUR_CUBE_MAX_FUSE, |p| p.varint(FUSE));
    if let Some(m) = x.mob_mut() {
        m.ai.busy = FUSE;
    }
    acts::cry(s, id, sound::ENTITY_TNT_PRIMED, 1.0);
    true
}

// ---- piglins

fn admire(s: &mut Server, id: EntityId, one: ItemStack) {
    let Some(x) = s.entity_mut(id) else { return };
    x.body.equipment[1] = one;
    keep_safe(&mut x.body, "offhand");
    if let Some(m) = x.mob_mut() {
        (m.ai.busy, m.target, m.persistent) = (ADMIRE, None, true);
    }
    acts::cry(s, id, sound::ENTITY_PIGLIN_ADMIRING_ITEM, 1.0);
}
/// A piglin has seen enough, or was hurt: then there is nothing in return.
fn admired(s: &mut Server, id: EntityId, fair: bool) {
    let Some(x) = s.entity_mut(id) else { return };
    let (b, Kind::Mob(m)) = (&mut x.body, &mut x.kind) else { return };
    let (gold, pos, dim) = (std::mem::take(&mut b.equipment[1]), b.pos, b.dim);
    m.ai.busy = 0;
    if gold.id != item::GOLD_INGOT || m.baby() {
        let mut items = bag(b);
        let rest = pack(&mut items, gold, 8);
        set_bag(b, &items);
        s.drop_item(dim, pos, [0.0, 0.1, 0.0], rest, 10);
        return;
    }
    if !fair {
        return;
    }
    let near = s.players.values().filter(|p| p.body.dim == dim && !p.dead && p.gamemode != GameMode::Spectator).map(|p| p.body.pos);
    let near = near.filter(|p| distance(*p, pos) < 16.0).min_by(|a, b| distance(*a, pos).total_cmp(&distance(*b, pos)));
    let to = near.unwrap_or_else(|| [pos[0] + random_range(-4.0..4.0), pos[1], pos[2] + random_range(-4.0..4.0)]);
    let place = |s| crate::loot::Place { s, this: s.body(id), killer: None, dim, pos };
    let given =
        crate::loot::roll("gameplay/piglin_bartering", crate::loot::Context { place: Some(place(s)), entity: Some(e::PIGLIN), ..Default::default() });
    given.into_iter().for_each(|i| toss(s, id, i, to));
}
/// Whoever is hurt stops looking at its gold.
pub fn disturbed(s: &mut Server, id: EntityId, by_player: bool) {
    let Some(x) = s.entity_mut(id).filter(|x| x.body.kind == e::PIGLIN) else { return };
    let holds = !x.body.equipment[1].is_empty();
    if let Some(m) = x.mob_mut().filter(|_| by_player) {
        m.ai.rest = 400;
    }
    if holds {
        admired(s, id, false);
    }
}
/// What a mob was busy with is over.
pub fn done(s: &mut Server, id: EntityId) {
    match s.body(id).map(|b| (b.kind, b.dim, b.pos)) {
        Some((e::PIGLIN, ..)) => admired(s, id, true),
        Some((e::SULFUR_CUBE, dim, pos)) => {
            // the block inside goes up with it
            if let Some(b) = s.body_mut(id) {
                b.gear[0] = ItemStack::EMPTY;
            }
            if s.rules.tnt_explodes {
                crate::combat::explode(s, dim, [pos[0], pos[1] + 0.06, pos[2]], POWER, false, Some(id));
            }
            crate::devices::leash::untie_if_tied(s, id);
            if let Some(x) = s.entity_mut(id) {
                x.removed = true;
            }
        }
        _ => {}
    }
}

// ---- allays

fn dances(b: &Body) -> bool {
    b.meta.get(md::ALLAY_DATA_DANCING).and_then(|mut r| r.u8().ok()) == Some(1)
}
fn rest_from_duplicating(b: &mut Body) {
    b.nbt.set("DuplicationCooldown", 6000i64);
    b.meta.set(md::ALLAY_DATA_CAN_DUPLICATE, |p| p.bool(false));
}
/// A note block played: allays with something to give come here for half a minute.
pub fn hear(s: &mut Server, dim: Dim, at: BlockPos) {
    let place = Nbt::IntArray(vec![at.0, at.1, at.2]);
    let center = [at.0 as f64 + 0.5, at.1 as f64 + 0.5, at.2 as f64 + 0.5];
    for x in s.world_mut(dim).entities.values_mut().filter(|x| x.body.kind == e::ALLAY && distance(x.body.pos, center) <= 16.0) {
        let liked = memory(&x.body, "minecraft:liked_noteblock").and_then(|v| v.get("pos").cloned());
        if liked.is_none_or(|l| l == place) {
            let value = compound! { "dimension" => format!("minecraft:{}", dim.name()), "pos" => place.clone() };
            remember(&mut x.body, "minecraft:liked_noteblock", Some(value));
            remember(&mut x.body, "minecraft:liked_noteblock_cooldown_ticks", Some(600.into()));
        }
    }
}
/// Every 10 ticks: looks for items like its own and brings them to its note block or player.
fn allay(s: &mut Server, id: EntityId) {
    dance(s, id);
    let Some(x) = s.entity(id) else { return };
    let (b, Some(m)) = (&x.body, x.mob()) else { return };
    let (dim, pos, held, items, resting) = (b.dim, b.pos, b.equipment[0].clone(), bag(b), m.ai.rest > 0);
    // where to
    let mut block = memory(b, "minecraft:liked_noteblock").and_then(|v| match v.get("pos") {
        Some(Nbt::IntArray(p)) if p.len() == 3 && v.str("dimension") == Some(&format!("minecraft:{}", dim.name())) => Some((p[0], p[1], p[2])),
        _ => None,
    });
    if block.is_some() {
        let left = memory(b, "minecraft:liked_noteblock_cooldown_ticks").and_then(|v| v.as_i64()).unwrap_or(0) - 10;
        block = block.filter(|p| left > 0 && gourd_data::block_of(s.block(dim, *p)).name == "note_block");
        let Some(b) = s.body_mut(id) else { return };
        remember(b, "minecraft:liked_noteblock_cooldown_ticks", block.map(|_| (left as i32).into()));
        if block.is_none() {
            remember(b, "minecraft:liked_noteblock", None);
        }
    }
    let liked = s.body(id).and_then(|b| memory(b, "minecraft:liked_player")).and_then(|v| super::save::uuid(&v));
    let friend = s.players.values().find(|p| Some(p.profile.uuid) == liked && !p.dead && p.gamemode != GameMode::Spectator);
    let friend = friend.filter(|p| p.body.dim == dim && distance(p.body.pos, pos) < 64.0).map(|p| (p.body.id, p.body.pos));
    let to = block.map(|p| [p.0 as f64 + 0.5, p.1 as f64 + 1.5, p.2 as f64 + 0.5]).or(friend.map(|f| f.1));

    let same = |i: &ItemStack| i.id == held.id && i.data(comp::POTION_CONTENTS) == held.data(comp::POTION_CONTENTS);
    let fits = |i: &ItemStack| items.first().is_none_or(|h| h.stacks_with(i) && h.count < h.max_stack());
    let mut errand = None;
    if !held.is_empty() && !resting && s.rules.mob_griefing {
        let lying = s.world(dim).entities.values().filter_map(|x| match &x.kind {
            Kind::Item(i) if !x.removed && i.delay == 0 && same(&i.item) && fits(&i.item) => Some((x.body.id, x.body.pos)),
            _ => None,
        });
        let wanted = lying.filter(|i| distance(i.1, pos) < FETCH).min_by(|a, b| distance(a.1, pos).total_cmp(&distance(b.1, pos)));
        if let Some((what, at)) = wanted {
            errand = Some(at);
            if distance(at, pos) < 1.8 {
                take(s, dim, what, id);
            }
        }
    }
    if errand.is_none()
        && let Some(to) = to
    {
        let d = distance(to, pos);
        if d < 3.0 && !items.is_empty() {
            hand_over(s, id, to, block, friend.map(|f| f.0));
        }
        errand = (!items.is_empty() && d >= 3.0 || d > 16.0).then_some(to);
    }
    if let Some(m) = s.mob_mut(id) {
        m.ai.errand = errand;
    }
}
fn hand_over(s: &mut Server, id: EntityId, to: Vec3, block: Option<BlockPos>, friend: Option<EntityId>) {
    let Some(x) = s.entity_mut(id) else { return };
    let mut items = bag(&x.body);
    let Some(one) = items.first_mut().map(|i| i.take(1)) else { return };
    items.retain(|i| !i.is_empty());
    set_bag(&mut x.body, &items);
    if let Some(m) = x.mob_mut() {
        m.ai.rest = 60;
    }
    toss(s, id, one.clone(), [to[0], to[1] + 1.0, to[2]]);
    if let Some(friend) = friend {
        let at = block.unwrap_or_else(|| crate::entity::block_pos([to[0], to[1] - 1.0, to[2]]));
        trigger(
            s,
            friend,
            "allay_drop_item_on_block",
            Facts { item: Some(&one), pos: Some(at), block: s.block(block_dim(s, id), at), ..Default::default() },
        );
    }
    if random_range(0..7) == 0 {
        acts::cry(s, id, sound::ENTITY_ALLAY_ITEM_THROWN, 1.0);
    }
}
fn block_dim(s: &Server, id: EntityId) -> Dim {
    s.body(id).map_or(Dim::Overworld, |b| b.dim)
}
/// Allays dance while a jukebox near them plays.
fn dance(s: &mut Server, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    let (dim, p) = (b.dim, b.block_pos());
    let w = s.world(dim);
    let around = (-1..=1).flat_map(|x| (-1..=1).map(move |z| ((p.0 >> 4) + x, (p.2 >> 4) + z)));
    let playing = around.filter_map(|c| w.chunks.get(&c)).flat_map(|c| &c.block_entities).any(|(at, b)| {
        let d = [at.0 - p.0, at.1 - p.1, at.2 - p.2].map(|c| c as f64);
        distance(d, [0.0; 3]) <= 10.0 && gourd_data::block_of(w.get(*at)).name == "jukebox" && crate::devices::jukebox::playing(b)
    });
    let Some(b) = s.body_mut(id) else { return };
    if playing != dances(b) {
        b.meta.set(md::ALLAY_DATA_DANCING, |p| p.bool(playing));
    }
    if let Some(left) = b.nbt.i64("DuplicationCooldown").filter(|l| *l > 0) {
        let left = (left - 10).max(0);
        b.nbt.set("DuplicationCooldown", left);
        b.meta.set(md::ALLAY_DATA_CAN_DUPLICATE, |p| p.bool(left == 0));
    }
}

// ---- everybody

/// Does this mob want to pick such an item up?
fn wants(b: &Body, m: &super::Mob, i: &ItemStack) -> bool {
    match b.kind {
        e::PIGLIN => {
            let ignored = m.baby() && in_tag("item", "ignored_by_piglin_babies", i.id);
            m.ai.busy == 0 && m.ai.rest == 0 && b.equipment[1].is_empty() && !ignored && in_tag("item", "piglin_loved", i.id)
        }
        e::SULFUR_CUBE => !m.baby() && m.look.size > 1 && m.ai.rest == 0 && b.gear[0].is_empty() && in_tag("item", "sulfur_cube_swallowable", i.id),
        _ => false,
    }
}
/// Picks up what it can of an item on the ground.
fn take(s: &mut Server, dim: Dim, what: EntityId, by: EntityId) {
    let Some(x) = s.world(dim).entities.get(&what).filter(|x| !x.removed) else { return };
    let Kind::Item(it) = &x.kind else { return };
    let (mut rest, thrower) = (it.item.clone(), it.thrower);
    let whole = rest.clone();
    let kind = s.body(by).map_or(0, |b| b.kind);
    match kind {
        e::ALLAY => {
            let Some(b) = s.body_mut(by) else { return };
            let mut items = bag(b);
            rest = pack(&mut items, rest, 1);
            set_bag(b, &items);
        }
        // nuggets all at once, other gold one by one
        e::PIGLIN => {
            let n = if rest.id == item::GOLD_NUGGET { rest.count } else { 1 };
            let one = rest.take(n);
            admire(s, by, one);
        }
        _ => {
            let one = rest.take(1);
            swallow(s, by, one);
        }
    }
    if rest.count == whole.count {
        return;
    }
    crate::items::taken_by(s, dim, what, by, rest);
    if let Some(from) = thrower.filter(|t| s.players.contains_key(t)) {
        trigger(s, from, "thrown_item_picked_up_by_entity", Facts { item: Some(&whole), entity: Some(by), ..Default::default() });
    }
}

/// Every 10 ticks they look around.
pub fn tick(s: &mut Server) {
    if !s.tick.is_multiple_of(10) {
        return;
    }
    for i in 0..s.worlds.len() {
        let w = &s.worlds[i];
        let dim = w.dim;
        let takers = w.entities.values().filter(|x| matches!(x.body.kind, e::PIGLIN | e::SULFUR_CUBE | e::ALLAY));
        let takers = takers.filter(|x| !x.removed && w.near.contains(x.body.chunk()) && x.mob().is_some_and(super::Mob::alive));
        let takers: Vec<(EntityId, u16)> = takers.map(|x| (x.body.id, x.body.kind)).collect();
        for (id, kind) in takers {
            if kind == e::ALLAY {
                allay(s, id);
                continue;
            }
            let Some(x) = s.entity_mut(id) else { continue };
            let (b, Kind::Mob(m)) = (&mut x.body, &mut x.kind) else { continue };
            // saved in the middle of it
            if m.ai.busy == 0 {
                if kind == e::PIGLIN && !b.equipment[1].is_empty() && in_tag("item", "piglin_loved", b.equipment[1].id) {
                    m.ai.busy = 20;
                } else if kind == e::SULFUR_CUBE && b.nbt.i64("fuse").unwrap_or(-1) >= 0 {
                    b.meta.set(md::SULFUR_CUBE_MAX_FUSE, |p| p.varint(FUSE));
                    m.ai.busy = FUSE;
                }
            }
            if m.ai.busy > 0 || !s.rules.mob_griefing {
                continue;
            }
            let (pos, w) = (s.body(id).map_or([0.0; 3], |b| b.pos), s.world(dim));
            let Some((b, Some(m))) = w.entities.get(&id).map(|x| (&x.body, x.mob())) else { continue };
            let lying = w.entities.values().filter_map(|x| match &x.kind {
                Kind::Item(i) if !x.removed && i.delay == 0 && distance(x.body.pos, pos) < 9.0 && wants(b, m, &i.item) => {
                    Some((x.body.id, x.body.pos))
                }
                _ => None,
            });
            let next = lying.min_by(|a, b| distance(a.1, pos).total_cmp(&distance(b.1, pos)));
            let raids = super::raid::in_raid(b);
            if let Some((what, _)) = next.filter(|n| distance(n.1, pos) < 1.6) {
                take(s, dim, what, id);
            }
            if let Some(m) = s.mob_mut(id).filter(|_| !raids) {
                m.ai.errand = next.map(|n| n.1).filter(|_| m.ai.busy == 0);
            }
        }
    }
}

/// Shears take saddles, armour and what a cube swallowed. False if there is nothing to take.
pub fn undress(s: &mut Server, id: EntityId, player: EntityId) -> bool {
    let uuid = s.players.get(&player).map(|p| p.profile.uuid);
    let Some(x) = s.entity_mut(id) else { return false };
    let (b, Kind::Mob(m)) = (&mut x.body, &mut x.kind) else { return false };
    let allowed = match b.kind {
        e::SULFUR_CUBE => m.ai.busy == 0,
        e::WOLF => m.tame && m.owner == uuid,
        _ => b.passengers.is_empty(),
    };
    let cube = b.kind == e::SULFUR_CUBE;
    let loose = |i: &ItemStack| !i.is_empty() && (cube || component(i, "equippable")["can_be_sheared"] == true);
    let Some(slot) = (0..b.gear.len()).find(|i| allowed && loose(&b.gear[*i])) else { return false };
    let got = std::mem::take(&mut b.gear[slot]);
    let (dim, pos) = (b.dim, b.pos);
    if cube {
        m.ai.rest = 100;
    }
    s.drop_item(dim, [pos[0], pos[1] + 0.6, pos[2]], [0.0, 0.1, 0.0], got.clone(), 10);
    let noise = component(&got, "equippable")["shearing_sound"].as_str().and_then(|n| id_of("sound_event", n));
    acts::cry(s, id, if cube { sound::ENTITY_SULFUR_CUBE_EJECT } else { noise.unwrap_or(sound::ENTITY_SHEEP_SHEAR) }, 1.0);
    trigger(s, player, "player_sheared_equipment", Facts { item: Some(&got), entity: Some(id), ..Default::default() });
    true
}
/// Wolf armour takes all of a blow until it breaks. True if it did.
pub fn armoured(s: &mut Server, id: EntityId, amount: f32, cause: crate::survival::Cause) -> bool {
    let Some(b) = s.body_mut(id).filter(|b| b.kind == e::WOLF && b.gear[0].id == item::WOLF_ARMOR) else { return false };
    if cause.is("bypasses_wolf_armor") {
        return false;
    }
    let armor = &mut b.gear[0];
    let worn = armor.damage() + amount.ceil() as i32;
    let broken = worn >= armor.max_damage();
    if broken {
        *armor = ItemStack::EMPTY;
    } else {
        armor.set_damage(worn);
    }
    acts::cry(s, id, if broken { sound::ITEM_WOLF_ARMOR_BREAK } else { sound::ITEM_WOLF_ARMOR_DAMAGE }, 1.0);
    true
}
/// Axolotls help who kills what they hunt.
pub fn thank(s: &mut Server, dim: Dim, prey: EntityId, player: EntityId) {
    let Some(at) = s.body(player).filter(|b| b.dim == dim).map(|b| b.pos) else { return };
    let helped =
        |x: &&crate::entity::Entity| x.body.kind == e::AXOLOTL && distance(x.body.pos, at) < 20.0 && x.mob().is_some_and(|m| m.target == Some(prey));
    let Some(friend) = s.world(dim).entities.values().find(helped).map(|x| x.body.id) else { return };
    use gourd_data::effect;
    let left = s.body(player).and_then(|b| b.living.effects.iter().find(|e| e.id == effect::REGENERATION)).map_or(0, |e| e.ticks);
    if left < 2400 {
        crate::survival::add_effect(s, player, effect::REGENERATION, 0, (100 + left).min(2400));
        trigger(s, player, "effects_changed", Facts { entity: Some(friend), ..Default::default() });
    }
    crate::effects::clear(s, player, Some(effect::MINING_FATIGUE));
}
