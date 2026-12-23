//! `/kit` opens a menu with kits to choose from, `/shop` one to buy things with emeralds.
use gourd_plugin::*;

/// What the shop sells: slot, item and price in emeralds.
fn goods() -> Vec<(usize, Item, i32)> {
    vec![
        (10, item("cooked_beef").count(16), 2),
        (12, item("ender_pearl").count(4), 5),
        (14, item("diamond_pickaxe").name("&bLucky Pickaxe").enchant("fortune", 3).enchant("efficiency", 5), 20),
        (16, item("golden_apple").count(2), 8),
    ]
}

/// Gives a kit, but only once per day.
fn give_kit(player: Player, name: &str, items: Vec<Item>) -> Result {
    let key = format!("kit-{name}");
    let last: u64 = player.load(&key).unwrap_or(0);
    let wait = (last + 24 * 60 * 60).saturating_sub(unix_time());
    if wait > 0 && !player.has_permission("kits.unlimited") {
        player.sound("entity.villager.no");
        player.message(format!("&cYou can take this kit again in {} hours.", wait / 3600 + 1));
        return Ok(());
    }
    player.save(&key, &unix_time());
    items.iter().for_each(|i| player.give(i));
    player.message(format!("&aYou got the &e{name}&a kit!"));
    player.sound("entity.player.levelup");
    Ok(())
}

fn open_kits(player: Player) {
    menu("&8Choose a kit", 3)
        .fill("gray_stained_glass_pane")
        .button(11, item("iron_sword").name("&cFighter").lore(["&7Sword, shield and steaks"]), |click| {
            click.close();
            give_kit(click.player, "fighter", vec![item("iron_sword"), item("shield"), item("cooked_beef").count(8)])
        })
        .button(13, item("bow").name("&aArcher").lore(["&7Bow and arrows"]), |click| {
            click.close();
            give_kit(click.player, "archer", vec![item("bow").enchant("power", 1), item("arrow").count(64)])
        })
        .button(15, item("iron_pickaxe").name("&eMiner").lore(["&7Tools and torches"]), |click| {
            click.close();
            give_kit(click.player, "miner", vec![item("iron_pickaxe"), item("iron_shovel"), item("torch").count(32)])
        })
        .open(player);
}

fn open_shop(player: Player) {
    let mut shop = menu("&2Shop", 3).icon(4, item("emerald").name(format!("&aYou have {} emeralds", player.count("emerald"))));
    for (slot, item, price) in goods() {
        let shown = item.clone().lore([format!("&7Price: &a{price} emeralds"), "&eClick to buy".into()]);
        shop = shop.button(slot, shown, move |click| {
            let player = click.player;
            if player.take("emerald", price) {
                player.give(&item);
                player.sound("entity.experience_orb.pickup");
                open_shop(player); // again, with the new number of emeralds
            } else {
                player.sound("entity.villager.no");
                player.action_bar("&cYou don't have enough emeralds");
            }
        });
    }
    shop.open(player);
}

#[plugin(name = "Kits")]
fn main(server: &mut Setup) {
    server.command("kit", |ctx| Ok(open_kits(ctx.player()?))).description("Choose a kit");
    server.command("shop", |ctx| Ok(open_shop(ctx.player()?))).description("Buy things with emeralds");
}
