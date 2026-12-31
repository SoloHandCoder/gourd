//! Talks to the server and keeps the plugin's handlers. Everything unsafe in this crate is in this file.
//!
//! The server never calls a plugin while that plugin is already running, so handlers are never entered twice.
use crate::events::{Event, dispatch};
use crate::{Error, Player, Result};
use gourd_plugin_types::{ArgSpec, Call, EntityRef, EventKind, Io, PluginInfo, Request, Wake, decode, decode_part, encode, encode_into};
use serde::de::DeserializeOwned;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::panic::Location;
use std::rc::Rc;

pub use gourd_plugin_types::ABI;

/// Made by `#[plugin]`.
pub struct Plugin {
    pub name: &'static str,
    pub version: &'static str,
    pub description: &'static str,
    pub author: &'static str,
    pub priority: i32,
    pub main: fn(&mut crate::Setup),
}

pub(crate) struct EventHandler {
    pub id: u32,
    pub f: Box<dyn FnMut(&mut dyn Any) -> Result>,
    pub at: &'static Location<'static>,
}
pub(crate) type CommandHandler = Box<dyn FnMut(&mut crate::Ctx) -> Result>;
pub(crate) type Action = Box<dyn FnMut() -> Result>;

/// One way to use a command: `team create <name>` and `team leave` are two variants of `team`.
pub(crate) struct Variant {
    pub pattern: String,
    pub literals: Vec<String>,
    pub args: Vec<ArgSpec>,
    pub level: i32,
    pub permission: Option<String>,
    pub handler: CommandHandler,
    pub suggest: Vec<(String, crate::command::Suggester)>,
}
pub(crate) struct Registered {
    pub variants: Vec<Variant>,
    /// Several variants share this command, so arguments must be split again.
    pub grouped: bool,
}

/// A handler that may replace or remove itself while it runs.
pub(crate) struct Slot<F: ?Sized>(Rc<RefCell<Option<Box<F>>>>);
impl<F: ?Sized> Clone for Slot<F> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<F: ?Sized> Default for Slot<F> {
    fn default() -> Self {
        Self(Rc::default())
    }
}
impl<F: ?Sized> Slot<F> {
    pub fn new(f: Box<F>) -> Self {
        Self(Rc::new(RefCell::new(Some(f))))
    }
    pub fn set(&self, f: Box<F>) {
        *self.0.borrow_mut() = Some(f);
    }
    pub fn run<R>(&self, call: impl FnOnce(&mut F) -> R) -> Option<R> {
        let mut f = self.0.borrow_mut().take()?;
        let r = call(&mut f);
        self.0.borrow_mut().get_or_insert(f);
        Some(r)
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    pub events: HashMap<u8, Vec<EventHandler>>,
    pub commands: HashMap<u32, Registered>,
    pub timers: HashMap<u32, Action>,
    pub menus: HashMap<Player, (u32, crate::Menu)>,
    pub services: HashMap<String, Box<dyn FnMut(&str) -> Result<String>>>,
    pub messages: Vec<(String, Box<dyn FnMut(&str) -> Result>)>,
    pub start: Vec<Action>,
    pub stop: Vec<Action>,
    /// Forget a player who left.
    pub forget: Vec<Box<dyn Fn(Player)>>,
    pub last_id: u32,
    /// Event handlers and commands that were removed, maybe by themselves.
    pub removed: HashSet<u32>,
    /// The command that runs right now.
    pub running: u32,
    pub running_event: Option<u8>,
    pub net: crate::net::Handlers,
    pub channels: HashMap<String, Slot<dyn FnMut(Player, &[u8]) -> Result>>,
    pub connecting: crate::channel::Handlers,
    pub worker: crate::worker::Handlers,
    pub tabs: HashMap<u32, Box<dyn FnMut(&mut crate::Tab) -> Result>>,
}
thread_local! {
    pub(crate) static RT: RefCell<Runtime> = RefCell::default();
    pub(crate) static CURRENT_TIMER: Cell<u32> = const { Cell::new(0) };
    static SUBSCRIBED: RefCell<HashSet<u8>> = RefCell::default();
    static OUT: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
}
pub(crate) fn rt<R>(f: impl FnOnce(&mut Runtime) -> R) -> R {
    RT.with_borrow_mut(f)
}
pub(crate) fn new_id() -> u32 {
    rt(|r| {
        r.last_id += 1;
        r.last_id
    })
}
pub(crate) fn subscribe(kind: EventKind) {
    if SUBSCRIBED.with_borrow_mut(|s| s.insert(kind as u8)) {
        act(Request::Subscribe(kind as u8));
    }
}
/// Takes out a handler, also while it runs.
pub(crate) fn unlisten(kind: EventKind, id: u32) {
    let last = rt(|r| {
        let running = r.running_event == Some(kind as u8);
        let list = r.events.entry(kind as u8).or_default();
        let before = list.len();
        list.retain(|h| h.id != id);
        if running && list.len() == before {
            r.removed.insert(id);
        }
        // while they run, `run_event` finds out
        !running && list.is_empty()
    });
    if last {
        unsubscribe(kind);
    }
}
fn unsubscribe(kind: EventKind) {
    // needed to forget players
    if kind != EventKind::Quit && SUBSCRIBED.with_borrow_mut(|s| s.remove(&(kind as u8))) {
        act(Request::Unsubscribe(kind as u8));
    }
}

#[cfg(target_arch = "wasm32")]
fn send(bytes: &[u8]) -> Vec<u8> {
    #[link(wasm_import_module = "gourd")]
    unsafe extern "C" {
        fn request(ptr: *const u8, len: usize) -> u64;
    }
    // SAFETY: the server reads `bytes` during the call and answers with a buffer it got from `gourd_alloc`.
    unsafe {
        let r = request(bytes.as_ptr(), bytes.len());
        take((r >> 32) as usize as *mut u8, r as u32 as usize)
    }
}
#[cfg(target_arch = "wasm32")]
fn raw_io(bytes: &[u8]) -> u64 {
    #[link(wasm_import_module = "gourd")]
    unsafe extern "C" {
        fn io(ptr: *const u8, len: usize) -> u64;
    }
    // SAFETY: the server reads `bytes` during the call.
    unsafe { io(bytes.as_ptr(), bytes.len()) }
}
#[cfg(not(target_arch = "wasm32"))]
fn raw_io(_: &[u8]) -> u64 {
    send(&[]).len() as u64
}
/// The answer of [`Io::Clock`], which is only a number.
pub(crate) fn clock() -> u64 {
    raw_io(&encode(&Io::Clock))
}
/// Asks for something that works in every part of a plugin.
pub(crate) fn io(r: &Io) -> Result<Vec<u8>, String> {
    // the buffer is used again: this is how packets are sent
    thread_local!(static BUFFER: Cell<Vec<u8>> = const { Cell::new(vec![]) });
    let b = encode_into(r, BUFFER.take());
    let out = raw_io(&b);
    BUFFER.set(b);
    if out == 0 {
        return Ok(vec![]);
    }
    // SAFETY: an answer other than 0 is a buffer the server got from `gourd_alloc`.
    let mut out = unsafe { take((out >> 32) as usize as *mut u8, out as u32 as usize) };
    let failed = out.first() != Some(&0);
    out.drain(..1.min(out.len()));
    if failed { Err(String::from_utf8_lossy(&out).into_owned()) } else { Ok(out) }
}
pub(crate) fn io_as<T: DeserializeOwned>(r: &Io) -> Result<T, String> {
    decode(&io(r)?)
}

/// A function of this plugin as a number that every copy of it understands.
pub(crate) fn number_of(f: *const ()) -> u32 {
    f as usize as u32
}
/// Starts a worker: decodes the input and runs the function behind `f`.
pub(crate) type Entry = fn(f: u32, input: &[u8]) -> Result;
pub(crate) fn worker_entry<I: DeserializeOwned, R: crate::Outcome>(f: u32, input: &[u8]) -> Result {
    let input = decode::<I>(input)?;
    // SAFETY: `f` was made by `number_of` from a function of this type, see `start_worker`; both are from the same module.
    let f = unsafe { std::mem::transmute::<*const (), fn(crate::Worker, I) -> R>(f as usize as *const ()) };
    f(crate::Worker::new(), input).into_result()
}
pub(crate) fn start_worker<I: DeserializeOwned, R: crate::Outcome>(f: fn(crate::Worker, I) -> R, input: &[u8]) -> Result<u32, String> {
    let entry: Entry = worker_entry::<I, R>;
    io_as(&Io::StartWorker { entry: number_of(entry as *const ()), f: number_of(f as *const ()), input })
}
#[cfg(not(target_arch = "wasm32"))]
fn send(_: &[u8]) -> Vec<u8> {
    panic!("this only works inside a Gourd server; build the plugin with `cargo build --release --target wasm32-unknown-unknown`")
}

/// Buffer the server writes into before a call.
pub fn alloc(len: usize) -> *mut u8 {
    let b = vec![0u8; len].into_boxed_slice();
    Box::into_raw(b) as *mut u8
}
/// # Safety
/// `ptr` must come from [`alloc`] with the same length, and must not be used again.
unsafe fn take(ptr: *mut u8, len: usize) -> Vec<u8> {
    unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) }.into_vec()
}

/// Asks the server for something.
pub(crate) fn request<T: DeserializeOwned>(r: &Request) -> Result<T, String> {
    decode::<Result<T, String>>(&send(&encode(r)))?
}
/// Asks for something that can only fail through a mistake in the plugin, which is logged with its line number.
#[track_caller]
pub(crate) fn ask<T: DeserializeOwned + Default>(r: Request) -> T {
    // no closure: it would hide the caller's line
    match request(&r) {
        Ok(v) => v,
        Err(e) => {
            mistake(&e);
            T::default()
        }
    }
}
#[track_caller]
pub(crate) fn act(r: Request) {
    ask::<()>(r)
}
#[track_caller]
pub(crate) fn mistake(e: &str) {
    log(0, &format!("{}: {e}", Location::caller()));
}
pub(crate) fn log(level: u8, text: &str) {
    let _ = request::<()>(&Request::Log(level, text.to_owned()));
}

/// Called by the code `#[plugin]` makes, for every call of the server.
///
/// # Safety
/// `ptr` must come from [`alloc`] with this `len` and not be used again.
pub unsafe fn entry(plugin: &'static Plugin, ptr: *mut u8, len: usize) -> u64 {
    // SAFETY: promised by the caller.
    let input = unsafe { take(ptr, len) };
    let out = decode_part::<Call>(&input).map(|(c, rest)| handle(plugin, c, rest)).unwrap_or_default();
    // kept until the next call so the server can read it
    OUT.with_borrow_mut(|o| {
        *o = out;
        (o.as_ptr() as u64) << 32 | o.len() as u64
    })
}

fn on_panic() {
    std::panic::set_hook(Box::new(|p| {
        let at = p.location().map_or(String::new(), |l| format!(" at {l}"));
        log(4, &format!("panicked{at}: {}", p.payload_as_str().unwrap_or("unknown reason")));
    }));
}

pub(crate) fn report(what: &str, r: Result) {
    if let Err(e) = r {
        log(0, &format!("{what}: {}", e.message()));
    }
}

fn handle(plugin: &'static Plugin, call: Call, rest: &[u8]) -> Vec<u8> {
    match call {
        Call::Info => {
            return encode(&PluginInfo {
                name: plugin.name.into(),
                version: plugin.version.into(),
                description: plugin.description.into(),
                author: plugin.author.into(),
                priority: plugin.priority,
            });
        }
        Call::Init(seed) => {
            on_panic();
            crate::util::seed(seed);
            let mut setup = crate::Setup::default();
            (plugin.main)(&mut setup);
            setup.finish();
        }
        Call::Start => run_all(|r| &mut r.start, "on_start"),
        Call::Stop => run_all(|r| &mut r.stop, "on_stop"),
        Call::Event(kind) => return dispatch(kind, rest),
        Call::Command { id, player, args } => {
            let done = with_command(id, |c| crate::command::run(c, player.map(player_of), args));
            return encode(&done.unwrap_or_else(|| Err("this command is already running".into())).map_err(|e| e.message().to_owned()));
        }
        Call::Suggest { id, player, words } => {
            return encode(&with_command(id, |c| crate::command::suggest(c, player.map(player_of), &words)).flatten());
        }
        Call::Timer(id, again) => timer(id, again),
        Call::MenuClick { player, id, slot, button } => {
            let menu = rt(|r| r.menus.get(&player_of(player)).filter(|m| m.0 == id).map(|m| m.1.clone()));
            if let Some(m) = menu {
                report("menu click", m.clicked(player_of(player), slot, button));
            }
        }
        Call::MenuClosed { player, id } => {
            let p = player_of(player);
            let menu = rt(|r| if r.menus.get(&p).is_some_and(|m| m.0 == id) { r.menus.remove(&p) } else { None });
            if let Some((_, m)) = menu {
                report("menu close", m.closed(p));
            }
        }
        Call::Message { name, json, .. } => {
            let mut list = rt(|r| std::mem::take(&mut r.messages));
            for (n, f) in &mut list {
                if *n == name {
                    report(&format!("message {name}"), f(&json));
                }
            }
            rt(|r| r.messages = list);
        }
        Call::Service { name, json } => {
            let r = match rt(|r| r.services.remove(&name)) {
                Some(mut f) => {
                    let r = f(&json);
                    rt(|r| r.services.insert(name, f));
                    r.map_err(|e| e.message().to_owned())
                }
                None => Err(format!("no service {name}")),
            };
            return encode(&r);
        }
        Call::Wake => {
            rt(|r| r.net.done.clear());
            let (mut rest, mut i) = (rest, 0);
            while !rest.is_empty() {
                let Ok((w, after)) = decode_part::<Wake>(rest) else { break };
                wake(w, i);
                (rest, i) = (after, i + 1);
            }
        }
        Call::InitWorker { id, seed, entry, f, translator: _ } => {
            on_panic();
            crate::util::seed(seed);
            rt(|r| r.worker.id = id);
            // SAFETY: made by `number_of` from an `Entry`, in a copy of this module.
            let entry = unsafe { std::mem::transmute::<*const (), Entry>(entry as usize as *const ()) };
            return encode(&entry(f, rest).map_err(|e| e.message().to_owned()));
        }
        Call::Payload { player, channel } => {
            if let Some(h) = rt(|r| r.channels.get(&channel).cloned()) {
                h.run(|f| report(&format!("channel {channel}"), f(player_of(player), rest)));
            }
        }
        Call::LauncherTab(id, input) => {
            let Some(mut f) = rt(|r| r.tabs.remove(&id)) else { return vec![] };
            let view = crate::launcher::show(&mut f, input);
            rt(|r| r.tabs.insert(id, f));
            return encode(&view);
        }
        Call::Connecting(info) => crate::channel::connecting(info),
        Call::ConnectingPayload { id, channel } => crate::channel::connecting_payload(id, &channel, rest),
    }
    vec![]
}
fn timer(id: u32, again: bool) {
    if let Some(mut f) = rt(|r| r.timers.remove(&id)) {
        CURRENT_TIMER.set(id);
        report("timer", f());
        // cancelling the running timer clears it
        if CURRENT_TIMER.replace(0) == id && again {
            rt(|r| r.timers.insert(id, f));
        }
    }
}
/// `i` is the position in the batch.
fn wake(w: Wake, i: u32) {
    match w {
        Wake::Timer(id, again) => timer(id, again),
        Wake::Message { from, data } => crate::worker::message(from, data),
        Wake::Restarted(id) => crate::worker::restarted(id),
        Wake::ClientOpen { .. } | Wake::ClientPacket { .. } | Wake::ClientClosed(_) => crate::translator::wake(w, i),
        w => crate::net::wake(w),
    }
}
pub(crate) fn player_of(e: EntityRef) -> Player {
    Player(crate::Entity(e))
}

fn run_all(list: fn(&mut Runtime) -> &mut Vec<Action>, what: &str) {
    for mut f in rt(|r| std::mem::take(list(r))) {
        report(what, f());
    }
}

/// Runs all handlers of one event on its encoded struct. Returns the struct if it changed.
pub(crate) fn run_event<E: Event>(input: &[u8]) -> Vec<u8> {
    let kind = E::KIND as u8;
    let Ok(mut e) = decode::<E>(input) else { return vec![] };
    let mut list = rt(|r| {
        r.running_event = Some(kind);
        r.events.remove(&kind).unwrap_or_default()
    });
    for h in &mut list {
        if rt(|r| r.removed.contains(&h.id)) {
            continue;
        }
        report(&format!("event handler at {}", h.at), (h.f)(&mut e));
        if e.is_cancelled() {
            break;
        }
    }
    let last = rt(|r| {
        // handlers may have come and gone while these ran
        r.running_event = None;
        if !r.removed.is_empty() {
            list.retain(|h| !r.removed.remove(&h.id));
        }
        let new = r.events.entry(kind).or_default();
        list.append(new);
        *new = list;
        new.is_empty()
    });
    if last {
        unsubscribe(E::KIND);
    }
    if E::KIND == EventKind::Quit
        && let Some(q) = (&e as &dyn Any).downcast_ref::<crate::QuitEvent>()
    {
        rt(|r| {
            r.menus.remove(&q.player);
            r.forget.iter().for_each(|f| f(q.player));
        });
    }
    let out = encode(&e);
    if out == input { vec![] } else { out }
}

/// Takes a command out while its code runs.
fn with_command<T>(id: u32, f: impl FnOnce(&mut Registered) -> T) -> Option<T> {
    let mut cmd = rt(|r| r.commands.remove(&id))?;
    rt(|r| r.running = id);
    let result = f(&mut cmd);
    rt(|r| {
        r.running = 0;
        if !r.removed.remove(&id) {
            r.commands.insert(id, cmd);
        }
    });
    Some(result)
}

#[doc(hidden)]
pub fn finish_main(r: impl crate::Outcome) {
    if let Err(e) = r.into_result() {
        panic!("{}", e.message());
    }
}

/// Used by the `config!` macro.
pub fn load_config<T: serde::Serialize + DeserializeOwned + Default>(docs: &[(&str, &str)]) -> &'static T {
    use serde_json::Value;
    let default = T::default();
    let defaults = serde_json::to_value(&default).expect("a config must be plain data");
    let docs = docs.iter().map(|(k, d)| (k.to_string(), d.to_string())).collect();
    let config = match request::<String>(&Request::Config(defaults.to_string(), docs)) {
        Ok(json) => {
            let user: Value = serde_json::from_str(&json).unwrap_or_default();
            serde_json::from_value(user.clone()).unwrap_or_else(|_| {
                // find the settings to blame, and use everything else
                let mut good = defaults;
                for (k, v) in user.as_object().into_iter().flatten() {
                    let old = good[k].clone();
                    good[k] = v.clone();
                    if let Err(e) = serde_json::from_value::<T>(good.clone()) {
                        log(1, &format!("config.toml: `{k}` is wrong ({e}), using the default: {old}"));
                        good[k] = old;
                    }
                }
                serde_json::from_value(good).unwrap_or(default)
            })
        }
        Err(e) => {
            log(0, &e);
            default
        }
    };
    Box::leak(Box::new(config))
}

pub(crate) fn from_json<T: DeserializeOwned>(json: &str) -> Result<T> {
    serde_json::from_str(json).map_err(Error::from)
}
pub(crate) fn to_json<T: serde::Serialize + ?Sized>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| panic!("this can't be saved: {e}"))
}
