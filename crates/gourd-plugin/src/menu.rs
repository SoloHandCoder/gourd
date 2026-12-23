use crate::rt::{act, new_id, rt};
use crate::{Item, Outcome, Player, Result};
use gourd_plugin_types::Request;
use std::cell::RefCell;
use std::fmt::Display;
use std::rc::Rc;

type ClickHandler = Rc<RefCell<dyn FnMut(&mut Click) -> Result>>;
type CloseHandler = Rc<RefCell<dyn FnMut(Player) -> Result>>;

/// A window with items to click. Players can't take the items out.
///
/// Slots count from 0 at the top left, 9 per row. Build it, then [`open`](Self::open) it.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// menu("&8Choose a kit", 3)
///     .fill("gray_stained_glass_pane")
///     .button(11, item("iron_sword").name("&cFighter"), |click| {
///         click.player.give("iron_sword");
///         click.close();
///     })
///     .button(15, item("bow").name("&aArcher").lore(["&7With 64 arrows"]), |click| {
///         click.player.give("bow");
///         click.player.give(("arrow", 64));
///         click.close();
///     })
///     .open(player);
/// # }
/// ```
/// A menu can be opened for many players, and more than once; `clone` it to keep it.
#[derive(Clone)]
pub struct Menu {
    title: String,
    rows: u8,
    items: Vec<Item>,
    clicks: Vec<Option<ClickHandler>>,
    close: Option<CloseHandler>,
}
/// Starts a [`Menu`] with 1 to 6 rows.
pub fn menu(title: impl Display, rows: u8) -> Menu {
    let rows = rows.clamp(1, 6);
    let n = rows as usize * 9;
    Menu { title: title.to_string(), rows, items: vec![Item::empty(); n], clicks: vec![None; n], close: None }
}

/// A click in a [`Menu`].
pub struct Click {
    pub player: Player,
    pub slot: usize,
    /// Left click (or a number key).
    pub left: bool,
    pub right: bool,
}
impl Click {
    /// Closes the menu.
    pub fn close(&self) {
        self.player.close_menu();
    }
    /// Changes an item in the open menu. Its click action stays.
    #[track_caller]
    pub fn set_item(&self, slot: usize, item: impl Into<Item>) {
        act(Request::SetMenuSlot(self.player.0.0, slot as i32, item.into().0));
    }
}

impl Menu {
    /// An item that does something when clicked.
    #[track_caller]
    pub fn button<R: Outcome>(mut self, slot: usize, item: impl Into<Item>, mut f: impl FnMut(&mut Click) -> R + 'static) -> Self {
        self = self.icon(slot, item);
        self.clicks[slot] = Some(Rc::new(RefCell::new(move |c: &mut Click| f(c).into_result())));
        self
    }
    /// An item that does nothing.
    #[track_caller]
    pub fn icon(mut self, slot: usize, item: impl Into<Item>) -> Self {
        assert!(slot < self.items.len(), "slot {slot} doesn't exist, a menu with {} rows has slots 0 to {}", self.rows, self.items.len() - 1);
        self.items[slot] = item.into();
        self
    }
    /// Puts an item without a name in all empty slots.
    #[track_caller]
    pub fn fill(mut self, item: impl Into<Item>) -> Self {
        let item = item.into().name(" ");
        self.items.iter_mut().filter(|i| i.is_empty()).for_each(|i| *i = item.clone());
        self
    }
    /// Runs when a player closes it or something else opens.
    pub fn on_close<R: Outcome>(mut self, mut f: impl FnMut(Player) -> R + 'static) -> Self {
        self.close = Some(Rc::new(RefCell::new(move |p| f(p).into_result())));
        self
    }
    /// Shows it to a player.
    #[track_caller]
    pub fn open(&self, player: impl Into<Player>) {
        let (player, id) = (player.into(), new_id());
        let old = rt(|r| r.menus.insert(player, (id, self.clone())));
        if let Some((_, old)) = old {
            crate::rt::report("menu close", old.closed(player));
        }
        let items = self.items.iter().map(|i| i.0.clone()).collect();
        act(Request::OpenMenu { player: player.0.0, id, title: self.title.clone(), rows: self.rows, items });
    }

    pub(crate) fn clicked(&self, player: Player, slot: i32, button: i32) -> Result {
        let handler = usize::try_from(slot).ok().and_then(|s| self.clicks.get(s)).and_then(|c| c.as_ref());
        match handler {
            // a handler that is running can't be clicked again
            Some(h) => h.borrow_mut()(&mut Click { player, slot: slot as usize, left: button != 1, right: button == 1 }),
            None => Ok(()),
        }
    }
    pub(crate) fn closed(&self, player: Player) -> Result {
        // the close handler may open this menu again, which ends up here
        match self.close.as_ref().and_then(|c| c.try_borrow_mut().ok()) {
            Some(mut f) => f(player),
            None => Ok(()),
        }
    }
}
