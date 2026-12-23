//! Commands about players and other entities.
use super::{Commands, Ctx, Outcome};
use crate::entity::{Body, EntityId, Kind, Vec3};
use crate::server::Server;
use crate::survival::{self, Cause};
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{component, damage_type};
use gourd_protocol::{ItemStack, Packet, Reader, Text};
use gourd_world::Dim;

pub fn register(c: &mut Commands) {
    c.add("gamemode", 2, "Changes the game mode").on("<mode:gamemode> [targets:players]", |c| {
        let (mode, targets) = (c.mode("mode").ok_or("Expected a game mode")?, c.targets("targets")?);
        for &id in &targets {
            c.s.set_gamemode(id, mode);
        }
        c.done(format!("Set the game mode of {} to {}", c.names(&targets), mode.name()))
    });
    c.add("defaultgamemode", 2, "Sets the game mode of new players").on("<mode:gamemode>", |c| {
        let mode = c.mode("mode").ok_or("Expected a game mode")?;
        c.s.config.gamemode = mode.name().into();
        c.s.config.persist("gamemode", mode.name());
        c.done(format!("The default game mode is now {}", mode.name()))
    });
    c.add("teleport", 2, "Moves players and entities")
        .on("<destination:entity>", to_entity)
        .on("<targets:entities> <destination:entity>", to_entity)
        .on("<location:vec3>", to_place)
        .on("<targets:entities> <location:vec3> [rotation:rotation]", to_place)
        .on("<targets:entities> <location:vec3> facing <look_at:vec3>", to_place)
        .on("<targets:entities> <location:vec3> facing entity <look_at_entity:entity>", to_place)
        .alias("tp");
    c.add("give", 2, "Gives items to players").on("<targets:players> <item:item> [count:int(1..)]", |c| {
        let (targets, item) = (c.targets("targets")?, c.item("item").ok_or("Expected an item")?);
        let (count, stack) = (c.int("count").unwrap_or(1), item.max_stack().max(1));
        if count > stack * 100 {
            return Err(format!("Can't give more than {} of that at once", stack * 100).into());
        }
        for &id in &targets {
            let mut left = count;
            while left > 0 {
                let n = left.min(stack);
                c.s.give(id, ItemStack { count: n, ..item.clone() });
                left -= n;
            }
        }
        c.done(format!("Gave {count} {} to {}", super::select::title_case(item.name()), c.names(&targets)))
    });
    c.add("clear", 2, "Removes items from inventories").on("[targets:players] [item:items] [max:int(0..)]", clear);
    c.add("effect", 2, "Gives or removes status effects")
        .on("give <targets:entities> <effect:effects> [seconds:int(1..1000000)] [amplifier:int(0..255)] [hide_particles:bool]", effect)
        .on("give <targets:entities> <effect:effects> infinite [amplifier:int(0..255)] [hide_particles:bool]", effect)
        .on("clear [targets:entities] [effect:effects]", |c| {
            let targets = c.targets("targets")?;
            let effects = c.ids("effect").map_or(vec![None], |e| e.into_iter().map(Some).collect());
            for &id in &targets {
                effects.iter().for_each(|&e| survival::clear_effect(c.s, id, e));
            }
            c.done(format!("Removed effects from {}", c.names(&targets)))
        });
    c.add("enchant", 2, "Enchants the item in hand").on("<targets:players> <enchantment:enchantment> [level:int(0..)]", enchant);
    c.add("experience", 2, "Changes or shows experience")
        .on("add <targets:players> <amount:int> [unit:points|levels]", |c| experience(c, true))
        .on("set <targets:players> <amount:int(0..)> [unit:points|levels]", |c| experience(c, false))
        .on("query <target:player> <unit:points|levels>", |c| {
            let id = c.target("target")?;
            let v = &c.s.players[&id].vitals;
            let (n, unit) = if c.word("unit") == Some("levels") {
                (v.xp_level, "levels")
            } else {
                ((v.xp_progress * needed(v.xp_level) as f32).round() as i32, "points")
            };
            c.tell(format!("{} has {n} experience {unit}", c.s.name_of(id)))
        })
        .alias("xp");
    c.add("kill", 2, "Kills players and entities").on("[targets:entities]", |c| {
        let targets = c.targets("targets")?;
        let names = c.names(&targets);
        for id in targets {
            let hurt = survival::hurt(c.s, id, f32::MAX, Cause::new(damage_type::GENERIC_KILL));
            // items, arrows and the like have no health
            if !hurt && let Some(e) = c.s.worlds.iter_mut().find_map(|w| w.entities.get_mut(&id)) {
                e.removed = true;
            }
        }
        c.done(format!("Killed {names}"))
    });
    c.add("damage", 2, "Hurts an entity")
        .on("<target:entity> <amount:float(0..)> [type:damage_type]", damage)
        .on("<target:entity> <amount:float(0..)> <type:damage_type> by <attacker:entity>", damage);
    c.add("spawnpoint", 2, "Sets where players respawn").on("[targets:players] [pos:pos]", |c| {
        let targets = c.targets("targets")?;
        let o = c.origin();
        let pos = c.block_pos("pos").unwrap_or_else(|| crate::entity::block_pos(o.pos));
        if !c.s.world(o.dim).in_height(pos.1) {
            return Err("That position is out of this world!".into());
        }
        for id in &targets {
            if let Some(p) = c.s.players.get_mut(id) {
                p.vitals.respawn = Some(crate::survival::RespawnPoint { dim: o.dim, pos, forced: true });
            }
        }
        c.done(format!("Set the spawn point of {} to {} {} {}", c.names(&targets), pos.0, pos.1, pos.2))
    });
    c.add("title", 2, "Shows big text on the screen")
        .on("<targets:players> <what:clear|reset>", |c| {
            let reset = c.word("what") == Some("reset");
            send(c, Packet::new(s2c::CLEAR_TITLES).bool(reset))
        })
        .on("<targets:players> <what:title|subtitle|actionbar> <text:component>", |c| {
            let id = match c.word("what") {
                Some("title") => s2c::SET_TITLE_TEXT,
                Some("subtitle") => s2c::SET_SUBTITLE_TEXT,
                _ => s2c::SET_ACTION_BAR_TEXT,
            };
            let text = c.text("text").ok_or("Expected a text")?;
            send(c, Packet::new(id).text(&text))
        })
        .on("<targets:players> times <fade_in:time> <stay:time> <fade_out:time>", |c| {
            let t = ["fade_in", "stay", "fade_out"].map(|n| c.int(n).unwrap_or(0));
            send(c, Packet::new(s2c::SET_TITLES_ANIMATION).i32(t[0]).i32(t[1]).i32(t[2]))
        });
    c.add("tellraw", 2, "Sends formatted text to players").on("<targets:players> <message:component>", |c| {
        let text = c.text("message").ok_or("Expected a text")?;
        for id in c.targets("targets")? {
            c.s.reply(super::Source::Player(id), text.clone());
        }
        Ok(())
    });
}

/// Sends a packet to every target.
fn send(c: &mut Ctx, p: Packet) -> Outcome {
    let (targets, b) = (c.targets("targets")?, p.build());
    for id in &targets {
        if let Some(p) = c.s.players.get(id) {
            p.conn.send_bytes(b.clone());
        }
    }
    c.done(format!("Changed the title of {}", c.names(&targets)))
}

/// Moves any entity anywhere.
fn move_entity(s: &mut Server, id: EntityId, dim: Dim, pos: Vec3, yaw: f32, pitch: f32) {
    let Some(b) = s.body_mut(id) else { return };
    let vehicle = b.vehicle.take();
    (b.yaw, b.head_yaw, b.pitch) = (yaw, yaw, pitch);
    if let Some(v) = vehicle.and_then(|v| s.body_mut(v)) {
        v.passengers.retain(|p| *p != id);
    }
    if s.players.contains_key(&id) {
        return s.change_dim(id, dim, pos);
    }
    let Some(from) = s.worlds.iter().position(|w| w.entities.contains_key(&id)) else { return };
    if let Some(mut e) = s.worlds[from].entities.remove(&id) {
        e.body.pos = pos;
        e.body.vel = [0.0; 3];
        e.body.fall_distance = 0.0;
        e.body.dim = dim;
        s.world_mut(dim).entities.insert(id, e);
    }
}
fn in_world(p: Vec3) -> bool {
    p[0].abs() <= 3e7 && p[2].abs() <= 3e7 && p[1].abs() <= 2e7
}
fn to_entity(c: &mut Ctx) -> Outcome {
    let (targets, to) = (c.targets("targets")?, c.target("destination")?);
    let Some(Body { dim, pos, yaw, pitch, .. }) = c.s.body(to).cloned() else { return Err("The destination is gone".into()) };
    for &id in &targets {
        move_entity(c.s, id, dim, pos, yaw, pitch);
    }
    c.done(format!("Teleported {} to {}", c.names(&targets), c.s.name_of(to)))
}
fn to_place(c: &mut Ctx) -> Outcome {
    let (targets, pos) = (c.targets("targets")?, c.vec3("location").ok_or("Expected a position")?);
    if !in_world(pos) {
        return Err("That position is out of this world!".into());
    }
    let look_at = match c.value("look_at_entity") {
        Some(_) => c.target("look_at_entity").ok().and_then(|e| c.s.body(e)).map(Body::eye),
        None => c.vec3("look_at"),
    };
    let (dim, rotation) = (c.origin().dim, c.rotation("rotation"));
    for &id in &targets {
        let Some(b) = c.s.body(id) else { continue };
        let (yaw, pitch) = match look_at {
            Some(at) => {
                let d = [at[0] - pos[0], at[1] - pos[1], at[2] - pos[2]];
                ((d[2].atan2(d[0]).to_degrees() - 90.0) as f32, -d[1].atan2(d[0].hypot(d[2])).to_degrees() as f32)
            }
            None => rotation.unwrap_or((b.yaw, b.pitch)),
        };
        move_entity(c.s, id, dim, pos, yaw, pitch);
    }
    c.done(format!("Teleported {} to {:.2} {:.2} {:.2}", c.names(&targets), pos[0], pos[1], pos[2]))
}

fn clear(c: &mut Ctx) -> Outcome {
    let targets = c.targets("targets")?;
    let (items, max) = (c.ids("item"), c.int("max").unwrap_or(i32::MAX));
    let mut total = 0;
    for &id in &targets {
        let Some(p) = c.s.players.get_mut(&id) else { continue };
        let mut left = if max == 0 { i32::MAX } else { max };
        let inv = &mut p.inventory;
        for stack in inv.slots.iter_mut().chain([&mut inv.cursor]) {
            if stack.is_empty() || !items.as_ref().is_none_or(|i| i.contains(&stack.id)) {
                continue;
            }
            // a maximum of 0 only counts
            let n = if max == 0 { stack.count } else { stack.take(left).count };
            left -= n;
            total += n;
        }
        if max != 0 {
            c.s.send_inventory(id);
        }
    }
    match (total, max) {
        (0, _) => Err(format!("No matching items on {}", c.names(&targets)).into()),
        (n, 0) => c.done(format!("Found {n} matching items on {}", c.names(&targets))),
        (n, _) => c.done(format!("Removed {n} items from {}", c.names(&targets))),
    }
}

fn effect(c: &mut Ctx) -> Outcome {
    let (targets, effects) = (c.targets("targets")?, c.ids("effect").ok_or("Expected an effect")?);
    let ticks = if c.word("infinite").is_some() { -1 } else { c.int("seconds").unwrap_or(30) * 20 };
    for &id in &targets {
        effects.iter().for_each(|&e| survival::add_effect(c.s, id, e, c.int("amplifier").unwrap_or(0), ticks));
    }
    let name = super::select::title_case(gourd_data::name_of("mob_effect", effects[0]));
    c.done(format!("Applied {name} to {}", c.names(&targets)))
}

fn enchant(c: &mut Ctx) -> Outcome {
    let (targets, enchantment, level) = (c.targets("targets")?, c.id("enchantment").ok_or("Expected an enchantment")?, c.int("level").unwrap_or(1));
    let name = gourd_data::name_of("enchantment", enchantment);
    let info = &gourd_data::ENCHANTMENTS[name];
    let max = info["max_level"].as_i64().unwrap_or(1) as i32;
    if level > max {
        return Err(format!("{name} only goes up to level {max}").into());
    }
    let fits = |item: &ItemStack| match info["supported_items"].as_str() {
        Some(t) if t.starts_with('#') => gourd_data::in_tag("item", t, item.id),
        Some(t) => gourd_data::strip_ns(t) == item.name(),
        None => info["supported_items"].as_array().into_iter().flatten().any(|t| t.as_str().map(gourd_data::strip_ns) == Some(item.name())),
    };
    let mut done = vec![];
    for id in targets {
        let Some(p) = c.s.players.get(&id) else { continue };
        let (slot, mut item) = (p.inventory.hand_slot(0), p.inventory.held().clone());
        if item.is_empty() || !fits(&item) {
            continue;
        }
        let mut all = item.component(component::ENCHANTMENTS).and_then(read_levels).unwrap_or_default();
        all.retain(|e| e.0 != enchantment as i32);
        if level > 0 {
            all.push((enchantment as i32, level));
        }
        item.set_component(component::ENCHANTMENTS, Packet::raw().list(all.into_iter(), |p, (e, l)| p.varint(e).varint(l)));
        c.s.set_slot(id, slot, item);
        done.push(id);
    }
    if done.is_empty() {
        return Err(format!("Nobody holds an item that supports {name}").into());
    }
    c.done(format!("Applied {} {level} to the item of {}", super::select::title_case(name), c.names(&done)))
}
/// (enchantment, level) pairs of an enchantments component.
fn read_levels(wire: &[u8]) -> Option<Vec<(i32, i32)>> {
    let mut r = Reader::new(wire);
    let n = r.len(1000).ok()?;
    (0..n).map(|_| Some((r.varint().ok()?, r.varint().ok()?))).collect()
}

/// Points from one level to the next.
fn needed(level: i32) -> i32 {
    match level {
        ..=14 => 7 + level * 2,
        15..=29 => 37 + (level - 15) * 5,
        _ => 112 + level.saturating_sub(30).saturating_mul(9),
    }
}
fn experience(c: &mut Ctx, add: bool) -> Outcome {
    let (targets, amount) = (c.targets("targets")?, c.int("amount").unwrap_or(0));
    let levels = c.word("unit") == Some("levels");
    for &id in &targets {
        if add && !levels {
            survival::add_xp(c.s, id, amount);
            continue;
        }
        let Some(p) = c.s.players.get_mut(&id) else { continue };
        let v = &mut p.vitals;
        if levels {
            v.xp_level = if add { v.xp_level.saturating_add(amount).max(0) } else { amount };
        } else if amount >= needed(v.xp_level) {
            return Err(format!("A player at level {} can have at most {} points", v.xp_level, needed(v.xp_level) - 1).into());
        } else {
            v.xp_progress = amount as f32 / needed(v.xp_level) as f32;
        }
        survival::send_all(c.s, id);
    }
    let (verb, to, unit) = (if add { "Gave" } else { "Set" }, c.names(&targets), if levels { "levels" } else { "points" });
    c.done(if add { format!("{verb} {amount} experience {unit} to {to}") } else { format!("{verb} the experience {unit} of {to} to {amount}") })
}

fn damage(c: &mut Ctx) -> Outcome {
    let (target, amount) = (c.target("target")?, c.float("amount").unwrap_or(0.0) as f32);
    let kind = c.id("type").unwrap_or(damage_type::GENERIC);
    let cause = match c.value("attacker") {
        Some(_) => Cause::by(kind, c.target("attacker")?),
        None => Cause::new(kind),
    };
    let name = c.s.name_of(target);
    let living =
        c.s.players.contains_key(&target) || c.s.worlds.iter().any(|w| w.entities.get(&target).is_some_and(|e| matches!(e.kind, Kind::Mob(_))));
    if !living || !survival::hurt(c.s, target, amount, cause) {
        return Err(Text::plain(format!("{name} can't be hurt by that right now")));
    }
    c.done(format!("Dealt {amount} damage to {name}"))
}
