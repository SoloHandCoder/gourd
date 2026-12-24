//! The recipe book: which recipes a player knows, and what they did with it.
use super::{Facts, trigger};
use crate::crafting::{SHOWN, SHOWN_AS, book_packet, is_special};
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::{RECIPES, packet::play_s2c as s2c, strip_ns};
use gourd_protocol::{Nbt, Packet, compound};
use std::collections::BTreeSet;

/// Names in saved data of the pages: crafting, furnace, blast furnace, smoker.
const PAGES: [(&str, &str); 4] = [
    ("isGuiOpen", "isFilteringCraftable"),
    ("isFurnaceGuiOpen", "isFurnaceFilteringCraftable"),
    ("isBlastingFurnaceGuiOpen", "isBlastingFurnaceFilteringCraftable"),
    ("isSmokerGuiOpen", "isSmokerFilteringCraftable"),
];

#[derive(Clone, Debug, Default)]
pub struct RecipeBook {
    /// Names without namespace.
    pub known: BTreeSet<&'static str>,
    /// Known, but not looked at yet.
    fresh: BTreeSet<&'static str>,
    /// Whether each page is open and shows only what can be made.
    pages: [(bool, bool); 4],
}

fn known_name(name: &str) -> Option<&'static str> {
    RECIPES.as_object()?.get_key_value(strip_ns(name)).map(|r| r.0.as_str())
}

impl RecipeBook {
    pub fn from_nbt(n: &Nbt) -> Self {
        let on = |k: &str| n.i64(k) == Some(1);
        let names = |k: &str| n.get(k).map_or(&[][..], Nbt::as_list).iter().filter_map(|r| known_name(r.as_str()?)).collect();
        Self { known: names("recipes"), fresh: names("toBeDisplayed"), pages: PAGES.map(|(open, filter)| (on(open), on(filter))) }
    }
    pub fn to_nbt(&self) -> Nbt {
        let names = |l: &BTreeSet<&str>| l.iter().map(|r| Nbt::from(format!("minecraft:{r}"))).collect::<Vec<_>>();
        let mut n = compound! { "recipes" => names(&self.known), "toBeDisplayed" => names(&self.fresh) };
        for ((open, filter), page) in PAGES.iter().zip(self.pages) {
            n.set(open, page.0);
            n.set(filter, page.1);
        }
        n
    }
    pub fn knows_shown(&self, display: usize) -> bool {
        SHOWN.get(display).is_some_and(|r| self.known.contains(r.name()))
    }
    fn shown(&self) -> Vec<(usize, bool)> {
        self.known.iter().filter_map(|r| Some((*SHOWN_AS.get(r)?, self.fresh.contains(r)))).collect()
    }
}

/// Settings and all known recipes, for a joining client.
pub fn send_all(s: &Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    let b = &p.progress.recipes;
    p.send(b.pages.iter().fold(Packet::new(s2c::RECIPE_BOOK_SETTINGS), |p, (open, filter)| p.bool(*open).bool(*filter)));
    p.send(book_packet(&b.shown(), false, true));
}

/// Teaches recipes and returns how many of them were new.
pub fn unlock<'a>(s: &mut Server, id: EntityId, names: impl IntoIterator<Item = &'a str>) -> usize {
    let Some(p) = s.players.get_mut(&id) else { return 0 };
    let b = &mut p.progress.recipes;
    let new: Vec<&'static str> = names.into_iter().filter_map(known_name).filter(|r| !is_special(r) && b.known.insert(r)).collect();
    b.fresh.extend(&new);
    let shown: Vec<_> = new.iter().filter_map(|r| Some((*SHOWN_AS.get(r)?, true))).collect();
    if !shown.is_empty() {
        p.send(book_packet(&shown, true, false));
    }
    for name in &new {
        trigger(s, id, "recipe_unlocked", Facts { name, ..Default::default() });
    }
    new.len()
}
/// Takes recipes away and returns how many of them were known.
pub fn lock<'a>(s: &mut Server, id: EntityId, names: impl IntoIterator<Item = &'a str>) -> usize {
    let Some(p) = s.players.get_mut(&id) else { return 0 };
    let b = &mut p.progress.recipes;
    let gone: Vec<&'static str> = names.into_iter().filter_map(known_name).filter(|r| b.known.remove(r)).collect();
    b.fresh.retain(|r| !gone.contains(r));
    let shown: Vec<_> = gone.iter().filter_map(|r| SHOWN_AS.get(r)).collect();
    if !shown.is_empty() {
        p.send(Packet::new(s2c::RECIPE_BOOK_REMOVE).list(shown.into_iter(), |p, i| p.varint(*i as i32)));
    }
    gone.len()
}

/// The player opened, closed or filtered a page of the book.
pub fn set_page(s: &mut Server, id: EntityId, page: i32, open: bool, filter: bool) {
    let Some(p) = s.players.get_mut(&id) else { return };
    if let Some(page) = usize::try_from(page).ok().and_then(|i| p.progress.recipes.pages.get_mut(i)) {
        *page = (open, filter);
    }
}
/// The player looked at a new recipe.
pub fn seen(s: &mut Server, id: EntityId, display: i32) {
    let Some(p) = s.players.get_mut(&id) else { return };
    if let Some(r) = usize::try_from(display).ok().and_then(|i| SHOWN.get(i)) {
        p.progress.recipes.fresh.remove(r.name());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving() {
        let mut b = RecipeBook::default();
        b.known.extend(["stick", "chest"]);
        b.fresh.insert("chest");
        b.pages[1] = (true, false);
        let n = b.to_nbt();
        assert_eq!(n.i64("isFurnaceGuiOpen"), Some(1));
        let back = RecipeBook::from_nbt(&n);
        assert_eq!((&back.known, &back.fresh, back.pages), (&b.known, &b.fresh, b.pages));
        assert_eq!(back.shown().iter().filter(|s| s.1).count(), 1);
        assert!(known_name("minecraft:nope").is_none() && is_special("firework_rocket") && !is_special("stick"));
    }
}
