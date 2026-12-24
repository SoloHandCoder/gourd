use crate::player::ItemMatch;
use crate::rt::{act, ask};
use crate::{Block, Entity, Item, World};
use gourd_plugin_types::{ContainerRef, ItemData, Request, SignData};
use std::fmt::Display;

/// What is inside a chest, barrel, furnace, hopper, shulker box or an ender chest. A double chest is one container, whichever half
/// you ask.
///
/// Get it with [`Block::container`], [`Player::ender_chest`](crate::Player::ender_chest) or
/// [`Player::opened_container`](crate::Player::opened_container). Changes happen at once, players who have it open see them.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() -> Result {
/// let chest = overworld().block((10, 64, 10)).container().ok_or("there is no chest")?;
/// chest.set_item(0, item("diamond").name("&bThe prize"));
/// let rest = chest.add(("bread", 200));
/// if !rest.is_empty() {
///     log!("no room for {rest}");
/// }
/// log!("{} logs inside", chest.count("#logs"));
/// # Ok(()) }
/// ```
/// Slots count from 0. In a furnace 0 is what melts, 1 the fuel and 2 the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Container(pub(crate) ContainerRef);

impl Container {
    fn all(&self) -> Vec<Item> {
        ask::<Option<Vec<ItemData>>>(Request::Container(self.0)).unwrap_or_default().into_iter().map(Item).collect()
    }
    /// Is the block still there, or the owner of the ender chest online?
    pub fn exists(&self) -> bool {
        self.size() > 0
    }
    /// The block it belongs to; `None` for ender chests and for minecarts, boats and animals.
    pub fn block(&self) -> Option<Block> {
        match self.0 {
            ContainerRef::Block(world, pos) => Some(World(world).block(pos)),
            ContainerRef::Ender(_) | ContainerRef::Entity(_) => None,
        }
    }
    /// The minecart, boat or animal it belongs to, if it isn't a block.
    pub fn entity(&self) -> Option<Entity> {
        if let ContainerRef::Entity(e) = self.0 { Some(Entity(e)) } else { None }
    }
    /// How many slots it has; 0 if it is gone.
    pub fn size(&self) -> usize {
        self.all().len()
    }
    /// Everything inside with its slot, without empty slots.
    pub fn items(&self) -> Vec<(usize, Item)> {
        self.all().into_iter().enumerate().filter(|(_, i)| !i.is_empty()).collect()
    }
    /// The item in a slot; [empty](Item::is_empty) if there is none.
    pub fn item(&self, slot: usize) -> Item {
        self.all().into_iter().nth(slot).unwrap_or_else(Item::empty)
    }
    /// Replaces what is in a slot. [`Item::empty`] takes it out.
    #[track_caller]
    pub fn set_item(&self, slot: usize, item: impl Into<Item>) {
        act(Request::SetContainerSlot(self.0, slot as u32, item.into().0));
    }
    /// Puts an item where there is room and returns what didn't fit: all of it if the container is gone.
    #[track_caller]
    pub fn add(&self, item: impl Into<Item>) -> Item {
        Item(ask(Request::AddToContainer(self.0, item.into().0)))
    }
    /// How many of something are inside, see [`Player::count`](crate::Player::count).
    #[track_caller]
    pub fn count(&self, what: impl Into<ItemMatch>) -> i32 {
        let what = what.into();
        self.items().iter().filter(|(_, i)| what.matches(i)).map(|(_, i)| i.amount()).sum()
    }
    /// Is there at least this much inside?
    #[track_caller]
    pub fn has(&self, what: impl Into<ItemMatch>, amount: i32) -> bool {
        self.count(what) >= amount
    }
    /// Takes items out. If there aren't enough, takes nothing and returns `false`.
    #[track_caller]
    pub fn take(&self, what: impl Into<ItemMatch>, amount: i32) -> bool {
        let what = what.into();
        let found: Vec<_> = self.items().into_iter().filter(|(_, i)| what.matches(i)).collect();
        if amount < 0 || found.iter().map(|(_, i)| i.amount()).sum::<i32>() < amount {
            return false;
        }
        let mut left = amount;
        for (slot, item) in found {
            let n = item.amount().min(left);
            if n == 0 {
                break;
            }
            left -= n;
            let rest = item.amount() - n;
            self.set_item(slot, if rest == 0 { Item::empty() } else { item.count(rest) });
        }
        true
    }
    /// Removes everything.
    pub fn clear(&self) {
        self.items().into_iter().for_each(|(slot, _)| self.set_item(slot, Item::empty()));
    }
}

/// One side of a sign, from [`Block::sign`].
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// server.on_click_block(|e| {
///     let Some(sign) = e.block.sign() else { return };
///     if sign.line(0) == "[Free]" {
///         sign.set_line(1, format!("&2{}", e.player));
///         sign.set_glowing(true);
///         e.cancel();
///     }
/// });
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sign {
    pub(crate) block: Block,
    pub(crate) front: bool,
}
impl Sign {
    fn get(&self) -> Option<SignData> {
        ask(Request::Sign(self.block.world.0, self.block.pos, self.front))
    }
    pub(crate) fn if_there(self) -> Option<Self> {
        self.get().map(|_| self)
    }
    #[track_caller]
    fn change(&self, f: impl FnOnce(&mut SignData)) {
        if let Some(mut d) = self.get() {
            f(&mut d);
            act(Request::SetSign(self.block.world.0, self.block.pos, self.front, d));
        }
    }
    pub fn block(&self) -> Block {
        self.block
    }
    /// The other side.
    pub fn other_side(&self) -> Sign {
        Sign { front: !self.front, ..*self }
    }
    pub fn is_front(&self) -> bool {
        self.front
    }
    /// All four lines, with colour codes.
    pub fn lines(&self) -> Vec<String> {
        self.get().map_or(vec![String::new(); 4], |d| d.lines)
    }
    /// One line, 0 to 3.
    pub fn line(&self, line: usize) -> String {
        self.lines().into_iter().nth(line).unwrap_or_default()
    }
    /// Changes one line, 0 to 3. Colour codes work.
    #[track_caller]
    pub fn set_line(&self, line: usize, text: impl Display) {
        self.change(|d| match d.lines.get_mut(line) {
            Some(l) => *l = text.to_string(),
            None => crate::rt::mistake(&format!("a sign has the lines 0 to 3, not {line}")),
        });
    }
    /// Changes all lines; those you leave out become empty.
    #[track_caller]
    pub fn set_lines<T: Display>(&self, lines: impl IntoIterator<Item = T>) {
        self.change(|d| d.lines = lines.into_iter().map(|l| l.to_string()).collect());
    }
    /// The dye it was coloured with, such as `"black"` or `"light_blue"`.
    pub fn color(&self) -> String {
        self.get().map_or("black".into(), |d| d.color)
    }
    /// Colours it like a dye does.
    #[track_caller]
    pub fn set_color(&self, dye: &str) {
        self.change(|d| d.color = dye.into());
    }
    pub fn is_glowing(&self) -> bool {
        self.get().is_some_and(|d| d.glowing)
    }
    /// Makes the text shine in the dark.
    pub fn set_glowing(&self, on: bool) {
        self.change(|d| d.glowing = on);
    }
    /// Nobody can write on a waxed sign.
    pub fn is_waxed(&self) -> bool {
        self.get().is_some_and(|d| d.waxed)
    }
    /// Waxes both sides, or takes the wax off.
    pub fn set_waxed(&self, on: bool) {
        self.change(|d| d.waxed = on);
    }
}
