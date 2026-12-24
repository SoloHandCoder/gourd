//! Events only plugins care about. The game calls one function per event where it happens.
//!
//! Each builds the event the plugins get, only if one listens, and tells what they decided. Afterwards the player may be
//! gone or somewhere else.
use super::bridge::{Wire, wire::*};
use super::{api, item, text};
use crate::entity::{EntityId, Vec3};
use crate::player::GameMode;
use crate::server::Server;
use gourd_data::State;
use gourd_plugin_types::{BlockRef, EntityRef, EventKind, ItemData, Place};
use gourd_protocol::ItemStack;
use gourd_world::{BlockPos, Dim};

/// Position, yaw, pitch.
pub type Spot = (Dim, Vec3, f32, f32);

pub fn hears(s: &Server, kind: EventKind) -> bool {
    s.plugins.listeners.get(kind as usize).is_some_and(|l| !l.is_empty())
}
/// `make` returns `None` if someone in the event is gone. The answer is `None` if nobody listened.
fn send<E: Wire>(s: &mut Server, make: impl FnOnce(&Server) -> Option<E>) -> Option<E> {
    if !hears(s, E::KIND) {
        return None;
    }
    let e = make(s)?;
    Some(super::send(s, e))
}
fn allowed<E: Wire>(s: &mut Server, make: impl FnOnce(&Server) -> Option<E>) -> bool {
    send(s, make).is_none_or(|e| !e.cancelled())
}

fn who(s: &Server, id: EntityId) -> Option<EntityRef> {
    api::entity_ref(s, id)
}
fn player(s: &Server, id: EntityId) -> Option<EntityRef> {
    s.players.contains_key(&id).then(|| who(s, id))?
}
fn block(s: &Server, dim: Dim, pos: BlockPos) -> BlockRef {
    will_be(dim, pos, s.block(dim, pos))
}
fn will_be(dim: Dim, pos: BlockPos, state: State) -> BlockRef {
    BlockRef { world: api::dim(dim), pos: pos.into(), state }
}
fn place((dim, pos, yaw, pitch): Spot) -> Place {
    Place { world: api::dim(dim), pos: pos.into(), yaw, pitch }
}
fn here(s: &Server, id: EntityId) -> Option<Place> {
    s.body(id).map(|b| place((b.dim, b.pos, b.yaw, b.pitch)))
}

// ---- moving ----

pub fn ride_move(s: &mut Server, id: EntityId, vehicle: EntityId, from: Vec3, to: Vec3) -> bool {
    allowed(s, |s| Some(RideMoveEvent { player: player(s, id)?, vehicle: who(s, vehicle)?, from: from.into(), to: to.into(), cancelled: false }))
}
pub fn mount(s: &mut Server, rider: EntityId, vehicle: EntityId) -> bool {
    allowed(s, |s| Some(MountEvent { entity: who(s, rider)?, vehicle: who(s, vehicle)?, cancelled: false }))
}
pub fn dismount(s: &mut Server, rider: EntityId, vehicle: EntityId) -> bool {
    allowed(s, |s| Some(DismountEvent { entity: who(s, rider)?, vehicle: who(s, vehicle)?, cancelled: false }))
}
/// Where a teleport goes in the end; `None` if it doesn't happen. For anything but a player nothing is asked.
pub fn teleport(s: &mut Server, id: EntityId, to: Spot) -> Option<Spot> {
    let sent = send(s, |s| Some(TeleportEvent { player: player(s, id)?, from: here(s, id)?, to: place(to), cancelled: false }));
    let Some(e) = sent else { return Some(to) };
    if e.cancelled || !s.players.contains_key(&id) {
        return None;
    }
    let look = |new: f32, old: f32| if new.is_finite() { new } else { old };
    let pos = api::position(e.to.pos).unwrap_or(to.1);
    Some((api::dim_back(e.to.world), pos, look(e.to.yaw, to.2), look(e.to.pitch, to.3).clamp(-90.0, 90.0)))
}
pub fn change_world(s: &mut Server, id: EntityId, dim: Dim, pos: Vec3) {
    send(s, |s| Some(ChangeWorldEvent { player: player(s, id)?, from: place((dim, pos, 0.0, 0.0)) }));
}
pub fn jump(s: &mut Server, id: EntityId) {
    send(s, |s| Some(JumpEvent { player: player(s, id)? }));
}
pub fn sprint(s: &mut Server, id: EntityId, sprinting: bool) {
    send(s, |s| Some(SprintEvent { player: player(s, id)?, sprinting }));
}

// ---- items and windows ----

fn hand(s: &Server, id: EntityId, hand: i32) -> ItemData {
    s.players.get(&id).map_or_else(ItemData::default, |p| item::to_data(&p.inventory.slots[p.inventory.hand_slot(hand)]))
}
pub fn swap_hands(s: &mut Server, id: EntityId) -> bool {
    allowed(s, |s| Some(SwapHandsEvent { player: player(s, id)?, hand: hand(s, id, 0), off_hand: hand(s, id, 1), cancelled: false }))
}
pub fn creative_click(s: &mut Server, id: EntityId, slot: i32, i: &ItemStack) -> bool {
    allowed(s, |s| Some(CreativeClickEvent { player: player(s, id)?, slot, item: item::to_data(i), cancelled: false }))
}
/// `cargo` is the cart, boat or animal at `pos` if it isn't about a block.
pub fn open_container(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos, cargo: Option<EntityId>) -> bool {
    allowed(s, |s| {
        Some(OpenContainerEvent { player: player(s, id)?, block: block(s, dim, pos), entity: cargo.and_then(|e| who(s, e)), cancelled: false })
    })
}
pub fn close_container(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos, cargo: Option<EntityId>) {
    send(s, |s| Some(CloseContainerEvent { player: player(s, id)?, block: block(s, dim, pos), entity: cargo.and_then(|e| who(s, e)) }));
}
pub fn craft(s: &mut Server, id: EntityId, i: &ItemStack) {
    send(s, |s| Some(CraftEvent { player: player(s, id)?, item: item::to_data(i) }));
}
pub fn enchant(s: &mut Server, id: EntityId, i: &ItemStack, levels: i32) {
    send(s, |s| Some(EnchantEvent { player: player(s, id)?, item: item::to_data(i), levels }));
}
pub fn tool_break(s: &mut Server, id: EntityId, i: &ItemStack) {
    send(s, |s| Some(ToolBreakEvent { player: player(s, id)?, item: item::to_data(i) }));
}
pub fn fish(s: &mut Server, id: EntityId, i: &ItemStack) -> bool {
    allowed(s, |s| Some(FishEvent { player: player(s, id)?, item: item::to_data(i), cancelled: false }))
}
pub fn bucket(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos, i: &ItemStack, fill: bool) -> bool {
    allowed(s, |s| Some(BucketEvent { player: player(s, id)?, block: block(s, dim, pos), item: item::to_data(i), fill, cancelled: false }))
        && s.players.contains_key(&id)
}
/// What a player wants to write on a sign: per line the text as they typed it, or a plugin's with colours. `None` if refused.
pub fn sign_edit(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos, front: bool, typed: &[String; 4]) -> Option<[SignLine; 4]> {
    let plain = || typed.clone().map(SignLine::Typed);
    let clean = typed.each_ref().map(|l| text::clean(l));
    let sent = send(s, |s| {
        let lines = clean.to_vec();
        Some(SignEditEvent { player: player(s, id)?, block: block(s, dim, pos), front, lines, cancelled: false })
    });
    let Some(e) = sent else { return Some(plain()) };
    if e.cancelled {
        return None;
    }
    let mut out = plain();
    for (i, o) in out.iter_mut().enumerate() {
        let new = e.lines.get(i).map_or("", String::as_str);
        if new != clean[i] {
            *o = SignLine::Styled(text::parse(new));
        }
    }
    Some(out)
}
pub enum SignLine {
    Typed(String),
    Styled(gourd_protocol::Text),
}

// ---- the state of players ----

pub fn gamemode(s: &mut Server, id: EntityId, mode: GameMode) -> bool {
    allowed(s, |s| Some(GamemodeChangeEvent { player: player(s, id)?, gamemode: api::mode(mode), cancelled: false }))
}
/// Compares with the last tick, because levels change in many places.
pub fn levels(s: &mut Server) {
    if !hears(s, EventKind::LevelChange) {
        return s.plugins.levels.clear();
    }
    let now: std::collections::HashMap<_, _> = s.players.iter().map(|(id, p)| (*id, p.vitals.xp_level)).collect();
    let old = std::mem::replace(&mut s.plugins.levels, now.clone());
    for (id, to) in now {
        if let Some(from) = old.get(&id).copied().filter(|f| *f != to) {
            send(s, |s| Some(LevelChangeEvent { player: player(s, id)?, from, to }));
        }
    }
}
pub fn gain_xp(s: &mut Server, id: EntityId, amount: i32) -> i32 {
    match send(s, |s| Some(GainXpEvent { player: player(s, id)?, amount, cancelled: false })) {
        Some(e) if e.cancelled => 0,
        Some(e) => e.amount.max(0),
        None => amount,
    }
}
pub fn food(s: &mut Server, id: EntityId, before: i32, food: i32) -> i32 {
    if before == food {
        return food;
    }
    match send(s, |s| Some(FoodChangeEvent { player: player(s, id)?, before, food, cancelled: false })) {
        Some(e) if e.cancelled => before,
        Some(e) => e.food.clamp(0, 20),
        None => food,
    }
}
pub fn heal(s: &mut Server, id: EntityId, amount: f32) -> f32 {
    match send(s, |s| Some(HealEvent { entity: who(s, id)?, amount, cancelled: false })) {
        Some(e) if e.cancelled || !e.amount.is_finite() => 0.0,
        Some(e) => e.amount.max(0.0),
        None => amount,
    }
}
pub fn enter_bed(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos) -> bool {
    allowed(s, |s| Some(EnterBedEvent { player: player(s, id)?, block: block(s, dim, pos), cancelled: false })) && s.players.contains_key(&id)
}
pub fn leave_bed(s: &mut Server, id: EntityId) {
    send(s, |s| Some(LeaveBedEvent { player: player(s, id)? }));
}
pub fn advancement(s: &mut Server, id: EntityId, name: &str) {
    send(s, |s| Some(AdvancementEvent { player: player(s, id)?, advancement: name.into() }));
}

// ---- entities ----

pub fn shoot(s: &mut Server, projectile: EntityId, shooter: Option<EntityId>) -> bool {
    allowed(s, |s| Some(ShootEvent { projectile: who(s, projectile)?, shooter: shooter.and_then(|o| who(s, o)), cancelled: false }))
}
fn target(s: &mut Server, mob: EntityId, target: EntityId) -> bool {
    allowed(s, |s| Some(TargetEvent { mob: who(s, mob)?, target: who(s, target)?, cancelled: false }))
}
pub fn tame(s: &mut Server, id: EntityId, animal: EntityId) -> bool {
    allowed(s, |s| Some(TameEvent { player: player(s, id)?, entity: who(s, animal)?, cancelled: false }))
}
pub fn item_spawn(s: &mut Server, id: EntityId, i: &ItemStack) -> bool {
    allowed(s, |s| Some(ItemSpawnEvent { entity: who(s, id)?, item: item::to_data(i), cancelled: false }))
}

// ---- the world ----

pub fn weather(s: &mut Server, rain: bool, thunder: bool) -> bool {
    let name = |rain, thunder| match (rain, thunder) {
        (true, true) => "thunder",
        (true, false) => "rain",
        _ => "clear",
    };
    let new = name(rain, thunder);
    new == name(s.weather.rain, s.weather.thunder) || allowed(s, |_| Some(WeatherChangeEvent { weather: new.into(), cancelled: false }))
}
pub fn lightning(s: &mut Server, dim: Dim, pos: Vec3) -> bool {
    allowed(s, |_| Some(LightningStrikeEvent { location: place((dim, pos, 0.0, 0.0)), cancelled: false }))
}
pub fn burn(s: &mut Server, dim: Dim, pos: BlockPos) -> bool {
    allowed(s, |s| Some(BlockBurnEvent { block: block(s, dim, pos), cancelled: false }))
}
pub fn ignite(s: &mut Server, dim: Dim, pos: BlockPos, by: Option<EntityId>) -> bool {
    allowed(s, |s| Some(IgniteEvent { block: block(s, dim, pos), player: by.and_then(|p| player(s, p)), cancelled: false }))
}
pub fn grow(s: &mut Server, dim: Dim, pos: BlockPos, new: State) -> bool {
    allowed(s, |_| Some(GrowEvent { block: will_be(dim, pos, new), cancelled: false }))
}
pub fn decay(s: &mut Server, dim: Dim, pos: BlockPos) -> bool {
    allowed(s, |s| Some(LeavesDecayEvent { block: block(s, dim, pos), cancelled: false }))
}
pub fn step_on(s: &mut Server, id: EntityId, dim: Dim, pos: BlockPos) -> bool {
    allowed(s, |s| Some(StepOnEvent { entity: who(s, id)?, block: block(s, dim, pos), cancelled: false }))
}
/// Mobs that found somebody to attack since the last tick.
pub fn targets(s: &mut Server) {
    if !hears(s, EventKind::Target) {
        return s.plugins.targets.clear();
    }
    let mobs = s.worlds.iter().flat_map(|w| w.entities.values());
    let now: std::collections::HashMap<_, _> = mobs.filter_map(|e| Some((e.body.id, e.mob().filter(|m| m.alive())?.target?))).collect();
    let old = std::mem::replace(&mut s.plugins.targets, now.clone());
    for (mob, victim) in now {
        if old.get(&mob) != Some(&victim)
            && !target(s, mob, victim)
            && let Some(m) = s.mob_mut(mob)
        {
            (m.target, m.anger) = (None, 0);
            s.plugins.targets.remove(&mob);
        }
    }
}
/// Moves a player if no plugin minds. The chunk must be loaded.
pub fn send_to(s: &mut Server, id: EntityId, to: Spot) -> bool {
    let Some((dim, pos, yaw, pitch)) = teleport(s, id, to) else { return false };
    if (dim, pos) != (to.0, to.1) {
        let p = crate::entity::block_pos(pos);
        s.load_chunk_now(dim, (p.0 >> 4, p.2 >> 4));
    }
    if let Some(v) = s.players.get(&id).and_then(|p| p.body.vehicle) {
        dismount(s, id, v);
    }
    let Some(p) = s.players.get_mut(&id) else { return false };
    if p.body.dim == dim {
        s.teleport(id, pos, yaw, pitch);
    } else {
        (p.body.yaw, p.body.head_yaw, p.body.pitch) = (yaw, yaw, pitch);
        s.change_dim(id, dim, pos);
    }
    true
}
