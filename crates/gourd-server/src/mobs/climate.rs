//! What weather and warmth do to mobs: lightning, freezing skeletons, melting snow golems. And cats that move into villages.
use super::{acts, spawn_mob, spawn_with, village};
use crate::entity::{Body, EntityId, Kind, distance};
use crate::player::GameMode;
use crate::server::Server;
use crate::survival::{Cause, hurt};
use gourd_data::{BIOMES, block, damage_type, entity as e, in_tag, info, item, metadata as md, name_of, sound, state};
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};
use rand::random_range;

/// Ticks in powder snow until a skeleton starts to turn, and until it is a stray.
const FROZEN: i32 = 140;
const STRAY: i32 = FROZEN + 300;

/// Lightning hits a mob. True if that is all that happens to it.
pub fn struck(s: &mut Server, id: EntityId) -> bool {
    let peaceful = s.difficulty() == 0;
    let Some(x) = s.entity_mut(id).filter(|x| !x.removed) else { return false };
    let (b, Kind::Mob(m)) = (&mut x.body, &mut x.kind) else { return false };
    match b.kind {
        e::VILLAGER | e::PIG if !peaceful => {
            let into = if b.kind == e::PIG { e::ZOMBIFIED_PIGLIN } else { e::WITCH };
            if let Some(x) = acts::convert(s, id, into).and_then(|new| s.entity_mut(new)) {
                if into == e::ZOMBIFIED_PIGLIN {
                    x.body.equipment[0] = ItemStack::new(item::GOLDEN_SWORD, 1);
                }
                x.mob_mut().into_iter().for_each(|m| m.persistent = true);
            }
            true
        }
        e::CREEPER => {
            (m.powered, m.changed) = (true, true);
            false
        }
        e::MOOSHROOM => {
            (m.look.variant, m.changed) = (m.look.variant ^ 1, true);
            acts::cry(s, id, sound::ENTITY_MOOSHROOM_CONVERT, 2.0);
            true
        }
        e::TURTLE => {
            hurt(s, id, f32::MAX, Cause::new(damage_type::LIGHTNING_BOLT));
            true
        }
        _ => false,
    }
}

fn melts(s: &Server, b: &Body) -> bool {
    let p = b.block_pos();
    let warm = |n: u16| BIOMES[name_of("worldgen/biome", n)]["attributes"]["minecraft:gameplay/snow_golem_melts"] == true;
    b.dim == Dim::Nether || s.world(b.dim).chunk_at(p).is_some_and(|c| warm(c.biome(p.0, p.1, p.2)))
}
/// Every 10 ticks for skeletons: powder snow turns them into strays.
fn freeze(s: &mut Server, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    let st = |p: BlockPos| info(s.block(b.dim, p)).block == block::POWDER_SNOW;
    let warm = b.equipment[2..].iter().any(|i| in_tag("item", "freeze_immune_wearables", i.id));
    let cold = (st(b.block_pos()) || st(crate::entity::block_pos(b.eye()))) && !warm;
    let saved = b.nbt.i64("StrayConversionTime").filter(|t| *t >= 0).map(|t| (STRAY as i64 - t).clamp(FROZEN as i64, STRAY as i64) as i32);
    let Some(x) = s.entity_mut(id) else { return };
    let (b, Kind::Mob(m)) = (&mut x.body, &mut x.kind) else { return };
    let before = if m.ai.frozen == 0 { saved.unwrap_or(0) } else { m.ai.frozen };
    if !cold && before == 0 {
        return;
    }
    let now = if cold { before + 10 } else { 0 };
    m.ai.frozen = now;
    if (now >= FROZEN) != (before >= FROZEN) || saved.is_some() && !cold {
        b.meta.set(md::SKELETON_DATA_STRAY_CONVERSION_ID, |p| p.bool(now >= FROZEN));
    }
    if now >= FROZEN {
        b.nbt.set("StrayConversionTime", STRAY - now);
    } else {
        b.nbt.remove("StrayConversionTime");
    }
    if now >= STRAY {
        b.nbt.remove("StrayConversionTime");
        let (dim, pos) = (b.dim, b.pos);
        acts::convert(s, id, e::STRAY);
        s.sound(dim, pos, sound::ENTITY_SKELETON_CONVERTED_TO_STRAY, 5, 1.0, 1.0, None);
    }
}
/// Every 5 ticks for snow golems: they leave snow behind, and melt where it is warm.
fn golem(s: &mut Server, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    let (dim, pos) = (b.dim, b.pos);
    if melts(s, b) {
        hurt(s, id, 1.0, Cause::new(damage_type::ON_FIRE));
    }
    if !s.rules.mob_griefing {
        return;
    }
    for i in 0..4 {
        let off = |n: i32| (n * 2 - 1) as f64 * 0.25;
        let p = crate::entity::block_pos([pos[0] + off(i % 2), pos[1], pos[2] + off(i / 2)]);
        if s.world(dim).in_height(p.1) && s.block(dim, p) == 0 && crate::weather::holds_snow(s.block(dim, (p.0, p.1 - 1, p.2))) {
            s.set_block(dim, p, state::SNOW);
        }
    }
}

pub fn tick(s: &mut Server) {
    if s.tick.is_multiple_of(5) {
        for i in 0..s.worlds.len() {
            let w = &s.worlds[i];
            let due = |x: &&crate::entity::Entity| x.body.kind == e::SNOW_GOLEM || x.body.kind == e::SKELETON && s.tick.is_multiple_of(10);
            let some = w.entities.values().filter(due);
            let some = some.filter(|x| !x.removed && w.near.contains(x.body.chunk()) && x.mob().is_some_and(super::Mob::alive));
            for (id, kind) in some.map(|x| (x.body.id, x.body.kind)).collect::<Vec<_>>() {
                if kind == e::SKELETON { freeze(s, id) } else { golem(s, id) }
            }
        }
    }
    if s.tick.is_multiple_of(1200) && s.config.spawn_mobs && s.rules.spawn_mobs {
        cat(s);
    }
}

/// Once a minute a cat may appear near somebody in a village or at a witch's hut.
fn cat(s: &mut Server) {
    let there: Vec<BlockPos> = s
        .players
        .values()
        .filter(|p| p.body.dim == Dim::Overworld && p.gamemode != GameMode::Spectator && !p.dead)
        .map(|p| p.body.block_pos())
        .collect();
    if there.is_empty() {
        return;
    }
    let (x, y, z) = there[random_range(0..there.len())];
    let off = || random_range(8..32) * if rand::random() { 1 } else { -1 };
    stray(s, (x + off(), y, z + off()));
}
/// A cat appears here, if this is a place for one.
pub fn stray(s: &mut Server, p: BlockPos) -> Option<EntityId> {
    let dim = Dim::Overworld;
    let w = s.world(dim);
    let free = |q| gourd_data::shape(info(w.get(q)).collision).is_empty() && info(w.get(q)).fluid == 0;
    let ground = w.get((p.0, p.1 - 1, p.2));
    if !w.loaded(p) || !free(p) || !free((p.0, p.1 + 1, p.2)) || !info(ground).face_sturdy(1) {
        return None;
    }
    let at = [p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5];
    let near = |r: f64| {
        let d = |a: &Body, i: usize| (a.pos[i] - at[i]).abs();
        w.entities
            .values()
            .filter(|x| x.body.kind == e::CAT && !x.removed && d(&x.body, 0) <= r && d(&x.body, 2) <= r && d(&x.body, 1) <= 8.0)
            .count()
    };
    if village::near(s, dim, p, 2) {
        let beds = village::beds(s, dim).filter(|b| distance([b.0 as f64, b.1 as f64, b.2 as f64], at) <= 48.0).count();
        return if beds > 4 && near(48.0) < 5 { spawn_mob(s, dim, at, e::CAT) } else { None };
    }
    if s.in_structure(dim, p, &"#minecraft:cats_spawn_in".into()) && near(16.0) == 0 {
        return spawn_with(s, dim, at, e::CAT, |_, m| m.persistent = true);
    }
    None
}
