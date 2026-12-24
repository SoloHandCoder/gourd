//! Everything that can happen, one struct per event. Listen with the `on_...` functions of [`Setup`](crate::Setup).
//!
//! Events that have a `cancel()` function are sent *before* the thing happens. After a handler cancels one, no other
//! handler or plugin sees it. Fields can be changed only where the documentation of the event says so.
//!
//! If your own plugin causes an event (say `entity.damage(5.0)` inside a handler), other plugins see it at once, but your
//! own handlers run after the current one has finished, when it's too late to cancel.
use crate::rt::{act, ask, new_id, rt, run_event, subscribe};
use crate::{Block, Entity, GameMode, Item, Location, Outcome, Player, Pos, Setup};
use gourd_plugin_types::{DeathDrops, EventKind, Request};
use serde::{Deserialize, Serialize};
use std::panic::Location as CodeLocation;

/// Implemented by all event structs.
pub trait Event: Serialize + serde::de::DeserializeOwned + 'static {
    #[doc(hidden)]
    const KIND: EventKind;
    fn is_cancelled(&self) -> bool;
}

/// Starts listening to an event at any time, not only in `main`. The type of `e` says which one.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() {
/// let listener = listen(|e: &mut ChatEvent| e.message = e.message.to_uppercase());
/// after(minutes(1), move || listener.remove());
/// # }
/// ```
#[track_caller]
pub fn listen<E: Event, R: Outcome>(mut f: impl FnMut(&mut E) -> R + 'static) -> Listener {
    subscribe(E::KIND);
    let (id, at) = (new_id(), CodeLocation::caller());
    let f = Box::new(move |e: &mut dyn std::any::Any| f(e.downcast_mut().expect("event type")).into_result());
    rt(|r| r.events.entry(E::KIND as u8).or_default().push(crate::rt::EventHandler { id, f, at }));
    Listener { kind: E::KIND, id }
}
/// A handler that was added with [`listen`].
#[derive(Clone, Copy, Debug)]
pub struct Listener {
    kind: EventKind,
    id: u32,
}
impl Listener {
    /// Fine from inside the handler, too.
    pub fn remove(self) {
        crate::rt::unlisten(self.kind, self.id);
    }
}

macro_rules! define {
    ($($(#[$d:meta])* $name:ident $on:ident $st:ident [$($c:ident)?] { $($f:ident: $t:ty),* } { $($mf:ident: $mt:ty),* })*) => {
        $(
            define!(@struct [$($c)?] $(#[$d])* $st $name { $($f: $t,)* $($mf: $mt,)* });
        )*
        /// # Events
        /// Handlers get the event as `|e|`. They return nothing, or a `Result` if you want to use `?`; errors go to the log.
        impl Setup {
            $(
                $(#[$d])*
                #[track_caller]
                pub fn $on<R: Outcome>(&mut self, f: impl FnMut(&mut $st) -> R + 'static) {
                    listen::<$st, R>(f);
                }
            )*
        }
        pub(crate) fn dispatch(kind: u8, input: &[u8]) -> Vec<u8> {
            $(if kind == EventKind::$name as u8 { return run_event::<$st>(input); })*
            vec![]
        }
    };
    (@struct [cancel] $(#[$d:meta])* $st:ident $name:ident { $($f:ident: $t:ty,)* }) => {
        $(#[$d])*
        #[derive(Clone, Debug, Serialize, Deserialize)]
        pub struct $st { $(pub $f: $t,)* pub(crate) cancelled: bool }
        impl Event for $st {
            const KIND: EventKind = EventKind::$name;
            fn is_cancelled(&self) -> bool { self.cancelled }
        }
        impl $st {
            /// Stops this from happening.
            pub fn cancel(&mut self) { self.cancelled = true; }
        }
    };
    (@struct [] $(#[$d:meta])* $st:ident $name:ident { $($f:ident: $t:ty,)* }) => {
        $(#[$d])*
        #[derive(Clone, Debug, Serialize, Deserialize)]
        pub struct $st { $(pub $f: $t,)* }
        impl Event for $st {
            const KIND: EventKind = EventKind::$name;
            fn is_cancelled(&self) -> bool { false }
        }
    };
}
gourd_plugin_types::for_each_event!(define);

impl MoveEvent {
    /// Did the player enter another block, or only move within one? Checking this first saves a lot of work.
    pub fn changed_block(&self) -> bool {
        self.from.block() != self.to.block()
    }
}
/// What the block leaves behind. This works only while the event is handled.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// server.on_block_break(|e| {
///     if e.block == "iron_ore" {
///         e.set_drops([("iron_ingot", 1)]);
///     }
///     if chance(1.0) {
///         e.add_drop("diamond");
///         e.set_xp(e.xp() + 10);
///     }
/// });
/// # }
/// ```
impl BlockBreakEvent {
    /// What will drop with the tool they use. Things inside a chest aren't part of it, they always fall out.
    pub fn drops(&self) -> Vec<Item> {
        ask::<Vec<_>>(Request::BlockDrops).into_iter().map(Item).collect()
    }
    /// Drops something else, also with the wrong tool or in creative mode.
    #[track_caller]
    pub fn set_drops<T: Into<Item>>(&self, items: impl IntoIterator<Item = T>) {
        act(Request::SetBlockDrops(items.into_iter().map(|i| i.into().0).collect()));
    }
    /// The block leaves no items.
    pub fn no_drops(&self) {
        act(Request::SetBlockDrops(vec![]));
    }
    /// Drops one more item.
    #[track_caller]
    pub fn add_drop(&self, item: impl Into<Item>) {
        let mut all = self.drops();
        all.push(item.into());
        self.set_drops(all);
    }
    /// Experience points that will come out.
    pub fn xp(&self) -> i32 {
        ask(Request::BlockXp)
    }
    pub fn set_xp(&self, points: i32) {
        act(Request::SetBlockXp(points));
    }
}
impl DamageEvent {
    /// The player who was hurt, if it was a player.
    pub fn player(&self) -> Option<Player> {
        self.target.as_player()
    }
}
impl DamageEvent {
    /// What hurts: a damage type such as `"fall"`, `"lava"`, `"arrow"` or `"player_attack"`. Only while the event is handled.
    pub fn cause(&self) -> String {
        ask(Request::HarmCause)
    }
}
impl ConsumeEvent {
    /// Is it something to drink?
    pub fn is_drink(&self) -> bool {
        ["potion", "milk_bucket", "honey_bottle", "ominous_bottle"].contains(&self.item.kind())
    }
}
impl DeathEvent {
    /// What killed them, see [`DamageEvent::cause`]. This and the functions below work only while the event is handled.
    /// If the plugin killed them itself, the event comes when that is over, so there is no cause and nothing to change.
    pub fn cause(&self) -> String {
        ask(Request::HarmCause)
    }
    /// What everyone sees in chat when a player dies.
    pub fn message(&self) -> Option<String> {
        ask(Request::DeathMessage)
    }
    /// Changes the message; `None` hides it.
    pub fn set_message(&self, text: Option<String>) {
        act(Request::SetDeathMessage(text));
    }
    /// Players keep their items and experience.
    pub fn keep_inventory(&self) {
        act(Request::SetDeathDrops(DeathDrops::Keep));
    }
    /// All items and experience are gone, for mobs and players.
    pub fn no_drops(&self) {
        act(Request::SetDeathDrops(DeathDrops::Nothing));
    }
    /// What they will leave: the loot of a mob, or all a player carries.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.on_death(|e| {
    ///     if e.entity.is("zombie") {
    ///         e.set_drops([("gold_nugget", 3)]);
    ///     } else if e.killer.is_some() && !e.drops().is_empty() {
    ///         e.add_drop("bone");
    ///     }
    /// });
    /// # }
    /// ```
    pub fn drops(&self) -> Vec<Item> {
        ask::<Vec<_>>(Request::DeathItems).into_iter().map(Item).collect()
    }
    /// Leaves something else. The items of a player are lost then, unless you put them into the list.
    #[track_caller]
    pub fn set_drops<T: Into<Item>>(&self, items: impl IntoIterator<Item = T>) {
        act(Request::SetDeathItems(items.into_iter().map(|i| i.into().0).collect()));
    }
    /// Leaves one more item.
    #[track_caller]
    pub fn add_drop(&self, item: impl Into<Item>) {
        let mut all = self.drops();
        all.push(item.into());
        self.set_drops(all);
    }
    /// The player who died, if it was a player.
    pub fn player(&self) -> Option<Player> {
        self.entity.as_player()
    }
}
