//! The sandbox: one running copy of a plugin's wasm, and the two functions it can call.
use super::workers::{Local, Shared};
use super::{PluginId, api, io};
use crate::server::Server;
use anyhow::{Context, Result, anyhow, bail, ensure};
use gourd_plugin_types::{self as types, decode, decode_part, encode};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wasmtime::{Caller, Engine, Extern, Linker, Memory, Module, ResourceLimiter, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, UpdateDeadline};

/// How long one call may work, without time spent in other plugins and with the disk.
const TIME_LIMIT: Duration = Duration::from_secs(2);
/// How much longer than that a call can take in all. The game waits for it, so it can't be endless.
const EXTRA_LIMIT: Duration = Duration::from_secs(8);
/// The same for the first call of a worker, which may have a lot to read.
pub const START_LIMIT: Duration = Duration::from_secs(30);
pub const MEMORY_LIMIT: usize = 128 << 20;
/// Native stack per running plugin. Times `MAX_DEPTH` this must fit in the 2 MB of a thread.
const STACK_LIMIT: usize = 256 << 10;

/// Lends the server to host functions. Null while the plugin isn't running, and always in workers.
struct ServerPtr(*mut Server);
// SAFETY: only used on the thread that runs the plugin, during a call, see `call_instance`.
unsafe impl Send for ServerPtr {}

pub struct Ctx {
    pub plugin: PluginId,
    server: ServerPtr,
    limits: Limits,
    start: Instant,
    /// [`work_time`] then.
    worked: Duration,
    limit: Duration,
    /// Part of the time since `start` that other plugins and the disk used.
    pub excluded: Duration,
    panic: Option<String>,
    memory: Option<Memory>,
    alloc: Option<TypedFunc<u32, u32>>,
    /// What the whole plugin has in common. Missing only while it is asked for its name.
    pub shared: Option<Arc<Shared>>,
    /// Which part of the plugin this is, and what only this one has.
    pub local: Local,
    /// Ends the current call soon.
    kill: Arc<AtomicBool>,
}
/// Memory of one instance, taken from what the whole plugin may have.
struct Limits {
    own: StoreLimits,
    pool: Pool,
    used: usize,
}
/// Bytes that all workers of a plugin have.
pub type Pool = Arc<AtomicUsize>;
const POOL: usize = 1 << 30;
impl ResourceLimiter for Limits {
    fn memory_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        let more = desired - current;
        if self.pool.load(Ordering::Relaxed) + more > POOL || !self.own.memory_growing(current, desired, maximum)? {
            return Ok(false);
        }
        self.pool.fetch_add(more, Ordering::Relaxed);
        self.used += more;
        Ok(true)
    }
    fn table_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        self.own.table_growing(current, desired, maximum)
    }
    fn instances(&self) -> usize {
        self.own.instances()
    }
    fn tables(&self) -> usize {
        self.own.tables()
    }
    fn memories(&self) -> usize {
        self.own.memories()
    }
}
impl Drop for Limits {
    fn drop(&mut self) {
        self.pool.fetch_sub(self.used, Ordering::Relaxed);
    }
}
pub struct Instance {
    pub store: Store<Ctx>,
    entry: TypedFunc<(u32, u32), u64>,
    budget: Budget,
}

/// Stops a plugin that takes most of the game's time with many calls, each of them short enough.
struct Budget {
    /// Time used beyond half of what passed.
    debt: Duration,
    since: Instant,
}
impl Budget {
    const MAX: Duration = Duration::from_secs(10);

    fn spend(&mut self, time: Duration) -> Result<()> {
        let passed = std::mem::replace(&mut self.since, Instant::now()).elapsed();
        self.debt = (self.debt + time).saturating_sub(passed / 2);
        ensure!(self.debt < Self::MAX, "it used nearly all the time of the game for a while. Do less at once, or move long work to a worker");
        Ok(())
    }
}

/// How long this thread has been working, without the time that it waited because the computer had other things to do: a
/// busy computer is no reason to turn a plugin off.
#[cfg(unix)]
fn work_time() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
#[cfg(not(unix))]
fn work_time() -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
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

/// Turns wasm into machine code. Slow the first time, but instances are quick to make afterwards. With `keep`, so is the
/// next start of the server.
pub fn compile(wasm: &[u8], keep: bool) -> Result<Module> {
    let new = || Module::new(engine(), wasm).map_err(|e| anyhow!("not a working .wasm file: {e}"));
    let module = if keep { super::compiled::cached(engine(), wasm, new)? } else { new()? };
    if let Some(i) = module.imports().find(|i| i.module() != "gourd" || !["request", "io"].contains(&i.name())) {
        if i.module() == "gourd" {
            bail!("it was built for a newer version of Gourd (it needs `{}`). Update the server", i.name());
        }
        bail!("it needs `{}::{}`, which plugins don't get. Is a dependency made for browsers?", i.module(), i.name());
    }
    Ok(module)
}

impl Instance {
    pub fn new(module: &Module, memory: usize, pool: Pool) -> Result<Self> {
        let own = StoreLimitsBuilder::new().memory_size(memory).table_elements(100_000).instances(1).memories(1).tables(4).build();
        let ctx = Ctx {
            plugin: 0,
            server: ServerPtr(std::ptr::null_mut()),
            limits: Limits { own, pool, used: 0 },
            start: Instant::now(),
            worked: work_time(),
            limit: TIME_LIMIT,
            excluded: Duration::ZERO,
            panic: None,
            memory: None,
            alloc: None,
            shared: None,
            local: Local::default(),
            kill: Default::default(),
        };
        let mut store = Store::new(engine(), ctx);
        store.limiter(|c| &mut c.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|c| {
            let c = c.data();
            if c.kill.load(Ordering::Relaxed) {
                return Err(wasmtime::Error::msg("it was stopped"));
            }
            let worked = work_time().saturating_sub(c.worked);
            if worked.saturating_sub(c.excluded) > c.limit || c.start.elapsed() > c.limit + EXTRA_LIMIT {
                return Err(wasmtime::Error::msg(format!("it took longer than {} seconds, maybe an endless loop", c.limit.as_secs())));
            }
            Ok(UpdateDeadline::Continue(1))
        });
        let mut linker = Linker::new(engine());
        linker.func_wrap("gourd", "request", request).map_err(from_wasm)?;
        linker.func_wrap("gourd", "io", fast).map_err(from_wasm)?;
        let i = linker.instantiate(&mut store, module).map_err(from_wasm)?;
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
        Ok(Self { store, entry, budget: Budget { debt: Duration::ZERO, since: Instant::now() } })
    }
    pub fn stop_with(&mut self, kill: Arc<AtomicBool>) {
        self.store.data_mut().kill = kill;
    }
    pub fn local(&mut self) -> &mut Local {
        &mut self.store.data_mut().local
    }

    pub fn call(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        self.call_within(input, TIME_LIMIT)
    }
    pub fn call_within(&mut self, input: &[u8], limit: Duration) -> Result<Vec<u8>> {
        let c = self.store.data_mut();
        (c.start, c.worked, c.limit, c.excluded, c.panic) = (Instant::now(), work_time(), limit, Duration::ZERO, None);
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

/// Copies an answer in two parts into a buffer the plugin allocates.
fn reply(caller: &mut Caller<'_, Ctx>, first: &[u8], rest: &[u8]) -> wasmtime::Result<u64> {
    let (Some(memory), Some(alloc)) = (caller.data().memory, caller.data().alloc.clone()) else {
        return Err(wasmtime::Error::msg("called too early"));
    };
    let len = first.len() + rest.len();
    let p = alloc.call(&mut *caller, len as u32)?;
    memory.write(&mut *caller, p as usize, first)?;
    memory.write(&mut *caller, p as usize + first.len(), rest)?;
    Ok((p as u64) << 32 | len as u64)
}

/// The host function for everything about the game: reads a [`types::Request`] from the plugin's memory.
fn request(mut caller: Caller<'_, Ctx>, ptr: u32, len: u32) -> wasmtime::Result<u64> {
    let c = caller.data();
    let (plugin, server) = (c.plugin, c.server.0);
    // while it is only asked for its name, nobody would clean up after it
    let Some(memory) = c.memory.filter(|_| c.shared.is_some()) else { return Err(wasmtime::Error::msg("called too early")) };
    let input = memory.data(&caller).get(ptr as usize..ptr as usize + len as usize).ok_or_else(|| wasmtime::Error::msg("bad request"))?.to_vec();
    let decoded = match decode::<types::Request>(&input) {
        Ok(types::Request::Log(4, reason)) => {
            caller.data_mut().panic = Some(reason);
            return reply(&mut caller, &encode(&Ok::<_, String>(())), &[]);
        }
        Ok(r) => r,
        Err(e) => return reply(&mut caller, &encode(&Err::<(), _>(format!("the server doesn't understand this: {e}"))), &[]),
    };
    if caller.data().local.id != types::MAIN {
        let out = io::worker_request(caller.data_mut(), decoded).unwrap_or_else(|e| encode(&Err::<(), _>(e)));
        return reply(&mut caller, &out, &[]);
    }
    // SAFETY: `call_instance` set the pointer from its `&mut Server`, which it doesn't touch until the wasm call is over,
    // and this function never runs outside such a call.
    let Some(s) = (unsafe { server.as_mut() }) else { return Err(wasmtime::Error::msg("called too early")) };
    let before = s.plugins.spent;
    let out = api::answer(s, plugin, decoded).unwrap_or_else(|e| encode(&Err::<(), _>(e)));
    caller.data_mut().excluded += s.plugins.spent - before;
    reply(&mut caller, &out, &[])
}

/// The host function for everything else, see [`types::Io`]. Works on the plugin's memory without copying it first.
fn fast(mut caller: Caller<'_, Ctx>, ptr: u32, len: u32) -> wasmtime::Result<u64> {
    let Some(memory) = caller.data().memory else { return Err(wasmtime::Error::msg("called too early")) };
    let (bytes, ctx) = memory.data_and_store_mut(&mut caller);
    let input = bytes.get(ptr as usize..ptr as usize + len as usize).ok_or_else(|| wasmtime::Error::msg("bad request"))?;
    let out = match decode_part::<types::Io>(input) {
        Ok((types::Io::Clock, _)) => return Ok(ctx.shared.as_ref().map_or(0, |s| s.env.start.elapsed().as_micros() as u64)),
        Ok((io, _)) => io::answer(ctx, io),
        Err(e) => Err(format!("the server doesn't understand this: {e}")),
    };
    match out {
        Ok(None) => Ok(0),
        Ok(Some(data)) => reply(&mut caller, &[0], &data),
        Err(e) => reply(&mut caller, &[1], e.as_bytes()),
    }
}

/// Runs the part of a plugin that sees the game.
pub fn call_instance(s: &mut Server, i: &mut Instance, input: &[u8]) -> Result<Vec<u8>> {
    let (start, spent) = (Instant::now(), s.plugins.spent);
    s.plugins.depth += 1;
    i.store.data_mut().server = ServerPtr(s);
    let r = i.call(input);
    i.store.data_mut().server = ServerPtr(std::ptr::null_mut());
    s.plugins.depth -= 1;
    let (all, others) = (start.elapsed(), s.plugins.spent - spent);
    s.plugins.spent = spent + all;
    i.budget.spend(all.saturating_sub(others))?;
    r
}
