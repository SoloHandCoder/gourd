//! Leads: animals and boats tied to players, fences and each other.
//!
//! `Body::leash` says who holds an entity right now, the `leash` tag in `Body::nbt` who should: it is what vanilla saves, and
//! ties the entity again when the holder comes back.
use super::{center, hanging, vibration};
use crate::blocks::usage;
use crate::entity::{Body, Entity, EntityId, Kind, Leash, block_pos, distance};
use crate::mobs::save::from_uuid;
use crate::server::Server;
use gourd_data::{block_in_tag, entity as e, game_event, item, sound};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{BlockPos, Dim};

/// Longer leads snap.
const LONGEST: f64 = 12.0;
/// From here on they pull.
const SLACK: f64 = 6.0;
/// Ticks to wait for the holder after loading.
const PATIENCE: u32 = 100;

fn can_be_led(e: &Entity) -> bool {
    let b = &e.body;
    match &e.kind {
        _ if e.removed => false,
        Kind::Vehicle(_) => b.ty().supers.contains(&"AbstractBoat"),
        Kind::Mob(m) => {
            let tame = matches!(b.kind, e::ZOMBIE_HORSE | e::CAMEL_HUSK | e::ZOMBIE_NAUTILUS);
            let never = matches!(b.kind, e::VILLAGER | e::WANDERING_TRADER | e::ARMOR_STAND | e::MANNEQUIN);
            m.alive() && !never && (b.ty().category != "monster" || tame) && !(b.kind == e::WOLF && m.anger > 0)
        }
        _ => false,
    }
}
fn play(s: &Server, id: EntityId, noise: u16) {
    if let Some(b) = s.body(id) {
        s.sound(b.dim, b.pos, noise, 6, 1.0, 1.0, None);
    }
}

/// Ties an entity to another one, or to a knot.
pub fn tie(s: &mut Server, id: EntityId, holder: EntityId) {
    let Some(h) = s.body(holder) else { return };
    let (at, dim) = (h.pos, h.dim);
    let saved = match h.block {
        Some(((x, y, z), _)) => vec![x, y, z].into(),
        None => compound! { "UUID" => from_uuid(h.uuid) },
    };
    crate::mobs::dismount(s, id);
    let old = s.body_mut(id).and_then(|b| {
        b.nbt.set("leash", saved);
        b.leash.replace(Leash { holder, at })
    });
    s.world_mut(dim).devices.tied.insert(id);
    if let Some(old) = old.filter(|o| o.holder != holder) {
        loosen_knot(s, old.holder);
    }
}
/// Lets an entity go; the lead falls to the ground if `drop`.
pub fn untie(s: &mut Server, id: EntityId, drop: bool) {
    let Some(b) = s.body_mut(id) else { return };
    let (dim, pos) = (b.dim, b.pos);
    b.nbt.remove("leash");
    let old = b.leash.take();
    s.world_mut(dim).devices.tied.remove(&id);
    if drop {
        s.drop_item(dim, pos, [0.0, 0.1, 0.0], ItemStack::new(item::LEAD, 1), 10);
    }
    if let Some(old) = old {
        loosen_knot(s, old.holder);
    }
}
/// Before something led vanishes for another reason than death.
pub fn untie_if_tied(s: &mut Server, id: EntityId) {
    if s.body(id).is_some_and(|b| b.leash.is_some()) {
        let drop = s.rules.entity_drops;
        untie(s, id, drop);
    }
}
/// Knots without a lead disappear.
fn loosen_knot(s: &mut Server, holder: EntityId) {
    let Some(b) = s.body(holder).filter(|b| b.kind == e::LEASH_KNOT) else { return };
    if held_by(s, b.dim, holder).is_empty()
        && let Some(e) = s.entity_mut(holder)
    {
        e.removed = true;
    }
}
fn held_by(s: &Server, dim: Dim, holder: EntityId) -> Vec<EntityId> {
    let w = s.world(dim);
    w.devices.tied.iter().copied().filter(|t| w.entities.get(t).is_some_and(|e| e.body.leash.is_some_and(|l| l.holder == holder))).collect()
}
/// An entity came into the world with vanilla data.
pub fn loaded(s: &mut Server, dim: Dim, id: EntityId) {
    if s.body(id).is_some_and(|b| b.nbt.get("leash").is_some()) {
        s.world_mut(dim).devices.tied.insert(id);
    }
}
/// Hands everything that `from` holds over to `to`.
fn pass_on(s: &mut Server, dim: Dim, from: EntityId, to: EntityId) -> bool {
    let Some(at) = s.body(to).map(|b| b.pos) else { return false };
    let mut led = held_by(s, dim, from);
    led.retain(|l| *l != to && s.body(*l).is_some_and(|b| distance(b.pos, at) <= LONGEST));
    led.iter().for_each(|l| tie(s, *l, to));
    !led.is_empty()
}

/// Right click on a fence with a lead or nothing in hand: ties what the player holds to it.
pub fn use_on(s: &mut Server, player: EntityId, hand: i32, at: BlockPos) -> bool {
    let Some(dim) = s.body(player).map(|b| b.dim) else { return false };
    let held = usage::held(s, player, hand);
    if !held.is_empty() && held.id != item::LEAD || !block_in_tag(s.block(dim, at), "fences") || held_by(s, dim, player).is_empty() {
        return false;
    }
    let knot = hanging::knot(s, dim, at);
    if !pass_on(s, dim, player, knot) {
        loosen_knot(s, knot);
        return false;
    }
    play(s, knot, sound::ITEM_LEAD_TIED);
    vibration::emit(s, dim, game_event::BLOCK_ATTACH, center(at), Some(player));
    true
}
/// Shears cut every lead that is tied to an entity. False if there is none.
pub fn cut(s: &mut Server, target: EntityId) -> bool {
    let Some((dim, tied)) = s.body(target).map(|b| (b.dim, b.leash.is_some())) else { return false };
    let mut all = held_by(s, dim, target);
    all.extend(tied.then_some(target));
    let any = !all.is_empty();
    all.into_iter().for_each(|t| untie(s, t, true));
    if any {
        play(s, target, sound::ITEM_SHEARS_SNIP);
    }
    any
}
/// Right click on an entity. True if it had to do with leads.
pub fn interact(s: &mut Server, player: EntityId, target: EntityId, hand: i32) -> bool {
    let (Some(p), Some(t)) = (s.players.get(&player), s.entity(target)) else { return false };
    let (dim, sneaking, creative, held) = (p.body.dim, p.sneaking, p.creative(), usage::held(s, player, hand).id);
    let leash = t.body.leash.map(|l| l.holder);
    let leads = can_be_led(t);
    let (knot, baby) = (t.body.kind == e::LEASH_KNOT, t.mob().is_some_and(|m| m.baby()));
    if held == item::SHEARS && cut(s, target) {
        s.wear_equipment(player, hand as usize, 1);
        return true;
    }
    if knot || sneaking && leads && !baby {
        let done = pass_on(s, dim, player, target) || knot && !sneaking && pass_on(s, dim, target, player);
        if done {
            play(s, target, sound::ITEM_LEAD_TIED);
            vibration::emit(
                s,
                dim,
                if knot { game_event::BLOCK_ATTACH } else { game_event::ENTITY_ACTION },
                vibration::place(s, target),
                Some(player),
            );
            return true;
        }
    }
    if !leads {
        return knot;
    }
    if leash == Some(player) {
        untie(s, target, !creative);
        play(s, target, sound::ITEM_LEAD_UNTIED);
        return true;
    }
    if held != item::LEAD || leash.is_some_and(|l| s.players.contains_key(&l)) {
        return false;
    }
    if leash.is_some() {
        untie(s, target, true);
    }
    usage::consume(s, player, hand);
    tie(s, target, player);
    play(s, target, sound::ITEM_LEAD_TIED);
    true
}

/// Pulls, snaps and restores leads.
pub fn tick(s: &mut Server, dim: Dim) {
    let ids: Vec<EntityId> = s.world(dim).devices.tied.iter().copied().collect();
    for id in ids {
        let Some(e) = s.world(dim).entities.get(&id).filter(|e| !e.removed) else {
            s.world_mut(dim).devices.tied.remove(&id);
            continue;
        };
        let b = &e.body;
        let Some(leash) = b.leash else {
            restore(s, dim, id);
            continue;
        };
        let holder = s.body(leash.holder).filter(|h| h.dim == dim);
        let there = holder.is_some_and(|h| s.players.get(&h.id).map_or_else(|| s.entity(h.id).is_some_and(|e| !e.removed), |p| !p.dead));
        if !there && !s.world(dim).loaded(block_pos(leash.at)) {
            // unloaded, not gone
            if let Some(b) = s.body_mut(id) {
                b.leash = None;
            }
            continue;
        }
        let dead = matches!(&e.kind, Kind::Mob(m) if !m.alive());
        let Some(h) = holder.filter(|_| there && !dead) else {
            let drop = s.rules.entity_drops;
            untie(s, id, drop);
            continue;
        };
        let (at, reach) = (h.pos, (h.ty().width, h.ty().height * h.scale));
        let far = distance(at, b.pos);
        if far > LONGEST {
            s.sound(dim, at, sound::ITEM_LEAD_BREAK, 6, 1.0, 1.0, None);
            untie(s, id, true);
            continue;
        }
        let pull = far > SLACK - reach.0 - b.ty().width;
        let Some(b) = s.body_mut(id) else { continue };
        b.leash = Some(Leash { at, ..leash });
        if pull {
            tug(b, [at[0], at[1] + reach.1 * 0.7, at[2]]);
        }
    }
}
/// A spring that starts to work where the slack ends.
fn tug(b: &mut Body, to: [f64; 3]) {
    let from = [b.pos[0], b.pos[1] + b.ty().height * b.scale * 0.5, b.pos[2]];
    let far = distance(from, to);
    if far < SLACK {
        return;
    }
    let force: [f64; 3] = std::array::from_fn(|i| (to[i] - from[i]) / far * (far - SLACK));
    let along = (0..3).map(|i| force[i] * b.vel[i]).sum::<f64>() >= 0.0;
    let share = if along { 0.3 } else { 1.0 };
    for (i, give) in [0.8, 0.2, 0.8].into_iter().enumerate() {
        b.vel[i] += force[i] * share * give - b.vel[i] * 0.11;
    }
    if b.vel[1] > -0.5 {
        b.fall_distance = 0.0;
    }
}
fn restore(s: &mut Server, dim: Dim, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    let (saved, waited) = (b.nbt.get("leash").cloned(), b.age);
    let holder = match &saved {
        Some(Nbt::IntArray(v)) if v.len() == 3 => {
            let at = (v[0], v[1], v[2]);
            if !s.world(dim).loaded(at) {
                return;
            }
            block_in_tag(s.block(dim, at), "fences").then(|| hanging::knot(s, dim, at))
        }
        Some(n) => {
            let is_it = |b: &Body| n.get("UUID") == Some(&from_uuid(b.uuid));
            let player = s.players.values().map(|p| &p.body).find(|b| b.dim == dim && is_it(b));
            player.or_else(|| s.world(dim).entities.values().map(|e| &e.body).find(|b| is_it(b))).map(|b| b.id)
        }
        None => {
            s.world_mut(dim).devices.tied.remove(&id);
            return;
        }
    };
    match holder {
        Some(h) => tie(s, id, h),
        None if waited > PATIENCE => untie(s, id, true),
        None => {}
    }
}
