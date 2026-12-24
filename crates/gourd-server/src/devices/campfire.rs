//! Food on campfires.
use super::{entity, entity_mut, show, take_one};
use crate::blocks::{grow, usage};
use crate::crafting::cooking;
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::{State, prop_on};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::{BlockEntity, BlockPos, Dim};

const SPENT: &str = "CookingTimes";
const TOTAL: &str = "CookingTotalTimes";

fn times(b: &BlockEntity, key: &str) -> [i32; 4] {
    let Some(Nbt::IntArray(a)) = b.nbt.get(key) else { return [0; 4] };
    std::array::from_fn(|i| a.get(i).copied().unwrap_or(0))
}

/// Puts what a player holds on the fire. False if it can't be cooked or there is no room.
pub fn cook(s: &mut Server, id: EntityId, hand: i32, dim: Dim, p: BlockPos) -> bool {
    let Some(r) = cooking("campfire_cooking", &usage::held(s, id, hand)) else { return false };
    let Some(b) = entity_mut(s, dim, p) else { return false };
    b.items.resize(4, ItemStack::EMPTY);
    let Some(slot) = b.items.iter().position(|i| i.is_empty()) else { return false };
    let (mut spent, mut total) = (times(b, SPENT), times(b, TOTAL));
    (spent[slot], total[slot]) = (0, r.time);
    b.nbt.set(SPENT, spent.to_vec());
    b.nbt.set(TOTAL, total.to_vec());
    let food = take_one(s, id, hand);
    if let Some(b) = entity_mut(s, dim, p) {
        b.items[slot] = food;
    }
    show(s, dim, p);
    crate::progress::count(s, id, "interact_with_campfire", 1);
    true
}

pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let Some(b) = entity(s, dim, p).filter(|b| b.items.iter().any(|i| !i.is_empty())) else { return };
    let (old, total) = (times(b, SPENT), times(b, TOTAL));
    let mut spent = old;
    let mut done = vec![];
    for i in 0..4.min(b.items.len()) {
        if !prop_on(st, "lit") {
            spent[i] = (spent[i] - 2).max(0);
        } else if !b.items[i].is_empty() {
            spent[i] += 1;
            if spent[i] >= total[i] {
                done.push(i);
            }
        }
    }
    if spent == old {
        return;
    }
    let Some(b) = entity_mut(s, dim, p) else { return };
    b.nbt.set(SPENT, spent.to_vec());
    let raw: Vec<ItemStack> = done.iter().map(|i| std::mem::take(&mut b.items[*i])).collect();
    for i in raw {
        let cooked = cooking("campfire_cooking", &i).map_or(i, |r| r.result.clone());
        grow::pop(s, dim, p, cooked);
        show(s, dim, p);
    }
}
