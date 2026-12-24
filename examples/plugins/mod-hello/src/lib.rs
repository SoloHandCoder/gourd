//! Talks to a client mod on the channel `hello:world`: the mod sends its version, the server a greeting. Players who don't
//! have the mod notice nothing.
use gourd_plugin::*;

const CHANNEL: &str = "hello:world";

#[plugin(name = "Mod Hello")]
fn main(server: &mut Setup) {
    server.channel(CHANNEL, |player, data| {
        let version = PacketReader::new(data).varint()?;
        player.message(format!("&aYou use version {version} of the mod"));
        player.send_payload(CHANNEL, &PacketWriter::new().string("Hello from the server!").varint(version).finish());
        Ok(())
    });
    server.command("client <player>", |ctx| {
        let player: Player = ctx.arg("player")?;
        let has_mod = if player.has_channel(CHANNEL) { "has" } else { "doesn't have" };
        ctx.reply(format!("{player} plays with {} and {has_mod} the mod", player.brand()));
        Ok(())
    });
}
