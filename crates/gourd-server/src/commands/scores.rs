//! `/scoreboard`, `/team`, `/trigger`, `/tag` and `/bossbar`.
use super::{Commands, Ctx, Outcome, brackets, functions::full, join};
use crate::bossbar::{Bar, COLORS, Custom, STYLES};
use crate::entity::EntityId;
use crate::scoreboard::{COLLISION, Format, SLOTS, Score, Team, VISIBILITY};
use gourd_protocol::Text;
use serde_json::json;
use uuid::Uuid;

/// Name of an objective that exists.
pub(super) fn objective<'a>(c: &Ctx<'a>, name: &str) -> Result<&'a str, Text> {
    let o = c.str(name);
    if c.s.scoreboard.objective(o).is_some() { Ok(o) } else { Err(tr!("arguments.objective.notFound", o)) }
}
/// The same, for objectives whose scores can be changed.
pub(super) fn writable<'a>(c: &Ctx<'a>, name: &str) -> Result<&'a str, Text> {
    let o = objective(c, name)?;
    if c.s.scoreboard.objective(o).is_some_and(|o| o.read_only()) { Err(tr!("arguments.objective.readonly", o)) } else { Ok(o) }
}
/// The score of a single holder, if it has one.
pub(super) fn value(c: &Ctx, holder: &str, name: &str) -> Result<Option<i32>, Text> {
    let (who, o) = (c.holders(holder)?, objective(c, name)?);
    Ok(who.first().and_then(|w| c.s.scoreboard.get(w, o)))
}
/// An objective in brackets, its id shows when pointing at it.
fn title(c: &Ctx, name: &str) -> Text {
    let mut t = brackets(c.s.scoreboard.objective(name).map_or_else(|| name.into(), |o| o.title.clone()));
    t.0["hover_event"] = json!({ "action": "show_text", "value": name });
    t
}
/// Holders are names or UUIDs of entities; shows the entity's name for the latter.
fn holder(c: &Ctx, name: &str) -> Text {
    let id = Uuid::parse_str(name).ok();
    let found = id.and_then(|u| c.s.worlds.iter().flat_map(|w| w.entities.values()).find(|e| e.body.uuid == u));
    found.map_or_else(|| name.into(), |e| c.name(e.body.id))
}
fn who(c: &Ctx, all: &[String]) -> (&'static str, Text) {
    if let [one] = all { ("single", holder(c, one)) } else { ("multiple", all.len().into()) }
}
fn format(c: &mut Ctx) -> Option<Format> {
    match c.word("format")? {
        "blank" => Some(Format::Blank),
        "fixed" => Some(Format::Fixed(c.shown_text("contents"))),
        _ => Some(Format::Styled(c.json("style").cloned().unwrap_or(json!({})))),
    }
}

pub(super) fn register(c: &mut Commands) {
    scoreboard(c);
    team(c);
    bossbar(c);
    c.add("trigger", 0, "Changes a score players may change themselves")
        .on("<objective:objective@triggers>", |c| trigger(c, "simple"))
        .on("<objective:objective@triggers> add <value:int>", |c| trigger(c, "add"))
        .on("<objective:objective@triggers> set <value:int>", |c| trigger(c, "set"));
    c.add("tag", 2, "Marks entities with words")
        .on("<targets:entities> add <name:word>", |c| tag(c, true))
        .on("<targets:entities> remove <name:word@tags>", |c| tag(c, false))
        .on("<targets:entities> list", |c| {
            let targets = c.targets("targets")?;
            let all: std::collections::BTreeSet<&str> = targets.iter().filter_map(|id| c.s.body(*id)).flat_map(|b| b.tags()).collect();
            let (many, who) = c.who(&targets);
            let n = all.len();
            if n == 0 {
                return c.tell(tr!(&format!("commands.tag.list.{many}.empty"), who), 0);
            }
            let list = join(all.into_iter().map(|t| Text::plain(t).color("green")));
            c.tell(tr!(&format!("commands.tag.list.{many}.success"), who, n, list), n)
        });
}

fn trigger(c: &mut Ctx, how: &str) -> Outcome {
    let (id, o) = (c.player()?, objective(c, "objective")?);
    if c.s.scoreboard.objective(o).is_none_or(|o| o.criteria != "trigger") {
        return Err(tr!("commands.trigger.failed.invalid"));
    }
    let who = c.s.score_name(id);
    let Some(old) = c.s.scoreboard.score(&who, o).filter(|s| !s.locked).map(|s| s.value) else {
        return Err(tr!("commands.trigger.failed.unprimed"));
    };
    let v = c.int("value").unwrap_or(1);
    let new = if how == "set" { v } else { old.wrapping_add(v) };
    c.s.scoreboard.edit_score(&who, o, |s| (s.value, s.locked) = (new, true));
    let (key, name) = (format!("commands.trigger.{how}.success"), title(c, o));
    c.tell(if how == "simple" { tr!(&key, name) } else { tr!(&key, name, v) }, new)
}
fn tag(c: &mut Ctx, add: bool) -> Outcome {
    let (targets, name) = (c.targets("targets")?, c.str("name"));
    let mut n = 0;
    for &id in &targets {
        if let Some(b) = c.s.body_mut(id) {
            n += (if add { b.add_tag(name) } else { b.remove_tag(name) }) as i32;
        }
    }
    let how = if add { "add" } else { "remove" };
    if n == 0 {
        return Err(tr!(&format!("commands.tag.{how}.failed")));
    }
    let (many, who) = c.who(&targets);
    c.done(tr!(&format!("commands.tag.{how}.success.{many}"), name, who), n)
}

fn scoreboard(c: &mut Commands) {
    c.add("scoreboard", 2, "Keeps scores and shows them")
        .on("objectives list", |c| {
            let names: Vec<Text> = c.s.scoreboard.objectives().keys().map(|k| title(c, k)).collect();
            match names.len() {
                0 => c.tell(tr!("commands.scoreboard.objectives.list.empty"), 0),
                n => c.tell(tr!("commands.scoreboard.objectives.list.success", n, join(names)), n),
            }
        })
        .on("objectives add <objective:word> <criteria:criteria> [displayName:component]", |c| {
            let name = c.str("objective");
            let title = if c.has("displayName") { c.shown_text("displayName") } else { name.into() };
            if !c.s.scoreboard.add_objective(name, c.str("criteria"), title) {
                return Err(tr!("commands.scoreboard.objectives.add.duplicate"));
            }
            c.done(tr!("commands.scoreboard.objectives.add.success", self::title(c, name)), c.s.scoreboard.objectives().len())
        })
        .on("objectives remove <objective:objective>", |c| {
            let o = objective(c, "objective")?;
            let shown = title(c, o);
            c.s.scoreboard.remove_objective(o);
            c.done(tr!("commands.scoreboard.objectives.remove.success", shown), c.s.scoreboard.objectives().len())
        })
        .on("objectives setdisplay <slot:display_slot> [objective:objective]", |c| {
            let slot = c.int("slot").unwrap_or(0) as usize;
            let o = if c.has("objective") { Some(objective(c, "objective")?) } else { None };
            if c.s.scoreboard.shown(slot) == o {
                return Err(tr!(if o.is_some() { "commands.scoreboard.objectives.display.alreadySet" } else { "commands.scoreboard.objectives.display.alreadyEmpty" }));
            }
            c.s.scoreboard.show(slot, o);
            match o {
                Some(o) => c.done(tr!("commands.scoreboard.objectives.display.set", SLOTS[slot], title(c, o)), 0),
                None => c.done(tr!("commands.scoreboard.objectives.display.cleared", SLOTS[slot]), 0),
            }
        })
        .on("objectives modify <objective:objective> displayname <displayName:component>", |c| {
            let (o, name) = (objective(c, "objective")?, c.shown_text("displayName"));
            c.s.scoreboard.edit_objective(o, |o| o.title = name.clone());
            c.done(tr!("commands.scoreboard.objectives.modify.displayname", o, title(c, o)), 0)
        })
        .on("objectives modify <objective:objective> rendertype <type:integer|hearts>", |c| {
            let (o, hearts) = (objective(c, "objective")?, c.word("type") == Some("hearts"));
            c.s.scoreboard.edit_objective(o, |o| o.hearts = hearts);
            c.done(tr!("commands.scoreboard.objectives.modify.rendertype", title(c, o)), 0)
        })
        .on("objectives modify <objective:objective> displayautoupdate <value:bool>", |c| {
            let (o, on) = (objective(c, "objective")?, c.bool("value") == Some(true));
            c.s.scoreboard.edit_objective(o, |o| o.auto_display = on);
            let how = if on { "enable" } else { "disable" };
            c.done(tr!(&format!("commands.scoreboard.objectives.modify.displayAutoUpdate.{how}"), title(c, o)), 0)
        })
        .on("objectives modify <objective:objective> numberformat [format:=blank]", objective_format)
        .on("objectives modify <objective:objective> numberformat <format:=fixed> <contents:component>", objective_format)
        .on("objectives modify <objective:objective> numberformat <format:=styled> <style:style>", objective_format)
        .on("players list", |c| {
            let names: Vec<Text> = c.s.scoreboard.owners().into_iter().map(|n| holder(c, n)).collect();
            match names.len() {
                0 => c.tell(tr!("commands.scoreboard.players.list.empty"), 0),
                n => c.tell(tr!("commands.scoreboard.players.list.success", n, join(names)), n),
            }
        })
        .on("players list <target:holder@holders>", |c| {
            let who = c.holders("target")?.remove(0);
            let shown = holder(c, &who);
            let all: Vec<(Text, i32)> = c.s.scoreboard.scores_of(&who).map(|(o, v)| (title(c, o), v)).collect();
            let n = all.len();
            if n == 0 {
                return c.tell(tr!("commands.scoreboard.players.list.entity.empty", shown), 0);
            }
            c.tell(tr!("commands.scoreboard.players.list.entity.success", shown, n), 0)?;
            for (o, v) in all {
                c.tell(tr!("commands.scoreboard.players.list.entity.entry", o, v), 0)?;
            }
            Ok(n as i32)
        })
        .on("players set <targets:holders@holders> <objective:objective> <score:int>", |c| change(c, "set"))
        .on("players add <targets:holders@holders> <objective:objective> <score:int(0..)>", |c| change(c, "add"))
        .on("players remove <targets:holders@holders> <objective:objective> <score:int(0..)>", |c| change(c, "remove"))
        .on("players get <target:holder@holders> <objective:objective>", |c| {
            let (who, o) = (c.holders("target")?.remove(0), objective(c, "objective")?);
            let (name, shown) = (holder(c, &who), title(c, o));
            match c.s.scoreboard.get(&who, o) {
                Some(v) => c.tell(tr!("commands.scoreboard.players.get.success", name, v, shown), v),
                None => Err(tr!("commands.scoreboard.players.get.null", o, name)),
            }
        })
        .on("players reset <targets:holders@holders> [objective:objective]", |c| {
            let all = c.holders("targets")?;
            let o = if c.has("objective") { Some(objective(c, "objective")?) } else { None };
            all.iter().for_each(|w| c.s.scoreboard.reset(w, o));
            let (many, who) = who(c, &all);
            match o {
                Some(o) => c.done(tr!(&format!("commands.scoreboard.players.reset.specific.{many}"), title(c, o), who), all.len()),
                None => c.done(tr!(&format!("commands.scoreboard.players.reset.all.{many}"), who), all.len()),
            }
        })
        .on("players enable <targets:holders@holders> <objective:objective@triggers>", |c| {
            let (all, o) = (c.holders("targets")?, objective(c, "objective")?);
            if c.s.scoreboard.objective(o).is_none_or(|o| o.criteria != "trigger") {
                return Err(tr!("commands.scoreboard.players.enable.invalid"));
            }
            let locked = |c: &Ctx, w: &str| c.s.scoreboard.score(w, o).is_none_or(|s| s.locked);
            let n = all.iter().filter(|w| locked(c, w)).count();
            if n == 0 {
                return Err(tr!("commands.scoreboard.players.enable.failed"));
            }
            all.iter().for_each(|w| c.s.scoreboard.edit_score(w, o, |s| s.locked = false));
            let (many, who) = who(c, &all);
            c.done(tr!(&format!("commands.scoreboard.players.enable.success.{many}"), title(c, o), who), n)
        })
        .on("players operation <targets:holders@holders> <targetObjective:objective> <operation:operation> <source:holders@holders> <sourceObjective:objective>", operation)
        .on("players display name <targets:holders@holders> <objective:objective> [name:component]", |c| {
            let new = c.has("name").then(|| c.shown_text("name"));
            show(c, "name", new.clone(), |s| s.display = new.clone())
        })
        .on("players display numberformat <targets:holders@holders> <objective:objective> [format:=blank]", score_format)
        .on("players display numberformat <targets:holders@holders> <objective:objective> <format:=fixed> <contents:component>", score_format)
        .on("players display numberformat <targets:holders@holders> <objective:objective> <format:=styled> <style:style>", score_format);
}
fn objective_format(c: &mut Ctx) -> Outcome {
    let (o, f) = (objective(c, "objective")?, format(c));
    let how = if f.is_some() { "set" } else { "clear" };
    c.s.scoreboard.edit_objective(o, |o| o.format = f);
    c.done(tr!(&format!("commands.scoreboard.objectives.modify.objectiveFormat.{how}"), title(c, o)), 0)
}
fn score_format(c: &mut Ctx) -> Outcome {
    let f = format(c);
    show(c, "numberFormat", f.is_some().then(|| "".into()), |s| s.format = f.clone())
}
fn show(c: &mut Ctx, what: &str, new: Option<Text>, f: impl Fn(&mut Score)) -> Outcome {
    let (all, o) = (c.holders("targets")?, objective(c, "objective")?);
    all.iter().for_each(|w| c.s.scoreboard.edit_score(w, o, &f));
    let ((many, who), how) = (who(c, &all), if new.is_some() { "set" } else { "clear" });
    let first = new.filter(|_| what == "name");
    let key = format!("commands.scoreboard.players.display.{what}.{how}.success.{many}");
    c.done(Text::translate(&key, first.into_iter().chain([who, title(c, o)])), all.len())
}
fn change(c: &mut Ctx, how: &str) -> Outcome {
    let (all, o, n) = (c.holders("targets")?, writable(c, "objective")?, c.int("score").unwrap_or(0));
    let mut sum = 0i32;
    for w in &all {
        c.s.scoreboard.edit_score(w, o, |s| {
            s.value = match how {
                "set" => n,
                "add" => s.value.wrapping_add(n),
                _ => s.value.wrapping_sub(n),
            };
            sum = sum.wrapping_add(s.value);
        });
    }
    let ((many, who), shown) = (who(c, &all), title(c, o));
    let key = format!("commands.scoreboard.players.{how}.success.{many}");
    match (how, many) {
        ("set", _) => c.done(tr!(&key, shown, who, n), n.wrapping_mul(all.len() as i32)),
        (_, "single") => c.done(tr!(&key, n, shown, who, sum), sum),
        _ => c.done(tr!(&key, n, shown, who), sum),
    }
}
fn operation(c: &mut Ctx) -> Outcome {
    let (to, o) = (c.holders("targets")?, writable(c, "targetObjective")?);
    let (from, p) = (c.holders("source")?, objective(c, "sourceObjective")?);
    let mut sum = 0i32;
    for t in &to {
        for f in &from {
            let b = c.s.scoreboard.get(f, p).unwrap_or(0);
            let a = c.s.scoreboard.get(t, o).unwrap_or(0);
            let nonzero = |n: i64| if b == 0 { Err(tr!("arguments.operation.div0")) } else { Ok(n as i32) };
            let new = match c.str("operation") {
                "+=" => a.wrapping_add(b),
                "-=" => a.wrapping_sub(b),
                "*=" => a.wrapping_mul(b),
                "/=" => nonzero(floor_div(a, b))?,
                "%=" => nonzero(a as i64 - floor_div(a, b) * b as i64)?,
                "<" => a.min(b),
                ">" => a.max(b),
                "><" => {
                    c.s.scoreboard.set(f, p, a);
                    b
                }
                _ => b,
            };
            c.s.scoreboard.set(t, o, new);
        }
        sum = sum.wrapping_add(c.s.scoreboard.get(t, o).unwrap_or(0));
    }
    let ((many, who), shown) = (who(c, &to), title(c, o));
    match many {
        "single" => c.done(tr!("commands.scoreboard.players.operation.success.single", shown, who, sum), sum),
        _ => c.done(tr!("commands.scoreboard.players.operation.success.multiple", shown, who), sum),
    }
}

fn known_team<'a>(c: &Ctx<'a>) -> Result<&'a str, Text> {
    let t = c.str("team");
    if c.s.scoreboard.team(t).is_some() { Ok(t) } else { Err(tr!("team.notFound", t)) }
}
fn team_title(c: &Ctx, name: &str) -> Text {
    let Some(t) = c.s.scoreboard.team(name) else { return name.into() };
    let mut out = brackets(t.title.clone());
    out.0["hover_event"] = json!({ "action": "show_text", "value": name });
    out.0["insertion"] = name.into();
    t.color.map_or(out.clone(), |c| out.color(Text::COLORS[c as usize % 16]))
}
fn team(c: &mut Commands) {
    c.add("team", 2, "Manages teams of players and entities")
        .on("list [team:team]", |c| {
            if !c.has("team") {
                let all: Vec<Text> = c.s.scoreboard.teams().keys().map(|t| team_title(c, t)).collect();
                return match all.len() {
                    0 => c.tell(tr!("commands.team.list.teams.empty"), 0),
                    n => c.tell(tr!("commands.team.list.teams.success", n, join(all)), n),
                };
            }
            let t = known_team(c)?;
            let all: Vec<Text> = c.s.scoreboard.team(t).into_iter().flat_map(|t| t.members()).map(|m| holder(c, m)).collect();
            match all.len() {
                0 => c.tell(tr!("commands.team.list.members.empty", team_title(c, t)), 0),
                n => c.tell(tr!("commands.team.list.members.success", team_title(c, t), n, join(all)), n),
            }
        })
        .on("add <team:word> [displayName:component]", |c| {
            let name = c.str("team");
            if !c.s.scoreboard.add_team(name) {
                return Err(tr!("commands.team.add.duplicate"));
            }
            if c.has("displayName") {
                let title = c.shown_text("displayName");
                c.s.scoreboard.edit_team(name, |t| t.title = title);
            }
            c.done(tr!("commands.team.add.success", team_title(c, name)), c.s.scoreboard.teams().len())
        })
        .on("remove <team:team>", |c| {
            let t = known_team(c)?;
            let title = team_title(c, t);
            c.s.scoreboard.remove_team(t);
            c.done(tr!("commands.team.remove.success", title), c.s.scoreboard.teams().len())
        })
        .on("empty <team:team>", |c| {
            let t = known_team(c)?;
            let all: Vec<String> = c.s.scoreboard.team(t).into_iter().flat_map(|t| t.members().iter().cloned()).collect();
            if all.is_empty() {
                return Err(tr!("commands.team.empty.unchanged"));
            }
            for m in &all {
                c.s.scoreboard.leave(m);
            }
            c.done(tr!("commands.team.empty.success", all.len(), team_title(c, t)), all.len())
        })
        .on("join <team:team> [members:holders@holders]", |c| {
            let t = known_team(c)?;
            let all = if c.has("members") { c.holders("members")? } else { vec![c.s.score_name(c.entity()?)] };
            for m in &all {
                c.s.scoreboard.join(m, t);
            }
            let (many, who) = who(c, &all);
            c.done(tr!(&format!("commands.team.join.success.{many}"), who, team_title(c, t)), all.len())
        })
        .on("leave <members:holders@holders>", |c| {
            let all = c.holders("members")?;
            for m in &all {
                c.s.scoreboard.leave(m);
            }
            let (many, who) = who(c, &all);
            c.done(tr!(&format!("commands.team.leave.success.{many}"), who), all.len())
        })
        .on("modify <team:team> displayName <displayName:component>", |c| {
            let new = c.shown_text("displayName");
            set(c, "name", None, |t| std::mem::replace(&mut t.title, new.clone()) != new)
        })
        .on("modify <team:team> <affix:=prefix> <prefix:component>", affix)
        .on("modify <team:team> <affix:=suffix> <suffix:component>", affix)
        .on("modify <team:team> color reset", |c| set(c, "color.clear", None, |t| t.color.take().is_some()))
        .on("modify <team:team> color <value:team_color>", |c| {
            let new = c.int("value").map(|v| v as u8);
            set(c, "color", c.word("value"), |t| std::mem::replace(&mut t.color, new) != new)
        })
        .on("modify <team:team> friendlyFire <allowed:bool>", |c| option(c, "friendlyfire", |t| &mut t.friendly_fire))
        .on("modify <team:team> seeFriendlyInvisibles <allowed:bool>", |c| option(c, "seeFriendlyInvisibles", |t| &mut t.see_invisible))
        .on(&format!("modify <team:team> nametagVisibility <how:{}>", VISIBILITY.join("|")), |c| {
            rule(c, "nametagVisibility", &VISIBILITY, |t| &mut t.name_tags)
        })
        .on(&format!("modify <team:team> deathMessageVisibility <how:{}>", VISIBILITY.join("|")), |c| {
            rule(c, "deathMessageVisibility", &VISIBILITY, |t| &mut t.death_messages)
        })
        .on(&format!("modify <team:team> collisionRule <how:{}>", COLLISION.join("|")), |c| {
            rule(c, "collisionRule", &COLLISION, |t| &mut t.collision)
        });
    c.add("teammsg", 0, "Sends a message to your team")
        .on("<message:message>", |c| {
            let id = c.entity()?;
            let Some((team, _)) = c.s.scoreboard.team_of(&c.s.score_name(id)) else { return Err(tr!("commands.teammsg.failed.noteam")) };
            let (title, from, text) = (team_title(c, team), c.source_name(), c.message("message"));
            let mut n = 0;
            for p in c.s.players.values().filter(|p| c.s.scoreboard.team_of(&p.profile.name).is_some_and(|t| t.0 == team)) {
                let key = if p.body.id == id { "chat.type.team.sent" } else { "chat.type.team.text" };
                p.message(tr!(key, title.clone(), from.clone(), text.clone()));
                n += 1;
            }
            Ok(n)
        })
        .alias("tm");
}
/// Changes a setting; `f` says whether it did something.
fn set(c: &mut Ctx, what: &str, value: Option<&str>, f: impl FnOnce(&mut Team) -> bool) -> Outcome {
    let t = known_team(c)?;
    let mut changed = false;
    c.s.scoreboard.edit_team(t, |t| changed = f(t));
    if !changed {
        return Err(tr!(&format!("commands.team.option.{}.unchanged", what.trim_end_matches(".clear"))));
    }
    c.done(Text::translate(&format!("commands.team.option.{what}.success"), [team_title(c, t)].into_iter().chain(value.map(Into::into))), 0)
}
fn affix(c: &mut Ctx) -> Outcome {
    let (t, which) = (known_team(c)?, c.word("affix").unwrap_or("prefix"));
    let new = c.shown_text(which);
    c.s.scoreboard.edit_team(t, |t| *(if which == "prefix" { &mut t.prefix } else { &mut t.suffix }) = new.clone());
    c.done(tr!(&format!("commands.team.option.{which}.success"), new), 1)
}
fn option(c: &mut Ctx, key: &str, field: fn(&mut Team) -> &mut bool) -> Outcome {
    let (t, on) = (known_team(c)?, c.bool("allowed") == Some(true));
    let mut old = on;
    c.s.scoreboard.edit_team(t, |t| old = std::mem::replace(field(t), on));
    if old == on {
        return Err(tr!(&format!("commands.team.option.{key}.already{}", if on { "Enabled" } else { "Disabled" })));
    }
    c.done(tr!(&format!("commands.team.option.{key}.{}", if on { "enabled" } else { "disabled" }), team_title(c, t)), 0)
}
fn rule(c: &mut Ctx, key: &str, names: &[&str], field: fn(&mut Team) -> &mut u8) -> Outcome {
    let how = c.word("how");
    let new = names.iter().position(|n| Some(*n) == how).unwrap_or(0) as u8;
    set(c, key, how, |t| std::mem::replace(field(t), new) != new)
}

/// The bar with the id in an argument.
pub(super) fn bar(c: &Ctx, name: &str) -> Result<Uuid, Text> {
    let id = full(c.str(name));
    c.s.bossbars.find(&id).ok_or_else(|| tr!("commands.bossbar.unknown", id))
}
fn bossbar(c: &mut Commands) {
    c.add("bossbar", 2, "Shows bars at the top of the screen")
        .on("add <id:id> <name:component>", |c| {
            let id = full(c.str("id"));
            if c.s.bossbars.find(&id).is_some() {
                return Err(tr!("commands.bossbar.create.failed", id));
            }
            let mut b = Bar::new(c.shown_text("name"));
            b.custom = Some(Custom { id, value: 0, max: 100 });
            b.set_value(0, 100);
            let title = b.title();
            c.s.bossbars.add(b);
            c.done(tr!("commands.bossbar.create.success", title), c.s.bossbars.custom().len())
        })
        .on("remove <id:id@bossbars>", |c| {
            let title = c.s.bossbars.remove(bar(c, "id")?).map_or("".into(), |b| b.title());
            c.done(tr!("commands.bossbar.remove.success", title), c.s.bossbars.custom().len())
        })
        .on("list", |c| {
            let all: Vec<Text> = c.s.bossbars.custom().values().filter_map(|u| c.s.bossbars.get(*u)).map(Bar::title).collect();
            match all.len() {
                0 => c.tell(tr!("commands.bossbar.list.bars.none"), 0),
                n => c.tell(tr!("commands.bossbar.list.bars.some", n, join(all)), n),
            }
        })
        .on("get <id:id@bossbars> <what:value|max|visible|players>", |c| {
            let Some(b) = c.s.bossbars.get(bar(c, "id")?) else { return Ok(0) };
            let (title, (value, max)) = (b.title(), b.custom.as_ref().map_or((0, 100), |c| (c.value, c.max)));
            match c.word("what") {
                Some("value") => c.tell(tr!("commands.bossbar.get.value", title, value), value),
                Some("max") => c.tell(tr!("commands.bossbar.get.max", title, max), max),
                Some("visible") => {
                    let how = if b.visible { "visible" } else { "hidden" };
                    c.tell(tr!(&format!("commands.bossbar.get.visible.{how}"), title), b.visible as i32)
                }
                _ => {
                    let on: Vec<EntityId> = c.s.players.values().filter(|p| b.players.contains(&p.profile.uuid)).map(|p| p.body.id).collect();
                    match on.len() {
                        0 => c.tell(tr!("commands.bossbar.get.players.none", title), 0),
                        n => c.tell(tr!("commands.bossbar.get.players.some", title, n, c.list(&on)), n),
                    }
                }
            }
        })
        .on("set <id:id@bossbars> name <name:component>", |c| {
            let new = c.shown_text("name");
            edit(c, "name", None, 0, |b| std::mem::replace(&mut b.look.name, new.clone()) != new)
        })
        .on(&format!("set <id:id@bossbars> color <color:{}>", COLORS.join("|")), |c| {
            let new = COLORS.iter().position(|n| Some(*n) == c.word("color")).unwrap_or(0) as u8;
            edit(c, "color", None, 0, |b| std::mem::replace(&mut b.look.color, new) != new)
        })
        .on(&format!("set <id:id@bossbars> style <style:{}>", STYLES.join("|")), |c| {
            let new = STYLES.iter().position(|n| Some(*n) == c.word("style")).unwrap_or(0) as u8;
            edit(c, "style", None, 0, |b| std::mem::replace(&mut b.look.style, new) != new)
        })
        .on("set <id:id@bossbars> value <value:int(0..)>", |c| {
            let new = c.int("value").unwrap_or(0);
            edit(c, "value", Some(new), new, |b| {
                let (old, max) = b.custom.as_ref().map_or((0, 100), |c| (c.value, c.max));
                b.set_value(new, max);
                old != new
            })
        })
        .on("set <id:id@bossbars> max <max:int(1..)>", |c| {
            let new = c.int("max").unwrap_or(100);
            edit(c, "max", Some(new), new, |b| {
                let (value, old) = b.custom.as_ref().map_or((0, 100), |c| (c.value, c.max));
                b.set_value(value, new);
                old != new
            })
        })
        .on("set <id:id@bossbars> visible <visible:bool>", |c| {
            let (id, new) = (bar(c, "id")?, c.bool("visible") == Some(true));
            let Some(b) = c.s.bossbars.get_mut(id) else { return Ok(0) };
            let how = if new { "visible" } else { "hidden" };
            if std::mem::replace(&mut b.visible, new) == new {
                return Err(tr!(&format!("commands.bossbar.set.visibility.unchanged.{how}")));
            }
            let title = b.title();
            c.done(tr!(&format!("commands.bossbar.set.visible.success.{how}"), title), 0)
        })
        .on("set <id:id@bossbars> players [targets:players]", |c| {
            let (id, targets) = (bar(c, "id")?, c.found("targets"));
            let new = targets.iter().filter_map(|t| c.s.players.get(t)).map(|p| p.profile.uuid).collect();
            let Some(b) = c.s.bossbars.get_mut(id) else { return Ok(0) };
            if b.players == new {
                return Err(tr!("commands.bossbar.set.players.unchanged"));
            }
            b.players = new;
            let title = b.title();
            match targets.len() {
                0 => c.done(tr!("commands.bossbar.set.players.success.none", title), 0),
                n => c.done(tr!("commands.bossbar.set.players.success.some", title, n, c.list(&targets)), n),
            }
        });
}
fn edit(c: &mut Ctx, what: &str, shown: Option<i32>, result: i32, f: impl FnOnce(&mut Bar) -> bool) -> Outcome {
    let id = bar(c, "id")?;
    let Some(b) = c.s.bossbars.get_mut(id) else { return Ok(0) };
    if !f(b) {
        return Err(tr!(&format!("commands.bossbar.set.{what}.unchanged")));
    }
    let title = b.title();
    c.done(Text::translate(&format!("commands.bossbar.set.{what}.success"), [title].into_iter().chain(shown.map(Text::from))), result)
}
/// Division that rounds down; 0 for a divisor of 0.
fn floor_div(a: i32, b: i32) -> i64 {
    let (a, b) = (a as i64, b as i64);
    if b == 0 { 0 } else { a / b - (a % b != 0 && (a < 0) != (b < 0)) as i64 }
}
