//! The messages Gourd and its plugins exchange, encoded with postcard.
//!
//! The boundary is small on purpose. A plugin exports `gourd_abi`, `gourd_alloc` and `gourd_call`, and imports one
//! function, `gourd.request`, and `gourd.io` if it uses anything of [`Io`]. The server calls a plugin with a [`Call`], a
//! plugin asks the server with a [`Request`].
//! New features are new enum variants at the end; anything else that changes the encoding must raise [`ABI`].
//!
//! Plugin authors want the `gourd-plugin` crate instead.
mod io;
mod launcher;
pub use io::*;
pub use launcher::*;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

/// Version of everything in this crate. The server refuses plugins built for another one.
pub const ABI: u32 = 1;

pub fn encode<T: Serialize + ?Sized>(v: &T) -> Vec<u8> {
    postcard::to_stdvec(v).expect("plain data always encodes")
}
/// Same, but uses a buffer again instead of making one.
pub fn encode_into<T: Serialize>(v: &T, mut buffer: Vec<u8>) -> Vec<u8> {
    buffer.clear();
    postcard::to_extend(v, buffer).expect("plain data")
}
pub fn decode<T: DeserializeOwned>(b: &[u8]) -> Result<T, String> {
    postcard::from_bytes(b).map_err(|e| e.to_string())
}
/// Reads a value from the front and returns the rest.
pub fn decode_part<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Result<(T, &'a [u8]), String> {
    postcard::take_from_bytes(b).map_err(|e| e.to_string())
}

/// Points at a player or another entity. The uuid decides; the id makes finding it fast.
/// In JSON it is just the uuid, so it can be saved and used as a map key.
#[derive(Clone, Copy, Debug)]
pub struct EntityRef {
    pub id: i32,
    pub uuid: u128,
}
impl Serialize for EntityRef {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() { s.collect_str(&format_args!("{:032x}", self.uuid)) } else { (self.id, self.uuid).serialize(s) }
    }
}
impl<'de> Deserialize<'de> for EntityRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let s = String::deserialize(d)?;
            let uuid = u128::from_str_radix(&s.replace('-', ""), 16).map_err(|_| serde::de::Error::custom("expected a uuid"))?;
            Ok(Self { id: 0, uuid })
        } else {
            <(i32, u128)>::deserialize(d).map(|(id, uuid)| Self { id, uuid })
        }
    }
}
impl PartialEq for EntityRef {
    fn eq(&self, o: &Self) -> bool {
        self.uuid == o.uuid
    }
}
impl Eq for EntityRef {}
impl Hash for EntityRef {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.uuid.hash(h);
    }
}

/// An exact point (or a direction) in a world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pos {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}
/// Coordinates of a block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Pos {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    /// The block this point is in.
    pub fn block(self) -> BlockPos {
        BlockPos::new(self.x.floor() as i32, self.y.floor() as i32, self.z.floor() as i32)
    }
    pub fn distance(self, to: impl Into<Pos>) -> f64 {
        (self - to.into()).length()
    }
    /// Length, for a `Pos` used as a direction.
    pub fn length(self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    /// The same direction with length 1.
    pub fn normalize(self) -> Pos {
        let l = self.length();
        if l == 0.0 { self } else { self * (1.0 / l) }
    }
    pub fn offset(self, x: f64, y: f64, z: f64) -> Pos {
        Pos::new(self.x + x, self.y + y, self.z + z)
    }
    pub fn up(self, blocks: f64) -> Pos {
        self.offset(0.0, blocks, 0.0)
    }
}
impl std::ops::Add for Pos {
    type Output = Pos;
    fn add(self, o: Pos) -> Pos {
        Pos::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl std::ops::Sub for Pos {
    type Output = Pos;
    fn sub(self, o: Pos) -> Pos {
        Pos::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl std::ops::Mul<f64> for Pos {
    type Output = Pos;
    fn mul(self, k: f64) -> Pos {
        Pos::new(self.x * k, self.y * k, self.z * k)
    }
}
impl std::fmt::Display for Pos {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:.1} {:.1} {:.1}", self.x, self.y, self.z)
    }
}
impl From<(f64, f64, f64)> for Pos {
    fn from((x, y, z): (f64, f64, f64)) -> Self {
        Pos::new(x, y, z)
    }
}
impl From<[f64; 3]> for Pos {
    fn from([x, y, z]: [f64; 3]) -> Self {
        Pos::new(x, y, z)
    }
}
/// The bottom middle of the block, where something would stand.
impl From<BlockPos> for Pos {
    fn from(p: BlockPos) -> Self {
        Pos::new(p.x as f64 + 0.5, p.y as f64, p.z as f64 + 0.5)
    }
}
impl From<(i32, i32, i32)> for Pos {
    fn from(p: (i32, i32, i32)) -> Self {
        BlockPos::from(p).into()
    }
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
    /// The middle of the block.
    pub fn center(self) -> Pos {
        Pos::from(self).up(0.5)
    }
    pub const fn offset(self, x: i32, y: i32, z: i32) -> Self {
        Self::new(self.x + x, self.y + y, self.z + z)
    }
    pub const fn up(self) -> Self {
        self.offset(0, 1, 0)
    }
    pub const fn down(self) -> Self {
        self.offset(0, -1, 0)
    }
    /// The blocks touching the six faces: down, up, north, south, west, east.
    pub fn neighbors(self) -> [BlockPos; 6] {
        [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)].map(|(x, y, z)| self.offset(x, y, z))
    }
    /// Is this block in the box between two corners (both included, in any order)?
    pub fn is_between(self, a: impl Into<BlockPos>, b: impl Into<BlockPos>) -> bool {
        let (a, b) = (a.into(), b.into());
        let within = |v: i32, a: i32, b: i32| (a.min(b)..=a.max(b)).contains(&v);
        within(self.x, a.x, b.x) && within(self.y, a.y, b.y) && within(self.z, a.z, b.z)
    }
}
impl std::fmt::Display for BlockPos {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} {} {}", self.x, self.y, self.z)
    }
}
impl From<(i32, i32, i32)> for BlockPos {
    fn from((x, y, z): (i32, i32, i32)) -> Self {
        BlockPos::new(x, y, z)
    }
}
impl From<BlockPos> for (i32, i32, i32) {
    fn from(p: BlockPos) -> Self {
        (p.x, p.y, p.z)
    }
}
impl From<Pos> for BlockPos {
    fn from(p: Pos) -> Self {
        p.block()
    }
}

/// A dimension.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dim {
    #[default]
    Overworld,
    TheNether,
    TheEnd,
}

/// A point in a dimension with a look direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub world: Dim,
    pub pos: Pos,
    pub yaw: f32,
    pub pitch: f32,
}

/// A block as it was when the message was made.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockRef {
    pub world: Dim,
    pub pos: BlockPos,
    pub state: u16,
}

/// An item stack. Text uses `&` colour codes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemData {
    /// Item name without `minecraft:`; empty (or `count` 0) for no item.
    pub id: String,
    pub count: i32,
    pub name: Option<String>,
    pub lore: Vec<String>,
    pub enchantments: Vec<(String, i32)>,
    pub glow: Option<bool>,
    pub unbreakable: bool,
    pub damage: i32,
    /// Free text of plugins to recognise their items. Players can't see or change it.
    pub tag: Option<String>,
    /// Everything else the item carries, untouched.
    pub other: Vec<(u16, Vec<u8>)>,
    pub removed: Vec<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GameMode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

/// Where in an inventory something is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Slot {
    /// The hotbar slot the player has selected.
    Hand,
    OffHand,
    Helmet,
    Chestplate,
    Leggings,
    Boots,
    /// 0 to 8, left to right.
    Hotbar(u8),
    /// 0 to 26, the big part of the inventory from top left.
    Main(u8),
}

/// What an entity looks like right now.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EntityInfo {
    pub kind: String,
    /// Player name or custom name.
    pub name: Option<String>,
    pub place: Place,
    pub eye: Pos,
    pub velocity: Pos,
    pub on_ground: bool,
    pub is_player: bool,
    pub is_mob: bool,
    /// 0 for things without health.
    pub health: f32,
    pub max_health: f32,
    /// Ticks it has been in the world.
    pub age: u32,
    /// The item, for dropped items.
    pub item: Option<ItemData>,
    pub vehicle: Option<EntityRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub gamemode: GameMode,
    pub food: i32,
    pub saturation: f32,
    pub xp_level: i32,
    pub xp_progress: f32,
    pub ping: i32,
    pub op_level: i32,
    pub sneaking: bool,
    pub sprinting: bool,
    pub flying: bool,
    pub can_fly: bool,
    pub fly_speed: f32,
    pub walk_speed: f32,
    pub hotbar_slot: u8,
    pub dead: bool,
    pub language: String,
    pub address: String,
}
impl Default for PlayerInfo {
    fn default() -> Self {
        Self {
            gamemode: GameMode::Survival,
            food: 0,
            saturation: 0.0,
            xp_level: 0,
            xp_progress: 0.0,
            ping: 0,
            op_level: 0,
            sneaking: false,
            sprinting: false,
            flying: false,
            can_fly: false,
            fly_speed: 1.0,
            walk_speed: 1.0,
            hotbar_slot: 0,
            dead: true,
            language: "en_us".into(),
            address: String::new(),
        }
    }
}

/// Changes to any entity.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum EntityChange {
    Teleport(Place),
    /// Without changing where it looks.
    Move(Dim, Pos),
    Velocity(Pos),
    Health(f32),
    Heal(f32),
    Damage {
        amount: f32,
        attacker: Option<EntityRef>,
        kind: String,
    },
    Effect {
        name: String,
        level: i32,
        ticks: i32,
    },
    ClearEffect(Option<String>),
    Name(Option<String>),
    Glowing(bool),
    Invisible(bool),
    Gravity(bool),
    Silent(bool),
    Equip(Slot, ItemData),
    Ride(Option<EntityRef>),
    /// Text of a hologram.
    Text(String),
    Remove,
    /// Burns for this many ticks; 0 puts it out.
    Fire(i32),
    /// Without changes by items and effects.
    MaxHealth(f32),
    /// Only for kinds that have young ones.
    Baby(bool),
    /// Tames an animal for the player with this id, or sets it free.
    Owner(Option<u128>),
    /// Whom a mob attacks.
    Target(Option<EntityRef>),
}
/// What [`Request::EntityState`] tells, as bits.
pub mod state {
    pub const BURNING: u32 = 1;
    pub const GLOWING: u32 = 1 << 1;
    pub const INVISIBLE: u32 = 1 << 2;
    pub const SILENT: u32 = 1 << 3;
    pub const NO_GRAVITY: u32 = 1 << 4;
    pub const BABY: u32 = 1 << 5;
    pub const TAME: u32 = 1 << 6;
    pub const SITTING: u32 = 1 << 7;
    pub const SLEEPING: u32 = 1 << 8;
    pub const GLIDING: u32 = 1 << 9;
    pub const SWIMMING: u32 = 1 << 10;
}

/// Changes only players have.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum PlayerChange {
    Gamemode(GameMode),
    Food(i32),
    Saturation(f32),
    XpLevel(i32),
    XpProgress(f32),
    AddXp(i32),
    AllowFlight(bool),
    Flying(bool),
    /// 1 is normal.
    FlySpeed(f32),
    WalkSpeed(f32),
    HotbarSlot(u8),
    Kick(String),
    Respawn,
    Permission(String, bool),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum UiChange {
    Message(String),
    ActionBar(String),
    Title { title: String, subtitle: String, fade_in: u32, stay: u32, fade_out: u32 },
    ClearTitle,
    Sidebar { title: String, lines: Vec<String> },
    ClearSidebar,
    TabHeader { header: String, footer: String },
    TabName(Option<String>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BarChange {
    /// Creates the bar, hidden from everyone.
    Create {
        title: String,
    },
    Title(String),
    Progress(f32),
    Color(String),
    /// 0 (smooth), 6, 10, 12 or 20 segments.
    Segments(u8),
    Show(EntityRef),
    Hide(EntityRef),
    /// Also shows it to everyone who joins later.
    ShowAll,
    HideAll,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ArgKind {
    Word,
    /// The rest of the line.
    Text,
    Int,
    Number,
    Bool,
    Player,
    Block,
    Item,
    Choice(Vec<String>),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArgSpec {
    pub name: String,
    pub kind: ArgKind,
    pub optional: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    /// 0 for everyone, 1 to 4 for operators.
    pub level: i32,
    pub permission: Option<String>,
    pub args: Vec<ArgSpec>,
}

/// Kinds of names the server knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NameKind {
    Item,
    Block,
    Entity,
    Sound,
    Particle,
    Effect,
    Enchantment,
    Biome,
    DamageType,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Audience {
    Player(EntityRef),
    /// Everyone close enough.
    Near(Dim, Pos),
    /// Everyone on the server, each at their own place.
    Everyone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Particle {
    pub name: String,
    pub count: i32,
    pub spread: Pos,
    pub speed: f32,
    /// 0xRRGGBB, for particles that have a colour.
    pub color: u32,
    pub size: f32,
    /// Block or item name, for particles that show one.
    pub of: Option<String>,
}

/// What a ray met first.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HitData {
    pub pos: Pos,
    pub block: Option<BlockRef>,
    /// Name of the face of the block that was hit.
    pub face: Option<String>,
    pub entity: Option<EntityRef>,
}

/// What a plugin asks the server. The answer is `Result<T, String>`; `T` is noted where it isn't `()`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    /// 0 error, 1 warning, 2 info, 3 debug, 4 the reason of a panic that is about to end the plugin
    Log(u8, String),
    /// Receive events with this number in [`EventKind`].
    Subscribe(u8),
    /// The id comes back in [`Call::Command`].
    RegisterCommand(u32, CommandSpec),
    RegisterService(String),
    /// Calls [`Call::Timer`] after `delay` ticks, then every `period` ticks unless that is 0.
    Timer {
        id: u32,
        delay: u32,
        period: u32,
    },
    CancelTimer(u32),

    // names
    /// Ok if the name exists, else an error with a suggestion.
    CheckName(NameKind, String),
    /// `Vec<String>`
    Names(NameKind),
    /// `String`, such as `oak_log[axis=y]`
    StateName(u16),
    /// `u16`
    ParseState(String),
    /// `bool`: does a state match a name, `name[property=value]` or `#tag`?
    StateMatches(u16, String),
    /// `bool`: the same for items.
    ItemMatches(String, String),

    // server
    Broadcast(String),
    /// `Vec<EntityRef>`
    Players,
    /// `Option<EntityRef>`
    FindPlayer(String),
    /// `Option<String>`, also for players who left.
    PlayerName(u128),
    /// As the console, or as a player.
    RunCommand(Option<EntityRef>, String),
    /// `u64`, ticks since the first day began.
    Time,
    SetTime(u64),
    /// clear, rain or thunder
    SetWeather(String),
    /// `u64`, ticks since the server started.
    Tick,
    /// `u64`, milliseconds since 1970.
    Now,
    /// `Place`
    SpawnPoint,

    // entities and players
    /// `EntityInfo`
    Entity(EntityRef),
    /// `PlayerInfo`
    Player(EntityRef),
    /// `bool`
    Exists(EntityRef),
    ChangeEntity(EntityRef, EntityChange),
    ChangePlayer(EntityRef, PlayerChange),
    Ui(EntityRef, UiChange),
    /// `bool`
    HasPermission(EntityRef, String),

    // inventories
    /// `Vec<(Slot, ItemData)>` without empty slots
    Inventory(EntityRef),
    /// `ItemData`
    GetSlot(EntityRef, Slot),
    SetSlot(EntityRef, Slot, ItemData),
    Give(EntityRef, ItemData),
    ClearInventory(EntityRef),

    // shared screen things
    Bar(u32, BarChange),
    /// The id comes back in [`Call::MenuClick`].
    OpenMenu {
        player: EntityRef,
        id: u32,
        title: String,
        rows: u8,
        items: Vec<ItemData>,
    },
    SetMenuSlot(EntityRef, i32, ItemData),
    CloseMenu(EntityRef),

    // world
    /// `u16`
    GetBlock(Dim, BlockPos),
    SetBlock(Dim, BlockPos, String),
    /// With particles, sound and, if true, drops.
    BreakBlock(Dim, BlockPos, bool),
    /// `u32`, how many blocks changed. The last one limits it to blocks that match.
    Fill(Dim, BlockPos, BlockPos, String, Option<String>),
    /// `EntityRef`
    Spawn(Dim, Pos, String),
    /// `EntityRef`
    DropItem(Dim, Pos, ItemData),
    /// `EntityRef`
    Hologram(Dim, Pos, String),
    /// `EntityRef`
    Shoot {
        owner: Option<EntityRef>,
        kind: String,
        world: Dim,
        pos: Pos,
        velocity: Pos,
        damage: f32,
    },
    Lightning(Dim, Pos),
    /// Colours as 0xRRGGBB; shape: ball, large_ball, star, creeper or burst.
    Firework {
        world: Dim,
        pos: Pos,
        colors: Vec<u32>,
        shape: String,
        flight: u8,
    },
    Explode {
        world: Dim,
        pos: Pos,
        power: f32,
        fire: bool,
        source: Option<EntityRef>,
    },
    Particle(Audience, Dim, Pos, Particle),
    Sound {
        to: Audience,
        name: String,
        volume: f32,
        pitch: f32,
    },
    /// `Vec<EntityRef>`, nearest first
    Nearby(Dim, Pos, f64),
    /// `Option<HitData>`
    Raycast {
        world: Dim,
        from: Pos,
        direction: Pos,
        distance: f64,
        entities: bool,
        ignore: Option<EntityRef>,
    },
    /// `String`
    Biome(Dim, BlockPos),
    /// `i32`, the first free y above the ground
    Surface(Dim, i32, i32),
    /// `(u8, u8)`, light from the sky and from blocks
    Light(Dim, BlockPos),

    // saved data, values are JSON
    /// `Option<String>`
    Load(Option<u128>, String),
    Save(Option<u128>, String, Option<String>),
    /// `Vec<(u128, String, String)>`: uuid, name and value of every player who has this key
    LoadAll(String),
    /// Defaults as a JSON object and a comment per key. `String`: the settings to use, as JSON.
    Config(String, Vec<(String, String)>),

    // other plugins
    Emit(String, String),
    /// `String`
    CallService(String, String),

    // while the plugin runs
    /// Stop receiving events with this number.
    Unsubscribe(u8),
    UnregisterCommand(String),
    /// Another name for a command of this plugin.
    CommandAlias {
        name: String,
        alias: String,
    },
    /// `Vec<bool>`: which of these the owner allows. The log tells them how to allow the others.
    Permits(Vec<Permit>),

    // clients
    /// Receive what clients send on a channel, and tell them about it.
    OpenChannel(String),
    CloseChannel(String),
    SendPayload(EntityRef, String, #[serde(with = "serde_bytes")] Vec<u8>),
    /// `Vec<String>`: channels the client told us about.
    PlayerChannels(EntityRef),
    /// `String`: what the client calls itself, such as `vanilla` or `fabric`.
    PlayerBrand(EntityRef),
    /// Receive [`Call::Connecting`].
    WatchConnecting,
    Connecting(u64, ConnectingChange),

    /// Clients with these protocol versions talk through this plugin. `entry` and `f` are functions of the plugin.
    Translate {
        protocols: Vec<i32>,
        entry: u32,
        f: u32,
    },
    /// `Option<EntityRef>`: through whose eyes a spectator looks.
    Spectating(EntityRef),

    /// `String`: clear, rain or thunder.
    Weather,
    // while a damage or death event is handled
    /// `String`: name of the damage type, empty at other times.
    HarmCause,
    /// `Option<String>`
    DeathMessage,
    SetDeathMessage(Option<String>),
    SetDeathDrops(DeathDrops),
    /// `Vec<(String, i32, i32)>`: potion effects with their levels (0 is the first) and the ticks left (-1 is for ever).
    Effects(EntityRef),
    /// `bool`: `online_mode` in `gourd.toml`.
    OnlineMode,

    // containers and signs
    /// `Option<Vec<ItemData>>`: every slot, both halves of a double chest together. `None` if there is no container.
    Container(ContainerRef),
    SetContainerSlot(ContainerRef, u32, ItemData),
    /// `ItemData`: what didn't fit.
    AddToContainer(ContainerRef, ItemData),
    /// `Option<ContainerRef>`: what the player has open.
    OpenedContainer(EntityRef),
    /// Opens it for a player, from any distance.
    ShowContainer(EntityRef, ContainerRef),
    /// `Option<SignData>`: the front (true) or back of a sign.
    Sign(Dim, BlockPos, bool),
    SetSign(Dim, BlockPos, bool, SignData),
    /// Lets a player write on a sign.
    EditSign(EntityRef, BlockPos, bool),

    // who sees whom
    /// Hides a player from one other, or from everyone, also those who join later.
    HidePlayer {
        player: EntityRef,
        from: Option<EntityRef>,
        hide: bool,
    },
    /// `bool`: does the first see the second?
    CanSee(EntityRef, EntityRef),

    /// Ask this plugin for completions of the command with this id and name, with [`Call::Suggest`].
    WatchSuggestions(u32, String),

    // while a block break event is handled
    /// `Vec<ItemData>`
    BlockDrops,
    SetBlockDrops(Vec<ItemData>),
    /// `i32`
    BlockXp,
    SetBlockXp(i32),
    /// `bool`: was this player here before this visit?
    PlayedBefore(EntityRef),

    // while a death event is handled
    /// `Vec<ItemData>`
    DeathItems,
    SetDeathItems(Vec<ItemData>),

    /// `Vec<ItemData>`: what a block would drop, with a tool or an empty hand.
    LootOf(Dim, BlockPos, ItemData),
    /// `(i32, i32)`: how many fit in a slot, and how much use it lasts; 0 if it never wears out.
    ItemLimits(ItemData),
    /// `u32`: bits of [`state`]; 0 if it is gone.
    EntityState(EntityRef),
    /// `Option<u128>`: the id of the player an animal belongs to.
    OwnerOf(EntityRef),
    /// `Option<EntityRef>`: whom a mob attacks.
    TargetOf(EntityRef),
    /// [`Performance`]
    Performance,
    /// Adds a tab to the launcher, with its number and title.
    LauncherTab(u32, String),
}

/// How well the server keeps up, and what it needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Performance {
    /// Ticks per second in the last 10 seconds; 20 is good.
    pub tps: f64,
    /// Milliseconds of work in a tick, on average. Above 50 the server can't keep up.
    pub mspt: f64,
    /// Bytes of memory (RAM) that the server uses, with all plugins.
    pub memory: u64,
    /// Bytes of memory of the computer that are free.
    pub free_memory: u64,
    /// Bytes of memory that the computer has.
    pub total_memory: u64,
}

/// Something in the world that holds items.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContainerRef {
    Block(Dim, BlockPos),
    /// The ender chest of a player.
    Ender(EntityRef),
    /// A minecart, boat or animal with a chest.
    Entity(EntityRef),
}
/// One side of a sign. Text uses `&` colour codes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SignData {
    pub lines: Vec<String>,
    /// Name of the dye.
    pub color: String,
    pub glowing: bool,
    /// Nobody can write on it. Counts for both sides.
    pub waxed: bool,
}

/// What happens to the items of someone who dies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeathDrops {
    #[default]
    Drop,
    /// Players keep items and experience.
    Keep,
    /// Everything is gone.
    Nothing,
}

/// What can be done with someone who is joining, before they are a player.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ConnectingChange {
    Payload(String, #[serde(with = "serde_bytes")] Vec<u8>),
    /// Don't let them in before this plugin says `Release`.
    Hold,
    Release,
    Kick(String),
}

/// What the server tells a plugin. The answer of each is noted; an empty answer means nothing to say.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Call {
    /// Answer: [`PluginInfo`]
    Info,
    /// Run `main`. The number seeds random numbers.
    Init(u64),
    /// All plugins are loaded and the world is there.
    Start,
    /// Followed by the event struct with this number. Answer: the struct, if it was changed.
    Event(u8),
    /// Answer: `Result<(), String>`
    Command {
        id: u32,
        player: Option<EntityRef>,
        args: Vec<String>,
    },
    /// The id of the timer, and whether it will run again.
    Timer(u32, bool),
    MenuClick {
        player: EntityRef,
        id: u32,
        slot: i32,
        button: i32,
    },
    MenuClosed {
        player: EntityRef,
        id: u32,
    },
    Message {
        from: String,
        name: String,
        json: String,
    },
    /// Answer: `Result<String, String>`
    Service {
        name: String,
        json: String,
    },
    /// The plugin is about to be unloaded.
    Stop,
    /// Followed by one or more [`Wake`]s.
    Wake,
    /// Run a worker or translator instead of `main`. Followed by the input of the worker.
    InitWorker {
        id: u32,
        seed: u64,
        entry: u32,
        f: u32,
        translator: bool,
    },
    /// Followed by the bytes a client sent.
    Payload {
        player: EntityRef,
        channel: String,
    },
    /// Someone is joining and still in the configuration phase.
    Connecting(ConnectingInfo),
    /// Followed by the bytes.
    ConnectingPayload {
        id: u64,
        channel: String,
    },
    /// Someone presses Tab. The last word is not finished and may be empty.
    /// Answer: `Option<Vec<String>>` for that word, `None` if the server knows better.
    Suggest {
        id: u32,
        player: Option<EntityRef>,
        words: Vec<String>,
    },
    /// The launcher shows a tab. Answer: [`TabView`]
    LauncherTab(u32, TabInput),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectingInfo {
    pub id: u64,
    pub name: String,
    pub uuid: u128,
    pub address: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    /// Plugins with a higher number see events first.
    pub priority: i32,
}

/// All events, once: name, handler name, struct, and fields. `mut` fields can be changed by plugins; events marked
/// `cancel` have a `cancelled` field. The server and the plugin API each expand this with their own meaning of
/// `Player`, `Entity`, `Block`, `Item` and `Location`, so the encoding always agrees.
#[macro_export]
macro_rules! for_each_event {
    ($m:ident) => {
        $m! {
            /// A player joined and can see the world.
            /// `message` is what everyone sees in chat; `None` hides it.
            Join on_join JoinEvent [] { player: Player } { message: Option<String> }
            /// A player left. They still count as online until the handler returns.
            Quit on_quit QuitEvent [] { player: Player } { message: Option<String> }
            /// A player wrote in chat.
            /// Set `format` to change the look, for example `"&7{player}: &f{message}"`.
            Chat on_chat ChatEvent [cancel] { player: Player } { message: String, format: Option<String> }
            /// A player ran a command; `command` has no slash. Change it to run something else.
            Command on_command CommandEvent [cancel] { player: Player } { command: String }
            /// A player moved. This happens very often, so return early if you don't care.
            Move on_move MoveEvent [cancel] { player: Player, from: Pos, to: Pos } {}
            /// A player is about to break a block.
            BlockBreak on_block_break BlockBreakEvent [cancel] { player: Player, block: Block } {}
            /// A player is about to place a block; `block` is the new one.
            BlockPlace on_block_place BlockPlaceEvent [cancel] { player: Player, block: Block } {}
            /// A player right-clicked a block. Cancelling stops doors, chests and placing.
            ClickBlock on_click_block ClickBlockEvent [cancel] { player: Player, block: Block, item: Item } {}
            /// A player started hitting a block (left click).
            HitBlock on_hit_block HitBlockEvent [cancel] { player: Player, block: Block, item: Item } {}
            /// A player right-clicked with an item, not pointing at a block.
            UseItem on_use_item UseItemEvent [cancel] { player: Player, item: Item } {}
            /// A player swung their arm: any left click.
            Swing on_swing SwingEvent [] { player: Player, item: Item } {}
            /// A player right-clicked an entity or another player.
            ClickEntity on_click_entity ClickEntityEvent [cancel] { player: Player, entity: Entity, item: Item } {}
            /// Something alive is about to lose health. `amount` is in half hearts.
            Damage on_damage DamageEvent [cancel] { target: Entity, attacker: Option<Entity> } { amount: f32 }
            /// Something alive died.
            Death on_death DeathEvent [] { entity: Entity, killer: Option<Entity> } {}
            /// A player pressed the respawn button. Set `location` to choose where they appear.
            Respawn on_respawn RespawnEvent [] { player: Player } { location: Option<Location> }
            /// A player is about to drop an item.
            DropItem on_drop_item DropItemEvent [cancel] { player: Player, item: Item } {}
            /// A player is about to pick up an item.
            PickupItem on_pickup_item PickupItemEvent [cancel] { player: Player, item: Item } {}
            /// A player clicked in an inventory or container. Clicks in your own menus go to the menu instead.
            /// `slot` is the raw slot number of the window.
            InventoryClick on_inventory_click InventoryClickEvent [cancel] { player: Player, slot: i32, button: i32, item: Item } {}
            /// A mob appeared.
            MobSpawn on_mob_spawn MobSpawnEvent [cancel] { entity: Entity } {}
            /// A player started or stopped sneaking.
            Sneak on_sneak SneakEvent [] { player: Player, sneaking: bool } {}
            /// A player double-tapped jump to start or stop flying. Allow flying first; cancel it to make a double jump.
            ToggleFlight on_toggle_flight ToggleFlightEvent [cancel] { player: Player, flying: bool } {}
            /// A player changed the selected hotbar slot (0 to 8).
            HotbarChange on_hotbar_change HotbarChangeEvent [] { player: Player, slot: u8, item: Item } {}
            /// Something is about to explode and damage the world.
            Explode on_explode ExplodeEvent [cancel] { location: Location, source: Option<Entity> } { power: f32 }
            /// An arrow, snowball or other projectile hit a block or an entity.
            ProjectileHit on_projectile_hit ProjectileHitEvent [] { projectile: Entity, shooter: Option<Entity>, location: Location, target: Option<Entity> } {}
            /// 20 times per second. Prefer timers for things that don't need every tick.
            Tick on_tick TickEvent [] { tick: u64 } {}
            /// A player is about to finish eating or drinking something.
            Consume on_consume ConsumeEvent [cancel] { player: Player, item: Item } {}
            /// The boat or animal a player steers moved, or the minecart they sit in. Cancelling stops it.
            /// Happens very often, like `on_move`.
            RideMove on_ride_move RideMoveEvent [cancel] { player: Player, vehicle: Entity, from: Pos, to: Pos } {}
            /// Someone is about to get into a boat or minecart, or onto an animal.
            Mount on_mount MountEvent [cancel] { entity: Entity, vehicle: Entity } {}
            /// Someone gets off again. Cancelling works only if they wanted to, not if the vehicle is gone.
            Dismount on_dismount DismountEvent [cancel] { entity: Entity, vehicle: Entity } {}
            /// A player is about to swap the items in their hands (F key). The items are the ones before that.
            SwapHands on_swap_hands SwapHandsEvent [cancel] { player: Player, hand: Item, off_hand: Item } {}
            /// A player finished writing on a sign. Change `lines` to write something else; colour codes work in there.
            SignEdit on_sign_edit SignEditEvent [cancel] { player: Player, block: Block, front: bool } { lines: Vec<String> }
            /// A player in creative mode puts an item into a slot of their inventory. `slot` is the raw slot number.
            CreativeClick on_creative_click CreativeClickEvent [cancel] { player: Player, slot: i32, item: Item } {}
            /// A player is about to be moved by a command, portal, ender pearl or plugin. `to` can be changed.
            Teleport on_teleport TeleportEvent [cancel] { player: Player, from: Location } { to: Location }
            /// A player arrived in another world. `from` is where they left.
            ChangeWorld on_change_world ChangeWorldEvent [] { player: Player, from: Location } {}
            /// A player is about to open a chest, furnace or anything else with a window. `entity` is the minecart, boat or
            /// animal it belongs to; `block` is only the place then.
            OpenContainer on_open_container OpenContainerEvent [cancel] { player: Player, block: Block, entity: Option<Entity> } {}
            /// A player closed such a window.
            CloseContainer on_close_container CloseContainerEvent [] { player: Player, block: Block, entity: Option<Entity> } {}
            /// A player made something and took it: crafted, smelted, cut or forged.
            Craft on_craft CraftEvent [] { player: Player, item: Item } {}
            /// A player enchanted something at a table. `item` has the enchantments already.
            Enchant on_enchant EnchantEvent [] { player: Player, item: Item, levels: i32 } {}
            /// A player jumped.
            Jump on_jump JumpEvent [] { player: Player } {}
            /// A player started or stopped sprinting.
            Sprint on_sprint SprintEvent [] { player: Player, sprinting: bool } {}
            /// The game mode of a player is about to change.
            GamemodeChange on_gamemode_change GamemodeChangeEvent [cancel] { player: Player, gamemode: GameMode } {}
            /// A player reached another experience level.
            LevelChange on_level_change LevelChangeEvent [] { player: Player, from: i32, to: i32 } {}
            /// A player is about to get experience points.
            GainXp on_gain_xp GainXpEvent [cancel] { player: Player } { amount: i32 }
            /// The hunger bar of a player is about to change to `food` (0 to 20) by eating or getting hungry.
            FoodChange on_food_change FoodChangeEvent [cancel] { player: Player, before: i32 } { food: i32 }
            /// Something alive is about to get health back. `amount` is in half hearts.
            Heal on_heal HealEvent [cancel] { entity: Entity } { amount: f32 }
            /// The weather is about to change to `"clear"`, `"rain"` or `"thunder"`.
            WeatherChange on_weather_change WeatherChangeEvent [cancel] { weather: String } {}
            /// Lightning is about to strike.
            LightningStrike on_lightning LightningStrikeEvent [cancel] { location: Location } {}
            /// A player is about to lie down in a bed.
            EnterBed on_enter_bed EnterBedEvent [cancel] { player: Player, block: Block } {}
            /// A player got up.
            LeaveBed on_leave_bed LeaveBedEvent [] { player: Player } {}
            /// An arrow, snowball or other projectile was shot. Cancelling makes it vanish.
            Shoot on_shoot ShootEvent [cancel] { projectile: Entity, shooter: Option<Entity> } {}
            /// A mob is about to attack someone.
            Target on_target TargetEvent [cancel] { mob: Entity, target: Entity } {}
            /// A player caught something with a fishing rod.
            Fish on_fish FishEvent [cancel] { player: Player, item: Item } {}
            /// A player is about to tame an animal.
            Tame on_tame TameEvent [cancel] { player: Player, entity: Entity } {}
            /// A player is about to fill (`fill`) or empty a bucket at a block.
            Bucket on_bucket BucketEvent [cancel] { player: Player, block: Block, item: Item, fill: bool } {}
            /// Fire is about to destroy a block.
            BlockBurn on_block_burn BlockBurnEvent [cancel] { block: Block } {}
            /// Fire is about to appear at a place, because it spreads or somebody lights it.
            Ignite on_ignite IgniteEvent [cancel] { block: Block, player: Option<Player> } {}
            /// A plant is about to grow; `block` is what it becomes.
            Grow on_grow GrowEvent [cancel] { block: Block } {}
            /// Leaves without a tree are about to vanish.
            LeavesDecay on_leaves_decay LeavesDecayEvent [cancel] { block: Block } {}
            /// Somebody is about to press a pressure plate or trample farmland.
            StepOn on_step_on StepOnEvent [cancel] { entity: Entity, block: Block } {}
            /// An item appeared on the ground: thrown, dropped by a block or a mob. Cancelling makes it vanish.
            ItemSpawn on_item_spawn ItemSpawnEvent [cancel] { entity: Entity, item: Item } {}
            /// Something a player used is worn out and broke.
            ToolBreak on_tool_break ToolBreakEvent [] { player: Player, item: Item } {}
            /// A player earned an advancement, such as `"story/mine_stone"`.
            Advancement on_advancement AdvancementEvent [] { player: Player, advancement: String } {}
        }
    };
}

macro_rules! kinds {
    ($($(#[$d:meta])* $name:ident $on:ident $st:ident [$($c:ident)?] { $($f:ident: $t:ty),* } { $($mf:ident: $mt:ty),* })*) => {
        /// Numbers of the events of [`for_each_event`].
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum EventKind { $($name),* }
        impl EventKind {
            pub const ALL: &'static [EventKind] = &[$(EventKind::$name),*];
        }
    };
}
for_each_event!(kinds);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions() {
        assert_eq!(Pos::new(-0.5, 64.0, 1.9).block(), BlockPos::new(-1, 64, 1));
        assert_eq!(Pos::from(BlockPos::new(-1, 64, 1)).block(), BlockPos::new(-1, 64, 1));
        assert!(BlockPos::new(0, 5, 0).is_between((3, 9, 3), (-3, 0, -3)));
        assert!(!BlockPos::new(4, 5, 0).is_between((3, 9, 3), (-3, 0, -3)));
        assert_eq!(Pos::new(3.0, 0.0, 4.0).length(), 5.0);
    }
    #[test]
    fn split_decoding() {
        let mut b = encode(&Call::Event(3));
        b.extend(encode(&"x".to_string()));
        let (c, rest) = decode_part::<Call>(&b).unwrap();
        assert!(matches!(c, Call::Event(3)));
        assert_eq!(decode::<String>(rest).unwrap(), "x");
    }
}
