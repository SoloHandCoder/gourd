//! Everything that can happen, one struct per event. Listen with the `on_...` functions of [`Setup`](crate::Setup).
//!
//! Events that have a `cancel()` function are sent *before* the thing happens. After a handler cancels one, no other
//! handler or plugin sees it. Fields can be changed only where the documentation of the event says so.
//!
//! If your own plugin causes an event (say `entity.damage(5.0)` inside a handler), other plugins see it at once, but your
//! own handlers run after the current one has finished, when it's too late to cancel.
use crate::rt::{rt, run_event, subscribe};
use crate::{Block, Entity, Item, Location, Outcome, Player, Pos, Setup};
use gourd_plugin_types::EventKind;
use serde::{Deserialize, Serialize};
use std::panic::Location as CodeLocation;

/// Implemented by all event structs.
pub trait Event: Serialize + serde::de::DeserializeOwned + 'static {
    #[doc(hidden)]
    const KIND: EventKind;
    fn is_cancelled(&self) -> bool;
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
                pub fn $on<R: Outcome>(&mut self, mut f: impl FnMut(&mut $st) -> R + 'static) {
                    subscribe(EventKind::$name);
                    let at = CodeLocation::caller();
                    let handler = move |e: &mut dyn std::any::Any| f(e.downcast_mut().expect("event type")).into_result();
                    rt(|r| r.events.entry(EventKind::$name as u8).or_default().push((Box::new(handler), at)));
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
impl DamageEvent {
    /// The player who was hurt, if it was a player.
    pub fn player(&self) -> Option<Player> {
        self.target.as_player()
    }
}
impl DeathEvent {
    /// The player who died, if it was a player.
    pub fn player(&self) -> Option<Player> {
        self.entity.as_player()
    }
}
