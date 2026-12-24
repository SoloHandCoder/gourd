//! Player inventories. Slot numbers are the ones of the vanilla inventory window:
//! 0 crafting result, 1-4 crafting grid, 5-8 armour (head to feet), 9-35 main, 36-44 hotbar, 45 off hand.
use crate::entity::EntityId;
use crate::server::Server;
use gourd_protocol::ItemStack;

pub const HOTBAR: usize = 36;
pub const OFFHAND: usize = 45;

#[derive(Clone, Debug)]
pub struct Inventory {
    pub slots: Vec<ItemStack>,
    /// Hotbar index, 0-8.
    pub selected: usize,
    /// Item on the mouse cursor.
    pub cursor: ItemStack,
}
impl Default for Inventory {
    fn default() -> Self {
        Self { slots: vec![ItemStack::EMPTY; 46], selected: 0, cursor: ItemStack::EMPTY }
    }
}
impl Inventory {
    /// Slot index of a hand (0 main, 1 off).
    pub fn hand_slot(&self, hand: i32) -> usize {
        if hand == 1 { OFFHAND } else { HOTBAR + self.selected }
    }
    pub fn held(&self) -> &ItemStack {
        &self.slots[HOTBAR + self.selected]
    }
    /// Adds as much as fits (existing stacks, then hotbar, then main). Returns what is left.
    pub fn add(&mut self, mut item: ItemStack) -> ItemStack {
        let order = || (HOTBAR..HOTBAR + 9).chain(9..HOTBAR);
        for i in std::iter::once(HOTBAR + self.selected).chain([OFFHAND]).chain(order()) {
            let s = &mut self.slots[i];
            if !item.is_empty() && !s.is_empty() && s.stacks_with(&item) {
                let n = (s.max_stack() - s.count).clamp(0, item.count);
                s.count += n;
                item.count -= n;
            }
        }
        for i in order() {
            if !item.is_empty() && self.slots[i].is_empty() {
                let n = item.max_stack();
                self.slots[i] = item.take(n);
            }
        }
        if item.is_empty() { ItemStack::EMPTY } else { item }
    }
}

/// Is a number of an item within the limits clients insist on?
fn sane(id: u16, wire: &[u8]) -> bool {
    use gourd_data::component::*;
    let min = match id {
        DAMAGE => 0,
        MAX_DAMAGE | MAX_STACK_SIZE => 1,
        _ => return true,
    };
    let max = if id == MAX_STACK_SIZE { 99 } else { i32::MAX };
    gourd_protocol::Reader::new(wire).varint().is_ok_and(|n| (min..=max).contains(&n))
}

impl Server {
    /// Sends the whole inventory window.
    pub fn send_inventory(&mut self, id: EntityId) {
        crate::containers::send_all(self, id);
        self.held_item_changed(id);
    }
    /// Changes one inventory slot and tells the client.
    pub fn set_slot(&mut self, id: EntityId, slot: usize, item: ItemStack) {
        let Some(p) = self.players.get_mut(&id) else { return };
        p.inventory.slots[slot] = if item.is_empty() { ItemStack::EMPTY } else { item };
        crate::containers::sync(self, id);
        self.held_item_changed(id);
    }
    /// Gives an item, dropping what does not fit.
    pub fn give(&mut self, id: EntityId, item: ItemStack) {
        let Some(p) = self.players.get_mut(&id) else { return };
        let rest = p.inventory.add(item);
        crate::containers::sync(self, id);
        if !rest.is_empty() {
            self.drop_from_player(id, rest);
        }
    }
    /// Copies hands and armour to what other players see.
    pub fn held_item_changed(&mut self, id: EntityId) {
        let Some(p) = self.players.get_mut(&id) else { return };
        let s = &p.inventory.slots;
        p.body.equipment = [p.inventory.held(), &s[OFFHAND], &s[8], &s[7], &s[6], &s[5]].map(Clone::clone);
    }
    pub fn creative_slot(&mut self, id: EntityId, slot: i16, mut item: ItemStack) {
        let Some(p) = self.players.get_mut(&id) else { return };
        // component data we can't read would be passed on to other clients and could crash them
        let sent = item.components.added.len();
        item.components.added.retain(|(c, wire)| gourd_protocol::component::to_nbt(*c, wire).is_some() && sane(*c, wire));
        let refused = item.components.added.len() < sent;
        if !p.creative() || item.count > item.max_stack() {
            return;
        }
        if slot == -1 {
            let drop = crate::events::Event::DropItem { player: id, item: item.clone(), cancelled: false };
            if p.guard.drops.allow(crate::guard::DROP_LIMIT) && self.allowed(drop) {
                self.throw_item(id, item);
            }
        } else if (1..=45).contains(&slot) {
            if !crate::plugins::hooks::creative_click(self, id, slot as i32, &item) {
                return self.send_inventory(id);
            }
            let Some(p) = self.players.get_mut(&id).filter(|p| p.creative()) else { return };
            p.inventory.slots[slot as usize] = item;
            crate::containers::client_set(self, id, slot as usize);
            self.held_item_changed(id);
            if refused {
                self.send_inventory(id);
            }
        }
    }
}
