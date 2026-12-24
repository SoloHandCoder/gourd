//! Jukeboxes. A song plays while `ticks_since_song_started` is in the block entity. With a single chest on top, the
//! jukebox plays all the discs in it one after the other.
use super::{entity, entity_mut, particles};
use crate::blocks::{offset, shape::UP};
use crate::components::ItemExt;
use crate::containers::{item_at, set_item, slots};
use crate::server::Server;
use gourd_data::{DEVICES, State, block_in_tag, component, id_of, particle, prop, prop_on, strip_ns, with};
use gourd_protocol::ItemStack;
use gourd_world::{BlockEntity, BlockPos, Dim};
use serde_json::Value;

const TICKS: &str = "ticks_since_song_started";
const POSITION: &str = "playlist_position";

fn song(disc: &ItemStack) -> Option<(u16, &'static Value)> {
    let name = disc.text(component::JUKEBOX_PLAYABLE).filter(|_| !disc.is_empty())?;
    Some((id_of("jukebox_song", &name)?, DEVICES["jukebox_song"].get(strip_ns(&name))?))
}
pub fn is_disc(i: &ItemStack) -> bool {
    song(i).is_some()
}
pub fn playing(b: &BlockEntity) -> bool {
    b.nbt.get(TICKS).is_some()
}
/// Comparator strength.
pub fn output(b: &BlockEntity) -> i32 {
    b.items.first().and_then(song).map_or(0, |s| s.1["comparator_output"].as_i64().unwrap_or(0) as i32)
}
/// Window value for the chest on top: the slot that plays, -1 for none.
pub fn position(b: &BlockEntity) -> i32 {
    b.nbt.i64(POSITION).unwrap_or(-1) as i32
}

/// Is there a chest on top to play from?
fn has_playlist(s: &Server, dim: Dim, p: BlockPos) -> bool {
    let above = s.block(dim, offset(p, UP));
    block_in_tag(above, "jukebox_containers") && prop(above, "type").is_none_or(|t| t == "single")
}
pub fn look_above(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let on = has_playlist(s, dim, p);
    if prop_on(st, "playlist_mode") != on {
        s.set_block(dim, p, with(st, "playlist_mode", if on { "true" } else { "false" }));
    }
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    if !prop_on(st, "has_record") {
        if prop_on(st, "playlist_mode") {
            advance(s, dim, p, false);
        }
        return;
    }
    let Some(b) = entity(s, dim, p) else { return };
    let Some(ticks) = b.nbt.i64(TICKS) else {
        if prop_on(st, "playlist_mode") {
            advance(s, dim, p, true);
        }
        return;
    };
    let length = b.items.first().and_then(song).map_or(0.0, |s| s.1["length_in_seconds"].as_f64().unwrap_or(0.0));
    if ticks >= (length * 20.0).ceil() as i64 + 20 {
        stop(s, dim, p);
        if prop_on(st, "playlist_mode") {
            advance(s, dim, p, true);
        }
        return;
    }
    if ticks % 20 == 0 {
        let up = if prop_on(st, "playlist_mode") { 2.2 } else { 1.2 };
        let at = [p.0 as f64 + 0.5, p.1 as f64 + up, p.2 as f64 + 0.5];
        // without a count the spread is the colour
        particles(s, dim, particle::NOTE, at, [rand::random_range(0..4) as f64 / 24.0, 0.0, 0.0], 1.0, 0);
    }
    // not worth saving the chunk for
    if let Some(b) = s.world_mut(dim).chunks.get_mut(&(p.0 >> 4, p.2 >> 4)).and_then(|c| c.block_entities.get_mut(&p)) {
        b.nbt.set(TICKS, ticks + 1);
    }
}

fn play(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(b) = entity_mut(s, dim, p) else { return };
    let Some((id, _)) = b.items.first().and_then(song) else { return };
    b.nbt.set(TICKS, 0i64);
    s.level_event(dim, p, 1010, id as i32, None);
    crate::redstone::power_changed(s, dim, p);
}
fn stop(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(b) = entity_mut(s, dim, p).filter(|b| playing(b)) else { return };
    b.nbt.remove(TICKS);
    s.level_event(dim, p, 1011, 0, None);
    crate::redstone::power_changed(s, dim, p);
}
/// Another disc, or none, is inside.
pub fn disc_changed(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(b) = entity(s, dim, p) else { return };
    let (full, disc) = (b.items.first().is_some_and(|i| !i.is_empty()), b.items.first().is_some_and(is_disc));
    let st = s.block(dim, p);
    s.set_block(dim, p, with(st, "has_record", if full { "true" } else { "false" }));
    if disc { play(s, dim, p) } else { stop(s, dim, p) }
}
/// Right click: the disc pops out.
pub fn eject(s: &mut Server, dim: Dim, p: BlockPos) {
    let disc = item_at(s, dim, (p, 0)).clone();
    let up = if has_playlist(s, dim, p) { 2.2 } else { 1.01 };
    let r = || 0.5 + (rand::random::<f64>() - 0.5) * 0.7;
    s.drop_item(dim, [p.0 as f64 + r(), p.1 as f64 + up, p.2 as f64 + r()], [0.0, 0.2, 0.0], disc, 10);
    set_item(s, dim, (p, 0), ItemStack::EMPTY);
}
/// Swaps the disc for the next one from the chest on top.
fn advance(s: &mut Server, dim: Dim, p: BlockPos, replay: bool) {
    let chest = slots(s, dim, offset(p, UP));
    let from = entity(s, dim, p).map_or(-1, position).clamp(-1, chest.len() as i32);
    let next = (1..=chest.len() as i32).map(|n| ((from + n) % chest.len() as i32) as usize).find(|i| is_disc(item_at(s, dim, chest[*i])));
    let Some(b) = entity_mut(s, dim, p) else { return };
    match next {
        Some(i) => {
            b.nbt.set(POSITION, i as i32);
            let (old, new) = (b.items.first().cloned().unwrap_or(ItemStack::EMPTY), item_at(s, dim, chest[i]).clone());
            set_item(s, dim, chest[i], old);
            set_item(s, dim, (p, 0), new);
        }
        None => {
            b.nbt.remove(POSITION);
            if replay {
                play(s, dim, p);
            }
        }
    }
}
