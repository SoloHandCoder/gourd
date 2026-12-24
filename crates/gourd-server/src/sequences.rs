//! Named random numbers that go on where they stopped, also after a restart: `/random`.
use gourd_protocol::{Nbt, compound};
use gourd_worldgen::Rng;
use std::collections::BTreeMap;

/// What a sequence starts from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Start {
    pub salt: i32,
    pub world_seed: bool,
    pub name: bool,
}
impl Default for Start {
    fn default() -> Self {
        Self { salt: 0, world_seed: true, name: true }
    }
}

#[derive(Default)]
pub struct Sequences {
    pub start: Start,
    known: BTreeMap<String, Rng>,
}
impl Sequences {
    fn new(name: &str, world_seed: i64, start: Start) -> Rng {
        Rng::sequence(if start.world_seed { world_seed } else { 0 } ^ start.salt as i64, start.name.then_some(name))
    }
    /// The sequence with a full name (`minecraft:x`).
    pub fn get(&mut self, name: &str, world_seed: i64) -> &mut Rng {
        let start = self.start;
        self.known.entry(name.to_owned()).or_insert_with(|| Self::new(name, world_seed, start))
    }
    pub fn reset(&mut self, name: &str, world_seed: i64, start: Option<Start>) {
        self.known.insert(name.to_owned(), Self::new(name, world_seed, start.unwrap_or(self.start)));
    }
    /// Forgets all; returns how many there were.
    pub fn clear(&mut self) -> usize {
        std::mem::take(&mut self.known).len()
    }
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.known.keys()
    }

    pub fn load(saved: Option<Nbt>) -> Self {
        let Some(n) = saved else { return Self::default() };
        let flag = |k| n.i64(k).is_none_or(|v| v != 0);
        let start = Start { salt: n.i64("salt").unwrap_or(0) as i32, world_seed: flag("include_world_seed"), name: flag("include_sequence_id") };
        let Some(Nbt::Compound(all)) = n.get("sequences") else { return Self { start, ..Default::default() } };
        let read = |s: &Nbt| match s.get("source") {
            Some(Nbt::LongArray(v)) if v.len() == 2 => Some(Rng::from_state([v[0], v[1]])),
            _ => None,
        };
        Self { start, known: all.iter().filter_map(|(k, v)| Some((k.clone(), read(v)?))).collect() }
    }
    pub fn save(&self) -> Nbt {
        let all = self.known.iter().map(|(k, r)| (k.clone(), compound! { "source" => Nbt::LongArray(r.state().to_vec()) })).collect();
        compound! {
            "salt" => self.start.salt,
            "include_world_seed" => self.start.world_seed,
            "include_sequence_id" => self.start.name,
            "sequences" => Nbt::Compound(all),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_on_after_saving() {
        let mut s = Sequences::default();
        let first = s.get("minecraft:a", 5).int(1000);
        let mut again = Sequences::load(Some(s.save()));
        assert_eq!(s.get("minecraft:a", 5).long(), again.get("minecraft:a", 5).long());
        s.reset("minecraft:a", 5, None);
        assert_eq!(s.get("minecraft:a", 5).int(1000), first);
        s.reset("minecraft:b", 5, Some(Start { salt: 0, world_seed: true, name: false }));
        s.reset("minecraft:c", 5, Some(Start { salt: 5, world_seed: false, name: false }));
        assert_eq!(s.get("minecraft:b", 5).long(), s.get("minecraft:c", 5).long());
        assert_eq!(s.clear(), 3);
    }
}
