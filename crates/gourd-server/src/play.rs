//! Dispatches packets of players in the world.
use crate::entity::EntityId;
use crate::events::Event;
use crate::player::GameMode;
use crate::server::Server;
use anyhow::{Result, ensure};
use gourd_data::packet::play_c2s as c2s;
use gourd_data::{metadata, packet::play_s2c as s2c};
use gourd_protocol::{ItemStack, Packet, Reader};

/// Packets that do something in the world, which takes somebody who is alive.
fn needs_hands(packet: i32) -> bool {
    matches!(
        packet,
        c2s::ATTACK
            | c2s::BUNDLE_ITEM_SELECTED
            | c2s::CONTAINER_BUTTON_CLICK
            | c2s::CONTAINER_CLICK
            | c2s::CONTAINER_SLOT_STATE_CHANGED
            | c2s::EDIT_BOOK
            | c2s::INTERACT
            | c2s::MOVE_VEHICLE
            | c2s::PADDLE_BOAT
            | c2s::PICK_ITEM_FROM_BLOCK
            | c2s::PICK_ITEM_FROM_ENTITY
            | c2s::PLACE_RECIPE
            | c2s::PLAYER_ACTION
            | c2s::PLAYER_COMMAND
            | c2s::PUNCH
            | c2s::RENAME_ITEM
            | c2s::SELECT_TRADE
            | c2s::SET_BEACON
            | c2s::SET_CREATIVE_MODE_SLOT
            | c2s::SIGN_UPDATE
            | c2s::USE_ITEM
            | c2s::USE_ITEM_ON
    )
}

impl Server {
    pub fn handle_packet(&mut self, id: EntityId, data: &[u8]) -> Result<()> {
        let mut r = Reader::new(data);
        let packet = r.varint()?;
        let Some(p) = self.players.get_mut(&id) else { return Ok(()) };
        if needs_hands(packet) {
            let absent = p.dead || p.credits;
            // spectators may click, which only shows them things; blocks they clicked must be sent again
            let looks = p.gamemode == GameMode::Spectator
                && (matches!(packet, c2s::USE_ITEM | c2s::EDIT_BOOK | c2s::SIGN_UPDATE | c2s::SET_BEACON | c2s::SELECT_TRADE)
                    || matches!(packet, c2s::PICK_ITEM_FROM_BLOCK | c2s::PICK_ITEM_FROM_ENTITY));
            if absent || looks {
                return Ok(());
            }
        }
        match packet {
            c2s::ACCEPT_TELEPORTATION => {
                if p.teleport == Some(r.varint()?) {
                    p.teleport = None;
                }
            }
            c2s::MOVE_PLAYER_POS | c2s::MOVE_PLAYER_POS_ROT | c2s::MOVE_PLAYER_ROT | c2s::MOVE_PLAYER_STATUS_ONLY => {
                let pos = matches!(packet, c2s::MOVE_PLAYER_POS | c2s::MOVE_PLAYER_POS_ROT);
                let pos = if pos { Some([r.f64()?, r.f64()?, r.f64()?]) } else { None };
                let rot = matches!(packet, c2s::MOVE_PLAYER_ROT | c2s::MOVE_PLAYER_POS_ROT);
                let rot = if rot { Some((r.f32()?, r.f32()?)) } else { None };
                self.player_moved(id, pos, rot, r.u8()? & 1 != 0)?;
            }
            c2s::KEEP_ALIVE => {
                let k = r.i64()?;
                self.keep_alive_reply(id, k);
            }
            // the network graph of the debug screen
            c2s::PING_REQUEST => {
                let time = r.i64()?;
                p.send(Packet::new(s2c::PONG_RESPONSE).i64(time));
            }
            c2s::CHUNK_BATCH_RECEIVED => {
                let rate = r.f32()?;
                p.batches_in_flight = (p.batches_in_flight - 1).max(0);
                p.chunk_rate = if rate.is_finite() { rate.clamp(0.1, 64.0) } else { 1.0 };
            }
            c2s::CLIENT_INFORMATION => {
                let (brand, channels) = (std::mem::take(&mut p.info.brand), std::mem::take(&mut p.info.channels));
                p.info = crate::net::ClientInfo { brand, channels, ..crate::net::ClientInfo::read(&mut r)? };
                p.view_distance = p.info.view_distance.clamp(2, self.config.view_distance);
                let skin = p.info.skin_parts;
                p.body.meta.set(metadata::AVATAR_DATA_PLAYER_MODE_CUSTOMISATION, |m| m.u8(skin));
            }
            c2s::CUSTOM_PAYLOAD => crate::plugins::connections::payload(self, id, &mut r)?,
            c2s::PLAYER_ABILITIES => {
                let fly = r.u8()? & 2 != 0;
                let allowed = p.may_fly();
                if fly != p.flying && (!allowed || !self.allowed(Event::ToggleFlight { player: id, flying: fly, cancelled: false })) {
                    self.players.get(&id).into_iter().for_each(|p| p.send_abilities());
                } else if let Some(p) = self.players.get_mut(&id) {
                    p.flying = fly;
                }
            }
            c2s::PLAYER_INPUT => {
                let i = r.u8()?;
                p.input = i;
                let was = std::mem::replace(&mut p.sneaking, i & 32 != 0);
                let sneak = p.sneaking;
                p.body.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 1, sneak);
                if sneak != was {
                    self.fire(&mut Event::Sneak { player: id, sneaking: sneak });
                }
            }
            c2s::PLAYER_COMMAND => {
                r.varint()?;
                self.player_command(id, r.varint()?, r.varint()?);
            }
            c2s::PUNCH => {
                p.viewer.active();
                p.vitals.swing = 0;
                self.send_watchers(id, Packet::new(s2c::SWING_ANIMATION).varint(id).varint(0).varint(1).varint(6), false);
                self.fire(&mut Event::Swing { player: id });
            }
            c2s::CHAT => {
                p.viewer.active();
                let m = r.string(256)?.to_owned();
                if self.may_talk(id, &m, false) {
                    self.chat(id, m);
                }
            }
            c2s::CHAT_COMMAND | c2s::CHAT_COMMAND_SIGNED => {
                p.viewer.active();
                let c = r.string(32767)?.to_owned();
                if self.may_talk(id, &c, true) {
                    self.player_ran_command(id, c);
                }
            }
            c2s::COMMAND_SUGGESTION => {
                p.guard.question = Some((r.varint()?, r.string(32500)?.to_owned()));
            }
            // F3+F4 and F3+N
            c2s::CHANGE_GAME_MODE => {
                if let Some(mode) = GameMode::from_id(r.varint()?) {
                    self.menu_command(id, &format!("gamemode {}", mode.name()));
                }
            }
            c2s::CHANGE_DIFFICULTY => {
                if let Some(d) = usize::try_from(r.varint()?).ok().and_then(|d| crate::config::DIFFICULTIES.get(d)) {
                    self.menu_command(id, &format!("difficulty {d}"));
                }
            }
            c2s::SET_GAME_RULE => {
                for _ in 0..r.varint()?.min(256) {
                    let rule = gourd_data::name_of("game_rule", r.varint()? as u16);
                    let value = r.string(64)?;
                    if !rule.is_empty() && value.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
                        self.menu_command(id, &format!("gamerule {rule} {value}"));
                    }
                }
            }
            // the menu of spectators
            c2s::TELEPORT_TO_ENTITY => {
                let to = r.uuid()?;
                let bodies = self.worlds.iter().flat_map(|w| w.entities.values()).map(|e| &e.body);
                let found = self.players.values().map(|p| &p.body).chain(bodies).find(|b| b.uuid == to);
                if let Some((dim, pos, yaw, pitch)) = found.map(|b| (b.dim, b.pos, b.yaw, b.pitch))
                    && self.players[&id].gamemode == GameMode::Spectator
                {
                    self.change_dim(id, dim, pos);
                    self.teleport(id, pos, yaw, pitch);
                }
            }
            // a spectator clicked on somebody
            c2s::SPECTATOR_ACTION => {
                let target = r.varint()?.wrapping_sub(1);
                let (dim, eye) = (p.body.dim, p.body.pos);
                let near = |b: &crate::entity::Body| b.dim == dim && crate::entity::distance(b.pos, eye) < 10.0;
                if p.gamemode == GameMode::Spectator && target != id && self.body(target).is_some_and(near) {
                    crate::viewer::spectate(self, id, Some(target));
                }
            }
            c2s::SET_COMMAND_BLOCK => crate::command_block::edit(self, id, &mut r)?,
            c2s::SET_COMMAND_MINECART => crate::command_block::edit_cart(self, id, &mut r)?,
            c2s::SIGN_UPDATE => {
                let pos = r.pos()?;
                let lines = [r.string(384)?, r.string(384)?, r.string(384)?, r.string(384)?];
                crate::blocks::signs::update(self, id, pos, lines, r.varint()? == 1);
            }
            c2s::EDIT_BOOK => crate::devices::tools::edit_book(self, id, &mut r)?,
            c2s::SET_BEACON => crate::devices::beacon::choose(self, id, &mut r)?,
            c2s::PICK_ITEM_FROM_BLOCK => {
                let pos = r.pos()?;
                crate::blocks::usage::pick_block(self, id, pos);
            }
            c2s::PICK_ITEM_FROM_ENTITY => {
                let target = r.varint()?;
                crate::devices::pick_entity(self, id, target);
            }
            c2s::SET_CARRIED_ITEM => {
                let s = r.u16()?;
                ensure!(s < 9, "bad hotbar slot");
                p.inventory.selected = s as usize;
                self.held_item_changed(id);
                self.fire(&mut Event::HotbarChange { player: id, slot: s as u8 });
            }
            c2s::SET_CREATIVE_MODE_SLOT => {
                let (slot, item) = (r.i16()?, ItemStack::read_delimited(&mut r)?);
                self.creative_slot(id, slot, item);
            }
            c2s::PLAYER_ACTION => {
                let (action, pos, face, seq) = (r.varint()?, r.pos()?, r.u8()?, r.varint()?);
                self.player_action(id, action, pos, face as usize % 6, seq);
            }
            c2s::USE_ITEM_ON => {
                let hand = r.varint()?;
                let pos = r.pos()?;
                let face = r.varint()?.rem_euclid(6) as usize;
                let cursor = [r.f32()?, r.f32()?, r.f32()?];
                let (_inside, _border, seq) = (r.bool()?, r.bool()?, r.varint()?);
                self.use_item_on(id, hand, pos, face, cursor, seq);
            }
            c2s::USE_ITEM => {
                let (hand, seq, yaw, pitch) = (r.varint()?, r.varint()?, r.f32()?, r.f32()?);
                if yaw.is_finite() && pitch.is_finite() {
                    (p.body.yaw, p.body.pitch) = (yaw, pitch.clamp(-90.0, 90.0));
                }
                self.use_item(id, hand, seq);
            }
            c2s::INTERACT => {
                let (target, hand) = (r.varint()?, r.varint()?);
                let height = r.lp_vec3()?[1];
                self.interact_entity(id, target, hand, height);
            }
            c2s::ATTACK => {
                let target = r.varint()?;
                if self.sees(id, target) && !crate::mobs::attack_vehicle(self, id, target) {
                    crate::combat::player_attack(self, id, target);
                }
            }
            c2s::MOVE_VEHICLE => {
                let (pos, yaw, pitch) = ([r.f64()?, r.f64()?, r.f64()?], r.f32()?, r.f32()?);
                crate::mobs::move_vehicle(self, id, pos, yaw, pitch, r.bool()?);
            }
            c2s::PADDLE_BOAT => {
                let (left, right) = (r.bool()?, r.bool()?);
                crate::mobs::paddle(self, id, left, right);
            }
            c2s::SELECT_TRADE => {
                let i = r.varint()?;
                crate::containers::select_trade(self, id, i);
            }
            c2s::CLIENT_COMMAND => match r.varint()? {
                0 if p.credits => crate::portals::credits_done(self, id),
                0 => crate::survival::respawn(self, id),
                1 => crate::progress::send_stats(self, id),
                2 if p.op_level >= 2 => {
                    let all = crate::rules::Rules::ALL.iter().filter_map(|(name, _)| Some((name, self.rules.get(name)?)));
                    let all: Vec<_> = all.collect();
                    let packet = Packet::new(s2c::GAME_RULE_VALUES);
                    p.send(packet.list(all.into_iter(), |p, (name, value)| p.string(&format!("minecraft:{name}")).string(&value)));
                }
                _ => {}
            },
            c2s::SEEN_ADVANCEMENTS => crate::progress::seen(self, id, &mut r)?,
            c2s::RECIPE_BOOK_CHANGE_SETTINGS => {
                crate::progress::recipes::set_page(self, id, r.varint()?, r.bool()?, r.bool()?);
            }
            c2s::RECIPE_BOOK_SEEN_RECIPE => {
                crate::progress::recipes::seen(self, id, r.varint()?);
            }
            c2s::CONTAINER_CLICK
            | c2s::CONTAINER_CLOSE
            | c2s::CONTAINER_BUTTON_CLICK
            | c2s::CONTAINER_SLOT_STATE_CHANGED
            | c2s::BUNDLE_ITEM_SELECTED
            | c2s::PLACE_RECIPE
            | c2s::RENAME_ITEM => {
                if packet == c2s::CONTAINER_CLICK && !crate::plugins::allow_click(self, id, Reader::new(r.data))? {
                    self.send_inventory(id);
                    return Ok(());
                }
                crate::containers::packet(self, id, packet, &mut r)?;
            }
            _ => {} // everything else is optional or purely informational
        }
        Ok(())
    }

    fn player_moved(&mut self, id: EntityId, pos: Option<[f64; 3]>, rot: Option<(f32, f32)>, on_ground: bool) -> Result<()> {
        let Some(p) = self.players.get(&id) else { return Ok(()) };
        if p.teleport.is_some() || p.dead || p.credits {
            return Ok(());
        }
        let from = p.body.pos;
        // passengers go where their vehicle goes
        let to = pos.filter(|_| p.body.vehicle.is_none()).unwrap_or(from);
        let (yaw, pitch) = rot.unwrap_or((p.body.yaw, p.body.pitch));
        ensure!(to.iter().all(|c| c.is_finite() && c.abs() < 3.2E7) && yaw.is_finite() && pitch.is_finite(), "invalid movement");
        // in bed only the head turns
        let to = if p.vitals.sleeping.is_some() { from } else { to };
        if pos.is_some() && p.body.vehicle.is_none() && p.vitals.sleeping.is_none() && !crate::guard::player_moves(self, id, to) {
            self.put_back(id, yaw, pitch);
            return Ok(());
        }
        if to != from {
            let mut e = Event::Move { player: id, from, to, cancelled: false };
            self.fire(&mut e);
            if let Event::Move { cancelled: true, .. } = e {
                self.put_back(id, yaw, pitch);
                return Ok(());
            }
        }
        let Some(p) = self.players.get_mut(&id) else { return Ok(()) };
        // a plugin may have teleported the player from the event
        if p.teleport.is_some() {
            return Ok(());
        }
        (p.body.pos, p.body.yaw, p.body.pitch, p.body.head_yaw) = (to, yaw, pitch.clamp(-90.0, 90.0), yaw);
        p.body.on_ground = on_ground;
        if on_ground {
            let (dim, fell) = (p.body.dim, p.body.fall_distance + (from[1] - to[1]).max(0.0));
            crate::blocks::stepped_on(self, id, dim, to, fell);
        }
        crate::survival::moved(self, id, from, to, on_ground);
        Ok(())
    }

    /// Refuses a movement. Whoever is falling goes on falling.
    fn put_back(&mut self, id: EntityId, yaw: f32, pitch: f32) {
        let Some((pos, fallen)) = self.players.get(&id).map(|p| (p.body.pos, p.body.fall_distance)) else { return };
        self.teleport(id, pos, yaw, pitch);
        if let Some(p) = self.players.get_mut(&id) {
            p.body.fall_distance = fallen;
        }
    }
    /// Throws out players who flood the chat or send what can't be typed. Operators may write as much as they like.
    /// Does what somebody chose in a menu that only operators have, with the same rights and messages as the command.
    fn menu_command(&mut self, id: EntityId, line: &str) {
        if self.players.get(&id).is_some_and(|p| p.op_level >= 2) {
            crate::commands::run(self, crate::commands::Source::Player(id), line);
        }
    }

    fn may_talk(&mut self, id: EntityId, text: &str, command: bool) -> bool {
        let Some(p) = self.players.get_mut(&id) else { return false };
        let count = if command { &mut p.guard.commands } else { &mut p.guard.chat };
        let why = if !crate::guard::typeable(text) {
            "multiplayer.disconnect.illegal_characters"
        } else if p.op_level == 0 && !count.allow(crate::guard::TALK_LIMIT) {
            "disconnect.spam"
        } else {
            return true;
        };
        self.kick(id, gourd_protocol::Text::translate(why, []));
        false
    }

    fn player_command(&mut self, id: EntityId, action: i32, _data: i32) {
        let Some(p) = self.players.get_mut(&id) else { return };
        // 0 leave bed, 1 start sprinting, 2 stop sprinting, 3/4 riding jump, 5 vehicle inventory, 6 elytra
        match action {
            1 | 2 => {
                p.sprinting = action == 1;
                p.body.meta.set_bit(metadata::ENTITY_DATA_SHARED_FLAGS_ID, 3, action == 1);
                crate::plugins::hooks::sprint(self, id, action == 1);
            }
            _ => crate::survival::player_command(self, id, action),
        }
    }
}
