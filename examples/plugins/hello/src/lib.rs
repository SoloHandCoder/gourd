//! The smallest useful plugin: a command, two events and a timer.
use gourd_plugin::*;

#[plugin(name = "Hello")]
fn main(server: &mut Setup) {
    // "/hello" answers the player who runs it
    server.command("hello", |ctx| {
        let player = ctx.player()?;
        player.message(format!("&aHello, {player}!"));
        player.sound("entity.player.levelup");
        Ok(())
    });

    // big text for everyone who joins
    server.on_join(|e| e.player.title("&6Welcome", e.player.name()));

    // nobody may break diamond ore
    server.on_block_break(|e| {
        if e.block == "diamond_ore" {
            e.cancel();
            e.player.action_bar("&cThe diamonds stay here!");
        }
    });

    every(minutes(10), || broadcast("&eRemember to drink some water"));
}
