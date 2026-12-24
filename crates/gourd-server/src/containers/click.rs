//! What clicks in a window do, on a copy of its contents: no server state, so every rule can be tested on its own.
use super::Kind;
use super::stations::{Fx, Station};
use crate::components::ItemExt;
use crate::crafting;
use crate::inventory::{HOTBAR, OFFHAND};
use gourd_data::{component, in_tag, item};
use gourd_protocol::{ItemStack, Nbt};

/// The outside of a window.
pub const OUTSIDE: i32 = -999;

/// Kinds of clicks as numbered by the protocol.
pub mod input {
    pub const PICKUP: i32 = 0;
    pub const QUICK_MOVE: i32 = 1;
    pub const SWAP: i32 = 2;
    pub const CLONE: i32 = 3;
    pub const THROW: i32 = 4;
    pub const DRAG: i32 = 5;
    pub const PICKUP_ALL: i32 = 6;
}

/// A drag in progress: which button, and the slots so far.
#[derive(Clone, Debug, Default)]
pub struct Drag {
    kind: Option<i32>,
    slots: Vec<usize>,
}

/// A window and everything a click can change.
pub struct View {
    pub kind: Kind,
    /// Slots of the window itself; they come before the player's.
    pub own: Vec<ItemStack>,
    /// The player inventory, numbered as in `inventory.rs`.
    pub inv: Vec<ItemStack>,
    pub cursor: ItemStack,
    pub drag: Drag,
    pub creative: bool,
    pub levels: i32,
    pub station: Station,
    /// The maps at hand: id, scale, locked.
    pub maps: Vec<(i32, u8, bool)>,
    /// The only recipes that can be crafted, if there is a limit.
    pub known: Option<std::collections::BTreeSet<&'static str>>,
    /// Selected entry of the bundle in this slot.
    pub bundle: Option<(usize, usize)>,
    /// Thrown out by the click.
    pub drops: Vec<ItemStack>,
    pub fx: Vec<Fx>,
}

enum Loc {
    Own(usize),
    Inv(usize),
}

impl View {
    pub fn new(kind: Kind, own: Vec<ItemStack>, inv: Vec<ItemStack>) -> Self {
        Self {
            kind,
            own,
            inv,
            cursor: ItemStack::EMPTY,
            drag: Drag::default(),
            creative: false,
            levels: 0,
            station: Station::default(),
            maps: vec![],
            known: None,
            bundle: None,
            drops: vec![],
            fx: vec![],
        }
    }
    /// Number of slots.
    pub fn len(&self) -> usize {
        match self.kind {
            Kind::Inventory => 46,
            Kind::Lectern => 1,
            _ => self.own.len() + 36,
        }
    }
    fn loc(&self, i: usize) -> Loc {
        match self.kind {
            Kind::Inventory => Loc::Inv(i),
            // its result comes last
            Kind::Crafter if i == 45 => Loc::Own(9),
            Kind::Crafter if i >= 9 => Loc::Inv(i),
            _ if i < self.own.len() => Loc::Own(i),
            _ => Loc::Inv(i - self.own.len() + 9),
        }
    }
    pub fn slot(&self, i: usize) -> &ItemStack {
        match self.loc(i) {
            Loc::Own(i) => &self.own[i],
            Loc::Inv(i) => &self.inv[i],
        }
    }
    fn slot_mut(&mut self, i: usize) -> &mut ItemStack {
        match self.loc(i) {
            Loc::Own(i) => &mut self.own[i],
            Loc::Inv(i) => &mut self.inv[i],
        }
    }
    fn put(&mut self, i: usize, item: ItemStack) {
        *self.slot_mut(i) = if item.is_empty() { ItemStack::EMPTY } else { item };
        self.changed(i);
    }
    /// Updates results after a slot changed.
    fn changed(&mut self, i: usize) {
        match (self.kind, self.loc(i)) {
            (Kind::Inventory, Loc::Inv(1..=4)) | (_, Loc::Own(_)) => self.refresh(),
            _ => {}
        }
    }

    /// Slots nothing can be put into and whose content appears when something is made.
    fn is_result(&self, i: usize) -> bool {
        match self.kind {
            Kind::Furnace(_) => i == 2,
            k => k.result() == Some(i),
        }
    }
    pub fn accepts(&self, i: usize, item: &ItemStack) -> bool {
        if self.is_result(i) {
            return false;
        }
        match self.loc(i) {
            Loc::Inv(slot @ 5..=8) => armour_slot(item) == Some(slot),
            Loc::Inv(_) => true,
            Loc::Own(i) => self.kind.accepts(i, item, &self.station),
        }
    }
    /// How many of an item fit into a slot.
    pub fn limit(&self, i: usize, item: &ItemStack) -> i32 {
        let slot = match self.loc(i) {
            Loc::Inv(5..=8) => 1,
            Loc::Inv(_) => 99,
            Loc::Own(i) => self.kind.limit(i, item),
        };
        slot.min(item.max_stack())
    }
    fn can_take(&self, i: usize) -> bool {
        match (self.kind, self.loc(i)) {
            (Kind::Anvil, Loc::Own(2)) => self.station.cost > 0 && (self.creative || self.levels >= self.station.cost),
            (Kind::Crafter, Loc::Own(9)) | (Kind::Lectern | Kind::Custom, _) => false,
            (_, Loc::Inv(slot @ 5..=8)) => self.creative || !prevents_removal(&self.inv[slot]),
            _ => true,
        }
    }
    /// Takes up to `n` items. Results only come as a whole, and use up what they are made of.
    fn take(&mut self, i: usize, n: i32) -> ItemStack {
        if self.kind.result() == Some(i) {
            let out = std::mem::take(self.slot_mut(i));
            if !out.is_empty() {
                self.made(&out);
            }
            return out;
        }
        let out = self.slot_mut(i).take(n);
        self.taken(i, &out);
        self.changed(i);
        out
    }
    /// Something was taken out of a slot that fills by itself.
    fn taken(&mut self, i: usize, item: &ItemStack) {
        match (self.kind, self.loc(i)) {
            (Kind::Furnace(_), Loc::Own(2)) if !item.is_empty() => self.fx.push(Fx::Smelted(item.clone())),
            (Kind::Brewing, Loc::Own(0..=2)) => {
                let potion = item.component(gourd_data::component::POTION_CONTENTS).and_then(|b| {
                    let mut r = gourd_protocol::Reader::new(b);
                    r.bool().ok().filter(|b| *b)?;
                    r.varint().ok()
                });
                self.fx.extend(potion.map(|p| Fx::Brewed(p as u16)));
            }
            _ => {}
        }
    }
    /// Puts up to `n` of the cursor's items into a slot that is empty or holds the same.
    fn insert_cursor(&mut self, i: usize, n: i32) {
        let n = n.min(self.limit(i, &self.cursor) - self.slot(i).count.max(0)).max(0);
        let mut item = self.cursor.take(n);
        if !item.is_empty() {
            item.count += self.slot(i).count.max(0);
            self.put(i, item);
        }
    }
    pub fn give(&mut self, mut item: ItemStack) {
        for i in (HOTBAR..OFFHAND).chain(9..HOTBAR) {
            let s = &mut self.inv[i];
            if !item.is_empty() && s.stacks_with(&item) {
                let n = (s.max_stack() - s.count).clamp(0, item.count);
                s.count += n;
                item.take(n);
            }
        }
        for i in (HOTBAR..OFFHAND).chain(9..HOTBAR) {
            if !item.is_empty() && self.inv[i].is_empty() {
                self.inv[i] = item.take(item.max_stack());
            }
        }
        if !item.is_empty() {
            self.drops.push(item);
        }
    }

    /// Runs one click. Slots outside the window are ignored.
    pub fn click(&mut self, slot: i32, button: i32, input: i32) {
        if input == input::DRAG {
            return self.drag(slot, button);
        }
        if std::mem::take(&mut self.drag).kind.is_some() {
            return;
        }
        let at = usize::try_from(slot).ok().filter(|i| *i < self.len());
        match (input, at) {
            (input::PICKUP | input::QUICK_MOVE, None) if slot == OUTSIDE && button < 2 => {
                let n = if button == 0 { i32::MAX } else { 1 };
                let item = self.cursor.take(n);
                self.drops.extend((!item.is_empty()).then_some(item));
            }
            (input::PICKUP, Some(i)) if button == 0 || button == 1 => self.pickup(i, button == 1),
            (input::QUICK_MOVE, Some(i)) if (button == 0 || button == 1) && self.can_take(i) => {
                let id = self.slot(i).id;
                while !self.slot(i).is_empty() && self.slot(i).id == id && self.quick_move(i) {}
            }
            (input::SWAP, Some(i)) => match button {
                0..=8 => self.swap(i, HOTBAR + button as usize),
                40 => self.swap(i, OFFHAND),
                _ => {}
            },
            (input::CLONE, Some(i)) if self.creative && self.cursor.is_empty() && !self.slot(i).is_empty() => {
                let s = self.slot(i).clone();
                self.cursor = ItemStack { count: s.max_stack(), ..s };
            }
            (input::THROW, Some(i)) if self.cursor.is_empty() && self.can_take(i) => {
                let id = self.slot(i).id;
                loop {
                    let item = self.take(i, if button == 0 { 1 } else { i32::MAX });
                    if item.is_empty() {
                        break;
                    }
                    self.drops.push(item);
                    if button == 0 || self.slot(i).id != id {
                        break;
                    }
                }
            }
            (input::PICKUP_ALL, Some(i)) => self.pickup_all(i, button != 0),
            _ => {}
        }
    }

    fn pickup(&mut self, i: usize, right: bool) {
        if self.bundle_click(i, right) {
            return;
        }
        let s = self.slot(i).clone();
        if s.is_empty() {
            if !self.cursor.is_empty() && self.accepts(i, &self.cursor) {
                self.insert_cursor(i, if right { 1 } else { i32::MAX });
            }
        } else if !self.can_take(i) {
        } else if self.cursor.is_empty() {
            self.cursor = self.take(i, if right { (s.count + 1) / 2 } else { s.count });
        } else if self.accepts(i, &self.cursor) {
            if s.stacks_with(&self.cursor) {
                self.insert_cursor(i, if right { 1 } else { i32::MAX });
            } else if self.cursor.count <= self.limit(i, &self.cursor) {
                let item = std::mem::replace(&mut self.cursor, s);
                self.put(i, item);
            }
        } else if s.stacks_with(&self.cursor) && self.cursor.count + s.count <= self.cursor.max_stack() {
            let n = self.take(i, s.count).count;
            self.cursor.count += n;
        }
    }

    /// Exchanges a slot with a player slot (number keys, off hand key).
    fn swap(&mut self, i: usize, with: usize) {
        if matches!(self.loc(i), Loc::Inv(n) if n == with) {
            return;
        }
        let (a, b) = (self.inv[with].clone(), self.slot(i).clone());
        if a.is_empty() && b.is_empty() || !b.is_empty() && !self.can_take(i) || !a.is_empty() && !self.accepts(i, &a) {
            return;
        }
        if self.kind.result() == Some(i) {
            // in its place before the remains of the ingredients look for an empty slot
            self.inv[with] = std::mem::take(self.slot_mut(i));
            return self.made(&b);
        }
        let max = if a.is_empty() { 0 } else { self.limit(i, &a) };
        let got = self.take(i, i32::MAX);
        let mut rest = a.clone();
        let placed = rest.take(max);
        if !a.is_empty() {
            self.put(i, placed);
        }
        if rest.is_empty() {
            self.inv[with] = got;
        } else {
            self.inv[with] = rest;
            if !got.is_empty() {
                self.give(got);
            }
        }
        // the player's slot may belong to the crafting grid or be shown elsewhere
        self.refresh();
    }

    /// Double click: gathers matching items on the cursor.
    fn pickup_all(&mut self, i: usize, backward: bool) {
        if self.cursor.is_empty() || self.kind == Kind::Merchant || !self.slot(i).is_empty() && self.can_take(i) {
            return;
        }
        for full in [false, true] {
            for k in 0..self.len() {
                let k = if backward { self.len() - 1 - k } else { k };
                let s = self.slot(k);
                let want = self.cursor.max_stack() - self.cursor.count;
                if want <= 0 {
                    return;
                }
                if s.is_empty() || !s.stacks_with(&self.cursor) || !self.can_take(k) || self.kind.result() == Some(k) {
                    continue;
                }
                // full stacks only when nothing else is left; furnace results only as a whole
                if !full && s.count >= s.max_stack() || self.is_result(k) && s.count > want {
                    continue;
                }
                let got = self.take(k, want);
                self.cursor.count += got.count;
            }
        }
    }

    fn drag(&mut self, slot: i32, button: i32) {
        let (phase, kind) = (button & 3, button >> 2 & 3);
        let old = self.drag.kind;
        if self.cursor.is_empty() || old.is_some() && old != Some(kind) || old.is_none() != (phase == 0) || kind > 2 || kind == 2 && !self.creative {
            self.drag = Drag::default();
            return;
        }
        match phase {
            0 => self.drag = Drag { kind: Some(kind), slots: vec![] },
            1 => {
                let Some(i) = usize::try_from(slot).ok().filter(|i| *i < self.len()) else { return };
                let room = kind == 2 || self.cursor.count > self.drag.slots.len() as i32;
                if self.can_drag_to(i) && room && !self.drag.slots.contains(&i) {
                    self.drag.slots.push(i);
                }
            }
            _ => {
                let slots = std::mem::take(&mut self.drag).slots;
                if let [one] = slots[..] {
                    return self.click(one as i32, kind, input::PICKUP);
                }
                let source = self.cursor.clone();
                for i in &slots {
                    if !self.can_drag_to(*i) || kind != 2 && source.count < slots.len() as i32 {
                        continue;
                    }
                    let had = self.slot(*i).count.max(0);
                    let share = match kind {
                        0 => source.count / slots.len() as i32,
                        1 => 1,
                        _ => source.max_stack(),
                    };
                    let count = (had + share).min(self.limit(*i, &source)).max(had);
                    self.put(*i, ItemStack { count, ..source.clone() });
                    self.cursor.take(count - had);
                }
            }
        }
    }
    fn can_drag_to(&self, i: usize) -> bool {
        let s = self.slot(i);
        let fits = s.is_empty() || s.stacks_with(&self.cursor) && s.count <= s.max_stack();
        fits && self.accepts(i, &self.cursor) && self.kind != Kind::Custom
    }

    /// Moves items into slots `from..to`: onto the same items first, then into one empty slot.
    pub(super) fn move_to(&mut self, item: &mut ItemStack, from: usize, to: usize, backward: bool) -> bool {
        let before = item.count;
        let order: Vec<usize> = if backward { (from..to).rev().collect() } else { (from..to).collect() };
        let stackable = item.max_stack() > 1;
        for &i in order.iter().filter(|_| stackable) {
            let s = self.slot(i);
            if item.is_empty() || s.is_empty() || !s.stacks_with(item) || self.is_result(i) {
                continue;
            }
            let n = (self.limit(i, item) - s.count).clamp(0, item.count);
            self.slot_mut(i).count += n;
            item.take(n);
        }
        if !item.is_empty()
            && let Some(&i) = order.iter().find(|i| self.slot(**i).is_empty() && self.accepts(**i, item))
        {
            let n = self.limit(i, item);
            *self.slot_mut(i) = item.take(n);
        }
        item.count != before
    }

    /// Shift click. Returns whether anything moved.
    fn quick_move(&mut self, i: usize) -> bool {
        let mut item = self.slot(i).clone();
        if self.kind.result() == Some(i) {
            let (from, to) = if self.kind == Kind::Inventory { (9, 45) } else { (self.own.len(), self.len()) };
            let made = item.clone();
            if !self.can_take(i) || !self.move_to(&mut item, from, to, true) {
                return false;
            }
            *self.slot_mut(i) = ItemStack::EMPTY;
            self.made(&made);
            self.drops.extend((!item.is_empty()).then_some(item));
            return true;
        }
        let routes = self.routes(i, &item);
        // the slot must not take part in its own move
        *self.slot_mut(i) = ItemStack::EMPTY;
        let before = item.clone();
        let moved = routes.into_iter().any(|(from, to, backward)| self.move_to(&mut item, from, to, backward));
        let count = before.count - item.count.max(0);
        *self.slot_mut(i) = item;
        if moved {
            self.taken(i, &ItemStack { count, ..before });
            self.refresh();
        }
        moved
    }
    /// Where a shift click tries to put an item: slot ranges, and whether they are filled from the end.
    fn routes(&self, i: usize, item: &ItemStack) -> Vec<(usize, usize, bool)> {
        let own = self.own.len();
        let single = |i: usize| vec![(i, i + 1, false)];
        if self.kind == Kind::Inventory {
            if i >= 9
                && let Some(a) = armour_slot(item).or(is_offhand_item(item).then_some(OFFHAND))
                && a != i
                && self.inv[a].is_empty()
            {
                return single(a);
            }
            return match i {
                9..36 => vec![(HOTBAR, OFFHAND, false)],
                36..45 => vec![(9, HOTBAR, false)],
                _ => vec![(9, OFFHAND, false)],
            };
        }
        if self.kind == Kind::Lectern {
            return vec![];
        }
        // the crafter's result sits behind the player's slots
        let (own, end) = if self.kind == Kind::Crafter { (9, 45) } else { (own, own + 36) };
        let (main, hotbar) = (own, own + 27);
        let other = if i < hotbar { (hotbar, end, false) } else { (main, hotbar, false) };
        if i < own {
            let backward = matches!(
                self.kind,
                Kind::Chest | Kind::Mount | Kind::Shulker | Kind::Hopper | Kind::Dispenser | Kind::Enchanting | Kind::Crafter | Kind::Beacon
            ) || self.is_result(i);
            return vec![(own, end, backward)];
        }
        match self.kind {
            Kind::Merchant => vec![other],
            Kind::Mount => match crate::mobs::gear_slot(self.station.mount, item.id).map(|g| 1 - g) {
                Some(i) if self.own[i].is_empty() => single(i),
                _ if own > 2 => vec![(2, own, false), other],
                _ => vec![other],
            },
            Kind::Crafting => vec![(1, 10, false), other],
            Kind::Furnace(kind) => {
                if crafting::cooking(kind, item).is_some() {
                    single(0)
                } else if crafting::burn_time(item) > 0 {
                    single(1)
                } else {
                    vec![other]
                }
            }
            Kind::Brewing => {
                if item.has(component::BREWING_FUEL) {
                    vec![(4, 5, false), (3, 4, false)]
                } else if crafting::is_reagent(item) {
                    single(3)
                } else if crafting::is_brewing_input(item) {
                    vec![(0, 3, false)]
                } else {
                    vec![other]
                }
            }
            Kind::Stonecutter => {
                if crafting::stonecutting(item).is_empty() {
                    vec![other]
                } else {
                    single(0)
                }
            }
            Kind::Beacon => {
                // only a single one, as the slot holds no more
                if self.own[0].is_empty() && item.count == 1 && self.accepts(0, item) { single(0) } else { vec![other] }
            }
            Kind::Enchanting => single(if item.id == item::LAPIS_LAZULI { 1 } else { 0 }),
            Kind::Grindstone => {
                if self.own[0].is_empty() || self.own[1].is_empty() {
                    vec![(0, 2, false)]
                } else {
                    vec![other]
                }
            }
            k => {
                let inputs = k.result().unwrap_or(own);
                if (0..inputs).any(|i| self.accepts(i, item)) { vec![(0, inputs, false)] } else { vec![other] }
            }
        }
    }

    /// Bundles take items with a left click and give them back with a right click.
    fn bundle_click(&mut self, i: usize, right: bool) -> bool {
        let slot = self.slot(i).clone();
        if self.cursor.has(component::BUNDLE_CONTENTS) {
            let mut bundle = self.cursor.clone();
            if !right && !slot.is_empty() {
                if self.can_take(i) {
                    let n = Bundle::of(&bundle).room_for(&slot).min(slot.count);
                    let part = ItemStack { count: n, ..slot.clone() };
                    if n > 0 && (!self.is_result(i) || n == slot.count) && Bundle::edit(&mut bundle, |b| b.insert(part)).is_some() {
                        self.take(i, n);
                        self.cursor = bundle;
                    }
                }
                return true;
            }
            if right && slot.is_empty() {
                let Some(item) = take_from_bundle(&mut bundle) else { return true };
                if self.accepts(i, &item) && item.count <= self.limit(i, &item) {
                    self.cursor = bundle;
                    self.put(i, item);
                }
                return true;
            }
            return false;
        }
        if !slot.has(component::BUNDLE_CONTENTS) || right != self.cursor.is_empty() || !self.can_take(i) || self.is_result(i) {
            return false;
        }
        let mut bundle = slot;
        if right {
            let chosen = self.bundle.take().filter(|b| b.0 == i).map(|b| b.1);
            if let Some(item) = Bundle::edit(&mut bundle, |b| b.remove(chosen)).flatten() {
                self.cursor = item;
            }
        } else {
            let n = Bundle::of(&bundle).room_for(&self.cursor).min(self.cursor.count);
            let part = ItemStack { count: n, ..self.cursor.clone() };
            if n > 0 && Bundle::edit(&mut bundle, |b| b.insert(part)).is_some() {
                self.cursor.take(n);
            }
        }
        self.put(i, bundle);
        true
    }
}

struct Bundle(Vec<ItemStack>);
impl Bundle {
    fn of(s: &ItemStack) -> Self {
        Self(s.data(component::BUNDLE_CONTENTS).iter().flat_map(|n| n.as_list()).map(ItemStack::from_nbt).collect())
    }
    /// `None`, and nothing changed, if the bundle would not hold exactly this afterwards.
    fn edit<T>(s: &mut ItemStack, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        let mut b = Self::of(s);
        let out = f(&mut b);
        let mut new = s.clone();
        new.set_data(component::BUNDLE_CONTENTS, b.0.iter().map(ItemStack::to_nbt).collect::<Vec<Nbt>>().into());
        (Self::of(&new).0 == b.0).then(|| {
            *s = new;
            out
        })
    }
    /// Fraction of a bundle one item fills.
    fn weight(s: &ItemStack) -> f64 {
        if s.has(component::BUNDLE_CONTENTS) { Self::of(s).filled() + 1.0 / 16.0 } else { 1.0 / s.max_stack().max(1) as f64 }
    }
    fn filled(&self) -> f64 {
        self.0.iter().map(|i| Self::weight(i) * i.count as f64).sum()
    }
    fn room_for(&self, s: &ItemStack) -> i32 {
        if s.is_empty() || !fits_in_items(s) { 0 } else { ((1.0 - self.filled()) / Self::weight(s) + 1e-6).max(0.0) as i32 }
    }
    fn insert(&mut self, mut item: ItemStack) {
        if item.max_stack() > 1
            && let Some(i) = self.0.iter().position(|o| o.stacks_with(&item))
        {
            item.count += self.0.remove(i).count;
        }
        self.0.insert(0, item);
    }
    fn remove(&mut self, chosen: Option<usize>) -> Option<ItemStack> {
        let i = chosen.filter(|i| *i < self.0.len()).unwrap_or(0);
        (!self.0.is_empty()).then(|| self.0.remove(i))
    }
}

/// Takes out what lies on top of a bundle.
pub fn take_from_bundle(bundle: &mut ItemStack) -> Option<ItemStack> {
    Bundle::edit(bundle, |b| b.remove(None)).flatten()
}
/// Shulker boxes can't go into other containers that are items.
pub fn fits_in_items(s: &ItemStack) -> bool {
    !in_tag("item", "shulker_boxes", s.id)
}

fn equip_slot(s: &ItemStack) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let default = &gourd_data::item_components(s.id)["equippable"]["slot"];
    // the changed form is only known as raw bytes; it starts with the slot id
    match s.varint_component(component::EQUIPPABLE) {
        Some(n) => ["mainhand", "feet", "legs", "chest", "head", "offhand"].get(n as usize).map(|s| s.to_string()),
        None => default.as_str().map(str::to_owned),
    }
}
/// Inventory slot of an armour item.
pub fn armour_slot(s: &ItemStack) -> Option<usize> {
    ["head", "chest", "legs", "feet"].iter().position(|n| equip_slot(s).as_deref() == Some(n)).map(|i| i + 5)
}
fn is_offhand_item(s: &ItemStack) -> bool {
    equip_slot(s).as_deref() == Some("offhand")
}
fn prevents_removal(s: &ItemStack) -> bool {
    let prevents =
        |e: u16| gourd_data::ENCHANTMENTS[gourd_data::name_of("enchantment", e)]["effects"].get("minecraft:prevent_armor_change").is_some();
    !s.is_empty() && s.enchants().iter().any(|e| prevents(e.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::item::*;

    fn stack(id: u16, n: i32) -> ItemStack {
        ItemStack::new(id, n)
    }
    fn view(kind: Kind, own: usize) -> View {
        View::new(kind, vec![ItemStack::EMPTY; own], vec![ItemStack::EMPTY; 46])
    }
    fn total(v: &View, id: u16) -> i32 {
        v.own.iter().chain(&v.inv).chain(&v.drops).chain([&v.cursor]).filter(|s| s.id == id).map(|s| s.count).sum()
    }

    #[test]
    fn pickup_and_place() {
        let mut v = view(Kind::Chest, 27);
        v.own[0] = stack(STONE, 63);
        v.click(0, 1, input::PICKUP);
        assert_eq!((v.cursor.count, v.own[0].count), (32, 31));
        v.click(5, 1, input::PICKUP);
        v.click(0, 0, input::PICKUP);
        assert_eq!((v.cursor.count, v.own[0].count, v.own[5].count), (0, 62, 1));
        v.inv[36] = stack(DIRT, 5);
        v.click(27 + 27, 0, input::PICKUP);
        v.click(0, 0, input::PICKUP);
        assert_eq!((v.cursor.id, v.own[0].id), (STONE, DIRT), "swapped");
        v.click(OUTSIDE, 1, input::PICKUP);
        v.click(OUTSIDE, 0, input::PICKUP);
        assert_eq!(v.drops.iter().map(|d| d.count).collect::<Vec<_>>(), [1, 61]);
        for bad in [-1, -5, 63, 1000] {
            v.click(bad, 0, input::PICKUP);
        }
    }

    #[test]
    fn shift_click_routes() {
        let mut v = view(Kind::Chest, 27);
        v.inv[9] = stack(STONE, 64);
        v.own[3] = stack(STONE, 10);
        v.click(27, 0, input::QUICK_MOVE);
        assert_eq!((v.own[3].count, v.own[0].count, v.inv[9].count), (64, 10, 0));
        v.click(3, 0, input::QUICK_MOVE);
        assert_eq!(v.inv[44].count, 64, "to the end of the hotbar first");

        let mut v = view(Kind::Inventory, 0);
        v.inv[9] = stack(IRON_HELMET, 1);
        v.inv[10] = stack(SHIELD, 1);
        v.inv[11] = stack(STONE, 3);
        (9..12).for_each(|i| v.click(i, 0, input::QUICK_MOVE));
        assert_eq!((v.inv[5].id, v.inv[45].id, v.inv[36].count), (IRON_HELMET, SHIELD, 3));

        let mut v = view(Kind::Furnace("smelting"), 3);
        v.inv[9] = stack(RAW_IRON, 5);
        v.inv[10] = stack(COAL, 5);
        v.click(3, 0, input::QUICK_MOVE);
        v.click(4, 0, input::QUICK_MOVE);
        assert_eq!((v.own[0].count, v.own[1].count), (5, 5));
        assert!(!v.accepts(2, &stack(IRON_INGOT, 1)));

        let mut v = view(Kind::Brewing, 5);
        v.inv[9] = stack(BLAZE_POWDER, 64);
        v.click(5, 0, input::QUICK_MOVE);
        assert_eq!(v.own[4].count, 64);
    }

    #[test]
    fn crafting_only_what_is_known() {
        let mut v = view(Kind::Crafting, 10);
        v.own[1] = stack(OAK_LOG, 10);
        v.known = Some(["stick"].into());
        v.refresh();
        assert!(v.own[0].is_empty());
        v.click(0, 0, input::QUICK_MOVE);
        assert_eq!((v.own[1].count, v.inv.iter().filter(|i| !i.is_empty()).count()), (10, 0));
        v.known = Some(["oak_planks"].into());
        v.refresh();
        assert_eq!(v.own[0].count, 4);
    }

    #[test]
    fn crafting_many() {
        let mut v = view(Kind::Crafting, 10);
        v.own[1] = stack(OAK_LOG, 10);
        v.refresh();
        v.click(0, 0, input::PICKUP);
        v.click(0, 1, input::PICKUP);
        assert_eq!((v.cursor.count, v.own[1].count, v.own[0].count), (8, 8, 4));
        v.click(0, 0, input::QUICK_MOVE);
        assert_eq!((total(&v, OAK_PLANKS), total(&v, OAK_LOG)), (40, 0));
        assert!(v.own[0].is_empty());
        // no room: nothing is used up
        v.own[1] = stack(OAK_LOG, 1);
        v.inv = vec![stack(STONE, 64); 46];
        v.refresh();
        v.click(0, 0, input::QUICK_MOVE);
        assert_eq!(v.own[1].count, 1);
        // the result can't be filled or dragged onto
        v.cursor = stack(OAK_PLANKS, 1);
        v.own[1] = ItemStack::EMPTY;
        v.refresh();
        v.click(0, 0, input::PICKUP);
        assert!(v.own[0].is_empty());
    }

    #[test]
    fn dragging() {
        let mut v = view(Kind::Chest, 27);
        v.cursor = stack(STONE, 10);
        v.click(OUTSIDE, 0, input::DRAG);
        (0..3).for_each(|i| v.click(i, 1, input::DRAG));
        v.click(OUTSIDE, 2, input::DRAG);
        assert_eq!((v.own[0].count, v.own[1].count, v.own[2].count, v.cursor.count), (3, 3, 3, 1));
        // one each
        v.cursor = stack(STONE, 2);
        v.click(OUTSIDE, 4, input::DRAG);
        (0..3).for_each(|i| v.click(i, 5, input::DRAG));
        v.click(OUTSIDE, 6, input::DRAG);
        assert_eq!((v.own[0].count, v.own[1].count, v.own[2].count, v.cursor.count), (4, 4, 3, 0));
        // survival players can't clone by dragging
        v.cursor = stack(STONE, 1);
        v.click(OUTSIDE, 8, input::DRAG);
        v.click(9, 9, input::DRAG);
        v.click(OUTSIDE, 10, input::DRAG);
        assert_eq!(total(&v, STONE), 12);
    }

    #[test]
    fn number_keys_and_double_click() {
        let mut v = view(Kind::Chest, 27);
        v.own[0] = stack(STONE, 5);
        v.inv[36] = stack(DIRT, 7);
        v.click(0, 0, input::SWAP);
        assert_eq!((v.own[0].id, v.inv[36].id), (DIRT, STONE));
        v.click(0, 40, input::SWAP);
        assert_eq!((v.own[0].id, v.inv[45].id), (0, DIRT));
        v.click(0, 77, input::SWAP);

        v.own[1] = stack(STONE, 64);
        v.own[2] = stack(STONE, 20);
        v.cursor = stack(STONE, 1);
        v.click(9, 0, input::PICKUP_ALL);
        assert_eq!((v.cursor.count, v.own[1].count, v.own[2].count, v.inv[36].count), (64, 26, 0, 0), "smaller stacks go first");

        v.click(1, 0, input::CLONE);
        assert_eq!(v.cursor.count, 64);
        v.cursor = ItemStack::EMPTY;
        v.click(1, 2, input::CLONE);
        assert!(v.cursor.is_empty(), "only in creative");
        v.click(1, 1, input::THROW);
        assert_eq!((v.own[1].count, v.drops[0].count), (0, 26));
    }

    #[test]
    fn swapping_with_results() {
        let mut v = view(Kind::Inventory, 0);
        v.inv[1] = stack(OAK_LOG, 2);
        v.refresh();
        v.click(0, 3, input::SWAP);
        assert_eq!((v.inv[39].count, v.inv[1].count), (4, 1));
        v.click(0, 3, input::SWAP);
        assert_eq!((v.inv[39].count, v.inv[1].count), (4, 1), "a used slot can't be swapped into a result");
        v.click(0, 1, input::THROW);
        assert_eq!((v.drops[0].count, v.inv[1].count), (4, 0));
    }

    #[test]
    fn restricted_slots() {
        let mut v = view(Kind::Shulker, 27);
        v.cursor = stack(SHULKER_BOX, 1);
        v.click(0, 0, input::PICKUP);
        assert!(v.own[0].is_empty());
        let mut v = view(Kind::Inventory, 0);
        v.cursor = stack(STONE, 64);
        v.click(5, 0, input::PICKUP);
        assert!(v.inv[5].is_empty());
        v.inv[36] = stack(CARVED_PUMPKIN, 5);
        v.click(5, 0, input::SWAP);
        assert_eq!((v.inv[5].count, v.inv[36].count), (1, 4));
    }

    #[test]
    fn bundles() {
        let mut v = view(Kind::Chest, 27);
        v.own[0] = stack(BUNDLE, 1);
        v.cursor = stack(STONE, 40);
        v.click(0, 0, input::PICKUP);
        v.cursor = stack(DIRT, 40);
        v.click(0, 0, input::PICKUP);
        assert_eq!((v.cursor.count, Bundle::of(&v.own[0]).0.len()), (16, 2));
        v.cursor = ItemStack::EMPTY;
        v.click(0, 1, input::PICKUP);
        assert_eq!((v.cursor.id, v.cursor.count), (DIRT, 24));
    }

    #[test]
    fn remains_of_a_recipe_dont_replace_its_result() {
        let mut v = view(Kind::Crafting, 10);
        v.own[1] = stack(HONEY_BOTTLE, 2);
        v.refresh();
        v.click(0, 0, input::SWAP);
        assert_eq!((v.inv[36].id, v.inv[36].count, v.own[1].count), (SUGAR, 3, 1));
        assert_eq!(total(&v, GLASS_BOTTLE), 1, "the empty bottle must not vanish");
    }

    #[test]
    fn bundles_in_bundles() {
        // each holds the one before it and some dirt
        let mut v = view(Kind::Chest, 27);
        let mut inner = stack(STONE, 3);
        for n in 0..12 {
            v.cursor = stack(BUNDLE, 1);
            for item in [inner, stack(DIRT, 1)] {
                v.own[0] = item;
                v.click(0, 0, input::PICKUP);
                assert!(v.own[0].is_empty(), "level {n}");
            }
            inner = v.cursor.clone();
        }
        for n in 0..12 {
            v.own[0] = inner;
            assert_eq!(take_from_bundle(&mut v.own[0]).map(|i| i.id), Some(DIRT), "level {n}");
            inner = take_from_bundle(&mut v.own[0]).unwrap();
        }
        assert_eq!((inner.id, inner.count), (STONE, 3));
    }

    /// Bundles that can't be written down again are left alone, instead of losing or doubling what is in them.
    #[test]
    fn unreadable_items_stay_out_of_bundles() {
        let mut odd = stack(STONE, 1);
        odd.components.added = vec![(component::TOOL, vec![1, 2, 3])];
        let mut v = view(Kind::Chest, 27);
        v.own[0] = stack(BUNDLE, 1);
        v.cursor = odd.clone();
        v.click(0, 0, input::PICKUP);
        assert_eq!((&v.cursor, &v.own[0]), (&odd, &stack(BUNDLE, 1)));
        v.own[1] = odd.clone();
        v.cursor = stack(BUNDLE, 1);
        v.click(1, 0, input::PICKUP);
        assert_eq!((&v.cursor, &v.own[1]), (&stack(BUNDLE, 1), &odd));
    }

    /// Whatever a client sends, items are neither created nor lost.
    #[test]
    fn random_clicks_keep_items() {
        let kinds = [
            (Kind::Inventory, 0),
            (Kind::Chest, 27),
            (Kind::Chest, 54),
            (Kind::Shulker, 27),
            (Kind::Hopper, 5),
            (Kind::Dispenser, 9),
            (Kind::Crafting, 10),
            (Kind::Furnace("smelting"), 3),
            (Kind::Furnace("smoking"), 3),
            (Kind::Brewing, 5),
            (Kind::Anvil, 3),
            (Kind::Grindstone, 3),
            (Kind::Stonecutter, 2),
            (Kind::Smithing, 4),
            (Kind::Enchanting, 2),
            (Kind::Loom, 4),
            (Kind::Cartography, 3),
            (Kind::Crafter, 10),
            (Kind::Beacon, 1),
            (Kind::Lectern, 1),
            (Kind::Merchant, 3),
        ];
        for (kind, own) in kinds {
            // nothing that can be crafted in the grids
            let ids =
                [DIRT, EGG, MUSIC_DISC_13, if matches!(kind, Kind::Inventory | Kind::Crafting | Kind::Crafter) { ENDER_PEARL } else { LAPIS_LAZULI }];
            let mut v = view(kind, own);
            v.station.disabled = 0b101;
            for i in 9..45 {
                v.inv[i] = stack(ids[i % 5 % 4], [60, 9, 1, 13, 0][i % 5]);
            }
            v.refresh();
            hammer(v, 10_000, |v| ids.map(|i| total(v, i)).to_vec());
        }
    }

    /// The same where things are made: what is used up has to be worth what comes out.
    #[test]
    fn random_clicks_make_nothing_from_nothing() {
        for (kind, own) in [(Kind::Inventory, 0), (Kind::Crafting, 10)] {
            let mut v = view(kind, own);
            for i in 9..45 {
                v.inv[i] = [stack(RAW_COPPER, 40), stack(RAW_COPPER_BLOCK, 7), ItemStack::EMPTY][i % 3].clone();
            }
            hammer(v, 40_000, |v| {
                let result = v.slot(0);
                let own = |id: u16| total(v, id) - if result.id == id { result.count } else { 0 };
                vec![own(RAW_COPPER) + 9 * own(RAW_COPPER_BLOCK)]
            });
        }
        let trade = |wants, also, gives| crate::mobs::trade::Offer { wants, also, gives, uses: 0, max_uses: 40, xp: 1, ..Default::default() };
        let mut v = view(Kind::Merchant, 3);
        v.station.trades = vec![
            trade(stack(DIRT, 7), ItemStack::EMPTY, stack(EGG, 2)),
            trade(stack(EGG, 3), stack(DIRT, 2), stack(ENDER_PEARL, 1)),
            trade(stack(ENDER_PEARL, 1), ItemStack::EMPTY, stack(DIRT, 20)),
        ];
        for i in 9..45 {
            v.inv[i] = [stack(DIRT, 40), stack(EGG, 7), stack(ENDER_PEARL, 5)][i % 3].clone();
        }
        let sold = hammer(v, 40_000, |v| {
            let used = |i: usize| v.station.trades[i].uses;
            let own = |id: u16| total(v, id) - if v.own[2].id == id { v.own[2].count } else { 0 };
            vec![own(DIRT) + 7 * used(0) + 2 * used(1) - 20 * used(2), own(EGG) - 2 * used(0) + 3 * used(1), own(ENDER_PEARL) - used(1) + used(2)]
        });
        assert!(sold.station.trades.iter().map(|t| t.uses).sum::<i32>() > 10);
    }

    /// Clicks around and checks that something never changes.
    fn hammer(mut v: View, clicks: usize, worth: impl Fn(&View) -> Vec<i32>) -> View {
        use rand::{Rng, SeedableRng};
        let mut r = rand::rngs::StdRng::seed_from_u64(1);
        let (kind, before) = (v.kind, worth(&v));
        for n in 0..clicks {
            if kind == Kind::Merchant && r.random_bool(0.1) {
                v.pick_trade(r.random_range(0..4));
                v.refresh();
            }
            let slot = if r.random_bool(0.1) { OUTSIDE } else { r.random_range(-2..v.len() as i32 + 2) };
            let (button, input) = (r.random_range(0..12), r.random_range(0..7));
            v.click(slot, button, input);
            assert_eq!(worth(&v), before, "{kind:?} click {n}: {slot} {button} {input}");
            assert!(v.own.iter().chain(&v.inv).chain([&v.cursor]).all(|s| s.count <= s.max_stack().max(0) || s.is_empty()));
            let mut floor = std::mem::take(&mut v.drops);
            if n % 50 == 0 {
                floor.push(std::mem::take(&mut v.cursor));
            }
            // what doesn't fit stays on the floor until there is room
            floor.into_iter().filter(|i| !i.is_empty()).for_each(|i| v.give(i));
        }
        v
    }

    #[test]
    fn trading() {
        let trade = |wants, gives, max_uses| crate::mobs::trade::Offer {
            wants,
            also: ItemStack::EMPTY,
            gives,
            uses: 0,
            max_uses,
            xp: 1,
            ..Default::default()
        };
        let mut v = view(Kind::Merchant, 3);
        v.station.trades = vec![trade(stack(DIRT, 10), stack(EGG, 1), 4), trade(stack(DIRT, 10), stack(DIAMOND_SWORD, 1), 9)];
        v.inv.fill(stack(STONE, 64));
        (v.inv[9], v.inv[44]) = (stack(DIRT, 64), stack(DIRT, 25));
        v.pick_trade(1);
        v.refresh();
        assert_eq!((v.own[0].count, v.inv[44].count, v.own[2].id), (64, 25, DIAMOND_SWORD));
        // one free slot, so only one is bought
        v.click(2, 0, input::QUICK_MOVE);
        assert_eq!((v.own[0].count, v.station.trades[1].uses, total(&v, DIAMOND_SWORD)), (54, 1, 2));
        assert!(v.drops.is_empty());
        // number keys and throwing pay as well, until it is sold out
        v.inv[44] = ItemStack::EMPTY;
        v.pick_trade(0);
        v.refresh();
        v.inv[36] = ItemStack::EMPTY;
        v.click(2, 0, input::SWAP);
        assert_eq!((v.inv[36].id, v.inv[36].count, v.own[0].count), (EGG, 1, 44));
        v.click(2, 1, input::THROW);
        assert_eq!((v.drops.len(), v.station.trades[0].uses, v.own[0].count), (3, 4, 14));
        assert_eq!(v.own[2].id, DIAMOND_SWORD, "the other offer can still be paid");
    }
}
