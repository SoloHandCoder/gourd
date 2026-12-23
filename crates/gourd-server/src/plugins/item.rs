//! Item stacks to the form plugins see and back.
use super::names;
use super::text::{parse_item, to_legacy};
use gourd_data::component as c;
use gourd_plugin_types::{ItemData, NameKind};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader};

/// Key of our entry in the item's custom data.
const TAG: &str = "gourd:tag";

pub fn to_data(s: &ItemStack) -> ItemData {
    if s.is_empty() {
        return ItemData::default();
    }
    let mut d = ItemData { id: s.name().into(), count: s.count, removed: s.components.removed.clone(), ..Default::default() };
    for (id, v) in &s.components.added {
        if take(&mut d, *id, v).is_none() {
            d.other.push((*id, v.clone()));
        }
    }
    d
}
/// Reads a component plugins can see; `None` leaves it as raw bytes.
fn take(d: &mut ItemData, id: u16, v: &[u8]) -> Option<()> {
    let r = &mut Reader::new(v);
    match id {
        c::CUSTOM_NAME => d.name = Some(to_legacy(&Nbt::read_network(r).ok()??)),
        c::LORE => {
            let n = r.len(256).ok()?;
            let lines: Option<Vec<String>> = (0..n).map(|_| Some(to_legacy(&Nbt::read_network(r).ok()??))).collect();
            d.lore = lines?;
        }
        c::ENCHANTMENTS => {
            let n = r.len(256).ok()?;
            let list: Option<Vec<_>> =
                (0..n).map(|_| Some((gourd_data::name_of("enchantment", r.varint().ok()? as u16).to_owned(), r.varint().ok()?))).collect();
            d.enchantments = list?;
        }
        c::ENCHANTMENT_GLINT_OVERRIDE => d.glow = Some(r.bool().ok()?),
        c::UNBREAKABLE => d.unbreakable = true,
        c::DAMAGE => d.damage = r.varint().ok()?,
        c::CUSTOM_DATA => {
            let nbt = Nbt::read_network(r).ok()??;
            d.tag = Some(nbt.str(TAG)?.to_owned());
            // other plugins or tools may have more in there
            if matches!(&nbt, Nbt::Compound(e) if e.len() > 1) {
                return None;
            }
        }
        _ => return None,
    }
    Some(())
}

pub fn from_data(d: &ItemData) -> Result<ItemStack, String> {
    if d.id.is_empty() || d.count <= 0 {
        return Ok(ItemStack::EMPTY);
    }
    let mut s = ItemStack::new(names::id(NameKind::Item, &d.id)?, d.count.min(6400));
    let known = gourd_data::registry("data_component_type").len();
    if d.other.iter().map(|o| o.0).chain(d.removed.iter().copied()).any(|i| i as usize >= known) {
        return Err("broken item data".into());
    }
    s.components.added = d.other.clone();
    s.components.removed = d.removed.clone();
    let raw = Packet::raw;
    if let Some(n) = &d.name {
        s.set_component(c::CUSTOM_NAME, raw().text(&parse_item(n)));
    }
    if !d.lore.is_empty() {
        s.set_component(c::LORE, raw().list(d.lore.iter().take(256), |p, l| p.text(&parse_item(l))));
    }
    if !d.enchantments.is_empty() {
        let list =
            d.enchantments.iter().map(|(n, l)| Ok((names::id(NameKind::Enchantment, n)?, (*l).clamp(1, 255)))).collect::<Result<Vec<_>, String>>()?;
        s.set_component(c::ENCHANTMENTS, raw().list(list.iter(), |p, (i, l)| p.varint(*i as i32).varint(*l)));
    }
    if let Some(g) = d.glow {
        s.set_component(c::ENCHANTMENT_GLINT_OVERRIDE, raw().bool(g));
    }
    if d.unbreakable {
        s.set_component(c::UNBREAKABLE, raw());
    }
    if d.damage > 0 {
        s.set_damage(d.damage);
    }
    if let Some(t) = &d.tag {
        let old = s.component(c::CUSTOM_DATA).and_then(|b| Nbt::read_network(&mut Reader::new(b)).ok()?);
        let mut nbt = old.unwrap_or(Nbt::Compound(vec![]));
        nbt.set(TAG, t.as_str());
        s.set_component(c::CUSTOM_DATA, raw().nbt(&nbt));
    }
    s.components.added.sort();
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let d = ItemData {
            id: "diamond_sword".into(),
            count: 1,
            name: Some("&b&lFrostbite".into()),
            lore: vec!["&7Cold".into(), "very cold".into()],
            enchantments: vec![("sharpness".into(), 7)],
            glow: Some(true),
            unbreakable: true,
            damage: 3,
            tag: Some("frost".into()),
            other: vec![(c::MAX_STACK_SIZE, vec![5])],
            removed: vec![],
        };
        let s = from_data(&d).unwrap();
        assert_eq!(to_data(&s), d);
        assert_eq!(from_data(&to_data(&s)).unwrap(), s);
        assert!(from_data(&ItemData { id: "dimond".into(), count: 1, ..Default::default() }).unwrap_err().contains("diamond"));
    }
    #[test]
    fn foreign_data_stays() {
        let mut s = ItemStack::new(gourd_data::item::STICK, 1);
        s.set_component(c::CUSTOM_DATA, Packet::raw().nbt(&gourd_protocol::compound! { "other" => 5 }));
        let mut d = to_data(&s);
        assert_eq!(d.tag, None);
        d.tag = Some("x".into());
        let d2 = to_data(&from_data(&d).unwrap());
        assert_eq!(d2.tag.as_deref(), Some("x"));
        let raw = d2.other.iter().find(|o| o.0 == c::CUSTOM_DATA).unwrap();
        assert_eq!(Nbt::read_network(&mut Reader::new(&raw.1)).unwrap().unwrap().i64("other"), Some(5));
    }
}
