//! Builds real plugins and plays with them. Skipped if the wasm target of Rust isn't installed.
use gourd_bot::{Bot, TestServer};
use gourd_data::{item, packet::play_c2s as c2s, packet::play_s2c as s2c, state};
use gourd_protocol::{ItemStack, Packet, Reader};
use gourd_server::commands::Source;
use gourd_server::events::Event;
use gourd_server::plugins::cli;
use gourd_server::{Config, Server};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

const TARGET: &str = "wasm32-unknown-unknown";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}
fn scratch() -> PathBuf {
    repo().join("target/plugin-tests")
}
fn cargo_build(dir: &Path) {
    let out = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", TARGET])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", scratch())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    let warnings = String::from_utf8_lossy(&out.stderr).lines().filter(|l| l.starts_with("warning")).count();
    assert_eq!(warnings, 0, "{}", String::from_utf8_lossy(&out.stderr));
}
/// Builds everything once and returns the folder with the .wasm files.
fn built() -> Option<&'static Path> {
    static BUILT: OnceLock<Option<PathBuf>> = OnceLock::new();
    let dir = BUILT.get_or_init(|| {
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let lib = Command::new(rustc).args(["--print", "target-libdir", "--target", TARGET]).output().ok()?;
        if !Path::new(String::from_utf8_lossy(&lib.stdout).trim()).exists() {
            eprintln!("skipped, this needs: rustup target add {TARGET}");
            return None;
        }
        cargo_build(&repo().join("crates/gourd-bot/tests/plugins"));
        cargo_build(&repo().join("examples/plugins"));
        Some(scratch().join(TARGET).join("release"))
    });
    dir.as_deref()
}

/// A plugin folder of its own, deleted at the end.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str, plugins: &[&str]) -> Option<Self> {
        let dir = std::env::temp_dir().join(format!("gourd-plugins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = built()?;
        for p in plugins {
            std::fs::copy(from.join(format!("{p}.wasm")), dir.join(format!("{p}.wasm"))).unwrap();
        }
        Some(Self(dir))
    }
    fn config(&self) -> impl FnOnce(&mut Config) {
        let dir = self.0.to_string_lossy().into_owned();
        move |c| c.plugin_dir = dir
    }
    /// With commands that do what other parts of the server do.
    fn start(&self) -> TestServer {
        self.start_with(|_| {})
    }
    fn start_with(&self, change: impl FnOnce(&mut Config)) -> TestServer {
        let config = |c: &mut Config| {
            self.config()(c);
            change(c);
        };
        TestServer::with(config, |s| {
            native(s, "opme", |s, player| {
                s.players.get_mut(&player).unwrap().op_level = 4;
                s.resend_commands();
            });
            native(s, "boom", |s, _| {
                let dim = gourd_world::Dim::Overworld;
                gourd_server::combat::explode(s, dim, [8.0, -59.0, 8.0], 9.0, false, None);
                let there = s.block(dim, (8, -61, 8)) != state::AIR;
                s.broadcast_message(gourd_protocol::Text::plain(format!("still there {there}")));
            });
            native(s, "unop", |s, player| s.players.get_mut(&player).unwrap().op_level = 0);
            native(s, "hurt", |s, player| {
                let mut e = Event::Damage { target: player, source: None, amount: 3.0, cancelled: false };
                s.fire(&mut e);
                let Event::Damage { amount, .. } = e else { return };
                s.broadcast_message(gourd_protocol::Text::plain(format!("hurt for {amount}")));
            });
            // clicks slot 4, then slot 0 of whatever menu is open; ids are small
            native(s, "clickmenu", |s, player| {
                for slot in [4, 0] {
                    for menu in (1..4u64).flat_map(|p| (1..60).map(move |m| p << 32 | m)) {
                        s.fire(&mut Event::MenuClick { player, menu, slot, button: 0 });
                    }
                }
            });
        })
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn native(s: &mut Server, name: &str, f: impl Fn(&mut Server, i32) + Send + Sync + 'static) {
    let run = move |s: &mut Server, source: Source, _: Vec<String>| {
        if let Source::Player(p) = source {
            f(s, p)
        }
    };
    s.commands.register_dynamic(name.into(), String::new(), 0, vec![], Arc::new(run));
}
/// Runs `/t <what>` and waits for "<what> ok"; a failed check shows up in the panic message.
fn probe(b: &mut Bot, what: &str) {
    b.command(&format!("t {what}"));
    say(b, &format!("{what} ok"));
}
#[track_caller]
fn say(b: &mut Bot, text: &str) {
    if let Err(e) = b.wait_message(text) {
        let chat =
            b.log.iter().filter(|p| p.0 == s2c::SYSTEM_CHAT).map(|p| format!("{:?}", gourd_protocol::Nbt::read_network(&mut Reader::new(&p.1))));
        panic!("no {text:?} ({e}); chat was {:#?}", chat.collect::<Vec<_>>());
    }
}
#[track_caller]
fn silent(b: &mut Bot, text: &str) {
    b.log.clear();
    b.idle(400).unwrap();
    assert!(!b.log.iter().any(|p| p.0 == s2c::SYSTEM_CHAT && String::from_utf8_lossy(&p.1).contains(text)), "{text} was said");
}

#[test]
fn events_and_commands() {
    let Some(f) = Folder::new("events", &["probe"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    say(&mut a, "private ");
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    say(&mut a, "hi Bob");

    b.chat("a bad word");
    say(&mut a, "a good word");
    b.chat("loud");
    say(&mut a, "SHOUTS");
    b.chat("secret");
    silent(&mut a, "secret");

    a.creative_set(36, ItemStack::new(item::STONE, 1));
    a.click_block((2, -61, 2), 1);
    say(&mut a, "placed stone at 2 -60 2");
    a.dig(0, (2, -60, 2), 1);
    say(&mut a, "broke stone");
    a.creative_set(36, ItemStack::new(item::TNT, 1));
    a.click_block((3, -61, 3), 1);
    // cancelled: the client gets its air back
    assert_eq!(a.wait_block((3, -60, 3)).unwrap(), state::AIR);

    a.command("t sum 20 22");
    say(&mut a, "sum 42");
    a.command("t ok some more words");
    say(&mut a, "ok some more words");
    a.command("alias");
    say(&mut a, "ok from alias");
    a.command("t fail");
    say(&mut a, "wrong");
    a.command("unop"); // some test servers make everyone an operator
    a.command("vip");
    say(&mut a, "permission");
    a.command("t grant");
    a.command("vip");
    say(&mut a, "very important");

    // stricter rules of subcommands count although others of /t are open
    for (what, answer) in [("admin", "admin only"), ("special", "special only")] {
        a.log.clear();
        a.command(&format!("t {what}"));
        say(&mut a, "permission");
        a.command("opme");
        a.command(&format!("t {what}"));
        say(&mut a, answer);
        a.command("unop");
    }

    b.chat("kickme");
    say(&mut a, "bye Bob");
    assert!(b.idle(2000).unwrap_err().to_string().contains("as you wish"));
}

#[test]
fn everything_a_plugin_can_do() {
    let Some(f) = Folder::new("api", &["probe"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    for what in ["world", "items", "player"] {
        probe(&mut a, what);
    }
    a.command("t timers");
    for m in ["count 2", "after", "three", "count 1", "count 0"] {
        // in any order
        if !a.log.iter().any(|p| String::from_utf8_lossy(&p.1).contains(m)) {
            say(&mut a, m);
        }
    }
    silent(&mut a, "never");

    a.command("t menu");
    say(&mut a, "menu open");
    a.command("clickmenu");
    say(&mut a, "picked diamond");
    say(&mut a, "picked dirt");
}

#[test]
fn screens() {
    let Some(f) = Folder::new("ui", &["probe"]) else { return };
    let mut s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("t ui");
    let has = |d: &[u8], t: &str| String::from_utf8_lossy(d).contains(t);
    a.wait_for(|id, d| (id == s2c::SET_TITLE_TEXT && has(d, "Title")).then_some(())).unwrap();
    a.wait_for(|id, d| (id == s2c::SET_ACTION_BAR_TEXT && has(d, "bar text")).then_some(())).unwrap();
    a.wait(s2c::SET_OBJECTIVE).unwrap();
    a.wait(s2c::SET_DISPLAY_OBJECTIVE).unwrap();
    // three lines, then only the difference
    for line in ["first", "second", "third", "SECOND"] {
        let d = a.wait(s2c::SET_SCORE).unwrap();
        assert!(has(&d, line), "{line}");
    }
    assert!(has(&a.wait(s2c::RESET_SCORE).unwrap(), "line2"));
    a.wait(s2c::TAB_LIST).unwrap();
    a.wait_for(|id, d| (id == s2c::PLAYER_INFO_UPDATE && has(d, "Boss")).then_some(())).unwrap();
    say(&mut a, "run_command");
    say(&mut a, "&cnot red");
    // bars are updated at the end of the tick
    assert!(has(&a.wait(s2c::BOSS_EVENT).unwrap(), "Dragon"));
    // someone who comes later sees the bar too
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    assert!(b.log.iter().any(|(id, d)| *id == s2c::BOSS_EVENT && has(d, "Dragon")) || has(&b.wait(s2c::BOSS_EVENT).unwrap(), "Dragon"));
    // and everything goes away with the plugin
    drop(b);
    a.log.clear();
    let t = std::thread::spawn(move || s.stop());
    while a.read(std::time::Duration::from_secs(5)).map(|p| a.log.push(p)).is_ok() {}
    t.join().unwrap();
    let last = |id: i32| a.log.iter().any(|p| p.0 == id);
    assert!(last(s2c::BOSS_EVENT) && last(s2c::SET_OBJECTIVE) && last(s2c::TAB_LIST));
}

#[test]
fn events_of_events() {
    let Some(f) = Folder::new("nested", &["probe", "other"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    b.command("hurt");
    say(&mut a, "damage 3 depth 1");
    say(&mut a, "hurt for 6");
    // Caused by the plugin itself: its handler runs afterwards and can't change the damage.
    b.command("t own");
    say(&mut a, "hurt for 3");
    say(&mut a, "own done");
    say(&mut a, "damage 3 depth 1");
    // messages back and forth between two plugins
    a.command("t ping");
    for n in [1, 3, 5] {
        say(&mut a, &format!("pong {n}"));
    }
    silent(&mut a, "pong");
    // The one who kicks gets the quit event later, the other plugin at once.
    b.command("t kick");
    say(&mut a, "other saw Bob leave");
    say(&mut a, "kicked Bob online false");
    say(&mut a, "bye Bob");

    probe(&mut a, "services");
    // `other` crashed in there
    a.command("plugins");
    say(&mut a, "on purpose");
    a.command("t sum 1 2");
    say(&mut a, "sum 3");
}

/// A plugin may kick the player of any event while the server is in the middle of it.
#[test]
fn kicked_in_any_event() {
    let Some(f) = Folder::new("kick", &["probe"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    type Act = fn(&mut Bot);
    let acts: [(&str, Act); 14] = [
        ("chat", |b| b.chat("hi")),
        ("command", |b| b.command("t ok")),
        ("move", |b| b.move_to([1.5, -60.0, 1.5], true)),
        ("break", |b| b.dig(0, (1, -61, 1), 1)),
        ("place", |b| b.click_block((2, -61, 2), 1)),
        ("click", |b| b.click_block((2, -61, 2), 1)),
        ("hit", |b| b.dig(0, (1, -61, 1), 1)),
        ("use", |b| b.use_item()),
        ("swing", |b| b.send(Packet::new(c2s::PUNCH))),
        ("drop", |b| b.dig(4, (0, 0, 0), 0)),
        ("window", |b| b.send(Packet::new(c2s::CONTAINER_CLICK).varint(0).varint(0).i16(36).u8(0).varint(0).varint(0).bool(false))),
        ("sneak", |b| b.send(Packet::new(c2s::PLAYER_INPUT).u8(32))),
        ("fly", |b| b.send(Packet::new(c2s::PLAYER_ABILITIES).u8(2))),
        ("hotbar", |b| b.send(Packet::new(c2s::SET_CARRIED_ITEM).u16(3))),
    ];
    for (event, act) in acts {
        let mut b = Bot::join(s.addr, "Bob").unwrap();
        b.creative_set(36, ItemStack::new(item::STONE, 5));
        b.command(&format!("t trap {event}"));
        say(&mut b, "trap set");
        act(&mut b);
        let e = b.idle(3000).expect_err(event).to_string();
        assert!(e.contains("trapped"), "{event}: {e}");
        say(&mut a, "bye Bob");
    }
    // while leaving and while joining
    let b = Bot::join(s.addr, "Bob").unwrap();
    a.command("t trap quit");
    say(&mut a, "trap set");
    drop(b);
    say(&mut a, "bye Bob");
    a.command("t trap join");
    say(&mut a, "trap set");
    let _ = Bot::join(s.addr, "Bob").map(|mut b| b.idle(500));
    say(&mut a, "bye Bob");
    // taking the item that is being dropped doesn't double it
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    b.creative_set(36, ItemStack::new(item::STONE, 5));
    a.command("t trap take");
    say(&mut a, "trap set");
    a.log.clear();
    b.dig(4, (0, 0, 0), 0);
    a.idle(300).unwrap();
    assert!(!a.log.iter().any(|p| p.0 == s2c::ADD_ENTITY && Reader::new(&p.1).varint().unwrap() != b.entity_id));
}

#[test]
fn mistakes_stop_only_the_plugin() {
    let Some(f) = Folder::new("crash", &["probe", "other"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("opme");
    for (what, reason) in [("panic", "there was nothing"), ("loop", "endless loop"), ("memory", "memory"), ("deep", "calls itself")] {
        a.command(&format!("t {what}"));
        say(&mut a, reason);
        a.command("other");
        say(&mut a, "other is here");
        a.command("t ok");
        silent(&mut a, "ok ");
        a.command("plugin reload Probe");
        say(&mut a, "Reloaded Probe");
        a.command("t ok again");
        say(&mut a, "ok again");
    }
}

#[test]
fn reload_and_saved_data() {
    let Some(f) = Folder::new("reload", &["probe", "homes"]) else { return };
    let config = f.0.join("Probe/config.toml");
    let start = || f.start_with(|c| c.plugin_auto_reload = true);
    let s = start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("opme");
    a.command("t config");
    say(&mut a, "default greeting 3");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("# Said by /t config.") && text.contains("greeting"), "{text}");
    std::fs::write(&config, "greeting = \"from the owner\"\nlimit = \"many\"\n").unwrap();
    // asked for by the plugin itself, while it runs
    a.command("t reload");
    say(&mut a, "probe stops");
    a.command("t config");
    say(&mut a, "from the owner 3");

    a.move_to([4.5, -60.0, 2.5], true);
    a.command("sethome base");
    say(&mut a, "is set");
    a.command("plugin unload Homes");
    say(&mut a, "Unloaded Homes");
    a.command("plugin load homes");
    say(&mut a, "Loaded Homes");
    a.command("homes");
    say(&mut a, "base");
    a.command("plugin load hommes");
    say(&mut a, "there is no hommes.wasm");

    // a new file is noticed, a broken one changes nothing
    std::fs::copy(built().unwrap().join("other.wasm"), f.0.join("other.wasm")).unwrap();
    say(&mut a, "Reloaded Other");
    std::fs::write(f.0.join("other.wasm"), b"garbage").unwrap();
    a.idle(2500).unwrap();
    a.command("other");
    say(&mut a, "other is here");
    drop(a);
    drop(s);

    std::fs::remove_file(f.0.join("other.wasm")).unwrap();
    let s = start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.move_to([9.5, -60.0, 9.5], true);
    a.command("home base");
    let x = a.wait_for(|id, d| (id == s2c::PLAYER_POSITION).then(|| Reader::new(&d[1..]).f64().unwrap())).unwrap();
    assert_eq!(x, 4.5);
}

#[test]
fn examples_run() {
    let all = ["hello", "homes", "kits", "magic_items", "regions", "spleef", "welcome"];
    let Some(f) = Folder::new("examples", &all) else { return };
    std::fs::create_dir_all(f.0.join("Spleef")).unwrap();
    std::fs::write(f.0.join("Spleef/config.toml"), "wait = 1\n").unwrap();
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.wait_for(|id, d| (id == s2c::SET_SCORE && String::from_utf8_lossy(d).contains("Online")).then_some(())).unwrap();
    a.command("plugins");
    say(&mut a, "Plugins (7)");
    a.command("hello");
    say(&mut a, "Hello, Alice!");

    // regions: Alice protects, Bob can't build
    a.creative_set(36, ItemStack::new(item::GOLDEN_AXE, 1));
    a.dig(0, (0, -61, 0), 1);
    say(&mut a, "First corner: 0 -61 0");
    a.click_block((2, -61, 2), 1);
    say(&mut a, "Second corner: 2 -61 2");
    a.command("unop");
    a.command("region create home");
    say(&mut a, "permission");
    a.command("opme");
    a.command("region create home");
    say(&mut a, "is yours now");
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    b.command("unop");
    b.dig(0, (1, -61, 1), 1);
    b.wait_for(|id, d| (id == s2c::SET_ACTION_BAR_TEXT && String::from_utf8_lossy(d).contains("protected")).then_some(())).unwrap();
    b.dig(0, (1, -61, 3), 1);
    assert_eq!(a.wait_block((1, -61, 3)).unwrap(), state::AIR);

    // spleef: two players, one falls
    a.command("spleef");
    b.command("spleef");
    a.wait(s2c::SET_TITLE_TEXT).unwrap();
    a.wait_for(|id, d| (id == s2c::BOSS_EVENT && String::from_utf8_lossy(d).contains("Spleef")).then_some(())).unwrap();
    a.wait_for(|id, d| (id == s2c::SET_SCORE && String::from_utf8_lossy(d).contains("Still in")).then_some(())).unwrap();
    b.idle(500).unwrap();
    let [x, y, z] = b.pos;
    assert!(y > 200.0, "{y}");
    for i in 1..6 {
        b.move_to([x, y - i as f64, z], false);
    }
    say(&mut a, "Alice won spleef");
    a.command("spleef top");
    say(&mut a, "1 wins");
}

#[test]
fn project_from_template_builds() {
    if built().is_none() {
        return;
    }
    let base = std::env::temp_dir().join(format!("gourd-template-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let project = base.join("My First Plugin");
    cli::new_plugin(&project.to_string_lossy(), Some(&repo())).unwrap();
    let project = base.join("my-first-plugin");
    // what the author would do
    let wasm = cli::build_plugin(&project, &base.join("plugins")).unwrap();
    assert_eq!(wasm.file_name().unwrap(), "my_first_plugin.wasm");
    let s = TestServer::start(|c| c.plugin_dir = base.join("plugins").to_string_lossy().into());
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("hello you");
    say(&mut a, "Hello, you!");
    // tab completion knows the arguments
    a.send(Packet::new(c2s::COMMAND_SUGGESTION).varint(1).string("/hel"));
    drop(a);
    drop(s);
    std::fs::remove_dir_all(base).unwrap();
}

/// Every example in the guide must compile as it is written there.
#[test]
fn guide_compiles() {
    if built().is_none() {
        return;
    }
    let guide = std::fs::read_to_string(repo().join("docs/PLUGINS.md")).unwrap();
    let mut code = String::from("#![allow(unused)]\nuse gourd_plugin::*;\n");
    let mut line = 1;
    for (i, part) in guide.split("```").enumerate() {
        if let Some(rust) = part.strip_prefix("rust\n").filter(|_| i % 2 == 1) {
            if rust.contains("#[plugin") {
                // only one real plugin fits in a file
                let main = rust.split("#[plugin").nth(1).unwrap().split_once('\n').unwrap().1;
                code += &format!("mod line_{line} {{ {} {main} }}\n", rust.split("#[plugin").next().unwrap());
            } else {
                code += &format!("fn line_{line}(server: &mut Setup, player: Player) -> Result {{\n{rust}\nOk(()) }}\n");
            }
        }
        line += part.matches('\n').count();
    }
    assert!(code.matches("fn line_").count() > 40);
    let base = scratch().join("guide");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    cli::new_plugin(&base.join("snippets").to_string_lossy(), Some(&repo())).unwrap();
    std::fs::write(base.join("snippets/src/lib.rs"), code + "#[plugin]\nfn main(_: &mut Setup) {}\n").unwrap();
    cargo_build(&base.join("snippets"));
}

/// With a window on the client instead of made-up events.
#[test]
fn menus_in_a_window() {
    let Some(f) = Folder::new("window", &["probe", "kits"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let open = |b: &mut Bot| Reader::new(&b.wait(s2c::OPEN_SCREEN).unwrap()).varint().unwrap();
    let click = |b: &mut Bot, window: i32, slot: i16| {
        b.send(Packet::new(c2s::CONTAINER_CLICK).varint(window).varint(0).i16(slot).u8(0).varint(0).varint(0).bool(false));
    };
    a.command("t menu");
    let first = open(&mut a);
    click(&mut a, first, 4);
    say(&mut a, "picked diamond");
    let second = open(&mut a);
    click(&mut a, second, 0);
    say(&mut a, "picked dirt");
    a.command("kit");
    let kits = open(&mut a);
    click(&mut a, kits, 13);
    a.wait(s2c::CONTAINER_CLOSE).unwrap();
    say(&mut a, "archer");
    // a menu goes away with its plugin
    a.command("shop");
    open(&mut a);
    a.command("opme");
    a.command("plugin unload Kits");
    a.wait(s2c::CONTAINER_CLOSE).unwrap();
    say(&mut a, "Unloaded Kits");
}

#[test]
fn survival_through_a_plugin() {
    let Some(f) = Folder::new("survival", &["probe"]) else { return };
    let s = f.start();
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("t survive");
    let mut wanted = vec!["survive ok", "explosion 2", "arrow hit false", "pickup dirt", "pickup diamond"];
    while !wanted.is_empty() {
        let line = a.wait_for(|id, d| (id == s2c::SYSTEM_CHAT).then(|| String::from_utf8_lossy(d).into_owned()));
        let line = line.unwrap_or_else(|e| panic!("{e}, missing {wanted:?}"));
        assert!(!line.contains("FAILED"), "{line}");
        wanted.retain(|w| !line.contains(w));
    }
    // one that isn't the plugin's own can be cancelled
    a.command("boom");
    say(&mut a, "explosion 9");
    say(&mut a, "still there true");
    a.command("t die");
    say(&mut a, "death of Alice");
    a.send(Packet::new(c2s::CLIENT_COMMAND).varint(0));
    a.wait(s2c::RESPAWN).unwrap();
    a.wait(s2c::PLAYER_POSITION).unwrap();
    assert_eq!(a.pos[0], 20.5);
}
