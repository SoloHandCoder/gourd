//! Items with a use of their own: books, goat horns, spyglasses, brushes, bundles and lodestone compasses.
use super::{entity, entity_mut, show};
use crate::blocks::usage::{held, set_held, wear};
use crate::blocks::{FACES, center, offset};
use crate::components::ItemExt;
use crate::containers::take_from_bundle;
use crate::entity::EntityId;
use crate::server::Server;
use crate::using::{Using, hold, set_cooldown, stop};
use anyhow::Result;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{DEVICES, State, block, component, id_of, info, item, prop_int, sound, state, strip_ns, with};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text, compound};
use gourd_world::{BlockPos, Dim};

/// How long the use button can be held.
const SPYGLASS_TICKS: u32 = 1200;
const BRUSH_TICKS: u32 = 200;
const BUNDLE_TICKS: u32 = 200;

/// Right click into the air or on a block that did nothing. True if the item is used here.
pub fn start(s: &mut Server, id: EntityId, hand: i32, i: &ItemStack) -> bool {
    let Some((dim, pos)) = s.body(id).map(|b| (b.dim, b.pos)) else { return false };
    if i.has(component::WRITTEN_BOOK_CONTENT) {
        if let Some(p) = s.players.get(&id) {
            p.send(Packet::new(s2c::OPEN_BOOK).varint(hand));
        }
    } else if i.id == item::SPYGLASS {
        hold(s, id, hand, i.id, None);
        s.sound(dim, pos, sound::ITEM_SPYGLASS_USE, 7, 1.0, 1.0, Some(id));
    } else if let Some(name) = i.text(component::INSTRUMENT) {
        let horn = &DEVICES["instrument"][strip_ns(&name)];
        let Some(tune) = horn["sound_event"].as_str().and_then(|n| id_of("sound_event", n)) else { return false };
        hold(s, id, hand, i.id, None);
        // the player hears it at once
        s.sound(dim, pos, tune, 2, horn["range"].as_f64().unwrap_or(256.0) as f32 / 16.0, 1.0, Some(id));
        if let Some(n) = horn["durability_damage"].as_i64().filter(|n| *n > 0) {
            s.wear_equipment(id, hand as usize, n as i32);
        }
        set_cooldown(s, id, i, (horn["use_duration"].as_f64().unwrap_or(0.0) * 20.0) as u32);
    } else if i.has(component::BUNDLE_CONTENTS) {
        hold(s, id, hand, i.id, None);
        empty_bundle(s, id, hand);
    } else {
        return false;
    }
    true
}
/// Every tick while the use button is held.
pub fn tick(s: &mut Server, id: EntityId, u: Using) {
    let limit = match u.item {
        item::SPYGLASS => SPYGLASS_TICKS,
        item::BRUSH => BRUSH_TICKS,
        _ => {
            let i = held(s, id, u.hand);
            if i.has(component::BUNDLE_CONTENTS) {
                if u.ticks > 10 && u.ticks % 2 == 0 {
                    empty_bundle(s, id, u.hand);
                }
                BUNDLE_TICKS
            } else if let Some(name) = i.text(component::INSTRUMENT) {
                (DEVICES["instrument"][strip_ns(&name)]["use_duration"].as_f64().unwrap_or(0.0) * 20.0) as u32
            } else {
                return;
            }
        }
    };
    if u.ticks >= limit {
        return stop(s, id);
    }
    if u.item == item::BRUSH && u.ticks % 10 == 5 {
        sweep(s, id, u.hand);
    }
}
/// Throws the first stack out of a bundle.
fn empty_bundle(s: &mut Server, id: EntityId, hand: i32) {
    let mut bundle = held(s, id, hand);
    let Some(out) = take_from_bundle(&mut bundle) else { return };
    set_held(s, id, hand, bundle);
    s.drop_from_player(id, out);
    if let Some((dim, pos)) = s.body(id).map(|b| (b.dim, b.pos)) {
        s.sound(dim, pos, sound::ITEM_BUNDLE_DROP_CONTENTS, 7, 0.8, 0.8 + rand::random::<f32>() * 0.4, Some(id));
    }
}

/// Items used on a block that does nothing by itself.
pub fn on_block(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, i: &ItemStack) -> bool {
    match i.id {
        item::BRUSH => hold(s, id, hand, i.id, None),
        item::COMPASS if info(s.block(dim, p)).block == block::LODESTONE => {
            s.sound(dim, center(p), sound::ITEM_LODESTONE_COMPASS_LOCK, 7, 1.0, 1.0, None);
            let target = compound! { "dimension" => format!("minecraft:{}", dim.name()), "pos" => vec![p.0, p.1, p.2] };
            let mut one = ItemStack { count: 1, ..i.clone() };
            one.set_data(component::LODESTONE_TRACKER, compound! { "target" => target, "tracked" => true });
            if i.count == 1 && !s.players[&id].creative() {
                set_held(s, id, hand, one);
            } else {
                crate::blocks::usage::consume(s, id, hand);
                s.give(id, one);
            }
        }
        _ => return false,
    }
    true
}
/// Compasses forget lodestones that are gone.
pub fn check_compasses(s: &mut Server) {
    let mut lost = vec![];
    for p in s.players.values() {
        for (n, i) in p.inventory.slots.iter().enumerate().filter(|(_, i)| i.id == item::COMPASS && !i.components.added.is_empty()) {
            let Some(t) = i.data(component::LODESTONE_TRACKER).filter(|t| t.i64("tracked") != Some(0)) else { continue };
            let Some(target) = t.get("target").filter(|t| t.str("dimension").map(gourd_data::strip_ns) == Some(p.body.dim.name())) else { continue };
            let Some(Nbt::IntArray(at)) = target.get("pos") else { continue };
            let &[x, y, z] = &at[..] else { continue };
            let w = s.world(p.body.dim);
            if w.loaded((x, y, z)) && info(w.get((x, y, z))).block != block::LODESTONE {
                let mut i = i.clone();
                i.set_data(component::LODESTONE_TRACKER, compound! { "tracked" => true });
                lost.push((p.body.id, n, i));
            }
        }
    }
    lost.into_iter().for_each(|(id, n, i)| s.set_slot(id, n, i));
}

// ---- brushes ----

/// How far a suspicious block is brushed. Only its look is saved.
pub struct Brushed {
    count: u8,
    /// Ticks at which it starts to be covered again, and at which the next stroke counts.
    resets: u64,
    ready: u64,
}
fn dusted(count: u8) -> i32 {
    match count {
        0 => 0,
        1..3 => 1,
        3..6 => 2,
        _ => 3,
    }
}
fn is_suspicious(st: State) -> bool {
    gourd_data::block_of(st).class == "BrushableBlock"
}
/// One stroke over the block the player looks at.
fn sweep(s: &mut Server, id: EntityId, hand: i32) {
    let Some(pl) = s.players.get(&id) else { return };
    let (dim, eye, reach) = (pl.body.dim, pl.body.eye(), if pl.creative() { 5.0 } else { 4.5 });
    let look = pl.body.look().map(|c| c * reach);
    let Some((p, face, _)) = crate::physics::raycast(s.world(dim), eye, look) else { return stop(s, id) };
    let st = s.block(dim, p);
    let noise = match info(st).block {
        block::SUSPICIOUS_SAND => sound::ITEM_BRUSH_BRUSHING_SAND,
        block::SUSPICIOUS_GRAVEL => sound::ITEM_BRUSH_BRUSHING_GRAVEL,
        _ => sound::ITEM_BRUSH_BRUSHING_GENERIC,
    };
    s.block_sound(dim, p, noise, 1.0, 1.0, Some(id));
    if is_suspicious(st) && brush(s, dim, p, st, face) {
        wear(s, id, hand);
    }
}
/// True once the block is done.
fn brush(s: &mut Server, dim: Dim, p: BlockPos, st: State, face: usize) -> bool {
    let now = s.game_time;
    if let Some(b) = entity_mut(s, dim, p).filter(|b| b.nbt.get("hit_direction").is_none()) {
        b.nbt.set("hit_direction", face as i8);
        show(s, dim, p);
    }
    let b = s.world_mut(dim).devices.brushed.entry(p).or_insert(Brushed { count: 0, resets: 0, ready: 0 });
    b.resets = now + 40;
    if now < b.ready {
        return false;
    }
    b.ready = now + 10;
    b.count += 1;
    let count = b.count;
    dig_out(s, dim, p);
    if count < 10 {
        s.set_block(dim, p, with(st, "dusted", &dusted(count).to_string()));
        return false;
    }
    s.world_mut(dim).devices.brushed.remove(&p);
    let data = entity(s, dim, p).map(|b| (b.nbt.get("item").map(ItemStack::from_nbt), b.nbt.i64("hit_direction")));
    s.level_event(dim, p, 3008, st as i32, None);
    s.set_block(dim, p, if info(st).block == block::SUSPICIOUS_GRAVEL { state::GRAVEL } else { state::SAND });
    if let Some((Some(item), face)) = data {
        let q = offset(p, face.and_then(|f| usize::try_from(f).ok()).filter(|f| *f < FACES.len()).unwrap_or(1));
        s.drop_item(dim, [q.0 as f64 + 0.5, q.1 as f64 + 0.625, q.2 as f64 + 0.5], [0.0; 3], item, 0);
    }
    true
}
/// Decides what is hidden inside.
fn dig_out(s: &mut Server, dim: Dim, p: BlockPos) {
    let Some(b) = entity_mut(s, dim, p) else { return };
    let Some(table) = b.nbt.str("LootTable").map(str::to_owned) else { return };
    let seed = b.nbt.i64("LootTableSeed").unwrap_or(0);
    b.nbt.remove("LootTable");
    b.nbt.remove("LootTableSeed");
    if let Some(i) = crate::loot::with_seed(seed, || crate::loot::roll(&table, Default::default())).first() {
        b.nbt.set("item", i.to_nbt());
    }
    show(s, dim, p);
}
/// Dust settles again on blocks nobody brushes.
pub fn settle_dust(s: &mut Server, dim: Dim) {
    let now = s.game_time;
    let due: Vec<BlockPos> = s.world(dim).devices.brushed.iter().filter(|(_, b)| now >= b.resets).map(|(p, _)| *p).collect();
    for p in due {
        let brushed = &mut s.world_mut(dim).devices.brushed;
        let Some(b) = brushed.get_mut(&p) else { continue };
        b.count = b.count.saturating_sub(2);
        b.resets = now + 4;
        let count = b.count;
        if count == 0 {
            brushed.remove(&p);
        }
        let st = s.block(dim, p);
        if !is_suspicious(st) {
            s.world_mut(dim).devices.brushed.remove(&p);
            continue;
        }
        if count == 0 {
            if let Some(b) = entity_mut(s, dim, p) {
                b.nbt.remove("hit_direction");
            }
            show(s, dim, p);
        }
        if prop_int(st, "dusted") != dusted(count) {
            s.set_block(dim, p, with(st, "dusted", &dusted(count).to_string()));
        }
    }
}

// ---- books ----

/// The player saved or signed a book and quill.
pub fn edit_book(s: &mut Server, id: EntityId, r: &mut Reader) -> Result<()> {
    let slot = r.varint()?;
    let mut pages = vec![];
    for _ in 0..r.len(100)? {
        pages.push(r.string(1024)?.to_owned());
    }
    let title = r.option(|r| Ok(r.string(32)?.to_owned()))?;
    let Some(p) = s.players.get(&id) else { return Ok(()) };
    let slot = match slot {
        0..9 => crate::inventory::HOTBAR + slot as usize,
        40 => crate::inventory::OFFHAND,
        _ => return Ok(()),
    };
    let mut book = p.inventory.slots[slot].clone();
    if book.is_empty() || !book.has(component::WRITABLE_BOOK_CONTENT) {
        return Ok(());
    }
    if let Some(title) = title {
        let pages: Vec<Nbt> = pages.into_iter().map(|t| compound! { "raw" => Text::plain(t).to_nbt() }).collect();
        let content = compound! {
            "title" => compound! { "raw" => title }, "author" => p.profile.name.clone(), "generation" => 0, "pages" => pages, "resolved" => true
        };
        book.clear_component(component::WRITABLE_BOOK_CONTENT);
        book.id = item::WRITTEN_BOOK;
        book.set_data(component::WRITTEN_BOOK_CONTENT, content);
    } else {
        let pages: Vec<Nbt> = pages.into_iter().map(|t| compound! { "raw" => t }).collect();
        book.set_data(component::WRITABLE_BOOK_CONTENT, compound! { "pages" => pages });
    }
    s.set_slot(id, slot, book);
    Ok(())
}
