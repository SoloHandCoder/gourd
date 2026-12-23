//! `/sethome`, `/home`, `/homes` and `/delhome`, saved for every player.
use gourd_plugin::*;
use std::collections::BTreeMap;

config! {
    struct Config {
        /// How many homes each player can have.
        max_homes: usize = 3,
        /// Seconds to stand still before the teleport.
        wait: u32 = 3,
    }
}

type Homes = BTreeMap<String, Location>;

fn homes(player: Player) -> Homes {
    player.load("homes").unwrap_or_default()
}
/// Without a name it's the home called "home".
fn name(ctx: &Ctx) -> String {
    ctx.arg("name").unwrap_or("home".to_string())
}

#[plugin(name = "Homes")]
fn main(server: &mut Setup) {
    let config = Config::load();

    server
        .command("sethome [name]", |ctx| {
            let player = ctx.player()?;
            let (name, mut homes) = (name(ctx), homes(player));
            if homes.len() >= config.max_homes && !homes.contains_key(&name) {
                return Err(format!("You can only have {} homes", config.max_homes).into());
            }
            homes.insert(name.clone(), player.location());
            player.save("homes", &homes);
            player.message(format!("&aHome &e{name}&a is set."));
            Ok(())
        })
        .description("Saves where you are");

    server
        .command("home [name]", |ctx| {
            let player = ctx.player()?;
            let name = name(ctx);
            let home = *homes(player).get(&name).ok_or(format!("You have no home called {name}"))?;
            let start = player.block_position();
            countdown(config.wait, move |left| {
                if player.block_position() != start {
                    stop_this_timer();
                    player.action_bar("&cYou moved!");
                } else if left > 0 {
                    player.action_bar(format!("&7Going home in &e{left}"));
                    player.sound("block.note_block.hat");
                } else {
                    player.teleport(home);
                    player.action_bar("&aWelcome home");
                    player.world().particles(player, ("portal", 50));
                    player.sound("entity.enderman.teleport");
                }
            });
            Ok(())
        })
        .description("Takes you home");

    server.command("delhome <name>", |ctx| {
        let player = ctx.player()?;
        let (name, mut homes) = (name(ctx), homes(player));
        homes.remove(&name).ok_or(format!("You have no home called {name}"))?;
        player.save("homes", &homes);
        player.message(format!("&aHome &e{name}&a is gone."));
        Ok(())
    });

    server.command("homes", |ctx| {
        let player = ctx.player()?;
        let homes = homes(player);
        if homes.is_empty() {
            return Err("You have no homes yet, use /sethome".into());
        }
        for (name, place) in homes {
            // names in chat can be clicked
            let link = text(format!("&e[{name}]")).command(format!("/home {name}")).hover("&7Click to go there");
            player.message(format!("{link} &7{place} in {}", place.world));
        }
        Ok(())
    });
}
