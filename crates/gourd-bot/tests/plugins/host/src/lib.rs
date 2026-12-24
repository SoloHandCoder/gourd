//! Uses everything beyond the game: files, workers, sockets, payloads, virtual players, translators. `/h <what>` runs a check
//! and says "<what> ok".
use gourd_plugin::*;
use std::time::Duration;

#[data]
enum Order {
    Echo(Bytes),
    Panic,
    /// An endless loop.
    Hang,
    Touch,
    Try(String),
    Guest(String),
    Flood,
    Tcp,
}
#[data]
enum Answer {
    Echo(Bytes),
    Port(u16),
    Say(String),
}

macro_rules! check {
    ($c:expr) => {
        if !$c {
            return Err(concat!("failed: ", stringify!($c), " in line ", line!()).into());
        }
    };
}

config! {
    struct Config {
        /// Which parts to start.
        udp: bool = false,
        translate: bool = false,
        hold: bool = false,
        url: String,
    }
}

#[plugin(name = "Host")]
fn main(server: &mut Setup) -> Result {
    let config = Config::load();
    if config.translate {
        server.translator::<Shift>(&[900, 700])?;
    }
    if config.hold {
        server.channel("host:hold", |_, _| ());
        server.on_connecting(|c| {
            c.hold();
            c.send_payload("host:hold", c.name().as_bytes());
        });
        server.on_connecting_payload(|c, channel, data| match data {
            b"yes" => c.release(),
            _ => c.kick(format!("wrong answer on {channel}")),
        });
    }
    server.channel("host:echo", |player, data| {
        player.message(format!("got {} bytes from {} {}", data.len(), player.brand(), player.has_channel("host:echo")));
        player.send_payload("host:echo", data);
    });

    let worker = start_worker(work, config.udp)?;
    let restarts = shared(0);
    worker.on_restart(move || {
        restarts.edit(|r| *r += 1);
        broadcast(format!("restarted {}", restarts.get()));
    });
    worker.on_message(move |a: Answer| match a {
        Answer::Echo(b) => broadcast(format!("{} bytes back, sum {}", b.len(), b.iter().map(|b| *b as u32).sum::<u32>())),
        Answer::Port(p) => broadcast(format!("port {p}!")),
        Answer::Say(t) => broadcast(t),
    });
    let send = move |order: Order| worker.send(&order);
    server.command("w echo", move |_| send(Order::Echo(vec![1; 1_000_000].into())));
    server.command("w panic", move |_| send(Order::Panic));
    server.command("w hang", move |_| send(Order::Hang));
    server.command("w touch", move |_| send(Order::Touch));
    server.command("w flood", move |_| send(Order::Flood));
    server.command("w tcp", move |_| send(Order::Tcp));
    server.command("w try <what>", move |ctx| send(Order::Try(ctx.arg("what")?)));
    server.command("w guest <name>", move |ctx| send(Order::Guest(ctx.arg("name")?)));

    server.command("h <what>", move |ctx| {
        let what = ctx.text("what");
        match what.as_str() {
            "files" => files()?,
            "commands" => commands()?,
            "events" => events(),
            "crypto" => crypto()?,
            "refused" => {
                let denied = |r: Result| r.is_err_and(|e| e.message().contains("doesn't allow"));
                check!(denied(fetch("https://example.com/").send(|_| ())));
            }
            "registry" => {
                check!(registry("block")[1] == "stone" && registry("nonsense").is_empty());
                check!(tag("item", "planks").contains(&"oak_planks".into()) && tag("item", "nonsense").is_empty());
                check!(registry("tag/item").contains(&"planks".into()) && tag("worldgen/biome", "is_nether").len() > 2);
                check!(block_states().len() > 20_000 && block_states()[1] == "stone");
                check!(packet_id("login_c2s", "hello") == 0);
                check!(english_texts()["multiplayer.player.joined"] == "%s joined the game");
            }
            "fetch" => {
                let url = config.url.clone();
                return fetch(&format!("{url}/hello")).header("X-Test", "1").body("ping").send(move |a| {
                    let a = a?;
                    broadcast(format!("answer {} {}", a.status, a.text()));
                    fetch(&format!("{url}/redirect")).send(|a| broadcast(a.map_or_else(|e| format!("no: {}", e.message()), |a| a.text())))
                });
            }
            "translated" => {
                let button = text("&a[yes]").command("/yes");
                ctx.reply(format!("&c{}", translated("mod.ask", "%s asks: %s").arg("&lBob").arg(button)));
            }
            "spectating" => return Ok(ctx.reply(ctx.player()?.spectating().map_or("own eyes".into(), |e| e.display_name()))),
            "clock" => check!(clock() > Duration::ZERO),
            "online" => check!(online_mode()),
            "offline" => check!(!online_mode()),
            "performance" => {
                let p = performance();
                check!((1.0..=20.0).contains(&p.tps) && p.mspt > 0.0 && p.memory > 1 << 20 && p.memory < p.total_memory && p.free_memory < p.total_memory)
            }
            _ => return Err("what?".into()),
        }
        ctx.reply(format!("{what} ok"));
        Ok(())
    });
    server.on_stop(|| log!("host stops"));
    Ok(())
}

fn files() -> Result {
    let bad = "../x|..|a/../../x|/etc/passwd|C:/x|C:x|c:\\x|a\\b|\\\\server\\x|a//b|a/|./x|nul|CON.txt|com1|a/LPT9.x|x.|x |a:b|data.json|DATA.JSON|\0|a\nb|a*";
    for name in bad.split('|').chain([""]) {
        if write_file(name, "x").is_ok() || read_file(name).is_ok() || append_file(name, "x").is_ok() || delete_file(name).is_ok() {
            return Err(format!("{name:?} worked").into());
        }
    }
    check!(read_file("link/secret.txt").is_err() && write_file("link/new.txt", "x").is_err() && read_file("link.txt").is_err());
    check!(write_file("big", vec![0; 33 << 20]).is_err());
    write_file("scripts/deep/a.sk", "on join:\n")?;
    append_file("scripts/deep/a.sk", "\tsend \"hi\"\n")?;
    write_file("scripts/ü ö.sk", [1, 2, 255])?;
    check!(read_file("scripts/deep/a.sk")? == "on join:\n\tsend \"hi\"\n");
    check!(read_bytes("scripts/ü ö.sk")? == [1, 2, 255] && read_file("scripts/ü ö.sk").is_err());
    let names: Vec<_> = list_files("scripts").into_iter().map(|f| (f.path, f.size)).collect();
    check!(names == [("scripts/deep/a.sk".into(), 20), ("scripts/ü ö.sk".into(), 3)]);
    check!(file_exists("scripts/deep/a.sk") && !file_exists("scripts/b"));
    check!(delete_file("scripts/deep/a.sk")? && !delete_file("scripts/deep/a.sk")? && list_files("scripts").len() == 1);
    check!(!list_files("").iter().any(|f| f.path.contains("link") || f.path == "data.json"));
    Ok(())
}

/// Later `/fresh` exists and `/list` is ours; `/gone` removes them, and itself while it runs.
fn commands() -> Result {
    let a = new_command("fresh <n:int>", |ctx| ctx.reply(format!("fresh {}", ctx.text("n")))).alias("fr").add()?;
    let b = new_command("list", |ctx| ctx.reply("our list")).add()?;
    check!(
        new_command("fresh", |_| ()).add().is_err() && new_command("plugins", |_| ()).add().is_err() && new_command("Bad <", |_| ()).add().is_err()
    );
    let me = shared(None::<CommandHandle>);
    let c = new_command("gone", move |ctx| {
        a.remove();
        b.remove();
        me.get().iter().for_each(CommandHandle::remove);
        ctx.reply("all gone");
    });
    let mut c = c;
    me.set(Some(c.add()?));
    Ok(())
}
/// One handler for each chat message, added and removed by the one before.
fn events() {
    fn next(n: u32) {
        let me = shared(None::<Listener>);
        let l = listen(move |e: &mut ChatEvent| {
            e.cancel();
            broadcast(format!("handler {n}"));
            me.get().into_iter().for_each(Listener::remove);
            if n < 3 {
                next(n + 1);
            }
        });
        me.set(Some(l));
    }
    next(1);
}
fn crypto() -> Result {
    let key: [u8; 16] = random_bytes();
    check!(key != random_bytes());
    let sealed = aes_gcm_encrypt(&key, [7; 12], b"head", b"secret")?;
    check!(sealed.len() == 22 && aes_gcm_decrypt(&key, [7; 12], b"head", &sealed)? == b"secret");
    check!(aes_gcm_decrypt(&key, [8; 12], b"head", &sealed).is_err());
    check!(aes_ctr(&key, [1; 16], 3, &aes_ctr(&key, [1; 16], 3, b"abc")?)? == b"abc");
    Ok(())
}

fn work(worker: Worker, udp: bool) -> Result {
    let main = worker.main();
    let say = move |t: String| main.send(&Answer::Say(t));
    if udp {
        let socket = worker.listen_udp(0)?;
        let port = socket.address()?.port();
        every(ticks(20), move || main.send(&Answer::Port(port)));
        socket.on_packet(move |from, data| match data {
            b"waiting" => socket.send(from, socket.waiting().to_string().as_bytes()),
            _ => socket.send(from, data),
        });
    }
    worker.on_message(move |order: Order| {
        match order {
            Order::Echo(b) => main.send(&Answer::Echo(b))?,
            Order::Panic => panic!("as you wish"),
            Order::Hang => loop {
                std::hint::black_box(0);
            },
            // logged as a mistake, and does nothing
            Order::Touch => say(format!("{} players seen", players().len()))?,
            Order::Try(what) => {
                let r = match what.as_str() {
                    "udp" => worker.listen_udp(4000).map(drop),
                    "any" => worker.listen_udp(0).map(drop),
                    "here" => worker.listen_udp_at("127.0.0.1:0".parse()?).and_then(|s| {
                        check!(s.address()?.to_string().starts_with("127.0.0.1:"));
                        Ok(s.close())
                    }),
                    "elsewhere" => worker.listen_udp_at("192.0.2.1:0".parse()?).map(drop),
                    "tcp" => worker.listen_tcp(4000).map(drop),
                    "connect" => worker.connect_tcp("example.com:80").map(drop),
                    "spoof" => worker.listen_udp(0).and_then(|s| s.send("127.0.0.1:9".parse()?, b"x")),
                    "player" => worker.join_player(VirtualPlayer::new("Eve", 1, "127.0.0.1:1".parse()?)).map(drop),
                    // allowed by name, but it leads home
                    _ => {
                        let c = worker.connect_tcp(&what)?;
                        c.on_open(move || say("it opened".into()));
                        c.on_close(move |why| say(format!("closed: {why}")));
                        return Ok(());
                    }
                };
                say(r.map_or_else(|e| format!("{what}: {}", e.message()), |_| format!("{what} worked")))?;
            }
            Order::Guest(name) => {
                let p = worker.join_player(VirtualPlayer::new(name, 77, "127.0.0.1:1".parse()?).skin("abc", "def"))?;
                let bye = packet_id("play_s2c", "disconnect");
                p.on_packet(move |packet| if packet.id == bye { say("guest was kicked".into()) } else { Ok(()) });
                p.on_close(move || say("guest closed".into()));
            }
            Order::Flood => {
                for i in 0..500u32 {
                    main.send(&Answer::Say(format!("message {i}.")))?;
                }
            }
            Order::Tcp => {
                let listener = worker.listen_tcp(0)?;
                let port = listener.address()?.port();
                listener.on_connect(move |c| {
                    if c.local_address()? != format!("127.0.0.1:{port}").parse()? || c.address()? == c.local_address()? {
                        return Err("wrong address".into());
                    }
                    c.on_data(move |d| {
                        c.send(d)?;
                        c.close();
                        Ok(())
                    });
                    Ok(())
                });
                let c = worker.connect_tcp(&format!("127.0.0.1:{port}"))?;
                c.send(&[5; 3000])?;
                let got = shared(0);
                c.on_data(move |d| got.edit(|g| *g += d.len()));
                c.on_close(move |why| {
                    listener.close();
                    say(format!("tcp {} {why:?}", got.get()))
                });
            }
        }
        Ok(())
    });
    Ok(())
}

/// Numbers all packets after the handshake 1000 higher, for the made-up versions 900 and 700. Some packets are also dropped,
/// doubled or made up.
struct Shift {
    protocol: i32,
    first: bool,
    /// Text of a system message, and all others.
    chat: i32,
    playing: bool,
    joined: i32,
}
impl Translator for Shift {
    fn prepare(_: Worker) -> Result {
        log!("translator starts");
        Ok(())
    }
    fn new(client: Client) -> Self {
        let chat = packet_id("play_c2s", "chat_command");
        Self { protocol: client.protocol, first: true, chat, playing: false, joined: packet_id("play_s2c", "login") }
    }
    fn from_client(&mut self, packet: Packet, wire: &mut Wire) -> Result {
        if std::mem::take(&mut self.first) {
            let mut r = packet.reader();
            check!(r.varint()? == self.protocol);
            wire.pass();
            return Ok(());
        }
        let id = packet.id - 1000;
        check!(id >= 0);
        if self.playing && id == self.chat {
            match packet.reader().string()? {
                "crash" => panic!("translator crash"),
                "error" => return Err("translator error".into()),
                "drop" => return Ok(()),
                "twice" => {
                    let say = PacketWriter::new().string("say twice").finish();
                    wire.to_server(id, &say);
                    wire.to_server(id, &say);
                    return Ok(());
                }
                _ => {}
            }
        }
        wire.pass_as(id);
        Ok(())
    }
    fn from_server(&mut self, packet: Packet, wire: &mut Wire) -> Result {
        self.playing |= packet.id == self.joined;
        match packet.id % 2 {
            0 => wire.pass_as(packet.id + 1000),
            _ => wire.to_client(packet.id + 1000, packet.data),
        }
        Ok(())
    }
}
