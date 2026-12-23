//! Statistics: what a player did, and how often.
use gourd_data::{DATA_VERSION, id_of, name_of, packet::play_s2c as s2c, strip_ns};
use gourd_protocol::Packet;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// Types of statistics, in the order of the `stat_type` registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Mined,
    Crafted,
    Used,
    Broken,
    PickedUp,
    Dropped,
    Killed,
    KilledBy,
    Custom,
}
use Kind::*;

impl Kind {
    const ALL: [Kind; 9] = [Mined, Crafted, Used, Broken, PickedUp, Dropped, Killed, KilledBy, Custom];
    pub fn name(self) -> &'static str {
        name_of("stat_type", self as u16)
    }
    /// What it counts: a registry.
    fn registry(self) -> &'static str {
        match self {
            Mined => "block",
            Crafted | Used | Broken | PickedUp | Dropped => "item",
            Killed | KilledBy => "entity_type",
            Custom => "custom_stat",
        }
    }
}

/// One thing that is counted, such as mined stone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Stat {
    pub kind: Kind,
    /// Id in the registry of the kind.
    pub value: u16,
}
impl Stat {
    pub fn new(kind: Kind, value: u16) -> Self {
        Self { kind, value }
    }
    /// One of the general statistics, such as `jump`.
    pub fn custom(name: &str) -> Self {
        let value = id_of("custom_stat", name);
        debug_assert!(value.is_some(), "no statistic called {name}");
        Self::new(Custom, value.unwrap_or(0))
    }
    /// By type and value, such as `mined` and `stone`.
    pub fn named(kind: &str, value: &str) -> Option<Self> {
        let kind = *Kind::ALL.get(id_of("stat_type", kind)? as usize)?;
        Some(Self::new(kind, id_of(kind.registry(), value)?))
    }
    /// The criterion of a scoreboard objective: `minecraft.mined:minecraft.stone`.
    pub fn parse(criterion: &str) -> Option<Self> {
        let (kind, value) = criterion.split_once(':')?;
        let plain = |s: &str| s.strip_prefix("minecraft.").unwrap_or(s).to_owned();
        Self::named(&plain(kind), &plain(value))
    }
    pub fn value_name(self) -> &'static str {
        name_of(self.kind.registry(), self.value)
    }
    /// The reverse of [`Stat::parse`].
    pub fn criterion(self) -> String {
        format!("minecraft.{}:minecraft.{}", self.kind.name(), self.value_name())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    counts: HashMap<Stat, i32>,
    /// Not yet shown to the client.
    changed: HashSet<Stat>,
}
impl Stats {
    pub fn get(&self, s: Stat) -> i32 {
        self.counts.get(&s).copied().unwrap_or(0)
    }
    pub fn set(&mut self, s: Stat, n: i32) {
        self.counts.insert(s, n.max(0));
        self.changed.insert(s);
    }
    pub fn add(&mut self, s: Stat, n: i32) {
        self.set(s, self.get(s).saturating_add(n));
    }
    /// Everything that changed since the client asked last.
    pub fn packet(&mut self) -> Packet {
        let list: Vec<Stat> = self.changed.drain().collect();
        Packet::new(s2c::AWARD_STATS)
            .list(list.into_iter(), |p, s| p.varint(s.kind as i32).varint(s.value as i32).varint(self.counts.get(&s).copied().unwrap_or(0)))
    }
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        let mut all: Vec<_> = self.counts.iter().filter(|c| *c.1 != 0).collect();
        all.sort();
        for (s, n) in all {
            let kind = out.entry(format!("minecraft:{}", s.kind.name())).or_insert(json!({}));
            kind[format!("minecraft:{}", s.value_name())] = json!(n);
        }
        json!({ "stats": out, "DataVersion": DATA_VERSION })
    }
    pub fn from_json(v: &Value) -> Self {
        let mut out = Self::default();
        for (kind, list) in v["stats"].as_object().into_iter().flatten() {
            for (value, n) in list.as_object().into_iter().flatten() {
                if let (Some(s), Some(n)) = (Stat::named(strip_ns(kind), strip_ns(value)), n.as_i64()) {
                    out.set(s, n.clamp(0, i32::MAX as i64) as i32);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::{block, item};

    #[test]
    fn names() {
        let kinds: Vec<_> = Kind::ALL.iter().map(|k| k.name()).collect();
        assert_eq!(kinds, gourd_data::registry("stat_type"));
        let s = Stat::parse("minecraft.mined:minecraft.stone").unwrap();
        assert_eq!((s, s.criterion().as_str()), (Stat::new(Mined, block::STONE), "minecraft.mined:minecraft.stone"));
        assert_eq!(Stat::parse("minecraft.custom:minecraft.jump"), Some(Stat::custom("jump")));
        assert!(Stat::parse("minecraft.mined:minecraft.nope").is_none() && Stat::parse("dummy").is_none());
    }
    #[test]
    fn saving() {
        let mut s = Stats::default();
        s.add(Stat::new(Used, item::STICK), 3);
        s.add(Stat::custom("jump"), i32::MAX);
        s.add(Stat::custom("jump"), 5);
        let v = s.to_json();
        assert_eq!(v["stats"]["minecraft:used"]["minecraft:stick"], 3);
        let back = Stats::from_json(&v);
        assert_eq!((back.get(Stat::custom("jump")), back.get(Stat::new(Used, item::STICK))), (i32::MAX, 3));
        assert_eq!(Stats::from_json(&json!({"stats": {"minecraft:x": {"y": 1}, "minecraft:used": 4}})).counts.len(), 0);
    }
}
