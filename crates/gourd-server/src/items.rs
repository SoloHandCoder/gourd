//! Dropped items.
use crate::contain::Culprit;
use crate::entity::{Body, Entity, EntityId, Kind, Vec3};
use crate::events::Event;
use crate::progress::{Facts, Stat};
use crate::server::Server;
use crate::stats::component;
use crate::world::World;
use gourd_data::fast::HashMap;
use gourd_data::{block_of, entity, in_tag, info, metadata, packet::play_s2c as s2c};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::Dim;

#[derive(Clone, Debug)]
pub struct ItemEntity {
    pub item: ItemStack,
    /// Ticks until it can be picked up.
    pub delay: u32,
    /// Negative when it stays longer than usual: added to its age. The lowest value of vanilla means forever.
    pub credit: i32,
    /// Who threw it away.
    pub thrower: Option<EntityId>,
}

impl ItemEntity {
    /// Never picked up, as in vanilla.
    const NEVER: u32 = i16::MAX as u32;
    /// Age in the sense of vanilla; it disappears at 6000.
    pub fn age(&self, b: &Body) -> i32 {
        if self.credit == i16::MIN as i32 { self.credit } else { b.age as i32 + self.credit }
    }
}

impl Server {
    pub fn drop_item(&mut self, dim: Dim, pos: Vec3, vel: Vec3, item: ItemStack, delay: u32) -> Option<EntityId> {
        if item.is_empty() {
            return None;
        }
        let mut b = Body::new(entity::ITEM, dim, pos);
        b.vel = vel;
        b.meta.set(metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&item));
        Some(self.spawn(b, Kind::Item(ItemEntity { item, delay, credit: 0, thrower: None })))
    }
    /// Pops an item out of a block, as broken blocks do.
    pub fn pop_item(&mut self, dim: Dim, pos: gourd_world::BlockPos, item: ItemStack) -> Option<EntityId> {
        let r = |spread: f64| (rand::random::<f64>() - 0.5) * spread;
        let at = [pos.0 as f64 + 0.5 + r(0.5), pos.1 as f64 + 0.375 + r(0.5), pos.2 as f64 + 0.5 + r(0.5)];
        self.drop_item(dim, at, [r(0.2), 0.2, r(0.2)], item, 10)
    }
    /// A player throws an item away on purpose.
    pub fn throw_item(&mut self, id: EntityId, item: ItemStack) {
        if !item.is_empty() {
            crate::progress::award(self, id, Stat::new(crate::progress::Kind::Dropped, item.id), item.count);
            crate::progress::count(self, id, "drop", 1);
        }
        let dropped = self.drop_from_player(id, item);
        if let Some(Kind::Item(i)) = dropped.and_then(|d| self.entity_mut(d)).map(|e| &mut e.kind) {
            i.thrower = Some(id);
        }
    }
    /// Lets an item fly in the direction a player looks.
    pub fn drop_from_player(&mut self, id: EntityId, item: ItemStack) -> Option<EntityId> {
        let p = self.players.get(&id)?;
        let (e, l) = (p.body.eye(), p.body.look());
        let (angle, r) = (rand::random::<f64>() * std::f64::consts::TAU, rand::random::<f64>() * 0.02);
        let v = [l[0] * 0.3 + angle.cos() * r, l[1] * 0.3 + 0.1 + (rand::random::<f64>() - 0.5) * 0.1, l[2] * 0.3 + angle.sin() * r];
        self.drop_item(p.body.dim, [e[0], e[1] - 0.3, e[2]], v, item, 40)
    }
}

/// Moves items, merges and despawns them, and lets players pick them up.
pub fn tick(s: &mut Server) {
    for d in Dim::ALL {
        let ids: Vec<EntityId> = s.world(d).entities.iter().filter(|(_, e)| matches!(e.kind, Kind::Item(_)) && !e.removed).map(|(i, _)| *i).collect();
        if ids.is_empty() {
            continue;
        }
        for id in &ids {
            s.contained(Culprit::Entity(*id), |s| move_item(s, d, *id));
        }
        // by block, so that merging and picking up only look at what is close
        let mut cells: HashMap<(i32, i32, i32), Vec<EntityId>> = HashMap::default();
        for id in &ids {
            let Some(e) = s.world(d).entities.get(id) else { continue };
            if !e.removed {
                cells.entry(e.body.block_pos()).or_default().push(*id);
            }
        }
        if s.tick % 10 == 0 {
            merge(s, d, &cells);
        }
        pick_up(s, d, &cells);
    }
    crate::xp::tick(s);
}

fn move_item(s: &mut Server, dim: Dim, id: EntityId) {
    let burnt = s.world_mut(dim).with_entity(id, |w, e| step(w, e)).flatten();
    if let Some(pos) = burnt {
        s.sound(dim, pos, gourd_data::sound::ENTITY_GENERIC_BURN, 4, 0.4, 2.0 + rand::random::<f32>() * 0.4, None);
    }
}
/// Moves an item; where it was if it burnt.
fn step(w: &World, e: &mut Entity) -> Option<Vec3> {
    let id = e.body.id;
    let Kind::Item(it) = &mut e.kind else { return None };
    if it.delay < ItemEntity::NEVER {
        it.delay = it.delay.saturating_sub(1);
    }
    let b = &mut e.body;
    let i = info(w.get(b.block_pos()));
    let depth = if i.fluid_kind() == 0 { 0.0 } else { i.fluid_amount() as f64 / 9.0 - b.pos[1].rem_euclid(1.0) };
    match i.fluid_kind() {
        1 if depth > 0.1 => swim(b, 0.99),
        2 if depth > 0.1 => swim(b, 0.95),
        _ => b.vel[1] -= 0.04,
    }
    let resting = b.on_ground && b.vel[0].hypot(b.vel[2]) < 3e-3 && (b.age as i32 + id) % 4 != 0;
    if resting {
        b.vel = [0.0; 3];
    } else {
        crate::physics::move_body(w, b, 0.0);
        let ground = w.get(crate::entity::block_pos([b.pos[0], b.pos[1] - 0.5, b.pos[2]]));
        let friction = if b.on_ground { block_of(ground).friction as f64 * 0.98 } else { 0.98 };
        b.vel = [b.vel[0] * friction, b.vel[1] * 0.98, b.vel[2] * friction];
        b.fall_distance = 0.0;
    }
    let safe = component(&it.item, "damage_resistant")["types"].as_str().is_some_and(|t| in_tag("damage_type", t, gourd_data::damage_type::LAVA));
    let burns = i.fluid_kind() == 2 || matches!(i.block, gourd_data::block::FIRE | gourd_data::block::SOUL_FIRE);
    e.removed |= burns && !safe || it.age(b) > 6000 || b.pos[1] < (w.dim.min_y() - 64) as f64;
    (burns && !safe).then_some(b.pos)
}
fn swim(b: &mut Body, drag: f64) {
    b.vel = [b.vel[0] * drag, b.vel[1] + if b.vel[1] < 0.06 { 5e-4 } else { 0.0 }, b.vel[2] * drag];
}

fn merge(s: &mut Server, dim: Dim, cells: &HashMap<(i32, i32, i32), Vec<EntityId>>) {
    let w = s.world_mut(dim);
    for ids in cells.values().filter(|c| c.len() > 1) {
        for (n, a) in ids.iter().enumerate() {
            for b in &ids[n + 1..] {
                let (Some(ea), Some(eb)) = (w.entities.get(a), w.entities.get(b)) else { continue };
                let (Kind::Item(ia), Kind::Item(ib)) = (&ea.kind, &eb.kind) else { continue };
                let close = (0..3).all(|i| (ea.body.pos[i] - eb.body.pos[i]).abs() < 0.75);
                let lasting = [ia, ib].iter().any(|i| i.credit < 0 || i.delay >= ItemEntity::NEVER);
                if ea.removed
                    || eb.removed
                    || !close
                    || lasting
                    || !ia.item.stacks_with(&ib.item)
                    || ia.item.count + ib.item.count > ia.item.max_stack()
                {
                    continue;
                }
                let (count, delay, age) = (ib.item.count, ib.delay, eb.body.age);
                w.entities.get_mut(b).unwrap().removed = true;
                let e = w.entities.get_mut(a).unwrap();
                e.body.age = e.body.age.min(age);
                let Kind::Item(it) = &mut e.kind else { continue };
                it.item.count += count;
                it.delay = it.delay.max(delay);
                e.body.meta.set(metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&it.item));
            }
        }
    }
}

/// Somebody who is no player picked this up, except for the rest.
pub fn taken_by(s: &mut Server, dim: Dim, id: EntityId, by: EntityId, rest: ItemStack) {
    let Some(e) = s.world_mut(dim).entities.get_mut(&id) else { return };
    let Kind::Item(it) = &mut e.kind else { return };
    let taken = it.item.count - rest.count;
    e.removed = rest.is_empty();
    it.item = rest;
    e.body.meta.set(metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&it.item));
    let pos = e.body.pos;
    s.broadcast_near(dim, pos, 64.0, Packet::new(s2c::TAKE_ITEM_ENTITY).varint(id).varint(by).varint(taken), None);
}

fn pick_up(s: &mut Server, dim: Dim, cells: &HashMap<(i32, i32, i32), Vec<EntityId>>) {
    let players: Vec<EntityId> =
        s.players.values().filter(|p| p.body.dim == dim && !p.dead && p.gamemode != crate::player::GameMode::Spectator).map(|p| p.body.id).collect();
    for player in players {
        let Some((x, y, z)) = s.players.get(&player).map(|p| p.body.block_pos()) else { continue };
        let mut taken_any = false;
        let around = (-2..=2).flat_map(|dx| (-2..=2).flat_map(move |dz| (-1..=2).map(move |dy| (x + dx, y + dy, z + dz))));
        for id in around.filter_map(|c| cells.get(&c)).flatten() {
            let Some(e) = s.worlds[dim as usize].entities.get_mut(id) else { continue };
            let Some(p) = s.players.get_mut(&player) else { break };
            let Kind::Item(it) = &mut e.kind else { continue };
            if e.removed || it.delay > 0 || !crate::xp::touches(&p.body, e.body.pos) {
                continue;
            }
            let item = it.item.clone();
            if p.inventory.clone().add(item.clone()).count == item.count || !s.allowed(Event::PickupItem { player, item, cancelled: false }) {
                continue;
            }
            // plugins may have changed anything
            let Some(e) = s.worlds[dim as usize].entities.get_mut(id).filter(|e| !e.removed) else { continue };
            let Some(p) = s.players.get_mut(&player) else { break };
            let Kind::Item(it) = &mut e.kind else { continue };
            let before = it.item.count;
            let (picked, thrower) = (it.item.clone(), it.thrower);
            let rest = p.inventory.add(it.item.clone());
            let taken = before - rest.count;
            if taken == 0 {
                continue;
            }
            taken_any = true;
            e.removed = rest.is_empty();
            if !rest.is_empty() {
                it.item = rest;
                e.body.meta.set(metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&it.item));
            }
            let pos = e.body.pos;
            s.broadcast_near_of(player, dim, pos, 64.0, Packet::new(s2c::TAKE_ITEM_ENTITY).varint(*id).varint(player).varint(taken), None);
            crate::progress::award(s, player, Stat::new(crate::progress::Kind::PickedUp, picked.id), taken);
            if let Some(from) = thrower {
                let f = Facts { item: Some(&picked), entity: Some(from), ..Default::default() };
                crate::progress::trigger(s, player, "thrown_item_picked_up_by_player", f);
            }
        }
        if taken_any {
            s.send_inventory(player);
        }
    }
}
