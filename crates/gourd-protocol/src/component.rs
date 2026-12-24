//! Converts item components between wire bytes and the NBT form vanilla stores on disk.
//!
//! Every component is described once by a [`Shape`]; reading and writing both forms follow from it.
use crate::{ItemStack, Nbt, Packet, Reader};
use anyhow::{Context, Result, bail, ensure};
use gourd_data::{id_of, name_of, registry};
use std::sync::LazyLock;

/// Nested items (shulker boxes in shulker boxes...) deeper than this are not converted.
/// Each level takes two steps, and sixteen bundles fit into each other.
const MAX_DEPTH: usize = 64;

enum Shape {
    Unit,
    Bool,
    VarInt,
    Int,
    Float,
    Double,
    Str,
    /// Text or free-form data, which is NBT on the wire as well.
    Nbt,
    /// Packed long on the wire, int array on disk.
    Pos,
    /// Int array on disk.
    Uuid,
    /// Player profile: whole or in parts, and a skin of its own.
    Profile,
    /// Registry entry by id.
    Reg(&'static str),
    /// Registry entry by id + 1; 0 would be an inline definition, which is not supported.
    Holder(&'static str),
    Enum(&'static [&'static str]),
    List(&'static Shape),
    /// Keys are `Str` or `Reg`.
    Map(&'static Shape, &'static Shape),
    Record(&'static [Field]),
    /// `type` picks one of these records.
    Dispatch(&'static [(&'static str, &'static [Field])]),
    Item,
    /// Optional items by position on the wire, `{slot, item}` on disk.
    Slots,
    /// Registry entry plus compound on the wire, compound with `id` on disk.
    Typed(&'static str),
}
use Shape::*;

/// Name, shape, and what a missing key on disk means. An empty name merges a record into its parent.
struct Field(&'static str, Shape, Missing);

enum Missing {
    Error,
    /// Preceded by a "present" flag on the wire.
    Absent,
    Num(i32),
    EmptyList,
}
use Missing::*;

const COLORS: Shape = Enum(&[
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
]);
/// One byte, so the same as a bool on the wire.
const SKIN_MODEL: Shape = Enum(&["wide", "slim"]);
const ENCHANTMENTS: Shape = Map(&Reg("enchantment"), &VarInt);
static EFFECT_DETAILS: [Field; 6] = [
    Field("amplifier", VarInt, Num(0)),
    Field("duration", VarInt, Num(0)),
    Field("ambient", Bool, Num(0)),
    Field("show_particles", Bool, Num(1)),
    Field("show_icon", Bool, Num(1)),
    Field("hidden_effect", Record(&EFFECT_DETAILS), Absent),
];
static EFFECT: [Field; 2] = [Field("id", Reg("mob_effect"), Error), Field("", Record(&EFFECT_DETAILS), Error)];
static EXPLOSION: [Field; 5] = [
    Field("shape", Enum(&["small_ball", "large_ball", "star", "creeper", "burst"]), Error),
    Field("colors", List(&Int), EmptyList),
    Field("fade_colors", List(&Int), EmptyList),
    Field("has_trail", Bool, Num(0)),
    Field("has_twinkle", Bool, Num(0)),
];
static PAGE: [Field; 2] = [Field("raw", Str, Error), Field("filtered", Str, Absent)];
static TEXT_PAGE: [Field; 2] = [Field("raw", Nbt, Error), Field("filtered", Nbt, Absent)];
static MODIFIER: [Field; 6] = [
    Field("type", Reg("attribute"), Error),
    Field("id", Str, Error),
    Field("amount", Double, Error),
    Field("operation", Enum(&["add_value", "add_multiplied_base", "add_multiplied_total"]), Error),
    Field("slot", Enum(&["any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body", "saddle"]), Num(0)),
    Field("display", Dispatch(&[("default", &[]), ("hidden", &[]), ("override", &[Field("value", Nbt, Error)])]), Num(0)),
];

const PROPERTIES: Shape = List(&Record(&[Field("name", Str, Error), Field("value", Str, Error), Field("signature", Str, Absent)]));
static PROFILE: [Field; 3] = [Field("id", Uuid, Error), Field("name", Str, Error), Field("properties", PROPERTIES, EmptyList)];
static PARTIAL_PROFILE: [Field; 3] = [Field("name", Str, Absent), Field("id", Uuid, Absent), Field("properties", PROPERTIES, EmptyList)];
static SKIN: [Field; 4] =
    [Field("texture", Str, Absent), Field("cape", Str, Absent), Field("elytra", Str, Absent), Field("model", SKIN_MODEL, Absent)];

static SHAPES: &[(&str, Shape)] = &[
    ("custom_data", Nbt),
    ("max_stack_size", VarInt),
    ("max_damage", VarInt),
    ("damage", VarInt),
    ("unbreakable", Unit),
    ("custom_name", Nbt),
    ("minimum_attack_charge", Float),
    ("item_name", Nbt),
    ("item_model", Str),
    ("lore", List(&Nbt)),
    ("rarity", Enum(&["common", "uncommon", "rare", "epic"])),
    ("enchantments", ENCHANTMENTS),
    ("stored_enchantments", ENCHANTMENTS),
    ("attribute_modifiers", List(&Record(&MODIFIER))),
    (
        "custom_model_data",
        Record(&[
            Field("floats", List(&Float), EmptyList),
            Field("flags", List(&Bool), EmptyList),
            Field("strings", List(&Str), EmptyList),
            Field("colors", List(&Int), EmptyList),
        ]),
    ),
    (
        "tooltip_display",
        Record(&[
            Field("split_lines", Bool, Num(1)),
            Field("hide_tooltip", Bool, Num(0)),
            Field("hidden_components", List(&Reg("data_component_type")), EmptyList),
        ]),
    ),
    ("repair_cost", VarInt),
    ("enchantment_glint_override", Bool),
    ("food", Record(&[Field("nutrition", VarInt, Error), Field("saturation", Float, Error), Field("can_always_eat", Bool, Num(0))])),
    ("use_cooldown", Record(&[Field("seconds", Float, Error), Field("cooldown_group", Str, Absent)])),
    ("weapon", Record(&[Field("item_damage_per_attack", VarInt, Num(1)), Field("disable_blocking_for_seconds", Float, Num(0))])),
    ("enchantable", Record(&[Field("value", VarInt, Error)])),
    ("glider", Unit),
    ("tooltip_style", Str),
    ("dye", COLORS),
    ("dyed_color", Int),
    ("map_id", VarInt),
    ("map_decorations", Nbt),
    ("charged_projectiles", List(&Item)),
    ("bundle_contents", List(&Item)),
    (
        "potion_contents",
        Record(&[
            Field("potion", Reg("potion"), Absent),
            Field("custom_color", Int, Absent),
            Field("custom_effects", List(&Record(&EFFECT)), EmptyList),
            Field("custom_name", Str, Absent),
        ]),
    ),
    ("potion_duration_scale", Float),
    ("suspicious_stew_effects", List(&Record(&[Field("id", Reg("mob_effect"), Error), Field("duration", VarInt, Num(160))]))),
    ("writable_book_content", Record(&[Field("pages", List(&Record(&PAGE)), EmptyList)])),
    (
        "written_book_content",
        Record(&[
            Field("title", Record(&PAGE), Error),
            Field("author", Str, Error),
            Field("generation", VarInt, Num(0)),
            Field("pages", List(&Record(&TEXT_PAGE)), EmptyList),
            Field("resolved", Bool, Num(0)),
        ]),
    ),
    ("trim", Record(&[Field("material", Holder("trim_material"), Error), Field("pattern", Holder("trim_pattern"), Error)])),
    ("entity_data", Typed("entity_type")),
    ("bucket_entity_data", Nbt),
    ("block_entity_data", Typed("block_entity_type")),
    ("instrument", Holder("instrument")),
    ("ominous_bottle_amplifier", VarInt),
    ("jukebox_playable", Holder("jukebox_song")),
    (
        "lodestone_tracker",
        Record(&[Field("target", Record(&[Field("dimension", Str, Error), Field("pos", Pos, Error)]), Absent), Field("tracked", Bool, Num(1))]),
    ),
    ("firework_explosion", Record(&EXPLOSION)),
    ("fireworks", Record(&[Field("flight_duration", VarInt, Num(0)), Field("explosions", List(&Record(&EXPLOSION)), EmptyList)])),
    ("note_block_sound", Str),
    ("banner_patterns", List(&Record(&[Field("pattern", Holder("banner_pattern"), Error), Field("color", COLORS, Error)]))),
    ("base_color", COLORS),
    (
        "pot_decorations",
        Record(&[Field("back", Item, Absent), Field("left", Item, Absent), Field("right", Item, Absent), Field("front", Item, Absent)]),
    ),
    ("container", Slots),
    ("profile", Profile),
    (
        "bees",
        List(&Record(&[
            Field("entity_data", Typed("entity_type"), Error),
            Field("ticks_in_hive", VarInt, Error),
            Field("min_ticks_in_hive", VarInt, Error),
        ])),
    ),
    ("lock", Nbt),
    ("container_loot", Nbt),
    ("debug_stick_state", Nbt),
    ("recipes", Nbt),
    ("painting/variant", Holder("painting_variant")),
    ("cushion/color", COLORS),
    ("waxed", Unit),
    ("block_state", Map(&Str, &Str)),
];

/// Shapes by component id.
static BY_ID: LazyLock<Vec<Option<&'static Shape>>> =
    LazyLock::new(|| registry("data_component_type").iter().map(|n| SHAPES.iter().find(|s| s.0 == *n).map(|s| &s.1)).collect());

fn shape(component: u16) -> Option<&'static Shape> {
    BY_ID.get(component as usize).copied().flatten()
}

/// The disk form of a component, `None` if it is malformed or of a kind that is only known in wire form.
pub fn to_nbt(component: u16, wire: &[u8]) -> Option<Nbt> {
    let mut r = Reader::new(wire);
    let n = decode(shape(component)?, &mut r, 0).ok()?;
    r.data.is_empty().then_some(n)
}
/// The wire form of a component given as NBT, `None` if it is invalid or unsupported.
pub fn from_nbt(component: u16, nbt: &Nbt) -> Option<Vec<u8>> {
    nbt_to_wire(component, nbt, 0)
}
fn nbt_to_wire(component: u16, nbt: &Nbt, depth: usize) -> Option<Vec<u8>> {
    encode(shape(component)?, nbt, Packet::raw(), depth).ok().map(|p| p.buf)
}

fn full_name(reg: &str, id: usize) -> Result<String> {
    Ok(format!("minecraft:{}", registry(reg).get(id).context("unknown registry entry")?))
}
/// A count that can't make us allocate more than the packet could hold.
fn count(r: &mut Reader) -> Result<usize> {
    r.len(r.data.len())
}

fn decode(s: &Shape, r: &mut Reader, depth: usize) -> Result<Nbt> {
    ensure!(depth < MAX_DEPTH, "nested too deep");
    Ok(match s {
        Unit => Nbt::Compound(vec![]),
        Bool => r.bool()?.into(),
        VarInt => r.varint()?.into(),
        Int => r.i32()?.into(),
        Float => r.f32()?.into(),
        Double => r.f64()?.into(),
        Str => r.string(32767)?.into(),
        Shape::Nbt => Nbt::read_network(r)?.context("empty tag")?,
        Pos => {
            let (x, y, z) = r.pos()?;
            vec![x, y, z].into()
        }
        Uuid => {
            let id = r.uuid()?.as_u128();
            (0..4).map(|i| (id >> (96 - i * 32)) as i32).collect::<Vec<_>>().into()
        }
        Profile => {
            let mut out = vec![];
            decode_fields(if r.bool()? { &PROFILE } else { &PARTIAL_PROFILE }, r, depth, &mut out)?;
            decode_fields(&SKIN, r, depth, &mut out)?;
            Nbt::Compound(out)
        }
        Reg(reg) => {
            let id = r.varint()?;
            full_name(reg, id as usize)?.into()
        }
        Holder(reg) => {
            let id = r.varint()?;
            ensure!(id > 0, "inline definition");
            full_name(reg, id as usize - 1)?.into()
        }
        Enum(names) => (*names.get(r.varint()? as usize).context("bad enum value")?).into(),
        List(e) => (0..count(r)?).map(|_| decode(e, r, depth + 1)).collect::<Result<Vec<_>>>()?.into(),
        Map(k, v) => {
            let mut out = vec![];
            for _ in 0..count(r)? {
                let Nbt::String(key) = decode(k, r, depth)? else { bail!("bad map key") };
                out.push((key, decode(v, r, depth + 1)?));
            }
            Nbt::Compound(out)
        }
        Record(fields) => {
            let mut out = vec![];
            decode_fields(fields, r, depth, &mut out)?;
            Nbt::Compound(out)
        }
        Dispatch(kinds) => {
            let (name, fields) = kinds.get(r.varint()? as usize).context("bad type")?;
            let mut out = vec![("type".to_owned(), Nbt::from(*name))];
            decode_fields(fields, r, depth, &mut out)?;
            Nbt::Compound(out)
        }
        Item => decode_template(r, depth)?,
        Slots => {
            let mut out = vec![];
            for slot in 0..count(r)? {
                if let Some(i) = r.option(|r| decode_template(r, depth))? {
                    out.push(crate::compound! { "slot" => slot as i32, "item" => i });
                }
            }
            out.into()
        }
        Typed(reg) => {
            let id = r.varint()?;
            let name = full_name(reg, id as usize)?;
            let mut n = Nbt::read_network(r)?.context("empty tag")?;
            n.set("id", name);
            n
        }
    })
}
fn decode_fields(fields: &[Field], r: &mut Reader, depth: usize, out: &mut Vec<(String, Nbt)>) -> Result<()> {
    for Field(name, shape, missing) in fields {
        if matches!(missing, Absent) && !r.bool()? {
            continue;
        }
        match decode(shape, r, depth + 1)? {
            Nbt::Compound(inner) if name.is_empty() => out.extend(inner),
            v => out.push((name.to_string(), v)),
        }
    }
    Ok(())
}
/// The item form used inside components: id first, then count and components without length prefixes.
fn decode_template(r: &mut Reader, depth: usize) -> Result<Nbt> {
    let (id, amount) = (full_name("item", r.varint()? as usize)?, r.varint()?);
    let (added, removed) = (count(r)?, count(r)?);
    let mut components = vec![];
    for _ in 0..added {
        let c = r.varint()?;
        // only by decoding the value can we tell where it ends
        let shape = shape(c as u16).context("component of unknown length")?;
        components.push((full_name("data_component_type", c as usize)?, decode(shape, r, depth + 1)?));
    }
    for _ in 0..removed {
        components.push((format!("!{}", full_name("data_component_type", r.varint()? as usize)?), Nbt::Compound(vec![])));
    }
    let mut n = crate::compound! { "id" => id, "count" => amount };
    if !components.is_empty() {
        n.set("components", Nbt::Compound(components));
    }
    Ok(n)
}

fn encode(s: &Shape, n: &Nbt, p: Packet, depth: usize) -> Result<Packet> {
    ensure!(depth < MAX_DEPTH, "nested too deep");
    let int = || n.as_i64().map(|v| v as i32).context("number expected");
    let text = || n.as_str().context("string expected");
    let reg = |reg: &str| id_of(reg, text()?).context("unknown registry entry");
    Ok(match s {
        Unit => p,
        Bool => p.bool(int()? != 0),
        VarInt => p.varint(int()?),
        Int => match n {
            // colours may also be written as three fractions
            Nbt::List(l) if l.len() == 3 => p.i32(l.iter().fold(0xFF, |c, v| c << 8 | (v.as_f64().unwrap_or(0.0) * 255.0) as u8 as i32)),
            _ => p.i32(int()?),
        },
        Float => p.f32(n.as_f64().context("number expected")? as f32),
        Double => p.f64(n.as_f64().context("number expected")?),
        Str => p.string(text()?),
        Shape::Nbt => p.nbt(n),
        Pos => match n {
            Nbt::IntArray(v) if v.len() == 3 => p.pos((v[0], v[1], v[2])),
            _ => bail!("position expected"),
        },
        Uuid => match n {
            Nbt::IntArray(v) if v.len() == 4 => p.uuid(uuid::Uuid::from_u128(v.iter().fold(0, |id, v| id << 32 | *v as u32 as u128))),
            _ => bail!("uuid expected"),
        },
        Profile => {
            // a bare string is a name
            let named = n.as_str().map(|s| crate::compound! { "name" => s });
            let n = named.as_ref().unwrap_or(n);
            let whole = n.get("id").is_some() && n.get("name").is_some();
            let p = encode_fields(if whole { &PROFILE } else { &PARTIAL_PROFILE }, n, p.bool(whole), depth)?;
            encode_fields(&SKIN, n, p, depth)?
        }
        Reg(r) => p.varint(reg(r)? as i32),
        Holder(r) => p.varint(reg(r)? as i32 + 1),
        Enum(names) => {
            let v = text()?;
            p.varint(names.iter().position(|e| *e == v).context("unknown value")? as i32)
        }
        List(e) => {
            // numbers may be stored as arrays
            let ints: Vec<Nbt>;
            let l = match n {
                Nbt::IntArray(a) => {
                    ints = a.iter().map(|v| Nbt::Int(*v)).collect();
                    &ints
                }
                Nbt::List(l) => l,
                _ => bail!("list expected"),
            };
            l.iter().try_fold(p.varint(l.len() as i32), |p, v| encode(e, v, p, depth + 1))?
        }
        Map(k, v) => {
            let Nbt::Compound(c) = n else { bail!("compound expected") };
            c.iter()
                .try_fold(p.varint(c.len() as i32), |p, (key, value)| encode(v, value, encode(k, &Nbt::from(key.as_str()), p, depth)?, depth + 1))?
        }
        Record(fields) => {
            // vanilla allows the bare first value instead of the whole record, e.g. `potion_contents: "minecraft:water"`
            let first = fields.first().map_or("", |f| f.0);
            if n.as_str().is_some() || first == "raw" && n.get(first).is_none() {
                encode_fields(fields, &Nbt::Compound(vec![(first.to_owned(), n.clone())]), p, depth)?
            } else {
                encode_fields(fields, n, p, depth)?
            }
        }
        Dispatch(kinds) => {
            let t = n.str("type").context("type expected")?;
            let i = kinds.iter().position(|k| k.0 == t).context("unknown type")?;
            encode_fields(kinds[i].1, n, p.varint(i as i32), depth)?
        }
        Item => encode_template(&ItemStack::from_nbt_at(n, depth + 1), p),
        Slots => {
            let mut slots: Vec<ItemStack> = vec![];
            for e in n.as_list() {
                let i = e.i64("slot").and_then(|s| u8::try_from(s).ok()).context("bad slot")? as usize;
                slots.resize(slots.len().max(i + 1), ItemStack::EMPTY);
                slots[i] = ItemStack::from_nbt_at(e.get("item").context("item expected")?, depth + 1);
            }
            p.list(slots.iter(), |p, s| p.option((!s.is_empty()).then_some(s), |p, s| encode_template(s, p)))
        }
        Typed(r) => {
            let id = n.str("id").and_then(|i| id_of(r, i)).context("unknown type")?;
            let Nbt::Compound(c) = n else { bail!("compound expected") };
            p.varint(id as i32).nbt(&Nbt::Compound(c.iter().filter(|(k, _)| k != "id").cloned().collect()))
        }
    })
}
fn encode_fields(fields: &[Field], n: &Nbt, mut p: Packet, depth: usize) -> Result<Packet> {
    ensure!(matches!(n, Nbt::Compound(_)), "compound expected");
    for Field(name, shape, missing) in fields {
        let value = if name.is_empty() { Some(n) } else { n.get(name) };
        p = match (value, missing) {
            (Some(v), Absent) => encode(shape, v, p.bool(true), depth + 1)?,
            (Some(v), _) => encode(shape, v, p, depth + 1)?,
            (None, Absent) => p.bool(false),
            (None, EmptyList) => p.varint(0),
            (None, Num(d)) => match shape {
                Enum(_) | Dispatch(_) => p.varint(*d),
                _ => encode(shape, &Nbt::Int(*d), p, depth + 1)?,
            },
            (None, Error) => bail!("{name} is missing"),
        };
    }
    Ok(p)
}
fn encode_template(s: &ItemStack, p: Packet) -> Packet {
    let c = &s.components;
    let p = p.varint(s.id as i32).varint(s.count).varint(c.added.len() as i32).varint(c.removed.len() as i32);
    let p = c.added.iter().fold(p, |p, (id, v)| p.varint(*id as i32).bytes(v));
    c.removed.iter().fold(p, |p, id| p.varint(*id as i32))
}

impl Packet {
    /// An item that can't be empty, as in particles.
    pub fn item_template(self, s: &ItemStack) -> Self {
        encode_template(s, self)
    }
}

/// Key for components that have no known disk form: name -> wire bytes. Vanilla ignores it.
const RAW_KEY: &str = "gourd:components";

impl ItemStack {
    /// Vanilla's item NBT: `{id, count, components}`. An empty stack is an empty compound.
    pub fn to_nbt(&self) -> Nbt {
        if self.is_empty() {
            return Nbt::Compound(vec![]);
        }
        let mut n = crate::compound! { "id" => format!("minecraft:{}", self.name()), "count" => self.count };
        let (mut known, mut raw) = (vec![], vec![]);
        for (id, wire) in &self.components.added {
            let name = format!("minecraft:{}", name_of("data_component_type", *id));
            match to_nbt(*id, wire) {
                Some(v) => known.push((name, v)),
                None => raw.push((name, Nbt::ByteArray(wire.clone()))),
            }
        }
        for id in &self.components.removed {
            known.push((format!("!minecraft:{}", name_of("data_component_type", *id)), Nbt::Compound(vec![])));
        }
        for (key, list) in [("components", known), (RAW_KEY, raw)] {
            if !list.is_empty() {
                n.set(key, Nbt::Compound(list));
            }
        }
        n
    }
    /// Reads vanilla's item NBT. Unknown items become empty, unknown components are left out.
    pub fn from_nbt(n: &Nbt) -> ItemStack {
        Self::from_nbt_at(n, 0)
    }
    fn from_nbt_at(n: &Nbt, depth: usize) -> ItemStack {
        // a bare id is allowed in places
        let Some(id) = n.as_str().or(n.str("id")).and_then(|i| id_of("item", i)) else { return Self::EMPTY };
        let count = n.i64("count").unwrap_or(1).clamp(0, 99) as i32;
        let mut s = ItemStack::new(id, count);
        if s.is_empty() {
            return Self::EMPTY;
        }
        if let Some(Nbt::Compound(c)) = n.get("components") {
            for (name, v) in c {
                let (removed, name) = name.strip_prefix('!').map_or((false, &name[..]), |n| (true, n));
                let Some(id) = id_of("data_component_type", name) else { continue };
                if removed {
                    s.components.removed.push(id);
                } else if let Some(wire) = nbt_to_wire(id, v, depth) {
                    s.components.added.push((id, wire));
                }
            }
        }
        if let Some(Nbt::Compound(c)) = n.get(RAW_KEY) {
            for (name, v) in c {
                if let (Some(id), Nbt::ByteArray(b)) = (id_of("data_component_type", name), v) {
                    s.components.added.push((id, b.clone()));
                }
            }
        }
        s.components.added.sort();
        s.components.removed.sort();
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compound;
    use gourd_data::{component, item};

    fn round_trip(components: Nbt) -> ItemStack {
        let n = compound! { "id" => "minecraft:diamond_sword", "count" => 1, "components" => components };
        let s = ItemStack::from_nbt(&n);
        assert_eq!(s.to_nbt(), n);
        assert_eq!(ItemStack::from_nbt(&Nbt::read_file(&n.write_file()).unwrap()), s);
        s
    }

    #[test]
    fn typed_components() {
        let mut s = ItemStack::new(item::DIAMOND_SWORD, 1);
        s.set_damage(7);
        assert_eq!(s.to_nbt().get("components").unwrap().i64("minecraft:damage"), Some(7));
        let s = round_trip(compound! {
            "minecraft:damage" => 300,
            "minecraft:unbreakable" => Nbt::Compound(vec![]),
            "minecraft:custom_name" => compound! { "text" => "Hi", "color" => "red" },
            "minecraft:lore" => vec![Nbt::from("a"), compound! { "text" => "b" }],
            "minecraft:enchantments" => compound! { "minecraft:sharpness" => 5, "minecraft:unbreaking" => 3 },
            "!minecraft:tool" => Nbt::Compound(vec![]),
        });
        assert_eq!(s.damage(), 300);
        assert_eq!(s.components.removed, [component::TOOL]);
    }

    #[test]
    fn nested_and_optional() {
        let sword = compound! { "id" => "minecraft:iron_sword", "count" => 1, "components" => compound! { "minecraft:damage" => 3 } };
        round_trip(compound! {
            "minecraft:custom_data" => compound! { "shop" => vec![1i64, 2] },
            "minecraft:dyed_color" => 0x112233,
            "minecraft:potion_contents" => compound! {
                "potion" => "minecraft:thick",
                "custom_effects" => vec![compound! {
                    "id" => "minecraft:haste", "amplifier" => 1, "duration" => 200, "ambient" => false, "show_particles" => true, "show_icon" => true
                }],
            },
            "minecraft:trim" => compound! { "material" => "minecraft:amethyst", "pattern" => "minecraft:dune" },
            "minecraft:lodestone_tracker" =>
                compound! { "target" => compound! { "dimension" => "minecraft:overworld", "pos" => vec![1, -5, 9] }, "tracked" => true },
            "minecraft:container" => vec![compound! { "slot" => 4, "item" => sword }],
        });
        let short = compound! { "id" => "potion", "components" => compound! { "minecraft:potion_contents" => "minecraft:thick" } };
        let s = ItemStack::from_nbt(&short);
        assert_eq!(s.count, 1);
        assert_eq!(s.to_nbt().get("components").unwrap().get("minecraft:potion_contents").unwrap().str("potion"), Some("minecraft:thick"));
    }

    #[test]
    fn unknown_bytes_survive() {
        let mut s = ItemStack::new(item::STONE, 3);
        s.components.added = vec![(component::DAMAGE, vec![]), (component::PROFILE, vec![1, 2, 3])];
        s.components.added.sort();
        assert_eq!(ItemStack::from_nbt(&s.to_nbt()), s);
        assert!(ItemStack::from_nbt(&compound! { "id" => "mod:thing", "count" => 1 }).is_empty());
        assert!(ItemStack::from_nbt(&ItemStack::EMPTY.to_nbt()).is_empty());
        // a claimed list of two billion entries must not allocate
        assert_eq!(to_nbt(component::LORE, &[255, 255, 255, 255, 7]), None);
    }
}
