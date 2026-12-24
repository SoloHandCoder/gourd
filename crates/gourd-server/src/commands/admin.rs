//! Running the server: operators, bans, whitelist, saving, messages, information.
use super::args::Value;
use super::select::Selector;
use super::{Commands, Ctx, Outcome, Source, join};
use crate::access::{Ban, BannedIp, Op, User};
use crate::entity::EntityId;
use crate::net::NetEvent;
use gourd_protocol::Text;
use std::net::IpAddr;
use std::sync::atomic::Ordering;

pub(super) fn register(c: &mut Commands) {
    c.add("help", 0, "Lists commands or explains one").on("[command:text@commands]", help).alias("?");
    c.add("list", 0, "Shows who is online").on("[uuids]", list);
    c.add("me", 0, "Says what you are doing").on("<action:message>", |c| {
        c.s.broadcast_message(tr!("chat.type.emote", c.source_name(), c.message("action")));
        Ok(1)
    });
    c.add("msg", 0, "Sends a private message").on("<targets:players> <message:message>", msg).alias("tell").alias("w");
    c.add("say", 2, "Sends a message to everyone").on("<message:message>", |c| {
        c.s.broadcast_message(tr!("chat.type.announcement", c.source_name(), c.message("message")));
        Ok(1)
    });
    c.add("stop", 4, "Saves and stops the server").on("", |c| {
        c.done(tr!("commands.stop.stopping"), 1)?;
        c.s.stop.store(true, Ordering::Relaxed);
        Ok(1)
    });
    c.add("save-all", 4, "Saves the world and all players; flush waits until everything is on the disk").on("[flush]", |c| {
        c.tell(tr!("commands.save.saving"), 1)?;
        if !c.has("flush") {
            c.s.save_soon();
        } else if !c.s.save_all() {
            return Err(tr!("commands.save.failed"));
        }
        c.done(tr!("commands.save.success"), 1)
    });
    for (name, on, text) in [("save-on", true, "Saves the world from time to time"), ("save-off", false, "Stops saving the world from time to time")]
    {
        c.add(name, 4, text).on("", move |c| {
            if c.s.autosave == on {
                return Err(tr!(if on { "commands.save.alreadyOn" } else { "commands.save.alreadyOff" }));
            }
            c.s.autosave = on;
            c.done(tr!(if on { "commands.save.enabled" } else { "commands.save.disabled" }), 1)
        });
    }
    c.add("version", 0, "Shows the server version").on("", |c| {
        c.tell(format!("Gourd {} for Minecraft {} (protocol {})", env!("CARGO_PKG_VERSION"), gourd_data::VERSION, gourd_data::PROTOCOL), 1)
    });
    c.add("tps", 2, "Shows how well the server keeps up").on("", |c| {
        let (tps, busy) = (c.s.timing.tps(), c.s.timing.mean_ms());
        let color = if tps > 19.0 {
            "green"
        } else if tps > 15.0 {
            "yellow"
        } else {
            "red"
        };
        let shown = Text::plain("TPS: ").append(Text::plain(format!("{tps:.1}")).color(color)).append(format!(", {busy:.2} ms per tick").into());
        c.tell(shown, tps as i32)
    });

    c.add("op", 3, "Makes players operators").on("<targets:profiles@not_op> [level:int(1..4)]", op);
    c.add("deop", 3, "Takes operator rights away").on("<targets:profiles@ops>", |c| {
        let mut n = 0;
        for u in accounts(c)? {
            match c.s.access.op(u.uuid).map(|o| o.level) {
                None => continue,
                Some(l) if l > c.at.level => return Err(format!("{} has a higher level than you", u.name).into()),
                _ => {}
            }
            c.s.access.ops.retain(|o| o.user.uuid != u.uuid);
            c.s.access.save();
            refresh(c, &u);
            n += c.done(tr!("commands.deop.success", u.name), 1)?;
        }
        if n == 0 { Err(tr!("commands.deop.failed")) } else { Ok(n) }
    });
    c.add("kick", 3, "Disconnects players").on("<targets:players> [reason:message]", |c| {
        let targets = c.targets("targets")?;
        let reason = if c.has("reason") { c.message("reason") } else { tr!("multiplayer.disconnect.kicked") };
        for &id in &targets {
            let name = c.name(id);
            c.s.kick(id, reason.clone());
            c.done(tr!("commands.kick.success", name, reason.clone()), 1)?;
        }
        Ok(targets.len() as i32)
    });
    c.add("ban", 3, "Bans players").on("<targets:profiles> [reason:message]", |c| {
        let mut n = 0;
        for u in accounts(c)? {
            if c.s.access.ban(u.uuid).is_some() {
                continue;
            }
            let ban = Ban::new(u.clone(), c.source_name().to_plain(), reason(c));
            c.s.access.bans.retain(|b| b.who != u);
            let shown = ban.reason().to_owned();
            c.s.access.bans.push(ban);
            c.s.access.save();
            n += c.done(tr!("commands.ban.success", u.name.as_str(), shown), 1)?;
            if let Some(id) = online(c, &u) {
                c.s.kick(id, tr!("multiplayer.disconnect.banned"));
            }
        }
        if n == 0 { Err(tr!("commands.ban.failed")) } else { Ok(n) }
    });
    c.add("ban-ip", 3, "Bans an address, or that of a player").on("<target:word> [reason:message]", |c| {
        let target = c.str("target");
        let ip: IpAddr = match (target.parse(), c.s.player_by_name(target)) {
            (Ok(ip), _) => ip,
            (_, Some(id)) => c.s.players[&id].conn.addr.ip(),
            _ => return Err(tr!("commands.banip.invalid")),
        };
        let ip = ip.to_canonical();
        if c.s.access.ip_ban(ip).is_some() {
            return Err(tr!("commands.banip.failed"));
        }
        let ban = Ban::new(BannedIp { ip: ip.to_string() }, c.source_name().to_plain(), reason(c));
        c.s.access.ip_bans.retain(|b| b.who != ban.who);
        c.done(tr!("commands.banip.success", ip.to_string(), ban.reason()), 0)?;
        c.s.access.ip_bans.push(ban);
        c.s.access.save();
        let there: Vec<EntityId> = c.s.players.values().filter(|p| p.conn.addr.ip().to_canonical() == ip).map(|p| p.body.id).collect();
        if !there.is_empty() {
            c.done(tr!("commands.banip.info", there.len(), c.list(&there)), 0)?;
        }
        there.iter().for_each(|&id| c.s.kick(id, tr!("multiplayer.disconnect.ip_banned")));
        Ok(there.len() as i32)
    });
    c.add("pardon", 3, "Lifts a ban").on("<targets:profiles@banned>", |c| {
        let mut n = 0;
        for u in accounts(c)? {
            let before = c.s.access.bans.len();
            c.s.access.bans.retain(|b| b.who.uuid != u.uuid);
            if c.s.access.bans.len() < before {
                c.s.access.save();
                n += c.done(tr!("commands.pardon.success", u.name), 1)?;
            }
        }
        if n == 0 { Err(tr!("commands.pardon.failed")) } else { Ok(n) }
    });
    c.add("pardon-ip", 3, "Lifts the ban of an address").on("<target:word@banned_ips>", |c| {
        let ip = c.str("target").parse::<IpAddr>().map_err(|_| tr!("commands.pardonip.invalid"))?.to_canonical();
        let before = c.s.access.ip_bans.len();
        c.s.access.ip_bans.retain(|b| b.who.ip.parse() != Ok(ip));
        if c.s.access.ip_bans.len() == before {
            return Err(tr!("commands.pardonip.failed"));
        }
        c.s.access.save();
        c.done(tr!("commands.pardonip.success", ip.to_string()), 1)
    });
    c.add("banlist", 3, "Shows all bans").on("[kind:players|ips]", |c| {
        let a = &c.s.access;
        let entry = |who: &str, by: &str, why: &str| tr!("commands.banlist.entry", who, by, why);
        let players = a.bans.iter().map(|b| entry(&b.who.name, &b.source, b.reason()));
        let ips = a.ip_bans.iter().map(|b| entry(&b.who.ip, &b.source, b.reason()));
        let lines: Vec<Text> = match c.word("kind") {
            Some("players") => players.collect(),
            Some(_) => ips.collect(),
            None => players.chain(ips).collect(),
        };
        if lines.is_empty() {
            return c.tell(tr!("commands.banlist.none"), 0);
        }
        let n = lines.len();
        c.tell(tr!("commands.banlist.list", n), 0)?;
        for l in lines {
            c.tell(l, 0)?;
        }
        Ok(n as i32)
    });
    c.add("whitelist", 3, "Controls who may join")
        .on("<state:on|off>", |c| {
            let on = c.word("state") == Some("on");
            if c.s.config.whitelist == on {
                return Err(tr!(if on { "commands.whitelist.alreadyOn" } else { "commands.whitelist.alreadyOff" }));
            }
            c.s.config.whitelist = on;
            c.s.config.persist("whitelist", on);
            c.done(tr!(if on { "commands.whitelist.enabled" } else { "commands.whitelist.disabled" }), 1)
        })
        .on("list", |c| match c.s.access.whitelist.len() {
            0 => c.tell(tr!("commands.whitelist.none"), 0),
            n => c.tell(tr!("commands.whitelist.list", n, join(c.s.access.whitelist.iter().map(|u| u.name.as_str().into()))), n),
        })
        .on("reload", |c| {
            c.s.access.reload();
            let ids: Vec<EntityId> = c.s.players.keys().copied().collect();
            ids.into_iter().for_each(|id| c.s.refresh_level(id));
            c.done(tr!("commands.whitelist.reloaded"), 1)
        })
        .on("add <targets:profiles@not_listed>", |c| {
            let mut n = 0;
            for u in accounts(c)? {
                if !c.s.access.whitelist.iter().any(|w| w.uuid == u.uuid) {
                    c.s.access.whitelist.push(u.clone());
                    c.s.access.save();
                    n += c.done(tr!("commands.whitelist.add.success", u.name), 1)?;
                }
            }
            if n == 0 { Err(tr!("commands.whitelist.add.failed")) } else { Ok(n) }
        })
        .on("remove <targets:profiles@whitelist>", |c| {
            let mut n = 0;
            for u in accounts(c)? {
                let before = c.s.access.whitelist.len();
                c.s.access.whitelist.retain(|w| w.uuid != u.uuid);
                if c.s.access.whitelist.len() < before {
                    c.s.access.save();
                    n += c.done(tr!("commands.whitelist.remove.success", u.name), 1)?;
                }
            }
            if n == 0 { Err(tr!("commands.whitelist.remove.failed")) } else { Ok(n) }
        });
}

fn reason(c: &Ctx) -> Option<String> {
    c.has("reason").then(|| c.message("reason").to_plain())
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
pub(super) fn accounts(c: &mut Ctx) -> Result<Vec<User>, Text> {
    let name = match c.value("targets") {
        Some(Value::Select(Selector::Name(n))) => n.clone(),
        Some(Value::Select(Selector::Uuid(u))) => u.to_string(),
        _ => return Ok(c.targets("targets")?.iter().filter_map(|i| c.s.players.get(i)).map(|p| (&p.profile).into()).collect()),
    };
    look_up(c, name).map(|u| vec![u])
}
/// An account by name or uuid. If Mojang has to be asked, the command fails for now and runs again with the answer.
pub(super) fn look_up(c: &mut Ctx, name: String) -> Result<User, Text> {
    match c.s.find_account(&name) {
        Some(Some(u)) => Ok(u),
        Some(None) => Err(tr!("argument.player.unknown")),
        // functions and command blocks can't wait
        None if c.s.commands.line.is_empty() => Err(tr!("argument.player.unknown")),
        None => {
            let (net, src, line, who) = (c.s.net.clone(), c.src, c.s.commands.line.clone(), name.clone());
            std::thread::spawn(move || {
                let found = net.mojang.find_player(&who).map(|u| u.map(|(name, uuid)| User { uuid, name }));
                let _ = net.events.send(NetEvent::Account { name: who, found, src, line });
            });
            Err(Text::plain(format!("Looking up '{name}'...")).color("gray"))
        }
    }
}

fn help(c: &mut Ctx) -> Outcome {
    let level = c.at.level;
    if c.has("command") {
        let name = c.str("command").trim_start_matches('/');
        let Some(found) = c.s.commands.find(name, level) else { return Err(tr!("commands.help.failed")) };
        let usages = found.usages();
        c.tell(Text::plain(format!("/{name}")).color("gold").append(Text::plain(format!(" - {}", found.description)).color("white")), 0)?;
        for u in &usages {
            c.tell(Text::plain(format!("  /{name}{u}")).color("gray"), 0)?;
        }
        return Ok(usages.len() as i32);
    }
    let lines: Vec<Text> =
        c.s.commands
            .list(level)
            .map(|(name, command)| {
                Text::plain(format!("/{name}")).color("gold").append(Text::plain(format!(" - {}", command.description)).color("white"))
            })
            .collect();
    let n = lines.len();
    for l in lines {
        c.tell(l, 0)?;
    }
    Ok(n as i32)
}

fn list(c: &mut Ctx) -> Outcome {
    let uuids = c.has("uuids");
    let mut all: Vec<(&str, uuid::Uuid)> =
        c.s.players
            .values()
            .filter(|p| !matches!(c.src, Source::Player(v) if !c.s.sees(v, p.body.id)))
            .map(|p| (p.profile.name.as_str(), p.profile.uuid))
            .collect();
    all.sort();
    let n = all.len();
    let names = join(all.into_iter().map(|(n, u)| if uuids { tr!("commands.list.nameAndId", n, u.to_string()) } else { n.into() }));
    c.tell(tr!("commands.list.players", n, c.s.config.max_players.to_string(), names), n)
}

fn msg(c: &mut Ctx) -> Outcome {
    let (from, text) = (c.source_name(), c.message("message"));
    let whisper = |t: Text| {
        let mut t = t.color("gray");
        t.0["italic"] = true.into();
        t
    };
    let targets = c.targets("targets")?;
    for &id in &targets {
        // not feedback: shown whatever the game rule says
        if !c.at.silent {
            c.s.reply(c.src, whisper(tr!("commands.message.display.outgoing", c.name(id), text.clone())));
        }
        c.s.reply(Source::Player(id), whisper(tr!("commands.message.display.incoming", from.clone(), text.clone())));
    }
    Ok(targets.len() as i32)
}

fn op(c: &mut Ctx) -> Outcome {
    let own = c.at.level;
    let level = c.int("level").unwrap_or(own);
    if level > own {
        return Err("You can't give more rights than you have".into());
    }
    let mut n = 0;
    for u in accounts(c)? {
        match c.s.access.op(u.uuid).map(|o| o.level) {
            Some(l) if l == level => {
                // in case the client shows something else
                refresh(c, &u);
                continue;
            }
            Some(l) if l > own => return Err(format!("{} has a higher level than you", u.name).into()),
            _ => {}
        }
        c.s.access.ops.retain(|o| o.user.uuid != u.uuid);
        c.s.access.ops.push(Op { user: u.clone(), level, bypasses_player_limit: false });
        c.s.access.save();
        refresh(c, &u);
        n += c.done(tr!("commands.op.success", u.name), 1)?;
    }
    if n == 0 { Err(tr!("commands.op.failed")) } else { Ok(n) }
}
