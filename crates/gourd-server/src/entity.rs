//! What players, mobs, items and projectiles have in common, and showing them to clients.
use crate::net::Conn;
use crate::plugins::hidden::Hidden;
use crate::server::Server;
use bytes::Bytes;
use gourd_data::fast::{HashMap, HashSet};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{Entity as EntityType, entity_type};
use gourd_protocol::{ItemStack, Packet, Reader};
use gourd_world::{BlockPos, ChunkPos, Dim};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI32, Ordering};
use uuid::Uuid;

pub type EntityId = i32;
pub type Vec3 = [f64; 3];

/// Entity metadata: a serializer and value per index. Use the `gourd_data::metadata` constants.
#[derive(Clone, Debug, Default)]
pub struct Metadata {
    fields: Vec<Option<Field>>,
    dirty: bool,
}
#[derive(Clone, Debug)]
struct Field {
    serializer: u8,
    /// Nearly always short, and compared each tick.
    value: smallvec::SmallVec<[u8; 16]>,
    dirty: bool,
}
impl Metadata {
    /// `meta.set(metadata::ENTITY_DATA_POSE, |p| p.varint(5))`
    pub fn set(&mut self, (index, serializer): (u8, u8), value: impl FnOnce(Packet) -> Packet) {
        thread_local!(static SPARE: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(vec![]) });
        // most values are set to what they are already, every tick for every mob: that shouldn't allocate
        let mut p = Packet::raw();
        p.buf = SPARE.take();
        p.buf.clear();
        let new = value(p).buf;
        let i = index as usize;
        if self.fields.len() <= i {
            self.fields.resize(i + 1, None);
        }
        if !self.fields[i].as_ref().is_some_and(|f| f.serializer == serializer && f.value[..] == new[..]) {
            self.fields[i] = Some(Field { serializer, value: new[..].into(), dirty: true });
            self.dirty = true;
        }
        SPARE.set(new);
    }
    pub fn get(&self, (index, _): (u8, u8)) -> Option<Reader<'_>> {
        self.fields.get(index as usize)?.as_ref().map(|f| Reader::new(&f.value))
    }
    /// All fields that were ever set.
    pub fn fields(&self) -> impl Iterator<Item = (u8, u8)> {
        self.known().map(|(i, f)| (i, f.serializer))
    }
    fn known(&self) -> impl Iterator<Item = (u8, &Field)> {
        self.fields.iter().enumerate().filter_map(|(i, f)| Some((i as u8, f.as_ref()?)))
    }
    /// Sets or clears one bit of a byte field such as the shared flags.
    pub fn set_bit(&mut self, field: (u8, u8), bit: u8, on: bool) {
        let old = self.get(field).and_then(|mut r| r.u8().ok()).unwrap_or(0);
        self.set(field, |p| p.u8(if on { old | 1 << bit } else { old & !(1 << bit) }));
    }
    /// Everything, or just what changed.
    fn packet(&self, id: EntityId, all: bool) -> Packet {
        let mut p = Packet::new(s2c::SET_ENTITY_DATA).varint(id);
        for (i, f) in self.known().filter(|(_, f)| all || f.dirty) {
            p = p.u8(i).varint(f.serializer as i32).bytes(&f.value);
        }
        p.u8(255)
    }
}

/// State every entity has.
#[derive(Clone, Debug)]
pub struct Body {
    pub id: EntityId,
    pub uuid: Uuid,
    /// `gourd_data::entity` id.
    pub kind: u16,
    pub dim: Dim,
    /// Feet position.
    pub pos: Vec3,
    /// Blocks per tick.
    pub vel: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
    pub on_ground: bool,
    pub fall_distance: f64,
    /// Ticks this entity has existed.
    pub age: u32,
    pub meta: Metadata,
    /// Extra spawn packet value: block state of falling blocks, owner of projectiles...
    pub data: i32,
    /// Main hand, off hand, feet, legs, chest, head.
    pub equipment: [ItemStack; 6],
    /// Animal armour and saddle, equipment slots 6 and 7.
    pub gear: [ItemStack; 2],
    /// Items in its chest, one entry for each slot, see `cargo.rs`.
    pub cargo: Vec<ItemStack>,
    /// Size compared to the entity type: babies, slimes.
    pub scale: f64,
    /// Base attributes that differ from the entity type's, such as the health of a horse.
    pub attributes: BTreeMap<&'static str, f64>,
    /// Data it was loaded with, to give back what we don't use when saving.
    pub nbt: gourd_protocol::Nbt,
    /// Things like `NoAI` from `nbt`, see [`mark`].
    pub marks: u8,
    /// Block a hanging entity belongs to, and the box it takes up there. Clients work out the rest from the block.
    pub block: Option<(BlockPos, gourd_data::Aabb)>,
    /// Who leads it, see `devices/leash.rs`.
    pub leash: Option<Leash>,
    /// Set to make clients take over `vel` (knockback, explosions); also sent to the player itself.
    pub push: bool,
    /// Effects, fire, breath...
    pub living: crate::stats::Living,
    pub vehicle: Option<EntityId>,
    pub passengers: Vec<EntityId>,
    pub portal: crate::portals::Contact,
    /// The box in which there was nothing special and when, see [`crate::physics::look_around`].
    pub plain: Option<(gourd_data::Aabb, u64)>,
    /// Players that currently see this entity.
    pub seen_by: HashSet<EntityId>,
    sent: Sent,
}
#[derive(Clone, Debug, Default)]
struct Sent {
    pos: Vec3,
    vel: Vec3,
    yaw: u8,
    pitch: u8,
    head: u8,
    ground: bool,
    equipment: [ItemStack; 6],
    gear: [ItemStack; 2],
    passengers: Vec<EntityId>,
    riding: bool,
    holder: EntityId,
}
/// The other end of a lead and where that is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Leash {
    pub holder: EntityId,
    pub at: Vec3,
}

fn angle(d: f32) -> u8 {
    (d * 256.0 / 360.0).floor() as i32 as u8
}
/// Fixed point position used for relative moves.
fn fixed(p: Vec3) -> [i64; 3] {
    p.map(|c| (c * 4096.0).round() as i64)
}

/// Bits of [`Body::marks`].
pub mod mark {
    pub const GLOWING: u8 = 1;
    pub const SILENT: u8 = 2;
    pub const NO_GRAVITY: u8 = 4;
    pub const INVULNERABLE: u8 = 8;
    pub const NO_AI: u8 = 16;
    pub const NAME_VISIBLE: u8 = 32;
    pub const ALL: [(&str, u8); 6] = [
        ("Glowing", GLOWING),
        ("Silent", SILENT),
        ("NoGravity", NO_GRAVITY),
        ("Invulnerable", INVULNERABLE),
        ("NoAI", NO_AI),
        ("CustomNameVisible", NAME_VISIBLE),
    ];
}

impl Body {
    pub fn marked(&self, bit: u8) -> bool {
        self.marks & bit != 0
    }
    pub fn new(kind: u16, dim: Dim, pos: Vec3) -> Self {
        static NEXT: AtomicI32 = AtomicI32::new(1);
        Self {
            // the parts of a dragon have ids of their own
            id: NEXT.fetch_add(if kind == gourd_data::entity::ENDER_DRAGON { crate::bosses::IDS } else { 1 }, Ordering::Relaxed),
            uuid: Uuid::new_v4(),
            kind,
            dim,
            pos,
            vel: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            on_ground: false,
            fall_distance: 0.0,
            age: 0,
            meta: Metadata::default(),
            data: 0,
            equipment: Default::default(),
            gear: Default::default(),
            cargo: vec![],
            scale: 1.0,
            attributes: BTreeMap::new(),
            nbt: gourd_protocol::Nbt::Compound(vec![]),
            marks: 0,
            block: None,
            leash: None,
            push: false,
            living: Default::default(),
            vehicle: None,
            passengers: vec![],
            portal: Default::default(),
            plain: None,
            seen_by: HashSet::default(),
            sent: Sent { pos, ..Default::default() },
        }
    }
    pub fn ty(&self) -> &'static EntityType {
        entity_type(self.kind)
    }
    /// Base value of an attribute.
    pub fn attribute(&self, name: &str) -> f64 {
        self.attributes.get(name).or_else(|| self.ty().attributes.get(name)).copied().unwrap_or(0.0)
    }
    /// Words given by `/tag`.
    pub fn tags(&self) -> impl Iterator<Item = &str> {
        self.nbt.get("Tags").map_or(&[][..], |t| t.as_list()).iter().filter_map(|t| t.as_str())
    }
    /// False if it has the tag already, or 1024 others.
    pub fn add_tag(&mut self, tag: &str) -> bool {
        if self.tags().any(|t| t == tag) || self.tags().count() >= 1024 {
            return false;
        }
        let tags: Vec<gourd_protocol::Nbt> = self.tags().chain([tag]).map(Into::into).collect();
        self.nbt.set("Tags", tags);
        true
    }
    pub fn remove_tag(&mut self, tag: &str) -> bool {
        let left: Vec<gourd_protocol::Nbt> = self.tags().filter(|t| *t != tag).map(Into::into).collect();
        let found = left.len() < self.tags().count();
        self.nbt.set("Tags", left);
        found
    }
    pub fn block_pos(&self) -> BlockPos {
        block_pos(self.pos)
    }
    pub fn chunk(&self) -> ChunkPos {
        let (x, _, z) = self.block_pos();
        (x >> 4, z >> 4)
    }
    pub fn eye(&self) -> Vec3 {
        [self.pos[0], self.pos[1] + self.ty().eye * self.scale, self.pos[2]]
    }
    /// Unit vector of the look direction.
    pub fn look(&self) -> Vec3 {
        let (y, p) = ((self.yaw as f64).to_radians(), (self.pitch as f64).to_radians());
        [-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()]
    }

    fn spawn_packets(&self) -> Vec<Bytes> {
        let s = &self.sent;
        let pos = self.block.map_or(s.pos, |((x, y, z), _)| [x as f64, y as f64, z as f64]);
        let mut out = vec![
            Packet::new(s2c::ADD_ENTITY)
                .varint(self.id)
                .uuid(self.uuid)
                .varint(self.kind as i32)
                .f64(pos[0])
                .f64(pos[1])
                .f64(pos[2])
                .lp_vec3(self.vel)
                .u8(s.pitch)
                .u8(s.yaw)
                .u8(s.head)
                .varint(self.data)
                .build(),
        ];
        if !self.meta.fields.is_empty() {
            out.push(self.meta.packet(self.id, true).build());
        }
        let own: Vec<u16> = self
            .attributes
            .keys()
            .filter_map(|k| gourd_data::id_of("attribute", k))
            .chain(self.living.modifiers.iter().map(|m| m.attribute))
            .collect();
        if !own.is_empty() {
            out.push(crate::stats::packet(self, &own).build());
        }
        let worn: Vec<usize> = (0..8).filter(|&i| !self.worn(i).is_empty()).collect();
        if !worn.is_empty() {
            out.push(self.equipment_packet(&worn));
        }
        if !s.passengers.is_empty() {
            out.push(self.passengers_packet());
        }
        if s.holder != 0 {
            out.push(self.link_packet());
        }
        out
    }
    /// Item in an equipment slot, 0-7.
    fn worn(&self, slot: usize) -> &ItemStack {
        self.equipment.get(slot).unwrap_or_else(|| &self.gear[slot - 6])
    }
    fn equipment_packet(&self, slots: &[usize]) -> Bytes {
        let mut p = Packet::new(s2c::SET_EQUIPMENT).varint(self.id);
        for (i, &s) in slots.iter().enumerate() {
            let more = if i + 1 < slots.len() { 128 } else { 0 };
            p = p.u8(s as u8 | more).item(self.worn(s));
        }
        p.build()
    }
    fn link_packet(&self) -> Bytes {
        Packet::new(s2c::SET_ENTITY_LINK).i32(self.id).i32(self.sent.holder).build()
    }
    pub(crate) fn passengers_packet(&self) -> Bytes {
        Packet::new(s2c::SET_PASSENGERS).varint(self.id).list(self.passengers.iter(), |p, i| p.varint(*i)).build()
    }
    /// The same without those a viewer must not know about.
    fn passengers_for(&self, viewer: EntityId, hidden: &Hidden) -> Bytes {
        let seen: Vec<EntityId> = self.passengers.iter().copied().filter(|p| hidden.sees(viewer, *p)).collect();
        Packet::new(s2c::SET_PASSENGERS).varint(self.id).list(seen.into_iter(), |p, i| p.varint(i)).build()
    }

    /// Has changes that can't wait for the update interval.
    fn urgent(&self) -> bool {
        self.push
            || self.meta.dirty
            || self.sent.passengers != self.passengers
            || self.sent.riding != self.vehicle.is_some()
            || self.sent.holder != self.leash.map_or(0, |l| l.holder)
    }
    /// Packets describing what changed since the last call: (for watchers, also for the player itself).
    fn changes(&mut self) -> (Vec<Bytes>, Vec<Bytes>) {
        let (mut out, mut own) = (vec![], vec![]);
        let id = self.id;
        if self.sent.passengers != self.passengers {
            self.sent.passengers = self.passengers.clone();
            own.push(self.passengers_packet());
        }
        let holder = self.leash.map_or(0, |l| l.holder);
        if holder != self.sent.holder {
            self.sent.holder = holder;
            out.push(self.link_packet());
        }
        // clients placed a passenger themselves, so tell them exactly where it got off
        let left = self.sent.riding && self.vehicle.is_none();
        self.sent.riding = self.vehicle.is_some();
        let (yaw, pitch, head) = (angle(self.yaw), angle(self.pitch), angle(self.head_yaw));
        let turned = yaw != self.sent.yaw || pitch != self.sent.pitch;
        let (now, old) = (fixed(self.pos), fixed(self.sent.pos));
        let d = [now[0] - old[0], now[1] - old[1], now[2] - old[2]];
        let moved = d != [0; 3] && self.vehicle.is_none();
        if left || moved && d.iter().any(|d| i16::try_from(*d).is_err()) || self.on_ground != self.sent.ground && self.vehicle.is_none() {
            let [x, y, z] = self.pos;
            out.push(
                Packet::new(s2c::ENTITY_POSITION_SYNC)
                    .varint(id)
                    .varint(0)
                    .f64(x)
                    .f64(y)
                    .f64(z)
                    .f32(self.yaw)
                    .f32(self.pitch)
                    .f32(self.head_yaw)
                    .bool(self.on_ground)
                    .build(),
            );
            self.sent.pos = self.pos;
        } else if moved {
            let pid = if turned { s2c::MOVE_ENTITY_POS_ROT } else { s2c::MOVE_ENTITY_POS };
            let mut p = Packet::new(pid).varint(id).varint(self.on_ground as i32).i16(d[0] as i16).i16(d[1] as i16).i16(d[2] as i16);
            if turned {
                p = p.u8(yaw).u8(pitch);
            }
            out.push(p.build());
            // track what the client computed, so rounding never adds up
            self.sent.pos = now.map(|c| c as f64 / 4096.0);
        } else if turned {
            out.push(Packet::new(s2c::MOVE_ENTITY_ROT).varint(id).bool(self.on_ground).u8(yaw).u8(pitch).build());
        }
        if self.vehicle.is_some() {
            self.sent.pos = self.pos;
        }
        (self.sent.yaw, self.sent.pitch, self.sent.ground) = (yaw, pitch, self.on_ground);
        if head != self.sent.head {
            self.sent.head = head;
            out.push(Packet::new(s2c::ROTATE_HEAD).varint(id).u8(head).build());
        }
        let dv: f64 = (0..3).map(|i| (self.vel[i] - self.sent.vel[i]).powi(2)).sum();
        let motion = |v| Packet::new(s2c::SET_ENTITY_MOTION).varint(id).lp_vec3(v).build();
        if self.push {
            self.push = false;
            self.sent.vel = self.vel;
            own.push(motion(self.vel));
        } else if self.kind != gourd_data::entity::PLAYER && (dv > 1e-3 || dv > 0.0 && self.vel == [0.0; 3]) {
            self.sent.vel = self.vel;
            out.push(motion(self.vel));
        }
        if self.meta.dirty {
            own.push(self.meta.packet(id, false).build());
            self.meta.dirty = false;
            self.meta.fields.iter_mut().flatten().for_each(|f| f.dirty = false);
        }
        if self.equipment != self.sent.equipment || self.gear != self.sent.gear {
            let old = self.sent.equipment.iter().chain(&self.sent.gear);
            let changed: Vec<usize> = old.enumerate().filter(|(i, o)| self.worn(*i) != *o).map(|(i, _)| i).collect();
            out.push(self.equipment_packet(&changed));
            self.sent.equipment = self.equipment.clone();
            self.sent.gear = self.gear.clone();
        }
        (out, own)
    }
}

/// A player who may see entities, reduced to what every entity has to look at.
#[derive(Clone, Copy)]
struct Viewer {
    id: EntityId,
    x: f64,
    z: f64,
    range: f64,
}
type Boarded = Vec<(EntityId, EntityId, Conn)>;
/// The viewers of a dimension by place: for every cell of 64 blocks those who may see something there.
#[derive(Default)]
struct Audience(HashMap<(i32, i32), Vec<Viewer>>);
impl Audience {
    fn cell(c: f64) -> i32 {
        (c / 64.0).floor() as i32
    }
    fn add(&mut self, v: Viewer) {
        let around = |c: f64| Self::cell(c - v.range)..=Self::cell(c + v.range);
        around(v.x).flat_map(|x| around(v.z).map(move |z| (x, z))).for_each(|c| self.0.entry(c).or_default().push(v));
    }
    fn at(&self, p: Vec3) -> &[Viewer] {
        self.0.get(&(Self::cell(p[0]), Self::cell(p[2]))).map_or(&[], |v| v)
    }
}

impl Body {
    /// Updates which of the players in its dimension see it and sends them what changed.
    fn show(&mut self, viewers: &[Viewer], conns: &HashMap<EntityId, Conn>, quiet: bool, hidden: &Hidden, boarded: &mut Boarded) {
        let range = self.ty().range as f64 * 16.0;
        let ([x, _, z], id) = (self.pos, self.id);
        let sees = |v: &&Viewer| {
            let (dx, dz, r) = (v.x - x, v.z - z, range.min(v.range));
            dx * dx + dz * dz <= r * r && v.id != id && hidden.sees(v.id, id)
        };
        let sees: Vec<EntityId> = viewers.iter().filter(sees).map(|v| v.id).collect();
        if sees.len() != self.seen_by.len() || !sees.iter().all(|v| self.seen_by.contains(v)) {
            self.seen_by.retain(|v| {
                let stays = sees.contains(v);
                if !stays && let Some(c) = conns.get(v) {
                    c.send(Packet::new(s2c::REMOVE_ENTITIES).varint(1).varint(id));
                }
                stays
            });
        }
        let (out, own) = if quiet && !self.urgent() { Default::default() } else { self.changes() };
        // who sits here is not the same for everyone if one of them is hidden
        let seats = self.passengers.iter().any(|p| hidden.has(*p)).then(|| self.passengers_packet());
        let send = |c: &Conn, v: EntityId, p: &Bytes| {
            c.send_bytes(if seats.as_ref() == Some(p) { self.passengers_for(v, hidden) } else { p.clone() });
        };
        if !out.is_empty() || !own.is_empty() {
            for (v, c) in self.seen_by.iter().filter_map(|v| Some((*v, conns.get(v)?))) {
                out.iter().chain(&own).for_each(|p| send(c, v, p));
            }
            if let Some(c) = conns.get(&id) {
                own.iter().for_each(|p| c.send_bytes(p.clone()));
            }
        }
        if sees.len() > self.seen_by.len() {
            let packets = self.spawn_packets();
            for (v, c) in sees.iter().filter(|v| !self.seen_by.contains(v)).filter_map(|v| Some((*v, conns.get(v)?))) {
                packets.iter().for_each(|p| send(c, v, p));
                boarded.extend(self.vehicle.map(|id| (id, v, c.clone())));
            }
            self.seen_by.extend(sees);
        }
    }
}

pub fn block_pos(p: Vec3) -> BlockPos {
    (p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32)
}
pub fn distance(a: Vec3, b: Vec3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A non-player entity.
#[derive(Clone, Debug)]
pub struct Entity {
    pub body: Body,
    pub kind: Kind,
    /// Removed at the end of the tick.
    pub removed: bool,
}
impl Entity {
    /// Still there, and not a mob that is falling over.
    pub fn alive(&self) -> bool {
        !self.removed && self.mob().is_none_or(crate::mobs::Mob::alive)
    }
    /// The name somebody gave it.
    pub fn custom_name(&self) -> Option<gourd_protocol::Text> {
        match self.mob() {
            Some(m) => m.name.clone(),
            None => self.body.nbt.get("CustomName").map(gourd_protocol::Text::from_nbt),
        }
    }
}

/// What makes an entity type special. Extend freely.
#[derive(Clone, Debug)]
pub enum Kind {
    Item(crate::items::ItemEntity),
    Mob(Box<crate::mobs::Mob>),
    Falling(crate::blocks::falling::FallingBlock),
    Projectile(Box<crate::projectile::Projectile>),
    /// Eye of ender on its way.
    Eye(crate::portals::Eye),
    /// Primed TNT, see `combat::prime_tnt`.
    Tnt {
        fuse: i32,
        owner: Option<EntityId>,
    },
    /// Experience orb worth `value`, standing for `count` merged ones.
    Xp {
        value: i32,
        count: i32,
    },
    /// Boats and minecarts.
    Vehicle(crate::mobs::Vehicle),
    /// Item frames, paintings, knots of leads.
    Hanging(Box<crate::devices::hanging::Hanging>),
    /// Evoker fangs and who cast them.
    Fangs(EntityId),
    Crystal(crate::bosses::crystal::Crystal),
    /// Dragon breath.
    Cloud(crate::bosses::breath::Cloud),
    Other,
}

impl Server {
    /// Adds an entity to its dimension and returns its id.
    pub fn spawn(&mut self, mut body: Body, kind: Kind) -> EntityId {
        let (id, dim, mob) = (body.id, body.dim, matches!(kind, Kind::Mob(_)));
        if body.cargo.is_empty() {
            crate::cargo::load(&mut body);
        }
        let item = match &kind {
            Kind::Item(i) if crate::plugins::hooks::hears(self, gourd_plugin_types::EventKind::ItemSpawn) => Some(i.item.clone()),
            _ => None,
        };
        crate::devices::spawned(self, &body);
        self.world_mut(dim).entities.insert(id, Entity { body, kind, removed: false });
        let refused = mob && !self.allowed(crate::events::Event::MobSpawn { entity: id, cancelled: false })
            || item.is_some_and(|i| !crate::plugins::hooks::item_spawn(self, id, &i));
        if refused && let Some(e) = self.world_mut(dim).entities.get_mut(&id) {
            e.removed = true; // callers still find it until the end of the tick
        }
        id
    }
    /// The body of any entity, player or not.
    pub fn body(&self, id: EntityId) -> Option<&Body> {
        self.players.get(&id).map(|p| &p.body).or_else(|| self.worlds.iter().find_map(|w| w.entities.get(&id)).map(|e| &e.body))
    }
    pub fn body_mut(&mut self, id: EntityId) -> Option<&mut Body> {
        if let Some(p) = self.players.get_mut(&id) {
            return Some(&mut p.body);
        }
        self.worlds.iter_mut().find_map(|w| w.entities.get_mut(&id)).map(|e| &mut e.body)
    }
    /// Sends a packet to everyone who sees an entity.
    pub fn send_watchers(&self, id: EntityId, p: Packet, include_self: bool) {
        let b = p.build();
        if let Some(body) = self.body(id) {
            for w in body.seen_by.iter().filter_map(|w| self.players.get(w)) {
                w.conn.send_bytes(b.clone());
            }
        }
        if include_self && let Some(p) = self.players.get(&id) {
            p.conn.send_bytes(b);
        }
    }

    /// Updates who sees what and sends movement, metadata and equipment changes. Runs at the end of each tick.
    pub fn track_entities(&mut self) {
        for w in &mut self.worlds {
            let gone: Vec<EntityId> = w.entities.iter().filter(|(_, e)| e.removed).map(|(i, _)| *i).collect();
            for id in gone {
                let e = w.entities.remove(&id).unwrap();
                let p = Packet::new(s2c::REMOVE_ENTITIES).varint(1).varint(id).build();
                e.body.seen_by.iter().filter_map(|v| self.players.get(v)).for_each(|v| v.conn.send_bytes(p.clone()));
            }
        }
        let conns: HashMap<EntityId, Conn> = self.players.iter().map(|(id, p)| (*id, p.conn.clone())).collect();
        let mut viewers: [Audience; 3] = Default::default();
        for p in self.players.values() {
            let range = p.view_distance as f64 * 16.0;
            viewers[p.body.dim as usize].add(Viewer { id: p.body.id, x: p.body.pos[0], z: p.body.pos[2], range });
        }
        // passengers that appeared for someone: their vehicle must be announced again
        let mut boarded: Boarded = vec![];
        let hidden = &self.plugins.hidden;
        for p in self.players.values_mut() {
            // the body stays for the falling over animation
            let gone = p.dead && p.vitals.death_time > 20 || p.credits;
            let around = if gone { &[] } else { viewers[p.body.dim as usize].at(p.body.pos) };
            p.body.show(around, &conns, false, hidden, &mut boarded);
        }
        for w in &mut self.worlds {
            let around = &viewers[w.dim as usize];
            let failed = std::sync::Mutex::new(vec![]);
            let run = |all: &mut [&mut Entity]| {
                let mut boarded = vec![];
                for e in all {
                    e.body.age += 1;
                    let shown = crate::contain::survives(|| {
                        // mobs move every tick but clients only need a position every few
                        let quiet = matches!(e.kind, Kind::Mob(_)) && (e.body.age as i32 + e.body.id) % e.body.ty().interval.max(1) != 0;
                        e.body.show(around.at(e.body.pos), &conns, quiet, hidden, &mut boarded);
                    });
                    if !shown {
                        failed.lock().unwrap().push(e.body.id);
                    }
                }
                boarded
            };
            let mut all: Vec<&mut Entity> = w.entities.values_mut().collect();
            if all.len() < 512 {
                boarded.extend(run(&mut all));
            } else {
                boarded.extend(all.par_chunks_mut(256).flat_map_iter(run).collect::<Vec<_>>());
            }
            w.faulty.extend(failed.into_inner().unwrap());
        }
        for (vehicle, viewer, conn) in boarded {
            if let Some(b) = self.body(vehicle) {
                conn.send_bytes(b.passengers_for(viewer, &self.plugins.hidden));
            }
        }
    }
}
