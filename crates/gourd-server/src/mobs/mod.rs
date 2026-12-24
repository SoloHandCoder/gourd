//! Everything that lives but is not a player, plus vehicles.
//!
//! Each tick [`tick`] takes a light snapshot of who is where, then runs every mob near a player: `ai.rs` picks a goal
//! from the mob's [`table::Def`] and says where it wants to go, `motion.rs` moves it there. Whatever touches other
//! entities or blocks is collected as an [`Act`] and carried out afterwards in `acts.rs`.
mod acts;
mod ai;
mod bucket;
mod climate;
mod fangs;
mod gifts;
mod interact;
mod looks;
mod motion;
pub mod path;
pub mod raid;
pub(crate) mod save;
mod senses;
mod spawning;
pub mod table;
#[cfg(test)]
mod tests;
pub mod trade;
mod vehicle;
pub mod village;

pub use crate::xp::spawn as drop_xp;
pub use acts::{Act, died, forgive, loot, master, on_hurt};
pub use bucket::release;
pub use climate::{stray, struck};
pub use gifts::{armoured, hear};
pub use interact::{equip, gear_slot, interact, shear, use_item, use_item_on_block, use_spawn_egg};
pub use looks::Look;
pub use save::{change, describe, spawn_nbt};
pub use spawning::Habitat;
pub use spawning::{populate, sky_darkness};
pub use vehicle::{
    Vehicle, attack as attack_vehicle, dismount, hurt as hurt_vehicle, is_one as is_vehicle, mount, move_vehicle, paddle, restore as restore_vehicle,
};

use crate::contain::survives;
use crate::entity::{Body, Entity, EntityId, Kind, Vec3};
use crate::server::Server;
use gourd_data::{entity_type, metadata as md};
use gourd_protocol::Text;
use gourd_world::Dim;
use rayon::prelude::*;
use senses::Senses;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Mob {
    pub health: f32,
    /// Its own maximum; differs between individual horses, slimes...
    pub max: f32,
    pub last_attacker: Option<EntityId>,
    /// Tick (`Body::age`) a player last hurt it, for experience.
    pub hit_by_player: Option<u32>,
    /// Negative while growing up, positive while it can't breed again.
    pub age: i32,
    /// Stays a baby forever (zombies, piglins).
    pub small: bool,
    /// Ticks of love mode left.
    pub love: i32,
    /// The player whose food brought it on.
    pub fed_by: Option<EntityId>,
    pub look: Look,
    pub tame: bool,
    pub owner: Option<Uuid>,
    pub sitting: bool,
    /// How used a horse is to riders, 0-100.
    pub temper: i32,
    pub target: Option<EntityId>,
    /// Ticks of anger left.
    pub anger: i32,
    /// Who it is angry at, nobody for all players.
    pub grudge: Option<EntityId>,
    /// Never despawns.
    pub persistent: bool,
    /// Ticks without a player near.
    pub idle: u32,
    /// Ticks since it died, 0 while alive.
    pub dying: u32,
    /// Ticks left before drying out (fish) or turning into something else (zombies under water).
    pub air: i32,
    /// Ticks until a chicken lays its next egg.
    pub egg: i32,
    /// Creeper fuse, explodes at 30.
    pub swell: i32,
    pub ignited: bool,
    pub powered: bool,
    pub villager: Option<Box<trade::Villager>>,
    /// Zombie villagers on their way back: ticks left, and who fed them.
    pub cure: Option<(i32, Option<Uuid>)>,
    pub name: Option<Text>,
    /// Appearance changed: metadata must be written again.
    pub changed: bool,
    pub boss: Option<Box<crate::bosses::Boss>>,
    pub(crate) ai: ai::Ai,
}

impl Mob {
    /// A plain mob of this kind; `None` for things that aren't alive.
    pub fn new(kind: u16) -> Option<Mob> {
        table::def(kind)?;
        let max = entity_type(kind).attributes.get("max_health").map_or(20.0, |h| *h as f32);
        Some(Mob {
            health: max,
            max,
            last_attacker: None,
            hit_by_player: None,
            age: 0,
            small: false,
            love: 0,
            fed_by: None,
            look: Look::default(),
            tame: false,
            owner: None,
            sitting: false,
            temper: 0,
            target: None,
            anger: 0,
            grudge: None,
            persistent: false,
            idle: 0,
            dying: 0,
            air: 300,
            egg: rand::random_range(6000..12000),
            swell: 0,
            ignited: false,
            powered: false,
            villager: None,
            cure: None,
            name: None,
            changed: true,
            boss: crate::bosses::Boss::new(kind),
            ai: Default::default(),
        })
    }
    pub fn max_health(&self) -> f32 {
        self.max
    }
    pub fn baby(&self) -> bool {
        self.age < 0 || self.small
    }
    pub fn alive(&self) -> bool {
        self.dying == 0 && self.health > 0.0
    }
    /// Turns it into a baby that grows up in 20 minutes.
    pub fn make_baby(&mut self) {
        self.age = -24000;
        self.changed = true;
    }
}

impl Entity {
    pub fn mob(&self) -> Option<&Mob> {
        if let Kind::Mob(m) = &self.kind { Some(m) } else { None }
    }
    pub fn mob_mut(&mut self) -> Option<&mut Mob> {
        if let Kind::Mob(m) = &mut self.kind { Some(m) } else { None }
    }
}

impl Server {
    pub fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.worlds.iter().find_map(|w| w.entities.get(&id))
    }
    pub fn entity_mut(&mut self, id: EntityId) -> Option<&mut Entity> {
        self.worlds.iter_mut().find_map(|w| w.entities.get_mut(&id))
    }
    pub fn mob(&self, id: EntityId) -> Option<&Mob> {
        self.entity(id)?.mob()
    }
    pub fn mob_mut(&mut self, id: EntityId) -> Option<&mut Mob> {
        self.entity_mut(id)?.mob_mut()
    }
}

/// Spawns a mob of a `gourd_data::entity` type with its default health, equipment and variant.
pub fn spawn_mob(s: &mut Server, dim: Dim, pos: Vec3, kind: u16) -> Option<EntityId> {
    spawn_with(s, dim, pos, kind, |_, _| {})
}
/// Like [`spawn_mob`]; `change` runs before anyone sees it.
pub fn spawn_with(s: &mut Server, dim: Dim, pos: Vec3, kind: u16, change: impl FnOnce(&mut Body, &mut Mob)) -> Option<EntityId> {
    let mut m = Mob::new(kind)?;
    let mut b = Body::new(kind, dim, pos);
    b.yaw = rand::random_range(0.0..360.0);
    b.head_yaw = b.yaw;
    let p = b.block_pos();
    let biome = s.world(dim).chunk_at(p).map_or(gourd_data::biome::PLAINS, |c| c.biome(p.0, p.1, p.2));
    looks::randomize(&mut b, &mut m, biome, s.difficulty());
    change(&mut b, &mut m);
    looks::sync(&mut b, &mut m);
    Some(s.spawn(b, Kind::Mob(Box::new(m))))
}

/// Mobs that think on one thread.
const BATCH: usize = 64;

pub fn tick(s: &mut Server) {
    let mut acts = vec![];
    let darkness = s.sky_darken() as i32;
    let (difficulty, reach) = (s.difficulty(), s.config.simulation_distance);
    for i in 0..s.worlds.len() {
        let senses = Senses::new(s, i, reach);
        if senses.active.is_empty() {
            continue;
        }
        let w = &mut s.worlds[i];
        if s.tick.is_multiple_of(2) {
            let there = s.players.values().filter(|p| p.body.dim == w.dim && !p.dead && p.can_be_hurt());
            acts.extend(there.filter_map(|p| Some((p.body.id, Act::Crush(senses.crammed(&p.body)?)))));
        }
        // taken out so they can change while looking at the world around them, but not at each other
        let mut entities = std::mem::take(&mut w.entities);
        let mut mobs: Vec<&mut Entity> = entities.values_mut().filter(|e| senses.active.contains(&e.body.id)).collect();
        let failed = std::sync::Mutex::new(vec![]);
        let batches = mobs.len().div_ceil(BATCH);
        let run = |mobs: &mut [&mut Entity]| {
            // enough for a few dozen searches; whoever finds it empty tries again next tick
            let (mut acts, mut budget) = (vec![], (6000 / batches).max(1500));
            for e in mobs.iter_mut().filter(|e| !crate::bosses::is_boss(e.body.kind)) {
                let id = e.body.id;
                if !survives(|| ai::tick(w, &senses, e, &mut acts, &mut budget, (difficulty, darkness))) {
                    failed.lock().unwrap().push(id);
                }
            }
            acts
        };
        if batches == 1 {
            acts.extend(run(&mut mobs));
        } else {
            mobs.par_chunks_mut(BATCH).map(run).collect::<Vec<_>>().into_iter().for_each(|a| acts.extend(a));
        }
        w.entities = entities;
        w.faulty.extend(failed.into_inner().unwrap());
    }
    s.profile.mark("mobs");
    acts::run(s, acts);
    s.profile.mark("mob acts");
    vehicle::tick(s);
    village::tick(s);
    raid::tick(s);
    gifts::tick(s);
    climate::tick(s);
    fangs::tick(s);
    s.profile.mark("vehicles");
    spawning::tick(s);
    s.profile.mark("spawning");
}

/// Metadata that changes all the time; everything else is written by `looks::sync` when `changed` is set.
fn sync_state(b: &mut Body, m: &mut Mob) {
    if m.changed {
        m.changed = false;
        looks::sync(b, m);
    }
    b.meta.set(md::LIVING_ENTITY_DATA_HEALTH_ID, |p| p.f32(m.health));
    if b.ty().mob {
        b.meta.set_bit(md::MOB_DATA_MOB_FLAGS_ID, 2, m.target.is_some());
    }
}
