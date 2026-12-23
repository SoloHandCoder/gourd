//! Items with powers. `/magic hook` and `/magic bow` give them, a tag on the item recognises them later.
use gourd_plugin::*;

fn grappling_hook() -> Item {
    item("fishing_rod").name("&bGrappling Hook").lore(["&7Right click to fly where you look"]).unbreakable().glow().tag("hook")
}
fn explosive_bow() -> Item {
    item("bow").name("&cExplosive Bow").lore(["&7Arrows explode where they hit"]).enchant("infinity", 1).tag("boom")
}

#[plugin(name = "Magic Items")]
fn main(server: &mut Setup) {
    server.command("magic hook", |ctx| Ok(ctx.player()?.give(grappling_hook()))).op();
    server
        .command("magic bow", |ctx| {
            let player = ctx.player()?;
            player.give(explosive_bow());
            player.give("arrow");
            Ok(())
        })
        .op();

    server.on_use_item(|e| {
        if !e.item.has_tag("hook") {
            return;
        }
        e.cancel(); // no fishing
        let player = e.player;
        let Some(target) = player.look(40.0, false) else {
            return player.action_bar("&cToo far away");
        };
        if !player.cooldown("hook", seconds(1.5)) {
            return player.action_bar("&cNot ready yet");
        }
        let way = target.pos - player.position();
        player.set_velocity(way.normalize() * (way.length() / 8.0).clamp(0.8, 3.0) + Pos::new(0.0, 0.4, 0.0));
        player.world().sound(player, "entity.fishing_bobber.throw");
        // a line of particles to the target
        for i in 0..20 {
            player.world().particles(player.eye_position() + way * (i as f64 / 20.0), "crit");
        }
    });

    server.on_projectile_hit(|e| {
        let Some(shooter) = e.shooter.and_then(|s| s.as_player()) else { return };
        if e.projectile.is("arrow") && shooter.held_item().has_tag("boom") {
            e.location.world.explode_by(e.location, 2.5, false, shooter);
            e.projectile.remove();
        }
    });
}
