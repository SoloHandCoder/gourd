//! Enchanting table odds.
use crate::components::{Enchants, ItemExt, holder_set};
use gourd_data::{ENCHANTMENTS, component, item, name_of, tag};
use gourd_protocol::ItemStack;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::Value;

/// One of the three buttons: levels needed, and the enchantment shown as a hint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offer {
    pub cost: i32,
    pub clue: i32,
    pub level: i32,
}
impl Offer {
    pub const NONE: Offer = Offer { cost: 0, clue: -1, level: -1 };
}
impl Default for Offer {
    fn default() -> Self {
        Self::NONE
    }
}

fn info(enchantment: u16) -> &'static Value {
    &ENCHANTMENTS[name_of("enchantment", enchantment)]
}
/// Enchanting power range at which a level can appear.
pub fn cost(enchantment: u16, level: i32) -> (i32, i32) {
    let e = info(enchantment);
    let at = |k: &str| {
        let n = |f: &str| e[k][f].as_i64().unwrap_or(0) as i32;
        n("base") + n("per_level_above_first") * (level - 1)
    };
    (at("min_cost"), at("max_cost"))
}
/// Can two enchantments be on the same item?
pub fn compatible(a: u16, b: u16) -> bool {
    let excludes = |a: u16, b: u16| holder_set("enchantment", &info(a)["exclusive_set"]).contains(&b);
    a != b && !excludes(a, b) && !excludes(b, a)
}

fn enchantable(s: &ItemStack) -> Option<i32> {
    if s.is_empty() { None } else { s.data(component::ENCHANTABLE)?.i64("value").map(|v| v as i32) }
}

/// The three offers for an item. The same seed always gives the same offers.
pub fn offers(s: &ItemStack, shelves: i32, seed: i32) -> [Offer; 3] {
    if enchantable(s).is_none() || !s.enchants().is_empty() {
        return [Offer::NONE; 3];
    }
    let mut r = StdRng::seed_from_u64(seed as u64);
    let shelves = shelves.clamp(0, 15);
    std::array::from_fn(|i| {
        let base = r.random_range(1..=8) + shelves / 2 + r.random_range(0..=shelves);
        let cost = match i {
            0 => (base / 3).max(1),
            1 => base * 2 / 3 + 1,
            _ => base.max(shelves * 2),
        };
        if cost <= i as i32 {
            return Offer::NONE;
        }
        let list = roll(s, cost, seed.wrapping_add(i as i32));
        let hint = (!list.is_empty()).then(|| list[r.random_range(0..list.len())]);
        hint.map_or(Offer { cost, ..Offer::NONE }, |(id, level)| Offer { cost, clue: id as i32, level })
    })
}

/// Enchantments a table gives for an offer.
pub fn roll(s: &ItemStack, cost: i32, seed: i32) -> Enchants {
    let mut r = StdRng::seed_from_u64(seed as u64 ^ 0x5DEE_CE66);
    let mut list = select(&mut r, s, cost, tag("enchantment", "in_enchanting_table"));
    if s.id == item::BOOK && list.len() > 1 {
        list.remove(r.random_range(0..list.len()));
    }
    list
}

/// Picks random enchantments from `pool` for an item at an enchanting level (also what loot uses).
pub fn select(r: &mut impl Rng, s: &ItemStack, cost: i32, pool: &[u16]) -> Enchants {
    let Some(value) = enchantable(s) else { return vec![] };
    let mut power = cost + 1 + r.random_range(0..=value / 4) + r.random_range(0..=value / 4);
    let spread = (r.random::<f32>() + r.random::<f32>() - 1.0) * 0.15;
    power = ((power as f32 * (1.0 + spread)).round() as i32).max(1);
    let fits = |id: u16| {
        let e = info(id);
        let items = if e["primary_items"].is_null() { &e["supported_items"] } else { &e["primary_items"] };
        s.id == item::BOOK || holder_set("item", items).contains(&s.id)
    };
    let mut options: Enchants = pool
        .iter()
        .filter(|id| fits(**id))
        .filter_map(|&id| {
            let max = info(id)["max_level"].as_i64().unwrap_or(1) as i32;
            let in_range = |l: &i32| (cost_range(id, *l)).contains(&power);
            (1..=max).rev().find(in_range).map(|l| (id, l))
        })
        .collect();
    let mut out = vec![];
    loop {
        let weight = |e: &(u16, i32)| info(e.0)["weight"].as_i64().unwrap_or(1) as i32;
        let total: i32 = options.iter().map(weight).sum();
        if total <= 0 {
            return out;
        }
        let mut at = r.random_range(0..total);
        let Some(&pick) = options.iter().find(|e| {
            at -= weight(e);
            at < 0
        }) else {
            return out;
        };
        out.push(pick);
        if out.len() > 1 {
            power /= 2;
        }
        if r.random_range(0..50) > power {
            return out;
        }
        options.retain(|e| compatible(e.0, pick.0));
    }
}
fn cost_range(id: u16, level: i32) -> std::ops::RangeInclusive<i32> {
    let (min, max) = cost(id, level);
    min..=max
}

/// The enchanted item; books become enchanted books.
pub fn apply(s: &ItemStack, list: &Enchants) -> ItemStack {
    let mut out = s.clone();
    if out.id == item::BOOK {
        out.id = item::ENCHANTED_BOOK;
    }
    let mut all = out.enchants();
    crate::crafting::merge_enchants(&mut all, list);
    out.set_enchants(&all);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::enchantment::*;

    #[test]
    fn selection_is_valid() {
        let sword = ItemStack::new(item::DIAMOND_SWORD, 1);
        let mut r = StdRng::seed_from_u64(3);
        let mut most = 0;
        for _ in 0..300 {
            let l = select(&mut r, &sword, 30, tag("enchantment", "in_enchanting_table"));
            assert!(!l.is_empty() && l.iter().all(|e| ![EFFICIENCY, MENDING].contains(&e.0)));
            assert!(l.iter().enumerate().all(|(i, a)| l[i + 1..].iter().all(|b| compatible(a.0, b.0))));
            most = most.max(l.len());
        }
        assert!(most > 2);
        assert!(!compatible(SHARPNESS, SMITE) && compatible(SHARPNESS, UNBREAKING));
    }
}
