//! Sends every UDP packet back to where it came from. The socket lives in a worker, so it doesn't wait for the game.
//!
//! The owner has to allow the port in `gourd.toml`; the server log says how.
use gourd_plugin::*;

config! {
    struct Config {
        port: u16 = 24454,
    }
}

/// What the worker tells the main part.
#[data]
enum News {
    Listening(String),
    Packets(u64),
}

#[plugin(name = "UDP Echo")]
fn main(server: &mut Setup) -> Result {
    let config = Config::load();
    if !server.needs([Permit::ListenUdp(config.port)]) {
        return Ok(()); // the log says what to do
    }
    let packets = shared(0);
    let worker = start_worker(echo, config.port)?;
    worker.on_message(move |news: News| match news {
        News::Listening(address) => log!("Echo on {address}"),
        News::Packets(n) => packets.set(n),
    });
    server.command("echo", move |ctx| ctx.reply(format!("{} packets came back", packets.get())));
    Ok(())
}

/// Runs on its own thread.
fn echo(worker: Worker, port: u16) -> Result {
    let main = worker.main();
    let socket = worker.listen_udp(port)?;
    main.send(&News::Listening(socket.address()?.to_string()))?;

    let count = shared(0);
    socket.on_packet(move |from, data| {
        count.edit(|n| *n += 1);
        socket.send(from, data)
    });
    // not for every packet: messages to the main part cost the game time
    worker.every(std::time::Duration::from_millis(500), move || main.send(&News::Packets(count.get())));
    Ok(())
}
