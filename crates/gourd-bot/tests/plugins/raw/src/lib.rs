//! Talks to the server without the API and breaks its rules in ways that need that.
use gourd_plugin_types::{ABI, ArgSpec, BarChange, Call, CommandSpec, EntityRef, PluginInfo, Request, decode_part, encode};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[link(wasm_import_module = "gourd")]
unsafe extern "C" {
    fn request(ptr: *const u8, len: usize) -> u64;
    fn io(ptr: *const u8, len: usize) -> u64;
}
fn ask(r: &Request) {
    let b = encode(r);
    // SAFETY: the server only reads.
    unsafe { request(b.as_ptr(), b.len()) };
}
fn say(what: &str) {
    ask(&Request::Broadcast(what.into()));
}

/// How often `gourd_alloc` asks for something itself, which makes the server call it again.
static NESTED: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
extern "C" fn gourd_abi() -> u32 {
    ABI
}
#[unsafe(no_mangle)]
extern "C" fn gourd_alloc(len: usize) -> *mut u8 {
    if NESTED.load(Relaxed) > 0 {
        NESTED.fetch_sub(1, Relaxed);
        ask(&Request::Tick);
    }
    // never given back
    Vec::leak(vec![0; len]).as_mut_ptr()
}
fn answer(v: Vec<u8>) -> u64 {
    let v = Vec::leak(v);
    (v.as_ptr() as u64) << 32 | v.len() as u64
}
fn command(id: u32, name: &str) -> Request {
    let what = ArgSpec { name: "what".into(), kind: gourd_plugin_types::ArgKind::Word, optional: true };
    Request::RegisterCommand(id, CommandSpec { name: name.into(), description: String::new(), level: 0, permission: None, args: vec![what] })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn gourd_call(ptr: *const u8, len: usize) -> u64 {
    // SAFETY: from the server, which got the buffer from `gourd_alloc`.
    let input = unsafe { std::slice::from_raw_parts(ptr, len) };
    let Ok((call, _)) = decode_part::<Call>(input) else { return 0 };
    match call {
        Call::Info => {
            let info = PluginInfo { name: "Raw".into(), version: "1".into(), description: String::new(), author: String::new(), priority: 0 };
            answer(encode(&info))
        }
        Call::Init(_) => {
            ask(&Request::CancelTimer(0));
            ask(&command(1, "raw"));
            0
        }
        Call::Command { args, .. } => {
            run(args.first().map_or("", |a| a));
            answer(encode(&Ok::<_, String>(())))
        }
        _ => 0,
    }
}
fn run(what: &str) {
    match what {
        // a setting that has a text, but no value
        "config" => ask(&Request::Config("{}".into(), vec![("missing".into(), "text".into())])),
        // SAFETY: none; the server has to notice.
        "pointers" => unsafe {
            io(std::ptr::null(), 0);
            request(8 as *const u8, u32::MAX as usize);
        },
        "garbage" => {
            for i in 0..3_000u32 {
                let bytes: Vec<u8> = (0..i % 40).map(|j| (i.wrapping_mul(2_654_435_761).rotate_left(j * 5) ^ j * 77) as u8).collect();
                // the first byte says what it is; 16 runs commands, and that could be /stop
                // SAFETY: the server only reads.
                unsafe {
                    io(bytes.as_ptr(), bytes.len());
                    if bytes.first().is_some_and(|b| ![0, 16].contains(b)) {
                        request(bytes.as_ptr(), bytes.len());
                    }
                }
            }
        }
        "alloc" => {
            NESTED.store(u32::MAX, Relaxed);
            ask(&Request::Tick);
        }
        "timers" => {
            for id in 0.. {
                ask(&Request::Timer { id, delay: 1 << 30, period: 0 });
            }
        }
        "bars" => {
            for id in 0.. {
                ask(&Request::Bar(id, BarChange::Create { title: "x".into() }));
            }
        }
        "player" => ask(&Request::Player(EntityRef { id: i32::MIN, uuid: u128::MAX })),
        "time" => ask(&Request::SetTime(u64::MAX)),
        "timer0" => ask(&Request::Timer { id: 0, delay: 1, period: 1 }),
        _ => say("what?"),
    }
    say(&format!("{what} done"));
}
