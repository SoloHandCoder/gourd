//! Plugin host: loads `plugins/*.wasm`, sandboxes them and passes events on.
//!
//! Handlers need `&mut Server`, and the plugins live in it. So an instance is taken out of its [`Slot`] while it runs, and
//! the server is lent to it through a pointer in the wasm store. What a running plugin does may fire events: other plugins
//! get those at once (up to [`MAX_DEPTH`] deep), the running one gets them queued until its current call has finished.
//!
//! - `mod.rs`: loading, unloading, calling, timers
//! - `bridge.rs`: server events to plugin events and back
//! - `api.rs`: answers what plugins ask for
//! - `ui.rs`: boss bars, sidebars, holograms, tab names
//! - `store.rs`, `names.rs`, `text.rs`: saved data, name lookup, colour codes
//! - `cli.rs`: `gourd new-plugin` and `gourd build-plugin`
mod api;
mod bridge;
pub mod cli;
mod item;
mod names;
mod store;
pub mod text;
mod ui;

use crate::commands::{ArgKind, Source};
use crate::entity::EntityId;
use crate::events::Event;
use crate::server::Server;
use anyhow::{Context, Result, anyhow, bail, ensure};
use gourd_plugin_types::{self as types, Call, CommandSpec, EventKind, PluginInfo, decode, encode};
use gourd_protocol::{Reader, Text};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use wasmtime::{Caller, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, UpdateDeadline};

/// How long one call may take, without time spent in other plugins.
const TIME_LIMIT: Duration = Duration::from_secs(2);
const MEMORY_LIMIT: usize = 128 << 20;
/// Native stack per running plugin. Times [`MAX_DEPTH`] this must fit in the 2 MB of a thread.
const STACK_LIMIT: usize = 256 << 10;
const MAX_DEPTH: usize = 4;
/// How often events may lead to new events of the same plugin before they are dropped.
const MAX_CHAIN: u32 = 16;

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
    /// How many events of its own led to the current call.
    chain: u32,
    subscribed: HashSet<u8>,
    commands: Vec<String>,
    services: Vec<String>,
    store: store::Store,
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

// ---- sandbox ----

/// Lends the server to host functions. Null while the plugin isn't running.
struct ServerPtr(*mut Server);
// SAFETY: only used on the thread that runs the plugin, during a call, see `call_instance`.
unsafe impl Send for ServerPtr {}

struct Ctx {
    plugin: PluginId,
    server: ServerPtr,
    limits: StoreLimits,
    start: Instant,
    /// Part of the time since `start` that other plugins used.
    excluded: Duration,
    panic: Option<String>,
    memory: Option<Memory>,
    alloc: Option<TypedFunc<u32, u32>>,
}
struct Instance {
    store: Store<Ctx>,
    entry: TypedFunc<(u32, u32), u64>,
}

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut c = wasmtime::Config::new();
        c.epoch_interruption(true).max_wasm_stack(STACK_LIMIT);
        let e = Engine::new(&c).expect("wasm engine");
        let ticker = e.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(20));
                ticker.increment_epoch();
            }
        });
        e
    })
}

impl Instance {
    fn new(wasm: &[u8]) -> Result<Self> {
        let module = Module::new(engine(), wasm).map_err(|e| anyhow!("not a working .wasm file: {e}"))?;
        if let Some(i) = module.imports().find(|i| i.module() != "gourd" || i.name() != "request") {
            bail!("it needs `{}::{}`, which plugins don't get. Is a dependency made for browsers?", i.module(), i.name());
        }
        let ctx = Ctx {
            plugin: 0,
            server: ServerPtr(std::ptr::null_mut()),
            limits: StoreLimitsBuilder::new().memory_size(MEMORY_LIMIT).table_elements(100_000).instances(1).memories(1).build(),
            start: Instant::now(),
            excluded: Duration::ZERO,
            panic: None,
            memory: None,
            alloc: None,
        };
        let mut store = Store::new(engine(), ctx);
        store.limiter(|c| &mut c.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|c| {
            let c = c.data();
            if c.start.elapsed().saturating_sub(c.excluded) > TIME_LIMIT {
                return Err(wasmtime::Error::msg(format!("it took longer than {} seconds, maybe an endless loop", TIME_LIMIT.as_secs())));
            }
            Ok(UpdateDeadline::Continue(1))
        });
        let mut linker = Linker::new(engine());
        linker.func_wrap("gourd", "request", request).map_err(from_wasm)?;
        let i = linker.instantiate(&mut store, &module).map_err(from_wasm)?;
        let not_ours = |_| anyhow!("it isn't a Gourd plugin (is `#[plugin]` missing?)");
        let abi = i.get_typed_func::<(), u32>(&mut store, "gourd_abi").map_err(not_ours)?.call(&mut store, ()).map_err(from_wasm)?;
        ensure!(
            abi == types::ABI,
            "it was built for {} version of Gourd. Update gourd-plugin with `cargo update` and build it again",
            if abi < types::ABI { "an older" } else { "a newer" }
        );
        let alloc = i.get_typed_func(&mut store, "gourd_alloc").map_err(not_ours)?;
        let entry = i.get_typed_func(&mut store, "gourd_call").map_err(not_ours)?;
        store.data_mut().memory = Some(i.get_export(&mut store, "memory").and_then(Extern::into_memory).context("it exports no memory")?);
        store.data_mut().alloc = Some(alloc);
        Ok(Self { store, entry })
    }

    fn call(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let c = self.store.data_mut();
        (c.start, c.excluded, c.panic) = (Instant::now(), Duration::ZERO, None);
        let (memory, alloc) = (c.memory.context("no memory")?, c.alloc.clone().context("no alloc")?);
        let mut run = || -> wasmtime::Result<Vec<u8>> {
            let ptr = alloc.call(&mut self.store, input.len() as u32)?;
            memory.write(&mut self.store, ptr as usize, input)?;
            let r = self.entry.call(&mut self.store, (ptr, input.len() as u32))?;
            let (ptr, len) = ((r >> 32) as usize, r as u32 as usize);
            let data = memory.data(&self.store).get(ptr..ptr + len).ok_or_else(|| wasmtime::Error::msg("bad answer"))?;
            Ok(data.to_vec())
        };
        run().map_err(|e| match self.store.data_mut().panic.take() {
            Some(p) => anyhow!(p),
            None => from_wasm(e),
        })
    }
}
/// The part of a wasm error that tells plugin authors something.
fn from_wasm(e: wasmtime::Error) -> anyhow::Error {
    match e.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::StackOverflow) => anyhow!("a function calls itself without end"),
        Some(wasmtime::Trap::UnreachableCodeReached) => anyhow!("it gave up (out of memory?)"),
        _ => anyhow!("{}", e.root_cause()),
    }
}

/// The host function: reads a request from the plugin's memory, answers into a buffer it allocates.
fn request(mut caller: Caller<'_, Ctx>, ptr: u32, len: u32) -> wasmtime::Result<u64> {
    let c = caller.data();
    let (plugin, server) = (c.plugin, c.server.0);
    let (Some(memory), Some(alloc)) = (c.memory, c.alloc.clone()) else { return Err(wasmtime::Error::msg("called too early")) };
    let input = memory.data(&caller).get(ptr as usize..ptr as usize + len as usize).ok_or_else(|| wasmtime::Error::msg("bad request"))?.to_vec();
    // SAFETY: `call_instance` set the pointer from its `&mut Server`, which it doesn't touch until the wasm call is over,
    // and this function never runs outside such a call.
    let Some(s) = (unsafe { server.as_mut() }) else { return Err(wasmtime::Error::msg("called too early")) };
    let before = s.plugins.spent;
    let out = match decode::<types::Request>(&input) {
        Ok(types::Request::Log(4, reason)) => {
            caller.data_mut().panic = Some(reason);
            encode(&Ok::<_, String>(()))
        }
        Ok(r) => api::answer(s, plugin, r).unwrap_or_else(|e| encode(&Err::<(), _>(e))),
        Err(e) => encode(&Err::<(), _>(format!("the server doesn't understand this: {e}"))),
    };
    caller.data_mut().excluded += s.plugins.spent - before;
    let p = alloc.call(&mut caller, out.len() as u32)?;
    memory.write(&mut caller, p as usize, &out)?;
    Ok((p as u64) << 32 | out.len() as u64)
}

fn call_instance(s: &mut Server, i: &mut Instance, input: &[u8]) -> Result<Vec<u8>> {
    let (start, spent) = (Instant::now(), s.plugins.spent);
    s.plugins.depth += 1;
    i.store.data_mut().server = ServerPtr(s);
    let r = i.call(input);
    i.store.data_mut().server = ServerPtr(std::ptr::null_mut());
    s.plugins.depth -= 1;
    s.plugins.spent = spent + start.elapsed();
    r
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
    /// `(name, version, error)` of all plugins.
    pub fn status(&self) -> Vec<(String, String, Option<String>)> {
        self.list.iter().map(|p| (p.info.name.clone(), p.info.version.clone(), p.error.clone())).collect()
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
        slot.chain = q.chain;
        match call(s, id, &q.call) {
            Ok(out) => {
                if let Some(src) = q.source {
                    show_error(s, src, &out);
                }
            }
            Err(CallError::Busy) => {
                if let Some(slot) = s.plugins.slot(id) {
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
    if chain <= MAX_CHAIN && slot.queue.len() < 10_000 {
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
        let mut i = 0;
        while let Some(id) = s.plugins.listeners.get(kind as usize).and_then(|l| l.get(i)).copied() {
            i += 1;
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

/// Lets plugins refuse a click before the inventory code sees it.
pub fn allow_click(s: &mut Server, player: EntityId, mut r: Reader) -> Result<bool> {
    if s.plugins.listeners.get(EventKind::InventoryClick as usize).is_none_or(Vec::is_empty) {
        return Ok(true);
    }
    let (_window, _state, slot, button) = (r.varint()?, r.varint()?, r.i16()? as i32, r.i8()? as i32);
    Ok(s.allowed(Event::InventoryClick { player, slot, button, cancelled: false }))
}

// ---- commands ----

fn register_command(s: &mut Server, plugin: PluginId, id: u32, spec: CommandSpec) -> Result<(), String> {
    if spec.name == "plugin" || spec.name == "plugins" {
        return Err(format!("/{} belongs to the server", spec.name));
    }
    if let Some(p) = s.plugins.list.iter().find(|p| p.commands.contains(&spec.name)) {
        return Err(format!("the command /{} is already taken by {}", spec.name, p.info.name));
    }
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
                let n = load_dir(s);
                Ok(format!("Reloaded {n} plugins"))
            }
        };
        s.resend_commands();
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
/// Loads or reloads everything in the folder and unloads what is no longer there. Returns how many work.
fn load_dir(s: &mut Server) -> usize {
    match store::Permissions::open(&s.config.plugin_dir) {
        Ok(p) => s.plugins.permissions = p,
        Err(e) => tracing::error!("{e:#}"),
    }
    let files = wasm_files(&s.config.plugin_dir);
    let gone: Vec<PluginId> = s.plugins.list.iter().filter(|p| !files.contains(&p.path)).map(|p| p.id).collect();
    gone.into_iter().for_each(|id| unload(s, id));
    for f in &files {
        if let Err(e) = load(s, f) {
            tracing::error!("could not load {}: {e:#}", f.display());
        }
    }
    s.plugins.list.iter().filter(|p| p.error.is_none()).count()
}

/// Loads a plugin file. A plugin with the same name or file is replaced, but only if the new one looks fine.
pub fn load(s: &mut Server, path: &Path) -> Result<String> {
    if let Some(t) = modified(path) {
        s.plugins.files.insert(path.into(), t);
    }
    let wasm = std::fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
    load_bytes(s, path, &wasm)
}
/// Same for a plugin in memory; `path` only identifies it.
pub fn load_bytes(s: &mut Server, path: &Path, wasm: &[u8]) -> Result<String> {
    let mut instance = Box::new(Instance::new(wasm)?);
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
    let old: Vec<PluginId> = s.plugins.list.iter().filter(|p| p.path == path || p.info.name.eq_ignore_ascii_case(&name)).map(|p| p.id).collect();
    old.into_iter().for_each(|id| unload(s, id));
    let dir = if s.config.plugin_dir.is_empty() { None } else { Some(Path::new(&s.config.plugin_dir).join(&name)) };
    let store = store::Store::open(dir)?;

    s.plugins.last_id += 1;
    let id = s.plugins.last_id;
    instance.store.data_mut().plugin = id;
    s.plugins.list.push(Slot {
        id,
        path: path.into(),
        instance: Some(instance),
        error: None,
        queue: VecDeque::new(),
        chain: 0,
        subscribed: HashSet::new(),
        commands: vec![],
        services: vec![],
        store,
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

fn unload(s: &mut Server, id: PluginId) {
    let _ = call_and_drain(s, id, &encode(&Call::Stop));
    teardown(s, id);
    s.plugins.list.retain(|p| p.id != id);
    s.plugins.refresh_listeners();
}
/// Takes away everything a plugin added to the server.
fn teardown(s: &mut Server, id: PluginId) {
    let Some(slot) = s.plugins.slot(id) else { return };
    slot.queue.clear();
    slot.services.clear();
    slot.subscribed.clear();
    let commands = std::mem::take(&mut slot.commands);
    if let Err(e) = slot.store.flush() {
        tracing::error!("[{}] {e:#}", slot.info.name);
    }
    commands.iter().for_each(|c| s.commands.unregister(c));
    if !commands.is_empty() {
        s.resend_commands();
    }
    s.plugins.timers.retain(|k, _| k.0 != id);
    s.plugins.due.retain(|d| d.1 != id);
    s.plugins.refresh_listeners();
    ui::teardown(s, id);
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
        }
        notify(s, plugin, encode(&if timer == 0 { Call::Start } else { Call::Timer(timer, period > 0) }));
    }
    let waiting: Vec<PluginId> = s.plugins.list.iter().filter(|p| !p.queue.is_empty()).map(|p| p.id).collect();
    waiting.into_iter().for_each(|id| drain(s, id));
    fire(s, &mut Event::Tick);
    ui::tick(s);
    if now.is_multiple_of(600) {
        for p in &mut s.plugins.list {
            if let Err(e) = p.store.flush() {
                tracing::error!("[{}] {e:#}", p.info.name);
            }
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
                Err(e) => tracing::error!("could not load {}: {e:#}", f.display()),
            }
            s.resend_commands();
        }
    }
}
impl Server {
    fn broadcast_ops(&self, m: &str) {
        let t = Text::plain(m).color("gray");
        self.players.values().filter(|p| p.op_level > 0).for_each(|p| p.message(t.clone()));
    }
}

fn set_timer(s: &mut Server, plugin: PluginId, id: u32, delay: u32, period: u32) {
    let due = s.tick + delay.max(1) as u64;
    s.plugins.timers.insert((plugin, id), (due, period));
    s.plugins.due.insert((due, plugin, id));
}
fn cancel_timer(s: &mut Server, plugin: PluginId, id: u32) {
    if let Some((due, _)) = s.plugins.timers.remove(&(plugin, id)) {
        s.plugins.due.remove(&(due, plugin, id));
    }
}
