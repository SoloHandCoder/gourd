use crate::rt::{act, ask};
use crate::{Block, Container, Item, Player, Pos, Ticks, World};
use gourd_plugin_types::state;
use gourd_plugin_types::{BlockPos, ContainerRef, EntityChange, EntityInfo, EntityRef, Request, Slot};
use serde::{Deserialize, Serialize};

/// Anything that isn't a block: mobs, dropped items, arrows, holograms and [players](Player).
///
/// This is a small handle you can copy freely and keep for later. Once the entity is gone, changes do nothing and
/// questions give empty answers.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// server.on_death(|e| {
///     if e.entity.is("zombie") {
///         e.entity.world().drop_item(e.entity.position(), "diamond");
///     }
/// });
/// # }
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Entity(pub(crate) EntityRef);

impl std::fmt::Debug for Entity {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Entity({})", self.0.id)
    }
}
impl From<&Entity> for Entity {
    fn from(e: &Entity) -> Self {
        *e
    }
}
impl From<Player> for Entity {
    fn from(p: Player) -> Self {
        p.0
    }
}
impl From<&Player> for Entity {
    fn from(p: &Player) -> Self {
        p.0
    }
}

impl Entity {
    #[track_caller]
    pub(crate) fn change(&self, c: EntityChange) {
        act(Request::ChangeEntity(self.0, c));
    }
    fn info(&self) -> EntityInfo {
        ask(Request::Entity(self.0))
    }

    /// The type of entity, such as `"zombie"`.
    pub fn kind(&self) -> String {
        self.info().kind
    }
    /// Is it this type of entity?
    #[track_caller]
    pub fn is(&self, kind: &str) -> bool {
        crate::names::check(gourd_plugin_types::NameKind::Entity, kind);
        self.kind() == kind.trim_start_matches("minecraft:")
    }
    /// The player this is, or `None` for everything else.
    pub fn as_player(&self) -> Option<Player> {
        self.info().is_player.then_some(Player(*self))
    }
    pub fn is_player(&self) -> bool {
        self.info().is_player
    }
    /// Is it an animal, monster or villager?
    pub fn is_mob(&self) -> bool {
        self.info().is_mob
    }
    /// Is it still in the world? For players: are they online?
    pub fn exists(&self) -> bool {
        ask(Request::Exists(self.0))
    }
    /// The custom name if it has one, else its type. For players use [`Player::name`].
    pub fn display_name(&self) -> String {
        let i = self.info();
        i.name.unwrap_or_else(|| i.kind.replace('_', " "))
    }

    /// Where its feet are.
    pub fn position(&self) -> Pos {
        self.info().place.pos
    }
    /// The block its feet are in.
    pub fn block_position(&self) -> BlockPos {
        self.position().block()
    }
    /// The block it stands on.
    pub fn block_below(&self) -> Block {
        let p = self.location();
        p.world.block(p.pos.offset(0.0, -0.1, 0.0))
    }
    pub fn eye_position(&self) -> Pos {
        self.info().eye
    }
    pub fn world(&self) -> World {
        World(self.info().place.world)
    }
    /// World, position and look direction together. Can be saved and used with [`teleport`](Self::teleport).
    pub fn location(&self) -> Location {
        let p = self.info().place;
        Location { world: World(p.world), pos: p.pos, yaw: p.yaw, pitch: p.pitch }
    }
    /// The direction it looks in, with length 1.
    pub fn look_direction(&self) -> Pos {
        self.location().direction()
    }
    /// Moves it. Takes coordinates (same world), a [`Location`], a block, or another entity or player.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player, other: Player) {
    /// player.teleport((100, 64, -20));
    /// player.teleport(player.position().up(10.0));
    /// player.teleport(other);
    /// player.teleport(nether().at((0, 70, 0)));
    /// # }
    /// ```
    #[track_caller]
    pub fn teleport(&self, to: impl Destination) {
        let c = to.into_change(self);
        self.change(c);
    }
    /// Movement in blocks per tick.
    pub fn velocity(&self) -> Pos {
        self.info().velocity
    }
    /// Pushes it. `(0.0, 1.0, 0.0)` throws a player about 6 blocks up.
    #[track_caller]
    pub fn set_velocity(&self, v: impl Into<Pos>) {
        self.change(EntityChange::Velocity(v.into()));
    }
    /// Throws it in the direction it looks.
    #[track_caller]
    pub fn launch_forward(&self, strength: f64) {
        self.set_velocity(self.look_direction() * strength);
    }
    pub fn on_ground(&self) -> bool {
        self.info().on_ground
    }
    /// How long it has been in the world, in ticks.
    pub fn age(&self) -> u32 {
        self.info().age
    }
    /// Distance in blocks. Only makes sense within one world.
    pub fn distance(&self, to: impl Into<Pos>) -> f64 {
        self.position().distance(to)
    }

    /// Health in half hearts; a healthy player has 20.
    pub fn health(&self) -> f32 {
        self.info().health
    }
    pub fn max_health(&self) -> f32 {
        self.info().max_health
    }
    /// 0 kills it.
    #[track_caller]
    pub fn set_health(&self, half_hearts: impl Into<f64>) {
        self.change(EntityChange::Health(half_hearts.into() as f32));
    }
    /// Gives back health.
    #[track_caller]
    pub fn heal(&self, half_hearts: impl Into<f64>) {
        self.change(EntityChange::Heal(half_hearts.into() as f32));
    }
    /// Hurts it like in the game: armour counts and it can die.
    #[track_caller]
    pub fn damage(&self, half_hearts: impl Into<f64>) {
        self.change(EntityChange::Damage { amount: half_hearts.into() as f32, attacker: None, kind: "generic".into() });
    }
    /// Hurts it, with someone to blame.
    #[track_caller]
    pub fn damage_by(&self, half_hearts: impl Into<f64>, attacker: impl Into<Entity>) {
        let attacker = attacker.into();
        let kind = if attacker.is_player() { "player_attack" } else { "mob_attack" };
        self.change(EntityChange::Damage { amount: half_hearts.into() as f32, attacker: Some(attacker.0), kind: kind.into() });
    }
    #[track_caller]
    pub fn kill(&self) {
        self.change(EntityChange::Damage { amount: f32::MAX, attacker: None, kind: "generic_kill".into() });
    }
    /// Gives a potion effect. Level 1 is the normal one.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// player.effect("speed", 2, seconds(30));
    /// # }
    /// ```
    #[track_caller]
    pub fn effect(&self, name: &str, level: i32, time: crate::Ticks) {
        self.change(EntityChange::Effect { name: name.into(), level: level.max(1) - 1, ticks: time.0 as i32 });
    }
    /// Its potion effects with their levels, where 1 is the normal one.
    pub fn effects(&self) -> Vec<(String, i32)> {
        let all: Vec<(String, i32, i32)> = ask(Request::Effects(self.0));
        all.into_iter().map(|e| (e.0, e.1 + 1)).collect()
    }
    #[track_caller]
    pub fn remove_effect(&self, name: &str) {
        self.change(EntityChange::ClearEffect(Some(name.into())));
    }
    #[track_caller]
    pub fn clear_effects(&self) {
        self.change(EntityChange::ClearEffect(None));
    }

    /// Shows a name above it. An empty one removes the name.
    #[track_caller]
    pub fn set_name(&self, name: impl std::fmt::Display) {
        self.change(EntityChange::Name(Some(name.to_string()).filter(|n| !n.is_empty())));
    }
    /// The outline that can be seen through walls.
    #[track_caller]
    pub fn set_glowing(&self, on: bool) {
        self.change(EntityChange::Glowing(on));
    }
    #[track_caller]
    pub fn set_invisible(&self, on: bool) {
        self.change(EntityChange::Invisible(on));
    }
    #[track_caller]
    pub fn set_gravity(&self, on: bool) {
        self.change(EntityChange::Gravity(on));
    }
    /// Sets it on fire. A time of 0 puts it out.
    #[track_caller]
    pub fn set_on_fire(&self, time: Ticks) {
        self.change(EntityChange::Fire(time.0 as i32));
    }
    /// Changes how much health it can have, in half hearts: 20 is normal for players. Items and effects come on top.
    #[track_caller]
    pub fn set_max_health(&self, half_hearts: f32) {
        self.change(EntityChange::MaxHealth(half_hearts));
    }
    /// Makes no sounds.
    #[track_caller]
    pub fn set_silent(&self, on: bool) {
        self.change(EntityChange::Silent(on));
    }
    /// Gives a mob something to hold or wear.
    #[track_caller]
    pub fn equip(&self, slot: Slot, item: impl Into<Item>) {
        self.change(EntityChange::Equip(slot, item.into().0));
    }
    /// Sits on another entity.
    #[track_caller]
    pub fn ride(&self, vehicle: impl Into<Entity>) {
        self.change(EntityChange::Ride(Some(vehicle.into().0)));
    }
    #[track_caller]
    pub fn stop_riding(&self) {
        self.change(EntityChange::Ride(None));
    }
    fn state(&self, bit: u32) -> bool {
        ask::<u32>(Request::EntityState(self.0)) & bit != 0
    }
    pub fn is_on_fire(&self) -> bool {
        self.state(state::BURNING)
    }
    pub fn is_glowing(&self) -> bool {
        self.state(state::GLOWING)
    }
    /// By a potion or a plugin. For players that a plugin hides, see [`Player::can_see`].
    pub fn is_invisible(&self) -> bool {
        self.state(state::INVISIBLE)
    }
    pub fn is_silent(&self) -> bool {
        self.state(state::SILENT)
    }
    pub fn has_gravity(&self) -> bool {
        !self.state(state::NO_GRAVITY)
    }
    /// Young animals, and small zombies.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(cow: Entity) {
    /// if cow.is_baby() {
    ///     cow.set_baby(false); // grown up at once
    /// }
    /// # }
    /// ```
    pub fn is_baby(&self) -> bool {
        self.state(state::BABY)
    }
    /// Makes an animal, villager or zombie young or grown up.
    #[track_caller]
    pub fn set_baby(&self, on: bool) {
        self.change(EntityChange::Baby(on));
    }
    pub fn is_tamed(&self) -> bool {
        self.state(state::TAME)
    }
    /// Pets that were told to sit.
    pub fn is_sitting(&self) -> bool {
        self.state(state::SITTING)
    }
    /// Players in a bed.
    pub fn is_sleeping(&self) -> bool {
        self.state(state::SLEEPING)
    }
    /// Players who fly with an elytra.
    pub fn is_gliding(&self) -> bool {
        self.state(state::GLIDING)
    }
    /// Players who swim, not those who only stand in water.
    pub fn is_swimming(&self) -> bool {
        self.state(state::SWIMMING)
    }
    /// The unique id of the player a pet belongs to, as in [`Player::uuid`]. They may be offline.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player, wolf: Entity) {
    /// if wolf.owner() == Some(player.uuid()) {
    ///     player.message("That's your dog");
    /// }
    /// # }
    /// ```
    pub fn owner(&self) -> Option<String> {
        ask::<Option<u128>>(Request::OwnerOf(self.0)).map(|u| format!("{u:032x}"))
    }
    /// Makes an animal the pet of a player.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// if let Some(wolf) = player.world().spawn("wolf", player.position()) {
    ///     wolf.tame(player);
    /// }
    /// # }
    /// ```
    #[track_caller]
    pub fn tame(&self, owner: impl Into<Player>) {
        self.change(EntityChange::Owner(Some(owner.into().0.0.uuid)));
    }
    /// The pet belongs to nobody any more and is wild again.
    #[track_caller]
    pub fn untame(&self) {
        self.change(EntityChange::Owner(None));
    }
    /// What a minecart or boat with a chest, or a donkey, mule or llama with one carries. `None` if it has no chest.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// if let Some(chest) = player.vehicle().and_then(|donkey| donkey.container()) {
    ///     chest.add(("wheat", 16));
    /// }
    /// # }
    /// ```
    pub fn container(&self) -> Option<Container> {
        Some(Container(ContainerRef::Entity(self.0))).filter(Container::exists)
    }
    /// Whom a mob is attacking.
    pub fn target(&self) -> Option<Entity> {
        ask::<Option<_>>(Request::TargetOf(self.0)).map(Entity)
    }
    /// Lets a mob attack someone, or nobody. Peaceful animals have no way to attack.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// for mob in player.nearby(10.0) {
    ///     if mob.target() == Some(player.into()) {
    ///         mob.set_target(None::<Entity>);
    ///     }
    /// }
    /// # }
    /// ```
    #[track_caller]
    pub fn set_target(&self, target: Option<impl Into<Entity>>) {
        self.change(EntityChange::Target(target.map(|t| t.into().0)));
    }
    pub fn vehicle(&self) -> Option<Entity> {
        self.info().vehicle.map(Entity)
    }
    /// The item, if this is a dropped item.
    pub fn dropped_item(&self) -> Option<Item> {
        self.info().item.map(Item)
    }
    /// Changes the text of a hologram, see [`World::hologram`].
    #[track_caller]
    pub fn set_text(&self, text: impl std::fmt::Display) {
        self.change(EntityChange::Text(text.to_string()));
    }
    /// Takes it out of the world without dying. Does nothing to players.
    #[track_caller]
    pub fn remove(&self) {
        self.change(EntityChange::Remove);
    }
    /// Other entities within `blocks`, nearest first.
    pub fn nearby(&self, blocks: f64) -> Vec<Entity> {
        let l = self.location();
        l.world.entities_near(l.pos, blocks).into_iter().filter(|e| e != self).collect()
    }
}

/// A point in a world with a look direction. Can be saved.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Location {
    pub world: World,
    pub pos: Pos,
    pub yaw: f32,
    pub pitch: f32,
}
impl Location {
    /// The direction it looks in, with length 1.
    pub fn direction(&self) -> Pos {
        let (yaw, pitch) = ((self.yaw as f64).to_radians(), (self.pitch as f64).to_radians());
        Pos::new(-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos())
    }
    /// The same place, turned so that a player standing there looks at a point.
    pub fn facing(mut self, target: impl Into<Pos>) -> Self {
        let eyes = self.pos + Pos::new(0.0, 1.62, 0.0);
        let d = target.into() - eyes;
        self.yaw = (-d.x).atan2(d.z).to_degrees() as f32;
        self.pitch = (-d.y).atan2((d.x * d.x + d.z * d.z).sqrt()).to_degrees() as f32;
        self
    }
    pub fn block(&self) -> Block {
        self.world.block(self.pos)
    }
}
impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.pos)
    }
}

macro_rules! positions {
    ($($t:ty: |$v:ident| $e:expr;)*) => {
        $(impl From<$t> for Pos { fn from($v: $t) -> Pos { $e } }
          impl From<$t> for BlockPos { fn from($v: $t) -> BlockPos { let p: Pos = $e; p.block() } })*
    };
}
positions! {
    Location: |l| l.pos;
    &Location: |l| l.pos;
    Entity: |e| e.position();
    &Entity: |e| e.position();
    Player: |p| p.position();
    &Player: |p| p.position();
    Block: |b| b.pos.into();
    &Block: |b| b.pos.into();
}

/// Things you can teleport to: coordinates, a [`Location`], a [`Block`], an entity or a player.
#[diagnostic::on_unimplemented(
    message = "can't teleport to `{Self}`",
    label = "use coordinates like (10, 64, 10), a Location, a Block, an Entity or a Player"
)]
pub trait Destination {
    #[doc(hidden)]
    fn into_change(self, who: &Entity) -> EntityChange;
}
impl Destination for Location {
    fn into_change(self, _: &Entity) -> EntityChange {
        EntityChange::Teleport(gourd_plugin_types::Place { world: self.world.0, pos: self.pos, yaw: self.yaw, pitch: self.pitch })
    }
}
impl Destination for &Location {
    fn into_change(self, e: &Entity) -> EntityChange {
        (*self).into_change(e)
    }
}
macro_rules! coordinates {
    ($($t:ty),*) => { $(impl Destination for $t {
        fn into_change(self, who: &Entity) -> EntityChange {
            EntityChange::Move(who.world().0, self.into())
        }
    })* };
}
coordinates!(Pos, BlockPos, (i32, i32, i32), (f64, f64, f64));
macro_rules! things {
    ($($t:ty),*) => { $(impl Destination for $t {
        fn into_change(self, _: &Entity) -> EntityChange {
            EntityChange::Move(self.world().0, self.into())
        }
    })* };
}
things!(Entity, &Entity, Player, &Player, Block, &Block);
