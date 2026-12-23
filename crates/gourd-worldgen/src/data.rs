//! `data/worldgen.json`: official world generation data without namespaces.
use gourd_data::State;
use serde_json::Value;
use std::sync::LazyLock;

pub static WG: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../../data/worldgen.json")).expect("worldgen.json"));

/// A block state given as a name, as text with properties, or as an object.
pub fn state_of(j: &Value) -> Option<State> {
    if let Some(s) = j.as_str() {
        return gourd_data::parse_state(s);
    }
    let name = j["id"].as_str()?;
    let mut s = gourd_data::block_by_name(name)?.default;
    for (k, v) in j["properties"].as_object().into_iter().flatten() {
        s = gourd_data::with(s, k, v.as_str()?);
    }
    Some(s)
}

/// The usual state of a block given by name.
pub fn state_named(name: &str) -> State {
    gourd_data::block_by_name(name).map_or(0, |b| b.default)
}
