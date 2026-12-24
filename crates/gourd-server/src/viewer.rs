//! What a single player is shown apart from the world: the locator bar, screen effects and the eyes of somebody else.
//! Also notices players who do nothing.
use crate::entity::{Body, EntityId, distance};
use crate::player::{GameMode, Player};
use crate::server::Server;
use gourd_data::fast::HashMap;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Nbt, Packet, Text};
use gourd_world::{BlockPos, ChunkPos};
use std::time::Instant;
use uuid::Uuid;

pub struct Viewer {
    /// Screen effects given by `/posteffect`.
    pub effects: Vec<String>,
    /// Whose eyes a spectator looks through.
    camera: Option<EntityId>,
    waypoints: HashMap<Uuid, (Icon, Place)>,
    last_action: Instant,
    /// Where the player was and looked at the last check.
    stood: ([f64; 3], f32, f32),
}
impl Default for Viewer {
    fn default() -> Self {
        Self { effects: vec![], camera: None, waypoints: HashMap::default(), last_action: Instant::now(), stood: Default::default() }
    }
}
impl Viewer {
    /// Whose eyes a spectator looks through; `None` for their own.
    pub fn camera(&self) -> Option<EntityId> {
        self.camera
    }
    /// The player did something.
    pub fn active(&mut self) {
        self.last_action = Instant::now();
    }
}

/// How somebody appears on the locator bar: style and colour, by default one made from the uuid.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub style: String,
    pub color: Option<i32>,
}
impl Default for Icon {
    fn default() -> Self {
        Self { style: "minecraft:default".into(), color: None }
    }
}
const ICON: &str = "locator_bar_icon";
impl Icon {
    pub fn of(b: &Body) -> Icon {
        let n = b.nbt.get(ICON);
        let style = n.and_then(|n| n.str("style")).unwrap_or("minecraft:default").to_owned();
        Icon { style, color: n.and_then(|n| n.i64("color")).map(|c| c as i32 & 0xFFFFFF) }
    }
    pub fn save(self, b: &mut Body) {
        if self == Icon::default() {
            return b.nbt.remove(ICON);
        }
        let mut n = Nbt::Compound(vec![]);
        n.set("style", self.style);
        if let Some(c) = self.color {
            n.set("color", c);
        }
        b.nbt.set(ICON, n);
    }
}
/// The farther away, the less exact.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    Block(BlockPos),
    Chunk(ChunkPos),
    /// Direction in radians.
    Angle(f32),
}
const TRACK: i32 = 0;
const FORGET: i32 = 1;
const MOVE: i32 = 2;
fn packet(op: i32, who: Uuid, icon: &Icon, place: Option<&Place>) -> Packet {
    let p = Packet::new(s2c::WAYPOINT).varint(op).bool(true).uuid(who).string(&icon.style);
    let p = p.option(icon.color, |p, c| p.u8((c >> 16) as u8).u8((c >> 8) as u8).u8(c as u8));
    match place {
        None => p.varint(0),
        Some(Place::Block((x, y, z))) => p.varint(1).varint(*x).varint(*y).varint(*z),
        Some(Place::Chunk((x, z))) => p.varint(2).varint(*x).varint(*z),
        Some(Place::Angle(a)) => p.varint(3).f32(*a),
    }
}

const TRANSMIT: u16 = gourd_data::attribute::WAYPOINT_TRANSMIT_RANGE;
/// How far away somebody shows up on locator bars, 0 for not at all.
fn range(b: &Body) -> f64 {
    let own = b.attributes.contains_key("waypoint_transmit_range") || b.living.modifiers.iter().any(|m| m.attribute == TRANSMIT);
    if own || b.kind == gourd_data::entity::PLAYER { crate::stats::attribute(b, TRANSMIT) } else { 0.0 }
}
/// Everyone who can show up on locator bars of a dimension.
pub fn waypoints(s: &Server, dim: gourd_world::Dim) -> Vec<(EntityId, f64)> {
    let hidden = |p: &Player| p.sneaking || p.dead || p.gamemode == GameMode::Spectator;
    let players = s.players.values().filter(|p| p.body.dim == dim && !hidden(p)).map(|p| &p.body);
    let others = s.world(dim).entities.values().filter(|e| e.mob().is_some()).map(|e| &e.body);
    players.chain(others).map(|b| (b.id, range(b))).filter(|w| w.1 > 0.0).collect()
}
fn icon(s: &Server, b: &Body) -> Icon {
    let mut icon = Icon::of(b);
    let team = || s.scoreboard.team_of(&s.score_name(b.id))?.1.color.and_then(|c| Text::RGB.get(c as usize).copied());
    // black would not be visible
    icon.color = icon.color.or_else(|| team().map(|c| if c == 0 { 0x303030 } else { c }));
    icon
}
fn update_waypoints(s: &mut Server) {
    for dim in gourd_world::Dim::ALL {
        let viewers: Vec<EntityId> = s.players.values().filter(|p| p.body.dim == dim).map(|p| p.body.id).collect();
        if viewers.is_empty() {
            continue;
        }
        let sources = if s.rules.locator_bar { waypoints(s, dim) } else { vec![] };
        let sources: Vec<_> = sources.iter().filter_map(|(id, range)| s.body(*id).map(|b| (b, *range, icon(s, b)))).collect();
        let mut changes = vec![];
        for id in &viewers {
            let p = &s.players[id];
            let reach = crate::stats::attribute(&p.body, gourd_data::attribute::WAYPOINT_RECEIVE_RANGE);
            let mut now = HashMap::default();
            for (b, range, icon) in sources.iter().filter(|w| w.0.id != *id && s.sees(*id, w.0.id)) {
                let far = distance(b.pos, p.body.pos);
                let ignored = b.passengers.contains(id) || far >= range.min(reach);
                if ignored && p.gamemode != GameMode::Spectator {
                    continue;
                }
                let place = if far > 332.0 {
                    Place::Angle((p.body.pos[0] - b.pos[0]).atan2(b.pos[2] - p.body.pos[2]) as f32)
                } else if p.chunks.contains(&b.chunk()) {
                    Place::Block(b.block_pos())
                } else {
                    Place::Chunk(b.chunk())
                };
                now.insert(b.uuid, (icon.clone(), place));
            }
            for (who, (icon, place)) in &now {
                match p.viewer.waypoints.get(who) {
                    Some((i, old)) if i == icon && std::mem::discriminant(old) == std::mem::discriminant(place) => {
                        if old != place {
                            p.send(packet(MOVE, *who, icon, Some(place)));
                        }
                        continue;
                    }
                    Some(_) => p.send(packet(FORGET, *who, &Icon::default(), None)),
                    None => {}
                }
                p.send(packet(TRACK, *who, icon, Some(place)));
            }
            for who in p.viewer.waypoints.keys().filter(|w| !now.contains_key(w)) {
                p.send(packet(FORGET, *who, &Icon::default(), None));
            }
            changes.push((*id, now));
        }
        for (id, now) in changes {
            if let Some(p) = s.players.get_mut(&id) {
                p.viewer.waypoints = now;
            }
        }
    }
}

/// Takes somebody off the locator bar of a player at once.
pub fn forget_waypoint(p: &mut Player, who: uuid::Uuid) {
    if p.viewer.waypoints.remove(&who).is_some() {
        p.send(packet(FORGET, who, &Icon::default(), None));
    }
}

/// Lets a spectator look through somebody's eyes, or their own again.
pub fn spectate(s: &mut Server, player: EntityId, target: Option<EntityId>) {
    let Some(p) = s.players.get_mut(&player) else { return };
    p.viewer.camera = target;
    p.send(Packet::new(s2c::SET_CAMERA).varint(target.unwrap_or(player)));
    if let Some(&Body { dim, pos, .. }) = target.and_then(|t| s.body(t)) {
        s.change_dim(player, dim, pos);
        // a changed world resets the camera
        s.players[&player].send(Packet::new(s2c::SET_CAMERA).varint(target.unwrap_or(player)));
    }
}
/// Spectators move along with whom they watch.
fn follow(s: &mut Server) {
    let watching: Vec<_> = s.players.values().filter_map(|p| Some((p.body.id, p.viewer.camera?))).collect();
    for (id, target) in watching {
        let at = s.body(target).map(|b| (b.dim, b.pos, b.yaw, b.pitch));
        let gone = s.entity(target).is_some_and(|e| e.removed);
        let Some(p) = s.players.get_mut(&id) else { continue };
        match at {
            Some((dim, pos, yaw, pitch)) if !gone && !p.sneaking && p.gamemode == GameMode::Spectator && dim == p.body.dim => {
                (p.body.pos, p.body.yaw, p.body.pitch, p.body.head_yaw) = (pos, yaw, pitch, yaw);
            }
            _ => {
                spectate(s, id, None);
                if let Some(&Body { pos, yaw, pitch, .. }) = s.body(id) {
                    s.teleport(id, pos, yaw, pitch);
                }
            }
        }
    }
}

/// Changes the screen effects of a player; false if nothing is different.
pub fn set_effects(p: &mut Player, effects: Vec<String>) -> bool {
    if p.viewer.effects == effects {
        return false;
    }
    p.send(Packet::new(s2c::POST_EFFECTS).list(effects.iter(), |k, e| k.string(e)));
    p.viewer.effects = effects;
    true
}

pub fn tick(s: &mut Server) {
    follow(s);
    if s.tick % 5 == 0 {
        update_waypoints(s);
    }
    if s.tick % 20 == 0 {
        let limit = s.config.player_idle_timeout.max(0) as u64 * 60;
        let mut idle = vec![];
        for (id, p) in &mut s.players {
            let stands = (p.body.pos, p.body.yaw, p.body.pitch);
            if std::mem::replace(&mut p.viewer.stood, stands) != stands {
                p.viewer.active();
            }
            if limit > 0 && p.viewer.last_action.elapsed().as_secs() > limit {
                idle.push(*id);
            }
        }
        for id in idle {
            s.kick(id, Text::translate("multiplayer.disconnect.idling", []));
        }
    }
}
