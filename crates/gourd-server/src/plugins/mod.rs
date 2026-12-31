//! Plugin host: loads `plugins/*.wasm`, sandboxes them and passes events on.
//!
//! Handlers need `&mut Server`, and the plugins live in it. So an instance is taken out of its [`Slot`] while it runs, and
//! the server is lent to it through a pointer in the wasm store. What a running plugin does may fire events: other plugins
//! get those at once (up to [`MAX_DEPTH`] deep), the running one gets them queued until its current call has finished.
//!
//! That is the *main* part of a plugin. It can start workers, which run on threads of their own, never see the game and
//! talk to it with messages.
//!
//! - `mod.rs`: loading, unloading, calling, timers
//! - `instance.rs`: the sandbox
//! - `compiled.rs`: keeps their machine code for the next start
//! - `bridge.rs`: server events to plugin events and back
//! - `hooks.rs`: the events that only plugins hear of
//! - `api.rs`: answers what plugins ask for about the game
//! - `io.rs`: answers everything else, also for workers: `files.rs`, `sockets.rs`, `ciphers.rs`
//! - `workers.rs`: threads and messages
//! - `connections.rs`: payload channels, players who come through a plugin, translators for other versions
//! - `permits.rs`: what the owner allows a plugin
//! - `ui.rs`: boss bars, sidebars, holograms, tab names
//! - `hidden.rs`: players who are hidden from others
//! - `store.rs`, `names.rs`, `text.rs`: saved data, name lookup, colour codes
//! - `cli.rs`: `gourd new-plugin` and `gourd build-plugin`
mod api;
mod bridge;
mod ciphers;
pub mod cli;
mod compiled;
pub(crate) mod connections;
mod files;
pub(crate) mod hidden;
pub mod hooks;
mod instance;
mod io;
mod item;
pub mod launcher;
mod names;
mod permits;
mod sockets;
mod store;
pub mod text;
mod ui;
mod workers;

use crate::commands::{ArgKind, Source};
use crate::entity::EntityId;
use crate::events::Event;
use crate::net::ConnId;
use crate::server::Server;
use anyhow::{Context, Result, anyhow, bail, ensure};
use gourd_data::State;
use gourd_plugin_types::{self as types, Call, CommandSpec, EventKind, PluginInfo, decode, encode};
use gourd_protocol::{ItemStack, Reader, Text};
use gourd_world::{BlockPos, Dim};
use instance::{Instance, call_instance};
pub use permits::Grant;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};
use workers::Shared;

/// How deep plugins may cause events for each other.
const MAX_DEPTH: usize = 4;
/// How often events may lead to new events of the same plugin before they are dropped.
const MAX_CHAIN: u32 = 16;
/// What may wait for one plugin.
const QUEUE_LIMIT: usize = 10_000;
const QUEUE_BYTES: usize = 64 << 20;
/// Timers, commands and the like that one plugin can have. Far more than any needs, but not all of the memory.
const THINGS_LIMIT: usize = 100_000;
/// Per plugin and tick, for messages from its workers. The rest waits for the next tick.
const INBOX_TIME: Duration = Duration::from_millis(10);

type PluginId = u32;

#[derive(Default)]
pub struct Plugins {
    /// Highest priority first.
    list: Vec<Slot>,
    last_id: PluginId,
    /// Plugins listening to each `EventKind`, in order.
    listeners: Vec<Vec<PluginId>>,
    /// Plugins running right now.
    depth: usize,
    /// Time spent in plugin calls, to not blame a plugin for others it called.
    spent: Duration,
    /// (plugin, timer) -> (due tick, period), and the same by due tick.
    timers: HashMap<(PluginId, u32), (u64, u32)>,
    due: BTreeSet<(u64, PluginId, u32)>,
    ui: ui::Ui,
    permissions: store::Permissions,
    /// Names of everyone seen, by uuid.
    names: HashMap<u128, String>,
    /// `/plugin` actions a plugin asked for; done when none is running.
    actions: Vec<(Source, Action)>,
    files: HashMap<PathBuf, SystemTime>,
    /// Files that could not be loaded, and why.
    broken: BTreeMap<PathBuf, String>,
    env: Option<Arc<workers::Env>>,
    /// Players in the configuration phase, if a plugin wants to know.
    joining: HashMap<ConnId, connections::Joining>,
    /// For the damage or death event that is being handled.
    pub harm: Option<crate::events::Harm>,
    /// For the block break event that is being handled.
    pub breaking: Option<Breaking>,
    pub hidden: hidden::Hidden,
    /// Experience levels in the last tick, if a plugin wants to know.
    levels: HashMap<EntityId, i32>,
    /// The same for whom mobs attack.
    targets: HashMap<EntityId, EntityId>,
    /// Players need a new command tree.
    commands_changed: bool,
    /// The plugins the launcher knows of.
    told: Option<Vec<PluginId>>,
}

/// A block somebody is about to break.
#[derive(Clone, Debug)]
pub struct Breaking {
    pub player: EntityId,
    pub dim: Dim,
    pub pos: BlockPos,
    pub state: State,
    /// Rolled as soon as a plugin asks, so that it sees what will really drop.
    pub drops: Option<Vec<ItemStack>>,
    pub xp: Option<i32>,
}

struct Slot {
    id: PluginId,
    info: PluginInfo,
    path: PathBuf,
    /// `None` while it runs, and after it crashed.
    instance: Option<Box<Instance>>,
    /// Why it was turned off.
    error: Option<String>,
    queue: VecDeque<Queued>,
    /// Bytes in there.
    queued: usize,
    /// How many events of its own led to the current call.
    chain: u32,
    subscribed: HashSet<u8>,
    commands: Vec<String>,
    services: Vec<String>,
    /// How many it has in [`Plugins::timers`].
    timers: usize,
    store: store::Store,
    shared: Arc<Shared>,
    /// From its workers.
    inbox: mpsc::Receiver<workers::Event>,
    /// Payload channels it listens to.
    channels: Vec<String>,
    /// Hears of players in the configuration phase.
    watches: bool,
    /// In the launcher: number and title.
    tabs: Vec<(u32, String)>,
}
struct Queued {
    call: Vec<u8>,
    chain: u32,
    /// Who gets to see an error.
    source: Option<Source>,
}

#[derive(Clone)]
enum Action {
    Load(String),
    Unload(String),
    Reload(Option<String>),
}

// ---- calling ----

enum CallError {
    /// It is running already, or too many are.
    Busy,
    /// Gone or crashed.
    Off,
}

impl Plugins {
    fn slot(&mut self, id: PluginId) -> Option<&mut Slot> {
        self.list.iter_mut().find(|p| p.id == id)
    }
    fn by_name(&self, name: &str) -> Option<&Slot> {
        self.list.iter().find(|p| p.info.name.eq_ignore_ascii_case(name))
    }
    /// `(name, version, error)` of all plugins, and of files that aren't one.
    pub fn status(&self) -> Vec<(String, String, Option<String>)> {
        let broken = self.broken.iter().map(|(f, e)| (file_name(f), String::new(), Some(e.clone())));
        self.list.iter().map(|p| (p.info.name.clone(), p.info.version.clone(), p.error.clone())).chain(broken).collect()
    }
    fn refresh_listeners(&mut self) {
        let of = |k: &EventKind| self.list.iter().filter(|p| p.error.is_none() && p.subscribed.contains(&(*k as u8))).map(|p| p.id).collect();
        self.listeners = EventKind::ALL.iter().map(of).collect();
    }
    /// Id for things that are unique per plugin only, such as menus.
    fn global_id(plugin: PluginId, id: u32) -> u64 {
        (plugin as u64) << 32 | id as u64
    }
}

/// Runs a plugin once and returns its answer.
fn call(s: &mut Server, id: PluginId, input: &[u8]) -> Result<Vec<u8>, CallError> {
    let busy = s.plugins.depth >= MAX_DEPTH;
    let slot = s.plugins.slot(id).ok_or(CallError::Off)?;
    if slot.error.is_some() {
        return Err(CallError::Off);
    }
    if busy {
        return Err(CallError::Busy);
    }
    let mut instance = slot.instance.take().ok_or(CallError::Busy)?;
    let result = call_instance(s, &mut instance, input);
    match result {
        Ok(out) => {
            if let Some(slot) = s.plugins.slot(id) {
                slot.instance = Some(instance);
            }
            Ok(out)
        }
        Err(e) => {
            crashed(s, id, format!("{e:#}"));
            Err(CallError::Off)
        }
    }
}
/// Runs a plugin, then everything that queued up for it meanwhile.
fn call_and_drain(s: &mut Server, id: PluginId, input: &[u8]) -> Result<Vec<u8>, CallError> {
    let r = call(s, id, input);
    if !matches!(r, Err(CallError::Busy)) {
        drain(s, id);
    }
    r
}
fn drain(s: &mut Server, id: PluginId) {
    while let Some(slot) = s.plugins.slot(id) {
        if slot.instance.is_none() {
            return;
        }
        let Some(q) = slot.queue.pop_front() else { break };
        slot.queued -= q.call.len();
        slot.chain = q.chain;
        match call(s, id, &q.call) {
            Ok(out) => {
                if let Some(src) = q.source {
                    show_error(s, src, &out);
                }
            }
            Err(CallError::Busy) => {
                if let Some(slot) = s.plugins.slot(id) {
                    slot.queued += q.call.len();
                    slot.queue.push_front(q); // `tick` tries again
                }
                break;
            }
            Err(CallError::Off) => break,
        }
    }
    if let Some(slot) = s.plugins.slot(id) {
        slot.chain = 0;
    }
}
fn queue(s: &mut Server, id: PluginId, call: Vec<u8>, source: Option<Source>) {
    let Some(slot) = s.plugins.slot(id).filter(|p| p.error.is_none()) else { return };
    let chain = slot.chain + 1;
    if chain <= MAX_CHAIN && slot.queue.len() < QUEUE_LIMIT && slot.queued + call.len() < QUEUE_BYTES {
        slot.queued += call.len();
        slot.queue.push_back(Queued { call, chain, source });
    } else {
        tracing::warn!("[{}] keeps causing its own events, dropping one", slot.info.name);
    }
}
/// For calls without an answer: now if possible, else later.
fn notify(s: &mut Server, id: PluginId, input: Vec<u8>) {
    if let Err(CallError::Busy) = call_and_drain(s, id, &input) {
        queue(s, id, input, None);
    }
}

fn crashed(s: &mut Server, id: PluginId, reason: String) {
    let Some(slot) = s.plugins.slot(id) else { return };
    slot.instance = None;
    slot.error = Some(reason.clone());
    let name = slot.info.name.clone();
    tracing::error!("[{name}] crashed and was turned off: {reason}. After fixing it, run /plugin reload {name}");
    teardown(s, id);
    let t = Text::plain(format!("Plugin {name} crashed and was turned off: {reason}")).color("red");
    s.players.values().filter(|p| p.op_level > 0).for_each(|p| p.message(t.clone()));
}

/// Passes an event to every plugin that listens. After one cancels it, the others don't see it.
pub fn fire(s: &mut Server, e: &mut Event) {
    let mut left = None;
    match e {
        Event::Join { player, .. } => {
            let Some(p) = s.players.get(player) else { return };
            s.plugins.names.insert(p.body.uuid.as_u128(), p.profile.name.clone());
            ui::joined(s, *player);
        }
        Event::Quit { player, .. } => left = Some(*player),
        Event::MenuClick { player, menu, slot, button } => {
            let Some(p) = api::entity_ref(s, *player) else { return };
            let call = Call::MenuClick { player: p, id: *menu as u32, slot: *slot, button: *button };
            return notify(s, (*menu >> 32) as PluginId, encode(&call));
        }
        Event::MenuClose { player, menu } => {
            ui::menu_closed(s, *player, *menu);
            let Some(p) = api::entity_ref(s, *player) else { return };
            return notify(s, (*menu >> 32) as PluginId, encode(&Call::MenuClosed { player: p, id: *menu as u32 }));
        }
        _ => {}
    }
    if let Some(kind) = bridge::kind(e) {
        // the list can change while they run
        for id in s.plugins.listeners.get(kind as usize).cloned().unwrap_or_default() {
            let mut input = encode(&Call::Event(kind as u8));
            let Some(event) = bridge::encode_event(s, e) else { break };
            input.extend(event);
            match call_and_drain(s, id, &input) {
                Ok(out) if !out.is_empty() => bridge::apply(e, &out),
                Err(CallError::Busy) => queue(s, id, input, None),
                _ => {}
            }
            if e.is_cancelled() {
                break;
            }
        }
    }
    if let Some(id) = left {
        ui::left(s, id);
    }
}

/// The same for the events in `hooks.rs`.
fn send<E: bridge::Wire>(s: &mut Server, mut e: E) -> E {
    for id in s.plugins.listeners.get(E::KIND as usize).cloned().unwrap_or_default() {
        let mut input = encode(&Call::Event(E::KIND as u8));
        input.extend(encode(&e));
        match call_and_drain(s, id, &input) {
            Ok(out) if !out.is_empty() => e = bridge::get(&out).unwrap_or(e),
            Err(CallError::Busy) => queue(s, id, input, None),
            _ => {}
        }
        if e.cancelled() {
            break;
        }
    }
    e
}

/// Lets plugins refuse a click before the inventory code sees it.
pub fn allow_click(s: &mut Server, player: EntityId, mut r: Reader) -> Result<bool> {
    if s.plugins.listeners.get(EventKind::InventoryClick as usize).is_none_or(Vec::is_empty) {
        return Ok(true);
    }
    let (_window, _state, slot, button) = (r.varint()?, r.varint()?, r.i16()? as i32, r.i8()? as i32);
    Ok(s.allowed(Event::InventoryClick { player, slot, button, cancelled: false }))
}

// ---- commands ----

fn check_command_name(s: &Server, name: &str) -> Result<(), String> {
    if name == "plugin" || name == "plugins" {
        return Err(format!("/{name} belongs to the server"));
    }
    if name.is_empty() || name.len() > 100 || name.contains(|c: char| c.is_whitespace() || c.is_uppercase() || c == '/') {
        return Err(format!("{name:?} can't be a command name"));
    }
    match s.plugins.list.iter().find(|p| p.commands.iter().any(|c| c == name)) {
        Some(p) => Err(format!("the command /{name} is already taken by {}", p.info.name)),
        None => Ok(()),
    }
}
fn register_command(s: &mut Server, plugin: PluginId, id: u32, spec: CommandSpec) -> Result<(), String> {
    check_command_name(s, &spec.name)?;
    room(s.plugins.slot(plugin).map_or(0, |p| p.commands.len()), "commands")?;
    fn kind(k: types::ArgKind) -> ArgKind {
        match k {
            types::ArgKind::Word => ArgKind::Word,
            types::ArgKind::Text => ArgKind::Text,
            types::ArgKind::Int => ArgKind::Int,
            types::ArgKind::Number => ArgKind::Number,
            types::ArgKind::Bool => ArgKind::Bool,
            types::ArgKind::Player => ArgKind::Player,
            types::ArgKind::Block => ArgKind::Block,
            types::ArgKind::Item => ArgKind::Item,
            types::ArgKind::Choice(c) => ArgKind::Choice(c),
        }
    }
    let arg = |a: types::ArgSpec| (a.name, if a.optional { ArgKind::Optional(Box::new(kind(a.kind))) } else { kind(a.kind) });
    let args = spec.args.into_iter().map(arg).collect();
    let (name, permission) = (spec.name.clone(), spec.permission);
    let handler = Arc::new(move |s: &mut Server, src: Source, args: Vec<String>| {
        if let Source::Player(p) = src
            && let Some(needed) = &permission
            && !api::has_permission(s, p, needed)
        {
            return s.reply(src, Text::plain("You don't have permission to do that").color("red"));
        }
        let player = if let Source::Player(p) = src { api::entity_ref(s, p) } else { None };
        let args = args.iter().map(|a| text::clean(a)).collect();
        let input = encode(&Call::Command { id, player, args });
        match call_and_drain(s, plugin, &input) {
            Ok(out) => show_error(s, src, &out),
            Err(CallError::Busy) => queue(s, plugin, input, Some(src)),
            Err(CallError::Off) => s.reply(src, Text::plain("Something went wrong in the plugin of this command").color("red")),
        }
    });
    s.commands.register_dynamic(name.clone(), spec.description, spec.level, args, handler);
    if let Some(p) = s.plugins.slot(plugin) {
        p.commands.push(name);
    }
    s.plugins.commands_changed = true;
    Ok(())
}
fn alias_command(s: &mut Server, plugin: PluginId, name: &str, alias: String) -> Result<(), String> {
    check_command_name(s, &alias)?;
    room(s.plugins.slot(plugin).map_or(0, |p| p.commands.len()), "commands")?;
    let Some(p) = s.plugins.slot(plugin).filter(|p| p.commands.iter().any(|c| c == name)) else {
        return Err(format!("/{name} isn't a command of this plugin"));
    };
    p.commands.push(alias.clone());
    s.commands.alias_dynamic(name, alias);
    s.plugins.commands_changed = true;
    Ok(())
}
/// Also takes away its other names, and brings back what the server itself had under them.
fn unregister_command(s: &mut Server, plugin: PluginId, name: &str) {
    if let Some(p) = s.plugins.slot(plugin)
        && p.commands.iter().any(|c| c == name)
    {
        let gone = s.commands.unregister(name);
        if let Some(p) = s.plugins.slot(plugin) {
            p.commands.retain(|c| !gone.contains(c));
        }
        s.plugins.commands_changed = true;
    }
}
/// From now on the plugin is asked what the arguments of its command could be.
fn watch_suggestions(s: &mut Server, plugin: PluginId, id: u32, name: &str) -> Result<(), String> {
    if !s.plugins.slot(plugin).is_some_and(|p| p.commands.iter().any(|c| c == name)) {
        return Err(format!("/{name} isn't a command of this plugin"));
    }
    let asker = move |s: &mut Server, player: EntityId, words: Vec<String>| {
        let words = words.iter().map(|w| text::clean(w)).collect();
        let input = encode(&Call::Suggest { id, player: api::entity_ref(s, player), words });
        // a busy plugin may miss this, the player just types on
        call_and_drain(s, plugin, &input).ok().and_then(|out| decode::<Option<Vec<String>>>(&out).ok()?)
    };
    s.commands.ask(name, Arc::new(asker));
    s.plugins.commands_changed = true;
    Ok(())
}
fn show_error(s: &mut Server, src: Source, out: &[u8]) {
    if let Ok(Err(e)) = decode::<Result<(), String>>(out) {
        s.reply(src, text::parse(&format!("&c{e}")));
    }
}

/// `/plugins` and `/plugin load|unload|reload`.
fn register_commands(s: &mut Server) {
    fn show(s: &mut Server, src: Source, _: Vec<String>) {
        let list = s.plugins.status();
        let mut t = Text::plain(format!("Plugins ({}): ", list.len()));
        for (i, (name, version, error)) in list.into_iter().enumerate() {
            if i > 0 {
                t = t.append(Text::plain(", "));
            }
            t = t.append(match error {
                None => Text::plain(format!("{name} {version}")).color("green"),
                Some(e) => Text::plain(format!("{name} (off: {e})")).color("red"),
            });
        }
        s.reply(src, t);
    }
    s.commands.register_dynamic("plugins".into(), "Lists plugins".into(), 0, vec![], Arc::new(show));
    let args = vec![
        ("action".into(), ArgKind::Choice(["reload", "load", "unload"].map(String::from).into())),
        ("name".into(), ArgKind::Optional(Box::new(ArgKind::Text))),
    ];
    let run = |s: &mut Server, src: Source, args: Vec<String>| {
        let name = Some(args[1..].join(" ")).filter(|n| !n.is_empty());
        let action = match (args.first().map(String::as_str), name) {
            (Some("reload"), n) => Action::Reload(n),
            (Some("load"), Some(n)) => Action::Load(n),
            (Some("unload"), Some(n)) => Action::Unload(n),
            _ => return s.reply(src, Text::plain("Usage: /plugin reload [name], /plugin load <file>, /plugin unload <name>").color("red")),
        };
        if s.plugins.actions.len() >= 100 {
            return s.reply(src, Text::plain("Too many of these at once").color("red"));
        }
        s.plugins.actions.push((src, action));
        if s.plugins.depth == 0 {
            run_actions(s);
        }
    };
    s.commands.register_dynamic("plugin".into(), "Loads, unloads and reloads plugins".into(), 4, args, Arc::new(run));
}

fn run_actions(s: &mut Server) {
    for (src, action) in std::mem::take(&mut s.plugins.actions) {
        let done = match action {
            Action::Load(name) => load_by_name(s, &name),
            Action::Unload(name) => match s.plugins.by_name(&name).map(|p| (p.id, p.info.name.clone())) {
                Some((id, name)) => {
                    unload(s, id);
                    Ok(format!("Unloaded {name}"))
                }
                None => Err(anyhow!("{}", unknown_plugin(s, &name))),
            },
            Action::Reload(Some(name)) => match s.plugins.by_name(&name).map(|p| p.path.clone()) {
                Some(path) => load(s, &path).map(|n| format!("Reloaded {n}")),
                None => load_by_name(s, &name),
            },
            Action::Reload(None) => {
                let failed = load_dir(s);
                let n = s.plugins.list.iter().filter(|p| p.error.is_none()).count();
                for e in failed {
                    s.reply(src, Text::plain(e).color("red"));
                }
                Ok(format!("Reloaded {n} plugin{}", if n == 1 { "" } else { "s" }))
            }
        };
        match done {
            Ok(m) => s.reply(src, Text::plain(m).color("green")),
            Err(e) => s.reply(src, Text::plain(format!("{e:#}")).color("red")),
        }
    }
}
fn unknown_plugin(s: &Server, name: &str) -> String {
    names::unknown("plugin", name, s.plugins.list.iter().map(|p| p.info.name.as_str()))
}
/// Loads by file name, with or without `.wasm`; `my-plugin` also finds `my_plugin.wasm`.
fn load_by_name(s: &mut Server, name: &str) -> Result<String> {
    let clean = |n: &str| n.trim_end_matches(".wasm").replace(['-', ' '], "_").to_lowercase();
    let path = wasm_files(&s.config.plugin_dir).into_iter().find(|p| p.file_stem().is_some_and(|f| clean(&f.to_string_lossy()) == clean(name)));
    let path = path.with_context(|| format!("there is no {name}.wasm in {}", s.config.plugin_dir))?;
    load(s, &path).map(|n| format!("Loaded {n}"))
}

// ---- loading ----

fn wasm_files(dir: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "wasm")).collect())
        .unwrap_or_default();
    v.sort();
    v
}
fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub fn load_all(s: &mut Server) {
    register_commands(s);
    if s.config.plugin_dir.is_empty() {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(&s.config.plugin_dir) {
        return tracing::error!("can't use the plugin folder {}: {e}", s.config.plugin_dir);
    }
    load_dir(s);
}
/// Loads or reloads everything in the folder and unloads what is no longer there. Returns what went wrong.
fn load_dir(s: &mut Server) -> Vec<String> {
    let mut failed = vec![];
    match store::Permissions::open(&s.config.plugin_dir) {
        Ok(p) => s.plugins.permissions = p,
        Err(e) => {
            tracing::error!("{e:#}");
            failed.push(format!("{e:#}"));
        }
    }
    let files = wasm_files(&s.config.plugin_dir);
    let gone: Vec<PluginId> = s.plugins.list.iter().filter(|p| !files.contains(&p.path)).map(|p| p.id).collect();
    gone.into_iter().for_each(|id| unload(s, id));
    s.plugins.broken.retain(|f, _| files.contains(f));
    for f in &files {
        if let Err(e) = load(s, f) {
            tracing::error!("could not load {}: {e:#}", f.display());
            failed.push(format!("Could not load {}: {e:#}", file_name(f)));
        }
    }
    failed
}

/// Loads a plugin file. A plugin with the same name or file is replaced, but only if the new one looks fine.
pub fn load(s: &mut Server, path: &Path) -> Result<String> {
    if let Some(t) = modified(path) {
        s.plugins.files.insert(path.into(), t);
    }
    let wasm = std::fs::read(path).with_context(|| format!("can't read {}", path.display()));
    let r = wasm.and_then(|w| load_bytes(s, path, &w));
    match &r {
        Ok(_) => s.plugins.broken.remove(path),
        // one that crashed is in the list
        Err(_) if s.plugins.list.iter().any(|p| p.path == path && p.error.is_some()) => s.plugins.broken.remove(path),
        Err(e) => s.plugins.broken.insert(path.into(), format!("{e:#}")),
    };
    r
}
fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}
/// Same for a plugin in memory; `path` only identifies it.
pub fn load_bytes(s: &mut Server, path: &Path, wasm: &[u8]) -> Result<String> {
    let module = instance::compile(wasm, s.config.persistent())?;
    let mut instance = Box::new(Instance::new(&module, instance::MEMORY_LIMIT, Default::default())?);
    let info: PluginInfo = decode(&call_instance(s, &mut instance, &encode(&Call::Info))?).map_err(|e| anyhow!(e))?;
    let name = info.name.clone();
    // the name becomes a folder
    let ok = |c: char| c.is_ascii_alphanumeric() || "-_ ".contains(c);
    ensure!((1..=40).contains(&name.len()) && name.chars().all(ok) && name.trim() == name, "bad plugin name {name:?}");
    if let Some(other) = s.plugins.by_name(&name)
        && other.path != path
        && other.path.exists()
    {
        bail!("{} is also called {name}; remove one of them", other.path.display());
    }
    // before the old one goes away: a mistake in there must not leave the owner without the plugin
    let grant = s.config.grant(&name)?;
    let old: Vec<PluginId> = s.plugins.list.iter().filter(|p| p.path == path || p.info.name.eq_ignore_ascii_case(&name)).map(|p| p.id).collect();
    old.into_iter().for_each(|id| unload(s, id));
    let dir = if s.config.plugin_dir.is_empty() { None } else { Some(own_folder(&s.config.plugin_dir, &name)) };
    let store = store::Store::open(dir.clone())?;
    let (permits, wrong) = permits::Permits::new(grant);
    let file = s.config.file().display().to_string();
    wrong.iter().for_each(|w| tracing::warn!("{file}, [plugins.\"{name}\"]: {w}"));
    let (net, runtime) = (s.net.clone(), s.runtime().clone());
    let env = s.plugins.env.get_or_insert_with(|| Arc::new(workers::Env { net, runtime, start: Instant::now() }));
    let (shared, inbox) = Shared::new(name.clone(), dir.map(files::Folder::new), permits, file, env.clone(), module);

    s.plugins.last_id += 1;
    let id = s.plugins.last_id;
    instance.store.data_mut().plugin = id;
    instance.store.data_mut().shared = Some(shared.clone());
    s.plugins.list.push(Slot {
        id,
        path: path.into(),
        instance: Some(instance),
        error: None,
        queue: VecDeque::new(),
        queued: 0,
        chain: 0,
        subscribed: HashSet::new(),
        commands: vec![],
        services: vec![],
        timers: 0,
        store,
        shared,
        inbox,
        channels: vec![],
        watches: false,
        tabs: vec![],
        info: info.clone(),
    });
    s.plugins.list.sort_by(|a, b| b.info.priority.cmp(&a.info.priority).then_with(|| a.info.name.cmp(&b.info.name)));
    let failed = |s: &mut Server| {
        let e = s.plugins.slot(id).and_then(|p| p.error.clone()).unwrap_or_default();
        Err(anyhow!("{name} crashed while starting: {e}"))
    };
    if call(s, id, &encode(&Call::Init(rand::random()))).is_err() {
        return failed(s);
    }
    drain(s, id);
    s.plugins.refresh_listeners();
    // everything else is loaded by the first tick
    s.plugins.timers.insert((id, 0), (s.tick + 1, 0));
    s.plugins.due.insert((s.tick + 1, id, 0));
    tracing::info!("Loaded plugin {name} {}", info.version);
    Ok(name)
}

/// The folder of a plugin. One that is there already may be written in other letters: `skript` for a plugin called `Skript`.
fn own_folder(dir: &str, name: &str) -> PathBuf {
    let same = |f: &std::fs::DirEntry| f.file_name().to_string_lossy().eq_ignore_ascii_case(name) && f.path().is_dir();
    let exact = Path::new(dir).join(name);
    if exact.is_dir() {
        return exact;
    }
    std::fs::read_dir(dir).ok().and_then(|d| d.flatten().find(same)).map_or(exact, |f| f.path())
}

fn unload(s: &mut Server, id: PluginId) {
    // menus first: what their `on_close` adds has to go away too
    ui::close_menus(s, id);
    let _ = call_and_drain(s, id, &encode(&Call::Stop));
    if let Some(slot) = s.plugins.slot(id) {
        // nothing below may wake it again
        slot.error.get_or_insert("unloaded".into());
        slot.instance = None;
    }
    teardown(s, id);
    s.plugins.list.retain(|p| p.id != id);
    s.plugins.refresh_listeners();
}
/// Takes away everything a plugin added to the server.
fn teardown(s: &mut Server, id: PluginId) {
    let Some(slot) = s.plugins.slot(id) else { return };
    slot.queue.clear();
    slot.queued = 0;
    slot.services.clear();
    slot.subscribed.clear();
    let commands = std::mem::take(&mut slot.commands);
    if let Err(e) = slot.store.flush() {
        tracing::error!("[{}] {e:#}", slot.info.name);
    }
    slot.channels.clear();
    slot.watches = false;
    let shared = slot.shared.clone();
    s.plugins.commands_changed |= !commands.is_empty();
    commands.iter().for_each(|c| drop(s.commands.unregister(c)));
    connections::teardown(s, id, &shared);
    shared.close();
    s.plugins.timers.retain(|k, _| k.0 != id);
    s.plugins.due.retain(|d| d.1 != id);
    s.plugins.refresh_listeners();
    ui::teardown(s, id);
    hidden::teardown(s, id);
}

pub fn unload_all(s: &mut Server) {
    let ids: Vec<PluginId> = s.plugins.list.iter().rev().map(|p| p.id).collect();
    ids.into_iter().for_each(|id| unload(s, id));
}

pub fn tick(s: &mut Server) {
    if s.config.plugin_auto_reload && s.tick.is_multiple_of(20) && !s.config.plugin_dir.is_empty() {
        watch(s);
    }
    run_actions(s);
    let now = s.tick;
    while let Some(&(due, plugin, timer)) = s.plugins.due.first().filter(|d| d.0 <= now) {
        s.plugins.due.pop_first();
        let Some((_, period)) = s.plugins.timers.remove(&(plugin, timer)) else { continue };
        if period > 0 {
            let next = due + period as u64;
            s.plugins.timers.insert((plugin, timer), (next, period));
            s.plugins.due.insert((next, plugin, timer));
        } else if let Some(p) = s.plugins.slot(plugin).filter(|_| timer != 0) {
            p.timers -= 1;
        }
        notify(s, plugin, encode(&if timer == 0 { Call::Start } else { Call::Timer(timer, period > 0) }));
    }
    let waiting: Vec<PluginId> = s.plugins.list.iter().filter(|p| !p.queue.is_empty()).map(|p| p.id).collect();
    waiting.into_iter().for_each(|id| drain(s, id));
    let ids: Vec<PluginId> = s.plugins.list.iter().map(|p| p.id).collect();
    ids.into_iter().for_each(|id| read_inbox(s, id));
    hooks::levels(s);
    hooks::targets(s);
    fire(s, &mut Event::Tick);
    ui::tick(s);
    if std::mem::take(&mut s.plugins.commands_changed) {
        s.resend_commands();
    }
    s.plugins.tell_launcher();
    if now.is_multiple_of(600) {
        for p in &mut s.plugins.list {
            if let Err(e) = p.store.flush() {
                tracing::error!("[{}] {e:#}", p.info.name);
            }
        }
    }
}

/// Gives a plugin what its workers sent, many at once.
fn read_inbox(s: &mut Server, id: PluginId) {
    let start = Instant::now();
    while start.elapsed() < INBOX_TIME {
        let Some(p) = s.plugins.slot(id).filter(|p| p.error.is_none()) else { return };
        let Some(mailbox) = p.shared.mailbox(types::MAIN) else { return };
        let (empty, mut stop) = (encode(&Call::Wake), None);
        let mut input = empty.clone();
        while input.len() < 1 << 20
            && let Ok(e) = p.inbox.try_recv()
        {
            mailbox.taken(&e);
            if let workers::Event::GaveUp(why) = e {
                stop = Some(why);
                break;
            }
            workers::wake(&e, |w| workers::add_wake(&mut input, w));
        }
        if input.len() == empty.len() && stop.is_none() {
            return;
        }
        if input.len() > empty.len() {
            notify(s, id, input);
        }
        if let Some(why) = stop {
            return crashed(s, id, why);
        }
    }
}

/// Reloads files that changed since they were loaded, once they stopped changing.
fn watch(s: &mut Server) {
    let quiet = |t: &SystemTime| t.elapsed().is_ok_and(|e| e > Duration::from_millis(500));
    for f in wasm_files(&s.config.plugin_dir) {
        if let Some(t) = modified(&f).filter(quiet)
            && s.plugins.files.get(&f) != Some(&t)
        {
            match load(s, &f) {
                Ok(n) => s.broadcast_ops(&format!("Reloaded {n}")),
                Err(e) => {
                    tracing::error!("could not load {}: {e:#}", f.display());
                    s.broadcast_ops(&format!("&cCould not load {}: {}", file_name(&f), text::plain(&format!("{e:#}"))));
                }
            }
        }
    }
}
impl Server {
    fn broadcast_ops(&self, m: &str) {
        let t = text::parse(&format!("&7{m}"));
        self.players.values().filter(|p| p.op_level > 0).for_each(|p| p.message(t.clone()));
    }
}

/// An error if a plugin has too many things of a kind.
fn room(have: usize, what: &str) -> Result<(), String> {
    if have < THINGS_LIMIT { Ok(()) } else { Err(format!("a plugin can't have more than {THINGS_LIMIT} {what}")) }
}
fn set_timer(s: &mut Server, plugin: PluginId, id: u32, delay: u32, period: u32) -> Result<(), String> {
    if id == 0 {
        return Err("timers start at 1".into()); // 0 is `Call::Start`
    }
    cancel_timer(s, plugin, id);
    let Some(slot) = s.plugins.slot(plugin) else { return Ok(()) };
    room(slot.timers, "timers")?;
    slot.timers += 1;
    let due = s.tick + delay.max(1) as u64;
    s.plugins.timers.insert((plugin, id), (due, period));
    s.plugins.due.insert((due, plugin, id));
    Ok(())
}
fn cancel_timer(s: &mut Server, plugin: PluginId, id: u32) {
    if id == 0 {
        return;
    }
    if let Some((due, _)) = s.plugins.timers.remove(&(plugin, id)) {
        s.plugins.due.remove(&(due, plugin, id));
        s.plugins.slot(plugin).into_iter().for_each(|p| p.timers -= 1);
    }
}
