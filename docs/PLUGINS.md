# Making plugins

A plugin changes what happens on your server: new commands, minigames, shops, protection, whole game modes. You write it in
Rust, but you need very little of the language to start. This guide goes from nothing to a running plugin, then answers
"how do I ...?" with code to copy.

- [Your first plugin](#your-first-plugin)
- [How plugins work](#how-plugins-work)
- [How do I ...?](#how-do-i-): [react to things](#react-to-things) · [commands](#commands) · [text](#text-and-screens) · [players](#players) · [items](#items) · [menus](#menus) · [world](#the-world) · [entities](#entities) · [time](#time) · [remember things](#remember-things) · [other plugins](#other-plugins)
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
plugin to others.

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
[protected regions](../examples/plugins/regions/src/lib.rs) and a
[spleef minigame](../examples/plugins/spleef/src/lib.rs).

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

**Your plugin can't break the server.** It runs in a sandbox: it can't touch files, and if it crashes or hangs, only that
plugin is turned off, with the reason in the log.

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
}
```

**Do something with everyone, or with everyone near**

```rust
for p in players() {
    p.message("&bHi!");
}
for p in player.world().players_near(player, 10.0) {
    p.effect("glowing", 1, seconds(5));
}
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

### The world

**Look at blocks and change them**

```rust
let world = overworld();
if world.block((10, 64, 10)) == "chest" {
    world.set_block((10, 65, 10), "oak_stairs[facing=north]");
}
world.fill((0, 100, 0), (10, 100, 10), "glass");
world.replace((0, 60, 0), (20, 70, 20), "stone", "gold_block");
if player.block_below().is("#logs") {
    player.message("You stand on a tree"); // names with # are groups of blocks
}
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
set_weather("thunder"); // or "clear", "rain"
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

## All events

Everything has `e.player` unless noted. Those with a ✋ can be stopped with `e.cancel()`.

| Event | When | What it has |
|---|---|---|
| `on_join`, `on_quit` | someone joins or leaves | `message` (can be changed) |
| `on_chat` ✋ | a chat message | `message`, `format` (can be changed) |
| `on_command` ✋ | someone types a command, before it runs | `command` (can be changed) |
| `on_move` ✋ | someone moves; keep this one short | `from`, `to`, `changed_block()` |
| `on_block_break` ✋, `on_block_place` ✋ | | `block` |
| `on_click_block` ✋, `on_hit_block` ✋ | right click, left click on a block | `block`, `item` |
| `on_use_item` ✋ | right click with an item | `item` |
| `on_swing` | any left click | `item` |
| `on_click_entity` ✋ | right click on an entity | `entity`, `item` |
| `on_damage` ✋ | anything living is hurt | `target`, `attacker`, `amount` (can be changed), `player()` |
| `on_death` | anything living dies | `entity`, `killer` |
| `on_respawn` | | `location` (can be changed) |
| `on_drop_item` ✋, `on_pickup_item` ✋ | | `item` |
| `on_inventory_click` ✋ | a click in a normal inventory | `slot`, `button`, `item` |
| `on_mob_spawn` ✋ | a mob appears | `entity` |
| `on_sneak`, `on_hotbar_change` | | `sneaking`, `slot` and `item` |
| `on_toggle_flight` ✋ | | `flying` |
| `on_explode` ✋ | before anything breaks | `location`, `source`, `power` (can be changed) |
| `on_projectile_hit` | | `projectile`, `shooter`, `location`, `target` |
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
| `it isn't a Gourd plugin` | the `#[plugin]` above `main` is missing |
| `it was built for an older version of Gourd` | run `cargo update` in the project and build it again |

Print something to the log with `log!("the value is {x}")`; there also are `warn!` and `error!`. Rust's own `println!` shows nothing.

The complete list of functions, with examples, opens with `cargo doc --open` in your project.

**What plugins can't do**: open files or network connections, or use threads. Libraries work if they don't need those.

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
