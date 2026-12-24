//! Commands that fit nowhere else: speed of the game, random numbers, riding, attributes, things on screens.
use super::world::{CATEGORIES, decimal};
use super::{Commands, Ctx, Outcome, Source, admin::look_up, brackets, functions::full, join};
use crate::entity::{Body, EntityId};
use crate::sequences::Start;
use crate::server::Server;
use crate::stats::{self, Modifier, OPERATIONS};
use crate::viewer::{self, Icon};
use crate::{mobs, survival};
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Nbt, Packet, Text, compound};
use serde_json::json;
use std::time::Instant;

pub fn register(c: &mut Commands) {
    tick(c);
    random(c);
    c.add("transfer", 3, "Sends players to another server").on("<hostname:string> [port:int(1..65535)] [players:players]", |c| {
        let (host, port) = (c.str("hostname"), c.int("port").unwrap_or(25565));
        let targets = c.targets("players")?;
        if targets.is_empty() {
            return Err(tr!("commands.transfer.error.no_players"));
        }
        let (many, who) = c.who(&targets);
        send(c.s, &targets, Packet::new(s2c::TRANSFER).string(host).varint(port).varint(0));
        c.done(tr!(&format!("commands.transfer.success.{many}"), who, host, port), targets.len())
    });
    c.add("stopsound", 2, "Stops sounds").on(&format!("<targets:players> [category:*|{}] [sound:id@sounds]", CATEGORIES.join("|")), stop_sound);
    c.add("ride", 2, "Makes entities ride others")
        .on("<target:entity> mount <vehicle:entity>", |c| {
            let (target, vehicle) = (c.target("target")?, c.target("vehicle")?);
            let Some(b) = c.s.body(target) else { return Ok(0) };
            if let Some(old) = b.vehicle {
                return Err(tr!("commands.ride.already_riding", c.name(target), c.name(old)));
            }
            if c.s.players.contains_key(&vehicle) {
                return Err(tr!("commands.ride.mount.failure.cant_ride_players"));
            }
            let mut below = Some(vehicle);
            while let Some(v) = below {
                if v == target {
                    return Err(tr!("commands.ride.mount.failure.loop"));
                }
                below = c.s.body(v).and_then(|b| b.vehicle);
            }
            if c.s.body(vehicle).is_some_and(|v| v.dim != b.dim) {
                return Err(tr!("commands.ride.mount.failure.wrong_dimension"));
            }
            if !mobs::mount(c.s, target, vehicle) {
                return Err(tr!("commands.ride.mount.failure.generic", c.name(target), c.name(vehicle)));
            }
            c.done(tr!("commands.ride.mount.success", c.name(target), c.name(vehicle)), 1)
        })
        .on("<target:entity> dismount", |c| {
            let target = c.target("target")?;
            let Some(vehicle) = c.s.body(target).and_then(|b| b.vehicle) else {
                return Err(tr!("commands.ride.not_riding", c.name(target)));
            };
            mobs::dismount(c.s, target);
            c.done(tr!("commands.ride.dismount.success", c.name(target), c.name(vehicle)), 1)
        });
    c.add("rotate", 2, "Turns an entity")
        .on("<target:entity> <rotation:rotation>", rotate)
        .on("<target:entity> facing <facingLocation:vec3>", rotate)
        .on("<target:entity> facing entity <facingEntity:entity> [facingAnchor:anchor]", rotate);
    c.add("spectate", 2, "Looks through the eyes of an entity").on("[target:entity] [player:player]", |c| {
        let target = if c.has("target") { Some(c.target("target")?) } else { None };
        let player = if c.has("player") { c.target("player")? } else { c.player()? };
        if target == Some(player) {
            return Err(tr!("commands.spectate.self"));
        }
        if c.s.players.get(&player).is_none_or(|p| p.gamemode != crate::player::GameMode::Spectator) {
            return Err(tr!("commands.spectate.not_spectator", c.name(player)));
        }
        viewer::spectate(c.s, player, target);
        match target {
            Some(t) => c.tell(tr!("commands.spectate.success.started", c.name(t)), 1),
            None => c.tell(tr!("commands.spectate.success.stopped"), 1),
        }
    });
    c.add("swing", 2, "Makes entities swing an arm").on("[targets:entities] [hand:mainhand|offhand] [animation:swing] [duration:time(1)]", |c| {
        let targets = if c.has("targets") { c.targets("targets")? } else { vec![c.entity()?] };
        let targets: Vec<EntityId> = targets.into_iter().filter(|id| survival::is_living(c.s, *id)).collect();
        if targets.is_empty() {
            return Err(tr!("commands.swing.failed.notliving"));
        }
        let hand = (c.word("hand") == Some("offhand")) as i32;
        let animation = super::args::SWINGS.iter().position(|n| *n == c.str("animation")).unwrap_or(1) as i32;
        let duration = c.int("duration").unwrap_or(6);
        for id in &targets {
            let p = Packet::new(s2c::SWING_ANIMATION).varint(*id).varint(hand).varint(animation).varint(duration);
            c.s.send_watchers(*id, p, true);
        }
        let (many, who) = c.who(&targets);
        c.done(tr!(&format!("commands.swing.success.{many}"), who), targets.len())
    });
    c.add("dialog", 2, "Shows dialogs")
        .on("show <targets:players> <dialog:dialog>", |c| {
            let targets = c.targets("targets")?;
            let p = Packet::new(s2c::SHOW_DIALOG);
            let p = match c.json("dialog") {
                Some(serde_json::Value::String(name)) => {
                    let id = gourd_data::id_of("dialog", gourd_data::strip_ns(name));
                    let id = id.ok_or_else(|| tr!("argument.resource_or_id.no_such_element", full(name), "minecraft:dialog"))?;
                    p.varint(id as i32 + 1)
                }
                Some(own) => p.varint(0).nbt(&Nbt::from_json(own)),
                None => return Ok(0),
            };
            send(c.s, &targets, p);
            let (many, who) = c.who(&targets);
            c.done(tr!(&format!("commands.dialog.show.{many}"), who), targets.len())
        })
        .on("clear <targets:players>", |c| {
            let targets = c.targets("targets")?;
            send(c.s, &targets, Packet::new(s2c::CLEAR_DIALOG));
            let (many, who) = c.who(&targets);
            c.done(tr!(&format!("commands.dialog.clear.{many}"), who), targets.len())
        });
    waypoint(c);
    attribute(c);
    c.add("stopwatch", 2, "Measures real time")
        .on("create <id:id>", |c| {
            let id = full(c.str("id"));
            if c.s.stopwatches.contains_key(&id) {
                return Err(tr!("commands.stopwatch.already_exists", id));
            }
            c.s.stopwatches.insert(id.clone(), Instant::now());
            c.done(tr!("commands.stopwatch.create.success", id), 1)
        })
        .on("query <id:id@stopwatches> [scale:double]", |c| {
            let time = stopwatch(c)?;
            c.done(tr!("commands.stopwatch.query", full(c.str("id")), format!("{time:?}")), (time * c.float("scale").unwrap_or(1.0)) as i32)
        })
        .on("restart <id:id@stopwatches>", |c| {
            stopwatch(c)?;
            let id = full(c.str("id"));
            c.s.stopwatches.insert(id.clone(), Instant::now());
            c.done(tr!("commands.stopwatch.restart.success", id), 1)
        })
        .on("remove <id:id@stopwatches>", |c| {
            stopwatch(c)?;
            let id = full(c.str("id"));
            c.s.stopwatches.remove(&id);
            c.done(tr!("commands.stopwatch.remove.success", id), 1)
        });
    c.add("posteffect", 2, "Changes how the screen looks")
        .on("add <targets:players> <posteffect:id>", |c| post_effect(c, "add"))
        .on("remove <targets:players> <posteffect:id>", |c| post_effect(c, "remove"))
        .on("clear <targets:players>", |c| post_effect(c, "clear"))
        .on("list <target:player>", |c| {
            let id = c.target("target")?;
            let all = c.s.players.get(&id).map_or(vec![], |p| p.viewer.effects.clone());
            match all.len() {
                0 => c.tell(tr!("commands.posteffect.list.empty", c.name(id)), 0),
                n => c.tell(tr!("commands.posteffect.list.success", c.name(id), n, all.join(", ")), n),
            }
        });
    c.add("fetchprofile", 2, "Looks up the profile of an account")
        .on("name <name:text>", |c| {
            let name = c.str("name");
            match c.s.find_account(name) {
                Some(None) => Err(tr!("commands.fetchprofile.name.failure", name)),
                _ => look_up(c, name.to_owned()).and_then(|u| profile(c, "name", name.into(), u.name, u.uuid)),
            }
        })
        .on("id <id:uuid>", |c| {
            let id = c.str("id").to_owned();
            let known = c.s.players.values().map(|p| (&p.profile).into()).chain(c.s.access.known.values().flatten().cloned());
            let user: Option<crate::access::User> = known.into_iter().find(|u| u.uuid.to_string() == id);
            let user = user.ok_or_else(|| tr!("commands.fetchprofile.id.failure", id.as_str()))?;
            profile(c, "id", id.into(), user.name, user.uuid)
        })
        .on("entity <entity:entity>", |c| {
            let id = c.target("entity")?;
            let Some(p) = c.s.players.get(&id).map(|p| p.profile.clone()) else {
                return Err(tr!("commands.fetchprofile.no_profile", c.name(id)));
            };
            profile(c, "entity", c.name(id), p.name, p.uuid)
        });
    c.add("setidletimeout", 3, "Sets when idle players are kicked").on("<minutes:int(0..)>", |c| {
        let n = c.int("minutes").unwrap_or(0);
        c.s.config.player_idle_timeout = n;
        c.s.config.persist("player_idle_timeout", n as i64);
        c.done(if n > 0 { tr!("commands.setidletimeout.success", n) } else { tr!("commands.setidletimeout.success.disabled") }, n)
    });
}

fn send(s: &Server, to: &[EntityId], p: Packet) {
    let b = p.build();
    to.iter().filter_map(|id| s.players.get(id)).for_each(|p| p.conn.send_bytes(b.clone()));
}

fn ms(d: std::time::Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1000.0)
}
fn tick(c: &mut Commands) {
    c.add("tick", 3, "Changes how fast the game runs")
        .on("query", |c| {
            let t = &c.s.ticking;
            let (rate, target) = (format!("{:.1}", t.rate), t.length());
            let busy = c.s.timing.mean_ms();
            let (status, running) = match t {
                t if t.sprinting() => ("sprinting", "sprinting"),
                t if t.frozen => ("frozen", "running"),
                _ if busy > target.as_secs_f64() * 1000.0 => ("lagging", "running"),
                _ => ("running", "running"),
            };
            let result = t.rate as i32;
            c.tell(tr!(&format!("commands.tick.status.{status}")), 0)?;
            c.tell(tr!(&format!("commands.tick.query.rate.{running}"), rate, format!("{busy:.1}"), ms(target)), 0)?;
            let times = c.s.timing.sorted();
            if !times.is_empty() {
                let at = |share: f64| ms(times[(times.len() as f64 * share) as usize]);
                c.tell(tr!("commands.tick.query.percentiles", at(0.5), at(0.95), at(0.99), times.len()), 0)?;
            }
            Ok(result)
        })
        .on("rate <rate:float(1..10000)@tick_rates>", |c| {
            let rate = c.float("rate").unwrap_or(20.0) as f32;
            c.s.ticking.rate = rate;
            c.s.send_tick_rate();
            c.done(tr!("commands.tick.rate.success", format!("{rate:.1}")), rate as i32)
        })
        .on("<what:freeze|unfreeze>", |c| {
            let freeze = c.word("what") == Some("freeze");
            c.s.stop_sprint();
            c.s.ticking.steps = 0;
            c.s.ticking.frozen = freeze;
            c.s.send_tick_rate();
            c.done(if freeze { tr!("commands.tick.status.frozen") } else { tr!("commands.tick.status.running") }, freeze as i32)
        })
        .on("sprint <time:time(1)@tick_sprints>", |c| {
            if c.s.ticking.sprinting() {
                c.done(tr!("commands.tick.sprint.stop.success"), 0)?;
            }
            let n = c.int("time").unwrap_or(1);
            c.s.sprint(n);
            c.done(tr!("commands.tick.status.sprinting"), 1)
        })
        .on("sprint stop", |c| {
            let Some(r) = c.s.stop_sprint() else { return Err(tr!("commands.tick.sprint.stop.fail")) };
            sprint_report(c.s, r);
            c.done(tr!("commands.tick.sprint.stop.success"), 1)
        })
        .on("step [time:time(1)@tick_steps]", |c| {
            let n = c.int("time").unwrap_or(1);
            if !c.s.ticking.frozen {
                return Err(tr!("commands.tick.step.fail"));
            }
            c.s.ticking.steps = n;
            c.s.send_tick_rate();
            c.done(tr!("commands.tick.step.success", n), 1)
        })
        .on("step stop", |c| {
            if c.s.ticking.steps == 0 {
                return Err(tr!("commands.tick.step.stop.fail"));
            }
            c.s.ticking.steps = 0;
            c.s.send_tick_rate();
            c.done(tr!("commands.tick.step.stop.success"), 1)
        });
}
/// Tells the operators how a sprint went: ticks per second and milliseconds per tick.
pub fn sprint_report(s: &mut Server, (tps, ms): (i32, f64)) {
    let at = super::Stack::of(s, Source::Console);
    super::succeed(s, &at, tr!("commands.tick.sprint.report", tps, format!("{ms:.2}")), true);
}

fn random(c: &mut Commands) {
    fn seed(c: &Ctx) -> i64 {
        gourd_worldgen::parse_seed(&c.s.config.seed).unwrap_or(0)
    }
    /// What `reset` was told to start from, if anything.
    fn start(c: &Ctx) -> Option<Start> {
        let on = |n| c.bool(n).unwrap_or(true);
        c.int("seed").map(|salt| Start { salt, world_seed: on("includeWorldSeed"), name: on("includeSequenceId") })
    }
    /// Everyone may roll dice, but not change what comes next.
    fn operator(c: &Ctx) -> Result<(), Text> {
        if c.at.level >= 2 { Ok(()) } else { Err(tr!("command.unknown.command")) }
    }
    c.add("random", 0, "Rolls dice")
        .on("<what:value|roll> <range:int_range> [sequence:id@sequences]", |c| {
            let r = c.range("range");
            let (min, max) = (r.0.map_or(i32::MIN, |v| v as i32), r.1.map_or(i32::MAX, |v| v as i32));
            match max as i64 - min as i64 {
                ..=0 => return Err(tr!("commands.random.error.range_too_small")),
                0x7FFFFFFF.. => return Err(tr!("commands.random.error.range_too_large")),
                _ => {}
            }
            let v = if c.has("sequence") {
                operator(c)?;
                let (name, seed) = (full(c.str("sequence")), seed(c));
                c.s.sequences.get(&name, seed).range(min, max)
            } else {
                rand::random_range(min..=max)
            };
            if c.word("what") == Some("roll") {
                c.s.broadcast_message(tr!("commands.random.roll", c.source_name(), v, min, max));
                return Ok(v);
            }
            c.tell(tr!("commands.random.sample.success", v), v)
        })
        .on("reset * [seed:int] [includeWorldSeed:bool] [includeSequenceId:bool]", |c| {
            operator(c)?;
            if let Some(start) = start(c) {
                c.s.sequences.start = start;
            }
            let n = c.s.sequences.clear();
            c.tell(tr!("commands.random.reset.all.success", n), n)
        })
        .on("reset <sequence:id@sequences> [seed:int] [includeWorldSeed:bool] [includeSequenceId:bool]", |c| {
            operator(c)?;
            let (name, seed, start) = (full(c.str("sequence")), seed(c), start(c));
            c.s.sequences.reset(&name, seed, start);
            c.tell(tr!("commands.random.reset.success", name), 1)
        });
}

fn stop_sound(c: &mut Ctx) -> Outcome {
    let targets = c.targets("targets")?;
    let category = CATEGORIES.iter().position(|n| Some(*n) == c.word("category"));
    let sound = c.has("sound").then(|| full(c.str("sound")));
    let mut p = Packet::new(s2c::STOP_SOUND).u8(category.is_some() as u8 | (sound.is_some() as u8) << 1);
    if let Some(i) = category {
        p = p.varint(i as i32);
    }
    if let Some(s) = &sound {
        p = p.string(s);
    }
    send(c.s, &targets, p);
    let text = match (category.map(|i| CATEGORIES[i]), sound) {
        (Some(k), Some(s)) => tr!("commands.stopsound.success.source.sound", s, k),
        (Some(k), None) => tr!("commands.stopsound.success.source.any", k),
        (None, Some(s)) => tr!("commands.stopsound.success.sourceless.sound", s),
        (None, None) => tr!("commands.stopsound.success.sourceless.any"),
    };
    c.done(text, targets.len())
}

fn rotate(c: &mut Ctx) -> Outcome {
    let id = c.target("target")?;
    let at = super::player::facing(c)?;
    let Some(b) = c.s.body(id) else { return Ok(0) };
    let (yaw, pitch) = match at {
        Some(at) => super::execute::towards(if c.at.eyes { b.eye() } else { b.pos }, at),
        None => c.rotation("rotation").unwrap_or((b.yaw, b.pitch)),
    };
    let (pos, pitch) = (b.pos, pitch.clamp(-90.0, 90.0));
    if c.s.players.contains_key(&id) {
        c.s.teleport(id, pos, yaw, pitch);
    } else if let Some(b) = c.s.body_mut(id) {
        (b.yaw, b.head_yaw, b.pitch) = (yaw, yaw, pitch);
    }
    c.done(tr!("commands.rotate.success", c.name(id)), 1)
}

fn waypoint(c: &mut Commands) {
    fn change(c: &mut Ctx, f: impl FnOnce(&mut Icon), text: Text) -> Outcome {
        let id = c.target("waypoint")?;
        if !survival::is_living(c.s, id) {
            return Err(tr!("commands.attribute.failed.entity", c.name(id)));
        }
        if let Some(b) = c.s.body_mut(id) {
            let mut icon = Icon::of(b);
            f(&mut icon);
            icon.save(b);
        }
        c.tell(text, 0)
    }
    fn color(c: &mut Ctx, name: String, rgb: i32) -> Outcome {
        let shown = Text::plain(name).color(&format!("#{rgb:06x}"));
        change(c, |i| i.color = Some(rgb), tr!("commands.waypoint.modify.color", shown))
    }
    c.add("waypoint", 2, "Changes how entities appear on the locator bar")
        .on("list", |c| {
            let dim = c.origin().dim;
            let all = viewer::waypoints(c.s, dim);
            if all.is_empty() {
                return c.tell(tr!("commands.waypoint.list.empty", full(dim.name())), 0);
            }
            let one = |(id, _): &(EntityId, f64)| {
                let mut t = c.name(*id);
                if let Some(b) = c.s.body(*id) {
                    let (x, y, z) = b.block_pos();
                    let line = format!("/execute in {} run tp @s {x} {y} {z}", full(dim.name()));
                    t.0["click_event"] = json!({ "action": "suggest_command", "command": line });
                    t.0["hover_event"] = json!({ "action": "show_text", "value": tr!("chat.coordinates.tooltip").0 });
                    t = t.color(&format!("#{:06x}", Icon::of(b).color.unwrap_or(0xFFFFFF)));
                }
                t
            };
            c.tell(tr!("commands.waypoint.list.success", all.len(), full(dim.name()), join(all.iter().map(one))), all.len())
        })
        .on("modify <waypoint:entity> color <color:team_color>", |c| {
            let i = c.int("color").unwrap_or(0) as usize % 16;
            color(c, Text::COLORS[i].into(), Text::RGB[i])
        })
        .on("modify <waypoint:entity> color hex <color:hex_color>", |c| {
            let rgb = c.int("color").unwrap_or(0);
            color(c, format!("{rgb:06X}"), rgb)
        })
        .on("modify <waypoint:entity> color reset", |c| change(c, |i| i.color = None, tr!("commands.waypoint.modify.color.reset")))
        .on("modify <waypoint:entity> style reset", |c| change(c, |i| i.style = Icon::default().style, tr!("commands.waypoint.modify.style")))
        .on("modify <waypoint:entity> style set <style:id>", |c| {
            let style = full(c.str("style"));
            change(c, |i| i.style = style, tr!("commands.waypoint.modify.style"))
        });
}

fn attribute(c: &mut Commands) {
    /// The entity and attribute a command is about.
    fn of(c: &Ctx) -> Result<(EntityId, u16, Text), Text> {
        let (id, a) = (c.target("target")?, c.id("attribute").unwrap_or(0));
        let name = gourd_data::name_of("attribute", a);
        let text = tr!(&format!("attribute.name.{name}"));
        match c.s.body(id) {
            Some(b) if survival::is_living(c.s, id) => {
                if b.ty().attributes.contains_key(name) {
                    Ok((id, a, text))
                } else {
                    Err(tr!("commands.attribute.failed.no_attribute", c.name(id), text))
                }
            }
            _ => Err(tr!("commands.attribute.failed.entity", c.name(id))),
        }
    }
    fn show(c: &Ctx, key: &str, value: impl Fn(&Body, u16) -> f64) -> Outcome {
        let (id, a, text) = of(c)?;
        let v = c.s.body(id).map_or(0.0, |b| value(b, a));
        let result = (v * c.float("scale").unwrap_or(1.0)) as i32;
        c.tell(tr!(&format!("commands.attribute.{key}.get.success"), text, c.name(id), format!("{v:?}")), result)
    }
    /// Changes an entity and tells the clients about the attribute.
    fn change(c: &mut Ctx, id: EntityId, a: u16, f: impl FnOnce(&mut Body)) {
        let Some(b) = c.s.body_mut(id) else { return };
        f(b);
        let p = stats::packet(b, &[a]);
        let health = survival::health(c.s, id);
        c.s.send_watchers(id, p, true);
        if let Some(h) = health.filter(|h| *h > 0.0) {
            survival::set_health(c.s, id, h);
        }
    }
    fn modifier(c: &Ctx, id: EntityId, a: u16) -> Option<Modifier> {
        let name = full(c.str("id"));
        let all = c.s.body(id).map_or(vec![], stats::modifiers);
        all.into_iter().find(|m| m.attribute == a && full(&m.id) == name)
    }
    c.add("attribute", 2, "Shows or changes attributes of entities")
        .on("<target:entity> <attribute:attribute> get [scale:double]", |c| show(c, "value", stats::attribute))
        .on("<target:entity> <attribute:attribute> base get [scale:double]", |c| show(c, "base_value", stats::base))
        .on("<target:entity> <attribute:attribute> base set <value:double>", |c| {
            let ((id, a, text), v) = (of(c)?, c.float("value").unwrap_or(0.0));
            let name = gourd_data::name_of("attribute", a);
            change(c, id, a, |b| {
                b.attributes.insert(name, v);
            });
            c.tell(tr!("commands.attribute.base_value.set.success", text, c.name(id), format!("{v:?}")), 1)
        })
        .on("<target:entity> <attribute:attribute> base reset", |c| {
            let (id, a, text) = of(c)?;
            let name = gourd_data::name_of("attribute", a);
            change(c, id, a, |b| {
                b.attributes.remove(name);
            });
            let v = c.s.body(id).map_or(0.0, |b| b.attribute(name));
            c.tell(tr!("commands.attribute.base_value.reset.success", text, c.name(id), format!("{v:?}")), 1)
        })
        .on(&format!("<target:entity> <attribute:attribute> modifier add <id:id> <value:double> <operation:{}>", OPERATIONS.join("|")), |c| {
            let (id, a, text) = of(c)?;
            let name = full(c.str("id"));
            if modifier(c, id, a).is_some() {
                return Err(tr!("commands.attribute.failed.modifier_already_present", name, text, c.name(id)));
            }
            let op = OPERATIONS.iter().position(|o| Some(*o) == c.word("operation")).unwrap_or(0) as u8;
            let new = Modifier { attribute: a, id: name.clone(), amount: c.float("value").unwrap_or(0.0), op };
            change(c, id, a, |b| b.living.modifiers.push(new));
            c.tell(tr!("commands.attribute.modifier.add.success", name, text, c.name(id)), 1)
        })
        .on("<target:entity> <attribute:attribute> modifier remove <id:id@modifiers>", |c| {
            let (id, a, text) = of(c)?;
            let name = full(c.str("id"));
            if !c.s.body(id).is_some_and(|b| b.living.modifiers.iter().any(|m| m.attribute == a && full(&m.id) == name)) {
                return Err(tr!("commands.attribute.failed.no_modifier", text, c.name(id), name));
            }
            change(c, id, a, |b| b.living.modifiers.retain(|m| m.attribute != a || full(&m.id) != name));
            c.tell(tr!("commands.attribute.modifier.remove.success", name, text, c.name(id)), 1)
        })
        .on("<target:entity> <attribute:attribute> modifier value get <id:id@modifiers> [scale:double]", |c| {
            let (id, a, text) = of(c)?;
            let name = full(c.str("id"));
            let Some(m) = modifier(c, id, a) else { return Err(tr!("commands.attribute.failed.no_modifier", text, c.name(id), name)) };
            let result = (m.amount * c.float("scale").unwrap_or(1.0)) as i32;
            c.tell(tr!("commands.attribute.modifier.value.get.success", name, text, c.name(id), decimal(m.amount as f32)), result)
        });
}

/// Seconds shown by the stopwatch of the `id` argument.
pub(super) fn stopwatch(c: &Ctx) -> Result<f64, Text> {
    let id = full(c.str("id"));
    let start = c.s.stopwatches.get(&id).ok_or_else(|| tr!("commands.stopwatch.does_not_exist", id.as_str()))?;
    Ok(start.elapsed().as_millis() as f64 / 1000.0)
}

fn post_effect(c: &mut Ctx, what: &str) -> Outcome {
    let (targets, effect) = (c.targets("targets")?, full(c.str("posteffect")));
    let mut done = vec![];
    for id in targets {
        let Some(p) = c.s.players.get_mut(&id) else { continue };
        let mut all = p.viewer.effects.clone();
        match what {
            "add" if !all.contains(&effect) => all.push(effect.clone()),
            "add" => {}
            "remove" => all.retain(|e| *e != effect),
            _ => all.clear(),
        }
        done.extend(viewer::set_effects(p, all).then_some(id));
    }
    if done.is_empty() {
        return Err(tr!(&format!("commands.posteffect.{what}.failed")));
    }
    let (many, who) = c.who(&done);
    let key = format!("commands.posteffect.{what}.success.{many}");
    c.done(if what == "clear" { tr!(&key, who) } else { tr!(&key, effect, who) }, done.len())
}

/// Shows an account with things to do with it.
fn profile(c: &Ctx, how: &str, asked: Text, name: String, uuid: uuid::Uuid) -> Outcome {
    let u = uuid.as_u128();
    let id = Nbt::IntArray((0..4).rev().map(|i| (u >> (i * 32)) as u32 as i32).collect());
    let data = super::nbt::text(&compound! { "id" => id, "name" => name.as_str() });
    let button = |key: &str, event: serde_json::Value| {
        let mut t = brackets(tr!(&format!("commands.fetchprofile.{key}"))).color("green");
        t.0["click_event"] = event;
        t
    };
    let run = |line: String| json!({ "action": "suggest_command", "command": line });
    let text = Text::plain(format!("{name} "))
        .append(button("copy_component", json!({ "action": "copy_to_clipboard", "value": data })))
        .append(" ".into())
        .append(button("give_item", run(format!("/give @s minecraft:player_head[profile={data}]"))))
        .append(" ".into())
        .append(button("summon_mannequin", run(format!("/summon minecraft:mannequin ~ ~ ~ {{profile:{data}}}"))));
    c.tell(tr!(&format!("commands.fetchprofile.{how}.success"), asked, text), 1)
}
