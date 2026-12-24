//! Breaking blocks by hand: speed, cracks and tool wear.
use crate::blocks::center;
use crate::entity::EntityId;
use crate::player::Player;
use crate::server::Server;
use crate::stats::{attribute, component};
use crate::survival::{exhaust, submerged};
use crate::world::World;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, attribute as attr, block_in_tag, block_of, effect, strip_ns};
use gourd_protocol::{ItemStack, Packet};
use gourd_world::BlockPos;
use serde_json::Value;

/// Does a block list from the data files (a name, a `#tag` or an array of names) contain a block?
fn matches(blocks: &Value, state: State) -> bool {
    match blocks {
        Value::String(s) if s.starts_with('#') => block_in_tag(state, s),
        Value::String(s) => strip_ns(s) == block_of(state).name,
        Value::Array(a) => a.iter().any(|b| matches(b, state)),
        _ => false,
    }
}
fn rule<'a>(tool: &'a ItemStack, state: State, key: &str) -> Option<&'a Value> {
    let rules = component(tool, "tool")["rules"].as_array()?;
    rules.iter().filter(|r| !r[key].is_null()).find(|r| matches(&r["blocks"], state)).map(|r| &r[key])
}
/// Does breaking a block with this item give its drops?
pub fn can_harvest(tool: &ItemStack, state: State) -> bool {
    !block_of(state).requires_tool || rule(tool, state, "correct_for_drops").is_some_and(|v| v == true)
}
/// Speed of an item on a block, 1 for a bare hand.
pub fn tool_speed(tool: &ItemStack, state: State) -> f64 {
    let default = component(tool, "tool")["default_mining_speed"].as_f64().unwrap_or(1.0);
    rule(tool, state, "speed").and_then(Value::as_f64).unwrap_or(default)
}
/// Share of a block a player breaks per tick; 1 or more breaks it at once.
pub fn progress(w: &World, p: &Player, state: State) -> f64 {
    let hardness = block_of(state).hardness as f64;
    if hardness < 0.0 {
        return 0.0;
    }
    let tool = p.inventory.held();
    let mut speed = tool_speed(tool, state);
    if speed > 1.0 {
        speed += attribute(&p.body, attr::MINING_EFFICIENCY);
    }
    let level = |e| crate::effects::level(&p.body, e);
    if let Some(l) = level(effect::HASTE).max(level(effect::CONDUIT_POWER)) {
        speed *= 1.0 + 0.2 * (l + 1) as f64;
    }
    if let Some(l) = level(effect::MINING_FATIGUE) {
        speed *= [0.3, 0.09, 0.0027, 0.00081][l.clamp(0, 3) as usize];
    }
    speed *= attribute(&p.body, attr::BLOCK_BREAK_SPEED);
    if submerged(w, p.body.eye(), 1) {
        speed *= attribute(&p.body, attr::SUBMERGED_MINING_SPEED);
    }
    if !p.body.on_ground {
        speed /= 5.0;
    }
    speed / hardness / if can_harvest(tool, state) { 30.0 } else { 100.0 }
}

pub fn dig(s: &mut Server, id: EntityId, pos: BlockPos, finish: bool) {
    let Some(p) = s.players.get(&id) else { return };
    let state = s.block(p.body.dim, pos);
    let progress = progress(s.world(p.body.dim), p, state);
    if state == 0 {
        return s.resend(id, pos);
    }
    if !finish {
        if progress >= 1.0 {
            return destroy(s, id, pos);
        }
        let now = s.tick;
        s.players.get_mut(&id).unwrap().digging = Some((pos, now));
        return;
    }
    let Some((_, start)) = p.digging.filter(|d| d.0 == pos) else { return s.resend(id, pos) };
    s.players.get_mut(&id).unwrap().digging = None;
    // packets arrive unevenly, so a bit too early is fine
    if progress * (s.tick - start + 1) as f64 >= 0.7 {
        destroy(s, id, pos);
    } else {
        s.players.get_mut(&id).unwrap().vitals.mining_late = Some((pos, start));
    }
}
fn destroy(s: &mut Server, id: EntityId, pos: BlockPos) {
    let p = &s.players[&id];
    let state = s.block(p.body.dim, pos);
    let tool = component(p.inventory.held(), "tool");
    let works = tool.is_object();
    let wear = if tool.is_object() && block_of(state).hardness != 0.0 { tool["damage_per_block"].as_i64().unwrap_or(1) } else { 0 };
    let before = p.inventory.held().id;
    if s.break_block(id, pos) {
        if works {
            crate::progress::used(s, id, before);
        }
        // a plugin may have changed the held item
        if wear > 0 && s.players.get(&id).is_some_and(|p| p.inventory.held().id == before) {
            s.wear_equipment(id, 0, wear as i32);
        }
        exhaust(s, id, 0.005);
    }
}

/// Shows cracks to others and finishes blocks the client was too fast for.
pub fn tick(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let w = s.world(p.body.dim);
    let done = |(pos, start): (BlockPos, u64)| progress(w, p, w.get(pos)) * (s.tick - start + 1) as f64;
    let reachable = |pos| crate::entity::distance(p.body.eye(), center(pos)) <= 7.0;
    if let Some(late) = p.vitals.mining_late {
        let gone = w.get(late.0) == 0 || !reachable(late.0);
        if gone || done(late) >= 1.0 {
            s.players.get_mut(&id).unwrap().vitals.mining_late = None;
            if gone {
                s.resend(id, late.0);
            } else {
                destroy(s, id, late.0);
            }
        }
        return;
    }
    let crack = p.digging.filter(|d| w.get(d.0) != 0).map(|d| (d.0, (done(d) * 10.0).min(9.0) as i32));
    if let Some((pos, start)) = p.digging.filter(|_| crack.is_some()) {
        // breaking particles, with a sound every fourth tick
        s.level_event(p.body.dim, pos, if (s.tick - start) % 4 == 0 { 2020 } else { 2019 }, 1, None);
    }
    if crack == p.vitals.crack {
        return;
    }
    let show = |(pos, stage): (BlockPos, i32)| {
        let k = Packet::new(s2c::BLOCK_DESTRUCTION).varint(id).pos(pos).u8(stage as u8);
        s.broadcast_near_of(id, p.body.dim, center(pos), 32.0, k, Some(id));
    };
    if let Some((old, _)) = p.vitals.crack.filter(|o| crack.is_none_or(|c| c.0 != o.0)) {
        show((old, -1));
    }
    crack.into_iter().for_each(show);
    s.players.get_mut(&id).unwrap().vitals.crack = crack;
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{item, state};

    #[test]
    fn tools() {
        let [hand, wood, iron, shears] = [0, item::WOODEN_PICKAXE, item::IRON_PICKAXE, item::SHEARS].map(|i| ItemStack::new(i, 1));
        assert!(can_harvest(&hand, state::DIRT) && !can_harvest(&hand, state::STONE));
        assert!(can_harvest(&wood, state::STONE) && !can_harvest(&wood, state::DIAMOND_ORE) && can_harvest(&iron, state::DIAMOND_ORE));
        assert_eq!((tool_speed(&hand, state::STONE), tool_speed(&iron, state::STONE), tool_speed(&iron, state::DIRT)), (1.0, 6.0, 1.0));
        assert_eq!(tool_speed(&shears, state::OAK_LEAVES), 15.0);
    }
}
