//! Item frames, paintings and the knots of leads: entities that belong to a block and fall off with it.
use super::take_one;
use crate::blocks::{FACES, center, offset, usage};
use crate::components::ItemExt;
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::physics::{is_free, overlaps};
use crate::server::Server;
use crate::survival::Cause;
use crate::world::World;
use gourd_data::fast::HashMap;
use gourd_data::{Aabb, DEVICES, block_of, component, entity as e, flag, id_of, info, item, metadata as md, name_of, sound, tag};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{BlockPos, Dim};

/// Ticks between looks at whether the wall is still there.
const CHECK: u64 = 100;
/// Ticks between updates of maps in frames.
const MAPS: u64 = 10;
/// How far away players still get the map of a frame.
const VIEW: f64 = 160.0;
/// Distance between the middle of the block and that of a frame.
const DEPTH: f64 = 0.46875;
const THICKNESS: f64 = 0.0625;

/// Everything else, such as `Fixed` or `ItemDropChance`, is only read from `Body::nbt`.
#[derive(Clone, Debug)]
pub struct Hanging {
    pub at: BlockPos,
    /// Where it looks to; it hangs on the block behind.
    pub face: usize,
    /// What a frame shows, and how many eighths it is turned.
    pub item: ItemStack,
    pub rotation: u8,
    /// `painting_variant` id.
    pub variant: u16,
}

pub fn is_hanging(kind: u16) -> bool {
    is_frame(kind) || matches!(kind, e::PAINTING | e::LEASH_KNOT)
}
fn is_frame(kind: u16) -> bool {
    matches!(kind, e::ITEM_FRAME | e::GLOW_ITEM_FRAME)
}
/// Vanilla numbers horizontal directions from the south, clockwise.
fn turns(face: usize) -> i32 {
    [0, 0, 2, 0, 1, 3][face]
}
const HORIZONTAL: [usize; 4] = [3, 4, 2, 5];

impl Hanging {
    /// Reads vanilla data and puts the body where it belongs.
    pub fn load(b: &mut Body, n: &Nbt) -> Self {
        let at = match n.get("block_pos") {
            Some(Nbt::IntArray(v)) if v.len() == 3 => (v[0], v[1], v[2]),
            _ => b.block_pos(),
        };
        let face = if b.kind == e::PAINTING {
            HORIZONTAL[n.i64("facing").unwrap_or(0) as usize & 3]
        } else {
            n.i64("Facing").unwrap_or(0).rem_euclid(6) as usize
        };
        let h = Self {
            at,
            face,
            item: n.get("Item").map_or(ItemStack::EMPTY, ItemStack::from_nbt),
            rotation: n.i64("ItemRotation").unwrap_or(0) as u8 % 8,
            variant: n.str("variant").and_then(|v| id_of("painting_variant", v)).unwrap_or(0),
        };
        b.data = face as i32;
        b.meta.set_bit(md::ENTITY_DATA_SHARED_FLAGS_ID, 5, n.i64("Invisible").unwrap_or(0) != 0);
        if let Some(name) = n.get("CustomName") {
            b.meta.set(md::ENTITY_DATA_CUSTOM_NAME, |p| p.bool(true).nbt(name));
        }
        h.show(b);
        h
    }
    pub fn save(&self, kind: u16, n: &mut Nbt) {
        n.set("block_pos", vec![self.at.0, self.at.1, self.at.2]);
        if kind == e::PAINTING {
            n.set("facing", turns(self.face) as i8);
            n.set("variant", format!("minecraft:{}", name_of("painting_variant", self.variant)));
        } else {
            n.set("Facing", self.face as i8);
            n.set("ItemRotation", self.rotation as i8);
            n.remove("Item");
            if !self.item.is_empty() {
                n.set("Item", self.item.to_nbt());
            }
        }
    }
    /// Brings place, size and metadata of the body up to date.
    fn show(&self, b: &mut Body) {
        let area = self.area(b.kind, self.item.component(component::MAP_ID).is_some());
        b.pos = if b.kind == e::LEASH_KNOT { knot_place(self.at) } else { std::array::from_fn(|i| (area.min[i] + area.max[i]) / 2.0) };
        b.block = Some((self.at, area));
        if b.kind == e::LEASH_KNOT {
            return;
        }
        (b.yaw, b.pitch) = match self.face {
            0 => (0.0, 90.0),
            1 => (0.0, -90.0),
            f => (turns(f) as f32 * 90.0, 0.0),
        };
        b.meta.set(md::HANGING_ENTITY_DATA_DIRECTION, |p| p.varint(self.face as i32));
        if b.kind == e::PAINTING {
            // zero would be followed by a variant of its own
            b.meta.set(md::PAINTING_DATA_PAINTING_VARIANT_ID, |p| p.varint(self.variant as i32 + 1));
        } else {
            b.meta.set(md::ITEM_FRAME_DATA_ITEM, |p| p.item(&self.item));
            b.meta.set(md::ITEM_FRAME_DATA_ROTATION, |p| p.varint(self.rotation as i32));
        }
    }
    fn area(&self, kind: u16, map: bool) -> Aabb {
        let mut c = center(self.at);
        if kind == e::LEASH_KNOT {
            let (p, half) = (knot_place(self.at), 0.1875);
            return Aabb { min: [p[0] - half, p[1], p[2] - half], max: [p[0] + half, p[1] + 0.5, p[2] + half] };
        }
        let out = FACES[self.face];
        let out = [out.0 as f64, out.1 as f64, out.2 as f64];
        let mut size = [if map { 1.0 } else { 0.75 }; 3];
        if kind == e::PAINTING {
            let v = &DEVICES["painting_variant"][name_of("painting_variant", self.variant)];
            let (w, h) = (v["width"].as_f64().unwrap_or(1.0), v["height"].as_f64().unwrap_or(1.0));
            // even sizes can't be in the middle of their block
            let shift = |n: f64| if n % 2.0 == 0.0 { 0.5 } else { 0.0 };
            (c[0], c[1], c[2]) = (c[0] + out[2] * shift(w), c[1] + shift(h), c[2] - out[0] * shift(w));
            size = [w, h, w];
        }
        let half: Vec3 = std::array::from_fn(|i| if out[i] != 0.0 { THICKNESS } else { size[i] } / 2.0);
        Aabb { min: std::array::from_fn(|i| c[i] - out[i] * DEPTH - half[i]), max: std::array::from_fn(|i| c[i] - out[i] * DEPTH + half[i]) }
    }
    /// Is there something to hang on, and room for it? `id` is the entity itself, if it exists already.
    fn holds(&self, w: &World, kind: u16, id: EntityId) -> bool {
        if kind == e::LEASH_KNOT {
            return gourd_data::block_in_tag(w.get(self.at), "fences");
        }
        let area = self.area(kind, false);
        let diode = |p| matches!(block_of(w.get(p)).class, "RepeaterBlock" | "ComparatorBlock");
        let wall = |p| info(w.get(p)).is(flag::SOLID) || self.face > 1 && diode(p);
        let back = offset((0, 0, 0), self.face);
        let supported = if kind == e::PAINTING {
            let lo = [0, 1, 2].map(|i| (area.min[i] + 0.01).floor() as i32);
            let hi = [0, 1, 2].map(|i| (area.max[i] - 0.01).floor() as i32);
            (lo[0]..=hi[0]).all(|x| (lo[1]..=hi[1]).all(|y| (lo[2]..=hi[2]).all(|z| wall((x - back.0, y - back.1, z - back.2)))))
        } else {
            wall((self.at.0 - back.0, self.at.1 - back.1, self.at.2 - back.2))
        };
        supported && is_free(w, area) && {
            let clash = |o: EntityId| {
                w.entities.get(&o).filter(|o| !o.removed && o.body.id != id).is_some_and(|o| {
                    let Kind::Hanging(h) = &o.kind else { return false };
                    let same = h.face == self.face || kind == e::PAINTING && o.body.kind == kind;
                    o.body.kind != e::LEASH_KNOT && same && o.body.block.is_some_and(|b| overlaps(&b.1, &area))
                })
            };
            !w.devices.hanging.values().flatten().any(|o| clash(*o))
        }
    }
}
fn knot_place(at: BlockPos) -> Vec3 {
    [at.0 as f64 + 0.5, at.1 as f64 + 0.375, at.2 as f64 + 0.5]
}

/// By the block they are in. Those that are gone are sorted out by [`tick`].
pub type Index = HashMap<BlockPos, Vec<EntityId>>;

/// Adds one to the world from vanilla data.
fn add(s: &mut Server, kind: u16, dim: Dim, n: Nbt) -> EntityId {
    let mut b = Body::new(kind, dim, [0.0; 3]);
    let h = Hanging::load(&mut b, &n);
    b.nbt = n;
    s.spawn(b, Kind::Hanging(Box::new(h)))
}
/// One was loaded or placed.
pub fn appeared(s: &mut Server, dim: Dim, at: BlockPos, id: EntityId) {
    s.world_mut(dim).devices.hanging.entry(at).or_default().push(id);
}
fn get(w: &World, id: EntityId) -> Option<(&Body, &Hanging)> {
    let e = w.entities.get(&id).filter(|e| !e.removed)?;
    if let Kind::Hanging(h) = &e.kind { Some((&e.body, h)) } else { None }
}
fn change(s: &mut Server, dim: Dim, id: EntityId, f: impl FnOnce(&mut Hanging)) {
    if let Some(e) = s.world_mut(dim).entities.get_mut(&id)
        && let Kind::Hanging(h) = &mut e.kind
    {
        f(h);
        h.show(&mut e.body);
    }
}
fn fixed(b: &Body) -> bool {
    b.nbt.i64("Fixed").unwrap_or(0) != 0
}

/// Right click on a block with a frame, painting or lead.
pub fn place(s: &mut Server, id: EntityId, hand: i32, clicked: BlockPos, face: usize) -> bool {
    let Some(p) = s.players.get(&id).filter(|p| p.gamemode != crate::player::GameMode::Adventure) else { return false };
    let (dim, held) = (p.body.dim, usage::held(s, id, hand));
    let kind = match held.id {
        item::ITEM_FRAME => e::ITEM_FRAME,
        item::GLOW_ITEM_FRAME => e::GLOW_ITEM_FRAME,
        item::PAINTING if face > 1 => e::PAINTING,
        _ => return false,
    };
    let at = offset(clicked, face);
    // items can carry data for the entity, like invisible frames
    let mut n = held.data(component::ENTITY_DATA).unwrap_or(compound! {});
    let mut h = Hanging { at, face, item: ItemStack::EMPTY, rotation: 0, variant: 0 };
    if kind == e::PAINTING {
        let named = held.text(component::PAINTING_VARIANT).or(n.str("variant").map(str::to_owned)).and_then(|v| id_of("painting_variant", &v));
        h.variant = named.unwrap_or(u16::MAX);
        if named.is_none() {
            let size = |v: &u16| {
                let v = &DEVICES["painting_variant"][name_of("painting_variant", *v)];
                v["width"].as_i64().unwrap_or(1) * v["height"].as_i64().unwrap_or(1)
            };
            let mut fit: Vec<u16> = tag("painting_variant", "placeable").iter().copied().collect();
            fit.retain(|v| Hanging { variant: *v, ..h.clone() }.holds(s.world(dim), kind, 0));
            let largest = fit.iter().map(size).max().unwrap_or(0);
            fit.retain(|v| size(v) == largest);
            if fit.is_empty() {
                return false;
            }
            h.variant = fit[rand::random_range(0..fit.len())];
        }
    }
    if !h.holds(s.world(dim), kind, 0) {
        return false;
    }
    h.item = n.get("Item").map_or(ItemStack::EMPTY, ItemStack::from_nbt);
    h.rotation = n.i64("ItemRotation").unwrap_or(0) as u8 % 8;
    h.save(kind, &mut n);
    n.set("id", format!("minecraft:{}", name_of("entity_type", kind)));
    if let Some(name) = held.data(component::CUSTOM_NAME) {
        n.set("CustomName", name);
    }
    let new = add(s, kind, dim, n);
    let noise = match kind {
        e::PAINTING => sound::ENTITY_PAINTING_PLACE,
        e::GLOW_ITEM_FRAME => sound::ENTITY_GLOW_ITEM_FRAME_PLACE,
        _ => sound::ENTITY_ITEM_FRAME_PLACE,
    };
    play(s, new, noise);
    super::vibration::emit(s, dim, gourd_data::game_event::ENTITY_PLACE, center(at), Some(id));
    take_one(s, id, hand);
    true
}
fn play(s: &Server, id: EntityId, noise: u16) {
    if let Some(b) = s.body(id) {
        s.sound(b.dim, b.pos, noise, 6, 1.0, 1.0, None);
    }
}

/// Right click on a frame: put something in or turn it. False if `target` is no frame.
pub fn interact(s: &mut Server, player: EntityId, target: EntityId, hand: i32) -> bool {
    let Some(dim) = s.body(target).map(|b| b.dim) else { return false };
    let Some((b, h)) = get(s.world(dim), target).filter(|(b, _)| is_frame(b.kind)) else { return false };
    let (glow, empty, at) = (b.kind == e::GLOW_ITEM_FRAME, h.item.is_empty(), h.at);
    let held = usage::held(s, player, hand);
    if fixed(b) || empty && held.is_empty() {
        return true;
    }
    let noise = match (empty, glow) {
        (true, false) => sound::ENTITY_ITEM_FRAME_ADD_ITEM,
        (true, true) => sound::ENTITY_GLOW_ITEM_FRAME_ADD_ITEM,
        (false, false) => sound::ENTITY_ITEM_FRAME_ROTATE_ITEM,
        (false, true) => sound::ENTITY_GLOW_ITEM_FRAME_ROTATE_ITEM,
    };
    if empty {
        let one = take_one(s, player, hand);
        change(s, dim, target, |h| h.item = one);
    } else {
        change(s, dim, target, |h| h.rotation = (h.rotation + 1) % 8);
    }
    play(s, target, noise);
    super::vibration::emit(s, dim, gourd_data::game_event::BLOCK_CHANGE, center(at), Some(player));
    true
}

/// Damage of any kind. Frames lose what is in them first.
pub fn hurt(s: &mut Server, id: EntityId, cause: Cause) -> bool {
    let Some(dim) = s.body(id).map(|b| b.dim) else { return false };
    let Some((b, h)) = get(s.world(dim), id) else { return false };
    let creative = cause.attacker.and_then(|a| s.players.get(&a)).is_some_and(|p| p.creative());
    let by_mob = cause.attacker.is_some_and(|a| s.mob(a).is_some());
    if by_mob && !s.rules.mob_griefing || fixed(b) && !creative && !cause.is("bypasses_invulnerability") {
        return false;
    }
    if is_frame(b.kind) && !h.item.is_empty() && !cause.is("is_explosion") && !fixed(b) {
        let (noise, at) =
            (if b.kind == e::GLOW_ITEM_FRAME { sound::ENTITY_GLOW_ITEM_FRAME_REMOVE_ITEM } else { sound::ENTITY_ITEM_FRAME_REMOVE_ITEM }, h.at);
        drop_item(s, dim, id, creative);
        play(s, id, noise);
        super::vibration::emit(s, dim, gourd_data::game_event::BLOCK_CHANGE, center(at), cause.attacker);
    } else {
        fall_off(s, dim, id, creative, cause.attacker);
    }
    true
}
/// Takes the item out of a frame.
fn drop_item(s: &mut Server, dim: Dim, id: EntityId, creative: bool) {
    let Some((b, h)) = get(s.world(dim), id) else { return };
    let (item, chance) = (h.item.clone(), b.nbt.f64("ItemDropChance").unwrap_or(1.0));
    let (shown, at) = (item.clone(), h.at);
    if s.rules.entity_drops && !creative && rand::random::<f64>() < chance {
        drop_here(s, dim, id, item);
    }
    crate::maps::out_of_frame(s, id, at, &shown);
    change(s, dim, id, |h| h.item = ItemStack::EMPTY);
}
fn drop_here(s: &mut Server, dim: Dim, id: EntityId, item: ItemStack) {
    let Some((b, h)) = get(s.world(dim), id) else { return };
    let (out, mut at) = (FACES[h.face], b.pos);
    (at[0], at[1], at[2]) = (at[0] + out.0 as f64 * 0.15, at[1] - if h.face == 0 { 0.25 } else { 0.0 }, at[2] + out.2 as f64 * 0.15);
    let r = || rand::random_range(-0.1..0.1);
    s.drop_item(dim, at, [r(), 0.2, r()], item, 10);
}
/// The whole thing comes down.
fn fall_off(s: &mut Server, dim: Dim, id: EntityId, creative: bool, by: Option<EntityId>) {
    let Some((b, h)) = get(s.world(dim), id) else { return };
    let (at, name) = (h.at, b.nbt.get("CustomName").cloned());
    let (noise, drop) = match b.kind {
        e::PAINTING => (sound::ENTITY_PAINTING_BREAK, item::PAINTING),
        e::GLOW_ITEM_FRAME => (sound::ENTITY_GLOW_ITEM_FRAME_BREAK, item::GLOW_ITEM_FRAME),
        e::ITEM_FRAME => (sound::ENTITY_ITEM_FRAME_BREAK, item::ITEM_FRAME),
        _ => (sound::ITEM_LEAD_UNTIED, 0),
    };
    play(s, id, noise);
    if !fixed(b) && drop != 0 {
        if s.rules.entity_drops && !creative {
            let mut i = ItemStack::new(drop, 1);
            if let Some(name) = name {
                i.set_data(component::CUSTOM_NAME, name);
            }
            drop_here(s, dim, id, i);
        }
        drop_item(s, dim, id, creative);
    }
    super::vibration::emit(s, dim, gourd_data::game_event::BLOCK_CHANGE, center(at), by);
    if let Some(e) = s.world_mut(dim).entities.get_mut(&id) {
        e.removed = true;
    }
}

/// Now and then looks whether everything still has its wall.
pub fn tick(s: &mut Server, dim: Dim) {
    let now = s.tick;
    let w = s.world_mut(dim);
    let entities = &w.entities;
    let (mut due, mut maps) = (vec![], vec![]);
    w.devices.hanging.retain(|_, list| {
        list.retain(|id| entities.get(id).is_some_and(|e| !e.removed));
        due.extend(list.iter().copied().filter(|id| (now + *id as u64).is_multiple_of(CHECK)));
        maps.extend(list.iter().copied().filter(|id| (now + *id as u64).is_multiple_of(MAPS)));
        !list.is_empty()
    });
    for id in maps {
        let Some((b, h)) = get(s.world(dim), id).filter(|(_, h)| h.item.component(component::MAP_ID).is_some()) else { continue };
        let near = |p: &&crate::player::Player| p.body.dim == dim && crate::entity::distance(p.body.pos, b.pos) < VIEW;
        let viewers: Vec<EntityId> = s.players.values().filter(near).map(|p| p.body.id).collect();
        let (at, facing, item) = (h.at, if h.face > 1 { turns(h.face) } else { -1 }, h.item.clone());
        crate::maps::in_frame(s, id, at, facing, &item, &viewers);
    }
    for id in due {
        let Some((b, h)) = get(s.world(dim), id) else { continue };
        if !fixed(b) && !h.holds(s.world(dim), b.kind, id) {
            fall_off(s, dim, id, false, None);
        }
    }
}

/// What a comparator facing `face` reads from the only frame that hangs in this block, on the side it looks from.
pub fn output(w: &World, p: BlockPos, face: usize) -> Option<u8> {
    let mut found = w.devices.hanging.get(&p)?.iter().filter_map(|id| get(w, *id)).filter(|(b, h)| is_frame(b.kind) && h.face == face);
    let (_, h) = found.next()?;
    found.next().is_none().then_some(if h.item.is_empty() { 0 } else { h.rotation + 1 })
}
/// What the middle mouse button gives.
pub fn picked(kind: u16, h: &Hanging) -> ItemStack {
    match kind {
        _ if !h.item.is_empty() => h.item.clone(),
        e::LEASH_KNOT => ItemStack::new(item::LEAD, 1),
        _ => id_of("item", name_of("entity_type", kind)).map_or(ItemStack::EMPTY, |i| ItemStack::new(i, 1)),
    }
}

/// The knot on a fence, tied if there is none yet.
pub fn knot(s: &mut Server, dim: Dim, at: BlockPos) -> EntityId {
    let w = s.world(dim);
    let known = w.devices.hanging.get(&at).into_iter().flatten().copied().find(|id| get(w, *id).is_some_and(|(b, _)| b.kind == e::LEASH_KNOT));
    known.unwrap_or_else(|| add(s, e::LEASH_KNOT, dim, compound! { "block_pos" => vec![at.0, at.1, at.2] }))
}

/// Things explosions and arrows can hit although they don't live.
pub fn breakable(k: &Kind) -> bool {
    matches!(k, Kind::Hanging(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paintings_cover_their_wall() {
        let variant = id_of("painting_variant", "pool").unwrap(); // 2 x 1
        let mut h = Hanging { at: (0, 0, 0), face: 3, item: ItemStack::EMPTY, rotation: 0, variant };
        assert_eq!((h.area(e::PAINTING, false).min[0], h.area(e::PAINTING, false).max[0]), (0.0, 2.0));
        h.face = 2;
        assert_eq!((h.area(e::PAINTING, false).min[0], h.area(e::PAINTING, false).max[0]), (-1.0, 1.0));
        h.face = 5;
        assert_eq!((h.area(e::PAINTING, false).min[2], h.area(e::PAINTING, false).max[2]), (-1.0, 1.0));
    }
    #[test]
    fn saved_like_vanilla() {
        let n = compound! { "facing" => 2i8, "variant" => "minecraft:kebab", "block_pos" => vec![1, 2, 3] };
        let mut b = Body::new(e::PAINTING, Dim::Overworld, [0.0; 3]);
        let h = Hanging::load(&mut b, &n);
        assert_eq!((h.at, h.face), ((1, 2, 3), 2));
        let mut out = compound! {};
        h.save(e::PAINTING, &mut out);
        assert!(["facing", "variant", "block_pos"].iter().all(|k| out.get(k) == n.get(k)));
        assert!(gourd_data::in_tag("painting_variant", "placeable", h.variant));
    }
}
