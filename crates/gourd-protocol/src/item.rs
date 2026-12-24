//! Item stacks as they appear on the wire.
use crate::{Packet, Reader};
use anyhow::Result;
use gourd_data::component;

/// Changes to an item's default components. Values are kept in wire form, keyed by `gourd_data::component` ids.
#[derive(Clone, Debug, Default)]
pub struct Components {
    pub added: Vec<(u16, Vec<u8>)>,
    pub removed: Vec<u16>,
}
impl PartialEq for Components {
    #[inline]
    fn eq(&self, o: &Self) -> bool {
        // every slot of every inventory and mob is compared each tick and hardly any item has components
        let none = |c: &Self| c.added.is_empty() && c.removed.is_empty();
        if none(self) { none(o) } else { self.added == o.added && self.removed == o.removed }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemStack {
    pub id: u16,
    pub count: i32,
    pub components: Components,
}

impl ItemStack {
    pub const EMPTY: ItemStack = ItemStack { id: 0, count: 0, components: Components { added: vec![], removed: vec![] } };

    pub fn new(id: u16, count: i32) -> Self {
        Self { id, count, ..Self::EMPTY }
    }
    pub fn is_empty(&self) -> bool {
        self.count <= 0 || self.id == 0
    }
    /// Same item and components, so the stacks can merge.
    pub fn stacks_with(&self, o: &ItemStack) -> bool {
        self.id == o.id && self.components == o.components
    }
    pub fn max_stack(&self) -> i32 {
        self.varint_component(component::MAX_STACK_SIZE).unwrap_or(gourd_data::max_stack(self.id) as i32)
    }
    /// Splits off up to `n` items.
    pub fn take(&mut self, n: i32) -> ItemStack {
        let n = n.clamp(0, self.count);
        let out = ItemStack { count: n, ..self.clone() };
        self.count -= n;
        if self.count <= 0 {
            *self = Self::EMPTY;
        }
        if n == 0 { Self::EMPTY } else { out }
    }
    pub fn name(&self) -> &'static str {
        gourd_data::name_of("item", self.id)
    }
    /// Raw wire bytes of a changed component.
    pub fn component(&self, id: u16) -> Option<&[u8]> {
        self.components.added.iter().find(|c| c.0 == id).map(|c| &c.1[..])
    }
    pub fn set_component(&mut self, id: u16, value: Packet) {
        self.components.removed.retain(|c| *c != id);
        match self.components.added.iter_mut().find(|c| c.0 == id) {
            Some(c) => c.1 = value.buf,
            None => {
                self.components.added.push((id, value.buf));
                self.components.added.sort();
            }
        }
    }
    pub fn clear_component(&mut self, id: u16) {
        self.components.added.retain(|c| c.0 != id);
        self.components.removed.retain(|c| *c != id);
    }
    pub fn varint_component(&self, id: u16) -> Option<i32> {
        Reader::new(self.component(id)?).varint().ok()
    }
    /// Durability used up so far.
    pub fn damage(&self) -> i32 {
        self.varint_component(component::DAMAGE).unwrap_or(0)
    }
    pub fn set_damage(&mut self, d: i32) {
        if d == 0 {
            self.clear_component(component::DAMAGE);
        } else {
            self.set_component(component::DAMAGE, Packet::raw().varint(d));
        }
    }

    /// Reads the untrusted form (used by the creative inventory), where every component is length-prefixed.
    pub fn read_delimited(r: &mut Reader) -> Result<ItemStack> {
        let count = r.varint()?;
        if count <= 0 {
            return Ok(Self::EMPTY);
        }
        let id = r.len(gourd_data::registry("item").len() - 1)? as u16;
        let (add, rem) = (r.len(256)?, r.len(256)?);
        let mut s = ItemStack::new(id, count);
        let max = gourd_data::registry("data_component_type").len() - 1;
        for _ in 0..add {
            let c = r.len(max)? as u16;
            s.components.added.push((c, r.byte_array(1 << 20)?.to_vec()));
        }
        for _ in 0..rem {
            s.components.removed.push(r.len(max)? as u16);
        }
        s.components.added.sort();
        s.components.removed.sort();
        Ok(s)
    }
}

impl Packet {
    /// An optional item stack (empty is a single 0).
    pub fn item(self, s: &ItemStack) -> Self {
        if s.is_empty() {
            return self.varint(0);
        }
        let c = &s.components;
        let mut p = self.varint(s.count).varint(s.id as i32).varint(c.added.len() as i32).varint(c.removed.len() as i32);
        for (id, v) in &c.added {
            p = p.varint(*id as i32).bytes(v);
        }
        for id in &c.removed {
            p = p.varint(*id as i32);
        }
        p
    }
}
