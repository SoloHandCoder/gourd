//! Beacons: the pyramid, effects for players around it, and its window.
use super::{entity, entity_mut, show};
use crate::blocks::center;
use crate::effects::{self, Effect};
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::{block, block_in_tag, effect, id_of, info, name_of, sound};
use gourd_protocol::{ItemStack, Reader};
use gourd_world::{BlockEntity, BlockPos, Dim};

/// Effects by the number of pyramid levels they need; the last one can only be the second effect.
const EFFECTS: [&[u16]; 4] =
    [&[effect::SPEED, effect::HASTE], &[effect::RESISTANCE, effect::JUMP_BOOST], &[effect::STRENGTH], &[effect::REGENERATION]];
const KEYS: [&str; 2] = ["primary_effect", "secondary_effect"];
/// How often effects are given and the pyramid is looked at.
const PERIOD: u64 = 80;

fn chosen(b: &BlockEntity) -> [Option<u16>; 2] {
    KEYS.map(|k| b.nbt.str(k).and_then(|n| id_of("mob_effect", n)).filter(|e| EFFECTS.iter().any(|l| l.contains(e))))
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos) {
    if !s.game_time.is_multiple_of(PERIOD) {
        return;
    }
    let levels = if beam_is_free(s, dim, p) { pyramid(s, dim, p) } else { 0 };
    let Some(b) = entity(s, dim, p) else { return };
    let before = b.nbt.i64("Levels").unwrap_or(0) as i32;
    let [primary, secondary] = chosen(b);
    if levels != before {
        if let Some(b) = entity_mut(s, dim, p) {
            b.nbt.set("Levels", levels);
        }
        if (levels > 0) != (before > 0) {
            let sound = if levels > 0 { sound::BLOCK_BEACON_ACTIVATE } else { sound::BLOCK_BEACON_DEACTIVATE };
            s.block_sound(dim, p, sound, 1.0, 1.0, None);
            if levels > 0 {
                let [x, y, z] = center(p);
                let (min, max) = ([x - 11.0, y - 10.5, z - 11.0], [x + 11.0, y + 5.0, z + 11.0]);
                let f = crate::progress::Facts { number: levels as i64, ..Default::default() };
                super::trigger_near(s, dim, min, max, "construct_beacon", f);
            }
        }
    }
    if levels == 0 {
        return;
    }
    s.block_sound(dim, p, sound::BLOCK_BEACON_AMBIENT, 1.0, 1.0, None);
    let Some(primary) = primary else { return };
    let double = levels >= 4 && secondary == Some(primary);
    let mut give = vec![(primary, double as i32)];
    give.extend(secondary.filter(|e| levels >= 4 && *e != primary).map(|e| (e, 0)));
    let (range, ticks) = ((levels * 10 + 10) as f64, (9 + levels * 2) * 20);
    let c = center(p);
    let near = |a: &crate::entity::Body| {
        let d: [f64; 3] = std::array::from_fn(|i| a.pos[i] - c[i]);
        a.dim == dim && d[0].abs() <= range + 0.5 && d[2].abs() <= range + 0.5 && d[1] >= -range - 0.5 - a.ty().height
    };
    let ids: Vec<EntityId> = s.players.values().filter(|p| !p.dead && near(&p.body)).map(|p| p.body.id).collect();
    for id in ids {
        for (e, level) in &give {
            effects::add(s, id, Effect::new(*e, *level, ticks));
        }
    }
}

/// Complete layers below the beacon, at most 4.
pub fn pyramid(s: &Server, dim: Dim, (x, y, z): BlockPos) -> i32 {
    let w = s.world(dim);
    let complete =
        |n: &i32| w.in_height(y - n) && (x - n..=x + n).all(|x| (z - n..=z + n).all(|z| block_in_tag(w.get((x, y - n, z)), "beacon_base_blocks")));
    (1..=4).take_while(complete).last().unwrap_or(0)
}
fn beam_is_free(s: &Server, dim: Dim, (x, y, z): BlockPos) -> bool {
    let w = s.world(dim);
    (y + 1..dim.min_y() + dim.height()).all(|y| {
        let i = info(w.get((x, y, z)));
        i.dampening < 15 || i.block == block::BEDROCK
    })
}

/// Window values: levels and both effects, as id + 1.
pub fn data(b: &BlockEntity) -> Vec<i16> {
    let [a, c] = chosen(b).map(|e| e.map_or(0, |e| e as i16 + 1));
    vec![b.nbt.i64("Levels").unwrap_or(0) as i16, a, c]
}
fn allowed(primary: Option<u16>, secondary: Option<u16>, levels: i32) -> bool {
    let needs = |e: u16| EFFECTS.iter().position(|l| l.contains(&e)).map(|l| l as i32 + 1);
    match (primary.map(needs), secondary.map(needs)) {
        (None, None) => true,
        (Some(Some(a)), b) if a < 4 && a <= levels => match b {
            None => true,
            // the first effect again makes it stronger
            Some(Some(b)) => levels >= 4 && (b == 4 || secondary == primary),
            Some(None) => false,
        },
        _ => false,
    }
}
/// The player confirmed a choice in the window. Returns false for choices the window doesn't offer.
pub fn choose(s: &mut Server, id: EntityId, r: &mut Reader) -> anyhow::Result<()> {
    let [a, b] = [r.option(Reader::varint)?, r.option(Reader::varint)?].map(|e| e.map(|e| e as u16));
    let Some((dim, p)) = crate::containers::beacon_window(s, id) else { return Ok(()) };
    let Some(levels) = entity(s, dim, p).map(|b| b.nbt.i64("Levels").unwrap_or(0) as i32) else { return Ok(()) };
    if !allowed(a, b, levels) || !crate::containers::pay_beacon(s, id) {
        return Ok(());
    }
    let Some(be) = entity_mut(s, dim, p) else { return Ok(()) };
    for (key, e) in KEYS.iter().zip([a, b]) {
        match e {
            Some(e) => be.nbt.set(key, format!("minecraft:{}", name_of("mob_effect", e))),
            None => be.nbt.remove(key),
        }
    }
    show(s, dim, p);
    s.block_sound(dim, p, sound::BLOCK_BEACON_POWER_SELECT, 1.0, 1.0, None);
    Ok(())
}
pub fn accepts(i: &ItemStack) -> bool {
    gourd_data::in_tag("item", "beacon_payment_items", i.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices() {
        let (speed, strength, regen) = (Some(effect::SPEED), Some(effect::STRENGTH), Some(effect::REGENERATION));
        assert!(allowed(speed, None, 1) && !allowed(strength, None, 2) && allowed(strength, None, 3));
        assert!(allowed(speed, regen, 4) && allowed(speed, speed, 4) && !allowed(speed, regen, 3));
        assert!(!allowed(regen, None, 4) && !allowed(speed, strength, 4) && !allowed(Some(effect::POISON), None, 4) && !allowed(None, regen, 4));
    }
}
