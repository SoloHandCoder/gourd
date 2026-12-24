//! Block sounds, block entities, fire behaviour, doors and tool transformations, from `tables/block_extra.json` and Mojang's files.
use crate::{State, block_by_name, blocks, id_of, info, store::json, table, tag};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Sounds of a kind of block, as `sound` ids. `None` is silent.
#[derive(Clone, Copy, Debug)]
pub struct SoundSet {
    pub break_sound: Option<u16>,
    pub place: Option<u16>,
    pub hit: Option<u16>,
    pub fall: Option<u16>,
    pub step: Option<u16>,
    pub volume: f32,
    pub pitch: f32,
}

#[derive(Clone, Copy, Debug)]
struct Extra {
    sounds: SoundSet,
    fire: (u8, u8),
    open: Option<(u16, u16)>,
    locked: bool,
    entity: Option<u16>,
}

/// What a tool (or honeycomb) does to blocks it is used on.
#[derive(Debug)]
pub struct Transform {
    /// block id -> new block id; properties are kept
    pub blocks: HashMap<u16, u16>,
    pub sound: u16,
    /// `scrape`, `wax_on`, `wax_off` or empty
    pub particle: String,
    /// Only with air above.
    pub need_air: bool,
    /// Not when the bottom face is clicked.
    pub not_below: bool,
    /// Loot table dropped as a bonus, or empty.
    pub loot: String,
}

struct Data {
    blocks: Vec<Extra>,
    transforms: HashMap<String, Vec<Transform>>,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let all: Value = serde_json::from_str(table!("block_extra.json")).expect("block_extra.json");
    let (sound_sets, transforms) = (json("sound_sets"), json("transforms"));
    let sound = |v: &Value| v.as_str().and_then(|s| id_of("sound_event", s));
    let set = |v: &Value| SoundSet {
        break_sound: sound(&v["break_sound"]),
        place: sound(&v["place_sound"]),
        hit: sound(&v["hit_sound"]),
        fall: sound(&v["fall_sound"]),
        step: sound(&v["step_sound"]),
        volume: v["volume"].as_f64().unwrap_or(1.0) as f32,
        pitch: v["pitch"].as_f64().unwrap_or(1.0) as f32,
    };
    let sets: HashMap<&str, SoundSet> = sound_sets.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), set(v))).collect();
    let extra = |name: &str| {
        let b = &all[name];
        Extra {
            sounds: b["sounds"].as_str().and_then(|s| sets.get(s)).copied().unwrap_or_else(|| set(&Value::Null)),
            fire: (b["fire"][0].as_u64().unwrap_or(0) as u8, b["fire"][1].as_u64().unwrap_or(0) as u8),
            open: sound(&b["open"][0]).zip(sound(&b["open"][1])),
            locked: b["locked"] == true,
            entity: b["entity"].as_str().and_then(|n| id_of("block_entity_type", n)),
        }
    };
    let transform = |t: &Value| {
        let mut map = HashMap::new();
        for (from, to) in t["blocks"].as_object().unwrap() {
            let to = block_by_name(to.as_str().unwrap()).unwrap().id;
            match from.strip_prefix('#') {
                Some(t) => map.extend(tag("block", t).iter().map(|b| (*b, to))),
                None => _ = map.insert(block_by_name(from).unwrap().id, to),
            }
        }
        Transform {
            blocks: map,
            sound: sound(&t["sound"]).unwrap_or(0),
            particle: t["particle"].as_str().unwrap().to_owned(),
            need_air: t["need_air"] == true,
            not_below: t["not_below"] == true,
            loot: t["loot"].as_str().unwrap().to_owned(),
        }
    };
    Data {
        blocks: blocks().iter().map(|b| extra(b.name)).collect(),
        transforms: transforms.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_array().unwrap().iter().map(transform).collect())).collect(),
    }
});

fn extra(state: State) -> &'static Extra {
    &DATA.blocks[info(state).block as usize]
}
pub fn sounds(state: State) -> &'static SoundSet {
    &extra(state).sounds
}
/// (how easily it catches fire, how easily it burns away), both 0 for most blocks.
pub fn fire_odds(state: State) -> (u8, u8) {
    extra(state).fire
}
/// The type of the block entity that belongs to a block.
pub fn block_entity_of(state: State) -> Option<u16> {
    extra(state).entity
}
/// (close, open) sounds of doors, trapdoors and fence gates.
pub fn open_sounds(state: State) -> Option<(u16, u16)> {
    extra(state).open
}
/// False for iron doors and trapdoors.
pub fn opens_by_hand(state: State) -> bool {
    !extra(state).locked
}
/// What `axe`, `hoe`, `shovel` or `honeycomb` turn blocks into, in order of priority.
pub fn transforms(tool: &str) -> &'static [Transform] {
    DATA.transforms.get(tool).map_or(&[], |t| t)
}
/// The next stage of an unwaxed copper block.
pub fn oxidized(block: u16) -> Option<u16> {
    static NEXT: LazyLock<HashMap<u16, u16>> =
        LazyLock::new(|| transforms("axe").iter().filter(|t| t.particle == "scrape").flat_map(|t| t.blocks.iter().map(|(a, b)| (*b, *a))).collect());
    NEXT.get(&block).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block, sound, state};

    #[test]
    fn extra_data() {
        assert_eq!(sounds(state::OAK_PLANKS).place, Some(sound::BLOCK_WOOD_PLACE));
        assert_eq!(fire_odds(state::OAK_PLANKS), (5, 20));
        assert_eq!(open_sounds(state::OAK_DOOR), Some((sound::BLOCK_WOODEN_DOOR_CLOSE, sound::BLOCK_WOODEN_DOOR_OPEN)));
        assert!(!opens_by_hand(state::IRON_DOOR) && opens_by_hand(state::OAK_DOOR));
        assert_eq!(transforms("axe")[0].blocks[&block::OAK_LOG], block::STRIPPED_OAK_LOG);
        assert_eq!(oxidized(block::COPPER_BLOCK), Some(block::EXPOSED_COPPER));
        assert_eq!(oxidized(block::OXIDIZED_COPPER), None);
    }
}
