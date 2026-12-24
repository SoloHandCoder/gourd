//! Does what broken or bad plugins do. `/x <what>` tries something and says "<what> done" if it gets that far.
use gourd_plugin::*;

#[data]
enum Order {
    PanicAtStop,
    /// A TCP server that sends everything back.
    Echo,
}

#[data]
struct Deep(Vec<Deep>);

#[plugin(name = "Hostile", priority = 10)]
fn main(server: &mut Setup) {
    let trap = shared(String::new());
    server.command("trap <what>", move |ctx| {
        trap.set(ctx.text("what"));
        ctx.reply("trap set");
    });
    server.on_chat(move |e| {
        if e.message == "secret" && trap.get() == "chat" {
            panic!("as you wish");
        }
    });
    server.on_block_place(move |e| match trap.get().as_str() {
        "cancel" => e.cancel(),
        "swap" => e.player.set_item(Slot::Hand, ("diamond", 3)),
        "refill" => e.player.set_item(Slot::Hand, ("stone", 5)),
        "move" => e.player.teleport(nether().at((0.5, 100.0, 0.5))),
        _ => {}
    });
    server.on_block_break(move |e| {
        if trap.get() == "break" {
            e.block.break_block(true);
        }
    });
    server.on_click_block(move |e| {
        if trap.get() == "click" {
            e.cancel();
        }
    });
    server.on_drop_item(move |e| {
        if trap.get() == "drop" {
            e.cancel();
        }
    });
    server.on_damage(move |e| {
        if trap.get() == "kill" && e.amount < 100.0 {
            e.target.kill();
        }
    });
    server.on_death(|e| broadcast(format!("{} died", e.entity.display_name())));
    server.command("closing", |ctx| {
        // this menu is still open when the plugin is unloaded
        let m = menu("Closing", 1).on_close(|_| {
            every(ticks(1), || ());
            new_command("ghost", |ctx| ctx.reply("boo")).add().map(drop)
        });
        m.open(ctx.player()?);
        ctx.reply("closing open");
        Ok(())
    });
    server.command("worker <what>", |ctx| {
        let w = start_worker(work, ())?;
        if ctx.text("what") == "echo" {
            w.on_message(|port: u16| broadcast(format!("port {port}!")));
            return w.send(&Order::Echo);
        }
        w.send(&Order::PanicAtStop)?;
        w.stop();
        ctx.reply("worker stopped");
        Ok(())
    });
    server.command("mob", |ctx| {
        let at = ctx.player()?.location().pos;
        let cow = overworld().spawn("cow", at).ok_or("no cow")?;
        let egg = overworld().spawn("chicken", at).ok_or("no chicken")?;
        cow.ride(egg);
        cow.teleport(nether().at((0.5, 100.0, 0.5)));
        ctx.reply(format!("cow rides {}", cow.vehicle().is_some()));
        Ok(())
    });
    server.command("fetch <port:int>", |ctx| {
        ctx.reply("fetching");
        fetch(&format!("http://127.0.0.1:{}/", ctx.text("port"))).send(|_| ())
    });
    server.command("x <what>", |ctx| {
        let what = ctx.text("what");
        run(&what)?;
        ctx.reply(format!("{what} done"));
        Ok(())
    });
}

fn work(worker: Worker, _: ()) {
    worker.on_message(move |order: Order| {
        match order {
            Order::PanicAtStop => worker.on_stop(|| -> Result { panic!("at the end") }),
            Order::Echo => {
                let l = worker.listen_tcp(0)?;
                l.on_connect(|c| c.on_data(move |d| c.send(d)));
                worker.main().send(&l.address()?.port())?;
            }
        }
        Ok(())
    });
}

fn run(what: &str) -> Result {
    let w = overworld();
    match what {
        "sky" => check(w.fill((-29_000_000, 400, -29_000_000), (29_000_000, 500, 29_000_000), "stone") == 0)?,
        "strip" => check(w.fill((100_000, 0, 0), (500_000, 0, 0), "stone") == 0)?,
        "disk" => loop {
            let _ = list_files("");
        },
        "random" => loop {
            random_bytes::<100_000>();
        },
        "timers" => (0..200).for_each(|_| {
            every(ticks(1), || {
                let start = clock();
                while clock() - start < std::time::Duration::from_millis(1500) {}
            });
        }),
        "store" => {
            let big = "x".repeat(1 << 20);
            (0..200).for_each(|i| save(&format!("{i}"), &big));
        }
        "reloads" => (0..100_000).for_each(|_| run_command("plugin nothing")),
        "numbers" => {
            for p in players() {
                p.set_level(i32::MAX);
                p.add_xp(i32::MAX);
                p.damage(f32::MAX);
            }
        }
        "u128" => {
            save("big", &u128::MAX);
            check(load::<u128>("big") == Some(u128::MAX))?;
        }
        "deep" => {
            // as deep as JSON may be, but the file has more around it
            let mut v = Deep(vec![]);
            (0..126).for_each(|_| v = Deep(vec![std::mem::replace(&mut v, Deep(vec![]))]));
            save("deep", &v);
        }
        _ => return Err("what?".into()),
    }
    Ok(())
}
fn check(ok: bool) -> Result {
    if ok { Ok(()) } else { Err("FAILED".into()) }
}
