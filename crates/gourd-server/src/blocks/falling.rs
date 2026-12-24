//! Falling sand, gravel, anvils and the like.
use super::family::{Family, family, tagged};
use super::shape::*;
use super::{offset, random};
use crate::contain::Culprit;
use crate::entity::{Body, Entity, EntityId, Kind, block_pos};
use crate::physics::move_body;
use crate::server::Server;
use crate::survival::{Cause, hurt};
use gourd_data::{State, block, damage_type, entity, flag, info, metadata, prop, with};
use gourd_world::{BlockPos, Dim};

#[derive(Clone, Debug)]
pub struct FallingBlock {
    pub state: State,
    pub age: u32,
    /// Damage per block fallen and its maximum.
    pub damage: (f32, f32),
}

impl FallingBlock {
    pub(crate) fn save(&self, n: &mut gourd_protocol::Nbt) {
        n.set("BlockState", gourd_world::anvil::state_nbt(self.state));
        n.set("Time", self.age as i32);
        n.set("HurtEntities", self.damage.0 > 0.0);
        n.set("FallHurtAmount", self.damage.0);
        n.set("FallHurtMax", self.damage.1 as i32);
    }
}

fn free(s: State) -> bool {
    info(s).is(flag::AIR | flag::REPLACEABLE) || matches!(family(s), Family::Fire | Family::SoulFire | Family::Liquid)
}

/// Lets a block fall if nothing is below it.
pub fn try_fall(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if s.world(dim).in_height(p.1 - 1) && free(s.block(dim, offset(p, DOWN))) {
        fall(s, dim, p, st);
    }
}
/// Replaces the block by an entity.
pub fn fall(s: &mut Server, dim: Dim, p: BlockPos, st: State) -> EntityId {
    s.set_block(dim, p, fluid_of(st));
    let mut b = Body::new(entity::FALLING_BLOCK, dim, [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5]);
    let state = set_bool(st, "waterlogged", false);
    b.data = state as i32;
    b.meta.set(metadata::FALLING_BLOCK_ENTITY_DATA_START_POS, |m| m.pos(p));
    let damage = if tagged!(st, "anvil") { (2.0, 40.0) } else { (0.0, 0.0) };
    s.spawn(b, Kind::Falling(FallingBlock { state, age: 0, damage }))
}
/// A hanging dripstone lost its hold: every piece below falls with it.
pub fn drop_stalactite(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let (mut q, mut piece) = (p, st);
    while same_block(piece, st) && prop(piece, "vertical_direction") == Some("down") {
        let id = fall(s, dim, q, piece);
        q = offset(q, DOWN);
        piece = s.block(dim, q);
        if !same_block(piece, st)
            && let Some(Entity { kind: Kind::Falling(f), .. }) = s.world_mut(dim).entities.get_mut(&id)
        {
            f.damage = ((p.1 - q.1).max(6) as f32, 40.0);
        }
    }
}

/// Moves the falling blocks. The oldest go first, so that the next ones land on top of them.
pub fn tick(s: &mut Server) {
    for dim in Dim::ALL {
        let mut ids: Vec<EntityId> = s.world(dim).entities.values().filter(|e| matches!(e.kind, Kind::Falling(_))).map(|e| e.body.id).collect();
        ids.sort_unstable();
        for id in ids {
            s.contained(Culprit::Entity(id), |s| step(s, dim, id));
        }
    }
}
fn step(s: &mut Server, dim: Dim, id: EntityId) {
    let end = s.world_mut(dim).with_entity(id, |w, e| {
        let Kind::Falling(f) = &mut e.kind else { return None };
        f.age += 1;
        let (state, age) = (f.state, f.age);
        let b = &mut e.body;
        b.vel[1] -= 0.04;
        move_body(w, b, 0.0);
        b.vel = b.vel.map(|v| v * 0.98);
        let (p, fell) = (block_pos(b.pos), b.fall_distance);
        let landed = b.on_ground || family(state) == Family::ConcretePowder && info(w.get(p)).fluid_kind() == 1;
        let lost = age > 600 || age > 100 && !w.in_height(p.1);
        e.removed |= landed || lost;
        Some((f.clone(), p, fell, landed, lost))
    });
    let Some(Some((f, p, fell, landed, lost))) = end else { return };
    if landed {
        land(s, dim, p, f, fell);
    } else if lost {
        drop(s, dim, p, f.state);
    }
}
/// It couldn't become a block again. It drops itself, never flint and the like.
fn drop(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if let Some(i) = gourd_data::id_of("item", gourd_data::block_of(st).name).filter(|_| s.rules.entity_drops) {
        s.pop_item(dim, p, gourd_protocol::ItemStack::new(i, 1));
    }
}

fn land(s: &mut Server, dim: Dim, p: BlockPos, f: FallingBlock, fell: f64) {
    let mut st = f.state;
    if f.damage.1 > 0.0 && fell > 1.0 {
        crush(s, dim, p, &f, fell);
    }
    let anvil = tagged!(st, "anvil");
    if anvil && fell > 1.0 && random() < 0.05 + fell.ceil() as f32 * 0.05 {
        let next = match info(st).block {
            block::ANVIL => Some(block::CHIPPED_ANVIL),
            block::CHIPPED_ANVIL => Some(block::DAMAGED_ANVIL),
            _ => None,
        };
        let Some(next) = next else { return s.level_event(dim, p, 1029, 0, None) };
        st = with_properties_of(gourd_data::block(next).default, st);
    }
    let w = s.world(dim);
    let here = w.get(p);
    let below = w.get(offset(p, DOWN));
    let fits = info(here).is(flag::AIR | flag::REPLACEABLE)
        && !(free(below) && family(st) != Family::ConcretePowder && !w.get(p).eq(&0) && family(here) != Family::Liquid);
    let brittle = family(st) == Family::Falling && matches!(info(st).block, block::SUSPICIOUS_SAND | block::SUSPICIOUS_GRAVEL);
    if !fits || brittle || family(st) == Family::Speleothem || !w.in_height(p.1) || !can_survive(w, p, st) {
        if family(st) == Family::Speleothem {
            s.level_event(dim, p, 1045, 0, None);
        }
        if brittle {
            return s.level_event(dim, p, 2001, st as i32, None);
        }
        return drop(s, dim, p, st);
    }
    if water_source(here) {
        st = with(st, "waterlogged", "true");
    }
    if family(st) == Family::ConcretePowder && touches_water(w, p) {
        st = hardened(st);
    }
    s.set_block(dim, p, st);
    if anvil {
        s.level_event(dim, p, 1031, 0, None);
    }
}

fn crush(s: &mut Server, dim: Dim, p: BlockPos, f: &FallingBlock, fell: f64) {
    let amount = ((fell - 1.0).ceil() as f32 * f.damage.0).min(f.damage.1);
    let kind = if family(f.state) == Family::Speleothem { damage_type::FALLING_STALACTITE } else { damage_type::FALLING_ANVIL };
    let under = |b: &Body| {
        let d = [b.pos[0] - p.0 as f64 - 0.5, b.pos[1] - p.1 as f64, b.pos[2] - p.2 as f64 - 0.5];
        let r = 0.5 + b.ty().width / 2.0;
        d[0].abs() < r && d[2].abs() < r && d[1] < 1.0 && d[1] > -b.ty().height
    };
    let mut hit: Vec<EntityId> = s.players.values().filter(|q| q.body.dim == dim && !q.dead && under(&q.body)).map(|q| q.body.id).collect();
    hit.extend(s.world(dim).entities.values().filter(|e| matches!(e.kind, Kind::Mob(_)) && under(&e.body)).map(|e| e.body.id));
    for id in hit {
        hurt(s, id, amount, Cause::new(kind));
    }
}
