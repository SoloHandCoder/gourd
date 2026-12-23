//! Player hands: digging, placing, using items.
use crate::blocks::{center, offset};
use crate::entity::EntityId;
use crate::events::Event;
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::{State, flag, info};
use gourd_world::BlockPos;

/// Distance from the eyes at which blocks can still be touched, with some slack for latency.
const REACH: f64 = 6.5;

impl Server {
    fn in_reach(&self, id: EntityId, pos: BlockPos) -> bool {
        self.players.get(&id).is_some_and(|p| crate::entity::distance(p.body.eye(), center(pos)) <= REACH && !p.dead)
    }
    fn acknowledge(&mut self, id: EntityId, seq: i32) {
        if let Some(p) = self.players.get_mut(&id) {
            p.ack = Some(p.ack.unwrap_or(0).max(seq));
        }
    }
    /// 0 start digging, 1 abort, 2 finish, 3 drop stack, 4 drop item, 5 release use item, 6 swap hands
    pub fn player_action(&mut self, id: EntityId, action: i32, pos: BlockPos, _face: usize, seq: i32) {
        let Some(p) = self.players.get_mut(&id) else { return };
        match action {
            0 | 2 => {
                self.acknowledge(id, seq);
                let p = &self.players[&id];
                if !self.in_reach(id, pos) || matches!(p.gamemode, GameMode::Spectator | GameMode::Adventure) {
                    return self.resend(id, pos);
                }
                if action == 0 && !self.allowed(Event::HitBlock { player: id, pos, cancelled: false }) {
                    return self.resend(id, pos);
                }
                let Some(p) = self.players.get(&id) else { return };
                if p.creative() && action == 0 {
                    self.break_block(id, pos);
                } else {
                    crate::survival::dig(self, id, pos, action == 2);
                }
            }
            1 => p.digging = None,
            3 | 4 => {
                let slot = p.inventory.hand_slot(0);
                let n = if action == 3 { i32::MAX } else { 1 };
                let before = p.inventory.slots[slot].clone();
                let mut rest = before.clone();
                let item = rest.take(n);
                if item.is_empty() {
                    return;
                }
                if !self.allowed(Event::DropItem { player: id, item: item.clone(), cancelled: false }) {
                    return self.send_inventory(id);
                }
                // a plugin may have changed the slot; writing `rest` back would double items
                if self.players[&id].inventory.slots[slot] != before {
                    return self.send_inventory(id);
                }
                self.set_slot(id, slot, rest);
                self.drop_from_player(id, item);
            }
            5 => crate::survival::release_item(self, id),
            6 => {
                let (a, b) = (p.inventory.hand_slot(0), p.inventory.hand_slot(1));
                p.inventory.slots.swap(a, b);
                self.send_inventory(id);
            }
            _ => {}
        }
    }
    /// Tells the client what really is there, after a refused change.
    pub fn resend(&mut self, id: EntityId, pos: BlockPos) {
        if let Some(p) = self.players.get(&id) {
            let s = self.block(p.body.dim, pos);
            p.send(gourd_protocol::Packet::new(gourd_data::packet::play_s2c::BLOCK_UPDATE).pos(pos).varint(s as i32));
        }
    }
    /// Breaks a block as a player, with event, effects and drops. False if it was refused.
    pub fn break_block(&mut self, id: EntityId, pos: BlockPos) -> bool {
        let dim = self.players[&id].body.dim;
        let state = self.block(dim, pos);
        if info(state).is(flag::AIR) {
            return false;
        }
        let mut e = Event::BlockBreak { player: id, pos, state, cancelled: false };
        self.fire(&mut e);
        if matches!(e, Event::BlockBreak { cancelled: true, .. }) || !self.players.contains_key(&id) {
            self.resend(id, pos);
            return false;
        }
        crate::loot::block_broken(self, id, dim, pos, state);
        self.set_block(dim, pos, 0);
        self.level_event(dim, pos, 2001, state as i32, Some(id));
        true
    }

    pub fn use_item_on(&mut self, id: EntityId, hand: i32, pos: BlockPos, face: usize, cursor: [f32; 3], seq: i32) {
        self.acknowledge(id, seq);
        let Some(p) = self.players.get(&id) else { return };
        let (dim, target) = (p.body.dim, offset(pos, face));
        if !self.in_reach(id, pos) || p.gamemode == GameMode::Spectator {
            self.resend(id, pos);
            return self.resend(id, target);
        }
        let mut e = Event::Interact { player: id, pos, cancelled: false };
        self.fire(&mut e);
        if matches!(e, Event::Interact { cancelled: true, .. }) || !self.players.contains_key(&id) {
            self.resend(id, pos);
            return self.resend(id, target);
        }
        let p = &self.players[&id];
        if !(p.sneaking && !p.inventory.held().is_empty()) && use_block(self, id, dim, pos, face, cursor) {
            return;
        }
        if !self.place_block(id, hand, pos, face, cursor) {
            self.resend(id, pos);
            self.resend(id, target);
        }
    }

    fn place_block(&mut self, id: EntityId, hand: i32, clicked: BlockPos, face: usize, cursor: [f32; 3]) -> bool {
        let p = &self.players[&id];
        let dim = p.body.dim;
        let slot = p.inventory.hand_slot(hand);
        let item = p.inventory.slots[slot].clone();
        if item.is_empty() || p.gamemode == GameMode::Adventure {
            return false;
        }
        let Some(block) = gourd_data::block_for_item(item.id) else { return false };
        let replaceable = |s: State| info(s).is(flag::REPLACEABLE) || info(s).is(flag::AIR);
        let pos = if replaceable(self.block(dim, clicked)) { clicked } else { offset(clicked, face) };
        let w = self.world(dim);
        if !w.in_height(pos.1) || !w.loaded(pos) || !replaceable(w.get(pos)) {
            return false;
        }
        let Some(state) = placement_state(self, id, block, pos, face, cursor) else { return false };
        if self.blocked_by_entity(dim, pos, state) {
            return false;
        }
        let mut e = Event::BlockPlace { player: id, pos, state, cancelled: false };
        self.fire(&mut e);
        let Event::BlockPlace { state, cancelled: false, .. } = e else { return false };
        let Some(p) = self.players.get(&id) else { return false };
        if !p.creative() {
            let mut left = p.inventory.slots[slot].clone();
            left.take(1);
            self.set_slot(id, slot, left);
        }
        self.set_block(dim, pos, state);
        placed(self, id, dim, pos, state, &item);
        true
    }

    /// Would the block's collision shape overlap a player or mob?
    fn blocked_by_entity(&self, dim: gourd_world::Dim, pos: BlockPos, state: State) -> bool {
        let boxes = gourd_data::shape(info(state).collision);
        let o = [pos.0 as f64, pos.1 as f64, pos.2 as f64];
        let solid = |b: &crate::entity::Body| {
            let (w, h) = (b.ty().width / 2.0 - 1e-4, b.ty().height - 1e-4);
            let (min, max) = ([b.pos[0] - w, b.pos[1] + 1e-4, b.pos[2] - w], [b.pos[0] + w, b.pos[1] + h, b.pos[2] + w]);
            boxes.iter().any(|s| (0..3).all(|i| o[i] + s.min[i] < max[i] && o[i] + s.max[i] > min[i]))
        };
        self.players.values().any(|p| p.body.dim == dim && !p.dead && p.gamemode != GameMode::Spectator && solid(&p.body))
            || self.world(dim).entities.values().any(|e| matches!(e.kind, crate::entity::Kind::Mob(_)) && solid(&e.body))
    }

    pub fn use_item(&mut self, id: EntityId, hand: i32, seq: i32) {
        self.acknowledge(id, seq);
        if self.allowed(Event::UseItem { player: id, hand, cancelled: false }) {
            crate::survival::use_item(self, id, hand);
        } else {
            self.send_inventory(id);
        }
    }
    pub fn interact_entity(&mut self, id: EntityId, target: EntityId, hand: i32) {
        let (Some(p), Some(t)) = (self.players.get(&id), self.body(target)) else { return };
        if crate::entity::distance(p.body.eye(), t.pos) <= REACH + 2.0 && self.allowed(Event::InteractEntity { player: id, target, cancelled: false })
        {
            crate::mobs::interact(self, id, target, hand);
        }
    }
}

/// Which state a block gets when placed, `None` if it can't go there. TODO(blocks): every orientation rule
fn placement_state(_s: &Server, _id: EntityId, block: &gourd_data::Block, _pos: BlockPos, face: usize, _cursor: [f32; 3]) -> Option<State> {
    let axis = ["y", "y", "z", "z", "x", "x"][face];
    Some(gourd_data::with(block.default, "axis", axis))
}
/// Right click on a block (doors, buttons, chests...). True if it did something. TODO(blocks, containers)
fn use_block(s: &mut Server, id: EntityId, dim: gourd_world::Dim, pos: BlockPos, _face: usize, _cursor: [f32; 3]) -> bool {
    crate::containers::open_block(s, id, dim, pos)
}
/// After a player placed a block (second half of doors, block entities from item data...). TODO(blocks)
fn placed(_s: &mut Server, _id: EntityId, _dim: gourd_world::Dim, _pos: BlockPos, _state: State, _item: &gourd_protocol::ItemStack) {}
