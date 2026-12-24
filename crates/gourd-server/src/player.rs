//! Connected players: joining, leaving, teleporting, game modes.
use crate::auth::Profile;
use crate::entity::{Body, EntityId, Vec3};
use crate::events::Event;
use crate::inventory::Inventory;
use crate::net::{ClientInfo, Conn, write_profile};
use crate::server::Server;
use gourd_data::fast::HashSet;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{entity, metadata};
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_world::{ChunkPos, Dim};
use std::sync::atomic::Ordering;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameMode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}
impl GameMode {
    pub const NAMES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
    pub fn from_id(i: i32) -> Option<Self> {
        [Self::Survival, Self::Creative, Self::Adventure, Self::Spectator].get(usize::try_from(i).ok()?).copied()
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::from_id(Self::NAMES.iter().position(|n| *n == s)? as i32)
    }
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

pub struct Player {
    pub conn: Conn,
    pub profile: Profile,
    pub info: ClientInfo,
    pub body: Body,
    pub gamemode: GameMode,
    /// 0 for normal players, 4 for operators.
    pub op_level: i32,
    pub flying: bool,
    /// Allowed to fly in any game mode, set by plugins.
    pub fly_allowed: bool,
    /// `leave` is at work; stops plugins from starting it again.
    pub leaving: bool,
    /// Factors, 1 is normal.
    pub fly_speed: f32,
    pub walk_speed: f32,
    pub sneaking: bool,
    pub sprinting: bool,
    /// Movement keys: 1 forward, 2 back, 4 left, 8 right, 16 jump, 32 sneak, 64 sprint.
    pub input: u8,
    pub inventory: Inventory,
    /// Open container, see `containers.rs`.
    pub menu: Option<crate::containers::Menu>,
    /// What the client knows about its slots.
    pub sync: crate::containers::Sync,
    pub ender_chest: Vec<ItemStack>,
    /// Decides what enchanting tables offer; changes with every enchantment.
    pub enchant_seed: i32,
    /// Health, hunger, experience, effects: see `survival.rs`.
    pub vitals: crate::survival::Vitals,
    /// Keeps an eye on what the client sends, see `guard.rs`.
    pub guard: crate::guard::Guard,
    /// Things shown to this player only, see `viewer.rs`.
    pub viewer: crate::viewer::Viewer,
    /// Advancements, statistics, known recipes.
    pub progress: crate::progress::Progress,
    /// On the death screen.
    pub dead: bool,
    /// Watching the end credits, out of the world meanwhile.
    pub credits: bool,
    /// Has left the End through its portal before.
    pub seen_credits: bool,
    /// Block being mined: position, start tick.
    pub digging: Option<(gourd_world::BlockPos, u64)>,
    /// Latency in milliseconds.
    pub ping: i32,
    /// How close the warden is, see `devices/sculk.rs`.
    pub warnings: crate::devices::sculk::Warnings,
    /// What was last read or written, see `playerdata.rs`.
    pub saved: gourd_protocol::Nbt,
    /// Was here before.
    pub returned: bool,

    // chunk streaming
    pub view_distance: i32,
    pub chunks: HashSet<ChunkPos>,
    pub wanted: Vec<ChunkPos>,
    pub chunk_center: Option<(Dim, ChunkPos, i32)>,
    pub batches_in_flight: i32,
    pub chunk_rate: f32,

    // connection state
    pub teleport: Option<i32>,
    next_teleport: i32,
    /// Highest block change sequence to acknowledge this tick.
    pub ack: Option<i32>,
    keep_alive: Option<(i64, Instant)>,
}

pub fn disconnect_packet(t: &Text) -> Packet {
    Packet::new(s2c::DISCONNECT).text(t)
}

impl Player {
    /// Has moved to another chunk or still waits for some.
    pub(crate) fn wants_chunks(&self) -> bool {
        !self.wanted.is_empty() || self.chunk_center != Some((self.body.dim, self.body.chunk(), self.view_distance))
    }
    pub fn send(&self, p: Packet) {
        self.conn.send(p);
    }
    pub fn message(&self, t: impl Into<Text>) {
        self.send(Packet::new(s2c::SYSTEM_CHAT).text(&t.into()).bool(false));
    }
    pub fn creative(&self) -> bool {
        self.gamemode == GameMode::Creative
    }
    pub fn can_be_hurt(&self) -> bool {
        matches!(self.gamemode, GameMode::Survival | GameMode::Adventure) && !self.dead && !self.credits
    }
    pub fn invulnerable(&self) -> bool {
        matches!(self.gamemode, GameMode::Creative | GameMode::Spectator)
    }
    pub fn may_fly(&self) -> bool {
        self.fly_allowed || matches!(self.gamemode, GameMode::Creative | GameMode::Spectator)
    }
    pub fn send_abilities(&self) {
        let fly = self.may_fly();
        let flags = (!matches!(self.gamemode, GameMode::Survival | GameMode::Adventure)) as u8
            | (self.flying as u8) << 1
            | (fly as u8) << 2
            | (self.creative() as u8) << 3;
        self.send(Packet::new(s2c::PLAYER_ABILITIES).u8(flags).f32(0.05 * self.fly_speed).f32(0.1 * self.walk_speed));
    }
    /// The part shared by login and respawn packets.
    pub fn spawn_info(&self, p: Packet, flat: bool) -> Packet {
        let d = self.body.dim;
        p.varint(gourd_data::id_of("dimension_type", d.name()).unwrap() as i32)
            .string(&format!("minecraft:{}", d.name()))
            .varint(self.gamemode as i32)
            .varint(0) // no previous game mode
            .bool(flat)
            .bool(false) // no last death position
            .varint(self.body.portal.cooldown)
            .varint(if d == Dim::Overworld { 63 } else { 32 })
    }
}

impl Server {
    pub fn join(&mut self, conn: Conn, profile: Profile, info: ClientInfo) {
        let refuse = |t: Text| {
            conn.send(disconnect_packet(&t));
            conn.close();
        };
        if let Some(why) = self.may_join(&profile, conn.addr) {
            return refuse(why);
        }
        // only plugins can cause this; commands couldn't tell the two apart
        let same_name = |p: &Player| p.profile.uuid != profile.uuid && p.profile.name.eq_ignore_ascii_case(&profile.name);
        if self.players.values().any(same_name) {
            return refuse(Text::translate("multiplayer.disconnect.name_taken", []));
        }
        if let Some(old) = self.players.values().find(|p| p.profile.uuid == profile.uuid).map(|p| p.body.id) {
            self.kick(old, Text::translate("multiplayer.disconnect.duplicate_login", []));
        }
        let spawn = self.spawn;
        let mut body = Body::new(entity::PLAYER, Dim::Overworld, [spawn.0 as f64 + 0.5, spawn.1 as f64, spawn.2 as f64 + 0.5]);
        body.uuid = profile.uuid;
        body.meta.set(metadata::AVATAR_DATA_PLAYER_MODE_CUSTOMISATION, |p| p.u8(info.skin_parts));
        let id = body.id;
        let mut p = Player {
            conn,
            info,
            body,
            gamemode: self.default_gamemode(),
            op_level: self.level_of(profile.uuid),
            flying: false,
            fly_allowed: false,
            leaving: false,
            fly_speed: 1.0,
            walk_speed: 1.0,
            sneaking: false,
            sprinting: false,
            input: 0,
            inventory: Inventory::default(),
            menu: None,
            sync: Default::default(),
            ender_chest: vec![ItemStack::EMPTY; 27],
            enchant_seed: rand::random(),
            vitals: Default::default(),
            guard: Default::default(),
            viewer: Default::default(),
            progress: Default::default(),
            dead: false,
            credits: false,
            seen_credits: false,
            digging: None,
            ping: 0,
            warnings: Default::default(),
            saved: gourd_protocol::Nbt::Compound(vec![]),
            returned: false,
            view_distance: self.config.view_distance,
            chunks: HashSet::default(),
            wanted: vec![],
            chunk_center: None,
            batches_in_flight: 0,
            chunk_rate: 9.0,
            teleport: None,
            next_teleport: 1,
            ack: None,
            keep_alive: None,
            profile,
        };
        self.load_player(&mut p);
        p.returned = p.saved.get("Pos").is_some();
        if !p.returned {
            p.body.pos = crate::survival::spawn_place(self);
        }
        crate::progress::load(self, &mut p);
        p.view_distance = p.info.view_distance.clamp(2, self.config.view_distance);
        let name = p.profile.name.clone();
        tracing::info!("{name} joined from {}", p.conn.addr);
        self.conns.insert(p.conn.id, id);

        let login = Packet::new(s2c::LOGIN)
            .i32(id)
            .bool(false) // hardcore
            .list(Dim::ALL.iter(), |p, d| p.string(&format!("minecraft:{}", d.name())))
            .varint(self.config.max_players as i32)
            .varint(self.config.view_distance)
            .varint(self.config.simulation_distance)
            .bool(self.rules.reduced_debug_info)
            .bool(!self.rules.immediate_respawn) // death screen
            .bool(self.rules.limited_crafting);
        p.send(p.spawn_info(login, self.config.world_type == "flat").bool(self.config.online_mode).bool(false));
        p.send(Packet::new(s2c::CHANGE_DIFFICULTY).varint(self.difficulty()).bool(false));
        p.send_abilities();
        p.send(Packet::new(s2c::SET_HELD_SLOT).varint(p.inventory.selected as i32));
        crate::scoreboard::flush(self);
        self.scoreboard.full().into_iter().for_each(|k| p.send(k));
        self.ticking.packets().into_iter().for_each(|k| p.send(k));
        self.players.insert(id, p);
        self.access.known.insert(name.to_lowercase(), Some((&self.players[&id].profile).into()));
        self.update_status();
        self.broadcast(Self::player_info([&self.players[&id]]));
        self.players[&id].send(Self::player_info(self.players.values().filter(|p| self.sees(id, p.body.id))));
        self.send_world_info(id);
        let (pos, yaw, pitch) = {
            let b = &self.players[&id].body;
            (b.pos, b.yaw, b.pitch)
        };
        self.teleport(id, pos, yaw, pitch);
        self.send_inventory(id);
        self.players[&id].conn.send_bytes(crate::crafting::JOIN_PACKET.clone());
        crate::progress::recipes::send_all(self, id);
        crate::commands::send_tree(self, id);
        crate::survival::send_all(self, id);
        crate::mobs::restore_vehicle(self, id);
        let mut e = Event::Join { player: id, message: Some(Text::translate("multiplayer.player.joined", [name.into()]).color("yellow")) };
        self.fire(&mut e);
        if let Event::Join { message: Some(m), .. } = e {
            self.broadcast_message(m);
        }
    }

    /// Everything a client needs after login or a dimension change, before chunks arrive.
    pub fn send_world_info(&self, id: EntityId) {
        let p = &self.players[&id];
        p.send(self.world(p.body.dim).border.full());
        p.send(self.time_packet());
        p.send(self.spawn_packet());
        p.send(Packet::new(s2c::GAME_EVENT).u8(13).f32(0.0)); // chunks are coming
        crate::weather::send(self, p);
    }

    /// Tab list entries with every field.
    pub(crate) fn player_info<'a>(players: impl IntoIterator<Item = &'a Player>) -> Packet {
        let list: Vec<&Player> = players.into_iter().collect();
        Packet::new(s2c::PLAYER_INFO_UPDATE).u8(0xFF).list(list.into_iter(), |p, pl| {
            write_profile(p.uuid(pl.profile.uuid), &pl.profile)
                .bool(false) // chat session
                .varint(pl.gamemode as i32)
                .bool(true) // listed
                .varint(pl.ping)
                .bool(false) // display name
                .varint(0) // order
                .bool(pl.info.skin_parts & 64 != 0)
        })
    }

    /// Removes a player whose connection ended.
    pub fn leave(&mut self, id: EntityId) {
        match self.players.get_mut(&id) {
            Some(p) if !p.leaving => p.leaving = true,
            _ => return,
        }
        crate::containers::close(self, id);
        crate::mobs::dismount(self, id);
        let name = self.players[&id].profile.name.clone();
        let mut e = Event::Quit { player: id, message: Some(Text::translate("multiplayer.player.left", [name.clone().into()]).color("yellow")) };
        self.fire(&mut e);
        crate::sleep::wake(self, id);
        crate::progress::count(self, id, "leave_game", 1);
        self.save_player(id);
        let Some(p) = self.players.remove(&id) else { return };
        self.conns.remove(&p.conn.id);
        crate::scoreboard::clear_sidebar(self, id);
        self.update_status();
        for w in p.body.seen_by.iter().filter_map(|w| self.players.get(w)) {
            w.send(Packet::new(s2c::REMOVE_ENTITIES).varint(1).varint(id));
        }
        self.broadcast_of(id, Packet::new(s2c::PLAYER_INFO_REMOVE).varint(1).uuid(p.profile.uuid));
        self.plugins.hidden.forget(id);
        tracing::info!("{name} left");
        if let Event::Quit { message: Some(m), .. } = e {
            self.broadcast_message(m);
        }
    }

    pub fn kick(&mut self, id: EntityId, reason: Text) {
        if let Some(p) = self.players.get(&id).filter(|p| !p.leaving) {
            tracing::info!("{} was kicked: {}", p.profile.name, reason.to_plain());
            p.send(disconnect_packet(&reason));
            p.conn.close();
            self.leave(id);
        }
    }

    /// Moves a player within its dimension. Movement packets are ignored until the client confirms.
    pub fn teleport(&mut self, id: EntityId, pos: Vec3, yaw: f32, pitch: f32) {
        let Some(p) = self.players.get_mut(&id) else { return };
        if let Some(v) = p.body.vehicle.take()
            && let Some(v) = self.body_mut(v)
        {
            v.passengers.retain(|p| *p != id);
            // a client that still sits would go back to the vehicle as soon as it hears that it got off
            let off = v.passengers_packet();
            if let Some(p) = self.players.get(&id) {
                p.conn.send_bytes(off);
            }
        }
        let Some(p) = self.players.get_mut(&id) else { return };
        let t = p.next_teleport;
        p.next_teleport += 1;
        p.teleport = Some(t);
        (p.body.pos, p.body.yaw, p.body.pitch, p.body.head_yaw) = (pos, yaw, pitch, yaw);
        p.body.fall_distance = 0.0;
        p.guard.moved_to(pos);
        let mut k = Packet::new(s2c::PLAYER_POSITION).varint(t);
        for c in pos.into_iter().chain([0.0; 3]) {
            k = k.f64(c);
        }
        p.send(k.f32(yaw).f32(pitch).i32(0));
    }

    /// Moves a player to a (possibly different) dimension.
    pub fn change_dim(&mut self, id: EntityId, dim: Dim, pos: Vec3) {
        let Some(p) = self.players.get_mut(&id) else { return };
        p.body.portal.stay();
        let (from, left) = (p.body.dim, p.body.pos);
        if from != dim {
            crate::containers::close(self, id);
            crate::using::stop(self, id);
            crate::sleep::wake(self, id);
            let Some(p) = self.players.get_mut(&id) else { return };
            p.digging = None;
            p.body.dim = dim;
            p.body.fall_distance = 0.0;
            self.respawn_packet(id, 3);
        }
        let b = &self.players[&id].body;
        let (yaw, pitch) = (b.yaw, b.pitch);
        self.teleport(id, pos, yaw, pitch);
        if from != dim {
            crate::progress::changed_dim(self, id, from, dim, left);
            crate::plugins::hooks::change_world(self, id, from, left);
        }
    }

    /// Makes the client rebuild its world. `keep`: 1 keeps attributes, 2 keeps metadata.
    pub fn respawn_packet(&mut self, id: EntityId, keep: u8) {
        let (flat, difficulty) = (self.config.world_type == "flat", self.difficulty());
        let Some(p) = self.players.get_mut(&id) else { return };
        p.chunks.clear();
        p.chunk_center = None;
        p.wanted.clear();
        p.batches_in_flight = 0;
        p.send(p.spawn_info(Packet::new(s2c::RESPAWN), flat).u8(keep));
        // the player that the client makes anew has no rights
        self.send_level(id);
        let Some(p) = self.players.get_mut(&id) else { return };
        p.send(Packet::new(s2c::CHANGE_DIFFICULTY).varint(difficulty).bool(false));
        p.send_abilities();
        p.send(Packet::new(s2c::SET_HELD_SLOT).varint(p.inventory.selected as i32));
        // the client forgot every entity
        for q in self.players.values_mut() {
            q.body.seen_by.remove(&id);
        }
        for w in &mut self.worlds {
            w.entities.values_mut().for_each(|e| {
                e.body.seen_by.remove(&id);
            });
        }
        self.send_world_info(id);
        self.send_inventory(id);
        crate::survival::send_all(self, id);
    }

    pub fn set_gamemode(&mut self, id: EntityId, mode: GameMode) {
        if self.players.get(&id).is_some_and(|p| p.gamemode != mode) && !crate::plugins::hooks::gamemode(self, id, mode) {
            return;
        }
        let Some(p) = self.players.get_mut(&id) else { return };
        p.gamemode = mode;
        p.flying = mode == GameMode::Spectator || p.flying && p.may_fly();
        p.send(Packet::new(s2c::GAME_EVENT).u8(3).f32(mode as i32 as f32));
        p.send_abilities();
        let uuid = p.profile.uuid;
        self.broadcast_of(id, Packet::new(s2c::PLAYER_INFO_UPDATE).u8(1 << 2).varint(1).uuid(uuid).varint(mode as i32));
    }

    /// Keep-alives, block change acknowledgements, latency.
    pub fn tick_players(&mut self) {
        let mut dead = vec![];
        for (id, p) in &mut self.players {
            p.body.age += 1;
            if let Some(seq) = p.ack.take() {
                p.conn.send(Packet::new(s2c::BLOCK_CHANGED_ACK).varint(seq));
            }
            if p.body.age % 200 == 0 {
                match p.keep_alive {
                    Some((_, t)) if t.elapsed().as_secs() >= 20 => dead.push(*id),
                    Some(_) => {}
                    None => {
                        let k = rand::random();
                        p.keep_alive = Some((k, Instant::now()));
                        p.conn.send(Packet::new(s2c::KEEP_ALIVE).i64(k));
                    }
                }
            }
        }
        for id in dead {
            self.kick(id, Text::translate("disconnect.timeout", []));
        }
        if self.tick % 100 == 0 && !self.players.is_empty() {
            let list: Vec<_> = self.players.values().map(|p| (p.body.id, p.profile.uuid, p.ping)).collect();
            let of = |list: Vec<_>| Packet::new(s2c::PLAYER_INFO_UPDATE).u8(1 << 4).list(list.into_iter(), |p, (_, u, l)| p.uuid(u).varint(l));
            if list.iter().any(|p| self.plugins.hidden.has(p.0)) {
                self.players.values().for_each(|v| v.send(of(list.iter().copied().filter(|p| self.sees(v.body.id, p.0)).collect())));
            } else {
                self.broadcast(of(list));
            }
        }
    }
    pub fn keep_alive_reply(&mut self, id: EntityId, key: i64) {
        let Some(p) = self.players.get_mut(&id) else { return };
        if let Some((k, t)) = p.keep_alive
            && k == key
        {
            p.ping = t.elapsed().as_millis() as i32;
            p.keep_alive = None;
        }
    }

    /// Player count and names for the server list.
    pub(crate) fn update_status(&self) {
        const SAMPLE: usize = 12;
        let public = || self.players.values().filter(|p| !self.plugins.hidden.secret(p.body.id));
        self.net.online.store(public().count(), Ordering::Relaxed);
        *self.net.sample.lock().unwrap() = public().take(SAMPLE).map(|p| (p.profile.name.clone(), p.profile.uuid)).collect();
    }
}
