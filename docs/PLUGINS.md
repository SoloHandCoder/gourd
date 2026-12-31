# Making plugins

A plugin changes what happens on your server: new commands, minigames, shops, protection, whole game modes. You write it in
Rust, but you need very little of the language to start. This guide goes from nothing to a running plugin, then answers
"how do I ...?" with code to copy.

- [Your first plugin](#your-first-plugin)
- [How plugins work](#how-plugins-work)
- [How do I ...?](#how-do-i-): [react to things](#react-to-things) · [commands](#commands) · [text](#text-and-screens) · [players](#players) · [items](#items) · [menus](#menus) · [world](#the-world) · [entities](#entities) · [time](#time) · [remember things](#remember-things) · [other plugins](#other-plugins)
- [Big plugins](#big-plugins): [files](#files) · [commands and events at any time](#commands-and-events-at-any-time) · [workers](#workers) · [permission of the owner](#permission-of-the-owner) · [network](#network) · [client mods](#client-mods) · [players without a Java client](#players-without-a-java-client) · [other versions](#clients-of-other-versions)
- [All events](#all-events)
- [When something goes wrong](#when-something-goes-wrong)
- [A little Rust](#a-little-rust)

## Your first plugin

**1. Install Rust** from [rustup.rs](https://rustup.rs). Check that it works with `cargo --version`.

**2. Make a project.** In the folder of your server:

```bash
gourd new-plugin my-plugin
```

`gourd` is the server program itself. If it isn't in your path, write `./gourd`, or `cargo run --release --` in a copy of
the Gourd repository. To use the plugin API from such a copy, add `--gourd path/to/it`.

**3. Write it.** Open `my-plugin/src/lib.rs` and replace everything with this:

```rust
use gourd_plugin::*;

#[plugin(name = "My Plugin")]
fn main(server: &mut Setup) {
    server.command("hello", |ctx| {
        ctx.reply("&aHello!");
    });

    server.on_join(|e| {
        e.player.title("&6Welcome", e.player.name());
    });
}
```

**4. Build it.**

```bash
gourd build-plugin my-plugin
```

The first time takes a minute. This makes `plugins/my_plugin.wasm`, the only file you need, also if you want to give your
plugin to others. Inside the project, `gourd build-plugin` is enough. If `gourd.toml` names another `plugin_dir`, the file goes
there.

**5. Try it.** Start the server, join, type `/hello`. After a change, build again and run `/plugin reload My Plugin`. To
skip that step too, put `plugin_auto_reload = true` in `gourd.toml`: the server then reloads a plugin whenever its file changes.

| Command | |
|---|---|
| `/plugins` | shows all plugins, and why one is off |
| `/plugin reload [name]` | loads the file again (all files without a name) |
| `/plugin load <file>` | loads a new file |
| `/plugin unload <name>` | turns a plugin off until the next start |

The folder [examples/plugins](../examples/plugins) has complete plugins to learn from:
[hello](../examples/plugins/hello/src/lib.rs),
[homes](../examples/plugins/homes/src/lib.rs),
[kits and a shop](../examples/plugins/kits/src/lib.rs),
[welcome messages with a config](../examples/plugins/welcome/src/lib.rs),
[magic items](../examples/plugins/magic-items/src/lib.rs),
[protected regions](../examples/plugins/regions/src/lib.rs),
[a tab in the launcher](../examples/plugins/launcher-tab/src/lib.rs) and a
[spleef minigame](../examples/plugins/spleef/src/lib.rs). For [big plugins](#big-plugins) there are
[commands from text files](../examples/plugins/texts/src/lib.rs),
[an own UDP port](../examples/plugins/udp-echo/src/lib.rs),
[news from the web](../examples/plugins/news/src/lib.rs),
[talking to a client mod](../examples/plugins/mod-hello/src/lib.rs),
[players without a client](../examples/plugins/guests/src/lib.rs) and
[clients of another version](../examples/plugins/other-version/src/lib.rs).

## How plugins work

`main` runs once when the plugin is loaded. In it you say what should happen later: `server.command(...)` for commands,
`server.on_...(...)` for events. The part between `|e|` and the end is the *handler*, which runs every time it happens.

**Colours** work in every text. Write `&` and a letter: `&aGreen &lbold &rnormal`.

| | | | |
|---|---|---|---|
| `&0` black | `&4` dark red | `&8` dark gray | `&c` red |
| `&1` dark blue | `&5` purple | `&9` blue | `&d` pink |
| `&2` dark green | `&6` gold | `&a` green | `&e` yellow |
| `&3` dark aqua | `&7` gray | `&b` aqua | `&f` white |
| `&l` bold | `&o` italic | `&n` underlined | `&m` struck through |
| `&k` scrambled | `&r` normal again | `&#ff8800` any colour | `\n` new line |

What players type never becomes a colour by accident. If you want to show `&` in your own text, use `plain("a &b c")`.

**Names** are the ones from the game: `"diamond_sword"`, `"zombie"`, `"entity.player.levelup"`. If you misspell one, the log
shows the line in your code and what you probably meant.

**Your plugin can't break the server.** It runs in a sandbox: it can only touch files in its own folder, only use the network
if the owner of the server allows it, and if it crashes or hangs, only that plugin is turned off, with the reason in the log.

## How do I ...?

The snippets go inside `main` unless they show a whole plugin. `player` stands for any player you have, such as `e.player` in
an event or `ctx.player()?` in a command.

### React to things

**Stop something from happening**

```rust
server.on_block_break(|e| {
    if e.block == "diamond_ore" && !e.player.is_op() {
        e.cancel();
        e.player.message("&cThat's not for you!");
    }
});
```

**Change the join message, or hide it**

```rust
server.on_join(|e| e.message = Some(format!("&a+ &f{}", e.player.name())));
server.on_quit(|e| e.message = None);
```

**Change how chat looks, or filter it**

```rust
server.on_chat(|e| {
    e.message = e.message.replace("darn", "****");
    let color = if e.player.is_op() { "&c" } else { "&7" };
    e.format = Some(format!("{color}{{player}}&8: &f{{message}}"));
});
```

**React to a right click with an item**

```rust
server.on_use_item(|e| {
    if e.item == "feather" && e.player.cooldown("jump", seconds(3)) {
        e.player.set_velocity((0.0, 1.0, 0.0));
        e.player.sound("entity.breeze.jump");
    }
});
```

**React to a click on a block**, such as a button at a certain place

```rust
server.on_click_block(|e| {
    if e.block.pos == BlockPos::new(10, 64, 20) {
        e.player.message("&eYou found the secret button!");
    }
});
```

**Turn off damage or make it stronger**

```rust
server.on_damage(|e| {
    let Some(victim) = e.player() else { return };
    if victim.world() == overworld() {
        e.cancel(); // players are safe here
    } else {
        e.amount *= 2.0;
    }
});
```

**Reward a kill**

```rust
server.on_death(|e| {
    let Some(killer) = e.killer.and_then(|k| k.as_player()) else { return };
    if e.entity.is("zombie") {
        killer.give("gold_nugget");
    } else if let Some(victim) = e.entity.as_player() {
        broadcast(format!("&c{killer} defeated {victim}!"));
    }
});
```

**Do something when a player enters an area**

```rust
let (a, b) = (BlockPos::new(0, 60, 0), BlockPos::new(20, 80, 20));
server.on_move(move |e| {
    if e.changed_block() && e.to.block().is_between(a, b) && !e.from.block().is_between(a, b) {
        e.player.title("&aSpawn", "&7You are safe here");
    }
});
```

### Commands

**With arguments.** `<name:type>` is needed, `[name:type]` can be left out. Players get tab completion for all of it.

```rust
server.command("gift <player> <item> [amount:int]", |ctx| {
    let to: Player = ctx.arg("player")?;
    let what: Item = ctx.arg("item")?;
    let amount: Option<i32> = ctx.arg("amount")?;
    to.give(what.count(amount.unwrap_or(1)));
    ctx.reply(format!("&aSent to {to}"));
    Ok(())
}).description("Gives something to a player");
```

| Type | Takes | Read it as |
|---|---|---|
| `word` (also if you write no type) | one word | `String` |
| `text` | the rest of the line | `String`, or `ctx.text("name")` |
| `int`, `number` | `5`, `2.5` | `i32`, `u32`, `f64`... |
| `bool` | `true` or `false` | `bool` |
| `player` | someone online | `Player` |
| `item`, `block` | a name | `Item`, `String` |
| `easy\|normal\|hard` | one of these | `String` |

The `?` after something means: if this doesn't work, stop and tell the player why. A handler that uses `?` ends with `Ok(())`.

**With subcommands**

```rust
server.command("team create <name>", |ctx| ctx.reply(format!("&aCreated {}", ctx.text("name"))));
server.command("team leave", |ctx| ctx.reply("&eYou left"));
```

**Only for operators, or with a permission**

```rust
server.command("boost", |ctx| {
    ctx.player()?.effect("speed", 3, seconds(20));
    Ok(())
}).permission("myplugin.boost");
server.command("night", |_| set_time_of_day(13000)).op();
```

Operators have every permission. Give one to a player with `player.grant("myplugin.boost")`, or in
`plugins/permissions.toml`.

**Say that something is wrong**

```rust
server.command("fly", |ctx| {
    let player = ctx.player()?; // tells the console that it can't fly
    if player.world() == the_end() {
        return Err("Not in the End".into());
    }
    player.allow_flight(!player.can_fly());
    Ok(())
});
```

**Run another command**

```rust
run_command("say The event starts now"); // as the console
player.run_command("spawn"); // as if they typed it
```

**Your own Tab suggestions.** What doesn't fit what is typed already is left out for you.

```rust
server.command("warp <name>", |ctx| {
    ctx.reply(format!("&aOff to {}", ctx.text("name")));
}).suggest("name", |_| ["spawn", "shop", "arena"]);

server.command("home <name>", |ctx| ctx.reply("&aWelcome home!")).suggest("name", |ctx| {
    // different for every player; `ctx` also knows the arguments before this one
    ctx.player().ok().and_then(|p| p.load::<Vec<String>>("homes")).unwrap_or_default()
});
```

### Text and screens

**Send a message, big text or text above the hotbar**

```rust
player.message("&7Only you see this");
broadcast("&eEveryone sees this");
player.title("&6Level up!", "&7You are now level 5");
player.action_bar(format!("&c{} health", player.health()));
```

**Make text clickable**

```rust
let yes = text("&a[Accept]").command("/tpaccept").hover("&7Click to accept");
player.message(format!("Someone wants to visit you. {yes}"));
```

If players have a mod, it may know a text in their language. The second text is for everybody else; `%s` stands for the `arg`s:

```rust
player.message(format!("&e{}", translated("mymod.invite", "%s invites you").arg("Alex")));
```

**Show a scoreboard at the side**

```rust
every(seconds(1), || {
    for p in players() {
        p.sidebar("&6&lMy Server", [
            String::new(),
            format!("&7Online: &f{}", players().len()),
            format!("&7Health: &c{}", p.health()),
        ]);
    }
});
```

**Show a boss bar**

```rust
let bar = boss_bar("&5The dragon awakens").color("purple").show_all();
countdown(60, move |left| {
    bar.set_progress(left as f32 / 60.0);
    if left == 0 {
        bar.remove();
    }
});
```

**Change the player list**

```rust
server.on_join(|e| {
    e.player.tab_list("&6My Server", "&7Have fun!");
    if e.player.is_op() {
        e.player.set_tab_name(format!("&c[Admin] {}", e.player));
    }
});
```

**Put floating text in the world**

```rust
server.on_start(|| {
    overworld().hologram((0.5, 66.0, 0.5), "&6&lWelcome!\n&7Type &e/kit &7to start");
});
```

### Players

**Teleport**

```rust
player.teleport((100.0, 70.0, 100.0)); // in the same world
player.teleport(nether().at((0.0, 80.0, 0.0)));
player.teleport(spawn_location());
if let Some(friend) = find_player("Alex") {
    player.teleport(friend);
}
```

**Heal, feed, give effects and levels**

```rust
player.restore(); // health and food
player.set_health(20);
player.damage(4); // 2 hearts
player.effect("jump_boost", 2, seconds(30));
player.add_xp(50);
player.set_gamemode(GameMode::Adventure);
```

**Make them fast, let them fly, throw them**

```rust
player.set_walk_speed(1.5);
player.allow_flight(true);
player.launch_forward(1.5);
```

**Play a sound**

```rust
player.sound("entity.player.levelup"); // only for them
player.world().sound(player, sound("entity.ender_dragon.growl").volume(0.5).pitch(1.5)); // for everyone near
```

**Find out what they look at**

```rust
if let Some(block) = player.target_block(20.0) {
    player.message(format!("That is {}", block.name()));
}
if let Some(entity) = player.target_entity(20.0) {
    entity.set_glowing(true);
    entity.set_on_fire(seconds(3)); // seconds(0) puts it out
    entity.set_max_health(40.0); // two rows of hearts, for players too
}
```

Questions with yes or no: `is_on_fire`, `is_glowing`, `is_invisible`, `is_silent`, `has_gravity`, `is_baby`, `is_tamed`,
`is_sitting`, and for players `is_sleeping`, `is_gliding`, `is_swimming`. Mobs can be changed too:

```rust
if let Some(wolf) = player.world().spawn("wolf", player.position()) {
    wolf.tame(player); // wolf.owner() is player.uuid() now
    wolf.set_baby(true);
}
for mob in player.nearby(10.0) {
    mob.set_target(None::<Entity>); // whom it attacks: nobody
}
```

`player.spectating()` is the entity a spectator looks through (after a click on it, or `/spectate`), if any.

**Do something with everyone, or with everyone near**

```rust
for p in players() {
    p.message("&bHi!");
}
for p in player.world().players_near(player, 10.0) {
    p.effect("glowing", 1, seconds(5)); // p.effects() tells which ones someone has
}
```

**Hide someone** from the world, the player list, `/list` and Tab suggestions

```rust
server.command("vanish", |ctx| {
    let me = ctx.player()?;
    me.hide(); // also from those who join later; me.show() ends it
    for p in players().iter().filter(|p| p.is_op()) {
        me.show_to(p); // operators still see them; there is also hide_from
    }
    Ok(())
}).op();
```

It ends when they leave or your plugin stops, so hide them again in `on_join` if it should last. What they do can still be
noticed: chat, join messages, sounds, doors that open. `player.can_see(other)` tells whether someone is hidden.

**Greet newcomers**

```rust
server.on_join(|e| {
    if !e.player.played_before() {
        broadcast(format!("&d{} is here for the first time!", e.player));
    }
});
```

### Items

**Give, count and take**

```rust
player.give("bread");
player.give(("arrow", 64));
if player.take("emerald", 5) {
    player.give("diamond"); // bought for 5 emeralds
} else {
    player.message(format!("&cYou only have {}", player.count("emerald")));
}
```

**Make a special item**, and recognise it later by its tag

```rust
let wand = item("blaze_rod")
    .name("&6Fire Wand")
    .lore(["&7Right click to shoot"])
    .glow()
    .tag("fire_wand");
player.give(&wand);

server.on_use_item(|e| {
    if e.item.has_tag("fire_wand") && e.player.cooldown("wand", seconds(1)) {
        e.player.shoot("small_fireball", 1.5);
    }
});
```

Players can rename items, but they can't change the tag (except in creative mode, where they can make any item).

**Dress someone up**

```rust
player.set_item(Slot::Helmet, item("diamond_helmet").enchant("protection", 4));
player.set_item(Slot::Chestplate, "diamond_chestplate");
player.set_held_item(item("diamond_sword").enchant("sharpness", 5).unbreakable());
```

`item("egg").max_stack()` and `item("diamond_sword").max_durability()` tell the limits of an item, `block.loot(tool)` what a block
would drop. The groups of the game are there too: `registry("tag/item")` lists those of items and
`tag("item", "swords")` gives the names inside, for example to pick a random one.

### Menus

**Open a chest with buttons.** Rows have 9 slots; the first slot is 0, the middle of 3 rows is 13.

```rust
server.command("menu", |ctx| {
    menu("&8What do you want?", 3)
        .fill("gray_stained_glass_pane")
        .button(11, item("compass").name("&aGo to spawn"), |click| {
            click.player.teleport(spawn_location());
            click.close();
        })
        .button(15, item("cake").name("&dA surprise"), |click| {
            click.player.give("cake");
            click.set_item(15, item("barrier").name("&cNo more cake"));
        })
        .open(ctx.player()?);
    Ok(())
});
```

Players can't take the items out. A button can open the next menu.

### A tab in the launcher

**Give the owner of the server buttons of their own**, next to Console and Settings. No design needed: you add things one after the other, and what can be used tells right there what was done with it.

```rust
let open = shared(true);
server.launcher_tab("Shop", move |tab| {
    tab.title("Shop");
    if let Some(on) = tab.switch("Open", open.get()) {
        open.set(on);
    }
    let offer = tab.field("Offer of the day", "20 % off");
    if tab.button("Tell everyone") {
        broadcast(format!("&6{offer}"));
    }
    for player in players() {
        tab.row(player.name(), |row| {
            if row.button("Give a cake") {
                player.give("cake");
            }
        });
    }
});
```

There also are `text`, `line`, `choice`, `bar` and `table`. The function runs about once a second while somebody looks at the tab, so it always shows how things are now; don't do slow work in it. If it returns an error, the launcher shows it.

The owner has to turn the tab on: in the launcher under **Plugins**, with **Show tab**. Without the launcher nothing happens, so offer important things as commands too. The complete example is [launcher-tab](../examples/plugins/launcher-tab/src/lib.rs).

The launcher also has a **Config** button for every plugin. It shows what you declare with `config!`, and your `///` comments are the explanations, so write them for the owner.

### The world

**Look at blocks and change them**

```rust
let world = overworld();
if world.block((10, 64, 10)) == "chest" {
    world.set_block((10, 65, 10), "oak_stairs[facing=north]");
}
world.fill((0, 100, 0), (10, 100, 10), "glass");
world.replace((0, 60, 0), (20, 70, 20), "stone", "gold_block"); // both change at most 500,000 blocks
if player.block_below().is("#logs") {
    player.message("You stand on a tree"); // names with # are groups of blocks
}
```

**Put things into chests, or take them out.** This works for everything that holds items: barrels, furnaces, hoppers, shulker
boxes. A double chest is one container.

```rust
if let Some(chest) = overworld().block((10, 64, 10)).container() {
    chest.set_item(13, item("diamond").name("&bFirst prize"));
    let rest = chest.add(("bread", 100)); // where there is room
    if !rest.is_empty() {
        log!("{} bread didn't fit", rest.amount());
    }
    if chest.take("emerald", 5) {
        log!("sold, now there are {} emeralds", chest.count("emerald"));
    }
    player.open_container(chest); // from any distance
}
player.ender_chest().add("cookie"); // player.opened_container() is what they look into right now
```

**Write on signs and read them**

```rust
server.on_click_block(|e| {
    let Some(sign) = e.block.sign() else { return };
    if sign.line(0) == "[Heal]" {
        e.cancel(); // don't open the editor
        e.player.restore();
        sign.set_line(1, format!("&2last: {}", e.player));
        sign.set_glowing(true);
    }
});
server.on_sign_edit(|e| {
    if e.lines[0] == "[Heal]" && !e.player.is_op() {
        e.lines[0] = "&cnot allowed".into();
    }
});
```

**Change what blocks drop**

```rust
server.on_block_break(|e| {
    if e.block == "iron_ore" {
        e.set_drops([("iron_ingot", 2)]);
        e.set_xp(3);
    } else if e.block == "#leaves" && chance(0.05) {
        e.add_drop("apple"); // e.drops() tells what there is already
    } else if e.block == "spawner" {
        e.no_drops();
    }
});
```

**Find the ground**

```rust
let (x, z) = (random(-500..500), random(-500..500));
let y = overworld().surface(x, z);
player.teleport(overworld().at((x as f64 + 0.5, y as f64, z as f64 + 0.5)));
```

**Make effects**

```rust
let (world, place) = (player.world(), player.position());
world.particles(place, particles("flame").count(50).spread(1.0));
world.particles(place, particles("dust").color(0xff00ff).size(2.0));
world.firework(place, "star", &[0xff0000, 0xffff00]);
world.lightning(place + Pos::new(5.0, 0.0, 0.0));
world.explode(place, 3.0);
```

**Change time and weather**

```rust
set_time_of_day(1000); // morning; noon is 6000, midnight 18000
set_weather("thunder"); // or "clear", "rain"; weather() tells what it is now
```

### Entities

**Spawn a boss**

```rust
if let Some(boss) = overworld().spawn("zombie", player.position()) {
    boss.set_name("&4&lThe Boss");
    boss.set_glowing(true);
    boss.equip(Slot::Hand, "diamond_axe");
    boss.effect("strength", 2, minutes(10));
}
```

**Remove everything near**

```rust
for entity in player.nearby(30.0) {
    if entity.is("creeper") {
        entity.remove();
    }
}
```

**Stop mobs from spawning**

```rust
server.on_mob_spawn(|e| {
    if e.entity.is("phantom") {
        e.cancel();
    }
});
```

### Time

**Do something later, or again and again**

```rust
after(seconds(5), || broadcast("&e5 seconds have passed"));
every(minutes(10), || broadcast("&eDon't forget to vote!"));
countdown(10, |left| match left {
    0 => broadcast("&a&lGO!"),
    1..=3 => broadcast(format!("&c{left}...")),
    _ => {}
});
```

**Stop a timer**

```rust
let timer = every(seconds(1), || broadcast("tick"));
after(seconds(10), move || timer.cancel());
```

Inside a timer, `stop_this_timer()` does it.

**Limit how often something can be used**

```rust
server.command("feed", |ctx| {
    let player = ctx.player()?;
    if !player.cooldown("feed", minutes(5)) {
        return Err("Wait a bit before you do that again".into());
    }
    player.set_food(20);
    Ok(())
});
```

**How is the server doing?**

```rust
let p = performance();
broadcast(format!("{:.1} TPS, {:.1} ms per tick, {} MB of memory", p.tps, p.mspt, p.memory >> 20));
```

20 TPS is good. Above 50 ms per tick the server can't keep up.

### Remember things

**While the server runs.** Several handlers can use the same `shared` value:

```rust
let broken = shared(0);
server.on_block_break(move |_| broken.edit(|n| *n += 1));
server.command("broken", move |ctx| ctx.reply(format!("{} blocks so far", broken.get())));
```

**For each player**

```rust
let score = per_player(0);
server.on_block_break(move |e| {
    score.edit(e.player, |s| *s += 1);
    e.player.action_bar(format!("&eScore: {}", score.get(e.player)));
});
```

**For good**, also after a restart

```rust
server.on_join(|e| {
    let visits: u32 = e.player.load("visits").unwrap_or(0) + 1;
    e.player.save("visits", &visits);
    e.player.message(format!("&aVisit number {visits}"));
});
server.command("setspawn", |ctx| {
    save("spawn", &ctx.player()?.location()); // for the whole plugin
    Ok(())
}).op();
server.command("spawn", |ctx| {
    let place: Location = load("spawn").ok_or("There is no spawn yet")?;
    ctx.player()?.teleport(place);
    Ok(())
});
```

All of that can be 128 MB. For more, use [files](#files).

You can save numbers, text, `bool`, lists, `Location`, `Player`, `Item` and your own types with `#[data]`:

```rust
#[data]
#[derive(Default)]
struct Stats {
    kills: u32,
    best_time: Option<u32>,
}

let mut stats: Stats = player.load("stats").unwrap_or_default();
stats.kills += 1;
player.save("stats", &stats);
```

**Show the best players**

```rust
let mut top: Vec<(String, u32)> = load_all_players("visits");
top.sort_by_key(|(_, visits)| std::cmp::Reverse(*visits));
for (name, visits) in top.iter().take(10) {
    player.message(format!("&e{name}: &f{visits}"));
}
```

**Let the server owner change settings**

```rust
use gourd_plugin::*;

config! {
    struct Config {
        /// Shown to everyone who joins.
        welcome: String = "&aWelcome!",
        max_homes: u32 = 3,
        starter_items: Vec<String> = ["stone_sword", "bread"],
    }
}

#[plugin(name = "Settings")]
fn main(server: &mut Setup) {
    let config = Config::load();
    server.on_join(move |e| {
        e.player.message(&config.welcome);
        config.starter_items.iter().for_each(|i| e.player.give(i));
    });
}
```

This writes `plugins/Settings/config.toml` with the defaults and your comments. After changing it, run `/plugin reload Settings`.

### Other plugins

**Offer something to other plugins, and use it**

```rust
// in one plugin
server.service("bank.balance", |player: Player| player.load::<i32>("money").unwrap_or(0));
// in another one
let money: i32 = call_service("bank.balance", &player)?;
player.message(format!("&6You have {money} coins"));
```

**Tell all other plugins that something happened**

```rust
emit("arena.finished", &player); // here
server.on_message("arena.finished", |winner: Player| winner.give("cake")); // there
```

### Luck

```rust
let dice = random(1..=6);
if chance(0.1) {
    player.message("&6Lucky!"); // happens 1 out of 10 times
}
let prize = pick(&["diamond", "coal", "stick"]).unwrap_or(&"dirt");
player.give((prize, dice));
```

## Big plugins

You don't need this chapter for a normal plugin. It is for those that read their own files, talk to the internet or to client
mods, or let other kinds of clients in.

### Files

A plugin has the folder `plugins/<its name>/` for itself and needs no permission for it. Names use `/` and are always
inside that folder:

```rust
write_file("arenas/desert.txt", "size 20\nplayers 8")?;
append_file("wins.log", format!("{player} won\n"))?;
for file in list_files("arenas") {
    log!("{} has {} bytes: {}", file.path, file.size, read_file(&file.path)?);
}
if file_exists("old.txt") {
    delete_file("old.txt")?;
}
```

`list_files("")` lists everything, subfolders too. `read_bytes` is for files that aren't text. `write_file` replaces the whole
file at once: if the power goes out, the old or the new content is there, never half of it.

Names with `..`, `\`, `:`, a `/` at the start and those that Windows doesn't like (`con`, `a.`) are refused on every system, and
links that lead out of the folder aren't followed. A file can have 32 MB, the folder 1 GB and 20 000 files.

To save much and often, put it into one or a few files and write them every few seconds from a [worker](#workers), so that the
game doesn't wait for the disk.

### Commands and events at any time

`server.command` and `server.on_...` only work in `main`. These work everywhere, and can be taken back:

```rust
let party = new_command("party <what>", |ctx| ctx.reply(format!("Let's {}", ctx.text("what"))))
    .description("Starts a party")
    .alias("p")
    .add()?;
let quiet = listen(|e: &mut ChatEvent| e.cancel());
after(minutes(5), move || {
    party.remove();
    quiet.remove();
});
```

The type of the event says which one it is: `on_block_break` is `BlockBreakEvent`, and so on. Tab completion of all players is
updated by itself, once per tick. A command may have the name of one of the server's commands and replaces it until it is
removed; the name of another plugin's command is refused. To add several commands with the same first word, use
`add_commands([new_command("team join", ...), new_command("team leave", ...)])`.

### Workers

A worker is a second copy of your plugin on its own thread. Use one for work that takes long, and for everything with the
[network](#network): it wakes up at once when something arrives, while the game only looks 20 times per second.

```rust
use gourd_plugin::*;

#[data]
enum Job {
    Count(u32),
}

#[plugin(name = "Primes")]
fn main(server: &mut Setup) -> Result {
    let worker = start_worker(work, "hello".to_string())?;
    worker.on_message(|found: u32| broadcast(format!("Found {found} primes")));
    server.command("primes <limit:int>", move |ctx| worker.send(&Job::Count(ctx.arg("limit")?)));
    Ok(())
}

// this runs in the worker
fn work(worker: Worker, greeting: String) {
    log!("{greeting} from the worker");
    let main = worker.main();
    worker.on_message(move |job: Job| match job {
        Job::Count(limit) => {
            let prime = |n: &u32| (2..*n).take_while(|d| d * d <= *n).all(|d| n % d > 0);
            main.send(&((2..limit).filter(prime).count() as u32))
        }
    });
}
```

- It is a **copy**: it shares no variables with the rest of the plugin. Both sides send each other messages, of any type with
  `#[data]`. Put big blocks of bytes into `Bytes`, that is faster than `Vec<u8>`.
- It can't see or change the game. `players()` is empty there. Files, timers, `log!` and `fetch` work.
- A handler in a worker may take 2 seconds, the start of a worker 30. It can use 256 MB of memory, all workers together 1 GB.
- If it crashes, it starts again from the beginning, and `worker.on_restart(...)` tells you. After 5 crashes in 10 minutes the
  plugin is turned off.
- A message to the main part arrives with the next tick, so don't send one for every packet.
- `worker.every(Duration::from_millis(20), ...)` can be faster than a tick.

### Permission of the owner

Some things could harm the owner of the server or the players, so nothing of this works until the owner allows it. Ask for all
your plugin needs, at once:

```rust
if !server.needs([Permit::ListenUdp(24454), Permit::Connect("example.com:443".into())]) {
    return Ok(()); // the log tells the owner what to do
}
```

The log then shows what the plugin wants, and the lines to put into `gourd.toml`:

```toml
[plugins."My Plugin"]
listen = ["udp:24454"]
connect = ["example.com:443"]
```

After that, `/plugin reload My Plugin` is enough. **If you are the owner, this is what you allow:**

| In `gourd.toml` | The plugin may | What can go wrong |
|---|---|---|
| `listen = ["udp:24454", "tcp:8080"]`, also `"udp:19132-19140"` | take packets or connections from anyone who can reach that port | Everyone on the internet can talk to the plugin. A mistake in it can give away what the plugin knows. |
| `connect = ["example.com:443"]`, also `"*.example.com:443"`, `"example.com"` for all ports | send and get data there | The plugin can send everything it knows there: names, addresses, chat. |
| `connect = ["*"]` | the same with the whole internet | As above, and you can't tell where it goes. |
| `virtual_players = true` | let in players, without the server checking who they are | The plugin can let in anyone under any name and account, **also yours with all your rights**. |
| `translate = true` | read and change everything between the server and clients of other versions | It sees their commands and private messages, and can do anything in their name. It can't see clients with the version of the server. |

`"*"` never means computers in your own network, such as `192.168.1.5`, or the server's own computer. If a plugin needs one, for
example for a database, write the address itself: `connect = ["127.0.0.1:3306"]`. A name on the internet that secretly leads
home is refused, too.

### Network

**Get something from the web.** This needs no worker:

```rust
fetch("https://example.com/news.txt").send(move |answer| {
    match answer {
        Ok(a) if a.is_ok() => player.message(a.text()),
        Ok(a) => log!("the web server says {}", a.status),
        Err(e) => log!("{}", e.message()),
    }
})?;
```

`.header(name, value)`, `.method("PUT")`, `.body(...)` and `.json(&value)` change what is sent, `a.json::<MyType>()?` reads an
answer. It takes at most 30 seconds and 16 MB.

**Open a port.** Sockets only exist in workers:

```rust
fn talk(worker: Worker, port: u16) -> Result {
    let udp = worker.listen_udp(port)?;
    udp.on_packet(move |from, data| udp.send(from, data));

    let tcp = worker.listen_tcp(port)?;
    tcp.on_connect(|c| {
        c.on_data(move |data| c.send(data));
        c.on_close(|why| log!("gone: {why}"));
    });
    Ok(())
}
start_worker(talk, 24454)?;
```

The port opens on the same address as the server (`address` in `gourd.toml`). `worker.listen_udp_at("192.168.1.5:24454".parse()?)`
chooses another address of the computer. Port 0 takes any free one, `udp.address()?` tells
which; the owner then has to allow `"udp:0"`. A connection knows both ends: `c.address()` and `c.local_address()`.

A UDP socket can only send to addresses that sent it something in the last minutes. If packets come faster than the worker
reads them, some are lost, like on the internet, but the game doesn't get slower (`udp.waiting()` tells how many are waiting). TCP gives you pieces of any size, not the
pieces that were sent. When the plugin is reloaded or crashes, all of this is closed.

On one computer, a packet to a worker and back takes about 0.2 milliseconds, instead of up to 50 through the game.

`random_bytes`, `aes_gcm_encrypt`, `aes_gcm_decrypt` and `aes_ctr` use the fast encryption of the server.

### Client mods

Mods and servers talk on *channels* with names such as `mymod:hello`:

```rust
server.channel("mymod:hello", |player, data| {
    let version = PacketReader::new(data).varint()?;
    log!("{player} has version {version}");
    player.send_payload("mymod:hello", &PacketWriter::new().string("Welcome").finish());
    Ok(())
});
server.command("mods", |ctx| {
    let p = ctx.player()?;
    ctx.reply(format!("You play with {}. Mod: {}", p.brand(), p.has_channel("mymod:hello")));
    Ok(())
});
```

The server tells clients about your channels as Fabric expects it. Everything a client sends could be made up, so check it.

Some mods want to talk *before* the player is in the world. While you `hold` someone, they stay in front of the loading screen:

```rust
server.channel("mymod:version", |_, _| ());
server.on_connecting(|c| {
    c.hold();
    c.send_payload("mymod:version", &[1]);
});
server.on_connecting_payload(|c, channel, data| {
    if channel == "mymod:version" && data == [1] {
        c.release();
    } else {
        c.kick("Please update the mod");
    }
});
```

A client without the mod never answers, so release those after a moment, or everyone needs the mod. After 30 seconds the
server ends the connection.

### Players without a Java client

With `virtual_players = true` a worker can let someone join and play for them: it gets the packets a Java client would get, and
sends those a Java client would send. That is how a plugin can translate for another game. For everybody else, and for all
other plugins, it is a normal player.

```rust
fn play(worker: Worker, _: ()) -> Result {
    let who = VirtualPlayer::new("Gerda", 0x1234, "203.0.113.5:4000".parse()?);
    let c = worker.join_player(who)?;
    let (alive, answer) = (packet_id("play_s2c", "keep_alive"), packet_id("play_c2s", "keep_alive"));
    c.on_packet(move |packet| if packet.id == alive { c.send(answer, packet.data) } else { Ok(()) });
    c.on_close(|| log!("Gerda is gone"));
    Ok(())
}
start_worker(play, ())?;
```

- The connection starts in the world: there is no login. Check yourself that they are who they say.
- `VirtualPlayer::new(name, uuid, address).skin(value, signature)`: use UUIDs that no real account has, always the same for the
  same person, because inventory, bans and rights belong to the UUID.
- You must answer `keep_alive`, `player_position` (with `accept_teleportation`) and `chunk_batch_finished` (with
  `chunk_batch_received`), or no more chunks come and the player is thrown out.
- Bans, the whitelist and the player limit count for them too; they get a `disconnect` packet then.
- `online_mode()` tells whether the server checks accounts. If it does, your plugin must check its players just as strictly.
- Texts in packets often are only a key like `multiplayer.player.joined`, which clients translate. `english_texts()` has them all.
- `tag("item", "planks")` lists what is in a tag, and `registry("tag/item")` the names of all tags of items.
- `packet_id` looks up a number by name, so that your plugin survives a new version. Do it once, not for every packet.

### Clients of other versions

With `translate = true` your plugin can stand between the server and clients with other protocol numbers. The
[docs of `Translator`](../crates/gourd-plugin/src/translator.rs) and the example
[other-version](../examples/plugins/other-version/src/lib.rs) show how.

```rust
use gourd_plugin::*;

struct Older {
    chat: i32,
}
impl Translator for Older {
    fn new(client: Client) -> Self {
        log!("someone with version {} from {}", client.protocol, client.address);
        Older { chat: packet_id("play_c2s", "chat") }
    }
    fn from_client(&mut self, packet: Packet, wire: &mut Wire) -> Result {
        match packet.id {
            // the number was another one
            5 => wire.pass_as(self.chat),
            _ => wire.pass(),
        }
        Ok(())
    }
    fn from_server(&mut self, packet: Packet, wire: &mut Wire) -> Result {
        // one packet can become none, one or many
        wire.to_client(packet.id, packet.data);
        Ok(())
    }
}

#[plugin(name = "Older Clients")]
fn main(server: &mut Setup) -> Result {
    server.translator::<Older>(&[770, 771])
}
```

- There is one `Older` for each connection, from the first packet (the handshake) to the last, also for the server list. You have
  to keep track of the state yourself: the same number means something else during login.
- Compression and encryption are done for you. A translator can't see the keys.
- You don't have to change the protocol number in the handshake or in the server list.
- Clients before 26.4 (protocol 778) log in with an older kind of encryption. The server speaks it with them, so your translator
  sees `login_s2c` `key`, `login_c2s` `key` and no `apply_options` as in 26.3 and passes them on. `login_finished` is the new
  one and has to be changed.
- Translators run in workers of their own, up to one for each processor core (at most 8). `Translator::prepare` runs once in each,
  for big tables. A crash disconnects only the clients of that worker.
- Clients with the version of the server never touch any of this.

**How much it costs.** 50 clients that each load 280 chunks at once (922 MB before compression, 35 000 packets) took about 9.5
seconds of processor time without a translator, 9 with one installed that nobody uses, and 10.5 with one that all of them use and
that copies every packet. Such runs differ by a second anyway. So the way through the plugin is cheap; what counts is
what yours does with a chunk.

## All events

Everything has `e.player` unless noted. Those with a ✋ can be stopped with `e.cancel()`.

| Event | When | What it has |
|---|---|---|
| `on_join`, `on_quit` | someone joins or leaves | `message` (can be changed) |
| `on_chat` ✋ | a chat message | `message`, `format` (can be changed) |
| `on_command` ✋ | someone types a command, before it runs | `command` (can be changed) |
| `on_move` ✋ | someone moves on their own; keep this one short | `from`, `to`, `changed_block()` |
| `on_ride_move` ✋ | the boat or animal they steer moves, or the minecart they sit in; just as often | `vehicle`, `from`, `to` |
| `on_teleport` ✋ | a command, plugin, portal, ender pearl or chorus fruit moves someone | `from`, `to` (can be changed) |
| `on_change_world` | they arrived in another world | `from` |
| `on_block_break` ✋ | | `block`, `drops()`, `set_drops(...)`, `add_drop(...)`, `no_drops()`, `xp()`, `set_xp(...)` |
| `on_block_place` ✋ | | `block` |
| `on_click_block` ✋, `on_hit_block` ✋ | right click, left click on a block | `block`, `item` |
| `on_use_item` ✋ | right click with an item | `item` |
| `on_swing` | any left click | `item` |
| `on_click_entity` ✋ | right click on an entity | `entity`, `item` |
| `on_damage` ✋ | anything living is hurt, or an armour stand, boat or picture is hit | `target`, `attacker`, `amount` (can be changed), `player()`, `cause()` such as `"fall"` |
| `on_death` | anything living dies | `entity`, `killer`, `player()`, `cause()`, `message()`, `set_message(...)`, `keep_inventory()`, `drops()`, `set_drops(...)`, `add_drop(...)`, `no_drops()` |
| `on_consume` ✋ | someone finishes eating or drinking | `item`, `is_drink()` |
| `on_respawn` | | `location` (can be changed) |
| `on_drop_item` ✋, `on_pickup_item` ✋ | | `item` |
| `on_inventory_click` ✋ | a click in a window | `slot`, `button`, `item` |
| `on_creative_click` ✋ | someone in creative mode puts an item into a slot of their inventory | `slot`, `item` |
| `on_open_container` ✋, `on_close_container` | a chest, furnace or anything else with a window | `block`; `entity` for minecarts, boats and animals |
| `on_craft`, `on_enchant` | they took what they crafted or smelted, or enchanted something | `item`; `levels` |
| `on_swap_hands` ✋ | the F key | `hand`, `off_hand` |
| `on_sign_edit` ✋ | they finished writing | `block`, `front`, `lines` (can be changed) |
| `on_bucket` ✋ | a bucket is filled or emptied | `block`, `item`, `fill` |
| `on_fish` ✋ | they caught something | `item` |
| `on_tool_break` | something is worn out | `item` |
| `on_mob_spawn` ✋ | a mob appears | `entity` |
| `on_sneak`, `on_hotbar_change` | | `sneaking`, `slot` and `item` |
| `on_jump`, `on_sprint` | | nothing; `sprinting` |
| `on_toggle_flight` ✋ | | `flying` |
| `on_gamemode_change` ✋ | | `gamemode` |
| `on_level_change`, `on_gain_xp` ✋ | | `from` and `to`; `amount` (can be changed) |
| `on_food_change` ✋ | the hunger bar goes up or down | `before`, `food` (can be changed) |
| `on_heal` ✋ | anything living gets health back | `entity`, `amount` (can be changed) |
| `on_enter_bed` ✋, `on_leave_bed` | | `block`; nothing |
| `on_advancement` | | `advancement`, such as `"story/mine_stone"` |
| `on_mount` ✋, `on_dismount` ✋ | anyone gets on or off a vehicle or animal | `entity`, `vehicle` |
| `on_target` ✋ | a mob is about to attack someone | `mob`, `target` |
| `on_tame` ✋ | | `entity` |
| `on_item_spawn` ✋ | an item appears on the ground | `entity`, `item` |
| `on_shoot` ✋ | an arrow, snowball or the like starts to fly | `projectile`, `shooter` |
| `on_explode` ✋ | before anything breaks | `location`, `source`, `power` (can be changed) |
| `on_projectile_hit` | | `projectile`, `shooter`, `location`, `target` |
| `on_step_on` ✋ | someone presses a pressure plate or tramples farmland | `entity`, `block` |
| `on_ignite` ✋, `on_block_burn` ✋ | fire appears, or destroys a block | `block`, `player`; `block` |
| `on_grow` ✋, `on_leaves_decay` ✋ | a plant grows, leaves without a tree vanish | `block` (what it becomes; what it was) |
| `on_weather_change` ✋, `on_lightning` ✋ | | `weather`; `location` |
| `on_tick` | 20 times per second; prefer `every` | `tick` |
| `on_start`, `on_stop` | the plugin starts or stops | nothing |

If two plugins listen to the same event, the one with the higher `priority` in `#[plugin(name = "...", priority = 10)]` goes
first. After a cancel the others don't see the event.

Events that your plugin causes itself, for example with `player.damage(4)`, reach your own handlers a moment later, when the
change has already happened. So you can't cancel your own doing, but other plugins can.

## When something goes wrong

Look at the log of the server first. It has the name of your plugin and usually the line in your code.

| You see | What it means |
|---|---|
| `there is no item "dimond". Did you mean "diamond"?` | a misspelled name; the plugin goes on without it |
| `closure may outlive the current function` | write `move` before the `\|e\|` |
| `crashed and was turned off: panicked at ...` | often an `unwrap()` on something that wasn't there; use `if let Some(x) = ...` or `?` |
| `it took longer than 2 seconds, maybe an endless loop` | a loop that never ends; use `every` for things that take time |
| `it used nearly all the time of the game` | many calls that are short, but too much together; do it less often or in a [worker](#workers) |
| `it isn't a Gourd plugin` | the `#[plugin]` above `main` is missing |
| `it was built for an older version of Gourd` | run `cargo update` in the project and build it again |

Print something to the log with `log!("the value is {x}")`; there also are `warn!` and `error!`. Rust's own `println!` shows nothing.

The complete list of functions, with examples, opens with `cargo doc --open` in your project.

**What plugins can't do**: use Rust's own `std::fs`, `std::net` and `std::thread`. There are [files](#files),
[network](#network) and [workers](#workers) instead. Libraries work if they don't need those three. A library that wants random
numbers through `getrandom` needs its "custom backend", which can call `random_bytes`.

There also are only the three worlds of the game; plugins can't add more.

## A little Rust

Enough to change the examples:

```rust
let name = "Alex"; // a value
let mut points = 0; // a value that can change
points += 5;

if points > 3 && name != "Steve" {
    log!("{name} has {points} points"); // {} puts values into text
}
for i in 1..=3 {
    log!("round {i}"); // 1, 2, 3
}
// Something that may not be there is an Option
match find_player(name) {
    Some(player) => player.message("found you"),
    None => log!("not online"),
}
```

A handler that uses values from outside needs `move`: `every(seconds(1), move || player.message("hi"))`. When you want more,
[the Rust book](https://doc.rust-lang.org/book/) is free and good.
