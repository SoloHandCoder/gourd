//! Static Minecraft data: blocks, states, items, entities, registries, tags.
//!
//! Two sources: `tables/*.json` has what only the running official server knows, see `tools/extract`. Everything that is
//! in Mojang's files is downloaded and prepared once on every computer, see [`setup`] and [`ready`]. Tables are parsed on
//! first use.
pub mod download;
mod extra;
mod generated;
mod prepare;
mod store;
mod zip;
pub use extra::*;
pub use generated::*;
pub use store::{EULA, FOLDER_VARIABLE, SERVER_SIZE, Step, cache_folder, official_server, prepared, ready, setup, shared_folder, tidy};
pub use zip::unzip;

/// Hash tables for keys that nobody can choose to make them slow: positions, ids, names from the data. Several times
/// faster than the standard ones; use those for text from clients. The order is not random: don't pick "any" by it.
pub mod fast {
    pub type HashMap<K, V> = std::collections::HashMap<K, V, rustc_hash::FxBuildHasher>;
    pub type HashSet<K> = std::collections::HashSet<K, rustc_hash::FxBuildHasher>;
    /// The same as `v.floor() as i32`, which is a function call on processors without a promise of SSE 4.1.
    #[inline(always)]
    pub fn floor(v: f64) -> i32 {
        let i = v as i32;
        i.saturating_sub((i as f64 > v) as i32)
    }
    #[test]
    fn floors() {
        let edges = [0.0, -0.0, 0.5, -0.5, 1.0, -1.0, -1e-300, 2147483646.5, 2147483647.5, -2147483648.0, -2147483648.5, 1e300, -1e300];
        for v in edges.into_iter().chain([f64::NAN, f64::INFINITY, f64::NEG_INFINITY]).chain((-999..999).map(|i| i as f64 * 0.37)) {
            assert_eq!(floor(v), v.floor() as i32, "{v}");
        }
    }
}

use crate::fast::HashMap;
use serde_json::Value;
use std::sync::LazyLock;

/// A block state id, as used on the wire.
pub type State = u16;

/// The text of a file in `tables/`.
macro_rules! table {
    ($file:literal) => {
        include_str!(concat!("../tables/", $file))
    };
}
pub(crate) use table;
pub(crate) const STATIC_REGISTRIES: &str = table!("registries.json");

macro_rules! json {
    ($(#[$m:meta])* $name:ident, table $file:literal) => {
        $(#[$m])*
        pub static $name: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(table!($file)).expect($file));
    };
    ($(#[$m:meta])* $name:ident, $part:literal) => {
        $(#[$m])*
        pub static $name: LazyLock<Value> = LazyLock::new(|| store::json($part));
    };
}
json!(
    /// Every recipe, by id without namespace.
    RECIPES,
    "recipes"
);
json!(
    /// Every advancement, by id without namespace (`story/root`).
    ADVANCEMENTS,
    "advancements"
);
json!(
    /// Every loot table, by path (`blocks/stone`, `entities/zombie`, `chests/...`).
    LOOT_TABLES,
    "loot_tables"
);
json!(
    /// Names of things only the server knows, by kind: `structure` (with `#tags`), `template_pool`, `feature`.
    NAMES,
    "names"
);
json!(
    /// English texts by translation key, for what the server prints itself.
    LANG,
    "lang"
);
json!(
    /// Default components of every item, by item name.
    ITEM_COMPONENTS,
    table "items.json"
);
json!(
    /// What dispensers do with items, by the name in the item's `dispense_behavior` component.
    DISPENSE_BEHAVIORS,
    "dispense_behaviors"
);
json!(DAMAGE_TYPES, "damage_types");
json!(ENCHANTMENTS, "enchantments");
json!(BIOMES, "biomes");
json!(
    /// Villager trades: profession -> levels -> [offers to pick, [trades]].
    TRADES,
    "trades"
);
json!(
    /// Animal variants: registry -> variant -> biome (tag) it spawns in, null for everywhere.
    VARIANTS,
    "variants"
);
json!(DIMENSION_TYPES, "dimension_types");
json!(
    /// Details of jukebox songs, goat horn instruments, paintings and trial spawners, by registry and name.
    DEVICES,
    "devices"
);
json!(
    /// Which climate belongs to which biome: numbers from the code of the official server.
    CLIMATE,
    table "climate.json"
);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// Bits of [`StateInfo::flags`].
pub mod flag {
    pub const AIR: u16 = 1;
    pub const REPLACEABLE: u16 = 1 << 1;
    pub const SOLID: u16 = 1 << 2;
    pub const PROPAGATES_SKY: u16 = 1 << 3;
    pub const SHAPE_OCCLUDES_LIGHT: u16 = 1 << 4;
    pub const CAN_OCCLUDE: u16 = 1 << 5;
    pub const RANDOM_TICKS: u16 = 1 << 6;
    pub const LAVA_IGNITES: u16 = 1 << 7;
    pub const REDSTONE_CONDUCTOR: u16 = 1 << 8;
    pub const FULL_COLLISION: u16 = 1 << 9;
    pub const BLOCK_ENTITY: u16 = 1 << 10;
    pub const SUFFOCATING: u16 = 1 << 11;
    pub const SIGNAL_SOURCE: u16 = 1 << 12;
    pub const ANALOG_OUTPUT: u16 = 1 << 13;
}

#[derive(Clone, Copy, Debug)]
pub struct StateInfo {
    pub block: u16,
    /// See [`flag`].
    pub flags: u16,
    /// Light emitted, 0-15.
    pub light: u8,
    /// Light lost when passing through, 0-15.
    pub dampening: u8,
    /// Shape ids, see [`shape`].
    pub collision: u16,
    pub outline: u16,
    pub occlusion: u16,
    /// kind (0 none, 1 water, 2 lava) | source << 2 | amount << 3 | falling << 7
    pub fluid: u8,
    /// Sturdy faces, 6 bits (down up north south west east) for each of: full, center, rigid.
    pub sturdy: u32,
}

impl StateInfo {
    pub fn is(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
    pub fn fluid_kind(&self) -> u8 {
        self.fluid & 3
    }
    pub fn fluid_source(&self) -> bool {
        self.fluid & 4 != 0
    }
    pub fn fluid_amount(&self) -> u8 {
        self.fluid >> 3 & 15
    }
    pub fn fluid_falling(&self) -> bool {
        self.fluid & 128 != 0
    }
    /// Is the face (0-5: down up north south west east) fully solid?
    pub fn face_sturdy(&self, face: usize) -> bool {
        self.sturdy >> face & 1 != 0
    }
}

#[derive(Debug)]
pub struct Property {
    pub name: &'static str,
    pub values: Vec<&'static str>,
}

#[derive(Debug)]
pub struct Block {
    pub id: u16,
    pub name: &'static str,
    /// Vanilla behaviour class, e.g. `DoorBlock`. Handy to pick a behaviour for a family of blocks.
    pub class: &'static str,
    /// Item id of this block, 0 (air) if it has none.
    pub item: u16,
    pub props: Vec<Property>,
    pub first: State,
    pub states: u16,
    pub default: State,
    /// -1 is unbreakable.
    pub hardness: f32,
    pub resistance: f32,
    pub friction: f32,
    pub speed: f32,
    pub jump: f32,
    pub requires_tool: bool,
    pub push: &'static str,
    /// Loot table path, empty when it drops nothing.
    pub loot: &'static str,
}

struct Blocks {
    blocks: Vec<Block>,
    states: Vec<StateInfo>,
    shapes: Vec<Vec<Aabb>>,
    names: HashMap<&'static str, u16>,
}

fn leak(v: &Value) -> &'static str {
    Box::leak(v.as_str().unwrap().to_owned().into_boxed_str())
}

static TABLE: LazyLock<Blocks> = LazyLock::new(|| {
    let root: Value = serde_json::from_str(table!("blocks.json")).expect("blocks.json");
    let mut t = Blocks { blocks: vec![], states: vec![], shapes: vec![], names: HashMap::default() };
    for s in root["shapes"].as_array().unwrap() {
        let n: Vec<f64> = s.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        t.shapes.push(n.chunks(6).map(|c| Aabb { min: [c[0], c[1], c[2]], max: [c[3], c[4], c[5]] }).collect());
    }
    for (id, b) in root["blocks"].as_array().unwrap().iter().enumerate() {
        let num = |k: &str| b[k].as_u64().unwrap() as u16;
        let f = |k: &str| b[k].as_f64().unwrap() as f32;
        let props: Vec<Property> = b["props"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let p = p.as_array().unwrap();
                Property { name: leak(&p[0]), values: p[1..].iter().map(leak).collect() }
            })
            .collect();
        let states = props.iter().map(|p| p.values.len()).product::<usize>();
        let block = Block {
            id: id as u16,
            name: leak(&b["name"]),
            class: leak(&b["class"]),
            item: num("item"),
            props,
            first: num("first"),
            states: states as u16,
            default: num("default"),
            hardness: f("hardness"),
            resistance: f("resistance"),
            friction: f("friction"),
            speed: f("speed"),
            jump: f("jump"),
            requires_tool: b["tool"].as_bool().unwrap(),
            push: leak(&b["push"]),
            loot: leak(&b["loot"]),
        };
        assert_eq!(t.states.len(), block.first as usize);
        for i in 0..states {
            // a single value means it is the same for every state
            let at = |k: &str| {
                let a = b[k].as_array().unwrap();
                a[if a.len() == 1 { 0 } else { i }].as_u64().unwrap()
            };
            t.states.push(StateInfo {
                block: id as u16,
                flags: at("flags") as u16,
                light: at("light") as u8,
                dampening: at("damp") as u8,
                collision: at("collision") as u16,
                outline: at("outline") as u16,
                occlusion: at("occlusion") as u16,
                fluid: at("fluid") as u8,
                sturdy: at("sturdy") as u32,
            });
        }
        t.names.insert(block.name, id as u16);
        t.blocks.push(block);
    }
    t
});

pub fn blocks() -> &'static [Block] {
    &TABLE.blocks
}
pub fn block(id: u16) -> &'static Block {
    &TABLE.blocks[id as usize]
}
pub fn state_count() -> usize {
    TABLE.states.len()
}
/// Per-state facts. Unknown ids are treated as air.
#[inline]
pub fn info(state: State) -> &'static StateInfo {
    let s = &TABLE.states;
    s.get(state as usize).unwrap_or(&s[0])
}
pub fn block_of(state: State) -> &'static Block {
    block(info(state).block)
}
/// The boxes of a shape id from [`StateInfo`], in block-local coordinates.
pub fn shape(id: u16) -> &'static [Aabb] {
    &TABLE.shapes[id as usize]
}
/// Looks a block up by name; the `minecraft:` namespace is optional.
pub fn block_by_name(name: &str) -> Option<&'static Block> {
    TABLE.names.get(strip_ns(name)).map(|&i| block(i))
}
/// Colour id of a block on maps, 0 for blocks that don't show.
pub fn map_color(state: State) -> u8 {
    static T: LazyLock<Vec<u8>> = LazyLock::new(|| {
        let v: Vec<Value> = serde_json::from_str(table!("map_colors.json")).expect("map_colors.json");
        let one = |v: &Value| v.as_u64().unwrap() as u8;
        let states = |(b, v): (&Block, &Value)| match v {
            Value::Array(a) => a.iter().map(one).collect(),
            v => vec![one(v); b.states as usize],
        };
        blocks().iter().zip(&v).flat_map(states).collect()
    });
    T.get(state as usize).copied().unwrap_or(0)
}
/// Which note block sound a block makes, such as `harp`.
pub fn instrument(state: State) -> &'static str {
    static T: LazyLock<HashMap<u16, &'static str>> = LazyLock::new(|| {
        let v: Value = serde_json::from_str(table!("instruments.json")).expect("instruments.json");
        let mut m = HashMap::default();
        for (instrument, names) in v.as_object().unwrap() {
            let instrument: &'static str = Box::leak(instrument.clone().into_boxed_str());
            m.extend(names.as_array().unwrap().iter().filter_map(|n| Some((block_by_name(n.as_str()?)?.id, instrument))));
        }
        m
    });
    T.get(&info(state).block).copied().unwrap_or("harp")
}
pub fn strip_ns(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Value of a property of this state, e.g. `prop(s, "facing") == Some("north")`.
pub fn prop(state: State, name: &str) -> Option<&'static str> {
    let b = block_of(state);
    let mut i = (state - b.first) as usize;
    for p in b.props.iter().rev() {
        let n = p.values.len();
        if p.name == name {
            return Some(p.values[i % n]);
        }
        i /= n;
    }
    None
}
/// True when the boolean property is set.
pub fn prop_on(state: State, name: &str) -> bool {
    prop(state, name) == Some("true")
}
/// Numeric property, 0 when missing.
pub fn prop_int(state: State, name: &str) -> i32 {
    prop(state, name).and_then(|v| v.parse().ok()).unwrap_or(0)
}
/// The state with one property changed. Unknown properties or values leave it unchanged.
pub fn with(state: State, name: &str, value: &str) -> State {
    let b = block_of(state);
    let mut stride = 1usize;
    let i = (state - b.first) as usize;
    for p in b.props.iter().rev() {
        let n = p.values.len();
        if p.name == name {
            let Some(v) = p.values.iter().position(|x| *x == value) else { return state };
            let old = i / stride % n;
            return b.first + (i + v * stride - old * stride) as State;
        }
        stride *= n;
    }
    state
}
/// Parses `stone` or `minecraft:oak_log[axis=x]`.
pub fn parse_state(text: &str) -> Option<State> {
    let (name, props) = match text.split_once('[') {
        Some((n, p)) => (n, p.strip_suffix(']')?),
        None => (text, ""),
    };
    let b = block_by_name(name)?;
    let mut s = b.default;
    for kv in props.split(',').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=')?;
        let p = b.props.iter().find(|p| p.name == k.trim())?;
        p.values.iter().find(|x| **x == v.trim())?;
        s = with(s, k.trim(), v.trim());
    }
    Some(s)
}
/// The inverse of [`parse_state`], always listing every property.
pub fn state_string(state: State) -> String {
    let b = block_of(state);
    let mut out = format!("minecraft:{}", b.name);
    if !b.props.is_empty() {
        let p: Vec<String> = b.props.iter().map(|p| format!("{}={}", p.name, prop(state, p.name).unwrap())).collect();
        out += &format!("[{}]", p.join(","));
    }
    out
}

struct Registry {
    names: Vec<&'static str>,
    ids: HashMap<&'static str, u16>,
}
struct Registries {
    all: HashMap<&'static str, Registry>,
    synced: Vec<&'static str>,
}
static REGISTRIES: LazyLock<Registries> = LazyLock::new(|| {
    let mut r = Registries { all: HashMap::default(), synced: vec![] };
    let fixed: Value = serde_json::from_str(STATIC_REGISTRIES).expect("registries.json");
    for (all, synced) in [(fixed, false), (store::json("registries"), true)] {
        for (k, v) in all.as_object().unwrap() {
            let key: &'static str = Box::leak(k.clone().into_boxed_str());
            let names: Vec<&'static str> = v.as_array().unwrap().iter().map(leak).collect();
            let ids = names.iter().enumerate().map(|(i, n)| (*n, i as u16)).collect();
            r.all.insert(key, Registry { names, ids });
            if synced {
                r.synced.push(key);
            }
        }
    }
    r
});
/// Entry names of a registry in id order, e.g. `registry("item")`, `registry("worldgen/biome")`.
pub fn registry(name: &str) -> &'static [&'static str] {
    REGISTRIES.all.get(name).map_or(&[], |r| &r.names)
}
pub fn id_of(registry: &str, name: &str) -> Option<u16> {
    REGISTRIES.all.get(registry)?.ids.get(strip_ns(name)).copied()
}
pub fn name_of(registry: &str, id: u16) -> &'static str {
    self::registry(registry).get(id as usize).copied().unwrap_or("")
}
/// Registries that must be sent to the client during configuration.
pub fn synced_registries() -> &'static [&'static str] {
    &REGISTRIES.synced
}

pub type Tags = HashMap<String, Vec<u16>>;
/// registry -> tag -> ids
pub static TAGS: LazyLock<HashMap<String, Tags>> = LazyLock::new(|| {
    let v = store::json("tags");
    let ids = |v: &Value| v.as_array().unwrap().iter().map(|i| i.as_u64().unwrap() as u16).collect();
    let tags = |v: &Value| v.as_object().unwrap().iter().map(|(k, v)| (k.clone(), ids(v))).collect();
    v.as_object().unwrap().iter().map(|(k, v)| (k.clone(), tags(v))).collect()
});
/// All ids in a tag; `#` and namespace are optional.
pub fn tag(registry: &str, tag: &str) -> &'static [u16] {
    let tag = strip_ns(tag.strip_prefix('#').unwrap_or(tag));
    TAGS.get(registry).and_then(|t| t.get(tag)).map_or(&[], |v| v)
}
pub fn in_tag(registry: &str, tag: &str, id: u16) -> bool {
    /// One bit per id: some tags are long and asked about for every block or mob.
    static BITS: LazyLock<HashMap<&str, HashMap<&str, Vec<u64>>>> = LazyLock::new(|| {
        let bits = |ids: &Vec<u16>| {
            let mut b = vec![0u64; ids.iter().max().map_or(0, |m| *m as usize / 64 + 1)];
            ids.iter().for_each(|i| b[*i as usize / 64] |= 1 << (i % 64));
            b
        };
        TAGS.iter().map(|(r, tags)| (&r[..], tags.iter().map(|(t, ids)| (&t[..], bits(ids))).collect())).collect()
    });
    let tag = strip_ns(tag.strip_prefix('#').unwrap_or(tag));
    let bits = BITS.get(registry).and_then(|t| t.get(tag));
    bits.and_then(|b| b.get(id as usize / 64)).is_some_and(|w| w >> (id % 64) & 1 == 1)
}
pub fn block_in_tag(state: State, tag: &str) -> bool {
    in_tag("block", tag, info(state).block)
}

#[derive(Debug)]
pub struct Entity {
    pub id: u16,
    pub name: &'static str,
    pub class: &'static str,
    /// Class hierarchy, most specific first.
    pub supers: Vec<&'static str>,
    /// Has `Mob` among them.
    pub mob: bool,
    pub width: f64,
    pub height: f64,
    pub eye: f64,
    /// `monster`, `creature`, `ambient`, `water_creature`, `misc`...
    pub category: &'static str,
    pub fire_immune: bool,
    /// Tracking range in chunks and update interval in ticks.
    pub range: i32,
    pub interval: i32,
    pub loot: &'static str,
    pub attributes: HashMap<&'static str, f64>,
}
static ENTITIES: LazyLock<Vec<Entity>> = LazyLock::new(|| {
    let v: Value = serde_json::from_str(table!("entities.json")).expect("entities.json");
    v.as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, e)| Entity {
            id: i as u16,
            name: leak(&e["name"]),
            class: leak(&e["class"]),
            supers: e["supers"].as_array().unwrap().iter().map(leak).collect(),
            mob: e["supers"].as_array().unwrap().iter().any(|s| s == "Mob"),
            width: e["width"].as_f64().unwrap(),
            height: e["height"].as_f64().unwrap(),
            eye: e["eye"].as_f64().unwrap(),
            category: leak(&e["category"]),
            fire_immune: e["fire_immune"].as_bool().unwrap(),
            range: e["range"].as_i64().unwrap() as i32,
            interval: e["interval"].as_i64().unwrap() as i32,
            loot: leak(&e["loot"]),
            attributes: e["attributes"]
                .as_object()
                .map_or_else(HashMap::default, |o| o.iter().map(|(k, v)| (&*Box::leak(k.clone().into_boxed_str()), v.as_f64().unwrap())).collect()),
        })
        .collect()
});
pub fn entity_types() -> &'static [Entity] {
    &ENTITIES
}
pub fn entity_type(id: u16) -> &'static Entity {
    &ENTITIES[id as usize]
}

/// Default components of an item.
pub fn item_components(id: u16) -> &'static Value {
    &ITEM_COMPONENTS[name_of("item", id)]
}
pub fn max_stack(id: u16) -> u8 {
    static T: LazyLock<Vec<u8>> =
        LazyLock::new(|| (0..registry("item").len()).map(|i| item_components(i as u16)["max_stack_size"].as_u64().unwrap_or(64) as u8).collect());
    T.get(id as usize).copied().unwrap_or(64)
}
/// The block an item places, if any (same name, or the few exceptions like seeds and redstone).
pub fn block_for_item(item: u16) -> Option<&'static Block> {
    static T: LazyLock<HashMap<u16, u16>> = LazyLock::new(|| {
        let mut m = HashMap::default();
        for b in blocks().iter().filter(|b| b.item != 0) {
            // wall variants share the item of the floor block; prefer the block with the item's own name
            if name_of("item", b.item) == b.name || !m.contains_key(&b.item) {
                m.insert(b.item, b.id);
            }
        }
        m
    });
    T.get(&item).map(|&b| block(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip() {
        for s in 0..state_count() as State {
            assert_eq!(parse_state(&state_string(s)), Some(s));
        }
    }
    #[test]
    fn lookups() {
        assert_eq!(prop(state::OAK_LOG, "axis"), Some("y"));
        assert_eq!(state_string(with(state::OAK_LOG, "axis", "x")), "minecraft:oak_log[axis=x]");
        assert_eq!(with(state::OAK_LOG, "axis", "nope"), state::OAK_LOG);
        assert!(block_in_tag(state::OAK_LOG, "#minecraft:logs"));
        assert_eq!(info(state::WATER).fluid_amount(), 8);
        assert_eq!(max_stack(item::ENDER_PEARL), 16);
        assert_eq!(entity_type(entity::ZOMBIE).class, "Zombie");
        assert_eq!(block_for_item(item::TORCH).unwrap().name, "torch");
    }
}
