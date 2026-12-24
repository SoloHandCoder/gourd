use crate::names::check;
use crate::rt::ask;
use gourd_plugin_types::{ItemData, NameKind, Request};
use serde::{Deserialize, Serialize};
use std::fmt::Display;

/// A stack of items. Start with [`item`] and add what you need:
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// let sword = item("diamond_sword")
///     .name("&b&lFrostbite")
///     .lore(["&7Freezes what it hits", "&8Legendary"])
///     .enchant("sharpness", 5)
///     .unbreakable()
///     .tag("frostbite"); // recognise it later with has_tag
/// player.give(sword);
/// # }
/// ```
/// Wherever an item is wanted you can also write just a name, `"diamond"`, or a name and a number, `("diamond", 3)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Item(pub(crate) ItemData);

/// Makes one item. The name is the one the `/give` command uses.
#[track_caller]
pub fn item(name: impl AsRef<str>) -> Item {
    let name = name.as_ref();
    if !name.is_empty() && !check(NameKind::Item, name) {
        return Item::empty();
    }
    Item(ItemData { id: name.trim_start_matches("minecraft:").into(), count: 1, ..Default::default() })
}
/// Like [`item`], but tells you when there is no such item. Good for names players typed.
pub fn find_item(name: &str) -> crate::Result<Item> {
    crate::rt::request::<()>(&Request::CheckName(NameKind::Item, name.into()))?;
    Ok(item(name))
}

impl Item {
    /// No item.
    pub fn empty() -> Self {
        Item(ItemData::default())
    }
    pub fn is_empty(&self) -> bool {
        self.0.count <= 0 || self.0.id.is_empty() || self.0.id == "air"
    }

    // ---- making ----

    pub fn count(mut self, n: i32) -> Self {
        self.0.count = n;
        self
    }
    /// The name players see.
    pub fn name(mut self, name: impl Display) -> Self {
        self.0.name = Some(name.to_string());
        self
    }
    /// Lines below the name.
    pub fn lore<T: Display>(mut self, lines: impl IntoIterator<Item = T>) -> Self {
        self.0.lore = lines.into_iter().map(|l| l.to_string()).collect();
        self
    }
    /// Any level works, also above the normal maximum (up to 255). Level 0 removes it.
    #[track_caller]
    pub fn enchant(mut self, name: &str, level: i32) -> Self {
        if check(NameKind::Enchantment, name) {
            let name = name.trim_start_matches("minecraft:");
            self.0.enchantments.retain(|e| e.0 != name);
            if level > 0 {
                self.0.enchantments.push((name.into(), level.min(255)));
            }
        }
        self
    }
    /// Shimmers as if enchanted.
    pub fn glow(mut self) -> Self {
        self.0.glow = Some(true);
        self
    }
    pub fn unbreakable(mut self) -> Self {
        self.0.unbreakable = true;
        self
    }
    /// How much durability is used up.
    pub fn damage(mut self, used: i32) -> Self {
        self.0.damage = used;
        self
    }
    /// Marks the item with hidden text that stays on it, so your plugin can recognise it. Players can't see, change or fake it
    /// (outside creative mode).
    pub fn tag(mut self, tag: impl Display) -> Self {
        self.0.tag = Some(tag.to_string());
        self
    }

    // ---- asking ----

    /// The kind of item, such as `"diamond_sword"`.
    pub fn kind(&self) -> &str {
        &self.0.id
    }
    pub fn amount(&self) -> i32 {
        self.0.count
    }
    pub fn custom_name(&self) -> Option<&str> {
        self.0.name.as_deref()
    }
    pub fn lore_lines(&self) -> &[String] {
        &self.0.lore
    }
    /// 0 if it doesn't have the enchantment.
    #[track_caller]
    pub fn enchantment(&self, name: &str) -> i32 {
        check(NameKind::Enchantment, name);
        self.0.enchantments.iter().find(|e| e.0 == name).map_or(0, |e| e.1)
    }
    pub fn used_durability(&self) -> i32 {
        self.0.damage
    }
    pub fn has_tag(&self, tag: &str) -> bool {
        self.0.tag.as_deref() == Some(tag)
    }
    pub fn get_tag(&self) -> Option<&str> {
        self.0.tag.as_deref()
    }
    /// How many of it fit in one slot: `item("egg").max_stack()` is 16.
    pub fn max_stack(&self) -> i32 {
        self.limits().0
    }
    /// How much use it lasts, 0 if it never breaks: `item("diamond_sword").max_durability()` is 1561.
    pub fn max_durability(&self) -> i32 {
        self.limits().1
    }
    fn limits(&self) -> (i32, i32) {
        ask(Request::ItemLimits(self.0.clone()))
    }
    /// Is it this kind of item (`"stick"`) or in this group (`"#logs"`, `"#swords"`)? Comparing with `==` does the same.
    #[track_caller]
    pub fn is(&self, what: &str) -> bool {
        if what.starts_with('#') {
            !self.is_empty() && ask(Request::ItemMatches(self.0.id.clone(), what.into()))
        } else {
            check(NameKind::Item, what) && self.0.id == what.trim_start_matches("minecraft:")
        }
    }
}
impl PartialEq<str> for Item {
    #[track_caller]
    fn eq(&self, o: &str) -> bool {
        self.is(o)
    }
}
impl PartialEq<&str> for Item {
    #[track_caller]
    fn eq(&self, o: &&str) -> bool {
        self.is(o)
    }
}
/// `3 diamond sword`, or the custom name.
impl Display for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match &self.0.name {
            Some(n) => f.write_str(n),
            None => write!(f, "{} {}", self.0.count, self.0.id.replace('_', " ")),
        }
    }
}
impl From<&str> for Item {
    #[track_caller]
    fn from(s: &str) -> Self {
        item(s)
    }
}
impl From<String> for Item {
    #[track_caller]
    fn from(s: String) -> Self {
        item(s)
    }
}
impl From<&String> for Item {
    #[track_caller]
    fn from(s: &String) -> Self {
        item(s)
    }
}
impl From<&Item> for Item {
    fn from(i: &Item) -> Self {
        i.clone()
    }
}
impl<S: AsRef<str>> From<(S, i32)> for Item {
    #[track_caller]
    fn from((s, n): (S, i32)) -> Self {
        item(s).count(n)
    }
}
