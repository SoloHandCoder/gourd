//! Players that plugins hide from others.
//!
//! A hidden player is taken out of the other's world and tab list, and nothing about them may be sent until they are shown
//! again. Everything that tells clients about one player goes through [`Server::sees`] or `broadcast_of`.
use super::PluginId;
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::Packet;
use gourd_world::Dim;
use std::collections::HashMap;

#[derive(Default)]
struct Wish {
    everyone: bool,
    /// Who is treated differently.
    others: HashMap<EntityId, bool>,
}
/// By hidden player and plugin. Somebody is visible if no plugin hides them.
#[derive(Default)]
pub struct Hidden(HashMap<EntityId, HashMap<PluginId, Wish>>);
impl Hidden {
    /// Can this player be hidden from anyone?
    pub fn has(&self, who: EntityId) -> bool {
        !self.0.is_empty() && self.0.contains_key(&who)
    }
    pub fn sees(&self, viewer: EntityId, who: EntityId) -> bool {
        if self.0.is_empty() || viewer == who {
            return true;
        }
        self.0.get(&who).is_none_or(|w| w.values().all(|w| !w.others.get(&viewer).copied().unwrap_or(w.everyone)))
    }
    /// Hidden from everybody who may join?
    pub fn secret(&self, who: EntityId) -> bool {
        self.0.get(&who).is_some_and(|w| w.values().any(|w| w.everyone))
    }
    /// A player is gone.
    pub fn forget(&mut self, id: EntityId) {
        self.0.remove(&id);
        for w in self.0.values_mut().flat_map(HashMap::values_mut) {
            w.others.remove(&id);
        }
    }
}

/// Changes what one plugin wants. Without `from` it counts for everyone, and what was said about single players is over.
pub fn change(s: &mut Server, plugin: PluginId, who: EntityId, from: Option<EntityId>, hide: bool) {
    update(s, &[who], |h| {
        let wish = h.0.entry(who).or_default().entry(plugin).or_default();
        match from {
            Some(viewer) if hide == wish.everyone => _ = wish.others.remove(&viewer),
            Some(viewer) => _ = wish.others.insert(viewer, hide),
            None => *wish = Wish { everyone: hide, others: HashMap::new() },
        }
    });
}
pub fn teardown(s: &mut Server, plugin: PluginId) {
    let all: Vec<EntityId> = s.plugins.hidden.0.keys().copied().collect();
    update(s, &all, |h| h.0.values_mut().for_each(|w| drop(w.remove(&plugin))));
}
/// Tells everyone for whom something is different now.
fn update(s: &mut Server, about: &[EntityId], f: impl FnOnce(&mut Hidden)) {
    let ids: Vec<EntityId> = s.players.keys().copied().collect();
    let pairs = || about.iter().flat_map(|who| ids.iter().map(move |v| (*v, *who)));
    let before: Vec<bool> = pairs().map(|(v, who)| s.sees(v, who)).collect();
    let hidden = &mut s.plugins.hidden;
    f(hidden);
    hidden.0.values_mut().for_each(|w| w.retain(|_, w| w.everyone || !w.others.is_empty()));
    hidden.0.retain(|_, w| !w.is_empty());
    for ((viewer, who), saw) in pairs().zip(before) {
        match (saw, s.sees(viewer, who)) {
            (true, false) => vanish(s, viewer, who),
            (false, true) => appear(s, viewer, who),
            _ => {}
        }
    }
    s.update_status();
}
fn vanish(s: &mut Server, viewer: EntityId, who: EntityId) {
    if s.players.get(&viewer).is_some_and(|v| v.viewer.camera() == Some(who)) {
        crate::viewer::spectate(s, viewer, None);
    }
    let Some(p) = s.players.get_mut(&who) else { return };
    let (seen, uuid) = (p.body.seen_by.remove(&viewer), p.profile.uuid);
    let Some(v) = s.players.get_mut(&viewer) else { return };
    crate::viewer::forget_waypoint(v, uuid);
    if seen {
        v.send(Packet::new(s2c::REMOVE_ENTITIES).varint(1).varint(who));
    }
    v.send(Packet::new(s2c::PLAYER_INFO_REMOVE).varint(1).uuid(uuid));
}
/// The entity follows at the end of the tick.
fn appear(s: &mut Server, viewer: EntityId, who: EntityId) {
    let (Some(v), Some(p)) = (s.players.get(&viewer), s.players.get(&who)) else { return };
    v.send(Server::player_info([p]));
    super::ui::show_tab_name(s, v, p);
}

impl Server {
    /// False if a plugin hides `who` from this viewer. Anything but a player can be seen.
    pub fn sees(&self, viewer: EntityId, who: EntityId) -> bool {
        self.plugins.hidden.sees(viewer, who)
    }
    /// Sends something about a player to all who may know.
    pub fn broadcast_of(&self, who: EntityId, p: Packet) {
        let b = p.build();
        self.players.iter().filter(|v| self.sees(*v.0, who)).for_each(|v| v.1.conn.send_bytes(b.clone()));
    }
    /// The same near a point.
    pub fn broadcast_near_of(&self, who: EntityId, dim: Dim, pos: Vec3, range: f64, p: Packet, except: Option<EntityId>) {
        let b = p.build();
        let near = |v: &&crate::player::Player| v.body.dim == dim && Some(v.body.id) != except && crate::entity::distance(v.body.pos, pos) <= range;
        self.players.values().filter(near).filter(|v| self.sees(v.body.id, who)).for_each(|v| v.conn.send_bytes(b.clone()));
    }
}
