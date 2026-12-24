//! Clouds that stay on the ground and affect whoever stands in them: dragon breath.
use crate::effects::{self, Effect};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::fast::HashMap;
use gourd_data::{damage_type, effect, entity, item, metadata as md, particle, sound};
use gourd_protocol::ItemStack;
use gourd_world::Dim;

#[derive(Clone, Debug, Default)]
pub struct Cloud {
    pub radius: f64,
    /// Added to the radius every tick.
    pub growth: f64,
    /// Ticks before it does anything, and how long it lasts after that.
    pub wait: u32,
    pub lasts: u32,
    pub effects: Vec<Effect>,
    pub owner: Option<EntityId>,
    /// Until when someone is safe from it.
    pub(super) spared: HashMap<EntityId, u32>,
}

/// Dragon breath on the ground.
pub fn breathe(s: &mut Server, dim: Dim, pos: Vec3, owner: Option<EntityId>, level: i32, cloud: Cloud) -> EntityId {
    let mut b = Body::new(entity::AREA_EFFECT_CLOUD, dim, pos);
    b.meta.set(md::AREA_EFFECT_CLOUD_DATA_RADIUS, |p| p.f32(cloud.radius as f32));
    b.meta.set(md::AREA_EFFECT_CLOUD_DATA_WAITING, |p| p.bool(cloud.wait > 0));
    b.meta.set(md::AREA_EFFECT_CLOUD_DATA_PARTICLE, |p| p.varint(particle::DRAGON_BREATH as i32).f32(1.0));
    s.spawn(b, Kind::Cloud(Cloud { owner, effects: vec![Effect::new(effect::INSTANT_DAMAGE, level, 1)], ..cloud }))
}
/// The fireball of a dragon broke.
pub fn splash(s: &mut Server, dim: Dim, mut pos: Vec3, owner: Option<EntityId>) {
    let near = super::victims(s, dim, pos, 4.0, owner.unwrap_or(0)).first().and_then(|v| s.body(v.0)).map(|b| b.pos);
    pos = near.unwrap_or(pos);
    s.level_event(dim, block_pos(pos), 2006, 1, None);
    breathe(s, dim, pos, owner, 1, Cloud { radius: 3.0, growth: 4.0 / 600.0, wait: 20, lasts: 600, ..Default::default() });
}

pub fn tick(s: &mut Server) {
    let mut hits = vec![];
    for i in 0..s.worlds.len() {
        let dim = s.worlds[i].dim;
        let mut clouds = vec![];
        for e in s.worlds[i].entities.values_mut().filter(|e| !e.removed) {
            let Kind::Cloud(c) = &mut e.kind else { continue };
            let age = e.body.age;
            if age >= c.wait + c.lasts {
                e.removed = true;
                continue;
            }
            if age < c.wait {
                continue;
            }
            e.body.meta.set(md::AREA_EFFECT_CLOUD_DATA_WAITING, |p| p.bool(false));
            if c.growth != 0.0 {
                c.radius += c.growth;
                // the client grows it by itself in small steps
                if age % 20 == 0 {
                    e.body.meta.set(md::AREA_EFFECT_CLOUD_DATA_RADIUS, |p| p.f32(c.radius as f32));
                }
            }
            if age % 5 == 0 {
                c.spared.retain(|_, t| *t > age);
                clouds.push((e.body.id, e.body.pos, c.radius));
            }
        }
        for (id, pos, radius) in clouds {
            for (v, area) in super::victims(s, dim, pos, radius + 4.0, 0) {
                let Some(at) = s.body(v).map(|b| b.pos) else { continue };
                let inside = (at[0] - pos[0]).hypot(at[2] - pos[2]) <= radius && area.min[1] < pos[1] + 0.5 && area.max[1] > pos[1];
                if let Some(e) = s.entity_mut(id).filter(|_| inside)
                    && let Kind::Cloud(c) = &mut e.kind
                    && !c.spared.contains_key(&v)
                {
                    c.spared.insert(v, e.body.age + 20);
                    hits.push((id, v, c.owner, c.effects.clone()));
                }
            }
        }
    }
    for (id, target, attacker, list) in hits {
        for e in list {
            if effects::instant(e.id) {
                effects::apply_instant(s, target, e, 0.5, Cause { kind: damage_type::INDIRECT_MAGIC, attacker, direct: Some(id), at: None });
            } else {
                effects::add(s, target, e);
            }
        }
    }
}

/// An empty bottle used near the breath of a dragon. True if it was filled.
pub fn bottle(s: &mut Server, player: EntityId, hand: i32) -> bool {
    let Some(b) = s.players.get(&player).map(|p| &p.body) else { return false };
    let (dim, pos) = (b.dim, b.pos);
    let dragon = |o: Option<EntityId>| o.and_then(|o| s.body(o)).is_some_and(|b| b.kind == entity::ENDER_DRAGON);
    let near = s.world(dim).entities.values().find_map(|e| match &e.kind {
        Kind::Cloud(c) if !e.removed && dragon(c.owner) && distance(e.body.pos, pos) < c.radius + 2.5 => Some(e.body.id),
        _ => None,
    });
    let Some(e) = near.and_then(|id| s.entity_mut(id)) else { return false };
    if let Kind::Cloud(c) = &mut e.kind {
        c.radius -= 0.5;
        e.body.meta.set(md::AREA_EFFECT_CLOUD_DATA_RADIUS, |p| p.f32(c.radius as f32));
    }
    s.sound(dim, pos, sound::ITEM_BOTTLE_FILL_DRAGONBREATH, 6, 1.0, 1.0, None);
    crate::blocks::usage::exchange(s, player, hand, ItemStack::new(item::DRAGON_BREATH, 1));
    true
}
