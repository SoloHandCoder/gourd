//! Player hands: digging, placing, using items.
use crate::blocks::{offset, shape, usage};
use crate::entity::EntityId;
use crate::events::Event;
use crate::player::{GameMode, Player};
use crate::server::Server;
use crate::stats::attribute;
use gourd_data::{State, attribute as attr, flag, info, packet::play_s2c as s2c};
use gourd_protocol::Packet;
use gourd_world::BlockPos;

impl Server {
    fn in_reach(&self, id: EntityId, pos: BlockPos) -> bool {
        let Some(p) = self.players.get(&id).filter(|p| !p.dead) else { return false };
        let (eye, low) = (p.body.eye(), [pos.0 as f64, pos.1 as f64, pos.2 as f64]);
        let nearest = std::array::from_fn(|i| eye[i].clamp(low[i], low[i] + 1.0));
        // clients add the half block in creative mode; the rest is slack for latency
        let slack = if p.creative() { 1.5 } else { 1.0 };
        crate::entity::distance(eye, nearest) <= attribute(&p.body, attr::BLOCK_INTERACTION_RANGE) + slack
    }
    fn acknowledge(&mut self, id: EntityId, seq: i32) {
        if let Some(p) = self.players.get_mut(&id) {
            p.ack = Some(p.ack.unwrap_or(0).max(seq));
        }
    }
    /// 0 start digging, 1 other face, 2 abort, 3 finish, 4 drop stack, 5 drop item, 6 release use item, 7 cancel use, 8 swap hands, 9 stab
    pub fn player_action(&mut self, id: EntityId, action: i32, pos: BlockPos, _face: usize, seq: i32) {
        let Some(p) = self.players.get_mut(&id) else { return };
        if p.gamemode == GameMode::Spectator && !matches!(action, 0 | 3) {
            return self.send_inventory(id);
        }
        match action {
            0 | 3 => {
                self.acknowledge(id, seq);
                let p = &self.players[&id];
                let dim = p.body.dim;
                if !self.in_reach(id, pos) || matches!(p.gamemode, GameMode::Spectator | GameMode::Adventure) {
                    return self.resend(id, pos);
                }
                if action == 0 && !self.allowed(Event::HitBlock { player: id, pos, cancelled: false }) {
                    return self.resend(id, pos);
                }
                // a plugin may have sent the player to another world
                let Some(p) = self.players.get(&id).filter(|p| p.body.dim == dim) else { return };
                if p.creative() && action == 0 {
                    self.break_block(id, pos);
                } else {
                    if action == 0 {
                        crate::redstone::punch(self, dim, pos);
                        if gourd_data::block_of(self.block(dim, pos)).name == "note_block" {
                            crate::progress::count(self, id, "play_noteblock", 1);
                        }
                    }
                    crate::survival::dig(self, id, pos, action == 3);
                }
            }
            2 => p.digging = None,
            4 | 5 => {
                let slot = p.inventory.hand_slot(0);
                let n = if action == 4 { i32::MAX } else { 1 };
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
                self.throw_item(id, item);
            }
            6 => crate::survival::release_item(self, id),
            7 => crate::using::stop(self, id),
            9 => crate::combat::stab(self, id),
            8 => {
                p.vitals.using = None;
                if !crate::plugins::hooks::swap_hands(self, id) {
                    return self.send_inventory(id);
                }
                let Some(p) = self.players.get_mut(&id) else { return };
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
            p.send(Packet::new(s2c::BLOCK_UPDATE).pos(pos).varint(s as i32));
            // the client forgot the text of a sign it thought was gone
            let be = self.world(p.body.dim).chunk_at(pos).and_then(|c| c.block_entities.get(&pos));
            if let Some((be, nbt)) = be.and_then(|b| Some((b, b.client_nbt()?))) {
                p.send(Packet::new(s2c::BLOCK_ENTITY_DATA).pos(pos).varint(be.kind as i32).nbt(&nbt));
            }
        }
    }
    /// The same for a click that may have used up an item.
    fn refuse_click(&mut self, id: EntityId, pos: BlockPos, face: usize) {
        self.resend(id, pos);
        self.resend(id, offset(pos, face));
        self.send_inventory(id);
    }
    /// Breaks a block as a player, with event, effects and drops. False if it was refused.
    pub fn break_block(&mut self, id: EntityId, pos: BlockPos) -> bool {
        let dim = self.players[&id].body.dim;
        let state = self.block(dim, pos);
        if info(state).is(flag::AIR) {
            return false;
        }
        let kept = crate::command_block::protected(state) && !crate::command_block::allowed(&self.players[&id]);
        if kept || !self.world(dim).border.has(pos) {
            self.resend(id, pos);
            return false;
        }
        let mut e = Event::BlockBreak { player: id, pos, state, cancelled: false };
        let breaking = crate::plugins::Breaking { player: id, dim, pos, state, drops: None, xp: None };
        let outer = self.plugins.breaking.replace(breaking);
        self.fire(&mut e);
        let breaking = std::mem::replace(&mut self.plugins.breaking, outer);
        // a plugin may have changed the block; the old one must not drop anything then
        if matches!(e, Event::BlockBreak { cancelled: true, .. }) || !self.players.contains_key(&id) || self.block(dim, pos) != state {
            self.resend(id, pos);
            return false;
        }
        // broken or replaced by a plugin already, or the player is far away now
        if self.players[&id].body.dim != dim || self.block(dim, pos) != state {
            self.resend(id, pos);
            return false;
        }
        if self.players[&id].creative() {
            crate::containers::creative_break(self, dim, pos, state);
        }
        let state = crate::devices::crack(self, id, dim, pos, state);
        crate::loot::block_broken(self, id, dim, pos, state, breaking.map_or((None, None), |b| (b.drops, b.xp)));
        // in creative mode the other half of a door or bed must not drop anything
        let half = shape::other_half(state).map(|f| offset(pos, f)).filter(|q| shape::same_block(self.block(dim, *q), state));
        if let Some(q) = half.filter(|_| self.players.get(&id).is_some_and(|p| p.creative())) {
            let old = self.block(dim, q);
            self.world_mut(dim).set_raw(q, shape::fluid_of(old));
            self.set_block(dim, pos, shape::fluid_of(state));
            crate::blocks::block_changed(self, dim, q, old, shape::fluid_of(old));
        } else {
            self.set_block(dim, pos, shape::fluid_of(state));
        }
        self.level_event(dim, pos, 2001, state as i32, Some(id));
        crate::devices::vibration::emit_on(self, dim, gourd_data::game_event::BLOCK_DESTROY, crate::blocks::center(pos), Some(id), state);
        true
    }

    pub fn use_item_on(&mut self, id: EntityId, hand: i32, pos: BlockPos, face: usize, cursor: [f32; 3], seq: i32) {
        self.acknowledge(id, seq);
        let Some(p) = self.players.get(&id) else { return };
        let (dim, target) = (p.body.dim, offset(pos, face));
        // clicks are on the block, or close to it for a few odd shapes
        let on_block = cursor.iter().all(|c| (c - 0.5).abs() < 1.000_000_1);
        if !on_block || !self.in_reach(id, pos) || p.gamemode == GameMode::Spectator || !self.world(dim).border.has(pos) {
            self.resend(id, pos);
            return self.resend(id, target);
        }
        let mut e = Event::Interact { player: id, pos, cancelled: false };
        self.fire(&mut e);
        // a plugin may also have sent the player to another world
        let Some(p) = self.players.get(&id).filter(|p| !e.is_cancelled() && p.body.dim == dim) else {
            return self.refuse_click(id, pos, face);
        };
        let holds = (0..2).any(|h| !p.inventory.slots[p.inventory.hand_slot(h)].is_empty());
        let before = self.block(dim, pos);
        let held = p.inventory.slots[p.inventory.hand_slot(hand)].clone();
        let block_did = !(p.sneaking && holds) && usage::use_on(self, id, hand, dim, pos, face, cursor);
        let mut refused = false;
        let item_did = !block_did
            && (usage::item_on_block(self, id, hand, dim, pos, face)
                || crate::maps::use_on(self, id, hand, pos)
                || crate::devices::use_entity_item(self, id, hand, pos, face)
                || crate::mobs::use_item_on_block(self, id, hand, pos, face)
                || crate::bosses::crystal::place(self, id, hand, pos)
                || self.place_block(id, hand, pos, face, cursor, &mut refused)
                || crate::using::use_on(self, id, hand, pos, face, cursor));
        if refused {
            return self.refuse_click(id, pos, face);
        }
        if item_did {
            crate::progress::used_on(self, id, &held, pos);
        }
        if !block_did && !item_did {
            self.resend(id, pos);
            self.resend(id, target);
        } else if self.block(dim, pos) != before {
            crate::devices::vibration::emit(self, dim, gourd_data::game_event::BLOCK_CHANGE, crate::blocks::center(pos), Some(id));
        }
    }

    /// True if the click is over, also if a plugin `refused` it.
    fn place_block(&mut self, id: EntityId, hand: i32, clicked: BlockPos, face: usize, cursor: [f32; 3], refused: &mut bool) -> bool {
        let p = &self.players[&id];
        let dim = p.body.dim;
        let slot = p.inventory.hand_slot(hand);
        let item = p.inventory.slots[slot].clone();
        // lily pads find their place on the water in `item_in_air`
        let floats = matches!(item.id, gourd_data::item::LILY_PAD | gourd_data::item::FROGSPAWN);
        if item.is_empty() || floats || p.gamemode == GameMode::Adventure {
            return false;
        }
        let Some(block) = gourd_data::block_for_item(item.id) else { return false };
        let Some((pos, state)) = usage::placement(self, id, block, clicked, face, cursor) else { return false };
        let state = crate::devices::with_item_state(state, &item);
        if crate::command_block::protected(state) && !crate::command_block::allowed(p) || self.blocked_by_entity(dim, pos, state) {
            return false;
        }
        let mut e = Event::BlockPlace { player: id, pos, state, cancelled: false };
        self.fire(&mut e);
        // a plugin may have taken the item away, or sent the player to another world
        let held = |p: &&Player| p.body.dim == dim && p.inventory.hand_slot(hand) == slot && p.inventory.slots[slot].stacks_with(&item);
        let Some(p) = self.players.get(&id).filter(|p| !e.is_cancelled() && held(p)) else {
            *refused = true;
            return true;
        };
        if !p.creative() {
            let mut left = p.inventory.slots[slot].clone();
            left.take(1);
            if item.id == gourd_data::item::POWDER_SNOW_BUCKET {
                left = gourd_protocol::ItemStack::new(gourd_data::item::BUCKET, 1);
            }
            self.set_slot(id, slot, left);
        }
        usage::put(self, dim, pos, state);
        usage::placed(self, id, dim, pos, state);
        crate::devices::placed(self, dim, pos, &item);
        crate::devices::vibration::emit_on(self, dim, gourd_data::game_event::BLOCK_PLACE, crate::blocks::center(pos), Some(id), state);
        crate::progress::placed(self, id, &item, pos);
        crate::bosses::skull_placed(self, dim, pos);
        true
    }

    /// Would the block's collision shape overlap a player or mob?
    fn blocked_by_entity(&self, dim: gourd_world::Dim, pos: BlockPos, state: State) -> bool {
        let boxes = gourd_data::shape(info(state).collision);
        let o = [pos.0 as f64, pos.1 as f64, pos.2 as f64];
        let solid = |b: &crate::entity::Body| {
            let (w, h) = (b.ty().width * b.scale / 2.0 - 1e-4, b.ty().height * b.scale - 1e-4);
            let (min, max) = ([b.pos[0] - w, b.pos[1] + 1e-4, b.pos[2] - w], [b.pos[0] + w, b.pos[1] + h, b.pos[2] + w]);
            boxes.iter().any(|s| (0..3).all(|i| o[i] + s.min[i] < max[i] && o[i] + s.max[i] > min[i]))
        };
        self.players.values().any(|p| p.body.dim == dim && !p.dead && p.gamemode != GameMode::Spectator && solid(&p.body))
            || self.world(dim).entities.values().any(|e| matches!(e.kind, crate::entity::Kind::Mob(_)) && solid(&e.body))
    }

    pub fn use_item(&mut self, id: EntityId, hand: i32, seq: i32) {
        self.acknowledge(id, seq);
        if !self.allowed(Event::UseItem { player: id, hand, cancelled: false }) {
            return self.send_inventory(id);
        }
        let Some(held) = self.players.get(&id).map(|p| p.inventory.slots[p.inventory.hand_slot(hand)].id) else { return };
        if crate::mobs::use_item(self, id, hand) || usage::item_in_air(self, id, hand) || crate::maps::use_empty(self, id, hand) {
            crate::progress::used(self, id, held);
        } else {
            crate::survival::use_item(self, id, hand);
        }
    }
    /// `height` is where the target was clicked, above its feet.
    pub fn interact_entity(&mut self, id: EntityId, target: EntityId, hand: i32, height: f64) {
        let (Some(p), Some(t)) = (self.players.get(&id), self.body(target)) else { return };
        if t.dim != p.body.dim || !self.sees(id, target) || !crate::combat::in_reach(p, &crate::physics::body_box(t)) {
            return;
        }
        let held = p.inventory.slots[p.inventory.hand_slot(hand)].clone();
        if !self.allowed(Event::InteractEntity { player: id, target, cancelled: false }) {
            return self.send_inventory(id); // the client thinks that it fed or named it
        }
        if crate::devices::interact(self, id, target, hand, height) || crate::mobs::interact(self, id, target, hand) {
            let facts = crate::progress::Facts { item: Some(&held), entity: Some(target), ..Default::default() };
            crate::progress::trigger(self, id, "player_interacted_with_entity", facts);
        }
    }
}
