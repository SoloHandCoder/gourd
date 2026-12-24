use gourd_plugin::*;

config! {
    struct Config {
        /// Said by /t config.
        greeting: String = "default greeting",
        limit: u32 = 3,
    }
}

fn check(what: &str, ok: bool) -> Result {
    if ok { Ok(()) } else { Err(format!("FAILED {what}").into()) }
}
macro_rules! same {
    ($a:expr, $b:expr) => {
        let (a, b) = ($a, $b);
        if a != b {
            return Err(format!("FAILED line {}: {a:?} is not {b:?}", line!()).into());
        }
    };
}

#[plugin(name = "Probe")]
fn main(server: &mut Setup) {
    let config = Config::load();
    let depth = shared(0);

    // ---- events ----
    server.on_join(|e| {
        e.message = Some(format!("&bhi {}", e.player));
        e.player.message("&#ff8800private &lhello");
    });
    server.on_quit(|e| {
        e.message = None;
        broadcast(format!("bye {}", e.player.name()));
    });
    server.on_chat(|e| {
        match e.message.as_str() {
            "secret" => e.cancel(),
            "kickme" => e.player.kick("&cas you wish"),
            "loud" => e.format = Some("&c{player} SHOUTS {message}".into()),
            _ => e.message = e.message.replace("bad", "good"),
        }
        Ok(())
    });
    server.on_command(|e| {
        if e.command == "alias" {
            e.command = "t ok from alias".into();
        }
    });
    server.on_block_place(|e| {
        if e.block == "tnt" {
            e.cancel();
        }
        broadcast(format!("placed {} at {}", e.block.name(), e.block.pos));
    });
    server.on_block_break(|e| broadcast(format!("broke {}", e.block.name())));
    server.on_sneak(|e| broadcast(format!("sneak {}", e.sneaking)));
    server.on_damage(move |e| {
        depth.edit(|d| *d += 1);
        broadcast(format!("damage {} depth {}", e.amount, depth.get()));
        e.amount *= 2.0;
        depth.edit(|d| *d -= 1);
    });
    server.on_message("pong", |n: i32| {
        broadcast(format!("pong {n}"));
        emit("ping", &(n + 1));
    });
    server.service("probe", |n: i64| n);

    // ---- trap: kicks the player in the first event of this kind, and takes what is held ----
    let trap = shared(String::new());
    server.command("t trap <event>", move |ctx| {
        trap.set(ctx.text("event"));
        ctx.reply("trap set");
    });
    let spring = move |event: &str, p: Player| {
        if trap.get() == event {
            trap.set(String::new());
            p.clear_inventory();
            p.kick("trapped");
        }
    };
    server.on_join(move |e| spring("join", e.player));
    server.on_quit(move |e| spring("quit", e.player));
    server.on_chat(move |e| spring("chat", e.player));
    server.on_command(move |e| spring("command", e.player));
    server.on_move(move |e| spring("move", e.player));
    server.on_block_break(move |e| spring("break", e.player));
    server.on_block_place(move |e| spring("place", e.player));
    server.on_click_block(move |e| spring("click", e.player));
    server.on_hit_block(move |e| spring("hit", e.player));
    server.on_use_item(move |e| spring("use", e.player));
    server.on_swing(move |e| spring("swing", e.player));
    server.on_drop_item(move |e| spring("drop", e.player));
    server.on_inventory_click(move |e| spring("window", e.player));
    server.on_sneak(move |e| spring("sneak", e.player));
    server.on_toggle_flight(move |e| spring("fly", e.player));
    server.on_hotbar_change(move |e| spring("hotbar", e.player));
    server.on_drop_item(move |e| {
        if trap.get() == "take" {
            e.player.clear_inventory();
        }
    });

    // ---- commands ----
    server.command("t ok [note:text]", |ctx| ctx.reply(format!("ok {}", ctx.text("note"))));
    server.command("t sum <a:int> <b:int>", |ctx| {
        let sum = ctx.arg::<i32>("a")? + ctx.arg::<i32>("b")?;
        ctx.reply(format!("sum {sum}"));
        Ok(())
    });
    server.command("t config", move |ctx| ctx.reply(format!("{} {}", config.greeting, config.limit)));
    server.command("t fail", |_| Err::<(), _>("this is &lwrong".into()));
    server.command("vip", |ctx| ctx.reply("very important")).permission("probe.vip");
    server.command("t admin", |ctx| ctx.reply("admin only")).op();
    server.command("t special", |ctx| ctx.reply("special only")).permission("probe.special");
    server.command("t grant", |ctx| Ok(ctx.player()?.grant("probe.vip")));

    server.command("t world", |ctx| {
        let (p, w) = (ctx.player()?, overworld());
        same!(p.world(), w);
        w.set_block((5, -50, 5), "oak_stairs[facing=west,half=top]");
        let b = w.block((5, -50, 5));
        check("name", b == "oak_stairs" && b == "#stairs" && !b.is_air())?;
        same!(b.property("facing"), Some("west"));
        same!(w.fill((8, -50, 8), (10, -48, 10), "stone"), 27);
        same!(w.replace((8, -50, 8), (10, -50, 10), "stone", "gold_block"), 9);
        same!(w.surface(9, 9), -47);
        let hit = w.raycast((9.5, -40.0, 9.5), (0.0, -1.0, 0.0), 20.0, false).ok_or("no hit")?;
        same!(hit.block.ok_or("no block")?.pos, BlockPos::new(9, -48, 9));
        same!(hit.pos.y, -47.0);
        same!(w.biome((0, 0, 0)), "plains".to_string());
        // far away, not loaded yet
        w.set_block((5000, 0, 5000), "dirt");
        check("far", w.block((5000, 0, 5000)) == "dirt")?;
        set_time_of_day(6000);
        same!(time_of_day() / 10, 600);
        w.sound(p, "entity.cat.ambient");
        w.particles(p, particles("dust").color(0xff0000).count(5));
        w.particles(p, particles("block").of("stone"));
        w.lightning((20, -60, 20));
        w.firework(p, "star", &[0xff0000]);
        let dropped = w.drop_item((3.0, -50.0, 3.0), ("diamond", 4)).ok_or("no item")?;
        same!(dropped.dropped_item().map(|i| i.amount()), Some(4));
        dropped.remove();
        check("removed", !dropped.exists())?;
        let h = w.hologram((1.0, -58.0, 1.0), "&aline one\nline two").ok_or("no hologram")?;
        h.set_text("&bchanged");
        check("hologram", h.exists() && h.is("text_display"))?;
        ctx.reply("world ok");
        Ok(())
    });

    server.command("t items", |ctx| {
        let p = ctx.player()?;
        p.clear_inventory();
        let sword = item("diamond_sword").name("&bFrost").lore(["&7one", "two"]).enchant("sharpness", 5).glow().tag("frost");
        p.give(&sword);
        let got = p.held_item();
        check("sword", got == "diamond_sword" && got == "#swords" && got.has_tag("frost") && got.enchantment("sharpness") == 5)?;
        same!(got.custom_name(), Some("&bFrost"));
        same!(got.lore_lines().to_vec(), vec!["&7one".to_string(), "two".into()]);
        p.give(("dirt", 100));
        same!(p.count("dirt"), 100);
        check("take", p.take("dirt", 70) && !p.take("dirt", 31))?;
        same!(p.count("dirt"), 30);
        p.set_item(Slot::Helmet, "iron_helmet");
        check("helmet", p.item(Slot::Helmet) == "iron_helmet")?;
        same!(p.items().len(), 3);
        same!(find_item("dimond_sword").unwrap_err().message().contains("diamond_sword"), true);
        // only logged
        p.give("not_an_item_at_all");
        p.set_item(Slot::Hotbar(12), "dirt");
        ctx.reply("items ok");
        Ok(())
    });

    server.command("t player", |ctx| {
        let p = ctx.player()?;
        same!(p.gamemode(), GameMode::Creative);
        same!(find_player("alice"), Some(p));
        same!(players().contains(&p), true);
        p.teleport((3.5, -50.0, 3.5));
        same!(p.position(), Pos::new(3.5, -50.0, 3.5));
        // looking where `facing` turned them
        p.teleport(p.location().facing((8.5, -48.38, 3.5)));
        let d = p.look_direction();
        check("facing", d.distance(Pos::new(1.0, 0.0, 0.0)) < 0.01)?;
        p.teleport((f64::NAN, 0.0, 0.0)); // only logged
        same!(p.position(), Pos::new(3.5, -50.0, 3.5));
        p.set_walk_speed(2.0);
        p.allow_flight(true);
        check("fly", p.can_fly())?;
        p.save("stats", &(1, "two"));
        same!(p.load::<(i32, String)>("stats"), Some((1, "two".to_string())));
        same!(p.load::<bool>("stats"), None); // wrong type
        check("cooldown", p.cooldown("x", seconds(10)) && !p.cooldown("x", seconds(10)))?;
        ctx.reply("player ok");
        Ok(())
    });

    server.command("t ui", |ctx| {
        let p = ctx.player()?;
        p.title("&6Title", "sub");
        p.action_bar("bar text");
        p.sidebar("&bBoard", ["first", "second", "third"]);
        p.sidebar("&bBoard", ["first", "SECOND"]);
        p.tab_list("&atop", "bottom");
        p.set_tab_name("&cBoss");
        boss_bar("&5Dragon").color("purple").progress(0.5).segments(10).show_all();
        p.message(text("&nclick me").command("/t ok clicked").hover("&7tip"));
        p.message(plain("&cnot red"));
        Ok(())
    });

    server.command("t show", |ctx| {
        let (p, w) = (ctx.player()?, overworld());
        let at = Pos::new(0.5, -58.5, 6.5);
        w.hologram(at, "&6&lHologram\n&7second line");
        p.teleport(w.at((0.5, -60.0, 0.5)).facing(at));
        w.firework((3.5, -60.0, 9.5), "star", &[0x55ffff]);
        w.particles((-2.0, -58.0, 6.0), particles("dust").color(0xff00ff).size(3.0).count(200).spread(0.5));
        Ok(())
    });

    server.command("t menu", |ctx| {
        let p = ctx.player()?;
        menu("&8Pick", 1)
            .button(4, "diamond", |c| {
                c.player.message("picked diamond");
                // a new menu from within the handler of the old one
                let again = menu("Second", 1).button(0, "dirt", |c| c.player.message("picked dirt"));
                again.open(c.player);
            })
            .open(p);
        ctx.reply("menu open");
        Ok(())
    });

    server.command("t timers", |ctx| {
        let p = ctx.player()?;
        after(ticks(2), move || p.message("after"));
        countdown(2, move |n| p.message(format!("count {n}")));
        let n = shared(0);
        every(ticks(1), move || {
            n.edit(|n| *n += 1);
            if n.get() == 3 {
                stop_this_timer();
                p.message("three");
            }
            check("stopped", n.get() <= 3)
        });
        every(ticks(1), || broadcast("never")).cancel();
        Ok(())
    });

    server.command("t services", |ctx| {
        same!(call_service::<i64>("double", &21)?, 42);
        same!(call_service::<i64>("dubble", &21).unwrap_err().message().contains("double"), true);
        check("circle", call_service::<String>("circle", &())?.contains("busy"))?;
        same!(call_service::<i64>("crash", &()).unwrap_err().message().contains("crashed"), true);
        ctx.reply("services ok");
        Ok(())
    });
    server.command("t ping", |_| emit("ping", &0));
    // `hurt` belongs to the test and fires a damage event for the player
    server.command("t own", |ctx| {
        ctx.player()?.run_command("hurt");
        broadcast("own done");
        Ok(())
    });
    server.command("t kick", |ctx| {
        let p = ctx.player()?;
        p.kick("bye");
        broadcast(format!("kicked {} online {}", p.name(), p.is_online()));
        p.message("into the void");
        Ok(())
    });
    server.command("t reload", |ctx| {
        run_command("plugin reload Probe");
        ctx.reply("reload asked");
    });

    // ---- survival ----
    server.on_death(|e| broadcast(format!("death of {}", e.entity.display_name())));
    server.on_respawn(|e| e.location = Some(overworld().at((20.5, -60.0, 20.5))));
    server.on_pickup_item(|e| {
        broadcast(format!("pickup {}", e.item.kind()));
        if e.item == "dirt" {
            e.cancel();
        }
    });
    server.on_explode(|e| {
        broadcast(format!("explosion {}", e.power));
        if e.power > 5.0 {
            e.cancel();
        }
    });
    server.on_projectile_hit(|e| broadcast(format!("{} hit {}", e.projectile.kind(), e.target.is_some())));
    server.command("t survive", |ctx| {
        let (p, w) = (ctx.player()?, overworld());
        p.set_gamemode(GameMode::Survival);
        same!(p.gamemode(), GameMode::Survival);
        p.set_health(10);
        p.damage(4);
        same!(p.health(), 6.0);
        p.heal(3);
        same!(p.health(), 9.0);
        p.effect("speed", 2, seconds(5));
        same!(p.effects(), [("speed".to_string(), 2)]);
        p.set_level(7);
        same!(p.level(), 7);
        w.drop_item(p, "dirt").ok_or("drop")?;
        w.drop_item(p, "diamond").ok_or("drop")?;
        w.explode((30.0, -59.0, 30.0), 2.0);
        check("explosion", w.block((30, -61, 30)).is_air())?;
        w.shoot("arrow", (10.5, -55.0, 10.5), (0.0, -1.0, 0.0), 2.0, Some(p.into())).ok_or("arrow")?;
        ctx.reply("survive ok");
        Ok(())
    });
    // ---- causes, death and food ----
    let gentle = shared(false);
    server.command("t gentle", move |ctx| {
        let p = ctx.player()?;
        gentle.set(true);
        p.set_gamemode(GameMode::Survival);
        p.set_max_health(30.0);
        same!(p.max_health(), 30.0);
        p.set_food(5);
        p.set_held_item(item("apple").count(3));
        set_weather("rain");
        same!(weather(), "rain");
        let cow = overworld().spawn("cow", (12.0, -60.0, 12.0)).ok_or("cow")?;
        cow.set_on_fire(seconds(60));
        cow.set_health(1.0);
        ctx.reply("gentle ok");
        Ok(())
    });
    server.on_consume(move |e| {
        broadcast(format!("ate {} {}", e.item.kind(), e.is_drink()));
        if gentle.get() && e.player.food() == 6 {
            e.cancel();
        }
    });
    server.on_death(move |e| {
        if !gentle.get() {
            return;
        }
        if e.player().is_some() {
            broadcast(format!("cause {} with {:?}", e.cause(), e.message().is_some()));
            e.set_message(Some("&dthat went wrong".into()));
            e.keep_inventory();
        } else {
            broadcast(format!("{} died by {}", e.entity.kind(), e.cause()));
            e.no_drops();
        }
    });
    server.command("t burn", |ctx| {
        let p = ctx.player()?;
        set_weather("clear");
        p.set_health(1);
        p.set_on_fire(seconds(60));
        Ok(())
    });
    server.command("t kept", |ctx| Ok(ctx.reply(format!("kept {}", ctx.player()?.count("apple")))));
    server.command("t die", |ctx| Ok(ctx.player()?.kill()));

    // ---- mistakes ----
    server.command("t panic", |_| -> Result {
        let nothing: Option<i32> = None;
        let _ = nothing.expect("there was nothing");
        Ok(())
    });
    server.command("t loop", |_| -> Result {
        let mut n = 0u64;
        while std::hint::black_box(n) < u64::MAX {
            n = n.wrapping_add(2) & !1;
        }
        Ok(())
    });
    server.command("t memory", |_| -> Result {
        let mut all = vec![];
        loop {
            all.push(std::hint::black_box(vec![1u8; 1 << 20]));
        }
    });
    server.command("t deep", |_| {
        fn deeper(n: u64) -> u64 {
            if std::hint::black_box(n) == u64::MAX { 0 } else { deeper(n + 1) + std::hint::black_box(1) }
        }
        broadcast(deeper(0));
    });
    server.on_stop(|| broadcast("probe stops"));
}
