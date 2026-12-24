//! Keeps mistakes in the server's code from ending the server for everybody.
//!
//! Every part of a tick runs through [`Server::system`], and what it does for one entity, player or block through
//! [`Server::contained`]. When that panics the rest goes on. Whoever fails [`STRIKES`] times in a row is taken out of the
//! game: entities are removed, players disconnected, blocks left alone until the next start.
//!
//! Entities must not get lost when code that took them out of the world panics, see [`World::with_entity`]. Code on other
//! threads reports in [`World::faulty`] who failed.
//!
//! Tests run `strict`: there a contained panic ends the tick after all, so that no mistake stays unnoticed.
use crate::entity::{Entity, EntityId};
use crate::server::Server;
use crate::world::World;
use gourd_data::fast::{HashMap, HashSet};
use gourd_protocol::Text;
use gourd_world::{BlockPos, Dim};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

/// Failures that are forgiven, as long as they are less than [`MEMORY`] ticks apart.
const STRIKES: u32 = 3;
const MEMORY: u64 = 1200;

/// What was being handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Culprit {
    Entity(EntityId),
    Player(EntityId),
    Block(Dim, BlockPos),
    /// A whole part of the tick; nobody in particular.
    System(&'static str),
}

/// Servers started from now on don't contain anything.
pub static STRICT: AtomicBool = AtomicBool::new(cfg!(test));

pub struct Faults {
    pub strict: bool,
    /// How often and when somebody failed last.
    strikes: HashMap<Culprit, (u32, u64)>,
    /// Blocks that are not ticked any more.
    muted: HashSet<(Dim, BlockPos)>,
    system: &'static str,
}
impl Default for Faults {
    fn default() -> Self {
        Self { strict: STRICT.load(Ordering::Relaxed), strikes: HashMap::default(), muted: HashSet::default(), system: "" }
    }
}

/// Runs something and tells whether it came to its end.
pub fn survives(f: impl FnOnce()) -> bool {
    catch_unwind(AssertUnwindSafe(f)).is_ok()
}

impl World {
    /// Lets an entity act on the world it lives in; it is back in its place afterwards, whatever happens.
    pub fn with_entity<T>(&mut self, id: EntityId, f: impl FnOnce(&mut World, &mut Entity) -> T) -> Option<T> {
        let mut e = self.entities.remove(&id)?;
        let out = catch_unwind(AssertUnwindSafe(|| f(self, &mut e)));
        self.entities.insert(id, e);
        Some(out.unwrap_or_else(|p| resume_unwind(p)))
    }
}

impl Server {
    /// Runs one part of the tick.
    pub(crate) fn system(&mut self, name: &'static str, f: impl FnOnce(&mut Server)) {
        self.faults.system = name;
        if !survives(|| f(self)) {
            self.fault(Culprit::System(name));
        }
        for i in 0..self.worlds.len() {
            for id in std::mem::take(&mut self.worlds[i].faulty) {
                self.fault(Culprit::Entity(id));
            }
        }
        self.profile.mark(name);
    }
    /// Does something for, or because of, somebody who has to answer for it.
    pub fn contained(&mut self, who: Culprit, f: impl FnOnce(&mut Server)) {
        if !self.faults.muted.is_empty() && matches!(who, Culprit::Block(d, p) if self.faults.muted.contains(&(d, p))) {
            return;
        }
        if !survives(|| f(self)) {
            self.fault(who);
        }
    }
    /// Runs a step that must not keep the following ones from running, such as saving something.
    pub(crate) fn attempt(&mut self, what: &str, f: impl FnOnce(&mut Server)) {
        if !survives(|| f(self)) {
            self.tidy();
            tracing::error!("{what} failed because of a mistake in the server, please report this");
        }
    }
    fn fault(&mut self, who: Culprit) {
        let system = self.faults.system;
        assert!(!self.faults.strict, "a panic in '{system}' because of {who:?}");
        self.tidy();
        let now = self.tick;
        self.faults.strikes.retain(|_, (_, last)| now.saturating_sub(*last) <= MEMORY);
        let (n, last) = self.faults.strikes.entry(who).or_insert((0, u64::MAX));
        // failing in several parts of a tick counts once
        if std::mem::replace(last, now) == now && !matches!(who, Culprit::System(_)) {
            return;
        }
        *n += 1;
        let n = *n;
        let name = match who {
            Culprit::Entity(id) | Culprit::Player(id) => {
                // whatever is wrong with it may be in the way of asking for its name
                let name = catch_unwind(AssertUnwindSafe(|| self.name_of(id))).unwrap_or_default();
                self.body(id).map_or_else(String::new, |b| format!("{name} (entity {id}) at {:.1?} in the {}", b.pos, b.dim.name()))
            }
            Culprit::Block(dim, p) => format!("the {} at {p:?} in the {}", gourd_data::block_of(self.block(dim, p)).name, dim.name()),
            Culprit::System(_) => {
                if n <= STRIKES || n.is_multiple_of(1000) {
                    tracing::error!("'{system}' failed and was left out this tick ({n} times by now), please report this");
                }
                return;
            }
        };
        if n < STRIKES {
            return tracing::error!("'{system}' failed because of {name}, please report this");
        }
        self.faults.strikes.remove(&who);
        match who {
            Culprit::Entity(id) => {
                tracing::error!("'{system}' keeps failing because of {name}: it is removed, please report this");
                if let Some(e) = self.entity_mut(id) {
                    e.removed = true;
                }
            }
            Culprit::Player(id) => {
                tracing::error!("'{system}' keeps failing because of {name}, who is disconnected, please report this");
                self.expel(id);
            }
            Culprit::Block(dim, p) => {
                tracing::error!("'{system}' keeps failing because of {name}: it does nothing until the next start, please report this");
                self.faults.muted.insert((dim, p));
            }
            Culprit::System(_) => {}
        }
    }
    /// Resets what says that something is going on, after it was interrupted.
    pub(crate) fn tidy(&mut self) {
        self.actor = None;
        self.plugins.harm = None;
        self.captured.take();
        for w in &mut self.worlds {
            w.updates.reset();
            w.redstone.reset();
        }
    }
    /// Disconnects somebody the server can't cope with, even if leaving fails as well.
    pub(crate) fn expel(&mut self, id: EntityId) {
        self.attempt("disconnecting a player", |s| s.kick(id, Text::plain("Internal server error")));
        if !self.players.contains_key(&id) {
            return;
        }
        // the rest of the server must not trip over what is left
        self.attempt("getting off a vehicle", |s| crate::mobs::dismount(s, id));
        self.attempt("saving a player", |s| s.save_player(id));
        self.conns.retain(|_, p| *p != id);
        if let Some(p) = self.players.remove(&id) {
            p.conn.close();
            self.broadcast_of(id, gourd_protocol::Packet::new(gourd_data::packet::play_s2c::PLAYER_INFO_REMOVE).varint(1).uuid(p.profile.uuid));
            self.plugins.hidden.forget(id);
        }
    }
}
