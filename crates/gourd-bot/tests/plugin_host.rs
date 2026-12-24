//! Files, workers, sockets, payloads, virtual players and translators of plugins, with real plugins.
use gourd_bot::{Bot, Client, TestServer};
use gourd_data::packet::{play_c2s as c2s, play_s2c as s2c};
use gourd_protocol::{Nbt, Packet, Reader};
use gourd_server::Config;
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::time::{Duration, Instant};

mod wasm;
use wasm::Folder;

fn allow(plugin: &str, toml: &str) -> impl Fn(&mut Config) {
    let (plugin, grant) = (plugin.to_owned(), toml.parse::<toml::Table>().unwrap());
    move |c| drop(c.plugins.insert(plugin.clone(), grant.clone().into()))
}
fn host(name: &str, config: &str, grant: &str) -> Option<(Folder, TestServer)> {
    let f = Folder::new(name, &["host"])?;
    std::fs::create_dir_all(f.0.join("host")).unwrap();
    std::fs::write(f.0.join("host/config.toml"), config).unwrap();
    let s = TestServer::start(|c| {
        f.config()(c);
        allow("Host", grant)(c);
    });
    Some((f, s))
}
/// Runs a command and waits for a message.
#[track_caller]
fn ask(b: &mut Bot, command: &str, answer: &str) {
    b.command(command);
    say(b, answer);
}
#[track_caller]
fn say(b: &mut Bot, text: &str) {
    if let Err(e) = b.wait_message(text) {
        panic!("{e:#}");
    }
}
/// The port that a worker of `host` announces.
fn port(b: &mut Bot) -> u16 {
    b.wait_for(|id, d| {
        let text = (id == s2c::SYSTEM_CHAT).then(|| format!("{:?}", Nbt::read_network(&mut Reader::new(d))))?;
        text.split_once("port ")?.1.split_once('!')?.0.parse().ok()
    })
    .unwrap()
}
fn echo_client(port: u16) -> UdpSocket {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s
}
fn payload(channel: &str, data: &[u8]) -> Packet {
    Packet::new(c2s::CUSTOM_PAYLOAD).string(channel).bytes(data)
}

#[test]
fn files_commands_events() {
    let Some((f, s)) = host("files", "", "") else { return };
    // links that lead out of the folder
    #[cfg(unix)]
    {
        let secret = f.0.join("outside");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(&secret, f.0.join("host/link")).unwrap();
        std::os::unix::fs::symlink(secret.join("secret.txt"), f.0.join("host/link.txt")).unwrap();
    }
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    for what in ["files", "crypto", "registry", "refused", "clock", "performance", "offline"] {
        ask(&mut a, &format!("h {what}"), &format!("{what} ok"));
    }
    #[cfg(unix)]
    assert_eq!(std::fs::read_dir(f.0.join("outside")).unwrap().count(), 1);
    // no plugins/Host next to plugins/host
    assert!(!f.0.join("Host").exists() || f.0.join("Host/scripts").exists() == f.0.join("host/scripts").exists());

    ask(&mut a, "fresh 1", "unknown.command");
    a.log.clear();
    ask(&mut a, "h commands", "commands ok");
    let tree =
        |b: &mut Bot, name: &str| b.wait_for(|id, d| (id == s2c::COMMANDS).then(|| d.windows(name.len()).any(|w| w == name.as_bytes()))).unwrap();
    assert!(a.log.iter().any(|p| p.0 == s2c::COMMANDS && p.1.windows(5).any(|w| w == b"fresh")) || tree(&mut a, "fresh"));
    ask(&mut a, "fresh 1", "fresh 1");
    ask(&mut a, "fr 2", "fresh 2");
    ask(&mut a, "list", "our list");
    ask(&mut a, "gone", "all gone");
    assert!(!tree(&mut a, "fresh"));
    ask(&mut a, "gone", "unknown.command");
    ask(&mut a, "fr 1", "unknown.command");
    ask(&mut a, "list", "Alice"); // the server's own again

    ask(&mut a, "h events", "events ok");
    for i in 1..=3 {
        a.chat("hi");
        say(&mut a, &format!("handler {i}"));
    }
    a.chat("nobody cancels this");
    say(&mut a, "nobody cancels this");
}

#[test]
fn workers() {
    let Some((_f, s)) = host("workers", "", "") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    ask(&mut a, "w echo", "1000000 bytes back, sum 1000000");
    ask(&mut a, "w touch", "0 players seen");
    ask(&mut a, "w panic", "restarted 1");
    // two seconds of an endless loop, and the game goes on
    a.command("w hang");
    let start = Instant::now();
    ask(&mut a, "h clock", "clock ok");
    assert!(start.elapsed() < Duration::from_millis(1000), "{:?}", start.elapsed());
    say(&mut a, "restarted 2");
    a.command("w flood");
    say(&mut a, "message 0.");
    say(&mut a, "message 499.");
    // stopping doesn't wait for a loop
    a.command("w hang");
    let start = Instant::now();
    ask(&mut a, "plugin reload host", "Reloaded Host");
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    for i in 1..=4 {
        ask(&mut a, "w panic", &format!("restarted {i}"));
    }
    ask(&mut a, "w panic", "crashed again and again");
    ask(&mut a, "plugin reload host", "Reloaded Host");
    ask(&mut a, "w echo", "bytes back");
}

#[test]
fn nothing_without_permission() {
    let Some((f, s)) = host("refused", "", "connect = [\"*\"]\nlisten = [\"tcp:1-10\"]") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    for what in ["udp", "any", "tcp", "player", "spoof"] {
        ask(&mut a, &format!("w try {what}"), "doesn't allow");
    }
    // everything on the internet is allowed, but this computer isn't on the internet
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    for host in ["127.0.0.1", "localhost"] {
        ask(&mut a, &format!("w try {host}:{}", l.local_addr().unwrap().port()), "in your own network");
    }
    l.set_nonblocking(true).unwrap();
    assert!(l.accept().is_err());
    // a socket that is open still sends to nobody who didn't ask
    drop((s, f));
    let Some((f, s)) = host("spoof", "", "listen = [\"udp:0\"]") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    ask(&mut a, "w try spoof", "can only answer");
    std::fs::write(f.0.join("host/config.toml"), "translate = true").unwrap();
    ask(&mut a, "plugin reload host", "doesn't allow");
}

#[test]
fn web_and_tcp() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in l.incoming().map_while(Result::ok) {
            let mut b = [0; 4096];
            let mut text = String::new();
            while !text.contains("\r\n\r\n") || text.contains("POST") && !text.ends_with("ping") {
                let n = c.read(&mut b).unwrap();
                text += &String::from_utf8_lossy(&b[..n]);
            }
            let body = if text.to_lowercase().contains("x-test: 1") { "pong" } else { "" };
            let head = if text.contains("/redirect") { "302 Found\r\nLocation: http://127.0.0.1:1/" } else { "200 OK" };
            let _ = write!(c, "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let grant = format!("connect = [\"127.0.0.1:{port}\", \"127.0.0.1:20000-60000\"]");
    // ranges are only for listening
    let Some((f, s)) = host("web", &format!("url = \"http://127.0.0.1:{port}\""), &grant) else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("h fetch");
    say(&mut a, "answer 200 pong");
    // a redirect doesn't lead further than the plugin may go
    say(&mut a, "no: ");
    drop((s, f));

    let Some((_f, s)) = host("tcp", "", "connect = [\"127.0.0.1\"]\nlisten = [\"tcp:0\"]") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    // the listener is asked for "tcp:0" and connecting to any port of this computer is allowed
    ask(&mut a, "w tcp", "tcp 3000 \\\"\\\"");
}

#[test]
fn udp() {
    let Some((_f, s)) = host("udp", "udp = true", "listen = [\"udp:0\"]") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let p = port(&mut a);
    let c = echo_client(p);
    let mut times = vec![];
    for i in 0..500u32 {
        let start = Instant::now();
        c.send(&i.to_be_bytes()).unwrap();
        let mut b = [0; 100];
        assert_eq!(c.recv(&mut b).unwrap(), 4);
        assert_eq!(b[..4], i.to_be_bytes());
        times.push(start.elapsed());
        std::thread::sleep(Duration::from_millis(1));
    }
    times.sort();
    println!("UDP echo through a worker: median {:?}, 99% {:?}, worst {:?}", times[250], times[495], times[499]);
    assert!(times[250] < Duration::from_millis(10), "a packet must not wait for a tick");
    c.send(b"waiting").unwrap();
    let mut b = [0; 100];
    let n = c.recv(&mut b).unwrap();
    let waiting: u32 = std::str::from_utf8(&b[..n]).unwrap().parse().unwrap();
    assert!((1..10).contains(&waiting), "{waiting}");

    // someone floods the port for two seconds: the game goes on, and so does the port
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        t.spawn(|| {
            let f = echo_client(p);
            let mut n = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                n += f.send(&[0; 1200]).is_ok() as u64;
            }
            println!("flooded with {n} packets");
        });
        let end = Instant::now() + Duration::from_secs(2);
        let mut worst = Duration::ZERO;
        while Instant::now() < end {
            let start = Instant::now();
            ask(&mut a, "h clock", "clock ok");
            worst = worst.max(start.elapsed());
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        println!("slowest command during the flood: {worst:?}");
        assert!(worst < Duration::from_secs(1));
    });
    let answered = (0..50).any(|_| {
        c.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        c.send(b"still there?").unwrap();
        c.recv(&mut [0; 100]).is_ok()
    });
    assert!(answered);

    // a crash or reload closes the port
    a.command("w panic");
    say(&mut a, "restarted 1");
    a.log.clear();
    port(&mut a);
    ask(&mut a, "plugin unload host", "Unloaded Host");
    let free = UdpSocket::bind(("127.0.0.1", p));
    assert!(free.is_ok(), "{free:?}");
    drop(free);
    let c = echo_client(p);
    c.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    assert!(c.send(b"x").is_err() || c.recv(&mut [0; 10]).is_err());
}

#[test]
fn payloads() {
    let Some((f, s)) = host("payloads", "", "") else { return };
    let fabric = || Client {
        payloads: vec![("minecraft:brand", b"\x06fabric".to_vec()), ("minecraft:register", b"host:echo\0other:one".to_vec())],
        ..Client::default()
    };
    let mut a = Bot::join_with(s.addr, "Alice", fabric()).unwrap();
    a.send(payload("host:echo", b"12345"));
    say(&mut a, "got 5 bytes from fabric true");
    let d = a.log.iter().find(|p| p.0 == s2c::CUSTOM_PAYLOAD && p.1.ends_with(b"12345"));
    assert!(d.is_some() || a.wait(s2c::CUSTOM_PAYLOAD).unwrap().ends_with(b"host:echo12345"));
    a.send(payload("minecraft:unregister", b"host:echo"));
    a.send(payload("host:echo", b"1"));
    say(&mut a, "got 1 bytes from fabric false");
    a.send(payload("unknown:channel", &[0; 30_000]));
    ask(&mut a, "h clock", "clock ok");
    // too large for the protocol
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    b.send(payload("host:echo", &[0; 40_000]));
    assert!(b.idle(5000).is_err());

    // the configuration phase
    std::fs::write(f.0.join("host/config.toml"), "hold = true").unwrap();
    ask(&mut a, "plugin reload host", "Reloaded Host");
    let seen = std::sync::Mutex::new(vec![]);
    let answer = |channel: &str, data: &[u8]| {
        seen.lock().unwrap().push((channel.to_owned(), data.to_vec()));
        (channel == "host:hold").then(|| if data == b"Carl" { b"yes".to_vec() } else { b"no".to_vec() })
    };
    let mut c = Bot::join_with(s.addr, "Carl", Client { answer: &answer, ..fabric() }).unwrap();
    ask(&mut c, "h clock", "clock ok");
    let seen_now = std::mem::take(&mut *seen.lock().unwrap());
    // brand first, then the channels of all plugins, as Fabric expects
    assert_eq!(seen_now[0], ("minecraft:brand".into(), b"\x05Gourd".to_vec()));
    assert_eq!(seen_now[1], ("minecraft:register".into(), b"host:echo\0host:hold".to_vec()));
    assert_eq!(seen_now[2], ("host:hold".into(), b"Carl".to_vec()));
    let e = Bot::join_with(s.addr, "Dave", Client { answer: &answer, ..Client::default() }).err().unwrap();
    assert!(e.to_string().contains("disconnected during configuration"), "{e}");
    // without the plugin nobody holds them
    ask(&mut a, "plugin unload host", "Unloaded Host");
    Bot::join(s.addr, "Erin").unwrap();
}

#[test]
fn virtual_players() {
    let Some((_f, s)) = host("virtual", "", "virtual_players = true") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.command("w guest Eve");
    // like everyone else: message, list entry with skin, entity
    a.wait_for(|id, d| (id == s2c::PLAYER_INFO_UPDATE && d.windows(3).any(|w| w == b"Eve") && d.windows(3).any(|w| w == b"abc")).then_some(()))
        .unwrap();
    a.wait(s2c::ADD_ENTITY).unwrap();
    // two players with one name would confuse every command
    a.command("w guest Alice");
    say(&mut a, "guest was kicked");
    say(&mut a, "guest closed");
    ask(&mut a, "kick Eve", "guest was kicked");
    say(&mut a, "guest closed");
    // whitelist and bans count for them too
    ask(&mut a, "ban Eve", "Banned Eve");
    a.command("w guest Eve");
    say(&mut a, "guest was kicked");
    ask(&mut a, "pardon Eve", "Unbanned Eve");
    // nobody is left behind by a crash or a reload
    a.command("w guest Eve");
    say(&mut a, "Eve");
    a.command("w panic");
    a.wait(s2c::PLAYER_INFO_REMOVE).unwrap();
    a.command("w guest Eve");
    a.wait(s2c::ADD_ENTITY).unwrap();
    a.command("plugin reload host");
    a.wait(s2c::PLAYER_INFO_REMOVE).unwrap();
    ask(&mut a, "h clock", "clock ok");
}

const SHIFTED: i32 = 1000;
fn other(protocol: i32) -> Client<'static> {
    Client { protocol, shift: SHIFTED, ..Client::default() }
}
#[test]
fn translators() {
    let Some((_f, s)) = host("translate", "translate = true", "translate = true") else { return };
    // the made-up versions join, one with the login of 26.4 and one with that before
    let mut a = Bot::join_with(s.addr, "Alice", other(900)).unwrap();
    let mut b = Bot::join_with(s.addr, "Bob", other(700)).unwrap();
    let mut n = Bot::join(s.addr, "Native").unwrap();
    let status: serde_json::Value = serde_json::from_str(&Bot::status_with(s.addr, other(700)).unwrap()).unwrap();
    assert_eq!(status["version"]["protocol"], 700);
    assert!(Bot::status(s.addr).unwrap().contains(&gourd_data::PROTOCOL.to_string()));
    // no translator for this one
    let e = Bot::join_with(s.addr, "Carl", Client { protocol: 901, ..Client::default() }).err().unwrap();
    assert!(e.to_string().contains("outdated_server"), "{e}");
    // chunks arrive whole
    for x in [&mut a, &mut b] {
        ask(x, "h clock", "clock ok");
        x.chat("hello from another version");
        say(&mut n, "hello from another version");
    }
    // dropped, and one made into two
    a.command("drop");
    a.command("twice");
    for _ in 0..2 {
        n.wait_message("twice").unwrap();
    }
    assert!(!a.log.iter().any(|p| p.0 == s2c::SYSTEM_CHAT && String::from_utf8_lossy(&p.1).contains("drop")));
    // an error ends one connection, a crash those of one worker, and new ones work
    a.command("error");
    assert!(a.idle(5000).is_err());
    ask(&mut b, "h clock", "clock ok");
    b.command("crash");
    assert!(b.idle(5000).is_err());
    let mut b = Bot::join_with(s.addr, "Bob", other(700)).unwrap();
    ask(&mut b, "h clock", "clock ok");
    ask(&mut n, "h clock", "clock ok");
    // the translator is still there for the goodbye
    n.command("plugin unload host");
    let e = b.idle(5000).unwrap_err();
    assert!(e.to_string().contains("was stopped"), "{e}");
    say(&mut n, "Unloaded Host");
    assert!(Bot::join_with(s.addr, "Bob", other(700)).is_err());
}

#[test]
fn translated_accounts() {
    let Some(f) = Folder::new("accounts", &["host"]) else { return };
    std::fs::create_dir_all(f.0.join("Host")).unwrap();
    std::fs::write(f.0.join("Host/config.toml"), "translate = true").unwrap();
    let (url, sessions) = gourd_bot::mock_services();
    let s = TestServer::start(|c| {
        f.config()(c);
        allow("Host", "translate = true")(c);
        c.online_mode = true;
        c.prevent_proxy_connections = true;
        c.discovery_url = url;
    });
    let announce = |id: &str| sessions.send(id.into()).unwrap();
    for protocol in [700, 900] {
        let mut a = Bot::join_with(s.addr, "Tester", Client { announce: &announce, ..other(protocol) }).unwrap();
        ask(&mut a, "h online", "online ok");
    }
    let e = Bot::join_with(s.addr, "Tester", Client { announce: &|_| sessions.send("another".into()).unwrap(), ..other(700) }).err().unwrap();
    assert!(e.to_string().contains("unverified_username"), "{e}");
}

/// The examples for all of this, one after the other.
#[test]
fn examples() {
    let all = ["texts", "udp_echo", "mod_hello", "guests", "other_version", "news"];
    let Some(f) = Folder::new("host-examples", &all) else { return };
    let s = TestServer::start(|c| {
        f.config()(c);
        // the port is a fixed one here, so take one that is free now
        let port = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        std::fs::create_dir_all(f.0.join("UDP Echo")).unwrap();
        std::fs::write(f.0.join("UDP Echo/config.toml"), format!("port = {port}")).unwrap();
        allow("UDP Echo", &format!("listen = [\"udp:{port}\"]"))(c);
        allow("Guests", "virtual_players = true")(c);
        allow("Other Version", "translate = true")(c);
    });
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    say(&mut a, "Be nice");
    ask(&mut a, "rules", "No cheating");
    std::fs::write(f.0.join("Texts/shop.txt"), "&aOpen on Sundays").unwrap();
    ask(&mut a, "texts reload", "There are 2 texts");
    ask(&mut a, "shop", "Open on Sundays");
    std::fs::remove_file(f.0.join("Texts/shop.txt")).unwrap();
    ask(&mut a, "texts reload", "There are 1 texts");
    ask(&mut a, "shop", "unknown.command");

    let port = std::fs::read_to_string(f.0.join("UDP Echo/config.toml")).unwrap().split_once("port = ").unwrap().1.trim().parse().unwrap();
    let c = echo_client(port);
    c.send(b"hello").unwrap();
    assert_eq!(c.recv(&mut [0; 100]).unwrap(), 5);
    // told twice a second
    let told = (0..20).any(|_| {
        a.command("echo");
        let text = |d: &[u8]| Some(String::from_utf8_lossy(d).into_owned()).filter(|t| t.contains("packets came back"));
        let done = a.wait_for(|id, d| (id == s2c::SYSTEM_CHAT).then(|| text(d))?).unwrap().contains("1 packets");
        std::thread::sleep(Duration::from_millis(100));
        done
    });
    assert!(told);

    a.send(payload("hello:world", &Packet::new(7).buf));
    say(&mut a, "You use version 7 of the mod");
    ask(&mut a, "client Alice", "doesn't have the mod");

    a.command("guest add Gerda");
    a.wait(s2c::ADD_ENTITY).unwrap();
    a.command("guest remove Gerda");
    a.wait(s2c::PLAYER_INFO_REMOVE).unwrap();

    let mut b = Bot::join_with(s.addr, "Bob", Client { protocol: 100_000, play_shift: 1, ..Client::default() }).unwrap();
    b.chat("from the future");
    say(&mut a, "from the future");
    say(&mut b, "from the future");
    ask(&mut a, "news", "doesn't allow");
}

/// `cargo test --release -p gourd-bot --test plugin_host -- --ignored --nocapture translator_cost`
#[test]
#[ignore = "measures"]
fn translator_cost() {
    const CLIENTS: usize = 50;
    let Some((f, s)) = host("cost", "translate = true", "translate = true") else { return };
    drop(s);
    let cpu = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let v: Vec<u64> = stat.rsplit_once(") ").unwrap().1.split(' ').skip(11).take(2).map(|n| n.parse().unwrap()).collect();
        Duration::from_millis((v[0] + v[1]) * 10)
    };
    for (plugins, translated) in [(false, false), (true, false), (true, true)].repeat(2) {
        let s = TestServer::start(|c| {
            if plugins {
                f.config()(c);
                allow("Host", "translate = true")(c);
            }
            (c.view_distance, c.world_type, c.max_players) = (10, "normal".into(), 100);
        });
        // the world is made only once, and stays loaded
        let mut first = Bot::join(s.addr, "First").unwrap();
        let load = |b: &mut Bot| {
            let (mut chunks, mut bytes, mut packets) = (0, 0, 0);
            while chunks < 280 {
                let (id, d) = b.read(Duration::from_secs(120)).unwrap();
                chunks += (id == s2c::LEVEL_CHUNK_WITH_LIGHT) as usize;
                (bytes, packets) = (bytes + d.len(), packets + 1);
            }
            (bytes, packets)
        };
        load(&mut first);
        std::thread::spawn(move || while first.idle(1000).is_ok() {});
        let (start, before) = (Instant::now(), cpu());
        let all: Vec<_> = (0..CLIENTS)
            .map(|i| {
                let addr = s.addr;
                std::thread::spawn(move || {
                    let kind = if translated { other(900) } else { Client::default() };
                    let mut b = Bot::join_with(addr, &format!("Bot{i}"), kind).unwrap();
                    (load(&mut b), start.elapsed())
                })
            })
            .collect();
        let done: Vec<_> = all.into_iter().map(|t| t.join().unwrap()).collect();
        let (time, cpu) = (start.elapsed(), cpu() - before);
        let bytes: usize = done.iter().map(|d| d.0.0).sum();
        let packets: usize = done.iter().map(|d| d.0.1).sum();
        println!(
            "translator installed: {plugins}, used: {translated}: {CLIENTS} clients have 280 chunks each after {time:?}, \
             {packets} packets, {} MB, {cpu:?} of processor time",
            bytes >> 20
        );
    }
}

#[test]
fn translations_and_foreign_eyes() {
    let Some((_f, s)) = host("translated", "", "listen = [\"udp:0\"]") else { return };
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    ask(&mut a, "h translated", "Bob asks: [yes]");
    ask(&mut a, "h translated", "mod.ask");
    let _b = Bot::join(s.addr, "Bob").unwrap();
    ask(&mut a, "h spectating", "own eyes");
    a.command("gamemode spectator");
    a.command("spectate Bob");
    ask(&mut a, "h spectating", "Bob");
    a.command("spectate");
    ask(&mut a, "h spectating", "own eyes");

    ask(&mut a, "w try here", "here worked");
    ask(&mut a, "w try elsewhere", "doesn't have that address");
}
