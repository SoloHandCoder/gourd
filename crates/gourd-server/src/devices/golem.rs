//! Golems made of blocks, and copper golems that become blocks again.
use super::{center, entity_mut, take_one};
use crate::blocks::usage;
use crate::entity::{Body, EntityId};
use crate::server::Server;
use gourd_data::{
    State, block, block_by_name, block_entity as be, block_in_tag, block_of, entity as e, in_tag, info, item, metadata as md, prop, sound, state,
    with,
};
use gourd_world::{BlockPos, Dim};
use rand::random_range;

const AGES: [&str; 4] = ["unaffected", "exposed", "weathered", "oxidized"];
const AGE: &str = "weather_state";
/// Game time of the next stage; -1 not chosen yet, -2 waxed.
const NEXT: &str = "next_weather_age";
const WAXED: i64 = -2;
/// Ticks between looks at copper golems.
const TURN: u64 = 20;

/// A pumpkin was put on something: does it get up?
pub fn pumpkin_placed(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let down = |n: i32| (p.0, p.1 - n, p.2);
    let is = |s: &Server, p, b: u16| info(s.block(dim, p)).block == b;
    let air = |s: &Server, p| s.block(dim, p) == 0;
    if is(s, down(1), block::SNOW_BLOCK) && is(s, down(2), block::SNOW_BLOCK) {
        rise(s, dim, &[p, down(1), down(2)], down(2), e::SNOW_GOLEM);
        return;
    }
    if is(s, down(1), block::IRON_BLOCK) && is(s, down(2), block::IRON_BLOCK) {
        for (x, z) in [(1, 0), (0, 1)] {
            let side = |n: i32, y: i32| (p.0 + x * n, p.1 - y, p.2 + z * n);
            let arms = [side(-1, 1), side(1, 1)];
            let around = [side(-1, 0), side(1, 0), side(-1, 2), side(1, 2)];
            if arms.iter().all(|a| is(s, *a, block::IRON_BLOCK)) && around.iter().all(|a| air(s, *a)) {
                if let Some(id) = rise(s, dim, &[p, down(1), down(2), arms[0], arms[1]], down(2), e::IRON_GOLEM)
                    && let Some(b) = s.body_mut(id)
                {
                    b.nbt.set("PlayerCreated", true);
                    b.meta.set(md::IRON_GOLEM_DATA_FLAGS_ID, |k| k.u8(1));
                }
                return;
            }
        }
    }
    let copper = s.block(dim, down(1));
    if block_in_tag(copper, "copper") {
        let name = block_of(copper).name;
        let plain = name.trim_start_matches("waxed_").trim_end_matches("_block");
        let age = AGES.iter().position(|a| plain.starts_with(a)).unwrap_or(0);
        let chest = block_by_name(&format!("{}_chest", name.trim_end_matches("_block")))
            .map(|b| with(b.default, "facing", prop(st, "facing").unwrap_or("north")));
        let Some(id) = rise(s, dim, &[p], p, e::COPPER_GOLEM) else { return };
        if let Some(chest) = chest {
            s.level_event(dim, down(1), 2001, copper as i32, None);
            s.set_block(dim, down(1), chest);
        }
        if let Some(b) = s.body_mut(id) {
            b.nbt.set(AGE, AGES[age]);
            show_age(b);
        }
        s.sound(dim, center(p), sound::ENTITY_COPPER_GOLEM_SPAWN, 6, 1.0, 1.0, None);
    }
}
fn rise(s: &mut Server, dim: Dim, parts: &[BlockPos], feet: BlockPos, kind: u16) -> Option<EntityId> {
    for p in parts {
        let old = s.block(dim, *p);
        s.level_event(dim, *p, 2001, old as i32, None);
        s.set_block(dim, *p, 0);
    }
    let at = [feet.0 as f64 + 0.5, feet.1 as f64 + 0.05, feet.2 as f64 + 0.5];
    let id = crate::mobs::spawn_mob(s, dim, at, kind)?;
    let f = crate::progress::Facts { entity: Some(id), ..Default::default() };
    super::trigger_near(s, dim, at.map(|c| c - 5.5), [at[0] + 5.5, at[1] + 7.5, at[2] + 5.5], "summoned_entity", f);
    Some(id)
}

fn age(b: &Body) -> usize {
    b.nbt.str(AGE).and_then(|a| AGES.iter().position(|n| *n == a)).unwrap_or(0)
}
/// Tells clients how green a copper golem is.
pub fn show_age(b: &mut Body) {
    let age = age(b) as i32;
    b.meta.set(md::COPPER_GOLEM_DATA_WEATHER_STATE, |k| k.varint(age));
}
fn set_age(b: &mut Body, age: usize) {
    b.nbt.set(AGE, AGES[age.min(3)]);
    show_age(b);
}

/// Copper golems get older, and in the end stand still for good.
pub fn tick(s: &mut Server, dim: Dim) {
    if !s.tick.is_multiple_of(TURN) {
        return;
    }
    let now = s.game_time as i64;
    let ids: Vec<EntityId> = s.world(dim).devices.golems.iter().copied().collect();
    for id in ids {
        let Some(b) = s.entity_mut(id).filter(|e| !e.removed).map(|e| &mut e.body) else {
            s.world_mut(dim).devices.golems.remove(&id);
            continue;
        };
        match b.nbt.i64(NEXT).unwrap_or(-1) {
            WAXED => continue,
            -1 => b.nbt.set(NEXT, now + random_range(504000..=552000)),
            next if age(b) < 3 && now >= next => {
                let older = age(b) + 1;
                set_age(b, older);
                b.nbt.set(NEXT, if older == 3 { 0 } else { next + random_range(504000..=552000) });
            }
            _ => {}
        }
        // one chance of 0.58 % per tick
        if age(b) == 3 && rand::random::<f64>() < 1.0 - (1.0f64 - 0.0058).powi(TURN as i32) {
            freeze(s, dim, id);
        }
    }
}
fn freeze(s: &mut Server, dim: Dim, id: EntityId) {
    let Some(b) = s.body(id) else { return };
    let (p, yaw) = (b.block_pos(), b.yaw);
    let name = s.mob(id).and_then(|m| m.name.as_ref()).map(|n| n.to_nbt());
    if s.block(dim, p) != 0 {
        return;
    }
    let facing = ["south", "west", "north", "east"][(yaw / 90.0 + 0.5).floor() as i64 as usize & 3];
    let pose = ["standing", "sitting", "running", "star"][random_range(0..4)];
    s.set_block(dim, p, with(with(state::OXIDIZED_COPPER_GOLEM_STATUE, "facing", facing), "copper_golem_pose", pose));
    if let (Some(name), Some(b)) = (name, entity_mut(s, dim, p)) {
        b.nbt.set("CustomName", name);
    }
    super::leash::untie_if_tied(s, id);
    if let Some(e) = s.entity_mut(id) {
        e.removed = true;
        let held: Vec<_> = e.body.equipment.iter().filter(|i| !i.is_empty()).cloned().collect();
        for i in held {
            s.pop_item(dim, p, i);
        }
    }
    s.sound(dim, center(p), sound::ENTITY_COPPER_GOLEM_BECOME_STATUE, 6, 1.0, 1.0, None);
}
/// An axe wakes a statue that is not green.
pub fn wake(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos) -> bool {
    let st = s.block(dim, p);
    if info(st).block != block::COPPER_GOLEM_STATUE || !in_tag("item", "axes", usage::held(s, id, hand).id) {
        return false;
    }
    let yaw = match prop(st, "facing") {
        Some("south") => 0.0,
        Some("west") => 90.0,
        Some("north") => 180.0,
        _ => 270.0,
    };
    let name = super::entity(s, dim, p).filter(|b| b.kind == be::COPPER_GOLEM_STATUE).and_then(|b| b.nbt.get("CustomName").cloned());
    s.set_block(dim, p, 0);
    let mut n = gourd_protocol::compound! {
        "id" => "minecraft:copper_golem",
        "Pos" => gourd_protocol::Nbt::List([p.0 as f64 + 0.5, p.1 as f64, p.2 as f64 + 0.5].map(gourd_protocol::Nbt::Double).to_vec()),
        "Rotation" => vec![gourd_protocol::Nbt::Float(yaw), gourd_protocol::Nbt::Float(0.0)],
    };
    if let Some(name) = name {
        n.set("CustomName", name);
    }
    crate::mobs::spawn_nbt(s, dim, &n);
    s.wear_equipment(id, hand as usize, 1);
    s.sound(dim, center(p), sound::ENTITY_COPPER_GOLEM_SPAWN, 6, 1.0, 1.0, None);
    true
}
/// Wax and axes work on copper golems as they do on blocks.
pub fn interact(s: &mut Server, player: EntityId, target: EntityId, hand: i32) -> bool {
    let held = usage::held(s, player, hand);
    let Some(b) = s.body_mut(target).filter(|b| b.kind == e::COPPER_GOLEM) else { return false };
    let (dim, p, waxed) = (b.dim, b.block_pos(), b.nbt.i64(NEXT) == Some(WAXED));
    let event = if held.id == item::HONEYCOMB && !waxed {
        b.nbt.set(NEXT, WAXED);
        take_one(s, player, hand);
        3003
    } else if in_tag("item", "axes", held.id) && (waxed || age(b) > 0) {
        if !waxed {
            let younger = age(b) - 1;
            set_age(b, younger);
        }
        b.nbt.set(NEXT, -1i64);
        s.wear_equipment(player, hand as usize, 1);
        if waxed { 3004 } else { 3005 }
    } else {
        return false;
    };
    s.level_event(dim, p, event, 0, None);
    true
}
