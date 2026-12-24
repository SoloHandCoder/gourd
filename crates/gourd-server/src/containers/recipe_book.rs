//! Clicking a recipe in the recipe book lays out its ingredients.
use super::click::View;
use super::{Kind, act, view};
use crate::components::ItemExt;
use crate::crafting::{self, Ingredient, SHOWN, Shown};
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::component;
use gourd_protocol::ItemStack;

pub fn place(s: &mut Server, id: EntityId, recipe: i32, all: bool) {
    let Some(&shown) = usize::try_from(recipe).ok().and_then(|i| SHOWN.get(i)) else { return };
    if !s.players.get(&id).is_some_and(|p| p.progress.recipes.known.contains(shown.name())) {
        return;
    }
    let Some(v) = view(s, id) else { return };
    let Some(cells) = layout(&v, shown) else { return };
    let mut placed = true;
    act(s, id, |v| placed = lay_out(v, &cells, all));
    if !placed && let Some(p) = s.players.get(&id) {
        p.send(crafting::ghost_packet(p.menu.as_ref().map_or(0, |m| m.id), shown));
    }
}

/// Which grid cell gets which ingredient, `None` if the window can't make the recipe.
fn layout(v: &View, shown: Shown) -> Option<Vec<(usize, &'static Ingredient)>> {
    let (width, list) = shown.layout();
    let size = match (v.kind, shown) {
        (Kind::Furnace(_), Shown::Cooking(_)) => 1,
        (Kind::Inventory, Shown::Crafting(_)) => 2,
        (Kind::Crafting, Shown::Crafting(_)) => 3,
        _ => return None,
    };
    let w = width.unwrap_or(size);
    if w > size || list.len().div_ceil(w) > size {
        return None;
    }
    Some(list.into_iter().enumerate().filter_map(|(i, c)| Some((i / w * size + i % w, c?))).collect())
}

/// Damaged, enchanted and named items are never used up this way.
fn usable(s: &ItemStack) -> bool {
    !s.is_empty() && s.damage() == 0 && s.enchants().is_empty() && s.component(component::CUSTOM_NAME).is_none()
}

/// Finds one kind of item for every cell so that there are `n` of each.
fn choose(cells: &[(usize, &Ingredient)], pool: &mut [(ItemStack, i32)], n: i32) -> Option<Vec<usize>> {
    // cells with few options pick first
    let options = |c: &Ingredient, pool: &[(ItemStack, i32)]| pool.iter().filter(|p| c.test(&p.0)).count();
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|i| options(cells[*i].1, pool));
    let mut out = vec![0; cells.len()];
    for i in order {
        let fits = pool.iter().enumerate().filter(|(_, p)| p.1 >= n && p.0.max_stack() >= n && cells[i].1.test(&p.0));
        let best = fits.max_by_key(|(_, p)| p.1)?.0;
        pool[best].1 -= n;
        out[i] = best;
    }
    Some(out)
}

/// Fills the grid; false (and an empty grid) if the ingredients are missing.
fn lay_out(v: &mut View, cells: &[(usize, &Ingredient)], all: bool) -> bool {
    let grid: Vec<usize> = match v.kind {
        Kind::Inventory => (1..5).collect(),
        Kind::Crafting => (1..10).collect(),
        _ => vec![0],
    };
    let slot = |v: &mut View, i: usize| -> ItemStack {
        let list = if v.kind == Kind::Inventory { &mut v.inv } else { &mut v.own };
        std::mem::take(&mut list[i])
    };
    // one more set if the recipe already lies there
    let there = |v: &View, i: usize| if v.kind == Kind::Inventory { v.inv[i].clone() } else { v.own[i].clone() };
    let same = grid.iter().enumerate().all(|(cell, i)| match cells.iter().find(|c| c.0 == cell) {
        Some(c) => c.1.test(&there(v, *i)),
        None => there(v, *i).is_empty(),
    });
    let sets = if same { cells.iter().map(|c| there(v, grid[c.0]).count).min().unwrap_or(0) + 1 } else { 1 };

    // the old grid goes back first; without room for it nothing happens
    let (inv, own) = (v.inv.clone(), v.own.clone());
    for i in &grid {
        let item = slot(v, *i);
        if !item.is_empty() {
            v.give(item);
        }
    }
    if !v.drops.is_empty() {
        (v.inv, v.own) = (inv, own);
        v.drops.clear();
        return true;
    }
    let mut pool: Vec<(ItemStack, i32)> = vec![];
    for s in v.inv[9..45].iter().filter(|s| usable(s)) {
        match pool.iter_mut().find(|p| p.0.stacks_with(s)) {
            Some(p) => p.1 += s.count,
            None => pool.push((s.clone(), s.count)),
        }
    }
    let mut counts = if all { (1..=64).rev().collect() } else { vec![sets] };
    if !all && sets > 1 {
        counts.push(sets - 1);
    }
    let Some((n, picks)) = counts.into_iter().find_map(|n| Some((n, choose(cells, &mut pool.clone(), n)?))) else { return false };
    for (c, pick) in cells.iter().zip(picks) {
        let mut item = ItemStack { count: n, ..pool[pick].0.clone() };
        let mut left = n;
        for s in v.inv[9..45].iter_mut().filter(|s| usable(s) && s.stacks_with(&item)) {
            left -= s.take(left).count;
            if left == 0 {
                break;
            }
        }
        item.count -= left;
        let list = if v.kind == Kind::Inventory { &mut v.inv } else { &mut v.own };
        list[grid[c.0]] = item;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::item::*;

    fn recipe(result: u16, needs: u16) -> Shown {
        let made = |s: &&Shown| {
            let cells = s.layout().1;
            matches!(s, Shown::Crafting(r) if r.name == gourd_data::name_of("item", result))
                && cells.iter().flatten().any(|c| c.items.contains(&needs))
        };
        *SHOWN.iter().find(made).unwrap()
    }

    #[test]
    fn lays_out_and_returns() {
        let mut v = View::new(Kind::Crafting, vec![ItemStack::EMPTY; 10], vec![ItemStack::EMPTY; 46]);
        v.inv[9] = ItemStack::new(OAK_PLANKS, 20);
        v.inv[10] = ItemStack::new(STICK, 5);
        let cells = layout(&v, recipe(WOODEN_PICKAXE, OAK_PLANKS)).unwrap();
        assert!(lay_out(&mut v, &cells, false));
        v.refresh();
        assert_eq!((v.own[0].id, v.inv[9].count), (WOODEN_PICKAXE, 17));
        assert!(lay_out(&mut v, &cells, false));
        assert_eq!((v.own[1].count, v.own[5].count), (2, 2));
        assert!(lay_out(&mut v, &cells, true));
        assert_eq!((v.own[1].count, v.own[5].count), (2, 2));
        // something that can't be made clears the grid
        let cells = layout(&v, recipe(IRON_PICKAXE, IRON_INGOT)).unwrap();
        assert!(!lay_out(&mut v, &cells, false));
        assert_eq!(v.inv[9..45].iter().map(|s| s.count).sum::<i32>(), 25);
        // too big for the inventory grid
        let v = View::new(Kind::Inventory, vec![], vec![ItemStack::EMPTY; 46]);
        assert!(layout(&v, recipe(WOODEN_PICKAXE, OAK_PLANKS)).is_none());
        assert!(layout(&v, recipe(CRAFTING_TABLE, OAK_PLANKS)).is_some());
    }
}
