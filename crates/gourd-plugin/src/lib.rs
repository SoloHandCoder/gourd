//! Plugins for the [Gourd](https://github.com/SoloHandCoder/gourd) Minecraft server.
//!
//! A plugin is one function that says what to do when something happens:
//! ```no_run
//! # mod plugin {
//! use gourd_plugin::*;
//!
//! #[plugin(name = "Hello", version = "1.0")]
//! fn main(server: &mut Setup) {
//!     server.command("hello", |ctx| {
//!         ctx.player()?.message("&aHello!");
//!         Ok(())
//!     });
//!     server.on_join(|e| e.player.title("&6Welcome", e.player.name()));
//!     server.on_block_break(|e| {
//!         if e.block == "diamond_ore" {
//!             e.cancel();
//!         }
//!     });
//!     every(minutes(1), || broadcast("&eRemember to drink water"));
//! }
//! # }
//! # fn main() {}
//! ```
//! Create a project with `gourd new-plugin hello`, build it with `gourd build-plugin hello`. The guide in `docs/PLUGINS.md`
//! starts from zero and has recipes for common things.
//!
//! # Where to look
//! - [`Setup`]: events, commands, start and stop
//! - [`Player`], [`Entity`], [`World`], [`Block`], [`Item`]: the things in the game
//! - [`Block::container`], [`Player::ender_chest`], [`Block::sign`]: what is in chests and on signs
//! - [`Player::hide`], [`Player::show_to`]: who sees whom
//! - [`menu`], [`boss_bar`], [`text()`], [`Player::sidebar`], [`Player::title`], [`World::hologram`]: things to show
//! - [`Setup::launcher_tab`]: a tab of your own in the launcher
//! - [`every`], [`after`], [`countdown`]: time
//! - [`shared`], [`per_player`]: remember things while the plugin runs
//! - [`save`], [`load`], [`Player::save`], [`config!`]: remember things for good
//! - [`random`], [`chance`], [`pick`]: luck
//! - [`read_file`], [`write_file`], [`list_files`]: files in the plugin's own folder
//! - [`listen`], [`new_command`]: events and commands that come and go while the plugin runs
//!
//! For big plugins:
//! - [`start_worker`], [`Worker`]: work on another thread, with sockets
//! - [`fetch`]: ask web servers
//! - [`Setup::channel`], [`Player::send_payload`]: talk to client mods
//! - [`Worker::join_player`]: let players in who don't use the Java client
//! - [`Translator`]: let clients of other versions in
//!
//! # Mistakes
//! A wrong name (`"dimond"`) is reported in the server log with the line in your code and a suggestion. An error returned
//! from a handler is logged, or shown to the player for commands. A panic (for example from `unwrap()`) or an endless loop
//! stops your plugin, never the server.

#[doc(hidden)]
#[path = "rt.rs"]
pub mod __rt;
mod bossbar;
mod channel;
mod command;
mod container;
mod crypto;
mod entity;
pub mod events;
mod files;
mod item;
mod launcher;
mod menu;
mod names;
mod net;
mod packet;
mod player;
mod storage;
mod text;
mod translator;
mod util;
mod worker;
mod world;
use __rt as rt;

pub use bossbar::{BossBar, boss_bar};
pub use channel::{Channel, Connecting};
pub use command::{Command, CommandHandle, Ctx, FromArg, add_commands, new_command};
pub use container::{Container, Sign};
pub use crypto::{aes_ctr, aes_gcm_decrypt, aes_gcm_encrypt, random_bytes};
pub use entity::{Destination, Entity, Location};
pub use events::*;
pub use files::{append_file, delete_file, file_exists, list_files, read_bytes, read_file, write_file};
pub use gourd_plugin_types::{BlockPos, FileInfo, GameMode, NameKind, Performance, Permit, Pos, Slot, VirtualPlayer};
pub use item::{Item, find_item, item};
pub use launcher::Tab;
pub use menu::{Click, Menu, menu};
pub use names::{block_states, english_texts, names, registry, tag};
pub use net::{Fetch, PlayerConnection, Response, TcpConnection, TcpListener, UdpSocket, fetch};
pub use packet::{PacketReader, PacketWriter, packet_id};
pub use player::{ItemMatch, Player, find_player, players};
pub use storage::{call_service, delete, emit, load, load_all_players, save};
pub use text::{Text, plain, text, translated};
pub use translator::{Client, Packet, Translator, Wire};
pub use util::*;
pub use worker::{Bytes, Worker, WorkerHandle, start_worker};
pub use world::{Block, Hit, Particles, Sound, World, nether, overworld, particles, sound, spawn_location, the_end};

#[doc(hidden)]
pub use serde;

/// Settings the server owner can change in `plugins/<name>/config.toml`.
///
/// Write a struct with a default for every field. The comments above the fields end up in the file.
/// ```no_run
/// # mod plugin {
/// use gourd_plugin::*;
///
/// config! {
///     struct Config {
///         /// Shown to players who join. {player} is their name.
///         welcome: String = "&eWelcome, {player}!",
///         max_homes: u32 = 3,
///         starter_items: Vec<String> = ["stone_sword", "bread"],
///     }
/// }
///
/// #[plugin]
/// fn main(server: &mut Setup) {
///     let config = Config::load();
///     server.on_join(move |e| e.player.message(config.welcome.replace("{player}", &e.player.name())));
/// }
/// # }
/// # fn main() {}
/// ```
/// Fields can be text, numbers, `bool`, lists, `Option`s and structs or enums marked with [`#[data]`](macro@data). A missing
/// default means empty, 0 or false. When a setting in the file is wrong, the log says which one and its default is used.
pub use gourd_plugin_macros::config;
/// Makes a struct or enum that can be saved, sent to other plugins and used inside [`config!`].
/// ```no_run
/// use gourd_plugin::*;
///
/// #[data]
/// #[derive(Default)]
/// struct Stats {
///     kills: u32,
///     deaths: u32,
///     best_streak: u32,
/// }
///
/// fn died(player: Player) {
///     let mut stats: Stats = player.load("stats").unwrap_or_default();
///     stats.deaths += 1;
///     player.save("stats", &stats);
/// }
/// ```
/// It also gets `Clone`, `Debug` and `PartialEq`. If you add fields later, mark them with `#[serde(default)]` so old saved data
/// still loads.
pub use gourd_plugin_macros::data;
/// Marks the function that sets up the plugin. It gets a [`Setup`] and runs once when the plugin is loaded. It may return a
/// [`Result`].
///
/// `name`, `version`, `description` and `author` come from `Cargo.toml` if you leave them out. Plugins with a higher
/// `priority` (default 0) see events first.
pub use gourd_plugin_macros::plugin;

use gourd_plugin_types::Request;
use std::fmt::{Debug, Display};

/// Why something didn't work. Any text or error turns into one with `?` or `.into()`.
///
/// In a command the player sees it in red, elsewhere it goes to the log.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// server.command("ride <player>", |ctx| {
///     let (me, other) = (ctx.player()?, ctx.arg::<Player>("player")?);
///     if me.distance(other) > 5.0 {
///         return Err("Come closer first".into());
///     }
///     me.ride(other);
///     Ok(())
/// });
/// # }
/// ```
pub struct Error(String);
/// `Result<T>` with this crate's [`Error`].
pub type Result<T = (), E = Error> = std::result::Result<T, E>;
impl Error {
    pub fn message(&self) -> &str {
        &self.0
    }
}
impl Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl<T: Display> From<T> for Error {
    fn from(t: T) -> Self {
        Error(t.to_string())
    }
}

/// What handlers may return: nothing, or a [`Result`] so you can use `?`.
#[diagnostic::on_unimplemented(
    message = "a handler must return nothing or `Ok(())`",
    label = "this returns `{Self}`",
    note = "add a `;` at the end, or end the handler with `Ok(())` if you use `?`"
)]
pub trait Outcome {
    #[doc(hidden)]
    fn into_result(self) -> Result;
}
impl Outcome for () {
    fn into_result(self) -> Result {
        Ok(())
    }
}
impl Outcome for Result {
    fn into_result(self) -> Result {
        self
    }
}

/// Everything a plugin can listen to and offer. You get it in `main`.
///
/// Handlers are closures. If one uses variables from outside, write `move` before it: `move |e| ...`. Use [`shared`] and
/// [`per_player`] for values several handlers change.
#[derive(Default)]
pub struct Setup {
    commands: Vec<Command>,
}
impl Debug for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Setup")
    }
}
impl Setup {
    /// Adds a command.
    ///
    /// The pattern shows how it's written. `<name:type>` is required, `[name:type]` can be left out. Types are `word`, `text`
    /// (the rest of the line), `int`, `number`, `bool`, `player`, `block`, `item`, or a list of choices like `easy|hard`. If the
    /// name is a type, that's enough: `<player>`. Players get tab completion for all of it.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.command("pay <player> <amount:int> [note:text]", |ctx| {
    ///     let (from, to) = (ctx.player()?, ctx.arg::<Player>("player")?);
    ///     let amount: i32 = ctx.arg("amount")?;
    ///     if !from.take("gold_ingot", amount) {
    ///         return Err("You don't have that much gold".into());
    ///     }
    ///     to.give(("gold_ingot", amount));
    ///     to.message(format!("&6{from} sent you {amount} gold. &7{}", ctx.text("note")));
    ///     Ok(())
    /// });
    /// # }
    /// ```
    /// Words without brackets make subcommands; add one command for each:
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.command("arena join", |ctx| ctx.reply("&aJoined!"));
    /// server.command("arena create <name>", |ctx| ctx.reply(format!("&aCreated {}", ctx.text("name")))).op();
    /// # }
    /// ```
    pub fn command<R: Outcome>(&mut self, pattern: &str, f: impl FnMut(&mut Ctx) -> R + 'static) -> &mut Command {
        self.commands.push(new_command(pattern, f));
        self.commands.last_mut().expect("just added")
    }
    /// Runs when all plugins are loaded and the world is ready. Spawn holograms here, or talk to other plugins.
    pub fn on_start<R: Outcome>(&mut self, mut f: impl FnMut() -> R + 'static) {
        rt::rt(|r| r.start.push(Box::new(move || f().into_result())));
    }
    /// Runs before the plugin is unloaded or the server stops. Commands, timers, boss bars, menus, sidebars and holograms go
    /// away by themselves.
    pub fn on_stop<R: Outcome>(&mut self, mut f: impl FnMut() -> R + 'static) {
        rt::rt(|r| r.stop.push(Box::new(move || f().into_result())));
    }
    /// Same as the function [`every`](crate::every).
    pub fn every<R: Outcome>(&mut self, interval: Ticks, f: impl FnMut() -> R + 'static) -> Timer {
        util::every(interval, f)
    }
    /// Same as the function [`after`](crate::after).
    pub fn after<R: Outcome>(&mut self, delay: Ticks, f: impl FnOnce() -> R + 'static) -> Timer {
        util::after(delay, f)
    }
    /// Listens to what other plugins send with [`emit`].
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.on_message("round_over", |winner: Player| broadcast(format!("&6{winner} won!")));
    /// # }
    /// ```
    pub fn on_message<T: serde::de::DeserializeOwned, R: Outcome>(&mut self, name: &str, mut f: impl FnMut(T) -> R + 'static) {
        let handler = move |json: &str| f(rt::from_json(json)?).into_result();
        rt::rt(|r| r.messages.push((name.into(), Box::new(handler))));
    }
    /// Offers something other plugins can use with [`call_service`]. Put your plugin's name in front.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup, player: Player) -> Result {
    /// // in the economy plugin
    /// server.service("economy.coins", |player: Player| player.load::<i32>("coins").unwrap_or(0));
    /// // in any other plugin
    /// let coins: i32 = call_service("economy.coins", &player)?;
    /// # Ok(()) }
    /// ```
    pub fn service<A: serde::de::DeserializeOwned, R: serde::Serialize>(&mut self, name: &str, mut f: impl FnMut(A) -> R + 'static) {
        rt::act(Request::RegisterService(name.into()));
        rt::rt(|r| r.services.insert(name.into(), Box::new(move |json| Ok(rt::to_json(&f(rt::from_json(json)?))))));
    }
    /// Adds a tab to the launcher, for the owner of the server. The function says what is in it, and runs about once a second
    /// while the tab is open. A button, field or switch is one line: it is shown, and tells what the owner did with it.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// let open = shared(true);
    /// server.launcher_tab("Shop", move |tab| {
    ///     tab.title("Shop");
    ///     tab.text(format!("{} players could buy something", players().len()));
    ///     if let Some(on) = tab.switch("Open", open.get()) {
    ///         open.set(on);
    ///     }
    ///     let offer = tab.field("Offer of the day", "20 % off");
    ///     if tab.button("Tell everyone") {
    ///         broadcast(format!("&6{offer}"));
    ///     }
    /// });
    /// # }
    /// ```
    /// The owner turns the tab on in the launcher, under Plugins. Without the launcher the function never runs.
    #[track_caller]
    pub fn launcher_tab<R: Outcome>(&mut self, title: impl Display, mut f: impl FnMut(&mut Tab) -> R + 'static) {
        let id = rt::new_id();
        rt::rt(|r| r.tabs.insert(id, Box::new(move |t| f(t).into_result())));
        rt::act(Request::LauncherTab(id, title.to_string()));
    }
    /// Asks for things the owner of the server has to allow, and tells whether all of them are. If not, the log shows the owner
    /// exactly what to write in `gourd.toml`. Ask for everything at once, so that they have to do it only once.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// if !server.needs([Permit::ListenUdp(24454), Permit::Connect("example.com:443".into())]) {
    ///     return warn!("Not much works without that");
    /// }
    /// # }
    /// ```
    pub fn needs(&mut self, permits: impl IntoIterator<Item = Permit>) -> bool {
        rt::ask::<Vec<bool>>(Request::Permits(permits.into_iter().collect())).into_iter().all(|ok| ok)
    }
    pub(crate) fn finish(self) {
        command::register(self.commands);
    }
}

/// Sends a chat message to everyone.
pub fn broadcast(text: impl Display) {
    rt::act(Request::Broadcast(text.to_string()));
}
/// Runs a command as the console, which may do everything. No slash needed.
pub fn run_command(command: impl Display) {
    rt::act(Request::RunCommand(None, command.to_string()));
}
/// Time of day in ticks: 0 is morning, 6000 noon, 13000 night, 18000 midnight.
pub fn time_of_day() -> u64 {
    rt::ask::<u64>(Request::Time) % 24000
}
/// Moves the clock forward to a time of day, see [`time_of_day`].
pub fn set_time_of_day(ticks: u64) {
    let now: u64 = rt::ask(Request::Time);
    let ahead = (ticks % 24000 + 24000 - now % 24000) % 24000;
    rt::act(Request::SetTime(now + ahead));
}
/// `"clear"`, `"rain"` or `"thunder"`.
#[track_caller]
pub fn set_weather(weather: &str) {
    rt::act(Request::SetWeather(weather.into()));
}
/// The weather now: `"clear"`, `"rain"` or `"thunder"`.
pub fn weather() -> String {
    rt::ask(Request::Weather)
}

#[doc(hidden)]
pub fn __log(level: u8, text: std::fmt::Arguments) {
    rt::log(level, &text.to_string());
}
/// Writes to the server log. Works like `println!`, which has no effect in plugins.
#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::__log(2, ::core::format_args!($($t)*)) };
}
/// Writes a warning to the server log.
#[macro_export]
macro_rules! warn {
    ($($t:tt)*) => { $crate::__log(1, ::core::format_args!($($t)*)) };
}
/// Writes an error to the server log.
#[macro_export]
macro_rules! error {
    ($($t:tt)*) => { $crate::__log(0, ::core::format_args!($($t)*)) };
}
