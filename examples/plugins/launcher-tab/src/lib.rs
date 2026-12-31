//! A tab in the launcher. Turn it on there under Plugins, "Show tab".
use gourd_plugin::*;

#[plugin(name = "Launcher Tab")]
fn main(server: &mut Setup) {
    let quiet = shared(false);
    let hush = quiet.clone();
    server.on_chat(move |e| {
        if hush.get() {
            e.cancel();
            e.player.message("&7The chat is off right now.");
        }
    });

    server.launcher_tab("Control", move |tab| {
        tab.title("Everyone");
        let text = tab.field("Message", "&6Hello everyone!");
        if tab.button("Send") {
            if players().is_empty() {
                return Err("Nobody is online to read it".into());
            }
            broadcast(text);
        }
        if let Some(on) = tab.switch("Quiet chat", quiet.get()) {
            quiet.set(on);
        }
        if let Some(time) = tab.choice("Time", ["Day", "Noon", "Night"], "Choose") {
            set_time_of_day(match time.as_str() {
                "Day" => 1000,
                "Noon" => 6000,
                _ => 13000,
            });
        }

        tab.line();
        tab.title(format!("Players ({})", players().len()));
        tab.bar("Speed of the server", performance().tps / 20.0);
        for player in players() {
            tab.row(player.name(), |row| {
                row.text(format!("&c{:.0} hearts", player.health() / 2.0));
                if row.button("Heal") {
                    player.heal(20);
                }
                if row.button("Give a cake") {
                    player.give("cake");
                }
            });
        }
        Ok(())
    });
}
