//! Writing on signs.
use super::family::{Family, family};
use super::shape::*;
use super::{center, usage};
use crate::entity::EntityId;
use crate::plugins::hooks::SignLine;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block_entity, item, prop, prop_int, sound};
use gourd_protocol::{Nbt, Packet, compound};
use gourd_world::{BlockEntity, BlockPos, Dim};

pub fn is_sign(s: State) -> bool {
    matches!(family(s), Family::Standing | Family::WallSign | Family::HangingSign | Family::Plain) && gourd_data::block_of(s).name.ends_with("_sign")
}
fn side(front: bool) -> &'static str {
    if front { "front_text" } else { "back_text" }
}
fn blank() -> Nbt {
    let empty = || Nbt::from(String::new());
    compound! { "messages" => vec![empty(), empty(), empty(), empty()], "color" => "black", "has_glowing_text" => false }
}

/// The sign's data, made on first use.
fn entity(s: &mut Server, dim: Dim, p: BlockPos) -> Option<&mut BlockEntity> {
    let st = s.block(dim, p);
    if !is_sign(st) {
        return None;
    }
    let w = s.world_mut(dim);
    // every caller changes something visible
    w.changed.insert(p);
    let c = w.chunk_at_mut(p)?;
    c.dirty = true;
    let e = c.block_entities.entry(p).or_insert_with(|| BlockEntity::new(gourd_data::block_entity_of(st).unwrap_or(block_entity::SIGN), 0));
    if e.nbt.get("front_text").is_none() {
        e.nbt.set("front_text", blank());
        e.nbt.set("back_text", blank());
        e.nbt.set("is_waxed", false);
    }
    Some(e)
}
/// Does the player stand on the side with the front text?
fn faces_front(s: &Server, id: EntityId, p: BlockPos, st: State) -> bool {
    let Some(pl) = s.players.get(&id) else { return true };
    let turn = match prop(st, "rotation") {
        Some(_) => prop_int(st, "rotation") as f64 * 22.5,
        None => [180.0, 0.0, 90.0, 270.0][facing(st) - 2],
    };
    // wall signs sit at the back of their block
    let mut c = center(p);
    if family(st) == Family::WallSign {
        let f = super::FACES[facing(st)];
        c = [c[0] - f.0 as f64 * 0.4375, c[1], c[2] - f.2 as f64 * 0.4375];
    }
    let (x, z) = (pl.body.pos[0] - c[0], pl.body.pos[2] - c[2]);
    let angle = z.atan2(x).to_degrees() - 90.0 - turn;
    (angle + 180.0).rem_euclid(360.0) - 180.0 >= -90.0 && (angle + 180.0).rem_euclid(360.0) - 180.0 <= 90.0
}

/// Lets a player write on a sign.
pub fn open(s: &mut Server, id: EntityId, dim: Dim, p: BlockPos, front: bool) {
    if entity(s, dim, p).is_none() {
        return;
    }
    s.world_mut(dim).sign_editors.insert(p, id);
    if let Some(pl) = s.players.get(&id) {
        // the editor needs to know the block
        pl.send(Packet::new(s2c::BLOCK_UPDATE).pos(p).varint(s.block(dim, p) as i32));
        pl.send(Packet::new(s2c::OPEN_SIGN_EDITOR).pos(p).varint(front as i32));
    }
}
/// Text from the client.
pub fn update(s: &mut Server, id: EntityId, p: BlockPos, lines: [&str; 4], front: bool) {
    let Some(pl) = s.players.get(&id) else { return };
    let (dim, near) = (pl.body.dim, crate::entity::distance(pl.body.pos, center(p)) < 16.0);
    if s.world(dim).sign_editors.get(&p) != Some(&id) {
        return;
    }
    s.world_mut(dim).sign_editors.remove(&p);
    if !near {
        return;
    }
    let clean = |l: &str| {
        let mut out = String::new();
        let mut chars = l.chars();
        while let Some(c) = chars.next() {
            // formatting codes
            if c == '§' {
                chars.next();
            } else if !c.is_control() {
                out.push(c);
            }
        }
        out
    };
    let waxed = |e: &BlockEntity| e.nbt.i64("is_waxed").unwrap_or(0) != 0;
    if entity(s, dim, p).is_none_or(|e| waxed(e)) {
        return;
    }
    let lines = crate::plugins::hooks::sign_edit(s, id, dim, p, front, &lines.map(clean));
    // the sign shows the writer what they typed until it hears something else
    let Some(e) = entity(s, dim, p).filter(|e| !waxed(e)) else { return };
    if let Some(lines) = lines {
        let mut text = e.nbt.get(side(front)).cloned().unwrap_or_else(blank);
        let line = |l| match l {
            SignLine::Typed(t) => Nbt::from(t),
            SignLine::Styled(t) => t.to_nbt(),
        };
        text.set("messages", lines.map(line).to_vec());
        e.nbt.set(side(front), text);
    }
}

/// What one side says: lines, colour, glowing.
pub struct Writing {
    pub lines: Vec<Nbt>,
    pub color: String,
    pub glowing: bool,
    pub waxed: bool,
}
pub fn read(s: &Server, dim: Dim, p: BlockPos, front: bool) -> Option<Writing> {
    if !is_sign(s.block(dim, p)) {
        return None;
    }
    let nbt = s.world(dim).chunk_at(p).and_then(|c| c.block_entities.get(&p)).map(|b| &b.nbt);
    let text = nbt.and_then(|n| n.get(side(front)));
    let mut lines = text.and_then(|t| t.get("messages")).map_or(vec![], |m| m.as_list().to_vec());
    lines.resize_with(4, || Nbt::from(String::new()));
    Some(Writing {
        lines,
        color: text.and_then(|t| t.str("color")).unwrap_or("black").to_owned(),
        glowing: text.and_then(|t| t.i64("has_glowing_text")).unwrap_or(0) != 0,
        waxed: nbt.and_then(|n| n.i64("is_waxed")).unwrap_or(0) != 0,
    })
}
/// False if there is no sign.
pub fn write(s: &mut Server, dim: Dim, p: BlockPos, front: bool, new: Writing) -> bool {
    let Some(e) = entity(s, dim, p) else { return false };
    e.nbt.set(side(front), compound! { "messages" => new.lines, "color" => new.color, "has_glowing_text" => new.glowing });
    e.nbt.set("is_waxed", new.waxed);
    true
}

/// Right click: dye, ink and honeycomb change the sign, anything else opens the editor.
pub fn use_on(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos, st: State) -> bool {
    let front = faces_front(s, id, p, st);
    let held = usage::held(s, id, hand);
    let busy = s
        .world(dim)
        .sign_editors
        .get(&p)
        .is_some_and(|e| *e != id && s.players.get(e).is_some_and(|o| crate::entity::distance(o.body.pos, center(p)) < 8.0));
    let Some(e) = entity(s, dim, p) else { return false };
    let waxed = e.nbt.i64("is_waxed").unwrap_or(0) != 0;
    let mut text = e.nbt.get(side(front)).cloned().unwrap_or_else(blank);
    let written = text.get("messages").is_some_and(|m| m.as_list().iter().any(|l| l.as_str() != Some("")));
    let glowing = text.i64("has_glowing_text").unwrap_or(0) != 0;
    let mut used = None;
    if !waxed && !busy {
        match held.id {
            _ if held.is_empty() => {}
            item::GLOW_INK_SAC if written && !glowing => {
                text.set("has_glowing_text", true);
                used = Some(sound::ITEM_GLOW_INK_SAC_USE);
            }
            item::INK_SAC if written && glowing => {
                text.set("has_glowing_text", false);
                used = Some(sound::ITEM_INK_SAC_USE);
            }
            item::HONEYCOMB => {
                e.nbt.set("is_waxed", true);
                s.level_event(dim, p, 3003, 0, None);
                usage::consume(s, id, hand);
                return true;
            }
            i => {
                if let Some(color) = gourd_data::item_components(i)["dye"].as_str().filter(|c| written && text.str("color") != Some(c)) {
                    text.set("color", color);
                    used = Some(sound::ITEM_DYE_USE);
                }
            }
        }
    }
    if let Some(sound) = used {
        e.nbt.set(side(front), text);
        s.block_sound(dim, p, sound, 1.0, 1.0, None);
        usage::consume(s, id, hand);
        return true;
    }
    if hand != 0 {
        return false;
    }
    if waxed {
        let hanging = gourd_data::block_of(st).name.ends_with("_hanging_sign");
        let sound = if hanging { sound::BLOCK_HANGING_SIGN_WAXED_INTERACT_FAIL } else { sound::BLOCK_SIGN_WAXED_INTERACT_FAIL };
        s.block_sound(dim, p, sound, 1.0, 1.0, None);
    } else if !busy {
        open(s, id, dim, p, front);
    }
    true
}
/// Hanging signs can be chained: does this click add another one below?
pub fn chains(s: &Server, id: EntityId, hand: i32, st: State, face: usize) -> bool {
    let held = usage::held(s, id, hand);
    !held.is_empty()
        && gourd_data::in_tag("item", "hanging_signs", held.id)
        && family(st) != Family::WallSign
        && face == DOWN
        && gourd_data::block_of(st).name.ends_with("_hanging_sign")
}
