//! Protects areas. Hit two corners with a golden axe, then `/region create <name>`. Only the owner and operators can build there.
use gourd_plugin::*;

#[data]
struct Region {
    name: String,
    owner: Player,
    world: World,
    corners: (BlockPos, BlockPos),
}
impl Region {
    fn contains(&self, block: &Block) -> bool {
        self.world == block.world() && block.pos.is_between(self.corners.0, self.corners.1)
    }
}

// a high priority, so other plugins don't act on things that are not allowed
#[plugin(name = "Regions", priority = 100)]
fn main(server: &mut Setup) {
    let regions: Shared<Vec<Region>> = shared(load("regions").unwrap_or_default());
    let corners = per_player((None, None));

    let allowed = move |player: Player, block: &Block| {
        let mine = regions.edit(|all| all.iter().find(|r| r.contains(block)).is_none_or(|r| r.owner == player));
        if !mine && !player.is_op() {
            player.action_bar("&cThis place is protected");
        }
        mine || player.is_op()
    };
    server.on_block_break(move |e| {
        if !allowed(e.player, &e.block) {
            e.cancel();
        }
    });
    server.on_block_place(move |e| {
        if !allowed(e.player, &e.block) {
            e.cancel();
        }
    });
    server.on_click_block(move |e| {
        if e.item == "golden_axe" {
            e.cancel();
            corners.edit(e.player, |c| c.1 = Some(e.block.pos));
            e.player.message(format!("&dSecond corner: {}", e.block.pos));
        } else if !allowed(e.player, &e.block) {
            e.cancel(); // chests and doors
        }
    });
    server.on_hit_block(move |e| {
        if e.item == "golden_axe" {
            e.cancel();
            corners.edit(e.player, |c| c.0 = Some(e.block.pos));
            e.player.message(format!("&dFirst corner: {}", e.block.pos));
        }
    });

    server
        .command("region create <name>", move |ctx| {
            let (player, name) = (ctx.player()?, ctx.text("name"));
            let (Some(a), Some(b)) = corners.get(player) else {
                return Err("Hit one corner with a golden axe and right-click the other first".into());
            };
            if regions.get().iter().any(|r| r.name == name) {
                return Err(format!("There already is a region called {name}").into());
            }
            // from the bottom to the top of the world
            let corners = (BlockPos::new(a.x, -64, a.z), BlockPos::new(b.x, 320, b.z));
            regions.edit(|all| all.push(Region { name: name.clone(), owner: player, world: player.world(), corners }));
            save("regions", &regions.get());
            player.message(format!("&aRegion &e{name}&a is yours now."));
            Ok(())
        })
        .permission("regions.create");

    server.command("region delete <name>", move |ctx| {
        let (player, name) = (ctx.player()?, ctx.text("name"));
        let found = regions.get().into_iter().find(|r| r.name == name).ok_or("There is no such region")?;
        if found.owner != player && !player.is_op() {
            return Err("This region isn't yours".into());
        }
        regions.edit(|all| all.retain(|r| r.name != name));
        save("regions", &regions.get());
        player.message("&aDeleted.");
        Ok(())
    });

    server.command("region list", move |ctx| {
        for r in regions.get() {
            ctx.reply(format!("&e{}&7 by {}, {} to {}", r.name, r.owner, r.corners.0, r.corners.1));
        }
    });
}
