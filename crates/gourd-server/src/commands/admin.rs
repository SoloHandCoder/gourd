//! Running the server: operators, bans, whitelist, messages, information.
use super::args::Value;
use super::select::Selector;
use super::{Commands, Ctx, Outcome, Source};
use crate::access::{Ban, BannedIp, Op, User};
use crate::entity::EntityId;
use crate::net::NetEvent;
use gourd_protocol::Text;
use std::net::IpAddr;
use std::sync::atomic::Ordering;

pub fn register(c: &mut Commands) {
    c.add("help", 0, "Lists commands or explains one").on("[command:text@commands]", help).alias("?");
    c.add("list", 0, "Shows who is online").on("[uuids]", list);
    c.add("me", 0, "Says what you are doing").on("<action:text>", |c| {
        let text = c.str("action").unwrap_or_default();
        c.s.broadcast_message(Text::plain(format!("* {} {text}", c.source_name())));
        Ok(())
    });
    c.add("msg", 0, "Sends a private message").on("<targets:players> <message:text>", msg).alias("tell").alias("w");
    c.add("say", 2, "Sends a message to everyone").on("<message:text>", |c| {
        let text = c.str("message").unwrap_or_default();
        c.s.broadcast_message(Text::plain(format!("[{}] {text}", c.source_name())));
        Ok(())
    });
    c.add("stop", 4, "Saves and stops the server").on("", |c| {
        c.done("Stopping the server")?;
        c.s.stop.store(true, Ordering::Relaxed);
        Ok(())
    });
    c.add("save-all", 4, "Saves the world and all players").on("[flush]", |c| {
        c.s.save_all();
        c.done("Saved the game")
    });
    c.add("version", 0, "Shows the server version")
        .on("", |c| c.tell(format!("Gourd {} for Minecraft {} (protocol {})", env!("CARGO_PKG_VERSION"), gourd_data::VERSION, gourd_data::PROTOCOL)));
    c.add("tps", 2, "Shows how well the server keeps up").on("", |c| {
        let (tps, busy) = (c.s.timing.tps(), c.s.timing.mean_ms());
        let color = if tps > 19.0 {
            "green"
        } else if tps > 15.0 {
            "yellow"
        } else {
            "red"
        };
        c.tell(Text::plain("TPS: ").append(Text::plain(format!("{tps:.1}")).color(color)).append(format!(", {busy:.2} ms per tick").into()))
    });

    c.add("op", 3, "Makes players operators").on("<targets:profiles@not_op> [level:int(1..4)]", op);
    c.add("deop", 3, "Takes operator rights away").on("<targets:profiles@ops>", |c| {
        for u in accounts(c)? {
            if let Some(o) = c.s.access.op(u.uuid)
                && o.level > c.s.command_level(c.src)
            {
                return Err(format!("{} has a higher level than you", u.name).into());
            }
            let before = c.s.access.ops.len();
            c.s.access.ops.retain(|o| o.user.uuid != u.uuid);
            if c.s.access.ops.len() == before {
                return Err(format!("{} is not an operator", u.name).into());
            }
            c.s.access.save();
            refresh(c, &u);
            c.done(format!("{} is no longer an operator", u.name))?;
        }
        Ok(())
    });
    c.add("kick", 3, "Disconnects players").on("<targets:players> [reason:text]", |c| {
        let targets = c.targets("targets")?;
        let reason = c.str("reason").map_or_else(|| Text::translate("multiplayer.disconnect.kicked", []), Text::plain);
        for id in targets {
            let name = c.s.name_of(id);
            c.s.kick(id, reason.clone());
            c.done(format!("Kicked {name}{}", because(c)))?;
        }
        Ok(())
    });
    c.add("ban", 3, "Bans players").on("<targets:profiles> [reason:text]", |c| {
        let mut done = false;
        for u in accounts(c)? {
            if c.s.access.ban(u.uuid).is_some() {
                continue;
            }
            done = true;
            let ban = Ban::new(u.clone(), c.source_name(), c.str("reason"));
            c.s.access.bans.retain(|b| b.who != u);
            c.s.access.bans.push(ban);
            c.s.access.save();
            c.done(format!("Banned {}{}", u.name, because(c)))?;
            if let Some(id) = online(c, &u) {
                c.s.kick(id, Text::translate("multiplayer.disconnect.banned", []));
            }
        }
        if done { Ok(()) } else { Err("Nothing changed, they are already banned".into()) }
    });
    c.add("ban-ip", 3, "Bans an address, or that of a player").on("<target:word> [reason:text]", |c| {
        let target = c.word("target").unwrap_or_default();
        let ip: IpAddr = match (target.parse(), c.s.player_by_name(target)) {
            (Ok(ip), _) => ip,
            (_, Some(id)) => c.s.players[&id].conn.addr.ip(),
            _ => return Err("Neither an address nor an online player".into()),
        };
        let ip = ip.to_canonical();
        if c.s.access.ip_ban(ip).is_some() {
            return Err("Nothing changed, that address is already banned".into());
        }
        let ban = Ban::new(BannedIp { ip: ip.to_string() }, c.source_name(), c.str("reason"));
        c.s.access.ip_bans.retain(|b| b.who != ban.who);
        c.s.access.ip_bans.push(ban);
        c.s.access.save();
        c.done(format!("Banned address {ip}{}", because(c)))?;
        let there: Vec<EntityId> = c.s.players.values().filter(|p| p.conn.addr.ip().to_canonical() == ip).map(|p| p.body.id).collect();
        there.into_iter().for_each(|id| c.s.kick(id, Text::translate("multiplayer.disconnect.ip_banned", [])));
        Ok(())
    });
    c.add("pardon", 3, "Lifts a ban").on("<targets:profiles@banned>", |c| {
        for u in accounts(c)? {
            let before = c.s.access.bans.len();
            c.s.access.bans.retain(|b| b.who.uuid != u.uuid);
            if c.s.access.bans.len() == before {
                return Err(format!("{} is not banned", u.name).into());
            }
            c.s.access.save();
            c.done(format!("Unbanned {}", u.name))?;
        }
        Ok(())
    });
    c.add("pardon-ip", 3, "Lifts the ban of an address").on("<target:word@banned_ips>", |c| {
        let ip = c.word("target").unwrap_or_default().parse::<IpAddr>().map_err(|_| "Not an address")?.to_canonical();
        let before = c.s.access.ip_bans.len();
        c.s.access.ip_bans.retain(|b| b.who.ip.parse() != Ok(ip));
        if c.s.access.ip_bans.len() == before {
            return Err("That address is not banned".into());
        }
        c.s.access.save();
        c.done(format!("Unbanned address {ip}"))
    });
    c.add("banlist", 3, "Shows all bans").on("[kind:players|ips]", |c| {
        let a = &c.s.access;
        let players = a.bans.iter().map(|b| format!("{} was banned by {}: {}", b.who.name, b.source, b.reason()));
        let ips = a.ip_bans.iter().map(|b| format!("{} was banned by {}: {}", b.who.ip, b.source, b.reason()));
        let lines: Vec<String> = match c.word("kind") {
            Some("players") => players.collect(),
            Some(_) => ips.collect(),
            None => players.chain(ips).collect(),
        };
        c.tell(if lines.is_empty() { "There are no bans".into() } else { format!("There are {} bans:", lines.len()) })?;
        lines.into_iter().try_for_each(|l| c.tell(l))
    });
    c.add("whitelist", 3, "Controls who may join")
        .on("<state:on|off>", |c| {
            let on = c.word("state") == Some("on");
            if c.s.config.whitelist == on {
                return Err(format!("The whitelist is already turned {}", if on { "on" } else { "off" }).into());
            }
            c.s.config.whitelist = on;
            c.s.config.persist("whitelist", on);
            c.done(format!("The whitelist is now turned {}", if on { "on" } else { "off" }))
        })
        .on("list", |c| {
            let names: Vec<&str> = c.s.access.whitelist.iter().map(|u| u.name.as_str()).collect();
            c.tell(format!("{} whitelisted players: {}", names.len(), names.join(", ")))
        })
        .on("reload", |c| {
            c.s.access.reload();
            let ids: Vec<EntityId> = c.s.players.keys().copied().collect();
            ids.into_iter().for_each(|id| c.s.refresh_level(id));
            c.done("Read ops, bans and whitelist again")
        })
        .on("add <targets:profiles@not_listed>", |c| {
            for u in accounts(c)? {
                if c.s.access.whitelist.iter().any(|w| w.uuid == u.uuid) {
                    return Err(format!("{} is already whitelisted", u.name).into());
                }
                c.s.access.whitelist.push(u.clone());
                c.s.access.save();
                c.done(format!("Added {} to the whitelist", u.name))?;
            }
            Ok(())
        })
        .on("remove <targets:profiles@whitelist>", |c| {
            for u in accounts(c)? {
                let before = c.s.access.whitelist.len();
                c.s.access.whitelist.retain(|w| w.uuid != u.uuid);
                if c.s.access.whitelist.len() == before {
                    return Err(format!("{} is not whitelisted", u.name).into());
                }
                c.s.access.save();
                c.done(format!("Removed {} from the whitelist", u.name))?;
            }
            Ok(())
        });
}

fn because(c: &Ctx) -> String {
    c.str("reason").map_or_else(String::new, |r| format!(": {r}"))
}
fn online(c: &Ctx, u: &User) -> Option<EntityId> {
    c.s.players.values().find(|p| p.profile.uuid == u.uuid).map(|p| p.body.id)
}
fn refresh(c: &mut Ctx, u: &User) {
    if let Some(id) = online(c, u) {
        c.s.refresh_level(id);
    }
}

/// Accounts named by the `targets` argument, online or not. Names nobody here has heard of are looked up in the
/// background; the command then runs again with the answer.
fn accounts(c: &mut Ctx) -> Result<Vec<User>, Text> {
    let name = match c.value("targets") {
        Some(Value::Select(Selector::Name(n))) => n.clone(),
        Some(Value::Select(Selector::Uuid(u))) => u.to_string(),
        _ => return Ok(c.targets("targets")?.iter().filter_map(|i| c.s.players.get(i)).map(|p| (&p.profile).into()).collect()),
    };
    match c.s.find_account(&name) {
        Some(Some(u)) => Ok(vec![u]),
        Some(None) => Err(format!("There is no player called '{name}'").into()),
        None => {
            let (net, src, line, who) = (c.s.net.clone(), c.src, c.line.clone(), name.clone());
            std::thread::spawn(move || {
                let found = net.mojang.find_player(&who).map(|u| u.map(|(name, uuid)| User { uuid, name }));
                let _ = net.events.send(NetEvent::Account { name: who, found, src, line });
            });
            Err(Text::plain(format!("Looking up '{name}'...")).color("gray"))
        }
    }
}

fn help(c: &mut Ctx) -> Outcome {
    let level = c.s.command_level(c.src);
    if let Some(name) = c.str("command") {
        let name = name.trim_start_matches('/');
        let Some(found) = c.s.commands.find(name, level) else { return Err(format!("Unknown command '{name}'").into()) };
        c.tell(Text::plain(format!("/{name}")).color("gold").append(Text::plain(format!(" - {}", found.description)).color("white")))?;
        return found.usages().into_iter().try_for_each(|u| c.tell(Text::plain(format!("  /{name}{u}")).color("gray")));
    }
    for (name, command) in c.s.commands.list(level) {
        let line = Text::plain(format!("/{name}")).color("gold").append(Text::plain(format!(" - {}", command.description)).color("white"));
        c.tell(line)?;
    }
    Ok(())
}

fn list(c: &mut Ctx) -> Outcome {
    let uuids = c.word("uuids").is_some();
    let mut names: Vec<String> =
        c.s.players.values().map(|p| if uuids { format!("{} ({})", p.profile.name, p.profile.uuid) } else { p.profile.name.clone() }).collect();
    names.sort();
    c.tell(format!("There are {} of a max of {} players online: {}", names.len(), c.s.config.max_players, names.join(", ")))
}

fn msg(c: &mut Ctx) -> Outcome {
    let (from, text) = (c.source_name(), c.str("message").unwrap_or_default());
    let whisper = |t: String| {
        let mut t = Text::plain(t).color("gray");
        t.0["italic"] = true.into();
        t
    };
    for id in c.targets("targets")? {
        c.tell(whisper(format!("You whisper to {}: {text}", c.s.name_of(id))))?;
        c.s.reply(Source::Player(id), whisper(format!("{from} whispers to you: {text}")));
    }
    Ok(())
}

fn op(c: &mut Ctx) -> Outcome {
    let own = c.s.command_level(c.src);
    let level = c.int("level").unwrap_or(own);
    if level > own {
        return Err("You can't give more rights than you have".into());
    }
    for u in accounts(c)? {
        match c.s.access.op(u.uuid).map(|o| o.level) {
            Some(l) if l == level => return Err(format!("{} already is an operator", u.name).into()),
            Some(l) if l > own => return Err(format!("{} has a higher level than you", u.name).into()),
            _ => {}
        }
        c.s.access.ops.retain(|o| o.user.uuid != u.uuid);
        c.s.access.ops.push(Op { user: u.clone(), level, bypasses_player_limit: false });
        c.s.access.save();
        refresh(c, &u);
        c.done(format!("Made {} an operator (level {level})", u.name))?;
    }
    Ok(())
}
