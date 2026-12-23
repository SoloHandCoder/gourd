//! Greets players, shows a scoreboard and a player list header. Everything can be changed in `plugins/Welcome/config.toml`.
use gourd_plugin::*;

config! {
    struct Config {
        /// Join message for everyone. {player} is the name.
        join: String = "&8[&a+&8] &7{player}",
        quit: String = "&8[&c-&8] &7{player}",
        /// For players who are here for the first time.
        first_join: String = "&6Everyone say hi to &e{player}&6, who is new here!",
        /// What new players get.
        starter_items: Vec<Gift> = [Gift { item: "stone_pickaxe".into(), count: 1 }, Gift { item: "bread".into(), count: 8 }],
        /// The scoreboard at the right. Leave it empty for none.
        sidebar: Vec<String> = ["", "&7Online: &f{online}", "&7Ping: &f{ping} ms", "", "&eHave fun!"],
        tab_header: String = "\n&6&lMy Gourd Server\n",
    }
}

#[data]
struct Gift {
    item: String,
    count: i32,
}

#[plugin(name = "Welcome")]
fn main(server: &mut Setup) {
    let config = Config::load();

    server.on_join(move |e| {
        let name = e.player.name();
        e.message = Some(config.join.replace("{player}", &name));
        e.player.tab_list(&config.tab_header, "");

        let visits: u32 = e.player.load("visits").unwrap_or(0) + 1;
        e.player.save("visits", &visits);
        if visits == 1 {
            broadcast(config.first_join.replace("{player}", &name));
            for gift in &config.starter_items {
                e.player.give((&gift.item, gift.count));
            }
        } else {
            e.player.message(format!("&aWelcome back! This is visit number {visits}."));
        }
    });
    server.on_quit(move |e| e.message = Some(config.quit.replace("{player}", &e.player.name())));

    every(seconds(2), move || {
        let everyone = players();
        for p in everyone.iter().filter(|_| !config.sidebar.is_empty()) {
            let fill = |l: &String| l.replace("{online}", &everyone.len().to_string()).replace("{ping}", &p.ping().to_string());
            p.sidebar("&6&lMy Gourd Server", config.sidebar.iter().map(fill));
        }
    });
}
