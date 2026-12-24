//! The ender dragon with its fight, end crystals, and the wither.
//!
//! Bosses are ordinary mobs to the rest of the server: they have a health, get hurt by `survival::hurt` and are saved with
//! their chunk. What makes them special is in [`Boss`], which every such [`Mob`] carries; `mobs::tick` leaves them alone
//! and [`tick`] runs them instead.
pub mod breath;
pub mod crystal;
mod dragon;
mod fight;
mod wither;

pub use dragon::{Dragon, IDS, aim, parts, target_of};
pub use fight::Fight;
pub use wither::{Wither, dangerous, skull_placed, spawn as spawn_wither, wants_skull};

use crate::entity::{Body, EntityId, Vec3, distance};
use crate::mobs::Mob;
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::fast::HashMap;
use gourd_data::{Aabb, entity};
use gourd_protocol::Nbt;
use gourd_world::Dim;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum Boss {
    Dragon(Dragon),
    Wither(Wither),
}
impl Boss {
    /// What a mob of this kind needs, `None` if it is no boss.
    pub fn new(kind: u16) -> Option<Box<Self>> {
        match kind {
            entity::ENDER_DRAGON => Some(Box::new(Boss::Dragon(Dragon::default()))),
            entity::WITHER => Some(Box::new(Boss::Wither(Wither::default()))),
            _ => None,
        }
    }
    pub fn save(&self, n: &mut Nbt) {
        match self {
            Boss::Dragon(d) => d.save(n),
            Boss::Wither(w) => w.save(n),
        }
    }
    pub fn load(&mut self, n: &Nbt) {
        match self {
            Boss::Dragon(d) => d.load(n),
            Boss::Wither(w) => w.load(n),
        }
    }
}
pub fn is_boss(kind: u16) -> bool {
    matches!(kind, entity::ENDER_DRAGON | entity::WITHER)
}

#[derive(Default)]
pub struct Bosses {
    pub fight: Fight,
    /// Boss bars of withers.
    bars: HashMap<EntityId, Uuid>,
}

pub fn tick(s: &mut Server) {
    fight::tick(s);
    let boss = |e: &crate::entity::Entity| !e.removed && is_boss(e.body.kind);
    let ids: Vec<EntityId> = s.worlds.iter().flat_map(|w| w.entities.values().filter(|e| boss(e)).map(|e| e.body.id)).collect();
    for id in ids {
        // taken out so it can change while it acts on the world
        let Some(mut b) = s.mob_mut(id).and_then(|m| m.boss.take()) else { continue };
        s.contained(crate::contain::Culprit::Entity(id), |s| match &mut *b {
            Boss::Dragon(d) => d.tick(s, id),
            Boss::Wither(w) => w.tick(s, id),
        });
        if let Some(m) = s.mob_mut(id) {
            m.boss = Some(b);
        }
    }
    let alive = |id: &EntityId| s.worlds.iter().any(|w| w.entities.get(id).is_some_and(|e| !e.removed));
    let gone: Vec<EntityId> = s.bosses.bars.keys().filter(|id| !alive(id)).copied().collect();
    for bar in gone.iter().filter_map(|id| s.bosses.bars.remove(id)).collect::<Vec<_>>() {
        s.bossbars.remove(bar);
    }
    crystal::tick(s);
    breath::tick(s);
}

fn is_air(st: gourd_data::State) -> bool {
    gourd_data::info(st).is(gourd_data::flag::AIR)
}
fn boss_mut(s: &mut Server, id: EntityId) -> Option<&mut Boss> {
    s.mob_mut(id)?.boss.as_deref_mut()
}

/// Called before a mob is hurt: what is left of the damage, `None` if it doesn't hurt at all.
pub fn shield(s: &mut Server, target: EntityId, amount: f32, cause: Cause) -> Option<f32> {
    let kind = s.body(target)?.kind;
    if !is_boss(kind) {
        return Some(amount);
    }
    let by_player = cause.attacker.is_some_and(|a| s.players.contains_key(&a));
    let direct = cause.direct.and_then(|d| s.body(d)).map(|b| (b.kind, b.pos));
    let attacker = cause.attacker.and_then(|a| s.body(a)).map(|b| b.kind);
    // without its state a boss is acting right now, thorns and the like must wait
    let (amount, burning) = match boss_mut(s, target)? {
        Boss::Dragon(d) => d.shield(amount, cause, by_player, direct.filter(|_| cause.is("is_projectile")).map(|d| d.1))?,
        Boss::Wither(_) => (wither::shield(s, target, amount, cause, direct.map(|d| d.0), attacker)?, false),
    };
    if burning {
        // arrows bounce off a sitting dragon and catch fire
        cause.direct.into_iter().for_each(|d| crate::survival::ignite(s, d, 20));
        return None;
    }
    Some(amount)
}
/// Called when a mob is about to have `left` of its `old` health; returns what it really keeps.
pub fn last_stand(s: &mut Server, id: EntityId, old: f32, left: f32, cause: Cause) -> f32 {
    let Some(Boss::Dragon(d)) = boss_mut(s, id) else { return left };
    let (new, first) = d.struck(old, left, cause);
    if first {
        // whoever landed this hit has won, even if it takes a while to fall
        crate::progress::killed(s, id, cause);
    }
    new
}
/// A mob without health left: true if it takes care of its own death.
pub fn died(s: &mut Server, id: EntityId) -> bool {
    match boss_mut(s, id) {
        Some(Boss::Dragon(d)) => {
            d.mourned = true;
            true
        }
        _ => false,
    }
}

/// Everyone a boss could fight or push around, with their hitboxes.
fn victims(s: &Server, dim: Dim, pos: Vec3, range: f64, except: EntityId) -> Vec<(EntityId, Aabb)> {
    let players = s.players.values().filter(|p| p.can_be_hurt() && !p.dead).map(|p| &p.body);
    let mobs = s.world(dim).entities.values().filter(|e| !e.removed && e.mob().is_some_and(Mob::alive)).map(|e| &e.body);
    let near = |b: &&Body| b.dim == dim && b.id != except && distance(b.pos, pos) < range;
    players.chain(mobs).filter(near).map(|b| (b.id, crate::physics::body_box(b))).collect()
}
/// The closest player worth attacking.
fn nearest_player(s: &Server, dim: Dim, pos: Vec3, range: f64) -> Option<(EntityId, Vec3)> {
    if s.difficulty() == 0 {
        return None;
    }
    let near = s.players.values().filter(|p| p.body.dim == dim && p.can_be_hurt() && !p.dead).map(|p| (p.body.id, p.body.pos));
    near.filter(|p| distance(p.1, pos) < range).min_by(|a, b| distance(a.1, pos).total_cmp(&distance(b.1, pos)))
}
fn grow(a: &Aabb, by: Vec3) -> Aabb {
    Aabb { min: std::array::from_fn(|i| a.min[i] - by[i]), max: std::array::from_fn(|i| a.max[i] + by[i]) }
}
fn remove(s: &mut Server, id: EntityId) {
    if let Some(e) = s.entity_mut(id) {
        e.removed = true;
    }
}
/// First y above everything that stops movement.
fn top(s: &Server, dim: Dim, x: i32, z: i32) -> i32 {
    let blocks = |st| gourd_data::info(st).is(gourd_data::flag::SOLID) || gourd_data::info(st).fluid_kind() != 0;
    s.world(dim).chunk_at((x, 0, z)).map_or(dim.min_y(), |c| c.height(x, z, blocks))
}

#[cfg(test)]
mod tests;
