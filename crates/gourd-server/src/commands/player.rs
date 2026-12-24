//! Commands about players and other entities.
use super::world::decimal;
use super::{Commands, Ctx, Outcome, execute::towards, functions::full};
use crate::effects::{self, Effect};
use crate::entity::{Body, EntityId, Vec3};
use crate::server::Server;
use crate::survival::{self, Cause, RespawnPoint};
use gourd_data::damage_type;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Packet, Text};
use gourd_world::Dim;

pub fn register(c: &mut Commands) {
    let mode_name = |m: crate::player::GameMode| tr!(&format!("gameMode.{}", m.name()));
    c.add("gamemode", 2, "Changes the game mode").on("<gamemode:gamemode> [target:players]", move |c| {
        let mode = c.mode("gamemode");
        let targets = c.targets("target")?;
        let mut n = 0;
        for id in targets {
            if c.s.players.get(&id).is_none_or(|p| p.gamemode == mode) {
                continue;
            }
            c.s.set_gamemode(id, mode);
            n += 1;
            if c.src == super::Source::Player(id) {
                c.done(tr!("commands.gamemode.success.self", mode_name(mode)), 0)?;
                continue;
            }
            if c.s.rules.send_command_feedback {
                c.s.reply(super::Source::Player(id), tr!("gameMode.changed", mode_name(mode)));
            }
            c.done(tr!("commands.gamemode.success.other", c.name(id), mode_name(mode)), 0)?;
        }
        Ok(n)
    });
    c.add("defaultgamemode", 2, "Sets the game mode of new players").on("<gamemode:gamemode>", move |c| {
        let mode = c.mode("gamemode");
        c.s.config.gamemode = mode.name().into();
        c.s.config.persist("gamemode", mode.name());
        c.done(tr!("commands.defaultgamemode.success", mode_name(mode)), 0)
    });
    c.add("teleport", 2, "Moves players and entities")
        .on("<destination:entity>", to_entity)
        .on("<targets:entities> <destination:entity>", to_entity)
        .on("<location:vec3>", to_place)
        .on("<targets:entities> <location:vec3> [rotation:rotation]", to_place)
        .on("<targets:entities> <location:vec3> facing <facingLocation:vec3>", to_place)
        .on("<targets:entities> <location:vec3> facing entity <facingEntity:entity> [facingAnchor:anchor]", to_place)
        .alias("tp");
    c.add("effect", 2, "Gives or removes status effects")
        .on("give <targets:entities> <effect:effects> [seconds:int(1..1000000)] [amplifier:int(0..255)] [hideParticles:bool]", effect)
        .on("give <targets:entities> <effect:effects> <infinite> [amplifier:int(0..255)] [hideParticles:bool]", effect)
        .on("clear [targets:entities]", |c| {
            let targets = if c.has("targets") { c.targets("targets")? } else { vec![c.entity()?] };
            let done: Vec<EntityId> = targets.into_iter().filter(|id| effects::clear(c.s, *id, None)).collect();
            if done.is_empty() {
                return Err(tr!("commands.effect.clear.everything.failed"));
            }
            let (many, who) = c.who(&done);
            c.done(tr!(&format!("commands.effect.clear.everything.success.{many}"), who), done.len())
        })
        .on("clear <targets:entities> <effect:effects>", |c| {
            let targets = c.targets("targets")?;
            each_effect(c, targets, "clear.specific", |s, id, e| effects::clear(s, id, Some(e)))
        });
    c.add("experience", 2, "Changes or shows experience")
        .on("add <target:players> <amount:int> [unit:points|levels]", |c| experience(c, true))
        .on("set <target:players> <amount:int(0..)> [unit:points|levels]", |c| experience(c, false))
        .on("query <target:player> <unit:points|levels>", |c| {
            let id = c.target("target")?;
            let Some(p) = c.s.players.get(&id) else { return Ok(0) };
            let v = &p.vitals;
            let (n, unit) = if c.word("unit") == Some("levels") {
                (v.xp_level, "levels")
            } else {
                ((v.xp_progress * survival::level_cost(v.xp_level) as f32).round() as i32, "points")
            };
            c.tell(tr!(&format!("commands.experience.query.{unit}"), c.name(id), n), n)
        })
        .alias("xp");
    c.add("kill", 2, "Kills players and entities").on("[targets:entities]", |c| {
        let targets = if c.has("targets") { c.targets("targets")? } else { vec![c.entity()?] };
        let (many, who) = c.who(&targets);
        for &id in &targets {
            let hurt = survival::hurt(c.s, id, f32::MAX, Cause::new(damage_type::GENERIC_KILL));
            // items, arrows and the like have no health
            if !hurt && c.s.rules.entity_drops {
                crate::cargo::spill(c.s, id);
            }
            if !hurt && let Some(e) = c.s.entity_mut(id) {
                e.removed = true;
            }
        }
        c.done(tr!(&format!("commands.kill.success.{many}"), who), targets.len())
    });
    c.add("damage", 2, "Hurts an entity")
        .on("<target:entity> <amount:float(0..)> [damageType:damage_type]", damage)
        .on("<target:entity> <amount:float(0..)> <damageType:damage_type> at <location:vec3>", damage)
        .on("<target:entity> <amount:float(0..)> <damageType:damage_type> by <entity:entity>", damage)
        .on("<target:entity> <amount:float(0..)> <damageType:damage_type> by <entity:entity> from <cause:entity>", damage);
    c.add("spawnpoint", 2, "Sets where players respawn").on("[targets:players] [pos:pos] [rotation:rotation]", |c| {
        let (targets, o) = (c.targets("targets")?, c.origin());
        let pos = c.block_pos("pos").unwrap_or_else(|| crate::entity::block_pos(o.pos));
        if !c.s.world(o.dim).in_height(pos.1) {
            return Err(tr!("argument.pos.outofworld"));
        }
        for id in &targets {
            if let Some(p) = c.s.players.get_mut(id) {
                p.vitals.respawn = Some(RespawnPoint { dim: o.dim, pos, forced: true });
            }
        }
        let (yaw, pitch) = c.rotation("rotation").unwrap_or((0.0, 0.0));
        let (many, who) = c.who(&targets);
        let key = format!("commands.spawnpoint.success.{many}");
        c.done(tr!(&key, pos.0, pos.1, pos.2, decimal(yaw), decimal(pitch), full(o.dim.name()), who), targets.len())
    });
    c.add("title", 2, "Shows big text on the screen")
        .on("<targets:players> <what:clear|reset>", |c| {
            let reset = c.word("what") == Some("reset");
            send(c, Packet::new(s2c::CLEAR_TITLES).bool(reset), if reset { "reset" } else { "cleared" })
        })
        .on("<targets:players> <what:title|subtitle|actionbar> <title:component>", |c| {
            let (id, key) = match c.word("what") {
                Some("title") => (s2c::SET_TITLE_TEXT, "show.title"),
                Some("subtitle") => (s2c::SET_SUBTITLE_TEXT, "show.subtitle"),
                _ => (s2c::SET_ACTION_BAR_TEXT, "show.actionbar"),
            };
            let text = c.shown_text("title");
            send(c, Packet::new(id).text(&text), key)
        })
        .on("<targets:players> times <fadeIn:time> <stay:time> <fadeOut:time>", |c| {
            let t = ["fadeIn", "stay", "fadeOut"].map(|n| c.int(n).unwrap_or(0));
            send(c, Packet::new(s2c::SET_TITLES_ANIMATION).i32(t[0]).i32(t[1]).i32(t[2]), "times")
        });
    c.add("tellraw", 2, "Sends formatted text to players").on("<targets:players> <message:component>", |c| {
        let (targets, text) = (c.targets("targets")?, c.shown_text("message"));
        for id in &targets {
            c.s.reply(super::Source::Player(*id), text.clone());
        }
        Ok(targets.len() as i32)
    });
}

/// Sends a packet to every target.
fn send(c: &mut Ctx, p: Packet, key: &str) -> Outcome {
    let (targets, b) = (c.targets("targets")?, p.build());
    targets.iter().filter_map(|id| c.s.players.get(id)).for_each(|p| p.conn.send_bytes(b.clone()));
    let (many, who) = c.who(&targets);
    c.done(tr!(&format!("commands.title.{key}.{many}"), who), targets.len())
}

/// Moves any entity anywhere.
pub(super) fn move_entity(s: &mut Server, id: EntityId, dim: Dim, pos: Vec3, yaw: f32, pitch: f32) {
    // players get off in `Server::teleport`
    let player = s.players.contains_key(&id);
    let Some(b) = s.body_mut(id) else { return };
    if player {
        crate::plugins::hooks::send_to(s, id, (dim, pos, yaw, pitch));
        return;
    }
    let vehicle = b.vehicle.take();
    (b.yaw, b.head_yaw, b.pitch) = (yaw, yaw, pitch);
    if let Some(v) = vehicle.and_then(|v| s.body_mut(v)) {
        v.passengers.retain(|p| *p != id);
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
/// Inside of what entities may ever reach.
pub(super) fn in_world(p: Vec3) -> bool {
    p[0].abs() <= 3e7 && p[2].abs() <= 3e7 && p[1].abs() <= 2e7
}
/// Whom `/teleport` moves: whoever runs it if nobody is named.
fn travellers(c: &Ctx) -> Result<Vec<EntityId>, Text> {
    if c.has("targets") { c.targets("targets") } else { Ok(vec![c.entity()?]) }
}
fn to_entity(c: &mut Ctx) -> Outcome {
    let (targets, to) = (travellers(c)?, c.target("destination")?);
    let Some(&Body { dim, pos, yaw, pitch, .. }) = c.s.body(to) else { return Ok(0) };
    for &id in &targets {
        move_entity(c.s, id, dim, pos, yaw, pitch);
    }
    let (many, who) = c.who(&targets);
    c.done(tr!(&format!("commands.teleport.success.entity.{many}"), who, c.name(to)), targets.len())
}
fn to_place(c: &mut Ctx) -> Outcome {
    let (targets, pos) = (travellers(c)?, c.vec3("location").unwrap_or_default());
    if !in_world(pos) {
        return Err(tr!("commands.teleport.invalidPosition"));
    }
    let look_at = facing(c)?;
    let (dim, rotation) = (c.origin().dim, c.rotation("rotation"));
    for &id in &targets {
        let Some(b) = c.s.body(id) else { continue };
        let (yaw, pitch) = look_at.map_or(rotation.unwrap_or((b.yaw, b.pitch)), |at| towards(pos, at));
        move_entity(c.s, id, dim, pos, yaw, pitch);
    }
    let (many, who) = c.who(&targets);
    let [x, y, z] = pos.map(|v| format!("{v:.6}"));
    c.done(tr!(&format!("commands.teleport.success.location.{many}"), who, x, y, z), targets.len())
}
/// The point given with `facing`.
pub(super) fn facing(c: &Ctx) -> Result<Option<Vec3>, Text> {
    if !c.has("facingEntity") {
        return Ok(c.vec3("facingLocation"));
    }
    let id = c.target("facingEntity")?;
    Ok(c.s.body(id).map(|b| if c.bool("facingAnchor") == Some(true) { b.eye() } else { b.pos }))
}

/// Does something with every effect of an argument for every target; `f` says whether it worked.
fn each_effect(c: &mut Ctx, targets: Vec<EntityId>, key: &str, f: impl Fn(&mut Server, EntityId, u16) -> bool) -> Outcome {
    let effects = c.ids("effect").unwrap_or(&[]);
    if effects.is_empty() {
        return Err(tr!("commands.effect.no_effects"));
    }
    let (mut total, mut done) = (0, vec![]);
    for &id in &targets {
        let n = effects.iter().filter(|e| f(c.s, id, **e)).count();
        total += n;
        done.extend((n > 0).then_some(id));
    }
    let (many, who) = c.who(if total == 0 { &targets } else { &done });
    if total == 0 {
        return Err(tr!(&format!("commands.effect.{key}.failed.{many}"), effects.len(), who));
    }
    c.done(tr!(&format!("commands.effect.{key}.success.{many}"), total, who), total)
}
fn effect(c: &mut Ctx) -> Outcome {
    let targets = c.targets("targets")?;
    let ticks = if c.has("infinite") { -1 } else { c.int("seconds").unwrap_or(30) * 20 };
    let level = c.int("amplifier").unwrap_or(0);
    each_effect(c, targets, "give", |s, id, e| survival::is_living(s, id) && effects::add(s, id, Effect::new(e, level, ticks)))
}

fn experience(c: &mut Ctx, add: bool) -> Outcome {
    let (targets, amount) = (c.targets("target")?, c.int("amount").unwrap_or(0));
    let unit = c.word("unit").unwrap_or("points");
    let mut done = vec![];
    for &id in &targets {
        let Some(level) = c.s.players.get(&id).map(|p| p.vitals.xp_level) else { continue };
        match (unit, add) {
            ("levels", true) => survival::set_xp_level(c.s, id, level.saturating_add(amount).max(0)),
            ("levels", false) => survival::set_xp_level(c.s, id, amount),
            (_, true) => survival::add_xp(c.s, id, amount),
            _ if amount >= survival::level_cost(level) => continue,
            _ => {
                if let Some(p) = c.s.players.get_mut(&id) {
                    p.vitals.xp_progress = amount as f32 / survival::level_cost(level) as f32;
                }
                survival::send_all(c.s, id);
            }
        }
        done.push(id);
    }
    if done.is_empty() {
        return Err(tr!("commands.experience.set.points.invalid"));
    }
    let (many, who) = c.who(&done);
    c.done(tr!(&format!("commands.experience.{}.{unit}.success.{many}", if add { "add" } else { "set" }), amount, who), done.len())
}

fn damage(c: &mut Ctx) -> Outcome {
    let (target, amount) = (c.target("target")?, c.float("amount").unwrap_or(0.0) as f32);
    let kind = c.id("damageType").unwrap_or(damage_type::GENERIC);
    let direct = if c.has("entity") { Some(c.target("entity")?) } else { None };
    // whoever is behind it, for example the archer of an arrow
    let attacker = if c.has("cause") { Some(c.target("cause")?) } else { direct };
    let cause = Cause { kind, attacker, direct, at: c.vec3("location") };
    if !survival::is_living(c.s, target) || !survival::hurt(c.s, target, amount, cause) {
        return Err(tr!("commands.damage.invulnerable"));
    }
    c.done(tr!("commands.damage.success", decimal(amount), c.name(target)), 1)
}
