//! Reading and changing item components by meaning instead of wire bytes, falling back to the item's defaults.
use gourd_data::{component, id_of, item, item_components, name_of, tag};
use gourd_protocol::component::{from_nbt, to_nbt};
use gourd_protocol::{ItemStack, Nbt};
use serde_json::Value;

/// Enchantment ids with levels.
pub type Enchants = Vec<(u16, i32)>;

pub trait ItemExt {
    /// A component in NBT form, from the stack or the item's defaults.
    fn data(&self, id: u16) -> Option<Nbt>;
    /// Sets a component from NBT; a value equal to the default is not stored.
    fn set_data(&mut self, id: u16, value: Nbt);
    fn has(&self, id: u16) -> bool;
    fn int(&self, id: u16) -> i32;
    fn text(&self, id: u16) -> Option<String>;
    /// 0 for things that can't break.
    fn max_damage(&self) -> i32;
    /// Enchantments, or the stored ones of an enchanted book.
    fn enchants(&self) -> Enchants;
    fn set_enchants(&mut self, e: &Enchants);
    /// Items inside a shulker box item.
    fn contents(&self) -> Vec<ItemStack>;
    fn set_contents(&mut self, items: &[ItemStack]);
}

fn default_of(item: u16, id: u16) -> Option<&'static Value> {
    item_components(item).get(name_of("data_component_type", id))
}
fn enchant_component(item: u16) -> u16 {
    if item == item::ENCHANTED_BOOK { component::STORED_ENCHANTMENTS } else { component::ENCHANTMENTS }
}

impl ItemExt for ItemStack {
    fn data(&self, id: u16) -> Option<Nbt> {
        if let Some(b) = self.component(id) {
            return to_nbt(id, b);
        }
        if self.components.removed.contains(&id) {
            return None;
        }
        default_of(self.id, id).map(Nbt::from_json)
    }
    fn set_data(&mut self, id: u16, value: Nbt) {
        let Some(bytes) = from_nbt(id, &value) else { return };
        self.clear_component(id);
        let default = default_of(self.id, id).and_then(|v| from_nbt(id, &Nbt::from_json(v)));
        if default.as_ref() != Some(&bytes) {
            self.components.added.push((id, bytes));
            self.components.added.sort();
        }
    }
    fn has(&self, id: u16) -> bool {
        self.component(id).is_some() || !self.components.removed.contains(&id) && default_of(self.id, id).is_some()
    }
    fn int(&self, id: u16) -> i32 {
        self.data(id).and_then(|n| n.as_i64()).unwrap_or(0) as i32
    }
    fn text(&self, id: u16) -> Option<String> {
        self.data(id)?.as_str().map(str::to_owned)
    }
    fn max_damage(&self) -> i32 {
        if self.has(component::UNBREAKABLE) || !self.has(component::DAMAGE) { 0 } else { self.int(component::MAX_DAMAGE) }
    }
    fn enchants(&self) -> Enchants {
        let Some(Nbt::Compound(c)) = self.data(enchant_component(self.id)) else { return vec![] };
        c.iter().filter_map(|(k, v)| Some((id_of("enchantment", k)?, v.as_i64()? as i32))).collect()
    }
    fn set_enchants(&mut self, e: &Enchants) {
        let n = e.iter().map(|(id, l)| (format!("minecraft:{}", name_of("enchantment", *id)), Nbt::Int(*l))).collect();
        self.set_data(enchant_component(self.id), Nbt::Compound(n));
    }
    fn contents(&self) -> Vec<ItemStack> {
        let mut out = vec![];
        for e in self.data(component::CONTAINER).iter().flat_map(|n| n.as_list()) {
            let (Some(slot @ 0..=255), Some(i)) = (e.i64("slot"), e.get("item")) else { continue };
            out.resize(out.len().max(slot as usize + 1), ItemStack::EMPTY);
            out[slot as usize] = ItemStack::from_nbt(i);
        }
        out
    }
    fn set_contents(&mut self, items: &[ItemStack]) {
        let list = items.iter().enumerate().filter(|(_, i)| !i.is_empty());
        let list: Vec<Nbt> = list.map(|(n, i)| gourd_protocol::compound! { "slot" => n as i32, "item" => i.to_nbt() }).collect();
        self.set_data(component::CONTAINER, list.into());
    }
}

/// Item ids meant by a JSON or NBT holder set: `"#tag"`, `"item"` or a list.
pub fn holder_set(registry: &str, v: &Value) -> Vec<u16> {
    match v {
        Value::String(s) if s.starts_with('#') => tag(registry, s).to_vec(),
        Value::String(s) => id_of(registry, s).into_iter().collect(),
        Value::Array(a) => a.iter().flat_map(|v| holder_set(registry, v)).collect(),
        _ => vec![],
    }
}

/// Whether `material` repairs `item` in an anvil.
pub fn repairs(item: &ItemStack, material: &ItemStack) -> bool {
    holder_set("item", &item_components(item.id)["repairable"]["items"]).contains(&material.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_patches() {
        let mut s = ItemStack::new(item::IRON_SWORD, 1);
        assert_eq!((s.max_damage(), s.int(component::REPAIR_COST)), (250, 0));
        s.set_data(component::REPAIR_COST, Nbt::Int(3));
        assert_eq!(s.int(component::REPAIR_COST), 3);
        s.set_data(component::REPAIR_COST, Nbt::Int(0));
        s.set_enchants(&vec![(2, 4)]);
        assert_eq!(s.enchants(), [(2, 4)]);
        s.set_enchants(&vec![]);
        assert_eq!(s, ItemStack::new(item::IRON_SWORD, 1));
    }

    #[test]
    fn shulker_contents() {
        let mut b = ItemStack::new(item::SHULKER_BOX, 1);
        let mut sword = ItemStack::new(item::IRON_SWORD, 1);
        sword.set_damage(5);
        let items = [ItemStack::EMPTY, sword, ItemStack::new(item::STONE, 64)];
        b.set_contents(&items);
        assert_eq!(b.contents(), items);
        b.set_contents(&[]);
        assert_eq!(b, ItemStack::new(item::SHULKER_BOX, 1));
    }
}
