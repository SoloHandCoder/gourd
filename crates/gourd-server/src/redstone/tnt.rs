//! Primed TNT.
use crate::entity::{Body, EntityId, Kind};
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::{entity, item, metadata, sound};
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};

pub const FUSE: i32 = 80;

#[derive(Clone, Debug)]
pub struct Tnt {
    /// Ticks left.
    pub fuse: i32,
    pub owner: Option<EntityId>,
}

/// Spawns lit TNT in the place of a block (which the caller removes).
pub fn prime(s: &mut Server, dim: Dim, p: BlockPos, fuse: i32, owner: Option<EntityId>) -> EntityId {
    let mut b = Body::new(entity::TNT, dim, [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5]);
    let a = rand::random::<f64>() * std::f64::consts::TAU;
    b.vel = [-a.sin() * 0.02, 0.2, -a.cos() * 0.02];
    if fuse != FUSE {
        b.meta.set(metadata::PRIMED_TNT_DATA_FUSE_ID, |m| m.varint(fuse));
    }
    s.sound(dim, b.pos, sound::ENTITY_TNT_PRIMED, 4, 1.0, 1.0, None);
    s.spawn(b, Kind::Tnt(Tnt { fuse, owner }))
}
/// Right click with flint and steel or a fire charge.
pub fn light(s: &mut Server, player: EntityId, dim: Dim, p: BlockPos, held: &ItemStack) -> bool {
    let Some(pl) = s.players.get(&player) else { return false };
    if !matches!(held.id, item::FLINT_AND_STEEL | item::FIRE_CHARGE) || pl.gamemode == GameMode::Adventure {
        return false;
    }
    if !pl.creative() {
        let slot = pl.inventory.hand_slot(0);
        let mut left = held.clone();
        if held.id == item::FIRE_CHARGE {
            _ = left.take(1)
        } else {
            wear(&mut left)
        }
        s.set_slot(player, slot, left);
    }
    prime(s, dim, p, FUSE, Some(player));
    s.set_block(dim, p, 0);
    true
}
/// Uses up one point of durability.
pub fn wear(i: &mut ItemStack) {
    let max = gourd_data::item_components(i.id)["max_damage"].as_i64().unwrap_or(0) as i32;
    i.set_damage(i.damage() + 1);
    if i.damage() >= max {
        *i = ItemStack::EMPTY;
    }
}

pub fn tick(s: &mut Server, dim: Dim) {
    let lit: Vec<EntityId> = s.world(dim).entities.iter().filter(|(_, e)| !e.removed && matches!(e.kind, Kind::Tnt(_))).map(|(i, _)| *i).collect();
    for id in lit {
        let w = s.world_mut(dim);
        // out of the map while it moves, so the world can be read
        let Some(mut e) = w.entities.remove(&id) else { continue };
        let b = &mut e.body;
        b.vel[1] -= 0.04;
        crate::physics::move_body(w, b, 0.0);
        b.vel = b.vel.map(|v| v * 0.98);
        if b.on_ground {
            b.vel = [b.vel[0] * 0.7, b.vel[1] * -0.5, b.vel[2] * 0.7];
        }
        let Kind::Tnt(t) = &mut e.kind else { continue };
        t.fuse -= 1;
        let boom = (t.fuse <= 0).then_some(([b.pos[0], b.pos[1] + b.ty().height * 0.0625, b.pos[2]], t.owner));
        e.removed = boom.is_some();
        w.entities.insert(id, e);
        if let Some((at, owner)) = boom {
            crate::combat::explode(s, dim, at, 4.0, false, owner);
        }
    }
}
