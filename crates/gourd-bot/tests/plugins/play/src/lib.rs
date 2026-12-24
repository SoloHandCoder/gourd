//! Says what happens, and stops it or kicks the player when told so: `/p stop <event>`, `/p kick <event>`.
use gourd_plugin::*;

macro_rules! same {
    ($a:expr, $b:expr) => {
        let (a, b) = ($a, $b);
        if a != b {
            return Err(format!("FAILED line {}: {a:?} is not {b:?}", line!()).into());
        }
    };
}

#[plugin(name = "Play")]
fn main(server: &mut Setup) {
    let (stop, kick) = (shared(String::new()), shared(String::new()));
    server.command("p stop <event>", move |ctx| {
        stop.set(ctx.text("event"));
        ctx.reply("will stop it");
    });
    server.command("p kick <event>", move |ctx| {
        kick.set(ctx.text("event"));
        ctx.reply("will kick");
    });
    let hear = move |event: &str, who: Option<Player>, what: String| -> bool {
        broadcast(format!("~{event} {what}"));
        if let Some(p) = who.filter(|_| kick.get() == event) {
            kick.set(String::new());
            p.clear_inventory();
            p.kick("trapped");
        }
        stop.get() == event
    };
    macro_rules! hear {
        ($($on:ident $name:literal $e:ident $who:expr, $what:expr $(=> $cancel:ident)?;)*) => { $(
            server.$on(move |$e| {
                let _stopped = hear($name, $who, $what.to_string());
                $(if _stopped { $e.$cancel(); })?
            });
        )* };
    }
    hear! {
        on_ride_move "ride" e Some(e.player), e.vehicle.kind() => cancel;
        on_mount "mount" e e.entity.as_player(), e.vehicle.kind() => cancel;
        on_dismount "dismount" e e.entity.as_player(), e.vehicle.kind() => cancel;
        on_swap_hands "swap" e Some(e.player), e.player => cancel;
        on_creative_click "creative" e Some(e.player), format!("{} {:?}", e.item.kind(), e.slot) => cancel;
        on_teleport "teleport" e Some(e.player), format!("{} to {}", e.from.world, e.to.world) => cancel;
        on_change_world "world" e Some(e.player), e.from.world;
        on_open_container "open" e Some(e.player), e.entity.map_or_else(|| e.block.name().to_string(), |x| x.kind().to_string()) => cancel;
        on_close_container "close" e Some(e.player), e.entity.map_or_else(|| e.block.name().to_string(), |x| x.kind().to_string());
        on_craft "craft" e Some(e.player), e.item.kind();
        on_enchant "enchant" e Some(e.player), e.item.kind();
        on_jump "jump" e Some(e.player), e.player;
        on_sprint "sprint" e Some(e.player), e.sprinting;
        on_gamemode_change "gamemode" e Some(e.player), format!("{:?}", e.gamemode) => cancel;
        on_level_change "level" e Some(e.player), format!("{} to {}", e.from, e.to);
        on_gain_xp "xp" e Some(e.player), e.amount => cancel;
        on_food_change "food" e Some(e.player), format!("{} to {}", e.before, e.food) => cancel;
        on_heal "heal" e e.entity.as_player(), e.amount => cancel;
        on_weather_change "weather" e None, e.weather => cancel;
        on_lightning "lightning" e None, e.location.world => cancel;
        on_enter_bed "bed" e Some(e.player), e.block.name() => cancel;
        on_leave_bed "awake" e Some(e.player), e.player;
        on_shoot "shoot" e e.shooter.and_then(|s| s.as_player()), e.projectile.kind() => cancel;
        on_target "target" e e.target.as_player(), e.mob.kind() => cancel;
        on_fish "fish" e Some(e.player), e.item.kind() => cancel;
        on_tame "tame" e Some(e.player), e.entity.kind() => cancel;
        on_bucket "bucket" e Some(e.player), format!("{} {}", e.item.kind(), e.fill) => cancel;
        on_block_burn "burn" e None, e.block.name() => cancel;
        on_ignite "ignite" e e.player, e.player.is_some() => cancel;
        on_grow "grow" e None, e.block.name() => cancel;
        on_leaves_decay "decay" e None, e.block.name() => cancel;
        on_step_on "step" e e.entity.as_player(), e.block.name() => cancel;
        on_item_spawn "item" e None, e.item.kind() => cancel;
        on_tool_break "worn" e Some(e.player), e.item.kind();
        on_advancement "advancement" e Some(e.player), e.advancement;
        on_damage "damage" e e.target.as_player(), format!("{} {} {}", e.target.kind(), e.amount, e.cause()) => cancel;
    }
    server.on_sign_edit(move |e| {
        e.cancelled_by(hear("sign", Some(e.player), format!("{:?} front {}", e.lines, e.front)));
        if e.lines[0] == "shop" {
            e.lines[0] = "&1[Shop]".into();
        }
    });
    server.on_death(|e| {
        let list = |e: &DeathEvent| e.drops().iter().map(|i| i.to_string()).collect::<Vec<_>>();
        if e.entity.is("pig") {
            let before = list(e);
            e.set_drops([("stick", 2)]);
            e.add_drop("diamond");
            broadcast(format!("~pig {before:?} now {:?}", list(e)));
        } else if e.entity.is("donkey") {
            broadcast(format!("~donkey {:?}", list(e)));
        } else if e.player().is_some() {
            broadcast(format!("~died {:?}", list(e)));
            e.add_drop("emerald");
        }
    });
    server.command("p facts", |ctx| {
        same!(registry("tag/item").contains(&"swords".to_owned()), true);
        same!(tag("block", "logs").contains(&"oak_log".to_owned()), true);
        same!(tag("item", "nonsense").len(), 0);
        same!((item("egg").max_stack(), item("diamond_sword").max_stack()), (16, 1));
        same!((item("diamond_sword").max_durability(), item("stick").max_durability(), Item::empty().max_durability()), (1561, 0, 0));
        let w = overworld();
        w.set_block((4, -60, 4), "stone");
        let b = w.block((4, -60, 4));
        let kinds = |tool: Item| b.loot(tool).iter().map(|i| i.kind().to_owned()).collect::<Vec<_>>();
        same!(kinds(Item::empty()).len(), 0);
        same!(kinds(item("iron_pickaxe")), ["cobblestone"]);
        same!(kinds(item("iron_pickaxe").enchant("silk_touch", 1)), ["stone"]);
        w.set_block((4, -60, 4), "air");
        ctx.reply("facts ok");
        Ok(())
    });
    server.command("p states", |ctx| {
        let (me, w) = (ctx.player()?, overworld());
        let at = (4.5, -60.0, 4.5);
        let [wolf, zombie, stand] = ["wolf", "zombie", "armor_stand"].map(|k| w.spawn(k, at).unwrap());
        wolf.set_baby(false); // some are born as one
        same!((wolf.is_baby(), wolf.is_tamed(), wolf.owner(), wolf.target()), (false, false, None, None));
        wolf.tame(me);
        wolf.set_baby(true);
        zombie.set_baby(true);
        same!((wolf.is_baby(), wolf.is_tamed(), wolf.owner(), zombie.is_baby()), (true, true, Some(me.uuid()), true));
        wolf.untame();
        wolf.set_baby(false);
        same!((wolf.is_baby(), wolf.is_tamed(), wolf.owner()), (false, false, None));
        zombie.set_target(Some(me));
        same!(zombie.target(), Some(me.into()));
        zombie.set_target(None::<Entity>);
        same!(zombie.target(), None);
        let states = |e: Entity| (e.is_on_fire(), e.is_glowing(), e.is_invisible(), e.is_silent(), e.has_gravity());
        same!(states(zombie), (false, false, false, false, true));
        zombie.set_on_fire(seconds(5));
        zombie.set_glowing(true);
        zombie.set_invisible(true);
        zombie.set_silent(true);
        zombie.set_gravity(false);
        same!(states(zombie), (true, true, true, true, false));
        same!((me.is_sleeping(), me.is_gliding(), me.is_swimming(), wolf.is_sitting()), (false, false, false, false));
        for (kind, seat) in [("oak_boat", true), ("bamboo_chest_raft", true), ("minecart", true), ("tnt", false)] {
            let e = w.spawn(kind, at).unwrap();
            same!((e.kind(), e.position()), (kind.to_owned(), at.into()));
            if seat {
                wolf.ride(e);
                same!(wolf.vehicle(), Some(e));
                wolf.stop_riding();
            }
            e.remove();
        }
        same!((wolf.container().is_none(), zombie.container().is_none()), (true, true));
        let cart = w.spawn("chest_minecart", at).unwrap();
        let c = cart.container().ok_or("no chest in the cart")?;
        same!((c.size(), c.entity(), c.block().is_none()), (27, Some(cart), true));
        same!(c.add(("diamond", 70)).amount(), 0);
        same!((c.count("diamond"), c.take("diamond", 6), c.count("diamond")), (70, true, 64));
        cart.remove();
        same!((c.exists(), c.add("dirt").amount()), (false, 1));
        // these only get a warning in the log
        stand.set_baby(true);
        stand.tame(me);
        zombie.tame(me);
        same!((stand.is_baby(), zombie.is_tamed()), (false, false));
        for e in [wolf, zombie, stand] {
            e.remove();
        }
        same!((wolf.is_baby(), wolf.owner(), wolf.target()), (false, None, None));
        ctx.reply("states ok");
        Ok(())
    });
    let drops = shared(String::new());
    server.command("p drops <what>", move |ctx| {
        drops.set(ctx.text("what"));
        ctx.reply("drops set");
    });
    server.on_block_break(move |e| {
        match drops.get().as_str() {
            "look" => {}
            "none" => return e.no_drops(),
            "more" => {
                e.add_drop(("diamond", 130));
                e.set_xp(e.xp() + 7);
            }
            "other" => e.set_drops(["stick"]),
            "clear" => e.block.set("air"),
            _ => return,
        }
        broadcast(format!("~break {} {:?} xp {}", e.block.name(), e.drops().iter().map(|i| i.to_string()).collect::<Vec<_>>(), e.xp()));
    });

    // ---- containers ----
    server.command("p chest", |ctx| {
        let (p, w) = (ctx.player()?, overworld());
        same!(w.block((4, -60, 4)).container().is_none(), true);
        w.set_block((4, -60, 4), "chest[facing=north,type=single]");
        let c = w.block((4, -60, 4)).container().ok_or("no chest")?;
        same!((c.size(), c.items().len()), (27, 0));
        let sword = item("diamond_sword").name("&bFrost").enchant("sharpness", 5).tag("frost");
        c.set_item(3, &sword);
        same!(c.item(3), sword.clone());
        same!(c.count(&sword), 1);
        same!(c.add(("dirt", 27 * 64)).amount(), 64);
        same!(c.count("dirt"), 26 * 64);
        same!((c.take("dirt", 100), c.take("dirt", 5000), c.count("dirt")), (true, false, 26 * 64 - 100));
        same!(c.add(("dirt", 200)).amount(), 100);
        // only logged
        c.set_item(27, "dirt");
        c.set_item(0, ("dirt", 100));
        same!(c.item(0).amount(), 64);
        c.set_item(0, "not_an_item");
        c.clear();
        same!(c.items().len(), 0);
        w.set_block((4, -60, 4), "air");
        same!((c.exists(), c.size()), (false, 0));
        c.set_item(0, "dirt"); // only logged
        w.set_block((6, -60, 4), "furnace");
        let f = w.block((6, -60, 4)).container().ok_or("no furnace")?;
        same!(f.size(), 3);
        let e = p.ender_chest();
        e.set_item(26, "emerald");
        same!((e.size(), e.items().len(), e.block().is_none()), (27, 1, true));
        ctx.reply("chest ok");
        Ok(())
    });
    server.command("p put <slot:int> <item:item> <n:int>", |ctx| {
        let c = ctx.player()?.opened_container().ok_or("nothing is open")?;
        c.set_item(ctx.arg("slot")?, (ctx.text("item"), ctx.arg("n")?));
        ctx.reply(format!("put into {}", c.size()));
        Ok(())
    });
    server.command("p open", |ctx| Ok(ctx.player()?.open_container(overworld().block((1, -60, 1)).container().ok_or("no chest")?)));
    server.command("p cart", |ctx| {
        let p = ctx.player()?;
        let cart = p.world().entities_near((0, -60, 2), 5.0).into_iter().find(|e| e.is("chest_minecart")).ok_or("no cart")?;
        let chest = cart.container().ok_or("no chest")?;
        p.open_container(chest);
        ctx.reply(format!("cart {}", p.opened_container() == Some(chest)));
        Ok(())
    });
    server.command("p ender", |ctx| {
        let p = ctx.player()?;
        p.open_container(p.ender_chest());
        ctx.reply(format!("open {}", p.opened_container() == Some(p.ender_chest())));
        Ok(())
    });
    server.command("p steal <player>", |ctx| {
        // somebody else's ender chest can be changed but not opened
        let (me, other) = (ctx.player()?, ctx.arg::<Player>("player")?);
        me.open_container(other.ender_chest());
        ctx.reply(format!("open {}", me.opened_container().is_some()));
        Ok(())
    });

    // ---- signs ----
    server.command("p sign", |ctx| {
        let (p, w) = (ctx.player()?, overworld());
        w.set_block((4, -60, 8), "air");
        same!(w.block((4, -60, 8)).sign().is_none(), true);
        w.set_block((4, -60, 8), "oak_sign");
        let s = w.block((4, -60, 8)).sign().ok_or("no sign")?;
        same!(s.lines(), vec![String::new(); 4]);
        s.set_lines(["&c&lHello", "", "world"]);
        same!(s.lines(), ["&c&lHello", "", "world", ""]);
        s.set_line(3, "last");
        s.set_line(4, "only logged");
        same!((s.line(0), s.line(3), s.line(9)), ("&c&lHello".into(), "last".into(), "".into()));
        s.set_color("light_blue");
        s.set_color("rainbow"); // only logged
        s.set_glowing(true);
        s.set_waxed(true);
        same!((s.color(), s.is_glowing(), s.is_waxed()), ("light_blue".to_string(), true, true));
        same!((s.other_side().line(0), s.other_side().is_waxed()), (String::new(), true));
        s.set_waxed(false);
        p.edit_sign(&s.other_side());
        ctx.reply("sign ok");
        Ok(())
    });
    server.command("p again", |ctx| {
        let s = overworld().block((4, -60, 8)).sign().ok_or("no sign")?;
        s.set_line(3, "&2new"); // the others stay as they were typed
        Ok(ctx.reply(format!("lines {:?}", s.lines())))
    });

    // ---- hiding ----
    server.command("p hide <player> [from:player]", |ctx| {
        let who: Player = ctx.arg("player")?;
        match ctx.arg::<Option<Player>>("from")? {
            Some(from) => who.hide_from(from),
            None => who.hide(),
        }
        Ok(ctx.reply("hidden"))
    });
    server.command("p show <player> [to:player]", |ctx| {
        let who: Player = ctx.arg("player")?;
        match ctx.arg::<Option<Player>>("to")? {
            Some(to) => who.show_to(to),
            None => who.show(),
        }
        Ok(ctx.reply("shown"))
    });
    server.command("p sees <a:player> <b:player>", |ctx| Ok(ctx.reply(format!("sees {}", ctx.arg::<Player>("a")?.can_see(ctx.arg::<Player>("b")?)))));
    server.command("p tab <player>", |ctx| Ok(ctx.arg::<Player>("player")?.set_tab_name("&cSecret agent")));
    server.command("p before", |ctx| Ok(ctx.reply(format!("before {}", ctx.player()?.played_before()))));

    // ---- suggestions ----
    server.command("warp <name>", |ctx| ctx.reply(ctx.text("name"))).suggest("name", |_| ["spawn", "shop", "Arena"]).alias("w2");
    server
        .command("home go <name> [how:fast|slow]", |ctx| ctx.reply("home"))
        .suggest("name", |ctx| ctx.player().map(|p| vec![format!("{p}s_house"), "x".repeat(300)]).unwrap_or_default());
    server.command("home note <text>", |_| ()).suggest("text", |ctx| [format!("{} and more", ctx.text("text")), "one two three".into()]);
    server.command("home secret <name>", |_| ()).suggest("name", |_| ["treasure"]).permission("play.secret");
    server.command("home crash <name>", |_| ()).suggest("name", |_| -> Vec<String> { panic!("no idea") });

    server.command("p ride <kind>", |ctx| {
        let p = ctx.player()?;
        let v = p.world().spawn(&ctx.text("kind"), p).ok_or("no vehicle")?;
        p.ride(v);
        Ok(ctx.reply(format!("riding {}", p.vehicle().is_some())))
    });
    server.command("p reload", |_| run_command("plugin reload Play"));
}

trait Stop {
    fn cancelled_by(&mut self, stopped: bool);
}
impl Stop for SignEditEvent {
    fn cancelled_by(&mut self, stopped: bool) {
        if stopped {
            self.cancel();
        }
    }
}
