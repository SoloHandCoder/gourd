//! Maps: their pictures and markers, who sees them, and where they are kept.
//!
//! Item frames belong to `in_frame` and `out_of_frame`; everything else happens on its own for maps players carry.
mod draw;

use crate::components::ItemExt;
use crate::entity::EntityId;
use crate::level::{read_data, write_data};
use crate::server::Server;
use draw::SIZE;
use gourd_data::fast::HashMap;
use gourd_data::packet::play_s2c;
use gourd_data::{component, id_of, in_tag, item, name_of, sound};
use gourd_protocol::{ItemStack, Nbt, Packet, compound};
use gourd_world::{BlockPos, Dim, Storage};
use std::time::{Duration, Instant};

/// Time for drawing per tick. What does not fit is drawn by one of the next ticks.
const BUDGET: Duration = Duration::from_millis(2);
const MAX_SCALE: u8 = 4;
/// Markers stay this far from the middle, in pixels.
const EDGE: f64 = 63.0;
/// As many banners, frames and players fit on one map.
const MAX_MARKS: usize = 256;
/// Values of `map_post_processing`: what becomes of a map once it is taken.
const LOCK: i32 = 0;
const SCALE: i32 = 1;
/// Where goods that are to become explorer maps keep how, until `explore` gets to see them.
const PLAN: &str = "gourd:exploration_map";

/// All maps in use, by id.
#[derive(Debug, Default)]
pub struct Maps {
    /// `None` for ids without a map.
    list: HashMap<i32, Option<Map>>,
    /// The highest id given out, once it is looked up.
    last: Option<i32>,
    /// Where explorer maps lead to that must not lead to the same place twice: dimension, x, z.
    targets: Option<Vec<[i32; 3]>>,
}
/// Our own file, vanilla counts references to structures in their chunks.
const TARGETS: &str = "maps/gourd_targets";

#[derive(Clone, Debug)]
pub struct Map {
    dim: Dim,
    /// The middle.
    x: i32,
    z: i32,
    /// Each pixel is `1 << scale` blocks wide.
    scale: u8,
    /// Shows who carries it.
    tracking: bool,
    /// Shows markers far outside of it.
    unlimited: bool,
    locked: bool,
    colors: Vec<u8>,
    banners: Vec<Banner>,
    frames: Vec<Frame>,
    marks: Vec<(String, Mark)>,
    viewers: HashMap<EntityId, Viewer>,
    unsaved: bool,
}
#[derive(Clone, Debug, PartialEq)]
struct Banner {
    pos: BlockPos,
    color: String,
    name: Option<Nbt>,
}
#[derive(Clone, Debug, PartialEq)]
struct Frame {
    pos: BlockPos,
    rotation: i32,
    entity: EntityId,
}
#[derive(Clone, Debug, PartialEq)]
struct Mark {
    /// `map_decoration_type` id.
    kind: u16,
    x: i8,
    y: i8,
    rotation: i8,
    name: Option<Nbt>,
}
/// What a client knows about a map.
#[derive(Clone, Debug)]
struct Viewer {
    /// Corners of the changed rectangle.
    changed: Option<[u8; 4]>,
    marks_changed: bool,
    /// Counts the ticks changed markers wait, they are sent every fifth.
    wait: u32,
    /// Picks the columns to draw next.
    step: i32,
    /// The column to go on with where time ran out.
    rest: Option<i32>,
    /// Forgotten after this tick.
    until: u64,
    carries: bool,
}
impl Viewer {
    fn new() -> Self {
        Self { changed: Some([0, 0, 127, 127]), marks_changed: true, wait: 0, step: 0, rest: None, until: 0, carries: false }
    }
}

fn kind(name: &str) -> u16 {
    id_of("map_decoration_type", name).unwrap_or(0)
}
fn map_id(i: &ItemStack) -> Option<i32> {
    i.varint_component(component::MAP_ID)
}

impl Map {
    /// The blank map of this scale around a place. Maps form a grid.
    pub fn around(dim: Dim, (x, z): (i32, i32), scale: u8, tracking: bool, unlimited: bool) -> Self {
        let scale = scale.min(MAX_SCALE);
        let size = SIZE << scale;
        let middle = |v: i32| v.saturating_add(64).div_euclid(size) * size + size / 2 - 64;
        Self {
            dim,
            x: middle(x),
            z: middle(z),
            scale,
            tracking,
            unlimited,
            locked: false,
            colors: vec![0; (SIZE * SIZE) as usize],
            banners: vec![],
            frames: vec![],
            marks: vec![],
            viewers: HashMap::default(),
            unsaved: true,
        }
    }
    fn zoomed_out(&self) -> Self {
        Self::around(self.dim, (self.x, self.z), self.scale + 1, self.tracking, self.unlimited)
    }
    fn locked(&self) -> Self {
        Self { locked: true, frames: vec![], viewers: HashMap::default(), unsaved: true, ..self.clone() }
    }

    fn to_nbt(&self) -> Nbt {
        let pos = |(x, y, z): BlockPos| vec![x, y, z];
        let banner = |b: &Banner| {
            let mut n = compound! { "pos" => pos(b.pos), "color" => b.color.as_str() };
            if let Some(name) = &b.name {
                n.set("name", name.clone());
            }
            n
        };
        let frame = |f: &Frame| compound! { "pos" => pos(f.pos), "rotation" => f.rotation, "entity_id" => f.entity as i32 };
        compound! {
            "dimension" => format!("minecraft:{}", self.dim.name()),
            "xCenter" => self.x,
            "zCenter" => self.z,
            "scale" => self.scale as i8,
            "colors" => Nbt::ByteArray(self.colors.clone()),
            "trackingPosition" => self.tracking,
            "unlimitedTracking" => self.unlimited,
            "locked" => self.locked,
            "banners" => self.banners.iter().map(banner).collect::<Vec<_>>(),
            "frames" => self.frames.iter().map(frame).collect::<Vec<_>>(),
        }
    }
    fn from_nbt(n: &Nbt) -> Option<Self> {
        let int = |k: &str| n.i64(k).map(|v| v as i32);
        let flag = |k: &str, or: bool| n.i64(k).map_or(or, |v| v != 0);
        let pos = |n: &Nbt| match n.get("pos") {
            Some(Nbt::IntArray(p)) if p.len() == 3 => Some((p[0], p[1], p[2])),
            _ => None,
        };
        let scale = int("scale")?.clamp(0, MAX_SCALE as i32) as u8;
        let mut m = Self {
            x: int("xCenter")?,
            z: int("zCenter")?,
            locked: flag("locked", false),
            unsaved: false,
            ..Self::around(Dim::from_name(n.str("dimension")?)?, (0, 0), scale, flag("trackingPosition", true), flag("unlimitedTracking", false))
        };
        if let Some(Nbt::ByteArray(c)) = n.get("colors")
            && c.len() == m.colors.len()
        {
            m.colors = c.clone();
        }
        for b in n.get("banners").map_or(&[][..], Nbt::as_list) {
            let color = b.str("color").unwrap_or("white").to_owned();
            m.banners.extend(pos(b).map(|pos| Banner { pos, color, name: b.get("name").cloned() }));
        }
        for f in n.get("frames").map_or(&[][..], Nbt::as_list) {
            let (rotation, entity) = (f.i64("rotation").unwrap_or(0) as i32, f.i64("entity_id").unwrap_or(0) as EntityId);
            m.frames.extend(pos(f).map(|pos| Frame { pos, rotation, entity }));
        }
        for b in m.banners.clone() {
            m.mark_banner(&b);
        }
        for f in m.frames.clone() {
            m.mark_frame(&f, 0);
        }
        Some(m)
    }

    /// The picture position of a place, in pixels from the middle.
    fn offset(&self, x: f64, z: f64) -> (f64, f64) {
        let s = (1 << self.scale) as f64;
        ((x - self.x as f64) / s, (z - self.z as f64) / s)
    }
    /// Puts a marker on the map, moves it, or takes it away if it is too far outside.
    fn mark(&mut self, key: &str, name: &str, (x, z): (f64, f64), yaw: f64, text: Option<Nbt>, time: u64) {
        let (dx, dy) = self.offset(x, z);
        let inside = dx.abs() <= EDGE && dy.abs() <= EDGE;
        let name = match name {
            "player" if inside => "player",
            "player" if dx.abs() < 320.0 && dy.abs() < 320.0 => "player_off_map",
            "player" if self.unlimited => "player_off_limits",
            n if n != "player" && (inside || self.unlimited) => n,
            _ => return self.unmark(key),
        };
        let clamp = |d: f64| match d {
            d if d <= -EDGE => -128,
            d if d >= EDGE => 127,
            d => (d * 2.0 + 0.5) as i8,
        };
        let rotation = if self.dim == Dim::Nether {
            // nothing to go by down there: needles spin
            let t = (time / 10) as i32;
            (t.wrapping_mul(t).wrapping_mul(34187121).wrapping_add(t.wrapping_mul(121)) >> 15 & 15) as i8
        } else {
            (((yaw + 8f64.copysign(yaw)) * 16.0 / 360.0) as i32 & 15) as i8
        };
        let new = Mark { kind: kind(name), x: clamp(dx), y: clamp(dy), rotation, name: text };
        match self.marks.iter_mut().find(|m| m.0 == key) {
            Some(m) if m.1 == new => return,
            Some(m) => m.1 = new,
            None => self.marks.push((key.to_owned(), new)),
        }
        self.marks_changed();
    }
    fn unmark(&mut self, key: &str) {
        let n = self.marks.len();
        self.marks.retain(|m| m.0 != key);
        if self.marks.len() != n {
            self.marks_changed();
        }
    }
    fn marks_changed(&mut self) {
        self.viewers.values_mut().for_each(|v| v.marks_changed = true);
    }
    fn mark_banner(&mut self, b: &Banner) {
        let at = (b.pos.0 as f64 + 0.5, b.pos.2 as f64 + 0.5);
        self.mark(&b.key(), &format!("banner_{}", b.color), at, 180.0, b.name.clone(), 0);
    }
    fn mark_frame(&mut self, f: &Frame, time: u64) {
        self.mark(&format!("frame-{}", f.entity), "frame", (f.pos.0 as f64, f.pos.2 as f64), f.rotation as f64, None, time);
    }
    /// Markers that come with the item, such as the target of an explorer map.
    fn mark_targets(&mut self, item: &ItemStack, time: u64) {
        let Some(Nbt::Compound(list)) = item.component(component::MAP_DECORATIONS).and_then(|_| item.data(component::MAP_DECORATIONS)) else {
            return;
        };
        for (key, d) in list {
            if self.marks.iter().all(|m| m.0 != key) {
                let n = |k| d.f64(k).unwrap_or(0.0);
                let name = gourd_data::strip_ns(d.str("type").unwrap_or("target_point"));
                self.mark(&key, name, (n("x"), n("z")), n("rotation"), None, time);
            }
        }
    }
    /// Adds the banner, or takes it away if it is on the map already.
    fn toggle_banner(&mut self, b: Banner) -> bool {
        let (dx, dy) = self.offset(b.pos.0 as f64 + 0.5, b.pos.2 as f64 + 0.5);
        if dx.abs() > EDGE || dy.abs() > EDGE {
            return false;
        }
        if self.banners.contains(&b) {
            self.unmark(&b.key());
            self.banners.retain(|o| *o != b);
        } else if self.marks.len() > MAX_MARKS {
            return false;
        } else {
            self.mark_banner(&b);
            self.banners.retain(|o| o.pos != b.pos);
            self.banners.push(b);
        }
        self.unsaved = true;
        true
    }

    fn set(&mut self, x: i32, y: i32, color: u8) -> bool {
        let i = (y * SIZE + x) as usize;
        if self.colors[i] == color {
            return false;
        }
        self.colors[i] = color;
        self.unsaved = true;
        let (x, y) = (x as u8, y as u8);
        for v in self.viewers.values_mut() {
            let [x0, y0, x1, y1] = v.changed.unwrap_or([x, y, x, y]);
            v.changed = Some([x0.min(x), y0.min(y), x1.max(x), y1.max(y)]);
        }
        true
    }
    /// Draws some of the land around a player: every sixteenth column, and further to the east as long as something changes.
    /// Returns the column to go on with if there was no time for all.
    fn draw(&mut self, w: &crate::world::World, x: f64, z: f64, step: i32, rest: Option<i32>, until: Instant) -> Option<i32> {
        let s = 1 << self.scale;
        let middle = |v: f64, m: i32| (v - m as f64).floor() as i32 / s + 64;
        let (px, py) = (middle(x, self.x), middle(z, self.z));
        let radius = 128 / s / if self.dim == Dim::Nether { 2 } else { 1 };
        let mut changed = rest.is_some();
        let first = (px - radius + 1).max(0);
        for x in rest.unwrap_or(first).max(first)..(px + radius).min(SIZE) {
            if x & 15 != step & 15 && !changed {
                continue;
            }
            changed = false;
            let mut before = 0.0;
            for y in (py - radius - 1).max(-1)..(py + radius).min(SIZE) {
                let at = ((self.x / s + x - 64) * s, (self.z / s + y - 64) * s);
                let Some(land) = draw::look(w, at, s) else { continue };
                let distance = (x - px).pow(2) + (y - py).pow(2);
                let border = distance > (radius - 2).pow(2);
                if y >= 0 && distance < radius * radius && (!border || (x + y) & 1 != 0) {
                    changed |= self.set(x, y, land.shade((x, y), before, s));
                }
                before = land.height;
            }
            if Instant::now() > until {
                return Some(x + 1);
            }
        }
        None
    }
    /// Forgets banners that are gone from the loaded world.
    fn check_banners(&mut self, w: &crate::world::World) {
        let gone: Vec<Banner> = self.banners.iter().filter(|b| w.loaded(b.pos) && banner_at(w, b.pos).as_ref() != Some(b)).cloned().collect();
        for b in gone {
            self.toggle_banner(b);
        }
    }
    /// The news for one viewer.
    fn packet(&mut self, id: i32, viewer: EntityId) -> Option<Packet> {
        let v = self.viewers.get_mut(&viewer)?;
        let marks = v.marks_changed && {
            v.wait += 1;
            v.wait % 5 == 1
        };
        v.marks_changed &= !marks;
        let area = v.changed.take();
        if !marks && area.is_none() {
            return None;
        }
        let p = Packet::new(play_s2c::MAP_ITEM_DATA).varint(id).u8(self.scale).bool(self.locked);
        let p = p.option(marks.then_some(&self.marks), |p, marks| {
            p.list(marks.iter(), |p, (_, m)| {
                p.varint(m.kind as i32).u8(m.x as u8).u8(m.y as u8).u8(m.rotation as u8).option(m.name.as_ref(), |p, n| p.nbt(n))
            })
        });
        let Some([x0, y0, x1, y1]) = area else { return Some(p.u8(0)) };
        let row = |y: u8| {
            let start = y as usize * SIZE as usize;
            &self.colors[start + x0 as usize..=start + x1 as usize]
        };
        let pixels: Vec<u8> = (y0..=y1).flat_map(row).copied().collect();
        Some(p.u8(x1 - x0 + 1).u8(y1 - y0 + 1).u8(x0).u8(y0).byte_array(&pixels))
    }
}
impl Banner {
    fn key(&self) -> String {
        let (x, y, z) = self.pos;
        format!("banner-{x},{y},{z}")
    }
}
fn banner_at(w: &crate::world::World, pos: BlockPos) -> Option<Banner> {
    let color = draw::banner_color(w.get(pos))?.to_owned();
    let name = w.chunk_at(pos)?.block_entities.get(&pos).and_then(|b| b.nbt.get("CustomName")).cloned();
    Some(Banner { pos, color, name })
}

impl Maps {
    /// The pixels of a map that is in use, by row: colours of the map palette times four, plus the brightness.
    pub fn picture(&self, id: i32) -> Option<&[u8]> {
        self.list.get(&id)?.as_ref().map(|m| &m.colors[..])
    }
    /// The map with this id, from disk if need be.
    fn get(&mut self, storage: &dyn Storage, id: i32) -> Option<&mut Map> {
        let load = || match read_data(storage, &format!("maps/{id}")) {
            Ok(n) => n.and_then(|n| Map::from_nbt(&n)),
            Err(e) => {
                tracing::warn!("cannot read map {id}: {e:#}");
                None
            }
        };
        self.list.entry(id).or_insert_with(load).as_mut()
    }
    fn add(&mut self, storage: &dyn Storage, map: Map) -> i32 {
        let load = || read_data(storage, "maps/last_id").ok().flatten().and_then(|n| n.i64("map")).unwrap_or(-1) as i32;
        let taken = |id: &i32| !matches!(read_data(storage, &format!("maps/{id}")), Ok(None));
        // the counter may be damaged or gone, and nobody's map is to be painted over
        let first = |last: i32| (last + 1..).find(|id| !taken(id)).unwrap_or(0);
        let id = first(self.last.unwrap_or_else(load));
        self.last = Some(id);
        // at once: after a crash, items must not point to the wrong map, or none
        let saved =
            write_data(storage, "maps/last_id", compound! { "map" => id }).and_then(|()| write_data(storage, &format!("maps/{id}"), map.to_nbt()));
        if let Err(e) = saved {
            tracing::error!("cannot save map {id}: {e:#}");
        }
        self.list.insert(id, Some(map));
        id
    }
}
fn get(s: &mut Server, id: i32) -> Option<&mut Map> {
    s.maps.get(&*s.storage, id)
}
fn add(s: &mut Server, map: Map) -> i32 {
    s.maps.add(&*s.storage, map)
}

/// Writes changed maps, and drops those nobody looks at from memory.
pub fn save(s: &mut Server) {
    for (id, map) in &mut s.maps.list {
        let Some(m) = map.as_mut().filter(|m| m.unsaved) else { continue };
        match write_data(&*s.storage, &format!("maps/{id}"), m.to_nbt()) {
            Ok(()) => m.unsaved = false,
            Err(e) => tracing::error!("cannot save map {id}: {e:#}"),
        }
    }
    s.maps.list.retain(|_, m| m.as_ref().is_some_and(|m| m.unsaved || !m.viewers.is_empty()));
}

/// Draws the maps in hands, moves the markers of players and sends what changed.
pub fn tick(s: &mut Server) {
    let (now, time) = (s.tick, s.game_time);
    let mut held = vec![];
    let mut carried: Vec<(EntityId, i32, ItemStack)> = vec![];
    for (id, p) in &s.players {
        for (i, item) in p.inventory.slots.iter().enumerate() {
            let Some(map) = map_id(item) else { continue };
            if (0..2).any(|h| p.inventory.hand_slot(h) == i) && !held.contains(&(*id, map)) {
                held.push((*id, map));
            }
            if !carried.iter().any(|c| c.0 == *id && c.1 == map) {
                carried.push((*id, map, item.clone()));
            }
        }
    }
    for (id, map, item) in &carried {
        let Some(p) = s.players.get(id) else { continue };
        let b = &p.body;
        let hidden = b.equipment[2..].iter().any(|i| in_tag("item", "map_invisibility_equipment", i.id));
        let Some(m) = s.maps.get(&*s.storage, *map) else { continue };
        let v = m.viewers.entry(*id).or_insert_with(Viewer::new);
        (v.until, v.carries) = (now, true);
        if m.tracking && b.dim == m.dim && !hidden {
            m.mark(&p.profile.name, "player", (b.pos[0], b.pos[2]), b.yaw as f64, None, time);
        } else {
            m.unmark(&p.profile.name);
        }
        m.mark_targets(item, time);
    }
    // everybody gets a turn when time runs out
    held.sort();
    if !held.is_empty() {
        let n = now as usize % held.len();
        held.rotate_left(n);
    }
    let until = Instant::now() + BUDGET;
    for (i, (id, map)) in held.into_iter().enumerate() {
        if i > 0 && Instant::now() > until {
            break;
        }
        let Some(b) = s.players.get(&id).map(|p| &p.body) else { continue };
        let Some(m) = s.maps.get(&*s.storage, map).filter(|m| !m.locked && m.dim == b.dim) else { continue };
        let Some(v) = m.viewers.get_mut(&id) else { continue };
        v.step += v.rest.is_none() as i32;
        let (step, rest) = (v.step, v.rest);
        let w = &s.worlds[b.dim as usize];
        let rest = m.draw(w, b.pos[0], b.pos[2], step, rest, until);
        if let Some(v) = m.viewers.get_mut(&id) {
            v.rest = rest;
        }
        if step % 16 == 0 {
            m.check_banners(w);
        }
    }
    for (id, map) in &mut s.maps.list {
        let (Some(m), map_no) = (map, *id) else { continue };
        // who put the map into a frame may still look at it
        let ended = |(id, v): (&EntityId, &Viewer)| v.until < now || v.carries && !carried.iter().any(|c| c.0 == *id && c.1 == map_no);
        let old: Vec<EntityId> = m.viewers.iter().filter(|(i, v)| ended((i, v))).map(|v| *v.0).collect();
        for viewer in old {
            let carries = m.viewers.get_mut(&viewer).is_some_and(|v| std::mem::take(&mut v.carries));
            if m.viewers.get(&viewer).is_some_and(|v| v.until < now) {
                m.viewers.remove(&viewer);
            }
            if carries {
                match s.players.get(&viewer) {
                    Some(p) => m.unmark(&p.profile.name),
                    None => forget_players(m, &s.players),
                }
            }
        }
        let viewers: Vec<EntityId> = m.viewers.keys().copied().collect();
        for viewer in viewers {
            if let (Some(p), Some(packet)) = (s.players.get(&viewer), m.packet(*id, viewer)) {
                p.send(packet);
            }
        }
    }
}
/// Takes the markers of players away who left.
fn forget_players(m: &mut Map, players: &HashMap<EntityId, crate::player::Player>) {
    let kinds = ["player", "player_off_map", "player_off_limits"].map(kind);
    let gone = |(key, mark): &(String, Mark)| kinds.contains(&mark.kind) && !players.values().any(|p| p.profile.name == *key);
    let gone: Vec<String> = m.marks.iter().filter(|m| gone(m)).map(|m| m.0.clone()).collect();
    gone.iter().for_each(|k| m.unmark(k));
}

/// Shows the map in an item frame to these players and marks the frame on it. Call it at least every ten ticks.
/// `facing` is 0-3 for south, west, north and east; frames on floors and ceilings have -1.
pub fn in_frame(s: &mut Server, frame: EntityId, pos: BlockPos, facing: i32, item: &ItemStack, viewers: &[EntityId]) {
    let (now, time) = (s.tick, s.game_time);
    let Some(m) = map_id(item).and_then(|id| get(s, id)) else { return };
    if m.tracking {
        let new = Frame { pos, rotation: facing * 90, entity: frame };
        // entity ids change when the world is loaded again
        if let Some(old) = m.frames.iter().find(|f| f.pos == pos && f.entity != frame).cloned() {
            m.unmark(&format!("frame-{}", old.entity));
        }
        m.mark_frame(&new, time);
        if !m.frames.contains(&new) {
            m.frames.retain(|f| f.pos != pos);
            m.frames.push(new);
            m.unsaved = true;
        }
    }
    m.mark_targets(item, time);
    for id in viewers {
        let v = m.viewers.entry(*id).or_insert_with(Viewer::new);
        v.until = v.until.max(now + 12);
    }
}
/// A map was taken out of a frame, or the frame broke.
pub fn out_of_frame(s: &mut Server, frame: EntityId, pos: BlockPos, item: &ItemStack) {
    let Some(m) = map_id(item).and_then(|id| get(s, id)) else { return };
    m.unmark(&format!("frame-{frame}"));
    m.frames.retain(|f| f.pos != pos);
    m.unsaved = true;
}

/// A map used on a banner marks it, or removes the marker.
pub fn use_on(s: &mut Server, id: EntityId, hand: i32, pos: BlockPos) -> bool {
    let Some(p) = s.players.get(&id) else { return false };
    let Some(map) = map_id(&p.inventory.slots[p.inventory.hand_slot(hand)]) else { return false };
    let dim = p.body.dim;
    let Some(banner) = banner_at(s.world(dim), pos) else { return false };
    if let Some(m) = get(s, map).filter(|m| m.dim == dim) {
        m.toggle_banner(banner);
    }
    true
}
/// Starts a new map of the land around.
pub fn use_empty(s: &mut Server, id: EntityId, hand: i32) -> bool {
    let Some(p) = s.players.get_mut(&id) else { return false };
    let slot = p.inventory.hand_slot(hand);
    if p.inventory.slots[slot].id != item::MAP {
        return false;
    }
    let creative = p.creative();
    let mut left = p.inventory.slots[slot].clone();
    if !creative {
        left.count -= 1;
    }
    let (dim, pos) = (p.body.dim, p.body.block_pos());
    let new = add(s, Map::around(dim, (pos.0, pos.2), 0, true, false));
    let mut map = ItemStack::new(item::FILLED_MAP, 1);
    map.set_component(component::MAP_ID, Packet::raw().varint(new));
    if left.is_empty() {
        s.set_slot(id, slot, map);
    } else {
        s.set_slot(id, slot, left);
        s.give(id, map);
    }
    s.sound(dim, crate::blocks::center(pos), sound::UI_CARTOGRAPHY_TABLE_TAKE_RESULT, 7, 1.0, 1.0, None);
    true
}

/// The maps a player has at hand: id, scale, locked. Workstations need to know.
pub fn known(s: &mut Server, id: EntityId) -> Vec<(i32, u8, bool)> {
    let Some(p) = s.players.get(&id) else { return vec![] };
    let menu = p.menu.iter().flat_map(|m| m.loose());
    let mut ids: Vec<i32> = p.inventory.slots.iter().chain([&p.inventory.cursor]).chain(menu).filter_map(map_id).collect();
    ids.sort();
    ids.dedup();
    ids.into_iter().filter_map(|id| get(s, id).map(|m| (id, m.scale, m.locked))).collect()
}
fn state_of(map: &ItemStack, known: &[(i32, u8, bool)]) -> Option<(u8, bool)> {
    let id = map_id(map)?;
    known.iter().find(|m| m.0 == id).map(|m| (m.1, m.2))
}
pub fn can_zoom_out(map: &ItemStack, known: &[(i32, u8, bool)]) -> bool {
    state_of(map, known).is_some_and(|m| m.0 < MAX_SCALE)
}
/// False for maps that are to be zoomed out further than possible.
pub fn craftable(s: &mut Server, made: &ItemStack) -> bool {
    made.component(component::MAP_POST_PROCESSING).is_none() || map_id(made).and_then(|id| get(s, id)).is_some_and(|m| m.scale < MAX_SCALE)
}
/// The map that will be zoomed out once somebody takes it.
pub fn zoomed_out(map: &ItemStack) -> Option<ItemStack> {
    map_id(map)?;
    let mut out = ItemStack { count: 1, ..map.clone() };
    out.set_component(component::MAP_POST_PROCESSING, Packet::raw().varint(SCALE));
    Some(out)
}
/// What a cartography table makes.
pub fn work(map: &ItemStack, with: &ItemStack, known: &[(i32, u8, bool)]) -> ItemStack {
    let Some((scale, locked)) = state_of(map, known) else { return ItemStack::EMPTY };
    match with.id {
        item::PAPER if !locked && scale < MAX_SCALE && in_tag("item", "extendable_maps", map.id) => zoomed_out(map).unwrap_or(ItemStack::EMPTY),
        item::GLASS_PANE if !locked => {
            let mut out = ItemStack { count: 1, ..map.clone() };
            out.set_component(component::MAP_POST_PROCESSING, Packet::raw().varint(LOCK));
            out
        }
        item::MAP => ItemStack { count: 2, ..map.clone() },
        _ => ItemStack::EMPTY,
    }
}
/// Gives a map that was zoomed out or locked its own picture.
pub fn finished(s: &mut Server, mut item: ItemStack) -> ItemStack {
    let Some(work) = item.varint_component(component::MAP_POST_PROCESSING) else { return item };
    item.clear_component(component::MAP_POST_PROCESSING);
    if let Some(m) = map_id(&item).and_then(|id| get(s, id)) {
        let new = if work == SCALE { m.zoomed_out() } else { m.locked() };
        let id = add(s, new);
        item.set_component(component::MAP_ID, Packet::raw().varint(id));
    }
    item
}
/// Does that for everything a player took.
pub fn finish(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let waits = |i: &ItemStack| i.component(component::MAP_POST_PROCESSING).is_some();
    // slot 0 only shows what could be made
    let slots: Vec<usize> = (1..p.inventory.slots.len()).filter(|i| waits(&p.inventory.slots[*i])).collect();
    if waits(&p.inventory.cursor) {
        let new = finished(s, s.players[&id].inventory.cursor.clone());
        s.players.get_mut(&id).unwrap().inventory.cursor = new;
    }
    for i in slots {
        let new = finished(s, s.players[&id].inventory.slots[i].clone());
        s.players.get_mut(&id).unwrap().inventory.slots[i] = new;
    }
}

/// Notes on an item that it is to become an explorer map, as told by an `exploration_map` loot function.
pub fn mark_explorer(item: &mut ItemStack, how: &serde_json::Value) {
    item.set_data(component::CUSTOM_DATA, Nbt::Compound(vec![(PLAN.to_owned(), Nbt::from_json(how))]));
    // loot tables throw away what has no number after this
    item.set_component(component::MAP_ID, Packet::raw().varint(0));
}
/// Draws the explorer maps among fresh loot. Those that lead nowhere vanish.
pub fn explore(s: &mut Server, dim: Dim, from: BlockPos, loot: &mut Vec<ItemStack>) {
    loot.retain_mut(|i| {
        let Some(plan) = i.component(component::CUSTOM_DATA).and_then(|_| i.data(component::CUSTOM_DATA)?.get(PLAN).cloned()) else { return true };
        i.clear_component(component::CUSTOM_DATA);
        let number = |k: &str, or: i64| plan.i64(k).unwrap_or(or);
        let radius = number("search_radius", 50) as i32;
        let fresh = number("skip_existing_chunks", 1) != 0;
        let (generator, storage) = (s.generator.clone(), s.storage.clone());
        let known = s.maps.targets.get_or_insert_with(|| {
            let saved = read_data(&*storage, TARGETS).ok().flatten();
            let list = saved.as_ref().and_then(|n| n.get("targets")).map_or(&[][..], Nbt::as_list);
            list.iter().filter_map(|t| if let Nbt::IntArray(t) = t { t[..].try_into().ok() } else { None }).collect()
        });
        let key = |p: BlockPos| [dim as i32, p.0, p.2];
        let target = plan.str("destination").and_then(|what| generator.locate_except(dim, what, from, radius, &|p| fresh && known.contains(&key(p))));
        let Some(target) = target else { return false };
        if fresh {
            known.push(key(target));
            let list: Vec<Nbt> = known.iter().map(|t| Nbt::IntArray(t.to_vec())).collect();
            if let Err(e) = write_data(&*storage, TARGETS, compound! { "targets" => list }) {
                tracing::error!("cannot save where explorer maps lead: {e:#}");
            }
        }
        explorer_map(s, i, dim, target, number("zoom", 2) as u8, plan.str("decoration").unwrap_or("minecraft:mansion"));
        true
    });
}
/// Turns an item into a map that shows the way to a place.
pub fn explorer_map(s: &mut Server, item: &mut ItemStack, dim: Dim, target: BlockPos, scale: u8, decoration: &str) {
    let mut m = Map::around(dim, (target.0, target.2), scale, true, true);
    let (size, corner) = (1 << m.scale, (m.x - (64 << m.scale), m.z - (64 << m.scale)));
    if let Some(biomes) = s.generator.biome_map(dim, (corner.0, 63, corner.1), size, SIZE as usize) {
        m.colors = draw::sketch(&biomes);
    }
    let id = add(s, m);
    item.set_component(component::MAP_ID, Packet::raw().varint(id));
    let kind = name_of("map_decoration_type", kind(gourd_data::strip_ns(decoration)));
    let mark = compound! { "type" => format!("minecraft:{kind}"), "x" => target.0 as f64, "z" => target.2 as f64, "rotation" => 180f32 };
    item.set_data(component::MAP_DECORATIONS, compound! { "+" => mark });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(x: i32, z: i32, scale: u8) -> Map {
        Map::around(Dim::Overworld, (x, z), scale, true, false)
    }
    #[test]
    fn grid() {
        let middle = |x, z, s| (map(x, z, s).x, map(x, z, s).z);
        assert_eq!(middle(0, 63, 0), (0, 0));
        assert_eq!(middle(-65, 64, 0), (-128, 128));
        assert_eq!(middle(0, 0, 1), (64, 64));
        let out = map(0, 0, 0).zoomed_out();
        assert_eq!((out.x, out.z, out.scale), (64, 64, 1));
    }
    #[test]
    fn markers() {
        let mut m = map(0, 0, 0);
        m.mark("a", "player", (10.0, -10.0), 90.0, None, 0);
        assert_eq!(m.marks[0].1, Mark { kind: 0, x: 20, y: -19, rotation: 4, name: None });
        m.mark("a", "player", (100.0, 0.0), 0.0, None, 0);
        assert_eq!((m.marks[0].1.kind, m.marks[0].1.x), (kind("player_off_map"), 127));
        m.mark("a", "player", (1000.0, 0.0), 0.0, None, 0);
        assert!(m.marks.is_empty());
        let b = Banner { pos: (5, 70, 5), color: "red".into(), name: None };
        assert!(m.toggle_banner(b.clone()) && m.marks.len() == 1);
        assert!(m.toggle_banner(b) && m.marks.is_empty() && m.banners.is_empty());
        assert!(!m.toggle_banner(Banner { pos: (70, 70, 5), color: "red".into(), name: None }));
    }
    #[test]
    fn saved() {
        let mut m = map(300, -300, 2);
        m.set(3, 4, 45);
        m.toggle_banner(Banner { pos: (300, 70, -300), color: "blue".into(), name: Some("Home".into()) });
        let n = m.to_nbt();
        let back = Map::from_nbt(&n).unwrap();
        assert_eq!((back.to_nbt(), &back.marks, back.unsaved), (n, &m.marks, false));
    }
    #[test]
    fn new_maps_replace_no_others() {
        let dir = std::env::temp_dir().join(format!("gourd-maps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let storage = gourd_world::Anvil::open(&dir).unwrap();
        let (mut first, mut second) = (Maps::default(), Maps::default());
        assert_eq!([0, 1].map(|x| first.add(&storage, map(x * 128, 0, 0))), [0, 1]);
        storage.flush().unwrap();
        std::fs::write(dir.join("data/minecraft/maps/last_id.dat"), "?").unwrap();
        let _ = std::fs::remove_file(dir.join("data/minecraft/maps/last_id.dat_old"));
        assert_eq!(second.add(&storage, map(999, 0, 0)), 2);
        assert_eq!(second.get(&storage, 0).unwrap().x, 0);
        drop(storage);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn only_changes_are_sent() {
        let mut m = map(0, 0, 0);
        m.viewers.insert(7, Viewer::new());
        let full = m.packet(1, 7).unwrap().build().len();
        assert!(full > 128 * 128);
        assert!(m.packet(1, 7).is_none());
        m.set(5, 5, 9);
        m.set(7, 6, 9);
        assert!(!m.set(7, 6, 9));
        // six pixels in a 3x2 rectangle
        assert_eq!(m.packet(1, 7).unwrap().build().len(), 1 + 1 + 1 + 1 + 1 + 4 + 1 + 6);
    }
    #[test]
    fn cartography() {
        let mut full = ItemStack::new(item::FILLED_MAP, 3);
        full.set_component(component::MAP_ID, Packet::raw().varint(4));
        let make = |with: u16, scale: u8, locked: bool| {
            let out = work(&full, &ItemStack::new(with, 1), &[(4, scale, locked)]);
            (out.count, out.varint_component(component::MAP_POST_PROCESSING))
        };
        assert_eq!(make(item::PAPER, 0, false), (1, Some(SCALE)));
        assert_eq!(make(item::PAPER, 4, false).0, 0);
        assert_eq!(make(item::PAPER, 0, true).0, 0);
        assert_eq!(make(item::GLASS_PANE, 4, false), (1, Some(LOCK)));
        assert_eq!(make(item::MAP, 4, true), (2, None));
        assert_eq!(work(&full, &ItemStack::new(item::MAP, 1), &[]).count, 0);
    }
}
