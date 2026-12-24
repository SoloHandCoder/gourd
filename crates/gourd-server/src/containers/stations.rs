//! Slot rules of every window, and the ones that make something: crafting, anvil, grindstone, smithing, loom...
use super::click::{View, fits_in_items};
use super::enchanting::{self, Offer};
use crate::components::{Enchants, ItemExt, holder_set, repairs};
use crate::crafting;
use crate::mobs::trade::Offer as Trade;
use gourd_data::{ENCHANTMENTS, component, in_tag, item, item_components, name_of, sound};
use gourd_protocol::{ItemStack, Nbt, Text, compound};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The player's own inventory with its 2x2 grid.
    Inventory,
    Chest,
    Shulker,
    Hopper,
    Dispenser,
    Crafting,
    /// With the recipe type it cooks.
    Furnace(&'static str),
    Brewing,
    Anvil,
    Grindstone,
    Stonecutter,
    Smithing,
    Enchanting,
    Loom,
    Cartography,
    Crafter,
    Lectern,
    Beacon,
    Merchant,
    /// An animal: saddle, armour, and what is in its chest.
    Mount,
    // these have no window
    Jukebox,
    Bookshelf,
    Shelf,
    Pot,
    /// A plugin's menu.
    Custom,
}

/// Choices made in a window besides its items.
#[derive(Clone, Debug)]
pub struct Station {
    /// Kind of the entity a window belongs to.
    pub mount: u16,
    /// Chosen stonecutter recipe or loom pattern, -1 for none.
    pub selected: i32,
    /// Name typed into an anvil.
    pub name: Option<String>,
    /// Levels an anvil asks for.
    pub cost: i32,
    /// Repair materials used by the anvil; 0 uses up the whole second slot.
    pub units: i32,
    pub only_renaming: bool,
    pub seed: i32,
    /// Bookshelves around the enchanting table.
    pub shelves: i32,
    pub offers: [Offer; 3],
    /// Crafter slots switched off, as bits.
    pub disabled: u16,
    /// The jukebox a chest stands on.
    pub playlist: Option<gourd_world::BlockPos>,
    /// What a merchant offers.
    pub trades: Vec<Trade>,
}
impl Default for Station {
    fn default() -> Self {
        Self {
            mount: 0,
            selected: -1,
            name: None,
            cost: 0,
            units: 0,
            only_renaming: false,
            seed: 0,
            shelves: 0,
            offers: Default::default(),
            disabled: 0,
            playlist: None,
            trades: vec![],
        }
    }
}

/// What a click does outside the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Fx {
    /// A furnace result was taken: pay out its experience.
    Smelted(ItemStack),
    /// Something was crafted, cut or smithed.
    Made {
        recipe: Option<&'static str>,
        item: ItemStack,
        from: Vec<ItemStack>,
    },
    /// Enchanted for this many levels.
    Enchanted(ItemStack, i32),
    /// A potion (`potion` id) was taken from a brewing stand.
    Brewed(u16),
    Xp(i32),
    Sound(u16),
    /// World event at the block.
    Event(i32),
    /// An offer of the merchant was taken.
    Traded(usize),
    /// The anvil may take damage.
    AnvilUsed,
}

impl Kind {
    /// The slot whose content is computed from the others.
    pub fn result(self) -> Option<usize> {
        match self {
            Kind::Inventory | Kind::Crafting => Some(0),
            Kind::Anvil | Kind::Grindstone | Kind::Cartography | Kind::Merchant => Some(2),
            Kind::Stonecutter => Some(1),
            Kind::Smithing | Kind::Loom => Some(3),
            Kind::Crafter => Some(45),
            _ => None,
        }
    }
    /// Slots that belong to the window and go back to the player when it closes.
    pub fn loose(self) -> usize {
        match self {
            Kind::Crafting => 10,
            Kind::Anvil | Kind::Grindstone | Kind::Cartography | Kind::Merchant => 3,
            Kind::Smithing | Kind::Loom => 4,
            Kind::Stonecutter | Kind::Enchanting => 2,
            Kind::Crafter | Kind::Beacon => 1,
            _ => 0,
        }
    }
    pub fn accepts(self, i: usize, s: &ItemStack, st: &Station) -> bool {
        let id = s.id;
        match (self, i) {
            (Kind::Lectern | Kind::Custom, _) => false,
            (Kind::Shulker, _) => fits_in_items(s),
            (Kind::Mount, 0 | 1) => crate::mobs::gear_slot(st.mount, id) == Some(1 - i),
            (Kind::Furnace(_), 1) => crafting::burn_time(s) > 0 || id == item::BUCKET,
            (Kind::Furnace(_), 2) => false,
            (Kind::Brewing, 0..=2) => crafting::is_brewing_input(s),
            (Kind::Brewing, 3) => crafting::is_reagent(s),
            (Kind::Brewing, _) => s.has(component::BREWING_FUEL),
            (Kind::Grindstone, _) => s.max_damage() > 0 || !s.enchants().is_empty(),
            (Kind::Smithing, _) => crafting::ALL.smithing.iter().any(|r| [&r.template, &r.base, &r.addition][i.min(2)].test(s)),
            (Kind::Enchanting, 1) => id == item::LAPIS_LAZULI,
            (Kind::Loom, 0) => in_tag("item", "banners", id),
            (Kind::Loom, 1) => in_tag("item", "loom_dyes", id) && s.has(component::DYE),
            (Kind::Loom, _) => s.has(component::PROVIDES_BANNER_PATTERNS),
            (Kind::Cartography, 0) => s.has(component::MAP_ID),
            (Kind::Cartography, _) => [item::PAPER, item::MAP, item::GLASS_PANE].contains(&id),
            (Kind::Beacon, _) => crate::devices::beacon::accepts(s),
            (Kind::Jukebox, _) => crate::devices::jukebox::is_disc(s),
            (Kind::Bookshelf, _) => in_tag("item", "bookshelf_books", id),
            (Kind::Crafter, _) => st.disabled >> i & 1 == 0,
            _ => true,
        }
    }
    pub fn limit(self, i: usize, s: &ItemStack) -> i32 {
        match (self, i) {
            (Kind::Brewing, 0..=2) | (Kind::Enchanting, 0) | (Kind::Beacon | Kind::Jukebox | Kind::Bookshelf, _) => 1,
            (Kind::Mount, 0 | 1) => 1,
            (Kind::Furnace(_), 1) if s.id == item::BUCKET => 1,
            _ => 99,
        }
    }
}

impl View {
    /// What a grid makes, if the player may craft it.
    fn allowed(&self, grid: &[ItemStack], width: usize) -> ItemStack {
        let secret = |known: &std::collections::BTreeSet<&str>| {
            crafting::recipe_for(grid, width).is_some_and(|r| !crafting::is_special(r) && !known.contains(r))
        };
        if self.known.as_ref().is_some_and(secret) { ItemStack::EMPTY } else { crafting::craft(grid, width) }
    }
    /// Recomputes the result from the inputs.
    pub fn refresh(&mut self) {
        match self.kind {
            Kind::Inventory => self.inv[0] = self.allowed(&self.inv[1..5], 2),
            Kind::Crafting => {
                self.own[0] = self.allowed(&self.own[1..10], 3);
                if self.own[0].has(component::MAP_POST_PROCESSING) && !crate::maps::can_zoom_out(&self.own[0], &self.maps) {
                    self.own[0] = ItemStack::EMPTY;
                }
            }
            Kind::Crafter => self.own[9] = crafting::craft(&self.own[..9], 3),
            Kind::Anvil => self.own[2] = self.anvil(),
            Kind::Grindstone => self.own[2] = grind(&self.own[0], &self.own[1]),
            Kind::Stonecutter => {
                let options = crafting::stonecutting(&self.own[0]);
                let chosen = usize::try_from(self.station.selected).ok().and_then(|i| options.get(i));
                self.own[1] = chosen.map_or(ItemStack::EMPTY, |c| c.result.clone());
                if chosen.is_none() {
                    self.station.selected = -1;
                }
            }
            Kind::Smithing => self.own[3] = crafting::smith(&self.own[0], &self.own[1], &self.own[2]),
            Kind::Enchanting => self.station.offers = enchanting::offers(&self.own[0], self.station.shelves, self.station.seed),
            Kind::Loom => self.own[3] = self.weave(),
            Kind::Merchant => self.own[2] = self.trade().map_or(ItemStack::EMPTY, |(i, _)| self.station.trades[i].gives.clone()),
            Kind::Cartography => {
                self.own[2] = crate::maps::work(&self.own[0], &self.own[1], &self.maps);
            }
            _ => {}
        }
    }

    /// The offer that is paid for, and whether the payment lies the other way round.
    fn trade(&self) -> Option<(usize, bool)> {
        let trades = &self.station.trades;
        // the first one stands for "nothing chosen", as for the client
        let chosen = usize::try_from(self.station.selected).ok().filter(|i| (1..trades.len()).contains(i));
        [false, true].into_iter().find_map(|swapped| {
            let (a, b) = if swapped { (&self.own[1], &self.own[0]) } else { (&self.own[0], &self.own[1]) };
            let i = chosen.filter(|i| trades[*i].paid(a, b)).or_else(|| trades.iter().position(|t| chosen.is_none() && t.paid(a, b)))?;
            Some((i, swapped))
        })
    }
    /// An offer was picked from the list: moves the payment into place.
    pub fn pick_trade(&mut self, i: usize) {
        let Some(t) = self.station.trades.get(i).cloned() else { return };
        self.station.selected = i as i32;
        for k in 0..2 {
            let mut old = std::mem::take(&mut self.own[k]);
            self.move_to(&mut old, 3, 39, true);
            self.own[k] = old;
        }
        if !self.own[0].is_empty() || !self.own[1].is_empty() {
            return;
        }
        for (want, k) in [(&t.wants, 0), (&t.also, 1)] {
            for i in 9..45 {
                let (to, from) = (&mut self.own[k], &mut self.inv[i]);
                if !want.is_empty() && from.id == want.id && (to.is_empty() || to.stacks_with(from)) {
                    let got = from.take(from.max_stack() - to.count);
                    if !got.is_empty() {
                        *to = ItemStack { count: to.count + got.count, ..got };
                    }
                }
            }
        }
    }

    /// The result was taken: use up what it is made of.
    pub(super) fn made(&mut self, out: &ItemStack) {
        match self.kind {
            Kind::Inventory | Kind::Crafting => {
                let (grid, width) = if self.kind == Kind::Inventory { (&mut self.inv[1..5], 2) } else { (&mut self.own[1..10], 3) };
                self.fx.push(made(crafting::recipe_for(grid, width), out, grid));
                let left = crafting::consume(grid, out);
                left.into_iter().for_each(|i| self.give(i));
            }
            Kind::Anvil => {
                if !self.creative {
                    self.levels -= self.station.cost;
                }
                self.own[0] = ItemStack::EMPTY;
                match self.station.units {
                    0 if self.station.only_renaming => {}
                    0 => self.own[1] = ItemStack::EMPTY,
                    n => drop(self.own[1].take(n)),
                }
                self.fx.push(Fx::AnvilUsed);
            }
            Kind::Grindstone => {
                let worth =
                    |s: &ItemStack| s.enchants().iter().filter(|e| !crafting::is_curse(e.0)).map(|e| enchanting::cost(e.0, e.1).0).sum::<i32>();
                let sum = worth(&self.own[0]) + worth(&self.own[1]);
                if sum > 0 {
                    let half = (sum + 1) / 2;
                    self.fx.push(Fx::Xp(half + rand::random_range(0..half)));
                }
                self.own[..2].fill(ItemStack::EMPTY);
                self.fx.push(Fx::Event(1042));
            }
            Kind::Stonecutter => {
                let options = crafting::stonecutting(&self.own[0]);
                let recipe = usize::try_from(self.station.selected).ok().and_then(|i| options.get(i)).map(|c| c.name);
                self.fx.push(made(recipe, out, &self.own[..1]));
                self.own[0].take(1);
                self.fx.push(Fx::Sound(sound::UI_STONECUTTER_TAKE_RESULT));
            }
            Kind::Smithing => {
                let recipe = crafting::smithing(&self.own[0], &self.own[1], &self.own[2]).map(|r| r.name);
                self.fx.push(made(recipe, out, &self.own[..3]));
                self.own[..3].iter_mut().for_each(|s| drop(s.take(1)));
                self.fx.push(Fx::Event(1044));
            }
            Kind::Loom => {
                self.own[..2].iter_mut().for_each(|s| drop(s.take(1)));
                self.fx.push(Fx::Sound(sound::UI_LOOM_TAKE_RESULT));
            }
            Kind::Merchant => {
                if let Some((i, swapped)) = self.trade() {
                    let t = &mut self.station.trades[i];
                    t.uses += 1;
                    self.own[swapped as usize].take(t.wants.count);
                    self.own[!swapped as usize].take(t.also.count);
                    self.fx.push(Fx::Traded(i));
                }
            }
            Kind::Cartography => {
                self.own[..2].iter_mut().for_each(|s| drop(s.take(1)));
                self.fx.push(Fx::Sound(sound::UI_CARTOGRAPHY_TABLE_TAKE_RESULT));
            }
            _ => {}
        }
        self.refresh();
    }

    /// A button inside the window. Returns whether it did something.
    pub fn button(&mut self, n: i32) -> bool {
        match self.kind {
            Kind::Stonecutter if (0..crafting::stonecutting(&self.own[0]).len() as i32).contains(&n) => self.station.selected = n,
            Kind::Loom if (0..patterns(&self.own[2]).len() as i32).contains(&n) => self.station.selected = n,
            Kind::Enchanting => return self.enchant(n),
            _ => return false,
        }
        self.refresh();
        true
    }

    fn enchant(&mut self, n: i32) -> bool {
        let Some(offer) = usize::try_from(n).ok().and_then(|n| self.station.offers.get(n)) else { return false };
        let (pay, target) = (n + 1, &self.own[0]);
        let affordable = self.creative || self.own[1].count >= pay && self.levels >= pay.max(offer.cost);
        if offer.cost <= 0 || target.is_empty() || !affordable {
            return false;
        }
        let list = enchanting::roll(target, offer.cost, self.station.seed.wrapping_add(n));
        if list.is_empty() {
            return false;
        }
        let new = enchanting::apply(target, &list);
        self.fx.push(Fx::Enchanted(new.clone(), pay));
        self.own[0] = new;
        if !self.creative {
            self.levels -= pay;
            self.own[1].take(pay);
        }
        self.station.seed = rand::random();
        self.fx.push(Fx::Sound(sound::BLOCK_ENCHANTMENT_TABLE_USE));
        self.refresh();
        true
    }

    fn weave(&mut self) -> ItemStack {
        let options = patterns(&self.own[2]);
        let (banner, dye) = (&self.own[0], &self.own[1]);
        if banner.is_empty() || dye.is_empty() {
            self.station.selected = -1;
            return ItemStack::EMPTY;
        }
        if options.len() == 1 {
            self.station.selected = 0;
        }
        let mut layers = banner.data(component::BANNER_PATTERNS).map_or(vec![], |n| n.as_list().to_vec());
        let pattern = usize::try_from(self.station.selected).ok().and_then(|i| options.get(i)).filter(|_| layers.len() < 6);
        let (Some(pattern), Some(color)) = (pattern, dye.text(component::DYE)) else {
            self.station.selected = -1;
            return ItemStack::EMPTY;
        };
        layers.push(compound! { "pattern" => format!("minecraft:{}", name_of("banner_pattern", *pattern)), "color" => color });
        let mut out = ItemStack { count: 1, ..banner.clone() };
        out.set_data(component::BANNER_PATTERNS, layers.into());
        out
    }

    /// Combines, repairs and renames. Sets the price as well.
    fn anvil(&mut self) -> ItemStack {
        let (a, b) = (&self.own[0], &self.own[1]);
        let st = &mut self.station;
        (st.cost, st.units, st.only_renaming) = (0, 0, false);
        if a.is_empty() {
            return ItemStack::EMPTY;
        }
        let (mut out, mut price) = (a.clone(), 0);
        let max = a.max_damage();
        if !b.is_empty() {
            let book = b.has(component::STORED_ENCHANTMENTS);
            if max > 0 && repairs(a, b) {
                while st.units < b.count && out.damage() > 0 {
                    out.set_damage(out.damage() - out.damage().min(max / 4).max(1));
                    st.units += 1;
                }
                if st.units == 0 {
                    return ItemStack::EMPTY;
                }
                price += st.units;
            } else {
                if !book && (a.id != b.id || max == 0) {
                    return ItemStack::EMPTY;
                }
                if !book && max > 0 {
                    let left = max - a.damage() + b.max_damage() - b.damage() + max * 12 / 100;
                    if (max - left).max(0) < a.damage() {
                        out.set_damage((max - left).max(0));
                        price += 2;
                    }
                }
                let Some(fee) = combine(&mut out, &b.enchants(), book, self.creative) else { return ItemStack::EMPTY };
                price += if fee > 0 && a.count > 1 { 40 } else { fee };
            }
        }
        let repair_cost = a.int(component::REPAIR_COST).max(b.int(component::REPAIR_COST));
        let tax = a.int(component::REPAIR_COST).saturating_add(b.int(component::REPAIR_COST));
        let mut naming = 0;
        match st.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(_) if st.name.as_deref() == Some(&display_name(a)) => {}
            Some(_) => {
                naming = 1;
                out.set_data(component::CUSTOM_NAME, Nbt::from(st.name.as_deref().unwrap_or("")));
            }
            // the client only sends an empty name to clear one
            None if st.name.is_some() && a.has(component::CUSTOM_NAME) => {
                naming = 1;
                out.clear_component(component::CUSTOM_NAME);
            }
            None => {}
        }
        price += naming;
        if price <= 0 {
            return ItemStack::EMPTY;
        }
        st.only_renaming = naming == price;
        st.cost = tax.saturating_add(price);
        if st.only_renaming {
            st.cost = st.cost.min(39);
        } else {
            out.set_data(component::REPAIR_COST, Nbt::Int(repair_cost.saturating_mul(2).saturating_add(1)));
        }
        if st.cost >= 40 && !self.creative { ItemStack::EMPTY } else { out }
    }
}

fn made(recipe: Option<&'static str>, item: &ItemStack, from: &[ItemStack]) -> Fx {
    let from = from.iter().filter(|i| !i.is_empty()).cloned().collect();
    Fx::Made { recipe, item: item.clone(), from }
}

/// Adds enchantments the way an anvil does and returns the price, `None` if none of them fit.
fn combine(out: &mut ItemStack, add: &Enchants, book: bool, creative: bool) -> Option<i32> {
    let (mut have, mut price, mut any) = (out.enchants(), 0, add.is_empty());
    for &(id, level) in add {
        let info = &ENCHANTMENTS[name_of("enchantment", id)];
        let mut fits = creative || out.id == item::ENCHANTED_BOOK || holder_set("item", &info["supported_items"]).contains(&out.id);
        for (other, _) in have.iter().filter(|h| h.0 != id) {
            if !enchanting::compatible(id, *other) {
                fits = false;
                price += 1;
            }
        }
        if !fits {
            continue;
        }
        any = true;
        let old = have.iter().find(|h| h.0 == id).map_or(0, |h| h.1);
        let level = if old == level { level + 1 } else { level.max(old) }.min(info["max_level"].as_i64().unwrap_or(1) as i32);
        have.retain(|h| h.0 != id);
        have.push((id, level));
        let fee = info["anvil_cost"].as_i64().unwrap_or(1) as i32;
        price += level * if book { (fee / 2).max(1) } else { fee };
    }
    out.set_enchants(&have);
    any.then_some(price)
}

/// Name shown for an item, as the anvil's text field has it.
fn display_name(s: &ItemStack) -> String {
    match s.data(component::CUSTOM_NAME) {
        Some(Nbt::String(t)) => t,
        Some(n) => n.str("text").unwrap_or("").to_owned(),
        None => Text(item_components(s.id)["item_name"].clone()).to_plain(),
    }
}

fn grind(a: &ItemStack, b: &ItemStack) -> ItemStack {
    if a.count > 1 || b.count > 1 {
        return ItemStack::EMPTY;
    }
    let mut out = match (a.is_empty(), b.is_empty()) {
        (true, true) => return ItemStack::EMPTY,
        (false, false) => {
            if a.id != b.id {
                return ItemStack::EMPTY;
            }
            let mut out = a.clone();
            if a.max_damage() > 0 {
                let max = a.max_damage().max(b.max_damage());
                let left = a.max_damage() - a.damage() + b.max_damage() - b.damage() + max * 5 / 100;
                out.set_data(component::MAX_DAMAGE, Nbt::Int(max));
                out.set_damage((max - left).max(0));
            } else if a.max_stack() < 2 || a != b {
                return ItemStack::EMPTY;
            } else {
                out.count = 2;
            }
            let mut e = out.enchants();
            crafting::merge_enchants(&mut e, &b.enchants());
            out.set_enchants(&e);
            out
        }
        (blank, _) => {
            let one = if blank { b } else { a };
            if one.enchants().is_empty() {
                return ItemStack::EMPTY;
            }
            one.clone()
        }
    };
    let mut curses = out.enchants();
    curses.retain(|e| crafting::is_curse(e.0));
    out.set_enchants(&curses);
    if out.id == item::ENCHANTED_BOOK && curses.is_empty() {
        out.id = item::BOOK;
    }
    out.set_data(component::REPAIR_COST, Nbt::Int((1 << curses.len().min(16)) - 1));
    out
}

/// Banner patterns a loom offers, in the client's order.
fn patterns(item: &ItemStack) -> Vec<u16> {
    let set = if item.is_empty() { "#no_item_required" } else { item_components(item.id)["provides_banner_patterns"].as_str().unwrap_or("") };
    gourd_data::tag("banner_pattern", set).to_vec()
}

#[cfg(test)]
mod tests {
    use super::super::click::input::*;
    use super::*;
    use gourd_data::{enchantment, item::*};

    fn station(kind: Kind, own: &[ItemStack]) -> View {
        let mut o = own.to_vec();
        o.resize(kind.loose(), ItemStack::EMPTY);
        let mut v = View::new(kind, o, vec![ItemStack::EMPTY; 46]);
        v.levels = 30;
        v.refresh();
        v
    }
    fn one(id: u16) -> ItemStack {
        ItemStack::new(id, 1)
    }
    fn with(id: u16, damage: i32, e: &[(u16, i32)]) -> ItemStack {
        let mut s = one(id);
        s.set_damage(damage);
        s.set_enchants(&e.to_vec());
        s
    }

    #[test]
    fn anvil_repairs_and_combines() {
        let mut v = station(Kind::Anvil, &[with(IRON_SWORD, 200, &[]), ItemStack::new(IRON_INGOT, 5)]);
        assert_eq!((v.own[2].damage(), v.station.cost), (0, 4));
        v.click(2, 0, PICKUP);
        assert_eq!((v.cursor.id, v.own[1].count, v.levels), (IRON_SWORD, 1, 26));
        assert_eq!(v.fx, [Fx::AnvilUsed]);

        let sharp = enchantment::SHARPNESS;
        let v = station(Kind::Anvil, &[with(IRON_SWORD, 0, &[(sharp, 3)]), with(IRON_SWORD, 0, &[(sharp, 3), (enchantment::SMITE, 1)])]);
        assert_eq!((v.own[2].enchants(), v.station.cost), (vec![(sharp, 4)], 5));
        assert_eq!(v.own[2].int(component::REPAIR_COST), 1);

        let v = station(Kind::Anvil, &[with(IRON_PICKAXE, 0, &[]), with(ENCHANTED_BOOK, 0, &[(sharp, 3)])]);
        assert!(v.own[2].is_empty());
    }

    #[test]
    fn anvil_renames_and_wants_levels() {
        let mut v = station(Kind::Anvil, &[ItemStack::new(STONE, 64)]);
        assert!(v.own[2].is_empty());
        v.station.name = Some("Rock".into());
        v.refresh();
        assert_eq!((v.own[2].count, v.station.cost), (64, 1));
        v.levels = 0;
        v.click(2, 0, PICKUP);
        v.click(2, 0, QUICK_MOVE);
        assert!(v.cursor.is_empty() && !v.own[0].is_empty(), "too expensive");
        v.levels = 1;
        v.click(2, 0, QUICK_MOVE);
        assert_eq!((v.inv[44].count, v.levels), (64, 0));
        assert_eq!(v.inv[44].text(component::CUSTOM_NAME).as_deref(), Some("Rock"));
    }

    #[test]
    fn grindstone() {
        let mut v = station(Kind::Grindstone, &[with(IRON_SWORD, 100, &[(enchantment::SHARPNESS, 2), (enchantment::VANISHING_CURSE, 1)])]);
        assert_eq!(v.own[2].enchants(), [(enchantment::VANISHING_CURSE, 1)]);
        v.click(2, 0, PICKUP);
        assert!(v.own[0].is_empty() && matches!(v.fx[0], Fx::Xp(6..12)));
        let v = station(Kind::Grindstone, &[with(ENCHANTED_BOOK, 0, &[(enchantment::SHARPNESS, 2)])]);
        assert_eq!(v.own[2], one(BOOK));
        let v = station(Kind::Grindstone, &[with(IRON_SWORD, 200, &[]), with(IRON_SWORD, 200, &[])]);
        assert_eq!(v.own[2].damage(), 250 - 112);
    }

    #[test]
    fn stonecutter_loom_and_smithing() {
        let mut v = station(Kind::Stonecutter, &[ItemStack::new(STONE, 3)]);
        assert!(!v.button(-1) && !v.button(1000) && v.button(0));
        v.click(1, 0, QUICK_MOVE);
        assert!(v.own[0].is_empty() && v.station.selected == -1);

        let mut v = station(Kind::Loom, &[one(WHITE_BANNER), one(RED_DYE)]);
        assert!(v.button(3));
        v.click(3, 0, PICKUP);
        assert_eq!(v.cursor.data(component::BANNER_PATTERNS).unwrap().as_list()[0].str("color"), Some("red"));
        assert!(v.own[0].is_empty() && v.own[1].is_empty());

        let mut v = station(Kind::Smithing, &[one(NETHERITE_UPGRADE_SMITHING_TEMPLATE), one(DIAMOND_SWORD), one(NETHERITE_INGOT)]);
        v.click(3, 0, PICKUP);
        assert_eq!(v.cursor.id, NETHERITE_SWORD);
        assert!(v.own.iter().all(ItemStack::is_empty));
    }

    #[test]
    fn enchanting_costs_and_enchants() {
        let mut v = station(Kind::Enchanting, &[one(DIAMOND_SWORD), ItemStack::new(LAPIS_LAZULI, 3)]);
        v.station.shelves = 15;
        v.refresh();
        assert_eq!(v.station.offers[2].cost, 30);
        let clue = v.station.offers[2];
        v.levels = 29;
        assert!(!v.button(2));
        v.levels = 30;
        assert!(v.button(2));
        assert_eq!((v.levels, v.own[1].count), (27, 0));
        assert!(v.own[0].enchants().contains(&(clue.clue as u16, clue.level)), "the hint is always part of the result");
        assert_eq!(v.station.offers, [Offer::NONE; 3], "enchanted items can't be enchanted again");
        let mut v = station(Kind::Enchanting, &[one(BOOK), ItemStack::new(LAPIS_LAZULI, 3)]);
        assert!(v.button(0));
        assert_eq!(v.own[0].id, ENCHANTED_BOOK);
        assert!(!v.own[0].enchants().is_empty());
    }
}
