//! Server events to plugin events and back.
use super::{api, item, text};
use crate::entity::{EntityId, Vec3};
use crate::events::Event;
use crate::server::Server;
use gourd_plugin_types::{BlockRef, EventKind, ItemData, Place, Pos, decode, encode};
use gourd_protocol::Text;
use gourd_world::BlockPos;
use wire::*;

/// The event structs with the server's meaning of the types.
pub(super) mod wire {
    use gourd_plugin_types::{BlockRef as Block, EntityRef as Player, EntityRef as Entity, GameMode, ItemData as Item, Place as Location, Pos};
    use serde::{Deserialize, Serialize};
    macro_rules! define {
        ($($(#[$d:meta])* $name:ident $on:ident $st:ident [$($c:ident)?] { $($f:ident: $t:ty),* } { $($mf:ident: $mt:ty),* })*) => {
            $(
                define!(@struct [$($c)?] $st { $($f: $t,)* $($mf: $mt,)* });
                impl super::Wire for $st {
                    const KIND: super::EventKind = super::EventKind::$name;
                    fn cancelled(&self) -> bool { define!(@cancelled [$($c)?] self) }
                }
            )*
        };
        (@cancelled [cancel] $e:ident) => { $e.cancelled };
        (@cancelled [] $e:ident) => { false };
        (@struct [cancel] $st:ident { $($f:ident: $t:ty,)* }) => {
            #[derive(Serialize, Deserialize)]
            pub struct $st { $(pub $f: $t,)* pub cancelled: bool }
        };
        (@struct [] $st:ident { $($f:ident: $t:ty,)* }) => {
            #[derive(Serialize, Deserialize)]
            pub struct $st { $(pub $f: $t,)* }
        };
    }
    gourd_plugin_types::for_each_event!(define);
}

/// An event as plugins get it.
pub trait Wire: serde::Serialize + serde::de::DeserializeOwned {
    const KIND: EventKind;
    fn cancelled(&self) -> bool;
}

pub fn kind(e: &Event) -> Option<EventKind> {
    Some(match e {
        Event::Join { .. } => EventKind::Join,
        Event::Quit { .. } => EventKind::Quit,
        Event::Chat { .. } => EventKind::Chat,
        Event::Command { .. } => EventKind::Command,
        Event::Move { .. } => EventKind::Move,
        Event::BlockBreak { .. } => EventKind::BlockBreak,
        Event::BlockPlace { .. } => EventKind::BlockPlace,
        Event::Interact { .. } => EventKind::ClickBlock,
        Event::HitBlock { .. } => EventKind::HitBlock,
        Event::UseItem { .. } => EventKind::UseItem,
        Event::Swing { .. } => EventKind::Swing,
        Event::InteractEntity { .. } => EventKind::ClickEntity,
        Event::Damage { .. } => EventKind::Damage,
        Event::Death { .. } => EventKind::Death,
        Event::Respawn { .. } => EventKind::Respawn,
        Event::DropItem { .. } => EventKind::DropItem,
        Event::PickupItem { .. } => EventKind::PickupItem,
        Event::InventoryClick { .. } => EventKind::InventoryClick,
        Event::MobSpawn { .. } => EventKind::MobSpawn,
        Event::Sneak { .. } => EventKind::Sneak,
        Event::ToggleFlight { .. } => EventKind::ToggleFlight,
        Event::HotbarChange { .. } => EventKind::HotbarChange,
        Event::Explode { .. } => EventKind::Explode,
        Event::ProjectileHit { .. } => EventKind::ProjectileHit,
        Event::Tick => EventKind::Tick,
        Event::Consume { .. } => EventKind::Consume,
        Event::MenuClick { .. } | Event::MenuClose { .. } => return None,
    })
}

/// Join and leave messages: the translated ones as readable text.
fn message(s: &Server, player: EntityId, m: &Option<Text>) -> Option<String> {
    let t = m.as_ref()?;
    let name = s.players.get(&player).map_or("", |p| &p.profile.name);
    Some(match t.0["translate"].as_str() {
        Some("multiplayer.player.joined") => format!("&e{name} joined the game"),
        Some("multiplayer.player.left") => format!("&e{name} left the game"),
        _ => text::to_legacy(&t.to_nbt()),
    })
}

/// The event struct for plugins; `None` if someone in it is gone already.
pub fn encode_event(s: &Server, e: &Event) -> Option<Vec<u8>> {
    let who = |id: &EntityId| api::entity_ref(s, *id);
    let maybe = |id: &Option<EntityId>| id.and_then(|id| api::entity_ref(s, id));
    let block = |player: &EntityId, pos: &BlockPos, state: Option<u16>| {
        let dim = s.players.get(player)?.body.dim;
        Some(BlockRef { world: api::dim(dim), pos: (*pos).into(), state: state.unwrap_or_else(|| s.block(dim, *pos)) })
    };
    let hand = |player: &EntityId, hand: i32| -> ItemData {
        s.players.get(player).map_or_else(ItemData::default, |p| item::to_data(&p.inventory.slots[p.inventory.hand_slot(hand)]))
    };
    let place = |dim, pos: Vec3| Place { world: api::dim(dim), pos: pos.into(), yaw: 0.0, pitch: 0.0 };
    let cancelled = e.is_cancelled();
    Some(match e {
        Event::Join { player, message: m } => encode(&JoinEvent { player: who(player)?, message: message(s, *player, m) }),
        Event::Quit { player, message: m } => encode(&QuitEvent { player: who(player)?, message: message(s, *player, m) }),
        Event::Chat { player, message, format, .. } => {
            encode(&ChatEvent { player: who(player)?, message: message.clone(), format: format.clone(), cancelled })
        }
        Event::Command { player, command, .. } => encode(&CommandEvent { player: who(player)?, command: command.clone(), cancelled }),
        Event::Move { player, from, to, .. } => encode(&MoveEvent { player: who(player)?, from: Pos::from(*from), to: Pos::from(*to), cancelled }),
        Event::BlockBreak { player, pos, state, .. } => {
            encode(&BlockBreakEvent { player: who(player)?, block: block(player, pos, Some(*state))?, cancelled })
        }
        Event::BlockPlace { player, pos, state, .. } => {
            encode(&BlockPlaceEvent { player: who(player)?, block: block(player, pos, Some(*state))?, cancelled })
        }
        Event::Interact { player, pos, .. } => {
            encode(&ClickBlockEvent { player: who(player)?, block: block(player, pos, None)?, item: hand(player, 0), cancelled })
        }
        Event::HitBlock { player, pos, .. } => {
            encode(&HitBlockEvent { player: who(player)?, block: block(player, pos, None)?, item: hand(player, 0), cancelled })
        }
        Event::UseItem { player, hand: h, .. } => encode(&UseItemEvent { player: who(player)?, item: hand(player, *h), cancelled }),
        Event::Swing { player } => encode(&SwingEvent { player: who(player)?, item: hand(player, 0) }),
        Event::InteractEntity { player, target, .. } => {
            encode(&ClickEntityEvent { player: who(player)?, entity: who(target)?, item: hand(player, 0), cancelled })
        }
        Event::Damage { target, source, amount, .. } => {
            encode(&DamageEvent { target: who(target)?, attacker: maybe(source), amount: *amount, cancelled })
        }
        Event::Death { entity, killer } => encode(&DeathEvent { entity: who(entity)?, killer: maybe(killer) }),
        Event::Respawn { player, place } => {
            let location = place.map(|(d, pos, yaw, pitch)| Place { world: api::dim(d), pos: pos.into(), yaw, pitch });
            encode(&RespawnEvent { player: who(player)?, location })
        }
        Event::DropItem { player, item: i, .. } => encode(&DropItemEvent { player: who(player)?, item: item::to_data(i), cancelled }),
        Event::PickupItem { player, item: i, .. } => encode(&PickupItemEvent { player: who(player)?, item: item::to_data(i), cancelled }),
        Event::InventoryClick { player, slot, button, .. } => {
            let p = s.players.get(player)?;
            let item = usize::try_from(*slot).ok().filter(|_| p.menu.is_none()).and_then(|i| p.inventory.slots.get(i));
            let item = item.map(item::to_data).unwrap_or_default();
            encode(&InventoryClickEvent { player: who(player)?, slot: *slot, button: *button, item, cancelled })
        }
        Event::MobSpawn { entity, .. } => encode(&MobSpawnEvent { entity: who(entity)?, cancelled }),
        Event::Sneak { player, sneaking } => encode(&SneakEvent { player: who(player)?, sneaking: *sneaking }),
        Event::ToggleFlight { player, flying, .. } => encode(&ToggleFlightEvent { player: who(player)?, flying: *flying, cancelled }),
        Event::HotbarChange { player, slot } => encode(&HotbarChangeEvent { player: who(player)?, slot: *slot, item: hand(player, 0) }),
        Event::Explode { dim, pos, power, source, .. } => {
            encode(&ExplodeEvent { location: place(*dim, *pos), source: maybe(source), power: *power, cancelled })
        }
        Event::ProjectileHit { projectile, shooter, pos, target } => {
            let dim = s.body(*projectile)?.dim;
            let (projectile, shooter, target) = (who(projectile)?, maybe(shooter), maybe(target));
            encode(&ProjectileHitEvent { projectile, shooter, location: place(dim, *pos), target })
        }
        Event::Tick => encode(&TickEvent { tick: s.tick }),
        Event::Consume { player, hand: h, .. } => encode(&ConsumeEvent { player: who(player)?, item: hand(player, *h), cancelled }),
        Event::MenuClick { .. } | Event::MenuClose { .. } => return None,
    })
}

// a wrong answer can't come from the API; ignore it
pub fn get<T: serde::de::DeserializeOwned>(data: &[u8]) -> Option<T> {
    decode(data).inspect_err(|e| tracing::warn!("bad event from a plugin: {e}")).ok()
}
/// Takes over what a plugin changed.
pub fn apply(e: &mut Event, data: &[u8]) {
    macro_rules! cancels {
        ($($st:ident: $c:expr),*) => { match e {
            $(Event::$st { cancelled, .. } => { if let Some(v) = $c { *cancelled = v; } })*
            _ => {}
        } };
    }
    match e {
        Event::Join { message, .. } => {
            if let Some(v) = get::<JoinEvent>(data) {
                *message = v.message.map(|m| text::parse(&m));
            }
        }
        Event::Quit { message, .. } => {
            if let Some(v) = get::<QuitEvent>(data) {
                *message = v.message.map(|m| text::parse(&m));
            }
        }
        Event::Chat { message, format, cancelled, .. } => {
            if let Some(v) = get::<ChatEvent>(data) {
                (*message, *format, *cancelled) = (v.message, v.format, v.cancelled);
            }
        }
        Event::Command { command, cancelled, .. } => {
            if let Some(v) = get::<CommandEvent>(data) {
                (*command, *cancelled) = (v.command.trim_start_matches('/').to_owned(), v.cancelled);
            }
        }
        Event::Damage { amount, cancelled, .. } => {
            if let Some(v) = get::<DamageEvent>(data) {
                *cancelled = v.cancelled;
                if v.amount.is_finite() {
                    *amount = v.amount.max(0.0);
                }
            }
        }
        Event::Explode { power, cancelled, .. } => {
            if let Some(v) = get::<ExplodeEvent>(data) {
                *cancelled = v.cancelled;
                if v.power.is_finite() {
                    *power = v.power.clamp(0.0, 50.0);
                }
            }
        }
        Event::Respawn { place, .. } => {
            if let Some(v) = get::<RespawnEvent>(data) {
                *place = v.location.and_then(|l| Some((api::dim_back(l.world), api::position(l.pos).ok()?, l.yaw, l.pitch)));
            }
        }
        _ => cancels! {
            Move: get::<MoveEvent>(data).map(|v| v.cancelled),
            BlockBreak: get::<BlockBreakEvent>(data).map(|v| v.cancelled),
            BlockPlace: get::<BlockPlaceEvent>(data).map(|v| v.cancelled),
            Interact: get::<ClickBlockEvent>(data).map(|v| v.cancelled),
            HitBlock: get::<HitBlockEvent>(data).map(|v| v.cancelled),
            UseItem: get::<UseItemEvent>(data).map(|v| v.cancelled),
            InteractEntity: get::<ClickEntityEvent>(data).map(|v| v.cancelled),
            DropItem: get::<DropItemEvent>(data).map(|v| v.cancelled),
            PickupItem: get::<PickupItemEvent>(data).map(|v| v.cancelled),
            InventoryClick: get::<InventoryClickEvent>(data).map(|v| v.cancelled),
            MobSpawn: get::<MobSpawnEvent>(data).map(|v| v.cancelled),
            Consume: get::<ConsumeEvent>(data).map(|v| v.cancelled),
            ToggleFlight: get::<ToggleFlightEvent>(data).map(|v| v.cancelled)
        },
    }
}
