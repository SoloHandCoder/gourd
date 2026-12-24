//! With the real server: `GOURD_TEST_SERVER=<path of gourd> cargo test --test real_server -- --ignored`
mod common;
use common::{Releases, folder};
use gourd_launcher::install::{Folder, Installed, install_server};
use gourd_launcher::server::{Kind, Server, State};
use gourd_launcher::settings::Settings;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn wait(server: &mut Server, what: impl Fn(&Server) -> bool) {
    let began = Instant::now();
    while !what(server) {
        assert!(began.elapsed() < Duration::from_secs(120), "{:?}\n{:#?}", server.state, server.lines);
        std::thread::sleep(Duration::from_millis(10));
        server.poll();
    }
}
fn seed(server: &mut Server) -> String {
    let is_seed = |l: &&gourd_launcher::server::Line| l.kind == Kind::Info && l.text.starts_with("Seed");
    server.send("seed");
    wait(server, |s| s.lines.iter().any(|l| is_seed(&l)));
    server.lines.iter().rfind(is_seed).unwrap().text.clone()
}
fn set_port(folder: &Folder, port: u16) {
    let before = Settings::load(&folder.path).unwrap();
    Settings { port, ..before.clone() }.save(&folder.path, &before).unwrap();
}

#[test]
#[ignore = "needs GOURD_TEST_SERVER"]
fn install_start_stop() {
    let program = std::fs::read(std::env::var("GOURD_TEST_SERVER").expect("GOURD_TEST_SERVER is not set")).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let releases = Releases::new();
    releases.publish(version, &program, b"");
    let (_dir, folder) = folder();
    let source = releases.source();
    install_server(&folder, &source, &source.latest().unwrap(), &AtomicBool::new(false), &|_, _| {}).unwrap();
    assert_eq!(folder.installed(), Installed::Yes(version.parse().unwrap()));
    assert_eq!(Settings::load(&folder.path).unwrap(), Settings::default(), "the launcher knows the server's defaults");
    assert!(!folder.path.join("world").exists());
    // Mojang's files are there and prepared, unless they are kept elsewhere
    let prepared = || std::fs::read_dir(folder.path.join("minecraft-data")).unwrap().map(|f| f.unwrap().path()).find(|p| p.extension().is_some());
    let shared = std::env::var_os("GOURD_DATA_DIR").is_some();
    assert!(shared || prepared().unwrap().metadata().unwrap().len() > 400_000);

    let taken = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    set_port(&folder, port);
    let mut server = Server::new(folder.clone(), Arc::new(|| {}));
    server.start();
    wait(&mut server, |s| !s.is_active());
    assert!(matches!(&server.state, State::Crashed(why) if why.contains(&format!("Port {port} is already in use"))), "{:?}", server.state);
    drop(taken);

    // what an older server left is deleted by the first start
    if !shared {
        std::fs::write(folder.path.join("minecraft-data/older.bin"), "").unwrap();
    }
    server.start();
    wait(&mut server, |s| matches!(s.state, State::Online { ms: 1.. }));
    assert!(!folder.path.join("minecraft-data/older.bin").exists());
    assert!(folder.is_running());
    let first = seed(&mut server);
    server.stop();
    wait(&mut server, |s| !s.is_active());
    assert_eq!(server.state, State::Stopped, "{:#?}", server.lines);
    assert!(folder.path.join("world/level.dat").exists() && !folder.is_running());

    // the same world again, and a launcher that goes away without a word
    server.start();
    wait(&mut server, |s| matches!(s.state, State::Online { .. }));
    assert_eq!(seed(&mut server), first);
    drop(server);
    let began = Instant::now();
    while folder.is_running() {
        assert!(began.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(20));
    }

    // a launcher that was killed takes the pipes with it: the server saves although nobody reads what it says
    let mut c = std::process::Command::new(folder.server());
    c.current_dir(&folder.path).env("GOURD_LAUNCHER", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
    assert!(lines.any(|l| l.contains("Done!")));
    drop((lines, child.stderr.take()));
    let mut console = child.stdin.take().unwrap();
    // the last line isn't text
    console.write_all(b"say hi\nsay \xff\n").unwrap();
    drop(console);
    let end = child.wait().unwrap();
    assert!(end.success(), "{end}");

    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let toml = format!("address = '127.0.0.1:0'\nrcon_password = 'x'\nrcon_address = '{}'\n", taken.local_addr().unwrap());
    std::fs::write(folder.path.join("gourd.toml"), toml).unwrap();
    let mut server = Server::new(folder.clone(), Arc::new(|| {}));
    server.start();
    wait(&mut server, |s| !s.is_active());
    assert!(matches!(&server.state, State::Crashed(why) if why.contains("rcon_address")), "{:?}", server.state);

    std::fs::write(folder.path.join("gourd.toml"), "max_players = 5\npvp = 1\n").unwrap();
    let mut server = Server::new(folder.clone(), Arc::new(|| {}));
    server.start();
    wait(&mut server, |s| !s.is_active());
    assert_eq!(server.state, State::Crashed("There is a mistake in gourd.toml, line 2: invalid type: integer `1`, expected a boolean".into()));
}
