//! Entities to and from vanilla NBT, as stored with their chunks.
//!
//! What was loaded stays in `Body::nbt`, and saving only replaces the keys we know. So nothing of a vanilla world gets
//! lost, whether it is a detail of a mob or a whole kind of entity that just stands around here.
use super::looks::{variant_registry, voice_registry};
use super::trade::{Offer, Villager};
use super::{Mob, Vehicle, interact, looks, vehicle};
use crate::entity::{Body, Entity, EntityId, Kind};
use crate::items::ItemEntity;
use crate::server::Server;
use crate::world::World;
use gourd_data::{entity as e, id_of, metadata as md, name_of, strip_ns};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::{ChunkPos, Dim};
use uuid::Uuid;

/// Equipment slots in the order of `Body::equipment` and `Body::gear`.
const SLOTS: [&str; 8] = ["mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle"];
const FOXES: [&str; 2] = ["red", "snow"];
const MOOSHROOMS: [&str; 2] = ["red", "brown"];
const SALMONS: [&str; 3] = ["small", "medium", "large"];
const PANDAS: [&str; 7] = ["normal", "lazy", "worried", "playful", "brown", "weak", "aggressive"];

pub(crate) fn uuid(n: &Nbt) -> Option<Uuid> {
    let Nbt::IntArray(v) = n else { return None };
    let v: [i32; 4] = v[..].try_into().ok()?;
    Some(Uuid::from_u128(v.iter().fold(0, |a, i| a << 32 | *i as u32 as u128)))
}
pub(crate) fn from_uuid(u: Uuid) -> Nbt {
    Nbt::IntArray((0..4).map(|i| (u.as_u128() >> (96 - 32 * i)) as i32).collect())
}
fn flag(n: &Nbt, key: &str) -> bool {
    n.i64(key).unwrap_or(0) != 0
}
fn remove(n: &mut Nbt, key: &str) {
    if let Nbt::Compound(c) = n {
        c.retain(|(k, _)| k != key);
    }
}
/// Where a kind keeps its looks when that is a plain number, and names for those that use words.
enum Variant {
    Number(&'static str),
    Word(&'static str, &'static [&'static str]),
    None,
}
fn variant(kind: u16) -> Variant {
    match kind {
        e::HORSE | e::LLAMA | e::TRADER_LLAMA | e::AXOLOTL | e::PARROT | e::TROPICAL_FISH => Variant::Number("Variant"),
        e::RABBIT => Variant::Number("RabbitType"),
        e::FOX => Variant::Word("Type", &FOXES),
        e::MOOSHROOM => Variant::Word("Type", &MOOSHROOMS),
        e::SALMON => Variant::Word("type", &SALMONS),
        e::PANDA => Variant::Word("MainGene", &PANDAS),
        _ => Variant::None,
    }
}

/// Vanilla NBT of an entity; `None` for those that aren't saved: dying mobs and things that only exist for a moment.
pub(crate) fn save(e: &Entity) -> Option<Nbt> {
    let b = &e.body;
    let lasting = match &e.kind {
        Kind::Mob(m) => m.dying == 0,
        Kind::Item(_) | Kind::Xp { .. } | Kind::Vehicle(_) | Kind::Crystal(_) => true,
        Kind::Hanging(_) => b.kind != e::LEASH_KNOT,
        _ => b.nbt.get("id").is_some(),
    };
    if e.removed || !lasting {
        return None;
    }
    let mut n = b.nbt.clone();
    let list = |v: [f64; 3]| Nbt::List(v.map(Nbt::Double).to_vec());
    n.set("id", format!("minecraft:{}", b.ty().name));
    n.set("Pos", list(b.pos));
    n.set("Motion", list(b.vel));
    n.set("Rotation", vec![Nbt::Float(b.yaw), Nbt::Float(b.pitch)]);
    n.set("OnGround", b.on_ground);
    n.set("fall_distance", b.fall_distance);
    n.set("UUID", from_uuid(b.uuid));
    n.set("PortalCooldown", b.portal.cooldown);
    match &e.kind {
        Kind::Item(i) => {
            n.set("Item", i.item.to_nbt());
            n.set("Age", b.age.min(6000) as i16);
            n.set("PickupDelay", i.delay.min(i16::MAX as u32) as i16);
        }
        Kind::Xp { value, count } => {
            n.set("Value", *value);
            n.set("Count", *count);
            n.set("Age", b.age.min(6000) as i16);
        }
        Kind::Mob(m) => save_mob(b, m, &mut n),
        Kind::Hanging(h) => h.save(b.kind, &mut n),
        Kind::Crystal(c) => c.save(&mut n),
        _ => {}
    }
    Some(n)
}
fn save_mob(b: &Body, m: &Mob, n: &mut Nbt) {
    n.set("Health", m.health);
    n.set("PersistenceRequired", m.persistent);
    if let Some(name) = &m.name {
        n.set("CustomName", name.to_nbt());
    }
    let worn = b.equipment.iter().chain(&b.gear).zip(SLOTS).filter(|i| !i.0.is_empty());
    let worn: Vec<_> = worn.map(|(i, slot)| (slot.to_owned(), i.to_nbt())).collect();
    remove(n, "equipment");
    if !worn.is_empty() {
        n.set("equipment", Nbt::Compound(worn));
    }
    let is = |class: &str| b.ty().supers.contains(&class);
    if is("AgeableMob") {
        n.set("Age", m.age);
        n.set("InLove", m.love);
    }
    if m.small {
        n.set("IsBaby", true);
    }
    if is("TamableAnimal") || is("AbstractHorse") {
        n.set("Sitting", m.sitting);
        n.set("Tame", m.tame);
        n.set("Temper", m.temper);
        if let Some(o) = m.owner {
            n.set("Owner", from_uuid(o));
        }
    }
    if is("AbstractHorse") {
        // every horse is different; keep what else is known about each attribute
        let mut list = n.get("attributes").map_or(vec![], |l| l.as_list().to_vec());
        for (k, v) in &b.attributes {
            match list.iter_mut().find(|a| a.str("id").is_some_and(|id| strip_ns(id) == *k)) {
                Some(a) => a.set("base", *v),
                None => list.push(compound! { "id" => format!("minecraft:{k}"), "base" => *v }),
            }
        }
        n.set("attributes", list);
    }
    if let Some((list, _)) = variant_registry(b.kind) {
        n.set("variant", format!("minecraft:{}", name_of(list, m.look.variant as u16)));
    }
    if let Some((list, _)) = voice_registry(b.kind) {
        n.set("sound_variant", format!("minecraft:{}", name_of(list, m.look.voice as u16)));
    }
    match variant(b.kind) {
        Variant::Number(key) => n.set(key, m.look.variant),
        Variant::Word(key, names) => n.set(key, names[(m.look.variant as usize).min(names.len() - 1)]),
        Variant::None => {}
    }
    match b.kind {
        e::SHEEP => {
            n.set("Color", m.look.color as i8);
            n.set("Sheared", m.look.sheared);
        }
        e::SNOW_GOLEM => n.set("Pumpkin", !m.look.sheared),
        e::WOLF | e::CAT => n.set("CollarColor", m.look.color as i8),
        // vanilla counts from zero
        e::SLIME | e::MAGMA_CUBE | e::SULFUR_CUBE => n.set("Size", m.look.size - 1),
        e::PHANTOM => n.set("size", m.look.size),
        e::CHICKEN => n.set("EggLayTime", m.egg),
        e::CREEPER => {
            n.set("powered", m.powered);
            n.set("ignited", m.ignited);
        }
        _ => {}
    }
    if let Some(b) = &m.boss {
        b.save(n);
    }
    if let Some(v) = &m.villager {
        let data = compound! {
            "type" => format!("minecraft:{}", name_of("villager_type", v.home)),
            "profession" => format!("minecraft:{}", name_of("villager_profession", v.profession)),
            "level" => v.level,
        };
        n.set("VillagerData", data);
        n.set("Xp", v.xp);
        if !v.offers.is_empty() {
            n.set("Offers", compound! { "Recipes" => v.offers.iter().map(Offer::to_nbt).collect::<Vec<_>>() });
        }
    }
}

fn load_mob(b: &mut Body, m: &mut Mob, n: &Nbt) {
    m.persistent = flag(n, "PersistenceRequired");
    m.name = n.get("CustomName").map(interact::text);
    if let Some(gear) = n.get("equipment") {
        for (i, slot) in SLOTS.iter().enumerate() {
            let item = gear.get(slot).map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            if i < 6 { b.equipment[i] = item } else { b.gear[i - 6] = item }
        }
    }
    let int = |k: &str| n.i64(k).map(|v| v as i32);
    if b.ty().supers.contains(&"AgeableMob") {
        m.age = int("Age").unwrap_or(0);
    }
    m.love = int("InLove").unwrap_or(0);
    m.small = flag(n, "IsBaby");
    m.owner = n.get("Owner").and_then(uuid);
    m.tame = flag(n, "Tame") || m.owner.is_some() && !b.ty().supers.contains(&"AbstractHorse");
    m.sitting = flag(n, "Sitting");
    m.temper = int("Temper").unwrap_or(0);
    m.egg = int("EggLayTime").unwrap_or(m.egg);
    m.powered = flag(n, "powered");
    m.ignited = flag(n, "ignited");
    for a in n.get("attributes").map_or(&[][..], Nbt::as_list) {
        let known = a.str("id").map(strip_ns).and_then(|k| b.ty().attributes.get_key_value(k));
        if let (Some((k, _)), Some(v)) = (known, a.f64("base")) {
            b.attributes.insert(k, v);
        }
    }
    let entry = |list: &str, key: &str| n.str(key).and_then(|v| id_of(list, v)).map(|v| v as i32);
    if let Some(v) = variant_registry(b.kind).and_then(|(list, _)| entry(list, "variant")) {
        m.look.variant = v;
    }
    if let Some(v) = voice_registry(b.kind).and_then(|(list, _)| entry(list, "sound_variant")) {
        m.look.voice = v;
    }
    let read = match variant(b.kind) {
        Variant::Number(key) => int(key),
        Variant::Word(key, names) => n.str(key).and_then(|v| names.iter().position(|o| *o == strip_ns(v))).map(|v| v as i32),
        Variant::None => None,
    };
    m.look.variant = read.unwrap_or(m.look.variant);
    m.look.color = int("Color").or(int("CollarColor")).map_or(m.look.color, |c| c as u8 & 15);
    m.look.sheared = flag(n, "Sheared") || n.i64("Pumpkin") == Some(0);
    m.look.size = int("Size").map(|s| s.clamp(0, 126) + 1).or(int("size")).unwrap_or(m.look.size);
    if let (Some(v), Some(data)) = (&mut m.villager, n.get("VillagerData")) {
        let id = |list: &str, key: &str| data.str(key).and_then(|v| id_of(list, v)).unwrap_or(0);
        **v = Villager {
            home: id("villager_type", "type"),
            profession: id("villager_profession", "profession"),
            level: data.i64("level").unwrap_or(1).clamp(1, 5) as i32,
            xp: int("Xp").unwrap_or(0),
            offers: vec![],
        };
    }
    if let (Some(v), Some(o)) = (&mut m.villager, n.get("Offers").and_then(|o| o.get("Recipes"))) {
        v.offers = o.as_list().iter().filter_map(Offer::from_nbt).collect();
    }
    looks::resize(b, m);
    match b.kind {
        e::ARMOR_STAND => crate::devices::stand::load(b),
        e::CREAKING => crate::devices::heart::show_home(b),
        e::COPPER_GOLEM => crate::devices::golem::show_age(b),
        e::BEE => b.meta.set_bit(md::BEE_DATA_FLAGS_ID, 3, flag(n, "HasNectar")),
        _ => {}
    }
    if let Some(b) = &mut m.boss {
        b.load(n);
    }
    m.health = n.f64("Health").map_or(m.max, |h| (h as f32).min(m.max));
}

/// Creates an entity from vanilla NBT, for loading chunks and commands like `/summon`. Mobs without `Health` get the usual
/// random looks and equipment first. Kinds we can't run still appear and keep their data. `None` if it is no entity.
pub fn spawn_nbt(s: &mut Server, dim: Dim, n: &Nbt) -> Option<EntityId> {
    let kind = id_of("entity_type", strip_ns(n.str("id")?)).filter(|k| *k != e::PLAYER)?;
    let floats = |k: &str| n.get(k).map_or(vec![], |l| l.as_list().iter().filter_map(Nbt::as_f64).collect::<Vec<_>>());
    let pos: [f64; 3] = floats("Pos").try_into().ok()?;
    if !pos.iter().all(|c| c.is_finite()) {
        return None;
    }
    let mut b = Body::new(kind, dim, pos);
    b.nbt = n.clone();
    b.vel = floats("Motion").try_into().unwrap_or([0.0; 3]);
    if let [yaw, pitch] = floats("Rotation")[..] {
        (b.yaw, b.head_yaw, b.pitch) = (yaw as f32, yaw as f32, pitch as f32);
    }
    b.on_ground = flag(n, "OnGround");
    b.fall_distance = n.f64("fall_distance").unwrap_or(0.0);
    b.portal.cooldown = n.i64("PortalCooldown").unwrap_or(0).clamp(0, 300) as i32;
    // copies of an entity (summoned from the same data) must not share its identity
    let taken = |id: &Uuid| s.worlds.iter().any(|w| w.entities.values().any(|e| e.body.uuid == *id && !e.removed));
    if let Some(id) = n.get("UUID").and_then(uuid).filter(|id| !taken(id)) {
        b.uuid = id;
    }
    let kind = match kind {
        e::ITEM => {
            let item = n.get("Item").map_or(ItemStack::EMPTY, ItemStack::from_nbt);
            if item.is_empty() {
                return None;
            }
            b.age = n.i64("Age").unwrap_or(0).clamp(0, 6000) as u32;
            b.meta.set(md::ITEM_ENTITY_DATA_ITEM, |p| p.item(&item));
            Kind::Item(ItemEntity { item, delay: n.i64("PickupDelay").unwrap_or(0).max(0) as u32, thrower: None })
        }
        e::EXPERIENCE_ORB => {
            let value = n.i64("Value").unwrap_or(1) as i32;
            b.age = n.i64("Age").unwrap_or(0).clamp(0, 6000) as u32;
            b.meta.set(md::EXPERIENCE_ORB_DATA_VALUE, |p| p.varint(value));
            Kind::Xp { value, count: n.i64("Count").unwrap_or(1).max(1) as i32 }
        }
        k if crate::devices::hanging::is_hanging(k) => Kind::Hanging(Box::new(crate::devices::hanging::Hanging::load(&mut b, n))),
        e::END_CRYSTAL => Kind::Crystal(crate::bosses::crystal::Crystal::load(&mut b, n)),
        k if vehicle::is_vehicle(k) => Kind::Vehicle(Vehicle::default()),
        k => match Mob::new(k) {
            Some(mut m) => {
                let p = b.block_pos();
                let biome = s.world(dim).chunk_at(p).map_or(gourd_data::biome::PLAINS, |c| c.biome(p.0, p.1, p.2));
                looks::randomize(&mut b, &mut m, biome, s.difficulty());
                if n.get("Health").is_some() {
                    // everything random is in the data
                    (b.equipment, m.small, m.age) = (Default::default(), false, 0);
                }
                load_mob(&mut b, &mut m, n);
                looks::sync(&mut b, &mut m);
                Kind::Mob(Box::new(m))
            }
            None => Kind::Other,
        },
    };
    let id = s.spawn(b, kind);
    crate::devices::leash::loaded(s, dim, id);
    // passengers are entities of their own from now on, except those we can't make
    let (mut riders, mut unknown) = (vec![], vec![]);
    for p in n.get("Passengers").map_or(&[][..], Nbt::as_list) {
        match spawn_nbt(s, dim, p) {
            Some(p) => riders.push(p),
            None => unknown.push(p.clone()),
        }
    }
    if let Some(b) = s.body_mut(id) {
        remove(&mut b.nbt, "Passengers");
        if !unknown.is_empty() {
            b.nbt.set("Passengers", unknown);
        }
    }
    for p in riders {
        super::mount(s, p, id);
    }
    Some(id)
}

/// The entity at the bottom of a stack of riders, if it is something that gets saved with a chunk.
fn root<'a>(w: &'a World, mut e: &'a Entity) -> &'a Entity {
    while let Some(v) = e.body.vehicle.and_then(|v| w.entities.get(&v)) {
        e = v;
    }
    e
}
fn save_with_riders(w: &World, e: &Entity) -> Option<Nbt> {
    let mut n = save(e)?;
    let mut riders = n.get("Passengers").map_or(vec![], |l| l.as_list().to_vec());
    riders.extend(e.body.passengers.iter().filter_map(|p| save_with_riders(w, w.entities.get(p)?)));
    if !riders.is_empty() {
        n.set("Passengers", riders);
    }
    Some(n)
}

impl Server {
    /// Creates the entities saved with a chunk.
    pub fn load_entities(&mut self, dim: Dim, pos: ChunkPos, list: Vec<Nbt>) {
        for n in list {
            if spawn_nbt(self, dim, &n).is_none() && n.str("id").is_some() {
                self.world_mut(dim).unknown_entities.entry(pos).or_default().push(n);
            }
        }
    }
    /// Vanilla NBT of everything that is saved with a chunk, passengers inside their vehicles. Changes nothing.
    pub fn chunk_entities(&self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        let w = self.world(dim);
        let here = w.entities.values().filter(|e| e.body.chunk() == pos && std::ptr::eq(root(w, e), *e));
        here.filter_map(|e| save_with_riders(w, e)).chain(w.unknown_entities.get(&pos).into_iter().flatten().cloned()).collect()
    }
    /// Removes the entities of a chunk that is about to be unloaded and returns them for saving.
    pub fn unload_entities(&mut self, dim: Dim, pos: ChunkPos) -> Vec<Nbt> {
        let out = self.chunk_entities(dim, pos);
        let w = self.world_mut(dim);
        // riders go with their vehicle even if they sit across the border
        let gone: Vec<EntityId> = w.entities.values().filter(|e| root(w, e).body.chunk() == pos).map(|e| e.body.id).collect();
        for id in gone {
            if let Some(e) = w.entities.get_mut(&id) {
                e.removed = true;
            }
        }
        w.unknown_entities.remove(&pos);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reload(n: &Nbt) -> Nbt {
        Nbt::read_file(&n.write_file()).unwrap()
    }

    #[test]
    fn mobs_survive_saving() {
        let (mut c, mut k) = (Body::new(e::HORSE, Dim::Overworld, [0.0; 3]), Mob::new(e::HORSE).unwrap());
        let mut b = Body::new(e::HORSE, Dim::Overworld, [1.5, 64.0, -3.5]);
        let mut m = Mob::new(e::HORSE).unwrap();
        looks::randomize(&mut b, &mut m, gourd_data::biome::PLAINS, 2);
        k.look.color = m.look.color; // horses have none
        (m.tame, m.owner, m.age, m.health) = (true, Some(Uuid::new_v4()), -500, 7.0);
        m.name = Some(gourd_protocol::Text::plain("Bella"));
        b.gear[1] = ItemStack::new(gourd_data::item::SADDLE, 1);
        let saved = reload(&save(&Entity { body: b.clone(), kind: Kind::Mob(Box::new(m.clone())), removed: false }).unwrap());
        load_mob(&mut c, &mut k, &saved);
        assert_eq!((k.tame, k.owner, k.age, k.health, k.max, &k.look), (m.tame, m.owner, m.age, m.health, m.max, &m.look));
        assert_eq!((c.gear, c.attributes, k.name.unwrap().to_plain()), (b.gear, b.attributes, "Bella".into()));
        assert_eq!(uuid(saved.get("UUID").unwrap()), Some(b.uuid));
    }
}
