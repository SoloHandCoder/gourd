use crate::names;
use crate::rt::{act, ask, request};
use crate::{Entity, Item, Location, Player, Pos};
use gourd_plugin_types::{Audience, BlockPos, BlockRef, Dim, EntityRef, HitData, Particle, Place, Request};
use serde::{Deserialize, Serialize};
use std::fmt::Display;

/// The overworld, the nether or the end.
///
/// Positions can be coordinates `(10, 64, -3)`, a [`Pos`], a [`BlockPos`], a [`Block`], a [`Location`], an [`Entity`] or a
/// [`Player`]. Chunks that aren't loaded are loaded for you.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// let world = player.world();
/// world.set_block((0, 80, 0), "gold_block");
/// world.fill((0, 80, 0), (10, 80, 10), "glass");
/// world.spawn("cow", player);
/// world.sound(player, "entity.cow.ambient");
/// # }
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct World(pub(crate) Dim);

/// The normal world.
pub fn overworld() -> World {
    World(Dim::Overworld)
}
pub fn nether() -> World {
    World(Dim::TheNether)
}
pub fn the_end() -> World {
    World(Dim::TheEnd)
}
/// Where new players appear.
pub fn spawn_location() -> Location {
    let p: Place = ask(Request::SpawnPoint);
    Location { world: World(p.world), pos: p.pos, yaw: p.yaw, pitch: p.pitch }
}
/// `overworld`, `the_nether` or `the_end`.
impl Display for World {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Nothing is a valid answer when an entity could not be made.
#[track_caller]
fn made(r: Request) -> Option<Entity> {
    match request::<EntityRef>(&r) {
        Ok(e) => Some(Entity(e)),
        Err(e) => {
            crate::rt::mistake(&e);
            None
        }
    }
}

impl World {
    /// `"overworld"`, `"the_nether"` or `"the_end"`.
    pub fn name(&self) -> &'static str {
        match self.0 {
            Dim::Overworld => "overworld",
            Dim::TheNether => "the_nether",
            Dim::TheEnd => "the_end",
        }
    }
    /// A location in this world.
    pub fn at(&self, pos: impl Into<Pos>) -> Location {
        Location { world: *self, pos: pos.into(), yaw: 0.0, pitch: 0.0 }
    }

    // ---- blocks ----

    #[track_caller]
    pub fn block(&self, pos: impl Into<BlockPos>) -> Block {
        let pos = pos.into();
        Block { world: *self, pos, state: ask(Request::GetBlock(self.0, pos)) }
    }
    /// Changes a block. Details go in brackets: `"oak_stairs[facing=west,half=top]"`.
    #[track_caller]
    pub fn set_block(&self, pos: impl Into<BlockPos>, block: impl AsRef<str>) {
        act(Request::SetBlock(self.0, pos.into(), block.as_ref().into()));
    }
    /// Fills a box between two corners and returns how many blocks changed. At most 500,000 blocks at once,
    /// and at most 400 chunks that aren't loaded yet.
    #[track_caller]
    pub fn fill(&self, a: impl Into<BlockPos>, b: impl Into<BlockPos>, block: impl AsRef<str>) -> u32 {
        ask(Request::Fill(self.0, a.into(), b.into(), block.as_ref().into(), None))
    }
    /// Replaces only blocks that match, for example `"stone"` or `"#leaves"`.
    #[track_caller]
    pub fn replace(&self, a: impl Into<BlockPos>, b: impl Into<BlockPos>, from: &str, to: impl AsRef<str>) -> u32 {
        ask(Request::Fill(self.0, a.into(), b.into(), to.as_ref().into(), Some(from.into())))
    }
    /// Breaks a block with sound and particles. `drops` chooses if it leaves items.
    #[track_caller]
    pub fn break_block(&self, pos: impl Into<BlockPos>, drops: bool) {
        act(Request::BreakBlock(self.0, pos.into(), drops));
    }
    /// The first free height above the ground.
    #[track_caller]
    pub fn surface(&self, x: i32, z: i32) -> i32 {
        ask(Request::Surface(self.0, x, z))
    }
    /// Such as `"plains"`.
    #[track_caller]
    pub fn biome(&self, pos: impl Into<BlockPos>) -> String {
        ask(Request::Biome(self.0, pos.into()))
    }
    /// Light from the sky and from blocks, 0 to 15 each. Night doesn't change the first one.
    #[track_caller]
    pub fn light(&self, pos: impl Into<BlockPos>) -> (u8, u8) {
        ask(Request::Light(self.0, pos.into()))
    }

    // ---- entities ----

    /// Spawns a mob or another entity. `None` if something stopped it.
    #[track_caller]
    pub fn spawn(&self, kind: &str, pos: impl Into<Pos>) -> Option<Entity> {
        made(Request::Spawn(self.0, pos.into(), kind.into()))
    }
    #[track_caller]
    pub fn drop_item(&self, pos: impl Into<Pos>, item: impl Into<Item>) -> Option<Entity> {
        made(Request::DropItem(self.0, pos.into(), item.into().0))
    }
    /// Floating text that always faces the player. Use `\n` for more lines, [`Entity::set_text`] to change it and
    /// [`Entity::remove`] to remove it. It isn't saved: make it again in [`on_start`](crate::Setup::on_start).
    #[track_caller]
    pub fn hologram(&self, pos: impl Into<Pos>, text: impl Display) -> Option<Entity> {
        made(Request::Hologram(self.0, pos.into(), text.to_string()))
    }
    /// Launches an `arrow`, `snowball`, `egg`, `ender_pearl`, `small_fireball`... For players see also [`Player::shoot`].
    #[track_caller]
    pub fn shoot(&self, kind: &str, from: impl Into<Pos>, velocity: impl Into<Pos>, damage: f32, owner: Option<Entity>) -> Option<Entity> {
        let (pos, velocity, owner) = (from.into(), velocity.into(), owner.map(|o| o.0));
        made(Request::Shoot { owner, kind: kind.into(), world: self.0, pos, velocity, damage })
    }
    /// All entities within `blocks`, players included, nearest first.
    #[track_caller]
    pub fn entities_near(&self, pos: impl Into<Pos>, blocks: f64) -> Vec<Entity> {
        ask::<Vec<_>>(Request::Nearby(self.0, pos.into(), blocks)).into_iter().map(Entity).collect()
    }
    /// Players within `blocks`, nearest first.
    #[track_caller]
    pub fn players_near(&self, pos: impl Into<Pos>, blocks: f64) -> Vec<Player> {
        self.entities_near(pos, blocks).iter().filter_map(|e| e.as_player()).collect()
    }
    pub fn players(&self) -> Vec<Player> {
        crate::players().into_iter().filter(|p| p.world() == *self).collect()
    }

    // ---- effects ----

    /// A real lightning bolt that hurts and burns.
    #[track_caller]
    pub fn lightning(&self, pos: impl Into<Pos>) {
        act(Request::Lightning(self.0, pos.into()));
    }
    /// Launches a firework rocket. Colours are numbers like `0xff0000` for red.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// player.world().firework(player, "star", &[0xffd700, 0xffffff]);
    /// # }
    /// ```
    #[track_caller]
    pub fn firework(&self, pos: impl Into<Pos>, shape: &str, colors: &[u32]) {
        act(Request::Firework { world: self.0, pos: pos.into(), colors: colors.into(), shape: shape.into(), flight: 1 });
    }
    /// Power 3 is a creeper, 4 is TNT.
    #[track_caller]
    pub fn explode(&self, pos: impl Into<Pos>, power: f32) {
        act(Request::Explode { world: self.0, pos: pos.into(), power, fire: false, source: None });
    }
    /// An explosion someone is responsible for, optionally with fire.
    #[track_caller]
    pub fn explode_by(&self, pos: impl Into<Pos>, power: f32, fire: bool, who: impl Into<Entity>) {
        act(Request::Explode { world: self.0, pos: pos.into(), power, fire, source: Some(who.into().0) });
    }
    /// Plays a sound that everyone nearby hears. Names are those of the `/playsound` command.
    #[track_caller]
    pub fn sound(&self, pos: impl Into<Pos>, sound: impl Into<Sound>) {
        let s = sound.into();
        act(Request::Sound { to: Audience::Near(self.0, pos.into()), name: s.name, volume: s.volume, pitch: s.pitch });
    }
    /// Shows particles to everyone nearby: a name, a name and a count, or [`particles`] for more control.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// player.world().particles(player.position().up(2.0), ("heart", 5));
    /// player.world().particles(player, particles("dust").color(0xff0000).count(30).spread(0.5));
    /// # }
    /// ```
    #[track_caller]
    pub fn particles(&self, pos: impl Into<Pos>, what: impl Into<Particles>) {
        let pos = pos.into();
        act(Request::Particle(Audience::Near(self.0, pos), self.0, pos, what.into().0));
    }
    /// Follows a line until it hits a block (or an entity, if you want).
    #[track_caller]
    pub fn raycast(&self, from: impl Into<Pos>, direction: impl Into<Pos>, distance: f64, entities: bool) -> Option<Hit> {
        raycast(*self, from.into(), direction.into(), distance, entities, None)
    }
}

pub(crate) fn raycast(w: World, from: Pos, direction: Pos, distance: f64, entities: bool, ignore: Option<Entity>) -> Option<Hit> {
    let r = Request::Raycast { world: w.0, from, direction, distance, entities, ignore: ignore.map(|e| e.0) };
    let h: HitData = ask::<Option<_>>(r)?;
    let block = h.block.map(|BlockRef { world, pos, state }| Block { world: World(world), pos, state });
    Some(Hit { pos: h.pos, block, face: h.face, entity: h.entity.map(Entity) })
}

/// What a line hit first, from [`World::raycast`] or [`Player::look`].
#[derive(Clone, Debug)]
pub struct Hit {
    /// The exact point.
    pub pos: Pos,
    pub block: Option<Block>,
    /// Side of the block: `up`, `down`, `north`, `south`, `west` or `east`.
    pub face: Option<String>,
    pub entity: Option<Entity>,
}

/// A block in a world, as it was when you asked for it.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// server.on_block_break(|e| {
///     if e.block == "diamond_ore" {
///         e.cancel();
///     }
///     if e.block == "#logs" {
///         e.player.message("&2Timber!");
///     }
/// });
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub(crate) world: World,
    pub pos: BlockPos,
    pub(crate) state: u16,
}
impl Block {
    pub fn world(&self) -> World {
        self.world
    }
    /// Such as `"oak_log"`.
    pub fn name(&self) -> &'static str {
        let s = names::state(self.state);
        s.split('[').next().unwrap_or(s)
    }
    /// With details, such as `"oak_log[axis=y]"`. Works with [`World::set_block`].
    pub fn full_name(&self) -> &'static str {
        names::state(self.state)
    }
    /// One detail, such as `property("facing")`.
    pub fn property(&self, name: &str) -> Option<&'static str> {
        let list = names::state(self.state).split_once('[')?.1.trim_end_matches(']');
        list.split(',').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
    }
    /// Compares with a name (`"stone"`), details (`"oak_log[axis=x]"`) or a group (`"#logs"`). `==` does the same.
    #[track_caller]
    pub fn is(&self, what: &str) -> bool {
        names::state_matches(self.state, what)
    }
    pub fn is_air(&self) -> bool {
        matches!(self.name(), "air" | "cave_air" | "void_air")
    }
    /// Changes the block in the world.
    #[track_caller]
    pub fn set(&self, block: impl AsRef<str>) {
        self.world.set_block(self.pos, block);
    }
    /// Breaks it with sound and particles.
    #[track_caller]
    pub fn break_block(&self, drops: bool) {
        self.world.break_block(self.pos, drops);
    }
    /// What it would drop with a tool, or [`Item::empty`] for the bare hand. Luck decides anew each time.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(b: Block) {
    /// let silk = item("diamond_pickaxe").enchant("silk_touch", 1);
    /// log!("{:?}", b.loot(silk));
    /// # }
    /// ```
    #[track_caller]
    pub fn loot(&self, tool: impl Into<crate::Item>) -> Vec<crate::Item> {
        ask::<Vec<_>>(Request::LootOf(self.world.0, self.pos, tool.into().0)).into_iter().map(crate::Item).collect()
    }
    /// The block some steps away.
    pub fn offset(&self, x: i32, y: i32, z: i32) -> Block {
        self.world.block(self.pos.offset(x, y, z))
    }
    pub fn up(&self) -> Block {
        self.offset(0, 1, 0)
    }
    pub fn down(&self) -> Block {
        self.offset(0, -1, 0)
    }
    /// The six touching blocks.
    pub fn neighbors(&self) -> [Block; 6] {
        self.pos.neighbors().map(|p| self.world.block(p))
    }
    /// What is inside, if it's a chest, barrel, furnace, hopper or another block that keeps items.
    #[track_caller]
    pub fn container(&self) -> Option<crate::Container> {
        let c = crate::Container(gourd_plugin_types::ContainerRef::Block(self.world.0, self.pos));
        c.exists().then_some(c)
    }
    /// The front of a sign, if it is one.
    #[track_caller]
    pub fn sign(&self) -> Option<crate::Sign> {
        crate::Sign { block: *self, front: true }.if_there()
    }
    /// The middle of the block.
    pub fn center(&self) -> Pos {
        self.pos.center()
    }
}
impl PartialEq<str> for Block {
    #[track_caller]
    fn eq(&self, o: &str) -> bool {
        self.is(o)
    }
}
impl PartialEq<&str> for Block {
    #[track_caller]
    fn eq(&self, o: &&str) -> bool {
        self.is(o)
    }
}

/// A sound with volume and pitch. A plain name works wherever a sound is wanted.
#[derive(Clone, Debug)]
pub struct Sound {
    pub(crate) name: String,
    pub(crate) volume: f32,
    pub(crate) pitch: f32,
}
pub fn sound(name: impl Into<String>) -> Sound {
    Sound { name: name.into(), volume: 1.0, pitch: 1.0 }
}
impl Sound {
    /// 1.0 is normal. Louder sounds are heard further away.
    pub fn volume(mut self, v: f32) -> Self {
        self.volume = v;
        self
    }
    /// 0.5 (low) to 2.0 (high).
    pub fn pitch(mut self, p: f32) -> Self {
        self.pitch = p;
        self
    }
}
impl From<&str> for Sound {
    fn from(s: &str) -> Self {
        sound(s)
    }
}
impl From<&String> for Sound {
    fn from(s: &String) -> Self {
        sound(s)
    }
}

/// Particles with details, see [`World::particles`].
#[derive(Clone, Debug)]
pub struct Particles(pub(crate) Particle);
/// Starts with one particle of this kind. Names are those of the `/particle` command.
pub fn particles(name: impl Into<String>) -> Particles {
    Particles(Particle { name: name.into(), count: 1, spread: Pos::default(), speed: 0.0, color: 0xffffff, size: 1.0, of: None })
}
impl Particles {
    pub fn count(mut self, n: i32) -> Self {
        self.0.count = n;
        self
    }
    /// How far they scatter, in blocks.
    pub fn spread(mut self, blocks: f64) -> Self {
        self.0.spread = Pos::new(blocks, blocks, blocks);
        self
    }
    pub fn speed(mut self, s: f32) -> Self {
        self.0.speed = s;
        self
    }
    /// For `dust`, `entity_effect`, `flash` and `tinted_leaves`: a number like `0xff8800`.
    pub fn color(mut self, rgb: u32) -> Self {
        self.0.color = rgb;
        self
    }
    /// For `dust`; 1.0 is normal.
    pub fn size(mut self, s: f32) -> Self {
        self.0.size = s;
        self
    }
    /// The block for `block`, `falling_dust`, `block_marker` and `dust_pillar`, or the item for `item`.
    pub fn of(mut self, name: impl Into<String>) -> Self {
        self.0.of = Some(name.into());
        self
    }
}
impl From<&str> for Particles {
    fn from(s: &str) -> Self {
        particles(s)
    }
}
impl From<(&str, i32)> for Particles {
    fn from((s, n): (&str, i32)) -> Self {
        particles(s).count(n).spread(0.3)
    }
}

impl Player {
    /// Shoots a projectile from the eyes in the direction they look. Speed 3 is a fully drawn bow.
    #[track_caller]
    pub fn shoot(&self, kind: &str, speed: f64) -> Option<Entity> {
        let dir = self.look_direction();
        self.world().shoot(kind, self.eye_position() + dir * 0.5, dir * speed, 2.0, Some(self.0))
    }
}
