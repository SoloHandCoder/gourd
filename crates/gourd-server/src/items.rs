//! Dropped items.
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::server::Server;
use gourd_data::{entity, metadata, packet::play_s2c as s2c};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::Dim;

#[derive(Clone, Debug)]
pub struct ItemEntity {
    pub item: ItemStack,
    /// Ticks until it can be picked up.
    pub delay: u32,
}

impl Server {
    pub fn drop_item(&mut self, dim: Dim, pos: Vec3, vel: Vec3, item: ItemStack, delay: u32) -> Option<EntityId> {
        if item.is_empty() {
            return None;
        }
        let mut b = Body::new(entity::ITEM, dim, pos);
        b.vel = vel;
        b.meta.set(metadata::ITEM_ENTITY_DATA_ITEM, |p| p.item(&item));
        Some(self.spawn(b, Kind::Item(ItemEntity { item, delay })))
    }
    /// Throws an item in the direction a player looks.
    pub fn drop_from_player(&mut self, id: EntityId, item: ItemStack) {
        let Some(p) = self.players.get(&id) else { return };
        let (e, l) = (p.body.eye(), p.body.look());
        let v = [l[0] * 0.3, l[1] * 0.3 + 0.1, l[2] * 0.3];
        self.drop_item(p.body.dim, [e[0], e[1] - 0.3, e[2]], v, item, 40);
    }
}

/// Moves items, merges and despawns them, and lets players pick them up. TODO(entities): real physics and merging
pub fn tick(s: &mut Server) {
    for w in &mut s.worlds {
        for (id, e) in &mut w.entities {
            let Kind::Item(it) = &mut e.kind else { continue };
            it.delay = it.delay.saturating_sub(1);
            if e.body.age > 6000 {
                e.removed = true;
            }
            if e.removed || it.delay > 0 {
                continue;
            }
            for p in s.players.values_mut() {
                let (a, b) = (p.body.pos, e.body.pos);
                if p.dead
                    || p.body.dim != e.body.dim
                    || (a[0] - b[0]).abs() > 1.3
                    || (a[2] - b[2]).abs() > 1.3
                    || !(-0.5..2.3).contains(&(b[1] - a[1]))
                {
                    continue;
                }
                let before = it.item.count;
                it.item = p.inventory.add(it.item.clone());
                let taken = before - it.item.count;
                if taken > 0 {
                    p.send(Packet::new(s2c::TAKE_ITEM_ENTITY).varint(*id).varint(p.body.id).varint(taken));
                    p.send(
                        Packet::new(s2c::CONTAINER_SET_CONTENT)
                            .varint(0)
                            .varint(0)
                            .list(p.inventory.slots.iter(), |k, i| k.item(i))
                            .item(&p.inventory.cursor),
                    );
                }
                if it.item.is_empty() {
                    e.removed = true;
                    break;
                }
            }
        }
    }
}
