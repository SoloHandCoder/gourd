//! Crafters: a redstone pulse makes one item.
use super::{entity, entity_mut};
use crate::blocks::{FACES, center, offset};
use crate::containers::{insert, is_storage};
use crate::crafting;
use crate::server::Server;
use gourd_data::{State, block, info, prop, with};
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};

const LEFT: &str = "crafting_ticks_remaining";

/// Lets the front close again.
pub fn tick(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let left = entity(s, dim, p).and_then(|b| b.nbt.i64(LEFT)).unwrap_or(0) as i32 - 1;
    if left < 0 {
        return;
    }
    if let Some(b) = entity_mut(s, dim, p) {
        b.nbt.set(LEFT, left);
    }
    if left == 0 {
        s.set_block(dim, p, with(st, "crafting", "false"));
    }
}
/// Makes what the grid says and hands it out in front.
pub fn craft(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let mut grid = entity(s, dim, p).map_or(vec![], |b| b.items.clone());
    grid.resize(9, ItemStack::EMPTY);
    let mut made = crafting::craft(&grid, 3);
    if made.is_empty() || !crate::maps::craftable(s, &made) {
        return s.level_event(dim, p, 1050, 0, None);
    }
    let (recipe, before) = (crafting::recipe_for(&grid, 3), grid.clone());
    // on single items `consume` leaves nothing but the remainders
    let mut used: Vec<ItemStack> = grid.iter_mut().map(|i| i.take(1)).collect();
    let extra = crafting::consume(&mut used, &made);
    made = crate::maps::finished(s, made);
    let out = std::iter::once(made).chain(used.into_iter().chain(extra).filter(|i| !i.is_empty()));
    if let Some(b) = entity_mut(s, dim, p) {
        b.items = grid;
        b.nbt.set(LEFT, 6);
    }
    s.set_block(dim, p, with(st, "crafting", "true"));
    crate::redstone::container_changed(s, dim, p);
    // nobody sees what goes straight into a chest
    let mut seen = false;
    for i in out {
        seen |= hand_out(s, dim, p, st, i);
    }
    if let Some(name) = recipe.filter(|_| seen) {
        let c = center(p);
        let f = crate::progress::Facts { name, items: Some(&before), ..Default::default() };
        super::trigger_near(s, dim, c.map(|v| v - 8.5), c.map(|v| v + 8.5), "crafter_recipe_crafted", f);
    }
}
/// Gives one stack to the container in front, or throws it out and returns true.
fn hand_out(s: &mut Server, dim: Dim, p: BlockPos, st: State, mut item: ItemStack) -> bool {
    let front = prop(st, "orientation").and_then(|o| o.split('_').next()).and_then(|f| crate::blocks::FACE_NAMES.iter().position(|n| *n == f));
    let Some(front) = front else { return false };
    let to = offset(p, front);
    if is_storage(s, dim, to) {
        if info(s.block(dim, to)).block == block::CRAFTER {
            // one by one, so they spread over its grid
            while !item.is_empty() {
                let rest = insert(s, dim, to, front ^ 1, ItemStack { count: 1, ..item.clone() });
                if !rest.is_empty() {
                    break;
                }
                item.take(1);
            }
        } else {
            item = insert(s, dim, to, front ^ 1, item);
        }
    } else if let Some(cart) = crate::cargo::cart_at(s, dim, to) {
        item = crate::cargo::insert(s, cart, item);
    }
    if item.is_empty() {
        return false;
    }
    let (c, f) = (center(p), FACES[front]);
    let f = [f.0 as f64, f.1 as f64, f.2 as f64];
    let at = [c[0] + f[0] * 0.7, c[1] - if front < 2 { 0.125 } else { 0.15625 } + f[1] * 0.7, c[2] + f[2] * 0.7];
    let speed = rand::random::<f64>() * 0.1 + 0.2;
    let around = |v: f64| v + 0.0172275 * 6.0 * (rand::random::<f64>() - rand::random::<f64>());
    s.drop_item(dim, at, [around(f[0] * speed), around(0.2), around(f[2] * speed)], item, 10);
    s.level_event(dim, p, 1049, 0, None);
    s.level_event(dim, p, 2010, front as i32, None);
    true
}
